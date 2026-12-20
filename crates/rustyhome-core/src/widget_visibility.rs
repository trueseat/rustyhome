//! Never-disappear widget visibility policy (fix09).
//!
//! A placed widget must always be represented on the home screen:
//! either by its native `AppWidgetHostView`, verified to actually
//! show content, or by the shell placeholder (which is also the
//! menu target: tap when the native view is absent, long-press /
//! tap-intercept when a blank native view covers it). The 0.8.0
//! bug was a one-way latch: the bridge reported `widget_views` as
//! soon as a RemoteViews update produced any child — before
//! attach/layout, and without checking that the child showed
//! anything — and both sides then treated the widget as loaded
//! forever. A blank/transparent/empty/detached native view hid
//! the placeholder and disabled recovery, so the widget simply
//! disappeared (device report: PV widget, previously stuck on
//! "Loading widget…", gone entirely on 0.8.0).
//!
//! This module is the pure, host-testable half of the policy. The
//! Java bridge mirrors [`assess_probe`] against the real view tree
//! (it is the only side that can see it) and reports transitions:
//! `widget_views <id>` only for [`WidgetStage::VerifiedVisible`],
//! `widget_unloaded <id> <stage>` for every other stage a
//! previously-verified (or newly created/removed) view falls into.
//! The shell feeds those events into [`WidgetVisibilityTracker`];
//! the placeholder is drawn exactly when
//! [`WidgetVisibilityTracker::placeholder_visible`] says so.
//! Loaded state is therefore reversible in both directions and
//! never survives an error, a refresh, a repair, a removal, or a
//! layout replacement.
//!
//! Panel-window round (post-0.9.0): verification was necessary but
//! not sufficient — the bridge probed a view hierarchy inside the
//! NativeActivity window, whose surface GPUI owns via
//! `Window.takeSurface()`, so that hierarchy never drew at all and
//! "verified visible" widgets were invisible. Widgets now live in
//! per-widget `TYPE_APPLICATION_PANEL` sub-windows, and the probe
//! additionally requires that panel window to be added
//! ([`WidgetStage::PanelNotAdded`]) before anything may verify.

use std::collections::{HashMap, HashSet};

/// What the bridge observed about one native host view at probe
/// time. All fields are plain facts; [`assess_probe`] decides.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NativeWidgetProbe {
    /// The shell's sync spec wants this widget on screen now
    /// (home screen, current page, profile unlocked, no modal).
    /// `false` is intentional hiding, not a failure.
    pub desired_visible: bool,
    /// Host view's parent is its panel-window container.
    pub parent_is_layer: bool,
    /// The widget's panel sub-window is added to the
    /// WindowManager. Without it the view tree exists but has no
    /// drawing surface of its own (the takeSurface bug).
    pub panel_window_added: bool,
    /// `View.isAttachedToWindow()`.
    pub attached: bool,
    /// Host view visibility is `VISIBLE`.
    pub host_visible: bool,
    /// Window visibility is `VISIBLE`.
    pub window_visible: bool,
    /// Host view alpha is meaningfully above zero.
    pub alpha_positive: bool,
    /// `getMeasuredWidth()` in px.
    pub measured_width: i32,
    /// `getMeasuredHeight()` in px.
    pub measured_height: i32,
    /// Direct children of the host view (RemoteViews root count).
    pub child_count: i32,
    /// Descendants that visibly show something: non-empty text,
    /// an image drawable, a non-transparent background, a progress
    /// indicator, … — each itself visible, alpha-positive and
    /// measured above zero. An empty/transparent container tree
    /// counts 0 even when `child_count > 0`.
    pub visible_content_count: i32,
}

