#!/bin/sh
# Join a verified linker snapshot to local vcpkg package metadata by archive bytes.
set -eu

usage() {
    echo 'Usage: sh native.sh SNAPSHOT REPLAY_LOG VCPKG_BINARY_CACHE'
    echo 'SNAPSHOT contains manganese-crabc, browser.trace and inputs from link_trace.py.'
    echo 'Use a vcpkg replay log with package ABI lines and the matching local ZIP archives.'
    echo 'Set TMPDIR to checkout scratch. Requires jaq, llvm-readelf, llvm-ar, rg, unzip and Python 3.'
    echo 'Writes retained vcpkg archives as TSV. This does not grant redistribution approval.'
    echo 'Run on Threadripper under agent-admit and cpu-slot. Discard partial output on interruption.'
}
case "$#:${1-}" in
    0:|1:-h|1:--help) usage; exit 0 ;;
    1:-v|1:--version) sha256sum "$0"; exit 0 ;;
    3:*) ;;
    *) usage >&2; exit 2 ;;
esac
test "$(hostname)" = threadripper || { echo 'expected Threadripper' >&2; exit 1; }
here=$(dirname "$0")
# shellcheck source=oracle/harness/wpt/linux/jobs.sh
. "$here/../wpt/linux/jobs.sh"
wpt_stage=$(mktemp -d "${TMPDIR:?use checkout scratch}/native.XXXXXXXX")
stage=$wpt_stage
run_job python3 -B "$here/link_trace.py" --verify "$1/inputs" --sections \
    "$1/manganese-crabc" "$1/browser.trace" >"$stage/report"
# The dollar references belong to jaq.
# shellcheck disable=SC2016
jaq -er --slurpfile proof "$1/inputs/manifest.json" '
    .retained | keys | map(split("(")[0]) | group_by(.)[] |
    .[0] as $path | select($path|contains("/vcpkg/ports/x64-linux/lib/")) |
    [($path|split("/")[-1]), length, $proof[0].sha256[$path], $proof[0].inventory.binary_sha256] | @tsv
' "$stage/report" >"$stage/expected"
awk '/:x64-linux@.* package ABI: / {
    name=$1; sub(/\[.*|:.*/, "", name); print name, $NF
}' "$2" >"$stage/packages"
while read -r port abi; do
    case "$port" in ''|*[!a-z0-9-]*) echo 'invalid port name' >&2; exit 1 ;; esac
    case "$abi" in *[!a-f0-9]*) echo 'invalid package ABI' >&2; exit 1 ;; esac
    test "${#abi}" -eq 64 || { echo 'expected a SHA-256 package ABI' >&2; exit 1; }
    zip="$3/$(printf '%.2s' "$abi")/$abi.zip"
    unzip -Z1 "$zip" >"$stage/list"
    while read -r archive count hash binary; do
        case "$archive" in ''|*[!A-Za-z0-9_.+-]*) echo 'invalid archive name' >&2; exit 1 ;; esac
        rg -Fxq "lib/$archive" "$stage/list" || continue
        unzip -p "$zip" "lib/$archive" >"$stage/library"
        # The libpng package stores libpng.a as a relative symlink.
        if test "$archive" = libpng.a && printf '%s' libpng16.a | cmp -s - "$stage/library"; then
            unzip -p "$zip" lib/libpng16.a >"$stage/library"
        fi
        actual=$(sha256sum <"$stage/library")
        test "${actual%% *}" = "$hash" || continue
        unzip -p "$zip" "share/$port/vcpkg.spdx.json" >"$stage/spdx"
        unzip -p "$zip" "share/$port/copyright" >"$stage/notice"
        test -s "$stage/notice" || { echo "empty notice: $port" >&2; exit 1; }
        notice=$(sha256sum <"$stage/notice")
        # The port name and ABI are passed as data.
        # shellcheck disable=SC2016
        metadata=$(jaq -er --arg name "$port" --arg abi "$abi" '
            .packages | select(.[0].name==$name and .[1].name==($name+":x64-linux") and .[1].versionInfo==$abi) |
            select(.[2:]|all(.[]; .downloadLocation|type=="string" and length>0 and .!="NONE" and .!="NOASSERTION")) |
            [.[0].name, .[0].versionInfo, .[0].licenseConcluded, (.[2:]|map(.downloadLocation)|join(" "))] |
            select(all(.[]; type=="string" and length>0 and .!="NOASSERTION" and .!="NONE")) | @tsv
        ' "$stage/spdx")
        package=$(sha256sum <"$zip")
        approval=unreviewed
        if [ "$port" = openssl ]; then
            approval=blocked-STUF-148
        fi
        printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n' \
            "$archive" "$count" "$hash" "$metadata" "$abi" "${notice%% *}" "${package%% *}" "$binary" "$approval"
    done <"$stage/expected"
done <"$stage/packages" >"$stage/matches"
cut -f1 "$stage/expected" | LC_ALL=C sort >"$stage/wanted"
cut -f1 "$stage/matches" | LC_ALL=C sort >"$stage/found"
diff -u "$stage/wanted" "$stage/found" >&2 || { echo 'missing or duplicate vcpkg attribution' >&2; exit 1; }
printf '# archive\tretained_pairs\tsha256\tport\tversion\tspdx_license_concluded\tupstreams\tpackage_abi\tnotice_sha256\tpackage_sha256\tbrowser_sha256\tapproved_use\n'
LC_ALL=C sort "$stage/matches"
