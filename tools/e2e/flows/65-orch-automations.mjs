// `orch automations`: an agent proposes a rule, and only a yes in the app writes it.
//
// The unit tests in `trigger_api.rs` hold the approval. What only this can see is
// the real `orch` on the ask token with no Origin, which the guard must let
// through, blocking in its call until the ask box is answered, and the page's
// own list showing what the agent wrote.

import assert from 'node:assert/strict'
import fs from 'node:fs'
import path from 'node:path'
import { execFile, execFileSync } from 'node:child_process'
import { repoRoot, until } from '../harness.mjs'

export const name = 'an agent adds, edits, runs and deletes a rule, each on a yes'

const ORCH = path.join(repoRoot, 'target/debug/orch')

export async function run(t) {
  const { session } = await t.api('POST', '/api/worktree', { name: 'rules' })
  await t.settled(session)
  const env = {
    PATH: process.env.PATH,
    ORCH_URL: `http://127.0.0.1:${t.port}`,
    ORCH_SESSION_ID: session,
    ORCH_ASK_TOKEN: t.askToken(session),
  }
  const orch = (args) => execFileSync(ORCH, args, { env, encoding: 'utf8' }).trim()
  // A write blocks until somebody answers, so it is started rather than awaited.
  const start = (args) => new Promise((resolve, reject) => {
    execFile(ORCH, args, { env, encoding: 'utf8' }, (err, out) => (err ? reject(err) : resolve(out.trim())))
  })
  const answer = async (value) => {
    const ask = await until('the question to reach the session', async () => {
      const s = await t.session(session)
      return s?.interaction && !s.interaction.answer ? s.interaction : null
    })
    await t.api('POST', `/api/session/${session}/answer`, { ask: ask.id, answer: value })
    return ask
  }
  const rules = async () => (await t.state()).automations.rules.rules
  const file = (name, rule) => {
    const p = path.join(t.home, name)
    fs.writeFileSync(p, JSON.stringify(rule))
    return p
  }
  const rule = (prompt) => ({
    name: 'Morning',
    on: true,
    at_most: 1,
    when: [{ type: 'clock.at', clock: { days: [true, true, true, true, true, false, false], from: '08:00', to: '', hours: 0 } }],
    if: [],
    do: { agent: 'claude', prompt, in: 'main' },
  })

  assert.equal(orch(['automations', 'ls']), 'no automations')

  // A no writes nothing.
  const refused = start(['automations', 'add', '--file', file('a.json', rule('read the news'))])
  const asked = await answer('decline')
  assert.match(asked.question, /add the automation "Morning"/)
  assert.match(asked.detail, /read the news/, 'the person must see what the rule would do')
  assert.match(await refused, /the user said no/)
  assert.deepEqual(await rules(), [])

  const adding = start(['automations', 'add', '--file', file('a.json', rule('read the news'))])
  await answer('approve')
  const id = (await adding).match(/^added ([0-9a-f-]{36})$/)?.[1]
  assert.ok(id, 'add prints the new id')
  assert.deepEqual((await rules()).map((r) => [r.id, r.do.prompt]), [[id, 'read the news']])
  assert.match(orch(['automations', 'ls']), new RegExp(`^${id}  on  Morning$`))

  // `show` prints what `edit` takes, so changing a rule is a round trip through a file.
  const shown = JSON.parse(orch(['automations', 'show', id]))
  shown.do.prompt = 'read the mail'
  const editing = start(['automations', 'edit', id, '--file', file('e.json', shown)])
  const edit = await answer('approve')
  assert.match(edit.detail, /^-.*read the news/m, 'an edit shows what goes')
  assert.match(edit.detail, /^\+.*read the mail/m, 'and what comes')
  assert.equal(await editing, `changed ${id}`)
  assert.equal((await rules())[0].do.prompt, 'read the mail')

  // Run now, on a yes, starts the rule's session in main.
  const running = start(['automations', 'run', id])
  await answer('approve')
  const started = (await running).match(/^started ([0-9a-f-]{36})$/)?.[1]
  assert.ok(started, 'run prints the session it started')
  await until('the rule to start its session', async () => (await t.session(started)) ?? null)

  const deleting = start(['automations', 'rm', id])
  await answer('approve')
  assert.equal(await deleting, `deleted ${id}`)
  assert.deepEqual(await rules(), [])
}
