#!/bin/sh
set -eu
case "$#:${1-}" in
    0:) ;;
    1:--help|1:-h)
        echo 'Usage: sh oracle/harness/engine-closure/fullwidth.sh'
        echo 'Run on Threadripper with TMPDIR, LADYBIRD_ROOT, NODE_BUILD and GRAPHEME_TEST.'
        echo 'Ctrl-C stops after the current command and discards temporary results (130).'
        echo 'A second Ctrl-C forces exit during cleanup and may leave temporary files.'
        exit 0 ;;
    *) echo 'expected no arguments, see --help' >&2; exit 2 ;;
esac
: "${TMPDIR:?}" "${LADYBIRD_ROOT:?}" "${NODE_BUILD:?}" "${GRAPHEME_TEST:?}"
test "$(hostname)" = threadripper
export LC_ALL=C
root=$PWD/oracle/harness
p=$root/engine-page
donor=$LADYBIRD_ROOT
build=$donor/Build/release
ports=$donor/Build/release-deps/x64-linux-dynamic
archive=$NODE_BUILD/build/x86_64-unknown-linux-musl/icu4x/libnode_icu4x.a
printf '%s  %s\n' e2d134d2c52919bace503ebb6a551c1855fe1a1faec18478c78fff254a1793ec "$GRAPHEME_TEST" \
    b057250b56dd0786ae8bf2ab9fa15951e9a4afe4f0b9335b68ae3fd570db446d "$archive" \
    64be4577e8a73cae0f4c8652b6432b11dd326da26344235205ffd691a48c21d0 "$NODE_BUILD/rust/icu4x/node-icu4x.h" | sha256sum -c -
u=Libraries/LibUnicode
d=
cleanup() {
    if [ -n "$d" ]; then
        rm -rf "$d" || echo "Could not remove $d" >&2
    fi
}
interrupt() {
    trap - EXIT
    for sig in HUP INT QUIT TERM; do
        trap "exec kill -s $sig $$" "$sig"
    done
    echo 'Interrupted. Removing the partial segmentation comparison.' >&2
    cleanup
    # ash ignores QUIT after "trap -". Exec resets caught signals to their defaults.
    exec kill -s "$1" "$$"
}
trap 'status=$?; cleanup; exit "$status"' EXIT
trap 'interrupt HUP' HUP
trap 'interrupt INT' INT
trap 'interrupt QUIT' QUIT
trap 'interrupt TERM' TERM
# Let mktemp report the chosen path before processing a group signal.
d=$(trap '' HUP INT QUIT TERM; exec mktemp -d "$TMPDIR/width.XXXXXXXX")
echo "proof_dir=$d"
pin=$(cat "$root/wpt/ladybird.rev")
revision=$(git -C "$donor" rev-parse HEAD)
case "$revision" in
    "$pin"|495196aa4ade6d55b10223dcad6c07cdad18138d) ;;
    *) echo "Unknown donor revision $revision" >&2; exit 1 ;;
esac
echo "$revision"
git -C "$donor" diff --exit-code HEAD -- "$u" Libraries/LibJS/Rust/src/unicode.rs
test "$(git -C "$NODE_BUILD" rev-parse HEAD)" = e4ffde3047a8540d67a456f207b3c7a9e8c8caf6
ucd=2066d1909b2ea93916ce092da1c0ee4808ea3ef8407c94b4f14f5b7eb263d28e
cldr=25ab2651a1a874dd62a727d3c213d7c6bf0fc269b09d2937f0499b82d99fa58e
cache=$NODE_BUILD/build/cache/icu4x
printf '%s  %s\n' "$ucd" "$cache/ucd-$ucd.zip" "$cldr" "$cache/cldr-$cldr.zip" | sha256sum -c -
unzip -p "$cache/ucd-$ucd.zip" auxiliary/SentenceBreakTest.txt >"$d/sentences.txt"
printf '%s  %s\n' 12cb47d028ded0c1cb8a28558f95479cbcd24559c46977015c82f3b50a1cc6e4 "$d/sentences.txt" | sha256sum -c -
unzip -p "$cache/cldr-$cldr.zip" 'cldr-segments-full/segments/*/suppressions.json' >"$d/suppression.json"
jaq -r '.segments | .identity.language as $language | .segmentations.SentenceBreak.standard[]?.suppression |
    $language + " " + (explode | map(tostring) | join(" "))' "$d/suppression.json" >"$d/suppression.txt"
sh "$p/sentence-exceptions.sh" "$NODE_BUILD" >"$d/sentence_exceptions.rs"
printf '%s  %s\n' 341224235f07d8143ab36144740f65a87216773476582ca9af79637dacf05ba4 "$d/sentence_exceptions.rs" | sha256sum -c -
cp "$p/sentence.rs" "$d/"
{
    printf '%s\n' '[workspace]' '[package]' 'name="sentence-test"' 'version="0.1.0"' 'edition="2024"' \
        '[lib]' 'path="sentence.rs"' 'crate-type=["cdylib"]' '[dependencies]'
    awk '/^\+icu_properties = / {print substr($0,2)}' "$p/casing.patch"
} >"$d/Cargo.toml"
# The independent static archives export incompatible Rust runtime symbols.
export RUSTC_WRAPPER="" CARGO_TARGET_DIR="$d/target" RUSTFLAGS="-C target-feature=-crt-static"
cargo +1.98.0 build --offline -j2 --manifest-path "$d/Cargo.toml"
lib=$d/target/debug
mkdir -p "$d/$u" "$d/Libraries/LibJS/Rust/src"
cp "$donor/Libraries/LibJS/Rust/src/unicode.rs" "$d/Libraries/LibJS/Rust/src/"
cp "$donor/$u/FullwidthMapping.cpp" "$donor/$u/Segmenter.cpp" "$d/$u/"
patch -s --batch --forward -F0 -d "$d" -p1 <"$p/fullwidth.patch"
patch -s --batch --forward -F0 -d "$d" -p1 <"$p/grapheme.patch"
compile() {
    clang++ -std=c++23 -Werror -Wall -Wextra -Wno-unqualified-std-cast-call -Wno-user-defined-literals -Wno-unknown-warning-option \
        -I"$donor" -I"$donor/Libraries" -I"$build" -I"$build/Libraries" -I"$NODE_BUILD/rust/icu4x" -isystem "$ports/include" -c "$@"
}
compile "$root/engine-closure/fullwidth.cpp" -o "$d/test.o"
compile "$donor/$u/FullwidthMapping.cpp" -o "$d/donor.o" \
    -Dunicode_apply_fullwidth_mapping=donor_apply -Dapply_fullwidth_mapping=donor_mapping
