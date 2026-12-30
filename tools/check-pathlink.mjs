#!/usr/bin/env node
// What `web/js/pathlink.js` must and must not offer as a file.
//
//   node tools/check-pathlink.mjs
//
// **The test `term.js` could not have.** The matcher runs inside a terminal, over
// an agent's prose, and every one of its cases is a string — so it lives in a
// module with no imports and is driven here, in node, rather than through a
// browser, a daemon and a pty.
//
// The refusals carry the weight. A matcher that is merely generous underlines
// half of every sentence Claude Code writes, and an affordance that is wrong four
// times out of five is one people learn to ignore.

import { branchy, continues, folders, hoverText, level, linksIn, matching, pathsIn, settle } from '../web/js/pathlink.js'

let failed = false
const check = (ok, what) => {
  console.log(`  ${ok ? 'ok  ' : 'FAIL'}  ${what}`)
  if (!ok) failed = true
}

/** The one path in `text`, as `path:line:col`, or what went wrong. */
const one = (text) => {
  const found = pathsIn(text)
  if (found.length !== 1) return `${found.length} matches`
  const f = found[0]
  return `${f.path}:${f.line}:${f.col}`
}

/** The same, with the range's end in it. */
const span = (text) => {
  const [f] = pathsIn(text)
  return f ? `${f.path}:${f.line}-${f.last}` : null
}

/** That the offsets cover exactly the path and its suffix, which is what decides
 *  where the underline is drawn. */
const underlined = (text) => {
  const [f] = pathsIn(text)
  return f ? text.slice(f.start, f.end) : null
}

// --- what an agent actually writes ------------------------------------------

check(one('web/js/find.js:123') === 'web/js/find.js:123:0', 'a path with a line')
check(one('src/Foo.php:12:34') === 'src/Foo.php:12:34', 'a path with a line and a column')
check(one('see web/js/find.js for it') === 'web/js/find.js:0:0', 'a path with neither')
check(one('/home/me/repo/src/main.rs:8') === '/home/me/repo/src/main.rs:8:0', 'an absolute path')
check(one('Cargo.toml') === 'Cargo.toml:0:0', 'a bare filename, because it carries an extension')

/* The range, which is what an agent writes when it quotes a block of a file. */
check(span('see overlay.service.ts:124-129 there') === 'overlay.service.ts:124-129',
  'a line range, both ends')
check(span('web/js/find.js:12') === 'web/js/find.js:12-0', 'and a plain line has no end')
check(underlined('see overlay.service.ts:124-129 there') === 'overlay.service.ts:124-129',
  'the underline covers the range, not just the path')

// --- and how prose wraps it -------------------------------------------------

check(underlined('read `web/app.css` first') === 'web/app.css', 'backticks are not part of the path')
check(underlined('in (web/app.css:9) there') === 'web/app.css:9', 'nor are parentheses')
check(underlined('web/app.css, then term.js') === 'web/app.css', 'nor is a trailing comma')
check(underlined('it is in web/app.css.') === 'web/app.css', 'nor a full stop that ends the sentence')
check(underlined('"web/js/core.js":') === 'web/js/core.js', 'nor quotes with a colon after them')

// --- the refusals -----------------------------------------------------------

check(pathsIn('https://example.com/a/b').length === 0, 'a URL is not this app\'s to open')
check(pathsIn('at 12:34 yesterday').length === 0, 'a time is not a path')
check(pathsIn('and so on ... done').length === 0, 'an ellipsis is not a path')
check(pathsIn('the word file is not one').length === 0, 'a word with no slash and no extension')
check(pathsIn('version v1.2 shipped').length === 0, 'a version number is not a filename')
check(pathsIn('/ and . and ..').length === 0, 'separators alone name nothing')

/* The three a review found, each of which had reached the page. `e.g` and `i.e`
   are the shape of an abbreviation and of nothing anybody names a file. A `~/`
   path is found, and the daemon expands it, because joining it onto the pty's
   directory makes `<cwd>/~/.bashrc`, a file that is not there. */
check(pathsIn('see e.g. the rail').length === 0, 'e.g. is an abbreviation, not a file')
check(pathsIn('i.e. that one').length === 0, 'and so is i.e.')
check(one('open ~/notes/plan.html now') === '~/notes/plan.html:0:0', 'a home path is found, for the daemon to expand')
check(pathsIn('open ~kars/plan.html now').length === 0, 'but not another user\'s home')
check(one('edit main.c here') === 'main.c:0:0', 'but a one-letter extension on a real stem stays')
check(one('see a/b/c.h line') === 'a/b/c.h:0:0', 'and a slash answers for itself')

