//! Search actions: calculator, unit conversion and explicit-intent
//! descriptors detected from the Apps search query.
//!
//! Everything here is pure data. Core never executes an action: it
//! returns [`SearchAction`] descriptors and the shell/platform layer
//! decides whether and how to run them (open the dialer, set a
//! timer, show a web search, …). That split is what keeps the
//! privacy posture intact:
//!
//! - The calculator is a hand-rolled recursive-descent parser over
//!   a bounded input — no `eval`, no scripting, no allocation-heavy
//!   token stream. Hostile input (deep nesting, huge exponents,
//!   division by zero, non-finite results) is rejected, never
//!   panics and never loops.
//! - Unit conversion is a static local table. No network, no
//!   currency rates (those would need a data source).
//! - Call/message descriptors are produced **only** for an explicit
//!   verb (`call …`, `text …`, `zadzwoń …`) followed by a plausible
//!   number or a short name pattern. Core has no contacts access
//!   and never guesses a recipient from a bare query; resolving a
//!   name (if the shell offers it at all) is the platform layer's
//!   job, behind its own permission.
//! - A web-search descriptor is produced only for an explicit
//!   prefix (`web …`, `search web …`). Core does not pick a search
//!   engine and a plain app query never becomes a web query.
//!
//! Performance: [`detect_search_actions`] early-rejects overlong
//! queries, dispatches on the first word, and only runs the
//! calculator/unit parsers when the query shape can match. It is
//! meant to run per keystroke on old devices.

use crate::search::normalize;

/// Longest query considered at all. Anything longer is an app
/// search (or hostility), not an action.
pub const MAX_QUERY_LEN: usize = 256;
/// Longest calculator expression. Bounds parser work per keystroke.
pub const MAX_EXPRESSION_LEN: usize = 128;
/// Deepest parenthesis/unary nesting the calculator accepts.
pub const MAX_EXPRESSION_DEPTH: usize = 16;
/// Most actions returned for one query (the shell shows a short
/// list above app results; more would push apps off screen).
pub const MAX_SEARCH_ACTIONS: usize = 4;
/// Longest timer the descriptor will carry (7 days). The platform
/// timer may impose a smaller cap; core only rejects absurdity.
pub const MAX_TIMER_SECS: u64 = 7 * 24 * 60 * 60;

// ---------- descriptors ----------

/// A settings page the shell can open. Core names the page; the
/// shell maps it to the platform settings intent. The wire strings
/// are stable (they may travel in agent/backup payloads later).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SettingsPage {
    Wifi,
    Bluetooth,
    MobileNetwork,
    Display,
    Sound,
    Battery,
    Storage,
    Apps,
    Notifications,
    Wallpaper,
    Accessibility,
    Location,
    Privacy,
    Security,
    DateTime,
    Language,
    About,
    /// rustyhome's own settings (not the system Settings app).
    Launcher,
}

impl SettingsPage {
    pub const ALL: [SettingsPage; 18] = [
        SettingsPage::Wifi,
        SettingsPage::Bluetooth,
        SettingsPage::MobileNetwork,
        SettingsPage::Display,
        SettingsPage::Sound,
        SettingsPage::Battery,
        SettingsPage::Storage,
        SettingsPage::Apps,
        SettingsPage::Notifications,
        SettingsPage::Wallpaper,
        SettingsPage::Accessibility,
        SettingsPage::Location,
        SettingsPage::Privacy,
        SettingsPage::Security,
        SettingsPage::DateTime,
        SettingsPage::Language,
        SettingsPage::About,
        SettingsPage::Launcher,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            SettingsPage::Wifi => "wifi",
            SettingsPage::Bluetooth => "bluetooth",
            SettingsPage::MobileNetwork => "mobile-network",
            SettingsPage::Display => "display",
            SettingsPage::Sound => "sound",
            SettingsPage::Battery => "battery",
            SettingsPage::Storage => "storage",
            SettingsPage::Apps => "apps",
            SettingsPage::Notifications => "notifications",
            SettingsPage::Wallpaper => "wallpaper",
            SettingsPage::Accessibility => "accessibility",
            SettingsPage::Location => "location",
            SettingsPage::Privacy => "privacy",
            SettingsPage::Security => "security",
            SettingsPage::DateTime => "date-time",
            SettingsPage::Language => "language",
            SettingsPage::About => "about",
            SettingsPage::Launcher => "launcher",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            SettingsPage::Wifi => "Wi-Fi settings",
            SettingsPage::Bluetooth => "Bluetooth settings",
            SettingsPage::MobileNetwork => "Mobile network settings",
            SettingsPage::Display => "Display settings",
            SettingsPage::Sound => "Sound settings",
            SettingsPage::Battery => "Battery settings",
            SettingsPage::Storage => "Storage settings",
            SettingsPage::Apps => "App settings",
            SettingsPage::Notifications => "Notification settings",
            SettingsPage::Wallpaper => "Wallpaper",
            SettingsPage::Accessibility => "Accessibility settings",
            SettingsPage::Location => "Location settings",
            SettingsPage::Privacy => "Privacy settings",
            SettingsPage::Security => "Security settings",
            SettingsPage::DateTime => "Date & time settings",
            SettingsPage::Language => "Language settings",
            SettingsPage::About => "About phone",
            SettingsPage::Launcher => "rustyhome Settings",
        }
    }
}

/// Who a call/message descriptor points at. A name is *not*
/// resolved here — core has no contacts access. The shell may hand
/// the name to the dialer/messaging app's own search, or ignore
/// name targets entirely; a number can go straight to a `tel:` /
/// `sms:` intent (dialer pre-filled, never auto-dialled by core's
/// say-so — that choice is the shell's).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContactTarget {
    /// Digits as typed, normalised to an optional leading `+`
    /// followed by digits only (separators stripped).
    Number(String),
    /// 1–3 words as typed after the explicit verb.
    Name(String),
}

/// Unit families core can convert locally.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UnitCategory {
    Length,
    Mass,
    Temperature,
    Volume,
    Speed,
    Data,
    Time,
}

/// One unit conversion, ready to display.
#[derive(Clone, Debug, PartialEq)]
pub struct UnitConversion {
    pub category: UnitCategory,
    pub value: f64,
    /// Canonical symbol of the source unit (e.g. `"km"`).
    pub from: &'static str,
    /// Canonical symbol of the target unit (e.g. `"mi"`).
    pub to: &'static str,
    pub result: f64,
    /// `result` formatted for display (see [`format_number`]).
    pub formatted: String,
}

/// An action detected from a search query. Pure descriptor: the
/// shell/platform layer executes it (or not). Nothing here has
/// touched the network, contacts, or any permission.
#[derive(Clone, Debug, PartialEq)]
pub enum SearchAction {
    /// `expression = formatted`. Tapping typically copies the
    /// result or opens the calculator app (shell's choice).
    Calculator {
        expression: String,
        result: f64,
        formatted: String,
    },
    UnitConversion(UnitConversion),
    /// Set a countdown timer of `duration_secs`.
    Timer {
        duration_secs: u64,
    },
    /// Set an alarm for `hour:minute` (24-hour).
    Alarm {
        hour: u8,
        minute: u8,
    },
    /// Open a settings page.
    SettingsPage(SettingsPage),
    /// Explicitly requested web search. Core picks no engine.
    WebSearch {
        query: String,
    },
    /// Explicit `call …` — open the dialer for this target.
    Call {
        target: ContactTarget,
    },
    /// Explicit `text …`/`message …` — open messaging for target.
    Message {
        target: ContactTarget,
    },
}

