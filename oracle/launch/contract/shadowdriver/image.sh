#!/bin/sh
set -eu

here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
root=$(CDPATH='' cd -- "$here/../../../.." && pwd)
cd "$root"
test "$(hostname)" = threadripper || { echo 'Run on Threadripper' >&2; exit 1; }
export CARGO_BUILD_JOBS="${CPU_SLOT_COUNT:?run inside agent-admit and cpu-slot}"
export RUSTC_WRAPPER=kache
export CARGO_TARGET_DIR="$root/.work/tmp/shadowdriver-appliance"
export RUSTFLAGS="-C target-feature=+crt-static -C relocation-model=pie -C link-arg=-fuse-ld=mold -L native=/usr/local/lib/manganese/static-unwind"
export CARGO_PROFILE_DEV_DEBUG=0
export TMPDIR="$root/.work/tmp"

repo=$1
revision=$2
image=$3
stage=$(mktemp -d "$TMPDIR/appliance-client.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM

digest=b8b146963e9356b51dd0ef9a4614692f1d0005a3624b58816e9d2f2404d55520
runtime=${MANGANESE_XSH:-${SYNC_XSH_CACHE:-${XDG_CACHE_HOME:-$HOME/.cache}/usr-xsh}/$digest}
mkdir "$stage/image"
cp "$runtime" "$stage/image/xsh"
(cd "$stage/image" && printf '%s  xsh\n' "$digest" | sha256sum -c -)

sh oracle/harness/native-shadowdriver/linux/rust-source.sh "$repo" "$revision" "$stage/source" \
    4a560c4c20a212d56d54d741f0af23a7aeb15c2a9158eeb26232339163a3029c grab/Cargo.toml grab/src
mkdir "$stage/source/examples"
cp "$here/transport.rs" "$stage/source/examples/manganese.rs"
(
    cd "$stage/source"
    target=x86_64-unknown-linux-musl
    cargo fetch --locked --target "$target"
    cargo build --locked --offline --target "$target" -p shadowdriver --example manganese
    cargo build --locked --offline --target "$target" -p grab
    cp "$CARGO_TARGET_DIR/$target/debug/examples/manganese" "$stage/image/sdk"
    cp "$CARGO_TARGET_DIR/$target/debug/grab" "$stage/image/grab"
)

cd "$stage/image"
for tool in xsh sdk grab; do
    readelf -l -d "$tool" >"$stage/elf"
    if rg -q 'INTERP|NEEDED' "$stage/elf"; then
        echo "$tool needs dynamic libraries" >&2
        exit 1
    fi
done
sha256sum xsh sdk grab
docker build --progress=plain -t "$image" -f "$here/Dockerfile" .
