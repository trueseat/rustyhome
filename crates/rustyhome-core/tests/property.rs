//! Deterministic property-style tests for rustyhome-core.
//!
//! Zero dependencies (the crate's hard rule), so no proptest: a tiny
//! xorshift PRNG with fixed seeds drives random operation sequences.
//! Every failure reproduces from the seed printed in the panic message
//! context (test name + iteration). Invariants checked:
//!
//! - layout: `validate()` holds after every accepted mutation, and a
//!   rejected mutation leaves the layout byte-identical (encode equal);
//! - persistence: encode/decode round-trips random layouts, and
//!   mutated/truncated encodings never panic the decoder;
//! - search: incremental `SearchSession` equals fresh `SearchIndex`
//!   queries for random typing sequences; `normalize` is idempotent;
//! - prune/resize: no app is lost that the operation promises to keep.

use rustyhome_core::model::*;
use rustyhome_core::persist::{decode_export, decode_layout, encode_export, encode_layout};
use rustyhome_core::search::{normalize, SearchIndex, SearchSession};
use std::collections::HashSet;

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
    fn pick<'a, T>(&mut self, xs: &'a [T]) -> &'a T {
        &xs[self.below(xs.len())]
    }
}

fn app(i: usize, profile: i32) -> AppId {
    AppId::new(
        format!("com.example.app{i}"),
        format!("com.example.app{i}.Main"),
        ProfileId(profile),
    )
    .unwrap()
}

fn random_loc(rng: &mut Rng, layout: &Layout) -> Loc {
    if rng.below(4) == 0 {
        Loc::Dock {
            slot: rng.below(layout.grid.dock_slots as usize + 1),
        }
    } else {
        Loc::Home {
            page: rng.below(layout.pages.len() + 1),
            col: rng.below(layout.grid.cols as usize + 1) as u8,
            row: rng.below(layout.grid.rows as usize + 1) as u8,
        }
    }
}

fn all_apps(layout: &Layout) -> HashSet<AppId> {
    let mut out = HashSet::new();
    let visit = |p: &Placement, out: &mut HashSet<AppId>| match p {
        Placement::App(a) => {
            out.insert(a.clone());
        }
        Placement::Folder(id) => {
            if let Some(f) = layout.folders.get(id) {
                out.extend(f.items.iter().cloned());
            }
        }
        Placement::Shortcut(sc) => {
            out.insert(sc.app.clone());
        }
    };
    for page in &layout.pages {
        for p in page.cells.values() {
            visit(p, &mut out);
        }
    }
    for p in layout.dock.iter().flatten() {
        visit(p, &mut out);
    }
    out
}

