//! Icon cache policy: keying, invalidation, budgets, eviction.
//!
//! The platform layer rasterizes adaptive icons (108dp foreground +
//! background layers, 66dp safe zone; monochrome layer for themed
//! icons on Android 13+). That compositing + shape mask is baked
//! **once** at the exact grid pixel size and cached; the render path
//! draws one quad per icon and never masks or decodes per frame
//! (RESEARCH.md §5/§6). This module owns the policy — what the cache
//! key is, when entries die, how much memory/disk they may use — so
//! the GPUI layer only stores textures it is handed.
//!
//! Budgets (RESEARCH.md §6): memory 16–32 MB LRU with home/dock icons
//! pinned, disk 32–64 MB of processed images in `cacheDir/icons`
//! (not backed up, atomic writes). Defaults sit mid-range.
//!
//! Missing/invalid icons fall back to an initial-letter placeholder
//! descriptor ([`placeholder_for`]/[`icon_fallback`]) instead of a
//! blank cell, and [`VersionedIconKey`] layers icon-pack/theme
//! version numbers onto [`IconKey`] so a pack or theme update
//! changes cache keys (old entries simply age out) without
//! breaking the existing [`IconKey`] shape.

use crate::model::{AppId, IconShape, ProfileId};
use crate::persist::atomic_write;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub const DEFAULT_MEMORY_BUDGET: usize = 24 * 1024 * 1024;
pub const DEFAULT_DISK_BUDGET: u64 = 48 * 1024 * 1024;

/// Everything that changes the rasterized pixels. If it is not in the
/// key, changing it must invalidate (see [`InvalidationEvent`]).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct IconKey {
    pub app: AppId,
    /// Icon-pack package, `None` for system icons.
    pub pack: Option<String>,
    pub shape: IconShape,
    /// Themed (monochrome-layer) rendering with these colours.
    pub themed: bool,
    pub theme_fg: u32,
    pub theme_bg: u32,
    /// Rasterized edge length in pixels (grid size × density).
    pub size_px: u16,
    /// App version + last-update time: an app update can change its
    /// icon without any package-name change.
    pub app_version_code: i64,
    pub app_update_ms: i64,
}

impl IconKey {
    pub fn canonical(&self) -> String {
        format!(
            "{}|{}|{}|{}|{}|{:08x}|{:08x}|{}|{}|{}",
            self.app.package,
            self.app.class,
            self.app.profile.0,
            self.pack.as_deref().unwrap_or("-"),
            self.shape.as_str(),
            if self.themed { self.theme_fg } else { 0 },
            if self.themed { self.theme_bg } else { 0 },
            self.size_px,
            self.app_version_code,
            self.app_update_ms,
        )
    }

    /// Disk file name: FNV-1a hash of the canonical key. The key
    /// itself is not stored in the file name (no package inventory
    /// readable from a directory listing beyond hashes).
    pub fn file_name(&self) -> String {
        format!(
            "icon-{:016x}-{}.webp",
            fnv1a64(self.canonical().as_bytes()),
            self.size_px
        )
    }

    /// This key plus icon-pack/theme versions. Prefer
    /// [`VersionedIconKey`] for new cache code so a pack/theme
    /// update cannot serve stale pixels.
    pub fn with_versions(self, versions: IconVersions) -> VersionedIconKey {
        VersionedIconKey {
            key: self,
            versions,
        }
    }
}

/// Version stamps for the two inputs [`IconKey`] cannot see: the
/// icon pack's own version (a pack update can redraw every icon
/// under the same pack package) and the launcher theme version
/// (placeholder palette, themed-icon treatment, …). The shell
/// bumps/supplies these (pack `versionCode`, a theme revision
/// constant); `0` means "unknown/unversioned", which keeps keys
/// stable for shells that do not supply them yet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct IconVersions {
    pub pack_version: u64,
    pub theme_version: u64,
}

impl IconVersions {
    pub const UNVERSIONED: IconVersions = IconVersions {
        pack_version: 0,
        theme_version: 0,
    };

