# Widgets never drew: NativeActivity takeSurface + panel windows

## Root cause (0.2.0–0.9.0, "widgets still not showing up")

`MainActivity` extends the vendored `GpuiInputActivity`, which
extends `android.app.NativeActivity`. NativeActivity's `onCreate`
calls:

```java
getWindow().takeSurface(this);
getWindow().takeInputQueue(this);
setContentView(new NativeContentView(this)); // a plain View
```

`Window.takeSurface()` contract: *"Take ownership of this window's
surface. The window's view hierarchy will no longer draw into the
surface, though it will otherwise continue to operate (such as for
receiving input events)."*

So GPUI/wgpu renders into the activity window's own surface, and
**no Android View inside that window ever draws** — not the widget
overlay layer added with `addContentView`, not the editor frame,
not the IME proxy (invisible by design). There is no `SurfaceView`
in the hierarchy at all, so SurfaceView z-order
(`setZOrderOnTop`/`setZOrderMediaOverlay`), `bringToFront`,
elevation and add-order were all irrelevant; the old
`makeSurfaceTranslucent` hunt for a SurfaceView under the decor
view silently found nothing. The hierarchy still measured, laid
out and received touches, which is why every probe could report
"verified visible with content" (attached, measured, children with
text) while zero widget pixels existed, and why hiding the
placeholder on that report made the widget "disappear" (0.8.0).

Evidence in-repo: `GpuiInputActivity extends NativeActivity`;
`android-activity` (native-activity feature) hands Rust the
`ANativeWindow` from the taken surface; vendored
`platform_view.rs` "hybrid composition" adds native views to the
same content hierarchy and has the same flaw.

## Fix: per-widget panel sub-windows

Each placed widget's `AppWidgetHostView` now lives in a container
that is the root of its own `TYPE_APPLICATION_PANEL` sub-window
attached to the activity window token (`WidgetBridge.ensurePanel*`).
The editor chrome uses `TYPE_APPLICATION_ATTACHED_DIALOG` (one
sub-window type higher, always above the widget it edits).

- A sub-window gets its own SurfaceFlinger layer above the
  activity window, so the widget composites over GPUI. No
  permission is required for attached panel windows (this is not
  `TYPE_APPLICATION_OVERLAY`).
- The panel is exactly the widget rect (`FLAG_NOT_TOUCH_MODAL`):
  touches inside go to the widget (clicks, long-press menu,
  unverified-tap intercept), touches outside fall through to the
  activity window and GPUI's native input queue. `FLAG_NOT_FOCUSABLE`
  keeps IME/Back with the activity.
- Coordinates: `FLAG_LAYOUT_IN_SCREEN | FLAG_LAYOUT_NO_LIMITS`,
  gravity top/start, decor on-screen offset added, cutout mode
  ALWAYS (API 28+) — the dp rect lands where GPUI drew the
  placeholder, including under the status bar.
- Hidden by the shell (Apps/Settings/menu/other page/drag) ⇒ the
  panel window is removed, so GPUI surfaces are never covered.
  Attached sub-windows are hidden by WindowManager together with
  the activity window when another app comes forward, and stay
  below bind-consent/configure activities.
- Activity recreation: panels are removed (`detach` on destroy,
  activity-change check in `attach`) and re-added on the new token;
  host views/containers survive.
- Verification now also requires the panel window to be added
  (`panel_not_added` stage, mirrored in
  `rustyhome-core::widget_visibility`); `verifyWidget` self-heals
  a missing panel before probing.

## Diagnostics

Placeholder always shows `stage=<exact stage> id=<id>` + provider.
Settings → diagnostics has **Copy diagnostics** / **Share
diagnostics…** (user-initiated clipboard / ACTION_SEND chooser;
nothing is sent by rustyhome itself). Diagnostics v2 includes
device model/Android version, panel counts/token/decor offset,
per-widget `panel_added`, `panel_rect_px` and `provider_info`
(min/max/target cells/resize/configure/category).

## pl.codziennik.pvprognoza

No public listing/documentation for this package was found in web
search (2026-12-20; exact-package and Polish queries) — it is not
indexed on Google Play under that id, so provider requirements
(Glance vs RemoteViews, min size, configure activity) could not be
confirmed externally. They do not need to be guessed: the picker
already enumerates the provider, bind/configure run through the
system flow, size options are reported on every sync, and
diagnostics v2 now prints the provider's declared
min/max/target/resize/configure. If the PV widget still fails
after the panel fix while the built-in test widget works, the
`provider_info` + `stage` lines are the evidence to send.

## Long-term alternative (not this change)

Migrating off NativeActivity to a plain Activity owning a real
`SurfaceView` (vendored `host.rs` path) would let GPUI composite
below sibling views in one window. That touches input, lifecycle,
IME and a11y plumbing everywhere; panel windows fix widgets
without destabilising the shell. Revisit if panel windows show
device-specific problems (OEM WindowManager quirks, TalkBack
traversal across windows, page-swipe move latency).
