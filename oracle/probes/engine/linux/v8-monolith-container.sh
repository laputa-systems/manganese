#!/bin/sh
# Private-container worker for v8-monolith.sh. Inputs are positional and pinned by the caller.
set -eu

[ "$#" -eq 6 ] || { printf 'v8-monolith-container: expected six pinned inputs\n' >&2; exit 2; }
expected_series=$1
expected_profile_sha=$2
mode=$3
expected_image_id=$4
expected_inputs_lock_sha=$5
expected_tar_sha512=$6

[ "$(cat /source/metadata/capture-series)" = "$expected_series" ] || {
    printf 'source capture-series digest mismatch\n' >&2; exit 1;
}
python3 -m json.tool /source/metadata/gate-c-report.json >/dev/null
grep -q '"status": "complete"' /source/metadata/gate-c-report.json \
    || { printf 'source Gate C report is not complete\n' >&2; exit 1; }
grep -q '"network": "none"' /source/metadata/gate-c-report.json \
    || { printf 'source Gate C report is not offline\n' >&2; exit 1; }
grep -Fqx "inputs_lock_sha256=$expected_inputs_lock_sha" /source/metadata/fetch-complete.stamp \
    || { printf 'source fetch stamp has another inputs.lock digest\n' >&2; exit 1; }
python3 -m json.tool /source/metadata/fetch-inputs.json >/dev/null
grep -Fq "\"inputs_lock_sha256\": \"$expected_inputs_lock_sha\"" /source/metadata/fetch-inputs.json \
    || { printf 'fetch inputs report has another inputs.lock digest\n' >&2; exit 1; }
grep -Fq "\"sha512\": \"$expected_tar_sha512\"" /source/metadata/fetch-inputs.json \
    || { printf 'fetch inputs report has another Chromium package hash\n' >&2; exit 1; }
python3 -m json.tool /source/metadata/source-inputs.json >/dev/null
grep -q '"status": "complete"' /source/metadata/source-inputs.json \
    || { printf 'source transformation report is incomplete\n' >&2; exit 1; }
grep -q '"chromium_version": "156.0.8078.79"' /source/metadata/source-inputs.json \
    || { printf 'source transformation report has another Chromium version\n' >&2; exit 1; }
grep -q '"devtools_revision": "8c62f844ad8e0664ff41a633bfc17c472f1c5fd6"' /source/metadata/source-inputs.json \
    || { printf 'source transformation report has another DevTools revision\n' >&2; exit 1; }
[ -f /source/inputs/chromium-156.0.8078.79-base.tar.zst ] \
    || { printf 'pinned Chromium package is missing\n' >&2; exit 1; }
tar_line=$(sha512sum /source/inputs/chromium-156.0.8078.79-base.tar.zst)
tar_sha512=${tar_line%% *}
[ "$tar_sha512" = "$expected_tar_sha512" ] || { printf 'pinned Chromium package digest mismatch\n' >&2; exit 1; }
profile=$(cat /source/src/chrome/build/linux.pgo.txt)
source_profile=/source/src/chrome/build/pgo_profiles/$profile
source_profile_line=$(sha256sum "$source_profile")
source_profile_sha=${source_profile_line%% *}
[ "$source_profile_sha" = "$expected_profile_sha" ] \
    || { printf 'source PGO digest mismatch\n' >&2; exit 1; }
[ "$(sed -n 's/^MAJOR=//p' /source/src/chrome/VERSION)" = 156 ] || {
    printf 'source Chromium major version mismatch\n' >&2; exit 1;
}

# The caller may keep /tmp/work on a private durable volume so a stopped
# one-worker Ninja build can resume. Rebuild only the disposable source view;
# preserve the sibling GN output, Ninja log, and object files.
if [ -e /tmp/work/src ] || [ -L /tmp/work/src ]; then
    [ -d /tmp/work/src ] && [ ! -L /tmp/work/src ] || {
        printf 'private source view has an unexpected type\n' >&2; exit 1;
    }
    rm -rf /tmp/work/src
fi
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

root_count=$(grep -c '^root_extra_deps[[:space:]]*=' /source/metadata/chromium-wayland-release.args.gn) \
    || { printf 'production GN args have no root_extra_deps\n' >&2; exit 1; }
[ "$root_count" = 1 ] || { printf 'production GN args have %s root_extra_deps settings\n' "$root_count" >&2; exit 1; }
sed 's@^root_extra_deps[[:space:]]*=.*$@root_extra_deps = [ "//tools/hermetic_smoke", "//v8:v8_monolith" ]@' \
    /source/metadata/chromium-wayland-release.args.gn > /tmp/work/args.gn
printf '\nv8_monolithic = true\nv8_use_external_startup_data = false\ncc_wrapper = ""\nrust_compiler_wrapper = ""\n' >> /tmp/work/args.gn

