#!/bin/sh
set -eu

here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
root=$(CDPATH='' cd -- "$here/../../../.." && pwd)
cd "$root"
. oracle/harness/wpt/linux/jobs.sh
host=$(hostname)
test "$host" = threadripper || { echo 'Run on Threadripper' >&2; exit 1; }
export CARGO_BUILD_JOBS="${CPU_SLOT_COUNT:?run inside agent-admit and cpu-slot}"
export RUSTC_WRAPPER=kache
export CARGO_TARGET_DIR="$root/.work/tmp/shadowdriver-appliance"
export RUSTFLAGS="-C target-feature=+crt-static -C relocation-model=pie -C link-arg=-fuse-ld=mold -L native=/usr/local/lib/manganese/static-unwind"
export CARGO_PROFILE_DEV_DEBUG=0
export TMPDIR="$root/.work/tmp"

repo=$1
revision=$2
image=$3
lock_output "$CARGO_TARGET_DIR"
wpt_stage=$(mktemp -d "$TMPDIR/appliance-client.XXXXXXXX")

digest=b8b146963e9356b51dd0ef9a4614692f1d0005a3624b58816e9d2f2404d55520
runtime=${MANGANESE_XSH:-${SYNC_XSH_CACHE:-${XDG_CACHE_HOME:-$HOME/.cache}/usr-xsh}/$digest}
mkdir "$wpt_stage/image"
cp "$runtime" "$wpt_stage/image/xsh"
(cd "$wpt_stage/image" && printf '%s  xsh\n' "$digest" | sha256sum -c -)

run_job sh oracle/harness/native-shadowdriver/linux/rust-source.sh "$repo" "$revision" "$wpt_stage/source" \
    4a560c4c20a212d56d54d741f0af23a7aeb15c2a9158eeb26232339163a3029c grab/Cargo.toml grab/src
mkdir "$wpt_stage/source/examples"
cp "$here/transport.rs" "$wpt_stage/source/examples/manganese.rs"
cd "$wpt_stage/source"
target=x86_64-unknown-linux-musl
run_job cargo fetch --locked --target "$target"
run_job cargo test --locked --offline --target "$target" -p shadowdriver --example manganese
run_job cargo build --locked --offline --target "$target" -p shadowdriver --example manganese
run_job cargo build --locked --offline --target "$target" -p grab
cp "$CARGO_TARGET_DIR/$target/debug/examples/manganese" "$wpt_stage/image/sdk"
cp "$CARGO_TARGET_DIR/$target/debug/grab" "$wpt_stage/image/grab"

cd "$wpt_stage/image"
for tool in xsh sdk grab; do
    readelf -l -d "$tool" >"$wpt_stage/elf"
    if rg -q 'INTERP|NEEDED' "$wpt_stage/elf"; then
        echo "$tool needs dynamic libraries" >&2
        exit 1
    fi
done
sha256sum xsh sdk grab
run_job docker build --progress=plain -t "$image" -f "$here/Dockerfile" .
