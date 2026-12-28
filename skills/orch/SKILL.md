---
name: orch
description: How to reach the orchestrator you are running inside: start or end another session, list the sessions and where they run, start one of the workspace's declared processes, or propose an automation. Use when you want a second session to work in parallel, or need to know what else is running before touching a branch or a worktree.
---

# You are running inside orchd

The daemon that started you is `orchd`, and `orch` on your `PATH` is how you talk
to it. Nothing needs configuring: your environment already says where the daemon
is, who you are, and what you may do.

If `orch` is not on your `PATH`, you are not in a session the daemon started.
Then none of this applies, and you must not simulate it.

## What you can ask for

| | |
| --- | --- |
| `orch new` | Start another session, in a worktree of its own or a free one you name; in another project of the app after the user says yes |
| `orch kill` | End a session: your own spawns at once, any other after the user says yes, which can cover every later rename of it |
| `orch rename` | Name a session once you know what its work is: your own spawns at once, any other after the user says yes |
| `orch teardown` | Remove a worktree once it is done: one your spawns used at once, any other after the user says yes |
| `orch ls` | The sessions, their state, their branch and their path |
| `orch pr` | The pull requests linked to this session or one it spawned, and adding or taking one off |
| `orch done` | The PR pass you were asked for is finished, so the app offers its button again |
| `orch wait-for` | Block until another session has finished its turn, instead of asking `orch ls` again and again |
| `orch run`, `orch stop` | Start or stop one of the processes this workspace declares |
| `orch tell` | Message a session that changes files you changed or are about to, to settle the overlap |
| `orch automations` | The project's automations, what became of each run, and adding, changing, running or deleting one after the user says yes |

**`orch <command> --help` is the reference, and it is the only one.** Read it
before you use a command. What each flag means lives there, beside the code that
enforces it, so this file does not repeat it and cannot be out of date with it.

## Before you spawn

A workspace is a git index, so it holds one session, and yours is taken by you.
`orch new` cuts a worktree for the new session unless you name a free one, and
takes `--model` and `--effort` when the work wants a different one than yours.
`--project` starts it in another project the app has open, such as a fix to a
skill you found while working here. Read
`orch ls` before you touch a branch: the same branch in two rows means one
branch.
