#!/bin/sh
set -eu
: "${patches:?}" "${variant:?}"
wpt_stage=$(mktemp -d "$TMPDIR/sentry.XXXXXXXX")
run_job unshare -Urn sh "$patches/arm64_linux.sh" "$wpt_stage" "$variant" "${root:-}"

run_on_sentry() {
    sum=$(sha256sum "$1")
    # The remote shell and guest expand their own variables.
    # shellcheck disable=SC2016
    run_job timeout 60 ssh -T -o BatchMode=yes -o ConnectTimeout=10 sentry '
set -eu
export PATH="$HOME/.local/bin:/usr/bin:/bin:/usr/sbin:/sbin"
test "$(hostname -s)" = sentry
test "$(uname -sm)" = "Darwin arm64"
export DOCKER_HOST="unix://$HOME/.local/share/ctrs/run/docker.sock"
exec agent-admit -- docker run --rm -i --pull=never --platform linux/arm64 \
    --network none --read-only --cap-drop ALL --user 65534:65534 \
    --tmpfs /probe:exec,size=32m,mode=1777 sha256:deacde40308b959536d03736c06b3d40e090189155a25fe244ec5c606cf9dc2e \
    sh -ec '\''test "$(uname -sm)" = "Linux aarch64"
        cat >/probe/check
        echo "$1  /probe/check" | sha256sum -c - >&2
        chmod 500 /probe/check
        timeout 15 /probe/check || { echo "Guest probe exited with $?" >&2; exit 1; }
        echo "$1"'\'' sh '"${sum%% *}" <"$1" >"$wpt_stage/guest.digest" || fail 'Sentry probe transport failed'
    # A remote runner can report success even when the guest process failed.
    printf '%s\n' "${sum%% *}" >"$wpt_stage/expected.digest"
    cmp -s "$wpt_stage/expected.digest" "$wpt_stage/guest.digest" || fail 'missing or incorrect Sentry guest receipt'
    printf 'Sentry Linux arm64 passed: %s\n' "$sum"
}

run_on_sentry "$wpt_stage/probe"
if [ "$variant" = arm64-ports ]; then
    run_on_sentry "$wpt_stage/ports"
fi
