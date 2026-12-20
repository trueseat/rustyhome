//! inc2 quality track: hardening/property tests for invariants the
//! earlier suites (`property.rs`, `hardening.rs`, `m3_core.rs`,
//! `inc_gesture_rebind.rs`, plus the unit tests inside `src/`) do not
//! already pin down, and the expanded host perf harness.
//!
//! Covered here, deliberately avoiding re-asserting existing tests:
//!
//! - model: `folder_move_item` is a permutation (remove+insert, not a
//!   swap) with atomic rejection — the core contract a future folder
//!   reorder UI (0.6.0 placeholder in docs/DEVICE-TEST.md) relies on;
//!   `prune_profile` removes exactly one profile (placements,
//!   shortcuts, folder items, widgets) and is idempotent;
//!   `place_app_first_free` fills row-major around widgets and adds
//!   the minimum number of pages.
//! - backup: `preview_export` accounting (kept + excluded = original
//!   for placements/widgets/aliases/icon overrides), no excluded
//!   profile leaks into any preview field, the source state is not
//!   mutated, previewing a preview excludes nothing further, and
//!   `decode_export_bundle(encode_export_bundle(..))` reproduces the
//!   preview exactly (so the pre-export summary cannot lie).
//! - search: a smaller `limit` is always a prefix of a larger one
//!   (app-only and unified), scores are non-increasing, the empty
//!   query is drawer order with no extras, and index build/query
//!   results are invariant under input permutation.
//! - icon cache / icon pack / badges / gestures: random-operation
//!   invariants against a small model (pinned entries survive any
//!   unpinned flood; `prioritize` dedupes to max priority in stable
//!   order; `plan_disk_eviction` is shuffle-invariant and sufficient;
//!   `parse_appfilter` never panics and always returns capped,
//!   well-formed output; badge counts match a map model; every one
//!   of the 8^4 gesture configs round-trips through `gestures.txt`).
//!
//! The three `perf_*_host` tests are `#[ignore]`d and run only via
//! `scripts/perf/host-core.sh`. They print host medians/p95 for
//! spotting algorithmic regressions; they are not device numbers and
//! prove nothing about frame budgets (docs/PERFORMANCE.md §10).
//!
//! Zero dependencies, fixed seeds: every failure reproduces.

use rustyhome_core::badges::BadgeCounts;
use rustyhome_core::gestures::{GestureAction, GestureConfig};
use rustyhome_core::icon_cache::{
    plan_disk_eviction, prioritize, DiskEntryMeta, IconKey, IconRequest, InvalidationEvent,
    MemoryIconCache, RequestPriority,
};
use rustyhome_core::icon_pack::{parse_appfilter, MAX_APPFILTER_ENTRIES};
use rustyhome_core::model::*;
use rustyhome_core::persist::{
    decode_export_bundle, encode_export_bundle, encode_layout, preview_export, ExportOptions,
};
use rustyhome_core::search::{AliasStore, FolderSearchEntry, SearchIndex, ShortcutSearchEntry};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
    fn shuffle<T>(&mut self, xs: &mut [T]) {
        for i in (1..xs.len()).rev() {
            xs.swap(i, self.below(i + 1));
        }
    }
}

fn app(pkg: &str, profile: i32) -> AppId {
    AppId::new(pkg, format!("{pkg}.Main"), ProfileId(profile)).unwrap()
}

fn home(page: usize, col: u8, row: u8) -> Loc {
    Loc::Home { page, col, row }
}

/// Layout with one folder of `n` apps on page 0; returns (layout, id, items).
fn layout_with_folder(n: usize) -> (Layout, FolderId, Vec<AppId>) {
    let mut layout = Layout::new(GridSpec::default()).unwrap();
    let items: Vec<AppId> = (0..n)
        .map(|i| app(&format!("com.example.f{i}"), 0))
        .collect();
    layout.place_app(home(0, 0, 0), items[0].clone()).unwrap();
    layout.place_app(home(0, 1, 0), items[1].clone()).unwrap();
    layout
        .drop_on(home(0, 1, 0), home(0, 0, 0), "Folder")
        .unwrap();
    let id = *layout.folders.keys().next().unwrap();
    for item in &items[2..] {
        layout.folder_add(id, item.clone()).unwrap();
    }
    (layout, id, items)
}

// ---------- model: folder reorder ----------

#[test]
fn folder_move_item_is_remove_insert_permutation_with_atomic_rejection() {
    // Explicit semantics first: move 0 -> 2 shifts the middle items
    // left; it is not a swap of positions 0 and 2.
    let (mut layout, id, items) = layout_with_folder(5);
    layout.folder_move_item(id, 0, 2).unwrap();
    assert_eq!(
        layout.folders[&id].items,
        vec![
            items[1].clone(),
            items[2].clone(),
            items[0].clone(),
            items[3].clone(),
            items[4].clone()
        ]
    );
    // Moving to the same index is a no-op, and every move is
    // invertible by moving back.
    let before = layout.folders[&id].items.clone();
    layout.folder_move_item(id, 3, 3).unwrap();
    assert_eq!(layout.folders[&id].items, before);
    layout.folder_move_item(id, 4, 0).unwrap();
    layout.folder_move_item(id, 0, 4).unwrap();
    assert_eq!(layout.folders[&id].items, before);

    // Random moves: always a permutation of the original items,
    // layout stays valid and round-trips; out-of-range moves and
    // unknown folders are rejected leaving the encoding identical.
    for seed in 1..=30u64 {
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let n = 2 + rng.below(9);
        let (mut layout, id, items) = layout_with_folder(n);
        let settings = Settings::default();
        for step in 0..200 {
            let encoded_before = encode_layout(&layout, &settings);
            let from = rng.below(n + 2);
            let to = rng.below(n + 2);
            let target = if rng.below(16) == 0 {
                FolderId(999_999)
            } else {
                id
            };
            match layout.folder_move_item(target, from, to) {
                Ok(()) => {
                    assert_eq!(target, id, "seed {seed} step {step}");
                    assert!(from < n && to < n, "seed {seed} step {step}");
                    let mut sorted = layout.folders[&id].items.clone();
                    sorted.sort();
                    let mut expected = items.clone();
                    expected.sort();
                    assert_eq!(
                        sorted, expected,
                        "seed {seed} step {step}: not a permutation"
                    );
                    layout.validate().unwrap();
                }
                Err(_) => {
                    assert_eq!(
                        encode_layout(&layout, &settings),
                        encoded_before,
                        "seed {seed} step {step}: rejected move mutated the layout"
                    );
                }
            }
        }
    }
}

