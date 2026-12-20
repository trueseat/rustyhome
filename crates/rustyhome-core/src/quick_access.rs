//! Quick-access pins: the configurable shortcut row/panel behind
//! the `QuickAccess` gesture action (and any shell surface that
//! shows it).
//!
//! A pin is either a launchable app ([`AppId`]: component +
//! profile, like everywhere else in core) or a built-in action the
//! platform layer performs (torch, camera, …). The list is capped
//! ([`MAX_QUICK_ACCESS_PINS`]) so the panel stays one glanceable
//! row/grid on old devices and a hostile config file cannot grow
//! it without bound.
//!
//! Persistence is a shell-local text file (`quick-access.txt`,
//! same style as `gestures.txt`): one pin per line,
//! `builtin:torch` or `app:<profile>:<package>/<class>`. Decoding
//! is lenient — unknown/invalid lines are skipped, duplicates
//! dropped, the cap enforced — so a file written by a newer build
//! (new built-in) degrades to the pins this build understands
//! instead of breaking. An absent file means "use
//! [`QuickAccessConfig::default`]" (calculator/torch/camera/
//! settings); an empty file means the user removed every pin.
//! [`QuickAccessConfig::decode_text_or_default`] encodes exactly
//! that distinction for the shell.

use crate::gestures::GestureAction;
use crate::model::{AppId, ProfileId};

/// Most pins the quick-access panel holds.
pub const MAX_QUICK_ACCESS_PINS: usize = 12;

/// A built-in quick-access action. Closed enum: a config file can
/// only pick from this list, never invent an intent. The shell
/// maps each variant to its platform effect (torch toggle, camera
/// intent, calculator app/intent, rustyhome Settings, Apps search
/// surface).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BuiltinAction {
    Torch,
    Camera,
    Calculator,
    Settings,
    Search,
}

impl BuiltinAction {
    pub const ALL: [BuiltinAction; 5] = [
        BuiltinAction::Torch,
        BuiltinAction::Camera,
        BuiltinAction::Calculator,
        BuiltinAction::Settings,
        BuiltinAction::Search,
    ];

    pub fn label(self) -> &'static str {
        match self {
            BuiltinAction::Torch => "Torch",
            BuiltinAction::Camera => "Camera",
            BuiltinAction::Calculator => "Calculator",
            BuiltinAction::Settings => "rustyhome Settings",
            BuiltinAction::Search => "Search",
        }
    }

    /// Canonical wire string in `quick-access.txt`.
    pub fn as_str(self) -> &'static str {
        match self {
            BuiltinAction::Torch => "torch",
            BuiltinAction::Camera => "camera",
            BuiltinAction::Calculator => "calculator",
            BuiltinAction::Settings => "settings",
            BuiltinAction::Search => "search",
        }
    }

    pub fn parse(text: &str) -> Option<BuiltinAction> {
        BuiltinAction::ALL
            .into_iter()
            .find(|action| action.as_str() == text.trim())
    }

    /// The gesture action that performs the same thing, for shells
    /// that route pin taps through their gesture-action executor.
    pub fn to_gesture_action(self) -> GestureAction {
        match self {
            BuiltinAction::Torch => GestureAction::Torch,
            BuiltinAction::Camera => GestureAction::Camera,
            BuiltinAction::Calculator => GestureAction::Calculator,
            BuiltinAction::Settings => GestureAction::OpenSettings,
            BuiltinAction::Search => GestureAction::Search,
        }
    }
}

/// One quick-access pin.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum QuickAccessPin {
    App(AppId),
    Builtin(BuiltinAction),
}

impl QuickAccessPin {
    /// Display label for built-ins; `None` for apps (the shell
    /// resolves the app label from its inventory, falling back to
    /// the package name if the app is gone).
    pub fn builtin_label(&self) -> Option<&'static str> {
        match self {
            QuickAccessPin::Builtin(action) => Some(action.label()),
            QuickAccessPin::App(_) => None,
        }
    }

    fn encode_line(&self) -> String {
        match self {
            QuickAccessPin::Builtin(action) => format!("builtin:{}", action.as_str()),
            QuickAccessPin::App(app) => {
                format!("app:{}:{}", app.profile.0, app.component())
            }
        }
    }

    fn decode_line(line: &str) -> Option<QuickAccessPin> {
        let line = line.trim();
        if let Some(name) = line.strip_prefix("builtin:") {
            return BuiltinAction::parse(name).map(QuickAccessPin::Builtin);
        }
        if let Some(rest) = line.strip_prefix("app:") {
            let (profile, component) = rest.split_once(':')?;
            let profile: i32 = profile.parse().ok()?;
            let app = AppId::parse_component(component, ProfileId(profile)).ok()?;
            return Some(QuickAccessPin::App(app));
        }
        None
    }
}

/// Why a pin could not be added.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuickAccessError {
    /// Already at [`MAX_QUICK_ACCESS_PINS`].
    Full,
    /// The same pin is already present.
    Duplicate,
    /// The app id failed validation (hostile/garbled input).
    InvalidApp,
}

