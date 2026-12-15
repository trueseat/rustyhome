//! rustyhome launcher: GPUI home activity (M1 + M2).
//!
//! Home pages + dock + folders + drag & drop over the rustyhome-core
//! model, app drawer with incremental search, long-press menus with
//! app shortcuts, settings/onboarding, layout persistence, icon
//! memory/disk caches. M2 adds widgets (native AppWidgetHostView
//! overlay synced to grid rects; hidden whenever a GPUI overlay is
//! up, since native views always composite above the canvas),
//! opt-in count-only notification badges, icon packs with per-app
//! overrides, pin shortcut/widget confirmation, and SAF backup
//! export/import. Android access only via rustyhome-platform.
//! See docs/M1-PLAN.md and docs/M2-PLAN.md.

use gpui::{
    div, img, prelude::*, px, rgb, rgba, App, Context, Div, ElementId, RenderImage, Window,
    WindowOptions,
};
use rustyhome_core::badges::BadgeCounts;
use rustyhome_core::icon_cache::{DiskIconCache, IconKey, MemoryIconCache, DEFAULT_MEMORY_BUDGET};
use rustyhome_core::model::{
    AppId, DrawerSort, FolderId, GridSpec, IconShape, Layout, Loc, Placement, ProfileId, Settings,
    ShortcutPlacement, WidgetPlacement,
};
use rustyhome_core::search::SearchIndex;
use rustyhome_platform as platform;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

thread_local! {
    static PENDING_TEXT: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

const HEADER_H: f32 = 48.0;
const DOTS_H: f32 = 28.0;
const DOCK_H: f32 = 96.0;
const LONG_PRESS_MS: u128 = 450;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Screen {
    Home,
    Drawer,
    Settings,
    Widgets,
    OverridePicker,
}

#[derive(Clone, Copy)]
enum Source {
    Home(Loc),
    Drawer,
    Folder(FolderId),
}

#[derive(Clone)]
enum PressKind {
    App(AppId, Source),
    Folder(FolderId, Loc),
    Shortcut(ShortcutPlacement, Loc),
}

struct Press {
    id: u64,
    kind: PressKind,
    start: (f32, f32),
    pos: (f32, f32),
    at: Instant,
    menu_opened: bool,
}

struct Drag {
    placement: Placement,
    /// None when dragging in from the drawer (not yet placed).
    from: Option<Loc>,
    pos: (f32, f32),
}

struct Menu {
    title: String,
    app: Option<AppId>,
    folder: Option<FolderId>,
    shortcut: Option<ShortcutPlacement>,
    source: Source,
    shortcuts: Vec<platform::Shortcut>,
}

#[derive(Clone)]
struct AppInfo {
    key: String,
    label: String,
    managed: bool,
    quiet: bool,
    version_code: i64,
    last_update_ms: i64,
}

pub struct Home {
    screen: Screen,
    layout: Layout,
    settings: Settings,
    apps: HashMap<AppId, AppInfo>,
    index: SearchIndex,
    icons: HashMap<AppId, Arc<RenderImage>>,
    mem_cache: MemoryIconCache,
    disk_cache: Option<DiskIconCache>,
    layout_path: Option<PathBuf>,
    page: usize,
    query: String,
    search_focused: bool,
    rename_folder: Option<FolderId>,
    rename_text: String,
    open_folder: Option<FolderId>,
    menu: Option<Menu>,
    press: Option<Press>,
    drag: Option<Drag>,
    press_seq: u64,
    gesture_start: Option<(f32, f32, Instant)>,
    page_offset: f32,
    status: String,
    status_at: Instant,
    home_held: bool,
    onboarding_dismissed: bool,
    insets: platform::Insets,
    viewport: (f32, f32),
    load_ms: u128,
    first_frame_ms: Option<u128>,
    frame_p95_ms: f32,
    frame_deltas: Vec<f32>,
    last_render: Option<Instant>,
    poll_started: bool,
    last_launch: Option<(AppId, Instant)>,
    // M2 state.
    badges: BadgeCounts,
    badge_access: bool,
    widget_providers: Vec<platform::WidgetProvider>,
    provider_icons: HashMap<String, Arc<RenderImage>>,
    pending_widget: Option<(i32, platform::WidgetProvider)>,
    pending_pin_widget: bool,
    widget_menu: Option<i32>,
    last_widget_spec: String,
    pin_prompt: Option<String>,
    icon_packs: Vec<platform::IconPack>,
    override_app: Option<AppId>,
    override_drawables: Vec<String>,
    drawer_limit: usize,
    last_drop_at: Option<Instant>,
}

fn decode_icon(png: &[u8]) -> Option<Arc<RenderImage>> {
    if png.is_empty() {
        return None;
    }
    let decoded = image::load_from_memory(png).ok()?.to_rgba8();
    let mut bgra = decoded;
    for pixel in bgra.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new(smallvec::smallvec![
        image::Frame::new(bgra)
    ])))
}

fn icon_key(app: &AppId, info: &AppInfo, settings: &Settings) -> IconKey {
    IconKey {
        app: app.clone(),
        pack: match (&settings.icon_pack, settings.icon_overrides.get(app)) {
            (Some(pack), Some(over)) => Some(format!("{pack}#{over}")),
            (Some(pack), None) => Some(pack.clone()),
            (None, Some(over)) => Some(format!("#{over}")),
            (None, None) => None,
        },
        shape: settings.icon_shape,
        themed: settings.themed_icons,
        theme_fg: 0x1a1a2e,
        theme_bg: 0xd6e4ff,
        size_px: 144,
        app_version_code: info.version_code,
        app_update_ms: info.last_update_ms,
    }
}

const DOCK_SEED: &[&[&str]] = &[
    &[
        "com.google.android.dialer",
        "com.android.dialer",
        "com.samsung.android.dialer",
    ],
    &[
        "com.google.android.apps.messaging",
        "com.android.mms",
        "com.samsung.android.messaging",
    ],
    &[
        "com.android.chrome",
        "org.mozilla.firefox",
        "com.brave.browser",
    ],
    &[
        "com.google.android.GoogleCamera",
        "com.android.camera2",
        "com.sec.android.app.camera",
    ],
];
const HOME_SEED: &[&[&str]] = &[
    &["com.android.settings"],
    &[
        "com.google.android.calendar",
        "com.samsung.android.calendar",
    ],
    &[
        "com.google.android.deskclock",
        "com.sec.android.app.clockpackage",
    ],
    &[
        "com.google.android.apps.photos",
        "com.sec.android.gallery3d",
    ],
    &["com.google.android.apps.maps"],
    &["com.android.vending"],
    &["com.google.android.gm"],
    &[
        "com.google.android.apps.docs",
        "com.google.android.apps.nbu.files",
    ],
];

fn seed_layout(apps: &HashMap<AppId, AppInfo>) -> Layout {
    let mut layout = Layout::new(GridSpec::default()).unwrap();
    let find = |candidates: &[&str]| -> Option<AppId> {
        candidates.iter().find_map(|pkg| {
            apps.keys()
                .find(|a| a.package == *pkg && a.profile == ProfileId::PERSONAL)
                .cloned()
        })
    };
    for (slot, candidates) in DOCK_SEED.iter().enumerate() {
        if let Some(app) = find(candidates) {
            let _ = layout.place_app(Loc::Dock { slot }, app);
        }
    }
    for (i, candidates) in HOME_SEED.iter().enumerate() {
        if let Some(app) = find(candidates) {
            if !layout.contains_app(&app) {
                let loc = Loc::Home {
                    page: 0,
                    col: (i % 4) as u8,
                    row: (i / 4) as u8,
                };
                let _ = layout.place_app(loc, app);
            }
        }
    }
    layout
}

impl Home {
    fn new() -> Self {
        let started = Instant::now();
        let files_dir = platform::files_dir().map(PathBuf::from);
        let layout_path = files_dir.as_ref().map(|d| d.join("layout.json"));
        let disk_cache =
            platform::cache_dir().map(|d| DiskIconCache::new(PathBuf::from(d).join("icons")));
        let onboarding_dismissed = files_dir
            .as_ref()
            .map(|d| d.join("onboarding-dismissed").exists())
            .unwrap_or(false);

        let mut home = Home {
            screen: Screen::Home,
            layout: Layout::new(GridSpec::default()).unwrap(),
            settings: Settings::default(),
            apps: HashMap::new(),
            index: SearchIndex::build(&[], DrawerSort::Alphabetical),
            icons: HashMap::new(),
            mem_cache: MemoryIconCache::new(DEFAULT_MEMORY_BUDGET),
            disk_cache,
            layout_path,
            page: 0,
            query: String::new(),
            search_focused: false,
            rename_folder: None,
            rename_text: String::new(),
            open_folder: None,
            menu: None,
            press: None,
            drag: None,
            press_seq: 0,
            gesture_start: None,
            page_offset: 0.0,
            status: String::new(),
            status_at: Instant::now(),
            home_held: platform::is_home_role_held(),
            onboarding_dismissed,
            insets: platform::safe_area(),
            viewport: (400.0, 800.0),
            load_ms: 0,
            first_frame_ms: None,
            frame_p95_ms: 0.0,
            frame_deltas: Vec::new(),
            last_render: None,
            poll_started: false,
            last_launch: None,
            badges: BadgeCounts::new(),
            badge_access: platform::notification_access_enabled(),
            widget_providers: Vec::new(),
            provider_icons: HashMap::new(),
            pending_widget: None,
            pending_pin_widget: false,
            widget_menu: None,
            last_widget_spec: String::new(),
            pin_prompt: None,
            icon_packs: Vec::new(),
            override_app: None,
            override_drawables: Vec::new(),
            drawer_limit: 96,
            last_drop_at: None,
        };

        // Layout first (seeded after apps load if no file), then apps.
        let mut have_layout = false;
        if let Some(path) = &home.layout_path {
            match rustyhome_core::load_layout(path) {
                Ok(loaded) => {
                    home.layout = loaded.layout;
                    home.settings = loaded.settings;
                    have_layout = true;
                    log::info!("rustyhome: layout loaded from {:?}", loaded.source);
                }
                Err(e) => log::info!("rustyhome: no saved layout ({e})"),
            }
        }
        home.reload_apps();
        if !have_layout {
            home.layout = seed_layout(&home.apps);
            home.save();
            home.set_status("Welcome to rustyhome — long-press apps to arrange");
        }
        home.prune_layout();
        if home.settings.icon_pack.is_some() || !home.settings.icon_overrides.is_empty() {
            home.refresh_icons();
        }
        home.refresh_badges();
        home.pin_home_icons();
        home.load_ms = started.elapsed().as_millis();
        log::info!(
            "rustyhome: {} apps, load {}ms t={}ms",
            home.apps.len(),
            home.load_ms,
            platform::elapsed_ms()
        );
        platform::set_text_input_callback(Some(Box::new(|text: &str| {
            PENDING_TEXT.with(|p| p.borrow_mut().push(text.to_string()));
        })));
        home
    }

    fn set_status(&mut self, msg: impl Into<String>) {
        self.status = msg.into();
        self.status_at = Instant::now();
    }

    fn save(&mut self) {
        if let Some(path) = &self.layout_path {
            if let Err(e) = rustyhome_core::save_layout(path, &self.layout, &self.settings) {
                log::error!("rustyhome: save layout failed: {e}");
                self.set_status(format!("Could not save layout: {e}"));
            }
        }
        debug_assert!(self.layout.validate().is_ok());
    }

    fn reload_apps(&mut self) {
        match platform::load_apps() {
            Ok(entries) => {
                let mut apps = HashMap::new();
                for e in entries {
                    let Ok(app) =
                        AppId::new(e.package.clone(), e.class.clone(), ProfileId(e.profile_id))
                    else {
                        continue;
                    };
                    let info = AppInfo {
                        key: e.key,
                        label: e.label,
                        managed: e.is_managed,
                        quiet: e.is_quiet,
                        version_code: e.version_code,
                        last_update_ms: e.last_update_ms,
                    };
                    // Icon: enumeration PNG -> memory cache (pinned later
                    // for home/dock) + disk cache for next cold start.
                    let key = icon_key(&app, &info, &self.settings);
                    let png = if !e.icon_png.is_empty() {
                        e.icon_png
                    } else if let Some(disk) = &self.disk_cache {
                        disk.get(&key).unwrap_or_default()
                    } else {
                        Vec::new()
                    };
                    if !png.is_empty() {
                        if let Some(disk) = &self.disk_cache {
                            if disk.get(&key).is_none() {
                                let _ = disk.put(&key, &png);
                            }
                        }
                        self.mem_cache.insert(key, png.clone(), false);
                        if let Some(icon) = decode_icon(&png) {
                            self.icons.insert(app.clone(), icon);
                        }
                    }
                    apps.insert(app, info);
                }
                self.apps = apps;
                self.rebuild_index();
            }
            Err(e) => self.set_status(format!("Could not list apps: {e}")),
        }
    }

