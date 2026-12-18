#!/usr/bin/env bash
# search-host.sh — host-side search timing over 320 synthetic apps.
#
# Runs the ignored perf test in crates/rustyhome-core/tests/hardening.rs
# (deterministic synthetic labels/aliases/shortcuts/folders, frequency
# on) in release mode and prints median/p95 microseconds per operation:
# index build, fresh queries (1-char, prefix, multi-token, no-match,
# unified extras), and an incremental typing session.
#
# For the wider layout/search/icon-cache harness see host-core.sh
# in this directory (a superset of this script).
#
# These are HOST numbers for spotting algorithmic regressions only.
# They are not device numbers, say nothing about frame fit, and are
# not evidence for the PERFORMANCE.md B7 budget — that still needs a
# recorded device run (§5 template).
set -euo pipefail
cd "$(dirname "$0")/../.."
echo "rustyhome host search perf — $(date -Is) — commit $(git rev-parse --short HEAD 2>/dev/null || echo unknown)"
echo "host: $(uname -srm); synthetic apps: 320 (+40 shortcuts, 20 folders)"
cargo test --release -p rustyhome-core --test hardening perf_search_host_320_apps \
  -- --ignored --exact --nocapture 2>&1 | grep -E '^perf |test result'
