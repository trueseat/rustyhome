//! Grouped Apps (drawer) presentation: partition, collapse, row
//! model and virtualization window maths. Pure core logic; the
//! shell supplies labels/profile titles/home placement, renders
//! the rows, and persists the collapsed set (shell prefs).
//!
//! Grouping design (owner feedback 2026-12-20: "In apps can we
//! add groups and remove close"). There is no app-category data
//! in the enumeration the shell receives, so groups derive only
//! from data already on device — home placement, profile, and
//! the label's first letter. Nothing here needs a new platform
//! query, permission, or network access.
//!
//! Browse mode (empty query) is a *partition*: every app appears
//! in exactly one group, so cells never duplicate (duplicate
//! cells would also collide on element identity in the shell).
//! Group order:
//!
//! 1. `On home screen` — apps placed directly on a home page or
//!    the dock, plus apps inside a placed folder. Shortcut
//!    placements do not count: the shortcut is on home, its
//!    owning app is not. This is the favourites/home-pinned
//!    group; it is first because those are the apps the user
//!    already chose to keep close.
//! 2. Alphabetical letter groups (`A`…`Z`, then any other
//!    script's letters, then `#` for digits/punctuation/empty
//!    labels) for the remaining personal-profile apps. Letters
//!    use [`normalize`], so `Źródło` groups under `Z` exactly as
//!    search folds it.
//! 3. One group per non-personal profile (`Work profile`,
//!    `Private Space`, …), alphabetical inside. Profiles are
//!    never mixed into the letter groups: the same package in
//!    two profiles is two apps, and a private/work app must not
//!    hide inside a personal letter. (Home-placed profile apps
//!    sit in group 1 with their `· work`/`· private` label
//!    suffix; a locked profile is never enumerated, so it can
//!    never reach this module.)
//!
//! Within a group, input order is preserved: the shell passes
//! drawer order (alphabetical, or profile-then-alphabetical),
//! so every group reads alphabetically without re-sorting here.
//!
//! Search mode (non-empty query) deliberately does *not* group:
//! hits stay in the index's relevance order across apps,
//! shortcuts and folders, and the collapsed set is ignored, so
//! a match inside a collapsed browse group still shows. Group
//! headers in search would either reorder relevance or push the
//! top hit down a header row; the section summary above the
//! list already names the apps/shortcuts/folders breakdown.
//!
//! Rows: a group contributes one header row plus, while
//! expanded, its items chunked into grid rows of `cols` cells.
//! Headers and cell rows have different heights, so the window
//! maths ([`apps_window`]) works on per-row heights with prefix
//! sums instead of the old uniform `total / cols * row_h`. The
//! shell-owned offset and manual paint shift from 0.9.0 are
//! unchanged in shape: [`AppsWindow::shift_y`] is the distance
//! from the window's first row to the exact scroll top, always
//! `<= 0`, and no spacer participates in layout.

use crate::model::ProfileId;
use crate::search::{normalize, SearchTarget};
use std::collections::BTreeSet;

/// Stable identity of one browse group. Also the persisted form
/// in shell prefs (see [`AppsGroupKey::id`] /
/// [`AppsGroupKey::parse_id`]); search has no groups, so there
/// is no search key to persist.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AppsGroupKey {
    /// Apps on a home page / dock / placed folder.
    Home,
    /// Personal-profile apps by first normalized label letter.
    /// `'#'` is the digits/punctuation/empty bucket.
    Letter(char),
    /// One non-personal profile.
    Profile(ProfileId),
    /// Usage bucket: 0 today, 1 this week, 2 this month,
    /// 3 later/never (rolling windows, see `usage_bucket`).
    Usage(u8),
    /// Install-date list; true = newest first.
    Install(bool),
}

/// Apps display mode (owner feedback 2026-12-20): one button
/// cycles alphabetical groups -> usage groups -> install date
/// newest -> install date oldest. Switching is a pure
/// re-presentation of already-enumerated entries: no platform
/// query, no icon reload, so it is immediate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AppsDisplayMode {
    #[default]
    Alphabetical,
    Usage,
    InstallNewest,
    InstallOldest,
}

impl AppsDisplayMode {
    pub fn next(self) -> AppsDisplayMode {
        match self {
            AppsDisplayMode::Alphabetical => AppsDisplayMode::Usage,
            AppsDisplayMode::Usage => AppsDisplayMode::InstallNewest,
            AppsDisplayMode::InstallNewest => AppsDisplayMode::InstallOldest,
            AppsDisplayMode::InstallOldest => AppsDisplayMode::Alphabetical,
        }
    }
    pub fn id(self) -> &'static str {
        match self {
            AppsDisplayMode::Alphabetical => "alphabetical",
            AppsDisplayMode::Usage => "usage",
            AppsDisplayMode::InstallNewest => "install-newest",
            AppsDisplayMode::InstallOldest => "install-oldest",
        }
    }
    pub fn parse_id(id: &str) -> Option<AppsDisplayMode> {
        match id {
            "alphabetical" => Some(AppsDisplayMode::Alphabetical),
            "usage" => Some(AppsDisplayMode::Usage),
            "install-newest" => Some(AppsDisplayMode::InstallNewest),
            "install-oldest" => Some(AppsDisplayMode::InstallOldest),
            _ => None,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            AppsDisplayMode::Alphabetical => "Alphabetical",
            AppsDisplayMode::Usage => "By usage",
            AppsDisplayMode::InstallNewest => "Install date, newest first",
            AppsDisplayMode::InstallOldest => "Install date, oldest first",
        }
    }
    /// Short glyph for the mode button.
    pub fn glyph(self) -> &'static str {
        match self {
            AppsDisplayMode::Alphabetical => "A\u{2013}Z",
            AppsDisplayMode::Usage => "\u{25f7}",
            AppsDisplayMode::InstallNewest => "\u{2193}",
            AppsDisplayMode::InstallOldest => "\u{2191}",
        }
    }
}

