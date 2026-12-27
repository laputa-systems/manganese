#!/bin/sh
set -eu

case "$#:${1-}" in
    0:) mode=shared ;;
    1:--static) mode=static ;;
    2:--static-no-js-jit) mode=static ;;
    1:-h|1:--help)
        echo 'On Threadripper inside agent-admit and cpu-slot with checkout TMPDIR and LADYBIRD_ROOT:'
        echo '  sh oracle/harness/engine-js/build.sh --static'
        echo 'Use the system allocator build for --static. It writes engine-static/js/engine-js under TMPDIR.'
        echo 'Use --static-no-js-jit DIR for LibJS from a separate ladybird.sh --no-js-jit build.'
        echo 'That shell and map go under TMPDIR/engine-static/no-js-jit.'
        echo 'With no arguments, use the test-web build to write the dynamic shell to TMPDIR/engine-js.'
        echo 'Ctrl-C stops the current job and exits by SIGINT (130). Allow cleanup, then rerun.'
        exit 0 ;;
    *) echo 'usage: build.sh [--static | --static-no-js-jit DIR]. Try --help.' >&2; exit 2 ;;
esac
. oracle/harness/wpt/linux/jobs.sh

: "${CPU_SLOT_COUNT:?use agent-admit and cpu-slot}"
: "${LADYBIRD_ROOT:?build the pinned Ladybird test-web and JS tools first}"
: "${TMPDIR:?set TMPDIR to the checkout scratch directory}"
machine=$(hostname)
test "$machine" = threadripper || { echo 'engine comparison requires Threadripper' >&2; exit 2; }
here=$(dirname "$0")
pin=$(cat "$here/../wpt/ladybird.rev")
root=$(cd -P "$LADYBIRD_ROOT" && pwd -P)
check_pin() {
    revision=$(git -C "$1" rev-parse HEAD)
    changes=$(git -C "$1" status --porcelain)
    compiled=$(cat "$1/Build/release/COMMIT")
    test "$revision" = "$pin" && test "$compiled" = "$pin" && test -z "$changes" || {
        echo "expected clean Ladybird $pin in $1" >&2
        return 1
    }
}
check_pin "$root"
runtime=$root
if [ "$#" = 2 ]; then
    runtime=$(cd -P "$2" && pwd -P)
    check_pin "$runtime"
    rg -qx 'ENABLE_JS_JIT:BOOL=OFF' "$runtime/Build/release/CMakeCache.txt" || {
        echo 'expected a separate --no-js-jit build' >&2
        exit 1
    }
fi