impl SearchAction {
    /// Short settings-UI / accessibility label for the action kind.
    pub fn kind_label(&self) -> &'static str {
        match self {
            SearchAction::Calculator { .. } => "Calculator",
            SearchAction::UnitConversion(_) => "Unit conversion",
            SearchAction::Timer { .. } => "Timer",
            SearchAction::Alarm { .. } => "Alarm",
            SearchAction::SettingsPage(_) => "Settings",
            SearchAction::WebSearch { .. } => "Web search",
            SearchAction::Call { .. } => "Call",
            SearchAction::Message { .. } => "Message",
        }
    }
}

// ---------- number formatting ----------

/// Format a finite number for display: no trailing zeros, no
/// scientific notation for everyday magnitudes, at most 10
/// significant decimal places. Non-finite input formats as the
/// empty string (callers reject non-finite results earlier; this
/// is belt-and-braces so a bug shows blank, not `inf`).
pub fn format_number(value: f64) -> String {
    if !value.is_finite() {
        return String::new();
    }
    if value == 0.0 {
        return "0".to_string();
    }
    let abs = value.abs();
    if !(1e-9..1e15).contains(&abs) {
        // Very large/small: scientific with trimmed mantissa.
        let raw = format!("{value:.6e}");
        if let Some((mantissa, exponent)) = raw.split_once('e') {
            return format!("{}e{}", trim_zeros(mantissa), exponent);
        }
        return raw;
    }
    // 10 decimal places, then trim. f64 has ~15 significant
    // digits; 10 places keeps 0.1+0.2 displaying as 0.3.
    trim_zeros(&format!("{value:.10}")).to_string()
}

fn trim_zeros(text: &str) -> &str {
    if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.')
    } else {
        text
    }
}

// ---------- calculator ----------

/// Why an expression was rejected. Detection treats every error
/// the same (no calculator row); the distinction exists for tests
/// and for a future "show the error" UI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CalcError {
    Empty,
    TooLong,
    TooDeep,
    /// Unexpected character or malformed number/operator sequence.
    Syntax,
    DivisionByZero,
    /// Result (or an intermediate) was NaN or infinite, e.g.
    /// `9^9^9` or `(-1)^0.5`.
    NonFinite,
}

/// Evaluate an arithmetic expression: `+ - * / % ^`, parentheses,
/// decimals (`.` or `,` between digits), postfix percent (`50%` =
/// 0.5, so `200+10%` is 200.1 — plain postfix, not the
/// percent-of-base convention), unary `+`/`-`, implicit
/// multiplication (`2(3+4)`, `(1+2)(3+4)`), `x`/`×` as `*`,
/// `÷` as `/`, and the constants `pi` and `e`.
///
/// Bounded: at most [`MAX_EXPRESSION_LEN`] bytes and
/// [`MAX_EXPRESSION_DEPTH`] nesting. No eval, no identifiers
/// beyond `pi`/`e`, no function calls.
pub fn evaluate_expression(expression: &str) -> Result<f64, CalcError> {
    let text = expression.trim();
    if text.is_empty() {
        return Err(CalcError::Empty);
    }
    if text.len() > MAX_EXPRESSION_LEN {
        return Err(CalcError::TooLong);
    }
    let mut parser = Parser {
        bytes: text.as_bytes(),
        pos: 0,
        depth: 0,
    };
    let value = parser.parse_expr()?;
    parser.skip_spaces();
    if parser.pos != parser.bytes.len() {
        return Err(CalcError::Syntax);
    }
    finite(value)
}

fn finite(value: f64) -> Result<f64, CalcError> {
    if value.is_finite() {
        Ok(value)
    } else {
        Err(CalcError::NonFinite)
    }
}

struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
    depth: usize,
}

impl Parser<'_> {
    fn skip_spaces(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos] == b' ' {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_spaces();
        self.bytes.get(self.pos).copied()
    }

    // expr := term (('+'|'-') term)*
    fn parse_expr(&mut self) -> Result<f64, CalcError> {
        let mut value = self.parse_term()?;
        loop {
            match self.peek() {
                Some(b'+') => {
                    self.pos += 1;
                    value = finite(value + self.parse_term()?)?;
                }
                Some(b'-') => {
                    self.pos += 1;
                    value = finite(value - self.parse_term()?)?;
                }
                _ => return Ok(value),
            }
        }
    }

    // term := factor (('*'|'/'|'%'|implicit) factor)*
    // '%' is modulo only when a factor follows it; a trailing '%'
    // is postfix percent, handled in parse_factor. So `10%3` is
    // modulo and `10%` is 0.1; `10%+5` is 5.1 (postfix, because
    // '+' cannot start the modulo operand check below — actually
    // it could as unary, so we look ahead: '%' followed by a
    // digit/'('/'.' is modulo, anything else is postfix).
    fn parse_term(&mut self) -> Result<f64, CalcError> {
        let mut value = self.parse_factor()?;
        loop {
            match self.peek() {
                Some(b'*') => {
                    self.pos += 1;
                    value = finite(value * self.parse_factor()?)?;
                }
                Some(b'/') => {
                    self.pos += 1;
                    let divisor = self.parse_factor()?;
                    if divisor == 0.0 {
                        return Err(CalcError::DivisionByZero);
                    }
                    value = finite(value / divisor)?;
                }
                Some(b'%') if self.percent_is_modulo() => {
                    self.pos += 1;
                    let divisor = self.parse_factor()?;
                    if divisor == 0.0 {
                        return Err(CalcError::DivisionByZero);
                    }
                    value = finite(value % divisor)?;
                }
                // Implicit multiplication: `2(3)`, `(2)(3)`, `2pi`.
                Some(b'(') => {
                    value = finite(value * self.parse_factor()?)?;
                }
                Some(b'p') | Some(b'e') if self.at_constant() => {
                    value = finite(value * self.parse_factor()?)?;
                }
                _ => return Ok(value),
            }
        }
    }

    /// At a `%`: modulo iff the next non-space byte can start a
    /// factor *and* is not a sign (so `10%-3` reads as postfix
    /// percent minus 3, the common calculator reading).
    fn percent_is_modulo(&self) -> bool {
        let mut i = self.pos + 1;
        while i < self.bytes.len() && self.bytes[i] == b' ' {
            i += 1;
        }
        matches!(
            self.bytes.get(i),
            Some(b'0'..=b'9') | Some(b'(') | Some(b'.')
        )
    }

    fn at_constant(&self) -> bool {
        let rest = &self.bytes[self.pos..];
        rest.starts_with(b"pi") || rest.starts_with(b"e")
    }

    // factor := ('+'|'-') factor | power
    fn parse_factor(&mut self) -> Result<f64, CalcError> {
        match self.peek() {
            Some(b'+') => {
                self.pos += 1;
                self.enter()?;
                let value = self.parse_factor();
                self.depth -= 1;
                value
            }
            Some(b'-') => {
                self.pos += 1;
                self.enter()?;
                let value = self.parse_factor().map(|v| -v);
                self.depth -= 1;
                value
            }
            _ => self.parse_power(),
        }
    }

    fn enter(&mut self) -> Result<(), CalcError> {
        self.depth += 1;
        if self.depth > MAX_EXPRESSION_DEPTH {
            return Err(CalcError::TooDeep);
        }
        Ok(())
    }

    // power := postfix ('^' factor)?   (right-associative; the
    // exponent is a factor so `2^-3` works and `-2^2` is -(2^2)
    // because unary minus sits above power in parse_factor)
    fn parse_power(&mut self) -> Result<f64, CalcError> {
        let base = self.parse_postfix()?;
        if self.peek() == Some(b'^') {
            self.pos += 1;
            self.enter()?;
            let exponent = self.parse_factor();
            self.depth -= 1;
            let exponent = exponent?;
            // Reject absurd exponents before powf: the result
            // check would catch infinity anyway, but this keeps
            // `1^999999999` from being a special case and bounds
            // any platform powf cost.
            if exponent.abs() > 1000.0 {
                return Err(CalcError::NonFinite);
            }
            return finite(base.powf(exponent));
        }
        Ok(base)
    }

    // postfix := primary '%'*   (each '%' divides by 100, unless
    // it is the modulo operator — decided by lookahead so
    // parse_term can claim it)
    fn parse_postfix(&mut self) -> Result<f64, CalcError> {
        let mut value = self.parse_primary()?;
        while self.peek() == Some(b'%') && !self.percent_is_modulo() {
            self.pos += 1;
            value /= 100.0;
        }
        Ok(value)
    }

    fn parse_primary(&mut self) -> Result<f64, CalcError> {
        match self.peek() {
            Some(b'(') => {
                self.pos += 1;
                self.enter()?;
                let value = self.parse_expr();
                self.depth -= 1;
                let value = value?;
                if self.peek() != Some(b')') {
                    return Err(CalcError::Syntax);
                }
                self.pos += 1;
                Ok(value)
            }
            Some(b'0'..=b'9') | Some(b'.') => self.parse_number(),
            Some(b'p') if self.bytes[self.pos..].starts_with(b"pi") => {
                self.pos += 2;
                Ok(std::f64::consts::PI)
            }
            Some(b'e') => {
                self.pos += 1;
                Ok(std::f64::consts::E)
            }
            _ => Err(CalcError::Syntax),
        }
    }

    fn parse_number(&mut self) -> Result<f64, CalcError> {
        let start = self.pos;
        let mut seen_digit = false;
        let mut seen_dot = false;
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b'0'..=b'9' => {
                    seen_digit = true;
                    self.pos += 1;
                }
                // Decimal point, or decimal comma between digits
                // (`1,5`). A comma not between digits ends the
                // number and will fail as trailing syntax.
                b'.' if !seen_dot => {
                    seen_dot = true;
                    self.pos += 1;
                }
                b',' if !seen_dot
                    && seen_digit
                    && matches!(self.bytes.get(self.pos + 1), Some(b'0'..=b'9')) =>
                {
                    seen_dot = true;
                    self.pos += 1;
                }
                _ => break,
            }
        }
        if !seen_digit {
            return Err(CalcError::Syntax);
        }
        // Normalise a decimal comma for f64 parsing. The slice is
        // ASCII digits/dot/comma only, so this is a tiny copy.
        let raw =
            std::str::from_utf8(&self.bytes[start..self.pos]).map_err(|_| CalcError::Syntax)?;
        let value: f64 = if raw.contains(',') {
            raw.replace(',', ".")
                .parse()
                .map_err(|_| CalcError::Syntax)?
        } else {
            raw.parse().map_err(|_| CalcError::Syntax)?
        };
        finite(value)
    }
}