// ---------- model: prune_profile / place_app_first_free ----------

#[test]
fn prune_profile_removes_exactly_that_profile_and_is_idempotent() {
    let mut layout = Layout::new(GridSpec::default()).unwrap();
    // Personal app, work (10) app, private (11) shortcut, a folder
    // mixing profiles, a work-only folder (dissolves/removes), and
    // widgets in two profiles.
    layout
        .place_app(home(0, 0, 0), app("com.example.keep", 0))
        .unwrap();
    layout
        .place_app(home(0, 1, 0), app("com.example.work", 10))
        .unwrap();
    layout
        .place(
            Loc::Dock { slot: 0 },
            Placement::Shortcut(ShortcutPlacement {
                app: app("com.example.secret", 11),
                shortcut_id: "s1".into(),
                label: "Secret".into(),
            }),
        )
        .unwrap();
    layout
        .place_app(home(0, 2, 0), app("com.example.mix1", 0))
        .unwrap();
    layout
        .place_app(home(0, 3, 0), app("com.example.mix2", 0))
        .unwrap();
    layout
        .drop_on(home(0, 3, 0), home(0, 2, 0), "Mixed")
        .unwrap();
    let mixed = *layout.folders.keys().next().unwrap();
    layout
        .folder_add(mixed, app("com.example.mixwork", 10))
        .unwrap();
    // A folder that dissolves to its one personal item. (A folder
    // whose items are *all* pruned is the separate ignored
    // regression below: it currently leaves the dissolved survivor
    // behind.)
    layout
        .place_app(home(0, 0, 1), app("com.example.solo", 0))
        .unwrap();
    layout
        .place_app(home(0, 1, 1), app("com.example.only2", 10))
        .unwrap();
    layout
        .drop_on(home(0, 1, 1), home(0, 0, 1), "Dissolves")
        .unwrap();
    for (id, profile, col) in [(1, 0, 0u8), (2, 10, 2u8)] {
        layout
            .place_widget(WidgetPlacement {
                app_widget_id: id,
                provider_package: "com.example.clock".into(),
                provider_class: "com.example.clock.Clock".into(),
                profile: ProfileId(profile),
                page: 0,
                col,
                row: 3,
                span_cols: 2,
                span_rows: 1,
            })
            .unwrap();
    }
    let personal_before: BTreeSet<AppId> = [
        app("com.example.keep", 0),
        app("com.example.mix1", 0),
        app("com.example.mix2", 0),
        app("com.example.solo", 0),
    ]
    .into_iter()
    .collect();

    let report = layout.prune_profile(ProfileId(10));
    layout.validate().unwrap();
    assert_eq!(report.widgets_removed, 1);
    assert!(report.placements_removed >= 1, "{report:?}");
    assert!(report.folder_items_removed >= 1, "{report:?}");
    // Nothing of profile 10 remains anywhere; other profiles intact.
    for page in &layout.pages {
        for placement in page.cells.values() {
            match placement {
                Placement::App(a) => assert_ne!(a.profile, ProfileId(10)),
                Placement::Shortcut(s) => assert_ne!(s.app.profile, ProfileId(10)),
                Placement::Folder(_) => {}
            }
        }
    }
    for slot in layout.dock.iter().flatten() {
        match slot {
            Placement::App(a) => assert_ne!(a.profile, ProfileId(10)),
            Placement::Shortcut(s) => assert_ne!(s.app.profile, ProfileId(10)),
            Placement::Folder(_) => {}
        }
    }
    for folder in layout.folders.values() {
        assert!(folder.items.iter().all(|a| a.profile != ProfileId(10)));
    }
    assert!(layout.widgets.iter().all(|w| w.profile != ProfileId(10)));
    for kept in &personal_before {
        assert!(layout.contains_app(kept), "lost {kept:?}");
    }
    assert!(layout.contains_app(&app("com.example.secret", 11)));
    assert!(layout.contains_shortcut(&app("com.example.secret", 11), "s1"));

    // Idempotent: pruning again (or a profile that never existed)
    // removes nothing and changes nothing.
    let encoded = encode_layout(&layout, &Settings::default());
    assert_eq!(layout.prune_profile(ProfileId(10)), PruneReport::default());
    assert_eq!(layout.prune_profile(ProfileId(77)), PruneReport::default());
    assert_eq!(encode_layout(&layout, &Settings::default()), encoded);
}

