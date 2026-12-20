#!/bin/sh
# Every xHome host check: no Vita, no cargo, no network, no private data.
# Usage, from anywhere: sh tools/xhome_host_tests.sh   (RUSTC=... to choose one)
# Suites run at the same time, each in its own process and single-threaded.
set -u
cd "$(dirname "$0")/.." || exit 1
rustc=${RUSTC:-rustc}
export CARGO_PKG_VERSION=host PYTHONDONTWRITEBYTECODE=1
work=$(mktemp -d) || exit 1
trap 'rm -rf "$work"' EXIT

report() { # name, log, status
    if [ "$3" -eq 0 ]; then
        echo "PASS $1: $(grep -E '^(test result|Ran )' "$2" | tail -1)"
    else
        echo "FAIL $1"
        grep -E -A8 '^error|panicked|^FAIL:|^ERROR:' "$2" | head -60
        touch "$work/failed"
    fi
}

suite() { # source, extra rustc flags
    name=$(basename "$1" .rs)
    log="$work/$name.log"
    # Debug assertions and overflow checks stay on; opt-level only saves time.
    if "$rustc" --edition=2024 -C opt-level=1 -C debug-assertions -C overflow-checks \
        --test "$1" -o "$work/$name" 2>"$log"; then
        # The baseline reads its reference file from the repository. The rest
        # run elsewhere: some write logs to the relative path ux0:data/...
        folder="$work/run.$name"
        mkdir -p "$folder"
        [ "$name" = xhome_baseline ] && folder=.
        (cd "$folder" && "$work/$name" --test-threads=1) >"$log" 2>&1
        report "$name" "$log" $?
    else
        report "$name (does not compile)" "$log" 1
    fi
}

# The backend knows it is a Lab build at compile time: its start-up diagnostics
# run here as Lab, and with the rest of rtc_host_test as any other build.
lab() {
    log="$work/lab.log"
    if XHOME_LAB=1 "$rustc" --edition=2024 -C opt-level=1 -C debug-assertions -C overflow-checks \
        --test tools/rtc_host_test.rs -o "$work/lab" 2>"$log"; then
        mkdir -p "$work/run.lab"
        (cd "$work/run.lab" && "$work/lab" startup_ astra51:: --test-threads=1) >"$log" 2>&1
        report "startup + astra51 (Lab)" "$log" $?
    else
        report "startup + astra51 (Lab, does not compile)" "$log" 1
    fi
}

# The session scenarios wait on the real clock: split them from the rest.
rtc() {
    log="$work/rtc.log"
    if ! "$rustc" --edition=2024 -C opt-level=1 -C debug-assertions -C overflow-checks \
        --test tools/rtc_host_test.rs -o "$work/rtc" 2>"$log"; then
        report "rtc_host_test (does not compile)" "$log" 1
        return
    fi
    "$work/rtc" --list 2>/dev/null | sed -n 's/: test$//p' >"$work/rtc.list"
    for part in 0 1 2 3; do
        (
            log="$work/rtc.$part.log"
            mkdir -p "$work/run.rtc.$part" && cd "$work/run.rtc.$part" || exit 1
            awk -v part=$part 'NR % 4 == part' "$work/rtc.list" |
                xargs "$work/rtc" --exact --test-threads=1 >"$log" 2>&1
            report "rtc_host_test $((part + 1))/4" "$log" $?
        ) &
    done
    wait
}

for source in \
    tools/xhome_baseline.rs tools/recording_test.rs tools/presentation_test.rs tools/metrics51_test.rs tools/decode_host_test.rs \
    src/api/streaming/rtc/service.rs src/streaming/video/idr_admission.rs src/streaming/input.rs \
    src/api_xbox/streaming/ice_repost.rs src/pipeline/arrivals.rs src/pipeline/auto_balancer.rs \
    src/pipeline/dashboard.rs src/pipeline/downlink_lab.rs src/pipeline/keyframe.rs \
    src/pipeline/media_clock.rs src/pipeline/recovery.rs src/pipeline/startup.rs src/pipeline/xhome.rs; do
    suite "$source" &
done
rtc &
lab &
(
    python3 -m unittest discover -s docs/examples -p '*_test.py' >"$work/py.log" 2>&1
    report analyzers "$work/py.log" $?
) &
wait
[ ! -e "$work/failed" ]
