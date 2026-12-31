#!/bin/sh
set -eu
. oracle/harness/wpt/linux/jobs.sh

case $# in
    0) ;;
    1) case "$1" in
        --help|-h)
            echo 'Usage: sh oracle/harness/engine-wasm/interpreter.sh'
            echo 'Run the pinned interpreter tests on Threadripper under agent-admit and cpu-slot.'
            echo 'Set TMPDIR and LADYBIRD_ROOT as for engine-page/replay.sh --static.'
            echo 'Ctrl-C stops the test and removes its temporary workspace. Run again to restart.'
            exit 0 ;;
        *) echo 'unexpected option. Try --help.' >&2; exit 2 ;;
    esac ;;
    *) echo 'unexpected arguments. Try --help.' >&2; exit 2 ;;
esac

: "${CPU_SLOT_COUNT:?run under agent-admit and cpu-slot}"
: "${LADYBIRD_ROOT:?build the system allocator pin first}"
host=$(uname -n)
scratch=$(pwd -P)
test "$host" = threadripper && test "${TMPDIR:-}" = "$scratch/.work/tmp" || {
    echo 'requires Threadripper and TMPDIR set to checkout scratch' >&2
    exit 2
}
root=$(cd -P "$LADYBIRD_ROOT" && pwd)
channel=$(jaq -er --from toml '.toolchain.channel' rust-toolchain.toml)
export RUSTUP_TOOLCHAIN="$channel-x86_64-unknown-linux-musl"
export GIT_NO_LAZY_FETCH=1 GIT_ALLOW_PROTOCOL=''
pin=$(cat oracle/harness/wpt/ladybird.rev)
revision=$(git -C "$root" rev-parse HEAD)
built=$(cat "$root/Build/release/COMMIT")
test "$revision" = "$pin" && test "$built" = "$pin" || { echo "expected Ladybird $pin" >&2; exit 1; }
wpt_stage=$(mktemp -d "$TMPDIR/wasm.XXXXXXXX")
src="$wpt_stage/source"
mkdir "$src"
git -C "$root" ls-tree -r --name-only "$pin" LICENSE Cargo.toml Cargo.lock AK/Rust Meta/RustBuildSupport \
    Libraries/LibJS/Flap Libraries/LibJS/Rust/macros Libraries/LibGC/RustAPI Libraries/RustAllocator Libraries/LibAllocator \
    Libraries/RustDemangle.rs Libraries/RustPanic.rs Libraries/LibWasm/Engine Libraries/LibWasm/Interpreter \
    Libraries/LibWasm/Module Libraries/LibWasm/JIT Libraries/LibWasm/Tests/Fixtures/Modules Libraries/LibWasm/Tests/CI \
    Tests/LibWasm/Fixtures >"$wpt_stage/sources"
while IFS= read -r path; do
    case "$path" in */*) mkdir -p "$src/${path%/*}" ;; esac
    git -C "$root" cat-file blob "$pin:$path" >"$src/$path"
done <"$wpt_stage/sources"
mv "$src/Cargo.toml" "$wpt_stage/workspace.toml"
jaq -e --from toml --to toml '
    .workspace.members=["Libraries/LibWasm/Engine"] | del(.workspace.exclude)
' "$wpt_stage/workspace.toml" >"$src/Cargo.toml"
patch -s --batch --forward -F0 -p1 -d "$src" <oracle/harness/engine-wasm/interpreter.patch
cat oracle/harness/engine-wasm/recovery.rs >>"$src/Libraries/LibWasm/Engine/tests/execution.rs"
cp "$src/Cargo.lock" "$wpt_stage/upstream.lock"

export CARGO_HOME="$root/Build/caches/cargo" CARGO_TARGET_DIR="$wpt_stage/target"
export CARGO_NET_OFFLINE=true CARGO_BUILD_JOBS="$CPU_SLOT_COUNT" RUSTC_WRAPPER=kache
export LADYBIRD_STATIC_FLY_STRINGS="$root/Build/release/AK/Utf16StaticFlyStrings.rs"
unset LLVM_LIBC_INCLUDE_DIR LADYBIRD_LINKS_AK
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS="-Dwarnings --force-warn=deprecated -Cforce-frame-pointers=yes -Ctarget-feature=+crt-static -Ctarget-cpu=native"
export CC=clang CXX=clang++ LIBWASM_JIT=forced
run_job cargo tree --offline --manifest-path "$src/Cargo.toml" -p libwasm_engine >"$wpt_stage/tree"
status=0
rg 'libwasm_jit|iced-x86' "$wpt_stage/tree" || status=$?
test "$status" = 1 || { echo 'could not exclude Wasm compiler' >&2; exit 1; }
jaq -e --from toml '[.package[] | [.name, .version, .source, .checksum]]' \
    "$wpt_stage/upstream.lock" "$src/Cargo.lock" >"$wpt_stage/packages"
jaq -se 'length == 2 and (.[1] - .[0] == [])' "$wpt_stage/packages" >/dev/null || {
    echo 'Wasm dependencies changed' >&2
    exit 1
}
for profile in debug release; do
    set --
    if [ "$profile" = release ]; then set -- --release; fi
    run_job prlimit --core=0:0 -- timeout -k 5 600 cargo test --target x86_64-unknown-linux-musl --frozen \
        --manifest-path "$src/Cargo.toml" -p libwasm_engine "$@" --lib --test execution --test fixtures \
        --test side_table --test validation -- --test-threads="$CPU_SLOT_COUNT"
done
