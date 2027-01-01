# Security, and what each guard does not cover

What guards the daemon and the agents, and the reasoning behind each line.

Bound to `127.0.0.1` only, with Origin/Host validation and a per-start token
required on the WebSocket and every mutating route. Hook endpoints are exempt from
the token, because a hook Claude Code spawns cannot easily carry a per-start one.
They are confined to their own prefix and a schema that can only ever update state.
GitHub **reads** resolve `ORCHD_GITHUB_TOKEN`, then a `0600` `github_token_file`,
then `gh auth token`, and read scopes are all they need. **The daemon writes
nothing to GitHub but the labels of an automation rule you switched on**, and those
through `gh`, with your login. A review reply or a 👍 is the agent's, through its own `gh`
in a pane you are watching, and a fix run pushes with the agent's own git. So the
token here can be read-only, and `gh` signed in is what the *agent* needs.

**The trust boundary is your user account, not the process.** Loopback keeps the
network out and the Origin check keeps other web pages out. But `GET /` returns
the page with the token substituted into it and is deliberately not gated, so any
process running as you can read the token and then hold everything — including the
pty attach, which means typing into a live agent's terminal. Do not run this on a
machine you share with people you do not trust.

That is a trade rather than an oversight: on a single-user machine a hostile local
process can already ptrace the daemon, and gating the page would break the token
discovery the tooling depends on. It is written down because the alternative is a
sentence that earns trust it has not got.

Agents get narrower credentials than the SPA does, and that part *is* enforced: a
session asks with `ORCH_ASK_TOKEN`, good for its own session's routes. It is not the
app token — which matters because a review run reads other people's review
comments.

An agent may propose an automation (`orch automations`), and that is the one write
here that outlives the session: a rule starts agents later with nobody watching. So
every add, change, run and delete is a question in the app first, showing the rule
itself, and a yes covers exactly the rule it showed. A comment that talks an agent
into wanting a rule still has to get past you.

There is a `PreToolUse` guard on the agent's git (`orch guard push`) with three
rules: no lease-less force push (`--force` or a `+<ref>`), no push that writes the
base branch or removes branches (`--delete`, `:<ref>`, `--mirror`, `--all`,
`--prune`), and no git that changes main or another managed worktree. Git that only
reads (`status`, `log`, `rev-parse` and a few more) is let through. The third replaces the isolation
`claude --worktree` used to pin, and it is deliberately narrower — git only, never
your writes, because main's branch and its recorded occupant are what the daemon
needs protected and a shared scratch dir is not its business.

The third rule is a question rather than a wall: its refusal names `orch outside
<path>`, which puts "may this session run git there?" to you through the same ask
box every other question uses. A yes is remembered **for that folder and what is
under it**, for the rest of that session, so the next checkout is a question of its
own. Nothing persists it, so a restart asks again. Read all three as a
**mistake-catcher, not a control**: it sees `Bash` tool calls only, so `gh`, an MCP
git server, or a script the agent writes and then runs all go around it. It is there
because a fix-pr run force-pushes with nobody watching, and that is the mistake
worth catching — not because an agent could be prevented from pushing.

## A paired phone

A paired phone can read every open project's conversations and write to its agents, and
an agent runs what it is told. So a phone is as good as your login here: unpair one that
is lost, in Settings → Phone. It cannot answer a permission prompt.

**The keys are in the browser's storage, and that belongs to an origin and not to a path.**
The app is at `kbarendrecht.github.io`, so any other page published under that name could
read them. Everything there is from this one GitHub account. The app runs no script of
another origin, and the text of an agent is drawn without HTML.

**A notification goes through the browser's maker**, Google, Apple or Mozilla. It is
sealed for that phone, so they see that one came and when, and not what it says. It has
the session's name, its project and its state, because a lock screen shows it. The
question itself is never in it. `push.json` holds the phone's address and goes with the
pairing.

The conversations a phone keeps to read offline are not encrypted. The lock of the phone
is what protects them, and "Remove chats from this phone" takes them away.
