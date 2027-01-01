#!/bin/sh
set -eu
: "${wpt_stage:?}" "${root:?set LADYBIRD_ROOT to the pinned checkout}" "${target:?}" "${lib:?}" "${output:?}" "${patches:?}"

cp "$root/Libraries/LibGC/Rust/src/os.rs" "$wpt_stage/os.rs"
printf '%s  %s\n' 2f48f5d2fc226421a505ae2dd38d40fcc6e3303e498014ab728cb715b10e1bb8 "$wpt_stage/os.rs" | sha256sum -c -
cp "$patches/arm_geometry.rs" "$wpt_stage/"
export CARGO_TARGET_DIR="$wpt_stage/cargo" CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
run_job cargo build --offline --locked --target "$target" -j "$CPU_SLOT_COUNT" -p libc@0.2.191 -p sha2@0.10.9 \
    --message-format=json-render-diagnostics >"$wpt_stage/geometry.json"
jaq -er 'select(.reason == "compiler-artifact") |
    [.target.name, (.filenames[] | select(endswith(".rlib")))] |
    select(length == 2) | @tsv' "$wpt_stage/geometry.json" >"$wpt_stage/rlibs"
set --
while IFS="$(printf '\t')" read -r name path; do
    case "$path" in "$CARGO_TARGET_DIR/$target/"*) ;; *) continue ;; esac
    set -- "$@" -L "dependency=${path%/*}"
    # The pinned build writes the full metadata beside each archive.
    case "$name" in libc|sha2) set -- "$@" --extern "$name=$path" --extern "$name=${path%.rlib}.rmeta" ;; esac
done <"$wpt_stage/rlibs"
run_job rustc --target "$target" --edition=2024 --crate-type=staticlib -Dwarnings -Cpanic=abort \
    --remap-path-prefix="$wpt_stage"=. "$@" "$wpt_stage/arm_geometry.rs" -o "$wpt_stage/geometry.a"
check_arm64_object "$wpt_stage/geometry.a"
run_job /usr/bin/ld.lld -m aarch64elf -static -pie -z max-page-size=16384 -z common-page-size=16384 --gc-sections \
    -o "$output/geometry" "$lib/rcrt1.o" "$lib/crti.o" "$wpt_stage/geometry.a" \
    "$lib/libc.a" "$lib/libcrabc-builtins.a" "$wpt_stage/unwind/libcrabc-unwind.a" "$lib/crtn.o"
require_static_pie "$output/geometry" "$wpt_stage" aarch64
sha256sum "$output/geometry"
