// Compare the actual AK::Utf16String casing APIs with the pinned ICU4C path.
// Link this once with the original implementation and once with the overlay.
//
// Reproduce from the repository root on the pinned x86-64 Linux checkout:
//   export D=/home/josh/repos/laputa-systems/manganese/.work/tmp/ladybird-system
//   export TMPDIR="$PWD/.work/tmp" RUSTC_WRAPPER=
//   T=$(mktemp -d "$TMPDIR/utf16-casing.XXXXXXXX")
//   mkdir -p "$T/tree/Libraries/LibUnicode" "$T/crate/src"
//   cp "$D/Libraries/LibUnicode/Utf16String.cpp" "$T/tree/Libraries/LibUnicode/"
//   awk '/^--- a\/Libraries\/LibUnicode\/Utf16String.cpp/{p=1} p' oracle/harness/engine-page/utf16-casing.patch > "$T/implementation.patch"
//   (cd "$T/tree" && patch --batch -p1 -F0 < "$T/implementation.patch")
//   {
//       printf '%s\n' '[workspace]' '[package]' 'name="utf16-proof"' 'version="0.1.0"' 'edition="2024"' '[lib]' 'crate-type=["staticlib"]' '[dependencies]'
//       awk '/^\+(icu_casemap|icu_locale_core|icu_properties|writeable) = / {print substr($0,2)}' oracle/harness/engine-page/casing.patch
//   } > "$T/crate/Cargo.toml"
//   printf 'mod unicode { #[path = "%s/oracle/harness/engine-page/casing.rs"] mod casing; #[path = "%s/oracle/harness/engine-page/utf16-casing.rs"] mod utf16_casing; }\n' "$PWD" "$PWD" > "$T/crate/src/lib.rs"
//   agent-admit --memory-max 2G --wait 8m -- cpu-slot run --cpus 2 -- cargo +1.98.0 build --offline -j2 --manifest-path "$T/crate/Cargo.toml"
//   F="-O2 -std=c++23 -Werror -Wall -Wextra -Wno-unqualified-std-cast-call -Wno-unknown-warning-option -Wno-user-defined-literals -I$D -I$D/Libraries -I$D/Build/release -I$D/Build/release/Libraries -isystem $D/Build/release-deps/x64-linux-dynamic/include"
//   L="-L$D/Build/release/lib -L$D/Build/release-deps/x64-linux-dynamic/lib -Wl,-rpath,$D/Build/release/lib -Wl,-rpath,$D/Build/release-deps/x64-linux-dynamic/lib -llagom-unicode -llagom-ak -licui18n -licuuc -licudata -ldl -lpthread -lm"
//   export T D F L
//   agent-admit --memory-max 2G --wait 8m -- cpu-slot run --cpus 2 -- sh -c '
//       set -e
//       clang++ $F -c "$D/Libraries/LibUnicode/Utf16String.cpp" -o "$T/old.o"
//       clang++ $F -c "$T/tree/Libraries/LibUnicode/Utf16String.cpp" -o "$T/new.o"
//       clang++ $F -c oracle/harness/engine-closure/utf16-casing.cpp -o "$T/test.o"
//       clang++ "$T/test.o" "$T/old.o" $L -o "$T/old"
//       clang++ "$T/test.o" "$T/new.o" "$T/crate/target/debug/libutf16_proof.a" $L -o "$T/new"
//       "$T/old"
//       "$T/new"
//       rc=0; "$T/new" --negative || rc=$?; test "$rc" -eq 1
//   '
#include <AK/Utf16String.h>
#include <LibUnicode/ICU.h>
#include <unicode/locid.h>
#include <unicode/unistr.h>

#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <vector>

using Units = std::vector<u16>;

static Utf16String make(Units const& input)
{
    static u16 const dummy = 0;
    auto* data = input.empty() ? &dummy : input.data();
    return Utf16String::from_utf16({ reinterpret_cast<char16_t const*>(data), input.size() });
}

static Units units(Utf16String const& s)
{
    Units out;
    auto view = s.utf16_view();
    for (size_t i = 0; i < view.length_in_code_units(); ++i)
        out.push_back(view.code_unit_at(i));
    return out;
}

