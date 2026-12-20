//! Layout persistence: versioned JSON, atomic writes, backup fallback,
//! export/import envelope, aliases/frequency local files, undo.
//!
//! Local layout format v2 (canonical JSON, one file in `filesDir`,
//! never backed up to cloud — see D5 in docs/PLAN.md):
//!
//! ```json
//! {"format":"rustyhome-layout","version":2,
//!  "grid":{"cols":4,"rows":5,"dock":4},
//!  "pages":[[{"col":0,"row":0,"app":{"package":"…","class":"…","profile":0}},
//!            {"col":1,"row":0,"folder":1},
//!            {"col":2,"row":0,"shortcut":{"app":{…},"shortcut_id":"…",
//!                                          "label":"…"}}]],
//!  "dock":[null,{"app":{…}}],
//!  "folders":[{"id":1,"name":"Tools","items":[{"package":"…",…}]}],
//!  "widgets":[{"app_widget_id":7,"provider_package":"…",
//!              "provider_class":"…","profile":0,"page":0,"col":0,
//!              "row":1,"span_cols":4,"span_rows":2}],
//!  "next_folder_id":2,
//!  "settings":{"drawer_sort":"alphabetical","show_home_labels":true,
//!              "show_drawer_labels":true,"icon_shape":"circle",
//!              "themed_icons":false,"badges_enabled":false,
//!              "badge_numbers":true,"icon_pack":null,
//!              "icon_overrides":[{"app":{…},"drawable":"…"}]}}
//! ```
//!
//! Version 1 layout files still decode with new fields defaulted;
//! encoding always writes v2. The local file keeps `app_widget_id`s
//! because it never leaves the device and the host needs them.
//!
//! Export envelope v3 (`rustyhome-export`, SAF file the user moves):
//! manifest + the same layout object + user aliases, with two
//! deliberate differences — widgets carry provider/profile/page/
//! cell/span only, **never `app_widget_id`** (host ids are not
//! portable; import re-binds via [`ExportedWidget::bind`]), and
//! profiles the shell marks excluded (Private Space unless the user
//! explicitly opts in) are filtered out of placements, folders,
//! widgets, aliases and icon overrides ([`ExportOptions`],
//! [`preview_export`]). Frequency/search history, badge counts, logs
//! and diagnostics are never exported; the decoder rejects those
//! keys if a hostile file contains them. Envelope v1/v2 files still
//! decode (their widget ids are stripped, never trusted), but v3
//! files are refused by older builds rather than half-imported.
//!
//! Hostile-input rules: input size is capped ([`MAX_IMPORT_BYTES`]
//! — the shell must also cap the SAF stream at that many bytes
//! before allocating), JSON node/object/array/string sizes are
//! capped, duplicate object keys and non-canonical numbers are
//! rejected, a higher `version` is refused rather than guessed at,
//! envelope/layout versions must be consistent, and the decoded
//! layout must pass [`Layout::validate`] plus widget-spec geometry
//! checks. Unknown fields are otherwise ignored (forward-compatible
//! within a version). A failed import changes nothing: the shell
//! calls [`prepare_import`] (full validation + undo snapshot of the
//! current state) before mutating anything.
//!
//! Gesture settings travel in the envelope as an optional
//! top-level `gestures` object (v3 only, no version bump: older
//! builds ignore the unknown field and import the rest, older
//! exports without it import with `gestures: None` and must leave
//! the current gestures untouched). The shell opts in by putting
//! its [`GestureConfig`] in [`ExportOptions::gestures`]; there is
//! no default-filled fabrication when it does not. The import undo
//! snapshot can likewise carry the pre-import gestures
//! ([`ImportUndoSnapshot::capture_with_gestures`]).
//!
//! The pending widget-rebind queue is a separate local file
//! ([`WidgetRebindQueue`], `rustyhome-widget-rebind` v1) so a
//! restart no longer drops widgets awaiting restore. It holds
//! portable specs only — never `app_widget_id`s — and is
//! local-only like the undo snapshot: never exported or shared.
//!
//! Aliases and frequency counts are separate local files
//! ([`encode_aliases`], [`encode_frequency`]) so the layout format
//! does not churn for search extras. Frequency encoding returns
//! `None` while the opt-in is off: the shell deletes the file, so
//! off means no launch history exists on disk.
//!
//! Writes are tmp-file + fsync + rename + directory fsync; the
//! previous layout file is kept as `.bak` and load falls back to it.

use crate::gestures::{GestureAction, GestureConfig};
use crate::model::{
    AppId, DrawerSort, Folder, FolderId, GridSpec, IconShape, Layout, LayoutError, Page, Placement,
    ProfileId, Settings, ShortcutPlacement, WidgetPlacement,
};
use crate::search::{AliasStore, FrequencyStore, MAX_ALIAS_APPS};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const LAYOUT_FORMAT: &str = "rustyhome-layout";
pub const EXPORT_FORMAT: &str = "rustyhome-export";
pub const ALIASES_FORMAT: &str = "rustyhome-aliases";
pub const FREQUENCY_FORMAT: &str = "rustyhome-frequency";
pub const USAGE_FORMAT: &str = "rustyhome-usage";
/// Cap on local usage entries (last-launched per app).
pub const MAX_USAGE_ENTRIES: usize = 2048;
pub const UNDO_FORMAT: &str = "rustyhome-import-undo";
pub const REBIND_FORMAT: &str = "rustyhome-widget-rebind";
/// Widget-rebind queue file version written by this build. A
/// higher version is refused rather than guessed at; the shell
/// then drops the queue (layout untouched) instead of prompting
/// for widgets it cannot describe.
pub const REBIND_FORMAT_VERSION: i64 = 1;
/// Cap on pending rebind specs, same bound as widgets in a layout.
pub const MAX_REBIND_SPECS: usize = MAX_WIDGETS;
/// Local layout format version written by this build.
pub const FORMAT_VERSION: i64 = 2;
/// Export envelope version written by this build. Bumped to 3 when
/// `app_widget_id` was removed from exports and aliases were added,
/// so older builds refuse the file instead of half-importing it.
pub const EXPORT_FORMAT_VERSION: i64 = 3;
/// Oldest format version this build can still read.
const MIN_FORMAT_VERSION: i64 = 1;
/// Hard cap on any import/layout/aliases/frequency/undo input. The
/// shell must enforce this while reading the SAF stream (read at
/// most this + 1 bytes), not just rely on the decoder.
pub const MAX_IMPORT_BYTES: usize = 4 * 1024 * 1024;
/// Hard cap on an export this build will produce.
pub const MAX_EXPORT_BYTES: usize = MAX_IMPORT_BYTES;
const MAX_INPUT_BYTES: usize = MAX_IMPORT_BYTES;
const MAX_PAGES: usize = 64;
const MAX_FOLDERS: usize = 1024;
const MAX_FOLDER_ITEMS: usize = 256;
const MAX_WIDGETS: usize = 1024;
const MAX_ICON_OVERRIDES: usize = 1024;
/// Parser allocation guards: a 4 MiB file of `[0,0,0,…]` must not
/// become millions of heap nodes.
const MAX_JSON_NODES: usize = 200_000;
const MAX_OBJECT_PAIRS: usize = 1024;
/// Sanity bound for manifest/snapshot timestamps (2100-01-01 UTC).
pub const MAX_TIMESTAMP_UNIX: i64 = 4_102_444_800;
/// Keys that must never appear in an export envelope: their presence
/// means the file claims to carry history/diagnostics this app does
/// not export, so it is refused rather than silently imported.
const FORBIDDEN_EXPORT_KEYS: &[&str] = &[
    "frequency",
    "frequency_history",
    "launch_counts",
    "search_history",
    "badge_counts",
    "notifications",
    "notification_data",
    "logs",
    "diagnostics",
];
/// The exclusions list written into every v3 manifest.
// Deliberately spelled so an export file contains none of the
// forbidden key strings even as substrings: a grep audit for
// `app_widget_id` / `frequency` / `badge_counts` over an export
// must come back empty.
const EXPORT_EXCLUSIONS: &[&str] = &[
    "badge_data",
    "diagnostic_data",
    "launch_history",
    "log_data",
    "search_data",
    "widget_host_ids",
];

#[derive(Debug)]
pub enum PersistError {
    Io(std::io::Error),
    Parse(String),
    WrongFormat(String),
    UnsupportedVersion(i64),
    Invalid(String),
}

impl fmt::Display for PersistError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PersistError::Io(e) => write!(f, "io: {e}"),
            PersistError::Parse(m) => write!(f, "parse: {m}"),
            PersistError::WrongFormat(m) => write!(f, "wrong format: {m}"),
            PersistError::UnsupportedVersion(v) => write!(f, "unsupported format version {v}"),
            PersistError::Invalid(m) => write!(f, "invalid layout: {m}"),
        }
    }
}
impl std::error::Error for PersistError {}
impl From<std::io::Error> for PersistError {
    fn from(e: std::io::Error) -> Self {
        PersistError::Io(e)
    }
}

type Result<T> = std::result::Result<T, PersistError>;

// ---------- minimal JSON ----------

#[derive(Clone, Debug, PartialEq)]
enum Json {
    Null,
    Bool(bool),
    Int(i64),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

impl Json {
    fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Obj(pairs) => pairs.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    fn as_obj(&self) -> Result<&Vec<(String, Json)>> {
        match self {
            Json::Obj(pairs) => Ok(pairs),
            _ => Err(PersistError::Parse("expected object".into())),
        }
    }
    fn as_arr(&self) -> Result<&Vec<Json>> {
        match self {
            Json::Arr(items) => Ok(items),
            _ => Err(PersistError::Parse("expected array".into())),
        }
    }
    fn as_str(&self) -> Result<&str> {
        match self {
            Json::Str(s) => Ok(s),
            _ => Err(PersistError::Parse("expected string".into())),
        }
    }
    fn as_int(&self) -> Result<i64> {
        match self {
            Json::Int(n) => Ok(*n),
            _ => Err(PersistError::Parse("expected integer".into())),
        }
    }
    fn as_bool(&self) -> Result<bool> {
        match self {
            Json::Bool(b) => Ok(*b),
            _ => Err(PersistError::Parse("expected boolean".into())),
        }
    }
    fn write(&self, out: &mut String) {
        match self {
            Json::Null => out.push_str("null"),
            Json::Bool(true) => out.push_str("true"),
            Json::Bool(false) => out.push_str("false"),
            Json::Int(n) => out.push_str(&n.to_string()),
            Json::Str(s) => write_json_string(s, out),
            Json::Arr(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    item.write(out);
                }
                out.push(']');
            }
            Json::Obj(pairs) => {
                out.push('{');
                for (i, (key, value)) in pairs.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write_json_string(key, out);
                    out.push(':');
                    value.write(out);
                }
                out.push('}');
            }
        }
    }
}

fn write_json_string(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
    nodes: usize,
}

