#!/bin/sh
set -eu
export LC_ALL=C
stage=$1
cargo=cargo/build/x86_64-unknown-linux-musl/release
ninja -f "$stage/trial.ninja" -j "$CPU_SLOT_COUNT" "$cargo/liblibwebview_rust.a" "$cargo/liblibfetch_rust.a"
relink() {
    component=$1 lib=$2 count=$3
    ninja -t commands -s "lib/liblagom-$lib.so.0.1.0" >"$stage/link"
    test "$(wc -l <"$stage/link")" -eq 1
    rg -o "Libraries/$component/CMakeFiles/[^ ]+[.]o\\b" "$stage/link" >"$stage/units"
    test "$(wc -l <"$stage/units")" -eq "$count"
    set --
    while IFS= read -r unit; do
        set -- "$@" "$unit"
    done <"$stage/units"
    echo "compiling $# $component objects"
    ninja -t commands -s "$@" >"$stage/jobs"
    test "$(wc -l <"$stage/jobs")" -eq "$#"
    tr "\n" "\000" <"$stage/jobs" >"$stage/compile"
    xargs -0 -n 1 -P "$CPU_SLOT_COUNT" sh -ec <"$stage/compile"
    sh -e "$stage/link"
}
relink LibFetch fetch 55
relink LibWebView webview 169
