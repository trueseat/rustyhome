# rustyhome M2 — implementation plan

Date: 2026-12-15; status updated 2026-12-17. Signed 0.2.0 shipped
2026-12-15 with WP7/WP8 not started and WP6/WP9 partial; those work
packages are in progress in the M3 increment
([M3-PLAN.md](M3-PLAN.md) tracks A–C), and M2 exit criteria are not
yet signed off. Companion to [PLAN.md](PLAN.md) (M2 scope/exit
criteria), [RESEARCH.md](RESEARCH.md) §5/§8, and
[M1-PLAN.md](M1-PLAN.md) (build status and honest gaps). M1 shipped
on main `4b6e6ba` (CI green, zero permissions, debug-signed); the
owner's M1 daily-drive/device verdict runs in parallel and any
blocking M1 defect pre-empts M2 work. GPUI is a hard requirement
(D1); privacy constraints are hard (no telemetry/ads/internet/log
scraping). M2 is "standard feature completeness": widgets, badges,
icon packs, pinning, profiles done properly, gestures, search
extras, backup/export/import.

Entry conditions carried from M1:

- Home geometry already keeps axis-aligned, page-local rects — the
  widget overlay (WP1) depends on this; do not regress it.
- Known M1 gaps (drawer not virtualized, drag from drawer/folder via
  menu, drop-on-occupied always folders, no stored `SearchSession`)
  are not M2 scope, but WP1/WP7 touch the same gesture/geometry code:
  fix opportunistically only where M2 work forces it, and record it.
- Signing key (D3) still not created; M2 builds stay debug-signed
  until the owner creates it. Nothing in M2 may assume a release key.

## Work packages, sequenced

Sizes are relative (S/M/L), GPUI path, one developer. WP1 is the
spine (everything widget-shaped hangs off it); WP2/WP5 complete
widgets and pinning; WP3/WP4/WP6 are independent and parallelisable;
WP7/WP8 layer on; WP9 closes (it must know the final model shape).

### WP1 — Widget overlay architecture (L)

The architecture decision from RESEARCH.md §5, option A: a native
Android View layer above the GPUI surface. `FrameLayout` =
GPUI surface (bottom) + widget layer (top) holding one positioned
`AppWidgetHostView` per placed widget. No RemoteViews
reimplementation, no rasterize-to-texture except transition
snapshots if needed.

- Core model: widget item = `appWidgetId` + provider component +
  profile + page + cell + span (cols×rows). Span clamped to provider
  `minResize`/`maxResize`/`targetCell` metadata; grid resize reflows
  or refuses, never silently drops a widget (same rule as dock
  shrink in M1 core). Layout format version bump with v1 migration.
- Geometry contract: Rust owns page-local cell rects; the bridge
  receives coarse batches (widget id → rect) on layout/page-offset
  change, never per-icon/per-frame JNI beyond one transform update
  per frame during page swipe (single call, all widgets). Widgets
  translate with the page offset so they stay glued during swipe.
- Host lifecycle: stable host ID (never change casually — changing
  it orphans every bound widget), `startListening()`/
  `stopListening()` tied to activity visibility,
  `updateAppWidgetOptions()` on span/size change (≤16 size
  mappings), `deleteAppWidgetId()` on removal/cancel.
- Visibility rules (see "Known hard parts"): the widget layer hides
  whenever GPUI draws anything that must be above home — drawer,
  folder, long-press menu, settings, search, drag ghost. One
  function owns show/hide; no ad-hoc visibility toggles.
- Resize/move UI lives in the native layer (frame + handles as
  Android Views above the widget), because GPUI cannot draw over a
  widget. During widget drag, hide the real view and show a GPUI
  placeholder/ghost at the target cells.

