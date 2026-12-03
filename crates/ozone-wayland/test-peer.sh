#!/bin/sh
set -eu
root=$(CDPATH='' cd -- "$(dirname -- "$0")/../.." && pwd)
tinyland=${1:?usage: test-peer.sh TINYLAND REMOTE_HOST XKB_ROOT}
remote_host=${2:?usage: test-peer.sh TINYLAND REMOTE_HOST XKB_ROOT}
TINYLAND_XKB_ROOT=${3:?usage: test-peer.sh TINYLAND REMOTE_HOST XKB_ROOT}
export TINYLAND_XKB_ROOT
mkdir -p "$root/.work/tmp" "$HOME/.s"
runtime=$(mktemp -d "$HOME/.s/manganese-wayland-XXXXXX")
output=$(mktemp -d "$root/.work/tmp/wayland-peer-XXXXXX")
pid=
observer=
cleanup() {
    if [ -n "$pid" ]; then
        kill "$pid" 2>/dev/null || :
        wait "$pid" 2>/dev/null || :
    fi
    if [ -n "$observer" ]; then
        kill "$observer" 2>/dev/null || :
        wait "$observer" 2>/dev/null || :
    fi
    rm -r "$runtime" "$output"
}
interrupted() {
    trap - EXIT HUP INT TERM
    cleanup
    printf 'peer fixture interrupted\n' >&2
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
RUSTC_WRAPPER=kache cargo build --locked --target x86_64-unknown-linux-musl -p ozone-wayland --examples
binary_dir=$CARGO_TARGET_DIR/x86_64-unknown-linux-musl/debug/examples
timeout 20 "$binary_dir/observe" "$output" "$runtime" &
observer=$!
MANGANESE_PEER_INPUT=1 XDG_RUNTIME_DIR=$runtime timeout 20 "$remote_host" "$output" "$tinyland" --remote --width 2 --height 1 --socket wayland-test -- "$binary_dir/peer" &
pid=$!
wait "$pid"
pid=
wait "$observer"
observer=
