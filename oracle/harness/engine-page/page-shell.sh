#!/bin/sh
# Use the exact LibJS and AK rlibs from this page build, even with stale outputs in the cache.
set -eu
. oracle/harness/engine-js/static.sh
dir=$1
dest=$2
runtime=$3
shell="$dir/engine-js"
jaq -ser -f oracle/harness/engine-page/page-shell.jaq "$dir/artifacts" >"$dir/js-flags"
set --
while IFS= read -r flag; do
    set -- "$@" "$flag"
done <"$dir/js-flags"
rustc=$(rustup which rustc)
set -- --edition=2024 --target=x86_64-unknown-linux-musl \
    -C panic=abort -C opt-level=2 -C force-frame-pointers=yes -C target-cpu=x86-64-v2 -Csymbol-mangling-version=v0 \
    -C target-feature=+crt-static -C "link-arg=$dir/test/standalone-random.o" "$@"
if [ "$runtime" != musl ]; then
    sh oracle/harness/engine-page/crabc_linux.sh "$dir" "$runtime" interpreter "$rustc" "$@"
    require_static_pie "$dir/crabc/engine-js" "$dir/crabc"
fi
set -- "$@" -C linker=clang -C link-arg=-fuse-ld=lld -C "link-arg=-Wl,@$dir/standalone.rsp"
kache "$rustc" --crate-name registry "$@" -o "$dir/registry" oracle/harness/engine-page/registry.rs
require_static_pie "$dir/registry" "$dir"
prlimit --core=0:0 -- timeout -k 2 30 bwrap --die-with-parent --unshare-user --unshare-pid --unshare-net \
    --clearenv --dev /dev --proc /proc --ro-bind "$dir/registry" /test --remount-ro / \
    --setenv MANGANESE_PAGE_TABLES 1 --setenv LIBGC_MARKER_THREADS 1 --setenv LIBGC_PRIMITIVE_STORAGE_CAGE_GIB 16 \
    --setenv LIBGC_VERIFY_MINOR_GC 1 --setenv LIBGC_MOVE_EVERYTHING 1 --setenv LIBJS_JIT off --setenv LIBWASM_JIT off -- /test
kache "$rustc" --crate-name engine_js "$@" -C "link-arg=-Wl,-Map=$dir/js.map" -o "$shell" oracle/harness/engine-js/main.rs
require_static_pie "$shell" "$dir"
check_js_map "$dir/js.map" 0
export MANGANESE_PAGE_TABLES=1 LIBGC_MARKER_THREADS=1 LIBGC_PRIMITIVE_STORAGE_CAGE_GIB=16
check_shell() {
    TMPDIR="$1" unshare -Urnp --mount-proc --kill-child prlimit --core=0:0 -- sh oracle/harness/engine-js/check.sh --static-page
}
check_shell "$dir"
if [ "$runtime" != musl ]; then
    check_shell "$dir/crabc"
    mv "$dir/crabc/engine-js.crabc-link-trace" "$dest/crabc.trace"
    mv "$dir/crabc/engine-js" "$dest/engine-js-crabc"
    sha256sum "$dest/engine-js-crabc"
fi
mv "$dir/js.map" "$dest/js.map"
mv "$shell" "$dest/engine-js"
sha256sum "$dest/engine-js"
