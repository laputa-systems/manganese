#!/bin/sh
set -eu

: "${CPU_SLOT_COUNT:?use agent-admit and cpu-slot on Threadripper}"
: "${TMPDIR:?set TMPDIR to the checkout scratch directory}"
: "${LADYBIRD_ROOT:?set LADYBIRD_ROOT to a scratch checkout}"
case "$#:${1-}" in
    0:) targets=web ;;
    1:--javascript) targets=js ;;
    1:--system-allocator) targets=system ;;
    1:--no-js-jit) targets=reduced ;;
    *) echo 'usage: ladybird.sh [--javascript | --system-allocator | --no-js-jit]' >&2; exit 2 ;;
esac
machine=$(hostname)
test "$machine" = threadripper || { echo 'Ladybird comparison builds require Threadripper' >&2; exit 2; }
script=$(realpath "$0")
here=$(dirname "$script")
. "$here/jobs.sh"
pin=$(cat "$here/../ladybird.rev")
project=$here/../../../..
. "$here/rust.sh"
export CMAKE_BUILD_PARALLEL_LEVEL="$CPU_SLOT_COUNT" CARGO_BUILD_JOBS="$CPU_SLOT_COUNT"
export VCPKG_MAX_CONCURRENCY="$CPU_SLOT_COUNT" VCPKG_DISABLE_METRICS=1 VCPKG_FORCE_SYSTEM_BINARIES=1
export PYTHONDONTWRITEBYTECODE=1 PIP_DISABLE_PIP_VERSION_CHECK=1

scratch() {
    physical=$(cd -P "$1" && pwd -P)
    case "$physical" in
        /*/.work/tmp) test "$physical" = "$1" && return 0 ;;
    esac
    echo "expected a physical .work/tmp directory, got $1" >&2
    exit 2
}

scratch "$TMPDIR"
parent=$(dirname "$LADYBIRD_ROOT")
scratch "$parent"
case "$LADYBIRD_ROOT" in
    "$parent"/.|"$parent"/..|*/|*//*) echo "invalid checkout path: $LADYBIRD_ROOT" >&2; exit 2 ;;
esac
test ! -L "$LADYBIRD_ROOT" || { echo 'checkout cannot be a symbolic link' >&2; exit 2; }
if [ ! -d "$LADYBIRD_ROOT" ]; then
    mkdir "$LADYBIRD_ROOT"
fi
cd -P "$LADYBIRD_ROOT"
exec 9<.
flock -n 9 || { echo 'Ladybird checkout is busy' >&2; exit 1; }
if [ ! -d .git ]; then
    contents=$(ls -A)
    test -z "$contents" || { echo 'expected an empty directory or Ladybird checkout' >&2; exit 1; }
    git init -q
fi
if ! git rev-parse --verify HEAD >/dev/null 2>&1; then
    git config remote.origin.url https://github.com/LadybirdBrowser/ladybird.git
    git config remote.origin.promisor true
    git config remote.origin.partialclonefilter blob:none
    run_job timeout -k 5 600 git fetch --no-tags --filter=blob:none --depth=1 origin "$pin"
    git ls-tree -r --name-only "$pin" Tests >.git/ladybird-tests
    awk '/\/(Cargo\.toml|CMakeLists\.txt)$/ && !/^(Tests|Tests\/LibWeb|Tests\/LibJS)\/CMakeLists\.txt$/ {
        sub("/[^/]+$", ""); print
    }' .git/ladybird-tests >.git/ladybird-dirs
    printf '%s\n' .cargo AK Base Libraries Meta Services UI Utilities Tests/LibJS/Runtime Tests/LibJS/Contrib \
        Tests/LibWeb/test-web Tests/LibWeb/Fixtures Tests/LibWeb/Text/input/wpt-import/resources \
        Tests/LibWeb/Text/input/wpt-import/_wpttools Tests/LibWeb/Ref/input/wpt-import/fonts >>.git/ladybird-dirs
    run_job timeout -k 5 900 git sparse-checkout set --cone --stdin <.git/ladybird-dirs
    run_job timeout -k 5 900 git checkout --quiet --detach "$pin"
