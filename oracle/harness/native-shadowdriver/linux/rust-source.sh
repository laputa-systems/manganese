#!/bin/sh
set -eu

repo=$1
revision=$2
dest=$3
lock=$4
shift 4
mkdir "$dest"
git -C "$repo" archive --output="$dest/source.tar" "$revision" \
    .cargo/config.toml Cargo.toml Cargo.lock rust-toolchain.toml src crates ts/browser/generated "$@"
cd "$dest"
tar -xf source.tar
rm source.tar
jaq -e --from toml --to toml '.workspace.members -= ["py"]' Cargo.toml >Cargo.rust
mv Cargo.rust Cargo.toml
cargo tree --target x86_64-unknown-linux-musl > /dev/null
printf '%s  Cargo.lock\n' "$lock" | sha256sum -c -
