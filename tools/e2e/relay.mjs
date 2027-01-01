#!/usr/bin/env node
// A phone on a real relay, against a real host.
//
//   mise run relay-check
//
// `crates/orchd-serve/src/relay/` speaks Happy's protocol from reading its source, and its
// own tests speak to a relay written from the same reading. This one runs the published
// server, and the phone is the official Socket.IO client with TweetNaCl: nothing in it
// shares code or an assumption with the host.
//
// Not in CI, because the server is 400 packages from a registry for one check. Run it after
// a change in `relay/` or in `phone/js/{keys,socket,host}.js`, and after raising `SERVER`.

import assert from 'node:assert/strict'
import crypto from 'node:crypto'
import fs from 'node:fs'
import { createRequire } from 'node:module'
import http from 'node:http'
import net from 'node:net'
import os from 'node:os'
import path from 'node:path'
import tls from 'node:tls'
import { execFileSync, spawn } from 'node:child_process'

const SERVER = ['happy-server-self-host@1.1.11', 'socket.io-client@4.8.1', 'tweetnacl@1.0.3']
/** Server 1.1.11 has Prisma 6 and asks for the adapter of Prisma 7, which gives back bytes
 *  that Prisma 6 cannot read: with the built-in database, no machine can register. */
const OVERRIDES = { 'pglite-prisma-adapter': '0.6.1' }

/** The packages, installed once for each set of versions. */
function install() {
  const key = crypto.createHash('sha256').update(JSON.stringify([SERVER, OVERRIDES])).digest('hex').slice(0, 12)
  const dir = path.join(process.env.XDG_CACHE_HOME ?? path.join(os.homedir(), '.cache'), 'orchd-relay-check', key)
  const server = path.join(dir, 'node_modules/happy-server-self-host')
  if (!fs.existsSync(path.join(dir, 'ready'))) {
    fs.mkdirSync(dir, { recursive: true })
    fs.writeFileSync(path.join(dir, 'package.json'), JSON.stringify({ private: true, overrides: OVERRIDES }))
    const run = (cwd, ...argv) => execFileSync(argv[0], argv.slice(1), { cwd, stdio: 'inherit' })
    // No scripts of 400 packages; the one that the server needs is the line below.
    run(dir, 'npm', 'install', '--ignore-scripts', '--no-audit', '--no-fund', ...SERVER)
    run(server, 'npx', 'prisma', 'generate', '--schema=prisma/schema.prisma')
    fs.writeFileSync(path.join(dir, 'ready'), '')
  }
  return { require: createRequire(path.join(dir, 'x.js')), bin: path.join(server, 'bin/happy-server.cjs') }
}

const freePort = () => new Promise((resolve) => {
  const s = net.createServer().listen(0, '127.0.0.1', () => {
    const { port } = s.address()
    s.close(() => resolve(port))
  })
})

const { require, bin } = install()
const nacl = require('tweetnacl')
const { io } = require('socket.io-client')

const b64 = (bytes) => Buffer.from(bytes).toString('base64')
const bytes = (text, from = 'base64') => new Uint8Array(Buffer.from(text, from))

/** `deriveKey` of Happy's app, for a path of one. */
function deriveKey(secret, usage, index) {
  const hmac = (key, data) => crypto.createHmac('sha512', key).update(data).digest()
  const root = hmac(`${usage} Master Seed`, secret)
  return hmac(root.subarray(32), Buffer.concat([Buffer.from([0]), Buffer.from(index)])).subarray(0, 32)
}
const seal = (key, value) => {
  const iv = crypto.randomBytes(12)
  const c = crypto.createCipheriv('aes-256-gcm', key, iv)
  const body = Buffer.concat([c.update(JSON.stringify(value)), c.final()])
  return b64(Buffer.concat([Buffer.from([0]), iv, body, c.getAuthTag()]))
}
const open = (key, sealed) => {
  const all = Buffer.from(sealed, 'base64')
  const d = crypto.createDecipheriv('aes-256-gcm', key, all.subarray(1, 13))
  d.setAuthTag(all.subarray(-16))
  return JSON.parse(Buffer.concat([d.update(all.subarray(13, -16)), d.final()]).toString())
}
const sealBox = (data, to) => {
  const once = nacl.box.keyPair()
  const nonce = nacl.randomBytes(24)
  return b64(Buffer.concat([once.publicKey, nonce, nacl.box(data, nonce, to, once.secretKey)]))
}
const openBox = (all, mine) => nacl.box.open(all.subarray(56), all.subarray(32, 56), all.subarray(0, 32), mine)

