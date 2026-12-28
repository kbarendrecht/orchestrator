// Saving the settings pane, which writes the config file the daemon is running on.
//
// The failure this guards against has happened, and it is not subtle: a write that
// replaces the file rather than merging into it costs every key the pane does not
// know about — the checkout, the port, the layout — and the app then reads the
// result as a first run and offers a folder picker for a project configured months
// ago. So the assertion that matters is about the keys nobody touched.
//
// The other half is what a save does to the daemon in front of you. Everything but
// the few fields read at start applies at once, and the answer asks for a restart only
// when one of those moved: the panel restarts on that answer and on nothing else, so a
// wrong `restart_required` either restarts for nothing or leaves a change unapplied.

import assert from 'node:assert/strict'
import fs from 'node:fs'
import path from 'node:path'

export const name = 'saving settings keeps the keys it does not know'

const config = (t) => JSON.parse(fs.readFileSync(path.join(t.cfg, 'config.json'), 'utf8'))

export async function run(t) {
  const before = config(t)
  assert.equal((await t.state()).several_in_main, false)

  const settings = {
    default_language: 'English',
    upstream_ref: before.upstream_ref,
    upstream_remote: before.upstream_remote,
    reviews_command: ['true'],
    /* The queue's source and its rules, sent together: `Settings` is a whole-object
       write, so a field left out is a 400 rather than a field left alone. */
    reviews_source: 'custom',
    reviews_rules: {
      filter: {
        labels_any: ['needs-review'],
        hide_drafts: true,
        hide_blocked: false,
        requested_only: false,
      },
      high_labels: ['security'],
      low_labels: ['chore'],
      skip_labels: ['no-review'],
    },
    main_processes: [],
    worktree_retention_days: 21,
    allow_several_in_main: true,
  }
  const saved = await t.api('POST', '/api/config', settings)
  assert.deepEqual(saved, { ok: true, restart_required: false },
    'none of these is fixed at start, so none of them needs a restart')

  const after = config(t)
  assert.equal(after.worktree_retention_days, 21)
  assert.equal(after.allow_several_in_main, true)
  assert.equal(after.default_language, 'English')
  /* **The queue's rules survive the round trip, nested and all.** They are the one
     setting with a struct inside a struct, and a merge that flattened or dropped a
     level would leave a queue configured in the pane and unfiltered in the daemon —
     with nothing to see, since the pane would read its own draft back. */
  assert.equal(after.reviews_source, 'custom')
  assert.deepEqual(after.reviews_rules.filter.labels_any, ['needs-review'])
  assert.equal(after.reviews_rules.filter.hide_drafts, true)
  assert.deepEqual(after.reviews_rules.high_labels, ['security'])
  assert.deepEqual(after.reviews_rules.skip_labels, ['no-review'])

  // The keys the pane has no control for. Each one is a way to lose a working
  // install to a save nobody thought was destructive.
  for (const key of ['main_checkout', 'port', 'worktrees_subdir', 'env_source', 'auto_resume']) {
    assert.deepEqual(after[key], before[key], `the save dropped ${key}`)
  }

  // Applied, not only written: the snapshot says so now, and the pane reads back
  // what was saved rather than what the daemon started with.
  assert.equal((await t.state()).several_in_main, true, 'a save applies at once')
  assert.equal((await t.api('GET', '/api/config')).worktree_retention_days, 21)

  /* The upstream ref is one of those, because the push guard's hook is built
     on it at start. Asked against what the daemon is *running*, so putting it back
     stops asking — a restart for a value that is already live would be a restart
     for nothing. */
  const moved = await t.api('POST', '/api/config', { ...settings, upstream_ref: 'upstream/elsewhere' })
  assert.equal(moved.restart_required, true, 'a new upstream ref needs a restart')
  // The walkthrough's skill is written at start, so turning it on waits for one too.
  const walk = await t.api('POST', '/api/config', { ...settings, walkthrough_preview: true })
  assert.equal(walk.restart_required, true, 'the walkthrough preview needs a restart')
  assert.equal(config(t).walkthrough_preview, true)
  // The next walkthrough reads the language, so it needs none.
  const dutch = await t.api('POST', '/api/config', { ...settings, walkthrough_language: 'Dutch' })
  assert.equal(dutch.restart_required, false, 'the walkthrough language applies at once')
  assert.equal(config(t).walkthrough_language, 'Dutch')
  assert.equal((await t.api('GET', '/api/config')).walkthrough_count, 2, 'two open when nobody chose')
  const more = await t.api('POST', '/api/config', { ...settings, walkthrough_count: 4 })
  assert.equal(more.restart_required, false, 'and so does how many are open')
  assert.equal(config(t).walkthrough_count, 4)
  const back = await t.api('POST', '/api/config', settings)
  assert.equal(back.restart_required, false, 'and putting it back does not')

  // And it is the file the next start reads.
  await t.restart()
  assert.equal((await t.state()).several_in_main, true)
}
