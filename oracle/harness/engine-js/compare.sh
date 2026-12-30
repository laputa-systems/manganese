#!/bin/sh
set -eu
export LC_ALL=C
: "${CPU_SLOT_COUNT:?run under agent-admit and cpu-slot}"
host=$(hostname)
test "$host" = threadripper
profile=original
if [ "${1:-}" = --text-modules ]; then
    shift
    profile=text
    test "$#" = 4 || { echo 'usage: compare.sh --text-modules CONTROL BASELINE DONOR REPEAT' >&2; exit 2; }
else
    if [ "${1:-}" = --complete ]; then shift; profile=complete; fi
    test "$#" = 3 || { echo 'usage: compare.sh [--complete] CONTROL DONOR REPEAT' >&2; exit 2; }
fi
. oracle/harness/wpt/linux/jobs.sh
wpt_stage=$(mktemp -d "${TMPDIR:?set checkout TMPDIR}/libjs-ids.XXXXXXXX")
work=$wpt_stage

extract() {
    log=$1
    role=$2
    if ! run_job awk -v role="$role" -v profile="${3:-original}" -f oracle/harness/engine-js/cases.awk "$log" >"$work/$role.ids"; then
        echo "unexpected comparison report: $log" >&2
        exit 1
    fi
    run_job sort "$work/$role.ids" > "$work/$role.sorted"
}

extract "$1" control
if [ "$profile" = text ]; then
    extract "$2" baseline
    shift
fi
extract "$2" donor "$profile"
extract "$3" repeat "$profile"
cmp "$work/donor.sorted" "$work/repeat.sorted"
if [ "$profile" = text ]; then
    run_job awk '/^test262\/built-ins\/DataView\//' "$work/baseline.sorted" > "$work/views"
    cmp "$work/views" "$work/donor.sorted"
fi
comm -13 "$work/control.sorted" "$work/donor.sorted" > "$work/lost.ids"
if [ -s "$work/lost.ids" ]; then
    echo 'control passes missing from donor:' >&2
    cat "$work/lost.ids" >&2
    exit 1
fi
comm -23 "$work/control.sorted" "$work/donor.sorted" > "$work/gained.ids"
gained=$(wc -l < "$work/gained.ids")
printf 'No control passes lost. Gained %s passes.\n' "$gained"
cat "$work/donor.sorted"