/// The ordered pin list. Order is display order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuickAccessConfig {
    pins: Vec<QuickAccessPin>,
}

impl Default for QuickAccessConfig {
    /// Calculator, torch, camera, settings — the four things a
    /// quick-access panel is usually opened for, all usable
    /// without the user configuring anything.
    fn default() -> Self {
        QuickAccessConfig {
            pins: vec![
                QuickAccessPin::Builtin(BuiltinAction::Calculator),
                QuickAccessPin::Builtin(BuiltinAction::Torch),
                QuickAccessPin::Builtin(BuiltinAction::Camera),
                QuickAccessPin::Builtin(BuiltinAction::Settings),
            ],
        }
    }
}

impl QuickAccessConfig {
    /// No pins (the user removed them all).
    pub fn empty() -> QuickAccessConfig {
        QuickAccessConfig { pins: Vec::new() }
    }

    /// Build from pins, validating, de-duplicating and capping.
    /// Invalid/duplicate/over-cap pins are dropped, mirroring
    /// [`QuickAccessConfig::decode_text`] leniency.
    pub fn from_pins(pins: impl IntoIterator<Item = QuickAccessPin>) -> QuickAccessConfig {
        let mut config = QuickAccessConfig::empty();
        for pin in pins {
            let _ = config.add(pin);
        }
        config
    }

    pub fn pins(&self) -> &[QuickAccessPin] {
        &self.pins
    }

    pub fn len(&self) -> usize {
        self.pins.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pins.is_empty()
    }

    pub fn contains(&self, pin: &QuickAccessPin) -> bool {
        self.pins.contains(pin)
    }

    /// Append a pin. Errors (and changes nothing) when full, a
    /// duplicate, or the app id is invalid.
    pub fn add(&mut self, pin: QuickAccessPin) -> Result<(), QuickAccessError> {
        if let QuickAccessPin::App(app) = &pin {
            if app.validate().is_err() {
                return Err(QuickAccessError::InvalidApp);
            }
        }
        if self.contains(&pin) {
            return Err(QuickAccessError::Duplicate);
        }
        if self.pins.len() >= MAX_QUICK_ACCESS_PINS {
            return Err(QuickAccessError::Full);
        }
        self.pins.push(pin);
        Ok(())
    }

    /// Remove by index; returns the removed pin.
    pub fn remove(&mut self, index: usize) -> Option<QuickAccessPin> {
        if index < self.pins.len() {
            Some(self.pins.remove(index))
        } else {
            None
        }
    }

    /// Remove a specific pin; true when it was present.
    pub fn remove_pin(&mut self, pin: &QuickAccessPin) -> bool {
        match self.pins.iter().position(|p| p == pin) {
            Some(index) => {
                self.pins.remove(index);
                true
            }
            None => false,
        }
    }

    /// Move the pin at `from` to position `to` (drag reorder).
    /// False (no change) when either index is out of range.
    pub fn move_pin(&mut self, from: usize, to: usize) -> bool {
        if from >= self.pins.len() || to >= self.pins.len() {
            return false;
        }
        if from != to {
            let pin = self.pins.remove(from);
            self.pins.insert(to, pin);
        }
        true
    }

    /// Move the pin at `index` by `delta` positions (the
    /// drag-alternative / accessibility reorder), clamped to the
    /// list. Returns the new index, or `None` if `index` is out
    /// of range.
    pub fn move_by(&mut self, index: usize, delta: isize) -> Option<usize> {
        if index >= self.pins.len() {
            return None;
        }
        let target = (index as isize + delta).clamp(0, self.pins.len() as isize - 1) as usize;
        self.move_pin(index, target);
        Some(target)
    }

    pub fn clear(&mut self) {
        self.pins.clear();
    }

    /// Back to the factory pins.
    pub fn reset_default(&mut self) {
        *self = QuickAccessConfig::default();
    }

    /// The `quick-access.txt` form: one pin per line, trailing
    /// newline. Empty config encodes as the empty string.
    pub fn encode_text(&self) -> String {
        let mut out = String::new();
        for pin in &self.pins {
            out.push_str(&pin.encode_line());
            out.push('\n');
        }
        out
    }

