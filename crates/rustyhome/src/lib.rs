//! rustyhome M0 spike: full-screen GPUI home activity.
//!
//! Throwaway-quality but measured: real installed apps (icons + labels
//! via the Java LauncherApps bridge), momentum scroll grid, tap to
//! launch, long-press stub, IME search, frame/cold-start/PSS stats
//! on screen and in logcat (local only). See docs/M0-SPIKE.md.

use gpui::{div, img, prelude::*, px, rgb, rgba, App, Context, RenderImage, Window, WindowOptions};
use rustyhome_platform as platform;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Instant;

thread_local! {
    static PENDING_TEXT: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

struct AppView {
    key: String,
    label: String,
    icon: Option<Arc<RenderImage>>,
}

pub struct Home {
    apps: Vec<AppView>,
    query: String,
    search_focused: bool,
    status: String,
    load_ms: u128,
    first_frame_ms: Option<u128>,
    home_held: bool,
    insets: platform::Insets,
    frame_deltas_ms: VecDeque<f32>,
    last_render: Option<Instant>,
    frame_count: u64,
    press: Option<(String, Instant)>,
}

fn decode_icon(png: &[u8]) -> Option<Arc<RenderImage>> {
    if png.is_empty() {
        return None;
    }
    let decoded = image::load_from_memory(png).ok()?.to_rgba8();
    // GPUI expects BGRA byte order in the RenderImage buffer.
    let mut bgra = decoded;
    for pixel in bgra.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new(smallvec::smallvec![
        image::Frame::new(bgra)
    ])))
}

impl Home {
    fn new() -> Self {
        let started = Instant::now();
        let (apps, status) = match platform::load_apps() {
            Ok(entries) => {
                let n = entries.len();
                let views = entries
                    .into_iter()
                    .map(|e| AppView {
                        icon: decode_icon(&e.icon_png),
                        key: e.key,
                        label: e.label,
                    })
                    .collect();
                (views, format!("{n} apps"))
            }
            Err(e) => (Vec::new(), format!("load_apps failed: {e}")),
        };
        let load_ms = started.elapsed().as_millis();
        log::info!(
            "rustyhome: {} apps loaded+decoded in {}ms (t={}ms)",
            apps.len(),
            load_ms,
            platform::elapsed_ms()
        );
        platform::set_text_input_callback(Some(Box::new(|text: &str| {
            PENDING_TEXT.with(|p| p.borrow_mut().push(text.to_string()));
        })));
        Self {
            apps,
            query: String::new(),
            search_focused: false,
            status,
            load_ms,
            first_frame_ms: None,
            home_held: platform::is_home_role_held(),
            insets: platform::safe_area(),
            frame_deltas_ms: VecDeque::with_capacity(240),
            last_render: None,
            frame_count: 0,
            press: None,
        }
    }

    fn drain_text(&mut self) {
        let texts: Vec<String> = PENDING_TEXT.with(|p| p.borrow_mut().drain(..).collect());
        for text in texts {
            match text.as_str() {
                "\x08" => {
                    self.query.pop();
                }
                "\x1b" | "\n" | "\r" => {
                    self.search_focused = false;
                    platform::hide_keyboard();
                }
                other if !other.starts_with('\x1b') => {
                    self.query.push_str(other);
                }
                _ => {}
            }
        }
    }

    fn frame_p95_ms(&self) -> f32 {
        if self.frame_deltas_ms.is_empty() {
            return 0.0;
        }
        let mut sorted: Vec<f32> = self.frame_deltas_ms.iter().copied().collect();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let idx = ((sorted.len() as f32 * 0.95) as usize).min(sorted.len() - 1);
        sorted[idx]
    }
}

impl Render for Home {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        if self.first_frame_ms.is_none() {
            self.first_frame_ms = Some(platform::elapsed_ms());
            log::info!(
                "rustyhome: first frame t={}ms pss={}KiB",
                platform::elapsed_ms(),
                platform::pss_kb()
            );
        }
        if let Some(last) = self.last_render {
            let delta = now.duration_since(last).as_secs_f32() * 1000.0;
            // Ignore idle gaps; only consecutive-frame deltas say anything
            // about scroll smoothness.
            if delta < 100.0 {
                if self.frame_deltas_ms.len() >= 240 {
                    self.frame_deltas_ms.pop_front();
                }
                self.frame_deltas_ms.push_back(delta);
            }
        }
        self.last_render = Some(now);
        self.frame_count += 1;
        if self.frame_count % 120 == 0 {
            log::info!(
                "rustyhome: frame {} p95={:.2}ms pss={}KiB",
                self.frame_count,
                self.frame_p95_ms(),
                platform::pss_kb()
            );
        }
        self.drain_text();

        let query = self.query.to_lowercase();
        let visible: Vec<usize> = self
            .apps
            .iter()
            .enumerate()
            .filter(|(_, a)| query.is_empty() || a.label.to_lowercase().contains(&query))
            .map(|(i, _)| i)
            .collect();

