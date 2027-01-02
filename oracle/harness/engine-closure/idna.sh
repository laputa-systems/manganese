#!/bin/sh
set -eu
here=$(cd "$(dirname "$0")" && pwd)
overlay=$here/../engine-page
: "${TMPDIR:?}" "${IDNA_TEST:?}" "${LADYBIRD_ROOT:?}"
printf '%s  %s\n' beb5d0be20e896189b03209a82fdc34f06351502bbd4b8e2523583fc2954d9cf "$IDNA_TEST" | sha256sum -c -
project=$here/../../..
. "$project/oracle/harness/wpt/linux/rust.sh"
unset LADYBIRD_LINKS_AK
cd "$LADYBIRD_ROOT"
short=$(git rev-parse --short=10 HEAD)
out=$(mktemp -d "$TMPDIR/domains.XXXXXXXX")
dir=Libraries/LibURL/Rust
mkdir -p "$out/$dir/src/url"
for file in Cargo.lock "$dir/Cargo.toml" "$dir/src/lib.rs" "$dir/src/url/host.rs"; do
    cp "$file" "$out/$file"
done
patch --batch --forward -F0 -d "$out" -p1 <"$overlay/url-idna.patch"
cp "$overlay/url-idna.rs" "$out/$dir/src/url/"
ports=$PWD/Build/release-deps/x64-linux-dynamic
build=$PWD/Build/release
export CARGO_TARGET_DIR="$TMPDIR/url-check-$short" CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 RUSTC_WRAPPER=
export LD_LIBRARY_PATH="$build/lib:$ports/lib" CARGO_HOME="$PWD/Build/caches/cargo"
export LADYBIRD_STATIC_FLY_STRINGS="$build/AK/Utf16StaticFlyStrings.rs"
export LLVM_LIBC_INCLUDE_DIR="$ports/include/llvm-libc"
export LADYBIRD_PYTHON="$HOME/.local/share/uv/python/cpython-3.13-linux-x86_64-musl/bin/python3.13"
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS="-Dwarnings --force-warn=deprecated -Ctarget-cpu=x86-64-v2"
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=clang
set -- /usr/include/c++/*/x86_64-alpine-linux-musl
test "$#" -eq 1 && test -e "$1/bits/c++config.h" || exit 1
export CPLUS_INCLUDE_PATH="$1"
export CXX_x86_64_unknown_linux_musl=clang++ CC_x86_64_unknown_linux_musl=clang
run_cargo() {
    bwrap --die-with-parent --unshare-user --unshare-net --ro-bind / / --proc /proc --dev /dev \
        --bind "$TMPDIR" "$TMPDIR" --overlay-src "$PWD" --overlay-src "$out" --ro-overlay "$PWD" \
        --chdir "$PWD" -- cargo "$@"
}
echo "donor=$short"
run_cargo test --offline --locked --target x86_64-unknown-linux-musl --lib -p liburl_rust -j2
run_cargo test --offline --locked --target x86_64-unknown-linux-musl --lib -p liburl_rust -j2 --features debug-validation-errors
export LADYBIRD_LINKS_AK=1
run_cargo build --offline --locked -j2 --lib -p liburl_rust -p libunicode_rust --features libunicode_rust/idna \
    --target x86_64-unknown-linux-musl --message-format=json-render-diagnostics >"$out/libs"
idna=$(jaq -r 'select(.target.name=="idna")|.filenames[]|select(endswith(".rlib"))' "$out/libs")
lib="$CARGO_TARGET_DIR/x86_64-unknown-linux-musl/debug"
sha256sum "$idna" "$lib/liblibunicode_rust.rlib" "$build/lib/liblagom-unicode.so"
rustc --edition=2024 -Clinker=clang++ -Clink-arg=-fuse-ld=lld -Dwarnings -Ctarget-cpu=x86-64-v2 -Ctarget-feature=-crt-static \
    -L dependency="$CARGO_TARGET_DIR/debug/deps" -L dependency="$lib/deps" \
    --extern idna="$idna" --extern libunicode_rust="$lib/liblibunicode_rust.rlib" \
    -L native="$build/lib" -Clink-arg=-llagom-unicode -Clink-arg=-llagom-ak \
    "$here/idna.rs" -o "$out/idna-compare"
llvm-nm -Du "$out/idna-compare" >"$out/symbols"
rg ' U unicode_rust_idna_to_ascii$' "$out/symbols"
"$out/idna-compare" "$IDNA_TEST"