/// Cheap shape check before running the parser on a search query:
/// must contain a digit and an operator/parenthesis/percent, and
/// only calculator characters. A bare number (`42`) is an app
/// search, not a calculation. `x` between digits counts as `*`.
fn looks_like_expression(text: &str) -> bool {
    if text.len() > MAX_EXPRESSION_LEN || text.is_empty() {
        return false;
    }
    let mut has_digit = false;
    let mut has_operator = false;
    let bytes = text.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'0'..=b'9' => has_digit = true,
            b'+' | b'*' | b'/' | b'%' | b'^' | b'(' | b')' => has_operator = true,
            // '-' is an operator only when not leading (a leading
            // minus on a bare number is still just a number).
            b'-' if i > 0 => has_operator = true,
            b'-' | b'.' | b',' | b' ' => {}
            b'x' | b'X'
                if i > 0
                    && bytes[i - 1].is_ascii_digit()
                    && matches!(bytes.get(i + 1), Some(d) if d.is_ascii_digit() || *d == b'(') =>
            {
                has_operator = true;
            }
            // Constants only alongside an operator (checked via
            // has_operator); bare `pi`/`e` stay app searches.
            b'p' | b'i' | b'e' => {}
            _ => return false,
        }
    }
    has_digit && has_operator
}

/// Normalise calculator spellings the parser does not accept
/// directly: `×`/`x` multiplication, `÷`, unicode minus. Only
/// called after [`looks_like_expression`] passed (or for the
/// unicode operators, which that check rejects — so detection
/// rewrites those first when present).
fn normalise_expression(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    for (i, ch) in text.char_indices() {
        match ch {
            '×' | '✕' => out.push('*'),
            '÷' => out.push('/'),
            '−' | '–' => out.push('-'),
            'x' | 'X'
                if i > 0
                    && bytes[i - 1].is_ascii_digit()
                    && matches!(bytes.get(i + 1), Some(d) if d.is_ascii_digit() || *d == b'(') =>
            {
                out.push('*');
            }
            _ => out.push(ch),
        }
    }
    out
}

// ---------- unit conversion ----------

struct Unit {
    category: UnitCategory,
    /// Canonical symbol shown to the user.
    symbol: &'static str,
    /// Accepted spellings, lowercase, longest first per unit is
    /// not required: lookup is exact-match over the whole token.
    aliases: &'static [&'static str],
    /// Multiplier to the category base unit. Temperature is
    /// affine and handled separately (factor unused there).
    to_base: f64,
}