impl<'a> Parser<'a> {
    fn parse(input: &'a str) -> Result<Json> {
        if input.len() > MAX_INPUT_BYTES {
            return Err(PersistError::Parse("input too large".into()));
        }
        let mut parser = Parser {
            bytes: input.as_bytes(),
            pos: 0,
            nodes: 0,
        };
        let value = parser.value(0)?;
        parser.skip_ws();
        if parser.pos != parser.bytes.len() {
            return Err(PersistError::Parse("trailing data".into()));
        }
        Ok(value)
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len()
            && matches!(self.bytes[self.pos], b' ' | b'\t' | b'\n' | b'\r')
        {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Result<u8> {
        self.skip_ws();
        self.bytes
            .get(self.pos)
            .copied()
            .ok_or_else(|| PersistError::Parse("unexpected end".into()))
    }

    fn expect(&mut self, byte: u8) -> Result<()> {
        if self.peek()? == byte {
            self.pos += 1;
            Ok(())
        } else {
            Err(PersistError::Parse(format!(
                "expected {:?} at {}",
                byte as char, self.pos
            )))
        }
    }

    fn value(&mut self, depth: usize) -> Result<Json> {
        if depth > 64 {
            return Err(PersistError::Parse("nesting too deep".into()));
        }
        self.nodes += 1;
        if self.nodes > MAX_JSON_NODES {
            return Err(PersistError::Parse("too many values".into()));
        }
        match self.peek()? {
            b'{' => {
                self.pos += 1;
                let mut pairs = Vec::new();
                if self.peek()? == b'}' {
                    self.pos += 1;
                    return Ok(Json::Obj(pairs));
                }
                loop {
                    let key = match self.value(depth + 1)? {
                        Json::Str(s) => s,
                        _ => return Err(PersistError::Parse("object key must be string".into())),
                    };
                    self.expect(b':')?;
                    let value = self.value(depth + 1)?;
                    // Duplicate keys are ambiguous (different parsers
                    // pick different winners): refuse the file rather
                    // than guess which `version`/`layout` was meant.
                    if pairs.iter().any(|(k, _)| *k == key) {
                        return Err(PersistError::Parse(format!("duplicate key {key:?}")));
                    }
                    pairs.push((key, value));
                    if pairs.len() > MAX_OBJECT_PAIRS {
                        return Err(PersistError::Parse("object too large".into()));
                    }
                    match self.peek()? {
                        b',' => self.pos += 1,
                        b'}' => {
                            self.pos += 1;
                            return Ok(Json::Obj(pairs));
                        }
                        _ => return Err(PersistError::Parse("expected , or }".into())),
                    }
                }
            }
            b'[' => {
                self.pos += 1;
                let mut items = Vec::new();
                if self.peek()? == b']' {
                    self.pos += 1;
                    return Ok(Json::Arr(items));
                }
                loop {
                    items.push(self.value(depth + 1)?);
                    if items.len() > 100_000 {
                        return Err(PersistError::Parse("array too large".into()));
                    }
                    match self.peek()? {
                        b',' => self.pos += 1,
                        b']' => {
                            self.pos += 1;
                            return Ok(Json::Arr(items));
                        }
                        _ => return Err(PersistError::Parse("expected , or ]".into())),
                    }
                }
            }
            b'"' => Ok(Json::Str(self.string()?)),
            b't' => self.literal("true", Json::Bool(true)),
            b'f' => self.literal("false", Json::Bool(false)),
            b'n' => self.literal("null", Json::Null),
            b'-' | b'0'..=b'9' => self.number(),
            other => Err(PersistError::Parse(format!(
                "unexpected {:?} at {}",
                other as char, self.pos
            ))),
        }
    }

    fn literal(&mut self, text: &str, value: Json) -> Result<Json> {
        if self.bytes[self.pos..].starts_with(text.as_bytes()) {
            self.pos += text.len();
            Ok(value)
        } else {
            Err(PersistError::Parse("bad literal".into()))
        }
    }

    fn number(&mut self) -> Result<Json> {
        let start = self.pos;
        if self.bytes.get(self.pos) == Some(&b'-') {
            self.pos += 1;
        }
        // Canonical JSON integers only: a digit is required, and a
        // leading zero must stand alone (`01` is not a number here).
        match self.bytes.get(self.pos) {
            Some(b'0') => {
                self.pos += 1;
                if self.bytes.get(self.pos).is_some_and(|b| b.is_ascii_digit()) {
                    return Err(PersistError::Parse("leading zero".into()));
                }
            }
            Some(b'1'..=b'9') => {
                while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                    self.pos += 1;
                }
            }
            _ => return Err(PersistError::Parse("bad number".into())),
        }
        // The layout format has no floats; refuse them rather than
        // silently truncating someone else's file.
        if matches!(self.bytes.get(self.pos), Some(b'.' | b'e' | b'E')) {
            return Err(PersistError::Parse("non-integer number".into()));
        }
        let text = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| PersistError::Parse("bad number".into()))?;
        text.parse::<i64>()
            .map(Json::Int)
            .map_err(|_| PersistError::Parse("bad number".into()))
    }

    fn string(&mut self) -> Result<String> {
        self.expect(b'"')?;
        let mut out = String::new();
        loop {
            let byte = *self
                .bytes
                .get(self.pos)
                .ok_or_else(|| PersistError::Parse("unterminated string".into()))?;
            match byte {
                b'"' => {
                    self.pos += 1;
                    return Ok(out);
                }
                b'\\' => {
                    self.pos += 1;
                    let esc = *self
                        .bytes
                        .get(self.pos)
                        .ok_or_else(|| PersistError::Parse("bad escape".into()))?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let cp = self.hex4()?;
                            if (0xD800..0xDC00).contains(&cp) {
                                // High surrogate: expect \uXXXX low half.
                                if self.bytes[self.pos..].starts_with(b"\\u") {
                                    self.pos += 2;
                                    let low = self.hex4()?;
                                    if !(0xDC00..0xE000).contains(&low) {
                                        return Err(PersistError::Parse(
                                            "bad surrogate pair".into(),
                                        ));
                                    }
                                    let combined = 0x10000 + ((cp - 0xD800) << 10) + (low - 0xDC00);
                                    out.push(char::from_u32(combined).ok_or_else(|| {
                                        PersistError::Parse("bad surrogate".into())
                                    })?);
                                } else {
                                    return Err(PersistError::Parse("lone surrogate".into()));
                                }
                            } else {
                                out.push(
                                    char::from_u32(cp).ok_or_else(|| {
                                        PersistError::Parse("bad \\u escape".into())
                                    })?,
                                );
                            }
                        }
                        _ => return Err(PersistError::Parse("bad escape".into())),
                    }
                }
                _ if byte < 0x80 => {
                    if byte < 0x20 {
                        return Err(PersistError::Parse("control char in string".into()));
                    }
                    // Copy the whole plain-ASCII run at once (the
                    // quote/backslash arms above end it). Scanning
                    // byte-wise here keeps decoding linear; the
                    // previous per-char `from_utf8(&bytes[pos..])`
                    // revalidated the entire remaining input for
                    // every character — quadratic, a DoS on a legal
                    // 64 KiB string inside a near-4 MiB import.
                    let start = self.pos;
                    while let Some(&b) = self.bytes.get(self.pos) {
                        if !(0x20..0x80).contains(&b) || b == b'"' || b == b'\\' {
                            break;
                        }
                        self.pos += 1;
                    }
                    // ASCII is valid UTF-8 by construction.
                    let run = std::str::from_utf8(&self.bytes[start..self.pos])
                        .map_err(|_| PersistError::Parse("invalid utf-8".into()))?;
                    out.push_str(run);
                }
                _ => {
                    // Copy one UTF-8 char verbatim, decoded from a
                    // bounded (<= 4-byte) window sized by its lead
                    // byte — never the remaining input (see above).
                    // The parser input is a `&str`, so the bytes are
                    // valid UTF-8; the checks stay as defence.
                    let len = match byte {
                        0xC0..=0xDF => 2,
                        0xE0..=0xEF => 3,
                        0xF0..=0xF7 => 4,
                        _ => return Err(PersistError::Parse("invalid utf-8".into())),
                    };
                    let slice = self
                        .bytes
                        .get(self.pos..self.pos + len)
                        .ok_or_else(|| PersistError::Parse("unterminated string".into()))?;
                    let ch = std::str::from_utf8(slice)
                        .map_err(|_| PersistError::Parse("invalid utf-8".into()))?
                        .chars()
                        .next()
                        .ok_or_else(|| PersistError::Parse("unterminated string".into()))?;
                    out.push(ch);
                    self.pos += len;
                }
            }
            if out.len() > 64 * 1024 {
                return Err(PersistError::Parse("string too long".into()));
            }
        }
    }

    fn hex4(&mut self) -> Result<u32> {
        let slice = self
            .bytes
            .get(self.pos..self.pos + 4)
            .ok_or_else(|| PersistError::Parse("bad \\u escape".into()))?;
        let text =
            std::str::from_utf8(slice).map_err(|_| PersistError::Parse("bad \\u escape".into()))?;
        self.pos += 4;
        u32::from_str_radix(text, 16).map_err(|_| PersistError::Parse("bad \\u escape".into()))
    }
}

// ---------- layout <-> JSON ----------

fn app_json(app: &AppId) -> Json {
    Json::Obj(vec![
        ("package".into(), Json::Str(app.package.clone())),
        ("class".into(), Json::Str(app.class.clone())),
        ("profile".into(), Json::Int(app.profile.0 as i64)),
    ])
}

fn app_from_json(json: &Json) -> Result<AppId> {
    let package = json
        .get("package")
        .ok_or_else(|| PersistError::Parse("app.package missing".into()))?
        .as_str()?;
    let class = json
        .get("class")
        .ok_or_else(|| PersistError::Parse("app.class missing".into()))?
        .as_str()?;
    let profile = json
        .get("profile")
        .map(|p| p.as_int())
        .transpose()?
        .unwrap_or(0);
    let profile =
        i32::try_from(profile).map_err(|_| PersistError::Invalid("profile out of range".into()))?;
    AppId::new(package, class, ProfileId(profile)).map_err(|e| PersistError::Invalid(e.to_string()))
}

fn profile_from_json(json: &Json) -> Result<ProfileId> {
    let profile = json
        .get("profile")
        .map(|p| p.as_int())
        .transpose()?
        .unwrap_or(0);
    i32::try_from(profile)
        .map(ProfileId)
        .map_err(|_| PersistError::Invalid("profile out of range".into()))
}

fn placement_json(placement: &Placement) -> Vec<(String, Json)> {
    match placement {
        Placement::App(app) => vec![("app".into(), app_json(app))],
        Placement::Folder(id) => vec![("folder".into(), Json::Int(id.0 as i64))],
        Placement::Shortcut(shortcut) => vec![(
            "shortcut".into(),
            Json::Obj(vec![
                ("app".into(), app_json(&shortcut.app)),
                (
                    "shortcut_id".into(),
                    Json::Str(shortcut.shortcut_id.clone()),
                ),
                ("label".into(), Json::Str(shortcut.label.clone())),
            ]),
        )],
    }
}

fn placement_from_json(json: &Json) -> Result<Placement> {
    // Exactly one placement kind: an object claiming to be both an
    // app and a folder is ambiguous, not forward-compatible.
    let kinds = ["app", "folder", "shortcut"]
        .iter()
        .filter(|key| json.get(key).is_some())
        .count();
    if kinds > 1 {
        return Err(PersistError::Invalid("placement has multiple kinds".into()));
    }
    if let Some(app) = json.get("app") {
        Ok(Placement::App(app_from_json(app)?))
    } else if let Some(folder) = json.get("folder") {
        let id = folder.as_int()?;
        if id < 1 {
            return Err(PersistError::Invalid("folder id < 1".into()));
        }
        Ok(Placement::Folder(FolderId(id as u64)))
    } else if let Some(shortcut) = json.get("shortcut") {
        let app = shortcut
            .get("app")
            .ok_or_else(|| PersistError::Parse("shortcut.app missing".into()))?;
        let placement = ShortcutPlacement {
            app: app_from_json(app)?,
            shortcut_id: shortcut
                .get("shortcut_id")
                .ok_or_else(|| PersistError::Parse("shortcut.shortcut_id missing".into()))?
                .as_str()?
                .to_string(),
            label: shortcut
                .get("label")
                .map(|label| label.as_str())
                .transpose()?
                .unwrap_or("")
                .to_string(),
        };
        placement
            .validate()
            .map_err(|e| PersistError::Invalid(e.to_string()))?;
        Ok(Placement::Shortcut(placement))
    } else {
        Err(PersistError::Parse(
            "placement needs app, folder or shortcut".into(),
        ))
    }
}

/// A widget as it travels in an export: provider component, profile,
/// page, cell and span — **not** `app_widget_id`. Host ids belong to
/// one install on one device; importing one verbatim would point at
/// a stranger's widget or nothing. The shell re-runs the bind/
/// configure flow per spec and calls [`ExportedWidget::bind`] with
/// the freshly allocated id, then `Layout::place_widget`. A declined
/// bind leaves the spec with the shell, which may show a labelled
/// placeholder; core never invents an id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportedWidget {
    pub provider_package: String,
    pub provider_class: String,
    pub profile: ProfileId,
    pub page: usize,
    pub col: u8,
    pub row: u8,
    pub span_cols: u8,
    pub span_rows: u8,
}

impl ExportedWidget {
    pub fn from_placement(widget: &WidgetPlacement) -> ExportedWidget {
        ExportedWidget {
            provider_package: widget.provider_package.clone(),
            provider_class: widget.provider_class.clone(),
            profile: widget.profile,
            page: widget.page,
            col: widget.col,
            row: widget.row,
            span_cols: widget.span_cols,
            span_rows: widget.span_rows,
        }
    }

    /// `provider_package/provider_class`, the Android component
    /// flattening.
    pub fn provider_component(&self) -> String {
        format!("{}/{}", self.provider_package, self.provider_class)
    }

    pub fn validate(&self) -> std::result::Result<(), LayoutError> {
        self.to_placement(1).validate()
    }

    /// Attach a freshly allocated host id after a successful bind.
    /// Ids must be positive (`AppWidgetManager.INVALID_APPWIDGET_ID`
    /// is 0); placement bounds/overlap are checked by
    /// `Layout::place_widget`.
    pub fn bind(&self, app_widget_id: i32) -> std::result::Result<WidgetPlacement, LayoutError> {
        if app_widget_id <= 0 {
            return Err(LayoutError::InvalidWidget(format!(
                "app_widget_id {app_widget_id}"
            )));
        }
        let placement = self.to_placement(app_widget_id);
        placement.validate()?;
        Ok(placement)
    }

    fn to_placement(&self, app_widget_id: i32) -> WidgetPlacement {
        WidgetPlacement {
            app_widget_id,
            provider_package: self.provider_package.clone(),
            provider_class: self.provider_class.clone(),
            profile: self.profile,
            page: self.page,
            col: self.col,
            row: self.row,
            span_cols: self.span_cols,
            span_rows: self.span_rows,
        }
    }

