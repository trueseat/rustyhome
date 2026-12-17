# Changelog

All notable changes to rustyhome. Format loosely follows
[Keep a Changelog](https://keepachangelog.com/); versions follow the
scheme in [RELEASE.md](RELEASE.md)
(`versionCode = major*10000 + minor*100 + patch`). Release-note
wording rules: [RELEASE-NOTES-TEMPLATE.md](RELEASE-NOTES-TEMPLATE.md).

## [0.3.0] — Unreleased (draft)

Target for the M3 increment in [M3-PLAN.md](M3-PLAN.md). Draft only:
entries move here as tracks land, and nothing below is a promise
until the release is cut on the owner's instruction. Delete bullets
that do not ship.

### Added

- Configurable gestures and custom actions (M2 WP7). *(in progress)*
- Search extras: shortcut search, user aliases, opt-in local
  frequency ranking (M2 WP8). *(in progress)*
- Widget resize/move by native drag handles. *(planned)*
- Documentation: M3 plan, backup-format spec, README install/verify,
  corrected privacy page.

### Changed

- Drawer virtualization: only the visible window is rendered.
  *(planned)*
- Backup export/import completion (M2 WP9): undo, widget rebind
  flow, non-portable widget ids removed from exports.
  *(in progress)*

### Fixed

- Accessibility follow-through from
  [ACCESSIBILITY-AUDIT.md](ACCESSIBILITY-AUDIT.md) (G3–G16).
  *(planned; list the items that actually land)*

### Privacy / permissions

- No permission change planned. `EXPAND_STATUS_BAR` (swipe-down
  notifications) ships only on explicit owner sign-off, recorded
  here and in [PRIVACY.md](PRIVACY.md) if it happens.
- Backup format: version 2; 0.2.0 exports must still import.

### Known issues

- Private Space locked/unlocked/hidden states not yet verified on
  device; work-profile pause has no UI yet.
- Device-test checklist and perf budgets not yet run/recorded for
  this release. *(Remove only when they have been.)*

## [0.2.0] — 2026-12-15 (versionCode 200)

First signed release. M2 standard feature completeness, partially:
WP1–WP5 landed, WP6 partial, WP7/WP8 not started, WP9 partial —
see the honest status checklist in [M2-PLAN.md](M2-PLAN.md).

### Added

- Widgets: native overlay host, picker, bind/configure flow,
  resize/move via long-press menu, pin-widget requests.
- Notification badges: opt-in, count-only, in-memory
  `NotificationListenerService`; never reads notification content.
- Icon packs: ADW `appfilter.xml` discovery/mapping with
  iconback/mask/upon compositing and per-icon overrides.
- Pinning: confirm-pin activities for shortcuts and widgets;
  pin-to-home from the long-press menu.
- Layout export/import via the system file picker (single JSON
  file, format v2 — [BACKUP-FORMAT.md](BACKUP-FORMAT.md)); imported
  widgets are dropped for re-adding.
- TalkBack activation fixes (audit G1/G2): cells activate via
  `on_click`; optional visible options buttons open menus without
  long-press (Settings toggle, default off).

### Privacy / permissions

- Exactly two signature-level declarations: `BIND_APPWIDGET` and
  `ACCESS_HIDDEN_PROFILES`. No `INTERNET`, no
  `QUERY_ALL_PACKAGES`. CI enforces the exact allow-list.
- `allowBackup="false"`; manual export is the only backup.

### Known issues

- Gestures are M1 defaults only; no search extras yet.
- No backup undo, ZIP container, or widget rebind prompts.
- arm64-v8a only; debug-signed M0/M1 builds cannot update in place
  (one uninstall/reinstall, export layout first).