    pub fn new(pack_version: u64, theme_version: u64) -> IconVersions {
        IconVersions {
            pack_version,
            theme_version,
        }
    }
}

/// [`IconKey`] plus [`IconVersions`]: the full invalidation key.
/// A pack/theme version bump changes `canonical()`/`file_name()`,
/// so stale entries miss and age out through normal eviction —
/// no explicit purge needed. Wraps rather than extends
/// [`IconKey`] so existing shell construction of `IconKey` keeps
/// compiling unchanged.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct VersionedIconKey {
    pub key: IconKey,
    pub versions: IconVersions,
}

impl VersionedIconKey {
    pub fn new(key: IconKey, versions: IconVersions) -> VersionedIconKey {
        VersionedIconKey { key, versions }
    }

    pub fn canonical(&self) -> String {
        format!(
            "{}|pv{}|tv{}",
            self.key.canonical(),
            self.versions.pack_version,
            self.versions.theme_version
        )
    }

    pub fn file_name(&self) -> String {
        format!(
            "icon-{:016x}-{}.webp",
            fnv1a64(self.canonical().as_bytes()),
            self.key.size_px
        )
    }

    /// Does `event` kill this entry? Version events kill only
    /// entries stamped with a different version; everything else
    /// delegates to [`InvalidationEvent::affects`].
    pub fn is_invalidated_by(&self, event: &InvalidationEvent) -> bool {
        match event {
            InvalidationEvent::IconPackVersionChanged { new_version } => {
                self.versions.pack_version != *new_version
            }
            InvalidationEvent::ThemeVersionChanged { new_version } => {
                self.versions.theme_version != *new_version
            }
            other => other.affects(&self.key),
        }
    }
}

// ---------- placeholder fallback ----------

/// Number of placeholder background colours. The shell maps the
/// index to its (theme-aware) palette; core only picks a stable
/// index per app so the same app always gets the same colour.
pub const PLACEHOLDER_PALETTE_SIZE: u8 = 12;

/// Initial-letter placeholder for a missing/invalid icon. The
/// shell draws `initial` centred on palette colour
/// `palette_index`, inside the current icon shape — no raster,
/// no cache entry, nothing to invalidate beyond the theme.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PlaceholderIcon {
    /// Uppercase initial (first alphanumeric char of the label,
    /// else of the package's last segment, else `'?'`).
    pub initial: char,
    /// Stable per-package palette index, `< PLACEHOLDER_PALETTE_SIZE`.
    pub palette_index: u8,
}

/// Placeholder descriptor for an app. Deterministic in `package`
/// (colour) and `label` (initial), so it is identical across
/// restarts and devices for the same app.
pub fn placeholder_for(label: &str, package: &str) -> PlaceholderIcon {
    let initial = label
        .chars()
        .find(|c| c.is_alphanumeric())
        .or_else(|| {
            package
                .rsplit('.')
                .next()
                .and_then(|segment| segment.chars().find(|c| c.is_alphanumeric()))
        })
        .and_then(|c| c.to_uppercase().next())
        .unwrap_or('?');
    PlaceholderIcon {
        initial,
        palette_index: (fnv1a64(package.as_bytes()) % PLACEHOLDER_PALETTE_SIZE as u64) as u8,
    }
}

/// Whether the platform layer produced a usable icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconAvailability {
    Available,
    /// No icon resource (or the pack has no entry and the system
    /// icon could not be loaded).
    Missing,
    /// Bytes exist but are not a recognisable image / failed to
    /// decode.
    Invalid,
}

