#!/bin/sh
set -eu
digest=25ab2651a1a874dd62a727d3c213d7c6bf0fc269b09d2937f0499b82d99fa58e
zip=$1/build/cache/icu4x/cldr-$digest.zip
printf '%s  %s\n' "$digest" "$zip" | sha256sum -c - >&2
here=$(dirname "$0")
systems=$(unzip -p "$zip" cldr-core/supplemental/numberingSystems.json)
aliases=$(unzip -p "$zip" cldr-core/supplemental/aliases.json)
rows=$(unzip -p "$zip" 'cldr-numbers-full/main/*/numbers.json' |
    jaq -ec '.main | to_entries[] | [.key, (.value.numbers |
        [.defaultNumberingSystem, .otherNumberingSystems.native,
         (.otherNumberingSystems.traditional // .otherNumberingSystems.native),
         (.otherNumberingSystems.finance // .defaultNumberingSystem)])]')
exec jaq -ser -f "$here/numbering.jaq" <<EOF
$systems
$aliases
$rows
EOF
