#!/bin/sh
set -eu
: "${TMPDIR:?}" "${LADYBIRD_ROOT:?}" "${NODE_BUILD:?}"
test "$(hostname)" = threadripper
export LC_ALL=C
root=$PWD/oracle/harness
p=$root/engine-page
u=Libraries/LibUnicode
donor=$LADYBIRD_ROOT
build=$donor/Build/release
ports=$donor/Build/release-deps/x64-linux-dynamic
export LD_LIBRARY_PATH="$build/lib:$ports/lib"
d=$(mktemp -d "$TMPDIR/subtags.XXXXXXXX")
interrupt() {
    trap - EXIT
    trap : HUP INT QUIT TERM
    echo 'Interrupted. Removing the partial subtag comparison.' >&2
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
git -C "$donor" rev-parse HEAD
git -C "$donor" diff --exit-code HEAD -- "$u/Locale.cpp" "$u/ICU.cpp" "$u/UnicodeKeywords.cpp" "$u/DisplayNames.cpp" "$u/ListFormat.cpp" Cargo.lock
sha256sum "$donor/$u/Locale.cpp" "$donor/$u/UnicodeKeywords.cpp" "$donor/$u/ICU.cpp" "$donor/$u/DisplayNames.cpp" "$donor/$u/ListFormat.cpp" "$donor/Cargo.lock" \
    "$build/lib/liblagom-unicode.so" "$ports/lib/libicuuc.so.78.3" "$ports/lib/libicudata.so.78.3"

zip=cldr-25ab2651a1a874dd62a727d3c213d7c6bf0fc269b09d2937f0499b82d99fa58e
cp "$NODE_BUILD/build/cache/icu4x/$zip.zip" "$d/data.zip"
printf '%s  %s\n' "${zip#cldr-}" "$d/data.zip" | sha256sum -c -
unzip -q "$d/data.zip" cldr-core/supplemental/likelySubtags.json \
    cldr-core/supplemental/aliases.json cldr-core/scriptMetadata.json -d "$d"
cat "$d/cldr-core/supplemental/likelySubtags.json" "$d/cldr-core/supplemental/aliases.json" \
    "$d/cldr-core/scriptMetadata.json" >"$d/metadata"
jaq -ers -f "$root/engine-closure/likely-subtags.jaq" "$d/metadata" >"$d/tags"
sort -u "$d/tags" > "$d/corpus"
printf '%s  %s\n' 203edb7391dea8bd87c75973771c5b90741eb5376f85d3d4c923a95d171a4465 "$d/corpus" | sha256sum -c -
mkdir -p "$d/$u"
cp "$donor/$u/Locale.cpp" "$donor/$u/UnicodeKeywords.cpp" "$donor/$u/ICU.cpp" "$donor/$u/DisplayNames.cpp" "$donor/$u/ListFormat.cpp" "$d/$u/"
sh "$p/currency-symbols.sh" "$NODE_BUILD" >"$d/$u/currency-symbols.h"
printf '%s  %s\n' e3dff08b67e52f0ca64e6d9685143550197f68ff39687412ef4d6064255b662f "$d/$u/currency-symbols.h" | sha256sum -c -
patch -s --batch --forward -F0 -d "$d" -p1 <"$p/display-labels.patch"
patch -s --batch --forward -F0 -d "$d" -p1 <"$p/list-format.patch"
patch -s --batch --forward -F0 -d "$d" -p1 <"$p/keyword-values.patch"
sh "$p/keyword-values.sh" "$NODE_BUILD" x86_64-unknown-linux-musl >"$d/$u/keyword-values.h"
printf '%s  %s\n' 230f29028647bce96d65f3f752ddb4c28957a4d4ede144699fba7439bce21e96 "$d/$u/keyword-values.h" | sha256sum -c -
cp "$donor/Cargo.lock" "$d/Cargo.lock"
for patch in normalization casing locale-subtags; do
    GIT_CEILING_DIRECTORIES="$TMPDIR" git -C "$d" apply --no-index \
        --include=Cargo.lock --include="$u/Locale.cpp" --include="$u/ICU.cpp" "$p/$patch.patch"
done
cp "$d/Cargo.lock" "$d/donor.lock"
archive=$NODE_BUILD/build/x86_64-unknown-linux-musl/icu4x/libnode_icu4x.a
cp "$NODE_BUILD/rust/icu4x/node-icu4x.h" "$d/$u/"
printf '%s  %s\n' b057250b56dd0786ae8bf2ab9fa15951e9a4afe4f0b9335b68ae3fd570db446d "$archive" \
    64be4577e8a73cae0f4c8652b6432b11dd326da26344235205ffd691a48c21d0 "$d/$u/node-icu4x.h" | sha256sum -c -
sh "$p/locale-aliases.sh" "$NODE_BUILD" >"$d/locale_aliases.rs"
printf '%s  %s\n' 32d58604cf9badddaa5886919e962642451acad3875cffebebf0fa8232d2ca21 "$d/locale_aliases.rs" | sha256sum -c -
sh "$p/numbering.sh" "$NODE_BUILD" >"$d/numbering_data.rs"
printf '%s  %s\n' 99cdec32f108a46169fb9d8bc7db14d4c97cb7f65dcb7356e058ba892ae8c6dc "$d/numbering_data.rs" | sha256sum -c -
cp "$NODE_BUILD/build/x86_64-unknown-linux-musl/icu4x/locale_aliases.rs" "$d/keyword_aliases.rs"
printf '%s  %s\n' 790a1ab64e966c4f7ca3c968d227f0d14371a31524b54eebf6f500b81eeb1431 "$d/keyword_aliases.rs" | sha256sum -c -
sh "$p/quotation.sh" "$NODE_BUILD" >"$d/quotation_data.rs"
printf '%s  %s\n' 4b0b3aa75228f3b5c329e15668b87c8a4e77cc1b37fec0abdc515e2bd66dfd89 "$d/quotation_data.rs" | sha256sum -c -
cp "$p/locale-subtags.rs" "$d/lib.rs"
cat >"$d/Cargo.toml" <<'TOML'
[workspace]
[package]
name = "subtags-test"
version = "0.1.0"
edition = "2024"
[lib]
path = "lib.rs"
crate-type = ["cdylib"]
[dependencies]
icu_locale = { version = "=2.2.0", default-features = false, features = ["compiled_data"] }
TOML

# Keep the standalone adapter's Rust runtime separate from the node-build archive.
export RUSTC_WRAPPER='' CARGO_TARGET_DIR="$d/target" RUSTFLAGS="-C target-feature=-crt-static"
cargo +1.98.0 metadata --offline --format-version 1 --manifest-path "$d/Cargo.toml" >"$d/metadata.json"
for name in Cargo donor; do
    jaq --from toml -r '.package[] | select(.source) | [.name, .version, .source, .checksum] | @tsv' \
        "$d/$name.lock" >"$d/$name.packages"
    sort -u "$d/$name.packages" >"$d/$name.sorted"
done
test -s "$d/Cargo.sorted"
comm -23 "$d/Cargo.sorted" "$d/donor.sorted" >"$d/unpinned"
test ! -s "$d/unpinned"
cargo +1.98.0 build --offline --locked -j2 --release --manifest-path "$d/Cargo.toml"

reject_symbols() (
    status=0
    rg "$@" || status=$?
    test "$status" = 1
)
compile() {
    clang++ -std=c++23 -Werror -Wall -Wextra -Wno-unqualified-std-cast-call -Wno-user-defined-literals -Wno-unknown-warning-option \
        -iquote "$d/$u" -I"$donor" -I"$donor/Libraries" -I"$build" -I"$build/Libraries" -isystem "$ports/include" -c "$1" -o "$2"
}
compile "$root/engine-closure/likely-subtags.cpp" "$d/test.o"
compile "$donor/$u/Locale.cpp" "$d/control.o"
compile "$d/$u/Locale.cpp" "$d/replacement.o"
for file in control replacement; do
    llvm-nm -uC "$d/$file.o" >"$d/$file.undefined"
done
rg 'Locale::addLikelySubtags' "$d/control.undefined"
rg 'Locale::minimizeSubtags' "$d/control.undefined"
rg 'Locale::getAvailableLocales' "$d/control.undefined"
rg 'LocaleBuilder::build' "$d/control.undefined"
rg ' U manganese_likely_subtags$' "$d/replacement.undefined"
for call in uscript_getCode uscript_getUsage uscript_isRightToLeft; do
    rg "${call}_" "$d/control.undefined"
done
rg 'Unicode::script_from_string' "$d/replacement.undefined"
reject_symbols 'LikelySubtags|minimizeSubtags|Locale::getAvailableLocales|LocaleBuilder::|uscript_' "$d/replacement.undefined"
link() {
    name=$1
    shift
    clang++ "$@" -L"$build/lib" -L"$ports/lib" -Wl,-rpath,"$build/lib" -Wl,-rpath,"$ports/lib" \
        -llagom-unicode -llagom-ak -licui18n -licuuc -licudata -ldl -lpthread -lm -o "$d/$name"
}
compile "$donor/$u/ICU.cpp" "$d/data-control.o"
compile "$d/$u/ICU.cpp" "$d/data-replacement.o"
for name in control replacement; do
    llvm-nm -uC "$d/data-$name.o" >"$d/data-$name.undefined"
done
for call in ulocdata_open ulocdata_getDelimiter ulocdata_close; do
    rg "${call}_" "$d/data-control.undefined"
done
for call in 'Locale::canonicalize(' 'uloc_toLegacyKey_' 'uloc_toUnicodeLocaleType_'; do
    rg -F "$call" "$d/data-control.undefined"
done
reject_symbols 'ulocdata_|Locale::canonicalize\(|uloc_toLegacyKey_|uloc_toUnicodeLocaleType_' "$d/data-replacement.undefined"
rg ' U node_icu4x_canonicalize_locale$' "$d/data-replacement.undefined"
rg ' U manganese_quotation_marks$' "$d/data-replacement.undefined"
compile "$donor/$u/DisplayNames.cpp" "$d/labels-control.o"
compile "$d/$u/DisplayNames.cpp" "$d/labels-replacement.o"
for name in control replacement; do
    llvm-nm -uC "$d/labels-$name.o" >"$d/labels-$name.undefined"
done
for call in LocaleBuilder::setRegion LocaleBuilder::setScript; do
    rg -F "$call" "$d/labels-control.undefined"
done
rg ' U ucurr_getName_78$' "$d/labels-control.undefined"
for call in standard_display_names dialect_display_names; do
    rg -F "LocaleData::$call(" "$d/labels-control.undefined"
done
rg -F 'DateTimePatternGenerator::getFieldDisplayName(' "$d/labels-control.undefined"
rg ' U node_icu4x_display_field$' "$d/labels-replacement.undefined"
reject_symbols 'DateTimePatternGenerator::|date_time_pattern_generator\(|LocaleBuilder::|ucurr_|_display_names\(' "$d/labels-replacement.undefined"
rg ' U node_icu4x_display_language$' "$d/labels-replacement.undefined"
rg ' U manganese_display_locale$' "$d/labels-replacement.undefined"
rg ' U node_icu4x_display_locale_name$' "$d/labels-replacement.undefined"
link control "$d/test.o" "$d/control.o" "$d/data-control.o" "$d/labels-control.o"
link_adapter() {
    link "$@" "$archive" -L"$d/target/release" -Wl,-rpath,"$d/target/release" -lsubtags_test
}
link_adapter replacement "$d/test.o" "$d/replacement.o" "$d/data-replacement.o" "$d/labels-replacement.o"
compile "$root/engine-closure/list-format.cpp" "$d/list-test.o"
compile "$donor/$u/ListFormat.cpp" "$d/list-control.o"
compile "$d/$u/ListFormat.cpp" "$d/list-replacement.o"
for name in control replacement; do
    llvm-nm -uC "$d/list-$name.o" >"$d/list-$name.undefined"
done
rg -F 'ListFormatter::createInstance(' "$d/list-control.undefined"
for call in new format drop; do
    rg " U node_icu4x_list_${call}$" "$d/list-replacement.undefined"
done
reject_symbols 'icu_[[:digit:]]+::|_78$' "$d/list-replacement.undefined"
link list-control "$d/list-test.o" "$d/list-control.o"
link_adapter list-replacement "$d/list-test.o" "$d/list-replacement.o" "$d/replacement.o" "$d/data-replacement.o" "$d/labels-replacement.o"
cp "$NODE_BUILD/rust/icu4x/src/list-locales.txt" "$d/list-locales"
printf '%s  %s\n' ecefd92147cc12290e2bdaeaaba6075a458513bee26c2a4e84a899e6a3f77cca "$d/list-locales" | sha256sum -c -
for default in en_US.UTF-8 de_DE.UTF-8 und; do
    for name in control replacement; do
        LC_ALL="$default" "$d/list-$name" "$d/list-locales" "$d/$name.lists-$default"
    done
    cmp "$d/control.lists-$default" "$d/replacement.lists-$default"
done
printf '%s  %s\n' \
    e3e3037f0acaff82828ffe3c3ecab3415202f906f239119bc4d917b594f8e0ba "$d/control.lists-en_US.UTF-8" \
    ac441036f8fae328485c636ab5011cd093b59b8df2abd2a56473ce3f512da713 "$d/control.lists-de_DE.UTF-8" \
    bdc1daf9c2136afd2d3d4e7250832c0b9216ae646ba48c669478ee25638fac67 "$d/control.lists-und" | sha256sum -c -
LC_ALL=und "$d/list-replacement" "$d/list-locales" "$d/negative.lists" --negative
status=0
cmp -s "$d/control.lists-und" "$d/negative.lists" || status=$?
test "$status" = 1
ln -s "$d/missing" "$d/list-link"
for name in control replacement; do
    for output in "$d/control.lists-und" "$d/list-link"; do
        status=0
        "$d/list-$name" "$d/list-locales" "$output" || status=$?
        test "$status" = 2
    done
done
test ! -e "$d/missing"
cmp "$d/control.lists-und" "$d/replacement.lists-und"
for name in control replacement; do
    "$d/$name" --display-labels >"$d/$name.labels"
done
test "$(wc -l <"$d/control.labels")" -eq 1871054
printf '%s  %s\n' 6106f3e2036204ea245fb8c34fd50d3505cf21b3006379b55495723c2ddc6518 "$d/control.labels" | sha256sum -c -
cmp "$d/control.labels" "$d/replacement.labels"
"$d/replacement" --display-labels --negative >"$d/negative.labels"
status=0
diff -U0 "$d/control.labels" "$d/negative.labels" >"$d/changed.labels" || status=$?
test "$status" = 1
test "$(rg -c '^[+-][^+-]' "$d/changed.labels")" = 2
rg '^-en\tregion\tUS\tUnited States$' "$d/changed.labels"
rg '^\+en\tregion\tUS\tUnited Kingdom$' "$d/changed.labels"
unzip -p "$d/data.zip" 'cldr-dates-full/main/*/dateFields.json' >"$d/fields.json"
jaq -er '.main | keys[] | ., (split("-") | select(length == 3 and (.[1]|length) == 4) | .[0] + "-" + .[2])' \
    "$d/fields.json" >"$d/field-tags"
jaq -er '.supplemental.likelySubtags | keys[] | select(contains("-"))' \
    "$d/cldr-core/supplemental/likelySubtags.json" >>"$d/field-tags"
sort -u "$d/field-tags" >"$d/field-locales"
printf '%s  %s\n' 2f351276e1b50adc23ccf92d2f43734b1c9dc532716b70851d6ce359346f4c27 "$d/field-locales" | sha256sum -c -
for default in en_US.UTF-8 de_DE.UTF-8 und; do
    for name in control replacement; do
        LC_ALL="$default" "$d/$name" --field-labels "$d/field-locales" >"$d/$name.fields-$default"
    done
    test "$(wc -l <"$d/control.fields-$default")" -eq 175212
    cmp "$d/control.fields-$default" "$d/replacement.fields-$default"
done
printf '%s  %s\n' \
    3a6d2a82276f0b51cbbd725c37dfadfe24e13471e1100eb5b4fdf723cb60b6b2 "$d/control.fields-en_US.UTF-8" \
    65fb2c7eb71b2b90f79f7f43549a59c51891b61b17b35bc90c378d5b5127e517 "$d/control.fields-de_DE.UTF-8" \
    889a07ae4a50c5804d531a54bdff7f846d8ebc1d84dd7e54e5cd8844d25658cb "$d/control.fields-und" | sha256sum -c -
LC_ALL=und "$d/replacement" --field-labels "$d/field-locales" --negative >"$d/negative.fields"
status=0
diff -U0 "$d/control.fields-und" "$d/negative.fields" >"$d/changed.fields" || status=$?
test "$status" = 1
test "$(rg -c '^[+-][^+-]' "$d/changed.fields")" = 2
rg '^-en\tyear\t0\t0079006500610072$' "$d/changed.fields"
rg '^\+en\tyear\t0\t006d006f006e00740068$' "$d/changed.fields"
unzip -p "$d/data.zip" 'cldr-localenames-full/main/*/languages.json' >"$d/languages.json"
unzip -p "$d/data.zip" 'cldr-localenames-full/main/*/variants.json' >"$d/variants.json"
jaq -er '.main[] | .localeDisplayNames.languages | keys[] | select(contains("-alt-") | not)' \
    "$d/languages.json" >"$d/languages"
jaq -er '.main[] | .localeDisplayNames.variants | keys[] | "en-" + ascii_downcase' \
    "$d/variants.json" >"$d/variants"
sort -u "$d/languages" >"$d/names"
sort -u "$d/variants" >>"$d/names"
test "$(wc -l <"$d/names")" -eq 806
for name in control replacement; do
    "$d/$name" --language-labels "$d/names" >"$d/$name.language"
done
test "$(wc -l <"$d/control.language")" -eq 1543785
printf '%s  %s\n' f640a1e04f819e356d63ef096f036822873d43073d4fdde95e37704022ca13b2 "$d/control.language" | sha256sum -c -
cmp "$d/control.language" "$d/replacement.language"
"$d/replacement" --language-labels "$d/names" --negative >"$d/negative.language"
status=0
diff -U0 "$d/control.language" "$d/negative.language" >"$d/changed.language" || status=$?
test "$status" = 1
test "$(rg -c '^[+-][^+-]' "$d/changed.language")" = 2
rg '^-en\ten-US\tEnglish \(United States\)\tAmerican English$' "$d/changed.language"
rg '^\+en\ten-US\tEnglish \(United States\)\tEnglish \(United States\)$' "$d/changed.language"
for name in control replacement; do
    "$d/$name" --currency-labels >"$d/$name.currency"
done
test "$(wc -l <"$d/control.currency")" -eq 319272
printf '%s  %s\n' 68f916f8b0464a149d860fa4f666afbad81be847df473e725276a7c89ccc87b1 "$d/control.currency" | sha256sum -c -
cmp "$d/control.currency" "$d/replacement.currency"
"$d/replacement" --currency-labels --negative >"$d/negative.currency"
status=0
diff -U0 "$d/control.currency" "$d/negative.currency" >"$d/changed.currency" || status=$?
test "$status" = 1
test "$(rg -c '^[+-][^+-]' "$d/changed.currency")" = 2
rg '^-en\tUSD\tUS Dollar\t\$\t\$$' "$d/changed.currency"
rg '^\+en\tUSD\tUS Dollar\t\$\t€$' "$d/changed.currency"
for name in control replacement; do
    "$d/$name" --canonical-tags >"$d/$name.canonical"
done
test "$(wc -l <"$d/control.canonical")" -eq 9326
printf '%s  %s\n' a79deaa4e0e1a3570a11bf29c02e852b09c9362d3ece411016f07e910e8e0c38 "$d/control.canonical" | sha256sum -c -
cmp "$d/control.canonical" "$d/replacement.canonical"
# The donor expects ASCII-backed views. Its output is also the reference for UTF-16 storage.
"$d/replacement" --canonical-wide >"$d/wide.canonical"
cmp "$d/control.canonical" "$d/wide.canonical"
for name in control replacement; do
    "$d/$name" --quotation-marks "$d/corpus" >"$d/$name.marks"
done
printf '%s  %s\n' 2ba72e976b467736c1ebb622ab189be1413c2d140f92d469a75ee6b766f316d3 "$d/control.marks" | sha256sum -c -
cmp "$d/control.marks" "$d/replacement.marks"
unzip -p "$d/data.zip" 'cldr-bcp47/bcp47/*.json' >"$d/bcp47"
jaq -esr -f "$root/engine-closure/keyword-aliases.jaq" "$d/bcp47" >"$d/key-values.tsv"
printf '%s  %s\n' 130ef4ef81a17d091a47df016202d7009ab50bf256447efc27266a1799514a5c "$d/key-values.tsv" | sha256sum -c -
for call in LocaleBuilder::setUnicodeLocaleKeyword Locale::getUnicodeKeywordValue; do
    rg "$call" "$d/control.undefined"
    reject_symbols "$call" "$d/replacement.undefined"
done
rg ' U manganese_keyword_alias$' "$d/replacement.undefined"
for name in control replacement; do
    "$d/$name" --keyword-aliases "$d/key-values.tsv" >"$d/$name.aliases"
done
printf '%s  %s\n' dc72ccf85d74830474e1a855b3d683600244dcbe8be136060e8fca3bb97bb07b "$d/control.aliases" | sha256sum -c -
cmp "$d/control.aliases" "$d/replacement.aliases"
for name in control replacement; do
    "$d/$name" --script-directions >"$d/$name.directions"
    "$d/$name" "$d/corpus" "$d/$name.tsv"
    sha256sum "$d/$name.tsv"
done
printf '%s  %s\n' 34484555a6af564621f9b8465441e1c07335dffe1677db1370ea3f069e82d8d6 "$d/control.tsv" | sha256sum -c -
cmp "$d/control.tsv" "$d/replacement.tsv"
# The original donor can abort in apply_extensions_to_locale. Use the
# preceding Manganese builder as the control for the extension cases.
cat >"$d/extensions" <<'TAGS'
en-x-lvariant-usa
de-CH-x-lvariant-1994
iw-x-lvariant-abc
iw-x-lvariant-fonipa
und-t-en-us-m0-names-m0-ungegn
aam-BU-u-ca-islamicc-x-hi
en-u-co-phonebk-t-zh-x-my-key
en-x-lvariant-foo-1994
fr-CA-x-lvariant-1994-fonipa
de-CH-1901-x-lvariant-1901
de-DE-x-lvariant-deadbeef
en-x-t-u-a
TAGS
"$d/replacement" "$d/extensions" "$d/extensions.tsv"
printf '%s  %s\n' 5fa91d29eedbfa69841784704e8f66ca98a47a6c001426d9997e938c14b0cfc0 "$d/extensions.tsv" | sha256sum -c -
printf '%s  %s\n' aa7e08d44f239f697ac0fa3c0a71d727365d74f28961b400af0dfcd83a8cd515 "$d/control.directions" | sha256sum -c -
cmp "$d/control.directions" "$d/replacement.directions"
"$d/replacement" "$d/corpus" "$d/negative.tsv" --negative
status=0
diff -U0 "$d/control.tsv" "$d/negative.tsv" >"$d/changed" || status=$?
test "$status" = 1
test "$(rg -c '^[+-][^+-]' "$d/changed")" = 4
rg '^[-]en\s' "$d/changed"
rg '^[-]en-Latn-US\s' "$d/changed"

compile "$root/engine-closure/keywords.cpp" "$d/keywords.o"
compile "$donor/$u/UnicodeKeywords.cpp" "$d/original.o"
compile "$d/$u/UnicodeKeywords.cpp" "$d/candidate.o"
for name in original candidate; do
    llvm-nm -uC "$d/$name.o" >"$d/$name.undefined"
    if [ "$name" = candidate ]; then
        link_adapter "$name" "$d/keywords.o" "$d/$name.o"
    else
        link "$name" "$d/keywords.o" "$d/$name.o"
    fi
    "$d/$name" >"$d/$name.tsv"
    sha256sum "$d/$name.tsv"
done
link_adapter combined "$d/keywords.o" "$d/candidate.o" "$d/replacement.o" "$d/data-replacement.o"
"$d/combined" >"$d/combined.tsv"
for call in 'Calendar::getKeywordValuesForLocale(' 'uloc_toUnicodeLocaleType_' 'ucurr_openISOCurrencies_' 'Collator::getKeywordValues(' 'Collator::getKeywordValuesForLocale(' 'NumberingSystem::getAvailableNames(' 'NumberingSystem::getName('; do
    rg -F "$call" "$d/original.undefined"
    reject_symbols -F "$call" "$d/candidate.undefined"
done
rg ' U manganese_numbering_system$' "$d/candidate.undefined"
reject_symbols 'LocaleData::numbering_system|NumberingSystem::|ures_open' "$d/candidate.undefined"
head -n 2746 "$d/original.tsv" >"$d/inventory.tsv"
head -n 13767 "$d/original.tsv" >"$d/collations.tsv"
head -n 30228 "$d/original.tsv" >"$d/calendars.tsv"
printf '%s  %s\n' 2b1ab47c031107c4a98234188b2c865a22108340484c14360dd16a8bbf9aee10 "$d/inventory.tsv" \
    d470373d7b39ea33193d21ebd76d75e12cc245e594c0fe9adf88b2579b680689 "$d/collations.tsv" \
    777b98f1809a09bcd49c6be1a38b5323b08a5d7c157fb6b4dae5d3f339bd2833 "$d/calendars.tsv" \
    3314c5bfcd41a2be826b18dd5c6381aa776d430f42064e350112ba745d4f7f62 "$d/original.tsv" | sha256sum -c -
cmp "$d/original.tsv" "$d/candidate.tsv"
cmp "$d/original.tsv" "$d/combined.tsv"
"$d/candidate" --negative >"$d/reordered.tsv"
status=0
diff -U0 "$d/original.tsv" "$d/reordered.tsv" >"$d/reordered" || status=$?
test "$status" = 1
test "$(rg -c '^[+-][^+-]' "$d/reordered")" = 2
rg '^[+]\*\sco\sdict\scompat\s' "$d/reordered"
trap - EXIT HUP INT QUIT TERM
