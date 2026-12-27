#!/bin/sh
set -eu
: "${CPU_SLOT_COUNT:?use agent-admit and cpu-slot}"
: "${TMPDIR:?set TMPDIR to the checkout scratch directory}"
test "$(hostname)" = threadripper
test -x "$TMPDIR/engine-js"
work=$(mktemp -d "$TMPDIR/libjs-test.XXXXXXXX")
trap 'rm -f "$work"/*.js "$work/out" "$work/error" && rmdir "$work"' EXIT
export LIBJS_JIT=off LIBWASM_JIT=off

expect() {
    code=$1
    stdout=$2
    stderr=$3
    shift 3
    status=0
    timeout -k 1 10 "$TMPDIR/engine-js" "$@" >"$work/out" 2>"$work/error" || status=$?
    result=$(cat "$work/out")
    error=$(cat "$work/error")
    if [ "$status" != "$code" ] || [ "$result" != "$stdout" ]; then
        printf 'expected %s, stdout <%s>. Got %s, <%s>. Stderr <%s>\n' "$code" "$stdout" "$status" "$result" "$error" >&2
        exit 1
    fi
    if [ -z "$stderr" ] && [ -s "$work/error" ]; then
        printf 'expected no stderr, got <%s>\n' "$error" >&2
        exit 1
    fi
    case "$error" in
        "$stderr"*) ;;
        *) printf 'expected stderr starting with <%s>, got <%s>\n' "$stderr" "$error" >&2; exit 1 ;;
    esac
}

cd "$work"
printf '%s\n' 'function bare(){return this === undefined} print(bare())' >mode.js
printf '%s\n' 'class Example { async read() { return 42; }} const held = new Example();' >setup.js
printf '%s\n' 'held.read().then(n => print(n));' >promise.js
printf '%s\n' 'print("tail")' >last.js
printf '%s\n' 'function bad( {' >syntax.js
printf '%s\n' 'export const item = 123;' >other.js
printf '%s\n' 'import {missing} from "./other.js";' >broken.js
printf '%s\n' 'import {item} from "./other.js"; print(await Promise.resolve(item))' >import.js
printf '%s\n' 'throw new SyntaxError("after linking")' >throws.js
printf '%s\n' 'throw {name:"TypeError"}' >wrong-name.js
printf '%s\n' 'await new Promise(() => {})' >pending.js
printf '%s\n' 'setTimeout(() => print("later"), 1)' >async.js
printf '%s\n' 'print(Atomics.wait(new Int32Array(new SharedArrayBuffer(4)),0,0,0))' >wait.js
printf '%s\n' 'let ab = new ArrayBuffer(8, {maxByteLength:8}); let view = new DataView(ab, 1, 2); ab.resize(1); print(view.byteLength+" "+view.byteOffset);' >bounds.js
expect 0 'timed-out' '' --script=wait.js
expect 1 '' 'vsh: uncaught runtime TypeError:' --no-can-block --script=wait.js
expect 0 '0 0' '' --script=bounds.js
expect 0 false '' --script=mode.js
expect 0 true '' --strict=mode.js
expect 0 '42
tail' '' --script=setup.js --script=promise.js --script=last.js
expect 0 'later
tail' '' --no-can-block --script=async.js --script=last.js
expect 0 '123
tail' '' --module="$work/import.js" --script=last.js
expect 1 '' 'vsh: uncaught parse SyntaxError:' --script=syntax.js --script=last.js
expect 1 '' 'vsh: uncaught parse SyntaxError:' --module=syntax.js
expect 1 '' 'vsh: uncaught resolution SyntaxError:' --module="$work/broken.js" --script=last.js
expect 1 '' 'vsh: uncaught runtime SyntaxError:' --module=throws.js --script=last.js
expect 1 '' 'vsh: uncaught runtime Object:' --script=wrong-name.js
expect 1 '' 'engine-js: module did not settle' --module=pending.js --script=last.js
expect 1 '' 'engine-js: missing.js:' --script=missing.js
expect 2 '' 'usage:' --other
LIBJS_JIT='' expect 1 '' 'engine-js: set LIBJS_JIT=off' --script=last.js
echo 'LibJS shell controls passed'