    fn rebuild_index(&mut self) {
        let entries: Vec<rustyhome_core::model::AppEntry> = self
            .apps
            .iter()
            .map(|(app, info)| {
                rustyhome_core::model::AppEntry::new(app.clone(), info.label.clone())
            })
            .collect();
        self.index = SearchIndex::build(&entries, self.settings.drawer_sort);
    }

    /// Remove placements for apps confirmed gone. Apps in profiles
    /// that enumeration did not report at all (locked Private Space,
    /// paused profile) are kept — absence of evidence is not removal.
    fn prune_layout(&mut self) {
        let present_profiles: HashSet<ProfileId> = self.apps.keys().map(|a| a.profile).collect();
        let mut keep: HashSet<AppId> = self.apps.keys().cloned().collect();
        let mut collect = |p: &Placement| {
            let app = match p {
                Placement::App(app) => Some(app),
                Placement::Shortcut(sc) => Some(&sc.app),
                Placement::Folder(_) => None,
            };
            if let Some(app) = app {
                if !present_profiles.contains(&app.profile) {
                    keep.insert(app.clone());
                }
            }
        };
        for page in &self.layout.pages {
            for p in page.cells.values() {
                collect(p);
            }
        }
        for p in self.layout.dock.iter().flatten() {
            collect(p);
        }
        for folder in self.layout.folders.values() {
            for app in &folder.items {
                if !present_profiles.contains(&app.profile) {
                    keep.insert(app.clone());
                }
            }
        }
        let report = self.layout.prune_missing(&keep);
        if report.placements_removed > 0 || report.folder_items_removed > 0 {
            log::info!("rustyhome: pruned {report:?}");
            self.save();
        }
        if self.page >= self.layout.pages.len() {
            self.page = self.layout.pages.len() - 1;
        }
    }

    fn pin_home_icons(&mut self) {
        let mut pinned: HashSet<AppId> = HashSet::new();
        for page in &self.layout.pages {
            for p in page.cells.values() {
                match p {
                    Placement::App(a) => {
                        pinned.insert(a.clone());
                    }
                    Placement::Shortcut(sc) => {
                        pinned.insert(sc.app.clone());
                    }
                    Placement::Folder(id) => {
                        if let Some(f) = self.layout.folders.get(id) {
                            pinned.extend(f.items.iter().cloned());
                        }
                    }
                }
            }
        }
        for p in self.layout.dock.iter().flatten() {
            match p {
                Placement::App(a) => {
                    pinned.insert(a.clone());
                }
                Placement::Shortcut(sc) => {
                    pinned.insert(sc.app.clone());
                }
                Placement::Folder(_) => {}
            }
        }
        for app in pinned {
            if let Some(info) = self.apps.get(&app) {
                let key = icon_key(&app, info, &self.settings);
                self.mem_cache.set_pinned(&key, true);
            }
        }
    }

    fn label_of(&self, app: &AppId) -> String {
        match self.apps.get(app) {
            Some(info) if info.managed => format!("{} · work", info.label),
            Some(info) => info.label.clone(),
            None => app.package.clone(),
        }
    }

    fn launch(&mut self, app: &AppId) {
        if let Some((last, at)) = &self.last_launch {
            if last == app && at.elapsed() < Duration::from_millis(600) {
                return; // double-tap debounce
            }
        }
        let Some(info) = self.apps.get(app) else {
            self.set_status("App not available (profile locked?)");
            return;
        };
        if info.quiet {
            self.set_status(format!("{} is paused (work profile off)", info.label));
            return;
        }
        let key = info.key.clone();
        let label = info.label.clone();
        match platform::launch_app(&key) {
            Ok(()) => {
                self.last_launch = Some((app.clone(), Instant::now()));
                self.menu = None;
                self.open_folder = None;
                self.screen = Screen::Home;
                self.query.clear();
                self.search_focused = false;
                platform::hide_keyboard();
            }
            Err(e) => self.set_status(format!("Could not launch {label}: {e}")),
        }
    }

    fn open_menu(&mut self, kind: &PressKind) {
        match kind {
            PressKind::App(app, source) => {
                let shortcuts = self
                    .apps
                    .get(app)
                    .map(|info| platform::shortcuts(&info.key))
                    .unwrap_or_default();
                self.menu = Some(Menu {
                    title: self.label_of(app),
                    app: Some(app.clone()),
                    folder: None,
                    shortcut: None,
                    source: *source,
                    shortcuts,
                });
            }
            PressKind::Folder(id, loc) => {
                let title = self
                    .layout
                    .folders
                    .get(id)
                    .map(|f| f.name.clone())
                    .unwrap_or_else(|| "Folder".into());
                self.menu = Some(Menu {
                    title,
                    app: None,
                    folder: Some(*id),
                    shortcut: None,
                    source: Source::Home(*loc),
                    shortcuts: Vec::new(),
                });
            }
            PressKind::Shortcut(sc, loc) => {
                self.menu = Some(Menu {
                    title: sc.label.clone(),
                    app: None,
                    folder: None,
                    shortcut: Some(sc.clone()),
                    source: Source::Home(*loc),
                    shortcuts: Vec::new(),
                });
            }
        }
    }

    // ---- geometry (shared by render + hit-testing) ----
    fn grid_top(&self) -> f32 {
        self.insets.top.max(20.0) + HEADER_H
    }
    fn grid_h(&self) -> f32 {
        (self.viewport.1 - self.grid_top() - DOTS_H - DOCK_H - self.insets.bottom.max(8.0))
            .max(120.0)
    }
    fn cell_w(&self) -> f32 {
        (self.viewport.0 - 32.0) / self.layout.grid.cols as f32
    }
    fn cell_h(&self) -> f32 {
        self.grid_h() / self.layout.grid.rows as f32
    }
    fn dock_top(&self) -> f32 {
        self.grid_top() + self.grid_h() + DOTS_H
    }
    fn loc_at(&self, pos: (f32, f32)) -> Option<Loc> {
        let (x, y) = pos;
        if y >= self.dock_top() && y < self.dock_top() + DOCK_H {
            let slot_w = (self.viewport.0 - 32.0) / self.layout.grid.dock_slots as f32;
            let slot = ((x - 16.0) / slot_w).floor();
            if (0.0..self.layout.grid.dock_slots as f32).contains(&slot) {
                return Some(Loc::Dock {
                    slot: slot as usize,
                });
            }
            return None;
        }
        if y >= self.grid_top() && y < self.grid_top() + self.grid_h() {
            let col = ((x - 16.0) / self.cell_w()).floor();
            let row = ((y - self.grid_top()) / self.cell_h()).floor();
            if (0.0..self.layout.grid.cols as f32).contains(&col)
                && (0.0..self.layout.grid.rows as f32).contains(&row)
            {
                return Some(Loc::Home {
                    page: self.page,
                    col: col as u8,
                    row: row as u8,
                });
            }
        }
        None
    }
    fn placement_at(&self, loc: Loc) -> Option<Placement> {
        match loc {
            Loc::Home { page, col, row } => self
                .layout
                .pages
                .get(page)
                .and_then(|p| p.cells.get(&(col, row)).cloned()),
            Loc::Dock { slot } => self.layout.dock.get(slot).cloned().flatten(),
        }
    }

    fn finish_drop(&mut self, drag: Drag, pos: (f32, f32)) {
        // Drag to the header = remove from home/dock (or cancel a
        // drawer drag-in).
        if pos.1 < self.grid_top() - 8.0 {
            let Some(from) = drag.from else { return };
            match self.layout.remove_at(from) {
                Ok(_) => {
                    self.set_status("Removed from home");
                    self.after_layout_change();
                }
                Err(e) => self.set_status(format!("Remove failed: {e}")),
            }
            return;
        }
        // Screen edges = move to previous/next page (creating one).
        if pos.0 < 24.0 || pos.0 > self.viewport.0 - 24.0 {
            let target_page = if pos.0 < 24.0 {
                if self.page == 0 {
                    self.set_status("Already on the first page");
                    return;
                }
                self.page - 1
            } else if self.page + 1 < self.layout.pages.len() {
                self.page + 1
            } else {
                self.layout.add_page()
            };
            if let Some((col, row)) = self.layout.first_free_cell(target_page) {
                let to = Loc::Home {
                    page: target_page,
                    col,
                    row,
                };
                let ok = match drag.from {
                    Some(from) => self.layout.move_placement(from, to).is_ok(),
                    None => self.layout.place(to, drag.placement.clone()).is_ok(),
                };
                if ok {
                    self.page = target_page;
                    self.after_layout_change();
                    return;
                }
            }
            self.set_status("That page is full");
            return;
        }
        let Some(to) = self.loc_at(pos) else {
            return;
        };
        if Some(to) == drag.from {
            return;
        }
        let result = match drag.from {
            Some(from) if self.placement_at(to).is_some() => {
                // Drop onto an occupied cell: folder create/merge/add.
                self.layout.drop_on(from, to, "Folder").map(|_| ())
            }
            Some(from) => self.layout.move_placement(from, to),
            None if self.placement_at(to).is_some() => {
                self.set_status("Cell occupied — drop on a free cell");
                return;
            }
            None => self.layout.place(to, drag.placement.clone()),
        };
        match result {
            Ok(()) => self.after_layout_change(),
            Err(e) => self.set_status(format!("Move failed: {e}")),
        }
    }

    fn after_layout_change(&mut self) {
        // Drop trailing empty pages (keep at least one).
        while self.layout.pages.len() > 1
            && self.layout.pages.last().map(|p| p.cells.is_empty()) == Some(true)
            && !self
                .layout
                .widgets
                .iter()
                .any(|w| w.page == self.layout.pages.len() - 1)
            && self.page < self.layout.pages.len() - 1
        {
            let last = self.layout.pages.len() - 1;
            if self.layout.remove_page(last).is_err() {
                break;
            }
        }
        if self.page >= self.layout.pages.len() {
            self.page = self.layout.pages.len() - 1;
        }
        self.pin_home_icons();
        self.save();
        platform::set_wallpaper_offset(self.wallpaper_x());
    }

    fn wallpaper_x(&self) -> f32 {
        let n = self.layout.pages.len().max(1);
        if n <= 1 {
            0.5
        } else {
            self.page as f32 / (n - 1) as f32
        }
    }

    fn set_page(&mut self, page: usize) {
        if page < self.layout.pages.len() && page != self.page {
            self.page = page;
            platform::set_wallpaper_offset(self.wallpaper_x());
        }
    }

    // ---- input ----
    fn drain_text(&mut self) -> bool {
        let texts: Vec<String> = PENDING_TEXT.with(|p| p.borrow_mut().drain(..).collect());
        if texts.is_empty() {
            return false;
        }
        for text in texts {
            match text.as_str() {
                "\x08" => {
                    if self.rename_folder.is_some() {
                        self.rename_text.pop();
                    } else {
                        self.query.pop();
                    }
                }
                "\x1b" => {
                    self.rename_folder = None;
                    self.search_focused = false;
                    platform::hide_keyboard();
                }
                "\n" | "\r" => {
                    if let Some(id) = self.rename_folder.take() {
                        let name = self.rename_text.trim().to_string();
                        if !name.is_empty() {
                            match self.layout.folder_rename(id, &name) {
                                Ok(()) => self.after_layout_change(),
                                Err(e) => self.set_status(format!("Rename failed: {e}")),
                            }
                        }
                        platform::hide_keyboard();
                    } else {
                        // Enter launches the top search hit.
                        let hits = self.index.query(&self.query, 1);
                        if let Some(hit) = hits.first() {
                            let app = hit.app.clone();
                            self.launch(&app);
                        }
                    }
                }
                other if !other.starts_with('\x1b') => {
                    if self.rename_folder.is_some() {
                        self.rename_text.push_str(other);
                    } else {
                        self.query.push_str(other);
                    }
                }
                _ => {}
            }
        }
        true
    }

