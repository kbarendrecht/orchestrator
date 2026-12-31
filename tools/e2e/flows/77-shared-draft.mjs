// A half-typed line: shared between devices, and set aside for a line that is sent.
//
// What is typed at the desk is in the agent's own prompt box and nowhere else, so a line
// typed beside it was sent as one with it. The box here is drawn by the fake agent; that
// the real ones look like this is what `crates/orchd-base/tests/prompts` holds.

import assert from 'node:assert/strict'
import { setTimeout as sleep } from 'node:timers/promises'
import { until } from '../harness.mjs'

export const name = 'a draft is shared, and is not sent with a line'

export async function run(t) {
  const { session } = await t.api('POST', '/api/session', { workspace: 'main' })
  await t.settled(session)
  const token = t.log().match(/token=([a-z0-9]+)/)?.[1]
  const pane = new WebSocket(`ws://127.0.0.1:${t.port}/ws/pty?token=${token}&target=session:${session}`)
  await new Promise((resolve, reject) => {
    pane.onopen = resolve
    pane.onerror = () => reject(new Error('the pane socket errored'))
  })
  const draft = `/api/session/${session}/draft`
  const read = () => t.api('GET', draft)
  const desk = (text) => until(`the desk to show ${JSON.stringify(text)}`,
    async () => (await read()).desk?.text === text, { context: read })
  const sent = () => t.agentLog().split('\n').filter((l) => l.includes(' sent: ')).map((l) => JSON.parse(l.split(' sent: ')[1]))
  const tell = async (text) => {
    await t.api('POST', `/api/session/${session}/tell`, { text })
    await until(`"${text}" to be sent`, () => sent().includes(text), { context: async () => sent() })
    await until('the turn to end', async () => (await t.session(session)).state.state === 'your_turn')
  }

  try {
    assert.equal((await read()).desk, null, 'a pane with no box has nothing at the desk')
    pane.send('box\r')
    await desk('')

    // The newest one wins by having been seen, and the snapshot says that there is one.
    const write = (rev, text, from) => t.api('POST', draft, { rev, text, from })
    assert.equal((await write(0, 'one\n\n  two', 'Pixel')).saved, true)
    const late = await write(0, 'other', 'iPad')
    assert.deepEqual([late.saved, late.draft.text, late.draft.from], [false, 'one\n\n  two', 'Pixel'])
    assert.equal((await t.session(session)).draft, 1)

    // To the desk, where it is typed and not sent, and only into an empty box.
    await assert.rejects(() => t.api('POST', `${draft}/put`, { rev: 0 }), /changed on another device/)
    await t.api('POST', `${draft}/put`, { rev: 1 })
    await desk('one\n\n  two')
    assert.equal((await read()).draft.text, '')
    await write(2, 'three', 'Pixel')
    await assert.rejects(() => t.api('POST', `${draft}/put`, { rev: 3 }), /not empty/)

    // A line goes alone, with a stash and without one, and the draft is there after it.
    await tell('alone')
    await desk('one\n\n  two')
    // Nothing reports a turn here, so the daemon looks whether its line is still in the box.
    await sleep(4_000)
    assert.deepEqual(sent(), ['alone'], 'the draft was sent')

    // And back off the desk, over the one that was seen.
    const { draft: taken } = await t.api('POST', `${draft}/take`, { rev: 3 })
    assert.deepEqual([taken.text, taken.rev], ['one\n\n  two', 4])
    await desk('')
    await assert.rejects(() => t.api('POST', `${draft}/take`, { rev: 4 }), /no draft at the desk/)

    pane.send('box stash')
    await desk('box stash')
    pane.send('\r')
    await desk('')
    pane.send('half')
    await desk('half')
    await tell('with a stash')
    await desk('half')

    // Sending the shared one takes it off every device.
    await tell(taken.text)
    assert.deepEqual((await read()).draft, { text: '', from: null, rev: 5 })
    assert.deepEqual(sent(), ['alone', 'box stash', 'with a stash', taken.text])
  } finally {
    pane.close()
  }
}