    fn covers(&self, page: usize, col: u8, row: u8) -> bool {
        self.page == page
            && col >= self.col
            && (col as u16) < self.col as u16 + self.span_cols as u16
            && row >= self.row
            && (row as u16) < self.row as u16 + self.span_rows as u16
    }

    fn overlaps(&self, other: &ExportedWidget) -> bool {
        self.page == other.page
            && (other.col as u16) < self.col as u16 + self.span_cols as u16
            && (self.col as u16) < other.col as u16 + other.span_cols as u16
            && (other.row as u16) < self.row as u16 + self.span_rows as u16
            && (self.row as u16) < other.row as u16 + other.span_rows as u16
    }
}

/// Local layout file only: host ids included.
fn widget_json(widget: &WidgetPlacement) -> Json {
    let mut pairs = vec![(
        "app_widget_id".into(),
        Json::Int(widget.app_widget_id as i64),
    )];
    pairs.extend(exported_widget_pairs(&ExportedWidget::from_placement(
        widget,
    )));
    Json::Obj(pairs)
}

/// Export form: no `app_widget_id`, by construction.
fn exported_widget_json(widget: &ExportedWidget) -> Json {
    Json::Obj(exported_widget_pairs(widget))
}

fn exported_widget_pairs(widget: &ExportedWidget) -> Vec<(String, Json)> {
    vec![
        (
            "provider_package".into(),
            Json::Str(widget.provider_package.clone()),
        ),
        (
            "provider_class".into(),
            Json::Str(widget.provider_class.clone()),
        ),
        ("profile".into(), Json::Int(widget.profile.0 as i64)),
        ("page".into(), Json::Int(widget.page as i64)),
        ("col".into(), Json::Int(widget.col as i64)),
        ("row".into(), Json::Int(widget.row as i64)),
        ("span_cols".into(), Json::Int(widget.span_cols as i64)),
        ("span_rows".into(), Json::Int(widget.span_rows as i64)),
    ]
}

/// Parse one widget object into its portable spec plus the host id
/// if the file carried one (local file / legacy export). Callers
/// decide whether the id is required (local) or stripped (export).
fn widget_spec_from_json(json: &Json) -> Result<(ExportedWidget, Option<i32>)> {
    let app_widget_id = match json.get("app_widget_id") {
        Some(id) => Some(
            i32::try_from(id.as_int()?)
                .map_err(|_| PersistError::Invalid("app_widget_id out of range".into()))?,
        ),
        None => None,
    };
    let page = json
        .get("page")
        .ok_or_else(|| PersistError::Parse("widget.page missing".into()))?
        .as_int()?;
    let page =
        usize::try_from(page).map_err(|_| PersistError::Invalid("widget.page < 0".into()))?;
    let spec = ExportedWidget {
        provider_package: json
            .get("provider_package")
            .ok_or_else(|| PersistError::Parse("widget.provider_package missing".into()))?
            .as_str()?
            .to_string(),
        provider_class: json
            .get("provider_class")
            .ok_or_else(|| PersistError::Parse("widget.provider_class missing".into()))?
            .as_str()?
            .to_string(),
        profile: profile_from_json(json)?,
        page,
        col: int_u8(json, "col")?,
        row: int_u8(json, "row")?,
        span_cols: int_u8(json, "span_cols")?,
        span_rows: int_u8(json, "span_rows")?,
    };
    spec.validate()
        .map_err(|e| PersistError::Invalid(e.to_string()))?;
    Ok((spec, app_widget_id))
}

/// Geometry checks for unbound widget specs against a decoded
/// layout (the bound-widget equivalents live in `Layout::validate`):
/// page exists, rectangle inside the grid, no spec/spec overlap, no
/// cell placement underneath.
fn validate_widget_specs(layout: &Layout, specs: &[ExportedWidget]) -> Result<()> {
    for (i, spec) in specs.iter().enumerate() {
        spec.validate()
            .map_err(|e| PersistError::Invalid(e.to_string()))?;
        if spec.page >= layout.pages.len() {
            return Err(PersistError::Invalid("widget page out of range".into()));
        }
        if spec.col as u16 + spec.span_cols as u16 > layout.grid.cols as u16
            || spec.row as u16 + spec.span_rows as u16 > layout.grid.rows as u16
        {
            return Err(PersistError::Invalid("widget out of bounds".into()));
        }
        if specs[..i].iter().any(|other| other.overlaps(spec)) {
            return Err(PersistError::Invalid("widgets overlap".into()));
        }
        if layout.pages[spec.page]
            .cells
            .keys()
            .any(|&(col, row)| spec.covers(spec.page, col, row))
        {
            return Err(PersistError::Invalid("cell placement under widget".into()));
        }
    }
    Ok(())
}

fn layout_json(layout: &Layout, settings: &Settings, widgets: Vec<Json>) -> Json {
    let pages: Vec<Json> = layout
        .pages
        .iter()
        .map(|page| {
            let mut cells: Vec<(&(u8, u8), &Placement)> = page.cells.iter().collect();
            cells.sort_by_key(|((col, row), _)| (*row, *col));
            Json::Arr(
                cells
                    .into_iter()
                    .map(|((col, row), placement)| {
                        let mut pairs = vec![
                            ("col".into(), Json::Int(*col as i64)),
                            ("row".into(), Json::Int(*row as i64)),
                        ];
                        pairs.extend(placement_json(placement));
                        Json::Obj(pairs)
                    })
                    .collect(),
            )
        })
        .collect();
    let dock: Vec<Json> = layout
        .dock
        .iter()
        .map(|slot| match slot {
            None => Json::Null,
            Some(placement) => Json::Obj(placement_json(placement)),
        })
        .collect();
    let folders: Vec<Json> = layout
        .folders
        .values()
        .map(|folder| {
            Json::Obj(vec![
                ("id".into(), Json::Int(folder.id.0 as i64)),
                ("name".into(), Json::Str(folder.name.clone())),
                (
                    "items".into(),
                    Json::Arr(folder.items.iter().map(app_json).collect()),
                ),
            ])
        })
        .collect();
    Json::Obj(vec![
        ("format".into(), Json::Str(LAYOUT_FORMAT.into())),
        ("version".into(), Json::Int(FORMAT_VERSION)),
        (
            "grid".into(),
            Json::Obj(vec![
                ("cols".into(), Json::Int(layout.grid.cols as i64)),
                ("rows".into(), Json::Int(layout.grid.rows as i64)),
                ("dock".into(), Json::Int(layout.grid.dock_slots as i64)),
            ]),
        ),
        ("pages".into(), Json::Arr(pages)),
        ("dock".into(), Json::Arr(dock)),
        ("folders".into(), Json::Arr(folders)),
        ("widgets".into(), Json::Arr(widgets)),
        (
            "next_folder_id".into(),
            Json::Int(layout.next_folder_id as i64),
        ),
        (
            "settings".into(),
            Json::Obj(vec![
                (
                    "drawer_sort".into(),
                    Json::Str(
                        match settings.drawer_sort {
                            DrawerSort::Alphabetical => "alphabetical",
                            DrawerSort::ProfileThenAlphabetical => "profile_then_alphabetical",
                        }
                        .into(),
                    ),
                ),
                (
                    "show_home_labels".into(),
                    Json::Bool(settings.show_home_labels),
                ),
                (
                    "show_drawer_labels".into(),
                    Json::Bool(settings.show_drawer_labels),
                ),
                (
                    "icon_shape".into(),
                    Json::Str(settings.icon_shape.as_str().into()),
                ),
                ("themed_icons".into(), Json::Bool(settings.themed_icons)),
                ("badges_enabled".into(), Json::Bool(settings.badges_enabled)),
                ("badge_numbers".into(), Json::Bool(settings.badge_numbers)),
                (
                    "show_options_buttons".into(),
                    Json::Bool(settings.show_options_buttons),
                ),
                (
                    "icon_pack".into(),
                    match &settings.icon_pack {
                        Some(pack) => Json::Str(pack.clone()),
                        None => Json::Null,
                    },
                ),
                (
                    "icon_overrides".into(),
                    Json::Arr(
                        settings
                            .icon_overrides
                            .iter()
                            .map(|(app, drawable)| {
                                Json::Obj(vec![
                                    ("app".into(), app_json(app)),
                                    ("drawable".into(), Json::Str(drawable.clone())),
                                ])
                            })
                            .collect(),
                    ),
                ),
            ]),
        ),
    ])
}

/// Whether widget host ids are required (local layout file, undo
/// snapshot) or stripped into portable specs (export import).
#[derive(Clone, Copy, PartialEq, Eq)]
enum WidgetIdPolicy {
    LocalRequired,
    ExportStrip,
}

struct ParsedLayout {
    layout: Layout,
    settings: Settings,
    /// Portable widget specs. In export mode `layout.widgets` is
    /// empty and these await re-binding; in local mode they mirror
    /// `layout.widgets` without ids.
    widgets: Vec<ExportedWidget>,
    version: i64,
}

fn layout_from_json(json: &Json, policy: WidgetIdPolicy) -> Result<ParsedLayout> {
    json.as_obj()?;
    let format = json
        .get("format")
        .map(|f| f.as_str())
        .transpose()?
        .unwrap_or("");
    if format != LAYOUT_FORMAT {
        return Err(PersistError::WrongFormat(format.to_string()));
    }
    let version = json
        .get("version")
        .ok_or_else(|| PersistError::Parse("version missing".into()))?
        .as_int()?;
    if !(MIN_FORMAT_VERSION..=FORMAT_VERSION).contains(&version) {
        // Future versions get a migration here, written when the new
        // version exists — never guess at an unknown layout. v1 is
        // v2 minus widgets/shortcuts/M2 settings, which default.
        return Err(PersistError::UnsupportedVersion(version));
    }
    let grid_json = json
        .get("grid")
        .ok_or_else(|| PersistError::Parse("grid missing".into()))?;
    let grid = GridSpec {
        cols: int_u8(grid_json, "cols")?,
        rows: int_u8(grid_json, "rows")?,
        dock_slots: int_u8(grid_json, "dock")?,
    };
    grid.validate()
        .map_err(|e| PersistError::Invalid(e.to_string()))?;

    let pages_json = json
        .get("pages")
        .ok_or_else(|| PersistError::Parse("pages missing".into()))?
        .as_arr()?;
    if pages_json.is_empty() || pages_json.len() > MAX_PAGES {
        return Err(PersistError::Invalid("page count".into()));
    }
    let mut pages = Vec::with_capacity(pages_json.len());
    for page_json in pages_json {
        let cells_json = page_json.as_arr()?;
        if cells_json.len() > grid.cells_per_page() {
            return Err(PersistError::Invalid("too many cells on page".into()));
        }
        let mut page = Page::default();
        for cell in cells_json {
            let col = int_u8(cell, "col")?;
            let row = int_u8(cell, "row")?;
            if page
                .cells
                .insert((col, row), placement_from_json(cell)?)
                .is_some()
            {
                return Err(PersistError::Invalid("duplicate cell".into()));
            }
        }
        pages.push(page);
    }

    let dock_json = json
        .get("dock")
        .ok_or_else(|| PersistError::Parse("dock missing".into()))?
        .as_arr()?;
    if dock_json.len() != grid.dock_slots as usize {
        return Err(PersistError::Invalid("dock length != grid.dock".into()));
    }
    let mut dock = Vec::with_capacity(dock_json.len());
    for slot in dock_json {
        dock.push(match slot {
            Json::Null => None,
            other => Some(placement_from_json(other)?),
        });
    }

    let mut folders = BTreeMap::new();
    if let Some(folders_json) = json.get("folders") {
        let folders_json = folders_json.as_arr()?;
        if folders_json.len() > MAX_FOLDERS {
            return Err(PersistError::Invalid("too many folders".into()));
        }
        for folder_json in folders_json {
            let id = folder_json
                .get("id")
                .ok_or_else(|| PersistError::Parse("folder.id missing".into()))?
                .as_int()?;
            if id < 1 {
                return Err(PersistError::Invalid("folder id < 1".into()));
            }
            let name = folder_json
                .get("name")
                .ok_or_else(|| PersistError::Parse("folder.name missing".into()))?
                .as_str()?
                .to_string();
            let items_json = folder_json
                .get("items")
                .ok_or_else(|| PersistError::Parse("folder.items missing".into()))?
                .as_arr()?;
            if items_json.len() > MAX_FOLDER_ITEMS {
                return Err(PersistError::Invalid("folder too large".into()));
            }
            let mut items = Vec::with_capacity(items_json.len());
            for item in items_json {
                items.push(app_from_json(item)?);
            }
            let folder = Folder {
                id: FolderId(id as u64),
                name,
                items,
            };
            if folders.insert(folder.id, folder).is_some() {
                return Err(PersistError::Invalid("duplicate folder id".into()));
            }
        }
    }

    let mut widgets: Vec<WidgetPlacement> = Vec::new();
    let mut widget_specs: Vec<ExportedWidget> = Vec::new();
    if let Some(widgets_json) = json.get("widgets") {
        let widgets_json = widgets_json.as_arr()?;
        if widgets_json.len() > MAX_WIDGETS {
            return Err(PersistError::Invalid("too many widgets".into()));
        }
        for widget_json in widgets_json {
            let (spec, app_widget_id) = widget_spec_from_json(widget_json)?;
            match policy {
                WidgetIdPolicy::LocalRequired => {
                    let id = app_widget_id.ok_or_else(|| {
                        PersistError::Parse("widget.app_widget_id missing".into())
                    })?;
                    widgets.push(spec.to_placement(id));
                }
                // Legacy exports carried host ids: strip, never trust.
                WidgetIdPolicy::ExportStrip => {}
            }
            widget_specs.push(spec);
        }
    }

    let max_folder_id = folders.keys().map(|id| id.0).max().unwrap_or(0);
    let floor = max_folder_id
        .checked_add(1)
        .ok_or_else(|| PersistError::Invalid("folder id overflow".into()))?;
    let next_folder_id = match json.get("next_folder_id") {
        Some(n) => {
            let n = n.as_int()?;
            if n < 1 {
                return Err(PersistError::Invalid("next_folder_id < 1".into()));
            }
            (n as u64).max(floor)
        }
        None => floor,
    };

    let layout = Layout {
        grid,
        pages,
        dock,
        folders,
        widgets,
        next_folder_id,
    };
    layout
        .validate()
        .map_err(|e| PersistError::Invalid(e.to_string()))?;
    if policy == WidgetIdPolicy::ExportStrip {
        validate_widget_specs(&layout, &widget_specs)?;
    }

    let mut settings = Settings::default();
    if let Some(s) = json.get("settings") {
        if let Some(sort) = s.get("drawer_sort") {
            settings.drawer_sort = match sort.as_str()? {
                "profile_then_alphabetical" => DrawerSort::ProfileThenAlphabetical,
                _ => DrawerSort::Alphabetical,
            };
        }
        if let Some(v) = s.get("show_home_labels") {
            settings.show_home_labels = v.as_bool()?;
        }
        if let Some(v) = s.get("show_drawer_labels") {
            settings.show_drawer_labels = v.as_bool()?;
        }
        if let Some(v) = s.get("icon_shape") {
            settings.icon_shape = IconShape::parse(v.as_str()?).unwrap_or_default_shape();
        }
        if let Some(v) = s.get("themed_icons") {
            settings.themed_icons = v.as_bool()?;
        }
        if let Some(v) = s.get("badges_enabled") {
            settings.badges_enabled = v.as_bool()?;
        }
        if let Some(v) = s.get("badge_numbers") {
            settings.badge_numbers = v.as_bool()?;
        }
        if let Some(v) = s.get("show_options_buttons") {
            settings.show_options_buttons = v.as_bool()?;
        }
        if let Some(v) = s.get("icon_pack") {
            settings.icon_pack = match v {
                Json::Null => None,
                other => {
                    let pack = other.as_str()?;
                    if pack.is_empty() || pack.len() > 255 || pack.contains('/') {
                        return Err(PersistError::Invalid("icon_pack".into()));
                    }
                    Some(pack.to_string())
                }
            };
        }
        if let Some(v) = s.get("icon_overrides") {
            let overrides = v.as_arr()?;
            if overrides.len() > MAX_ICON_OVERRIDES {
                return Err(PersistError::Invalid("too many icon overrides".into()));
            }
            for entry in overrides {
                let app = entry
                    .get("app")
                    .ok_or_else(|| PersistError::Parse("icon_override.app missing".into()))?;
                let drawable = entry
                    .get("drawable")
                    .ok_or_else(|| PersistError::Parse("icon_override.drawable missing".into()))?
                    .as_str()?;
                if drawable.is_empty() || drawable.len() > 256 {
                    return Err(PersistError::Invalid("icon_override.drawable".into()));
                }
                if settings
                    .icon_overrides
                    .insert(app_from_json(app)?, drawable.to_string())
                    .is_some()
                {
                    return Err(PersistError::Invalid("duplicate icon override".into()));
                }
            }
        }
    }
    settings.validate().map_err(PersistError::Invalid)?;
    Ok(ParsedLayout {
        layout,
        settings,
        widgets: widget_specs,
        version,
    })
}

