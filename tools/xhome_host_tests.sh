#!/bin/sh
# Every xHome host check: no Vita, no cargo, no network, no private data.
# Usage, from anywhere: sh tools/xhome_host_tests.sh   (RUSTC=... to choose one)
# Suites run at the same time, each in its own process and single-threaded.
# A suite passes only by proving it: each one is written down as pending before it
# starts, and the note is removed when its log shows every test that was expected.
set -u
cd "$(dirname "$0")/.." || exit 1
rustc=${RUSTC:-rustc}
export CARGO_PKG_VERSION=host PYTHONDONTWRITEBYTECODE=1
work=$(mktemp -d) || exit 1
trap 'rm -rf "$work"' EXIT
mkdir "$work/pending" || exit 1

pending() { # id
    : >"$work/pending/$1" || exit 1
}

# Tests that a log says it ran, ignored ones included. 0 without a summary.
ran() { # log
    sed -n -e 's/^running \([0-9][0-9]*\) tests*$/\1/p' -e 's/^Ran \([0-9][0-9]*\) tests* .*/\1/p' "$1" 2>/dev/null |
        awk '{ n += $1 } END { print n + 0 }'
}

# The only way to pass: status 0, a summary, and the tests expected (at least one).
report() { # id, title, log, status, tests expected ("" = any number)
    count=$(ran "$3")
    if [ "$4" -eq 0 ] && [ "$count" -gt 0 ] && [ "$count" -eq "${5:-$count}" ] &&
        grep -qE '^(test result: ok|OK)' "$3"; then
        echo "PASS $2: $(grep -E '^(test result|Ran )' "$3" | tail -1)"
        rm "$work/pending/$1"
    else
        echo "FAIL $2 (status $4, $count tests, expected ${5:-some})"
        grep -E -A8 '^error|panicked|^FAIL:|^ERROR:' "$3" 2>/dev/null | head -60
    fi
}

build() { # source, output, log
    # Debug assertions and overflow checks stay on; opt-level only saves time.
    "$rustc" --edition=2024 -C opt-level=1 -C debug-assertions -C overflow-checks \
        --test "$1" -o "$2" 2>"$3"
}

suite() { # source
    name=$(basename "$1" .rs)
    log="$work/$name.log"
    if build "$1" "$work/$name" "$log"; then
        # The baseline reads its reference file from the repository. The rest
        # run elsewhere: some write logs to the relative path ux0:data/...
        folder="$work/run.$name"
        [ "$name" = xhome_baseline ] && folder=.
        mkdir -p "$folder" && (cd "$folder" && "$work/$name" --test-threads=1) >"$log" 2>&1
        report "$name" "$name" "$log" $? ""
    else
        report "$name" "$name (does not compile)" "$log" 1 ""
    fi
}

# Runs the tests that match the filters in six processes at the same time: the
# session scenarios wait on the real clock.
split() { # binary, title, filters...
    binary=$1
    title=$2
    shift 2
    list="$work/$binary.list"
    : >"$list"
    for filter in "${@:-}"; do
        # Each filter has to find something. An empty one is every test.
        if ! "$work/$binary" --list ${filter:+"$filter"} >"$list.raw" 2>"$list.err" ||
            ! sed -n 's/: test$//p' "$list.raw" >"$list.one" || [ ! -s "$list.one" ]; then
            echo "FAIL $title: cannot list '$filter'"
            return
        fi
        cat "$list.one" >>"$list" || return
    done
    # All the parts are made and compared with the list before any of them runs.
    if ! sort -u "$list" >"$list.all"; then
        echo "FAIL $title: cannot sort the list"
        return
    fi
    for part in 0 1 2 3 4 5; do
        if ! awk -v part=$part 'NR % 6 == part' "$list.all" >"$list.$part" || [ ! -s "$list.$part" ]; then
            echo "FAIL $title: cannot make part $part"
            return
        fi
    done
    if ! cat "$list".[0-5] >"$list.joined" || ! sort "$list.joined" >"$list.back" ||
        ! cmp -s "$list.back" "$list.all"; then
        echo "FAIL $title: the parts are not the list"
        return
    fi
    for part in 0 1 2 3 4 5; do
        pending "$binary.$part"
        (
            log="$work/$binary.$part.log"
            run="$work/run.$binary.$part"
            status=1
            expected=0
            if names=$(cat "$list.$part") && mkdir -p "$run" && cd "$run"; then
                # One word per name: they are Rust paths.
                # shellcheck disable=SC2086
                set -- $names
                expected=$#
                # Without names the binary would run everything.
                if [ $# -gt 0 ]; then
                    "$work/$binary" --exact --test-threads=1 "$@" >"$log" 2>&1
                    status=$?
                fi
            fi
            report "$binary.$part" "$title $((part + 1))/6" "$log" $status "$expected"
        ) &
    done
    # From here on, each part answers for itself.
    rm "$work/pending/$binary"
    wait
}

# The backend knows it is a Lab build at compile time: its start-up diagnostics
# run here as Lab, and with the rest of rtc_host_test as any other build.
lab() {
    title="startup + astra51 + recover51 (Lab)"
    if XHOME_LAB=1 build tools/rtc_host_test.rs "$work/lab" "$work/lab.log"; then
        split lab "$title" startup_ astra51:: recover51_
    else
        report lab "$title, does not compile" "$work/lab.log" 1 ""
    fi
}

rtc() {
    if build tools/rtc_host_test.rs "$work/rtc" "$work/rtc.log"; then
        split rtc rtc_host_test
    else
        report rtc "rtc_host_test (does not compile)" "$work/rtc.log" 1 ""
    fi
}

for source in \
    tools/channel51_test.rs tools/xhome_baseline.rs tools/recording_test.rs tools/presentation_test.rs tools/metrics51_test.rs tools/decode_host_test.rs \
    src/api/streaming/rtc/service.rs src/streaming/video/idr_admission.rs src/streaming/input.rs \
    src/api_xbox/streaming/ice_repost.rs src/pipeline/arrivals.rs src/pipeline/auto_balancer.rs \
    src/pipeline/dashboard.rs src/pipeline/downlink_lab.rs src/pipeline/keyframe.rs \
    src/pipeline/media_clock.rs src/pipeline/recovery.rs src/pipeline/startup.rs src/pipeline/xhome.rs; do
    pending "$(basename "$source" .rs)"
    suite "$source" &
done
pending rtc
rtc &
pending lab
lab &
pending analyzers
(
    python3 -m unittest discover -s docs/examples -p '*_test.py' >"$work/py.log" 2>&1
    report analyzers analyzers "$work/py.log" $? ""
) &
wait
left=$(ls -A "$work/pending") || exit 1
if [ -n "$left" ]; then
    echo "FAIL, not proven:" $left
    exit 1
fi
