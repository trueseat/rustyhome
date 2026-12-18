//! Incremental on-device search: apps, pinned shortcuts, folders.
//!
//! Everything is local: the index is built from enumerated labels and
//! never leaves the device. Entries are pre-normalized once (case and
//! diacritics folded) so a keystroke is a linear scan over a few
//! hundred short strings — no allocation in the hot path beyond the
//! result list, which keeps search typing inside the frame budget
//! (RESEARCH.md §6).
//!
//! Ranking, best first: exact label, label prefix, word prefix,
//! initials, substring, alias matches, package substring, subsequence
//! (fuzzy). Multi-token queries require every token to match.
//! Shortcut/folder hits take a small fixed penalty so an app with the
//! same name always wins its own name.
//!
//! M3 search extras, all core-side and privacy-shaped:
//! - [`AliasStore`]: user aliases per app (storage model only; the
//!   shell persists it via `persist::encode_aliases` and it *is*
//!   included in layout export, per M2-PLAN WP8/WP9).
//! - [`FrequencyStore`]: opt-in launch counts, **off by default**.
//!   While off, recording is a no-op and no counts exist; turning it
//!   off deletes the counts, not just the ranking. It is never part
//!   of any export (see `persist`); the shell persists it separately
//!   via `persist::encode_frequency`, which yields `None` while off
//!   so the shell deletes the file — off means no history on disk.
//! - Shortcut/folder result types ([`SearchTarget`]) via
//!   [`SearchIndex::build_with_extras`] + [`SearchIndex::query_all`].
//!   The M1/M2 app-only API ([`SearchIndex::build`],
//!   [`SearchIndex::query`], [`SearchIndex::drawer`]) is unchanged.

use crate::model::{AppEntry, AppId, DrawerSort, Folder, FolderId, LayoutError};
use std::collections::{BTreeMap, HashSet};
use std::fmt;

/// Fold case and Latin diacritics, drop combining marks, collapse
/// punctuation to spaces. Polish letters are first-class (ą ć ę ł ń ó
/// ś ź ż), as are common Western/Central European ones.
pub fn normalize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        fold_char(ch, &mut out);
    }
    // Collapse runs of spaces and trim.
    let mut collapsed = String::with_capacity(out.len());
    let mut last_space = true;
    for ch in out.chars() {
        if ch == ' ' {
            if !last_space {
                collapsed.push(' ');
            }
            last_space = true;
        } else {
            collapsed.push(ch);
            last_space = false;
        }
    }
    if collapsed.ends_with(' ') {
        collapsed.pop();
    }
    collapsed
}

fn fold_char(ch: char, out: &mut String) {
    // Combining diacritical marks (U+0300..U+036F) are dropped; the
    // base letter was already emitted.
    if ('\u{0300}'..='\u{036f}').contains(&ch) {
        return;
    }
    for lower in ch.to_lowercase() {
        // Lowercasing can itself produce combining marks (İ U+0130
        // -> `i` + U+0307); drop those too, or the mark would fold
        // to a space and split the word ("i stanbul").
        if ('\u{0300}'..='\u{036f}').contains(&lower) {
            continue;
        }
        match lower {
            'a'..='z' | '0'..='9' => out.push(lower),
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' | 'ǎ' | 'ȁ' | 'ȃ' | 'ạ' | 'ả'
            | 'ấ' | 'ầ' | 'ẩ' | 'ẫ' | 'ậ' | 'ắ' | 'ằ' | 'ẳ' | 'ẵ' | 'ặ' => {
                out.push('a')
            }
            'æ' => out.push_str("ae"),
            'ß' => out.push_str("ss"),
            'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => out.push('c'),
            'ď' | 'đ' | 'ð' => out.push('d'),
            'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' | 'ȅ' | 'ȇ' | 'ẹ' | 'ẻ' | 'ẽ'
            | 'ế' | 'ề' | 'ể' | 'ễ' | 'ệ' => out.push('e'),
            'ĝ' | 'ğ' | 'ġ' | 'ģ' => out.push('g'),
            'ĥ' | 'ħ' => out.push('h'),
            'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' | 'ị' | 'ỉ' => {
                out.push('i')
            }
            'ĵ' => out.push('j'),
            'ķ' => out.push('k'),
            'ĺ' | 'ļ' | 'ľ' | 'ŀ' | 'ł' => out.push('l'),
            'ñ' | 'ń' | 'ņ' | 'ň' => out.push('n'),
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ŏ' | 'ő' | 'ǒ' | 'ȍ' | 'ȏ' | 'ọ' | 'ỏ'
            | 'ố' | 'ồ' | 'ổ' | 'ỗ' | 'ộ' | 'ơ' | 'ớ' | 'ờ' | 'ở' | 'ỡ' | 'ợ' => {
                out.push('o')
            }
            'œ' => out.push_str("oe"),
            'ŕ' | 'ŗ' | 'ř' | 'ȑ' | 'ȓ' => out.push('r'),
            'ś' | 'ŝ' | 'ş' | 'š' | 'ș' => out.push('s'),
            'ţ' | 'ť' | 'ŧ' | 'ț' => out.push('t'),
            'ù' | 'ú' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' | 'ụ' | 'ủ' | 'ư' | 'ứ'
            | 'ừ' | 'ử' | 'ữ' | 'ự' => out.push('u'),
            'ý' | 'ÿ' | 'ŷ' => out.push('y'),
            'þ' => out.push_str("th"),
            'ź' | 'ż' | 'ž' => out.push('z'),
            _ => {
                if lower.is_alphanumeric() {
                    // Non-Latin scripts (Cyrillic, Greek, CJK, ...) are
                    // kept as-is; substring/prefix still work.
                    out.push(lower);
                } else {
                    out.push(' ');
                }
            }
        }
    }
}

