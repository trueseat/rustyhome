//! Configurable home-screen gestures: the core-owned types behind
//! the shell's gesture settings.
//!
//! Until 0.4.0 these types lived only in the GPUI shell, persisted
//! shell-locally in a plain `gestures.txt`, so gestures were not
//! part of backup export/import. They live in core now (same field
//! names, same wire strings, same defaults) so that:
//!
//! - the export envelope can carry them as an optional `gestures`
//!   object (see [`crate::persist`]: old exports without the field
//!   still import and leave the current gestures untouched, and
//!   0.4.0 builds ignore the unknown field and import the rest);
//! - the shell can drop its private copy and use one definition
//!   for the settings UI, `gestures.txt`, and backup.
//!
//! Only actions that already exist elsewhere in the shell are
//! mappable; no gesture can launch an arbitrary app or reach the
//! network. The closed enum is the validation: a hostile backup
//! cannot invent an action, only pick from this list (unknown
//! strings in an import fall back to that gesture's default — see
//! `gestures_from_json` in [`crate::persist`]).
//!
//! The quick-access panel ([`crate::quick_access`]), search,
//! torch, camera, calculator and sleep actions, plus two-finger
//! and edge swipes, were added after 0.10.3. Old `gestures.txt`
//! files and old backups simply lack the new keys and decode with
//! the new fields at their defaults; old builds reading a new
//! file ignore the unknown keys (and unknown action strings fall
//! back to that gesture's default there), so the format needs no
//! version bump in either direction.

/// An action a configurable home-screen gesture can trigger.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum GestureAction {
    None,
    OpenDrawer,
    Notifications,
    OpenSettings,
    HomeOptions,
    AddWidget,
    NextPage,
    PreviousPage,
    /// Open the quick-access panel ([`crate::quick_access`]).
    QuickAccess,
    /// Open the Apps surface with the search field focused.
    /// (The pre-0.4.0 separate Search surface; now the same
    /// surface as [`GestureAction::OpenDrawer`] plus focus.)
    Search,
    /// Toggle the torch/flashlight (platform layer).
    Torch,
    /// Open the camera (platform layer).
    Camera,
    /// Open the calculator (quick app / platform intent).
    Calculator,
    /// Put the device to sleep / lock. Named for what the
    /// platform can actually promise: a third-party launcher
    /// cannot force-lock without device-admin, so the shell maps
    /// this to the strongest sleep/lock route available and the
    /// label says so honestly.
    Sleep,
}

impl GestureAction {
    pub const ALL: [GestureAction; 14] = [
        GestureAction::None,
        GestureAction::OpenDrawer,
        GestureAction::Notifications,
        GestureAction::OpenSettings,
        GestureAction::HomeOptions,
        GestureAction::AddWidget,
        GestureAction::NextPage,
        GestureAction::PreviousPage,
        GestureAction::QuickAccess,
        GestureAction::Search,
        GestureAction::Torch,
        GestureAction::Camera,
        GestureAction::Calculator,
        GestureAction::Sleep,
    ];

