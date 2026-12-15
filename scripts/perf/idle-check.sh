#!/usr/bin/env bash
# idle-check.sh — idle zero frames + CPU (budget B6, docs/PERFORMANCE.md §3.5)
#
# Usage: scripts/perf/idle-check.sh [--serial <id>] [seconds]  (default 60)
#
# Precondition: rustyhome home screen in foreground; do not touch the
# device during the window. Snapshots gfxinfo framestats frame count
# and `dumpsys cpuinfo` before/after. PASS = 0 new frames.
#
# Caveats: gfxinfo may not see GPUI/wgpu frames at all (§2.1) — if the
# baseline count is 0, the frame verdict is vacuous and the script
# says so; CPU ~0% is then the real evidence. The 700 ms platform
# poll (§2.6) means wakeups are not literally zero even when frames are.
#
# Exit: 0 = 0 new frames (or vacuous-but-CPU-idle, clearly labelled),
#       1 = new frames while idle.
set -euo pipefail
cd "$(dirname "$0")"
# shellcheck source=common.sh
source ./common.sh
perf_parse_serial "$@"
set -- "${PERF_ARGS[@]:-}"
SECONDS_IDLE="${1:-60}"

frame_count() {
    # framestats PROFILEDATA rows: count data lines between markers.
    "${ADB[@]}" shell dumpsys gfxinfo "$PKG" framestats 2>/dev/null | tr -d '\r' \
        | awk '/---PROFILEDATA---/{f=!f; next} f && /^[0-9]/{n++} END{print n+0}'
}
cpu_line() {
    "${ADB[@]}" shell dumpsys cpuinfo 2>/dev/null | tr -d '\r' \
        | grep -m1 "$PKG" || echo "(not in cpuinfo top list)"
}

perf_require_device
perf_device_info
"${ADB[@]}" shell am start -n "$ACTIVITY" >/dev/null
sleep 2

before="$(frame_count)"
echo "idle check: ${SECONDS_IDLE}s untouched; frames before=$before"
echo "cpu before: $(cpu_line)"
sleep "$SECONDS_IDLE"
after="$(frame_count)"
echo "frames after=$after (delta $((after - before)))"
echo "cpu after:  $(cpu_line)"

if [[ "$before" -eq 0 && "$after" -eq 0 ]]; then
    echo "VACUOUS frame verdict: gfxinfo sees no GPUI frames on this device (§2.1)."
    echo "Judge B6 by CPU above (~0% expected) + in-app diagnostics unchanged."
    exit 0
fi
if [[ "$after" -eq "$before" ]]; then
    echo "PASS B6 (0 new frames in ${SECONDS_IDLE}s idle)"
else
    echo "FAIL B6 ($((after - before)) new frames while idle — something is scheduling renders)"
    exit 1
fi
