#!/bin/sh
# Build one experimental LibWeb variant in a disposable overlay.
set -eu
. oracle/harness/wpt/linux/jobs.sh

fail() {
    echo "local LibWeb: $*" >&2
    exit 1
}

runtime=musl
case "$#:${1:-}" in
    0:) variant=pixels ;;
    1:--requests) variant=requests ;;
    1:--static|1:--static-dev) variant=static ;;
    1:--static-crabc) variant=static; runtime=crabc ;;
    1:--static-crabc-browser) variant=static; runtime=crabc-browser ;;
    1:--check-arm64-runtime) variant=arm64-runtime ;;
    1:--check-arm64-services) variant=arm64-services ;;
    1:--check-arm64-sandbox) variant=arm64-sandbox ;;
    1:--check-arm64-ports) variant=arm64-ports ;;
    1:--check-arm64-gc) variant=arm64-gc ;;
    1:--check-arm64-geometry) variant=arm64-geometry ;;
    1:--check-arm64-page|1:--static-arm64-browser) variant=static; runtime=arm64-page ;;
    1:-h|1:--help)
        echo 'With no arguments build local recording, replay, page services and single-thread collection.'
        echo 'Use --requests to build only the cookie site change.'
        echo 'Set LADYBIRD_ROOT to the system allocator pin, PROBE to tools/libweb-probe'
        echo 'and TMPDIR to an absolute checkout scratch directory. Shared outputs go in libweb-variant.'
        echo "Use --static with TMPDIR=$PWD/.work/tmp to link and test engine-static/page/manganese."
        echo 'For static builds set NODE_BUILD to the node-build checkout with its pinned amd64 ICU4X archive.'
        echo 'This checks the Vanadium pin and source. Use --static-dev to test local Vanadium changes.'
        echo 'Use --static-crabc with CRABC_STATIC and XSH_SOURCE to also test the Crabc interpreter.'
        echo 'Use --static-crabc-browser with the newer Crabc archive to also link the browser.'
        echo 'Use --check-arm64-runtime with CRABC_STATIC pointing to the ARM64 archive from'
        echo 'release-68c0a7d5c889d92267567d6aec0bfbe660ef5e1c. Check the target runtime and'
        echo 'C++ inputs with ARM64_LIBSTDCXX set to the pinned libstdc++-dev APK. Run the'
        echo 'static C++ probe over SSH in the ARM64 Linux VM on Sentry macOS. Cross-builds run'
        echo 'offline on Threadripper. Leave SSH available to the outer command.'
        echo 'For --check-arm64-services or --check-arm64-sandbox add XSH_SOURCE to the runtime inputs.'
        echo 'For --check-arm64-sandbox set FONT_MATCH_ASSETS to the absolute frozen font asset directory.'
        echo 'For --check-arm64-ports or --check-arm64-gc set LADYBIRD_ROOT and ARM64_LINUX_HEADERS to the'
        echo 'system allocator checkout and Alpine linux-headers-7.0.0-r1.apk. Cache the locked'
        echo 'Cargo inputs and pinned vcpkg downloads before running the offline build.'
        echo 'Check ports with Brotli, zlib, simdutf, zmij, shaping, Skia, ICU4X and Rustls/Graviola.'
        echo 'The GC check builds TestLibGC and verifies the full and small-cage suites in the guest.'
        echo 'For --check-arm64-geometry use the release-9e3b3d6c ARM64 archive, ARM64_LIBSTDCXX,'
        echo 'LADYBIRD_ROOT and the Aurora 7.4.0-aurora26 payload in AURORA_KERNEL_DIST.'
        echo 'The same probe runs in 4 KiB and 16 KiB Linux guests on Sentry macOS.'
        echo 'Use --check-arm64-page with the ports inputs, PROBE and the ARM64 NODE_BUILD archive.'
        echo 'Use --static-arm64-browser with the same inputs and XSH_SOURCE to continue to the'
        echo 'offline Crabc browser link. The ARM64 browser is not executed on this host.'
        echo 'This offline preflight checks the page objects on Threadripper without running target code.'
        echo 'Ctrl-C stops the build group (130). Allow cleanup. Further interrupts during cleanup are ignored.'
        echo 'Rerun the command. Cached compiler and port outputs can be reused.'
        exit 0 ;;
    *) fail 'Try --help.' ;;
