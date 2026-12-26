#!/bin/sh
set -eu

: "${CPU_SLOT_COUNT:?use agent-admit and cpu-slot on Threadripper}"
machine=$(hostname)
test "$machine" = threadripper
here=$(dirname "$0")
cd "$here/../../../.."
export TMPDIR="$PWD/.work/tmp"
browser="$TMPDIR/target/x86_64-unknown-linux-musl/debug/manganese"
case "$1" in
    native-contracts) set -- ;;
    native-compare) set -- --ladybird "${LADYBIRD_ROOT:?set LADYBIRD_ROOT to the pinned test-web checkout}" ;;
    *) exit 2 ;;
esac
exec timeout -k 5 300 unshare -Urnp --mount-proc --kill-child \
    python3 -B oracle/harness/wpt/local.py --browser "$browser" "$@"
