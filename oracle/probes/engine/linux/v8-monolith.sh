#!/bin/sh
# Generate and optionally build the pinned standalone V8 monolith in private tmpfs.
set -eu

version='v8-monolith-prep 3 (git c30217a6357480c5dd2a1588f4bcb981f5716271)'
image='manganese-oracle-builder:156.0.8078.79-amd64-935e477ccc67'
image_id='sha256:6ac9e067d7038d17acc4b5f876e0793ad39a334bb9c1d5666ed2f6b7c17c2c02'
volume='manganese-oracle-work-amd64'
series='089df5777ac1867ec40d4e7548257211804d60d7e48264d8a65f743000d88100'
profile_sha='10a8cfb789e4bddac1d65ba04314403b912d339111187abf0eb3be00dcac6b32'
inputs_lock_sha='f221f0e694a3d677f3e3fa68ec2e47c0697d86b6f024467f58dcec9dcd2fec0c'
chromium_tar_sha512='da9336d2e161f9133bdf120136e855a0e4fa0a2bd5d3f236b30187f18731c5d6803aa3f2b78f1510fa9dfc88c779e4f10bf9123b826b28c18ceef97e83cf3c30'

usage() {
    cat <<'EOF'
Usage:
  oracle/probes/engine/linux/v8-monolith.sh --plan
  oracle/probes/engine/linux/v8-monolith.sh --build OUTPUT_DIR
  oracle/probes/engine/linux/v8-monolith.sh --bindgen-commands OUTPUT_DIR
  oracle/probes/engine/linux/v8-monolith.sh --bindgen-repro OUTPUT_DIR
  oracle/probes/engine/linux/v8-monolith.sh --help | --version

Generate the actual //v8:v8_monolith Ninja graph from the prepared pinned
Chromium source. --plan runs GN and Ninja dry-run only. --build runs the same
preparation followed by Ninja -j1 and publishes v8_monolith.a plus a JSON
provenance record into a new OUTPUT_DIR. It refuses an existing output directory.
--bindgen-commands writes Ninja's commands and dry-run for Chromium's
alloc_error_handler_impl_ffi binding generator to a new OUTPUT_DIR; it does
not compile that target.
--bindgen-repro runs only that generated binding target and preserves the
input, command, log and rustc ICE report in OUTPUT_DIR. Exit 1 with a
reproduced_failure JSON report means the pinned failure was reproduced.

The source volume and runner are mounted read-only. The pinned Chromium
package and profile are rehashed before use. An 8 GiB executable tmpfs holds
the private source view, GN graph and intermediates; the container has a
10 GiB memory/swap limit, 2 CPU limit and 512 PID limit. No compiler cache is
mounted or enabled. Ctrl-C/SIGTERM stops the Docker run and discards staging
data. A successful archive and report are published together by one rename.

Examples:
  oracle/probes/engine/linux/v8-monolith.sh --plan
  oracle/probes/engine/linux/v8-monolith.sh --build /dev/shm/manganese-v8
  oracle/probes/engine/linux/v8-monolith.sh --bindgen-commands /dev/shm/v8-bindgen-commands
  oracle/probes/engine/linux/v8-monolith.sh --bindgen-repro /dev/shm/v8-bindgen-repro

Output is one JSON object on stdout; progress and diagnostics go to stderr.
Exit 0 means the graph was generated (plan), archive was published (build),
or commands were recorded (bindgen-commands). Exit 1 means pinned input or
execution failure; bindgen-repro also returns 1 when its JSON report says
`reproduced_failure`, while preserving the diagnostic directory. Exit 2 is
usage error. Check memory and output-filesystem capacity before --build.
EOF
}

fail() { printf 'v8-monolith: %s\n' "$*" >&2; exit 1; }

if [ "$#" -eq 1 ]; then
    case $1 in
        --help|-h) usage; exit 0 ;;
        --version) printf '%s\n' "$version"; exit 0 ;;
        --plan) mode=plan; output= ;;
        --bindgen-commands) usage >&2; exit 2 ;;
        *) usage >&2; exit 2 ;;
    esac
elif [ "$#" -eq 2 ] && [ "$1" = --build ]; then
    mode=build
    output=$2
elif [ "$#" -eq 2 ] && [ "$1" = --bindgen-commands ]; then
    mode=commands
    output=$2
elif [ "$#" -eq 2 ] && [ "$1" = --bindgen-repro ]; then
    mode=repro
    output=$2
else
    if [ "$#" -eq 0 ]; then
        usage
        exit 0
    fi
    usage >&2
    exit 2
fi

[ "$(uname -m)" = x86_64 ] || fail 'pinned builder is x86_64 only'
command -v docker >/dev/null 2>&1 || fail 'docker is required'
actual_image_id=$(docker image inspect "$image" --format '{{.Id}}' 2>/dev/null) \
    || fail "builder image $image is unavailable"