const UNITS: &[Unit] = &[
    // Length, base metre.
    Unit {
        category: UnitCategory::Length,
        symbol: "mm",
        aliases: &[
            "mm",
            "millimeter",
            "millimeters",
            "millimetre",
            "millimetres",
        ],
        to_base: 0.001,
    },
    Unit {
        category: UnitCategory::Length,
        symbol: "cm",
        aliases: &[
            "cm",
            "centimeter",
            "centimeters",
            "centimetre",
            "centimetres",
        ],
        to_base: 0.01,
    },
    Unit {
        category: UnitCategory::Length,
        symbol: "m",
        aliases: &["m", "meter", "meters", "metre", "metres"],
        to_base: 1.0,
    },
    Unit {
        category: UnitCategory::Length,
        symbol: "km",
        aliases: &["km", "kilometer", "kilometers", "kilometre", "kilometres"],
        to_base: 1000.0,
    },
    Unit {
        category: UnitCategory::Length,
        symbol: "in",
        aliases: &["in", "inch", "inches", "\""],
        to_base: 0.0254,
    },
    Unit {
        category: UnitCategory::Length,
        symbol: "ft",
        aliases: &["ft", "foot", "feet", "'"],
        to_base: 0.3048,
    },
    Unit {
        category: UnitCategory::Length,
        symbol: "yd",
        aliases: &["yd", "yard", "yards"],
        to_base: 0.9144,
    },
    Unit {
        category: UnitCategory::Length,
        symbol: "mi",
        aliases: &["mi", "mile", "miles"],
        to_base: 1609.344,
    },
    Unit {
        category: UnitCategory::Length,
        symbol: "nmi",
        aliases: &["nmi", "nautical mile", "nautical miles"],
        to_base: 1852.0,
    },
    // Mass, base kilogram.
    Unit {
        category: UnitCategory::Mass,
        symbol: "mg",
        aliases: &["mg", "milligram", "milligrams"],
        to_base: 0.000001,
    },
    Unit {
        category: UnitCategory::Mass,
        symbol: "g",
        aliases: &["g", "gram", "grams", "gramme", "grammes"],
        to_base: 0.001,
    },
    Unit {
        category: UnitCategory::Mass,
        symbol: "kg",
        aliases: &["kg", "kilogram", "kilograms"],
        to_base: 1.0,
    },
    Unit {
        category: UnitCategory::Mass,
        symbol: "t",
        aliases: &["t", "tonne", "tonnes", "metric ton", "metric tons"],
        to_base: 1000.0,
    },
    Unit {
        category: UnitCategory::Mass,
        symbol: "oz",
        aliases: &["oz", "ounce", "ounces"],
        to_base: 0.028349523125,
    },
    Unit {
        category: UnitCategory::Mass,
        symbol: "lb",
        aliases: &["lb", "lbs", "pound", "pounds"],
        to_base: 0.45359237,
    },
    // Temperature, affine via Celsius.
    Unit {
        category: UnitCategory::Temperature,
        symbol: "°C",
        aliases: &["c", "°c", "celsius", "centigrade"],
        to_base: 1.0,
    },
    Unit {
        category: UnitCategory::Temperature,
        symbol: "°F",
        aliases: &["f", "°f", "fahrenheit"],
        to_base: 1.0,
    },
    Unit {
        category: UnitCategory::Temperature,
        symbol: "K",
        aliases: &["k", "kelvin", "kelvins"],
        to_base: 1.0,
    },
    // Volume, base litre. US customary units.
    Unit {
        category: UnitCategory::Volume,
        symbol: "ml",
        aliases: &[
            "ml",
            "milliliter",
            "milliliters",
            "millilitre",
            "millilitres",
        ],
        to_base: 0.001,
    },
    Unit {
        category: UnitCategory::Volume,
        symbol: "l",
        aliases: &["l", "liter", "liters", "litre", "litres"],
        to_base: 1.0,
    },
    Unit {
        category: UnitCategory::Volume,
        symbol: "gal",
        aliases: &["gal", "gallon", "gallons"],
        to_base: 3.785411784,
    },
    Unit {
        category: UnitCategory::Volume,
        symbol: "cup",
        aliases: &["cup", "cups"],
        to_base: 0.2365882365,
    },
    Unit {
        category: UnitCategory::Volume,
        symbol: "tbsp",
        aliases: &["tbsp", "tablespoon", "tablespoons"],
        to_base: 0.01478676478125,
    },
    Unit {
        category: UnitCategory::Volume,
        symbol: "tsp",
        aliases: &["tsp", "teaspoon", "teaspoons"],
        to_base: 0.00492892159375,
    },
    Unit {
        category: UnitCategory::Volume,
        symbol: "fl oz",
        aliases: &["floz", "fl oz", "fluid ounce", "fluid ounces"],
        to_base: 0.0295735295625,
    },
    // Speed, base m/s.
    Unit {
        category: UnitCategory::Speed,
        symbol: "m/s",
        aliases: &["m/s", "mps"],
        to_base: 1.0,
    },
    Unit {
        category: UnitCategory::Speed,
        symbol: "km/h",
        aliases: &["km/h", "kmh", "kph"],
        to_base: 1000.0 / 3600.0,
    },
    Unit {
        category: UnitCategory::Speed,
        symbol: "mph",
        aliases: &["mph"],
        to_base: 1609.344 / 3600.0,
    },
    Unit {
        category: UnitCategory::Speed,
        symbol: "kn",
        aliases: &["kn", "knot", "knots"],
        to_base: 1852.0 / 3600.0,
    },
    // Data, base byte. Decimal (KB=1000) and binary (KiB=1024)
    // are distinct units; the symbol says which.
    Unit {
        category: UnitCategory::Data,
        symbol: "B",
        aliases: &["b", "byte", "bytes"],
        to_base: 1.0,
    },
    Unit {
        category: UnitCategory::Data,
        symbol: "KB",
        aliases: &["kb", "kilobyte", "kilobytes"],
        to_base: 1e3,
    },
    Unit {
        category: UnitCategory::Data,
        symbol: "MB",
        aliases: &["mb", "megabyte", "megabytes"],
        to_base: 1e6,
    },
    Unit {
        category: UnitCategory::Data,
        symbol: "GB",
        aliases: &["gb", "gigabyte", "gigabytes"],
        to_base: 1e9,
    },
    Unit {
        category: UnitCategory::Data,
        symbol: "TB",
        aliases: &["tb", "terabyte", "terabytes"],
        to_base: 1e12,
    },
    Unit {
        category: UnitCategory::Data,
        symbol: "KiB",
        aliases: &["kib"],
        to_base: 1024.0,
    },
    Unit {
        category: UnitCategory::Data,
        symbol: "MiB",
        aliases: &["mib"],
        to_base: 1048576.0,
    },
    Unit {
        category: UnitCategory::Data,
        symbol: "GiB",
        aliases: &["gib"],
        to_base: 1073741824.0,
    },
    Unit {
        category: UnitCategory::Data,
        symbol: "TiB",
        aliases: &["tib"],
        to_base: 1099511627776.0,
    },
    Unit {
        category: UnitCategory::Data,
        symbol: "bit",
        aliases: &["bit", "bits"],
        to_base: 0.125,
    },
    // Time, base second.
    Unit {
        category: UnitCategory::Time,
        symbol: "ms",
        aliases: &["ms", "millisecond", "milliseconds"],
        to_base: 0.001,
    },
    Unit {
        category: UnitCategory::Time,
        symbol: "s",
        aliases: &["s", "sec", "secs", "second", "seconds"],
        to_base: 1.0,
    },
    Unit {
        category: UnitCategory::Time,
        symbol: "min",
        aliases: &["min", "mins", "minute", "minutes"],
        to_base: 60.0,
    },
    Unit {
        category: UnitCategory::Time,
        symbol: "h",
        aliases: &["h", "hr", "hrs", "hour", "hours"],
        to_base: 3600.0,
    },
    Unit {
        category: UnitCategory::Time,
        symbol: "day",
        aliases: &["day", "days", "d"],
        to_base: 86400.0,
    },
    Unit {
        category: UnitCategory::Time,
        symbol: "week",
        aliases: &["week", "weeks", "wk"],
        to_base: 604800.0,
    },
];

fn find_unit(spelling: &str) -> Option<&'static Unit> {
    let key = spelling.trim().to_ascii_lowercase();
    UNITS
        .iter()
        .find(|unit| unit.aliases.iter().any(|alias| *alias == key))
}

fn to_celsius(value: f64, symbol: &str) -> f64 {
    match symbol {
        "°F" => (value - 32.0) * 5.0 / 9.0,
        "K" => value - 273.15,
        _ => value,
    }
}

fn from_celsius(value: f64, symbol: &str) -> f64 {
    match symbol {
        "°F" => value * 9.0 / 5.0 + 32.0,
        "K" => value + 273.15,
        _ => value,
    }
}

/// Convert `value` between two units named by symbol or alias
/// (`"km"`, `"miles"`, `"°F"`, …). `None` when either unit is
/// unknown, the categories differ, or the result is non-finite.
pub fn convert_unit(value: f64, from: &str, to: &str) -> Option<UnitConversion> {
    if !value.is_finite() {
        return None;
    }
    let from_unit = find_unit(from)?;
    let to_unit = find_unit(to)?;
    if from_unit.category != to_unit.category {
        return None;
    }
    let result = if from_unit.category == UnitCategory::Temperature {
        from_celsius(to_celsius(value, from_unit.symbol), to_unit.symbol)
    } else {
        value * from_unit.to_base / to_unit.to_base
    };
    if !result.is_finite() {
        return None;
    }
    Some(UnitConversion {
        category: from_unit.category,
        value,
        from: from_unit.symbol,
        to: to_unit.symbol,
        result,
        formatted: format_number(result),
    })
}

