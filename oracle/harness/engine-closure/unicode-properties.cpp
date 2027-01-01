/*
 * Offline standalone comparison on Threadripper, from the Manganese root:
 * sed -n '/^# BEGIN PROOF$/,/^# END PROOF$/p' oracle/harness/engine-closure/unicode-properties.cpp | sh
 * The generated output files cover every code point and five non-scalars.
 * The two independently linked executables also compare their API results
 * against ICU4C, including case closure. The negative run must fail once.
# BEGIN PROOF
set -eu
export TMPDIR="$PWD/.work/tmp"
mkdir -p "$TMPDIR/properties"
agent-admit --memory-max 3G --wait 8m -- cpu-slot run --cpus 2 -- sh -es <<'PROOF'
set -eu
root=$PWD
donor=/home/josh/repos/laputa-systems/manganese/.work/tmp/ladybird-system
p=$root/oracle/harness/engine-page
build=$donor/Build/release
ports=$donor/Build/release-deps/x64-linux-dynamic
d=$(mktemp -d "$TMPDIR/properties/run.XXXXXXXX")
echo "proof_dir=$d"
test "$(hostname)" = threadripper
test "$(git -C "$donor" rev-parse HEAD)" = "$(cat oracle/harness/wpt/ladybird.rev)"
git -C "$donor" diff --exit-code HEAD -- Libraries/LibUnicode/CharacterTypes.cpp
sha256sum "$donor/Libraries/LibUnicode/CharacterTypes.cpp" "$donor/Cargo.lock" "$ports/lib/libicuuc.so.78.3" "$ports/lib/libicudata.so.78.3"
export LD_LIBRARY_PATH="$build/lib:$ports/lib"
mkdir -p "$d/Libraries/LibUnicode"
cp "$donor/Libraries/LibUnicode/CharacterTypes.cpp" "$d/Libraries/LibUnicode/"
patch --batch --forward -F0 -d "$d" -p1 < "$p/unicode-properties.patch" > "$d/patch.log"
cat "$d/patch.log"
if grep -Ei 'fuzz|offset' "$d/patch.log"; then exit 1; fi
cat > "$d/Cargo.toml" <<'TOML'
[workspace]
[package]
name = "properties-test"
version = "0.1.0"
edition = "2024"
[lib]
path = "lib.rs"
crate-type = ["staticlib"]
[dependencies]
icu_properties = "=2.2.0"
TOML
cp "$p/unicode-properties.rs" "$d/lib.rs"
cp "$donor/Cargo.lock" "$d/Cargo.lock"
export RUSTC_WRAPPER= CARGO_TARGET_DIR="$d/target"
cargo +1.98.0 build --offline -j2 --release --manifest-path "$d/Cargo.toml"
python3 - "$donor/Cargo.lock" "$d/Cargo.lock" <<'PYLOCK'
import sys, tomllib
with open(sys.argv[1], 'rb') as f: donor = tomllib.load(f)['package']
with open(sys.argv[2], 'rb') as f: test = tomllib.load(f)['package']
pinned = {(p['name'], p['version'], p.get('checksum')) for p in donor}
unpinned = [(p['name'], p['version']) for p in test if 'source' in p and (p['name'], p['version'], p.get('checksum')) not in pinned]
if unpinned: raise SystemExit(f'unpinned packages: {unpinned}')
print(f"locked registry packages verified: {sum('source' in p for p in test)}")
PYLOCK
cargo +1.98.0 build --offline --locked -j2 --release --manifest-path "$d/Cargo.toml"
compile() {
 clang++ -std=c++23 -Werror -Wall -Wextra -Wno-unqualified-std-cast-call -Wno-user-defined-literals -Wno-unknown-warning-option \
   -I"$donor" -I"$donor/Libraries" -I"$build" -I"$build/Libraries" -isystem "$ports/include" -c "$1" -o "$2"
}
compile "$root/oracle/harness/engine-closure/unicode-properties.cpp" "$d/test.o"
compile "$donor/Libraries/LibUnicode/CharacterTypes.cpp" "$d/original.o"
compile "$d/Libraries/LibUnicode/CharacterTypes.cpp" "$d/replacement.o"
for name in original replacement; do
 set -- "$d/$name.o"
 if test "$name" = replacement; then set -- "$@" "$d/target/release/libproperties_test.a"; fi
 clang++ "$d/test.o" "$@" -L"$build/lib" -L"$ports/lib" -Wl,-rpath,"$build/lib" -Wl,-rpath,"$ports/lib" \
    -llagom-unicode -llagom-ak -licui18n -licuuc -licudata -ldl -lpthread -lm -o "$d/$name"
 "$d/$name" "$d/$name.bin" > "$d/$name.log"
 cat "$d/$name.log"
 rg -x 'ICU=78.3' "$d/$name.log"
 rg -x 'checks=129237572 failures=0 negative=0' "$d/$name.log"
 llvm-nm -C "$d/$name" | grep -q ' T Unicode::code_point_has_general_category('
 llvm-nm -uC "$d/$name.o" > "$d/$name.undefined"
done
cmp "$d/original.bin" "$d/replacement.bin"
sha256sum "$d/original.bin" "$d/replacement.bin"
rg -q 'manganese_unicode_general_category$' "$d/replacement.undefined"
rg -q 'manganese_unicode_binary_property$' "$d/replacement.undefined"
status=0
"$d/replacement" "$d/negative.bin" --negative > "$d/negative.log" || status=$?
test "$status" = 1
cat "$d/negative.log"
rg -x 'checks=129237572 failures=1 negative=1' "$d/negative.log"
PROOF
# END PROOF
*/
#include <AK/StringUtils.h>
#include <LibUnicode/CharacterTypes.h>
#include <unicode/uchar.h>
#include <unicode/uniset.h>
#include <unicode/uset.h>

