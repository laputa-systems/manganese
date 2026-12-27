#!/bin/sh
set -eu
: "${CPU_SLOT_COUNT:?use agent-admit and cpu-slot}"
: "${TMPDIR:?set TMPDIR to the checkout scratch directory}"
: "${LADYBIRD_ROOT:?set LADYBIRD_ROOT to a --no-js-jit build}"
test "$(hostname)" = threadripper
script=$(realpath "$0")
here=$(dirname "$script")
pin=$(cat "$here/../wpt/ladybird.rev")
cd "$here/../../.."
. oracle/harness/wpt/linux/jobs.sh
cd -P "$LADYBIRD_ROOT"
lock_donor "$PWD"
build=$PWD/Build/release
test "$(git rev-parse HEAD)" = "$pin"
test "$(cat "$build/COMMIT")" = "$pin"
changes=$(git status --porcelain)
test -z "$changes"
rg -qx 'ENABLE_JS_JIT:BOOL=OFF' "$build/CMakeCache.txt"
wpt_stage=$(mktemp -d "$TMPDIR/host.XXXXXXXX")
out=$wpt_stage
ninja() {
    "$PWD/Build/ninja/usr/lib/ninja-build/bin/ninja" -C "$build" -t commands -s "$@"
}
driver=Services/WebDriver/CMakeFiles/WebDriver.dir
socket=Libraries/LibWebSocket/CMakeFiles/LibWebSocket.dir
mkdir -p "$out/$driver" "$out/$socket/Impl" "$out/lib" "$out/bin"
ninja "$driver/main.cpp.o" "$driver/BiDiSession.cpp.o" "$driver/BrowserConnection.cpp.o" \
    "$driver/Client.cpp.o" "$driver/Session.cpp.o" "$driver/WebSocket.cpp.o" \
    "$socket/ConnectionInfo.cpp.o" "$socket/Impl/AcceptedSocket.cpp.o" \
    "$socket/Impl/WebSocketImpl.cpp.o" "$socket/WebSocket.cpp.o" >"$out/jobs"
test "$(wc -l <"$out/jobs")" -eq 10
lib=lib/liblagom-websocket.so.0.1.0
ninja "$lib" >"$out/socket"
awk 'sub(/ lib\/liblagom-dns[.]so[.]0[.]1[.]0 /, " -Wl,-z,defs ") { print; count++ }
    END { if (NR != 1 || count != 1) exit 1 }' "$out/socket" >"$out/link-socket"
ninja bin/ladybird-driver >"$out/link-driver"
test "$(wc -l <"$out/link-driver")" -eq 1
for file in "$build"/lib/*; do
    case "${file##*/}" in liblagom-websocket.so*) continue ;; esac
    ln -s "$file" "$out/lib/"
done
set -- /usr/include/c++/*/x86_64-alpine-linux-musl
test "$#" = 1 && test -d "$1"
export CPLUS_INCLUDE_PATH="$1"
unit=Services/WebDriver/BiDiSession.cpp
patch -s --batch --forward -F0 -o "$out/BiDiSession.cpp" "$unit" <"$here/driver.patch"
run_job bwrap --die-with-parent --unshare-all --ro-bind / / --dev /dev --proc /proc \
    --ro-bind "$out/BiDiSession.cpp" "$PWD/$unit" --bind "$out" "$out" --chdir "$out" --setenv TMPDIR "$out" \
    --overlay-src /usr --overlay-src "$PWD/Build/tools/root/usr" \
    --overlay-src "$PWD/Build/qt/root/usr" --overlay-src "$PWD/Build/media/root/usr" \
    --ro-overlay /usr -- sh "$here/driver-build.sh"
test -x "$out/bin/ladybird-driver"
test -s "$out/$lib"
mkdir -p "$out/result/bin" "$out/result/lib"
mv "$out/bin/ladybird-driver" "$out/result/bin/"
mv "$out/$lib" "$out/result/lib/"
sha256sum "$out/result/bin/ladybird-driver" "$out/result/$lib"
test ! -e "$out.ready"
mv "$out/result" "$out.ready"
printf '%s\n' "$out.ready"
