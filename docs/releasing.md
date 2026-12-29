# Releasing

`mise run release` bumps the version and pushes that commit to main, **waits for
`check`, `health` and `bundle` to go green on it**, tags it, and then **waits for
the release workflow and asserts the release carries assets**. `mise run release -- 2027.1.1`
names a version instead of bumping; `--dry-run` stops before anything is
written.

**The bump takes the year and month from the clock**, and increments the last
number only while the month still matches. It used to increment the last number
and nothing else, on the rule that a new month is a decision rather than an
increment — so nobody ever made that decision, and v2026.10.15 and v2026.10.16
both published in November. A version that names the wrong month is a date that
lies, which is the one thing CalVer is for. The rollover is `<year>.<month>.1`,
what every hand-cut one used, and a clock *behind* the last version is refused
rather than guessed at.

**The bump is pushed before the waiting, so main stays open during a release.** It
used to go last, and any commit that landed while CI ran got that push refused at
the very end. Everything after the push names the bump's sha rather than `HEAD` or
main, so later commits land on top and go into the next release. The cost is that a
red check, or a run stopped halfway, leaves main on a version with no release.
`--retry` is the way on, and a plain `mise run release` refuses until then, because
it would skip the number. Naming a version still can.

**The waiting is the whole point, and it is why the task exists.** `check` is the
only thing that runs the test suite on **macOS**, and the release workflow runs it
again *after* the tag exists — so a tag pushed before `check` answers is a tag
that may publish nothing. That has happened three times, twice a test that passed
on Linux and failed on macos-14. Nothing in git stops you tagging a red commit, so
the guard has to be in front of the tag.

**It waits for `health` on the commit too.** An advisory stays out of `check`,
because it arrives without a commit, but a red `health` that nothing waited on
stayed red and shipped. A release is when those crates reach people, so a red
one stops it; the fix is usually `cargo update -p <crate>`.

**A tag is not a release, and the task waits for that too now.** It used to stop at
the push and print a `gh run watch` line, so a failed release was found only when
somebody went to look — v2026.9.20 sat dead for hours that way. Two things are
waited on, because a release fails in two shapes: the workflow going red, and a
*green* workflow that published **no assets**, which is what v2026.9.19 shipped.
mise and ubi resolve a version from its assets, so that second one exists and
cannot be installed.

**`mise run release --retry` re-cuts the same number rather than spending it.** It
takes the version already in `Cargo.toml` — the failed attempt committed the bump,
so the tree already carries it and the fix is sitting on top — waits for `check`,
drops the tag from both sides, tags the commit that was `HEAD` when it started,
with regenerated notes, and pushes. That commit has to be on main, but need not be
the newest there: a checkout left on the commit CI passed releases that one, and one that
pulled takes in whatever landed since and waits for CI on it.
That is what keeps the releases page free of holes, and it replaces the old
recovery this entry used to describe: a version number spent, a tag deleted by
hand, the next release starting over.

**The one refusal that makes overwriting safe:** `--retry` stops if the tag already
has published **assets**. A version people can install is one whose meaning must
not change, so a retry only ever repairs something nobody received. Deleting and
re-pushing a tag does leave a stale ref in any clone that fetched it, and `git
fetch --tags` reports a conflict rather than moving it — which costs nothing for a
tag whose release never published, and is the reason the refusal is not advisory.

**The notes are measured from the last *published release*, not the last tag.** A
tag with no release behind it names a version nobody received, so notes measured
from it skip everything that attempt carried, and the compare link points at a tag
that may since have been deleted. v2026.9.21 shipped exactly that link, to the
deleted v2026.9.20.

By hand it is: bump the version in `Cargo.toml` (`[workspace.package]`),
`desktop/tauri.conf.json` and `Cargo.lock` (five lines there, one per member),
commit as `Release <version>`, push main, wait for CI to go green on that commit,
then `git tag v<version> <sha> && git push origin v<version>`. The workflow refuses a tag that does not match the crate version,
because a released build that disagrees with its own tag nags about an update it
already is. Versions are CalVer: `<year>.<month>.<n>`.

**Two other repositories publish this one, and neither is pushed to from here.**
`kbarendrecht/homebrew-tap` holds the cask and `kbarendrecht/apt` holds the
signed APT index. Each carries a workflow that reads the **public** releases API,
updates itself, and then installs what it just published — the cask on a macOS
runner, the package in an `ubuntu:22.04` container against a real `apt-get
install`. That shape is the point: a job in `release.yml` would need a token that
can write to those repositories, in the workflow that also runs `npx` and the
bundler, and the signing key would have to live somewhere other than the only
thing that signs. Both run on a daily schedule, and `mise run release`
dispatches them at the end so the usual lag is a minute; a dispatch that fails is
never fatal, because by then the release has already published. A tag cut by hand
updates neither until the schedule catches it.

**The release body is the tag's own message now**, written by
`tools/release-notes.mjs` and read back by the workflow. A tag cut by hand is
lightweight and carries none, and the workflow falls back to a compare link —
which is what every release published before this. To write them by hand:
`node tools/release-notes.mjs v<previous>..HEAD > notes.md`, then
`git tag -a --cleanup=verbatim v<version> -F notes.md`.

**The crate manifests are not on that list, and that is the fix for a release
that could not be cut.** The version used to be a literal in each of them, and
the crate split then took it out of the root — where *both* readers of "the
version" look. `mise run release` died on "no version line in Cargo.toml", and
the workflow's tag-matches-version step had been comparing the empty string
against every tag since the split, silently, because nothing tags on an ordinary
push. `[workspace.package]` holds it now and every member says
`version.workspace = true`, so cargo refuses a disagreement rather than a script
promising to prevent one. **This is the fourth thing a crate move broke by
reading a path** — after the module ratchet, `check-module-routes.mjs` and
`typos.toml` — and the first that failed silently; the entry on the crate layout
says to look for the next one.
