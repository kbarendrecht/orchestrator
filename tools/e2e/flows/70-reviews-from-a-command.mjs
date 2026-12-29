// A review command decides what waits: every row it prints counts for the rule, also one
// that nobody was asked for, and one that waits on its author counts but does not start.
//
// Worth a flow because the setting, the command's JSON and the rule only meet in a real
// poll. The unit tests hold the order and the counting.

import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import fs from 'node:fs'
import path from 'node:path'
import { git, until } from '../harness.mjs'

export const name = 'a rule counts every review that the review command prints'

export const options = {
  repo: 'acme/monorepo',
  githubToken: 'e2e-token',
  pollSeconds: 3600,
  // In `.git`, so main stays clean. The command runs in the main checkout.
  reviewsCommand: ['cat', '.git/e2e-reviews.json'],
  config: { reviews_source: 'command', walkthrough_preview: true },
}

const row = (number, more = {}, reviews = []) => ({
  pr: { number, title: `pr ${number}`, reviews },
  blockers: [], prio: 4, needsReReview: false, requested: false, teamRequested: false, ...more,
})
const MINE = [{ author: 'me', state: 'COMMENTED' }]

export async function run(t) {
  for (const n of [1, 2, 3, 4, 5, 6]) git(t.repo, ['push', '-q', 'origin', `HEAD:refs/pull/${n}/head`])
  t.setPrs([], 'me')
  const queue = async (actionable, blocked) => {
    fs.writeFileSync(path.join(t.repo, '.git/e2e-reviews.json'), JSON.stringify({ forLogin: 'me', actionable, blocked }))
    await t.api('POST', '/api/reviews/refresh')
    const shown = (rows) => rows.map((r) => r.number ?? r.pr.number).join()
    await until('the queue to be read', async () => {
      const { reviews: q } = await t.state()
      return q.state === 'ok' && shown(q.actionable) === shown(actionable) && shown(q.blocked) === shown(blocked)
    })
  }
  const sessions = async () => (await t.state()).sessions.filter((s) => s.pass?.command === 'review' && s.alive)
  const open = async () => (await sessions()).map((s) => s.pass.pr).sort().join()
  const line = async () => (await t.state()).automations.runs.find((r) => r.state === 'queued')?.text
  const context = async () => JSON.stringify([await open(), (await t.state()).automations.runs])
  const close = async (pr) => {
    const { id } = (await sessions()).find((s) => s.pass.pr === pr)
    await t.settled(id)
    await t.api('POST', `/api/session/${id}/kill`)
  }
  const id = randomUUID()
  const save = async (over) => {
    const { revision } = (await t.state()).automations.rules
    await t.api('POST', '/api/automations', { revision, rules: [{
      id, name: 'Prepare a walkthrough', on: true, if: [],
      when: [{ type: 'review.waiting', base: null, over, off: false }],
      do: { agent: 'claude', skill: 'orchd:walkthrough', args: '{pr}', prompt: '', in: 'own-worktree' },
    }] })
  }
  const blocked = [row(5, { blockers: ['conflicts'] })]

  await queue([row(1), row(2), row(3), row(4)], blocked)
  await save(5)
  await until('the number of the pane', async () => await line() === 'Holds back, 5 reviews wait, it starts at 6', { context })
  assert.equal(await open(), '')

  // One that asks for you goes first, and two are open at once.
  await queue([row(1), row(2), row(3), row(4, { requested: true })], blocked)
  await save(1)
  await until('two to be open', async () => await line() === 'Holds back, 2 reviews are open, finish one first', { context })
  assert.equal(await open(), '1,4')

  // Closed without a review, and reviewed and back with new commits: neither starts.
  await close(1)
  await until('the next to start', async () => await open() === '2,4', { context })
  await queue([row(1), row(2), row(4, {}, MINE), row(6, {}, MINE)], blocked)
  await close(2)
  // Both in one wait: an open review is not in the count, so the line can be there
  // before the killed session is gone.
  await until('only the blocked one to be left', async () =>
    await line() === 'Holds back, 1 review waits, it starts at 2' && await open() === '4', { context })

  // Asked again, it comes back and waits for no number.
  await queue([row(1, { requested: true, needsReReview: true })], blocked)
  await until('the one asked again', async () => await open() === '1,4', { context })
}
