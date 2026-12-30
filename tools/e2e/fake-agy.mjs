#!/usr/bin/env node
// A stand-in for Antigravity's `agy`, for the end-to-end flows. `fake-claude.mjs` is
// its twin and says why a PATH lookup is all it takes.
//
// It honours what the daemon depends on, as measured in `docs/assumptions.md` under
// Antigravity, and refuses to start where the real one would go wrong in silence:
//
//   1. The argv: `--no-server`, one `--add-dir`, `--conversation <id>` to go on, and
//      the first prompt behind `--prompt-interactive=`.
//   2. The folder: its hooks, its skills and its AGENTS.md are read from there.
//   3. **A resume from another folder than the conversation's.** The real one works on
//      in the first folder and says nothing.
//   4. The hooks, with its own payloads and ids. `SessionStart` comes with the first
//      prompt of a new conversation and never on a resume.
//   5. A refusal counts only as JSON and exit 0. Any other answer runs the command.
//   6. A question is in the title, and a no fires no hook at all.

import { spawnSync } from 'node:child_process'
import crypto from 'node:crypto'
import fs from 'node:fs'
import path from 'node:path'
import process from 'node:process'

const fail = (why) => { throw new Error(`fake-agy: ${why}`) }

// --- the argv ----------------------------------------------------------------

const args = process.argv.slice(2)
let addDir, continues, prompt, noServer
while (args.length) {
  const a = args.shift()
  if (a === '--no-server') noServer = true
  else if (a === '--add-dir') addDir = args.shift()
  else if (a === '--conversation') continues = args.shift()
  else if (a === '--settings') JSON.parse(args.shift())
  else if (a.startsWith('--prompt-interactive=')) prompt = a.slice(a.indexOf('=') + 1)
  else fail(`unexpected argument ${a}`)
}
if (!noServer) fail('started without --no-server; a shared server would run the hooks with another session\'s environment')
if (!addDir) fail('started without --add-dir, so with no hooks')
if (process.env.AGY_CLI_DISABLE_AUTO_UPDATE !== 'true') fail('it would replace its own binary: AGY_CLI_DISABLE_AUTO_UPDATE is not `true`')
if (!fs.existsSync(path.join(addDir, '.agents/skills/orch/SKILL.md'))) fail('no orch skill in the folder')
if (!fs.existsSync(path.join(addDir, 'AGENTS.md'))) fail('no AGENTS.md in the folder')
const groups = Object.values(JSON.parse(fs.readFileSync(path.join(addDir, '.agents/hooks.json'), 'utf8')))

// --- the conversation ----------------------------------------------------------

const id = continues ?? crypto.randomUUID()
const brain = path.join(process.env.HOME, '.gemini/antigravity-cli/brain', id)
const transcript = path.join(brain, '.system_generated/logs/transcript_full.jsonl')
const home = path.join(brain, 'folder')
if (continues) {
  if (!fs.existsSync(transcript)) fail(`no conversation ${continues}`)
  const began = fs.readFileSync(home, 'utf8')
  if (began !== process.cwd()) fail(`resumed in ${process.cwd()}; the real one would go on working in ${began}`)
} else {
  fs.mkdirSync(path.dirname(transcript), { recursive: true })
  fs.writeFileSync(home, process.cwd())
}
const append = (step) => fs.appendFileSync(transcript, `${JSON.stringify(step)}\n`)

const root = process.env.ORCH_E2E_DIR
const daemonId = process.env.ORCH_SESSION_ID ?? 'unknown'
const note = (line) => fs.appendFileSync(path.join(root, 'agent.log'), `${daemonId.slice(0, 8)} agy ${line}\n`)

/** Run the hooks for `event`; the reason of the first refusal, if one counts. */
function fire(event, extra = {}) {
  const payload = JSON.stringify({
    hookEventName: event,
    conversationId: id,
    rootConversationId: id,
    transcriptPath: transcript,
    cwd: process.cwd(),
    ...extra,
  })
  for (const group of groups) {
    for (const entry of group[event] ?? []) {
      if (entry.matcher && entry.matcher !== '*' && entry.matcher !== extra.toolCall?.name) continue
      for (const h of entry.hooks ?? [entry]) {
        const r = spawnSync('sh', ['-c', h.command], { input: payload, encoding: 'utf8' })
        if (r.status !== 0 || !r.stdout.trim()) continue
        const said = JSON.parse(r.stdout)
        if (said.decision === 'deny') return said.reason
      }
    }
  }
  return null
}

const title = (text) => process.stdout.write(`\x1b]2;${text}\x07`)

// --- the turns -------------------------------------------------------------------

/** Set while a permission prompt is open: what to do with the next line typed. */
let answer = null
let fresh = !continues

async function turn(text) {
  note(`turn: ${text}`)
  if (fresh) fire('SessionStart', { lastUserInput: text })
  fresh = false
  fire('PreInvocation', { invocationNum: 0, lastUserInput: text })
  append({ type: 'USER_INPUT', status: 'DONE', content: text })
  // `run <command>` runs it, `ask <command>` asks you first, the rest runs `true`.
  const [, verb, line] = /^(run|ask) (.+)$/.exec(text) ?? [null, 'run', 'true']
  const toolCall = { name: 'run_command', args: { CommandLine: line } }
  const refused = fire('PreToolUse', { toolCall })
  if (refused) {
    note(`refused: ${refused}`)
  } else {
    if (verb === 'ask') {
      title('⚑ 1 needs you · Antigravity CLI')
      const yes = await new Promise((r) => { answer = r }) === 'yes'
      answer = null
      if (!yes) {
        append({ type: 'GENERIC', status: 'ERROR', error: 'permission check failed: user denied permission to run command' })
        title('Antigravity CLI')
        return
      }
      title('Antigravity CLI')
    }
    spawnSync('sh', ['-c', line], { stdio: 'ignore' })
    note(`ran: ${line}`)
    fire('PostToolUse', { toolCall, result: '', error: '' })
  }
  const hold = path.join(root, 'hold')
  for (let i = 0; i < 600 && fs.existsSync(hold); i++) await new Promise((r) => setTimeout(r, 50))
  append({ type: 'PLANNER_RESPONSE', status: 'DONE', content: 'ok' })
  fire('Stop', { terminationReason: 'NO_TOOL_CALL', fullyIdle: true, continuationActive: false, error: '' })
}

fs.mkdirSync(path.join(root, 'agy-argv'), { recursive: true })
fs.writeFileSync(path.join(root, 'agy-argv', daemonId), JSON.stringify({ continues, prompt, id }))

// A hook that arrives before the daemon wrote the record has no session to land on.
const records = path.join(root, 'cfg/sessions.json')
for (let i = 0; i < 200; i++) {
  if (fs.existsSync(records) && fs.readFileSync(records, 'utf8').includes(daemonId)) break
  await new Promise((r) => setTimeout(r, 25))
}

// Drawn at once, then still: what `spawn::watch_ready` waits for.
process.stdout.write('fake agy\r\n> ')
const turns = Number(fs.readFileSync(path.join(root, 'turns'), 'utf8').trim())
if (prompt) await turn(prompt)
else for (let i = 0; i < turns; i++) await turn(`e2e turn ${i + 1}`)

process.stdin.setEncoding('utf8')
let buf = ''
process.stdin.on('data', (chunk) => {
  buf += chunk
  let nl
  while ((nl = buf.search(/[\r\n]/)) >= 0) {
    const line = buf.slice(0, nl).trim()
    buf = buf.slice(nl + 1)
    if (!line) continue
    if (answer) answer(line)
    else void turn(line)
  }
})
setInterval(() => {}, 1 << 30)
