#!/bin/sh
# Regenerate the four generated .d.ts files in web/, the one thing that writes them.
#
# A plain `cargo test` exports too, but `.cargo/config.toml` sends that to
# `target/ts`, because any run but this loop writes partial files: ts-rs exports a
# type's dependencies too, and rewrites their file with only the subset it
# reached. So `web/` is named here and nowhere else.
#
# Top of the graph down, and the order is load-bearing: each file is written last
# by the crate that owns it. `docs/traps/gates.md` has the measurements.
set -e
cd "$(dirname "$0")/.."
for crate in orchd-serve orchd orchd-repo orchd-base; do
  TS_RS_EXPORT_DIR="$PWD/web" cargo test -p "$crate" --lib export_bindings >/dev/null 2>&1 || {
    echo "types: the type export failed to build ($crate)" >&2; exit 1; }
done
