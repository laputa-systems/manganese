#!/bin/sh
# Used by the cross-build and by the static page overlay.
check_arm64_object() (
    : "${wpt_stage:?}"
    file=$1
    count=1
    case "$file" in
        *.a) llvm-ar t "$file" >"$wpt_stage/members"; count=$(wc -l <"$wpt_stage/members") ;;
    esac
    llvm-readelf -h "$file" >"$wpt_stage/headers"
    awk -v count="$count" '
        /Class:/ && $2 == "ELF64" { wide++ }
        /Data:/ && /little endian/ { little++ }
        /Type:/ && $2 == "REL" { objects++ }
        /Machine:/ && $2 == "AArch64" { arm++ }
        END { exit !(count > 0 && wide == count && little == count && objects == count && arm == count) }
    ' "$wpt_stage/headers" || fail "expected only ARM64 objects in $file"
    printf '%s %s AArch64 objects\n' "${file##*/}" "$count"
)
