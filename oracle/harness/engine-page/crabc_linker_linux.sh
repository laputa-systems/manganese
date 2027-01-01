#!/bin/sh
set -eu
: "${XSH_SOURCE:?point to the XSH checkout containing the pinned linker}"
revision=9fd9ac281543b19bac8185f9e06364c143705d50
linker=$1
git -C "$XSH_SOURCE" show "$revision:dev/crabc-linker.sh" >"$linker"
printf '%s  %s\n' 2fef435174ef9c566f17b98f8baa6ff2f4f6bd35cf43d58b49e4062332bb5666 "$linker" | sha256sum -c -
chmod +x "$linker"