fi
revision=$(git rev-parse HEAD)
changes=$(git status --porcelain)
test "$revision" = "$pin" && test -z "$changes" || { echo "expected clean Ladybird $pin" >&2; exit 1; }
export LADYBIRD_SOURCE_DIR="$PWD" CC=clang CXX=clang++
export VCPKG_ROOT="$PWD/Build/vcpkg" VCPKG_DOWNLOADS="$PWD/Build/downloads"
export XDG_CACHE_HOME="$PWD/Build/caches"
export VCPKG_DEFAULT_BINARY_CACHE="$XDG_CACHE_HOME/vcpkg-binary-cache"
export VCPKG_KEEP_ENV_VARS="CMAKE_BUILD_PARALLEL_LEVEL;CARGO_BUILD_JOBS;TMPDIR"
mkdir -p "$VCPKG_DOWNLOADS" "$VCPKG_DEFAULT_BINARY_CACHE" Build/tools/index
wpt_stage=$(mktemp -d "$PWD/Build/.stage.XXXXXXXX")

# The manifest selects individual port versions from the baseline's history.
baseline=$(jaq -er '."builtin-baseline"' vcpkg.json)
if [ ! -d "$VCPKG_ROOT/.git" ]; then
    git init -q "$VCPKG_ROOT"
fi
if ! git -C "$VCPKG_ROOT" rev-parse --verify HEAD >/dev/null 2>&1; then
    git -C "$VCPKG_ROOT" config remote.origin.url https://github.com/microsoft/vcpkg.git
    run_job timeout -k 5 1800 git -C "$VCPKG_ROOT" fetch --no-tags origin "$baseline"
    run_job git -C "$VCPKG_ROOT" checkout -q --detach "$baseline"
fi
actual=$(git -C "$VCPKG_ROOT" rev-parse HEAD)
changes=$(git -C "$VCPKG_ROOT" status --porcelain)
test "$actual" = "$baseline" && test -z "$changes" || { echo "expected clean vcpkg $baseline" >&2; exit 1; }
if [ ! -x "$VCPKG_ROOT/vcpkg" ]; then
    run_job timeout -k 10 900 "$VCPKG_ROOT/bootstrap-vcpkg.sh" -musl -disableMetrics
fi

# Use signed Alpine packages in a read-only overlay. Leave the host and
# its selected build tools alone.
stage_packages() {
    destination=$1
    shift
    mkdir -p "$destination"
    downloads=$(mktemp -d "$wpt_stage/packages.XXXXXXXX")
    run_job timeout -k 10 1800 apk --cache-dir "$PWD/Build/tools/index" fetch -o "$downloads" "$@"
    run_job apk verify "$downloads/"*.apk
    # The two MariaDB development packages in Qt's closure share a header.
    run_job apk extract --no-chown --force-overwrite --destination "$PWD/$destination" "$downloads/"*.apk
}

stage_closure() {
    directory=$1
    shift
    mkdir -p "$directory/root/usr"
    run_job timeout -k 10 600 apk --cache-dir "$PWD/Build/tools/index" fetch --simulate --recursive "$@" >"$wpt_stage/closure"
    awk '/^Downloading / {
        if (!sub(/-[0-9][^-]*-r[0-9]+$/, "", $2)) exit 1
        print $2
    }' "$wpt_stage/closure" >"$wpt_stage/all"
    rg -vxF -f Build/tools/installed "$wpt_stage/all" >"$wpt_stage/needed" || {
        result=$?
        test "$result" = 1 || exit "$result"
    }
    if [ -s "$wpt_stage/needed" ]; then
        set --
        while IFS= read -r package; do set -- "$@" "$package"; done <"$wpt_stage/needed"
        stage_packages "$directory/root" "$@"
    fi
    mv "$wpt_stage/needed" "$directory/needed"
    : >"$directory/.extracted"
}

if [ ! -f Build/tools/.extracted ]; then
    stage_packages Build/tools/root autoconf automake autoconf-archive libtool libdrm-dev libpciaccess-dev libxkbcommon-dev
    : >Build/tools/.extracted
fi
if [ ! -f Build/ninja/.extracted ]; then
    stage_packages Build/ninja ninja-build
    : >Build/ninja/.extracted
fi
apk info -q >Build/tools/installed
if [ ! -f Build/qt/.extracted ]; then
    stage_closure Build/qt qt6-qtbase-dev qt6-qtpositioning-dev
