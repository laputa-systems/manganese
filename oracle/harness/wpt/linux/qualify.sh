#!/bin/sh
set -eu

: "${CPU_SLOT_COUNT:?use agent-admit and cpu-slot on Threadripper}"
machine=$(hostname)
test "$machine" = threadripper || { echo 'Web qualification requires Threadripper' >&2; exit 2; }
here=$(dirname "$0")
. "$here/jobs.sh"
cd "$here/../../../.."
engine=$(cd -P "${VANADIUM_ROOT:-../vanadium}" && pwd -P)
url=git+https://github.com/laputa-systems/vanadium
locked=$(jaq -er --from toml '
    [.package[] | select(.name == "web-page" or .name == "web-protocol" or .name == "js-engine"
        or ((.source // "") | startswith("git+https://github.com/laputa-systems/vanadium?"))) | .source] |
    unique[]
' Cargo.lock)

check_engine() {
    head=$(git -C "$engine" rev-parse --verify HEAD)
    changes=$(git -C "$engine" status --porcelain --untracked-files=all)
    test -z "$changes" || { echo "dirty Vanadium checkout at $engine" >&2; exit 1; }
    test "$locked" = "$url?rev=$head#$head" || { echo "Vanadium $head differs from Cargo.lock ($locked)" >&2; exit 1; }
}

check_engine
export TMPDIR="$engine/.work/tmp"
mkdir -p "$TMPDIR"
run_job make -C "$engine" qualify-web
check_engine
