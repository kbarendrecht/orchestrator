// Walk through all: as many PRs prepared as the setting says, the next on a finish, a merged one never.
//
// Worth a flow because the parts only meet here: the press, the poll it waits for, a
// worktree per PR at its real head, the typed line, and the forge's answer for a PR
// that left the queue. The unit tests hold the counting.

import assert from 'node:assert/strict'
import { git, until } from '../harness.mjs'

export const name = 'walk through the review queue, a few ahead'

export const options = {
  repo: 'acme/monorepo',
  githubToken: 'e2e-token',
  pollSeconds: 3600,
  reviewsCommand: [],
  config: { walkthrough_preview: true, review_prompt: '/review {pr}', walkthrough_language: 'Dutch' },
}

const VIEWER = 'e2e-viewer'
const rows = (...numbers) => numbers.map((number) => ({
  number, title: `pr ${number}`, asked: 'me', created_at: `2026-01-0${number - 300}T00:00:00Z`,
}))

export async function run(t) {
  // A review reads the PR's head off the remote, so each one has to be there.
  for (const n of [301, 302, 303, 304, 305, 306]) {
    git(t.repo, ['push', '-q', 'origin', `HEAD:refs/pull/${n}/head`])
  }
  t.setPrs([], VIEWER, { reviews: rows(301, 302, 303, 304, 305, 306) })
  await t.api('POST', '/api/reviews/refresh')
  await until('the queue to be read', async () =>
    (await t.state()).reviews.actionable?.length === 6)

  const reviews = async () => (await t.state()).sessions
    .filter((s) => s.pass?.command === 'review').map((s) => s.pass.pr).sort()
  const prepared = (n) => until(`${n} prepared`, async () => {
    const { walk } = await t.state()
    return walk.starting.length === 0 && walk.ready === n ? walk : null
  }, { context: async () => JSON.stringify((await t.state()).walk) })

  await t.api('POST', '/api/reviews/walk', { on: true, requested_only: true })
  assert.equal((await prepared(2)).todo, 4, 'two when nobody chose')
  // One more place, and it is filled without a new press.
  await t.api('POST', '/api/config', { ...await t.api('GET', '/api/config'), walkthrough_count: 3 })
  assert.equal((await prepared(3)).todo, 3)
  assert.deepEqual(await reviews(), [301, 302, 303], 'three, in the order of the queue')
  // The repo's own review goes along as the argument, so nothing in it knows of this.
  await until('the walkthrough to be typed', async () =>
    t.agentLog().includes('turn: /orchd:walkthrough 301 language=Dutch, /review 301'))

  // #304 merges while it waits, and #302 while it is prepared. Nothing has started for
  // either, and nothing does until one is finished.
  t.setPrs([], VIEWER, { reviews: rows(301, 303, 305, 306), ended: { 302: 'MERGED', 304: 'MERGED' } })
  const first = (await t.state()).sessions.find((s) => s.pass?.pr === 301)
  await t.settled(first.id)
  await t.api('POST', `/api/session/${first.id}/kill`)

  // Two places came free, 301's and the merged 302's, and 304 is passed over.
  await until('the next two to start', async () => (await reviews()).includes(306),
    { context: async () => JSON.stringify([(await t.state()).walk, await reviews()]) })
  assert.equal((await prepared(3)).todo, 0)
  assert.ok(!(await reviews()).includes(304), 'a merged PR was prepared')
  const merged = (await t.state()).sessions.find((s) => s.pass?.pr === 302)
  assert.equal(merged.name, 'merged', 'the prepared one says it merged')

  // Off starts no more and leaves what is open.
  const open = await reviews()
  await t.api('POST', '/api/reviews/walk', { on: false })
  assert.equal((await t.state()).walk.running, false)
  assert.deepEqual(await reviews(), open)
}
