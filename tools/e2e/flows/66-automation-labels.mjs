// A rule moves the slipstream labels of the pull requests above one that merges.
//
// The unit tests hold who is above whom. What only this can see is the poller asking
// after a pull request that has no worktree here, and the calls that reach `gh`.

import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import fs from 'node:fs'
import path from 'node:path'
import { until } from '../harness.mjs'

const VIEWER = 'e2e-user'

export const name = 'a merge moves the labels of the pull requests above it'
export const options = { repo: 'acme/monorepo', githubToken: 'e2e-token' }

export async function run(t) {
  const pr = (number, labels, body) => ({ number, head_ref: `feature/${number}`, checks: 'SUCCESS', labels, body })
  const url = (n) => `https://github.com/acme/monorepo/pull/${n}`
  const two = pr(2, ['bugfix', 'Slipstream'], `Text\n\nSlipstream of ${url(1)}, review [only these commits](${url(2)}/files/a..b)`)
  const three = pr(3, ['Slipstream (2x)'], `Slipstream of ${url(2)}`)
  const four = pr(4, ['Slipstream'], 'On its own')
  const rule = (name, labels, parent_text = 'Slipstream of') => ({
    id: randomUUID(), name, on: true, if: [],
    when: [{ type: 'pr.parent_merged', base: null, off: false, parent_text }],
    do: { agent: 'claude', skill: null, args: '', prompt: '', in: 'own-worktree', labels },
  })
  // In this order the second would undo the first, if it saw what the first one did.
  const swap = rule('swap', { remove: 'Slipstream (2x)', add: 'Slipstream' })
  const drop = rule('drop', { remove: 'Slipstream', add: '' })
  await assert.rejects(t.api('POST', '/api/automations', { revision: 0, rules: [rule('none', { remove: '', add: ' ' })] }), /needs a label/)
  await t.api('POST', '/api/automations', { revision: 0, rules: [swap, drop] })

  t.setPrs([pr(1, [], ''), two, three, four], VIEWER)
  await until('the four', async () => (await t.pollPrs()).prs.length === 4)
  const known = await t.api('GET', '/api/automations/choices')
  assert.deepEqual(known.labels, ['Slipstream', 'Slipstream (2x)', 'bugfix'])

  t.setPrs([two, three, four], VIEWER, { ended: { 1: 'MERGED' } })
  const runs = await until('the rules to run', async () => {
    const { automations } = await t.pollPrs()
    return automations.runs.length === 4 ? automations.runs : null
  }, { context: async () => JSON.stringify((await t.state()).automations.runs) })
  const said = (r, n) => runs.find((x) => x.rule === r.id && x.number === n)
  assert.equal(said(drop, 2).text, 'Removed the label Slipstream')
  assert.equal(said(drop, 2).session, null)
  assert.equal(said(swap, 3).text, 'Changed the label Slipstream (2x) to Slipstream')
  assert.equal(said(drop, 3).text, 'Skipped, it does not have the label Slipstream')
  assert.equal(said(swap, 2).state, 'skipped')
  assert.equal((await t.state()).sessions.length, 0, 'no agent for a label')

  const calls = fs.readFileSync(path.join(t.root, 'gh.jsonl'), 'utf8').trim().split('\n')
    .map((l) => JSON.parse(l).argv).filter((a) => a[0] === 'api').map((a) => a.slice(1).join(' '))
  const repo = 'repos/acme/monorepo'
  assert.deepEqual(calls.toSorted(), [
    `--method DELETE ${repo}/issues/2/labels/Slipstream`,
    `--method DELETE ${repo}/issues/3/labels/Slipstream%20%282x%29`,
    `--method POST ${repo}/issues/3/labels -f labels[]=Slipstream`,
    `${repo}/labels/Slipstream`,
  ])

  // The answer still says it merged, and the descriptions still name it.
  await t.restart()
  await until('the restart to poll', async () => (await t.pollPrs()).prs.length === 3)
  await t.pollPrs()
  assert.equal((await t.state()).automations.runs.length, 4, 'one merge is told once')
}