/// Classify *encoded* icon bytes (PNG/JPEG/WebP/GIF) by magic
/// number. `None`/empty is [`IconAvailability::Missing`];
/// unrecognised or truncated data is
/// [`IconAvailability::Invalid`]. Not for raw pixel buffers —
/// those are the decoder's to judge; pass its verdict to
/// [`icon_fallback`] directly.
pub fn classify_icon_bytes(bytes: Option<&[u8]>) -> IconAvailability {
    let Some(bytes) = bytes.filter(|b| !b.is_empty()) else {
        return IconAvailability::Missing;
    };
    let recognised = bytes.starts_with(&[0x89, b'P', b'N', b'G'])
        || bytes.starts_with(&[0xFF, 0xD8, 0xFF])
        || bytes.starts_with(b"GIF8")
        || (bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP");
    if recognised {
        IconAvailability::Available
    } else {
        IconAvailability::Invalid
    }
}

/// What to draw for an app icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconFallback {
    /// Draw the real (cached/rasterized) icon.
    UseRealIcon,
    /// Draw this placeholder instead of a blank/broken cell.
    Placeholder(PlaceholderIcon),
}

/// The fallback policy: real icon when available, initial-letter
/// placeholder when missing or invalid. Never blank.
pub fn icon_fallback(availability: IconAvailability, label: &str, package: &str) -> IconFallback {
    match availability {
        IconAvailability::Available => IconFallback::UseRealIcon,
        IconAvailability::Missing | IconAvailability::Invalid => {
            IconFallback::Placeholder(placeholder_for(label, package))
        }
    }
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in bytes {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Events that kill cache entries. Driven by `LauncherApps.Callback`
/// and settings changes; never by polling.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InvalidationEvent {
    PackageUpdated {
        package: String,
        profile: ProfileId,
    },
    PackageRemoved {
        package: String,
        profile: ProfileId,
    },
    ProfileRemoved {
        profile: ProfileId,
    },
    IconPackChanged,
    ShapeChanged,
    ThemeChanged,
    /// The icon pack updated to `new_version`. Against a plain
    /// [`IconKey`] (which carries no version) this conservatively
    /// affects everything; [`VersionedIconKey::is_invalidated_by`]
    /// narrows it to entries stamped with another version.
    IconPackVersionChanged {
        new_version: u64,
    },
    /// The launcher theme moved to `new_version`; same rule as
    /// [`InvalidationEvent::IconPackVersionChanged`].
    ThemeVersionChanged {
        new_version: u64,
    },
    /// Density/grid-size change: old sizes become dead weight.
    SizeChanged {
        new_size_px: u16,
    },
    /// Labels change, pixels do not. Exists so callers can route every
    /// platform event through one place and get a correct "no-op".
    LocaleChanged,
}

impl InvalidationEvent {
    pub fn affects(&self, key: &IconKey) -> bool {
        match self {
            InvalidationEvent::PackageUpdated { package, profile }
            | InvalidationEvent::PackageRemoved { package, profile } => {
                &key.app.package == package && key.app.profile == *profile
            }
            InvalidationEvent::ProfileRemoved { profile } => key.app.profile == *profile,
            InvalidationEvent::IconPackChanged
            | InvalidationEvent::ShapeChanged
            | InvalidationEvent::ThemeChanged
            | InvalidationEvent::IconPackVersionChanged { .. }
            | InvalidationEvent::ThemeVersionChanged { .. } => true,
            InvalidationEvent::SizeChanged { new_size_px } => key.size_px != *new_size_px,
            InvalidationEvent::LocaleChanged => false,
        }
    }
}

/// Rasterization request priority: visible home/dock first, then the
/// visible drawer window, then prefetch. Requests are deduplicated by
/// key keeping the highest priority.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum RequestPriority {
    Prefetch = 0,
    DrawerVisible = 1,
    HomeVisible = 2,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IconRequest {
    pub key: IconKey,
    pub priority: RequestPriority,
}

pub fn prioritize(requests: Vec<IconRequest>) -> Vec<IconRequest> {
    let mut best: HashMap<IconKey, RequestPriority> = HashMap::new();
    let mut order: Vec<IconKey> = Vec::new();
    for request in requests {
        match best.get(&request.key) {
            None => {
                order.push(request.key.clone());
                best.insert(request.key, request.priority);
            }
            Some(&existing) if request.priority > existing => {
                best.insert(request.key, request.priority);
            }
            _ => {}
        }
    }
    let mut out: Vec<IconRequest> = order
        .into_iter()
        .map(|key| IconRequest {
            priority: best[&key],
            key,
        })
        .collect();
    // Stable sort: priority desc, first-seen order within a priority.
    out.sort_by_key(|a| std::cmp::Reverse(a.priority));
    out
}

struct MemoryEntry {
    bytes: Vec<u8>,
    pinned: bool,
    last_used: u64,
}

/// Byte-budgeted LRU for rasterized icons. Pinned entries (home/dock)
/// are never evicted by pressure; `clear_unpinned` is the
/// onTrimMemory response.
pub struct MemoryIconCache {
    budget_bytes: usize,
    used_bytes: usize,
    clock: u64,
    entries: HashMap<IconKey, MemoryEntry>,
}

impl MemoryIconCache {
    pub fn new(budget_bytes: usize) -> MemoryIconCache {
        MemoryIconCache {
            budget_bytes,
            used_bytes: 0,
            clock: 0,
            entries: HashMap::new(),
        }
    }

    pub fn used_bytes(&self) -> usize {
        self.used_bytes
    }
    pub fn len(&self) -> usize {
        self.entries.len()
    }
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn get(&mut self, key: &IconKey) -> Option<&[u8]> {
        self.clock += 1;
        let clock = self.clock;
        let entry = self.entries.get_mut(key)?;
        entry.last_used = clock;
        Some(&entry.bytes)
    }

    pub fn contains(&self, key: &IconKey) -> bool {
        self.entries.contains_key(key)
    }

    /// Insert, evicting least-recently-used unpinned entries until it
    /// fits. Returns false (and stores nothing) when the icon alone
    /// exceeds the budget and is not pinned.
    pub fn insert(&mut self, key: IconKey, bytes: Vec<u8>, pinned: bool) -> bool {
        if !pinned && bytes.len() > self.budget_bytes {
            return false;
        }
        if let Some(old) = self.entries.remove(&key) {
            self.used_bytes -= old.bytes.len();
        }
        self.clock += 1;
        let clock = self.clock;
        self.used_bytes += bytes.len();
        self.entries.insert(
            key,
            MemoryEntry {
                bytes,
                pinned,
                last_used: clock,
            },
        );
        self.evict_to(self.budget_bytes);
        true
    }

    pub fn set_pinned(&mut self, key: &IconKey, pinned: bool) {
        if let Some(entry) = self.entries.get_mut(key) {
            entry.pinned = pinned;
        }
    }

    fn evict_to(&mut self, budget: usize) {
        while self.used_bytes > budget {
            let victim = self
                .entries
                .iter()
                .filter(|(_, e)| !e.pinned)
                .min_by_key(|(_, e)| e.last_used)
                .map(|(k, _)| k.clone());
            match victim {
                Some(key) => {
                    if let Some(entry) = self.entries.remove(&key) {
                        self.used_bytes -= entry.bytes.len();
                    }
                }
                None => break, // everything left is pinned
            }
        }
    }

    /// Drop unpinned entries until at most `budget` bytes remain.
    pub fn trim_to(&mut self, budget: usize) {
        self.evict_to(budget);
    }

    pub fn clear_unpinned(&mut self) {
        self.entries.retain(|_, e| e.pinned);
        self.used_bytes = self.entries.values().map(|e| e.bytes.len()).sum();
    }

    pub fn invalidate(&mut self, event: &InvalidationEvent) -> usize {
        let before = self.entries.len();
        self.entries.retain(|key, _| !event.affects(key));
        self.used_bytes = self.entries.values().map(|e| e.bytes.len()).sum();
        before - self.entries.len()
    }
}

/// One disk-cache file as seen by the eviction planner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiskEntryMeta {
    pub file_name: String,
    pub size_bytes: u64,
    pub last_access_unix: i64,
}