// --- and what the workspace says ----------------------------------------------

/* **A slash is a question, and the file list is the answer.** A branch name and a
   slash command have one too, and each used to underline and then answer "no
   such file". Nothing in the text tells them from `bin/orchd`, so the list does. */
const LIST = ['bin/orchd', 'web/js/find.js', 'tools/find.js', 'src/Makefile', '.plan/notes.md']
check(matching(LIST, 'chore/bump-deps').length === 0, 'a branch name is not in the workspace')
check(matching(LIST, 'implement').length === 0, 'nor is a slash command')
check(matching(LIST, 'bin/orchd').join() === 'bin/orchd', 'a file with no extension is, when it is there')
check(matching(LIST, 'Makefile').join() === 'src/Makefile', 'a name matches on the tail')
check(matching(LIST, 'find.js').join() === 'tools/find.js,web/js/find.js', 'two matches, shortest first')
check(matching(LIST, 'd.js').length === 0, 'the tail is a whole segment, not a suffix')

// The hover says what a click opens, from the root, or that there is a pick.
check(hoverText(matching(LIST, 'Makefile'), []) === 'src/Makefile', 'one match hovers as its path from the root')
check(hoverText(matching(LIST, 'find.js'), []).startsWith('2 matches'), 'two say there is a pick')
check(hoverText(matching(LIST, 'find.js'), []).includes('\nweb/js/find.js'), 'and name both')
check(hoverText([], ['web/js']) === 'web/js/', 'a folder hovers with its slash')
check(hoverText(Array.from({ length: 12 }, (_, i) => `f${i}`), []).endsWith('and 4 more'), 'a long pick is cut short')
check(hoverText([], []) === null, 'nothing found says nothing')

// --- several in one line ----------------------------------------------------

const many = pathsIn('moved web/js/a.js to web/js/b.js:4')
check(
  many.length === 2 && many[0].path === 'web/js/a.js' && many[1].line === 4,
  `two paths in one line, got ${JSON.stringify(many.map((m) => m.path))}`,
)

// --- and a path with a space in it, which only the disk can settle -------------

/** What is left of `text` once `there` is what exists, as the underlined text. */
const settled = (text, ...there) => settle(linksIn(text, { spaced: true, slash: true }), (h) => there.includes(h.path))
  .map((h) => text.slice(h.start, h.end)).join(' | ')
const voice = '/Users/me/Library/Application Support/orchd/voice/a.md'
const escaped = voice.replace(' ', '\\ ')
check(settled(voice, voice) === voice, 'a path with a space in a folder is one link')
check(settled(`see '${voice}'.`, voice) === voice, 'in quotes too, without the quotes')
check(settled(`see ${escaped} now`, voice) === escaped, 'and escaped, looked up without the backslash')
check(settled(`in ${voice}:12, there`, voice) === `${voice}:12`, 'with its line')
check(settled("'/tmp/my notes.md'", '/tmp/my notes.md') === '/tmp/my notes.md', 'a quoted name may have one')
check(settled('/tmp/my\\ notes.md', '/tmp/my notes.md') === '/tmp/my\\ notes.md', 'and an escaped one')
check(settled('/x/A B/c D/e', '/x/A B/c D/e', '/x/A B/c') === '/x/A B/c D/e', 'two spaces, and the longest that is there wins')
check(settled('compare /tmp/a web/js/b.js', '/tmp/a', 'web/js/b.js') === '/tmp/a | web/js/b.js',
  'two paths beside each other stay two')
check(!linksIn('in /tmp/a. web/js/b.js', { spaced: true }).some((h) => h.spaced), 'a full stop ends a path')
check(!linksIn('/tmp/a:3 web/js/b.js', { spaced: true }).some((h) => h.spaced), 'and so does a line number')
check(!linksIn('/tmp/a and some more words', { spaced: true }).some((h) => h.spaced), 'words after a path are not asked about')
check(settled('/research web/js/b.js', '/research web/js/b.js') === '/research | web/js/b.js', 'a slash command is not a folder')

// --- and the URLs, which the daemon opens rather than the file pane -----------

/* **The path scanner cannot do this job, and that is the whole reason `urlsIn`
   exists.** A run stops at the first character a path cannot hold, so `?`, `=`
   and `#` end it — and a URL truncated at its query string is a different page,
   not a shorter one. These cases are the ones that would each have shipped a
   link pointing somewhere nobody asked for. */

