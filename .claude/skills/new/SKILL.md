---
name: new
description: Use when the user types /new or asks to "run the new build", "restart on the local build": build the release app from this checkout, close the running Orchestrator, and start the local build in its place. Invoking it is the go-ahead for the restart.
---

# Run the new build

Build the app from this checkout, close the Orchestrator that is running, and
start the local build. The person typed `/new`, so the restart is approved: do
not ask again.

## Steps

1. **Build.** From the checkout root:

   ```
   cargo build --release --workspace
   ```

   `--workspace`, not `-p orchestrator-desktop`: the app starts each project's
   daemon from `target/release/orchd`, and building the app alone leaves that
   one stale. If the build fails, stop and show the error. Never close the app
   for a build that did not finish.

2. **Find the running app** by exact pid. List the processes and read the pid
   off the line whose command is the app binary itself:

   ```
   ps -eo pid,args | grep -E "orchestrator-desktop|orchd --main" | grep -v grep
   ```

   The app may be the local build (`./target/release/orchestrator-desktop`) or
   an installed one (a path under `~/.local/share/mise/installs/`). Either one
   gets closed.
   Never stop it with `pgrep -f` or `pkill`: a pattern also matches this shell's
   own command line, and that has taken the app down before.

3. **Close it and start the local build**, with the script and not by hand:

   ```
   tools/run-new.sh <app>
   ```

   It closes the app, waits up to about 20 seconds for it and its daemons to
   exit, and starts the build. If something is still alive after that it does
   not start, and names it in `/tmp/orchd-new.log`. Do not `kill -9`.

   This session is most likely running inside the app, so it ends here and the
   new app resumes it.

4. **Check it came up**, if this session is still alive (outside the app it
   is; inside, the new app resumes it). After about ten seconds, run the `ps`
   line from step 2 again, and read `/tmp/orchd-new.log`. Report the new app pid
   and which projects have an `orchd --main` child. A project missing from that
   list is either closed in the app (look for `asked=true` in
   `~/.config/orchd/orchd.log`) or failed to start (that checkout's own `orchd.log` under `~/.config/orchd/checkouts/`).

## Report

Two or three lines: the commit the build is on (`git log --oneline -1`), the
new pid, and the projects that came back. Say so if the build ran on a dirty
tree, because then the build is not the commit.
