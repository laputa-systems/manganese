#!/bin/sh
set -eu
ip link set lo up
exec "$1" --nocapture --test-threads=1 --exact crawler_captures_independent_pages_and_releases_them