    /// Settings-UI label.
    pub fn label(self) -> &'static str {
        match self {
            GestureAction::None => "Nothing",
            GestureAction::OpenDrawer => "Open apps",
            GestureAction::Notifications => "Notifications",
            GestureAction::OpenSettings => "rustyhome Settings",
            GestureAction::HomeOptions => "Home options",
            GestureAction::AddWidget => "Add widget",
            GestureAction::NextPage => "Next page",
            GestureAction::PreviousPage => "Previous page",
            GestureAction::QuickAccess => "Quick access",
            GestureAction::Search => "Search",
            GestureAction::Torch => "Torch",
            GestureAction::Camera => "Camera",
            GestureAction::Calculator => "Calculator",
            GestureAction::Sleep => "Sleep / lock",
        }
    }

    /// Canonical wire string, identical in `gestures.txt` and in
    /// the backup envelope's `gestures` object.
    pub fn as_str(self) -> &'static str {
        match self {
            GestureAction::None => "none",
            GestureAction::OpenDrawer => "drawer",
            GestureAction::Notifications => "notifications",
            GestureAction::OpenSettings => "settings",
            GestureAction::HomeOptions => "home-options",
            GestureAction::AddWidget => "widgets",
            GestureAction::NextPage => "next-page",
            GestureAction::PreviousPage => "previous-page",
            GestureAction::QuickAccess => "quick-access",
            GestureAction::Search => "search",
            GestureAction::Torch => "torch",
            GestureAction::Camera => "camera",
            GestureAction::Calculator => "calculator",
            GestureAction::Sleep => "sleep",
        }
    }

    /// Parse a wire string. `"search"` was the pre-0.4.0 separate
    /// Search surface (mapped to the drawer while no Search
    /// action existed); it is now the real
    /// [`GestureAction::Search`] — the same Apps surface with the
    /// search field focused — so a legacy file asking for search
    /// gets search. Anything unknown is `None`; callers decide
    /// whether that is an error or a fall-back to the default
    /// (backup import falls back, so a future action added by a
    /// newer build degrades to the default for that one gesture
    /// instead of refusing the whole backup).
    pub fn parse(text: &str) -> Option<GestureAction> {
        GestureAction::ALL
            .into_iter()
            .find(|action| action.as_str() == text.trim())
    }

    /// Next action in [`GestureAction::ALL`] order, wrapping — the
    /// settings UI cycles through actions on tap.
    pub fn next(self) -> GestureAction {
        let index = GestureAction::ALL
            .iter()
            .position(|action| *action == self)
            .unwrap_or(0);
        GestureAction::ALL[(index + 1) % GestureAction::ALL.len()]
    }
}

/// The configurable home gestures. Swipe left/right (page
/// change) and Recents/quick-switch are deliberately not here:
/// page swipe is fixed, and Recents is a system gesture a
/// third-party launcher cannot own without an AccessibilityService,
/// which rustyhome deliberately does not use. Two-finger swipes
/// and edge swipes (starting in the shell's edge zone) are
/// configurable; whether the shell can reliably distinguish them
/// from system gestures is a shell concern — core only owns the
/// binding.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct GestureConfig {
    pub swipe_up: GestureAction,
    pub swipe_down: GestureAction,
    pub double_tap_empty: GestureAction,
    pub long_press_empty: GestureAction,
    pub two_finger_swipe_up: GestureAction,
    pub two_finger_swipe_down: GestureAction,
    pub edge_swipe_left: GestureAction,
    pub edge_swipe_right: GestureAction,
}

impl Default for GestureConfig {
    fn default() -> Self {
        // Standard launcher gestures (0.4.0 device feedback):
        // up = Apps (search field on top), down = notifications,
        // long-press empty = home options (pages/widgets/wallpaper).
        // Double-tap had no default action (None) until quick
        // access existed; it now opens quick access — an existing
        // user's saved `double_tap_empty=none` still wins, only
        // fresh/missing values get the new default. Two-finger
        // down = quick access (the "expand" gesture), two-finger
        // up = search, edge swipes = quick access from either side.
        GestureConfig {
            swipe_up: GestureAction::OpenDrawer,
            swipe_down: GestureAction::Notifications,
            double_tap_empty: GestureAction::QuickAccess,
            long_press_empty: GestureAction::HomeOptions,
            two_finger_swipe_up: GestureAction::Search,
            two_finger_swipe_down: GestureAction::QuickAccess,
            edge_swipe_left: GestureAction::QuickAccess,
            edge_swipe_right: GestureAction::QuickAccess,
        }
    }
}

impl GestureConfig {
    /// The shell-local `gestures.txt` form. The first four lines
    /// are byte-identical to the 0.4.0 shell format; the
    /// two-finger/edge lines follow. Old builds ignore the extra
    /// keys; this build defaults them when an old file lacks them.
    pub fn encode_text(&self) -> String {
        format!(
            "swipe_up={}\nswipe_down={}\ndouble_tap_empty={}\nlong_press_empty={}\n\
             two_finger_swipe_up={}\ntwo_finger_swipe_down={}\n\
             edge_swipe_left={}\nedge_swipe_right={}\n",
            self.swipe_up.as_str(),
            self.swipe_down.as_str(),
            self.double_tap_empty.as_str(),
            self.long_press_empty.as_str(),
            self.two_finger_swipe_up.as_str(),
            self.two_finger_swipe_down.as_str(),
            self.edge_swipe_left.as_str(),
            self.edge_swipe_right.as_str(),
        )
    }

