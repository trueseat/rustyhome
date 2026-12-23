//! Platform boundary for rustyhome (PLAN D2 exit strategy).
//!
//! This is the only crate that names `gpui_mobile` or JNI types. The UI
//! crate talks to Android exclusively through the plain functions and
//! types here, so the vendored platform layer can be replaced without
//! touching UI code.

pub use gpui;

use std::time::Instant;

/// One launchable app, as enumerated by the Java bridge.
#[derive(Clone, Debug)]
pub struct AppEntry {
    /// Opaque launch key understood by [`launch_app`] etc.
    /// (`pkg/class@serial`; treat as opaque).
    pub key: String,
    pub label: String,
    pub package: String,
    pub class: String,
    /// Android user id (0 = personal profile).
    pub profile_id: i32,
    pub profile_serial: i64,
    /// Work (managed) profile.
    pub is_managed: bool,
    /// Profile is paused / in quiet mode.
    pub is_quiet: bool,
    /// Private Space profile (API 35+; false when unknown).
    pub is_private: bool,
    /// Locked Private Space. The bridge never enumerates apps
    /// from a locked profile, so this is false for every listed
    /// app; it is parsed (and derived from private+quiet) so a
    /// row that somehow carries it can be dropped shell-side.
    pub is_locked: bool,
    /// 0 if unknown (e.g. installed only in another profile).
    pub version_code: i64,
    /// Last update time in epoch ms; 0 if unknown.
    pub last_update_ms: i64,
    /// First install time in epoch ms; 0 if unknown.
    pub first_install_ms: i64,
    /// PNG bytes of the rendered icon (density-scaled 96..=144px,
    /// circle-masked adaptive; an initial-letter fallback when the
    /// app has no usable drawable, so empty only if even that
    /// failed).
    pub icon_png: Vec<u8>,
}

/// One app shortcut, as returned by [`shortcuts`].
#[derive(Clone, Debug)]
pub struct Shortcut {
    pub id: String,
    pub label: String,
}

/// Caps for the shortcut sweep, mirrored from LauncherBridge.
/// The parser enforces them again so a malformed/hostile wire
/// string cannot flood the search index.
pub const MAX_SHORTCUTS_PER_APP: usize = 20;
pub const MAX_SHORTCUT_SWEEP_ENTRIES: usize = 1024;

/// One shortcut from the search sweep ([`list_all_shortcuts`]):
/// an enabled dynamic/manifest/pinned shortcut of a launchable
/// app in a non-quiet profile. Locked Private Space and paused
/// work/clone profiles contribute no entries. Launch with
/// `launch_shortcut(&entry.app_key, &entry.id)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShortcutEntry {
    /// App key (`pkg/class@serial`, as in [`AppEntry::key`]) of
    /// the package's first launcher activity; treat as opaque.
    pub app_key: String,
    pub id: String,
    pub label: String,
    pub app_label: String,
    pub package: String,
    pub profile_id: i32,
    pub profile_serial: i64,
    pub rank: i32,
    pub is_dynamic: bool,
    pub is_manifest: bool,
    pub is_pinned: bool,
    pub is_managed: bool,
    pub is_private: bool,
}

/// Parse `listAllShortcuts` output. Malformed lines are skipped,
/// `(app_key, id)` duplicates keep the first row, and the
/// per-app/total caps are enforced. Row order is preserved
/// (bridge sorts by profile serial, package, rank).
pub fn parse_shortcut_sweep(raw: &str) -> Vec<ShortcutEntry> {
    let mut out: Vec<ShortcutEntry> = Vec::new();
    let mut seen: std::collections::HashSet<(String, String)> = std::collections::HashSet::new();
    let mut per_app: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for line in raw.lines() {
        if out.len() >= MAX_SHORTCUT_SWEEP_ENTRIES {
            break;
        }
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() < 11 || parts[0].is_empty() || parts[1].is_empty() {
            continue;
        }
        let app_key = parts[0].to_string();
        let id = parts[1].to_string();
        if !seen.insert((app_key.clone(), id.clone())) {
            continue;
        }
        let count = per_app.entry(app_key.clone()).or_insert(0);
        if *count >= MAX_SHORTCUTS_PER_APP {
            continue;
        }
        *count += 1;
        let num = |i: usize| parts[i].trim().parse::<i64>().unwrap_or(0);
        let kind = num(8);
        out.push(ShortcutEntry {
            app_key,
            id,
            label: parts[2].to_string(),
            app_label: parts[3].to_string(),
            package: parts[4].to_string(),
            profile_id: num(5) as i32,
            profile_serial: num(6),
            rank: num(7) as i32,
            is_dynamic: kind & 1 != 0,
            is_manifest: kind & 2 != 0,
            is_pinned: kind & 4 != 0,
            is_managed: parts[9].trim() == "1",
            is_private: parts[10].trim() == "1",
        });
    }
    out
}

/// One app-widget provider, as enumerated by the widget bridge.
#[derive(Clone, Debug)]
pub struct WidgetProvider {
    /// Opaque key understood by [`start_widget_bind`]
    /// (`pkg/class@serial`).
    pub key: String,
    pub label: String,
    pub package: String,
    pub class: String,
    pub profile_id: i32,
    pub profile_serial: i64,
    pub min_width_dp: i32,
    pub min_height_dp: i32,
    pub max_width_dp: i32,
    pub max_height_dp: i32,
    pub target_cell_w: i32,
    pub target_cell_h: i32,
    /// AppWidgetProviderInfo resizeMode bitmask (1=h, 2=v).
    pub resize_mode: i32,
    /// Configure activity component `pkg/class`, empty if none.
    pub configure: String,
    pub icon_png: Vec<u8>,
}

/// One installed icon pack.
#[derive(Clone, Debug)]
pub struct IconPack {
    pub package: String,
    pub label: String,
}

/// Safe-area insets in logical pixels.
#[derive(Clone, Copy, Debug, Default)]
pub struct Insets {
    pub top: f32,
    pub bottom: f32,
    pub left: f32,
    pub right: f32,
}

/// One Android profile (personal / work / private space / clone), as
/// enumerated by `LauncherBridge.listProfiles`. `is_private` is only
/// known on API 35+ (LauncherUserInfo user type); below that it is
/// false and a non-primary profile is reported as managed, matching
/// the Java heuristic. Private Space itself is an API 35+ feature.
///
/// A locked Private Space profile still appears here (so the shell
/// can offer an unlock entrypoint) with `is_locked`, but none of
/// its apps/shortcuts/widgets/badges are enumerated anywhere.
/// When `is_entrypoint_hidden` is also set, the shell must not
/// show even the entrypoint while locked. A paused work/clone
/// profile is `is_quiet` but not `is_locked`: its apps stay
/// listed, its shortcuts stay out of search until unpaused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProfileInfo {
    pub profile_id: i32,
    pub profile_serial: i64,
    pub is_managed: bool,
    pub is_quiet: bool,
    pub is_primary: bool,
    pub is_private: bool,
    /// Locked Private Space (private + quiet), or a quiet
    /// non-primary profile whose type could not be determined on
    /// API 35+ (fail-closed: treated as locked for enumeration).
    pub is_locked: bool,
    /// System config says hide the Private Space entrypoint
    /// while locked. Only ever true for a private profile.
    pub is_entrypoint_hidden: bool,
}

/// Display configuration from `LauncherBridge.configInfo`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DisplayConfig {
    /// System font scale (1.0 = default). Unclamped; the shell
    /// clamps before applying it to text sizing.
    pub font_scale: f32,
    pub ui_mode: i32,
    /// 0 = undefined, 1 = night off, 2 = night on.
    pub night: i32,
    pub density_dpi: i32,
}

impl Default for DisplayConfig {
    fn default() -> Self {
        DisplayConfig {
            font_scale: 1.0,
            ui_mode: 0,
            night: 0,
            density_dpi: 0,
        }
    }
}

/// Provider/size fields for one bound widget (`WidgetBridge.widgetInfo`),
/// used to configure the native move/resize editor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WidgetInfo {
    /// Provider key (`pkg/class@serial`).
    pub key: String,
    pub min_width_dp: i32,
    pub min_height_dp: i32,
    /// 0 = provider did not declare a maximum.
    pub max_width_dp: i32,
    pub max_height_dp: i32,
    pub target_cell_w: i32,
    pub target_cell_h: i32,
    /// AppWidgetProviderInfo resizeMode bitmask (1=h, 2=v).
    pub resize_mode: i32,
    pub configure: String,
}

/// Parse `listProfiles` output. Trailing columns default when absent
/// so an older Java bridge still parses.
pub fn parse_profiles(raw: &str) -> Vec<ProfileInfo> {
    raw.lines()
        .filter_map(|line| {
            let parts: Vec<&str> = line.split('\t').collect();
            if parts.is_empty() || parts[0].trim().is_empty() {
                return None;
            }
            let num = |i: usize| {
                parts
                    .get(i)
                    .map(|v| v.trim().parse::<i64>().unwrap_or(0))
                    .unwrap_or(0)
            };
            let flag = |i: usize| parts.get(i).map(|v| v.trim() == "1").unwrap_or(false);
            let is_private = flag(5);
            let is_quiet = flag(3);
            Some(ProfileInfo {
                profile_id: num(0) as i32,
                profile_serial: num(1),
                is_managed: flag(2),
                is_quiet,
                is_primary: flag(4),
                is_private,
                // Derived as well as parsed, so an older bridge
                // without the locked column still reports a
                // locked Private Space correctly.
                is_locked: flag(6) || (is_private && is_quiet),
                is_entrypoint_hidden: is_private && flag(7),
            })
        })
        .collect()
}

