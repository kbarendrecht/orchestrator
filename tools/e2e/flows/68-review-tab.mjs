// A walkthrough through the real `orch`: the session has its Review tab from the start,
// the agent writes chapters about the PR's own diff, a message does not release its
// question, and Post is what lets the review out, in GitHub's shape. Posted, the session
// closes, and a second round starts on an open point.
//
// It drives `orch` directly, like flow 58: what is under test is the daemon and the
// binary agreeing.

import assert from 'node:assert/strict'
import { execFile, execFileSync } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import fs from 'node:fs'
import path from 'node:path'
import { git, repoRoot, until } from '../harness.mjs'

const ORCH = path.join(repoRoot, 'target/debug/orch')

export const name = 'a walkthrough on the Review tab, from the first chapter to Post'

export const options = {
  repo: 'acme/monorepo',
  githubToken: 'e2e-token',
  pollSeconds: 3600,
  reviewsCommand: [],
  config: { walkthrough_preview: true, review_prompt: '/review {pr}' },
}

export async function run(t) {
  // The PR is a commit on the remote and nowhere else, as somebody else's is.
  const tree = path.join(t.root, 'theirs')
  git(t.repo, ['worktree', 'add', '-q', '--detach', tree])
  fs.writeFileSync(path.join(tree, 'counted.txt'), 'one\ntwo\n')
  fs.writeFileSync(path.join(tree, 'spare.txt'), 'x\n')
  git(tree, ['add', '.'])
  git(tree, ['commit', '-qm', 'count'])
  git(tree, ['push', '-q', 'origin', 'HEAD:refs/pull/401/head'])
  const head = git(tree, ['rev-parse', 'HEAD']).trim()
  git(t.repo, ['worktree', 'remove', '--force', tree])

  const { session } = await t.api('POST', '/api/pr/401/review')
  const mine = async () => (await t.state()).sessions.find((s) => s.id === session)
  assert.equal((await mine()).review?.open, 0, 'the tab is there before the agent wrote anything')
  await t.settled(session)

  const env = {
    ...process.env,
    ORCH_URL: `http://127.0.0.1:${t.port}`,
    ORCH_SESSION_ID: session,
    ORCH_ASK_TOKEN: t.askToken(session),
  }
  const orch = (...args) => execFileSync(ORCH, ['review', ...args], { env, encoding: 'utf8', stdio: 'pipe' }).trim()
  const put = (verb, json) => {
    const at = path.join(t.root, `${verb}.json`)
    fs.writeFileSync(at, JSON.stringify(json))
    return orch(verb, '--file', at)
  }
  const wait = () => new Promise((resolve, reject) => {
    execFile(ORCH, ['wait'], { env, encoding: 'utf8' }, (e, out) => (e ? reject(e) : resolve(out)))
  })
  const say = (body) => t.api('POST', `/api/session/${session}/review/say`, body)

  const chapters = (to) => ({ chapters: [
    { title: 'why', text: 'to count' },
    { title: 'count', text: 'to two', check: 'is two enough?', places: [{ path: 'counted.txt', from: 1, to }] },
  ] })
  assert.match(put('chapters', chapters(2)), /1 file\(s\).*spare\.txt/, 'the answer names what no chapter has')
  assert.throws(() => put('chapters', { chapters: [{ title: 'x', text: 'x', places: [{ path: 'nope.txt' }] }] }), /holds no change/)
  const [file] = await t.api('GET', `/api/session/${session}/review/code?chapter=1`)
  assert.deepEqual(file.hunks[0].rows.map((r) => r.text), ['one', 'two'])

  put('ask', { id: 'tier', title: 'Inline or deep?', options: [{ label: 'Inline' }, { label: 'Deep' }] })
  let waiting = wait()
  await until('the agent to be waiting', async () => (await mine()).queue.waiting)
  await say({ do: 'chat', text: 'what is deep?', page: 1 })
  assert.match(await waiting, /review-chat · chapter 1: count\n {2}what is deep\?/)
  assert.equal((await mine()).review.open, 1, 'a message settled the question')
  put('say', { text: 'an agent per axis', chart: { source: 'counted', bars: [{ label: 'Inline', value: 1 }, { label: 'Deep', value: 5 }] } })
  waiting = wait()
  await say({ do: 'answer', id: 'tier', text: 'Deep' })
  assert.match(await waiting, /review · tier\n {2}Deep/)

  assert.equal((await mine()).review.ready, false, 'chapters alone are no finished review')
  put('findings', [{ n: 1, chapter: 1, title: 'three is missing' }])
  assert.equal((await mine()).review.ready, true, 'the review is done, and it is your turn')
  await say({ do: 'finish', verdict: 'COMMENT' })
  assert.match(await wait(), /review-finish\n {2}Verdict: comment\. Keep: 1\. Dropped: none\./)
  put('draft', { comments: [{ path: 'counted.txt', line: 2, body: 'and three?' }] })
  assert.throws(() => orch('payload'), /not approved/)

  const { board } = await t.api('GET', `/api/session/${session}/review`)
  assert.equal(board.chat[1].text, 'an agent per axis')
  assert.equal(board.chat[1].chart.bars.length, 2, 'an answer keeps its chart')
  await say({ do: 'post', rev: board.draft.rev })
  assert.match(await wait(), /review-post/)
  assert.deepEqual(JSON.parse(orch('payload')), {
    commit_id: head,
    event: 'COMMENT',
    body: '',
    comments: [{ path: 'counted.txt', line: 2, side: 'RIGHT', body: 'and three?' }],
  })
  orch('posted', '--url', 'https://example.com/r')
  assert.throws(() => orch('payload'), /posted already/)
  assert.equal((await mine()).review.ready, false, 'a posted review asks nothing any more')
  assert.equal((await mine()).review.posted, 'https://example.com/r')
  await until('a posted review to close its session', async () => !(await t.session(session)).alive)

  // Asked again, it is a new session on the PR's new head, and its first page is a point.
  const again = (await t.api('POST', '/api/pr/401/review')).session
  assert.notEqual(again, session, 'the closed review was handed back')
  await t.settled(again)
  const env2 = { ...env, ORCH_SESSION_ID: again, ORCH_ASK_TOKEN: t.askToken(again) }
  const second = (body) => {
    const at = path.join(t.root, 'again.json')
    fs.writeFileSync(at, JSON.stringify(body))
    return execFileSync(ORCH, ['review', 'chapters', '--file', at], { env: env2, encoding: 'utf8', stdio: 'pipe' })
  }
  const point = { title: 'three is still missing', text: 'You asked for it.', places: [{ path: 'counted.txt' }] }
  assert.throws(() => second({ again: true, chapters: [point] }), /no `check`/)
  second({ again: true, chapters: [{ ...point, check: 'is that fine?' }] })
  const { board: round2 } = await t.api('GET', `/api/session/${again}/review`)
  assert.equal(round2.again, true)
  await t.api('POST', `/api/session/${again}/review/done`)
  await until('Done to close the session', async () => !(await t.session(again)).alive)

  // A rule starts one too, with its Review tab and the review from the settings.
  git(t.repo, ['push', '-q', 'origin', 'HEAD:refs/pull/402/head'])
  const reviews = []
  const poll = async () => {
    t.setPrs([], 'e2e-viewer', { reviews })
    await t.api('POST', '/api/reviews/refresh')
    await until('the queue to be read', async () => {
      const { reviews: q } = await t.state()
      return q.state === 'ok' && q.actionable.length === reviews.length
    })
  }
  await poll()
  const id = randomUUID()
  await t.api('POST', '/api/automations', { revision: 0, rules: [{
    id, name: 'Prepare a walkthrough', on: true, if: [],
    when: [{ type: 'review.requested', base: null, off: false }],
    do: { agent: 'claude', skill: 'orchd:walkthrough', args: '{pr}', prompt: '', in: 'own-worktree' },
  }] })
  reviews.push({ number: 402, title: 'asked', asked: 'me' })
  await poll()
  const started = await until('the rule to start a walkthrough', async () =>
    (await t.state()).sessions.find((s) => s.pass?.pr === 402))
  assert.equal(started.review?.open, 0, 'with its Review tab')
  await until('the line to be typed', async () => t.agentLog().includes('turn: /orchd:walkthrough 402 /review 402'))
  // One that is open is still being read.
  assert.equal((await t.api('POST', `/api/automations/rule/${id}/run`, { number: 402 })).session, started.id)
}
