//! Agent-native launcher control: the UI-free core of rustyhome's
//! agent protocol.
//!
//! An external agent (an on-device assistant, a companion app, a
//! test harness) talks to the launcher in JSON-RPC-flavoured
//! requests: `{"id": "...", "method": "layout.move", "params": {...}}`.
//! This module owns everything about that protocol that does not
//! need Android or GPUI:
//!
//! - [`JsonValue`]: a small, hostile-input-safe JSON value, parser
//!   and serializer (zero dependencies, like the rest of core).
//! - [`Capability`]: the four permission tiers a caller can be
//!   granted — observe, present, rearrange, launch — and the
//!   method-to-capability table ([`required_capability`]).
//! - [`Card`]: agent-presented home-screen cards built from a
//!   closed set of components and actions. A card can never carry
//!   arbitrary code, URLs or intents; its buttons can only launch
//!   an installed app, open the drawer, go home, open settings, or
//!   dismiss the card.
//! - [`GrantStore`], [`AuditLog`], [`CardStore`]: the persisted
//!   state behind the protocol, each with a hostile-safe JSON
//!   `encode`/`decode` pair for the shell to store in a local file.
//! - [`apply_agent_request`]: the pure state transition. The shell
//!   owns the live [`Layout`]/[`Settings`]/[`GestureConfig`]/
//!   [`CardStore`], checks the caller's grant, calls this, then
//!   persists on `mutated`, offers undo from the snapshot, and
//!   performs the returned [`AgentEffect`] (launch an app, open
//!   the drawer, delete a widget host id, ...).
//!
//! Privacy rules baked in here:
//!
//! - The caller identity comes from the transport (the shell
//!   passes it to [`parse_request`]); a `caller` field inside the
//!   request body is never trusted over it.
//! - Apps passed to [`apply_agent_request`] must already be
//!   filtered by the shell (private/locked profiles removed).
//!   Placements and widgets belonging to `locked_profiles` are
//!   additionally redacted to `{"redacted": true}` in every
//!   observe result, and rearrange operations touching them are
//!   refused, so a locked profile's contents never leak through
//!   the layout even though the layout itself still contains them.
//! - Launch/place/folder-add validate the target app against the
//!   filtered app list, so an agent cannot launch or place an app
//!   it was not shown.
//! - Every mutating method snapshots the prior state into
//!   [`AgentUndo`] and is atomic: on error nothing changes.
//!
//! Errors are strings with a stable code prefix the shell can map
//! to JSON-RPC error codes: `invalid_params:`, `not_found:`,
//! `conflict:`, `forbidden:`, `unknown_method:`.

use std::collections::BTreeMap;

use crate::gestures::{GestureAction, GestureConfig};
use crate::model::{
    AppEntry, AppId, FolderAfterRemove, FolderId, IconShape, Layout, LayoutError, Loc, Placement,
    ProfileId, Settings, WidgetPlacement,
};

/// Agent protocol version. Bump on any incompatible change to
/// method names, params, or result shapes.
pub const AGENT_PROTOCOL_VERSION: u32 = 1;

/// Maximum accepted request/JSON input size for [`JsonValue::parse`].
pub const MAX_JSON_BYTES: usize = 64 * 1024;
/// Maximum JSON nesting depth accepted by the parser.
pub const MAX_JSON_DEPTH: usize = 16;
/// Maximum total JSON nodes (values) accepted by the parser.
pub const MAX_JSON_NODES: usize = 8192;

/// Maximum cards held at once (all owners combined).
pub const MAX_CARDS: usize = 8;
/// Maximum audit entries kept; the newest win.
pub const MAX_AUDIT_ENTRIES: usize = 200;
/// Maximum distinct callers in a [`GrantStore`].
pub const MAX_GRANT_CALLERS: usize = 256;
/// Maximum home pages an agent may grow the layout to (matches the
/// persistence cap, so an agent can never create a layout the
/// backup format would refuse).
pub const MAX_AGENT_PAGES: usize = 64;

// Store files (grants/audit/cards) are written by us and can
// legitimately exceed the 64 KiB request cap (200 audit entries,
// 8 rich cards), so their decoders parse with a larger budget.
// They are still hostile-input safe: size, depth and node caps
// apply, and every field is re-validated after parsing.
const MAX_STORE_BYTES: usize = 1024 * 1024;
const MAX_STORE_NODES: usize = 65_536;

// Timestamps are unix seconds. Anything outside this range in a
// decoded store is treated as corruption/hostile input; values we
// write are clamped into it so encode->decode always round-trips.
const MAX_TIMESTAMP: i64 = 4_102_444_800; // 2100-01-01

fn clamp_ts(now: i64) -> i64 {
    now.clamp(0, MAX_TIMESTAMP)
}

fn valid_ts(value: i64) -> bool {
    (0..=MAX_TIMESTAMP).contains(&value)
}

// ---------------------------------------------------------------------
// JSON value
// ---------------------------------------------------------------------

/// A JSON value. Objects keep insertion order; duplicate keys are
/// resolved last-wins at parse time (the later value replaces the
/// earlier one in place), and [`JsonValue::get`] also returns the
/// last match for hand-built objects.
#[derive(Clone, Debug, PartialEq)]
pub enum JsonValue {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<JsonValue>),
    Obj(Vec<(String, JsonValue)>),
}

impl JsonValue {
    /// Parse JSON text with hostile-input caps: at most
    /// [`MAX_JSON_BYTES`] bytes, [`MAX_JSON_DEPTH`] nesting levels
    /// and [`MAX_JSON_NODES`] total values. Trailing garbage,
    /// raw control characters in strings, lone surrogates,
    /// leading-zero numbers and non-finite numbers are rejected.
    pub fn parse(text: &str) -> Result<JsonValue, String> {
        Self::parse_with_limits(text, MAX_JSON_BYTES, MAX_JSON_NODES)
    }

    fn parse_with_limits(
        text: &str,
        max_bytes: usize,
        max_nodes: usize,
    ) -> Result<JsonValue, String> {
        if text.len() > max_bytes {
            return Err(format!("json input exceeds {max_bytes} bytes"));
        }
        let mut parser = JsonParser {
            bytes: text.as_bytes(),
            pos: 0,
            nodes: 0,
            max_nodes,
        };
        parser.skip_ws();
        let value = parser.parse_value(0)?;
        parser.skip_ws();
        if parser.pos != parser.bytes.len() {
            return Err("trailing characters after json value".to_string());
        }
        Ok(value)
    }

    // Serialization is via `Display` below, so `value.to_string()`
    // yields compact JSON with full string escaping. Non-finite
    // numbers (which the parser never produces) are written as
    // `null` rather than emitting invalid JSON.

    fn write_to(&self, out: &mut String) {
        match self {
            JsonValue::Null => out.push_str("null"),
            JsonValue::Bool(true) => out.push_str("true"),
            JsonValue::Bool(false) => out.push_str("false"),
            JsonValue::Num(n) => out.push_str(&format_number(*n)),
            JsonValue::Str(s) => write_json_string(s, out),
            JsonValue::Arr(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    item.write_to(out);
                }
                out.push(']');
            }
            JsonValue::Obj(pairs) => {
                out.push('{');
                for (i, (key, value)) in pairs.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write_json_string(key, out);
                    out.push(':');
                    value.write_to(out);
                }
                out.push('}');
            }
        }
    }

    /// Object field lookup (last duplicate wins). `None` for
    /// non-objects and missing keys.
    pub fn get(&self, key: &str) -> Option<&JsonValue> {
        match self {
            JsonValue::Obj(pairs) => pairs.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            JsonValue::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            JsonValue::Bool(b) => Some(*b),
            _ => None,
        }
    }

    /// Integer view of a number: only finite, integral values in
    /// `i64` range qualify (`1.5`, `1e30` and non-numbers are
    /// `None`).
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            JsonValue::Num(n)
                if n.is_finite()
                    && n.fract() == 0.0
                    && *n >= i64::MIN as f64
                    && *n <= i64::MAX as f64 =>
            {
                Some(*n as i64)
            }
            _ => None,
        }
    }

    pub fn as_usize(&self) -> Option<usize> {
        match self.as_i64() {
            Some(n) if n >= 0 => usize::try_from(n).ok(),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            JsonValue::Num(n) if n.is_finite() => Some(*n),
            _ => None,
        }
    }

    pub fn is_null(&self) -> bool {
        matches!(self, JsonValue::Null)
    }
}

impl std::fmt::Display for JsonValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut out = String::new();
        self.write_to(&mut out);
        f.write_str(&out)
    }
}

impl From<&str> for JsonValue {
    fn from(value: &str) -> Self {
        JsonValue::Str(value.to_string())
    }
}
impl From<String> for JsonValue {
    fn from(value: String) -> Self {
        JsonValue::Str(value)
    }
}
impl From<bool> for JsonValue {
    fn from(value: bool) -> Self {
        JsonValue::Bool(value)
    }
}
impl From<i64> for JsonValue {
    fn from(value: i64) -> Self {
        JsonValue::Num(value as f64)
    }
}
impl From<i32> for JsonValue {
    fn from(value: i32) -> Self {
        JsonValue::Num(value as f64)
    }
}
impl From<usize> for JsonValue {
    fn from(value: usize) -> Self {
        JsonValue::Num(value as f64)
    }
}
impl From<u64> for JsonValue {
    fn from(value: u64) -> Self {
        JsonValue::Num(value as f64)
    }
}
impl From<f64> for JsonValue {
    fn from(value: f64) -> Self {
        JsonValue::Num(value)
    }
}

fn format_number(n: f64) -> String {
    if !n.is_finite() {
        return "null".to_string();
    }
    if n == 0.0 {
        // Preserve -0.0 through a round trip.
        return if n.is_sign_negative() {
            "-0".to_string()
        } else {
            "0".to_string()
        };
    }
    let abs = n.abs();
    if abs >= 1e15 || abs < 1e-4 {
        // Exponent form keeps huge/tiny magnitudes short; Rust's
        // LowerExp output (e.g. `1.5e-7`, `1e300`) is valid JSON
        // and round-trips exactly.
        format!("{n:e}")
    } else {
        // Display is the shortest round-tripping decimal and
        // never uses exponent form in this range.
        format!("{n}")
    }
}

fn write_json_string(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
    nodes: usize,
    max_nodes: usize,
}

