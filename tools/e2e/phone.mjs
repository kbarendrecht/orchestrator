#!/usr/bin/env node
// The phone's app in a phone-sized Chrome, with a desktop that is played here.
//
//   mise run phone-check [--webkit] [--shots <dir>]
//
// The relay is played at its edge: every request and the socket are answered by this file,
// with the keys a desktop has. So each state the app can be in is one assignment, and the
// run is seconds. What this cannot say is whether the relay and the host really speak so:
// `relay.mjs` drives this same app over the published server to a real host.
//
// The first checks are the ones the mockup was agreed with: a double tap on Send, a draft
// over a closed app, and three notifications with one step back.

import assert from 'node:assert/strict'
import crypto from 'node:crypto'
import fs from 'node:fs'
import http from 'node:http'
import os from 'node:os'
import path from 'node:path'
import { createRequire } from 'node:module'
import { chromium, webkit } from 'playwright-core'
import { build } from '../phone-site.mjs'
import { repoRoot, until } from './harness.mjs'

const require = createRequire(import.meta.url)
const nacl = require(path.join(repoRoot, 'phone/vendor/nacl.min.js'))
const shots = process.argv.includes('--shots') ? process.argv[process.argv.indexOf('--shots') + 1] : null
if (shots) fs.mkdirSync(shots, { recursive: true })

const b64 = (b) => Buffer.from(b).toString('base64')
const url64 = (b) => Buffer.from(b).toString('base64url')
const bytes = (s) => new Uint8Array(Buffer.from(s, 'base64'))

// --- the app, served as Pages does ------------------------------------------

const TYPES = { '.html': 'text/html', '.js': 'text/javascript', '.css': 'text/css', '.png': 'image/png', '.woff2': 'font/woff2', '.webmanifest': 'application/manifest+json' }
export function serveSite() {
  // Its own copy: two runs at once would each empty the other's.
  const dir = build(fs.mkdtempSync(path.join(os.tmpdir(), 'orchd-phone-')))
  const server = http.createServer((req, res) => {
    let file = path.join(dir, decodeURIComponent(new URL(req.url, 'http://x').pathname))
    if (!file.startsWith(dir) || !fs.existsSync(file)) return void res.writeHead(404).end()
    if (fs.statSync(file).isDirectory()) file = path.join(file, 'index.html')
    res.writeHead(200, { 'content-type': TYPES[path.extname(file)] ?? 'text/plain' }).end(fs.readFileSync(file))
  })
  return new Promise((resolve) => server.listen(0, '127.0.0.1', () =>
    resolve({ at: `http://localhost:${server.address().port}/phone/`, close: () => {
      server.close()
      fs.rmSync(dir, { recursive: true, force: true })
    } })))
}

// --- the desktop ------------------------------------------------------------

const RELAY = 'https://relay.example'
const key = crypto.randomBytes(32)
const seal = (value) => {
  const iv = crypto.randomBytes(12)
  const c = crypto.createCipheriv('aes-256-gcm', key, iv)
  return b64(Buffer.concat([Buffer.from([0]), iv, c.update(JSON.stringify(value)), c.final(), c.getAuthTag()]))
}
const unseal = (sealed) => {
  const all = Buffer.from(sealed, 'base64')
  const d = crypto.createDecipheriv('aes-256-gcm', key, all.subarray(1, 13))
  d.setAuthTag(all.subarray(-16))
  return JSON.parse(Buffer.concat([d.update(all.subarray(13, -16)), d.final()]))
}

const row = (n, title, state, more = {}) => ({
  id: `00000000-0000-4000-8000-${String(n).padStart(12, '0')}`, workspace: more.workspace ?? title.toLowerCase().replace(/\W+/g, '-').slice(0, 18),
  branch: null, title, name: null, agent: 'claude', state, killed: null, asleep: false, interaction: null, asking: null,
  wants: null, queue: { waiting: false }, refine: null, review: null, pass: null, pr: null, prs: [], prs_unlinked: [],
  inbox: 0, draft: 0, ...more,
})
const turn = (reason) => ({ state: 'your_turn', since: { secs_since_epoch: 0, nanos_since_epoch: 0 }, reason })
const pr = (number, title, checks, session, more = {}) => ({
  number, title, url: `https://github.com/acme/web-app/pull/${number}`, is_draft: false, mergeable: 'MERGEABLE', checks, workspace: null, session, ...more,
})
const link = (number) => ({ number, title: '', url: `https://github.com/acme/web-app/pull/${number}`, outcome: null })

