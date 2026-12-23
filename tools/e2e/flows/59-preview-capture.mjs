// `orch preview capture` against a page rendered by its own script: the copy
// passes the screenshot check and stands alone, `orch preview open` puts it on the
// session, and a stylesheet the browser gets but the capture cannot fetch fails the
// check by name.
//
// Through the real `orch` and the real Chrome, like flow 58 drives `orch refine`,
// because the capture's whole value is the round trip through a browser that no
// unit test reaches: what Chrome serialises, what it fetches, what it paints.

import assert from 'node:assert/strict'
import { execFile } from 'node:child_process'
import fs from 'node:fs'
import http from 'node:http'
import path from 'node:path'
import { repoRoot } from '../harness.mjs'

const ORCH = path.join(repoRoot, 'target/debug/orch')

export const name = 'a captured page matches the live one, a lost stylesheet fails the check, and a comment travels with an answer'
export const options = { refinePreview: true }

/** A page whose content only exists once its script has run, styled from a
 *  stylesheet whose background is far from Chrome's default white — so a capture
 *  that lost either the script's output or the stylesheet repaints the screen. */
function site() {
  const files = {
    '/settings': ['text/html', `<!doctype html><html><head><meta charset="utf-8">
      <link rel="stylesheet" href="/assets/app.css"></head>
      <body><div id="root"></div>
      <script>document.getElementById('root').innerHTML =
        '<h1 class="title">Notifications</h1><p class="lede">Rendered by script</p>'</script></body></html>`],
    '/assets/app.css': ['text/css', 'body{margin:0;background:#1e3a5f;color:#fff;font:24px sans-serif}.title{padding:40px}'],
  }
  let refuseCurl = false
  const server = http.createServer((req, res) => {
    // An asset behind a login: the browser that rendered the page has the cookie,
    // the capture's own fetch does not. The live page keeps its stylesheet and the
    // copy loses it, which is the case the check exists for.
    const locked = refuseCurl && /^curl\//.test(req.headers['user-agent'] ?? '')
    const hit = locked ? undefined : files[req.url]
    if (!hit) { res.writeHead(404); res.end(); return }
    res.writeHead(200, { 'content-type': hit[0] })
    res.end(hit[1])
  })
  return new Promise((resolve) => server.listen(0, '127.0.0.1', () =>
    resolve({ server, port: server.address().port, lock: () => { refuseCurl = true } })))
}

export async function run(t) {
  assert.ok(fs.existsSync(path.join(t.cfg, 'plugin/skills/preview/SKILL.md')), 'the preview skill was not written')
  const { session } = await t.api('POST', '/api/worktree', { name: 'preview' })
  await t.settled(session)
  const s = await t.session(session)
  const env = {
    ...process.env,
    ORCH_URL: `http://127.0.0.1:${t.port}`,
    ORCH_SESSION_ID: session,
    ORCH_ASK_TOKEN: t.askToken(session),
  }
  /* **Async, never `execFileSync`.** The site is served from this same process,
     and a synchronous call blocks its event loop: Chrome then waits for a page
     the server can never send, and the flow hangs until something kills it. */
  const orch = (args) => new Promise((resolve) => {
    execFile(ORCH, args, { env, cwd: s.cwd, encoding: 'utf8', timeout: 120_000 },
      (e, out, err) => resolve({ code: e ? (e.code ?? 1) : 0, text: `${out}${err}` }))
  })
  const { server, port, lock } = await site()
  try {
    const url = `http://127.0.0.1:${port}/settings`
    const captured = await orch(['preview', 'capture', url, '--width', '800', '--height', '600'])
    const said = captured.text
    assert.equal(captured.code, 0, said)
    assert.match(said, /1 stylesheet/, said)
    assert.match(said, /matches the live page/, said)
    const page = path.join(s.cwd, '.plan/preview/settings/index.html')
    const html = fs.readFileSync(page, 'utf8')
    assert.match(html, /Rendered by script/, 'the DOM was read before the script ran')
    assert.doesNotMatch(html, /<script/i, 'a script survived into the capture')
    assert.match(html, /href="assets\/1-app\.css"/, 'the stylesheet was not made local')

    const opened = await orch(['preview', 'open', '.plan/preview/settings/index.html'])
    assert.match(opened.text, /Preview tab shows/, opened.text)
    const mine = (await t.state()).sessions.find((x) => x.id === session)
    assert.equal(mine.preview.path, '.plan/preview/settings/index.html')
    assert.equal(mine.preview.opened, 1)
    await t.api('POST', `/api/session/${session}/preview-open`, { path: '.plan/preview/settings/index.html' })
    const again = (await t.state()).sessions.find((x) => x.id === session)
    assert.equal(again.preview.opened, 2, 'a second open of the same page is a new count, so the tab reloads')
    await assert.rejects(t.api('POST', `/api/session/${session}/preview-open`, { path: '../outside.html' }), /leaves/)

    // A comment and a refinement answer travel in one Send, and `orch wait` prints both.
    await t.api('POST', `/api/session/${session}/queue/item`, { source: 'preview', ref: 'body > h1', text: 'on h1 "Notifications"\nbigger' })
    await t.api('POST', `/api/session/${session}/queue/item`, { source: 'refine', ref: 'q1', text: 'Yes' })
    await t.api('POST', `/api/session/${session}/queue/send`)
    const both = await orch(['wait'])
    assert.equal(both.code, 0, both.text)
    assert.match(both.text, /^sent: 2/, both.text)
    assert.match(both.text, /preview · body > h1\n {2}on h1 "Notifications"\n {2}bigger/, both.text)
    assert.match(both.text, /refine · q1\n {2}Yes/, both.text)

    // The stylesheet is now the browser's only: the copy is unstyled, the live page
    // is not, and the check fails naming the file it could not fetch.
    lock()
    const failed = await orch(['preview', 'capture', url, '--out', '.plan/preview/broken', '--width', '800', '--height', '600'])
    assert.notEqual(failed.code, 0, `a capture with no stylesheet passed: ${failed.text}`)
    assert.match(failed.text, /missing: http:\/\/127\.0\.0\.1:\d+\/assets\/app\.css/, failed.text)
    assert.match(failed.text, /check failed/, failed.text)
  } finally {
    server.close()
  }
}
