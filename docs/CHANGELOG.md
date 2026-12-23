# Changelog

All notable changes to rustyhome. Format loosely follows
[Keep a Changelog](https://keepachangelog.com/); versions follow the
scheme in [RELEASE.md](RELEASE.md)
(`versionCode = major*10000 + minor*100 + patch`). Release-note
wording rules: [RELEASE-NOTES-TEMPLATE.md](RELEASE-NOTES-TEMPLATE.md).

## [0.12.3] — 2026-12-23 (versionCode 1203)

- Feed (-1 panel) visible degradation + fallback. Context:
  rustyfeed's native library failed to load (undefined
  `android_main`), so its overlay bind died and the panel path
  failed with nothing useful shown. Now: the overlay bridge
  tracks the attached window token and re-attaches
  (`windowAttached2`) on resume/open/bind-again/scroll-start
  when the activity window changed or attach went stale,
  instead of talking to a dead window. A queued open that
  gets no connect within 5 s, a provider death, null binding,
  or an attach/reattach/open failure degrades visibly:
  Settings → Feed → "Open feed now" opens the provider's own
  activity (rustyfeed: `dev.rustyhome.feed/.MainActivity`),
  and the hint panel offers "Open … app" / "Retry panel".
  Settings and diagnostics status lines name the last failure
  stage (bind/connect/null_binding/attach/reattach/open/
  provider_died/disconnected/connect_timeout/not_installed/
  fallback). Canonical `overlayStatusChanged` bit 0
  (overlay attached/present) is no longer misread as panel
  open — open/closed comes from scroll-progress endpoints,
  so an attach report cannot poison the first swipe or
  cancel a queued open. Same three permissions, no
  INTERNET. Not device-verified yet.

## [0.12.2] — 2026-12-22 (versionCode 1202)

- Feed (-1 panel) accessibility fix ("rustyfeed is not
  accessible in rustyhome"): the provider list is now refreshed
  when Settings opens, at shell start, on package changes and
  whenever the selected provider is missing from the cached
  list, so Settings no longer claims "rustyfeed — not
  installed" from an empty/stale list. The selected provider is
  bound eagerly at shell start and on resume (explicit Off
  respected), and an open requested before the provider
  connects is queued and fired on connect instead of being
  dropped — the first swipe after start/update works.
  Settings → Feed shows an accurate installed/selected/
  bound/connected status line with the last error, and gains
  an explicit "Open feed now" action as a fallback to the
  swipe. Provider death/disconnect/null-binding/attach
  failures are visible (status + diagnostics) instead of
  silent. Manifest `<queries>` now also names
  `dev.rustyhome.feed` explicitly. Same three permissions, no
  INTERNET. Not device-verified yet.

## [0.12.1] — 2026-12-21 (versionCode 1201)

- Feed (-1 panel) scroll fix, launcher side: while the feed is
  open, pans reaching the launcher no longer fire home gestures
  underneath it (shade/Apps/page turn); a leftward swipe closes
  the feed. The provider-side window-type fix is rustyfeed
  0.2.1 (panel was behind the launcher window for input).

## [0.12.0] — 2026-12-20 (versionCode 1200)

Discovery feed layer: ILauncherOverlay (-1 panel) client.
Settings → Feed: Off (kill switch) / provider picker;
default provider rustyfeed (Reddit + Wykop companion,
separate app, own INTERNET permission) when installed,
install hint panel otherwise; other WINDOW_OVERLAY
providers (e.g. Neo Feed) selectable. Swipe right on the
first screen forwards progress; Back/Home closes; provider
death is safe. rustyhome itself stays offline (same three
permissions). Not device-verified yet.

## [0.11.0] — 2026-12-20 (versionCode 1100)

Owner batch: search actions, gesture actions, quick access
menu, encrypted backup sync, Settings polish with diagnostics
as a sub-screen, missing-icon fixes, performance for old
devices. Not device-verified yet.

### Added

- Apps search actions: calculator (safe parser, tap copies),
  local unit conversions, `timer 5m` / `alarm 7:30` (clock app
  intents), system settings keywords (`wifi`, `battery`, …),
  `call <number>` / `message <number>` (dialer/messenger
  prefilled on tap, nothing sent), `search …` web search in
  the browser on tap only. Offline, early-reject, ordinary app
  search unchanged. No contacts access, no new permissions.
- Quick access menu: instant popup of pinned actions
  (calculator, torch, camera, Settings, search by default),
  Quick menu icon, Home options, configurable gesture
  (double-tap empty space by default), long-press pin to
  remove, pin apps from Apps long-press. Pins on-device only.
- Gesture actions: Quick access, Search, Torch, Camera,
  Calculator, Sleep (honestly unsupported without device
  admin/accessibility) added to every gesture slot; edge
  swipes from left/right configurable (default Quick access)
  and recognised; two-finger slots configurable but GPUI's
  recognizer does not report finger count yet, so they do
  not fire — labelled in Settings.
- Encrypted backup sync: export/import `.rhb`
  (AES-256-GCM, PBKDF2-HMAC-SHA256 600k, random salt/IV,
  versioned header, passphrase never stored), auto-backup
  folder via SAF with persisted grant and one-tap encrypted
  write (newest 5 kept). No cloud, no INTERNET; only
  ciphertext reaches the chosen folder. Auto-backup is
  user-triggered because the passphrase is never stored.
- Low-end mode (Settings → Performance): flat scrims, no
  shadows/page-slide/parallax, smaller icons; manual toggle
  plus slow-frame hint, never silent. Icon rendering capped
  (256px) and adaptive/themed/masked icons audited.

### Changed

- Settings reorganised into friendlier sections with icons
  and search; all debug/diagnostics moved to a Diagnostics
  sub-screen behind one Settings row, Back returns.
- Missing/invalid icons render a coloured initial-letter
  tile instead of blank/ghost; icon cache keys can carry
  pack/theme versions for invalidation.

## [0.10.3] — 2026-12-20 (versionCode 1003)

Owner device report on 0.10.x: "Widget not visible message
is not needed. Now the widgets works fine." Widgets are
confirmed working on the owner's device (panel windows,
0.10.0+).

