// A turn that ended to wait for a background command, and the restart that kills it.
//
// The turn is finished, so nothing marks it as cut off, and Claude Code starts no
// turn for a command that died with it: without `Session::shell_lost` the session
// sits at its prompt and Continue passes it by.

import assert from 'node:assert/strict'
import { until } from '../harness.mjs'

export const name = 'Continue reaches a session whose background shell a restart killed'
export const options = { autoResume: true }

export async function run(t) {
  const { session: waiting } = await t.api('POST', '/api/worktree', { name: 'waiting' })
  await t.settled(waiting)
  const { session: done } = await t.api('POST', '/api/worktree', { name: 'done' })
  await t.settled(done)

  // Through `working` first, so `settled` afterwards means this `Stop` has landed:
  // both hooks are answered before the daemon acts on them.
  const endTurn = async (id, background_tasks) => {
    await t.api('POST', '/hooks/user-prompt-submit', { session_id: id, hook_event_name: 'UserPromptSubmit' })
    await t.settled(id, ['working'])
    await t.api('POST', '/hooks/stop', { session_id: id, hook_event_name: 'Stop', background_tasks })
    await t.settled(id)
  }
  await endTurn(waiting, [{ type: 'shell' }])
  await endTurn(done, [])

  // A resumed agent says nothing until it is prompted, which is the point here.
  t.setTurns(0)
  await t.restart()
  for (const id of [waiting, done]) {
    await until('the session to be back at its prompt', async () => {
      const s = await t.session(id)
      return s?.alive && s.state.reason === 'ready'
    })
  }

  const back = await t.session(waiting)
  assert.equal(back.interrupted, false, 'its turn had finished')
  assert.equal(back.shell_lost, true, 'the restart forgot the shell it killed')
  assert.equal((await t.session(done)).shell_lost, false)

  const { nudged } = await t.api('POST', '/api/sessions/nudge', {})
  assert.deepEqual(nudged, [waiting], 'Continue reaches the waiting session and leaves the finished one')
  await until('the turn Continue started to clear it', async () =>
    (await t.session(waiting)).shell_lost === false)
}
