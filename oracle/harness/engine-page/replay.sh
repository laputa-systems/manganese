#!/bin/sh
# Build one experimental LibWeb variant in a disposable overlay.
set -eu
. oracle/harness/wpt/linux/jobs.sh

fail() {
    echo "local LibWeb: $*" >&2
    exit 1
}

case "$#:${1:-}" in
    0:) variant=pixels ;;
    1:--requests) variant=requests ;;
    1:-h|1:--help)
        echo 'With no arguments build local recording, replay, page services and single-thread collection.'
        echo 'Use --requests to build only the cookie site change.'
        echo 'Set LADYBIRD_ROOT to the system allocator pin, PROBE to tools/libweb-probe'
        echo 'and TMPDIR to an absolute checkout scratch directory. Output is under libweb-variant.'
        echo 'Ctrl-C stops the build group. Rebuild before using interrupted output.'
        exit 0 ;;
    *) fail 'Try --help.' ;;
esac
host=$(hostname)
test "$host" = threadripper || fail 'requires Threadripper'
: "${CPU_SLOT_COUNT:?use agent-admit and cpu-slot}"
: "${LADYBIRD_ROOT:?build with ladybird.sh --system-allocator first}"
: "${TMPDIR:?set TMPDIR to a dedicated checkout scratch directory}"
case $TMPDIR in /*/.work/tmp|*/.work/tmp/*) ;; *) fail 'expected checkout scratch directory' ;; esac
scratch=$(cd -P "$TMPDIR" && pwd)
test "$scratch" = "$TMPDIR" || fail 'use a physical TMPDIR'
patches="$PWD/oracle/harness/engine-page"
if [ "$variant" = pixels ]; then
    : "${PROBE:?set PROBE to the Vanadium facade directory}"
    source=$(realpath "$PROBE/local.rs")
    navigation=$(realpath "$PROBE/navigation.rs")
    services=$(realpath "$PROBE/services.rs")
fi
pin=$(cat oracle/harness/wpt/ladybird.rev)
cd -P "$LADYBIRD_ROOT"
case $PWD in /*/.work/tmp/*) ;; *) fail 'expected a scratch checkout' ;; esac
case $TMPDIR/ in "$PWD"/*) fail 'place the scratch directory outside Ladybird' ;; esac
exec 9<.
flock -n 9 || fail 'checkout is busy'
revision=$(git rev-parse HEAD)
changes=$(git status --porcelain)
build=$(cat Build/release/COMMIT)
if [ "$revision" != "$pin" ] || [ "$build" != "$pin" ] || [ -n "$changes" ]; then
    fail "expected clean Ladybird $pin"
fi
rg -qx 'ENABLE_LADYBIRD_ALLOCATOR:BOOL=OFF' Build/release/CMakeCache.txt || fail 'expected system allocator'
export LADYBIRD_SOURCE_DIR="$PWD" CC=clang CXX=clang++
export CMAKE_BUILD_PARALLEL_LEVEL="$CPU_SLOT_COUNT" CARGO_BUILD_JOBS="$CPU_SLOT_COUNT"
export VCPKG_ROOT="$PWD/Build/vcpkg" VCPKG_DOWNLOADS="$PWD/Build/downloads"
export XDG_CACHE_HOME="$PWD/Build/caches" CARGO_HOME="$PWD/Build/caches/cargo"
export PYTHONPYCACHEPREFIX="$PWD/Build/caches/pycache" PYTHONDONTWRITEBYTECODE=1
unset CARGO_TARGET_DIR
deps="$PWD/Build/release-deps/x64-linux-dynamic"
export LD_LIBRARY_PATH="$deps/lib:/usr/lib/qt6/lib"
export PKG_CONFIG_PATH="$deps/lib/pkgconfig:$deps/share/pkgconfig:/usr/lib/pkgconfig:/usr/share/pkgconfig"
channel=$(jaq -er --from toml '.toolchain.channel' rust-toolchain.toml)
export RUSTUP_TOOLCHAIN="$channel-x86_64-unknown-linux-musl"
bin="$HOME/.rustup/toolchains/$RUSTUP_TOOLCHAIN/bin"
python="$HOME/.local/share/uv/python/cpython-3.13-linux-x86_64-musl/bin"
export PATH="$bin:$python:$PWD/Build/ninja/usr/lib/ninja-build/bin:$PATH"
set -- /usr/include/c++/*/x86_64-alpine-linux-musl
if [ "$#" != 1 ] || [ ! -d "$1" ]; then fail 'expected one Alpine C++ target include directory'; fi

out="$TMPDIR/libweb-variant"
mkdir -p "$out"
exec 7<"$out"
flock -n 7 || fail 'output is busy'
wpt_stage=$(mktemp -d "$TMPDIR/replay.XXXXXXXX")
root="$wpt_stage/copy"
wpt_overlay_work="$wpt_stage/work"
site=Libraries/LibWeb/Fetch/Fetching/ClientContextSnapshots.cpp
mkdir -p "$root/${site%/*}" "$wpt_overlay_work"
patch -s --batch --forward -F0 -o "$root/$site" "$site" <"$patches/cookie-site.patch"
if [ "$variant" = pixels ]; then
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
    scripts=Libraries/LibWeb/Bindings/Rust/src/html/running_scripts.rs
    mkdir -p "$root/${scripts%/*}"
    cat "$scripts" "$navigation" >"$root/$scripts"
    bindings=Libraries/LibWeb/Bindings/Rust/src
    mkdir -p "$root/$bindings/dom" "$root/$bindings/bindings"
    for file in html/storage.rs html/window.rs html/location.rs dom/document.rs bindings/platform_object.rs; do
        cp "$bindings/$file" "$root/$bindings/$file"
    done
    patch -s --batch --forward -F0 -d "$root" -p1 <"$patches/services.patch"
    cat "$services" >>"$root/$bindings/html/storage.rs"
    sha256sum "$source" "$navigation" "$services" "$patches/record.patch" "$patches/services.patch" "$patches/queue.patch" "$patches/decommit.patch"
fi
run_job bwrap --die-with-parent --unshare-user --ro-bind / / --dev /dev --proc /proc \
    --bind "$TMPDIR" "$TMPDIR" --overlay-src "$PWD" --overlay "$root" "$wpt_overlay_work" "$PWD" \
    --overlay-src /usr --overlay-src "$PWD/Build/tools/root/usr" --overlay-src "$PWD/Build/qt/root/usr" \
    --overlay-src "$PWD/Build/media/root/usr" --ro-overlay /usr --chdir "$PWD" -- \
    env RUSTC_WRAPPER= CPLUS_INCLUDE_PATH="$1" cmake --build Build/release --target LibWeb --parallel "$CPU_SLOT_COUNT"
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
