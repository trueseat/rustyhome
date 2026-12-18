# rustyhome accessibility audit (M1, static)

Audit of the M1 implementation at `main` 4b6e6ba against TalkBack /
Android accessibility expectations. This is the audit PLAN.md schedules
for M3 ("TalkBack full task completion, font scale, contrast/themed
icons, reduced motion"), pulled forward as a static review so the gaps
are known before the daily-drive week. The M1 decision stands
(M1-PLAN.md, defaults 2026-12-15): best-effort in M1 — "roles/labels on
every interactive element, menu alternatives to drag" — full audit in
M3. This document measures M1 against that best-effort bar plus the M3
bar, and separates the two.

**Method and honesty note.** Static code audit only: no device, no
emulator, no TalkBack run. Sources: `crates/rustyhome/src/lib.rs`
(2,113 lines, the whole GPUI shell), the Android Java host
(`android/app/src/main/java/dev/rustyhome/`), the vendored platform
layer (`vendor/gpui-mobile/`, esp. `src/android/a11y.rs` and
`src/android/java/dev/gpui/mobile/GpuiInputActivity.java`), and the
pinned dependencies the tree passes through — `gpui =0.3.0`
(`Cargo.toml:11`) and `accesskit_android =0.7.5`
(`vendor/gpui-mobile/Cargo.toml:34`) — read from the local cargo
registry. Anything whose truth depends on TalkBack, the IME, or OEM
behaviour is marked **unverifiable-without-device** and collected in
the device checklist at the end. Severity: **Blocker** = a core task
cannot be completed with TalkBack at all; **High** = task completable
only with major difficulty or information silently lost; **Medium** =
degraded but usable; **Low** = polish / future-proofing. Effort:
S < ½ day, M = 1–3 days, L = > 3 days or upstream-dependent.

## Verdict

The roles/labels half of the M1 best-effort bar is genuinely done:
every interactive element carries a role and a human label. The
*activation* half is not: **as shipped, a TalkBack user can hear the
home grid, dock, drawer and folders, but cannot launch an app or open
a folder, and cannot reach any long-press menu** — which also makes
the menu alternatives to drag (the other half of the M1 bar)
unreachable dead code from TalkBack's side. Both blockers are small,
well-understood fixes (one in `lib.rs`, one in the vendored adapter),
detailed as G1/G2 below. Everything else is High-or-below and mostly
M3-shaped, as planned.

## How the tree reaches TalkBack (context for the gaps)

GPUI builds an AccessKit tree each frame while a client is connected;
`vendor/gpui-mobile/src/android/a11y.rs` attaches
`accesskit_android`'s injecting adapter to the NativeActivity leaf
view (`GpuiInputActivity.gpuiA11yHost()`), so TalkBack/UiAutomator see
GPUI nodes as virtual children of that view. Activation/deactivation
is driven by an `AccessibilityManager` listener in the Java host
because `accesskit_android` 0.7 never reports a client leaving
(a11y.rs:14–26). The vendored code already fixes GPUI's boundless
root node, which otherwise made Appium drop the whole tree
(a11y.rs:69–96). Three upstream behaviours decide most of this audit:

1. **A node advertises `Action::Click` only if the element has an
   `on_click` listener** (gpui 0.3.0 `elements/div.rs:3718–3720`), and
   `Action::Focus` only if focusable/tracked. `accesskit_android`
   turns that into Android's `ACTION_CLICK` advertisement
   (`node.rs:348–353` in the crate). No `on_click` ⇒ TalkBack sees a
   labelled button it cannot activate: no "double-tap to activate"
   hint, double-tap does nothing.
2. **When a click action does arrive**, GPUI's fallback synthesises a
   mouse down/up at the node's centre (gpui `window.rs:8091–8110`),
   so the existing press/tap machinery in `lib.rs` would handle it
   correctly — *if* the action were ever sent.
3. **`accesskit_android` 0.7.5 has no long-click mapping at all.**
   Its `performAction` handles click, focus, scroll, accessibility
   focus and text selection (`adapter.rs:424–505`); there is no
   `ACTION_LONG_CLICK` constant, and AccessKit's
   `Action::ShowContextMenu` is never produced or advertised. GPUI
   exposes `on_a11y_action` (div.rs:1549–1561), but on Android there
   is currently no gesture that reaches it for context menus.

Also relevant: plain text with no element id produces **no node**
(gpui `elements/text.rs:181–187`), and a `div` with no role is
filtered out of the tree (div.rs:2006–2012). So every static string
in `lib.rs` that is not inside a roled, labelled element is invisible
to TalkBack. GPUI's div API has no live-region setter, so nothing in
the app can announce itself today.

## Checklist by surface

Status: **present** / **missing** / **unverifiable** (needs device).
Refs are `crates/rustyhome/src/lib.rs` unless stated.

### Home grid

| Item | Status | Evidence |
|---|---|---|
| Role + label per app cell | present | `Role::Button` + `aria_label(label)` at :1006–1007; work profile distinguished in label ("· work", :450–456) |
| Role + label per folder cell | present | `Role::Button` + `"Folder {name}"` at :1055–1056 |
| TalkBack activation (launch / open folder) | **missing — G1** | cells register only `on_mouse_down` (:1016–1022, :1065–1071); no `on_click`, not focusable ⇒ no `ACTION_CLICK` advertised |
| Focus/traversal order | present | render order is row-major (:1180–1195); empty cells are plain divs, no node, not traversal stops (:1189–1191) |
| Position info (row/column, "3 of 20") | missing — G11 | containers have no role; `aria_row_index`/`aria_position_in_set` (available in GPUI) unused |
| Paused/quiet state in label | missing — G8 | `info.quiet` checked at launch (:468–471) but not reflected in `label_of` |
| Other pages excluded from tree | present | only current page rendered (:1176–1195) |
| Page change announced | missing — G4 | no live region / announcement path anywhere |
| Explore-by-touch bounds accuracy | unverifiable | node bounds from GPUI; RESEARCH.md:109–111 notes an upstream node-bounds fix was still an open PR (#110) at research time |

### Dock

| Item | Status | Evidence |
|---|---|---|
| Role + label per dock item | present | same `placement_cell` path as grid (:1236–1244) |
| TalkBack activation | **missing — G1** | same `on_mouse_down`-only cells |
| Traversal position | present | after grid and page dots (:1280), matching visual order |
| Dock identified as a region | missing — G11 | dock container has no role/label (:1227–1235) |
| Empty dock slots silent | present | plain divs (:1241–1243) |

### Drawer

| Item | Status | Evidence |
|---|---|---|
| Open without swipe gesture | present | header "Apps"/"Search" chips are `on_click` buttons (:1947–1955) |
| Role + label per app | present | same `app_cell` (:1301–1309) |
| TalkBack activation (launch) | **missing — G1** | same cells |
| Scrolling with TalkBack (two-finger / scroll action) | **missing — G3** | `overflow_y_scroll` (:1300) produces no scroll actions or `ScrollView` role in GPUI's div a11y info; nothing in the tree is scrollable |
| Off-screen apps in traversal | missing — G3 | all hits rendered (no virtualization, known M1 gap); adapter hard-codes `setVisibleToUser(true)` (accesskit_android `node.rs:284–287`), so TalkBack linear navigation walks the entire app list, on- and off-screen |
| Result count / "long-press for options" hint | missing — G9 | plain text, no node (:1359–1366) |
| Close without back gesture | present | "Close" chip (:1351–1356) |

### Search / IME

| Item | Status | Evidence |
|---|---|---|
| Search field role + label | present | `Role::TextInput` + `"Search apps"` (:1337–1338), `on_click` present (:1346–1350) so it is activatable and opens the keyboard |
| Current query exposed as value | missing — G5 | no `aria_value`; the visible query text is a child string with no node (:1345) |
| Placeholder exposed | missing — G5 | "Search apps…" is visual only (:1288–1292); `aria_placeholder` unused |
| Result count / no-results announced | missing — G5 | count is plain text (:1363–1366); "No apps match …" plain text (:1311–1320); no live region |
| Clear-query control | missing — G13 | only keyboard backspace; no clear button |
| Enter launches top hit | present (risky) | :700–708; with TalkBack + keyboard this can launch an app the user has not heard confirmed — G13 |
| Hidden IME proxy invisible to TalkBack | missing — G5 | `GpuiInputActivity.InputProxy` is a 1×1, alpha-0 `EditText` with no `contentDescription` and no `importantForAccessibility="no"`; it takes real focus when the keyboard shows, so TalkBack may land on an unlabelled empty edit box |
| Typing echo / composition with TalkBack | unverifiable | text reaches Rust via the proxy's `InputConnection`; what TalkBack echoes depends on the IME |
| `ACTION_SET_TEXT` support | missing | neither GPUI's fallback handler (Click/Focus/Blur only) nor accesskit_android implements set-text; voice-access / switch text entry into search is impossible except via the IME |

### Folders

| Item | Status | Evidence |
|---|---|---|
| Folder cell role + label | present | :1055–1056 |
| Open folder with TalkBack | **missing — G1** | `on_mouse_down`-only cell |
| Item count / expanded state | missing — G8 | label is name only; `aria_expanded` unused |
| Items inside folder: role + label | present | `app_cell` with `Source::Folder` (:1586–1588) |
| Items activatable | **missing — G1** | same cells |
| Rename: field role + label | present | `Role::TextInput` + `"Folder name"` (:1610–1611) |
| Rename: current name as value | missing — G5 | name shown as `"{text}▏"` plain text (:1617); no `aria_value` |
| Rename Save/Cancel, Close | present | chips with `on_click` (:1625–1652) |
| Overlay modal to TalkBack | **missing — G2/G6** | folder panel is appended after the home body (:1997–2010); underlying grid/dock/header remain in the tree and traversable behind the scrim |
| Focus moved into overlay on open | missing — G6 | no focus management anywhere in `lib.rs` |

### Long-press menus

| Item | Status | Evidence |
|---|---|---|
| Menu rows role + label + activation | present | `menu_row` is `Role::Button` + label + `on_click` (:1136–1155) — *if* the menu can be opened |
| Opening the menu with TalkBack | **missing — G2** | menu opens only from the 450 ms press timer (:760–795) or release fallback (:923–927); accesskit_android has no `ACTION_LONG_CLICK` mapping, so double-tap-and-hold returns unhandled |
| Menu title / which app the menu is for | missing — G9 | title is plain text (:1668–1673); shortcut rows are bare shortcut labels with no app context (:1677–1697) |
| Overlay modal / focus moved in | **missing — G6** | appended after body (:2011–2033), same as folder |
| Close without back gesture | present | "Close" chip (:1892–1894) |
| Destructive rows (Uninstall, Remove) distinguishable | missing — G8 | same role/label style as benign rows; no confirmation step (also a general-UX point) |

### Drag alternatives

| Item | Status | Evidence |
|---|---|---|
| Menu alternatives exist in code | present | Remove / Move to next page (:1719–1763, comment at :1733 says "TalkBack / no-drag move alternative"), Add to home (:1699–1717), Remove from folder / Move to home screen (:1765–1799), folder Open/Rename/Remove (:1840–1889) |
| Alternatives reachable with TalkBack | **missing — G2** | all behind the unreachable long-press menu |
| Move to previous page | missing — G10 | only "next page" (creating a page at the end) |
| Move to a specific cell / swap | missing — G10 | drop-on-occupied always folders; no menu equivalent |
| Create folder without drag | missing — G10 | folder creation is drag-onto-cell only (`finish_drop`, :578–633) |
| Reorder within folder | missing — G10 | no menu action; drag from folder not implemented either |
| Dock item move semantics | missing — G10 | "Move to next page" from dock targets the current page's first free cell (:1743–1744) — surprising even sighted |
| Drag itself with TalkBack pass-through | unverifiable | whether TalkBack's pass-through gesture can synthesise the press-hold-move sequence on the host view is a device question; do not rely on it |

### Settings

| Item | Status | Evidence |
|---|---|---|
| Open without swipe gesture | present | header "Settings" chip (:1956–1959) |
| Every row activatable with label | present | `menu_row` throughout (:1396–1528) |
| Toggle state exposed as state | missing — G8 | labels embed state ("Home labels: on", :1441–1444) but role is `Button`, not `Switch`; `aria_toggled` unused. Usable, but TalkBack cannot announce it as a switch or report state changes as such |
| Cycle rows (columns/rows/sort/shape) | present-ish | value in label; no hint that activation cycles, except "(tap to change)" on grid rows (:1398, :1412) — wording assumes touch |
| Scrolling with TalkBack | **missing — G3** | same `overflow_y_scroll` problem (:1389) |
| Headings / grouping | missing — G9 | "Settings" title, diagnostics and privacy text are plain text, no nodes (:1395, :1515–1528) |
| Reset layout confirmation | missing — G8 | one activation resets immediately (:1523–1528) |
| Back control | present | "Back" chip (:1529–1531) |

### Onboarding

| Item | Status | Evidence |
|---|---|---|
| Card actions activatable + labelled | present | "Set as default" / "Not now" chips (:1263–1277) |
| Card title + explanation readable | missing — G9 | both plain text, no nodes (:1253–1259); a TalkBack user hears two unexplained buttons above the grid |
| Position in traversal | present | after header, before grid (:1243–1280) — discoverable |
| Dismissal / role-grant result announced | missing — G4 | `home_held` flips silently (:1264–1266); status toast is not announced |
| Welcome status message | missing — G4 | "Welcome to rustyhome — long-press apps to arrange" (:298) is a visual toast only, and its instruction is touch-only |

## Cross-cutting checks

### Touch target sizes

Logical dp (GPUI logical pixels are density-independent,
`vendor/gpui-mobile/src/android/display.rs:45–75`). Android guidance
is ≥ 48×48 dp.

| Element | Size | Verdict |
|---|---|---|
| Home cell (4 cols, 360 dp wide) | ~82 × ~110 dp (`cell_w`/`cell_h`, :531–536) | present |
| Dock cell | ~82 × 96 dp (`DOCK_H` :32) | present |
| Drawer cell | ~86 × 92 dp (:1286, :1305) | present |
| Folder item | ~74 × 92 dp (:1582, :1587) | present |
| Menu row | full width × ~48 dp (`py_3` + 16 dp text, :1146–1149) | borderline present |
| Search field | flexible × ~48 dp (`py_3`, :1340–1343) | borderline present |
| Chip (header, onboarding, Close, Rename, Back…) | ~36 dp tall (`py_2` + `text_sm`, :1121–1125) | **missing — G7** |
| Page dots | 7–9 dp, `gap_2`, in a 28 dp strip (:1209, :32) | **missing — G7** — an order of magnitude under guidance; also the only non-swipe page control |

Note the grid stays ≥48 dp even at 5 columns (~66 dp) — target size
is a chip/dot problem, not a grid problem.

### Focus order

Traversal follows render order, which is mostly logical: header
(Search, Apps, Settings) → onboarding card → grid row-major → page
dots → dock; drawer: header → search → Close → results; settings:
header → rows top-to-bottom. Issues: the header's three chips precede
the content on *every* screen (three extra stops before the first
app, and "Search"/"Apps" are near-duplicates); overlays (menu,
folder) come *after* the full underlying screen in the tree and the
underlying screen stays traversable (G6); no focus is ever moved
programmatically, so opening the drawer/menu/folder leaves TalkBack
focus wherever it was, possibly on a node that no longer exists.
Whether TalkBack recovers gracefully from vanished focus nodes is
unverifiable-without-device. There is no keyboard/switch-access
focus model either: nothing calls `.focusable()` or `track_focus`,
so D-pad/switch scanning relies entirely on the a11y tree — which,
per G1, cannot activate cells.

### Font scaling

**Missing entirely (G12).** Nothing in the app, platform crate, or
vendored layer reads `Configuration.fontScale` (grep: no hits);
GPUI's rem size is its fixed 16 px default and text sizes are fixed
rems — app labels are `text_xs` = 12 dp (:1027, :1076), chips
`text_sm` = 14 dp, secondary text 12 dp. A user at 1.3×–2.0× system
font scale gets identical 12 dp labels. The manifest does *not* list
`fontScale` in `configChanges`
(`android/app/src/main/AndroidManifest.xml`), so the activity
recreates on font-scale change — a future fix that reads the scale
at startup would take effect without extra plumbing. Labels are
single-line truncated (:1029), so honouring scale also needs a
layout answer (two-line labels or larger cells), not just bigger
text. Display-size (density) scaling does work via the platform
layer.

### Contrast

Colours are hard-coded dark-theme values over a translucent scrim
(`rgba(0x101014b3)`, :1972) with the wallpaper behind it, so worst
case is a bright wallpaper. Computed WCAG ratios (sRGB, alpha
composited over a pure-white wallpaper; over black wallpaper
everything is far higher):

| Pair | Ratio (white wallpaper) | Verdict |
|---|---|---|
| White label text on root scrim | 7.2 : 1 | present (passes AA/AAA for normal text) |
| White dock label (extra `0x00000038` dock bg) | 9.7 : 1 | present |
| White text on menu/folder panel (`0x1c1c22f2`) | 14.7 : 1 | present |
| `#aaaaaa` secondary text on panel | 6.3 : 1 | present |
| `#aaaaaa` secondary text on root scrim (drawer count :1364, settings footnotes over scrim) | 3.1 : 1 at 12 dp | **missing — G14** (AA needs 4.5 : 1) |
| White chip text on chip bg (`0xffffff2e` over scrim) | 4.6 : 1 at 14 dp | borderline present |
| "Release to remove" white on red (`0xdc2626e6`) | 4.35 : 1 | borderline missing — G14 (drag-only surface, low impact) |
| Inactive page dot (`0xffffff55`) vs scrim | 2.2 : 1 (2.9 : 1 over black) | missing — G14; active/inactive distinction is weak for low vision, and size compounds it (G7) |

No adaptation to system dark/light mode (`uiMode` is in
`configChanges` and ignored; theme is transparent/wallpaper,
`res/values/themes.xml`), no high-contrast-text support, no text
shadow/scrim strengthening behind labels. The 70%-alpha scrim is
doing real work: primary text passes even in the worst case, which
is better than many launchers. Themed icons (M1) and icon-pack
contrast are M2/M3 scope per PLAN.md.

### Reduced motion

**Present by absence.** There are no animations in `lib.rs` at all —
no `with_animation`, no transitions; screen switches are instant,
page swipe is direct finger tracking (`page_offset`, :822–824), the
drag ghost follows the pointer. Nothing moves on its own, so there
is nothing for a reduced-motion setting to reduce. The gap is
forward-looking (G15): `Settings.Global.ANIMATOR_DURATION_SCALE` /
remove-animations is never read, so when M2/M3 adds launch or
folder animations they must check it then. Wallpaper offset on page
change is instant, fine.

### Roles/labels summary

Present on: app cells, folder cells, chips, menu rows, page dots,
search field, rename field. Missing/wrong: toggles as `Button` not
`Switch` (G8); no `Heading` anywhere; no collection/grid roles
(G11); static text absent (G9); status absent (G4). Labels
themselves are good: real app labels, work profile suffix, folder
prefix, page numbers. When home/drawer labels are turned off in
settings, `aria_label` remains — icon-only mode stays fully labelled
for TalkBack, which is correct.

## Gap register

| # | Severity | Gap | Fix sketch | Effort |
|---|---|---|---|---|
| G1 | **Blocker** | App/folder cells (home, dock, drawer, folder) cannot be activated by TalkBack: only `on_mouse_down` registered (:1016–1022, :1065–1071), so GPUI advertises no `Action::Click` and Android no `ACTION_CLICK`. Launching apps — the launcher's core task — is impossible. | Add `on_click` to `app_cell`/`folder_cell` performing launch/open. Must reconcile with the press machinery: a sighted tap would then fire both `on_root_up` tap handling (:914–922) and `on_click`; `launch()` already debounces 600 ms (:460–465) and folder-open is idempotent, but releasing after a long-press menu opens, or after a drag, must not also click — gate on `press.menu_opened`/`drag` state, or suppress the tap path when the click path handles it. Alternative: `on_a11y_action(Action::Click, …)` with a weak entity handle — cleaner separation, but the handler signature has no entity context, so it needs plumbing. `on_click` also fixes keyboard/switch activation. | S–M |
| G2 | **Blocker** | Long-press menus unreachable: accesskit_android 0.7.5 maps no `ACTION_LONG_CLICK`, and cells advertise no context-menu action. Shortcuts, remove, move, add-to-home, app info, uninstall, folder rename/remove — and every drag alternative — are TalkBack-inaccessible. | Two parts: (a) patch the adapter to map `ACTION_LONG_CLICK` ↔ `Action::ShowContextMenu` (advertise in `node.rs`, dispatch in `adapter.rs`) — vendor/fork `accesskit_android` or upstream it; the crate is small and the change is mechanical. (b) register `on_a11y_action(ShowContextMenu, …)` on cells calling `open_menu`. Interim in-app alternative if (a) slips: an explicit, always-present "Options" affordance reachable without long-press (e.g. a header chip acting on the last-focused/last-tapped app) — ugly, only as a stopgap. | M (incl. vendoring decision) |
| G3 | High | Drawer/settings cannot be scrolled by TalkBack and off-screen items pollute traversal: `overflow_y_scroll` exposes no scroll actions/role; all drawer apps are in the tree with `visibleToUser=true`. | Give scroll containers `Role::ScrollView` + `on_a11y_action(ScrollDown/ScrollUp)` driving a tracked scroll handle; ideally upstream the overflow→scroll-actions mapping into GPUI. Drawer virtualization (already a known M1 gap) shrinks the tree to the visible window and is the real fix for traversal length. | M |
| G4 | High | Nothing is ever announced: status toasts (launch failure, paused profile, removed/moved confirmations, errors, welcome) are plain text with no node and no live region (:2072–2088, `set_status` :312–315). GPUI div API exposes no live-region setter. | Bridge `set_status` to Java `announceForAccessibility` on the host view via `rustyhome-platform` (new coarse bridge call, fits the existing pattern), or upstream a live-region API into GPUI. Announce page changes and onboarding outcome through the same path. | M |
| G5 | High | Text fields expose no value/placeholder/results; hidden IME `EditText` is an unlabelled focusable node. Search query, folder name, result count and no-results are invisible to TalkBack. | `aria_value`/`aria_placeholder` on search (:1333–1350) and rename (:1607–1618) fields; announce result count (debounced) and no-results via G4's path; set `importantForAccessibility=IMPORTANT_FOR_ACCESSIBILITY_NO_HIDE_DESCENDANTS` + a content description on `InputProxy`. Verify TalkBack+IME echo on device. | S–M |
| G6 | High | Menu/folder overlays are not modal in the tree: underlying screen remains traversable behind the scrim, focus is not moved in or restored. | While an overlay is open, render the underlying body without a11y nodes (or don't render it — it's covered anyway) and move a11y focus to the overlay's first element; restore on close. Needs a GPUI focus/a11y-focus mechanism — check what `focusable()` + `Action::Focus` gives on Android; may need upstream help. | M |
| G7 | Medium | Chip targets ~36 dp tall; page dots 7–9 dp. Below 48 dp guidance; dots are the only non-swipe page control. | Chips: `min_h(px(48))` (visual can stay smaller via padding). Dots: 48 dp-wide hit areas in a taller strip, or replace with prev/next page buttons + "Page n of m" label. | S |
| G8 | Medium | State not exposed as state: settings toggles are `Button` with state in label; page dots lack selected/"of m"; folder lacks count/expanded; paused apps unmarked; destructive rows unmarked and unconfirmed (reset, uninstall via menu). | `Role::Switch` + `aria_toggled` for toggles; `aria_selected` + "Page n of m" for dots; "Folder {name}, {k} apps" + `aria_expanded`; append "paused" in `label_of` when quiet; confirmation step for reset (and label destructive rows as such). | S |
| G9 | Medium | Static text absent from tree: onboarding title/explanation, menu title (which app), folder name heading, settings headings/diagnostics/privacy, drawer hint. TalkBack users get controls without context. | Wrap key texts in roled elements (`Role::Heading`/`Label` with `aria_label`), or give the text elements ids so GPUI emits `Label` nodes. Menu rows for shortcuts should include the app name. | S |
| G10 | Medium | Drag alternatives incomplete even once reachable (G2): next-page only, no specific-cell move/swap, no folder creation, no in-folder reorder, dock move semantics surprising. | Add menu rows: Move to previous page; Add to folder…/Create folder with… (picker reusing menu overlay); dock items get "Move to home screen". Specific-cell placement is a bigger design (grid picker) — M3. | M |
| G11 | Medium | No collection semantics: grid/dock/drawer have no roles, no row/column or position-in-set; header chips precede content on every screen. | `aria_row_index`/`aria_column_index`/`aria_position_in_set` on cells (GPUI supports them); consider dropping the duplicate header chip ("Search" vs "Apps") to shorten traversal. Collection info reaching Android depends on accesskit_android emitting `CollectionInfo` — verify; it currently does not appear to. | S–M, partly upstream |
| G12 | High | System font scale ignored; labels fixed at 12 dp, single-line truncated. | Read `fontScale` in the Java host, pass through the platform bridge, scale rem/text sizes; layout must tolerate up to ~2.0× (two-line labels, cell height growth). Activity already recreates on font-scale change. | M |
| G13 | Low | Search: no clear button; Enter silently launches top hit. | Clear chip in the search row when query non-empty; announce top hit before/with launch, or require explicit activation when TalkBack is on (needs a11y-client state in Rust — the Java listener already knows). | S |
| G14 | Medium | Contrast: `#aaaaaa` 12 dp text on scrim is 3.1:1 over bright wallpaper; inactive dot 2.2:1; remove pill 4.35:1; no dark/light or high-contrast adaptation. Primary text passes (7.2:1 worst case). | Raise secondary text to ≥ `#c8c8c8` or strengthen scrim alpha; inactive dot alpha up; check remove pill. Read `uiMode`/high-contrast settings if a light theme ever lands. | S |
| G15 | Low | Reduced motion: fine today (no animation), but the system setting is never read — a trap for M2/M3 animation work. | When adding launch/folder/page animations, gate on `ANIMATOR_DURATION_SCALE` via the bridge; note it in the M2 plan now. | S (later) |
| G16 | Low | Adapter failure is silent: if `install` fails, accessibility stays off with only a log line (a11y.rs:144–261); the last tree is kept after deactivation (stale-tree window, a11y.rs:14–26); embedded-dex provenance unaudited (VENDOR.md:77–79). | Surface adapter failure in settings diagnostics; audit/pin the dex as part of the M3 release checklist (already a known unknown). | S |

Counts: **2 Blocker, 4 High (G3–G6) + G12 = 5 High, 6 Medium
(G7–G11, G14), 3 Low (G13, G15, G16).** Total 16 gaps. Against the
M1 best-effort bar specifically: roles/labels — met; menu
alternatives to drag — implemented but unreachable (G2), and basic
activation — missing (G1). G1+G2 are the difference between
"best-effort" and "non-functional" for a TalkBack user and are
arguably M1-exit items despite the M3 audit scheduling; the rest fit
the M3 plan as written.

## Device verification checklist (cannot be settled statically)

Run with TalkBack on a real device (M0 checklist item 12 already asks
for traversal + activation; this extends it):

1. `uiautomator dump` on home/drawer/settings/menu/folder: node
   bounds sane, labels as expected, no duplicate/empty nodes,
   header/grid/dock order as predicted.
2. Double-tap an app cell, folder cell, chip, menu row, page dot,
   search field — confirm G1 prediction (cells dead, chips live)
   before fixing, and full activation after.
3. Double-tap-and-hold a cell — confirm G2 (nothing), and test
   TalkBack pass-through gesture as a possible interim workaround.
4. Explore-by-touch across grid/dock: focus rectangle tracks finger,
   bounds match visuals (upstream PR #110 concern).
5. Drawer with 100+ apps: linear navigation length, two-finger
   scroll behaviour, whether focus can reach off-screen apps.
6. Search end-to-end with TalkBack + Gboard (and Samsung keyboard):
   field focus, typing echo, suggestion handling, results
   traversal, Enter behaviour, hidden `EditText` appearing in
   traversal or stealing focus.
7. Overlay open/close: where TalkBack focus lands, whether
   underlying screen is reachable behind menu/folder (G6), back
   gesture behaviour with TalkBack on.
8. Font scale 1.3×/2.0× and display size changes: recreation,
   layout integrity (expect no text change — G12).
9. Bright wallpaper: label legibility; dark/light mode toggle.
10. Switch Access / voice access basic pass once G1/G2 land
    (activation + long-press equivalents).
11. TalkBack on/off toggling mid-session: tree activation/
    deactivation, stale tree, frame cost of per-frame tree rebuild
    with a full drawer (perf budget interaction).
12. Work-profile app: label suffix heard, paused profile behaviour.

## Suggested sequencing

1. **Before/within M1 daily-drive:** G1 (S–M, `lib.rs` only), G7
   dots/chips (S), G8 label/state tweaks (S), G9 headings (S).
2. **M1.x / early M2:** G2 adapter long-click patch (decide
   vendor-vs-upstream; this also unblocks every menu alternative),
   G4 announcements bridge, G5 field values + InputProxy hiding.
3. **M3 audit scope as planned:** G3 scroll/virtualization, G6 modal
   overlays, G10 full drag alternatives, G11 collection semantics,
   G12 font scale, G14 contrast pass, G15/G16, then the device
   checklist above as the M3 exit evidence ("TalkBack full task
   completion" per PLAN.md).

## Status addendum (2026-12-17, M3 increment)

- **G1/G2 landed** in quality-prep (merged before 0.2.0): app/folder
  cells have `on_click` activation, and optional visible options
  buttons (Settings toggle, default off) open long-press menus
  without a long-press. The verdict above describes the audited M1
  build, not current main.
- **G3–G16 remain open** and are the M3 track F backlog
  ([M3-PLAN.md](M3-PLAN.md)); G3 is paired with drawer
  virtualization (track E). None of them is closed by static review.
- The device verification checklist above has **not** been run and
  recorded yet. Until it is, "TalkBack full task completion"
  (PLAN.md M3 exit) is unproven, including for the G1/G2 fixes.
- New surfaces in this increment (gesture settings, alias editing,
  widget drag handles) inherit this audit's bar: role + label +
  activation + a non-drag alternative for every action, checked
  against the gap register before merge.

## Status addendum (2026-12-18, 0.5.0)

- In code since the addendum above: only the topmost overlay is
  rendered/TalkBack-traversable (G6 modal direction), dialog
  roles/labels and contextual close labels, Apps/Search section
  summary + empty states, page-indicator group label, and a
  Settings → Accessibility → **Reduce motion** switch gating
  page-swipe slide and wallpaper parallax (G15 direction; the
  system remove-animations setting is still not read — the switch
  is separate, and says so in its own description).
- **No gap item is closed**: the device verification checklist
  still has not been run with TalkBack, and the owner reports
  gestures/widgets/wallpaper broken on his device generally
  ([DEVICE-TEST.md](DEVICE-TEST.md)), so there is currently no
  working daily-drive device to verify on.
- Next increment placeholders (0.6.0, in DEVICE-TEST Part 5):
  G7 touch targets, G13 clear-query control, G8 destructive-action
  confirmations, G10 in-folder reorder with a non-drag path.
