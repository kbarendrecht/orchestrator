// A rule keeps a few reviews prepared: always, on a pile, and only between two times.
//
// Worth a flow because the parts only meet here: the poll it starts from, a worktree
// per PR at its real head, the typed line, a session that closes and asks for the next
// poll, and a restart in which the open reviews must be back before anybody counts them.
// The unit tests hold which review is next.

import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import { git, until } from '../harness.mjs'

export const name = 'a rule keeps a few reviews ready, and the next starts on a finish'

export const options = {
  repo: 'acme/monorepo',
  githubToken: 'e2e-token',
  pollSeconds: 3600,
  autoResume: true,
  reviewsCommand: [],
  config: { walkthrough_preview: true, review_prompt: '/review {pr}', walkthrough_language: 'Dutch' },
}

const VIEWER = 'e2e-viewer'
const rows = (...numbers) => numbers.map((number) => ({
  number, title: `pr ${number}`, asked: 'me', created_at: `2026-01-0${number % 10}T00:00:00Z`,
}))
const hhmm = (minutes) => {
  const at = new Date(Date.now() + minutes * 60_000)
  return [at.getHours(), at.getMinutes()].map((n) => String(n).padStart(2, '0')).join(':')
}

export async function run(t) {
  // A review reads the PR's head off the remote, so each one has to be there.
  for (const n of [301, 302, 303, 304, 305, 306, 311, 312, 313, 314, 321]) {
    git(t.repo, ['push', '-q', 'origin', `HEAD:refs/pull/${n}/head`])
  }
  const queue = async (numbers, ended = {}) => {
    t.setPrs([], VIEWER, { reviews: rows(...numbers), ended })
    await t.api('POST', '/api/reviews/refresh')
    await until('the queue to be read', async () => {
      const { reviews: q } = await t.state()
      return q.state === 'ok' && q.actionable.map((r) => r.number).sort().join() === numbers.join()
    })
  }
  const sessions = async () => (await t.state()).sessions
    .filter((s) => s.pass?.command === 'review' && s.alive)
  const open = async () => (await sessions()).map((s) => s.pass.pr).sort()
  const line = async () => (await t.state()).automations.runs.find((r) => r.state === 'queued')?.text
  const context = async () => JSON.stringify([await open(), (await t.state()).automations.runs])
  const close = async (pr) => {
    const { id } = (await sessions()).find((s) => s.pass.pr === pr)
    await t.settled(id)
    await t.api('POST', `/api/session/${id}/kill`)
  }
  const id = randomUUID()
  const save = async (over, conditions = []) => {
    const { revision } = (await t.state()).automations.rules
    await t.api('POST', '/api/automations', { revision, rules: [{
      id, name: 'Prepare a walkthrough', on: true, if: conditions,
      when: [{ type: 'review.waiting', base: null, over, off: false }],
      do: { agent: 'claude', skill: 'orchd:walkthrough', args: '{pr}', prompt: '', in: 'own-worktree' },
    }] })
  }

  // Always two ready, also from what waited before the rule was there.
  await queue([301, 302, 303, 304, 305, 306])
  await save(0)
  await until('two to be open, and the rule to say so', async () =>
    await line() === 'Holds back, 2 reviews are open, finish one first', { context })
  assert.deepEqual(await open(), [301, 302], 'two when nobody chose, in the order of the queue')
  await until('the walkthrough to be typed', async () =>
    t.agentLog().includes('turn: /orchd:walkthrough 301 language=Dutch, /review 301'))
  await t.api('POST', '/api/config', { ...await t.api('GET', '/api/config'), walkthrough_count: 3 })
  await until('the third place to be filled', async () => await line() === 'Holds back, 3 reviews are open, finish one first', { context })
  assert.deepEqual(await open(), [301, 302, 303])

  // The three come back, and are counted before anything starts.
  for (const s of await sessions()) await t.settled(s.id)
  await t.restart()
  await until('the rule to look again', async () => await line() === 'Holds back, 3 reviews are open, finish one first', { context })
  assert.deepEqual(await open(), [301, 302, 303], 'a restart starts nothing extra')

  // #304 merges while it waits, and #302 while it is prepared.
  await queue([301, 303, 305, 306], { 302: 'MERGED', 304: 'MERGED' })
  await until('the place of the merged one to be taken', async () => (await open()).includes(305), { context })
  assert.equal((await t.state()).sessions.find((s) => s.pass?.pr === 302).name, 'merged')
  // Closed without a review: the next one starts, and this one does not come back.
  await close(301)
  await until('the next to start', async () => (await open()).includes(306), { context })
  assert.deepEqual(await open(), [302, 303, 305, 306], 'and neither 301 nor 304')

  // A pile: nothing at three, and at four it starts.
  for (const pr of [302, 303, 305, 306]) await close(pr)
  await until('all to be closed', async () => (await open()).length === 0, { context })
  await save(3)
  await queue([311, 312, 313])
  await until('the rule to wait for one more', async () => await line() === 'Holds back, 3 reviews wait, it starts at 4', { context })
  assert.deepEqual(await open(), [])
  await queue([311, 312, 313, 314])
  await until('the pile to start', async () => (await open()).length === 3, { context })
  // One is left, which is no pile, and it is still worked off.
  await close(311)
  await until('the last of the pile', async () => (await open()).includes(314), { context })

  // Only between two times. A review it holds back is not lost.
  for (const pr of [312, 313, 314]) await close(pr)
  await until('all to be closed', async () => (await open()).length === 0, { context })
  await save(0, [{ type: 'clock.time', from: hhmm(120), to: hhmm(180), off: false }])
  await queue([321])
  await until('the rule to hold back', async () => (await line())?.startsWith('Holds back, it is '), { context })
  assert.deepEqual(await open(), [])
  await save(0, [{ type: 'clock.time', from: hhmm(-60), to: hhmm(60), off: false }])
  await until('it to start in its hour', async () => (await open()).join() === '321', { context })
}
