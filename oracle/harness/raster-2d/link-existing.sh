#!/bin/sh
# Link against the already built, read-only pinned production Chromium objects.
set -eu
[ "$#" -eq 1 ] || { printf 'usage: %s OUTPUT-DIRECTORY\n' "$0" >&2; exit 2; }
output=$1
case "$output" in /*) ;; *) printf 'output directory must be absolute\n' >&2; exit 2 ;; esac
[ -d "$output" ] || { printf 'output directory does not exist\n' >&2; exit 2; }
for file in clip.ccpaint clip.rgba transparent.ccpaint transparent.rgba; do
  [ ! -e "$output/$file" ] || {
    printf 'output directory already contains raster oracle files\n' >&2; exit 2;
  }
done
here=$(CDPATH='' cd "$(dirname "$0")" && pwd)
exec docker run --rm --network=none --memory=4g --memory-swap=4g --cpus=1 \
    --tmpfs /tmp:rw,exec,size=4g \
    --mount type=volume,src=manganese-oracle-work-amd64,dst=/work,readonly \
    --mount "type=bind,src=$here,dst=/input,readonly" \
    --mount "type=bind,src=$output,dst=/output" \
    sha256:6ac9e067d7038d17acc4b5f876e0793ad39a334bb9c1d5666ed2f6b7c17c2c02 \
    python3 -B /input/link-existing.py
