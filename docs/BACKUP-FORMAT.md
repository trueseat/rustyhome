# rustyhome — backup / export format

Status: describes the format as wired in the M3 integration
increment (`crates/rustyhome-core/src/persist.rs`, ZIP spec codec in
`crates/rustyhome-platform`, SAF flow in the shell and
`WidgetBridge`), plus the post-0.4.0 integration increment, which
wired gesture settings in the envelope and the persisted
widget-rebind queue through the shell: exports now write the
`gestures` field, imports apply it (and undo restores the previous
gestures), and the rebind queue persists in `widget-rebind.json`
across restarts. (A 0.4.0 shell does neither; it ignores the
unknown `gestures` field on import.) Device verification of the
SAF flows is still pending (see [M3-PLAN.md](M3-PLAN.md)); the
format rules below are enforced by core/platform tests.

There is no cloud backup: `android:allowBackup="false"`, no
device-to-device transfer by default (PLAN D5). A user-initiated
export file, chosen through the system file picker (Storage Access
Framework), is the only backup story. The app has no `INTERNET`
permission, so an export can only go where the user puts it.

## Containers

Encrypted container (0.11.0): **`.rhb`** wraps the backup ZIP
bytes in AES-256-GCM with a key from PBKDF2-HMAC-SHA256
(600,000 iterations, random salt/IV, versioned header as GCM
AAD). The passphrase is supplied per operation and never
stored; wrong passphrase and corruption are indistinguishable
and return nothing partial. Auto-backup writes timestamped
`.rhb` files (newest 5 kept) into a user-chosen SAF folder
with a persisted grant; it is user-triggered (one tap in
Settings) precisely because no passphrase is stored for a
scheduler. Only ciphertext reaches that folder, though file
names reveal backup times.

Two equivalent plain containers, both offered in Settings:

- **Backup ZIP** (`rustyhome-backup.zip`): exactly two entries.
  - `manifest.json` —
    `{"format":"rustyhome-backup-zip","version":1,
    "exported_at_unix":…,"entries":["manifest.json","layout.json"],
    "excluded_items":N}`. Counts only: it never names excluded
    profiles or packages.
  - `layout.json` — the export envelope below.
- **Backup JSON**: the export envelope as a single file. This is
  also the import path for older exports.

Import accepts either container, plus a bare layout object
(`"format":"rustyhome-layout"`, e.g. a copy of the on-device layout
file). Unknown ZIP entries, a foreign manifest, duplicate or
unsafe entry names (zip-slip), and oversize archives are refused
whole, before anything is applied. Caps (enforced in both the Java
bridge and Rust): ≤64 entries, ≤4 MiB per entry, ≤8 MiB total
uncompressed, ≤8 MiB picked file.

## Export envelope

One UTF-8 JSON document, canonical form (keys in writer order, no
insignificant whitespace, trailing newline):

```json
{"format":"rustyhome-export","version":3,
 "manifest":{"app":"rustyhome","kind":"layout-export",
             "exported_at_unix":1766000000,
             "exclusions":["badge_data","diagnostic_data",
                           "launch_history","log_data",
                           "search_data","widget_host_ids"]},
 "layout":{ "...": "layout object, see below" },
 "gestures":{"swipe_up":"drawer","swipe_down":"notifications",
             "double_tap_empty":"quick-access",
             "long_press_empty":"home-options",
             "two_finger_swipe_up":"search",
             "two_finger_swipe_down":"quick-access",
             "edge_swipe_left":"quick-access",
             "edge_swipe_right":"quick-access"},
 "aliases":[{"app":{ "...": "app reference" },
             "aliases":["mail","inbox"]}]}
```

- `format` must be exactly `rustyhome-export`; anything else is
  refused.
- Envelope `version` is currently **3**; version 1 and 2 files
  (including 0.2.0 exports) still import. A higher version is
  refused, never guessed at. Aliases only exist in v3; their
  presence in an older envelope is refused.
