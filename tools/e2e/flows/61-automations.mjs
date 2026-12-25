// A rule starts one session when the checks of a pull request turn red, a condition
// that is not true starts none and says why, and a restart repeats nothing.
//
// The unit tests hold the engine. What only this can see is the wiring: the poller
// handing its answer over, the usage arriving through the status line the daemon
// installs, the state read back before the next daemon's first poll, and the line
// reaching the agent.

import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import fs from 'node:fs'
import path from 'node:path'
import { git, until } from '../harness.mjs'

const VIEWER = 'e2e-user'

export const name = 'a rule starts once, a false condition starts nothing, a restart repeats neither'
export const options = { repo: 'acme/monorepo', githubToken: 'e2e-token' }

export async function run(t) {
  const pr = (number, checks, sha) => ({ number, head_ref: `feature/${number}`, checks, head_sha: sha })
  for (const n of [1, 2, 3, 4]) git(t.repo, ['branch', `feature/${n}`])
  git(t.repo, ['push', '-q', 'origin', '--all'])
  const runs = async () => (await t.state()).automations.runs
  /* Polled until it holds: a fetch already in flight when the file changed answers
     from the old copy, as flow 08 spells out. */
  const see = async (what, prs, ok) => {
    t.setPrs(prs, VIEWER)
    return until(what, async () => {
      const s = await t.pollPrs()
      return ok(s) ? s : null
    }, { context: async () => JSON.stringify(await runs()) })
  }
  const ran = (n, state) => (s) => s.automations.runs.some((r) => r.number === n && r.state !== 'working' && (!state || r.state === state))

  /* The usage, the way Claude Code gives it: the status line command out of the
     settings file the daemon wrote, with the payload on stdin. The project has a
     status line of its own, which must still be what is printed. */
  fs.mkdirSync(path.join(t.repo, '.claude'), { recursive: true })
  fs.writeFileSync(path.join(t.repo, '.claude/settings.local.json'),
    JSON.stringify({ statusLine: { type: 'command', command: 'echo my own line' } }))
  const settings = fs.readdirSync(t.cfg, { recursive: true, encoding: 'utf8' })
    .map((f) => path.join(t.cfg, f))
    .filter((f) => f.endsWith('.json'))
    .map((f) => JSON.parse(fs.readFileSync(f, 'utf8')))
    .find((s) => s.statusLine)
  assert.ok(settings, 'the daemon installs a status line')
  const { session: mine } = await t.api('POST', '/api/worktree', { name: 'mine' })
  await t.settled(mine)
  const use = async (percent) => {
    const r = spawnSync('sh', ['-c', settings.statusLine.command], {
      encoding: 'utf8',
      env: { ...process.env, HOME: t.home, ORCH_URL: `http://127.0.0.1:${t.port}` },
      input: JSON.stringify({
        session_id: mine,
        workspace: { project_dir: t.repo },
        rate_limits: { five_hour: { used_percentage: percent, resets_at: Math.floor(Date.now() / 1000) + 3600 } },
      }),
    })
    assert.equal(r.stdout.trim(), 'my own line', `the project's own status line is still drawn: ${r.stderr}`)
    await until(`the daemon to know ${percent}%`, async () =>
      (await t.api('GET', '/api/automations/choices')).claude?.used === percent)
  }

  const rule = {
    id: randomUUID(), name: 'Red', on: true, at_most: 1,
    when: [{ type: 'pr.checks_red', base: null, off: false }],
    if: [{ type: 'usage.claude', is: 'less', percent: 80, off: false }],
    do: { agent: 'claude', skill: null, args: '', prompt: 'look at #{pr}', in: 'own-worktree' },
  }
  await see('the baseline', [pr(1, 'FAILURE', 'a'), pr(2, 'SUCCESS', 'b')], (s) => s.prs.length === 2)
  await t.api('POST', '/api/automations', { revision: 0, rules: [rule] })
  await assert.rejects(t.api('POST', '/api/automations', { revision: 0, rules: [] }), 'a save from an old copy is refused')
  await use(20)

  const second = [pr(1, 'FAILURE', 'a'), pr(2, 'FAILURE', 'c')]
  const s = await see('the rule to start for #2', second, ran(2, 'done'))
  assert.deepEqual(s.automations.runs.map((r) => r.number), [2], 'a PR that was red before the rule is not news')
  const { session } = s.automations.runs[0]
  assert.equal((await t.session(session)).name, 'Red #2')
  await until('the agent to get the line', async () => t.agentLog().includes('turn: look at #2'))

  await use(91)
  const third = [...second, pr(3, 'FAILURE', 'd')]
  // Green first, so its red is a change.
  await see('#3 to be known', [...second, pr(3, 'SUCCESS', 'x')], (x) => x.prs.length === 3)
  const over = await see('the rule to skip #3', third, ran(3, 'skipped'))
  assert.match(over.automations.runs[0].text, /91%/, 'the run says why')
  assert.equal(over.automations.runs[0].session, null)
  const sessions = over.sessions.length

  await t.restart()
  await until('the restart to poll', async () => (await t.pollPrs()).prs.length === 3)
  await new Promise((r) => setTimeout(r, 1000))
  const back = await t.state()
  assert.equal(back.automations.rules.revision, 1, 'the rules came back')
  assert.deepEqual(back.automations.runs.map((r) => r.number), [3, 2], 'and nothing ran again')
  assert.equal(back.sessions.length, sessions)

  // Run now does not ask the condition, which is still not true.
  const now = await t.api('POST', `/api/automations/rule/${rule.id}/run`, { number: 3 })
  // Without the conditions, or this never comes.
  await until('Run now to reach the agent', async () => t.agentLog().includes('turn: look at #3'))
  await assert.rejects(t.api('POST', `/api/automations/rule/${rule.id}/run`, { number: 99 }), /not in the last poll/)
}
