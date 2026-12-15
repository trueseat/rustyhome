#!/usr/bin/env bash
# run-all.sh — full Tier A pass, one report (docs/PERFORMANCE.md §5)
#
# Usage: scripts/perf/run-all.sh [--serial <id>] [path-to.apk]
# Runs apk-size (if APK given), cold start, warm home, drawer frame
# stats, idle PSS, idle zero-frames; tees everything to
# scripts/perf/results/<timestamp>.log and prints a summary.
# Individual failures do not stop the run; exit code is non-zero if
# any journey failed/was invalid. Takes ~4 minutes (60 s idle waits).
# Results are evidence: paste the summary into the milestone doc
# deliberately; do not commit raw logs by reflex.
set -uo pipefail
cd "$(dirname "$0")"
# shellcheck source=common.sh
source ./common.sh
perf_parse_serial "$@"
set -- "${PERF_ARGS[@]:-}"
APK="${1:-}"

mkdir -p results
REPORT="results/$(date +%Y%m%d-%H%M%S).log"
# Re-export serial so child scripts target the same device.
if [[ "${ADB[1]:-}" == "-s" ]]; then
    export ANDROID_SERIAL="${ADB[2]}"
fi

failures=()
run() {
    local name="$1"; shift
    echo
    echo "===== $name: $* ====="
    if "$@"; then
        echo "----- $name: ok -----"
    else
        echo "----- $name: FAILED/INVALID (exit $?) -----"
        failures+=("$name")
    fi
}

# Tee to the report without a pipeline subshell (failures[] must survive).
exec > >(tee "$REPORT") 2>&1
echo "rustyhome perf run-all — $(date -Is)"
[[ -n "$APK" ]] && run "apk-size" ./apk-size.sh "$APK"
run "cold-start" ./cold-start.sh 10
run "warm-home" ./warm-home.sh 10
run "frame-stats" ./frame-stats.sh --swipes 10
run "pss-idle" ./pss.sh --wait 60 --label idle-home
run "idle-check" ./idle-check.sh 60
echo
if [[ ${#failures[@]} -eq 0 ]]; then
    echo "SUMMARY: all journeys passed (subject to §2 validity caveats)"
else
    echo "SUMMARY: failed/invalid: ${failures[*]}"
fi

echo "report: scripts/perf/$REPORT"
[[ ${#failures[@]} -eq 0 ]]