trait UnwrapOrDefaultShape {
    fn unwrap_or_default_shape(self) -> IconShape;
}
impl UnwrapOrDefaultShape for Option<IconShape> {
    fn unwrap_or_default_shape(self) -> IconShape {
        self.unwrap_or(IconShape::Circle)
    }
}

fn int_u8(json: &Json, key: &str) -> Result<u8> {
    let value = json
        .get(key)
        .ok_or_else(|| PersistError::Parse(format!("{key} missing")))?
        .as_int()?;
    u8::try_from(value).map_err(|_| PersistError::Invalid(format!("{key} out of range")))
}

/// Encode the **local** layout file. Widget host ids are included;
/// this text must stay in app-private storage, never be shared.
/// Aliases and frequency counts are separate local files
/// ([`encode_aliases`], [`encode_frequency`]).
pub fn encode_layout(layout: &Layout, settings: &Settings) -> String {
    let mut out = String::new();
    layout_json(
        layout,
        settings,
        layout.widgets.iter().map(widget_json).collect(),
    )
    .write(&mut out);
    out.push('\n');
    out
}

pub fn decode_layout(text: &str) -> Result<(Layout, Settings)> {
    let parsed = layout_from_json(&Parser::parse(text)?, WidgetIdPolicy::LocalRequired)?;
    Ok((parsed.layout, parsed.settings))
}

// ---------- gestures (envelope + undo) ----------

/// Longest gesture action string accepted from a backup. Canonical
/// values are <= 13 chars; anything longer is structural hostility,
/// not a future action name.
const MAX_GESTURE_ACTION_LEN: usize = 64;

fn gestures_json(gestures: &GestureConfig) -> Json {
    Json::Obj(vec![
        (
            "swipe_up".into(),
            Json::Str(gestures.swipe_up.as_str().into()),
        ),
        (
            "swipe_down".into(),
            Json::Str(gestures.swipe_down.as_str().into()),
        ),
        (
            "double_tap_empty".into(),
            Json::Str(gestures.double_tap_empty.as_str().into()),
        ),
        (
            "long_press_empty".into(),
            Json::Str(gestures.long_press_empty.as_str().into()),
        ),
        (
            "two_finger_swipe_up".into(),
            Json::Str(gestures.two_finger_swipe_up.as_str().into()),
        ),
        (
            "two_finger_swipe_down".into(),
            Json::Str(gestures.two_finger_swipe_down.as_str().into()),
        ),
        (
            "edge_swipe_left".into(),
            Json::Str(gestures.edge_swipe_left.as_str().into()),
        ),
        (
            "edge_swipe_right".into(),
            Json::Str(gestures.edge_swipe_right.as_str().into()),
        ),
    ])
}

/// Decode a `gestures` object from a backup envelope or undo
/// snapshot. Hostile-input rules, deliberately split:
///
/// - *Structural* hostility refuses the whole file: not an object,
///   a known field that is not a string, an overlong/control-char
///   string, or a forbidden history/diagnostics key. A backup that
///   lies about its shape is not half-imported.
/// - *Value* novelty degrades per gesture: an unknown action
///   string (e.g. written by a newer build) falls back to that
///   gesture's default, a missing field keeps its default, and
///   unknown extra keys are ignored — the same forward-compatible
///   rule as unknown fields elsewhere in the envelope. The closed
///   [`GestureAction`] enum means an unknown value can never
///   become an arbitrary launch; clamping it to the default is
///   safe and keeps the rest of the backup importable.
/// - Legacy `"search"` maps to the Apps surface, as in
///   `gestures.txt`.
fn gestures_from_json(json: &Json) -> Result<GestureConfig> {
    json.as_obj()?;
    reject_forbidden_keys(json, "gestures")?;
    let defaults = GestureConfig::default();
    let field = |key: &str, default: GestureAction| -> Result<GestureAction> {
        match json.get(key) {
            None => Ok(default),
            Some(value) => {
                let text = value.as_str().map_err(|_| {
                    PersistError::Invalid(format!("gestures.{key} must be a string"))
                })?;
                if text.len() > MAX_GESTURE_ACTION_LEN || text.chars().any(|c| c.is_control()) {
                    return Err(PersistError::Invalid(format!(
                        "gestures.{key} out of range"
                    )));
                }
                Ok(GestureAction::parse(text).unwrap_or(default))
            }
        }
    };
    // Missing two-finger/edge fields (pre-quick-access backups)
    // keep their defaults via `field`, like every other field;
    // older builds ignore these keys on import.
    Ok(GestureConfig {
        swipe_up: field("swipe_up", defaults.swipe_up)?,
        swipe_down: field("swipe_down", defaults.swipe_down)?,
        double_tap_empty: field("double_tap_empty", defaults.double_tap_empty)?,
        long_press_empty: field("long_press_empty", defaults.long_press_empty)?,
        two_finger_swipe_up: field("two_finger_swipe_up", defaults.two_finger_swipe_up)?,
        two_finger_swipe_down: field("two_finger_swipe_down", defaults.two_finger_swipe_down)?,
        edge_swipe_left: field("edge_swipe_left", defaults.edge_swipe_left)?,
        edge_swipe_right: field("edge_swipe_right", defaults.edge_swipe_right)?,
    })
}

// ---------- export / import ----------

/// What an export leaves out, beyond the always-excluded history/
/// diagnostics/badge data. The shell puts every profile that must
/// not travel (Private Space, unless the user explicitly opts in
/// with a warning) into `excluded_profiles`; core then filters
/// placements, folder items, widgets, aliases and icon overrides
/// for those profiles. Core cannot know which profile id is Private
/// Space — that mapping is the platform layer's job.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportOptions {
    pub excluded_profiles: BTreeSet<ProfileId>,
    pub include_widgets: bool,
    pub include_aliases: bool,
    /// Gesture settings to carry in the envelope's optional
    /// `gestures` object. `None` (the default) omits the field
    /// entirely — byte-identical to a pre-gesture export — rather
    /// than fabricating defaults the user never chose. The shell
    /// sets this from its live gesture config on every export.
    pub gestures: Option<GestureConfig>,
}

impl Default for ExportOptions {
    fn default() -> Self {
        ExportOptions {
            excluded_profiles: BTreeSet::new(),
            include_widgets: true,
            include_aliases: true,
            gestures: None,
        }
    }
}

impl ExportOptions {
    pub fn excluding_profiles(profiles: impl IntoIterator<Item = ProfileId>) -> ExportOptions {
        ExportOptions {
            excluded_profiles: profiles.into_iter().collect(),
            ..ExportOptions::default()
        }
    }

    /// Carry `gestures` in the export envelope.
    pub fn with_gestures(mut self, gestures: GestureConfig) -> ExportOptions {
        self.gestures = Some(gestures);
        self
    }
}

/// The exact contents an export would carry, after exclusions, plus
/// counts of what was left out — so the shell can show a truthful
/// pre-export summary ("2 Private Space items excluded") instead of
/// guessing. `layout.widgets` is always empty here; widgets travel
/// as portable [`ExportedWidget`] specs in `widgets`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportPreview {
    pub layout: Layout,
    pub settings: Settings,
    pub aliases: AliasStore,
    pub widgets: Vec<ExportedWidget>,
    /// Gestures the export would carry, copied from
    /// [`ExportOptions::gestures`] (`None` = field omitted).
    /// Gestures name no profile or package, so profile exclusions
    /// never filter them.
    pub gestures: Option<GestureConfig>,
    pub excluded_placements: usize,
    pub excluded_folder_items: usize,
    pub excluded_widgets: usize,
    pub excluded_aliases: usize,
    pub excluded_icon_overrides: usize,
}

