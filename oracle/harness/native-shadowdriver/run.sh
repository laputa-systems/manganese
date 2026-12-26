#!/bin/sh
set -eu

here=$(dirname "$0")
cd "$here/../../.."
export TMPDIR="$PWD/.work/tmp"
export CARGO_BUILD_JOBS="${CPU_SLOT_COUNT:?run in agent-admit and cpu-slot}"
export RUSTC_WRAPPER=kache
export MANGANESE="$TMPDIR/target/x86_64-unknown-linux-musl/release/manganese"
export CARGO_TARGET_DIR="$TMPDIR/shadowdriver-target"
test -x "$MANGANESE" || { echo 'build make native-release first' >&2; exit 1; }
source=${SHADOWDRIVER_SOURCE:?set SHADOWDRIVER_SOURCE to the Shadowdriver Git checkout}
revision=401a3c99ed3f828f687366df5b3cbdb05b6f4ae2
stage=$(mktemp -d "$TMPDIR/shadowdriver.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
trap 'exit 1' HUP INT TERM
git -C "$source" archive --output="$stage/source.tar" "$revision"
mkdir "$stage/source"
tar -xf "$stage/source.tar" -C "$stage/source"
cp oracle/harness/native-shadowdriver/crawler.rs "$stage/source/tests/manganese.rs"
cd "$stage/source"
export TMPDIR="$stage"
cargo test --offline --locked --test manganese --no-run --message-format=json-render-diagnostics >"$stage/build.jsonl"
test_bin=$(jaq -esr '[.[] | select(.reason == "compiler-artifact" and .target.name == "manganese") | .executable | strings] | select(length == 1) | .[0]' "$stage/build.jsonl")
"$test_bin" --list --format terse >"$stage/tests"
rg -Fx 'crawler_captures_independent_pages_and_releases_them: test' "$stage/tests"
timeout -k 5 90 unshare -Urn sh -ec "ip link set lo up; exec \"\$1\" --nocapture --test-threads=1 crawler_" sh "$test_bin"