const data = fs.mkdtempSync(path.join(os.tmpdir(), 'orchd-relay-'))
const port = await freePort()
const url = `http://127.0.0.1:${port}`

// The host comes in over TLS, as it does to a relay behind a proxy, with a certificate that
// this machine is told to trust. Both `curl` and the socket read this variable.
const [cert, certKey] = ['cert.pem', 'key.pem'].map((f) => path.join(data, f))
execFileSync('openssl', ['req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-days', '1', '-subj', '/CN=localhost',
  '-addext', 'subjectAltName=DNS:localhost', '-addext', 'basicConstraints=critical,CA:FALSE',
  '-keyout', certKey, '-out', cert], { stdio: 'ignore' })
process.env.SSL_CERT_FILE = cert
const proxy = tls.createServer({ cert: fs.readFileSync(cert), key: fs.readFileSync(certKey) }, (from) => {
  const to = net.connect(port, '127.0.0.1')
  from.pipe(to).pipe(from)
  for (const [one, other] of [[from, to], [to, from]]) {
    one.on('error', () => other.destroy())
    one.on('close', () => other.destroy())
  }
})
await new Promise((resolve) => proxy.listen(0, '127.0.0.1', resolve))
const secure = `https://localhost:${proxy.address().port}`

// Only now: the harness takes the environment of its daemons when it is loaded.
const { sandbox, until } = await import('./harness.mjs')
const { serveSite } = await import('./phone.mjs')
const { chromium } = await import('playwright-core')
const t = await sandbox({ host: true, turns: 0 })
const env = {
  ...process.env, HANDY_MASTER_SECRET: 'for this check only', HOST: '127.0.0.1', PORT: String(port),
  PUBLIC_URL: url, DATA_DIR: data, PGLITE_DIR: path.join(data, 'pglite'), METRICS_ENABLED: 'false',
}
const log = path.join(data, 'relay.log')
let relay
const serve = async () => {
  // The server itself and not its `bin`, which is a second process to end.
  const main = path.join(path.dirname(bin), '../dist/standalone.mjs')
  const out = fs.openSync(log, 'a')
  relay = spawn(process.execPath, [main, 'serve'], { env, cwd: path.dirname(path.dirname(main)), stdio: ['ignore', out, out] })
  await until('the relay', () => fetch(url).then(() => true, () => false), { timeout: 20_000 })
}
const stop = () => new Promise((resolve) => { relay.once('exit', resolve); relay.kill('SIGKILL') })
const say = (what) => console.log(`  ok  ${what}`)

/** The code on the desktop's screen, as a film for the camera of Chrome. */
function film({ size, path: squares }) {
  const scale = 8
  const side = (size + 8) * scale
  const luma = Buffer.alloc(side * side, 255)
  for (const [, x, y, w] of squares.matchAll(/M(\d+),? ?(\d+)h(\d+)v1h-\d+z/g)) {
    for (let row = 0; row < scale; row++) {
      const from = ((+y + 4) * scale + row) * side + (+x + 4) * scale
      luma.fill(0, from, from + +w * scale)
    }
  }
  const file = path.join(data, 'code.y4m')
  const grey = Buffer.alloc((side / 2) ** 2 * 2, 128)
  fs.writeFileSync(file, Buffer.concat([Buffer.from(`YUV4MPEG2 W${side} H${side} F10:1 Ip A1:1 C420jpeg\nFRAME\n`), luma, grey]))
  return file
}

