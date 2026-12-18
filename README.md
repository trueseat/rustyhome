# rustyhome

A super fast, efficient Android launcher written in Rust, built on
[GPUI](https://gpui.rs) — the GPU-accelerated UI framework from Zed.

All the standard functionality you expect from a launcher like Google's,
with none of the baggage:

- **No telemetry**
- **No reporting**
- **No ads**
- **No internet connection** — the app does not request the `INTERNET`
  permission at all
- **No log scraping** — nothing leaves the device, ever

## Principles

1. **Fast first.** Cold start, app-drawer scroll, and search are the
   product. GPU-rendered UI via GPUI/wgpu (Vulkan, GL ES fallback),
   icon and label caches on disk, no work on the frame path that can
   happen off it.
2. **Efficient.** Small APK, low memory footprint, no background
   services polling anything. A launcher that drains battery has failed.
3. **Private by construction.** Privacy is not a setting; it is the
   absence of the code and permissions that could violate it.
4. **Standard, complete.** Home screens, dock, app drawer, folders,
   widgets, shortcuts, search, gestures, badges, wallpaper — the full
   set a modern launcher is expected to have, done properly.

## Functionality

Shipped or in progress (see Status below for what is actually done):

- Multiple home screens (pages) with grid layout, dock, folders,
  drag & drop; swipe left/right between pages, page indicator,
  add/remove page
- Apps and search as one surface: search field on top of the
  all-apps list, fast incremental filtering (on-device only)
- HOME always returns to the home screen, from Apps, search,
  folders or Settings; Back closes open layers back to home
- rustyhome Settings is an app in the list (plus a seeded home
  icon), not a header button
- Widgets via `AppWidgetHost`
- App shortcuts (long-press menus) and pinned shortcuts
- Notification badges (opt-in, on-device)
- Gestures: swipe up for Apps, swipe down for the notification
  shade, swipe left/right for pages, long-press empty space for
  home options (add page/widget, wallpaper, settings),
  configurable double-tap. Recents/quick-switch remains the
  system gesture — a third-party launcher cannot own it without
  an AccessibilityService, which rustyhome does not use
- Icon packs and adaptive icons, themed icons
- Wallpaper support, including live wallpaper behind the home screen
- Work profile / private space app handling
- Backup & restore of layout to a local file (no cloud)
- Accessibility: TalkBack support via the GPUI accessibility tree

## Architecture sketch

- **UI:** GPUI on Android through a mobile platform layer
  (`gpui::Platform` implementation, Vulkan/GL via wgpu, cosmic-text
  for text). Upstream GPUI does not ship an Android backend yet, so
  this layer is the project's main technical risk and first spike.
- **Android bridge:** a thin Java/Kotlin host activity plus JNI for
  `PackageManager`, `LauncherApps`, `AppWidgetHost`, shortcuts,
  badges, and intents. Everything else is Rust.
- **State:** local files only. Layout, folders, and settings in a
  small on-device store; export/import as a file the user controls.

## Install

arm64-v8a only. Two routes:

- **Owner's F-Droid repository** (`trueseat/fdroid-repo`): add the
  repository to your F-Droid client, then install rustyhome from it;
  updates arrive through the client. See
  [docs/FDROID.md](docs/FDROID.md).
- **APK from a GitHub release:** download
  `rustyhome-<version>-arm64-v8a.apk` plus `SHA256SUMS.txt`, verify
  (below), then install. There is no in-app updater — updating is
  installing the newer APK or letting your F-Droid client do it.

After installing, set rustyhome as the default home app when
prompted (or in system Settings → Default apps → Home app).
Signed releases update in place; upgrading from a debug-signed
M0/M1 build needs one uninstall/reinstall (different signer) —
export your layout first (Settings → Export layout).

### Verify a download

```sh
sha256sum -c SHA256SUMS.txt
apksigner verify --print-certs rustyhome-<version>-arm64-v8a.apk
aapt2 dump permissions rustyhome-<version>-arm64-v8a.apk
```

- Signer certificate SHA-256 must be
  `dbed1bb987b6506fc81d81475ff447f5e0c3a775b9e5de491417af9cb52d56a2`
  (pinned in [docs/RELEASE.md](docs/RELEASE.md)).
- The permission dump must list exactly three declarations
  (0.4.0+): `BIND_APPWIDGET` and `ACCESS_HIDDEN_PROFILES`
  (signature-level) plus `EXPAND_STATUS_BAR` (normal-level, only
  expands the notification shade for the swipe-down gesture,
  grants no data access), and no `INTERNET`. That absence is the privacy guarantee: without the
  permission, no code in the app can open a network connection.
  Details: [docs/PRIVACY.md](docs/PRIVACY.md).

Backup is a local file you control (Settings → Export/Import
layout); format spec in
[docs/BACKUP-FORMAT.md](docs/BACKUP-FORMAT.md). Changelog:
[docs/CHANGELOG.md](docs/CHANGELOG.md).

## Status

First signed release **0.2.0** (2026-12-15), live in the owner's
F-Droid repository; **0.3.0** signed 2026-12-17 (M3 increment:
gestures/custom actions, search extras, backup completion,
drawer virtualization, accessibility follow-through, widget drag
handles). **0.4.0** shipped 2026-12-17, addressing the owner's
first device feedback: home-screen pages, HOME always returning
home, Apps+Search merged, Settings as an app, wallpaper fix,
standard gestures. **0.5.0** shipped 2026-12-18 (gestures in
backup, persisted widget-rebind queue, shortcut sweep in search,
locked-profile hardening, modal overlays, Reduce motion switch).
**Honest device status (2026-12-18): the owner reports gestures,
widgets and wallpaper still do not work on his device** — the
0.4.0/0.5.0 fixes for those three did not work there, and the rest
is not device-verified either. The diagnostic checklist is
[docs/DEVICE-TEST.md](docs/DEVICE-TEST.md) (gestures/widgets/
wallpaper first); changelog: [docs/CHANGELOG.md](docs/CHANGELOG.md).
See
[docs/M3-PLAN.md](docs/M3-PLAN.md) for tracks and the status
checklist, and [docs/M2-PLAN.md](docs/M2-PLAN.md) for the honest
M2 state (WP1–WP5 landed, WP6 partial, WP7/WP8/WP9 in progress;
M2 exit criteria not yet signed off).

M1 launcher build (2026-12-15): M0 spike passed the owner's device
test; `m1-prep` (rustyhome-core) merged to main and the full M1
surface is implemented on GPUI — home pages/dock/folders with drag &
drop, app drawer with incremental search, long-press menus with app
shortcuts, adaptive/themed icons with memory+disk caches, settings,
ROLE_HOME onboarding, layout persistence, work-profile apps. See
[docs/M1-PLAN.md](docs/M1-PLAN.md) for the checklist and
[docs/PLAN.md](docs/PLAN.md) / [docs/RESEARCH.md](docs/RESEARCH.md)
for plan and research. CI builds a debug APK artifact
(`rustyhome-m2-debug-apk`) and enforces the privacy gates
(exact permission allow-list, network/telemetry grep) on every push.

Permissions: M1 shipped with zero permissions. Later versions add
only what each feature cannot work without — declaring
`BIND_APPWIDGET` (signature-level; binding still needs the
per-widget system prompt) for widgets, `ACCESS_HIDDEN_PROFILES`
for Private Space, `EXPAND_STATUS_BAR` (normal-level, no data
access; expands the notification shade for swipe-down, owner-
requested for 0.4.0), and a notification-listener service for
badges that is off by default, user-granted in system settings,
count-only and in-memory (it never reads notification content).
Exactly three declared permissions. Still no `INTERNET`, ever,
and no `QUERY_ALL_PACKAGES`.
