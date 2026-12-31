#!/bin/sh
# Relink the interpreter or the combined browser with the fleet x86-64 C runtime.
set -eu
stage=$1
case "$2" in
    crabc) digest=2e611be906e0bf2ad5ba00bbcbd7ed9b4cfbbb381ad96c374dcdb9af2a6bd888 ;;
    crabc-browser) digest=313290822e228acd2decb339f97a7a994ba26d592451bac9305b561eda9db912 ;;
    *) exit 2 ;;
esac
target=$3
shift 3
case "$target" in
    interpreter) out=$stage/crabc; response=standalone; rustc=$1; shift ;;
    browser) out=$stage/crabc-browser; response=page ;;
    *) exit 2 ;;
esac
mkdir "$out"
: "${CRABC_STATIC:?point to the pinned x86-64 Crabc static archive}"
: "${XSH_SOURCE:?point to the XSH checkout containing the pinned linker}"
revision=9fd9ac281543b19bac8185f9e06364c143705d50
linker=$out/crabc-linker.sh
git -C "$XSH_SOURCE" show "$revision:dev/crabc-linker.sh" >"$linker"
printf '%s  %s\n' 2fef435174ef9c566f17b98f8baa6ff2f4f6bd35cf43d58b49e4062332bb5666 "$linker" | sha256sum -c -
chmod +x "$linker"
if [ "$target" = browser ]; then
    # Cargo can move the binary away from rustc's temporary link directory.
    # Preserve the trace beside the pinned linker before rustc cleans up.
    linker=$out/trace-browser.sh
    export MANGANESE_LINK_TRACE="$PWD/oracle/harness/engine-closure/link_trace.py"
    cat >"$linker" <<'EOF'
#!/bin/sh
set -eu
dir=${0%/*}
if [ -n "${MANGANESE_LINK_INPUTS:-}" ]; then
    # The pinned driver admits no map arguments. Request diagnostics only
    # at its final mold invocation and leave its argument checks intact.
    (
        mold() {
            command mold --Map "$dir/browser.map" --print-gc-sections="$dir/browser.gc" "$@"
        }
        . "$dir/crabc-linker.sh"
    )
else
    "$dir/crabc-linker.sh" "$@"
fi
while [ "$#" -ge 2 ]; do
    if [ "$1" = -o ]; then
        mv "$2.crabc-link-trace" "$dir/browser.trace"
        if [ -n "${MANGANESE_LINK_INPUTS:-}" ]; then
            python3 -B "$MANGANESE_LINK_TRACE" --sections --retain "$MANGANESE_LINK_INPUTS" \
                "$2" "$dir/browser.trace" >/dev/null
        fi
        exit 0
    fi
    shift
done
exit 1
EOF
    chmod +x "$linker"
fi
printf '%s  %s\n' "$digest" "$CRABC_STATIC" | sha256sum -c -
export XSH_CRABC="$out/runtime"
mkdir "$XSH_CRABC"
tar -xJf "$CRABC_STATIC" --strip-components=1 -C "$XSH_CRABC"

# The XSH linker takes archives. Keep the musl link's lazy
# extraction of C++ objects and use Crabc's builtins before any Rust
# staticlib can supply a second copy of e.g. __popcountdi2.
set -- "$@" -C "linker=$linker" -C link-self-contained=no \
    -C "link-arg=$XSH_CRABC/sysroot/usr/lib/libcrabc-builtins.a"
group=before
while IFS= read -r item; do
    case "$group:$item" in
        before:--start-lib) group=objects ;;
        objects:/*.o) printf '%s\n' "$item" >>"$out/objects" ;;
        objects:--end-lib)
            llvm-ar rcsT "$out/donor.a" "@$out/objects"
            set -- "$@" -C "link-arg=$out/donor.a"
            group=after ;;
        after:*/libclang_rt.builtins-x86_64.a) ;;
        before:/*.a|after:/*.a) set -- "$@" -C "link-arg=$item" ;;
        *) echo "unexpected $target link input $item" >&2; exit 1 ;;
    esac
done <"$stage/$response.rsp"
test "$group" = after
if [ "$target" = interpreter ]; then
    kache "$rustc" --crate-name engine_js "$@" -o "$out/engine-js" oracle/harness/engine-js/main.rs
    trace=$out/engine-js.crabc-link-trace
else
    export MANGANESE_REVISION
    MANGANESE_REVISION=$(git rev-parse --short=12 HEAD)
    export CARGO_TARGET_DIR="$TMPDIR/engine-static/page/host-crabc" CARGO_BUILD_JOBS="${CPU_SLOT_COUNT:?}" RUSTC_WRAPPER=kache
    export RUSTFLAGS="-C target-feature=+crt-static -C relocation-model=pie"
    triple=x86_64-unknown-linux-musl
    cargo rustc --locked --offline --release --target "$triple" -p manganese --features embedded -- "$@"
    release=$CARGO_TARGET_DIR/$triple/release
    trace=$out/browser.trace
    cp "$release/manganese" "$out/manganese"
    # The pinned linker emits an extraction trace but no section map.
    # Require the same block table setup and reclamation as the musl link.
    rg -qF "$stage/objects/Libraries/LibGC/CMakeFiles/LibGC.dir/HeapBlock.cpp.o" "$trace"
    rg -qF '/liblibgc_rust.a(libgc_rust-' "$trace"
    llvm-nm --defined-only "$out/manganese" >"$out/symbols"
    rg -q ' _GLOBAL__sub_I_HeapBlock[.]cpp$' "$out/symbols"
    rg -q '10block_pool.*9BlockPool7reclaim' "$out/symbols"
    rg -q ' _ZN2GC19g_block_descriptorsE$' "$out/symbols"
    rg -q ' gc_card_table$' "$out/symbols"
fi
for input in sysroot/usr/lib/rcrt1.o sysroot/usr/lib/crti.o sysroot/usr/lib/crtn.o \
    sysroot/usr/lib/libcrabc-builtins.a sysroot/usr/lib/libc.a unwind/libcrabc-unwind.a; do
    rg -qF "trace: $XSH_CRABC/$input" "$trace"
done
awk -v root="trace: $XSH_CRABC/" '
    /\/(libc[.]a\(|(r?crt1|crti|crtn)[.]o$)/ && index($0,root) != 1 {
        print "foreign C runtime input: " $0 > "/dev/stderr"
        exit 1
    }
' "$trace"
