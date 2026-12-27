#!/bin/sh
set -eu

here=$(dirname "$0")
cd "$here/../../../.."
probe="$PWD/oracle/harness/native-shadowdriver/linux"
export TMPDIR="$PWD/.work/tmp"
export CARGO_BUILD_JOBS="${CPU_SLOT_COUNT:?run in agent-admit and cpu-slot}"
export RUSTC_WRAPPER=kache
export MANGANESE="$TMPDIR/target/x86_64-unknown-linux-musl/release/manganese"
export CARGO_TARGET_DIR="$TMPDIR/shadowdriver-target"
test -x "$MANGANESE" || { echo 'build make native-release first' >&2; exit 1; }
source=${SHADOWDRIVER_SOURCE:?set SHADOWDRIVER_SOURCE to the Shadowdriver Git checkout}
revision=401a3c99ed3f828f687366df5b3cbdb05b6f4ae2
stage=$(mktemp -d "$TMPDIR/shadowdriver.XXXXXXXX")
builder=
cleanup() {
    rm -rf "$stage"
}
interrupt() {
    trap - HUP INT TERM EXIT
    printf '%s\n' 'Interrupted.' >&2
    if [ -n "$builder" ]; then
        kill -s TERM "-$builder" 2>/dev/null || kill -s TERM "$builder" 2>/dev/null || :
        wait "$builder" || :
    fi
    cleanup || printf '%s\n' 'Shadowdriver cleanup failed' >&2
    kill -s "$1" "$$"
}
trap cleanup EXIT
trap 'interrupt HUP' HUP
trap 'interrupt INT' INT
trap 'interrupt TERM' TERM
git -C "$source" archive --output="$stage/source.tar" "$revision"
mkdir "$stage/source"
tar -xf "$stage/source.tar" -C "$stage/source"
cp "$probe/crawler.rs" "$stage/source/tests/manganese.rs"
cd "$stage/source"
export TMPDIR="$stage"
setsid cargo test --offline --locked --test manganese --no-run --message-format=json-render-diagnostics >"$stage/build.jsonl" &
builder=$!
wait "$builder"
builder=
test_bin=$(jaq -esr '[.[] | select(.reason == "compiler-artifact" and .target.name == "manganese") | .executable | strings] | select(length == 1) | .[0]' "$stage/build.jsonl")
"$test_bin" --list --format terse >"$stage/tests"
grep -Fx 'crawler_captures_independent_pages_and_releases_them: test' "$stage/tests"
cd "$probe"
TMPDIR=$(dirname "$stage")
export TMPDIR
export MANGANESE_TEST_PROFILE="$stage/profile"
setsid timeout -k 5 90 unshare -Urnp --mount-proc --kill-child sh "$probe/loopback.sh" "$test_bin" &
builder=$!
wait "$builder"
builder=