channel=$(jaq -er --from toml '.toolchain.channel' "$root/rust-toolchain.toml")
export RUSTUP_TOOLCHAIN="$channel-x86_64-unknown-linux-musl"
build="$root/Build/release"
graph="$runtime/Build/release"
web="$graph/cargo/libweb_bindings_rust"
deps="$web/x86_64-unknown-linux-musl/release/deps"
inputs=$("$root/Build/ninja/usr/lib/ninja-build/bin/ninja" -C "$graph" -t inputs test-web)
library() {
    relative=$(printf '%s\n' "$inputs" | awk -v name="$1" '
        $0 ~ ("^cargo/libweb_bindings_rust/x86_64-unknown-linux-musl/release/deps/lib" name "-[0-9a-f]+[.]rlib$") {print}
    ')
    test -f "$graph/$relative" || { echo "expected one $1 library from test-web" >&2; return 1; }
    printf '%s\n' "$graph/$relative"
}
libjs=$(library libjs_rust)
ak=$(library ak)

without_trace() {
    unit=$1
    object=$2
    flag=$3
    jaq -er --arg source "$root/$unit" --arg build "$build" --arg object "$object" --arg flag "$flag" \
        -f oracle/harness/engine-js/flags.jaq "$build/compile_commands.json" >"$wpt_stage/flags"
    set --
    while IFS= read -r argument; do
        set -- "$@" "$argument"
    done <"$wpt_stage/flags"
    run_job /usr/bin/clang++ "$@" -c "$root/$unit" -o "$wpt_stage/${unit##*/}.o"
}

if [ "$mode" = static ]; then
    . oracle/harness/engine-js/static.sh
    case "$TMPDIR:$root" in
        /*/.work/tmp:/*/.work/tmp/*) ;;
        *) echo 'use absolute checkout scratch paths' >&2; exit 2 ;;
    esac
    case "$TMPDIR$root" in
        *[!a-zA-Z0-9_./+-]*) echo 'use simple scratch paths' >&2; exit 2 ;;
    esac
    exec 9<"$root"
    flock -n 9 || { echo 'Ladybird checkout is busy' >&2; exit 1; }
    rg -qx 'ENABLE_LADYBIRD_ALLOCATOR:BOOL=OFF' "$build/CMakeCache.txt" || {
        echo 'build the comparison with ladybird.sh --system-allocator first' >&2
        exit 1
    }
    dest="$TMPDIR/engine-static/js"
    mkdir -p "$dest"
    exec 7<"$dest"
    flock -n 7 || { echo 'static output is busy' >&2; exit 1; }
    wpt_stage=$(mktemp -d "$dest/build.XXXXXXXX")
    static_ports "$root" "$dest"
    "$root/Build/ninja/usr/lib/ninja-build/bin/ninja" -C "$build" -t inputs LibGC LibUnicode >"$wpt_stage/inputs"
    rg '\.cpp\.o$' "$wpt_stage/inputs" >"$wpt_stage/objects"
    LC_ALL=C sort -u "$wpt_stage/objects" >"$wpt_stage/sorted"
    without_trace AK/Assertions.cpp AK/CMakeFiles/AK.dir/Assertions.cpp.o -DAK_HAS_CPPTRACE=1
    without_trace Libraries/LibGC/Heap.cpp Libraries/LibGC/CMakeFiles/LibGC.dir/Heap.cpp.o -DLIBGC_HAS_CPPTRACE=1
    builtins=$(clang -print-libgcc-file-name)
    libs="$dest/ports/x64-linux/lib"
    if [ "$#" = 2 ]; then
        dest="$TMPDIR/engine-static/no-js-jit"
        mkdir -p "$dest"
    fi
    {
        printf '%s\n' --start-lib
        while IFS= read -r object; do
            case "$object" in
                AK/CMakeFiles/AK.dir/Assertions.cpp.o|Libraries/LibGC/CMakeFiles/LibGC.dir/Heap.cpp.o)
                    printf '%s/%s\n' "$wpt_stage" "${object##*/}" ;;
                *) test -f "$build/$object"
                    printf '%s/%s\n' "$build" "$object" ;;
            esac
        done <"$wpt_stage/sorted"
        printf '%s\n' --end-lib
        for archive in "$build/cargo/build/x86_64-unknown-linux-musl/release/liblibgc_rust.a" \
            /usr/lib/libstdc++.a "$libs/libicudata.a" "$libs/libicui18n.a" "$libs/libicuuc.a" \
            "$libs/libsimdutf.a" "$libs/libzmij.a" "$builtins"; do
            test -f "$archive" || { echo "missing $archive" >&2; exit 1; }
            printf '%s\n' "$archive"
        done
    } >"$wpt_stage/native.rsp"
    set -- -C target-feature=+crt-static -C "link-arg=-Wl,@$wpt_stage/native.rsp" \
        -C "link-arg=-Wl,-Map=$wpt_stage/link.map"
    shell="$wpt_stage/engine-js"
else
    set -- -C target-feature=-crt-static -L native="$build/lib" -llagom-gc -llagom-unicode -llagom-ak \
        -C "link-arg=-Wl,-rpath,$build/lib:$root/Build/release-deps/x64-linux-dynamic/lib"
    shell="$TMPDIR/engine-js"
fi

run_job kache "$HOME/.rustup/toolchains/$RUSTUP_TOOLCHAIN/bin/rustc" --crate-name engine_js --edition=2024 \
    -C panic=abort -C opt-level=2 -C linker=clang -C link-arg=-fuse-ld=lld \
    -L dependency="$deps" -L dependency="$web/release/deps" --extern libjs_rust="$libjs" --extern ak="$ak" \
    "$@" -o "$shell" "$here/main.rs"
if [ "$mode" = static ]; then
    require_static_pie "$shell" "$wpt_stage"
    if [ "$runtime" != "$root" ] && rg -q 'liblibjs_jit-[0-9a-f]+[.]rlib' "$wpt_stage/link.map"; then
        echo 'unexpected JavaScript JIT in the static interpreter' >&2
        exit 1
    fi
    mv "$wpt_stage/link.map" "$dest/link.map"
    mv "$shell" "$dest/engine-js"
    shell="$dest/engine-js"
fi
sha256sum "$shell"
