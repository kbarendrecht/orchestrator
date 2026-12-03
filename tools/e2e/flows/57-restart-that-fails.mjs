// A restart that cannot bring a session back leaves its row stopped, not archived.
//
// Reported from a Mac (#72): a restart round ran out of file descriptors, six
// sessions failed to come back, and each went to the archive, to be found and
// resumed by hand. A restart is orchd's doing, so the row it could not restart
// stays where it was and offers Resume, the way an outside kill does.

import assert from 'node:assert/strict'
import { until } from '../harness.mjs'

export const name = 'a restart that cannot bring a session back leaves it stopped'

export async function run(t) {
  const { session: id } = await t.api('POST', '/api/worktree', { name: 'fragile' })
  await t.settled(id)

  /* The resume dies at once, and so does the fork it falls back to: the restart
     has nothing left to try. A real `--resume` takes no turn, so none is owed. */
  t.setTurns(0)
  t.dieOnResume(0, 2)
  assert.deepEqual(await t.api('POST', '/api/sessions/restart'), { queued: 1, now: 1 })

  const stopped = await until('the failed restart to leave the row stopped', async () => {
    const s = await t.session(id)
    return s?.killed === 'restart' ? s : null
  })
  assert.equal(stopped.alive, false, 'a stopped row has no agent')
  assert.equal(stopped.workspace, 'fragile', 'it stayed in its own workspace')
  const others = (await t.state()).sessions.filter((s) => s.id !== id && s.alive)
  assert.deepEqual(others, [], 'no fork took its place')

  // Resume is what clears it, under the same id.
  await t.api('POST', `/api/session/${id}/resume`)
  await t.settled(id)
  const back = await t.session(id)
  assert.equal(back.killed, null, 'a resumed session still reads as stopped')
  assert.equal(back.alive, true, 'the resume did not bring the agent back')
}