/// Apply [`ExportOptions`] to the current state without encoding.
/// Validates the inputs first: a corrupt in-memory layout is an
/// error, not a backup.
pub fn preview_export(
    layout: &Layout,
    settings: &Settings,
    aliases: &AliasStore,
    options: &ExportOptions,
) -> Result<ExportPreview> {
    layout
        .validate()
        .map_err(|e| PersistError::Invalid(e.to_string()))?;
    settings.validate().map_err(PersistError::Invalid)?;
    aliases
        .validate()
        .map_err(|e| PersistError::Invalid(e.to_string()))?;
    let excluded = |profile: ProfileId| options.excluded_profiles.contains(&profile);

    let mut preview = ExportPreview {
        layout: layout.clone(),
        settings: settings.clone(),
        aliases: AliasStore::new(),
        widgets: Vec::new(),
        gestures: options.gestures,
        excluded_placements: 0,
        excluded_folder_items: 0,
        excluded_widgets: 0,
        excluded_aliases: 0,
        excluded_icon_overrides: 0,
    };

    // Folders first: filtering items can dissolve (1 left) or remove
    // (0 left) a folder, which decides its placement's fate.
    enum FolderFate {
        Keep,
        Dissolve(AppId),
        Remove,
    }
    let mut fates: BTreeMap<FolderId, FolderFate> = BTreeMap::new();
    for folder in preview.layout.folders.values_mut() {
        let before = folder.items.len();
        folder.items.retain(|app| !excluded(app.profile));
        preview.excluded_folder_items += before - folder.items.len();
        fates.insert(
            folder.id,
            match folder.items.len() {
                0 => FolderFate::Remove,
                1 => FolderFate::Dissolve(folder.items[0].clone()),
                _ => FolderFate::Keep,
            },
        );
    }
    preview
        .layout
        .folders
        .retain(|id, _| matches!(fates.get(id), Some(FolderFate::Keep)));

    // Returns the kept placement (if any) and whether this cell was
    // excluded (dissolving a folder to its last app is not an
    // exclusion).
    let filter_placement = |placement: &Placement| -> (Option<Placement>, bool) {
        match placement {
            Placement::App(app) if excluded(app.profile) => (None, true),
            Placement::Shortcut(shortcut) if excluded(shortcut.app.profile) => (None, true),
            Placement::Folder(id) => match fates.get(id) {
                Some(FolderFate::Keep) => (Some(placement.clone()), false),
                Some(FolderFate::Dissolve(app)) => (Some(Placement::App(app.clone())), false),
                _ => (None, true),
            },
            other => (Some(other.clone()), false),
        }
    };
    for page in &mut preview.layout.pages {
        let cells = std::mem::take(&mut page.cells);
        for (cell, placement) in cells {
            let (kept, was_excluded) = filter_placement(&placement);
            if was_excluded {
                preview.excluded_placements += 1;
            }
            if let Some(kept) = kept {
                page.cells.insert(cell, kept);
            }
        }
    }
    for slot in &mut preview.layout.dock {
        if let Some(placement) = slot.take() {
            let (kept, was_excluded) = filter_placement(&placement);
            if was_excluded {
                preview.excluded_placements += 1;
            }
            *slot = kept;
        }
    }

    for widget in &layout.widgets {
        if options.include_widgets && !excluded(widget.profile) {
            preview.widgets.push(ExportedWidget::from_placement(widget));
        } else {
            preview.excluded_widgets += 1;
        }
    }
    preview.layout.widgets.clear();

    let before = preview.settings.icon_overrides.len();
    preview
        .settings
        .icon_overrides
        .retain(|app, _| !excluded(app.profile));
    preview.excluded_icon_overrides = before - preview.settings.icon_overrides.len();

    for (app, app_aliases) in aliases.iter() {
        if options.include_aliases && !excluded(app.profile) {
            preview
                .aliases
                .set_aliases(app.clone(), app_aliases)
                .map_err(|e| PersistError::Invalid(e.to_string()))?;
        } else {
            preview.excluded_aliases += app_aliases.len();
        }
    }

    preview
        .layout
        .validate()
        .map_err(|e| PersistError::Invalid(e.to_string()))?;
    Ok(preview)
}

fn aliases_json(aliases: &AliasStore) -> Json {
    Json::Arr(
        aliases
            .iter()
            .map(|(app, app_aliases)| {
                Json::Obj(vec![
                    ("app".into(), app_json(app)),
                    (
                        "aliases".into(),
                        Json::Arr(app_aliases.iter().map(|a| Json::Str(a.clone())).collect()),
                    ),
                ])
            })
            .collect(),
    )
}

fn aliases_from_json(json: &Json) -> Result<AliasStore> {
    let entries = json.as_arr()?;
    if entries.len() > MAX_ALIAS_APPS {
        return Err(PersistError::Invalid("too many alias entries".into()));
    }
    let mut store = AliasStore::new();
    let mut seen: HashSet<AppId> = HashSet::new();
    for entry in entries {
        let app = app_from_json(
            entry
                .get("app")
                .ok_or_else(|| PersistError::Parse("alias.app missing".into()))?,
        )?;
        if !seen.insert(app.clone()) {
            return Err(PersistError::Invalid("duplicate alias entry".into()));
        }
        let list = entry
            .get("aliases")
            .ok_or_else(|| PersistError::Parse("alias.aliases missing".into()))?
            .as_arr()?;
        let mut raw: Vec<String> = Vec::with_capacity(list.len());
        for alias in list {
            raw.push(alias.as_str()?.to_string());
        }
        store
            .set_aliases(app, &raw)
            .map_err(|e| PersistError::Invalid(e.to_string()))?;
    }
    Ok(store)
}

fn check_timestamp(value: i64, what: &str) -> Result<i64> {
    if (0..=MAX_TIMESTAMP_UNIX).contains(&value) {
        Ok(value)
    } else {
        Err(PersistError::Invalid(format!("{what} out of range")))
    }
}

fn serialize_export(preview: &ExportPreview, exported_at_unix: i64) -> String {
    let mut pairs = vec![
        ("format".into(), Json::Str(EXPORT_FORMAT.into())),
        ("version".into(), Json::Int(EXPORT_FORMAT_VERSION)),
        (
            "manifest".into(),
            Json::Obj(vec![
                ("app".into(), Json::Str("rustyhome".into())),
                ("kind".into(), Json::Str("layout-export".into())),
                ("exported_at_unix".into(), Json::Int(exported_at_unix)),
                (
                    "exclusions".into(),
                    Json::Arr(
                        EXPORT_EXCLUSIONS
                            .iter()
                            .map(|e| Json::Str((*e).into()))
                            .collect(),
                    ),
                ),
            ]),
        ),
        (
            "layout".into(),
            layout_json(
                &preview.layout,
                &preview.settings,
                preview.widgets.iter().map(exported_widget_json).collect(),
            ),
        ),
    ];
    // Optional field, envelope version stays 3: a 0.4.0 build
    // ignores the unknown `gestures` key and imports the rest,
    // and an export without it imports here as `gestures: None`.
    if let Some(gestures) = &preview.gestures {
        pairs.push(("gestures".into(), gestures_json(gestures)));
    }
    pairs.push(("aliases".into(), aliases_json(&preview.aliases)));
    let bundle = Json::Obj(pairs);
    let mut out = String::new();
    bundle.write(&mut out);
    out.push('\n');
    out
}

/// Encode a v3 export envelope: layout + settings + aliases, widget
/// specs without host ids, exclusions applied. Frequency history,
/// badge counts, logs and diagnostics have no representation here —
/// there is no parameter that could add them.
///
/// Errors instead of writing a bad backup: invalid inputs, an
/// out-of-range timestamp, or output over [`MAX_EXPORT_BYTES`].
pub fn encode_export_bundle(
    layout: &Layout,
    settings: &Settings,
    aliases: &AliasStore,
    options: &ExportOptions,
    exported_at_unix: i64,
) -> Result<String> {
    check_timestamp(exported_at_unix, "exported_at_unix")?;
    let preview = preview_export(layout, settings, aliases, options)?;
    let text = serialize_export(&preview, exported_at_unix);
    if text.len() > MAX_EXPORT_BYTES {
        return Err(PersistError::Invalid("export too large".into()));
    }
    Ok(text)
}

/// Legacy signature, kept for the current shell. Now writes the v3
/// envelope (aliases empty, no gestures, no profile exclusions,
/// widget host ids stripped) — the shell should migrate to
/// [`encode_export_bundle`] with
/// [`ExportOptions::with_gestures`] so aliases and gestures travel
/// and Private Space can be excluded. Infallible as before: on invalid input it falls
/// back to serializing the layout as-is (ids still stripped).
pub fn encode_export(layout: &Layout, settings: &Settings, exported_at_unix: i64) -> String {
    match encode_export_bundle(
        layout,
        settings,
        &AliasStore::new(),
        &ExportOptions::default(),
        exported_at_unix,
    ) {
        Ok(text) => text,
        Err(_) => {
            let preview = ExportPreview {
                layout: layout.clone(),
                settings: settings.clone(),
                aliases: AliasStore::new(),
                widgets: layout
                    .widgets
                    .iter()
                    .map(ExportedWidget::from_placement)
                    .collect(),
                gestures: None,
                excluded_placements: 0,
                excluded_folder_items: 0,
                excluded_widgets: 0,
                excluded_aliases: 0,
                excluded_icon_overrides: 0,
            };
            serialize_export(&preview, exported_at_unix)
        }
    }
}

/// A fully validated import, ready to apply. `layout.widgets` is
/// empty: widgets arrive as [`ExportedWidget`] specs in `widgets`
/// and only become placements after the shell re-binds each one
/// ([`ExportedWidget::bind`] + `Layout::place_widget`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportBundle {
    pub layout: Layout,
    pub settings: Settings,
    pub aliases: AliasStore,
    pub widgets: Vec<ExportedWidget>,
    /// Gesture settings from the envelope's optional `gestures`
    /// object. `None` for exports written before gestures travelled
    /// (and for bare-layout imports the shell constructs): the
    /// shell must then leave the current gestures untouched, never
    /// reset them to defaults. `Some` replaces them wholesale
    /// (missing/unknown actions already clamped to defaults by
    /// the decoder).
    pub gestures: Option<GestureConfig>,
    pub exported_at_unix: Option<i64>,
    pub envelope_version: i64,
}

fn reject_forbidden_keys(json: &Json, where_: &str) -> Result<()> {
    if let Json::Obj(pairs) = json {
        for (key, _) in pairs {
            if FORBIDDEN_EXPORT_KEYS.contains(&key.as_str()) {
                return Err(PersistError::Invalid(format!(
                    "export contains forbidden {key} in {where_}"
                )));
            }
        }
    }
    Ok(())
}

fn validate_manifest(json: &Json, envelope_version: i64) -> Result<Option<i64>> {
    let manifest = json.get("manifest");
    if envelope_version >= 3 && manifest.is_none() {
        return Err(PersistError::Parse("manifest missing".into()));
    }
    let Some(manifest) = manifest else {
        return Ok(None);
    };
    manifest.as_obj()?;
    reject_forbidden_keys(manifest, "manifest")?;
    if let Some(app) = manifest.get("app") {
        if app.as_str()? != "rustyhome" {
            return Err(PersistError::WrongFormat(
                "manifest.app is not rustyhome".into(),
            ));
        }
    } else if envelope_version >= 3 {
        return Err(PersistError::Parse("manifest.app missing".into()));
    }
    if let Some(kind) = manifest.get("kind") {
        if kind.as_str()? != "layout-export" {
            return Err(PersistError::WrongFormat(
                "manifest.kind is not layout-export".into(),
            ));
        }
    } else if envelope_version >= 3 {
        return Err(PersistError::Parse("manifest.kind missing".into()));
    }
    let exported_at = match manifest.get("exported_at_unix") {
        Some(value) => Some(check_timestamp(value.as_int()?, "exported_at_unix")?),
        None if envelope_version >= 3 => {
            return Err(PersistError::Parse(
                "manifest.exported_at_unix missing".into(),
            ))
        }
        None => None,
    };
    match manifest.get("exclusions") {
        Some(exclusions) => {
            let mut seen: HashSet<&str> = HashSet::new();
            for entry in exclusions.as_arr()? {
                let name = entry.as_str()?;
                if !EXPORT_EXCLUSIONS.contains(&name) || !seen.insert(name) {
                    return Err(PersistError::Invalid(format!(
                        "unknown manifest exclusion {name:?}"
                    )));
                }
            }
        }
        None if envelope_version >= 3 => {
            return Err(PersistError::Parse("manifest.exclusions missing".into()))
        }
        None => {}
    }
    Ok(exported_at)
}

/// Decode and fully validate an export envelope (v1–v3, with the
/// optional v3 `gestures` object). Nothing is
/// applied here; a hostile or corrupt file is an `Err` and the
/// current layout is untouched by construction. Legacy widget host
/// ids (v1/v2) are stripped into specs, never trusted.
pub fn decode_export_bundle(text: &str) -> Result<ExportBundle> {
    if text.len() > MAX_IMPORT_BYTES {
        return Err(PersistError::Parse("input too large".into()));
    }
    let json = Parser::parse(text)?;
    json.as_obj()?;
    reject_forbidden_keys(&json, "envelope")?;
    let format = json
        .get("format")
        .map(|f| f.as_str())
        .transpose()?
        .unwrap_or("");
    if format != EXPORT_FORMAT {
        return Err(PersistError::WrongFormat(format.to_string()));
    }
    let version = json
        .get("version")
        .ok_or_else(|| PersistError::Parse("version missing".into()))?
        .as_int()?;
    if !(MIN_FORMAT_VERSION..=EXPORT_FORMAT_VERSION).contains(&version) {
        return Err(PersistError::UnsupportedVersion(version));
    }
    let exported_at_unix = validate_manifest(&json, version)?;
    let layout_json = json
        .get("layout")
        .ok_or_else(|| PersistError::Parse("layout missing".into()))?;
    reject_forbidden_keys(layout_json, "layout")?;
    if let Some(settings) = layout_json.get("settings") {
        reject_forbidden_keys(settings, "settings")?;
    }
    let parsed = layout_from_json(layout_json, WidgetIdPolicy::ExportStrip)?;
    // Envelope/layout version consistency: a v1 envelope never
    // wrapped a v2 layout, and no envelope wraps a future layout.
    let max_layout_version = match version {
        1 => 1,
        _ => FORMAT_VERSION,
    };
    if parsed.version > max_layout_version {
        return Err(PersistError::Invalid(format!(
            "layout version {} inside envelope version {version}",
            parsed.version
        )));
    }
    let aliases = match json.get("aliases") {
        Some(aliases_json) => {
            if version < 3 {
                return Err(PersistError::Invalid("aliases in pre-v3 envelope".into()));
            }
            aliases_from_json(aliases_json)?
        }
        None => AliasStore::new(),
    };
    let gestures = match json.get("gestures") {
        Some(gestures_json) => {
            if version < 3 {
                return Err(PersistError::Invalid("gestures in pre-v3 envelope".into()));
            }
            Some(gestures_from_json(gestures_json)?)
        }
        None => None,
    };
    Ok(ExportBundle {
        layout: parsed.layout,
        settings: parsed.settings,
        aliases,
        widgets: parsed.widgets,
        gestures,
        exported_at_unix,
        envelope_version: version,
    })
}