/// Parse `10 km to mi`, `100f in c`, `5kg = lb`, `convert 2 h to
/// min`. The connector (`to`/`in`/`->`/`=`) is required so a bare
/// `10 km` stays an app search. Number may be signed/decimal
/// (`.` or `,`).
fn detect_unit_conversion(query: &str) -> Option<UnitConversion> {
    let text = query.trim();
    let text = strip_prefix_word(text, "convert").unwrap_or(text);
    if text.len() > 64 {
        return None;
    }
    // Split on the connector. Word connectors need spaces around
    // them so `10kmto mi` does not split wrongly; symbol
    // connectors may be tight. Every candidate split is tried
    // (first success wins) because a unit can itself be spelled
    // like a connector: `10 in in cm` is inches→centimetres.
    for (left, right) in connector_splits(text) {
        let Some((value, from)) = parse_value_unit(left.trim()) else {
            continue;
        };
        let to = right.trim();
        if to.is_empty() || to.len() > 24 {
            continue;
        }
        if let Some(conversion) = convert_unit(value, from, to) {
            return Some(conversion);
        }
    }
    None
}

fn connector_splits(text: &str) -> Vec<(&str, &str)> {
    let mut splits = Vec::new();
    for connector in [" -> ", " => ", " = ", "=", " to ", " in "] {
        let mut from = 0;
        while let Some(offset) = text[from..].find(connector) {
            let index = from + offset;
            splits.push((&text[..index], &text[index + connector.len()..]));
            // Advance by one, not the connector length, so
            // overlapping occurrences (`10 in in cm`) are found.
            from = index + 1;
            if splits.len() >= 8 {
                return splits;
            }
        }
    }
    splits
}

/// `10 km`, `10km`, `-2.5 °F`, `100f` → (value, unit spelling).
fn parse_value_unit(text: &str) -> Option<(f64, &str)> {
    let bytes = text.as_bytes();
    let mut i = 0;
    if matches!(bytes.first(), Some(b'-') | Some(b'+')) {
        i = 1;
    }
    let mut seen_digit = false;
    let mut seen_dot = false;
    while i < bytes.len() {
        match bytes[i] {
            b'0'..=b'9' => {
                seen_digit = true;
                i += 1;
            }
            b'.' | b',' if !seen_dot && seen_digit => {
                seen_dot = true;
                i += 1;
            }
            _ => break,
        }
    }
    if !seen_digit {
        return None;
    }
    let unit = text[i..].trim();
    if unit.is_empty() {
        return None;
    }
    let raw = &text[..i];
    let value: f64 = if raw.contains(',') {
        raw.replace(',', ".").parse().ok()?
    } else {
        raw.parse().ok()?
    };
    if !value.is_finite() {
        return None;
    }
    Some((value, unit))
}

// ---------- timer / alarm ----------

/// `timer 5m`, `timer 1h30m`, `set timer 90s`, `timer 5 min`,
/// `minutnik 5m`. Compound durations sum; a bare number is
/// minutes (`timer 5`). Total must be 1s..=[`MAX_TIMER_SECS`].
fn detect_timer(rest: &str) -> Option<u64> {
    let text = rest.trim().to_ascii_lowercase();
    if text.is_empty() || text.len() > 32 {
        return None;
    }
    // `timer 5:00` (m:ss) and `timer 1:30:00` (h:mm:ss).
    if text.contains(':') {
        return parse_clock_duration(&text);
    }
    let mut total: u64 = 0;
    let mut rest = text.as_str();
    let mut parts = 0;
    while !rest.is_empty() {
        rest = rest.trim_start();
        if rest.is_empty() {
            break;
        }
        let digits: usize = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits == 0 || digits > 6 {
            return None;
        }
        let amount: u64 = rest[..digits].parse().ok()?;
        rest = rest[digits..].trim_start();
        // Unit word, longest match first so `min` beats `m`.
        let (multiplier, consumed) = [
            ("seconds", 1u64),
            ("second", 1),
            ("secs", 1),
            ("sec", 1),
            ("minutes", 60),
            ("minute", 60),
            ("mins", 60),
            ("min", 60),
            ("hours", 3600),
            ("hour", 3600),
            ("hrs", 3600),
            ("hr", 3600),
            ("days", 86400),
            ("day", 86400),
            ("s", 1),
            ("m", 60),
            ("h", 3600),
            ("d", 86400),
        ]
        .iter()
        .find(|(word, _)| {
            rest.starts_with(word)
                && rest[word.len()..]
                    .chars()
                    .next()
                    .map(|c| !c.is_ascii_alphabetic())
                    .unwrap_or(true)
        })
        .map(|(word, mult)| (*mult, word.len()))
        .unwrap_or((60, 0)); // bare number = minutes
        if consumed == 0 && parts > 0 {
            return None; // `1h30` is ambiguous; require the unit
        }
        total = total.checked_add(amount.checked_mul(multiplier)?)?;
        if total > MAX_TIMER_SECS {
            return None;
        }
        rest = &rest[consumed..];
        parts += 1;
        if parts > 4 {
            return None;
        }
    }
    if total == 0 {
        None
    } else {
        Some(total)
    }
}

fn parse_clock_duration(text: &str) -> Option<u64> {
    let parts: Vec<&str> = text.split(':').collect();
    if parts.len() > 3 {
        return None;
    }
    let mut total: u64 = 0;
    for (index, part) in parts.iter().enumerate() {
        if part.is_empty() || part.len() > 3 || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let amount: u64 = part.parse().ok()?;
        // All but the first field are sexagesimal.
        if index > 0 && amount >= 60 {
            return None;
        }
        total = total.checked_mul(60)?.checked_add(amount)?;
    }
    if total == 0 || total > MAX_TIMER_SECS {
        None
    } else {
        Some(total)
    }
}

/// `alarm 7:30`, `alarm 7`, `set alarm 7:30 pm`, `budzik 7:30`.
/// Returns 24-hour (hour, minute).
fn detect_alarm(rest: &str) -> Option<(u8, u8)> {
    let mut text = rest.trim().to_ascii_lowercase();
    let mut pm: Option<bool> = None;
    for (suffix, is_pm) in [(" pm", true), (" am", false), ("pm", true), ("am", false)] {
        if let Some(stripped) = text.strip_suffix(suffix) {
            // Only strip a tight `7:30pm`, not a word ending in am.
            if suffix.starts_with(' ') || stripped.ends_with(|c: char| c.is_ascii_digit()) {
                pm = Some(is_pm);
                text = stripped.trim().to_string();
                break;
            }
        }
    }
    let (hour_text, minute_text) = match text.split_once(':') {
        Some((h, m)) => (h, m),
        None => (text.as_str(), "0"),
    };
    if hour_text.is_empty()
        || hour_text.len() > 2
        || minute_text.is_empty()
        || minute_text.len() > 2
        || !hour_text.bytes().all(|b| b.is_ascii_digit())
        || !minute_text.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let mut hour: u32 = hour_text.parse().ok()?;
    let minute: u32 = minute_text.parse().ok()?;
    if minute > 59 {
        return None;
    }
    match pm {
        Some(true) => {
            if hour == 0 || hour > 12 {
                return None;
            }
            if hour != 12 {
                hour += 12;
            }
        }
        Some(false) => {
            if hour == 0 || hour > 12 {
                return None;
            }
            if hour == 12 {
                hour = 0;
            }
        }
        None => {
            if hour > 23 {
                return None;
            }
        }
    }
    Some((hour as u8, minute as u8))
}

// ---------- settings keywords ----------

