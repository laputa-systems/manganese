#!/bin/sh
# Generate and build the no-GLib base from the pinned read-only source view.
set -eu
series=089df5777ac1867ec40d4e7548257211804d60d7e48264d8a65f743000d88100
[ "$(cat /source/metadata/capture-series)" = "$series" ] || { printf 'unexpected capture series\n' >&2; exit 1; }
python3 -m json.tool /source/metadata/gate-c-report.json >/dev/null
grep -q '"status": "complete"' /source/metadata/gate-c-report.json
grep -q '"network": "none"' /source/metadata/gate-c-report.json
grep -Fqx 'inputs_lock_sha256=f221f0e694a3d677f3e3fa68ec2e47c0697d86b6f024467f58dcec9dcd2fec0c' /source/metadata/fetch-complete.stamp
python3 -m json.tool /source/metadata/source-inputs.json >/dev/null
grep -q '"status": "complete"' /source/metadata/source-inputs.json
grep -q '"chromium_version": "156.0.8078.79"' /source/metadata/source-inputs.json
printf '%s  %s\n' da9336d2e161f9133bdf120136e855a0e4fa0a2bd5d3f236b30187f18731c5d6803aa3f2b78f1510fa9dfc88c779e4f10bf9123b826b28c18ceef97e83cf3c30 /source/inputs/chromium-156.0.8078.79-base.tar.zst | sha512sum -c -
printf '%s  %s\n' decfbfc4c83745b54a702f1bb39a2c9565dd4d768c815f4ba7426a651c2963ba /source/metadata/chromium-wayland-release.args.gn | sha256sum -c -
mkdir -p /tmp/work/src/chrome/build /tmp/work/src/out
for path in /source/src/* /source/src/.[!.]*; do
    [ -e "$path" ] || [ -L "$path" ] || continue
    name=${path##*/}
    [ "$name" = out ] && continue
    [ "$name" = chrome ] && continue
    ln -s "$path" "/tmp/work/src/$name"
done
for path in /source/src/chrome/* /source/src/chrome/.[!.]*; do
    [ -e "$path" ] || [ -L "$path" ] || continue
    name=${path##*/}
    [ "$name" = build ] && continue
    ln -s "$path" "/tmp/work/src/chrome/$name"
done
for path in /source/src/chrome/build/* /source/src/chrome/build/.[!.]*; do
    [ -e "$path" ] || [ -L "$path" ] || continue
    name=${path##*/}
    [ "$name" = pgo_profiles ] && continue
    ln -s "$path" "/tmp/work/src/chrome/build/$name"
done
profile=$(cat /tmp/work/src/chrome/build/linux.pgo.txt)
[ "$profile" = "$(basename "$profile")" ] || { printf 'invalid PGO profile path\n' >&2; exit 1; }
printf '%s  %s\n' 10a8cfb789e4bddac1d65ba04314403b912d339111187abf0eb3be00dcac6b32 "/source/src/chrome/build/pgo_profiles/$profile" | sha256sum -c -
mkdir -p /result/pgo
if [ ! -f "/result/pgo/$profile" ]; then
    cp -p "/source/src/chrome/build/pgo_profiles/$profile" "/result/pgo/$profile"
fi
printf '%s  %s\n' 10a8cfb789e4bddac1d65ba04314403b912d339111187abf0eb3be00dcac6b32 "/result/pgo/$profile" | sha256sum -c -
[ -f "/result/pgo/$profile.lock" ] || : > "/result/pgo/$profile.lock"
ln -s /result/pgo /tmp/work/src/chrome/build/pgo_profiles
cd /tmp/work/src
args=$(sed 's/^use_glib = true$/use_glib = false/' /source/metadata/chromium-wayland-release.args.gn)
printf '%s\n' "$args" | grep -Fx 'use_glib = false'
out=/tmp/work/out/blink-noglib
if [ ! -f "$out/build.ninja" ]; then
    ./buildtools/linux64/gn gen "$out" --root=/tmp/work/src --fail-on-unused-args --args="$args"
fi
printf '%s  %s\n' 2fe7fba0876698314b9cb65b60aaf29bd759f770ec3c75ad00e8af163122d3cd "$out/args.gn" | sha256sum -c -
./buildtools/linux64/gn desc "$out" //base:base defines | grep USE_GLIB && exit 1
./buildtools/linux64/gn desc "$out" //base:base sources | grep -F 'message_pump_epoll.cc'
cp "$out/args.gn" /result/effective-args.gn
./third_party/ninja/ninja -C "$out" -n base > /result/base-dry-run.txt
export KACHE_DISABLED=1 TMPDIR=/tmp
./third_party/ninja/ninja -C "$out" -j2 base
sha256sum "$out/obj/base/libbase.a" > /result/base.sha256
