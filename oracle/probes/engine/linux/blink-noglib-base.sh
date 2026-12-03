#!/bin/sh
# Build only Chromium's no-GLib base target in a resumable private output.
set -eu
image=sha256:6ac9e067d7038d17acc4b5f876e0793ad39a334bb9c1d5666ed2f6b7c17c2c02
usage() {
    cat <<'EOF'
Usage: blink-noglib-base.sh OUTPUT_DIRECTORY

Build Chromium 156's //base:base with the pinned production arguments except
use_glib=false. The source volume is read-only; OUTPUT_DIRECTORY retains the
GN graph, PGO copy and Ninja state for an exact-path resume. Output must be
under this worktree's .work/tmp. The container is offline, limited to 10 GiB
memory and two CPUs, with Ninja -j2. Stop and resume using the same directory.
The build stops its own container if host free space drops below 20 GiB.

Example: oracle/probes/engine/linux/blink-noglib-base.sh "$PWD/.work/tmp/blink-noglib"
Ctrl-C stops the private container, preserves output for resume, and exits by
SIGINT (130 in a shell). A second Ctrl-C forces exit during cleanup.
EOF
}
if [ "$#" -eq 1 ] && [ "$1" = --help ]; then usage; exit 0; fi
[ "$#" -eq 1 ] || { usage >&2; exit 2; }
script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)
root=$(CDPATH='' cd "$script_dir/../../../.." && pwd -P)
mkdir -p "$root/.work/tmp"
case $1 in /*) output=$1 ;; *) output=$PWD/$1 ;; esac
mkdir -p "${output%/*}"
parent=$(CDPATH='' cd "${output%/*}" && pwd -P)
output=$parent/${output##*/}
case $output in "$root/.work/tmp/"*) ;; *) printf 'output must be under .work/tmp\n' >&2; exit 2 ;; esac
if [ -e "$output" ] && [ ! -f "$output/.manganese-noglib-base" ]; then
    printf 'refusing output without the no-GLib build marker\n' >&2; exit 1
fi
mkdir -p "$output/out"
: > "$output/.manganese-noglib-base"
mkdir "$output/.lock" || { printf 'output is already in use\n' >&2; exit 1; }
name=manganese-noglib-base-$$
watcher=
runner=
trap 'if [ -n "$watcher" ]; then kill "$watcher" 2>/dev/null || true; wait "$watcher" 2>/dev/null || true; fi; rmdir "$output/.lock" 2>/dev/null || true' 0
trap 'trap - INT TERM; timeout 30 docker stop "$name" >/dev/null 2>&1 || true; if [ -n "$runner" ]; then wait "$runner" 2>/dev/null || true; fi; if [ -n "$watcher" ]; then kill "$watcher" 2>/dev/null || true; wait "$watcher" 2>/dev/null || true; fi; rmdir "$output/.lock" 2>/dev/null || true; trap - 0; kill -INT "$$"' INT
trap 'trap - INT TERM; timeout 30 docker stop "$name" >/dev/null 2>&1 || true; if [ -n "$runner" ]; then wait "$runner" 2>/dev/null || true; fi; if [ -n "$watcher" ]; then kill "$watcher" 2>/dev/null || true; wait "$watcher" 2>/dev/null || true; fi; rmdir "$output/.lock" 2>/dev/null || true; trap - 0; kill -TERM "$$"' TERM
disk=$(df -Pk "$output")
free_kib=$(printf '%s\n' "$disk" | awk 'NR == 2 { print $4 }')
case $free_kib in ''|*[!0-9]*) printf 'cannot read free space\n' >&2; exit 1 ;; esac
[ "$free_kib" -ge 20971520 ] || { printf 'less than 20 GiB free on output filesystem\n' >&2; exit 1; }
actual=$(docker image inspect "$image" --format '{{.Id}}')
[ "$actual" = "$image" ] || { printf 'unexpected builder image ID\n' >&2; exit 1; }
docker volume inspect manganese-oracle-work-amd64 >/dev/null
printf '%s  %s\n' f221f0e694a3d677f3e3fa68ec2e47c0697d86b6f024467f58dcec9dcd2fec0c "$root/oracle/build/config/inputs.lock" | sha256sum -c -
docker run --rm --name "$name" --network=none --memory=10g --memory-swap=10g --cpus=2 --pids-limit=512 \
    --tmpfs /tmp:rw,exec,size=8g,mode=1777 \
    --mount type=volume,src=manganese-oracle-work-amd64,dst=/source,readonly \
    --mount "type=bind,src=$script_dir,dst=/runner,readonly" \
    --mount "type=bind,src=$output,dst=/result" \
    --mount "type=bind,src=$output/out,dst=/tmp/work/out" \
    "$image" sh /runner/blink-noglib-base-container.sh &
runner=$!
(
    while kill -0 "$runner" 2>/dev/null; do
        if disk=$(df -Pk "$output"); then
            free_kib=$(printf '%s\n' "$disk" | awk 'NR == 2 { print $4 }')
        else
            free_kib=
        fi
        case $free_kib in ''|*[!0-9]*) free_kib=0 ;; esac
        if [ "$free_kib" -lt 20971520 ]; then
            printf 'free space below 20 GiB or unavailable; stopping private build\n' >&2
            timeout 30 docker stop "$name" >/dev/null 2>&1 || true
            exit 1
        fi
        sleep 15
    done
) &
watcher=$!
set +e
wait "$runner"
result=$?
set -e
runner=
exit "$result"
