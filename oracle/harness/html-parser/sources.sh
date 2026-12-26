#!/bin/sh
set -eu

cd "$(dirname "$0")"
: "${CPU_SLOT_COUNT:?use agent-admit and cpu-slot on Threadripper}"
: "${TMPDIR:?set TMPDIR to the checkout scratch directory}"
export CARGO_BUILD_JOBS="$CPU_SLOT_COUNT" PYTHONDONTWRITEBYTECODE=1 RUSTC_WRAPPER=kache
pin=1f8ec02e2e85d75e49e53f60400306f667f28ce9
mkdir -p .work/tmp
cd .work/tmp
if [ ! -d ladybird/.git ]; then
    git init -q ladybird
    git -C ladybird remote add origin https://github.com/LadybirdBrowser/ladybird.git
    git -C ladybird config remote.origin.promisor true
    git -C ladybird config remote.origin.partialclonefilter blob:none
fi
if ! git --no-lazy-fetch -C ladybird cat-file -e "$pin^{commit}" 2>/dev/null; then
    timeout -k 5 300 git -C ladybird fetch --no-tags --filter=blob:none --depth=1 origin "$pin"
fi
timeout -k 5 300 git -C ladybird sparse-checkout set --cone AK Meta/Generators Meta/Utils Meta/RustBuildSupport \
    Libraries/LibJS/Rust/src/runtime Libraries/LibWeb Libraries/LibAllocator
timeout -k 5 300 git -C ladybird sparse-checkout add --skip-checks Tests/LibWeb/tokenizer-test.html
timeout -k 5 600 git -C ladybird checkout --quiet --detach "$pin"
test "$(git -C ladybird rev-parse HEAD)" = "$pin"
test -z "$(git -C ladybird status --porcelain)"
mkdir -p parser
for folder in AK Meta Libraries Tests; do
    if [ ! -L "parser/$folder" ]; then ln -s "../ladybird/$folder" "parser/$folder"; fi
    test "$(readlink "parser/$folder")" = "../ladybird/$folder"
done
jaq --from toml --to toml '
    .workspace.members=["AK/Rust","Meta/RustBuildSupport","Libraries/LibAllocator",
        "Libraries/LibAllocator/Derive","Libraries/LibWeb/HTML/Parser/Rust"]
    | del(.workspace."default-members",.profile.dev,.profile.release.package)
' ladybird/Cargo.toml >parser/Cargo.toml
cp ladybird/Cargo.lock parser/Cargo.lock
cargo test --manifest-path parser/Cargo.toml -p libweb_html_tokenizer