/// Keyword → page, matched against the normalised query (case and
/// diacritics folded, so Polish spellings work with or without
/// diacritics). Exact match, or the keyword with a `settings` /
/// `ustawienia` word attached — a query merely *containing*
/// `battery` (`battery widget`) stays an app search.
const SETTINGS_KEYWORDS: &[(&str, SettingsPage)] = &[
    ("wifi", SettingsPage::Wifi),
    ("wi fi", SettingsPage::Wifi),
    ("bluetooth", SettingsPage::Bluetooth),
    ("mobile data", SettingsPage::MobileNetwork),
    ("mobile network", SettingsPage::MobileNetwork),
    ("network", SettingsPage::MobileNetwork),
    ("dane komorkowe", SettingsPage::MobileNetwork),
    ("siec komorkowa", SettingsPage::MobileNetwork),
    ("display", SettingsPage::Display),
    ("brightness", SettingsPage::Display),
    ("ekran", SettingsPage::Display),
    ("wyswietlacz", SettingsPage::Display),
    ("jasnosc", SettingsPage::Display),
    ("sound", SettingsPage::Sound),
    ("volume", SettingsPage::Sound),
    ("dzwiek", SettingsPage::Sound),
    ("glosnosc", SettingsPage::Sound),
    ("battery", SettingsPage::Battery),
    ("bateria", SettingsPage::Battery),
    ("storage", SettingsPage::Storage),
    ("pamiec", SettingsPage::Storage),
    ("apps", SettingsPage::Apps),
    ("applications", SettingsPage::Apps),
    ("aplikacje", SettingsPage::Apps),
    ("notifications", SettingsPage::Notifications),
    ("powiadomienia", SettingsPage::Notifications),
    ("wallpaper", SettingsPage::Wallpaper),
    ("tapeta", SettingsPage::Wallpaper),
    ("accessibility", SettingsPage::Accessibility),
    ("dostepnosc", SettingsPage::Accessibility),
    ("location", SettingsPage::Location),
    ("lokalizacja", SettingsPage::Location),
    ("gps", SettingsPage::Location),
    ("privacy", SettingsPage::Privacy),
    ("prywatnosc", SettingsPage::Privacy),
    ("security", SettingsPage::Security),
    ("bezpieczenstwo", SettingsPage::Security),
    ("date and time", SettingsPage::DateTime),
    ("date time", SettingsPage::DateTime),
    ("data i godzina", SettingsPage::DateTime),
    ("language", SettingsPage::Language),
    ("jezyk", SettingsPage::Language),
    ("about phone", SettingsPage::About),
    ("o telefonie", SettingsPage::About),
    ("baterii", SettingsPage::Battery),
    ("ekranu", SettingsPage::Display),
    ("dzwieku", SettingsPage::Sound),
    ("glosnosci", SettingsPage::Sound),
    ("pamieci", SettingsPage::Storage),
    ("aplikacji", SettingsPage::Apps),
    ("powiadomien", SettingsPage::Notifications),
    ("tapety", SettingsPage::Wallpaper),
    ("dostepnosci", SettingsPage::Accessibility),
    ("lokalizacji", SettingsPage::Location),
    ("prywatnosci", SettingsPage::Privacy),
    ("bezpieczenstwa", SettingsPage::Security),
    ("jezyka", SettingsPage::Language),
    ("jasnosci", SettingsPage::Display),
    ("rustyhome settings", SettingsPage::Launcher),
    ("ustawienia rustyhome", SettingsPage::Launcher),
];

fn detect_settings_page(query: &str) -> Option<SettingsPage> {
    let normalised = normalize(query);
    if normalised.is_empty() || normalised.len() > 40 {
        return None;
    }
    // Strip an attached settings word: `wifi settings`,
    // `settings wifi`, `ustawienia wifi`, `wifi ustawienia`.
    let mut core = normalised.as_str();
    for word in ["settings", "ustawienia"] {
        if let Some(stripped) = core.strip_suffix(word) {
            if let Some(stripped) = stripped.strip_suffix(' ') {
                core = stripped;
            }
        }
        if let Some(stripped) = core.strip_prefix(word) {
            if let Some(stripped) = stripped.strip_prefix(' ') {
                core = stripped;
            }
        }
    }
    if core == "settings" || core == "ustawienia" {
        // Bare `settings`: the launcher's own settings is the
        // least surprising target from the launcher search; the
        // system Settings app is itself searchable as an app.
        return Some(SettingsPage::Launcher);
    }
    SETTINGS_KEYWORDS
        .iter()
        .find(|(keyword, _)| *keyword == core)
        .map(|(_, page)| *page)
}

// ---------- call / message ----------

/// Validate an explicit call/message target. A number is an
/// optional `+` plus 3–15 digits with ` `, `-`, `(`, `)` as
/// separators (E.164 caps at 15 digits; 3 allows emergency/short
/// codes). A name is 1–3 words of letters (plus `-`/`'`), at most
/// 40 chars. Anything else — mixed alphanumerics, control chars,
/// URLs, punctuation soup — is not a target.
fn parse_contact_target(text: &str) -> Option<ContactTarget> {
    let text = text.trim();
    if text.is_empty() || text.len() > 48 || text.chars().any(|c| c.is_control()) {
        return None;
    }
    let digit_count = text.bytes().filter(|b| b.is_ascii_digit()).count();
    let number_shaped = text
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, '+' | ' ' | '-' | '(' | ')'));
    if number_shaped {
        if !(3..=15).contains(&digit_count) {
            return None;
        }
        // `+` only once and only first.
        if text.matches('+').count() > 1 || (text.contains('+') && !text.starts_with('+')) {
            return None;
        }
        let mut normalised = String::with_capacity(digit_count + 1);
        if text.starts_with('+') {
            normalised.push('+');
        }
        normalised.extend(text.chars().filter(|c| c.is_ascii_digit()));
        return Some(ContactTarget::Number(normalised));
    }
    // Name: no digits at all, 1–3 words.
    if digit_count > 0 {
        return None;
    }
    let words: Vec<&str> = text.split_whitespace().collect();
    if words.is_empty() || words.len() > 3 {
        return None;
    }
    let name_ok = words.iter().all(|word| {
        word.chars().count() >= 2
            && word
                .chars()
                .all(|c| c.is_alphabetic() || matches!(c, '-' | '\''))
    });
    if !name_ok {
        return None;
    }
    Some(ContactTarget::Name(words.join(" ")))
}

// ---------- top-level detection ----------

fn strip_prefix_word<'a>(text: &'a str, word: &str) -> Option<&'a str> {
    // `get` (not slicing): a multibyte first character must not
    // panic on a non-char-boundary index.
    let head = text.get(..word.len())?;
    let rest = text.get(word.len()..)?;
    if head.eq_ignore_ascii_case(word) && rest.starts_with(' ') {
        Some(rest.trim_start())
    } else {
        None
    }
}

/// First word of the query, lowercased ASCII (verbs are ASCII or
/// matched after normalisation for the Polish spellings).
fn first_word(query: &str) -> &str {
    query.split_whitespace().next().unwrap_or("")
}