/// Legacy signature, kept for the current shell. **Semantics
/// changed in M3:** the returned layout's `widgets` is empty (host
/// ids are not portable); use [`decode_export_bundle`] to get the
/// widget specs for re-binding and the aliases.
pub fn decode_export(text: &str) -> Result<(Layout, Settings)> {
    let bundle = decode_export_bundle(text)?;
    Ok((bundle.layout, bundle.settings))
}

/// Conservative check for an entry name inside a future ZIP bundle:
/// relative, `/`-separated, no `..`/`.`/empty components, no
/// backslash, drive colon or control chars, bounded length. The
/// current format is a single JSON envelope; if the shell ever
/// introduces ZIP it must additionally cap entry count and total
/// uncompressed size and accept only known entry names — this
/// helper is the zip-slip half of that check.
pub fn is_safe_bundle_entry_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 128 {
        return false;
    }
    if name.starts_with('/') || name.contains('\\') || name.contains(':') {
        return false;
    }
    if name.chars().any(|c| c.is_control()) {
        return false;
    }
    name.split('/')
        .all(|part| !part.is_empty() && part != "." && part != "..")
}

// ---------- aliases / frequency local files ----------

/// Encode the local aliases file (app-private storage). Aliases are
/// also carried by layout export; this file is the live copy.
pub fn encode_aliases(aliases: &AliasStore) -> String {
    let mut out = String::new();
    Json::Obj(vec![
        ("format".into(), Json::Str(ALIASES_FORMAT.into())),
        ("version".into(), Json::Int(1)),
        ("aliases".into(), aliases_json(aliases)),
    ])
    .write(&mut out);
    out.push('\n');
    out
}

pub fn decode_aliases(text: &str) -> Result<AliasStore> {
    let json = Parser::parse(text)?;
    let format = json
        .get("format")
        .map(|f| f.as_str())
        .transpose()?
        .unwrap_or("");
    if format != ALIASES_FORMAT {
        return Err(PersistError::WrongFormat(format.to_string()));
    }
    let version = json
        .get("version")
        .ok_or_else(|| PersistError::Parse("version missing".into()))?
        .as_int()?;
    if version != 1 {
        return Err(PersistError::UnsupportedVersion(version));
    }
    aliases_from_json(
        json.get("aliases")
            .ok_or_else(|| PersistError::Parse("aliases missing".into()))?,
    )
}

/// Encode the local frequency file — or `None` while the opt-in is
/// off. The shell **must delete the file** on `None` (and on
/// turning the opt-in off): that deletion is what makes "off = no
/// launch history on disk" verifiable. This file is local-only and
/// must never be exported or shared.
pub fn encode_frequency(store: &FrequencyStore) -> Option<String> {
    if !store.is_enabled() {
        return None;
    }
    let mut out = String::new();
    Json::Obj(vec![
        ("format".into(), Json::Str(FREQUENCY_FORMAT.into())),
        ("version".into(), Json::Int(1)),
        ("enabled".into(), Json::Bool(true)),
        (
            "counts".into(),
            Json::Arr(
                store
                    .counts()
                    .iter()
                    .map(|(app, count)| {
                        Json::Obj(vec![
                            ("app".into(), app_json(app)),
                            ("count".into(), Json::Int(*count as i64)),
                        ])
                    })
                    .collect(),
            ),
        ),
    ])
    .write(&mut out);
    out.push('\n');
    Some(out)
}

pub fn decode_frequency(text: &str) -> Result<FrequencyStore> {
    let json = Parser::parse(text)?;
    let format = json
        .get("format")
        .map(|f| f.as_str())
        .transpose()?
        .unwrap_or("");
    if format != FREQUENCY_FORMAT {
        return Err(PersistError::WrongFormat(format.to_string()));
    }
    let version = json
        .get("version")
        .ok_or_else(|| PersistError::Parse("version missing".into()))?
        .as_int()?;
    if version != 1 {
        return Err(PersistError::UnsupportedVersion(version));
    }
    let enabled = json
        .get("enabled")
        .ok_or_else(|| PersistError::Parse("enabled missing".into()))?
        .as_bool()?;
    let counts_json = json
        .get("counts")
        .ok_or_else(|| PersistError::Parse("counts missing".into()))?
        .as_arr()?;
    if counts_json.len() > crate::search::MAX_FREQUENCY_ENTRIES {
        return Err(PersistError::Invalid("too many frequency entries".into()));
    }
    let mut counts: BTreeMap<AppId, u32> = BTreeMap::new();
    for entry in counts_json {
        let app = app_from_json(
            entry
                .get("app")
                .ok_or_else(|| PersistError::Parse("count.app missing".into()))?,
        )?;
        let count = entry
            .get("count")
            .ok_or_else(|| PersistError::Parse("count.count missing".into()))?
            .as_int()?;
        let count = u32::try_from(count)
            .map_err(|_| PersistError::Invalid("launch count out of range".into()))?;
        if counts.insert(app, count).is_some() {
            return Err(PersistError::Invalid("duplicate frequency entry".into()));
        }
    }
    // Rejects counts-while-disabled: that state must not exist.
    FrequencyStore::restore(enabled, counts).map_err(PersistError::Invalid)
}

/// Local usage history: last-launched epoch ms per app, recorded
/// only for launches through rustyhome. Local-only, clearable in
/// Settings, never exported/shared (like frequency counts).
pub fn encode_usage(usage: &std::collections::BTreeMap<AppId, i64>) -> String {
    let mut out = String::new();
    Json::Obj(vec![
        ("format".into(), Json::Str(USAGE_FORMAT.into())),
        ("version".into(), Json::Int(1)),
        (
            "launches".into(),
            Json::Arr(
                usage
                    .iter()
                    .map(|(app, at)| {
                        Json::Obj(vec![
                            ("app".into(), app_json(app)),
                            ("at_ms".into(), Json::Int(*at)),
                        ])
                    })
                    .collect(),
            ),
        ),
    ])
    .write(&mut out);
    out.push('\n');
    out
}

pub fn decode_usage(text: &str) -> Result<std::collections::BTreeMap<AppId, i64>> {
    let json = Parser::parse(text)?;
    let format = json
        .get("format")
        .map(|f| f.as_str())
        .transpose()?
        .unwrap_or("");
    if format != USAGE_FORMAT {
        return Err(PersistError::WrongFormat(format.to_string()));
    }
    let version = json
        .get("version")
        .ok_or_else(|| PersistError::Parse("version missing".into()))?
        .as_int()?;
    if version != 1 {
        return Err(PersistError::UnsupportedVersion(version));
    }
    let launches = json
        .get("launches")
        .ok_or_else(|| PersistError::Parse("launches missing".into()))?
        .as_arr()?;
    if launches.len() > MAX_USAGE_ENTRIES {
        return Err(PersistError::Invalid("too many usage entries".into()));
    }
    let mut usage = std::collections::BTreeMap::new();
    for entry in launches {
        let app = app_from_json(
            entry
                .get("app")
                .ok_or_else(|| PersistError::Parse("launch.app missing".into()))?,
        )?;
        let at = entry
            .get("at_ms")
            .ok_or_else(|| PersistError::Parse("launch.at_ms missing".into()))?
            .as_int()?;
        if at <= 0 || usage.insert(app, at).is_some() {
            return Err(PersistError::Invalid("bad usage entry".into()));
        }
    }
    Ok(usage)
}

// ---------- import undo ----------

/// Snapshot of the pre-import state, so an import can be undone
/// exactly (layout including widget host ids, settings, aliases,
/// and — when captured with
/// [`ImportUndoSnapshot::capture_with_gestures`] — gestures).
/// Frequency counts are deliberately not part of it: import never
/// touches them, so undo must not either.
///
/// The encoded form is **local-only** (it contains widget host ids
/// and possibly Private Space layout): app-private storage, never
/// exported or shared, deleted once the user dismisses undo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportUndoSnapshot {
    layout: Layout,
    settings: Settings,
    aliases: AliasStore,
    gestures: Option<GestureConfig>,
    created_at_unix: i64,
}

impl ImportUndoSnapshot {
    /// Capture without gestures (legacy shell path): undo then
    /// restores layout/settings/aliases and leaves whatever
    /// gestures the import applied in place. Prefer
    /// [`ImportUndoSnapshot::capture_with_gestures`] so an import
    /// that replaces gestures is fully undoable.
    pub fn capture(
        layout: &Layout,
        settings: &Settings,
        aliases: &AliasStore,
        created_at_unix: i64,
    ) -> Result<ImportUndoSnapshot> {
        Self::capture_with_gestures(layout, settings, aliases, None, created_at_unix)
    }

    pub fn capture_with_gestures(
        layout: &Layout,
        settings: &Settings,
        aliases: &AliasStore,
        gestures: Option<GestureConfig>,
        created_at_unix: i64,
    ) -> Result<ImportUndoSnapshot> {
        check_timestamp(created_at_unix, "created_at_unix")?;
        layout
            .validate()
            .map_err(|e| PersistError::Invalid(e.to_string()))?;
        settings.validate().map_err(PersistError::Invalid)?;
        aliases
            .validate()
            .map_err(|e| PersistError::Invalid(e.to_string()))?;
        Ok(ImportUndoSnapshot {
            layout: layout.clone(),
            settings: settings.clone(),
            aliases: aliases.clone(),
            gestures,
            created_at_unix,
        })
    }

    pub fn layout(&self) -> &Layout {
        &self.layout
    }
    pub fn settings(&self) -> &Settings {
        &self.settings
    }
    pub fn aliases(&self) -> &AliasStore {
        &self.aliases
    }
    pub fn created_at_unix(&self) -> i64 {
        self.created_at_unix
    }
    /// Pre-import gestures, if captured. On undo, `Some` replaces
    /// the current gestures (and the shell re-saves
    /// `gestures.txt`); `None` (snapshot written by an older
    /// build, or captured without gestures) leaves them as-is.
    /// Read this before [`ImportUndoSnapshot::into_parts`], whose
    /// tuple is unchanged for the existing shell.
    pub fn gestures(&self) -> Option<GestureConfig> {
        self.gestures
    }

    /// Consume the snapshot into the parts the shell restores.
    pub fn into_parts(self) -> (Layout, Settings, AliasStore) {
        (self.layout, self.settings, self.aliases)
    }

    pub fn encode(&self) -> String {
        let mut out = String::new();
        let mut pairs = vec![
            ("format".into(), Json::Str(UNDO_FORMAT.into())),
            ("version".into(), Json::Int(1)),
            ("created_at_unix".into(), Json::Int(self.created_at_unix)),
            (
                "layout".into(),
                layout_json(
                    &self.layout,
                    &self.settings,
                    self.layout.widgets.iter().map(widget_json).collect(),
                ),
            ),
        ];
        // Optional field, undo version stays 1: an older build
        // ignores it and undoes layout/settings/aliases only.
        if let Some(gestures) = &self.gestures {
            pairs.push(("gestures".into(), gestures_json(gestures)));
        }
        pairs.push(("aliases".into(), aliases_json(&self.aliases)));
        Json::Obj(pairs).write(&mut out);
        out.push('\n');
        out
    }

    pub fn decode(text: &str) -> Result<ImportUndoSnapshot> {
        if text.len() > MAX_IMPORT_BYTES {
            return Err(PersistError::Parse("input too large".into()));
        }
        let json = Parser::parse(text)?;
        json.as_obj()?;
        let format = json
            .get("format")
            .map(|f| f.as_str())
            .transpose()?
            .unwrap_or("");
        if format != UNDO_FORMAT {
            return Err(PersistError::WrongFormat(format.to_string()));
        }
        let version = json
            .get("version")
            .ok_or_else(|| PersistError::Parse("version missing".into()))?
            .as_int()?;
        if version != 1 {
            return Err(PersistError::UnsupportedVersion(version));
        }
        let created_at_unix = check_timestamp(
            json.get("created_at_unix")
                .ok_or_else(|| PersistError::Parse("created_at_unix missing".into()))?
                .as_int()?,
            "created_at_unix",
        )?;
        let parsed = layout_from_json(
            json.get("layout")
                .ok_or_else(|| PersistError::Parse("layout missing".into()))?,
            WidgetIdPolicy::LocalRequired,
        )?;
        let aliases = match json.get("aliases") {
            Some(aliases_json) => aliases_from_json(aliases_json)?,
            None => AliasStore::new(),
        };
        let gestures = match json.get("gestures") {
            Some(gestures_json) => Some(gestures_from_json(gestures_json)?),
            None => None,
        };
        Ok(ImportUndoSnapshot {
            layout: parsed.layout,
            settings: parsed.settings,
            aliases,
            gestures,
            created_at_unix,
        })
    }
}

