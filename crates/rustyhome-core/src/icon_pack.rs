//! ADW-style icon-pack `appfilter.xml` parsing.
//!
//! Icon packs ship an `appfilter.xml` mapping app components to
//! drawable names, plus optional masking assets for unthemed icons:
//!
//! ```xml
//! <resources>
//!   <iconback img1="iconback" />
//!   <iconmask img1="iconmask" />
//!   <iconupon img1="iconupon" />
//!   <scale factor="0.8" />
//!   <item component="ComponentInfo{com.example.mail/com.example.mail.Main}"
//!         drawable="mail" />
//! </resources>
//! ```
//!
//! The file comes from a third-party APK, i.e. untrusted input, so
//! the parser is a tolerant hand-rolled scanner: malformed XML never
//! panics and never errors — unparseable tags are skipped and
//! whatever could be read is returned. Entry count, key/value
//! lengths and scanned input size are capped. Zero dependencies, no
//! I/O: the platform layer reads the XML out of the pack APK and
//! hands the text in.

use std::collections::BTreeMap;

/// Cap on mapping entries kept; real packs have a few thousand.
pub const MAX_APPFILTER_ENTRIES: usize = 20_000;
/// Cap on input scanned; anything past this is ignored.
pub const MAX_APPFILTER_BYTES: usize = 16 * 1024 * 1024;
const MAX_COMPONENT_LEN: usize = 1024;
const MAX_DRAWABLE_LEN: usize = 256;

#[derive(Clone, Debug, PartialEq)]
pub struct AppFilter {
    /// Component (`package/class`, class fully qualified) -> drawable
    /// name in the pack. On duplicate components the last entry wins.
    pub mapping: BTreeMap<String, String>,
    /// Background drawable drawn behind unthemed icons.
    pub iconback: Option<String>,
    /// Mask drawable applied to unthemed icons.
    pub iconmask: Option<String>,
    /// Foreground/overlay drawable drawn over unthemed icons.
    pub iconupon: Option<String>,
    /// Scale factor for unthemed icons inside the mask; 1.0 when the
    /// pack does not specify a usable one.
    pub scale: f32,
}

impl Default for AppFilter {
    fn default() -> Self {
        AppFilter {
            mapping: BTreeMap::new(),
            iconback: None,
            iconmask: None,
            iconupon: None,
            scale: 1.0,
        }
    }
}

impl AppFilter {
    /// Drawable for a `package/class` component (the
    /// [`crate::model::AppId::component`] form), if the pack themes it.
    pub fn drawable_for(&self, component: &str) -> Option<&str> {
        self.mapping.get(component).map(|s| s.as_str())
    }

    pub fn is_empty(&self) -> bool {
        self.mapping.is_empty()
    }
}