/// The stage a probe resolves to. Only `VerifiedVisible` may hide
/// the placeholder; only `HiddenByShell` is not a failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WidgetStage {
    VerifiedVisible,
    HiddenByShell,
    /// No RemoteViews root at all (`child_count == 0`), including
    /// a null/empty update after a previously good one.
    ViewsEmpty,
    /// Children exist but none visibly shows content (empty or
    /// transparent provider layout).
    ViewsNoContent,
    /// Host view is not in its panel container (removal / failed
    /// re-parenting).
    ViewNotInLayer,
    /// In its container, but the panel sub-window is not added
    /// (no window token yet, WindowManager refused, activity
    /// recreating): no surface, no pixels.
    PanelNotAdded,
    /// Panel added but the view is not attached to the window.
    ViewDetached,
    /// Host or window visibility is not `VISIBLE` while the shell
    /// wants the widget shown.
    ViewInvisible,
    /// Alpha is (near) zero while the shell wants it shown.
    ViewTransparent,
    /// Measured size is zero in some dimension (not laid out, or
    /// laid out at 0x0 so the provider renders nothing).
    ViewUnmeasured,
}

impl WidgetStage {
    /// Stable token used on the wire (`widget_unloaded <id>
    /// <stage>`), in diagnostics, and on the placeholder.
    pub fn token(self) -> &'static str {
        match self {
            WidgetStage::VerifiedVisible => "views_verified_visible",
            WidgetStage::HiddenByShell => "hidden_by_shell",
            WidgetStage::ViewsEmpty => "views_empty",
            WidgetStage::ViewsNoContent => "views_no_content",
            WidgetStage::ViewNotInLayer => "view_not_in_layer",
            WidgetStage::PanelNotAdded => "panel_not_added",
            WidgetStage::ViewDetached => "view_detached",
            WidgetStage::ViewInvisible => "view_invisible",
            WidgetStage::ViewTransparent => "view_transparent",
            WidgetStage::ViewUnmeasured => "view_unmeasured",
        }
    }

    /// Whether this stage must (re)show the placeholder and run
    /// recovery. Intentional hiding and verified visibility must
    /// not; everything else must.
    pub fn is_failure(self) -> bool {
        !matches!(
            self,
            WidgetStage::VerifiedVisible | WidgetStage::HiddenByShell
        )
    }
}

/// Decide a probe. Host attachment/visibility/geometry defects
/// are reported before the content count, because a detached or
/// unmeasured tree cannot show content whatever it contains; the
/// content check is the final gate (the PV-widget shape: a root
/// exists, is laid out, and still shows nothing). A widget
/// the shell intentionally hides is never a failure, whatever
/// its content state — it is re-probed when shown again.
pub fn assess_probe(probe: &NativeWidgetProbe) -> WidgetStage {
    if !probe.desired_visible {
        return WidgetStage::HiddenByShell;
    }
    if probe.child_count <= 0 {
        return WidgetStage::ViewsEmpty;
    }
    if !probe.parent_is_layer {
        return WidgetStage::ViewNotInLayer;
    }
    if !probe.panel_window_added {
        return WidgetStage::PanelNotAdded;
    }
    if !probe.attached {
        return WidgetStage::ViewDetached;
    }
    if !probe.host_visible || !probe.window_visible {
        return WidgetStage::ViewInvisible;
    }
    if !probe.alpha_positive {
        return WidgetStage::ViewTransparent;
    }
    if probe.measured_width <= 0 || probe.measured_height <= 0 {
        return WidgetStage::ViewUnmeasured;
    }
    if probe.visible_content_count <= 0 {
        return WidgetStage::ViewsNoContent;
    }
    WidgetStage::VerifiedVisible
}

/// Shell-side loaded/placeholder state, keyed by appWidgetId.
///
/// Invariant: an id is in `verified` only between a
/// `VerifiedVisible` report and the next unload/error/refresh/
/// repair/removal for that id. There is no path that latches it.
#[derive(Debug, Default)]
pub struct WidgetVisibilityTracker {
    verified: HashSet<i32>,
    /// Last failure stage token per id, for placeholder text and
    /// diagnostics. Cleared when the widget verifies.
    stages: HashMap<i32, String>,
}

