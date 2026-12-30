// Set the README video's stage: the sessions the take opens on, in the two demo clones.
//
//   node stage.mjs --port <host page port>                 # before every take
//   node stage.mjs --port <host page port> --new-review    # and write the review again
//
// It ends and deletes every other session in both checkouts, so it runs only where
// pushing is off (`docs/demo.md`): that is how it knows a clone from somebody's work.
import { spawnSync } from 'node:child_process';
import { mkdirSync, writeFileSync } from 'node:fs';

const args = process.argv.slice(2);
const port = args[args.indexOf('--port') + 1];
const die = (m) => { console.error(m); process.exit(1); };
if (!args.includes('--port') || !port) die('--port <the host page port> is required');

const base = `http://127.0.0.1:${port}`;
const token = (await (await fetch(`${base}/`)).text()).match(/token:\s*"([^"]+)"/)?.[1] ?? die('no token; is that a host?');
const { checkouts } = await (await fetch(`${base}/api/host/checkouts`, { headers: { 'x-orch-token': token } })).json();
if (checkouts.length < 2) die('the video wants two checkouts');
for (const { path } of checkouts) {
  const url = spawnSync('git', ['-C', path, 'remote', 'get-url', '--push', 'origin'], { encoding: 'utf8' }).stdout.trim();
  if (url !== 'no-push-from-demo-clone') die(`${path} can push to ${url || 'nothing'}, so it is not a demo clone; nothing was changed`);
}

const sleep = (ms) => new Promise((r) => { setTimeout(r, ms); });
async function api(at, method, route, body) {
  const c = checkouts[at];
  const r = await fetch(`http://127.0.0.1:${c.port}${route}`, {
    method,
    headers: { 'x-orch-token': c.token, origin: base, 'content-type': 'application/json' },
    body: body && JSON.stringify(body),
  });
  const text = await r.text();
  if (!r.ok) throw new Error(`${route}: ${r.status} ${text}`);
  return text ? JSON.parse(text) : null;
}
const sessions = async (at) => (await api(at, 'GET', '/api/state')).sessions;
async function until(what, ms, test) {
  for (const end = Date.now() + ms; Date.now() < end; await sleep(1000)) {
    const got = await test();
    if (got) return got;
  }
  return die(`gave up on: ${what}`);
}

/** The agents, as [checkout, workspace, name in the rail, first task, agent when it is not Claude Code]. */
const CAST = [
  [0, 'low-stock', 'Low stock report', 'Add a stockReport() to src/inventory.js that lists products by how many are left. No tests, do not commit. End with one short sentence.'],
  [0, 'reserve-stock', 'Reserve stock at checkout', 'Add a reserve(sku, count) to src/inventory.js that refuses to go below zero. No tests, do not commit. End with one short sentence.'],
  [0, 'stock-history', 'Keep a stock history', 'Make src/inventory.js remember every change to the stock with its time. No tests, do not commit. End with one short sentence.'],
  [1, 'rail-hints', 'Shortcut hints in the rail', 'Which function in web/js/rail.js draws the row with + Worktree? Change nothing. Answer in one sentence.'],
  [1, 'theme-preset', 'A softer dark theme', 'Add a preset called Dusk to web/js/theme.js, a softer dark one. Run no checks and no tests, do not commit. End with one short sentence.', 'codex'],
  [1, 'slow-tests', 'Why are the tests slow', 'Which crate has the most tests? Change nothing. Answer in one sentence.'],
];
const REVIEW = 'review-20';
const redo = args.includes('--new-review');

const kept = (at, s) => (s.workspace === REVIEW ? !redo : false) && at === 0;
for (const at of [0, 1]) {
  await Promise.all((await sessions(at)).filter((s) => !kept(at, s)).map(async (s) => {
    await api(at, 'POST', `/api/session/${s.id}/kill`).catch(() => {});
    await sleep(2500);
    await api(at, 'POST', `/api/session/${s.id}/delete`).catch((e) => console.error(`${s.workspace}: ${e.message}`));
  }));
}

/* A deleted session leaves its worktree. The app refuses to remove one with changes in
   it, so what the last take's agents wrote goes first. */
