#!/bin/sh
# The probe uses lld, the browser uses mold. Both emit the same object and section names.
require_gc_link() {
    if rg -qF "$2/objects/Libraries/LibGC/CMakeFiles/LibGC.dir/HeapBlock.cpp.o:(.text.startup)" "$1" &&
        rg -q 'liblibgc_rust[.]a\(libgc_rust-.*:\(\.text\..*10block_pool.*9BlockPool7reclaim' "$1" &&
        rg -q ' GC::g_block_descriptors$' "$1" &&
        rg -q ' gc_card_table$' "$1"; then
        return 0
    else
        status=$?
        if [ "$status" -eq 1 ]; then
            echo 'missing page table setup or block reclamation in static link' >&2
        fi
        return "$status"
    fi
}