    /// Decode `quick-access.txt`. Lenient like `gestures.txt`:
    /// unknown built-ins, malformed app lines, duplicates and
    /// over-cap lines are skipped; blank lines and `#` comments
    /// ignored. Empty text decodes to an empty config (the user
    /// removed every pin) — use
    /// [`QuickAccessConfig::decode_text_or_default`] when the
    /// file may simply not exist yet.
    pub fn decode_text(text: &str) -> QuickAccessConfig {
        let mut config = QuickAccessConfig::empty();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(pin) = QuickAccessPin::decode_line(line) {
                let _ = config.add(pin);
            }
        }
        config
    }

    /// `None` (no file yet) → factory defaults; `Some(text)` →
    /// whatever the file says, including "no pins".
    pub fn decode_text_or_default(text: Option<&str>) -> QuickAccessConfig {
        match text {
            None => QuickAccessConfig::default(),
            Some(text) => QuickAccessConfig::decode_text(text),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(pkg: &str) -> QuickAccessPin {
        QuickAccessPin::App(AppId::new(pkg, format!("{pkg}.Main"), ProfileId::PERSONAL).unwrap())
    }

    #[test]
    fn defaults_are_calculator_torch_camera_settings() {
        let config = QuickAccessConfig::default();
        assert_eq!(
            config.pins(),
            &[
                QuickAccessPin::Builtin(BuiltinAction::Calculator),
                QuickAccessPin::Builtin(BuiltinAction::Torch),
                QuickAccessPin::Builtin(BuiltinAction::Camera),
                QuickAccessPin::Builtin(BuiltinAction::Settings),
            ]
        );
        assert_eq!(
            config.encode_text(),
            "builtin:calculator\nbuiltin:torch\nbuiltin:camera\nbuiltin:settings\n"
        );
    }

    #[test]
    fn add_remove_reorder() {
        let mut config = QuickAccessConfig::empty();
        config.add(app("a.a")).unwrap();
        config
            .add(QuickAccessPin::Builtin(BuiltinAction::Torch))
            .unwrap();
        config.add(app("b.b")).unwrap();
        assert_eq!(config.add(app("a.a")), Err(QuickAccessError::Duplicate));
        assert!(config.move_pin(2, 0));
        assert_eq!(config.pins()[0], app("b.b"));
        assert!(!config.move_pin(0, 99));
        assert_eq!(config.move_by(0, 1), Some(1));
        assert_eq!(config.move_by(1, -99), Some(0)); // clamped
        assert_eq!(config.move_by(99, 1), None);
        assert!(config.remove_pin(&app("a.a")));
        assert!(!config.remove_pin(&app("a.a")));
        assert_eq!(config.remove(0), Some(app("b.b")));
        assert_eq!(config.remove(99), None);
        config.clear();
        assert!(config.is_empty());
        config.reset_default();
        assert_eq!(config.len(), 4);
    }

    #[test]
    fn cap_and_invalid_app() {
        let mut config = QuickAccessConfig::empty();
        for i in 0..MAX_QUICK_ACCESS_PINS {
            config.add(app(&format!("p{i}.x"))).unwrap();
        }
        assert_eq!(config.add(app("extra.x")), Err(QuickAccessError::Full));
        let mut config = QuickAccessConfig::empty();
        let invalid = QuickAccessPin::App(AppId {
            package: "bad package".into(),
            class: "bad.Main".into(),
            profile: ProfileId::PERSONAL,
        });
        assert_eq!(config.add(invalid), Err(QuickAccessError::InvalidApp));
    }

    #[test]
    fn text_round_trip_and_lenient_decode() {
        let mut config = QuickAccessConfig::default();
        config.add(app("com.example.mail")).unwrap();
        config
            .add(QuickAccessPin::App(
                AppId::new("com.example.mail", "com.example.mail.Main", ProfileId(10)).unwrap(),
            ))
            .unwrap();
        assert_eq!(
            QuickAccessConfig::decode_text(&config.encode_text()),
            config
        );
        // Short class form in a hand-edited file.
        assert_eq!(
            QuickAccessConfig::decode_text("app:0:com.example.mail/.Main\n").pins(),
            &[app("com.example.mail")]
        );
        // Unknown built-in (newer build), garbage, duplicates,
        // comments: skipped, the rest survives.
        let decoded = QuickAccessConfig::decode_text(
            "# mine\nbuiltin:torch\nbuiltin:laser\nnonsense\nbuiltin:torch\napp:x:y/z\napp:-1:a.a/a.Main\n\nbuiltin:search\n",
        );
        assert_eq!(
            decoded.pins(),
            &[
                QuickAccessPin::Builtin(BuiltinAction::Torch),
                QuickAccessPin::Builtin(BuiltinAction::Search),
            ]
        );
        // Absent file = defaults; empty file = user removed all.
        assert_eq!(
            QuickAccessConfig::decode_text_or_default(None),
            QuickAccessConfig::default()
        );
        assert!(QuickAccessConfig::decode_text_or_default(Some("")).is_empty());
        assert!(QuickAccessConfig::decode_text("").is_empty());
    }

    #[test]
    fn builtin_wire_and_gesture_mapping() {
        for action in BuiltinAction::ALL {
            assert_eq!(BuiltinAction::parse(action.as_str()), Some(action));
        }
        assert_eq!(BuiltinAction::parse("laser"), None);
        assert_eq!(
            BuiltinAction::Torch.to_gesture_action(),
            GestureAction::Torch
        );
        assert_eq!(
            BuiltinAction::Settings.to_gesture_action(),
            GestureAction::OpenSettings
        );
    }
}