/// Parse `configInfo` output (`fontScale \t uiMode \t night \t densityDpi`).
pub fn parse_config_info(raw: &str) -> DisplayConfig {
    let parts: Vec<&str> = raw.trim().split('\t').collect();
    let font_scale = parts
        .first()
        .and_then(|v| v.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(1.0);
    let num = |i: usize| {
        parts
            .get(i)
            .map(|v| v.trim().parse::<i32>().unwrap_or(0))
            .unwrap_or(0)
    };
    DisplayConfig {
        font_scale,
        ui_mode: num(1),
        night: num(2),
        density_dpi: num(3),
    }
}

/// Parse `widgetInfo` output; `None` when empty/malformed.
pub fn parse_widget_info(raw: &str) -> Option<WidgetInfo> {
    let line = raw.lines().next()?.trim();
    if line.is_empty() {
        return None;
    }
    let parts: Vec<&str> = line.split('\t').collect();
    if parts.len() < 8 || parts[0].is_empty() {
        return None;
    }
    let num = |i: usize| parts[i].trim().parse::<i32>().unwrap_or(0);
    Some(WidgetInfo {
        key: parts[0].to_string(),
        min_width_dp: num(1),
        min_height_dp: num(2),
        max_width_dp: num(3),
        max_height_dp: num(4),
        target_cell_w: num(5),
        target_cell_h: num(6),
        resize_mode: num(7),
        configure: parts.get(8).copied().unwrap_or("").to_string(),
    })
}

// ---- backup ZIP spec codec (shared wire format with WidgetBridge) ----
//
// One entry per line: `name \t base64(content)`. The Java bridge
// validates again on both export and import; validating here too
// means a hostile archive is refused before any entry is trusted,
// and a malformed export spec never opens the document picker.

/// Caps mirrored from WidgetBridge (hostile-archive guard).
pub const MAX_BACKUP_ZIP_ENTRIES: usize = 64;
pub const MAX_BACKUP_ZIP_ENTRY_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_BACKUP_ZIP_TOTAL_BYTES: usize = 8 * 1024 * 1024;

/// Safe relative backup entry name: `[A-Za-z0-9._/-]`, no empty, `.`
/// or `..` segment, no leading/trailing slash (zip-slip guard).
pub fn is_safe_backup_entry_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 256 || name.starts_with('/') || name.ends_with('/') {
        return false;
    }
    if !name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'/'))
    {
        return false;
    }
    name.split('/')
        .all(|part| !part.is_empty() && part != "." && part != "..")
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn b64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        out.push(B64[(b[0] >> 2) as usize] as char);
        out.push(B64[(((b[0] & 3) << 4) | (b[1] >> 4)) as usize] as char);
        out.push(if chunk.len() > 1 {
            B64[(((b[1] & 15) << 2) | (b[2] >> 6)) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            B64[(b[2] & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// Strict base64 decode for backup entries: canonical alphabet and
/// padding only, unlike the lenient icon decoder.
pub fn b64_decode_strict(s: &str) -> Option<Vec<u8>> {
    let bytes = s.as_bytes();
    if bytes.len() % 4 != 0 {
        return None;
    }
    let val = |c: u8| -> Option<u32> {
        match c {
            b'A'..=b'Z' => Some((c - b'A') as u32),
            b'a'..=b'z' => Some((c - b'a' + 26) as u32),
            b'0'..=b'9' => Some((c - b'0' + 52) as u32),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let mut out = Vec::with_capacity(bytes.len() * 3 / 4);
    for (i, chunk) in bytes.chunks(4).enumerate() {
        let last = (i + 1) * 4 == bytes.len();
        let pad = chunk.iter().filter(|c| **c == b'=').count();
        if pad > 0 && (!last || pad > 2 || chunk[4 - pad..].iter().any(|c| *c != b'=')) {
            return None;
        }
        let mut acc: u32 = 0;
        for (j, c) in chunk.iter().enumerate() {
            let v = if *c == b'=' { 0 } else { val(*c)? };
            acc |= v << (18 - 6 * j);
        }
        out.push((acc >> 16) as u8);
        if pad < 2 {
            out.push((acc >> 8) as u8);
        }
        if pad < 1 {
            out.push(acc as u8);
        }
    }
    Some(out)
}

/// Encode backup entries into the WidgetBridge spec format,
/// validating names, duplicates and size caps.
pub fn encode_backup_zip_spec(entries: &[(String, Vec<u8>)]) -> Result<String, String> {
    if entries.is_empty() {
        return Err("empty backup".into());
    }
    if entries.len() > MAX_BACKUP_ZIP_ENTRIES {
        return Err("too many backup entries".into());
    }
    let mut seen = std::collections::HashSet::new();
    let mut total = 0usize;
    let mut spec = String::new();
    for (name, content) in entries {
        if !is_safe_backup_entry_name(name) {
            return Err(format!("unsafe backup entry name {name:?}"));
        }
        if !seen.insert(name.as_str()) {
            return Err(format!("duplicate backup entry {name:?}"));
        }
        if content.len() > MAX_BACKUP_ZIP_ENTRY_BYTES {
            return Err(format!("backup entry too large {name:?}"));
        }
        total += content.len();
        if total > MAX_BACKUP_ZIP_TOTAL_BYTES {
            return Err("backup too large".into());
        }
        spec.push_str(name);
        spec.push('\t');
        spec.push_str(&b64_encode(content));
        spec.push('\n');
    }
    Ok(spec)
}

/// Parse and validate a backup spec from `takeImportedBackupZip`.
/// Any violation refuses the whole archive.
pub fn parse_backup_zip_spec(spec: &str) -> Result<Vec<(String, Vec<u8>)>, String> {
    let mut entries = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut total = 0usize;
    for line in spec.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let (name, encoded) = line
            .split_once('\t')
            .ok_or_else(|| "malformed backup entry line".to_string())?;
        let name = name.trim();
        if !is_safe_backup_entry_name(name) {
            return Err(format!("unsafe backup entry name {name:?}"));
        }
        if !seen.insert(name.to_string()) {
            return Err(format!("duplicate backup entry {name:?}"));
        }
        let content =
            b64_decode_strict(encoded.trim()).ok_or_else(|| format!("bad base64 for {name:?}"))?;
        if content.len() > MAX_BACKUP_ZIP_ENTRY_BYTES {
            return Err(format!("backup entry too large {name:?}"));
        }
        total += content.len();
        if total > MAX_BACKUP_ZIP_TOTAL_BYTES {
            return Err("backup too large".into());
        }
        entries.push((name.to_string(), content));
        if entries.len() > MAX_BACKUP_ZIP_ENTRIES {
            return Err("too many backup entries".into());
        }
    }
    if entries.is_empty() {
        return Err("empty backup".into());
    }
    Ok(entries)
}

// ---- platform quick actions (PlatformActionsBridge) ----
//
// One Java dispatch, `PlatformActionsBridge.action(command, arg)`,
// returning "ok" / "ok\t<detail>" / "error: ..." /
// "unsupported: ...". The typed wrappers below build the arg
// strings; validation shared with the Java side lives here so it
// is host-testable and the shell gets errors before any intent
// fires. Commands: torch_toggle, torch_set, torch_state,
// camera_open, calculator_open, alarm_set, alarm_show,
// timer_set, timer_show, settings_open, web_search, dial,
// message, lock_screen (always unsupported: it would need
// device-admin or an accessibility service). No command needs
// or declares a manifest permission; web_search/dial/message
// only prefill/open another app and must be called solely from
// an explicit user tap.

/// Hard cap on rendered icon size, mirrored from LauncherBridge.
/// Requests above it render at the cap.
pub const MAX_ICON_PX: u32 = 256;

/// Settings pages accepted by `open_settings_page` /
/// the `settings_open` command.
pub const SETTINGS_PAGES: &[&str] = &[
    "wifi",
    "bluetooth",
    "display",
    "apps",
    "battery",
    "sound",
    "location",
    "mobile-network",
    "storage",
    "notifications",
    "wallpaper",
    "accessibility",
    "privacy",
    "security",
    "date-time",
    "language",
    "about",
    "main",
];

/// One action group from `platform_capabilities`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlatformCapability {
    /// torch|camera|calculator|alarm|timer|settings|web_search|
    /// dial|message|lock_screen
    pub name: String,
    pub available: bool,
    pub detail: String,
}

/// Parse `capabilities` output (`name \t 1-or-0 \t detail`).
pub fn parse_capabilities(raw: &str) -> Vec<PlatformCapability> {
    raw.lines()
        .filter_map(|line| {
            let mut parts = line.splitn(3, '\t');
            let name = parts.next()?.trim();
            if name.is_empty() {
                return None;
            }
            Some(PlatformCapability {
                name: name.to_string(),
                available: parts.next().map(|v| v.trim() == "1").unwrap_or(false),
                detail: parts.next().unwrap_or("").to_string(),
            })
        })
        .collect()
}

/// Parse a bridge action result: `Ok(detail)` for "ok" /
/// "ok\t<detail>" (detail may be "fallback_show_alarms" etc. —
/// the shell must surface those, the requested thing did not
/// fully happen), `Err(message)` otherwise, including the
/// "unsupported: ..." lock_screen result.
pub fn parse_platform_action_result(raw: &str) -> Result<String, String> {
    let raw = raw.trim_end_matches(['\n', '\r']);
    if raw == "ok" {
        Ok(String::new())
    } else if let Some(detail) = raw.strip_prefix("ok\t") {
        Ok(detail.to_string())
    } else if raw.is_empty() {
        Err("error: empty bridge reply".into())
    } else {
        Err(raw.to_string())
    }
}

/// Flatten a label/body/query for a tab-separated bridge arg:
/// tab/newline become spaces, capped at `max_chars` characters.
pub fn flatten_arg_field(text: &str, max_chars: usize) -> String {
    text.chars()
        .map(|c| {
            if matches!(c, '\t' | '\n' | '\r') {
                ' '
            } else {
                c
            }
        })
        .take(max_chars)
        .collect::<String>()
        .trim()
        .to_string()
}

/// Keep only dialable characters (digits, leading +, * # for
/// service codes), dropping separators people type. `None` when
/// nothing dialable remains. Mirrors the Java-side cleaning.
pub fn clean_phone_number(raw: &str) -> Option<String> {
    let mut out = String::new();
    for c in raw.trim().chars() {
        if out.len() >= 32 {
            break;
        }
        if c.is_ascii_digit() || c == '*' || c == '#' {
            out.push(c);
        } else if c == '+' && out.is_empty() {
            out.push(c);
        }
    }
    if out.bytes().any(|b| b.is_ascii_digit()) {
        Some(out)
    } else {
        None
    }
}

pub fn validate_alarm(hour: u32, minute: u32) -> Result<(), String> {
    if hour > 23 || minute > 59 {
        return Err("error: alarm time out of range".into());
    }
    Ok(())
}

/// Timer length bounds, mirrored from the Java bridge (7 days).
pub const MAX_TIMER_SECONDS: u32 = 7 * 24 * 3600;

pub fn validate_timer(seconds: u32) -> Result<(), String> {
    if seconds == 0 || seconds > MAX_TIMER_SECONDS {
        return Err("error: timer length out of range".into());
    }
    Ok(())
}

/// Build the `web_search` arg. Without a template the query
/// goes to the system's ACTION_WEB_SEARCH handler; with one,
/// the template (chosen by the shell/user, never hardcoded in
/// the bridge) must be http(s) and contain `%s`.
pub fn build_web_search_arg(query: &str, template: Option<&str>) -> Result<String, String> {
    let query = flatten_arg_field(query, 512);
    if query.is_empty() {
        return Err("error: empty search query".into());
    }
    match template {
        None => Ok(query),
        Some(template) => {
            let template = template.trim();
            let lower = template.to_lowercase();
            if !(lower.starts_with("https://") || lower.starts_with("http://"))
                || !template.contains("%s")
                || template.contains(['\t', '\n', '\r'])
            {
                return Err("error: search url template must be http(s) and contain %s".into());
            }
            Ok(format!("{query}\t{template}"))
        }
    }
}

// ---- encrypted backup (BackupCrypto via WidgetBridge) ----
//
// The encrypted backup wraps the backup ZIP bytes above:
// AES-256-GCM, key from PBKDF2-HMAC-SHA256 (600k iterations,
// random salt/IV, versioned header as GCM AAD). The passphrase
// is supplied per operation and never stored by the bridge;
// auto-backup to a user-chosen folder therefore needs the
// shell to supply it on every run. Wrong passphrase and
// corruption are indistinguishable and return nothing partial.

/// Minimum passphrase length for creating an encrypted backup
/// (decryption accepts any non-empty passphrase).
pub const MIN_BACKUP_PASSPHRASE_CHARS: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BackupCryptoError {
    /// Wrong passphrase, or the file is corrupted/tampered.
    WrongPassphraseOrCorrupt,
    /// Not a rustyhome encrypted backup at all (e.g. plain ZIP).
    NotEncrypted,
    UnsupportedVersion,
    TooLarge,
    WeakPassphrase,
    EmptyPassphrase,
    Other(String),
}

impl std::fmt::Display for BackupCryptoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match self {
            BackupCryptoError::WrongPassphraseOrCorrupt => "wrong passphrase or corrupted backup",
            BackupCryptoError::NotEncrypted => "not a rustyhome encrypted backup",
            BackupCryptoError::UnsupportedVersion => "unsupported encrypted backup version",
            BackupCryptoError::TooLarge => "backup payload too large",
            BackupCryptoError::WeakPassphrase => "passphrase too short",
            BackupCryptoError::EmptyPassphrase => "passphrase is empty",
            BackupCryptoError::Other(message) => message.as_str(),
        };
        f.write_str(text)
    }
}

impl std::error::Error for BackupCryptoError {}

/// Classify a Java bridge crypto error string.
pub fn classify_backup_crypto_error(raw: &str) -> BackupCryptoError {
    let raw = raw.trim();
    if raw.contains("wrong passphrase or corrupted") {
        BackupCryptoError::WrongPassphraseOrCorrupt
    } else if raw.contains("not a rustyhome encrypted backup") {
        BackupCryptoError::NotEncrypted
    } else if raw.contains("unsupported encrypted backup version") {
        BackupCryptoError::UnsupportedVersion
    } else if raw.contains("too large") {
        BackupCryptoError::TooLarge
    } else if raw.contains("passphrase must be at least") {
        BackupCryptoError::WeakPassphrase
    } else if raw.contains("passphrase is empty") {
        BackupCryptoError::EmptyPassphrase
    } else {
        BackupCryptoError::Other(raw.to_string())
    }
}

/// Auto-backup folder state (`WidgetBridge.autoBackupStatus`).
/// The folder URI itself is never handed to the shell.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AutoBackupStatus {
    /// A folder was chosen at some point.
    pub configured: bool,
    /// The persisted write grant is still held (it can be
    /// revoked outside the app; then the user must re-choose).
    pub permission_held: bool,
}

pub fn parse_auto_backup_status(raw: &str) -> AutoBackupStatus {
    let mut parts = raw.trim().split('\t');
    AutoBackupStatus {
        configured: parts.next().map(|v| v.trim() == "1").unwrap_or(false),
        permission_held: parts.next().map(|v| v.trim() == "1").unwrap_or(false),
    }
}

/// One installed WINDOW_OVERLAY feed provider.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedProvider {
    pub package: String,
    pub class: String,
    pub label: String,
    pub api_version: i32,
}
pub const DEFAULT_FEED_PACKAGE: &str = "dev.rustyhome.feed";
pub fn parse_feed_providers(raw: &str) -> Vec<FeedProvider> {
    raw.lines()
        .filter_map(|line| {
            let mut p = line.split('\t');
            let package = p.next()?.trim().to_string();
            let class = p.next()?.trim().to_string();
            if package.is_empty() || class.is_empty() {
                return None;
            }
            Some(FeedProvider {
                label: p.next().unwrap_or(&package).trim().to_string(),
                api_version: p.next().and_then(|v| v.trim().parse().ok()).unwrap_or(0),
                package,
                class,
            })
        })
        .collect()
}

static PROCESS_START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

/// Milliseconds since `android_main` entry (process start proxy).
pub fn elapsed_ms() -> u128 {
    PROCESS_START
        .get()
        .map(|t| t.elapsed().as_millis())
        .unwrap_or(0)
}

#[cfg(target_os = "android")]
mod android_impl {
    use super::*;
    use gpui_mobile::android::jni as jni_helpers;
    use jni::objects::JValue;

    pub use android_activity::AndroidApp;
    pub use gpui_mobile::{hide_keyboard, keyboard_height, set_text_input_callback, show_keyboard};

    const BRIDGE: &str = "dev.rustyhome.LauncherBridge";

    /// Run `f` with the JNI env, current Activity, and bridge class.
    fn with_bridge<T>(
        f: impl for<'local> FnOnce(
            &mut jni::Env<'local>,
            &jni::objects::JObject<'local>,
            &jni::objects::JClass<'local>,
        ) -> Result<T, String>,
    ) -> Result<T, String> {
        jni_helpers::with_env(|env| {
            let activity = jni_helpers::activity(env)?;
            let cls = jni_helpers::find_app_class(env, BRIDGE)?;
            f(env, &activity, &cls)
        })
    }

    /// Like [`with_bridge`] but for the M2 bridge classes
    /// (WidgetBridge / BadgeBridge / IconPackBridge).
    fn with_class<T>(
        class: &str,
        f: impl for<'local> FnOnce(
            &mut jni::Env<'local>,
            &jni::objects::JObject<'local>,
            &jni::objects::JClass<'local>,
        ) -> Result<T, String>,
    ) -> Result<T, String> {
        jni_helpers::with_env(|env| {
            let activity = jni_helpers::activity(env)?;
            let cls = jni_helpers::find_app_class(env, class)?;
            f(env, &activity, &cls)
        })
    }

    fn call_class_string_activity(
        class: &str,
        method: &'static jni::strings::JNIStr,
    ) -> Result<String, String> {
        with_class(class, |env, activity, cls| {
            call_string(
                env,
                cls,
                method,
                jni::jni_sig!("(Landroid/app/Activity;)Ljava/lang/String;"),
                &[JValue::Object(activity)],
            )
        })
    }

    fn call_class_string_activity_str(
        class: &str,
        method: &'static jni::strings::JNIStr,
        arg: &str,
    ) -> Result<String, String> {
        with_class(class, |env, activity, cls| {
            let j_arg = env.new_string(arg).map_err(|e| e.to_string())?;
            call_string(
                env,
                cls,
                method,
                jni::jni_sig!("(Landroid/app/Activity;Ljava/lang/String;)Ljava/lang/String;"),
                &[JValue::Object(activity), JValue::Object(&j_arg)],
            )
        })
    }

    fn call_class_bool(class: &str, method: &'static jni::strings::JNIStr) -> bool {
        jni_helpers::with_env(|env| {
            let activity = jni_helpers::activity(env)?;
            let cls = jni_helpers::find_app_class(env, class)?;
            env.call_static_method(
                &cls,
                method,
                jni::jni_sig!("(Landroid/app/Activity;)Z"),
                &[JValue::Object(&activity)],
            )
            .and_then(|v| v.z())
            .map_err(|e| {
                env.exception_clear();
                e.to_string()
            })
        })
        .unwrap_or(false)
    }

    fn call_class_void_activity(class: &str, method: &'static jni::strings::JNIStr) {
        let _ = jni_helpers::with_env(|env| {
            let activity = jni_helpers::activity(env)?;
            let cls = jni_helpers::find_app_class(env, class)?;
            env.call_static_method(
                &cls,
                method,
                jni::jni_sig!("(Landroid/app/Activity;)V"),
                &[JValue::Object(&activity)],
            )
            .map_err(|e| {
                env.exception_clear();
                e.to_string()
            })?;
            Ok(())
        });
    }

    /// Call a bridge method returning String with pre-built arguments.
    /// Arguments are built by the caller so any JString owners outlive
    /// the call in the caller's frame.
    fn call_string<'sig, 'sig_args, S>(
        env: &mut jni::Env,
        cls: &jni::objects::JClass,
        method: &'static jni::strings::JNIStr,
        sig: S,
        args: &[JValue],
    ) -> Result<String, String>
    where
        S: AsRef<jni::signature::MethodSignature<'sig, 'sig_args>>,
    {
        let result = env
            .call_static_method(cls, method, sig, args)
            .and_then(|v| v.l())
            .map_err(|e| {
                env.exception_clear();
                e.to_string()
            })?;
        Ok(jni_helpers::get_string(env, &result))
    }

    fn call_string_activity(method: &'static jni::strings::JNIStr) -> Result<String, String> {
        with_bridge(|env, activity, cls| {
            call_string(
                env,
                cls,
                method,
                jni::jni_sig!("(Landroid/app/Activity;)Ljava/lang/String;"),
                &[JValue::Object(activity)],
            )
        })
    }

    fn call_string_activity_str(
        method: &'static jni::strings::JNIStr,
        arg: &str,
    ) -> Result<String, String> {
        with_bridge(|env, activity, cls| {
            let j_arg = env.new_string(arg).map_err(|e| e.to_string())?;
            call_string(
                env,
                cls,
                method,
                jni::jni_sig!("(Landroid/app/Activity;Ljava/lang/String;)Ljava/lang/String;"),
                &[JValue::Object(activity), JValue::Object(&j_arg)],
            )
        })
    }

    fn call_bridge_bool(method: &'static jni::strings::JNIStr) -> bool {
        jni_helpers::with_env(|env| {
            let activity = jni_helpers::activity(env)?;
            let cls = jni_helpers::find_app_class(env, BRIDGE)?;
            env.call_static_method(
                &cls,
                method,
                jni::jni_sig!("(Landroid/app/Activity;)Z"),
                &[JValue::Object(&activity)],
            )
            .and_then(|v| v.z())
            .map_err(|e| {
                env.exception_clear();
                e.to_string()
            })
        })
        .unwrap_or(false)
    }

    fn call_bridge_void_activity(method: &'static jni::strings::JNIStr) {
        let _ = jni_helpers::with_env(|env| {
            let activity = jni_helpers::activity(env)?;
            let cls = jni_helpers::find_app_class(env, BRIDGE)?;
            env.call_static_method(
                &cls,
                method,
                jni::jni_sig!("(Landroid/app/Activity;)V"),
                &[JValue::Object(&activity)],
            )
            .map_err(|e| {
                env.exception_clear();
                e.to_string()
            })?;
            Ok(())
        });
    }

    /// Bridge status convention: "ok" (or empty) is success, anything
    /// else is the error message.
    fn status(result: Result<String, String>) -> Result<(), String> {
        match result {
            Ok(s) if s.is_empty() || s == "ok" => Ok(()),
            Ok(s) => Err(s),
            Err(e) => Err(e),
        }
    }

    fn b64_decode(s: &str) -> Vec<u8> {
        fn val(c: u8) -> Option<u8> {
            match c {
                b'A'..=b'Z' => Some(c - b'A'),
                b'a'..=b'z' => Some(c - b'a' + 26),
                b'0'..=b'9' => Some(c - b'0' + 52),
                b'+' => Some(62),
                b'/' => Some(63),
                _ => None,
            }
        }
        let bytes: Vec<u8> = s.bytes().filter(|b| val(*b).is_some()).collect();
        let mut out = Vec::with_capacity(bytes.len() * 3 / 4);
        for chunk in bytes.chunks(4) {
            let mut acc: u32 = 0;
            for (i, b) in chunk.iter().enumerate() {
                acc |= (val(*b).unwrap_or(0) as u32) << (18 - 6 * i);
            }
            out.push((acc >> 16) as u8);
            if chunk.len() > 2 {
                out.push((acc >> 8) as u8);
            }
            if chunk.len() > 3 {
                out.push(acc as u8);
            }
        }
        out
    }

    /// Enumerate launchable apps via LauncherApps (all profiles), icons
    /// rendered at 144px circle-masked. Sorted by label (case-insensitive).
    /// Wire format from Java, one app per line, tab-separated:
    /// `key, label, package, base64-png-icon, class, profileId,
    ///  profileSerial, isManaged, isQuiet, versionCode, lastUpdateMs,
    ///  isPrivate, isLocked` (trailing fields default if absent).
    /// Apps of a locked Private Space profile are never listed.
    pub fn load_apps() -> Result<Vec<AppEntry>, String> {
        let raw = call_string_activity(jni::jni_str!("listApps"))?;
        let mut apps = Vec::new();
        for line in raw.lines() {
            let parts: Vec<&str> = line.split('\t').collect();
            if parts.len() < 3 {
                continue;
            }
            let get = |i: usize| parts.get(i).copied().unwrap_or("");
            let parse_i64 = |i: usize| get(i).trim().parse::<i64>().unwrap_or(0);
            apps.push(AppEntry {
                key: parts[0].to_string(),
                label: parts[1].to_string(),
                package: parts[2].to_string(),
                class: get(4).to_string(),
                profile_id: parse_i64(5) as i32,
                profile_serial: parse_i64(6),
                is_managed: get(7) == "1",
                is_quiet: get(8) == "1",
                is_private: get(11) == "1",
                // Derived too: private+quiet is locked even if
                // an older bridge omitted the column.
                is_locked: get(12) == "1" || (get(11) == "1" && get(8) == "1"),
                version_code: parse_i64(9),
                last_update_ms: parse_i64(10),
                first_install_ms: parse_i64(13),
                icon_png: b64_decode(get(3)),
            });
        }
        apps.sort_by(|a, b| {
            a.label
                .to_lowercase()
                .cmp(&b.label.to_lowercase())
                .then_with(|| a.key.cmp(&b.key))
        });
        Ok(apps)
    }

    /// Re-render one app's icon. `shape` is one of
    /// `circle|rounded_square|squircle|square|teardrop` (unknown values
    /// render as circle), applied as an anti-aliased mask. `themed`
    /// uses the monochrome layer on a solid system-tinted background
    /// where available (API 33+ adaptive icons; without a monochrome
    /// layer it falls back to the normal icon). `size_px` is clamped
    /// to [`MAX_ICON_PX`]. A missing/blank drawable yields an
    /// initial-letter fallback icon, not an empty vec; empty only
    /// when the key is unknown or its profile has locked. Renders
    /// are cached in Java (invalidated on package/profile change).
    pub fn icon_png(
        key: &str,
        component: &str,
        size_px: u32,
        shape: &str,
        themed: bool,
        pack: &str,
        override_drawable: &str,
    ) -> Vec<u8> {
        let size = size_px.min(MAX_ICON_PX) as i32;
        // Icon pack first (M2): a mapped/override drawable wins; empty
        // result falls back to the system icon below.
        if !pack.is_empty() {
            let packed = with_class("dev.rustyhome.IconPackBridge", |env, activity, cls| {
                let j_pack = env.new_string(pack).map_err(|e| e.to_string())?;
                let j_comp = env.new_string(component).map_err(|e| e.to_string())?;
                let j_over = env
                    .new_string(override_drawable)
                    .map_err(|e| e.to_string())?;
                let j_shape = env.new_string(shape).map_err(|e| e.to_string())?;
                call_string(
                    env,
                    cls,
                    jni::jni_str!("iconPng"),
                    jni::jni_sig!(
                        "(Landroid/app/Activity;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;ILjava/lang/String;)Ljava/lang/String;"
                    ),
                    &[
                        JValue::Object(activity),
                        JValue::Object(&j_pack),
                        JValue::Object(&j_comp),
                        JValue::Object(&j_over),
                        JValue::Int(size),
                        JValue::Object(&j_shape),
                    ],
                )
            });
            if let Ok(b64) = packed {
                let png = b64_decode(&b64);
                if !png.is_empty() {
                    return png;
                }
            }
        }
        let result = with_bridge(|env, activity, cls| {
            let j_key = env.new_string(key).map_err(|e| e.to_string())?;
            let j_shape = env.new_string(shape).map_err(|e| e.to_string())?;
            call_string(
                env,
                cls,
                jni::jni_str!("iconPng"),
                jni::jni_sig!(
                    "(Landroid/app/Activity;Ljava/lang/String;ILjava/lang/String;Z)Ljava/lang/String;"
                ),
                &[
                    JValue::Object(activity),
                    JValue::Object(&j_key),
                    JValue::Int(size),
                    JValue::Object(&j_shape),
                    JValue::Bool(themed),
                ],
            )
        });
        result.map(|s| b64_decode(&s)).unwrap_or_default()
    }

    /// Launch an app by key. Err if the target is unknown or the launch
    /// throws (e.g. suspended app, paused/quiet profile).
    pub fn launch_app(key: &str) -> Result<(), String> {
        status(call_string_activity_str(jni::jni_str!("launch"), key))
    }

    /// Open the system app-details screen for an app key.
    pub fn app_info(key: &str) -> Result<(), String> {
        status(call_string_activity_str(jni::jni_str!("appInfo"), key))
    }

    /// Open the system uninstall flow for an app key.
    pub fn uninstall(key: &str) -> Result<(), String> {
        status(call_string_activity_str(jni::jni_str!("uninstall"), key))
    }

    /// App shortcuts for an app key, in rank order (enabled only,
    /// capped per app). Empty if none, if the key is unknown, if
    /// we are not the default launcher, or if the app's profile
    /// is quiet (paused work/clone, locked Private Space).
    pub fn shortcuts(key: &str) -> Vec<Shortcut> {
        let raw = match call_string_activity_str(jni::jni_str!("shortcuts"), key) {
            Ok(raw) => raw,
            Err(_) => return Vec::new(),
        };
        raw.lines()
            .filter_map(|line| {
                let mut parts = line.splitn(2, '\t');
                let id = parts.next()?;
                if id.is_empty() {
                    return None;
                }
                Some(Shortcut {
                    id: id.to_string(),
                    label: parts.next().unwrap_or("").to_string(),
                })
            })
            .collect()
    }

    /// Shortcut sweep for search: every enabled dynamic/manifest/
    /// pinned shortcut of every launchable app in every non-quiet
    /// profile (one `getShortcuts` query per package+profile in
    /// Java, failure-isolated, capped per app and in total; a cap
    /// hit queues a `shortcuts_sweep_truncated` event). Locked
    /// Private Space and paused work/clone profiles contribute
    /// nothing and are not queried. Empty when we are not the
    /// default launcher. Call after [`load_apps`] on startup and
    /// whenever a `shortcuts` / `profile_available` /
    /// `profile_unavailable` / package event arrives; the result
    /// replaces the previous sweep wholesale. Launch an entry
    /// with `launch_shortcut(&entry.app_key, &entry.id)`.
    pub fn list_all_shortcuts() -> Vec<ShortcutEntry> {
        match call_string_activity(jni::jni_str!("listAllShortcuts")) {
            Ok(raw) => parse_shortcut_sweep(&raw),
            Err(_) => Vec::new(),
        }
    }

    pub fn launch_shortcut(key: &str, shortcut_id: &str) -> Result<(), String> {
        status(with_bridge(|env, activity, cls| {
            let j_key = env.new_string(key).map_err(|e| e.to_string())?;
            let j_id = env.new_string(shortcut_id).map_err(|e| e.to_string())?;
            call_string(
                env,
                cls,
                jni::jni_str!("launchShortcut"),
                jni::jni_sig!(
                    "(Landroid/app/Activity;Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;"
                ),
                &[
                    JValue::Object(activity),
                    JValue::Object(&j_key),
                    JValue::Object(&j_id),
                ],
            )
        }))
    }

    /// App-private files directory (persistence home), if available.
    pub fn files_dir() -> Option<String> {
        call_string_activity(jni::jni_str!("filesDir"))
            .ok()
            .filter(|s| !s.is_empty())
    }

    /// App-private cache directory, if available.
    pub fn cache_dir() -> Option<String> {
        call_string_activity(jni::jni_str!("cacheDir"))
            .ok()
            .filter(|s| !s.is_empty())
    }

    /// Drain queued platform events. Each is one of
    /// `added|removed|changed|available|unavailable|shortcuts <pkg> <profileId>`,
    /// `resume`, `trim`, `back` (back button / predictive-back
    /// gesture commit: pop the shell layer stack; the activity
    /// never finishes on back), the widget/pin/backup events documented in
    /// WidgetBridge (`widget_ready`, `widget_editor_move/done/cancel
    /// <id> <x> <y> <w> <h>`, `import_zip_ready`, `profile_quiet
    /// <profileId> <0/1> <ok/pending>`, ...), or
    /// `config_changed <fontScale> <uiMode> <night>`, or `home_intent`
    /// (explicit MAIN+HOME / MAIN+LAUNCHER intent — HOME button or our
    /// own icon; reset to the home surface. Never sent on plain
    /// resume, and pin-confirmation intents never produce it), or
    /// `widget_views <id> ...` (native view VERIFIED visible with
    /// content: in overlay layer, attached, VISIBLE, measured > 0,
    /// visible content descendant — only then may the placeholder
    /// hide), `widget_unloaded <id> <stage>` (the reverse:
    /// views_empty / views_no_content / view_detached /
    /// view_not_in_layer / view_invisible / view_unmeasured /
    /// removed / recreated / refresh — placeholder back, placement
    /// kept; loaded state is reversible, never a latch),
    /// `widget_error <id> <stage> <message_token>` (info_missing /
    /// create_failed / recreate_failed / size_failed /
    /// awaiting_views_exhausted; show an error placeholder — a
    /// create_failed placement is kept and retried, unlike
    /// `widget_gone` which means the system no longer knows the id),
    /// `agent_request <reqId> <callerPackage> <base64(json)>`
    /// (an agent request arrived via the exported AgentService
    /// Messenger IPC; callerPackage is Binder-derived, `unknown`
    /// when the sending uid resolved to no package — the shell's
    /// capability prompt gates any action, answer with
    /// [`agent_respond`]), or
    /// `profile_available <profileId>` / `profile_unavailable
    /// <profileId>` / `profile_removed <profileId>` (profile
    /// unlock/lock/pause broadcasts: re-list apps, profiles and
    /// the shortcut sweep; on unavailable also drop every cached
    /// app/shortcut row for that profile — a locked Private Space
    /// must vanish from search and home immediately), or
    /// `shortcuts_sweep_truncated` (a sweep cap was hit), or
    /// `torch_changed 0/1` (flashlight changed outside rustyhome,
    /// e.g. quick-settings tile), or `import_encrypted_failed
    /// <reason>` (wrong_passphrase / corrupt / not_encrypted /
    /// unsupported_version / too_large / cancelled / io — offer a
    /// passphrase retry on wrong_passphrase), or
    /// `auto_backup_folder_ready` / `auto_backup_folder_failed`,
    /// or `auto_backup_done` / `auto_backup_failed <reason>`
    /// (no_folder / permission_lost / weak_passphrase / io).
    pub fn poll_events() -> Vec<String> {
        match call_string_activity(jni::jni_str!("pollEvents")) {
            Ok(raw) => raw
                .lines()
                .filter(|l| !l.is_empty())
                .map(|l| l.to_string())
                .collect(),
            Err(_) => Vec::new(),
        }
    }

    /// Set the wallpaper scroll offset, 0.0..=1.0 across home pages.
    pub fn set_wallpaper_offset(x: f32) {
        let _ = jni_helpers::with_env(|env| {
            let activity = jni_helpers::activity(env)?;
            let cls = jni_helpers::find_app_class(env, BRIDGE)?;
            env.call_static_method(
                &cls,
                jni::jni_str!("setWallpaperOffset"),
                jni::jni_sig!("(Landroid/app/Activity;F)V"),
                &[JValue::Object(&activity), JValue::Float(x)],
            )
            .map_err(|e| {
                env.exception_clear();
                e.to_string()
            })?;
            Ok(())
        });
    }

    pub fn open_home_settings() {
        call_bridge_void_activity(jni::jni_str!("openHomeSettings"));
    }

    pub fn open_wallpaper_picker() {
        call_bridge_void_activity(jni::jni_str!("openWallpaperPicker"));
    }

    /// Expand the notification shade (standard launcher swipe-down
    /// gesture). Goes through `LauncherBridge.expandNotifications`:
    /// hidden `StatusBarManager.expandNotificationsPanel` via
    /// reflection under the normal-level EXPAND_STATUS_BAR
    /// permission. Err (with the Java-side reason) where the hidden
    /// method is blocked; the system status-bar swipe is unaffected.
    pub fn expand_notifications() -> Result<(), String> {
        status(call_string_activity(jni::jni_str!("expandNotifications")))
    }

    pub fn is_home_role_held() -> bool {
        call_bridge_bool(jni::jni_str!("isHomeRoleHeld"))
    }

    pub fn request_home_role() {
        let _ = call_string_activity(jni::jni_str!("requestHomeRole"));
    }

    /// Total PSS of this process in KiB (0 if unavailable).
    pub fn pss_kb() -> i64 {
        call_string_activity(jni::jni_str!("pssKb"))
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0)
    }

    // ---- M2: widgets ----
    pub fn list_widget_providers() -> Vec<WidgetProvider> {
        let raw = match call_class_string_activity(
            "dev.rustyhome.WidgetBridge",
            jni::jni_str!("listProviders"),
        ) {
            Ok(r) => r,
            Err(_) => return Vec::new(),
        };
        let mut out = Vec::new();
        for line in raw.lines() {
            let parts: Vec<&str> = line.split('\t').collect();
            if parts.len() < 4 {
                continue;
            }
            let get = |i: usize| parts.get(i).copied().unwrap_or("");
            let num = |i: usize| get(i).trim().parse::<i64>().unwrap_or(0);
            out.push(WidgetProvider {
                key: parts[0].to_string(),
                label: parts[1].to_string(),
                package: parts[2].to_string(),
                class: parts[3].to_string(),
                profile_id: num(4) as i32,
                profile_serial: num(5),
                min_width_dp: num(6) as i32,
                min_height_dp: num(7) as i32,
                max_width_dp: num(8) as i32,
                max_height_dp: num(9) as i32,
                target_cell_w: num(10) as i32,
                target_cell_h: num(11) as i32,
                resize_mode: num(12) as i32,
                configure: get(13).to_string(),
                icon_png: b64_decode(get(14)),
            });
        }
        out
    }

    /// Allocate + bind a widget; completion arrives as a
    /// `widget_ready <id> <providerKey>` / `widget_cancelled <id>`
    /// platform event. Returns the allocated appWidgetId.
    pub fn start_widget_bind(provider_key: &str) -> Result<i32, String> {
        let raw = call_class_string_activity_str(
            "dev.rustyhome.WidgetBridge",
            jni::jni_str!("startBind"),
            provider_key,
        )?;
        raw.trim()
            .parse::<i32>()
            .map_err(|_| raw.trim().to_string())
    }

    /// Position the native widget overlay. Spec lines:
    /// `id,x,y,w,h,visible` in logical pixels (dp).
    /// Returns false on JNI failure so the shell does not mark
    /// the spec sent and lose it until geometry changes.
    pub fn sync_widgets(spec: &str) -> bool {
        with_class("dev.rustyhome.WidgetBridge", |env, activity, cls| {
            let j_spec = env.new_string(spec).map_err(|e| e.to_string())?;
            env.call_static_method(
                cls,
                jni::jni_str!("syncWidgets"),
                jni::jni_sig!("(Landroid/app/Activity;Ljava/lang/String;)V"),
                &[JValue::Object(activity), JValue::Object(&j_spec)],
            )
            .map_err(|e| {
                env.exception_clear();
                e.to_string()
            })?;
            Ok(())
        })
        .is_ok()
    }

    pub fn refresh_widget(id: i32) {
        let _ = with_class("dev.rustyhome.WidgetBridge", |env, activity, cls| {
            call_string(
                env,
                cls,
                jni::jni_str!("refreshWidget"),
                jni::jni_sig!("(Landroid/app/Activity;I)Ljava/lang/String;"),
                &[JValue::Object(activity), JValue::Int(id)],
            )
        });
    }

    pub fn delete_widget(id: i32) {
        let _ = with_class("dev.rustyhome.WidgetBridge", |env, activity, cls| {
            call_string(
                env,
                cls,
                jni::jni_str!("deleteWidget"),
                jni::jni_sig!("(Landroid/app/Activity;I)Ljava/lang/String;"),
                &[JValue::Object(activity), JValue::Int(id)],
            )
        });
    }

    /// Multi-line widget diagnostics from `WidgetBridge.diagnostics`
    /// (listening state, overlay layer snapshot, pending bind stage,
    /// per-widget stage/received/child_count/rect/recreated/last
    /// error, and the stage-tagged error ring). For the shell's
    /// diagnostics surface when a widget stays blank. Never empty:
    /// a JNI failure is reported in-band.
    pub fn widget_diagnostics() -> String {
        // No Activity argument: diagnostics is a static snapshot, so
        // it also works when the activity is paused/recreating.
        let result = jni_helpers::with_env(|env| {
            let cls = jni_helpers::find_app_class(env, "dev.rustyhome.WidgetBridge")?;
            call_string(
                env,
                &cls,
                jni::jni_str!("diagnostics"),
                jni::jni_sig!("()Ljava/lang/String;"),
                &[],
            )
        });
        match result {
            Ok(text) if !text.is_empty() => text,
            Ok(_) => "widget_diagnostics unavailable: empty bridge reply\n".to_string(),
            Err(e) => format!("widget_diagnostics unavailable: {e}\n"),
        }
    }

    /// Copy diagnostics text to the clipboard via
    /// `WidgetBridge.copyDiagnostics`. User-initiated only (the
    /// Settings button); nothing leaves the device.
    pub fn copy_diagnostics(text: &str) -> Result<(), String> {
        let raw = call_class_string_activity_str(
            "dev.rustyhome.WidgetBridge",
            jni::jni_str!("copyDiagnostics"),
            text,
        )?;
        if raw == "ok" {
            Ok(())
        } else {
            Err(raw)
        }
    }

    /// Share diagnostics text via the system chooser
    /// (`WidgetBridge.shareDiagnostics`, ACTION_SEND). The user
    /// picks the destination; rustyhome has no network.
    pub fn share_diagnostics(text: &str) -> Result<(), String> {
        let raw = call_class_string_activity_str(
            "dev.rustyhome.WidgetBridge",
            jni::jni_str!("shareDiagnostics"),
            text,
        )?;
        if raw == "ok" {
            Ok(())
        } else {
            Err(raw)
        }
    }

    /// Answer a pending agent request (see the `agent_request`
    /// platform event) with response JSON, via
    /// `AgentBridge.respond`. Returns false when the reqId is
    /// unknown/expired (120 s), the response exceeds 64 KiB (an
    /// error response is sent instead), or the caller's Messenger
    /// is dead.
    pub fn agent_respond(req_id: &str, json: &str) -> bool {
        jni_helpers::with_env(|env| {
            let cls = jni_helpers::find_app_class(env, "dev.rustyhome.AgentBridge")?;
            let j_req = env.new_string(req_id).map_err(|e| e.to_string())?;
            let j_json = env.new_string(json).map_err(|e| e.to_string())?;
            env.call_static_method(
                &cls,
                jni::jni_str!("respond"),
                jni::jni_sig!("(Ljava/lang/String;Ljava/lang/String;)Z"),
                &[JValue::Object(&j_req), JValue::Object(&j_json)],
            )
            .and_then(|v| v.z())
            .map_err(|e| {
                env.exception_clear();
                e.to_string()
            })
        })
        .unwrap_or(false)
    }

    // ---- M2: pin requests + backup + profiles (WidgetBridge) ----
    pub fn pin_info() -> String {
        call_class_string_activity("dev.rustyhome.WidgetBridge", jni::jni_str!("pinInfo"))
            .unwrap_or_default()
    }
    pub fn accept_pin(app_widget_id: i32) -> Result<(), String> {
        status(with_class(
            "dev.rustyhome.WidgetBridge",
            |env, activity, cls| {
                call_string(
                    env,
                    cls,
                    jni::jni_str!("acceptPin"),
                    jni::jni_sig!("(Landroid/app/Activity;I)Ljava/lang/String;"),
                    &[JValue::Object(activity), JValue::Int(app_widget_id)],
                )
            },
        ))
    }
    pub fn decline_pin() {
        let _ =
            call_class_string_activity("dev.rustyhome.WidgetBridge", jni::jni_str!("declinePin"));
    }
    pub fn export_layout(text: &str) -> Result<(), String> {
        status(call_class_string_activity_str(
            "dev.rustyhome.WidgetBridge",
            jni::jni_str!("exportLayout"),
            text,
        ))
    }
    pub fn import_layout() -> Result<(), String> {
        status(call_class_string_activity(
            "dev.rustyhome.WidgetBridge",
            jni::jni_str!("importLayout"),
        ))
    }
    pub fn take_imported_layout() -> Option<String> {
        call_class_string_activity(
            "dev.rustyhome.WidgetBridge",
            jni::jni_str!("takeImportedLayout"),
        )
        .ok()
        .filter(|s| !s.is_empty())
    }
    /// Pause/resume a profile. `Ok(true)` means the system needs
    /// user confirmation first ("pending"; the result arrives via
    /// the `profile_quiet` event / re-enumeration), `Ok(false)`
    /// means applied immediately.
    pub fn set_profile_quiet(profile_id: i32, quiet: bool) -> Result<bool, String> {
        match with_class("dev.rustyhome.WidgetBridge", |env, activity, cls| {
            call_string(
                env,
                cls,
                jni::jni_str!("setProfileQuiet"),
                jni::jni_sig!("(Landroid/app/Activity;IZ)Ljava/lang/String;"),
                &[
                    JValue::Object(activity),
                    JValue::Int(profile_id),
                    JValue::Bool(quiet),
                ],
            )
        }) {
            Ok(s) if s == "pending" => Ok(true),
            Ok(s) if s.is_empty() || s == "ok" => Ok(false),
            Ok(s) => Err(s),
            Err(e) => Err(e),
        }
    }

    // ---- M2: badges (opt-in, count-only) ----
    pub fn badge_counts() -> Vec<(String, i32, u32)> {
        let raw = match call_class_string_activity(
            "dev.rustyhome.BadgeBridge",
            jni::jni_str!("counts"),
        ) {
            Ok(r) => r,
            Err(_) => return Vec::new(),
        };
        raw.lines()
            .filter_map(|line| {
                let mut p = line.split('\t');
                let pkg = p.next()?.to_string();
                let profile: i32 = p.next()?.trim().parse().ok()?;
                let count: u32 = p.next()?.trim().parse().ok()?;
                Some((pkg, profile, count))
            })
            .collect()
    }
    pub fn notification_access_enabled() -> bool {
        call_class_bool("dev.rustyhome.BadgeBridge", jni::jni_str!("accessEnabled"))
    }
    pub fn open_notification_access_settings() {
        call_class_void_activity(
            "dev.rustyhome.BadgeBridge",
            jni::jni_str!("openAccessSettings"),
        );
    }

    // ---- M2: icon packs ----
    pub fn list_icon_packs() -> Vec<IconPack> {
        let raw = match call_class_string_activity(
            "dev.rustyhome.IconPackBridge",
            jni::jni_str!("listPacks"),
        ) {
            Ok(r) => r,
            Err(_) => return Vec::new(),
        };
        raw.lines()
            .filter_map(|line| {
                let mut p = line.splitn(2, '\t');
                let package = p.next()?.to_string();
                if package.is_empty() {
                    return None;
                }
                Some(IconPack {
                    package,
                    label: p.next().unwrap_or("").to_string(),
                })
            })
            .collect()
    }
    pub fn pack_drawables(pack: &str) -> Vec<String> {
        match call_class_string_activity_str(
            "dev.rustyhome.IconPackBridge",
            jni::jni_str!("packDrawables"),
            pack,
        ) {
            Ok(raw) => raw
                .lines()
                .filter(|l| !l.is_empty())
                .map(|l| l.to_string())
                .collect(),
            Err(_) => Vec::new(),
        }
    }

    // ---- M3: widget editor / announce / config / profiles / backup ZIP ----
    /// Show the native move/resize frame for a placed widget.
    /// `max_*_dp <= 0` means unbounded. Drag progress arrives as
    /// `widget_editor_move/done/cancel` platform events; a refused
    /// show arrives as `widget_editor_failed`.
    pub fn show_widget_editor(
        app_widget_id: i32,
        resize_mode: i32,
        min_width_dp: i32,
        min_height_dp: i32,
        max_width_dp: i32,
        max_height_dp: i32,
    ) -> Result<(), String> {
        status(with_class(
            "dev.rustyhome.WidgetBridge",
            |env, activity, cls| {
                call_string(
                    env,
                    cls,
                    jni::jni_str!("showWidgetEditor"),
                    jni::jni_sig!("(Landroid/app/Activity;IIIIII)Ljava/lang/String;"),
                    &[
                        JValue::Object(activity),
                        JValue::Int(app_widget_id),
                        JValue::Int(resize_mode),
                        JValue::Int(min_width_dp),
                        JValue::Int(min_height_dp),
                        JValue::Int(max_width_dp),
                        JValue::Int(max_height_dp),
                    ],
                )
            },
        ))
    }

    /// Dismiss the editor frame. No event (Rust initiated).
    pub fn hide_widget_editor() -> Result<(), String> {
        status(call_class_string_activity(
            "dev.rustyhome.WidgetBridge",
            jni::jni_str!("hideWidgetEditor"),
        ))
    }

    /// Provider/size fields for a bound widget, if the system knows it.
    pub fn widget_info(app_widget_id: i32) -> Option<WidgetInfo> {
        let raw = with_class("dev.rustyhome.WidgetBridge", |env, activity, cls| {
            call_string(
                env,
                cls,
                jni::jni_str!("widgetInfo"),
                jni::jni_sig!("(Landroid/app/Activity;I)Ljava/lang/String;"),
                &[JValue::Object(activity), JValue::Int(app_widget_id)],
            )
        })
        .ok()?;
        parse_widget_info(&raw)
    }

    /// Speak `text` through the accessibility service (TalkBack).
    /// Best-effort: no-op when no service is running.
    pub fn announce(text: &str) -> Result<(), String> {
        status(call_string_activity_str(jni::jni_str!("announce"), text))
    }

    pub fn accessibility_enabled() -> bool {
        call_bridge_bool(jni::jni_str!("accessibilityEnabled"))
    }

    pub fn config_info() -> DisplayConfig {
        call_string_activity(jni::jni_str!("configInfo"))
            .map(|raw| parse_config_info(&raw))
            .unwrap_or_default()
    }

    pub fn list_profiles() -> Vec<ProfileInfo> {
        call_string_activity(jni::jni_str!("listProfiles"))
            .map(|raw| parse_profiles(&raw))
            .unwrap_or_default()
    }

    /// Export a backup ZIP (spec from [`encode_backup_zip_spec`])
    /// through the document picker; completion is the
    /// `export_done` / `export_failed` platform event.
    pub fn export_backup_zip(spec: &str) -> Result<(), String> {
        status(call_class_string_activity_str(
            "dev.rustyhome.WidgetBridge",
            jni::jni_str!("exportBackupZip"),
            spec,
        ))
    }

    /// Import a backup ZIP through the document picker; completion
    /// is `import_zip_ready` (then [`take_imported_backup_zip`]) or
    /// `import_failed`.
    pub fn import_backup_zip() -> Result<(), String> {
        status(call_class_string_activity(
            "dev.rustyhome.WidgetBridge",
            jni::jni_str!("importBackupZip"),
        ))
    }

    /// Imported backup ZIP spec, returned once and cleared.
    pub fn take_imported_backup_zip() -> Option<String> {
        call_class_string_activity(
            "dev.rustyhome.WidgetBridge",
            jni::jni_str!("takeImportedBackupZip"),
        )
        .ok()
        .filter(|s| !s.is_empty())
    }

    // ---- platform quick actions + encrypted/auto backup ----
    //
    // Bridge protocol (see PlatformActionsBridge / WidgetBridge
    // class docs for the full contract):
    //   PlatformActionsBridge.action(Activity, command, arg)
    //     -> "ok" | "ok\t<detail>" | "error: ..." | "unsupported: ..."
    //   PlatformActionsBridge.capabilities(Activity)
    //     -> "name\t1-or-0\tdetail" lines (cached 5 min in Java)
    //   WidgetBridge.encryptBackupPayload(Activity, b64, passphrase)
    //   WidgetBridge.decryptBackupPayload(Activity, b64, passphrase)
    //     -> base64, or "error: ..." (classify_backup_crypto_error)
    //   WidgetBridge.exportEncryptedBackupZip(Activity, spec, passphrase)
    //     -> "ok" once the picker launches; export_done/export_failed
    //   WidgetBridge.importEncryptedBackupZip(Activity, passphrase)
    //     -> "ok" once launched; import_zip_ready (then
    //        take_imported_backup_zip) or
    //        "import_encrypted_failed <reason>" event
    //   WidgetBridge.chooseAutoBackupFolder(Activity)
    //     -> "ok" once launched; auto_backup_folder_ready/failed
    //   WidgetBridge.autoBackupStatus(Activity)
    //     -> "configured\tpermissionHeld" (0/1 fields)
    //   WidgetBridge.clearAutoBackupFolder(Activity) -> "ok"/"error:..."
    //   WidgetBridge.autoBackupNow(Activity, spec, passphrase)
    //     -> "ok" once started; auto_backup_done /
    //        "auto_backup_failed <reason>" event

    fn call_class_string_activity_str_str(
        class: &str,
        method: &'static jni::strings::JNIStr,
        arg_a: &str,
        arg_b: &str,
    ) -> Result<String, String> {
        with_class(class, |env, activity, cls| {
            let j_a = env.new_string(arg_a).map_err(|e| e.to_string())?;
            let j_b = env.new_string(arg_b).map_err(|e| e.to_string())?;
            call_string(
                env,
                cls,
                method,
                jni::jni_sig!(
                    "(Landroid/app/Activity;Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;"
                ),
                &[
                    JValue::Object(activity),
                    JValue::Object(&j_a),
                    JValue::Object(&j_b),
                ],
            )
        })
    }

    /// Run one platform action command (see the command table in
    /// PlatformActionsBridge). `Ok(detail)` on success — detail
    /// is "" normally, or a fallback token such as
    /// "fallback_show_alarms" / "fallback_main" when the exact
    /// request could not be honoured and a nearby screen opened
    /// instead; the shell must surface that. Prefer the typed
    /// wrappers below; this is the escape hatch.
    pub fn platform_action(command: &str, arg: &str) -> Result<String, String> {
        let raw = call_class_string_activity_str_str(
            "dev.rustyhome.PlatformActionsBridge",
            jni::jni_str!("action"),
            command,
            arg,
        )?;
        parse_platform_action_result(&raw)
    }

    /// Which action groups this device can fulfil, for greying
    /// out quick actions. Cached in Java for 5 minutes; actions
    /// themselves never consult the cache. `lock_screen` is
    /// always unavailable (device-admin/accessibility only).
    pub fn platform_capabilities() -> Vec<PlatformCapability> {
        call_class_string_activity(
            "dev.rustyhome.PlatformActionsBridge",
            jni::jni_str!("capabilities"),
        )
        .map(|raw| parse_capabilities(&raw))
        .unwrap_or_default()
    }

    fn torch_result(raw: Result<String, String>) -> Result<bool, String> {
        match raw?.as_str() {
            "0" => Ok(false),
            "1" => Ok(true),
            other => Err(format!("error: unexpected torch state {other:?}")),
        }
    }

    /// Toggle the flashlight (CameraManager; no CAMERA
    /// permission). Returns the new state.
    pub fn torch_toggle() -> Result<bool, String> {
        torch_result(platform_action("torch_toggle", ""))
    }

    /// Set the flashlight on/off. Returns the resulting state.
    pub fn torch_set(on: bool) -> Result<bool, String> {
        torch_result(platform_action("torch_set", if on { "1" } else { "0" }))
    }

    /// Current flashlight state. Err when there is no flash unit.
    /// External changes (quick-settings tile) also arrive as
    /// `torch_changed 0/1` platform events.
    pub fn torch_state() -> Result<bool, String> {
        torch_result(platform_action("torch_state", ""))
    }

    /// Open the camera app (photo, or video capture when
    /// `video`). No CAMERA permission: the camera app owns it.
    pub fn open_camera(video: bool) -> Result<(), String> {
        platform_action("camera_open", if video { "video" } else { "photo" })?;
        Ok(())
    }

    /// Open the calculator app (APP_CALCULATOR category, then
    /// known calculator packages).
    pub fn open_calculator() -> Result<(), String> {
        platform_action("calculator_open", "")?;
        Ok(())
    }

    /// Ask the clock app to set an alarm. `Ok("")` when accepted
    /// (its confirmation UI still shows — SKIP_UI is never used,
    /// it needs the SET_ALARM permission rustyhome does not
    /// declare); `Ok("fallback_show_alarms")` when the clock app
    /// refused and only the alarms list opened — the alarm was
    /// NOT set, tell the user.
    pub fn set_alarm(hour: u32, minute: u32, label: &str) -> Result<String, String> {
        validate_alarm(hour, minute)?;
        let label = flatten_arg_field(label, 100);
        let arg = if label.is_empty() {
            format!("{hour}\t{minute}")
        } else {
            format!("{hour}\t{minute}\t{label}")
        };
        platform_action("alarm_set", &arg)
    }

    pub fn show_alarms() -> Result<(), String> {
        platform_action("alarm_show", "")?;
        Ok(())
    }

    /// Ask the clock app to start a timer; same fallback
    /// contract as [`set_alarm`] ("fallback_show_timers").
    pub fn set_timer(seconds: u32, label: &str) -> Result<String, String> {
        validate_timer(seconds)?;
        let label = flatten_arg_field(label, 100);
        let arg = if label.is_empty() {
            format!("{seconds}")
        } else {
            format!("{seconds}\t{label}")
        };
        platform_action("timer_set", &arg)
    }

    pub fn show_timers() -> Result<(), String> {
        platform_action("timer_show", "")?;
        Ok(())
    }

    /// Open a system settings page: one of [`SETTINGS_PAGES`]
    /// (wifi, bluetooth, display, apps, battery, sound,
    /// location, main). `Ok("fallback_main")` when the page had
    /// no handler and main Settings opened instead.
    pub fn open_settings_page(page: &str) -> Result<String, String> {
        if !SETTINGS_PAGES.contains(&page) {
            return Err(format!("error: unknown settings page {page}"));
        }
        platform_action("settings_open", page)
    }

    /// Open a web search for `query` in the browser/handler app.
    /// TAP-ONLY: call solely from an explicit user tap; the
    /// query goes to the app the user then sees. Without
    /// `template`, ACTION_WEB_SEARCH decides the handler; with
    /// one (http(s), containing `%s`, chosen by shell/user —
    /// never hardcoded here) that URL opens instead.
    pub fn web_search(query: &str, template: Option<&str>) -> Result<(), String> {
        let arg = build_web_search_arg(query, template)?;
        platform_action("web_search", &arg)?;
        Ok(())
    }

    /// Open the dialer with `number` prefilled (ACTION_DIAL).
    /// TAP-ONLY; nothing is dialed until the user presses call.
    /// No CALL_PHONE permission.
    pub fn dial(number: &str) -> Result<(), String> {
        let number = clean_phone_number(number).ok_or("error: no dialable number")?;
        platform_action("dial", &number)?;
        Ok(())
    }

    /// Open the messaging app with number/body prefilled
    /// (ACTION_SENDTO smsto:). TAP-ONLY; the user presses send.
    /// No SEND_SMS permission.
    pub fn message(number: &str, body: &str) -> Result<(), String> {
        let number = clean_phone_number(number).ok_or("error: no dialable number")?;
        let body = flatten_arg_field(body, 1000);
        let arg = if body.is_empty() {
            number
        } else {
            format!("{number}\t{body}")
        };
        platform_action("message", &arg)?;
        Ok(())
    }

    /// Always `Err("unsupported: ...")`: locking needs
    /// device-admin or an accessibility service, neither of
    /// which rustyhome uses. Exists so the shell has one typed
    /// call to grey out via [`platform_capabilities`].
    pub fn lock_screen() -> Result<(), String> {
        platform_action("lock_screen", "")?;
        Ok(())
    }

    /// Encrypt backup payload bytes (normally the backup ZIP)
    /// with a passphrase: AES-256-GCM, PBKDF2-HMAC-SHA256 600k
    /// iterations, random salt/IV, versioned header. Passphrase
    /// must be at least [`MIN_BACKUP_PASSPHRASE_CHARS`]
    /// characters. Synchronous and deliberately slow (~a
    /// second); call off the UI path. The passphrase is not
    /// stored anywhere.
    pub fn encrypt_backup_payload(
        plain: &[u8],
        passphrase: &str,
    ) -> Result<Vec<u8>, BackupCryptoError> {
        if plain.len() > MAX_BACKUP_ZIP_TOTAL_BYTES {
            return Err(BackupCryptoError::TooLarge);
        }
        let raw = call_class_string_activity_str_str(
            "dev.rustyhome.WidgetBridge",
            jni::jni_str!("encryptBackupPayload"),
            &b64_encode(plain),
            passphrase,
        )
        .map_err(BackupCryptoError::Other)?;
        if raw.starts_with("error:") {
            return Err(classify_backup_crypto_error(&raw));
        }
        b64_decode_strict(raw.trim())
            .ok_or_else(|| BackupCryptoError::Other("bad base64 from bridge".into()))
    }

    /// Decrypt an encrypted-backup envelope. Wrong passphrase
    /// and corruption share
    /// [`BackupCryptoError::WrongPassphraseOrCorrupt`] and
    /// return nothing partial. Synchronous, same threading note
    /// as [`encrypt_backup_payload`].
    pub fn decrypt_backup_payload(
        envelope: &[u8],
        passphrase: &str,
    ) -> Result<Vec<u8>, BackupCryptoError> {
        let raw = call_class_string_activity_str_str(
            "dev.rustyhome.WidgetBridge",
            jni::jni_str!("decryptBackupPayload"),
            &b64_encode(envelope),
            passphrase,
        )
        .map_err(BackupCryptoError::Other)?;
        if raw.starts_with("error:") {
            return Err(classify_backup_crypto_error(&raw));
        }
        b64_decode_strict(raw.trim())
            .ok_or_else(|| BackupCryptoError::Other("bad base64 from bridge".into()))
    }

    /// Export an encrypted backup ZIP (spec from
    /// [`encode_backup_zip_spec`]) through the document picker;
    /// completion is the shared `export_done` / `export_failed`
    /// platform event. The file is `rustyhome-backup.rhb`
    /// ciphertext; only the passphrase opens it.
    pub fn export_encrypted_backup_zip(spec: &str, passphrase: &str) -> Result<(), String> {
        status(call_class_string_activity_str_str(
            "dev.rustyhome.WidgetBridge",
            jni::jni_str!("exportEncryptedBackupZip"),
            spec,
            passphrase,
        ))
    }

    /// Import an encrypted backup through the document picker;
    /// completion is `import_zip_ready` (then
    /// [`take_imported_backup_zip`], same as plain import) or
    /// an `import_encrypted_failed <reason>` event (reason:
    /// wrong_passphrase, corrupt, not_encrypted,
    /// unsupported_version, too_large, cancelled, io) so the
    /// shell can offer a passphrase retry. The decrypted ZIP
    /// passes the same hostile-archive validation as plain
    /// import before the spec is handed over.
    pub fn import_encrypted_backup_zip(passphrase: &str) -> Result<(), String> {
        status(call_class_string_activity_str(
            "dev.rustyhome.WidgetBridge",
            jni::jni_str!("importEncryptedBackupZip"),
            passphrase,
        ))
    }

    /// Ask the user to pick the auto-backup folder; the grant
    /// is persisted (read+write) across reboots. Completion is
    /// `auto_backup_folder_ready` / `auto_backup_folder_failed`.
    pub fn choose_auto_backup_folder() -> Result<(), String> {
        status(call_class_string_activity(
            "dev.rustyhome.WidgetBridge",
            jni::jni_str!("chooseAutoBackupFolder"),
        ))
    }

    pub fn auto_backup_status() -> AutoBackupStatus {
        call_class_string_activity(
            "dev.rustyhome.WidgetBridge",
            jni::jni_str!("autoBackupStatus"),
        )
        .map(|raw| parse_auto_backup_status(&raw))
        .unwrap_or_default()
    }

    /// Forget the auto-backup folder and release its grant.
    pub fn clear_auto_backup_folder() -> Result<(), String> {
        status(call_class_string_activity(
            "dev.rustyhome.WidgetBridge",
            jni::jni_str!("clearAutoBackupFolder"),
        ))
    }

    /// Write an encrypted backup into the chosen folder now
    /// (timestamped `.rhb`, newest 5 kept). `Ok` means started;
    /// completion is `auto_backup_done` /
    /// `auto_backup_failed <reason>`. There is no scheduler in
    /// the bridge and the passphrase is never stored, so the
    /// shell triggers this (layout change / app start) and
    /// supplies the passphrase every run. The folder may be a
    /// cloud provider's; only ciphertext lands there, though
    /// file names reveal backup times.
    pub fn auto_backup_now(spec: &str, passphrase: &str) -> Result<(), String> {
        status(call_class_string_activity_str_str(
            "dev.rustyhome.WidgetBridge",
            jni::jni_str!("autoBackupNow"),
            spec,
            passphrase,
        ))
    }

    pub fn feed_providers() -> Vec<FeedProvider> {
        call_class_string_activity(
            "dev.rustyhome.FeedOverlayBridge",
            jni::jni_str!("listProviders"),
        )
        .map(|raw| parse_feed_providers(&raw))
        .unwrap_or_default()
    }
    pub fn feed_bind(package: &str, class: &str) -> Result<(), String> {
        status(call_class_string_activity_str_str(
            "dev.rustyhome.FeedOverlayBridge",
            jni::jni_str!("bind"),
            package,
            class,
        ))
    }
    pub fn feed_scroll(phase: &str, progress: f32) -> Result<(), String> {
        let arg = format!("{phase}\t{}", progress.clamp(0.0, 1.0));
        status(call_class_string_activity_str(
            "dev.rustyhome.FeedOverlayBridge",
            jni::jni_str!("scroll"),
            &arg,
        ))
    }
    pub fn feed_open() -> Result<(), String> {
        status(call_class_string_activity(
            "dev.rustyhome.FeedOverlayBridge",
            jni::jni_str!("open"),
        ))
    }
    pub fn feed_close() -> Result<(), String> {
        status(call_class_string_activity(
            "dev.rustyhome.FeedOverlayBridge",
            jni::jni_str!("close"),
        ))
    }
    pub fn feed_unbind() -> Result<(), String> {
        status(call_class_string_activity(
            "dev.rustyhome.FeedOverlayBridge",
            jni::jni_str!("unbind"),
        ))
    }
    pub fn feed_status() -> String {
        call_class_string_activity("dev.rustyhome.FeedOverlayBridge", jni::jni_str!("status"))
            .unwrap_or_default()
    }
    /// Re-attach the overlay if the activity window token
    /// changed / attach went stale (resume, open, bind-again).
    pub fn feed_reattach() -> Result<(), String> {
        status(call_class_string_activity(
            "dev.rustyhome.FeedOverlayBridge",
            jni::jni_str!("reattach"),
        ))
    }
    /// Fallback: launch the provider's own activity
    /// (rustyfeed: dev.rustyhome.feed/.MainActivity) when the
    /// -1 panel path fails. No permission, no network.
    pub fn feed_open_fallback(package: &str) -> Result<(), String> {
        status(call_class_string_activity_str(
            "dev.rustyhome.FeedOverlayBridge",
            jni::jni_str!("openFallback"),
            package,
        ))
    }

    pub fn safe_area() -> Insets {
        if let Some(platform) = jni_helpers::platform() {
            if let Some(win) = platform.primary_window() {
                let i = win.safe_area_insets_logical();
                return Insets {
                    top: i.top,
                    bottom: i.bottom,
                    left: i.left,
                    right: i.right,
                };
            }
        }
        Insets::default()
    }

    /// Entry point called from the cdylib's `android_main`.
    /// `open` runs once the native window exists; it should open the
    /// main GPUI window.
    pub fn run(app: AndroidApp, open: impl FnOnce(&mut gpui::App) + 'static) {
        let _ = PROCESS_START.set(Instant::now());
        android_logger::init_once(
            android_logger::Config::default()
                .with_max_level(log::LevelFilter::Info)
                .with_tag("rustyhome"),
        );
        gpui_mobile::android::jni::install_panic_hook();
        log::info!("rustyhome android_main entered t={}ms", elapsed_ms());
        let _platform = gpui_mobile::android::jni::init_platform(&app);
        let shared = match gpui_mobile::android::jni::shared_platform() {
            Some(s) => s,
            None => {
                log::error!("shared_platform() returned None — aborting");
                return;
            }
        };
        gpui::Application::with_platform(shared.into_rc()).run(move |cx: &mut gpui::App| {
            log::info!("GPUI application callback t={}ms", elapsed_ms());
            open(cx);
        });
        log::info!("event loop exited");
    }
}

