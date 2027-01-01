#!/bin/sh
set -eu
: "${root:?}" "${patches:?}" "${variant:?}"
: "${wpt_stage:?}" "${lib:?}" "${headers:?}" "${target:?}" "${sysroot:?}"
: "${ARM64_LINUX_HEADERS:?set ARM64_LINUX_HEADERS to Alpine aarch64 linux-headers-7.0.0-r1.apk}"
cp "$ARM64_LINUX_HEADERS" "$wpt_stage/linux.apk"
printf '%s  %s\n' d61656e81116040ebac0bc8d9046a3ba97f01a00ee085809103576e8a437468f "$wpt_stage/linux.apk" | sha256sum -c -
mkdir "$wpt_stage/uapi"
run_job tar -xzf "$wpt_stage/linux.apk" -C "$wpt_stage/uapi" usr/include
stage=$wpt_stage/vcpkg
mkdir -p "$stage/triplets"
jaq -ef "$patches/ports.jaq" "$root/vcpkg.json" >"$stage/all.json"
if [ "$variant" = arm64-gc ]; then
    jaq -e '.dependencies |= map(select(. == "simdutf" or . == "zmij")) |
        select((.dependencies | sort) == ["simdutf","zmij"])' "$stage/all.json" >"$stage/vcpkg.json"
else
    jaq -e '.dependencies |= map(
            if type=="object" and .name=="harfbuzz" and .platform=="linux | bsd | windows"
                then select((.features|sort)==["freetype","icu"]) | .features -= ["icu"]
            elif type=="object" and .name=="skia" and .platform=="linux | bsd"
                then select(."default-features" == false) | .features -= ["harfbuzz","icu"]
                else select(.=="brotli" or .=="simdutf" or .=="zlib" or .=="zmij") end) |
        select((.dependencies | map(if type=="object" then .name else . end) | sort)
            == ["brotli","harfbuzz","simdutf","skia","zlib","zmij"])' "$stage/all.json" >"$stage/vcpkg.json"
fi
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
set(CMAKE_C_FLAGS_INIT "--target=$target --sysroot=$sandbox/sysroot -idirafter $sandbox/uapi/usr/include -fPIC")
set(CMAKE_ASM_FLAGS_INIT "--target=$target --sysroot=$sandbox/sysroot")
set(CMAKE_CXX_FLAGS_INIT "--target=$target --sysroot=$sandbox/sysroot -idirafter $sandbox/uapi/usr/include -fPIC -nostdinc++ -isystem $cross_headers -isystem $cross_headers/aarch64-alpine-linux-musl")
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
donor=$root/Build/release/lib/libcompositorservice.a
llvm-ar t "$donor" >"$wpt_stage/donor.members"
IFS= read -r member <"$wpt_stage/donor.members"
llvm-ar p "$donor" "$member" >"$wpt_stage/amd64.o"
llvm-readelf -h "$wpt_stage/amd64.o" >"$wpt_stage/amd64.header"
rg -q 'Machine: +Advanced Micro Devices X86-64$' "$wpt_stage/amd64.header" || fail 'expected an amd64 control'
mixed=$wpt_stage/mixed.a
llvm-ar cr "$mixed" "$wpt_stage/cxx.o" "$wpt_stage/amd64.o"
if (check_arm64_object "$mixed") 2>"$wpt_stage/rejected"; then
    fail 'accepted an amd64 donor object alongside ARM64'
fi
rg -Fx "ARM64 cross-build: expected only ARM64 objects in $mixed" "$wpt_stage/rejected" >/dev/null || fail 'unexpected mixed archive failure'
printf 'Rejected mixed ARM64 and amd64 archive (%s)\n' "$member"
if [ "$variant" = arm64-page ]; then
    return
fi
if [ "$variant" = arm64-gc ]; then
    . "$patches/arm64_gc.sh"
    return