impl AppsGroupKey {
    /// Persisted id: `home`, `letter-<hex scalar>`, or
    /// `profile-<id>`. Hex for the letter keeps the prefs file
    /// ASCII for any script and avoids separator collisions.
    pub fn id(&self) -> String {
        match self {
            AppsGroupKey::Home => "home".to_string(),
            AppsGroupKey::Letter(letter) => format!("letter-{:x}", *letter as u32),
            AppsGroupKey::Profile(profile) => format!("profile-{}", profile.0),
            AppsGroupKey::Usage(bucket) => format!("usage-{bucket}"),
            AppsGroupKey::Install(newest) => {
                if *newest {
                    "install-newest".into()
                } else {
                    "install-oldest".into()
                }
            }
        }
    }

    /// Parse a persisted id. Anything malformed, a negative
    /// profile, or a non-scalar letter is rejected (`None`) so a
    /// corrupt/hostile prefs file degrades to "expanded", never
    /// to a phantom group.
    pub fn parse_id(id: &str) -> Option<AppsGroupKey> {
        if id == "home" {
            return Some(AppsGroupKey::Home);
        }
        if let Some(hex) = id.strip_prefix("letter-") {
            let scalar = u32::from_str_radix(hex, 16).ok()?;
            let letter = char::from_u32(scalar)?;
            // Only buckets `letter_bucket` can produce: a
            // non-uppercase alphabetic (normalize lowercases;
            // caseless scripts like CJK are neither case) or
            // '#'. Anything else is a stale/foreign id, not a
            // group we can render.
            if letter == '#' || (letter.is_alphabetic() && !letter.is_uppercase()) {
                return Some(AppsGroupKey::Letter(letter));
            }
            return None;
        }
        if id == "install-newest" {
            return Some(AppsGroupKey::Install(true));
        }
        if id == "install-oldest" {
            return Some(AppsGroupKey::Install(false));
        }
        if let Some(raw) = id.strip_prefix("usage-") {
            let bucket: u8 = raw.parse().ok()?;
            if bucket <= 3 {
                return Some(AppsGroupKey::Usage(bucket));
            }
            return None;
        }
        if let Some(raw) = id.strip_prefix("profile-") {
            let profile: i32 = raw.parse().ok()?;
            if profile >= 0 {
                return Some(AppsGroupKey::Profile(ProfileId(profile)));
            }
        }
        None
    }
}

/// One item the shell wants presented, with everything grouping
/// needs and nothing it does not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppsGroupEntry {
    pub target: SearchTarget,
    /// Raw display label (no `· work` suffix): letter grouping
    /// and search-row identity use this.
    pub label: String,
    /// Placed on home/dock or inside a placed folder.
    pub on_home: bool,
    /// Owning profile (`PERSONAL` for folders).
    pub profile: ProfileId,
    /// `Some(title)` for a non-personal profile (`Work
    /// profile`, `Private Space`, …); `None` means personal, so
    /// the app groups by letter. The shell decides which profile
    /// is primary; core never assumes id 0 is personal here.
    pub profile_title: Option<String>,
    /// Last launched through rustyhome (epoch ms), from the
    /// local usage store; `None` = never launched via
    /// rustyhome (honestly bucketed as Later).
    pub last_launched_ms: Option<i64>,
    /// First install time (epoch ms); 0 = unknown (sorts last
    /// in both install directions).
    pub install_ms: i64,
}

/// One browse group: header identity plus its items in input
/// (drawer) order. `collapsed` hides the items from the row
/// model; the count stays on the header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppsGroup {
    pub key: AppsGroupKey,
    pub title: String,
    pub items: Vec<AppsGroupEntry>,
    pub collapsed: bool,
}

impl AppsGroup {
    pub fn count(&self) -> usize {
        self.items.len()
    }
}

/// One rendered row of the Apps list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AppsRow {
    /// Collapsible group header (browse mode only).
    Header {
        key: AppsGroupKey,
        title: String,
        count: usize,
        collapsed: bool,
    },
    /// One grid row of at most `cols` cells.
    Cells { targets: Vec<SearchTarget> },
}

