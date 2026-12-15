#!/usr/bin/env bash
# warm-home.sh — warm Home return (budget B2: <=50 ms, docs/PERFORMANCE.md §3.2)
#
# Usage: scripts/perf/warm-home.sh [--serial <id>] [runs] [other-package]
#        default runs: 10, other-package: com.android.settings
#
# Precondition: rustyhome is the default HOME app and already running.
# Per run: bring another app to the foreground, then measure bringing
# rustyhome's singleTask MainActivity back with `am start -W`, and also
# exercise a real KEYCODE_HOME press. TotalTime on an existing window
# is indicative only; a visible blank/stale frame is a fail regardless.
# The M3-grade number is Macrobenchmark StartupMode.HOT (§7).
#
# Exit: 0 = median within budget, 1 = over budget / no data.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=common.sh
source ./common.sh
perf_parse_serial "$@"
set -- "${PERF_ARGS[@]:-}"
RUNS="${1:-10}"
OTHER="${2:-com.android.settings}"
BUDGET_MS=50

perf_require_device
perf_device_info

# Ensure rustyhome process/activity exists (warm, not cold).
"${ADB[@]}" shell am start -n "$ACTIVITY" >/dev/null
sleep 2

echo "warm home: $RUNS runs via $OTHER, budget median TotalTime <= ${BUDGET_MS} ms (indicative)"
totals=()
for ((i = 1; i <= RUNS; i++)); do
    "${ADB[@]}" shell monkey -p "$OTHER" -c android.intent.category.LAUNCHER 1 \
        >/dev/null 2>&1 || "${ADB[@]}" shell am start -a android.settings.SETTINGS >/dev/null
    sleep 1
    out="$("${ADB[@]}" shell am start -W -n "$ACTIVITY" 2>&1 | tr -d '\r')"
    total="$(grep -oE '^TotalTime: [0-9]+' <<<"$out" | grep -oE '[0-9]+' || true)"
    echo "run $i: TotalTime=${total:-?} ms"
    [[ -n "$total" ]] && totals+=("$total")
    # Real Home press path (unmeasured here; watch for blank/stale frame).
    "${ADB[@]}" shell input keyevent KEYCODE_HOME >/dev/null
    sleep 1
done

if [[ ${#totals[@]} -eq 0 ]]; then
    echo "FAIL: no TotalTime parsed." >&2
    exit 1
fi
med="$(perf_median "${totals[@]}")"
echo "TotalTime median=${med} min=$(perf_min "${totals[@]}") max=$(perf_max "${totals[@]}") ms (n=${#totals[@]})"
if [[ "$med" -le "$BUDGET_MS" ]]; then
    echo "PASS B2 indicative (median ${med} ms <= ${BUDGET_MS} ms; confirm no blank frame by eye)"
else
    echo "FAIL B2 indicative (median ${med} ms > ${BUDGET_MS} ms)"
    exit 1
fi
