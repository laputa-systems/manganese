# Sourced with project set to the Manganese root. Builds Ladybird's crates with
# our toolchain instead of the one its checkout selects.
RUSTUP_TOOLCHAIN=$(jaq -er --from toml '.toolchain.channel' "${project:?set project to the Manganese root}/rust-toolchain.toml")
export RUSTUP_TOOLCHAIN="$RUSTUP_TOOLCHAIN-x86_64-unknown-linux-musl"
# Ladybird's CargoReplay and our direct rustc checks read Cargo's deps/ layout,
# the rlibs Cargo copied out of it and the metadata inside them. Remove these
# when the pinned Ladybird supports the build/<crate>/<hash>/out layout.
export __CARGO_TEMPORARY_BUILD_DIR_NEW_LAYOUT_OPT_OUT=1 __CARGO_TEMPORARY_STOP_RLIB_UPLIFT_OPT_OUT=1
export CARGO_UNSTABLE_EMBED_METADATA=true