/** The app itself in Chrome: it scans the code, starts a session and writes to it. */
async function theApp(t, code) {
  const site = await serveSite()
  const browser = await chromium.launch({ channel: 'chrome', args: ['--no-sandbox',
    '--use-fake-ui-for-media-stream', '--use-fake-device-for-media-stream', `--use-file-for-fake-video-capture=${film(code)}`] })
  const context = await browser.newContext({ viewport: { width: 390, height: 844 }, ignoreHTTPSErrors: true })
  const page = await context.newPage()
  const wrong = []
  page.on('pageerror', (e) => wrong.push(String(e)))
  try {
    await page.goto(site.at)
    await page.fill('#from', 'Pixel')
    await page.click('text=Scan the code >> nth=-1')
    await page.locator('.rail .co').waitFor({ timeout: 40_000 })
    say('the app scans the code with its camera, and has the list')
    await page.locator('.add button', { hasText: 'Worktree' }).click()
    await page.fill('#msg', 'hello from the app')
    await page.click('#go')
    await page.locator('.me', { hasText: 'hello from the app' }).waitFor({ timeout: 40_000 })
    await page.locator('.ag').waitFor({ timeout: 40_000 })
    await until('the line to be the host\'s own', async () => await page.locator('.me').count() === 1 && await page.locator('.stat').count() === 0)
    say('it starts a session, and shows what the agent answers')
    await page.fill('#msg', 'and once more')
    await page.click('#go')
    await until('the second answer', async () => await page.locator('.ag').count() === 2, { timeout: 40_000, context: () => page.locator('#col').innerText() })
    say('a line goes to the agent, and its answer comes back')
    assert.deepEqual(wrong, [])
  } catch (e) {
    console.error(await page.locator('#app').innerText().catch(() => ''), wrong)
    await page.screenshot({ path: 'target/relay-check-failed.png' }).catch(() => {})
    throw e
  } finally {
    await browser.close()
    site.close()
  }
}

/** A browser that takes notifications, with the push service behind it. It opens them as
 *  RFC 8291 says, in code that is not the host's. */