    fn poll_platform(&mut self) -> bool {
        let mut changed = self.drain_text();
        let held = platform::is_home_role_held();
        if held != self.home_held {
            self.home_held = held;
            changed = true;
        }
        for event in platform::poll_events() {
            log::info!("rustyhome: platform event {event}");
            let mut parts = event.split_whitespace();
            match parts.next() {
                Some("added") | Some("removed") | Some("changed") | Some("available")
                | Some("unavailable") => {
                    self.reload_apps();
                    self.prune_layout();
                    self.pin_home_icons();
                    changed = true;
                }
                Some("trim") => {
                    self.mem_cache.clear_unpinned();
                }
                Some("resume") => {
                    self.insets = platform::safe_area();
                    self.badge_access = platform::notification_access_enabled();
                    self.refresh_badges();
                    changed = true;
                }
                Some("badges") => {
                    self.refresh_badges();
                    changed = true;
                }
                Some("widget_ready") => {
                    let id: i32 = parts.next().and_then(|v| v.parse().ok()).unwrap_or(-1);
                    self.on_widget_ready(id);
                    changed = true;
                }
                Some("widget_cancelled") => {
                    self.pending_widget = None;
                    self.pending_pin_widget = false;
                    self.set_status("Widget setup cancelled");
                    changed = true;
                }
                Some("widget_longpress") => {
                    if let Some(id) = parts.next().and_then(|v| v.parse::<i32>().ok()) {
                        self.widget_menu = Some(id);
                        changed = true;
                    }
                }
                Some("widget_gone") => {
                    if let Some(id) = parts.next().and_then(|v| v.parse::<i32>().ok()) {
                        if self.layout.remove_widget(id).is_some() {
                            self.set_status("Widget provider gone — removed");
                            self.after_layout_change();
                        }
                        changed = true;
                    }
                }
                Some("pin_widget") => {
                    self.pin_prompt = Some("widget".into());
                    self.screen = Screen::Home;
                    changed = true;
                }
                Some("pin_shortcut") => {
                    self.pin_prompt = Some("shortcut".into());
                    self.screen = Screen::Home;
                    changed = true;
                }
                Some("export_done") => {
                    self.set_status("Layout exported");
                    changed = true;
                }
                Some("export_failed") => {
                    self.set_status("Export failed");
                    changed = true;
                }
                Some("import_ready") => {
                    self.on_import_ready();
                    changed = true;
                }
                _ => {}
            }
        }
        changed
    }

    fn on_press_down(&mut self, kind: PressKind, pos: (f32, f32), cx: &mut Context<Self>) {
        self.press_seq += 1;
        let id = self.press_seq;
        self.press = Some(Press {
            id,
            kind,
            start: pos,
            pos,
            at: Instant::now(),
            menu_opened: false,
        });
        // Long-press timer: open the menu while still holding; moving
        // after that turns it into a drag (menu closes).
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(LONG_PRESS_MS as u64))
                .await;
            let _ = weak.update(cx, |this, cx| {
                let should_open = match &this.press {
                    Some(p) if p.id == id && !p.menu_opened && this.drag.is_none() => {
                        let dx = p.pos.0 - p.start.0;
                        let dy = p.pos.1 - p.start.1;
                        dx * dx + dy * dy < 24.0 * 24.0
                    }
                    _ => false,
                };
                if should_open {
                    let kind = this.press.as_ref().map(|p| p.kind.clone());
                    if let Some(kind) = kind {
                        if let Some(p) = &mut this.press {
                            p.menu_opened = true;
                        }
                        this.open_menu(&kind);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn on_root_move(&mut self, pos: (f32, f32), cx: &mut Context<Self>) {
        if let Some(drag) = &mut self.drag {
            drag.pos = pos;
            cx.notify();
            return;
        }
        let Some(press) = &mut self.press else {
            // Background gesture tracking (page swipe / drawer).
            if let Some((sx, sy, at)) = self.gesture_start {
                let dx = pos.0 - sx;
                let dy = pos.1 - sy;
                if self.screen == Screen::Home && self.menu.is_none() && self.open_folder.is_none()
                {
                    if dy < -90.0 && dy.abs() > dx.abs() * 1.5 && at.elapsed().as_millis() < 700 {
                        self.screen = Screen::Drawer;
                        self.gesture_start = None;
                        cx.notify();
                        return;
                    }
                    if dy > 90.0 && dy.abs() > dx.abs() * 1.5 && at.elapsed().as_millis() < 700 {
                        self.screen = Screen::Settings;
                        self.gesture_start = None;
                        cx.notify();
                        return;
                    }
                    self.page_offset = dx.clamp(-120.0, 120.0);
                    cx.notify();
                }
            }
            return;
        };
        press.pos = pos;
        let dx = pos.0 - press.start.0;
        let dy = pos.1 - press.start.1;
        let dist2 = dx * dx + dy * dy;
        // Quick swipe up from an icon opens the drawer, not a drag.
        if self.screen == Screen::Home
            && !press.menu_opened
            && dy < -90.0
            && dy.abs() > dx.abs() * 1.5
            && press.at.elapsed().as_millis() < 700
        {
            self.press = None;
            self.screen = Screen::Drawer;
            cx.notify();
            return;
        }
        // Horizontal page swipe before long-press.
        if self.screen == Screen::Home
            && !press.menu_opened
            && dx.abs() > 60.0
            && dx.abs() > dy.abs() * 1.5
            && press.at.elapsed().as_millis() < 700
        {
            if dx < 0.0 {
                let next = self.page + 1;
                self.set_page(next);
            } else if self.page > 0 {
                let prev = self.page - 1;
                self.set_page(prev);
            }
            self.press = None;
            self.page_offset = 0.0;
            cx.notify();
            return;
        }
        // Drag starts after long-press (menu open) + movement.
        // Home/dock placements drag in place; drawer apps drag in
        // (drawer closes, drop places on home). Folder items keep
        // menu actions.
        let long_enough = press.at.elapsed().as_millis() >= LONG_PRESS_MS;
        if long_enough && dist2 > 18.0 * 18.0 {
            match &press.kind {
                PressKind::App(_, Source::Home(loc)) | PressKind::Folder(_, loc) => {
                    let from = *loc;
                    if let Some(placement) = self.placement_at(from) {
                        self.menu = None;
                        self.drag = Some(Drag {
                            placement,
                            from: Some(from),
                            pos,
                        });
                        cx.notify();
                    }
                }
                PressKind::Shortcut(_, loc) => {
                    let from = *loc;
                    if let Some(placement) = self.placement_at(from) {
                        self.menu = None;
                        self.drag = Some(Drag {
                            placement,
                            from: Some(from),
                            pos,
                        });
                        cx.notify();
                    }
                }
                PressKind::App(app, Source::Drawer) => {
                    let app = app.clone();
                    self.menu = None;
                    self.screen = Screen::Home;
                    self.query.clear();
                    self.search_focused = false;
                    platform::hide_keyboard();
                    self.drag = Some(Drag {
                        placement: Placement::App(app),
                        from: None,
                        pos,
                    });
                    cx.notify();
                }
                _ => {}
            }
        }
    }

    fn on_root_up(&mut self, pos: (f32, f32), cx: &mut Context<Self>) {
        self.page_offset = 0.0;
        if let Some(drag) = self.drag.take() {
            self.press = None;
            self.last_drop_at = Some(Instant::now());
            self.finish_drop(drag, pos);
            cx.notify();
            return;
        }
        if let Some((sx, _sy, at)) = self.gesture_start.take() {
            let dx = pos.0 - sx;
            if self.screen == Screen::Home
                && self.press.is_none()
                && dx.abs() > 60.0
                && at.elapsed().as_millis() < 700
            {
                if dx < 0.0 {
                    let next = self.page + 1;
                    self.set_page(next);
                } else if self.page > 0 {
                    let prev = self.page - 1;
                    self.set_page(prev);
                }
                cx.notify();
                return;
            }
        }
        let Some(press) = self.press.take() else {
            return;
        };
        let dx = pos.0 - press.start.0;
        let dy = pos.1 - press.start.1;
        let tap = dx * dx + dy * dy < 24.0 * 24.0 && press.at.elapsed().as_millis() < 600;
        if tap && !press.menu_opened {
            match &press.kind {
                PressKind::App(app, _) => {
                    let app = app.clone();
                    self.launch(&app);
                }
                PressKind::Folder(id, _) => {
                    self.open_folder = Some(*id);
                }
                PressKind::Shortcut(sc, _) => {
                    let sc = sc.clone();
                    self.launch_shortcut_placement(&sc);
                }
            }
            cx.notify();
        } else if press.at.elapsed().as_millis() >= LONG_PRESS_MS && !press.menu_opened {
            // Timer race fallback: treat as long-press.
            self.open_menu(&press.kind);
            cx.notify();
        }
    }

    fn back(&mut self, cx: &mut Context<Self>) {
        if self.pin_prompt.is_some() {
            platform::decline_pin();
            self.pin_prompt = None;
        } else if self.widget_menu.is_some() {
            self.widget_menu = None;
        } else if self.menu.is_some() {
            self.menu = None;
        } else if self.rename_folder.is_some() {
            self.rename_folder = None;
            platform::hide_keyboard();
        } else if self.open_folder.is_some() {
            self.open_folder = None;
        } else if self.screen != Screen::Home {
            self.screen = Screen::Home;
            self.query.clear();
            self.search_focused = false;
            platform::hide_keyboard();
        }
        cx.notify();
    }

    // ---- M2 helpers ----
    fn refresh_badges(&mut self) {
        if self.settings.badges_enabled {
            self.badges.set_counts(
                platform::badge_counts()
                    .into_iter()
                    .map(|(pkg, profile, count)| (pkg, ProfileId(profile), count)),
            );
        } else {
            self.badges.clear();
        }
    }

    fn badge_count(&self, app: &AppId) -> u32 {
        if self.settings.badges_enabled {
            self.badges.count_for_app(app)
        } else {
            0
        }
    }

    fn launch_shortcut_placement(&mut self, sc: &ShortcutPlacement) {
        if let Some((last, at)) = &self.last_launch {
            if last == &sc.app && at.elapsed() < Duration::from_millis(600) {
                return;
            }
        }
        let Some(info) = self.apps.get(&sc.app) else {
            self.set_status("Shortcut app not available");
            return;
        };
        let key = info.key.clone();
        match platform::launch_shortcut(&key, &sc.shortcut_id) {
            Ok(()) => {
                self.last_launch = Some((sc.app.clone(), Instant::now()));
                self.menu = None;
                self.screen = Screen::Home;
            }
            Err(e) => self.set_status(format!("Shortcut failed: {e}")),
        }
    }

    fn load_widget_providers(&mut self) {
        self.widget_providers = platform::list_widget_providers();
        self.provider_icons.clear();
        for provider in &self.widget_providers {
            if let Some(icon) = decode_icon(&provider.icon_png) {
                self.provider_icons.insert(provider.key.clone(), icon);
            }
        }
    }

    fn widget_span(provider: &platform::WidgetProvider, grid: GridSpec) -> (u8, u8) {
        let span = |target: i32, min_dp: i32, max_cells: u8| -> u8 {
            let cells = if target > 0 {
                target
            } else if min_dp > 0 {
                // ~70dp per cell is the platform sizing rule of thumb.
                (min_dp + 30) / 70
            } else {
                2
            };
            cells.clamp(1, max_cells as i32) as u8
        };
        (
            span(provider.target_cell_w, provider.min_width_dp, grid.cols),
            span(provider.target_cell_h, provider.min_height_dp, grid.rows),
        )
    }

    fn on_widget_ready(&mut self, id: i32) {
        let Some((pending_id, provider)) = self.pending_widget.take() else {
            return;
        };
        if pending_id != id {
            platform::delete_widget(id);
            return;
        }
        let (span_cols, span_rows) = Self::widget_span(&provider, self.layout.grid);
        let mut page = self.page;
        let spot = self
            .layout
            .first_free_rect(page, span_cols, span_rows)
            .or_else(|| {
                page = self.layout.add_page();
                self.layout.first_free_rect(page, span_cols, span_rows)
            });
        let Some((col, row)) = spot else {
            platform::delete_widget(id);
            self.set_status("No room for that widget");
            return;
        };
        let placement = WidgetPlacement {
            app_widget_id: id,
            provider_package: provider.package.clone(),
            provider_class: provider.class.clone(),
            profile: ProfileId(provider.profile_id),
            page,
            col,
            row,
            span_cols,
            span_rows,
        };
        match self.layout.place_widget(placement) {
            Ok(()) => {
                self.page = page;
                self.screen = Screen::Home;
                self.after_layout_change();
                self.set_status(format!("Widget added: {}", provider.label));
                if self.pending_pin_widget {
                    self.pending_pin_widget = false;
                    self.pin_prompt = None;
                    if let Err(e) = platform::accept_pin(id) {
                        self.set_status(format!("Pin accept failed: {e}"));
                    }
                }
            }
            Err(e) => {
                platform::delete_widget(id);
                self.set_status(format!("Could not place widget: {e}"));
            }
        }
    }

    fn on_import_ready(&mut self) {
        let Some(text) = platform::take_imported_layout() else {
            self.set_status("Import failed: empty file");
            return;
        };
        match rustyhome_core::decode_export(&text).or_else(|_| rustyhome_core::decode_layout(&text))
        {
            Ok((layout, settings)) => {
                // Widget ids are not portable across devices/installs:
                // imported widgets need re-binding, so drop placements
                // and say so (M2-PLAN WP9).
                let dropped = layout.widgets.len();
                let mut layout = layout;
                layout.widgets.clear();
                for w in &self.layout.widgets {
                    platform::delete_widget(w.app_widget_id);
                }
                self.layout = layout;
                self.settings = settings;
                self.page = 0;
                self.rebuild_index();
                self.prune_layout();
                self.refresh_icons();
                self.refresh_badges();
                self.after_layout_change();
                if dropped > 0 {
                    self.set_status(format!(
                        "Layout imported ({dropped} widgets need re-adding)"
                    ));
                } else {
                    self.set_status("Layout imported");
                }
            }
            Err(e) => self.set_status(format!("Import failed: {e}")),
        }
    }

    /// Sync the native widget overlay to grid geometry. Native views
    /// composite above the GPUI canvas, so widgets are visible only
    /// on the plain home screen (no drawer/folder/menu/settings/
    /// pin prompt) — the documented M2 overlay rule.
    fn sync_widget_overlay(&mut self) {
        let visible_screen = self.screen == Screen::Home
            && self.menu.is_none()
            && self.open_folder.is_none()
            && self.widget_menu.is_none()
            && self.pin_prompt.is_none()
            && self.drag.is_none();
        let cw = self.cell_w();
        let ch = self.cell_h();
        let mut spec = String::new();
        for w in &self.layout.widgets {
            let visible = visible_screen && w.page == self.page;
            let x = 16.0 + w.col as f32 * cw + self.page_offset + 4.0;
            let y = self.grid_top() + w.row as f32 * ch + 4.0;
            let width = w.span_cols as f32 * cw - 8.0;
            let height = w.span_rows as f32 * ch - 8.0;
            spec.push_str(&format!(
                "{},{:.1},{:.1},{:.1},{:.1},{}\n",
                w.app_widget_id,
                x,
                y,
                width.max(1.0),
                height.max(1.0),
                if visible { 1 } else { 0 }
            ));
        }
        if spec != self.last_widget_spec {
            self.last_widget_spec = spec.clone();
            platform::sync_widgets(&spec);
        }
    }

    // ---- render helpers ----
    fn icon_el(&self, app: &AppId, size: f32) -> gpui::AnyElement {
        match self.icons.get(app) {
            Some(icon) => img(icon.clone()).size(px(size)).into_any_element(),
            None => div()
                .size(px(size))
                .rounded_full()
                .bg(rgba(0xffffff33))
                .flex()
                .items_center()
                .justify_center()
                .text_color(rgb(0xffffff))
                .child(self.label_of(app).chars().next().unwrap_or('?').to_string())
                .into_any_element(),
        }
    }

    fn folder_icon_el(&self, id: FolderId, size: f32) -> gpui::AnyElement {
        let items: Vec<AppId> = self
            .layout
            .folders
            .get(&id)
            .map(|f| f.items.iter().take(4).cloned().collect())
            .unwrap_or_default();
        let mut mini = div()
            .size(px(size))
            .rounded_xl()
            .bg(rgba(0xffffff2e))
            .flex()
            .flex_wrap()
            .items_center()
            .justify_center()
            .p(px(4.0))
            .gap(px(2.0));
        for app in &items {
            mini = mini.child(self.icon_el(app, size / 2.0 - 6.0));
        }
        mini.into_any_element()
    }

    /// Visible options button (audit G2): TalkBack/accesskit has no
    /// long-click, so when enabled each cell gets a real button that
    /// opens the same menu as long-press.
    fn options_button(
        &self,
        kind: PressKind,
        label: &str,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        div()
            .id(ElementId::Name(format!("options-{label}").into()))
            .role(gpui::Role::Button)
            .aria_label(format!("Options for {label}"))
            .absolute()
            .top(px(0.0))
            .right(px(2.0))
            .size(px(28.0))
            .rounded_full()
            .bg(rgba(0x00000055))
            .flex()
            .items_center()
            .justify_center()
            .text_color(rgb(0xffffff))
            .child("⋯")
            .on_click(cx.listener(move |this, _ev, _win, cx| {
                cx.stop_propagation();
                this.open_menu(&kind);
                cx.notify();
            }))
    }

    fn app_cell(
        &self,
        app: &AppId,
        source: Source,
        w: f32,
        h: f32,
        show_label: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let label = self.label_of(app);
        let kind = PressKind::App(app.clone(), source);
        let click_app = app.clone();
        let mut cell = div()
            .id(ElementId::Name(
                format!("cell-{}-{:?}", app.component(), source_tag(source)).into(),
            ))
            .role(gpui::Role::Button)
            .aria_label(label.clone())
            .relative()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .w(px(w))
            .h(px(h))
            .gap_1()
            .child(self.icon_with_badge(app, 52.0))
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |this, ev: &gpui::MouseDownEvent, _win, cx| {
                    let pos = (f32::from(ev.position.x), f32::from(ev.position.y));
                    this.on_press_down(kind.clone(), pos, cx);
                }),
            )
            // TalkBack Action::Click path (audit G1): cells were
            // mouse-down only, so screen readers could hear but not
            // launch. Guards keep long-press/drag from double-firing;
            // launch() itself debounces.
            .on_click(cx.listener(move |this, _ev, _win, cx| {
                if this.menu.is_some() || this.drag.is_some() {
                    return;
                }
                if let Some(at) = this.last_drop_at {
                    if at.elapsed() < Duration::from_millis(400) {
                        return;
                    }
                }
                this.launch(&click_app);
                cx.notify();
            }));
        if self.settings.show_options_buttons {
            cell = cell.child(self.options_button(PressKind::App(app.clone(), source), &label, cx));
        }
        if show_label {
            cell = cell.child(
                div()
                    .w(px(w - 6.0))
                    .text_xs()
                    .text_center()
                    .truncate()
                    .text_color(rgb(0xffffff))
                    .child(label),
            );
        }
        cell
    }

    fn badge_el(&self, count: u32) -> Option<Div> {
        if count == 0 || !self.settings.badges_enabled {
            return None;
        }
        let label = if self.settings.badge_numbers {
            if count > 99 {
                "99+".to_string()
            } else {
                count.to_string()
            }
        } else {
            String::new()
        };
        Some(
            div()
                .absolute()
                .top(px(-2.0))
                .right(px(-6.0))
                .min_w(px(if label.is_empty() { 12.0 } else { 20.0 }))
                .h(px(if label.is_empty() { 12.0 } else { 20.0 }))
                .px_1()
                .rounded_full()
                .bg(rgb(0xdc2626))
                .flex()
                .items_center()
                .justify_center()
                .text_xs()
                .text_color(rgb(0xffffff))
                .child(label),
        )
    }

    fn icon_with_badge(&self, app: &AppId, size: f32) -> Div {
        let mut wrap = div()
            .relative()
            .size(px(size))
            .child(self.icon_el(app, size));
        if let Some(badge) = self.badge_el(self.badge_count(app)) {
            wrap = wrap.child(badge);
        }
        wrap
    }

    fn shortcut_cell(
        &self,
        sc: &ShortcutPlacement,
        loc: Loc,
        w: f32,
        h: f32,
        show_label: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let kind = PressKind::Shortcut(sc.clone(), loc);
        let click_sc = sc.clone();
        let mut cell = div()
            .id(ElementId::Name(
                format!("shortcut-{}-{}", sc.app.component(), sc.shortcut_id).into(),
            ))
            .role(gpui::Role::Button)
            .aria_label(sc.label.clone())
            .relative()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .w(px(w))
            .h(px(h))
            .gap_1()
            .child(self.icon_with_badge(&sc.app, 52.0))
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |this, ev: &gpui::MouseDownEvent, _win, cx| {
                    let pos = (f32::from(ev.position.x), f32::from(ev.position.y));
                    this.on_press_down(kind.clone(), pos, cx);
                }),
            )
            .on_click(cx.listener(move |this, _ev, _win, cx| {
                if this.menu.is_none() && this.drag.is_none() {
                    this.launch_shortcut_placement(&click_sc);
                    cx.notify();
                }
            }));
        if self.settings.show_options_buttons {
            cell = cell.child(self.options_button(
                PressKind::Shortcut(sc.clone(), loc),
                &sc.label,
                cx,
            ));
        }
        if show_label {
            cell = cell.child(
                div()
                    .w(px(w - 6.0))
                    .text_xs()
                    .text_center()
                    .truncate()
                    .text_color(rgb(0xffffff))
                    .child(sc.label.clone()),
            );
        }
        cell
    }

