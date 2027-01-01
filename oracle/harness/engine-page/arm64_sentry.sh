#!/bin/sh
set -eu
: "${patches:?}" "${variant:?}"
wpt_stage=$(mktemp -d "$TMPDIR/sentry.XXXXXXXX")
run_job unshare -Urn sh "$patches/arm64_linux.sh" "$wpt_stage" "$variant" "${root:-}"

run_on_sentry() {
    sum=$(sha256sum "$1")
    mode=${2:-probe}
    size=32m
    # The unoptimized browser test driver includes the frozen fonts.
    if [ "$mode" = policy ]; then size=96m; fi
    # The remote shell and guest expand their own variables.
    # shellcheck disable=SC2016
    run_job timeout 165 ssh -T -o BatchMode=yes -o ConnectTimeout=10 sentry '
set -eu
export PATH="$HOME/.local/bin:/usr/bin:/bin:/usr/sbin:/sbin"
test "$(hostname -s)" = sentry
test "$(uname -sm)" = "Darwin arm64"
export DOCKER_HOST="unix://$HOME/.local/share/ctrs/run/docker.sock"
exec agent-admit -- docker run --rm -i --pull=never --platform linux/arm64 \
    --network none --read-only --cap-drop ALL --user 65534:65534 \
    --tmpfs /tmp:exec,size='"$size"',mode=1777 sha256:deacde40308b959536d03736c06b3d40e090189155a25fe244ec5c606cf9dc2e \
    sh -ec '\''test "$(uname -sm)" = "Linux aarch64"
        cat >/tmp/check
        echo "$1  /tmp/check" | sha256sum -c - >&2
        chmod 500 /tmp/check
        case "$2" in
            probe) timeout 15 /tmp/check || { echo "Guest probe exited with $?" >&2; exit 1; } ;;
            policy)
                cd /tmp
                # Mirror pool.patch before Crabc initializes its allocator.
                for role in page network; do
                    case "$role" in
                        page) arena=128M ;;
                        network) arena=64M ;;
                    esac
                    status=0
                    MIMALLOC_ARENA_RESERVE=$arena MIMALLOC_ALLOW_THP=0 MIMALLOC_PURGE_DELAY=0 \
                        MANGANESE_POLICY_CHILD=$role timeout 45 ./check --test-threads=1 \
                            --exact page::tests::kernel_applies_worker_policies --nocapture >result 2>&1 || status=$?
                    cat result >&2
                    echo "Kernel policy $role exit $status" >&2
                    test "$status" = 42 || exit 1
                done
                ;;
            services|sandbox)
                cd /tmp
                timeout 45 ./check --test-threads=1 >result 2>&1 || { cat result >&2; exit 1; }
                cat result >&2
                awk -v suite="$2" "
                    /^test compiler::tests::native_filters_require_the_target_abi [.][.][.] ok$/ { abi++ }
                    /^test compiler::tests::network_uses_the_existing_connection_only [.][.][.] ok$/ { network++ }
                    /^test compiler::tests::page_can_only_exchange_packets_and_non_executable_data [.][.][.] ok$/ { page++ }
                    /^test compiler::tests::filters_preserve_role_decisions [.][.][.] ok$/ { roles++ }
                    /^test file_task::tests::leaf_operations_preserve_cwd_and_reject_special_files [.][.][.] ok$/ { leaf++ }
                    /^test file_task::tests::replaced_parent_cannot_redirect_a_mutation [.][.][.] ok$/ { parent++ }
                    /^test file_task::tests::retained_directory_follows_the_pin_after_replacement [.][.][.] ok$/ { pin++ }
                    /^test [^ ]+ [.][.][.] ok$/ { count++ }
                    /^test result:/ { summaries++ }
                    /^test result: ok[.] [0-9]+ passed; 0 failed; 0 ignored; 0 measured; 0 filtered out;/ { passed=\$4 }
                    END {
                        if (summaries != 1 || passed != count) exit 1
                        if (suite == \"sandbox\") exit !(abi == 1 && network == 1 && page == 1 && roles == 1 && passed >= 6)
                        exit !(leaf == 1 && parent == 1 && pin == 1 && passed >= 30)
                    }
                " result || exit 1
                ;;
            geometry)
                cd /tmp
                timeout 20 /tmp/check >result 2>&1 || { cat result >&2; exit 1; }
                cat result >&2
                test "$(tail -1 result)" = "MANGANESE_GEOMETRY pagesize=4096 sha256=$1" || exit 1
                ;;
            gc)
                cd /tmp
                export MANGANESE_PAGE_TABLES=1 LIBGC_MARKER_THREADS=1 LIBGC_VERIFY_MINOR_GC=1
                run_gc() {
                    want=$1
                    shift
                    timeout 60 ./check --jobs 1 "$@" >result 2>&1 || { cat result >&2; exit 1; }
                    awk -v expected="$want" "
                        /^All [0-9]+ tests passed[.]$/ { passed += \$2 }
                        END { print \"TestLibGC\", passed+0, \"/\", expected; exit (passed != expected) }
                    " result >&2 || { cat result >&2; exit 1; }
                }
                run_gc 168
                export LIBGC_PRIMITIVE_STORAGE_CAGE_GIB=16
                run_gc 2 "cage_*"
                ;;
            *) exit 2 ;;
        esac
        echo "$1"'\'' sh '"${sum%% *}" "$mode" <"$1" >"$wpt_stage/guest.digest" || fail 'Sentry probe transport failed'
    # A remote runner can report success even when the guest process failed.
    printf '%s\n' "${sum%% *}" >"$wpt_stage/expected.digest"
    cmp -s "$wpt_stage/expected.digest" "$wpt_stage/guest.digest" || fail 'missing or incorrect Sentry guest receipt'
    printf 'Sentry Linux arm64 passed: %s\n' "$sum"
}

run_on_sentry "$wpt_stage/probe"
case "$variant" in
    arm64-services) run_on_sentry "$wpt_stage/arm64-services" services ;;
    arm64-sandbox)
        run_on_sentry "$wpt_stage/arm64-sandbox" sandbox
        run_on_sentry "$wpt_stage/arm64-policy" policy ;;
    arm64-ports) run_on_sentry "$wpt_stage/arm64-ports" ;;
    arm64-gc) run_on_sentry "$wpt_stage/arm64-gc" gc ;;
    arm64-geometry)
        run_on_sentry "$wpt_stage/geometry" geometry
        . oracle/harness/engine-page/arm64_aurora.sh ;;
esac
