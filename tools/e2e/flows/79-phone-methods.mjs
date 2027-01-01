// Everything a phone can do in a session, through the host and by method name.
//
// What each one means is the daemon's and has a flow of its own. This one is that every
// method reaches its route in the right project, because a wrong path in `phone.rs` is a
// button that answers with nothing a compiler could have said.

import assert from 'node:assert/strict'
import { until } from '../harness.mjs'

export const name = 'a phone reaches every session method through the host'
export const options = { host: true, turns: 0 }

export async function run(t) {
  const phone = (method, params = {}) => t.host('/api/host/phone', { method: `orchd.${method}`, params })
  const only = async () => (await phone('snapshot')).checkouts[0]
  await until('the project', async () => (await only())?.live)

  const logged = (what) => t.agentLog().split('\n').filter((l) => l.endsWith(` ${what}`)).length
  const logs = (what) => until(`the agent to log "${what}"`, () => logged(what) > 0, { context: () => t.agentLog() })
  const { session } = await phone('start', { checkout: t.repo, in: 'main', text: 'hello' })
  await logs('turn: hello')
  const at = (method, params = {}) => phone(method, { checkout: t.repo, session, ...params })
  const row = async () => (await only()).sessions.find((s) => s.id === session)
  const becomes = (want) => until(`the row to say ${want}`, async () => {
    const r = await row()
    return (r.state.reason ?? r.state.state) === want && r
  }, { context: async () => JSON.stringify(await row()) })

  await assert.rejects(() => phone('shell'), /does not know that request/)
  const elsewhere = { checkout: '/nowhere', session, text: 'x' }
  await assert.rejects(() => phone('send', elsewhere), /not open on the desktop/)
  await assert.rejects(() => at('send', { session: crypto.randomUUID(), text: 'x' }), /no such session/)

  // The desk, which is the only way to make this agent do what it is asked about.
  const { origin } = new URL(t.hostUrl)
  const { checkouts: [daemon] } = await (await fetch(`${origin}/api/host/checkouts`)).json()
  const pane = new WebSocket(`ws://127.0.0.1:${daemon.port}/ws/pty?token=${daemon.token}&target=session:${session}`)
  await new Promise((resolve, reject) => {
    pane.onopen = resolve
    pane.onerror = () => reject(new Error('the pane socket errored'))
  })
  const type = async (line, says = line) => {
    pane.send(`${line}\r`)
    await logs(says)
  }

  await becomes('turn_complete')
  const page = await at('thread')
  assert.deepEqual(page.blocks.map((b) => b.text), ['hello', 'ok'])
  const on = { of: page.of, after: page.end }
  assert.deepEqual((await at('thread', on)).blocks, [])
  await assert.rejects(() => at('thread', { ...on, of: 'a b&after=0' }), /another conversation/)
  await assert.rejects(() => at('thread_tool', { of: page.of, at: 0, tool: 't1' }), /no such tool call/)

  t.hold(true)
  try {
    await type('keys')
    await at('send', { text: 'go', from: 'Pixel' })
    await logs('turn: go')
    await type('report state=working:app=claude-code')
    await becomes('working')

    await at('send', { text: 'one more', from: 'Pixel' })
    const { lines: [line] } = await at('queued')
    assert.deepEqual([line.text, line.from], ['one more', 'Pixel'])
    await until('the row to count it', async () => (await row()).inbox === 1)
    assert.deepEqual(await at('take_back', { line: line.id }), { text: 'one more' })

    await type('ask AskUserQuestion')
    await type('report state=blocked:app=claude-code:kind=question')
    const { asking } = await becomes('asked_a_question')
    // A line here would be an answer to whatever option is lit.
    await assert.rejects(() => at('send', { text: 'never mind' }), /asking you something/)
    assert.deepEqual(await at('choose', { question: asking.id, option: 1 }), { chosen: 'Green' })
    await becomes('working')
    assert.deepEqual(await at('interrupt'), { stopped: true })
    await logs('key esc')
  } finally {
    t.hold(false)
  }

  // The agent's own question, as `orch ask` puts it.
  const asked = await fetch(`http://127.0.0.1:${daemon.port}/api/session/${session}/ask`, {
    method: 'POST',
    headers: { 'x-orch-ask': t.askToken(session), 'content-type': 'application/json' },
    body: JSON.stringify({
      question: 'Ship it?', detail: 'x'.repeat(5_000),
      options: [{ value: 'yes', label: 'Yes' }, { value: 'no', label: 'No', free: true }],
    }),
  })
  assert.equal(asked.status, 200, await asked.text())
  const { interaction } = await until('the question in the row', async () => {
    const r = await row()
    return r.interaction && r
  })
  assert.ok(interaction.detail.length < 5_000, 'a whole detail went along')
  const answer = (params) => at('answer', { ask: interaction.id, ...params })
  await assert.rejects(() => answer({ answer: 'no' }), /asks for words/)
  await answer({ answer: 'no', text: 'not yet' })

  pane.send('box\r')
  await until('the box', async () => (await at('draft')).desk?.text === '')
  const { draft } = await at('draft_write', { rev: 0, text: 'half a line', from: 'Pixel' })
  assert.deepEqual([draft.text, draft.rev], ['half a line', 1])
  await until('the row to say there is a draft', async () => (await row()).draft === 1)
  await at('draft_put', { rev: 1 })
  await until('the draft at the desk', async () => (await at('draft')).desk?.text === 'half a line')
  assert.equal((await at('draft_take', { rev: 2 })).draft.text, 'half a line')
  pane.close()
}