esac
host=$(hostname)
test "$host" = threadripper || fail 'requires Threadripper'
: "${CPU_SLOT_COUNT:?use agent-admit and cpu-slot}"
: "${TMPDIR:?set TMPDIR to a dedicated checkout scratch directory}"
case $TMPDIR in /*/.work/tmp|*/.work/tmp/*) ;; *) fail 'expected checkout scratch directory' ;; esac
scratch=$(cd -P "$TMPDIR" && pwd)
test "$scratch" = "$TMPDIR" || fail 'use a physical TMPDIR'
project=$PWD
patches="$project/oracle/harness/engine-page"
if [ "$variant" = arm64-geometry ]; then
    : "${LADYBIRD_ROOT:?}" "${AURORA_KERNEL_DIST:?}"
    root=$LADYBIRD_ROOT
fi
if [ "$variant" = arm64-runtime ] || [ "$variant" = arm64-geometry ] ||
    [ "$variant" = arm64-services ] || [ "$variant" = arm64-sandbox ]; then
    test "$scratch" = "$project/.work/tmp" || fail 'use this checkout for the ARM64 check'
    . "$patches/arm64_sentry.sh"
    exit 0
fi
: "${LADYBIRD_ROOT:?build with ladybird.sh --system-allocator first}"
if [ "$variant" = static ]; then
    static_mode=$1
    if [ "$static_mode" = --static-arm64-browser ]; then
        : "${XSH_SOURCE:?set XSH_SOURCE to the XSH checkout containing the pinned linker}"
    fi
    . oracle/harness/engine-js/static.sh
    test "$TMPDIR" = "$project/.work/tmp" || fail 'use this checkout for a static build'
    : "${NODE_BUILD:?set NODE_BUILD to node-build with the pinned target ICU4X producer}"
    node_build=$(realpath "$NODE_BUILD")
    host_path=$PATH
    host_cargo=${CARGO_HOME:-$HOME/.cargo}
    channel=$(jaq -er --from toml '.toolchain.channel' rust-toolchain.toml)
fi
if [ "$variant" != requests ] && [ "$variant" != arm64-ports ] && [ "$variant" != arm64-gc ]; then
    : "${PROBE:?set PROBE to the Vanadium facade directory}"
    probe=$(realpath "$PROBE")
    source=$(realpath "$probe/local.rs")
    navigation=$(realpath "$PROBE/navigation.rs")
    services=$(realpath "$PROBE/services.rs")
fi
if [ "$variant" = static ]; then
    engine=$(git -C "$probe" rev-parse --show-toplevel)
    test "$probe" = "$engine/tools/libweb-probe" || fail 'expected tools/libweb-probe under the Vanadium checkout'
    revision=$(git -C "$engine" rev-parse HEAD)
    changes=$(git -C "$engine" status --porcelain --untracked-files=all -- tools/libweb-probe crates/web-protocol)
    expected=$(cat "$patches/vanadium.rev")
    if [ "$static_mode" = --static-dev ]; then
        echo "Unqualified development build from Vanadium $revision" >&2
        if [ -n "$changes" ]; then printf '%s\n' "$changes" >&2; fi
    elif [ "$revision" != "$expected" ] || [ -n "$changes" ]; then
        fail "expected clean Vanadium $expected for --static"
    fi
    export PROBE="$probe"
fi
pin=$(cat oracle/harness/wpt/ladybird.rev)
cd -P "$LADYBIRD_ROOT"
case $PWD in /*/.work/tmp/*) ;; *) fail 'expected a scratch checkout' ;; esac
case $TMPDIR/ in "$PWD"/*) fail 'place the scratch directory outside Ladybird' ;; esac
lock_donor .
revision=$(git rev-parse HEAD)
changes=$(git status --porcelain)
build=$(cat Build/release/COMMIT)
if [ "$revision" != "$pin" ] || [ "$build" != "$pin" ] || [ -n "$changes" ]; then
    fail "expected clean Ladybird $pin"
fi
rg -qx 'ENABLE_LADYBIRD_ALLOCATOR:BOOL=OFF' Build/release/CMakeCache.txt || fail 'expected system allocator'
if [ "$variant" = arm64-ports ] || [ "$variant" = arm64-gc ]; then
    test "$scratch" = "$project/.work/tmp" || fail 'use this checkout for the ARM64 check'
    case "$TMPDIR$PWD" in *[!a-zA-Z0-9_./+-]*) fail 'use simple scratch paths' ;; esac
    root=$PWD
    cd "$project"
    . "$patches/arm64_sentry.sh"
    exit 0
fi
if [ "$variant" = static ]; then
    case "$TMPDIR$PWD$probe" in *[!a-zA-Z0-9_./+-]*) fail 'use simple scratch and probe paths' ;; esac
    out="$TMPDIR/engine-static/page"
    if [ "$runtime" = arm64-page ]; then out="$TMPDIR/engine-static/arm64-page"; fi
else
    out="$TMPDIR/libweb-variant"
fi
lock_output "$out"
wpt_stage=$(mktemp -d "$TMPDIR/replay.XXXXXXXX")
if [ "$variant" = static ]; then
    cp "$node_build/rust/icu4x/node-icu4x.h" "$wpt_stage/node-icu4x.h"
    triple=x86_64-unknown-linux-musl
    march=-march=x86-64-v2
    archive_hash=b057250b56dd0786ae8bf2ab9fa15951e9a4afe4f0b9335b68ae3fd570db446d
    if [ "$runtime" = arm64-page ]; then
        triple=aarch64-unknown-linux-musl
        march=-march=armv8-a
        archive_hash=86d186527a6cf0ecc4219afa4c19f3278873d6687abfdf09adb26cdf6f4340a6
    fi
    cp "$node_build/build/$triple/icu4x/libnode_icu4x.a" "$wpt_stage/libnode_icu4x.a"
    printf '%s  %s\n' 64be4577e8a73cae0f4c8652b6432b11dd326da26344235205ffd691a48c21d0 "$wpt_stage/node-icu4x.h" \
        "$archive_hash" "$wpt_stage/libnode_icu4x.a" | sha256sum -c -
    if [ "$runtime" = arm64-page ]; then
        donor=$PWD
        cd "$project"
        run_job unshare -Urn sh "$patches/arm64_linux.sh" "$wpt_stage" arm64-page "$donor"
        cd "$donor"
    else
        static_ports "$PWD" "$patches/ports.jaq" "$wpt_stage/vcpkg"
    fi
else
    channel=$(jaq -er --from toml '.toolchain.channel' rust-toolchain.toml)
fi
export LADYBIRD_SOURCE_DIR="$PWD" CC=clang CXX=clang++
export CMAKE_BUILD_PARALLEL_LEVEL="$CPU_SLOT_COUNT" CARGO_BUILD_JOBS="$CPU_SLOT_COUNT"
export VCPKG_ROOT="$PWD/Build/vcpkg" VCPKG_DOWNLOADS="$PWD/Build/downloads"
export XDG_CACHE_HOME="$PWD/Build/caches" CARGO_HOME="$PWD/Build/caches/cargo"
export PYTHONPYCACHEPREFIX="$PWD/Build/caches/pycache" PYTHONDONTWRITEBYTECODE=1
unset CARGO_TARGET_DIR
deps="$PWD/Build/release-deps/x64-linux-dynamic"
export LD_LIBRARY_PATH="$deps/lib:/usr/lib/qt6/lib"
export PKG_CONFIG_PATH="$deps/lib/pkgconfig:$deps/share/pkgconfig:/usr/lib/pkgconfig:/usr/share/pkgconfig"
export RUSTUP_TOOLCHAIN="$channel-x86_64-unknown-linux-musl"
bin="$HOME/.rustup/toolchains/$RUSTUP_TOOLCHAIN/bin"
python="$HOME/.local/share/uv/python/cpython-3.13-linux-x86_64-musl/bin"
export PATH="$bin:$python:$PWD/Build/ninja/usr/lib/ninja-build/bin:$PATH"
set -- /usr/include/c++/*/x86_64-alpine-linux-musl
if [ "$#" != 1 ] || [ ! -d "$1" ]; then fail 'expected one Alpine C++ target include directory'; fi