#[test]
fn random_mutations_keep_invariants_and_rejections_are_atomic() {
    for seed in 1..=40u64 {
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        let grid = GridSpec {
            cols: 2 + rng.below(4) as u8,
            rows: 2 + rng.below(4) as u8,
            dock_slots: 1 + rng.below(4) as u8,
        };
        let mut layout = Layout::new(grid).unwrap();
        let settings = Settings::default();
        for step in 0..300 {
            let before = encode_layout(&layout, &settings);
            let result: Result<(), LayoutError> = match rng.below(16) {
                0 => layout.place_app(random_loc(&mut rng, &layout), app(rng.below(24), 0)),
                1 => layout.remove_at(random_loc(&mut rng, &layout)).map(|_| ()),
                2 => layout
                    .move_placement(random_loc(&mut rng, &layout), random_loc(&mut rng, &layout)),
                3 => layout
                    .drop_on(
                        random_loc(&mut rng, &layout),
                        random_loc(&mut rng, &layout),
                        "Folder",
                    )
                    .map(|_| ()),
                4 => {
                    layout.add_page();
                    Ok(())
                }
                5 => layout.remove_page(rng.below(layout.pages.len() + 1)),
                6 => {
                    let ids: Vec<FolderId> = layout.folders.keys().copied().collect();
                    if ids.is_empty() {
                        Ok(())
                    } else {
                        let id = *rng.pick(&ids);
                        layout.folder_add(id, app(rng.below(24), 0))
                    }
                }
                7 => {
                    let ids: Vec<FolderId> = layout.folders.keys().copied().collect();
                    if ids.is_empty() {
                        Ok(())
                    } else {
                        let id = *rng.pick(&ids);
                        let items = layout.folders[&id].items.clone();
                        let victim = if items.is_empty() || rng.below(4) == 0 {
                            app(rng.below(24), 0)
                        } else {
                            rng.pick(&items).clone()
                        };
                        layout.folder_remove(id, &victim).map(|_| ())
                    }
                }
                8 => {
                    layout.place_app_first_free(app(rng.below(24), rng.below(2) as i32 * 10));
                    Ok(())
                }
                // Drag-alternative operations (audit G10).
                9 => layout
                    .create_folder(
                        random_loc(&mut rng, &layout),
                        random_loc(&mut rng, &layout),
                        "Folder",
                    )
                    .map(|_| ()),
                10 => {
                    let ids: Vec<FolderId> = layout.folders.keys().copied().collect();
                    if ids.is_empty() {
                        Ok(())
                    } else {
                        let id = *rng.pick(&ids);
                        layout.add_placement_to_folder(random_loc(&mut rng, &layout), id)
                    }
                }
                11 => {
                    let ids: Vec<FolderId> = layout.folders.keys().copied().collect();
                    if ids.is_empty() {
                        Ok(())
                    } else {
                        let id = *rng.pick(&ids);
                        let len = layout.folders[&id].items.len();
                        match rng.below(3) {
                            0 => {
                                layout.folder_move_item(id, rng.below(len + 1), rng.below(len + 1))
                            }
                            1 => {
                                layout.folder_swap_items(id, rng.below(len + 1), rng.below(len + 1))
                            }
                            _ => layout
                                .folder_move_item_by(
                                    id,
                                    rng.below(len + 1),
                                    rng.below(5) as i32 - 2,
                                )
                                .map(|_| ()),
                        }
                    }
                }
                12 => layout
                    .move_placement_to_cell(
                        random_loc(&mut rng, &layout),
                        random_loc(&mut rng, &layout),
                    )
                    .map(|_| ()),
                13 => {
                    let direction = *rng.pick(&[
                        GridDirection::Left,
                        GridDirection::Right,
                        GridDirection::Up,
                        GridDirection::Down,
                    ]);
                    layout
                        .nudge_placement(random_loc(&mut rng, &layout), direction)
                        .map(|_| ())
                }
                14 => {
                    let direction = if rng.below(2) == 0 {
                        PageDirection::Previous
                    } else {
                        PageDirection::Next
                    };
                    let from = random_loc(&mut rng, &layout);
                    if rng.below(2) == 0 {
                        layout
                            .move_placement_to_adjacent_page(from, direction, rng.below(2) == 0)
                            .map(|_| ())
                    } else {
                        layout
                            .move_placement_to_page(from, rng.below(layout.pages.len() + 1))
                            .map(|_| ())
                    }
                }
                _ => {
                    let ids: Vec<FolderId> = layout.folders.keys().copied().collect();
                    if ids.is_empty() {
                        Ok(())
                    } else {
                        let id = *rng.pick(&ids);
                        let items = layout.folders[&id].items.clone();
                        let victim = if items.is_empty() || rng.below(4) == 0 {
                            app(rng.below(24), 0)
                        } else {
                            rng.pick(&items).clone()
                        };
                        if rng.below(2) == 0 {
                            let preferred = if rng.below(2) == 0 {
                                None
                            } else {
                                Some(rng.below(layout.pages.len() + 1))
                            };
                            layout
                                .folder_remove_to_home(id, &victim, preferred)
                                .map(|_| ())
                        } else {
                            layout
                                .folder_remove_to_cell(id, &victim, random_loc(&mut rng, &layout))
                                .map(|_| ())
                        }
                    }
                }
            };
            match result {
                Ok(()) => layout
                    .validate()
                    .unwrap_or_else(|e| panic!("seed {seed} step {step}: invalid after op: {e}")),
                Err(_) => assert_eq!(
                    encode_layout(&layout, &settings),
                    before,
                    "seed {seed} step {step}: rejected op mutated layout"
                ),
            }
        }
        // Persistence round-trip of whatever random state resulted.
        let text = encode_layout(&layout, &settings);
        let (decoded, decoded_settings) = decode_layout(&text).unwrap();
        assert_eq!(decoded, layout, "seed {seed}: layout round-trip");
        assert_eq!(decoded_settings, settings);
        let export = encode_export(&layout, &settings, 1_700_000_000);
        let (decoded, _) = decode_export(&export).unwrap();
        assert_eq!(decoded, layout, "seed {seed}: export round-trip");
    }
}