async function aBrowser() {
  const mine = crypto.createECDH('prime256v1')
  const auth = crypto.randomBytes(16)
  const got = []
  const expand = (secret, salt, info, n) => Buffer.from(crypto.hkdfSync('sha256', secret, salt, info, n))
  const server = http.createServer(async (req, res) => {
    const body = Buffer.concat(await req.toArray())
    const [salt, theirs, sealed] = [body.subarray(0, 16), body.subarray(21, 86), body.subarray(86)]
    const secret = expand(mine.computeSecret(theirs), auth, Buffer.concat([Buffer.from('WebPush: info\0'), mine.getPublicKey(), theirs]), 32)
    const d = crypto.createDecipheriv('aes-128-gcm', expand(secret, salt, 'Content-Encoding: aes128gcm\0', 16), expand(secret, salt, 'Content-Encoding: nonce\0', 12))
    d.setAuthTag(sealed.subarray(-16))
    got.push(JSON.parse(Buffer.concat([d.update(sealed.subarray(0, -16)), d.final()]).subarray(0, -1)))
    res.writeHead(201).end()
  })
  const p256dh = mine.generateKeys('base64url')
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve))
  return { got, close: () => server.close(), address: { endpoint: `http://127.0.0.1:${server.address().port}/1`, p256dh, auth: auth.toString('base64url') } }
}
let socket
let browser
let failed = false
try {
  execFileSync(process.execPath, [bin, 'migrate'], { env, stdio: 'ignore' })
  await serve()

  // The phone makes its own account.
  const secret = crypto.randomBytes(32)
  const sign = nacl.sign.keyPair.fromSeed(new Uint8Array(secret))
  const seed = deriveKey(secret, 'Happy EnCoder', 'content')
  const content = nacl.box.keyPair.fromSecretKey(
    new Uint8Array(crypto.createHash('sha512').update(seed).digest().subarray(0, 32)))
  const post = async (route, body, token) => {
    const headers = { 'content-type': 'application/json', ...(token && { authorization: `Bearer ${token}` }) }
    const res = await fetch(url + route, { method: 'POST', headers, body: JSON.stringify(body) })
    assert.equal(res.status, 200, `${route}: ${await res.clone().text()}`)
    return res.json()
  }
  const challenge = nacl.randomBytes(32)
  const { token } = await post('/v1/auth', {
    publicKey: b64(sign.publicKey), challenge: b64(challenge),
    signature: b64(nacl.sign.detached(challenge, sign.secretKey)),
  })
  const machines = async () =>
    (await fetch(`${url}/v1/machines`, { headers: { authorization: `Bearer ${token}` } })).json()

  const { origin, searchParams } = new URL(t.hostUrl)
  const headers = { 'x-orch-token': searchParams.get('token') }
  const view = async () => (await fetch(`${origin}/api/host/relay`, { headers })).json()
  const becomes = (what, test, timeout = 20_000) =>
    until(what, async () => { const v = await view(); return test(v) && v }, { timeout, context: async () => JSON.stringify(await view()) })
  const code = async () => {
    await t.host('/api/host/relay/pair', { url: secure })
    const { link } = await becomes('a code the relay knows', (v) => v?.state === 'pairing' && v.why === null)
    const q = new URLSearchParams(link.slice(link.indexOf('?')))
    assert.equal(q.get('relay'), secure)
    const publicKey = b64(bytes(q.get('key'), 'base64url'))
    await until('the request on the relay', async () => {
      const res = await fetch(`${url}/v1/auth/request/status?publicKey=${encodeURIComponent(publicKey)}`)
      return (await res.json()).status === 'pending'
    }, { context: async () => JSON.stringify(await view()) })
    return { publicKey, secret: bytes(q.get('secret'), 'base64url') }
  }
  const approve = ({ publicKey }, secret) => post('/v1/auth/response', {
    publicKey, response: sealBox(Buffer.concat([Buffer.from([0]), content.publicKey, secret]), bytes(publicKey)),
  }, token)

  assert.equal((await view()).state, 'off')

  await approve(await code(), crypto.randomBytes(32))
  await becomes('the refusal', (v) => v.state === 'off' && /did not scan/.test(v.why))
  assert.deepEqual(await machines(), [])
  say('an approval without the secret of the code pairs nothing')

  const scanned = await code()
  await approve(scanned, scanned.secret)
  await becomes('the desktop on the relay', (v) => v.state === 'paired' && v.online)
  assert.equal(fs.statSync(path.join(t.cfg, 'relay.json')).mode & 0o777, 0o600)
  const [machine] = await machines()
  const wrapped = bytes(machine.dataEncryptionKey)
  assert.equal(wrapped[0], 0)
  const key = openBox(wrapped.subarray(1), content.secretKey)
  assert.ok(key, 'the machine key opens for the account')
  assert.equal(open(key, machine.metadata).name, os.hostname())
  say('a phone that scanned the code is paired, and holds the machine key')

  const states = []
  socket = io(url, {
    path: '/v1/updates', transports: ['websocket'], auth: { token, clientType: 'user-scoped' },
  })
  socket.on('update', ({ body }) => {
    if (body.t === 'update-machine' && body.daemonState) states.push(open(key, body.daemonState.value).rev)
  })
  await new Promise((resolve, reject) => { socket.on('connect', resolve); socket.on('connect_error', reject) })
  const send = async (request) => {
    const said = await socket.timeout(40_000).emitWithAck('rpc-call', { method: `${machine.id}:orchd`, params: seal(key, request) })
    assert.equal(said.ok, true, said.error)
    const answer = open(key, said.result)
    assert.equal(answer.id, request.id)
    return answer
  }
  const request = (method, params = {}) => ({ id: crypto.randomUUID(), at: Date.now(), method: `orchd.${method}`, params })

  const list = await until('the project in the list', async () => {
    const { ok } = await send(request('snapshot'))
    return ok.checkouts[0]?.live && ok
  })
  const timed = []
  for (let i = 0; i < 20; i++) {
    const from = performance.now()
    await send(request('snapshot'))
    timed.push(performance.now() - from)
  }
  say(`the session list comes over the relay, in ${timed.sort((a, b) => a - b)[10].toFixed(1)} ms at the median`)

  const start = request('start', { checkout: list.checkouts[0].path, in: 'main', text: 'hello from a phone', from: 'Pixel' })
  const first = await send(start)
  assert.ok(first.ok.session, JSON.stringify(first))
  assert.deepEqual(await send(start), first)
  const { ok: now } = await send(request('snapshot'))
  assert.equal(now.checkouts[0].sessions.length, 1)
  say('a session starts, and the same request again starts no second one')

  await until('the revision of that list', () => states.at(-1) >= now.rev, { context: () => JSON.stringify({ states, rev: now.rev }) })
  say('the relay says which revision the list is at')

  assert.match((await send(request('shell'))).error, /does not know/)
  say('what is not on the list of methods is refused')

  browser = await aBrowser()
  assert.ok((await send(request('push_key'))).ok.key)
  assert.deepEqual((await send(request('push_on', { ...browser.address, hello: true }))).ok, { on: true })
  assert.equal(browser.got.length, 1, 'turning them on shows one')
  const to = { checkout: list.checkouts[0].path, session: first.ok.session }
  /** A turn of the agent, and what came of it 8 s after it ended. */
  const turn = async (meanwhile) => {
    browser.got.length = 0
    const is = (what) => until(what, async () => {
      const { state } = (await send(request('snapshot'))).ok.checkouts[0].sessions[0]
      return (state.reason ?? state.state) === what
    })
    // Held, because this agent's turn is 60 ms and the list moves twice a second.
    t.hold(true)
    assert.ok((await send(request('send', { ...to, text: 'another turn' }))).ok)
    await is('working')
    t.hold(false)
    await is('turn_complete')
    for (const until = Date.now() + 8_000; Date.now() < until;) {
      await meanwhile()
      await new Promise((resolve) => setTimeout(resolve, 500))
    }
    return browser.got
  }
  const [one, ...more] = await turn(() => {})
  assert.equal(one?.session, to.session)
  assert.match(one.body, /^is done · /)
  assert.deepEqual(more, [])
  say('a session that is done tells the phone, by its name and state')
  assert.deepEqual(await turn(() => t.host('/api/host/desk', { here: true })), [])
  await t.host('/api/host/desk', { here: false })
  say('and not while somebody is at the desktop')
  assert.deepEqual(await turn(() => send(request('thread', to))), [])
  say('or while the phone reads that conversation')

  await stop()
  await becomes('the desktop off the relay', (v) => !v.online && v.why)
  await serve()
  await becomes('the desktop on the relay again', (v) => v.online, 40_000)
  await until('the phone as well', () => socket.connected, { timeout: 20_000 })
  assert.ok((await send(request('snapshot'))).ok)
  say('a relay that restarts is found again')

  await t.host('/api/host/relay/unpair', {})
  assert.equal((await view()).state, 'off')
  assert.deepEqual(await machines(), [])
  for (const f of ['relay.json', 'push.json']) assert.ok(!fs.existsSync(path.join(t.cfg, f)), f)
  say('unpairing removes the key here and the machine there')

  await t.host('/api/host/relay/pair', { url: secure })
  const shown = await becomes('a code the relay knows', (v) => v.state === 'pairing' && v.why === null)
  await theApp(t, shown.code)
} catch (e) {
  failed = true
  console.error(e)
  console.error(t.log().split('\n').filter((l) => /relay/.test(l)).slice(-15).join('\n'))
  console.error(fs.existsSync(log) ? fs.readFileSync(log, 'utf8').split('\n').slice(-15).join('\n') : '')
} finally {
  socket?.disconnect()
  browser?.close()
  relay?.kill('SIGKILL')
  proxy.close()
  await t.stop()
  fs.rmSync(data, { recursive: true, force: true })
}
process.exit(failed ? 1 : 0)
