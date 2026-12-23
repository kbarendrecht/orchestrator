// A refinement, end to end through the real `orch`: the agent puts a round on the
// board, the page stages an answer and a note, one Send releases the agent's
// `orch wait`, the answer settles its question and the note leaves its own open,
// and a reply and a finish follow. Then the tab's start, typed into an idle agent.
//
// It drives `orch` directly, like flow 14, because the agent's half is a CLI and
// the fake agent does not refine anybody: what is under test is the daemon and the
// binary agreeing, which no unit test on either side can see.

import assert from 'node:assert/strict'
import { execFile, execFileSync } from 'node:child_process'
import fs from 'node:fs'
import path from 'node:path'
import { repoRoot, until } from '../harness.mjs'

const ORCH = path.join(repoRoot, 'target/debug/orch')

export const name = 'a refine round trips through orch and the queue, and its tab starts one'
export const options = { refinePreview: true }

export async function run(t) {
  // Only with the flag on: the skill that teaches `orch refine` is written then.
  assert.ok(fs.existsSync(path.join(t.cfg, 'plugin/skills/refine/SKILL.md')), 'the refine skill was not written')

  const { session } = await t.api('POST', '/api/worktree', { name: 'refine' })
  await t.settled(session)
  const env = {
    ...process.env,
    ORCH_URL: `http://127.0.0.1:${t.port}`,
    ORCH_SESSION_ID: session,
    ORCH_ASK_TOKEN: t.askToken(session),
  }
  const orch = (args) => execFileSync(ORCH, args, { env, encoding: 'utf8' }).trim()
  const file = (name, json) => {
    const at = path.join(t.root, name)
    fs.writeFileSync(at, JSON.stringify(json))
    return at
  }
  const question = (id) => ({
    id,
    title: `What about ${id}?`,
    evidence: 'crates/orchd/src/queue.rs',
    options: [{ label: 'Yes', detail: 'one route' }, { label: 'No' }],
    recommended: 0,
  })

  const started = orch(['refine', 'new', '--title', 'placement', '--file', file('r1.json', { questions: [question('q1'), question('q2')] })])
  assert.match(started, /round 1, 2 open/)
  const mine = async () => (await t.state()).sessions.find((s) => s.id === session)
  assert.equal((await t.state()).refine_preview, true)
  assert.equal((await mine()).refine.open, 2, 'the snapshot carries the summary')

  // The agent waits; the rail can see it.
  const waiting = new Promise((resolve, reject) => {
    execFile(ORCH, ['wait'], { env, encoding: 'utf8' }, (e, out) => (e ? reject(e) : resolve(out)))
  })
  await until('the agent to be waiting', async () => (await mine()).queue?.waiting === true)

  await t.api('POST', `/api/session/${session}/queue/item`, { source: 'refine', ref: 'q1', text: 'Yes' })
  await t.api('POST', `/api/session/${session}/queue/item`, { source: 'refine-note', ref: 'q2', text: 'why not both?' })
  assert.equal((await mine()).queue.staged, 2)
  await t.api('POST', `/api/session/${session}/queue/send`)

  const got = await waiting
  assert.match(got, /^sent: 2/, got)
  assert.match(got, /refine · q1\n {2}Yes/, got)
  assert.match(got, /refine-note · q2\n {2}why not both\?/, got)

  const board = (await t.api('GET', `/api/session/${session}/refine`)).board
  assert.equal(board.questions[0].answer, 'Yes', 'the answer settled q1')
  assert.equal(board.questions[1].answer, null, 'the note left q2 open')
  assert.equal((await mine()).queue.waiting, false, 'the wait ended')

  const patched = orch(['refine', 'patch', '--file', file('r2.json', {
    questions: [question('q3')],
    replies: [{ id: 'q2', text: 'both costs two routes' }],
  })])
  assert.match(patched, /round 2, 2 open/)
  assert.match(orch(['refine', 'finish', '--plan', '.plan/placement.md']), /finished/)
  const done = (await t.api('GET', `/api/session/${session}/refine`)).board
  assert.equal(done.questions[1].replies[0], 'both costs two routes')
  assert.equal(done.finished.plan, '.plan/placement.md')

  // A refused file changes nothing, and says which question and why.
  assert.throws(
    () => execFileSync(ORCH, ['refine', 'new', '--title', 'x', '--replace', '--file', file('bad.json', [{ ...question('a'), recommended: 5 }])], { env, stdio: 'pipe' }),
    /counts from 0/,
  )

  // The tab's start, into an agent at its prompt: typed like any message.
  const r = await t.api('POST', `/api/session/${session}/refine/start`, { skill: 'refine', topic: 'the next step' })
  assert.equal(r.via, 'terminal')
  await until('the start to reach the agent', () => t.agentLog().includes(`${session.slice(0, 8)} turn: /orchd:refine the next step`))
}