    fn folder_cell(
        &self,
        id: FolderId,
        loc: Loc,
        w: f32,
        h: f32,
        show_label: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let name = self
            .layout
            .folders
            .get(&id)
            .map(|f| f.name.clone())
            .unwrap_or_else(|| "Folder".into());
        let kind = PressKind::Folder(id, loc);
        let mut cell = div()
            .id(ElementId::Name(format!("folder-{}", id.0).into()))
            .role(gpui::Role::Button)
            .aria_label(format!("Folder {name}"))
            .relative()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .w(px(w))
            .h(px(h))
            .gap_1()
            .child({
                let total = if self.settings.badges_enabled {
                    self.layout
                        .folders
                        .get(&id)
                        .map(|f| self.badges.total_for_apps(&f.items))
                        .unwrap_or(0)
                } else {
                    0
                };
                let mut wrap = div()
                    .relative()
                    .size(px(52.0))
                    .child(self.folder_icon_el(id, 52.0));
                if let Some(badge) = self.badge_el(total) {
                    wrap = wrap.child(badge);
                }
                wrap
            })
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |this, ev: &gpui::MouseDownEvent, _win, cx| {
                    let pos = (f32::from(ev.position.x), f32::from(ev.position.y));
                    this.on_press_down(kind.clone(), pos, cx);
                }),
            )
            .on_click(cx.listener(move |this, _ev, _win, cx| {
                if this.menu.is_none() && this.drag.is_none() {
                    this.open_folder = Some(id);
                    cx.notify();
                }
            }));
        if self.settings.show_options_buttons {
            cell = cell.child(self.options_button(PressKind::Folder(id, loc), &name, cx));
        }
        if show_label {
            cell = cell.child(
                div()
                    .w(px(w - 6.0))
                    .text_xs()
                    .text_center()
                    .truncate()
                    .text_color(rgb(0xffffff))
                    .child(name),
            );
        }
        cell
    }

    fn placement_cell(
        &self,
        placement: &Placement,
        loc: Loc,
        w: f32,
        h: f32,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        match placement {
            Placement::App(app) => self.app_cell(
                app,
                Source::Home(loc),
                w,
                h,
                self.settings.show_home_labels,
                cx,
            ),
            Placement::Folder(id) => {
                self.folder_cell(*id, loc, w, h, self.settings.show_home_labels, cx)
            }
            Placement::Shortcut(sc) => {
                self.shortcut_cell(sc, loc, w, h, self.settings.show_home_labels, cx)
            }
        }
    }

    fn chip(
        &self,
        id: &str,
        label: String,
        cx: &mut Context<Self>,
        action: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> gpui::Stateful<Div> {
        div()
            .id(ElementId::Name(id.to_string().into()))
            .role(gpui::Role::Button)
            .aria_label(label.clone())
            .px_4()
            .py_2()
            .rounded_full()
            .bg(rgba(0xffffff2e))
            .text_sm()
            .text_color(rgb(0xffffff))
            .child(label)
            .on_click(cx.listener(move |this, _ev, _win, cx| {
                action(this, cx);
                cx.notify();
            }))
    }

    fn menu_row(
        &self,
        id: String,
        label: String,
        cx: &mut Context<Self>,
        action: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> gpui::Stateful<Div> {
        div()
            .id(ElementId::Name(id.into()))
            .role(gpui::Role::Button)
            .aria_label(label.clone())
            .w_full()
            .px_4()
            .py_3()
            .rounded_lg()
            .bg(rgba(0xffffff14))
            .text_color(rgb(0xffffff))
            .child(label)
            .on_click(cx.listener(move |this, _ev, _win, cx| {
                action(this, cx);
                cx.notify();
            }))
    }
}

fn source_tag(source: Source) -> String {
    match source {
        Source::Home(Loc::Home { page, col, row }) => format!("h{page}-{col}-{row}"),
        Source::Home(Loc::Dock { slot }) => format!("dock{slot}"),
        Source::Drawer => "drawer".into(),
        Source::Folder(id) => format!("folder{}", id.0),
    }
}

impl Home {
    fn render_home(&self, cx: &mut Context<Self>) -> Div {
        let cols = self.layout.grid.cols;
        let rows = self.layout.grid.rows;
        let cw = self.cell_w();
        let ch = self.cell_h();
        let page = self.page.min(self.layout.pages.len() - 1);

        let mut grid = div()
            .flex()
            .flex_col()
            .w_full()
            .px_4()
            .ml(px(self.page_offset));
        for row in 0..rows {
            let mut row_el = div().flex().flex_row().w_full();
            for col in 0..cols {
                let loc = Loc::Home { page, col, row };
                match self.placement_at(loc) {
                    Some(p) => row_el = row_el.child(self.placement_cell(&p, loc, cw, ch, cx)),
                    None => {
                        row_el = row_el.child(div().w(px(cw)).h(px(ch)));
                    }
                }
            }
            grid = grid.child(row_el);
        }

        let mut dots = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .gap_2()
            .h(px(DOTS_H));
        for i in 0..self.layout.pages.len() {
            let active = i == page;
            dots = dots.child(
                div()
                    .id(ElementId::Name(format!("dot-{i}").into()))
                    .role(gpui::Role::Button)
                    .aria_label(format!("Page {}", i + 1))
                    .size(px(if active { 9.0 } else { 7.0 }))
                    .rounded_full()
                    .bg(if active {
                        rgba(0xffffffff)
                    } else {
                        rgba(0xffffff55)
                    })
                    .on_click(cx.listener(move |this, _ev, _win, cx| {
                        this.set_page(i);
                        cx.notify();
                    })),
            );
        }

        let dock_slots = self.layout.grid.dock_slots;
        let dock_w = (self.viewport.0 - 32.0) / dock_slots as f32;
        let mut dock = div()
            .flex()
            .flex_row()
            .mx_4()
            .h(px(DOCK_H))
            .rounded_3xl()
            .bg(rgba(0x00000038))
            .items_center();
        for slot in 0..dock_slots as usize {
            let loc = Loc::Dock { slot };
            match self.placement_at(loc) {
                Some(p) => dock = dock.child(self.placement_cell(&p, loc, dock_w, DOCK_H, cx)),
                None => dock = dock.child(div().w(px(dock_w)).h(px(DOCK_H))),
            }
        }

        let mut root = div().flex().flex_col().w_full().flex_1();
        if !self.home_held && !self.onboarding_dismissed {
            root = root.child(
                div()
                    .mx_4()
                    .mb_2()
                    .p_4()
                    .rounded_2xl()
                    .bg(rgba(0x1c1c22e6))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_color(rgb(0xffffff))
                            .child("Make rustyhome your home app"),
                    )
                    .child(div().text_xs().text_color(rgb(0xbbbbbb)).child(
                        "No tracking, no ads, no internet permission. Layout stays on this device.",
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_2()
                            .child(self.chip(
                                "onboard-set",
                                "Set as default".into(),
                                cx,
                                |this, _cx| {
                                    platform::request_home_role();
                                    this.home_held = platform::is_home_role_held();
                                },
                            ))
                            .child(self.chip(
                                "onboard-dismiss",
                                "Not now".into(),
                                cx,
                                |this, _cx| {
                                    this.onboarding_dismissed = true;
                                    if let Some(dir) = platform::files_dir() {
                                        let _ = std::fs::write(
                                            PathBuf::from(dir).join("onboarding-dismissed"),
                                            b"1",
                                        );
                                    }
                                },
                            )),
                    ),
            );
        }
        root.child(grid).child(dots).child(dock)
    }

    fn render_drawer(&self, cx: &mut Context<Self>) -> Div {
        let cols = self.layout.grid.cols.max(4);
        let cw = (self.viewport.0 - 16.0) / cols as f32;
        let hits = self.index.query(&self.query, 0);
        let search_label = if self.query.is_empty() {
            "Search apps…".to_string()
        } else {
            self.query.clone()
        };
        let mut grid = div()
            .id("drawer-grid")
            .flex()
            .flex_wrap()
            .w_full()
            .px_2()
            .overflow_y_scroll()
            .flex_1();
        // Render cap instead of full virtualization: GPUI scroll
        // container + bounded element count; search narrows anyway.
        for hit in hits.iter().take(self.drawer_limit) {
            grid = grid.child(self.app_cell(
                &hit.app,
                Source::Drawer,
                cw,
                92.0,
                self.settings.show_drawer_labels,
                cx,
            ));
        }
        if hits.len() > self.drawer_limit {
            let remaining = hits.len() - self.drawer_limit;
            grid = grid.child(
                div()
                    .w_full()
                    .flex()
                    .justify_center()
                    .py_3()
                    .child(self.chip(
                        "drawer-more",
                        format!("Show more ({remaining} more)"),
                        cx,
                        |this, _cx| {
                            this.drawer_limit += 96;
                        },
                    )),
            );
        }
        if hits.is_empty() {
            grid = grid.child(
                div()
                    .w_full()
                    .py_8()
                    .text_center()
                    .text_color(rgb(0xcccccc))
                    .child(format!("No apps match “{}”", self.query)),
            );
        }
        div()
            .flex()
            .flex_col()
            .w_full()
            .flex_1()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .mx_4()
                    .my_2()
                    .child(
                        div()
                            .id("search")
                            .role(gpui::Role::TextInput)
                            .aria_label("Search apps")
                            .flex_1()
                            .px_4()
                            .py_3()
                            .rounded_full()
                            .bg(rgba(0xffffff2e))
                            .text_color(rgb(0xffffff))
                            .child(search_label)
                            .on_click(cx.listener(|this, _ev, _win, cx| {
                                this.search_focused = true;
                                platform::show_keyboard();
                                cx.notify();
                            })),
                    )
                    .child(self.chip("drawer-close", "Close".into(), cx, |this, _cx| {
                        this.screen = Screen::Home;
                        this.query.clear();
                        this.search_focused = false;
                        platform::hide_keyboard();
                    })),
            )
            .child(
                div()
                    .px_4()
                    .pb_1()
                    .text_xs()
                    .text_color(rgb(0xaaaaaa))
                    .child(format!("{} apps · long-press for options", hits.len())),
            )
            .child(grid)
    }

    fn render_settings(&self, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let g = self.layout.grid;
        let sort_label = match self.settings.drawer_sort {
            DrawerSort::Alphabetical => "Alphabetical",
            DrawerSort::ProfileThenAlphabetical => "Work profile last",
        };
        let diag = format!(
            "{} apps · load {}ms · first frame {}ms · frame p95 {:.1}ms · PSS {}MiB · home role: {} · pages {}",
            self.apps.len(),
            self.load_ms,
            self.first_frame_ms.unwrap_or(0),
            self.frame_p95_ms,
            platform::pss_kb() / 1024,
            if self.home_held { "held" } else { "not held" },
            self.layout.pages.len(),
        );
        let mut col = div()
            .id("settings-scroll")
            .flex()
            .flex_col()
            .gap_2()
            .px_4()
            .pb_4()
            .overflow_y_scroll()
            .flex_1()
            .child(div().text_lg().text_color(rgb(0xffffff)).child("Settings"))
            .child(self.menu_row(
                "set-cols".into(),
                format!("Home columns: {} (tap to change)", g.cols),
                cx,
                |this, _cx| {
                    let cols = if this.layout.grid.cols >= 5 { 4 } else { 5 };
                    let mut grid = this.layout.grid;
                    grid.cols = cols;
                    grid.dock_slots = cols;
                    match this.layout.resize_grid(grid) {
                        Ok(()) => this.after_layout_change(),
                        Err(e) => this.set_status(format!("Resize failed: {e}")),
                    }
                },
            ))
            .child(self.menu_row(
                "set-rows".into(),
                format!("Home rows: {} (tap to change)", g.rows),
                cx,
                |this, _cx| {
                    let rows = if this.layout.grid.rows >= 6 { 5 } else { 6 };
                    let mut grid = this.layout.grid;
                    grid.rows = rows;
                    match this.layout.resize_grid(grid) {
                        Ok(()) => this.after_layout_change(),
                        Err(e) => this.set_status(format!("Resize failed: {e}")),
                    }
                },
            ))
            .child(self.menu_row(
                "set-sort".into(),
                format!("Drawer order: {sort_label}"),
                cx,
                |this, _cx| {
                    this.settings.drawer_sort = match this.settings.drawer_sort {
                        DrawerSort::Alphabetical => DrawerSort::ProfileThenAlphabetical,
                        DrawerSort::ProfileThenAlphabetical => DrawerSort::Alphabetical,
                    };
                    this.rebuild_index();
                    this.save();
                },
            ))
            .child(self.menu_row(
                "set-home-labels".into(),
                format!(
                    "Home labels: {}",
                    if self.settings.show_home_labels { "on" } else { "off" }
                ),
                cx,
                |this, _cx| {
                    this.settings.show_home_labels = !this.settings.show_home_labels;
                    this.save();
                },
            ))
            .child(self.menu_row(
                "set-drawer-labels".into(),
                format!(
                    "Drawer labels: {}",
                    if self.settings.show_drawer_labels { "on" } else { "off" }
                ),
                cx,
                |this, _cx| {
                    this.settings.show_drawer_labels = !this.settings.show_drawer_labels;
                    this.save();
                },
            ))
            .child(self.menu_row(
                "set-shape".into(),
                format!("Icon shape: {}", self.settings.icon_shape.as_str()),
                cx,
                |this, _cx| {
                    this.settings.icon_shape = match this.settings.icon_shape {
                        IconShape::Circle => IconShape::RoundedSquare,
                        IconShape::RoundedSquare => IconShape::Squircle,
                        IconShape::Squircle => IconShape::Square,
                        IconShape::Square => IconShape::Teardrop,
                        IconShape::Teardrop => IconShape::Circle,
                    };
                    this.refresh_icons();
                    this.save();
                },
            ))
            .child(self.menu_row(
                "set-themed".into(),
                format!(
                    "Themed icons: {}",
                    if self.settings.themed_icons { "on" } else { "off" }
                ),
                cx,
                |this, _cx| {
                    this.settings.themed_icons = !this.settings.themed_icons;
                    this.refresh_icons();
                    this.save();
                },
            ))
            .child(self.menu_row(
                "set-options-buttons".into(),
                format!(
                    "Options buttons on icons (TalkBack menus): {}",
                    if self.settings.show_options_buttons {
                        "on"
                    } else {
                        "off"
                    }
                ),
                cx,
                |this, _cx| {
                    this.settings.show_options_buttons =
                        !this.settings.show_options_buttons;
                    this.save();
                },
            ))
            .child(self.menu_row(
                "set-widgets".into(),
                "Add widget…".into(),
                cx,
                |this, _cx| {
                    this.load_widget_providers();
                    this.screen = Screen::Widgets;
                },
            ))
            .child(self.menu_row(
                "set-badges".into(),
                format!(
                    "Notification badges: {} (count only, on-device)",
                    if self.settings.badges_enabled {
                        "on"
                    } else {
                        "off"
                    }
                ),
                cx,
                |this, _cx| {
                    this.settings.badges_enabled = !this.settings.badges_enabled;
                    if this.settings.badges_enabled
                        && !platform::notification_access_enabled()
                    {
                        platform::open_notification_access_settings();
                        this.set_status(
                            "Grant notification access for rustyhome badges",
                        );
                    }
                    this.badge_access = platform::notification_access_enabled();
                    this.refresh_badges();
                    this.save();
                },
            ))
            .child(self.menu_row(
                "set-badge-style".into(),
                format!(
                    "Badge style: {}",
                    if self.settings.badge_numbers {
                        "number"
                    } else {
                        "dot"
                    }
                ),
                cx,
                |this, _cx| {
                    this.settings.badge_numbers = !this.settings.badge_numbers;
                    this.save();
                },
            ))
            .child(self.menu_row(
                "set-badge-access".into(),
                format!(
                    "Notification access: {}…",
                    if self.badge_access {
                        "granted"
                    } else {
                        "not granted"
                    }
                ),
                cx,
                |_this, _cx| {
                    platform::open_notification_access_settings();
                },
            ))
            .child(self.menu_row(
                "set-icon-pack".into(),
                format!(
                    "Icon pack: {}",
                    self.settings
                        .icon_pack
                        .clone()
                        .unwrap_or_else(|| "system".into())
                ),
                cx,
                |this, _cx| {
                    if this.icon_packs.is_empty() {
                        this.icon_packs = platform::list_icon_packs();
                    }
                    // Cycle: system -> each pack -> system.
                    let current = this.settings.icon_pack.clone();
                    let next = match &current {
                        None => this.icon_packs.first().map(|p| p.package.clone()),
                        Some(cur) => {
                            let idx = this
                                .icon_packs
                                .iter()
                                .position(|p| &p.package == cur);
                            match idx {
                                Some(i) if i + 1 < this.icon_packs.len() => {
                                    Some(this.icon_packs[i + 1].package.clone())
                                }
                                _ => None,
                            }
                        }
                    };
                    if this.icon_packs.is_empty() {
                        this.set_status("No icon packs installed");
                    }
                    this.settings.icon_pack = next;
                    this.refresh_icons();
                    this.save();
                },
            ))
            .child(self.menu_row(
                "set-export".into(),
                "Export layout…".into(),
                cx,
                |this, _cx| {
                    let text = rustyhome_core::encode_export(
                        &this.layout,
                        &this.settings,
                        0,
                    );
                    platform::export_layout(&text);
                },
            ))
            .child(self.menu_row(
                "set-import".into(),
                "Import layout…".into(),
                cx,
                |_this, _cx| {
                    platform::import_layout();
                },
            ))
            .child(self.menu_row("set-wallpaper".into(), "Wallpaper…".into(), cx, |_this, _cx| {
                platform::open_wallpaper_picker();
            }))
            .child(self.menu_row(
                "set-default".into(),
                if self.home_held {
                    "Default home app: rustyhome".into()
                } else {
                    "Set rustyhome as default home app…".into()
                },
                cx,
                |this, _cx| {
                    platform::request_home_role();
                    this.home_held = platform::is_home_role_held();
                },
            ))
            .child(self.menu_row("set-home-settings".into(), "System home settings…".into(), cx, |_this, _cx| {
                platform::open_home_settings();
            }))
            .child(self.menu_row("set-reset".into(), "Reset layout to defaults".into(), cx, |this, _cx| {
                for w in &this.layout.widgets {
                    platform::delete_widget(w.app_widget_id);
                }
                this.layout = seed_layout(&this.apps);
                this.page = 0;
                this.after_layout_change();
                this.set_status("Layout reset");
            }))
            .child(
                div()
                    .pt_2()
                    .text_xs()
                    .text_color(rgb(0xaaaaaa))
                    .child(format!("Diagnostics (local only): {diag}")),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(0xaaaaaa))
                    .child("Privacy: no tracking, no reporting, no ads, no internet permission, no log scraping. Badges are opt-in and count-only. Layout and icon cache stay on this device."),
            )
            .child(self.chip("settings-close", "Back".into(), cx, |this, _cx| {
                this.screen = Screen::Home;
            }));
        col = col.child(div().h(px(8.0)));
        col
    }

    fn render_widgets(&self, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let mut col = div()
            .id("widgets-scroll")
            .flex()
            .flex_col()
            .gap_2()
            .px_4()
            .pb_4()
            .overflow_y_scroll()
            .flex_1()
            .child(
                div()
                    .text_lg()
                    .text_color(rgb(0xffffff))
                    .child("Add widget"),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(0xaaaaaa))
                    .child("Widgets run in their own app; rustyhome only hosts them."),
            );
        if self.widget_providers.is_empty() {
            col = col.child(
                div()
                    .py_8()
                    .text_center()
                    .text_color(rgb(0xcccccc))
                    .child("No widget providers found"),
            );
        }
        for provider in &self.widget_providers {
            let (span_cols, span_rows) = Self::widget_span(provider, self.layout.grid);
            let label = format!(
                "{} · {}×{} · {}",
                provider.label, span_cols, span_rows, provider.package
            );
            let key = provider.key.clone();
            let icon = self.provider_icons.get(&provider.key).cloned();
            let mut row = div()
                .id(ElementId::Name(format!("widget-provider-{key}").into()))
                .role(gpui::Role::Button)
                .aria_label(label.clone())
                .flex()
                .flex_row()
                .items_center()
                .gap_3()
                .w_full()
                .px_4()
                .py_3()
                .rounded_lg()
                .bg(rgba(0xffffff14))
                .text_color(rgb(0xffffff));
            if let Some(icon) = icon {
                row = row.child(img(icon).size(px(40.0)));
            }
            row = row.child(div().flex_1().truncate().child(label));
            col = col.child(row.on_click(cx.listener(move |this, _ev, _win, cx| {
                let Some(provider) = this.widget_providers.iter().find(|p| p.key == key).cloned()
                else {
                    return;
                };
                match platform::start_widget_bind(&key) {
                    Ok(id) => {
                        this.pending_widget = Some((id, provider));
                        this.set_status("Setting up widget…");
                    }
                    Err(e) => this.set_status(format!("Widget bind failed: {e}")),
                }
                cx.notify();
            })));
        }
        col.child(self.chip("widgets-close", "Back".into(), cx, |this, _cx| {
            this.screen = Screen::Home;
        }))
    }

    fn render_override_picker(&self, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let app_label = self
            .override_app
            .as_ref()
            .map(|a| self.label_of(a))
            .unwrap_or_default();
        let query = self.query.to_lowercase();
        let mut col = div()
            .id("override-scroll")
            .flex()
            .flex_col()
            .gap_2()
            .px_4()
            .pb_4()
            .overflow_y_scroll()
            .flex_1()
            .child(
                div()
                    .text_lg()
                    .text_color(rgb(0xffffff))
                    .child(format!("Icon for {app_label}")),
            )
            .child(
                div()
                    .id("override-search")
                    .role(gpui::Role::TextInput)
                    .aria_label("Filter icons")
                    .px_4()
                    .py_3()
                    .rounded_full()
                    .bg(rgba(0xffffff2e))
                    .text_color(rgb(0xffffff))
                    .child(if self.query.is_empty() {
                        "Filter icons…".to_string()
                    } else {
                        self.query.clone()
                    })
                    .on_click(cx.listener(|_this, _ev, _win, cx| {
                        platform::show_keyboard();
                        cx.notify();
                    })),
            )
            .child(self.menu_row(
                "override-clear".into(),
                "Use pack default".into(),
                cx,
                |this, _cx| {
                    if let Some(app) = this.override_app.take() {
                        this.settings.icon_overrides.remove(&app);
                        this.refresh_icons();
                        this.save();
                    }
                    this.screen = Screen::Home;
                    this.query.clear();
                    platform::hide_keyboard();
                },
            ));
        let mut shown = 0usize;
        for name in &self.override_drawables {
            if shown >= 200 {
                break;
            }
            if !query.is_empty() && !name.to_lowercase().contains(&query) {
                continue;
            }
            shown += 1;
            let drawable = name.clone();
            col = col.child(self.menu_row(
                format!("override-{drawable}"),
                drawable.clone(),
                cx,
                move |this, _cx| {
                    if let Some(app) = this.override_app.take() {
                        this.settings.icon_overrides.insert(app, drawable.clone());
                        this.refresh_icons();
                        this.save();
                        this.set_status("Icon override set");
                    }
                    this.screen = Screen::Home;
                    this.query.clear();
                    platform::hide_keyboard();
                },
            ));
        }
        col.child(self.chip("override-close", "Back".into(), cx, |this, _cx| {
            this.screen = Screen::Home;
            this.query.clear();
            platform::hide_keyboard();
        }))
    }

    fn render_widget_menu(&self, id: i32, cx: &mut Context<Self>) -> Div {
        let widget = self.layout.widget(id).cloned();
        let title = widget
            .as_ref()
            .map(|w| format!("Widget · {}", w.provider_package))
            .unwrap_or_else(|| "Widget".into());
        let mut panel = div()
            .mx_4()
            .mb_4()
            .p_4()
            .rounded_3xl()
            .bg(rgba(0x1c1c22f5))
            .flex()
            .flex_col()
            .gap_2()
            .child(div().text_lg().text_color(rgb(0xffffff)).child(title));
        if let Some(w) = widget {
            let (sc, sr, page, col, row) = (w.span_cols, w.span_rows, w.page, w.col, w.row);
            let actions: Vec<(String, String, Box<dyn Fn(&mut Self)>)> = vec![
                (
                    "w-wider".into(),
                    format!("Wider ({sc} cols)"),
                    Box::new(move |this: &mut Self| {
                        if let Err(e) = this.layout.resize_widget(id, sc + 1, sr) {
                            this.set_status(format!("Resize failed: {e}"));
                        } else {
                            this.after_layout_change();
                        }
                    }),
                ),
                (
                    "w-narrower".into(),
                    "Narrower".into(),
                    Box::new(move |this: &mut Self| {
                        if sc > 1 {
                            if let Err(e) = this.layout.resize_widget(id, sc - 1, sr) {
                                this.set_status(format!("Resize failed: {e}"));
                            } else {
                                this.after_layout_change();
                            }
                        }
                    }),
                ),
                (
                    "w-taller".into(),
                    format!("Taller ({sr} rows)"),
                    Box::new(move |this: &mut Self| {
                        if let Err(e) = this.layout.resize_widget(id, sc, sr + 1) {
                            this.set_status(format!("Resize failed: {e}"));
                        } else {
                            this.after_layout_change();
                        }
                    }),
                ),
                (
                    "w-shorter".into(),
                    "Shorter".into(),
                    Box::new(move |this: &mut Self| {
                        if sr > 1 {
                            if let Err(e) = this.layout.resize_widget(id, sc, sr - 1) {
                                this.set_status(format!("Resize failed: {e}"));
                            } else {
                                this.after_layout_change();
                            }
                        }
                    }),
                ),
                (
                    "w-left".into(),
                    "Move left".into(),
                    Box::new(move |this: &mut Self| {
                        if col > 0 {
                            if let Err(e) = this.layout.move_widget(id, page, col - 1, row) {
                                this.set_status(format!("Move failed: {e}"));
                            } else {
                                this.after_layout_change();
                            }
                        }
                    }),
                ),
                (
                    "w-right".into(),
                    "Move right".into(),
                    Box::new(move |this: &mut Self| {
                        if let Err(e) = this.layout.move_widget(id, page, col + 1, row) {
                            this.set_status(format!("Move failed: {e}"));
                        } else {
                            this.after_layout_change();
                        }
                    }),
                ),
                (
                    "w-up".into(),
                    "Move up".into(),
                    Box::new(move |this: &mut Self| {
                        if row > 0 {
                            if let Err(e) = this.layout.move_widget(id, page, col, row - 1) {
                                this.set_status(format!("Move failed: {e}"));
                            } else {
                                this.after_layout_change();
                            }
                        }
                    }),
                ),
                (
                    "w-down".into(),
                    "Move down".into(),
                    Box::new(move |this: &mut Self| {
                        if let Err(e) = this.layout.move_widget(id, page, col, row + 1) {
                            this.set_status(format!("Move failed: {e}"));
                        } else {
                            this.after_layout_change();
                        }
                    }),
                ),
                (
                    "w-next-page".into(),
                    "Move to next page".into(),
                    Box::new(move |this: &mut Self| {
                        let target = if page + 1 < this.layout.pages.len() {
                            page + 1
                        } else {
                            this.layout.add_page()
                        };
                        match this.layout.first_free_rect(target, sc, sr) {
                            Some((c, r)) => {
                                if this.layout.move_widget(id, target, c, r).is_ok() {
                                    this.page = target;
                                    this.after_layout_change();
                                }
                            }
                            None => this.set_status("Next page has no room"),
                        }
                    }),
                ),
                (
                    "w-remove".into(),
                    "Remove widget".into(),
                    Box::new(move |this: &mut Self| {
                        this.layout.remove_widget(id);
                        platform::delete_widget(id);
                        this.widget_menu = None;
                        this.after_layout_change();
                        this.set_status("Widget removed");
                    }),
                ),
            ];
            for (row_id, label, action) in actions {
                panel = panel.child(self.menu_row(row_id, label, cx, move |this, _cx| {
                    action(this);
                }));
            }
        }
        panel.child(
            self.chip("widget-menu-close", "Close".into(), cx, |this, _cx| {
                this.widget_menu = None;
            }),
        )
    }

    fn render_pin_prompt(&self, kind: &str, cx: &mut Context<Self>) -> Div {
        let info = platform::pin_info();
        let mut parts = info.split('\t');
        let first = parts.next().unwrap_or("").to_string();
        let second = parts.next().unwrap_or("").to_string();
        let third = parts.next().unwrap_or("").to_string();
        let (title, detail) = if kind == "widget" {
            ("Add widget to home?".to_string(), second.clone())
        } else {
            ("Add shortcut to home?".to_string(), third.clone())
        };
        let kind_owned = kind.to_string();
        div()
            .mx_4()
            .mb_4()
            .p_4()
            .rounded_3xl()
            .bg(rgba(0x1c1c22f5))
            .flex()
            .flex_col()
            .gap_2()
            .child(div().text_lg().text_color(rgb(0xffffff)).child(title))
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(0xbbbbbb))
                    .child(format!("{detail} · {first}")),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .child(self.chip("pin-accept", "Add".into(), cx, move |this, _cx| {
                        if kind_owned == "widget" {
                            // Bind first; acceptPin completes in
                            // on_widget_ready with the bound id.
                            let info = platform::pin_info();
                            let provider_key = info.split('\t').next().unwrap_or("").to_string();
                            if this.widget_providers.is_empty() {
                                this.load_widget_providers();
                            }
                            let provider = this
                                .widget_providers
                                .iter()
                                .find(|p| p.key == provider_key)
                                .cloned();
                            match provider {
                                Some(provider) => {
                                    match platform::start_widget_bind(&provider_key) {
                                        Ok(id) => {
                                            this.pending_widget = Some((id, provider));
                                            this.pending_pin_widget = true;
                                            this.pin_prompt = None;
                                        }
                                        Err(e) => {
                                            this.set_status(format!("Widget bind failed: {e}"))
                                        }
                                    }
                                }
                                None => this.set_status("Widget provider not found"),
                            }
                        } else {
                            let info = platform::pin_info();
                            let mut p = info.split('\t');
                            let pkg = p.next().unwrap_or("").to_string();
                            let sid = p.next().unwrap_or("").to_string();
                            let label = p.next().unwrap_or("Shortcut").to_string();
                            let app = this
                                .apps
                                .keys()
                                .find(|a| a.package == pkg && a.profile == ProfileId::PERSONAL)
                                .cloned()
                                .or_else(|| this.apps.keys().find(|a| a.package == pkg).cloned());
                            match app {
                                Some(app) => {
                                    let placement = Placement::Shortcut(ShortcutPlacement {
                                        app,
                                        shortcut_id: sid,
                                        label,
                                    });
                                    let page = this.page;
                                    if let Some((col, row)) = this.layout.first_free_cell(page) {
                                        let _ = this
                                            .layout
                                            .place(Loc::Home { page, col, row }, placement);
                                    }
                                    match platform::accept_pin(0) {
                                        Ok(()) => {
                                            this.after_layout_change();
                                            this.set_status("Shortcut added to home");
                                        }
                                        Err(e) => this.set_status(format!("Pin failed: {e}")),
                                    }
                                }
                                None => this.set_status("Shortcut app not found"),
                            }
                            this.pin_prompt = None;
                        }
                    }))
                    .child(self.chip("pin-decline", "Cancel".into(), cx, |this, _cx| {
                        platform::decline_pin();
                        this.pin_prompt = None;
                    })),
            )
    }

    fn refresh_icons(&mut self) {
        // Shape/themed changed: re-rasterize through the bridge and
        // refill caches. Synchronous batch; acceptable on a settings
        // tap, never on the frame path.
        self.icons.clear();
        let shape = self.settings.icon_shape.as_str().to_string();
        let themed = self.settings.themed_icons;
        let apps: Vec<(AppId, AppInfo)> = self
            .apps
            .iter()
            .map(|(a, i)| (a.clone(), i.clone()))
            .collect();
        let pack = self.settings.icon_pack.clone().unwrap_or_default();
        for (app, info) in apps {
            let over = self
                .settings
                .icon_overrides
                .get(&app)
                .cloned()
                .unwrap_or_default();
            let png = platform::icon_png(
                &info.key,
                &app.component(),
                144,
                &shape,
                themed,
                &pack,
                &over,
            );
            if png.is_empty() {
                continue;
            }
            let key = icon_key(&app, &info, &self.settings);
            if let Some(disk) = &self.disk_cache {
                let _ = disk.put(&key, &png);
            }
            self.mem_cache.insert(key, png.clone(), false);
            if let Some(icon) = decode_icon(&png) {
                self.icons.insert(app, icon);
            }
        }
        self.pin_home_icons();
    }
}

