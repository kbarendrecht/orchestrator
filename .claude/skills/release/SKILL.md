---
name: release
description: Use when the user types /release or asks to "cut a release", "ship a version": push main to origin and run `mise run release`, which bumps the CalVer version, pushes it, waits for CI, tags, and waits for the release to publish assets.
---

# Cut a release

`mise run release` does the work, and CLAUDE.md § Releases says what it waits
for and why. This skill is the steps around it.

## Steps

1. **Check the tree.** On `main`, nothing uncommitted:

   ```
   git status -sb
   ```

   Uncommitted changes: stop and ask. A release is the commit, so a dirty tree
   would ship something other than what was tested.

2. **Line up with origin.**

   ```
   git fetch origin
   git log --oneline HEAD..origin/main
   ```

   If origin has commits this branch lacks, rebase onto `origin/main` and run
   the gates again before going on. Never merge: history stays linear.

3. **Push main**, so what the bump lands on is already there:

   ```
   git push origin main
   ```

4. **Run the release** in the background. It bumps the version from the clock,
   pushes that commit to main, waits for CI on it, tags it, and waits for the
   release workflow and its assets:

   ```
   mise run release
   ```

   Use `run_in_background` and wait for the notification. Do not poll.
   Once `Release <version>` is on main, new commits there are fine: they go into
   the next release.

5. **When it ends**, read the output:
   - green: report the version and the release URL it printed.
   - `check` red on the commit: report the failing job (`gh run view --log-failed`),
     fix it, commit, push, and run `mise run release --retry`. Nothing was
     tagged, but the bump is already on main.
   - stopped after the bump was pushed: `mise run release --retry` too.
   - origin refused the bump: main moved in between. Start again from step 1.
   - the release workflow red, or green with no assets: fix the cause, commit,
     push, and run `mise run release --retry`. That re-cuts the same version
     rather than spending a new number.

## Report

One or two lines: the version, the release URL, and anything that failed on
the way.