impl JsonParser<'_> {
    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len()
            && matches!(self.bytes[self.pos], b' ' | b'\t' | b'\n' | b'\r')
        {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn parse_value(&mut self, depth: usize) -> Result<JsonValue, String> {
        if depth > MAX_JSON_DEPTH {
            return Err("json nesting too deep".to_string());
        }
        self.nodes += 1;
        if self.nodes > self.max_nodes {
            return Err("too many json values".to_string());
        }
        match self.peek() {
            Some(b'{') => self.parse_object(depth),
            Some(b'[') => self.parse_array(depth),
            Some(b'"') => Ok(JsonValue::Str(self.parse_string()?)),
            Some(b't') => self.parse_literal("true", JsonValue::Bool(true)),
            Some(b'f') => self.parse_literal("false", JsonValue::Bool(false)),
            Some(b'n') => self.parse_literal("null", JsonValue::Null),
            Some(b'-' | b'0'..=b'9') => self.parse_number(),
            _ => Err(format!("unexpected character at byte {}", self.pos)),
        }
    }

    fn parse_literal(&mut self, literal: &str, value: JsonValue) -> Result<JsonValue, String> {
        if self.bytes[self.pos..].starts_with(literal.as_bytes()) {
            self.pos += literal.len();
            Ok(value)
        } else {
            Err(format!("invalid literal at byte {}", self.pos))
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<JsonValue, String> {
        self.pos += 1; // '{'
        let mut pairs: Vec<(String, JsonValue)> = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsonValue::Obj(pairs));
        }
        loop {
            self.skip_ws();
            if self.peek() != Some(b'"') {
                return Err(format!("expected object key at byte {}", self.pos));
            }
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err(format!("expected ':' at byte {}", self.pos));
            }
            self.pos += 1;
            self.skip_ws();
            let value = self.parse_value(depth + 1)?;
            // Duplicate keys: last wins, kept at first position.
            match pairs.iter_mut().find(|(k, _)| *k == key) {
                Some(slot) => slot.1 = value,
                None => pairs.push((key, value)),
            }
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsonValue::Obj(pairs));
                }
                _ => return Err(format!("expected ',' or '}}' at byte {}", self.pos)),
            }
        }
    }

    fn parse_array(&mut self, depth: usize) -> Result<JsonValue, String> {
        self.pos += 1; // '['
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsonValue::Arr(items));
        }
        loop {
            self.skip_ws();
            items.push(self.parse_value(depth + 1)?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsonValue::Arr(items));
                }
                _ => return Err(format!("expected ',' or ']' at byte {}", self.pos)),
            }
        }
    }

    fn parse_string(&mut self) -> Result<String, String> {
        // Caller has checked the opening quote. The input is a
        // &str, so raw bytes between escapes are valid UTF-8;
        // copy runs of ordinary bytes wholesale.
        self.pos += 1; // '"'
        let mut out = String::new();
        let mut run_start = self.pos;
        loop {
            let Some(byte) = self.peek() else {
                return Err("unterminated string".to_string());
            };
            match byte {
                b'"' => {
                    out.push_str(self.utf8_run(run_start, self.pos)?);
                    self.pos += 1;
                    return Ok(out);
                }
                b'\\' => {
                    out.push_str(self.utf8_run(run_start, self.pos)?);
                    self.pos += 1;
                    let esc = self.peek().ok_or("unterminated escape")?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{08}'),
                        b'f' => out.push('\u{0c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => out.push(self.parse_unicode_escape()?),
                        _ => return Err(format!("invalid escape at byte {}", self.pos)),
                    }
                    run_start = self.pos;
                }
                0x00..=0x1f => {
                    return Err(format!(
                        "raw control character in string at byte {}",
                        self.pos
                    ));
                }
                _ => self.pos += 1,
            }
        }
    }

    fn utf8_run(&self, start: usize, end: usize) -> Result<&str, String> {
        // Runs never split a multi-byte char: run boundaries are
        // at ASCII '"' / '\\' bytes, which cannot occur inside a
        // multi-byte UTF-8 sequence.
        std::str::from_utf8(&self.bytes[start..end])
            .map_err(|_| "invalid utf-8 in string".to_string())
    }

    fn parse_hex4(&mut self) -> Result<u32, String> {
        if self.pos + 4 > self.bytes.len() {
            return Err("truncated \\u escape".to_string());
        }
        let mut value: u32 = 0;
        for i in 0..4 {
            let digit = match self.bytes[self.pos + i] {
                b @ b'0'..=b'9' => u32::from(b - b'0'),
                b @ b'a'..=b'f' => u32::from(b - b'a') + 10,
                b @ b'A'..=b'F' => u32::from(b - b'A') + 10,
                _ => return Err("invalid hex in \\u escape".to_string()),
            };
            value = value * 16 + digit;
        }
        self.pos += 4;
        Ok(value)
    }

    fn parse_unicode_escape(&mut self) -> Result<char, String> {
        let first = self.parse_hex4()?;
        if (0xd800..0xdc00).contains(&first) {
            // High surrogate: a low-surrogate escape must follow.
            if self.bytes[self.pos..].starts_with(b"\\u") {
                self.pos += 2;
                let second = self.parse_hex4()?;
                if (0xdc00..0xe000).contains(&second) {
                    let code = 0x10000 + ((first - 0xd800) << 10) + (second - 0xdc00);
                    return char::from_u32(code)
                        .ok_or_else(|| "invalid surrogate pair".to_string());
                }
            }
            return Err("lone high surrogate in string".to_string());
        }
        if (0xdc00..0xe000).contains(&first) {
            return Err("lone low surrogate in string".to_string());
        }
        char::from_u32(first).ok_or_else(|| "invalid unicode escape".to_string())
    }

    fn parse_number(&mut self) -> Result<JsonValue, String> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        // Integer part: `0` or `[1-9][0-9]*` (no leading zeros).
        match self.peek() {
            Some(b'0') => self.pos += 1,
            Some(b'1'..=b'9') => {
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => return Err(format!("invalid number at byte {start}")),
        }
        // Fraction.
        if self.peek() == Some(b'.') {
            self.pos += 1;
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(format!("invalid number fraction at byte {start}"));
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        // Exponent.
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(format!("invalid number exponent at byte {start}"));
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        let text = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| "invalid number".to_string())?;
        let value: f64 = text
            .parse()
            .map_err(|_| format!("invalid number at byte {start}"))?;
        if !value.is_finite() {
            return Err(format!("number out of range at byte {start}"));
        }
        Ok(JsonValue::Num(value))
    }
}

/// Build a JSON object from `(key, value)` pairs. Values convert
/// via `Into<JsonValue>`, so literals read naturally.
fn jobj(pairs: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Obj(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

// ---------------------------------------------------------------------
// Capabilities and the method table
// ---------------------------------------------------------------------

/// A permission tier an agent caller can be granted. Grants are
/// per-capability and independent: holding `Rearrange` does not
/// imply `Observe` (the shell's grant UI may bundle them, but the
/// protocol checks exactly the capability a method requires).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Capability {
    /// Read launcher state: layout, apps, settings, gestures,
    /// widgets, cards.
    Observe,
    /// Present/remove the caller's own home-screen cards.
    Present,
    /// Change layout, folders, pages, widgets, settings, gestures.
    Rearrange,
    /// Launch apps and drive navigation (drawer/home/settings).
    Launch,
}

impl Capability {
    pub const ALL: [Capability; 4] = [
        Capability::Observe,
        Capability::Present,
        Capability::Rearrange,
        Capability::Launch,
    ];

    /// Canonical wire string.
    pub fn as_str(self) -> &'static str {
        match self {
            Capability::Observe => "observe",
            Capability::Present => "present",
            Capability::Rearrange => "rearrange",
            Capability::Launch => "launch",
        }
    }

    pub fn parse(text: &str) -> Option<Capability> {
        Capability::ALL.into_iter().find(|cap| cap.as_str() == text)
    }

    /// Human-readable label for the grant UI.
    pub fn label(self) -> &'static str {
        match self {
            Capability::Observe => "See launcher layout and apps",
            Capability::Present => "Show cards on the home screen",
            Capability::Rearrange => "Rearrange home screen and settings",
            Capability::Launch => "Open apps and navigate",
        }
    }
}

/// One row of the method table: the single source of truth for
/// capability checks, `agent.describe` and the MCP-style tool
/// schema, so the three can never drift apart.
struct MethodSpec {
    name: &'static str,
    /// `None` = no capability required (discovery only).
    capability: Option<Capability>,
    description: &'static str,
    /// `(name, json type, description)` for each param.
    properties: &'static [(&'static str, &'static str, &'static str)],
    required: &'static [&'static str],
}

const LOC_DESC: &str =
    "Location object: {\"area\":\"home\",\"page\":0,\"col\":0,\"row\":0} (page defaults to the current page) or {\"area\":\"dock\",\"index\":0}.";
const APP_PROPS: &[(&str, &str, &str)] = &[
    ("package", "string", "App package name."),
    ("class", "string", "Fully-qualified activity class name."),
    (
        "profile",
        "integer",
        "Android profile/user id (default 0, personal).",
    ),
];

const METHODS: &[MethodSpec] = &[
    MethodSpec {
        name: "agent.describe",
        capability: None,
        description: "Describe the agent protocol: version, capabilities, methods and card components. No capability required.",
        properties: &[],
        required: &[],
    },
    MethodSpec {
        name: "launcher.observe",
        capability: Some(Capability::Observe),
        description: "Snapshot of launcher state: screen, current page, grid, layout, settings, gestures and cards. Locked-profile placements are redacted.",
        properties: &[],
        required: &[],
    },
    MethodSpec {
        name: "apps.list",
        capability: Some(Capability::Observe),
        description: "List launchable apps visible to the caller (label, package, class, profile).",
        properties: &[],
        required: &[],
    },
    MethodSpec {
        name: "layout.get",
        capability: Some(Capability::Observe),
        description: "Home pages and dock with placements (apps, folders, shortcuts, widgets). Locked-profile placements/widgets are {\"redacted\":true}.",
        properties: &[],
        required: &[],
    },
    MethodSpec {
        name: "settings.get",
        capability: Some(Capability::Observe),
        description: "Current launcher settings.",
        properties: &[],
        required: &[],
    },
    MethodSpec {
        name: "gestures.get",
        capability: Some(Capability::Observe),
        description: "Current home-screen gesture bindings.",
        properties: &[],
        required: &[],
    },
    MethodSpec {
        name: "widgets.list",
        capability: Some(Capability::Observe),
        description: "Hosted widgets with provider and rectangle. Locked-profile widgets are {\"redacted\":true}.",
        properties: &[],
        required: &[],
    },
    MethodSpec {
        name: "card.list",
        capability: Some(Capability::Observe),
        description: "Cards currently presented on the home screen.",
        properties: &[],
        required: &[],
    },
    MethodSpec {
        name: "card.upsert",
        capability: Some(Capability::Present),
        description: "Present or replace one of the caller's own cards. Components: heading, text, divider, key_value, progress, checklist, button.",
        properties: &[
            ("id", "string", "Card id, unique per owner: 1-64 chars of [A-Za-z0-9._:-]."),
            ("title", "string", "Card title, 1-120 chars, no control characters."),
            ("body", "string", "Optional body text, up to 2000 chars."),
            ("components", "array", "Up to 16 components: {\"type\":\"heading\"|\"text\",\"text\":...}, {\"type\":\"divider\"}, {\"type\":\"key_value\",\"key\":...,\"value\":...}, {\"type\":\"progress\",\"label\":...,\"value\":0..1}, {\"type\":\"checklist\",\"items\":[{\"label\":...,\"done\":bool}]}, {\"type\":\"button\",\"label\":...,\"action\":{\"type\":\"launch\",\"package\":...,\"class\":...,\"profile\":0}|{\"type\":\"open_drawer\"|\"go_home\"|\"open_settings\"|\"dismiss\"}}."),
        ],
        required: &["id", "title"],
    },
    MethodSpec {
        name: "card.remove",
        capability: Some(Capability::Present),
        description: "Remove one of the caller's own cards.",
        properties: &[("id", "string", "Card id to remove.")],
        required: &["id"],
    },
    MethodSpec {
        name: "layout.move",
        capability: Some(Capability::Rearrange),
        description: "Move a placement to another cell/slot; swaps with the occupant if the target is taken.",
        properties: &[("from", "object", LOC_DESC), ("to", "object", LOC_DESC)],
        required: &["from", "to"],
    },
    MethodSpec {
        name: "layout.place_app",
        capability: Some(Capability::Rearrange),
        description: "Place a visible app on the home screen or dock. Without loc, uses the first free home cell (adding a page if needed).",
        properties: &[
            ("package", "string", "App package name."),
            ("class", "string", "Fully-qualified activity class name."),
            ("profile", "integer", "Android profile/user id (default 0)."),
            ("loc", "object", LOC_DESC),
        ],
        required: &["package", "class"],
    },
    MethodSpec {
        name: "layout.remove",
        capability: Some(Capability::Rearrange),
        description: "Remove the placement at a location (removing a folder deletes the folder; its apps stay in the drawer).",
        properties: &[("loc", "object", LOC_DESC)],
        required: &["loc"],
    },
    MethodSpec {
        name: "folder.create",
        capability: Some(Capability::Rearrange),
        description: "Create a folder at loc. With other, folders the two app placements together (folder takes loc, other is freed); without other, wraps the single app at loc in a new folder.",
        properties: &[
            ("loc", "object", LOC_DESC),
            ("other", "object", LOC_DESC),
            ("name", "string", "Folder name, 1-64 chars (default \"Folder\")."),
        ],
        required: &["loc"],
    },
    MethodSpec {
        name: "folder.rename",
        capability: Some(Capability::Rearrange),
        description: "Rename a folder.",
        properties: &[
            ("folder_id", "integer", "Folder id from layout.get."),
            ("name", "string", "New name, 1-64 chars."),
        ],
        required: &["folder_id", "name"],
    },
    MethodSpec {
        name: "folder.add",
        capability: Some(Capability::Rearrange),
        description: "Add a visible app to a folder.",
        properties: &[
            ("folder_id", "integer", "Folder id from layout.get."),
            ("package", "string", "App package name."),
            ("class", "string", "Fully-qualified activity class name."),
            ("profile", "integer", "Android profile/user id (default 0)."),
        ],
        required: &["folder_id", "package", "class"],
    },
    MethodSpec {
        name: "folder.remove_item",
        capability: Some(Capability::Rearrange),
        description: "Move a folder item back to the first free home cell. Dissolves the folder if one item remains.",
        properties: &[
            ("folder_id", "integer", "Folder id from layout.get."),
            ("index", "integer", "Item index inside the folder."),
        ],
        required: &["folder_id", "index"],
    },
    MethodSpec {
        name: "page.add",
        capability: Some(Capability::Rearrange),
        description: "Append an empty home page.",
        properties: &[],
        required: &[],
    },
    MethodSpec {
        name: "page.remove",
        capability: Some(Capability::Rearrange),
        description: "Remove an empty home page (refused for the last page or a page with placements/widgets).",
        properties: &[("page", "integer", "Page index.")],
        required: &["page"],
    },
    MethodSpec {
        name: "widget.move",
        capability: Some(Capability::Rearrange),
        description: "Move a widget to a page/col/row, keeping its span.",
        properties: &[
            ("app_widget_id", "integer", "Widget id from widgets.list."),
            ("page", "integer", "Target page index."),
            ("col", "integer", "Target column."),
            ("row", "integer", "Target row."),
        ],
        required: &["app_widget_id", "page", "col", "row"],
    },
    MethodSpec {
        name: "widget.resize",
        capability: Some(Capability::Rearrange),
        description: "Resize a widget's span in cells.",
        properties: &[
            ("app_widget_id", "integer", "Widget id from widgets.list."),
            ("span_cols", "integer", "New span in columns (>= 1)."),
            ("span_rows", "integer", "New span in rows (>= 1)."),
        ],
        required: &["app_widget_id", "span_cols", "span_rows"],
    },
    MethodSpec {
        name: "widget.remove",
        capability: Some(Capability::Rearrange),
        description: "Remove a widget from the layout and delete its host id.",
        properties: &[("app_widget_id", "integer", "Widget id from widgets.list.")],
        required: &["app_widget_id"],
    },
    MethodSpec {
        name: "settings.set",
        capability: Some(Capability::Rearrange),
        description: "Update a subset of launcher settings. At least one field; unknown fields are rejected.",
        properties: &[
            ("show_home_labels", "boolean", "Show labels under home/dock icons."),
            ("show_drawer_labels", "boolean", "Show labels in the app drawer."),
            ("themed_icons", "boolean", "Use themed (monochrome) icons where available."),
            ("badge_numbers", "boolean", "Show counts on notification badges."),
            ("show_options_buttons", "boolean", "Show a visible options button on each cell."),
            ("icon_shape", "string", "One of circle, rounded_square, squircle, square, teardrop."),
        ],
        required: &[],
    },
    MethodSpec {
        name: "gestures.set",
        capability: Some(Capability::Rearrange),
        description: "Update a subset of gesture bindings. Values: none, drawer, notifications, settings, home-options, widgets, next-page, previous-page, quick-access, search, torch, camera, calculator, sleep.",
        properties: &[
            ("swipe_up", "string", "Gesture action for swipe up."),
            ("swipe_down", "string", "Gesture action for swipe down."),
            ("double_tap_empty", "string", "Gesture action for double-tap on empty space."),
            ("long_press_empty", "string", "Gesture action for long-press on empty space."),
            ("two_finger_swipe_up", "string", "Gesture action for two-finger swipe up."),
            ("two_finger_swipe_down", "string", "Gesture action for two-finger swipe down."),
            ("edge_swipe_left", "string", "Gesture action for swipe from the left edge."),
            ("edge_swipe_right", "string", "Gesture action for swipe from the right edge."),
        ],
        required: &[],
    },
    MethodSpec {
        name: "apps.launch",
        capability: Some(Capability::Launch),
        description: "Launch a visible app.",
        properties: APP_PROPS,
        required: &["package", "class"],
    },
    MethodSpec {
        name: "apps.open_drawer",
        capability: Some(Capability::Launch),
        description: "Open the app drawer (apps/search surface).",
        properties: &[],
        required: &[],
    },
    MethodSpec {
        name: "launcher.home",
        capability: Some(Capability::Launch),
        description: "Return to the home screen.",
        properties: &[],
        required: &[],
    },
    MethodSpec {
        name: "launcher.open_settings",
        capability: Some(Capability::Launch),
        description: "Open rustyhome settings.",
        properties: &[],
        required: &[],
    },
];