#[cfg(target_os = "android")]
pub use android_impl::*;

#[cfg(not(target_os = "android"))]
mod stub {
    use super::*;

    pub fn load_apps() -> Result<Vec<AppEntry>, String> {
        Err("not Android".into())
    }
    pub fn icon_png(
        _key: &str,
        _component: &str,
        _size_px: u32,
        _shape: &str,
        _themed: bool,
        _pack: &str,
        _override_drawable: &str,
    ) -> Vec<u8> {
        Vec::new()
    }
    pub fn launch_app(_key: &str) -> Result<(), String> {
        Err("not Android".into())
    }
    pub fn app_info(_key: &str) -> Result<(), String> {
        Err("not Android".into())
    }
    pub fn uninstall(_key: &str) -> Result<(), String> {
        Err("not Android".into())
    }
    pub fn shortcuts(_key: &str) -> Vec<Shortcut> {
        Vec::new()
    }
    pub fn list_all_shortcuts() -> Vec<ShortcutEntry> {
        Vec::new()
    }
    pub fn launch_shortcut(_key: &str, _shortcut_id: &str) -> Result<(), String> {
        Err("not Android".into())
    }
    pub fn files_dir() -> Option<String> {
        None
    }
    pub fn cache_dir() -> Option<String> {
        None
    }
    pub fn poll_events() -> Vec<String> {
        Vec::new()
    }
    pub fn set_wallpaper_offset(_x: f32) {}
    pub fn open_home_settings() {}
    pub fn open_wallpaper_picker() {}
    pub fn expand_notifications() -> Result<(), String> {
        Err("not Android".into())
    }
    pub fn is_home_role_held() -> bool {
        false
    }
    pub fn request_home_role() {}
    pub fn pss_kb() -> i64 {
        0
    }
    pub fn safe_area() -> Insets {
        Insets::default()
    }
    pub fn list_widget_providers() -> Vec<WidgetProvider> {
        Vec::new()
    }
    pub fn start_widget_bind(_provider_key: &str) -> Result<i32, String> {
        Err("not Android".into())
    }
    pub fn sync_widgets(_spec: &str) -> bool {
        true
    }
    pub fn refresh_widget(_id: i32) {}
    pub fn delete_widget(_id: i32) {}
    pub fn widget_diagnostics() -> String {
        "widget_diagnostics unavailable: not Android\n".to_string()
    }
    pub fn copy_diagnostics(_text: &str) -> Result<(), String> {
        Err("not Android".into())
    }
    pub fn share_diagnostics(_text: &str) -> Result<(), String> {
        Err("not Android".into())
    }
    pub fn agent_respond(_req_id: &str, _json: &str) -> bool {
        false
    }
    pub fn pin_info() -> String {
        String::new()
    }
    pub fn accept_pin(_app_widget_id: i32) -> Result<(), String> {
        Err("not Android".into())
    }
    pub fn decline_pin() {}
    pub fn export_layout(_text: &str) -> Result<(), String> {
        Err("not Android".into())
    }
    pub fn import_layout() -> Result<(), String> {
        Err("not Android".into())
    }
    pub fn take_imported_layout() -> Option<String> {
        None
    }
    pub fn set_profile_quiet(_profile_id: i32, _quiet: bool) -> Result<bool, String> {
        Err("not Android".into())
    }
    pub fn show_widget_editor(
        _app_widget_id: i32,
        _resize_mode: i32,
        _min_width_dp: i32,
        _min_height_dp: i32,
        _max_width_dp: i32,
        _max_height_dp: i32,
    ) -> Result<(), String> {
        Err("not Android".into())
    }
    pub fn hide_widget_editor() -> Result<(), String> {
        Ok(())
    }
    pub fn widget_info(_app_widget_id: i32) -> Option<WidgetInfo> {
        None
    }
    pub fn announce(_text: &str) -> Result<(), String> {
        Err("not Android".into())
    }
    pub fn accessibility_enabled() -> bool {
        false
    }
    pub fn config_info() -> DisplayConfig {
        DisplayConfig::default()
    }
    pub fn list_profiles() -> Vec<ProfileInfo> {
        Vec::new()
    }
    pub fn export_backup_zip(_spec: &str) -> Result<(), String> {
        Err("not Android".into())
    }
    pub fn import_backup_zip() -> Result<(), String> {
        Err("not Android".into())
    }
    pub fn take_imported_backup_zip() -> Option<String> {
        None
    }
    pub fn platform_action(_command: &str, _arg: &str) -> Result<String, String> {
        Err("not Android".into())
    }
    pub fn platform_capabilities() -> Vec<PlatformCapability> {
        Vec::new()
    }
    pub fn torch_toggle() -> Result<bool, String> {
        Err("not Android".into())
    }
    pub fn torch_set(_on: bool) -> Result<bool, String> {
        Err("not Android".into())
    }
    pub fn torch_state() -> Result<bool, String> {
        Err("not Android".into())
    }
    pub fn open_camera(_video: bool) -> Result<(), String> {
        Err("not Android".into())
    }
    pub fn open_calculator() -> Result<(), String> {
        Err("not Android".into())
    }
    pub fn set_alarm(_hour: u32, _minute: u32, _label: &str) -> Result<String, String> {
        Err("not Android".into())
    }
    pub fn show_alarms() -> Result<(), String> {
        Err("not Android".into())
    }
    pub fn set_timer(_seconds: u32, _label: &str) -> Result<String, String> {
        Err("not Android".into())
    }
    pub fn show_timers() -> Result<(), String> {
        Err("not Android".into())
    }
    pub fn open_settings_page(_page: &str) -> Result<String, String> {
        Err("not Android".into())
    }
    pub fn web_search(_query: &str, _template: Option<&str>) -> Result<(), String> {
        Err("not Android".into())
    }
    pub fn dial(_number: &str) -> Result<(), String> {
        Err("not Android".into())
    }
    pub fn message(_number: &str, _body: &str) -> Result<(), String> {
        Err("not Android".into())
    }
    pub fn lock_screen() -> Result<(), String> {
        Err("unsupported: locking the screen requires device-admin \
                or an accessibility service, neither of which rustyhome uses"
            .into())
    }
    pub fn feed_providers() -> Vec<FeedProvider> {
        Vec::new()
    }
    pub fn feed_bind(_package: &str, _class: &str) -> Result<(), String> {
        Err("not Android".into())
    }
    pub fn feed_scroll(_phase: &str, _progress: f32) -> Result<(), String> {
        Err("not Android".into())
    }
    pub fn feed_open() -> Result<(), String> {
        Err("not Android".into())
    }
    pub fn feed_close() -> Result<(), String> {
        Err("not Android".into())
    }
    pub fn feed_unbind() -> Result<(), String> {
        Err("not Android".into())
    }
    pub fn feed_status() -> String {
        String::new()
    }
    pub fn feed_reattach() -> Result<(), String> {
        Err("not Android".into())
    }
    pub fn feed_open_fallback(_package: &str) -> Result<(), String> {
        Err("not Android".into())
    }
    pub fn encrypt_backup_payload(
        _plain: &[u8],
        _passphrase: &str,
    ) -> Result<Vec<u8>, BackupCryptoError> {
        Err(BackupCryptoError::Other("not Android".into()))
    }
    pub fn decrypt_backup_payload(
        _envelope: &[u8],
        _passphrase: &str,
    ) -> Result<Vec<u8>, BackupCryptoError> {
        Err(BackupCryptoError::Other("not Android".into()))
    }
    pub fn export_encrypted_backup_zip(_spec: &str, _passphrase: &str) -> Result<(), String> {
        Err("not Android".into())
    }
    pub fn import_encrypted_backup_zip(_passphrase: &str) -> Result<(), String> {
        Err("not Android".into())
    }
    pub fn choose_auto_backup_folder() -> Result<(), String> {
        Err("not Android".into())
    }
    pub fn auto_backup_status() -> AutoBackupStatus {
        AutoBackupStatus::default()
    }
    pub fn clear_auto_backup_folder() -> Result<(), String> {
        Err("not Android".into())
    }
    pub fn auto_backup_now(_spec: &str, _passphrase: &str) -> Result<(), String> {
        Err("not Android".into())
    }
    pub fn badge_counts() -> Vec<(String, i32, u32)> {
        Vec::new()
    }
    pub fn notification_access_enabled() -> bool {
        false
    }
    pub fn open_notification_access_settings() {}
    pub fn list_icon_packs() -> Vec<IconPack> {
        Vec::new()
    }
    pub fn pack_drawables(_pack: &str) -> Vec<String> {
        Vec::new()
    }

