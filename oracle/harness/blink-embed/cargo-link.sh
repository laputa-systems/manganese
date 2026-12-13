#!/bin/sh
set -eu

cd "$BLINK_GN_OUTPUT"
archive=$BLINK_STAGE/host-std.rlib
count=0
for arg do
    shift
    case $arg in
        */libstd-d20800c0e0538567.rlib)
            count=$((count + 1))
            printf '%s  %s\n' 035ad62c5c86f0250184c32652cde0be23205326a9cc2404f09aed1ac39a49d9 "$arg" | sha256sum -c - >&2
            "${BLINK_CXX%/*}/llvm-objcopy" --localize-symbol=rust_eh_personality "$arg" "$archive"
            printf '%s  %s\n' bf14b0a4238ba9604dcbb60a6b28fcc1496b954f6a69840a701930091080af12 "$archive" | sha256sum -c - >&2
            arg=$archive
            ;;
    esac
    set -- "$@" "$arg"
done
if [ "$count" -ne 1 ]; then
    echo "expected one pinned campaign std archive, found $count" >&2
    exit 1
fi
"$BLINK_CXX" -L "$BLINK_UNWIND" "$@" "$BLINK_STAGE/bridge.o" "$BLINK_STAGE/script_probe.o" \
    "@$BLINK_STAGE/production-link.rsp" -Wl,--gc-sections,--print-gc-sections \
    -Wl,-y,wl_display_connect,-y,wl_display_disconnect,-y,wl_display_get_error,-y,wl_closure_invoke \
    > "$BLINK_STAGE/sections.log" 2>&1 || {
    status=$?
    tail -n 40 "$BLINK_STAGE/sections.log" >&2
    exit "$status"
}
