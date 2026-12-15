# shellcheck shell=bash
# common.sh — shared helpers for rustyhome perf scripts (docs/PERFORMANCE.md).
# Sourced, not executed. No network; adb to a locally connected device only.
#
# Environment:
#   RUSTYHOME_PKG   package under test   (default: dev.rustyhome)
#   ANDROID_SERIAL  adb serial, if several devices are attached
#                   (or pass --serial <id> to a script; see perf_parse_serial)

PKG="${RUSTYHOME_PKG:-dev.rustyhome}"
ACTIVITY="${PKG}/.MainActivity"
ADB=(adb)
if [[ -n "${ANDROID_SERIAL:-}" ]]; then
    ADB=(adb -s "$ANDROID_SERIAL")
fi

# Consume a leading "--serial <id>" from "$@" of the caller.
# Usage: perf_parse_serial "$@"; set -- "${PERF_ARGS[@]}"
PERF_ARGS=()
perf_parse_serial() {
    PERF_ARGS=()
    while [[ $# -gt 0 ]]; do
        case "$1" in
            --serial)
                [[ $# -ge 2 ]] || { echo "error: --serial needs a value" >&2; exit 2; }
                ADB=(adb -s "$2")
                shift 2
                ;;
            *)
                PERF_ARGS+=("$1")
                shift
                ;;
        esac
    done
}

# Fail early with a useful message if adb/device/app are missing.
perf_require_device() {
    command -v adb >/dev/null 2>&1 || {
        echo "error: adb not on PATH (install Android platform-tools)" >&2
        exit 2
    }
    local state
    state="$("${ADB[@]}" get-state 2>/dev/null || true)"
    if [[ "$state" != "device" ]]; then
        echo "error: no device in 'device' state (adb get-state: '${state:-none}')." >&2
        echo "       Connect a phone, enable USB debugging, check 'adb devices'." >&2
        exit 2
    fi
    if ! "${ADB[@]}" shell pm path "$PKG" >/dev/null 2>&1; then
        echo "error: $PKG is not installed on the device." >&2
        echo "       Install first, e.g.: adb install -r app-debug.apk" >&2
        exit 2
    fi
}

# One-line device context header; every recorded run needs it.
perf_device_info() {
    local model android release hz
    model="$("${ADB[@]}" shell getprop ro.product.model 2>/dev/null | tr -d '\r')"
    android="$("${ADB[@]}" shell getprop ro.build.version.release 2>/dev/null | tr -d '\r')"
    release="$("${ADB[@]}" shell getprop ro.build.version.sdk 2>/dev/null | tr -d '\r')"
    hz="$("${ADB[@]}" shell dumpsys display 2>/dev/null \
        | grep -m1 -oE 'refreshRate=[0-9.]+' | cut -d= -f2 || true)"
    echo "device: ${model:-unknown}, Android ${android:-?} (API ${release:-?}), refreshRate=${hz:-?} Hz, pkg=$PKG"
    echo "note: record build type/commit/APK bytes and app count with any verdict (docs/PERFORMANCE.md §3)."
}

# Median of integer arguments (prints integer; average of middle two).
perf_median() {
    printf '%s\n' "$@" | sort -n | awk '
        { a[NR] = $1 }
        END {
            if (NR == 0) { print "n/a"; exit }
            if (NR % 2) { print a[(NR + 1) / 2] }
            else { printf "%d\n", (a[NR / 2] + a[NR / 2 + 1]) / 2 }
        }'
}

perf_min() { printf '%s\n' "$@" | sort -n | head -n1; }
perf_max() { printf '%s\n' "$@" | sort -n | tail -n1; }

# Screen size as "W H" (for coordinate taps/swipes; GPUI canvas has no
# view hierarchy to query — see docs/PERFORMANCE.md §2.5).
perf_screen_size() {
    "${ADB[@]}" shell wm size 2>/dev/null | tr -d '\r' \
        | grep -oE '[0-9]+x[0-9]+' | tail -n1 | tr 'x' ' '
}
