set -eu
mode=diagnostic
mkdir -p /tmp/work/src/chrome/build /tmp/work/src/out
for p in /source/src/* /source/src/.[!.]*; do
    [ -e "$p" ] || [ -L "$p" ] || continue
    n=${p##*/}
    [ "$n" = out ] && continue
    [ "$n" = chrome ] && continue
    [ "$mode" = repro ] && [ "$n" = build ] && continue
    ln -s "$p" "/tmp/work/src/$n"
done
if [ "$mode" = repro ]; then
    mkdir -p /tmp/work/src/build/rust/gni_impl
    for p in /source/src/build/* /source/src/build/.[!.]*; do
        [ -e "$p" ] || [ -L "$p" ] || continue
        n=${p##*/}
        [ "$n" = rust ] && continue
        ln -s "$p" "/tmp/work/src/build/$n"
    done
    for p in /source/src/build/rust/* /source/src/build/rust/.[!.]*; do
        [ -e "$p" ] || [ -L "$p" ] || continue
        n=${p##*/}
        [ "$n" = gni_impl ] && continue
        ln -s "$p" "/tmp/work/src/build/rust/$n"
    done
    for p in /source/src/build/rust/gni_impl/* /source/src/build/rust/gni_impl/.[!.]*; do
        [ -e "$p" ] || [ -L "$p" ] || continue
        n=${p##*/}
        [ "$n" = run_bindgen.py ] && continue
        ln -s "$p" "/tmp/work/src/build/rust/gni_impl/$n"
    done
    python3 /runner/capture-bindgen-input.py \
        /source/src/build/rust/gni_impl/run_bindgen.py \
        /tmp/work/src/build/rust/gni_impl/run_bindgen.py
fi
for p in /source/src/chrome/* /source/src/chrome/.[!.]*; do
    [ -e "$p" ] || [ -L "$p" ] || continue
    n=${p##*/}
    [ "$n" = build ] && continue
    ln -s "$p" "/tmp/work/src/chrome/$n"
done
for p in /source/src/chrome/build/* /source/src/chrome/build/.[!.]*; do
    [ -e "$p" ] || [ -L "$p" ] || continue
    n=${p##*/}
    [ "$n" = pgo_profiles ] && continue
    ln -s "$p" "/tmp/work/src/chrome/build/$n"
done
mkdir -p /tmp/work/src/chrome/build/pgo_profiles
profile=$(cat /tmp/work/src/chrome/build/linux.pgo.txt)
[ "$profile" = "$(basename "$profile")" ] || { printf 'invalid PGO profile path\n' >&2; exit 1; }
cp "/source/src/chrome/build/pgo_profiles/$profile" "/tmp/work/src/chrome/build/pgo_profiles/$profile"
printf '' > "/tmp/work/src/chrome/build/pgo_profiles/$profile.lock"


cd /tmp/work/src
args=$(sed 's/^use_glib = true$/use_glib = false/' /source/metadata/chromium-wayland-release.args.gn)
printf '%s\n' "$args" | grep -Fx "use_glib = false"
out=/tmp/work/out/blink-noglib
./buildtools/linux64/gn gen "$out" --root=/tmp/work/src --fail-on-unused-args --args="$args"
./buildtools/linux64/gn desc "$out" //base:base defines | grep 'USE_GLIB' && exit 1
./buildtools/linux64/gn desc "$out" //base:base sources | grep -E 'message_pump_(glib|epoll).cc'
printf 'BASE OUTPUTS\n'
./buildtools/linux64/gn desc "$out" //base:base outputs
printf 'BASE DEPENDENCIES\n'
./buildtools/linux64/gn desc "$out" //base:base deps --all | wc -l
./third_party/ninja/ninja -C "$out" -t targets all > /result/targets.txt
printf 'BASE DRY RUN\n'
./third_party/ninja/ninja -C "$out" -n base > /result/base-dry-run.txt
wc -l /result/base-dry-run.txt
cp "$out/args.gn" /result/args.gn
sha256sum /source/metadata/chromium-wayland-release.args.gn "$out/args.gn"