### Changed

- Removed the "Widget not visible — stage=… " placeholder
  text and the matching status toast. The placeholder rect
  (subtle background, tap/long-press menu target) remains
  under a widget with truly no content, but carries no
  text, so nothing shows through transparent areas of a
  working widget. Widget stage/error detail stays in
  Settings diagnostics only.

## [0.10.2] — 2026-12-20 (versionCode 1002)

Owner feedback: creating a screen by moving right should still
be possible — first move shows the message, moving right one
more time creates the screen and shows that it was created.

### Changed

- Two-swipe screen creation: swiping past the last screen
  shows "Swipe right again to create a new screen" and arms a
  4 s confirm window (the toast lifetime); a second swipe
  inside the window creates the screen, navigates to it, and
  shows "Screen created — screen N of M". An expired hint
  re-arms instead of creating; leaving the last screen
  disarms it. The + button and home options still create
  directly, with the same "Screen created" message.
  Not device-verified yet.
- Add-widget page performance: opening no longer blocks on
  provider enumeration. Root cause: every open enumerated all
  profiles and, per provider, loaded its preview image
  cross-package, rendered + PNG-encoded + base64'd it, then
  Rust decoded every icon and painted every row. Now: Java
  provider cache (5 min, profile/lock fingerprint, background
  prewarm at attach), icon-only at 64px/160dpi instead of
  preview images, shell cache across opens, instant open with
  "Loading widgets…" skeleton + deferred load after first
  paint, rendered rows capped at 60 (search narrows), picker
  load timing in diagnostics. Not device-verified yet.
- Apps display modes: one button in Apps cycles Alphabetical
  groups -> By usage (Today / This week / This month /
  Later-never, rolling windows from local last-opened times
  recorded only for launches through rustyhome, clearable in
  Settings, never exported) -> Install date newest -> oldest
  (firstInstallTime; unknown sorts last). Switching is a pure
  re-presentation of enumerated entries (immediate, no
  re-enumeration/icon reload), persisted; search stays flat
  relevance order in every mode.

## [0.10.0] — 2026-12-20 (versionCode 1000)