static void print_units(Units const& s)
{
    for (auto c : s)
        std::fprintf(stderr, " %04x", c);
}

static size_t cases = 0;
static size_t failures = 0;
static bool sabotage = false;

static void check(Units const& input, Optional<Utf16View> const& locale = {})
{
    auto source = make(input);
    Optional<Unicode::LocaleData&> data;
    if (locale.has_value())
        data = Unicode::LocaleData::for_locale(*locale);
    for (int op = 0; op != 3; ++op) {
        auto old = Unicode::icu_string(source);
        // The original default-locale ASCII fast path is independent of ICU's default locale.
        if (op != 2 && source.has_ascii_storage() && !locale.has_value()) {
            auto ascii = op == 0 ? source.to_ascii_lowercase() : source.to_ascii_uppercase();
            old = Unicode::icu_string(ascii);
        } else if (op == 0) {
            data.has_value() ? old.toLower(data->locale()) : old.toLower();
        } else if (op == 1) {
            data.has_value() ? old.toUpper(data->locale()) : old.toUpper();
        } else {
            old.foldCase();
        }
        auto expected = units(Unicode::icu_string_to_utf16_string(old));
        auto actual = units(op == 0 ? source.to_lowercase(locale) : op == 1 ? source.to_uppercase(locale) : source.to_casefold());
        if (sabotage && cases == 0)
            expected.push_back(0xbeef);
        ++cases;
        if (actual != expected) {
            ++failures;
            if (failures <= 20) {
                std::fprintf(stderr, "mismatch op=%d input:", op);
                print_units(input);
                std::fprintf(stderr, " old:");
                print_units(expected);
                std::fprintf(stderr, " new:");
                print_units(actual);
                std::fputc('\n', stderr);
            }
        }
    }
}

int main(int argc, char** argv)
{
    sabotage = argc == 2 && std::strcmp(argv[1], "--negative") == 0;
    UErrorCode error = U_ZERO_ERROR;
    icu::Locale::setDefault(icu::Locale::getRoot(), error);
    if (U_FAILURE(error))
        return 2;
    for (unsigned cp = 0; cp <= 0x10ffff; ++cp) {
        if (cp >= 0xd800 && cp <= 0xdfff)
            continue;
        if (cp < 0x10000)
            check({ static_cast<u16>(cp) });
        else {
            unsigned v = cp - 0x10000;
            check({ static_cast<u16>(0xd800 + (v >> 10)), static_cast<u16>(0xdc00 + (v & 1023)) });
        }
    }
    std::vector<Units> samples {
        {}, { 'a', 'Z', 0, 'I' }, { 0xdf, ' ', 0xfb03 }, { 0x130 },
        { 0x39f, 0x3a3, ' ', 0x39f, 0x3a3, 0x391 },
        { 0x3ac, 0x3b9, ' ', 0x3ae }, { 'I', 0x307, ' ', 'I', 0x301 },
        { 'i', 0x307 }, { 0xd800 }, { 0xdc00 }, { 0xd800, 0xd800, 0xdc00, 0xdc00 },
        { 0x39f, 0x3a3, 0xd800, 0x391 }, { 'I', 0xd800, 0x307 },
        { 0xd801, 0xdc28, 0xdc00, 0xd801, 0xdc00 },
    };
    std::vector<Units> locales { {}, { 't', 'r' }, { 'a', 'z', '-', 'L', 'a', 't', 'n' }, { 'l', 't', '-', 'L', 'T' }, { 'e', 'l' }, { 'n', 'o', 't', '_', 'a', '_', 'l', 'o', 'c', 'a', 'l', 'e' }, { 0xd800 }, { 't', 'r', 0, 'x' } };
    for (auto const* default_name : { "", "tr", "lt", "el" }) {
        error = U_ZERO_ERROR;
        icu::Locale::setDefault(icu::Locale(default_name), error);
        if (U_FAILURE(error))
            return 2;
        for (auto const& sample : samples) {
            check(sample);
            for (auto const& name : locales) {
                auto locale = make(name);
                check(sample, locale.utf16_view());
            }
        }
    }
    std::printf("cases=%zu failures=%zu negative=%d\n", cases, failures, sabotage);
    return failures ? 1 : 0;
}