fn method_spec(method: &str) -> Option<&'static MethodSpec> {
    METHODS.iter().find(|spec| spec.name == method)
}

/// Is `method` a known agent method?
pub fn is_known_method(method: &str) -> bool {
    method_spec(method).is_some()
}

/// The capability a method requires. `None` means either the
/// method needs no capability (`agent.describe`) or it is unknown;
/// use [`is_known_method`] to tell the two apart.
pub fn required_capability(method: &str) -> Option<Capability> {
    method_spec(method).and_then(|spec| spec.capability)
}

/// All known method names, in table order.
pub fn method_names() -> Vec<&'static str> {
    METHODS.iter().map(|spec| spec.name).collect()
}

/// The `agent.describe` result: protocol version, capabilities,
/// methods with their required capability, and the card component
/// and action vocabularies.
pub fn describe_json() -> JsonValue {
    jobj(vec![
        ("protocol", "rustyhome-agent".into()),
        ("version", JsonValue::from(AGENT_PROTOCOL_VERSION as i64)),
        (
            "capabilities",
            JsonValue::Arr(
                Capability::ALL
                    .iter()
                    .map(|cap| {
                        jobj(vec![
                            ("name", cap.as_str().into()),
                            ("label", cap.label().into()),
                        ])
                    })
                    .collect(),
            ),
        ),
        (
            "methods",
            JsonValue::Arr(
                METHODS
                    .iter()
                    .map(|spec| {
                        jobj(vec![
                            ("name", spec.name.into()),
                            (
                                "capability",
                                match spec.capability {
                                    Some(cap) => cap.as_str().into(),
                                    None => JsonValue::Null,
                                },
                            ),
                            ("description", spec.description.into()),
                        ])
                    })
                    .collect(),
            ),
        ),
        (
            "card_components",
            JsonValue::Arr(
                CARD_COMPONENT_TYPES
                    .iter()
                    .map(|t| JsonValue::from(*t))
                    .collect(),
            ),
        ),
        (
            "card_actions",
            JsonValue::Arr(
                CARD_ACTION_TYPES
                    .iter()
                    .map(|t| JsonValue::from(*t))
                    .collect(),
            ),
        ),
        (
            "limits",
            jobj(vec![
                ("max_request_bytes", MAX_JSON_BYTES.into()),
                ("max_cards", MAX_CARDS.into()),
                ("max_pages", MAX_AGENT_PAGES.into()),
            ]),
        ),
    ])
}

/// MCP-style tool schema for every method, generated from the
/// method table: `{"tools":[{"name":...,"description":...,
/// "inputSchema":{"type":"object","properties":{...},
/// "required":[...],"additionalProperties":false}}, ...]}`.
/// The `description` is prefixed with the required capability so
/// an agent reading only the schema still sees the permission
/// each tool needs.
pub fn tool_schema_json() -> String {
    let tools: Vec<JsonValue> = METHODS
        .iter()
        .map(|spec| {
            let capability_note = match spec.capability {
                Some(cap) => format!("[capability: {}] ", cap.as_str()),
                None => "[no capability required] ".to_string(),
            };
            let properties: Vec<(String, JsonValue)> = spec
                .properties
                .iter()
                .map(|(name, ty, desc)| {
                    (
                        name.to_string(),
                        jobj(vec![
                            ("type", (*ty).into()),
                            ("description", (*desc).into()),
                        ]),
                    )
                })
                .collect();
            jobj(vec![
                ("name", spec.name.into()),
                (
                    "description",
                    format!("{capability_note}{}", spec.description).into(),
                ),
                (
                    "inputSchema",
                    jobj(vec![
                        ("type", "object".into()),
                        ("properties", JsonValue::Obj(properties)),
                        (
                            "required",
                            JsonValue::Arr(
                                spec.required.iter().map(|r| JsonValue::from(*r)).collect(),
                            ),
                        ),
                        ("additionalProperties", false.into()),
                    ]),
                ),
            ])
        })
        .collect();
    jobj(vec![("tools", JsonValue::Arr(tools))]).to_string()
}

// ---------------------------------------------------------------------
// Requests
// ---------------------------------------------------------------------

/// One parsed agent request. `caller` is the transport-authenticated
/// identity (see [`parse_request`]), never merely what the body
/// claimed.
#[derive(Clone, Debug, PartialEq)]
pub struct AgentRequest {
    pub id: String,
    pub caller: String,
    pub method: String,
    /// Always an object or `Null` (treated as an empty object).
    pub params: JsonValue,
}

const MAX_ID_LEN: usize = 64;
const MAX_METHOD_LEN: usize = 64;
const MAX_CALLER_LEN: usize = 128;

fn valid_id(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= MAX_ID_LEN
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '-'))
}

/// Caller identities are package-like names (`com.example.agent`)
/// optionally suffixed (`:uid` style). The same charset is used
/// for card owners, so a caller can always own its cards.
pub fn valid_caller(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= MAX_CALLER_LEN
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '-'))
}

fn valid_method_name(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= MAX_METHOD_LEN
        && text
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_'))
}

/// Parse one request envelope:
/// `{"id": "...", "method": "...", "params": {...}}`.
///
/// `caller_override` is the identity the transport authenticated
/// (e.g. the calling package from Binder). When non-empty it
/// always wins over any `caller` field in the body — an agent
/// cannot impersonate another caller by writing its name in JSON.
/// When empty (no transport identity), the body's `caller` is
/// used; a request with neither is rejected, because grants and
/// card ownership are keyed by caller.
///
/// `id` may be a string (1-64 chars of `[A-Za-z0-9._:-]`) or an
/// integer (JSON-RPC style, converted to its decimal string).
/// `method` is capped and charset-checked here; whether it is a
/// *known* method is [`is_known_method`]'s question, so unknown
/// methods get a clean `unknown_method:` error from
/// [`apply_agent_request`] instead of a parse failure. `params`
/// defaults to `Null` and must be an object when present.
pub fn parse_request(text: &str, caller_override: &str) -> Result<AgentRequest, String> {
    let value = JsonValue::parse(text).map_err(|e| format!("invalid_params: {e}"))?;
    let JsonValue::Obj(_) = value else {
        return Err("invalid_params: request must be a JSON object".to_string());
    };
    let id = match value.get("id") {
        Some(JsonValue::Str(s)) if valid_id(s) => s.clone(),
        Some(other) => match other.as_i64() {
            Some(n) => n.to_string(),
            None => return Err(
                "invalid_params: id must be a string of 1-64 chars [A-Za-z0-9._:-] or an integer"
                    .to_string(),
            ),
        },
        None => return Err("invalid_params: missing id".to_string()),
    };
    let method = match value.get("method").and_then(JsonValue::as_str) {
        Some(m) if valid_method_name(m) => m.to_string(),
        _ => return Err("invalid_params: method must be 1-64 chars of [a-z0-9._]".to_string()),
    };
    let params = match value.get("params") {
        None | Some(JsonValue::Null) => JsonValue::Null,
        Some(obj @ JsonValue::Obj(_)) => obj.clone(),
        Some(_) => return Err("invalid_params: params must be an object".to_string()),
    };
    let caller = if !caller_override.is_empty() {
        caller_override.to_string()
    } else {
        value
            .get("caller")
            .and_then(JsonValue::as_str)
            .unwrap_or("")
            .to_string()
    };
    if !valid_caller(&caller) {
        return Err("invalid_params: caller must be 1-128 chars of [A-Za-z0-9._:-]".to_string());
    }
    Ok(AgentRequest {
        id,
        caller,
        method,
        params,
    })
}

/// JSON-RPC success envelope: `{"jsonrpc":"2.0","id":...,"result":...}`.
pub fn success_response(id: &str, result: JsonValue) -> String {
    jobj(vec![
        ("jsonrpc", "2.0".into()),
        ("id", id.into()),
        ("result", result),
    ])
    .to_string()
}

/// JSON-RPC error envelope:
/// `{"jsonrpc":"2.0","id":...,"error":{"code":...,"message":...}}`.
pub fn error_response(id: &str, code: i64, message: &str) -> String {
    jobj(vec![
        ("jsonrpc", "2.0".into()),
        ("id", id.into()),
        (
            "error",
            jobj(vec![("code", code.into()), ("message", message.into())]),
        ),
    ])
    .to_string()
}

// ---------------------------------------------------------------------
// Cards
// ---------------------------------------------------------------------

/// Card component type names, as used in card JSON.
pub const CARD_COMPONENT_TYPES: &[&str] = &[
    "heading",
    "text",
    "divider",
    "key_value",
    "progress",
    "checklist",
    "button",
];

/// Card button action type names, as used in card JSON.
pub const CARD_ACTION_TYPES: &[&str] = &[
    "launch",
    "open_drawer",
    "go_home",
    "open_settings",
    "dismiss",
];

const MAX_CARD_TITLE_CHARS: usize = 120;
const MAX_CARD_BODY_CHARS: usize = 2000;
const MAX_CARD_COMPONENTS: usize = 16;
const MAX_CARD_TEXT_CHARS: usize = 500;
const MAX_CARD_KEY_CHARS: usize = 64;
const MAX_CARD_VALUE_CHARS: usize = 256;
const MAX_CARD_LABEL_CHARS: usize = 64;
const MAX_CHECKLIST_ITEMS: usize = 20;
const MAX_CHECKLIST_LABEL_CHARS: usize = 128;

/// What a card button does when tapped. Closed set: no URLs, no
/// arbitrary intents, no callbacks into the agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CardAction {
    /// Launch an app. The shell must re-validate visibility at
    /// tap time (the app may have been locked/uninstalled since
    /// the card was presented).
    Launch(AppId),
    OpenDrawer,
    GoHome,
    OpenSettings,
    /// Remove this card.
    Dismiss,
}

impl CardAction {
    pub fn as_str(&self) -> &'static str {
        match self {
            CardAction::Launch(_) => "launch",
            CardAction::OpenDrawer => "open_drawer",
            CardAction::GoHome => "go_home",
            CardAction::OpenSettings => "open_settings",
            CardAction::Dismiss => "dismiss",
        }
    }

    fn to_json(&self) -> JsonValue {
        match self {
            CardAction::Launch(app) => jobj(vec![
                ("type", "launch".into()),
                ("package", app.package.clone().into()),
                ("class", app.class.clone().into()),
                ("profile", app.profile.0.into()),
            ]),
            other => jobj(vec![("type", other.as_str().into())]),
        }
    }

    fn from_json(value: &JsonValue) -> Result<CardAction, String> {
        let ty = value
            .get("type")
            .and_then(JsonValue::as_str)
            .ok_or_else(|| invalid("button action requires a type"))?;
        match ty {
            "launch" => {
                check_keys(value, &["type", "package", "class", "profile"], "action")?;
                Ok(CardAction::Launch(app_from_params(value)?))
            }
            "open_drawer" | "go_home" | "open_settings" | "dismiss" => {
                check_keys(value, &["type"], "action")?;
                Ok(match ty {
                    "open_drawer" => CardAction::OpenDrawer,
                    "go_home" => CardAction::GoHome,
                    "open_settings" => CardAction::OpenSettings,
                    _ => CardAction::Dismiss,
                })
            }
            other => Err(invalid(&format!("unknown card action type: {other}"))),
        }
    }
}

