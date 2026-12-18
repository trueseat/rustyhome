//! Drag-alternative model operations (accessibility audit G10):
//! every menu operation that replaces a drag must preserve the
//! layout invariants and be atomic on error (layout unchanged,
//! including the folder-id counter and page count).

use rustyhome_core::model::*;

fn app(pkg: &str) -> AppId {
    AppId::new(pkg, format!("{pkg}.Main"), ProfileId::PERSONAL).unwrap()
}
fn home(page: usize, col: u8, row: u8) -> Loc {
    Loc::Home { page, col, row }
}
fn dock(slot: usize) -> Loc {
    Loc::Dock { slot }
}
fn shortcut(pkg: &str) -> Placement {
    Placement::Shortcut(ShortcutPlacement {
        app: app(pkg),
        shortcut_id: "compose".into(),
        label: "Compose".into(),
    })
}
fn widget(id: i32, page: usize, col: u8, row: u8, span_cols: u8, span_rows: u8) -> WidgetPlacement {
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
/// 2x2 home, 2 dock slots: small enough to fill.
fn small() -> Layout {
    Layout::new(GridSpec {
        cols: 2,
        rows: 2,
        dock_slots: 2,
    })
    .unwrap()
}
fn fill_page(l: &mut Layout, page: usize, tag: &str) {
    for row in 0..l.grid.rows {
        for col in 0..l.grid.cols {
            if l.placement_at(home(page, col, row)).is_none() {
                let pkg = format!("{tag}{col}{row}.x");
                l.place_app(home(page, col, row), app(&pkg)).unwrap();
            }
        }
    }
}

// ---------- create folder / add to folder without drag ----------

#[test]
fn create_folder_anchor_keeps_cell_and_order() {
    let mut l = Layout::new(GridSpec::default()).unwrap();
    l.place_app(home(0, 1, 1), app("a.a")).unwrap();
    l.place_app(dock(0), app("b.b")).unwrap();
    let id = l.create_folder(home(0, 1, 1), dock(0), " Tools ").unwrap();
    assert_eq!(l.folders[&id].name, "Tools");
    assert_eq!(l.folders[&id].items, vec![app("a.a"), app("b.b")]);
    assert_eq!(l.placement_at(home(0, 1, 1)), Some(&Placement::Folder(id)));
    assert_eq!(l.placement_at(dock(0)), None);
    assert_eq!(l.folder_loc(id), Some(home(0, 1, 1)));
    l.validate().unwrap();
}

#[test]
fn create_folder_refusals_are_atomic() {
    let mut l = Layout::new(GridSpec::default()).unwrap();
    l.place_app(home(0, 0, 0), app("a.a")).unwrap();
    l.place_app(home(0, 1, 0), app("a.a")).unwrap(); // same app twice
    l.place_app(home(0, 2, 0), app("b.b")).unwrap();
    l.place(home(0, 3, 0), shortcut("c.c")).unwrap();
    let folder = l.create_folder(home(0, 2, 0), home(0, 0, 0), "F").unwrap();
    l.place_app(home(0, 0, 1), app("d.d")).unwrap();

    let cases: Vec<(Loc, Loc, &str, LayoutError)> = vec![
        (
            home(0, 0, 1),
            home(0, 0, 1),
            "X",
            LayoutError::SamePlacement(home(0, 0, 1)),
        ),
        // Same app in two cells cannot folder with itself.
        (
            home(0, 1, 0),
            home(0, 1, 0),
            "X",
            LayoutError::SamePlacement(home(0, 1, 0)),
        ),
        (
            home(0, 0, 1),
            home(0, 2, 0),
            "X",
            LayoutError::NotAnAppPlacement(home(0, 2, 0)),
        ),
        (
            home(0, 2, 0),
            home(0, 0, 1),
            "X",
            LayoutError::NotAnAppPlacement(home(0, 2, 0)),
        ),
        (
            home(0, 0, 1),
            home(0, 3, 0),
            "X",
            LayoutError::ShortcutNotFolderable,
        ),
        (
            home(0, 0, 1),
            home(0, 0, 2),
            "X",
            LayoutError::CellEmpty(home(0, 0, 2)),
        ),
        (
            home(0, 0, 1),
            home(0, 1, 0),
            "  ",
            LayoutError::InvalidFolderName,
        ),
    ];
    for (anchor, other, name, expected) in cases {
        let before = l.clone();
        assert_eq!(l.create_folder(anchor, other, name), Err(expected));
        assert_eq!(l, before, "refused create_folder mutated layout");
    }
    // Distinct cells, same app:
    l.place_app(home(0, 1, 1), app("d.d")).unwrap();
    let before = l.clone();
    assert_eq!(
        l.create_folder(home(0, 0, 1), home(0, 1, 1), "X"),
        Err(LayoutError::SamePlacement(home(0, 1, 1)))
    );
    assert_eq!(l, before);
    assert!(l.folders.contains_key(&folder));
    l.validate().unwrap();
}

#[test]
fn drop_on_same_app_twice_is_refused_not_duplicated() {
    // Regression: drop_on used to build a folder holding the app
    // twice, which validate() then rejects.
    let mut l = Layout::new(GridSpec::default()).unwrap();
    l.place_app(home(0, 0, 0), app("a.a")).unwrap();
    l.place_app(home(0, 1, 0), app("a.a")).unwrap();
    let before = l.clone();
    assert_eq!(
        l.drop_on(home(0, 0, 0), home(0, 1, 0), "F"),
        Err(LayoutError::DuplicateInFolder(app("a.a")))
    );
    assert_eq!(l, before);
    l.validate().unwrap();
}

#[test]
fn add_placement_to_folder_and_refusals() {
    let mut l = Layout::new(GridSpec::default()).unwrap();
    l.place_app(home(0, 0, 0), app("a.a")).unwrap();
    l.place_app(home(0, 1, 0), app("b.b")).unwrap();
    l.place_app(dock(1), app("c.c")).unwrap();
    l.place(home(0, 2, 0), shortcut("d.d")).unwrap();
    let id = l.create_folder(home(0, 0, 0), home(0, 1, 0), "F").unwrap();

    l.add_placement_to_folder(dock(1), id).unwrap();
    assert_eq!(
        l.folders[&id].items,
        vec![app("a.a"), app("b.b"), app("c.c")]
    );
    assert_eq!(l.placement_at(dock(1)), None);

    l.place_app(home(0, 3, 0), app("b.b")).unwrap(); // already in folder
    for (from, folder, expected) in [
        (
            home(0, 3, 0),
            id,
            LayoutError::DuplicateInFolder(app("b.b")),
        ),
        (
            home(0, 0, 0),
            id,
            LayoutError::NotAnAppPlacement(home(0, 0, 0)),
        ),
        (home(0, 2, 0), id, LayoutError::ShortcutNotFolderable),
        (home(0, 0, 1), id, LayoutError::CellEmpty(home(0, 0, 1))),
        (
            home(0, 3, 0),
            FolderId(99),
            LayoutError::NoSuchFolder(FolderId(99)),
        ),
    ] {
        let before = l.clone();
        assert_eq!(l.add_placement_to_folder(from, folder), Err(expected));
        assert_eq!(l, before);
    }
    l.validate().unwrap();
}

// ---------- folder reorder ----------

fn folder_of(l: &mut Layout, pkgs: &[&str]) -> FolderId {
    for (i, pkg) in pkgs.iter().enumerate() {
        l.place_app(home(0, i as u8, 0), app(pkg)).unwrap();
    }
    let id = l.create_folder(home(0, 0, 0), home(0, 1, 0), "F").unwrap();
    for i in 2..pkgs.len() {
        l.add_placement_to_folder(home(0, i as u8, 0), id).unwrap();
    }
    id
}

#[test]
fn folder_reorder_move_swap_and_by() {
    let mut l = Layout::new(GridSpec::default()).unwrap();
    let id = folder_of(&mut l, &["a.a", "b.b", "c.c", "d.d"]);
    let items = |l: &Layout| l.folders[&id].items.clone();

    l.folder_move_item(id, 0, 2).unwrap();
    assert_eq!(
        items(&l),
        vec![app("b.b"), app("c.c"), app("a.a"), app("d.d")]
    );
    l.folder_move_item(id, 3, 3).unwrap(); // no-op
    l.folder_swap_items(id, 0, 3).unwrap();
    assert_eq!(
        items(&l),
        vec![app("d.d"), app("c.c"), app("a.a"), app("b.b")]
    );
    l.folder_swap_items(id, 1, 1).unwrap();

    // Menu earlier/later, clamped at the ends.
    assert_eq!(l.folder_move_item_by(id, 0, -1).unwrap(), 0);
    assert_eq!(l.folder_move_item_by(id, 0, 1).unwrap(), 1);
    assert_eq!(
        items(&l),
        vec![app("c.c"), app("d.d"), app("a.a"), app("b.b")]
    );
    assert_eq!(l.folder_move_item_by(id, 3, 1).unwrap(), 3);
    assert_eq!(l.folder_move_item_by(id, 3, i32::MIN).unwrap(), 0);
    assert_eq!(
        items(&l),
        vec![app("b.b"), app("c.c"), app("d.d"), app("a.a")]
    );
    assert_eq!(l.folder_move_item_by(id, 0, i32::MAX).unwrap(), 3);
    assert_eq!(
        items(&l),
        vec![app("c.c"), app("d.d"), app("a.a"), app("b.b")]
    );
    assert_eq!(l.folder_move_item_by(id, 2, 0).unwrap(), 2);
    l.validate().unwrap();
}

#[test]
fn folder_reorder_refusals_are_atomic() {
    let mut l = Layout::new(GridSpec::default()).unwrap();
    let id = folder_of(&mut l, &["a.a", "b.b"]);
    for result in [
        l.folder_move_item(id, 2, 0),
        l.folder_move_item(id, 0, 2),
        l.folder_swap_items(id, 0, 5),
        l.folder_move_item_by(id, 2, -1).map(|_| ()),
        l.folder_move_item(FolderId(9), 0, 1),
    ] {
        assert!(result.is_err());
    }
    assert_eq!(
        l.folder_move_item(id, 0, 7),
        Err(LayoutError::NoSuchFolderItem {
            folder: id,
            index: 7
        })
    );
    assert_eq!(l.folders[&id].items, vec![app("a.a"), app("b.b")]);
    l.validate().unwrap();
}

// ---------- move to cell / nudge ----------

#[test]
fn move_to_cell_reports_moved_swapped_unchanged() {
    let mut l = Layout::new(GridSpec::default()).unwrap();
    l.place_app(home(0, 0, 0), app("a.a")).unwrap();
    l.place_app(home(0, 1, 0), app("b.b")).unwrap();
    l.place_widget(widget(1, 0, 2, 0, 2, 2)).unwrap();

    assert_eq!(
        l.move_placement_to_cell(home(0, 0, 0), home(0, 0, 0))
            .unwrap(),
        CellMoveOutcome::Unchanged
    );
    // "Here" on an empty cell is also Unchanged, not CellEmpty.
    assert_eq!(
        l.move_placement_to_cell(home(0, 3, 3), home(0, 3, 3))
            .unwrap(),
        CellMoveOutcome::Unchanged
    );
    assert_eq!(
        l.move_placement_to_cell(home(0, 0, 0), home(0, 1, 0))
            .unwrap(),
        CellMoveOutcome::Swapped
    );
    assert_eq!(
        l.placement_at(home(0, 0, 0)),
        Some(&Placement::App(app("b.b")))
    );
    assert_eq!(
        l.move_placement_to_cell(home(0, 0, 0), dock(0)).unwrap(),
        CellMoveOutcome::Moved
    );
    assert_eq!(l.placement_at(home(0, 0, 0)), None);

    let before = l.clone();
    assert_eq!(
        l.move_placement_to_cell(dock(0), home(0, 3, 1)),
        Err(LayoutError::CellCoveredByWidget(home(0, 3, 1)))
    );
    assert_eq!(
        l.move_placement_to_cell(home(0, 0, 0), home(0, 0, 1)),
        Err(LayoutError::CellEmpty(home(0, 0, 0)))
    );
    assert_eq!(l, before);
    l.validate().unwrap();
}

#[test]
fn nudge_placement_swaps_and_stops_at_edges() {
    let mut l = small();
    l.place_app(home(0, 0, 0), app("a.a")).unwrap();
    l.place_app(home(0, 1, 0), app("b.b")).unwrap();
    // Swap with the neighbour.
    assert_eq!(
        l.nudge_placement(home(0, 0, 0), GridDirection::Right)
            .unwrap(),
        home(0, 1, 0)
    );
    assert_eq!(
        l.placement_at(home(0, 0, 0)),
        Some(&Placement::App(app("b.b")))
    );
    assert_eq!(
        l.nudge_placement(home(0, 1, 0), GridDirection::Down)
            .unwrap(),
        home(0, 1, 1)
    );

    for (from, dir) in [
        (home(0, 1, 1), GridDirection::Right),
        (home(0, 1, 1), GridDirection::Down),
        (home(0, 0, 0), GridDirection::Left),
        (home(0, 0, 0), GridDirection::Up),
    ] {
        let before = l.clone();
        assert_eq!(
            l.nudge_placement(from, dir),
            Err(LayoutError::AtGridEdge {
                loc: from,
                direction: dir
            })
        );
        assert_eq!(l, before);
    }
    // Empty source reports CellEmpty even at an edge.
    assert_eq!(
        l.nudge_placement(home(0, 0, 1), GridDirection::Left),
        Err(LayoutError::CellEmpty(home(0, 0, 1)))
    );

    // Dock: left/right swap along the row, up/down have nowhere to go.
    l.place_app(dock(0), app("c.c")).unwrap();
    l.place_app(dock(1), app("d.d")).unwrap();
    assert_eq!(
        l.nudge_placement(dock(0), GridDirection::Right).unwrap(),
        dock(1)
    );
    assert_eq!(l.placement_at(dock(0)), Some(&Placement::App(app("d.d"))));
    for dir in [GridDirection::Right, GridDirection::Up, GridDirection::Down] {
        assert_eq!(
            l.nudge_placement(dock(1), dir),
            Err(LayoutError::AtGridEdge {
                loc: dock(1),
                direction: dir
            })
        );
    }
    l.validate().unwrap();
}

// ---------- move to page / adjacent page ----------

#[test]
fn move_placement_to_page_dock_home_full_and_noop() {
    let mut l = small();
    l.add_page();
    l.place_app(dock(0), app("a.a")).unwrap();
    l.place_app(home(0, 1, 1), app("b.b")).unwrap();
    // Dock -> home page, first free cell in reading order.
    assert_eq!(l.move_placement_to_page(dock(0), 0).unwrap(), home(0, 0, 0));
    // Already on the page: no shuffle to an earlier free cell.
    assert_eq!(
        l.move_placement_to_page(home(0, 1, 1), 0).unwrap(),
        home(0, 1, 1)
    );
    // To the other page.
    assert_eq!(
        l.move_placement_to_page(home(0, 1, 1), 1).unwrap(),
        home(1, 0, 0)
    );

    fill_page(&mut l, 0, "f");
    let before = l.clone();
    assert_eq!(
        l.move_placement_to_page(home(1, 0, 0), 0),
        Err(LayoutError::PageFull(0))
    );
    assert_eq!(
        l.move_placement_to_page(home(1, 0, 0), 9),
        Err(LayoutError::NoSuchPage(9))
    );
    assert_eq!(
        l.move_placement_to_page(dock(1), 1),
        Err(LayoutError::CellEmpty(dock(1)))
    );
    assert_eq!(l, before);
    l.validate().unwrap();
}

#[test]
fn move_placement_to_adjacent_page_both_directions() {
    let mut l = small();
    l.place_app(home(0, 0, 0), app("a.a")).unwrap();

    // Previous from page 0, next without creation: refused, no page added.
    let before = l.clone();
    assert_eq!(
        l.move_placement_to_adjacent_page(home(0, 0, 0), PageDirection::Previous, true),
        Err(LayoutError::NoAdjacentPage {
            page: 0,
            direction: PageDirection::Previous
        })
    );
    assert_eq!(
        l.move_placement_to_adjacent_page(home(0, 0, 0), PageDirection::Next, false),
        Err(LayoutError::NoAdjacentPage {
            page: 0,
            direction: PageDirection::Next
        })
    );
    // Empty source must not create a page either.
    assert_eq!(
        l.move_placement_to_adjacent_page(home(0, 1, 0), PageDirection::Next, true),
        Err(LayoutError::CellEmpty(home(0, 1, 0)))
    );
    // Dock has no adjacent page.
    assert!(matches!(
        l.move_placement_to_adjacent_page(dock(0), PageDirection::Next, true),
        Err(LayoutError::NoAdjacentPage { .. })
    ));
    assert_eq!(l, before);

    // Next with creation, then previous back, then next to existing.
    assert_eq!(
        l.move_placement_to_adjacent_page(home(0, 0, 0), PageDirection::Next, true)
            .unwrap(),
        home(1, 0, 0)
    );
    assert_eq!(l.pages.len(), 2);
    assert_eq!(
        l.move_placement_to_adjacent_page(home(1, 0, 0), PageDirection::Previous, false)
            .unwrap(),
        home(0, 0, 0)
    );
    assert_eq!(
        l.move_placement_to_adjacent_page(home(0, 0, 0), PageDirection::Next, false)
            .unwrap(),
        home(1, 0, 0)
    );
    assert_eq!(l.pages.len(), 2);

    // Full previous page refuses and keeps the placement put.
    fill_page(&mut l, 0, "f");
    let before = l.clone();
    assert_eq!(
        l.move_placement_to_adjacent_page(home(1, 0, 0), PageDirection::Previous, false),
        Err(LayoutError::PageFull(0))
    );
    assert_eq!(l, before);
    l.validate().unwrap();
}

#[test]
fn widget_adjacent_page_and_nudge() {
    let mut l = Layout::new(GridSpec::default()).unwrap(); // 4x5
    l.place_widget(widget(1, 0, 0, 0, 2, 2)).unwrap();
    l.place_app(home(0, 3, 4), app("a.a")).unwrap();

    assert_eq!(l.nudge_widget(1, GridDirection::Right).unwrap(), (0, 1, 0));
    assert_eq!(l.nudge_widget(1, GridDirection::Down).unwrap(), (0, 1, 1));
    // Onto the app: overlap, never a swap.
    l.place_app(home(0, 1, 3), app("b.b")).unwrap();
    let before = l.clone();
    assert!(matches!(
        l.nudge_widget(1, GridDirection::Down),
        Err(LayoutError::WidgetOverlap { .. })
    ));
    assert_eq!(l, before);
    l.remove_at(home(0, 1, 3)).unwrap();

    // Edges: span-aware on right/bottom.
    l.remove_at(home(0, 3, 4)).unwrap();
    l.move_widget(1, 0, 2, 3).unwrap();
    for dir in [GridDirection::Right, GridDirection::Down] {
        assert_eq!(
            l.nudge_widget(1, dir),
            Err(LayoutError::AtGridEdge {
                loc: home(0, 2, 3),
                direction: dir
            })
        );
    }
    l.move_widget(1, 0, 0, 0).unwrap();
    for dir in [GridDirection::Left, GridDirection::Up] {
        assert!(matches!(
            l.nudge_widget(1, dir),
            Err(LayoutError::AtGridEdge { .. })
        ));
    }
    assert_eq!(
        l.nudge_widget(99, GridDirection::Left),
        Err(LayoutError::NoSuchWidget(99))
    );

    // Adjacent pages.
    assert_eq!(
        l.move_widget_to_adjacent_page(1, PageDirection::Previous, true),
        Err(LayoutError::NoAdjacentPage {
            page: 0,
            direction: PageDirection::Previous
        })
    );
    assert_eq!(
        l.move_widget_to_adjacent_page(1, PageDirection::Next, false),
        Err(LayoutError::NoAdjacentPage {
            page: 0,
            direction: PageDirection::Next
        })
    );
    assert_eq!(l.pages.len(), 1, "refused move created a page");
    assert_eq!(
        l.move_widget_to_adjacent_page(1, PageDirection::Next, true)
            .unwrap(),
        (1, 0, 0)
    );
    assert_eq!(
        l.move_widget_to_adjacent_page(1, PageDirection::Previous, false)
            .unwrap(),
        (0, 0, 0)
    );

    // No room for the span on the target page.
    let mut l = small(); // 2x2
    l.add_page();
    fill_page(&mut l, 1, "f");
    l.place_widget(widget(1, 0, 0, 0, 2, 1)).unwrap();
    let before = l.clone();
    assert_eq!(
        l.move_widget_to_adjacent_page(1, PageDirection::Next, true),
        Err(LayoutError::PageFull(1))
    );
    assert_eq!(l, before);
    l.validate().unwrap();
}

// ---------- extract from folder ----------

#[test]
fn folder_remove_to_home_kept_dissolved_and_preferred_page() {
    let mut l = Layout::new(GridSpec::default()).unwrap();
    l.add_page();
    let id = folder_of(&mut l, &["a.a", "b.b", "c.c"]);
    // Preferred page wins over the folder's page.
    let out = l.folder_remove_to_home(id, &app("c.c"), Some(1)).unwrap();
    assert_eq!(
        out,
        FolderExtract {
            loc: home(1, 0, 0),
            folder_after: FolderAfterRemove::Kept
        }
    );
    assert_eq!(l.folders[&id].items, vec![app("a.a"), app("b.b")]);
    // No preference: folder's page, first free cell.
    let out = l.folder_remove_to_home(id, &app("a.a"), None).unwrap();
    assert_eq!(
        out,
        FolderExtract {
            loc: home(0, 1, 0),
            folder_after: FolderAfterRemove::DissolvedToApp
        }
    );
    assert_eq!(
        l.placement_at(home(0, 0, 0)),
        Some(&Placement::App(app("b.b")))
    );
    assert!(l.folders.is_empty());
    l.validate().unwrap();
}

#[test]
fn folder_remove_to_home_creates_page_when_full_and_never_loses_app() {
    let mut l = small();
    l.place_app(home(0, 0, 0), app("a.a")).unwrap();
    l.place_app(home(0, 1, 0), app("b.b")).unwrap();
    let id = l.create_folder(home(0, 0, 0), home(0, 1, 0), "F").unwrap();
    // Fill every remaining cell; a duplicate of the extracted app
    // elsewhere must not suppress the extraction.
    l.place_app(home(0, 1, 0), app("a.a")).unwrap();
    l.place_app(home(0, 0, 1), app("x.x")).unwrap();
    l.place_app(home(0, 1, 1), app("y.y")).unwrap();
    let out = l.folder_remove_to_home(id, &app("a.a"), None).unwrap();
    assert_eq!(out.loc, home(1, 0, 0));
    assert_eq!(out.folder_after, FolderAfterRemove::DissolvedToApp);
    assert_eq!(
        l.placement_at(home(1, 0, 0)),
        Some(&Placement::App(app("a.a")))
    );
    assert_eq!(
        l.placement_at(home(0, 0, 0)),
        Some(&Placement::App(app("b.b")))
    );
    l.validate().unwrap();
}

#[test]
fn folder_remove_to_home_one_item_folder() {
    // A one-item folder is valid (e.g. from an import); extracting
    // its app removes the folder. With no free cell, the folder's
    // own cell is reused instead of adding a page.
    let mut l = small();
    let id = FolderId(7);
    l.folders.insert(
        id,
        Folder {
            id,
            name: "F".into(),
            items: vec![app("a.a")],
        },
    );
    l.next_folder_id = 8;
    l.place(home(0, 0, 0), Placement::Folder(id)).unwrap();
    l.place_app(home(0, 1, 0), app("x.x")).unwrap();
    l.place_app(home(0, 0, 1), app("y.y")).unwrap();
    l.place_app(home(0, 1, 1), app("z.z")).unwrap();
    l.validate().unwrap();

    let out = l.folder_remove_to_home(id, &app("a.a"), None).unwrap();
    assert_eq!(
        out,
        FolderExtract {
            loc: home(0, 0, 0),
            folder_after: FolderAfterRemove::Removed
        }
    );
    assert_eq!(l.pages.len(), 1);
    assert_eq!(
        l.placement_at(home(0, 0, 0)),
        Some(&Placement::App(app("a.a")))
    );
    l.validate().unwrap();
}

#[test]
fn folder_remove_refusals_are_atomic() {
    let mut l = Layout::new(GridSpec::default()).unwrap();
    let id = folder_of(&mut l, &["a.a", "b.b"]);
    l.place_app(home(0, 2, 0), app("c.c")).unwrap();
    l.place_widget(widget(1, 0, 0, 2, 2, 2)).unwrap();

    let before = l.clone();
    assert_eq!(
        l.folder_remove_to_home(id, &app("c.c"), None),
        Err(LayoutError::NotInFolder(app("c.c")))
    );
    assert_eq!(
        l.folder_remove_to_home(id, &app("a.a"), Some(9)),
        Err(LayoutError::NoSuchPage(9))
    );
    assert_eq!(
        l.folder_remove_to_home(FolderId(9), &app("a.a"), None),
        Err(LayoutError::NoSuchFolder(FolderId(9)))
    );
    // Specific cell: occupied, widget-covered, and the folder's own
    // cell while dissolving (it becomes the remaining app).
    assert_eq!(
        l.folder_remove_to_cell(id, &app("a.a"), home(0, 2, 0)),
        Err(LayoutError::CellOccupied(home(0, 2, 0)))
    );
    assert_eq!(
        l.folder_remove_to_cell(id, &app("a.a"), home(0, 1, 3)),
        Err(LayoutError::CellCoveredByWidget(home(0, 1, 3)))
    );
    assert_eq!(
        l.folder_remove_to_cell(id, &app("a.a"), home(0, 0, 0)),
        Err(LayoutError::CellOccupied(home(0, 0, 0)))
    );
    assert_eq!(l, before);

    // To a dock slot works and dissolves.
    assert_eq!(
        l.folder_remove_to_cell(id, &app("a.a"), dock(0)).unwrap(),
        FolderAfterRemove::DissolvedToApp
    );
    assert_eq!(l.placement_at(dock(0)), Some(&Placement::App(app("a.a"))));
    assert_eq!(
        l.placement_at(home(0, 0, 0)),
        Some(&Placement::App(app("b.b")))
    );
    l.validate().unwrap();
}

#[test]
fn placement_at_and_folder_loc() {
    let mut l = Layout::new(GridSpec::default()).unwrap();
    assert_eq!(l.placement_at(home(0, 0, 0)), None);
    assert_eq!(l.placement_at(home(9, 0, 0)), None);
    assert_eq!(l.placement_at(dock(9)), None);
    assert_eq!(l.folder_loc(FolderId(1)), None);
    l.place_app(dock(0), app("a.a")).unwrap();
    l.place_app(dock(1), app("b.b")).unwrap();
    let id = l.create_folder(dock(0), dock(1), "F").unwrap();
    assert_eq!(l.folder_loc(id), Some(dock(0)));
    // Extract from a dock folder prefers the given page.
    let out = l.folder_remove_to_home(id, &app("b.b"), Some(0)).unwrap();
    assert_eq!(out.loc, home(0, 0, 0));
    assert_eq!(l.placement_at(dock(0)), Some(&Placement::App(app("a.a"))));
    l.validate().unwrap();
}
