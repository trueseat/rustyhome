# rustyhome — build plan

Date: 2026-12-14. Companion to [RESEARCH.md](RESEARCH.md). No app code
exists yet; this plan starts with a spike and a decision gate, because
the research splits on the UI path (see D1).

Product: Android launcher, super fast/efficient, standard launcher
features, no telemetry/reporting/ads/internet/log scraping (no
`INTERNET` permission, ever).

## Decisions (recommended defaults; owner rules by exception)

### D1. UI path — RESOLVED 2026-12-14: GPUI is a hard requirement

Owner decision (2026-12-14): GPUI is a hard requirement. M0 spikes the
GPUI track only; the Compose track below is not built. GPUI risks
(IME/TalkBack/insets maturity, widget overlay sync, pre-1.0 churn,
APK size) are accepted explicitly. Kill criteria still apply as
measurements to report honestly, not as an automatic track switch.

- **Option GPUI:** vendored/pinned gpui-mobile (itsbalamurali main,
  Apache-2.0 election) on official `gpui =0.3.0` (PR #107 or its merge
  commit), `default-features = false`, stripped, behind our own
  `rustyhome-platform` crate. Honours the owner's GPUI vision.
  Est. 8–14 person-weeks to M1. Risks: IME/TalkBack/insets maturity,
  widget overlay sync, GPUI pre-1.0 churn, APK size/emoji.
- **Option Compose:** Rust core (model/search/icon-pack parsing/
  backup) + Kotlin/Jetpack Compose UI + native host. Research
  recommendation for fastest complete/trustworthy launcher.
  Est. 6–10 person-weeks to M1. Fallback if Rust core doesn't pay
  rent: fully native Kotlin (deletion, not rewrite).
- **Recommendation:** M0 spikes both on the same device(s) with the
  same measurements and kill criteria; owner decides at the M0 gate
  with evidence. If "built on GPUI" is a hard requirement, skip the
  Compose track and accept GPUI risks explicitly. If GPUI spike fails
  any kill criterion, Compose becomes primary without re-litigation.
- Rejected: own GPUI platform layer (18–32 pw, two projects) unless
  the port itself becomes a goal; Launcher3 fork (unauditable,
  yearly rebase); Dioxus/WebView; Makepad (no TalkBack path); egui
  (tool UI). Slint is the reserve Rust-UI option if GPUI fails but
  Rust UI remains mandatory.

### D2. If GPUI: vendoring conditions (non-negotiable)

Pin exact revs (`gpui =0.3.0`, renderer, gpui-mobile rev,
accesskit_android, Rust toolchain, NDK); vendor into workspace and
delete example/iOS/components/unused packages; `default-features =
false`; own manifest (no INTERNET), own host activity, cherry-picked
Java only; gate/patch logcat logging init; CI gates: merged-manifest
permission allow-list, `cargo audit`/`cargo deny`, network/telemetry
grep gate, APK contents review. Updates by deliberate re-vendor with
diff review only. Platform crate is the only place naming
`gpui_mobile`/JNI types (exit strategy). Audit budget 8–13
person-days before first release build.

### D3. Distribution and signing