/// One element of a card body. Closed set, plain data only.
#[derive(Clone, Debug, PartialEq)]
pub enum CardComponent {
    Heading(String),
    Text(String),
    Divider,
    KeyValue {
        key: String,
        value: String,
    },
    /// `value` is a fraction in `0.0..=1.0`.
    Progress {
        label: String,
        value: f64,
    },
    /// `(label, done)` pairs.
    Checklist {
        items: Vec<(String, bool)>,
    },
    Button {
        label: String,
        action: CardAction,
    },
}

impl CardComponent {
    pub fn type_str(&self) -> &'static str {
        match self {
            CardComponent::Heading(_) => "heading",
            CardComponent::Text(_) => "text",
            CardComponent::Divider => "divider",
            CardComponent::KeyValue { .. } => "key_value",
            CardComponent::Progress { .. } => "progress",
            CardComponent::Checklist { .. } => "checklist",
            CardComponent::Button { .. } => "button",
        }
    }

    fn to_json(&self) -> JsonValue {
        match self {
            CardComponent::Heading(text) => jobj(vec![
                ("type", "heading".into()),
                ("text", text.clone().into()),
            ]),
            CardComponent::Text(text) => {
                jobj(vec![("type", "text".into()), ("text", text.clone().into())])
            }
            CardComponent::Divider => jobj(vec![("type", "divider".into())]),
            CardComponent::KeyValue { key, value } => jobj(vec![
                ("type", "key_value".into()),
                ("key", key.clone().into()),
                ("value", value.clone().into()),
            ]),
            CardComponent::Progress { label, value } => jobj(vec![
                ("type", "progress".into()),
                ("label", label.clone().into()),
                ("value", (*value).into()),
            ]),
            CardComponent::Checklist { items } => jobj(vec![
                ("type", "checklist".into()),
                (
                    "items",
                    JsonValue::Arr(
                        items
                            .iter()
                            .map(|(label, done)| {
                                jobj(vec![
                                    ("label", label.clone().into()),
                                    ("done", (*done).into()),
                                ])
                            })
                            .collect(),
                    ),
                ),
            ]),
            CardComponent::Button { label, action } => jobj(vec![
                ("type", "button".into()),
                ("label", label.clone().into()),
                ("action", action.to_json()),
            ]),
        }
    }

    fn from_json(value: &JsonValue) -> Result<CardComponent, String> {
        let ty = value
            .get("type")
            .and_then(JsonValue::as_str)
            .ok_or_else(|| invalid("card component requires a type"))?;
        match ty {
            "heading" | "text" => {
                check_keys(value, &["type", "text"], "component")?;
                let text = req_string(value, "text")?;
                let text = clean_text(text, MAX_CARD_TEXT_CHARS, ty == "text", "component text")?;
                Ok(if ty == "heading" {
                    CardComponent::Heading(text)
                } else {
                    CardComponent::Text(text)
                })
            }
            "divider" => {
                check_keys(value, &["type"], "component")?;
                Ok(CardComponent::Divider)
            }
            "key_value" => {
                check_keys(value, &["type", "key", "value"], "component")?;
                Ok(CardComponent::KeyValue {
                    key: clean_text(req_string(value, "key")?, MAX_CARD_KEY_CHARS, false, "key")?,
                    value: clean_text(
                        req_string(value, "value")?,
                        MAX_CARD_VALUE_CHARS,
                        false,
                        "value",
                    )?,
                })
            }
            "progress" => {
                check_keys(value, &["type", "label", "value"], "component")?;
                let label = clean_text(
                    req_string(value, "label")?,
                    MAX_CARD_LABEL_CHARS,
                    false,
                    "progress label",
                )?;
                let fraction = value
                    .get("value")
                    .and_then(JsonValue::as_f64)
                    .ok_or_else(|| invalid("progress value must be a number"))?;
                if !(0.0..=1.0).contains(&fraction) {
                    return Err(invalid("progress value must be within 0..1"));
                }
                Ok(CardComponent::Progress {
                    label,
                    value: fraction,
                })
            }
            "checklist" => {
                check_keys(value, &["type", "items"], "component")?;
                let Some(JsonValue::Arr(items)) = value.get("items") else {
                    return Err(invalid("checklist items must be an array"));
                };
                if items.len() > MAX_CHECKLIST_ITEMS {
                    return Err(invalid(&format!(
                        "checklist has more than {MAX_CHECKLIST_ITEMS} items"
                    )));
                }
                let mut parsed = Vec::with_capacity(items.len());
                for item in items {
                    check_keys(item, &["label", "done"], "checklist item")?;
                    let label = clean_text(
                        req_string(item, "label")?,
                        MAX_CHECKLIST_LABEL_CHARS,
                        false,
                        "checklist label",
                    )?;
                    let done = match item.get("done") {
                        None => false,
                        Some(v) => v
                            .as_bool()
                            .ok_or_else(|| invalid("checklist done must be a boolean"))?,
                    };
                    parsed.push((label, done));
                }
                Ok(CardComponent::Checklist { items: parsed })
            }
            "button" => {
                check_keys(value, &["type", "label", "action"], "component")?;
                let label = clean_text(
                    req_string(value, "label")?,
                    MAX_CARD_LABEL_CHARS,
                    false,
                    "button label",
                )?;
                let action = value
                    .get("action")
                    .ok_or_else(|| invalid("button requires an action"))?;
                Ok(CardComponent::Button {
                    label,
                    action: CardAction::from_json(action)?,
                })
            }
            other => Err(invalid(&format!("unknown card component type: {other}"))),
        }
    }

    fn validate(&self) -> Result<(), String> {
        // Re-run the same caps card_from_json enforces, for cards
        // built directly in Rust (shell-internal cards, tests).
        match self {
            CardComponent::Heading(text) => {
                clean_text(text, MAX_CARD_TEXT_CHARS, false, "component text")?;
            }
            CardComponent::Text(text) => {
                clean_text(text, MAX_CARD_TEXT_CHARS, true, "component text")?;
            }
            CardComponent::Divider => {}
            CardComponent::KeyValue { key, value } => {
                clean_text(key, MAX_CARD_KEY_CHARS, false, "key")?;
                clean_text(value, MAX_CARD_VALUE_CHARS, false, "value")?;
            }
            CardComponent::Progress { label, value } => {
                clean_text(label, MAX_CARD_LABEL_CHARS, false, "progress label")?;
                if !value.is_finite() || !(0.0..=1.0).contains(value) {
                    return Err(invalid("progress value must be within 0..1"));
                }
            }
            CardComponent::Checklist { items } => {
                if items.len() > MAX_CHECKLIST_ITEMS {
                    return Err(invalid("checklist has too many items"));
                }
                for (label, _) in items {
                    clean_text(label, MAX_CHECKLIST_LABEL_CHARS, false, "checklist label")?;
                }
            }
            CardComponent::Button { label, action } => {
                clean_text(label, MAX_CARD_LABEL_CHARS, false, "button label")?;
                if let CardAction::Launch(app) = action {
                    app.validate()
                        .map_err(|e| invalid(&format!("button launch target: {e}")))?;
                }
            }
        }
        Ok(())
    }
}

/// An agent-presented home-screen card. `owner` is the presenting
/// caller; only the owner may replace or remove it (cards with an
/// empty owner — shell-internal cards — may be replaced/removed
/// by anyone, and take on the new owner when replaced).
#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    pub id: String,
    pub title: String,
    pub body: String,
    pub owner: String,
    pub updated_at: i64,
    pub components: Vec<CardComponent>,
}

impl Card {
    /// Field-level validation: id charset, title/body/component
    /// caps, no control characters (body and text components may
    /// contain `\n`/`\t`), progress fractions in range.
    pub fn validate(&self) -> Result<(), String> {
        if !valid_id(&self.id) {
            return Err(invalid("card id must be 1-64 chars of [A-Za-z0-9._:-]"));
        }
        if self.title.trim().is_empty() {
            return Err(invalid("card title must not be empty"));
        }
        clean_text(&self.title, MAX_CARD_TITLE_CHARS, false, "card title")?;
        clean_text(&self.body, MAX_CARD_BODY_CHARS, true, "card body")?;
        if !self.owner.is_empty() && !valid_caller(&self.owner) {
            return Err(invalid("card owner is not a valid caller identity"));
        }
        if self.components.len() > MAX_CARD_COMPONENTS {
            return Err(invalid(&format!(
                "card has more than {MAX_CARD_COMPONENTS} components"
            )));
        }
        for component in &self.components {
            component.validate()?;
        }
        Ok(())
    }
}

/// Build a card from `card.upsert` params. `owner` is the
/// authenticated caller (any `owner` field in params is rejected
/// as an unknown key, so ownership cannot be spoofed) and `now`
/// becomes `updated_at` (clamped to the valid timestamp range).
pub fn card_from_json(params: &JsonValue, owner: &str, now: i64) -> Result<Card, String> {
    check_keys(params, &["id", "title", "body", "components"], "card")?;
    let id = req_string(params, "id")?.to_string();
    let title = req_string(params, "title")?.to_string();
    let body = match params.get("body") {
        None => String::new(),
        Some(v) => v
            .as_str()
            .ok_or_else(|| invalid("card body must be a string"))?
            .to_string(),
    };
    let components = match params.get("components") {
        None => Vec::new(),
        Some(JsonValue::Arr(items)) => {
            if items.len() > MAX_CARD_COMPONENTS {
                return Err(invalid(&format!(
                    "card has more than {MAX_CARD_COMPONENTS} components"
                )));
            }
            items
                .iter()
                .map(CardComponent::from_json)
                .collect::<Result<Vec<_>, _>>()?
        }
        Some(_) => return Err(invalid("card components must be an array")),
    };
    let card = Card {
        id,
        title,
        body,
        owner: owner.to_string(),
        updated_at: clamp_ts(now),
        components,
    };
    card.validate()?;
    Ok(card)
}

/// The JSON form of a card, as returned by `card.list` /
/// `card.upsert` and stored by [`CardStore::encode`].
pub fn card_to_json(card: &Card) -> JsonValue {
    jobj(vec![
        ("id", card.id.clone().into()),
        ("title", card.title.clone().into()),
        ("body", card.body.clone().into()),
        ("owner", card.owner.clone().into()),
        ("updated_at", card.updated_at.into()),
        (
            "components",
            JsonValue::Arr(card.components.iter().map(CardComponent::to_json).collect()),
        ),
    ])
}

/// The presented cards, capped at [`MAX_CARDS`] across all owners.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CardStore {
    cards: Vec<Card>,
}

impl CardStore {
    pub fn new() -> CardStore {
        CardStore { cards: Vec::new() }
    }

    pub fn cards(&self) -> &[Card] {
        &self.cards
    }

    pub fn get(&self, id: &str) -> Option<&Card> {
        self.cards.iter().find(|card| card.id == id)
    }

    /// Insert or replace a card. Replacing requires owning the
    /// existing card (or the existing card having an empty
    /// owner); a new id is refused once [`MAX_CARDS`] cards are
    /// present — nothing is evicted silently. Returns `true` when
    /// an existing card was replaced.
    pub fn upsert(&mut self, card: Card) -> Result<bool, String> {
        card.validate()?;
        match self
            .cards
            .iter()
            .position(|existing| existing.id == card.id)
        {
            Some(index) => {
                let existing = &self.cards[index];
                if !existing.owner.is_empty() && existing.owner != card.owner {
                    return Err(format!(
                        "forbidden: card {} belongs to another caller",
                        card.id
                    ));
                }
                self.cards[index] = card;
                Ok(true)
            }
            None => {
                if self.cards.len() >= MAX_CARDS {
                    return Err(format!("conflict: card limit of {MAX_CARDS} reached"));
                }
                self.cards.push(card);
                Ok(false)
            }
        }
    }

    /// Remove a card by id on behalf of `owner`. Same ownership
    /// rule as [`CardStore::upsert`].
    pub fn remove(&mut self, id: &str, owner: &str) -> Result<Card, String> {
        let index = self
            .cards
            .iter()
            .position(|card| card.id == id)
            .ok_or_else(|| format!("not_found: no card with id {id}"))?;
        let existing = &self.cards[index];
        if !existing.owner.is_empty() && existing.owner != owner {
            return Err(format!("forbidden: card {id} belongs to another caller"));
        }
        Ok(self.cards.remove(index))
    }

    /// `{"version":1,"cards":[...]}` for a local file.
    pub fn encode(&self) -> String {
        jobj(vec![
            ("version", 1i64.into()),
            (
                "cards",
                JsonValue::Arr(self.cards.iter().map(card_to_json).collect()),
            ),
        ])
        .to_string()
    }

