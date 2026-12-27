#!/bin/sh
set -eu
tr "\n" "\000" <./jobs >compile
xargs -0 -n 1 -P "$CPU_SLOT_COUNT" sh -ec <compile
sh -e link-socket
sh -e link-driver
