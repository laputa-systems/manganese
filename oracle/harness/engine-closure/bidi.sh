#!/bin/sh
set -eu
here=$(cd "$(dirname "$0")" && pwd)
overlay=$here/../engine-page
: "${TMPDIR:?}" "${UCD_ZIP:?}" "${LADYBIRD_ROOT:?}"
printf '%s  %s\n' 2066d1909b2ea93916ce092da1c0ee4808ea3ef8407c94b4f14f5b7eb263d28e "$UCD_ZIP" | sha256sum -c -
registry=${CARGO_HOME:-"$HOME/.cargo"}/registry
project=$here/../../..
. "$project/oracle/harness/wpt/linux/rust.sh"
unset LADYBIRD_LINKS_AK
cd "$LADYBIRD_ROOT"
short=$(git rev-parse --short=10 HEAD)
out=$(mktemp -d "$TMPDIR/bidi.XXXXXXXX")
for file in BidiTest.txt BidiCharacterTest.txt; do
    unzip -p "$UCD_ZIP" "$file" >"$out/$file"
done
dir=Libraries/LibWeb/Rust
mkdir -p "$out/$dir/src/layout"
for file in Cargo.lock "$dir/Cargo.toml" "$dir/src/layout/bidi.rs" "$dir/src/layout/text_transform.rs"; do
    cp "$file" "$out/$file"
done
patch --batch --forward -F0 -d "$out" -p1 <"$overlay/bidi.patch"
cp "$overlay/bidi-provider.rs" "$out/$dir/src/layout/"
ports=$PWD/Build/release-deps/x64-linux-dynamic
build=$PWD/Build/release
export CARGO_TARGET_DIR="$TMPDIR/bidi-check-$short" CARGO_PROFILE_TEST_DEBUG=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 RUSTC_WRAPPER=
export LD_LIBRARY_PATH="$build/lib:$ports/lib" CARGO_HOME="$PWD/Build/caches/cargo"
export LADYBIRD_HARFBUZZ_LIBRARY="$ports/lib/libharfbuzz.so"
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
        --overlay-src "$CARGO_HOME/registry" --overlay-src "$registry" --ro-overlay "$CARGO_HOME/registry" \
        --chdir "$PWD" -- cargo "$@"
}
echo "donor=$short"
# As in Meta/CMake/rust_crate.cmake, cfg(test) omits the incremental parser's
# callers. Use both donor test-only flags, including for dead-code expectations.
# The separate comparison and the production crate still use -Dwarnings.
run_cargo rustc --profile test --offline --locked --target x86_64-unknown-linux-musl --lib -p libweb_rust -j2 \
    --message-format=json-render-diagnostics -- -Adead_code -Aunfulfilled_lint_expectations >"$out/libs"
library() {
    jaq -r --arg name "$1" 'select(.target.name==$name) | .filenames[] | select(endswith(".rlib"))' "$out/libs"
}
bidi=$(library unicode_bidi)
props=$(library icu_properties)
test_binary=$(jaq -r 'select(.target.name=="libweb_rust" and .executable!=null)|.executable' "$out/libs")
sha256sum "$test_binary" "$bidi" "$props" "$build/lib/liblagom-unicode.so"
"$test_binary" --test-threads=2
lib="$CARGO_TARGET_DIR/x86_64-unknown-linux-musl/debug"
rustc --edition=2024 -Clinker=clang++ -Clink-arg=-fuse-ld=lld -Dwarnings -Ctarget-cpu=x86-64-v2 -Ctarget-feature=-crt-static \
    -L dependency="$CARGO_TARGET_DIR/debug/deps" -L dependency="$lib/deps" \
    --extern unicode_bidi="$bidi" --extern icu_properties="$props" \
    -L native="$build/lib" -Clink-arg=-llagom-unicode -Clink-arg=-llagom-ak \
    "$here/bidi.rs" -o "$out/bidi-compare"
llvm-nm -Du "$out/bidi-compare" >"$out/symbols"
rg ' U unicode_bidi_resolve_paragraph$' "$out/symbols"
"$out/bidi-compare" "$out/BidiCharacterTest.txt" "$out/BidiTest.txt"