Owner's 0.9.0 device report: "In apps can we add groups and
remove close. Widgets are still not showing up."

### Fixed

- Widgets: root cause of every round found. NativeActivity's
  `Window.takeSurface()` means the window view hierarchy no
  longer draws into the surface GPUI/wgpu owns, so the
  `addContentView` widget layer measured/laid out/touch-
  dispatched but never drew a pixel (0.2.0–0.9.0). Each widget
  now lives in its own `TYPE_APPLICATION_PANEL` sub-window over
  GPUI (no new permission); editor chrome uses
  `TYPE_APPLICATION_ATTACHED_DIALOG`. Verification requires
  the panel added (`panel_not_added` stage); placeholder always
  shows exact `stage=` + id + provider. See
  [WIDGET-PANELS.md](WIDGET-PANELS.md). Not device-verified yet.
- Diagnostics v2 in Settings with user-initiated Copy/Share
  diagnostics (clipboard / ACTION_SEND only, local otherwise):
  device/Android, panel counts/token/rect/error, per-widget
  provider_info.

### Added

- Apps groups: browse is grouped — "On home screen",
  alphabetical letter groups (diacritic-folded), one group per
  non-personal profile; collapsible headers with counts,
  collapsed state persisted in shell prefs (not backup).
  Search stays flat relevance order across all groups,
  ignoring collapsed state.

### Changed

- Apps Close button removed; Back, pull-down and Home close
  Apps.

No permission change (exactly three, no `INTERNET`).

## [0.9.0] — 2026-12-18 (versionCode 900)

Owner's 0.8.0 device report: "Widget now disappear" (PV widget,
previously stuck on "Loading widget…"). Root cause: 0.8.0 hid
the placeholder as soon as a RemoteViews update produced any
child — before attach/layout, without checking the child showed
anything — and loaded/received state then latched forever on
both sides, disabling recovery. A blank/transparent/empty/
detached native view therefore left neither content nor
placeholder nor a menu target. Not device-verified yet. No
permission change (exactly three, no `INTERNET`).

### Fixed

- Apps menu scrolling: the virtualization spacer divs were flex
  children with default shrink, collapsing to zero, so GPUI's
  measured content height was ~one window and its clamp reset
  the pan-driven offset toward 0 every frame. Apps now uses a
  shell-owned offset with manual window painting (no GPUI
  overflow container/spacers); fling momentum end delta no
  longer dropped. Diagnostics show Apps pan counts, blocked
  reasons and offset before/after.
- Widgets never disappear: the placeholder hides only when the
  native view is verified visible with content (in the overlay
  layer, attached, `VISIBLE`, alpha > 0, measured > 0,
  childCount > 0 and at least one visible content descendant —
  non-empty text, image, non-transparent background, …). Empty
  or transparent provider layouts keep the placeholder.
- Loaded state is reversible: views becoming empty/no-content/
  detached/invisible/unmeasured, view removal/recreation,
  refresh, repair, errors and stale-binding validation (now run
  on every sync, not only at view creation) all restore the
  placeholder via the new `widget_unloaded <id> <stage>` event
  and re-arm replay/nudge/recreate recovery. Placements are
  never pruned by any of this.
- Overlay removal repair: sync/attach re-add host views that are
  no longer in the overlay layer (previously sync only
  repositioned a detached view), re-parenting removes from any
  `ViewGroup` parent, and the shell force-resyncs periodically
  even when every widget is verified.
- A blank native view no longer swallows touches invisibly:
  while unverified, tap/long-press opens the widget menu
  (Refresh / Repair / Remove) instead of clicking through to
  the provider. Diagnostics gain `verified=`, `content_count=`,
  `desired_visible=`, `last_reported=` and the probe stage.
### Changed

- Context menus are small anchored popups, not full-screen
  sheets (owner feedback on 0.8.0): long-pressing an app,
  shortcut or folder icon (home, dock, Apps/search, folder
  contents), a widget, or empty home space opens a compact card
  next to the item — clamped to the screen, flipping above
  dock/low icons, scrolling internally when long — over a light
  scrim that leaves the wallpaper visible. Tap outside or Back
  dismisses. All existing actions are kept. Large lists
  (folder contents, Apps, Settings, widget/icon pickers) and
  decision/input dialogs (agent approval, alias editor,
  pin/rebind prompts) keep their full-width form; those sheets
  also dismiss on an outside tap now, except the agent prompt,
  which still needs an explicit Allow/Deny.