/// Detect actions for a search query, most specific first, at
/// most [`MAX_SEARCH_ACTIONS`]. An empty result means "just app
/// results". Runs per keystroke: overlong/control-char queries
/// are rejected up front and each detector is shape-gated.
pub fn detect_search_actions(query: &str) -> Vec<SearchAction> {
    let query = query.trim();
    if query.is_empty() || query.len() > MAX_QUERY_LEN || query.chars().any(|c| c.is_control()) {
        return Vec::new();
    }
    let mut actions: Vec<SearchAction> = Vec::new();
    let verb = normalize(first_word(query));
    // Everything after the first word, as typed.
    let rest = query[first_word(query).len()..].trim_start();

    // Explicit-verb intents. `set timer …` / `set alarm …` and
    // Polish `minutnik`/`budzik`/`zadzwon`/`napisz` included.
    let (verb, rest) = if verb == "set" {
        (
            normalize(first_word(rest)),
            rest[first_word(rest).len()..].trim_start(),
        )
    } else {
        (verb, rest)
    };
    match verb.as_str() {
        "timer" | "minutnik" => {
            if let Some(duration_secs) = detect_timer(rest) {
                actions.push(SearchAction::Timer { duration_secs });
            }
        }
        "alarm" | "budzik" => {
            if let Some((hour, minute)) = detect_alarm(rest) {
                actions.push(SearchAction::Alarm { hour, minute });
            }
        }
        "call" | "phone" | "dial" | "zadzwon" => {
            // Polish `zadzwoń do mamy`: drop the `do`.
            let target = strip_prefix_word(rest, "do").unwrap_or(rest);
            if let Some(target) = parse_contact_target(target) {
                actions.push(SearchAction::Call { target });
            }
        }
        "text" | "message" | "sms" | "napisz" => {
            let target = strip_prefix_word(rest, "do").unwrap_or(rest);
            if let Some(target) = parse_contact_target(target) {
                actions.push(SearchAction::Message { target });
            }
        }
        "web" => {
            if !rest.is_empty() {
                actions.push(SearchAction::WebSearch {
                    query: rest.to_string(),
                });
            }
        }
        "search" => {
            // `search web …` only; bare `search …` is the app
            // search the user is already in.
            if let Some(web_query) = strip_prefix_word(rest, "web") {
                if !web_query.is_empty() {
                    actions.push(SearchAction::WebSearch {
                        query: web_query.to_string(),
                    });
                }
            }
        }
        _ => {}
    }
    if !actions.is_empty() {
        return actions;
    }

    // Unit conversion before calculator: `10 km to mi` is not an
    // expression, but `5% to …`-shaped overlaps resolve to units.
    if query.bytes().any(|b| b.is_ascii_digit()) {
        if let Some(conversion) = detect_unit_conversion(query) {
            actions.push(SearchAction::UnitConversion(conversion));
            return actions;
        }
    }

    // Calculator. Unicode operators are rewritten first so the
    // shape check sees ASCII.
    let candidate = if query
        .chars()
        .any(|c| matches!(c, '×' | '✕' | '÷' | '−' | '–'))
    {
        normalise_expression(query)
    } else {
        query.to_string()
    };
    if looks_like_expression(&candidate) {
        let expression = normalise_expression(&candidate);
        if let Ok(result) = evaluate_expression(&expression) {
            actions.push(SearchAction::Calculator {
                expression: query.to_string(),
                result,
                formatted: format_number(result),
            });
            return actions;
        }
    }

    if let Some(page) = detect_settings_page(query) {
        actions.push(SearchAction::SettingsPage(page));
    }
    actions.truncate(MAX_SEARCH_ACTIONS);
    actions
}

#[cfg(test)]
mod tests {
    use super::*;

    fn calc(query: &str) -> Option<String> {
        detect_search_actions(query)
            .into_iter()
            .find_map(|a| match a {
                SearchAction::Calculator { formatted, .. } => Some(formatted),
                _ => None,
            })
    }

    #[test]
    fn calculator_arithmetic() {
        assert_eq!(evaluate_expression("2+3*4"), Ok(14.0));
        assert_eq!(evaluate_expression("(2+3)*4"), Ok(20.0));
        assert_eq!(evaluate_expression("2^3^2"), Ok(512.0)); // right-assoc
        assert_eq!(evaluate_expression("-2^2"), Ok(-4.0));
        assert_eq!(evaluate_expression("2^-2"), Ok(0.25));
        assert_eq!(evaluate_expression("10%3"), Ok(1.0)); // modulo
        assert_eq!(evaluate_expression("50%"), Ok(0.5)); // postfix
        assert_eq!(evaluate_expression("200+10%"), Ok(200.1));
        assert_eq!(evaluate_expression("1,5+2,5"), Ok(4.0)); // decimal comma
        assert_eq!(evaluate_expression("2(3+4)"), Ok(14.0));
        assert_eq!(evaluate_expression("(1+2)(3+4)"), Ok(21.0));
        assert_eq!(evaluate_expression(" 12 / 4 "), Ok(3.0));
        assert_eq!(evaluate_expression("--5"), Ok(5.0));
        assert!((evaluate_expression("2pi").unwrap() - std::f64::consts::TAU).abs() < 1e-12);
        assert_eq!(calc("3x4").as_deref(), Some("12"));
        assert_eq!(calc("6×7").as_deref(), Some("42"));
        assert_eq!(calc("0.1+0.2").as_deref(), Some("0.3"));
        assert_eq!(calc("1/3").as_deref(), Some("0.3333333333"));
    }

    #[test]
    fn calculator_rejects_hostile_and_malformed() {
        assert_eq!(evaluate_expression(""), Err(CalcError::Empty));
        assert_eq!(evaluate_expression("1/0"), Err(CalcError::DivisionByZero));
        assert_eq!(evaluate_expression("1%0"), Err(CalcError::DivisionByZero));
        assert_eq!(evaluate_expression("9^9^9"), Err(CalcError::NonFinite));
        assert_eq!(evaluate_expression("(-1)^0.5"), Err(CalcError::NonFinite));
        assert_eq!(evaluate_expression("2^1001"), Err(CalcError::NonFinite));
        assert_eq!(evaluate_expression("((1+2)"), Err(CalcError::Syntax));
        assert_eq!(evaluate_expression("1+"), Err(CalcError::Syntax));
        assert_eq!(evaluate_expression("1;rm -rf"), Err(CalcError::Syntax));
        assert_eq!(
            evaluate_expression("__import__('os')"),
            Err(CalcError::Syntax)
        );
        assert_eq!(evaluate_expression("nan+1"), Err(CalcError::Syntax));
        assert_eq!(evaluate_expression("inf"), Err(CalcError::Syntax));
        // Deep nesting: bounded, no stack overflow.
        let deep = format!("{}1{}", "(".repeat(60), ")".repeat(60));
        assert_eq!(evaluate_expression(&deep), Err(CalcError::TooDeep));
        let unary = format!("{}1", "-".repeat(60));
        assert_eq!(evaluate_expression(&unary), Err(CalcError::TooDeep));
        // Overlong.
        let long = "1+".repeat(100);
        assert_eq!(evaluate_expression(&long), Err(CalcError::TooLong));
        // Overflow to infinity is rejected, not displayed.
        assert_eq!(evaluate_expression("10^308*10"), Err(CalcError::NonFinite));
        assert_eq!(evaluate_expression("0/0"), Err(CalcError::DivisionByZero));
    }

    #[test]
    fn calculator_detection_shape() {
        // Bare numbers and app-like queries are not calculations.
        assert!(detect_search_actions("42").is_empty());
        assert!(detect_search_actions("-42").is_empty());
        assert!(detect_search_actions("pi").is_empty());
        assert!(detect_search_actions("camera").is_empty());
        assert!(detect_search_actions("2 fast 2 furious").is_empty());
        assert_eq!(calc("2+2").as_deref(), Some("4"));
        assert_eq!(calc("(2+2)").as_deref(), Some("4"));
    }