compile "$d/$u/FullwidthMapping.cpp" -o "$d/replacement.o" \
    -DSegmenter=WidthSegmenter -Dunicode_apply_fullwidth_mapping=candidate_apply -Dapply_fullwidth_mapping=candidate_mapping
compile "$d/$u/Segmenter.cpp" -o "$d/grapheme.o" -DSegmenter=WidthSegmenter
for name in replacement donor grapheme; do
    llvm-nm -uC "$d/$name.o" >"$d/$name.undefined"
done
rg 'Transliterator::createInstance' "$d/donor.undefined"
rg 'Unicode::Segmenter::create' "$d/donor.undefined"
rg 'WidthSegmenter::create' "$d/replacement.undefined"
rg 'node_icu4x_normalize' "$d/replacement.undefined"
if rg 'Transliterator|icu_[0-9]' "$d/replacement.undefined"; then exit 1; fi
rg 'node_icu4x_segment_boundaries' "$d/grapheme.undefined"
clang++ "$d/test.o" "$d/donor.o" "$d/replacement.o" "$d/grapheme.o" \
    "$archive" -L"$lib" -Wl,-rpath,"$lib" -lsentence_test \
    -L"$build/lib" -L"$ports/lib" -Wl,-rpath,"$build/lib" -Wl,-rpath,"$ports/lib" \
    -llagom-unicode -llagom-ak -licui18n -licuuc -licudata -ldl -lpthread -lm -o "$d/test"
"$d/test" "$GRAPHEME_TEST"
negative() {
    status=0
    "$d/test" "$GRAPHEME_TEST" "$1" >"$d/control" || status=$?
    test "$status" = 1
    rg -F "$2 allocations=0 injected=1" "$d/control"
}
negative --negative-text 'text=1 edits=0'
negative --negative-edit 'text=0 edits=1'

compile "$root/engine-closure/grapheme.cpp" -o "$d/segments.o"
compile "$donor/$u/Segmenter.cpp" -o "$d/original.o"
compile "$d/$u/Segmenter.cpp" -o "$d/candidate.o"
for name in original candidate; do
    set -- "$d/$name.o"
    if test "$name" = candidate; then
        set -- "$@" "$archive" -L"$lib" -Wl,-rpath,"$lib" -lsentence_test
    fi
    clang++ "$d/segments.o" "$@" -L"$build/lib" -L"$ports/lib" -Wl,-rpath,"$build/lib" -Wl,-rpath,"$ports/lib" \
        -llagom-unicode -llagom-ak -licui18n -licuuc -licudata -ldl -lpthread -lm -o "$d/$name"
    llvm-nm -uC "$d/$name.o" >"$d/$name.undefined"
done
for kind in Character Sentence; do
    rg "icu_.*::BreakIterator::create${kind}Instance" "$d/original.undefined"
    if rg "icu_.*::BreakIterator::create${kind}Instance" "$d/candidate.undefined"; then exit 1; fi
done
rg 'node_icu4x_segment_boundaries' "$d/candidate.undefined"
rg 'manganese_sentence_statuses' "$d/candidate.undefined"
compare() {
    kind=$1
    input=$2
    counts=$3
    digest=$4
    shift 4
    for name in original candidate; do
        "$d/$name" "$input" "$d/$kind-$name.bin" "$@" >"$d/$kind-$name.log"
        rg -Fx "ICU=78.3 $counts failures=0 negative=0" "$d/$kind-$name.log"
    done
    cmp "$d/$kind-original.bin" "$d/$kind-candidate.bin"
    printf '%s  %s\n' "$digest" "$d/$kind-candidate.bin" | sha256sum -c -
    status=0
    "$d/candidate" "$input" "$d/$kind-negative.bin" "$@" --negative >"$d/negative.log" || status=$?
    test "$status" = 1
    rg -Fx "ICU=78.3 $counts failures=1 negative=1" "$d/negative.log"
    cmp "$d/$kind-candidate.bin" "$d/$kind-negative.bin"
}
compare grapheme "$GRAPHEME_TEST" 'rows=766 cases=3798 checks=60971' \
    25f2779b9953aa1d59bf6618120c85f7a383394b492a613e412c7df32790792d
compare sentence "$d/sentences.txt" 'rows=512 cases=13523 checks=65358' \
    8b990fbf72bac4f3c9a4f0227503725ec4c35b00e51dc2a4307f238b8fda27c2 --sentences "$d/suppression.txt"
ln -s "$d/missing" "$d/link"
status=0
"$d/candidate" "$GRAPHEME_TEST" "$d/link" || status=$?
test "$status" = 2 && test ! -e "$d/missing" || exit 1
