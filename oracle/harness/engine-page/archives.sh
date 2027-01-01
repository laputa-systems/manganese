#!/bin/sh
# Run by replay.sh in the patched checkout.
set -eu
stage=$1
out=$2
patches=$3
python=$4
probe=$5
triple=$6
march=$7
deps="$PWD/Build/release-deps/x64-linux-dynamic"
build="$PWD/Build/release"
host=x86_64-unknown-linux-musl
ports="$stage/vcpkg/ports/x64-linux"
if [ "$triple" = aarch64-unknown-linux-musl ]; then
    ports=$stage/arm64-linux
    export CC_aarch64_unknown_linux_musl=/usr/bin/clang AR_aarch64_unknown_linux_musl=/usr/bin/llvm-ar
    export CXX_aarch64_unknown_linux_musl=/usr/bin/clang++
    export CFLAGS_aarch64_unknown_linux_musl="--target=$triple --sysroot=$stage/sysroot -idirafter $stage/uapi/usr/include -march=armv8-a"
    headers=$stage/sysroot/usr/include/c++/15.2.0
    export CXXFLAGS_aarch64_unknown_linux_musl="$CFLAGS_aarch64_unknown_linux_musl -nostdinc++ -isystem $headers -isystem $headers/aarch64-alpine-linux-musl"
    export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_RUSTFLAGS="-Dwarnings --force-warn=deprecated -Csymbol-mangling-version=v0 -Cforce-frame-pointers=yes --remap-path-prefix=$PWD=/ladybird --remap-path-prefix=$stage=/mnt --remap-path-prefix=$out=/page"
fi

export CC_x86_64_unknown_linux_musl=/usr/bin/clang CXX_x86_64_unknown_linux_musl=/usr/bin/clang++
export AR_x86_64_unknown_linux_musl=/usr/bin/llvm-ar
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS="-Dwarnings --force-warn=deprecated -Csymbol-mangling-version=v0 -Ctarget-cpu=x86-64-v2 -Cforce-frame-pointers=yes"
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=/usr/bin/clang
export LADYBIRD_LINKS_AK=1 LADYBIRD_PYTHON="$python/python3.13" LADYBIRD_STATIC_FLY_STRINGS="$build/AK/Utf16StaticFlyStrings.rs"
export LLVM_LIBC_INCLUDE_DIR="$deps/include/llvm-libc"
bindings="$build/Libraries/LibWeb/Bindings"
awk 'NR > 1 && $1 ~ /[.]idl$/ { print $1 }' "$bindings/LibWebBindings.d" >"$stage/idl"
interfaces=$(wc -l <"$stage/idl")
test "$interfaces" -eq 788 || { echo 'unexpected LibWeb IDL input count' >&2; exit 1; }
"$LADYBIRD_PYTHON" -B Meta/Generators/generate_libweb_bindings.py -o "$stage/bindings" \
    --common-output-path "$stage/common" "@$stage/idl"
for header in Forward.h IntrinsicDefinitions.h; do cmp "$bindings/$header" "$stage/bindings/$header"; done
if ! cmp -s "$stage/bindings/RustBindings.rs" "$out/RustBindings.rs"; then
    mv "$stage/bindings/RustBindings.rs" "$out/RustBindings.rs"
fi
export LIBWEB_RUST_BINDINGS="$out/RustBindings.rs"
web="$PWD/Libraries/LibWeb"
env -u LADYBIRD_LINKS_AK CARGO_BUILD_FINGERPRINT=content cargo run -Zchecksum-freshness --release --locked --offline \
    --target=x86_64-unknown-linux-musl --target-dir "$out/style-cargo" -p ua_stylesheet_compiler -- \
    "$web/CSS/Default.css" "$web/CSS/QuirksMode.css" "$web/MathML/Default.css" "$web/SVG/Default.css" "$stage/ua.rs"