/** The one link in `text`, as `kind:what`, or what went wrong. */
const link = (text) => {
  const found = linksIn(text)
  if (found.length !== 1) return `${found.length} links`
  const f = found[0]
  return `${f.kind}:${f.kind === 'url' ? f.url : f.kind === 'ref' ? f.ref : f.path}`
}

/** What a click would underline, which is what decides where the link ends. */
const drawn = (text) => {
  const [f] = linksIn(text)
  return f ? text.slice(f.start, f.end) : null
}

check(link('see https://claude.ai/artifact/YMEg3A for it') === 'url:https://claude.ai/artifact/YMEg3A',
  'a URL in a sentence is one link')
check(link('http://127.0.0.1:7788/api/state') === 'url:http://127.0.0.1:7788/api/state',
  'a port is not a line number')
check(link('open https://github.com/a/b/pull/3?diff=split now')
  === 'url:https://github.com/a/b/pull/3?diff=split', 'the query string is part of it')
check(drawn('see https://example.com/a.') === 'https://example.com/a',
  'a full stop ending the sentence is not part of the URL')
check(drawn('(https://example.com/a).') === 'https://example.com/a',
  'nor is the bracket the prose opened')
check(drawn('https://en.wikipedia.org/wiki/Bar_(unit)') === 'https://en.wikipedia.org/wiki/Bar_(unit)',
  'but a bracket the URL opened is')

/* The overlap, which is the defect this merge exists for: the run scanner finds
   `a.js` inside the query string, and it passes every path test there is. */
const mixed = linksIn('https://x/y?file=a.js and web/js/find.js:12')
check(
  mixed.length === 2 && mixed[0].kind === 'url' && mixed[1].kind === 'path',
  `a URL beats a path inside it, got ${JSON.stringify(mixed.map((m) => m.kind))}`,
)

check(linksIn('ftp://nope.example.com/a').length === 0,
  'a scheme `/api/open` refuses is never offered')
check(linksIn('https:// and nothing').length === 0, 'a scheme with no host is not a link')

/* A bare host, which agents and logs print without a scheme. The TLD list is the
   guard: `.md` and `.rs` are TLDs too, and a file name must stay a file name. */
check(link('this link: doi-janky.infosiftr.net') === 'url:https://doi-janky.infosiftr.net',
  'a bare host opens as https')
check(link('see github.com/a/b/pull/3.') === 'url:https://github.com/a/b/pull/3',
  'with its path, and without the full stop')
check(link('README.md') === 'path:README.md', 'a file whose extension is a TLD stays a file')
check(link('mail someone@example.org') !== 'url:https://example.org', 'an email address is not a host')
check(link('site.com.bak') !== 'url:https://site.com', 'nor the start of a longer name')
check(link('https://example.com/a') === 'url:https://example.com/a', 'a URL with a scheme is still one link')

/* Refs. The daemon makes the URL, so these only say where a ref is; the refusals
   are the half that keeps colours, anchors and entities from underlining. */
const refs = (text, story = 'sc-') => linksIn(text, { story }).filter((h) => h.kind === 'ref').map((h) => h.ref).join(' ')
check(refs('fixes #36356, see sc-54841.') === '#36356 sc-54841', 'a forge ref and a story ref, without the punctuation')
check(refs('SC-9') === 'SC-9', 'a story prefix matches in any case')
check(refs('#fff #1a2b') === '', 'a colour or a hash is not a ref')
check(refs('a#12 &#38; x/#3') === '', 'nor an anchor, an entity or a path fragment')
check(refs('misc-12 sc- sc-12x') === '', 'nor a prefix glued to a word, a bare prefix, or one running into letters')
check(refs('sc-54841', null) === '', 'a story ref is plain text until a story link is set')
check(refs('https://github.com/a/b/pull/3#issue-9') === '', 'a # inside a URL is the URL\'s')
check(link('#36356') === 'ref:#36356', 'and a ref is one link')

/* Shas. Candidates only, git decides; the refusals keep numbers, words, colours
   and UUID pieces from being asked about at all. */
// A command the agent wants you to run, in the backticks Claude Code tells it to use.
const cmds = (text) => linksIn(text).filter((h) => h.kind === 'cmd').map((h) => h.cmd).join(' | ')
check(cmds('run `! gcloud auth login` and come back') === 'gcloud auth login', 'a `! command` in backticks is a command')
check(cmds('`!npm test`') === 'npm test', 'with no space after the bang too')
check(cmds('! for bash mode') === '', 'a bare bang is the footer hint, not a command')
check(cmds('Done! `ls` is fine') === '', 'and backticks with no bang are code, not a command')
check(cmds('`! ` alone') === '', 'an empty command is nothing')
// What an agent pane shows once Claude Code has drawn the markdown away.
check(cmds('  ! bash /tmp/x/scratchpad/claude-to-devtools.sh') === 'bash /tmp/x/scratchpad/claude-to-devtools.sh',
  'a code block of one `! command` is a line that starts with the bang')
