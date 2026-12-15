//! Layout persistence: versioned JSON, atomic writes, backup fallback,
//! export/import bundle shape.
//!
//! Format v2 (canonical JSON, one file in `filesDir`, never backed up
//! to cloud — see D5 in docs/PLAN.md):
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
//! Version 1 files (no widgets, no shortcut placements, no M2
//! settings) still decode, with the new fields defaulted; encoding
//! always writes v2. The reader is tolerant within that: v2 fields
//! found in a v1 file are kept rather than silently dropped, and
//! re-encode as v2.
//!
//! Rules: unknown fields are ignored (forward-compatible within a
//! version), a higher `version` is refused rather than guessed at,
//! sizes are capped before allocation, and the decoded layout must
//! pass [`Layout::validate`] (which rejects overlapping widgets,
//! duplicate widget ids, and cells under widgets). Writes are
//! tmp-file + fsync + rename + directory fsync; the previous file is
//! kept as `.bak` and load falls back to it. Export wraps the same
//! layout object in a `rustyhome-export` envelope; the SAF flow puts
//! that JSON in a ZIP with a manifest (RESEARCH.md §8).

use crate::model::{
    AppId, DrawerSort, Folder, FolderId, GridSpec, IconShape, Layout, Page, Placement, ProfileId,
    Settings, ShortcutPlacement, WidgetPlacement,
};
use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const LAYOUT_FORMAT: &str = "rustyhome-layout";
pub const EXPORT_FORMAT: &str = "rustyhome-export";
pub const FORMAT_VERSION: i64 = 2;
/// Oldest format version this build can still read.
const MIN_FORMAT_VERSION: i64 = 1;
const MAX_INPUT_BYTES: usize = 4 * 1024 * 1024;
const MAX_PAGES: usize = 64;
const MAX_FOLDERS: usize = 1024;
const MAX_FOLDER_ITEMS: usize = 256;
const MAX_WIDGETS: usize = 1024;
const MAX_ICON_OVERRIDES: usize = 1024;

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
}

impl<'a> Parser<'a> {
    fn parse(input: &'a str) -> Result<Json> {
        if input.len() > MAX_INPUT_BYTES {
            return Err(PersistError::Parse("input too large".into()));
        }
        let mut parser = Parser {
            bytes: input.as_bytes(),
            pos: 0,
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
                    pairs.push((key, value));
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
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
            self.pos += 1;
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
                                    let combined = 0x10000
                                        + ((cp - 0xD800) << 10)
                                        + (low.wrapping_sub(0xDC00) & 0x3FF);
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
                _ => {
                    // Copy one UTF-8 char verbatim.
                    let rest = std::str::from_utf8(&self.bytes[self.pos..])
                        .map_err(|_| PersistError::Parse("invalid utf-8".into()))?;
                    let ch = rest
                        .chars()
                        .next()
                        .ok_or_else(|| PersistError::Parse("unterminated string".into()))?;
                    if (ch as u32) < 0x20 {
                        return Err(PersistError::Parse("control char in string".into()));
                    }
                    out.push(ch);
                    self.pos += ch.len_utf8();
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

fn widget_json(widget: &WidgetPlacement) -> Json {
    Json::Obj(vec![
        (
            "app_widget_id".into(),
            Json::Int(widget.app_widget_id as i64),
        ),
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
    ])
}

fn widget_from_json(json: &Json) -> Result<WidgetPlacement> {
    let app_widget_id = json
        .get("app_widget_id")
        .ok_or_else(|| PersistError::Parse("widget.app_widget_id missing".into()))?
        .as_int()?;
    let app_widget_id = i32::try_from(app_widget_id)
        .map_err(|_| PersistError::Invalid("app_widget_id out of range".into()))?;
    let page = json
        .get("page")
        .ok_or_else(|| PersistError::Parse("widget.page missing".into()))?
        .as_int()?;
    let page =
        usize::try_from(page).map_err(|_| PersistError::Invalid("widget.page < 0".into()))?;
    let widget = WidgetPlacement {
        app_widget_id,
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
    widget
        .validate()
        .map_err(|e| PersistError::Invalid(e.to_string()))?;
    Ok(widget)
}

fn layout_json(layout: &Layout, settings: &Settings) -> Json {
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
        (
            "widgets".into(),
            Json::Arr(layout.widgets.iter().map(widget_json).collect()),
        ),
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

fn layout_from_json(json: &Json) -> Result<(Layout, Settings)> {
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
        let mut page = Page::default();
        for cell in page_json.as_arr()? {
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

    let mut widgets = Vec::new();
    if let Some(widgets_json) = json.get("widgets") {
        let widgets_json = widgets_json.as_arr()?;
        if widgets_json.len() > MAX_WIDGETS {
            return Err(PersistError::Invalid("too many widgets".into()));
        }
        for widget_json in widgets_json {
            widgets.push(widget_from_json(widget_json)?);
        }
    }

    let max_folder_id = folders.keys().map(|id| id.0).max().unwrap_or(0);
    let next_folder_id = match json.get("next_folder_id") {
        Some(n) => {
            let n = n.as_int()?;
            if n < 1 {
                return Err(PersistError::Invalid("next_folder_id < 1".into()));
            }
            (n as u64).max(max_folder_id + 1)
        }
        None => max_folder_id + 1,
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
                settings
                    .icon_overrides
                    .insert(app_from_json(app)?, drawable.to_string());
            }
        }
    }
    Ok((layout, settings))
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

pub fn encode_layout(layout: &Layout, settings: &Settings) -> String {
    let mut out = String::new();
    layout_json(layout, settings).write(&mut out);
    out.push('\n');
    out
}

pub fn decode_layout(text: &str) -> Result<(Layout, Settings)> {
    layout_from_json(&Parser::parse(text)?)
}

/// Export bundle: the layout object plus a manifest. M2 wraps this in
/// a ZIP via SAF; the JSON shape is fixed now so imports stay stable.
/// Search history, logs and notification data are never exported.
pub fn encode_export(layout: &Layout, settings: &Settings, exported_at_unix: i64) -> String {
    let bundle = Json::Obj(vec![
        ("format".into(), Json::Str(EXPORT_FORMAT.into())),
        ("version".into(), Json::Int(FORMAT_VERSION)),
        (
            "manifest".into(),
            Json::Obj(vec![
                ("app".into(), Json::Str("rustyhome".into())),
                ("kind".into(), Json::Str("layout-export".into())),
                ("exported_at_unix".into(), Json::Int(exported_at_unix)),
            ]),
        ),
        ("layout".into(), layout_json(layout, settings)),
    ]);
    let mut out = String::new();
    bundle.write(&mut out);
    out.push('\n');
    out
}

pub fn decode_export(text: &str) -> Result<(Layout, Settings)> {
    let json = Parser::parse(text)?;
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
    if !(MIN_FORMAT_VERSION..=FORMAT_VERSION).contains(&version) {
        return Err(PersistError::UnsupportedVersion(version));
    }
    let layout = json
        .get("layout")
        .ok_or_else(|| PersistError::Parse("layout missing".into()))?;
    layout_from_json(layout)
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
        let (decoded, _) = decode_export(&text).unwrap();
        assert_eq!(decoded, layout);
        assert!(decode_export(&encode_layout(&layout, &settings)).is_err());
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