Acceptance: a placed widget survives reboot, process death, and app
update; page swipe keeps it glued with no visible lag or offset;
opening drawer/folder/menu/settings/search never shows a widget
floating above the GPUI layer; idle home still schedules zero
frames (widget updates are the provider's business, not a reason
for us to poll); layout format migrates v1 → v2 losslessly in core
tests.

### WP2 — Widget picker, bind/configure flow (M)

- Picker: enumerate `getInstalledProvidersForProfile` per profile,
  grouped by app, showing label, icon, and default span. Preview
  images only if cheap (provider `previewImage`/`previewLayout`
  can be heavy/missing — icon+label+size is the floor, not a bug).
  Locked Private Space providers never listed (WP6).
- Bind flow, exactly: `allocateAppWidgetId()` →
  `bindAppWidgetIdIfAllowed()` → if false, system bind prompt
  (`ACTION_APPWIDGET_BIND`) → configure activity if the provider
  declares one → place on the target page/cells (first free fit or
  user-chosen via drag). Cancel at any step deletes the allocated
  ID — no leaked IDs, no half-placed widgets.
- Placement failure (no free span on page) is visible and offers
  another page; never overlap, never silently shrink below provider
  minimum.
- Provider removed/disabled/profile deleted: widget becomes a
  labelled placeholder with remove action; the ID is deleted and
  the layout pruned only on confirmed removal (M1 prune rule).

Acceptance: bind/configure/cancel/resize/remove works end-to-end
with a representative set (clock, calendar, music, a scrollable
list widget, a widget with a configure activity, a work-profile
widget); cancelling bind or configure leaves no ID and no layout
entry (verifiable in diagnostics); removing a widget deletes its ID.

### WP3 — Badges: opt-in, count-only (M)

Privacy design first, feature second (RESEARCH.md §5/§8, PLAN D5):

- Off by default. Enabling opens the system notification-listener
  settings (`ACTION_NOTIFICATION_LISTENER_SETTINGS`); we cannot
  self-grant and must not nag. Disabling in our settings clears all
  counts immediately, even before the system grant is revoked.
- The listener reads **only**: package name, profile/user,
  `Ranking.canShowBadge()` (channel `setShowBadge()` respected),
  and group identity for dedupe. It never reads title, text,
  extras, ticker, or actions — this is an auditable claim: the code
  path must not touch `notification.extras` at all, and a grep gate
  in CI enforces it.
- Counts are in-memory only: never persisted, never exported, never
  logged, gone on process death until the listener rebinds and
  recounts from active notifications. Keyed by package + profile;
  group summaries deduped so one conversation ≠ five badges.
- Display: dot or number (user setting), capped at `99+`. A dot is
  the honest default; numbers only where the count is real.
- Private Space apps never get badges, locked or unlocked (WP6
  no-leakage rule beats completeness here). Work-profile badges
  follow the work profile's own notifications and pause state.

Acceptance: badges off = listener service never bound, zero counts
held; on = counts match the shade for test apps including grouped
notifications and a channel with badges disabled; no notification
content reachable in code (grep gate green); counts clear on
disable, on listener disconnect, and never appear in export (WP9).

### WP4 — Icon packs: ADW `appfilter.xml` (M)

- Discovery via the de facto ADW/Nova intents
  (`org.adw.launcher.THEMES` and friends) declared as narrow
  `<queries>` — this is not a reason to add `QUERY_ALL_PACKAGES`.
- Parse `appfilter.xml` (component → drawable mapping) plus
  optional `drawable.xml`, `iconback`/`iconmask`/`iconupon`
  compositing for unmapped apps. Parsing in `rustyhome-core`
  (pure, unit-tested, size/depth caps like `persist.rs`); resource
  loading in the bridge. Load resources only — never execute pack
  code, never load pack classes.
- Malformed packs are a first-class case: bad XML, missing
  drawables, huge drawables, duplicate components → fall back to
  the app's own icon, never crash, never block the drawer.
- Per-icon overrides (pick a pack drawable or another app's icon
  for one component+profile), stored in the layout/settings model.
