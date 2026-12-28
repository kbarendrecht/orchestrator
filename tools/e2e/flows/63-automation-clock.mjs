// A rule on the clock starts at its minute, once: a restart repeats nothing, a time
// that passed while the app was closed does not start later, and nothing starts
// behind a session that still works.
//
// The unit tests hold which times are due. What only this can see is the ticker, the
// mark that outlives a restart, and the session that is still at work.

import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import fs from 'node:fs'
import path from 'node:path'
import { until } from '../harness.mjs'

export const name = 'a rule on the clock starts at its time, once, and never late'
export const options = { clock: '07:59:48' }

export async function run(t) {
  const every = Array(7).fill(true)
  const rule = (name, type, clock, place) => ({
    id: randomUUID(), name, on: true, if: [],
    when: [{ type, base: null, off: false, clock: { days: every, to: '', hours: 0, ...clock } }],
    do: { agent: 'claude', skill: null, args: '', prompt: `do ${name}`, in: place },
  })
  const morning = rule('morning', 'clock.at', { from: '08:00' }, 'new-worktree')
  const rounds = rule('rounds', 'clock.every', { from: '10:00', to: '16:00', hours: 2 }, 'new-worktree')
  // Its time went by before it was made, so it waits for tomorrow.
  const early = rule('early', 'clock.at', { from: '07:30' }, 'new-worktree')
  const limit = rule('limit', 'clock.limit', { from: '' }, 'new-worktree')
  await t.api('POST', '/api/automations', { revision: 0, rules: [morning, rounds, early, limit] })
  // What Claude Code gives the status line, of a session limit that ends in a moment.
  const told = await fetch(`http://127.0.0.1:${t.port}/hooks/status-line`, {
    method: 'POST', headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ rate_limits: { five_hour: { used_percentage: 99, resets_at: Math.floor(Date.now() / 1000) + 2 } } }),
  })
  assert.ok(told.ok)

  const runs = async (r) => (await t.state()).automations.runs.filter((x) => x.rule === r.id)
  const context = async () => JSON.stringify((await t.state()).automations.runs)
  const typed = (r) => t.agentLog().split(`turn: do ${r.name}`).length - 1
  /** The newest run of a rule, once there are `count` and it is at rest. */
  const ran = (r, count) => until(`run ${count} of ${r.name}`, async () => {
    const of = await runs(r)
    return of.length === count && of[0].state !== 'working' ? of[0] : null
  }, { context, timeout: 40_000 })

  const first = await ran(morning, 1)
  assert.equal(first.state, 'done', first.text)
  assert.equal(first.number, null)
  assert.equal((await t.session(first.session)).name, 'morning')
  await until('the line', async () => typed(morning) === 1)
  await t.settled(first.session)
  const reset = await ran(limit, 1)
  assert.equal(reset.state, 'done', reset.text)
  await t.settled(reset.session)

  // Closed at 10:00 and 12:00, open again just before 14:00.
  t.setClock('13:59:46')
  await t.restart()
  const missed = await ran(rounds, 1)
  assert.equal(missed.text, 'Skipped, the app did not run at 12:00')
  assert.equal(typed(rounds), 0, 'and it does not start later')
  assert.equal((await runs(morning)).length, 1, 'eight o\'clock did not start again')
  assert.equal((await runs(early)).length, 0)
  assert.equal((await runs(limit)).length, 1, 'one reset is one start')

  // At work when 14:00 comes, so that one is skipped.
  const hold = path.join(t.root, 'hold')
  fs.writeFileSync(hold, '')
  await t.api('POST', `/api/automations/rule/${rounds.id}/run`, {})
  const three = await until('14:00 to be skipped', async () => {
    const of = await runs(rounds)
    return of.length === 3 ? of : null
  }, { context, timeout: 40_000 })
  assert.equal(three[0].text, 'Skipped, its last session is not done')
  assert.equal(three[1].state, 'working')

  // Closed on that agent: its run did not finish.
  await t.restart()
  assert.equal((await runs(rounds))[1].text, 'Stopped before it was done')
  assert.equal((await runs(morning))[0].text, 'Finished')
  fs.rmSync(hold)
}
