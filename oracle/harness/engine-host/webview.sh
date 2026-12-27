#!/bin/sh
set -eu
: "${CPU_SLOT_COUNT:?use agent-admit and cpu-slot}"
: "${TMPDIR:?checkout scratch required}"
: "${LADYBIRD_ROOT:?set LADYBIRD_ROOT to a --no-js-jit build}"
test "$(hostname)" = threadripper
here=$(dirname "$(realpath "$0")")
pin=$(cat "$here/../wpt/ladybird.rev")
cd -P "$LADYBIRD_ROOT"
test "$(git rev-parse HEAD)" = "$pin"
test "$(cat Build/release/COMMIT)" = "$pin"
changes=$(git status --porcelain)
test -z "$changes"
rg -qx 'ENABLE_JS_JIT:BOOL=OFF' Build/release/CMakeCache.txt
channel=$(jaq -er --from toml '.toolchain.channel' rust-toolchain.toml)
export RUSTUP_TOOLCHAIN="$channel-x86_64-unknown-linux-musl"
bin="$HOME/.rustup/toolchains/$RUSTUP_TOOLCHAIN/bin"
python="$HOME/.local/share/uv/python/cpython-3.13-linux-x86_64-musl/bin"
export PATH="$bin:$python:$PWD/Build/ninja/usr/lib/ninja-build/bin:$PATH"
export LADYBIRD_SOURCE_DIR="$PWD" CC=clang CXX=clang++
export CMAKE_BUILD_PARALLEL_LEVEL="$CPU_SLOT_COUNT" CARGO_BUILD_JOBS="$CPU_SLOT_COUNT"
export VCPKG_ROOT="$PWD/Build/vcpkg" VCPKG_DOWNLOADS="$PWD/Build/downloads"
export XDG_CACHE_HOME="$PWD/Build/caches" CARGO_HOME="$PWD/Build/caches/cargo"
export PYTHONPYCACHEPREFIX="$PWD/Build/caches/pycache" PYTHONDONTWRITEBYTECODE=1
unset CARGO_TARGET_DIR
deps="$PWD/Build/release-deps/x64-linux-dynamic"
export LD_LIBRARY_PATH="$deps/lib:/usr/lib/qt6/lib"
export PKG_CONFIG_PATH="$deps/lib/pkgconfig:$deps/share/pkgconfig:/usr/lib/pkgconfig:/usr/share/pkgconfig"
set -- /usr/include/c++/*/x86_64-alpine-linux-musl
test "$#" = 1 && test -d "$1"
export CPLUS_INCLUDE_PATH="$1" RUSTC_WRAPPER='' CARGO_NET_OFFLINE=true
stage=$(mktemp -d "$TMPDIR/hub.XXXXXXXX")
mkdir -p "$stage/tree" "$stage/work"
cp Build/release/build.ninja "$stage/trial.ninja"
web=Libraries/LibWebView
mkdir -p "$stage/tree/$web"
cp "$here/HostInspection.h" "$stage/tree/$web/"
patch -s --batch --forward -F0 -o "$stage/tree/$web/WebDriverBiDi.cpp" "$web/WebDriverBiDi.cpp" <"$here/webview.patch"
fetch=Libraries/LibFetch/Fetch/Fetching/Fetching.cpp
mkdir -p "$stage/tree/${fetch%/*}"
patch -s --batch --forward -F0 -o "$stage/tree/$fetch" "$fetch" <"$here/fetch.patch"
bwrap --die-with-parent --unshare-all --ro-bind / / --dev /dev --proc /proc \
    --bind "$TMPDIR" "$TMPDIR" --overlay-src "$PWD" --overlay "$stage/tree" "$stage/work" "$PWD" \
    --overlay-src /usr --overlay-src "$PWD/Build/tools/root/usr" --overlay-src "$PWD/Build/qt/root/usr" \
    --overlay-src "$PWD/Build/media/root/usr" --ro-overlay /usr --chdir "$PWD/Build/release" -- \
    sh -es "$stage" <<'BUILD'
export LC_ALL=C
stage=$1
cargo=cargo/build/x86_64-unknown-linux-musl/release
ninja -f "$stage/trial.ninja" -j "$CPU_SLOT_COUNT" "$cargo/liblibwebview_rust.a" "$cargo/liblibfetch_rust.a"
relink() {
    component=$1 lib=$2 count=$3
    ninja -t commands -s "lib/liblagom-$lib.so.0.1.0" >"$stage/link"
    test "$(wc -l <"$stage/link")" -eq 1
    rg -o "Libraries/$component/CMakeFiles/[^ ]+[.]o\\b" "$stage/link" >"$stage/units"
    test "$(wc -l <"$stage/units")" -eq "$count"
    set --
    while IFS= read -r unit; do
        set -- "$@" "$unit"
    done <"$stage/units"
    echo "compiling $# $component objects"
    ninja -t commands -s "$@" >"$stage/jobs"
    test "$(wc -l <"$stage/jobs")" -eq "$#"
    tr "\n" "\000" <"$stage/jobs" >"$stage/compile"
    xargs -0 -n 1 -P "$CPU_SLOT_COUNT" sh -ec <"$stage/compile"
    sh -e "$stage/link"
}
relink LibFetch fetch 55
relink LibWebView webview 169
BUILD
out=$stage/tree/Build/release/lib
sha256sum "$out/liblagom-fetch.so.0.1.0" "$out/liblagom-webview.so.0.1.0"
printf '%s\n' "$out"
