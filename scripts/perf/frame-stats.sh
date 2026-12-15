#!/usr/bin/env bash
# frame-stats.sh — drawer scroll frame stats (budget B3, docs/PERFORMANCE.md §3.3)
#
# Usage: scripts/perf/frame-stats.sh [--serial <id>] [--swipes N] [--search QUERY]
#        default swipes: 10. With --search, types QUERY into drawer search
#        instead of scrolling (B7 smoke; `input text` is not IME composition).
#
# Opens the drawer by coordinate tap (GPUI canvas: no view hierarchy,
# §2.5 — the tap point is printed; re-check ratios if the header layout
# changes), flings with `input swipe`, then dumps `dumpsys gfxinfo`.
#
# VALIDITY (§2.1): gfxinfo records HWUI frames; rustyhome renders via
# wgpu/Vulkan. If frames rendered is ~0 while the drawer visibly
# scrolled, this run is INVALID (exit 1), not perfect — use the in-app
# frame p95 (home header/diagnostics) or a Perfetto trace instead.
# Frame durations here are not frame CPU; B3's CPU claim needs Perfetto.
#
# Exit: 0 = stats captured, 1 = invalid/no frames.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=common.sh
source ./common.sh
perf_parse_serial "$@"
set -- "${PERF_ARGS[@]:-}"

SWIPES=10
SEARCH=""
while [[ $# -gt 0 && -n "${1:-}" ]]; do
    case "$1" in
        --swipes) SWIPES="${2:?--swipes needs a value}"; shift 2 ;;
        --search) SEARCH="${2:?--search needs a query}"; shift 2 ;;
        *) echo "error: unknown argument: $1" >&2; exit 2 ;;
    esac
done

perf_require_device
perf_device_info
read -r W H <<<"$(perf_screen_size)"
[[ -n "${W:-}" && -n "${H:-}" ]] || { echo "error: could not read screen size" >&2; exit 2; }
echo "screen: ${W}x${H}"

"${ADB[@]}" shell am start -n "$ACTIVITY" >/dev/null
sleep 2
"${ADB[@]}" shell dumpsys gfxinfo "$PKG" reset >/dev/null

if [[ -n "$SEARCH" ]]; then
    # Header "Search" chip sits left of "Apps"/"Settings"; ratios are
    # approximate — verify visually on first use per device/layout.
    tap_x=$((W * 62 / 100)); tap_y=$((H * 6 / 100))
    echo "tapping Search chip at ($tap_x,$tap_y), typing: $SEARCH"
    "${ADB[@]}" shell input tap "$tap_x" "$tap_y" >/dev/null
    sleep 1
    # Pace characters so per-keystroke filtering/rendering is exercised.
    for ((i = 0; i < ${#SEARCH}; i++)); do
        "${ADB[@]}" shell input text "${SEARCH:i:1}" >/dev/null
        sleep 0.15
    done
    sleep 1
else
    tap_x=$((W * 78 / 100)); tap_y=$((H * 6 / 100))
    echo "tapping Apps chip at ($tap_x,$tap_y), then $SWIPES drawer flings"
    "${ADB[@]}" shell input tap "$tap_x" "$tap_y" >/dev/null
    sleep 1
    cx=$((W / 2)); y_top=$((H * 25 / 100)); y_bot=$((H * 80 / 100))
    for ((i = 1; i <= SWIPES; i++)); do
        if ((i % 2)); then
            "${ADB[@]}" shell input swipe "$cx" "$y_bot" "$cx" "$y_top" 120 >/dev/null
        else
            "${ADB[@]}" shell input swipe "$cx" "$y_top" "$cx" "$y_bot" 120 >/dev/null
        fi
        sleep 0.6
    done
    sleep 1
fi

echo "--- dumpsys gfxinfo $PKG (summary lines) ---"
gfx="$("${ADB[@]}" shell dumpsys gfxinfo "$PKG" 2>/dev/null | tr -d '\r')"
grep -E 'Total frames rendered|Janky frames|percentile|Number Missed Vsync|Number High input latency|Number Slow UI thread|Number Slow bitmap uploads|Number Slow issue draw commands' \
    <<<"$gfx" || echo "(no summary lines — Android version may differ; full dump follows in run-all reports)"

frames="$(grep -oE 'Total frames rendered: [0-9]+' <<<"$gfx" | grep -oE '[0-9]+' || true)"
if [[ -z "$frames" || "$frames" -lt 10 ]]; then
    echo "INVALID: gfxinfo saw ${frames:-0} frames. GPUI/wgpu surface likely bypasses HWUI stats (§2.1)."
    echo "         Fall back to in-app frame p95 (header/diagnostics) after the same journey,"
    echo "         or capture a Perfetto trace. Do not record this as a B3 pass."
    exit 1
fi
echo "captured $frames frames. Compare p95 vs B3 (<=4 ms @120 Hz / <=6 ms @60 Hz frame CPU);"
echo "note gfxinfo percentiles are frame durations, not CPU — see docs/PERFORMANCE.md §2.2/§3.3."
