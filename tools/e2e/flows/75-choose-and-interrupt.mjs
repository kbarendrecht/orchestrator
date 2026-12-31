// A question is answered and a turn is stopped by a route, for a device with no pane.
//
// Each is one key, and a key means whatever the pane shows when it lands: a late number
// stays in the prompt box, and a second escape opens the rewind picker. So the flow counts
// the keys the agent read and not only what the routes answered.

import assert from 'node:assert/strict'
import { until } from '../harness.mjs'

export const name = 'a question is answered and a turn stopped by a route'

export async function run(t) {
  const { session } = await t.api('POST', '/api/session', { workspace: 'main' })
  await t.settled(session)
  const token = t.log().match(/token=([a-z0-9]+)/)?.[1]
  const pane = new WebSocket(`ws://127.0.0.1:${t.port}/ws/pty?token=${token}&target=session:${session}`)
  await new Promise((resolve, reject) => {
    pane.onopen = resolve
    pane.onerror = () => reject(new Error('the pane socket errored'))
  })
  const logged = (what) => t.agentLog().split('\n').filter((l) => l.endsWith(` ${what}`)).length
  const type = async (line, says = line) => {
    const before = logged(says)
    pane.send(`${line}\r`)
    await until(`the agent to log "${says}"`, () => logged(says) > before)
  }
  const row = () => t.session(session)
  const reads = async () => { const { state } = await row(); return state.reason ?? state.state }
  const becomes = (what, want) => until(what, async () => (await reads()) === want, { context: reads })
  const choose = (question, option) => t.api('POST', `/api/session/${session}/choose`, { question, option })
  const interrupt = () => t.api('POST', `/api/session/${session}/interrupt`)
  const asks = async () => {
    await type('ask AskUserQuestion')
    await type('report state=blocked:app=claude-code:kind=question')
    await becomes('the question to show', 'asked_a_question')
    return (await row()).asking.id
  }

  t.hold(true)
  try {
    await type('keys')
    await type('go', 'turn: go')
    await type('report state=working:app=claude-code')
    await becomes('the turn to start', 'working')

    const first = await asks()
    await assert.rejects(interrupt, /is not working/, 'a stop would have rejected the question')
    assert.deepEqual(await choose(first, 1), { chosen: 'Green' })
    await becomes('the answer to put it back to work', 'working')
    assert.equal(logged('key 2'), 1)

    // The same words again are another question, and an answer to the first is late.
    const second = await asks()
    assert.notEqual(second, first)
    await assert.rejects(() => choose(first, 0), /not asking that question/)
    const both = await Promise.allSettled([choose(second, 0), choose(second, 0)])
    assert.deepEqual(both.map((r) => r.status).sort(), ['fulfilled', 'rejected'])
    await becomes('the second answer to put it back to work', 'working')
    assert.equal(logged('key 1'), 1, 'two devices sent two keys')

    // A line that waited for the turn goes in once it is stopped.
    assert.equal((await t.api('POST', `/api/session/${session}/tell`, { text: 'then this' })).queued, true)
    assert.deepEqual(await interrupt(), { stopped: true })
    await until('the waiting line to be sent', () => logged('turn: then this') === 1)
    assert.equal(logged('key esc'), 1)
  } finally {
    t.hold(false)
    pane.close()
  }
}