    #[test]
    fn unit_conversions() {
        let c = convert_unit(10.0, "km", "mi").unwrap();
        assert_eq!(c.category, UnitCategory::Length);
        assert!((c.result - 6.21371192).abs() < 1e-6);
        assert_eq!(
            convert_unit(100.0, "f", "c").unwrap().formatted,
            "37.7777777778"
        );
        assert_eq!(convert_unit(0.0, "c", "k").unwrap().result, 273.15);
        assert_eq!(convert_unit(1.0, "kg", "lb").unwrap().from, "kg");
        assert!((convert_unit(60.0, "mph", "km/h").unwrap().result - 96.56064).abs() < 1e-6);
        assert_eq!(convert_unit(1.0, "gib", "mb").unwrap().result, 1073.741824);
        assert_eq!(convert_unit(2.0, "h", "min").unwrap().result, 120.0);
        assert_eq!(convert_unit(1.0, "gal", "l").unwrap().to, "l");
        // Cross-category and unknown units refuse.
        assert!(convert_unit(1.0, "km", "kg").is_none());
        assert!(convert_unit(1.0, "km", "parsec").is_none());
        assert!(convert_unit(f64::NAN, "km", "mi").is_none());
    }

    #[test]
    fn unit_detection() {
        let actions = detect_search_actions("10 km to mi");
        assert!(matches!(actions[0], SearchAction::UnitConversion(_)));
        assert!(matches!(
            detect_search_actions("100f in c")[0],
            SearchAction::UnitConversion(_)
        ));
        assert!(matches!(
            detect_search_actions("convert 5kg = lb")[0],
            SearchAction::UnitConversion(_)
        ));
        assert!(matches!(
            detect_search_actions("1,5 l to ml")[0],
            SearchAction::UnitConversion(_)
        ));
        // Unit spelled like the connector still parses.
        assert!(matches!(
            detect_search_actions("10 in in cm")[0],
            SearchAction::UnitConversion(_)
        ));
        // No connector: not a conversion.
        assert!(detect_search_actions("10 km").is_empty());
        assert!(detect_search_actions("10 parsecs to mi").is_empty());
    }

    #[test]
    fn timer_and_alarm() {
        assert_eq!(
            detect_search_actions("timer 5m"),
            vec![SearchAction::Timer { duration_secs: 300 }]
        );
        assert_eq!(
            detect_search_actions("set timer 1h30m"),
            vec![SearchAction::Timer {
                duration_secs: 5400
            }]
        );
        assert_eq!(
            detect_search_actions("timer 90s"),
            vec![SearchAction::Timer { duration_secs: 90 }]
        );
        assert_eq!(
            detect_search_actions("timer 5"),
            vec![SearchAction::Timer { duration_secs: 300 }]
        );
        assert_eq!(
            detect_search_actions("timer 5:00"),
            vec![SearchAction::Timer { duration_secs: 300 }]
        );
        assert_eq!(
            detect_search_actions("minutnik 10 min"),
            vec![SearchAction::Timer { duration_secs: 600 }]
        );
        assert!(detect_search_actions("timer 0s").is_empty());
        assert!(detect_search_actions("timer 999999d").is_empty());
        assert!(detect_search_actions("timer soon").is_empty());
        assert_eq!(
            detect_search_actions("alarm 7:30"),
            vec![SearchAction::Alarm {
                hour: 7,
                minute: 30
            }]
        );
        assert_eq!(
            detect_search_actions("set alarm 7:30 pm"),
            vec![SearchAction::Alarm {
                hour: 19,
                minute: 30
            }]
        );
        assert_eq!(
            detect_search_actions("alarm 12:00 am"),
            vec![SearchAction::Alarm { hour: 0, minute: 0 }]
        );
        assert_eq!(
            detect_search_actions("budzik 6"),
            vec![SearchAction::Alarm { hour: 6, minute: 0 }]
        );
        assert!(detect_search_actions("alarm 25:00").is_empty());
        assert!(detect_search_actions("alarm 7:99").is_empty());
    }

    #[test]
    fn settings_keywords() {
        assert_eq!(
            detect_search_actions("wifi"),
            vec![SearchAction::SettingsPage(SettingsPage::Wifi)]
        );
        assert_eq!(
            detect_search_actions("Wi-Fi settings"),
            vec![SearchAction::SettingsPage(SettingsPage::Wifi)]
        );
        assert_eq!(
            detect_search_actions("ustawienia baterii"),
            vec![SearchAction::SettingsPage(SettingsPage::Battery)]
        );
        assert_eq!(
            detect_search_actions("bateria"),
            vec![SearchAction::SettingsPage(SettingsPage::Battery)]
        );
        assert_eq!(
            detect_search_actions("settings"),
            vec![SearchAction::SettingsPage(SettingsPage::Launcher)]
        );
        // Merely containing a keyword is an app search.
        assert!(detect_search_actions("battery widget").is_empty());
        assert!(detect_search_actions("wifi analyzer").is_empty());
    }

    #[test]
    fn web_search_is_explicit_only() {
        assert_eq!(
            detect_search_actions("web rustyhome"),
            vec![SearchAction::WebSearch {
                query: "rustyhome".into()
            }]
        );
        assert_eq!(
            detect_search_actions("search web rustyhome"),
            vec![SearchAction::WebSearch {
                query: "rustyhome".into()
            }]
        );
        assert!(detect_search_actions("rustyhome").is_empty());
        assert!(detect_search_actions("web").is_empty());
    }

    #[test]
    fn call_and_message_need_explicit_verb_and_target() {
        assert_eq!(
            detect_search_actions("call +48 600 100 200"),
            vec![SearchAction::Call {
                target: ContactTarget::Number("+48600100200".into())
            }]
        );
        assert_eq!(
            detect_search_actions("call 112"),
            vec![SearchAction::Call {
                target: ContactTarget::Number("112".into())
            }]
        );
        assert_eq!(
            detect_search_actions("call mom"),
            vec![SearchAction::Call {
                target: ContactTarget::Name("mom".into())
            }]
        );
        assert_eq!(
            detect_search_actions("zadzwoń do mamy"),
            vec![SearchAction::Call {
                target: ContactTarget::Name("mamy".into())
            }]
        );
        assert_eq!(
            detect_search_actions("text Anna Kowalska"),
            vec![SearchAction::Message {
                target: ContactTarget::Name("Anna Kowalska".into())
            }]
        );
        // No verb: never a call/message, even for a number.
        assert!(detect_search_actions("+48 600 100 200").is_empty());
        assert!(detect_search_actions("mom").is_empty());
        // Hostile / implausible targets refuse.
        assert!(detect_search_actions("call").is_empty());
        assert!(detect_search_actions("call 12").is_empty());
        assert!(detect_search_actions("call +48+600100200").is_empty());
        assert!(detect_search_actions("call mom123").is_empty());
        assert!(detect_search_actions("call http://example.com").is_empty());
        assert!(detect_search_actions("call a b c d").is_empty());
        assert!(detect_search_actions("call 1234567890123456").is_empty());
    }

    #[test]
    fn hostile_queries_are_inert() {
        assert!(detect_search_actions("").is_empty());
        assert!(detect_search_actions(&"a".repeat(10_000)).is_empty());
        assert!(detect_search_actions("call mom\u{0}").is_empty());
        assert!(detect_search_actions("timer \u{1f600}").is_empty());
        assert!(detect_search_actions(&"(".repeat(200)).is_empty());
        // Multibyte first characters must not panic prefix checks.
        assert!(detect_search_actions("ééééééé web x").is_empty());
        assert!(detect_search_actions("convert éééééé").is_empty());
        // Detection never returns more than the cap.
        assert!(detect_search_actions("wifi").len() <= MAX_SEARCH_ACTIONS);
    }

    #[test]
    fn format_number_trims() {
        assert_eq!(format_number(0.0), "0");
        assert_eq!(format_number(-0.0), "0");
        assert_eq!(format_number(2.5000), "2.5");
        assert_eq!(format_number(1e20), "1e20");
        assert_eq!(format_number(f64::INFINITY), "");
    }
}
