#!/bin/sh
# Use the same lookup for standalone donor tests and the browser.
set -eu
stage=$1
out=$2
triple=x86_64-unknown-linux-musl
harness=oracle/harness/engine-page
export RUSTFLAGS="-C target-feature=+crt-static -C relocation-model=pie -C link-arg=-fuse-ld=mold -L native=/usr/local/lib/manganese/static-unwind"
export CARGO_TARGET_DIR="$out/host" RUSTC_WRAPPER=kache CARGO_BUILD_JOBS="${CPU_SLOT_COUNT:?}"
bwrap --die-with-parent --unshare-user --unshare-net --dev-bind / / \
    --ro-bind "$harness/suffix-index.rs" "$PWD/crates/url/src/main.rs" --chdir "$PWD" -- \
    cargo run --offline --locked --target "$triple" -p manganese-url --bin url --release >"$stage/suffix-index.rs"
cat crates/url/src/lib.rs "$harness/suffix.rs" "$stage/suffix-index.rs" >"$stage/url.rs"
in_overlay() {
    bwrap --die-with-parent --unshare-user --unshare-net --dev-bind / / \
        --ro-bind "$stage/url.rs" "$PWD/crates/url/src/lib.rs" --chdir "$PWD" -- \
        cargo "$@" --offline --locked --target "$triple" -p manganese-url --lib --release
}
in_overlay test
in_overlay rustc --crate-type staticlib
archive="$CARGO_TARGET_DIR/$triple/release/libmanganese_url.a"
test -s "$archive"
cat "$stage/page.rsp" >"$stage/standalone.rsp"
printf '%s\n' "$archive" >>"$stage/standalone.rsp"
