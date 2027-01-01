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
check_arm64_object() {
    file=$1
    count=1
    case "$file" in
        *.a) llvm-ar t "$file" >"$wpt_stage/members"; count=$(wc -l <"$wpt_stage/members") ;;
    esac
    llvm-readelf -h "$file" >"$wpt_stage/headers"
    awk -v count="$count" '
        /Class:/ && $2 == "ELF64" { wide++ }
        /Data:/ && /little endian/ { little++ }
        /Type:/ && $2 == "REL" { objects++ }
        /Machine:/ && $2 == "AArch64" { arm++ }
        END { exit !(count > 0 && wide == count && little == count && objects == count && arm == count) }
    ' "$wpt_stage/headers" || fail "expected only ARM64 objects in $file"
    printf '%s %s AArch64 objects\n' "${file##*/}" "$count"
}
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
if [ "$variant" = arm64-ports ] || [ "$variant" = arm64-gc ]; then
    . oracle/harness/engine-page/arm64_ports.sh
    mv "$wpt_stage/$variant" "$output/$variant"
fi
