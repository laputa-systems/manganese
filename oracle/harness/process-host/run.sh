#!/bin/sh
set -eu
export TMPDIR="$PWD/.work/tmp"
mkdir -p "$TMPDIR"
export CARGO_TARGET_DIR="$TMPDIR/target" RUSTC_WRAPPER=kache
export BLINK_ENGINE="${BLINK_ENGINE:-$TMPDIR/exe-lto}" BLINK_LINK_OUTPUT="$TMPDIR/blink-link"
export BLINK_ICU_DATA="$BLINK_ENGINE/icudtl.dat" BLINK_V8_SNAPSHOT="$BLINK_ENGINE/snapshot_blob.bin"
target=x86_64-unknown-linux-musl
mode=$1
case $mode in
    assembly)
        cargo test --locked --offline --target "$target" -p asm-headless-fetch --test process_host -- --nocapture
        cargo test --locked --offline --target "$target" -p services --test channel maps_a_sealed_region_across_exec_and_reads_an_unaligned_subrange
        cargo test --locked --offline --target "$target" -p sandbox --test renderer --no-run \
            --message-format=json-render-diagnostics > "$TMPDIR/renderer-test.jsonl"
        control=$(jaq -er 'select(.target.name == "renderer" and .executable != null) | .executable' "$TMPDIR/renderer-test.jsonl")
        set -- -v "$control:/control:ro"
        ;;
    abi-check)
        set -- -v /usr/bin/strace:/tracer:ro -v /usr/lib:/trace-lib:ro
        ;;
    *) echo "expected assembly or abi-check" >&2; exit 2 ;;
esac
cargo rustc --locked --offline --target "$target" -p asm-headless-fetch \
    --example document_service --features blink-renderer -- -Cpanic=abort -Clinker-flavor=gcc \
    -Clinker="$PWD/oracle/harness/blink-embed/private-link.sh" -Clink-arg=-Wl,--strip-debug
exec docker run --rm --network none --security-opt seccomp=unconfined --user "$(id -u):$(id -g)" \
    -v "$PWD:/lane:ro" -v "$TMPDIR:/scratch" -e HOME=/scratch -e TMPDIR=/scratch "$@" \
    --entrypoint python3 sha256:6ac9e067d7038d17acc4b5f876e0793ad39a334bb9c1d5666ed2f6b7c17c2c02 \
    -B /lane/oracle/harness/process-host/witness.py "$mode" "/scratch/target/$target/debug/examples/document_service"
