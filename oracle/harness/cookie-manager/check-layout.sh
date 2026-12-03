#!/bin/sh
# Check the isolated GetCookieList field layout against pinned generated headers.
set -eu
root=$(CDPATH='' cd -- "$(dirname -- "$0")/../../.." && pwd)
tag=$("$root/oracle/source-oracle" image-tag)
docker run --rm --network=none --cpus=1 \
    -v manganese-oracle-work-amd64:/work:ro \
    -v "$root/oracle/harness/cookie-manager:/probe:ro" "$tag" \
    clang++ -std=c++23 -fsyntax-only \
    -D_LIBCPP_HARDENING_MODE_DEFAULT=_LIBCPP_HARDENING_MODE_NONE \
    -D_LIBCPP_PROVIDES_DEFAULT_RUNE_TABLE \
    -isystem /work/src/buildtools/third_party/libc++ \
    -isystem /work/src/third_party/libc++/src/include \
    -isystem /work/src/third_party/libc++abi/src/include \
    -I/work/src -I/work/src/third_party/abseil-cpp \
    -I/work/src/base/allocator/partition_allocator/src \
    -I/work/out/chromium-wayland-release/gen/base/allocator/partition_allocator/src \
    -I/work/out/chromium-wayland-release/gen /probe/get_cookie_list_layout.cc
