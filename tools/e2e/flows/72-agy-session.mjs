// An Antigravity session, end to end: started, followed, asked, refused what it cannot
// do, given a fix run, and brought back after a restart.
//
// What sets it apart is that its conversation goes on in the folder it began in,
// whatever folder it is resumed in, so a swap, a move and a fork of one are refused.
// `fake-agy.mjs` refuses to start where the real one would go wrong in silence.

import assert from 'node:assert/strict'
import fs from 'node:fs'
import path from 'node:path'
import { branchOf, git, until } from '../harness.mjs'

export const name = 'an antigravity session starts, waits, stays in its folder, fixes a PR and is resumed'
const PR = 101
const HEAD = 'feature/fix-me'
export const options = {
  agy: true, autoResume: true, repo: 'acme/monorepo', githubToken: 'e2e-token', pollSeconds: 30,
}

const argvOf = (t, id) => JSON.parse(fs.readFileSync(path.join(t.root, 'agy-argv', id), 'utf8'))

export async function run(t) {
  await until('the board to find agy', async () => (await t.state()).agents.includes('agy') || null)
  assert.equal((await t.state()).default_agent, 'claude', 'it is never the default by itself')

  const { session: id } = await t.api('POST', '/api/worktree', { name: 'ag', agent: 'agy' })
  await t.settled(id)
  const row = await t.transcribed(id)
  assert.equal(row.agent, 'agy')
  const { id: conversation } = argvOf(t, id)
  assert.equal(row.conversation_id, conversation, 'its own id, learned from a hook')
  assert.deepEqual([row.can_fork, row.can_move, row.can_rewind], [false, false, false])

  // Refused with nothing changed: the same process, the same branches, no new tree.
  const before = [branchOf(t.repo), branchOf(t.worktreePath('ag'))]
  const trees = (await t.state()).workspaces.length
  const stays = /only continue in the folder it started in/
  await assert.rejects(() => t.api('POST', '/api/workspace/ag/swap-main', { session: id }), stays)
  await assert.rejects(() => t.api('POST', `/api/session/${id}/fork`), /cannot fork/)
  assert.deepEqual([branchOf(t.repo), branchOf(t.worktreePath('ag'))], before)
  assert.equal((await t.state()).workspaces.length, trees)
  assert.equal((await t.session(id)).pid, row.pid, 'and it was not stopped')

  // Its pane, typed into the way you would.
  const token = [...t.log().matchAll(/token=([a-z0-9]+)/g)].at(-1)[1]
  const ws = new WebSocket(`ws://127.0.0.1:${t.port}/ws/pty?token=${token}&target=session:${id}`)
  await new Promise((r, j) => { ws.onopen = r; ws.onerror = () => j(new Error('no pane')) })
  const type = (line) => ws.send(new TextEncoder().encode(`${line}\r`))
  const waits = (reason) => until(`the row to read ${reason}`, async () =>
    (await t.session(id)).state.reason === reason || null)

  // Both answers look the same in the title, and only one of them goes on.
  type('ask touch asked.txt')
  await waits('needs_permission')
  type('no')
  await waits('interrupted')
  assert.ok(!t.agentLog().includes('ran: touch asked.txt'))
  type('ask touch asked.txt')
  await waits('needs_permission')
  type('yes')
  await waits('turn_complete')
  assert.ok(t.agentLog().includes('ran: touch asked.txt'))

  // The push guard, answered in the one way this agent listens to.
  type('run git push origin HEAD:main')
  await until('the push to be refused', async () => t.agentLog().includes('refused: orchd:') || null)
  assert.ok(!t.agentLog().includes('ran: git push'))
  await waits('turn_complete')
  ws.close()

  // A run on a checkout whose default is agy, on its own line for a skill.
  const settings = await t.api('GET', '/api/config')
  await t.api('POST', '/api/config', { ...settings, default_agent: 'agy' })
  git(t.repo, ['branch', HEAD])
  t.setPrs([{ number: PR, head_ref: HEAD }], 'e2e-viewer')
  await until('the poll to report the PR as pushable', async () =>
    (await t.pollPrs()).prs.find((p) => p.number === PR)?.head_pushable === true)
  const { session: fix } = await t.api('POST', `/api/pr/${PR}/fix-pr`)
  const run = await t.settled(fix)
  assert.equal(run.agent, 'agy')
  assert.deepEqual(run.pass, { pr: PR, command: 'fix-pr' })
  assert.ok(t.agentLog().includes(`agy turn: orchd:fix-pr ${PR}`))
  await t.api('POST', `/api/session/${fix}/kill`)
  await until('the run to end', async () => !(await t.session(fix))?.alive || null)

  await t.restart()
  const back = await t.settled(id)
  assert.equal(back.alive, true, 'auto-resume brought it back')
  assert.equal(argvOf(t, id).continues, conversation, 'in the same conversation')
}
