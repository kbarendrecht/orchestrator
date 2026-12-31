// A session says its own state to the terminal, and the daemon is the terminal.
//
// No hook says that a permission prompt was answered or that a turn was escaped, so
// every step here is one the hooks alone get wrong or late. The reports are the ones
// Claude Code 2.1.355 sent.

import assert from 'node:assert/strict'
import { until } from '../harness.mjs'

export const name = 'an agent reports its own state'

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
  const row = () => t.session(session)
  const reads = async () => { const { state } = await row(); return state.reason ?? state.state }
  const becomes = (what, want) => until(what, async () => (await reads()) === want, { context: reads })
  const words = 'approve Bash: touch x'
  const blocked = `state=blocked:app=claude-code:kind=permission:msg=${Buffer.from(words).toString('base64')}`
  const past = () => new Promise((r) => setTimeout(r, 600))

  t.hold(true)
  try {
    await type('go', 'turn: go')
    await type('report state=working:app=claude-code')
    await becomes('the turn to start', 'working')

    // A subagent's report is not the session's.
    await type(`report ${blocked}:id=a7`)
    await past()
    assert.equal(await reads(), 'working', 'a report about a subagent moved the session')

    await type('ask Bash')
    await type(`report ${blocked}`)
    await becomes('the permission prompt to show', 'needs_permission')
    assert.equal((await row()).wants, words)

    // Another Bash finishing beside it is not the answer.
    await type('answer Bash')
    await past()
    assert.equal(await reads(), 'needs_permission', 'a tool beside the prompt lifted it')

    // You approve it, and the command runs on: no hook until it ends.
    await type('report state=working:app=claude-code')
    await becomes('the approval to put it back to work', 'working')
    assert.equal((await row()).wants, null)

    // A no by escape, which this pane never saw.
    await type(`report ${blocked}`)
    await becomes('the second prompt to show', 'needs_permission')
    await type('report state=idle:app=claude-code')
    await becomes('the escape to end the turn', 'interrupted')

    await type('report state=blocked:app=claude-code:kind=auth')
    await becomes('the sign-in to show', 'needs_sign_in')
  } finally {
    t.hold(false)
    pane.close()
  }
}
