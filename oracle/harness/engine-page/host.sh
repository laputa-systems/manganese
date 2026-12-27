#!/bin/sh
set -eu
. oracle/harness/wpt/linux/jobs.sh

case "$#:${1:-}" in
    0:) ;;
    1:-h|1:--help)
        echo 'Run from Manganese after probe.sh --build-local-page. Requires Threadripper.'
        echo 'Build the debug browser with the local worker path fixed at compile time.'
        echo 'Ctrl-C stops the build group and exits by SIGINT (130).'
        echo 'Further interrupts are ignored during cleanup. Rebuild before using interrupted output.'
        exit 0 ;;
    *) echo 'Unexpected argument. Try --help.' >&2; exit 2 ;;
esac
host=$(hostname)
test "$host" = threadripper || { echo 'Requires Threadripper' >&2; exit 1; }
: "${CPU_SLOT_COUNT:?run under cpu-slot}"
test "${TMPDIR:?set checkout TMPDIR}" = "$PWD/.work/tmp" || { echo 'Use checkout scratch' >&2; exit 1; }
export ENGINE_PAGE="$TMPDIR/engine-page/charged/debug/engine-page"
out="$TMPDIR/engine-page/browser"
mkdir -p "$out" "$TMPDIR/target"
exec 9<"$out"
flock -n 9 || { echo 'Browser build directory is busy' >&2; exit 1; }
wpt_stage=$(mktemp -d "$TMPDIR/host.XXXXXXXX")
llvm-readelf -W -d "$ENGINE_PAGE" >"$wpt_stage/needed"
rg -Fq '[libweb-probe-local-page.so]' "$wpt_stage/needed" || {
    echo 'Run probe.sh --build-local-page first' >&2; exit 1;
}
child=crates/manganese/src/child.rs
patch -s --batch --forward -F0 -o "$wpt_stage/child.rs" "$child" <oracle/harness/engine-page/launch.patch
run_job bwrap --die-with-parent --unshare-user --dev-bind / / \
    --ro-bind "$wpt_stage/child.rs" "$PWD/$child" --bind "$out" "$TMPDIR/target" \
    --chdir "$PWD" -- sh scripts/native native >&2
binary="$out/x86_64-unknown-linux-musl/debug/manganese"
rg -aFq "$ENGINE_PAGE" "$binary" || { echo 'Missing local worker path in browser' >&2; exit 1; }
printf '%s\n' "$binary"
