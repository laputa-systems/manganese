#!/bin/sh
set -eu
root=$(CDPATH='' cd -- "$(dirname -- "$0")/../.." && pwd)
tinyland=${1:?usage: test-drag.sh TINYLAND REMOTE_HOST XKB_ROOT}
remote_host=${2:?usage: test-drag.sh TINYLAND REMOTE_HOST XKB_ROOT}
TINYLAND_XKB_ROOT=${3:?usage: test-drag.sh TINYLAND REMOTE_HOST XKB_ROOT}
export TINYLAND_XKB_ROOT
mkdir -p "$root/.work/tmp" "$HOME/.s"
runtime=$(mktemp -d "$HOME/.s/manganese-drag-XXXXXX")
output=$(mktemp -d "$root/.work/tmp/drag-peer-XXXXXX")
pid=
cleanup() {
    if [ -n "$pid" ]; then
        kill "$pid" 2>/dev/null || :
        wait "$pid" 2>/dev/null || :
    fi
    rm -r "$runtime" "$output"
}
interrupted() {
    trap - EXIT HUP INT TERM
    cleanup
    printf 'drag fixture interrupted\n' >&2
    kill -s "$1" "$$"
}
trap cleanup EXIT
trap 'interrupted HUP' HUP
trap 'interrupted INT' INT
trap 'interrupted TERM' TERM
PATH="$HOME/.cargo/bin:$PATH"
CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$root/target}
case $CARGO_TARGET_DIR in /*) ;; *) CARGO_TARGET_DIR=$root/$CARGO_TARGET_DIR ;; esac
export PATH CARGO_TARGET_DIR
cd "$root"
example=drag_peer
if [ "${5:-same}" = cross ]; then example=drag_cross_peer; fi
if [ "${5:-same}" = local ]; then example=drag_local_peer; fi
RUSTC_WRAPPER=kache cargo build --locked --target x86_64-unknown-linux-musl -p ozone-wayland --example "$example"
MANGANESE_DRAG_WITNESS=${4:-positive} XDG_RUNTIME_DIR=$runtime timeout 15 "$remote_host" "$output" "$tinyland" --remote --width 2 --height 1 --socket wayland-test -- "$CARGO_TARGET_DIR/x86_64-unknown-linux-musl/debug/examples/$example" &
pid=$!
wait "$pid"
pid=
