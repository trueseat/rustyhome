# rustyhome — device test: gestures / widgets / wallpaper first

## Update (2026-12-20): widgets confirmed working

Owner report on 0.10.x: "Widget not visible message is not
needed. Now the widgets works fine." Widget content renders
on the owner's device (panel windows, 0.10.0+). 0.10.3
removes the placeholder "Widget not visible" text and toast;
the stage detail remains in Settings diagnostics only. The
widget diagnostic parts below (1c–1e) are kept for the
record; their "placeholder with stage text" expectations no
longer apply — a no-content widget now shows only the subtle
placeholder rect with a tap/long-press menu.

## Honest status (2026-12-18)

The owner reports that **gestures, widgets and wallpaper still do
not work on his device** after the 0.4.0 changes that were supposed
to fix them (standard gestures, transparent wallpaper surface) and
the 0.5.0 increment on top. So for those three areas this is no
longer "not device-verified yet" — the shipped fixes **did not work
on the owner's device**, and this checklist is a diagnostic to find
out where each one breaks, not a confirmation pass. Everything else
in 0.4.0/0.5.0 remains unverified on device; host tests and CI are
not device evidence. [CHANGELOG.md](CHANGELOG.md) and
[README.md](../README.md) say the same.

For the record, the original 0.3.0 device feedback (2026-12-17)
that 0.4.0 was built from, verbatim:

> First version looks good, but add support for screens, opening
> home should always go back to home, whenever it's apps or
> search, I also do not understand the concept of search and apps
> ot should be the same, setting is good but I think it should be
> an app not button, opening an app should be a gesture or icon on
> main screen. Wallpeper is not showing up. Many standar guster
> are not working like change application.

How to reply: copy the reply template at the end, fill in
PASS/FAIL per item (with what happened instead), and answer the
`rustyhome Q…` questions. Exact on-screen messages matter more than
summaries — quote toasts verbatim. Screenshots of the home screen
and of the Settings diagnostics line help a lot.

## rustyhome questions (answer first — they change the diagnosis)

- **rustyhome Q1 — device:** exact model (e.g. from Android
  Settings → About phone)?
- **rustyhome Q2 — Android/OEM:** Android version, and OEM skin +
  version if any (One UI / HyperOS / OxygenOS / Pixel / other)?
- **rustyhome Q3 — rustyhome version:** Android Settings → Apps →
  rustyhome → version shown there (rustyhome's own Settings does
  not display its version yet — that is a gap). Is it 0.5.0?
- **rustyhome Q4 — install path:** updated in place from 0.4.0 via
  F-Droid, fresh install, or APK sideload? Did the layout/settings
  from before survive the update?
- **rustyhome Q5 — default home:** is rustyhome the default home
  app right now (HOME button lands in rustyhome)?
- **rustyhome Q6 — navigation mode:** gesture navigation or
  3-button? (System edge gestures can eat launcher swipes.)
- **rustyhome Q7 — wallpaper kind:** static photo or live
  wallpaper? Set for Home screen, Lock screen, or both? Does the
  same wallpaper show correctly in the stock launcher?
- **rustyhome Q8 — widgets tried:** which widget(s) did you try to
  add (app + widget name), and what exactly happened?
- **rustyhome Q9 — gestures tried:** which gestures fail — all of
  them, or only some (e.g. swipe-down yes, swipe-up no)?

## Step 0 — record Settings state before touching anything

Open **rustyhome Settings** (the seeded Settings icon on the home
screen, or "rustyhome Settings" in the Apps list). Do not tap the
gesture rows yet — tapping a row cycles its value.

1. Scroll to the **Gestures** section and record the four rows
   verbatim. Defaults are:
   `Swipe up: Open apps`, `Swipe down: Notifications`,
   `Double-tap empty space: Nothing`,
   `Long-press empty space: Home options`.
   If yours differ, that itself is a finding (settings not saved /
   not loaded / changed by an import).
2. Note **Accessibility → Reduce motion** on or off (it stops the
   page-swipe slide and wallpaper parallax by design; turn it
   **off** for the wallpaper tests below and say so).
