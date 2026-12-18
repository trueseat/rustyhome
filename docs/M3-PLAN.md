# rustyhome M3 — implementation plan (this increment)

Date: 2026-12-17. Companion to [PLAN.md](PLAN.md) (M3 scope/exit
criteria: polish and release), [M2-PLAN.md](M2-PLAN.md) (work
packages and status), [PERFORMANCE.md](PERFORMANCE.md), and
[ACCESSIBILITY-AUDIT.md](ACCESSIBILITY-AUDIT.md).

Entry state, honestly: signed **0.2.0 / versionCode 200** released
2026-12-15 (main `7c2c901`) and live in the owner's F-Droid repo
([FDROID.md](FDROID.md)). M2 WP1–WP5 landed; WP6 is partial (work
profile basics, Private Space states unverified on device); WP7/WP8
had not started and WP9 was partial when 0.2.0 shipped — M2 exit
criteria in PLAN.md were **not** signed off item by item, and the
device-test checklist in M2-PLAN.md has not been run and recorded.
This increment therefore does two things at once: finishes the
carried-over M2 work packages, and starts the M3 polish/release
hardening. It does not by itself reach the PLAN.md M3 exit criteria
(v1.0.0, budgets met on reference devices, external tester,
signing-key backup confirmed in two places) — those stay open below.

Integration status (2026-12-17, after the four track merges plus
the integration-wiring change): tracks A/B/C/E/G and the wired
subset of F are connected end to end in code — platform JNI for the
new Java bridges, shell handling of every new event, search extras,
backup ZIP/undo/rebind — and covered by host tests. None of it is
device-verified yet: the device-test checklist, TalkBack pass and
perf measurements below remain the gate for calling any of it done.

Status update (2026-12-18): signed **0.3.0 / versionCode 300**
shipped 2026-12-17 (main `d0ad61d`), then signed **0.4.0 /
versionCode 400** shipped the same day (main `dfb6f01`, tag
`v0.4.0`) as the owner-feedback release — multiple home screens,
HOME always returns home, Apps/Search as one surface, Settings as
an app, transparent wallpaper surface, standard gestures
([CHANGELOG.md](CHANGELOG.md)). The `EXPAND_STATUS_BAR` sign-off
this plan was waiting on **was given** with that feedback (owner
request for standard gestures, 2026-12-17): swipe-down now expands
the notification shade and the declared permission set is exactly
three (see [PRIVACY.md](PRIVACY.md)). Shipping is not verification:
none of 0.3.0/0.4.0 is device-verified yet, the
[DEVICE-TEST.md](DEVICE-TEST.md) checklist is unrun, and the M2/M3
exit criteria below remain unsigned — the checklist reflects that.

Status update (2026-12-18, later): signed **0.5.0 / versionCode
500** shipped (main `e215c4a`): gestures travel in backup, the
widget-rebind queue persists across restarts, unified search uses
a platform shortcut sweep, locked Private Space hardening in the
shell, modal-only-topmost overlays, Settings → Accessibility →
Reduce motion. **The owner then reported gestures, widgets and
wallpaper still do not work on his device** — so those three are
broken-on-owner-device, not merely unverified, and
[DEVICE-TEST.md](DEVICE-TEST.md) is now a diagnostic for exactly
them (exact steps, expected toasts, diagnostics line, device/
Android/OEM questions) plus brief 0.5.0 items and 0.6.0
placeholders (a11y targets, clear-query, confirmations, folder
reorder). No M2/M3 exit criterion is signed off by shipping 0.5.0.

Hard constraints unchanged: GPUI only (D1); no telemetry, reporting,
ads, internet, or log scraping; no `INTERNET` or
`QUERY_ALL_PACKAGES`, ever; no AccessibilityService, overlay windows,
or usage-stats requirement. Licence and repo-public timing are owner
decisions still pending — nothing in this increment changes either.

## Tracks in this increment

Parallel tracks, one branch each; the integrator merges and fills in
the status checklist as work lands. Unchecked = not done, `[~]` = in
progress or partial, no partial credit without a note.

### A. Gestures and custom actions (M2 WP7, carried over)