root="$wpt_stage/copy"
wpt_overlay_work="$wpt_stage/work"
site=Libraries/LibWeb/Fetch/Fetching/ClientContextSnapshots.cpp
mkdir -p "$root/${site%/*}" "$wpt_overlay_work"
patch -s --batch --forward -F0 -o "$root/$site" "$site" <"$patches/cookie-site.patch"
if [ "$variant" != requests ]; then
    pool=Libraries/LibGC/Rust/src/block_pool.rs
    mkdir -p "$root/${pool%/*}"
    patch -s --batch --forward -F0 -o "$root/$pool" "$pool" <"$patches/decommit.patch"
    queue=Libraries/LibWeb/Platform/ThreadPoolWork.h
    mkdir -p "$root/${queue%/*}"
    patch -s --batch --forward -F0 -o "$root/$queue" "$queue" <"$patches/queue.patch"
    paint=Libraries/LibWeb/Rust/src/painting
    mkdir -p "$root/$paint"
    patch -s --batch --forward -F0 -o "$root/$paint/recording_slot.rs" "$paint/recording_slot.rs" <"$patches/record.patch"
    cat "$paint/rasterize.rs" "$source" >"$root/$paint/rasterize.rs"
    commands=Libraries/LibCompositing/Rust/src/display_list/canvas_2d_replay.rs
    mkdir -p "$root/${commands%/*}"
    cat "$commands" "$probe/canvas-surfaces.rs" >"$root/$commands"
    sha256sum "$probe/canvas-surfaces.rs"
    scripts=Libraries/LibWeb/Bindings/Rust/src/html/running_scripts.rs
    mkdir -p "$root/${scripts%/*}"
    cat "$scripts" "$navigation" >"$root/$scripts"
    bindings=Libraries/LibWeb/Bindings/Rust/src
    mkdir -p "$root/$bindings/service_worker" "$root/$bindings/dom" "$root/$bindings/bindings"
    for file in html/storage.rs html/window.rs html/location.rs dom/document.rs bindings/platform_object.rs; do
        cp "$bindings/$file" "$root/$bindings/$file"
    done
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/services.patch"
    cat "$services" >>"$root/$bindings/html/storage.rs"
    sha256sum "$source" "$navigation" "$services" "$patches/record.patch" "$patches/services.patch" "$patches/queue.patch" "$patches/decommit.patch"