3. Scroll to the very bottom and copy/screenshot the diagnostics
   line. It reads exactly:

   ```text
   Diagnostics (local only): <N> apps · load <X>ms · first frame <Y>ms · frame p95 <Z>ms · PSS <M>MiB · home role: held|not held · pages <P> · font scale <F> · accessibility on|off · aliases <A> · frequency on|off
   ```

   What it should show, and what is a red flag:
   - `<N> apps` — roughly your installed-app count; `0` or far too
     few means enumeration is broken.
   - `first frame <Y>ms` — a positive number; `0ms` means no frame
     was ever recorded.
   - `home role: held` — must say **held**; `not held` means
     rustyhome is not the default home app and HOME/gesture
     behaviour is not the launcher's to control (fix via the
     "Set rustyhome as default home app…" row, then retest).
   - `pages <P>` — matches your home-screen count.
   - `frame p95`, `PSS`, `load` — any plausible value; quote them,
     they are context, not pass/fail here.
   - Known gap: the line has **no gesture/widget/wallpaper state**,
     so it cannot by itself say why those three fail. That is why
     the exact toasts below matter.

## Part 1 — Gestures (G)

Preconditions for every G item: on the home screen, no folder/menu
open. A "swipe" means a fast flick of at least ~2 cm, finished in
well under a second (the code thresholds are 72 dp vertical from
empty space, 90 dp starting on an icon, 48 dp horizontal; slow
drags are deliberately not gestures). Try each item **3 times** and
report successes as `x/3` — intermittent is a different bug than
never. For every FAIL, say what happened instead: nothing / icon
dragged / menu opened / page changed / app launched.

| # | Exact steps | PASS looks like |
|---|---|---|
| G1 | Swipe **up** starting on **empty** home space (not an icon, widget, dock, or the status bar) | Apps surface opens: search field on top, all-apps list below |
| G2 | Quick swipe **up** starting **on an app icon** (flick, do not hold) | Apps opens; the icon does not drag and no menu opens |
| G3 | Swipe **down** starting **mid-screen on empty space** (not from the very top edge — that is the system shade swipe and does not count) | Notification shade expands. FAIL variants to distinguish: (a) toast `Notifications unavailable: <exact text>` = gesture recognised, hidden shade API blocked on this OEM/Android; (b) absolutely nothing = gesture not recognised; (c) rustyhome Settings opens = old pre-0.4.0 behaviour, wrong build/config |
| G4 | Swipe **left**, then **right**, on empty space | Page changes each way, page indicator moves. Note: swiping left past the last page shows a hint and does NOT add a page (0.7.0); + adds one explicitly |
| G5 | **Long-press empty space**: touch and hold still ~1 s | "Home — screen n of m" panel with: Apps, Add screen, Remove this screen, Add widget…, Wallpaper…, rustyhome Settings, Close |
| G6 | **Long-press an app icon** ~1 s, release; then long-press again and drag | Menu for that app (shortcuts / app info / remove / move…); on drag, icon follows finger and stays where dropped |
| G7 | Double-tap: first set Settings → Gestures → Double-tap to e.g. `Open settings` (default `Nothing` correctly does nothing). Back home, **double-tap empty space** fast, same spot | rustyhome Settings opens. Afterwards set it back to `Nothing` if you prefer |
| G8 | Gesture settings persist: with G7's value still set, force-stop rustyhome (Android Settings → Apps → rustyhome → Force stop), reopen, check Settings → Gestures | The double-tap row still shows the value you set (not reset to `Nothing`) |
| G9 | HOME: open Apps, press HOME. Repeat from an open folder, from rustyhome Settings, and from inside another app | Every time: first home screen, Apps/folder/Settings closed. Reopening Apps shows no leftover search query |
| G10 | Back: from Apps, from a folder, from Settings; and Back on the home screen itself | Returns home each time; Back on home does nothing strange |
| G11 | Recents / quick-switch (system gesture or button) | System recents shows. rustyhome must **not** intercept it (it cannot own recents without an AccessibilityService, which it deliberately does not use) — PASS = system behaviour |