#[test]
fn decoder_never_panics_on_mutated_input() {
    let mut layout = Layout::new(GridSpec::default()).unwrap();
    layout.place_app_first_free(app(1, 0));
    layout.place_app_first_free(app(2, 0));
    let locs: Vec<Loc> = layout.pages[0]
        .cells
        .keys()
        .map(|&(col, row)| Loc::Home { page: 0, col, row })
        .collect();
    layout.drop_on(locs[0], locs[1], "Narzędzia").unwrap();
    let text = encode_layout(&layout, &Settings::default());
    let bytes = text.as_bytes();
    let mut rng = Rng(0xC0FFEE);
    for _ in 0..4000 {
        let mut mutated = bytes.to_vec();
        match rng.below(3) {
            0 => mutated.truncate(rng.below(mutated.len())),
            1 => {
                let i = rng.below(mutated.len());
                mutated[i] = rng.next() as u8;
            }
            _ => {
                let i = rng.below(mutated.len());
                mutated.insert(i, rng.next() as u8);
            }
        }
        // Invalid UTF-8 is the caller's problem (read as String);
        // valid UTF-8 must yield Ok or Err, never a panic, and any Ok
        // must satisfy the layout invariants.
        if let Ok(s) = std::str::from_utf8(&mutated) {
            if let Ok((decoded, _)) = decode_layout(s) {
                decoded.validate().unwrap();
            }
            if let Ok((decoded, _)) = decode_export(s) {
                decoded.validate().unwrap();
            }
        }
    }
}

#[test]
fn resize_and_prune_never_lose_kept_apps() {
    for seed in 1..=30u64 {
        let mut rng = Rng((seed * 7919) | 1);
        let mut layout = Layout::new(GridSpec::default()).unwrap();
        for i in 0..20 {
            layout.place_app_first_free(app(i, 0));
        }
        let before = all_apps(&layout);
        let new_grid = GridSpec {
            cols: 3 + rng.below(3) as u8,
            rows: 3 + rng.below(3) as u8,
            dock_slots: layout.grid.dock_slots,
        };
        if layout.resize_grid(new_grid).is_ok() {
            layout.validate().unwrap();
            assert_eq!(all_apps(&layout), before, "seed {seed}: resize lost apps");
        }
        // Prune with a random installed subset: exactly the installed
        // apps that were placed survive.
        let installed: HashSet<AppId> = (0..20)
            .filter(|_| rng.below(2) == 0)
            .map(|i| app(i, 0))
            .collect();
        layout.prune_missing(&installed);
        layout.validate().unwrap();
        let expected: HashSet<AppId> = before.intersection(&installed).cloned().collect();
        assert_eq!(all_apps(&layout), expected, "seed {seed}: prune mismatch");
    }
}

const LABELS: &[&str] = &[
    "Poczta",
    "Łódź Maps",
    "Żabka",
    "Calendar",
    "Kalendarz",
    "Files",
    "Pliki",
    "Camera",
    "Aparat",
    "Śląsk News",
    "Bank",
    "mBank",
    "Settings",
    "Ustawienia",
    "Clock",
    "Zegar",
    "Photos",
    "Zdjęcia",
    "Gdańsk Transit",
    "Notes",
    "Notatki",
    "Straße Guide",
    "Café Menu",
];

#[test]
fn search_session_matches_fresh_queries_while_typing() {
    let entries: Vec<AppEntry> = LABELS
        .iter()
        .enumerate()
        .map(|(i, label)| AppEntry::new(app(i, (i % 3) as i32 * 10), *label))
        .collect();
    for sort in [
        DrawerSort::Alphabetical,
        DrawerSort::ProfileThenAlphabetical,
    ] {
        let index = SearchIndex::build(&entries, sort);
        let mut rng = Rng(42);
        for _ in 0..200 {
            let label = rng.pick(LABELS);
            let mut session = SearchSession::new(&index);
            // Type a random prefix, then backspace part of it, then
            // type something else: session must equal fresh query.
            let mut query = String::new();
            for ch in label.chars().take(1 + rng.below(label.chars().count())) {
                query.push(ch);
                assert_eq!(session.query(&query, 0), index.query(&query, 0));
            }
            while query.pop().is_some() && rng.below(2) == 0 {
                assert_eq!(session.query(&query, 0), index.query(&query, 0));
            }
            for ch in "za".chars() {
                query.push(ch);
                assert_eq!(session.query(&query, 5), index.query(&query, 5));
            }
        }
        // Empty query is drawer order, complete and duplicate-free.
        let drawer = index.drawer();
        assert_eq!(drawer.len(), entries.len());
        assert_eq!(drawer.iter().collect::<HashSet<_>>().len(), entries.len());
    }
}

#[test]
fn normalize_is_idempotent_and_folds_polish() {
    for label in LABELS {
        let once = normalize(label);
        assert_eq!(normalize(&once), once, "normalize not idempotent: {label}");
    }
    assert_eq!(normalize("ŁÓDŹ"), "lodz");
    assert_eq!(normalize("Żabka"), "zabka");
    assert_eq!(normalize("Straße"), "strasse");
}

#[test]
fn component_parse_round_trips() {
    for i in 0..50 {
        let a = app(i, i as i32);
        let parsed = AppId::parse_component(&a.component(), a.profile).unwrap();
        assert_eq!(parsed, a);
    }
    let short = AppId::parse_component("com.example.mail/.Main", ProfileId::PERSONAL).unwrap();
    assert_eq!(short.class, "com.example.mail.Main");
}
