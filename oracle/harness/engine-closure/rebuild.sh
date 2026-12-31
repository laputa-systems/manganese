#!/bin/sh
# Run from a clean checkout of the published source with fresh checkout scratch.
set -eu

revision=4efaac4206ac866ae243c4457af348ae0d20662a
digest=6dca7b7386fd1b0ccb1e1c09d0f4b34a07bf635645ead6cdf6ca92cf9de403ba
usage() {
    echo 'Usage: sh rebuild.sh /absolute/path/to/published-browser'
    echo "Rebuild $revision on Threadripper and compare the executable byte for byte."
    echo 'Run from a distinct clean root under agent-admit and cpu-slot with fresh .work/tmp.'
    echo 'Set VANADIUM to a clean standalone clone at the pinned revision. The replay also'
    echo 'uses LADYBIRD_ROOT, CRABC_STATIC, SHADOWDRIVER_SOURCE and XSH_SOURCE.'
    echo 'Set CLANG_APKS to the retained Alpine Clang 23.1.7 packages if outside the local receipt.'
    echo 'Set PORTS_MANIFEST to the retained ports.sha256 if outside the local receipt.'
    echo 'The browser remains in .work/tmp/engine-static/page/manganese-crabc.'
    echo 'Ctrl-C stops the build and returns SIGINT (130). Retry in another fresh checkout.'
}
case "$#:${1-}" in
    0:|1:--help|1:-h) usage; exit 0 ;;
    1:--version|1:-v) sha256sum "$0"; exit 0 ;;
    1:/*) ;;
    *) usage >&2; exit 2 ;;
esac
test "$(hostname)" = threadripper || { echo 'expected Threadripper' >&2; exit 1; }
test "$(git rev-parse HEAD)" = "$revision" || { echo "expected $revision" >&2; exit 1; }
test "$(git rev-parse --show-toplevel)" = "$PWD" || { echo 'run at checkout root' >&2; exit 1; }
case "$PWD" in
    /home/josh/repos/laputa-systems/manganese/.work/wt/p0-pinned)
        echo 'use a different checkout from the published build' >&2
        exit 1 ;;
esac
changes=$(git status --porcelain --untracked-files=all)
test -z "$changes" || { echo 'expected a clean source checkout' >&2; exit 1; }
test -f "$1" || { echo 'expected a published file' >&2; exit 2; }
actual=$(sha256sum <"$1")
test "${actual%% *}" = "$digest" || { echo 'wrong published artifact' >&2; exit 1; }
vanadium=/home/josh/repos/laputa-systems/vanadium
export PROBE="$vanadium/tools/libweb-probe"
test -d "${VANADIUM:?set VANADIUM to a clean clone}/.git" || { echo 'expected a standalone Vanadium clone' >&2; exit 1; }
test "$(git -C "$VANADIUM" rev-parse HEAD)" = "$(cat oracle/harness/engine-page/vanadium.rev)" ||
    { echo 'wrong Vanadium source' >&2; exit 1; }
changes=$(git -C "$VANADIUM" status --porcelain --untracked-files=all)
test -z "$changes" || { echo 'expected a clean Vanadium clone' >&2; exit 1; }
export TMPDIR="$PWD/.work/tmp"
mkdir -p "$TMPDIR"
mkdir "$TMPDIR/engine-static"
mkdir "$TMPDIR/kache"
mkdir "$TMPDIR/compiler"
# vcpkg keys every port by compiler bytes. A newer Clang selects a different
# OpenSSL build whose embedded module directories name a different checkout.
store="$HOME/.local/share/manganese/path-4efaac42"
packages=${CLANG_APKS:-"$store/toolchain"}
ports=$(realpath "${PORTS_MANIFEST:-"$store/ports.sha256"}")
printf '%s  %s\n' 6c1918e9105ee3d85bd8c204d5ea58f4f14c69af174c829db7d5751917472bce "$ports" | sha256sum -c -
(cd "$LADYBIRD_ROOT/Build/caches/vcpkg-binary-cache" && sha256sum -c "$ports")
(
    cd "$packages"
    sha256sum -c - <<'EOF'
901fd0088ecaff4c20f8393a57aa0fe3109537fcab0676d22fa82b2b47619652  clang23-23.1.7-r0.9daa2853.apk
300260fa00f6af602c797a856c51306c80f9db216c60f50a0bc97b9d4202dd86  clang23-headers-23.1.7-r0.613bc878.apk
3568306da7458d482129115659bd7d648c27510668cfe239c584928472592a85  clang23-libs-23.1.7-r0.004fc3aa.apk
EOF
    for apk in clang23-23.1.7-r0.9daa2853.apk clang23-headers-23.1.7-r0.613bc878.apk clang23-libs-23.1.7-r0.004fc3aa.apk; do
        apk verify "$apk"
        tar -xzf "$apk" -C "$TMPDIR/compiler" usr/lib/llvm23
    done
)
export KACHE_CACHE_DIR="$TMPDIR/kache"
socket_dir=$(mktemp -d "$HOME/.s/mng.XXXXXXXX")
export KACHE_NAMESPACE="${socket_dir##*/}" KACHE_SOCKET_PATH="$socket_dir/kache.sock"
printf 'source %s\ncache %s\nnamespace %s\n' "$PWD" "$KACHE_CACHE_DIR" "$KACHE_NAMESPACE"

# Only the donor includes generated Rust sources by absolute filename.
# Adding the flag to Cargo rustflags also changes the OUT_DIR hash.
export RUSTC="$TMPDIR/compiler/rustc"
cat >"$RUSTC" <<'EOF'
#!/bin/sh
set -eu
if [ -n "${LIBWEB_RUST_BINDINGS:-}" ]; then
    canonical=/home/josh/repos/laputa-systems/manganese/.work/wt/p0-pinned
    set -- "$@" "--remap-path-prefix=$TMPDIR=$canonical/.work/tmp"
fi
exec rustc "$@"
EOF
chmod 700 "$RUSTC"
cat >"$TMPDIR/compiler/run" <<'EOF'
set -eu
stop_cache() {
    if test -S "$KACHE_SOCKET_PATH"; then kache daemon stop; fi
}
trap stop_cache EXIT
sh oracle/harness/engine-page/replay.sh --static-crabc-browser
EOF
# shellcheck source=oracle/harness/wpt/linux/jobs.sh
. "$(dirname "$0")/../wpt/linux/jobs.sh"
# Cargo hashes the absolute source path of the external web-protocol package.
run_job bwrap --unshare-user --unshare-net --die-with-parent --dev-bind / / --ro-bind "$VANADIUM" "$vanadium" \
    --overlay-src /usr --overlay-src "$TMPDIR/compiler/usr" --ro-overlay /usr \
    --chdir "$PWD" -- sh "$TMPDIR/compiler/run"
browser="$TMPDIR/engine-static/page/manganese-crabc"
sha256sum "$browser"
cmp "$1" "$browser"