Isolation note: if G1/G5 fail, Apps/Settings/widgets/wallpaper are
still reachable without gestures (seeded icons; Settings rows) —
use those paths in Parts 2–3 so a gesture failure does not mask a
widget/wallpaper failure.

## Part 1b — 0.7.0 feedback fixes

| # | Exact steps | PASS looks like |
|---|---|---|
| F1 | Open Apps, swipe up/down through the list, flick for momentum | List scrolls and coasts; pull down at top closes Apps |
| F1b | After F1, open Settings → Diagnostics, read the Apps scroll/pan lines | `Apps pan: N event(s), M pan start(s), 0 blocked`, last offset moved (e.g. `0->-600`); `Apps scroll` min_offset is about -(content-view), not ~-200. If blocked > 0, the line names the gate |
| F2 | Back button and back gesture from Apps, Settings, folder, menu; Back on home | Goes back a layer each time, never closes rustyhome; home Back does nothing |
| F3 | Long-press icon, drag to another cell/page edge/dock, drop; drag from Apps to home; Back mid-drag | Icon follows finger, target highlights, drop applies; Back cancels |
| F4 | Widget picker search field: type part of a widget/app name | List filters; clear restores; empty state when no match |
| F5 | Settings: icons on sections/rows; toggle icons off/on | Icons visible by default; toggle hides/shows, persists |
| F6 | Force-stop, reopen rustyhome, time to usable home | Home appears quickly, apps/icons fill in after |
| F7 | Swipe past last screen repeatedly | Hint toast each time, no new screen created; + creates one |
| F8 | Agent access in Settings | Section explains local API; no grants listed initially |

## Part 1c — 0.8.0 loading-widget + drag fixes

Owner report on 0.7.0: "I'm still seeing loading widget, drag
and drop is not working."

| # | Exact steps | PASS looks like |
|---|---|---|
| D1 | Long-press a home icon, keep holding, drag to another cell, release | Menu opens on hold; moving closes it, icon follows finger, drop applies. Repeat for dock, folder item, Apps→home |
| D2 | Long-press icon → **Move (tap destination)** → tap an empty cell; repeat and tap a page dot first, then a cell; repeat and press Back | Banner "Moving X…", highlighted empty cells, tap places; page change keeps move mode; Back cancels |
| D3 | Add **rustyhome test widget** from the picker | Shows "rustyhome test widget, id=…, time" — proves host pipeline. If this stays loading, screenshot Settings → diagnostics widget lines |
| D4 | Tap the stuck PV widget placeholder → **Repair / rebind widget**, accept any system dialog | Toast "Widget repaired: pl.codziennik.pvprognoza", same position/size, real content replaces placeholder |
| D5 | If D4 still loading: Settings → diagnostics, copy the `widget id=… stage=… bound=… received=… child_count=… attached=… measured=…` line + placeholder exact text | — (evidence, not pass/fail) |

## Part 1d — widget never-disappear fix (post-0.8.0)

Owner report on 0.8.0: "Widget now disappear" (PV widget). Rule
under test: a placed widget always shows either verified native
content or its placeholder with a working menu — never blank
space.

| # | Exact steps | PASS looks like |
|---|---|---|
| N1 | Look at the PV widget rect on the home screen | Either real PV content, or a placeholder naming `pl.codziennik.pvprognoza` with a stage (e.g. `views_no_content`, `stale_binding`) — never empty wallpaper |
| N2 | Tap the placeholder (or the blank rect); long-press it too | Widget menu opens both ways (Refresh / Repair / Remove reachable) |
| N3 | Menu → **Refresh widget**, wait ~15 s | Placeholder shows during refresh; then content, or placeholder again with stage — never blank |
| N4 | Menu → **Repair / rebind widget**, accept any dialog, wait | Same rect; content replaces placeholder, or placeholder with stage remains |
| N5 | Add **rustyhome test widget**, then open/close Apps, switch pages away and back, lock/unlock | Test widget content returns each time (or placeholder with stage, never blank) |
| N6 | If any step shows blank space: Settings → diagnostics, copy the `widget id=… stage=… verified=… content_count=… child_count=… attached=… parent_is_layer=… measured=… last_reported=…` line | — (evidence, not pass/fail) |

