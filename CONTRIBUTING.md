# Developing

```
mise install
mise run deps                            # tools/node_modules; every task that
                                         # needs it depends on this already
git config core.hooksPath .githooks      # once per clone
git config blame.ignoreRevsFile .git-blame-ignore-revs   # once per clone
cargo test --workspace                   # the four crates
mise run check-web                       # type-check and lint the SPA + its graph
cargo run -p orchestrator-desktop        # the app: it hosts the page and spawns
                                         # one orchd per checkout
mise run shot                            # screenshot the running app (drives Chrome)
mise run fixture                         # a throwaway PR to drive the review flow
```

`cargo run -p orchd-serve --bin orchd -- --main /path/to/your/repo` runs one daemon
headless and prints a tokened URL. `mise run shot` drives Chrome while the app runs
in **WebKitGTK**, so it is good for layout and not the last word.

| Where | What is in it |
| --- | --- |
| [`docs/architecture.md`](docs/architecture.md) | how the running system fits together, and the module map |
| [`CLAUDE.md`](CLAUDE.md) | the traps, one line each |
| [`docs/traps/`](docs/traps/gates.md) | what each trap cost |
| [`docs/assumptions.md`](docs/assumptions.md) | what the daemon assumes, and what breaks when each is false |
| [`docs/spec.md`](docs/spec.md) | the requirements the `(§N)` comments point at |
| [`TODO.md`](TODO.md) | what is open |

Releases are CalVer (`year.month.n`), and `mise run release` cuts one: it bumps
the version from the clock and pushes that to main, **waits for `check` to go green
on it**, then tags it. New commits can land on main meanwhile. The waiting is the point — `check` is the only thing
that runs the suite on macOS, and a tag pushed before it answers may publish
nothing.

## mise

**mise carries the toolchain and every task, and nothing in CI uses it.** `[tools]`
has `rust`, `node`, `claude-code` and `gh` — the agent binary is `claude`, under
the `claude-code` name so one `mise up` in the monorepo covers both, and `gh` is
there because `mise run release` and `mise run fixture` refuse without it and it
had been working off a *global* config. `mise run deps` installs
`tools/node_modules` and every task that needs it depends on that, with
`sources`/`outputs` so it is skipped when nothing changed — so a fresh clone runs
`mise run e2e` rather than failing on a missing module. The one dependency
`[tools]` cannot carry is **Chrome**: `tools/` pins `playwright-core` to the
version whose WebKit build is on disk, and playwright drives a browser it does not
install.

A task is inline when it can be and a stanza pointing at `tools/` when it cannot.
`release` and `check-web` are inline shell; the rest point at scripts, and have to
— `shot.mjs` resolves `playwright-core` out of `tools/node_modules`, `e2e/run.mjs`
imports `./harness.mjs` and reads `flows/`, and `fixture-pr.mjs` is 547 lines of
GitHub setup. Two things bite when writing an inline one. **Arguments are appended
to the last line**, not bound to `$1`, so a script that wants them ends in `main
"$@"` and mise's echo of the command then looks wrong while being right. And it is
POSIX `sh` on whatever machine cuts the release, so no `sed -i` (that flag takes an
argument on a Mac and not on Linux) and no other GNU-only flag — write to a temp
file and `mv`, which is what `release` does.