// ---------- aliases ----------

/// Caps for user aliases. Generous for a human, small enough that a
/// hostile import cannot bloat the store or the index.
pub const MAX_ALIASES_PER_APP: usize = 8;
pub const MAX_ALIAS_CHARS: usize = 64;
pub const MAX_ALIAS_APPS: usize = 1024;
pub const MAX_ALIASES_TOTAL: usize = 4096;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AliasError {
    /// Empty after trimming, or nothing searchable remains after
    /// normalization (e.g. `"!!!"`).
    Empty,
    TooLong,
    ControlChar,
    TooManyPerApp,
    TooManyApps,
    TooManyTotal,
    /// Same normalized alias already stored for this app.
    Duplicate,
    InvalidApp(String),
}

impl fmt::Display for AliasError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for AliasError {}

/// Clean one user-typed alias for storage: trim, collapse internal
/// whitespace runs to one space, keep the user's casing/diacritics
/// for display (search folds them via [`normalize`]).
pub fn clean_alias(raw: &str) -> Result<String, AliasError> {
    if raw.chars().any(|c| c.is_control()) {
        return Err(AliasError::ControlChar);
    }
    let cleaned = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if cleaned.is_empty() || normalize(&cleaned).is_empty() {
        return Err(AliasError::Empty);
    }
    if cleaned.chars().count() > MAX_ALIAS_CHARS {
        return Err(AliasError::TooLong);
    }
    Ok(cleaned)
}

fn clean_alias_list(raw: &[String]) -> Result<Vec<String>, AliasError> {
    if raw.len() > MAX_ALIASES_PER_APP {
        return Err(AliasError::TooManyPerApp);
    }
    let mut out: Vec<String> = Vec::with_capacity(raw.len());
    let mut seen: HashSet<String> = HashSet::new();
    for alias in raw {
        let cleaned = clean_alias(alias)?;
        if !seen.insert(normalize(&cleaned)) {
            return Err(AliasError::Duplicate);
        }
        out.push(cleaned);
    }
    Ok(out)
}

/// User aliases per app: the storage model behind "rename/alias any
/// app for search". Keyed by full [`AppId`] (component + profile), so
/// a work-profile alias never leaks onto the personal copy.
///
/// Persistence is the shell's job, via `persist::encode_aliases` /
/// `persist::decode_aliases` (a local file) — aliases are also part
/// of layout export. They contain only names the user typed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AliasStore {
    map: BTreeMap<AppId, Vec<String>>,
}

