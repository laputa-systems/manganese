#!/bin/sh
# Link through the normal release path with a private manifest, lockfile and target directory.
set -eu
. oracle/harness/engine-js/static.sh
. oracle/harness/engine-page/gc-link.sh
wpt_stage=$1
out=$2
runtime=$3

check_browser_symbols() {
    llvm-nm --defined-only -j "$1" >"$wpt_stage/crypto-symbols" || return 1
    awk '
        /^main$/ { symbols=1 }
        /^(OPENSSL_|OpenSSL_|OSSL_|EVP_|CRYPTO_|SSL_|X509_|RAND_bytes$)/ {
            print "unexpected OpenSSL symbol:", $0
            bad=1
            exit
        }
        END {
            if (!bad && !symbols) print "missing browser symbols"
            exit (bad || !symbols)
        }' "$wpt_stage/crypto-symbols" >&2
}

harness=$PWD/oracle/harness/engine-page
mkdir -p "$TMPDIR/target" "$out/host"
inspector=crates/manganese/src/devtools/inspector.rs
endpoint=crates/devtools-endpoint/src/endpoint.rs
registry=crates/devtools-endpoint/src/registry.rs
handler=crates/devtools-endpoint/src/handler.rs
cdp=crates/devtools-endpoint/src/cdp.rs
inventory=crates/devtools-endpoint/method-inventory.tsv
mkdir -p "$wpt_stage/crates/manganese/src/devtools" "$wpt_stage/scripts" "$wpt_stage/${endpoint%/*}"
for file in "$endpoint" "$registry" "$handler" "$cdp" "$inventory" "$inspector" crates/manganese/src/cli.rs crates/manganese/src/main.rs crates/manganese/src/browser.rs crates/manganese/src/devtools.rs scripts/native; do cp "$file" "$wpt_stage/$file"; done
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/embedded.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/scheduling.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/keyboard.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/target-budget.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/emulation.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/await.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/fragment.patch"
set --
gif=vendor/img/codecs/gif/src/lib.rs
patch -s --batch --forward -F0 -o "$wpt_stage/gif.rs" "$gif" <"$harness/gif-bounds.patch"
set -- "$@" --ro-bind "$wpt_stage/gif.rs" "$PWD/$gif"
mkdir -p "$wpt_stage/crates/devtools-endpoint/tests" "$wpt_stage/crates/manganese/src/devtools/inspector"
for path in crates/devtools-endpoint/src/fetch_interception.rs crates/devtools-endpoint/tests/endpoint.rs \
    crates/manganese/src/devtools/inspector/dom.rs; do
    cp "$path" "$wpt_stage/$path"
    set -- "$@" --ro-bind "$wpt_stage/$path" "$PWD/$path"
done
mkdir -p "$wpt_stage/crates/manganese/src/network/transport"
for file in network.rs network/navigation.rs network/wire.rs network/h2.rs network/transport.rs network/transport/tests.rs network/connection.rs network/session.rs network/cache.rs resources.rs packet.rs storage.rs; do
    path="crates/manganese/src/$file"
    cp "$path" "$wpt_stage/$path"
    set -- "$@" --ro-bind "$wpt_stage/$path" "$PWD/$path"
done
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/image-network.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/wasm-response.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/live-assets.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/page-navigation.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/blocked-image.patch"
child=crates/manganese/src/child.rs
cp "$child" "$wpt_stage/$child"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/socket-host.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/dedicated-host.patch"
connection=crates/devtools-endpoint/src/connection.rs
cp "$connection" "$wpt_stage/$connection"
set -- "$@" --ro-bind "$wpt_stage/$connection" "$PWD/$connection"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/worker-target.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/location.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/remote-frame.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/frame-layer.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/frame-tree.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/handles.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/mv3.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/desktop.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/world.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/unpacked.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/tab-targets.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/extension-documents.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/popup.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/settings.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/selection.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/action.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/background.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/frame-input.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/worker-settings.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/sender.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/scripting.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/shortcuts.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/address.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/standalone.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/notify.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/badge.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/desk-history.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/lookup.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/manager.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/locks.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/download.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/post.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/upload.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/session.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/secure.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/observe.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/headers.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/suite.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/offscreen.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/archives.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/clientport.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/workerassets.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/scriptwait.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/appliance.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/installed-worker.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/eviction.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/transcript.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/audio-output.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/http-download.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/navigation-overlap.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/frame-detach.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/extension-commands.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/accessibility.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/history-traversal.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/session-restore.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/css-css-display.patch"
patch -s --batch --forward -F0 -d "$wpt_stage" -p1 <"$harness/extension-permissions.patch"
patch -s --batch --forward -F0 -o "$wpt_stage/child.rs" "$wpt_stage/$child" <"$harness/pool.patch"
protocol=$(realpath "${PROBE:?set PROBE to the Vanadium facade directory}/../../crates/web-protocol")
jaq -e --from toml --to toml --arg protocol "$protocol" -f "$harness/protocol.jaq" \
    Cargo.toml >"$wpt_stage/workspace.toml"
