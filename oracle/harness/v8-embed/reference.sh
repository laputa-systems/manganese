#!/bin/sh
set -eu
root=$(CDPATH='' cd -- "$(dirname -- "$0")/../../.." && pwd)
cd "$root"
PATH="$HOME/.cargo/bin:$PATH"
export PATH
image=sha256:6ac9e067d7038d17acc4b5f876e0793ad39a334bb9c1d5666ed2f6b7c17c2c02
volume=manganese-oracle-work-amd64
unwind=/usr/local/lib/manganese/static-unwind
[ "$(uname -m)" = x86_64 ] || { printf 'requires x86_64\n' >&2; exit 1; }
version=$(rustc --version --verbose)
case $version in
    *'commit-hash: 5b7b37aefcb5b2fba3c2392bc9065b9e4602d494'*) ;;
    *) printf 'requires the pinned Rust toolchain\n' >&2; exit 1 ;;
esac
rust_toolchain=$(rustc --print sysroot)
[ -e "$unwind/libgcc_s.a" ] || { printf 'missing %s/libgcc_s.a\n' "$unwind" >&2; exit 1; }
docker image inspect "$image" >/dev/null
docker volume inspect "$volume" >/dev/null
exec docker run --rm --pull=never --network none --memory=10g --memory-swap=10g --cpus=2 --pids-limit=512 \
    --tmpfs /tmp:rw,exec,size=4g,mode=1777 \
    --mount "type=volume,src=$volume,dst=/work,readonly" \
    --mount "type=bind,src=$root,dst=/lane,readonly" \
    --mount "type=bind,src=$rust_toolchain,dst=/rust-toolchain,readonly" \
    --mount "type=bind,src=$unwind,dst=/static-unwind,readonly" \
    --env TMPDIR=/tmp --entrypoint python3 "$image" \
    -B /lane/oracle/harness/v8-embed/reference-build.py \
    --gn-output /work/out/chromium-wayland-release --output /tmp/v8-production-reference \
    --cxx /opt/chromium-llvm/bin/clang++ --rustc /rust-toolchain/bin/rustc \
    --readelf /opt/chromium-llvm/bin/llvm-readelf --static-unwind /static-unwind
