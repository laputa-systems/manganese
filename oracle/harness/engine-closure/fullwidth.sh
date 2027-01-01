#!/bin/sh
set -eu
: "${TMPDIR:?}" "${LADYBIRD_ROOT:?}" "${NODE_BUILD:?}" "${GRAPHEME_TEST:?}"
root=$PWD/oracle/harness
p=$root/engine-page
d=$(mktemp -d "$TMPDIR/width.XXXXXXXX")
donor=$LADYBIRD_ROOT
build=$donor/Build/release
ports=$donor/Build/release-deps/x64-linux-dynamic
archive=$NODE_BUILD/build/x86_64-unknown-linux-musl/icu4x/libnode_icu4x.a
printf '%s  %s\n' e2d134d2c52919bace503ebb6a551c1855fe1a1faec18478c78fff254a1793ec "$GRAPHEME_TEST" \
    b057250b56dd0786ae8bf2ab9fa15951e9a4afe4f0b9335b68ae3fd570db446d "$archive" \
    64be4577e8a73cae0f4c8652b6432b11dd326da26344235205ffd691a48c21d0 "$NODE_BUILD/rust/icu4x/node-icu4x.h" | sha256sum -c -
u=Libraries/LibUnicode
mkdir -p "$d/$u"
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
    "$archive" \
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
