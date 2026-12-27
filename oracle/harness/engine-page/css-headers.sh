#!/bin/sh
# Run by archives.sh in the disposable donor overlay.
set -eu
stage=$1
python=$2
build=$PWD/Build/release
css=$PWD/Libraries/LibWeb/CSS
ffi=$(jaq -ner '[inputs | select(.reason == "build-script-executed" and
    (.package_id | contains("libweb_rust_ffi_headers"))) | .out_dir] | select(length == 1) | .[0]' "$stage/artifacts")
cp "$ffi/ComputedValuesRustFFI.h" "$build/Libraries/LibWeb/"
generate() {
    stem=$1
    shift
    "$python/python3.13" -B Meta/Generators/generate_libweb_css_property_id.py \
        -h "$stem.h" -c "$stem.cpp" "$@" -j "$css/Properties.json" \
        -e "$css/Enums.json" -g "$css/LogicalPropertyGroups.json"
}
generate "$build/Libraries/LibWeb/CSS/PropertyID"
generate "$build/Libraries/LibWebCommon/CSS/PropertyList" --property-list

"$PWD/Build/ninja/usr/lib/ninja-build/bin/ninja" -C "$build" -t deps >"$stage/dependencies"
rg '^[^[:space:]]|/(CSS/(PropertyID|PropertyList)|ComputedValuesRustFFI)[.]h$' "$stage/dependencies" >"$stage/css-deps"
awk '
    /^[^[:space:]]/ { file=$1; sub(/:$/, "", file); next }
    !seen[file]++ { print file }
' "$stage/css-deps" >"$stage/css-objects"
count=$(wc -l <"$stage/css-objects")
test "$count" -eq 226 || { echo 'unexpected CSS header dependencies' >&2; exit 1; }
