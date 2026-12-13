#!/bin/sh
set -eu
case ${1-} in
    renderer|static_renderer) probe=blink-embed/$1.py ;;
    cdp_inventory) probe=cdp-inventory/compare.py ;;
    *) echo "usage: $0 renderer|static_renderer|cdp_inventory [probe options]" >&2; exit 2 ;;
esac
shift
export TMPDIR="$PWD/.work/tmp"
export BLINK_ENGINE="${BLINK_ENGINE:-$TMPDIR/exe-lto}" CARGO_TARGET_DIR="$TMPDIR/target" RUSTC_WRAPPER=kache
export BLINK_LINK_OUTPUT="$TMPDIR/blink-link"
export BLINK_ICU_DATA="$BLINK_ENGINE/icudtl.dat" BLINK_V8_SNAPSHOT="$BLINK_ENGINE/snapshot_blob.bin"
if [ ! -s "${BLINK_ENGINE_ARCHIVE:-$BLINK_ENGINE/engine.a}" ]; then
    echo 'Prepare the private renderer archive per oracle/harness/blink-embed/README.md first' >&2
    exit 1
fi
cargo rustc --locked --offline --target x86_64-unknown-linux-musl -p asm-headless-fetch \
    --example document_service --features blink-renderer -- -Cpanic=abort -Clinker-flavor=gcc \
    -Clinker="$PWD/oracle/harness/blink-embed/private-link.sh" -Clink-arg=-Wl,--strip-debug
browser=/browser
hydrogen=${BLINK_HYDROGEN:-$TMPDIR/browser-roots/0103d7fded225b8c03883cb82fd15887939facafaba33d75d7831dcb2fa926e7/browser}
if [ ! -x "$hydrogen/chrome" ]; then
    echo "Missing verified Hydrogen executable at $hydrogen/chrome" >&2
    exit 1
fi
exec docker run --rm --network none --security-opt seccomp=unconfined --user "$(id -u):$(id -g)" \
    -v "$PWD:/lane:ro" -v "$TMPDIR:/scratch" -v "$hydrogen:$browser:ro" -e HOME=/scratch -e TMPDIR=/scratch \
    -e FONTCONFIG_PATH="$browser/fontconfig" -e FONTCONFIG_FILE="$browser/fontconfig/fonts.conf" \
    --entrypoint python3 sha256:6ac9e067d7038d17acc4b5f876e0793ad39a334bb9c1d5666ed2f6b7c17c2c02 \
    -B "/lane/oracle/harness/$probe" --hydrogen "$browser/chrome" \
    --launcher /scratch/target/x86_64-unknown-linux-musl/debug/examples/document_service --scratch /scratch "$@"