/// A validated import plus the undo snapshot of the state it would
/// replace. Produced by [`prepare_import`] before anything changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedImport {
    pub bundle: ExportBundle,
    pub undo: ImportUndoSnapshot,
}

/// Validate an import file end-to-end and capture the undo snapshot
/// of the current state. Pure: on `Err` nothing has changed, on
/// `Ok` nothing has changed *yet*.
///
/// Shell apply order: persist `undo.encode()` atomically first,
/// then replace layout/settings/aliases with the bundle's, replace
/// gestures only if `bundle.gestures` is `Some` (re-saving
/// `gestures.txt`), persist `bundle.widgets` as the rebind queue
/// ([`save_rebind_queue`]) before prompting, re-bind each widget,
/// save layout + aliases, and offer undo until dismissed (then
/// delete the snapshot file). Old widget host ids are deleted by
/// the shell as it replaces the layout; frequency counts are
/// untouched throughout.
///
/// This legacy form captures no gestures in the undo snapshot;
/// prefer [`prepare_import_with_gestures`].
pub fn prepare_import(
    current_layout: &Layout,
    current_settings: &Settings,
    current_aliases: &AliasStore,
    import_text: &str,
    now_unix: i64,
) -> Result<PreparedImport> {
    prepare_import_with_gestures(
        current_layout,
        current_settings,
        current_aliases,
        None,
        import_text,
        now_unix,
    )
}

/// [`prepare_import`] with the current gestures captured into the
/// undo snapshot, so undoing an import that replaced gestures
/// restores the previous ones exactly. Pass `Some(current)` on
/// every import, even one whose bundle carries no gestures.
pub fn prepare_import_with_gestures(
    current_layout: &Layout,
    current_settings: &Settings,
    current_aliases: &AliasStore,
    current_gestures: Option<GestureConfig>,
    import_text: &str,
    now_unix: i64,
) -> Result<PreparedImport> {
    let bundle = decode_export_bundle(import_text)?;
    let undo = ImportUndoSnapshot::capture_with_gestures(
        current_layout,
        current_settings,
        current_aliases,
        current_gestures,
        now_unix,
    )?;
    Ok(PreparedImport { bundle, undo })
}

// ---------- widget rebind queue (local file) ----------

/// Largest grid dimension `GridSpec::validate` allows; a rebind
/// spec whose rectangle cannot fit any legal grid is hostile or
/// corrupt, whatever the current layout's grid is.
const MAX_GRID_DIM: u16 = 12;

/// Validate a pending-rebind list standalone (no layout at hand —
/// after a restart the layout may have changed since the import,
/// and the shell's restore flow already falls back to the first
/// free rect / a new page when the exported rect no longer fits).
/// What is checked here is what no legit queue can violate:
/// count cap, per-spec validity, page/rectangle within the
/// format's absolute bounds, and no duplicate or overlapping
/// specs (import geometry validation guarantees both).
fn validate_rebind_specs(specs: &[ExportedWidget]) -> Result<()> {
    if specs.len() > MAX_REBIND_SPECS {
        return Err(PersistError::Invalid("too many rebind specs".into()));
    }
    for (i, spec) in specs.iter().enumerate() {
        spec.validate()
            .map_err(|e| PersistError::Invalid(e.to_string()))?;
        if spec.page >= MAX_PAGES {
            return Err(PersistError::Invalid("rebind page out of range".into()));
        }
        if spec.col as u16 + spec.span_cols as u16 > MAX_GRID_DIM
            || spec.row as u16 + spec.span_rows as u16 > MAX_GRID_DIM
        {
            return Err(PersistError::Invalid("rebind rect out of bounds".into()));
        }
        if specs[..i].contains(spec) {
            return Err(PersistError::Invalid("duplicate rebind spec".into()));
        }
        if specs[..i].iter().any(|other| other.overlaps(spec)) {
            return Err(PersistError::Invalid("rebind specs overlap".into()));
        }
    }
    Ok(())
}

/// Pending widget-rebind specs, persisted so a restart no longer
/// drops the restore queue (0.4.0 kept it in memory only).
///
/// Local-only file (suggested name `widget-rebind.json` next to
/// `layout.json`), app-private storage, excluded from cloud
/// backup like every other rustyhome file, never exported or
/// shared: it can name Private Space providers when the import
/// that produced it did. Specs are portable
/// ([`ExportedWidget`]): **no `app_widget_id` ever** — a queue
/// file carrying one is refused whole, never stripped-and-trusted,
/// because a local file claiming a host id is corrupt or forged
/// and the safe failure is dropping the queue, layout untouched.
///
/// Canonical form:
///
/// ```json
/// {"format":"rustyhome-widget-rebind","version":1,
///  "saved_at_unix":1766000000,
///  "widgets":[{"provider_package":"…","provider_class":"…",
///              "profile":0,"page":0,"col":0,"row":1,
///              "span_cols":4,"span_rows":2}]}
/// ```
///
/// Shell wiring contract:
///
/// - On import apply, save the queue (`bundle.widgets`) *before*
///   prompting; on every queue mutation (restore started/skipped/
///   finished, skip-all, undo, reset) re-save or
///   [`clear_rebind_queue`] when empty.
/// - Include the in-flight spec when saving during a bind
///   ([`WidgetRebindQueue::from_pending`]): if the process dies
///   mid-bind/configure, restart re-prompts that widget instead
///   of losing it. Delivery is therefore at-least-once — a widget
///   bound just before a crash may be prompted again; the user
///   can skip it. Never silently dropped is the guarantee.
/// - On startup, [`load_rebind_queue`]: `Ok(Some(queue))` restores
///   `pending_rebind` (prompt reopened from Settings / the usual
///   prompt, placeholders shown); `Ok(None)` is no queue; `Err`
///   is a corrupt/hostile/future-version file — drop it (clear
///   the file, tell the user widgets could not be restored),
///   never partially apply it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WidgetRebindQueue {
    /// Specs in prompt order (head = next to restore).
    pub widgets: Vec<ExportedWidget>,
    pub saved_at_unix: i64,
}

impl WidgetRebindQueue {
    pub fn new(widgets: Vec<ExportedWidget>, saved_at_unix: i64) -> Result<WidgetRebindQueue> {
        let queue = WidgetRebindQueue {
            widgets,
            saved_at_unix,
        };
        queue.validate()?;
        Ok(queue)
    }

    /// Build the queue to persist from the shell's live state:
    /// the in-flight spec (already removed from `pending` when
    /// its bind started) goes back at the head unless it is
    /// already queued, so a crash mid-bind re-prompts it.
    pub fn from_pending(
        pending: &[ExportedWidget],
        in_flight: Option<&ExportedWidget>,
        saved_at_unix: i64,
    ) -> Result<WidgetRebindQueue> {
        let mut widgets = Vec::with_capacity(pending.len() + 1);
        if let Some(spec) = in_flight {
            if !pending.contains(spec) {
                widgets.push(spec.clone());
            }
        }
        widgets.extend(pending.iter().cloned());
        WidgetRebindQueue::new(widgets, saved_at_unix)
    }

    pub fn is_empty(&self) -> bool {
        self.widgets.is_empty()
    }

    pub fn validate(&self) -> Result<()> {
        check_timestamp(self.saved_at_unix, "saved_at_unix")?;
        validate_rebind_specs(&self.widgets)
    }

    /// Encode, validating first: the fields are public (the shell
    /// mutates the queue), so a hand-built invalid queue is an
    /// error here, not a bad file on disk.
    pub fn encode(&self) -> Result<String> {
        self.validate()?;
        let mut out = String::new();
        Json::Obj(vec![
            ("format".into(), Json::Str(REBIND_FORMAT.into())),
            ("version".into(), Json::Int(REBIND_FORMAT_VERSION)),
            ("saved_at_unix".into(), Json::Int(self.saved_at_unix)),
            (
                "widgets".into(),
                Json::Arr(self.widgets.iter().map(exported_widget_json).collect()),
            ),
        ])
        .write(&mut out);
        out.push('\n');
        if out.len() > MAX_EXPORT_BYTES {
            return Err(PersistError::Invalid("rebind queue too large".into()));
        }
        Ok(out)
    }

    /// Decode and fully validate. All-or-nothing: any hostile or
    /// corrupt content (wrong format, future version, host ids,
    /// forbidden history keys, duplicate/overlapping/out-of-bounds
    /// specs, oversize input) is an `Err` and no partial queue is
    /// returned. Unknown fields are ignored within the version,
    /// as elsewhere in the format.
    pub fn decode(text: &str) -> Result<WidgetRebindQueue> {
        if text.len() > MAX_IMPORT_BYTES {
            return Err(PersistError::Parse("input too large".into()));
        }
        let json = Parser::parse(text)?;
        json.as_obj()?;
        reject_forbidden_keys(&json, "rebind queue")?;
        let format = json
            .get("format")
            .map(|f| f.as_str())
            .transpose()?
            .unwrap_or("");
        if format != REBIND_FORMAT {
            return Err(PersistError::WrongFormat(format.to_string()));
        }
        let version = json
            .get("version")
            .ok_or_else(|| PersistError::Parse("version missing".into()))?
            .as_int()?;
        if version != REBIND_FORMAT_VERSION {
            return Err(PersistError::UnsupportedVersion(version));
        }
        let saved_at_unix = check_timestamp(
            json.get("saved_at_unix")
                .ok_or_else(|| PersistError::Parse("saved_at_unix missing".into()))?
                .as_int()?,
            "saved_at_unix",
        )?;
        let widgets_json = json
            .get("widgets")
            .ok_or_else(|| PersistError::Parse("widgets missing".into()))?
            .as_arr()?;
        if widgets_json.len() > MAX_REBIND_SPECS {
            return Err(PersistError::Invalid("too many rebind specs".into()));
        }
        let mut widgets = Vec::with_capacity(widgets_json.len());
        for widget_json in widgets_json {
            widget_json.as_obj()?;
            reject_forbidden_keys(widget_json, "rebind spec")?;
            let (spec, app_widget_id) = widget_spec_from_json(widget_json)?;
            if app_widget_id.is_some() {
                return Err(PersistError::Invalid(
                    "rebind spec carries app_widget_id".into(),
                ));
            }
            widgets.push(spec);
        }
        WidgetRebindQueue::new(widgets, saved_at_unix)
    }
}

/// Persist the rebind queue atomically (tmp + fsync + rename, via
/// [`atomic_write`]). An empty queue encodes fine, but the shell
/// should [`clear_rebind_queue`] instead so "no file" stays the
/// single representation of "nothing pending".
pub fn save_rebind_queue(path: &Path, queue: &WidgetRebindQueue) -> Result<()> {
    atomic_write(path, queue.encode()?.as_bytes())
}

/// Load the rebind queue: `Ok(None)` when no file exists (nothing
/// pending), `Err` when the file exists but is corrupt, hostile
/// or from a future version — the shell drops and clears it then,
/// layout untouched. A present-but-empty queue decodes as
/// `Ok(Some(empty))`; treat it as nothing pending and clear it.
pub fn load_rebind_queue(path: &Path) -> Result<Option<WidgetRebindQueue>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(WidgetRebindQueue::decode(&text)?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(PersistError::Io(e)),
    }
}

/// Delete the rebind queue file. Idempotent: clearing a queue
/// that was never saved is not an error.
pub fn clear_rebind_queue(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(PersistError::Io(e)),
    }
}

// ---------- files ----------

/// Write `bytes` to `path` atomically: tmp file in the same directory,
/// fsync, rename over the target, fsync the directory. A crash leaves
/// either the old or the new file, never a torn one.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(
        ".{}.tmp-{}",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("file"),
        std::process::id()
    ));
    {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    fs::rename(&tmp, path)?;
    #[cfg(unix)]
    {
        if let Ok(dir_file) = fs::File::open(dir) {
            let _ = dir_file.sync_all();
        }
    }
    Ok(())
}

fn backup_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".bak");
    PathBuf::from(name)
}