impl AliasStore {
    pub fn new() -> AliasStore {
        AliasStore::default()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
    /// Number of apps that have at least one alias.
    pub fn app_count(&self) -> usize {
        self.map.len()
    }
    pub fn total_aliases(&self) -> usize {
        self.map.values().map(Vec::len).sum()
    }

    pub fn aliases_for(&self, app: &AppId) -> &[String] {
        self.map.get(app).map(Vec::as_slice).unwrap_or(&[])
    }

    pub fn iter(&self) -> impl Iterator<Item = (&AppId, &[String])> {
        self.map
            .iter()
            .map(|(app, aliases)| (app, aliases.as_slice()))
    }

    /// Replace the alias list for one app. An empty list removes the
    /// entry. The whole list is validated before anything changes,
    /// so a rejected edit leaves the store untouched.
    pub fn set_aliases(&mut self, app: AppId, aliases: &[String]) -> Result<(), AliasError> {
        app.validate()
            .map_err(|e| AliasError::InvalidApp(e.to_string()))?;
        let cleaned = clean_alias_list(aliases)?;
        if cleaned.is_empty() {
            self.map.remove(&app);
            return Ok(());
        }
        if !self.map.contains_key(&app) && self.map.len() >= MAX_ALIAS_APPS {
            return Err(AliasError::TooManyApps);
        }
        let replaced = self.map.get(&app).map_or(0, Vec::len);
        if self.total_aliases() - replaced + cleaned.len() > MAX_ALIASES_TOTAL {
            return Err(AliasError::TooManyTotal);
        }
        self.map.insert(app, cleaned);
        Ok(())
    }

    pub fn add_alias(&mut self, app: AppId, alias: &str) -> Result<(), AliasError> {
        let mut next: Vec<String> = self.aliases_for(&app).to_vec();
        next.push(alias.to_string());
        self.set_aliases(app, &next)
    }

    /// Remove one alias (matched by normalized form, so casing and
    /// diacritics in the argument do not matter). Returns whether
    /// anything was removed.
    pub fn remove_alias(&mut self, app: &AppId, alias: &str) -> bool {
        let target = normalize(alias);
        let Some(list) = self.map.get_mut(app) else {
            return false;
        };
        let before = list.len();
        list.retain(|a| normalize(a) != target);
        let removed = list.len() != before;
        if list.is_empty() {
            self.map.remove(app);
        }
        removed
    }

    pub fn clear_app(&mut self, app: &AppId) {
        self.map.remove(app);
    }

    pub fn clear_all(&mut self) {
        self.map.clear();
    }

    /// Copy stored aliases into enumerated entries before building
    /// the index. Merges with any aliases the platform supplied,
    /// de-duplicated by normalized form. Entries for apps that were
    /// not enumerated (locked profile, uninstalled) are untouched —
    /// aliases cannot resurrect a hidden app into search.
    pub fn apply_to_entries(&self, entries: &mut [AppEntry]) {
        for entry in entries {
            let stored = self.aliases_for(&entry.app);
            if stored.is_empty() {
                continue;
            }
            let mut seen: HashSet<String> = entry.aliases.iter().map(|a| normalize(a)).collect();
            for alias in stored {
                if seen.insert(normalize(alias)) {
                    entry.aliases.push(alias.clone());
                }
            }
        }
    }

    /// Drop aliases for apps confirmed gone. Same caller discipline
    /// as `Layout::prune_missing`: confirmed uninstall / profile
    /// deletion only, never one missing enumeration. Returns how
    /// many app entries were dropped.
    pub fn prune_missing(&mut self, installed: &HashSet<AppId>) -> usize {
        let before = self.map.len();
        self.map.retain(|app, _| installed.contains(app));
        before - self.map.len()
    }

    pub fn validate(&self) -> Result<(), AliasError> {
        if self.map.len() > MAX_ALIAS_APPS {
            return Err(AliasError::TooManyApps);
        }
        if self.total_aliases() > MAX_ALIASES_TOTAL {
            return Err(AliasError::TooManyTotal);
        }
        for (app, aliases) in &self.map {
            app.validate()
                .map_err(|e| AliasError::InvalidApp(e.to_string()))?;
            // Stored form must already be clean and de-duplicated.
            if clean_alias_list(aliases)? != *aliases {
                return Err(AliasError::Duplicate);
            }
        }
        Ok(())
    }
}

// ---------- frequency ranking (opt-in) ----------

pub const MAX_FREQUENCY_ENTRIES: usize = 2048;
pub const MAX_LAUNCH_COUNT: u32 = 1_000_000;
/// Hard ceiling on the ranking bonus: enough to reorder near-ties,
/// never enough to beat an exact/prefix label match with a fuzzy one.
pub const MAX_FREQUENCY_BONUS: i32 = 48;

/// Opt-in local launch counts for search ranking.
///
/// Privacy contract (M2-PLAN WP8): **off by default**; while off,
/// [`FrequencyStore::record_launch`] is a no-op and the store holds
/// no counts; [`FrequencyStore::set_enabled`]`(false)` deletes the
/// counts; [`FrequencyStore::clear`] empties them in one call. The
/// store is never exported — no export function accepts it, and the
/// export decoder rejects frequency keys outright. No timestamps are
/// kept: counts only, so there is no launch *history* to leak.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FrequencyStore {
    enabled: bool,
    counts: BTreeMap<AppId, u32>,
}

impl FrequencyStore {
    /// A fresh store: disabled, empty. This is the default state the
    /// shell must start from unless the user opted in.
    pub fn new() -> FrequencyStore {
        FrequencyStore::default()
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Turn ranking on or off. Turning **off deletes all counts**
    /// (the shell must also delete the persisted file — see
    /// `persist::encode_frequency`, which returns `None` while off).
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.counts.clear();
        }
    }

    /// Record one launch. No-op (returns `false`) while disabled or
    /// for an invalid app id, so the shell may call it unconditionally
    /// on every launch without creating history for opted-out users.
    pub fn record_launch(&mut self, app: &AppId) -> bool {
        if !self.enabled || app.validate().is_err() {
            return false;
        }
        if let Some(count) = self.counts.get_mut(app) {
            *count = (*count + 1).min(MAX_LAUNCH_COUNT);
            return true;
        }
        if self.counts.len() >= MAX_FREQUENCY_ENTRIES {
            // Evict a least-launched entry (deterministic tie-break)
            // rather than growing without bound.
            let victim = self
                .counts
                .iter()
                .min_by(|a, b| a.1.cmp(b.1).then_with(|| b.0.cmp(a.0)))
                .map(|(app, _)| app.clone());
            if let Some(victim) = victim {
                self.counts.remove(&victim);
            }
        }
        self.counts.insert(app.clone(), 1);
        true
    }

    pub fn count(&self, app: &AppId) -> u32 {
        if self.enabled {
            self.counts.get(app).copied().unwrap_or(0)
        } else {
            0
        }
    }

    /// One-tap clear: counts gone, opt-in choice kept.
    pub fn clear(&mut self) {
        self.counts.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.counts.is_empty()
    }
    pub fn len(&self) -> usize {
        self.counts.len()
    }

    pub fn counts(&self) -> &BTreeMap<AppId, u32> {
        &self.counts
    }

    /// Bounded, diminishing-returns ranking bonus for one app.
    /// Always 0 while disabled.
    pub fn bonus_for(&self, app: &AppId) -> i32 {
        match self.count(app) {
            0 => 0,
            1 => 8,
            2..=3 => 16,
            4..=7 => 24,
            8..=15 => 32,
            16..=31 => 40,
            _ => MAX_FREQUENCY_BONUS,
        }
    }

    /// Rebuild from persisted parts, enforcing the invariants
    /// (disabled ⇒ no counts; caps; count range). Used by
    /// `persist::decode_frequency`; the shell should not need it.
    pub fn restore(enabled: bool, counts: BTreeMap<AppId, u32>) -> Result<FrequencyStore, String> {
        if !enabled && !counts.is_empty() {
            return Err("frequency counts present while disabled".into());
        }
        if counts.len() > MAX_FREQUENCY_ENTRIES {
            return Err("too many frequency entries".into());
        }
        for (app, count) in &counts {
            app.validate().map_err(|e| e.to_string())?;
            if *count == 0 || *count > MAX_LAUNCH_COUNT {
                return Err("launch count out of range".into());
            }
        }
        Ok(FrequencyStore { enabled, counts })
    }
}

