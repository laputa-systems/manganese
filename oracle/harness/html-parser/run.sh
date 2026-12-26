#!/bin/sh
set -eu

: "${CPU_SLOT_COUNT:?use agent-admit and cpu-slot on Threadripper}"
: "${TMPDIR:?set TMPDIR to the checkout scratch directory}"
: "${WPT_ROOT:?set WPT_ROOT to the pinned WPT checkout}"
test "$(hostname)" = threadripper
test "$(git -C "$WPT_ROOT" rev-parse HEAD)" = ce7ec4ba11aa2ceac6c330dbde92af3caa1494bc
resources=html/syntax/parsing/resources
changes=$(git -C "$WPT_ROOT" status --porcelain --untracked-files=all -- "$resources")
test -z "$changes"
export LC_ALL=C PYTHONDONTWRITEBYTECODE=1 CARGO_BUILD_JOBS="$CPU_SLOT_COUNT"
export CARGO_TARGET_DIR="$TMPDIR/html-target"
cd "$(dirname "$0")"
./sources.sh
export RUSTC_WRAPPER="$PWD/rustc-probe"
cargo build --locked
cargo build --locked --offline --release

out=$(mktemp -d "$TMPDIR/parser.XXXXXXXX")
set -- "$WPT_ROOT/$resources/"*.dat
test "$#" -eq 62
for mode in debug release; do
    probe="$CARGO_TARGET_DIR/$mode/parser-probe"
    "$probe" live >"$out/$mode.live"
    "$probe" dat "$@" >"$out/$mode.tsv"
done
cmp "$out/debug.live" "$out/release.live"
cmp "$out/debug.tsv" "$out/release.tsv"
cat "$out/release.live"
sha256sum "$out/release.tsv"
jaq -se --from tsv '
    length == 1973 and (unique_by(.[0]) | length == 1973)
    and (map(select(.[1]=="fragment" and length==2)) | length == 206)
    and (map(select(.[1]=="script-mode" and length==2)) | length == 42)
    and (map(select(length==6)) | length == 1725)
' "$out/release.tsv" >/dev/null
jaq -s --from tsv '
    def counts: group_by(.) | map({(.[0]): length}) | add;
    def lost(i): map(select(.[1]=="pass" and .[i]!="pass") | .[0]);
    map(select(length==6))
    | { documents:length, vanadium:map(.[1])|counts,
        ladybird:map(.[2])|counts, ladybird_tree:map(.[3])|counts, lost_ladybird:lost(3),
        html5ever:map(.[4])|counts, html5ever_tree:map(.[5])|counts, lost_html5ever:lost(5) }
' "$out/release.tsv"

mkdir -p "$HOME/.s"
short="$HOME/.s/mhp-$$"
cleanup() {
    if [ "$(readlink "$short" || :)" = "$out" ]; then unlink "$short"; fi
}
interrupt() {
    trap - HUP INT TERM EXIT
    cleanup
    kill -s "$1" "$$"
}
trap cleanup EXIT
trap 'interrupt HUP' HUP
trap 'interrupt INT' INT
trap 'interrupt TERM' TERM
ln -s "$out" "$short"
export TMPDIR="$short"
timeout -k 5 180 unshare -Urnp --mount-proc --kill-child python3 -B compare.py "$CARGO_TARGET_DIR/release/parser-probe"