fi
if [ ! -f Build/media/.extracted ]; then
    cat Build/qt/needed >>Build/tools/installed
    stage_closure Build/media pipewire-dev pulseaudio-dev
fi

python="$HOME/.local/share/uv/python/cpython-3.13-linux-x86_64-musl/bin"
test -x "$python/python3" || { echo 'install CPython 3.13 with uv for the upstream test driver' >&2; exit 1; }
export PATH="$python:$PWD/Build/ninja/usr/lib/ninja-build/bin:$PATH"

save_config() {
    target=$1
    wpt_temp=$(mktemp "$target.XXXXXXXX")
    if [ "$#" -eq 2 ]; then
        run_job cat - "$2" >"$wpt_temp"
    else
        run_job cat >"$wpt_temp"
    fi
    if [ -f "$target" ]; then
        if cmp -s "$wpt_temp" "$target"; then
            rm -f "$wpt_temp"
            wpt_temp=
            return
        else
            result=$?
        fi
        test "$result" = 1 || exit "$result"
    fi
    mv "$wpt_temp" "$target"
    wpt_temp=
}

# libedit assumes the ISO feature macros normally provided by glibc.
mkdir -p Build/musl/libedit Build/compat
save_config Build/musl/libedit/vcpkg.json <"$VCPKG_ROOT/ports/libedit/vcpkg.json"
save_config Build/musl/libedit/portfile.cmake "$VCPKG_ROOT/ports/libedit/portfile.cmake" <<'PORT'
string(APPEND VCPKG_C_FLAGS " -include stdc-predef.h")
string(APPEND VCPKG_CXX_FLAGS " -include stdc-predef.h")
PORT
overlay() {
    run_job bwrap --die-with-parent --unshare-user --ro-bind / / --dev /dev --proc /proc \
        --bind "$PWD" "$PWD" --bind "$TMPDIR" "$TMPDIR" \
        --overlay-src /usr --overlay-src "$PWD/Build/tools/root/usr" "$@"
}

triplet=x64-linux-dynamic
MAKEFLAGS="-j$CPU_SLOT_COUNT" VCPKG_BINARY_SOURCES="clear;files,$VCPKG_DEFAULT_BINARY_CACHE,readwrite" \
    overlay --ro-overlay /usr -- timeout -k 30 7200 Build/vcpkg/vcpkg install \
        --triplet="$triplet" --host-triplet="$triplet" \
        --overlay-triplets="$PWD/Meta/CMake/vcpkg/release-triplets" --overlay-ports="$PWD/Build/musl" \
        --x-install-root="$PWD/Build/release-deps" --no-print-usage --clean-buildtrees-after-build --clean-packages-after-build

# musl has no TEMP_FAILURE_RETRY. Confine the fallback and the ancillary
# message signedness diagnostic to the one translation unit using them.
save_config Build/compat/Retry.h <<'HEADER'
#pragma once
#include <errno.h>
#ifndef TEMP_FAILURE_RETRY
#    define TEMP_FAILURE_RETRY(expr) ([&] { \
        decltype(expr) retry_result; \
        do { retry_result = (expr); } while (retry_result == -1 && errno == EINTR); \
        return retry_result; \
    }())
#endif
HEADER
save_config Build/compat/import.cmake <<'CMAKE'
if(CMAKE_SOURCE_DIR STREQUAL "$ENV{LADYBIRD_SOURCE_DIR}")
    function(musl_host)
        set_property(SOURCE "${CMAKE_SOURCE_DIR}/Libraries/LibCore/Zygote.cpp"
            DIRECTORY "${CMAKE_SOURCE_DIR}/Libraries/LibCore"
            APPEND PROPERTY COMPILE_OPTIONS "-include" "${CMAKE_SOURCE_DIR}/Build/compat/Retry.h" "-Wno-error=sign-compare")
    endfunction()
    cmake_language(DEFER CALL musl_host)
endif()
CMAKE

if [ "$targets" = reduced ]; then
    js="$PWD/Libraries/LibJS/Rust/src"
    for file in runtime/string_prototype.rs runtime/bound_function.rs interpreter/slow_paths/mod.rs; do
        mkdir -p "$wpt_stage/${file%/*}"
        cp "$js/$file" "$wpt_stage/$file"
    done
    patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$here/../../engine-closure/no-js-jit.patch"
fi

