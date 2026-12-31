#!/bin/sh
set -eu
: "${root:?}" "${patches:?}"
: "${ARM64_LINUX_HEADERS:?set ARM64_LINUX_HEADERS to Alpine aarch64 linux-headers-7.0.0-r1.apk}"
. oracle/harness/engine-js/static.sh
. oracle/harness/engine-page/arm64_linux.sh
cp "$ARM64_LINUX_HEADERS" "$wpt_stage/linux.apk"
printf '%s  %s\n' d61656e81116040ebac0bc8d9046a3ba97f01a00ee085809103576e8a437468f "$wpt_stage/linux.apk" | sha256sum -c -
mkdir "$wpt_stage/uapi"
run_job tar -xzf "$wpt_stage/linux.apk" -C "$wpt_stage/uapi" usr/include
stage=$wpt_stage/vcpkg
mkdir -p "$stage/triplets"
jaq -ef "$patches/ports.jaq" "$root/vcpkg.json" >"$stage/all.json"
jaq -e '.dependencies |= map(select(.=="brotli" or .=="openssl" or .=="simdutf" or .=="zlib" or .=="zmij")) |
    select((.dependencies | sort) == ["brotli","openssl","simdutf","zlib","zmij"])' "$stage/all.json" >"$stage/vcpkg.json"
# Brotli links -lm. Crabc includes math in libc.
ln -s libc.a "$lib/libm.a"
# OpenSSL records the build time, compiler options and installation paths.
SOURCE_DATE_EPOCH=$(git -C "$root" log -1 --format=%ct)
export SOURCE_DATE_EPOCH
sandbox=/mnt
cross_lib=$sandbox/sysroot/usr/lib
cross_headers=$sandbox/${headers#"$wpt_stage"/}
cat >"$stage/arm.cmake" <<EOF
set(CMAKE_SYSTEM_NAME Linux)
set(CMAKE_SYSTEM_PROCESSOR aarch64)
set(CMAKE_C_COMPILER /usr/bin/clang)
set(CMAKE_CXX_COMPILER /usr/bin/clang++)
set(CMAKE_C_COMPILER_TARGET $target)
set(CMAKE_CXX_COMPILER_TARGET $target)
set(CMAKE_SYSROOT "$sandbox/sysroot")
set(CMAKE_C_FLAGS_INIT "--target=$target --sysroot=$sandbox/sysroot -idirafter $sandbox/uapi/usr/include -fPIC")
set(CMAKE_ASM_FLAGS_INIT "--target=$target --sysroot=$sandbox/sysroot")
set(CMAKE_CXX_FLAGS_INIT "-nostdinc++ -isystem $cross_headers -isystem $cross_headers/aarch64-alpine-linux-musl")
set(CMAKE_EXE_LINKER_FLAGS_INIT "-nostdlib -static-pie -fuse-ld=lld -Wl,-z,max-page-size=16384 $cross_lib/rcrt1.o $cross_lib/crti.o")
set(CMAKE_C_STANDARD_LIBRARIES_INIT "$cross_lib/libc.a $cross_lib/libcrabc-builtins.a $sandbox/unwind/libcrabc-unwind.a $cross_lib/crtn.o")
set(CMAKE_CXX_STANDARD_LIBRARIES_INIT "$cross_lib/libstdc++.a $cross_lib/libc.a $cross_lib/libcrabc-builtins.a $sandbox/unwind/libcrabc-unwind.a $cross_lib/crtn.o")
set(CMAKE_TRY_COMPILE_TARGET_TYPE STATIC_LIBRARY)
EOF
printf '%s\n' "include(\"$root/Meta/CMake/vcpkg/base-triplets/arm64-linux.cmake\")" \
    "set(VCPKG_CHAINLOAD_TOOLCHAIN_FILE \"$sandbox/vcpkg/arm.cmake\")" 'set(VCPKG_BUILD_TYPE release)' 'set(VCPKG_LIBRARY_LINKAGE static)' >"$stage/triplets/arm64-linux.cmake"
install_static_ports "$root" "$sandbox/vcpkg" arm64-linux --bind "$wpt_stage" "$sandbox"
ports=$wpt_stage/vcpkg/ports/arm64-linux
for archive in "$ports"/lib/*.a; do
    check_arm64_object "$archive"
    sha256sum "$archive"
done
cat >"$wpt_stage/ports.cpp" <<'EOF'
#include <brotli/decode.h>
#include <brotli/encode.h>
#include <cstring>
#include <openssl/ssl.h>
#include <simdutf.h>
#include <zlib.h>
#include <zmij.h>

int main() {
    const char text[] = "π 42.5";
    auto bytes = reinterpret_cast<const unsigned char*>(text);
    if (!simdutf::validate_utf8(text, sizeof(text)) || simdutf::validate_utf8("\xff", 1))
        return 1;
    char number[64];
    if (zmij::write(number, sizeof(number), 42.5) != number + 4 || std::memcmp(number, "42.5", 4))
        return 2;
    unsigned char packed[128], plain[sizeof(text)];
    size_t size = sizeof(packed), length = sizeof(plain);
    if (!BrotliEncoderCompress(4, 20, BROTLI_MODE_TEXT, sizeof(text), bytes, &size, packed)
        || BrotliDecoderDecompress(size, packed, &length, plain) != BROTLI_DECODER_RESULT_SUCCESS
        || length != sizeof(text) || std::memcmp(plain, text, length))
        return 3;
    std::memset(plain, 0, sizeof(plain));
    uLongf compressed = sizeof(packed), restored = sizeof(plain);
    if (compress(packed, &compressed, bytes, sizeof(text)) != Z_OK
        || uncompress(plain, &restored, packed, compressed) != Z_OK
        || restored != sizeof(text) || std::memcmp(plain, text, restored))
        return 4;
    if (OpenSSL_version_num() != OPENSSL_VERSION_NUMBER)
        return 5;
    SSL_CTX *ctx = SSL_CTX_new(TLS_client_method());
    if (!ctx)
        return 6;
    SSL *ssl = SSL_new(ctx);
    SSL_CTX_free(ctx);
    if (!ssl)
        return 7;
    SSL_free(ssl);
}
EOF
run_job /usr/bin/clang++ --target="$target" --sysroot="$sysroot" -std=c++20 -march=armv8-a \
    -nostdinc++ -isystem "$headers" -isystem "$headers/aarch64-alpine-linux-musl" -I"$ports/include" \
    -fPIE -fno-exceptions -fno-rtti -c "$wpt_stage/ports.cpp" -o "$wpt_stage/ports.o"
run_job /usr/bin/ld.lld -m aarch64elf -static -pie -z max-page-size=16384 --gc-sections \
    -o "$wpt_stage/ports" "$lib/rcrt1.o" "$lib/crti.o" "$wpt_stage/ports.o" "$ports"/lib/*.a \
    "$lib/libstdc++.a" "$lib/libc.a" "$lib/libcrabc-builtins.a" "$wpt_stage/unwind/libcrabc-unwind.a" "$lib/crtn.o"
run_job prlimit --core=0:0 -- timeout -k 2 15 /usr/bin/qemu-aarch64 "$wpt_stage/ports"
sha256sum "$wpt_stage/ports"
