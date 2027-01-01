#!/bin/sh
set -eu
: "${LADYBIRD_ROOT:?}" "${TMPDIR:?}"
export LC_ALL=C
test "$(hostname)" = threadripper
pin=$(cat oracle/harness/wpt/ladybird.rev)
cd "$LADYBIRD_ROOT"
revision=$(git rev-parse HEAD)
case "$revision" in
    "$pin"|495196aa4ade6d55b10223dcad6c07cdad18138d) ;;
    *) echo "Unknown donor revision $revision" >&2; exit 1 ;;
esac
echo "$revision"
build=$PWD/Build/release
ports=$PWD/Build/release-deps/x64-linux-dynamic
out=$(mktemp -d "$TMPDIR/storage.XXXXXXXX")
interrupt() {
    trap - EXIT
    trap : HUP INT QUIT TERM
    echo 'Interrupted. Removing the partial storage comparison.' >&2
    rm -r "$out" || echo "Could not remove $out" >&2
    # ash ignores QUIT after "trap -". Exec restores the default action.
    exec kill -s "$1" "$$"
}
trap 'status=$?; rm -r "$out" || echo "Could not remove $out" >&2; exit "$status"' EXIT
trap 'interrupt HUP' HUP
trap 'interrupt INT' INT
trap 'interrupt QUIT' QUIT
trap 'interrupt TERM' TERM
mkdir "$out/tmp"
unset LD_LIBRARY_PATH
git diff --exit-code HEAD -- Libraries/LibDatabase Libraries/LibWebCommon Libraries/LibWebView Libraries/LibTest Tests/LibWebView
set -- Libraries/LibTest/TestMain.cpp Libraries/LibTest/AssertionHandler.cpp \
    Libraries/LibTest/TestSuite.cpp Libraries/LibTest/TemporaryDirectory.cpp \
    Libraries/LibDatabase/Database.cpp Libraries/LibWebView/IndexedDBStore.cpp \
    Libraries/LibWebView/ServiceWorkerStore.cpp Libraries/LibWebView/ServiceWorkerStoredFiles.cpp \
    Libraries/LibWebView/ServiceWorkerStoredValues.cpp Libraries/LibWebView/ServiceWorkerCacheStore.cpp \
    Libraries/LibWebView/ServiceWorkerCacheStorage.cpp Tests/LibWebView/TestIndexedDBStore.cpp \
    Tests/LibWebView/TestServiceWorkerStore.cpp Tests/LibWebView/TestServiceWorkerCacheStorage.cpp
sha256sum "$@"
for lib in webcommon fetch http url ipc threading filesystem core ak; do
    sha256sum "$build/lib/liblagom-$lib.so"
done
sha256sum "$ports/lib/libsqlite3.so"
clang++ -std=c++23 -Werror -Wall -Wextra -Wno-unqualified-std-cast-call -Wno-user-defined-literals -Wno-unknown-warning-option \
    -I. -ILibraries -I"$build" -I"$build/Libraries" -isystem "$ports/include" "$@" \
    -L"$build/lib" -L"$ports/lib" -Wl,-rpath,"$build/lib" -Wl,-rpath,"$ports/lib" \
    -llagom-webcommon -llagom-fetch -llagom-http -llagom-url -llagom-ipc \
    -llagom-threading -llagom-filesystem -llagom-core -llagom-ak -lsqlite3 -ldl -lpthread -lm \
    -o "$out/storage"
sha256sum "$out/storage"
# LibTest's TemporaryDirectory always uses /tmp on Linux.
status=0
bwrap --die-with-parent --unshare-user --unshare-net --ro-bind / / --proc /proc --dev /dev \
    --bind "$out/tmp" /tmp --setenv TMPDIR /tmp --setenv LD_LIBRARY_PATH "$build/lib:$ports/lib" \
    -- "$out/storage" >"$out/tests.log" 2>&1 || status=$?
cat "$out/tests.log"
test "$status" -eq 0 || exit "$status"

awk -F '[()]' '/^TEST_CASE\(/ { print $2 }' Tests/LibWebView/TestIndexedDBStore.cpp \
    Tests/LibWebView/TestServiceWorkerStore.cpp Tests/LibWebView/TestServiceWorkerCacheStorage.cpp >"$out/expected"
awk -F "'" '/^Completed test / { print $2 }' "$out/tests.log" >"$out/actual"
sort -u "$out/expected" >"$out/names"
sort "$out/actual" >"$out/ran"
count=$(wc -l <"$out/names")
test "$count" -eq 40
cmp "$out/names" "$out/ran"
sha256sum "$out/ran"
