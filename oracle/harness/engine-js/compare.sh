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
    # $0 belongs to awk, which runs through the interruptible job helper.
    # shellcheck disable=SC2016
    run_job awk -v role="$role" '
      /^test262\// {
        if ($0 !~ /^test262\/[^:]+#(sloppy|strict|module): /) exit 1
        if (role == "control" ? $0 !~ /: unsupported: / : $0 !~ /: fail: /) exit 1
        sub(/:.*/, "")
        if (seen[$0]++) exit 1
        print
        n++
      }
      /^[0-9]+ cases:/ {
        if (role == "control" ? $0 != "93004 cases: 28349 pass, 64655 unsupported" : $0 != "93004 cases: 21 fail, 92983 pass") exit 1
        reports++
      }
      END { if (reports != 1 || n != (role == "control" ? 64655 : 21)) exit 1 }
    ' "$log" > "$work/$role.ids" || { echo "unexpected comparison report: $log" >&2; exit 1; }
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