const ids = {}
const S = (name, n, title, state, more) => {
  const r = row(n, title, state, more)
  ids[name] = r.id
  return r
}
const desk = {
  there: true, relay: true, /** @type {null | string} */ refuse: null, drop: false, rev: 1,
  push: /** @type {any} */ (null), vapid: Buffer.concat([Buffer.from([4]), crypto.randomBytes(64)]),
  calls: /** @type {any[]} */ ([]), machine: /** @type {any} */ (null), boxes: {}, queues: {}, past: [],
  list: {
    rev: 1, checkouts: [
      {
        path: '/work/web-app', name: 'web-app', live: true, identicon: false, band: null, colour: null,
        main_held_by: null, several_in_main: false, agents: ['claude'], default_agent: 'claude',
        sessions: [
          S('dates', 1, 'Fix the export dates', turn('asked_a_question'), {
            asking: { id: crypto.randomUUID(), questions: [{
              question: 'Which date format must the export use?', header: 'Format', multi_select: false,
              options: [{ label: 'ISO 8601', description: '2026-12-31. The importer never has to guess.' },
                { label: 'Keep the local format', description: '31-12-2026. Existing files stay the same.' },
                { label: 'Make it a setting', description: 'Adds one field to the export dialog.' }],
            }] },
          }),
          S('cart', 2, 'Round the cart totals', turn('turn_complete'), { prs: [link(482)] }),
          S('retry', 3, 'Retry a failed upload', { state: 'working' }),
          S('ship', 4, 'Ship the new importer', turn('asked_a_question'), {
            interaction: { id: crypto.randomUUID(), thread_id: null, question: 'Merge the importer now?',
              detail: '--- a/src/import.ts\n+++ b/src/import.ts\n@@ -1,2 +1,2 @@\n-const strict = false\n+const strict = true',
              options: [{ value: 'yes', label: 'Merge it', sub: '', free: false }, { value: 'no', label: 'Not yet', sub: 'Say why.', free: true }],
              asked_at: { secs_since_epoch: 0, nanos_since_epoch: 0 }, answer: null, answer_text: null },
          }),
          S('perm', 5, 'Clean the build folder', turn('needs_permission'), { wants: 'Bash: rm -r build' }),
        ],
        prs: [pr(482, 'Round the cart totals', 'failing', null), pr(491, 'A change of somebody else', 'passing', null)],
      },
      {
        path: '/work/api', name: 'api', live: true, identicon: false, band: 4, colour: null,
        main_held_by: null, several_in_main: false, agents: ['claude'], default_agent: 'claude',
        sessions: [
          S('search', 6, 'Why is the search page slow', turn('turn_complete'), { workspace: 'main' }),
          S('sleep', 7, 'Update the licences', { state: 'archived', resumable: true }, { asleep: true }),
        ],
        prs: [],
      },
    ],
  },
}
desk.list.checkouts[0].prs[0].session = ids.cart
desk.list.checkouts[1].main_held_by = ids.search
const rowOf = (name) => desk.list.checkouts.flatMap((c) => c.sessions).find((s) => s.id === ids[name])

let at = 0
const day = Date.parse('2026-12-31T10:00:00Z')
const block = (s, what) => ({ at: (at += 100), n: 0, when: new Date(day + s * 1000).toISOString(), ...what })
const you = (s, text, from = null) => block(s, { kind: 'you', text, from })
const agent = (s, text, replies = []) => block(s, { kind: 'agent', text, replies })
const tool = (s, name, line) => block(s, { kind: 'tool', id: `t${at}`, name, line })
const threads = {
  [ids.search]: [
    you(0, 'the search page is slow, find out why'), tool(20, 'Bash', 'npm run bench -- search'), agent(40, 'The filter reads every row.'),
    tool(60, 'Read', 'src/search/query.ts'), tool(70, 'Edit', 'src/search/query.ts'), tool(300, 'Bash', 'npm test'),
    agent(360, 'The search page now loads in **0.4 s**. It was 2.1 s.\n\n- The filter query uses a new index.\n- Results load 50 at a time, see `src/search/query.ts`.\n\n| page | before | after |\n| --- | --- | --- |\n| search | 2.1 s | 0.4 s |\n\nAll 212 tests pass. I did not commit. Do you want me to drop the old index as well?',
      ['Yes, drop the old index', 'Keep it, and commit this', 'Show me the diff first']),
  ],
  [ids.dates]: [
    you(0, 'the customer cannot import our csv export, dates come out wrong'),
    agent(9, 'The export writes local dates such as `31-12-2026`. The importer guesses the order of day and month.'),
    tool(12, 'Read', 'src/export/csv.ts'), tool(13, 'Read', 'src/export/format.ts'), tool(20, 'Bash', 'npm test -- export'),
    agent(30, 'I moved the format to one place. I need one decision before I finish.'),
  ],
  [ids.cart]: [you(0, 'open a pr for this', 'iPad'), tool(5, 'Bash', 'gh pr create --fill'), agent(60, 'PR #482 is open, but two unit tests fail on it.', ['Fix it so that both versions pass', 'Show me the failing test'])],
  [ids.retry]: [you(0, 'retry a failed upload three times'), agent(5, 'The upload has no retry now. I will add three attempts.'), tool(9, 'Edit', 'src/upload/retry.ts')],
  [ids.ship]: [you(0, 'get the importer ready'), agent(50, 'The importer is ready.')],
  [ids.perm]: [you(0, 'clean the build folder')],
  [ids.sleep]: [you(0, 'update the licences'), agent(70, 'Done.')],
}
const drafts = Object.fromEntries(Object.values(ids).map((id) => [id, { draft: { text: '', from: null, rev: 0 }, desk: { text: '', whole: true } }]))

