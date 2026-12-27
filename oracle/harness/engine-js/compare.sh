#!/bin/sh
set -eu
export LC_ALL=C
: "${CPU_SLOT_COUNT:?run under agent-admit and cpu-slot}"
test "$(hostname)" = threadripper
test "$#" = 3 || { echo "usage: compare.sh CONTROL DONOR REPEAT" >&2; exit 2; }
. oracle/harness/wpt/linux/jobs.sh
wpt_stage=$(mktemp -d "${TMPDIR:?set checkout TMPDIR}/libjs-ids.XXXXXXXX")
work=$wpt_stage

extract() {
    log=$1
    role=$2
    if ! run_job awk -v role="$role" -f oracle/harness/engine-js/cases.awk "$log" >"$work/$role.ids"; then
        echo "unexpected comparison report: $log" >&2
        exit 1
    fi
    run_job sort "$work/$role.ids" > "$work/$role.sorted"
}

extract "$1" control
extract "$2" donor
extract "$3" repeat
cmp "$work/donor.sorted" "$work/repeat.sorted"
comm -13 "$work/control.sorted" "$work/donor.sorted" > "$work/lost.ids"
if [ -s "$work/lost.ids" ]; then
    echo 'control passes missing from donor:' >&2
    cat "$work/lost.ids" >&2
    exit 1
fi
comm -23 "$work/control.sorted" "$work/donor.sorted" > "$work/gained.ids"
printf 'No control passes lost. Gained %s passes. Repeated nonpasses follow.\n' "$(wc -l < "$work/gained.ids")"
cat "$work/donor.sorted"
