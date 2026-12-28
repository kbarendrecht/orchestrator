// `orch wait-for`, `orch stop` and `orch automations runs`, through the real `orch`.
//
// What only this can see is the wait itself: a long poll on the ask token that must
// hold while the other agent works and return on the turn's end, not on the idle
// moment before its prompt was typed.

import assert from 'node:assert/strict'
import path from 'node:path'
import { execFile } from 'node:child_process'
import { repoRoot, until } from '../harness.mjs'

export const name = 'an agent waits for another to finish, stops its process, and reads the runs of a rule'
export const options = {
  processes: [
    { name: 'watch', command: ['sh', '-c', 'while :; do sleep 1; done'], autostart: false },
  ],
}

const ORCH = path.join(repoRoot, 'target/debug/orch')

export async function run(t) {
  const { session } = await t.api('POST', '/api/session', { workspace: 'main' })
  await t.settled(session)
  const env = {
    PATH: process.env.PATH,
    ORCH_URL: `http://127.0.0.1:${t.port}`,
    ORCH_SESSION_ID: session,
    ORCH_ASK_TOKEN: t.askToken(session),
  }
  const orch = (...args) => new Promise((resolve, reject) => {
    execFile(ORCH, args, { env, encoding: 'utf8' },
      (err, out, said) => (err ? reject(new Error(said)) : resolve(out.trim())))
  })

  t.hold(true)
  const child = (await orch('new', '--worktree', 'helper', '--prompt', 'do it')).split(/\s+/)[0]
  let returned = null
  const waiting = orch('wait-for', child).then((out) => { returned = out; return out })
  await until('the helper to work', async () => (await t.session(child))?.state.state === 'working')
  // Several looks' worth: every snapshot in here wakes the wait.
  await new Promise((r) => setTimeout(r, 700))
  assert.equal(returned, null, 'it returned while the helper was working')
  t.hold(false)
  assert.equal(await waiting, `${child}  your_turn  turn_complete`)

  await assert.rejects(orch('wait-for', session), /is this session/)
  await t.api('POST', `/api/session/${child}/kill`)
  await until('the helper to end', async () => !(await t.session(child))?.alive)
  assert.match(await orch('wait-for', child), new RegExp(`^${child}  (exited|archived)`))

  // A process: only a declared one that runs, and its tab stays.
  const watch = async () => (await t.workspace('main')).processes.find((p) => p.name === 'watch')
  await assert.rejects(orch('stop', 'watch'), /no process called watch is running/)
  await orch('run', 'watch')
  assert.equal((await watch()).alive, true)
  assert.equal(await orch('stop', 'watch'), 'stopped watch')
  await until('the process to end', async () => (await watch())?.alive === false)
  await orch('run', 'watch')
  assert.equal((await watch()).alive, true, 'it starts again after a stop')
  await t.api('POST', '/api/workspace/main/shell')
  await assert.rejects(orch('stop', 'shell'), /no process called shell/, 'a shell is the user\'s')

  // The runs of a rule, through the page's own save and Run now.
  const id = 'b1b7a5a0-3f5e-4c1c-9d53-0c6d0f0e7a11'
  const clock = { days: Array(7).fill(true), from: '04:00' }
  await t.api('POST', '/api/automations', { revision: 0, rules: [{
    id, name: 'Nightly', on: true, when: [{ type: 'clock.at', clock }],
    do: { agent: 'claude', prompt: 'tidy up', in: 'new-worktree' },
  }] })
  assert.equal(await orch('automations', 'runs', id), 'no runs')
  const { session: started } = await t.api('POST', `/api/automations/rule/${id}/run`, {})
  assert.match(await orch('automations', 'runs', id), new RegExp(`^0m  \\w+  .*${started}$`))
  await assert.rejects(orch('automations', 'runs', session), /there is no rule/)
}