## [0.8.0] — 2026-12-18 (versionCode 800)

Owner's 0.7.0 device report: "I'm still seeing loading widget,
drag and drop is not working." Root causes found in code (below);
not device-verified yet. No permission change (exactly three,
no `INTERNET`).

### Fixed

- Drag and drop: claiming a long press opens the menu, and a
  modal un-renders the body — including the cell canvas that
  claimed the press — while a claimed long press suppresses the
  pan stream. Moved/Ended therefore arrived only at the root
  canvas and were dropped on a key mismatch, so drag could
  never start (and the leaked long-press state poisoned later
  holds). Moved/Ended now route state-authoritatively via the
  root canvas; pan-drag hijack by a merely-claimed long press
  is gated; silent failure points now record diagnostics.
- Widgets stuck on "Loading widget…": a null RemoteViews
  placeholder call counted as delivery, stopping recovery;
  stale/unbound/provider-mismatched bindings (e.g. created
  under broken versions) were indistinguishable from loading;
  `widget_gone` deleted the placement. Now: only real
  RemoteViews count as loaded (`widget_views` event, placeholder
  off once loaded), sync validates bound-id membership and
  expected provider (`stale_binding` / `provider_mismatch`
  stages), placements are kept, and the widget menu gains
  **Repair / rebind widget** (fresh binding swapped into the
  same rect, old binding deleted). Periodic overlay re-sync
  while any widget is unloaded.

### Added

- **Move (tap destination)** in every app/folder/shortcut menu:
  tap-to-place move mode with banner, highlighted empty cells,
  page change while moving, Back/Cancel to abort — a guaranteed
  path needing only taps.
- **rustyhome test widget**: built-in self-test provider in the
  widget picker proving picker → bind → RemoteViews → overlay
  on device.
- Widget diagnostics: `bound=`, `expected=`, `measured=`,
  `window_visibility=` per widget.

## [0.7.0] — 2026-12-18 (versionCode 700)

Agent-native support plus the owner's 0.6.0 device-feedback round:
"Widgets are not loading still", "Scrolling in apps is not
working", "Back button/gesture should go back not close app",
"Search should exist in widget and other elements", settings
icons, "Drag and drop should work", slow first load, and no
auto-created screens. Not device-verified yet. No permission
change (exactly three, no `INTERNET`).

### Added

- Agent-native local API ([AGENT.md](AGENT.md)): exported
  Messenger service `dev.rustyhome.action.AGENT_SERVICE`,
  JSON-RPC methods to observe (screens/layout/apps/widgets/
  settings), rearrange (move/folders/pages/widgets/settings/
  gestures, validated + undoable), present declarative home
  cards (closed component catalog), and launch. Capability
  grants observe/present/rearrange/launch with in-launcher
  prompt (allow once / always / deny), revocation and audit log
  in Settings -> Agent access, agent actions marked, locked
  Private Space redacted. MCP-style tool schema in
  [agent-tools.json](agent-tools.json). AppFunctions not adopted:
  callers need privileged `EXECUTE_APP_FUNCTIONS` (system
  assistants only) and Kotlin/KSP + compileSdk 37.
- Search/filter in the widget picker, icon picker, Settings
  sections, and large folders.
- Icons on Settings sections/rows by default, with a Settings
  toggle to disable them.

### Fixed