GitHub-first, per-ABI APKs (arm64 primary) + universal fallback +
`SHA256SUMS.txt`, cert fingerprint published and pinned in repo.
**New signing key dedicated to rustyhome**, keystore in GitHub
Actions secrets (owner's vpnsmgr pattern), backed up in password
manager + offline copy. No in-app updater (no INTERNET); F-Droid/
Obtainium metadata considered at M3. Evaluate Android developer
verification registration before 2027 global rollout.

### D4. Package visibility

Default: **no `QUERY_ALL_PACKAGES`**; `LauncherApps` + narrow
`<queries>`. M0/M1 device test must confirm drawer/profiles/widgets/
icon packs complete without it. If incomplete, owner decision with
documented justification; CI manifest snapshot either way.

### D5. Backup/privacy defaults

`allowBackup="false"`, cloud backup excluded; D2D transfer excluded
by default (owner may enable). Manual export/import (versioned ZIP
via SAF) is a core feature, not an extra. Badges off by default,
count-only, in-memory. Search/launch history local, clearable,
opt-in for frequency ranking. Local bounded logs, user-export only.

### D6. Scope defaults

- Min API 26, arm64-v8a primary (armeabi-v7a/x86_64 best-effort).
- Widgets, badges, shortcuts, folders, icon packs, gestures,
  Private Space/work profile: in scope for "standard completeness"
  (M2), not M1.
- Colour emoji: no 10.6 MB bundled font by default; decide after M0
  size measurements (subset/monochrome/system/none).
- GPUI Kit: not used. Raw GPUI + own components if GPUI path.
- Licence for rustyhome itself: owner decision before first release
  (Apache-2.0 election for gpui-mobile is compatible with most
  choices; Slint path would force GPLv3 or attribution).

## Open questions for owner

1. ~~Is GPUI a hard requirement?~~ Resolved 2026-12-14: yes, GPUI
   track only (D1).
2. Widgets in v1, or can v1 ship without and add in v1.1? (Widgets
   are the strongest argument against canvas UI.)
3. TalkBack/accessibility: release-blocking or best-effort v1?
4. Test devices available: which phones (Pixel/Samsung/other,
   Adreno/Mali, refresh rates, Android versions)? M0 needs real
   hardware; emulator evidence is not enough.
5. Licence and public/private: repo is private now; public at M1,
   M3, or stays private?
6. D2D backup transfer on or off (D5)?

## Milestones

Sizes are estimates for one experienced developer, GPUI path /
Compose path where they differ.

### M0 — Spike and decision gate (est. 2–4 weeks)

Scope: throwaway-but-measured prototypes, no feature polish.

GPUI track:
- Vendored gpui-mobile pinned rev (PR #107 head or merge), official
  gpui 0.3.0, `default-features = false`, own manifest/activity,
  arm64 release APK.
- Full-screen home activity: icon grid (real installed apps via
  LauncherApps JNI), drawer scroll with momentum, search field with
  IME, tap-to-launch, long-press menu stub.
- Widget overlay proof: one real `AppWidgetHostView` positioned over
  the GPUI surface through page swipe + drawer open.
- Wallpaper transparency test (`FLAG_SHOW_WALLPAPER` + alpha surface).

Compose track (unless owner makes GPUI hard requirement):
- Same grid/drawer/search/launch surface in Compose + Rust core stub
  for search; widget via `AndroidView`.

Measurements on real device(s), both tracks: cold start to
interactive, warm Home return first frame, drawer scroll p95/p99
frame CPU, resident PSS idle/drawer, release APK size, idle CPU
(zero scheduled frames), battery sanity.

Pass/fail (kill criteria for GPUI track; any fail = Compose primary
unless owner overrides knowingly):
- Cold start ≤500 ms cached / skeleton ≤300 ms; warm Home ≤50 ms.
- Drawer scroll p95 frame CPU ≤4 ms @120 Hz (or ≤6 ms @60 Hz),
  no warmed frame >16.7 ms.
- Idle PSS ≤100 MB; arm64 APK ≤15 MB (target ≤10 MB) without emoji
  font; emoji strategy costed explicitly.
- Home → resume redraws without tap; activity recreation (locale/
  density/font-scale, Don't-keep-activities) recovers; rotation +
  split-screen resize correct; dark mode cold start + toggle.
- Insets correct at targetSdk 35 and 36, gesture + 3-button nav.
- Gboard + Samsung keyboard: composition, suggestions, swipe typing
  in search usable.
- TalkBack traverses grid/drawer and activates an app;
  `uiautomator dump` shows sane tree/bounds.
- Widget overlay stays glued during swipe/drawer, taps work,
  long-press arbitration doesn't break widget buttons.
- Wallpaper visible behind home (or owner accepts drawn wallpaper).
- Package enumeration complete without `QUERY_ALL_PACKAGES` (D4 test).

Exit: written M0 report with numbers, D1 decided, D4 answered,
emoji/size strategy chosen. Spike code either becomes M1 skeleton
(platform crate boundary kept) or is discarded deliberately.

Risks: PR #107 not merged/stable; IME/TalkBack quality; targetSdk 36
insets; Mali vs Adreno variance; no suitable test device.

### M1 — Minimal usable launcher (est. GPUI 6–10 pw / Compose 4–7 pw after M0)

Scope: installable, settable as default home, daily-drivable for the
owner.
- Home screens: grid, dock, paging, drag & drop, folders, remove/
  uninstall/app-info actions, layout persistence (versioned model in
  Rust core).
- App drawer: virtualized grid/list, fast incremental on-device
  search, package/profile change updates live.
- Launch with source-bounds animation; shortcuts long-press menu
  (read + launch; pinning confirmation in M2).
- Adaptive/themed icons with raster cache (memory+disk, invalidation),
  labels, work-profile badging/tab basics.
- Wallpaper transparency + offsets; gestures (swipe up drawer, swipe
  down notifications); settings screen; onboarding + ROLE_HOME request.
- Privacy gates in CI from day one: manifest allow-list (no INTERNET),
  dependency audit, size report. Local diagnostics (frame ring buffer).
- Debug/release CI builds; signing key created (D3) before first
  shared APK.

Exit criteria: owner uses it as default launcher for a week; M0
performance budgets still met with real data; no crash in normal use;
layout survives reboot/update/process death; TalkBack basic traversal
works (if D-question 3 says blocking).

Risks: drag-and-drop/folder UX polish sink; icon cache correctness
across profiles/icon changes; OEM home-role quirks.

### M2 — Standard feature completeness (est. 6–10 pw)

Status: started 2026-12-15; WP1–WP5 landed, WP6 partial, WP7/WP8/WP9
in progress (carried into the M3 increment). Signed 0.2.0 shipped
2026-12-15 before the M2 exit criteria below were signed off item by
item — that sign-off, and the recorded device-test checklist, are
still open. Implementation plan, work packages, permissions table,
and status checklist: [M2-PLAN.md](M2-PLAN.md).

Scope: parity checklist vs Google/Nova-class launchers.
- Widgets: picker, bind/configure flow, resize, page placement,
  overlay sync hardening, pin-widget requests.
- Shortcuts: pinning, pin-shortcut confirmation activity, dynamic/
  manifest/pinned handling, graceful non-default degradation.
- Badges: opt-in count-only NotificationListenerService, channel
  respect, profile-keyed, dot/number setting.
- Icon packs: ADW `appfilter.xml` discovery/mapping, per-icon
  overrides, shape/themed-icon options.
- Profiles: work tab/pause, **Private Space locked/unlocked/hidden**
  with no search/badge/export leakage, clone profiles where exposed.
- Gestures/custom actions, `GestureNavContract` close animation
  behind toggle, predictive back polish.
- Search extras: shortcut search, aliases, local frequency (opt-in).
- Backup/export/import v1 (ZIP/SAF, atomic apply, undo, widget
  rebind flow).

Exit criteria: feature checklist signed off item by item on Pixel +
Samsung (or available OEMs); widget bind/configure/resize works with
a representative widget set; Private Space states verified; export →
wipe → import restores layout (widgets rebind prompts acceptable).

Risks: widget long tail; OEM Private Space/clone variance;
notification-listener policy/UX trust; icon-pack malformed resources.

### M3 — Polish and release (est. 4–7 pw)

Status: increment started 2026-12-17 — carried-over M2 WP7/WP8/WP9
plus drawer virtualization, accessibility follow-through, widget
drag handles, and docs/release/perf hardening, targeting a 0.3.0
draft. Tracks and status checklist: [M3-PLAN.md](M3-PLAN.md). The
v1.0.0 exit criteria below are not met by this increment alone.

Scope: shippable v1.
- Performance gates in CI/release checklist: Macrobenchmark journeys
  (cold/warm start, drawer scroll, search), frame budgets, PSS/APK
  budgets, idle-zero-frames check; pipeline cache persistence.
- Accessibility audit: TalkBack full task completion, font scale,
  contrast/themed icons, reduced motion.
- Release engineering: tag → per-ABI signed APKs + universal +
  SHA256SUMS, cert fingerprint verification, reproducible unsigned
  build check, release notes template, F-Droid/Obtainium metadata
  decision, developer-verification registration decision.
- Docs: README install/verify instructions, privacy page (permissions
  table, no-internet proof, log policy), backup format spec.
- Hardening: malformed icon packs/backups/widgets fuzz-ish tests,
  low-memory/trim behaviour, process-death recovery, update-in-place
  test from previous release.

Exit criteria: v1.0.0 GitHub release with verified assets; budgets
met on reference devices; owner + at least one external tester daily-
driving; signing-key backup confirmed in two places.

Risks: Play-policy drift if Play pursued later; Android 16/17
behaviour changes; GPUI minor-release migration landing mid-polish
(pin and defer).

## Architecture (either UI path)

```text
Kotlin host (thin)                Rust
┌───────────────────────┐  JNI   ┌──────────────────────────────┐
│ MainActivity (HOME)   │◄──────►│ rustyhome-platform (GPUI) or │
│ LauncherApps bridge   │ coarse │ rustyhome-core (model,       │
│ Widget host layer     │ batches│  search, layout, backup,     │
│ Notification listener │ events │  icon-pack parsing, cache    │
│ SAF import/export     │        │  policy)                     │
└───────────────────────┘        │ UI: GPUI views / Compose*    │
                                 └──────────────────────────────┘
* Compose UI lives in Kotlin; Rust core boundary via UniFFI/hand JNI.
```

Rules: identity = component + profile; never JNI per frame/icon;
icon rasterization off render thread, cached by full variant key;
event-driven everything (no polling); render-on-demand (idle = zero
frames); layout/settings local files only; export is the only way
data leaves, user-initiated.

## What we are not building

No telemetry/analytics/crash SDKs, no ads, no internet/update check,
no web search/Discover feed, no AccessibilityService gestures, no
overlay windows, no usage-stats requirement, no account/sync, no
Launcher3 fork, no GPL code copying (Zdroid is read-for-lessons only).
