#!/bin/sh
set -eu
ip link set lo up
exec "$1" --nocapture --test-threads=1 crawler_
