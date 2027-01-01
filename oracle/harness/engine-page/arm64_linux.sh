#!/bin/sh
set -eu
. oracle/harness/wpt/linux/jobs.sh
. oracle/harness/engine-js/static.sh
output=$1
variant=$2
root=$3
patches=$PWD/oracle/harness/engine-page
fail() {
    echo "ARM64 cross-build: $*" >&2
    exit 1
}
: "${CRABC_STATIC:?set CRABC_STATIC to crabc-static-aarch64-unknown-linux-musl.tar.xz}"
: "${ARM64_LIBSTDCXX:?set ARM64_LIBSTDCXX to Alpine aarch64 libstdc++-dev-15.2.0-r5.apk}"
wpt_stage=$(mktemp -d "$TMPDIR/arm64.XXXXXXXX")
digest=e1485cdb1f4b4d5ba46057520ad57aedffcbc3b4df3677729064b1189d339d1f
if [ "$variant" = arm64-geometry ]; then
    digest=c3aee4fa92a7c41d6ff844d2c5fcdf6f07d176627a54e227dfbc3bad225ac6a9
fi
cp "$CRABC_STATIC" "$wpt_stage/runtime.tar.xz"
printf '%s  %s\n' "$digest" "$wpt_stage/runtime.tar.xz" | sha256sum -c -
run_job tar -xJf "$wpt_stage/runtime.tar.xz" --strip-components=1 -C "$wpt_stage"
printf '%s  /usr/bin/clang++\n' dd8489eae7279a6eb8f6a99dd3beaea9764eabcebec289dc5914d15a4943dfce | sha256sum -c -
sysroot=$wpt_stage/sysroot
target=aarch64-unknown-linux-musl
cp "$ARM64_LIBSTDCXX" "$wpt_stage/cxx.apk"
printf '%s  %s\n' 8385c811d93b64ee1877005a5473cde8ebabe82d346301f2b153ff8cb6a71510 "$wpt_stage/cxx.apk" \
    47d5c268f4626c7021ab4fa422b35bc81fda9ddbb6825345656dc516c51ce2d5 /usr/bin/ld.lld | sha256sum -c -
run_job tar -xzf "$wpt_stage/cxx.apk" -C "$sysroot" usr/include/c++ usr/lib/libstdc++.a
headers=$sysroot/usr/include/c++/15.2.0
printf '%s\n' '#include <vector>' \
    'int main(int argc, char**) { std::vector<int> v(argc, 42); return v.back() != 42; }' >"$wpt_stage/probe.cpp"
run_job /usr/bin/clang++ --target="$target" --sysroot="$sysroot" -std=c++20 -march=armv8-a \
    -nostdinc++ -isystem "$headers" -isystem "$headers/aarch64-alpine-linux-musl" \
    -ffile-prefix-map="$wpt_stage"=. -fPIE -fno-exceptions -fno-rtti -c "$wpt_stage/probe.cpp" -o "$wpt_stage/cxx.o"
printf '%s\n' '#![no_std]' 'pub fn width() -> usize { core::mem::size_of::<usize>() }' >"$wpt_stage/probe.rs"
run_job rustc --target "$target" --crate-type=lib --emit=obj "$wpt_stage/probe.rs" -o "$wpt_stage/rust.o"
lib=$sysroot/usr/lib
. oracle/harness/engine-page/arm64_objects.sh
for file in "$lib"/crt1.o "$lib"/Scrt1.o "$lib"/rcrt1.o "$lib"/crti.o "$lib"/crtn.o \
    "$lib"/libstdc++.a "$lib"/libc.a "$lib"/libcrabc-builtins.a "$wpt_stage"/unwind/libcrabc-unwind.a "$wpt_stage"/cxx.o "$wpt_stage"/rust.o; do
    check_arm64_object "$file"
done
run_job /usr/bin/ld.lld -m aarch64elf -static -pie -z max-page-size=16384 --gc-sections \
    -o "$wpt_stage/probe" "$lib/rcrt1.o" "$lib/crti.o" "$wpt_stage/cxx.o" "$lib/libstdc++.a" \
    "$lib/libc.a" "$lib/libcrabc-builtins.a" "$wpt_stage/unwind/libcrabc-unwind.a" "$lib/crtn.o"
require_static_pie "$wpt_stage/probe" "$wpt_stage" aarch64
sha256sum /usr/bin/clang++ /usr/bin/ld.lld "$wpt_stage/runtime.tar.xz" \
    "$wpt_stage/cxx.apk" "$wpt_stage/probe"
rustc -vV
mv "$wpt_stage/probe" "$output/probe"
case "$variant" in
    arm64-services|arm64-sandbox)
        package=${variant#arm64-}
        linker=$wpt_stage/crabc-linker.sh
        run_job sh "$patches/crabc_linker_linux.sh" "$linker"
        export XSH_CRABC="$wpt_stage" CARGO_TARGET_DIR="$wpt_stage/target" CARGO_INCREMENTAL=0
        export CARGO_BUILD_JOBS="${CPU_SLOT_COUNT:?}" CARGO_PROFILE_TEST_DEBUG=0
        # rustc otherwise selects -static -no-pie for the musl arm64 target.
        export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_RUSTFLAGS="-Ctarget-feature=+crt-static -Crelocation-model=pie -Clinker=$linker -Clink-self-contained=no -Clink-arg=-static-pie"
        build_tests() {
            crate=$1
            artifact=$2
            shift 2
            run_job cargo test --offline --locked -p "$crate" "$@" --target "$target" --no-run \
                --message-format=json-render-diagnostics >"$wpt_stage/tests.json"
            # jaq resolves $name from --arg.
            # shellcheck disable=SC2016
            binary=$(jaq -ser --arg name "$crate" 'map(select(.reason=="compiler-artifact" and .target.name==$name and .profile.test)
                | .executable | strings) | select(length==1) | .[0]' "$wpt_stage/tests.json")
            require_static_pie "$binary" "$wpt_stage" aarch64
            mv "$binary" "$output/$artifact"
        }
        build_tests "$package" "$variant" --lib
        if [ "$variant" = arm64-sandbox ]; then
            : "${FONT_MATCH_ASSETS:?stage the frozen fonts with oracle/harness/font-match/assets.py}"
            MANGANESE_REVISION=$(git rev-parse --short=12 HEAD)
            export MANGANESE_REVISION
            build_tests manganese arm64-policy --bin manganese
        fi
        ;;
    arm64-geometry) . oracle/harness/engine-page/arm64_geometry.sh ;;
    arm64-ports|arm64-gc|arm64-page)
        . oracle/harness/engine-page/arm64_ports.sh
        if [ "$variant" = arm64-page ]; then
            mv "$sysroot" "$wpt_stage/unwind" "$wpt_stage/uapi" "$ports" "$output/"
        else
            mv "$wpt_stage/$variant" "$output/$variant"
        fi ;;
esac
