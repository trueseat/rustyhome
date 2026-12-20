# Core actions: search actions, quick access, gesture actions, icon fallback

Core (`crates/rustyhome-core`) owns the models and detection; the
shell/platform layer executes. Nothing here touches the network,
contacts, or a permission from core.

## Search actions (`search_actions`)

Call `detect_search_actions(query)` per keystroke (bounded,
early-rejecting, max `MAX_SEARCH_ACTIONS` = 4 rows) and render the
returned `SearchAction` descriptors above app results:

- `Calculator { expression, result, formatted }` — safe parser
  (`evaluate_expression`): `+ - * / % ^`, parentheses, decimals
  (`.`/`,`), postfix percent, implicit multiplication, `pi`/`e`.
  Bounded length/depth; div-by-zero and non-finite results are
  rejected, so a shown result is always finite. Tap behaviour
  (copy vs open calculator app) is the shell's choice.
- `UnitConversion(UnitConversion)` — `10 km to mi`, `100f in c`;
  length/mass/temperature/volume/speed/data/time from a static
  local table (`convert_unit` for direct use). No currency (would
  need a data source).
- `Timer { duration_secs }` — `timer 5m`, `timer 1h30m`,
  `set timer 90s`, `minutnik 5m`. Shell sets the platform timer.
- `Alarm { hour, minute }` — `alarm 7:30`, `alarm 7:30 pm`,
  `budzik 7:30` (24-hour in the descriptor).
- `SettingsPage(SettingsPage)` — exact keyword match (`wifi`,
  `bateria`, `ustawienia wifi`, …), never substring. Shell maps
  `SettingsPage::as_str()` to the platform settings intent;
  `Launcher` is rustyhome's own settings.
- `WebSearch { query }` — **explicit prefix only** (`web …`,
  `search web …`). Core picks no engine; a plain query never
  becomes a web query.
- `Call { target }` / `Message { target }` — **explicit verb
  only** (`call …`, `text …`, `zadzwoń do …`). `ContactTarget::Number`
  is normalised (`+` + digits) for a `tel:`/`sms:` intent
  (pre-filled, not auto-dialled). `ContactTarget::Name` is
  unresolved: core has no contacts access; the shell may hand the
  name to the dialer/messaging app's own search or ignore name
  targets. Never resolve names in core.

## Gesture actions (`gestures`)

New `GestureAction` variants (wire strings): `QuickAccess`
(`quick-access`), `Search` (`search` — Apps surface with search
focused; legacy files asking for `search` now get this instead of
the plain drawer), `Torch` (`torch`), `Camera` (`camera`),
`Calculator` (`calculator`), `Sleep` (`sleep` — sleep/lock, named
honestly: no device-admin force-lock promise).

New `GestureConfig` fields: `two_finger_swipe_up` (default
`Search`), `two_finger_swipe_down` (default `QuickAccess`),
`edge_swipe_left` / `edge_swipe_right` (default `QuickAccess`).
`double_tap_empty` default is now `QuickAccess` (was `None`); a
saved `double_tap_empty=none` still wins. Old `gestures.txt` and
old backups lack the new keys and decode with defaults; old
builds ignore the new keys. The backup envelope `gestures`
object and the agent `gestures.set` method carry all eight
fields. The shell must still decide how two-finger/edge swipes
are distinguished from system gestures — core only owns the
binding. Settings UI cycles `GestureAction::ALL` (14 actions).

## Quick access (`quick_access`)

`QuickAccessConfig`: ordered pins, cap `MAX_QUICK_ACCESS_PINS`
= 12, defaults calculator/torch/camera/settings.
`QuickAccessPin::App(AppId)` or `Builtin(BuiltinAction)`
(torch/camera/calculator/settings/search;
`BuiltinAction::to_gesture_action()` maps onto the gesture
executor). Mutations: `add` (errors `Full`/`Duplicate`/
`InvalidApp`), `remove`, `remove_pin`, `move_pin`, `move_by`
(drag-alternative reorder), `clear`, `reset_default`.

Persist shell-locally as `quick-access.txt` via
`encode_text()`; load with `decode_text_or_default(text)` where
`None` = file absent → factory defaults, `Some("")` = user
removed every pin. Format: `builtin:torch` /
`app:<profile>:<package>/<class>` per line, lenient decode
(unknown lines skipped). Not in the backup envelope yet.

## Icon fallback (`icon_cache`)

- `icon_fallback(availability, label, package)` →
  `UseRealIcon` or `Placeholder(PlaceholderIcon { initial,
  palette_index })`. Initial = first alphanumeric of the label
  (else package tail, else `?`); `palette_index` is stable per
  package, `< PLACEHOLDER_PALETTE_SIZE` (12) — shell maps it to a
  theme-aware palette and draws the letter in the icon shape.
  `classify_icon_bytes(Option<&[u8]>)` classifies encoded bytes
  (PNG/JPEG/WebP/GIF magic) as Available/Missing/Invalid; raw
  pixel buffers are the decoder's call.
- `VersionedIconKey { key: IconKey, versions: IconVersions }`
  (or `icon_key.with_versions(versions)`) adds icon-pack and
  theme version stamps to the cache key: a version bump changes
  `file_name()`, so stale pixels miss and age out.
  `InvalidationEvent::IconPackVersionChanged { new_version }` /
  `ThemeVersionChanged { new_version }` with
  `VersionedIconKey::is_invalidated_by` kill only
  differently-stamped entries. `IconKey` itself is unchanged, so
  existing shell construction compiles as-is; migrate cache
  lookups to the versioned key when supplying pack/theme
  versions (`IconVersions::UNVERSIONED` until then).
