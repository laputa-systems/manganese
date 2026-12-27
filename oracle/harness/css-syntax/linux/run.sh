#!/bin/sh
set -eu

: "${CPU_SLOT_COUNT:?use agent-admit and cpu-slot on Threadripper}"
: "${TMPDIR:?set TMPDIR to the checkout scratch directory}"
: "${LADYBIRD_ROOT:?set LADYBIRD_ROOT to the pinned test-web checkout}"
machine=$(hostname)
test "$machine" = threadripper || { echo 'run on Threadripper' >&2; exit 2; }
here=$(dirname "$0")
root=$(cd -P "$LADYBIRD_ROOT" && pwd -P)
cd "$here/.."
case "$root" in
    */.work/tmp/*) ;;
    *) echo 'use the pinned Ladybird scratch checkout' >&2; exit 2 ;;
esac
exec 8<"$root"
flock -n 8 || { echo 'Ladybird checkout is busy' >&2; exit 1; }
pin=$(cat ../wpt/ladybird.rev)
revision=$(git -C "$root" rev-parse HEAD)
changes=$(git -C "$root" status --porcelain)
test "$revision" = "$pin" && test -z "$changes" || { echo "expected clean Ladybird $pin" >&2; exit 1; }
test -x "$root/Build/release/bin/test-web" || { echo 'build the pinned test-web first' >&2; exit 1; }
if [ ! -d "$root/Tests/LibWeb/CSSTokenizer" ]; then
    timeout -k 5 300 git -C "$root" sparse-checkout add Tests/LibWeb/CSSTokenizer
fi
mkdir -p .work/tmp
exec 9<.work/tmp
flock -n 9 || { echo 'CSS probe is busy' >&2; exit 1; }
if [ ! -L .work/tmp/ladybird ]; then
    test ! -e .work/tmp/ladybird || { echo 'expected an unused CSS probe link' >&2; exit 1; }
    ln -s "$root" .work/tmp/ladybird
fi
actual=$(cd -P .work/tmp/ladybird && pwd -P)
test "$actual" = "$root" || { echo 'CSS probe linked to a different checkout' >&2; exit 1; }

export CARGO_BUILD_JOBS="$CPU_SLOT_COUNT" CARGO_TARGET_DIR="$TMPDIR/css-target"
export RUSTC_WRAPPER="$PWD/../html-parser/rustc-probe" LADYBIRD_ROOT="$root"
cargo test --locked --test components --test cascade -- --show-output
cargo test --locked --release --offline --test components --test cascade -- --show-output
exec unshare -Urn python3 -B tests/browsers.py
