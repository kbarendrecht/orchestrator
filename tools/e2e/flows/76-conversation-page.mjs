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

  // An offset is a place in one file, so another conversation's is refused.
  await assert.rejects(() => thread(`?of=another&after=${first.end}`), /another conversation/)
  await assert.rejects(
    () => t.api('GET', `/api/session/${session}/thread/tool?of=${first.of}&at=0&tool=t1`),
    /no such tool call/,
  )
}