const git = (dir, ...a) => spawnSync('git', ['-C', dir, ...a], { encoding: 'utf8' });
for (const at of [0, 1]) {
  const spare = JSON.stringify((await api(at, 'GET', '/api/state')).spare ?? '');
  const trees = git(checkouts[at].path, 'worktree', 'list', '--porcelain').stdout
    .split('\n').filter((l) => l.startsWith('worktree ')).map((l) => l.slice(9)).slice(1);
  for (const dir of trees) {
    const name = dir.split('/').pop();
    if (spare.includes(name) || (name === REVIEW && !redo)) continue;
    git(dir, 'reset', '--hard', '-q');
    git(dir, 'clean', '-fdq');
    // One the app does not know was cut by a run of this script that broke off.
    await api(at, 'POST', `/api/workspace/${name}/teardown`, {})
      .catch(() => git(checkouts[at].path, 'worktree', 'remove', dir));
  }
}
// A worktree that is gone can leave its branch, and the name is refused then.
for (const [at, name] of CAST) git(checkouts[at].path, 'branch', '-D', `worktree-${name}`);

async function play([at, workspace, name, task, agent = 'claude']) {
  const { session } = await api(at, 'POST', '/api/worktree', { name: workspace, agent });
  const now = async () => (await sessions(at)).find((s) => s.id === session);
  await until(`${workspace} to start`, 40_000, async () => (await now())?.state.reason === 'ready');
  await api(at, 'POST', `/api/session/${session}/rename`, { name });
  // Again when nothing came of it: a message to an agent that has only just started can get lost.
  for (let i = 0; i < 3 && (await now())?.state.reason === 'ready'; i += 1) {
    await api(at, 'POST', `/api/session/${session}/tell`, { text: task });
    // Long enough to be sure, or the task is in the picture twice.
    for (let t = 0; t < 25 && (await now())?.state.reason === 'ready'; t += 1) await sleep(1000);
  }
  await until(`${workspace} to finish`, 150_000, async () => (await now())?.state.reason === 'turn_complete');
  console.log(`ready: ${name}`);
}

/** The walkthrough of the fixture PR, up to the page before Post. Nothing is posted. */
async function review() {
  const there = (await sessions(0)).find((s) => s.workspace === REVIEW);
  if (there) return;
  // In the review's own line, because a message on the tab or in the queue would be in the picture.
  const config = await api(0, 'GET', '/api/config');
  await api(0, 'POST', '/api/config', {
    ...config,
    review_prompt: '/orchd:review {pr}. Write the walkthrough as a first round, also when I replied on this PR before. '
      + 'Chapter 0 is the intent, with before, now and two choices, and no diagram. Chapter 1 is the rounding in lineTotal, with a diagram of '
      + 'price, lineTotal, cartTotal and format, the rounding marked bad. Chapter 2 is reserve(). One or two short sentences per text, '
      + 'no tables. A finding is two short sentences without a code block. Send no chat message on the tab. Put no signature under the comments.',
  });
  const { session } = await api(0, 'POST', '/api/pr/20/review');
  await until('the review to start', 40_000, async () => (await sessions(0)).find((s) => s.id === session)?.state.state === 'working');
  const board = async () => (await api(0, 'GET', `/api/session/${session}/review`)).board;
  await until('the walkthrough', 280_000, async () => { const b = await board(); return b?.complete && b.findings; });
  await api(0, 'POST', `/api/session/${session}/review/say`, { do: 'finish', verdict: 'COMMENT' });
  await until('the draft', 120_000, async () => (await board()).draft);
  console.log('ready: the review');
}

/* The app starts what was started last, and the take ends on a Codex one. */
for (const at of [0, 1]) {
  await api(at, 'POST', '/api/config', { ...await api(at, 'GET', '/api/config'), default_agent: 'claude' });
}

/* The red checks of PR 21 read as green until the take turns them back (`green-checks.mjs`). */
async function green() {
  mkdirSync(new URL('.argo/', import.meta.url), { recursive: true });
  writeFileSync(new URL('.argo/checks-green', import.meta.url), '21');
  await api(0, 'POST', '/api/prs/refresh');
  await until('PR 21 to read as green; is tools/video/bin first on the PATH of the host?', 30_000, async () =>
    (await api(0, 'GET', '/api/state')).prs?.find((p) => p.number === 21)?.checks === 'passing');
}

await Promise.all([...CAST.map(play), review(), green()]);
