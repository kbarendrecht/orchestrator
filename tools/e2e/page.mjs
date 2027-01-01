#!/usr/bin/env node
// What the rendered page must never show, asserted in a real browser.
//
//   mise run page-check
//   mise run page-check -- --mac    the macOS chrome, simulated
//   mise run page-check -- --keep   keep the sandbox to read
//
// **Deliberately not screenshots.** A pixel baseline would police the one thing
// this repo changes most — `renderer-check`'s neighbour commits are nearly all
// layout and copy — so every intentional change would arrive as a red build and
// a blind `--update-snapshots`, which is the same habit as `--no-verify`. And it
// would police *Chrome*, while the app ships WebKitGTK and WKWebView.
//
// So this asserts the faults that are text rather than pixels, and every one of
// them has happened here:
//
//   * an unresolved `MOD` placeholder. The legend's chords are substituted at
//     boot and its *descriptions* were not, which shipped once.
//   * `undefined` or `NaN` in something a person reads. The review header spent
//     months reading its fallback because the daemon never sent `title` — a
//     missing field shows up exactly this way.
//   * two sets of window buttons. The board and the first-run page used to draw
//     their own chrome separately, and macOS grew a native titlebar beside ours
//     (#11). One page draws it now, and this is what keeps that true.
//   * a link the page would navigate to that is not `http`. `safeHref` is the one
//     rule and every `href =` goes through it; asserted by calling it, because a
//     rendered page has no such link in it to look at — which is the point.
//   * anything thrown during boot, which `pageerror` catches for free.
//   * two panes of chrome on a checkout with no forge. `unavailable` beside `off`,
//     each honest on its own, summing to a window that reads as a broken install.
//   * a confirm box in front of a reversible action, or none in front of a lossy
//     one. The rule lives at `confirmBox` in `core.js`; this is what holds it.
//   * a pane header clipping its own label. `Changes` read as `Chang…` at the
//     default width, which is a layout fault that shows up as missing words.
//   * a column of clipped paths in the search index. The line and the path were
//     both shrinkable, so flex squeezed the path's *box* while the rigid text in
//     it kept its size and ran off the pane. It needed a real monorepo to see —
//     every path in this sandbox is short — so the sandbox grows two files for it.
//   * a boot preflight finding that never leaves the log. `machine::check` knows
//     at startup that `gh` is missing or that `reviews_command` is not there, and
//     the window used to show only the symptom — `unavailable`, `off` — with the
//     cause in a file a launcher-started app has no terminal for.
//
// **And one gesture, which is a second contract in the same file.** The rail's
// session drag is behaviour rather than text, so it does not belong under the
// heading above — it is here because the alternative is a second script booting a
// second daemon and a second Chrome for twenty lines of assertion, and a gate
// nobody runs is the thing this repo spends its checks avoiding.
//
// **What it holds, measured by breaking it.** Dropping `sessionOrder` from the
// rail's paint signature fails both drag lines; dropping the `localStorage` write
// fails the reload line. What it does **not** hold is the mid-drag render guard
// (`rowDrag` in `rail.js`): removing that still passes, because a synthetic drag
// is over in a few milliseconds and the snapshot that would rebuild the rail
// under the pointer never lands inside it. That failure is a hand on a mouse, and
// nothing here can see it.

import { randomUUID } from 'node:crypto'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'

import { chromium } from 'playwright-core'
import { CLIP } from './clip.mjs'
import { git, sandbox, until } from './harness.mjs'

/* A Mac is a Mac without the flag too: the daemon tells the page so, and a run
   that thought otherwise pressed Ctrl at a page waiting for ⌘. */
const asMac = process.argv.includes('--mac') || process.platform === 'darwin'
/* **The modifier the *page* is waiting for, not the one this machine has.**
   `--mac` tells the page it is macOS, so `IS_MAC` is true and `appMod`/`modheld`
   want ⌘ — while `process.platform` on the runner still says linux. Reading the
   runner meant the simulated run pressed `Control` at a page waiting for `Meta`,
   and every modifier-click assertion would have failed for a reason that has
   nothing to do with the code. It never did fail only because nothing ran this
   file with `--mac`; the Linux job does now. */
const MOD_KEY = asMac || process.platform === 'darwin' ? 'Meta' : 'Control'
/** An app chord, spelled for whichever modifier the page is waiting for.
 *
 *  `appMod` is ⌘ on macOS and Ctrl elsewhere — one rule, two spellings — so a
 *  test that hardcodes `Control+Shift+F` is testing one of the two branches and
 *  silently skipping the other. */
const chord = (/** @type {string} */ rest) => `${MOD_KEY}+${rest}`
/** A chord the **browser** owns, which takes the runner's platform and never the
 *  simulated one. The mirror image of the note above, and it cost a red build:
 *  the textarea's undo is Chrome's, so it is `Ctrl+Z` on this runner however
 *  macOS the page has been told it is — and the `--mac` run pressed `⌘Z` at a
 *  Linux Chrome, which undoes nothing. Only for keys no app binding claims. */
const nativeChord = (/** @type {string} */ rest) =>
  `${process.platform === 'darwin' ? 'Meta' : 'Control'}+${rest}`
const keep = process.argv.includes('--keep')

let failed = false
const check = (ok, what) => {
  console.log(`  ${ok ? 'ok  ' : 'FAIL'}  ${what}`)
  if (!ok) failed = true
}

/* A `reviews_command` that is not there, so the boot preflight has something to
   find. Everything else here runs on a healthy sandbox; this one condition is
   deliberately broken, because the bar it raises is the assertion below. */
/* `ws` at info for the restart step at the end, which counts the daemon's own
   `pty client attached` lines; everything else stays at the suite's `warn`. */
const t = await sandbox({
  turns: 1,
  reviewsCommand: ['/nonexistent-orchd-probe'],
  log: 'warn,orchd_serve::ws=info',
})
let browser
try {
  const { session } = await t.api('POST', '/api/worktree', { name: 'page' })
  await t.settled(session)

  browser = await chromium.launch({ channel: 'chrome', handleSIGINT: false, args: ['--no-sandbox'] })
  const page = await browser.newPage({ viewport: { width: 1400, height: 900 } })
  /* **Playwright does not poll an async predicate**: its promise is truthy, so the wait
     ends on the first read, whatever it resolves to. Nine waits here were that, one of
     them failed CI at random, and the ones that only asked "did it end" could not fail.
     Thrown rather than rejected, so a `.catch` on the wait cannot hide it. */
  const poll = (fn, opts) => until('the page', () => page.evaluate(fn), opts)
  const plainWait = page.waitForFunction.bind(page)
  page.waitForFunction = (fn, ...rest) => {
    if (fn.constructor.name === 'AsyncFunction') throw new Error('waitForFunction reads an async predicate once; use poll')
    return plainWait(fn, ...rest)
  }
  page.on('pageerror', (e) => {
    console.error('  page error:', e.message)
    failed = true
  })

  if (asMac) {
    // The same amend `renderer.mjs` uses, and for the same reason: `platform`
    // and `chrome` are values the daemon substitutes into the page, so setting
    // them exercises the real branch rather than a stand-in for it.
    await page.addInitScript(() => {
      let held
      Object.defineProperty(window, '__ORCH__', {
        configurable: true,
        get: () => held,
        /* `mac`, which is the word the daemon sends and the word `IS_MAC` reads
           (`host.rs` and `core.js`). It said `macos` here, so this mode has never
           actually made the page believe it was macOS — every assertion under
           `--mac` was running the Linux branch, quietly. `renderer.mjs` had it
           right, which is why nothing noticed. */
        set: (v) => { held = { ...v, platform: 'mac', chrome: 'overlay' } },
      })
    })
  }

  await page.goto(`http://127.0.0.1:${t.port}/`, { waitUntil: 'domcontentloaded' })
  // `body.ready` is the page's own "I have a snapshot and I have drawn it".
  // Asserting on text before that would read an empty document and pass.
  await page.waitForFunction(() => document.body.classList.contains('ready'), null, { timeout: 15_000 })

  /* **`MOD +` zooms the whole board, the terminal and the diff with the chrome.**
     The settings' sizes are each their own, and the chord used to move only the
     interface's, so the pane you stare at stayed put. */
  {
    const sizes = () => page.evaluate(async () => {
      const { terms } = await import('/js/core.js')
      const css = getComputedStyle(document.documentElement)
      const probe = document.createElement('div')
      probe.style.fontSize = 'var(--code-px)'
      document.body.appendChild(probe)
      const code = parseFloat(getComputedStyle(probe).fontSize)
      probe.remove()
      return {
        fs: parseFloat(css.getPropertyValue('--fs')),
        term: [...terms.values()][0]?.term.options.fontSize ?? null,
        code,
      }
    })
    await poll(async () => (await import('/js/core.js')).terms.size > 0, { timeout: 15_000 })
    const before = await sizes()
    await page.keyboard.press(chord('='))
    const zoomed = await sizes()
    check(zoomed.fs > before.fs && zoomed.term > before.term && zoomed.code > before.code,
      `MOD + zooms the chrome, the terminal and the diff together, ${JSON.stringify(before)} → ${JSON.stringify(zoomed)}`)
    await page.keyboard.press(chord('0'))
    check(JSON.stringify(await sizes()) === JSON.stringify(before), 'and MOD 0 puts all three back')
  }

  /* **What opening will run is said before it runs.** With mise picked and no
     Claude Code version in it, opening edits the machine's mise config, so the
     review names the command, and stops naming it when mise is not the choice. */
  {
    const command = 'mise use -g claude-code@latest'
    const answers = {
      validate: { ok: true, git: true, name: 'fresh', path: '/tmp/fresh' },
      detect: {
        path: '/tmp/fresh', name: 'fresh', base_branch: 'main', base_branches: ['main'],
        repo: null, env_source: 'none', worktrees: '.claude/worktrees', processes: [],
        trusted: true, mise_setup: command,
      },
    }
    await page.route(/\/api\/host\/(validate|detect)$/, (r) => r.fulfill({
      contentType: 'application/json',
      headers: { 'access-control-allow-origin': '*' },
      body: JSON.stringify(answers[r.request().url().split('/').pop()]),
    }))
    await page.evaluate(async () => (await import('/js/open.js')).reviewAndAdd('/tmp/fresh'))
    await page.waitForSelector('#opreview:not([hidden])', { timeout: 5000 })
    const note = () => page.$eval('#openvnote', (n) => n.textContent ?? '')
    const before = await note()
    await page.click('#openv [data-v="mise"]')
    const picked = await note()
    await page.click('#openv [data-v="none"]')
    check(!before.includes(command) && picked.includes(command) && (await note()) === before,
      `the review names what mise will run only while mise is picked, got ${JSON.stringify(picked)}`)
    await page.unroute(/\/api\/host\/(validate|detect)$/)
    await page.evaluate(async () => (await import('/js/open.js')).close())
  }

  // The legend is where the placeholders live, and it is hidden until asked for.
  await page.keyboard.press(chord('Shift+?'))
  await page.waitForSelector('#keyhelp:not([hidden])', { timeout: 5000 })

  /* **"Check for updates" says what the bar will offer.** It promised the bar
     could install it on every build, and on a checkout the bar has a link and
     nothing to press. Answered here rather than by the daemon, which asks GitHub:
     the thing under test is the sentence for each kind of offer. */
  for (const [offer, want] of /** @type {const} */ ([
    [{ kind: 'button', command: 'brew upgrade' }, 'the bar at the top can install it'],
    [{ kind: 'advice', command: 'sudo apt install orchestrator' }, 'run `sudo apt install orchestrator` to install it'],
    [{ kind: 'link_only' }, 'this install cannot upgrade itself'],
  ])) {
    await page.route('**/api/update/check', (r) => r.fulfill({
      contentType: 'application/json',
      body: JSON.stringify({ current: '1.0.0', latest: '9.9.9', newer: true, offer }),
    }))
    await page.click('#checkupdate')
    const said = await page.waitForFunction(
      (w) => document.getElementById('checkupdatesay')?.textContent?.includes(w) ? true : null,
      want, { timeout: 5000 },
    ).then(() => true, () => false)
    check(said, `a ${offer.kind} offer says "${want}", got ${JSON.stringify(
      await page.$eval('#checkupdatesay', (n) => n.textContent))}`)
    await page.unroute('**/api/update/check')
  }

  const seen = await page.evaluate(() => {
    const text = []
    const walk = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT)
    for (let n = walk.nextNode(); n; n = walk.nextNode()) {
      const el = n.parentElement
      if (!el || el.closest('[hidden]') || el.closest('.termhost')) continue
      const s = (n.textContent || '').trim()
      if (s) text.push(s)
    }
    return {
      text,
      wctl: document.querySelectorAll('.wctl').length,
      buttons: document.querySelectorAll('.wctl .wctl-btn').length,
    }
  })

  // Word boundaries: `MOD` is a placeholder, and a description mentioning a
  // modifier by name ("Modifier") must not read as one.
  const placeholder = seen.text.filter((s) => /\bMOD\b/.test(s))
  check(placeholder.length === 0, `no unresolved MOD placeholder${placeholder.length ? `: ${placeholder[0]}` : ''}`)

  // `undefined` as a *word*: a path or a label may legitimately contain the
  // letters, and `NaN` is checked the same way.
  const broken = seen.text.filter((s) => /\b(undefined|NaN)\b/.test(s))
  check(broken.length === 0, `nothing renders undefined or NaN${broken.length ? `: ${broken[0]}` : ''}`)

  /* The legend's "check for updates". What it *finds* is GitHub's to say, so the
     assertion is the wiring: it answers with a version or a reason. A missing
     `.route(...)` compiles fine and got a 200 with no body here, which the button
     first read as "up to date (undefined)". */
  await page.click('#checkupdate')
  const answered = await page.waitForFunction(() => {
    const t = document.getElementById('checkupdatesay')?.textContent ?? ''
    return t && t !== 'checking…' ? t : null
  }, null, { timeout: 20_000 }).then((h) => h.jsonValue()).catch(() => null)
  // One of the three real answers, each with a version or a reason in it.
  check(/^up to date \(\d|^\d\S* is out|could not read the latest release/.test(String(answered)),
    `the update check answers, got ${JSON.stringify(answered)}`)

  check(seen.wctl === 1, `one window-button group${seen.wctl === 1 ? '' : `, found ${seen.wctl}`}`)
  check(seen.buttons === 3, `three window buttons${seen.buttons === 3 ? '' : `, found ${seen.buttons}`}`)

  /* **The record button is the app's.** The capture runs in the process that owns
     the window, so a browser tab draws no mic and the host refuses a start from it
     with a sentence rather than a recording nothing is making. */
  check(await page.$eval('#ctxvoice', (b) => b.hidden), 'a browser tab draws no record button')
  const voiceStart = await t.api('POST', '/api/host/voice/start', { checkout: '/x', session: 'x' })
    .then(() => 'started', (e) => e.message)
  check(voiceStart === 'no native window attached',
    `and the host refuses a recording from it, got ${JSON.stringify(voiceStart)}`)

  /* **A pane header that does not fit its own pane.** `Changes` came back as
     `Chang…` at the default 296px, because the title and the `since <sha>` beside
     it could both shrink and the longer string won. It is a layout fault, but it
     is a *text* one at heart — the word a person reads is not there — and
     `scrollWidth > clientWidth` is what the ellipsis actually is, so it needs no
     pixel baseline. Every element carrying its own label in a fixed-width pane
     header, so a third one added later is covered without another line here. */
  const clipped = await page.evaluate(() => {
    /* The strings the pane really draws, put there rather than waited for: the
       sandbox's list is short, so its own count would leave the toggle room it
       does not have on a real branch. */
    const title = document.getElementById('filesname')
    const base = document.getElementById('filescount')
    const was = [title.textContent, base.textContent]
    // The widest pair the toggle can show: the longest mode, a three-digit count,
    // and the Files half beside it.
    title.textContent = 'Uncommitted'
    base.textContent = '500'
    /* **Under the app's own chrome, which is the case that clipped.** A browser tab
       draws no window buttons, so `.top-r` has ~100px this checks nothing about;
       `custom` is what the Linux app runs and what reveals `.wctl`. Set here rather
       than in a second browser launch, because it is a CSS branch and the rules it
       turns on (`.wctl{display:flex}`, `.top-r{padding-right:0}`) are the whole of
       the difference. */
    const chrome = document.body.dataset.chrome
    document.body.dataset.chrome = 'custom'
    const out = []
    const toggle = document.querySelector('.top-r .fnmode')
    const room = document.getElementById('fileshead')
    if (toggle && room && toggle.getBoundingClientRect().right > room.getBoundingClientRect().right + 1) {
      out.push(`the view toggle runs past its header (${toggle.getBoundingClientRect().width}px in ${room.getBoundingClientRect().width}px)`)
    }
    for (const el of document.querySelectorAll('.top-r .fnmode>button, .rvhead .eyebrow')) {
      const t = (el.textContent || '').trim()
      // Overflow by a subpixel is the browser rounding, not an ellipsis.
      if (t && el.scrollWidth > el.clientWidth + 1) out.push(`${el.id || el.className}: ${t} (${el.scrollWidth} in ${el.clientWidth})`)
    }
    ;[title.textContent, base.textContent] = was
    if (chrome === undefined) delete document.body.dataset.chrome
    else document.body.dataset.chrome = chrome
    return out
  })
  check(clipped.length === 0, `no header label is clipped${clipped.length ? `: ${clipped[0]}` : ''}`)

  /* **A session's subtitle is one line, at the rail's narrowest.** A long state
     wrapped inside its span and grew the row to three lines on a small screen.
     Measured in one synchronous pass, because the rail rebuilds every second and
     the long label is this check's own. */
  const subLines = await page.evaluate(() => {
    const root = document.documentElement
    const width = root.style.getPropertyValue('--rail')
    root.style.setProperty('--rail', '210px')
    const sub = document.querySelector('#rail .sess .sess-sub')
    const word = sub?.querySelector('.sess-state')
    if (!sub || !word) {
      root.style.setProperty('--rail', width)
      return null
    }
    const was = word.textContent
    const one = sub.getBoundingClientRect().height
    word.textContent = '#36751 checks failing, and a merge conflict with develop on top of that'
    const long = sub.getBoundingClientRect().height
    word.textContent = was
    root.style.setProperty('--rail', width)
    return { one, long }
  })
  check(!!subLines && subLines.long <= subLines.one + 1,
    `a session's subtitle stays one line with a long state in a narrow rail, got ${JSON.stringify(subLines)}`)

  /* **A cell per character, counted the way the agents count** (#65). Written into
     a throwaway terminal with the same setup a pane gets: `❓` and `➡️` each take
     two cells, so the text after them sits where Claude Code put it. */
  const widths = await page.evaluate(async () => {
    const { widen } = await import('/js/term.js')
    // @ts-ignore the vendored global
    const t = new Terminal({ cols: 40, rows: 2, allowProposedApi: true })
    widen(t)
    await new Promise((done) => t.write('\u2753 Q3 \u27a1\ufe0f x', done))
    const line = t.buffer.active.getLine(0)
    const at = (/** @type {number} */ x) => line?.getCell(x)?.getChars() ?? ''
    const out = { q: at(3), arrowWidth: line?.getCell(6)?.getWidth(), x: at(9), firstWidth: line?.getCell(0)?.getWidth() }
    t.dispose()
    return out
  })
  check(widths.firstWidth === 2 && widths.q === 'Q', `an emoji takes two cells, got ${JSON.stringify(widths)}`)
  check(widths.arrowWidth === 2 && widths.x === 'x', `and so does one with its selector, got ${JSON.stringify(widths)}`)

  /* The href rule, in the page's own module rather than a copy of it here. A PR's
     URL comes from GitHub, a review row's from whatever `reviews_command` prints,
     a story's from an agent reading third-party comments — and `javascript:` in
     one of them is a script running with the page's token on a click that looks
     like a link. The refused shapes are the ones a prefix test gets wrong. */
  const hrefs = await page.evaluate(async () => {
    const { safeHref } = await import('/js/core.js')
    return {
      https: safeHref('https://github.com/acme/mono/pull/7'),
      http: safeHref('http://127.0.0.1:9/x'),
      script: safeHref('javascript:fetch("/api/state")'),
      spaced: safeHref('  javascript:alert(1)'),
      cased: safeHref('JavaScript:alert(1)'),
      data: safeHref('data:text/html,<script>1</script>'),
      empty: safeHref(''),
      relative: safeHref('/app.css'),
    }
  })
  check(hrefs.https.startsWith('https://github.com/'), 'an https URL is left alone')
  check(hrefs.http.startsWith('http://'), 'so is plain http')
  check(hrefs.relative.startsWith(`http://127.0.0.1:${t.port}/`), 'a relative URL resolves against the page')
  const refused = ['script', 'spaced', 'cased', 'data', 'empty']
  const got = refused.filter((k) => hrefs[k] !== '#')
  check(got.length === 0, `nothing but http reaches an href${got.length ? `: ${got.join(', ')} did` : ''}`)

  /* --- what the boot preflight found ----------------------------------------- */

  /* Every one of these used to be a `tracing::warn!` and nothing else, so the
     window showed the symptom — a PR pane reading `unavailable`, a queue reading
     `off` — and the cause lived in a log that a launcher-started app has no
     terminal for. Asserted here rather than in Rust because the failure is the
     *journey*: a field dropped from the snapshot, or a bar nothing calls, both
     compile. */
  const mbar = await page.$eval('#machinebar', (b) => ({ hidden: b.hidden, text: b.textContent }))
  check(!mbar.hidden, 'the boot preflight reaches the window')
  check(mbar.text.includes('/nonexistent-orchd-probe'), 'and the bar names what is missing')
  /* Dismissed before the drag below, because it is `position: fixed` over the
     board and a bar left open is one more thing between a synthetic pointer and
     the row it is aiming at. That it *stays* dismissed under the snapshots that
     keep arriving is the other half worth holding. */
  await page.click('#machinex')
  await page.waitForTimeout(1200)
  check(await page.$eval('#machinebar', (b) => b.hidden), 'and a dismissed bar stays dismissed')

  /* --- the mark plays once on a click, and ends where it started ------------------- */

  await page.click('#brand svg')
  const moving = await page.evaluate(() => document.getElementById('brand')?.getAnimations({ subtree: true }).length ?? 0)
  check(moving > 0, `a click on the mark plays it, got ${moving} animations`)
  await page.waitForTimeout(3500)
  const rest = await page.evaluate(() => {
    const brand = document.getElementById('brand')
    const letters = [...(brand?.querySelectorAll('.brandname i') ?? [])]
    return {
      word: letters.map((l) => l.textContent).join(''),
      hidden: letters.filter((l) => getComputedStyle(l).opacity !== '1').length,
      mark: getComputedStyle(/** @type {Element} */ (brand?.querySelector('svg'))).transform,
    }
  })
  check(rest.word === 'orchestrator' && rest.hidden === 0 && (rest.mark === 'none' || rest.mark === 'matrix(1, 0, 0, 1, 0, 0)'),
    `and the titlebar is whole again after it, got ${JSON.stringify(rest)}`)

  /* --- the syntax scheme reaches the code ---------------------------------------- */

  const keyword = await page.evaluate(async () => {
    const th = await import('/js/theme.js')
    const span = document.body.appendChild(Object.assign(document.createElement('span'), { className: 'tok-keyword' }))
    const read = () => getComputedStyle(span).color
    const muted = read()
    th.setTheme({ syntax: 'dracula' })
    const dracula = read()
    th.setTheme({ syntax: 'muted' })
    const back = read()
    span.remove()
    return { muted, dracula, back }
  })
  check(keyword.dracula === 'rgb(255, 121, 198)' && keyword.back === keyword.muted && keyword.muted !== keyword.dracula,
    `a syntax scheme recolours the code and Muted puts the shipped colours back, got ${JSON.stringify(keyword)}`)

  /* --- the changes pane's file tree -------------------------------------------- */

  /* The Files view draws the workspace from `/api/paths`, and a file row opens the
     file pane. Asserted end to end because each half has its own way to come up
     empty: a module the host does not serve, or a paint check that never sees the
     list arrive. The legend is open over the pane from the top of this file, so it
     is put away for this and brought back after. */
  await page.keyboard.press('Escape')
  await page.waitForSelector('#keyhelp', { state: 'hidden', timeout: 5000 })
  await page.click('#filestree')
  const treeRows = await page.waitForSelector('#filepanes .trow', { timeout: 5000 }).then(() => true, () => false)
  check(treeRows, 'the Files view lists the workspace as a tree')
  const leafRow = await page.$('#filepanes .trow:not(.dir):not(.gone)')
  const leafPath = leafRow && await leafRow.getAttribute('title')
  if (leafRow && leafPath) {
    await leafRow.click()
    const opened = await page.waitForFunction((p) => document.getElementById('fvpath')?.textContent === p,
      leafPath, { timeout: 5000 }).then(() => true, () => false)
    check(opened, `a file row opens the file pane on ${leafPath}`)
    /* **A review's worth of notes, and an Escape that misses the list.** A list
       taller than the window hid its send button, and an Escape with the focus
       outside it closed the pane under it, which then sent what the pane noted:
       a 200-file review went to the agent that way. One note through the +,
       then copied to 300, so the key is whatever the page computes. */
    // A markdown file opens rendered, and a rendered page has no lines to note.
    await page.evaluate(async () => (await import('/js/fileview.js')).goTo(1))
    const fvRow = await page.waitForSelector('#fvsrc .fnrow', { timeout: 5000 }).catch(() => null)
    let noteKey = null
    if (fvRow) {
      await fvRow.hover()
      await page.click('#fvsrc .nplus')
      await page.keyboard.type('first')
      await page.keyboard.press('Enter')
      noteKey = await page.evaluate(async () => {
        const key = Object.keys(localStorage).find((k) => k.startsWith('orch.notes:'))
        if (!key) return null
        const [one] = JSON.parse(localStorage.getItem(key) ?? '[]')
        localStorage.setItem(key, JSON.stringify(Array.from({ length: 300 }, (_, i) => ({ ...one, line: i + 1, body: `note ${i}` }))))
        ;(await import('/js/notes.js')).repaint()
        return key
      })
    }
    check(!!noteKey, 'a note on a file line is kept in this browser')
    if (noteKey) {
      await page.click('#fvnotes')
      const list = await page.$eval('.notelist', (p) => {
        const rows = /** @type {HTMLElement} */ (p.querySelector('.notelist-rows'))
        const send = /** @type {HTMLElement} */ (p.querySelector('.notelist-foot button')).getBoundingClientRect()
        return { scrolls: rows.scrollHeight > rows.clientHeight, reached: send.bottom <= innerHeight }
      }).catch(() => null)
      check(!!list?.scrolls && !!list.reached, `300 notes scroll and the send stays on screen, got ${JSON.stringify(list)}`)
      await page.evaluate(() => /** @type {HTMLElement | null} */ (document.activeElement)?.blur())
      await page.keyboard.press('Escape')
      const after = await page.evaluate((key) => ({
        list: !!document.querySelector('.notelist'),
        pane: !!document.querySelector('#fvoverlay.on'),
        kept: JSON.parse(localStorage.getItem(key) ?? '[]').length,
      }), noteKey)
      check(!after.list && after.pane && after.kept === 300,
        `Escape outside the list closes the list, not the pane, and keeps the notes, got ${JSON.stringify(after)}`)
      await page.evaluate(async (key) => {
        // An empty list, not a removed key: a missing key falls back to the page's own copy.
        localStorage.setItem(key, '[]')
        ;(await import('/js/notes.js')).repaint()
      }, noteKey)
    }
    await page.keyboard.press('Escape')
    // Waited for: a file pane left up takes the next Escape, which a later step
    // means for the finder.
    const shut = await page.waitForSelector('#fvoverlay.on', { state: 'detached', timeout: 5000 })
      .then(() => true, () => false)
    check(shut, 'and Escape closes it again')
  } else check(false, 'the tree has a file row at its top level')
  /* **Files is the whole tree and has no menu**: pressed while it shows, it does
     nothing. The changed files as a tree moved to the Changes menu. */
  await page.click('#filestree')
  await page.waitForTimeout(300)
  check(await page.$('#ctxmenu:not([hidden])') === null, 'Files pressed again opens no menu')
  check(await page.$eval('#filestree', (b) => !b.querySelector('.fcaret')), 'and carries no chevron')
  await page.click('#filestitle')
  check(await page.$eval('#filestitle', (b) => b.getAttribute('aria-pressed') === 'true'),
    'pressing Changes from the tree goes back to the changes, not to the base menu')
  /* **The Changes view is a tree** of the changed files alone (#46): no row
     without a change, and a right-click on a changed file is the row's git menu. */
  // A change to show: at this point the worktree has none.
  const treeMark = path.join(t.worktreePath('page'), 'tree-mark.txt')
  fs.writeFileSync(treeMark, 'x\n')
  await t.api('POST', '/api/workspace/page/reconcile')
  const markRow = '#filepanes .trow[title^="tree-mark.txt"]'
  const treeShown = await page.waitForSelector(markRow, { timeout: 10_000 }).then(() => true, () => false)
  const changedOnly = treeShown && await page.$$eval('#filepanes .trow', (rows) => rows.every((r) =>
    r.classList.contains('dir') ? !r.querySelector('.tdot') : !!r.querySelector('.tcd')))
  check(treeShown && changedOnly, `the Changes view is a tree with no file row without a change and no folder dot, got ${JSON.stringify(
    await page.$$eval('#filepanes > *', (rows) => rows.slice(0, 6).map((r) => r.className + ':' + (r.textContent ?? '').trim())))}`)
  if (treeShown) {
    await page.click(markRow, { button: 'right' })
    const staged = await page.locator('#ctxmenu:not([hidden]) button', { hasText: 'stage' }).waitFor({ timeout: 5000 })
      .then(() => true, () => false)
    check(staged, 'and a right-click on it offers to stage it')
    await page.keyboard.press('Escape')

    /* **"Group by folder" off is a flat list**: one row per file with its path
       and the same dot, no folder rows, and the same right-click menu. Switched
       back after, so every check below reads the tree. */
    const groupBy = async () => {
      await page.click('#filestitle')
      await page.locator('#ctxmenu:not([hidden]) button', { hasText: 'Group by folder' }).click()
    }
    await groupBy()
    const flat = await page.waitForFunction(() => {
      const rows = [...document.querySelectorAll('#filepanes .trow')]
      return rows.length > 0 && rows.every((r) => !r.classList.contains('dir')
        && !!r.querySelector('.tpath') && !!r.querySelector('.tcd'))
    }, null, { timeout: 5000 }).then(() => true, () => false)
    check(flat, 'Group by folder off lists the changes flat, each row a path and a dot')
    await page.click(markRow, { button: 'right' })
    const flatMenu = await page.locator('#ctxmenu:not([hidden]) button', { hasText: 'stage' }).waitFor({ timeout: 5000 })
      .then(() => true, () => false)
    check(flatMenu, 'and its rows keep the right-click menu')
    await page.keyboard.press('Escape')
    await groupBy()
    // The one change sits at the root, so the tree has no folder row to wait for.
    const back = await page.waitForFunction(() => !!document.querySelector('#filepanes .trow')
      && !document.querySelector('#filepanes .tpath'), null, { timeout: 5000 }).then(() => true, () => false)
    check(back, 'and turning it on again brings the tree back')
  }
  fs.rmSync(treeMark)
  await t.api('POST', '/api/workspace/page/reconcile')

  /* --- an untracked file is one row in every mode (#49) ------------------------ */

  /* **Unpushed and Uncommitted listed every new file twice**, because the page
     added the snapshot's `?` rows to a summary the daemon had already given them
     to. `Changes` never did, which is the mode every other check here reads, so
     nothing saw it. A file inside a new folder is in the set because that is the
     half that differs: git's status says `src/`, the summary says `src/index.ts`. */
  const wt = t.worktreePath('page')
  const news = ['Dockerfile', 'src/index.ts']
  fs.mkdirSync(path.join(wt, 'src'), { recursive: true })
  for (const f of news) fs.writeFileSync(path.join(wt, f), 'new\n')
  /* Waited for in `Changes`, which draws the snapshot's rows: until the page's own
     snapshot has them, the fetched list is all there is and the double cannot show.
     Without this the check passed on the code it was written against. */
  const folderRow = await page.waitForSelector('#filepanes .trow.dir[title="src/"]', { timeout: 15_000 })
    .then(() => true, () => false)
  check(folderRow, 'Changes shows a new folder as a folder')
  for (const mode of ['Unpushed', 'Uncommitted', 'Changes']) {
    await page.click('#filestitle')
    await page.waitForSelector('#ctxmenu:not([hidden]) button', { timeout: 5000 })
    for (const item of await page.$$('#ctxmenu button')) {
      if ((await item.textContent())?.trim().startsWith(mode)) { await item.click(); break }
    }
    if (mode === 'Changes') break
    const rows = await page.waitForFunction(() => {
      const names = [...document.querySelectorAll('#filepanes .trow:not(.dir)')]
        .map((r) => (r.getAttribute('title') ?? '').split(' · ')[0])
      return names.includes('src/index.ts') ? names : null
    }, null, { timeout: 10_000 }).then((h) => h.jsonValue(), () => [])
    // Sorted, because the tree draws a folder before the files beside it.
    check(JSON.stringify([...rows].sort()) === JSON.stringify([...news].sort()),
      `${mode} lists each untracked file once, got ${JSON.stringify(rows)}`)
  }
  // Gone again, so the text and tree checks after this read the tree they always did.
  fs.rmSync(path.join(wt, 'Dockerfile'))
  fs.rmSync(path.join(wt, 'src'), { recursive: true })
  await page.keyboard.press(chord('Shift+?'))
  await page.waitForSelector('#keyhelp:not([hidden])', { timeout: 5000 })

  /* **The macOS Help menu's "Orchestrator Help"** evals `window.orchHelp()`, as the
     Settings item evals its own name. It opens the legend, and a second choice
     from the menu leaves it open rather than toggling it shut. */
  const helped = await page.evaluate(() => {
    document.getElementById('keyhelp')?.setAttribute('hidden', '')
    window.orchHelp()
    const once = !document.getElementById('keyhelp')?.hidden
    window.orchHelp()
    return once && !document.getElementById('keyhelp')?.hidden
  })
  check(helped, 'the Help menu item opens the legend, and choosing it again keeps it open')

  /* --- automations: what you type in a rule survives the snapshots ------------- */
  {
    const hidden = (sel) => page.$eval(sel, (e) => /** @type {HTMLElement} */ (e).hidden)
    await page.click('#autobtn')
    await page.click('#autolist .estate button')
    // A template is a whole rule, and only what this project can run is offered.
    await page.waitForSelector('.autooffer[data-key="@fix"]', { timeout: 5000 })
    check(await page.$('.autooffer[data-key="@attack"]') === null && await page.$('.autooffer[data-key="@walk"]') === null,
      'a template that needs a skill or a setting is not offered without it')
    await page.click('.autooffer[data-key="@fix"]')
    const cards = () => page.$$eval('#autoedit [id^="autocard-"]', (cs) => cs.map((c) => c.id.slice(9)).join())
    check(await page.inputValue('#autotitle') === 'Fix my pull requests' && await cards() === 'when-0,when-1,if-0,do-0', `a template fills the rule, got ${await cards()}`)
    check((await t.state()).automations.rules.rules.length === 0, 'and saves nothing by itself')
    // Compared as text with what the daemon writes back, so the keys are in its order.
    await page.click('#autosave')
    await page.waitForFunction(() => document.getElementById('autosave')?.hidden, null, { timeout: 5000 })
    const { revision, rules: [made] } = (await t.state()).automations.rules
    check(made?.do.skill === 'orchd:fix-pr' && made.when[1].tries === 5, 'and a save keeps it as it was offered')
    await page.click('#autoback')
    await t.api('POST', '/api/automations', { revision, rules: [] })
    await page.click('#autolist .estate button')
    await page.click('.autooffer[data-key="pr.checks_red"]')
    await page.click('.autoaddbtn[data-part="if"]')
    check(await page.$('.autooffer[data-key="review.size"]') === null, 'a condition that does not fit the trigger is not offered')
    check(await page.$('.autooffer[data-key="pr.label"]') !== null, 'a label is')
    await page.click('.autooffer[data-key="usage.claude"]')
    await page.click('.autoaddbtn[data-part="do"]')
    await page.click('.autooffer[data-key=""]')
    await page.selectOption('#autof-model', { label: 'opus' })
    await page.selectOption('#autof-agent', { label: 'Codex' })
    check(await page.inputValue('#autof-model') === '', 'another agent starts from its own default model')
    await page.fill('#autotitle', 'mine')
    await page.focus('#autof-prompt')
    // A rename is a snapshot, and the one that would redraw the form under you.
    await t.api('POST', `/api/session/${session}/rename`, { name: 'auto-probe' })
    await page.waitForFunction(() => document.getElementById('rail')?.textContent?.includes('auto-probe'))
    check(await page.inputValue('#autotitle') === 'mine', 'a snapshot leaves the unsaved rule alone')
    check(await page.evaluate(() => document.activeElement?.id) === 'autof-prompt', 'and the caret where it was')
    // The bar was once drawn before the snapshot with the rule, and stayed without it.
    await page.click('#autosave')
    await page.waitForFunction(() => document.getElementById('autosave')?.hidden)
    check(await page.waitForSelector('#autoswitch [aria-checked="true"]', { timeout: 5000 }).then(() => true, () => false),
      'a new rule has its switch after the first save')
    await page.keyboard.press('Escape')
    check((await page.textContent('#autoside'))?.includes('did not run yet'), 'Esc closes the settings, and the runs are there')
    await page.click('#autoback')
    check(await page.textContent('.autorow .autoname') === 'mine', 'back is the table, with the saved rule')
    check(await hidden('#autoedit') && !(await hidden('#autopage')), 'and the page is still open')

    // Reviews that wait are kept ready in their own worktree, and a rule has no other place.
    await page.click('#autoacts .autob')
    await page.click('.autooffer[data-key="review.waiting"]')
    const waits = () => page.textContent('#autocard-when-0 .autoname')
    check(await waits() === 'More than 3 reviews wait on me', `it asks for a pile until you say otherwise, got ${await waits()}`)
    await page.fill('#autof-over', '0')
    check(await waits() === 'A review waits on me', 'and 0 is always')
    await page.click('.autoaddbtn[data-part="if"]')
    check(await page.$('.autooffer[data-key="review.size"]') !== null, 'a condition about a review fits it')
    await page.keyboard.press('Escape')
    await page.click('.autoaddbtn[data-part="do"]')
    check(await page.$('.autooffer[data-key="@labels"]') === null, 'a change of labels does not')
    await page.click('.autooffer[data-key="orchd:review"]')
    check(await page.$$eval('#autof-in option', (os) => os.map((o) => o.textContent).join()) === 'its own worktree', 'and it runs in one place')
    await page.fill('#autotitle', 'ready')
    await page.click('#autosave')
    await page.waitForFunction(() => document.getElementById('autosave')?.hidden)
    check((await t.state()).automations.rules.rules.some((r) => r.name === 'ready' && r.when[0].over === 0), 'the number is saved')
    await page.click('#autoback')

    // A change of labels has no agent and no first line.
    await page.click('#autoacts .autob')
    await page.click('.autooffer[data-key="pr.parent_merged"]')
    await page.click('.autoaddbtn[data-part="do"]')
    await page.click('.autooffer[data-key="@labels"]')
    await page.fill('#autof-remove', 'two')
    await page.fill('#autof-add', 'one')
    check(await page.textContent('#autocard-do-0 .autoname') === 'Change the label two to one', 'a change of labels says what it does')
    check(await page.$('#autof-agent') === null, 'and asks for no agent')
    await page.fill('#autotitle', 'labels')
    await page.click('#autosave')
    await page.waitForFunction(() => document.getElementById('autosave')?.hidden)
    await page.click('#autoback')

    // A rule on the clock: no pull request in it anywhere, and its next starts said.
    await page.click('#autoacts .autob')
    await page.click('.autooffer[data-key="clock.at"]')
    await page.fill('#autof-from', '23:59')
    for (const day of ['Saturday', 'Sunday']) await page.click(`.autodays [aria-label="${day}"]`)
    check(await page.textContent('#autocard-when-0 .autoname') === 'At 23:59 every day', 'a clock trigger says its time and its days')
    const nexts = () => page.$$eval('#autonext .autotimes > div', (l) => l.length)
    check(await page.$$eval('#autonext .autoname', (l) => l.map((e) => e.textContent).join()) === Array(5).fill('23:59').join(),
      'the next starts follow what you type')
    check(await page.$('#autof-date') === null, 'every week needs no date to count from')
    await page.selectOption('#autof-weeks', { label: 'every 4 weeks' })
    check(await page.$('#autof-date') !== null && await nexts() === 5, 'every 4 weeks does, and has its next starts')
    await page.selectOption('#autof-weeks', { label: 'every week' })
    await page.click('.autoaddbtn[data-part="when"]')
    await page.click('.autooffer[data-key="clock.month"]')
    check(await page.textContent('#autocard-when-1 .autoname') === 'At 08:00 on the last workday of the month', 'a month has its last workday')
    await page.click('.autoaddbtn[data-part="when"]')
    await page.click('.autooffer[data-key="clock.once"]')
    await page.fill('#autof-date', '2099-12-25')
    check(await page.textContent('#autocard-when-2 .autoname') === 'At 08:00 on 25 December 2099', 'a date is said in words')
    await page.click('.autoaddbtn[data-part="when"]')
    check(await page.$('.autooffer[data-key="pr.opened"]') === null, 'a clock rule is not offered a pull request')
    await page.keyboard.press('Escape')
    await page.click('.autoaddbtn[data-part="if"]')
    check(await page.$('.autooffer[data-key="session.none"]') === null && await page.$('.autooffer[data-key="main.free"]') !== null,
      'nor a condition about one')
    await page.keyboard.press('Escape')
    await page.click('.autoaddbtn[data-part="do"]')
    check(await page.$('.autooffer[data-key="orchd:review"]') === null, 'nor a skill that needs one')
    await page.click('.autooffer[data-key=""]')
    await page.fill('#autotitle', 'nightly')
    await page.click('#autosave')
    await page.waitForFunction(() => document.getElementById('autosave')?.hidden)
    await page.click('#autoback')
    // "Run now" of a rule about stories asks the tracker first, so its menu opens after
    // the press is over. Only the answer is made up: the menu once took the dead event.
    {
      const { rules } = (await t.state()).automations
      const id = randomUUID()
      await t.api('POST', '/api/automations', { revision: rules.revision, rules: [...rules.rules, {
        id, name: 'planner', on: true, if: [],
        when: [{ type: 'story.added', base: null, off: false, watch: { id: '9', name: 'Checkout', over: 0 } }],
        do: { agent: 'claude', skill: null, args: '', prompt: 'plan {story}', in: 'own-worktree' },
      }] })
      await page.route(`**/api/automations/rule/${id}/stories`, (r) => r.fulfill({ json: [{ id: 'sc-7', name: 'Pay later' }] }))
      await page.locator('.autorow', { hasText: 'planner' }).click()
      await page.locator('#autoacts button', { hasText: 'Run now' }).click()
      const offered = await page.waitForSelector('#ctxmenu:not([hidden])', { timeout: 5000 })
        .then((m) => m.textContent(), () => 'no menu')
      check(offered?.includes('sc-7  Pay later') === true, `Run now offers the stories of the rule, got ${offered}`)
      await page.keyboard.press('Escape')
      await page.click('#autoback')
      await t.api('POST', '/api/automations', { revision: rules.revision + 1, rules: rules.rules })
      await page.waitForFunction(() => !document.getElementById('autolist')?.textContent?.includes('planner'))
    }
    // No tracker here, so no story to listen to, and the page says what is missing.
    await page.click('#autoacts .autob')
    check(await page.$('.autooffer[data-key="story.added"]') === null
      && (await page.textContent('#autofound'))?.includes('tracker') === true,
    'without a tracker a rule is not offered stories, and is told why')
    await page.keyboard.press('Escape')
    await page.click('#autoback')
    check((await page.textContent('#autolist'))?.includes('Next: ') === true, 'a clock rule that did not run says when it will')
    await page.keyboard.press('Escape')
    check(await hidden('#autopage'), 'Esc in the table closes the page')

    /* **A session that ends is not you going somewhere**, so what lies over it stays, and
       keeps the keyboard: the page picks another session, whose terminal is under there. */
    for (const [button, over] of [['#autobtn', '#autopage'], ['#gearbtn', '#settings']]) {
      const { session: ends } = await t.api('POST', '/api/worktree', { name: `ends-${over.slice(1)}` })
      await t.settled(ends)
      await page.click(`#rail .sess[data-id="${ends}"]`)
      await page.waitForFunction(() => document.activeElement?.closest('#termwrap .xterm'))
      // Not a mouse click, which Chrome gives the button the keyboard for.
      await page.$eval(button, (b) => /** @type {HTMLElement} */ (b).click())
      await t.api('POST', `/api/session/${ends}/kill`)
      await page.waitForFunction((id) => {
        const on = document.querySelector('#rail .sess[data-id][aria-current="true"]')?.getAttribute('data-id')
        return on && on !== id
      }, ends)
      // The terminal takes the keyboard a frame later, or when its socket opens.
      await page.waitForTimeout(500)
      check(await page.isVisible(over), `${over} stays open when the session under it ends`)
      check(!(await page.evaluate(() => !!document.activeElement?.closest('.xterm'))), 'and no terminal under it takes the keyboard')
      if (await page.isVisible(over)) await page.keyboard.press('Escape')
      await page.waitForFunction((sel) => document.querySelector(sel)?.hasAttribute('hidden'), over)
      check(await page.waitForFunction(() => {
        const on = document.activeElement?.closest('#termwrap .xterm')
        return !!on && on.getClientRects().length > 0
      }, null, { timeout: 3000 }).then(() => true, () => false), 'and Esc gives it to the session you are in now')
      await t.api('POST', `/api/session/${ends}/delete`)
    }
    await page.click(`#rail .sess[data-id="${session}"]`)

    /* **A rule in another project is on the page, and stays that project's.** The page
       followed the selected session, so a rule elsewhere looked deleted. The second
       project is in the page only, and its daemon is answered here. */
    {
      const other = 'http://127.0.0.1:59999'
      /** @type {{ url: string, body: any }[]} */
      const sent = []
      await page.route(`${other}/**`, (r) => {
        const url = r.request().url().slice(other.length)
        if (r.request().method() === 'POST') sent.push({ url, body: r.request().postDataJSON() })
        const json = url === '/api/automations/choices' ? { bases: ['theirs'], skills: [], stories: false, claude: null, codex: null } : {}
        return r.fulfill({ json, headers: { 'access-control-allow-origin': '*' } })
      })
      const theirs = {
        id: randomUUID(), name: 'theirs', on: true, if: [],
        when: [{ type: 'pr.checks_red', base: null, off: false }],
        do: { agent: 'claude', skill: null, args: '', prompt: 'look', in: 'own-worktree' },
      }
      const before = JSON.stringify((await t.state()).automations.rules)
      const show = (/** @type {any[]} */ rules) => page.evaluate(async (rules) => {
        const core = await import('/js/core.js')
        const auto = await import('/js/automations.js')
        const [real] = core.CHECKOUTS
        if (!core.CHECKOUTS.some((c) => c.name === 'other')) {
          core.setCheckouts([real, { ...real, path: '/nowhere/other', name: 'other', port: 59999 }])
        }
        const mine = /** @type {any} */ (core.snapshotOf(real.path))
        const c = /** @type {any} */ (core.CHECKOUTS.find((x) => x.name === 'other'))
        core.receive(c, { ...mine, sessions: [], workspaces: [], automations: { ...mine.automations, runs: [], rules: { revision: 7, rules } } })
        auto.render()
      }, rules)
      const section = page.locator('.autoproject[data-project="/nowhere/other"]')
      await show([])
      await page.click('#autobtn')
      check((await section.textContent())?.includes('No rules yet') === true && await page.locator('.autoproject').count() === 2,
        'a project without rules has its place, beside the one that has them')
      check(await page.locator('.autoprojecthead .co-badge').count() === 2, 'and each project wears its badge')
      await show([theirs])
      check(await section.locator('.autorow .autoname').textContent() === 'theirs', 'a rule of a project you are not in is on the page')
      await section.locator('.autosw').click()
      await until('the switch to be sent', async () => sent.length === 1 || null)
      check(sent[0].url === '/api/automations' && sent[0].body.revision === 7 && sent[0].body.rules.length === 1 && sent[0].body.rules[0].on === false,
        `its switch is saved in its own project, got ${JSON.stringify(sent[0])}`)
      await section.locator('.autopick').click()
      const path = (await page.$$eval('#autopath .autocrumb', (l) => l.map((e) => e.textContent))).join(' > ')
      check(path === 'Automations > other', `the editor says whose rule it is, got ${path}`)
      await page.click('#autocard-when-0 .autocardb')
      check((await page.textContent('#autof-base'))?.includes('theirs') === true, 'and offers the branches of that project')
      await page.fill('#autotitle', 'theirs too')
      await page.click('#autosave')
      await until('the rule to be sent', async () => sent.length === 2 || null)
      check(sent[1].body.rules[0].name === 'theirs too', 'and saves it there')
      await page.fill('#autotitle', 'half typed')
      await page.evaluate(async () => {
        const core = await import('/js/core.js')
        core.setCheckouts(core.CHECKOUTS.filter((c) => c.name !== 'other'));
        (await import('/js/automations.js')).render()
      })
      check(!(await hidden('#autolist')) && await page.locator('.autoproject').count() === 0
        && await page.locator('.autorow', { hasText: 'mine' }).count() === 1,
      'closing its project drops the draft, and one project is the plain table')
      check(JSON.stringify((await t.state()).automations.rules) === before, 'and the rules of the first project did not change')
      await page.unroute(`${other}/**`)
      await page.keyboard.press('Escape')
    }
    await t.api('POST', `/api/session/${session}/rename`, { name: '' })
  }

  /* --- the settings pane's two halves stay apart ------------------------------- */

  {
    /* **A sheet that closes is hidden at once and still painted while it fades**
       (`leave` in core.js). Both halves can break silently: a fade that hid it late
       would hold the keyboard, and one that outlived a reopen would leave settings
       open and invisible. */
    const sheet = () => page.evaluate(() => {
      const n = /** @type {HTMLElement} */ (document.getElementById('settings'))
      const c = getComputedStyle(n)
      return { hidden: n.hidden, painted: c.display !== 'none', solid: c.opacity === '1', keys: n.contains(document.activeElement) }
    })
    const pressGear = () => page.evaluate(() => document.getElementById('gearbtn')?.click())
    await pressGear()
    await page.waitForTimeout(400)
    await page.keyboard.press('Escape')
    const going = await sheet()
    check(going.hidden && !going.keys, 'a closing settings sheet is hidden at once, and holds no key')
    await pressGear()
    await page.waitForTimeout(400)
    const again = await sheet()
    check(!again.hidden && again.painted && again.solid, 'and opened again in its fade, it stays')
    await page.keyboard.press('Escape')
    await page.waitForTimeout(300)
    check(!(await sheet()).painted, 'and once it is gone nothing of it is painted')
  }

  /* **Both directions, because this has broken both ways.** A config field added to
     the markup and not to the dirty list lost your typing in silence; delegating to
     the whole pane instead then made a *theme* change mark the config unsaved,
     which stops `loadConfigInto` re-reading for the rest of the page's life — so
     the next open shows another checkout's values and Save writes them here.
     `[data-config]` is the line between them, and this is what holds it. */
  await page.click('#gearbtn')
  await page.waitForSelector('#settings:not([hidden])', { timeout: 5000 })
  const dirtyAfter = async (/** @type {string} */ sel, /** @type {string} */ value) => {
    await page.fill(sel, value)
    await page.waitForTimeout(150)
    return page.$eval('#setdiscard', (b) => !b.hidden)
  }
  /* The retention is on the Git tab, and a field on a tab that is not open cannot
     be typed into. A number, and one the daemon applies without a restart, so the
     save below does not restart it in the middle of the check. */
  await page.click('.settings-tab[data-tab="git"]')
  const was = await page.$eval('#setretain', (i) => i.value)
  const plus = (/** @type {number} */ n) => String(Number(was || 0) + n)
  check(await dirtyAfter('#setretain', plus(1)) === true,
    'a config field marks the pane unsaved')
  await page.click('#setdiscard')
  await page.waitForTimeout(300)
  check(await page.$eval('#setdiscard', (b) => b.hidden), 'and Discard clears it')
  /* **Putting a value back is not a change.** The flag used to latch on the first
     edit, so undoing it by hand still said "unsaved changes" about a draft that was
     the config. */
  check(await dirtyAfter('#setretain', plus(2)) === true && await dirtyAfter('#setretain', was) === false,
    'typing a field back to what was read clears unsaved')

  /* **MOD+Enter submits from a field** (#45): from a textarea, where Enter is a
     newline, it is the only way, and the handler is the same for every field in
     the form, so a plain field holds it. Saved means the unsaved flag clears with
     the typing still in the box; then put back the same way. Waited for, because a
     save is a write and a read back, and a CI runner took longer than a fixed 400ms. */
  const savedAs = async (/** @type {string} */ value) => {
    await dirtyAfter('#setretain', value)
    await page.press('#setretain', `${MOD_KEY}+Enter`)
    await page.waitForSelector('#setdiscard', { state: 'hidden', timeout: 5000 }).catch(() => {})
    return await page.$eval('#setdiscard', (b) => b.hidden)
      && await page.$eval('#setretain', (i) => i.value) === value
  }
  check(await savedAs(plus(3)), 'MOD+Enter in a settings field saves')
  check(await savedAs(was), 'and saves the old value back')

  /* **The review queue's source shows the fields it uses and no others.** Three
     sources, two of which have fields, and the fields are *hidden* rather than
     removed so a draft survives a look at another source — which is also why this
     has to assert `hidden` rather than presence. A selector that showed nothing
     would read as the setting not working at all. */
  await page.click('.settings-tab[data-tab="reviews"]')
  const sourceShows = async (/** @type {string} */ value) => {
    await page.selectOption('#setrvsource', value)
    await page.waitForTimeout(150)
    return page.evaluate(() => ({
      custom: !document.getElementById('setrvcustom')?.hidden,
      command: !document.getElementById('setrvcmdrow')?.hidden,
    }))
  }
  check(JSON.stringify(await sourceShows('custom')) === '{"custom":true,"command":false}',
    'the custom source shows its own fields and not the command box')
  check(JSON.stringify(await sourceShows('command')) === '{"custom":false,"command":true}',
    'and the command source shows the command box and not them')
  /* **`default` shows the rules too, because it *is* custom with none of them
     set.** Showing nothing would mean picking a mode before you can see what
     there is to change. */
  check(JSON.stringify(await sourceShows('default')) === '{"custom":true,"command":false}',
    'and the default shows the same fields, unapplied')

  /* **Reading the config must not promote anything.** `loadConfigInto` writes
     every one of those fields, and the promotion listens on the same events a
     person's typing raises — so a load that promoted would turn every checkout
     custom on the first open, and mark the pane unsaved while it did it. The
     assignment raises no event, and this is what says so. */
  await page.click('#setdiscard').catch(() => {})
  await page.waitForTimeout(300)
  /* **And it reads `command` here, which is the migration working.** This sandbox
     sets `reviews_command` and nothing else — the shape every config written
     before `reviews_source` existed has — so the daemon has to answer `command`
     for it. Answering `default` would be this build silently switching off a
     configured queue on first read. */
  check(await page.$eval('#setrvsource', (s) => s.value) === 'command',
    'a config with only a review command reads back as the command source')
  check(await page.$eval('#setdiscard', (b) => b.hidden),
    'and does not mark the pane unsaved')

  /* **And typing one promotes the mode.** A rule typed under `default` would
     otherwise be saved and ignored, with the pane looking exactly as it did —
     which is the trap this exists to close. */
  // Back to `default` first: the Discard above put this sandbox's own `command`
  // back, and that hides the field this is about to type into.
  await page.selectOption('#setrvsource', 'default')
  await page.fill('#setrvhigh', 'security, incident')
  await page.waitForTimeout(150)
  check(await page.$eval('#setrvsource', (s) => s.value) === 'custom',
    'and typing a rule under it switches the source to custom')
  /* And clearing it again takes the promotion back with it: left at `custom`, the
     draft differs from the config by a change nobody made, and stays unsaved.
     Still unsaved here regardless, because the select above moved off `command`. */
  await page.fill('#setrvhigh', '')
  await page.waitForTimeout(150)
  check(await page.$eval('#setrvsource', (s) => s.value) === 'default',
    'and clearing it again puts the source back to default')
  await page.fill('#setrvhigh', 'security, incident')
  /* A checkbox too, which raises `change` and not `input` in some engines — the
     same split the dirty listener is written for. */
  await page.selectOption('#setrvsource', 'default')
  await page.check('#setrvnodraft')
  await page.waitForTimeout(150)
  check(await page.$eval('#setrvsource', (s) => s.value) === 'custom',
    'and so does ticking one')

  /* The labels typed under one source are still there after a look at another:
     the daemon stores them whichever is selected, and the pane has to match. */
  await page.selectOption('#setrvsource', 'command')
  await page.selectOption('#setrvsource', 'custom')
  check(await page.$eval('#setrvhigh', (i) => i.value) === 'security, incident',
    'and what you typed survives a look at another source')
  await page.click('#setdiscard')
  await page.waitForTimeout(300)
  // A theme control is this browser's and applies at once, so it is not a draft.
  await page.click('.settings-tab[data-tab="theme"]')
  await page.selectOption('#thpreset', { index: 1 }).catch(() => {})
  await page.waitForTimeout(300)
  check(await page.$eval('#setdiscard', (b) => b.hidden),
    'changing the theme does not mark the config unsaved')

  /* "Always show project badges" draws the rail's project header, badge and all,
     with one project open, and unticking it takes the header away again. */
  const railBadge = () => page.evaluate(() => !!document.querySelector('#rail .co-head .co-badge'))
  const badgeBefore = await railBadge()
  await page.click('#thbadges')
  const badgeShown = await page.waitForFunction(() => !!document.querySelector('#rail .co-head .co-badge') || null,
    null, { timeout: 5000 }).then(() => true, () => false)
  await page.click('#thbadges')
  const badgeHidden = await page.waitForFunction(() => !document.querySelector('#rail .co-head') || null,
    null, { timeout: 5000 }).then(() => true, () => false)
  check(!badgeBefore && badgeShown && badgeHidden,
    `always show badges draws the rail's project header with one project, got ${JSON.stringify({ badgeBefore, badgeShown, badgeHidden })}`)

  /* **A project's colour, on its own page.** The project's heading opens it: eight
     swatches, a picker and auto. A pick goes to the host and comes back as the new
     project list, which redraws the row with that swatch pressed. Put back to auto
     after. */
  await page.click('#setprojects .settings-co[data-open]')
  const onPage = await page.evaluate(() => ({
    tab: document.getElementById('settings')?.dataset.tab,
    picked: document.querySelector('#setprojects .settings-co[data-open]')?.getAttribute('aria-selected'),
  }))
  check(onPage.tab === 'project' && onPage.picked === 'true',
    `the project's heading opens its own page, got ${JSON.stringify(onPage)}`)
  const swatchCount = await page.$$eval('#setcolour .settings-row', (rows) => rows.map((r) =>
    `${r.querySelectorAll('.cosw-b:not(.cosw-own)').length}+${r.querySelectorAll('input.cosw-own').length}`))
  check(JSON.stringify(swatchCount) === '["8+1"]',
    `the page holds that project's eight colours and a picker, got ${JSON.stringify(swatchCount)}`)
  await page.click('#setcolour .settings-row:first-child .cosw-b:nth-child(5)')
  const bandPicked = await poll(async () => {
    const core = await import('/js/core.js')
    const pressed = document.querySelector('#setcolour .settings-row:first-child .cosw-b:nth-child(5)')?.getAttribute('aria-pressed')
    return core.CHECKOUTS[0]?.band === 5 && pressed === 'true' || null
  }, { timeout: 5000 }).then(() => true, () => false)
  check(bandPicked, 'picking rose stores band 5 for the project and shows it pressed')
  /* A colour of your own replaces the band, and a drawn badge wears it. Gradient
     first, because on auto a checkout with a GitHub remote shows its owner's
     avatar and has no hue at all. The picker is the platform's, so the test sets
     the input's value the way it would. */
  await page.click('#seticon .opsegb:nth-child(2)')
  await poll(async () => (await import('/js/core.js')).CHECKOUTS[0]?.icon === 'gradient', { timeout: 5000 }).catch(() => {})
  await page.$eval('#setcolour .settings-row:first-child .cosw-own', (i) => {
    const input = /** @type {HTMLInputElement} */ (i)
    input.value = '#3366cc'
    input.dispatchEvent(new Event('change'))
  })
  const ownPicked = await poll(async () => {
    const core = await import('/js/core.js')
    const own = document.querySelector('#setcolour .settings-row:first-child .cosw-own')
    const badge = document.querySelector('#setbadge .co-badge')
    const stop = badge?.querySelector('linearGradient stop')?.getAttribute('stop-color') ?? ''
    return core.CHECKOUTS[0]?.colour === '#3366cc' && !core.CHECKOUTS[0]?.band
      && own?.classList.contains('on') && stop.startsWith('hsl(220 ') || null
  }, { timeout: 5000 }).then(() => true, () => false)
  check(ownPicked, 'a picked colour replaces the band, and the badge takes its hue')
  /* The gradient's initial is white, so every stop it can draw is darkened until
     white reads on it, whatever hue a path or a pick gives. 4.5 is WCAG's bar for
     small text. */
  const unreadable = await page.evaluate(async () => {
    const { gradientStops } = await import('/js/badge-art.js')
    const contrast = (/** @type {{ h: number, s: number, l: number }} */ { h, s, l }) => {
      const a = (s / 100) * Math.min(l / 100, 1 - l / 100)
      const f = (/** @type {number} */ n) => {
        const k = (n + h / 30) % 12
        const c = l / 100 - a * Math.max(-1, Math.min(k - 3, 9 - k, 1))
        return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4
      }
      return 1.05 / (0.2126 * f(0) + 0.7152 * f(8) + 0.0722 * f(4) + 0.05)
    }
    const bad = []
    for (let hue = 0; hue < 360; hue += 5) {
      const { from, to } = gradientStops(`project-${hue}`, hue)
      if (contrast(from) < 4.5 || contrast(to) < 4.5) bad.push(hue)
    }
    return bad
  })
  check(!unreadable.length, `a badge's initial reads on every hue, got ${unreadable.length} below 4.5: ${unreadable.slice(0, 6).join(' ')}`)
  await page.click('#setcolour .settings-row:first-child .cosw-auto')
  await page.click('#seticon .opsegb:first-child')
  await poll(async () => {
    const c = (await import('/js/core.js')).CHECKOUTS[0]
    return !c?.band && !c?.icon || null
  }, { timeout: 5000 }).catch(() => {})
  await page.click('#setclose')
  await page.waitForTimeout(300)
  /* The rail header's "colour and icon…" lands on that page. One project draws no header to
     right-click, so this asks the function the menu item calls. */
  const fromRail = await page.evaluate(async () => {
    const core = await import('/js/core.js')
    const settings = await import('/js/settings.js')
    settings.openProject(core.CHECKOUTS[0].path)
    return document.getElementById('settings')?.dataset.tab
  })
  check(fromRail === 'project', `the rail's colour item opens the project's page, got ${fromRail}`)
  await page.click('#setclose')
  await page.waitForTimeout(300)

  /* --- a checkout with no forge has no PR pane --------------------------------- */

  /* The sandbox's `origin` is a local clone, so GitHub has never heard of it —
     which is the shape of a fresh install. A PR pane there is chrome around "this
     does not apply here", with nothing in it to act on. */
  /* **Computed style, not the `hidden` property.** `.rvblock` carries an author
     `display:flex`, which beats the UA's `[hidden]{display:none}` — so a pane given
     `el.hidden = true` was laid out and on screen while the property read `true`,
     and the first version of this check passed over it. Whether a thing is *drawn*
     is the only question worth asking of a page. */
  const forgeless = await page.evaluate(() => {
    const rv = document.querySelector('#rvblock')
    return {
      drawn: ['#prpane', '#splitpr'].filter((q) => {
        const e = document.querySelector(q)
        return !e || getComputedStyle(e).display !== 'none'
      }),
      rvShown: !!rv && getComputedStyle(rv).display !== 'none',
      rvText: (rv?.textContent || '').trim().replace(/\s+/g, ' '),
    }
  })
  check(forgeless.drawn.length === 0,
    `a checkout with no forge draws no PR pane and no handle for one, got ${JSON.stringify(forgeless.drawn)}`)
  // The other way round, with a remote put in the page's own snapshot: hiding the
  // pane from everybody would pass the check above.
  const forged = await page.evaluate(async () => {
    const core = await import('/js/core.js')
    const rail = await import('/js/rail.js')
    const pane = /** @type {HTMLElement} */ (document.querySelector('#prpane'))
    const was = core.snap.repos
    core.snap.repos = { ...was, upstream: 'someone/something' }
    rail.render()
    const shown = getComputedStyle(pane).display !== 'none' && !!pane.querySelector('.prgroup-head')
    core.snap.repos = was
    rail.render()
    return { shown, hiddenAgain: getComputedStyle(pane).display === 'none' }
  })
  check(forged.shown && forged.hiddenAgain,
    `a checkout with a forge has its PR pane, and one without loses it, got ${JSON.stringify(forged)}`)
  /* **And the review queue is still there, which is the point.** This sandbox has
     no forge *and* a `reviews_command`, which is a real arrangement — a repo that
     ranks its own reviews on a remote GitHub has never heard of. The queue was
     hidden on `repos.upstream` for one commit, so those rows were deleted from the
     window while the daemon went on fetching them. The pane answers to
     `reviews.state`: `off` is the daemon's own "no command and no repo", and a
     command that will not run is `degraded` and must read as broken. */
  /* **And `hidden` must actually hide it**, which this sandbox cannot reach on its
     own: `off` needs no command *and* no repo, and the preflight assertion above
     wants a command that is broken rather than absent. So the rule is asserted
     directly — an author `display` with no `[hidden]` companion is the trap
     `app.css` names in four other places, and it had this pane on screen behind a
     `hidden` that did nothing. */
  const hides = await page.evaluate(() => {
    const rv = document.querySelector('#rvblock')
    if (!rv) return null
    const was = rv.hidden
    rv.hidden = true
    const gone = getComputedStyle(rv).display === 'none'
    rv.hidden = was
    return gone
  })
  check(hides === true, 'a hidden review block is actually not displayed')

  check(forgeless.rvShown && /unavailable/.test(forgeless.rvText),
    `a configured review command is drawn whatever the forge says, got "${forgeless.rvText.slice(0, 60)}"`)

  /* --- the rail's session drag ---------------------------------------------- */

  /* Two more worktrees, made here rather than up front so the text assertions
     above run on the page they were written for. Three rows is the fewest that
     tells a reorder from a swap of the pair. */
  for (const name of ['drag-b', 'drag-c']) {
    const { session } = await t.api('POST', '/api/worktree', { name })
    await t.settled(session)
  }
  const rows = page.locator('#rail .sess[data-id]')
  await page.waitForFunction(() => document.querySelectorAll('#rail .sess[data-id]').length >= 3,
    null, { timeout: 15_000 })

  const railNames = () => page.$$eval('#rail .sess[data-id] .sess-name', (ns) => ns.map((n) => n.textContent))
  const before = await railNames()
  const last = before[before.length - 1]
  await rows.nth(await rows.count() - 1).dragTo(rows.nth(0))
  /* The drop writes the order and renders from it; nothing here waits on the
     daemon, so this is the render rather than a round trip. Polled rather than
     slept, because a snapshot arrives every second and the failure this guards is
     one of them rebuilding the list back. */
  const moved = await page.waitForFunction(
    (want) => document.querySelector('#rail .sess[data-id] .sess-name')?.textContent === want,
    last, { timeout: 5000 },
  ).then(() => true).catch(() => false)
  check(moved, 'a dragged session row lands where it was dropped')
  // A drag-and-drop from a bar crashes the app on Wayland, so the page refuses it.
  // Only a page with window chrome has bars to pull, which is the `--mac` run.
  const noBarDrag = await page.$eval('.top-c', (bar) => document.body.dataset.chrome === 'none'
    ? null : !bar.dispatchEvent(new DragEvent('dragstart', { bubbles: true, cancelable: true })))
  if (noBarDrag !== null) check(noBarDrag, 'a drag-and-drop never starts from a titlebar')
  const after = await railNames()
  // Sorted joins settle both halves: unequal lengths cannot produce equal joins.
  check([...after].sort().join('|') === [...before].sort().join('|'),
    'the drag neither loses a row nor invents one')

  /* The order is yours, so it has to outlive the page. A reload plus the snapshots
     that land after it is the whole failure mode: the list was right until the
     daemon spoke. */
  await page.reload({ waitUntil: 'domcontentloaded' })
  await page.waitForFunction(() => document.body.classList.contains('ready'), null, { timeout: 15_000 })
  await page.waitForTimeout(2000)
  check((await railNames()).join('|') === after.join('|'), 'the order survives a reload and the snapshots after it')

  /* **A wheel speed picked on the old scale stays the speed it was.** 100% used to
     be a multiplier of 1 and is 0.3 now, so a stored 50% has to come back as 167%,
     and the old key has to go or the next load converts it a second time. */
  await page.evaluate(() => { localStorage.setItem('orch.wheelScale', '0.5'); localStorage.removeItem('orch.wheelSpeed') })
  await page.reload({ waitUntil: 'domcontentloaded' })
  await page.waitForFunction(() => document.body.classList.contains('ready'), null, { timeout: 15_000 })
  const wheel = await page.evaluate(() => ({
    shown: document.getElementById('wsval')?.textContent,
    old: localStorage.getItem('orch.wheelScale'),
    now: localStorage.getItem('orch.wheelSpeed'),
  }))
  check(JSON.stringify(wheel) === '{"shown":"167%","old":null,"now":"1.67"}',
    `an old wheel speed moves onto the new scale, got ${JSON.stringify(wheel)}`)
  await page.evaluate(() => localStorage.removeItem('orch.wheelSpeed'))

  /* **A drag shows where it will land, and a stray move does not end it.** Driven
     with dispatched events, because the order is the point: `dragover`, then a
     `pointermove` with no button held, then `drop`. That move used to clear the
     drag, so `drop` found nothing and the rail did not change. Whether WebKitGTK
     sends it during a real drag cannot be seen from here; the sequence can. */
  const dragOrder = await page.evaluate(() => {
    const rowsNow = [...document.querySelectorAll('#rail .sess[data-id]')]
    const from = rowsNow[rowsNow.length - 1]
    const onto = rowsNow[0]
    const box = onto.getBoundingClientRect()
    const fire = (/** @type {Element} */ node, /** @type {string} */ type) => node.dispatchEvent(new DragEvent(type, {
      bubbles: true, cancelable: true, clientY: box.top + 2, dataTransfer: new DataTransfer(),
    }))
    fire(from, 'dragstart')
    fire(onto, 'dragover')
    const line = onto.classList.contains('drop-before')
    document.dispatchEvent(new PointerEvent('pointermove', { bubbles: true, buttons: 0 }))
    fire(onto, 'drop')
    fire(from, 'dragend')
    return { line, id: from.getAttribute('data-id') }
  })
  check(dragOrder.line, 'a drag over a row draws the line where it will land')
  const landed = await page.waitForFunction(
    (id) => document.querySelector('#rail .sess[data-id]')?.getAttribute('data-id') === id,
    dragOrder.id, { timeout: 5000 },
  ).then(() => true, () => false)
  check(landed, 'a pointer move during a drag does not end it, and the drop lands')
  check(await page.$$eval('#rail .drop-before, #rail .drop-after', (n) => n.length) === 0,
    'and the line is gone once it has')
  /* **Let go under the last row, and it goes last.** Only a row took a drop, so the
     space below the list did nothing and showed no line: the report was a session
     dragged "to the bottom of my rail" that did not move. Dispatched on the rail
     itself, below every row, which is where that hand let go. */
  const toBottom = await page.evaluate(() => {
    const rowsNow = [...document.querySelectorAll('#rail .sess[data-id]')]
    const from = rowsNow[0]
    const last = rowsNow[rowsNow.length - 1]
    const rail = /** @type {HTMLElement} */ (document.getElementById('rail'))
    const y = Math.min(rail.getBoundingClientRect().bottom - 2, last.getBoundingClientRect().bottom + 40)
    const at = document.elementFromPoint(last.getBoundingClientRect().left + 20, y) ?? rail
    const fire = (/** @type {Element} */ node, /** @type {string} */ type) => node.dispatchEvent(new DragEvent(type, {
      bubbles: true, cancelable: true, clientY: y, dataTransfer: new DataTransfer(),
    }))
    fire(from, 'dragstart')
    fire(at, 'dragover')
    const line = last.classList.contains('drop-after')
    fire(at, 'drop')
    fire(from, 'dragend')
    return { line, id: from.getAttribute('data-id'), under: at.closest('.sess') ? 'a row' : at.id || at.className }
  })
  check(toBottom.line, `a drag below the last row draws the line under it (over ${toBottom.under})`)
  const wentLast = await page.waitForFunction((id) => {
    const r = [...document.querySelectorAll('#rail .sess[data-id]')]
    return r[r.length - 1]?.getAttribute('data-id') === id
  }, toBottom.id, { timeout: 5000 }).then(() => true, () => false)
  check(wentLast, 'and letting go there puts the row last')
  // And back to the top, so the step below finds the order it restores.
  await page.evaluate((id) => {
    const rowsNow = [...document.querySelectorAll('#rail .sess[data-id]')]
    const from = rowsNow.find((r) => r.getAttribute('data-id') === id)
    const first = rowsNow[0]
    const y = first.getBoundingClientRect().top + 2
    for (const [node, type] of [[from, 'dragstart'], [first, 'dragover'], [first, 'drop'], [from, 'dragend']]) {
      node?.dispatchEvent(new DragEvent(type, { bubbles: true, cancelable: true, clientY: y, dataTransfer: new DataTransfer() }))
    }
  }, toBottom.id)
  await page.waitForFunction((id) => document.querySelector('#rail .sess[data-id]')?.getAttribute('data-id') === id,
    toBottom.id, { timeout: 5000 })

  /* Put it back, below the last row, so everything after this sees the rail it
     saw before: the next check clicks the last row, and the find checks further
     down search whatever that selected. */
  await page.evaluate((id) => {
    const from = document.querySelector(`#rail .sess[data-id="${id}"]`)
    const rowsNow = [...document.querySelectorAll('#rail .sess[data-id]')]
    const onto = rowsNow[rowsNow.length - 1]
    const box = onto.getBoundingClientRect()
    for (const [node, type] of [[from, 'dragstart'], [onto, 'dragover'], [onto, 'drop'], [from, 'dragend']]) {
      node?.dispatchEvent(new DragEvent(type, {
        bubbles: true, cancelable: true, clientY: box.bottom - 2, dataTransfer: new DataTransfer(),
      }))
    }
  }, dragOrder.id)
  await page.waitForFunction((want) => [...document.querySelectorAll('#rail .sess[data-id] .sess-name')]
    .map((n) => n.textContent).join('|') === want, after.join('|'), { timeout: 5000 })

  /* **Grouping is a drag held still on the middle of a row.** Sorting stays the
     gesture you get: a drag that only passes over a row's middle draws the sort
     line, and only one that rests there for `GROUP_HOLD_MS` lights the row and
     groups on the drop. Then the group folds, keeps that over a reload, and a
     member dragged back out dissolves it, since a group of one is not drawn. The
     order is put back from storage afterwards, so the checks below see the rail
     they were written for. */
  const savedOrder = await page.evaluate(() => localStorage.getItem('orch.sessionOrder'))
  const grouping = await page.evaluate(async () => {
    const tree = () => [...document.querySelectorAll('#rail .sess[data-id]')]
    const [onto, from] = tree()
    if (!onto || !from) return { skipped: true }
    const ontoId = onto.getAttribute('data-id')
    const fromId = from.getAttribute('data-id')
    const ontoName = onto.querySelector('.sess-name')?.textContent
    const fire = (/** @type {Element} */ node, /** @type {string} */ type, /** @type {number} */ y) => node.dispatchEvent(
      new DragEvent(type, { bubbles: true, cancelable: true, clientY: y, dataTransfer: new DataTransfer() }))
    const mid = (/** @type {Element} */ n) => { const b = n.getBoundingClientRect(); return b.top + b.height / 2 }
    fire(from, 'dragstart', mid(from))
    fire(onto, 'dragover', mid(onto))
    const passing = onto.classList.contains('drop-into') ? 'into' : onto.className.match(/drop-\w+/)?.[0] ?? 'none'
    await new Promise((r) => setTimeout(r, 700))
    fire(onto, 'dragover', mid(onto))
    const held = onto.classList.contains('drop-into')
    fire(onto, 'drop', mid(onto))
    fire(from, 'dragend', mid(from))
    return { skipped: false, passing, held, ontoId, fromId, ontoName }
  })
  if (!grouping.skipped) {
    check(grouping.passing !== 'into', `a drag passing over a row's middle sorts rather than groups, got ${grouping.passing}`)
    check(grouping.held, 'a drag held on a row\'s middle lights that row as the one it groups with')
    const grouped = await page.waitForFunction(({ ontoId, fromId }) => {
      const head = document.querySelector('#rail .ghead')
      const members = [...document.querySelectorAll('#rail .sess.member')].map((r) => r.getAttribute('data-id'))
      return head && members.join('|') === `${ontoId}|${fromId}` ? head.querySelector('.sess-name')?.textContent : false
    }, grouping, { timeout: 5000 }).then((h) => h.jsonValue(), () => null)
    check(grouped === grouping.ontoName,
      `the drop makes a group named after the row it landed on, with both rows under it, got ${JSON.stringify(grouped)}`)

    /* **A long name is cut inside a group too.** The members' box took its width
       from the longest name, so the row ran past the rail and its marks and state
       word were off the edge. Measured in the call that sets the name, before a
       snapshot can rebuild the row. */
    const over = await page.evaluate(() => {
      const row = document.querySelector('#rail .sess.member')
      const name = row?.querySelector('.sess-name')
      const box = document.querySelector('#rail .gbody')
      if (!row || !name || !box) return null
      const was = name.textContent
      name.textContent = 'a session name far too long for the rail '.repeat(5)
      const past = row.getBoundingClientRect().right - box.getBoundingClientRect().right
      name.textContent = was
      return past
    })
    check(over !== null && over <= 0, `a long name in a group is cut rather than widening its row, got ${over}px past`)

    /* **A fold moves.** The members stay in a shutting box for the length of the
       move and go after it, so a box that went shut with its rows still inside it
       is the move having happened. Watched by an observer installed before the
       press, rather than sampled after it, because the move is 180ms and a
       sample is a race with it. */
    await page.evaluate(() => {
      const w = /** @type {any} */ (window)
      w.__foldMoved = false
      const box = document.querySelector('#rail .gbody')
      if (!box) return
      new MutationObserver(() => {
        if (box.classList.contains('shut') && box.querySelector('.sess.member')) w.__foldMoved = true
      }).observe(box, { attributes: true, attributeFilter: ['class'] })
    })
    await page.click('#rail .ghead')
    const folded = await page.waitForFunction(() => {
      const head = document.querySelector('#rail .ghead')
      return head?.getAttribute('aria-expanded') === 'false' && !document.querySelector('#rail .sess.member')
        && !!head.querySelector('.sess-sub .dot') && !!head.querySelector('.sess-sub .sess-state')
    }, null, { timeout: 5000 }).then(() => true, () => false)
    check(folded, 'a pressed group head folds, and the folded head carries a member\'s dot and state')
    check(await page.evaluate(() => /** @type {any} */ (window).__foldMoved) === true,
      'a group folds by moving, its rows kept until the box has shut')
    await page.reload({ waitUntil: 'domcontentloaded' })
    await page.waitForFunction(() => document.body.classList.contains('ready'), null, { timeout: 15_000 })
    await page.waitForTimeout(1500)
    check(await page.evaluate(() => document.querySelector('#rail .ghead')?.getAttribute('aria-expanded')) === 'false',
      'a group and its fold survive a reload and the snapshots after it')

    await page.click('#rail .ghead')
    await page.waitForFunction(() => document.querySelectorAll('#rail .sess.member').length === 2, null, { timeout: 5000 })
    const outed = await page.evaluate(({ fromId }) => {
      const from = document.querySelector(`#rail .sess.member[data-id="${fromId}"]`)
      const head = document.querySelector('#rail .ghead')
      if (!from || !head) return 'no group'
      const y = head.getBoundingClientRect().top + 2
      for (const [node, type] of [[from, 'dragstart'], [head, 'dragover'], [head, 'drop'], [from, 'dragend']]) {
        node.dispatchEvent(new DragEvent(type, { bubbles: true, cancelable: true, clientY: y, dataTransfer: new DataTransfer() }))
      }
      return 'dropped'
    }, grouping)
    const dissolved = outed === 'dropped' && await page.waitForFunction(
      () => !document.querySelector('#rail .ghead') && !document.querySelector('#rail .sess.member'),
      null, { timeout: 5000 }).then(() => true, () => false)
    check(dissolved, 'a member dragged out of a two-row group ends the group')
    check([...await railNames()].sort().join('|') === [...after].sort().join('|'),
      'grouping and ungrouping neither lose a row nor invent one')
  }
  await page.evaluate((saved) => {
    if (saved === null) localStorage.removeItem('orch.sessionOrder')
    else localStorage.setItem('orch.sessionOrder', saved)
  }, savedOrder)
  await page.reload({ waitUntil: 'domcontentloaded' })
  await page.waitForFunction(() => document.body.classList.contains('ready'), null, { timeout: 15_000 })
  await page.waitForFunction((want) => [...document.querySelectorAll('#rail .sess[data-id] .sess-name')]
    .map((n) => n.textContent).join('|') === want, after.join('|'), { timeout: 10_000 })

  /* A drag whose `dragend` never reached the page left the rail frozen: it stands
     still while a drag is in flight, so the highlight stayed on one row while a
     click selected another and the terminal followed. A `dragstart` with no end is
     that state; the next press has to end it. */
  await page.evaluate(() => document.querySelector('#rail .sess[data-id]')
    ?.dispatchEvent(new DragEvent('dragstart', { bubbles: true })))
  const target = rows.nth(await rows.count() - 1)
  const targetId = await target.getAttribute('data-id')
  await target.click()
  const unfrozen = await page.waitForFunction(
    (id) => document.querySelector(`#rail .sess[data-id="${id}"]`)?.getAttribute('aria-current') === 'true',
    targetId, { timeout: 3000 },
  ).then(() => true, () => false)
  check(unfrozen, 'a drag that never ended does not freeze the rail\'s highlight')

  /* **A project's head is one control, like a group's.** Its fill shows anywhere on
     the strip, and one click folds or opens it: on the name, and on the empty end. */
  await page.evaluate(async () => {
    const core = await import('/js/core.js')
    const rail = await import('/js/rail.js')
    core.setCheckouts([...core.CHECKOUTS, { ...core.CHECKOUTS[0], path: '/nowhere/two', name: 'two', live: false }])
    rail.render()
  })
  const projectHead = page.locator('#rail .co-head').first()
  const headState = () => projectHead.evaluate((h) => ({
    open: h.getAttribute('aria-expanded'),
    shut: !!h.parentElement?.querySelector('.co-body.shut'),
  }))
  await page.mouse.move(700, 400)
  const fillOf = () => projectHead.evaluate((h) => getComputedStyle(h, '::before').backgroundColor)
  const restFill = await fillOf()
  await projectHead.hover()
  const headLit = await until('the project head to light up', async () => (await fillOf()) !== restFill || null, { timeout: 3000 })
    .then(() => true, () => false)
  const headBefore = await headState()
  await projectHead.locator('.co-name').click()
  const headFolded = await headState()
  const headBox = await projectHead.boundingBox()
  await page.waitForTimeout(600) // two separate clicks, never a double one
  await projectHead.click({ position: { x: (headBox?.width ?? 0) - 12, y: (headBox?.height ?? 0) / 2 } })
  const headOpened = await headState()
  check(headLit && headBefore.open === 'true' && !headBefore.shut && headFolded.open === 'false' && headFolded.shut
    && headOpened.open === 'true' && !headOpened.shut,
    `a project head lights up on hover and one click folds or opens it, got ${JSON.stringify({ headLit, headBefore, headFolded, headOpened })}`)
  await page.evaluate(async () => {
    const core = await import('/js/core.js')
    core.setCheckouts(core.CHECKOUTS.filter((c) => c.path !== '/nowhere/two'))
    ;(await import('/js/rail.js')).render()
  })

  /* **A dragged project shows where it lands, and can land last.** A drop used to
     mean "above the header under the pointer", with nothing drawn and no way to
     the bottom. Two closed projects are put beside the real one in the page only,
     and the order route is answered here, so the host never hears of them. */
  /** @type {string[][]} */
  const ordersSent = []
  await page.route('**/api/host/checkout/order', (route) => {
    ordersSent.push(route.request().postDataJSON().paths)
    return route.fulfill({ json: {} })
  })
  const projectDrag = await page.evaluate(async () => {
    const core = await import('/js/core.js')
    const rail = await import('/js/rail.js')
    const real = [...core.CHECKOUTS]
    const extra = (/** @type {string} */ n) => ({ ...real[0], path: `/nowhere/${n}`, name: n, live: false })
    core.setCheckouts([...real, extra('two'), extra('three')])
    rail.render()
    const blocks = /** @type {HTMLElement[]} */ ([...document.querySelectorAll('#rail .co-block')])
    const head = /** @type {HTMLElement} */ (blocks[0].querySelector('.co-head'))
    const fire = (/** @type {Element} */ node, /** @type {string} */ type, /** @type {number} */ y) => node.dispatchEvent(
      new DragEvent(type, { bubbles: true, cancelable: true, clientY: y, dataTransfer: new DataTransfer() }))
    const marks = () => blocks.map((b) => b.classList.contains('drop-before') ? 'before' : b.classList.contains('drop-after') ? 'after' : '-').join(' ')
    const top = (/** @type {number} */ i) => blocks[i].getBoundingClientRect().top + 2
    const bottom = (/** @type {number} */ i) => blocks[i].getBoundingClientRect().bottom - 2
    fire(head, 'dragstart', top(0))
    fire(blocks[0], 'dragover', bottom(0))
    const own = marks()
    fire(blocks[1], 'dragover', top(1))
    const stays = marks()
    fire(blocks[1], 'dragover', bottom(1))
    const between = marks()
    const scroller = /** @type {HTMLElement} */ (document.getElementById('rail'))
    fire(scroller, 'dragover', bottom(2) + 40)
    const last = marks()
    fire(scroller, 'drop', bottom(2) + 40)
    const gone = marks()
    fire(head, 'dragend', 0)
    core.setCheckouts(real)
    rail.render()
    return { own, stays, between, last, gone, want: ['/nowhere/two', '/nowhere/three', real[0].path] }
  })
  check(projectDrag.own === '- - -' && projectDrag.stays === '- - -',
    `a project dragged over where it already is draws no line, got ${JSON.stringify(projectDrag)}`)
  check(projectDrag.between === '- after -' && projectDrag.last === '- - after' && projectDrag.gone === '- - -',
    `a dragged project draws the line where it lands, and the drop takes it away, got ${JSON.stringify(projectDrag)}`)
  await until('the project order', async () => ordersSent.length > 0 || null, { timeout: 5000 }).catch(() => {})
  check(JSON.stringify(ordersSent) === JSON.stringify([projectDrag.want]),
    `and below the last project puts it last, got ${JSON.stringify(ordersSent)}`)
  await page.unroute('**/api/host/checkout/order')

  /* --- the number the window chrome depends on --------------------------------- */

  /* **The top row's height is two copies of one number**, and the other is
     `TOP_ROW` in `desktop/src/main.rs`: macOS centres the traffic lights in a 28pt
     band of its own, so putting them on this row's centre line needs the row's
     height in Rust (#29). Nothing in a browser can see the lights — that half is
     `app-check` on the macOS runner — so what is asserted here is the half a browser *can*
     see, which is the number the other half is derived from. */
  const topRow = await page.evaluate(
    () => getComputedStyle(document.querySelector('.app')).gridTemplateRows.split(' ')[0])
  check(topRow === '46px', `the top row is 46px, or TOP_ROW in main.rs is now wrong — got ${topRow}`)

  /* --- the close code the page stops retrying on (#32) -------------------------- */

  /* **Two copies of one number**, and the other is `PTY_EXITED` in
     `crates/orchd-serve/src/ws.rs`. The page reconnects with backoff when a pty
     socket drops, because a dropped one used to eat every keystroke under a
     blinking cursor (#7) — so a shell somebody typed `exit` into retried forever,
     against a pty the daemon had already reaped. The daemon says which of the two
     happened with a close code now, and the page stops only on that one.

     The behaviour is driven on the wire by
     `tools/e2e/flows/22-drawer-processes.mjs`, which ends a real shell and asserts
     the code it receives. What that flow cannot see is the page agreeing about the
     number, and a mismatch is silent: every close would read as a blip again. Read
     out of the served source, because the constant is module-private and exporting
     it for a test would be the wrong trade.

     What neither holds is the pane's own badge. Driving it needs a pane that is
     attached at the moment its pty dies, and by the end of a run the board has
     moved on — every attempt read whichever pane the drawer or the centre had
     fallen back to. Left to the two halves above, deliberately. */
  const termSrc = await page.evaluate(() => fetch('/js/term.js').then((r) => r.text()))
  check(/const PTY_EXITED = 4000\b/.test(termSrc),
    'term.js still stops its backoff on close code 4000')

  /* --- the add row, at every rail width --------------------------------------- */

  /* The two add buttons and `archived` are a row each under the list. They spent
     a commit on the project header instead, which costs no row — and three labels
     did not fit: at `COLS.rail.min`, 210px and one drag away, the last of them ran
     off the right edge, where `.rail`'s `overflow:hidden` swallows it silently.
     The rows have the same arithmetic to answer, so it is measured here rather
     than reasoned about. */
  const { session: doomed } = await t.api('POST', '/api/worktree', { name: 'archive-me' })
  await t.settled(doomed)
  await t.api('POST', `/api/session/${doomed}/kill`)
  await page.waitForFunction(() => !!document.querySelector('#rail .ws-add .arctoggle'),
    null, { timeout: 15_000 })

  const addText = await page.$$eval('#rail .ws-add .addbtn', (b) => b.map((x) => x.querySelector('.addlbl')?.textContent))
  check(addText.join('|') === 'Worktree|Main',
    `the add row carries both verbs, got ${JSON.stringify(addText)}`)
  check(await page.locator('#rail .ws-title .addbtn').count() === 0,
    'and the project header carries none of them')

  const atWidth = (px) => page.evaluate((w) => {
    const root = document.documentElement
    const had = root.style.getPropertyValue('--rail')
    root.style.setProperty('--rail', `${w}px`)
    const rail = document.querySelector('#rail').getBoundingClientRect()
    const arc = document.querySelector('#rail .ws-add .arctoggle').getBoundingClientRect()
    const name = document.querySelector('#rail .ws-title .co-name').getBoundingClientRect()
    const first = document.querySelector('#rail .ws-add .addbtn').getBoundingClientRect()
    const word = document.querySelector('#rail .ws-add .arclbl').getBoundingClientRect().width > 0
    root.style.setProperty('--rail', had)
    return { spill: Math.round(arc.right - rail.right), arc: Math.round(arc.width), name: Math.round(name.width),
      word, oneLine: arc.top === first.top }
  }, px)

  for (const w of [400, 210]) {
    const { spill, arc, name, word, oneLine } = await atWidth(w)
    check(spill <= 0, `at ${w}px the archive stays inside the rail, overflowed by ${spill}px`)
    // Clipped to nothing is the same fault as pushed off the edge, one rule along.
    check(arc >= 24, `at ${w}px the archive keeps its box, got ${arc}px wide`)
    check(name >= 24, `at ${w}px the project name is readable, got ${name}px`)
    // Wide it keeps its word; narrow the word goes so the row stays one line.
    check(w === 210 ? !word && oneLine : word, `at ${w}px the archive ${w === 210 ? 'drops its word and stays on the row' : 'keeps its word'}`)
  }

  /* --- the rail row: one clock, and the PR colours it takes -------------------- */

  /* **The attention bar is gone**, and this is what says it stayed gone. It spent a
     row on a count the amber dots already carry. */
  check(await page.locator('#waitbar').count() === 0,
    'the attention bar is not in the page')

  /* One clock a row, and it is the waiting one. The creation age used to sit hard
     right on every row, three characters from the waiting duration and taking the
     width the name was clipped for; it is in the row's card now, which its state
     word opens. `.sess-id` is still the archive's, which is why this asks about a
     *live* row. */
  /* A row that ended folds away first, and until it is gone it is still the first
     `.sess` here: it takes no pointer, so hovering it opens nothing. */
  await page.waitForFunction(() => !document.querySelector('#rail .sess.leaving'), null, { timeout: 5000 })
  const liveRow = page.locator('#rail .sess[data-id]').first()
  check(await liveRow.locator('.sess-id').count() === 0,
    'a live row draws no creation age')
  check(await liveRow.getAttribute('title') === null, 'and no tooltip either')
  /* A few pixels above the word, not on it: the whole right side of the row
     opens the card, and a word's own box is shorter than the row. */
  const word = await liveRow.locator('.sess-state').boundingBox()
  const rowBox = await liveRow.boundingBox()
  if (word && rowBox) await page.mouse.move(word.x + word.width / 2, rowBox.y + 3)
  const since = await page.waitForFunction(() => {
    const c = document.querySelector('.ovcard:not([hidden])')
    return c ? c.querySelector('.ovc-sub')?.textContent ?? '' : null
  }, null, { timeout: 3000 }).then((h) => h.jsonValue()).catch(() => null)
  check(/^started .+ ago( · waiting .+)?$/.test(since ?? ''),
    `hovering above the state word opens the card, which says when it started, got ${JSON.stringify(since)}`)
  /* **What the agent asks is in that card**, and a question that arrives under the
     open card is drawn: only the signature can say the card changed. Put in the
     page's snapshot only; flow 66 is what says the daemon sends it. */
  {
    const asked = await page.evaluate(async (session) => {
      const core = await import('/js/core.js')
      const { render } = await import('/js/rail.js')
      const c = core.activeCheckout()
      const real = core.snapshotOf(c.path)
      const put = (/** @type {any} */ extra) => {
        core.receive(c, { ...real, sessions: real.sessions.map((s) => s.id === session ? { ...s, ...extra } : s) })
        render()
        const ask = document.querySelector('.ovcard:not([hidden]) .ovc-ask')
        return ask && [ask.querySelector('p')?.textContent, ...[...ask.querySelectorAll('li')].map((l) => l.textContent)]
      }
      const option = (/** @type {string} */ label) => ({ label, description: '' })
      const ask = (/** @type {string} */ question) => ({ asking: { id: 'p',
        questions: [{ question, header: '', multi_select: false, options: [option('<b>Red</b>'), option('Green')] }] } })
      return { none: put({}), first: put(ask('Which colour?')), second: put(ask('Which size?')), wants: put({ wants: 'approve Bash: touch x' }), gone: put({}) }
    }, await liveRow.getAttribute('data-id'))
    check(JSON.stringify(asked) === JSON.stringify({ none: null,
      first: ['Which colour?', '<b>Red</b>', 'Green'], second: ['Which size?', '<b>Red</b>', 'Green'],
      wants: ['approve Bash: touch x'], gone: null }),
    `the open card says what the agent asks, and stops when it is answered, got ${JSON.stringify(asked)}`)
  }
  await page.mouse.move(700, 450)
  /* The waiting duration went the same way: the row says *that* it waits, the
     card says how long. Only a start keeps a clock on the row. */
  const clocked = await page.$$eval('#rail .sess[data-id] .sess-sub', (subs) => subs
    .filter((sub) => sub.querySelector('[data-clock]') && sub.querySelector('.sess-state')?.textContent !== 'starting')
    .length)
  check(clocked === 0, `a live row draws no waiting clock, got ${clocked}`)

  /* **A session an automation started says so**, with the top bar's bolt, and its
     card names the rule and opens it. The run is put in the page's snapshot only. */
  {
    const ruled = await liveRow.getAttribute('data-id')
    await page.evaluate(async (session) => {
      const core = await import('/js/core.js')
      const c = core.activeCheckout()
      const real = core.snapshotOf(c.path)
      const rule = { id: 'bolt-rule', name: 'nightly tidy', on: true, when: [], if: [],
        do: { agent: 'claude', skill: null, args: '', prompt: 'tidy', in: 'new-worktree' } }
      const run = { id: 'bolt-run', rule: rule.id, at_ms: Date.now(), number: null, about: null, state: 'done', text: 'Finished', again: false, session }
      core.receive(c, { ...real, automations: { ...real.automations, rules: { revision: 1, rules: [rule] }, runs: [run] } })
      ;(await import('/js/rail.js')).render()
    }, ruled)
    const bolted = await page.$$eval('#rail .sess[data-id]', (rows) => rows.filter((r) => r.querySelector('.sess-auto')).map((r) => /** @type {HTMLElement} */ (r).dataset.id))
    check(bolted.length === 1 && bolted[0] === ruled, `only the session a rule started wears the bolt, got ${JSON.stringify(bolted)}`)
    await liveRow.locator('.sess-auto').hover()
    const line = page.locator('.ovcard:not([hidden]) button.ovc-fact', { hasText: 'nightly tidy' })
    const named = await line.waitFor({ timeout: 3000 }).then(() => true, () => false)
    check(named, 'and its card names the rule')
    if (process.env.RAIL_SHOT) await page.screenshot({ path: process.env.RAIL_SHOT })
    if (named) await line.click()
    const opened = await page.inputValue('#autotitle', { timeout: 3000 }).catch(() => 'no editor')
    check(opened === 'nightly tidy', `which opens that rule, got ${opened}`)
    await page.click('#autoback')
    await page.keyboard.press('Escape')
    await page.waitForFunction(() => document.getElementById('autopage')?.hidden, null, { timeout: 5000 })
    await page.mouse.move(700, 450)
  }

  /* **The PR words and colours, asserted by calling them.** This sandbox has no
     forge, so no row in it can ever be a PR row — and these three functions are
     the whole of what a PR row says. Called in the real page for the reason
     `safeHref` is: the rendered page has nothing to look at, which is the point.

     The first line is #37's regression: `2 waiting on you` used to be returned
     ahead of everything else, so a row stopped saying the PR was conflicted or red
     the moment somebody commented. */
  const prWords = await page.evaluate(async () => {
    const core = await import('/js/core.js')
    return {
      counted: core.prState({ awaiting_you: 2, checks: 'failing' }),
      conflicted: core.prState({ mergeable: 'CONFLICTING' }),
      merged: core.prState({ outcome: 'merged' }),
      closed: core.prState({ outcome: 'closed' }),
      sevFailing: core.prSeverity({ checks: 'failing' }),
      sevConflict: core.prSeverity({ mergeable: 'CONFLICTING' }),
      sevOpen: core.prSeverity({ checks: 'passing' }),
      sevDraft: core.prSeverity({ is_draft: true }),
      sevRunning: core.prSeverity({ checks: 'pending' }),
      sevMerged: core.prSeverity({ outcome: 'merged' }),
      sevClosed: core.prSeverity({ outcome: 'closed' }),
      /* A sleeping row with a PR says the PR, not `sleeping`: the moon dot
         already says it sleeps. Built from the session's own memory of an
         ended PR, the one source this forge-less sandbox can carry. */
      asleepWithPr: core.stateLabel(/** @type {any} */ ({
        id: 'asleep-with-pr', workspace: 'nowhere', asleep: true, killed: false, pass: null,
        state: { state: 'exited' }, prs: [{ number: 7, outcome: 'merged' }], prs_unlinked: [], queue: { waiting: false },
      })),
    }
  })
  check(prWords.asleepWithPr === '#7 merged',
    `a sleeping session with a PR shows the PR on its row, got ${JSON.stringify(prWords.asleepWithPr)}`)
  check(prWords.counted === 'checks failing',
    `a thread count no longer outranks the PR's state, got ${JSON.stringify(prWords.counted)}`)
  check(prWords.conflicted === 'conflicted' && prWords.merged === 'merged'
    && prWords.closed === 'closed', 'and the five words it does say are unchanged')
  check(prWords.sevFailing === 'bad' && prWords.sevConflict === 'bad',
    'a failing or conflicted PR is red, like every other failure in the window')
  check(prWords.sevOpen === 'ok', 'a clean open PR is green')
  check(prWords.sevDraft === '' && prWords.sevRunning === '' && prWords.sevClosed === '',
    'a draft, a running check and a closed PR are grey — none of them is owed by you')
  check(prWords.sevMerged === 'merged', 'and merged has its own colour')

  /* --- a pane header holds one line at every width ---------------------------- */

  /* #37: both heads wrapped at the width their own splitter can be dragged to —
     `PRs · 3 · 2 failing · 7s ago` over three lines at 210px, `REVIEW QUEUE` over
     two at 230px. Measured as a height rather than by reading the text, because
     the fault is the line count and nothing else: the words are correct either
     way. One line is the head's padding (12 + 8) plus one line box, and anything
     taller is a second line.

     The floors are `COLS.rail.min` and `COLS.files.min` in `app.js`. A header is
     allowed to ellipsize here; it is not allowed to grow. */
  const headHeight = (prop, px, sel) => page.evaluate(async ([p, w, s]) => {
    const root = document.documentElement
    const had = root.style.getPropertyValue(p)
    root.style.setProperty(p, `${w}px`)
    // Two frames: the container query resolves after layout, and the first frame
    // still reports the height the old width had.
    await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)))
    const head = document.querySelector(s)
    const h = head ? Math.round(head.getBoundingClientRect().height) : -1
    root.style.setProperty(p, had)
    return h
  }, [prop, px, sel])

  /* **Against its own height at the default width, not against a constant.** A
     wrapped head here is 51px and an unwrapped one 48px — three pixels, because
     the caret's line box is taller than the 9px label and hides most of the
     second line. A literal threshold between those two numbers is one `--fs`
     change away from being wrong in either direction, and wrong in the direction
     that passes is a gate that has quietly stopped asking. The contract is what
     the comparison says: narrowing a pane may shorten its header's text and may
     not grow its header. */
  const headWide = await headHeight('--files', 360, '#rvhead')
  const headNarrow = await headHeight('--files', 230, '#rvhead')
  check(headWide > 0 && headNarrow === headWide,
    `the review head is no taller at its floor than at its default, got ${headNarrow}px against ${headWide}px`)

  /* **The PR head is the other half, and this sandbox has no forge to draw it
     with.** It is deliberately forgeless, for the assertion above that no PR pane
     is drawn, so `#prpane` is hidden here and a layout measurement on it
     would be a check that never runs. The two heads share every rule this is
     about, and the measurement above runs them in the live page; what is left to
     read out of the source is that the rules are still written, which is the
     regression that actually happens (a tidy-up deleting a `white-space`).
     Read from the served sheet rather than from disk, for the reason the
     `PTY_EXITED` check gives: the page under test is the one the daemon packed. */
  const css = await page.evaluate(() => fetch('/app.css').then((r) => r.text()))
  check(/\.prgroup-head \.eyebrow,\.rvhead \.eyebrow\{[^}]*white-space:nowrap/.test(css),
    'both pane labels are still told not to wrap')
  check(/\.prcount,\.rvcount\{[^}]*white-space:nowrap[^}]*text-overflow:ellipsis/.test(css),
    'and both counts shorten rather than wrap')
  check(/@container \(max-width:265px\)\{\s*\.prage\{display:none\}/.test(css),
    'and the poll age leaves below 265px rather than clipping')

  /* --- the search palette, and the archive is its Past tab --------------------- */

  /* The rail's field and archive button open one palette in the middle of the
     window. The transcript half is one `getOn` away and flow 33 holds it; this is
     the half only a page can show: it opens on the right tab, the rail under it
     never moves, a row already drawn never moves, Enter goes to a result and Esc
     gives the board back. */
  const palOpen = () => page.evaluate(() => !!document.querySelector('.cpal:not([hidden])'))
  const railRows = () => page.evaluate(() => [...document.querySelectorAll('#rail .sess')]
    .map((r) => `${/** @type {HTMLElement} */ (r).dataset.id}:${r.className}`).join('|'))
  const railBefore = await railRows()
  await page.click('#rail .ws-add .arctoggle')
  const past = await page.waitForFunction(() => {
    const box = document.querySelector('.cpal:not([hidden])')
    if (!box) return null
    return {
      tab: box.querySelector('.cpal-tab.on')?.textContent ?? '',
      rows: box.querySelectorAll('.cpal-row').length,
      query: /** @type {HTMLInputElement} */ (box.querySelector('.cpal-q'))?.value,
    }
  }, null, { timeout: 5000 }).then((h) => h.jsonValue()).catch(() => null)
  check(!!past && past.tab.startsWith('past') && past.rows >= 1 && past.query === '',
    `the archive button opens the palette on Past, browsing, got ${JSON.stringify(past)}`)
  check(await railRows() === railBefore, 'and the rail under it is exactly as it was')

  await page.fill('.cpal .cpal-q', 'zzzznothinglikethis')
  const nothing = await page.waitForFunction(
    () => document.querySelector('.cpal:not([hidden]) .cpal-empty')?.textContent === 'nobody said that' || null,
    null, { timeout: 8000 }).then(() => true, () => false)
  check(nothing, 'a query nothing matches says so')
  await page.keyboard.press('Escape')
  check(!(await palOpen()), 'Esc closes the palette')

  /* **A row you can see never moves.** Whatever the transcript answer brings in
     after the first rows are drawn is added at the end, never put between rows
     already on screen. */
  await page.keyboard.press(chord('Shift+KeyK'))
  check(await palOpen(), 'MOD Shift K opens the palette')
  await page.keyboard.press('Escape')
  await page.keyboard.press(chord('KeyK'))
  check(await palOpen(), 'MOD K opens the palette')
  // Its right edge resizes it, centred, so a 60px drag is 120px wider; a
  // double-click puts the default back.
  {
    const box = () => page.$eval('.cpal', (b) => b.getBoundingClientRect().width)
    const before = await box()
    const edge = await page.$eval('.cpal .cpal-edge[data-edge="e"]', (h) => {
      const r = h.getBoundingClientRect()
      return { x: r.left + r.width / 2, y: r.top + r.height / 2 }
    })
    await page.mouse.move(edge.x, edge.y)
    await page.mouse.down()
    await page.mouse.move(edge.x - 60, edge.y, { steps: 4 })
    await page.mouse.up()
    const after = await box()
    check(Math.abs(after - (before - 120)) <= 2, `dragging the palette's edge resizes it, got ${JSON.stringify({ before, after })}`)
    await page.dblclick('.cpal .cpal-edge[data-edge="e"]')
    check(Math.abs(await box() - before) <= 2, 'and a double-click puts the default back')
  }
  await page.fill('.cpal .cpal-q', 'e2e')
  await page.waitForFunction(() => document.querySelectorAll('.cpal .cpal-row').length > 0, null, { timeout: 5000 }).catch(() => {})
  await page.keyboard.press('ArrowDown')
  const names = () => page.$$eval('.cpal .cpal-row .cpal-nm', (ns) => ns.map((n) => n.textContent))
  const drawnFirst = await names()
  await page.waitForFunction(() => !document.querySelector('.cpal .cpal-bar.busy'), null, { timeout: 8000 }).catch(() => {})
  const later = await names()
  check(drawnFirst.length > 0 && JSON.stringify(later.slice(0, drawnFirst.length)) === JSON.stringify(drawnFirst),
    `rows already drawn keep their places while hits arrive, got ${JSON.stringify({ drawnFirst, later })}`)

  const liveName = await page.textContent(`#rail .sess[data-id="${session}"] .sess-name`)
  await page.fill('.cpal .cpal-q', liveName ?? '')
  const foundLive = await page.waitForFunction((name) => {
    const rows = [...document.querySelectorAll('.cpal .cpal-row .cpal-nm')].map((n) => n.textContent)
    return rows.includes(name) ? rows : null
  }, liveName, { timeout: 5000 }).then((h) => h.jsonValue()).catch(() => null)
  check(!!foundLive, `a live session is found by its name, got ${JSON.stringify(foundLive)}`)
  const idx = (foundLive ?? []).indexOf(liveName)
  for (let i = 0; i < idx; i++) await page.keyboard.press('ArrowDown')
  await page.keyboard.press('Enter')
  check(await page.evaluate(async () => (await import('/js/core.js')).selected) === session && !(await palOpen()),
    'Enter goes to the result and gives the board back')

  /* One field over the rail, not one per project: it opens the palette on the
     checkout you are in. With one project open the pill would name the only
     choice, so it is hidden. */
  check(await page.evaluate(() => document.querySelectorAll('.arcfield').length === 1 && !document.querySelector('#rail .arcfield')),
    'there is one search field, above the scroller')
  await page.click('#railsearch .arcfield')
  const fieldOpens = await poll(async () => {
    const box = document.querySelector('.cpal:not([hidden])')
    const pill = box?.querySelector('.cpal-scope')
    return !!box && pill instanceof HTMLElement && pill.hidden || null
  }, { timeout: 5000 }).then(() => true, () => false)
  check(fieldOpens, 'the field opens the palette, with no project pill for a single project')
  await page.keyboard.press('Escape')

  /* --- Backspace is not a way out of the board -------------------------------- */

  /* **The other half of #14, and the half that can be proven here.** A bare
     `Backspace` outside a text field is a navigation key: clicking a titlebar
     focuses something that is not editable, and one press took the window back to
     the splash it was launched on — no forward item, and a reload that reloads the
     splash. `boot_daemon` now replaces that entry rather than pushing the board on
     top of it, but that entry is WKWebView's and this browser has none, so the
     destination cannot be asserted anywhere but a Mac. The *trigger* can.

     `dispatchEvent` returns false when something called `preventDefault`, which is
     the whole question. Asked that way rather than with a second listener, because
     the app's own handler calls `stopPropagation` on a key it took — so a probe
     listening after it would never run, and the gate would pass by never firing. */
  const swallows = (sel) => page.evaluate((s) => {
    const el = document.querySelector(s)
    if (!el) return null
    return !el.dispatchEvent(
      new KeyboardEvent('keydown', { key: 'Backspace', bubbles: true, cancelable: true }))
  }, sel)

  check(await swallows('#rail') === true, 'Backspace outside a text field is refused')
  /* The two ways this cure could be worse than the disease, and both are one
     `closest` call away from each other. A terminal that cannot delete a character
     is the louder of them, which is why it is asserted on the real helper textarea
     xterm focuses rather than on a stand-in. */
  check(await swallows('#setlang') === false, 'Backspace still reaches a text field')
  check(await swallows('.xterm-helper-textarea') === false, 'Backspace still reaches the pty')

  /* --- a binding is its exact modifiers ---------------------------------------- */

  /* **#20: `Ctrl+Option+Cmd+←` is how macOS moves a window to the next display**,
     and the diff overlay's `Ctrl+←` claimed it because the branch tested `ctrlKey`
     alone — every chord that merely *contains* Ctrl matched. Asserted on the event
     rather than through the overlay, because the defect is the guard and not what
     the guard protects: an app that swallows a chord it does not implement is the
     whole of it. */
  /* **The overlay has to be open, or this gate asserts nothing.** The branch lives
     under `if (Diff.state.open)`, so on a board with no diff up both chords pass
     through untouched and a reverted fix still reads green — measured, that is
     exactly what happened to the first version of these two lines. Opening it
     through the module's own state rather than by clicking a file: the thing under
     test is the guard, and `stepChange` on an empty changeset is a no-op by its
     own first branch. */
  /* **After a restart, the rail says how many were cut off and offers Continue.**
     A restart cannot be staged here, so the page is handed a snapshot in which
     one live session came back cut off mid-turn, which is exactly what the
     daemon reports after one. The strip must appear for it, and ✕ must hide it. */
  const nudgeFor = (/** @type {{ interrupted: boolean, shell_lost: boolean }} */ owed, nth = 0) => page.evaluate(async ([owed, nth]) => {
    const core = await import('/js/core.js')
    const Rail = await import('/js/rail.js')
    const c = core.activeCheckout()
    const real = core.snapshotOf(c.path)
    const one = real?.sessions.filter((s) => s.alive)[nth]
    if (!real || !one) return 'no live session to mark'
    const marked = {
      ...real,
      sessions: real.sessions.map((s) => (s === one ? {
        ...s,
        state: { state: 'your_turn', reason: 'ready', since: { secs_since_epoch: 0, nanos_since_epoch: 0 } },
        has_transcript: true,
        ...owed,
      } : s)),
    }
    const bar = /** @type {HTMLElement} */ (document.getElementById('railnudge'))
    // Marked after the boot settled is a wake, not a restart: no card.
    core.receive(c, marked)
    Rail.render()
    const woke = !bar.hidden
    // Through a resume first, it is what a restart left.
    core.receive(c, { ...marked, resuming: true })
    Rail.render()
    core.receive(c, marked)
    Rail.render()
    const shown = !bar.hidden && (bar.textContent ?? '').includes('1 session stopped by the restart')
    const why = bar.querySelector('.railnudge-why')?.textContent
    const x = /** @type {HTMLElement} */ (bar.querySelector('.railnudge-x'))
    x.click()
    // It folds away: dead to a second press at once, gone when the fold ends.
    const dead = bar.inert
    for (let i = 0; i < 40 && !bar.hidden; i++) await new Promise((r) => setTimeout(r, 50))
    const closed = bar.hidden
    core.receive(c, real)
    Rail.render()
    return JSON.stringify({ woke, shown, why, dead, closed })
  }, /** @type {const} */ ([owed, nth]))
  const nudge = await nudgeFor({ interrupted: true, shell_lost: false })
  check(nudge === '{"woke":false,"shown":true,"why":"They were mid-turn.","dead":true,"closed":true}',
    `a session a restart cut off gets the Continue card, a woken one does not, and Dismiss hides it, got ${nudge}`)
  // Another session, since Dismiss holds for the one above.
  const lost = await nudgeFor({ interrupted: false, shell_lost: true }, 1)
  check(lost === '{"woke":false,"shown":true,"why":"They were waiting on background work.","dead":true,"closed":true}',
    `a finished turn whose background shell the restart killed gets the card too, got ${lost}`)

  /* **A snapshot that changes nothing the add row draws keeps its button.** It
     was rebuilt on every snapshot, and WebKit sends no click when the press and
     the release land on different nodes: `+ worktree` pressed while a snapshot
     landed did nothing. Chrome redirects that click, so asserting a click here
     would pass either way; the node surviving is what fails without the fix. */
  const keptAdd = await page.evaluate(async () => {
    const core = await import('/js/core.js')
    const Rail = await import('/js/rail.js')
    const c = core.activeCheckout()
    const real = core.snapshotOf(c.path)
    const before = [...document.querySelectorAll('#rail .addbtn')].find((b) => b.querySelector('.addlbl')?.textContent === 'Worktree')
    if (!real || !before) return 'no add row'
    core.receive(c, { ...real, sessions: real.sessions.map((s, i) => (i === 0 ? { ...s, title: `${s.title ?? ''} renamed` } : s)) })
    Rail.render()
    const after = [...document.querySelectorAll('#rail .addbtn')].find((b) => b.querySelector('.addlbl')?.textContent === 'Worktree')
    core.receive(c, real)
    Rail.render()
    return before === after && before.isConnected
  })
  check(keptAdd === true, `the + worktree button survives a snapshot it does not draw, got ${keptAdd}`)


  /* **A session the page is told to land on is selected at once when it is
     already known.** A move to main answers after its last snapshot, and the
     selection used to wait for the next one, which might never come. */
  const landedAt = await page.evaluate(async () => {
    const core = await import('/js/core.js')
    const was = core.selected
    const other = core.snap.sessions.find((s) => s.alive && s.id !== was)?.id
    if (!other) return 'no other session'
    core.setPendingSelect(other)
    const now = core.selected === other && core.pendingSelect === null
    core.setSelected(was)
    return now
  })
  check(landedAt === true, `a pending selection of a known session lands at once, got ${landedAt}`)
  const withDiffOpen = async (init) => page.evaluate(async (d) => {
    const Diff = await import('/js/diff.js')
    const was = Diff.state.open
    Diff.state.open = true
    const took = !document.body.dispatchEvent(
      new KeyboardEvent('keydown', { ...d, bubbles: true, cancelable: true }))
    Diff.state.open = was
    return took
  }, init)

  /* The pair is the point. Without the first line the second proves only that
     *some* key went unclaimed, which a closed overlay also satisfies. */
  /* The app modifier, so `--mac` presses ⌘. It pressed Ctrl in both runs, and
     the Mac run passed on a chord macOS keeps for switching Spaces. */
  check(await withDiffOpen({ key: 'ArrowLeft', ctrlKey: !asMac, metaKey: asMac }) === true,
    `${asMac ? 'Cmd' : 'Ctrl'}+Left still steps the changeset`)
  if (asMac) {
    check(await withDiffOpen({ key: 'ArrowLeft', ctrlKey: true }) === false,
      'Ctrl+Left is left to macOS, which switches Spaces with it')
  }
  check(await withDiffOpen({ key: 'ArrowLeft', ctrlKey: true, altKey: true, metaKey: true }) === false,
    'Ctrl+Option+Cmd+Left is left to the window manager')

  /* **The rail at its narrowest still fits.** The search placeholder wrapped onto
     two lines beside the chord, and on macOS the traffic lights left the top bar
     full at the default width. At the 210px minimum: one line of placeholder, no
     chord, and nothing in the top bar past its edge. */
  const narrow = await page.evaluate(async () => {
    const root = document.documentElement
    const was = root.style.getPropertyValue('--rail')
    root.style.setProperty('--rail', '210px')
    await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)))
    const q = document.querySelector('.arcq')
    const n = document.querySelector('.arcn')
    const top = document.querySelector('.top-l')
    const edge = top ? top.getBoundingClientRect().right : 0
    const out = {
      oneLine: !!q && q.getBoundingClientRect().height < 2 * parseFloat(getComputedStyle(q).lineHeight),
      chord: !!n && getComputedStyle(n).display !== 'none',
      past: top ? [...top.children].filter((c) => c.getBoundingClientRect().right > edge + 0.5).map((c) => c.className) : ['no top bar'],
      inset: top ? getComputedStyle(top).paddingLeft : null,
    }
    root.style.setProperty('--rail', was)
    return out
  })
  check(narrow.oneLine && !narrow.chord && narrow.past.length === 0,
    `at the 210px rail the search is one line with no chord and the top bar holds, got ${JSON.stringify(narrow)}`)
  if (asMac) check(narrow.inset === '75px', `and the traffic lights get 75px, got ${narrow.inset}`)

  /* --- the chord labels and the drawn icons are nodes, not markup ------------- */

  /* Both were `innerHTML` and are DOM calls now, which is what lets the SPA's
     no-HTML-sinks rule (`no-restricted-syntax`, `tools/eslint.config.mjs`) have no
     exceptions. Neither break is visible to `tsc` or to ESLint: a chord left
     reading `MOD Shift N`, a `kbd` eaten by the rewrite, and an icon that draws
     nothing all type-check and lint clean. The placeholder itself is already
     asserted above, on the rendered text. */
  const kbds = await page.$$eval('[data-mod] kbd', (ns) => ns.length)
  check(kbds > 0, `the chord rewrite kept the kbd children it runs over, got ${kbds}`)
  const drawn = await page.evaluate(async () => {
    const core = await import('/js/core.js')
    const c = core.caret()
    const svg = c.firstElementChild
    return svg?.namespaceURI === 'http://www.w3.org/2000/svg'
      && svg.tagName === 'svg' && svg.querySelectorAll('path').length === 1
  })
  check(drawn === true, 'a drawn icon is a real SVG node with its path')

  /* --- a box is for destructive, and for nothing else ------------------------- */

  /* The rule is in `core.js` at `confirmBox`: a question is for work that cannot be
     got back, and loudness is answered with a toast instead. It was eight boxes and
     is four, so the drift this holds runs both ways — a reversible action growing a
     box, and one of the four losing one. Asserted through the menu rather than by
     counting call sites, because what matters is what a press actually does. */
  /* The real ids, and no `.catch`. Three selectors were guessed at here — `#dialog`
     and `.dialog` exist nowhere in the page — and a miss became `null`, which
     passes `!== true`: the half of this gate that guards against a box coming back
     could not fail. `#dlg` and `#ctxmenu` are what `index.html` actually has. */
  const rowMenu = async (label) => {
    await page.click('#rail .sess[data-id]', { button: 'right' })
    await page.waitForSelector('#ctxmenu:not([hidden]) button', { timeout: 5000 })
    for (const item of await page.$$('#ctxmenu button')) {
      if ((await item.textContent())?.trim() === label) return item
    }
    return null
  }
  // The app's own answer, not a guess at its markup.
  const asking = () => page.evaluate(async () => (await import('/js/core.js')).dialogOpen())

  /* #31: what the session's directory has checked out, for pasting into a
     terminal. The *workspace's* branch rather than the session's own field, which
     is what the conversation was about and stops being re-stamped once the session
     is archived. The item is drawn disabled when there is none, so `isEnabled` is
     the half that says the value arrived: a row whose workspace never reached the
     page would still offer the item. */
  /* Both copies sit one level down, under a single `copy` row. The level has to
     open on a press — a mouse hovers it open, a keyboard or a tap presses — and
     what is in it has to be visible then, not only present in the markup. */
  const copy = await rowMenu('copy')
  check(!!copy, 'the row offers a copy level')
  check(await page.$eval('#rail .sess[data-id]', (r) => r.hasAttribute('data-menu-open')),
    'the row a menu is open on stays marked')
  await copy?.click()
  const copies = await page.$$eval('#ctxmenu .ctxmenu-sub:not([hidden]) .ctxmenu-item',
    (bs) => bs.map((b) => b.textContent?.trim()))
  check(JSON.stringify(copies) === '["name","branch"]', `the copy level holds name and branch (${JSON.stringify(copies)})`)
  const branch = await page.$('#ctxmenu .ctxmenu-sub:not([hidden]) .ctxmenu-item:nth-child(2)')
  check(await branch?.isVisible() === true, 'and it is on screen')
  check(await branch?.isEnabled() === true, 'and a worktree session has a branch to copy')
  /* **The row answers for itself**: the menu is closed at once, and what stays a
     moment is a copy of it that says so. No toast at the other end of the window. */
  const answeredCopy = await page.evaluate(async () => {
    /** @type {string[]} */
    const got = []
    const was = navigator.clipboard.writeText
    navigator.clipboard.writeText = async (x) => { got.push(x) }
    const toasts = () => document.querySelectorAll('#toaststack .toast').length
    const before = toasts()
    const item = /** @type {HTMLElement} */ (document.querySelector('#ctxmenu .ctxmenu-sub:not([hidden]) .ctxmenu-item:nth-child(2)'))
    // Measured once the level has finished growing out of its row.
    await Promise.allSettled(document.getAnimations().filter((a) => a instanceof CSSAnimation && a.animationName === 'menupop').map((a) => a.finished))
    const at = item.getBoundingClientRect()
    item.click()
    await new Promise((r) => setTimeout(r, 60))
    const now = document.querySelector('body > .ctxmenu.fading .copied')?.getBoundingClientRect()
    navigator.clipboard.writeText = was
    const said = {
      copied: got.length === 1 && got[0] !== '',
      closed: /** @type {HTMLElement} */ (document.getElementById('ctxmenu')).hidden,
      says: document.querySelector('body > .ctxmenu.fading .copied')?.textContent,
      toasts: toasts() - before,
      // Its level is `position:fixed`: moved is clipped, and nobody reads it.
      stays: !!now && Math.abs(now.left - at.left) < 1 && Math.abs(now.top - at.top) < 1,
    }
    await new Promise((r) => setTimeout(r, 700))
    return { ...said, left: document.querySelectorAll('body > .ctxmenu.fading').length }
  })
  check(JSON.stringify(answeredCopy) === '{"copied":true,"closed":true,"says":"Copied","toasts":0,"stays":true,"left":0}',
    `a copy says so in the menu and nowhere else, got ${JSON.stringify(answeredCopy)}`)
  check(!(await page.$eval('#rail .sess[data-id]', (r) => r.hasAttribute('data-menu-open'))),
    'and loses the mark when the menu closes')

  /* **One yes for every later rename (#82).** The box offers it, and the next rename
     goes without a question. On its own session: an answer puts the row to work, and
     the stand-in never stops. */
  {
    await page.keyboard.press('Escape')
    const { session: id } = await t.api('POST', '/api/worktree', { name: 'renamed' })
    await t.settled(id)
    const row = `#rail .sess[data-id="${id}"]`
    const rename = (name) => t.api('POST', `/api/session/${id}/spawned/${id}/name`, { name })
    await page.click(row)
    await rename('open')
    await page.waitForSelector('#oq .oqopt', { timeout: 5000 })
    const every = await page.$$eval('#oq .oqopt', (os) => os.findIndex((o) => o.textContent.includes('Allow every rename')) + 1)
    await page.focus('#termwrap .xterm-helper-textarea')
    await page.keyboard.type(`a${every}`)
    check(!await page.$eval('#oq .oqopt', (o) => o.disabled), 'a digit in the middle of typing answers nothing')
    await page.waitForTimeout(1100)
    // Folded and opened again it is the same box: it grows, and does not arrive twice.
    await page.click('#oq .oqfold')
    await page.click('#oq .oqfold')
    check(await page.$eval('#oq', (o) => getComputedStyle(o).animationName) === 'none', 'a question opened again does not play its arrival')
    await page.focus('#termwrap .xterm-helper-textarea')
    await page.keyboard.press(String(every))
    await page.waitForSelector('#oq', { state: 'hidden', timeout: 5000 }).catch(() => {})
    check(await page.waitForFunction(() => !document.getElementById('oqgone'), null, { timeout: 3000 }).then(() => true, () => false),
      'and what an answered one leaves behind goes too')
    check((await rename('merged')).name === 'merged', 'one yes in the box covers the next rename')
    await t.api('POST', `/api/session/${id}/delete`)
    await page.waitForSelector(row, { state: 'detached', timeout: 5000 })
    await page.click('#rail .sess[data-id]')
  }

  /* **A session's PRs, edited from the PRs tab.** "Link a PR" opens an input that
     takes a number the way a person writes one, the snapshot carries it, a row
     appears, the tab counts it, and the row's x takes it off again. The daemon
     keeps an unlink off past the next poll; its own test holds that. */
  {
    await page.keyboard.press('Escape')
    const rowId = await page.$eval('#rail .sess[data-id]', (r) => r.getAttribute('data-id'))
    await page.click(`#rail .sess[data-id="${rowId}"]`)
    const linkedPrs = () => page.evaluate(async (id) => {
      const core = await import('/js/core.js')
      return core.snap.sessions.find((x) => x.id === id)?.prs.map((p) => p.number) ?? null
    }, rowId)
    // The bars float over the header, so they go first (see `clearBars` below,
    // declared after this point).
    await page.evaluate(() => {
      for (const id of ['updatex', 'agentx', 'agenterrx', 'machinex']) {
        const b = document.getElementById(id)
        if (b && !(/** @type {HTMLElement | null} */ (b.closest('.updatebar'))?.hidden)) b.click()
      }
    })
    const prsTab = page.locator('#ctxtabs button', { hasText: 'PRs' })
    await prsTab.click()
    await page.waitForSelector('#prtabpane:not([hidden]) .pr-empty', { timeout: 5000 })
    await page.click('#prtabpane .pr-add')
    await page.waitForSelector('#prtabpane .pr-in', { timeout: 5000 })
    await page.keyboard.type('#5')
    await page.keyboard.press('Enter')
    const rowShown = await page.waitForFunction(
      () => [...document.querySelectorAll('#prtabpane .pr-row')].some((r) => r.textContent?.includes('#5')),
      null, { timeout: 5000 }).then(() => true, () => false)
    check(rowShown && JSON.stringify(await linkedPrs()) === '[5]',
      `the PRs tab links #5 and lists it, got ${JSON.stringify(await linkedPrs())}`)
    // Waited for: the row and the tab are two paints, and one read between them failed CI.
    const counted = await until('the PRs tab to count it', async () =>
      (await prsTab.textContent())?.trim() === 'PRs1', { timeout: 5000 }).then(() => true, () => false)
    check(counted, `and the tab counts it, got ${await prsTab.textContent()}`)
    const prRow = page.locator('#prtabpane .pr-row', { hasText: '#5' })
    await prRow.hover()
    await prRow.locator('.pr-x').click()
    const gone = await page.waitForFunction(
      () => ![...document.querySelectorAll('#prtabpane .pr-row')].some((r) => r.textContent?.includes('#5')),
      null, { timeout: 5000 }).then(() => true, () => false)
    check(gone && JSON.stringify(await linkedPrs()) === '[]',
      `and the row's x unlinks it, got ${JSON.stringify(await linkedPrs())}`)
    await page.keyboard.press('Escape')
    check(await page.$eval('#prtabpane', (p) => p.hidden) && await page.evaluate(() => !!document.activeElement?.closest('#termwrap .xterm')), 'and Esc goes back to the agent, with the keys')
    check(!(await rowMenu('pull requests')), 'and the rail menu no longer carries it')
    await page.keyboard.press('Escape')
  }

  /* A rename that changes nothing still has to put the row back. It changes no
     signature, so the rail skipped the redraw and the input stayed, deaf to Enter
     and Escape. Both ways out, since Escape and an unchanged Enter take the same
     path through `finish`. */
  for (const key of ['Escape', 'Enter']) {
    await (await rowMenu('rename'))?.click()
    await page.waitForSelector('#rail .sess-rename', { timeout: 5000 })
    // A drag across the name selects text in WebKit only when the row is not draggable.
    if (key === 'Escape') {
      check(await page.$eval('#rail .sess-rename', (i) => !i.closest('[draggable="true"]')),
        'a row being renamed does not drag, so the name can be selected')
    }
    await page.keyboard.press(key)
    const gone = await page.waitForFunction(() => !document.querySelector('#rail .sess-rename'),
      null, { timeout: 3000 }).then(() => true, () => false)
    check(gone, `${key} on an unchanged rename puts the row back`)
  }
  check(await page.$eval('#rail .sess[data-id]', (r) => r.draggable), 'and the row drags again after')

  /* --- a press outside the menu puts it away (#39) ---------------------------- */

  /* **A bare `pointerdown`, which is the whole of what this asserts.** The menu
     used to be dismissed on `mousedown` alone, and a session row picks on
     `pointerdown` and rebuilds the rail inside that handler — so WebKit, the
     engine the app ships, dispatched the compatibility `mousedown` to a node that
     was already detached and the document never saw it. The menu stayed up over
     the pane. Chrome re-targets and fires, so a real click here passes either way
     and would hold nothing; dispatching the press the page must actually listen
     for is what gives this line power. */
  await rowMenu('rename')
  await page.dispatchEvent('#rail', 'pointerdown')
  const shut = await page.$eval('#ctxmenu', (n) => n.hidden)
  check(shut === true, 'a press outside the menu closes it')

  const move = await rowMenu('move to main')
  check(!!move, 'the row offers a move')
  await move?.click()
  /* A condition, not a clock: the move is done when the rail says the session is in
     main. A fixed sleep here is the trap `docs/traps/e2e.md` names — it guesses at a
     branch swap plus a pty respawn on a loaded runner, and a gate that fails for
     timing teaches everybody `--no-verify`. */
  await page.waitForFunction(
    () => !!document.querySelector('#rail .sess[data-id] .sess-main'),
    null, { timeout: 30_000 },
  )
  check((await asking()) !== true, 'moving a branch to main asks nothing — it is reversible')

  /* **Main's session groups with a worktree's (#76).** They were two runs and a drop
     across them was refused, so the session that started a worktree could not hold
     it. Dropped onto main's row, then ended by a drag back out. */
  const mixed = await page.evaluate(async () => {
    const all = [...document.querySelectorAll('#rail .sess[data-id]')]
    const onto = all.find((r) => r.querySelector('.sess-main'))
    const from = all.find((r) => !r.querySelector('.sess-main'))
    if (!onto || !from) return null
    const b = onto.getBoundingClientRect()
    const fire = (/** @type {Element} */ node, /** @type {string} */ type) => node.dispatchEvent(new DragEvent(type, {
      bubbles: true, cancelable: true, clientY: b.top + b.height / 2, dataTransfer: new DataTransfer(),
    }))
    fire(from, 'dragstart')
    fire(onto, 'dragover')
    await new Promise((r) => setTimeout(r, 700))
    fire(onto, 'dragover')
    fire(onto, 'drop')
    fire(from, 'dragend')
    return [onto.getAttribute('data-id'), from.getAttribute('data-id')]
  })
  const together = !!mixed && await page.waitForFunction((want) => {
    const members = [...document.querySelectorAll('#rail .sess.member')]
    return members.map((r) => r.getAttribute('data-id')).join('|') === want && !!members[0].querySelector('.sess-main')
  }, mixed.join('|'), { timeout: 5000 }).then(() => true, () => false)
  check(together, `a worktree session held on main's groups with it, got ${JSON.stringify(mixed)}`)
  await page.evaluate((id) => {
    const from = document.querySelector(`#rail .sess.member[data-id="${id}"]`)
    const head = document.querySelector('#rail .ghead')
    if (!from || !head) return
    const y = head.getBoundingClientRect().top + 2
    for (const [node, type] of [[from, 'dragstart'], [head, 'dragover'], [head, 'drop'], [from, 'dragend']]) {
      node.dispatchEvent(new DragEvent(type, { bubbles: true, cancelable: true, clientY: y, dataTransfer: new DataTransfer() }))
    }
  }, mixed?.[1])
  await page.waitForFunction(() => !document.querySelector('#rail .ghead'), null, { timeout: 5000 })

  /* **Reviews group themselves.** Two sessions in `review-<n>` trees, which is where
     the Review button and an automation both put one, end up in one group; a third
     joins on top; and one dragged out stays out over a reload. */
  const beforeReviews = await page.evaluate(() => [localStorage.getItem('orch.sessionOrder'), localStorage.getItem('orch.looseReviews')])
  const reviewIds = []
  const startReview = async (/** @type {number} */ n) => {
    const { session: id } = await t.api('POST', '/api/worktree', { name: `review-${n}` })
    await t.settled(id)
    reviewIds.push(id)
    return id
  }
  const membersAre = (/** @type {string[]} */ ids) => page.waitForFunction((want) =>
    [...document.querySelectorAll('#rail .sess.member')].map((r) => r.getAttribute('data-id')).join('|') === want,
  ids.join('|'), { timeout: 5000 }).then(() => true, () => false)
  const r1 = await startReview(901)
  await page.waitForSelector(`#rail .sess[data-id="${r1}"]`, { timeout: 5000 })
  check(await page.$('#rail .ghead') === null, 'one review is a row, not a group')
  const selectedBefore = await page.evaluate(async () => (await import('/js/core.js')).selected)
  const r2 = await startReview(902)
  check(await membersAre([r2, r1]), 'two reviews are one group, newest first')
  check(await page.$eval('#rail .ghead .sess-name', (n) => n.textContent) === 'Reviews', 'and it is called Reviews')
  check(await page.evaluate(() => {
    const rows = [...document.querySelectorAll('#rail .ghead, #rail .sess[data-id]:not(.member)')]
    return rows.length > 1 && rows[rows.length - 1]?.classList.contains('ghead')
  }), 'and it goes under the other sessions')
  const r3 = await startReview(903)
  check(await membersAre([r3, r2, r1]), 'a third review joins on top')
  check(await page.evaluate(async () => (await import('/js/core.js')).selected) === selectedBefore,
    'and grouping them leaves the selection alone')
  await page.evaluate((id) => {
    const from = document.querySelector(`#rail .sess.member[data-id="${id}"]`)
    const head = document.querySelector('#rail .ghead')
    if (!from || !head) return
    const y = head.getBoundingClientRect().top + 2
    for (const [node, type] of [[from, 'dragstart'], [head, 'dragover'], [head, 'drop'], [from, 'dragend']]) {
      node.dispatchEvent(new DragEvent(type, { bubbles: true, cancelable: true, clientY: y, dataTransfer: new DataTransfer() }))
    }
  }, r3)
  check(await membersAre([r2, r1]), 'a review dragged out leaves the group')
  await page.reload({ waitUntil: 'domcontentloaded' })
  await page.waitForFunction(() => document.body.classList.contains('ready'), null, { timeout: 15_000 })
  await page.waitForSelector(`#rail .sess[data-id="${r3}"]`, { timeout: 5000 })
  check(await membersAre([r2, r1]), 'and is not put back, also after a reload')
  for (const id of reviewIds) await t.api('POST', `/api/session/${id}/delete`)
  await page.waitForFunction((ids) => ids.every((id) => !document.querySelector(`#rail .sess[data-id="${id}"]`)),
    reviewIds, { timeout: 10_000 })
  await page.evaluate(([order, loose]) => {
    for (const [key, was] of [['orch.sessionOrder', order], ['orch.looseReviews', loose]]) {
      if (was === null) localStorage.removeItem(key)
      else localStorage.setItem(key, was)
    }
  }, beforeReviews)
  await page.reload({ waitUntil: 'domcontentloaded' })
  await page.waitForFunction(() => document.body.classList.contains('ready'), null, { timeout: 15_000 })
  await page.waitForSelector('#rail .sess[data-id]', { timeout: 10_000 })

  const del = await rowMenu('delete')
  check(!!del, 'the row offers a delete')
  await del?.click()
  await page.waitForSelector('#dlg:not([hidden])', { timeout: 5000 })
  check((await asking()) === true, 'deleting a session still asks — the transcript does not come back')
  const said = await page.$eval('#dlg', (d) => d.textContent || '')
  check(/for good/.test(said), 'and the box says what goes for good')
  await page.keyboard.press('Escape')

  /* --- Shift-Shift opens the file search, and typing capitals does not --------- */

  /* **The refusal is the assertion with power here.** "Two Shift keydowns inside
     the window" also describes somebody typing `Shift A Shift B`, so a detector
     that only measured the interval would open the overlay mid-sentence. The guard
     is that any other key pressed while Shift is held disqualifies that tap, and
     this pair is what holds it: the gesture works, and the prose does not trigger
     it.

     Nothing here waits between the taps, deliberately: the window is `TAP` in
     `app.js` and this test is about the guard, not the number. A test that slept
     200ms would start failing the day somebody tightened it for a good reason.

     Driven with real `down`/`up` rather than synthetic events, because the guard
     turns on the keyup arriving between the two presses — a `dispatchEvent` of
     keydown alone would pass while the feature was broken. */
  await page.keyboard.press('Escape')
  const findUp = () => page.$eval('#fnoverlay', (o) => o.classList.contains('on')).catch(() => null)
  const tapShift = async () => { await page.keyboard.down('Shift'); await page.keyboard.up('Shift') }
  /* **The opening half may try again; the refusals may not.** The gesture is two
     taps inside 170ms and each under 300ms, and on a loaded runner Playwright's
     separate down/up calls can land further apart than that: CI failed "Shift
     Shift opens the finder over the pane" once, where the same commit passed on a
     rerun. A person whose double tap was slow just taps again, and so does this.
     The refusals stay at one attempt each, because a slow runner only ever makes
     a refusal easier to pass. */
  const doubleShift = async () => {
    for (let attempt = 0; attempt < 3; attempt++) {
      await tapShift()
      await tapShift()
      await page.waitForTimeout(150)
      if (await findUp() === true) return true
      await page.waitForTimeout(400)
    }
    return false
  }

  await page.click('#rail')
  check(await doubleShift(), 'Shift Shift opens the file search')

  await page.keyboard.press('Escape')
  await page.waitForTimeout(100)
  check(await findUp() === false, 'and Escape closes it')

  // A capital, then another: two Shift taps with a letter inside each, which is
  // the shape the guard exists to refuse.
  await page.keyboard.down('Shift')
  await page.keyboard.press('KeyA')
  await page.keyboard.up('Shift')
  await page.keyboard.down('Shift')
  await page.keyboard.press('KeyB')
  await page.keyboard.up('Shift')
  await page.waitForTimeout(150)
  check(await findUp() === false, 'typing two capitals does not open it')

  /* **And the three it still opened on.** A clean tap followed by a capital: the
     second Shift is a modifier, and it used to fire on its press before the
     letter came. Shift with the wheel, twice: the mouse pressed no key, so both
     taps read clean. And a Shift held, then a tap: a hold is not a tap. */
  await tapShift()
  await page.keyboard.down('Shift')
  await page.keyboard.press('KeyB')
  await page.keyboard.up('Shift')
  await page.waitForTimeout(150)
  check(await findUp() === false, 'a tap and then a capital does not open it')

  await page.mouse.move(400, 300)
  for (let i = 0; i < 2; i++) {
    await page.keyboard.down('Shift')
    await page.mouse.wheel(0, 120)
    await page.keyboard.up('Shift')
  }
  await page.waitForTimeout(150)
  check(await findUp() === false, 'Shift and the wheel, twice, does not open it')

  await page.keyboard.down('Shift')
  await page.waitForTimeout(400)
  await page.keyboard.up('Shift')
  await tapShift()
  await page.waitForTimeout(150)
  check(await findUp() === false, 'a held Shift and then a tap does not open it')

  /* --- one submenu open at a time ----------------------------------------------- */

  /* Leaving a row closes its level after a grace, so the pointer can cut a corner
     on its way in; moving down to the next row with a level opened that one while
     the first was still up, and two sat side by side. Driven with a real pointer,
     because the grace is a timer and the fault was the gap between two moves. */
  await page.evaluate(async () => {
    const { openMenu } = await import('/js/core.js')
    const noop = () => {}
    openMenu(/** @type {any} */ ({ preventDefault: noop, clientX: 300, clientY: 200,
      currentTarget: document.body, target: document.body }), [
      ['first/', null, [['a.txt', null, noop], ['b.txt', null, noop]]],
      ['second/', null, [['c.txt', null, noop]]],
      ['plain.txt', null, noop],
    ])
  })
  const parents = page.locator('#ctxmenu > .ctxmenu-group > .ctxmenu-parent')
  await parents.nth(0).hover()
  await page.waitForTimeout(50)
  await parents.nth(1).hover()
  await page.waitForTimeout(50)
  const open = await page.$$eval('#ctxmenu .ctxmenu-sub', (subs) => subs.filter((s) => !s.hidden).length)
  check(open === 1, `moving down the menu leaves one level open, got ${open}`)
  await page.keyboard.press('Escape')

  /* --- and a dialog hands the keyboard back when it closes -------------------- */

  /* **The keystrokes after `Escape` went nowhere** (#27): the finder took focus
     from the pane, hiding it left focus on `document.body`, and typing then did
     nothing until the pane was clicked. `borrowFocus`/`returnFocus` in `core.js`
     is the fix, and this is the report's own steps.

     Focused through the textarea rather than by clicking the pane, for the reason
     the drawer's own `focusTerm` gives below: a click in the rows is how a path is
     opened now. */
  const focusedNow = () => page.evaluate(() => {
    const a = document.activeElement
    return a ? (a.className || a.id || a.tagName) : null
  })
  await page.$eval('#termwrap .termhost:not([hidden]) .xterm-helper-textarea',
    (t) => /** @type {HTMLTextAreaElement} */ (t).focus())
  const hadIt = await focusedNow()
  check(/xterm-helper-textarea/.test(hadIt ?? ''), `the pane has the keyboard, got ${hadIt}`)

  check(await doubleShift(), 'Shift Shift opens the finder over the pane')
  await page.keyboard.press('Escape')
  await page.waitForTimeout(150)
  const gotBack = await focusedNow()
  check(gotBack === hadIt, `and closing it hands the keyboard back, got ${gotBack}`)

  /* --- a pane with nothing on it says so in the middle ------------------------ */

  /* **Where you look when a pane is blank is the middle of it**, not the top
     right corner — which is where this sat, reading as a decoration rather than
     as the answer. The stand-in agent prints nothing, so a pane of its own is
     exactly the case: attached, empty, and waiting.

     **A fresh session's pane, not the one the steps above used.** A pty echoes
     what is typed into it, and the finder above closes on an `Escape` that can
     land in the terminal instead — then the pane has text, the badge rightly goes
     away, and this failed one run in a few on a pane that was not empty. */
  const { session: blank } = await t.api('POST', '/api/worktree', { name: 'blank-pane' })
  await t.settled(blank)
  await page.waitForSelector(`#rail .sess[data-id="${blank}"]`, { timeout: 5000 })
  await page.$eval(`#rail .sess[data-id="${blank}"]`, (b) => /** @type {HTMLElement} */ (b).click())
  await page.waitForFunction(() => {
    const b = document.querySelector('#termwrap .termhost:not([hidden]) .term-badge')
    return !!b && !/** @type {HTMLElement} */ (b).hidden
  }, null, { timeout: 5000 }).catch(() => {})
  const badge = await page.$eval('#termwrap .termhost:not([hidden]) .term-badge', (b) => ({
    shown: !b.hidden,
    mid: b.classList.contains('mid'),
    says: b.textContent,
  })).catch(() => null)
  /* The contract rather than one state of it: whatever the pane is saying, the
     pill is centred unless there is text underneath it to cover. Two states have
     that text — `reconnecting…`, and `exited` since #32, which is what a pane says
     once its pty is gone for good. Asserted this way because which state a pane is
     in here depends on what the socket did a moment ago, and the rule does not.

     **That second state is also the proof the fix landed.** This line read
     `reconnecting…` before #32, forever, on a pane whose agent had finished. */
  check(
    !!badge && badge.shown && badge.mid === !/reconnecting|exited/.test(badge.says ?? ''),
    `an empty pane says so in the middle, got ${JSON.stringify(badge)}`,
  )

  /* And the rule itself, applied by hand: which state a pane is in here depends on
     what its socket did a moment ago, so the assertion above can only ever prove
     one branch. This proves the other — that `mid` puts the pill in the middle of
     the pane rather than merely naming the intention. */
  check(
    await page.$eval('#termwrap .termhost:not([hidden])', (host) => {
      const b = host.querySelector('.term-badge')
      if (!b) return false
      const had = b.classList.contains('mid')
      b.classList.add('mid')
      const pill = b.getBoundingClientRect()
      const pane = host.getBoundingClientRect()
      const off = Math.abs((pill.left + pill.width / 2) - (pane.left + pane.width / 2))
      if (!had) b.classList.remove('mid')
      return off < 3
    }),
    'and the centred rule really centres it',
  )
  // Back to the session every step below works in.
  await page.$eval(`#rail .sess[data-id="${session}"]`, (b) => /** @type {HTMLElement} */ (b).click())
  await page.waitForTimeout(300)

  /* --- a file dropped on the window stays in the app ---------------------------- */

  /* **A drop never navigates, and one on the terminal reaches the session.** The
     webview's default for a dropped file is to open it in place of the app. The
     synthetic drop carries bytes and no path, which is what a Mac webview hands
     over, so the page has to save it to the session's scratchpad first: the file
     appearing there is the proof the whole chain ran. */
  const dropped = await page.evaluate(async () => {
    const core = await import('/js/core.js')
    const s = core.currentSession()
    if (!s) return { error: 'no session selected' }
    const drop = (/** @type {Element} */ at) => {
      const dt = new DataTransfer()
      dt.items.add(new File(['a picture, honestly'], 'dropped shot.png', { type: 'image/png' }))
      return !at.dispatchEvent(new DragEvent('drop', { bubbles: true, cancelable: true, dataTransfer: dt }))
    }
    const railTaken = drop(/** @type {Element} */ (document.getElementById('rail')))
    const termTaken = drop(/** @type {Element} */ (document.getElementById('termwrap')))
    return { railTaken, termTaken, id: s.id, cwd: s.cwd }
  })
  check(dropped.railTaken === true && dropped.termTaken === true,
    `a dropped file is the page's wherever it lands, got ${JSON.stringify(dropped)}`)
  if (dropped.id) {
    const slug = dropped.cwd.replace(/[/.]/g, '-')
    const landed = path.join('/tmp', `claude-${process.getuid?.() ?? 0}`, slug, dropped.id, 'scratchpad', 'dropped shot.png')
    await until('the dropped file to land in the scratchpad', async () => fs.existsSync(landed))
    check(fs.readFileSync(landed, 'utf8') === 'a picture, honestly', 'and one on the terminal is saved where the agent can read it')
    fs.rmSync(landed)
  }

  /* --- the search answers, and the viewer shows the file it found ------------- */

  /* **The overlay is the viewer, so this is one assertion about both.** Opening it
     proves the chord; only typing into it proves the route, the index and the file
     underneath are wired to each other. The word is written into the worktree
     first and never committed, which also asks the question the daemon's own
     walk answers: an untracked file an agent wrote a moment ago has to be
     findable, because that is the normal state of everything here. */
  const tree = (await t.session(session)).cwd
  fs.writeFileSync(
    path.join(tree, 'haystack.txt'),
    'first line\nsecond line\nthe frobnicate word is here\nfourth line\n',
  )
  await page.keyboard.press(chord('Shift+KeyF'))
  await page.waitForSelector('#fnoverlay.on', { timeout: 5000 })
  await page.fill('#fnq', 'frobnicate')
  await page.waitForFunction(
    () => !!document.querySelector('#fnhits .fnhit'), null, { timeout: 5000 })

  /* **The row says what was found, and where.** The line is the left half because
     it is the answer; the path is the right half because a column of paths lines
     up and a column of snippets does not. Asserted as two elements rather than as
     the row's text, or a layout swap would read as a pass. */
  const snip = await page.$eval('#fnhits .fnhit .fnsnip', (r) => r.textContent)
  check(snip === 'the frobnicate word is here', `the index draws the line, got ${snip}`)
  check(
    await page.$eval('#fnhits .fnhit .fnsnip .tok-find', (m) => m.textContent)
      .catch(() => null) === 'frobnicate',
    'with the match marked in it, the same colour the viewer uses',
  )
  const at = await page.$eval('#fnhits .fnhit .fnat', (r) => r.textContent)
  check(at === 'haystack.txt:3', `and the path on the right, got ${at}`)
  check(
    await page.$eval('#fnhits .fnhit', (r) => {
      const s = r.querySelector('.fnsnip')?.getBoundingClientRect()
      const a = r.querySelector('.fnat')?.getBoundingClientRect()
      return !!s && !!a && s.left < a.left
    }),
    'and the path is to the right of the line, not merely after it in the markup',
  )

  /* **A long line must not push the path off the edge**, which is what the first
     cut of this row did: the line and the path were both shrinkable, so flex took
     the slack out of both, squeezing the path's *box* while the text inside it
     kept its size and spilled past the pane. It read as a column of clipped
     paths, and it needed a real monorepo to see — every path in this sandbox is
     short. So the sandbox grows one file that is long in both ways. */
  /* The match leads the line, because the snippet is a window around it: put the
     word at the end and the window is 50 characters long and proves nothing. */
  const wide = `frobnicate ${'padding words to make this line far too wide for any pane '.repeat(8)}\n`
  const deep = path.join(tree, 'a/deep/nested/directory/that/keeps/going')
  fs.mkdirSync(deep, { recursive: true })
  fs.writeFileSync(path.join(deep, 'AFileWithARatherLongNameIndeed.txt'), wide)
  /* **And one at the root, which is the case that actually spilled.** A deep path
     has a directory to give way, so it absorbs the squeeze and looks fine; a file
     with no directory at all leaves a name and a line number that cannot shrink,
     and those are what ran off the edge. Both are here because each misses the
     other's fault. */
  fs.writeFileSync(path.join(tree, 'AFileWithAnEquallyLongNameAtTheRoot.txt'), wide)
  await page.fill('#fnq', 'frobnicate')
  await page.waitForFunction(
    () => document.querySelectorAll('#fnhits .fnhit').length === 3, null, { timeout: 5000 })
  const spill = await page.$eval('#fnhits', (box) => {
    const right = box.getBoundingClientRect().right
    const past = [...box.querySelectorAll('.fnline, .fnbase')]
      .filter((e) => e.getBoundingClientRect().right > right + 0.5)
    return { sideways: box.scrollWidth > box.clientWidth, past: past.length }
  })
  check(
    !spill.sideways && spill.past === 0,
    `nothing spills past the index, got ${JSON.stringify(spill)}`,
  )
  // And the half that says the shrink went where it was meant to: the directory
  // is what gives way, never the name or the line number.
  const kept = await page.$$eval('#fnhits .fnhit', (rows) => rows.map((r) => {
    const cut = (sel) => {
      const e = r.querySelector(sel)
      return !!e && e.scrollWidth > e.getBoundingClientRect().width + 0.5
    }
    return { dir: cut('.fndir'), base: cut('.fnbase'), line: cut('.fnline') }
  }))
  check(
    kept.some((r) => r.dir) && kept.every((r) => !r.base && !r.line),
    `the directory truncates and the name does not, got ${JSON.stringify(kept)}`,
  )
  // Taken away again: everything below this is written about a search with one
  // answer in it, and a second hit moves the cursor off the file they assert on.
  fs.rmSync(path.join(tree, 'a'), { recursive: true, force: true })
  fs.rmSync(path.join(tree, 'AFileWithAnEquallyLongNameAtTheRoot.txt'), { force: true })
  await page.fill('#fnq', 'frobnicate')
  await page.waitForFunction(
    () => document.querySelectorAll('#fnhits .fnhit').length === 1, null, { timeout: 5000 })

  /* --- and the three toggles reach the daemon --------------------------------- */

  /* **All three were dead, and two of them were worse than dead.** The flags
     ride in a `#[serde(flatten)]`'d struct, where a query string's values arrive
     as strings — so `?regex=true` was refused as "invalid type: string" and
     pressing `.*` or `W` turned every search into that sentence in the footer.
     `Aa` sent nothing at all. Asserted from the button rather than the route,
     because the route's own flow cannot see a control that forgets to send. */
  fs.writeFileSync(path.join(tree, 'casing.txt'), 'Frobnicate with a capital\n')
  await page.fill('#fnq', 'frobnicate')
  const bothCases = await page.waitForFunction(
    () => document.querySelectorAll('#fnhits .fnhit').length === 2, null, { timeout: 5000 })
    .then(() => true).catch(() => false)
  check(bothCases, 'case is ignored, so the capitalised word is found too')
  await page.$eval('#fncase', (b) => b.click())
  const onlyLower = await page.waitForFunction(
    () => document.querySelectorAll('#fnhits .fnhit').length === 1, null, { timeout: 5000 })
    .then(() => true).catch(() => false)
  check(onlyLower, 'and Aa asks for the case written')
  check(
    await page.$eval('#fnhits .fnhit .fnat', (r) => r.textContent) === 'haystack.txt:3',
    'leaving the one that is written the way you typed it',
  )
  await page.$eval('#fncase', (b) => b.click())

  await page.fill('#fnq', 'frobni.ate')
  const asLiteral = await page.waitForFunction(
    () => document.querySelectorAll('#fnhits .fnhit').length === 0, null, { timeout: 5000 })
    .then(() => true).catch(() => false)
  check(asLiteral, 'a query with a dot in it is a literal')
  await page.$eval('#fnre', (b) => b.click())
  const asPattern = await page.waitForFunction(
    () => document.querySelectorAll('#fnhits .fnhit').length === 2, null, { timeout: 5000 })
    .then(() => true).catch(() => false)
  check(asPattern, 'and the regex toggle makes it a pattern, rather than an error')

  /* **Three ways the foot used to say nothing, and all three looked the same.**
     It was one ternary — a count, or the empty string — so a query that found
     nothing was indistinguishable from one still running, and an *error* was
     too: the catch wrote `reason(e)` into this element and then rendered, which
     cleared it on the next line. A bad regex showed a blank bar. */
  await page.fill('#fnq', 'nothing-in-this-tree-at-all')
  const saysNone = await page.waitForFunction(
    () => document.getElementById('fnfoot')?.textContent === 'no matches',
    null, { timeout: 5000 }).then(() => true).catch(() => false)
  check(saysNone, 'a search that finds nothing says so')

  await page.fill('#fnq', 'frobni[')
  const saysWhy = await page.waitForFunction(
    () => (document.getElementById('fnfoot')?.textContent ?? '').includes('not a pattern'),
    null, { timeout: 5000 }).then(() => true).catch(() => false)
  check(saysWhy, 'and a pattern the daemon refuses says why, rather than nothing')
  await page.$eval('#fnre', (b) => b.click())

  /* **The path filter is a contents control, and it used to be worse than dead
     in the other mode**: visible and typable in `find files`, read by nobody —
     and still in the box when you switched to `find contents`, which does read
     it, so the next search came back narrowed by a filter you had watched do
     nothing. */
  check(await page.$eval('#fnglob', (e) => !e.hidden),
    'the path filter is offered while searching contents')
  await page.$eval('#fnmode', (b) => b.click())
  await page.waitForTimeout(200)
  check(await page.$eval('#fnglob', (e) => e.hidden),
    'and is put away with the toggles when searching names')
  await page.$eval('#fnmode', (b) => b.click())
  await page.waitForTimeout(200)

  // Back to one hit, which is what everything below is written about.
  fs.rmSync(path.join(tree, 'casing.txt'))
  await page.fill('#fnq', 'frobnicate')
  await page.waitForFunction(
    () => document.querySelectorAll('#fnhits .fnhit').length === 1, null, { timeout: 5000 })

  /* --- and the split between the two panes is draggable ----------------------- */

  /* A search that answers with forty rows and one that answers with two want
     different splits, so the index takes a third by default and moves from there.
     The reset is asserted beside the drag because it is the way back from a bad
     one, and because it is what leaves this page as the assertions below expect. */
  const indexHeight = () => page.$eval('#fnhits', (e) => e.getBoundingClientRect().height)
  const wasTall = await indexHeight()
  const grip = await page.$eval('#fnsplit', (e) => {
    const b = e.getBoundingClientRect()
    return { x: b.x + b.width / 2, y: b.y + b.height / 2 }
  })
  await page.mouse.move(grip.x, grip.y)
  await page.mouse.down()
  await page.mouse.move(grip.x, grip.y + 90)
  await page.mouse.up()
  const dragged = await indexHeight()
  check(
    dragged > wasTall + 60,
    `dragging the split makes the index taller, ${Math.round(wasTall)} to ${Math.round(dragged)}`,
  )
  await page.dblclick('#fnsplit')
  const reset = await indexHeight()
  check(
    Math.abs(reset - wasTall) < 2,
    `and a double-click puts it back, got ${Math.round(reset)} against ${Math.round(wasTall)}`,
  )

  /* --- the mode is a switch, not a caption ----------------------------------- */

  /* Both chords exist, and neither is on screen: `Shift Shift` and a three-key
     chord are not things a person finds by looking. The label names the question
     being asked now, and clicking it asks the other one. */
  check(
    await page.$eval('#fnmode', (m) => m.dataset.mode) === 'text',
    'the mode label names the search, not its object',
  )
  // Clicked through the element, like every other button in this overlay: the
  // update pill floats over the middle of any overlay header.
  await page.$eval('#fnmode', (b) => b.click())
  await page.waitForFunction(
    () => document.getElementById('fnmode')?.dataset.mode === 'names',
    null, { timeout: 5000 })
  /* **Nothing typed is the tree, and a picked file shows beside it.** The name
     search with an empty box used to list the first 200 paths A to Z, which is a
     list nobody reads. */
  await page.fill('#fnq', '')
  const browsed = await page.waitForSelector('#fnhits .trow', { timeout: 5000 }).then(() => true, () => false)
  check(browsed, 'a name search with nothing typed shows the workspace as a tree')
  await page.locator('#fnhits .trow:not(.dir)', { hasText: /^README\.md$/ }).first().click()
  const besideTree = await page.waitForFunction(() => document.getElementById('fnpath')?.textContent === 'README.md',
    null, { timeout: 5000 }).then(() => true, () => false)
  check(besideTree, 'a file picked in the tree shows in the viewer beside it')
  check(await page.$eval('#fnoverlay', (o) => {
    const t = document.getElementById('fnhits')?.getBoundingClientRect()
    const v = document.getElementById('fnsrc')?.getBoundingClientRect()
    return !!t && !!v && t.right <= v.left + 1 && o.dataset.mode === 'names'
  }), 'and the file is to the right of the tree, not under it')
  /* The column is the person's to size: its right edge drags, like every split. */
  const sideBefore = await page.$eval('#fnhits', (h) => h.getBoundingClientRect().width)
  const edge = await page.$eval('#fnsidesplit', (h) => { const r = h.getBoundingClientRect(); return { x: r.left + r.width / 2, y: r.top + 40 } })
  await page.mouse.move(edge.x, edge.y)
  await page.mouse.down()
  await page.mouse.move(edge.x + 80, edge.y, { steps: 4 })
  await page.mouse.up()
  const sideAfter = await page.$eval('#fnhits', (h) => h.getBoundingClientRect().width)
  check(Math.abs(sideAfter - sideBefore - 80) <= 2, `the tree's edge drags its width, ${sideBefore} to ${sideAfter}`)
  await page.dblclick('#fnsidesplit')
  if (process.env.FIND_SHOT) await page.screenshot({ path: process.env.FIND_SHOT })
  /* `README.md` rather than the file written above, and the reason is worth
     knowing: the path list is fetched once per workspace and kept, so a file
     created after the overlay first opened is not in it until the page reloads.
     That is `loadPaths`, not this test. */
  await page.fill('#fnq', 'readme')
  await page.waitForFunction(
    () => !!document.querySelector('#fnhits .fnhit'), null, { timeout: 5000 })
  const named = await page.$eval('#fnhits .fnhit', (r) => ({
    text: r.textContent, snips: r.querySelectorAll('.fnsnip').length,
  }))
  check(
    named.text === 'README.md' && named.snips === 0,
    `names mode is the path alone, got ${JSON.stringify(named)}`,
  )
  await page.$eval('#fnmode', (b) => b.click())
  await page.waitForFunction(
    () => document.getElementById('fnmode')?.dataset.mode === 'text',
    null, { timeout: 5000 })
  await page.fill('#fnq', 'frobnicate')
  await page.waitForFunction(
    () => !!document.querySelector('#fnhits .fnhit .fnsnip'), null, { timeout: 5000 })

  // The file under it, at the line the hit named — and the match marked through
  // the same range machinery the word-diff paints with.
  await page.waitForFunction(
    () => !!document.querySelector('#fnsrc .fnrow.on'), null, { timeout: 5000 })
  const shown = await page.$eval('#fnsrc .fnrow.on', (r) => r.textContent)
  check(shown === 'the frobnicate word is here', `the viewer shows the matched line, got ${shown}`)
  check(
    await page.$eval('#fnsrc .fnrow.on .tok-find', (m) => m.textContent).catch(() => null) === 'frobnicate',
    'and the match itself is marked',
  )
  // The whole file is there to scroll, not only the matched line.
  const viewerRows = await page.$$eval('#fnsrc .fnrow', (rs) => rs.length)
  check(viewerRows === 5, `the viewer holds the file, not the hit, got ${viewerRows} rows`)
  /* **Contents after names keeps its file half.** The open measured the index in
     the names layout, where it is the full height, and clamped the file to its
     minimum. */
  const halves = await page.$eval('#fnoverlay', () => ({
    hits: document.getElementById('fnhits')?.getBoundingClientRect().height ?? 0,
    file: document.getElementById('fnsrc')?.getBoundingClientRect().height ?? 0,
  }))
  check(halves.file > halves.hits, `contents opens with the file the larger half, got ${JSON.stringify(halves)}`)
  /* **The ruler marks the hit and the changes.** The file is new, so every line
     is a change since the last commit, and the search hit is marked beside them;
     a click on the hit's mark is the same jump as the hit itself. */
  await page.waitForSelector('#fnsrc .ruler .rm.hit', { timeout: 5000 })
  await page.waitForSelector('#fnsrc .ruler .rm.add', { timeout: 5000 })
  check(await page.$$eval('#fnsrc .ruler .rm.add', (m) => m.length) === 4,
    'the ruler marks every uncommitted line of the file, and the hit')
  /* **`b` shows who changed each line, and `b` hides it.** Off the query box
     first, since there `b` is a letter. The file is not committed, so the column
     says so rather than staying blank, which is the answer that proves the blame
     came back at all. */
  await page.evaluate(() => /** @type {HTMLElement} */ (document.activeElement)?.blur())
  await page.keyboard.press('b')
  await page.waitForSelector('#fnsrc .fnrows.blamed .fnrow b.blame[data-b]', { timeout: 5000 })
  check(await page.$eval('#fnsrc .fnrow b.blame[data-b]', (b) => b.dataset.b) === 'you',
    'b draws a blame column, and an uncommitted line is yours')
  await page.keyboard.press('b')
  await page.waitForFunction(() => !document.querySelector('#fnsrc .fnrows.blamed'), null, { timeout: 5000 })
  await page.focus('#fnq')
  /* --- and the viewer edits, with no base revision beside it ------------------ */

  /* **The half that only exists because `editor.js` was lifted out of the diff.**
     Its load used to read `diffState` directly, so a search result — a file with
     no changeset and usually no base — could not have opened it at all. Asserted
     by writing through it and reading the disk, because a buffer that looks saved
     and is not is the failure worth catching. */
  /* Clicked through the element rather than the pointer, and the reason is not
     this feature: `.updatebar` is a centred pill at `z-index:100`, so whenever the
     daemon has something to announce it floats over the middle of *any* overlay
     header — the diff's path sits under it too. The assertion here is about the
     buffer, not about hit-testing a button. */
  const press = (id) => page.$eval(id, (b) => b.click())
  /* **Edit opens the file pane**, the full-height one, rather than a buffer in
     the finder's short bottom half; Esc comes back to the list, as from Enter. */
  await press('#fnedit')
  await page.waitForSelector('#fvoverlay.on #fvsrc.editing .editarea', { timeout: 5000 })
  check(
    await page.$$eval('#fvsrc .editbase', (b) => b.length) === 0,
    'no base pane: a search result has no revision to sit beside',
  )
  await page.fill('#fvsrc .editarea', 'the frobnicate word moved\n')
  check(
    await page.$eval('#fvsave', (b) => b.textContent) === 'Save •',
    'typing marks the buffer dirty',
  )
  await press('#fvsave')
  await page.waitForFunction(
    () => document.getElementById('fvsave')?.textContent?.startsWith('Save') === true
      && !document.getElementById('fvsave')?.textContent?.includes('•'),
    null, { timeout: 5000 },
  )
  check(
    fs.readFileSync(path.join(tree, 'haystack.txt'), 'utf8') === 'the frobnicate word moved\n',
    'the write reached the workspace the read came from',
  )
  check(await page.textContent('#fvsave') === 'Saved', 'and the button you pressed says so')
  await page.fill('#fvsrc .editarea', 'the frobnicate word moved again\n')
  check(await page.textContent('#fvsave') === 'Save •', 'until you type')
  await press('#fvsave')
  await page.waitForFunction(() => document.getElementById('fvsave')?.textContent === 'Saved', null, { timeout: 5000 })
  await page.fill('#fvsrc .editarea', 'the frobnicate word moved\n')
  await press('#fvsave')
  await page.waitForFunction(() => document.getElementById('fvsave')?.textContent === 'Saved', null, { timeout: 5000 })

  // Cancel goes back to the viewer, on the file as it now is rather than the copy
  // the band was built from.
  await press('#fvedit')
  await page.waitForFunction(
    () => !!document.querySelector('#fvsrc .fnrow'), null, { timeout: 5000 })
  check(
    await page.$eval('#fvsrc .fnrow', (r) => r.textContent) === 'the frobnicate word moved',
    'and the viewer comes back on the saved file, not the stale one',
  )
  /* **Pressing Edit moves no glyph sideways.** The editor's gutter was sized
     from the digit count and padded differently, so the text jumped as the
     buffer replaced the rows. Measured where the text starts, in both. */
  const viewX = await page.$eval('#fvsrc .fnrow s', (e) => e.getBoundingClientRect().left
    + parseFloat(getComputedStyle(e).paddingLeft))
  await press('#fvedit')
  await page.waitForSelector('#fvsrc.editing .editarea', { timeout: 5000 })
  const editX = await page.$eval('#fvsrc .editarea', (ta) => ta.getBoundingClientRect().left
    + parseFloat(getComputedStyle(ta).paddingLeft) + parseFloat(getComputedStyle(ta).borderLeftWidth))
  check(Math.abs(viewX - editX) < 0.5, `the text starts where the viewer had it, ${viewX} against ${editX}`)
  await press('#fvedit')
  await page.waitForFunction(() => !!document.querySelector('#fvsrc .fnrow'), null, { timeout: 5000 })
  /* **Edit on a scrolled file shows the buffer, where you were.** The pane kept
     the viewer's scroll when the buffer replaced the rows, so the editor sat
     above the view and the pane was empty. */
  fs.writeFileSync(path.join(tree, 'scrolled.txt'),
    Array.from({ length: 300 }, (_, i) => `row ${i + 1}`).join('\n') + '\n')
  await page.evaluate(async () => {
    const core = await import('/js/core.js')
    const fv = await import('/js/fileview.js')
    await fv.open(core.currentSession()?.workspace ?? 'main', ['scrolled.txt'], 0)
  })
  await page.waitForFunction(() => document.getElementById('fvpath')?.textContent === 'scrolled.txt',
    null, { timeout: 5000 })
  /* A long name in a narrow header stays one line, and the path keeps room. */
  const headFits = await page.$eval('#fvoverlay .fnview-head', (h) => {
    const head = /** @type {HTMLElement} */ (h)
    const path = /** @type {HTMLElement} */ (head.querySelector('#fvpath'))
    const was = path.textContent
    path.textContent = 'tools/a-very-long-directory-name/and-a-file-name-that-goes-on-for-a-while.mjs'
    const fits = [520, 760].map((w) => {
      head.style.width = `${w}px`
      const tall = [...head.children].filter((c) => !(/** @type {HTMLElement} */ (c)).hidden && c.getBoundingClientRect().height > 30).map((c) => c.id)
      return { w, tall, path: Math.round(path.getBoundingClientRect().width) }
    })
    head.style.width = ''
    path.textContent = was
    return fits
  })
  check(headFits.every((f) => !f.tall.length && f.path >= 150),
    `the file header stays one line with a long name, and the path keeps room, got ${JSON.stringify(headFits)}`)
  await page.$eval('#fvsrc', (m) => { m.scrollTop = 4000 })
  await page.waitForTimeout(300)
  await press('#fvedit')
  await page.waitForSelector('#fvsrc.editing .editarea', { timeout: 5000 })
  await page.waitForTimeout(100)
  const scrolledEdit = await page.$eval('#fvsrc', (m) => {
    const ta = /** @type {HTMLTextAreaElement} */ (m.querySelector('.editarea'))
    const r = ta.getBoundingClientRect()
    const b = m.getBoundingClientRect()
    return {
      mountTop: m.scrollTop,
      visible: r.top < b.bottom && r.bottom > b.top,
      caretLine: ta.value.slice(0, ta.selectionStart).split('\n').length,
    }
  })
  check(scrolledEdit.mountTop === 0 && scrolledEdit.visible && scrolledEdit.caretLine > 100,
    `edit on a scrolled file opens on screen, at the line you were on, got ${JSON.stringify(scrolledEdit)}`)
  /* **Blame, turned on while editing, leaves the buffer alone.** The viewer shares
     the pane with the buffer, and its redraw replaced the buffer with rows. */
  const keptBuffer = await page.evaluate(async () => {
    const V = await import('/js/viewer.js')
    V.toggleBlame()
    const kept = !!document.querySelector('#fvsrc .editwrap .editarea')
    V.toggleBlame()
    return kept
  })
  check(keptBuffer, 'turning blame on while editing leaves the buffer on screen')
  await press('#fvedit')
  await page.waitForFunction(() => !!document.querySelector('#fvsrc .fnrow'), null, { timeout: 5000 })
  /* **Select-all takes the file, not the window**, and the copy carries every
     line, not only the band that is drawn. */
  await page.evaluate(() => /** @type {HTMLElement} */ (document.activeElement)?.blur())
  await page.keyboard.press(chord('a'))
  const selAll = await page.evaluate(() => {
    const r = getSelection()?.getRangeAt(0)
    const m = document.getElementById('fvsrc')
    const dt = new DataTransfer()
    document.dispatchEvent(new ClipboardEvent('copy', { clipboardData: dt, bubbles: true, cancelable: true }))
    return { inPane: !!r && m?.contains(r.commonAncestorContainer) || r?.commonAncestorContainer === m, lines: dt.getData('text/plain').split('\n').length }
  })
  check(selAll.inPane && selAll.lines === 301,
    `select-all in the viewer selects the file and copies all of it, got ${JSON.stringify(selAll)}`)
  // The file pane, then the finder under it.
  await page.keyboard.press('Escape')
  await page.waitForFunction(() => !document.getElementById('fvoverlay')?.classList.contains('on'), null, { timeout: 5000 })
  await page.keyboard.press('Escape')

  /* --- modifier-click goes to a definition ------------------------------------ */

  /* **The branch is what is asserted, not the jump.** One hit moves the viewer;
     anything else has to stay a list, because a heuristic that guesses silently is
     worse than no jump at all. Both halves are driven here: a name defined once,
     and a name defined twice.

     Clicked for real, at the pointer, because the word is read off the caret API
     rather than off the clicked element — a token span is `run_blocking` sometimes
     and `::` just as often, and a test that passed the word in would prove none of
     that. */
  fs.writeFileSync(
    path.join(tree, 'lib.rs'),
    'fn caller() {\n    the_target(1);\n}\nfn the_target(n: u32) {}\nfn twice() {}\n',
  )
  fs.writeFileSync(path.join(tree, 'more.rs'), 'fn twice() {}\n')

  await press('#fnclose')
  await page.keyboard.press(chord('Shift+KeyF'))
  await page.waitForSelector('#fnoverlay.on', { timeout: 5000 })
  await page.fill('#fnq', 'the_target')
  await page.waitForFunction(
    () => document.querySelector('#fnhits .fnhit .fnat')?.textContent === 'lib.rs:2',
    null, { timeout: 5000 })
  // The index answers before the viewer paints, and the click is at the pointer —
  // so wait for the line to actually be on screen.
  await page.waitForFunction(
    () => document.querySelector('#fnsrc .fnrow.on')?.textContent?.includes('the_target') === true,
    null, { timeout: 5000 })

  // The call site is on screen; ⌘/Ctrl-click the name in it.
  /* **Put the bars away before clicking anything near the top of a pane.**
     The update, agent-update, agent-error and preflight bars are pills fixed over
     the window, stacked 42px apart, so what they cover depends on how many happen
     to be showing — and the first of them shows whenever GitHub has published a
     release newer than this tree. That is how this file went red on `main` with
     no commit behind it: the preflight bar moved from 10px to 52px and swallowed
     the diff row the modifier-click case clicks at y=80. Measured with
     `elementFromPoint`, which named `.machinelist`. The same hazard as the toast
     stack this file already clears, and dismissed the same way. */
  const clearBars = () => page.evaluate(() => {
    for (const id of ['updatex', 'agentx', 'agenterrx', 'machinex']) {
      const b = document.getElementById(id)
      if (b && !(/** @type {HTMLElement | null} */ (b.closest('.updatebar'))?.hidden)) b.click()
    }
  })

  const modClick = async (selector, word) => {
    const box = await page.evaluate(([sel, w]) => {
      const row = document.querySelector(sel)
      if (!row) return null
      const body = row.querySelector('s')
      const text = body?.textContent ?? ''
      const at = text.indexOf(w)
      if (at < 0) return null
      // The middle of the word, found by measuring the character range itself —
      // a column guess would land differently at another font size.
      const walk = document.createTreeWalker(body, NodeFilter.SHOW_TEXT)
      let seen = 0
      for (let t = walk.nextNode(); t; t = walk.nextNode()) {
        const len = (t.textContent ?? '').length
        if (seen + len > at) {
          const r = document.createRange()
          r.setStart(t, at - seen)
          r.setEnd(t, Math.min(len, at - seen + w.length))
          const b = r.getBoundingClientRect()
          return { x: b.x + b.width / 2, y: b.y + b.height / 2 }
        }
        seen += len
      }
      return null
    }, [selector, word])
    if (!box) return false
    await clearBars()
    /* The point is checked rather than trusted: a covered click used to fail as a
       `waitForSelector` timeout naming only the overlay it never opened, hundreds
       of lines from the thing that covered it. */
    const landing = await page.evaluate(([sel, x, y]) => {
      const row = document.querySelector(sel)
      const at = document.elementFromPoint(x, y)
      return { onRow: !!row && !!at && row.contains(at), hit: at?.className ?? 'none' }
    }, [selector, box.x, box.y])
    if (!landing.onRow) {
      console.log(`  [page-check] ${selector} at ${Math.round(box.x)},${Math.round(box.y)} is covered by .${landing.hit}`)
      return false
    }
    /* The modifier is held around the click rather than passed to it: this
       playwright drops a `modifiers` list it does not know and the click then
       arrives bare — which looks exactly like a broken binding. Measured, not
       guessed: a probe listener saw `ctrlKey: false`. */
    await page.keyboard.down(MOD_KEY)
    await page.mouse.click(box.x, box.y)
    await page.keyboard.up(MOD_KEY)
    return true
  }

  check(await modClick('#fnsrc .fnrow.on', 'the_target'), 'the call site is on screen to click')
  await page.waitForFunction(
    () => document.getElementById('fnfoot')?.textContent?.startsWith('one definition') === true,
    null, { timeout: 5000 })
  check(
    await page.$eval('#fnhits .fnhit .fnat', (r) => r.textContent) === 'lib.rs:4',
    'one definition is a jump, and it lands on the definition, not the call',
  )
  check(
    await page.$eval('#fnq', (q) => q.value) === 'the_target',
    'and the query box carries the symbol, so the search is reproducible by hand',
  )

  /* --- and the mouse's back button undoes the jump ---------------------------- */

  /* **Dispatched, not pressed**: this playwright's mouse has left, right and
     middle only. So what is asserted is the handler and the trail — the answers
     that were on screen come back, rather than being searched for again. What it
     leaves unproven is the delivery, whether a webview hands button 3 to the page
     at all, and nothing available here can answer that. */
  await page.$eval('#fnoverlay', (o) => o.dispatchEvent(
    new MouseEvent('mousedown', { button: 3, bubbles: true, cancelable: true })))
  await page.waitForFunction(
    () => document.querySelectorAll('#fnhits .fnhit').length === 2,
    null, { timeout: 5000 })
  const returned = await page.$eval('#fnhits .fnhit .fnat', (r) => r.textContent)
  check(
    returned === 'lib.rs:2',
    `the back button returns to the search the jump was made from, got ${returned}`,
  )

  // Two definitions of one name: a list, never a guess.
  await page.fill('#fnq', 'twice')
  // On the row, not merely on a row: the previous jump left one selected, and a
  // wait that only asks whether `.on` exists is answered by the stale one.
  await page.waitForFunction(
    () => document.querySelector('#fnsrc .fnrow.on')?.textContent?.includes('twice') === true,
    null, { timeout: 5000 })
  check(await modClick('#fnsrc .fnrow.on', 'twice'), 'a name defined twice is on screen')
  await page.waitForFunction(
    () => document.getElementById('fnfoot')?.textContent?.includes('definitions of twice') === true,
    null, { timeout: 5000 })
  check(
    await page.$$eval('#fnhits .fnhit', (rs) => rs.length) === 2,
    'two definitions stay a list — the jump is refused',
  )
  await page.keyboard.press('Escape')


  /* --- and the diff's editor is unchanged by the lift ------------------------- */

  /* **The regression this step could quietly cause.** `editor.js` was the diff's
     right-hand pane; if the move broke it, nothing above would have said so —
     every assertion here is about the search viewer, which never had one. The
     difference between the two is the base pane, so that is what is asserted:
     the diff opens one, the search viewer does not. */
  // A tracked file, changed: the diff is a changeset, so it needs one to draw.
  fs.appendFileSync(path.join(tree, 'README.md'), 'a line the diff can show\n')
  await page.keyboard.press(chord('Shift+KeyD'))
  await page.waitForSelector('#overlay.on', { timeout: 5000 })
  await page.waitForFunction(
    () => !!document.querySelector('#diffbody .ln'), null, { timeout: 10_000 })
  /* The stepper reasons from the right pane, the file as it is now: its cursor is
     the cell after the gutter, not the one before it. */
  check(await page.evaluate(() => document.querySelector('#diffbody .ln.cur')
    ?.previousElementSibling?.classList.contains('gutter') === true),
  'the change stepper marks the right pane')
  /* The change map: one tick per change block, placed on the track, and the
     current one marked. Measured off the layout, so it is a page fact. */
  check(await page.evaluate(() => {
    const map = document.querySelector('#diffmap')
    const tick = map?.querySelector('.tick.cur')
    return !!map && !map.hidden && !!tick && tick.getBoundingClientRect().height >= 3
  }), 'the change map draws a tick for the change, and marks it')
  /* **Opened again, it shows nothing of the last diff.** The overlay keeps its
     rows when it closes, and the body used to be drawn only once the new file
     came back, so the old diff flashed. Read in the same tick as the open, which
     is the frame the flash was in. */
  const blankOnOpen = await page.evaluate(async () => {
    const d = await import('/js/diff.js')
    await d.close()
    const opening = d.open()
    const blank = (document.getElementById('diffbody')?.children.length ?? 1) === 0
      && (document.getElementById('ovpath')?.textContent ?? 'x') === ''
    await opening
    return blank
  })
  check(blankOnOpen, 'a diff opened again does not flash the last one')
  await page.waitForFunction(() => !!document.querySelector('#diffbody .ln'), null, { timeout: 10_000 })
  // The whitespace toggle says its state, and a press diffs again without it.
  await press('#ovws')
  await page.waitForFunction(() => document.querySelector('#ovws')?.getAttribute('aria-pressed') === 'true',
    null, { timeout: 5000 })
  await page.waitForFunction(() => !!document.querySelector('#diffbody .ln'), null, { timeout: 10_000 })
  await press('#ovws')
  await page.waitForFunction(() => document.querySelector('#ovws')?.getAttribute('aria-pressed') === 'false',
    null, { timeout: 5000 })
  await page.waitForFunction(() => !!document.querySelector('#diffbody .ln.cur'), null, { timeout: 10_000 })
  await press('#ovedit')
  await page.waitForSelector('#diffbody.editing .editarea', { timeout: 5000 })
  /* The layers behind the textarea are painted on the next frame, so the textarea
     arriving is not them arriving. Waited for, because the two checks below read
     them and a frame is exactly the kind of race that fails once a fortnight. */
  await page.waitForFunction(
    () => !!document.querySelector('#diffbody .edithl-in > div')
      && !!document.querySelector('#diffbody .editnums-in > div'),
    null, { timeout: 5000 })
  check(
    await page.$$eval('#diffbody .editbase', (b) => b.length) === 1,
    "the diff's editor still shows the base revision beside the buffer",
  )
  /* **The buffer is coloured, under a textarea that still owns the text.** The
     copy underneath must say what the textarea says, or the colours are on the
     wrong letters. */
  check(await page.evaluate(() => {
    const under = document.querySelector('#diffbody .edithl')
    const ta = /** @type {HTMLTextAreaElement | null} */ (document.querySelector('#diffbody .editarea'))
    return !!under && !!ta && under.textContent?.startsWith(ta.value.split('\n')[0]) === true
  }), 'the editor draws its lines in colour under the textarea')
  /* **Whole pixels per line.** WebKit lays a fractional line height out rounded
     down while the layers are placed by the fraction, so the copy drifted a pixel
     a line and the selection ended up on the wrong one. Chrome keeps the fraction
     and never shows it, which is why the height itself is what is asserted. */
  const editLh = await page.$eval('#diffbody .editarea', (ta) => getComputedStyle(ta).lineHeight)
  check(/^\d+px$/.test(editLh), `the editor's line height is whole pixels, got ${editLh}`)
  const envLangs = await page.evaluate(async () => {
    const { langFor } = await import('/js/source.js')
    return ['.env', '.env.local', 'deploy/prod.env', 'envelope.txt'].map(langFor)
  })
  check(JSON.stringify(envLangs) === '["bash","bash","bash",null]',
    `an env file is coloured as shell, and only an env file, got ${JSON.stringify(envLangs)}`)
  /* **And numbers them.** The viewer draws a numbered row per line and pressing
     Edit used to replace that with an unnumbered block — while the app's own
     go-to-line still landed in it, and a line number is how you tell an agent
     where to look. Asserted on the first number and on the count, because a
     gutter that drew the band's own index would start at 1 wherever you are. */
  check(await page.evaluate(() => {
    const nums = [...document.querySelectorAll('#diffbody .editnums-in > div')]
      .map((d) => d.dataset.n)
    const ta = /** @type {HTMLTextAreaElement | null} */ (document.querySelector('#diffbody .editarea'))
    return nums[0] === '1' && nums.length > 1 && nums.length <= (ta?.value.split('\n').length ?? 0) + 2
      && nums.every((n, i) => Number(n) === i + 1)
  }), 'and numbers them, from the first line of the file')
  /* **Tab indents and stays in the buffer.** A plain textarea hands Tab to the
     focus order, so the key used to leave the editor; here it must write the
     indent and keep the caret where it was typing. */
  await page.$eval('#diffbody .editarea', (ta) => { ta.focus(); ta.setSelectionRange(0, 0) })
  const wasText = await page.$eval('#diffbody .editarea', (ta) => ta.value)
  await page.keyboard.press('Tab')
  check(await page.$eval('#diffbody .editarea', (ta) => document.activeElement === ta
    && ta.value.length > 0 && /^[ \t]/.test(ta.value)),
  'Tab writes an indent and the editor keeps the focus')
  /* **Ctrl+Z undoes, which WebKitGTK does not bind.** A synthetic key, because
     Chrome would undo a real one natively and pass either way: only the page's
     own binding answers this event. Not on a Mac, where ⌘Z is the menu's. */
  if (!asMac) {
    const undone = await page.$eval('#diffbody .editarea', (ta) => {
      ta.dispatchEvent(new KeyboardEvent('keydown', { key: 'z', ctrlKey: true, bubbles: true, cancelable: true }))
      return ta.value
    })
    check(undone === wasText, 'Ctrl+Z takes the indent back off')
  }
  // Put the buffer back, so the cancel below is not asked about unsaved typing.
  await page.$eval('#diffbody .editarea', (ta, v) => { ta.value = v }, wasText)
  await page.evaluate(async () => { (await import('/js/editor.js')).state.dirty = false })

  /* **A save over a file that moved merges instead of refusing.** You type at the
     end, an agent rewrites the first line, and the save finds the version moved:
     the buffer must come back holding both, and nothing may be written yet, since
     you have not seen their change. */
  const readmeFile = path.join(tree, 'README.md')
  const diskWas = fs.readFileSync(readmeFile, 'utf8')
  await page.$eval('#diffbody .editarea', (ta) => {
    ta.focus()
    ta.setSelectionRange(ta.value.length, ta.value.length)
  })
  await page.keyboard.type('typed in the buffer')
  const theirs = diskWas.replace('# fixture', '# fixture, rewritten by an agent')
  fs.writeFileSync(readmeFile, theirs)
  await page.keyboard.press(chord('KeyS'))
  await page.waitForFunction(() => (/** @type {HTMLTextAreaElement | null} */ (
    document.querySelector('#diffbody .editarea'))?.value ?? '').includes('rewritten by an agent'),
  null, { timeout: 5000 })
  check(await page.$eval('#diffbody .editarea', (ta) => ta.value.includes('typed in the buffer')),
    'a save over a moved file merges their change into the buffer and keeps yours')
  check(fs.readFileSync(readmeFile, 'utf8') === theirs, 'and writes nothing until you save again')
  fs.writeFileSync(readmeFile, diskWas)
  await page.evaluate(async () => { (await import('/js/editor.js')).state.dirty = false })
  await press('#ovedit')
  await page.waitForFunction(
    () => !document.getElementById('diffbody')?.classList.contains('editing'),
    null, { timeout: 5000 })
  check(
    await page.$eval('#ovsave', (b) => b.hidden) === true,
    'and cancelling puts the Save button away',
  )

  /* **The revert arrow writes the file, and Undo writes it back.** Asserted on
     the file on disk, since that is what the arrow is for; the redrawn diff alone
     would also pass for an arrow that only re-fetched. */
  const readme = path.join(tree, 'README.md')
  const added = 'a line the diff can show\n'
  const onDisk = async (want, what) => {
    for (let i = 0; i < 50; i++) {
      if (fs.readFileSync(readme, 'utf8').includes(added) === want) return true
      await page.waitForTimeout(100)
    }
    console.log(`    ${what}: README.md never got there`)
    return false
  }
  check(await page.$$eval('#diffbody .gutter .revert', (b) => b.length) >= 1,
    'a change block has a revert arrow in the gutter')
  await press('#diffbody .gutter .revert')
  check(await onDisk(false, 'revert'), 'the arrow puts the block back on disk')
  await page.waitForSelector('.toast .toast-act', { timeout: 5000 })
  await press('.toast .toast-act')
  check(await onDisk(true, 'undo'), 'and Undo writes the line back')
  await page.waitForFunction(
    () => !!document.querySelector('#diffbody .ln.add'), null, { timeout: 10_000 })

  /* **A fold opens twenty lines at a time.** The fixture's README is one line,
     so a long file is committed for this: one line changed near its end leaves
     one fold above the change, and its step shows the lines nearest it, so the
     count the fold reports drops by exactly twenty. */
  const long = Array.from({ length: 60 }, (_, i) => `line ${i + 1}`)
  fs.writeFileSync(path.join(tree, 'long.txt'), long.join('\n') + '\n')
  git(tree, ['add', 'long.txt'])
  git(tree, ['commit', '-qm', 'a long file'])
  // The diff's base is `origin/main`, so the commit has to be in it, or the
  // whole file reads as added. Put back once the case is done.
  const upstreamWas = git(tree, ['rev-parse', 'origin/main']).trim()
  git(tree, ['update-ref', 'refs/remotes/origin/main', 'HEAD'])
  long[54] = 'line 55, changed'
  fs.writeFileSync(path.join(tree, 'long.txt'), long.join('\n') + '\n')
  await page.evaluate(async () => (await import('/js/diff.js')).loadFile('long.txt'))
  await page.waitForSelector('#diffbody .fold span', { timeout: 10_000 })
  const hiddenNow = () => page.$eval('#diffbody .fold span',
    (e) => Number(/(\d+)/.exec(e.textContent ?? '')?.[1] ?? -1))
  const foldBefore = await hiddenNow()
  await press('#diffbody .fold .fold-step')
  await page.waitForFunction((n) => {
    const e = document.querySelector('#diffbody .fold span')
    return !!e && !e.textContent?.includes(String(n))
  }, foldBefore, { timeout: 5000 })
  check(await hiddenNow() === foldBefore - 20, `a fold step shows twenty more lines, ${foldBefore} hidden before`)

  /* **`g` goes to a line, through a fold.** Line 10 is inside the fold above
     the change, so landing on it proves the jump opens what hides it. */
  await page.evaluate(() => /** @type {HTMLElement} */ (document.activeElement)?.blur())
  await page.keyboard.press('g')
  await page.waitForSelector('.dlginput', { timeout: 5000 })
  await page.keyboard.type('10')
  await page.keyboard.press('Enter')
  await page.waitForSelector('#diffbody .ln.goto', { timeout: 5000 })
  check(await page.$eval('#diffbody .ln.goto i', (i) => i.dataset.n) === '10',
    'g then 10 lands on line 10 of the file, out of its fold')

  /* **A changed line inside a block comment is coloured as comment, on both
     sides.** Prism keeps no state between calls, so a line tokenised alone read
     ` *  whose second line…` as code: the diff colours each side from one pass
     over its whole file, and the old side is rebuilt from the new one and the
     hunks. Every piece of the row has to carry the comment colour, or a word the
     change split off was tokenised without its context. */
  const doc = ['/** a block comment', ' *  whose second line is old', ' */', 'const a = 1;']
  fs.writeFileSync(path.join(tree, 'colour.js'), doc.join('\n') + '\n')
  git(tree, ['add', 'colour.js'])
  git(tree, ['commit', '-qm', 'a commented file'])
  git(tree, ['update-ref', 'refs/remotes/origin/main', 'HEAD'])
  doc[1] = ' *  whose second line is new'
  fs.writeFileSync(path.join(tree, 'colour.js'), doc.join('\n') + '\n')
  await page.evaluate(async () => (await import('/js/diff.js')).loadFile('colour.js'))
  await page.waitForSelector('#diffbody .ln.add', { timeout: 10_000 })
  const commented = await page.evaluate(() => Object.fromEntries(['del', 'add'].map((k) => {
    const s = document.querySelector(`#diffbody .ln.${k} s`)
    return [k, !!s && [...s.childNodes].every((n) => n instanceof HTMLElement && n.classList.contains('tok-comment'))]
  })))
  // A row of another file and a file whose lines never loaded fail the same way,
  // so the message says which it was.
  const inPane = await page.evaluate(async () => {
    const { state } = await import('/js/diff.js')
    return { row: document.querySelector('#diffbody .ln.add s')?.textContent, path: state.path, lines: state.lines?.length ?? null }
  })
  check(commented.del && commented.add,
    `a changed line inside a block comment is comment on both sides, got ${JSON.stringify({ ...commented, ...inPane })}`)

  /* **The file you opened last is the one drawn**, also when the one before it
     answers later. Its diff is held back until the second is on screen. */
  const slowDiff = (/** @type {URL} */ u) => u.pathname === '/api/diff/file' && u.searchParams.get('path') === 'long.txt'
  await page.route(slowDiff, async (route) => {
    await new Promise((r) => setTimeout(r, 400))
    await route.continue()
  })
  const overtaken = await page.evaluate(async () => {
    const diff = await import('/js/diff.js')
    await Promise.all([diff.loadFile('long.txt'), diff.loadFile('colour.js')])
    return { path: diff.state.path, row: document.querySelector('#diffbody .ln.add s')?.textContent }
  })
  await page.unroute(slowDiff)
  check(overtaken.path === 'colour.js' && overtaken.row === doc[1],
    `a slow load of the previous file does not draw over the one opened after it, got ${JSON.stringify(overtaken)}`)

  /* **A line number keeps to one line, however many digits it has** (#70). The
     column was a fixed 44px and a row wraps, so a five-digit number put its last
     digit on a line of its own, under the rest. */
  const big = Array.from({ length: 12_000 }, (_, i) => `row ${i + 1}`)
  fs.writeFileSync(path.join(tree, 'big.txt'), big.join('\n') + '\n')
  git(tree, ['add', 'big.txt'])
  git(tree, ['commit', '-qm', 'a big file'])
  git(tree, ['update-ref', 'refs/remotes/origin/main', 'HEAD'])
  big[11_499] = 'row 11500, changed'
  fs.writeFileSync(path.join(tree, 'big.txt'), big.join('\n') + '\n')
  await page.evaluate(async () => (await import('/js/diff.js')).loadFile('big.txt'))
  await page.waitForSelector('#diffbody .ln.add', { timeout: 10_000 })
  const numbers = await page.$eval('#diffbody .ln.add', (row) => {
    const num = /** @type {HTMLElement} */ (row.querySelector('i'))
    const line = parseFloat(getComputedStyle(num).lineHeight)
    return { n: num.dataset.n, high: num.getBoundingClientRect().height, line }
  })
  check(numbers.n === '11500' && numbers.high <= numbers.line * 1.5,
    `a five-digit line number keeps to one line, got ${JSON.stringify(numbers)}`)

  /* **A fold step keeps the view, and the heading labels the fold** (#58). The
     step redrew the body, which dropped its scroll to the top and then centred
     the first change, so the fold you clicked left the screen. And the heading
     was drawn after the gap, so twenty opened lines sat above it: a header in
     the middle of the code. Two functions, so the second hunk's heading is not
     the first's repeated: `a` changes at its top, which makes the diff tall
     enough to scroll, and `b` changes far below its declaration on line 63. */
  const scoped = [
    'function a() {', ...Array.from({ length: 60 }, (_, i) => `  const a${i} = ${i};`), '}',
    'function b() {', ...Array.from({ length: 120 }, (_, i) => `  const b${i} = ${i};`), '}',
  ]
  fs.writeFileSync(path.join(tree, 'scoped.js'), scoped.join('\n') + '\n')
  git(tree, ['add', 'scoped.js'])
  git(tree, ['commit', '-qm', 'a file with two long functions'])
  git(tree, ['update-ref', 'refs/remotes/origin/main', 'HEAD'])
  for (let i = 1; i < 30; i++) scoped[i] = scoped[i].replace(' = ', ' = -')
  scoped[174] = '  const b111 = "changed";'
  fs.writeFileSync(path.join(tree, 'scoped.js'), scoped.join('\n') + '\n')
  await page.evaluate(async () => (await import('/js/diff.js')).loadFile('scoped.js'))
  // The heading comes from the parse, which lands after the first draw.
  await page.waitForSelector('#diffbody .fold + .diffhh', { timeout: 10_000 })
  await page.waitForTimeout(600) // the first draw's smooth scroll to change one
  const up = '#diffbody .fold-step[title^="Show 20 more above"]'
  const barTop = () => page.$eval(up, (b) => /** @type {HTMLElement} */ (b.closest('.fold')).getBoundingClientRect().top)
  await page.$eval(up, (b) => /** @type {HTMLElement} */ (b.closest('.fold')).scrollIntoView({ block: 'center' }))
  const stepFrom = await barTop()
  const foldFrom = await hiddenNow()
  await press(up)
  await page.waitForFunction((n) => !document.querySelector('#diffbody .fold span')?.textContent?.includes(String(n)),
    foldFrom, { timeout: 5000 })
  await page.waitForTimeout(600) // long enough for a smooth scroll to show itself
  const stepTo = await barTop()
  check(Math.abs(stepTo - stepFrom) < 2, `a fold step leaves the fold where it was, ${stepFrom}px then ${stepTo}px`)
  check(await page.$eval(up, (b) => b.closest('.fold')?.nextElementSibling?.classList.contains('diffhh')),
    'the heading stays right under the fold, above the lines it opened')
  // Five more reach line 63, `function b() {`, with lines still folded above it.
  for (let i = 0; i < 5; i++) {
    const n = await hiddenNow()
    await press(up)
    await page.waitForFunction((m) => !document.querySelector('#diffbody .fold span')?.textContent?.includes(String(m)),
      n, { timeout: 5000 })
  }
  check(await page.$$eval('#diffbody .diffhh', (h) => h.length) === 0,
    'and goes once the opened lines show the declaration it names')
  git(tree, ['update-ref', 'refs/remotes/origin/main', upstreamWas])

  /* **Untracked files stay in the open diff's list**, one row each. The list is
     the diff's own summary while it is open, and a diff never lists an untracked
     file, so every `?` row vanished the moment one was clicked. A new folder is
     its files, an empty new file says it is one, and the folder's own row opens
     the file inside it. */
  fs.writeFileSync(path.join(tree, 'empty-new.txt'), '')
  fs.mkdirSync(path.join(tree, 'newfolder'), { recursive: true })
  fs.writeFileSync(path.join(tree, 'newfolder/inside.txt'), 'inside\n')
  const untrackedSeen = await page.evaluate(async () => {
    const Diff = await import('/js/diff.js')
    await Diff.close()
    await Diff.open('newfolder/')
    const opened = Diff.state.path
    await Diff.loadFile('empty-new.txt')
    const rows = [...document.querySelectorAll('#filepanes .trow:not(.dir)')].map((r) => (r.getAttribute('title') ?? '').split(' · ')[0])
    return { opened, rows, note: document.querySelector('#diffbody .diffnote')?.textContent }
  })
  check(untrackedSeen.opened === 'newfolder/inside.txt'
    && untrackedSeen.rows.includes('empty-new.txt') && untrackedSeen.rows.includes('newfolder/inside.txt')
    && untrackedSeen.note === 'A new, empty file.',
  `untracked files stay listed in the open diff, got ${JSON.stringify(untrackedSeen)}`)
  fs.rmSync(path.join(tree, 'empty-new.txt'))
  fs.rmSync(path.join(tree, 'newfolder'), { recursive: true })
  await page.evaluate(async () => (await import('/js/diff.js')).loadFile('README.md'))
  await page.waitForFunction(
    () => document.querySelector('#diffbody .ln.add')?.textContent?.includes('diff'), null,
    { timeout: 10_000 })

  /* **And a modifier-click works in the diff, which is the return on one
     renderer.** `source.js` reads the word off the caret and neither viewer knows
     anything about the other; the diff draws `.ln` rows and the search viewer
     draws `.fnrow`, and the same handler reaches both. Asserted on the diff's own
     rows so a change that split the renderers again fails here. */
  check(await modClick('#diffbody .ln.add', 'diff'), 'a diff row is on screen to click')
  await page.waitForSelector('#fnoverlay.on', { timeout: 5000 })
  check(
    await page.$eval('#fnq', (q) => q.value) === 'diff',
    'a modifier-click in the diff asks about the word under it',
  )
  await page.keyboard.press('Escape')
  await page.keyboard.press('Escape')

  /* And the content half, on its own chord. `Control+Shift+F` rather than a plain
     `Control+F`, which is readline's forward-char and the pty's to keep. */
  await page.keyboard.press(chord('Shift+KeyF'))
  await page.waitForTimeout(150)
  check(await findUp() === true, 'Ctrl Shift F opens the search in contents mode')
  check(
    await page.$eval('#fnmode', (m) => m.dataset.mode) === 'text',
    'and it says which mode it is in',
  )
  await page.keyboard.press('Escape')

  /* --- a path the agent printed opens the same viewer ------------------------- */

  /* **Last, and after a reload, because this one needs the renderer the app
     ships.** A browser tab gets xterm's WebGL renderer (`webglWanted` is
     `CHROME === 'none'`), and a canvas has no text to measure or click — the
     terminal is invisible to everything this file does. The app's window is not a
     tab, so it draws into the DOM; telling the page it has the app's chrome is
     what turns that on, and it is the same amend `--mac` already makes for the
     same kind of reason. Everything above runs before it, unchanged.

     A shell rather than the agent pane, for the one property a test needs: its
     output is whatever this types into it. */
  /* **The mac amend has to survive this**, or the reload puts the page back on
     Linux while the rest of the run is pressing ⌘. Passed in rather than closed
     over: an init script is serialised into the page and cannot see `asMac`. */
  await page.addInitScript((mac) => {
    let held
    Object.defineProperty(window, '__ORCH__', {
      configurable: true,
      get: () => held,
      set: (v) => { held = { ...v, chrome: 'custom', ...(mac ? { platform: 'mac' } : {}) } },
    })
  }, asMac)
  await page.reload({ waitUntil: 'domcontentloaded' })
  await page.waitForFunction(() => document.body.classList.contains('ready'), null, { timeout: 15_000 })

  /* Selected by hand after the reload: the drawer lists the processes of the
     session you are looking at, and the page restores whichever selection it had
     remembered rather than the one this test cares about. */
  await page.click(`#rail .sess[data-id="${session}"]`)
  fs.writeFileSync(path.join(tree, 'deep.txt'), 'one\ntwo is the line\nthree\n')
  // The session's own workspace, not `main`: the drawer lists the processes of
  // the workspace you are looking at, and this test has been in a worktree since
  // its first line.
  const ws = (await t.state()).sessions.find((/** @type {any} */ x) => x.id === session).workspace
  const { process: shell } = await t.api('POST', `/api/workspace/${ws}/shell`)
  await page.waitForFunction(
    () => !!document.querySelector('#drawerbody .termhost:not([hidden]) .xterm-rows'),
    null, { timeout: 15_000 })
  /* **Focused through the textarea, not by clicking the pane.** A click is now how
     a path is opened, and the shell's prompt is a path — so clicking the middle of
     the terminal to give it the keyboard opens the prompt's directory and leaves a
     refusal toast floating over the rows this then wants to click. */
  const focusTerm = () => page.$eval(
    '#drawerbody .termhost:not([hidden]) .xterm-helper-textarea',
    (t) => /** @type {HTMLTextAreaElement} */ (t).focus())
  await focusTerm()
  /* The prompt, not a sleep: the pane exists as soon as the socket is up, and
     typing into a shell that has not started reading yet loses the line. */
  await page.waitForFunction(() => {
    const rows = document.querySelector('#drawerbody .termhost:not([hidden]) .xterm-rows')
    return !!rows && [...rows.children].some((r) => (r.textContent ?? '').trim().length > 0)
  }, null, { timeout: 15_000 })
  /* **A shell shows on its session's row while a command runs in it**, so a
     command you forgot is visible without opening the session; open at its
     prompt it does nothing, and shows nothing. The daemon asks every two
     seconds, so the command outlasts two asks and the waits allow for both.
     The shell is the only process here, so any arc on the row is its. */
  const shellMarked = (/** @type {boolean} */ want, /** @type {number} */ timeout) => page.waitForFunction(
    ([id, on]) => !!document.querySelector(`#rail .sess[data-id="${id}"] .sess-proc`) === on,
    [session, want], { timeout }).then(() => true, () => false)
  const idle = await shellMarked(false, 3000)
  await page.keyboard.type('sleep 5')
  await page.keyboard.press('Enter')
  const busy = await shellMarked(true, 10_000)
  const done = busy && await shellMarked(false, 15_000)
  check(idle && busy && done, `a shell shows on its row only while a command runs, got ${JSON.stringify({ idle, busy, done })}`)
  await focusTerm()
  /* The printed path differs from the typed one (`de%s.txt` becomes `deep.txt`),
     so the row this finds is the shell's output and never the command line echoed
     above it. */
  await page.keyboard.type("printf 'at de%s.txt:2 here\\n' ep")
  await page.keyboard.press('Enter')
  /** Where a substring of a terminal row is on screen, measured off the text node
   *  rather than guessed from a column: the cell width moves with the font-size
   *  setting, which is a slider in this app.
   *
   *  **It waits for the row to stop moving, which a fixed delay cannot do.** The
   *  shell prints its next prompt a moment after the line, every row shifts up
   *  one, and a click at coordinates taken before that lands on the prompt —
   *  which is itself a path and opens the wrong file. Seen exactly that way, as a
   *  refusal naming the prompt. So the row is measured twice and only trusted
   *  when it has not moved between. */
  const pointAt = async (needle, from, to) => {
    const where = async () => page.evaluate((want) => {
      const rows = document.querySelector('#drawerbody .termhost:not([hidden]) .xterm-rows')
      const row = [...(rows?.children ?? [])].find((r) => (r.textContent ?? '').includes(want))
      return row ? Math.round(row.getBoundingClientRect().y) : null
    }, needle)
    for (let tries = 0; tries < 40; tries++) {
      const first = await where()
      await page.waitForTimeout(250)
      if (first !== null && first === await where()) break
    }
    return page.evaluate(([want, a, b]) => {
      const rows = document.querySelector('#drawerbody .termhost:not([hidden]) .xterm-rows')
      for (const row of rows?.children ?? []) {
        const at = (row.textContent ?? '').indexOf(want)
        if (at < 0) continue
        const walk = document.createTreeWalker(row, NodeFilter.SHOW_TEXT)
        let seen = 0
        for (let t = walk.nextNode(); t; t = walk.nextNode()) {
          const len = (t.textContent ?? '').length
          if (seen + len > at + a) {
            const r = document.createRange()
            r.setStart(t, at + a - seen)
            r.setEnd(t, Math.min(len, at + b - seen))
            const box = r.getBoundingClientRect()
            return { x: box.x + box.width / 2, y: box.y + box.height / 2 }
          }
          seen += len
        }
      }
      return null
    }, [needle, from, to])
  }

  /* **A printed path carries a link only once the daemon has answered that the
     file is there**, and that answer is a tree walk over a socket. A fixed 150ms
     was what this file waited, which is enough on an idle machine and not on a
     loaded one: under a 14GB load the two cases that write a file and click its
     name in the same breath failed as "nothing opened" — no toast, no menu, which
     reads exactly like a broken lookup rather than a slow one, and cost a bisect.
     xterm's own signal is the condition to wait on instead: it puts
     `xterm-cursor-pointer` on the terminal for as long as a link is under the
     pointer. Off the row and back first, because the provider is asked on
     *entering* a row and a pointer that never left is never asked again.
     @param {{ x: number, y: number }} spot */
  const hoverLink = async (spot) => {
    await page.mouse.move(spot.x, spot.y + 120)
    await page.mouse.move(spot.x, spot.y)
    await page.waitForSelector('#drawerbody .termhost:not([hidden]) .xterm-cursor-pointer',
      { timeout: 10_000 })
  }

  /* Two points on the one line: the path, and a word beside it that is not one.
     Measured off the text nodes rather than guessed from a column, because the
     cell width moves with the font-size setting. */
  const cells = {
    path: await pointAt('at deep.txt:2 here', 3, 11),
    word: await pointAt('at deep.txt:2 here', 14, 18),
  }

  /* **The refusal first, because it is the half with the power.** Everything on
     this line is clickable text and only part of it is a path; a provider that
     offered the lot would pass the assertion below while turning every word in
     the scrollback into a link and stealing the click from the program. */
  await page.mouse.click(cells.word.x, cells.word.y)
  await page.waitForTimeout(400)
  check(
    await page.$$eval('#fvoverlay.on', (o) => o.length) === 0,
    'a click on an ordinary word does nothing — it is not a path',
  )
  /* The pointer leaves and the wait is past the double-click interval, or the
     click below lands as the second half of a double-click — which selects a word
     in a terminal and never reaches a link. */
  await page.mouse.move(cells.path.x, cells.path.y - 60)
  await page.waitForTimeout(600)
  await page.mouse.move(cells.path.x, cells.path.y)
  await page.waitForTimeout(150)
  await page.mouse.click(cells.path.x, cells.path.y)

  const opened = await page.waitForFunction(
    () => document.getElementById('fvpath')?.textContent === 'deep.txt',
    null, { timeout: 5000 }).then(() => true).catch(() => false)
  check(opened, 'a plain click on a printed path opens it in the viewer')
  check(
    await page.$eval('#fvsrc .fnrow.on', (r) => r.textContent) === 'two is the line',
    'at the line the path named, not the top of the file',
  )
  /* **The file pane, not the search overlay.** Opening one file used to take the
     finder over, which threw away whatever search was in it. */
  check(
    await page.$$eval('#fnoverlay.on', (o) => o.length) === 0,
    'and the finder is left alone — this is a pane of its own',
  )

  /* **A file with no grammar is numbered too**, which is the half that was
     missing: the gutter rode along with the colour, so `deep.txt` — nothing for
     Prism to tokenise — opened for editing as a block of unnumbered text. */
  await page.$eval('#fvedit', (b) => b.click())
  await page.waitForSelector('#fvsrc .editarea', { timeout: 5000 })
  await page.waitForFunction(() => !!document.querySelector('#fvsrc .editnums-in > div'),
    null, { timeout: 5000 })
  check(await page.evaluate(() => {
    const nums = [...document.querySelectorAll('#fvsrc .editnums-in > div')].map((d) => d.dataset.n)
    return nums[0] === '1' && nums.length >= 3
      && document.querySelectorAll('#fvsrc .edithl').length === 0
  }), 'a file with no colour to draw is numbered all the same')
  await page.$eval('#fvedit', (b) => b.click())
  /* Waited as far as the file being drawn again, not just the buffer going away:
     cancelling re-reads the file, and the step below closes this pane. */
  await page.waitForFunction(
    () => !document.querySelector('#fvsrc .editarea') && !!document.querySelector('#fvsrc .fnrow'),
    null, { timeout: 5000 })

  /* --- a click on a link never reaches a program that reports the mouse ------- */

  /* **Claude Code asks for mouse reports, and then opens a path click itself**,
     in a pane of its own beside the conversation, over the file we just opened in
     ours. xterm reports a click to the program and opens the link both, so
     `term.js` takes a click on a link before xterm sees it. A shell stands in for
     the agent: `?1000h` with `?1006h` is the same request (the SGR encoding is
     the one `onData` carries, so the one the pty can get), and `cat` with the line discipline's
     buffering off writes every reported byte the moment it arrives. The word half
     is what gives this power: it proves reporting was on, so an empty file after
     the path click means the click was kept, not that nothing was ever sent. */
  await page.keyboard.press('Escape')
  await focusTerm()
  const reported = path.join(fs.mkdtempSync(path.join(fs.realpathSync('/tmp'), 'orchd-m-')), 'in')
  await page.keyboard.type(
    `printf 'mouse on de%s.txt:2 x\\n\\033[?1000h\\033[?1006h' ep; stty -icanon -echo; cat > ${reported}`)
  await page.keyboard.press('Enter')
  const tracked = {
    path: await pointAt('mouse on deep.txt:2 x', 9, 17),
    word: await pointAt('mouse on deep.txt:2 x', 0, 5),
  }
  const sent = () => (fs.existsSync(reported) ? fs.readFileSync(reported).length : -1)
  await page.mouse.move(tracked.word.x, tracked.word.y - 60)
  await page.mouse.move(tracked.word.x, tracked.word.y)
  await page.mouse.click(tracked.word.x, tracked.word.y)
  let wordSent = 0
  for (let tries = 0; tries < 20 && wordSent <= 0; tries++) {
    await page.waitForTimeout(150)
    wordSent = sent()
  }
  // Past the double-click interval, or the path click is the second half of one.
  await page.waitForTimeout(600)
  await hoverLink(tracked.path)
  await page.mouse.click(tracked.path.x, tracked.path.y)
  const keptOpened = await page.waitForFunction(
    () => !!document.querySelector('#fvoverlay.on') && document.getElementById('fvpath')?.textContent === 'deep.txt',
    null, { timeout: 5000 }).then(() => true).catch(() => false)
  await page.waitForTimeout(300)
  const pathSent = sent() - wordSent
  check(wordSent > 0 && keptOpened && pathSent === 0,
    `a click on a path opens it and is not reported to the program, got ${JSON.stringify({ wordSent, keptOpened, pathSent })}`)
  await page.keyboard.press('Escape')
  await focusTerm()
  await page.keyboard.press('Control+C')
  await page.keyboard.type("stty sane; printf '\\033[?1006l\\033[?1000l'")
  await page.keyboard.press('Enter')

  /* --- a bare name, a range, and two files with one name ---------------------- */

  /* **An agent prints a file name, not a path**, and joining that onto the pty's
     own directory names a file that is not there — which is what the viewer said,
     correctly and uselessly. The workspace's own file list is the answer, so this
     writes the file where nothing would find it by guessing and prints only its
     name. The range is the other half: `:2-4` is what Claude Code writes when it
     means a block, and marking one line of it would answer a question nobody
     asked. */
  fs.mkdirSync(path.join(tree, 'far/down/below'), { recursive: true })
  fs.writeFileSync(path.join(tree, 'far/down/below/Lonely.txt'), 'a\nb\nc\nd\ne\n')
  /* Closed by its button, and only when open: an Escape with nothing to close
     reaches the shell, which reads it and the `p` of the next line as a
     history search, and the line this prints is never run. */
  if (await page.$('#fvoverlay.on')) await page.click('#fvclose')
  await focusTerm()
  await page.keyboard.type("printf 'see Lonel%s.txt:2-4 now\\n' y")
  await page.keyboard.press('Enter')
  const lonely = await pointAt('see Lonely.txt:2-4 now', 4, 14)
  await hoverLink(lonely)
  /** What the tooltip over a hovered path says, once it says `want`. */
  const tipSays = (want) => page.waitForFunction(
    (w) => { const t = document.querySelector('.pathtip:not([hidden])'); return t && t.textContent.includes(w) },
    want, { timeout: 5000 }).then(() => true).catch(() => false)
  check(await tipSays('far/down/below/Lonely.txt'), 'hovering a bare name shows its path from the root')
  await page.mouse.click(lonely.x, lonely.y)
  const foundDeep = await page.waitForFunction(
    () => document.getElementById('fvpath')?.textContent === 'far/down/below/Lonely.txt',
    null, { timeout: 5000 }).then(() => true).catch(() => false)
  check(foundDeep, 'a bare file name is looked up in the workspace, not joined to the cwd')
  check(
    await page.$$eval('#fvsrc .fnrow.on', (rs) => rs.length) === 3,
    'and a line range lights every row in it',
  )

  /* Two files with one name is the normal shape of a large repo, so it is a list
     to pick from rather than a guess or a refusal. */
  fs.mkdirSync(path.join(tree, 'other/place'), { recursive: true })
  fs.writeFileSync(path.join(tree, 'other/place/Lonely.txt'), 'x\ny\n')
  await page.keyboard.press('Escape')
  await focusTerm()
  await page.keyboard.type("printf 'and Lonel%s.txt again\\n' y")
  await page.keyboard.press('Enter')
  const twice = await pointAt('and Lonely.txt again', 4, 14)
  // Past the hover list's two seconds: the second file is younger than the list.
  await page.waitForTimeout(2100)
  await hoverLink(twice)
  check(await tipSays('2 matches'), 'and a name two files share says there is a pick')
  await page.mouse.click(twice.x, twice.y)
  const picked = await page.waitForFunction(
    () => [...document.querySelectorAll('#ctxmenu:not([hidden]) .ctxmenu-item')]
      .filter((b) => (b.textContent ?? '').endsWith('Lonely.txt')).length === 2,
    null, { timeout: 5000 }).then(() => true).catch(() => false)
  check(picked, 'two files with one name are a choice, not a guess')
  // And picking one opens it.
  await page.$$eval('#ctxmenu .ctxmenu-item', (bs) => bs[0].click())
  const chosen = await page.waitForFunction(
    () => document.getElementById('fvpath')?.textContent?.endsWith('Lonely.txt') === true,
    null, { timeout: 5000 }).then(() => true).catch(() => false)
  check(chosen, 'and the one you pick is the one that opens')

  /* --- and the right-click menu on the same path ------------------------------ */

  /* **Asserted as far as the menu and no further.** The two new items hand a path
     to `xdg-open`, and a gate that actually pressed them would open a file manager
     on whatever machine is running the suite. What is worth holding is that the
     menu appears for a path, carries the three answers, and does *not* appear for
     ordinary text — which is the same refusal the click has, through a different
     event. */
  await page.keyboard.press('Escape')
  const onPath = await pointAt('and Lonely.txt again', 4, 14)
  await page.mouse.click(onPath.x, onPath.y, { button: 'right' })
  await page.waitForSelector('#ctxmenu:not([hidden])', { timeout: 5000 })
  const items = await page.$$eval('#ctxmenu .ctxmenu-item', (bs) => bs.map((b) => b.textContent))
  check(
    items.length === 4 && items[1] === 'Open the folder' && /Finder|file manager/.test(items[2] ?? '')
      && items[3] === 'Copy path',
    `the menu offers the three answers and a copy, got ${JSON.stringify(items)}`,
  )
  await page.keyboard.press('Escape')
  const onWord = await pointAt('and Lonely.txt again', 0, 3)
  await page.mouse.click(onWord.x, onWord.y, { button: 'right' })
  await page.waitForTimeout(400)
  /* The pane has a menu of its own — "send the last lines to the session" — so
     what is asserted is that ordinary output gets *that* one rather than these
     items, not that a right-click does nothing. */
  const plain = await page.$$eval('#ctxmenu .ctxmenu-item', (bs) => bs.map((b) => b.textContent))
  check(
    !plain.some((t) => t === 'Open the folder'),
    `ordinary output gets the pane's own menu, got ${JSON.stringify(plain)}`,
  )

  /* **A link gets its own two answers.** Copying a URL out of an agent pane by
     selecting it does not work, since the drag goes to Claude Code's mouse
     reporting; the menu is the way. */
  await page.keyboard.press('Escape')
  await focusTerm()
  await page.keyboard.type("printf 'see https://example.com/%s now\\n' docs")
  await page.keyboard.press('Enter')
  const onLink = await pointAt('see https://example.com/docs now', 4, 12)
  await hoverLink(onLink)
  await page.mouse.click(onLink.x, onLink.y, { button: 'right' })
  const linkItems = await page.waitForSelector('#ctxmenu:not([hidden])', { timeout: 5000 })
    .then(() => page.$$eval('#ctxmenu .ctxmenu-item', (bs) => bs.map((b) => b.textContent)))
    .catch(() => [])
  check(JSON.stringify(linkItems) === '["Open link","Copy link"]',
    `a link offers to open or copy it, got ${JSON.stringify(linkItems)}`)
  // Left open: the folder case below starts by pressing Escape on it.

  /* --- and a folder opens a menu of what is in it ---------------------------- */

  /* **A folder is a link now**, because an agent names one as often as a file and
     there was nothing to click. The files are the menu, and a subfolder is a level
     of it, which is what keeps a large folder from being one long list. */
  await page.keyboard.press('Escape')
  fs.mkdirSync(path.join(tree, 'app/pages/list'), { recursive: true })
  fs.writeFileSync(path.join(tree, 'app/pages/home.txt'), 'home\n')
  fs.writeFileSync(path.join(tree, 'app/pages/list/list.txt'), 'list\n')
  await focusTerm()
  await page.keyboard.type("printf 'in app/pa%s/ now\\n' ges")
  await page.keyboard.press('Enter')
  const folder = await pointAt('in app/pages/ now', 3, 13)
  await hoverLink(folder)
  await page.mouse.click(folder.x, folder.y)
  const listed = await page.waitForFunction(
    () => document.querySelectorAll('#ctxmenu:not([hidden]) > .ctxmenu-group, #ctxmenu:not([hidden]) > .ctxmenu-item').length > 0,
    null, { timeout: 5000 }).then(() => true).catch(() => false)
  const inFolder = listed
    ? await page.$$eval('#ctxmenu > .ctxmenu-item, #ctxmenu > .ctxmenu-group > .ctxmenu-item', (bs) => bs.map((b) => b.textContent))
    : []
  check(JSON.stringify(inFolder) === JSON.stringify(['list/', 'home.txt']),
    `a click on a folder lists it, subfolders first, got ${JSON.stringify(inFolder)}`)
  await page.$$eval('#ctxmenu > .ctxmenu-item', (bs) => bs.find((b) => b.textContent === 'home.txt')?.click())
  const fromFolder = await page.waitForFunction(
    () => document.getElementById('fvpath')?.textContent === 'app/pages/home.txt',
    null, { timeout: 5000 }).then(() => true).catch(() => false)
  check(fromFolder, 'and a file picked from it opens')

  await page.keyboard.press('Escape')
  const folderAgain = await pointAt('in app/pages/ now', 3, 13)
  await page.mouse.click(folderAgain.x, folderAgain.y, { button: 'right' })
  await page.waitForSelector('#ctxmenu:not([hidden])', { timeout: 5000 })
  const onFolder = await page.$$eval('#ctxmenu > .ctxmenu-item, #ctxmenu > .ctxmenu-group > .ctxmenu-item', (bs) => bs.map((b) => b.textContent))
  check(onFolder.length === 4 && /Finder|file manager/.test(onFolder[2] ?? '') && onFolder[3] === 'Copy path',
    `the right-click lists the same, with the file manager and a copy below, got ${JSON.stringify(onFolder)}`)
  // Left open: the next block's Escape closes it, and an Escape with nothing to
  // close reaches the shell, where it is readline's meta key and eats the command.

  /* --- and a markdown file opens rendered ------------------------------------ */

  /* **The one thing the parser's own test cannot see**: that the tree reaches the
     page as nodes. Asserted on the elements rather than on text, because the
     whole point of the mode is the shape — a heading is an `h2`, a fence is a
     `pre`, and a link is an anchor with a safe href on it. */
  fs.writeFileSync(
    path.join(tree, 'note.md'),
    '# Title\n\nsome **bold** prose with `code` in it.\n\n'
    + '- one\n- two\n\n```js\nconst x = 1\n```\n\n[home](https://example.com)\n\n'
    /* **Long on purpose.** The band is only rebuilt once the viewport passes its
       margins, so a short note scrolls without ever reaching the code that used
       to replace the rendered page with rows. The file this was reported on is a
       long one. */
    /* A quote of two blocks and a nested list: both were painter bugs that the
       parser's own test cannot see — the quote dropped every other child to a
       live-collection walk, and every indented item rendered flat. */
    + '> first quoted paragraph\n>\n> second quoted paragraph\n\n'
    + '- top\n  - nested\n    - deeper\n\n'
    + '## More\n\nprose that goes on.\n\n'.repeat(60),
  )
  await page.keyboard.press('Escape')
  await focusTerm()
  await page.keyboard.type("printf 'read not%s.md now\\n' e")
  await page.keyboard.press('Enter')
  const mdAt = await pointAt('read note.md now', 5, 12)
  await hoverLink(mdAt)
  await page.mouse.click(mdAt.x, mdAt.y)
  const rendered = await page.waitForFunction(
    () => !!document.querySelector('#fvsrc .md .md-h1'), null, { timeout: 5000 })
    .then(() => true).catch(() => false)
  check(rendered, 'a markdown file opens rendered, not as lines')
  const shape = await page.$eval('#fvsrc .md', (m) => ({
    h1: m.querySelector('.md-h1')?.textContent,
    bold: !!m.querySelector('strong'),
    tick: m.querySelector('.md-tick')?.textContent,
    items: m.querySelectorAll('.md-li').length,
    code: m.querySelector('.md-code')?.textContent,
    href: m.querySelector('.md-link')?.getAttribute('href'),
    rows: m.querySelectorAll('.fnrow').length,
  }))
  check(
    shape.h1 === 'Title' && shape.bold && shape.tick === 'code' && shape.items >= 2
      && shape.code === 'const x = 1' && shape.href === 'https://example.com/' && shape.rows === 0,
    `the blocks arrive as elements, got ${JSON.stringify(shape)}`,
  )
  /* **A code block copies its own text.** The clipboard is caught rather than
     read, because the page's copy goes through `navigator.clipboard` first and a
     headless Chrome may refuse a read; what is asserted is the text it was handed. */
  await page.hover('#fvsrc .md .md-codebox')
  const copied = await page.evaluate(async () => {
    /** @type {string[]} */
    const got = []
    const was = navigator.clipboard.writeText
    navigator.clipboard.writeText = async (t) => { got.push(t) }
    document.querySelector('#fvsrc .md .md-copy')?.dispatchEvent(new MouseEvent('click', { bubbles: true }))
    await new Promise((r) => setTimeout(r, 50))
    navigator.clipboard.writeText = was
    return got
  })
  check(JSON.stringify(copied) === '["const x = 1"]', `a code block's Copy hands over exactly its code, got ${JSON.stringify(copied)}`)

  /* The two the painter got wrong, asserted on the shape rather than the text:
     a quote keeps both of its paragraphs, and an indented item is a list inside
     a list rather than a sibling. */
  const nesting = await page.$eval('#fvsrc .md', (m) => ({
    quoted: m.querySelectorAll('.md-quote .md-p').length,
    deep: m.querySelectorAll('.md-list .md-list .md-list .md-li').length,
  }))
  check(
    nesting.quoted === 2 && nesting.deep === 1,
    `a quote keeps every block and a list nests, got ${JSON.stringify(nesting)}`,
  )
  /* **Scrolling must not change the mode**, which is what it did: the band is
     rebuilt as the pane scrolls, and a rebuild over the markdown page replaced it
     with rows. Reported as "scrolling toggled it back to source", and it is the
     one assertion here that fails on the code as it was. */
  await page.$eval('#fvsrc', (m) => { m.scrollTop = m.scrollHeight })
  await page.waitForTimeout(300)
  check(
    await page.$$eval('#fvsrc .md', (m) => m.length) === 1
      && await page.$$eval('#fvsrc .fnrow', (r) => r.length) === 0,
    'and scrolling it leaves it rendered',
  )

  // And the toggle puts the source back, at which point it is lines again.
  await page.$eval('#fvmode', (b) => b.click())
  check(
    await page.$$eval('#fvsrc .fnrow', (rs) => rs.length) > 0
      && await page.$$eval('#fvsrc .md', (m) => m.length) === 0,
    'and the toggle puts the file back as it is written',
  )

  /* --- and MOD F finds inside the file on screen ------------------------------ */

  /* **The one search the workspace search cannot do.** `/api/search` lists files;
     asked about the file already open it answers with an index of one and takes
     the pane away to show it. And the browser's own find is no answer either —
     this viewer draws a band of 320 rows with spacers standing in for the rest,
     so Chrome's find sees the band and reports a file that is mostly not there.
     Which is why the count below is asserted rather than the highlight: the
     number is the thing nothing else in this app can produce.

     Rendered first, because a query is a reason to show the source: a markdown
     page has no line to point at, so finding something in it has to put the
     lines back. */
  await page.$eval('#fvmode', (b) => b.click())
  await page.waitForFunction(() => document.querySelectorAll('#fvsrc .md').length === 1,
    null, { timeout: 5000 })
  await page.keyboard.press(chord('KeyF'))
  await page.waitForSelector('#fvseek:not([hidden])', { timeout: 5000 })
  await page.fill('#fvseekq', 'More')
  const found = await page.waitForFunction(
    () => document.getElementById('fvseekn')?.textContent === '1 of 60',
    null, { timeout: 5000 }).then(() => true).catch(() => false)
  check(found, 'a query counts every match in the file')
  /* The button, not the rows: `seek` paints lines whatever the mode says, so a
     flip that drew them without recording them passed a check on the rows — and
     left the *next* file opening rendered when it had been asked for as source.
     The label is what says which mode the pane believes it is in. */
  check(
    await page.$$eval('#fvsrc .fnrow', (rs) => rs.length) > 0
      && await page.$eval('#fvmode', (b) => b.textContent) === 'Rendered',
    'and finding in a rendered page puts the lines back, which is where a match is',
  )
  check(
    (await page.$eval('#fvsrc .fnrow.on', (r) => r.textContent) ?? '').includes('More'),
    'the first match is the lit row',
  )
  // Enter steps forward, Shift Enter back, and both ends wrap.
  await page.keyboard.press('Enter')
  check(await page.$eval('#fvseekn', (n) => n.textContent) === '2 of 60', 'Enter goes to the next')
  await page.keyboard.press('Shift+Enter')
  await page.keyboard.press('Shift+Enter')
  check(await page.$eval('#fvseekn', (n) => n.textContent) === '60 of 60', 'and back off the top wraps')
  check(
    await page.$$eval('#fvsrc .ruler .rm.hit', (ms) => ms.length) > 0,
    'the ruler beside the scrollbar marks them',
  )
  /* Case is ignored unless Aa is on, the daemon's own rule, whatever case the
     query is written in. Two find boxes in one app that disagree about this is a
     difference nobody can see. */
  await page.fill('#fvseekq', 'title')
  check(
    await page.$eval('#fvseekn', (n) => n.textContent) === '1 of 1',
    'a lower-case query ignores case',
  )
  await page.fill('#fvseekq', 'TITLE')
  check(
    await page.$eval('#fvseekn', (n) => n.textContent) === '1 of 1',
    'and so does an upper-case one',
  )
  /* The case toggle, which is the finder's with the same default: the one way to
     hold a query to the case you typed. */
  await page.fill('#fvseekq', 'more')
  check(
    await page.$eval('#fvseekn', (n) => n.textContent) === '1 of 60',
    'a lower-case query finds the capitalised word',
  )
  await page.$eval('#fvseekcase', (b) => b.click())
  check(
    await page.$eval('#fvseekn', (n) => n.textContent) === 'no matches',
    'and Aa holds it to the case you typed',
  )
  await page.$eval('#fvseekcase', (b) => b.click())

  // The `.*` toggle, which is also the whole-word search: `\bx\b`.
  await page.fill('#fvseekq', '^## Mo')
  check(
    await page.$eval('#fvseekn', (n) => n.textContent) === 'no matches',
    'a query is a literal until the toggle says otherwise',
  )
  await page.$eval('#fvseekre', (b) => b.click())
  check(
    await page.$eval('#fvseekn', (n) => n.textContent) === '1 of 60',
    'and the toggle makes the same query a pattern',
  )
  await page.fill('#fvseekq', '[')
  check(
    await page.$eval('#fvseekn', (n) => n.textContent) === 'bad pattern',
    'a pattern that does not compile is a sentence in the box, not a thrown error',
  )
  await page.$eval('#fvseekre', (b) => b.click())
  /* **Escape dismisses the topmost thing**, and while the bar is up that is the
     bar. It used to be the pane, which is one press too far: closing a file to
     get out of its find box loses where you were in it. */
  await page.keyboard.press('Escape')
  check(
    await page.$eval('#fvseek', (b) => b.hidden) === true
      && await page.$$eval('#fvoverlay.on', (o) => o.length) === 1,
    'Escape puts the bar away and leaves the file open',
  )

  /* **And the numbers follow the buffer when it scrolls.** The gutter draws only
     the lines in view, so the number on a row is the band's offset plus its index
     — drop the offset and every file still reads 1, 2, 3 until somebody scrolls.
     This is the one file long enough here to scroll. */
  await page.$eval('#fvedit', (b) => b.click())
  await page.waitForSelector('#fvsrc .editarea', { timeout: 5000 })
  /* Scrolled and then given two frames: the gutter repaints on a
     `requestAnimationFrame`, so reading it in the same tick reads the paint from
     before the scroll — which passed this check for the wrong reason once. */
  await page.evaluate(() => new Promise((done) => {
    const ta = /** @type {HTMLTextAreaElement} */ (document.querySelector('#fvsrc .editarea'))
    ta.scrollTop = 1200
    requestAnimationFrame(() => requestAnimationFrame(() => done(null)))
  }))
  const band = await page.evaluate(() => {
    const ta = /** @type {HTMLTextAreaElement} */ (document.querySelector('#fvsrc .editarea'))
    const lh = parseFloat(getComputedStyle(ta).lineHeight)
    const top = parseFloat(getComputedStyle(ta).paddingTop)
    return {
      want: Math.floor((ta.scrollTop - top) / lh) + 1,
      got: document.querySelector('#fvsrc .editnums-in > div')?.dataset.n,
      scrollTop: ta.scrollTop, lh, top, lines: ta.value.split('\n').length,
      rows: document.querySelectorAll('#fvsrc .editnums-in > div').length,
    }
  })
  check(Number(band.got) > 1, `the numbers follow the band when the buffer is scrolled, got ${band.got}`)
  check(String(band.want) === band.got,
    `and name the line the buffer is actually showing, got ${JSON.stringify(band)}`)
  /* --- and the same bar replaces, once a buffer is open ---------------------- */

  /* **Replace is the editor's half of the find bar**, so it appears with the
     buffer and not before: a file being read has nothing to write to, and a
     Replace button over it is a refusal waiting to happen. */
  await page.keyboard.press(chord('KeyF'))
  await page.waitForSelector('#fvseek:not([hidden])', { timeout: 5000 })
  check(
    await page.$eval('#fvseekr', (b) => b.hidden) === false
      && await page.$eval('#fvseekall', (b) => b.hidden) === false,
    'the replace box is there while a buffer is open',
  )
  const countIn = (/** @type {string} */ word) => page.$eval('#fvsrc .editarea',
    (ta, w) => ta.value.split(w).length - 1, word)
  const bufWas = await page.$eval('#fvsrc .editarea', (ta) => ta.value)
  const proseWas = await countIn('prose')
  await page.fill('#fvseekq', 'prose')
  /* **The hit you are on is marked in the buffer**, under the text. The textarea's
     own selection is all that marked it, and with the keyboard in the find box
     WebKit draws that faintly or not at all. */
  const curMark = await page.waitForSelector('#fvsrc .editmarks .mk.cur', { timeout: 5000 })
    .then((m) => m.textContent()).catch(() => null)
  check(curMark === 'prose', `the current hit is marked in the buffer, got ${curMark}`)
  await page.fill('#fvseekr', 'verse')
  await page.$eval('#fvseekdo', (b) => b.click())
  check(
    await countIn('verse') === 1 && await countIn('prose') === proseWas - 1,
    'Replace writes the match you are on and leaves the rest',
  )
  await page.$eval('#fvseekall', (b) => b.click())
  check(
    await countIn('prose') === 0 && await countIn('verse') === proseWas,
    'and All writes every one of them',
  )
  /* **One undo puts the whole of All back**, which is why it is one edit through
     the browser's own insert rather than a loop of them. `execCommand` is
     deprecated and still the only way into a textarea's undo stack. */
  await page.$eval('#fvsrc .editarea', (ta) => ta.focus())
  await page.keyboard.press(nativeChord('KeyZ'))
  /* Waited rather than read: the undo lands on the textarea's own event loop, and
     a runner under load is where that shows. The counts go in the message, since
     a failure here is either "nothing happened" or "the wrong amount did". */
  const undone = await page.waitForFunction(
    (want) => (/** @type {HTMLTextAreaElement} */ (document.querySelector('#fvsrc .editarea')))
      .value.split('prose').length - 1 === want,
    proseWas - 1, { timeout: 5000 }).then(() => true).catch(() => false)
  check(undone,
    `and one undo takes All back off, got ${await countIn('prose')} of ${proseWas - 1}`)
  // Put the buffer back, so cancelling below is not asked about unsaved typing.
  await page.evaluate(async (v) => {
    const ta = /** @type {HTMLTextAreaElement} */ (document.querySelector('#fvsrc .editarea'))
    ta.value = v
    const ed = await import('/js/editor.js')
    ed.state.dirty = false
  }, bufWas)
  await page.keyboard.press('Escape')

  await page.$eval('#fvedit', (b) => b.click())
  await page.waitForFunction(() => !document.querySelector('#fvsrc .editarea'),
    null, { timeout: 5000 })

  await page.keyboard.press('Escape')
  check(
    await page.$$eval('#fvoverlay.on', (o) => o.length) === 0,
    'and the next Escape closes the file',
  )

  /* --- and an html file runs in a sandbox ------------------------------------ */

  /* **What only a browser can say**: that the page's own scripts run, that its
     relative CSS and module script load through the preview route, and that the
     same scripts can reach neither this page's token nor the daemon's API. The
     route's rules are `preview.rs`'s test and flow 36; this is the frame. The
     script writes what it got into its own title, which is the one thing a
     cross-origin frame hands back without being asked to. */
  fs.writeFileSync(path.join(tree, 'demo.html'),
    '<link rel="stylesheet" href="demo.css"><p id="p">hi</p><script type="module" src="demo.js"></script>')
  fs.writeFileSync(path.join(tree, 'demo.css'), '#p { color: rgb(255, 0, 0) }')
  fs.writeFileSync(path.join(tree, 'demo.js'), [
    'const out = { ran: true }',
    "try { out.token = typeof parent.__ORCH__ } catch { out.token = 'blocked' }",
    "try { out.api = (await fetch(location.origin + '/api/state')).status } catch { out.api = 'blocked' }",
    "out.css = getComputedStyle(document.getElementById('p')).color",
    'document.title = JSON.stringify(out)',
  ].join('\n'))
  await focusTerm()
  await page.keyboard.type("printf 'see dem%s.html now\\n' o")
  await page.keyboard.press('Enter')
  const htmlAt = await pointAt('see demo.html now', 4, 13)
  await hoverLink(htmlAt)
  await page.mouse.click(htmlAt.x, htmlAt.y)
  await page.waitForFunction(
    () => document.getElementById('fvpath')?.textContent === 'demo.html', null, { timeout: 5000 })
  /* The mode is remembered across files and the step above left it on source, so
     the button is what says which mode this is: it offers the one not showing. */
  check(
    await page.$eval('#fvmode', (b) => b.textContent) === 'Preview',
    'the toggle names the preview for an html file',
  )
  await page.$eval('#fvmode', (b) => b.click())
  const framed = await page.waitForSelector('#fvsrc iframe.preview', { timeout: 5000 })
    .then(() => true).catch(() => false)
  check(framed, 'an html file opens as a preview, not as lines')
  check(
    await page.$eval('#fvsrc iframe.preview', (f) => f.getAttribute('sandbox')).catch(() => null)
      === 'allow-scripts',
    'and the frame is sandboxed with scripts and nothing else',
  )
  /** @type {any} */
  let ran = null
  for (let i = 0; i < 50 && !ran; i++) {
    const frame = page.frames().find((f) => f.url().includes('/preview/'))
    const title = frame ? await frame.evaluate(() => document.title).catch(() => '') : ''
    try { ran = JSON.parse(title) } catch { await page.waitForTimeout(100) }
  }
  check(ran?.ran === true, `the page's module script runs, got ${JSON.stringify(ran)}`)
  check(ran?.css === 'rgb(255, 0, 0)', `its relative stylesheet loads, got ${ran?.css}`)
  check(ran?.token === 'blocked', `its script cannot reach this page's token, got ${ran?.token}`)
  check(ran != null && ran.api !== 200, `nor read the daemon's API, got ${ran?.api}`)
  await page.keyboard.press('Escape')

  /* --- and the finder hands a file to that pane ------------------------------ */

  /* **The index is for finding and the file pane is for reading.** Below an index
     the file gets two thirds of the height and no markdown mode, so the finder
     needs a way out to the pane that has both — on `Enter`, which the overlay
     contract gives to whatever is open, and on a button for the people who do not
     know that. */
  await page.keyboard.press(chord('Shift+KeyF'))
  await page.waitForSelector('#fnoverlay.on', { timeout: 5000 })
  await page.fill('#fnq', 'frobnicate')
  await page.waitForFunction(
    () => !!document.querySelector('#fnhits .fnhit .fnsnip'), null, { timeout: 5000 })
  await page.$eval('#fnopen', (b) => b.click())
  const handed = await page.waitForFunction(
    () => document.getElementById('fvpath')?.textContent === 'haystack.txt',
    null, { timeout: 5000 }).then(() => true).catch(() => false)
  check(handed, 'the finder hands its file to the file pane')
  /* The line this file now holds: the editor section above wrote through it, and
     asserting the original text here would be asserting a stale read. */
  const onLine = await page.$eval('#fvsrc .fnrow.on', (r) => r.textContent)
  check(onLine?.includes('frobnicate') === true, `at the line the index was on, got ${onLine}`)
  /* And closing it leaves the search where it was, which is the whole reason
     these are two overlays. */
  await page.keyboard.press('Escape')
  check(
    await page.$$eval('#fnoverlay.on', (o) => o.length) === 1
      && await page.$eval('#fnq', (q) => q.value) === 'frobnicate',
    'and closing it puts you back in the search you had',
  )
  await page.keyboard.press('Escape')

  /* **Picking a shell's tab gives that shell the keyboard.** A second shell, made
     through the API so it does not take the selection: a click on the selected
     tab folds the drawer instead. */
  const { process: spareShell } = await t.api('POST', `/api/workspace/${ws}/shell`)
  await page.waitForSelector(`#dtabs .dtab[data-key="${spareShell}"][aria-selected="false"]`, { timeout: 15_000 })
  await page.evaluate(() => /** @type {HTMLElement} */ (document.activeElement)?.blur())
  await page.click(`#dtabs .dtab[data-key="${spareShell}"]`)
  const typedInto = await page.waitForFunction(() => {
    const a = document.activeElement
    return !!a && a.classList.contains('xterm-helper-textarea')
      && !!a.closest('#drawerbody .termhost:not([hidden])')
  }, null, { timeout: 5000 }).then(() => true).catch(() => false)
  check(typedInto, 'clicking a shell tab puts the cursor in that shell')

  /* **⌘W closes what has the keyboard, and only that.** The macOS menu evals
     `orchClose`; Tauri's own item closed the window and the app with it. Called
     here rather than through a menu, which no runner can click. Focus off every
     pane first: there it must stop nothing. */
  await page.evaluate(() => /** @type {HTMLElement} */ (document.activeElement)?.blur())
  await page.evaluate(() => window.orchClose())
  await page.waitForTimeout(500)
  const stillThere = await page.$$eval(`#dtabs .dtab[data-key="${spareShell}"]`, (x) => x.length) === 1
    && (await t.state()).sessions.find((/** @type {any} */ x) => x.id === session)?.alive === true
  check(stillThere, 'Cmd+W with no pane focused closes nothing')
  // The textarea, not the tab: the tab is selected, and a click on it folds the drawer.
  await focusTerm()
  await page.evaluate(() => window.orchClose())
  const closed = await page.waitForFunction(
    (key) => !document.querySelector(`#dtabs .dtab[data-key="${key}"]`),
    spareShell, { timeout: 10_000 }).then(() => true).catch(() => false)
  check(closed, 'and with a drawer shell focused, it closes that shell')
  await t.api('POST', `/api/process/${spareShell}/close`).catch(() => {})

  /* --- a `! command` in a shell pane goes to a new shell, typed and not run - */

  /* A session's pane runs it in that session instead (app.js); a shell pane has
     no session to run it in, so this is the shell path. */

  /* **Typed, not run, and that is the half worth a browser.** The click is a plain
     click on a line of output, so a command that ran on it would run whatever an
     agent printed. The backticks are printed as `\x60`, so the echoed command line
     never matches and the row found is the output. */
  await focusTerm()
  await page.keyboard.type("printf 'run \\x60! echo typed-%s\\x60 now\\n' in")
  await page.keyboard.press('Enter')
  const shellsOf = async () => ((await t.state()).workspaces
    .find((/** @type {any} */ w) => w.id === ws)?.processes ?? [])
    .filter((/** @type {any} */ p) => p.kind.kind === 'shell').map((/** @type {any} */ p) => p.id)
  const shellsBefore = await shellsOf()
  const cmdAt = await pointAt('run `! echo typed-in` now', 8, 15)
  await hoverLink(cmdAt)
  await page.mouse.click(cmdAt.x, cmdAt.y)
  let typedShell = null
  for (let i = 0; i < 40 && !typedShell; i++) {
    typedShell = (await shellsOf()).find((id) => !shellsBefore.includes(id)) ?? null
    if (!typedShell) await page.waitForTimeout(250)
  }
  check(!!typedShell, 'a click on a `! command` opens a new shell in the drawer')
  const rowsNow = () => page.$$eval('#drawerbody .termhost:not([hidden]) .xterm-rows > *',
    (rs) => rs.map((r) => (r.textContent ?? '').trim()))
  const typedLine = await page.waitForFunction(() => [...document.querySelectorAll(
    '#drawerbody .termhost:not([hidden]) .xterm-rows > *')].some((r) => (r.textContent ?? '').includes('echo typed-in')),
  null, { timeout: 10_000 }).then(() => true).catch(() => false)
  check(typedLine, 'with the command typed on its prompt line')
  await page.waitForTimeout(800)
  check(!(await rowsNow()).includes('typed-in'), 'and not run: no output under it')
  if (typedShell) await t.api('POST', `/api/process/${typedShell}/close`).catch(() => {})
  // A line break is Enter, so the daemon refuses one rather than run it.
  const refusedNewline = await t.api('POST', `/api/workspace/${ws}/shell`, { input: 'echo a\necho b' })
    .then(() => false, (e) => /line break/.test(e.message))
  check(refusedNewline, 'a command with a line break in it is refused, not typed')

  /* --- a folder outside every workspace opens in the file manager (#56) ------- */

  /* An agent leaves its work in a temporary folder and prints the path. The folder
     is underlined and its menu offers the file manager; a *file* out there is
     not, because only a folder may be opened from a printed path. Nothing is
     pressed: on a desktop that would open a real file manager window. */
  // Short and straight under `/tmp`, not `os.tmpdir()`: a long path wraps, and a
  // row then holds only part of the line this looks for.
  const outside = fs.mkdtempSync(path.join(fs.realpathSync('/tmp'), 'orchd-r-'))
  fs.writeFileSync(path.join(outside, 'report.txt'), 'r\n')
  /* **A shell of its own**, opened through the API and then picked by its tab,
     the way the spare-shell case does it: the one the case above typed into is
     closed, and the drawer's remaining terminal did not take typed keys. */
  const { process: folderShell } = await t.api('POST', `/api/workspace/${ws}/shell`)
  await page.waitForSelector(`#dtabs .dtab[data-key="${folderShell}"]`, { timeout: 15_000 })
  if (!await page.$(`#dtabs .dtab[data-key="${folderShell}"][aria-selected="true"]`)) {
    await page.click(`#dtabs .dtab[data-key="${folderShell}"]`)
  }
  await page.waitForFunction(() => {
    const rows = document.querySelector('#drawerbody .termhost:not([hidden]) .xterm-rows')
    // Any text, not a `$`: that is bash's prompt, and zsh prints none.
    return !!rows && [...rows.children].some((r) => (r.textContent ?? '').trim().length > 0)
  }, null, { timeout: 15_000 })
  await focusTerm()
  await page.keyboard.type(`printf 'left in %s now\\n' ${outside}`)
  await page.keyboard.press('Enter')
  const folderAt = await pointAt(`left in ${outside} now`, 9, 9 + outside.length)
  const folderLinked = await hoverLink(folderAt).then(() => true, () => false)
  check(folderLinked, 'a folder outside every workspace is underlined')
  if (folderLinked) {
    await page.mouse.click(folderAt.x, folderAt.y, { button: 'right' })
    const items = await page.waitForSelector('#ctxmenu:not([hidden]) button', { timeout: 5000 })
      .then(() => page.$$eval('#ctxmenu > .ctxmenu-item', (bs) => bs.map((b) => b.textContent)), () => [])
    check(items.length === 2 && /Finder|file manager/.test(items[0] ?? '') && items[1] === 'Copy path',
      `and its menu opens it in the file manager or copies it, got ${JSON.stringify(items)}`)
    await page.keyboard.press('Escape')
    /* And the right-click opened nothing by itself. xterm activates a link on any
       button, so it used to hand the folder to the file manager under the menu:
       a real window on the desktop of whoever ran this. */
    await page.waitForTimeout(500)
    check(!t.log().includes(`handed the folder ${outside}`),
      'the right-click only opens the menu, never the folder')
  }
  const fileOut = path.join(outside, 'report.txt')
  await focusTerm()
  await page.keyboard.type(`printf 'wrote %s too\\n' ${fileOut}`)
  await page.keyboard.press('Enter')
  const fileAt = await pointAt(`wrote ${fileOut} too`, 6, 6 + fileOut.length)
  /* **And a file out there opens read-only in the viewer**: a plan an agent left
     outside every workspace and printed. Read by the daemon (`/api/outside/file`),
     with the editor shut, because it writes to a workspace. */
  const fileLinked = await hoverLink(fileAt).then(() => true, () => false)
  check(fileLinked, 'a file outside every workspace is underlined')
  if (fileLinked) {
    await page.mouse.click(fileAt.x, fileAt.y)
    const shown = await page.waitForFunction((want) => {
      if (document.getElementById('fvpath')?.textContent !== want) return null
      return { readOnly: !!document.getElementById('fvedit')?.hidden }
    }, fileOut, { timeout: 5000 }).then((h) => h.jsonValue()).catch(() => null)
    check(!!shown && shown.readOnly, `and a click shows it read-only, got ${JSON.stringify(shown)}`)
    await page.click('#fvclose').catch(() => {})
  }
  /* **And one with a space in a folder**, which is every file under the macOS
     config dir. The matcher offers the pieces and the whole, and the daemon's
     answer picks the whole. */
  const spacedOut = path.join(outside, 'My Docs/p/r.txt')
  fs.mkdirSync(path.dirname(spacedOut), { recursive: true })
  fs.writeFileSync(spacedOut, 'r\n')
  await focusTerm()
  await page.keyboard.type(`printf 'saw %s too\\n' '${spacedOut}'`)
  await page.keyboard.press('Enter')
  // The piece before the space, which alone is a file that is not there.
  const spacedAt = await pointAt(`saw ${spacedOut} too`, 4, 4 + spacedOut.indexOf(' '))
  const spacedLinked = await hoverLink(spacedAt).then(() => true, () => false)
  check(spacedLinked, 'a path with a space in a folder is underlined')
  if (spacedLinked) {
    await page.mouse.click(spacedAt.x, spacedAt.y)
    const shown = await page.waitForFunction((want) => document.getElementById('fvpath')?.textContent === want,
      spacedOut, { timeout: 5000 }).then(() => true, () => false)
    check(shown, 'and a click opens the whole path')
    await page.click('#fvclose').catch(() => {})
  }
  fs.rmSync(outside, { recursive: true, force: true })
  await t.api('POST', `/api/process/${folderShell}/close`).catch(() => {})

  await t.api('POST', `/api/process/${shell}/close`)
  await page.waitForFunction((id) => !document.querySelector(`#rail .sess[data-id="${id}"] .sess-proc`),
    session, { timeout: 10_000 })
    .then(() => check(true, 'and leaves the row once every shell is closed'),
      () => check(false, 'and leaves the row once every shell is closed'))

  /* --- in an agent pane, a row with a path on it never reaches the agent ------ */

  /* **Two ways a click still reached Claude Code**: beside the path on its row,
     and on the path itself before the file list had answered and the underline
     was there. So an agent pane takes the whole row, and decides at the press.
     The fake agent's `mouse` turns reporting on and logs each report. A word on
     a row without a path is what proves reporting was on. The press on the path
     is dispatched in the same task as the move, so the provider's answer, which
     waits on a fetch, cannot have landed: `over` is null by construction. Its
     own session, because the fake stays raw for the rest of its life. */
  const { session: mouser } = await t.api('POST', '/api/worktree', { name: 'mouser' })
  await t.settled(mouser)
  fs.writeFileSync(path.join((await t.session(mouser)).cwd, 'deep.txt'), 'one\ntwo is the line\nthree\n')
  await page.waitForSelector(`#rail .sess[data-id="${mouser}"]`, { timeout: 5000 })
  await page.click(`#rail .sess[data-id="${mouser}"]`)
  const agentLog = path.join(path.dirname(reported), 'agent')
  const spacedDir = fs.mkdtempSync(path.join(fs.realpathSync('/tmp'), 'orchd-s-'))
  const wrappedPath = path.join(spacedDir, 'My Docs/plans/report.txt')
  fs.mkdirSync(path.dirname(wrappedPath), { recursive: true })
  fs.writeFileSync(wrappedPath, 'r\n')
  fs.writeFileSync(`${agentLog}.path`, wrappedPath)
  /* Typed until the fake has made its log: the fake prints nothing at start, so
     there is no prompt to wait for, and a line typed before the socket is up is
     lost. */
  for (let tries = 0; tries < 20 && !fs.existsSync(agentLog); tries++) {
    await page.$eval('#termwrap .termhost:not([hidden]) .xterm-helper-textarea',
      (t) => /** @type {HTMLTextAreaElement} */ (t).focus()).catch(() => {})
    await page.keyboard.type(`mouse ${agentLog}`)
    await page.keyboard.press('Enter')
    await page.waitForTimeout(500)
  }
  /** The middle of a cell of the agent pane, 1-based, by the arithmetic
   *  `cellUnder` in term.js uses. */
  const [paneRows, paneCols] = fs.readFileSync(`${agentLog}.size`, 'utf8').split(' ').map(Number)
  await page.waitForTimeout(500)
  const cellOf = (/** @type {number} */ row, /** @type {number} */ col) => page.$eval(
    '#termwrap .termhost:not([hidden]) .xterm-screen', (el, [r, c, rows, cols]) => {
      const box = el.getBoundingClientRect()
      return { x: box.left + (c - 0.5) * box.width / cols, y: box.top + (r - 0.5) * box.height / rows }
    }, [row, col, paneRows, paneCols])
  // `plain words only` on the first row, `Changed deep.txt:2 in place` on the second.
  const rowed = { plain: await cellOf(1, 3), beside: await cellOf(2, 25), path: await cellOf(2, 11) }
  const agentSent = () => (fs.existsSync(agentLog) ? fs.readFileSync(agentLog, 'utf8').length : -1)
  await page.mouse.move(rowed.plain.x, rowed.plain.y)
  await page.mouse.click(rowed.plain.x, rowed.plain.y)
  /* Until the release is in as well: it is a report of its own, and one that lands
     after the count would be charged to the click beside the path. */
  for (let tries = 0; tries < 20 && !fs.readFileSync(agentLog, 'utf8').endsWith('m'); tries++) {
    await page.waitForTimeout(150)
  }
  const plainSent = agentSent()
  await page.waitForTimeout(600)
  await page.mouse.move(rowed.beside.x, rowed.beside.y)
  await page.mouse.click(rowed.beside.x, rowed.beside.y)
  await page.waitForTimeout(600)
  const besideSent = agentSent() - plainSent
  const besideOpened = await page.$eval('#fvoverlay', (o) => o.classList.contains('on')).catch(() => false)
  // Only for the message: which file it was, and whether the pane still has the size the cells came from.
  const besideSaw = await page.evaluate(async (id) => {
    const core = await import('/js/core.js')
    const entry = [...core.terms].find(([key]) => key.endsWith(`session:${id}`))?.[1]
    return { file: document.getElementById('fvpath')?.textContent, rows: entry?.term.rows, cols: entry?.term.cols }
  }, mouser)
  await page.mouse.move(rowed.path.x, rowed.path.y + 120)
  await page.waitForTimeout(600)
  await page.evaluate(({ x, y }) => {
    const at = document.elementFromPoint(x, y)
    const opts = { bubbles: true, cancelable: true, composed: true, clientX: x, clientY: y, button: 0, view: window }
    at?.dispatchEvent(new MouseEvent('mousemove', opts))
    at?.dispatchEvent(new MouseEvent('mousedown', { ...opts, buttons: 1 }))
    at?.dispatchEvent(new MouseEvent('mouseup', opts))
  }, rowed.path)
  const earlyOpened = await page.waitForFunction(
    () => !!document.querySelector('#fvoverlay.on') && document.getElementById('fvpath')?.textContent === 'deep.txt',
    null, { timeout: 5000 }).then(() => true).catch(() => false)
  await page.waitForTimeout(300)
  const earlySent = agentSent() - plainSent - besideSent
  check(plainSent > 0 && besideSent === 0 && !besideOpened && earlyOpened && earlySent === 0,
    `an agent row with a path is ours, beside the path and before the underline, got ${JSON.stringify({ plainSent, besideSent, besideOpened, earlyOpened, earlySent, besideSaw, paneRows, paneCols })}`)
  await page.keyboard.press('Escape')
  await page.waitForFunction(() => !document.querySelector('#fvoverlay.on'), null, { timeout: 5000 }).catch(() => {})

  /* **A path wrapped at its space opens whole**, from the row it carries on to. */
  const beforeWrapped = agentSent()
  const wrappedAt = await cellOf(4, 6)
  await page.waitForTimeout(600)
  await page.mouse.move(wrappedAt.x, wrappedAt.y)
  await page.mouse.click(wrappedAt.x, wrappedAt.y)
  const wrappedOpened = await page.waitForFunction((want) => !!document.querySelector('#fvoverlay.on')
    && document.getElementById('fvpath')?.textContent === want, wrappedPath, { timeout: 5000 })
    .then(() => true, () => false)
  check(wrappedOpened && agentSent() === beforeWrapped,
    'an agent path wrapped at the space in it opens whole, and the agent sees no click')
  /* **Escape closes the file though the terminal under it still has the focus.** A
     browser takes the focus from a hidden field a frame or two later, so an Escape
     right after the open went to the agent as an interrupt. Focused and pressed in
     one task, so no frame can come between. */
  await page.evaluate(() => {
    const field = document.querySelector('#termwrap .termhost:not([hidden]) .xterm-helper-textarea')
    document.body.classList.remove('agentsplit')
    if (field instanceof HTMLElement) field.focus()
    document.body.classList.add('agentsplit')
    field?.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', code: 'Escape', keyCode: 27, bubbles: true, cancelable: true }))
  })
  const escClosed = await page.waitForFunction(() => !document.querySelector('#fvoverlay.on'), null, { timeout: 5000 })
    .then(() => true, () => false)
  check(escClosed, 'Escape right after a file opens closes it, with the focus still in the hidden terminal')
  if (!escClosed) await page.keyboard.press('Escape')
  fs.rmSync(spacedDir, { recursive: true, force: true })

  /* **A `! command` mid-sentence ends where its colour does**, over a wrap too.
     The click runs it, so what is sent is the whole assertion: the prose behind
     it must not go along. Caught at the route, so nothing runs. */
  /** @type {string[]} */
  const ranCommands = []
  await page.route(`**/api/session/${mouser}/tell`, (r) => {
    ranCommands.push(r.request().postDataJSON()?.text)
    return r.fulfill({ json: {} })
  })
  for (const [row, col] of [[7, 5], [6, paneCols - 8]]) {
    const at = await cellOf(row, col)
    await page.mouse.move(at.x, at.y)
    await page.waitForTimeout(600)
    await page.mouse.click(at.x, at.y)
    await page.waitForTimeout(300)
  }
  await page.unroute(`**/api/session/${mouser}/tell`)
  check(ranCommands.length === 2 && ranCommands.every((c) => c === '! open out/clip.mp4 --args'),
    `a coloured ! command in a sentence runs whole and without the prose, from either row, got ${JSON.stringify(ranCommands)}`)

  /* **A drag from that row selects**, because those are the rows people copy
     from, and the selection is the pane's own: the agent still sees nothing, so
     it has no press on a path to answer with a pane of its own. */
  const beforeDrag = agentSent()
  await page.waitForTimeout(600)
  await page.mouse.move(rowed.path.x, rowed.path.y)
  await page.waitForTimeout(300)
  await page.mouse.down()
  await page.mouse.move(rowed.beside.x, rowed.beside.y, { steps: 6 })
  await page.mouse.up()
  await page.waitForTimeout(600)
  const dragSent = agentSent() - beforeDrag
  const dragOpened = await page.$eval('#fvoverlay', (o) => o.classList.contains('on')).catch(() => false)
  const dragPicked = await page.evaluate(async (id) => {
    const core = await import('/js/core.js')
    for (const [key, entry] of core.terms) if (key.endsWith(`session:${id}`)) return entry.term.getSelection()
    return null
  }, mouser)
  check(dragSent === 0 && !dragOpened && /p\.txt:2 in/.test(dragPicked ?? ''),
    `a drag that starts on an agent row with a path selects it and the agent sees nothing, got ${JSON.stringify({ dragSent, dragOpened, dragPicked })}`)
  if (dragOpened) await page.keyboard.press('Escape')
  await page.click(`#rail .sess[data-id="${session}"]`)

  /* --- sleep from a row's menu ------------------------------------------------ */

  /* The menu item is the daemon's `sleep::now` behind a greyed rule: a session
     idle at its prompt goes, and the row says so with the moon. */
  {
    const { session: sleeper } = await t.api('POST', '/api/worktree', { name: 'sleeper' })
    await t.settled(sleeper)
    /* **The page's snapshot, not the daemon's.** The menu greys sleep from what
       the page holds, which can be a snapshot behind `settled`: a slow runner
       right-clicked a row that still read as starting. */
    await until('the page to see the session at its prompt', () => page.evaluate(async (id) => {
      const s = (await import('/js/core.js')).snap.sessions.find((x) => x.id === id)
      return !!s && s.state.state === 'your_turn' && s.has_transcript
    }, sleeper), { timeout: 15_000 }).catch(() => {})
    await page.click(`#rail .sess[data-id="${sleeper}"]`, { button: 'right' })
    const item = page.locator('#ctxmenu:not([hidden]) button', { hasText: /^sleep$/ })
    const offered = await item.waitFor({ timeout: 5000 }).then(() => item.isEnabled(), () => false)
    const seen = await page.evaluate(async (id) => {
      const s = (await import('/js/core.js')).snap.sessions.find((x) => x.id === id)
      return s ? { state: s.state, transcript: s.has_transcript, alive: s.alive, pass: s.pass } : null
    }, sleeper)
    check(offered, `a session idle at its prompt offers sleep in its row menu, the page saw ${JSON.stringify(seen)}`)
    if (offered) await item.click()
    else await page.keyboard.press('Escape')
    const slept = await until('the row to sleep', async () => (await t.session(sleeper))?.asleep === true)
      .then(() => true, () => false)
    check(slept, 'and choosing it puts the session to sleep')
    const moon = await page.waitForFunction((id) => document.querySelector(`#rail .sess[data-id="${id}"] .sess-state`)
      ?.textContent === 'sleeping', sleeper, { timeout: 5000 }).then(() => true, () => false)
    check(moon, 'and the row says sleeping')
    await page.click(`#rail .sess[data-id="${sleeper}"]`, { button: 'right' })
    const again = await item.waitFor({ timeout: 5000 }).then(() => item.isEnabled(), () => true)
    check(!again, 'and a sleeping row offers no second sleep')
    // Close is offered, though: a sleeper you are done with goes to the archive.
    const close = page.locator('#ctxmenu:not([hidden]) button', { hasText: /^close$/ })
    const closable = await close.waitFor({ timeout: 5000 }).then(() => close.isEnabled(), () => false)
    check(closable, 'and a sleeping row offers close')
    if (closable) await close.click()
    else await page.keyboard.press('Escape')
    const archived = await until('the sleeper to be archived', async () => {
      const s = await t.session(sleeper)
      return !!s && !s.asleep && !s.killed
    }).then(() => true, () => false)
    check(archived, 'and closing it puts it in the archive, owed no resume')
  }

  /* --- the mouse's back and forward buttons walk the sessions --------------- */

  /* Dispatched, like the find overlay's back above, and for the same reason:
     whether the webview hands button 3 to the page is not something a run here
     can see. What is held is the walk: back to where you were, forward again, and
     a press with nowhere to go leaving the pane where it is. */
  {
    const { session: walkA } = await t.api('POST', '/api/worktree', { name: 'walk-a' })
    const { session: walkB } = await t.api('POST', '/api/worktree', { name: 'walk-b' })
    await t.settled(walkA)
    await t.settled(walkB)
    const shown = () => page.evaluate(async () => (await import('/js/core.js')).selected)
    const press = (/** @type {number} */ button) => page.evaluate((b) => document.body.dispatchEvent(
      new MouseEvent('mousedown', { button: b, bubbles: true, cancelable: true })), button)
    const lands = (/** @type {string} */ id) => until(`the pane on ${id}`, async () => await shown() === id)
      .then(() => true, () => false)
    await page.click(`#rail .sess[data-id="${walkA}"]`)
    await page.click(`#rail .sess[data-id="${walkB}"]`)
    check(await lands(walkB), 'the second session is the one shown')
    await press(3)
    check(await lands(walkA), 'the back button returns to the session before')
    await press(4)
    check(await lands(walkB), 'and forward goes to it again')
    await press(4)
    check(await shown() === walkB, 'and forward with nowhere to go stays put')
  }

  /* --- a restart puts the pane back on the new process (#35) ----------------- */

  /* **The one half the restart flows cannot see**, because they drive the API: a
     respawn keeps the id, the old pty's socket closes as `exited`, and the pane
     used to stop there — on the old scrollback, with the new `claude --resume`
     running and nothing showing it. The stand-in agent prints nothing, so the
     proof is the daemon's own line for each socket it attaches, and a pane that
     did not come back is one that never asks again. */
  const { session: again } = await t.api('POST', '/api/worktree', { name: 'restart-me' })
  await t.settled(again)
  await page.click(`#rail .sess[data-id="${again}"]`)
  const attaches = () => t.log().split('\n')
    .filter((l) => l.includes('pty client attached') && l.includes(`session:${again}`)).length
  await until('the pane to attach', async () => attaches() >= 1)
  const attachedBefore = attaches()
  await t.api('POST', `/api/session/${again}/restart`)
  const reattached = await until('the pane to attach to the new process',
    async () => attaches() > attachedBefore).then(() => true).catch(() => false)
  check(reattached, "a restarted session's pane attaches to the new process")
  const says = await page.$eval('#termwrap .termhost:not([hidden]) .term-badge',
    (b) => (b.hidden ? null : b.textContent)).catch(() => 'no pane')
  check(says !== 'exited', `and it no longer says it has exited, got ${says}`)

  /* --- an orchestrator:// link opens its file ---------------------------------- */

  /* **The page half of a deep link**, from the host's route on: `link.rs` has the
     parser and the hand-over from a second launch. What only the page can show is
     that the link finds its checkout and workspace and opens the file at its line
     — here in the `page` worktree, whose session has been moved into main by now.
     A workspace with no session is the case the pane's usual rule, close when the
     selection is somewhere else, would take away the frame after it opened. */
  const linkedAt = path.join(t.worktreePath('page'), 'linked.txt')
  fs.writeFileSync(linkedAt, 'one\ntwo\nthree\n')
  await t.api('POST', '/api/host/open', {
    url: `orchestrator://open?file=${encodeURIComponent(linkedAt)}&line=2`,
  })
  const linked = await page.waitForFunction(
    () => document.getElementById('fvpath')?.textContent === 'linked.txt', null, { timeout: 5000 })
    .then(() => true).catch(() => false)
  check(linked, 'a link opens its file in the file pane')
  check(
    await page.$eval('#fvsrc .fnrow.on', (r) => r.textContent).catch(() => null) === 'two',
    'at the line the link named',
  )
  await page.waitForTimeout(600)
  check(
    await page.$$eval('#fvoverlay.on', (o) => o.length) === 1,
    'and it stays open with no session in its workspace',
  )
  await page.keyboard.press('Escape')

  /* --- an image shows as a picture ------------------------------------------ */

  /* `/api/file` refuses a binary file, so an image goes through its own route and
     an `<img>`. Asserted on the loaded picture rather than on the element: an
     `<img>` pointing at a 404 is still an `<img>`. */
  fs.writeFileSync(path.join(t.worktreePath('page'), 'shot.png'), Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==', 'base64'))
  await t.api('POST', '/api/host/open', {
    url: `orchestrator://open?file=${encodeURIComponent(path.join(t.worktreePath('page'), 'shot.png'))}`,
  })
  const pictured = await page.waitForFunction(() => {
    const img = /** @type {HTMLImageElement | null} */ (document.querySelector('#fvsrc img.fvimage'))
    return !!img && img.complete && img.naturalWidth === 1
  }, null, { timeout: 5000 }).then(() => true).catch(() => false)
  check(pictured, 'an image opens as a picture, and it loads')
  check(await page.$eval('#fvwhere', (w) => w.textContent) === '1 × 1', 'and the header says its size')
  check(await page.$eval('#fvedit', (b) => /** @type {HTMLElement} */ (b).hidden), 'and it offers no edit')
  await page.keyboard.press('Escape')

  /* --- an audio file plays ---------------------------------------------------- */

  /* Three seconds of silence, written here. Asserted on it playing and seeking rather
     than on the element, for the reason the image gives; and a closed pane is
     hidden, not emptied, so it has to be told to stop. */
  const wav = Buffer.alloc(44 + 16000 * 3)
  wav.write('RIFF', 0); wav.writeUInt32LE(wav.length - 8, 4); wav.write('WAVEfmt ', 8)
  wav.writeUInt32LE(16, 16); wav.writeUInt16LE(1, 20); wav.writeUInt16LE(1, 22)
  wav.writeUInt32LE(8000, 24); wav.writeUInt32LE(16000, 28); wav.writeUInt16LE(2, 32); wav.writeUInt16LE(16, 34)
  wav.write('data', 36); wav.writeUInt32LE(wav.length - 44, 40)
  fs.writeFileSync(path.join(t.worktreePath('page'), 'clip.wav'), wav)
  await t.api('POST', '/api/host/open', {
    url: `orchestrator://open?file=${encodeURIComponent(path.join(t.worktreePath('page'), 'clip.wav'))}`,
  })
  const says3 = await page.waitForFunction(() => document.getElementById('fvwhere')?.textContent === '0:03',
    null, { timeout: 5000 }).then(() => true, () => false)
  check(says3, 'an audio file opens in a player, and the header says its length')
  check(await page.$eval('#fvedit', (b) => /** @type {HTMLElement} */ (b).hidden), 'and it offers no edit')
  const played = await page.evaluate(async () => {
    const a = /** @type {HTMLAudioElement | null} */ (document.querySelector('#fvsrc audio.fvaudio'))
    if (!a) return 'no player'
    a.muted = true
    a.currentTime = 1
    await a.play()
    await new Promise((r) => setTimeout(r, 400))
    return !a.paused && a.currentTime > 1 && a.currentTime < 3
  }).catch((e) => String(e))
  check(played === true, `and it plays from where you seek, got ${played}`)
  await page.keyboard.press('Escape')
  const hushed = await page.waitForFunction(() => !document.querySelector('#fvoverlay.on')
    && document.querySelector('audio.fvaudio')?.paused !== false, null, { timeout: 5000 }).then(() => true, () => false)
  check(hushed, 'and closing the pane stops it')

  /* --- a video file plays, and one that cannot says so --------------------------- */

  const openInPane = async (name, bytes) => {
    const at = path.join(t.worktreePath('page'), name)
    fs.writeFileSync(at, bytes)
    await t.api('POST', '/api/host/open', { url: `orchestrator://open?file=${encodeURIComponent(at)}` })
  }
  await openInPane('clip.mp4', CLIP)
  const filmed = await page.waitForFunction(() => document.getElementById('fvwhere')?.textContent === '0:03'
    && document.querySelector('#fvsrc video.fvvideo'), null, { timeout: 5000 }).then(() => true, () => false)
  check(filmed, 'a video file opens in a player, and the header says its length')
  check(await page.$eval('#fvedit', (b) => /** @type {HTMLElement} */ (b).hidden), 'and it offers no edit')
  const rolled = await page.evaluate(async () => {
    const v = /** @type {HTMLVideoElement | null} */ (document.querySelector('#fvsrc video.fvvideo'))
    if (!v) return 'no player'
    v.muted = true
    v.currentTime = 1
    await v.play()
    await new Promise((r) => setTimeout(r, 400))
    return !v.paused && v.videoWidth === 16 && v.currentTime > 1 && v.currentTime < 3
  }).catch((e) => String(e))
  check(rolled === true, `and it plays from where you seek, got ${rolled}`)
  await page.keyboard.press('Escape')
  const stopped = await page.waitForFunction(() => !document.querySelector('#fvoverlay.on')
    && document.querySelector('video.fvvideo')?.paused === true, null, { timeout: 5000 }).then(() => true, () => false)
  check(stopped, 'and closing the pane stops it')

  const refusal = (words) => page.waitForFunction((w) => document.querySelector('#fvsrc .fnsay')?.textContent?.includes(w),
    words, { timeout: 5000 }).then(() => true, () => false)
  await openInPane('broken.mkv', Buffer.from('not a video'))
  check(await refusal('broken.mkv could not be played'), 'a video the webview cannot play says so')
  await page.keyboard.press('Escape')
  await openInPane('blob.zip', Buffer.alloc(3 * 1024 * 1024))
  check(await refusal('blob.zip is a binary file (3 MB)'), 'a binary file says it is one, not that it is past a limit')
  check(await page.$eval('#fvwhere', (w) => w.textContent) === '', 'and the header says nothing left from the last file')
  await page.keyboard.press('Escape')

  /* --- a link in a rendered page opens above it --------------------------------- */

  /* **The page you followed a link from is kept, not replaced.** Relative links
     used to resolve against this page's own address and open the daemon in a new
     window; and once they opened a file, `Escape` closed the pane and the note you
     were reading went with it, scrolled to wherever you were. */
  const docs = path.join(t.worktreePath('page'), 'docs')
  fs.mkdirSync(docs, { recursive: true })
  fs.writeFileSync(path.join(docs, 'a.md'),
    '# A\n\n' + 'filler prose.\n\n'.repeat(80) + 'see [the other one](../other.md#L2) now.\n')
  fs.writeFileSync(path.join(t.worktreePath('page'), 'other.md'), 'one\ntwo\nthree\n')
  await t.api('POST', '/api/host/open', {
    url: `orchestrator://open?file=${encodeURIComponent(path.join(docs, 'a.md'))}`,
  })
  await page.waitForFunction(() => document.getElementById('fvpath')?.textContent === 'docs/a.md',
    null, { timeout: 5000 })
  // The mode is remembered across files, and an earlier step may have left source.
  if (!await page.$('#fvsrc .md')) await page.$eval('#fvmode', (b) => b.click())
  const scrolled = await page.$eval('#fvsrc', (m) => {
    m.querySelector('a.md-file')?.scrollIntoView()
    return m.scrollTop
  })
  await page.$eval('#fvsrc a.md-file', (a) => /** @type {HTMLElement} */ (a).click())
  const followed = await page.waitForFunction(
    () => document.getElementById('fvpath')?.textContent === 'other.md', null, { timeout: 5000 })
    .then(() => true).catch(() => false)
  check(followed, 'a relative link in a rendered page opens the file it names')
  check(await page.$eval('#fvsrc .fnrow.on', (r) => r.textContent).catch(() => null) === 'two',
    'at the line its #L names')
  check(await page.$eval('#fvback', (b) => !b.hidden && b.textContent === '← a.md'),
    'and the header says where back goes')

  await page.keyboard.press('Escape')
  const backed = await page.waitForFunction(
    () => document.getElementById('fvpath')?.textContent === 'docs/a.md', null, { timeout: 5000 })
    .then(() => true).catch(() => false)
  check(backed, 'Escape goes back to the page the link was in')
  const rescrolled = await page.$eval('#fvsrc', (m) => ({ md: !!m.querySelector('.md'), top: m.scrollTop }))
  check(rescrolled.md && scrolled > 0 && Math.abs(rescrolled.top - scrolled) < 5,
    `rendered, where it was scrolled to (${scrolled}), got ${JSON.stringify(rescrolled)}`)
  await page.keyboard.press('Escape')
  await page.waitForTimeout(300)
  check(await page.$$eval('#fvoverlay.on', (o) => o.length) === 0, 'and Escape again closes the pane')

  /* --- a file's own menu: its path, and the line under the pointer ------------- */

  /* Workspace-relative, which is what an agent and a PR comment take. One handler
     in `viewer.js` serves the finder as well, so this is both panes' menu. The
     item is read rather than pressed: a headless browser's clipboard is not the
     thing under test. */
  await t.api('POST', '/api/host/open', {
    url: `orchestrator://open?file=${encodeURIComponent(path.join(t.worktreePath('page'), 'other.md'))}&line=1`,
  })
  await page.waitForFunction(() => document.getElementById('fvpath')?.textContent === 'other.md',
    null, { timeout: 5000 })
  /* **Waited for until it has a size, not read once.** `#fvpath` names the file
     before its rows are laid out, so a single read could find the row at
     0×0 — and a right-click at `y: 0` lands on the window's top resize handle,
     which opens no menu. That is how this failed five CI runs in a row from
     2026-11-03, on commits that never touched the viewer. */
  const second = await page.waitForFunction(() => {
    const r = [...document.querySelectorAll('#fvsrc .fnrow')]
      .find((x) => x.textContent === 'two')?.getBoundingClientRect()
    return r && r.width > 0 && r.height > 0 ? { x: r.left + 40, y: r.top + r.height / 2 } : null
  }, null, { timeout: 5000 }).then((h) => h.jsonValue()).catch(() => null)
  /* Toasts first: the stack hangs from the top of the window, and the earlier
     cases leave a few up. A long enough stack covers this row, and the right
     click then lands on a toast and opens nothing. */
  await page.$$eval('#toaststack .toast', (ts) => ts.forEach((t) => t.remove()))
  // And the bars, for the same reason — this row sits where they stack.
  await clearBars()
  if (second) await page.mouse.click(second.x, second.y, { button: 'right' })
  const offered = await page.waitForSelector('#ctxmenu:not([hidden])', { timeout: 3000 })
    .then(() => page.$$eval('#ctxmenu .ctxmenu-item', (bs) => bs.map((b) => b.textContent)))
    .catch(() => [])
  // The labels name what is copied, not its value.
  check(offered.includes('copy path:line') && offered.includes('copy path'),
    `a row offers its path and line, got ${JSON.stringify(offered)}`)

  /* --- the session under the file (#52) ------------------------------------- */

  /* **The session's own pane, as a split under the file.** It is there from the
     open, collapsed to its header. */
  check(await page.evaluate(() => document.body.classList.contains('agentsplit')
    && !document.body.classList.contains('agentsplit-open')),
  'an open file has the session under it, collapsed')

  /* **A note on a line, kept and then asked.** The note is the menu's first item;
     Enter keeps it, with a dot on the line and a count in the header. */
  check(offered[0] === 'note on line 2', `the row's menu offers a note first, got ${JSON.stringify(offered[0])}`)
  await page.click('#ctxmenu .ctxmenu-item >> nth=0').catch(() => {})
  const boxRef = await page.waitForSelector('#fvoverlay .notebox textarea', { timeout: 3000 })
    .then(() => page.$eval('#fvoverlay .notebox-ref', (r) => r.textContent)).catch(() => null)
  check(boxRef === 'other.md:2', `the note box names the line, got ${JSON.stringify(boxRef)}`)
  await page.keyboard.type('why is this here')
  await page.keyboard.press('Enter')
  const noted = await page.waitForFunction(() => {
    const n = document.querySelectorAll('#fvsrc .fnrow.noted i[data-n="2"]').length
    const b = document.getElementById('fvnotes')
    return n === 1 && b && !b.hidden ? b.textContent : null
  }, null, { timeout: 3000 }).then((h) => h.jsonValue()).catch(() => null)
  // `.going` is a box that has closed and is folding into its line.
  check(!!noted && noted.includes('1') && !(await page.$('#fvoverlay .notebox:not(.going)')),
    `Enter keeps the note: a dot on line 2 and Notes 1 in the header, got ${JSON.stringify(noted)}`)

  /* The + on the line opens the note again, and MOD Enter asks it now: typed
     into the session as a user turn, the split opened, the note gone. */
  await page.hover('#fvsrc .fnrow:has(> i[data-n="2"])')
  await page.click('#fvsrc .fnrow:has(> i[data-n="2"]) > .nplus').catch(() => {})
  const reopened = await page.waitForSelector('#fvoverlay .notebox textarea', { timeout: 3000 })
    .then((area) => area.inputValue()).catch(() => null)
  check(reopened === 'why is this here', `the + opens the note that is there, got ${JSON.stringify(reopened)}`)
  await page.keyboard.press(chord('Enter'))
  const split = await page.waitForFunction(() => {
    if (!document.body.classList.contains('agentsplit-open')) return null
    const w = document.getElementById('termwrap')
    const o = document.getElementById('fvoverlay')
    // It slides up over the file, so its place is read once it is there.
    if (!w || !o || w.getAnimations().length) return null
    const r = w.getBoundingClientRect()
    return {
      fixed: getComputedStyle(w).position === 'fixed',
      under: Math.abs(o.getBoundingClientRect().bottom - r.top) <= 1,
      onScreen: r.bottom <= window.innerHeight && r.height >= 140,
      fileOpen: !!document.querySelector('#fvoverlay.on'),
      gone: !!document.getElementById('fvnotes')?.hidden,
    }
  }, null, { timeout: 5000 }).then((h) => h.jsonValue()).catch(() => null)
  check(!!split && split.fixed && split.under && split.onScreen && split.fileOpen,
    `asking opens the agent's pane under the open file, got ${JSON.stringify(split)}`)
  check(!!split && split.gone, `and the note it asked is gone, got ${JSON.stringify(split)}`)
  /* The note, told to the session: the pty echoes it back, so the terminal's own
     buffer is where it shows up. */
  const told = await poll(async () => {
    const core = await import('/js/core.js')
    const term = await import('/js/term.js')
    const s = core.currentSession()
    const text = s ? term.readTerm(core.activeCheckout(), `session:${s.id}`, 40) : null
    return text && text.includes('other.md:2') && text.includes('why is this here') ? text : null
  }, { timeout: 5000 }).catch(() => null)
  check(!!told, 'Ask now types other.md:2 and the question into the session')
  await page.click('#termwrap .termhost:not([hidden])').catch(() => {})
  // In the split's terminal, Escape is the agent's interrupt, never a close.
  await page.keyboard.press('Escape')
  check(await page.$$eval('#fvoverlay.on', (o) => o.length) === 1,
    'Escape in the split reaches the agent and leaves the file open')

  {
    // Read where the slide ends, not on its way.
    const box = () => page.$eval('#termwrap', async (w) => {
      await Promise.allSettled(w.getAnimations().map((a) => a.finished))
      const r = w.getBoundingClientRect()
      return { y: r.top, h: r.height }
    })
    await page.keyboard.press(chord('Semicolon'))
    const bar = await box()
    check(bar.h <= 40 && await page.$eval('#agentfold', (b) => b.getAttribute('aria-expanded')) === 'false',
      `MOD ; collapses it to the bar, got ${JSON.stringify(bar)}`)
    await page.click('#agentfold')
    await page.waitForTimeout(200)
    const before = await box()
    // The header is the handle: dragged up, the split grows by as much.
    const grab = { x: 600, y: before.y + 18 }
    await page.mouse.move(grab.x, grab.y)
    await page.mouse.down()
    await page.mouse.move(grab.x, grab.y - 50, { steps: 5 })
    await page.mouse.up()
    const grown = await box()
    check(Math.abs(grown.h - (before.h + 50)) <= 2,
      `dragging the split's header resizes it, got ${JSON.stringify({ before, grown })}`)
    const grounds = await page.evaluate(() => {
      const host = document.querySelector('#termwrap .termhost:not([hidden])')
      return {
        frame: getComputedStyle(document.getElementById('termwrap')).backgroundColor,
        terminal: host ? getComputedStyle(host).backgroundColor : null,
      }
    })
    check(grounds.frame === grounds.terminal,
      `the split's frame is the terminal's own ground, got ${JSON.stringify(grounds)}`)
    await page.dblclick('#agentname')
    const home = await box()
    check(Math.abs(home.h - before.h) <= 2,
      `a double-click on the header puts the default height back, got ${JSON.stringify({ before, home })}`)
  }
  await page.click('#fvclose')
  check(
    await page.evaluate(() => !document.body.classList.contains('agentsplit')
      && !document.querySelector('#fvoverlay.on')),
    'closing the file takes the split away',
  )

  /* **A note on a removed line, sent from the Notes list.** The line is not in
     the file on disk any more, so the box names its old number and the prompt
     carries its text. */
  {
    /* A tracked file, so the diff has a removed line to draw, in the selected
       session's own worktree: the diff is that session's, wherever the file
       above was opened from. */
    const selectedId = await page.evaluate(async () => (await import('/js/core.js')).currentSession()?.id ?? null)
    const readme = path.join((await t.session(selectedId))?.cwd ?? t.worktreePath('page'), 'README.md')
    const was = fs.readFileSync(readme, 'utf8')
    fs.writeFileSync(readme, was.replace('# fixture', '# fixture, renamed'))
    await page.evaluate(async () => {
      const Diff = await import('/js/diff.js')
      await Diff.open('README.md')
    })
    // The daemon sees the write on its own clock, so the diff is asked again until it does.
    await poll(async () => {
      if (document.querySelector('#diffbody .ln.del')) return true
      const Diff = await import('/js/diff.js')
      await Diff.loadFile('README.md')
      return false
    }, { timeout: 10_000, every: 500 }).catch(() => {})
    const del = '#diffbody .ln.del[data-side="old"]'
    await page.hover(del, { timeout: 5000 }).catch(() => {})
    await page.click(`${del} > .nplus`).catch(() => {})
    const ref = await page.waitForSelector('#overlay .notebox textarea', { timeout: 3000 })
      .then(() => page.$eval('#overlay .notebox-ref', (r) => r.textContent)).catch(() => null)
    const seen = await page.evaluate((sel) => ({
      rows: document.querySelectorAll(sel).length,
      lines: document.querySelectorAll('#diffbody .ln').length,
      plusIn: document.querySelector('.nplus')?.parentElement?.className ?? null,
      path: document.getElementById('ovpath')?.textContent,
      body: document.getElementById('diffbody')?.textContent?.slice(0, 200),
    }), del)
    check(/^was \d+$/.test(ref ?? ''), `a removed line's note names its old number, got ${JSON.stringify({ ref, seen })}`)
    await page.keyboard.type('why removed')
    await page.keyboard.press('Enter')
    await page.waitForFunction(() => !document.getElementById('ovnotes')?.hidden, null, { timeout: 3000 }).catch(() => {})
    await page.click('#ovnotes')
    await page.click('.notelist .notelist-foot .head-btn').catch(() => {})
    const sent = await poll(async () => {
      const core = await import('/js/core.js')
      const term = await import('/js/term.js')
      const s = core.currentSession()
      const text = s ? term.readTerm(core.activeCheckout(), `session:${s.id}`, 60) : null
      return text && text.includes('Review notes') && text.includes('(removed:') && text.includes('why removed')
        && document.getElementById('ovnotes')?.hidden ? text : null
    }, { timeout: 5000 }).catch(() => null)
    check(!!sent, 'Send types the batch with the removed line into the session, and the note goes')

    /* A note kept and not sent stays when the diff closes: only Send sends.
       Closing used to send it, which spent a review made while out of tokens.
       Kept by Escape, which keeps a note the way Enter does: there are no drafts.
       Read off the request rather than the terminal, because the stand-in agent
       draws only the first batch typed into its prompt. */
    /** @type {string[]} */
    const told = []
    const onTell = (/** @type {import('playwright-core').Request} */ r) => {
      if (r.method() === 'POST' && r.url().endsWith('/tell')) told.push(r.postData() ?? '')
    }
    page.on('request', onTell)
    await page.hover(del, { timeout: 5000 }).catch(() => {})
    await page.click(`${del} > .nplus`).catch(() => {})
    await page.waitForSelector('#overlay .notebox textarea', { timeout: 3000 }).catch(() => {})
    await page.keyboard.type('kept on close')
    await page.keyboard.press('Escape')
    fs.writeFileSync(readme, was)
    await page.evaluate(async () => {
      const Diff = await import('/js/diff.js')
      await Diff.close()
    })
    // A send would be a request within a few frames; a second is plenty to miss it.
    await page.waitForTimeout(1000)
    page.off('request', onTell)
    const kept = await page.evaluate(async () => {
      const core = await import('/js/core.js')
      const notes = await import('/js/notes.js')
      const s = core.currentSession()
      return s ? notes.list(s.workspace).map((n) => n.body) : null
    })
    check(JSON.stringify(kept) === '["kept on close"]' && told.length === 0,
      `closing the diff sends nothing and keeps the note, got ${JSON.stringify({ kept, told })}`)

    /* **The kept note shows once the diff is gone**, in the context bar, and the
       chip opens the same list the diff's header did. */
    const keptChip = await page.$eval('#ctxnotes', (c) => (c.hidden ? null : c.textContent))
    await page.click('#ctxnotes').catch(() => {})
    const listed = await page.waitForSelector('.notelist', { timeout: 3000 })
      .then(() => page.$$eval('.notelist .notelist-row', (rows) => rows.map((r) => r.textContent))).catch(() => null)
    check(keptChip === '1 note' && JSON.stringify(listed)?.includes('kept on close'),
      `the context bar counts the kept note and opens its list, got ${JSON.stringify({ keptChip, listed })}`)
    await page.keyboard.press('Escape')
    await page.click('#ctxnotes').catch(() => {})
    await page.click('.notelist-clear').catch(() => {})
    await page.click('#dlg .dlgbtn.go').catch(() => {})
    const cleared = await page.waitForFunction(() => document.getElementById('ctxnotes')?.hidden, null, { timeout: 3000 })
      .then(() => true).catch(() => false)
    check(cleared && !(await page.$('.notelist')), 'and the chip goes with the last note')

    /* **A note told mid-turn waits, and the context bar says so.** A click on the
       chip shows what waits and sends nothing; its Send now types it in, for the
       turn an Escape ended without a `Stop`. */
    await t.api('POST', '/hooks/user-prompt-submit', { session_id: selectedId, hook_event_name: 'UserPromptSubmit', prompt: 'go' })
    const waits = await t.api('POST', `/api/session/${selectedId}/tell`, { text: 'told mid-turn' })
    const chip = await page.waitForFunction(() => {
      const c = document.getElementById('ctxqueued')
      return c && !c.hidden ? c.textContent : null
    }, null, { timeout: 5000 }).then((h) => h.jsonValue()).catch(() => null)
    check(waits?.queued === true && chip === '1 prompt queued', `a message that waits shows as a chip, got ${JSON.stringify({ waits, chip })}`)
    await page.click('#ctxqueued').catch(() => {})
    const shown = await page.waitForSelector('.notelist .queued-row', { timeout: 3000 })
      .then(() => page.$$eval('.notelist .queued-row', (rows) => rows.map((r) => r.textContent))).catch(() => null)
    check(JSON.stringify(shown) === '["told mid-turn"]' && (await t.session(selectedId))?.inbox === 1,
      `a click on the chip lists what waits and sends nothing, got ${JSON.stringify(shown)}`)
    // Over a tab that has an Esc of its own, which used to answer in its place.
    await page.keyboard.press('Escape')
    await page.locator('#ctxtabs button', { hasText: 'PRs' }).click()
    await page.click('#ctxqueued')
    await page.waitForSelector('.notelist', { timeout: 3000 })
    await page.keyboard.press('Escape')
    check(!(await page.$('.notelist')) && await page.isVisible('#prtabpane'), 'Esc takes the list down, and not the tab under it')
    await page.keyboard.press('Escape')
    check(await page.isHidden('#prtabpane'), 'and the next Esc is the tab\'s')
    await page.click('#ctxqueued')
    await page.waitForSelector('.notelist', { timeout: 3000 })
    await page.click('.notelist .notebox-add').catch(() => {})
    const sentNow = await page.waitForFunction(() => document.getElementById('ctxqueued')?.hidden, null, { timeout: 5000 })
      .then(() => true).catch(() => false)
    check(sentNow && (await t.session(selectedId))?.inbox === 0 && !(await page.$('.notelist')),
      'Send now types the waiting message in, and the chip and the list go')
    await t.api('POST', '/hooks/stop', { session_id: selectedId, hook_event_name: 'Stop' })
  }

  /* --- two files side by side, and an arrow brings a block across ------------- */

  /* **A file and its example are offered as a pair**, the example on the left so
     the arrows write the real file: the `.env` a template is for. In a
     worktree whose session was killed: the link leaves the selection elsewhere,
     and the compare it leads to has to stay open anyway. */
  {
    const tree = t.worktreePath('archive-me')
    fs.writeFileSync(path.join(tree, '.env.template'), 'A=\nB=default\nC=\n')
    fs.writeFileSync(path.join(tree, '.env'), 'A=1\nB=default\n')
    await t.api('POST', '/api/host/open', {
      url: `orchestrator://open?file=${encodeURIComponent(path.join(tree, '.env'))}&line=1`,
    })
    const row = await page.waitForFunction(() => {
      const r = [...document.querySelectorAll('#fvsrc .fnrow')]
        .find((x) => x.textContent === 'A=1')?.getBoundingClientRect()
      return r && r.width > 0 && r.height > 0 ? { x: r.left + 40, y: r.top + r.height / 2 } : null
    }, null, { timeout: 5000 }).then((h) => h.jsonValue()).catch(() => null)
    await page.$$eval('#toaststack .toast', (ts) => ts.forEach((x) => x.remove()))
    await clearBars()
    if (row) await page.mouse.click(row.x, row.y, { button: 'right' })
    await page.click('#ctxmenu .ctxmenu-item:has-text("compare with")', { timeout: 3000 }).catch(() => {})
    const pairs = await page.waitForFunction(() => {
      const m = document.getElementById('ctxmenu')
      const items = m && !m.hidden ? [...m.querySelectorAll('.ctxmenu-item')].map((b) => b.textContent) : []
      return items.includes('.env.template') ? items : null
    }, null, { timeout: 3000 }).then((h) => h.jsonValue()).catch(() => null)
    check(!!pairs && pairs.includes('another file…'), `compare with… offers the template and any other file, got ${JSON.stringify(pairs)}`)
    // A snapshot lands while the changes list still loads: it closed the pane when
    // the compare was pinned only afterwards, on whichever machine was slow enough.
    const slowList = async (route) => {
      await new Promise((r) => setTimeout(r, 700))
      await route.continue()
    }
    await page.route('**/api/diff?*', slowList)
    await page.click('#ctxmenu .ctxmenu-item:has-text(".env.template")').catch(() => {})
    await page.waitForTimeout(150)
    await t.api('POST', '/hooks/stop', { session_id: session, hook_event_name: 'Stop' })
    const shown = await page.waitForFunction(() => {
      const head = document.getElementById('ovpath')?.textContent ?? ''
      const arrows = document.querySelectorAll('#diffbody .revert').length
      return document.querySelector('#overlay.on') && !document.querySelector('#fvoverlay.on') && head.includes('⇄') && arrows === 2
        ? { head, arrows } : null
    }, null, { timeout: 5000 }).then((h) => h.jsonValue()).catch(() => null)
    await page.unroute('**/api/diff?*', slowList)
    const elsewhere = await page.evaluate(async () => (await import('/js/core.js')).activeWorkspaceId() !== 'archive-me')
    check(elsewhere, 'the selection is in another workspace, which is what this case is about')
    check(shown?.head === '.env.template ⇄.env ', `the pair opens split, the template left, with an arrow per block, got ${JSON.stringify(shown)}`)
    // The second block is the line only the template has.
    await page.click('#diffbody .revert >> nth=1').catch(() => {})
    let written = ''
    for (let i = 0; i < 25 && written !== 'A=1\nB=default\nC=\n'; i++) {
      await page.waitForTimeout(200)
      written = fs.readFileSync(path.join(tree, '.env'), 'utf8')
    }
    check(written === 'A=1\nB=default\nC=\n', `the arrow brings the template's line into .env, got ${JSON.stringify(written)}`)
    await page.evaluate(async () => (await import('/js/diff.js')).close())
    fs.rmSync(path.join(tree, '.env'))
    fs.rmSync(path.join(tree, '.env.template'))
  }

  /* --- a file opened without a line marks none, and a click marks one -------- */

  /* Line 1 used to be marked on every file opened without a line, which reads
     as "this is the line" about a line nobody asked about. */
  await t.api('POST', '/api/host/open', {
    url: `orchestrator://open?file=${encodeURIComponent(path.join(t.worktreePath('page'), 'other.md'))}`,
  })
  await page.waitForFunction(() => document.getElementById('fvpath')?.textContent === 'other.md',
    null, { timeout: 5000 })
  // Markdown opens rendered without a line; the lines are the source. Asked once
  // the file is drawn either way: asked before, it read neither and moved on.
  await page.waitForSelector('#fvsrc .md, #fvsrc .fnrow', { timeout: 5000 }).catch(() => {})
  if (await page.$('#fvsrc .md')) await page.click('#fvmode')
  const plainRow = await page.waitForFunction(() => {
    const r = [...document.querySelectorAll('#fvsrc .fnrow')]
      .find((x) => x.textContent === 'two')?.getBoundingClientRect()
    return r && r.width > 0 ? { x: r.left + 80, y: r.top + r.height / 2 } : null
  }, null, { timeout: 5000 }).then((h) => h.jsonValue()).catch(() => null)
  check(await page.$$eval('#fvsrc .fnrow.on', (rs) => rs.length) === 0,
    'a file opened without a line has no active line')
  if (plainRow) await page.mouse.click(plainRow.x, plainRow.y)
  const activeNow = await page.evaluate(() => ({
    rows: [...document.querySelectorAll('#fvsrc .fnrow.on')].map((r) => r.textContent),
    where: document.getElementById('fvwhere')?.textContent ?? '',
  }))
  check(JSON.stringify(activeNow.rows) === '["two"]' && activeNow.where.startsWith('2 of'),
    `a click on a line makes it the active one, got ${JSON.stringify(activeNow)}`)
  await page.click('#fvclose')

  /* --- a worktree being cut sits where it will land ------------------------- */

  /* A new session goes to the top of the list, main's sessions included, so that is
     where its placeholder sits: the row you watch must not jump when it is done. */
  await page.$eval('body', (b) => /** @type {HTMLElement} */ (b).focus())
  const wasOn = await page.$eval('#rail .sess[aria-current="true"]', (r) => r.getAttribute('data-id'))
    .catch(() => null)
  await page.keyboard.press(chord('KeyN'))
  /* Read in the same call that sees the row. A spare worktree is claimed in tens
     of milliseconds, so a second call after the wait found the placeholder gone
     and answered `at: -1` on a fast runner. */
  const placed = await page.waitForFunction(() => {
    const rows = [...document.querySelectorAll('#rail .sess')]
    const at = rows.findIndex((r) => r.classList.contains('starting'))
    return at < 0 ? null : {
      at,
      // What is on screen while the cut runs: the session you were in.
      on: document.querySelector('#rail .sess[aria-current="true"]')?.getAttribute('data-id') ?? null,
      placeholder: !document.getElementById('termstarting')?.hidden,
    }
  }, null, { timeout: 5000, polling: 'raf' })
    .then((h) => h.jsonValue())
    .catch(() => null)
  check(placed?.at === 0, `a worktree being cut sits at the top of the list, got ${JSON.stringify(placed)}`)
  check(!!placed && !!wasOn && placed.on === wasOn && !placed.placeholder,
    `the session you were in stays on screen while a worktree is cut, got ${JSON.stringify({ wasOn, placed })}`)
  await page.waitForFunction(() => !document.querySelector('#rail .sess.starting'), null, { timeout: 20_000 })
    .catch(() => {})
  const landedOn = await page.waitForFunction((was) => {
    const on = document.querySelector('#rail .sess[aria-current="true"]')?.getAttribute('data-id')
    return on && on !== was ? on : null
  }, wasOn, { timeout: 10_000 }).then((h) => h.jsonValue()).catch(() => null)
  check(!!landedOn, 'and the new session takes the screen when it is up')
  check(await page.$eval('#rail .sess[data-id]', (r) => r.getAttribute('data-id')) === landedOn,
    'and its row stays at the top, where the placeholder was')

  /* --- a big ignored folder is named, and a path into it still opens (#44) --- */

  /* **Its own worktree, made here**, because the daemon remembers which ignored
     folders a tree has for half a minute, and every tree above has been asked
     already. Over the 200-file cap, so it is left out of the list: a printed path
     into it used to toast "no … in this workspace" about a file that is there. */
  const { session: leftSession } = await t.api('POST', '/api/worktree', { name: 'notes' })
  await t.settled(leftSession)
  const leftTree = (await t.session(leftSession)).cwd
  fs.writeFileSync(path.join(leftTree, '.gitignore'), '.notes/\n')
  fs.mkdirSync(path.join(leftTree, '.notes/old'), { recursive: true })
  for (let i = 0; i < 205; i++) fs.writeFileSync(path.join(leftTree, `.notes/old/n${i}.md`), 'a note\n')
  fs.writeFileSync(path.join(leftTree, '.notes/target.md'), 'the target\n')
  const leftWs = (await t.state()).sessions.find((/** @type {any} */ x) => x.id === leftSession).workspace
  const leftOpened = await page.evaluate(async (ws) => {
    const fv = await import('/js/fileview.js')
    return { file: await fv.candidates(ws, '.notes/target.md'), folder: (await fv.foldersOf(ws, '.notes/old')).length }
  }, leftWs)
  check(JSON.stringify(leftOpened.file) === '[".notes/target.md"]' && leftOpened.folder > 0,
    `a path into a left-out folder still finds its file and its folder, got ${JSON.stringify(leftOpened)}`)

  // And the finder says what it left out, then searches it once the query names it.
  await page.click(`#rail .sess[data-id="${leftSession}"]`)
  await page.keyboard.press('Escape')
  if (await doubleShift()) {
    await page.waitForFunction(
      () => (document.getElementById('fnfoot')?.textContent ?? '').includes('.notes/'),
      null, { timeout: 5000 }).catch(() => {})
    const leftFoot = await page.$eval('#fnfoot', (f) => f.textContent)
    check(/too big to list: .*\.notes\//.test(leftFoot ?? ''), `the finder names the left-out folder, got "${leftFoot}"`)
    await page.fill('#fnq', '.notes/target')
    const leftHit = await page.waitForFunction(
      () => document.querySelector('#fnhits .fnhit')?.textContent ?? null,
      null, { timeout: 5000 }).then((h) => h.jsonValue()).catch(() => null)
    check(leftHit === '.notes/target.md', `and typing it searches in it, got ${leftHit}`)
    await page.keyboard.press('Escape')
  } else {
    check(false, 'Shift Shift leftOpened the finder for the left-out folder')
  }

  /* --- two workspaces that changed one file are marked (overlap.rs) ---------- */

  /* **The same new file in two worktrees is marked on both rails**, amber because
     two new files at one path are an add/add conflict, and hovering the mark opens
     the row's card, whose conflict line turns it to the one that names the other
     session. The daemon half is flow 51; this is the half only a page can show. */
  const pageWs = (await t.session(session)).workspace
  for (const at of [tree, leftTree]) fs.writeFileSync(path.join(at, 'both-made.txt'), `made in ${at}\n`)
  for (const ws of [pageWs, leftWs]) await t.api('POST', `/api/workspace/${ws}/reconcile`)
  await page.click(`#rail .sess[data-id="${leftSession}"]`)
  const mark = `#rail .sess[data-id="${leftSession}"] .sess-overlap`
  const marked = await page.waitForFunction((sel) => {
    const m = document.querySelector(sel)
    return m ? { conflict: m.classList.contains('conflict'), title: m.getAttribute('title') } : null
  }, mark, { timeout: 10_000 }).then((h) => h.jsonValue()).catch(() => null)
  check(!!marked && marked.conflict && marked.title === null,
    `the rail marks a session whose file another workspace also made, with no tooltip, got ${JSON.stringify(marked)}`)
  await page.hover(mark)
  /* The spotlight comes at once, before the card: the two sides lit, every other
     row stepped back. */
  const lit = await page.waitForFunction(([a, b]) => {
    const rail = document.getElementById('rail')
    if (!rail?.classList.contains('ov-spot')) return null
    return [a, b].every((id) => rail.querySelector(`.sess[data-id="${id}"]`)?.classList.contains('ov-lit'))
  }, [leftSession, session], { timeout: 5000 }).then(() => true).catch(() => false)
  check(lit, 'hovering the mark spotlights both sides of the conflict')
  const fact = await page.waitForFunction(() => {
    const c = document.querySelector('.ovcard:not([hidden])')
    const l = c && [...c.querySelectorAll('button.ovc-fact')].find((b) => b.querySelector('.ovc-ic')?.textContent === '\u21c4')
    return l ? l.querySelector('.ovc-state')?.textContent ?? '' : null
  }, null, { timeout: 5000 }).then((h) => h.jsonValue()).catch(() => null)
  check(fact === '1 file', `hovering the mark opens the row's card with a conflict line counting the file, got ${JSON.stringify(fact)}`)
  await page.click('.ovcard button.ovc-fact:last-child')
  const card = await page.waitForFunction(() => {
    const c = document.querySelector('.ovcard:not([hidden])')
    if (!c) return null
    return {
      title: c.querySelector('.ovc-title b')?.textContent,
      rows: [...c.querySelectorAll('.ovc-cfl button.ovc-who')].map((b) => b.querySelector('.ovc-state')?.textContent),
      who: c.querySelectorAll('button.ovc-who').length,
      now: c.querySelector('.ovc-bar .ovc-do')?.textContent ?? null,
      tip: c.querySelector('.ovc-bar .ovc-do')?.getAttribute('title') ?? null,
      count: c.querySelector('.ovc-title .ovc-meta')?.textContent ?? null,
    }
  }, null, { timeout: 5000 }).then((h) => h.jsonValue()).catch(() => null)
  check(!!card && card.title === 'Conflicts' && card.who === 1 && card.rows[0] === '1 file',
    `and pressing that line turns it to the Conflicts card, one row for the other session and its file count, got ${JSON.stringify(card)}`)
  check(card?.now === 'Tell them now', `and it offers to tell them now, got ${JSON.stringify(card?.now)}`)
  check(card?.count === '1 file', `and counts the files in its title, got ${JSON.stringify(card?.count)}`)
  check(!!card?.tip?.includes('when it pushes'), `and the button says on hover what it does, got ${JSON.stringify(card?.tip)}`)
  await page.click('.ovcard button.ovc-who')
  check(await page.evaluate(async () => (await import('/js/core.js')).selected) === session,
    'and pressing the session in it goes there')
  check(await page.$eval('.ovcard', (c) => c.hidden), 'and the card closes')
  check(await page.$eval('#rail', (r) => !r.classList.contains('ov-spot')), 'and the spotlight with it')
  /* One jump from a row's mark to the next, and one off it: the card's closing timer
     was cleared on the way and still counted as set, so the card never left. */
  {
    const marks = page.locator('#rail .sess [data-fact]')
    const card = (up) => page.waitForFunction((up) => !!document.querySelector('.ovcard:not([hidden])') === up, up, { timeout: 3000 })
      .then(() => true, () => false)
    await marks.nth(0).hover()
    await card(true)
    const first = await page.textContent('.ovcard .ovc-title b')
    await marks.nth(1).hover()
    await page.waitForFunction((was) => document.querySelector('.ovcard .ovc-title b')?.textContent !== was, first, { timeout: 3000 }).catch(() => {})
    const size = page.viewportSize() ?? { width: 800, height: 600 }
    await page.mouse.move(size.width - 5, size.height / 2)
    check(await card(false), 'a card that went from one row to the next closes when you leave it')
  }
  for (const at of [tree, leftTree]) fs.rmSync(path.join(at, 'both-made.txt'))
  for (const ws of [pageWs, leftWs]) await t.api('POST', `/api/workspace/${ws}/reconcile`)

  /* **The Refine tab** (`refine.js`): a tab whose skill has not started says so, its
     count follows the board, Enter stages the marked answer (the recommendation
     until you move), the Send label is
     the count the daemon holds — two copies of one number is the drift a label
     like that invites — and Esc hands the pane back to the agent. */
  {
    await page.click(`#rail .sess[data-id="${session}"]`)
    await page.waitForSelector('#ctxtabs:not([hidden])', { timeout: 5000 })
    const unstarted = await page.$eval('#ctxtabs button:nth-child(2)', (b) => b.className)
    check(/\boff\b/.test(unstarted), `a refinement not yet started shows as one (${unstarted})`)
    // It asks on the tab itself, never in a dialog, and an empty box takes one Esc.
    {
      const pane = '#refinepane'
      await page.click('#ctxtabs button:nth-child(2)')
      await page.waitForSelector(`${pane}:not([hidden]) .rf-topic`, { timeout: 5000 })
      check((await page.textContent(`${pane} .rf-agent`)) === 'What do you want to refine?',
        `${pane} asks what to start with`)
      check(await page.$eval(`${pane} .rf-topic`, (i) => i === document.activeElement), `${pane} has its topic box focused`)
      await page.keyboard.press('Escape')
      check(await page.isHidden(pane), `Esc in an empty topic box leaves ${pane}`)
    }
    // The words outlive a tab switch.
    await page.click('#ctxtabs button:nth-child(2)')
    await page.fill('#refinepane .rf-topic', 'the rail')
    await page.click('#ctxtabs button:nth-child(1)')
    await page.click('#ctxtabs button:nth-child(2)')
    check(await page.inputValue('#refinepane .rf-topic') === 'the rail', 'a topic survives a tab switch')
    // With no topic, which the snapshot carries as an empty string.
    await page.fill('#refinepane .rf-topic', '')
    await page.keyboard.press('Enter')
    await page.waitForSelector('#refinepane .rf-typing', { timeout: 5000 })
    check(!(await page.$('#refinepane .rf-topic')), 'a refinement that is starting asks for no second topic')
    await page.keyboard.press('Escape')
    await t.api('POST', `/api/session/${session}/refine-new`, {
      title: 'page check',
      questions: ['q1', 'q2'].map((id) => ({ id, title: `Pick for ${id}?`, options: [{ label: 'Yes' }, { label: 'No' }], recommended: 0 })),
    })
    await until('the tab to count the open questions', async () =>
      (await page.textContent('#ctxtabs button:nth-child(2)'))?.trim() === 'Refine2', { timeout: 5000 })
    await page.click('#ctxtabs button:nth-child(2)')
    await page.waitForSelector('#refinepane:not([hidden]) .rf-opt.marked', { timeout: 5000 })
    check(await page.$eval('#ctxtabs button:nth-child(2)', (b) => b.getAttribute('aria-pressed')) === 'true',
      'the open refinement is the pressed tab')
    await page.keyboard.press('Enter')
    await until('Enter to stage the recommendation', async () =>
      (await t.api('GET', `/api/session/${session}/queue`)).counts.staged === 1, { timeout: 5000 })
    await until('the Send label to catch up', async () =>
      (await page.textContent('#refinepane .oqsend'))?.trim() === 'Send 1', { timeout: 5000 })
    check((await page.textContent('#refinepane .oqsend'))?.trim() === 'Send 1', 'the Send label is the staged count')
    /* A question about looks shows the marked answer's page. The frame must be the
       same one after a repaint, since a moved frame reloads and flashes. */
    const shots = path.join((await t.session(session)).cwd, '.plan/refine/page-check')
    fs.mkdirSync(shots, { recursive: true })
    for (const name of ['left', 'right']) {
      fs.writeFileSync(path.join(shots, `${name}.html`),
        `<!doctype html><html><body><h1 style="height:300px">${name}</h1><button id="save" style="width:200px;height:60px">Save</button></body></html>`)
    }
    const visual = (id, more = {}) => ({ id, title: `Which side for ${id}?`, recommended: 0, ...more,
      options: ['left', 'right'].map((name) => ({ label: name, show: `.plan/refine/page-check/${name}.html` })) })
    await t.api('POST', `/api/session/${session}/refine-new`, { title: 'pictures', replace: true, questions: [visual('v1'), visual('v2', { focus: '#save' })] })
    await page.waitForSelector('#refinepane .rf-page.on', { timeout: 5000 })
    const onPage = () => page.$eval('#refinepane .rf-page.on', (f) => f.title.split('/').pop())
    const inPage = (name) => page.frames().find((f) => f.url().endsWith(`/${name}.html`))
    await until('both pages to load', async () => !!inPage('left') && !!inPage('right'), { timeout: 5000 })
    await inPage('left').evaluate(() => { document.title = 'kept' })
    check(await onPage() === 'left.html', 'the picture is the marked answer')
    await page.keyboard.press('ArrowDown')
    check(await onPage() === 'right.html', 'moving to another answer moves the picture')
    await page.hover('#refinepane .rf-opt >> nth=0')
    check(await onPage() === 'left.html', 'hovering an answer shows its picture without taking it')
    check(await inPage('left')?.evaluate(() => document.title) === 'kept', 'a repaint does not reload the picture')
    const fits = await page.$eval('#refinepane .rf-pic', (b) => {
      const pane = b.closest('.refinepane')
      return b.clientHeight > 100 && b.clientHeight <= pane.clientHeight * 0.45 + 1
    })
    check(fits, 'the picture leaves room for the question')
    const wide = await page.$eval('#refinepane .rf-page.on', (f) => new DOMMatrix(getComputedStyle(f).transform).a)
    await page.mouse.move(5, 5)
    await page.keyboard.press('1')
    await page.waitForSelector('#refinepane .rf-page.on', { timeout: 5000 })
    await until('the next question to zoom in on its focus', () => page.$eval('#refinepane .rf-page.on', (f, was) =>
      new DOMMatrix(getComputedStyle(f).transform).a > was * 1.5, wide), { timeout: 5000 })
    check((await page.textContent('#refinepane .rf-title')) === 'Which side for v2?', 'and it is the second question that zooms')
    /* The other visuals: code per answer, a chart whose bars are as long as their
       numbers, and a diagram that is dressed in the app's colours. */
    fs.writeFileSync(path.join(shots, 'flow.html'), `<!doctype html><html><head></head><body data-orch-figure><svg viewBox="0 0 640 160">
      <rect class="box" x="10" y="40" width="160" height="60"/><path class="link" d="M170 70H300" marker-end="url(#orch-arrow)"/></svg></body></html>`)
    const plain = (id, more) => ({ id, title: `About ${id}?`, recommended: 0, options: [{ label: 'New' }, { label: 'Old' }], ...more })
    await t.api('POST', `/api/session/${session}/refine-new`, { title: 'visuals', replace: true, questions: [
      plain('c1', { code: '```js a.js:4\nold()\n```', options: [{ label: 'New', code: '```js a.js:4\nfresh()\n```' }, { label: 'Old' }] }),
      plain('c2', { chart: { source: 'counted by hand', unit: 'ms', bars: [{ label: 'New', value: 50 }, { label: 'Old', value: 200 }] } }),
      plain('c3', { chart: { source: 'counted by hand', unit: 'MB', x_unit: 'min', lines: [{ label: 'daemon', points: [[0, 0], [5, 40], [10, 80]] }] } }),
      plain('c4', { show: '.plan/refine/page-check/flow.html' }),
    ] })
    const asked = (id) => until(`${id} to be asked`, async () => (await page.textContent('#refinepane .rf-title').catch(() => '')) === `About ${id}?`, { timeout: 5000 })
    await asked('c1')
    /* What the agent answers keeps its paragraphs and lists, and stays text. */
    await t.api('POST', `/api/session/${session}/refine-patch`, { replies: [{ id: 'c1', text: 'Keep it.\n\nChange it if:\n\n- one <b>\n- two' }] })
    await page.waitForSelector('#refinepane .rf-prose .md-li', { timeout: 5000 })
    check(await page.$$eval('#refinepane .rf-prose .md-p, #refinepane .rf-prose .md-li', (n) => n.map((x) => x.textContent).join('|')) === 'Keep it.|Change it if:|one <b>|two',
      'a reply keeps its paragraphs and its list')
    /* Left and right walk the questions, and the last answer is your own words. */
    await page.keyboard.press('ArrowRight')
    await asked('c2')
    await page.keyboard.press('ArrowLeft')
    await asked('c1')
    const answers = async () => Object.fromEntries((await t.api('GET', `/api/session/${session}/queue`)).items
      .filter((i) => i.source === 'refine' && i.ref.startsWith('c')).map((i) => [i.ref, i.text]))
    const answered = (want) => until(`the answers to be ${JSON.stringify(want)}`,
      async () => JSON.stringify(await answers()) === JSON.stringify(want), { timeout: 5000 })
    // Moving onto it is enough to type in it, and the arrows still get you out.
    await page.keyboard.press('ArrowDown')
    await page.keyboard.press('ArrowDown')
    await page.keyboard.press('ArrowUp')
    check(await page.textContent('#refinepane .rf-opt.marked') .then((x) => x?.includes('Old')) === true, 'the arrows leave your own answer again')
    await page.keyboard.press('ArrowDown')
    await page.keyboard.type('1 neither?')
    await page.keyboard.press('Enter')
    await asked('c2')
    await until('a question back to be staged as one', async () =>
      (await t.api('GET', `/api/session/${session}/queue`)).items.some((i) => i.source === 'refine-note' && i.ref === 'c1' && i.text === '1 neither?'), { timeout: 5000 })
    await page.keyboard.press('ArrowLeft')
    await asked('c1')
    await page.keyboard.type(' yes')
    check(await page.inputValue('#refinepane .rf-own') === '1 neither? yes', 'typing goes on after your own words')
    await page.keyboard.press('ControlOrMeta+A')
    await page.keyboard.type('neither, drop it')
    await page.keyboard.press('Enter')
    await asked('c2')
    await answered({ c1: 'neither, drop it' })
    await page.keyboard.press('ArrowLeft')
    check(await page.inputValue('#refinepane .rf-own') === 'neither, drop it', 'your own answer is there to change')
    // Three answers faster than one is saved: each used to be able to lose the next.
    await page.keyboard.press('1')
    await page.keyboard.press('1')
    await page.keyboard.press('2')
    await answered({ c1: 'New', c2: 'New', c3: 'Old' })
    check(true, 'three quick answers all arrive, and an option replaces your own words')
    for (let i = 0; i < 3; i++) await page.keyboard.press('ArrowLeft')
    await asked('c1')
    const codeOn = () => page.$$eval('#refinepane .rf-codes > .on .rf-src', (ls) => ls.map((l) => l.textContent).join())
    const first = await codeOn()
    await page.keyboard.press('ArrowDown')
    check(first === 'fresh()' && await codeOn() === 'old()', 'the code is the marked answer, or the question where it has none')
    await page.keyboard.press('ArrowRight')
    await asked('c2')
    const bars = await page.$$eval('#refinepane .rf-barline', (rows) => rows.map((r) => ({
      on: r.classList.contains('on'), long: r.querySelector('.rf-fill').getBoundingClientRect().width, of: r.querySelector('.rf-track').getBoundingClientRect().width })))
    check(Math.abs(bars[0].long / bars[1].long - 0.25) < 0.01 && Math.abs(bars[1].long - bars[1].of) < 1, `a bar is as long as its number, got ${JSON.stringify(bars)}`)
    check(bars[0].on && !bars[1].on, 'and the marked answer is the lit one')
    await page.keyboard.press('ArrowRight')
    await asked('c3')
    const drawn = await page.$eval('#refinepane .rf-line', (l) => l.getAttribute('points').split(' ').map((p) => p.split(',').map(Number)))
    check(Math.abs((drawn[0][1] + drawn[2][1]) / 2 - drawn[1][1]) < 0.01 && drawn[2][1] < drawn[0][1], 'a line runs through its numbers')
    await page.keyboard.press('ArrowRight')
    await asked('c4')
    await page.waitForSelector('#refinepane .rf-page.on', { timeout: 5000 })
    await until('the diagram to be sized', () => page.$eval('#refinepane .rf-page.on', (f) => f.style.width === '640px'), { timeout: 5000 })
    const dressed = await inPage('flow').evaluate(() => getComputedStyle(document.body).backgroundColor)
    check(dressed === await page.evaluate(() => { const p = document.body.appendChild(document.createElement('i')); p.style.background = 'var(--bg)'; const c = getComputedStyle(p).backgroundColor; p.remove(); return c }),
      `a diagram has the app's ground, got ${dressed}`)
    check(await inPage('flow').evaluate(() => !!document.querySelector('svg #orch-arrow')), 'and an arrowhead for its links')
    await page.keyboard.press('Escape')
    check(await page.isHidden('#refinepane') && await page.evaluate(() => !!document.activeElement?.closest('#termwrap .xterm')), 'Esc hands the pane back to the agent, with the keys')
  }

  /* **The Review tab** (`review.js`): a walkthrough opens on it, a message is not an
     answer, and nothing is sent to be posted before Post. */
  {
    const { session: walked } = await t.api('POST', '/api/worktree', { name: 'walked' })
    await t.settled(walked)
    const at = (await t.session(walked)).cwd
    fs.writeFileSync(path.join(at, 'walked.txt'), 'one\ntwo\nthree\n')
    fs.writeFileSync(path.join(at, 'long.txt'), Array.from({ length: 60 }, (_, i) => (i === 12 ? '' : i === 30 ? `\t\t\trow 31 ${'$this->isLong '.repeat(10)}` : i > 40 && i < 50 ? `\t\t\t\t\trow ${i + 1} $moved[$key] = $this->moveSharedPathsIntoWorkerFolder($sharedFolder);` : `\trow ${i + 1}`)).join('\n') + '\n')
    fs.writeFileSync(path.join(at, 'loose.txt'), 'nobody names me\n')
    git(at, ['add', 'walked.txt', 'loose.txt', 'long.txt'])
    git(at, ['commit', '-qm', 'walked'])
    await t.api('POST', `/api/session/${walked}/prs`, { add: [77] })
    const write = (body) => t.api('POST', `/api/session/${walked}/review-write`, body)
    const chapters = [
      { title: 'Een mislukte feed wordt 5 minuten onthouden',
        text: 'Scienta haalde een kapotte RSS-feed of agenda opnieuw op bij elke keer dat iemand het dashboard opende. Dat kostte 252 seconden servertijd op één ochtend. Nu onthoudt Scienta de fout 5 minuten.',
        before: 'Elke keer dat het dashboard opent: de feed ophalen, een warning loggen en een `422` teruggeven.',
        now: 'Alleen de eerste keer ophalen en loggen. Daarna 5 minuten lang direct dezelfde `422`.',
        choices: [
          { label: 'Een fout heeft een eigen cache entry', detail: 'Met één gedeelde entry kan een late 429 een goede feed vervangen.' },
          { label: '5 minuten voor elke soort fout', detail: 'De meeste duren dagen. Een herstelde feed kan dus nog 5 minuten een fout tonen.' },
          { label: 'RSS onthoudt per feed en aantal items', detail: 'Een ongeldig item kan een lange lijst breken en een korte niet.' },
        ] },
      { title: 'It counts to two', text: 'And **no** further.', check: 'Is two enough?', places: [{ path: 'walked.txt', from: 1, to: 2 }], show: '.plan/review/77/flow.html' },
      { title: 'It is long', text: 'Sixty rows.', check: 'Does it have to be this long?', places: [{ path: 'long.txt' }] },
    ]
    // The plans folder is a link out of the checkout, as a repo that shares one has it.
    const plans = fs.mkdtempSync(path.join(os.tmpdir(), 'orchd-plans-'))
    fs.mkdirSync(path.join(plans, 'review/77'), { recursive: true })
    fs.rmSync(path.join(at, '.plan'), { recursive: true, force: true })
    fs.symlinkSync(plans, path.join(at, '.plan'))
    fs.writeFileSync(path.join(plans, 'review/77/flow.html'), `<!doctype html><html><head></head><body data-orch-figure><svg viewBox="0 0 640 170">
      <rect class="box" x="0" y="50" width="150" height="56" rx="8"/><text x="75" y="83" text-anchor="middle">Dashboard opent</text>
      <path class="link" d="M150 78H212" marker-end="url(#orch-arrow)"/>
      <rect class="mark" x="216" y="50" width="190" height="56" rx="8"/><text x="311" y="83" text-anchor="middle">RecentFeedFailures</text>
      <path class="link mark" d="M406 66L468 34" marker-end="url(#orch-arrow)"/><path class="link" d="M406 90L468 128" marker-end="url(#orch-arrow)"/>
      <rect class="box" x="472" y="6" width="168" height="50" rx="8"/><text x="556" y="36" text-anchor="middle">422 uit de cache</text>
      <rect class="box" x="472" y="106" width="168" height="50" rx="8"/><text x="556" y="136" text-anchor="middle">feed ophalen</text>
    </svg></body></html>`)
    await write({ do: 'chapters', chapters: chapters.slice(0, 1), more: true })
    // A board from before texts had a limit.
    await page.route(`**/api/session/${walked}/review`, async (r) => {
      const res = await r.fetch()
      const body = await res.json()
      const long = body.board?.chapters[2]
      if (long) long.text += `\n\n${'And a second paragraph nobody asked for. '.repeat(10)}`
      await r.fulfill({ response: res, json: body })
    })
    await page.click(`#rail .sess[data-id="${walked}"]`)
    const pane = '#reviewpane'
    await page.waitForSelector(`${pane}:not([hidden]) .rv-title`, { timeout: 5000 })
    check((await page.$$eval('#ctxtabs .ctxtab', (bs) => bs.map((b) => b.textContent))).join() === 'Review,Agent,PRs1', 'a walkthrough opens on its Review tab')
    // With no next chapter yet, the first row is still the way on, and it waits for one.
    const rows = () => page.$$eval(`${pane} .rv-card .rf-opt .ol`, (os) => os.map((o) => o.textContent).join())
    check(await rows() === 'Looks good,Not good', `the first row goes on, also before there is a next chapter, got ${await rows()}`)
    await page.keyboard.press('1')
    await write({ do: 'chapters', chapters })
    await page.waitForFunction(() => document.querySelector('#reviewpane .rv-title')?.textContent?.includes('It counts to two'), null, { timeout: 5000 })
    check((await page.$$(`${pane} .rv-step`)).length === 4, 'and goes there once it is written')
    await page.keyboard.press('ArrowLeft')
    await page.waitForSelector(`${pane} .rv-side`, { timeout: 5000 })

    check((await page.$$(`${pane} .rv-side`)).length === 2 && (await page.$$(`${pane} .rv-choice`)).length === 3,
      'the intent shows the change and its choices')
    if (process.env.REVIEW_SHOT) await page.screenshot({ path: `${process.env.REVIEW_SHOT}-intent.png` })
    // Asked on the first page, the answer is what goes on to the next.
    check(await rows() === 'Looks good,Not good' && (await page.$$(`${pane} .rv-foot button`)).length === 2, `going on is a row in the box, and the footer has no second one, got ${await rows()}`)
    await write({ do: 'ask', question: { id: 'first', title: 'Shall we?', options: [{ label: 'Yes' }, { label: 'No' }] } })
    await page.waitForSelector(`${pane} .rv-q:not(.calm)`, { timeout: 5000 })
    check((await page.$$(`${pane} .rv-q`)).length === 1 && !(await page.textContent(`${pane} .rv-card`))?.includes('Looks good'), 'a question takes the place of Next')
    await page.keyboard.press('1')
    const lines = () => page.$$eval(`${pane} .rf-ln .rf-src`, (ls) => ls.map((l) => l.textContent).join())
    await page.waitForFunction(() => /** @type {HTMLElement} */ (document.querySelector('#reviewpane .rf-pic'))?.clientHeight > 60, null, { timeout: 5000 })
    await page.$eval(`${pane} .rf-page`, (f) => { /** @type {any} */ (f).kept = true })
    await write({ do: 'ask', question: { id: 'tier', title: 'Inline or deep?', recommended: 1, options: [{ label: 'Inline', detail: 'One pass.' }, { label: 'Deep' }] } })
    await page.waitForSelector(`${pane} .rv-q:not(.calm)`, { timeout: 5000 })
    check(await page.isHidden(`${pane} .rv-own`), 'an answer needs no second button')
    check(!(await page.textContent(`${pane} .rf-pic`))?.includes('no picture'), 'a diagram behind a linked folder is served')
    await page.waitForSelector(`${pane} .rf-page.on`, { timeout: 5000 })
    check(true, 'and shown')
    check(await lines() === '', 'beside a diagram the code waits')
    // Said in the box under it, the very words of an answer are still a message.
    await page.fill(`${pane} .rv-ask input`, 'Deep')
    await page.keyboard.press('Enter')
    await page.waitForSelector(`${pane} .rf-mine`, { timeout: 5000 })
    check((await page.textContent(`${pane} .rf-stat`)) === 'asked, not an answer', 'and a message says it is none')
    check(await page.isVisible(`${pane} .rv-q`), 'the question stays open')
    check(await page.inputValue(`${pane} .rv-ask input`) === '', 'a sent message leaves the box')
    check(await page.$eval(`${pane} .rf-page`, (f) => /** @type {any} */ (f).kept), 'and the diagram does not load again')
    if (process.env.REVIEW_SHOT) await page.screenshot({ path: `${process.env.REVIEW_SHOT}-question.png` })
    await page.focus(pane)
    await page.keyboard.press('1')
    await page.waitForSelector(`${pane} .rv-q:not(.calm)`, { state: 'detached', timeout: 5000 })
    const heard = async () => (await t.api('GET', `/api/session/${walked}/queue`)).items.map((i) => `${i.source}:${i.text}`)
    check((await heard()).join() === 'review:Yes,review-chat:Deep,review:Inline', `the agent hears which is which, got ${await heard()}`)
    await write({ do: 'ask', question: { id: 'more', title: 'And the tests?', options: [{ label: 'Skip' }, { label: 'Read them' }] } })
    await page.click(`${pane} .rv-q .rf-opt >> nth=1`)
    await page.waitForSelector(`${pane} .rv-q:not(.calm)`, { state: 'detached', timeout: 5000 })
    check((await heard()).at(-1) === 'review:Read them', 'one click gives an answer')
    await write({ do: 'ask', question: { id: 'own', title: 'What else?', options: [{ label: 'Nothing' }, { label: 'The docs' }] } })
    await page.waitForSelector(`${pane} .rv-q:not(.calm)`, { timeout: 5000 })
    await page.keyboard.press('3')
    await page.keyboard.type('Look at 1')
    await page.click(`${pane} .rv-own`)
    await page.waitForSelector(`${pane} .rv-q:not(.calm)`, { state: 'detached', timeout: 5000 })
    check((await heard()).at(-1) === 'review:Look at 1', 'and your own words have a button')

    // One visual a step: the code is asked for, and long code comes a block at a time.
    const title = () => page.textContent(`${pane} .rv-title`)
    const back = async () => { await page.focus(pane); await page.click('#reviewpane .rv-step >> nth=1') }
    await back()
    await until('the chapter to ask its question', async () => (await rows()) === 'Looks good,Not good,Show the code', { timeout: 5000 })
    check((await page.textContent(`${pane} .rv-qname`)) === 'Is two enough?', 'a chapter ends in the question it wants judged')
    await page.keyboard.press('3')
    await until('the code', async () => await lines() === 'one,two', { timeout: 5000 })
    check((await page.$$(`${pane} .rf-pic`)).length === 0, 'and then takes the place of the diagram')
    await page.keyboard.press('ArrowLeft')
    await page.waitForSelector(`${pane} .rf-pic`, { timeout: 5000 })
    await page.keyboard.press('ArrowRight')
    await page.keyboard.press('ArrowRight')
    await until('the long chapter', async () => (await lines()).startsWith('row 1,') && (await rows()).startsWith('Next block'), { timeout: 5000 })
    check(!(await page.textContent(`${pane} .rv-say`))?.includes('nobody asked'), 'long text is folded to its first paragraph')
    if (process.env.REVIEW_SHOT) await page.screenshot({ path: `${process.env.REVIEW_SHOT}-block.png` })
    // Every step fits the window it is in, whatever its size, and no row is lost between them.
    const was = page.viewportSize() ?? { width: 1400, height: 900 }
    const over = () => page.$eval(`${pane} .rv-body`, (b) => {
      const wide = [...b.querySelectorAll('.rf-codebody')].some((c) => c.scrollWidth > c.clientWidth)
      return wide ? 'a line runs out' : b.scrollHeight > b.clientHeight ? `${b.scrollHeight - b.clientHeight}px too tall` : ''
    })
    for (const [width, height] of [[1920, 1200], [1500, 950], [1280, 800], [1200, 700]]) {
      await page.setViewportSize({ width, height })
      await back()
      await page.waitForSelector(`${pane} .rf-page.on`, { timeout: 5000 })
      const bad = /** @type {string[]} */ ([])
      const look = async (/** @type {string} */ what) => { await page.waitForTimeout(120); const o = await over(); if (o) bad.push(`${what}: ${o}`) }
      await page.waitForTimeout(120)
      // It has talk under it, so what has to fit is the diagram itself.
      const cut = await page.$eval(`${pane} .rv-look`, (l) => l.getBoundingClientRect().bottom - (l.closest('.rv-body')?.getBoundingClientRect().bottom ?? 0))
      if (cut > 0) bad.push(`diagram: ${cut}px too tall`)
      if (process.env.REVIEW_SHOT) await page.screenshot({ path: `${process.env.REVIEW_SHOT}-diagram-${width}.png` })
      await page.keyboard.press('ArrowRight')
      const seen = []
      for (let n = 1; n < 20; n++) {
        await look(`block ${n}`)
        seen.push(...(await lines()).split(','))
        if (!(await rows()).startsWith('Next block')) break
        await page.keyboard.press('ArrowRight')
      }
      if (process.env.REVIEW_SHOT) await page.screenshot({ path: `${process.env.REVIEW_SHOT}-${width}.png` })
      check(!bad.length, `every step fits ${width}x${height}, got ${bad.join('; ') || 'no overflow'}`)
      check(seen.length === 60 && seen.at(-1) === 'row 60', `and the blocks hold every row once, got ${seen.length}`)
    }
    await page.setViewportSize(was)
    check(await rows() === 'Looks good,Not good', `the last chapter goes on too while the review runs, got ${await rows()}`)
    await page.keyboard.press('1')
    await page.waitForSelector(`${pane} .rv-title >> text=The review is still running`, { timeout: 5000 })
    check(await rows() === '', 'to a page that waits for the findings, with no verdict to give yet')
    if (process.env.REVIEW_SHOT) await page.screenshot({ path: `${process.env.REVIEW_SHOT}-waiting.png` })
    await page.keyboard.press('ArrowLeft')
    check(await page.frames().find((f) => f.url().endsWith('/flow.html'))?.evaluate(() => getComputedStyle(document.documentElement).overflow) !== 'visible', 'and a diagram has no bars of its own')

    // A screenshot stands over the code, zoomed to its part, and the code still fits.
    await page.screenshot({ path: path.join(plans, 'review/77/list.png') })
    const seenAt = { show: '.plan/review/77/list.png', caption: 'The list, after this change', area: [70, 10, 12, 6] }
    await write({ do: 'chapters', chapters: [...chapters.slice(0, 2), { ...chapters[2], shot: seenAt }] })
    for (const [width, height] of [[1200, 700], [1400, 900], [1500, 950]]) {
      await page.setViewportSize({ width, height })
      await back()
      await page.waitForSelector(`${pane} .rf-page.on`, { timeout: 5000 })
      await page.keyboard.press('ArrowRight')
      await page.waitForSelector(`${pane} .rf-ln`, { timeout: 5000 })
      // Too low for both: its caption alone, and the code has the room.
      if (height === 700) {
        const low = [await page.textContent(`${pane} .rv-look .rv-fold`), await over()]
        check(low.join() === `${seenAt.caption},`, `in a low window the screenshot waits behind its caption, got ${low}`)
        await page.click(`${pane} .rv-look .rv-fold`)
      }
      const drawn = await page.waitForSelector(`${pane} .rv-shot[data-loaded]`, { timeout: 5000 }).then(() => true, () => false)
      check(drawn, `the screenshot is over the code at ${width}x${height}`)
      if (!drawn || height === 700) continue
      const at = await page.$eval(`${pane} .rv-shot`, (b) => {
        const [box, spot] = [b, /** @type {Element} */ (b.querySelector('.rv-spot'))].map((e) => e.getBoundingClientRect())
        const code = document.querySelector('#reviewpane .rf-code')?.getBoundingClientRect()
        return !!box && !!spot && !!code && spot.width > 0 && spot.left >= box.left && spot.right <= box.right
          && spot.top >= box.top && spot.bottom <= box.bottom && box.bottom < code.top
      })
      check(at, 'with the part it is about in sight')
      const bad = /** @type {string[]} */ ([])
      const seen = []
      for (let n = 1; n < 30; n++) {
        await page.waitForTimeout(80)
        const o = await over()
        if (o) bad.push(`block ${n}: ${o}`)
        seen.push(...(await lines()).split(','))
        if (process.env.REVIEW_SHOT && n === 1) await page.screenshot({ path: `${process.env.REVIEW_SHOT}-shot-${width}.png` })
        if (!(await rows()).startsWith('Next block')) break
        await page.keyboard.press('ArrowRight')
      }
      check(!bad.length && seen.length === 60, `every block fits under it, got ${bad.join('; ') || 'no overflow'} and ${seen.length} rows`)
    }
    const tall = () => page.$eval(`${pane} .rv-shot`, (b) => b.clientHeight)
    const small = await tall()
    await page.click(`${pane} .rv-shot`)
    check(await tall() > small, 'a press shows the whole screenshot')
    if (process.env.REVIEW_SHOT) await page.screenshot({ path: `${process.env.REVIEW_SHOT}-shot-whole.png` })
    await page.click(`${pane} .rv-shot`)
    check(await tall() === small && await page.evaluate(() => document.activeElement?.id) === 'reviewpane', 'and another the part again, with the keys back')
    await page.setViewportSize(was)
    await write({ do: 'chapters', chapters })
    await page.waitForSelector(`${pane} .rv-shot`, { state: 'detached', timeout: 5000 })
    check(true, 'and a chapter without one has none')

    // An answer draws too, beside the chapter and without touching what is there.
    await back()
    await page.waitForSelector(`${pane} .rf-pic`, { timeout: 5000 })
    await page.fill(`${pane} .rv-ask input`, 'How does it flow?')
    await page.focus(`${pane} .rv-ask input`)
    await page.keyboard.press('Enter')
    await until('the message', async () => (await heard()).at(-1) === 'review-chat:How does it flow?', { timeout: 5000 })
    await write({ do: 'say', text: 'Like this.', show: '.plan/review/77/flow.html' })
    await page.waitForSelector(`${pane} .rv-talk .rf-page.on`, { timeout: 5000 })
    await page.$eval(`${pane} .rv-talk .rf-page`, (f) => { /** @type {any} */ (f).kept = true })
    if (process.env.REVIEW_SHOT) { await page.waitForTimeout(300); await page.screenshot({ path: `${process.env.REVIEW_SHOT}-answer.png` }) }
    await write({ do: 'say', text: 'Or in numbers.', chart: { source: 'counted', unit: 'ms', bars: [{ label: 'Before', value: 40 }, { label: 'Now', value: 4 }] } })
    await page.waitForSelector(`${pane} .rv-talk .rf-chart`, { timeout: 5000 })
    check(await page.$eval(`${pane} .rv-talk .rf-page`, (f) => /** @type {any} */ (f).kept), 'an answer brings its own diagram, and the next one leaves it be')

    await write({ do: 'findings', findings: [
      { n: 1, chapter: 1, critical: true, title: 'It stops at two', text: 'Three is there.', at: 'walked.txt:2' },
      { n: 2, chapter: 1, title: 'A matter of taste' },
    ] })
    await until('the findings', async () => !(await page.textContent(`${pane} .rv-where`))?.includes('still running'), { timeout: 5000 })
    await back()
    await page.keyboard.press('1')
    await page.waitForSelector(`${pane} .rv-find >> text=It stops at two`, { timeout: 5000 })
    await until('the lines around the finding', async () => await lines() === 'one,two,three', { timeout: 5000 })
    check((await page.$$(`${pane} .rv-find`)).length === 1, 'a finding is a step of its own, beside its lines')
    check((await page.$$(`${pane} .rv-talk > *`)).length === 0, 'and the talk stays on the step it was about')
    if (process.env.REVIEW_SHOT) await page.screenshot({ path: `${process.env.REVIEW_SHOT}-finding.png` })
    // A review that is done is your turn, also while the agent's turn still runs.
    const says = await page.evaluate(async (id) => {
      const { currentSession, dotClass, stateLabel } = await import('/js/core.js')
      const s = currentSession()
      if (s?.id !== id || !s.review) return []
      const as = (/** @type {boolean} */ waiting, /** @type {boolean} */ ready) => {
        const one = { ...s, state: { state: /** @type {const} */ ('working') }, queue: { ...s.queue, waiting }, review: { version: 1, open: 0, ready, posted: null } }
        return `${stateLabel(one)} ${dotClass(one)}`
      }
      return [as(true, true), as(false, true), as(true, false)]
    }, walked)
    check(says.join() === 'question blocked,working working,working working', `a review that is ready asks for you in the rail, got ${says.join()}`)
    // A file's name opens its diff there, and Escape is back on the step you were on.
    for (const name of ['.rv-at', '.rv-more .rf-codepath']) {
      await page.evaluate(async () => { (await import('/js/diff.js')).state.base = 'head' })
      await page.click(`${pane} ${name}`)
      await page.waitForSelector('#overlay.on #diffbody .ln.goto', { timeout: 5000 })
      const at = await page.evaluate(async () => {
        const { state } = await import('/js/diff.js')
        return `${state.path} ${state.base} ${document.querySelector('#diffbody .ln.goto s')?.textContent}`
      })
      check(at === `walked.txt upstream ${name === '.rv-at' ? 'two' : 'one'}`, `${name} opens the branch's diff at its line, got ${at}`)
      if (process.env.REVIEW_SHOT) await page.screenshot({ path: `${process.env.REVIEW_SHOT}-diff.png` })
      await page.keyboard.press('Escape')
      await until('the review again', async () => !(await page.$('#overlay.on')), { timeout: 5000 })
      check(await page.isVisible(`${pane} .rv-find`) && await page.evaluate(() => document.activeElement?.id) === 'reviewpane', 'and Escape is back on the finding, with the keys')
    }
    check((await page.$$(`${pane} .rv-body .oqopt`)).length === 0 && await rows() === 'Keep,Drop,Ask about it', 'a finding is decided in the box at the bottom')
    // The first is kept with its number, which hands the numbers to the second.
    await page.focus(pane)
    await page.keyboard.press('1')
    await page.waitForSelector(`${pane} .rv-find >> text=A matter of taste`, { timeout: 5000 })
    // The arrows go over the rows, and a session you come back to still has them.
    const marked = () => page.$$eval(`${pane} .rv-card .rf-opt.marked .ol`, (os) => os.map((o) => o.textContent).join())
    await page.click(`#rail .sess[data-id="${session}"]`)
    await page.waitForSelector(pane, { state: 'hidden', timeout: 5000 })
    await page.click(`#rail .sess[data-id="${walked}"]`)
    await page.waitForSelector(`${pane}:not([hidden]) .rv-card .rf-opt`, { timeout: 5000 })
    const went = [await marked()]
    for (const key of ['ArrowDown', 'ArrowDown']) { await page.keyboard.press(key); went.push(await marked()) }
    // Also from the box to ask in, while there is nothing in it.
    await page.focus(`${pane} .rv-ask input`)
    await page.keyboard.press('ArrowUp')
    went.push(await marked())
    check(went.join() === ',Keep,Drop,Keep', `up and down go over the rows, got ${went.join()}`)
    // What you said about one is there when you come back to it.
    await page.keyboard.press('ArrowLeft')
    await until('the decided finding', async () => (await page.textContent(`${pane} .rv-qname`)) === 'You decided this one', { timeout: 5000 })
    check(await page.textContent(`${pane} .rv-card .rf-opt.marked .ol`) === 'Keep' && !!(await page.textContent(`${pane} .rv-find`))?.includes('you kept it'), 'a finding you answered says so')
    await page.keyboard.press('Enter')
    await page.waitForSelector(`${pane} .rv-find >> text=A matter of taste`, { timeout: 5000 })
    await page.keyboard.press('2')
    await until('the next chapter', async () => await title() === '2It is long', { timeout: 5000 })
    check(true, 'the last finding of a page goes on to the next page')
    await page.keyboard.press('2')
    await page.waitForFunction(() => document.querySelector('#reviewpane .rv-where')?.textContent?.startsWith('Finish'), null, { timeout: 5000 })
    check(true, 'and looks good skips the blocks that are left')
    await page.waitForSelector(`${pane} .rv-listrow.dropped`, { timeout: 5000 })
    check(await lines() === '', 'what no chapter names stays folded')
    await page.click(`${pane} .rv-fold`)
    await until('the rest', async () => await lines() === 'nobody names me,three', { timeout: 5000 })
    check(true, 'and opens on the last page')
    if (process.env.REVIEW_SHOT) await page.screenshot({ path: `${process.env.REVIEW_SHOT}-finish.png` })
    await page.focus(pane)
    await page.keyboard.press('2')
    await until('the verdict to reach the agent', async () => (await heard()).some((h) => h.includes('Verdict: request changes. Keep: 1. Dropped: 2.')), { timeout: 5000 })
    await write({ do: 'draft', draft: { body: 'Please count on.', comments: [{ path: 'walked.txt', line: 2, body: 'Three is **missing**.' }] } })
    await page.waitForSelector(`${pane} .rv-draft`, { timeout: 5000 })
    check(!(await heard()).some((h) => h.startsWith('review-post')), 'a draft on screen posts nothing')
    if (process.env.REVIEW_SHOT) await page.screenshot({ path: `${process.env.REVIEW_SHOT}-draft.png` })
    check((await rows()).startsWith('Post to #77,Change the verdict'), 'posting is the first row of the same box')
    await page.waitForTimeout(900)
    await page.focus(pane)
    await page.keyboard.press('1')
    await until('Post to reach the agent', async () => (await heard()).some((h) => h.startsWith('review-post')), { timeout: 5000 })
    const out = await t.api('GET', `/api/session/${walked}/review-payload`)
    check(out.event === 'REQUEST_CHANGES' && out.comments.length === 1 && out.body === 'Please count on.', 'what goes out is what was on screen')
    // The app started again knows no page you were on, and a review with a verdict is not a new one.
    const again = await browser.newPage({ viewport: { width: 1400, height: 900 } })
    await again.goto(`http://127.0.0.1:${t.port}/`)
    await again.click(`#rail .sess[data-id="${walked}"]`)
    await again.waitForSelector(`${pane}:not([hidden]) .rv-title`, { timeout: 5000 })
    check(await again.textContent(`${pane} .rv-title`) === 'Finish the review', `a review with a verdict opens at its end after a restart, got ${await again.textContent(`${pane} .rv-title`)}`)
    await again.close()
    await page.focus(pane)
    await page.keyboard.press('Escape')
    check(await page.isHidden(pane) && await page.evaluate(() => !!document.activeElement?.closest('#termwrap .xterm')), 'Esc goes to the agent, with the keys')
    // Ctrl on both platforms, also out of a half-typed box, and never from a drawer shell.
    const reopen = async () => {
      await page.click('#ctxtabs .ctxtab >> text=Review')
      await page.waitForSelector(`${pane}:not([hidden]) .rv-ask input`, { timeout: 5000 })
    }
    await reopen()
    await page.fill(`${pane} .rv-ask input`, 'half a')
    await page.keyboard.press(chord('Shift+d'))
    await page.waitForSelector('#overlay.on', { timeout: 5000 })
    await page.keyboard.press('Control+d')
    check(await page.isVisible(pane), 'Ctrl+D leaves the review alone under a diff')
    await page.keyboard.press('Escape')
    await until('the diff to close', async () => !(await page.$('#overlay.on')), { timeout: 5000 })
    await page.focus(`${pane} .rv-ask input`)
    await page.keyboard.press('Control+d')
    check(await page.isHidden(pane), 'Ctrl+D closes the review, also from a box with text in it')
    await page.evaluate(async () => {
      const { terms } = await import('/js/core.js')
      const entry = [...terms.values()].find((e) => e.term.textarea === document.activeElement)
      entry?.term.onData((d) => { document.body.dataset.typed = d })
    })
    await page.keyboard.press('Control+d')
    check(await page.evaluate(() => document.body.dataset.typed) === '\x04', 'and the next Ctrl+D is the agent\'s')
    await reopen()
    await page.keyboard.press(chord('.'))
    await page.waitForSelector('#drawerbody .xterm-helper-textarea', { timeout: 10_000 })
    await page.focus('#drawerbody .xterm-helper-textarea')
    await page.keyboard.press('Control+d')
    check(await page.isVisible(pane), 'and in a drawer shell it stays the EOF')
    // A second round has no intent: its first page is a point, numbered and asked about.
    await write({ do: 'chapters', again: true, chapters: chapters.slice(1) })
    await page.click(`${pane} .rv-step >> nth=0`)
    await until('the open point', async () => await title() === '1It counts to two', { timeout: 5000 })
    check((await page.textContent(`${pane} .rv-where`))?.startsWith('Since your last review, 1 of 2') && (await page.textContent(`${pane} .rv-qname`)) === 'Is two enough?',
      `a second round opens on a point, got ${await page.textContent(`${pane} .rv-where`)}`)
    if (process.env.REVIEW_SHOT) await page.screenshot({ path: `${process.env.REVIEW_SHOT}-again.png` })
    await write({ do: 'posted', url: 'https://example.com/r' })
    await page.waitForSelector('#toaststack .toast >> text=review posted', { timeout: 5000 })
    await until('a posted review to close its session', async () => !(await t.session(walked)).alive, { timeout: 15_000 })
    await until('the page to go on', () => page.evaluate(async (id) => (await import('/js/core.js')).selected !== id, walked), { timeout: 5000 })
    check(true, 'a posted review closes its session, and the page goes on')
    fs.rmSync(plans, { recursive: true })
    await page.click(`#rail .sess[data-id="${session}"]`)
  }

  /* **The row of the session being recorded wears the mic**, beside its state and not
     in its place, and loses it at Stop. The host is played here, since a browser
     tab cannot record; no snapshot moves, so this is also the rail hearing of it. */
  {
    await page.click('#ctxtabs button:nth-child(1)')
    const marks = () => page.$$eval('#rail .sess-rec', (ms) => ms.map((m) => m.closest('.sess')?.getAttribute('data-id')))
    const word = () => page.textContent(`#rail .sess[data-id="${session}"] .sess-state`)
    const before = await word()
    check((await marks()).length === 0, 'no row wears the mic while nothing records')
    let recording = /** @type {any} */ ({ state: 'recording', checkout: await page.evaluate(async () => (await import('/js/core.js')).activeCheckout().path), session, started_ms: Date.now() })
    await page.route('**/api/host/voice', (r) => r.fulfill({ json: { supported: true, on: true, window: true, model: { state: 'ready' }, recording } }))
    const refresh = () => page.evaluate(async () => (await import('/js/voice.js')).refresh())
    await refresh()
    check((await marks()).join() === session, `only the recorded row wears the mic, got ${JSON.stringify(await marks())}`)
    check(await word() === before, 'and its state word stays')
    if (process.env.REC_SHOT) await page.screenshot({ path: process.env.REC_SHOT })
    recording = { state: 'transcribing', checkout: recording.checkout, session, seconds: 5 }
    await refresh()
    check((await marks()).length === 0, 'the mic goes at Stop, while the transcript is still being made')
    recording = { state: 'idle' }
    await refresh()
    await page.unroute('**/api/host/voice')
    await refresh()
  }

  /* **The Phone tab draws the one part that is true**. The host is played here: a
     real pairing is `relay.mjs`. */
  {
    const shown = () => page.$$eval('#setphoneoff,#setphonepairing,#setphonepaired', (ps) =>
      ps.filter((p) => /** @type {HTMLElement} */ (p).offsetParent).map((p) => p.id).join())
    await page.click('#gearbtn')
    await page.waitForSelector('#settings:not([hidden])', { timeout: 5000 })

    const url = 'https://relay.example'
    let relay = /** @type {any} */ ({ state: 'off', why: null })
    /** @type {any[]} */
    const pressed = []
    await page.route('**/api/host/relay', (r) => r.fulfill({ json: relay }))
    await page.route('**/api/host/relay/*', (r) => {
      pressed.push([r.request().url().split('/').pop(), r.request().postDataJSON()])
      return r.fulfill({ json: { ok: true } })
    })
    const see = async (/** @type {string} */ name, /** @type {any} */ next, /** @type {string} */ part) => {
      relay = next
      await until(`the Phone tab to be ${name}`, async () => await shown() === part, { timeout: 6000 })
      if (process.env.PHONE_SHOT) await page.screenshot({ path: `${process.env.PHONE_SHOT}-${name}.png` })
    }
    await page.click('#gearbtn')
    await page.click('#gearbtn')
    await page.click('#settabphone')
    await see('off', relay, 'setphoneoff')
    await page.fill('#setphoneurl', url)
    await page.route('**/api/host/relay/pair', (r) => r.fulfill({ status: 400, json: { error: 'no such relay' } }), { times: 1 })
    await page.click('#setphonepair')
    await until('the refusal', async () => await page.textContent('#setphonewhy') === 'no such relay', { timeout: 5000 })
    await page.evaluate(async () => (await import('/js/phone.js')).load())
    check(await page.textContent('#setphonewhy') === 'no such relay', 'a refusal outlives the next read')
    await page.click('#setphonepair')
    check(JSON.stringify(pressed) === JSON.stringify([['pair', { url, public_url: null }]]), `the button asks for a code, got ${JSON.stringify(pressed)}`)

    const link = `orchd:pair?key=k&secret=s&relay=${url}`
    await see('pairing', { state: 'pairing', url, link, code: { size: 21, path: 'M0 0h1v1h-1z' }, why: 'the relay cannot be reached' }, 'setphonepairing')
    check(await page.$$eval('#setphonecode svg', (s) => s.length) === 1, 'the code is a picture')
    check(await page.textContent('#setphonelink') === link, 'and text, for a phone that cannot scan')
    check((await page.textContent('#setphonewhy'))?.includes('cannot be reached'), 'and a relay that is away is said')

    await see('paired', { state: 'paired', url, public_url: url, online: true, why: null }, 'setphonepaired')
    check(await page.textContent('#setphonestate') === 'online', 'a paired desktop says that it is online')
    check(await page.$$eval('#setphonecode svg', (s) => s.length) === 0, 'and the code is gone from the page')
    await page.click('#setphoneunpair')
    check(pressed.at(-1)?.[0] === 'unpair', 'Unpair asks the host')
    await page.unroute('**/api/host/relay')
    await page.unroute('**/api/host/relay/*')
    // A phone is notified only when nobody is here, and this page is what knows.
    const said = /** @type {boolean[]} */ ([])
    await page.route('**/api/host/desk', (r) => { said.push(r.request().postDataJSON().here); return r.fulfill({ json: { ok: true } }) })
    await page.evaluate(() => { document.hasFocus = () => false; dispatchEvent(new Event('blur')) })
    await until('the page to say that you left', () => said.at(-1) === false)
    await page.evaluate(() => { document.hasFocus = () => true })
    await page.mouse.move(300, 300)
    await page.mouse.move(310, 310)
    await until('and that you are back', () => said.at(-1) === true)
    check(said.filter((here) => here).length === 1, 'the host hears that somebody is at the desktop, and not for each move')
    await page.unroute('**/api/host/desk')
    await until('the real host, which is on no relay', async () => await shown() === 'setphoneoff', { timeout: 5000 })
    await page.click('#gearbtn')
  }

  /* **Restart from a row's menu selects that row.** You restart a session to
     watch it come back, and a menu opened on another row left the old one on
     screen. Last, because the restart respawns that session's agent. */
  const other = await page.evaluate(async () => {
    const core = await import('/js/core.js')
    return core.snap.sessions.find((s) => s.alive && s.id !== core.selected)?.id ?? null
  })
  if (other) {
    await page.click(`#rail .sess[data-id="${other}"]`, { button: 'right' })
    await page.waitForSelector('#ctxmenu:not([hidden]) button', { timeout: 5000 })
    let pressed = false
    for (const item of await page.$$('#ctxmenu button')) {
      if ((await item.textContent())?.trim() === 'restart') { await item.click(); pressed = true; break }
    }
    check(pressed, 'a live row offers restart')
    check(await page.evaluate(async () => (await import('/js/core.js')).selected) === other,
      'restart from a row menu selects that session')
  } else {
    check(false, 'no second live session to restart')
  }

  /* **The placeholder and the session it stands for are one row.** The create's
     answer and the snapshot race, so both orders are forced: two rows at once, or
     a frame with none, is the list jumping under the pointer. */
  {
    const p = await browser.newPage({ viewport: { width: 1400, height: 900 }, reducedMotion: 'no-preference' })
    /** @type {(() => void)[] | null} */
    let held = null
    await p.routeWebSocket(/.*/, (ws) => {
      const server = ws.connectToServer()
      server.onMessage((m) => { if (held) held.push(() => ws.send(m)); else ws.send(m) })
    })
    await p.goto(`http://127.0.0.1:${t.port}/`, { waitUntil: 'domcontentloaded' })
    await p.waitForFunction(() => document.body.classList.contains('ready'), null, { timeout: 15_000 })
    const sleep = (/** @type {number} */ ms) => new Promise((r) => { setTimeout(r, ms) })

    // 60ms lands the handover inside the row's own opening, 600ms after it.
    for (const first of ['snapshot', 'answer']) for (const gap of [60, 600]) {
      await p.route('**/api/worktree', async (route) => {
        if (first === 'answer') held = []
        const response = await route.fetch()
        if (first === 'snapshot') await sleep(gap)
        await route.fulfill({ response })
        if (first === 'answer') {
          await sleep(gap)
          const late = held ?? []
          held = null
          for (const send of late) send()
        }
      })
      await p.evaluate(() => {
        const rows = () => /** @type {HTMLElement[]} */ ([...document.querySelectorAll('#rail .sess')])
        const had = new Set(rows().map((r) => r.dataset.id))
        const anchor = rows()[0].dataset.id
        const w = /** @type {any} */ (window)
        /** @type {any[]} */
        const frames = []
        // Its own list, so a sampler outlived by the next round cannot write into it.
        w.frames_ = frames
        const look = () => {
          const row = /** @type {HTMLElement} */ (document.querySelector(`#rail .sess[data-id="${anchor}"]`))
          const box = /** @type {HTMLElement} */ (row.parentElement)
          frames.push({
            made: rows().filter((r) => !had.has(r.dataset.id)).length,
            real: rows().some((r) => r.dataset.id && !had.has(r.dataset.id)),
            top: row.getBoundingClientRect().top - box.getBoundingClientRect().top,
          })
          if (w.frames_ === frames) requestAnimationFrame(look)
        }
        look()
      })
      await p.click('#rail .ws-add .addbtn')
      await p.waitForFunction(() => /** @type {any} */ (window).frames_.at(-1).real, null, { timeout: 30_000 })
      await sleep(gap + 500)
      const frames = await p.evaluate(() => { const w = /** @type {any} */ (window); const done = w.frames_; w.frames_ = null; return done })
      await p.unroute('**/api/worktree')
      const shown = frames.slice(frames.findIndex((/** @type {any} */ f) => f.made > 0))
      const counts = [...new Set(shown.map((/** @type {any} */ f) => f.made))]
      const back = Math.max(0, ...shown.slice(1).map((/** @type {any} */ f, /** @type {number} */ i) => shown[i].top - f.top))
      const name = `${first} first, ${gap}ms apart`
      check(counts.join() === '1', `${name}: one row from press to session, saw ${counts.join(', ')}`)
      check(back < 1, `${name}: the rows below never move back up, moved ${Math.round(back)}px`)
    }
    await p.close()
  }

  console.log(`\npage-check: ${failed ? 'FAILED' : 'ok'}`)
} catch (e) {
  failed = true
  throw e
} finally {
  await browser?.close()
  await t.finish({ keep: failed || keep })
}

process.exit(failed ? 1 : 0)