/// Parse `appfilter.xml` text. Infallible by design (see module
/// docs): garbage in, best-effort [`AppFilter`] out.
pub fn parse_appfilter(xml: &str) -> AppFilter {
    let mut filter = AppFilter::default();
    let mut scale_seen = false;
    let bytes = &xml.as_bytes()[..xml.len().min(MAX_APPFILTER_BYTES)];
    let mut pos = 0;
    while pos < bytes.len() {
        // Find the next tag open.
        let Some(open) = find_byte(bytes, pos, b'<') else {
            break;
        };
        // Comments, processing instructions, doctype: skip wholesale.
        if bytes[open..].starts_with(b"<!--") {
            match find_subslice(bytes, open + 4, b"-->") {
                Some(end) => {
                    pos = end + 3;
                    continue;
                }
                None => break,
            }
        }
        if matches!(bytes.get(open + 1), Some(b'?' | b'!')) {
            match find_byte(bytes, open, b'>') {
                Some(end) => {
                    pos = end + 1;
                    continue;
                }
                None => break,
            }
        }
        // Tag name (closing tags start with '/'; they carry no data).
        let mut cursor = open + 1;
        let closing = bytes.get(cursor) == Some(&b'/');
        if closing {
            cursor += 1;
        }
        let name_start = cursor;
        while cursor < bytes.len()
            && (bytes[cursor].is_ascii_alphanumeric() || matches!(bytes[cursor], b'_' | b'-'))
        {
            cursor += 1;
        }
        let name = &bytes[name_start..cursor];
        // Attributes up to '>' (quoted values may contain '>').
        let (attrs, next) = parse_attrs(bytes, cursor);
        pos = next;
        if closing || name.is_empty() {
            continue;
        }
        match name {
            b"item" => {
                if filter.mapping.len() >= MAX_APPFILTER_ENTRIES {
                    continue;
                }
                let (Some(component), Some(drawable)) =
                    (attr(&attrs, "component"), attr(&attrs, "drawable"))
                else {
                    continue;
                };
                if let (Some(component), Some(drawable)) =
                    (normalize_component(component), normalize_drawable(drawable))
                {
                    filter.mapping.insert(component, drawable);
                }
            }
            b"iconback" => set_once(&mut filter.iconback, mask_drawable(&attrs)),
            b"iconmask" => set_once(&mut filter.iconmask, mask_drawable(&attrs)),
            b"iconupon" => set_once(&mut filter.iconupon, mask_drawable(&attrs)),
            b"scale"
                if !scale_seen => {
                    if let Some(factor) = attr(&attrs, "factor") {
                        if let Ok(value) = factor.trim().parse::<f32>() {
                            // Packs use ~0.7-1.0; anything wild is a
                            // broken pack, keep the default.
                            if value.is_finite() && value > 0.0 && value <= 4.0 {
                                filter.scale = value;
                                scale_seen = true;
                            }
                        }
                    }
                }
            _ => {}
        }
    }
    filter
}

fn set_once(slot: &mut Option<String>, value: Option<String>) {
    if slot.is_none() {
        *slot = value;
    }
}

/// `img1` is the ADW attribute; some packs use plain `img`.
fn mask_drawable(attrs: &[(String, String)]) -> Option<String> {
    attr(attrs, "img1")
        .or_else(|| attr(attrs, "img"))
        .and_then(normalize_drawable)
}

fn attr<'a>(attrs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

/// `ComponentInfo{pkg/class}` (or bare `pkg/class`) -> `pkg/class`
/// with the short class form (`pkg/.Main`) expanded, matching
/// `AppId::component`. `None` for anything that is not a plausible
/// component.
fn normalize_component(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let inner = raw
        .strip_prefix("ComponentInfo{")
        .and_then(|rest| rest.strip_suffix('}'))
        .unwrap_or(raw);
    let (package, class) = inner.split_once('/')?;
    let package = package.trim();
    let class = class.trim();
    if package.is_empty()
        || class.is_empty()
        || package.len() > MAX_COMPONENT_LEN
        || class.len() > MAX_COMPONENT_LEN
        || package.contains(char::is_whitespace)
        || class.contains(char::is_whitespace)
        || class.contains('/')
    {
        return None;
    }
    let class = if let Some(rest) = class.strip_prefix('.') {
        format!("{package}.{rest}")
    } else {
        class.to_string()
    };
    Some(format!("{package}/{class}"))
}

/// Drawable names, with an `@drawable/` resource prefix stripped.
fn normalize_drawable(raw: &str) -> Option<String> {
    let name = raw.trim().strip_prefix("@drawable/").unwrap_or(raw.trim());
    if name.is_empty()
        || name.len() > MAX_DRAWABLE_LEN
        || name.contains(char::is_whitespace)
        || name.contains('/')
    {
        return None;
    }
    Some(name.to_string())
}

