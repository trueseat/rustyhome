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
    /// PNG bytes of the rendered icon (144px, circle-masked adaptive;
    /// may be empty if rendering failed).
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
    /// render as circle). `themed` uses the monochrome layer on a solid
    /// system-tinted background where available (API 33+ adaptive icons).
    /// Empty vec if the key is unknown or rendering failed.
    pub fn icon_png(
        key: &str,
        component: &str,
        size_px: u32,
        shape: &str,
        themed: bool,
        pack: &str,
        override_drawable: &str,
    ) -> Vec<u8> {
        let size = size_px.min(i32::MAX as u32) as i32;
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
    /// `shortcuts_sweep_truncated` (a sweep cap was hit).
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
}