    pub fn show_keyboard() {}
    pub fn hide_keyboard() {}
    pub fn keyboard_height() -> f32 {
        0.0
    }
    pub fn set_text_input_callback(_cb: Option<Box<dyn FnMut(&str)>>) {}
}

#[cfg(not(target_os = "android"))]
pub use stub::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profiles_parse_with_and_without_private_column() {
        let raw = "0\t0\t0\t0\t1\t0\n10\t11\t1\t1\t0\t0\n12\t13\t0\t0\t0\t1\n";
        let profiles = parse_profiles(raw);
        assert_eq!(profiles.len(), 3);
        assert!(profiles[0].is_primary && !profiles[0].is_private);
        assert!(profiles[1].is_managed && profiles[1].is_quiet);
        assert!(!profiles[1].is_locked, "paused work is not locked");
        assert!(profiles[2].is_private && !profiles[2].is_managed);
        assert!(!profiles[2].is_locked, "unlocked private space");
        // Older bridge without the private column defaults to false.
        let old = parse_profiles("0\t0\t0\t0\t1\n");
        assert_eq!(old.len(), 1);
        assert!(!old[0].is_private);
        assert!(parse_profiles("").is_empty());
    }

    #[test]
    fn profiles_parse_locked_and_entrypoint_hidden() {
        // Locked private, entrypoint hidden.
        let locked = parse_profiles("12\t13\t0\t1\t0\t1\t1\t1\n");
        assert!(locked[0].is_locked && locked[0].is_entrypoint_hidden);
        // Locked is derived from private+quiet for an older bridge
        // without the locked/hidden columns.
        let derived = parse_profiles("12\t13\t0\t1\t0\t1\n");
        assert!(derived[0].is_locked && !derived[0].is_entrypoint_hidden);
        // Fail-closed unknown-type quiet profile: bridge sets
        // locked without private.
        let unknown = parse_profiles("14\t15\t1\t1\t0\t0\t1\t0\n");
        assert!(unknown[0].is_locked && !unknown[0].is_private);
        // Entrypoint-hidden is forced off for non-private rows.
        let work = parse_profiles("10\t11\t1\t0\t0\t0\t0\t1\n");
        assert!(!work[0].is_entrypoint_hidden && !work[0].is_locked);
    }

    #[test]
    fn shortcut_sweep_parses_kinds_and_profiles() {
        let raw = concat!(
            "a.a/a.a.Main@0\tid1\tNew chat\tChat\ta.a\t0\t0\t0\t3\t0\t0\n",
            "b.b/b.b.Main@11\tid2\tWork doc\tDocs\tb.b\t10\t11\t1\t4\t1\t0\n",
            "c.c/c.c.Main@13\tid3\tSecret\tVault\tc.c\t12\t13\t0\t2\t0\t1\n",
        );
        let entries = parse_shortcut_sweep(raw);
        assert_eq!(entries.len(), 3);
        assert!(entries[0].is_dynamic && entries[0].is_manifest && !entries[0].is_pinned);
        assert!(entries[1].is_pinned && entries[1].is_managed && entries[1].profile_id == 10);
        assert!(entries[2].is_manifest && entries[2].is_private);
        assert_eq!(entries[0].app_label, "Chat");
        assert!(parse_shortcut_sweep("").is_empty());
    }

    #[test]
    fn shortcut_sweep_dedupes_caps_and_skips_malformed() {
        let mut raw = String::new();
        // Duplicate (app_key, id) keeps the first row.
        raw.push_str("a.a/a.a.Main@0\tid0\tFirst\tA\ta.a\t0\t0\t0\t1\t0\t0\n");
        raw.push_str("a.a/a.a.Main@0\tid0\tDupe\tA\ta.a\t0\t0\t1\t1\t0\t0\n");
        // Malformed / empty-id rows are skipped.
        raw.push_str("too\tfew\n");
        raw.push_str("a.a/a.a.Main@0\t\tNoId\tA\ta.a\t0\t0\t0\t1\t0\t0\n");
        // Per-app cap.
        for i in 1..(MAX_SHORTCUTS_PER_APP + 5) {
            raw.push_str(&format!(
                "a.a/a.a.Main@0\tid{i}\tL{i}\tA\ta.a\t0\t0\t{i}\t1\t0\t0\n"
            ));
        }
        let entries = parse_shortcut_sweep(&raw);
        assert_eq!(entries.len(), MAX_SHORTCUTS_PER_APP);
        assert_eq!(entries[0].label, "First");
        // Total cap across many apps.
        let mut big = String::new();
        for app in 0..(MAX_SHORTCUT_SWEEP_ENTRIES + 10) {
            big.push_str(&format!(
                "p{app}.x/p{app}.x.Main@0\tid\tL\tA\tp{app}.x\t0\t0\t0\t1\t0\t0\n"
            ));
        }
        assert_eq!(parse_shortcut_sweep(&big).len(), MAX_SHORTCUT_SWEEP_ENTRIES);
    }

    #[test]
    fn config_info_parses_and_defaults() {
        let cfg = parse_config_info("1.3\t33\t2\t420");
        assert_eq!(cfg.font_scale, 1.3);
        assert_eq!(cfg.night, 2);
        assert_eq!(cfg.density_dpi, 420);
        assert_eq!(parse_config_info("").font_scale, 1.0);
        assert_eq!(parse_config_info("bogus").font_scale, 1.0);
        assert_eq!(parse_config_info("-1").font_scale, 1.0);
    }

    #[test]
    fn widget_info_parses() {
        let info = parse_widget_info("a.a/a.a.W@0\t110\t40\t0\t0\t2\t1\t3\t").unwrap();
        assert_eq!(info.resize_mode, 3);
        assert_eq!(info.min_width_dp, 110);
        assert!(parse_widget_info("").is_none());
        assert!(parse_widget_info("onlykey").is_none());
    }

    #[test]
    fn backup_zip_spec_round_trip() {
        let entries = vec![
            ("manifest.json".to_string(), b"{\"v\":1}".to_vec()),
            ("layout.json".to_string(), vec![0u8, 1, 2, 250, 251]),
        ];
        let spec = encode_backup_zip_spec(&entries).unwrap();
        assert_eq!(parse_backup_zip_spec(&spec).unwrap(), entries);
    }

    #[test]
    fn backup_zip_spec_refuses_hostile_entries() {
        for bad in [
            "../evil\tQQ==\n",
            "/abs\tQQ==\n",
            "a//b\tQQ==\n",
            "a\\b\tQQ==\n",
            "ok.json\tnot!base64\n",
            "ok.json\tQQ\n",
            "dup.json\tQQ==\ndup.json\tQQ==\n",
            "no-tab-line\n",
            "",
        ] {
            assert!(parse_backup_zip_spec(bad).is_err(), "{bad:?}");
        }
        assert!(encode_backup_zip_spec(&[]).is_err());
        assert!(encode_backup_zip_spec(&[("../x".into(), vec![1])]).is_err());
        assert!(b64_decode_strict("QQ==").unwrap() == b"A");
        assert!(b64_decode_strict("QQ=A").is_none());
        assert!(b64_decode_strict("QQ==QQ==").is_none());
    }
    #[test]
    fn platform_action_result_parses_ok_detail_and_errors() {
        assert_eq!(parse_platform_action_result("ok").unwrap(), "");
        assert_eq!(parse_platform_action_result("ok\t1").unwrap(), "1");
        assert_eq!(
            parse_platform_action_result("ok\tfallback_show_alarms").unwrap(),
            "fallback_show_alarms"
        );
        assert!(parse_platform_action_result("error: no flash unit").is_err());
        assert!(parse_platform_action_result("unsupported: device-admin").is_err());
        assert!(parse_platform_action_result("").is_err());
    }

    #[test]
    fn capabilities_parse() {
        let caps =
            parse_capabilities("torch\t1\tflash unit\nlock_screen\t0\trequires device-admin\n\n");
        assert_eq!(caps.len(), 2);
        assert!(caps[0].available && caps[0].name == "torch");
        assert!(!caps[1].available);
        assert!(parse_capabilities("").is_empty());
    }

    #[test]
    fn phone_number_cleaning() {
        assert_eq!(
            clean_phone_number("+48 600-100-200").unwrap(),
            "+48600100200"
        );
        assert_eq!(clean_phone_number("(600) 100.200").unwrap(), "600100200");
        assert_eq!(clean_phone_number("*#06#").unwrap(), "*#06#");
        assert_eq!(clean_phone_number("112").unwrap(), "112");
        assert!(clean_phone_number("").is_none());
        assert!(clean_phone_number("+").is_none());
        assert!(clean_phone_number("call me").is_none());
        // A + in the middle is dropped, not kept.
        assert_eq!(clean_phone_number("600+100").unwrap(), "600100");
    }

    #[test]
    fn alarm_timer_and_search_arg_validation() {
        assert!(validate_alarm(7, 30).is_ok());
        assert!(validate_alarm(24, 0).is_err());
        assert!(validate_alarm(7, 60).is_err());
        assert!(validate_timer(60).is_ok());
        assert!(validate_timer(0).is_err());
        assert!(validate_timer(MAX_TIMER_SECONDS + 1).is_err());
        assert_eq!(
            build_web_search_arg("rusty home", None).unwrap(),
            "rusty home"
        );
        assert_eq!(
            build_web_search_arg("a\tb", Some("https://example.org/?q=%s")).unwrap(),
            "a b\thttps://example.org/?q=%s"
        );
        assert!(build_web_search_arg("", None).is_err());
        assert!(build_web_search_arg("x", Some("https://example.org/")).is_err());
        assert!(build_web_search_arg("x", Some("javascript:alert(%s)")).is_err());
        assert!(SETTINGS_PAGES.contains(&"battery"));
    }

    #[test]
    fn backup_crypto_error_classification() {
        assert_eq!(
            classify_backup_crypto_error("error: wrong passphrase or corrupted backup"),
            BackupCryptoError::WrongPassphraseOrCorrupt
        );
        assert_eq!(
            classify_backup_crypto_error("error: not a rustyhome encrypted backup"),
            BackupCryptoError::NotEncrypted
        );
        assert_eq!(
            classify_backup_crypto_error("error: unsupported encrypted backup version"),
            BackupCryptoError::UnsupportedVersion
        );
        assert_eq!(
            classify_backup_crypto_error("error: passphrase must be at least 8 characters"),
            BackupCryptoError::WeakPassphrase
        );
        assert_eq!(
            classify_backup_crypto_error("error: passphrase is empty"),
            BackupCryptoError::EmptyPassphrase
        );
        assert!(matches!(
            classify_backup_crypto_error("error: something else"),
            BackupCryptoError::Other(_)
        ));
    }

    #[test]
    fn auto_backup_status_parses() {
        assert_eq!(
            parse_auto_backup_status("1\t1"),
            AutoBackupStatus {
                configured: true,
                permission_held: true
            }
        );
        assert_eq!(
            parse_auto_backup_status("1\t0"),
            AutoBackupStatus {
                configured: true,
                permission_held: false
            }
        );
        assert_eq!(parse_auto_backup_status(""), AutoBackupStatus::default());
    }
}