/// Save layout, keeping the previous file as `<path>.bak`.
pub fn save_layout(path: &Path, layout: &Layout, settings: &Settings) -> Result<()> {
    if path.exists() {
        // Best-effort backup rotation; the atomic write below is the
        // part that must not fail silently.
        let _ = fs::copy(path, backup_path(path));
    }
    atomic_write(path, encode_layout(layout, settings).as_bytes())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadSource {
    Main,
    Backup,
}

pub struct LoadedLayout {
    pub layout: Layout,
    pub settings: Settings,
    pub source: LoadSource,
    /// Why the main file was rejected, when the backup was used.
    pub main_error: Option<String>,
}

/// Load layout, falling back to `.bak` if the main file is missing or
/// corrupt. Errors only when both are unusable.
pub fn load_layout(path: &Path) -> Result<LoadedLayout> {
    let main_result = fs::read_to_string(path)
        .map_err(PersistError::Io)
        .and_then(|text| decode_layout(&text));
    match main_result {
        Ok((layout, settings)) => Ok(LoadedLayout {
            layout,
            settings,
            source: LoadSource::Main,
            main_error: None,
        }),
        Err(main_error) => {
            let backup_text = fs::read_to_string(backup_path(path))?;
            let (layout, settings) = decode_layout(&backup_text)?;
            Ok(LoadedLayout {
                layout,
                settings,
                source: LoadSource::Backup,
                main_error: Some(main_error.to_string()),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Loc;

    fn sample() -> (Layout, Settings) {
        let mut layout = Layout::new(GridSpec::default()).unwrap();
        let mail = AppId::new(
            "com.example.mail",
            "com.example.mail.Main",
            ProfileId::PERSONAL,
        )
        .unwrap();
        let work_mail =
            AppId::new("com.example.mail", "com.example.mail.Main", ProfileId(10)).unwrap();
        let maps = AppId::new(
            "com.example.maps",
            "com.example.maps.Main",
            ProfileId::PERSONAL,
        )
        .unwrap();
        let notes = AppId::new(
            "com.example.notes",
            "com.example.notes.Main",
            ProfileId::PERSONAL,
        )
        .unwrap();
        layout
            .place_app(
                Loc::Home {
                    page: 0,
                    col: 0,
                    row: 0,
                },
                mail,
            )
            .unwrap();
        layout
            .place_app(
                Loc::Home {
                    page: 0,
                    col: 1,
                    row: 0,
                },
                maps,
            )
            .unwrap();
        layout
            .place_app(
                Loc::Home {
                    page: 0,
                    col: 2,
                    row: 0,
                },
                notes,
            )
            .unwrap();
        layout
            .drop_on(
                Loc::Home {
                    page: 0,
                    col: 2,
                    row: 0,
                },
                Loc::Home {
                    page: 0,
                    col: 1,
                    row: 0,
                },
                "Narzędzia \"x\" \\ /",
            )
            .unwrap();
        layout.place_app(Loc::Dock { slot: 0 }, work_mail).unwrap();
        layout
            .place(
                Loc::Home {
                    page: 0,
                    col: 3,
                    row: 0,
                },
                Placement::Shortcut(ShortcutPlacement {
                    app: AppId::new(
                        "com.example.mail",
                        "com.example.mail.Main",
                        ProfileId::PERSONAL,
                    )
                    .unwrap(),
                    shortcut_id: "compose".into(),
                    label: "Compose".into(),
                }),
            )
            .unwrap();
        layout
            .place_widget(WidgetPlacement {
                app_widget_id: 7,
                provider_package: "com.example.clock".into(),
                provider_class: "com.example.clock.ClockWidget".into(),
                profile: ProfileId(10),
                page: 0,
                col: 0,
                row: 1,
                span_cols: 4,
                span_rows: 2,
            })
            .unwrap();
        let mut settings = Settings {
            drawer_sort: DrawerSort::ProfileThenAlphabetical,
            show_home_labels: false,
            show_drawer_labels: true,
            icon_shape: IconShape::Squircle,
            themed_icons: true,
            badges_enabled: true,
            badge_numbers: false,
            icon_pack: Some("com.example.iconpack".into()),
            icon_overrides: BTreeMap::new(),
            show_options_buttons: true,
        };
        settings.icon_overrides.insert(
            AppId::new(
                "com.example.mail",
                "com.example.mail.Main",
                ProfileId::PERSONAL,
            )
            .unwrap(),
            "mail_alt".into(),
        );
        (layout, settings)
    }

    #[test]
    fn round_trip() {
        let (layout, settings) = sample();
        let text = encode_layout(&layout, &settings);
        let (decoded, decoded_settings) = decode_layout(&text).unwrap();
        assert_eq!(decoded, layout);
        assert_eq!(decoded_settings, settings);
        // Encoding is canonical: re-encode is byte-identical.
        assert_eq!(encode_layout(&decoded, &decoded_settings), text);
    }

    #[test]
    fn export_round_trip() {
        let (layout, settings) = sample();
        let text = encode_export(&layout, &settings, 1_767_000_000);
        assert!(text.contains("rustyhome-export"));
        // M3: widget host ids never travel. The layout round-trips
        // minus bound widgets; the widget arrives as a portable spec.
        assert!(!text.contains("app_widget_id"), "{text}");
        let bundle = decode_export_bundle(&text).unwrap();
        let mut expected = layout.clone();
        expected.widgets.clear();
        assert_eq!(bundle.layout, expected);
        assert_eq!(bundle.settings, settings);
        assert_eq!(bundle.envelope_version, EXPORT_FORMAT_VERSION);
        assert_eq!(bundle.widgets.len(), 1);
        assert_eq!(
            bundle.widgets[0],
            ExportedWidget::from_placement(&layout.widgets[0])
        );
        // Legacy decode: same layout, widgets empty by design.
        let (decoded, _) = decode_export(&text).unwrap();
        assert_eq!(decoded, expected);
        assert!(decode_export(&encode_layout(&layout, &settings)).is_err());
        // The local layout file still carries the host id.
        assert!(encode_layout(&layout, &settings).contains("app_widget_id"));
    }

    #[test]
    fn rejects_wrong_format_and_future_version() {
        assert!(matches!(
            decode_layout(r#"{"format":"other","version":1}"#),
            Err(PersistError::WrongFormat(_))
        ));
        let (layout, settings) = sample();
        let text = encode_layout(&layout, &settings);
        assert!(text.contains("\"version\":2"));
        let future = text.replace("\"version\":2", "\"version\":3");
        assert!(matches!(
            decode_layout(&future),
            Err(PersistError::UnsupportedVersion(3))
        ));
        let zero = text.replace("\"version\":2", "\"version\":0");
        assert!(matches!(
            decode_layout(&zero),
            Err(PersistError::UnsupportedVersion(0))
        ));
    }

    #[test]
    fn decodes_v1_with_m2_fields_defaulted() {
        // A literal M1-era file: no widgets, no shortcuts, old settings.
        let v1 = r#"{"format":"rustyhome-layout","version":1,
          "grid":{"cols":4,"rows":5,"dock":4},
          "pages":[[{"col":0,"row":0,"app":{"package":"a.a","class":"a.a.Main","profile":0}},
                    {"col":1,"row":0,"folder":1}]],
          "dock":[null,null,null,null],
          "folders":[{"id":1,"name":"Tools","items":[
            {"package":"b.b","class":"b.b.Main","profile":0},
            {"package":"c.c","class":"c.c.Main","profile":10}]}],
          "next_folder_id":2,
          "settings":{"drawer_sort":"alphabetical","show_home_labels":true,
                      "show_drawer_labels":true,"icon_shape":"circle",
                      "themed_icons":false}}"#;
        let (layout, settings) = decode_layout(v1).unwrap();
        assert!(layout.widgets.is_empty());
        assert_eq!(settings, Settings::default());
        layout.validate().unwrap();
        // Re-encoding upgrades to v2 and round-trips.
        let upgraded = encode_layout(&layout, &settings);
        assert!(upgraded.contains("\"version\":2"));
        assert!(upgraded.contains("\"widgets\":[]"));
        let (decoded, decoded_settings) = decode_layout(&upgraded).unwrap();
        assert_eq!(decoded, layout);
        assert_eq!(decoded_settings, settings);
        // A v1 export envelope wrapping a v1 layout also decodes.
        let export_v1 = format!(
            "{{\"format\":\"rustyhome-export\",\"version\":1,\
             \"manifest\":{{\"app\":\"rustyhome\"}},\"layout\":{v1}}}"
        );
        let (decoded, _) = decode_export(&export_v1).unwrap();
        assert_eq!(decoded, layout);
    }

    #[test]
    fn rejects_overlapping_widgets_and_cells_under_widgets() {
        let base = |widgets: &str, pages: &str| {
            format!(
                "{{\"format\":\"rustyhome-layout\",\"version\":2,\
                 \"grid\":{{\"cols\":4,\"rows\":5,\"dock\":4}},\
                 \"pages\":{pages},\"dock\":[null,null,null,null],\
                 \"folders\":[],\"widgets\":{widgets},\"next_folder_id\":1}}"
            )
        };
        let widget = |id: i32, col: u8, row: u8| {
            format!(
                "{{\"app_widget_id\":{id},\"provider_package\":\"w.w\",\
                 \"provider_class\":\"w.w.Widget\",\"profile\":0,\"page\":0,\
                 \"col\":{col},\"row\":{row},\"span_cols\":2,\"span_rows\":2}}"
            )
        };
        // Two widgets overlapping each other.
        let text = base(
            &format!("[{},{}]", widget(1, 0, 0), widget(2, 1, 1)),
            "[[]]",
        );
        assert!(decode_layout(&text).is_err());
        // Duplicate widget id.
        let text = base(
            &format!("[{},{}]", widget(1, 0, 0), widget(1, 2, 2)),
            "[[]]",
        );
        assert!(decode_layout(&text).is_err());
        // App cell under a widget.
        let text = base(
            &format!("[{}]", widget(1, 0, 0)),
            "[[{\"col\":1,\"row\":1,\"app\":{\"package\":\"a.a\",\
              \"class\":\"a.a.Main\",\"profile\":0}}]]",
        );
        assert!(decode_layout(&text).is_err());
        // Widget past the grid edge / on a missing page.
        let text = base(&format!("[{}]", widget(1, 3, 0)), "[[]]");
        assert!(decode_layout(&text).is_err());
        let text = base(
            &format!("[{}]", widget(1, 0, 0).replace("\"page\":0", "\"page\":3")),
            "[[]]",
        );
        assert!(decode_layout(&text).is_err());
        // The non-overlapping version decodes.
        let text = base(
            &format!("[{},{}]", widget(1, 0, 0), widget(2, 2, 2)),
            "[[]]",
        );
        let (layout, _) = decode_layout(&text).unwrap();
        assert_eq!(layout.widgets.len(), 2);
    }

    #[test]
    fn rejects_corrupt_and_oversized() {
        assert!(decode_layout("{not json").is_err());
        assert!(decode_layout("").is_err());
        assert!(decode_layout(&" ".repeat(MAX_INPUT_BYTES + 1)).is_err());
        // Duplicate cell.
        let dup = r#"{"format":"rustyhome-layout","version":1,"grid":{"cols":4,"rows":5,"dock":4},
          "pages":[[{"col":0,"row":0,"app":{"package":"a.a","class":"a.a.Main","profile":0}},
                    {"col":0,"row":0,"app":{"package":"b.b","class":"b.b.Main","profile":0}}]],
          "dock":[null,null,null,null],"folders":[],"next_folder_id":1}"#;
        assert!(decode_layout(dup).is_err());
        // Folder referenced but not defined.
        let orphan = r#"{"format":"rustyhome-layout","version":1,"grid":{"cols":4,"rows":5,"dock":4},
          "pages":[[{"col":0,"row":0,"folder":7}]],"dock":[null,null,null,null],
          "folders":[],"next_folder_id":8}"#;
        assert!(decode_layout(orphan).is_err());
    }

    #[test]
    fn unknown_fields_ignored_missing_settings_default() {
        let text = r#"{"format":"rustyhome-layout","version":1,"future_field":{"x":1},
          "grid":{"cols":4,"rows":5,"dock":4},"pages":[[]],
          "dock":[null,null,null,null],"folders":[],"next_folder_id":1}"#;
        let (layout, settings) = decode_layout(text).unwrap();
        assert_eq!(layout.pages.len(), 1);
        assert_eq!(settings, Settings::default());
    }

    #[test]
    fn save_load_and_backup_fallback() {
        let dir = std::env::temp_dir().join(format!("rustyhome-core-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("layout.json");
        let (layout, settings) = sample();
        save_layout(&path, &layout, &settings).unwrap();
        // Second save rotates the first into .bak.
        let mut changed = layout.clone();
        changed.add_page();
        save_layout(&path, &changed, &settings).unwrap();
        let loaded = load_layout(&path).unwrap();
        assert_eq!(loaded.source, LoadSource::Main);
        assert_eq!(loaded.layout.pages.len(), 2);
        // Corrupt the main file: backup (1 page) must load.
        fs::write(&path, b"{torn").unwrap();
        let loaded = load_layout(&path).unwrap();
        assert_eq!(loaded.source, LoadSource::Backup);
        assert_eq!(loaded.layout.pages.len(), 1);
        assert!(loaded.main_error.is_some());
        let _ = fs::remove_dir_all(&dir);
    }
}
