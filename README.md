<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/logo-dark.svg">
  <img alt="orchestrator" src="docs/logo-light.svg" width="400">
</picture>

**From prompt to merged PR, with all your coding agents in one window.**

[![release](https://img.shields.io/github/v/release/kbarendrecht/orchestrator?label=release&color=blue)](https://github.com/kbarendrecht/orchestrator/releases/latest)
[![check](https://img.shields.io/github/actions/workflow/status/kbarendrecht/orchestrator/check.yml?branch=main&label=check)](https://github.com/kbarendrecht/orchestrator/actions/workflows/check.yml)
[![licence](https://img.shields.io/badge/licence-AGPL--3.0--only-blue)](LICENSE)
![platforms](https://img.shields.io/badge/platforms-macOS%20%C2%B7%20Linux-lightgrey)

[Install](#install) · [Start](#start) · [Docs](#more)

</div>

https://github.com/user-attachments/assets/0a4eeb44-020a-4195-905d-e2617eafb7d3

## What you get

<table>
<tr>
<td width="50%"><img alt="The list of agents, one of them waiting for an answer" src="docs/images/team.png"></td>
<td>

### See who needs you

Every [Claude Code](https://www.anthropic.com/claude-code),
[Codex](https://developers.openai.com/codex/cli/) or
[Antigravity](https://antigravity.google/) agent is one row: working, or waiting
for you. Each has its own copy of your repo (a git worktree), so they never touch each
other's files.

</td>
</tr>
<tr>
<td>

### Let rules start the work

An agent fixes your PR when its checks turn red, prepares the reviews that wait on you,
or starts at a time you pick.

</td>
<td width="50%"><img alt="The list of rules, each with a switch" src="docs/images/rules.png"></td>
</tr>
<tr>
<td width="50%"><img alt="A chapter of a review: a diagram and a question" src="docs/images/review.png"></td>
<td>

### Review in chapters

An agent walks you through a pull request, one diagram or piece of code and one question
at a time. You keep or drop each finding, then post. It is a preview, so switch it on in
the settings.

</td>
</tr>
</table>

**And in the same window:**

- **Check the work.** Read the diff, edit files and search the code.
- **Get the PR merged.** One button has an agent fix the red checks, another has it
  work through the review comments. Nothing is posted without your go.

## Install

```
brew install --cask kbarendrecht/tap/orchestrator   # macOS, Apple Silicon
mise use -g github:kbarendrecht/orchestrator        # macOS or Linux
```

You need Claude Code, Codex or Antigravity's `agy`, plus git and `gh`. The apt
repository, the downloads and the details are in [docs/install.md](docs/install.md).

## Start

1. Open Orchestrator and choose your repo folder.
2. Press <kbd>⌘N</kbd> (<kbd>Ctrl+N</kbd> on Linux) and tell the agent what to do.
3. Do that again for the next task. <kbd>⌘Space</kbd> (<kbd>Ctrl+Space</kbd>)
   jumps to the agent that needs you.

## More

[Install](docs/install.md) · [Configuration](docs/configuration.md) ·
[Security](docs/security.md) · [Troubleshooting](docs/troubleshooting.md) ·
[How it works](docs/architecture.md) · [Developing](CONTRIBUTING.md)

## Licence

[AGPL-3.0-only](LICENSE), © 2026 Kars Barendrecht. The vendored web assets are
listed in [THIRD-PARTY.md](THIRD-PARTY.md).
