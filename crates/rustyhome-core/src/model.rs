//! Launcher state model: home pages, dock, folders, settings.
//!
//! Pure data + invariant-preserving operations. No GPUI, no Android,
//! no I/O. Identity is component + profile everywhere (RESEARCH.md §5):
//! the same package in the personal profile, a work profile and Private
//! Space is three different [`AppId`]s and must never be conflated.

use std::collections::{BTreeMap, HashSet};
use std::fmt;

/// Android user/profile id (`UserHandle` identifier). 0 is the personal
/// profile on almost every device, but nothing here assumes that except
/// the [`ProfileId::PERSONAL`] convenience constant.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProfileId(pub i32);

impl ProfileId {
    pub const PERSONAL: ProfileId = ProfileId(0);
}

/// One launchable activity in one profile.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AppId {
    pub package: String,
    /// Fully-qualified activity class name.
    pub class: String,
    pub profile: ProfileId,
}

impl AppId {
    pub fn new(
        package: impl Into<String>,
        class: impl Into<String>,
        profile: ProfileId,
    ) -> Result<AppId, LayoutError> {
        let app = AppId {
            package: package.into(),
            class: class.into(),
            profile,
        };
        app.validate()?;
        Ok(app)
    }

    pub fn validate(&self) -> Result<(), LayoutError> {
        if self.package.is_empty() || self.package.len() > 255 || self.package.contains('/') {
            return Err(LayoutError::InvalidAppId(self.package.clone()));
        }
        if self.class.is_empty() || self.class.len() > 512 || self.class.contains('/') {
            return Err(LayoutError::InvalidAppId(self.class.clone()));
        }
        Ok(())
    }

    /// `package/class`, the Android component flattening.
    pub fn component(&self) -> String {
        format!("{}/{}", self.package, self.class)
    }