/// Regression (found by this suite, 2026-12-18): when *every* item
/// of a folder is pruned, `prune_missing` removes items one by one;
/// removing the second-to-last dissolves the folder into the last
/// item — which is itself pruned — and the loop breaks, leaving
/// that app placed on the home screen. Same via `prune_profile`
/// (it delegates). Ignored until the core fix lands (this track may
/// only add tests); un-ignore it in the fixing change.
#[test]
fn regression_prune_folder_all_items_gone_leaves_nothing() {
    for mode in ["profile", "missing"] {
        let mut layout = Layout::new(GridSpec::default()).unwrap();
        layout
            .place_app(home(0, 0, 0), app("com.example.only1", 10))
            .unwrap();
        layout
            .place_app(home(0, 1, 0), app("com.example.only2", 10))
            .unwrap();
        layout
            .drop_on(home(0, 1, 0), home(0, 0, 0), "WorkOnly")
            .unwrap();
        layout
            .place_app(home(0, 2, 0), app("com.example.keep", 0))
            .unwrap();
        match mode {
            "profile" => {
                layout.prune_profile(ProfileId(10));
            }
            _ => {
                layout.prune_missing(&[app("com.example.keep", 0)].into_iter().collect());
            }
        }
        assert!(
            !layout.contains_app(&app("com.example.only1", 10)),
            "{mode}: dissolved survivor left placed"
        );
        assert!(
            !layout.contains_app(&app("com.example.only2", 10)),
            "{mode}"
        );
        assert!(layout.contains_app(&app("com.example.keep", 0)), "{mode}");
        assert!(layout.folders.is_empty(), "{mode}");
        layout.validate().unwrap();
    }
}

#[test]
fn place_app_first_free_fills_row_major_around_widgets_minimal_pages() {
    let grid = GridSpec {
        cols: 3,
        rows: 2,
        dock_slots: 1,
    };
    let mut layout = Layout::new(grid).unwrap();
    layout
        .place_widget(WidgetPlacement {
            app_widget_id: 1,
            provider_package: "com.example.clock".into(),
            provider_class: "com.example.clock.Clock".into(),
            profile: ProfileId::PERSONAL,
            page: 0,
            col: 1,
            row: 0,
            span_cols: 1,
            span_rows: 2,
        })
        .unwrap();
    // Page 0 free cells row-major: (0,0) (2,0) (0,1) (2,1); then a
    // new page is added only when page 0 is full.
    let locs: Vec<Loc> = (0..7)
        .map(|i| layout.place_app_first_free(app(&format!("com.example.a{i}"), 0)))
        .collect();
    assert_eq!(
        locs,
        vec![
            home(0, 0, 0),
            home(0, 2, 0),
            home(0, 0, 1),
            home(0, 2, 1),
            home(1, 0, 0),
            home(1, 1, 0),
            home(1, 2, 0),
        ]
    );
    assert_eq!(layout.pages.len(), 2);
    layout.validate().unwrap();
}

// ---------- backup: preview accounting ----------

fn preview_fixture() -> (Layout, Settings, AliasStore) {
    let mut layout = Layout::new(GridSpec::default()).unwrap();
    layout
        .place_app(home(0, 0, 0), app("com.example.keep", 0))
        .unwrap();
    layout
        .place_app(home(0, 1, 0), app("com.example.secret", 11))
        .unwrap();
    layout
        .place(
            Loc::Dock { slot: 0 },
            Placement::Shortcut(ShortcutPlacement {
                app: app("com.example.secret", 11),
                shortcut_id: "s1".into(),
                label: "Secret".into(),
            }),
        )
        .unwrap();
    // Folder kept after exclusion (2 personal + 1 excluded).
    layout
        .place_app(home(0, 2, 0), app("com.example.k1", 0))
        .unwrap();
    layout
        .place_app(home(0, 3, 0), app("com.example.k2", 0))
        .unwrap();
    layout
        .drop_on(home(0, 3, 0), home(0, 2, 0), "Kept")
        .unwrap();
    let kept = *layout.folders.keys().next().unwrap();
    layout
        .folder_add(kept, app("com.example.secret", 11))
        .unwrap();
    // Folder dissolved to its one personal item.
    layout
        .place_app(home(0, 0, 1), app("com.example.solo", 0))
        .unwrap();
    layout
        .place_app(home(0, 1, 1), app("com.example.secret2", 11))
        .unwrap();
    layout
        .drop_on(home(0, 1, 1), home(0, 0, 1), "Dissolves")
        .unwrap();
    // Folder removed entirely (all excluded).
    layout
        .place_app(home(0, 2, 1), app("com.example.secret3", 11))
        .unwrap();
    layout
        .place_app(home(0, 3, 1), app("com.example.secret4", 11))
        .unwrap();
    layout
        .drop_on(home(0, 3, 1), home(0, 2, 1), "Removed")
        .unwrap();
    for (id, profile, col) in [(1, 0, 0u8), (2, 11, 2u8)] {
        layout
            .place_widget(WidgetPlacement {
                app_widget_id: id,
                provider_package: "com.example.clock".into(),
                provider_class: "com.example.clock.Clock".into(),
                profile: ProfileId(profile),
                page: 0,
                col,
                row: 3,
                span_cols: 2,
                span_rows: 1,
            })
            .unwrap();
    }
    let mut settings = Settings::default();
    settings
        .icon_overrides
        .insert(app("com.example.keep", 0), "keep_icon".into());
    settings
        .icon_overrides
        .insert(app("com.example.secret", 11), "secret_icon".into());
    let mut aliases = AliasStore::new();
    aliases
        .set_aliases(app("com.example.keep", 0), &["keeper".to_string()])
        .unwrap();
    aliases
        .set_aliases(
            app("com.example.secret", 11),
            &["hidden".to_string(), "vault".to_string()],
        )
        .unwrap();
    (layout, settings, aliases)
}

fn placement_count(layout: &Layout) -> usize {
    layout.pages.iter().map(|p| p.cells.len()).sum::<usize>() + layout.dock.iter().flatten().count()
}