check(cmds('\u23fa ! git status') === 'git status', 'after the reply bullet too')
{
  const line = '1. Log in again: ! aws sso login --profile scienta-development.'
  const hits = linksIn(line).filter((h) => h.kind === 'cmd')
  check(hits.length === 1 && hits[0].cmd === 'aws sso login --profile scienta-development'
    && line.slice(hits[0].start, hits[0].end) === '! aws sso login --profile scienta-development',
  `after a colon mid-line, without the full stop, got ${JSON.stringify(hits)}`)
}
check(cmds('2. ! npm ci') === 'npm ci', 'after a numbered list marker')
check(cmds('- ! make test') === 'make test', 'after a bullet')
check(cmds('! cd ..') === 'cd ..', 'a command that ends in dots keeps them')
check(cmds('Note: nothing to run!') === '', 'a colon with no bang after it is prose')

/* Mid-sentence, only the colour of inline code says where a command ends. The
   backticks below stand for that colour, and are gone from the text, as recorded
   from Claude Code. */
const coloured = (md) => {
  const ink = []
  let text = ''
  let code = false
  for (const ch of md) {
    if (ch === '`') { code = !code; continue }
    text += ch
    ink.push(code ? 0xb1b9f9 : null)
  }
  return linksIn(text, { ink }).filter((h) => h.kind !== 'git')
    .map((h) => `${h.kind}:${text.slice(h.start, h.end)}`).join(' | ')
}
check(coloured('To watch it, type `! open target/video/orchd.mp4`.') === 'cmd:! open target/video/orchd.mp4',
  'a coloured command mid-sentence wins from the path inside it')
check(coloured('Run `! docker start opensearch` when you need search.') === 'cmd:! docker start opensearch',
  'and stops where the colour does, before the prose')
check(coloured('this session: `! mise run sso`. It runs in the worktree.') === 'cmd:! mise run sso',
  'after a colon too')
check(coloured('Use `! mise run sso`, `! npm ci`.') === 'cmd:! mise run sso | cmd:! npm ci', 'two on one line are two')
check(!coloured('The `!important` rule and `!event.ctrlKey`').includes('cmd:'), 'a negation in code is not a command')
check(coloured('then `if ! grep x` fails') === '', 'nor a bang inside the code')
check(coloured('then type ! open it') === '', 'nor one mid-sentence with no colour')
check(coloured('`! for bash mode`') === '', 'nor the footer hint when it is coloured')
check(coloured('`!` git status') === 'cmd:! git status', 'a bang coloured alone leaves the line rule')

/* A slash command is a candidate only where the caller asks (an agent's pane), and
   the daemon then says which ones the session can run. */
const slashes = (text, slash = true) => linksIn(text, { slash }).filter((h) => h.kind === 'slash').map((h) => h.name).join(' | ')
check(slashes('run /research first') === 'research', 'a skill name is a candidate')
check(slashes('then `/orchd:review 42`') === 'orchd:review', 'a namespaced one too, inside backticks')
check(slashes('see /tmp/x/notes.md') === '', 'a path with a second segment stays a path')
check(slashes('https://x.dev/research') === '', 'and the end of a URL is the URL')
check(slashes('a/research or src/research') === '', 'glued to a word it is a path piece')
check(slashes('run /research first', false) === '', 'nothing outside an agent pane')
check(linksIn('see /tmp/x/notes.md', { slash: true }).some((h) => h.kind === 'path'), 'and the path is still a path there')
check(cmds('Done! nothing to run') === '', 'a bang inside a sentence is not a command')
{
  const line = '  ! bash /tmp/x/run.sh'
  const hits = linksIn(line)
  check(hits.length === 1 && hits[0].kind === 'cmd' && line.slice(hits[0].start, hits[0].end) === '! bash /tmp/x/run.sh',
    `the underline covers the bang and the command and not the indent, got ${JSON.stringify(hits)}`)
}
{
  const hits = linksIn('try `! cat web/js/find.js` now')
  check(hits.length === 1 && hits[0].kind === 'cmd', 'the path inside a command is its argument, not a second link')
}