- Widgets not loading: host now listens from activity create
  and never stops on pause (bind/configure pausing dropped the
  provider's first RemoteViews); create/recreate/resume trigger
  a stop/start replay of stored views plus a provider update
  nudge; blank views are recreated with backoff; create
  failures keep the placement and show the failing stage on the
  placeholder instead of deleting the widget. Per-stage widget
  diagnostics (spec/info/create/attach/views/rect/errors).
- Apps scrolling: GPUI overflow containers do not consume touch
  pans (mouse hit test), so the root pan now drives the visible
  list offset directly, with momentum and overscroll-only
  pull-down-to-close. Same for Settings/widgets/icon lists.
- Back button/gesture: Android back callback queues a `back`
  event and never finishes the activity; shell pops the layer
  stack (prompt/menu/folder/Apps/Settings -> home), home root
  is a no-op.
- Drag and drop: pan events start/move/drop drags when
  long-press move phases do not stream; target highlight, edge
  page turn, Back cancels.
- First load: layout/shell render first; app enumeration, icon
  decode and shortcut sweep run as timed stages after the first
  frame, with a startup timing breakdown in diagnostics.
- Swiping past the last screen no longer creates a screen; a
  transient hint ("Last screen — swipe right / tap + to create
  a new screen") shows instead. Creation is explicit (+ / home
  options).

## [0.6.0] — 2026-12-18 (versionCode 600)

Owner device report on 0.5.0: "Gausters, widgets and wallpaper
are not working still." Root cause found for gestures (and the
long-press entry points to widgets/wallpaper): GPUI's touch
recognizer never streams mouse down/move/up for a finger — a tap
synthesizes down+up at release, a pan arrives as ScrollEvents, a
hold as a claimable LongPressEvent — while the shell's swipe,
page-turn, long-press and drag logic waited for mouse streaming,
so on device only taps and list scrolling worked. Not yet
device-verified; diagnostics below exist so the next report is
precise. No permission change (exactly three, no `INTERNET`).

### Fixed

- Touch gestures: pans via root scroll accumulator (swipe up/down
  64px, page turn 48px finger-tracked, Apps pull-down-to-close),
  long-press via claimed LongPressEvent per cell (menu, drag,
  drop; empty-space home options), momentum ignored.
- Wallpaper: offset synced on every Home render and force-resynced
  periodically; home scrim 15% -> 10%; theme
  `windowIsTranslucent`; wallpaper flags/format re-asserted on
  resume (surface recreation could reset holder to opaque).
- Widgets: overlay spec force-resynced periodically (stale spec
  after recreation/picker return); placeholder under a missing
  native host view is now a tap target opening the widget menu.
- Pruning a folder whose items are all pruned no longer leaves
  the dissolved survivor placed.

### Added

- Settings -> "Touch, wallpaper & widget diagnostics" (local
  display only, never logged/persisted/exported): version, last
  24 touch/gesture events with fired/no-fire reasons, wallpaper
  and widget overlay state incl. exact overlay spec last sent.
- Drag-alternative layout APIs in core (folder create/reorder/
  extract, move/swap/nudge to cell, page moves) with property
  tests; folder menu gains Move earlier/later in folder.
- DEVICE-TEST rewritten as a gestures/widgets/wallpaper
  diagnostic; host perf harness expanded (host numbers only).

## [0.5.0] — 2026-12-18 (versionCode 500)

Post-0.4.0 increment: backup/rebind persistence, shortcut sweep,
locked-profile hardening, accessibility and polish. No permission
change (exactly three declared, still no `INTERNET`); not
device-verified yet.

### Known issues (owner device report, 2026-12-18)

- **Gestures, widgets and wallpaper still do not work on the
  owner's device.** The 0.4.0 standard-gestures and wallpaper
  changes (and everything in this release) did not fix them there.
  Device model/Android/OEM and the exact failure modes are being
  collected with the diagnostic in
  [DEVICE-TEST.md](DEVICE-TEST.md); until that passes, do not
  describe these three as working.

### Added

- Gesture settings travel in backup: export writes the envelope's
  optional `gestures` object, import applies it when present (an
  older export without it leaves current gestures untouched), and
  import undo restores the previous gestures. `gestures.txt` is
  byte-compatible with 0.4.0 (core-owned types now).
- The widget-rebind queue persists in `widget-rebind.json`:
  saved before the first restore prompt and on every queue
  mutation (including the in-flight spec while a bind runs, so a
  crash mid-bind re-prompts it), cleared when empty, on undo and
  on reset. Restarting reopens the prompt with placeholders; a
  corrupt queue file is discarded whole with the layout untouched.
