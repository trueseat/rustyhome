#!/usr/bin/env bash
# pss.sh — resident PSS (budget B4: idle <=100 MB, docs/PERFORMANCE.md §3.6)
#
# Usage: scripts/perf/pss.sh [--serial <id>] [--wait SECONDS] [--label TEXT]
#        --wait: leave the app untouched this long before sampling
#                (use 60 on the home screen for the B4 idle state).
#        --label: state being measured, printed in the verdict line
#                 (default: current). Drawer-warmed/search states are
#                 report-only (B8) — pass --report-only for those.
#
# Parses TOTAL PSS from `dumpsys meminfo` (both output formats).
#
# Exit: 0 = within budget (or --report-only), 1 = over budget / no data.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=common.sh
source ./common.sh
perf_parse_serial "$@"
set -- "${PERF_ARGS[@]:-}"

WAIT=0
LABEL="current"
REPORT_ONLY=0
while [[ $# -gt 0 && -n "${1:-}" ]]; do
    case "$1" in
        --wait) WAIT="${2:?--wait needs seconds}"; shift 2 ;;
        --label) LABEL="${2:?--label needs text}"; shift 2 ;;
        --report-only) REPORT_ONLY=1; shift ;;
        *) echo "error: unknown argument: $1" >&2; exit 2 ;;
    esac
done
BUDGET_KIB=$((100 * 1024))

perf_require_device
perf_device_info
if [[ "$WAIT" -gt 0 ]]; then
    echo "waiting ${WAIT}s untouched (state: $LABEL)..."
    sleep "$WAIT"
fi

mem="$("${ADB[@]}" shell dumpsys meminfo "$PKG" 2>/dev/null | tr -d '\r')"
# Newer format: "TOTAL PSS:    12345"; older: "TOTAL    12345    ...".
pss_kib="$(grep -m1 -oE 'TOTAL PSS:[[:space:]]*[0-9]+' <<<"$mem" | grep -oE '[0-9]+' || true)"
if [[ -z "$pss_kib" ]]; then
    pss_kib="$(grep -m1 -E '^[[:space:]]*TOTAL[[:space:]]+[0-9]+' <<<"$mem" \
        | grep -oE '[0-9]+' | head -n1 || true)"
fi
if [[ -z "$pss_kib" ]]; then
    echo "FAIL: could not parse TOTAL PSS; raw dumpsys meminfo follows:" >&2
    echo "$mem" >&2
    exit 1
fi

grep -E 'TOTAL PSS|TOTAL RSS|TOTAL SWAP|Native Heap|Dalvik Heap|Graphics' <<<"$mem" || true
mib="$(awk -v k="$pss_kib" 'BEGIN { printf "%.1f", k / 1024 }')"
echo "PSS ($LABEL): ${pss_kib} KiB (${mib} MiB), budget <= ${BUDGET_KIB} KiB (100 MiB)"
if [[ "$REPORT_ONLY" -eq 1 ]]; then
    echo "report-only state (B8); no verdict."
    exit 0
fi
if [[ "$pss_kib" -le "$BUDGET_KIB" ]]; then
    echo "PASS B4 ($LABEL PSS ${mib} MiB <= 100 MiB)"
else
    echo "FAIL B4 ($LABEL PSS ${mib} MiB > 100 MiB)"
    exit 1
fi
