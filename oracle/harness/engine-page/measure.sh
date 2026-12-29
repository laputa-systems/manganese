#!/bin/sh
# mold reports decimal input sizes and a section suffix after each object.
set -eu
LC_ALL=C awk '
    NR == 1 { header = (NF == 6 && $1 == "VMA" && $2 == "Size" && $3 == "Align" && $4 == "Out" && $5 == "In" && $6 == "Symbol") }
    /:\(\.text/ {
        if (NF != 4 || $1 !~ /^0x[0-9a-f]+$/ || $2 !~ /^[0-9]+$/ || $3 !~ /^[0-9]+$/ || $4 !~ /^.+:\(\.text(\..+)?\)$/) {
            print "invalid mold text input at line " NR > "/dev/stderr"
            bad=1
            exit 1
        }
        if ($2 == 0) next
        file=$4
        sub(/:\(.*/, "", file)
        kind=file
        sub(/.*\//, "", kind)
        if (file ~ /[.]cpp[.]o$/) {
            if (file ~ /\/(Libraries|Services)\//) {
                kind=file
                sub(/.*\/(Libraries|Services)\//, "", kind)
                sub(/\/.*/, "", kind)
            } else if (file ~ /\/AK\//) kind="AK"
            else kind="other"
            kind="cpp/" kind
        } else if (file ~ /[.]rlib\(/) {
            sub(/(-[0-9a-f]+)?[.]rlib.*/, ".rlib", kind)
        } else if (file ~ /[.]a\(/) {
            sub(/\(.*/, "", kind)
        } else {
            kind="direct objects"
        }
        if (file ~ /\(libjs_rust-[0-9a-f]+[.]/) js=1
        if (file ~ /\(libgc_rust-[0-9a-f]+[.]/) gc=1
        if (file ~ /\/(standalone-random[.]o$|lifetime[.]o$|liblibgc_api_test[.]a\()|\/Tests\/LibGC\//) bad=1
        if (file ~ /\/(RequestServer|LibRequests)\// && file !~ /\/LibRequests\/CMakeFiles\/LibRequests[.]dir\/Request[.]cpp[.]o$/) bad=1
        if (file ~ /\/(LibCamera\/|WebRTCClient\/|MediaCapture\/CameraVideoSource[.]cpp[.]o$)/) bad=1
        if (file ~ /\/Compositor\/(CompositorWebContentClientEndpoint|RenderClock(Client|Server)Endpoint)[.]cpp[.]o$/) bad=1
        if (file ~ /\/(Page\/InputTraceCodecs|MediaCapture\/MediaStream)[.]cpp[.]o$/) bad=1
        if (file ~ /\/(libidn2|libpsl|libunistring)[.]a\(/) bad=1
        if (file ~ /\/(lib(turbo)?jpeg[.]a\(|libwebp[.]a\(|JPEGWriter[.]cpp[.]o$)/) bad=1
        if (file ~ /libwasm_jit|libjs_jit|libjs_engine[.-]|libjs_heap[.-]|libweb_font[.-]|libfont_match[.-]|libfontconfig[.]a|libvulkan[.]a/) bad=1
        if (file ~ /\(libwasm_engine-[0-9a-f]+[.]/) wasm=1
        if (!seen[kind,file]++) count[kind]++
        bytes[kind]+=$2
    }
    END {
        if (!header || !js || !gc || !wasm || bad || !count["libimg_jpeg.rlib"] || !count["libwebpkit.rlib"] || !count["liblibweb_bindings_rust.a"] || !count["libweb-probe.a"] || !count["cpp/LibGC"]) {
            print "unexpected static interpreter, facade or map format" > "/dev/stderr"
            exit 1
        }
        print "input\tobjects\ttext_bytes"
        for (kind in count) print kind "\t" count[kind] "\t" bytes[kind]
    }
' "$1"
