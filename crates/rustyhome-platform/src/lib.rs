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
    /// Opaque key understood by [`launch_app`] (component + profile).
    pub key: String,
    pub label: String,
    pub package: String,
    /// PNG bytes of the rendered icon (may be empty if rendering failed).
    pub icon_png: Vec<u8>,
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
    PROCESS_START.get().map(|t| t.elapsed().as_millis()).unwrap_or(0)
}

#[cfg(target_os = "android")]
mod android_impl {
    use super::*;
    use gpui_mobile::android::jni as jni_helpers;
    use jni::objects::JValue;

    pub use android_activity::AndroidApp;
    pub use gpui_mobile::{hide_keyboard, keyboard_height, set_text_input_callback, show_keyboard};

    const BRIDGE: &str = "dev.rustyhome.LauncherBridge";

    fn call_bridge_string(method: &'static jni::strings::JNIStr) -> Result<String, String> {
        jni_helpers::with_env(|env| {
            let activity = jni_helpers::activity(env)?;
            let cls = jni_helpers::find_app_class(env, BRIDGE)?;
            let result = env
                .call_static_method(
                    &cls,
                    method,
                    jni::jni_sig!("(Landroid/app/Activity;)Ljava/lang/String;"),
                    &[JValue::Object(&activity)],
                )
                .and_then(|v| v.l())
                .map_err(|e| {
                    env.exception_clear();
                    e.to_string()
                })?;
            Ok(jni_helpers::get_string(env, &result))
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

    fn call_bridge_void_str(method: &'static jni::strings::JNIStr, arg: &str) -> Result<(), String> {
        let arg = arg.to_owned();
        jni_helpers::with_env(|env| {
            let activity = jni_helpers::activity(env)?;
            let cls = jni_helpers::find_app_class(env, BRIDGE)?;
            let j_arg = env.new_string(&arg).map_err(|e| e.to_string())?;
            env.call_static_method(
                &cls,
                method,
                jni::jni_sig!("(Landroid/app/Activity;Ljava/lang/String;)V"),
                &[JValue::Object(&activity), JValue::Object(&j_arg)],
            )
            .map_err(|e| {
                env.exception_clear();
                e.to_string()
            })?;
            Ok(())
        })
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

    /// Enumerate launchable apps via LauncherApps (all profiles).
    /// Wire format from Java, one app per line:
    /// `key \t label \t package \t base64-png-icon`
    pub fn load_apps() -> Result<Vec<AppEntry>, String> {
        let raw = call_bridge_string(jni::jni_str!("listApps"))?;
        let mut apps = Vec::new();
        for line in raw.lines() {
            let mut parts = line.split('\t');
            let (Some(key), Some(label), Some(package)) =
                (parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            let icon_png = parts.next().map(b64_decode).unwrap_or_default();
            apps.push(AppEntry {
                key: key.to_string(),
                label: label.to_string(),
                package: package.to_string(),
                icon_png,
            });
        }
        apps.sort_by(|a, b| a.label.to_lowercase().cmp(&b.label.to_lowercase()));
        Ok(apps)
    }

    pub fn launch_app(key: &str) -> Result<(), String> {
        call_bridge_void_str(jni::jni_str!("launch"), key)
    }

    pub fn is_home_role_held() -> bool {
        call_bridge_bool(jni::jni_str!("isHomeRoleHeld"))
    }

    pub fn request_home_role() {
        let _ = call_bridge_string(jni::jni_str!("requestHomeRole"));
    }

    /// Total PSS of this process in KiB (0 if unavailable).
    pub fn pss_kb() -> i64 {
        call_bridge_string(jni::jni_str!("pssKb"))
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0)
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
    pub fn launch_app(_key: &str) -> Result<(), String> {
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
    pub fn show_keyboard() {}
    pub fn hide_keyboard() {}
    pub fn keyboard_height() -> f32 {
        0.0
    }
    pub fn set_text_input_callback(_cb: Option<Box<dyn FnMut(&str)>>) {}
}

#[cfg(not(target_os = "android"))]
pub use stub::*;