const METHODS = {
  snapshot: () => desk.list,
  thread: ({ session, after, before }) => {
    const all = threads[session]
    if (!all?.length) throw new Error('nothing was said in that session yet')
    const blocks = all.filter((b) => (after ? b.at > after : before ? b.at < before : true))
    return { of: session, blocks, ended: blocks.filter((b) => b.kind === 'tool').map((b) => ({ id: b.id, failed: false })), start: null, end: all.at(-1).at, more: false }
  },
  thread_tool: () => ({ input: { file_path: 'src/search/query.ts', old_string: 'all()', new_string: 'page(50)' }, output: 'The file was updated.', failed: false }),
  queued: ({ session }) => ({ lines: desk.queues[session] ?? [] }),
  draft: ({ session }) => drafts[session],
  draft_write: ({ session, rev, text, from }) => {
    const d = drafts[session]
    if (rev !== d.draft.rev) return { saved: false, draft: d.draft }
    d.draft = { text, from, rev: rev + 1 }
    return { saved: true, draft: d.draft }
  },
  draft_take: ({ session, rev }) => {
    const d = drafts[session]
    d.draft = { text: d.desk.text, from: null, rev: rev + 1 }
    d.desk = { text: '', whole: true }
    return { draft: d.draft }
  },
  send: ({ session, text, from }) => {
    const r = desk.list.checkouts.flatMap((c) => c.sessions).find((s) => s.id === session)
    if (r.state.state === 'working') {
      desk.queues[session] = [...(desk.queues[session] ?? []), { id: crypto.randomUUID(), text, from }]
      r.inbox += 1
      return { told: false, queued: true }
    }
    threads[session].push(you(1000, text, from))
    r.state = { state: 'working' }
    moved()
    return { told: true }
  },
  take_back: ({ session, line }) => {
    const q = desk.queues[session].find((l) => l.id === line)
    desk.queues[session] = desk.queues[session].filter((l) => l !== q)
    return { text: q.text }
  },
  choose: () => ({ chosen: true }),
  answer: () => ({ ok: true }),
  interrupt: () => ({ stopped: true }),
  push_key: () => ({ key: url64(desk.vapid) }),
  push_on: (p) => { desk.push = p; return { on: true } },
  push_off: () => { desk.push = null; return { on: false } },
  archived: () => ({ sessions: desk.past }),
  resume: ({ session }) => ({ session }),
  start: ({ checkout, text, from, in: place }) => {
    const r = S('fresh', 99, text.slice(0, 30), { state: 'working' }, { workspace: place })
    desk.list.checkouts.find((c) => c.path === checkout).sessions.push(r)
    threads[r.id] = [you(2000, text, from)]
    drafts[r.id] = { draft: { text: '', from: null, rev: 0 }, desk: null }
    moved()
    return { session: r.id }
  },
}

const sockets = new Set()
const tell = (name, arg) => { for (const ws of sockets) ws.send(`42${JSON.stringify([name, arg])}`) }
/** The list is another one: say so as the relay does. */
function moved() {
  desk.list = { ...structuredClone(desk.list), rev: desk.list.rev + 1 }
  tell('update', { body: { t: 'update-machine', machineId: 'm1', daemonState: { version: 1, value: seal({ rev: desk.list.rev }) } } })
}
function leave(there) {
  desk.there = there
  tell('ephemeral', { type: 'machine-activity', id: 'm1', active: there, activeAt: Date.now() })
}

