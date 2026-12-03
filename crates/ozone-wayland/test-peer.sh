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
cleanup() {
    if [ -n "$pid" ]; then
        kill "$pid" 2>/dev/null || :
        wait "$pid" 2>/dev/null || :
    fi
    rm -r "$runtime" "$output"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM
PATH="$HOME/.cargo/bin:$PATH"
export PATH
RUSTC_WRAPPER=kache cargo build --locked --target x86_64-unknown-linux-musl -p ozone-wayland --example peer
printf '\001\002\003\377\004\005\006\377' > "$output/first"
printf '\007\010\011\377\000\000\000\377' > "$output/second"
XDG_RUNTIME_DIR=$runtime timeout 20 "$remote_host" "$output" "$tinyland" --remote --width 2 --height 1 --socket wayland-test -- "$root/target/x86_64-unknown-linux-musl/debug/examples/peer" &
pid=$!
for frame in first second; do
    count=0
    while [ "$count" -lt 100 ]; do
        if cmp -s "$output/$frame" "$output/frame.rgba"; then
            : > "$runtime/$frame-observed"
            break
        fi
        sleep 0.1
        count=$((count + 1))
    done
    if [ ! -f "$runtime/$frame-observed" ]; then od -An -tu1 "$output/frame.rgba"; exit 1; fi
done
wait "$pid"
pid=