fi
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
    -I"$ports/include" -I"$ports/include/freetype2" -ffile-prefix-map="$wpt_stage"=. \
    -fPIE -c "$wpt_stage/shape.c" -o "$wpt_stage/shape.o"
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

#include "include/core/SkCanvas.h"
#include "include/core/SkPaint.h"
#include "include/core/SkPixmap.h"
#include "include/core/SkSurface.h"

static bool check_raster() {
    auto surface = SkSurfaces::Raster(SkImageInfo::MakeN32Premul(4, 4));
    if (!surface)
        return false;
    auto canvas = surface->getCanvas();
    canvas->clear(SK_ColorBLUE);
    SkPaint paint;
    paint.setColor(SK_ColorRED);
    canvas->drawRect(SkRect::MakeXYWH(1, 1, 2, 2), paint);
    SkPixmap pixels;
    if (!surface->peekPixels(&pixels))
        return false;
    for (int y = 0; y < 4; ++y) {
        for (int x = 0; x < 4; ++x) {
            auto center = x >= 1 && x < 3 && y >= 1 && y < 3;
            if (pixels.getColor(x, y) != (center ? SK_ColorRED : SK_ColorBLUE))
                return false;
        }
    }
    return true;
}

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
    if (!check_shaping())
        return 7;
    return check_raster() ? 0 : 8;
}
EOF
run_job /usr/bin/clang++ --target="$target" --sysroot="$sysroot" -std=c++20 -march=armv8-a \
    -nostdinc++ -isystem "$headers" -isystem "$headers/aarch64-alpine-linux-musl" -I"$ports/include" \
    -I"$ports/include/skia" -ffile-prefix-map="$wpt_stage"=. -fPIE -fno-exceptions -fno-rtti \
    -c "$wpt_stage/ports.cpp" -o "$wpt_stage/ports.o"
check_arm64_object "$wpt_stage/shape.o"
check_arm64_object "$wpt_stage/ports.o"
export CARGO_TARGET_DIR="$wpt_stage/cargo" CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
export RUSTFLAGS="--remap-path-prefix=$PWD=. --remap-path-prefix=$wpt_stage=/mnt -Cpanic=abort"
run_job cargo build --offline --locked --target "$target" -j "$CPU_SLOT_COUNT" -p tls-client --example arm64_tls
tls=$CARGO_TARGET_DIR/$target/debug/examples/libarm64_tls.a
check_arm64_object "$tls"
sha256sum "$tls" "$patches/normalization.rs" "$patches/casing.rs" "$patches/greek.rs"
run_job /usr/bin/ld.lld -m aarch64elf -static -pie -z max-page-size=16384 --gc-sections \
    -o "$wpt_stage/arm64-ports" "$lib/rcrt1.o" "$lib/crti.o" "$wpt_stage/ports.o" "$wpt_stage/shape.o" \
    "$ports"/lib/*.a "$tls" \
    "$lib/libstdc++.a" "$lib/libc.a" "$lib/libcrabc-builtins.a" "$wpt_stage/unwind/libcrabc-unwind.a" "$lib/crtn.o"
require_static_pie "$wpt_stage/arm64-ports" "$wpt_stage" aarch64
llvm-nm -j --defined-only "$wpt_stage/arm64-ports" >"$wpt_stage/symbols"
for symbol in check_client_hello check_unicode FT_New_Memory_Face hb_shape _ZN8SkCanvas8drawRectERK6SkRectRK7SkPaint; do
    rg -qx "$symbol" "$wpt_stage/symbols" || fail "missing $symbol"
done
if rg '^(EVP_|OPENSSL_|OSSL_|SSL_CTX_|u_init_[0-9]|icudt[0-9])' "$wpt_stage/symbols"; then
    fail 'unexpected OpenSSL or ICU4C symbol in ARM64 probe'
fi
if rg -aFq "$wpt_stage" "$wpt_stage/arm64-ports"; then
    fail 'ARM64 probe retained its temporary build path'
fi
sha256sum "$wpt_stage/arm64-ports"
