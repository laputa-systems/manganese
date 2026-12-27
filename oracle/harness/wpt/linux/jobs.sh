#!/bin/sh
set -eu

wpt_stage=
wpt_job=

wpt_cleanup() {
    if [ -n "$wpt_stage" ]; then
        rm -rf "$wpt_stage"
    fi
}

wpt_finish() {
    trap - EXIT
    wpt_result=$1
    if ! wpt_cleanup; then
        echo "Failed to remove $wpt_stage" >&2
        if [ "$wpt_result" -eq 0 ]; then wpt_result=1; fi
    fi
    exit "$wpt_result"
}

wpt_interrupt() {
    trap - HUP INT TERM EXIT
    echo 'Interrupted. Discarding temporary files.' >&2
    if [ -n "$wpt_job" ]; then
        kill -s TERM "-$wpt_job" 2>/dev/null || kill -s TERM "$wpt_job" 2>/dev/null || :
        for _ in 1 2 3 4 5; do
            kill -0 "-$wpt_job" 2>/dev/null || break
            sleep 1
        done
        kill -s KILL "-$wpt_job" 2>/dev/null || :
        wait "$wpt_job" || :
    fi
    wpt_cleanup || echo "Failed to remove $wpt_stage" >&2
    kill -s "$1" "$$"
    exit 1
}

trap 'wpt_finish "$?"' EXIT
trap 'wpt_interrupt HUP' HUP
trap 'wpt_interrupt INT' INT
trap 'wpt_interrupt TERM' TERM

run_job() {
    setsid "$@" <&8 8<&- &
    wpt_job=$!
    wait "$wpt_job"
    wpt_job=
} 8<&0
