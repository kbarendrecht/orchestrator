// A question is in the rail when it is on screen, not six seconds later.
//
// Claude Code sends `Notification` six seconds after a prompt opens, and the fake
// agent never sends it here, so only `PermissionRequest` can say there is a question.
// The notification for any other prompt does not name its tool, and that request does.

import assert from 'node:assert/strict'
import { until } from '../harness.mjs'

export const name = 'a question shows at once'

export async function run(t) {
  const { session } = await t.api('POST', '/api/session', { workspace: 'main' })
  await t.settled(session)
  const token = t.log().match(/token=([a-z0-9]+)/)?.[1]
  const pane = new WebSocket(`ws://127.0.0.1:${t.port}/ws/pty?token=${token}&target=session:${session}`)
  await new Promise((resolve, reject) => {
    pane.onopen = resolve
    pane.onerror = () => reject(new Error('the pane socket errored'))
  })
  const type = async (line, logged = line) => {
    const times = () => t.agentLog().split('\n').filter((l) => l.endsWith(` ${logged}`)).length
    const before = times()
    pane.send(`${line}\r`)
    await until(`the agent to log "${logged}"`, () => times() > before)
  }
  const state = async () => (await t.session(session)).state
  const becomes = (what, want) => until(what, async () => {
    const s = await state()
    return (s.reason ?? s.state) === want
  }, { context: async () => JSON.stringify(await state()) })

  t.hold(true)
  try {
    await type('go', 'turn: go')
    await becomes('the turn to start', 'working')

    // It fires for a command another hook approves too, so it may not ask for you.
    await type('ask Bash')
    assert.equal((await state()).state, 'working', 'a permission request alone turned the row amber')

    // Its notification does, and only Bash ending ends that, failed or not.
    const notified = () => t.api('POST', '/hooks/notification/permission_prompt', {
      session_id: session, hook_event_name: 'Notification', message: 'Claude needs your permission',
    })
    for (const ends of ['answer Bash', 'fail Bash']) {
      await notified()
      assert.equal((await state()).reason, 'needs_permission')
      await type('answer Read')
      // The finish is handled after its answer, so give a wrong lift time to land.
      await new Promise((r) => setTimeout(r, 300))
      assert.equal((await state()).reason, 'needs_permission', 'a tool beside the prompt lifted it')
      await type(ends)
      await becomes(`"${ends}" to put it back to work`, 'working')
      await type('ask Bash')
    }
    await type('answer Bash')

    await type('ask AskUserQuestion')
    await becomes('the question to show without its notification', 'asked_a_question')

    // The notification still comes, and finds the state already right.
    const { since } = await state()
    await notified()
    assert.deepEqual(await state(), { state: 'your_turn', reason: 'asked_a_question', since },
      'the late notification restarted the wait')

    await type('answer AskUserQuestion')
    await becomes('the answer to put it back to work', 'working')

    // An escape is followed by no hook at all.
    await type('ask AskUserQuestion')
    await becomes('the second question to show', 'asked_a_question')
    pane.send('\x1b')
    await becomes('the escape to interrupt it', 'interrupted')
  } finally {
    t.hold(false)
    pane.close()
  }
}
