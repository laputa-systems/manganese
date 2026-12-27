#!/bin/sh
set -eu
: "${CPU_SLOT_COUNT:?use agent-admit and cpu-slot}"
test "$(hostname)" = threadripper
here=$(dirname "$(realpath "$0")")
cd "$here/../../.."
export TMPDIR="$PWD/.work/tmp"
export CARGO_TARGET_DIR="$TMPDIR/host-cdp"
export CARGO_BUILD_JOBS="$CPU_SLOT_COUNT" RUSTC_WRAPPER=kache
export RUSTFLAGS="-C target-feature=+crt-static -C relocation-model=pie -C link-arg=-fuse-ld=mold -L native=/usr/local/lib/manganese/static-unwind"
manifest=crates/devtools-endpoint/Cargo.toml
stage=$(mktemp -d "$TMPDIR/host-bridge.XXXXXXXX")
trap 'rm -f "$stage/Cargo.toml" "$stage/Cargo.lock" "$stage/inputs"; rmdir "$stage"' EXIT
jaq --from toml . "$manifest" crates/manganese/Cargo.toml >"$stage/inputs"
jaq -se --to toml --arg path "$here/main.rs" -f /dev/stdin "$stage/inputs" >"$stage/Cargo.toml" <<'MANIFEST'
    .[1]."dev-dependencies".serde_json as $json | select($json != null) |
    .[0] | select(."dev-dependencies" == null and .example == null) |
    ."dev-dependencies" = {serde_json:$json} | .example = [{name:"host-cdp",path:$path}]
MANIFEST
jaq -e --from toml --to toml '
    (.package[] | select(.name == "devtools-endpoint") | .dependencies) += ["serde_json"]
' Cargo.lock >"$stage/Cargo.lock"
run() {
    bwrap --die-with-parent --unshare-user --dev-bind / / \
        --ro-bind "$stage/Cargo.toml" "$PWD/$manifest" --ro-bind "$stage/Cargo.lock" "$PWD/Cargo.lock" \
        --chdir "$PWD" -- cargo "$@" --offline --locked --target x86_64-unknown-linux-musl -p devtools-endpoint --example host-cdp
}
run test
run build
printf '%s\n' "$CARGO_TARGET_DIR/x86_64-unknown-linux-musl/debug/examples/host-cdp"
