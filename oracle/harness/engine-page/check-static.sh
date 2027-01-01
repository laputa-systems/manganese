#!/bin/sh
# Repeat the facade checks against exactly the inputs sent to the browser linker.
set -eu
. oracle/harness/engine-js/static.sh
. oracle/harness/engine-page/gc-link.sh
source=$1
dir=$2
toolchain=$(jaq -er --from toml '.toolchain.channel' rust-toolchain.toml)
rustlib="$HOME/.rustup/toolchains/$toolchain-x86_64-unknown-linux-musl/lib/rustlib/x86_64-unknown-linux-musl/lib/self-contained"
mkdir -p "$dir/test"
check() {
    name=$1
    shift
    prlimit --core=0:0 --stack=8388608:8388608 -- timeout -k 2 30 bwrap --die-with-parent --unshare-user --unshare-pid --unshare-net \
        --clearenv --dev /dev --proc /proc --ro-bind "$dir/test/$name" /test --remount-ro / \
        --setenv LIBGC_VERIFY_MINOR_GC 1 --setenv MANGANESE_PAGE_TABLES 1 --setenv LIBGC_MARKER_THREADS 3 --setenv LIBWEB_STYLE_THREADS 4 \
        --setenv LIBGC_PRIMITIVE_STORAGE_CAGE_GIB 16 -- /test "$@"
}
clang -Wall -Wextra -Werror -fPIE -std=c11 -c "$source/standalone-random.c" -o "$dir/test/standalone-random.o"
for test in navigation smoke requests scroll pixels; do
    set --
    if [ "$test" = smoke ]; then set -- -DLB_REQUESTS; fi
    case "$test" in navigation|requests) set -- -DLB_MANUAL_TICK ;; esac
    clang -Wall -Wextra -Werror -fPIE -std=c11 "$@" -c "$source/$test.c" -o "$dir/test/$test.o"
    clang -fuse-ld=lld -L"$rustlib" -static-pie -Wl,--gc-sections,--threads="$CPU_SLOT_COUNT" \
        "$dir/test/$test.o" "$dir/test/standalone-random.o" "-Wl,@$dir/standalone.rsp" -lgcc_eh -o "$dir/test/$test"
    require_static_pie "$dir/test/$test" "$dir"
    echo "static $test"
    if [ "$test" = navigation ]; then
        prlimit --core=0:0 -- timeout -k 2 30 bwrap --die-with-parent --unshare-user --unshare-pid --unshare-net \
            --clearenv --dev /dev --proc /proc --ro-bind "$dir/test/$test" /test --remount-ro / -- /test --without-page-tables
    fi
    check "$test"
    if [ "$test" = navigation ]; then
        check navigation --opaque
        check navigation --blank-history
        check navigation --windows-1250
        check navigation --windows-1252
        check navigation --iso-8859-15
        check navigation --extension
        check navigation --extension-route
        check navigation --external-message
        check navigation --extension-worker
        check navigation --keyboard
        check navigation --snapshot
        check navigation --frame
        check navigation --child-form
        check navigation --script-links
        check navigation --missing-image
        check navigation --font
        check navigation --scripts
        check navigation --tree-wide
        code=0
        check navigation --tree-deep || code=$?
        if [ "$code" -ne 73 ]; then
            echo "deep publication returned $code, expected the render stack guard (73)" >&2
            exit 1
        fi
    fi
    if [ "$test" = requests ]; then
        check requests --overlap
        check requests --localhost
        check requests --https
        check requests --https-receipt
        check requests --https-refused
        check requests --activated
        check requests --relayed-http
    fi
    if [ "$test" = pixels ]; then check pixels --text; fi
    rm "$dir/test/$test"
done

g="$dir/test"
clang -fuse-ld=lld -L"$rustlib" -static-pie -Wl,--gc-sections,--threads="$CPU_SLOT_COUNT" \
    "$dir/libweb-static/lifetime.o" "$g/standalone-random.o" "-Wl,@$dir/standalone.rsp" -lgcc_eh -o "$g/lifetime"
require_static_pie "$g/lifetime" "$g"
prlimit --core=0:0 -- timeout -k 2 30 bwrap --die-with-parent --unshare-user --unshare-pid --unshare-net \
    --clearenv --dev /dev --proc /proc --ro-bind "$g/lifetime" /test --remount-ro / -- /test --nonpage
code=0
check lifetime --unknown || code=$?
test "$code" = 2 || { echo "unexpected lifetime argument status $code" >&2; exit 1; }
check lifetime --hsts
check lifetime --frame-owner
check lifetime --frame-root
check lifetime --stop-before-open
check lifetime

clang -fuse-ld=lld -L"$rustlib" -static-pie -Wl,--gc-sections,--threads="$CPU_SLOT_COUNT" \
    "$g/standalone-random.o" "-Wl,@$dir/gc.rsp" "-Wl,@$dir/standalone.rsp" \
    "-Wl,-Map=$g/gc.map" -lgcc_eh -o "$g/TestLibGC"
require_static_pie "$g/TestLibGC" "$g"
require_gc_link "$g/gc.map" "$dir"
mkdir "$g/work"
run_gc() {
    expected=$1
    shift
    prlimit --core=0:0 -- timeout -k 2 60 bwrap --die-with-parent --unshare-user --unshare-pid --unshare-net \
        --clearenv --dev /dev --proc /proc --ro-bind "$g/TestLibGC" /test --bind "$g/work" /tmp --chdir /tmp --remount-ro / \
        --setenv MANGANESE_PAGE_TABLES 1 --setenv LIBGC_MARKER_THREADS 1 --setenv LIBGC_VERIFY_MINOR_GC 1 \
        "$@" >"$g/result" 2>&1 || { cat "$g/result" >&2; return 1; }
    awk -v expected="$expected" '
        /^All [0-9]+ tests passed[.]$/ { passed += $2 }
        END { print "TestLibGC", passed+0, "/", expected; exit (passed != expected) }
    ' "$g/result" || { cat "$g/result" >&2; return 1; }
}
run_gc 168 -- /test --jobs 1
run_gc 2 --setenv LIBGC_PRIMITIVE_STORAGE_CAGE_GIB 16 -- /test --jobs 1 'cage_*'