#include <array>
#include <cstdio>
#include <cstring>

extern "C" u8 unicode_layout_general_category(u32);
extern "C" u8 unicode_layout_line_break_class(u32);
extern "C" u8 unicode_layout_autospace_class(u32);

static constexpr std::array<uint32_t, 8> groups {
    U_GC_LC_MASK, U_GC_L_MASK, U_GC_M_MASK, U_GC_N_MASK,
    U_GC_P_MASK, U_GC_S_MASK, U_GC_Z_MASK, U_GC_C_MASK
};
static constexpr std::array<UProperty, 11> properties {
    UCHAR_ID_START, UCHAR_ID_CONTINUE, UCHAR_EMOJI, UCHAR_EMOJI_PRESENTATION,
    UCHAR_EMOJI_MODIFIER_BASE, UCHAR_EXTENDED_PICTOGRAPHIC, UCHAR_REGIONAL_INDICATOR,
    UCHAR_VARIATION_SELECTOR, UCHAR_DEFAULT_IGNORABLE_CODE_POINT, UCHAR_WHITE_SPACE,
    UCHAR_GRAPHEME_EXTEND
};
static size_t checks = 0, failures = 0;
static bool negative = false;

static void check(u32 cp, char const* kind, unsigned id, unsigned actual, unsigned expected)
{
    if (negative && checks == 0)
        expected ^= 1;
    ++checks;
    if (actual != expected) {
        ++failures;
        if (failures <= 20)
            std::fprintf(stderr, "%s cp=%08x id=%u actual=%u expected=%u\n", kind, cp, id, actual, expected);
    }
}