## Part 1e — widget panel windows (post-0.9.0, takeSurface fix)

Root cause found: NativeActivity takes the window surface for
GPUI, so views inside the activity window never drew — widgets
were measured/laid out but had no pixels. Widgets now live in
per-widget panel sub-windows (docs/WIDGET-PANELS.md). This is the
first build where widget content can physically appear.

| # | Exact steps | PASS looks like |
|---|---|---|
| P1 | Look at the home screen (existing PV widget, no re-add) | Real PV content in its rect, or placeholder with exact `stage=… id=…` — never blank |
| P2 | Add **rustyhome test widget** | "rustyhome test widget, id=…, time" visible; tap it (time updates / provider tap), long-press it (widget menu) |
| P3 | Swipe pages left/right past the widget; open Apps, Settings, a menu; close them | Widget moves with its page / hides under surfaces, returns after; never floats over Apps/Settings/menus |
| P4 | Long-press widget → Move/resize (editor) | Editor frame + handles visible over the widget; drag moves/resizes; Done applies |
| P5 | Tap empty home space, swipe up/down/left/right starting outside the widget; then starting on the widget | Outside: shell gestures work. On widget: widget gets the touch (no page swipe) |
| P6 | Lock/unlock, HOME from another app, force-stop + reopen | Widget content returns each time |
| P7 | If anything fails: Settings → diagnostics → **Copy diagnostics** (or Share…) and send the text + placeholder exact text + device/Android version | — (evidence; includes `panels_added=`, `panel_added=`, `stage=`, `provider_info=`) |

## Part 1f — two-swipe screen creation (0.10.1)

| # | Exact steps | PASS looks like |
|---|---|---|
| S1 | Go to the last screen, swipe to move right past it once | Message "Swipe right again to create a new screen"; no new screen yet (page dots unchanged) |
| S2 | Immediately swipe right one more time | New empty screen created and shown; message "Screen created — screen N of M"; page dots +1 |
| S3 | On the new last screen, swipe right once, wait >4 s for the message to disappear, swipe right again | Hint shows again; still no new screen (expired hint re-arms, does not create) |
| S4 | Tap **+** / home options → add screen | Screen created directly with the same "Screen created" message |
| S5 | Open **Add widget** (first time after reboot, then again) | Page appears immediately (skeleton or list), list fills in; second open is instant from cache. Diagnostics shows picker load ms |
| S6 | In Apps tap the mode button repeatedly | Cycles Alphabetical -> By usage (Today/This week/This month/Later) -> Install newest -> Install oldest, immediately each tap; search still works in each mode; mode persists after reopen |

## Part 2 — Widgets (W)

Use a simple, known-good widget first (e.g. a clock), then the one
from rustyhome Q8 if different.

| # | Exact steps | PASS looks like |
|---|---|---|
| W1 | Open the picker **without gestures**: rustyhome Settings → `Add widget…` row. (Also try long-press empty → Add widget… if G5 passed; report both paths separately) | "Add widget" screen listing providers as `label · WxH · package`. FAIL variant: `No widget providers found` = provider enumeration broken |
| W2 | Tap the clock widget row | Either a system bind dialog ("allow rustyhome to create widgets?"-style) and/or the widget's own configure screen, with toast `Setting up widget…`. FAIL variants: toast `Widget bind failed: <exact text>`, or nothing at all |
| W3 | Accept the bind dialog / finish configure (or cancel once and retry, noting both) | Toast `Widget added: <label>`, you are back on the home screen, and the widget is placed (first free space, or a new page if full) showing real content — not blank, not a permanent spinner/placeholder. FAIL variants: `Widget setup cancelled`, `No room for that widget`, `Could not place widget: <exact text>`, placed but blank |
| W4 | Tap the placed widget; wait for it to update (clock: next minute) | Widget responds / updates like in the stock launcher |
| W5 | Long-press the widget; resize by one cell, move to another cell, cancel once | Widget menu (move/resize/remove) or editor frame with drag handles; resize/move apply, cancel restores |
| W6 | Press HOME from another app; then force-stop rustyhome and reopen; then reboot if convenient | Widget still placed and showing content after each. FAIL: gone, blank, or "provider gone" toast |
| W7 | Widgets placed **before** the 0.4.0/0.5.0 update (if any) | Still show and update; if they vanished or went blank at the update, say at which version |
| W8 | Remove the test widget via its menu | Toast `Widget removed`, cell freed, no ghost left behind |