/// Parse attributes starting after a tag name. Returns the attributes
/// found and the position just past the closing `>` (or end of
/// input). Tolerates single/double quotes, unquoted values, stray
/// slashes and truncated tags.
fn parse_attrs(bytes: &[u8], mut pos: usize) -> (Vec<(String, String)>, usize) {
    let mut attrs = Vec::new();
    while pos < bytes.len() {
        // Skip whitespace and the self-closing slash.
        while pos < bytes.len() && (bytes[pos].is_ascii_whitespace() || bytes[pos] == b'/') {
            pos += 1;
        }
        match bytes.get(pos) {
            None => break,
            Some(b'>') => return (attrs, pos + 1),
            Some(_) => {}
        }
        // Attribute name.
        let name_start = pos;
        while pos < bytes.len()
            && !bytes[pos].is_ascii_whitespace()
            && !matches!(bytes[pos], b'=' | b'>' | b'/')
        {
            pos += 1;
        }
        let name = String::from_utf8_lossy(&bytes[name_start..pos]).into_owned();
        while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if bytes.get(pos) != Some(&b'=') {
            // Valueless attribute; keep scanning.
            continue;
        }
        pos += 1;
        while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        let value = match bytes.get(pos) {
            Some(&quote @ (b'"' | b'\'')) => {
                pos += 1;
                let value_start = pos;
                while pos < bytes.len() && bytes[pos] != quote {
                    pos += 1;
                }
                let raw = &bytes[value_start..pos];
                if pos < bytes.len() {
                    pos += 1; // closing quote
                }
                decode_entities(&String::from_utf8_lossy(raw))
            }
            _ => {
                let value_start = pos;
                while pos < bytes.len()
                    && !bytes[pos].is_ascii_whitespace()
                    && !matches!(bytes[pos], b'>' | b'/')
                {
                    pos += 1;
                }
                decode_entities(&String::from_utf8_lossy(&bytes[value_start..pos]))
            }
        };
        if !name.is_empty() && attrs.len() < 32 {
            attrs.push((name, value));
        }
    }
    (attrs, pos)
}

