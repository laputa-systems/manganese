#!/bin/sh
set -eu

wpt_stage=
wpt_temp=
wpt_job=
wpt_overlay_work=

wpt_cleanup() {
    wpt_errors=0
    # OverlayFS leaves whiteouts in a mode-000 subdirectory after unmount.
    if [ -n "$wpt_overlay_work" ] && [ -d "$wpt_overlay_work/work" ]; then
        chmod u+rwx "$wpt_overlay_work/work" || wpt_errors=1
    fi
    if [ -n "$wpt_temp" ]; then
        rm -f "$wpt_temp" || wpt_errors=1
    fi
    if [ -n "$wpt_stage" ]; then
        rm -rf "$wpt_stage" || wpt_errors=1
    fi
    return "$wpt_errors"
}

wpt_finish() {
    trap - EXIT
    wpt_result=$1
    if ! wpt_cleanup; then
        echo 'Could not remove all temporary comparison files.' >&2
        if [ "$wpt_result" -eq 0 ]; then wpt_result=1; fi
    fi
    exit "$wpt_result"
}

wpt_interrupt() {
    trap - EXIT
    trap ':' HUP INT QUIT TERM
    echo 'Interrupted. Keeping verified work. Run again to resume.' >&2
    if [ -n "$wpt_job" ]; then
        kill -s TERM "-$wpt_job" 2>/dev/null || kill -s TERM "$wpt_job" 2>/dev/null || :
        for _ in 1 2 3 4 5; do
            kill -0 "-$wpt_job" 2>/dev/null || break
            sleep 1
        done
        kill -s KILL "-$wpt_job" 2>/dev/null || :
        wait "$wpt_job" || :
    fi
    wpt_cleanup || echo 'Could not remove all temporary comparison files.' >&2
    # On Alpine ash, resetting the QUIT trap restores SIG_IGN. exec
    # resets the caught signals to their default dispositions.
    exec kill "-$1" "$$"
}

trap 'wpt_finish "$?"' EXIT
trap 'wpt_interrupt HUP' HUP
trap 'wpt_interrupt INT' INT
trap 'wpt_interrupt QUIT' QUIT
trap 'wpt_interrupt TERM' TERM

lock_donor() {
    exec 9<"$1"
    flock -n 9 || { echo 'Ladybird checkout is busy' >&2; return 1; }
}

lock_output() {
    mkdir -p "$1"
    exec 7<"$1"
    flock -n 7 || { echo 'comparison output is busy' >&2; return 1; }
}

run_job() {
    setsid "$@" <&8 8<&- &
    wpt_job=$!
    wpt_status=0
    wait "$wpt_job" || wpt_status=$?
    wpt_job=
    return "$wpt_status"
} 8<&0