// ---------- unified result types ----------

/// One searchable pinned shortcut. Identity is owning app
/// (component plus profile) plus system shortcut id; `label` is what the user sees
/// and searches. The shell enumerates these (host permission
/// permitting); locked-profile shortcuts must not be passed in, and
/// as a second line of defence the index only keeps shortcuts whose
/// owning app was also enumerated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShortcutSearchEntry {
    pub app: AppId,
    pub shortcut_id: String,
    pub label: String,
    pub aliases: Vec<String>,
}

impl ShortcutSearchEntry {
    pub fn new(
        app: AppId,
        shortcut_id: impl Into<String>,
        label: impl Into<String>,
    ) -> Result<ShortcutSearchEntry, LayoutError> {
        let entry = ShortcutSearchEntry {
            app,
            shortcut_id: shortcut_id.into(),
            label: label.into(),
            aliases: Vec::new(),
        };
        entry.validate()?;
        Ok(entry)
    }

    pub fn validate(&self) -> Result<(), LayoutError> {
        self.app.validate()?;
        if self.shortcut_id.is_empty()
            || self.shortcut_id.len() > 256
            || self.shortcut_id.chars().any(|c| c.is_control())
        {
            return Err(LayoutError::InvalidShortcut(self.shortcut_id.clone()));
        }
        if self.label.trim().is_empty()
            || self.label.chars().count() > 128
            || self.label.chars().any(|c| c.is_control())
        {
            return Err(LayoutError::InvalidShortcut(self.label.clone()));
        }
        clean_alias_list(&self.aliases)
            .map_err(|_| LayoutError::InvalidShortcut("shortcut aliases".into()))?;
        Ok(())
    }
}

/// One searchable home folder, by name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderSearchEntry {
    pub id: FolderId,
    pub name: String,
    pub aliases: Vec<String>,
}

impl FolderSearchEntry {
    pub fn new(id: FolderId, name: impl Into<String>) -> Result<FolderSearchEntry, LayoutError> {
        let entry = FolderSearchEntry {
            id,
            name: name.into(),
            aliases: Vec::new(),
        };
        entry.validate()?;
        Ok(entry)
    }

    pub fn from_folder(folder: &Folder) -> FolderSearchEntry {
        FolderSearchEntry {
            id: folder.id,
            name: folder.name.clone(),
            aliases: Vec::new(),
        }
    }

    pub fn validate(&self) -> Result<(), LayoutError> {
        if self.id.0 == 0
            || self.name.trim().is_empty()
            || self.name.chars().count() > 64
            || self.name.chars().any(|c| c.is_control())
        {
            return Err(LayoutError::InvalidFolderName);
        }
        clean_alias_list(&self.aliases).map_err(|_| LayoutError::InvalidFolderName)?;
        Ok(())
    }
}

/// What a unified search hit points at. The shell launches the app,
/// launches the shortcut, or opens the folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SearchTarget {
    App(AppId),
    Shortcut {
        app: AppId,
        shortcut_id: String,
        label: String,
    },
    Folder {
        id: FolderId,
        name: String,
    },
}

