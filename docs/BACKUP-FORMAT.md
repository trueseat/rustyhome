# rustyhome — backup / export format

Status: describes the format as implemented in 0.2.0
(`crates/rustyhome-core/src/persist.rs`, SAF flow in the shell).
M2-PLAN WP9 originally sketched a versioned ZIP; what shipped is a
single JSON file. Whether to move to ZIP is an open decision in
[M3-PLAN.md](M3-PLAN.md) track C — until then, this document is the
spec, and it must be updated in the same change as any format change.

There is no cloud backup: `android:allowBackup="false"`, no
device-to-device transfer by default (PLAN D5). A user-initiated
export file, chosen through the system file picker (Storage Access
Framework), is the only backup story. The app has no `INTERNET`
permission, so an export can only go where the user puts it.

## Export file

One UTF-8 JSON document, canonical form (keys in writer order, no
insignificant whitespace, trailing newline):

```json
{"format":"rustyhome-export","version":2,
 "manifest":{"app":"rustyhome","kind":"layout-export",
             "exported_at_unix":1766000000},
 "layout":{ "...": "layout object, see below" }}
```

- `format` must be exactly `rustyhome-export`; anything else is
  refused.
- `version` is the layout format version (currently **2**; version 1
  files still import). A higher version is refused, never guessed at.
- `manifest.exported_at_unix` is informational only.
- Import also accepts a bare layout object
  (`"format":"rustyhome-layout"`) without the export envelope, e.g.
  a copy of the on-device layout file.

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
 "widgets":[{"app_widget_id":7,"provider_package":"…",
             "provider_class":"…","profile":0,"page":0,"col":0,
             "row":1,"span_cols":4,"span_rows":2}],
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
values are work/clone profile ids as enumerated on that device —
profile ids are not guaranteed stable across devices).

Version rules:

- v1 files (no widgets, no shortcut placements, no M2 settings)
  decode with the new fields defaulted; encoding always writes v2.
  v2 fields found in a v1 file are kept, not silently dropped.
- Unknown fields are ignored within a version
  (forward-compatible); unknown placement kinds are dropped, not
  fatal.
- Input is size-capped (4 MiB) before allocation, with caps on
  pages/folders/items/widgets/icon overrides, and the decoded layout
  must pass validation (no overlapping widgets, no duplicate widget
  ids, no cells under widgets). A file that fails any check is
  refused whole: import is all-or-nothing, and a failed import
  leaves the current layout untouched.

## What is and is not in an export

Included: grid, pages, dock, folders, shortcut placements, widget
placements (see caveat below), settings, icon-pack choice, and
per-icon overrides.

Never included, by design:

- Badge counts (in-memory only; they do not exist on disk).
- Search or launch/frequency history, logs, diagnostics.
- Notification content (never read in the first place).
- Icon/label caches (rebuilt on the target device).

Known caveats, honestly:

- **Widgets do not restore.** Widget ids are not portable across
  devices or installs, so import drops imported widget placements
  and tells the user how many need re-adding; the previously placed
  widgets are deleted. The exported file currently still contains
  the source device's `app_widget_id` values — they are ignored on
  import, and removing them from the export is M3 track C work.
  Rebind prompts on import (M2-PLAN WP9) are not implemented yet.
- **No undo yet.** Import replaces the layout after validation;
  there is no pre-import snapshot/undo (M3 track C). Export before
  importing if the current layout matters.
- **Private Space:** there is no opt-in inclusion yet, and no
  exclusion filter either — whatever placements exist in the layout
  are exported. Do not export a layout containing Private Space
  placements to a place you would not want their package names
  known. The explicit opt-in with a warning (M2-PLAN WP9) is M3
  track C work.
- Apps that do not exist on the target device are pruned on import;
  there is no missing-app report yet.

## On-device storage (for reference)

The same layout object is stored in app-private storage as
`rustyhome-layout`, written atomically (tmp file + fsync + rename +
directory fsync) with the previous file kept as a `.bak` fallback
that load falls back to. This file is not a backup: it is excluded
from cloud backup and device transfer, and uninstalling removes it.
Export is the backup.