## Part 3 — Wallpaper (P)

Judge wallpaper on the **home screen** only: Apps/Settings
deliberately use a much darker scrim, so wallpaper being faint
there is by design, not a failure. Reduce motion off (Step 0).

| # | Exact steps | PASS looks like |
|---|---|---|
| P1 | In **system** settings, set a bright, distinctive static photo as **Home screen** wallpaper (not lock-only). Press HOME | The photo is clearly visible behind the home grid/dock/labels. FAIL variants: black, solid dark colour, old wallpaper, or so darkened it is unrecognisable — screenshot it |
| P2 | Change it via rustyhome: Settings → `Wallpaper…` row (also long-press empty → Wallpaper… if G5 passed; report both) | System wallpaper picker opens. FAIL: nothing opens at all |
| P3 | In the picker choose a different photo, apply to Home, return to rustyhome | New wallpaper shows **without** force-stopping rustyhome. If it only appears after force-stop/reboot, that is a FAIL variant worth naming |
| P4 | If you use a **live wallpaper**: set it for Home, return home, watch ~10 s | It shows and animates behind the home screen |
| P5 | With ≥2 home pages, swipe between pages slowly | Wallpaper shifts slightly (parallax) with the page. No shift with Reduce motion on is expected; with it off, no shift is a minor FAIL |
| P6 | If your OEM allows different lock/home wallpapers: set them differently, lock and unlock | Lock shows the lock wallpaper, home shows the home wallpaper (not the lock one, not black) |

## Part 4 — the rest, briefly (0.4.0/0.5.0, still unverified)

Report PASS/FAIL per line; one line each is enough.

- **Screens:** add page (long-press options), icon survives
  swipe away/back and force-stop; removing an empty page works,
  removing a non-empty page is refused with a message.
- **Apps/Search one surface:** search field filters as you type,
  clearing restores the full list, every installed app present
  (work profile included if any), scrolling smooth, tap launches
  from both full and filtered lists. A shortcut you know exists
  (long-press menu item of some app) is findable by searching its
  label (0.5.0 shortcut sweep); if the sweep was truncated a
  status note says so.
- **Settings is an app:** no header buttons on home; Settings in
  Apps list and as seeded icon; icon movable/removable.
- **0.5.0 backup:** export, change a gesture + layout, import the
  export: layout and gestures restored; undo restores the
  pre-import gestures too. Import a pre-0.5.0 export if you have
  one: current gestures are left untouched.
- **0.5.0 widget rebind:** import a backup containing widgets:
  restore prompt appears per widget; force-stop mid-queue and
  reopen: prompt returns (queue persists), placeholders visible.
- **0.5.0 locked profile** (only if you use Private Space/work):
  lock it: its apps vanish from Apps/search/home, no Settings
  profile row for a hidden locked Private Space; unlock: they
  return.
- **0.5.0 reduce motion:** Settings → Accessibility → Reduce
  motion on: page swipe no longer slides/parallaxes, page still
  turns; off restores both.
- **Regressions:** folders, dock, badges (if enabled), icon pack
  (if set), aliases/frequency (if enabled) still work.
