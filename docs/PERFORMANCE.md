# rustyhome — performance measurement plan

Date: 2026-12-15. Companion to [PLAN.md](PLAN.md) (budgets, M0 kill
criteria, M3 performance gates), [M0-SPIKE.md](M0-SPIKE.md)
(measurement checklist), [M1-PLAN.md](M1-PLAN.md) (WP2/WP3/WP5
acceptance). Harness: [`scripts/perf/`](../scripts/perf/) (adb shell
scripts, run today) plus a reference Macrobenchmark module in
[`scripts/perf/macrobenchmark/`](../scripts/perf/macrobenchmark/)
(not wired into the build yet — see §7).

Goal: every budget in PLAN.md gets a repeatable measurement, a
pass/fail rule, and an honest statement of what the number does and
does not prove. Numbers recorded without device/build context are
not evidence (M0 verdict passed without per-criterion numbers; this
plan exists so M1/M2/M3 don't repeat that).

## 1. Budgets under test

From PLAN.md M0 kill criteria, carried into M1 exit ("M0 performance
budgets still met with real data") and M3 ("budgets met on reference
devices"):

| # | Journey | Budget | Source |
|---|---------|--------|--------|
| B1 | Cold start, cached | ≤500 ms to interactive; skeleton ≤300 ms | PLAN M0 |
| B2 | Warm Home return | ≤50 ms to first frame | PLAN M0 |
| B3 | Drawer scroll | p95 frame CPU ≤4 ms @120 Hz, ≤6 ms @60 Hz; no warmed frame >16.7 ms | PLAN M0 |
| B4 | Idle PSS | ≤100 MB | PLAN M0 |
| B5 | APK size (arm64) | ≤15 MB, target ≤10 MB, no bundled emoji font | PLAN M0/D6 |
| B6 | Idle rendering | zero scheduled frames when idle | PLAN architecture rules |
| B7 | Search typing | *proposed, not yet owner-ratified:* keystroke→updated results p95 within one frame (≤8.3 ms @120 Hz / ≤16.7 ms @60 Hz) with 300+ apps | derived from M1 WP3 "typing stays within frame budget with 300+ apps" |
| B8 | Drawer-warmed PSS | *proposed:* report-only until first numbers exist; candidate ceiling 130 MB | derived from M1 WP5 |

"Cached" cold start (B1) is defined operationally: process dead
(force-stop), but the APK/.so and icon/layout files already in the
page cache because the app has run at least once since boot. The
first launch after reboot and the first launch after install/update
are different, slower journeys — measure and report them separately,
never average them into B1.

## 2. Validity constraints specific to this app

These shape every method choice below. Read before trusting a tool.

1. **GPUI/wgpu canvas, not HWUI.** rustyhome draws through a
   wgpu/Vulkan surface, not Android's hardware-accelerated view
   pipeline. `dumpsys gfxinfo` frame stats and Macrobenchmark's
   `FrameTimingMetric` are built on HWUI/Choreographer frame
   records; for a native surface they may report zero or near-zero
   frames even while the app is visibly scrolling. Any gfxinfo-based
   run must first pass the sanity check in `frame-stats.sh` (frames
   rendered > 0 during a scroll); if it reports ~0, the run is
   *invalid*, not "perfect". Ground truth for frame pacing is then:
   (a) the in-app diagnostics (frame p95 on the home header /
   diagnostics view), and (b) a Perfetto trace (FrameTimeline /
   SurfaceFlinger present timestamps) for release-gate evidence.
2. **In-app frame p95 is an inter-render delta, not frame CPU.**
   `crates/rustyhome` records time between `render()` calls
   (deltas <100 ms, last 240). At a steady 120 Hz that reads
   ~8.3 ms even if CPU work per frame is 1 ms. It detects jank
   (deltas ≫ refresh interval) but cannot prove B3's "p95 frame
   CPU ≤4 ms". Proving CPU time needs Perfetto slices around the
   render path (future instrumentation, §8) or, as a proxy,
   sustained scroll with zero missed vsyncs at 120 Hz (CPU+GPU
   fits the 8.3 ms interval). State which claim a run supports.
3. **The current CI APK is debuggable.** `android/app/build.gradle.kts`
   debug build type: `isDebuggable = true`, `isJniDebuggable = true`
   (release Rust `.so` inside, `opt-level = "z"`, fat LTO). ART
   runs debuggable apps with reduced optimisation; Macrobenchmark
   refuses/penalises debuggable targets. Budget verdicts require a
   non-debuggable, profileable build (§7 wiring: a `benchmark`
   build type). Debug-APK numbers are for smoke/regression spotting
   only and must be labelled as such. APK size (B5) is the
   exception: it is build-type-insensitive apart from signing block
   and any future R8/resource shrinking.
4. **`am start -W` TotalTime ≠ first GPUI frame.** It measures until
   the activity window is reported displayed, which for a native
   activity can precede the first rendered home frame. Triangulate
   with the logcat line `rustyhome: first frame t=<ms> pss=<KiB>`
   (t = ms since `android_main` entry, so it *excludes* zygote
   fork, class loading and `.so` load before `android_main`).
   Neither number alone is B1; together they bound it. A true
   time-to-full-display needs `reportFullyDrawn()` (or Macrobenchmark
   `StartupTimingMetric` TTID/TTFD once wired) — proposed in §8.
5. **No view hierarchy to drive.** UiAutomator cannot find drawer
   cells, the search field, or buttons by text/id inside the GPUI
   canvas (accessibility tree is best-effort in M1). Automated
   journeys use coordinates/swipes (`input swipe`, `UiDevice.swipe`)
   and key events. Coordinate ratios must be re-checked when header
   layout changes; scripts print what they tapped so a silent
   layout drift is visible in the log.
6. **A 700 ms platform poll exists.** The render loop wakes every
   700 ms to poll platform events and only notifies on change, so
   B6 (zero *frames*) should hold, but idle CPU wakeups are not
   literally zero. `idle-check.sh` measures both frames and CPU so
   the distinction stays visible.
7. **Drawer virtualization landed in 0.3.0** (visible window +
   overscan; search uses a stored `SearchSession`). Any pre-0.3.0
   scroll/search observation is not comparable — record app count
   with every run and re-baseline instead of comparing across it.
   It has still never been measured on a device (see §10).

## 3. Journeys and methods

Two tiers. **Tier A (today):** `scripts/perf/*.sh` over adb — no
build changes, works against the CI debug APK, good enough for
daily-drive regression spotting. **Tier B (M3 gate):**
Macrobenchmark module (§7) on a non-debuggable profileable build —
the numbers that sign off PLAN.md M3. Perfetto is the tie-breaker
when A and B disagree or when B3's CPU claim must be proven.

Common preconditions for any recorded run:

- Release-profile Rust (true for the CI APK) and, for verdicts,
  non-debuggable build; state build type + commit + APK bytes.
- Device: model, Android version, refresh rate actually in effect
  (lock it: `adb shell settings put system peak_refresh_rate 120`
  / `min_refresh_rate`, or the OEM setting; record the value),
  GPU (Adreno/Mali), battery >50 %, not thermally throttled (cool
  device, screen brightness fixed, no other heavy apps), app set
  as default HOME for warm/idle journeys.
- Compilation state settled: launch the app a few times first (or
  `adb shell cmd package compile -m speed-profile dev.rustyhome`
  where supported) so JIT/profile state is the steady state a
  daily driver has, not first-run.
- App count and profile count recorded (drawer/search scale with
  them); layout = owner's real layout, not a fresh seed, for
  verdicts.
- Statistics: ≥10 iterations for start journeys, report median
  (verdict statistic), min and max; a single run is an anecdote.
  Discard iteration 1 of a cold-start series if it is the first
  launch since install/update (page-cache cold) and say so.

### 3.1 Cold start (B1 ≤500 ms cached, skeleton ≤300 ms)

- Tier A: `scripts/perf/cold-start.sh [runs]` — per run:
  `am force-stop dev.rustyhome`, clear logcat, `am start -W -n
  dev.rustyhome/.MainActivity`, parse `TotalTime`, then grep logcat
  for the `first frame t=` line. Report median/min/max for both
  series and PASS/FAIL of median TotalTime vs 500 ms (labelled
  "window displayed", per §2.4).
- Tier B: Macrobenchmark `StartupMode.COLD` +
  `StartupTimingMetric` (TTID; TTFD once `reportFullyDrawn` lands),
  `CompilationMode.Partial()` (baseline-profile-like steady state)
  and one `CompilationMode.None()` series to see JIT cost.
- Skeleton ≤300 ms: only meaningful if a skeleton is ever drawn
  before first full frame; today first frame *is* the home screen,
  so record first-frame t and note skeleton N/A rather than
  inventing a number. Post-reboot and post-install cold starts:
  manual variant (reboot → unlock → launch, 3×), reported
  separately.

### 3.2 Warm Home return (B2 ≤50 ms)

The journey that matters: another app in foreground, press Home
(rustyhome process alive, activity stopped), first home frame.
- Tier A: `scripts/perf/warm-home.sh [runs]` — brings Settings (or
  a named package) to front, then `am start -W` on the already
  running singleTask MainActivity and also sends `KEYCODE_HOME`
  runs; `TotalTime` here is indicative only (window already
  exists). Cross-check by eye/video at 120 Hz: any visible blank
  or stale frame is a fail regardless of the number.
- Tier B: Macrobenchmark `StartupMode.WARM` (activity recreated,
  process alive) and `HOT` (activity alive, brought to front) —
  HOT is the true Home-press analogue; report both, verdict on HOT.
- Fail also if resume needs a tap to redraw (PLAN M0 lifecycle
  criterion) — functional check, not a timing.

### 3.3 Drawer scroll (B3 p95 frame CPU ≤4/≤6 ms, none >16.7 ms)

- Tier A: `scripts/perf/frame-stats.sh [--swipes N]` — resets
  gfxinfo, opens the drawer (coordinate tap on "Apps", printed),
  performs N full-height flings via `input swipe` with alternating
  direction, then dumps `dumpsys gfxinfo dev.rustyhome` summary
  (frames, janky %, percentiles where the Android version prints
  them). Includes the §2.1 sanity check: 0 frames during a visible
  scroll ⇒ INVALID, fall back to in-app p95 (read the header /
  diagnostics after the same flings) and say so in the report.
- Tier B: Macrobenchmark drawer-scroll test with
  `FrameTimingMetric` (same HWUI caveat — verify it captures
  frames on the reference device before trusting it; if it
  doesn't, the test still yields trace files for Perfetto
  analysis) + `MemoryUsageMetric` for drawer PSS (B8).
- Verdict wording: with Tier A/B frame *durations* you may claim
  "no missed vsyncs / p95 frame duration X"; the literal B3 CPU
  claim needs Perfetto render-thread slices (§8). Do not silently
  re-label duration as CPU.
- Conditions: warmed drawer (icons cached — scroll once through
  before measuring; first-scroll icon rasterization is a separate
  cold-drawer observation), real app count (target ≥300 apps or
  state actual), both refresh rates if the device supports them.

### 3.4 Search typing (B7 proposed: within one frame, 300+ apps)

- Tier A: manual + `frame-stats.sh --search "query"` helper path:
  open drawer search, `input text` the query character-paced,
  observe jank/in-app p95; queries must include a diacritics case
  (e.g. `zrodlo` → Źródło, per M1 WP3) and a no-hit query.
  `input text` is not IME composition — Gboard/Samsung keyboard
  composition, suggestions and swipe typing stay manual checks
  (PLAN M0 IME criterion).
- Tier B: Macrobenchmark search test typing via `UiDevice`
  key events with `FrameTimingMetric` (same caveat) — measures
  filter+render per keystroke, not IME quality.
- Host-side complement (CI-able): `rustyhome-core` search is pure
  Rust; a `cargo bench`-style timing over a synthetic 300/1000-app
  index can gate algorithmic regressions in CI. It does not prove
  on-device frame fit. (Not built yet; candidate M2 quality work.)

### 3.5 Idle zero frames + CPU (B6)

- Tier A: `scripts/perf/idle-check.sh [seconds]` (default 60) —
  home screen foreground, untouched: snapshot
  `dumpsys gfxinfo ... framestats` frame count and
  `dumpsys cpuinfo` before/after; PASS = 0 new frames; CPU% for
  `dev.rustyhome` reported alongside (700 ms poll, §2.6).
  Caveat §2.1 applies in reverse: if gfxinfo never sees GPUI
  frames, "0 new" is vacuous — the script warns when the baseline
  count is 0 after a forced scroll, and the fallback evidence is
  CPU ≈ 0 plus in-app frame counter/diagnostics unchanged.
- Tier B: Macrobenchmark `PowerMetric` is overkill; a Perfetto
  trace of 60 s idle (no SurfaceFlinger presents for the layer,
  wakeups enumerated) is the M3-grade evidence, once.

### 3.6 PSS (B4 idle ≤100 MB; B8 drawer report-only)

- Tier A: `scripts/perf/pss.sh [--wait seconds]` —
  `dumpsys meminfo dev.rustyhome`, parse TOTAL PSS (both old and
  new output formats), verdict vs 100 MiB. Run three states and
  label them: idle home (60 s untouched — the B4 state), drawer
  warmed (scrolled end-to-end), after search. Cross-check the
  in-app PSS readout once per device (it reads the same source).
- Tier B: Macrobenchmark `MemoryUsageMetric` in cold-start and
  drawer tests (peak/retained during journey, complements the
  steady-state dumpsys number).
- Note icon-cache budgets (24 MB memory LRU / 48 MB disk, M1 WP5)
  are inside this PSS; a PSS regression hunt starts there and in
  `librustyhome.so` mappings, not in Java heap (there is barely
  any Java).

### 3.7 APK size (B5 ≤15 MB, target ≤10 MB)

- `scripts/perf/apk-size.sh <apk>` — bytes vs budgets, largest
  entries (`unzip -l`), `.so` size called out. Current reference:
  M1 CI debug APK 13,825,911 bytes (under 15 MB, over the 10 MB
  target; `opt-level = "z"` already). Emoji-font or GPUI growth
  shows up here first.
- CI already prints size; §6 proposes turning it into a gate.

## 4. Device matrix

Verdicts need a *reference device* (Adam's daily phone — record
model/Android/refresh/GPU with the first recorded run; M0/M1 docs
don't name it yet) plus coverage of the axes PLAN.md flags:
Adreno vs Mali, 120 Hz vs 60 Hz, OEM home-role behaviour, targetSdk
35/36 insets. Minimum useful matrix:

| Slot | Device class | Why | Journeys |
|------|--------------|-----|----------|
| R1 (reference) | Adam's phone, as-is | daily-drive truth; all budgets judged here first | all |
| R2 | Pixel (Tensor/Mali), 120 Hz, current Android | Mali + AOSP home behaviour, FrameTimeline quality | all |
| R3 | Samsung (One UI), 120 Hz | OEM launcher/keyboard/Private Space variance | cold, warm, scroll, search/IME manual |
| R4 | 60 Hz mid/low-end (any OEM), Android ≤13 if available | B3's 6 ms tier, PSS pressure, minSdk-26-adjacent behaviour | cold, scroll, PSS, idle |
| E1 | Emulator (API 26 + API 35/36 images) | smoke only: installs, starts, no crash, insets | **no budget verdicts** |

One physical device (R1) is enough to start recording; R2–R4 are
"when hardware is available", not blockers. Every recorded run
names its slot; numbers from different slots are never averaged.

## 5. How to run (Tier A, today)

Prereqs: `adb` on PATH, device connected (`adb devices`), rustyhome
installed (`adb install -r app-debug.apk` from the CI artifact, or
local build per M0-SPIKE.md), set as default home for warm/idle
journeys. Scripts need no network, write nothing to the device
beyond launching/stopping the app and sending input, and accept
`--serial <id>` (or `ANDROID_SERIAL`) when several devices are
attached. Package/activity default to `dev.rustyhome` /
`.MainActivity` (override with `RUSTYHOME_PKG`).

```sh
scripts/perf/apk-size.sh android/app/build/outputs/apk/debug/app-debug.apk
scripts/perf/cold-start.sh 10
scripts/perf/warm-home.sh 10
scripts/perf/frame-stats.sh --swipes 10          # drawer scroll
scripts/perf/pss.sh --wait 60                    # idle PSS (B4)
scripts/perf/idle-check.sh 60                    # zero frames (B6)
scripts/perf/run-all.sh <apk>                    # all of the above, one report
```

`run-all.sh` writes a timestamped report under
`scripts/perf/results/` (git-ignored territory — check before
committing; results are evidence, commit them deliberately, e.g.
pasted into a milestone doc, not as raw dumps). Each script exits
non-zero on budget FAIL or invalid measurement, so they compose in
a release checklist.

Recording template (paste into the milestone/PR doc):

```text
rustyhome perf — <date> — commit <sha> — build <debug|benchmark|release> — APK <bytes>
Device R1: <model>, Android <ver>, <Hz> locked, <GPU>, apps <n>, profiles <n>
Cold cached (10×): TotalTime median/min/max <…> ms; first-frame t median <…> ms → B1 PASS/FAIL
Warm Home HOT (10×): median <…> ms → B2 …
Drawer scroll: method <gfxinfo|in-app|perfetto>, p95 <…>, janky <…>% → B3 …
Search typing: query <…>, p95 <…> → B7 …
Idle 60 s: new frames <n>, CPU <…>% → B6 …
PSS idle/drawer/search: <…>/<…>/<…> MiB → B4 …
APK: <bytes> → B5 …
Notes: thermal, compilation state, anything invalid and why.
```

Regression policy: a median regressing >10 % vs the last recorded
run on the same slot/build type, or any budget crossing, blocks
the milestone claim until explained (fix, or owner-accepted with
reason recorded next to the number).

## 6. What CI can and cannot gate

Current CI (`.github/workflows/android.yml`, `core.yml`): privacy
gates, arm64 release `.so`, debug APK build + size *report*,
core fmt/clippy/test. GitHub-hosted runners have no Android device
and no meaningful GPU/refresh/PSS behaviour.

CI **can** gate (propose adding, in order of value):

1. **APK size hard gate** — fail >15 MB, warn >10 MB target
   (`apk-size.sh` logic inline or called from the workflow).
   Also track `librustyhome.so` size separately; it is the APK.
2. **Core algorithmic timing** — host-side search/layout timing
   test with generous thresholds (catches O(n²) accidents, not
   frame fit).
3. **Manifest/permission snapshot** — already gated (exact
   allow-list: two permissions to 0.3.0, three since 0.4.0 added
   `EXPAND_STATUS_BAR` on owner sign-off); keep.
4. Compile of the Macrobenchmark module once wired (§7), so it
   never bit-rots — compile only, no device run.

CI **cannot** gate: cold/warm start, scroll frame times, PSS,
idle frames, IME/TalkBack quality. Emulator runs on hosted runners
would produce numbers with no relationship to R1–R4 (software
rendering, no 120 Hz, host CPU) — a green emulator "perf" job
would be worse than none, because it looks like evidence.
Options if device CI is ever wanted, each an owner decision:
self-hosted runner with a dedicated phone (numbers comparable to
R-slot if same device, thermal/maintenance burden), or a device
lab service (uploads the APK to a third party — weigh against the
privacy posture; the APK contains no user data, but the decision
is Adam's). Until then, Tier A/B runs are a manual release
checklist step, and M3 exit requires the recorded template above
on R1 (+R2/R3 if available).

## 7. Macrobenchmark module (Tier B) — proposal, not yet wired

Reference files live in `scripts/perf/macrobenchmark/` and are
**deliberately not** in `android/settings.gradle.kts`: wiring them
touches `settings.gradle.kts`, `gradle.properties`
(`android.useAndroidX=false` today; benchmark needs AndroidX in
*its* module) and `android/app/build.gradle.kts` (new build type),
which would collide with in-flight M2 build changes. Wire it as
its own change when M2 build work settles, ideally before M3.

Contents: `build.gradle.kts` (`com.android.test` plugin,
`targetProjectPath = ":app"`, benchmark-macro-junit4 +
uiautomator), `AndroidManifest.xml`, and
`RustyhomeBenchmark.kt` with cold/warm/hot startup, drawer scroll,
and search-typing tests using coordinate input (§2.5).

Wiring steps (the future change):

1. Move `scripts/perf/macrobenchmark/` to `android/macrobenchmark/`
   (keep `src/` layout), add `include(":macrobenchmark")` to
   `android/settings.gradle.kts`.
2. `android/gradle.properties`: `android.useAndroidX=true` (app
   itself still declares zero dependencies; verify privacy grep
   gates and APK contents unchanged — AndroidX must not leak into
   `:app`).
3. `android/app/build.gradle.kts`: add a `benchmark` build type —
   `initWith(release)`, `isDebuggable = false`,
   `isProfileable = true` (or `<profileable android:shell="true"/>`
   in a benchmark source-set manifest), `signingConfig` = debug
   signing so it installs over dev builds, `matchingFallbacks`.
   Decide R8: minify off initially (Java layer is tiny; the `.so`
   dominates), revisit if shrinking ever matters.
4. Pin versions at wiring time (benchmark-macro-junit4 1.3.x/1.4.x
   line, uiautomator 2.3.x; verify latest stable then — the
   reference file's versions are placeholders from 2026-12-15).
   AGP is 9.1.0 / Gradle 9.9.2 / compileSdk 35 / minSdk 26 —
   Macrobenchmark needs API 23+, satisfied.
5. Build/install target + test APKs, run on R1:
   `cd android && ./gradlew :macrobenchmark:connectedBenchmarkAndroidTest`
   (task name follows the `benchmark` build type), or run single
   tests from Android Studio. Results JSON + Perfetto traces land
   in the module's `build/outputs/androidTest-results/`.
6. First wiring run must answer the §2.1 question on R1: does
   `FrameTimingMetric` capture GPUI frames? Record the answer
   here; if no, drawer/search tests keep their traces for
   Perfetto analysis and B3 verdicts stay Perfetto/in-app based.
7. Baseline Profiles: low value here (tiny Java/Kotlin surface,
   Rust `.so` unaffected) — skip unless startup traces show ART
   compilation dominating cold start.

## 8. Instrumentation proposals (future, small)

Not built; each makes a budget directly provable instead of
proxied. In value order:

1. `reportFullyDrawn()` after first home frame (+ after drawer
   first frame) → real TTFD for Macrobenchmark and `am start -W`.
2. Perfetto/ATrace slices around render + icon rasterization
   (via `android.os.Trace` from the bridge, or `tracing` →
   Perfetto SDK in Rust) → literal B3 frame-CPU evidence.
3. Diagnostics export: frame ring buffer (already planned, M1 WP7)
   dumpable via a local file/intent for scripts to parse instead
   of eyeballing the header.
4. A `--perf-selftest` style intent extra that opens the drawer
   and auto-scrolls deterministically — removes coordinate-tap
   fragility from Tier A/B scroll journeys. (Must not ship enabled
   in release without owner sign-off; debug/benchmark builds only.)

## 9. Open questions for Adam

1. R1 identity: which phone/Android/refresh rate is the reference?
   (Recorded nowhere yet; needed for the first verdict table.)
2. Ratify B7/B8 proposed budgets, or adjust?
3. Device-lab CI ever, or manual checklist permanently (§6)?
4. Wire Macrobenchmark before M3 gate, or during M2 once build
   changes settle (§7)?

## 10. Status addendum (2026-12-17 M3 increment; updated 2026-12-18)

- Signed 0.2.0 (2026-12-15), 0.3.0 and 0.4.0 (both 2026-12-17)
  and 0.5.0 (2026-12-18) shipped with **no recorded budget
  verdicts**; the owner additionally reports gestures/widgets/
  wallpaper broken on his device, so there is no daily-drive
  device to measure on until [DEVICE-TEST.md](DEVICE-TEST.md)
  passes: no Tier A run, no
  device matrix filled in, B7/B8 still unratified, R1 identity
  still unrecorded. The budgets above are targets, not measured
  results; do not cite them as met.
- A host-side search harness now exists:
  `scripts/perf/search-host.sh` times index build, fresh queries
  and an incremental typing session over 320 synthetic apps
  (deterministic labels/aliases/shortcuts/folders, frequency on)
  via the ignored `perf_search_host_320_apps` test in
  `crates/rustyhome-core/tests/hardening.rs`. Host medians/p95 are
  for spotting algorithmic regressions (§6 item 2, manual for now,
  not a CI gate). They are **not device numbers** and not B7
  evidence; no host figure is recorded here as a budget result.
- The Macrobenchmark module is still not wired into the build (§7);
  wiring it, or explicitly deferring again with a reason, is part of
  the M3 increment ([M3-PLAN.md](M3-PLAN.md) track D checklist).
- Drawer virtualization (M3 track E) is the main perf change in this
  increment: it must be measured before/after on device with a large
  app set against B3/B7, and the numbers recorded with the §5
  template — a code change alone does not close the budget.
- Search extras (M2 WP8) and gestures (WP7) land in this increment;
  B7 typing budget applies with all search extras on, and idle home
  must still schedule zero frames (B6) with widgets placed and
  badges enabled.
- CI still gates only what §6 says it can (privacy gates, build,
  size report). No emulator perf job has been added, deliberately.
- Host harness expanded (inc2 quality track):
  `scripts/perf/host-core.sh` runs the 320-app search harness plus
  new ignored host tests for layout (validate/encode/decode/
  resize/prune/folder-move/place-first-free over ~180 placements),
  search at 1000 apps (+extras, typing session), and icon-cache
  policy (memory cache insert/get/invalidate, `prioritize`, disk
  eviction planning, appfilter parsing), printing median/p95 µs.
  Validity caveats, all of them load-bearing: synthetic data on a
  desktop CPU in release profile; no GPUI rendering, GPU, IME,
  Android binder, icon rasterization, or thermal behaviour is
  measured; medians move with host load/turbo, so only compare
  runs on the same host in the same session, and only to spot
  algorithmic (order-of-magnitude) regressions. These numbers are
  **not** B1–B8 evidence and must never be quoted as device or
  frame-budget results.