const shas = (text) => linksIn(text).filter((h) => h.kind === 'git').map((h) => h.name).join(' ')
check(shas('see dd7f04da118, and c624391.') === 'dd7f04da118 c624391', 'a short sha and a longer one')
check(shas('1234567 deadbeef #c624391 x-c624391 a/c624391') === '', 'not a number, a word, a colour or glued on')
check(shas('6f1c2b9e-1d2a-4c3b-9e8f-0a1b2c3d4e5f') === '', 'nor a UUID\'s pieces')
check(shas('https://github.com/a/b/commit/c624391') === '', 'a sha inside a URL is the URL\'s')
check(branchy({ path: 'origin/story-54595-ai-page-context', line: 0 }), 'a remote branch may be asked about')
check(!branchy({ path: 'src/a.js', line: 12 }) && !branchy({ path: '/implement', line: 0 }),
  'a path with a line, or a slash command, is not')

// --- and how Claude Code breaks a long one over two rows ----------------------

/* Recorded from Claude Code at 60 columns: the URL fills the row to its last cell
   and the next row carries on after the message's two-space indent. */
const top = '● see https://github.com/kbarendrecht/orchestrator/blob/main'
check(top.length === 60, 'the fixture row is 60 columns wide')
check(continues(top, '  /crates/orchd-base/src/guard.rs#L120-L140 and') === 2,
  'a URL at the edge carries on at the indent')
check(continues('  crates/orchd'.padStart(60), '  -base/src/guard.rs:12') === 2,
  'and so does a path')
check(continues('  https://github.com/kbarendrecht/orchestrator/blob/main/cr ', '  ates/x') === 2,
  'the echo of your prompt stops one cell short, and carries on too')
check(continues('● a line that stops short'.padEnd(60), '  and goes on') === -1,
  'a row with room left at the end is its own line')
check(continues('│ inside a dialog border'.padEnd(59) + '│', '│ next row') === -1,
  'a box border is not a link carrying on')
check(continues(top, '') === -1, 'nor is a blank row')

// A command breaks at a space, so its first row stops short of the edge (#68).
const wrapped = '! cd /x/platform && kubectl --context scienta-test-euc1-eks -n kube-system rollout restart'
const rest = 'deploy/aws-load-balancer-controller deploy/karpenter'
check(continues(wrapped.padEnd(wrapped.length + 10), rest) === 0,
  'a word that would not have fitted carries the command on')
check(continues(wrapped.padEnd(wrapped.length + 40), rest) === -1,
  'one that would have fitted starts a line of its own')
check(linksIn(`${wrapped} ${rest}`).find((l) => l.kind === 'cmd')?.cmd === `${wrapped.slice(2)} ${rest}`,
  'the rejoined command is the whole command')

// --- and a folder, which opens a menu of what is in it ------------------------

const repo = [
  'resources/script/angular/apps/editor/pages/home.component.ts',
  'resources/script/angular/apps/editor/pages/list/list.component.ts',
  'resources/script/angular/apps/editor/pages/list/list.component.html',
  'resources/script/angular/apps/viewer/pages/index.ts',
  'resources/script/angular/apps/editor/pages-old/x.ts',
  'README.md',
]
const at = (path) => folders(repo, path).map((f) => `${f.folder}:${f.files.length}`)
const editor = 'resources/script/angular/apps/editor/pages'
check(JSON.stringify(at(`${editor}/`)) === JSON.stringify([`${editor}:3`]),
  `a folder with its trailing slash finds every file under it, got ${at(`${editor}/`)}`)
check(JSON.stringify(at(editor)) === JSON.stringify([`${editor}:3`]), 'and so does one without')
check(JSON.stringify(at('editor/pages/')) === JSON.stringify([`${editor}:3`]),
  'a partial folder matches on the tail, as a file does')
check(at('pages/').length === 2, 'and a name two folders share answers with both')
check(!at('pages/').some((f) => f.includes('pages-old')), 'a folder that only starts the same is not it')
check(at('README.md').length === 0, 'a file is not a folder')
check(at('/').length === 0, 'nor is a lone slash')

const oneLevel = level(folders(repo, editor)[0]?.files ?? [])
check(JSON.stringify(oneLevel) === JSON.stringify({
  dirs: [['list', ['list.component.html', 'list.component.ts']]],
  files: ['home.component.ts'],
}), `one level is its subfolders and its own files, got ${JSON.stringify(oneLevel)}`)

console.log(failed ? '\ncheck-pathlink: FAILED' : '\ncheck-pathlink: ok')
process.exit(failed ? 1 : 0)
