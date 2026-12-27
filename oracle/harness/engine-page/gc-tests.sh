#!/bin/sh
set -eu
. oracle/harness/wpt/linux/jobs.sh

case "$#" in
    1) case "$1" in
        --help|-h)
            echo 'Usage: sh oracle/harness/engine-page/gc-tests.sh llvm|forge'
            echo 'On Threadripper set TMPDIR and LADYBIRD_ROOT as for replay.sh.'
            echo 'For Forge set FORGE_ROOT to the unpacked pinned Vanadium compiler.'
            echo 'Runs LibGC Rust tests in debug and release.'
            echo 'Ctrl-C stops the job, discards scratch and exits by SIGINT (usually 130).'
            echo 'Further interrupts are ignored during cleanup. After 5 s the job receives SIGKILL.'
            exit 0 ;;
        llvm) compiler=cargo ;;
        forge) compiler=forge ;;
        *) echo 'expected llvm or forge' >&2; exit 2 ;;
    esac ;;
    *) echo 'expected one compiler. Try --help.' >&2; exit 2 ;;
esac
host=$(uname -n)
test "$host" = threadripper
: "${CPU_SLOT_COUNT:?run under agent-admit and cpu-slot}"
: "${LADYBIRD_ROOT:?build the system allocator pin first}"
case ${TMPDIR:-} in /*/.work/tmp) ;; *) echo 'expected absolute checkout scratch' >&2; exit 1 ;; esac
root=$(cd -P "$LADYBIRD_ROOT" && pwd)
pin=$(cat oracle/harness/wpt/ladybird.rev)
built=$(cat "$root/Build/release/COMMIT")
test "$pin" = "$built" || { echo "expected Ladybird $pin" >&2; exit 1; }
export GIT_NO_LAZY_FETCH=1 GIT_ALLOW_PROTOCOL=''
wpt_stage=$(mktemp -d "$TMPDIR/gc-tests.XXXXXXXX")
src="$wpt_stage/source"
mkdir "$src"
git -C "$root" ls-tree -r --name-only "$pin" LICENSE Cargo.toml Cargo.lock AK/Rust Meta/RustBuildSupport \
    Libraries/LibGC/Rust Libraries/RustAllocator Libraries/LibAllocator Libraries/RustDemangle.rs Libraries/RustPanic.rs \
    >"$wpt_stage/sources"
while IFS= read -r path; do
    case "$path" in */*) mkdir -p "$src/${path%/*}" ;; esac
    git -C "$root" cat-file blob "$pin:$path" >"$src/$path"
done <"$wpt_stage/sources"
mv "$src/Cargo.toml" "$wpt_stage/workspace.toml"
jaq -e --from toml --to toml '
    .workspace.members=["Libraries/LibGC/Rust"] | del(.workspace.exclude, .profile.release.package, .profile.dev)
' "$wpt_stage/workspace.toml" >"$src/Cargo.toml"
patch -s --batch --forward -F0 -p1 -d "$src" <oracle/harness/engine-page/decommit.patch
cat oracle/harness/engine-page/block-reuse.rs >>"$src/Libraries/LibGC/Rust/src/block_pool.rs"
cp "$src/Cargo.lock" "$wpt_stage/upstream.lock"

export CARGO_HOME="$root/Build/caches/cargo" CARGO_TARGET_DIR="$wpt_stage/target"
export CARGO_NET_OFFLINE=true CARGO_BUILD_JOBS="$CPU_SLOT_COUNT" RUSTC_WRAPPER=kache
export LADYBIRD_STATIC_FLY_STRINGS="$root/Build/release/AK/Utf16StaticFlyStrings.rs"
unset LLVM_LIBC_INCLUDE_DIR LADYBIRD_LINKS_AK
export LIBGC_MARKER_THREADS=1 LIBGC_PRIMITIVE_STORAGE_CAGE_GIB=16
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS="--force-warn=deprecated -Cforce-frame-pointers=yes -Ctarget-feature=+crt-static -Clink-arg=-fuse-ld=mold -L native=/usr/local/lib/manganese/static-unwind"
run_job cargo tree --offline -p libgc_rust --manifest-path "$src/Cargo.toml" >"$wpt_stage/tree"
jaq -e --from toml '[.package[] | [.name, .version, .source, .checksum]]' \
    "$wpt_stage/upstream.lock" "$src/Cargo.lock" >"$wpt_stage/packages"
jaq -se 'length == 2 and (.[1] - .[0] == [])' "$wpt_stage/packages" >/dev/null || {
    echo 'GC dependencies changed' >&2
    exit 1
}
if [ "$compiler" = forge ]; then
    : "${FORGE_ROOT:?set the pinned Forge toolchain directory}"
    test -x "$FORGE_ROOT/bin/forge"
    export PATH="$FORGE_ROOT/bin:$PATH" FORGE_HOME="$wpt_stage/forge"
    export FORGE_BACKEND="$FORGE_ROOT/lib/librustc_codegen_forge.so" FORGE_NO_LLVM_FALLBACK=1
    FORGE_RUSTC=$(rustup which rustc)
    FORGE_CARGO=$(rustup which cargo)
    export FORGE_RUSTC FORGE_CARGO
fi
for profile in debug release; do
    set --
    if [ "$profile" = release ]; then set -- --release; fi
    run_job prlimit --core=0:0 -- timeout -k 5 600 "$compiler" test --frozen --target x86_64-unknown-linux-musl --manifest-path "$src/Cargo.toml" \
        -p libgc_rust --lib "$@" -- --test-threads=1
done