impl SearchTarget {
    /// The owning app for app/shortcut hits; `None` for folders.
    pub fn app(&self) -> Option<&AppId> {
        match self {
            SearchTarget::App(app) => Some(app),
            SearchTarget::Shortcut { app, .. } => Some(app),
            SearchTarget::Folder { .. } => None,
        }
    }
    pub fn is_app(&self) -> bool {
        matches!(self, SearchTarget::App(_))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnifiedSearchHit {
    pub target: SearchTarget,
    pub score: i32,
}

/// App-only hit, the original M1 shape. [`SearchIndex::query`] still
/// returns these; [`SearchIndex::query_all`] returns
/// [`UnifiedSearchHit`]s.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchHit {
    pub app: AppId,
    pub score: i32,
}

/// Fixed penalty for shortcut/folder hits, so an app always wins an
/// exact-name tie against its own shortcut or a same-named folder.
const EXTRA_KIND_PENALTY: i32 = 10;

/// Most query tokens scored. Far beyond any typed query; caps the
/// work and score a pasted query can cause (see
/// `query_candidates_indexed`).
const MAX_QUERY_TOKENS: usize = 64;

struct IndexedEntry {
    target: SearchTarget,
    label_norm: String,
    words: Vec<String>,
    initials: String,
    package_norm: String,
    aliases_norm: Vec<String>,
}

impl IndexedEntry {
    fn new(
        target: SearchTarget,
        label: &str,
        package: Option<&str>,
        aliases: &[String],
    ) -> IndexedEntry {
        let label_norm = normalize(label);
        let words: Vec<String> = label_norm
            .split(' ')
            .filter(|w| !w.is_empty())
            .map(str::to_string)
            .collect();
        let initials: String = words.iter().filter_map(|w| w.chars().next()).collect();
        IndexedEntry {
            target,
            label_norm,
            words,
            initials,
            package_norm: package
                .map(|p| normalize(&p.replace('.', " ")))
                .unwrap_or_default(),
            aliases_norm: aliases.iter().map(|a| normalize(a)).collect(),
        }
    }
}

pub struct SearchIndex {
    /// App entries first, in drawer order; then shortcuts, then
    /// folders, each alphabetical. Index order is the tie-break.
    entries: Vec<IndexedEntry>,
    app_count: usize,
}

impl SearchIndex {
    /// App-only index (original API, unchanged behaviour).
    pub fn build(entries: &[AppEntry], sort: DrawerSort) -> SearchIndex {
        SearchIndex::build_with_extras(entries, &[], &[], sort)
    }

    /// Index apps plus searchable shortcuts and folders.
    ///
    /// Invalid extra entries and duplicates (same app + shortcut id,
    /// same folder id) are skipped, first occurrence wins. Shortcuts
    /// whose owning app is not in `entries` are skipped too: if the
    /// shell filtered a locked profile out of the app list, its
    /// shortcuts cannot leak back in through search.
    pub fn build_with_extras(
        entries: &[AppEntry],
        shortcuts: &[ShortcutSearchEntry],
        folders: &[FolderSearchEntry],
        sort: DrawerSort,
    ) -> SearchIndex {
        let mut apps: Vec<IndexedEntry> = entries
            .iter()
            .map(|e| {
                IndexedEntry::new(
                    SearchTarget::App(e.app.clone()),
                    &e.label,
                    Some(&e.app.package),
                    &e.aliases,
                )
            })
            .collect();
        apps.sort_by(|ea, eb| {
            let profile_key = |e: &IndexedEntry| match (sort, &e.target) {
                (DrawerSort::ProfileThenAlphabetical, SearchTarget::App(app)) => app.profile.0,
                _ => 0,
            };
            profile_key(ea)
                .cmp(&profile_key(eb))
                .then_with(|| ea.label_norm.cmp(&eb.label_norm))
                .then_with(|| ea.target.app().cmp(&eb.target.app()))
        });
        let app_count = apps.len();
        let enumerated: HashSet<&AppId> = entries.iter().map(|e| &e.app).collect();

        let mut seen_shortcuts: HashSet<(&AppId, &str)> = HashSet::new();
        let mut extra_shortcuts: Vec<IndexedEntry> = shortcuts
            .iter()
            .filter(|s| s.validate().is_ok() && enumerated.contains(&s.app))
            .filter(|s| seen_shortcuts.insert((&s.app, s.shortcut_id.as_str())))
            .map(|s| {
                IndexedEntry::new(
                    SearchTarget::Shortcut {
                        app: s.app.clone(),
                        shortcut_id: s.shortcut_id.clone(),
                        label: s.label.clone(),
                    },
                    &s.label,
                    Some(&s.app.package),
                    &s.aliases,
                )
            })
            .collect();
        extra_shortcuts.sort_by(|a, b| a.label_norm.cmp(&b.label_norm));

        let mut seen_folders: HashSet<FolderId> = HashSet::new();
        let mut extra_folders: Vec<IndexedEntry> = folders
            .iter()
            .filter(|f| f.validate().is_ok())
            .filter(|f| seen_folders.insert(f.id))
            .map(|f| {
                IndexedEntry::new(
                    SearchTarget::Folder {
                        id: f.id,
                        name: f.name.clone(),
                    },
                    &f.name,
                    None,
                    &f.aliases,
                )
            })
            .collect();
        extra_folders.sort_by(|a, b| a.label_norm.cmp(&b.label_norm));

        let mut all = apps;
        all.extend(extra_shortcuts);
        all.extend(extra_folders);
        SearchIndex {
            entries: all,
            app_count,
        }
    }

