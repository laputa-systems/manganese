#!/bin/sh
# Shared by the pinned interpreter and page experiments.
set -eu

static_ports() {
    root=$1
    stage=$3
    mkdir -p "$stage/triplets"
    jaq -ef "$2" "$root/vcpkg.json" >"$stage/vcpkg.json"
    printf '%s\n' "include(\"$root/Meta/CMake/vcpkg/base-triplets/x64-linux.cmake\")" \
        'set(VCPKG_BUILD_TYPE release)' 'set(VCPKG_LIBRARY_LINKAGE static)' >"$stage/triplets/x64-linux.cmake"
    install_static_ports "$root" "$stage" x64-linux
}

install_static_ports() {
    root=$1
    stage=$2
    port_triplet=$3
    shift 3
    baseline=$(jaq -er '."builtin-baseline"' "$root/vcpkg.json")
    export VCPKG_ROOT="$root/Build/vcpkg"
    actual=$(git -C "$VCPKG_ROOT" rev-parse HEAD)
    changes=$(git -C "$VCPKG_ROOT" status --porcelain)
    test "$baseline" = "$actual" && test -z "$changes" || {
        echo "expected clean vcpkg $baseline" >&2
        return 1
    }
    python="$HOME/.local/share/uv/python/cpython-3.13-linux-x86_64-musl/bin"
    export PATH="$python:$root/Build/ninja/usr/lib/ninja-build/bin:$PATH"
    export LADYBIRD_SOURCE_DIR="$root" CC=clang CXX=clang++
    export VCPKG_DOWNLOADS="$root/Build/downloads" XDG_CACHE_HOME="$root/Build/caches"
    export VCPKG_DEFAULT_BINARY_CACHE="$XDG_CACHE_HOME/vcpkg-binary-cache"
    export VCPKG_BINARY_SOURCES="clear;files,$VCPKG_DEFAULT_BINARY_CACHE,readwrite"
    export CMAKE_BUILD_PARALLEL_LEVEL="$CPU_SLOT_COUNT" CARGO_BUILD_JOBS="$CPU_SLOT_COUNT"
    export VCPKG_KEEP_ENV_VARS="CMAKE_BUILD_PARALLEL_LEVEL;CARGO_BUILD_JOBS;TMPDIR"
    export VCPKG_MAX_CONCURRENCY="$CPU_SLOT_COUNT" VCPKG_DISABLE_METRICS=1 VCPKG_FORCE_SYSTEM_BINARIES=1
    export PYTHONDONTWRITEBYTECODE=1 PIP_DISABLE_PIP_VERSION_CHECK=1 MAKEFLAGS="-j$CPU_SLOT_COUNT"
    if [ "$port_triplet" = arm64-linux ]; then
        export VCPKG_BINARY_SOURCES=clear
    fi
    run_job bwrap --die-with-parent --unshare-user --ro-bind / / --dev /dev --proc /proc \
        --bind "$root/Build" "$root/Build" --bind "$TMPDIR" "$TMPDIR" "$@" \
        --overlay-src /usr --overlay-src "$root/Build/tools/root/usr" --ro-overlay /usr --chdir "$stage" -- \
        timeout -k 30 5000 "$VCPKG_ROOT/vcpkg" install --triplet="$port_triplet" --host-triplet=x64-linux \
        --overlay-triplets="$stage/triplets" --overlay-ports="$root/Meta/CMake/vcpkg/overlay-ports" \
        --x-install-root="$stage/ports" --x-buildtrees-root="$stage/trees" --x-packages-root="$stage/packages" \
        --no-print-usage --clean-buildtrees-after-build --clean-packages-after-build
}

check_js_map() {
    awk -v expect="$2" '
        /liblibjs_rust-[0-9a-f]+[.]rlib/ { js = 1 }
        /liblibjs_jit-[0-9a-f]+[.]rlib/ { jit = 1 }
        END { exit !(js && jit + 0 == expect) }
    ' "$1" || { echo 'unexpected LibJS or JIT link inputs' >&2; return 1; }
}

require_static_pie() {
    case ${3:-x86_64} in
        x86_64) machine=X86-64 ;;
        aarch64) machine=AArch64 ;;
        *) echo "unsupported PIE target: $3" >&2; return 1 ;;
    esac
    elf="$2/elf"
    LC_ALL=C llvm-readelf -W -h -l -d "$1" >"$elf" || return 1
    awk -v machine="$machine" '
        /Machine:/ && $NF == machine { matched = 1 }
        /Type:.*DYN/ { relocatable = 1 }
        /FLAGS_1.*PIE/ { pie = 1 }
        /GNU_STACK .* RW / { stack = 1 }
        /INTERP|NEEDED|TEXTREL|LOAD .* RWE / { forbidden = 1 }
        END { exit !(matched && relocatable && pie && stack && !forbidden) }
    ' "$elf" || {
        echo "expected static $machine PIE with non-executable stack: $1" >&2
        return 1
    }
}
