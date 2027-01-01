#!/bin/sh
set -eu
: "${CPU_SLOT_COUNT:?use agent-admit and cpu-slot}"
: "${TMPDIR:?set TMPDIR to the checkout scratch directory}"
host=$(hostname)
test "$host" = threadripper
if [ "${1:-}" = --passes ]; then
    shift
    if [ "$#" != 3 ]; then
        echo 'usage: check.sh --passes CONTROL MUSL CRABC' >&2
        exit 2
    fi
    # Ordered path#mode rows derived from the pinned suite, including the final count.
    expected=3ad7dfac0fed6db70bd30b248750f95c62c89124ee6547bb4b094cf1d339ba2e
    for report do
        actual=$(sha256sum <"$report")
        if [ "${actual%% *}" != "$expected" ]; then
            echo "unexpected Test262 pass report: $report" >&2
            exit 1
        fi
    done
    echo 'All 93004 Test262 IDs and modes passed on the control and both candidates.'
    exit 0
fi
test -x "$TMPDIR/engine-js"
. oracle/harness/wpt/linux/jobs.sh
wpt_stage=$(mktemp -d "$TMPDIR/libjs-test.XXXXXXXX")
work=$wpt_stage
export LIBJS_JIT=off LIBWASM_JIT=off

expect() {
    code=$1
    stdout=$2
    stderr=$3
    shift 3
    status=0
    run_job timeout -k 1 10 "$TMPDIR/engine-js" "$@" >"$work/out" 2>"$work/error" || status=$?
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

harness=$PWD/oracle/harness/engine-js
cd "$work"
printf '%s\n' 'function bare(){return this === undefined} print(bare())' >mode.js
printf '%s\n' 'class Example { async read() { return 42; }} const held = new Example();' >setup.js
printf '%s\n' 'held.read().then(n => print(n));' >promise.js
printf '%s\n' 'print("tail")' >last.js
cat >diagnostics.js <<'JS'
printErr(123, Symbol('π'), Symbol(), null);
printErr();
const failure = {};
try {
    printErr("first", {toString() { throw failure; }}, "unreachable");
    throw new Error("lost conversion exception");
} catch (error) {
    if (error !== failure) throw error;
}
printErr("last");
print("stdout");
JS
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
expect 0 stdout '123 π undefined null' --script=diagnostics.js
printf '123 π undefined null\n\nfirst \nlast\n' >expected-error
cmp expected-error "$work/error"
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
if [ "$#" -eq 1 ]; then
    test "$1" = --static-page || exit 2
    expect 1 '' 'vsh: uncaught runtime TypeError:' --script=bounds.js
    expect 0 '' '' --script="$harness/view-extents.js"
    expect 0 '' '' --script="$harness/relative-parts.js"
    expect 0 '' '' --script="$harness/large-arrays.js"
    expect 0 '' '' --script="$harness/hypot.js"
    expect 0 '' '' --script="$harness/normalization.js"
    expect 0 '' '' --script="$harness/casing.js"
    printf '%s' 'globalThis.executed = (globalThis.executed || 0) + 1; export default 17;' >dual.js
    printf '%s' '{"answer":"π"}' >dual.json
    printf '%s' 'throw new Error("must stay text");' >raw.js
    cat >mixed.js <<'EOF'
import number from './dual.js';
import source from './dual.js' with { type: 'text' };
import raw from './raw.js' with { type: 'text' };
import message from './dual.json' with { type: 'text' };
import parsed from './dual.json' with { type: 'json' };
import * as self from './mixed.js' with { type: 'text' };
const again = await import('./mixed.js', { with: { type: 'text' } });
const script = await import('./dual.js');
const data = await import('./dual.json', { with: { type: 'json' } });
print([number, executed, script.default, source.startsWith('globalThis.'), raw.startsWith('throw ')].join(' '));
print([message, parsed.answer, data.default === parsed, self.default.startsWith('import '), self === again].join(' '));
EOF
    expect 0 '17 1 17 true true
{"answer":"π"} π true true true' '' --module="$work/mixed.js"
    printf '%s' "import invalid from './raw.js' with {type:'json'};" >invalid.js
    expect 1 '' 'vsh: uncaught resolution SyntaxError:' --module="$work/invalid.js"
    printf '%s' "import './raw.js' with {type:'unknown'};" >unknown.js
    expect 1 '' 'vsh: uncaught resolution TypeError:' --module="$work/unknown.js"
    cat >rejected.js <<'EOF'
await import('./dual.js');
for (const type of ['', 'unknown']) {
    try {
        await import('./dual.js', { with: { type } });
        throw new Error('accepted an unsupported module type');
    } catch (error) {
        if (!(error instanceof TypeError)) throw error;
        print(error.message);
    }
}
EOF
    expect 0 'Unsupported module type ""
Unsupported module type "unknown"' '' --module="$work/rejected.js"
elif [ "$#" -eq 0 ]; then
    expect 0 '0 0' '' --script=bounds.js
else
    exit 2
fi
echo 'LibJS shell controls passed'
