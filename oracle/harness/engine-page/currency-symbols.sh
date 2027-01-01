#!/bin/sh
set -eu
digest=25ab2651a1a874dd62a727d3c213d7c6bf0fc269b09d2937f0499b82d99fa58e
zip=$1/build/cache/icu4x/cldr-$digest.zip
printf '%s  %s\n' "$digest" "$zip" | sha256sum -c - >&2
here=$(dirname "$0")
likely=$(unzip -p "$zip" cldr-core/supplemental/likelySubtags.json)
defaults=$(unzip -p "$zip" cldr-core/defaultContent.json)
rows=$(unzip -p "$zip" 'cldr-numbers-full/main/*/currencies.json' |
    jaq -ec '.main | to_entries[] | [.key, (.value.numbers.currencies |
        map_values([.symbol // "", ."symbol-alt-narrow" // ""]))]')
exec jaq -ser -f "$here/currency-symbols.jaq" <<EOF
$likely
$defaults
$rows
EOF