- `gestures` is an **optional** v3 field (no version bump): an
  export without it — every pre-gesture export — imports with
  `gestures: None` and the current gesture settings are left
  untouched, never reset to defaults. A 0.4.0 build importing an
  export with it ignores the unknown field and imports the rest.
  Its presence in a pre-v3 envelope is refused. Values are a
  closed set (`none`, `drawer`, `notifications`, `settings`,
  `home-options`, `widgets`, `next-page`, `previous-page`,
  `quick-access`, `search`, `torch`, `camera`, `calculator`,
  `sleep`): an unknown action string (e.g. from a
  newer build) or a missing field falls back to that gesture's
  default, while structural hostility — non-object, non-string
  value, overlong/control-char string, forbidden key inside —
  refuses the whole import. No gesture can name an app. The
  two-finger/edge fields postdate 0.10.3: older exports lack
  them (defaults apply on import) and older builds ignore them
  as unknown keys — no version bump in either direction.
- Forbidden keys (`frequency`, badge counts, logs, diagnostics,
  …) anywhere in the envelope/manifest/layout/settings/`gestures`
  refuse the import: history data has no representation in a
  backup. Frequency data in particular is never exported, with
  or without gestures.

## Layout object

```json
{"format":"rustyhome-layout","version":2,
 "grid":{"cols":4,"rows":5,"dock":4},
 "pages":[[{"col":0,"row":0,"app":{"package":"…","class":"…","profile":0}},
           {"col":1,"row":0,"folder":1},
           {"col":2,"row":0,"shortcut":{"app":{…},"shortcut_id":"…",
                                        "label":"…"}}]],
 "dock":[null,{"app":{…}}],
 "folders":[{"id":1,"name":"Tools","items":[{"package":"…",…}]}],
 "widgets":[{"provider_package":"…","provider_class":"…",
             "profile":0,"page":0,"col":0,"row":1,
             "span_cols":4,"span_rows":2}],
 "next_folder_id":2,
 "settings":{"drawer_sort":"alphabetical","show_home_labels":true,
             "show_drawer_labels":true,"icon_shape":"circle",
             "themed_icons":false,"badges_enabled":false,
             "badge_numbers":true,"show_options_buttons":false,
             "icon_pack":null,
             "icon_overrides":[{"app":{…},"drawable":"…"}]}}
```

Identity is component + profile: an app reference is
`{"package","class","profile"}` (profile `0` = primary user; other
values are work/clone/private profile ids as enumerated on that
device — profile ids are not guaranteed stable across devices).

Version rules:

- Layout v1 files (no widgets, no shortcut placements, no M2
  settings) decode with the new fields defaulted; encoding always
  writes layout v2 inside envelope v3.
- Unknown fields are ignored within a version
  (forward-compatible); unknown placement kinds are dropped, not
  fatal.
- Input is size-capped (4 MiB) before allocation, with caps on
  pages/folders/items/widgets/icon overrides/aliases, and the
  decoded layout must pass validation (no overlapping widgets, no
  cells under widgets). A file that fails any check is refused
  whole: import is all-or-nothing, and a failed import leaves the
  current layout untouched.

## What is and is not in an export

Included: grid, pages, dock, folders, shortcut placements, widget
specs (provider + profile + page + cell + span), settings,
icon-pack choice, per-icon overrides, user search aliases, and
gesture settings (the shell supplies them on every export).
Gestures name no profile or package, so Private Space exclusion never filters
them.
Work and clone profile placements travel — their layout is
legitimate backup content.

