#!/bin/sh
# Repeat the facade checks against exactly the inputs sent to the browser linker.
set -eu
. oracle/harness/engine-js/static.sh
source=$1
dir=$2
toolchain=$(jaq -er --from toml '.toolchain.channel' rust-toolchain.toml)
rustlib="$HOME/.rustup/toolchains/$toolchain-x86_64-unknown-linux-musl/lib/rustlib/x86_64-unknown-linux-musl/lib/self-contained"
mkdir -p "$dir/test"
check() {
    name=$1
    shift
    prlimit --core=0:0 -- timeout -k 2 30 bwrap --die-with-parent --unshare-user --unshare-pid --unshare-net \
        --clearenv --dev /dev --proc /proc --ro-bind "$dir/test/$name" /test --remount-ro / \
        --setenv MANGANESE_PAGE_TABLES 1 --setenv LIBGC_MARKER_THREADS 3 --setenv LIBGC_PRIMITIVE_STORAGE_CAGE_GIB 16 -- /test "$@"
}
for test in navigation smoke requests scroll pixels; do
    set --
    if [ "$test" = smoke ]; then set -- -DLB_REQUESTS; fi
    clang -Wall -Wextra -Werror -fPIE -std=c11 "$@" -c "$source/$test.c" -o "$dir/test/$test.o"
    clang -fuse-ld=lld -L"$rustlib" -static-pie -Wl,--gc-sections,--threads="$CPU_SLOT_COUNT" \
        "$dir/test/$test.o" "-Wl,@$dir/page.rsp" -lgcc_eh -o "$dir/test/$test"
    require_static_pie "$dir/test/$test" "$dir"
    echo "static $test"
    if [ "$test" = navigation ]; then
        code=0
        prlimit --core=0:0 -- timeout -k 2 30 bwrap --die-with-parent --unshare-user --unshare-pid --unshare-net \
            --clearenv --dev /dev --proc /proc --ro-bind "$dir/test/$test" /test --remount-ro / -- /test \
            >"$dir/test/denied" 2>&1 || code=$?
        if [ "$code" -ne 1 ] || ! rg -qx 'failed line [0-9]+: lb_initialize[(][)] == 0' "$dir/test/denied"; then
            echo 'expected initialization to refuse missing GC tables' >&2
            exit 1
        fi
    fi
    check "$test"
    if [ "$test" = pixels ]; then check pixels --text; fi
    rm "$dir/test/$test"
done