/// Decode the XML entities that can appear in attribute values.
/// Unknown entities are left as-is.
fn decode_entities(raw: &str) -> String {
    if !raw.contains('&') {
        return raw.to_string();
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        let Some(semi) = after.find(';') else {
            out.push('&');
            rest = after;
            continue;
        };
        let entity = &after[..semi];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => entity
                .strip_prefix("#x")
                .or_else(|| entity.strip_prefix("#X"))
                .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                .or_else(|| {
                    entity
                        .strip_prefix('#')
                        .and_then(|dec| dec.parse::<u32>().ok())
                })
                .and_then(char::from_u32),
        };
        match decoded {
            Some(ch) => {
                out.push(ch);
                rest = &after[semi + 1..];
            }
            None => {
                out.push('&');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

fn find_byte(bytes: &[u8], from: usize, needle: u8) -> Option<usize> {
    bytes[from..]
        .iter()
        .position(|&b| b == needle)
        .map(|offset| from + offset)
}

fn find_subslice(bytes: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    if from >= bytes.len() || needle.len() > bytes.len() - from {
        return None;
    }
    bytes[from..]
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|offset| from + offset)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<resources>
    <!-- a comment with a fake <item component="ComponentInfo{x.y/x.y.Main}" drawable="nope" /> -->
    <iconback img1="iconback" />
    <iconmask img1="@drawable/iconmask" />
    <iconupon img1="iconupon" />
    <scale factor="0.8" />
    <item component="ComponentInfo{com.example.mail/com.example.mail.Main}" drawable="mail" />
    <item component="ComponentInfo{com.example.maps/.MapsActivity}" drawable="maps" />
    <item component="com.example.notes/com.example.notes.Main" drawable='notes' />
</resources>"#;

    #[test]
    fn parses_typical_appfilter() {
        let filter = parse_appfilter(SAMPLE);
        assert_eq!(filter.mapping.len(), 3);
        assert_eq!(
            filter.drawable_for("com.example.mail/com.example.mail.Main"),
            Some("mail")
        );
        // Short class form expanded.
        assert_eq!(
            filter.drawable_for("com.example.maps/com.example.maps.MapsActivity"),
            Some("maps")
        );
        assert_eq!(
            filter.drawable_for("com.example.notes/com.example.notes.Main"),
            Some("notes")
        );
        assert_eq!(filter.iconback.as_deref(), Some("iconback"));
        assert_eq!(filter.iconmask.as_deref(), Some("iconmask"));
        assert_eq!(filter.iconupon.as_deref(), Some("iconupon"));
        assert_eq!(filter.scale, 0.8);
    }

    #[test]
    fn defaults_when_masking_absent() {
        let filter = parse_appfilter("<resources></resources>");
        assert!(filter.is_empty());
        assert_eq!(filter.iconback, None);
        assert_eq!(filter.scale, 1.0);
        assert_eq!(parse_appfilter(""), AppFilter::default());
        assert_eq!(parse_appfilter("not xml at all"), AppFilter::default());
    }

    #[test]
    fn malformed_input_never_panics_and_keeps_what_it_can() {
        for garbage in [
            "<",
            "<item",
            "<item component=",
            "<item component=\"ComponentInfo{a.b/a.b.Main}\" drawable=\"x\"",
            "<!-- unterminated",
            "<item component='ComponentInfo{a.b/a.b.Main}' drawable='y' /",
            "\u{0}\u{fffd}<><//><item/>",
            "<scale factor=\"banana\" /><scale factor=\"-2\" /><scale factor=\"99\" />",
        ] {
            let filter = parse_appfilter(garbage);
            assert!(filter.scale > 0.0 && filter.scale <= 4.0, "{garbage:?}");
        }
        // The truncated-but-readable item is kept.
        let filter =
            parse_appfilter("<item component=\"ComponentInfo{a.b/a.b.Main}\" drawable=\"x\"");
        assert_eq!(filter.drawable_for("a.b/a.b.Main"), Some("x"));
        // Broken scale values leave the default.
        assert_eq!(parse_appfilter("<scale factor=\"banana\" />").scale, 1.0);
        // First usable scale / mask wins.
        let filter = parse_appfilter(
            "<scale factor=\"0.5\" /><scale factor=\"0.9\" />\
             <iconback img1=\"first\" /><iconback img1=\"second\" />",
        );
        assert_eq!(filter.scale, 0.5);
        assert_eq!(filter.iconback.as_deref(), Some("first"));
    }

    #[test]
    fn entities_duplicates_and_rejected_entries() {
        let xml = r#"<resources>
          <item component="ComponentInfo{a.b/a.b.Main}" drawable="first" />
          <item component="ComponentInfo{a.b/a.b.Main}" drawable="second" />
          <item component="ComponentInfo{no-slash}" drawable="x" />
          <item component="ComponentInfo{c.d/c.d.Main}" />
          <item drawable="orphan" />
          <item component="ComponentInfo{e.f/e.f.Main}" drawable="with space" />
          <item component="ComponentInfo{g.h/g.h.Main}" drawable="a&amp;b" />
        </resources>"#;
        let filter = parse_appfilter(xml);
        // Last duplicate wins; invalid entries skipped; entity decoded
        // (and then the drawable is still a plain name).
        assert_eq!(filter.drawable_for("a.b/a.b.Main"), Some("second"));
        assert_eq!(filter.mapping.len(), 2);
        assert_eq!(filter.drawable_for("g.h/g.h.Main"), Some("a&b"));
    }

    #[test]
    fn entry_cap_is_enforced() {
        let mut xml = String::from("<resources>");
        for i in 0..MAX_APPFILTER_ENTRIES + 50 {
            xml.push_str(&format!(
                "<item component=\"ComponentInfo{{p{i}.x/p{i}.x.Main}}\" drawable=\"d{i}\" />"
            ));
        }
        xml.push_str("</resources>");
        let filter = parse_appfilter(&xml);
        assert_eq!(filter.mapping.len(), MAX_APPFILTER_ENTRIES);
    }
}
