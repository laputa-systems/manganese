#!/bin/sh
set -eu

: "${CPU_SLOT_COUNT:?use agent-admit and cpu-slot}"
: "${LADYBIRD_ROOT:?build the pinned Ladybird test-web and JS tools first}"
: "${TMPDIR:?set TMPDIR to the checkout scratch directory}"
machine=$(hostname)
test "$machine" = threadripper || { echo 'engine comparison requires Threadripper' >&2; exit 2; }
here=$(dirname "$0")
pin=$(cat "$here/../wpt/ladybird.rev")
root=$(cd -P "$LADYBIRD_ROOT" && pwd -P)
revision=$(git -C "$root" rev-parse HEAD)
changes=$(git -C "$root" status --porcelain)
test "$revision" = "$pin" && test -z "$changes" || { echo "expected clean Ladybird $pin" >&2; exit 1; }

channel=$(jaq -er --from toml '.toolchain.channel' "$root/rust-toolchain.toml")
export RUSTUP_TOOLCHAIN="$channel-x86_64-unknown-linux-musl"
build="$root/Build/release"
web="$build/cargo/libweb_bindings_rust"
deps="$web/x86_64-unknown-linux-musl/release/deps"
inputs=$("$root/Build/ninja/usr/lib/ninja-build/bin/ninja" -C "$build" -t inputs test-web)
library() {
    relative=$(printf '%s\n' "$inputs" | awk -v name="$1" '
        $0 ~ ("^cargo/libweb_bindings_rust/x86_64-unknown-linux-musl/release/deps/lib" name "-[0-9a-f]+[.]rlib$") {print}
    ')
    test -f "$build/$relative" || { echo "expected one $1 library from test-web" >&2; return 1; }
    printf '%s\n' "$build/$relative"
}
libjs=$(library libjs_rust)
ak=$(library ak)

kache "$HOME/.rustup/toolchains/$RUSTUP_TOOLCHAIN/bin/rustc" --crate-name engine_js --edition=2024 \
    -C panic=abort -C opt-level=2 -C target-feature=-crt-static -C linker=clang -C link-arg=-fuse-ld=lld \
    -L dependency="$deps" -L dependency="$web/release/deps" -L native="$build/lib" --extern libjs_rust="$libjs" --extern ak="$ak" \
    -llagom-gc -llagom-unicode -llagom-ak \
    -C "link-arg=-Wl,-rpath,$build/lib:$root/Build/release-deps/x64-linux-dynamic/lib" \
    -o "$TMPDIR/engine-js" "$here/main.rs"
sha256sum "$TMPDIR/engine-js"
