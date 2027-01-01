#!/bin/sh
set -eu
here=$(dirname "$0")
zip=icuexport-eb63a12439f3fd9199886808275900229a5638fb0ee88d3c3c528eca7b811e60
d=$(mktemp -d "${TMPDIR:?}/unicode-names.XXXXXXXX")
trap 'rm -rf "$d"' EXIT
cp "$1/build/cache/icu4x/$zip.zip" "$d/data.zip"
printf '%s  %s\n' "${zip#icuexport-}" "$d/data.zip" | sha256sum -c - >&2
unzip -q "$d/data.zip" 'uprops/small/*.toml' -d "$d"
jaq --from toml -c '
  (.binary_property[]? | {id: .uproperty_discr, long: .long_name, short: .short_name, aliases, ranges, strings}),
  ((.enum_property[]?, .mask_property[]?) | select(.short_name == "gc" or .short_name == "sc" or .short_name == "gcm") | {(.short_name): .values})
' "$d"/uprops/small/*.toml >"$d/metadata"
jaq -ers -f "$here/unicode-names.jaq" "$d/metadata"
