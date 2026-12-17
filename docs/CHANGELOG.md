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
that do not ship. The features below are wired in code and covered
by host tests; none is device-verified yet.

### Added

- Configurable gestures and custom actions (M2 WP7), persisted
  on-device. No notification-shade action: `EXPAND_STATUS_BAR`
  ships only on explicit owner sign-off.
- Search extras (M2 WP8): user aliases (edit from the app menu,
  stored on-device, included in backup export), opt-in local
  launch-frequency ranking (off by default, turning it off deletes
  the counts, clearable in Settings, never exported), and unified
  search results across apps, shortcuts (pinned, plus shortcuts
  seen via app menus) and folders.
- Widget resize/move by native drag handles (frame + edge/corner
  handles, grid snapping with preview, cancel restores); the
  long-press menu path remains.
- Work profile and Private Space pause/resume in Settings,
  including profiles with no launchable apps.
- Documentation: M3 plan, backup-format spec, README install/verify,
  corrected privacy page.

### Changed

- Drawer virtualization: only the visible window (plus overscan)
  is rendered.
- Backup export/import completion (M2 WP9): ZIP container
  (`manifest.json` + `layout.json`) alongside single-JSON export,
  export envelope v3 with aliases and portable widget specs (host
  ids no longer travel), Private Space items excluded by default
  with an explicit opt-in, import undo snapshot with Settings UI,
  per-widget rebind prompts with placeholders, and a missing-app
  report. 0.2.0 exports still import.

### Fixed

- Accessibility follow-through from
  [ACCESSIBILITY-AUDIT.md](ACCESSIBILITY-AUDIT.md): a G3–G14 subset
  in the shell, status/page/search-result announcements via the
  accessibility bridge (G4/G5), and system font scale applied to
  text sizing, clamped to 0.85–1.5 so fixed-height cells stay
  usable (partial G12). TalkBack device verification still pending.

### Privacy / permissions

- No permission change. Exactly the same two signature-level
  declarations as 0.2.0; no `INTERNET`, no `QUERY_ALL_PACKAGES`.
- Backup format: envelope version 3 (layout version 2); 0.2.0
  exports must still import. Launch-frequency counts, badge counts
  and logs are never exported; Private Space items are excluded
  unless explicitly opted in.

### Known issues

- Private Space locked/unlocked/hidden states and the new widget
  editor, backup SAF flows and announcements are not yet verified
  on device.
- The widget rebind queue is in-memory: restarting before restoring
  imported widgets drops the queue (import undo still persists).
- Shortcut search covers pinned shortcuts and shortcuts fetched via
  app menus, not an enumeration of every app's shortcuts.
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
