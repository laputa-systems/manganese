#!/bin/sh
set -eu
: "${CPU_SLOT_COUNT:?use agent-admit and cpu-slot}"
: "${TMPDIR:?checkout scratch required}"
: "${LADYBIRD_ROOT:?set LADYBIRD_ROOT to a --no-js-jit build}"
host=$(hostname)
test "$host" = threadripper
script=$(realpath "$0")
here=$(dirname "$script")
pin=$(cat "$here/../wpt/ladybird.rev")
cd "$here/../../.."
. oracle/harness/wpt/linux/jobs.sh
channel=$(jaq -er --from toml '.toolchain.channel' rust-toolchain.toml)
cd -P "$LADYBIRD_ROOT"
lock_donor "$PWD"
commit=$(git rev-parse HEAD)
test "$commit" = "$pin"
built_commit=$(cat Build/release/COMMIT)
test "$built_commit" = "$pin"
changes=$(git status --porcelain)
test -z "$changes"
rg -qx 'ENABLE_JS_JIT:BOOL=OFF' Build/release/CMakeCache.txt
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
wpt_stage=$(mktemp -d "$TMPDIR/hub.XXXXXXXX")
stage=$wpt_stage
wpt_overlay_work=$stage/work
mkdir -p "$stage/tree" "$wpt_overlay_work"
cp Build/release/build.ninja "$stage/trial.ninja"
web=Libraries/LibWebView
mkdir -p "$stage/tree/$web"
cp "$here/HostInspection.h" "$stage/tree/$web/"
patch -s --batch --forward -F0 -o "$stage/tree/$web/WebDriverBiDi.cpp" "$web/WebDriverBiDi.cpp" <"$here/webview.patch"
fetch=Libraries/LibFetch/Fetch/Fetching/Fetching.cpp
mkdir -p "$stage/tree/${fetch%/*}"
patch -s --batch --forward -F0 -o "$stage/tree/$fetch" "$fetch" <"$here/fetch.patch"
run_job bwrap --die-with-parent --unshare-all --ro-bind / / --dev /dev --proc /proc \
    --bind "$TMPDIR" "$TMPDIR" --overlay-src "$PWD" --overlay "$stage/tree" "$wpt_overlay_work" "$PWD" \
    --overlay-src /usr --overlay-src "$PWD/Build/tools/root/usr" --overlay-src "$PWD/Build/qt/root/usr" \
    --overlay-src "$PWD/Build/media/root/usr" --ro-overlay /usr --chdir "$PWD/Build/release" -- \
    sh "$here/webview-build.sh" "$stage"
out=$stage/tree/Build/release/lib
mkdir "$stage/result"
mv "$out/liblagom-fetch.so.0.1.0" "$out/liblagom-webview.so.0.1.0" "$stage/result/"
sha256sum "$stage/result"/*.so.0.1.0
test ! -e "$stage.ready"
mv "$stage/result" "$stage.ready"
printf '%s\n' "$stage.ready"