args=$(cat /tmp/work/args.gn)
cd /tmp/work/src
out=/tmp/work/out/v8-monolith
mkdir -p "$(dirname "$out")"
printf 'v8-monolith: generating private GN graph\n' >&2
./buildtools/linux64/gn gen "$out" --root=/tmp/work/src --fail-on-unused-args --args="$args" >&2
printf 'v8-monolith: verifying Ninja dry-run edge count\n' >&2
./third_party/ninja/ninja -C "$out" -n v8_monolith > /tmp/work/ninja-dry-run.txt
edges=$(wc -l < /tmp/work/ninja-dry-run.txt)
edges=${edges##* }
[ "$edges" = 3478 ] || { printf 'unexpected Ninja dry-run line count: %s\n' "$edges" >&2; exit 1; }
source_profile_line=$(sha256sum "$source_profile")
source_profile_sha=${source_profile_line%% *}
copy_profile_line=$(sha256sum "/tmp/work/src/chrome/build/pgo_profiles/$profile")
copy_profile_sha=${copy_profile_line%% *}
[ "$source_profile_sha" = "$copy_profile_sha" ] || { printf 'private PGO copy differs\n' >&2; exit 1; }
fetch_inputs_line=$(sha256sum /source/metadata/fetch-inputs.json)
fetch_inputs_sha=${fetch_inputs_line%% *}
source_inputs_line=$(sha256sum /source/metadata/source-inputs.json)
source_inputs_sha=${source_inputs_line%% *}
production_args_line=$(sha256sum /source/metadata/chromium-wayland-release.args.gn)
production_args_sha=${production_args_line%% *}
effective_args_line=$(sha256sum /tmp/work/args.gn)
effective_args_sha=${effective_args_line%% *}

if [ "$mode" = build ]; then
    printf 'v8-monolith: building v8_monolith with Ninja -j1 and no shared cache\n' >&2
    unset CCACHE_DIR RUSTC_WRAPPER
    export CCACHE_DISABLE=1 HOME=/tmp/home TMPDIR=/tmp
    mkdir -p "$HOME"
    ./third_party/ninja/ninja -C "$out" -j1 v8_monolith >&2
    archive=$out/obj/v8/libv8_monolith.a
    [ -s "$archive" ] || { printf 'missing archive %s\n' "$archive" >&2; exit 1; }
    [ "$(dd if="$archive" bs=8 count=1 2>/dev/null)" = '!<arch>' ] || { printf 'archive magic mismatch\n' >&2; exit 1; }
    cp "$archive" /artifact/v8_monolith.a
    archive_line=$(sha256sum /artifact/v8_monolith.a)
    archive_sha=${archive_line%% *}
    archive_bytes=$(wc -c < /artifact/v8_monolith.a)
    archive_bytes=${archive_bytes##* }
    printf '{"schema":1,"status":"built","target":"//v8:v8_monolith","source_series":"%s","builder_image_id":"%s","inputs_lock_sha256":"%s","chromium_archive_sha512":"%s","fetch_inputs_sha256":"%s","source_inputs_sha256":"%s","production_gn_args_sha256":"%s","effective_gn_args_sha256":"%s","pgo_sha256":"%s","ninja_dry_run_lines":%s,"ninja_jobs":1,"archive":"v8_monolith.a","archive_bytes":%s,"archive_sha256":"%s"}\n' \
        "$expected_series" "$expected_image_id" "$expected_inputs_lock_sha" "$tar_sha512" "$fetch_inputs_sha" "$source_inputs_sha" "$production_args_sha" "$effective_args_sha" "$copy_profile_sha" "$edges" "$archive_bytes" "$archive_sha" > /artifact/v8_monolith.json
elif [ "$mode" = commands ]; then
    target=gen/build/rust/allocator/alloc_error_handler_impl_ffi_generator/bindings.rs
    printf 'v8-monolith: inspecting Ninja commands for %s\n' "$target" >&2
    ./third_party/ninja/ninja -C "$out" -t commands "$target" > /tmp/work/bindgen-commands.txt
    ./third_party/ninja/ninja -C "$out" -n "$target" > /tmp/work/bindgen-dry-run.txt
    command_line_count=$(wc -l < /tmp/work/bindgen-commands.txt)
    command_line_count=${command_line_count##* }
    target_line_count=$(wc -l < /tmp/work/bindgen-dry-run.txt)
    target_line_count=${target_line_count##* }
    commands_line=$(sha256sum /tmp/work/bindgen-commands.txt)
    commands_sha=${commands_line%% *}
    cp /tmp/work/bindgen-commands.txt /artifact/bindgen-commands.txt
    cp /tmp/work/bindgen-dry-run.txt /artifact/bindgen-dry-run.txt
    printf '{"schema":1,"status":"commands","target":"%s","source_series":"%s","builder_image_id":"%s","inputs_lock_sha256":"%s","chromium_archive_sha512":"%s","fetch_inputs_sha256":"%s","source_inputs_sha256":"%s","production_gn_args_sha256":"%s","effective_gn_args_sha256":"%s","pgo_sha256":"%s","ninja_commands_lines":%s,"ninja_dry_run_lines":%s,"commands_sha256":"%s"}\n' \
        "$target" "$expected_series" "$expected_image_id" "$expected_inputs_lock_sha" "$tar_sha512" "$fetch_inputs_sha" "$source_inputs_sha" "$production_args_sha" "$effective_args_sha" "$copy_profile_sha" "$command_line_count" "$target_line_count" "$commands_sha" > /artifact/report.json
elif [ "$mode" = repro ]; then
    target=gen/build/rust/allocator/alloc_error_handler_impl_ffi_generator/bindings.rs
    printf 'v8-monolith: reproducing only %s with Ninja -j1\n' "$target" >&2
    ./third_party/ninja/ninja -C "$out" -t commands "$target" > /tmp/work/bindgen-commands.txt
    ./third_party/ninja/ninja -C "$out" -n "$target" > /tmp/work/bindgen-dry-run.txt
    target_line_count=$(wc -l < /tmp/work/bindgen-dry-run.txt)
    target_line_count=${target_line_count##* }
    [ "$target_line_count" = 5 ] || { printf 'unexpected bindgen target dry-run lines: %s\n' "$target_line_count" >&2; exit 1; }
    commands_line=$(sha256sum /tmp/work/bindgen-commands.txt)
    commands_sha=${commands_line%% *}
    cp /tmp/work/bindgen-commands.txt /artifact/bindgen-commands.txt
    cp /tmp/work/bindgen-dry-run.txt /artifact/bindgen-dry-run.txt
    cp /tmp/work/args.gn /artifact/effective-args.gn
    cp "$out/args.gn" /artifact/generated-args.gn
    cp /source/src/build/rust/allocator/alloc_error_handler_impl.h /artifact/alloc_error_handler_impl.h
    cp /tmp/work/src/build/rust/gni_impl/run_bindgen.py /artifact/run_bindgen.py
    if ./third_party/ninja/ninja -C "$out" -j1 "$target" > /tmp/work/repro.log 2>&1; then
        build_status=0
        repro_status=passed
    else
        build_status=$?
        repro_status=reproduced_failure
    fi
    cp /tmp/work/repro.log /artifact/repro.log
    rustfmt_version=$(third_party/rust-toolchain/bin/rustfmt --version)
    printf '%s\n' "$rustfmt_version" > /artifact/rustfmt-version.txt
    rustc_version=$(third_party/rust-toolchain/bin/rustc --version --verbose)
    printf '%s\n' "$rustc_version" > /artifact/rustc-version.txt
    ice_count=0
    for f in "$out"/rustc-ice-*.txt; do
        [ -f "$f" ] || continue
        cp "$f" "/artifact/${f##*/}"
        ice_count=$((ice_count + 1))
    done
    binding_line=$(sha256sum /artifact/bindings-before-rustfmt.rs)
    binding_sha=${binding_line%% *}
    formatted_binding_sha=none
    if [ -f /artifact/bindings-after-rustfmt.rs ]; then
        formatted_binding_line=$(sha256sum /artifact/bindings-after-rustfmt.rs)
        formatted_binding_sha=${formatted_binding_line%% *}
    fi
    header_line=$(sha256sum /artifact/alloc_error_handler_impl.h)
    header_sha=${header_line%% *}
    runner_line=$(sha256sum /artifact/run_bindgen.py)
    runner_sha=${runner_line%% *}
    printf '{"schema":1,"status":"%s","target":"%s","ninja_status":%s,"ninja_dry_run_lines":%s,"source_series":"%s","builder_image_id":"%s","inputs_lock_sha256":"%s","chromium_archive_sha512":"%s","production_gn_args_sha256":"%s","effective_gn_args_sha256":"%s","pgo_sha256":"%s","commands_sha256":"%s","bindings_sha256":"%s","formatted_bindings_sha256":"%s","header_sha256":"%s","captured_run_bindgen_sha256":"%s","rustc_ice_files":%s}\n' \
        "$repro_status" "$target" "$build_status" "$target_line_count" "$expected_series" "$expected_image_id" "$expected_inputs_lock_sha" "$tar_sha512" "$production_args_sha" "$effective_args_sha" "$copy_profile_sha" "$commands_sha" "$binding_sha" "$formatted_binding_sha" "$header_sha" "$runner_sha" "$ice_count" > /artifact/report.json
else
    printf '{"schema":1,"status":"planned","target":"//v8:v8_monolith","source_series":"%s","builder_image_id":"%s","inputs_lock_sha256":"%s","chromium_archive_sha512":"%s","fetch_inputs_sha256":"%s","source_inputs_sha256":"%s","production_gn_args_sha256":"%s","effective_gn_args_sha256":"%s","pgo_sha256":"%s","ninja_dry_run_lines":%s,"ninja_jobs":1}\n' \
        "$expected_series" "$expected_image_id" "$expected_inputs_lock_sha" "$tar_sha512" "$fetch_inputs_sha" "$source_inputs_sha" "$production_args_sha" "$effective_args_sha" "$copy_profile_sha" "$edges"
fi
