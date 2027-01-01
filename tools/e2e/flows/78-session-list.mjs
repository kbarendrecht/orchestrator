// Two projects on one host are one session list for a phone, and a session starts from it.
//
// No relay here: the host is asked the way the relay will ask it. The list is built from
// sockets to real daemons, so what is under test is that it follows them, one that dies
// included, and that the first message of a new session reaches the agent.

import assert from 'node:assert/strict'
import fs from 'node:fs'
import path from 'node:path'
import { setTimeout as sleep } from 'node:timers/promises'
import { git, until } from '../harness.mjs'

export const name = 'two projects are one session list, and a session starts from it'
export const options = { host: true, turns: 0 }

export async function run(t) {
  const two = path.join(t.root, 'two')
  fs.mkdirSync(two)
  git(two, ['init', '-q', '-b', 'main'])
  git(two, ['-c', 'user.name=e2e', '-c', 'user.email=e2e@test', 'commit', '-q', '--allow-empty', '-m', 'base'])

  const phone = (method, params = {}) => t.host('/api/host/phone', { method: `orchd.${method}`, params })
  const list = () => phone('snapshot')
  const project = async (at) => (await list()).checkouts.find((c) => c.path === at)
  const shows = (what, at, test) => until(what, async () => {
    const p = await project(at)
    return p && test(p) && p
  }, { timeout: 15_000, context: async () => JSON.stringify(await list()) })

  await shows('the first project', t.repo, (p) => p.live)
  const before = (await list()).rev
  await t.host('/api/host/checkout', { path: two, settings: { path: two, env_source: 'none', base_branch: 'main' } })
  await shows('the second project', two, (p) => p.live)
  assert.ok((await list()).rev > before, 'a project came and the revision stood still')

  // The message goes with the start, so there is no session that nobody wrote to.
  const start = (checkout, where, text) => phone('start', { checkout, in: where, text, from: 'Pixel' })
  await assert.rejects(() => start(t.repo, 'main', ' \n'), /write the first message/)
  const { session: main } = await start(t.repo, 'main', 'from my phone')
  const page = await until('the first message to be in the conversation', async () => {
    const p = await phone('thread', { checkout: t.repo, session: main }).catch(() => null)
    return p?.blocks.length === 2 && p
  }, { timeout: 15_000, context: () => t.agentLog() })
  assert.deepEqual([page.blocks[0].text, page.blocks[0].from], ['from my phone', 'Pixel'])
  assert.match(t.agentLog(), / told: The person reads/, 'the agent was not asked for replies')

  // Main takes one, and the refusal is the daemon's own sentence.
  await assert.rejects(() => start(t.repo, 'main', 'another'), /main already has a live session/)
  const { session: tree } = await start(two, 'worktree', 'over here')
  const here = await shows('the worktree session', two, (p) => p.sessions.length === 1)
  assert.equal(here.sessions[0].id, tree)
  assert.notEqual(here.sessions[0].workspace, 'main')
  const first = await shows('main to be held', t.repo, (p) => p.main_held_by === main)
  assert.deepEqual(first.sessions.map((s) => s.id), [main], 'a refused start made a session')
  await shows('the turn to end', two, (p) => p.sessions[0].state.state === 'your_turn')
  await shows('the other turn to end', t.repo, (p) => p.sessions[0].state.state === 'your_turn')

  // Nothing happens, so nothing is announced. Each move is a write in the relay's database.
  await sleep(1_000)
  const { rev } = await list()
  await sleep(2_000)
  assert.equal((await list()).rev, rev, 'the revision moved with nothing to see')

  // A daemon that dies comes back on another port, and the list finds it there.
  process.kill(t.daemonOf(two), 'SIGKILL')
  await shows('the dead daemon to be marked', two, (p) => !p.live)
  assert.equal((await project(t.repo)).live, true)
  await shows('the restarted daemon', two, (p) => p.live)
  const { session: next } = await start(two, 'worktree', 'again')
  await shows('a session in the restarted one', two, (p) => p.sessions.some((s) => s.id === next))

  // The second time the host leaves it down. Its rows stay, and nothing is sent to them.
  process.kill(t.daemonOf(two), 'SIGKILL')
  const down = await shows('the project to go down', two, (p) => !p.live)
  assert.ok(down.sessions.some((s) => s.id === next), 'its rows went with the daemon')
  await assert.rejects(() => start(two, 'worktree', 'hello?'), /two is down/)
  await assert.rejects(() => phone('send', { checkout: two, session: next, text: 'hello?' }), /two is down/)
  assert.deepEqual((await project(t.repo)).sessions.map((s) => s.id), [main], 'the other project lost its rows')

  await t.host('/api/host/checkout/close', { path: two })
  await until('the closed project to leave', async () => (await list()).checkouts.length === 1)
}
