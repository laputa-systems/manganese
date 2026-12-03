#!/bin/sh
# One-shot outer for a private ctrs engine. The builder image is read on stdin.
set -eu

[ "$#" -eq 5 ] || { printf 'resume outer: expected five pinned inputs\n' >&2; exit 2; }
expected_series=$1
expected_profile_sha=$2
expected_image_id=$3
expected_inputs_lock_sha=$4
expected_tar_sha512=$5

repo=/home/josh/repos/laputa-systems/manganese/.work/wt/v8-archive-prep
ctrs=$repo/.work/tmp/v8-bindgen-ctrs/qualification/ctrs
docker_cli=$repo/.work/tmp/v8-bindgen-ctrs2/qualification/tools/docker
runner=/runner
image=manganese-oracle-builder:156.0.8078.79-amd64-935e477ccc67
socket=/run/ctrs.sock
work=/build-work
budget_mib=8192
minimum_free_kib=16777216

[ -x "$ctrs" ] && [ -x "$docker_cli" ] || {
    printf 'resume outer: missing pinned ctrs or Docker CLI binary\n' >&2; exit 1;
}
[ -r "$runner/v8-monolith-container.sh" ] || {
    printf 'resume outer: missing container runner\n' >&2; exit 1;
}
[ -r /source/metadata/capture-series ] && [ -d /source/src ] || {
    printf 'resume outer: pinned read-only source mount is missing\n' >&2; exit 1;
}

mkdir -p /var/lib/ctrs/data /var/lib/ctrs/state "$work/artifact"
export HOME=/root
CTRS_DATA_DIR=/var/lib/ctrs/data CTRS_STATE_DIR=/var/lib/ctrs/state \
    CTRS_SOCKET=$socket "$ctrs" daemon >/run/ctrs-daemon.log 2>&1 &
daemon_pid=$!
builder_pid=
cleanup() {
    if [ -n "$builder_pid" ]; then
        kill -TERM "$builder_pid" 2>/dev/null || true
        wait "$builder_pid" 2>/dev/null || true
    fi
    kill -TERM "$daemon_pid" 2>/dev/null || true
}
interrupted() {
    signal=$1
    printf 'resume outer: interrupted; stopping this private builder and preserving resumable work\n' >&2
    trap - INT TERM
    cleanup
    trap - EXIT
    kill -"$signal" "$$"
}
trap cleanup EXIT
trap 'interrupted INT' INT
trap 'interrupted TERM' TERM

attempt=0
while [ ! -S "$socket" ]; do
    attempt=$((attempt + 1))
    [ "$attempt" -le 100 ] || {
        cat /run/ctrs-daemon.log >&2
        printf 'resume outer: private engine socket did not start\n' >&2
        exit 1
    }
    sleep 1
done
chmod 0666 "$socket"

attempt=0
while ! CTRS_SOCKET=$socket "$ctrs" client info >/run/ctrs-info.log 2>&1; do
    attempt=$((attempt + 1))
    [ "$attempt" -le 100 ] || {
        cat /run/ctrs-daemon.log /run/ctrs-info.log >&2
        printf 'resume outer: private engine API did not become ready\n' >&2
        exit 1
    }
    sleep 1
done

printf 'resume outer: loading image from stdin into the private engine\n' >&2
CTRS_SOCKET=$socket "$ctrs" client load
actual_image_id=$(CTRS_SOCKET=$socket DOCKER_HOST=unix://$socket \
    "$docker_cli" image inspect "$image" --format '{{.Id}}')
[ "$actual_image_id" = "$expected_image_id" ] || {
    printf 'resume outer: builder image ID mismatch: %s\n' "$actual_image_id" >&2
    exit 1
}

log=$work/resume-build.log
printf '\nresume outer: starting pinned //v8:v8_monolith; work volume is resumable\n' >> "$log"
CTRS_SOCKET=$socket "$ctrs" client run --rm --init --network=none \
    --memory=10g --memory-swap=10g --cpus=1 --pids-limit=512 \
    --tmpfs /tmp:rw,exec,size=2000m,mode=1777 \
    --mount type=bind,src=/source,dst=/source,readonly \
    --mount "type=bind,src=$runner,dst=/runner,readonly" \
    --mount "type=bind,src=$work,dst=/tmp/work" \
    --mount "type=bind,src=$work/artifact,dst=/artifact" \
    "$expected_image_id" sh /runner/v8-monolith-container.sh \
    "$expected_series" "$expected_profile_sha" build "$expected_image_id" \
    "$expected_inputs_lock_sha" "$expected_tar_sha512" >> "$log" 2>&1 &
builder_pid=$!

shown_lines=0
build_status=0
while kill -0 "$builder_pid" 2>/dev/null; do
    lines=$(wc -l < "$log")
    lines=${lines##* }
    if [ "$lines" -gt "$shown_lines" ]; then
        start=$((shown_lines + 1))
        sed -n "${start},${lines}p" "$log"
        shown_lines=$lines
    fi
    used_mib=$(du -sm "$work" | awk 'NR == 1 { print $1 }')
    free_kib=$(df -Pk "$work" | awk 'NR == 2 { print $4 }')
    printf 'resume outer: work=%s MiB host-free=%s KiB\n' "$used_mib" "$free_kib" >&2
    if [ "$used_mib" -ge "$budget_mib" ] || [ "$free_kib" -lt "$minimum_free_kib" ]; then
        printf 'resume outer: stopping at storage budget; persistent Ninja output remains\n' >&2
        kill -TERM "$builder_pid" 2>/dev/null || true
        wait "$builder_pid" 2>/dev/null || true
        builder_pid=
        exit 1
    fi
    sleep 30
done
if wait "$builder_pid"; then
    build_status=0
else
    build_status=$?
fi
builder_pid=
lines=$(wc -l < "$log")
lines=${lines##* }
if [ "$lines" -gt "$shown_lines" ]; then
    start=$((shown_lines + 1))
    sed -n "${start},${lines}p" "$log"
fi
[ "$build_status" -eq 0 ] || exit "$build_status"
[ -s "$work/artifact/v8_monolith.a" ] && [ -s "$work/artifact/v8_monolith.json" ] || {
    printf 'resume outer: build exited without archive and report\n' >&2; exit 1;
}
