# Macrobenchmark module — reference only, NOT wired

These files are the Tier B harness proposed in
[docs/PERFORMANCE.md](../../../docs/PERFORMANCE.md) §7. They are
deliberately **not** included in `android/settings.gradle.kts` and
nothing here is compiled: wiring touches `settings.gradle.kts`,
`android/gradle.properties` (`android.useAndroidX=false` today) and
`android/app/build.gradle.kts` (new `benchmark` build type), which
would collide with in-flight M2 build changes.

## Wiring checklist (future change, before M3 gate)

1. Move this directory to `android/macrobenchmark/` (keep `src/`
   layout); add `include(":macrobenchmark")` to
   `android/settings.gradle.kts`.
2. `android/gradle.properties`: `android.useAndroidX=true`. The app
   module still declares zero dependencies — verify APK contents and
   privacy gates are unchanged (AndroidX must not leak into `:app`).
3. `android/app/build.gradle.kts`: add a `benchmark` build type:
   `initWith(getByName("release"))`, `isDebuggable = false`,
   `isProfileable = true`, debug signing config (installs over dev
   builds), `matchingFallbacks += listOf("release")`. Minify off
   initially (Java layer is tiny; `librustyhome.so` dominates).
   Macrobenchmark refuses debuggable targets, so the current CI
   debug APK cannot produce budget verdicts (PERFORMANCE.md §2.3).
4. Pin dependency versions at wiring time; the versions in
   `build.gradle.kts` are placeholders from 2026-12-15 — check the
   latest stable `androidx.benchmark` 1.3.x/1.4.x and
   `androidx.test.uiautomator` 2.3.x then. Context: AGP 9.1.0,
   Gradle 9.9.2, compileSdk/targetSdk 35, minSdk 26 (Macrobenchmark
   needs API 23+).
5. Run on the reference device:
   `cd android && ./gradlew :macrobenchmark:connectedBenchmarkAndroidTest`
   Results JSON + Perfetto traces land in
   `android/macrobenchmark/build/outputs/androidTest-results/`.
6. First run must answer: does `FrameTimingMetric` capture GPUI/wgpu
   frames on this device, or only HWUI frames (PERFORMANCE.md §2.1)?
   Record the answer in PERFORMANCE.md. If it captures nothing, the
   scroll/search tests still produce traces for Perfetto analysis,
   and B3 verdicts stay Perfetto/in-app based.
7. Baseline Profiles: skipped on purpose (tiny Java surface, Rust
   `.so` unaffected) unless startup traces prove otherwise.

## Tests in RustyhomeBenchmark.kt

- `coldStartup` / `warmStartup` / `hotStartup` — B1/B2 via
  `StartupTimingMetric` (TTID; TTFD needs `reportFullyDrawn()`,
  PERFORMANCE.md §8).
- `drawerScroll` — B3/B8 via `FrameTimingMetric` +
  `MemoryUsageMetric`, coordinate flings (GPUI canvas has no view
  hierarchy for UiAutomator to find; ratios mirror
  `../frame-stats.sh` and must be re-checked if the header moves).
- `searchTyping` — B7 smoke, key events per character.
