#!/bin/sh
set -eu
root=$(CDPATH='' cd -- "$(dirname -- "$0")/../.." && pwd)
tinyland=${1:?usage: test-drag.sh TINYLAND REMOTE_HOST XKB_ROOT [positive|negative] [same|cross|local]}
remote_host=${2:?usage: test-drag.sh TINYLAND REMOTE_HOST XKB_ROOT [positive|negative] [same|cross|local]}
TINYLAND_XKB_ROOT=${3:?usage: test-drag.sh TINYLAND REMOTE_HOST XKB_ROOT [positive|negative] [same|cross|local]}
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
witness=${4:-positive}
case ${5:-same} in
    same) example=drag_peer ;;
    cross) example=drag_cross_peer ;;
    local) example=drag_local_peer; witness=local ;;
    *) echo 'drag fixture must be same, cross or local' >&2; exit 2 ;;
esac
RUSTC_WRAPPER=kache cargo build --locked --target x86_64-unknown-linux-musl -p ozone-wayland --example "$example"
MANGANESE_DRAG_WITNESS=$witness XDG_RUNTIME_DIR=$runtime timeout 15 "$remote_host" "$output" "$tinyland" --remote --width 2 --height 1 --socket wayland-test -- "$CARGO_TARGET_DIR/x86_64-unknown-linux-musl/debug/examples/$example" &
pid=$!
wait "$pid"
pid=
