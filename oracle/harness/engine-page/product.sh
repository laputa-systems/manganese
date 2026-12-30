#!/bin/sh
# Run one immutable browser through the window and headless consumer checks.
set -eu
if [ "$#" != 6 ]; then
    echo 'usage: sh product.sh BROWSER TINYLAND_TOOLS TINYSPEEDO SUITE LOUPE SDK_TOOLS' >&2
    exit 2
fi
: "${TMPDIR:?set TMPDIR to checkout scratch}"
host=$(uname -n)
test "$host" = threadripper || { echo 'product.sh requires Threadripper' >&2; exit 1; }
p=$(dirname "$0")
browser=$(realpath "$1")
tools=$(realpath "$2")
test -x "$tools/selection" || { echo 'build the selection reader in TINYLAND_TOOLS (see README.md)' >&2; exit 1; }
todos=$(realpath "$3")
suite=$(realpath "$4")
loupe=$(realpath "$5")
sdk=$(realpath "$6")
identity=$(sha256sum "$browser")
printf '%s\n' "$identity"
trial() {
    name=$1
    shift
    cpu-slot run --cpus 2 --timeout 7900s -- agent-admit --memory-max 384M --pids-max 128 --wait 2h -- \
        unshare -Urn python3 -B "$p/$name.py" --browser "$browser" "$@"
}
applications() {
    trial journey --limits delegated --all-cases "$@"
    trial journey --limits delegated --loupe "$loupe" "$@"
}
extensions() {
    trial right_click --suite "$suite" "$@"
    trial right_click --suite "$suite" --organizer "$@"
    trial settings --suite "$suite" "$@"
    trial settings --suite "$suite" --via-popup "$@"
}
files() {
    trial uploads --limits delegated "$@"
    trial downloads --limits delegated "$@"
    trial downloads --limits delegated --sdk "$sdk" "$@"
    trial downloads --limits delegated --extension "$@"
    trial downloads --limits delegated --onefile "$suite" "$@"
    trial downloads --limits delegated --capture "$suite" "$@"
    trial downloads --limits delegated --thread "$suite" "$@"
}
echo 'Tinyland desktop and paired TodoMVC frames'
trial journey --limits delegated --tinyland "$tools" "$todos"
echo 'Tinyland browser and extensions'
applications --window "$tools"
extensions --full --tinyland "$tools"
trial right_click --suite "$suite" --full --organizer --chats --tinyland "$tools"
trial transcript --suite "$suite" --tinyland "$tools"
extensions --tinyland "$tools"
files --tinyland "$tools"
echo 'Headless browser and extensions'
applications
extensions --full
trial right_click --suite "$suite" --full --organizer --chats
trial transcript --suite "$suite"
extensions
files
browser_sha=$(sha256sum "$browser")
test "$browser_sha" = "$identity" || { echo 'browser changed during qualification' >&2; exit 1; }
printf 'Passed both modes with %s\n' "$identity"