/** Everything the app says to a relay. */
async function play(context) {
  await context.route(`${RELAY}/**`, async (route) => {
    if (!desk.relay) return route.abort()
    const req = route.request()
    const where = new URL(req.url()).pathname
    const headers = { 'access-control-allow-origin': '*', 'access-control-allow-headers': '*' }
    const body = req.method() === 'POST' ? req.postDataJSON() : null
    if (where === '/v1/auth') {
      const ok = nacl.sign.detached.verify(bytes(body.challenge), bytes(body.signature), bytes(body.publicKey))
      return route.fulfill({ status: ok ? 200 : 401, headers, json: { token: 'a token' } })
    }
    if (where === '/v1/auth/response') {
      const box = bytes(body.response)
      const said = nacl.box.open(box.subarray(56), box.subarray(32, 56), box.subarray(0, 32), desk.pair.secretKey)
      if (said && Buffer.from(said.subarray(33)).equals(desk.secret)) {
        const once = nacl.box.keyPair()
        const nonce = nacl.randomBytes(24)
        desk.machine = b64(Buffer.concat([Buffer.from([0]), once.publicKey, nonce, nacl.box(new Uint8Array(key), nonce, said.slice(1, 33), once.secretKey)]))
      }
      return route.fulfill({ headers, json: { success: true } })
    }
    if (where === '/v1/machines') {
      return route.fulfill({ headers, json: desk.machine ? [{
        id: 'm1', active: desk.there, activeAt: Date.now(), dataEncryptionKey: desk.machine,
        metadata: seal({ name: 'the-desktop' }), daemonState: seal({ rev: desk.list.rev }),
      }] : [] })
    }
    return route.fulfill({ status: 404, headers, body: '' })
  })
  await context.routeWebSocket(/relay\.example/, (ws) => {
    if (!desk.relay) return ws.close()
    sockets.add(ws)
    ws.onClose(() => sockets.delete(ws))
    ws.send(`0${JSON.stringify({ sid: 'x', pingInterval: 25000, pingTimeout: 20000 })}`)
    ws.onMessage((text) => {
      if (text.startsWith('40')) return ws.send('40{"sid":"y"}')
      const [, id, body] = /^42(\d+)([\s\S]*)$/.exec(text) ?? []
      if (!id) return
      const [, { method, params }] = JSON.parse(body)
      assert.equal(method, 'm1:orchd')
      const request = unseal(params)
      const name = request.method.replace('orchd.', '')
      desk.calls.push({ ...request, name })
      if (!desk.there) return ws.send(`43${id}[${JSON.stringify({ ok: false, error: 'RPC method not available' })}]`)
      let said
      try {
        if (desk.refuse && name !== 'snapshot' && name !== 'thread') throw new Error(desk.refuse)
        said = { id: request.id, ok: METHODS[name](request.params) }
      } catch (e) {
        said = { id: request.id, error: e.message }
      }
      if (desk.drop && name === 'send') {
        // Done, and the answer is lost: the connection goes before it is out.
        desk.drop = false
        return ws.close()
      }
      ws.send(`43${id}${JSON.stringify([{ ok: true, result: seal(said) }])}`)
    })
  })
}

// --- the run ----------------------------------------------------------------

let failed = 0
const check = (ok, what) => {
  if (!ok) failed++
  console.log(`  ${ok ? 'ok ' : 'NOT'}  ${what}`)
}

