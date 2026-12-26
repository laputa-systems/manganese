#!/bin/sh
set -eu

: "${CPU_SLOT_COUNT:?use agent-admit and cpu-slot on Threadripper}"
here=$(dirname "$0")
cd "$here/.."
pin=c5495c539ca8a79c3c5107f5f14010bcff9a35d5
checkout=.work/tmp/html5lib-tests
if [ ! -d "$checkout/.git" ]; then git init -q "$checkout"; fi
if ! git -C "$checkout" cat-file -e "$pin^{commit}" 2>/dev/null; then
    timeout -k 5 180 git -C "$checkout" fetch --no-tags --depth=1 https://github.com/html5lib/html5lib-tests.git "$pin"
fi
git -C "$checkout" checkout --quiet --detach "$pin"
changes=$(git -C "$checkout" status --porcelain --untracked-files=all -- tokenizer)
test -z "$changes"
cargo metadata --locked --format-version 1 >.work/tmp/crates.json
manifest=$(jaq -er '[.packages[] | select(.name=="web-html")] | select(length==1) | .[0].manifest_path' .work/tmp/crates.json)
source=$(dirname "$manifest")
revision=$(jaq -er '.dependencies."web-html".rev' Cargo.toml)
mkdir -p .work/tmp/vanadium
for part in token entities; do
    git -C "$source" show "$revision:crates/web-html/src/$part.rs" >".work/tmp/vanadium/$part.rs"
done
