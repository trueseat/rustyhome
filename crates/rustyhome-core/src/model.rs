//! Launcher state model: home pages, dock, folders, widgets, pinned
//! shortcuts, settings.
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
        // Profile ids are Android user ids: never negative. Package and
        // class are component names: no whitespace or control chars
        // (a hostile import must not smuggle NULs/newlines into ids
        // that later reach logs, intents or the widget overlay spec).
        if self.profile.0 < 0 {
            return Err(LayoutError::InvalidAppId(format!(
                "profile {}",
                self.profile.0
            )));
        }
        if self.package.is_empty()
            || self.package.len() > 255
            || self.package.contains('/')
            || self
                .package
                .chars()
                .any(|c| c.is_control() || c.is_whitespace())
        {
            return Err(LayoutError::InvalidAppId(self.package.clone()));
        }
        if self.class.is_empty()
            || self.class.len() > 512
            || self.class.contains('/')
            || self
                .class
                .chars()
                .any(|c| c.is_control() || c.is_whitespace())
        {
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
    Shortcut(ShortcutPlacement),
}

/// A pinned app shortcut (Android `ShortcutInfo` pinned via
/// `LauncherApps.pinShortcuts`).
///
/// Identity is the owning app (component + profile) plus the system
/// shortcut id; `label` is the display label captured at pin time.
/// Shortcuts are single-cell placements like apps, but folders contain
/// apps only, so a shortcut can never be foldered
/// (see [`Layout::drop_on`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShortcutPlacement {
    pub app: AppId,
    pub shortcut_id: String,
    pub label: String,
}

impl ShortcutPlacement {
    pub fn validate(&self) -> Result<(), LayoutError> {
        self.app.validate()?;
        if self.shortcut_id.is_empty()
            || self.shortcut_id.len() > 256
            || self.shortcut_id.chars().any(|c| c.is_control())
        {
            return Err(LayoutError::InvalidShortcut(self.shortcut_id.clone()));
        }
        if self.label.chars().count() > 128 || self.label.chars().any(|c| c.is_control()) {
            return Err(LayoutError::InvalidShortcut(self.label.clone()));
        }
        Ok(())
    }
}

/// One hosted app widget on a home page. `app_widget_id` is the
/// system-allocated id (`AppWidgetHost`); it is the widget's identity
/// in the layout and must be unique. The provider component + profile
/// are kept so the layout stays meaningful (and restorable) even if
/// the host id has to be re-bound after a restore. Widgets occupy a
/// `span_cols` x `span_rows` rectangle of home cells; no cell
/// placement may sit under a widget and widgets never overlap.
/// Widgets live on home pages only, never in the dock.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WidgetPlacement {
    pub app_widget_id: i32,
    pub provider_package: String,
    pub provider_class: String,
    pub profile: ProfileId,
    pub page: usize,
    pub col: u8,
    pub row: u8,
    pub span_cols: u8,
    pub span_rows: u8,
}

impl WidgetPlacement {
    /// Field-level validity (provider component, non-zero span).
    /// Bounds and overlap against a concrete layout are checked by
    /// [`Layout::place_widget`] / [`Layout::validate`].
    pub fn validate(&self) -> Result<(), LayoutError> {
        if self.profile.0 < 0 {
            return Err(LayoutError::InvalidWidget(format!(
                "profile {}",
                self.profile.0
            )));
        }
        if self.provider_package.is_empty()
            || self.provider_package.len() > 255
            || self.provider_package.contains('/')
            || self
                .provider_package
                .chars()
                .any(|c| c.is_control() || c.is_whitespace())
        {
            return Err(LayoutError::InvalidWidget(self.provider_package.clone()));
        }
        if self.provider_class.is_empty()
            || self.provider_class.len() > 512
            || self.provider_class.contains('/')
            || self
                .provider_class
                .chars()
                .any(|c| c.is_control() || c.is_whitespace())
        {
            return Err(LayoutError::InvalidWidget(self.provider_class.clone()));
        }
        if self.span_cols == 0 || self.span_rows == 0 {
            return Err(LayoutError::InvalidWidget(format!(
                "span {}x{}",
                self.span_cols, self.span_rows
            )));
        }
        Ok(())
    }

    /// `provider_package/provider_class`, the Android component
    /// flattening.
    pub fn provider_component(&self) -> String {
        format!("{}/{}", self.provider_package, self.provider_class)
    }

    fn covers(&self, page: usize, col: u8, row: u8) -> bool {
        self.page == page
            && col >= self.col
            && (col as u16) < self.col as u16 + self.span_cols as u16
            && row >= self.row
            && (row as u16) < self.row as u16 + self.span_rows as u16
    }

