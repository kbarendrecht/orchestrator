// Which session a rule's line goes to: its own one again, that one asleep, never
// yours, a review's tree, and a Codex session.
//
// `trigger_run::hand_over` decides this from live session states, so only a running
// daemon with real ptys can show that the line arrived where it should, and once.

import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import fs from 'node:fs'
import path from 'node:path'
import { git, until } from '../harness.mjs'

const VIEWER = 'e2e-user'

export const name = 'a rule goes on in its own session, wakes it, and leaves yours alone'
export const options = {
  repo: 'acme/monorepo', githubToken: 'e2e-token', reviewsCommand: [], codex: true,
}

export async function run(t) {
  for (const n of [1, 2, 3]) git(t.repo, ['branch', `feature/${n}`])
  git(t.repo, ['push', '-q', 'origin', '--all'])
  // The review tree is fetched from the pull ref GitHub makes.
  git(t.repo, ['push', '-q', 'origin', 'feature/1:refs/pull/7/head'])
  const prs = new Map()
  const reviews = []
  const publish = () => t.setPrs([...prs.values()], VIEWER, { reviews })
  const set = (number, checks, sha) => {
    prs.set(number, { number, head_ref: `feature/${number}`, checks, head_sha: sha })
    publish()
  }
  const runs = async () => (await t.state()).automations.runs
  const context = async () => JSON.stringify(await runs())
  /** The newest run for a PR, once there are `count` of them and it is at rest. */
  const ran = (number, count) => until(`run ${count} for #${number}`, async () => {
    await t.pollPrs()
    const of = (await runs()).filter((r) => r.number === number)
    return of.length === count && of[0].state !== 'working' ? of[0] : null
  }, { context })
  const typed = (line) => t.agentLog().split(`turn: ${line}`).length - 1

  const rule = (name, extra) => ({
    id: randomUUID(), name, on: true,
    when: [{ type: 'pr.checks_red', base: null, off: false }], if: [],
    do: { agent: 'claude', model: 'haiku', skill: null, args: '', prompt: 'look at #{pr}', in: 'own-worktree' },
    ...extra,
  })
  for (const n of [1, 2]) set(n, 'SUCCESS', `green-${n}`)
  await until('the baseline', async () => (await t.pollPrs()).prs.length === 2)
  const red = rule('Red')
  const review = rule('Review', {
    when: [{ type: 'review.requested', base: null, off: false }],
    do: { agent: 'claude', effort: 'low', skill: 'orchd:review', args: '{pr}', prompt: '', in: 'own-worktree' },
  })
  await t.api('POST', '/api/reviews/refresh')
  await until('the review queue', async () => (await t.state()).reviews.state === 'ok')
  await t.api('POST', '/api/automations', { revision: 0, rules: [red, review] })

  // Its own session, at its prompt: the second try is typed there.
  set(1, 'FAILURE', 'a')
  const first = await ran(1, 1)
  await until('the first line', async () => typed('look at #1') === 1)
  assert.match(t.agentLog(), new RegExp(`${first.session.slice(0, 8)} new in .* model haiku`), 'on the model of the rule')
  await t.settled(first.session)
  set(1, 'FAILURE', 'b')
  const second = await ran(1, 2)
  assert.equal(second.session, first.session, 'the second try goes on in the same session')
  await until('the second line', async () => typed('look at #1') === 2)
  await t.settled(first.session)

  // Asleep, it is woken for the third.
  await t.api('POST', `/api/session/${first.session}/sleep`)
  await until('it to sleep', async () => {
    const s = await t.session(first.session)
    return s?.asleep && !s.alive
  })
  set(1, 'FAILURE', 'c')
  const third = await ran(1, 3)
  assert.equal(third.session, first.session, 'the sleeper is woken, not doubled')
  await until('the woken session to be up', async () => (await t.session(first.session))?.alive, { context })
  assert.equal((await t.state()).sessions.filter((s) => s.name === 'Red #1').length, 1)

  await until('the third line', async () => typed('look at #1') === 3, { context: async () => t.agentLog() })

  // Three is the limit.
  set(1, 'FAILURE', 'd')
  const fourth = await ran(1, 4)
  assert.equal(fourth.state, 'failed')
  assert.match(fourth.text, /Still red after 3/)

  // Green begins the count again. Asleep and with no way back, the run says so.
  set(1, 'SUCCESS', 'e')
  await until('green to be seen', async () => (await t.pollPrs()).prs.find((p) => p.number === 1)?.checks === 'passing')
  await t.settled(first.session)
  await t.api('POST', `/api/session/${first.session}/sleep`)
  await until('it to sleep again', async () => {
    const s = await t.session(first.session)
    return s?.asleep && !s.alive
  })
  t.dieOnResume(0, 9)
  set(1, 'FAILURE', 'f')
  await ran(1, 5)
  await until('the run to fail', async () => (await runs()).find((r) => r.number === 1)?.text === 'Its session could not be resumed', { context })
  t.dieOnResume(0, 0)

  // Yours, on the branch: nothing is typed and nothing starts.
  const { session: mine } = await t.api('POST', '/api/pr/2/open', { where: 'worktree' })
  await t.settled(mine)
  set(2, 'FAILURE', 'e')
  const yours = await ran(2, 1)
  assert.equal(yours.state, 'skipped')
  assert.match(yours.text, /session is open/)
  assert.equal(typed('look at #2'), 0, 'your session is left alone')

  // A review that asks for you gets its own tree.
  reviews.push({ number: 7, title: 'please look', asked: 'me' })
  publish()
  const asked = await until('the review rule to run', async () => {
    await t.api('POST', '/api/reviews/refresh')
    const r = (await runs()).find((x) => x.number === 7)
    return r && r.state !== 'working' ? r : null
  }, { context })
  assert.equal(asked.state, 'done', asked.text)
  await until('the review line', async () => typed('/orchd:review 7') === 1)
  assert.match(t.agentLog(), new RegExp(`${asked.session.slice(0, 8)} new in .* effort low`), 'a built-in skill gets the effort too')

  // Codex takes the prompt too.
  const { rules } = (await t.state()).automations
  await t.api('POST', '/api/automations', {
    revision: rules.revision,
    rules: [...rules.rules, rule('Codex', {
      when: [{ type: 'pr.opened', base: null, off: false }],
      do: { agent: 'codex', skill: null, args: '', prompt: 'read #{pr}', in: 'own-worktree' },
    })],
  })
  set(3, 'SUCCESS', 'f')
  const cx = await until('the codex rule to start', async () => {
    await t.pollPrs()
    return (await runs()).find((x) => x.number === 3 && x.session)
  }, { context })
  assert.equal((await t.session(cx.session)).agent, 'codex')
  // In its argv, so no menu it opens on can take the line for an answer.
  const argv = await until('codex to start', async () => {
    const at = path.join(t.root, 'codex-argv', cx.session)
    return fs.existsSync(at) ? fs.readFileSync(at, 'utf8') : null
  })
  assert.ok(argv.includes('read #3'), argv)
}
