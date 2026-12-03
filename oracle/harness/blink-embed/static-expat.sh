#!/bin/sh
set -eu

here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
source_root=/work/src/third_party/expat
llvm=/opt/chromium-llvm/bin
cd "$source_root"
sha256sum -c "$here/expat.sha256" >/dev/null

if [ -d /output/libexpat.a ]; then
    printf '%s\n' '/output/libexpat.a is a directory' >&2
    exit 1
fi
stage=$(mktemp -d /output/.expat.XXXXXXXX)
trap 'rm -rf "$stage"' 0
interrupt() {
    trap - 0 HUP INT TERM
    rm -rf "$stage"
    kill -s "$1" "$$"
}
trap 'interrupt HUP' HUP
trap 'interrupt INT' INT
trap 'interrupt TERM' TERM
cd "$stage"
for unit in xmlparse xmlrole xmltok random_dev_urandom; do
    "$llvm/clang" -std=c11 -D_GNU_SOURCE -D_LIB -DHAVE_EXPAT_CONFIG_H -DXML_STATIC \
        -fPIC -O2 -I"$source_root/include/expat_config" -I"$source_root/src/expat/lib" \
        -c "$source_root/src/expat/lib/$unit.c" -o "$unit.o"
done
"$llvm/llvm-ar" rcsD libexpat.a xmlparse.o xmlrole.o xmltok.o random_dev_urandom.o
printf '%s  libexpat.a\n' 974dbf03a9239ad4e92372cbc34629fd6abaafd7e95b725f7d1798384b1b1c4b | sha256sum -c -
ln libexpat.a /output/libexpat.a
