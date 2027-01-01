#!/bin/sh
set -eu
: "${root:?}" "${patches:?}"
: "${wpt_stage:?}" "${lib:?}" "${headers:?}" "${target:?}" "${sysroot:?}"
stage=$wpt_stage/vcpkg
mkdir -p "$stage/triplets"
jaq -ef "$patches/ports.jaq" "$root/vcpkg.json" >"$stage/all.json"
jaq -e '.dependencies |= map(
        if type=="object" and .name=="harfbuzz" and .platform=="linux | bsd | windows"
            then select((.features|sort)==["freetype","icu"]) | .features -= ["icu"]
            else select(.=="brotli" or .=="simdutf" or .=="zlib" or .=="zmij") end) |
    select((.dependencies | map(if type=="object" then .name else . end) | sort)
        == ["brotli","harfbuzz","simdutf","zlib","zmij"])' "$stage/all.json" >"$stage/vcpkg.json"
# Brotli links -lm. Crabc includes math in libc.
ln -s libc.a "$lib/libm.a"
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
set(CMAKE_C_FLAGS_INIT "--target=$target --sysroot=$sandbox/sysroot -fPIC")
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
cp "$root/Base/res/fonts/SerenitySans-Regular.ttf" "$wpt_stage/"
cat >"$wpt_stage/shape.c" <<'EOF'
#include <harfbuzz/hb-ft.h>
#include <harfbuzz/hb-ot.h>

bool check_shaping(void) {
    static constexpr unsigned char bytes[] = {
#embed "SerenitySans-Regular.ttf"
    };
    FT_Library library;
    if (FT_Init_FreeType(&library))
        return false;
    FT_Face face;
    if (FT_New_Memory_Face(library, bytes, sizeof(bytes), 0, &face)) {
        FT_Done_FreeType(library);
        return false;
    }
    auto hb_face = hb_ft_face_create_referenced(face);
    auto font = hb_font_create(hb_face);
    hb_ot_font_set_funcs(font);
    auto buffer = hb_buffer_create();
    hb_buffer_add_utf8(buffer, "AVe.", 4, 0, 4);
    hb_buffer_set_direction(buffer, HB_DIRECTION_LTR);
    hb_buffer_set_script(buffer, HB_SCRIPT_LATIN);
    hb_buffer_set_language(buffer, hb_language_from_string("en", 2));
    hb_shape(font, buffer, nullptr, 0);
    unsigned count = 0;
    auto info = hb_buffer_get_glyph_infos(buffer, &count);
    auto pos = hb_buffer_get_glyph_positions(buffer, nullptr);
    constexpr unsigned glyphs[] = { 36, 57, 72, 17 };
    constexpr int advances[] = { 913, 767, 558, 278 };
    bool ok = count == 4 && info && pos;
    for (unsigned i = 0; ok && i < count; ++i)
        ok = info[i].codepoint == glyphs[i] && info[i].cluster == i
            && pos[i].x_advance == advances[i] && pos[i].y_advance == 0;
    hb_buffer_destroy(buffer);
    hb_font_destroy(font);
    hb_face_destroy(hb_face);
    FT_Done_Face(face);
    FT_Done_FreeType(library);
    return ok;
}
EOF
run_job /usr/bin/clang --target="$target" --sysroot="$sysroot" -std=c23 -march=armv8-a \
    -I"$ports/include" -I"$ports/include/freetype2" -fPIE -c "$wpt_stage/shape.c" -o "$wpt_stage/shape.o"
cat >"$wpt_stage/ports.cpp" <<'EOF'
#include <brotli/decode.h>
#include <brotli/encode.h>
#include <cstring>
extern "C" bool check_shaping();
extern "C" bool check_client_hello();
extern "C" bool check_unicode();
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
    if (!check_unicode())
        return 5;
    if (!check_client_hello())
        return 6;
    return check_shaping() ? 0 : 7;
}
EOF
run_job /usr/bin/clang++ --target="$target" --sysroot="$sysroot" -std=c++20 -march=armv8-a \
    -nostdinc++ -isystem "$headers" -isystem "$headers/aarch64-alpine-linux-musl" -I"$ports/include" \
    -fPIE -fno-exceptions -fno-rtti -c "$wpt_stage/ports.cpp" -o "$wpt_stage/ports.o"
export CARGO_TARGET_DIR="$wpt_stage/cargo" CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
export RUSTFLAGS="--remap-path-prefix=$PWD=. --remap-path-prefix=$wpt_stage=/mnt -Cpanic=abort"
run_job cargo build --offline --locked --target "$target" -j "$CPU_SLOT_COUNT" -p tls-client --example arm64_tls
tls=$CARGO_TARGET_DIR/$target/debug/examples/libarm64_tls.a
check_arm64_object "$tls"
sha256sum "$tls" "$patches/normalization.rs" "$patches/casing.rs" "$patches/greek.rs"
run_job /usr/bin/ld.lld -m aarch64elf -static -pie -z max-page-size=16384 --gc-sections \
    -o "$wpt_stage/ports" "$lib/rcrt1.o" "$lib/crti.o" "$wpt_stage/ports.o" "$wpt_stage/shape.o" \
    "$ports"/lib/*.a "$tls" \
    "$lib/libstdc++.a" "$lib/libc.a" "$lib/libcrabc-builtins.a" "$wpt_stage/unwind/libcrabc-unwind.a" "$lib/crtn.o"
require_static_pie "$wpt_stage/ports" "$wpt_stage" aarch64
llvm-nm -j --defined-only "$wpt_stage/ports" >"$wpt_stage/symbols"
for symbol in check_client_hello check_unicode FT_New_Memory_Face hb_shape; do
    rg -qx "$symbol" "$wpt_stage/symbols" || fail "missing $symbol"
done
if rg '^(EVP_|OPENSSL_|OSSL_|SSL_CTX_|u_init_[0-9]|icudt[0-9])' "$wpt_stage/symbols"; then
    fail 'unexpected OpenSSL or ICU4C symbol in ARM64 probe'
fi
sha256sum "$wpt_stage/ports"
