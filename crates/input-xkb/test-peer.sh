#!/bin/sh
set -eu
root=$(CDPATH='' cd -- "$(dirname -- "$0")/../.." && pwd)
tinyland=${1:?usage: test-peer.sh TINYLAND REMOTE_HOST XKB_ROOT}
remote_host=${2:?usage: test-peer.sh TINYLAND REMOTE_HOST XKB_ROOT}
TINYLAND_XKB_ROOT=${3:?usage: test-peer.sh TINYLAND REMOTE_HOST XKB_ROOT}
export TINYLAND_XKB_ROOT
mkdir -p "$root/.work/tmp" "$HOME/.s"
runtime=$(mktemp -d "$HOME/.s/manganese-xkb-XXXXXX")
output=$(mktemp -d "$root/.work/tmp/xkb-peer-XXXXXX")
child=
cleanup() {
    if [ -n "$child" ]; then
        kill "$child" 2>/dev/null || :
        wait "$child" 2>/dev/null || :
        child=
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
export PATH CARGO_TARGET_DIR
cd "$root"
RUSTC_WRAPPER=kache cargo build --locked --offline --target x86_64-unknown-linux-musl -p input-xkb --example xkb_peer &
child=$!
wait "$child"
child=
MANGANESE_PEER_INPUT=1 MANGANESE_PEER_REPEAT=1 XDG_RUNTIME_DIR=$runtime timeout 20 "$remote_host" "$output" "$tinyland" --remote --width 2 --height 1 --socket wayland-test -- "$CARGO_TARGET_DIR/x86_64-unknown-linux-musl/debug/examples/xkb_peer" &
child=$!
wait "$child"
child=