    /// Decode [`CardStore::encode`] output. Hostile-safe: size/
    /// depth/node caps, every card re-validated, duplicate ids
    /// and over-cap stores rejected.
    pub fn decode(text: &str) -> Result<CardStore, String> {
        let value = JsonValue::parse_with_limits(text, MAX_STORE_BYTES, MAX_STORE_NODES)
            .map_err(|e| invalid(&e))?;
        check_store_version(&value)?;
        let Some(JsonValue::Arr(items)) = value.get("cards") else {
            return Err(invalid("card store requires a cards array"));
        };
        if items.len() > MAX_CARDS {
            return Err(invalid("card store exceeds the card limit"));
        }
        let mut store = CardStore::new();
        for item in items {
            check_keys(
                item,
                &["id", "title", "body", "owner", "updated_at", "components"],
                "stored card",
            )?;
            let owner = req_string(item, "owner")?.to_string();
            let updated_at = item
                .get("updated_at")
                .and_then(JsonValue::as_i64)
                .filter(|ts| valid_ts(*ts))
                .ok_or_else(|| invalid("stored card updated_at out of range"))?;
            // Reuse the params parser (which rejects owner/
            // updated_at keys), then restore the stored fields.
            let params = JsonValue::Obj(match item {
                JsonValue::Obj(pairs) => pairs
                    .iter()
                    .filter(|(k, _)| k != "owner" && k != "updated_at")
                    .cloned()
                    .collect(),
                _ => Vec::new(),
            });
            let mut card = card_from_json(&params, &owner, updated_at)?;
            card.updated_at = updated_at;
            if store.get(&card.id).is_some() {
                return Err(invalid(&format!("duplicate stored card id {}", card.id)));
            }
            store.cards.push(card);
        }
        Ok(store)
    }
}

// ---------------------------------------------------------------------
// Grants and audit
// ---------------------------------------------------------------------

/// One caller's granted capabilities.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Grant {
    /// Sorted in [`Capability::ALL`] order, no duplicates.
    pub capabilities: Vec<Capability>,
    pub granted_at: i64,
    pub last_used_at: i64,
}

/// Per-caller capability grants. The shell checks
/// [`GrantStore::has`] before applying a request; core never
/// grants anything by itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrantStore {
    grants: BTreeMap<String, Grant>,
}

impl GrantStore {
    pub fn new() -> GrantStore {
        GrantStore {
            grants: BTreeMap::new(),
        }
    }

    pub fn has(&self, caller: &str, capability: Capability) -> bool {
        self.grants
            .get(caller)
            .is_some_and(|grant| grant.capabilities.contains(&capability))
    }

    pub fn get(&self, caller: &str) -> Option<&Grant> {
        self.grants.get(caller)
    }

    pub fn callers(&self) -> impl Iterator<Item = &str> {
        self.grants.keys().map(String::as_str)
    }

    pub fn len(&self) -> usize {
        self.grants.len()
    }

    pub fn is_empty(&self) -> bool {
        self.grants.is_empty()
    }

    /// Grant one capability. `granted_at` is set when the caller
    /// first appears; re-granting an existing capability is a
    /// no-op. Refused for an invalid caller or beyond
    /// [`MAX_GRANT_CALLERS`] distinct callers.
    pub fn grant(&mut self, caller: &str, capability: Capability, now: i64) -> Result<(), String> {
        if !valid_caller(caller) {
            return Err(invalid("caller is not a valid caller identity"));
        }
        if !self.grants.contains_key(caller) && self.grants.len() >= MAX_GRANT_CALLERS {
            return Err(format!(
                "conflict: grant limit of {MAX_GRANT_CALLERS} callers reached"
            ));
        }
        let grant = self.grants.entry(caller.to_string()).or_insert(Grant {
            capabilities: Vec::new(),
            granted_at: clamp_ts(now),
            last_used_at: clamp_ts(now),
        });
        if !grant.capabilities.contains(&capability) {
            grant.capabilities.push(capability);
            grant
                .capabilities
                .sort_by_key(|cap| Capability::ALL.iter().position(|c| c == cap));
        }
        Ok(())
    }

    /// Revoke one capability, or the caller's whole grant when
    /// `capability` is `None`. A caller left with no capabilities
    /// is dropped entirely. Returns whether anything changed.
    pub fn revoke(&mut self, caller: &str, capability: Option<Capability>) -> bool {
        match capability {
            None => self.grants.remove(caller).is_some(),
            Some(cap) => {
                let Some(grant) = self.grants.get_mut(caller) else {
                    return false;
                };
                let before = grant.capabilities.len();
                grant.capabilities.retain(|c| *c != cap);
                let changed = grant.capabilities.len() != before;
                if grant.capabilities.is_empty() {
                    self.grants.remove(caller);
                }
                changed
            }
        }
    }

    /// Record that `caller` used its grant at `now` (no-op for
    /// unknown callers).
    pub fn touch(&mut self, caller: &str, now: i64) {
        if let Some(grant) = self.grants.get_mut(caller) {
            grant.last_used_at = clamp_ts(now);
        }
    }

    /// `{"version":1,"grants":[{"caller":...,"capabilities":[...],
    /// "granted_at":...,"last_used_at":...}]}` for a local file.
    pub fn encode(&self) -> String {
        jobj(vec![
            ("version", 1i64.into()),
            (
                "grants",
                JsonValue::Arr(
                    self.grants
                        .iter()
                        .map(|(caller, grant)| {
                            jobj(vec![
                                ("caller", caller.clone().into()),
                                (
                                    "capabilities",
                                    JsonValue::Arr(
                                        grant
                                            .capabilities
                                            .iter()
                                            .map(|cap| JsonValue::from(cap.as_str()))
                                            .collect(),
                                    ),
                                ),
                                ("granted_at", grant.granted_at.into()),
                                ("last_used_at", grant.last_used_at.into()),
                            ])
                        })
                        .collect(),
                ),
            ),
        ])
        .to_string()
    }

    /// Decode [`GrantStore::encode`] output. Hostile-safe: caller
    /// identities and capability names are re-validated, unknown
    /// capabilities and out-of-range timestamps are rejected, and
    /// the caller cap applies. Duplicate callers: last wins.
    pub fn decode(text: &str) -> Result<GrantStore, String> {
        let value = JsonValue::parse_with_limits(text, MAX_STORE_BYTES, MAX_STORE_NODES)
            .map_err(|e| invalid(&e))?;
        check_store_version(&value)?;
        let Some(JsonValue::Arr(items)) = value.get("grants") else {
            return Err(invalid("grant store requires a grants array"));
        };
        if items.len() > MAX_GRANT_CALLERS {
            return Err(invalid("grant store exceeds the caller limit"));
        }
        let mut store = GrantStore::new();
        for item in items {
            check_keys(
                item,
                &["caller", "capabilities", "granted_at", "last_used_at"],
                "stored grant",
            )?;
            let caller = req_string(item, "caller")?;
            if !valid_caller(caller) {
                return Err(invalid("stored grant caller is invalid"));
            }
            let Some(JsonValue::Arr(caps)) = item.get("capabilities") else {
                return Err(invalid("stored grant capabilities must be an array"));
            };
            let mut capabilities: Vec<Capability> = Vec::new();
            for cap in caps {
                let name = cap
                    .as_str()
                    .ok_or_else(|| invalid("stored capability must be a string"))?;
                let parsed = Capability::parse(name)
                    .ok_or_else(|| invalid(&format!("unknown stored capability: {name}")))?;
                if !capabilities.contains(&parsed) {
                    capabilities.push(parsed);
                }
            }
            capabilities.sort_by_key(|cap| Capability::ALL.iter().position(|c| c == cap));
            let granted_at = stored_ts(item, "granted_at")?;
            let last_used_at = stored_ts(item, "last_used_at")?;
            if capabilities.is_empty() {
                // An empty grant is no grant; drop rather than
                // keep a caller the UI would show as granted.
                store.grants.remove(caller);
                continue;
            }
            store.grants.insert(
                caller.to_string(),
                Grant {
                    capabilities,
                    granted_at,
                    last_used_at,
                },
            );
        }
        Ok(store)
    }
}

fn stored_ts(value: &JsonValue, key: &str) -> Result<i64, String> {
    value
        .get(key)
        .and_then(JsonValue::as_i64)
        .filter(|ts| valid_ts(*ts))
        .ok_or_else(|| invalid(&format!("stored {key} out of range")))
}

fn check_store_version(value: &JsonValue) -> Result<(), String> {
    match value.get("version") {
        Some(v) if v.as_i64() == Some(1) => Ok(()),
        _ => Err(invalid("store version must be 1")),
    }
}

/// One audited agent request outcome.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuditEntry {
    pub at: i64,
    pub caller: String,
    pub method: String,
    pub ok: bool,
    pub detail: String,
}

const MAX_AUDIT_DETAIL_CHARS: usize = 256;

/// Bounded audit trail of agent requests, newest kept. The shell
/// pushes one entry per request (success or failure); this is the
/// record the user can review to see what an agent did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AuditLog {
    entries: Vec<AuditEntry>,
}

impl AuditLog {
    pub fn new() -> AuditLog {
        AuditLog {
            entries: Vec::new(),
        }
    }

    pub fn entries(&self) -> &[AuditEntry] {
        &self.entries
    }

    /// Append an entry, dropping the oldest beyond
    /// [`MAX_AUDIT_ENTRIES`]. Fields are sanitized (control
    /// characters replaced, lengths capped) so a hostile caller
    /// or method string cannot corrupt the log file or the UI
    /// that displays it.
    pub fn push(&mut self, entry: AuditEntry) {
        self.entries.push(AuditEntry {
            at: clamp_ts(entry.at),
            caller: sanitize_log_field(&entry.caller, MAX_CALLER_LEN),
            method: sanitize_log_field(&entry.method, MAX_METHOD_LEN),
            ok: entry.ok,
            detail: sanitize_log_field(&entry.detail, MAX_AUDIT_DETAIL_CHARS),
        });
        if self.entries.len() > MAX_AUDIT_ENTRIES {
            let excess = self.entries.len() - MAX_AUDIT_ENTRIES;
            self.entries.drain(..excess);
        }
    }

    /// `{"version":1,"entries":[...]}` for a local file, oldest
    /// first.
    pub fn encode(&self) -> String {
        jobj(vec![
            ("version", 1i64.into()),
            (
                "entries",
                JsonValue::Arr(
                    self.entries
                        .iter()
                        .map(|entry| {
                            jobj(vec![
                                ("at", entry.at.into()),
                                ("caller", entry.caller.clone().into()),
                                ("method", entry.method.clone().into()),
                                ("ok", entry.ok.into()),
                                ("detail", entry.detail.clone().into()),
                            ])
                        })
                        .collect(),
                ),
            ),
        ])
        .to_string()
    }

    /// Decode [`AuditLog::encode`] output. Hostile-safe: entries
    /// are re-sanitized, out-of-range timestamps rejected, and
    /// only the newest [`MAX_AUDIT_ENTRIES`] are kept.
    pub fn decode(text: &str) -> Result<AuditLog, String> {
        let value = JsonValue::parse_with_limits(text, MAX_STORE_BYTES, MAX_STORE_NODES)
            .map_err(|e| invalid(&e))?;
        check_store_version(&value)?;
        let Some(JsonValue::Arr(items)) = value.get("entries") else {
            return Err(invalid("audit log requires an entries array"));
        };
        let mut log = AuditLog::new();
        for item in items {
            check_keys(
                item,
                &["at", "caller", "method", "ok", "detail"],
                "stored audit entry",
            )?;
            let at = stored_ts(item, "at")?;
            let ok = item
                .get("ok")
                .and_then(JsonValue::as_bool)
                .ok_or_else(|| invalid("stored audit ok must be a boolean"))?;
            log.push(AuditEntry {
                at,
                caller: req_string(item, "caller")?.to_string(),
                method: req_string(item, "method")?.to_string(),
                ok,
                detail: match item.get("detail") {
                    None => String::new(),
                    Some(v) => v
                        .as_str()
                        .ok_or_else(|| invalid("stored audit detail must be a string"))?
                        .to_string(),
                },
            });
        }
        Ok(log)
    }
}

fn sanitize_log_field(text: &str, max_chars: usize) -> String {
    text.chars()
        .take(max_chars)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

// ---------------------------------------------------------------------
// Param validation helpers
// ---------------------------------------------------------------------

fn invalid(message: &str) -> String {
    format!("invalid_params: {message}")
}

fn not_found(message: &str) -> String {
    format!("not_found: {message}")
}

fn conflict(message: &str) -> String {
    format!("conflict: {message}")
}

fn forbidden(message: &str) -> String {
    format!("forbidden: {message}")
}

/// Reject unknown keys so a typo'd param fails loudly instead of
/// being silently ignored. `Null` params count as an empty object.
fn check_keys(value: &JsonValue, allowed: &[&str], what: &str) -> Result<(), String> {
    match value {
        JsonValue::Null => Ok(()),
        JsonValue::Obj(pairs) => {
            for (key, _) in pairs {
                if !allowed.contains(&key.as_str()) {
                    return Err(invalid(&format!("unknown {what} field: {key}")));
                }
            }
            Ok(())
        }
        _ => Err(invalid(&format!("{what} must be an object"))),
    }
}

fn req_string<'a>(value: &'a JsonValue, key: &str) -> Result<&'a str, String> {
    value
        .get(key)
        .and_then(JsonValue::as_str)
        .ok_or_else(|| invalid(&format!("{key} must be a string")))
}