- Cache: pack identity is already in the M1 icon-cache key;
  switching packs invalidates via the existing pack-change event.
  Shape/themed-icon options compose with packs in a documented
  order (pack drawable first, then shape mask; themed monochrome
  only for unmapped apps unless the pack provides its own).

Acceptance: at least two real icon packs apply correctly including
unmapped-app compositing; a deliberately malformed pack degrades to
stock icons without a crash; per-icon override survives restart and
pack switch; switching back to "none" restores adaptive/themed
icons exactly; drawer scroll budget unchanged with a pack active.

### WP5 — Pinning: shortcuts and widgets (M)

- Inbound pin requests: `ACTION_CONFIRM_PIN_SHORTCUT` and
  `ACTION_CONFIRM_PIN_APPWIDGET` activities receiving
  `PinItemRequest`. Confirmation UI shows what will be pinned and
  where (first free cell / chosen page); accept calls
  `request.accept()` (widget: with the allocated ID + extras),
  decline leaves nothing behind. Without these activities pinning
  correctly reports unsupported — with them it must actually work.
- Outbound: long-press shortcut menu gains "pin to home"
  (`LauncherApps.pinShortcuts()` semantics: the pinned set per
  package+user is replaced as a set — model it that way, don't
  pretend it's per-shortcut independent). Pinned shortcut items in
  the core model: package + profile + shortcut ID, revalidated on
  package change; a vanished shortcut becomes a removable
  placeholder, not a crash or a silent hole.
- Dynamic/manifest/pinned shortcut handling unified in the menu;
  graceful degradation when rustyhome is not the default launcher
  (shortcut-host permission absent → menu shows what it can, says
  why the rest is missing, never errors silently).

Acceptance: pinning a shortcut from inside a supporting app and a
widget via `requestPinAppWidget` both land on home and launch/
bind correctly; declining either leaves no trace; pinned shortcut
survives restart and app update; uninstalling the source app turns
pins into removable placeholders; non-default-launcher state
degrades visibly, not silently.

### WP6 — Profiles: work, Private Space, clones (M–L)

- Generic profile model already keyed by component + profile (M1);
  M2 makes the states real: work profile tab/section in drawer,
  pause/unpause work apps (paused = visible refusal on launch,
  M1 behaviour, now with an unpause affordance), work badge on
  icons, work widgets (WP2) and badges (WP3) keyed correctly.
- **Private Space (Android 15+)**: declare
  `ACCESS_HIDDEN_PROFILES`, hold `ROLE_HOME`, handle
  locked/unlocked/hidden as three distinct states with a separate
  drawer container. No leakage, ever: locked (or hidden) Private
  Space apps appear in **no** search result, badge, widget picker,
  icon-pack override list, diagnostics, or export. Unlock is the
  system's flow, never ours. This is a product-failure-grade
  obligation (RESEARCH.md §9), not a polish item.
- Clone/dual apps via profile APIs where the OEM exposes them as
  profiles; where it doesn't, say so. Secure Folder is not Private
  Space — do not claim it, do not special-case it.

Acceptance: work pause/unpause, tab, badges, and a work widget all
behave per profile; Private Space locked → zero trace in search/
badges/picker/export (checked by test + device checklist),
unlocked → apps launch from their container, hidden → container
itself absent; clone profile (if device exposes one) lists and
launches distinctly from the primary.

### WP7 — Gestures and custom actions (S–M)

- Configurable: double-tap, swipe up, swipe down, pinch (if
  reliable on device), each mappable to a small action set (drawer,
  search, settings, notifications*, lock screen via device-admin —
  **no**, see below, launch app, none). Defaults preserve M1
  behaviour (swipe up = drawer, swipe down = settings) so M1 users
  lose nothing.
- Swipe-down notifications needs `EXPAND_STATUS_BAR`: still an
  owner decision against the zero-permissions history (M1 chose
  zero). Default remains no new permission; the action exists only
  if the owner signs off (see permissions table).
- No AccessibilityService for gestures/double-tap-to-sleep/Recents
  tricks — ever (RESEARCH.md §5 Play policy, and our own line).
  Double-tap-to-lock is therefore not offered unless a
  permission-free path exists on device.
- `GestureNavContract` close animation behind a toggle, default
  off, device-tested per OEM; predictive back polish (drawer/
  folder/search/widget-resize all back-dismissable in stack order).

Acceptance: every gesture configurable and persistent; no gesture
fights page swipe, drawer scroll, widget touch (WP1 arbitration),
or drag; toggle-off restores M1 behaviour exactly; no new
permission ships without the owner's explicit sign-off recorded
here.

### WP8 — Search extras (S–M)

- Shortcut search: shortcut labels (host permission permitting)
  indexed alongside apps, results launch the shortcut; locked
  Private Space shortcuts excluded with their apps (WP6).
- User aliases: rename/alias any app for search (and optionally
  label display), stored locally, included in export (WP9). Core
  search already ranks aliases; M2 adds the editing UI + storage.
- Local frequency ranking: **opt-in**, off by default, launch
  counts stored on-device only, clearable in one tap, never
  exported, no `PACKAGE_USAGE_STATS`. Turning it off deletes the
  data, not just the ranking.
- Folder and settings search results; stored `SearchSession`
  instead of per-frame `query` (M1 gap) if profiling shows it
  matters at 300+ apps.

Acceptance: shortcut and alias hits rank sanely against app hits;
frequency off = no launch history exists on disk (verifiable);
clear actually clears; Private Space never leaks via any result
type; typing frame budget held with all extras on.

### WP9 — Backup / export / import v1 (M)

- Export: versioned ZIP via Storage Access Framework
  (`manifest.json` + `layout.json` + settings + aliases + per-icon
  overrides + custom icons). Canonical JSON inside, as core already
  produces (`rustyhome-export` envelope from M1 `persist.rs`).
- Import: validation before anything is applied — size caps,
  zip-slip rejection, schema/version check (future versions
  refused, as in M1), then atomic apply with an undo snapshot of
  the pre-import layout. A failed import changes nothing.
- Widgets are not portable: export stores provider + profile +
  span + cell, **not** `appWidgetId`s. Import re-runs the WP2
  bind/configure flow per widget (prompts acceptable per PLAN M2
  exit criteria); declined widgets leave labelled placeholders.
  Shortcuts revalidated; missing apps reported by name, kept as
  placeholders or dropped per user choice at import time.
- Exclusions by default: Private Space items, badge counts, search/
  frequency history, logs, diagnostics. Including Private Space
  layout (components only) is an explicit opt-in at export time
  with a plain-language warning.
- `allowBackup="false"` + data-extraction rules verified in the
  merged manifest (cloud excluded; D2D transfer per owner decision
  D5/open Q6 — default excluded until ruled otherwise). Manual
  export is the backup story; there is no other.

Acceptance: export → wipe data → import restores layout, folders,
dock, settings, aliases, overrides; widgets rebind via prompts and
work; a corrupted/hostile ZIP (zip-slip, oversize, future version)
is refused with the current layout untouched; undo restores the
pre-import layout; export file contains no Private Space, badge,
or history data unless explicitly opted in.

## Permissions table

M1 shipped with **zero** permissions. M2 adds declarations only
where the feature is impossible without them; each row is the
justification that goes in the README/privacy page. The CI manifest
allow-list is updated in the same commit as any addition — never
before, never silently.

| Permission / declaration | M2 decision | Justification |
|---|---|---|
| `BIND_APPWIDGET` | Declare (WP1/WP2) | Required to host widgets. Signature-level: declaring it grants nothing by itself — binding still needs the per-widget system prompt (`bindAppWidgetIdIfAllowed` → user consent) unless privileged. Consent is per widget, revocable by removing the widget. |
| `ACCESS_HIDDEN_PROFILES` | Declare (WP6) | Required for Private Space visibility as `ROLE_HOME` holder. Without it Private Space apps are simply invisible to us. Grants profile enumeration, not access to locked content. |
| Notification listener service | Declare service, **user-granted special access** (WP3) | Not a `uses-permission`; the user grants it in system settings, can revoke anytime. Off by default, count-only, in-memory, never reads notification content (CI grep gate). |
| Icon-pack / wallpaper `<queries>` intents | Narrow additions (WP4) | Package visibility for discovery only, scoped to the exact intents used. |
| `EXPAND_STATUS_BAR` | **Only on owner sign-off** (WP7) | Swipe-down notifications. M1 deliberately stayed at zero permissions; M2 default is still no. |
| `INTERNET`, `ACCESS_NETWORK_STATE` | **Never** | No network code exists; OS-enforced. Unchanged from M1. |
| `QUERY_ALL_PACKAGES` | **Still no** (D4) | `LauncherApps` + narrow `<queries>` proved complete on the owner's device in M0/M1. Widgets/packs/profiles must be shown complete without it on device (checklist below); if not, documented owner decision, not a drive-by. |
| `PACKAGE_USAGE_STATS`, AccessibilityService, `SYSTEM_ALERT_WINDOW`, `REQUEST_INSTALL_PACKAGES`, storage/media, `POST_NOTIFICATIONS`, boot, wake lock, foreground service | **Do not declare** | Not needed for any M2 feature; several are Play-sensitive and all violate the privacy-by-absence principle. |

## Known hard parts

1. **Widget overlay z-order.** Widgets are native Views above the
   GPUI surface, so GPUI can never draw over them. Drawer, folder,
   long-press menu, settings, search, and the drag ghost must all
   hide the widget layer (WP1 visibility rule) — a single missed
   surface means a widget floating over the drawer. Snapshot-hide
   (rasterize, hide, fade) is the fallback if plain hide/show
   flickers; a second overlay surface is the last resort.
2. **Touch arbitration.** Widget buttons and scrollable list
   widgets must receive touches untouched, while long-press on a
   widget must still offer move/resize/remove, and page swipe
   starting on a widget must still turn the page. Parent intercept
   with touch-slop + long-press timeout, cancelling cleanly into
   the widget; every rule here needs device testing against real
   widgets, not reasoning.
3. **Long-press menu over widgets.** The menu is GPUI-drawn, so
   showing it hides the very widget it acts on. Acceptable if the
   placeholder marks the spot; jarring if not. Same for resize:
   handles are native (WP1) precisely because of this.
4. **Per-frame geometry sync.** Page swipe translates every widget
   every frame. One batched transform call per frame, axis-aligned
   rects only; if SurfaceView z-order/transparency misbehaves on
   some OEM, TextureView compositing is the known-cost fallback
   (RESEARCH.md §5).
5. **Private Space leakage surface.** Search, badges, picker,
   export, diagnostics, icon overrides — each is a separate place
   to leak. The WP6 rule is "exclude at enumeration", not "filter
   at display", so new surfaces inherit safety.
6. **Icon-pack long tail.** Malformed XML/resources, packs that
   assume Nova-specific behaviour, huge drawables. Fallback is
   always the stock icon; the drawer must never wait on a pack.
7. **OEM variance.** Private Space/clone exposure, gesture-nav
   contract, widget host quirks differ Pixel vs Samsung. The
   device checklist is the evidence; emulator results don't count
   for any of it.

## Device-test checklist

Owner device first, then Pixel + Samsung (or available OEMs) per
PLAN M2 exit criteria. Record device/Android version with results.

- [ ] Widgets: place clock/calendar/music/list/configure-activity
      widgets; bind prompt, configure, cancel-at-each-step (no
      leaked IDs), resize to min/max, move across pages, remove.
- [ ] Widget touch: buttons tap, list widget scrolls, long-press
      offers move/resize/remove, page swipe starting on a widget
      turns the page, drawer/folder/menu/settings/search show no
      widget above the GPUI layer.
- [ ] Widget survival: reboot, process death (Don't-keep-activities
      / force-stop), provider app update, provider uninstall →
      placeholder.
- [ ] Pinning: pin shortcut + pin widget from inside supporting
      apps, decline both, non-default-launcher degradation.
- [ ] Badges: off = nothing held; on = counts match shade incl.
      groups and badge-disabled channel; disable clears; revoke in
      system settings clears; Private Space app never badged.
- [ ] Icon packs: two real packs apply, unmapped compositing,
      malformed pack degrades, per-icon override, switch back to
      none, drawer scroll still smooth.
- [ ] Profiles: work pause/unpause/tab/widget/badge; Private Space
      locked (zero trace in search/badges/picker/export), unlocked,
      hidden; clone profile if exposed.
- [ ] Gestures: each remapped action fires, defaults unchanged,
      no fights with swipe/drag/widget touch, back stack order.
- [ ] Search: shortcut/alias/folder hits, frequency opt-in on/off/
      clear, diacritics still hit, 300+ apps typing smooth.
- [ ] Backup: export → wipe → import restores; widget rebind
      prompts; hostile ZIP refused untouched; undo works; export
      inspected for excluded data.
- [ ] Budgets: cold/warm start, drawer scroll, idle PSS, APK size
      still within PLAN M0/M1 budgets with widgets placed and
      badges on; idle home = zero scheduled frames.
- [ ] Manifest: merged-manifest permission list matches the table
      above exactly; no `INTERNET`, no `QUERY_ALL_PACKAGES`.

## Status checklist

Integrator fills this in as work lands; unchecked = not done, no
partial credit without a note.

- [x] WP1 widget overlay architecture — FrameLayout overlay, dp-rect
      sync from GPUI, hidden under drawer/folder/menu/settings/pin;
      resize/move via long-press menu (no native drag handles yet)
- [x] WP2 widget picker + bind/configure — picker screen, allocate →
      bindAppWidgetIdIfAllowed → system prompt → configure → place;
      cancel deletes the id
- [x] WP3 badges (opt-in, count-only) — listener service, group
      dedupe, canShowBadge respected, dot/number, folder totals;
      never reads notification content
- [x] WP4 icon packs (`appfilter.xml`) — discovery, mapping +
      iconback/mask/upon compositing, per-app override picker,
      cache-key integration; core parser unit-tested
- [x] WP5 pinning (shortcuts + widgets) — confirm-pin intents with
      GPUI prompt, pinned shortcut placements, pin-to-home from menu
- [~] WP6 profiles — ACCESS_HIDDEN_PROFILES declared, work-profile
      enumeration/badging from M1; pause toggle bridge exists but no
      UI yet; Private Space states unverified on device
- [~] WP7 gestures + custom actions — in progress (M3 increment,
      track A); M1 gestures only on main
- [~] WP8 search extras — in progress (M3 increment, track B);
      not started on main
- [~] WP9 backup/export/import v1 — in progress (M3 increment,
      track C); SAF export/import of layout JSON shipped in 0.2.0
      (atomic apply, imported widgets dropped for re-bind; format
      spec in [BACKUP-FORMAT.md](BACKUP-FORMAT.md)); no ZIP, no
      undo, no rebind prompts yet
- [x] Permissions table verified against merged manifest (CI gate)
- [x] TalkBack G1/G2 (quality-prep audit): cells have on_click
      activation; optional visible options buttons open menus
      without long-press (Settings toggle, default off)
- [ ] Device-test checklist run and recorded (device + Android
      version per run)
- [ ] M2 exit criteria in PLAN.md signed off item by item