    fn overlaps(&self, page: usize, col: u8, row: u8, span_cols: u8, span_rows: u8) -> bool {
        self.page == page
            && (col as u16) < self.col as u16 + self.span_cols as u16
            && (self.col as u16) < col as u16 + span_cols as u16
            && (row as u16) < self.row as u16 + self.span_rows as u16
            && (self.row as u16) < row as u16 + span_rows as u16
    }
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
    /// Hosted widgets, in placement order. Kept out of `pages` because
    /// a widget spans a rectangle, not one cell.
    pub widgets: Vec<WidgetPlacement>,
    pub next_folder_id: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LayoutError {
    InvalidAppId(String),
    InvalidGrid(GridSpec),
    NoSuchPage(usize),
    CellOutOfBounds {
        col: u8,
        row: u8,
    },
    CellOccupied(Loc),
    CellEmpty(Loc),
    NoSuchDockSlot(usize),
    NoSuchFolder(FolderId),
    DuplicateInFolder(AppId),
    PageNotEmpty(usize),
    LastPage,
    DockWouldLoseItems,
    InvalidFolderName,
    InvalidShortcut(String),
    /// Drop-on foldering was attempted with a pinned shortcut on one
    /// side. Folders contain apps only; move (swap) the shortcut
    /// instead of dropping onto / from it.
    ShortcutNotFolderable,
    InvalidWidget(String),
    DuplicateWidget(i32),
    NoSuchWidget(i32),
    /// The widget rectangle does not fit inside the grid.
    WidgetOutOfBounds {
        page: usize,
        col: u8,
        row: u8,
        span_cols: u8,
        span_rows: u8,
    },
    /// The widget rectangle overlaps a cell placement or another
    /// widget.
    WidgetOverlap {
        page: usize,
        col: u8,
        row: u8,
        span_cols: u8,
        span_rows: u8,
    },
    /// A cell placement was attempted on a home cell covered by a
    /// widget. Move or remove the widget first.
    CellCoveredByWidget(Loc),
    /// A grid resize was refused because this widget's span cannot
    /// fit the new grid at all; nothing was changed.
    WidgetTooLargeForGrid(i32),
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
    pub widgets_removed: usize,
}

impl Layout {
    pub fn new(grid: GridSpec) -> Result<Layout, LayoutError> {
        grid.validate()?;
        Ok(Layout {
            dock: vec![None; grid.dock_slots as usize],
            grid,
            pages: vec![Page::default()],
            folders: BTreeMap::new(),
            widgets: Vec::new(),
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
        // Folder id 0 is never allocated; `next_folder_id` must stay
        // ahead of every live id and below the overflow edge so a
        // hostile import cannot make a later folder creation wrap.
        if self.next_folder_id == 0 || self.next_folder_id > i64::MAX as u64 {
            return Err(LayoutError::InvalidFolderName);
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
                Placement::Shortcut(shortcut) => shortcut.validate(),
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
        let mut widget_ids: HashSet<i32> = HashSet::new();
        for widget in &self.widgets {
            widget.validate()?;
            if !widget_ids.insert(widget.app_widget_id) {
                return Err(LayoutError::DuplicateWidget(widget.app_widget_id));
            }
            if widget.page >= self.pages.len() {
                return Err(LayoutError::NoSuchPage(widget.page));
            }
            if widget.col as u16 + widget.span_cols as u16 > self.grid.cols as u16
                || widget.row as u16 + widget.span_rows as u16 > self.grid.rows as u16
            {
                return Err(LayoutError::WidgetOutOfBounds {
                    page: widget.page,
                    col: widget.col,
                    row: widget.row,
                    span_cols: widget.span_cols,
                    span_rows: widget.span_rows,
                });
            }
            // No cell placement under a widget, no widget on a widget.
            let covered_cell = self.pages[widget.page]
                .cells
                .keys()
                .any(|&(col, row)| widget.covers(widget.page, col, row));
            let covered_widget = self.widgets.iter().any(|other| {
                other.app_widget_id != widget.app_widget_id
                    && other.overlaps(
                        widget.page,
                        widget.col,
                        widget.row,
                        widget.span_cols,
                        widget.span_rows,
                    )
            });
            if covered_cell || covered_widget {
                return Err(LayoutError::WidgetOverlap {
                    page: widget.page,
                    col: widget.col,
                    row: widget.row,
                    span_cols: widget.span_cols,
                    span_rows: widget.span_rows,
                });
            }
        }
        for folder in self.folders.values() {
            if folder.id.0 == 0
                || folder.items.is_empty()
                || folder.name.trim().is_empty()
                || folder.name.chars().count() > 64
                || folder.name.chars().any(|c| c.is_control())
            {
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
            Placement::Shortcut(shortcut) => shortcut.validate(),
        }
    }

    /// The widget covering a home cell, if any. Dock cells are never
    /// covered.
    pub fn widget_at(&self, page: usize, col: u8, row: u8) -> Option<&WidgetPlacement> {
        self.widgets.iter().find(|w| w.covers(page, col, row))
    }

    fn check_not_covered(&self, loc: Loc) -> Result<(), LayoutError> {
        if let Loc::Home { page, col, row } = loc {
            if self.widget_at(page, col, row).is_some() {
                return Err(LayoutError::CellCoveredByWidget(loc));
            }
        }
        Ok(())
    }

    pub fn place(&mut self, loc: Loc, placement: Placement) -> Result<(), LayoutError> {
        self.check_placement(&placement)?;
        if self.get(loc)?.is_some() {
            return Err(LayoutError::CellOccupied(loc));
        }
        self.check_not_covered(loc)?;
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

    /// Drag semantics: move to an empty cell, swap with an occupied
    /// one. Refused onto a widget-covered cell (widgets move via
    /// [`Layout::move_widget`], never by swapping with a cell).
    pub fn move_placement(&mut self, from: Loc, to: Loc) -> Result<(), LayoutError> {
        if from == to {
            return Ok(());
        }
        let moving = self
            .get(from)?
            .cloned()
            .ok_or(LayoutError::CellEmpty(from))?;
        self.check_not_covered(to)?;
        let target = self.get(to)?.cloned();
        self.set(to, Some(moving))?;
        self.set(from, target)
    }

    /// Drop-one-onto-another semantics:
    /// app+app creates a folder at `to`, app+folder adds to the folder,
    /// folder+app adds the app and the folder ends up at `to`,
    /// folder+folder merges into the target folder.
    /// Returns the surviving folder id.
    ///
    /// Pinned shortcuts cannot be foldered (folders contain apps
    /// only, and silently converting a shortcut into its app would
    /// destroy the pin), so any drop with a shortcut on either side
    /// is refused with [`LayoutError::ShortcutNotFolderable`]; the UI
    /// should fall back to a swap ([`Layout::move_placement`]).
    /// Drops onto widget-covered cells are refused likewise.
    pub fn drop_on(
        &mut self,
        from: Loc,
        to: Loc,
        new_folder_name: &str,
    ) -> Result<FolderId, LayoutError> {
        if from == to {
            return Err(LayoutError::CellOccupied(to));
        }
        self.check_not_covered(from)?;
        self.check_not_covered(to)?;
        let source = self
            .get(from)?
            .cloned()
            .ok_or(LayoutError::CellEmpty(from))?;
        let target = self.get(to)?.cloned().ok_or(LayoutError::CellEmpty(to))?;
        if matches!(source, Placement::Shortcut(_)) || matches!(target, Placement::Shortcut(_)) {
            return Err(LayoutError::ShortcutNotFolderable);
        }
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
            // Refused above; listed so the match stays exhaustive if
            // the guard ever changes.
            (Placement::Shortcut(_), _) | (_, Placement::Shortcut(_)) => {
                Err(LayoutError::ShortcutNotFolderable)
            }
        }
    }

    // ---------- widgets ----------

    pub fn widget(&self, app_widget_id: i32) -> Option<&WidgetPlacement> {
        self.widgets
            .iter()
            .find(|w| w.app_widget_id == app_widget_id)
    }

    /// Is this rectangle inside the grid on an existing page and free
    /// of cell placements and other widgets? `ignore` excludes one
    /// widget (itself, when moving/resizing). A zero span or a
    /// missing page is simply not free.
    pub fn rect_free(
        &self,
        page: usize,
        col: u8,
        row: u8,
        span_cols: u8,
        span_rows: u8,
        ignore: Option<i32>,
    ) -> bool {
        rect_free_in(
            &self.pages,
            &self.widgets,
            self.grid,
            page,
            col,
            row,
            span_cols,
            span_rows,
            ignore,
        )
    }

    fn check_widget_rect(
        &self,
        page: usize,
        col: u8,
        row: u8,
        span_cols: u8,
        span_rows: u8,
        ignore: Option<i32>,
    ) -> Result<(), LayoutError> {
        if page >= self.pages.len() {
            return Err(LayoutError::NoSuchPage(page));
        }
        if span_cols == 0 || span_rows == 0 {
            return Err(LayoutError::InvalidWidget(format!(
                "span {span_cols}x{span_rows}"
            )));
        }
        if col as u16 + span_cols as u16 > self.grid.cols as u16
            || row as u16 + span_rows as u16 > self.grid.rows as u16
        {
            return Err(LayoutError::WidgetOutOfBounds {
                page,
                col,
                row,
                span_cols,
                span_rows,
            });
        }
        if !self.rect_free(page, col, row, span_cols, span_rows, ignore) {
            return Err(LayoutError::WidgetOverlap {
                page,
                col,
                row,
                span_cols,
                span_rows,
            });
        }
        Ok(())
    }

    pub fn place_widget(&mut self, widget: WidgetPlacement) -> Result<(), LayoutError> {
        widget.validate()?;
        if self.widget(widget.app_widget_id).is_some() {
            return Err(LayoutError::DuplicateWidget(widget.app_widget_id));
        }
        self.check_widget_rect(
            widget.page,
            widget.col,
            widget.row,
            widget.span_cols,
            widget.span_rows,
            None,
        )?;
        self.widgets.push(widget);
        Ok(())
    }

    /// Remove a widget from the layout. Deleting the host id with the
    /// platform (`AppWidgetHost.deleteAppWidgetId`) is the caller's
    /// job; the removed placement is returned so it can do so.
    pub fn remove_widget(&mut self, app_widget_id: i32) -> Option<WidgetPlacement> {
        let index = self
            .widgets
            .iter()
            .position(|w| w.app_widget_id == app_widget_id)?;
        Some(self.widgets.remove(index))
    }

    pub fn move_widget(
        &mut self,
        app_widget_id: i32,
        page: usize,
        col: u8,
        row: u8,
    ) -> Result<(), LayoutError> {
        let (span_cols, span_rows) = {
            let widget = self
                .widget(app_widget_id)
                .ok_or(LayoutError::NoSuchWidget(app_widget_id))?;
            (widget.span_cols, widget.span_rows)
        };
        self.check_widget_rect(page, col, row, span_cols, span_rows, Some(app_widget_id))?;
        let widget = self
            .widgets
            .iter_mut()
            .find(|w| w.app_widget_id == app_widget_id)
            .unwrap();
        widget.page = page;
        widget.col = col;
        widget.row = row;
        Ok(())
    }

    pub fn resize_widget(
        &mut self,
        app_widget_id: i32,
        span_cols: u8,
        span_rows: u8,
    ) -> Result<(), LayoutError> {
        let (page, col, row) = {
            let widget = self
                .widget(app_widget_id)
                .ok_or(LayoutError::NoSuchWidget(app_widget_id))?;
            (widget.page, widget.col, widget.row)
        };
        self.check_widget_rect(page, col, row, span_cols, span_rows, Some(app_widget_id))?;
        let widget = self
            .widgets
            .iter_mut()
            .find(|w| w.app_widget_id == app_widget_id)
            .unwrap();
        widget.span_cols = span_cols;
        widget.span_rows = span_rows;
        Ok(())
    }

    /// First position (reading order: row by row) on `page` where a
    /// `span_cols` x `span_rows` widget fits, if any.
    pub fn first_free_rect(&self, page: usize, span_cols: u8, span_rows: u8) -> Option<(u8, u8)> {
        if page >= self.pages.len() || span_cols == 0 || span_rows == 0 {
            return None;
        }
        for row in 0..self.grid.rows {
            for col in 0..self.grid.cols {
                if self.rect_free(page, col, row, span_cols, span_rows, None) {
                    return Some((col, row));
                }
            }
        }
        None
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

    /// Remove an empty page. A page holding widgets is not empty:
    /// removal is refused rather than silently dropping the widgets
    /// (their host ids would leak). Widgets on later pages shift
    /// down with their pages.
    pub fn remove_page(&mut self, page: usize) -> Result<(), LayoutError> {
        if page >= self.pages.len() {
            return Err(LayoutError::NoSuchPage(page));
        }
        if self.pages.len() == 1 {
            return Err(LayoutError::LastPage);
        }
        if !self.pages[page].cells.is_empty() || self.widgets.iter().any(|w| w.page == page) {
            return Err(LayoutError::PageNotEmpty(page));
        }
        self.pages.remove(page);
        for widget in &mut self.widgets {
            if widget.page > page {
                widget.page -= 1;
            }
        }
        Ok(())
    }

    pub fn first_free_cell(&self, page: usize) -> Option<(u8, u8)> {
        let page_cells = self.pages.get(page)?;
        for row in 0..self.grid.rows {
            for col in 0..self.grid.cols {
                if !page_cells.cells.contains_key(&(col, row))
                    && self.widget_at(page, col, row).is_none()
                {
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

    /// Is this app represented on home/dock — as an app placement, a
    /// folder item, or the owner of a pinned shortcut?
    pub fn contains_app(&self, app: &AppId) -> bool {
        let in_cells = self
            .pages
            .iter()
            .flat_map(|p| p.cells.values())
            .chain(self.dock.iter().flatten())
            .any(|p| match p {
                Placement::App(a) => a == app,
                Placement::Shortcut(s) => &s.app == app,
                Placement::Folder(_) => false,
            });
        in_cells || self.folders.values().any(|f| f.items.contains(app))
    }

    pub fn contains_shortcut(&self, app: &AppId, shortcut_id: &str) -> bool {
        self.pages
            .iter()
            .flat_map(|p| p.cells.values())
            .chain(self.dock.iter().flatten())
            .any(|p| {
                matches!(p, Placement::Shortcut(s)
                    if &s.app == app && s.shortcut_id == shortcut_id)
            })
    }

    /// Change grid geometry. Home placements reflow in reading order
    /// (page by page), spilling onto extra pages if the new grid is
    /// smaller. A dock shrink that would drop occupied slots is
    /// refused rather than losing items silently.
    ///
    /// Widgets reflow too, honestly rather than being dropped: they
    /// are placed first (in page/reading order) at the first free
    /// rectangle that fits their span, spilling onto extra pages,
    /// and cell placements then fill the remaining free cells in
    /// reading order. Positions therefore change across a resize —
    /// as they already did for cells — but nothing is lost. If a
    /// widget's span cannot fit the new grid at all, the whole
    /// resize is refused ([`LayoutError::WidgetTooLargeForGrid`])
    /// and the layout is left untouched.
    pub fn resize_grid(&mut self, new_grid: GridSpec) -> Result<(), LayoutError> {
        new_grid.validate()?;
        if (new_grid.dock_slots as usize) < self.dock.len()
            && self.dock[new_grid.dock_slots as usize..]
                .iter()
                .any(|s| s.is_some())
        {
            return Err(LayoutError::DockWouldLoseItems);
        }
        for widget in &self.widgets {
            if widget.span_cols > new_grid.cols || widget.span_rows > new_grid.rows {
                return Err(LayoutError::WidgetTooLargeForGrid(widget.app_widget_id));
            }
        }
        // Reflow into a candidate, commit only on success.
        let mut pages: Vec<Page> = vec![Page::default()];
        let mut widgets: Vec<WidgetPlacement> = Vec::with_capacity(self.widgets.len());
        let mut ordered_widgets = self.widgets.clone();
        ordered_widgets.sort_by_key(|w| (w.page, w.row, w.col, w.app_widget_id));
        for mut widget in ordered_widgets {
            let (page, col, row) = loop {
                let mut found = None;
                for page in 0..pages.len() {
                    for row in 0..new_grid.rows {
                        for col in 0..new_grid.cols {
                            if rect_free_in(
                                &pages,
                                &widgets,
                                new_grid,
                                page,
                                col,
                                row,
                                widget.span_cols,
                                widget.span_rows,
                                None,
                            ) {
                                found = Some((page, col, row));
                                break;
                            }
                        }
                        if found.is_some() {
                            break;
                        }
                    }
                    if found.is_some() {
                        break;
                    }
                }
                match found {
                    Some(position) => break position,
                    // Span fits the grid (checked above), so a fresh
                    // page always accepts this widget.
                    None => pages.push(Page::default()),
                }
            };
            widget.page = page;
            widget.col = col;
            widget.row = row;
            widgets.push(widget);
        }
        let mut ordered: Vec<Placement> = Vec::new();
        for page in &self.pages {
            let mut cells: Vec<(&(u8, u8), &Placement)> = page.cells.iter().collect();
            cells.sort_by_key(|((col, row), _)| (*row, *col));
            ordered.extend(cells.into_iter().map(|(_, p)| p.clone()));
        }
        for placement in ordered {
            let (page, col, row) = loop {
                let mut found = None;
                for (page, page_cells) in pages.iter().enumerate() {
                    for row in 0..new_grid.rows {
                        for col in 0..new_grid.cols {
                            if !page_cells.cells.contains_key(&(col, row))
                                && !widgets.iter().any(|w| w.covers(page, col, row))
                            {
                                found = Some((page, col, row));
                                break;
                            }
                        }
                        if found.is_some() {
                            break;
                        }
                    }
                    if found.is_some() {
                        break;
                    }
                }
                match found {
                    Some(position) => break position,
                    None => pages.push(Page::default()),
                }
            };
            pages[page].cells.insert((col, row), placement);
        }
        self.pages = pages;
        self.widgets = widgets;
        self.dock.resize(new_grid.dock_slots as usize, None);
        self.grid = new_grid;
        Ok(())
    }

    /// Remove placements/folder items for apps that are confirmed gone.
    /// Pinned shortcuts go with their owning app. Widgets are NOT
    /// pruned here: a widget provider need not be a launchable
    /// activity, so absence from `installed` proves nothing about it;
    /// the caller removes widgets explicitly on a confirmed provider
    /// uninstall (and [`Layout::prune_profile`] removes a deleted
    /// profile's widgets).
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
                Placement::Shortcut(s) => installed.contains(&s.app),
            });
            report.placements_removed += before - page.cells.len();
        }
        for slot in &mut self.dock {
            let gone = match slot {
                Some(Placement::App(app)) => !installed.contains(app),
                Some(Placement::Shortcut(s)) => !installed.contains(&s.app),
                _ => false,
            };
            if gone {
                *slot = None;
                report.placements_removed += 1;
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

    /// Remove everything belonging to a deleted profile: its app and
    /// shortcut placements, its folder items, and its widgets (a
    /// widget whose profile is gone can never re-bind).
    pub fn prune_profile(&mut self, profile: ProfileId) -> PruneReport {
        // Everything not in `profile` counts as installed.
        let mut installed = HashSet::new();
        let mut keep = |app: &AppId| {
            if app.profile != profile {
                installed.insert(app.clone());
            }
        };
        for page in &self.pages {
            for p in page.cells.values() {
                match p {
                    Placement::App(app) => keep(app),
                    Placement::Shortcut(s) => keep(&s.app),
                    Placement::Folder(_) => {}
                }
            }
        }
        for slot in self.dock.iter().flatten() {
            match slot {
                Placement::App(app) => keep(app),
                Placement::Shortcut(s) => keep(&s.app),
                Placement::Folder(_) => {}
            }
        }
        for folder in self.folders.values() {
            for item in &folder.items {
                keep(item);
            }
        }
        let mut report = self.prune_missing(&installed);
        let before = self.widgets.len();
        self.widgets.retain(|w| w.profile != profile);
        report.widgets_removed += before - self.widgets.len();
        report
    }
}

/// Rectangle-freedom check over explicit pages/widgets/grid, so grid
/// resize can reflow into a candidate layout before committing it.
#[allow(clippy::too_many_arguments)]
fn rect_free_in(
    pages: &[Page],
    widgets: &[WidgetPlacement],
    grid: GridSpec,
    page: usize,
    col: u8,
    row: u8,
    span_cols: u8,
    span_rows: u8,
    ignore: Option<i32>,
) -> bool {
    if span_cols == 0 || span_rows == 0 {
        return false;
    }
    let Some(page_cells) = pages.get(page) else {
        return false;
    };
    if col as u16 + span_cols as u16 > grid.cols as u16
        || row as u16 + span_rows as u16 > grid.rows as u16
    {
        return false;
    }
    for r in row as u16..row as u16 + span_rows as u16 {
        for c in col as u16..col as u16 + span_cols as u16 {
            if page_cells.cells.contains_key(&(c as u8, r as u8)) {
                return false;
            }
        }
    }
    !widgets.iter().any(|w| {
        Some(w.app_widget_id) != ignore && w.overlaps(page, col, row, span_cols, span_rows)
    })
}

fn clean_folder_name(name: &str) -> Result<String, LayoutError> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 64 || name.chars().any(|c| c.is_control()) {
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

/// User settings that travel with the layout file. Deliberately
/// small; every field must have a UI and a persistence story.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub drawer_sort: DrawerSort,
    pub show_home_labels: bool,
    pub show_drawer_labels: bool,
    pub icon_shape: IconShape,
    pub themed_icons: bool,
    /// Notification badges on icons. Default off: badges need
    /// notification-listener access, which is opt-in only.
    pub badges_enabled: bool,
    /// Show the count on a badge, not just a dot. Only meaningful
    /// when `badges_enabled`.
    pub badge_numbers: bool,
    /// Package name of the selected icon pack, if any.
    pub icon_pack: Option<String>,
    /// Per-app icon overrides: app -> drawable name in the selected
    /// icon pack. Wins over the pack's appfilter mapping.
    pub icon_overrides: BTreeMap<AppId, String>,
    /// Show a visible options (⋯) button on each cell. TalkBack has
    /// no long-click mapping in accesskit_android, so this is the
    /// screen-reader path to long-press menus (audit G2). Default off.
    pub show_options_buttons: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            drawer_sort: DrawerSort::Alphabetical,
            show_home_labels: true,
            show_drawer_labels: true,
            icon_shape: IconShape::Circle,
            themed_icons: false,
            badges_enabled: false,
            badge_numbers: true,
            icon_pack: None,
            icon_overrides: BTreeMap::new(),
            show_options_buttons: false,
        }
    }
}

impl Settings {
    /// Field-level validity for the string-bearing settings. The
    /// decoder enforces the same caps; export encoding validates
    /// before writing so a corrupt in-memory state is never exported
    /// as if it were a good backup. Returns a human-readable reason.
    pub fn validate(&self) -> Result<(), String> {
        if let Some(pack) = &self.icon_pack {
            if pack.is_empty()
                || pack.len() > 255
                || pack.contains('/')
                || pack.chars().any(|c| c.is_control() || c.is_whitespace())
            {
                return Err("icon_pack".into());
            }
        }
        if self.icon_overrides.len() > 1024 {
            return Err("too many icon overrides".into());
        }
        for (app, drawable) in &self.icon_overrides {
            app.validate().map_err(|e| e.to_string())?;
            if drawable.is_empty()
                || drawable.len() > 256
                || drawable.chars().any(|c| c.is_control())
            {
                return Err("icon_override.drawable".into());
            }
        }
        Ok(())
    }
}

/// One drawer/search entry as enumerated from the platform layer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppEntry {
    pub app: AppId,
    pub label: String,
    /// Extra searchable names. User aliases live in
    /// `search::AliasStore`; the shell copies them in here (see
    /// `AliasStore::apply_to_entries`) before building the index.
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

    fn widget(
        id: i32,
        page: usize,
        col: u8,
        row: u8,
        span_cols: u8,
        span_rows: u8,
    ) -> WidgetPlacement {
        WidgetPlacement {
            app_widget_id: id,
            provider_package: "com.example.clock".into(),
            provider_class: "com.example.clock.ClockWidget".into(),
            profile: ProfileId::PERSONAL,
            page,
            col,
            row,
            span_cols,
            span_rows,
        }
    }

    fn shortcut(pkg: &str, shortcut_id: &str) -> ShortcutPlacement {
        ShortcutPlacement {
            app: app(pkg),
            shortcut_id: shortcut_id.into(),
            label: "Compose".into(),
        }
    }

    #[test]
    fn widget_place_move_resize_remove_and_overlap_rules() {
        let mut l = Layout::new(GridSpec::default()).unwrap(); // 4x5
        l.place_app(home(0, 0, 0), app("a.a")).unwrap();
        // Over the app cell: refused.
        assert!(matches!(
            l.place_widget(widget(1, 0, 0, 0, 2, 2)),
            Err(LayoutError::WidgetOverlap { .. })
        ));
        // Out of bounds / zero span / missing page / bad provider.
        assert!(matches!(
            l.place_widget(widget(1, 0, 3, 0, 2, 2)),
            Err(LayoutError::WidgetOutOfBounds { .. })
        ));
        assert!(matches!(
            l.place_widget(widget(1, 0, 1, 0, 0, 2)),
            Err(LayoutError::InvalidWidget(_))
        ));
        assert_eq!(
            l.place_widget(widget(1, 7, 0, 0, 2, 2)),
            Err(LayoutError::NoSuchPage(7))
        );
        let mut bad = widget(1, 0, 1, 0, 2, 2);
        bad.provider_package = String::new();
        assert!(matches!(
            l.place_widget(bad),
            Err(LayoutError::InvalidWidget(_))
        ));

        l.place_widget(widget(1, 0, 1, 0, 2, 2)).unwrap();
        assert_eq!(
            l.place_widget(widget(1, 0, 0, 3, 1, 1)),
            Err(LayoutError::DuplicateWidget(1))
        );
        // Cells under the widget refuse placements, moves and drops.
        assert_eq!(
            l.place_app(home(0, 2, 1), app("b.b")),
            Err(LayoutError::CellCoveredByWidget(home(0, 2, 1)))
        );
        assert_eq!(
            l.move_placement(home(0, 0, 0), home(0, 1, 1)),
            Err(LayoutError::CellCoveredByWidget(home(0, 1, 1)))
        );
        assert!(!l.rect_free(0, 1, 0, 2, 2, None));
        assert!(l.rect_free(0, 1, 0, 2, 2, Some(1))); // itself ignored... but (0,0) app is outside
        assert_eq!(l.first_free_rect(0, 2, 2), Some((0, 2)));
        assert_eq!(l.first_free_cell(0), Some((3, 0)));

        // Move onto itself is fine; onto the app is not.
        l.move_widget(1, 0, 1, 0).unwrap();
        assert!(l.move_widget(1, 0, 0, 0).is_err());
        l.move_widget(1, 0, 0, 2).unwrap();
        assert_eq!(l.widget(1).unwrap().row, 2);
        // Resize past the edge refused; resize over an app refused.
        assert!(matches!(
            l.resize_widget(1, 4, 4),
            Err(LayoutError::WidgetOutOfBounds { .. })
        ));
        l.place_app(home(0, 3, 3), app("c.c")).unwrap();
        assert!(matches!(
            l.resize_widget(1, 4, 2),
            Err(LayoutError::WidgetOverlap { .. })
        ));
        l.remove_at(home(0, 3, 3)).unwrap();
        l.resize_widget(1, 4, 2).unwrap();
        assert_eq!(l.widget(1).unwrap().span_cols, 4);
        assert_eq!(
            l.move_widget(99, 0, 0, 0),
            Err(LayoutError::NoSuchWidget(99))
        );
        assert_eq!(
            l.resize_widget(99, 1, 1),
            Err(LayoutError::NoSuchWidget(99))
        );
        l.validate().unwrap();

        let removed = l.remove_widget(1).unwrap();
        assert_eq!(removed.app_widget_id, 1);
        assert_eq!(l.remove_widget(1), None);
        l.place_app(home(0, 1, 1), app("b.b")).unwrap();
        l.validate().unwrap();
    }

    #[test]
    fn validate_rejects_hand_built_widget_overlaps() {
        let mut l = Layout::new(GridSpec::default()).unwrap();
        l.widgets.push(widget(1, 0, 0, 0, 2, 2));
        l.widgets.push(widget(2, 0, 1, 1, 2, 2));
        assert!(matches!(
            l.validate(),
            Err(LayoutError::WidgetOverlap { .. })
        ));
        l.widgets[1] = widget(1, 0, 2, 2, 1, 1); // duplicate id
        assert_eq!(l.validate(), Err(LayoutError::DuplicateWidget(1)));
        l.widgets[1] = widget(2, 0, 2, 2, 1, 1);
        l.pages[0].cells.insert((0, 1), Placement::App(app("a.a")));
        assert!(matches!(
            l.validate(),
            Err(LayoutError::WidgetOverlap { .. })
        ));
    }

    #[test]
    fn remove_page_refuses_widget_page_and_shifts_later_widgets() {
        let mut l = Layout::new(GridSpec::default()).unwrap();
        l.add_page();
        l.add_page();
        l.place_widget(widget(1, 2, 0, 0, 2, 1)).unwrap();
        assert_eq!(l.remove_page(2), Err(LayoutError::PageNotEmpty(2)));
        l.remove_page(0).unwrap();
        assert_eq!(l.widget(1).unwrap().page, 1);
        l.validate().unwrap();
    }

    #[test]
    fn resize_grid_reflows_widgets_and_refuses_oversize_span() {
        let mut l = Layout::new(GridSpec {
            cols: 4,
            rows: 5,
            dock_slots: 4,
        })
        .unwrap();
        l.place_widget(widget(1, 0, 0, 0, 3, 2)).unwrap();
        l.place_app(home(0, 3, 0), app("a.a")).unwrap();
        l.place_app(home(0, 0, 2), app("b.b")).unwrap();
        // Span 3 cannot fit 2 cols: refused, layout untouched.
        let before = l.clone();
        assert_eq!(
            l.resize_grid(GridSpec {
                cols: 2,
                rows: 5,
                dock_slots: 4
            }),
            Err(LayoutError::WidgetTooLargeForGrid(1))
        );
        assert_eq!(l, before);
        // 3x2 grid: widget takes rows 0-1, apps reflow below it.
        l.resize_grid(GridSpec {
            cols: 3,
            rows: 2,
            dock_slots: 4,
        })
        .unwrap();
        assert_eq!(l.widgets.len(), 1);
        assert!(l.contains_app(&app("a.a")) && l.contains_app(&app("b.b")));
        assert_eq!(l.pages.len(), 2);
        l.validate().unwrap();
    }

    #[test]
    fn shortcut_placement_drop_refusal_and_prune() {
        let mut l = Layout::new(GridSpec::default()).unwrap();
        l.place(
            home(0, 0, 0),
            Placement::Shortcut(shortcut("a.a", "compose")),
        )
        .unwrap();
        l.place_app(home(0, 1, 0), app("b.b")).unwrap();
        l.place_app(home(0, 2, 0), app("c.c")).unwrap();
        assert!(l.contains_app(&app("a.a")));
        assert!(l.contains_shortcut(&app("a.a"), "compose"));
        // Neither direction folders; swap still works.
        assert_eq!(
            l.drop_on(home(0, 1, 0), home(0, 0, 0), "F"),
            Err(LayoutError::ShortcutNotFolderable)
        );
        assert_eq!(
            l.drop_on(home(0, 0, 0), home(0, 1, 0), "F"),
            Err(LayoutError::ShortcutNotFolderable)
        );
        let folder = l.drop_on(home(0, 2, 0), home(0, 1, 0), "F").unwrap();
        assert_eq!(
            l.drop_on(home(0, 0, 0), home(0, 1, 0), ""),
            Err(LayoutError::ShortcutNotFolderable)
        );
        assert_eq!(l.folders[&folder].items.len(), 2);
        l.move_placement(home(0, 0, 0), Loc::Dock { slot: 0 })
            .unwrap();
        // Invalid shortcut refused at placement.
        let mut bad = shortcut("d.d", "");
        bad.label = "x".into();
        assert!(matches!(
            l.place(home(0, 3, 0), Placement::Shortcut(bad)),
            Err(LayoutError::InvalidShortcut(_))
        ));
        l.validate().unwrap();
        // Prune: shortcut dies with its app; widgets are left alone
        // by prune_missing but go with their profile.
        l.place_widget(widget(5, 0, 0, 2, 2, 2)).unwrap();
        let installed: HashSet<AppId> = [app("b.b"), app("c.c")].into_iter().collect();
        let report = l.prune_missing(&installed);
        assert_eq!(report.placements_removed, 1);
        assert_eq!(report.widgets_removed, 0);
        assert!(!l.contains_shortcut(&app("a.a"), "compose"));
        let report = l.prune_profile(ProfileId::PERSONAL);
        assert_eq!(report.widgets_removed, 1);
        assert!(l.widgets.is_empty());
        l.validate().unwrap();
    }

    #[test]
    fn settings_defaults_m2() {
        let s = Settings::default();
        assert!(!s.badges_enabled);
        assert!(s.badge_numbers);
        assert_eq!(s.icon_pack, None);
        assert!(s.icon_overrides.is_empty());
    }
}