fn opt_string<'a>(value: &'a JsonValue, key: &str) -> Result<Option<&'a str>, String> {
    match value.get(key) {
        None => Ok(None),
        Some(v) => v
            .as_str()
            .map(Some)
            .ok_or_else(|| invalid(&format!("{key} must be a string"))),
    }
}

fn req_usize(value: &JsonValue, key: &str) -> Result<usize, String> {
    value
        .get(key)
        .and_then(JsonValue::as_usize)
        .ok_or_else(|| invalid(&format!("{key} must be a non-negative integer")))
}

fn req_u8(value: &JsonValue, key: &str) -> Result<u8, String> {
    let n = req_usize(value, key)?;
    u8::try_from(n).map_err(|_| invalid(&format!("{key} is out of range")))
}

fn req_i32(value: &JsonValue, key: &str) -> Result<i32, String> {
    value
        .get(key)
        .and_then(JsonValue::as_i64)
        .and_then(|n| i32::try_from(n).ok())
        .ok_or_else(|| invalid(&format!("{key} must be an integer")))
}

/// Validate display text: length cap in chars, no control
/// characters except `\n`/`\t` when `allow_newlines`. Returns the
/// text unchanged (no trimming — what the agent sent is what is
/// shown, within the caps).
fn clean_text(
    text: &str,
    max_chars: usize,
    allow_newlines: bool,
    what: &str,
) -> Result<String, String> {
    if text.chars().count() > max_chars {
        return Err(invalid(&format!("{what} exceeds {max_chars} chars")));
    }
    let bad = text
        .chars()
        .any(|c| c.is_control() && !(allow_newlines && matches!(c, '\n' | '\t')));
    if bad {
        return Err(invalid(&format!("{what} contains control characters")));
    }
    Ok(text.to_string())
}

/// Parse `{package, class, profile?}` into an [`AppId`].
fn app_from_params(params: &JsonValue) -> Result<AppId, String> {
    let package = req_string(params, "package")?;
    let class = req_string(params, "class")?;
    let profile = match params.get("profile") {
        None => 0,
        Some(v) => v
            .as_i64()
            .and_then(|n| i32::try_from(n).ok())
            .ok_or_else(|| invalid("profile must be an integer"))?,
    };
    AppId::new(package, class, ProfileId(profile))
        .map_err(|_| invalid("package/class/profile is not a valid app identity"))
}

/// Parse a location object:
/// `{"area":"home","page":0,"col":0,"row":0}` (`page` defaults to
/// `current_page`) or `{"area":"dock","index":0}` (`slot` is
/// accepted as an alias for `index`).
fn loc_from_json(value: &JsonValue, current_page: usize) -> Result<Loc, String> {
    let area = req_string(value, "area")?;
    match area {
        "home" => {
            check_keys(value, &["area", "page", "col", "row"], "loc")?;
            let page = match value.get("page") {
                None => current_page,
                Some(_) => req_usize(value, "page")?,
            };
            Ok(Loc::Home {
                page,
                col: req_u8(value, "col")?,
                row: req_u8(value, "row")?,
            })
        }
        "dock" => {
            check_keys(value, &["area", "index", "slot"], "loc")?;
            let slot = if value.get("index").is_some() {
                req_usize(value, "index")?
            } else {
                req_usize(value, "slot")?
            };
            Ok(Loc::Dock { slot })
        }
        other => Err(invalid(&format!("unknown loc area: {other}"))),
    }
}

fn loc_to_json(loc: Loc) -> JsonValue {
    match loc {
        Loc::Home { page, col, row } => jobj(vec![
            ("area", "home".into()),
            ("page", page.into()),
            ("col", JsonValue::from(col as i64)),
            ("row", JsonValue::from(row as i64)),
        ]),
        Loc::Dock { slot } => jobj(vec![("area", "dock".into()), ("index", slot.into())]),
    }
}

fn req_loc(params: &JsonValue, key: &str, current_page: usize) -> Result<Loc, String> {
    let value = params
        .get(key)
        .ok_or_else(|| invalid(&format!("{key} is required")))?;
    loc_from_json(value, current_page)
}

fn req_folder_id(params: &JsonValue) -> Result<FolderId, String> {
    let n = params
        .get("folder_id")
        .and_then(JsonValue::as_i64)
        .ok_or_else(|| invalid("folder_id must be an integer"))?;
    u64::try_from(n)
        .map(FolderId)
        .map_err(|_| invalid("folder_id must be non-negative"))
}

/// Map a layout error onto the protocol error-code prefixes.
fn layout_err(error: LayoutError) -> String {
    use LayoutError::*;
    match &error {
        NoSuchPage(page) => not_found(&format!("no page {page}")),
        NoSuchDockSlot(slot) => not_found(&format!("no dock slot {slot}")),
        NoSuchFolder(id) => not_found(&format!("no folder {}", id.0)),
        NoSuchWidget(id) => not_found(&format!("no widget {id}")),
        NoSuchFolderItem { folder, index } => {
            not_found(&format!("folder {} has no item {index}", folder.0))
        }
        CellEmpty(_) => not_found("that cell is empty"),
        NotInFolder(app) => not_found(&format!("{} is not in that folder", app.component())),
        CellOccupied(_) => conflict("that cell is already occupied"),
        DuplicateInFolder(app) => {
            conflict(&format!("{} is already in that folder", app.component()))
        }
        DuplicateWidget(id) => conflict(&format!("widget {id} is already placed")),
        PageNotEmpty(page) => conflict(&format!("page {page} is not empty")),
        LastPage => conflict("cannot remove the last page"),
        CellCoveredByWidget(_) => conflict("that cell is covered by a widget"),
        WidgetOverlap { .. } => conflict("that rectangle overlaps a placement or widget"),
        PageFull(page) => conflict(&format!("page {page} is full")),
        SamePlacement(_) => conflict("both locations hold the same placement"),
        FolderIdExhausted => conflict("folder ids are exhausted"),
        other => invalid(&format!("{other:?}")),
    }
}

// ---------------------------------------------------------------------
// Observe result builders (with locked-profile redaction)
// ---------------------------------------------------------------------

fn is_locked(profile: ProfileId, locked_profiles: &[i32]) -> bool {
    locked_profiles.contains(&profile.0)
}

fn redacted_json() -> JsonValue {
    jobj(vec![("redacted", true.into())])
}

fn app_json(app: &AppId) -> JsonValue {
    jobj(vec![
        ("package", app.package.clone().into()),
        ("class", app.class.clone().into()),
        ("component", app.component().into()),
        ("profile", app.profile.0.into()),
    ])
}

fn app_json_redacted(app: &AppId, locked_profiles: &[i32]) -> JsonValue {
    if is_locked(app.profile, locked_profiles) {
        redacted_json()
    } else {
        app_json(app)
    }
}

fn placement_json(layout: &Layout, placement: &Placement, locked_profiles: &[i32]) -> JsonValue {
    match placement {
        Placement::App(app) => {
            if is_locked(app.profile, locked_profiles) {
                return redacted_json();
            }
            let mut pairs = vec![("kind".to_string(), JsonValue::from("app"))];
            if let JsonValue::Obj(fields) = app_json(app) {
                pairs.extend(fields);
            }
            JsonValue::Obj(pairs)
        }
        Placement::Shortcut(shortcut) => {
            if is_locked(shortcut.app.profile, locked_profiles) {
                return redacted_json();
            }
            let mut pairs = vec![("kind".to_string(), JsonValue::from("shortcut"))];
            if let JsonValue::Obj(fields) = app_json(&shortcut.app) {
                pairs.extend(fields);
            }
            pairs.push((
                "shortcut_id".to_string(),
                shortcut.shortcut_id.clone().into(),
            ));
            pairs.push(("label".to_string(), shortcut.label.clone().into()));
            JsonValue::Obj(pairs)
        }
        Placement::Folder(id) => match layout.folders.get(id) {
            Some(folder) => jobj(vec![
                ("kind", "folder".into()),
                ("folder_id", folder.id.0.into()),
                ("name", folder.name.clone().into()),
                (
                    "items",
                    JsonValue::Arr(
                        folder
                            .items
                            .iter()
                            .map(|app| app_json_redacted(app, locked_profiles))
                            .collect(),
                    ),
                ),
            ]),
            // A folder placement without a definition cannot
            // occur in a validated layout; redact rather than
            // leak or panic if it somehow does.
            None => redacted_json(),
        },
    }
}

fn widget_json(widget: &WidgetPlacement, locked_profiles: &[i32]) -> JsonValue {
    if is_locked(widget.profile, locked_profiles) {
        return redacted_json();
    }
    jobj(vec![
        ("app_widget_id", widget.app_widget_id.into()),
        ("provider_package", widget.provider_package.clone().into()),
        ("provider_class", widget.provider_class.clone().into()),
        ("provider_component", widget.provider_component().into()),
        ("profile", widget.profile.0.into()),
        ("page", widget.page.into()),
        ("col", JsonValue::from(widget.col as i64)),
        ("row", JsonValue::from(widget.row as i64)),
        ("span_cols", JsonValue::from(widget.span_cols as i64)),
        ("span_rows", JsonValue::from(widget.span_rows as i64)),
    ])
}

fn layout_json(layout: &Layout, locked_profiles: &[i32]) -> JsonValue {
    let pages: Vec<JsonValue> = layout
        .pages
        .iter()
        .enumerate()
        .map(|(index, page)| {
            let placements: Vec<JsonValue> = page
                .cells
                .iter()
                .map(|(&(col, row), placement)| {
                    jobj(vec![
                        ("col", JsonValue::from(col as i64)),
                        ("row", JsonValue::from(row as i64)),
                        (
                            "placement",
                            placement_json(layout, placement, locked_profiles),
                        ),
                    ])
                })
                .collect();
            let widgets: Vec<JsonValue> = layout
                .widgets
                .iter()
                .filter(|w| w.page == index)
                .map(|w| widget_json(w, locked_profiles))
                .collect();
            jobj(vec![
                ("index", index.into()),
                ("placements", JsonValue::Arr(placements)),
                ("widgets", JsonValue::Arr(widgets)),
            ])
        })
        .collect();
    let dock: Vec<JsonValue> = layout
        .dock
        .iter()
        .enumerate()
        .map(|(index, slot)| {
            jobj(vec![
                ("index", index.into()),
                (
                    "placement",
                    match slot {
                        Some(placement) => placement_json(layout, placement, locked_profiles),
                        None => JsonValue::Null,
                    },
                ),
            ])
        })
        .collect();
    jobj(vec![
        (
            "grid",
            jobj(vec![
                ("cols", JsonValue::from(layout.grid.cols as i64)),
                ("rows", JsonValue::from(layout.grid.rows as i64)),
                ("dock_slots", JsonValue::from(layout.grid.dock_slots as i64)),
            ]),
        ),
        ("page_count", layout.pages.len().into()),
        ("pages", JsonValue::Arr(pages)),
        ("dock", JsonValue::Arr(dock)),
    ])
}

fn settings_json(settings: &Settings, locked_profiles: &[i32]) -> JsonValue {
    let overrides: Vec<JsonValue> = settings
        .icon_overrides
        .iter()
        .filter(|(app, _)| !is_locked(app.profile, locked_profiles))
        .map(|(app, drawable)| {
            let mut pairs = match app_json(app) {
                JsonValue::Obj(fields) => fields,
                _ => Vec::new(),
            };
            pairs.push(("drawable".to_string(), drawable.clone().into()));
            JsonValue::Obj(pairs)
        })
        .collect();
    jobj(vec![
        (
            "drawer_sort",
            match settings.drawer_sort {
                crate::model::DrawerSort::Alphabetical => "alphabetical",
                crate::model::DrawerSort::ProfileThenAlphabetical => "profile_then_alphabetical",
            }
            .into(),
        ),
        ("show_home_labels", settings.show_home_labels.into()),
        ("show_drawer_labels", settings.show_drawer_labels.into()),
        ("icon_shape", settings.icon_shape.as_str().into()),
        ("themed_icons", settings.themed_icons.into()),
        ("badges_enabled", settings.badges_enabled.into()),
        ("badge_numbers", settings.badge_numbers.into()),
        (
            "icon_pack",
            match &settings.icon_pack {
                Some(pack) => pack.clone().into(),
                None => JsonValue::Null,
            },
        ),
        ("icon_overrides", JsonValue::Arr(overrides)),
        ("show_options_buttons", settings.show_options_buttons.into()),
    ])
}

