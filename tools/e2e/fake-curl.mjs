#!/usr/bin/env node
// A stand-in for `curl`, for the flows that need GitHub to answer.
//
// The daemon reaches GitHub only through `forge::github::graphql()`, which shells
// out to `curl` — so, exactly like the agent, GitHub can be substituted by putting
// something earlier on PATH and changing nothing in the daemon. What comes back
// here is the real transport: the real argv, the real header-on-stdin dance, the
// real JSON parser, the real `parse_pr`. Only the network is fake.
//
// The one trap this file exists to avoid: `curl` is not only GitHub's. The
// `SessionStart` hook the daemon writes is a shell command that curls
// 127.0.0.1, so a shim that answered everything would silently unhook every
// session — the flows would still run, and the daemon would simply never learn a
// session had started. Anything that is not an api.github.com URL is handed to the
// real curl instead.
//
// The canned PRs come from `$ORCH_E2E_DIR/prs.json`, read per call rather than
// baked in, so a flow can change what the next poll sees without restarting the
// daemon. Absent means "no open PRs of yours", which is the state a flow starts in.

import { spawnSync } from 'node:child_process'
import fs from 'node:fs'
import path from 'node:path'
import process from 'node:process'

const argv = process.argv.slice(2)
const url = argv.find((a) => /^https?:\/\//.test(a))

if (url?.startsWith('https://api.app.shortcut.com/api/v3')) {
  answer(shortcut(new URL(url).pathname.replace('/api/v3', '')))
} else if (!url?.startsWith('https://api.github.com')) {
  passThrough()
} else if (url.endsWith('/graphql')) {
  answer(graphql(bodyOf(argv)))
} else {
  // The update nudge's release check (`latest_release`) is the other GitHub
  // caller, and it is documented to treat anything short of a clean answer as
  // "no opinion". An empty object is that, and it keeps the check off the network.
  answer({})
}

/** Hand the call to the real curl: the hook posting to 127.0.0.1 is a real
 *  request the daemon's state depends on receiving. */
function passThrough() {
  const real = findRealCurl()
  if (!real) {
    process.stderr.write('fake-curl: no real curl on PATH\n')
    process.exit(127)
  }
  const r = spawnSync(real, argv, { stdio: 'inherit' })
  process.exit(r.status ?? 1)
}

/** The first `curl` on PATH that is not this shim.
 *
 *  Matched on content rather than only on the shim directory: `ORCH_E2E_DIR` is
 *  read from the environment, and a child that lost it would otherwise find the
 *  shim again and fork-bomb the sandbox. */
function findRealCurl() {
  const shimDir = process.env.ORCH_E2E_DIR && path.join(process.env.ORCH_E2E_DIR, 'bin')
  for (const dir of (process.env.PATH ?? '').split(':')) {
    if (!dir || dir === shimDir) continue
    const p = path.join(dir, 'curl')
    if (!fs.existsSync(p)) continue
    try {
      // A shell wrapper is small; a real curl is a binary and this read is enough
      // to tell them apart without executing anything.
      if (fs.readFileSync(p).includes('fake-curl.mjs')) continue
    } catch { /* unreadable is not ours */ }
    return p
  }
  return undefined
}

function answer(json) {
  // Drained first: the daemon writes the Authorization header into `-H @-` and
  // only then waits, so exiting without reading would race an EPIPE into what
  // looks like a GitHub outage.
  try { fs.readFileSync(0) } catch { /* no stdin is fine */ }
  process.stdout.write(JSON.stringify(json))
}

/** The GraphQL document the daemon sent, out of `--data-binary`. */
function bodyOf(args) {
  const i = args.indexOf('--data-binary')
  if (i < 0) return ''
  try { return JSON.parse(args[i + 1]).query ?? '' } catch { return '' }
}

/** What Shortcut answers, from `$ORCH_E2E_DIR/stories.json`. A flow with no such file
 *  gets the failure a network gives. The daemon filters the search itself only by time,
 *  so the owner and the state are filtered here, as Shortcut does. */
function shortcut(route) {
  const file = path.join(process.env.ORCH_E2E_DIR ?? '', 'stories.json')
  if (!fs.existsSync(file)) {
    process.stderr.write('fake-curl: Shortcut is out\n')
    process.exit(22)
  }
  const { stories = [], epics = [], states = [] } = JSON.parse(fs.readFileSync(file, 'utf8'))
  if (route === '/member') return { id: 'me', workspace2: { url_slug: 'acme' } }
  if (route === '/epics') return epics
  if (route === '/workflows') return [{ name: 'Work', states }]
  const epic = Number(route.match(/^\/epics\/(\d+)\/stories$/)?.[1])
  if (epic) return stories.filter((s) => s.epic_id === epic)
  if (route === '/stories/search') {
    const want = JSON.parse(argv[argv.indexOf('--data-binary') + 1])
    return stories.filter((s) => (!want.owner_id || s.owner_ids?.includes(want.owner_id))
      && (!want.workflow_state_id || s.workflow_state_id === want.workflow_state_id))
  }
  return []
}

function graphql(query) {
  const file = process.env.ORCH_E2E_DIR && path.join(process.env.ORCH_E2E_DIR, 'prs.json')
  const canned = file && fs.existsSync(file)
    ? JSON.parse(fs.readFileSync(file, 'utf8'))
    : {}
  const viewer = canned.viewer ?? 'e2e-viewer'

  /* Three documents reach this shim and each needs its own answer. The poll asks
     `search(query:)`; an ended PR's outcome selects `state`, just below; and the
     poll's own paging (`summary_threads_query`) selects neither, which is why it
     falls through to the bare envelope. */
  /* What became of a PR that left the open list. The daemon asks this once per
     disappearance, so a flow cans the answer under `ended` — `{ "41": "MERGED" }`
     — and anything not named there comes back as still open, which is the daemon's
     "say nothing" case. Keyed on the `state` selection, which nothing else asks
     for. */
  if (query.includes('pullRequest(number:') && query.includes('state')) {
    const pr = Number(query.match(/pullRequest\(number: (\d+)\)/)?.[1] ?? 0)
    const state = (canned.ended ?? {})[String(pr)] ?? 'OPEN'
    return {
      data: {
        repository: {
          pullRequest: {
            number: pr,
            title: `fixture pr ${pr}`,
            url: `https://github.com/acme/monorepo/pull/${pr}`,
            headRefName: (canned.heads ?? {})[String(pr)] ?? `worktree-pr-${pr}`,
            state,
          },
        },
      },
    }
  }
  if (!query.includes('search(query:')) return { data: { viewer: { login: viewer } } }

  /* The built-in review queue: two aliased searches in one document, `asked` for
     the numbers GitHub has your review requested on and `all` for every open PR
     somebody else wrote. Canned under `reviews`, apart from the PR poll's `prs`,
     because the two answer different questions about different PRs. A row names
     who asked with `asked: 'me' | 'team'` and is not requested without it. */
  if (query.includes('all: search(')) {
    const slug = query.match(/repo:(\S+)/)?.[1] ?? 'acme/monorepo'
    const rows = canned.reviews ?? []
    const row = (r) => ({
      number: r.number,
      title: r.title ?? `review ${r.number}`,
      url: `https://github.com/${slug}/pull/${r.number}`,
      isDraft: false,
      createdAt: r.created_at ?? '2026-01-01T00:00:00Z',
      mergeable: 'MERGEABLE',
      author: { login: r.author ?? 'colleague' },
      reviewRequests: {
        nodes: r.asked === 'me' ? [{ requestedReviewer: { login: viewer } }]
          : r.asked === 'team' ? [{ requestedReviewer: {} }] : [],
      },
      latestReviews: { nodes: [] },
      commits: { nodes: [{ commit: { statusCheckRollup: { state: 'SUCCESS' } } }] },
    })
    // Both searches answer with the same fragment, as GitHub does.
    return {
      data: {
        viewer: { login: viewer },
        asked: { nodes: rows.filter((r) => r.asked).map(row) },
        all: { issueCount: rows.length, nodes: rows.map(row) },
      },
    }
  }

  const slug = query.match(/repo:(\S+)/)?.[1] ?? 'acme/monorepo'
  return {
    data: {
      viewer: { login: viewer },
      search: { nodes: (canned.prs ?? []).map((p) => node(p, slug, viewer)) },
    },
  }
}

/** One `PullRequest` node, exactly as `parse_pr` reads one.
 *
 *  Spelled out field by field rather than passed through from `prs.json`, because
 *  a name that does not match — `headRefName`, the rollup hanging off the head
 *  *commit* — comes back as a PR the daemon silently drops, not as an error. */
function node(p, slug, viewer) {
  return {
    number: p.number,
    title: p.title ?? `fixture pr ${p.number}`,
    url: `https://github.com/${slug}/pull/${p.number}`,
    headRefName: p.head_ref,
    baseRefName: p.base_ref ?? 'main',
    isDraft: p.is_draft ?? false,
    labels: { nodes: (p.labels ?? []).map((name) => ({ name })) },
    body: p.body ?? '',
    mergeable: p.mergeable ?? 'MERGEABLE',
    mergeStateStatus: p.merge_state ?? 'CLEAN',
    // The authorship guard asks whether you can *push* to the head repo, so this
    // carries the permission GitHub would report. Absent means your own repo, with
    // write — the happy path; a flow sets `head_permission: 'READ'` to make the
    // guard refuse, or `head_repo: null` to make it fail closed on an unknown.
    headRepository: p.head_repo === null ? null : {
      nameWithOwner: p.head_repo ?? `${viewer}/monorepo`,
      viewerPermission: p.head_permission ?? 'WRITE',
    },
    commits: {
      nodes: [{
        commit: {
          oid: p.head_sha ?? 'e2e0000',
          committedDate: p.committed_at ?? '2026-01-01T00:00:00Z',
          statusCheckRollup: { state: p.checks ?? 'FAILURE' },
        },
      }],
    },
    // One page, never capped: a capped page sends the poll off to page the rest,
    // which is a second query shape this shim would have to answer.
    reviewThreads: { pageInfo: { hasNextPage: false, endCursor: null }, nodes: [] },
    latestOpinionatedReviews: {
      nodes: p.changes_requested ? [{ state: 'CHANGES_REQUESTED', author: { login: 'reviewer' } }] : [],
    },
  }
}
