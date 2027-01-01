#!/bin/sh
set -eu
: "${wpt_stage:?}" "${AURORA_KERNEL_DIST:?set AURORA_KERNEL_DIST to the pinned Aurora 7.4.0-aurora26 payload}"
kernel='kernel-dist-7.4.0-aurora26'
payload=f9c5745e135c3329fb27402781ff3f0cdd1dc22cb297f54b0e90d0b945481a38
printf '%s  %s\n' "$payload" "$AURORA_KERNEL_DIST" | sha256sum -c -
run_job tar -xJf "$AURORA_KERNEL_DIST" --strip-components=1 -C "$wpt_stage" "$kernel/Image" "$kernel/config"
rg -qx 'CONFIG_ARM64_16K_PAGES=y' "$wpt_stage/config" || fail 'expected a 16 KiB guest kernel'
(
    cd "$wpt_stage"
    cp geometry init
    chmod 755 init
    printf 'init\n' | cpio -o -H newc -R 0:0 >initrd
    tar -cf guest.tar Image initrd
)
bundle=$(sha256sum "$wpt_stage/guest.tar")
# The guest runs from RAM with no disks or network. The remote shell expands its own scratch paths.
# shellcheck disable=SC2016
run_job timeout 165 ssh -T -o BatchMode=yes -o ConnectTimeout=10 sentry 'exec /bin/sh -c '\''
set -eu
export PATH="$HOME/.local/bin:/usr/bin:/bin:/usr/sbin:/sbin"
if ! command -v qemu-system-aarch64 >/dev/null; then
    IFS= read -r brew_bin </etc/paths.d/homebrew
    PATH=$PATH:$brew_bin
fi
test "$(hostname -s)" = sentry
test "$(uname -sm)" = "Darwin arm64"
cd "$HOME/repos/laputa-systems/manganese"
git check-ignore -q .work/tmp/arm-geometry
export TMPDIR="$PWD/.work/tmp"
work=$(mktemp -d "$TMPDIR/arm-geometry.XXXXXXXX")
cleanup() {
    trap : HUP INT QUIT TERM
    rm -f "$work/guest.tar" "$work/Image" "$work/initrd" && rmdir "$work"
}
finish() {
    trap - EXIT
    status=$1
    if ! cleanup; then
        echo "Failed to clean up guest files." >&2
        if [ "$status" -eq 0 ]; then status=1; fi
    fi
    exit "$status"
}
interrupt() {
    trap - EXIT
    echo "Interrupted Aurora run. Removing temporary guest files." >&2
    cleanup || echo "Failed to clean up guest files." >&2
    trap - HUP INT QUIT TERM
    kill -s "$1" "$$"
}
trap "finish \$?" EXIT
trap "interrupt HUP" HUP
trap "interrupt INT" INT
trap "interrupt QUIT" QUIT
trap "interrupt TERM" TERM
cd "$work"
cat >guest.tar
echo "'"${bundle%% *}"'  guest.tar" | sha256sum -c - >&2
tar -xf guest.tar Image initrd
agent-admit -- timeout 90 qemu-system-aarch64 -no-user-config -nodefaults -no-reboot \
    -machine virt,accel=hvf,highmem=on -cpu host -m 1024 -smp 2 -display none \
    -nic none -monitor none -serial stdio -kernel Image -initrd initrd \
    -append "console=ttyAMA0 panic=-1 quiet -- geometry-16k"
'\''' <"$wpt_stage/guest.tar" >"$wpt_stage/console" || { tail -30 "$wpt_stage/console" >&2; fail 'Aurora guest failed'; }
tr -d '\r' <"$wpt_stage/console" >"$wpt_stage/report"
cat "$wpt_stage/report"
rg -q 'reboot: Power down$' "$wpt_stage/report" || fail 'Aurora did not power down cleanly'
geometry_digest=$(sha256sum "$wpt_stage/geometry")
rg -Fxq "MANGANESE_GEOMETRY pagesize=16384 sha256=${geometry_digest%% *}" "$wpt_stage/report" ||
    fail 'missing or incorrect Aurora geometry receipt'
