#!/bin/sh
# Cross-build the donor's TestLibGC target using its host-generated headers.
set -eu
: "${wpt_stage:?}" "${root:?}" "${target:?}" "${patches:?}" "${ports:?}"
: "${sysroot:?}" "${headers:?}" "${lib:?}"

channel=$(jaq -er --from toml '.toolchain.channel' rust-toolchain.toml)
export RUSTUP_TOOLCHAIN="$channel-x86_64-unknown-linux-musl"
export PATH="$HOME/.rustup/toolchains/$RUSTUP_TOOLCHAIN/bin:$PATH"
build=$root/Build/release
pool=Libraries/LibGC/Rust/src/block_pool.rs
heap=Libraries/LibGC/HeapBlock.cpp
mkdir -p "$wpt_stage/overlay/Libraries/LibGC/Rust/src"
patch --batch --forward -F0 -o "$wpt_stage/overlay/$pool" "$root/$pool" <"$patches/decommit.patch"
patch --batch --forward -F0 -o "$wpt_stage/overlay/$heap" "$root/$heap" <"$patches/page-tables.patch"
sha256sum "$patches/decommit.patch" "$patches/page-tables.patch"

"$root/Build/ninja/usr/lib/ninja-build/bin/ninja" -C "$build" -t inputs TestLibGC >"$wpt_stage/inputs"
rg '[.]cpp[.]o$' "$wpt_stage/inputs" >"$wpt_stage/cpp"
rg '^cargo/build/x86_64-unknown-linux-musl/release/[^/]+[.]a$' "$wpt_stage/inputs" >"$wpt_stage/archives"
test "$(wc -l <"$wpt_stage/cpp")" -eq 173 && test "$(wc -l <"$wpt_stage/archives")" -eq 4 ||
    fail 'unexpected TestLibGC object inventory'
jaq -e 'map(.command |= (split(" -march=native ") | join(" -march=armv8-a ")))' \
    "$build/compile_commands.json" >"$wpt_stage/commands.json"
jaq -er --arg march "-march=armv8-a" --arg root "$root" --arg ports "$ports" --rawfile page "$wpt_stage/cpp" \
    -f "$patches/objects.jaq" "$wpt_stage/commands.json" >"$wpt_stage/units"
cut -f1 "$wpt_stage/units" | LC_ALL=C sort >"$wpt_stage/compiled"
LC_ALL=C sort "$wpt_stage/cpp" >"$wpt_stage/expected"
cmp "$wpt_stage/expected" "$wpt_stage/compiled"
: >"$wpt_stage/test.rsp"
: >"$wpt_stage/libs.rsp"
while IFS="$(printf '\t')" read -r object source flags; do
    out=$wpt_stage/objects/$object
    if [ "$source" = "$root/$heap" ]; then source=$wpt_stage/overlay/$heap; fi
    mkdir -p "${out%/*}"
    printf '%s\n' "$flags" "--target=$target" "--sysroot=$sysroot" -nostdinc++ \
        -isystem "$headers" -isystem "$headers/aarch64-alpine-linux-musl" -idirafter "$wpt_stage/uapi/usr/include" \
        "-ffile-prefix-map=$root=/ladybird" "-ffile-prefix-map=$wpt_stage=/mnt" \
        -ffunction-sections -fdata-sections -c "$source" -o "$out" >"$out.rsp"
    printf '@%s\000' "$out.rsp"
    case "$object" in
        Tests/LibGC/*|Libraries/LibTest/*) printf '%s\n' "$out" >>"$wpt_stage/test.rsp" ;;
        *) printf '%s\n' "$out" >>"$wpt_stage/libs.rsp" ;;
    esac
done <"$wpt_stage/units" >"$wpt_stage/commands"
test "$(wc -l <"$wpt_stage/test.rsp")" -eq 23 || fail 'unexpected LibGC test inputs'
run_job xargs -0 -n 1 -P "$CPU_SLOT_COUNT" /usr/bin/clang++ <"$wpt_stage/commands"
run_job llvm-ar qc "$wpt_stage/cpp.a" "@$wpt_stage/test.rsp" "@$wpt_stage/libs.rsp"
check_arm64_object "$wpt_stage/cpp.a"

host_cargo=${CARGO_HOME:-$HOME/.cargo}
export CARGO_HOME="$root/Build/caches/cargo" CARGO_TARGET_DIR="$wpt_stage/cargo" CARGO_INCREMENTAL=0 RUSTC_WRAPPER=
export LADYBIRD_LINKS_AK=1 LADYBIRD_STATIC_FLY_STRINGS="$build/AK/Utf16StaticFlyStrings.rs"
export LLVM_LIBC_INCLUDE_DIR="$root/Build/release-deps/x64-linux-dynamic/include/llvm-libc"
export LADYBIRD_PYTHON="$HOME/.local/share/uv/python/cpython-3.13-linux-x86_64-musl/bin/python3.13"
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_RUSTFLAGS="-Dwarnings --force-warn=deprecated -Csymbol-mangling-version=v0 -Cforce-frame-pointers=yes --remap-path-prefix=$root=/ladybird --remap-path-prefix=$wpt_stage=/mnt"
run_job bwrap --die-with-parent --unshare-user --unshare-net --ro-bind / / --proc /proc --dev /dev \
    --bind "$TMPDIR" "$TMPDIR" --ro-bind "$wpt_stage/overlay/$pool" "$root/$pool" \
    --ro-bind "$host_cargo/git" "$CARGO_HOME/git" \
    --overlay-src "$CARGO_HOME/registry" --overlay-src "$host_cargo/registry" --ro-overlay "$CARGO_HOME/registry" \
    --chdir "$root" -- cargo build -j "$CPU_SLOT_COUNT" --offline --lib --locked --release \
    --target "$target" --no-default-features -p libgc_rust -p libgc_api_test -p libunicode_rust -p libtextcodec_rust \
    --features=allocator,libunicode_rust/idna
while IFS= read -r archive; do
    input=$CARGO_TARGET_DIR/$target/release/${archive##*/}
    check_arm64_object "$input" >&2
    printf '%s\n' "$input"
done <"$wpt_stage/archives" >"$wpt_stage/rust.rsp"
gc=$wpt_stage/arm64-gc
run_job /usr/bin/ld.lld -m aarch64elf -static -pie -z max-page-size=16384 --gc-sections --threads="$CPU_SLOT_COUNT" \
    -Map="$wpt_stage/gc.map" -o "$gc" "$lib/rcrt1.o" "$lib/crti.o" "@$wpt_stage/test.rsp" \
    --start-lib "@$wpt_stage/libs.rsp" --end-lib "@$wpt_stage/rust.rsp" "$ports/lib/libsimdutf.a" "$ports/lib/libzmij.a" \
    "$lib/libstdc++.a" "$lib/libc.a" "$lib/libcrabc-builtins.a" "$wpt_stage/unwind/libcrabc-unwind.a" "$lib/crtn.o"
. oracle/harness/engine-page/gc-link.sh
require_static_pie "$gc" "$wpt_stage" aarch64
require_gc_link "$wpt_stage/gc.map" "$wpt_stage"
sha256sum "$gc"
