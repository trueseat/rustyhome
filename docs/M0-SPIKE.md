# M0 spike — GPUI track only

Date: 2026-12-14. Owner decision D1: GPUI is a hard requirement;
no Compose track. This spike is throwaway-quality but measured.
Kill criteria from [PLAN.md](PLAN.md) M0 still apply as the numbers
to report honestly.

## What was built

- `vendor/gpui-mobile/` — gpui-mobile PR #107 head
  `c52f6f98aeda8b14796acafe627d13b7597af071` (official `gpui =0.3.0`),
  stripped to the Android platform core, Apache-2.0 election,
  `default-features = false`, logger self-init removed. See
  `vendor/gpui-mobile/VENDOR.md` for strip list, patches, audit.
- `crates/rustyhome-platform/` — only crate naming `gpui_mobile`/JNI
  (D2 exit boundary): app enumeration/launch/HOME-role/PSS/safe-area
  over a Java bridge, keyboard + text-input forwarding, entry point.
- `crates/rustyhome/` — GPUI home activity: grid of real installed
  apps (icons + labels via LauncherApps, all profiles), momentum
  scroll, tap to launch, long-press stub (status line), IME search
  field filtering the grid, translucent background over wallpaper,
  on-screen stats (app count, load ms, first-frame ms, frame p95,
  PSS, HOME-role state) and the same in logcat (tag `rustyhome`,
  local only).
- `android/` — Gradle host: own `MainActivity` extending vendored
  `GpuiInputActivity`, `LauncherBridge.java` (LauncherApps list/launch,
  RoleManager HOME request, PSS), manifest with HOME/DEFAULT/LAUNCHER
  intent, `FLAG_SHOW_WALLPAPER`, narrow `<queries>`, **zero
  permissions** (no INTERNET, no QUERY_ALL_PACKAGES), allowBackup=false.
  No AndroidX, no other dependencies.
- `.github/workflows/android.yml` — CI: privacy gates (manifest
  permission allow-list = empty, network/telemetry grep), cargo-ndk
  arm64-v8a release `.so`, Gradle debug APK (installable, release
  Rust inside), APK size + permissions report, artifact upload.

Not in spike (M0 plan items deferred, need device iteration):
widget overlay proof, TalkBack traversal verification, insets at
targetSdk 36, Samsung keyboard, rotation/split-screen checks.

## CI status

Green (2026-12-14): workflow pushed after the `gh` token gained the
`workflow` scope (`589a6cf`, plus two CI fixes: explicit SDK
packages `33cef14`, vendored Java sourceDir path `82ad9e2`).
Run https://github.com/trueseat/rustyhome/actions/runs/49401030768
succeeded; artifact `rustyhome-m0-debug-apk`, `app-debug.apk`
13,569,803 bytes, privacy gates passed.

Local build verified instead (2026-12-14, Rust 1.100.1, NDK r27,
JDK 21, SDK 35): cargo-ndk release build green; `librustyhome.so`
12.7 MB after opt-level=z + fat LTO + panic=abort (16 MB at
opt-level=3 — size/perf trade-off to revisit with device numbers);
Java compiles against android.jar; manual aapt2/d8/zipalign/
apksigner assembly produced an installable debug APK of
12,735,158 bytes with **zero permissions** (`aapt2 dump permissions`
empty). Gradle itself could not run on the build machine (daemon
localhost connection intercepted by the sandbox egress proxy), so
the Gradle/AGP path is verified only once CI runs.

## Install on your phone

Option A — CI artifact:
1. Open the Actions run → artifact `rustyhome-m0-debug-apk` → unzip.
2. `adb install -r app-debug.apk` (or copy to phone and tap; allow
   install from that source).
3. Launch "rustyhome" from your current launcher, or tap
   "Set as default home app" inside it and confirm the HOME role.
   To revert: Settings → Apps → Default apps → Home app.

Option B — local build (Rust 1.100+, NDK r27, JDK 21, SDK 35):
```sh
rustup target add aarch64-linux-android
cargo install cargo-ndk
cargo ndk -t arm64-v8a --platform 26 \
  -o android/app/src/main/jniLibs build --release -p rustyhome
cd android && ./gradlew assembleDebug
adb install -r app/build/outputs/apk/debug/app-debug.apk
```

## Measurement checklist (real device, vs kill criteria)

Record device model, Android version, refresh rate, GPU. Stats are
on screen (top line) and in logcat: `adb logcat -s rustyhome`.

1. **Cold start** (kill criteria ≤500 ms cached): force-stop, launch,
   note "first frame" ms; repeat 5×, also after reboot. Compare
   skeleton appearance time by eye/video if first frame >500 ms.
2. **Warm Home return** (≤50 ms): set as default home, open an app,
   press Home, note responsiveness; logcat frame lines.
3. **Drawer scroll** (p95 frame ≤4 ms @120 Hz / ≤6 ms @60 Hz, no
   warmed frame >16.7 ms): fling the grid repeatedly for ~30 s,
   read frame p95 on screen / logcat every-120-frames line. Note:
   spike p95 is render-callback delta, not GPU frame CPU — treat as
   a proxy, flag jank by eye.
4. **Idle PSS** (≤100 MB): leave on home screen 1 min, read PSS on
   screen; cross-check `adb shell dumpsys meminfo dev.rustyhome`.
5. **APK size** (≤15 MB, target ≤10 MB): CI artifact size.
6. **Wallpaper**: is the wallpaper visible behind the translucent
   grid, or opaque? Screenshot.
7. **IME search**: tap search, type with Gboard (composition,
   suggestions, swipe), backspace, filter correctness, keyboard
   hide/show, grid resize.
8. **Launch**: tap several apps incl. work-profile if present;
   long-press shows stub status, does not launch; scrolling does
   not accidentally launch.
9. **Enumeration completeness without QUERY_ALL_PACKAGES** (D4):
   count vs current launcher drawer; missing apps?
10. **Lifecycle**: Home → resume redraws without tap; rotation;
    split-screen; dark-mode toggle; Don't-keep-activities;
    process death (`adb shell am kill dev.rustyhome`) then Home.
11. **Insets**: status/nav bar overlap, gesture vs 3-button nav.
12. **TalkBack**: enable, traverse grid, activate an app;
    `adb shell uiautomator dump` sanity.

## Unverified without a device

Everything runtime: IME composition quality, TalkBack tree, insets,
wallpaper alpha (wgpu surface may be opaque), momentum feel, frame
pacing on Adreno vs Mali, HOME-role flow on your OEM skin, package
enumeration completeness, cold/warm timings, PSS. CI proves only
that it compiles and packages with zero permissions.

## Owner device verdict (2026-12-15)

Adam installed the M0 debug APK on his phone and reported:
"Rustyhome works continue with rebuild the fully functional launcher."
Verdict: **pass** — proceed to M1 on the GPUI track. Per-criterion
numbers (cold start, scroll p95, PSS, IME, TalkBack, enumeration)
were not recorded individually; M1 keeps the on-screen diagnostics
so they can be captured during daily-driving. `m1-prep` merged to
main on this verdict.
