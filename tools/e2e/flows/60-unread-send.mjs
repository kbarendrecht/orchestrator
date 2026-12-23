// A Send reaches an agent that is not in `orch wait`. A restart ends that wait and
// nothing starts it again, so the daemon types a line telling the agent to read.
//
// The restart is a real one, with auto-resume, because the resumed session is what
// has to be told. Once per Send is asserted too: a line at every `Stop` would keep an
// agent that ignores it going forever.

import assert from 'node:assert/strict'
import { execFile } from 'node:child_process'
import path from 'node:path'
import { repoRoot, until } from '../harness.mjs'

const ORCH = path.join(repoRoot, 'target/debug/orch')

export const name = 'an agent that is not waiting is told about a Send, once, also after a restart'
export const options = { refinePreview: true, autoResume: true }

export async function run(t) {
  const { session } = await t.api('POST', '/api/worktree', { name: 'unread' })
  await t.settled(session)
  const mine = async () => (await t.state()).sessions.find((s) => s.id === session)
  const wait = () => new Promise((resolve) => {
    const env = { ...process.env, ORCH_URL: `http://127.0.0.1:${t.port}`, ORCH_SESSION_ID: session, ORCH_ASK_TOKEN: t.askToken(session) }
    execFile(ORCH, ['wait'], { env, encoding: 'utf8' }, (e, out) => resolve(e ? '' : out))
  })
  const send = async (text) => {
    await t.api('POST', `/api/session/${session}/queue/item`, { source: 'refine', ref: 'q1', text })
    await t.api('POST', `/api/session/${session}/queue/send`)
  }
  const told = () => t.agentLog().split('\n').filter((l) => l.includes(`${session.slice(0, 8)} turn: orchd: what was sent`)).length

  // An agent that waits just gets it, and is typed nothing.
  let waiting = wait()
  await until('the agent to be waiting', async () => (await mine()).queue?.waiting === true)
  await send('first')
  assert.match(await waiting, /first/)

  waiting = wait()
  await until('the agent to be waiting again', async () => (await mine()).queue?.waiting === true)
  await t.restart()
  await until('the session to be back at rest', async () => (await mine())?.state?.state === 'your_turn')
  assert.equal((await mine()).queue.waiting, false, 'a wait survived the restart, so this flow proves nothing')
  assert.equal(told(), 0, 'told while there was nothing unread')

  await send('second')
  await until('the agent to be told', () => told() === 1)
  // Past the turn that line caused, and the grace after its `Stop`.
  await new Promise((r) => setTimeout(r, 4000))
  assert.equal(told(), 1, 'told again about the same Send')

  // Unread across a restart: the next start says it.
  await t.restart()
  await until('the agent to be told after a restart', () => told() === 2)
  assert.match(await wait(), /second/)
}
