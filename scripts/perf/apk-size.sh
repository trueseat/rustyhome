#!/usr/bin/env bash
# apk-size.sh — APK size budget (B5: <=15 MB, target <=10 MB; PLAN M0/D6)
#
# Usage: scripts/perf/apk-size.sh <path-to.apk>
# No device needed. MB here = MiB (1024*1024), matching how the
# 13,825,911-byte M1 CI artifact reads as ~13.2 MiB.
#
# Exit: 0 = within 15 MiB (target miss is a warning), 1 = over budget.
set -euo pipefail

APK="${1:-}"
if [[ -z "$APK" || ! -f "$APK" ]]; then
    echo "usage: $0 <path-to.apk>" >&2
    exit 2
fi
BUDGET=$((15 * 1024 * 1024))
TARGET=$((10 * 1024 * 1024))

# Portable byte size (GNU stat, BSD stat fallback).
bytes="$(stat -c%s "$APK" 2>/dev/null || stat -f%z "$APK")"
mib="$(awk -v b="$bytes" 'BEGIN { printf "%.2f", b / 1048576 }')"
echo "APK: $APK"
echo "size: $bytes bytes (${mib} MiB); budget <=15 MiB, target <=10 MiB"

if command -v unzip >/dev/null 2>&1; then
    echo "largest entries:"
    unzip -l "$APK" | awk 'NR > 3 && NF >= 4 && $1 ~ /^[0-9]+$/ {print $1, $4}' \
        | sort -rn | head -n 8 \
        | awk '{printf "  %10d  %s\n", $1, $2}'
fi

if [[ "$bytes" -gt "$BUDGET" ]]; then
    echo "FAIL B5 (${mib} MiB > 15 MiB)"
    exit 1
fi
if [[ "$bytes" -gt "$TARGET" ]]; then
    echo "PASS B5, target missed (${mib} MiB > 10 MiB target; emoji/GPUI growth watch)"
else
    echo "PASS B5 incl. target (${mib} MiB <= 10 MiB)"
fi
