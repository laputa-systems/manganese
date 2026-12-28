#!/run/sh
set -eu
exec "$LADYBIRD_SOURCE_DIR/Build/release/bin/host" --load-extension=/run/mv3 "$@"
