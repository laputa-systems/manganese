#!/bin/sh
set -eu

d=${BLINK_ENGINE:?set BLINK_ENGINE to the absolute private-engine output path}
output=${BLINK_LINK_OUTPUT:-$d}
archive=${BLINK_ENGINE_ARCHIVE:-$d/engine.a}
mkdir -p "$output"
count=0
for arg do
    shift
    case $arg in
        */libstd-d20800c0e0538567.rlib)
            count=$((count + 1))
            printf '%s  %s\n' 035ad62c5c86f0250184c32652cde0be23205326a9cc2404f09aed1ac39a49d9 "$arg" | sha256sum -c - >&2
            arg=$d/host-std.rlib
            printf '%s  %s\n' bf14b0a4238ba9604dcbb60a6b28fcc1496b954f6a69840a701930091080af12 "$arg" | sha256sum -c - >&2
            ;;
    esac
    set -- "$@" "$arg"
done
if [ "$count" -ne 1 ]; then
    echo "expected one pinned campaign std archive, found $count" >&2
    exit 1
fi
while read -r public private; do
    set -- "$@" "-Wl,-y,$public,-y,$private"
done < "$d/combined.symbols"
cc -Wall -Werror -fPIC -fno-builtin -c "${0%/*}/private-libc.c" -o "$output/private-libc.o"
if ! cc "$@" -Wl,--wrap=fopen,--wrap=access,--wrap=recv,--wrap=epoll_ctl,--wrap=signal,--wrap=fcntl "$output/private-libc.o" -Wl,--whole-archive "$archive" -Wl,--no-whole-archive \
    -Wl,-y,_Unwind_Resume,-y,_Unwind_RaiseException,-y,_Unwind_DeleteException \
    -Wl,-Map="$output/final.map" > "$output/trace" 2>&1; then
    tail -n 40 "$output/trace" >&2
    exit 1
fi
exec python3 -B "${0%/*}/bindings.py" "$d" "$output" "$archive"
