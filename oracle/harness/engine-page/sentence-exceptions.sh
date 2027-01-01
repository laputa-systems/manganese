#!/bin/sh
set -eu
here=$(dirname "$0")
digest=25ab2651a1a874dd62a727d3c213d7c6bf0fc269b09d2937f0499b82d99fa58e
zip=$1/build/cache/icu4x/cldr-$digest.zip
printf '%s  %s\n' "$digest" "$zip" | sha256sum -c - >&2
parents=$(unzip -p "$zip" cldr-core/supplemental/parentLocales.json)
likely=$(unzip -p "$zip" cldr-core/supplemental/likelySubtags.json)
data=$(unzip -p "$zip" 'cldr-segments-full/segments/*/suppressions.json')
exec jaq -ser -f "$here/sentence-exceptions.jaq" <<EOF
$parents
$likely
$data
EOF
