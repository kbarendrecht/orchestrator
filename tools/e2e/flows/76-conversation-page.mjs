// A conversation read as a chat, for a device that has no terminal.
//
// Read off the transcript the agent writes itself, so what is under test is that the
// daemon finds that file and that a reader who has a page can ask for only what is new.

import assert from 'node:assert/strict'
import { until } from '../harness.mjs'

export const name = 'a conversation is read a page at a time'

export async function run(t) {
  const { session } = await t.api('POST', '/api/session', { workspace: 'main' })
  await t.settled(session)
  const thread = (query = '') => t.api('GET', `/api/session/${session}/thread${query}`)
  const said = (page) => page.blocks.map((b) => `${b.kind}: ${b.text}`)

  const first = await thread()
  assert.deepEqual(said(first), ['you: e2e turn 1', 'agent: ok'])
  assert.equal(first.start, null, 'there is something before the first line')

  // Nothing is sent twice: only what came after what the reader has.
  const on = `?of=${first.of}&after=${first.end}`
  assert.deepEqual((await thread(on)).blocks, [])
  await t.api('POST', `/api/session/${session}/tell`, { text: 'and this' })
  const fresh = await until('the new turn to be readable', async () => {
    const page = await thread(on)
    return page.blocks.length === 2 && page
  })
  assert.deepEqual(said(fresh), ['you: and this', 'agent: ok'])
  assert.deepEqual(said(await thread(`?of=${first.of}&before=${fresh.start}`)), said(first))

  // A line sent from a phone says so, and only that agent is asked to suggest replies.
  const tell = (text, from) => t.api('POST', `/api/session/${session}/tell`, { text, from })
  const heard = () => t.agentLog().split('\n').filter((l) => l.includes(' told: The person reads')).length
  assert.equal(heard(), 0, 'a line from the desktop asked for replies')
  await tell('from my phone', 'Pixel')
  const sent = await until('the line from the phone to be readable', async () => {
    const page = await thread(`?of=${first.of}&after=${fresh.end}`)
    return page.blocks.length === 2 && page
  })
  assert.deepEqual([sent.blocks[0].text, sent.blocks[0].from], ['from my phone', 'Pixel'])
  assert.equal(fresh.blocks[0].from, null)
  await until('the agent to be asked for replies', () => heard() === 1)

  // What waits is the same on every device, and any of them can take it back.
  t.hold(true)
  try {
    await until('the turn to end', async () => (await t.session(session)).state.state === 'your_turn')
    await tell('hold on')
    await until('the turn to start', async () => (await t.session(session)).state.state === 'working')
    await tell('one more thing', 'Pixel')
    await tell('and this', 'iPad')
    const waiting = async () => (await t.api('GET', `/api/session/${session}/queued`)).lines
    const [one, two] = await waiting()
    assert.deepEqual([one.text, one.from, two.from], ['one more thing', 'Pixel', 'iPad'])
    const back = `/api/session/${session}/waiting/${one.id}/take-back`
    assert.deepEqual(await t.api('POST', back), { text: 'one more thing' })
    assert.deepEqual((await waiting()).map((l) => l.id), [two.id])
    await assert.rejects(() => t.api('POST', back), /not waiting any more/)
  } finally {
    t.hold(false)
  }

  // An offset is a place in one file, so another conversation's is refused.
  await assert.rejects(() => thread(`?of=another&after=${first.end}`), /another conversation/)
  await assert.rejects(
    () => t.api('GET', `/api/session/${session}/thread/tool?of=${first.of}&at=0&tool=t1`),
    /no such tool call/,
  )
}