async function main() {
  const site = await serveSite()
  const apple = process.argv.includes('--webkit')
  const browser = apple ? await webkit.launch() : await chromium.launch({ channel: 'chrome', args: ['--no-sandbox'] })
  const context = await browser.newContext({ viewport: { width: 390, height: 844 }, deviceScaleFactor: 2, hasTouch: true, isMobile: true, reducedMotion: 'reduce',
    // WebKit's requests go past the routes below once a service worker has the page.
    ...(apple ? { serviceWorkers: 'block', userAgent: 'Mozilla/5.0 (iPhone; CPU iPhone OS 19_0 like Mac OS X) Version/19.0 Mobile Safari/604.1' }
      : { userAgent: 'Mozilla/5.0 (Linux; Android 16; Pixel) Chrome/140 Mobile' }) })
  context.setDefaultTimeout(8_000)
  await play(context)
  /** @type {string[]} */
  const wrong = []
  const watch = (p) => {
    p.on('pageerror', (e) => wrong.push(String(e)))
    p.on('console', (m) => { if (m.type() === 'error' && !(apple ? /resolving|interactive-widget|stylesheet because|Failed to load|access control/ : /net::ERR_|WebSocket/).test(m.text())) wrong.push(m.text()) })
    return p
  }
  let page = watch(await context.newPage())
  const text = (sel) => page.locator(sel).innerText()
  const see = (what, sel) => page.locator(sel, { hasText: what }).first().waitFor()
  const shot = async (name) => { if (shots) await page.screenshot({ path: path.join(shots, `${name}.png`) }) }
  const calls = (name) => desk.calls.filter((c) => c.name === name)
  const open = async (name) => {
    await page.evaluate(() => { if (location.hash.length > 1) history.back() })
    await until('the list', () => page.evaluate(() => location.hash.length < 2))
    await page.locator('.rail .s', { hasText: rowOf(name).title }).click()
    await until('the address', () => page.evaluate((id) => location.hash === `#s/${id}`, ids[name]))
    await until('the chat', () => calls('thread').some((c) => c.params.session === ids[name]))
  }
  /** What a notification does to the app that is open. */
  const push = (name) => page.evaluate((id) => navigator.serviceWorker.dispatchEvent(new MessageEvent('message', { data: { open: id } })), ids[name])

  /** The browser's own push service is not asked for an address: it is another company's.
   *  The message itself is put in by Chrome, so the service worker that ships shows it. */
  const notifications = async () => {
    await context.grantPermissions(['notifications'], { origin: new URL(site.at).origin })
    await page.evaluate(() => {
      const given = (/** @type {any} */ { applicationServerKey }) => ({
        options: { applicationServerKey: applicationServerKey.buffer }, unsubscribe: async () => { window.sub = null },
        toJSON: () => ({ endpoint: 'https://push.example/1', keys: { p256dh: 'p', auth: 'a' } }),
      })
      PushManager.prototype.getSubscription = async () => window.sub ?? null
      PushManager.prototype.subscribe = async (o) => { window.sub = given(o); return window.sub }
    })
    const shown = () => page.evaluate(async () => (await (await navigator.serviceWorker.ready).getNotifications())
      .map((n) => ({ title: n.title, body: n.body, tag: n.tag })))
    await page.click('.back')
    await page.click('#tosettings')
    await page.click('text=Turn notifications on')
    await see('Turn notifications off', '.pb')
    check(desk.push?.endpoint === 'https://push.example/1' && desk.push.hello === true, 'the desktop gets the address, and is asked to say hello')
    await shot('notifications')
    const cdp = await context.newCDPSession(page)
    /** @type {string | undefined} */
    let registrationId
    cdp.on('ServiceWorker.workerRegistrationUpdated', ({ registrations }) => { registrationId = registrations.find((r) => !r.isDeleted)?.registrationId })
    await cdp.send('ServiceWorker.enable')
    await until('the service worker', () => registrationId)
    const deliver = (words) => cdp.send('ServiceWorker.deliverPushMessage', { origin: new URL(site.at).origin, registrationId, data: JSON.stringify(words) })
    const words = { session: ids.dates, title: 'Fix the export dates', body: 'has a question · web-app' }
    await deliver(words)
    await deliver(words)
    await deliver({ ...words, session: ids.cart, title: 'Round the cart totals' })
    await until('the notifications', async () => (await shown()).length === 2)
    check((await shown()).some((n) => n.title === words.title && n.body === words.body), 'one shows the name and the state, once for each session')
    await page.click('.back-to')
    await open('dates')
    await until('it to go', async () => (await shown()).length === 1)
    check((await shown())[0].tag === ids.cart, 'and goes when you open its session')
    await page.click('.back')
    await page.click('#tosettings')
    await page.click('text=Turn notifications off')
    await see('Turn notifications on', '.pb')
    check(desk.push === null, 'and they can be turned off')
    await page.click('.back-to')
  }

  try {
    console.log('pairing')
    await page.goto(site.at)
    await see('Pair with your desktop', 'h1')
    await shot('pair')
    const code = (relay) => `orchd:pair?key=${url64(desk.pair.publicKey)}&secret=${url64(desk.secret)}&relay=${encodeURIComponent(relay)}`
    Object.assign(desk, { pair: nacl.box.keyPair(), secret: crypto.randomBytes(32) })
    await page.fill('#from', 'Pixel')
    for (const [bad, why] of [['https://example.com', 'not a pairing code'], [code('http://relay.example'), 'needs an https address']]) {
      await page.fill('#code', bad)
      await page.click('.pb >> nth=-1')
      await see(why, '.er')
    }
    check(!desk.machine, 'a code that is none, or a relay without https, is refused here')
    await page.fill('#code', code(RELAY))
    await page.click('.pb >> nth=-1')
    await see('web-app', '.co')
    check(desk.machine, 'the code is answered, and only who showed it can read that')

    console.log('the list')
    const words = await page.$$eval('.rail .s', (rows) => rows.map((r) => r.innerText.trim().replace(/\s*\n\s*/g, ' | ')))
    check(JSON.stringify(words) === JSON.stringify(['Fix the export dates | question', 'Round the cart totals | #482 checks failing', 'Retry a failed upload | working',
      'Ship the new importer | question', 'Clean the build folder | permission', 'Why is the search page slow | idle', 'Update the licences | sleeping']), `each row has the desktop's word (${words.join('; ')})`)
    const small = await page.$$eval('.rail button, .rail a, .find', (all) => all.filter((b) => b.getBoundingClientRect().height < 44).map((b) => b.outerHTML.slice(0, 80)))
    check(!small.length, `what you press is 44px high ${small}`)
    await shot('list')
    await page.fill('#q', 'search')
    check((await page.$$('.rail .s')).length === 1, 'the field filters the rows')
    await page.fill('#q', '')
    await page.click('.pane .pr >> nth=0')
    check(await page.evaluate(() => location.hash) === `#s/${ids.cart}`, 'a PR opens its session')
    await page.goBack()
    check(await page.getAttribute('.pane a.pr', 'href') === 'https://github.com/acme/web-app/pull/491', 'and one with no session opens GitHub')

    console.log('a chat')
    await open('search')
    await see('0.4 s', '.ag')
    check(await page.locator('.work').count() === 1 && /Worked for 6m/.test(await text('.work summary')), 'a finished turn is one line, with its answer under it')
    check(await page.locator('.ag strong').count() === 1 && await page.locator('.ag table').count() === 1, 'the answer is drawn as markdown')
    check((await page.$$('.sg')).length === 3, 'the suggested replies are above the field')
    const wide = await page.$$eval('.sess .scroll, .sess .scroll *:not(.wide *):not(pre *), body', (all) => all.filter((n) => n.getBoundingClientRect().right > innerWidth + 1).map((n) => n.outerHTML.slice(0, 90)))
    check(!wide.length, `nothing makes the page wider than the phone ${wide}`)
    await shot('chat')
    await page.fill('#msg', 'x')
    check((await page.$$('.sg')).length === 0, 'and they go while you type')
    await page.fill('#msg', '')
    check((await page.$$('.sg')).length === 3, 'and come back with an empty field')
    await page.click('.work summary')
    await page.click('.work .tool >> text=Read 1 file, edited 1 file')
    await page.click('text=Edit src/search/query.ts')
    await see('page(50)', '.cd .a')
    check(true, 'an edit opens as its diff')
    await page.click('.tt')
    check(/State\s*#?idle|State\s*idle/.test(await text('#facts')) && /main/.test(await text('#facts')), 'the details are behind the header')
    await page.click('.tt')

    console.log('sending')
    await page.fill('#msg', 'drop the old index')
    const go = await page.locator('#go').boundingBox()
    for (let i = 0; i < 2; i++) await page.touchscreen.tap(go.x + 20, go.y + 20)
    await see('drop the old index', '.me')
    await until('the agent to work', async () => await page.getAttribute('#go', 'aria-label') === 'Stop the agent')
    check(calls('send').length === 1 && calls('interrupt').length === 0, 'a double tap on Send sends one line and stops nothing')
    check(calls('send')[0].params.from === 'Pixel', 'the line says which phone it is from')
    await until('one bubble', async () => await page.locator('.me', { hasText: 'drop the old index' }).count() === 1)
    check(!/from/.test(await page.locator('.mw').last().innerText()), 'and has no label on the phone that sent it')
    await new Promise((r) => setTimeout(r, 850))
    await page.click('#go')
    await see('Stopping', '.busy')
    check(calls('interrupt').length === 1, 'Stop stops the agent after that')
    rowOf('search').state = turn('interrupted')
    threads[ids.search].push(block(1010, { kind: 'note', text: 'Interrupted' }))
    moved()
    await see('Interrupted', '.end')
    check(await page.getAttribute('#go', 'aria-label') === 'Send', 'and the button is Send again')

    await open('retry')
    await see('Working', '.busy')
    check(await page.locator('.work').count() === 0, 'a turn that goes on is drawn in full')
    await page.fill('#msg', 'use four tries')
    await page.click('#go')
    await see('goes in after this turn', '.stat')
    await until('the queue', async () => await page.locator('text=Take it back').count() === 1)
    check(await page.locator('.me.st').count() === 1, 'a line for a working agent waits, and is there once')
    await shot('queued')
    await page.click('text=Take it back')
    await until('the words back', async () => await page.inputValue('#msg') === 'use four tries')
    check(await page.locator('.me.st').count() === 0, 'and can be taken back to write on')
    rowOf('retry').inbox = 0
    await page.fill('#msg', '')

    await open('sleep')
    desk.drop = true
    await page.fill('#msg', 'go on')
    await page.click('#go')
    await see('Not sent', '.er')
    check(true, 'a line whose answer was lost stays, with a way to send it again')
    await shot('failed')
    const first = calls('send').at(-1).id
    threads[ids.sleep].pop()
    await until('the desktop back', async () => await page.locator('#sessbar').isHidden())
    const again = page.locator('.er', { hasText: 'Not sent' })
    if (await again.count()) await again.click()
    await until('the second try', () => calls('send').at(-1).params.text === 'go on')
    check(calls('send').at(-1).id === first, 'and that is the same request, so it is not done twice')
    await until('one line', async () => await page.locator('.me', { hasText: 'go on' }).count() === 1)
    desk.refuse = 'that session is gone'
    rowOf('sleep').state = turn('turn_complete')
    moved()
    await page.fill('#msg', 'and this')
    await page.click('#go')
    await see('that session is gone', '.er')
    const refused = calls('send').at(-1).id
    desk.refuse = null
    await page.click('text=Send it again')
    await until('the line taken', () => calls('send').at(-1).id !== refused)
    check(true, 'a refusal is said, and the next try is a new request')

    console.log('questions')
    await open('dates')
    await see('Which date format', '.ask h2')
    await until('the steps', async () => await page.locator('.tool').count() > 0)
    check(await page.isDisabled('#msg'), 'an open question takes no line')
    await shot('question')
    await page.locator('.op').nth(1).dblclick()
    await until('the choice', () => calls('choose').length > 0)
    check(calls('choose').length === 1 && calls('choose')[0].params.option === 1 && calls('choose')[0].params.question === rowOf('dates').asking.id, 'a pressed option is one answer, to that question')
    check(await page.locator('.back b').innerText() === '2', 'the back arrow counts the other sessions that wait on you')
    await open('ship')
    await see('Merge the importer', '.ask h2')
    check(await page.locator('.ask .cd .a').count() > 0, 'a change under a question is drawn as one')
    await shot('ask')
    await page.fill('#msg', 'after the holiday')
    await page.click('#go')
    await until('the answer', () => calls('answer').length > 0)
    const { answer, text: reason } = calls('answer')[0].params
    check(answer === 'no' && reason === 'after the holiday', 'what you type under a question is its answer in words')
    await open('perm')
    await see('rm -r build', '.ask')
    check(await page.isDisabled('#msg') && await page.locator('.op').count() === 0, 'a permission is shown, and is for the desktop')
    await shot('permission')

    console.log('drafts')
    await open('cart')
    check(/from iPad/.test(await text('.mw')), 'a line of another device says so')
    drafts[ids.cart].desk = { text: 'and check the mobile page', whole: true }
    await open('ship')
    await open('cart')
    await see('and check the mobile page', '.draft')
    await shot('draft')
    await page.click('text=Continue here')
    await until('the words', async () => await page.inputValue('#msg') === 'and check the mobile page')
    check(calls('draft_take').length === 1, 'what was typed at the desktop comes here by a press')
    await page.fill('#msg', 'half a line')
    await until('the host to have it', () => drafts[ids.cart].draft.text === 'half a line')
    drafts[ids.cart].draft = { text: 'from the other one', from: 'iPad', rev: 50 }
    rowOf('cart').draft = 50
    moved()
    await see('Draft from iPad', '.draft')
    check(await page.inputValue('#msg') === 'half a line', 'another device never changes what you type')
    await page.click('text=Continue here')
    check(/from the other one\n\nhalf a line/.test(await page.inputValue('#msg')), 'and a press keeps both')
    await page.fill('#msg', 'over a closed app')
    await page.close()
    page = watch(await context.newPage())
    await page.goto(`${site.at}#s/${ids.cart}`)
    await until('the words back', async () => await page.inputValue('#msg') === 'over a closed app')
    check(true, 'what you typed is there after the app was closed')
    await page.goBack()
    await see('web-app', '.co')
    check(await page.evaluate(() => location.hash) === '', 'an app that starts on a chat has the list under it')
    for (const name of ['dates', 'cart', 'search']) await push(name)
    check(await page.evaluate(() => location.hash) === `#s/${ids.search}`, 'a notification opens its session')
    await page.click('.back')
    await until('the list', () => page.evaluate(() => !document.querySelector('.in') && location.hash === ''))
    check(true, 'three of them are one step back to the list')
    // The one it was started on: WebKit once put it in the place of the list.
    await open('cart')
    await page.fill('#msg', '')
    await page.click('.back')
    await see('web-app', '.co')
    check(true, 'and the session it started on is one step from the list as well')

    console.log('a new session')
    await page.locator('.add button', { hasText: 'Main' }).nth(1).click()
    await see('main takes one session', '.more')
    check(await page.isDisabled('#msg'), 'a main that is in use is refused, by the name of who has it')
    await page.click('.back')
    await page.locator('.add button', { hasText: 'Worktree' }).first().click()
    await page.fill('#msg', 'write the release notes')
    await page.click('.back')
    await see('write the release notes', '.rail .s')
    check(calls('start').length === 0, 'one you wrote and did not send is a draft in the list')
    await page.reload()
    await page.locator('.rail .s', { hasText: 'write the release notes' }).click()
    await until('the text', async () => await page.inputValue('#msg') === 'write the release notes')
    check(true, 'and is there after the app was closed')
    await shot('new')
    await page.click('#go')
    await until('the session', () => page.evaluate((id) => location.hash === `#s/${id}`, ids.fresh ?? 'x'))
    await see('write the release notes', '.me')
    const begun = calls('start')[0].params
    check(begun.in === 'worktree' && begun.checkout === '/work/web-app' && begun.from === 'Pixel', 'it starts with its message')
    await until('once', async () => await page.locator('.me').count() === 1)

    console.log('the archive')
    desk.past = [{ ...row(50, 'The old importer', { state: 'archived', resumable: true }), created_ms: 3_600_000, resumable: true }]
    ids.old = desk.past[0].id
    threads[ids.old] = [you(0, 'import it'), agent(50, 'Imported.')]
    await page.click('.back')
    await page.locator('.add button', { hasText: 'Archived' }).first().click()
    await page.locator('.past .s', { hasText: 'The old importer' }).click()
    await see('Imported.', '.ag')
    check(await page.isDisabled('#msg'), 'a past conversation is there to read')
    await shot('archived')
    await page.click('text=Continue this chat')
    await until('the resume', () => calls('resume').length === 1)
    // The answer moves the address, so leave after it. Going back in the same moment failed
    // once, in WebKit on the CI runner, and could not be made to fail again.
    await until('its own address', () => page.evaluate((id) => location.hash === `#s/${id}`, ids.old))
    check(calls('resume')[0].params.session === ids.old, 'and to go on with')

    console.log('notifications')
    if (!apple) await notifications()

    console.log('away')
    await open('search')
    await see('0.4 s', '.ag')
    if (!apple) await page.evaluate(() => navigator.serviceWorker.ready)
    leave(false)
    await see('The desktop is closed', '#sessbar')
    check(await page.isDisabled('#msg') && /0\.4 s/.test(await text('#col')), 'a desktop that is closed leaves the chat to read, and nothing to send')
    await shot('offline')
    desk.relay = false
    for (const ws of sockets) await ws.close()
    // No service worker there, so the files still have to come from somewhere.
    if (!apple) {
      site.close()
      await context.setOffline(true)
    }
    await page.reload()
    await see('0.4 s', '.ag')
    check(true, apple ? 'the chat opens without the relay' : 'the app and the chat open with no network at all')
    await page.click('.back')
    await see('No connection', '#listbar')
    check((await page.$$('.rail .s')).length > 5, 'and so does the list')
    await shot('offline-list')
    await open('perm').catch(() => {})
    await context.setOffline(false)
    desk.relay = desk.there = true
    await page.evaluate(() => dispatchEvent(new Event('online')))
    await until('the connection', async () => await page.locator('#sessbar').isHidden(), { timeout: 20_000 })
    check(true, 'and it finds the desktop again')

    console.log('this phone')
    await page.click('.back')
    await page.click('#tosettings')
    await see('the-desktop', 'h2')
    await shot('settings')
    await page.click('text=Remove chats from this phone')
    await see('Removed from this phone', '.pb')
    const kept = () => page.evaluate(() => new Promise((resolve) => {
      const ask = indexedDB.open('orchd', 1)
      ask.onsuccess = () => { const all = ask.result.transaction('chats').objectStore('chats').count(); all.onsuccess = () => resolve(all.result) }
    }))
    check(await kept() === 0, 'the chats can be removed')
    desk.machine = null
    for (const ws of sockets) await ws.close()
    await see('The desktop ended the pairing', 'p')
    check(true, 'a pairing that the desktop ended asks for a new one')
    check(!wrong.length, `nothing was refused or thrown in the page ${wrong.join(' | ')}`)
  } catch (e) {
    failed++
    console.error(e)
    console.error(`at ${page.url()}\n${await page.locator('#app').innerText().catch(() => '')}`)
    console.error(wrong.join('\n'))
    await page.screenshot({ path: path.join(repoRoot, 'target/phone-check-failed.png') }).catch(() => {})
  } finally {
    await browser.close()
    site.close()
  }
  console.log(failed ? `${failed} failed` : 'all ok')
  process.exit(failed ? 1 : 0)
}
if (process.argv[1] === new URL(import.meta.url).pathname) await main()