**Private Space is excluded by default.** Profiles positively
identified as Private Space (API 35+ `LauncherUserInfo` user type;
Private Space is itself an API 35+ feature) have their placements,
folder items, widgets, aliases and icon overrides filtered out of
the export, and the export summary reports how many items were
excluded. Settings has an explicit opt-in switch ("Include Private
Space in export", default off, resets each app start) with a
plain-language warning that package names will be in the file.
Profiles whose type cannot be determined are not excluded —
exclusion must not silently drop a work/clone profile the system
merely failed to classify.

Never included, by design:

- Launch-frequency counts (opt-in, on-device only; turning the
  opt-in off deletes the local file).
- Badge counts (in-memory only; they do not exist on disk).
- Search history, logs, diagnostics.
- Notification content (never read in the first place).
- Icon/label caches (rebuilt on the target device).
- Widget host ids (`app_widget_id`): they belong to one install on
  one device and never travel. Legacy v1/v2 exports that contain
  them have them stripped into widget specs on import.

## Import behaviour

1. The file is validated end-to-end first
   (`prepare_import_with_gestures`); on any error nothing changes.
2. An **undo snapshot** of the pre-import state (layout including
   widget host ids, settings, aliases, gestures) is written
   atomically to
   app-private storage (`import-undo.json`) before anything is
   replaced. If it cannot be written, the import aborts. Settings
   offers "Undo last import" and "Dismiss import undo" until
   dismissed; the snapshot is local-only and never exported.
   Pre-import widget host ids stay bound (views un-synced) while
   undo is available so undo restores live widgets; they are
   deleted when undo is dismissed or superseded by a new import.
3. Layout, settings and aliases are replaced, and gestures too
   when the envelope carries them (`gestures: Some`); an envelope
   without gestures leaves the current ones in place. The result
   is saved
   and pruned with the usual discipline (apps missing from a
   present profile are removed; placements in profiles absent from
   this device are kept).
4. A **missing-app report** is shown in Settings (and summarized
   in the status toast): apps not installed here, split from apps
   whose profile is not on this device.
5. Widgets arrive as specs in a **rebind queue**: rustyhome prompts
   per widget (Restore / Skip / Skip all / Later), placeholders
   mark their exported rects on the home screen, and Settings can
   reopen the prompt. Restoring re-runs the system bind/configure
   flow and places the widget at its exported rect when it fits,
   else the first free rect on that page, else a new page. A spec
   whose profile is not on this device is reported and dropped.
   The queue **persists** in `widget-rebind.json` (core format
   `rustyhome-widget-rebind` v1: `saved_at_unix` + the specs in
   prompt order, never `app_widget_id`s): it is saved before the
   first prompt and on every queue mutation — including the
   in-flight spec while a bind is running, so a crash mid-bind
   re-prompts that widget (at-least-once; the user can skip a
   duplicate) — and cleared when empty, on undo, and on reset.
   Restarting the app restores the queue and its placeholders
   instead of dropping it. A corrupt, hostile or future-version
   queue file (host ids present, duplicate/overlapping/
   out-of-bounds specs, forbidden keys, over the 1024-spec cap)
   is refused whole and dropped with the layout untouched; it is
   never partially applied. The queue file is local-only, like
   the undo snapshot: it can name Private Space providers when
   the import that produced it did, and is never exported.

## On-device storage (for reference)

App-private files, all excluded from cloud backup and device
transfer; uninstalling removes them. Export is the backup.

- `layout.json` — the layout object (with widget host ids), written
  atomically (tmp + fsync + rename + directory fsync) with the
  previous file kept as `layout.json.bak` for load fallback.
- `aliases.json` — live copy of the search aliases.
- `frequency.json` — opt-in launch counts; absent while the
  opt-in is off.
- `import-undo.json` — pre-import undo snapshot (including
  gestures when captured with them), until dismissed.
- `widget-rebind.json` — pending widget-rebind queue
  (`rustyhome-widget-rebind` v1, specs only, no host ids); absent
  when nothing is pending.
- `gestures.txt` — live gesture configuration; also carried in
  the export envelope's optional `gestures` object (same wire
  strings).
- `quick-access.txt` — live quick-access pins
  (`builtin:<action>` / `app:<profile>:<package>/<class>` per
  line; see docs/CORE-ACTIONS.md). Local only for now: not
  carried in the export envelope.