fi
if [ "$variant" = static ]; then
    # The direct host was built for Threadripper. The VM and other desktops need the donor's portable baseline.
    mkdir -p "$root/Build/release"
    flags=$march
    if [ "$runtime" = arm64-page ]; then
        sysroot=$wpt_stage/sysroot
        headers=$sysroot/usr/include/c++/15.2.0
        flags="$flags --target=$triple --sysroot=$sysroot -nostdinc++ -isystem $headers -isystem $headers/aarch64-alpine-linux-musl"
        flags="$flags -idirafter $wpt_stage/uapi/usr/include -ffile-prefix-map=$PWD=/ladybird -ffile-prefix-map=$wpt_stage=/mnt"
    fi
    # The flags variable belongs to jaq.
    # shellcheck disable=SC2016
    jaq -e --arg flags "$flags" 'map(.command |= (split(" -march=native ") | join(" " + $flags + " ")))' \
        Build/release/compile_commands.json >"$root/Build/release/compile_commands.json"
    audio=Libraries/LibWeb/WebAudio/Rust/src
    mkdir -p "$root/$audio/rendering" "$root/$bindings/web_audio"
    for file in "$audio/control_thread.rs" "$audio/rendering/offline_audio_renderer.rs" "$bindings/web_audio/script_processor_node.rs"; do
        cp "$file" "$root/$file"
    done
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/offline-audio.patch"
    sha256sum "$patches/offline-audio.patch"
    mixer="$audio/rendering/realtime_audio_renderer.rs"
    cp "$mixer" "$root/$mixer"
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/realtime-audio.patch"
    cat "$probe/audio.rs" >>"$root/$mixer"
    sha256sum "$patches/realtime-audio.patch" "$probe/audio.rs"
    cp "$bindings/web_audio/base_audio_context.rs" "$patches/local-audio.rs" \
        "$project/crates/audio-dsp/src/resample.rs" "$root/$bindings/web_audio/"
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/decode-audio.patch"
    sha256sum "$patches/decode-audio.patch" "$patches/local-audio.rs" "$project/crates/audio-dsp/src/resample.rs"
    mkdir -p "$root/$bindings/web_locks"
    for file in lock_table.rs lock_manager.rs; do
        cp "$bindings/web_locks/$file" "$root/$bindings/web_locks/$file"
    done
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/locks-binding.patch"
    cat "$probe/web-locks.rs" >>"$root/$bindings/web_locks/lock_table.rs"
    sha256sum "$probe/web-locks.rs" "$patches/locks-binding.patch"
    keys=Libraries/LibWeb/Rust/src/html/key_input.rs
    mkdir -p "$root/${keys%/*}"
    cat "$keys" "$probe/keyboard.rs" >"$root/$keys"
    sha256sum "$probe/keyboard.rs"
    images="$bindings/html"
    cp "$images/navigator_mixins.rs" "$root/$images/"
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/navigator.patch"
    sha256sum "$patches/navigator.patch"
    cat "$images/decoded_image_data.rs" "$probe/local-image.rs" >"$root/$images/decoded_image_data.rs"
    cp "$images/shared_resource_request.rs" "$root/$images/"
    mkdir -p "$root/Libraries/LibWeb/HTML"
    cp Libraries/LibWeb/HTML/SharedResourceRequest.cpp "$root/Libraries/LibWeb/HTML/"
    cp Libraries/LibWeb/Rust/src/html/bitmap_image.rs "$root/${keys%/*}/"
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/image.patch"
    sha256sum "$probe/local-image.rs" "$patches/image.patch"
    canvas="$bindings/canvas_2d"
    surface=Services/Compositor/Rust/src/surfaces/painting_surface.rs
    mkdir -p "$root/$canvas" "$root/${surface%/*}"
    cat "$surface" "$probe/canvas-register.rs" >"$root/$surface"
    cat "$canvas/host.rs" "$probe/canvas-transport.rs" >"$root/$canvas/host.rs"
    cp "$canvas/canvas.rs" "$canvas/context.rs" "$root/$canvas/"
    cp "$images/canvas_bitmap.rs" "$root/$images/"
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/canvas.patch"
    sha256sum "$probe/canvas-register.rs" "$probe/canvas-transport.rs" "$patches/canvas.patch"
    cp "$images/offscreen_canvas.rs" "$root/$images/"
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/jpeg.patch"
    sha256sum "$patches/jpeg.patch"
    js=Libraries/LibJS/Rust/src
    for file in runtime/string_prototype.rs runtime/bound_function.rs runtime/data_view_prototype.rs \
        runtime/array_prototype.rs runtime/json_object.rs runtime/math_object.rs \
        interpreter/slow_paths/mod.rs interpreter/vm.rs; do
        mkdir -p "$root/$js/${file%/*}"
        cp "$js/$file" "$root/$js/$file"
    done
    patch -s --batch --forward -F0 -d "$root/$js" -p1 <"$patches/../engine-closure/no-js-jit.patch"
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/../engine-js/text-imports.patch"
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/../engine-js/view-extents.patch"
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/../engine-js/large-arrays.patch"
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/../engine-js/hypot.patch"
    dom=Libraries/LibWeb/Rust/src/dom
    mkdir -p "$root/$dom"
    sha256sum "$probe/snapshot.rs" "$probe/listener-count.patch"
    cp "$probe/snapshot.rs" "$root/$dom/probe_snapshot.rs"
    cp "$dom/mod.rs" "$dom/event_listeners.rs" "$root/$dom/"
    printf '\nmod probe_snapshot;\n' >>"$root/$dom/mod.rs"
    patch -s --batch --forward -F0 -d "$root" -p1 <"$probe/listener-count.patch"
    projection=Libraries/LibWeb/Rust/src/css/style/pipeline/projection
    mkdir -p "$root/$projection/writer"
    cp "$patches/publication_depth.rs" "$root/$projection/writer/"
    sha256sum "$patches/publication_depth.rs"
    tokenizer=Libraries/LibWeb/HTML/Parser/Rust/src
    for file in "$tokenizer/token.rs" "$tokenizer/token_dump.rs" "$tokenizer/tokenizer.rs" \
        "$tokenizer/parser.rs" "$tokenizer/parser/test_host.rs" "$dom/html_serialization.rs" \
        Libraries/LibWeb/DOM/ProcessingInstruction.idl "$bindings/dom/processing_instruction.rs" "$dom/bindings.rs" \
        "$bindings/ui_events/mouse_event.rs" "$dom/dispatch.rs" "$bindings/html/dom_parser.rs" \
        "$bindings/html/navigable_scrolling/mod.rs" \
        Libraries/LibWeb/Rust/src/css/element_states.rs Libraries/LibWeb/Rust/src/html/radio_button_group.rs \
        Libraries/LibWeb/Rust/src/html/option.rs \
        Libraries/LibWeb/Rust/src/css/style/scope_sheets.rs "$dom/element_steps.rs" Libraries/LibWeb/Rust/src/html/meta.rs \
        Libraries/LibWeb/Rust/src/html/accessibility_testing.rs \
        Libraries/LibWeb/Rust/src/html/parser.rs "$bindings/loader/source_highlighter.rs" \
        "$bindings/page/pointers/legacy_mouse.rs" "$bindings/page/pointers/wheel.rs" \
        Libraries/LibGfx/Rust/src/lib.rs Libraries/LibGfx/Rust/src/typeface.rs \
        Libraries/LibGfx/Rust/src/system_fonts/path_font_provider.rs Libraries/LibGfx/Rust/src/system_fonts/matcher.rs Libraries/LibGfx/Font/Typeface.cpp \
        Libraries/LibGfx/Font/Typeface.h \
        Services/Compositor/FontSkia.cpp Libraries/LibGC/HeapBlock.cpp Services/Compositor/SkiaBackendContext.cpp \
        AK/Rust/src/lib.rs AK/Rust/src/region.rs AK/Random.cpp Libraries/LibURL/Rust/src/origin.rs \
        Libraries/LibURL/Rust/Cargo.toml Libraries/LibURL/Rust/src/lib.rs Libraries/LibURL/Rust/src/url/host.rs \
        Libraries/LibURL/Rust/src/url/scheme.rs Libraries/LibCrypto/Rust/src/lib.rs \
        Libraries/LibCrypto/Rust/Cargo.toml Libraries/LibWebView/Rust/Cargo.toml \
        Libraries/LibCrypto/Rust/src/openssl.rs Libraries/LibCrypto/Rust/src/sys.rs \
        Libraries/LibCrypto/Rust/src/key.rs Libraries/LibCrypto/Rust/src/ml.rs \
        Libraries/LibCrypto/Rust/src/hybrid.rs Libraries/LibCrypto/Rust/src/ec.rs \
        Libraries/LibCrypto/Rust/src/rsa.rs Libraries/LibCrypto/Rust/src/key_info.rs Libraries/LibCrypto/Rust/src/der.rs \
        Libraries/LibJS/Rust/Cargo.toml Libraries/LibJS/Rust/src/unicode.rs \
        Libraries/LibJS/Rust/src/runtime/finalization_registry.rs \
        Libraries/LibJS/Rust/src/random.rs Libraries/LibWeb/Rust/src/crypto/crypto.rs \
        Libraries/LibWeb/Rust/src/css/style/random_bases.rs Libraries/LibWasm/Engine/src/runtime/memory.rs \
        Libraries/LibWeb/HTML/LocalNavigable.cpp Libraries/LibWeb/HTML/EventLoop/EventLoop.cpp \
        Libraries/LibWeb/Rust/src/stage_thread.rs Libraries/LibWeb/Rust/src/layout/host_tables.rs \
        Libraries/LibWeb/Rust/Cargo.toml Libraries/LibWeb/Rust/src/layout/bidi.rs \
        Libraries/LibWeb/Rust/src/layout/text_transform.rs \
        Libraries/LibWeb/Rust/src/render_state.rs Libraries/LibWeb/Rust/src/render_state/document_host.rs \
        Libraries/LibWeb/Rust/src/css/style/engine_calls.rs "$projection/writer.rs" \
        Meta/Generators/libweb_bindings/intrinsics.py Libraries/LibWeb/Internals/Internals.idl \
        Libraries/LibWeb/HTML/Navigator.idl Libraries/LibWeb/HTML/HTMLCanvasElement.idl \
        Libraries/LibWeb/Bindings/Rust/src/html/navigator.rs Libraries/LibWeb/Bindings/Rust/src/html/html_canvas_element.rs \
        Libraries/LibWeb/Bindings/Rust/src/internals/internals.rs Libraries/LibWeb/Bindings/Rust/src/webidl/promise.rs \
        Libraries/LibWeb/Painting/PaintFacts.cpp \
        Libraries/LibWeb/Bindings/Rust/src/media_capture/media_devices.rs Libraries/LibWeb/MediaCapture/MediaDevices.cpp \
        Libraries/LibWasm/Engine/Cargo.toml Libraries/LibWasm/Engine/src/runtime/mod.rs \
        Libraries/LibWasm/Engine/src/runtime/jit.rs Libraries/LibWasm/Engine/src/runtime/suspension.rs \
        Libraries/LibURL/PublicSuffixData.cpp Libraries/LibRequests/Request.cpp Libraries/LibWeb/Fetch/Fetching/AgentFetching.cpp \
        Libraries/LibWeb/Loader/ResourceLoader.cpp Libraries/LibWeb/WebRTC/HelperConnection.cpp \
        Libraries/LibWeb/CSS/Properties.json Libraries/LibWeb/CSS/Parser/Rust/src/css/color_resolution.rs \
        Libraries/LibWeb/CSS/Parser/Rust/src/css/parser/value_parser.rs \
        Libraries/LibWeb/Rust/src/css/computed_value_types.rs Libraries/LibWeb/Rust/src/css/computed_values.rs \
        Libraries/LibWeb/Rust/src/css/computed_value_views.rs Libraries/LibWeb/Rust/src/css/table_group_builder.rs \
        Libraries/LibWeb/Rust/src/layout/block_formatting_context.rs \
        "$bindings/service_worker/messages.rs" "$bindings/service_worker/service_worker.rs" \
        "$bindings/service_worker/client.rs" "$bindings/service_worker/clients.rs" "$bindings/service_worker/service_worker_container.rs" \
        Libraries/LibWeb/WebSockets/WebSocket.cpp Libraries/LibWeb/HTML/WorkerAgentParent.cpp \
        Libraries/LibMediaClient/Rust/src/ffi.rs \
        Libraries/LibWeb/FileAPI/BlobURLStore.cpp Libraries/LibWeb/CSS/StyleSheetImport.cpp \
        Libraries/LibWeb/Page/Page.cpp Libraries/LibWeb/WebRTC/IncomingAudioThread.cpp Libraries/LibCore/EventLoopImplementationUnix.cpp \
        Libraries/LibCore/MimeData.cpp Libraries/LibUnicode/Normalize.cpp Libraries/LibUnicode/Utf16String.cpp \
        Libraries/LibUnicode/CharacterTypes.cpp Libraries/LibUnicode/String.cpp Libraries/LibUnicode/ListFormat.cpp \
        Libraries/LibUnicode/Segmenter.cpp Libraries/LibUnicode/FullwidthMapping.cpp Libraries/LibUnicode/CaseMapping.cpp \
        Libraries/LibUnicode/ICU.cpp Libraries/LibUnicode/Locale.cpp Libraries/LibUnicode/RelativeTimeFormat.cpp \
        Libraries/LibUnicode/UnicodeKeywords.cpp Libraries/LibUnicode/DisplayNames.cpp; do
        mkdir -p "$root/${file%/*}"
        cp "$file" "$root/$file"
    done
    mv "$wpt_stage/node-icu4x.h" "$root/Libraries/LibUnicode/"
    sh "$patches/keyword-values.sh" "$node_build" "$triple" >"$root/Libraries/LibUnicode/keyword-values.h"
    printf '%s  %s\n' 230f29028647bce96d65f3f752ddb4c28957a4d4ede144699fba7439bce21e96 \
        "$root/Libraries/LibUnicode/keyword-values.h" | sha256sum -c -
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/keyword-values.patch"
    sh "$patches/currency-symbols.sh" "$node_build" >"$root/Libraries/LibUnicode/currency-symbols.h"
    printf '%s  %s\n' e3dff08b67e52f0ca64e6d9685143550197f68ff39687412ef4d6064255b662f \
        "$root/Libraries/LibUnicode/currency-symbols.h" | sha256sum -c -
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/display-labels.patch"
    sha256sum "$patches/keyword-values.patch" "$patches/display-labels.patch"
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/list-format.patch"
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/grapheme.patch"
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/fullwidth.patch"
    sha256sum "$patches/list-format.patch" "$patches/grapheme.patch" "$patches/fullwidth.patch"
    cp Cargo.lock "$root/Cargo.lock"
    cp "$patches/url-idna.rs" "$root/Libraries/LibURL/Rust/src/url/"
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/url-idna.patch"
    sha256sum "$patches/url-idna.patch" "$patches/url-idna.rs"
    cp "$patches/bidi-provider.rs" "$root/Libraries/LibWeb/Rust/src/layout/"
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/bidi.patch"
    sha256sum "$patches/bidi.patch" "$patches/bidi-provider.rs"
    mkdir -p "$root/Libraries/LibJS/Rust/src/unicode"
    cp "$patches/sentence.rs" "$root/Libraries/LibJS/Rust/src/unicode/"
    sh "$patches/sentence-exceptions.sh" "$node_build" >"$root/Libraries/LibJS/Rust/src/unicode/sentence_exceptions.rs"
    printf '%s  %s\n' 341224235f07d8143ab36144740f65a87216773476582ca9af79637dacf05ba4 \
        "$root/Libraries/LibJS/Rust/src/unicode/sentence_exceptions.rs" | sha256sum -c -
    sha256sum "$patches/sentence.rs" "$patches/sentence-exceptions.sh" "$patches/sentence-exceptions.jaq"
    cp "$patches/normalization.rs" "$root/Libraries/LibJS/Rust/src/unicode/"
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/normalization.patch"
    sha256sum "$patches/normalization.patch" "$patches/normalization.rs"
    cp "$patches/casing.rs" "$patches/greek.rs" "$root/Libraries/LibJS/Rust/src/unicode/"
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/casing.patch"
    sha256sum "$patches/casing.patch" "$patches/casing.rs" "$patches/greek.rs"
    cp "$patches/unicode-normalize.rs" "$root/Libraries/LibJS/Rust/src/unicode/unicode_normalize.rs"
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/unicode-normalize.patch"
    sha256sum "$patches/unicode-normalize.patch" "$patches/unicode-normalize.rs"
    cp "$patches/utf16-casing.rs" "$root/Libraries/LibJS/Rust/src/unicode/utf16_casing.rs"
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/utf16-casing.patch"
    sha256sum "$patches/utf16-casing.patch" "$patches/utf16-casing.rs"
    sh "$patches/unicode-names.sh" "$node_build" >"$root/Libraries/LibUnicode/unicode-names.h"
    printf '%s  %s\n' a4d48d1cbab5a8f366579c95c9497a448cda1bb40fd7a5c8ce8024b108330594 \
        "$root/Libraries/LibUnicode/unicode-names.h" | sha256sum -c -
    cp "$patches/unicode-properties.rs" "$root/Libraries/LibJS/Rust/src/unicode/unicode_properties.rs"
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/unicode-properties.patch"
    sha256sum "$patches/unicode-properties.patch" "$patches/unicode-properties.rs"
    sha256sum "$patches/unicode-names.sh" "$patches/unicode-names.jaq"
    cp "$patches/utf8-casing.rs" "$root/Libraries/LibJS/Rust/src/unicode/utf8_casing.rs"
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/utf8-casing.patch"
    sha256sum "$patches/utf8-casing.patch" "$patches/utf8-casing.rs"
    sh "$patches/locale-aliases.sh" "$node_build" >"$root/Libraries/LibJS/Rust/src/unicode/locale_aliases.rs"
    printf '%s  %s\n' 32d58604cf9badddaa5886919e962642451acad3875cffebebf0fa8232d2ca21 \
        "$root/Libraries/LibJS/Rust/src/unicode/locale_aliases.rs" | sha256sum -c -
    sh "$patches/numbering.sh" "$node_build" >"$root/Libraries/LibJS/Rust/src/unicode/numbering_data.rs"
    printf '%s  %s\n' 99cdec32f108a46169fb9d8bc7db14d4c97cb7f65dcb7356e058ba892ae8c6dc \
        "$root/Libraries/LibJS/Rust/src/unicode/numbering_data.rs" | sha256sum -c -
    cp "$node_build/build/$triple/icu4x/locale_aliases.rs" "$root/Libraries/LibJS/Rust/src/unicode/keyword_aliases.rs"
    printf '%s  %s\n' 790a1ab64e966c4f7ca3c968d227f0d14371a31524b54eebf6f500b81eeb1431 \
        "$root/Libraries/LibJS/Rust/src/unicode/keyword_aliases.rs" | sha256sum -c -
    sh "$patches/quotation.sh" "$node_build" >"$root/Libraries/LibJS/Rust/src/unicode/quotation_data.rs"
    printf '%s  %s\n' 4b0b3aa75228f3b5c329e15668b87c8a4e77cc1b37fec0abdc515e2bd66dfd89 \
        "$root/Libraries/LibJS/Rust/src/unicode/quotation_data.rs" | sha256sum -c -
    cp "$patches/locale-subtags.rs" "$root/Libraries/LibJS/Rust/src/unicode/locale_subtags.rs"
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/locale-subtags.patch"
    sha256sum "$patches/locale-subtags.patch" "$patches/locale-subtags.rs"
    cp "$patches/case-edits.rs" "$root/Libraries/LibJS/Rust/src/unicode/case_edits.rs"
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/case-edits.patch"
    sha256sum "$patches/case-edits.patch" "$patches/case-edits.rs"
    sha256sum "$patches/locale-aliases.sh" "$patches/locale-aliases.jaq"
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/graviola.patch"
    sha256sum "$patches/graviola.patch"
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/derivation.patch"
    sha256sum "$patches/derivation.patch"
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/aes-stream.patch"
    sha256sum "$patches/aes-stream.patch"
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/chacha20-poly1305.patch"
    sha256sum "$patches/chacha20-poly1305.patch"
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/aes-aead.patch"
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/argon2.patch"
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/okp.patch"
    sha256sum "$patches/argon2.patch" "$patches/okp.patch"
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/ml-provider.patch"
    cp "$patches/ml-provider.rs" "$root/Libraries/LibCrypto/Rust/src/"
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/hybrid.patch"
    sha256sum "$patches/ml-provider.patch" "$patches/ml-provider.rs" "$patches/hybrid.patch"
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/ec-provider.patch"
    cp "$patches/ec-provider.rs" "$patches/page-rng.rs" "$root/Libraries/LibCrypto/Rust/src/"
    sha256sum "$patches/ec-provider.patch" "$patches/ec-provider.rs" "$patches/page-rng.rs"
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/rsa-provider.patch"
    sha256sum "$patches/rsa-provider.patch"
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/der-provider.patch"
    sha256sum "$patches/der-provider.patch"
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/okp448-provider.patch"
    sha256sum "$patches/okp448-provider.patch"
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/ocb-provider.patch"
    sha256sum "$patches/ocb-provider.patch"
    cp "$project/crates/web-crypto/src/aes_block.rs" "$project/crates/web-crypto/src/aes_gcm_parameters.rs" "$root/Libraries/LibCrypto/Rust/src/"
    sha256sum "$patches/aes-aead.patch" "$project/crates/web-crypto/src/aes_block.rs" "$project/crates/web-crypto/src/aes_gcm_parameters.rs"
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/html-syntax-parsing.patch"
    sha256sum "$patches/html-syntax-parsing.patch"
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/accessibility-format.patch"
    sha256sum "$patches/accessibility-format.patch"
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/dom-nodes.patch"
    sha256sum "$patches/dom-nodes.patch"
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/dom-events.patch"
    sha256sum "$patches/dom-events.patch"
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/domparsing.patch"
    sha256sum "$patches/domparsing.patch"
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/nested-wheel.patch"
    sha256sum "$patches/nested-wheel.patch"
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/../engine-wasm/interpreter.patch"
    for change in blob-local file-types embedded-fonts page-tables regex-work extension-origin skia-cpu render-on-host timers page-entropy weak-tokens capture-clients request-client socket-page worker-agent service-message window-clients frame suffix caption margin-trim trim-layout detached-import relative-parts; do
        patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/$change.patch"
    done
    cat "$images/message_port.rs" "$patches/worker-port.rs" >"$root/$images/message_port.rs"
    cat "$patches/service-message.rs" >>"$root/$bindings/service_worker/messages.rs"
    cat "$patches/offscreen-clients.rs" >>"$root/$bindings/service_worker/clients.rs"
    cat "$patches/offscreen-receive.rs" >>"$root/$bindings/service_worker/service_worker_container.rs"
    sha256sum "$patches/detached-import.patch" "$patches/relative-parts.patch"
    sha256sum "$patches/worker-port.rs" "$patches/service-message.rs" "$patches/offscreen-clients.rs" "$patches/offscreen-receive.rs"
    if [ -d "$out/inputs" ]; then
        for dir in "$root/AK" "$root/Meta" "$root/Services" "$root"/Libraries/* "$root"/Libraries/LibWeb/*; do
            if [ "$dir" = "$root/Libraries/LibWeb" ]; then continue; fi
            previous="$out/inputs/${dir#"$root"/}"
            if [ -d "$previous" ] && diff -qr --no-dereference "$previous" "$dir" >/dev/null; then
                cp -Rp "$previous" "${dir%/*}"
            fi
        done
    fi
    cp -Rp "$root" "$wpt_stage/next"
    if [ -d "$out/inputs" ]; then mv "$out/inputs" "$wpt_stage/previous"; fi
    mv "$wpt_stage/next" "$out/inputs"
    if [ "$runtime" = arm64-page ]; then
        # The host stylesheet compiler still builds AK/MathFunctions.cpp.
        set -- env -u CPLUS_INCLUDE_PATH RUSTC_WRAPPER= CXXFLAGS_x86_64_unknown_linux_musl="-isystem $1"
    else
        set -- env RUSTC_WRAPPER= CPLUS_INCLUDE_PATH="$1"
    fi
    set -- "$@" sh "$patches/archives.sh" "$wpt_stage" "$out" "$patches" "$python" "$probe" "$triple" "$march"
else
    set -- env RUSTC_WRAPPER= CPLUS_INCLUDE_PATH="$1" cmake --build Build/release --target LibWeb --parallel "$CPU_SLOT_COUNT"
fi
set -- --chdir "$PWD" -- "$@"
if [ "$variant" = static ]; then
    # LibCrypto shares the browser's locked Graviola and RustCrypto sources.
    set -- --ro-bind "$host_cargo/git" "$CARGO_HOME/git" \
        --overlay-src "$CARGO_HOME/registry" --overlay-src "$host_cargo/registry" \
        --ro-overlay "$CARGO_HOME/registry" "$@"
fi
if [ "$runtime" = arm64-page ]; then set -- --unshare-net "$@"; fi
run_job bwrap --die-with-parent --unshare-user --ro-bind / / --dev /dev --proc /proc \
    --bind "$TMPDIR" "$TMPDIR" --overlay-src "$PWD" --overlay "$root" "$wpt_overlay_work" "$PWD" \
    --overlay-src /usr --overlay-src "$PWD/Build/tools/root/usr" --overlay-src "$PWD/Build/qt/root/usr" \
    --overlay-src "$PWD/Build/media/root/usr" --ro-overlay /usr \
    "$@"
if [ "$variant" = static ]; then
    if [ "$static_mode" = --check-arm64-page ]; then exit 0; fi
    cd "$project"
    unset LD_LIBRARY_PATH PKG_CONFIG_PATH CC CXX XDG_CACHE_HOME
    export PATH="$host_path" CARGO_HOME="$host_cargo"
    run_job sh "$patches/suffix.sh" "$wpt_stage" "$out"
    if [ "$runtime" != arm64-page ]; then
        run_job sh "$patches/check-static.sh" "$probe" "$wpt_stage"
        run_job sh "$patches/page-shell.sh" "$wpt_stage" "$out" "$runtime"
    fi
    run_job sh "$patches/browser_linux.sh" "$wpt_stage" "$out" "$runtime"
    exit
fi
lib="$root/Build/release/lib/liblagom-web.so.0.1.0"
llvm-readelf -W --dyn-syms "$lib" >"$wpt_stage/symbols"
if [ "$variant" = pixels ]; then
    for symbol in lb_local_raster_frame lb_begin_loading lb_read_script lb_install_services lb_query_selector; do
        rg -q " FUNC +GLOBAL +DEFAULT +[0-9]+ $symbol\$" "$wpt_stage/symbols" || fail "missing $symbol"
    done
    mv "$root/Build/release/lib/liblagom-gc.so.0.1.0" "$out/liblagom-gc.so.0"
    ln -sfn liblagom-gc.so.0 "$out/liblagom-gc.so"
    sha256sum "$out/liblagom-gc.so.0"
else
    rm -f "$out/liblagom-gc.so.0" "$out/liblagom-gc.so"
fi
mv "$lib" "$out/liblagom-web.so.0"
ln -sfn liblagom-web.so.0 "$out/liblagom-web.so"
sha256sum "$patches/cookie-site.patch" "$out/liblagom-web.so.0"
