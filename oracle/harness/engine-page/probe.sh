#!/bin/sh
# Run from the Manganese root against the comparison build, without changing it.
set -eu
. oracle/harness/wpt/linux/jobs.sh
profile=debug
if [ "$#" = 2 ] && [ "$1" = --build-local-page ] && [ "$2" = --release ]; then
    profile=release
    set -- "$1"
fi
case "$#:${1:-}" in
    1:-h|1:--help)
        echo 'Run with LADYBIRD_ROOT set to the comparison checkout and optionally'
        echo 'LIBWEB_PROBE_DIR set to the built facade directory. Linux x86-64 musl only.'
        echo '--build-charged builds a separate fixture for a 384 MiB no-swap leaf.'
        echo '--build-pixels enables frame requests on that fixture. Requires the pixels facade.'
        echo '--build-requests enables host-supplied XHR replies. Requires the requests facade.'
        echo 'For these variants set LIBWEB_VARIANT to an optional replay.sh output directory.'
        echo '--build-local-page combines both and requires LIBWEB_VARIANT and the local-page facade.'
        echo 'Append --release to --build-local-page for the release file inventory.'
        echo 'Ctrl-C terminates the active build or test group. Synchronous checks can delay cleanup.'
        echo 'Discard interrupted output. Remaining group members are killed after five seconds.'
        exit 0 ;;
    0:) variant=live ;;
    1:--build-charged|1:--build-pixels|1:--build-requests|1:--build-local-page)
        : "${LIBWEB_PROBE_DIR:?the charged fixture needs the live facade}"
        variant=${1#--build-} ;;
    *) echo 'Unexpected argument. Try --help.' >&2; exit 2 ;;
esac
bird=${LADYBIRD_ROOT:?set LADYBIRD_ROOT to the absolute path of the built comparison pin}
case $bird in /*) ;; *) echo 'LADYBIRD_ROOT must be absolute' >&2; exit 2 ;; esac
pin=$(cat oracle/harness/wpt/ladybird.rev)
head=$(git -C "$bird" rev-parse HEAD)
build=$(cat "$bird/Build/release/COMMIT")
if [ "$pin" != "$head" ] || [ "$pin" != "$build" ]; then
    echo "expected Ladybird source and build at $pin" >&2
    exit 1
fi
wpt_stage=$(mktemp -d "${TMPDIR:?set checkout TMPDIR}/engine-page.XXXXXXXX")
out=$wpt_stage
probe=oracle/harness/engine-page
cargo_root="$bird/Build/release/cargo/libweb_bindings_rust"
deps="$cargo_root/x86_64-unknown-linux-musl/release/deps"
set -- "$deps"/liblibweb_rust-*.rlib "$deps"/liblibweb_bindings_rust-*.rlib
if [ "$#" != 2 ] || [ ! -f "$1" ] || [ ! -f "$2" ]; then
    echo 'expected exactly one LibWeb and one bindings rlib' >&2
    exit 1
fi
web=$1
bindings=$2
check_bindings() {
    rustup run 1.98.0 rustc --edition 2024 --crate-type lib --emit metadata -C panic=abort \
        --out-dir "$out" -L "dependency=$deps" -L "dependency=$cargo_root/release/deps" \
        --extern "libweb_rust=$web" --extern "libweb_bindings_rust=$bindings" "$probe/bindings.rs" "$@"
}

check_bindings
if check_bindings --cfg embedding --error-format=json 2>"$out/errors.json"; then
    echo 'page imports now compile, revisit embedding' >&2
    exit 1
fi
jaq -r 'select(.code != null) | "\(.code.code) \(.message)"' "$out/errors.json"
jaq -se '[.[] | select(.code != null) | .code.code] == ["E0603","E0603","E0603"]' \
    "$out/errors.json" >/dev/null || { cat "$out/errors.json" >&2; exit 1; }

lib="$bird/Build/release/lib"
export PAGE_PACKET="$out/packet.rs"
# Only reuse the transport. The budget and exchange logic between these
# sections belongs to the full browser and its network and storage actors.
sed -n '/^use std::num::NonZeroU32;/d
    1,/^pub struct Budget {/ { /^pub struct Budget {/!p; }
    /^pub fn request(/,/^#\[cfg(test)\]/ { /^#\[cfg(test)\]/!p; }' crates/manganese/src/packet.rs > "$PAGE_PACKET"
jaq --from toml '.' Cargo.toml crates/manganese/Cargo.toml > "$out/inputs.json"
jaq -s --to toml --arg root "$PWD" -f "$probe/manifest.jaq" "$out/inputs.json" > "$out/Cargo.toml"
cp Cargo.lock "$out/Cargo.lock"
target="$TMPDIR/engine-page/target"
if [ "$variant" != live ]; then target="$TMPDIR/engine-page/charged"; fi
set -- --offline --target-dir "$target" -j "${CPU_SLOT_COUNT:?run under cpu-slot}" \
    --manifest-path "$out/Cargo.toml" --bin engine-page
if [ "$profile" = release ]; then set -- --release "$@"; fi
paths=$lib
if [ -n "${LIBWEB_PROBE_DIR:-}" ]; then
    case $LIBWEB_PROBE_DIR in /*) ;; *) echo 'LIBWEB_PROBE_DIR must be absolute' >&2; exit 2 ;; esac
    library=libweb-probe.so
    case $variant in
        pixels|requests) library="libweb-probe-$variant.so" ;;
        local-page)
            : "${LIBWEB_VARIANT:?build with replay.sh first}"
            cmp -s "$LIBWEB_VARIANT/liblagom-gc.so" "$LIBWEB_VARIANT/liblagom-gc.so.0" || {
                echo "Missing or mismatched LibGC in $LIBWEB_VARIANT" >&2; exit 1;
            }
            library="libweb-probe-$variant.so" ;;
    esac
    test -f "$LIBWEB_PROBE_DIR/$library" || { echo "Missing $LIBWEB_PROBE_DIR/$library" >&2; exit 1; }
    set -- "$@" --features "$variant" -- -L "native=$LIBWEB_PROBE_DIR"
    paths="$LIBWEB_PROBE_DIR:$paths"
else
    set -- "$@" --
fi
if [ -n "${LIBWEB_VARIANT:-}" ]; then
    case $variant in pixels|requests|local-page) ;; *) echo 'Variant needs --build-pixels, --build-requests or --build-local-page' >&2; exit 2 ;; esac
    case $LIBWEB_VARIANT in
        *[!a-zA-Z0-9_./+-]*|[!/]*) echo 'Use a simple absolute path for LIBWEB_VARIANT' >&2; exit 2 ;;
    esac
    cmp -s "$LIBWEB_VARIANT/liblagom-web.so" "$LIBWEB_VARIANT/liblagom-web.so.0" || {
        echo "Missing or mismatched LibWeb in $LIBWEB_VARIANT" >&2; exit 1;
    }
    set -- "$@" -L "native=$LIBWEB_VARIANT"
    paths="$LIBWEB_VARIANT:$paths"
fi
export RUSTC_WRAPPER=kache
run_job cargo rustc "$@" -L "native=$lib" -C "link-arg=-Wl,-rpath,$paths"
if [ "$variant" != live ]; then
    printf '%s\n' "$target/$profile/engine-page"
else
    run_job timeout -k 2 25 "$target/debug/engine-page"
fi