int main(int argc, char** argv)
{
    if (argc != 2 && argc != 3)
        return 2;
    UVersionInfo version {};
    u_getVersion(version);
    if (version[0] != 78 || version[1] != 3) return 2;
    std::printf("ICU=%u.%u\n", version[0], version[1]);
    negative = argc == 3 && std::strcmp(argv[2], "--negative") == 0;
    if (argc == 3 && !negative)
        return 2;
    FILE* out = std::fopen(argv[1], "wb");
    if (!out)
        return 2;
    std::array<icu::UnicodeSet, U_CHAR_CATEGORY_COUNT + 8> categories;
    std::array<icu::UnicodeSet, properties.size()> binary;
    for (size_t i = 0; i < categories.size(); ++i) {
        uint32_t mask = i < U_CHAR_CATEGORY_COUNT ? U_MASK(i) : groups[i - U_CHAR_CATEGORY_COUNT];
        UErrorCode status = U_ZERO_ERROR;
        categories[i].applyIntPropertyValue(UCHAR_GENERAL_CATEGORY_MASK, static_cast<int32_t>(mask), status).closeOver(USET_CASE_INSENSITIVE).freeze();
        if (U_FAILURE(status)) return 2;
    }
    for (size_t i = 0; i < properties.size(); ++i) {
        UErrorCode status = U_ZERO_ERROR;
        binary[i].applyIntPropertyValue(properties[i], 1, status).closeOver(USET_CASE_INSENSITIVE).freeze();
        if (U_FAILURE(status)) return 2;
    }
    auto assigned = Unicode::property_from_string("Assigned"sv);
    if (!assigned.has_value()) return 2;
    auto run = [&](u32 cp) {
        auto icp = static_cast<UChar32>(cp);
        auto category = static_cast<u8>(u_charType(icp));
        std::array<unsigned char, 16> record {};
        auto put = [&](size_t bit, bool value) { if (value) record[bit / 8] |= 1u << (bit % 8); };
        check(cp, "category", 0, unicode_layout_general_category(cp), category);
        for (size_t i = 0; i < categories.size(); ++i) {
            uint32_t mask = i < U_CHAR_CATEGORY_COUNT ? U_MASK(i) : groups[i - U_CHAR_CATEGORY_COUNT];
            auto id = i < U_CHAR_CATEGORY_COUNT ? i : i + 1;
            bool base = (U_MASK(category) & mask) != 0;
            bool sensitive = Unicode::code_point_has_general_category(cp, Unicode::GeneralCategory { static_cast<u32>(id) }, CaseSensitivity::CaseSensitive);
            bool insensitive = Unicode::code_point_has_general_category(cp, Unicode::GeneralCategory { static_cast<u32>(id) }, CaseSensitivity::CaseInsensitive);
            check(cp, "category-sensitive", id, sensitive, base);
            check(cp, "category-insensitive", id, insensitive, base || categories[i].contains(icp));
            put(i * 2, sensitive);
            put(i * 2 + 1, insensitive);
        }
        for (size_t i = 0; i < properties.size(); ++i) {
            bool base = u_hasBinaryProperty(icp, properties[i]);
            bool sensitive = Unicode::code_point_has_property(cp, Unicode::Property { static_cast<u32>(properties[i]) }, CaseSensitivity::CaseSensitive);
            bool insensitive = Unicode::code_point_has_property(cp, Unicode::Property { static_cast<u32>(properties[i]) }, CaseSensitivity::CaseInsensitive);
            check(cp, "binary-sensitive", properties[i], sensitive, base);
            check(cp, "binary-insensitive", properties[i], insensitive, base || binary[i].contains(icp));
            put(76 + i * 2, sensitive);
            put(77 + i * 2, insensitive);
        }
        bool start = Unicode::code_point_has_identifier_start_property(cp);
        bool part = Unicode::code_point_has_identifier_continue_property(cp);
        check(cp, "id-start", 0, start, u_isIDStart(icp));
        check(cp, "id-part", 0, part, u_isIDPart(icp));
        put(98, start); put(99, part);
        bool is_assigned = Unicode::code_point_has_property(cp, *assigned);
        check(cp, "assigned", 0, is_assigned, u_isdefined(icp));
        check(cp, "assigned-insensitive", 0, Unicode::code_point_has_property(cp, *assigned, CaseSensitivity::CaseInsensitive), u_isdefined(icp));
        put(100, is_assigned);
        check(cp, "emoji-helper", 0, Unicode::code_point_has_emoji_property(cp), u_hasBinaryProperty(icp, UCHAR_EMOJI));
        check(cp, "emoji-presentation-helper", 0, Unicode::code_point_has_emoji_presentation_property(cp), u_hasBinaryProperty(icp, UCHAR_EMOJI_PRESENTATION));
        check(cp, "emoji-base-helper", 0, Unicode::code_point_has_emoji_modifier_base_property(cp), u_hasBinaryProperty(icp, UCHAR_EMOJI_MODIFIER_BASE));
        check(cp, "pictographic-helper", 0, Unicode::code_point_has_extended_pictographic_property(cp), u_hasBinaryProperty(icp, UCHAR_EXTENDED_PICTOGRAPHIC));
        check(cp, "regional-helper", 0, Unicode::code_point_has_regional_indicator_property(cp), u_hasBinaryProperty(icp, UCHAR_REGIONAL_INDICATOR));
        check(cp, "variation-helper", 0, Unicode::code_point_has_variation_selector_property(cp), u_hasBinaryProperty(icp, UCHAR_VARIATION_SELECTOR));
        check(cp, "ignorable-helper", 0, Unicode::code_point_has_default_ignorable_code_point_property(cp), u_hasBinaryProperty(icp, UCHAR_DEFAULT_IGNORABLE_CODE_POINT));
        check(cp, "whitespace-helper", 0, Unicode::code_point_has_white_space_property(cp), u_hasBinaryProperty(icp, UCHAR_WHITE_SPACE));
        check(cp, "mark-helper", 0, Unicode::code_point_has_mark_general_category(cp), (U_MASK(category) & U_GC_M_MASK) != 0);
        check(cp, "punctuation-helper", 0, Unicode::code_point_has_punctuation_general_category(cp), (U_MASK(category) & U_GC_P_MASK) != 0);
        check(cp, "separator-helper", 0, Unicode::code_point_has_separator_general_category(cp), (U_MASK(category) & U_GC_Z_MASK) != 0);
        check(cp, "space-helper", 0, Unicode::code_point_has_space_separator_general_category(cp), category == U_SPACE_SEPARATOR);
        check(cp, "symbol-helper", 0, Unicode::code_point_has_symbol_general_category(cp), (U_MASK(category) & U_GC_S_MASK) != 0);
        record[13] = unicode_layout_general_category(cp);
        record[14] = unicode_layout_line_break_class(cp);
        record[15] = unicode_layout_autospace_class(cp);
        if (std::fwrite(record.data(), 1, record.size(), out) != record.size()) ++failures;
    };
    for (u32 cp = 0; cp <= 0x10ffff; ++cp) run(cp);
    for (u32 cp : { 0x110000u, 0x1fffffu, 0x7fffffffu, 0x80000000u, 0xffffffffu }) run(cp);
    if (std::fclose(out)) return 2;
    std::printf("checks=%zu failures=%zu negative=%d\n", checks, failures, negative);
    return failures ? 1 : 0;
}
