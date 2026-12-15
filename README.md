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

## Planned functionality

- Home screens with grid layout, dock, folders, drag & drop
- App drawer with fast incremental search (apps, and on-device only)
- Widgets via `AppWidgetHost`
- App shortcuts (long-press menus) and pinned shortcuts
- Notification badges (opt-in, on-device)
- Gestures: swipe up for drawer, swipe down for notifications, etc.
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

## Status

M2 in progress (started 2026-12-15): standard feature completeness —
widgets, badges, icon packs, pinning, Private Space/work/clone
profiles, gestures, search extras, backup/export/import. See
[docs/M2-PLAN.md](docs/M2-PLAN.md) for work packages, acceptance
criteria, and the status checklist.

M1 launcher build (2026-12-15): M0 spike passed the owner's device
test; `m1-prep` (rustyhome-core) merged to main and the full M1
surface is implemented on GPUI — home pages/dock/folders with drag &
drop, app drawer with incremental search, long-press menus with app
shortcuts, adaptive/themed icons with memory+disk caches, settings,
ROLE_HOME onboarding, layout persistence, work-profile apps. See
[docs/M1-PLAN.md](docs/M1-PLAN.md) for the checklist and
[docs/PLAN.md](docs/PLAN.md) / [docs/RESEARCH.md](docs/RESEARCH.md)
for plan and research. CI builds a debug APK artifact
(`rustyhome-m1-debug-apk`) on every push to main.

Permissions: M1 shipped with zero permissions. M2 adds only what
each feature cannot work without, each justified in
[docs/M2-PLAN.md](docs/M2-PLAN.md#permissions-table) — declaring
`BIND_APPWIDGET` (signature-level; binding still needs the
per-widget system prompt) for widgets, `ACCESS_HIDDEN_PROFILES` for
Private Space, and a notification-listener service for badges that
is off by default, user-granted in system settings, count-only and
in-memory (it never reads notification content). Still no
`INTERNET`, ever, and no `QUERY_ALL_PACKAGES`.