#[test]
fn preview_export_accounting_no_leaks_and_matches_encoded_bundle() {
    let (layout, settings, aliases) = preview_fixture();
    let source_before = encode_layout(&layout, &settings);
    let gestures = GestureConfig {
        double_tap_empty: GestureAction::OpenSettings,
        ..GestureConfig::default()
    };

    for (include_widgets, include_aliases) in [(true, true), (false, true), (true, false)] {
        let options = ExportOptions {
            excluded_profiles: [ProfileId(11)].into_iter().collect(),
            include_widgets,
            include_aliases,
            gestures: Some(gestures),
        };
        let preview = preview_export(&layout, &settings, &aliases, &options).unwrap();
        preview.layout.validate().unwrap();
        assert!(preview.layout.widgets.is_empty());
        assert_eq!(preview.gestures, Some(gestures));

        // Accounting: kept + excluded = original, per category.
        // Placements: secret app + secret shortcut + removed folder
        // are excluded; the dissolved folder still occupies its cell.
        assert_eq!(preview.excluded_placements, 3);
        assert_eq!(
            placement_count(&preview.layout) + preview.excluded_placements,
            placement_count(&layout)
        );
        assert_eq!(preview.excluded_folder_items, 1 + 1 + 2);
        assert_eq!(preview.widgets.len() + preview.excluded_widgets, 2);
        assert_eq!(preview.widgets.len(), if include_widgets { 1 } else { 0 });
        assert_eq!(
            preview.aliases.total_aliases() + preview.excluded_aliases,
            aliases.total_aliases()
        );
        assert_eq!(
            preview.settings.icon_overrides.len() + preview.excluded_icon_overrides,
            settings.icon_overrides.len()
        );

        // No excluded-profile trace in any preview field.
        for page in &preview.layout.pages {
            for placement in page.cells.values() {
                match placement {
                    Placement::App(a) => assert_ne!(a.profile, ProfileId(11)),
                    Placement::Shortcut(s) => assert_ne!(s.app.profile, ProfileId(11)),
                    Placement::Folder(_) => {}
                }
            }
        }
        for folder in preview.layout.folders.values() {
            assert!(folder.items.iter().all(|a| a.profile != ProfileId(11)));
        }
        assert!(preview.widgets.iter().all(|w| w.profile != ProfileId(11)));
        assert!(preview
            .settings
            .icon_overrides
            .keys()
            .all(|a| a.profile != ProfileId(11)));
        assert!(preview
            .aliases
            .iter()
            .all(|(a, _)| a.profile != ProfileId(11)));
        // The dissolved folder's survivor is a plain placement.
        assert!(preview.layout.contains_app(&app("com.example.solo", 0)));

        // The encoded bundle decodes to exactly the preview: the
        // summary the user saw is the backup they get. Encoding is
        // also deterministic for identical inputs + timestamp.
        let text =
            encode_export_bundle(&layout, &settings, &aliases, &options, 1_700_000_000).unwrap();
        let again =
            encode_export_bundle(&layout, &settings, &aliases, &options, 1_700_000_000).unwrap();
        assert_eq!(text, again);
        let bundle = decode_export_bundle(&text).unwrap();
        assert_eq!(bundle.layout, preview.layout);
        assert_eq!(bundle.settings, preview.settings);
        assert_eq!(bundle.aliases, preview.aliases);
        assert_eq!(bundle.widgets, preview.widgets);
        assert_eq!(bundle.gestures, preview.gestures);

        // Previewing the preview excludes nothing further (widgets
        // already travel as specs, so they are not re-counted).
        let second = preview_export(
            &preview.layout,
            &preview.settings,
            &preview.aliases,
            &options,
        )
        .unwrap();
        assert_eq!(second.excluded_placements, 0);
        assert_eq!(second.excluded_folder_items, 0);
        assert_eq!(second.excluded_aliases, 0);
        assert_eq!(second.excluded_icon_overrides, 0);
        assert_eq!(second.layout, preview.layout);
        assert_eq!(second.settings, preview.settings);
        assert_eq!(second.aliases, preview.aliases);
    }
    // Preview/export never mutate the source state.
    assert_eq!(encode_layout(&layout, &settings), source_before);
}

// ---------- search invariants ----------

fn synthetic_index(n: usize) -> (Vec<AppEntry>, SearchIndex) {
    let words = [
        "mail", "maps", "music", "notes", "photo", "bank", "chat", "clock", "files", "news",
    ];
    let entries: Vec<AppEntry> = (0..n)
        .map(|i| {
            let mut entry = AppEntry::new(
                app(&format!("com.example.app{i}"), (i % 3) as i32 * 10),
                format!("{} {}", words[i % words.len()], i),
            );
            if i % 7 == 0 {
                entry.aliases.push(format!("alias{i}"));
            }
            entry
        })
        .collect();
    let shortcuts: Vec<ShortcutSearchEntry> = (0..n / 5)
        .map(|i| {
            ShortcutSearchEntry::new(
                entries[i * 5].app.clone(),
                format!("sc{i}"),
                format!("mail shortcut {i}"),
            )
            .unwrap()
        })
        .collect();
    let folders: Vec<FolderSearchEntry> = (0..12)
        .map(|i| FolderSearchEntry::new(FolderId(i + 1), format!("music folder {i}")).unwrap())
        .collect();
    let index = SearchIndex::build_with_extras(
        &entries,
        &shortcuts,
        &folders,
        DrawerSort::ProfileThenAlphabetical,
    );
    (entries, index)
}

