#!/bin/sh
set -eu
: "${TMPDIR:?}" "${LADYBIRD_ROOT:?}"
test "$(hostname)" = threadripper
export LC_ALL=C
root=$PWD/oracle/harness
p=$root/engine-page
u=Libraries/LibUnicode
donor=$LADYBIRD_ROOT
build=$donor/Build/release
ports=$donor/Build/release-deps/x64-linux-dynamic
export LD_LIBRARY_PATH="$build/lib:$ports/lib"
d=$(mktemp -d "$TMPDIR/casing.XXXXXXXX")
interrupt() {
    trap - EXIT
    trap : HUP INT QUIT TERM
    echo 'Interrupted. Removing the partial case comparison.' >&2
    rm -rf "$d" || echo "Could not remove $d" >&2
    # ash ignores QUIT after "trap -". Exec resets caught signals to their defaults.
    exec kill -s "$1" "$$"
}
trap 'status=$?; rm -rf "$d" || echo "Could not remove $d" >&2; exit "$status"' EXIT
trap 'interrupt HUP' HUP
trap 'interrupt INT' INT
trap 'interrupt QUIT' QUIT
trap 'interrupt TERM' TERM
echo "proof_dir=$d"
pin=$(cat "$root/wpt/ladybird.rev")
revision=$(git -C "$donor" rev-parse HEAD)
case "$revision" in
    "$pin"|495196aa4ade6d55b10223dcad6c07cdad18138d) ;;
    *) echo "Unknown donor revision $revision" >&2; exit 1 ;;
esac
echo "$revision"
git -C "$donor" diff --exit-code HEAD -- "$u" Libraries/LibJS/Rust/src/unicode.rs
sha256sum "$donor/$u/String.cpp" "$donor/$u/Utf16String.cpp" "$donor/$u/CaseMapping.cpp" \
    "$build/lib/liblagom-unicode.so" "$ports/lib/libicuuc.so.78.3" "$ports/lib/libicui18n.so.78.3"
{
    printf '%s\n' '[workspace]' '[package]' 'name="case-test"' 'version="0.1.0"' 'edition="2024"' \
        '[lib]' 'path="lib.rs"' 'crate-type=["staticlib"]' '[dependencies]'
    awk '/^\+(icu_casemap|icu_locale_core|icu_properties|writeable) = / {print substr($0,2)}' "$p/casing.patch"
    printf '%s\n' '[[test]]' 'name="casing"' "path=\"$p/../engine-closure/casing.rs\""
} >"$d/Cargo.toml"
cp "$p/casing.rs" "$p/greek.rs" "$d/"
cp "$p/utf16-casing.rs" "$d/utf16_casing.rs"
cp "$p/utf8-casing.rs" "$d/utf8_casing.rs"
printf '%s\n' 'mod casing;' 'mod utf16_casing;' 'mod utf8_casing;' >"$d/lib.rs"
cp "$p/case-edits.rs" "$d/case_edits.rs"
printf '%s\n' 'use core::ffi::c_void;' 'mod case_edits;' >>"$d/lib.rs"
awk '/^pub\(crate\) struct UnicodeTextMappingOutput / {print "#[repr(C)]"; output=1}output {print}output && /^}/ {exit}' "$donor/Libraries/LibJS/Rust/src/unicode.rs" >>"$d/lib.rs"
export RUSTC_WRAPPER="" CARGO_TARGET_DIR="$d/target"
cargo +1.98.0 test --offline -j2 --manifest-path "$d/Cargo.toml" --lib --test casing
cargo +1.98.0 build --offline --locked --release -j2 --manifest-path "$d/Cargo.toml"

compile() {
    clang++ -std=c++23 -Werror -Wall -Wextra -Wno-unqualified-std-cast-call -Wno-user-defined-literals -Wno-unknown-warning-option \
        -I"$donor" -I"$donor/Libraries" -I"$build" -I"$build/Libraries" -isystem "$ports/include" -c "$1" -o "$2"
}


