#!/bin/sh
set -eu

case "$#:${1:-}" in
    0:) mode=release ;;
    1:--build-only) mode=build ;;
    1:--build-suite) mode=suite ;;
    2:--engine-page) mode=trial; test_bin=$2 ;;
    2:--control-page) mode=control; test_bin=$2 ;;
    1:-h|1:--help)
        echo 'Run on Threadripper under agent-admit and cpu-slot.'
        echo 'Default: build and run the crawler against make native-release.'
        echo 'Use --build-only to print the compiled test path, then --engine-page PATH'
        echo 'in a 384 MiB no-swap group to test the local engine-page browser.'
        echo 'Use --control-page PATH in a matching group to compare make native.'
        echo 'Use --build-suite for the pinned SDK and Linux consumer tests. Pass the'
        echo 'printed directory to engine-page/managed.py. Both build modes use'
        echo 'the Git checkout at SHADOWDRIVER_SOURCE. They require no browser.'
        echo 'Ctrl-C stops the group, cleans up and exits with SIGINT (130).'
        echo 'A second Ctrl-C can stop cleanup. Rerun from the beginning.'
        exit 0 ;;
    *) echo 'Unexpected argument. Try --help.' >&2; exit 2 ;;
esac

here=$(dirname "$0")
cd "$here/../../../.."
probe="$PWD/oracle/harness/native-shadowdriver/linux"
export TMPDIR="$PWD/.work/tmp"
export CARGO_BUILD_JOBS="${CPU_SLOT_COUNT:?run in agent-admit and cpu-slot}"
export RUSTC_WRAPPER=kache
export MANGANESE="$TMPDIR/target/x86_64-unknown-linux-musl/release/manganese"
export CARGO_TARGET_DIR="$TMPDIR/shadowdriver-target"
case $mode in
    release)
        test -x "$MANGANESE" || { echo 'build make native-release first' >&2; exit 1; } ;;
    trial|control)
        case $test_bin in
            "$CARGO_TARGET_DIR"/*) ;;
            *) echo 'Pass the path printed by --build-only in this checkout' >&2; exit 2 ;;
        esac
        if [ "$mode" = trial ]; then
            export MANGANESE="$TMPDIR/engine-page/browser/x86_64-unknown-linux-musl/debug/manganese"
            test -x "$MANGANESE" || { echo 'build engine-page/host.sh first' >&2; exit 1; }
        else
            export MANGANESE="$TMPDIR/target/x86_64-unknown-linux-musl/debug/manganese"
            test -x "$MANGANESE" || { echo 'build make native first' >&2; exit 1; }
        fi ;;
esac
revision=9f2e4a138a26def6f3537c2a94ed51e0175f96b8
if [ "$mode" = suite ]; then
    mkdir -p "$CARGO_TARGET_DIR"
    stage=$(mktemp -d "$CARGO_TARGET_DIR/suite.XXXXXXXX")
else
    stage=$(mktemp -d "$TMPDIR/shadowdriver.XXXXXXXX")
fi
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
if [ "$mode" = build ] || [ "$mode" = release ] || [ "$mode" = suite ]; then
    source=${SHADOWDRIVER_SOURCE:?set SHADOWDRIVER_SOURCE to the Shadowdriver Git checkout}
    # Cargo resolves every workspace member even when only the Rust SDK builds.
    git -C "$source" archive --output="$stage/source.tar" "$revision"
    mkdir "$stage/source"
    tar -xf "$stage/source.tar" -C "$stage/source"
    rm "$stage/source.tar"
    (cd "$stage/source" && printf '%s  Cargo.lock\n' d67f732141fc17d82be58d51cfa22ec14d07a49b42c03d24359502564ceed88f | sha256sum -c - >&2)
    if [ "$mode" = suite ]; then
        # The tests embed CARGO_MANIFEST_DIR in their fixture and cache paths.
        export CARGO_TARGET_DIR="$stage/target"
        patch -s --batch --forward -F0 "$stage/source/src/chromium.rs" <"$probe/managed.patch"
        tests="$stage/source/tests"
        mkdir -p "$tests/grab/mirror_policy"
        for file in mirror_policy.rs mirror_policy/offline_reveal.js; do
            cp "$stage/source/grab/src/$file" "$tests/grab/$file"
        done
        cp "$probe/consumer.rs" "$tests/consumer.rs"
        # The pinned SDK only exposes worker-session commands inside the crate.
        cp "$probe/targets.rs" "$stage/source/src/targets.rs"
        printf '\n#[cfg(test)]\n#[path = "targets.rs"]\nmod targets;\n' >>"$stage/source/src/crawler.rs"
        set -- --test chromium_tabs --test crawler_tabs --test chromium_persistence --test shd56_detach --test capture_contract --test consumer
        set -- "$@" --lib
    else
        patch -s --batch --forward -F0 "$stage/source/tests/support/http.rs" <"$probe/listener.patch"
        cp "$probe/crawler.rs" "$stage/source/tests/manganese.rs"
        printf '\n#[path = "manganese/transfer.rs"]\nmod transfer;\n' >>"$stage/source/tests/manganese.rs"
        mkdir "$stage/source/tests/manganese"
        cp "$probe/transfer.rs" "$stage/source/tests/manganese/transfer.rs"
        cp "$probe/render.rs" "$stage/source/tests/manganese/render.rs"
        cp "$probe/../../engine-host/hosts.rs" "$stage/source/tests/manganese/hosts.rs"
        set -- --test manganese
    fi
    cd "$stage/source"
    export TMPDIR="$stage"
    setsid cargo test --offline --locked -p shadowdriver "$@" --no-run --message-format=json-render-diagnostics >"$stage/build.jsonl" &
    builder=$!
    wait "$builder"
    builder=
    while [ "$#" -gt 0 ]; do
        if [ "$1" = --lib ]; then
            test_bin=$(jaq -esr '[.[] | select(.reason == "compiler-artifact" and .target.name == "shadowdriver"
                and .target.kind == ["lib"] and .profile.test) | .executable | strings] |
                select(length == 1) | .[0]' "$stage/build.jsonl")
            cp "$test_bin" "$stage/targets"
            shift
            continue
        fi
        test_bin=$(jaq -esr --arg name "$2" "[.[] | select(.reason == \"compiler-artifact\" and .target.name == \$name and
            .target.kind == [\"test\"]) | .executable | strings] | select(length == 1) | .[0]" "$stage/build.jsonl")
        if [ "$mode" = suite ]; then
            cp "$test_bin" "$stage/$2"
        fi
        shift 2
    done
    if [ "$mode" = suite ]; then
        rm -r "$stage/target"
        printf '%s\n' "$stage"
        trap - EXIT
        exit 0
    fi
fi
"$test_bin" --list --format terse >"$stage/tests"
rg -Fx 'crawler_captures_independent_pages_and_releases_them: test' "$stage/tests" >&2
rg -Fx 'crawler_tracks_requests_across_instrumented_pages: test' "$stage/tests" >&2
rg -Fx 'render::concurrent_render_pool: test' "$stage/tests" >&2
if [ "$mode" = build ]; then
    printf '%s\n' "$test_bin"
    exit 0
fi
cd "$probe"
TMPDIR=$(dirname "$stage")
export TMPDIR
export MANGANESE_TEST_PROFILE="$stage/profile"
setsid timeout -k 5 90 unshare -Urnp --mount-proc --kill-child sh "$probe/loopback.sh" "$test_bin" &
builder=$!
wait "$builder"
builder=
