#!/bin/sh
set -eu
data=$1/build/$2/icu4x
digest=25ab2651a1a874dd62a727d3c213d7c6bf0fc269b09d2937f0499b82d99fa58e
zip=$1/build/cache/icu4x/cldr-$digest.zip
printf '%s  %s\n' "$digest" "$zip" \
    7bc0c8cf37b79a13cb3f8d1176bf8a75e512c853e00a25168121d0a88bf9a4e9 "$data/node-locale-metadata.h" \
    b80a5bcccc441ee5e104e13486850bcfd1b6da643ac018f14fe0e40b2095b8d0 "$data/node-collation-keywords.h" | sha256sum -c - >&2
currencies=$(unzip -p "$zip" cldr-bcp47/bcp47/currency.json)
likely=$(unzip -p "$zip" cldr-core/supplemental/likelySubtags.json)
systems=$(unzip -p "$zip" cldr-core/supplemental/numberingSystems.json)
printf '%s\n' '#include <string_view>'
cat "$data/node-locale-metadata.h" "$data/node-collation-keywords.h"
here=$(dirname "$0")
exec jaq -ser -f "$here/keyword-values.jaq" <<EOF
$currencies
$systems
$likely
EOF
