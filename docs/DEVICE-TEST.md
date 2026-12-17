# rustyhome — device test checklist (0.4.0)

0.4.0 is the owner-feedback release. The feedback from the first
device test of 0.3.0 (2026-12-17), verbatim:

> First version looks good, but add support for screens, opening
> home should always go back to home, whenever it's apps or
> search, I also do not understand the concept of search and apps
> ot should be the same, setting is good but I think it should be
> an app not button, opening an app should be a gesture or icon on
> main screen. Wallpeper is not showing up. Many standar guster
> are not working like change application.

Every item below maps to one of those points (or guards against a
regression). **None of this is device-verified yet** — this
checklist is the verification. Host tests and CI do not count as
device evidence.

**How to reply:** run through the list and reply with the numbers
of the items that fail (e.g. "7, 18, 24 fail"), plus device model
and Android version. A one-line note per failure helps ("18:
wallpaper still black"). Items that pass need no comment.

## Setup

1. Install 0.4.0 over the existing 0.3.0 (no uninstall). It
   updates in place; home layout, folders, widgets and settings
   from 0.3.0 are still there afterwards. rustyhome is still the
   default home app.
2. Set a distinctive system wallpaper (bright photo, not black)
   before starting, so item 18 is unambiguous.

## Screens (pages)

3. Swipe left and right on the home screen: pages change with the
   swipe, and the page indicator shows which page you are on.
4. Long-press empty home space → add page: a new empty page
   appears, you can swipe to it, and the indicator count grows.
5. Put an app icon on the new page, swipe away and back: the icon
   is still there. Force-stop/reopen rustyhome (or reboot): page
   and icon survive.
6. Remove an empty page (long-press home options, or swipe left
   past the last screen to add one first): the page is gone, the
   other pages and the dock are unchanged. Removing a page that
   still has icons/widgets is refused with a message.

## HOME always goes home

7. Swipe up to open Apps, then press HOME (gesture or button):
   you land on the first home screen, Apps closed.
8. Open Apps, type a search query so results are filtered, press
   HOME: first home screen, Apps closed. Reopen Apps: the old
   query is gone, full list shown.
9. Open a folder on the home screen, press HOME: home screen,
   folder closed.
10. Open rustyhome Settings, press HOME: home screen, Settings
    closed.
11. From inside another app, press HOME: rustyhome home screen.

## Apps and Search are the same thing

12. Swipe up from home: one Apps surface — search field at the
    top, the full all-apps list below it. There is no separate
    Search screen and no Search/Apps switcher.
13. Type a query: the list filters as you type. Clear the query:
    the full list comes back.
14. Tap an app in the full list, and one in filtered results:
    both launch. Scroll the full list top to bottom: every
    installed app is there (including work-profile apps, if any),
    scrolling is smooth.

## Settings is an app, not a button

15. The home screen has no Settings/Apps/Search header buttons.
16. rustyhome Settings appears in the Apps list like any other
    app; tapping it opens Settings.
17. A Settings icon is seeded on the home screen; tapping it
    opens Settings. It can be moved (and removed) like other
    icons — check both.

## Wallpaper

18. The wallpaper from item 2 is visible behind the home screen
    (grid, dock and labels still readable over it).
19. Long-press empty space → wallpaper: changing the wallpaper
    shows the new one on the home screen without restarting the
    app. If a live wallpaper is available, it shows (and
    animates) behind the home screen too.

## Standard gestures

20. Swipe up on the home screen opens Apps.
21. Swipe down on the home screen expands the notification shade
    (not rustyhome Settings). Swipe down again / use the shade
    normally; swipe up or Back closes it and you are back home.
22. Long-press empty home space opens home options with: Apps, add
    screen, remove screen, widget, wallpaper, rustyhome Settings. Each entry works (the
    widget entry opens the widget picker).
23. Double-tap empty home space does nothing by default. Set a
    double-tap action in rustyhome Settings → Gestures and confirm
    that action is what happens.
24. Long-press an app icon: menu opens (shortcuts, app info,
    remove, etc.). Drag the icon to a different position, into a
    folder, and into/out of the dock: it moves and stays where
    dropped ("change application" placement).
25. Drag an icon to the left/right screen edge: the page switches
    (or the icon moves to the adjacent page) so apps can be moved
    between screens.
26. Recents / quick-switch (system gesture or button) shows the
    system recents. Expected: rustyhome does not intercept it —
    a third-party launcher cannot own recents without an
    AccessibilityService, which rustyhome does not use. This item
    passes if system recents works normally.

## Back

27. Back from Apps returns home. Back from an open folder returns
    home. Back from Settings returns home (or to the previous
    Settings screen, then home). Back on the home screen does
    nothing strange (stays home).

## Regressions

28. Widgets placed before the update still show and update; add a
    new widget via item 22 and confirm it binds and displays.
29. Anything already configured still works: folders, dock,
    badges (if enabled), icon pack (if set), search aliases and
    frequency ranking (if enabled), layout export from Settings.

## Result

Reply with: failing item numbers + one line each, device model,
Android version. Record the outcome here (date, build, pass/fail
per item) once reported; until then 0.4.0 stays "not
device-verified" in [CHANGELOG.md](CHANGELOG.md).