    /// Number of app entries (the original `len` semantics).
    pub fn len(&self) -> usize {
        self.app_count
    }
    pub fn is_empty(&self) -> bool {
        self.app_count == 0
    }
    /// Number of shortcut + folder entries.
    pub fn extras_len(&self) -> usize {
        self.entries.len() - self.app_count
    }

    /// Drawer order (empty search box): apps only, as before.
    pub fn drawer(&self) -> Vec<AppId> {
        self.entries[..self.app_count]
            .iter()
            .filter_map(|e| e.target.app().cloned())
            .collect()
    }

    /// Ranked app hits for `query`. Empty/whitespace query = drawer
    /// order with score 0. `limit` caps the result list (0 = no cap).
    pub fn query(&self, query: &str, limit: usize) -> Vec<SearchHit> {
        self.query_with_frequency(query, None, limit)
    }

    /// [`SearchIndex::query`] plus the opt-in frequency bonus. A
    /// disabled (or absent) store changes nothing.
    pub fn query_with_frequency(
        &self,
        query: &str,
        frequency: Option<&FrequencyStore>,
        limit: usize,
    ) -> Vec<SearchHit> {
        self.query_candidates(query, None, false, frequency, limit)
            .into_iter()
            .filter_map(|hit| match hit.target {
                SearchTarget::App(app) => Some(SearchHit {
                    app,
                    score: hit.score,
                }),
                _ => None,
            })
            .collect()
    }

    /// Ranked hits across apps, shortcuts and folders. Empty query
    /// is drawer order (apps only): folders/shortcuts already have
    /// their home-screen presence and must not duplicate in the
    /// drawer.
    pub fn query_all(&self, query: &str, limit: usize) -> Vec<UnifiedSearchHit> {
        self.query_all_with_frequency(query, None, limit)
    }

    /// [`SearchIndex::query_all`] plus the opt-in frequency bonus
    /// (app hits only; shortcuts/folders are not launch-counted).
    pub fn query_all_with_frequency(
        &self,
        query: &str,
        frequency: Option<&FrequencyStore>,
        limit: usize,
    ) -> Vec<UnifiedSearchHit> {
        self.query_candidates(query, None, true, frequency, limit)
    }

    fn query_candidates(
        &self,
        query: &str,
        candidates: Option<&[usize]>,
        include_extras: bool,
        frequency: Option<&FrequencyStore>,
        limit: usize,
    ) -> Vec<UnifiedSearchHit> {
        self.query_candidates_indexed(query, candidates, include_extras, frequency, limit)
            .into_iter()
            .map(|(hit, _idx)| hit)
            .collect()
    }

    /// [`SearchIndex::query_candidates`] plus each hit's entry
    /// index. [`SearchSession`] narrowing must carry indices, not
    /// targets: two entries can share one target (duplicate
    /// enumeration of the same `AppId` under different labels), and
    /// resolving a hit back to an entry by target would collapse
    /// them onto the first entry and lose the others' matches.
    fn query_candidates_indexed(
        &self,
        query: &str,
        candidates: Option<&[usize]>,
        include_extras: bool,
        frequency: Option<&FrequencyStore>,
        limit: usize,
    ) -> Vec<(UnifiedSearchHit, usize)> {
        let normalized = normalize(query);
        // Cap the token count: a pasted multi-megabyte query must
        // not overflow the i32 score (or scan unboundedly). Tokens
        // past the cap are ignored, identically for fresh queries
        // and session narrowing. `score_entry` also saturates.
        let tokens: Vec<&str> = normalized
            .split(' ')
            .filter(|t| !t.is_empty())
            .take(MAX_QUERY_TOKENS)
            .collect();
        if tokens.is_empty() {
            // Drawer order = app entry order (indices 0..app_count).
            let mut hits: Vec<(UnifiedSearchHit, usize)> = (0..self.app_count)
                .map(|idx| {
                    (
                        UnifiedSearchHit {
                            target: self.entries[idx].target.clone(),
                            score: 0,
                        },
                        idx,
                    )
                })
                .collect();
            if limit > 0 {
                hits.truncate(limit);
            }
            return hits;
        }
        let mut hits: Vec<(i32, usize)> = Vec::new();
        let mut scan = |idx: usize| {
            let entry = &self.entries[idx];
            if !include_extras && !entry.target.is_app() {
                return;
            }
            if let Some(mut score) = score_entry(entry, &tokens) {
                if !entry.target.is_app() {
                    score = score.saturating_sub(EXTRA_KIND_PENALTY);
                }
                if let (Some(store), SearchTarget::App(app)) = (frequency, &entry.target) {
                    score = score.saturating_add(store.bonus_for(app));
                }
                hits.push((score, idx));
            }
        };
        match candidates {
            Some(list) => {
                for &idx in list {
                    scan(idx);
                }
            }
            None => {
                for idx in 0..self.entries.len() {
                    scan(idx);
                }
            }
        }
        // Score desc, then index order (apps in drawer order first,
        // then shortcuts, then folders — the alphabetical tie-break).
        hits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        if limit > 0 {
            hits.truncate(limit);
        }
        hits.into_iter()
            .map(|(score, idx)| {
                (
                    UnifiedSearchHit {
                        target: self.entries[idx].target.clone(),
                        score,
                    },
                    idx,
                )
            })
            .collect()
    }
}

/// A typing session: when the query only grows, re-scan just the
/// previous candidates. Extending a query can only shrink the match
/// set for every scoring rule here (prefix/substring/subsequence/
/// initials), so narrowing is exact, not approximate. Any other edit
/// (backspace, paste, clear) falls back to a full scan. Switching
/// between app-only and unified queries also falls back, since the
/// candidate sets differ; the frequency bonus never affects the
/// match set, only scores.
pub struct SearchSession<'a> {
    index: &'a SearchIndex,
    last_query: String,
    last_candidates: Option<Vec<usize>>,
    last_include_extras: bool,
}

