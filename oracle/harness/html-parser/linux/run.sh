#!/bin/sh
set -eu

: "${CPU_SLOT_COUNT:?use agent-admit and cpu-slot on Threadripper}"
: "${TMPDIR:?set TMPDIR to the checkout scratch directory}"
: "${WPT_ROOT:?set WPT_ROOT to the pinned WPT checkout}"
machine=$(hostname)
test "$machine" = threadripper
out=$(mktemp -d "$TMPDIR/parser.XXXXXXXX")
private=
job=
cleanup() {
    cleanup_rc=0
    if [ -n "$private" ]; then
        rm -f "$private/run" || cleanup_rc=1
        rmdir "$private" || cleanup_rc=1
    fi
    rm -rf "$out" || cleanup_rc=1
    return "$cleanup_rc"
}
finish() {
    trap - EXIT
    result=$1
    if ! cleanup; then
        printf '%s\n' 'Parser probe cleanup failed.' >&2
        if [ "$result" -eq 0 ]; then result=1; fi
    fi
    exit "$result"
}
interrupt() {
    trap - HUP INT TERM EXIT
    printf '%s\n' 'Interrupted. Discarding partial results. Run again for a fresh comparison.' >&2
    if [ -n "$job" ]; then
        kill -s TERM "-$job" 2>/dev/null || kill -s TERM "$job" 2>/dev/null || :
        for _ in 1 2 3 4 5; do
            kill -0 "-$job" 2>/dev/null || break
            sleep 1
        done
        kill -s KILL "-$job" 2>/dev/null || :
        wait "$job" || :
    fi
    cleanup || printf '%s\n' 'Parser probe cleanup failed.' >&2
    kill -s "$1" "$$"
}
trap 'finish "$?"' EXIT
trap 'interrupt HUP' HUP
trap 'interrupt INT' INT
trap 'interrupt TERM' TERM
run_phase() {
    setsid "$@" &
    job=$!
    wait "$job"
    job=
}

revision=$(git -C "$WPT_ROOT" rev-parse HEAD)
test "$revision" = ce7ec4ba11aa2ceac6c330dbde92af3caa1494bc
resources=html/syntax/parsing/resources
changes=$(git -C "$WPT_ROOT" status --porcelain --untracked-files=all -- "$resources")
test -z "$changes"
export LC_ALL=C PYTHONDONTWRITEBYTECODE=1 CARGO_BUILD_JOBS="$CPU_SLOT_COUNT"
export CARGO_TARGET_DIR="$TMPDIR/html-target"
here=$(dirname "$0")
cd "$here/.."
run_phase ./linux/sources.sh
export RUSTC_WRAPPER="$PWD/rustc-probe"
control=$(jaq -er '.dependencies."web-html".rev' Cargo.toml)
printf 'Vanadium control %s\n' "$control"
run_phase cargo build --locked
run_phase cargo test --locked --offline --bin parser-probe
run_phase cargo test --locked --offline --test cli
run_phase cargo build --locked --offline --release
run_phase sh linux/tokenizer.sh
run_phase cargo test --locked --offline --test tokenizer -- --show-output >"$out/debug.tokens"
run_phase cargo test --locked --offline --release --test tokenizer -- --show-output >"$out/release.tokens"
for mode in debug release; do
    grep '^{' "$out/$mode.tokens" >"$out/$mode.json"
done
cmp "$out/debug.json" "$out/release.json"
sha256sum <"$out/release.json"
jaq -e '
    def tally(i): map(.[i]) | group_by(.) | map({(.[0]): length}) | add;
    def lost(i): [to_entries[] | select(.value[0]=="match" and .value[i]!="match") | .key];
    select(length == 7046)
    | {cases:length, vanadium:tally(0), ladybird:tally(1), html5ever:tally(2),
       lost_ladybird:lost(1), lost_html5ever:lost(2)}
' "$out/release.json"

set -- "$WPT_ROOT/$resources/"*.dat
test "$#" -eq 62
for mode in debug release; do
    probe="$CARGO_TARGET_DIR/$mode/parser-probe"
    run_phase "$probe" live >"$out/$mode.live"
    run_phase "$probe" dat "$@" >"$out/$mode.tsv"
done
cmp "$out/debug.live" "$out/release.live"
cmp "$out/debug.tsv" "$out/release.tsv"
cat "$out/release.live"
sha256sum < "$out/release.tsv"
jaq -se --from tsv '
    length == 1973 and (unique_by(.[0]) | length == 1973)
    and (map(select(.[1]=="fragment" and length==2)) | length == 206)
    and (map(select(.[1]=="script-mode" and length==2)) | length == 42)
    and (map(select(length==7)) | length == 1725)
' "$out/release.tsv" >/dev/null
jaq -s --from tsv '
    def counts: group_by(.) | map({(.[0]): length}) | add;
    def lost(i): map(select(.[1]=="pass" and .[i]!="pass") | .[0]);
    map(select(length==7))
    | { documents:length, vanadium:map(.[1])|counts,
        ladybird:map(.[2])|counts, ladybird_tree:map(.[3])|counts, lost_ladybird:lost(3),
        html5ever:map(.[4])|counts, html5ever_tree:map(.[5])|counts, lost_html5ever:lost(5),
        direct:map(.[6])|counts, lost_direct:lost(6),
        projected_wins:map(select(.[3]=="pass" and .[6]!="pass")|.[6])|counts,
        direct_wins:map(select(.[6]=="pass" and .[3]!="pass")|.[0]) }
' "$out/release.tsv"

mkdir -p "$HOME/.s"
private=$(mktemp -d "$HOME/.s/mhp-XXXXXXXX")
ln -s "$out" "$private/run"
export TMPDIR="$private/run"
run_phase timeout -k 5 180 unshare -Urnp --mount-proc --kill-child python3 -B compare.py \
    "$CARGO_TARGET_DIR/release/parser-probe" "$CARGO_TARGET_DIR/debug/parser-probe"
