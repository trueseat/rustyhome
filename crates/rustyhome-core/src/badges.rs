//! Notification badge counts, keyed by package + profile.
//!
//! Pure in-memory state fed by the platform layer's notification
//! listener (opt-in, see `Settings::badges_enabled`). Counts are
//! never persisted and never leave the device; this module only
//! aggregates what the listener reports so the UI can draw a dot or
//! a number on an icon, and a summed badge on a folder.
//!
//! Identity is package + [`ProfileId`], matching the rest of the
//! core: the same package in the personal and work profiles has
//! independent counts and they must never be conflated. (The
//! platform layer converts its raw user id with `ProfileId(id)`.)

use crate::model::{AppId, ProfileId};
use std::collections::{BTreeMap, HashSet};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BadgeCounts {
    map: BTreeMap<(String, ProfileId), u32>,
}

impl BadgeCounts {
    pub fn new() -> BadgeCounts {
        BadgeCounts::default()
    }

    /// Replace all counts with a fresh snapshot from the listener.
    /// Zero counts are dropped (a zero badge is no badge); if a
    /// package+profile appears twice, the last entry wins.
    pub fn set_counts<I>(&mut self, counts: I)
    where
        I: IntoIterator<Item = (String, ProfileId, u32)>,
    {
        self.map.clear();
        for (package, profile, count) in counts {
            self.set(package, profile, count);
        }
    }

    /// Set one package+profile count; zero removes the entry.
    pub fn set(&mut self, package: impl Into<String>, profile: ProfileId, count: u32) {
        let key = (package.into(), profile);
        if count == 0 {
            self.map.remove(&key);
        } else {
            self.map.insert(key, count);
        }
    }

    pub fn count(&self, package: &str, profile: ProfileId) -> u32 {
        self.map
            .get(&(package.to_string(), profile))
            .copied()
            .unwrap_or(0)
    }

    pub fn count_for_app(&self, app: &AppId) -> u32 {
        self.count(&app.package, app.profile)
    }

    /// Summed badge for a set of apps (e.g. a folder's items).
    /// Distinct package+profile pairs count once even if several
    /// activities of the same app are in the slice, so a folder
    /// holding two activities of one app does not double its badge.
    /// Saturates instead of overflowing.
    pub fn total_for_apps(&self, apps: &[AppId]) -> u32 {
        let mut seen: HashSet<(&str, ProfileId)> = HashSet::new();
        let mut total: u32 = 0;
        for app in apps {
            if seen.insert((app.package.as_str(), app.profile)) {
                total = total.saturating_add(self.count_for_app(app));
            }
        }
        total
    }

    pub fn clear(&mut self) {
        self.map.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Number of package+profile pairs with a non-zero badge.
    pub fn len(&self) -> usize {
        self.map.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(pkg: &str, profile: i32) -> AppId {
        AppId::new(pkg, format!("{pkg}.Main"), ProfileId(profile)).unwrap()
    }

    #[test]
    fn set_counts_replaces_and_drops_zeros() {
        let mut badges = BadgeCounts::new();
        badges.set_counts([
            ("a.a".to_string(), ProfileId::PERSONAL, 3),
            ("b.b".to_string(), ProfileId::PERSONAL, 0),
            ("a.a".to_string(), ProfileId(10), 5),
        ]);
        assert_eq!(badges.count("a.a", ProfileId::PERSONAL), 3);
        assert_eq!(badges.count("a.a", ProfileId(10)), 5);
        assert_eq!(badges.count("b.b", ProfileId::PERSONAL), 0);
        assert_eq!(badges.count("missing.app", ProfileId::PERSONAL), 0);
        assert_eq!(badges.len(), 2);
        // A new snapshot replaces, it does not merge.
        badges.set_counts([("c.c".to_string(), ProfileId::PERSONAL, 1)]);
        assert_eq!(badges.count("a.a", ProfileId::PERSONAL), 0);
        assert_eq!(badges.len(), 1);
    }

    #[test]
    fn duplicate_key_last_wins_and_set_zero_removes() {
        let mut badges = BadgeCounts::new();
        badges.set_counts([
            ("a.a".to_string(), ProfileId::PERSONAL, 3),
            ("a.a".to_string(), ProfileId::PERSONAL, 7),
        ]);
        assert_eq!(badges.count("a.a", ProfileId::PERSONAL), 7);
        badges.set("a.a", ProfileId::PERSONAL, 0);
        assert!(badges.is_empty());
    }

    #[test]
    fn total_for_apps_dedupes_and_saturates() {
        let mut badges = BadgeCounts::new();
        badges.set_counts([
            ("a.a".to_string(), ProfileId::PERSONAL, u32::MAX),
            ("b.b".to_string(), ProfileId::PERSONAL, 2),
            ("a.a".to_string(), ProfileId(10), 4),
        ]);
        let other_activity = AppId::new("a.a", "a.a.Other", ProfileId::PERSONAL).unwrap();
        let apps = vec![
            app("a.a", 0),
            other_activity,
            app("b.b", 0),
            app("a.a", 10),
            app("no.badge", 0),
        ];
        assert_eq!(badges.total_for_apps(&apps), u32::MAX);
        assert_eq!(badges.total_for_apps(&apps[2..]), 6);
        assert_eq!(badges.total_for_apps(&[]), 0);
        badges.clear();
        assert!(badges.is_empty());
        assert_eq!(badges.total_for_apps(&apps), 0);
    }
}