/// Pure eviction plan: oldest-access first until under budget.
/// Deterministic (name tie-break) so it is testable without a disk.
pub fn plan_disk_eviction(entries: &[DiskEntryMeta], budget_bytes: u64) -> Vec<String> {
    let total: u64 = entries.iter().map(|e| e.size_bytes).sum();
    if total <= budget_bytes {
        return Vec::new();
    }
    let mut sorted: Vec<&DiskEntryMeta> = entries.iter().collect();
    sorted.sort_by(|a, b| {
        a.last_access_unix
            .cmp(&b.last_access_unix)
            .then_with(|| a.file_name.cmp(&b.file_name))
    });
    let mut remaining = total;
    let mut evict = Vec::new();
    for entry in sorted {
        if remaining <= budget_bytes {
            break;
        }
        remaining -= entry.size_bytes;
        evict.push(entry.file_name.clone());
    }
    evict
}

/// Disk side: `cacheDir/icons`, atomic writes, mtime as last-access.
pub struct DiskIconCache {
    dir: PathBuf,
}

impl DiskIconCache {
    pub fn new(dir: impl Into<PathBuf>) -> DiskIconCache {
        DiskIconCache { dir: dir.into() }
    }

    pub fn path_for(&self, key: &IconKey) -> PathBuf {
        self.dir.join(key.file_name())
    }