impl Home {
    fn render_folder_overlay(&self, id: FolderId, cx: &mut Context<Self>) -> Div {
        let folder = self.layout.folders.get(&id);
        let name = folder.map(|f| f.name.clone()).unwrap_or_default();
        let items: Vec<AppId> = folder.map(|f| f.items.clone()).unwrap_or_default();
        let cols = self.layout.grid.cols.max(4);
        let cw = (self.viewport.0 - 64.0) / cols as f32;
        let renaming = self.rename_folder == Some(id);
        let mut grid = div().flex().flex_wrap().w_full();
        for app in &items {
            grid = grid.child(self.app_cell(app, Source::Folder(id), cw, 92.0, true, cx));
        }
        let mut panel = div()
            .mx_4()
            .p_4()
            .rounded_3xl()
            .bg(rgba(0x1c1c22f2))
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(div().text_lg().text_color(rgb(0xffffff)).child(name))
                    .child(
                        self.chip("folder-rename", "Rename".into(), cx, move |this, _cx| {
                            this.rename_folder = Some(id);
                            this.rename_text = this
                                .layout
                                .folders
                                .get(&id)
                                .map(|f| f.name.clone())
                                .unwrap_or_default();
                            platform::show_keyboard();
                        }),
                    ),
            );
        if renaming {
            panel = panel.child(
                div()
                    .id("rename-input")
                    .role(gpui::Role::TextInput)
                    .aria_label("Folder name")
                    .px_4()
                    .py_3()
                    .rounded_full()
                    .bg(rgba(0xffffff2e))
                    .text_color(rgb(0xffffff))
                    .child(format!("{}▏", self.rename_text)),
            );
            panel = panel.child(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .child(
                        self.chip("rename-save", "Save name".into(), cx, move |this, _cx| {
                            let name = this.rename_text.trim().to_string();
                            if !name.is_empty() {
                                match this.layout.folder_rename(id, &name) {
                                    Ok(()) => this.after_layout_change(),
                                    Err(e) => this.set_status(format!("Rename failed: {e}")),
                                }
                            }
                            this.rename_folder = None;
                            platform::hide_keyboard();
                        }),
                    )
                    .child(
                        self.chip("rename-cancel", "Cancel".into(), cx, |this, _cx| {
                            this.rename_folder = None;
                            platform::hide_keyboard();
                        }),
                    ),
            );
        }
        panel
            .child(grid)
            .child(self.chip("folder-close", "Close".into(), cx, |this, _cx| {
                this.open_folder = None;
                this.rename_folder = None;
                platform::hide_keyboard();
            }))
    }

    fn render_menu_overlay(&self, menu: &Menu, cx: &mut Context<Self>) -> Div {
        let mut panel = div()
            .mx_4()
            .mb_4()
            .p_4()
            .rounded_3xl()
            .bg(rgba(0x1c1c22f5))
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .text_lg()
                    .text_color(rgb(0xffffff))
                    .child(menu.title.clone()),
            );

        if let Some(app) = &menu.app {
            let app = app.clone();
            for shortcut in &menu.shortcuts {
                let sid = shortcut.id.clone();
                let app2 = app.clone();
                panel = panel.child(self.menu_row(
                    format!("shortcut-{sid}"),
                    shortcut.label.clone(),
                    cx,
                    move |this, _cx| {
                        if let Some(info) = this.apps.get(&app2) {
                            let key = info.key.clone();
                            match platform::launch_shortcut(&key, &sid) {
                                Ok(()) => {
                                    this.menu = None;
                                    this.open_folder = None;
                                    this.screen = Screen::Home;
                                }
                                Err(e) => this.set_status(format!("Shortcut failed: {e}")),
                            }
                        }
                    },
                ));
            }
            for shortcut in &menu.shortcuts {
                let sid = shortcut.id.clone();
                let slabel = shortcut.label.clone();
                let a = app.clone();
                panel = panel.child(self.menu_row(
                    format!("pin-shortcut-{sid}"),
                    format!("Pin shortcut to home: {slabel}"),
                    cx,
                    move |this, _cx| {
                        let placement = Placement::Shortcut(ShortcutPlacement {
                            app: a.clone(),
                            shortcut_id: sid.clone(),
                            label: slabel.clone(),
                        });
                        let page = this.page;
                        match this.layout.first_free_cell(page) {
                            Some((col, row)) => {
                                let loc = Loc::Home { page, col, row };
                                match this.layout.place(loc, placement) {
                                    Ok(()) => {
                                        this.after_layout_change();
                                        this.set_status("Shortcut pinned to home");
                                    }
                                    Err(e) => this.set_status(format!("Pin failed: {e}")),
                                }
                            }
                            None => this.set_status("Home page is full"),
                        }
                        this.menu = None;
                        this.screen = Screen::Home;
                    },
                ));
            }
            {
                let a = app.clone();
                panel = panel.child(self.menu_row(
                    "menu-icon-override".into(),
                    "Icon override…".into(),
                    cx,
                    move |this, _cx| match &this.settings.icon_pack {
                        Some(pack) => {
                            this.override_drawables = platform::pack_drawables(pack);
                            this.override_app = Some(a.clone());
                            this.query.clear();
                            this.menu = None;
                            this.screen = Screen::OverridePicker;
                        }
                        None => this.set_status("Choose an icon pack in Settings first"),
                    },
                ));
            }
            match menu.source {
                Source::Drawer => {
                    let a = app.clone();
                    panel = panel.child(self.menu_row(
                        "menu-add-home".into(),
                        "Add to home screen".into(),
                        cx,
                        move |this, _cx| {
                            if this.layout.contains_app(&a) {
                                this.set_status("Already on home screen");
                            } else {
                                let loc = this.layout.place_app_first_free(a.clone());
                                if let Loc::Home { page, .. } = loc {
                                    this.page = page;
                                }
                                this.after_layout_change();
                                this.set_status("Added to home screen");
                            }
                            this.menu = None;
                        },
                    ));
                }
                Source::Home(loc) => {
                    panel = panel.child(self.menu_row(
                        "menu-remove".into(),
                        "Remove from home".into(),
                        cx,
                        move |this, _cx| {
                            match this.layout.remove_at(loc) {
                                Ok(_) => {
                                    this.after_layout_change();
                                    this.set_status("Removed from home");
                                }
                                Err(e) => this.set_status(format!("Remove failed: {e}")),
                            }
                            this.menu = None;
                        },
                    ));
                    // TalkBack / no-drag move alternative.
                    let a = app.clone();
                    panel = panel.child(self.menu_row(
                        "menu-move-page".into(),
                        "Move to next page".into(),
                        cx,
                        move |this, _cx| {
                            let _ = a;
                            let target = match loc {
                                Loc::Home { page, .. } if page + 1 < this.layout.pages.len() => {
                                    page + 1
                                }
                                Loc::Home { .. } => this.layout.add_page(),
                                Loc::Dock { .. } => this.page,
                            };
                            if let Some((col, row)) = this.layout.first_free_cell(target) {
                                let to = Loc::Home {
                                    page: target,
                                    col,
                                    row,
                                };
                                if this.layout.move_placement(loc, to).is_ok() {
                                    this.page = target;
                                    this.after_layout_change();
                                }
                            } else {
                                this.set_status("Next page is full");
                            }
                            this.menu = None;
                        },
                    ));
                }
                Source::Folder(fid) => {
                    let a = app.clone();
                    panel = panel.child(self.menu_row(
                        "menu-folder-remove".into(),
                        "Remove from folder".into(),
                        cx,
                        move |this, _cx| {
                            match this.layout.folder_remove(fid, &a) {
                                Ok(_) => {
                                    this.after_layout_change();
                                    if !this.layout.folders.contains_key(&fid) {
                                        this.open_folder = None;
                                    }
                                }
                                Err(e) => this.set_status(format!("Remove failed: {e}")),
                            }
                            this.menu = None;
                        },
                    ));
                    let a = app.clone();
                    panel = panel.child(self.menu_row(
                        "menu-folder-home".into(),
                        "Move to home screen".into(),
                        cx,
                        move |this, _cx| {
                            let _ = this.layout.folder_remove(fid, &a);
                            if !this.layout.contains_app(&a) {
                                this.layout.place_app_first_free(a.clone());
                            }
                            if !this.layout.folders.contains_key(&fid) {
                                this.open_folder = None;
                            }
                            this.after_layout_change();
                            this.menu = None;
                        },
                    ));
                }
            }
            let a = app.clone();
            panel = panel.child(self.menu_row(
                "menu-info".into(),
                "App info".into(),
                cx,
                move |this, _cx| {
                    if let Some(info) = this.apps.get(&a) {
                        if let Err(e) = platform::app_info(&info.key) {
                            this.set_status(format!("App info failed: {e}"));
                        }
                    }
                    this.menu = None;
                },
            ));
            let a = app.clone();
            panel = panel.child(self.menu_row(
                "menu-uninstall".into(),
                "Uninstall".into(),
                cx,
                move |this, _cx| {
                    if let Some(info) = this.apps.get(&a) {
                        if let Err(e) = platform::uninstall(&info.key) {
                            this.set_status(format!("Uninstall failed: {e}"));
                        }
                    }
                    this.menu = None;
                },
            ));
        }

        if let Some(sc) = &menu.shortcut {
            let sc2 = sc.clone();
            panel = panel.child(self.menu_row(
                "menu-shortcut-open".into(),
                "Open shortcut".into(),
                cx,
                move |this, _cx| {
                    this.launch_shortcut_placement(&sc2);
                },
            ));
            if let Source::Home(loc) = menu.source {
                panel = panel.child(self.menu_row(
                    "menu-shortcut-remove".into(),
                    "Remove from home".into(),
                    cx,
                    move |this, _cx| {
                        match this.layout.remove_at(loc) {
                            Ok(_) => this.after_layout_change(),
                            Err(e) => this.set_status(format!("Remove failed: {e}")),
                        }
                        this.menu = None;
                    },
                ));
            }
        }

        if let Some(fid) = menu.folder {
            panel = panel.child(self.menu_row(
                "menu-folder-open".into(),
                "Open folder".into(),
                cx,
                move |this, _cx| {
                    this.open_folder = Some(fid);
                    this.menu = None;
                },
            ));
            panel = panel.child(self.menu_row(
                "menu-folder-rename".into(),
                "Rename folder".into(),
                cx,
                move |this, _cx| {
                    this.open_folder = Some(fid);
                    this.rename_folder = Some(fid);
                    this.rename_text = this
                        .layout
                        .folders
                        .get(&fid)
                        .map(|f| f.name.clone())
                        .unwrap_or_default();
                    this.menu = None;
                    platform::show_keyboard();
                },
            ));
            if let Source::Home(loc) = menu.source {
                panel = panel.child(self.menu_row(
                    "menu-folder-remove".into(),
                    "Remove folder from home".into(),
                    cx,
                    move |this, _cx| {
                        match this.layout.remove_at(loc) {
                            Ok(_) => this.after_layout_change(),
                            Err(e) => this.set_status(format!("Remove failed: {e}")),
                        }
                        this.menu = None;
                    },
                ));
            }
        }

        panel.child(self.chip("menu-close", "Close".into(), cx, |this, _cx| {
            this.menu = None;
        }))
    }
}