impl AppsRow {
    pub fn height(&self, header_h: f32, cell_row_h: f32) -> f32 {
        match self {
            AppsRow::Header { .. } => header_h,
            AppsRow::Cells { .. } => cell_row_h,
        }
    }
}

/// What the shell renders for one Apps frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppsPresentation {
    /// Browse groups in display order; empty in search mode.
    pub groups: Vec<AppsGroup>,
    /// Header/cell rows in display order (collapsed groups
    /// contribute only their header).
    pub rows: Vec<AppsRow>,
    /// Cells actually present in `rows` (expanded browse items,
    /// or every search hit). The accessibility set size.
    pub visible_items: usize,
}

/// First-letter bucket for a label, via the same folding as
/// search. Non-alphabetic first characters (digits, symbols,
/// empty label) share the `'#'` bucket.
fn letter_bucket(label: &str) -> char {
    match normalize(label).chars().next() {
        Some(letter) if letter.is_alphabetic() => letter,
        _ => '#',
    }
}

/// Display order rank for a letter bucket: `a`–`z` first (the
/// common case reads as a plain A–Z list), then other scripts'
/// letters in scalar order, `'#'` last.
fn letter_rank(letter: char) -> (u8, char) {
    match letter {
        'a'..='z' => (0, letter),
        '#' => (2, letter),
        other => (1, other),
    }
}

/// Partition browse entries into groups (see module docs).
/// Empty groups are omitted; duplicate profile titles across
/// different profile ids are disambiguated with the id, like
/// the Settings profile list.
pub fn group_browse_apps(
    entries: Vec<AppsGroupEntry>,
    collapsed: &BTreeSet<AppsGroupKey>,
) -> Vec<AppsGroup> {
    let mut home: Vec<AppsGroupEntry> = Vec::new();
    let mut letters: Vec<(char, Vec<AppsGroupEntry>)> = Vec::new();
    let mut profiles: Vec<(ProfileId, String, Vec<AppsGroupEntry>)> = Vec::new();
    for entry in entries {
        if entry.on_home {
            home.push(entry);
        } else if let Some(title) = &entry.profile_title {
            match profiles.iter_mut().find(|(id, _, _)| *id == entry.profile) {
                Some((_, _, items)) => items.push(entry),
                None => profiles.push((entry.profile, title.clone(), vec![entry])),
            }
        } else {
            let bucket = letter_bucket(&entry.label);
            match letters.iter_mut().find(|(letter, _)| *letter == bucket) {
                Some((_, items)) => items.push(entry),
                None => letters.push((bucket, vec![entry])),
            }
        }
    }
    letters.sort_by_key(|(letter, _)| letter_rank(*letter));
    profiles.sort_by_key(|(id, _, _)| id.0);
    // Disambiguate duplicate titles (two work profiles).
    let mut title_counts: Vec<(&str, usize)> = Vec::new();
    for (_, title, _) in &profiles {
        match title_counts.iter_mut().find(|(t, _)| *t == title.as_str()) {
            Some((_, count)) => *count += 1,
            None => title_counts.push((title.as_str(), 1)),
        }
    }
    let duplicate_titles: Vec<String> = title_counts
        .into_iter()
        .filter(|(_, count)| *count > 1)
        .map(|(title, _)| title.to_string())
        .collect();

    let mut groups = Vec::new();
    if !home.is_empty() {
        groups.push(AppsGroup {
            key: AppsGroupKey::Home,
            title: "On home screen".to_string(),
            collapsed: collapsed.contains(&AppsGroupKey::Home),
            items: home,
        });
    }
    for (letter, items) in letters {
        let key = AppsGroupKey::Letter(letter);
        groups.push(AppsGroup {
            key,
            title: letter.to_uppercase().collect(),
            collapsed: collapsed.contains(&key),
            items,
        });
    }
    for (profile, title, items) in profiles {
        let key = AppsGroupKey::Profile(profile);
        let title = if duplicate_titles.contains(&title) {
            format!("{title} {}", profile.0)
        } else {
            title
        };
        groups.push(AppsGroup {
            key,
            title,
            collapsed: collapsed.contains(&key),
            items,
        });
    }
    groups
}

pub const USAGE_TITLES: [&str; 4] = ["Today", "This week", "This month", "Later"];

/// Rolling usage bucket for a last-launched time: today =
/// last 24 h, this week = last 7 days, this month = last
/// 30 days, later = older or never launched via rustyhome.
/// Rolling windows need no timezone/calendar data.
pub fn usage_bucket(last_launched_ms: Option<i64>, now_ms: i64) -> u8 {
    let Some(at) = last_launched_ms else { return 3 };
    let age = now_ms.saturating_sub(at);
    if age < 24 * 60 * 60 * 1000 {
        0
    } else if age < 7 * 24 * 60 * 60 * 1000 {
        1
    } else if age < 30 * 24 * 60 * 60 * 1000 {
        2
    } else {
        3
    }
}

