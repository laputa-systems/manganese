#!/bin/sh
# Relink the same interpreter with the fleet x86-64 C runtime.
set -eu
stage=$1
shift
out=$stage/crabc
mkdir "$out"
: "${CRABC_STATIC:?point to the pinned x86-64 Crabc static release archive}"
: "${XSH_SOURCE:?point to the XSH checkout containing the pinned linker}"
revision=9fd9ac281543b19bac8185f9e06364c143705d50
linker=$out/crabc-linker.sh
git -C "$XSH_SOURCE" show "$revision:dev/crabc-linker.sh" >"$linker"
printf '%s  %s\n' 2fef435174ef9c566f17b98f8baa6ff2f4f6bd35cf43d58b49e4062332bb5666 "$linker" | sha256sum -c -
chmod +x "$linker"
printf '%s  %s\n' 2e611be906e0bf2ad5ba00bbcbd7ed9b4cfbbb381ad96c374dcdb9af2a6bd888 "$CRABC_STATIC" | sha256sum -c -
export XSH_CRABC="$out/runtime"
mkdir "$XSH_CRABC"
tar -xJf "$CRABC_STATIC" --strip-components=1 -C "$XSH_CRABC"

# The XSH linker takes archives. Keep the standalone link's lazy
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
        *) echo "unexpected standalone link input $item" >&2; exit 1 ;;
    esac
done <"$stage/standalone.rsp"
test "$group" = after
kache "$(rustup which rustc)" --crate-name engine_js "$@" -o "$out/engine-js" oracle/harness/engine-js/main.rs
trace=$out/engine-js.crabc-link-trace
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