if ! cmp -s "$stage/ua.rs" "$out/ua.rs"; then mv "$stage/ua.rs" "$out/ua.rs"; fi
export LIBWEB_PREPARSED_UA_STYLESHEETS="$out/ua.rs"
clang -Wall -Wextra -Werror -fPIE -std=c11 -c "$probe/standalone-random.c" -o "$out/url-test-random.o"
env -u LADYBIRD_LINKS_AK CARGO_BUILD_FINGERPRINT=content \
    CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS="$CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS -Clink-arg=$out/url-test-random.o" \
    cargo test -Zchecksum-freshness --release --lib --locked --offline \
    --target=x86_64-unknown-linux-musl --target-dir "$out/style-cargo" -p liburl_rust

CARGO_BUILD_FINGERPRINT=content cargo build -Zchecksum-freshness --release --lib --locked --offline \
    --message-format=json-render-diagnostics --target="$triple" \
    --target-dir "$out/static-cargo" --no-default-features \
    -p compositor_core -p libcompositing_rust -p libfetch_rust -p libgc_rust -p libgc_api_test -p libgfx_rust -p libhttp_rust \
    -p libipc_rust -p libregex_rust -p libtextcodec_rust -p libunicode_rust -p liburl_rust -p libwebcommon_rust \
    -p libxml_rust -p libweb_bindings_rust -p libweb_rust_ffi_headers \
    --features=allocator,libhttp_rust/cpp,libfetch_rust/cpp,libipc_rust/cpp_transport >"$stage/artifacts"

jaq -ne -f "$patches/interpreter.jaq" "$stage/artifacts" >/dev/null || {
    echo 'expected only the Wasm interpreter' >&2
    exit 1
}
sh "$patches/css-headers.sh" "$stage" "$python"
TMPDIR="$stage" sh "$probe/build.sh" "$PWD" --static-page
# The host Ninja graph describes the donor inputs for both targets.
"$PWD/Build/ninja/usr/lib/ninja-build/bin/ninja" -C "$build" -t inputs LibWeb compositorservice \
    "cargo/build/$host/release/libcompositor_core.a" >"$stage/inputs"
rg '[.]cpp[.]o$' "$stage/inputs" >"$stage/cpp"
rg "^cargo/[^/]+/$host/release/[^/]+[.]a$" "$stage/inputs" >"$stage/archives"
cpp_count=$(wc -l <"$stage/cpp")
archive_count=$(wc -l <"$stage/archives")
if [ "$cpp_count" -ne 961 ] || [ "$archive_count" -ne 14 ]; then
    echo 'unexpected static page link inputs' >&2
    exit 1
fi
while IFS= read -r object; do
    case "$object" in
        Tests/*|Libraries/LibTest/*) echo "test in page link: $object" >&2; exit 1 ;;
        */LibGfx.dir/ImageFormats/JPEGWriter.cpp.o) continue ;;
        */LibUnicode.dir/IDNA.cpp.o|*/LibUnicode.dir/Bidi.cpp.o) continue ;;
        */LibCrypto.dir/Authentication/HMAC.cpp.o|*/LibCrypto.dir/Hash/Hash.cpp.o|*/LibCrypto.dir/OpenSSLRandom.cpp.o) continue ;;
        */LibWebCommon.dir/HTML/RendererSeed.cpp.o) continue ;;
        */LibRequests/*/Request.cpp.o) ;;
        */LibRequests/*|*/RequestServer/*) continue ;;
        */LibCamera/*|*/WebRTCClient/*|*/MediaCapture/CameraVideoSource.cpp.o) continue ;;
        */Compositor/CompositorWebContentClientEndpoint.cpp.o|*/Compositor/RenderClockClientEndpoint.cpp.o|*/Compositor/RenderClockServerEndpoint.cpp.o) continue ;;
        */Page/InputTraceCodecs.cpp.o|*/MediaCapture/MediaStream.cpp.o) continue ;;
        */SkiaVulkanMemoryAllocator.cpp.o|*/VulkanContext.cpp.o|*/VulkanImage.cpp.o|*/ImportedYCbCrVulkanImage.cpp.o|*/GlobalFontConfig.cpp.o) continue ;;
    esac
    printf '%s\n' "$object"