    pub fn parse_component(s: &str, profile: ProfileId) -> Result<AppId, LayoutError> {
        let (package, class) = s
            .split_once('/')
            .ok_or_else(|| LayoutError::InvalidAppId(s.to_string()))?;
        // Android allows the short form `pkg/.MainActivity`.
        let class = if let Some(rest) = class.strip_prefix('.') {
            format!("{package}.{rest}")
        } else {
            class.to_string()
        };
        AppId::new(package, class, profile)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FolderId(pub u64);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Placement {
    App(AppId),
    Folder(FolderId),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Folder {
    pub id: FolderId,
    pub name: String,
    pub items: Vec<AppId>,
}

/// Home grid geometry. Dock slots are part of the grid spec so a resize
/// is one atomic decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GridSpec {
    pub cols: u8,
    pub rows: u8,
    pub dock_slots: u8,
}

impl Default for GridSpec {
    fn default() -> Self {
        GridSpec {
            cols: 4,
            rows: 5,
            dock_slots: 4,
        }
    }
}

impl GridSpec {
    pub fn validate(&self) -> Result<(), LayoutError> {
        if !(1..=12).contains(&self.cols)
            || !(1..=12).contains(&self.rows)
            || !(1..=12).contains(&self.dock_slots)
        {
            return Err(LayoutError::InvalidGrid(*self));
        }
        Ok(())
    }
    pub fn cells_per_page(&self) -> usize {
        self.cols as usize * self.rows as usize
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Page {
    /// Sparse: only occupied cells. Key is `(col, row)`, both 0-based.
    pub cells: BTreeMap<(u8, u8), Placement>,
}

/// Where a placement lives. Used by move / drop operations so home and
/// dock share one code path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Loc {
    Home { page: usize, col: u8, row: u8 },
    Dock { slot: usize },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    pub grid: GridSpec,
    pub pages: Vec<Page>,
    pub dock: Vec<Option<Placement>>,
    pub folders: BTreeMap<FolderId, Folder>,
    pub next_folder_id: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LayoutError {
    InvalidAppId(String),
    InvalidGrid(GridSpec),
    NoSuchPage(usize),
    CellOutOfBounds { col: u8, row: u8 },
    CellOccupied(Loc),
    CellEmpty(Loc),
    NoSuchDockSlot(usize),
    NoSuchFolder(FolderId),
    DuplicateInFolder(AppId),
    PageNotEmpty(usize),
    LastPage,
    DockWouldLoseItems,
    InvalidFolderName,
}

impl fmt::Display for LayoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for LayoutError {}

/// What a folder removal did to the folder itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FolderAfterRemove {
    /// Folder still exists with >= 2 items.
    Kept,
    /// One item remained; the folder dissolved into that app.
    DissolvedToApp,
    /// No items remained; folder and its placement are gone.
    Removed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PruneReport {
    pub placements_removed: usize,
    pub folder_items_removed: usize,
    pub folders_dissolved: usize,
}

impl Layout {
    pub fn new(grid: GridSpec) -> Result<Layout, LayoutError> {
        grid.validate()?;
        Ok(Layout {
            dock: vec![None; grid.dock_slots as usize],
            grid,
            pages: vec![Page::default()],
            folders: BTreeMap::new(),
            next_folder_id: 1,
        })
    }

    /// Structural invariants. Called after decode and available to the
    /// UI in debug builds after any mutation sequence.
    pub fn validate(&self) -> Result<(), LayoutError> {
        self.grid.validate()?;
        if self.pages.is_empty() {
            return Err(LayoutError::LastPage);
        }
        if self.dock.len() != self.grid.dock_slots as usize {
            return Err(LayoutError::InvalidGrid(self.grid));
        }
        let mut folder_refs: HashSet<FolderId> = HashSet::new();
        let mut check = |p: &Placement| -> Result<(), LayoutError> {
            match p {
                Placement::App(app) => app.validate(),
                Placement::Folder(id) => {
                    if !self.folders.contains_key(id) {
                        return Err(LayoutError::NoSuchFolder(*id));
                    }
                    if !folder_refs.insert(*id) {
                        // A folder placed twice would fork its contents.
                        return Err(LayoutError::CellOccupied(Loc::Dock { slot: 0 }));
                    }
                    Ok(())
                }
            }
        };
        for page in &self.pages {
            for (&(col, row), placement) in &page.cells {
                if col >= self.grid.cols || row >= self.grid.rows {
                    return Err(LayoutError::CellOutOfBounds { col, row });
                }
                check(placement)?;
            }
        }
        for slot in self.dock.iter().flatten() {
            check(slot)?;
        }
        for folder in self.folders.values() {
            if folder.items.is_empty() || folder.name.chars().count() > 64 {
                return Err(LayoutError::InvalidFolderName);
            }
            let mut seen = HashSet::new();
            for item in &folder.items {
                item.validate()?;
                if !seen.insert(item) {
                    return Err(LayoutError::DuplicateInFolder(item.clone()));
                }
            }
            if !folder_refs.contains(&folder.id) {
                return Err(LayoutError::NoSuchFolder(folder.id));
            }
            if folder.id.0 >= self.next_folder_id {
                return Err(LayoutError::NoSuchFolder(folder.id));
            }
        }
        Ok(())
    }

    fn get(&self, loc: Loc) -> Result<Option<&Placement>, LayoutError> {
        match loc {
            Loc::Home { page, col, row } => {
                let page = self.pages.get(page).ok_or(LayoutError::NoSuchPage(page))?;
                if col >= self.grid.cols || row >= self.grid.rows {
                    return Err(LayoutError::CellOutOfBounds { col, row });
                }
                Ok(page.cells.get(&(col, row)))
            }
            Loc::Dock { slot } => self
                .dock
                .get(slot)
                .map(|s| s.as_ref())
                .ok_or(LayoutError::NoSuchDockSlot(slot)),
        }
    }

    fn set(&mut self, loc: Loc, placement: Option<Placement>) -> Result<(), LayoutError> {
        match loc {
            Loc::Home { page, col, row } => {
                if col >= self.grid.cols || row >= self.grid.rows {
                    return Err(LayoutError::CellOutOfBounds { col, row });
                }
                let page = self
                    .pages
                    .get_mut(page)
                    .ok_or(LayoutError::NoSuchPage(page))?;
                match placement {
                    Some(p) => {
                        page.cells.insert((col, row), p);
                    }
                    None => {
                        page.cells.remove(&(col, row));
                    }
                }
                Ok(())
            }
            Loc::Dock { slot } => {
                let cell = self
                    .dock
                    .get_mut(slot)
                    .ok_or(LayoutError::NoSuchDockSlot(slot))?;
                *cell = placement;
                Ok(())
            }
        }
    }

    fn check_placement(&self, placement: &Placement) -> Result<(), LayoutError> {
        match placement {
            Placement::App(app) => app.validate(),
            Placement::Folder(id) => {
                if self.folders.contains_key(id) {
                    Ok(())
                } else {
                    Err(LayoutError::NoSuchFolder(*id))
                }
            }
        }
    }

    pub fn place(&mut self, loc: Loc, placement: Placement) -> Result<(), LayoutError> {
        self.check_placement(&placement)?;
        if self.get(loc)?.is_some() {
            return Err(LayoutError::CellOccupied(loc));
        }
        self.set(loc, Some(placement))
    }

    pub fn place_app(&mut self, loc: Loc, app: AppId) -> Result<(), LayoutError> {
        self.place(loc, Placement::App(app))
    }

    /// Remove whatever is at `loc`. Removing a folder deletes the
    /// folder definition too (its apps stay in the drawer).
    pub fn remove_at(&mut self, loc: Loc) -> Result<Option<Placement>, LayoutError> {
        let removed = self.get(loc)?.cloned();
        if let Some(Placement::Folder(id)) = removed {
            self.folders.remove(&id);
        }
        self.set(loc, None)?;
        Ok(removed)
    }

    /// Drag semantics: move to an empty cell, swap with an occupied one.
    pub fn move_placement(&mut self, from: Loc, to: Loc) -> Result<(), LayoutError> {
        if from == to {
            return Ok(());
        }
        let moving = self
            .get(from)?
            .cloned()
            .ok_or(LayoutError::CellEmpty(from))?;
        let target = self.get(to)?.cloned();
        self.set(to, Some(moving))?;
        self.set(from, target)
    }

    /// Drop-one-onto-another semantics:
    /// app+app creates a folder at `to`, app+folder adds to the folder,
    /// folder+app adds the app and the folder ends up at `to`,
    /// folder+folder merges into the target folder.
    /// Returns the surviving folder id.
    pub fn drop_on(
        &mut self,
        from: Loc,
        to: Loc,
        new_folder_name: &str,
    ) -> Result<FolderId, LayoutError> {
        if from == to {
            return Err(LayoutError::CellOccupied(to));
        }
        let source = self
            .get(from)?
            .cloned()
            .ok_or(LayoutError::CellEmpty(from))?;
        let target = self.get(to)?.cloned().ok_or(LayoutError::CellEmpty(to))?;
        match (source, target) {
            (Placement::App(a), Placement::App(b)) => {
                let name = clean_folder_name(new_folder_name)?;
                let id = FolderId(self.next_folder_id);
                self.next_folder_id += 1;
                self.folders.insert(
                    id,
                    Folder {
                        id,
                        name,
                        items: vec![b, a],
                    },
                );
                self.set(from, None)?;
                self.set(to, Some(Placement::Folder(id)))?;
                Ok(id)
            }
            (Placement::App(a), Placement::Folder(id)) => {
                self.folder_add(id, a)?;
                self.set(from, None)?;
                Ok(id)
            }
            (Placement::Folder(id), Placement::App(b)) => {
                self.folder_add(id, b)?;
                self.set(from, None)?;
                self.set(to, Some(Placement::Folder(id)))?;
                Ok(id)
            }
            (Placement::Folder(src), Placement::Folder(dst)) => {
                let items = self
                    .folders
                    .remove(&src)
                    .ok_or(LayoutError::NoSuchFolder(src))?
                    .items;
                for item in items {
                    // Duplicates across merged folders are dropped, not
                    // an error: the user asked for a merge.
                    let _ = self.folder_add(dst, item);
                }
                self.set(from, None)?;
                Ok(dst)
            }
        }
    }

    pub fn folder_add(&mut self, id: FolderId, app: AppId) -> Result<(), LayoutError> {
        app.validate()?;
        let folder = self
            .folders
            .get_mut(&id)
            .ok_or(LayoutError::NoSuchFolder(id))?;
        if folder.items.contains(&app) {
            return Err(LayoutError::DuplicateInFolder(app));
        }
        folder.items.push(app);
        Ok(())
    }

    pub fn folder_remove(
        &mut self,
        id: FolderId,
        app: &AppId,
    ) -> Result<FolderAfterRemove, LayoutError> {
        let folder = self
            .folders
            .get_mut(&id)
            .ok_or(LayoutError::NoSuchFolder(id))?;
        let before = folder.items.len();
        folder.items.retain(|item| item != app);
        if folder.items.len() == before {
            return Ok(FolderAfterRemove::Kept);
        }
        match folder.items.len() {
            0 => {
                self.folders.remove(&id);
                self.replace_folder_placement(id, None);
                Ok(FolderAfterRemove::Removed)
            }
            1 => {
                let only = self.folders.remove(&id).unwrap().items[0].clone();
                self.replace_folder_placement(id, Some(Placement::App(only)));
                Ok(FolderAfterRemove::DissolvedToApp)
            }
            _ => Ok(FolderAfterRemove::Kept),
        }
    }

    fn replace_folder_placement(&mut self, id: FolderId, with: Option<Placement>) {
        for page in &mut self.pages {
            for cell in page.cells.values_mut() {
                if *cell == Placement::Folder(id) {
                    match &with {
                        Some(p) => *cell = p.clone(),
                        None => *cell = Placement::Folder(id), // removed below
                    }
                }
            }
            if with.is_none() {
                page.cells.retain(|_, p| *p != Placement::Folder(id));
            }
        }
        for slot in &mut self.dock {
            if *slot == Some(Placement::Folder(id)) {
                *slot = with.clone();
            }
        }
    }

    pub fn folder_rename(&mut self, id: FolderId, name: &str) -> Result<(), LayoutError> {
        let name = clean_folder_name(name)?;
        let folder = self
            .folders
            .get_mut(&id)
            .ok_or(LayoutError::NoSuchFolder(id))?;
        folder.name = name;
        Ok(())
    }

    pub fn folder_move_item(
        &mut self,
        id: FolderId,
        from: usize,
        to: usize,
    ) -> Result<(), LayoutError> {
        let folder = self
            .folders
            .get_mut(&id)
            .ok_or(LayoutError::NoSuchFolder(id))?;
        if from >= folder.items.len() || to >= folder.items.len() {
            return Err(LayoutError::CellEmpty(Loc::Dock { slot: from }));
        }
        let item = folder.items.remove(from);
        folder.items.insert(to, item);
        Ok(())
    }

    pub fn add_page(&mut self) -> usize {
        self.pages.push(Page::default());
        self.pages.len() - 1
    }

    pub fn remove_page(&mut self, page: usize) -> Result<(), LayoutError> {
        if page >= self.pages.len() {
            return Err(LayoutError::NoSuchPage(page));
        }
        if self.pages.len() == 1 {
            return Err(LayoutError::LastPage);
        }
        if !self.pages[page].cells.is_empty() {
            return Err(LayoutError::PageNotEmpty(page));
        }
        self.pages.remove(page);
        Ok(())
    }

    pub fn first_free_cell(&self, page: usize) -> Option<(u8, u8)> {
        let page = self.pages.get(page)?;
        for row in 0..self.grid.rows {
            for col in 0..self.grid.cols {
                if !page.cells.contains_key(&(col, row)) {
                    return Some((col, row));
                }
            }
        }
        None
    }

    /// Place on the first free home cell, adding a page if needed.
    pub fn place_app_first_free(&mut self, app: AppId) -> Loc {
        for page in 0..self.pages.len() {
            if let Some((col, row)) = self.first_free_cell(page) {
                let loc = Loc::Home { page, col, row };
                self.set(loc, Some(Placement::App(app))).unwrap();
                return loc;
            }
        }
        let page = self.add_page();
        let loc = Loc::Home {
            page,
            col: 0,
            row: 0,
        };
        self.set(loc, Some(Placement::App(app))).unwrap();
        loc
    }

    pub fn contains_app(&self, app: &AppId) -> bool {
        let in_cells = self
            .pages
            .iter()
            .flat_map(|p| p.cells.values())
            .chain(self.dock.iter().flatten())
            .any(|p| matches!(p, Placement::App(a) if a == app));
        in_cells || self.folders.values().any(|f| f.items.contains(app))
    }

    /// Change grid geometry. Home placements reflow in reading order
    /// (page by page), spilling onto extra pages if the new grid is
    /// smaller. A dock shrink that would drop occupied slots is
    /// refused rather than losing items silently.
    pub fn resize_grid(&mut self, new_grid: GridSpec) -> Result<(), LayoutError> {
        new_grid.validate()?;
        if (new_grid.dock_slots as usize) < self.dock.len()
            && self.dock[new_grid.dock_slots as usize..]
                .iter()
                .any(|s| s.is_some())
        {
            return Err(LayoutError::DockWouldLoseItems);
        }
        let mut ordered: Vec<Placement> = Vec::new();
        for page in &self.pages {
            let mut cells: Vec<(&(u8, u8), &Placement)> = page.cells.iter().collect();
            cells.sort_by_key(|((col, row), _)| (*row, *col));
            ordered.extend(cells.into_iter().map(|(_, p)| p.clone()));
        }
        let per_page = new_grid.cells_per_page();
        let page_count = ordered.len().div_ceil(per_page).max(1);
        let mut pages = vec![Page::default(); page_count];
        for (i, placement) in ordered.into_iter().enumerate() {
            let page = i / per_page;
            let within = i % per_page;
            let col = (within % new_grid.cols as usize) as u8;
            let row = (within / new_grid.cols as usize) as u8;
            pages[page].cells.insert((col, row), placement);
        }
        self.pages = pages;
        self.dock.resize(new_grid.dock_slots as usize, None);
        self.grid = new_grid;
        Ok(())
    }

    /// Remove placements/folder items for apps that are confirmed gone.
    ///
    /// Caller discipline: only call this for a confirmed uninstall or
    /// profile deletion. An app missing from one enumeration (locked
    /// Private Space, paused work profile, transient binder failure)
    /// must NOT be pruned — that would silently destroy the user's
    /// layout. See docs/M1-PLAN.md.
    pub fn prune_missing(&mut self, installed: &HashSet<AppId>) -> PruneReport {
        let mut report = PruneReport::default();
        for page in &mut self.pages {
            let before = page.cells.len();
            page.cells.retain(|_, p| match p {
                Placement::App(app) => installed.contains(app),
                Placement::Folder(_) => true,
            });
            report.placements_removed += before - page.cells.len();
        }
        for slot in &mut self.dock {
            if let Some(Placement::App(app)) = slot {
                if !installed.contains(app) {
                    *slot = None;
                    report.placements_removed += 1;
                }
            }
        }
        let folder_ids: Vec<FolderId> = self.folders.keys().copied().collect();
        for id in folder_ids {
            let gone: Vec<AppId> = match self.folders.get(&id) {
                Some(folder) => folder
                    .items
                    .iter()
                    .filter(|item| !installed.contains(item))
                    .cloned()
                    .collect(),
                None => continue,
            };
            for app in gone {
                report.folder_items_removed += 1;
                if let Ok(after) = self.folder_remove(id, &app) {
                    if after != FolderAfterRemove::Kept {
                        report.folders_dissolved += 1;
                        break;
                    }
                }
            }
        }
        report
    }

    pub fn prune_profile(&mut self, profile: ProfileId) -> PruneReport {
        // Everything not in `profile` counts as installed.
        let mut installed = HashSet::new();
        for page in &self.pages {
            for p in page.cells.values() {
                if let Placement::App(app) = p {
                    if app.profile != profile {
                        installed.insert(app.clone());
                    }
                }
            }
        }
        for slot in self.dock.iter().flatten() {
            if let Placement::App(app) = slot {
                if app.profile != profile {
                    installed.insert(app.clone());
                }
            }
        }
        for folder in self.folders.values() {
            for item in &folder.items {
                if item.profile != profile {
                    installed.insert(item.clone());
                }
            }
        }
        self.prune_missing(&installed)
    }
}

fn clean_folder_name(name: &str) -> Result<String, LayoutError> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 64 {
        return Err(LayoutError::InvalidFolderName);
    }
    Ok(name.to_string())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrawerSort {
    /// One alphabetical list; profile shown as a badge/tab by the UI.
    Alphabetical,
    /// Personal profile first, then each other profile, alphabetical
    /// within. Matches work-tab launchers.
    ProfileThenAlphabetical,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IconShape {
    Circle,
    RoundedSquare,
    Squircle,
    Square,
    Teardrop,
}

impl IconShape {
    pub fn as_str(&self) -> &'static str {
        match self {
            IconShape::Circle => "circle",
            IconShape::RoundedSquare => "rounded_square",
            IconShape::Squircle => "squircle",
            IconShape::Square => "square",
            IconShape::Teardrop => "teardrop",
        }
    }
    pub fn parse(s: &str) -> Option<IconShape> {
        Some(match s {
            "circle" => IconShape::Circle,
            "rounded_square" => IconShape::RoundedSquare,
            "squircle" => IconShape::Squircle,
            "square" => IconShape::Square,
            "teardrop" => IconShape::Teardrop,
            _ => return None,
        })
    }
}

/// User settings that travel with the layout file. Deliberately small
/// in M1; every field must have a UI and a persistence story.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub drawer_sort: DrawerSort,
    pub show_home_labels: bool,
    pub show_drawer_labels: bool,
    pub icon_shape: IconShape,
    pub themed_icons: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            drawer_sort: DrawerSort::Alphabetical,
            show_home_labels: true,
            show_drawer_labels: true,
            icon_shape: IconShape::Circle,
            themed_icons: false,
        }
    }
}

/// One drawer/search entry as enumerated from the platform layer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppEntry {
    pub app: AppId,
    pub label: String,
    /// Extra searchable names (user aliases in M2; empty in M1).
    pub aliases: Vec<String>,
}

