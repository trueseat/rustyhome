#!/usr/bin/env bash
# host-core.sh — host-side core timing: layout, search, icon cache.
#
# Superset of search-host.sh. Runs the ignored perf tests in
# crates/rustyhome-core/tests/hardening.rs (search over 320
# synthetic apps) and crates/rustyhome-core/tests/inc2_quality.rs
# (layout validate/encode/decode/resize/prune/folder-move over ~180
# placements; search build/query/session over 1000 apps + extras;
# memory icon-cache insert/get/invalidate, request prioritisation,
# disk-eviction planning, appfilter parsing) in release mode and
# prints median/p95 microseconds per operation.
#
# Validity caveats (docs/PERFORMANCE.md §10): synthetic data on a
# desktop CPU; no GPUI rendering, GPU, IME, Android binder, icon
# rasterization or thermal behaviour is measured; medians move with
# host load/turbo, so only compare runs on the same host in the
# same session, and only to spot algorithmic regressions. These are
# HOST numbers: not device numbers, not frame-fit evidence, and not
# evidence for any PERFORMANCE.md budget (B1-B8 still need a
# recorded device run, §5 template).
set -euo pipefail
cd "$(dirname "$0")/../.."
echo "rustyhome host core perf — $(date -Is) — commit $(git rev-parse --short HEAD 2>/dev/null || echo unknown)"
echo "host: $(uname -srm); synthetic: 320/1000 apps, ~180 placements, 500 icon keys"
cargo test --release -p rustyhome-core --test hardening perf_search_host_320_apps \
  -- --ignored --exact --nocapture 2>&1 | grep -E '^perf |test result'
cargo test --release -p rustyhome-core --test inc2_quality perf_ \
  -- --ignored --nocapture 2>&1 | grep -E '^perf |test result'
