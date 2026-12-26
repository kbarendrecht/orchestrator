// A rule about stories: what was there starts nothing, each new story gets a session of
// its own, one at a time, and an epic that goes over its number is one run. What came
// while the app was closed does not start, and can be started by hand.
//
// The unit tests hold which story is news. What only this can see is the queue over real
// sessions: that the second waits for the first, also through a restart.

import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import fs from 'node:fs'
import path from 'node:path'
import { git, until } from '../harness.mjs'

export const name = 'a rule about stories takes them one at a time, and never late'
export const options = { tracker: true, turns: 0 }

export async function run(t) {
  const board = {
    epics: [{ id: 9, name: 'Checkout' }, { id: 8, name: 'Old', completed: true }],
    states: [{ id: 500, name: 'Ready' }],
  }
  const story = (id, more = {}) => ({
    id, name: `story ${id}`, story_type: 'feature', epic_id: 9, labels: [], owner_ids: [],
    workflow_state_id: 400, moved_at: new Date().toISOString(), completed: false, ...more,
  })
  const have = []
  const put = (...more) => { have.push(...more); t.setStories({ ...board, stories: have }) }
  put(story(1))

  const watch = { id: '9', name: 'Checkout', over: 0 }
  const rule = (name, type, extra, prompt, place) => ({
    id: randomUUID(), name, on: true, at_most: 1, if: [],
    when: [{ type, base: null, off: false, watch, ...extra }],
    do: { agent: 'claude', skill: null, args: '', prompt, in: place },
  })
  const added = rule('plan', 'story.added', {}, 'plan {story}', 'own-worktree')
  added.if.push({ type: 'story.type', is: false, kind: 'chore', off: false })
  const ready = rule('go', 'story.state', { watch: { id: '500', name: 'Ready', over: 0 } }, 'go {story}', 'new-worktree')
  const over = rule('triage', 'epic.over', { watch: { ...watch, over: 4 } }, 'triage {epic}: {stories}', 'new-worktree')

  const view = async () => (await t.state()).automations
  const runs = async (r) => (await view()).runs.filter((x) => x.rule === r.id)
  const context = async () => JSON.stringify((await view()).runs)
  const typed = (line) => t.agentLog().split(`turn: ${line}`).length - 1
  /** A save is what makes the daemon look at once. */
  const look = async (rules) => t.api('POST', '/api/automations', {
    revision: (await view()).rules.revision, rules: rules ?? (await view()).rules.rules,
  })

  assert.deepEqual(await t.api('GET', '/api/automations/board'), {
    epics: [{ id: '9', name: 'Checkout' }], states: [{ id: '500', name: 'Ready' }],
  }, 'an epic that is done is not offered')

  // The tracker is out: the page is told, and the first good look is the baseline.
  t.setStories(null)
  await look([added, ready, over])
  await until('the page to be told', async () => (await view()).trouble)
  put()
  await look()
  await until('it to be over', async () => (await view()).trouble === null)

  // Three at once, one agent.
  t.hold(true)
  put(story(2), story(3), story(4, { story_type: 'chore' }))
  await look()
  const states = async () => (await runs(added)).map((r) => `${r.about} ${r.state}`).sort()
  await until('the first to work and the others to wait', async () =>
    (await states()).join() === 'sc-2 working,sc-3 queued,sc-4 queued', { context })
  await until('its line', async () => typed('plan 2') === 1)
  // Longer than the queue looks: the second is not started behind it.
  await new Promise((r) => setTimeout(r, 4000))
  assert.equal(typed('plan 3'), 0)
  assert.equal(git(t.worktreePath('sc-2'), ['branch', '--show-current']).trim(), 'worktree-sc-2')

  // Closed on it: the queue is still there, and a story that comes meanwhile is not news.
  await t.stop()
  put(story(5), story(6, { epic_id: null, workflow_state_id: 500 }))
  t.hold(false)
  await t.restart()
  await until('the queue to go on', async () =>
    (await states()).join() === 'sc-2 failed,sc-3 done,sc-4 skipped', { context, timeout: 30_000 })
  assert.equal(typed('plan 3'), 1)
  assert.equal(typed('plan 1') + typed('plan 5'), 0, 'neither the baseline nor a missed story started')
  assert.equal((await runs(added)).find((r) => r.about === 'sc-4').text, 'Skipped, the story is a chore')

  // The others say what they missed, and both can be started by hand.
  const [late] = await runs(ready)
  assert.equal(late.text, 'Skipped, the app did not run')
  assert.equal(late.again, true)
  await t.api('POST', `/api/automations/rule/${ready.id}/run`, { run: late.id })
  await until('the line of the story', async () => typed('go 6') === 1)
  assert.deepEqual((await runs(ready)).map((r) => r.about), ['sc-6'], 'the skipped run made place for this one')
  const [big] = await runs(over)
  assert.equal(big.text, 'Skipped, the app did not run')
  // One line for all of them, with what is in the epic now.
  have[1].completed = true
  put()
  await t.api('POST', `/api/automations/rule/${over.id}/run`, { run: big.id })
  await until('one line for the epic', async () => typed('triage 9: 1, 3, 4, 5') === 1, { context: async () => t.agentLog() })

  // Four open now. The fifth takes it over the number, while the app runs.
  await look()
  // The save only asks for a look. The file says when it was taken: a story that is put
  // there before it makes five the number the daemon starts from.
  await until('the epic to be seen at four', () => {
    const at = path.join(t.root, 'cfg', 'automation-state.json')
    return JSON.parse(fs.readFileSync(at, 'utf8')).lists['epic:9'].open === 4
  }, { context })
  put(story(7))
  await look()
  await until('one run for the epic', async () => typed('triage 9: 1, 3, 4, 5, 7') === 1, { context })
  assert.equal((await runs(over)).length, 2)

  // By hand, for a story of your choice.
  const choice = await t.api('GET', `/api/automations/rule/${added.id}/stories`)
  assert.ok(choice.some((s) => s.id === 'sc-1' && s.name === 'story 1'), JSON.stringify(choice))
  await t.api('POST', `/api/automations/rule/${added.id}/run`, { story: 'sc-1' })
  await until('its line', async () => typed('plan 1') === 1)
}