#[test]
fn search_limit_is_prefix_scores_sorted_empty_query_is_drawer() {
    let (_entries, index) = synthetic_index(300);
    let mut rng = Rng(0xC0FF_EE11);
    let queries = [
        "",
        " ",
        "m",
        "ma",
        "mail",
        "music 1",
        "alias",
        "zzz-no-hit",
        "com example",
        "1",
        "folder",
        "shortcut",
    ];
    for _ in 0..40 {
        let query = queries[rng.below(queries.len())];
        let full = index.query(query, 0);
        let full_all = index.query_all(query, 0);
        for limit in [1usize, 2, 5, 17, 64, 10_000] {
            let capped = index.query(query, limit);
            assert_eq!(capped.len(), full.len().min(limit), "query {query:?}");
            assert_eq!(
                capped,
                full[..capped.len()],
                "query {query:?} limit {limit}"
            );
            let capped_all = index.query_all(query, limit);
            assert_eq!(
                capped_all,
                full_all[..capped_all.len()],
                "query_all {query:?} limit {limit}"
            );
        }
        assert!(
            full.windows(2).all(|w| w[0].score >= w[1].score),
            "scores not non-increasing for {query:?}"
        );
        assert!(
            full_all.windows(2).all(|w| w[0].score >= w[1].score),
            "unified scores not non-increasing for {query:?}"
        );
        // App-only results are exactly the app hits of the unified
        // results, in the same relative order.
        let apps_from_all: Vec<_> = full_all
            .iter()
            .filter(|hit| hit.target.is_app())
            .map(|hit| hit.target.app().unwrap().clone())
            .collect();
        let apps_only: Vec<_> = full.iter().map(|hit| hit.app.clone()).collect();
        assert_eq!(apps_only, apps_from_all, "query {query:?}");
    }
    // Empty query: drawer order, score 0, apps only even unified.
    let drawer = index.drawer();
    assert_eq!(drawer.len(), 300);
    let empty = index.query_all("", 0);
    assert_eq!(empty.len(), drawer.len());
    assert!(empty
        .iter()
        .all(|hit| hit.score == 0 && hit.target.is_app()));
    assert_eq!(
        empty
            .iter()
            .map(|hit| hit.target.app().unwrap().clone())
            .collect::<Vec<_>>(),
        drawer
    );
    // ProfileThenAlphabetical: profiles grouped in ascending order.
    let profiles: Vec<i32> = drawer.iter().map(|a| a.profile.0).collect();
    assert!(profiles.windows(2).all(|w| w[0] <= w[1]), "{profiles:?}");
}

#[test]
fn search_index_is_invariant_under_input_permutation() {
    let (entries, index) = synthetic_index(200);
    let mut rng = Rng(42);
    for _ in 0..10 {
        let mut shuffled = entries.clone();
        rng.shuffle(&mut shuffled);
        let rebuilt = SearchIndex::build(&shuffled, DrawerSort::ProfileThenAlphabetical);
        assert_eq!(rebuilt.drawer(), index.drawer());
        for query in ["mail", "m", "notes 3", "alias"] {
            assert_eq!(rebuilt.query(query, 0), index.query(query, 0));
        }
    }
}

// ---------- icon cache / pack / badges / gestures ----------