    pub fn get(&self, key: &IconKey) -> Option<Vec<u8>> {
        fs::read(self.path_for(key)).ok()
    }

    pub fn put(&self, key: &IconKey, bytes: &[u8]) -> std::io::Result<()> {
        atomic_write(&self.path_for(key), bytes).map_err(|e| match e {
            crate::persist::PersistError::Io(io) => io,
            other => std::io::Error::other(other.to_string()),
        })
    }

    pub fn remove(&self, key: &IconKey) {
        let _ = fs::remove_file(self.path_for(key));
    }

    pub fn entries(&self) -> Vec<DiskEntryMeta> {
        let mut out = Vec::new();
        if let Ok(read_dir) = fs::read_dir(&self.dir) {
            for entry in read_dir.flatten() {
                if let Ok(meta) = entry.metadata() {
                    if meta.is_file() {
                        let last_access_unix = meta
                            .modified()
                            .ok()
                            .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
                            .map(|d| d.as_secs() as i64)
                            .unwrap_or(0);
                        out.push(DiskEntryMeta {
                            file_name: entry.file_name().to_string_lossy().into_owned(),
                            size_bytes: meta.len(),
                            last_access_unix,
                        });
                    }
                }
            }
        }
        out
    }

    /// Evict oldest files until under `budget_bytes`. Returns the
    /// number of files removed.
    pub fn enforce_budget(&self, budget_bytes: u64) -> usize {
        let plan = plan_disk_eviction(&self.entries(), budget_bytes);
        let mut removed = 0;
        for file_name in plan {
            // Only ever delete plain file names inside our own dir.
            if Path::new(&file_name).components().count() == 1
                && fs::remove_file(self.dir.join(&file_name)).is_ok()
            {
                removed += 1;
            }
        }
        removed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(pkg: &str) -> IconKey {
        IconKey {
            app: AppId::new(pkg, format!("{pkg}.Main"), ProfileId::PERSONAL).unwrap(),
            pack: None,
            shape: IconShape::Circle,
            themed: false,
            theme_fg: 0,
            theme_bg: 0,
            size_px: 192,
            app_version_code: 1,
            app_update_ms: 1000,
        }
    }

    #[test]
    fn key_changes_with_every_pixel_input() {
        let base = key("a.a");
        let mut other = base.clone();
        other.shape = IconShape::Square;
        assert_ne!(base.file_name(), other.file_name());
        let mut other = base.clone();
        other.app_version_code = 2;
        assert_ne!(base.file_name(), other.file_name());
        let mut other = base.clone();
        other.size_px = 144;
        assert_ne!(base.file_name(), other.file_name());
        // Unthemed keys ignore theme colours.
        let mut other = base.clone();
        other.theme_fg = 0xFF0000;
        assert_eq!(base.file_name(), other.file_name());
        other.themed = true;
        assert_ne!(base.file_name(), other.file_name());
    }

    #[test]
    fn invalidation_matrix() {
        let k = key("a.a");
        assert!(InvalidationEvent::PackageUpdated {
            package: "a.a".into(),
            profile: ProfileId::PERSONAL
        }
        .affects(&k));
        assert!(!InvalidationEvent::PackageUpdated {
            package: "a.a".into(),
            profile: ProfileId(10)
        }
        .affects(&k));
        assert!(!InvalidationEvent::LocaleChanged.affects(&k));
        assert!(InvalidationEvent::ShapeChanged.affects(&k));
        assert!(InvalidationEvent::SizeChanged { new_size_px: 144 }.affects(&k));
        assert!(!InvalidationEvent::SizeChanged { new_size_px: 192 }.affects(&k));
    }

    #[test]
    fn memory_lru_evicts_oldest_unpinned() {
        let mut cache = MemoryIconCache::new(300);
        cache.insert(key("a.a"), vec![0; 100], false);
        cache.insert(key("b.b"), vec![0; 100], true); // pinned
        cache.insert(key("c.c"), vec![0; 100], false);
        assert_eq!(cache.used_bytes(), 300);
        cache.get(&key("a.a")); // a now most-recent
        cache.insert(key("d.d"), vec![0; 100], false);
        assert!(cache.contains(&key("a.a")));
        assert!(cache.contains(&key("b.b")));
        assert!(!cache.contains(&key("c.c"))); // LRU victim
        assert!(cache.contains(&key("d.d")));
        cache.clear_unpinned();
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.used_bytes(), 100);
    }