Scope and acceptance as written in
[M2-PLAN.md WP7](M2-PLAN.md#wp7--gestures-and-custom-actions-sm):
configurable double-tap / swipe up / swipe down / pinch mapped to a
small action set, M1 defaults preserved, no gesture fights page
swipe, drawer scroll, widget touch, or drag.

- `EXPAND_STATUS_BAR` (swipe-down notifications): owner sign-off
  given 2026-12-17 via the standard-gestures request; shipped in
  0.4.0 as the third declared permission (normal level, no data
  access). Before 0.4.0 the action was absent, as planned.
- No double-tap-to-lock via AccessibilityService or device admin.
- Predictive-back / `GestureNavContract` work only behind a toggle,
  default off, device-tested.

### B. Search extras (M2 WP8, carried over)

Scope and acceptance as written in
[M2-PLAN.md WP8](M2-PLAN.md#wp8--search-extras-sm): shortcut search,
user aliases (editing UI + storage, included in export), opt-in local
frequency ranking (off by default, clearable, never exported, turning
it off deletes the data), folder/settings results.

- Locked Private Space apps/shortcuts must not leak into any result
  type (WP6 rule: exclude at enumeration).
- Typing frame budget held with all extras on (PERFORMANCE.md B7,
  still proposed/not owner-ratified).

### C. Backup / export / import completion (M2 WP9, carried over)

Wired state: export envelope v3 (layout + settings + aliases,
widget specs without host ids) in both a ZIP container
(`manifest.json` + `layout.json`) and single-JSON form; old v1/v2
exports and bare layout objects still import. Import validates
end-to-end, persists an undo snapshot before replacing anything,
reports missing apps, and queues widget specs for per-widget
rebind prompts with home-screen placeholders. Private Space items
are excluded by default (positively-identified profiles only) with
an explicit opt-in switch and warning; work/clone profiles travel.
Hostile input (oversize, future version, malformed JSON, zip-slip,
unknown ZIP entries, forbidden history keys) is refused with the
current layout untouched. Details: [BACKUP-FORMAT.md](BACKUP-FORMAT.md).
Known limits at 0.3.0/0.4.0: the rebind queue was in-memory
(restart dropped it). Since 0.5.0 the queue persists in
`widget-rebind.json` (saved before the first prompt and on every
mutation, corrupt file discarded whole) and gesture settings
travel in the envelope; there is still no per-missing-app choice
UI beyond the report. None of this is device-verified, and
widgets are reported broken on the owner's device (see above).

### D. Docs / release / perf hardening (this track)

- This plan; PLAN.md/M2-PLAN.md status made honest (WP7/WP8/WP9 in
  progress, M2 exit not signed off).
- README install/verify instructions; privacy page corrected to the
  shipped permission set; backup format documented as implemented.
- Release-notes template + changelog
  ([RELEASE-NOTES-TEMPLATE.md](RELEASE-NOTES-TEMPLATE.md),
  [CHANGELOG.md](CHANGELOG.md)). The 0.3.0 draft target shipped
  2026-12-17, followed by 0.4.0 the same day; version literals
  changed only in the release changes themselves
  ([RELEASE.md](RELEASE.md)).
- Perf/a11y docs updated with current status; no new numbers claimed
  without a device run (PERFORMANCE.md validity rules).

### E. Drawer virtualization

Known gap since M1: the drawer renders every app; at 300+ apps this
costs frame time and pollutes the TalkBack tree (audit G3). Render
only the visible window (plus a small overscan), keeping incremental
search, profile sections, and scroll position behaviour unchanged.

Acceptance: drawer scroll and search typing budgets
(PERFORMANCE.md B3/B7) measured on device before/after with a large
app set; TalkBack traversal length bounded by the visible window;
no regression in icon-cache behaviour or profile badging.

### F. Accessibility follow-through

G1/G2 from [ACCESSIBILITY-AUDIT.md](ACCESSIBILITY-AUDIT.md) landed in
quality-prep (cell `on_click` activation; optional visible options
buttons). Remaining register items are this track's backlog, in
audit order: G3 scroll actions/tree size (with track E), G4 status
announcements, G5 search-field value/results, G6 modal overlays,
G7–G11 targets/state/headings/drag alternatives/collection
semantics, G12 font scale, G14 contrast, G15 reduced-motion gate for
any new animation, G16 adapter-failure surfacing.

Acceptance is the audit's device verification checklist run with
TalkBack on a real device, recorded with device/Android version —
static review alone does not close any item.

### G. Widget native resize/move handles

WP1 shipped resize/move via the long-press menu; native drag handles
in the widget layer (frame + handles as Android Views above the
widget, GPUI placeholder/ghost at target cells during drag) were
deferred. This track adds them without regressing the WP1 geometry
contract or touch arbitration (widget buttons/scroll untouched,
long-press still offers move/resize/remove, page swipe starting on a
widget still turns the page).

Acceptance: resize to provider min/max by dragging handles, move
across cells/pages, cancel restores the original span/position, no
leaked widget IDs, idle home still schedules zero frames.

## Status checklist

- [~] A. WP7 gestures + custom actions — configurable gestures
      wired (`gestures.txt`, and in backup export since 0.5.0);
      **reported not working on the owner's device 2026-12-18**;
      `EXPAND_STATUS_BAR` sign-off given 2026-12-17 and shipped in
      0.4.0 (swipe-down shade); device verification pending
- [~] B. WP8 search extras — wired: aliases (edit UI + storage +
      export), opt-in frequency (off by default, off deletes the
      file, clearable, never exported), unified shortcut/folder
      hits (pinned shortcuts; since 0.5.0 a platform sweep of every
      app's shortcuts). Device verification pending
- [~] C. WP9 backup/export/import completion — wired: ZIP + JSON,
      envelope v3, undo snapshot + UI, rebind queue/prompts/
      placeholders, missing-app report, Private Space exclusion
      with opt-in. Device verification pending
- [~] D. Docs/release/perf hardening — this plan, README
      install/verify, privacy + backup-format docs, changelog/
      template (0.3.0 and 0.4.0 since shipped); perf/a11y status
      addenda; host search perf harness
      (`scripts/perf/search-host.sh`, host numbers only)
- [~] E. Drawer virtualization — wired (visible window + overscan);
      before/after device measurement pending
- [~] F. Accessibility follow-through (G3–G16) — G1/G2 done in
      quality-prep; shell track wired a G3–G14 subset and the
      integration wired G4 announcements (status/page/search
      count) and partial G12 font scale (rem scaling clamped
      0.85–1.5); device checklist unrun, no item closed by static
      review alone
- [~] G. Widget native resize/move handles — wired: menu opens the
      native editor, drag events snap to grid with ghost preview,
      done commits atomically, cancel/invalid restores; menu-based
      resize/move kept as the TalkBack path. Device verification
      pending
- [~] WP6 remainder: work/Private Space pause-resume UI wired via
      `listProfiles` (incl. paused profiles with no apps);
      Private Space locked/unlocked/hidden verified on device —
      still open
- [ ] Device-test checklist run and recorded — now the
      gestures/widgets/wallpaper diagnostic in
      [DEVICE-TEST.md](DEVICE-TEST.md); owner reports those three
      broken on his device after 0.4.0/0.5.0, rest unverified
- [ ] Perf budgets measured on a reference device and recorded
      (PERFORMANCE.md §5 template); Macrobenchmark module wired or
      explicitly deferred again with a reason. Host search harness
      exists (`scripts/perf/search-host.sh`) but host numbers are
      not budget evidence
- [ ] M2 exit criteria in PLAN.md signed off item by item
- [x] 0.3.0 release cut 2026-12-17 (main `d0ad61d`)
- [x] 0.4.0 release cut 2026-12-17 (main `dfb6f01`, tag `v0.4.0`,
      owner-feedback release incl. `EXPAND_STATUS_BAR` sign-off)
- [x] 0.5.0 release cut 2026-12-18 (main `e215c4a`, versionCode
      500; gestures-in-backup, persisted rebind, shortcut sweep,
      locked-profile, modal/reduce-motion) — gestures/widgets/
      wallpaper then reported still broken on the owner's device

## Owner decisions still open

Carried from PLAN.md / M2-PLAN.md / PERFORMANCE.md; this increment
does not decide them by default:

1. Licence choice and repo public/private timing (PLAN open Q5).
2. ~~`EXPAND_STATUS_BAR` sign-off~~ — resolved 2026-12-17: owner
   requested standard gestures after the first device test; shipped
   in 0.4.0. Recorded here so the permission is never mistaken for
   an unapproved addition.
3. Device-to-device backup transfer on or off (PLAN D5 / open Q6;
   default excluded, `allowBackup="false"`).
4. Perf budgets B7/B8 ratification; reference device identity (R1);
   device-lab CI vs manual checklist (PERFORMANCE.md §9).
5. Signing-key backup confirmed outside CI secrets (PLAN M3 exit).
6. Official F-Droid submission timing (FDROID.md blockers).

## Non-goals for this increment

No licence change, no making the repo public, no new permission
without recorded owner sign-off, no Play Store work, no in-app
updater, no cloud anything, no GPUI major-version migration
(pin and defer, per PLAN.md M3 risks).
