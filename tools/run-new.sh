#!/bin/sh
# Close the running app and start this checkout's release build in its place.
#
#   tools/run-new.sh <pid of the running orchestrator-desktop>
#
# Usually run from a session inside that app, so closing the app closes the
# session that ran this. Claude Code then kills every process still under its
# shell, found by parent and not by process group, so `setsid` alone does not
# save the half that starts the build. The `fork and exit` below does: its parent
# is gone before anything is closed, whatever the caller runs after this script.
set -eu

app=${1:?usage: tools/run-new.sh <pid of the running orchestrator-desktop>}
cd "$(dirname "$0")/.."
new=$PWD/target/release/orchestrator-desktop
log=/tmp/orchd-new.log

[ -x "$new" ] || { echo "no build at $new" >&2; exit 1; }
case $(ps -p "$app" -o args= || true) in
  # The second is an app that restarted itself.
  *orchestrator-desktop | *'orchestrator-desktop --wait-for-pid '*) ;;
  *) echo "pid $app is not a running orchestrator-desktop" >&2; exit 1 ;;
esac
# A daemon that still holds its checkout's lock makes the new app refuse that
# project, so they are waited on too.
all=$app$(ps -eo pid=,ppid=,args= |
  awk -v app="$app" '$2 == app && /orchd --main/ { printf ",%s", $1 }')

# perl, because macOS has no setsid and no timeout.
#
# The variables are the session's own. An app that starts with its
# ORCHD_CONFIG_DIR takes that checkout's directory for the host's, and opens only
# that project.
perl -MPOSIX -e 'fork and exit; POSIX::setsid(); exec @ARGV' sh -c '
  app=$1 all=$2 new=$3
  echo "$(date) closing $app, waiting on $all"
  kill -TERM "$app"
  for i in $(seq 1 20); do ps -p "$all" >/dev/null || break; perl -e "sleep 1"; done
  if ps -p "$all" -o pid=,args=; then
    echo "$(date) still running after 20s, not starting"; exit 1
  fi
  echo "$(date) starting $new"
  exec env -u ORCHD_CONFIG_DIR -u ORCHD_ADOPTED_LOGIN_PATH -u ORCH_URL \
    -u ORCH_SESSION_ID -u ORCH_ASK_TOKEN "$new"
' run-new "$app" "$all" "$new" </dev/null >"$log" 2>&1
echo "closing $app and starting $new; $log says how it went"
