// The README video: one story in one take. You run a team of agents and step in only
// where one needs you. `run.mjs` starts it, after `stage.mjs` has set the stage.
//
// Rows are found by the names `stage.mjs` gives them, never by id, so the script
// survives a fresh set of sessions.
import { test, createHumanCursor } from '@argo-video/cli';
import { readFileSync, rmSync } from 'node:fs';

const env = (name: string) => {
  const v = process.env[name];
  if (!v) throw new Error(`${name} is not set; run this through tools/video/run.mjs`);
  return v;
};

const BLOCK = '#rail .co-block';
const LIVE = 'button.sess:not(.arc)[data-id]';
type Rect = { left: number; top: number; width: number; height: number };

/** The daemons, for what happens off camera: agents that are given work, or stopped. */
type Checkout = { port: number; token: string };
const DAEMONS = JSON.parse(env('CHECKOUTS')) as Checkout[];
async function api(at: number, method: string, route: string, body?: unknown) {
  const c = DAEMONS[at]!;
  const r = await fetch(`http://127.0.0.1:${c.port}${route}`, {
    method,
    headers: { 'x-orch-token': c.token, origin: env('ORCHD_VIDEO_BASE'), 'content-type': 'application/json' },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  if (!r.ok) throw new Error(`${route}: ${r.status} ${await r.text()}`);
  return r.json();
}
type Session = { id: string; workspace: string; state: { state: string; reason?: string } };
const sessions = async (at: number) => (await api(at, 'GET', '/api/state')).sessions as Session[];
async function tell(at: number, workspace: string, text: string) {
  const s = (await sessions(at)).find((x) => x.workspace === workspace);
  if (!s) throw new Error(`no session in ${workspace}; run stage.mjs first`);
  await api(at, 'POST', `/api/session/${s.id}/tell`, { text });
}

test('readme', async ({ page, narration }) => {
  test.setTimeout(300_000);
  /* **Every action is bounded.** A click that something covers waits for the
     element forever by default, and a take that hangs is a take that recorded
     four minutes of one frame before the test timeout ended it. */
  page.setDefaultTimeout(10_000);
  const beat = (ms: number) => page.waitForTimeout(ms);
  const board = `/?token=${env('HOST_TOKEN')}`;
  const first = page.locator(BLOCK).nth(0);
  const row = (name: string) => page.locator(`#rail ${LIVE}`, { hasText: name }).first();

  const box = (sel: string): Promise<Rect | null> => page.evaluate((s) => {
    const r = [...document.querySelectorAll(s)].map((e) => e.getBoundingClientRect()).filter((x) => x.width);
    if (!r.length) return null;
    const l = Math.min(...r.map((x) => x.left));
    const t = Math.min(...r.map((x) => x.top));
    return { left: l, top: t, width: Math.max(...r.map((x) => x.right)) - l, height: Math.max(...r.map((x) => x.bottom)) - t };
  }, sel);
  /* A camera move as a box rather than a selector: `zoomTo` frames one element,
     and the shots here want a union (the rows and the add row) or a band (the PR
     pane sits on the bottom edge, where a zoom centred on it cannot centre). */
  const camera = (r: Rect | null, scale: number, holdMs: number) => {
    if (!r) return;
    narration.recordCameraMove({
      x: Math.round(r.left + r.width / 2), y: Math.round(r.top + r.height / 2),
      w: Math.round(r.width), h: Math.round(r.height), durationMs: 600, scale, holdMs,
    });
  };
  const bothBlocks = () => page.waitForFunction(([b, l]) => {
    const blocks = document.querySelectorAll(b as string);
    return blocks.length >= 2 && [...blocks].every((x) => x.querySelector(l as string));
  }, [BLOCK, LIVE], { timeout: 30_000 });

  /* **Two things in the page are the recording machine's, not the product's.**
     WebGL goes, so the terminal is drawn by xterm's DOM renderer: that is how the
     Linux app draws it anyway. And the bars about this machine go, a Claude Code
     that is behind or a second install: they sat over the pane headers. */
  await page.addInitScript(() => {
    const get = HTMLCanvasElement.prototype.getContext;
    // @ts-ignore: one function standing in for every overload of getContext
    HTMLCanvasElement.prototype.getContext = function (kind: string, ...rest: unknown[]) {
      return /webgl/i.test(kind) ? null : get.call(this, kind, ...rest);
    };
    const hide = () => {
      const s = document.createElement('style');
      s.textContent = '#agentbar,#machinebar{display:none!important}';
      document.head.append(s);
    };
    if (document.head) hide();
    else document.addEventListener('DOMContentLoaded', hide);
  });

  // --- off camera: warm the board once (fonts, sockets), then go dark ---
  await page.goto(board);
  await bothBlocks();
  /* `about:blank` before the splash, not the board's own URL: drawn over the
     board's URL, the later `#splash` navigation is a hash change and never loads
     the board at all. */
  await page.goto('about:blank');
  await page.setContent('<html style="background:#101010"><body style="margin:0"></body></html>');
  await narration.startRecording(page);

  // 1. the splash, then the board, with agents already at work in two projects
  narration.mark('start');
  await page.setContent(readFileSync(env('SPLASH'), 'utf8'));
  // Long enough to be at it until the last scene, and nothing they write is kept.
  await Promise.all([
    tell(0, 'stock-history', 'Now write tests for every function in src/inventory.js, run them, and fix what they find. Do not commit.'),
    tell(1, 'theme-preset', 'Read all of web/js/theme.js and web/app.css, and check that every colour in Dusk has enough contrast. Do not commit.'),
    tell(1, 'slow-tests', 'Read the tests of crates/orchd/src one file at a time, and list the ten that wait the longest. Change nothing.'),
  ]);
  await beat(1700);
  await page.goto(`${board}#splash`);
  await bothBlocks();
  /* Under the splash: the board opens on the review, on its last page. Turn that back to
     the first page and leave an agent open instead. */
  const press = (l: ReturnType<typeof page.locator>) => l.evaluate((e) => (e as HTMLElement).click());
  await press(row('Review #'));
  await page.locator('#reviewpane .rv-title').waitFor({ state: 'attached' });
  await press(page.locator('#reviewpane .rv-step').first());
  await press(row('Why are the tests slow'));
  await page.waitForFunction(() => !document.documentElement.classList.contains('from-splash'), null, { timeout: 8000 })
    .catch(() => {});
  const cursor = await createHumanCursor(page, { seed: 'orchd-readme', size: 26 });

  // 2. the team: one row per agent, and each one is at something else
  narration.mark('team');
  // Two of them get to a question while the next scene runs.
  await Promise.all([
    tell(0, 'low-stock', 'Let stockReport() flag products that run low. Ask me what counts as low before you start.'),
    tell(1, 'rail-hints', 'Show the shortcut next to + Worktree only while you hover it. Ask me how long it should stay before you start.'),
  ]);
  await beat(300);
  camera(await box(`${BLOCK} ${LIVE}`), 1.5, 1500);
  await beat(2300);
  await cursor.click(row('A softer dark theme'));
  await beat(700);
  await cursor.click(row('Keep a stock history'));
  await beat(700);

  // 3. two more: Claude Code from the keyboard, Codex from the menu
  narration.mark('spawn');
  const mod = process.platform === 'darwin' ? 'Meta' : 'Control';
  for (const [agent, task] of [['claude', 'add a csv export, with tests'], ['codex', 'write a readme, and run every example']]) {
    const before = await page.locator(`#rail ${LIVE}`).count();
    if (agent === 'codex') {
      const add = first.locator('.addbtn').first();
      await cursor.moveTo(add);
      await add.click({ button: 'right' });
      await beat(500);
      await cursor.click(page.locator('.ctxmenu-item', { hasText: 'Codex' }).first());
    } else await page.keyboard.press(`${mod}+n`);
    await page.waitForFunction(([q, n]) => document.querySelectorAll(q as string).length > (n as number),
      [`#rail ${LIVE}`, before], { timeout: 10_000 }).catch(() => console.error('no new session'));
    // Its prompt, not just its pane: keys typed before it are lost.
    await page.waitForFunction(() => [...document.querySelectorAll('#termwrap .xterm-rows')]
      .some((r) => (r as HTMLElement).offsetParent && /auto mode|Ask Codex/.test(r.textContent ?? '')), null, { timeout: 10_000 })
      .catch(() => console.error('no prompt'));
    await beat(300);
    await page.keyboard.type(task, { delay: 45 });
    await beat(250);
    await page.keyboard.press('Enter');
    await beat(400);
  }

  // 4. two agents wait on you. Their rows say so, and one key answers each.
  narration.mark('ask');
  // By name, because the review's own row says question too.
  const asking = page.locator('#rail .sess', { hasText: 'question' }).filter({ hasText: /Low stock report|Shortcut hints/ });
  for (let i = 0; i < 60 && await asking.count() < 2; i += 1) await beat(500);
  if (await asking.count() < 2) console.error('not both agents asked');
  await beat(500);
  // The one in the first project last, because the next scene is about that project's PRs.
  for (const [name, answer] of [['Shortcut hints', '2'], ['Low stock report', '1']] as const) {
    await cursor.click(asking.filter({ hasText: name }).first());
    await page.waitForFunction(() => [...document.querySelectorAll('#termwrap .xterm-rows')]
      .some((r) => (r as HTMLElement).offsetParent && /to navigate/.test(r.textContent ?? '')), null, { timeout: 6000 })
      .catch(() => console.error('that agent asks nothing'));
    const pane = await box('#termwrap');
    if (pane) camera({ ...pane, top: pane.top + pane.height * 0.55, height: pane.height * 0.45 }, 1.35, 1300);
    await beat(1900);
    await page.keyboard.press(answer);
    await beat(800);
  }

  // 5. the checks of a pull request turn red, and the rule for it starts an agent. Nobody clicks.
  const had = new Set((await sessions(0)).map((s) => s.id));
  // Asked for before the camera is there: GitHub takes two seconds to answer.
  rmSync(env('GREEN'), { force: true });
  await api(0, 'POST', '/api/prs/refresh');
  await beat(500);
  narration.mark('fix');
  // On the list, because the row that comes in at the top is what there is to see.
  camera(await first.boundingBox().then((r) => r && { left: r.x, top: r.y, width: r.width, height: r.height }), 2, 4300);
  let fixer: Session | undefined;
  for (let i = 0; i < 40 && !fixer; i += 1) {
    await beat(250);
    fixer = (await sessions(0)).find((s) => !had.has(s.id));
  }
  if (!fixer) console.error('the rule started no session');
  // The bolt says a rule started it, and its card says which one.
  const started = page.locator('#rail .sess', { hasText: '#21' }).first();
  await started.waitFor();
  await beat(700);
  await cursor.moveTo(started.locator('.sess-auto'));
  await beat(1700);
  await cursor.click(started);
  await beat(1900);

  // 6. every rule there is
  narration.mark('rules');
  await cursor.click(page.locator('#autobtn'));
  await page.locator('.autorow').first().waitFor();
  await beat(2400);

  // 7. a review that was ready: a chapter with a diagram, and a finding to keep
  narration.mark('review');
  const pane = page.locator('#reviewpane');
  await cursor.click(row('Review #'));
  if (await page.locator('#autopage').isVisible()) await page.keyboard.press('Escape');
  await pane.locator('.rv-title').waitFor();
  /* Before it can change a thing on GitHub: seeing it start was the scene. Not sooner,
     because ending the open session moves the page to another one, over the rules. */
  if (fixer) await api(0, 'POST', `/api/session/${fixer.id}/kill`);
  await beat(1300);
  await cursor.click(pane.locator('.rv-step').nth(1));
  await pane.locator('.rf-page.on, .rf-ln').first().waitFor().catch(() => {});
  await beat(500);
  camera(await box('#reviewpane .rf-page.on, #reviewpane .rv-title'), 1.35, 1500);
  await beat(2300);
  await page.locator('#reviewpane').focus();
  for (let i = 0; i < 12 && !(await pane.getByText('Does this go in the review?').isVisible()); i += 1) {
    await page.keyboard.press('ArrowRight');
    await beat(200);
  }
  await beat(1100);
  await cursor.moveTo(pane.getByText('Keep', { exact: true }).first());
  await beat(500);

  // 8. the comments as they would post. The take never presses it.
  narration.mark('post');
  await cursor.click(pane.locator('.rv-step').last());
  await beat(2200);

  // 9. the team again, further than it was, and then the card
  narration.mark('team2');
  await cursor.click(row('Low stock report'));
  await beat(500);
  camera(await box(`${BLOCK} ${LIVE}`), 1.4, 1300);
  await beat(2300);
  narration.mark('end');
  await page.setContent(readFileSync(env('CARD'), 'utf8'));
  await beat(3500);
  await cursor.dispose().catch(() => {});
});