        let stats = format!(
            "{} · load {}ms · first frame {}ms · frame p95 {:.1}ms · PSS {}MiB · home role: {}",
            self.status,
            self.load_ms,
            self.first_frame_ms.unwrap_or(0),
            self.frame_p95_ms(),
            platform::pss_kb() / 1024,
            if self.home_held { "held" } else { "not held" },
        );
        let search_label = if self.query.is_empty() {
            "Search apps…".to_string()
        } else {
            self.query.clone()
        };
        let top_pad = self.insets.top.max(24.0);
        let bottom_pad = self.insets.bottom.max(12.0);

        let mut grid = div()
            .id("app-grid")
            .flex()
            .flex_wrap()
            .w_full()
            .px_2()
            .overflow_y_scroll();
        for idx in visible {
            let app = &self.apps[idx];
            let key_down = app.key.clone();
            let key_click = app.key.clone();
            let label_click = app.label.clone();
            let icon_el = match &app.icon {
                Some(icon) => img(icon.clone()).size(px(52.0)).into_any_element(),
                None => div()
                    .size(px(52.0))
                    .rounded_xl()
                    .bg(rgba(0xffffff33))
                    .into_any_element(),
            };
            grid = grid.child(
                div()
                    .id(gpui::ElementId::Name(app.key.clone().into()))
                    .role(gpui::Role::Button)
                    .aria_label(app.label.clone())
                    .flex()
                    .flex_col()
                    .items_center()
                    .w(px(84.0))
                    .py_2()
                    .gap_1()
                    .child(icon_el)
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(0xffffff))
                            .child(app.label.clone()),
                    )
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(move |this, _ev, _win, _cx| {
                            this.press = Some((key_down.clone(), Instant::now()));
                        }),
                    )
                    .on_click(cx.listener(move |this, _ev, _win, cx| {
                        let long = this
                            .press
                            .take()
                            .map(|(k, t)| k == key_click && t.elapsed().as_millis() > 500)
                            .unwrap_or(false);
                        if long {
                            this.status = format!("long-press: {label_click} (menu stub)");
                            cx.notify();
                        } else {
                            match platform::launch_app(&key_click) {
                                Ok(()) => {
                                    this.status = format!("launched {label_click}");
                                }
                                Err(e) => {
                                    this.status = format!("launch failed: {e}");
                                }
                            }
                            cx.notify();
                        }
                    })),
            );
        }

        div()
            .flex()
            .flex_col()
            .size_full()
            // Translucent: wallpaper should show through if the surface
            // has alpha (M0 wallpaper test); opaque fallback otherwise.
            .bg(rgba(0x101014b3))
            .text_color(rgb(0xffffff))
            .pt(px(top_pad))
            .pb(px(bottom_pad))
            .child(
                div()
                    .px_4()
                    .py_2()
                    .child(div().text_lg().child("rustyhome M0 spike"))
                    .child(div().text_xs().text_color(rgb(0xbbbbbb)).child(stats)),
            )
            .child(
                div()
                    .id("search")
                    .role(gpui::Role::TextInput)
                    .aria_label("Search apps")
                    .mx_4()
                    .my_2()
                    .px_4()
                    .py_3()
                    .rounded_full()
                    .bg(rgba(0xffffff2e))
                    .child(search_label)
                    .on_click(cx.listener(|this, _ev, _win, cx| {
                        this.search_focused = true;
                        platform::show_keyboard();
                        cx.notify();
                    })),
            )
            .when(!self.home_held, |d| {
                d.child(
                    div()
                        .id("home-role")
                        .role(gpui::Role::Button)
                        .aria_label("Set rustyhome as default home app")
                        .mx_4()
                        .my_1()
                        .px_4()
                        .py_2()
                        .rounded_lg()
                        .bg(rgba(0x3b82f6cc))
                        .child("Set as default home app")
                        .on_click(cx.listener(|this, _ev, _win, cx| {
                            platform::request_home_role();
                            this.home_held = platform::is_home_role_held();
                            cx.notify();
                        })),
                )
            })
            .child(grid.flex_1())
    }
}

pub fn open_home(cx: &mut App) {
    // open_window returns a Task; dropping it cancels the request.
    let open_window = cx.open_window(
        WindowOptions {
            window_bounds: None,
            ..Default::default()
        },
        |_window, cx| cx.new(|_| Home::new()),
    );
    cx.spawn(async move |_cx| match open_window.await {
        Ok(_) => log::info!("home window opened t={}ms", platform::elapsed_ms()),
        Err(e) => log::error!("open_window failed: {e:#}"),
    })
    .detach();
    cx.activate(true);
}

#[cfg(target_os = "android")]
#[no_mangle]
fn android_main(app: android_activity::AndroidApp) {
    platform::run(app, open_home);
}