- **Context-menu popups (post-0.8.0):** long-press a home icon,
  a dock icon, an Apps/search item, a folder item, a widget and
  empty home space: each opens a small card next to the item
  (above dock/low icons), not a full-screen sheet; wallpaper
  visible around it. Tap outside the card dismisses; Back
  dismisses one layer (menu over folder returns to the folder).
  Releasing the long press must not dismiss it, and dragging
  from the long press still drags. A menu with many shortcuts
  scrolls inside the card. TalkBack: card announces as a menu
  ("Options for …"), rows are menu items, Close and Back work.

## Part 5 — 0.6.0 placeholders (not shipped; do not test yet)

Placeholders so the next increment's checklist exists before the
code does. Nothing here is expected to work in 0.5.0:

- **0.6-P1 a11y targets:** chips/page dots ≥48 dp touch targets,
  TalkBack activation + labels (audit G7).
- **0.6-P2 clear-query:** visible clear button in Apps search,
  TalkBack-labelled, restores full list (audit G13).
- **0.6-P3 confirmations:** destructive actions (reset, remove,
  uninstall path) ask first / are distinguishable (audit G8).
- **0.6-P4 folder reorder:** reorder items inside a folder (drag
  and a non-drag menu alternative), order persists and travels in
  backup (audit G10; core `folder_move_item` already exists).

## Part 6 — feed (-1 panel) access (0.12.2)

Owner report on 0.12.1: "Rustyfeed is not available accessible
in rustyhome". With rustyfeed installed:

- **F1 status:** Settings → Feed status line says
  `dev.rustyhome.feed installed, selected and connected`
  (never "not installed" while it is installed), without
  tapping Refresh first.
- **F2 first swipe:** force-stop rustyhome (or reboot), swipe
  right on the first screen once — the feed opens (a brief
  "Feed connecting…" toast then opening is acceptable).
- **F3 fallback:** Settings → Feed → "Open feed now" opens the
  panel over Home; Back/Home/left-swipe closes it.
- **F4 failure visible:** force-stop rustyfeed, then swipe /
  Open feed — either it reconnects and opens, or a
  "Feed unavailable: …" toast with a reason appears (never a
  silent dead swipe). Diagnostics shows the same reason.
- **F5 Off respected:** Settings → Feed → Off, restart
  rustyhome: no bind, swipe does nothing, status says Off.

- **F6 degradation + fallback (0.12.3):** with a broken/absent
  panel path (e.g. force-stop rustyfeed, or its bind failing),
  Settings → Feed → "Open feed now" opens the rustyfeed app
  itself and the toast/status line names the failure stage
  (e.g. `null_binding`, `connect_timeout`); a swipe instead
  shows the hint panel with "Open dev.rustyhome.feed app" /
  "Retry panel". After leaving and returning to Home
  (activity recreated), swipe right still opens the panel
  (re-attach on resume/open, no dead window).

## Reply template

```text
rustyhome device test
Q1 device:  Q2 Android/OEM:  Q3 rustyhome version:
Q4 install path:  Q5 default home:  Q6 nav mode:
Q7 wallpaper kind:  Q8 widgets tried:  Q9 gestures failing:
Gestures rows (Step 0): swipe-up= swipe-down= double-tap= long-press=
Reduce motion: on/off
Diagnostics line: <paste whole line>
G1 x/3 PASS/FAIL (instead: )   G2 x/3   G3 x/3 (toast: )
G4 x/3   G5 x/3   G6 x/3   G7 x/3   G8 PASS/FAIL
G9 PASS/FAIL   G10 PASS/FAIL   G11 PASS/FAIL
W1 (Settings path / long-press path):   W2 (toast: )   W3 (toast: )
W4   W5   W6 (HOME / force-stop / reboot)   W7   W8
P1 (screenshot)   P2   P3   P4   P5   P6
Part 4 failures:
```

Record the outcome here (date, build, per-item result) once
reported. Until G/W/P pass on the owner's device, gestures,
widgets and wallpaper stay listed as **broken on the owner's
device** in [CHANGELOG.md](CHANGELOG.md), however green host tests
are.
