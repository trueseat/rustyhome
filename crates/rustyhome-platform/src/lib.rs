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
    /// 0 if unknown (e.g. installed only in another profile).
    pub version_code: i64,
    /// Last update time in epoch ms; 0 if unknown.
    pub last_update_ms: i64,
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
    ///  profileSerial, isManaged, isQuiet, versionCode, lastUpdateMs`
    /// (trailing fields default if absent).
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
                version_code: parse_i64(9),
                last_update_ms: parse_i64(10),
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

    /// App shortcuts for an app key, in rank order. Empty if none, if
    /// the key is unknown, or if we are not the default launcher.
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
    /// `resume`, or `trim`.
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
    pub fn sync_widgets(spec: &str) {
        let _ = with_class("dev.rustyhome.WidgetBridge", |env, activity, cls| {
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
    pub fn export_layout(text: &str) {
        let _ = call_class_string_activity_str(
            "dev.rustyhome.WidgetBridge",
            jni::jni_str!("exportLayout"),
            text,
        );
    }
    pub fn import_layout() {
        let _ =
            call_class_string_activity("dev.rustyhome.WidgetBridge", jni::jni_str!("importLayout"));
    }
    pub fn take_imported_layout() -> Option<String> {
        call_class_string_activity(
            "dev.rustyhome.WidgetBridge",
            jni::jni_str!("takeImportedLayout"),
        )
        .ok()
        .filter(|s| !s.is_empty())
    }
    pub fn set_profile_quiet(profile_id: i32, quiet: bool) -> Result<(), String> {
        status(with_class(
            "dev.rustyhome.WidgetBridge",
            |env, activity, cls| {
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
            },
        ))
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
    pub fn sync_widgets(_spec: &str) {}
    pub fn delete_widget(_id: i32) {}
    pub fn pin_info() -> String {
        String::new()
    }
    pub fn accept_pin(_app_widget_id: i32) -> Result<(), String> {
        Err("not Android".into())
    }
    pub fn decline_pin() {}
    pub fn export_layout(_text: &str) {}
    pub fn import_layout() {}
    pub fn take_imported_layout() -> Option<String> {
        None
    }
    pub fn set_profile_quiet(_profile_id: i32, _quiet: bool) -> Result<(), String> {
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