/// Partition into usage groups; inside a bucket, most recently
/// launched first (never-launched keep input/alphabetical
/// order in Later).
pub fn group_usage_apps(
    entries: Vec<AppsGroupEntry>,
    now_ms: i64,
    collapsed: &BTreeSet<AppsGroupKey>,
) -> Vec<AppsGroup> {
    let mut buckets: [Vec<AppsGroupEntry>; 4] = Default::default();
    for entry in entries {
        buckets[usage_bucket(entry.last_launched_ms, now_ms) as usize].push(entry);
    }
    let mut groups = Vec::new();
    for (bucket, mut items) in buckets.into_iter().enumerate() {
        if items.is_empty() {
            continue;
        }
        items.sort_by(|a, b| {
            b.last_launched_ms
                .unwrap_or(i64::MIN)
                .cmp(&a.last_launched_ms.unwrap_or(i64::MIN))
        });
        let key = AppsGroupKey::Usage(bucket as u8);
        groups.push(AppsGroup {
            key,
            title: if bucket == 3 {
                "Later / never opened here".to_string()
            } else {
                USAGE_TITLES[bucket].to_string()
            },
            collapsed: collapsed.contains(&key),
            items,
        });
    }
    groups
}

/// Install-date order: known install times first (newest or
/// oldest per `newest`), unknown (0) always last; ties keep
/// input order.
pub fn sort_install_apps(entries: &mut [AppsGroupEntry], newest: bool) {
    entries.sort_by(|a, b| match (a.install_ms > 0, b.install_ms > 0) {
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        (true, true) if newest => b.install_ms.cmp(&a.install_ms),
        (true, true) => a.install_ms.cmp(&b.install_ms),
        (false, false) => std::cmp::Ordering::Equal,
    });
}

fn groups_to_presentation(groups: Vec<AppsGroup>, cols: usize) -> AppsPresentation {
    let mut rows = Vec::new();
    let mut visible_items = 0usize;
    for group in &groups {
        rows.push(AppsRow::Header {
            key: group.key,
            title: group.title.clone(),
            count: group.count(),
            collapsed: group.collapsed,
        });
        if !group.collapsed {
            visible_items += group.count();
            for chunk in group.items.chunks(cols) {
                rows.push(AppsRow::Cells {
                    targets: chunk.iter().map(|e| e.target.clone()).collect(),
                });
            }
        }
    }
    AppsPresentation {
        groups,
        rows,
        visible_items,
    }
}

/// Mode-aware presentation. Search is flat in every mode.
pub fn build_apps_presentation_mode(
    mut entries: Vec<AppsGroupEntry>,
    searching: bool,
    collapsed: &BTreeSet<AppsGroupKey>,
    cols: usize,
    mode: AppsDisplayMode,
    now_ms: i64,
) -> AppsPresentation {
    let cols = cols.max(1);
    if searching {
        return build_apps_presentation(entries, true, collapsed, cols);
    }
    match mode {
        AppsDisplayMode::Alphabetical => {
            groups_to_presentation(group_browse_apps(entries, collapsed), cols)
        }
        AppsDisplayMode::Usage => {
            groups_to_presentation(group_usage_apps(entries, now_ms, collapsed), cols)
        }
        AppsDisplayMode::InstallNewest | AppsDisplayMode::InstallOldest => {
            let newest = mode == AppsDisplayMode::InstallNewest;
            sort_install_apps(&mut entries, newest);
            let key = AppsGroupKey::Install(newest);
            let group = AppsGroup {
                key,
                title: if newest {
                    "Installed, newest first".to_string()
                } else {
                    "Installed, oldest first".to_string()
                },
                collapsed: collapsed.contains(&key),
                items: entries,
            };
            if group.items.is_empty() {
                AppsPresentation {
                    groups: Vec::new(),
                    rows: Vec::new(),
                    visible_items: 0,
                }
            } else {
                groups_to_presentation(vec![group], cols)
            }
        }
    }
}

/// Build the row model for one frame. `searching` selects the
/// flat relevance-ordered search rows (collapsed ignored, every
/// hit visible); otherwise entries are grouped and collapsed
/// groups contribute only their header.
pub fn build_apps_presentation(
    entries: Vec<AppsGroupEntry>,
    searching: bool,
    collapsed: &BTreeSet<AppsGroupKey>,
    cols: usize,
) -> AppsPresentation {
    let cols = cols.max(1);
    if searching {
        let visible_items = entries.len();
        let rows = entries
            .chunks(cols)
            .map(|chunk| AppsRow::Cells {
                targets: chunk.iter().map(|e| e.target.clone()).collect(),
            })
            .collect();
        return AppsPresentation {
            groups: Vec::new(),
            rows,
            visible_items,
        };
    }
    let groups = group_browse_apps(entries, collapsed);
    let mut rows = Vec::new();
    let mut visible_items = 0usize;
    for group in &groups {
        rows.push(AppsRow::Header {
            key: group.key,
            title: group.title.clone(),
            count: group.count(),
            collapsed: group.collapsed,
        });
        if !group.collapsed {
            visible_items += group.count();
            for chunk in group.items.chunks(cols) {
                rows.push(AppsRow::Cells {
                    targets: chunk.iter().map(|e| e.target.clone()).collect(),
                });
            }
        }
    }
    AppsPresentation {
        groups,
        rows,
        visible_items,
    }
}