fn gestures_json(gestures: &GestureConfig) -> JsonValue {
    jobj(vec![
        ("swipe_up", gestures.swipe_up.as_str().into()),
        ("swipe_down", gestures.swipe_down.as_str().into()),
        (
            "double_tap_empty",
            gestures.double_tap_empty.as_str().into(),
        ),
        (
            "long_press_empty",
            gestures.long_press_empty.as_str().into(),
        ),
        (
            "two_finger_swipe_up",
            gestures.two_finger_swipe_up.as_str().into(),
        ),
        (
            "two_finger_swipe_down",
            gestures.two_finger_swipe_down.as_str().into(),
        ),
        ("edge_swipe_left", gestures.edge_swipe_left.as_str().into()),
        (
            "edge_swipe_right",
            gestures.edge_swipe_right.as_str().into(),
        ),
    ])
}

fn cards_json(cards: &CardStore) -> JsonValue {
    JsonValue::Arr(cards.cards().iter().map(card_to_json).collect())
}

/// Does the placement at `loc` belong to (or contain) a locked
/// profile? Rearrange operations on such placements are refused:
/// the agent cannot even see them, so it must not move, remove or
/// folder them either.
fn placement_locked(layout: &Layout, loc: Loc, locked_profiles: &[i32]) -> bool {
    match layout.placement_at(loc) {
        Some(Placement::App(app)) => is_locked(app.profile, locked_profiles),
        Some(Placement::Shortcut(shortcut)) => is_locked(shortcut.app.profile, locked_profiles),
        Some(Placement::Folder(id)) => layout.folders.get(id).is_some_and(|folder| {
            folder
                .items
                .iter()
                .any(|app| is_locked(app.profile, locked_profiles))
        }),
        None => false,
    }
}

fn check_not_locked_placement(
    layout: &Layout,
    loc: Loc,
    locked_profiles: &[i32],
) -> Result<(), String> {
    if placement_locked(layout, loc, locked_profiles) {
        Err(forbidden("that placement belongs to a locked profile"))
    } else {
        Ok(())
    }
}

fn check_not_locked_widget(
    layout: &Layout,
    app_widget_id: i32,
    locked_profiles: &[i32],
) -> Result<(), String> {
    match layout.widget(app_widget_id) {
        Some(widget) if is_locked(widget.profile, locked_profiles) => {
            Err(forbidden("that widget belongs to a locked profile"))
        }
        _ => Ok(()),
    }
}

/// The app must be one the caller was shown. `apps` is already
/// filtered by the shell; the locked-profile check is defence in
/// depth in case it was not.
fn visible_app(
    params: &JsonValue,
    apps: &[AppEntry],
    locked_profiles: &[i32],
) -> Result<AppId, String> {
    let app = app_from_params(params)?;
    if is_locked(app.profile, locked_profiles) || !apps.iter().any(|entry| entry.app == app) {
        return Err(not_found(&format!(
            "app {} is not visible to the caller",
            app.component()
        )));
    }
    Ok(app)
}

// ---------------------------------------------------------------------
// Applying requests
// ---------------------------------------------------------------------

/// A side effect the shell must perform after a successful
/// request. Core never launches anything itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentEffect {
    Launch(AppId),
    OpenDrawer,
    GoHome,
    OpenSettings,
    /// Delete this widget host id with the platform
    /// (`AppWidgetHost.deleteAppWidgetId`); the layout entry is
    /// already removed.
    DeleteWidget(i32),
}

/// Pre-mutation snapshot for undo. Restoring is assigning these
/// back over the live state (and persisting). `description` is
/// for the undo affordance, e.g. "layout.move by com.example.agent".
#[derive(Clone, Debug, PartialEq)]
pub struct AgentUndo {
    pub layout: Layout,
    pub settings: Settings,
    pub gestures: GestureConfig,
    pub cards: CardStore,
    pub description: String,
}

/// The outcome of a successful [`apply_agent_request`].
#[derive(Clone, Debug, PartialEq)]
pub struct AgentOutcome {
    /// Method-specific result object for the response envelope.
    pub result: JsonValue,
    pub effect: Option<AgentEffect>,
    /// Whether live state actually changed (a no-op move or a
    /// settings.set with identical values reports `false`).
    pub mutated: bool,
    /// Snapshot from before the mutation, for mutating methods
    /// (present/rearrange). `None` for observe/launch/describe.
    pub undo: Option<AgentUndo>,
}

fn ok_result(extra: Vec<(&str, JsonValue)>) -> JsonValue {
    let mut pairs = vec![("ok".to_string(), JsonValue::Bool(true))];
    pairs.extend(extra.into_iter().map(|(k, v)| (k.to_string(), v)));
    JsonValue::Obj(pairs)
}

/// Apply one agent request to the live launcher state.
///
/// The shell is responsible for: authenticating the caller and
/// checking [`required_capability`] against its [`GrantStore`]
/// before calling; passing `apps` already filtered to what the
/// caller may see (private/locked profiles removed); persisting
/// when `outcome.mutated`; performing `outcome.effect`; and
/// writing an [`AuditLog`] entry either way. Everything else —
/// param validation, locked-profile redaction/refusal, atomicity,
/// undo snapshot — happens here.
///
/// `current_page` is the visible home page (used as the default
/// page in loc objects and reported by `launcher.observe`;
/// clamped into range). `screen` is a short shell-defined name
/// for the visible surface (`"home"`, `"drawer"`, ...), echoed
/// by `launcher.observe`. `now` is unix seconds, used for card
/// timestamps.
///
/// Mutating methods (present/rearrange) snapshot the prior state
/// into [`AgentOutcome::undo`] and are atomic: on `Err` the
/// passed-in state is exactly as it was. Errors carry a code
/// prefix: `invalid_params:`, `not_found:`, `conflict:`,
/// `forbidden:` or `unknown_method:`.
#[allow(clippy::too_many_arguments)]
pub fn apply_agent_request(
    req: &AgentRequest,
    layout: &mut Layout,
    settings: &mut Settings,
    gestures: &mut GestureConfig,
    cards: &mut CardStore,
    apps: &[AppEntry],
    now: i64,
    current_page: usize,
    screen: &str,
    locked_profiles: &[i32],
) -> Result<AgentOutcome, String> {
    let Some(spec) = method_spec(&req.method) else {
        return Err(format!("unknown_method: {}", req.method));
    };
    if screen.len() > 32 || screen.chars().any(|c| c.is_control()) {
        return Err(invalid("screen name is invalid"));
    }
    let current_page = current_page.min(layout.pages.len().saturating_sub(1));
    let mutating = matches!(
        spec.capability,
        Some(Capability::Present | Capability::Rearrange)
    );
    let snapshot = mutating.then(|| AgentUndo {
        layout: layout.clone(),
        settings: settings.clone(),
        gestures: *gestures,
        cards: cards.clone(),
        description: format!("{} by {}", req.method, req.caller),
    });

    let ctx = Ctx {
        req,
        apps,
        now,
        current_page,
        screen,
        locked_profiles,
    };
    match apply_inner(&ctx, layout, settings, gestures, cards) {
        Ok((result, effect)) => {
            let mutated = match &snapshot {
                Some(before) => {
                    before.layout != *layout
                        || before.settings != *settings
                        || before.gestures != *gestures
                        || before.cards != *cards
                }
                None => false,
            };
            Ok(AgentOutcome {
                result,
                effect,
                mutated,
                undo: snapshot,
            })
        }
        Err(error) => {
            // Atomicity: restore the pre-mutation snapshot so a
            // half-applied rearrange can never persist.
            if let Some(before) = snapshot {
                *layout = before.layout;
                *settings = before.settings;
                *gestures = before.gestures;
                *cards = before.cards;
            }
            Err(error)
        }
    }
}

struct Ctx<'a> {
    req: &'a AgentRequest,
    apps: &'a [AppEntry],
    now: i64,
    current_page: usize,
    screen: &'a str,
    locked_profiles: &'a [i32],
}

impl Ctx<'_> {
    fn params(&self) -> &JsonValue {
        &self.req.params
    }

    /// Observe/launch methods take no params; reject any so a
    /// caller cannot smuggle meaning past the schema.
    fn no_params(&self) -> Result<(), String> {
        check_keys(self.params(), &[], "params")
    }
}