release() {
    set -- -- "$@"
    if [ "$targets" = reduced ]; then
        for file in runtime/string_prototype.rs runtime/bound_function.rs interpreter/slow_paths/mod.rs; do
            set -- --ro-bind "$wpt_stage/$file" "$js/$file" "$@"
        done
    fi
    overlay --overlay-src "$PWD/Build/qt/root/usr" --overlay-src "$PWD/Build/media/root/usr" --ro-overlay /usr "$@"
}
export CARGO_HOME="$PWD/Build/caches/cargo" PYTHONPYCACHEPREFIX="$PWD/Build/caches/pycache"
mkdir -p "$CARGO_HOME"
# Ladybird builds with -Dwarnings on an older compiler. Report what ours
# deprecates without failing on it.
save_config "$CARGO_HOME/config.toml" <<'TOML'
[target.x86_64-unknown-linux-musl]
rustflags = ["--force-warn=deprecated"]
TOML
unset CARGO_TARGET_DIR
deps="$PWD/Build/release-deps/$triplet"
export LD_LIBRARY_PATH="$deps/lib:/usr/lib/qt6/lib"
export PKG_CONFIG_PATH="$deps/lib/pkgconfig:$deps/share/pkgconfig:/usr/lib/pkgconfig:/usr/share/pkgconfig"
bin="$HOME/.rustup/toolchains/$RUSTUP_TOOLCHAIN/bin"
test -x "$bin/cargo" || { echo "missing Rust $RUSTUP_TOOLCHAIN" >&2; exit 1; }
export PATH="$bin:$PATH"
allocator=ON
jit=ON
case "$targets" in
    system) allocator=OFF ;;
    reduced) jit=OFF ;;
esac
release cmake --preset Release -DENABLE_JS_JIT="$jit" -DENABLE_LADYBIRD_ALLOCATOR="$allocator" -DVCPKG_MANIFEST_INSTALL=OFF -DVCPKG_INSTALLED_DIR="$PWD/Build/release-deps" \
    -DVCPKG_TARGET_TRIPLET="$triplet" -DVCPKG_HOST_TRIPLET="$triplet" -DLADYBIRD_ENABLE_CCACHE=OFF \
    -DLADYBIRD_ENABLE_UPDATE_CHECK=OFF -DCMAKE_BUILD_TYPE=Release -DCMAKE_CXX_FLAGS_RELEASE="-O2 -g0 -DNDEBUG" \
    -DCMAKE_C_FLAGS_RELEASE="-O2 -g0 -DNDEBUG" -URUST_TARGET_TRIPLE -DRUST_RUSTC="$bin/rustc" \
    -DRUST_CARGO="$bin/cargo" -DCMAKE_PROJECT_INCLUDE="$PWD/Build/compat/import.cmake"

# Upstream CargoReplay starts nested Cargo commands inside the read-only
# host overlay. Its cc-rs builds need the Alpine target's C++ headers.
set -- /usr/include/c++/*/x86_64-alpine-linux-musl
test "$#" = 1 && test -d "$1" || { echo 'expected one Alpine C++ target include directory' >&2; exit 1; }
target_include=$1
case "$targets" in
    js) set -- js test262-runner ;;
    system) set -- LibWeb copy_fonts_resources_to_build compositorservice \
        cargo/build/x86_64-unknown-linux-musl/release/libcompositor_core.a ;;
    web|reduced) set -- test-web ;;
esac
release env RUSTC_WRAPPER= CPLUS_INCLUDE_PATH="$target_include" cmake --build Build/release --target "$@" --parallel "$CPU_SLOT_COUNT"
rg -Fxq "ENABLE_JS_JIT:BOOL=$jit" Build/release/CMakeCache.txt || {
    echo "expected ENABLE_JS_JIT=$jit in Build/release/CMakeCache.txt" >&2
    exit 1
}
changes=$(git status --porcelain)
test -z "$changes" || { echo 'the build changed the Ladybird sources' >&2; exit 1; }
if [ "$targets" = system ]; then
    rg -qx 'ENABLE_LADYBIRD_ALLOCATOR:BOOL=OFF' Build/release/CMakeCache.txt
    sha256sum Build/release/lib/liblagom-web.so
else
    for tool do
        sha256sum "Build/release/bin/$tool"
    done
fi