impl<'a> SearchSession<'a> {
    pub fn new(index: &'a SearchIndex) -> SearchSession<'a> {
        SearchSession {
            index,
            last_query: String::new(),
            last_candidates: None,
            last_include_extras: false,
        }
    }

    pub fn query(&mut self, query: &str, limit: usize) -> Vec<SearchHit> {
        self.query_with_frequency(query, None, limit)
    }

    pub fn query_with_frequency(
        &mut self,
        query: &str,
        frequency: Option<&FrequencyStore>,
        limit: usize,
    ) -> Vec<SearchHit> {
        self.query_unified(query, false, frequency, limit)
            .into_iter()
            .filter_map(|hit| match hit.target {
                SearchTarget::App(app) => Some(SearchHit {
                    app,
                    score: hit.score,
                }),
                _ => None,
            })
            .collect()
    }

    pub fn query_all(&mut self, query: &str, limit: usize) -> Vec<UnifiedSearchHit> {
        self.query_all_with_frequency(query, None, limit)
    }

    pub fn query_all_with_frequency(
        &mut self,
        query: &str,
        frequency: Option<&FrequencyStore>,
        limit: usize,
    ) -> Vec<UnifiedSearchHit> {
        self.query_unified(query, true, frequency, limit)
    }

    fn query_unified(
        &mut self,
        query: &str,
        include_extras: bool,
        frequency: Option<&FrequencyStore>,
        limit: usize,
    ) -> Vec<UnifiedSearchHit> {
        let normalized = normalize(query);
        let can_narrow = !self.last_query.is_empty()
            && normalized.len() > self.last_query.len()
            && normalized.starts_with(&self.last_query)
            && self.last_candidates.is_some()
            && self.last_include_extras == include_extras;
        let hits = if can_narrow {
            self.index.query_candidates_indexed(
                query,
                self.last_candidates.as_deref(),
                include_extras,
                frequency,
                0,
            )
        } else {
            self.index
                .query_candidates_indexed(query, None, include_extras, frequency, 0)
        };
        // Remember the full (untruncated) candidate set for
        // narrowing, as entry indices: targets are NOT unique per
        // entry (duplicate AppId enumeration), so resolving hits
        // back by target would collapse duplicates.
        self.last_candidates = Some(hits.iter().map(|(_hit, idx)| *idx).collect());
        let hits: Vec<UnifiedSearchHit> = hits.into_iter().map(|(hit, _idx)| hit).collect();
        self.last_query = normalized;
        self.last_include_extras = include_extras;
        let mut hits = hits;
        if limit > 0 {
            hits.truncate(limit);
        }
        hits
    }
}

fn score_entry(entry: &IndexedEntry, tokens: &[&str]) -> Option<i32> {
    let mut total = 0i32;
    for token in tokens {
        // Saturating: token count is capped in
        // `query_candidates_indexed`, but the score must never wrap
        // (panic in debug, exact match ranked last in release) even
        // if a future caller passes more tokens.
        total = total.saturating_add(score_token(entry, token)?);
    }
    // Whole-query bonuses for single-token exact/prefix label matches
    // are already in score_token; multi-token gets a small bonus when
    // tokens appear in label order.
    if tokens.len() > 1 {
        let mut pos = 0usize;
        let mut in_order = true;
        for token in tokens {
            match entry.label_norm[pos..].find(token) {
                Some(found) => pos += found + token.len(),
                None => {
                    in_order = false;
                    break;
                }
            }
        }
        if in_order {
            total = total.saturating_add(50);
        }
    }
    Some(total)
}

fn score_token(entry: &IndexedEntry, token: &str) -> Option<i32> {
    let label = &entry.label_norm;
    if label == token {
        return Some(1000);
    }
    if let Some(rest) = label.strip_prefix(token) {
        // Shorter remainder = closer match.
        return Some(800 - rest.chars().count().min(99) as i32);
    }
    if entry.words.iter().any(|w| w.starts_with(token)) {
        return Some(700);
    }
    if token.chars().count() >= 2 && entry.initials.starts_with(token) {
        return Some(650);
    }
    if let Some(pos) = label.find(token) {
        return Some(500 - pos.min(99) as i32);
    }
    for alias in &entry.aliases_norm {
        if alias == token {
            return Some(600);
        }
        if alias.starts_with(token) {
            return Some(550);
        }
        if alias.contains(token) {
            return Some(450);
        }
    }
    if entry.package_norm.contains(token) {
        return Some(300);
    }
    subsequence_score(label, token)
}

/// Fuzzy subsequence: all query chars in order. Score falls with gaps.
fn subsequence_score(haystack: &str, needle: &str) -> Option<i32> {
    let mut hay = haystack.chars();
    let mut gaps = 0i32;
    let mut first = true;
    for want in needle.chars() {
        loop {
            match hay.next() {
                Some(c) if c == want => break,
                Some(_) => {
                    if !first {
                        gaps += 1;
                    }
                }
                None => return None,
            }
        }
        first = false;
    }
    Some(200 - gaps.min(150))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ProfileId;

    fn entry(pkg: &str, label: &str) -> AppEntry {
        AppEntry::new(
            AppId::new(pkg, format!("{pkg}.Main"), ProfileId::PERSONAL).unwrap(),
            label,
        )
    }

    fn index() -> SearchIndex {
        let entries = vec![
            entry("com.google.android.gm", "Gmail"),
            entry("com.google.android.apps.maps", "Google Maps"),
            entry("pl.mbank", "mBank"),
            entry("com.example.zrodlo", "Źródło Życia"),
            entry("org.mozilla.firefox", "Firefox"),
            entry("com.spotify.music", "Spotify"),
            entry("de.db.app", "DB Navigator"),
            entry("com.example.galeria", "Galeria"),
        ];
        SearchIndex::build(&entries, DrawerSort::Alphabetical)
    }

    fn labels(hits: &[SearchHit]) -> Vec<String> {
        hits.iter().map(|h| h.app.package.clone()).collect()
    }

    #[test]
    fn normalize_folds_polish_and_punctuation() {
        assert_eq!(normalize("Źródło Życia"), "zrodlo zycia");
        assert_eq!(normalize("  Gęślą-Jaźń! "), "gesla jazn");
        assert_eq!(normalize("Straße"), "strasse");
        assert_eq!(normalize("Café"), "cafe");
        assert_eq!(normalize("e\u{301}clair"), "eclair");
    }

    #[test]
    fn prefix_beats_substring_beats_fuzzy() {
        let idx = index();
        let hits = idx.query("g", 0);
        // Label-prefix matches first, shortest remainder wins:
        // gmail (rest 4) < galeria (6) < google maps (10).
        assert_eq!(hits[0].app.package, "com.google.android.gm");
        assert_eq!(hits[1].app.package, "com.example.galeria");
    }

    #[test]
    fn ranking_and_diacritics() {
        let idx = index();
        assert_eq!(labels(&idx.query("gmail", 0))[0], "com.google.android.gm");
        assert_eq!(labels(&idx.query("zrodlo", 0))[0], "com.example.zrodlo");
        assert_eq!(labels(&idx.query("źród", 0))[0], "com.example.zrodlo");
        assert_eq!(labels(&idx.query("gm", 0))[0], "com.google.android.gm");
        // word prefix
        assert_eq!(
            labels(&idx.query("maps", 0))[0],
            "com.google.android.apps.maps"
        );
        // initials
        assert_eq!(labels(&idx.query("dbn", 0))[0], "de.db.app");
        // fuzzy subsequence
        assert!(labels(&idx.query("sptfy", 0)).contains(&"com.spotify.music".to_string()));
        // package substring
        assert!(labels(&idx.query("mozilla", 0)).contains(&"org.mozilla.firefox".to_string()));
        // no match
        assert!(idx.query("qqqq", 0).is_empty());
    }

    #[test]
    fn multi_token_requires_all() {
        let idx = index();
        let hits = idx.query("google maps", 0);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].app.package, "com.google.android.apps.maps");
        assert!(idx.query("google firefox", 0).is_empty());
    }

    #[test]
    fn empty_query_is_drawer_order() {
        let idx = index();
        let hits = idx.query("  ", 0);
        assert_eq!(hits.len(), 8);
        assert_eq!(hits[0].app.package, "de.db.app"); // "db navigator" first
        assert_eq!(idx.query("", 3).len(), 3);
    }

    #[test]
    fn session_narrowing_matches_full_scan() {
        let idx = index();
        let mut session = SearchSession::new(&idx);
        for q in ["g", "gm", "gma", "gmai", "gmail", "gma", "go", "goo", ""] {
            assert_eq!(session.query(q, 0), idx.query(q, 0), "query {q:?}");
        }
    }

    #[test]
    fn profile_then_alphabetical_order() {
        let work = AppEntry::new(
            AppId::new("a.a", "a.a.Main", ProfileId(10)).unwrap(),
            "Aardvark",
        );
        let personal = entry("z.z", "Zebra");
        let idx = SearchIndex::build(&[work, personal], DrawerSort::ProfileThenAlphabetical);
        let drawer = idx.drawer();
        assert_eq!(drawer[0].package, "z.z");
        assert_eq!(drawer[1].package, "a.a");
    }
}