impl WidgetVisibilityTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Bridge verified the native view visible with content.
    /// Returns true when this changed state (was not verified).
    pub fn on_verified(&mut self, id: i32) -> bool {
        self.stages.remove(&id);
        self.verified.insert(id)
    }

    /// Native view became empty/invisible/detached/removed, or a
    /// refresh/repair/error invalidated it. The placeholder comes
    /// back. Returns true when the widget had been verified (the
    /// user-visible regression worth a status line).
    pub fn on_unloaded(&mut self, id: i32, stage: &str) -> bool {
        self.stages.insert(id, stage.to_string());
        self.verified.remove(&id)
    }

    pub fn is_verified(&self, id: i32) -> bool {
        self.verified.contains(&id)
    }

    /// Last failure stage token for an unverified widget.
    pub fn stage(&self, id: i32) -> Option<&str> {
        self.stages.get(&id).map(String::as_str)
    }

    /// The never-disappear rule: every placed widget that is not
    /// currently verified visible gets its placeholder (and with
    /// it a menu target), whatever stage it is in.
    pub fn placeholder_visible(&self, placed_id: i32) -> bool {
        !self.is_verified(placed_id)
    }

    /// Drop all state for ids no longer placed (explicit removal,
    /// agent delete, import/undo superseding placements). Placed
    /// ids keep their state.
    pub fn retain_placed(&mut self, placed: &HashSet<i32>) {
        self.verified.retain(|id| placed.contains(id));
        self.stages.retain(|id, _| placed.contains(id));
    }

    /// Layout replaced wholesale (import/undo/reset): no native
    /// view has been verified against the new placements yet, so
    /// every placeholder shows until the bridge re-verifies.
    pub fn clear(&mut self) {
        self.verified.clear();
        self.stages.clear();
    }
}

