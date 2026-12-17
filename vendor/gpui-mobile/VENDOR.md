# Vendored gpui-mobile — provenance, strip list, patches, audit

Per docs/PLAN.md D2 (vendoring conditions). Updates only by deliberate
re-vendor with diff review.

## Upstream

- Repo: https://github.com/itsbalamurali/gpui-mobile
- Pinned rev: `c52f6f98aeda8b14796acafe627d13b7597af071`
  (PR #107 head, "deps: move from gpui-pre to official gpui 0.3.0",
  on top of main `391d8b5`)
- Licence: upstream tri-licence GPL-3.0-or-later OR AGPL-3.0-or-later
  OR **Apache-2.0 — we elect Apache-2.0**; `LICENSE-APACHE` kept.
- Dependencies pinned as upstream: `gpui =0.3.0`,
  `gpui_renderer_wgpu =0.3.0`, `accesskit_android =0.7.5`
  (embedded-dex), `jni 0.22`, `ndk 0.9`, `android-activity 0.6.1`,
  `android_logger 0.15`.

## Kept

- `src/android/*.rs` (Android platform core), `src/lib.rs`,
  `src/fling_guard.rs`, `src/frame_demand.rs`, `src/frame_pacer.rs`,
  `src/momentum.rs`, `src/platform_view.rs`, `src/target_platform.rs`
- Java: only `src/android/java/dev/gpui/mobile/GpuiInputActivity.java`
  (IME InputConnection + accessibility host). It references no other
  vendored Java class.
- ~12.5k LOC total (Rust + Java).

## Deleted (strip list)

- `example/` (incl. 10.6 MB NotoColorEmoji.ttf), `screenshots/`
- `src/ios/` — no iOS target
- `src/packages/` — all 30 feature packages (webview, camera,
  contacts, location, notifications, …); `default-features = false`
  and the feature list itself removed from Cargo.toml
- `src/components/` — glass/material component sets (GPUI Kit not used)
- Java: `GpuiActivity`, `GpuiPathPicker`, `GpuiPickerActivity`,
  `GpuiPlatformView` (splash/file-picker/platform-view helpers).
  Rust lookups of `GpuiPathPicker`/`GpuiPlatformView` remain in
  `document_picker.rs`/`platform_view.rs` but only run if GPUI file
  prompts / platform views are used — rustyhome uses neither; absent
  class = error path, verified by reading the call sites.
- `PACKAGES-TO-IMPL.md`, `TODO.md`, iOS deps in Cargo.toml

## Local patches

1. `src/lib.rs`: removed `components`/`packages`/`ios` module
   declarations and iOS cfg branches.
2. `src/android/platform.rs`: removed `clipboard` feature cfg blocks
   (in-process clipboard fallback remains); removed logger
   self-initialisation call — the host app inits `android_logger`
   with its own tag/level (PLAN D2 logcat gate).
3. `src/android/jni.rs`: removed `deeplink` cfg block and the
   `media_session` JNI entry points.
4. `Cargo.toml`: rewritten (see file header); crate name/lib name
   unchanged (`gpui-mobile` / `gpui_mobile`).
5. Wallpaper transparency (device feedback, 2026-12-17): both
   window-creation paths passed `transparent=false`, so the wgpu
   surface got `CompositeAlphaMode::Opaque` and the wallpaper never
   showed despite `windowShowWallpaper`/`FLAG_SHOW_WALLPAPER`.
   `src/android/host.rs` (`on_surface_created`) and
   `src/android/jni.rs` (deferred `InitWindow`) now pass `true`.
   `src/android/window.rs`: `background_appearance()` reports the
   renderer's real transparent state (was hard-coded `Opaque`) and
   `set_background_appearance()` toggles `set_transparent()` (was a
   no-op; Blurred/Mica map to plain transparency). The renderer
   already clears to `wgpu::Color::TRANSPARENT`; the app side also
   sets the NativeActivity `SurfaceView` holder + window format to
   `PixelFormat.TRANSLUCENT` (MainActivity) so SurfaceFlinger
   composites the alpha instead of an opaque layer. Note GPUI calls
   `set_background_appearance(options.window_background)` at window
   open, so the app must pass `WindowBackgroundAppearance::Transparent`
   in `WindowOptions` or it toggles transparency back off.

## Spike-level audit (2026-12-14)

Method: source grep over the vendored tree, file inventory, call-site
reading. This is not the full 8–13 person-day pre-release audit.

- Network/telemetry/ads/analytics/crash/update-check grep
  (`reqwest|hyper|TcpStream|UdpSocket|analytics|telemetry|
  crashlytics|sentry|firebase|advert|INTERNET|https?://`):
  **no hits** in vendored `src/` or `Cargo.toml`.
- No `build.rs`, no embedded binaries/fonts/dex in the vendored tree,
  no library manifest (cannot inject permissions).
- `unsafe`: 77 occurrences in vendored Rust (JNI/NDK boundary,
  expected; not individually audited yet).
- CI gates enforce the above on every push: manifest permission
  allow-list (empty) + network/telemetry grep
  (`.github/workflows/android.yml`).

## Unverified / known unknowns

- `accesskit_android` `embedded-dex`: a prebuilt dex inside that
  crates.io dependency (TalkBack bridge). Provenance not audited;
  it is the only binary blob in the dependency graph we know of.
- Transitive dependency graph (`cargo audit`/`cargo deny`) not yet
  run — add before first release build (PLAN D2).
- Runtime behaviour (IME composition, TalkBack tree, insets,
  lifecycle, wallpaper alpha) unverified until device testing —
  see docs/M0-SPIKE.md.
- Upstream PR #107 was still open at pin time; rev may be
  force-pushed upstream. Our copy is the source of truth now.