done <"$stage/cpp" >"$stage/page-objects"
jaq -er --arg march "$march" --arg root "$PWD" --arg ports "$ports" --rawfile page "$stage/page-objects" -f "$patches/objects.jaq" \
    "$build/compile_commands.json" >"$stage/units"
units=$(wc -l <"$stage/units")
test "$units" -eq 945 || { echo 'unexpected CPU, LibWeb or test objects' >&2; exit 1; }
awk 'FNR == NR { selected[$1] = 1; next }
    !($1 in selected) { print "missing page or CSS object", $1; lost++ }
    END { if (lost) exit 1 }' "$stage/units" "$stage/css-objects" "$stage/page-objects" >&2
while IFS="$(printf '\t')" read -r object source flags; do
    mkdir -p "$stage/objects/${object%/*}"
    target="$stage/objects/$object"
    printf '%s\n' "$flags" -ffunction-sections -fdata-sections -c "$source" -o "$target" >"$target.rsp"
    printf '@%s\000' "$target.rsp"
done <"$stage/units" >"$stage/commands"
xargs -0 -n 1 -P "$CPU_SLOT_COUNT" /usr/bin/clang++ <"$stage/commands"

input() {
    test -f "$1" || { echo "missing $1" >&2; exit 1; }
    printf '%s\n' "$1"
}

rg '^(Tests/LibGC|Libraries/LibTest)/' "$stage/units" >"$stage/gc-units"
test_count=$(wc -l <"$stage/gc-units")
test "$test_count" -eq 23 || { echo 'unexpected LibGC test inputs' >&2; exit 1; }
{
    while IFS="$(printf '\t')" read -r object _; do
        input "$stage/objects/$object"
    done <"$stage/gc-units"
    input "$out/static-cargo/$triple/release/liblibgc_api_test.a"
} >"$stage/gc.rsp"
{
    input "$stage/libweb-static/libweb-probe.a"
    printf '%s\n' --start-lib
    while IFS= read -r object; do
        input "$stage/objects/$object"
    done <"$stage/page-objects"
    printf '%s\n' --end-lib
    while IFS= read -r archive; do
        input "$out/static-cargo/$triple/release/${archive##*/}"
    done <"$stage/archives"
    input "$stage/libnode_icu4x.a"
    for file in "$ports/lib"/*.a; do
        case "$file" in
            */libcrypto.a|*/libssl.a) echo "unexpected OpenSSL archive: $file" >&2; exit 1 ;;
        esac
        input "$file"
    done
    if [ "$triple" = "$host" ]; then
        builtins=$(clang -print-libgcc-file-name)
        input /usr/lib/libstdc++.a
        input "$builtins"
    fi
} >"$stage/page.rsp"
if [ "$triple" = aarch64-unknown-linux-musl ]; then
    wpt_stage=$stage
    fail() {
        echo "ARM64 page: $*" >&2
        exit 1
    }
    # shellcheck source=oracle/harness/engine-page/arm64_objects.sh
    . "$patches/arm64_objects.sh"
    cat "$stage/page.rsp" "$stage/gc.rsp" >"$stage/target-inputs"
    : >"$stage/cpp.rsp"
    while IFS= read -r file; do
        case "$file" in
            --start-lib|--end-lib) ;;
            "$stage"/objects/*.cpp.o) printf '%s\n' "$file" >>"$stage/cpp.rsp" ;;
            *.a) check_arm64_object "$file"; sha256sum "$file" ;;
            *) fail "unexpected link input $file" ;;
        esac
    done <"$stage/target-inputs"
    LC_ALL=C sort -u "$stage/cpp.rsp" >"$stage/distinct"
    test "$(wc -l <"$stage/cpp.rsp")" -eq "$units" &&
        test "$(wc -l <"$stage/distinct")" -eq "$units" || fail 'incomplete or duplicate C++ object list'
    llvm-ar qc "$stage/page.a" "@$stage/cpp.rsp"
    check_arm64_object "$stage/page.a"
    check_arm64_object "$stage/libweb-static/lifetime.o"
    sha256sum "$stage/page.a" "$stage/libweb-static/lifetime.o"
    echo "ARM64 page objects verified"
fi