fn apply_inner(
    ctx: &Ctx,
    layout: &mut Layout,
    settings: &mut Settings,
    gestures: &mut GestureConfig,
    cards: &mut CardStore,
) -> Result<(JsonValue, Option<AgentEffect>), String> {
    let params = ctx.params();
    let locked = ctx.locked_profiles;
    match ctx.req.method.as_str() {
        // ---- discovery / observe ----
        "agent.describe" => {
            ctx.no_params()?;
            Ok((describe_json(), None))
        }
        "launcher.observe" => {
            ctx.no_params()?;
            Ok((
                jobj(vec![
                    ("protocol", "rustyhome-agent".into()),
                    ("version", JsonValue::from(AGENT_PROTOCOL_VERSION as i64)),
                    (
                        "screen",
                        if ctx.screen.is_empty() {
                            "unknown"
                        } else {
                            ctx.screen
                        }
                        .into(),
                    ),
                    ("current_page", ctx.current_page.into()),
                    ("page_count", layout.pages.len().into()),
                    ("layout", layout_json(layout, locked)),
                    ("settings", settings_json(settings, locked)),
                    ("gestures", gestures_json(gestures)),
                    ("cards", cards_json(cards)),
                    (
                        "app_count",
                        ctx.apps
                            .iter()
                            .filter(|e| !is_locked(e.app.profile, locked))
                            .count()
                            .into(),
                    ),
                ]),
                None,
            ))
        }
        "apps.list" => {
            ctx.no_params()?;
            let apps: Vec<JsonValue> = ctx
                .apps
                .iter()
                .filter(|entry| !is_locked(entry.app.profile, locked))
                .map(|entry| {
                    let mut pairs = vec![("label".to_string(), entry.label.clone().into())];
                    if let JsonValue::Obj(fields) = app_json(&entry.app) {
                        pairs.extend(fields);
                    }
                    JsonValue::Obj(pairs)
                })
                .collect();
            let count = apps.len();
            Ok((
                jobj(vec![
                    ("apps", JsonValue::Arr(apps)),
                    ("count", count.into()),
                ]),
                None,
            ))
        }
        "layout.get" => {
            ctx.no_params()?;
            Ok((layout_json(layout, locked), None))
        }
        "settings.get" => {
            ctx.no_params()?;
            Ok((settings_json(settings, locked), None))
        }
        "gestures.get" => {
            ctx.no_params()?;
            Ok((gestures_json(gestures), None))
        }
        "widgets.list" => {
            ctx.no_params()?;
            let widgets: Vec<JsonValue> = layout
                .widgets
                .iter()
                .map(|w| widget_json(w, locked))
                .collect();
            let count = widgets.len();
            Ok((
                jobj(vec![
                    ("widgets", JsonValue::Arr(widgets)),
                    ("count", count.into()),
                ]),
                None,
            ))
        }
        "card.list" => {
            ctx.no_params()?;
            Ok((jobj(vec![("cards", cards_json(cards))]), None))
        }

        // ---- present ----
        "card.upsert" => {
            let card = card_from_json(params, &ctx.req.caller, ctx.now)?;
            // A button may only launch an app the caller was
            // shown, same rule as apps.launch. (The shell still
            // re-validates at tap time; the app may be locked or
            // uninstalled after the card is presented.)
            for component in &card.components {
                if let CardComponent::Button {
                    action: CardAction::Launch(app),
                    ..
                } = component
                {
                    if is_locked(app.profile, locked)
                        || !ctx.apps.iter().any(|entry| entry.app == *app)
                    {
                        return Err(not_found(&format!(
                            "app {} is not visible to the caller",
                            app.component()
                        )));
                    }
                }
            }
            let replaced = cards.upsert(card.clone())?;
            Ok((
                ok_result(vec![
                    ("replaced", replaced.into()),
                    ("card", card_to_json(&card)),
                ]),
                None,
            ))
        }
        "card.remove" => {
            check_keys(params, &["id"], "params")?;
            let id = req_string(params, "id")?;
            if !valid_id(id) {
                return Err(invalid("card id must be 1-64 chars of [A-Za-z0-9._:-]"));
            }
            let removed = cards.remove(id, &ctx.req.caller)?;
            Ok((ok_result(vec![("id", removed.id.into())]), None))
        }

        // ---- rearrange: layout ----
        "layout.move" => {
            check_keys(params, &["from", "to"], "params")?;
            let from = req_loc(params, "from", ctx.current_page)?;
            let to = req_loc(params, "to", ctx.current_page)?;
            check_not_locked_placement(layout, from, locked)?;
            check_not_locked_placement(layout, to, locked)?;
            let outcome = layout
                .move_placement_to_cell(from, to)
                .map_err(layout_err)?;
            Ok((
                ok_result(vec![
                    ("from", loc_to_json(from)),
                    ("to", loc_to_json(to)),
                    (
                        "outcome",
                        match outcome {
                            crate::model::CellMoveOutcome::Moved => "moved",
                            crate::model::CellMoveOutcome::Swapped => "swapped",
                            crate::model::CellMoveOutcome::Unchanged => "unchanged",
                        }
                        .into(),
                    ),
                ]),
                None,
            ))
        }
        "layout.place_app" => {
            check_keys(params, &["package", "class", "profile", "loc"], "params")?;
            let app = visible_app(params, ctx.apps, locked)?;
            let loc = match params.get("loc") {
                Some(value) => {
                    let loc = loc_from_json(value, ctx.current_page)?;
                    layout.place_app(loc, app).map_err(layout_err)?;
                    loc
                }
                None => {
                    // First free cell; place_app_first_free adds a
                    // page when every page is full, so check the
                    // page cap before letting it grow the layout.
                    let has_free =
                        (0..layout.pages.len()).any(|page| layout.first_free_cell(page).is_some());
                    if !has_free && layout.pages.len() >= MAX_AGENT_PAGES {
                        return Err(conflict(&format!(
                            "page limit of {MAX_AGENT_PAGES} reached"
                        )));
                    }
                    layout.place_app_first_free(app)
                }
            };
            Ok((ok_result(vec![("loc", loc_to_json(loc))]), None))
        }
        "layout.remove" => {
            check_keys(params, &["loc"], "params")?;
            let loc = req_loc(params, "loc", ctx.current_page)?;
            check_not_locked_placement(layout, loc, locked)?;
            // Describe the placement before removing it: removing
            // a folder deletes its definition, after which it
            // could no longer be described.
            let Some(existing) = layout.placement_at(loc).cloned() else {
                // Distinguish empty cell from out-of-range loc.
                layout.remove_at(loc).map_err(layout_err)?;
                return Err(not_found("that cell is empty"));
            };
            let removed_json = placement_json(layout, &existing, locked);
            layout.remove_at(loc).map_err(layout_err)?;
            Ok((
                ok_result(vec![("loc", loc_to_json(loc)), ("removed", removed_json)]),
                None,
            ))
        }
        "folder.create" => {
            check_keys(params, &["loc", "other", "other_loc", "name"], "params")?;
            let loc = req_loc(params, "loc", ctx.current_page)?;
            let name = match opt_string(params, "name")? {
                Some(name) => name.to_string(),
                None => "Folder".to_string(),
            };
            check_not_locked_placement(layout, loc, locked)?;
            let other = match params.get("other").or_else(|| params.get("other_loc")) {
                Some(value) => Some(loc_from_json(value, ctx.current_page)?),
                None => None,
            };
            let folder_id = match other {
                Some(other) => {
                    check_not_locked_placement(layout, other, locked)?;
                    layout
                        .create_folder(loc, other, &name)
                        .map_err(layout_err)?
                }
                None => create_single_item_folder(layout, loc, &name)?,
            };
            Ok((
                ok_result(vec![
                    ("folder_id", folder_id.0.into()),
                    ("loc", loc_to_json(loc)),
                ]),
                None,
            ))
        }
        "folder.rename" => {
            check_keys(params, &["folder_id", "name"], "params")?;
            let folder_id = req_folder_id(params)?;
            let name = req_string(params, "name")?;
            layout.folder_rename(folder_id, name).map_err(layout_err)?;
            Ok((
                ok_result(vec![
                    ("folder_id", folder_id.0.into()),
                    (
                        "name",
                        layout
                            .folders
                            .get(&folder_id)
                            .map(|f| f.name.clone())
                            .unwrap_or_default()
                            .into(),
                    ),
                ]),
                None,
            ))
        }
        "folder.add" => {
            check_keys(
                params,
                &["folder_id", "package", "class", "profile"],
                "params",
            )?;
            let folder_id = req_folder_id(params)?;
            let app = visible_app(params, ctx.apps, locked)?;
            layout.folder_add(folder_id, app).map_err(layout_err)?;
            Ok((ok_result(vec![("folder_id", folder_id.0.into())]), None))
        }
        "folder.remove_item" => {
            check_keys(params, &["folder_id", "index"], "params")?;
            let folder_id = req_folder_id(params)?;
            let index = req_usize(params, "index")?;
            let app = {
                let folder = layout
                    .folders
                    .get(&folder_id)
                    .ok_or_else(|| not_found(&format!("no folder {}", folder_id.0)))?;
                folder.items.get(index).cloned().ok_or_else(|| {
                    not_found(&format!("folder {} has no item {index}", folder_id.0))
                })?
            };
            if is_locked(app.profile, locked) {
                return Err(forbidden("that folder item belongs to a locked profile"));
            }
            let extract = layout
                .folder_remove_to_home(folder_id, &app, Some(ctx.current_page))
                .map_err(layout_err)?;
            Ok((
                ok_result(vec![
                    ("folder_id", folder_id.0.into()),
                    ("loc", loc_to_json(extract.loc)),
                    (
                        "folder_after",
                        match extract.folder_after {
                            FolderAfterRemove::Kept => "kept",
                            FolderAfterRemove::DissolvedToApp => "dissolved",
                            FolderAfterRemove::Removed => "removed",
                        }
                        .into(),
                    ),
                ]),
                None,
            ))
        }
        "page.add" => {
            ctx.no_params()?;
            if layout.pages.len() >= MAX_AGENT_PAGES {
                return Err(conflict(&format!(
                    "page limit of {MAX_AGENT_PAGES} reached"
                )));
            }
            let page = layout.add_page();
            Ok((
                ok_result(vec![
                    ("page", page.into()),
                    ("page_count", layout.pages.len().into()),
                ]),
                None,
            ))
        }
        "page.remove" => {
            check_keys(params, &["page"], "params")?;
            let page = req_usize(params, "page")?;
            layout.remove_page(page).map_err(layout_err)?;
            Ok((
                ok_result(vec![
                    ("page", page.into()),
                    ("page_count", layout.pages.len().into()),
                ]),
                None,
            ))
        }
        "widget.move" => {
            check_keys(params, &["app_widget_id", "page", "col", "row"], "params")?;
            let app_widget_id = req_i32(params, "app_widget_id")?;
            check_not_locked_widget(layout, app_widget_id, locked)?;
            layout
                .move_widget(
                    app_widget_id,
                    req_usize(params, "page")?,
                    req_u8(params, "col")?,
                    req_u8(params, "row")?,
                )
                .map_err(layout_err)?;
            Ok((
                ok_result(vec![("app_widget_id", app_widget_id.into())]),
                None,
            ))
        }
        "widget.resize" => {
            check_keys(
                params,
                &["app_widget_id", "span_cols", "span_rows"],
                "params",
            )?;
            let app_widget_id = req_i32(params, "app_widget_id")?;
            check_not_locked_widget(layout, app_widget_id, locked)?;
            layout
                .resize_widget(
                    app_widget_id,
                    req_u8(params, "span_cols")?,
                    req_u8(params, "span_rows")?,
                )
                .map_err(layout_err)?;
            Ok((
                ok_result(vec![("app_widget_id", app_widget_id.into())]),
                None,
            ))
        }
        "widget.remove" => {
            check_keys(params, &["app_widget_id"], "params")?;
            let app_widget_id = req_i32(params, "app_widget_id")?;
            check_not_locked_widget(layout, app_widget_id, locked)?;
            if layout.remove_widget(app_widget_id).is_none() {
                return Err(not_found(&format!("no widget {app_widget_id}")));
            }
            Ok((
                ok_result(vec![("app_widget_id", app_widget_id.into())]),
                Some(AgentEffect::DeleteWidget(app_widget_id)),
            ))
        }

        // ---- rearrange: settings / gestures ----
        "settings.set" => {
            check_keys(
                params,
                &[
                    "show_home_labels",
                    "show_drawer_labels",
                    "themed_icons",
                    "badge_numbers",
                    "show_options_buttons",
                    "icon_shape",
                ],
                "params",
            )?;
            let mut changed_any = false;
            for (key, slot) in [
                ("show_home_labels", &mut settings.show_home_labels),
                ("show_drawer_labels", &mut settings.show_drawer_labels),
                ("themed_icons", &mut settings.themed_icons),
                ("badge_numbers", &mut settings.badge_numbers),
                ("show_options_buttons", &mut settings.show_options_buttons),
            ] {
                if let Some(value) = params.get(key) {
                    *slot = value
                        .as_bool()
                        .ok_or_else(|| invalid(&format!("{key} must be a boolean")))?;
                    changed_any = true;
                }
            }
            if let Some(value) = params.get("icon_shape") {
                let name = value
                    .as_str()
                    .ok_or_else(|| invalid("icon_shape must be a string"))?;
                settings.icon_shape = IconShape::parse(name).ok_or_else(|| {
                    invalid(
                        "icon_shape must be one of circle, rounded_square, squircle, square, teardrop",
                    )
                })?;
                changed_any = true;
            }
            if !changed_any {
                return Err(invalid("settings.set requires at least one field"));
            }
            Ok((
                ok_result(vec![("settings", settings_json(settings, locked))]),
                None,
            ))
        }
        "gestures.set" => {
            check_keys(
                params,
                &[
                    "swipe_up",
                    "swipe_down",
                    "double_tap_empty",
                    "long_press_empty",
                    "two_finger_swipe_up",
                    "two_finger_swipe_down",
                    "edge_swipe_left",
                    "edge_swipe_right",
                ],
                "params",
            )?;
            let mut changed_any = false;
            for (key, slot) in [
                ("swipe_up", &mut gestures.swipe_up),
                ("swipe_down", &mut gestures.swipe_down),
                ("double_tap_empty", &mut gestures.double_tap_empty),
                ("long_press_empty", &mut gestures.long_press_empty),
                ("two_finger_swipe_up", &mut gestures.two_finger_swipe_up),
                ("two_finger_swipe_down", &mut gestures.two_finger_swipe_down),
                ("edge_swipe_left", &mut gestures.edge_swipe_left),
                ("edge_swipe_right", &mut gestures.edge_swipe_right),
            ] {
                if let Some(value) = params.get(key) {
                    let name = value
                        .as_str()
                        .ok_or_else(|| invalid(&format!("{key} must be a string")))?;
                    *slot = GestureAction::parse(name).ok_or_else(|| {
                        invalid(&format!(
                            "{key} must be one of none, drawer, notifications, settings, home-options, widgets, next-page, previous-page, quick-access, search, torch, camera, calculator, sleep"
                        ))
                    })?;
                    changed_any = true;
                }
            }
            if !changed_any {
                return Err(invalid("gestures.set requires at least one field"));
            }
            Ok((ok_result(vec![("gestures", gestures_json(gestures))]), None))
        }

        // ---- launch ----
        "apps.launch" => {
            check_keys(params, &["package", "class", "profile"], "params")?;
            let app = visible_app(params, ctx.apps, locked)?;
            let mut pairs = vec![
                ("ok".to_string(), JsonValue::Bool(true)),
                ("effect".to_string(), JsonValue::from("launch")),
            ];
            if let JsonValue::Obj(fields) = app_json(&app) {
                pairs.extend(fields);
            }
            Ok((JsonValue::Obj(pairs), Some(AgentEffect::Launch(app))))
        }
        "apps.open_drawer" => {
            ctx.no_params()?;
            Ok((
                ok_result(vec![("effect", "open_drawer".into())]),
                Some(AgentEffect::OpenDrawer),
            ))
        }
        "launcher.home" => {
            ctx.no_params()?;
            Ok((
                ok_result(vec![("effect", "go_home".into())]),
                Some(AgentEffect::GoHome),
            ))
        }
        "launcher.open_settings" => {
            ctx.no_params()?;
            Ok((
                ok_result(vec![("effect", "open_settings".into())]),
                Some(AgentEffect::OpenSettings),
            ))
        }

        // method_spec() already gated this; keep the match total
        // without panicking if the table and dispatch ever drift.
        other => Err(format!("unknown_method: {other}")),
    }
}

/// `folder.create` without `other`: wrap the single app at `loc`
/// in a new one-item folder at the same cell. (The model's
/// `create_folder` needs two placements; a one-item folder is a
/// valid layout state — it is what `folder.add` then grows.)
fn create_single_item_folder(
    layout: &mut Layout,
    loc: Loc,
    name: &str,
) -> Result<FolderId, String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 64 || name.chars().any(|c| c.is_control()) {
        return Err(invalid(
            "folder name must be 1-64 chars, no control characters",
        ));
    }
    let app = match layout.placement_at(loc) {
        Some(Placement::App(app)) => app.clone(),
        Some(Placement::Folder(_)) => return Err(conflict("that cell already holds a folder")),
        Some(Placement::Shortcut(_)) => {
            return Err(conflict("a pinned shortcut cannot be foldered"))
        }
        None => return Err(not_found("that cell is empty")),
    };
    if layout.next_folder_id == 0 || layout.next_folder_id >= i64::MAX as u64 {
        return Err(conflict("folder ids are exhausted"));
    }
    let id = FolderId(layout.next_folder_id);
    layout.next_folder_id += 1;
    layout.folders.insert(
        id,
        crate::model::Folder {
            id,
            name: name.to_string(),
            items: vec![app],
        },
    );
    // Replace the app placement with the folder at the same cell.
    // remove_at would also delete a folder definition at loc, but
    // loc holds the app, and the new definition is keyed by the
    // fresh id, so it is safe; place() then cannot fail on
    // occupancy. Any error still rolls back via the caller's
    // snapshot.
    layout.remove_at(loc).map_err(layout_err)?;
    layout
        .place(loc, Placement::Folder(id))
        .map_err(layout_err)?;
    Ok(id)
}