    #[test]
    fn oversized_unpinned_refused_pinned_kept() {
        let mut cache = MemoryIconCache::new(100);
        assert!(!cache.insert(key("a.a"), vec![0; 200], false));
        assert!(cache.is_empty());
        assert!(cache.insert(key("a.a"), vec![0; 200], true));
        assert_eq!(cache.used_bytes(), 200);
    }

    #[test]
    fn invalidate_counts() {
        let mut cache = MemoryIconCache::new(10_000);
        cache.insert(key("a.a"), vec![0; 10], false);
        cache.insert(key("b.b"), vec![0; 10], false);
        let removed = cache.invalidate(&InvalidationEvent::PackageRemoved {
            package: "a.a".into(),
            profile: ProfileId::PERSONAL,
        });
        assert_eq!(removed, 1);
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.invalidate(&InvalidationEvent::LocaleChanged), 0);
    }

    #[test]
    fn prioritize_dedupes_and_orders() {
        let requests = vec![
            IconRequest {
                key: key("a.a"),
                priority: RequestPriority::Prefetch,
            },
            IconRequest {
                key: key("b.b"),
                priority: RequestPriority::DrawerVisible,
            },
            IconRequest {
                key: key("a.a"),
                priority: RequestPriority::HomeVisible,
            },
            IconRequest {
                key: key("c.c"),
                priority: RequestPriority::Prefetch,
            },
        ];
        let ordered = prioritize(requests);
        assert_eq!(ordered.len(), 3);
        assert_eq!(ordered[0].key.app.package, "a.a");
        assert_eq!(ordered[0].priority, RequestPriority::HomeVisible);
        assert_eq!(ordered[1].key.app.package, "b.b");
        assert_eq!(ordered[2].key.app.package, "c.c");
    }

    #[test]
    fn disk_eviction_plan_oldest_first() {
        let entries = vec![
            DiskEntryMeta {
                file_name: "new".into(),
                size_bytes: 100,
                last_access_unix: 300,
            },
            DiskEntryMeta {
                file_name: "old".into(),
                size_bytes: 100,
                last_access_unix: 100,
            },
            DiskEntryMeta {
                file_name: "mid".into(),
                size_bytes: 100,
                last_access_unix: 200,
            },
        ];
        assert!(plan_disk_eviction(&entries, 300).is_empty());
        assert_eq!(plan_disk_eviction(&entries, 150), vec!["old", "mid"]);
    }

    #[test]
    fn disk_cache_round_trip_and_budget() {
        let dir = std::env::temp_dir().join(format!("rustyhome-icons-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let cache = DiskIconCache::new(&dir);
        cache.put(&key("a.a"), &[1, 2, 3]).unwrap();
        cache.put(&key("b.b"), &[4; 50]).unwrap();
        assert_eq!(cache.get(&key("a.a")).unwrap(), vec![1, 2, 3]);
        assert_eq!(cache.entries().len(), 2);
        // Budget below total: something gets evicted.
        let removed = cache.enforce_budget(10);
        assert!(removed >= 1);
        cache.remove(&key("a.a"));
        assert!(cache.get(&key("a.a")).is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn placeholder_initial_and_stable_colour() {
        let p = placeholder_for("Mail", "com.example.mail");
        assert_eq!(p.initial, 'M');
        assert!(p.palette_index < PLACEHOLDER_PALETTE_SIZE);
        // Stable for the same package regardless of label.
        assert_eq!(
            placeholder_for("Poczta", "com.example.mail").palette_index,
            p.palette_index
        );
        // Diacritics and leading symbols.
        assert_eq!(placeholder_for("Źródło", "a.b").initial, 'Ź');
        assert_eq!(placeholder_for("  2048", "a.b").initial, '2');
        assert_eq!(placeholder_for("!Chat", "a.b").initial, 'C');
        // Empty label falls back to the package's last segment.
        assert_eq!(placeholder_for("", "com.example.mail").initial, 'M');
        assert_eq!(placeholder_for("", "").initial, '?');
        assert_eq!(placeholder_for("🎉", "").initial, '?');
    }

    #[test]
    fn fallback_policy_never_blank() {
        assert_eq!(
            icon_fallback(IconAvailability::Available, "Mail", "a.b"),
            IconFallback::UseRealIcon
        );
        for availability in [IconAvailability::Missing, IconAvailability::Invalid] {
            assert_eq!(
                icon_fallback(availability, "Mail", "a.b"),
                IconFallback::Placeholder(placeholder_for("Mail", "a.b"))
            );
        }
        assert_eq!(classify_icon_bytes(None), IconAvailability::Missing);
        assert_eq!(classify_icon_bytes(Some(&[])), IconAvailability::Missing);
        assert_eq!(
            classify_icon_bytes(Some(&[0x89, b'P', b'N', b'G', 1, 2])),
            IconAvailability::Available
        );
        assert_eq!(
            classify_icon_bytes(Some(b"RIFF....WEBP")),
            IconAvailability::Available
        );
        assert_eq!(
            classify_icon_bytes(Some(b"not an image")),
            IconAvailability::Invalid
        );
        assert_eq!(
            classify_icon_bytes(Some(&[0x89, b'P'])),
            IconAvailability::Invalid
        );
    }

    #[test]
    fn versioned_key_changes_with_pack_and_theme_version() {
        let base = key("a.a").with_versions(IconVersions::new(1, 1));
        let pack_bumped = key("a.a").with_versions(IconVersions::new(2, 1));
        let theme_bumped = key("a.a").with_versions(IconVersions::new(1, 2));
        assert_ne!(base.file_name(), pack_bumped.file_name());
        assert_ne!(base.file_name(), theme_bumped.file_name());
        assert_eq!(
            base.file_name(),
            key("a.a")
                .with_versions(IconVersions::new(1, 1))
                .file_name()
        );
        // Version events kill only differently-stamped entries.
        let event = InvalidationEvent::IconPackVersionChanged { new_version: 2 };
        assert!(base.is_invalidated_by(&event));
        assert!(!pack_bumped.is_invalidated_by(&event));
        let event = InvalidationEvent::ThemeVersionChanged { new_version: 1 };
        assert!(!base.is_invalidated_by(&event));
        assert!(theme_bumped.is_invalidated_by(&event));
        // Other events delegate to the plain key.
        assert!(base.is_invalidated_by(&InvalidationEvent::ShapeChanged));
        assert!(!base.is_invalidated_by(&InvalidationEvent::LocaleChanged));
        // Plain keys are conservatively affected by version events.
        assert!(InvalidationEvent::IconPackVersionChanged { new_version: 2 }.affects(&key("a.a")));
    }
}
