#!/bin/sh
# Reuse the prepared donor, but start with empty browser targets and a private Kache.
set -eu
case "$#:${1-}" in
    0:) ;;
    1:--help|1:-h)
        echo 'Usage: sh oracle/harness/engine-closure/refresh.sh'
        echo 'Run under agent-admit and cpu-slot from a fresh clean Manganese checkout.'
        echo 'Set LADYBIRD_ROOT, VANADIUM, CRABC_STATIC, SHADOWDRIVER_SOURCE, XSH_SOURCE and NODE_BUILD.'
        echo 'Ctrl-C stops the offline build (130). Retry in a fresh checkout.'
        exit 0 ;;
    *) echo 'expected no arguments, see --help' >&2; exit 2 ;;
esac
. oracle/harness/wpt/linux/jobs.sh
test "$(git rev-parse --show-toplevel)" = "$PWD" || { echo 'expected checkout root' >&2; exit 1; }
changes=$(git status --porcelain --untracked-files=all)
test -z "$changes" || { echo 'expected clean Manganese checkout' >&2; exit 1; }
export TMPDIR="$PWD/.work/tmp" PROBE="${VANADIUM:?set VANADIUM}/tools/libweb-probe"
export KACHE_CACHE_DIR="$TMPDIR/kache"
mkdir -p "$TMPDIR"
mkdir "$TMPDIR/engine-static" "$TMPDIR/target" "$KACHE_CACHE_DIR"
sockets=$(mktemp -d "$HOME/.s/mng.XXXXXXXX")
export KACHE_NAMESPACE="${sockets##*/}" KACHE_SOCKET_PATH="$sockets/kache.sock"
run_job bwrap --die-with-parent --unshare-user --unshare-net --dev-bind / / -- sh -eu <<'EOF'
    stop_cache() {
        if test -S "$KACHE_SOCKET_PATH"; then kache daemon stop; fi
    }
    trap stop_cache EXIT
    git rev-parse HEAD
    git -C "$LADYBIRD_ROOT" rev-parse HEAD
    git -C "$VANADIUM" rev-parse HEAD
    rustc -vV
    kache --version
    sha256sum "$(command -v kache)" "$CRABC_STATIC"
    printf "cache %s namespace %s\n" "$KACHE_CACHE_DIR" "$KACHE_NAMESPACE"
    for pass in cold incremental; do
        echo "begin $pass"
        /usr/bin/time -p sh oracle/harness/engine-page/replay.sh --static-crabc-browser
        echo "completed $pass"
    done
EOF