/// Which rows to render for a scroll position: the visible rows
/// plus overscan, with the manual paint shift that replaces
/// GPUI scroll translation for Apps (no spacer in layout, so
/// nothing can flex-shrink the scrollable height away — the
/// 0.6.0–0.8.0 "apps menu is not scrolling" root cause).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct AppsWindow {
    /// First rendered row index (overscan above the viewport).
    pub start_row: usize,
    /// One past the last rendered row.
    pub end_row: usize,
    /// Exact total content height (sum of all row heights): the
    /// manual-scroll clamp's content height.
    pub content_h: f32,
    /// Paint shift for the first rendered row: `-(scroll_top -
    /// top_of_start_row)`, always `<= 0`.
    pub shift_y: f32,
}

/// Window over variable-height rows. `scroll_top` is clamped to
/// the real scrollable range, so a stale offset (query narrowed,
/// group collapsed, rotation while scrolled deep) paints the
/// last window flush with the bottom instead of blank space.
pub fn apps_window(
    row_heights: &[f32],
    scroll_top: f32,
    view_h: f32,
    overscan_rows: usize,
) -> AppsWindow {
    // Prefix sums: tops[i] is row i's top edge, tops[len] the
    // content height. Row count is small (headers + item rows),
    // so rebuilding per frame is cheaper than caching geometry
    // that collapse/search/rotation would invalidate anyway.
    let mut tops: Vec<f32> = Vec::with_capacity(row_heights.len() + 1);
    tops.push(0.0);
    for height in row_heights {
        let height = if height.is_finite() && *height > 0.0 {
            *height
        } else {
            0.0
        };
        tops.push(tops.last().copied().unwrap_or(0.0) + height);
    }
    let content_h = tops.last().copied().unwrap_or(0.0);
    if row_heights.is_empty() || content_h <= 0.0 {
        return AppsWindow {
            start_row: 0,
            end_row: 0,
            content_h: 0.0,
            shift_y: 0.0,
        };
    }
    let view_h = if view_h.is_finite() && view_h > 0.0 {
        view_h
    } else {
        0.0
    };
    let max_scroll_top = (content_h - view_h).max(0.0);
    let scroll_top = if scroll_top.is_finite() {
        scroll_top.clamp(0.0, max_scroll_top)
    } else {
        0.0
    };
    // First row whose bottom edge is below the scroll top.
    let first_visible = (0..row_heights.len())
        .find(|&i| tops[i + 1] > scroll_top)
        .unwrap_or(row_heights.len() - 1);
    // Rows whose top edge is above the viewport bottom (the
    // last one may be only partially visible).
    let viewport_bottom = scroll_top + view_h;
    let end_visible = (0..row_heights.len())
        .rfind(|&i| tops[i] < viewport_bottom)
        .map(|i| i + 1)
        .unwrap_or(first_visible + 1)
        .max(first_visible + 1);
    let start_row = first_visible.saturating_sub(overscan_rows);
    // +1 partial-row guard below the viewport, matching the
    // pre-groups uniform window (visible + 1 + overscan): the
    // buffer under a fast fling stays exactly as deep as the
    // 0.9.0 device candidate, headers or not.
    let end_row = (end_visible + 1 + overscan_rows).min(row_heights.len());
    AppsWindow {
        start_row,
        end_row,
        content_h,
        shift_y: -(scroll_top - tops[start_row]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::AppId;

    fn app(pkg: &str, profile: i32) -> AppId {
        AppId::new(pkg, format!("{pkg}.Main"), ProfileId(profile)).unwrap()
    }

    fn entry(label: &str, pkg: &str) -> AppsGroupEntry {
        AppsGroupEntry {
            target: SearchTarget::App(app(pkg, 0)),
            label: label.to_string(),
            on_home: false,
            profile: ProfileId::PERSONAL,
            profile_title: None,
            last_launched_ms: None,
            install_ms: 0,
        }
    }

    fn home_entry(label: &str, pkg: &str) -> AppsGroupEntry {
        AppsGroupEntry {
            on_home: true,
            ..entry(label, pkg)
        }
    }

    fn profile_entry(label: &str, pkg: &str, profile: i32, title: &str) -> AppsGroupEntry {
        AppsGroupEntry {
            target: SearchTarget::App(app(pkg, profile)),
            label: label.to_string(),
            on_home: false,
            profile: ProfileId(profile),
            profile_title: Some(title.to_string()),
            last_launched_ms: None,
            install_ms: 0,
        }
    }

    fn titles(groups: &[AppsGroup]) -> Vec<&str> {
        groups.iter().map(|g| g.title.as_str()).collect()
    }

    fn labels(group: &AppsGroup) -> Vec<&str> {
        group.items.iter().map(|e| e.label.as_str()).collect()
    }

    #[test]
    fn browse_partitions_home_letters_profiles_without_duplicates() {
        // Drawer order (alphabetical, profiles mixed) in.
        let entries = vec![
            profile_entry("Aardvark Work", "a.work", 10, "Work profile"),
            entry("Bank", "b.bank"),
            home_entry("Calendar", "c.cal"),
            entry("Chat", "c.chat"),
            profile_entry("Mail", "m.mail", 10, "Work profile"),
            entry("Notes", "n.notes"),
            home_entry("Photos", "p.photos"),
            profile_entry("Vault", "v.vault", 12, "Private Space"),
            entry("Źródło", "z.zrodlo"),
        ];
        let total = entries.len();
        let groups = group_browse_apps(entries, &BTreeSet::new());
        assert_eq!(
            titles(&groups),
            [
                "On home screen",
                "B",
                "C",
                "N",
                "Z",
                "Work profile",
                "Private Space"
            ]
        );
        assert_eq!(labels(&groups[0]), ["Calendar", "Photos"]);
        assert_eq!(labels(&groups[2]), ["Chat"]);
        // Work apps keep drawer (alphabetical) order inside.
        assert_eq!(labels(&groups[5]), ["Aardvark Work", "Mail"]);
        // Partition: every app exactly once.
        let grouped: usize = groups.iter().map(AppsGroup::count).sum();
        assert_eq!(grouped, total);
        let mut seen: Vec<String> = groups
            .iter()
            .flat_map(|g| g.items.iter())
            .map(|e| format!("{:?}", e.target))
            .collect();
        seen.sort();
        seen.dedup();
        assert_eq!(seen.len(), total, "no app in two groups");
    }

    #[test]
    fn home_group_wins_over_letter_and_profile() {
        let mut work_home = profile_entry("Work Mail", "m.work", 10, "Work profile");
        work_home.on_home = true;
        let groups =
            group_browse_apps(vec![work_home, entry("Alpha", "a.alpha")], &BTreeSet::new());
        assert_eq!(titles(&groups), ["On home screen", "A"]);
        assert_eq!(labels(&groups[0]), ["Work Mail"]);
    }

    #[test]
    fn letter_buckets_fold_diacritics_and_bucket_non_letters() {
        assert_eq!(letter_bucket("Źródło Życia"), 'z');
        assert_eq!(letter_bucket("Łódź"), 'l');
        assert_eq!(letter_bucket("Éclair"), 'e');
        assert_eq!(letter_bucket("2048"), '#');
        // Leading punctuation folds away like search, so the
        // first letter still buckets the app.
        assert_eq!(letter_bucket("!Chat"), 'c');
        assert_eq!(letter_bucket("!!!"), '#');
        assert_eq!(letter_bucket(""), '#');
        // Other scripts keep their own letter, after A-Z, before #.
        let groups = group_browse_apps(
            vec![
                entry("2048", "g.2048"),
                entry("Почта", "r.mail"),
                entry("Alpha", "a.alpha"),
            ],
            &BTreeSet::new(),
        );
        assert_eq!(titles(&groups), ["A", "П", "#"]);
    }

    #[test]
    fn duplicate_profile_titles_are_disambiguated() {
        let groups = group_browse_apps(
            vec![
                profile_entry("Mail", "m.one", 10, "Work profile"),
                profile_entry("Mail", "m.two", 11, "Work profile"),
                profile_entry("Vault", "v.vault", 12, "Private Space"),
            ],
            &BTreeSet::new(),
        );
        assert_eq!(
            titles(&groups),
            ["Work profile 10", "Work profile 11", "Private Space"]
        );
    }

    #[test]
    fn collapsed_group_contributes_header_only() {
        let entries: Vec<AppsGroupEntry> = (0..6)
            .map(|i| entry(&format!("App{i}"), &format!("a.app{i}")))
            .chain([entry("Bank", "b.bank")])
            .collect();
        let collapsed: BTreeSet<AppsGroupKey> = [AppsGroupKey::Letter('a')].into_iter().collect();
        let presentation = build_apps_presentation(entries.clone(), false, &collapsed, 4);
        assert_eq!(presentation.groups.len(), 2);
        assert!(presentation.groups[0].collapsed);
        assert_eq!(presentation.groups[0].count(), 6, "count stays on header");
        // Rows: header A (no cells), header B, one B cell row.
        assert_eq!(presentation.rows.len(), 3);
        assert_eq!(
            presentation.rows[0],
            AppsRow::Header {
                key: AppsGroupKey::Letter('a'),
                title: "A".to_string(),
                count: 6,
                collapsed: true,
            }
        );
        assert_eq!(presentation.visible_items, 1);
        // Expanding restores both A cell rows (4 + 2).
        let expanded = build_apps_presentation(entries, false, &BTreeSet::new(), 4);
        assert_eq!(expanded.rows.len(), 5);
        assert_eq!(expanded.visible_items, 7);
    }

    #[test]
    fn search_ignores_collapsed_and_keeps_relevance_order() {
        // Every entry's browse group is collapsed; search must
        // still show all of them, in input (relevance) order,
        // with no headers — including shortcut/folder hits.
        let mut entries = vec![
            entry("Gmail", "g.gmail"),
            AppsGroupEntry {
                target: SearchTarget::Shortcut {
                    app: app("g.gmail", 0),
                    shortcut_id: "compose".to_string(),
                    label: "Compose".to_string(),
                },
                label: "Compose".to_string(),
                on_home: false,
                profile: ProfileId::PERSONAL,
                profile_title: None,
                last_launched_ms: None,
                install_ms: 0,
            },
            AppsGroupEntry {
                target: SearchTarget::Folder {
                    id: crate::model::FolderId(3),
                    name: "Games".to_string(),
                },
                label: "Games".to_string(),
                on_home: false,
                profile: ProfileId::PERSONAL,
                profile_title: None,
                last_launched_ms: None,
                install_ms: 0,
            },
        ];
        entries[0].on_home = true;
        let collapsed: BTreeSet<AppsGroupKey> = [
            AppsGroupKey::Home,
            AppsGroupKey::Letter('g'),
            AppsGroupKey::Letter('c'),
        ]
        .into_iter()
        .collect();
        let presentation = build_apps_presentation(entries, true, &collapsed, 2);
        assert!(presentation.groups.is_empty());
        assert_eq!(presentation.visible_items, 3);
        assert_eq!(presentation.rows.len(), 2, "2 + 1 cells, no headers");
        match &presentation.rows[0] {
            AppsRow::Cells { targets } => {
                assert!(matches!(targets[0], SearchTarget::App(_)));
                assert!(matches!(targets[1], SearchTarget::Shortcut { .. }));
            }
            other => panic!("search rows are cells only, got {other:?}"),
        }
    }

    #[test]
    fn group_key_ids_round_trip_and_reject_garbage() {
        for key in [
            AppsGroupKey::Home,
            AppsGroupKey::Letter('a'),
            AppsGroupKey::Letter('#'),
            AppsGroupKey::Letter('п'),
            AppsGroupKey::Letter('漢'),
            AppsGroupKey::Profile(ProfileId(10)),
        ] {
            assert_eq!(AppsGroupKey::parse_id(&key.id()), Some(key), "{key:?}");
        }
        for bad in [
            "",
            "home2",
            "letter-",
            "letter-zz",
            "letter-41",     // 'A': buckets are lowercase
            "letter-110000", // past the last scalar
            "letter-d800",   // surrogate
            "profile-",
            "profile--1",
            "profile-x",
            "search-apps",
        ] {
            assert_eq!(AppsGroupKey::parse_id(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn usage_buckets_and_install_sort_and_mode_cycle() {
        let now = 100 * 24 * 60 * 60 * 1000i64;
        let day = 24 * 60 * 60 * 1000i64;
        assert_eq!(usage_bucket(Some(now - day + 1), now), 0);
        assert_eq!(usage_bucket(Some(now - day), now), 1);
        assert_eq!(usage_bucket(Some(now - 7 * day), now), 2);
        assert_eq!(usage_bucket(Some(now - 30 * day), now), 3);
        assert_eq!(usage_bucket(None, now), 3);
        let mut a = entry("Alpha", "a.alpha");
        a.last_launched_ms = Some(now - 1000);
        a.install_ms = 300;
        let mut b = entry("Bank", "b.bank");
        b.last_launched_ms = Some(now - 3 * day);
        b.install_ms = 100;
        let c = entry("Chat", "c.chat"); // never, install unknown
        let groups = group_usage_apps(vec![b.clone(), c.clone(), a.clone()], now, &BTreeSet::new());
        assert_eq!(
            titles(&groups),
            ["Today", "This week", "Later / never opened here"]
        );
        let mut entries = vec![b, c, a];
        sort_install_apps(&mut entries, true);
        assert_eq!(
            entries.iter().map(|e| e.label.as_str()).collect::<Vec<_>>(),
            ["Alpha", "Bank", "Chat"]
        );
        sort_install_apps(&mut entries, false);
        assert_eq!(
            entries.iter().map(|e| e.label.as_str()).collect::<Vec<_>>(),
            ["Bank", "Alpha", "Chat"]
        );
        // Mode cycle + ids round-trip; group keys too.
        let mut mode = AppsDisplayMode::Alphabetical;
        for expected in [
            AppsDisplayMode::Usage,
            AppsDisplayMode::InstallNewest,
            AppsDisplayMode::InstallOldest,
            AppsDisplayMode::Alphabetical,
        ] {
            mode = mode.next();
            assert_eq!(mode, expected);
            assert_eq!(AppsDisplayMode::parse_id(mode.id()), Some(mode));
        }
        for key in [
            AppsGroupKey::Usage(0),
            AppsGroupKey::Usage(3),
            AppsGroupKey::Install(true),
            AppsGroupKey::Install(false),
        ] {
            assert_eq!(AppsGroupKey::parse_id(&key.id()), Some(key));
        }
        assert_eq!(AppsGroupKey::parse_id("usage-4"), None);
        // Search stays flat in usage mode.
        let p = build_apps_presentation_mode(
            vec![entry("Alpha", "a.alpha")],
            true,
            &BTreeSet::new(),
            4,
            AppsDisplayMode::Usage,
            now,
        );
        assert!(p.groups.is_empty() && p.visible_items == 1);
    }

    const HEADER_H: f32 = 48.0;
    const CELL_H: f32 = 92.0;

    fn heights(rows: &[AppsRow]) -> Vec<f32> {
        rows.iter().map(|r| r.height(HEADER_H, CELL_H)).collect()
    }

    #[test]
    fn window_uniform_rows_match_old_drawer_maths() {
        // 100 uniform rows, 736px viewport: the pre-groups
        // drawer_window cases, now over row heights.
        let rows = vec![CELL_H; 100];
        let w = apps_window(&rows, 0.0, 736.0, 2);
        assert_eq!((w.start_row, w.end_row), (0, 11));
        assert_eq!(w.shift_y, 0.0);
        assert_eq!(w.content_h, 100.0 * CELL_H);
        // Mid-scroll: first visible 50, overscan to 48, bounded.
        let w = apps_window(&rows, 50.0 * CELL_H, 736.0, 2);
        assert_eq!(w.start_row, 48);
        assert!(w.end_row - w.start_row <= 13);
        assert_eq!(w.shift_y, -2.0 * CELL_H);
        // Exact scroll top inside a row.
        let scroll_top = 5.0 * CELL_H + 30.0;
        let w = apps_window(&rows, scroll_top, 736.0, 2);
        assert_eq!(w.start_row, 3);
        assert_eq!(w.shift_y, -(scroll_top - 3.0 * CELL_H));
    }

    #[test]
    fn window_with_headers_offsets_and_content_height() {
        // Header, 2 cell rows, header, 1 cell row.
        let rows = [HEADER_H, CELL_H, CELL_H, HEADER_H, CELL_H];
        let content = HEADER_H * 2.0 + CELL_H * 3.0;
        // Viewport exactly the first group: the second header
        // starts at the viewport bottom and renders only as the
        // +1 guard row below it.
        let view = HEADER_H + CELL_H * 2.0;
        let w = apps_window(&rows, 0.0, view, 0);
        assert_eq!((w.start_row, w.end_row), (0, 4));
        assert_eq!(w.content_h, content);
        // Scrolled to the second header: shift tracks its top.
        let scroll_top = view + 10.0;
        let w = apps_window(&rows, scroll_top, CELL_H, 1);
        assert_eq!(w.start_row, 2, "one overscan row above");
        assert_eq!(w.shift_y, -(scroll_top - (HEADER_H + CELL_H)));
        assert_eq!(w.end_row, 5);
    }

    #[test]
    fn window_clamps_stale_offset_empty_and_short_content() {
        // Content shrank under a deep offset (collapse/search):
        // last window flush with the bottom, never blank.
        let rows = [HEADER_H, CELL_H, CELL_H];
        let content = HEADER_H + CELL_H * 2.0;
        let w = apps_window(&rows, 90.0 * CELL_H, 100.0, 2);
        assert_eq!(w.end_row, 3);
        let rendered: f32 = rows[w.start_row..w.end_row].iter().sum();
        assert_eq!(w.shift_y + rendered, 100.0, "bottom flush");
        assert_eq!(w.content_h, content);
        // Shorter than the view: everything, no shift.
        let w = apps_window(&rows, 500.0, 736.0, 2);
        assert_eq!((w.start_row, w.end_row, w.shift_y), (0, 3, 0.0));
        // Empty / degenerate.
        let w = apps_window(&[], 100.0, 736.0, 2);
        assert_eq!((w.start_row, w.end_row, w.content_h), (0, 0, 0.0));
        let w = apps_window(&rows, f32::NAN, f32::NAN, 2);
        assert_eq!(w.start_row, 0);
        assert_eq!(w.shift_y, 0.0);
    }

    #[test]
    fn collapsed_groups_shrink_content_height() {
        let entries: Vec<AppsGroupEntry> = (0..8)
            .map(|i| entry(&format!("App{i}"), &format!("a.app{i}")))
            .chain((0..4).map(|i| entry(&format!("Bank{i}"), &format!("b.bank{i}"))))
            .collect();
        let expanded = build_apps_presentation(entries.clone(), false, &BTreeSet::new(), 4);
        let expanded_h: f32 = heights(&expanded.rows).iter().sum();
        // 2 headers + 2 A rows + 1 B row.
        assert_eq!(expanded_h, HEADER_H * 2.0 + CELL_H * 3.0);
        let collapsed: BTreeSet<AppsGroupKey> = [AppsGroupKey::Letter('a')].into_iter().collect();
        let folded = build_apps_presentation(entries, false, &collapsed, 4);
        let folded_h: f32 = heights(&folded.rows).iter().sum();
        assert_eq!(folded_h, HEADER_H * 2.0 + CELL_H);
        // The window clamp follows the shrunken content.
        let w = apps_window(&heights(&folded.rows), expanded_h, 736.0, 2);
        assert_eq!(w.content_h, folded_h);
        assert_eq!(w.end_row, folded.rows.len());
    }
}