mkdir -p "$d/$u"
for pair in utf8-casing:String utf16-casing:Utf16String case-edits:CaseMapping; do
    tag=${pair%:*}
    unit=${pair#*:}
    source=$u/$unit.cpp
    cp "$donor/$source" "$d/$source"
    GIT_CEILING_DIRECTORIES="$TMPDIR" git -C "$d" apply --no-index --include="$source" "$p/$tag.patch"
    compile "$donor/$source" "$d/$unit-original.o"
    compile "$d/$source" "$d/$unit-replacement.o"
    for name in original replacement; do
        llvm-nm -uC "$d/$unit-$name.o" >"$d/$unit-$name.undefined"
    done
done
rg 'icu_.*::UnicodeString::toLower' "$d/Utf16String-original.undefined"
rg 'icu_.*::UnicodeString::toTitle' "$d/Utf16String-original.undefined"
rg 'CaseMap::utf8(ToLower|ToUpper|Fold)' "$d/String-original.undefined"
rg 'CaseMap::utf8ToTitle' "$d/String-original.undefined"
rg 'CaseMap::toTitle' "$d/CaseMapping-original.undefined"
rg 'manganese_utf16_casing$' "$d/Utf16String-replacement.undefined"
rg 'manganese_utf8_casing$' "$d/String-replacement.undefined"
rg 'manganese_case_mapping$' "$d/CaseMapping-replacement.undefined"
if rg -e 'icu_.*::CaseMap::' -e 'icu_.*::Edits::' -e 'UnicodeString::(toLower|toUpper|toTitle|foldCase)' "$d"/*-replacement.undefined; then exit 1; fi

for probe in utf16-casing utf8-casing titlecase case-edits; do
    compile "$root/engine-closure/$probe.cpp" "$d/$probe.o"
    case "$probe" in
        utf16-casing) fields='cases=3337704'; extra='' ;;
        utf8-casing) fields='cases=3582480'; extra=' search_cases=2356 search_failures=0' ;;
        titlecase) fields='cases=123536'; extra='' ;;
        case-edits) fields='cases=222612 limits=222516 edits=21001'; extra='' ;;
    esac
    for name in original replacement; do
        set -- "$d/$probe.o" "$d/String-$name.o" "$d/Utf16String-$name.o" "$d/CaseMapping-$name.o"
        if test "$name" = replacement; then set -- "$@" "$d/target/release/libcase_test.a"; fi
        clang++ "$@" -L"$build/lib" -L"$ports/lib" -Wl,-rpath,"$build/lib" -Wl,-rpath,"$ports/lib" \
            -llagom-unicode -llagom-ak -licui18n -licuuc -licudata -ldl -lpthread -lm -o "$d/$probe-$name"
        set --
        if test "$probe" = utf8-casing; then set -- "$d/$name.bin"; fi
        echo "$probe $name"
        "$d/$probe-$name" "$@" >"$d/$probe-$name.log" || { tail -5 "$d/$probe-$name.log" >&2; exit 1; }
        rg -Fx "$fields failures=0 negative=0$extra" "$d/$probe-$name.log"
    done
    set --
    if test "$probe" = utf8-casing; then set -- "$d/negative.bin"; fi
    status=0
    "$d/$probe-replacement" "$@" --negative >"$d/$probe-negative.log" || status=$?
    test "$status" = 1
    rg -Fx "$fields failures=1 negative=1$extra" "$d/$probe-negative.log"
done

cmp "$d/original.bin" "$d/replacement.bin"
printf '%s  %s\n' 627a884b2c61aa796379421ca33e736d790fac1af381a5870fa875cc04386b12 "$d/replacement.bin" | sha256sum -c -
ln -s "$d/missing" "$d/link"
for path in "$d/link" "$d/replacement.bin"; do
    status=0
    "$d/utf8-casing-replacement" "$path" || status=$?
    test "$status" = 2
done
test ! -e "$d/missing"
cmp "$d/original.bin" "$d/replacement.bin"
trap - EXIT HUP INT QUIT TERM