manifest=crates/manganese/Cargo.toml
jaq --from toml . Cargo.toml "$manifest" >"$wpt_stage/inputs.json"
jaq -s -e --arg root "$PWD" -f "$harness/manifest.jaq" "$wpt_stage/inputs.json" >"$wpt_stage/engine.json"
cat "$wpt_stage/engine.json" >>"$wpt_stage/inputs.json"
jaq -se --to toml '
    select(length == 3 and .[2].features."local-page" == ["pixels", "requests"]) |
    (.[1] | del(.dependencies."js-engine", .dependencies."font-match", .dependencies."web-font") |
        .dependencies."img-jpeg" = {path: "../../vendor/img/codecs/jpeg"} |
        .dependencies.webpkit = {path: "../../vendor/img/codecs/webpkit"} |
        .dependencies."img-gif" = {path: "../../vendor/img/codecs/gif"} |
        .dependencies."bmp-ico" = {path: "../bmp-ico"} |
        .dependencies."mn-jxl" = {path: "../jxl"} |
        .dependencies.svg = {path: "../svg"} |
        .dependencies.color = {path: "../color"} |
        .dependencies."png-codec" = {package: "png", version: "=0.18.1", "default-features": false} |
        .dependencies."font-sanitize" = {path: "../font-sanitize"} |
        .dependencies.graviola = (."dev-dependencies"."rustls-graviola" | del(.features)) |
        .dependencies.websocket = {path: "../websocket"} |
        .dependencies."socks-egress" = {path: "../socks-egress"} |
        .package.build = "../../oracle/harness/engine-page/address_font.rs" |
        ."build-dependencies" = {"glyph-masks": {workspace: true}, "glyph-outlines": {workspace: true}} |
        .dependencies."input-xkb" = {path: "../input-xkb"} |
        .dependencies."ozone-wayland" = {path: "../ozone-wayland"} |
        .dependencies."percent-encoding" = "=2.3.2" |
        .dependencies.rand_chacha = "=0.3.1") +
        {features: (.[2].features + {embedded:["local-page"]})}' \
    "$wpt_stage/inputs.json" >"$wpt_stage/Cargo.toml"
jaq -e --from toml --to toml '
    .package |= map(select(.name != "web-font") |
        if .name=="manganese" then
            .dependencies -= ["js-engine", "font-match", "web-font"] |
            .dependencies += ["web-glyph-masks","web-glyph-outlines","graviola","img-jpeg","webpkit","img-gif","bmp-ico","mn-jxl","svg","color","png 0.18.1","font-sanitize","input-xkb","ozone-wayland","rand_chacha 0.3.1","websocket","socks-egress","percent-encoding"]
        elif .name=="web-protocol" then del(.source)
        else . end)
' Cargo.lock >"$wpt_stage/Cargo.lock"
export ENGINE_POOL="$harness/pool.rs" PAGE_MAP="$wpt_stage/browser.map"
unset MANGANESE_MUSL_PAGE
arch=x86_64
if [ "$runtime" = arm64-page ]; then
    arch=aarch64
    set -- --unshare-net "$@"
fi
set -- bwrap --die-with-parent --unshare-user --dev-bind / / "$@" \
    --ro-bind "$wpt_stage/crates/manganese/src/main.rs" "$PWD/crates/manganese/src/main.rs" \
    --ro-bind "$wpt_stage/crates/manganese/src/cli.rs" "$PWD/crates/manganese/src/cli.rs" \
    --ro-bind "$wpt_stage/crates/manganese/src/browser.rs" "$PWD/crates/manganese/src/browser.rs" \
    --ro-bind "$wpt_stage/crates/manganese/src/devtools.rs" "$PWD/crates/manganese/src/devtools.rs" \
    --ro-bind "$wpt_stage/$endpoint" "$PWD/$endpoint" --ro-bind "$wpt_stage/$registry" "$PWD/$registry" \
    --ro-bind "$wpt_stage/$handler" "$PWD/$handler" --ro-bind "$wpt_stage/$cdp" "$PWD/$cdp" \
    --ro-bind "$wpt_stage/$inventory" "$PWD/$inventory" \
    --ro-bind "$wpt_stage/$inspector" "$PWD/$inspector" \
    --ro-bind "$wpt_stage/url.rs" "$PWD/crates/url/src/lib.rs" \
    --ro-bind "$wpt_stage/workspace.toml" "$PWD/Cargo.toml" \
    --ro-bind "$wpt_stage/Cargo.lock" "$PWD/Cargo.lock" \
    --ro-bind "$wpt_stage/Cargo.toml" "$PWD/$manifest" --ro-bind "$wpt_stage/scripts/native" "$PWD/scripts/native" \
    --ro-bind "$wpt_stage/child.rs" "$PWD/$child" --bind "$out/host" "$TMPDIR/target" \
    --chdir "$PWD" --
if [ "$runtime" != arm64-page ]; then
    "$@" env MANGANESE_MUSL_PAGE="$wpt_stage/page.rsp" sh scripts/native native-release >&2
    binary="$out/host/x86_64-unknown-linux-musl/release/manganese"
    require_static_pie "$binary" "$wpt_stage"
    check_browser_symbols "$binary"
    require_gc_link "$PAGE_MAP" "$wpt_stage"
    sh "$harness/measure.sh" "$PAGE_MAP" >"$wpt_stage/link.tsv"
    cp "$binary" "$wpt_stage/manganese"
    mv "$PAGE_MAP" "$out/browser.map"
    mv "$wpt_stage/link.tsv" "$out/link.tsv"
    mv "$wpt_stage/manganese" "$out/manganese"
    wc -c "$out/manganese"
    sha256sum "$out/manganese"
fi
if [ "$runtime" = crabc-browser ] || [ "$runtime" = arm64-page ]; then
    "$@" sh "$harness/crabc_linux.sh" "$wpt_stage" "$runtime" browser >&2
    candidate=$wpt_stage/crabc-browser
    require_static_pie "$candidate/manganese" "$candidate" "$arch"
    check_browser_symbols "$candidate/manganese"
    mv "$candidate/browser.trace" "$out/browser-crabc.trace"
    mv "$candidate/manganese" "$out/manganese-crabc"
    wc -c "$out/manganese-crabc"
    sha256sum "$out/manganese-crabc"
fi