/// Whether the shell must re-send the widget sync spec. A stale
/// periodic re-sync is required even when every widget is
/// verified: spec-equality suppression must not strand a widget
/// whose native view was detached/removed from the overlay after
/// it verified (the bridge re-parents and re-probes on sync).
pub fn should_resync(spec_changed: bool, stale: bool, has_widgets: bool) -> bool {
    spec_changed || (stale && has_widgets)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn good_probe() -> NativeWidgetProbe {
        NativeWidgetProbe {
            desired_visible: true,
            parent_is_layer: true,
            panel_window_added: true,
            attached: true,
            host_visible: true,
            window_visible: true,
            alpha_positive: true,
            measured_width: 400,
            measured_height: 300,
            child_count: 1,
            visible_content_count: 3,
        }
    }

    #[test]
    fn only_fully_visible_content_verifies() {
        assert_eq!(assess_probe(&good_probe()), WidgetStage::VerifiedVisible);
        // Each single defect defeats verification, with its stage.
        let cases: Vec<(NativeWidgetProbe, WidgetStage)> = vec![
            (
                NativeWidgetProbe {
                    child_count: 0,
                    visible_content_count: 0,
                    ..good_probe()
                },
                WidgetStage::ViewsEmpty,
            ),
            (
                // The 0.8.0 PV shape: a root exists, shows nothing.
                NativeWidgetProbe {
                    visible_content_count: 0,
                    ..good_probe()
                },
                WidgetStage::ViewsNoContent,
            ),
            (
                NativeWidgetProbe {
                    parent_is_layer: false,
                    ..good_probe()
                },
                WidgetStage::ViewNotInLayer,
            ),
            (
                NativeWidgetProbe {
                    panel_window_added: false,
                    ..good_probe()
                },
                WidgetStage::PanelNotAdded,
            ),
            (
                NativeWidgetProbe {
                    attached: false,
                    ..good_probe()
                },
                WidgetStage::ViewDetached,
            ),
            (
                NativeWidgetProbe {
                    host_visible: false,
                    ..good_probe()
                },
                WidgetStage::ViewInvisible,
            ),
            (
                NativeWidgetProbe {
                    window_visible: false,
                    ..good_probe()
                },
                WidgetStage::ViewInvisible,
            ),
            (
                NativeWidgetProbe {
                    alpha_positive: false,
                    ..good_probe()
                },
                WidgetStage::ViewTransparent,
            ),
            (
                NativeWidgetProbe {
                    measured_width: 0,
                    ..good_probe()
                },
                WidgetStage::ViewUnmeasured,
            ),
            (
                NativeWidgetProbe {
                    measured_height: 0,
                    ..good_probe()
                },
                WidgetStage::ViewUnmeasured,
            ),
        ];
        for (probe, stage) in cases {
            assert_eq!(assess_probe(&probe), stage, "{probe:?}");
            assert!(stage.is_failure());
        }
    }

    #[test]
    fn child_count_alone_never_verifies() {
        // Regression for the exact 0.8.0 latch: childCount > 0 was
        // enough to hide the placeholder forever.
        let probe = NativeWidgetProbe {
            attached: false,
            measured_width: 0,
            measured_height: 0,
            visible_content_count: 0,
            ..good_probe()
        };
        assert_ne!(assess_probe(&probe), WidgetStage::VerifiedVisible);
    }

    #[test]
    fn perfect_view_tree_without_panel_window_never_verifies() {
        // Regression for the takeSurface bug (0.2.0-0.9.0): a host
        // view inside the NativeActivity window could be attached,
        // measured, visible and full of content — every probe fact
        // green — and still draw nothing, because GPUI owns that
        // window's surface. Only the panel sub-window gives the
        // widget a surface; without it, placeholder stays.
        let probe = NativeWidgetProbe {
            panel_window_added: false,
            ..good_probe()
        };
        let stage = assess_probe(&probe);
        assert_eq!(stage, WidgetStage::PanelNotAdded);
        assert_eq!(stage.token(), "panel_not_added");
        assert!(stage.is_failure());
        let mut tracker = WidgetVisibilityTracker::new();
        tracker.on_unloaded(7, stage.token());
        assert!(tracker.placeholder_visible(7));
        assert_eq!(tracker.stage(7), Some("panel_not_added"));
    }

    #[test]
    fn intentional_hiding_is_not_a_failure() {
        let probe = NativeWidgetProbe {
            desired_visible: false,
            child_count: 0,
            visible_content_count: 0,
            attached: false,
            host_visible: false,
            ..good_probe()
        };
        let stage = assess_probe(&probe);
        assert_eq!(stage, WidgetStage::HiddenByShell);
        assert!(!stage.is_failure());
    }

    #[test]
    fn loaded_state_is_reversible() {
        let mut tracker = WidgetVisibilityTracker::new();
        // Placed but never verified: placeholder.
        assert!(tracker.placeholder_visible(7));
        assert!(tracker.on_verified(7));
        assert!(!tracker.placeholder_visible(7));
        assert!(!tracker.on_verified(7), "re-verify is not a change");
        // Views become empty after loading: placeholder returns.
        assert!(tracker.on_unloaded(7, WidgetStage::ViewsEmpty.token()));
        assert!(tracker.placeholder_visible(7));
        assert_eq!(tracker.stage(7), Some("views_empty"));
        // And it can verify again (recovery worked).
        assert!(tracker.on_verified(7));
        assert_eq!(tracker.stage(7), None);
        // Removal from the layer also unloads.
        assert!(tracker.on_unloaded(7, WidgetStage::ViewNotInLayer.token()));
        assert!(tracker.placeholder_visible(7));
        // Unloading an already-unloaded widget is not a regression.
        assert!(!tracker.on_unloaded(7, WidgetStage::ViewDetached.token()));
        assert_eq!(tracker.stage(7), Some("view_detached"));
    }

    #[test]
    fn retain_and_clear_drop_stale_verified_state() {
        let mut tracker = WidgetVisibilityTracker::new();
        tracker.on_verified(1);
        tracker.on_verified(2);
        tracker.on_unloaded(3, "views_empty");
        tracker.retain_placed(&HashSet::from([1, 3]));
        assert!(tracker.is_verified(1));
        assert!(!tracker.is_verified(2), "removed placement forgotten");
        assert_eq!(tracker.stage(3), Some("views_empty"));
        tracker.clear();
        assert!(tracker.placeholder_visible(1));
        assert_eq!(tracker.stage(3), None);
    }

    #[test]
    fn stale_resync_runs_even_when_all_verified() {
        assert!(should_resync(true, false, false));
        assert!(should_resync(false, true, true));
        assert!(!should_resync(false, true, false));
        assert!(!should_resync(false, false, true));
    }
}
