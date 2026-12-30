#!/bin/sh
set -eu

: "${CPU_SLOT_COUNT:?run inside agent-admit and cpu-slot}"
: "${TMPDIR:?use checkout scratch}"
: "${LADYBIRD_ROOT:?point to the pinned Ladybird checkout}"
here=$(cd -P "$(dirname "$0")" && pwd -P)
cd "$here/../../.."
host=$(hostname)
scratch=$(pwd -P)
test "$host" = threadripper && test "$TMPDIR" = "$scratch/.work/tmp" || {
    echo "Requires Threadripper and TMPDIR=$scratch/.work/tmp" >&2
    exit 2
}
export RUSTC_WRAPPER=kache CARGO_BUILD_JOBS="$CPU_SLOT_COUNT" CARGO_NET_OFFLINE=true
export GIT_NO_LAZY_FETCH=1 GIT_ALLOW_PROTOCOL=''
pin=$(cat "$here/../wpt/ladybird.rev")
head=$(git --no-optional-locks -C "$LADYBIRD_ROOT" rev-parse HEAD)
test "$head" = "$pin" || { echo "Expected Ladybird $pin, got $head" >&2; exit 1; }

work=$(mktemp -d "$TMPDIR/wasm.XXXXXXXX")
interrupt() {
    trap - EXIT "$1"
    rm -rf "$work" || :
    kill -s "$1" "$$"
}
trap 'rm -rf "$work"' EXIT
trap 'interrupt INT' INT
trap 'interrupt TERM' TERM
trap 'interrupt HUP' HUP
trap 'interrupt QUIT' QUIT
git --no-optional-locks -C "$LADYBIRD_ROOT" ls-tree -r --name-only "$pin" \
    LICENSE Cargo.toml Libraries/LibWasm Tests/LibWasm > "$work/tree.txt"
rg '\.wasm$' "$work/tree.txt" > "$work/fixtures.txt"
rg '^(LICENSE$|Cargo\.toml$|Libraries/LibWasm/Module/)' "$work/tree.txt" > "$work/module.txt"
cat "$work/module.txt" "$work/fixtures.txt" > "$work/inputs.txt"
while IFS= read -r path; do
    mkdir -p "$work/$(dirname "$path")"
    git --no-optional-locks -C "$LADYBIRD_ROOT" cat-file blob "$pin:$path" > "$work/$path"
done < "$work/inputs.txt"
mv "$work/Cargo.toml" "$work/upstream.toml"
jaq --from toml --to toml '
    {workspace: {members: ["Libraries/LibWasm/Module"], resolver: "3", lints: .workspace.lints},
     package: {name: "wasm_probe", version: "0.0.0", edition: "2024", publish: false},
     test: [{name: "boundary", path: "boundary.rs"}],
     dependencies: {libwasm_module: {path: "Libraries/LibWasm/Module"}},
     lints: {workspace: true}}
' "$work/upstream.toml" > "$work/Cargo.toml"
cp "$here/boundary.rs" "$work/boundary.rs"
export CARGO_TARGET_DIR="$work/target"
echo "Ladybird $pin"
rustc --version
cargo tree --offline --manifest-path "$work/Cargo.toml" --workspace --edges all
cargo test --frozen --manifest-path "$work/Cargo.toml" --workspace -- --test-threads=1 --nocapture