impl Render for Home {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bounds = window.bounds();
        self.viewport = (f32::from(bounds.size.width), f32::from(bounds.size.height));
        if self.first_frame_ms.is_none() {
            self.first_frame_ms = Some(platform::elapsed_ms());
            log::info!(
                "rustyhome: first frame t={}ms pss={}KiB",
                platform::elapsed_ms(),
                platform::pss_kb()
            );
        }
        let now = Instant::now();
        if let Some(last) = self.last_render {
            let delta = now.duration_since(last).as_secs_f32() * 1000.0;
            if delta < 100.0 {
                self.frame_deltas.push(delta);
                if self.frame_deltas.len() > 240 {
                    self.frame_deltas.remove(0);
                }
                let mut sorted = self.frame_deltas.clone();
                sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                self.frame_p95_ms =
                    sorted[((sorted.len() as f32 * 0.95) as usize).min(sorted.len() - 1)];
            }
        }
        self.last_render = Some(now);
        self.drain_text();
        self.sync_widget_overlay();

        if !self.poll_started {
            self.poll_started = true;
            cx.spawn(async move |weak, cx| loop {
                cx.background_executor()
                    .timer(Duration::from_millis(700))
                    .await;
                let alive = weak
                    .update(cx, |this, cx| {
                        if this.poll_platform() {
                            cx.notify();
                        }
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            })
            .detach();
        }

        let top_pad = self.insets.top.max(20.0);
        let bottom_pad = self.insets.bottom.max(8.0);

        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .h(px(HEADER_H))
            .px_4()
            .child(div().text_lg().text_color(rgb(0xffffff)).child("rustyhome"))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .child(self.chip("hdr-search", "Search".into(), cx, |this, _cx| {
                        this.screen = Screen::Drawer;
                        this.search_focused = true;
                        platform::show_keyboard();
                    }))
                    .child(self.chip("hdr-apps", "Apps".into(), cx, |this, _cx| {
                        this.screen = Screen::Drawer;
                    }))
                    .child(
                        self.chip("hdr-settings", "Settings".into(), cx, |this, _cx| {
                            this.screen = Screen::Settings;
                        }),
                    ),
            );

        let body: gpui::AnyElement = match self.screen {
            Screen::Home => self.render_home(cx).into_any_element(),
            Screen::Drawer => self.render_drawer(cx).into_any_element(),
            Screen::Settings => self.render_settings(cx).into_any_element(),
            Screen::Widgets => self.render_widgets(cx).into_any_element(),
            Screen::OverridePicker => self.render_override_picker(cx).into_any_element(),
        };

        let mut root = div()
            .flex()
            .flex_col()
            .size_full()
            .relative()
            // Translucent: wallpaper shows through (verified on device M0).
            .bg(rgba(0x101014b3))
            .text_color(rgb(0xffffff))
            .pt(px(top_pad))
            .pb(px(bottom_pad))
            .capture_any_mouse_down(cx.listener(|this, ev: &gpui::MouseDownEvent, _win, _cx| {
                this.gesture_start = Some((
                    f32::from(ev.position.x),
                    f32::from(ev.position.y),
                    Instant::now(),
                ));
            }))
            .on_mouse_move(cx.listener(|this, ev: &gpui::MouseMoveEvent, _win, cx| {
                if ev.pressed_button.is_some() {
                    let pos = (f32::from(ev.position.x), f32::from(ev.position.y));
                    this.on_root_move(pos, cx);
                }
            }))
            .on_mouse_up(
                gpui::MouseButton::Left,
                cx.listener(|this, ev: &gpui::MouseUpEvent, _win, cx| {
                    let pos = (f32::from(ev.position.x), f32::from(ev.position.y));
                    this.on_root_up(pos, cx);
                }),
            )
            .on_back_gesture(cx.listener(|this, _ev, _win, cx| {
                this.back(cx);
            }))
            .child(header)
            .child(body);

        if let Some(fid) = self.open_folder {
            if self.layout.folders.contains_key(&fid) {
                root = root.child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .flex_col()
                        .justify_center()
                        .bg(rgba(0x00000066))
                        .child(self.render_folder_overlay(fid, cx)),
                );
            }
        }
        if let Some(menu) = &self.menu {
            // Rebuild panel from a snapshot to avoid borrow issues.
            let snapshot = Menu {
                title: menu.title.clone(),
                app: menu.app.clone(),
                folder: menu.folder,
                shortcut: menu.shortcut.clone(),
                source: menu.source,
                shortcuts: menu
                    .shortcuts
                    .iter()
                    .map(|s| platform::Shortcut {
                        id: s.id.clone(),
                        label: s.label.clone(),
                    })
                    .collect(),
            };
            root = root.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .flex_col()
                    .justify_end()
                    .bg(rgba(0x00000055))
                    .child(self.render_menu_overlay(&snapshot, cx)),
            );
        }
        if self.screen == Screen::Home {
            // Placeholder under each native widget view: visible if
            // the provider view fails, and marks the occupied rect.
            let cw = self.cell_w();
            let ch = self.cell_h();
            for w in &self.layout.widgets {
                if w.page != self.page {
                    continue;
                }
                root = root.child(
                    div()
                        .absolute()
                        .left(px(16.0 + w.col as f32 * cw + self.page_offset + 4.0))
                        .top(px(self.grid_top() + w.row as f32 * ch + 4.0))
                        .w(px(w.span_cols as f32 * cw - 8.0))
                        .h(px(w.span_rows as f32 * ch - 8.0))
                        .rounded_2xl()
                        .bg(rgba(0xffffff14))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_xs()
                        .text_color(rgb(0xaaaaaa))
                        .child(w.provider_package.clone()),
                );
            }
        }
        if let Some(id) = self.widget_menu {
            root = root.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .flex_col()
                    .justify_end()
                    .bg(rgba(0x00000055))
                    .child(self.render_widget_menu(id, cx)),
            );
        }
        if let Some(kind) = self.pin_prompt.clone() {
            root = root.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .flex_col()
                    .justify_end()
                    .bg(rgba(0x00000055))
                    .child(self.render_pin_prompt(&kind, cx)),
            );
        }
        if let Some(drag) = &self.drag {
            let ghost = match &drag.placement {
                Placement::App(app) => self.icon_el(app, 56.0),
                Placement::Folder(id) => self.folder_icon_el(*id, 56.0),
                Placement::Shortcut(sc) => self.icon_el(&sc.app, 56.0),
            };
            root = root.child(
                div()
                    .absolute()
                    .left(px(drag.pos.0 - 28.0))
                    .top(px(drag.pos.1 - 28.0))
                    .child(ghost),
            );
            if drag.pos.1 < self.grid_top() - 8.0 {
                root = root.child(
                    div()
                        .absolute()
                        .top(px(top_pad + 4.0))
                        .left(px(self.viewport.0 / 2.0 - 70.0))
                        .px_4()
                        .py_2()
                        .rounded_full()
                        .bg(rgba(0xdc2626e6))
                        .text_color(rgb(0xffffff))
                        .child("Release to remove"),
                );
            }
        }
        if !self.status.is_empty() && self.status_at.elapsed() < Duration::from_secs(4) {
            root = root.child(
                div()
                    .absolute()
                    .bottom(px(bottom_pad + DOCK_H + 36.0))
                    .left(px(24.0))
                    .right(px(24.0))
                    .px_4()
                    .py_2()
                    .rounded_full()
                    .bg(rgba(0x1c1c22e6))
                    .text_sm()
                    .text_center()
                    .text_color(rgb(0xffffff))
                    .child(self.status.clone()),
            );
        }
        root
    }
}

pub fn open_home(cx: &mut App) {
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
