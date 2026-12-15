#!/usr/bin/env bash
# cold-start.sh — cached cold start (budget B1: <=500 ms, docs/PERFORMANCE.md §3.1)
#
# Usage: scripts/perf/cold-start.sh [--serial <id>] [runs]   (default runs: 10)
#
# Per run: force-stop, clear logcat, `am start -W` the MainActivity,
# parse TotalTime, and grep logcat for the in-app
# "rustyhome: first frame t=<ms>" line. TotalTime = window displayed;
# first-frame t = ms since android_main (excludes fork/.so load).
# Neither alone is the full truth; together they bound it (§2.4).
# "Cached": app has run at least once since boot. The first run after
# install/reboot is page-cache cold — it is printed, judge the median.
#
# Exit: 0 = median TotalTime within budget, 1 = over budget / no data.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=common.sh
source ./common.sh
perf_parse_serial "$@"
set -- "${PERF_ARGS[@]:-}"
RUNS="${1:-10}"
BUDGET_MS=500

perf_require_device
perf_device_info
echo "cold start: $RUNS runs, budget median TotalTime <= ${BUDGET_MS} ms"

totals=()
firsts=()
for ((i = 1; i <= RUNS; i++)); do
    "${ADB[@]}" shell am force-stop "$PKG" >/dev/null
    sleep 1
    "${ADB[@]}" logcat -c >/dev/null 2>&1 || true
    out="$("${ADB[@]}" shell am start -W -n "$ACTIVITY" 2>&1 | tr -d '\r')"
    total="$(grep -oE '^TotalTime: [0-9]+' <<<"$out" | grep -oE '[0-9]+' || true)"
    sleep 1
    first="$("${ADB[@]}" logcat -d 2>/dev/null | tr -d '\r' \
        | grep -oE 'first frame t=[0-9]+ms' | tail -n1 | grep -oE '[0-9]+' || true)"
    echo "run $i: TotalTime=${total:-?} ms  first-frame t=${first:-?} ms"
    [[ -n "$total" ]] && totals+=("$total")
    [[ -n "$first" ]] && firsts+=("$first")
done

if [[ ${#totals[@]} -eq 0 ]]; then
    echo "FAIL: no TotalTime parsed — is $ACTIVITY startable? Raw output above." >&2
    exit 1
fi
med="$(perf_median "${totals[@]}")"
echo "TotalTime  median=${med} min=$(perf_min "${totals[@]}") max=$(perf_max "${totals[@]}") ms (n=${#totals[@]})"
if [[ ${#firsts[@]} -gt 0 ]]; then
    echo "first-frame median=$(perf_median "${firsts[@]}") min=$(perf_min "${firsts[@]}") max=$(perf_max "${firsts[@]}") ms (n=${#firsts[@]}, since android_main)"
else
    echo "first-frame: no logcat line found (tag rustyhome) — check 'adb logcat -s rustyhome'"
fi
if [[ "$med" -le "$BUDGET_MS" ]]; then
    echo "PASS B1 (median TotalTime ${med} ms <= ${BUDGET_MS} ms; debug-build numbers are smoke-only, §2.3)"
else
    echo "FAIL B1 (median TotalTime ${med} ms > ${BUDGET_MS} ms)"
    exit 1
fi
