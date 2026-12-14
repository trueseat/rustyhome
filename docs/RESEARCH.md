# rustyhome — research

Date: 2026-12-14. Desk research only: sources read, repos cloned and
grepped, **nothing built or run on a device**. Claims about runtime
behaviour are other projects' evidence or code reading, and are marked
as such. Estimates are labelled estimates.

Vision (owner): Android launcher on GPUI, super fast and efficient, all
standard launcher functionality, no telemetry, no reporting, no ads, no
internet connection, no log scraping.

## 1. Headline findings

1. **Upstream GPUI has no Android backend.** GPUI went standalone
   2026-12-09 (Apache-2.0, `gpui 0.3.0` on crates.io); platform matrix
   is macOS/Windows/Linux/WASM + experimental iOS. Android is entirely
   community platform layers implementing `gpui::Platform`.
   ([announcement coverage](https://alphasignal.ai/news/zed-spins-off-gpui-0-3-0-as-a-standalone-open-source-rust-ui-framework),
   [zed-industries/gpui](https://github.com/zed-industries/gpui), read 2026-12-14)
2. **The crates.io packages are a trap.** `gpui-mobile 0.1.0`
   (2026-03-03) is an empty name placeholder (only a momentum module).
   `gpui-pre-mobile 0.1.0` (2026-09-15, Longbridge fork) is a stale
   September snapshot pinned to `gpui-pre =0.3.5`, with known
   black-screen-after-resume, no TalkBack, partial IME/insets.
   ([docs.rs gpui-mobile](https://docs.rs/gpui-mobile/latest/gpui_mobile/),
   [kopuz spike report 2026-11-15](https://git.pari.ng/mirrors/kopuz/src/commit/611c4da1ca3645543acb7b174950d1f7096ffc76/spikes/gpui-mobile/docs/REPORT.md))
3. **The living code is `itsbalamurali/gpui-mobile` main** (git only, no
   releases/tags; 2026-12-10 head `391d8b5`), currently on
   `gpui-pre =0.3.12`, with open PR #107 moving it to official
   `gpui =0.3.0` + `gpui_renderer_wgpu =0.3.0`. That PR is the single
   most important thing to watch/adopt.
   ([repo](https://github.com/itsbalamurali/gpui-mobile), gh metadata 2026-12-14)
4. **Widgets force a hybrid UI regardless of renderer.** Widgets are
   Android `View`s inflated from `RemoteViews`; no Rust canvas (GPUI,
   egui, Slint, custom wgpu) can draw them into its surface. Every
   pure-Rust-UI path still needs a Kotlin/Java host layer plus a native
   view layer for widgets, synchronised with the canvas.
   ([Android: Build a widget host](https://developer.android.com/develop/ui/views/appwidgets/host))
5. **A launcher is mostly system integration**, not rendering:
   `LauncherApps`, profiles, shortcuts/pinning, notification-listener
   badges, wallpaper, icon packs, Private Space. The UI toolkit choice
   matters less than this integration surface — and native UI gets it
   first-class.
6. **Privacy is enforceable by construction in every path**: no
   `INTERNET` permission, no analytics/crash SDKs, pinned deps,
   manifest allow-list CI gate. The paths differ in audit surface, not
   in whether the promise can be kept.

## 2. GPUI on Android today

### 2.1 Upstream GPUI

- Standalone since 2026-12-09, Apache-2.0, `gpui 0.3.0`; Zed and Delta
  consume it (by git SHA, not the published crate — external users get
  a less-tested artifact). 0 GitHub releases, 1 tag; releases are
  crates.io publishes. No 0.3.x patch yet as of 2026-12-14.
- Pre-1.0: breaking API changes allowed, **no MSRV guarantee**, tracks
  latest stable Rust (effectively Rust 1.100+ today, edition 2024).
  Example breakage already: `cx.open_window` became async between
  gpui-pre 0.3.12 and official 0.3.0.
- Platform crates: macOS/Windows/Linux/Web/iOS. **No
  `gpui_platform_android`.** Renderer: `gpui_renderer_wgpu` (reusable
  by an Android backend), `gpui_renderer_d3d11`.
- GPUI core is large (~104k LOC in `crates/gpui/src` per a Dec 2026
  audit) and hybrid immediate/retained: entities retain state, element
  trees rebuild per frame, `uniform_list` virtualizes rows. For a
  launcher: catalogue as plain data, entities per surface (home,
  drawer, search), virtualize the drawer by row, never one entity per
  app. ([docs.rs gpui](https://docs.rs/gpui-box/latest/gpui/),
  [audit](https://www.solosoft.dev/post/gpui-standalone-release-audit/))

### 2.2 gpui-mobile / gpui-pre-mobile — three different things

| Artifact | What it is | Verdict |
|---|---|---|
| `gpui-mobile 0.1.0` crates.io | Name placeholder, no platform code | Unusable |
| `gpui-pre-mobile 0.1.0` crates.io | Longbridge fork, Sept snapshot, `gpui-pre =0.3.5`, self-described experimental (IME/a11y/lifecycle incomplete) | Stale |
| `itsbalamurali/gpui-mobile` main | Living upstream, git only, `gpui-pre =0.3.12`, PR #107 → official gpui 0.3.0 | The only candidate, pinned by rev |
| `longbridge/gpui-mobile` main | Compatibility fork, last push 2026-11-03, diverged both ways | Dead-ending |

Maturity (gh, 2026-12-14): created 2026-03-03, 613 stars, 153 commits,
0 releases/tags, ~70% single author (itsbalamurali 108 commits;
huacnlee/Longbridge 13; community PRs merging in Dec). Maintainer says
his org uses it in production and plans to move it under that org;
bus factor still ~1–2. CI: host tests + Android cross-check + Gradle
APK assembly; no device/emulator tests in CI.

License: **GPL-3.0-or-later OR AGPL-3.0-or-later OR Apache-2.0** —
elect Apache-2.0, keep notices. GitHub's detector shows only AGPL,
which is misleading.

Feature state on current main (read in source, **not device-verified**;
September crate evidence from the kopuz emulator spike, 2026-11-15):

- **Lifecycle:** surface replace + forced first repaint (black-after-
  resume fix in code), AChoreographer vsync pacing. `SaveState`/
  `LowMemory` only logged. NativeActivity path cannot restart GPUI
  in-process after activity recreation (mbook kills the process on
  destroy as workaround); a newer host-driven entry point
  (`src/android/host.rs`, plain Activity + SurfaceView) aims to survive
  recreation but is less proven.
- **IME:** requires host activity extending
  `dev.gpui.mobile.GpuiInputActivity` for multistage composition.
  Known quality issues: Gboard suggestions/swipe-typing spaces
  (longbridge issue #67, 2026-11-29), keyboard-focus timing still
  being fixed (PR #111, 2026-12-13). **Search-field IME quality is
  core launcher UX — must be device-tested with Gboard + Samsung
  keyboard.**
- **Accessibility/TalkBack:** absent in crates.io 0.1.0; present on
  main via `accesskit_android` (merged 2026-12-09), node-bounds fix
  still an open PR (#110). New and unproven; test with TalkBack +
  `uiautomator dump`.
- **Insets:** implemented on main (edge-to-edge, safe areas), but
  targetSdk 36 / Android 16 insets are a live risk (mbook notes the
  targetSdk 35 opt-out disappears at 36).
- **Text:** cosmic-text + swash, loads `/system/fonts` Roboto/Noto/CJK/
  Arabic/Hebrew/Thai. Font-family resolution could panic on some
  devices (fix in PR #107). RTL/bidi has open upstream issues.
- **Emoji:** swash cannot render COLR v1 (Android 13+ system emoji);
  workaround is bundling a CBDT NotoColorEmoji — **~10.6 MB in the
  APK**, and no OFL notice in-repo. Size-budget problem; alternatives:
  subset font, monochrome, or no colour emoji in v1.
- **Touch:** momentum with Android scroll physics on main; fling
  timestamp fix still open PR (#83). Hardware keyboard present,
  modifiers stubby.
- **Window:** one fullscreen window, one logical display, no
  multi-window/DeX second window. Split-screen/foldable = resize.
- **Wallpaper transparency (launcher-critical):**
  `background_appearance()` returns `Opaque`, setter is a no-op;
  renderer has a `transparent` flag internally. **Live wallpaper
  behind a translucent GPUI surface is unproven — spike first** if the
  classic transparent home screen is required; otherwise draw our own
  wallpaper image.
- **Stubs:** `open_url` logs only (app launching is our JNI anyway),
  clipboard in-process unless feature+Java included, prompts `None`.

Build: min API 26, arm64-v8a only in practice (armv7/x86_64 untested),
NDK r25+, `cargo-ndk`, Gradle; example compile/targetSdk 34.
**Do not copy the example**: its manifest requests INTERNET, contacts,
calendar, mic, camera, etc., and default features enable ~30
Flutter-style packages (webview, camera, location, contacts, maps…).
Use `default-features = false`, own manifest, cherry-pick Java files.
No published APK/.so size exists — measure in the spike.

Version-alignment trap: GPUI types must be exactly one crate version
across core/renderer/platform/kit. The ecosystem is mid-migration
(gpui-pre snapshots weekly; gpui-mobile on 0.3.12, Longbridge fork
0.3.10, Kit 0.3.16→1.0 on official 0.3.0 as of 2026-12-14). Pin
everything exactly; commit `Cargo.lock`.

### 2.3 Other ports

- **Zdroid** (Zed on Android, own `gpui_android`, GameActivity,
  Vulkan, 120 Hz, real multi-window): **GPL-3.0-or-later repo — do not
  copy code**; read for lessons only (GameActivity IME, vsync without
  JNI per frame, multi-window = multiple Activities, Mali vs Adreno
  variance). ([repo](https://github.com/Dylanmurzello/zed-android-port))
- **pgpui** (2026-12-13, Apache-2.0 fork of all GPUI with lean
  GameActivity Android backend): one day old, explicitly diverges from
  upstream, no a11y story found. Exit-option/reference, not a
  foundation today. ([repo](https://github.com/tridtsatx/pgpui))
- **GPUI Kit**: desktop-first, mobile experimental/not primary,
  validated only for a narrow chat surface; Kit 1.0 (2026-12-14) moved
  to official gpui 0.3.0. Wrong layer for a launcher (custom minimal
  surfaces, not 60+ desktop components) — design reference only.
  ([mobile guide](https://gpui-kit.com/docs/mobile/))

## 3. Trust audit: gpui-mobile

Owner question: can we trust this library? Audit of
`itsbalamurali/gpui-mobile@391d8b5` and `longbridge/gpui-mobile@7548ebc`
(cloned, grepped, nothing built), 2026-12-14.

**Verdict: conditionally usable — only vendored/pinned, stripped,
`default-features = false`. No evidence of telemetry, analytics, ads,
update checks, or covert network calls. The trust problem is youth,
single-maintainer concentration, a huge always-on surface, stale
crates.io releases, and the gpui-pre snapshot supply chain — all
manageable by vendoring; none manageable as a floating dependency.**

Green flags:

- Maintainer account from 2012; Longbridge (est. 2020) is a real
  second party; community contributors merging Dec 2026.
- Tri-license incl. Apache-2.0.
- **No `build.rs`**, no C/C++, no obfuscation/blobs in upstream
  `src/`, readable commented Rust+Java, feature-gated packages.
- Grep-clean: zero HTTP client/sockets/analytics/crash/update code in
  library source; network capability confined to named opt-in
  packages (webview, video/audio URL, maps) and nullified by
  withholding `INTERNET`.
- **No library manifest/AAR — it cannot silently add permissions.**
  Permissions enter only via our manifest or AARs we add.
- Real CI + dependabot + 163 unit tests (logic tested; JNI/Android
  behaviour largely not).

Red flags:

- 9-month-old project, ~70% one author, no releases/tags/changelog,
  version stuck at 0.1.0, unprotected main, non-blocking clippy.
- Default features = 30 sensitive packages; example manifest requests
  INTERNET + 13 permissions; `src/components` (18.9k LOC widgets) is
  **not feature-gated**; total 61k LOC Rust vs ~13.5k LOC Android-core
  slice a launcher needs.
- crates.io: placeholder + stale snapshot; README version claims
  already wrong once.
- Supply chain: exact-pinned `gpui-pre` family republished by
  Longbridge from Zed, churning ~weekly; embedded accesskit dex
  (prebuilt, from crates.io); 10.6 MB emoji font without OFL notice.
- ~284 `unsafe` blocks, callback transmutes; self-initialised logcat
  logging (`android_logger`, 210 `log::` sites, some argument-bearing)
  — patch out/gate in a vendored copy for "no log scraping".
- Maintainer portfolio mostly forks/experiments; bus factor real.
  Longbridge fork drifting/stale (23 open PRs).

Conditions if adopted (see PLAN.md D2): vendor pinned commit, delete
example/iOS/components/unused packages, `default-features = false`,
own manifest with no INTERNET, cherry-pick Java (exclude
`GpuiPlatformView.java` WebView unless needed), avoid AndroidX or pin
+ inspect AAR manifests, CI gates (merged-manifest permission
allow-list, `cargo audit`/`cargo deny`, network/telemetry grep gate,
APK contents review), gate logcat init. Audit scope estimate: deep
review of 13.5k-LOC Android core 5–8 person-days; total to defensible
"we audited what we ship" **8–13 person-days**; gpui-pre bumps
0.5–1 day each, residual trust in Zed + Longbridge pipeline accepted
explicitly. PR #107 landing (official gpui 0.3.0) would largely
evaporate the gpui-pre trust question — re-audit the delta then.

## 4. Alternatives comparison

Judged on trust/auditability, launcher performance, feature
completeness (widgets/badges/shortcuts/a11y), maintenance risk, code
owned, time to M1 (usable default launcher). Estimates for one
experienced developer.

| Path | Trust | Perf | Features | Maint. risk | Code owned (est.) | M1 (est.) |
|---|---|---|---|---|---|---|
| (a) Own GPUI Android platform | 4 | 3 | 2 (widget overlay) | Highest (pre-1.0 churn) | 8–15k LOC platform + launcher | 18–32 pw |
| (b) Fork/vendor gpui-mobile | 2–3 after audit/strip | 3 | 2–3 (same widget problem) | Young upstream becomes ours | Whole fork minus stripped | 8–14 pw |
| (c) GPUI-free Rust UI | 3 (Slint best) | 3 | 2 (same widget problem) | 2–4 | Launcher + glue | 8–26 pw |
| (d) Rust core + Kotlin/Compose | 4 | 5 | 5 | Low | Rust core + Kotlin UI/host | 6–10 pw |
| (e) Native Kotlin from scratch | 5 | 5 | 5 | Lowest | All, no FFI | 5–9 pw |
| (e′) Launcher3 fork | 1 | 5 | 5 | Yearly rebase | Hundreds of kLOC inherited | Fast demo, slow trustworthy product |

Key points per path:

- **(a) Own platform layer:** minimal backend is still a real platform
  (lifecycle/surface, dispatcher/vsync, touch, cosmic-text text
  system, Java IME bridge, AccessKit/TalkBack, services): est.
  10–18 pw + 8–15k LOC Rust + 1–3k Java/Kotlin, then the launcher.
  Every GPUI minor can break `Platform`/text traits (est. 0.5–2 pw
  per upgrade). Makes rustyhome two projects. Only if the port itself
  is a goal.
- **(b) Vendor gpui-mobile:** only sane way to GPUI-on-Android quickly;
  audit/strip est. 1–3 pw, launcher 6–10 pw. Does not solve widget
  overlay, TalkBack quality, or GPUI churn. Update strategy:
  cherry-picks, quarterly rebase at most, never auto-update; if
  upstream stalls you own (a) with a head start.
- **(c) GPUI-free Rust UI:** egui (immediate mode, tool-UI centre of
  gravity, layout weak), **Slint** (retained, stable 1.x, real Android
  IME story, tri-license incl. royalty-free-with-attribution/GPLv3;
  TalkBack on Android to verify; est. 8–13 pw — the serious Rust-UI
  candidate if GPUI is not mandatory), Makepad (no AccessKit path —
  disqualifying), Dioxus (WebView default / Blitz experimental —
  reject), custom wgpu renderer (smallest/most auditable, est.
  16–26 pw, you become a toolkit maintainer). All share the widget
  overlay problem; winit 0.30 IME does not deliver composed text —
  GameActivity + own Java IME is the pattern.
  ([forma Android analysis](https://git.pschulz.at/gntx/forma/raw/commit/7cb29cf26b0928ccf54fad55df9b4cd80f95ae06/docs/android.md),
  [Slint](https://github.com/slint-ui/slint),
  [egui](https://github.com/emilk/egui))
- **(d) Rust core + Compose (alternatives-research recommendation):**
  Rust where it earns its keep (layout model, search ranking,
  icon-pack parsing, backup format — pure, testable); Kotlin where
  Android forces it (LauncherApps, icon bitmaps, AppWidgetHost,
  badges, shortcuts, wallpaper, Compose UI, a11y). Coarse
  snapshot-based boundary (UniFFI or hand JNI), never per-frame/per-
  icon. Widgets via `AndroidView { AppWidgetHostView }` — the boring
  documented path. Caveat: no real launcher proves Compose for the
  core surface yet (Launcher3 Views; Lawnchair Compose in settings);
  escape hatch = custom Views/Canvas for home surface inside the same
  Kotlin layer. APK est. 4–8 MB arm64.
- **(e) Native Kotlin from scratch:** highest performance ceiling,
  lowest maintenance, identical features; only the Rust preference
  argues against. **Launcher3 fork rejected**: yearly rebase, huge
  privileged tree, unauditable to rustyhome's standard.

**Synthesis for the owner:** the research splits. GPUI-track research
says vendored gpui-mobile on official GPUI 0.3.0 is viable with
conditions. Alternatives research says (d) Rust core + Compose is the
best product path and GPUI should be a time-boxed spike with kill
criteria. The deciding factors are owner-level: is "built on GPUI" a
hard requirement or a means to "super fast/efficient"? And are
widgets/TalkBack in v1 scope? PLAN.md therefore starts with a
two-track M0 spike (GPUI vendored vs Compose baseline, same device,
same measurements) and a decision gate — evidence over taste.

What would change the recommendation: upstream GPUI ships an official
Android backend (re-evaluate a/b); widgets dropped (Slint/gpui-mobile
much more competitive); TalkBack dropped (Makepad re-enters, not
recommended); Rust preference dropped (choose e immediately).

## 5. Launcher platform APIs and policy

Official Android/Play docs preferred, accessed 2026-12-14.

### Becoming home

- Manifest: `MAIN` + `HOME` + `DEFAULT` qualifies for `ROLE_HOME`
  ([RoleManagerCompat](https://developer.android.com/reference/androidx/core/role/RoleManagerCompat)).
  Request via `RoleManager.createRequestRoleIntent(ROLE_HOME)`
  (API 29+), fallback `Settings.ACTION_HOME_SETTINGS`. Cannot
  self-assign; don't nag.
  ([RoleManager](https://developer.android.com/reference/kotlin/android/app/role/RoleManager.html))
- `singleTask`, `excludeFromRecents`, explicit Home-intent handling
  (reset page/close drawer), separate settings activity.
- **Recents/gesture nav stay with privileged QuickStep.** Third-party
  launchers cannot replace Recents; swipe-home animation may flash/
  not shrink into the icon; swipe-up-and-hold differs from Pixel
  (still true Nov 2026). OEM variance is material (Samsung).
  ([XDA 2021](https://www.xda-developers.com/third-party-launchers-animation-pixel-phones/),
  [How-To Geek 2026-11-11](https://www.howtogeek.com/gestures-dont-work-well-with-android-launchers-and-its-googles-fault))
- `GestureNavContract` (Launcher3 `FallbackSwipeHandler`) can improve
  app-close-to-home animation by reporting target icon bounds; not a
  stable SDK API, OEM-variable — implement behind toggle after device
  testing. ([AOSP source](https://android.googlesource.com/platform/packages/apps/Launcher3/+/2b093941e/quickstep/src/com/android/quickstep/FallbackSwipeHandler.java),
  [Lawnchair FAQ](https://github.jiemi.workers.dev/validcube/lawnchair.app/blob/vit-beta-2.1-milestone/faq/faq.md))
- Predictive back: `OnBackInvokedCallback`; root Back closes
  drawer/folder/search, then nothing.
  ([predictive back](https://developer.android.google.cn/guide/navigation/custom-back/predictive-back-gesture?hl=en))

### Package visibility

- **Do not declare `QUERY_ALL_PACKAGES` initially.** Play's permitted
  uses name "device search, antivirus, file managers, browsers" — no
  explicit launcher exemption — and require proving narrower methods
  insufficient. A 2027-01-27 policy preview pushes scope-appropriate
  visibility for launch/search/interoperate apps.
  ([Play QUERY_ALL_PACKAGES policy](https://support.google.com/googleplay/android-developer/answer/10158779?hl=en),
  [preview](https://support.google.com/googleplay/android-developer/answer/16909972))
- Core drawer from `LauncherApps` + narrow `<queries>`
  (`MAIN`/`LAUNCHER`, plus icon-pack/wallpaper intents actually used).
  ([package visibility](https://developer.android.com/training/package-visibility),
  [declaring needs](https://developer.android.com/training/package-visibility/declaring))
- `LauncherApps` is primary: `getProfiles()`,
  `getActivityList(pkg, user)`, `registerCallback()` (cross-profile
  package changes), `startMainActivity(component, user, bounds, opts)`,
  `startAppDetailsActivity`. Identity is **component + user/profile**
  everywhere. ([LauncherApps](https://developer.android.com/reference/android/content/pm/LauncherApps))
- Counter-signal: one minimal launcher reports `LauncherApps` returns
  almost nothing without `QUERY_ALL_PACKAGES` at targetSdk 30+. This
  must be device-tested in M0/M1; if core functions are incomplete
  without it, it's a documented product/policy decision (GitHub-first
  removes the Play gate, not the privacy explanation), with CI
  manifest test either way.

### Launching

`LauncherApps.startMainActivity` with accurate `sourceBounds` +
`ActivityOptions` clip/scale reveal; splash belongs to launched app;
handle disabled/suspended/removed/paused-profile visibly; debounce
double-tap. ([ActivityOptions](https://developer.android.com/reference/android/app/ActivityOptions.html))

### Widgets

Host flow: stable host ID (never change casually), declare
`BIND_APPWIDGET`, enumerate `getInstalledProvidersForProfile`,
`allocateAppWidgetId()`, `bindAppWidgetIdIfAllowed()` → system bind
prompt if false, configure activity if present, delete ID on
cancel/removal, `startListening()`/`stopListening()`, honour
targetCell/min/max/resize metadata, `updateAppWidgetOptions()` on
size change (≤16 size mappings).
([Build a widget host](https://developer.android.com/develop/ui/views/appwidgets/host),
[AppWidgetManager](https://developer.android.com/reference/kotlin/android/appwidget/AppWidgetManager.html))

Embedding options:

- **A. Android View overlay above the Rust surface (recommended):**
  FrameLayout = GPUI/canvas surface + widget layer of positioned
  `AppWidgetHostView`s. Full interactivity/a11y. Costs: widgets always
  above canvas (drawer/folder/drag-ghost cannot draw over them without
  a second overlay surface), per-frame position sync during
  swipe/drag/resize, touch arbitration vs long-press/page-swipe,
  SurfaceView z-order/transparency to test (TextureView easier to
  composite, some cost). Mitigations: snapshot-hide during
  transitions, second overlay surface, axis-aligned page-local rects.
- B. `SurfaceControlViewHost` per widget: documented for cross-process
  embedding; manual reparenting needs input/a11y/focus/lifecycle
  care. Prototype only if A fails.
  ([SurfaceControlViewHost](https://developer.android.com/reference/android/view/SurfaceControlViewHost))
- C. Rasterize RemoteViews to texture: breaks scrolling/buttons/
  a11y; transition snapshots only.
- D. Reimplement RemoteViews in Rust: not viable.

### Shortcuts and pinning

`LauncherApps.getShortcuts()` requires shortcut-host permission (held
by current/default launcher); degrade gracefully when not default.
`pinShortcuts()` replaces the pinned set per package/user. Pin
requests from other apps arrive as `ACTION_CONFIRM_PIN_SHORTCUT` /
`ACTION_CONFIRM_PIN_APPWIDGET` with `PinItemRequest`; implement
confirmation UI or pinning correctly reports unsupported.
([LauncherApps](https://developer.android.com/reference/kotlin/android/content/pm/LauncherApps.html),
[ShortcutManager](https://developer.android.com/reference/kotlin/android/content/pm/ShortcutManager.html))

### Badges

No public badge-count API. User-enabled `NotificationListenerService`
only; cannot self-grant. Count-only, in-memory, off by default;
respect `Ranking.canShowBadge()`/channel `setShowBadge()`; key by
package+profile; dedupe groups; dot safer than fabricated numbers;
never read notification text/extras (auditable claim). Play-sensitive.
([NotificationListenerService](https://developer.android.com/reference/android/service/notification/NotificationListenerService.html))

### Wallpaper and icons

- Transparent window + `FLAG_SHOW_WALLPAPER`; canvas clears with
  alpha. `WallpaperManager` colours/offsets/zoom/commands; live
  wallpaper is a system window behind us — don't sample its pixels;
  blur-over-wallpaper is limited. GPUI transparency unproven (§2.2)
  is therefore a first-order spike question.
- Adaptive icons: 108dp layers, 66dp safe zone, monochrome layer for
  themed icons (Android 13+); Android 16 QPR2 (2025-12-02) added
  custom shapes + auto-theming in system launcher — exact algorithm
  not a public API for third parties.
  ([adaptive icons](https://developer.android.google.cn/preview/features/adaptive-icons.html),
  [Android 16 QPR2](https://developer.android.com/blog/posts/android-16-qpr-2-is-released))
- **Rasterize once, cache, draw one quad.** Cache key: component +
  profile + icon-pack + shape + theme colours + pixel size + app
  version/update time. Never mask/clip per frame.
- Icon packs: de facto ADW/Nova standard — discovery intents
  (`org.adw.launcher.THEMES` etc.), `appfilter.xml`
  component→drawable mapping, optional `drawable.xml`,
  iconback/mask/upon. Load resources only, never execute pack code.
  ([Lawnchair icon packs](https://github.com/lawnchairlauncher/docs/blob/HEAD/developers/concepts/icon-packs.md))

### Profiles: work, Private Space, clones

Generic profile model via `getProfiles()`/`getLauncherUserInfo()`;
every record keyed by profile. **Private Space (Android 15+) is a
first-class obligation**: declare `ACCESS_HIDDEN_PROFILES`, hold
`ROLE_HOME`, locked/unlocked/hidden states, separate container, no
leakage through search/badges/export.
([AOSP Private Space](https://source.android.com/docs/security/features/private-space))
Clone/dual apps via profile APIs where exposed; Secure Folder ≠
Private Space, don't claim it.

### Search (on-device only)

App labels/package/aliases, shortcut labels (if host permission),
folders/settings. No web suggestions/weather/Discover — by design.
No `PACKAGE_USAGE_STATS` by default; local launch history only,
opt-in/clearable. Respect locked Private Space. Pre-normalized index,
diacritics/fuzzy matching.

### Backup, export, updates without INTERNET

- **Auto Backup uploads via system transport despite no INTERNET
  permission.** Strict-local option: `allowBackup="false"` +
  data-extraction rules excluding cloud (D2D-only is a middle
  option). Manual export becomes essential, not optional.
  ([Auto Backup](https://developer.android.com/identity/data/autobackup))
- Export/import via Storage Access Framework; versioned format;
  widgets reallocated/rebound on import (IDs not portable), shortcuts
  revalidated, missing apps reported, private-profile items excludable.
- No in-app update check/download possible. Updates via browser/
  GitHub/F-Droid/Obtainium handoff; same signing key, non-decreasing
  versionCode, publish SHA-256 + cert fingerprint. Do not declare
  `REQUEST_INSTALL_PACKAGES` (Play-restricted, poor fit).
  ([Play REQUEST_INSTALL_PACKAGES](https://support.google.com/googleplay/android-developer/answer/12085295?hl=en))
- Android developer verification: enforcement began 2026-09-30 in
  four countries, global expansion planned 2027; evaluate registering
  package/signing key even for GitHub-first distribution.

### Play policy even if GitHub-first

Design to it to avoid rewrite: no `QUERY_ALL_PACKAGES` (above);
notification listener count-only/opt-in; **launchers are not
accessibility tools** — no AccessibilityService for gestures/
double-tap-sleep/Recents bypass in a Play build
([Play AccessibilityService policy](https://support.google.com/googleplay/android-developer/answer/10964491));
only `ROLE_HOME`; no `SYSTEM_ALERT_WINDOW`, usage stats, all-files
access, or install-packages in core.

## 6. Performance and efficiency

Budgets are engineering targets, not measurements.

Frame targets (stricter than interval, leaving room for composition/
driver/jitter): 60 Hz p95 CPU ≤6 ms; 90 Hz ≤4.5 ms; 120 Hz p95
≤3.5–4 ms, p99 ≤6 ms, no warmed-scroll frame >16.7 ms. Idle home:
**zero continuously scheduled frames**. Measure warm Home return,
cold start, first drawer open, warmed scroll, search typing,
theme/density change separately.
([frame timing analysis 2026-10-01](https://hessam.rastegari.site/blog/android-jank-frame-timing))

Jank sources, in likely order: icon discovery/decode (binder +
adaptive compositing per icon; one small launcher reports 5–15 ms
lookup + 5–20 ms processing vs 2–5 ms cached WebP decode — never on
render thread, batch across JNI, placeholders, visible-first priority,
atlas uploads in small batches); adaptive-icon masking (bake once);
text shaping (cache shaped labels, glyph atlas, system fonts, no
bundled emoji initially); overdraw/full-screen blur (avoid; bake
shadows, pre-render folder previews); shader/pipeline compile
(enumerate fixed pipeline set, warm up at startup, persist wgpu
`PipelineCache` in cacheDir keyed by app/GPU/driver version —
[docs.rs](https://docs.rs/nana-wgpu/30.0.1-nana.1/wgpu/struct.PipelineCache.html));
surface destroy/recreate on Home (keep process/model/atlases/device/
pipelines alive, recreate only surface/swapchain, first warm frame
before package refresh).

Cold/warm targets: warm Home first frame ≤33 ms stretch / 50 ms
ceiling; surface recreated ≤50/100 ms; cold cached interactive home
≤300/500 ms; first-run skeleton ≤300 ms with progressive icons.
Comparator (vendor benchmark, treat cautiously): a small native
launcher reports 144 ms cold / 69 MB idle on Galaxy S23 vs 467–565 ms
/ 144–308 MB for larger launchers.
([vulcan-launcher benchmark 2026-11-29](https://github.com/krishnanunnir/vulcan-launcher))

Icon cache: one primary pixel size (actual grid size, not 108dp
layers; 300×192² RGBA ≈44 MB raw — bound GPU cache 16–32 MB LRU,
home icons pinned); disk cache processed WebP in `cacheDir/icons`,
atomic writes, 32–64 MB cap, not in backup; event-driven invalidation
via `LauncherApps.Callback`, generation keys for shape/theme/density,
labels invalidated separately on locale.

Memory PSS targets: idle home ≤70 MB stretch / 100 MB ceiling; drawer
warmed ≤100/140 MB; prompt release on trim; no monotonic growth over
Home/app cycles. Avoid depth buffer/MSAA if unneeded; full-screen
buffers dominate (1440×3120 RGBA ≈18 MB each).

APK targets: arm64 stretch ≤10 MB / ceiling ≤15 MB (GPUI path;
Compose path est. 4–8 MB). Drivers: Rust `.so` per ABI, ABI count,
bundled fonts/emoji (10.6 MB emoji font alone breaks this), AndroidX.
Strip, fat LTO, codegen-units=1, evaluate opt-level s vs 3, keep
panic=unwind at JNI boundary, disable unused wgpu backends, R8 the
Kotlin layer.

Battery: event-driven, render-on-demand. No polling, no idle
Choreographer, clock aligned to minute only if visible, callbacks for
packages/badges/wallpaper. Static home ≈ zero app CPU; periodic
wakeup = bug.

Measurement: AndroidX Macrobenchmark (StartupTiming/FrameTiming
p50–p99) on physical hardware for release decisions; platform
`Window.OnFrameMetricsAvailableListener` in production (no JankStats
upload — there is no upload); in-app fixed ring buffer (frame times,
render/layout/paint, uploads, draw calls, scene) with local
diagnostics view; Perfetto/FrameTimeline for diagnosis. Emulator
(SwiftShader/host Vulkan) validates API usage, not performance.
([Macrobenchmark metrics](https://developer.android.com/topic/performance/benchmarking/macrobenchmark-metrics),
[emulator acceleration](https://developer.android.com/studio/run/emulator-acceleration.html))

## 7. Build, CI, release

Structure: Cargo workspace (`rustyhome-core` pure model/search/
settings, `rustyhome-ui`, `rustyhome-android` cdylib+JNI) + Gradle
`android/` (app + benchmark modules). Gradle `Exec` task runs
`cargo ndk` into generated `jniLibs` (not committed), with declared
inputs/outputs, ABI/API explicit, ELF check, 16 KB page alignment
(NDK r28+ or linker flags).
([cargo-ndk](https://raw.githubusercontent.com/orhun/cargo-ndk/main/README.md))

Kotlin host minimal: MainActivity (HOME filter, surface/lifecycle/
insets/trim forwarding, activity results), RustBridge, LauncherApps
bridge, notification listener + widget host bridges if in scope, SAF
import/export. No Compose in host if GPUI path; no AppCompat/DI/
analytics. Kotlin returns snapshots/events; Rust owns model/state.

JNI: coarse-grained batches/events, never per-frame/per-icon;
`RegisterNatives` in `JNI_OnLoad`, cached IDs, global refs, exception
checks, `catch_unwind` at every entry, versioned protocol. Use the
**`jni` crate pinned exactly** (0.22.x line, Mar 2026; safety-oriented
breaking changes argue for exact pins) over hand-rolled `jni-sys` for
this surface size. UniFFI if the API grows large (Compose path).
Robius only if the backend already initializes it.
([jni 0.21 migration](https://docs.rs/crate/jni/0.21.1/source/docs/0.21-MIGRATION.md),
[robius-android-env](https://github.com/project-robius/robius-android-env))

CI (GitHub Actions): pinned JDK/SDK/NDK/Rust/cargo-ndk; fmt/clippy/
host tests, Gradle lint/unit, debug APK arm64+x86_64, **manifest/
permission snapshot check**, APK size report, apksigner verify.
Cache Gradle/Cargo/SDK keyed by lockfiles+versions; never cache
signing material. Emulator = smoke only.

Release: tag-triggered, protected environment for secrets, per-ABI
APKs + universal fallback + `SHA256SUMS.txt`, cert fingerprint pinned
in repo and verified in CI, keystore decoded to temp dir and cleaned
in `always()` step. **Separate signing key for rustyhome** (not the
vpnsmgr key): unique key per app, compromise/loss contained; owner
pattern (keystore base64 + password + alias in Actions secrets)
carries over. Key loss without Play App Signing = cannot update
installed app identity; compromise = malicious updates accepted.
([app signing](https://developer.android.com/studio/publish/app-signing.html),
[app bundle FAQ](https://developer.android.com/guide/app-bundle/faq))

Reproducible builds: aim "reproducible unsigned APK; signed differs
only by signing block" — pin everything, `SOURCE_DATE_EPOCH`, path
remapping, deterministic archives, double-build CI comparison.

## 8. Privacy by construction

Proposed permissions (each justified; final list is a PLAN decision):

| Permission | Decision |
|---|---|
| `INTERNET`, `ACCESS_NETWORK_STATE` | **Never** |
| `QUERY_ALL_PACKAGES` | Default **no** (narrow `<queries>`); only if device tests prove core incomplete — documented decision |
| `BIND_APPWIDGET` | Declare if widgets; consent is per-widget system prompt |
| `ACCESS_HIDDEN_PROFILES` | Declare for Private Space (needs ROLE_HOME) |
| `EXPAND_STATUS_BAR` | If swipe-down notifications |
| `SET_WALLPAPER` (+`_HINTS`) | Only if setting wallpaper ourselves |
| `VIBRATE` | If haptics need it (test view haptics first) |
| `REQUEST_DELETE_PACKAGES` | If uninstall action offered (system confirmation) |
| Notification listener | Service declaration, user-granted special access, badges opt-in |
| `POST_NOTIFICATIONS`, boot, storage/media, camera/mic/contacts/location, foreground service, wake lock, battery-opt exemption, accessibility service, overlay, usage stats, install packages | **Do not declare** |

Storage: `filesDir`/`noBackupFilesDir` for layout/settings, `cacheDir`
for icons/pipeline cache; no external DB, no account/sync. Backup:
`allowBackup="false"` + data-extraction rules (cloud excluded; D2D
optional decision). Export: versioned ZIP via SAF (`manifest.json` +
`layout.json` + optional `settings.toml` + user custom icons);
canonical JSON inside, TOML for human-editable settings; import
validation (size caps, zip-slip rejection, schema/version, atomic
apply, undo snapshot); never export notification data/search history/
logs by default.

"No log scraping" concretely: no analytics SDKs, no crash SDKs, no
ad IDs, no INTERNET (OS-enforced), local bounded logs only (rotating
1–2 MB / 7 days), no sensitive content by default (no notification
text, package inventory, search queries, user paths/labels), crash log
offered for user-initiated export/delete only, diagnostics export
shows contents + redaction, CI dependency/manifest audit gates.
Note gpui-mobile's self-initialised logcat logging must be gated in a
vendored copy (§3).

## 9. Biggest risks

1. **GPUI Android layer maturity** (IME, TalkBack, insets at
   targetSdk 36, lifecycle recreation, wallpaper transparency) —
   unproven until device spike; single-maintainer, no releases.
2. **Widget overlay synchronisation** in any canvas UI (z-order,
   touch arbitration, per-frame geometry sync) — architecture-level,
   prototype before committing.
3. **Version alignment churn** across GPUI family (pre-1.0, weekly
   snapshots, exact pins) — recurring migration cost.
4. **APK size / cold start / resident memory** with wgpu + text stack
   + possible 10.6 MB emoji font vs "super fast/efficient" promise.
5. **OEM variance** (gesture nav, Private Space, clone profiles,
   Mali/Adreno) — test matrix cost.
6. **Private Space / profile correctness** — leakage or broken unlock
   reads as product failure.
7. **Signing-key custody** — loss/compromise is unrecoverable for
   GitHub-first distribution.