    /// Decode `gestures.txt`. Unknown keys/values are ignored
    /// (defaults kept) so a file written by a newer build never
    /// breaks an older one. This leniency is for the local file
    /// only; the backup envelope decoder in [`crate::persist`] is
    /// stricter about structure (types, forbidden keys).
    pub fn decode_text(text: &str) -> GestureConfig {
        let mut config = GestureConfig::default();
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let Some(action) = GestureAction::parse(value) else {
                continue;
            };
            match key.trim() {
                "swipe_up" => config.swipe_up = action,
                "swipe_down" => config.swipe_down = action,
                "double_tap_empty" => config.double_tap_empty = action,
                "long_press_empty" => config.long_press_empty = action,
                "two_finger_swipe_up" => config.two_finger_swipe_up = action,
                "two_finger_swipe_down" => config.two_finger_swipe_down = action,
                "edge_swipe_left" => config.edge_swipe_left = action,
                "edge_swipe_right" => config.edge_swipe_right = action,
                _ => {}
            }
        }
        config
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_0_4_0_shell_plus_new_gestures() {
        let default = GestureConfig::default();
        assert_eq!(default.swipe_up, GestureAction::OpenDrawer);
        assert_eq!(default.swipe_down, GestureAction::Notifications);
        // Was None until quick access existed.
        assert_eq!(default.double_tap_empty, GestureAction::QuickAccess);
        assert_eq!(default.long_press_empty, GestureAction::HomeOptions);
        assert_eq!(default.two_finger_swipe_up, GestureAction::Search);
        assert_eq!(default.two_finger_swipe_down, GestureAction::QuickAccess);
        assert_eq!(default.edge_swipe_left, GestureAction::QuickAccess);
        assert_eq!(default.edge_swipe_right, GestureAction::QuickAccess);
    }

    #[test]
    fn text_round_trip_and_legacy_search() {
        let config = GestureConfig {
            swipe_up: GestureAction::Notifications,
            swipe_down: GestureAction::None,
            double_tap_empty: GestureAction::Sleep,
            long_press_empty: GestureAction::AddWidget,
            two_finger_swipe_up: GestureAction::Torch,
            two_finger_swipe_down: GestureAction::Camera,
            edge_swipe_left: GestureAction::Calculator,
            edge_swipe_right: GestureAction::None,
        };
        assert_eq!(GestureConfig::decode_text(&config.encode_text()), config);
        assert_eq!(
            GestureConfig::default().encode_text(),
            "swipe_up=drawer\nswipe_down=notifications\n\
             double_tap_empty=quick-access\nlong_press_empty=home-options\n\
             two_finger_swipe_up=search\ntwo_finger_swipe_down=quick-access\n\
             edge_swipe_left=quick-access\nedge_swipe_right=quick-access\n"
        );
        // Legacy `search` is now the real Search action.
        assert_eq!(
            GestureConfig::decode_text("swipe_up=search\n").swipe_up,
            GestureAction::Search
        );
        // A pre-quick-access file (four keys, double-tap saved as
        // none) parses with the user's choice kept and the new
        // gestures at their defaults.
        let old = GestureConfig::decode_text(
            "swipe_up=drawer\nswipe_down=notifications\n\
             double_tap_empty=none\nlong_press_empty=home-options\n",
        );
        assert_eq!(old.double_tap_empty, GestureAction::None);
        assert_eq!(old.two_finger_swipe_down, GestureAction::QuickAccess);
        assert_eq!(old.edge_swipe_left, GestureAction::QuickAccess);
    }

    #[test]
    fn text_decode_ignores_unknown() {
        let config = GestureConfig::decode_text(
            "swipe_up=bogus\nswipe_down=next-page\nfuture_gesture=drawer\nnot a line\n",
        );
        assert_eq!(config.swipe_up, GestureAction::OpenDrawer);
        assert_eq!(config.swipe_down, GestureAction::NextPage);
        assert_eq!(GestureAction::None.next(), GestureAction::OpenDrawer);
        assert_eq!(
            GestureAction::PreviousPage.next(),
            GestureAction::QuickAccess
        );
        assert_eq!(GestureAction::Sleep.next(), GestureAction::None);
        for action in GestureAction::ALL {
            assert_eq!(GestureAction::parse(action.as_str()), Some(action));
        }
        assert_eq!(GestureAction::parse("launch-app"), None);
        assert_eq!(GestureAction::parse(""), None);
    }
}