[ "$actual_image_id" = "$image_id" ] || fail "builder image has unpinned ID $actual_image_id"
docker volume inspect "$volume" >/dev/null 2>&1 || fail "missing prepared source volume $volume"

script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)
repo_root=$(CDPATH='' cd "$script_dir/../../../.." && pwd -P)
container_script=$script_dir/v8-monolith-container.sh
[ -f "$container_script" ] || fail "missing container runner $container_script"
lock_line=$(sha256sum "$repo_root/oracle/build/config/inputs.lock") || fail 'cannot hash inputs.lock'
[ "${lock_line%% *}" = "$inputs_lock_sha" ] || fail 'checked-in inputs.lock does not match the source-volume pin'
stage=
container_pid=
lock=
cleanup() {
    [ -z "$stage" ] || rm -rf "$stage" || true
    [ -z "$lock" ] || rmdir "$lock" 2>/dev/null || true
}
interrupted() {
    signal=$1
    printf 'v8-monolith: interrupted; stopping private container and discarding staging data\n' >&2
    trap - INT TERM
    if [ -n "$container_pid" ]; then
        kill -TERM "$container_pid" 2>/dev/null || true
        wait "$container_pid" 2>/dev/null || true
    fi
    cleanup
    kill -"$signal" "$$"
}
trap cleanup EXIT
trap 'interrupted INT' INT
trap 'interrupted TERM' TERM

if [ "$mode" != plan ]; then
    [ -n "$output" ] || { usage >&2; exit 2; }
    case $output in
        *:*|*,*) fail 'OUTPUT_DIR must not contain colon or comma' ;;
    esac
    case $output in
        /*) ;;
        *) output=$PWD/$output ;;
    esac
    output_name=${output##*/}
    output_parent=${output%/*}
    [ -n "$output_name" ] && [ "$output_name" != . ] && [ "$output_name" != .. ] \
        || fail 'OUTPUT_DIR must name a new directory'
    [ -n "$output_parent" ] || output_parent=/
    mkdir -p "$output_parent"
    output_parent=$(CDPATH='' cd "$output_parent" && pwd -P)
    output=$output_parent/$output_name
    [ ! -e "$output" ] && [ ! -L "$output" ] || fail "refusing to overwrite existing output directory $output"
    lock_candidate=$output.lock
    mkdir "$lock_candidate" 2>/dev/null || fail "another build owns output lock $lock_candidate"
    lock=$lock_candidate
    stage=$(mktemp -d "$output_parent/.v8-monolith.XXXXXX")
fi

if [ "$mode" != plan ]; then
    docker run --rm --init --network=none --memory=10g --memory-swap=10g --cpus=2 --pids-limit=512 \
        --tmpfs /tmp:rw,exec,size=8000m,mode=1777 \
        --mount "type=volume,src=$volume,dst=/source,readonly" \
        --mount "type=bind,src=$script_dir,dst=/runner,readonly" \
        --mount "type=bind,src=$stage,dst=/artifact" \
        "$image_id" sh /runner/v8-monolith-container.sh "$series" "$profile_sha" "$mode" "$image_id" "$inputs_lock_sha" "$chromium_tar_sha512" > "$stage/result.json" &
    container_pid=$!
    if wait "$container_pid"; then :; else
        status=$?
        container_pid=
        fail "private build failed with status $status; no output was published"
    fi
    container_pid=
    if [ "$mode" = build ]; then
        [ -s "$stage/v8_monolith.a" ] && [ -s "$stage/v8_monolith.json" ] \
            || fail 'builder did not produce archive and report'
    else
        [ -s "$stage/report.json" ] && [ -s "$stage/bindgen-commands.txt" ] && [ -s "$stage/bindgen-dry-run.txt" ] \
            || fail 'builder did not produce bindgen command evidence'
        if [ "$mode" = repro ]; then
            [ -s "$stage/repro.log" ] && [ -s "$stage/bindings-before-rustfmt.rs" ] \
                || fail 'builder did not preserve bindgen failure reproduction'
        fi
    fi
    [ ! -e "$output" ] && [ ! -L "$output" ] || fail "output directory appeared during build: $output"
    mv "$stage" "$output"
    stage=
    if [ "$mode" = build ]; then
        cat "$output/v8_monolith.json"
    else
        cat "$output/report.json"
        if [ "$mode" = repro ] && grep -Fq '"status":"reproduced_failure"' "$output/report.json"; then
            exit 1
        fi
    fi
else
    docker run --rm --network=none --memory=10g --memory-swap=10g --cpus=2 --pids-limit=512 \
        --tmpfs /tmp:rw,exec,size=8000m,mode=1777 \
        --mount "type=volume,src=$volume,dst=/source,readonly" \
        --mount "type=bind,src=$script_dir,dst=/runner,readonly" \
        "$image_id" sh /runner/v8-monolith-container.sh "$series" "$profile_sha" "$mode" "$image_id" "$inputs_lock_sha" "$chromium_tar_sha512"
fi