impl AppEntry {
    pub fn new(app: AppId, label: impl Into<String>) -> AppEntry {
        AppEntry {
            app,
            label: label.into(),
            aliases: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(pkg: &str) -> AppId {
        AppId::new(pkg, format!("{pkg}.Main"), ProfileId::PERSONAL).unwrap()
    }
    fn home(page: usize, col: u8, row: u8) -> Loc {
        Loc::Home { page, col, row }
    }

    #[test]
    fn component_round_trip_and_short_form() {
        let a = app("com.example.mail");
        assert_eq!(a.component(), "com.example.mail/com.example.mail.Main");
        let parsed = AppId::parse_component("com.example.mail/.Main", ProfileId::PERSONAL).unwrap();
        assert_eq!(parsed, a);
        assert!(AppId::parse_component("nope", ProfileId::PERSONAL).is_err());
        assert!(AppId::new("", "x.Main", ProfileId::PERSONAL).is_err());
    }

    #[test]
    fn place_move_swap_remove() {
        let mut l = Layout::new(GridSpec::default()).unwrap();
        l.place_app(home(0, 0, 0), app("a.a")).unwrap();
        l.place_app(home(0, 1, 0), app("b.b")).unwrap();
        assert_eq!(
            l.place_app(home(0, 0, 0), app("c.c")),
            Err(LayoutError::CellOccupied(home(0, 0, 0)))
        );
        assert!(l.place_app(home(0, 9, 0), app("c.c")).is_err());
        l.move_placement(home(0, 0, 0), home(0, 1, 0)).unwrap(); // swap
        assert_eq!(
            l.get(home(0, 0, 0)).unwrap(),
            Some(&Placement::App(app("b.b")))
        );
        l.move_placement(home(0, 0, 0), Loc::Dock { slot: 0 })
            .unwrap();
        assert_eq!(
            l.remove_at(Loc::Dock { slot: 0 }).unwrap(),
            Some(Placement::App(app("b.b")))
        );
        l.validate().unwrap();
    }

    #[test]
    fn drop_on_creates_and_grows_folder_then_dissolves() {
        let mut l = Layout::new(GridSpec::default()).unwrap();
        l.place_app(home(0, 0, 0), app("a.a")).unwrap();
        l.place_app(home(0, 1, 0), app("b.b")).unwrap();
        l.place_app(home(0, 2, 0), app("c.c")).unwrap();
        let id = l.drop_on(home(0, 0, 0), home(0, 1, 0), "Tools").unwrap();
        assert_eq!(l.folders[&id].items, vec![app("b.b"), app("a.a")]);
        assert_eq!(l.get(home(0, 0, 0)).unwrap(), None);
        l.drop_on(home(0, 2, 0), home(0, 1, 0), "").unwrap();
        assert_eq!(l.folders[&id].items.len(), 3);
        assert_eq!(
            l.folder_remove(id, &app("c.c")).unwrap(),
            FolderAfterRemove::Kept
        );
        assert_eq!(
            l.folder_remove(id, &app("a.a")).unwrap(),
            FolderAfterRemove::DissolvedToApp
        );
        assert_eq!(
            l.get(home(0, 1, 0)).unwrap(),
            Some(&Placement::App(app("b.b")))
        );
        assert!(l.folders.is_empty());
        l.validate().unwrap();
    }

    #[test]
    fn folder_merge_and_duplicate_guard() {
        let mut l = Layout::new(GridSpec::default()).unwrap();
        for (i, pkg) in ["a.a", "b.b", "c.c", "d.d"].iter().enumerate() {
            l.place_app(home(0, i as u8, 0), app(pkg)).unwrap();
        }
        let f1 = l.drop_on(home(0, 0, 0), home(0, 1, 0), "One").unwrap();
        let f2 = l.drop_on(home(0, 2, 0), home(0, 3, 0), "Two").unwrap();
        assert!(l.folder_add(f1, app("b.b")).is_err());
        let merged = l.drop_on(home(0, 1, 0), home(0, 3, 0), "").unwrap();
        assert_eq!(merged, f2);
        assert_eq!(l.folders.len(), 1);
        assert_eq!(l.folders[&f2].items.len(), 4);
        l.validate().unwrap();
    }

    #[test]
    fn resize_reflows_and_refuses_dock_loss() {
        let mut l = Layout::new(GridSpec {
            cols: 4,
            rows: 2,
            dock_slots: 4,
        })
        .unwrap();
        for i in 0..8 {
            l.place_app_first_free(app(&format!("p{i}.x")));
        }
        l.place_app(Loc::Dock { slot: 3 }, app("dock.app")).unwrap();
        assert_eq!(
            l.resize_grid(GridSpec {
                cols: 2,
                rows: 2,
                dock_slots: 2
            }),
            Err(LayoutError::DockWouldLoseItems)
        );
        l.resize_grid(GridSpec {
            cols: 2,
            rows: 2,
            dock_slots: 4,
        })
        .unwrap();
        assert_eq!(l.pages.len(), 2);
        assert_eq!(l.pages[0].cells.len(), 4);
        assert!(l.contains_app(&app("p7.x")));
        l.validate().unwrap();
    }

    #[test]
    fn prune_missing_dissolves_folders() {
        let mut l = Layout::new(GridSpec::default()).unwrap();
        l.place_app(home(0, 0, 0), app("a.a")).unwrap();
        l.place_app(home(0, 1, 0), app("b.b")).unwrap();
        l.place_app(home(0, 2, 0), app("gone.app")).unwrap();
        let id = l.drop_on(home(0, 0, 0), home(0, 1, 0), "F").unwrap();
        let installed: HashSet<AppId> = [app("b.b")].into_iter().collect();
        let report = l.prune_missing(&installed);
        assert_eq!(report.placements_removed, 1);
        assert_eq!(report.folder_items_removed, 1);
        assert_eq!(report.folders_dissolved, 1);
        assert!(!l.folders.contains_key(&id));
        assert_eq!(
            l.get(home(0, 1, 0)).unwrap(),
            Some(&Placement::App(app("b.b")))
        );
        l.validate().unwrap();
    }

    #[test]
    fn prune_profile_keeps_other_profiles() {
        let mut l = Layout::new(GridSpec::default()).unwrap();
        let work = AppId::new("a.a", "a.a.Main", ProfileId(10)).unwrap();
        l.place_app(home(0, 0, 0), app("a.a")).unwrap();
        l.place_app(home(0, 1, 0), work).unwrap();
        l.prune_profile(ProfileId(10));
        assert!(l.contains_app(&app("a.a")));
        assert_eq!(l.get(home(0, 1, 0)).unwrap(), None);
        l.validate().unwrap();
    }

    #[test]
    fn page_rules_and_first_free_spill() {
        let mut l = Layout::new(GridSpec {
            cols: 1,
            rows: 1,
            dock_slots: 1,
        })
        .unwrap();
        assert_eq!(l.place_app_first_free(app("a.a")), home(0, 0, 0));
        assert_eq!(l.place_app_first_free(app("b.b")), home(1, 0, 0));
        assert_eq!(l.remove_page(0), Err(LayoutError::PageNotEmpty(0)));
        l.remove_at(home(1, 0, 0)).unwrap();
        l.remove_page(1).unwrap();
        assert_eq!(l.remove_page(0), Err(LayoutError::LastPage));
        l.validate().unwrap();
    }
}