- App shortcuts in unified search come from a platform sweep of
  every app's enabled dynamic/manifest/pinned shortcuts (at
  startup and on shortcut/profile/package events, coalesced per
  event burst), replacing the previous set wholesale; pinned
  placements still included. A sweep-cap truncation shows a
  status note.

- Accessibility/polish: only the topmost overlay is rendered and
  TalkBack-traversable (modal layers), dialog roles/labels and
  contextual close labels, Settings → Accessibility → Reduce
  motion switch (gates page-swipe slide and wallpaper parallax;
  system setting not exposed by the platform bridge yet),
  Apps/Search section summary + empty states, drag-to-edge
  page-turn affordance, page-indicator group label.
- Hardening tests (structured fuzz over all decoders, caps,
  unicode) and a host-only search perf harness
  (`scripts/perf/search-host.sh`); no device numbers claimed.

### Changed

- Locked Private Space hardening in the shell: profile
  lock/pause/remove events drop that profile's cached
  app/icon/shortcut rows immediately and re-list profiles, apps
  and the shortcut sweep; locked private apps are not shown
  (Apps, search, home/folder cells, widget placeholders) or
  searchable, and a locked profile with a hidden entrypoint gets
  no row in Settings' profile list.

### Fixed

- Search session narrowing no longer collapses duplicate app
  entries (same app id, different labels) onto the first entry.
- A pasted query with millions of repeated tokens no longer
  overflows the search score (token cap + saturating arithmetic).
- Search normalization folds Turkish dotted capital İ and the
  Vietnamese horn vowels ơ/ư (including toned forms), so
  "istanbul" matches "İstanbul" and "pho" matches "Phở".
- Backup JSON decoding is no longer quadratic on long strings
  (the parser revalidated the remaining input per character).

## [0.4.0] — 2026-12-17 (versionCode 400)

Owner-feedback release: first on-device verdict on 0.3.0
(2026-12-17) asked for home screens, HOME always returning home,
Apps and Search as one surface, Settings as an app rather than a
button, a visible wallpaper, and standard launcher gestures.
Implemented in code; **not device-verified yet** — checklist in
[DEVICE-TEST.md](DEVICE-TEST.md).

### Added

- Multiple home screens (pages): swipe left/right between pages,
  page indicator, add/remove page from the long-press home
  options.
- Standard gestures: swipe up opens Apps, swipe down expands the
  notification shade, swipe left/right changes page, long-press
  on empty home space opens home options (add page, widget,
  wallpaper, settings), double-tap action configurable in
  Settings.

### Changed

- HOME always resets to the home screen, from Apps, search,
  folders and Settings alike. Back likewise closes open layers
  back to home.
- Apps and Search are one surface: a search field on top of the
  all-apps list. There is no separate Search screen.
- rustyhome Settings is an app, not a button: it appears in the
  Apps list and as a seeded icon on the home screen; the home
  header buttons are gone. Opening Apps is the swipe-up gesture
  (or an icon placed on the home screen).

### Fixed

- Wallpaper not showing: the GPUI surface was opaque and the
  scrim over it too heavy. The surface is now transparent so the
  system (including live) wallpaper shows through.

### Privacy / permissions

- One new declared permission, on explicit owner request
  (2026-12-17, standard swipe-down gesture):
  `EXPAND_STATUS_BAR`. It is a normal-protection permission,
  auto-granted at install, and grants no data access — it only
  lets the app expand the notification shade. Exactly three
  declared permissions in total; still no `INTERNET`, no
  `QUERY_ALL_PACKAGES`. See [PRIVACY.md](PRIVACY.md).

### Known issues

- Recents / quick-switch stays the system gesture. A third-party
  launcher cannot own it without an AccessibilityService, which
  rustyhome does not use; nothing here intercepts it.
- Nothing in this release is device-verified yet; the numbered
  checklist in [DEVICE-TEST.md](DEVICE-TEST.md) is the test.

## [0.3.0] — 2026-12-17 (versionCode 300)

M3 increment in [M3-PLAN.md](M3-PLAN.md), cut on the owner's
continue-autonomously instruction. Features below are wired in code
and covered by host tests and CI; none is device-verified yet.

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
  this release.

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