fn icon_key(i: usize, profile: i32) -> IconKey {
    IconKey {
        app: app(&format!("com.example.icon{i}"), profile),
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
fn memory_icon_cache_pinned_survive_unpinned_flood_and_budget_holds() {
    for seed in 1..=20u64 {
        let mut rng = Rng(seed.wrapping_mul(0x2545_F491) | 1);
        let budget = 4_096usize;
        let mut cache = MemoryIconCache::new(budget);
        // Fixed size per key so the pinned total is known exactly.
        let size_of = |i: usize| 64 + (i * 37) % 448;
        let mut pinned: HashMap<usize, Vec<u8>> = HashMap::new();
        for step in 0..400 {
            let i = rng.below(48);
            match rng.below(6) {
                0 => {
                    // Pin a bounded subset (total stays under budget).
                    if pinned.len() < 4 && !pinned.contains_key(&i) {
                        let bytes = vec![i as u8; size_of(i)];
                        assert!(cache.insert(icon_key(i, 0), bytes.clone(), true));
                        pinned.insert(i, bytes);
                    }
                }
                1..=3 => {
                    let bytes = vec![i as u8; size_of(i)];
                    let was_pinned = pinned.contains_key(&i);
                    // Re-inserting a pinned key unpinned would unpin
                    // it; the shell never does that, so neither do we.
                    if !was_pinned {
                        cache.insert(icon_key(i, 0), bytes, false);
                    }
                }
                4 => {
                    let _ = cache.get(&icon_key(i, 0));
                }
                _ => {
                    // Locale invalidation is a documented no-op.
                    let len_before = cache.len();
                    assert_eq!(cache.invalidate(&InvalidationEvent::LocaleChanged), 0);
                    assert_eq!(cache.len(), len_before);
                }
            }
            let pinned_total: usize = pinned.values().map(|b| b.len()).sum();
            assert!(
                cache.used_bytes() <= budget.max(pinned_total),
                "seed {seed} step {step}: used {} budget {budget} pinned {pinned_total}",
                cache.used_bytes()
            );
            for (i, bytes) in &pinned {
                assert!(
                    cache.contains(&icon_key(*i, 0)),
                    "seed {seed}: pinned {i} evicted"
                );
                assert_eq!(cache.get(&icon_key(*i, 0)), Some(bytes.as_slice()));
            }
        }
        // Trimming to zero / clearing unpinned leaves exactly pinned.
        cache.trim_to(0);
        assert_eq!(cache.len(), pinned.len());
        assert_eq!(
            cache.used_bytes(),
            pinned.values().map(|b| b.len()).sum::<usize>()
        );
        // Profile invalidation removes exactly that profile's entries.
        let mut cache = MemoryIconCache::new(1_000_000);
        for i in 0..10 {
            cache.insert(icon_key(i, 0), vec![0; 10], false);
            cache.insert(icon_key(i, 10), vec![0; 10], false);
        }
        assert_eq!(
            cache.invalidate(&InvalidationEvent::ProfileRemoved {
                profile: ProfileId(10)
            }),
            10
        );
        assert_eq!(cache.len(), 10);
        assert_eq!(cache.used_bytes(), 100);
    }
}

#[test]
fn prioritize_and_disk_eviction_properties_under_random_inputs() {
    let mut rng = Rng(0x0BAD_C0DE);
    for _ in 0..200 {
        // prioritize: one entry per key at its max priority, sorted
        // by priority descending, first-seen order within a priority.
        let requests: Vec<IconRequest> = (0..rng.below(60))
            .map(|_| IconRequest {
                key: icon_key(rng.below(12), 0),
                priority: match rng.below(3) {
                    0 => RequestPriority::Prefetch,
                    1 => RequestPriority::DrawerVisible,
                    _ => RequestPriority::HomeVisible,
                },
            })
            .collect();
        let mut best: HashMap<String, RequestPriority> = HashMap::new();
        let mut first_seen: Vec<String> = Vec::new();
        for request in &requests {
            let name = request.key.app.package.clone();
            if !best.contains_key(&name) {
                first_seen.push(name.clone());
            }
            let entry = best.entry(name).or_insert(request.priority);
            *entry = (*entry).max(request.priority);
        }
        let ordered = prioritize(requests);
        assert_eq!(ordered.len(), best.len());
        let mut seen = HashSet::new();
        for request in &ordered {
            assert!(
                seen.insert(request.key.app.package.clone()),
                "duplicate key"
            );
            assert_eq!(best[&request.key.app.package], request.priority);
        }
        assert!(ordered.windows(2).all(|w| w[0].priority >= w[1].priority));
        // Stability: within one priority, first-seen order.
        for priority in [
            RequestPriority::HomeVisible,
            RequestPriority::DrawerVisible,
            RequestPriority::Prefetch,
        ] {
            let got: Vec<&str> = ordered
                .iter()
                .filter(|r| r.priority == priority)
                .map(|r| r.key.app.package.as_str())
                .collect();
            let want: Vec<&str> = first_seen
                .iter()
                .filter(|name| best[*name] == priority)
                .map(|name| name.as_str())
                .collect();
            assert_eq!(got, want);
        }

        // plan_disk_eviction: sufficient, minimal-prefix (evicting
        // one fewer would stay over budget), oldest first, and
        // invariant under input shuffling.
        let entries: Vec<DiskEntryMeta> = (0..rng.below(40))
            .map(|i| DiskEntryMeta {
                file_name: format!("icon-{i:03}.webp"),
                size_bytes: (rng.below(500) + 1) as u64,
                last_access_unix: rng.below(10) as i64, // many ties
            })
            .collect();
        let total: u64 = entries.iter().map(|e| e.size_bytes).sum();
        let budget = rng.below((total + 100).max(1) as usize) as u64;
        let plan = plan_disk_eviction(&entries, budget);
        let by_name: HashMap<&str, &DiskEntryMeta> =
            entries.iter().map(|e| (e.file_name.as_str(), e)).collect();
        assert_eq!(plan.len(), plan.iter().collect::<HashSet<_>>().len());
        let evicted: u64 = plan
            .iter()
            .map(|name| by_name[name.as_str()].size_bytes)
            .sum();
        assert!(total - evicted <= budget, "plan insufficient");
        if let Some(last) = plan.last() {
            assert!(
                total - (evicted - by_name[last.as_str()].size_bytes) > budget,
                "plan evicts more than needed"
            );
        }
        let order: Vec<(i64, &str)> = plan
            .iter()
            .map(|name| (by_name[name.as_str()].last_access_unix, name.as_str()))
            .collect();
        assert!(order.windows(2).all(|w| w[0] <= w[1]), "not oldest-first");
        let mut shuffled = entries.clone();
        rng.shuffle(&mut shuffled);
        assert_eq!(plan_disk_eviction(&shuffled, budget), plan);
    }
}

#[test]
fn appfilter_fuzz_output_always_capped_and_well_formed() {
    let alphabet: Vec<char> = "<>/=\"'abitemconpdrwlsf-_.{} &;#x0123456789\t\n"
        .chars()
        .collect();
    let mut rng = Rng(0xFEED_FACE);
    let check = |xml: &str| {
        let filter = parse_appfilter(xml);
        assert!(filter.mapping.len() <= MAX_APPFILTER_ENTRIES);
        assert!(
            filter.scale.is_finite() && filter.scale > 0.0 && filter.scale <= 4.0,
            "scale {} for {xml:?}",
            filter.scale
        );
        for (component, drawable) in &filter.mapping {
            assert!(component.contains('/'), "{component:?}");
            assert!(!component.contains(char::is_whitespace), "{component:?}");
            assert!(
                !drawable.is_empty() && drawable.len() <= 256,
                "{drawable:?}"
            );
            assert!(
                !drawable.contains(char::is_whitespace) && !drawable.contains('/'),
                "{drawable:?}"
            );
            assert_eq!(filter.drawable_for(component), Some(drawable.as_str()));
        }
        for name in [&filter.iconback, &filter.iconmask, &filter.iconupon]
            .into_iter()
            .flatten()
        {
            assert!(!name.is_empty() && !name.contains('/'), "{name:?}");
        }
    };
    for _ in 0..2_000 {
        let len = rng.below(300);
        let xml: String = (0..len)
            .map(|_| alphabet[rng.below(alphabet.len())])
            .collect();
        check(&xml);
    }
    // Every truncation of a realistic file (untrusted third-party
    // input can end anywhere) is safe too.
    let sample = "<resources><iconback img1=\"back\" /><scale factor=\"0.8\" />\
        <item component=\"ComponentInfo{com.example.mail/.Main}\" drawable=\"mail\" />\
        <item component=\"ComponentInfo{a.b/a.b.Main}\" drawable=\"a&amp;b\" /></resources>";
    for end in 0..=sample.len() {
        if sample.is_char_boundary(end) {
            check(&sample[..end]);
        }
    }
    // Entity-smuggled whitespace/slash in a drawable is rejected,
    // not decoded into a path.
    let filter = parse_appfilter(
        "<item component=\"ComponentInfo{a.b/a.b.Main}\" drawable=\"x&#47;y\" />\
         <item component=\"ComponentInfo{c.d/c.d.Main}\" drawable=\"x&#32;y\" />",
    );
    assert!(filter.is_empty(), "{filter:?}");
}

#[test]
fn badge_counts_random_ops_match_map_model() {
    let mut rng = Rng(0x5EED);
    let mut badges = BadgeCounts::new();
    let mut model: BTreeMap<(String, i32), u32> = BTreeMap::new();
    for step in 0..1_000 {
        match rng.below(4) {
            0 => {
                let pkg = format!("com.example.p{}", rng.below(8));
                let profile = [0, 10, 11][rng.below(3)];
                let count = [0, 1, 3, u32::MAX][rng.below(4)];
                badges.set(pkg.clone(), ProfileId(profile), count);
                if count == 0 {
                    model.remove(&(pkg, profile));
                } else {
                    model.insert((pkg, profile), count);
                }
            }
            1 => {
                // Snapshot replace, duplicates last-wins, zeros drop.
                let snapshot: Vec<(String, ProfileId, u32)> = (0..rng.below(10))
                    .map(|_| {
                        (
                            format!("com.example.p{}", rng.below(8)),
                            ProfileId([0, 10, 11][rng.below(3)]),
                            [0, 2, 5][rng.below(3)],
                        )
                    })
                    .collect();
                model.clear();
                for (pkg, profile, count) in &snapshot {
                    if *count == 0 {
                        model.remove(&(pkg.clone(), profile.0));
                    } else {
                        model.insert((pkg.clone(), profile.0), *count);
                    }
                }
                badges.set_counts(snapshot);
            }
            2 => {
                badges.clear();
                model.clear();
            }
            _ => {}
        }
        assert_eq!(badges.len(), model.len(), "step {step}");
        assert_eq!(badges.is_empty(), model.is_empty(), "step {step}");
        for i in 0..8 {
            for profile in [0, 10, 11] {
                let pkg = format!("com.example.p{i}");
                assert_eq!(
                    badges.count(&pkg, ProfileId(profile)),
                    model.get(&(pkg, profile)).copied().unwrap_or(0),
                    "step {step}"
                );
            }
        }
        // Folder total: distinct package+profile once, saturating.
        let apps: Vec<AppId> = (0..rng.below(12))
            .map(|_| {
                app(
                    &format!("com.example.p{}", rng.below(8)),
                    [0, 10, 11][rng.below(3)],
                )
            })
            .collect();
        let mut seen = HashSet::new();
        let mut want = 0u32;
        for a in &apps {
            if seen.insert((a.package.clone(), a.profile.0)) {
                want = want.saturating_add(
                    model
                        .get(&(a.package.clone(), a.profile.0))
                        .copied()
                        .unwrap_or(0),
                );
            }
        }
        assert_eq!(badges.total_for_apps(&apps), want, "step {step}");
    }
}

#[test]
fn gesture_configs_exhaustive_text_round_trip_and_fuzz_decode() {
    // All ALL^4 configs of the original four gestures (newer
    // fields at defaults) survive gestures.txt encode/decode, and the
    // encoding is canonical (decode then re-encode is identity).
    for a in GestureAction::ALL {
        for b in GestureAction::ALL {
            for c in GestureAction::ALL {
                for d in GestureAction::ALL {
                    let config = GestureConfig {
                        swipe_up: a,
                        swipe_down: b,
                        double_tap_empty: c,
                        long_press_empty: d,
                        ..GestureConfig::default()
                    };
                    let text = config.encode_text();
                    assert_eq!(GestureConfig::decode_text(&text), config);
                    assert_eq!(GestureConfig::decode_text(&text).encode_text(), text);
                }
            }
        }
    }
    // `next` cycles through all actions and returns to the start.
    for start in GestureAction::ALL {
        let mut seen = Vec::new();
        let mut current = start;
        for _ in 0..GestureAction::ALL.len() {
            seen.push(current);
            current = current.next();
        }
        assert_eq!(current, start);
        seen.sort_by_key(|action| action.as_str());
        seen.dedup();
        assert_eq!(seen.len(), GestureAction::ALL.len());
    }
    // Fuzzed gestures.txt: never panics, and whatever it decodes to
    // re-encodes to a canonical file that decodes to itself.
    let mut rng = Rng(0x6E57);
    let fragments = [
        "swipe_up=",
        "swipe_down=",
        "double_tap_empty=",
        "long_press_empty=",
        "drawer",
        "search",
        "bogus",
        "=",
        "\n",
        " ",
        "notifications",
        "future=drawer\n",
        "\u{0}",
    ];
    for _ in 0..2_000 {
        let text: String = (0..rng.below(24))
            .map(|_| fragments[rng.below(fragments.len())])
            .collect();
        let decoded = GestureConfig::decode_text(&text);
        assert_eq!(
            GestureConfig::decode_text(&decoded.encode_text()),
            decoded,
            "{text:?}"
        );
    }
}

// ---------- host perf harness (ignored; scripts/perf/host-core.sh) ----------

fn report(name: &str, mut samples_us: Vec<u128>) {
    samples_us.sort_unstable();
    let median = samples_us[samples_us.len() / 2];
    let p95 = samples_us[(samples_us.len() * 95 / 100).min(samples_us.len() - 1)];
    println!(
        "perf {name} median_us={median} p95_us={p95} runs={}",
        samples_us.len()
    );
}

fn timed<T>(runs: usize, mut f: impl FnMut() -> T) -> Vec<u128> {
    // One warmup run, then timed runs; result is black-boxed so the
    // optimiser cannot delete the work.
    std::hint::black_box(f());
    (0..runs)
        .map(|_| {
            let start = std::time::Instant::now();
            std::hint::black_box(f());
            start.elapsed().as_micros()
        })
        .collect()
}

#[test]
#[ignore = "host perf harness; run via scripts/perf/host-core.sh"]
fn perf_layout_host() {
    // A large-but-plausible layout: 10 pages, ~180 placements,
    // folders, widgets, dock.
    let mut layout = Layout::new(GridSpec::default()).unwrap();
    for i in 0..180 {
        layout.place_app_first_free(app(&format!("com.example.app{i}"), 0));
    }
    for page in 0..3 {
        layout
            .place_widget(WidgetPlacement {
                app_widget_id: page + 1,
                provider_package: "com.example.clock".into(),
                provider_class: "com.example.clock.Clock".into(),
                profile: ProfileId::PERSONAL,
                page: page as usize,
                col: 0,
                row: 4,
                span_cols: 2,
                span_rows: 1,
            })
            .ok();
    }
    let (folder_layout, folder_id, _items) = layout_with_folder(60);
    let settings = Settings::default();
    let encoded = encode_layout(&layout, &settings);
    let installed: HashSet<AppId> = (0..90)
        .map(|i| app(&format!("com.example.app{i}"), 0))
        .collect();

    report("layout_validate_180", timed(200, || layout.validate()));
    report(
        "layout_encode_180",
        timed(100, || encode_layout(&layout, &settings).len()),
    );
    report(
        "layout_decode_180",
        timed(100, || {
            rustyhome_core::persist::decode_layout(&encoded)
                .map(|(l, _)| l.pages.len())
                .unwrap_or(0)
        }),
    );
    report(
        "layout_resize_grid_clone_180",
        timed(50, || {
            let mut clone = layout.clone();
            clone
                .resize_grid(GridSpec {
                    cols: 5,
                    rows: 6,
                    dock_slots: 5,
                })
                .map(|()| clone.pages.len())
                .unwrap_or(0)
        }),
    );
    report(
        "layout_prune_missing_half_clone_180",
        timed(50, || {
            let mut clone = layout.clone();
            clone.prune_missing(&installed).placements_removed
        }),
    );
    report(
        "folder_move_item_60",
        timed(200, || {
            let mut clone = folder_layout.clone();
            for i in 0..60 {
                let _ = clone.folder_move_item(folder_id, i, 59 - i);
            }
            clone.folders[&folder_id].items.len()
        }),
    );
    report(
        "layout_place_first_free_180",
        timed(50, || {
            let mut fresh = Layout::new(GridSpec::default()).unwrap();
            for i in 0..180 {
                fresh.place_app_first_free(app(&format!("com.example.app{i}"), 0));
            }
            fresh.pages.len()
        }),
    );
}

#[test]
#[ignore = "host perf harness; run via scripts/perf/host-core.sh"]
fn perf_search_host_1000_apps() {
    let (entries, index) = synthetic_index(1000);
    report(
        "search_build_1000",
        timed(50, || {
            SearchIndex::build(&entries, DrawerSort::ProfileThenAlphabetical).len()
        }),
    );
    for (name, query) in [
        ("search_query_1char_1000", "m"),
        ("search_query_prefix_1000", "mail"),
        ("search_query_multi_token_1000", "music 42"),
        ("search_query_no_match_1000", "zzzqqq"),
        ("search_query_all_extras_1000", "mail"),
    ] {
        if name.contains("query_all") {
            report(name, timed(200, || index.query_all(query, 50).len()));
        } else {
            report(name, timed(200, || index.query(query, 50).len()));
        }
    }
    report(
        "search_session_typing_1000",
        timed(100, || {
            let mut session = rustyhome_core::search::SearchSession::new(&index);
            let mut total = 0;
            for query in ["m", "ma", "mai", "mail", "mail ", "mail 1", "mail 12"] {
                total += session.query(query, 50).len();
            }
            total
        }),
    );
}

#[test]
#[ignore = "host perf harness; run via scripts/perf/host-core.sh"]
fn perf_icon_cache_host() {
    let keys: Vec<IconKey> = (0..500).map(|i| icon_key(i, (i % 2) as i32 * 10)).collect();
    report(
        "icon_key_file_name_500",
        timed(200, || {
            keys.iter().map(|k| k.file_name().len()).sum::<usize>()
        }),
    );
    report(
        "icon_cache_insert_get_500",
        timed(50, || {
            let mut cache = MemoryIconCache::new(24 * 1024 * 1024);
            for (i, key) in keys.iter().enumerate() {
                cache.insert(key.clone(), vec![0u8; 4096], i < 20);
            }
            let mut hits = 0;
            for key in &keys {
                if cache.get(key).is_some() {
                    hits += 1;
                }
            }
            hits
        }),
    );
    report(
        "icon_cache_invalidate_profile_500",
        timed(100, || {
            let mut cache = MemoryIconCache::new(24 * 1024 * 1024);
            for key in &keys {
                cache.insert(key.clone(), vec![0u8; 1024], false);
            }
            cache.invalidate(&InvalidationEvent::ProfileRemoved {
                profile: ProfileId(10),
            })
        }),
    );
    let requests: Vec<IconRequest> = (0..2000)
        .map(|i| IconRequest {
            key: keys[i % keys.len()].clone(),
            priority: match i % 3 {
                0 => RequestPriority::Prefetch,
                1 => RequestPriority::DrawerVisible,
                _ => RequestPriority::HomeVisible,
            },
        })
        .collect();
    report(
        "icon_prioritize_2000",
        timed(100, || prioritize(requests.clone()).len()),
    );
    let disk: Vec<DiskEntryMeta> = (0..5000)
        .map(|i| DiskEntryMeta {
            file_name: format!("icon-{i:016x}-192.webp"),
            size_bytes: 8192,
            last_access_unix: i as i64,
        })
        .collect();
    report(
        "icon_plan_disk_eviction_5000",
        timed(100, || plan_disk_eviction(&disk, 24 * 1024 * 1024).len()),
    );
    let mut xml = String::from("<resources>");
    for i in 0..5000 {
        xml.push_str(&format!(
            "<item component=\"ComponentInfo{{com.example.app{i}/.Main}}\" drawable=\"d{i}\" />"
        ));
    }
    xml.push_str("</resources>");
    report(
        "appfilter_parse_5000",
        timed(50, || parse_appfilter(&xml).mapping.len()),
    );
}
