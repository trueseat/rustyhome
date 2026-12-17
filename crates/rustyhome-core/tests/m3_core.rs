//! M3 track A: search extras + backup robustness.
//!
//! Covers the privacy-shaped contracts (frequency off by default and
//! never exported, Private Space profile exclusions, widget host ids
//! never exported) and fuzz-ish hostile import inputs: mutated and
//! hand-crafted malformed envelopes must yield `Err`, never a panic,
//! and anything that decodes must satisfy the layout invariants.

use rustyhome_core::model::*;
use rustyhome_core::persist::*;
use rustyhome_core::search::*;
use std::collections::HashSet;

fn app(pkg: &str, profile: i32) -> AppId {
    AppId::new(pkg, format!("{pkg}.Main"), ProfileId(profile)).unwrap()
}

fn entry(pkg: &str, label: &str) -> AppEntry {
    AppEntry::new(app(pkg, 0), label)
}

// ---------- aliases ----------

#[test]
fn alias_store_cleans_dedupes_caps_and_applies() {
    let mail = app("com.example.mail", 0);
    let mut store = AliasStore::new();
    store
        .set_aliases(
            mail.clone(),
            &["  Poczta   firmowa ".to_string(), "Inbox".to_string()],
        )
        .unwrap();
    assert_eq!(store.aliases_for(&mail), ["Poczta firmowa", "Inbox"]);
    // Duplicate by normalized form is refused, store untouched.
    assert_eq!(
        store.add_alias(mail.clone(), "poczta firmowa"),
        Err(AliasError::Duplicate)
    );
    assert_eq!(store.aliases_for(&mail).len(), 2);
    // Empty / punctuation-only / control / overlong are refused.
    assert_eq!(store.add_alias(mail.clone(), "  "), Err(AliasError::Empty));
    assert_eq!(store.add_alias(mail.clone(), "!!!"), Err(AliasError::Empty));
    assert_eq!(
        store.add_alias(mail.clone(), "a\u{7}b"),
        Err(AliasError::ControlChar)
    );
    assert_eq!(
        store.add_alias(mail.clone(), &"x".repeat(65)),
        Err(AliasError::TooLong)
    );
    // Per-app cap.
    let many: Vec<String> = (0..9).map(|i| format!("alias{i}")).collect();
    assert_eq!(
        store.set_aliases(app("a.a", 0), &many),
        Err(AliasError::TooManyPerApp)
    );
    // Removal matches by normalized form.
    assert!(store.remove_alias(&mail, "INBOX"));
    assert_eq!(store.aliases_for(&mail), ["Poczta firmowa"]);
    // Apply: only enumerated apps get aliases; search finds them.
    let mut entries = vec![entry("com.example.mail", "Mail"), entry("a.a", "Alpha")];
    store.apply_to_entries(&mut entries);
    assert_eq!(entries[0].aliases, ["Poczta firmowa"]);
    assert!(entries[1].aliases.is_empty());
    let index = SearchIndex::build(&entries, DrawerSort::Alphabetical);
    assert_eq!(index.query("poczta", 0)[0].app, mail);
    // Profile separation: work alias does not touch personal entry.
    let mut store2 = AliasStore::new();
    store2
        .add_alias(app("com.example.mail", 10), "Secretname")
        .unwrap();
    let mut entries = vec![entry("com.example.mail", "Mail")];
    store2.apply_to_entries(&mut entries);
    assert!(entries[0].aliases.is_empty());
    // Prune on confirmed uninstall only.
    let installed: HashSet<AppId> = [app("a.a", 0)].into_iter().collect();
    assert_eq!(store.prune_missing(&installed), 1);
    assert!(store.is_empty());
}

#[test]
fn aliases_local_file_round_trip_and_hostile() {
    let mut store = AliasStore::new();
    store.add_alias(app("a.a", 0), "Żabka").unwrap();
    store.add_alias(app("b.b", 10), "Work thing").unwrap();
    let text = encode_aliases(&store);
    assert_eq!(decode_aliases(&text).unwrap(), store);
    assert!(decode_aliases(&text.replace("\"version\":1", "\"version\":2")).is_err());
    // Duplicate app entry, duplicate alias, overlong alias.
    let dup_app = r#"{"format":"rustyhome-aliases","version":1,"aliases":[
        {"app":{"package":"a.a","class":"a.a.Main","profile":0},"aliases":["x"]},
        {"app":{"package":"a.a","class":"a.a.Main","profile":0},"aliases":["y"]}]}"#;
    assert!(decode_aliases(dup_app).is_err());
    let dup_alias = dup_app.replace(r#""aliases":["y"]"#, r#""aliases":["X","x"]"#);
    let dup_alias = dup_alias.replace(
        r#",{"app":{"package":"a.a","class":"a.a.Main","profile":0},"aliases":["X","x"]}"#,
        "",
    );
    assert!(decode_aliases(&dup_alias).is_err(), "{dup_alias}");
}

// ---------- frequency ----------

#[test]
fn frequency_off_by_default_clearable_never_exported() {
    let mail = app("com.example.mail", 0);
    let mut store = FrequencyStore::new();
    assert!(!store.is_enabled());
    // Recording while off is a no-op: no history is created.
    assert!(!store.record_launch(&mail));
    assert!(store.is_empty());
    assert_eq!(store.count(&mail), 0);
    assert_eq!(store.bonus_for(&mail), 0);
    // Off encodes to None so the shell deletes the file.
    assert_eq!(encode_frequency(&store), None);

    store.set_enabled(true);
    for _ in 0..20 {
        assert!(store.record_launch(&mail));
    }
    assert_eq!(store.count(&mail), 20);
    assert!(store.bonus_for(&mail) > 0);
    assert!(store.bonus_for(&mail) <= MAX_FREQUENCY_BONUS);
    let text = encode_frequency(&store).unwrap();
    assert_eq!(decode_frequency(&text).unwrap(), store);
    // A counts-while-disabled file is inconsistent and refused.
    let hostile = text.replace("\"enabled\":true", "\"enabled\":false");
    assert!(decode_frequency(&hostile).is_err());
    // Clear keeps the opt-in, drops the counts.
    store.clear();
    assert!(store.is_enabled() && store.is_empty());
    // Turning off deletes the data, not just the ranking.
    store.record_launch(&mail);
    store.set_enabled(false);
    assert!(store.is_empty());
    assert_eq!(encode_frequency(&store), None);
}

#[test]
fn frequency_bonus_reorders_near_ties_not_exact_matches() {
    let entries = vec![
        entry("com.example.mail", "Mail"),
        entry("com.example.maps", "Maps"),
        entry("com.example.mango", "Mango"),
    ];
    let index = SearchIndex::build(&entries, DrawerSort::Alphabetical);
    // Without frequency: prefix matches, shortest remainder first.
    let plain = index.query("ma", 0);
    assert_eq!(plain[0].app.package, "com.example.mail");
    // Heavy Maps use lifts it over Mail for the same prefix query…
    let mut store = FrequencyStore::new();
    store.set_enabled(true);
    for _ in 0..100 {
        store.record_launch(&app("com.example.maps", 0));
    }
    let ranked = index.query_with_frequency("ma", Some(&store), 0);
    assert_eq!(ranked[0].app.package, "com.example.maps");
    // …but an exact label match still beats a frequent near match.
    let exact = index.query_with_frequency("mail", Some(&store), 0);
    assert_eq!(exact[0].app.package, "com.example.mail");
    // Disabled store = plain ranking.
    store.set_enabled(false);
    assert_eq!(index.query_with_frequency("ma", Some(&store), 0), plain);
    // Empty query stays drawer order regardless of frequency.
    store.set_enabled(true);
    store.record_launch(&app("com.example.mango", 0));
    assert_eq!(
        index.query_with_frequency("", Some(&store), 0),
        index.query("", 0)
    );
}

// ---------- shortcut / folder results ----------

fn extras_index() -> SearchIndex {
    let entries = vec![
        entry("com.example.mail", "Mail"),
        entry("com.example.maps", "Maps"),
        entry("com.example.bank", "Bank"),
    ];
    let shortcuts = vec![
        ShortcutSearchEntry::new(app("com.example.mail", 0), "compose", "Compose mail").unwrap(),
        ShortcutSearchEntry::new(app("com.example.bank", 0), "pay", "Pay someone").unwrap(),
        // Owning app not enumerated (locked profile): must not leak.
        ShortcutSearchEntry::new(app("com.secret.app", 10), "vault", "Vault").unwrap(),
        // Duplicate (app, id): first wins.
        ShortcutSearchEntry::new(app("com.example.mail", 0), "compose", "Compose dupe").unwrap(),
    ];
    let folders = vec![
        FolderSearchEntry::new(FolderId(1), "Finance").unwrap(),
        FolderSearchEntry::new(FolderId(2), "Mail").unwrap(),
        FolderSearchEntry::new(FolderId(1), "Finance dupe").unwrap(),
    ];
    SearchIndex::build_with_extras(&entries, &shortcuts, &folders, DrawerSort::Alphabetical)
}

#[test]
fn shortcut_and_folder_hits_rank_sanely() {
    let index = extras_index();
    assert_eq!(index.len(), 3);
    assert_eq!(index.extras_len(), 4); // 2 shortcuts + 2 folders
                                       // App-only query unchanged: no extras.
    assert!(index
        .query("compose", 0)
        .iter()
        .all(|h| h.app.package != "com.secret.app"));
    // Shortcut hit.
    let hits = index.query_all("compose", 0);
    assert!(matches!(
        &hits[0].target,
        SearchTarget::Shortcut { shortcut_id, .. } if shortcut_id == "compose"
    ));
    // Folder hit.
    let hits = index.query_all("finance", 0);
    assert!(matches!(
        &hits[0].target,
        SearchTarget::Folder { id, .. } if *id == FolderId(1)
    ));
    // Exact app name beats the same-named folder.
    let hits = index.query_all("mail", 0);
    assert!(matches!(&hits[0].target, SearchTarget::App(_)));
    assert!(hits
        .iter()
        .any(|h| matches!(&h.target, SearchTarget::Folder { .. })));
    // Locked-profile shortcut never appears.
    assert!(index.query_all("vault", 0).is_empty());
    // Empty query: drawer (apps only), no duplicates.
    let hits = index.query_all("", 0);
    assert_eq!(hits.len(), 3);
    assert!(hits.iter().all(|h| h.target.is_app()));
    // Session narrowing over unified results equals fresh queries,
    // including switching between app-only and unified modes.
    let mut session = SearchSession::new(&index);
    for q in ["c", "co", "com", "comp", "compose", "com", "f", "fi"] {
        assert_eq!(session.query_all(q, 0), index.query_all(q, 0), "{q}");
        assert_eq!(session.query(q, 0), index.query(q, 0), "{q}");
        assert_eq!(session.query_all(q, 0), index.query_all(q, 0), "{q}");
    }
}

// ---------- backup: export bundle ----------

/// Layout with a personal app, a work app, a Private-Space-profile
/// (99) app in a folder + dock + widget + alias + icon override.
fn mixed_state() -> (Layout, Settings, AliasStore) {
    let mut layout = Layout::new(GridSpec::default()).unwrap();
    layout
        .place_app(
            Loc::Home {
                page: 0,
                col: 0,
                row: 0,
            },
            app("com.example.mail", 0),
        )
        .unwrap();
    layout
        .place_app(
            Loc::Home {
                page: 0,
                col: 1,
                row: 0,
            },
            app("com.example.maps", 0),
        )
        .unwrap();
    layout
        .place_app(
            Loc::Home {
                page: 0,
                col: 2,
                row: 0,
            },
            app("com.secret.vault", 99),
        )
        .unwrap();
    // Folder of maps + vault: excluding 99 dissolves it to maps.
    layout
        .drop_on(
            Loc::Home {
                page: 0,
                col: 2,
                row: 0,
            },
            Loc::Home {
                page: 0,
                col: 1,
                row: 0,
            },
            "Mixed",
        )
        .unwrap();
    layout
        .place_app(Loc::Dock { slot: 0 }, app("com.secret.vault", 99))
        .unwrap();
    layout
        .place_widget(WidgetPlacement {
            app_widget_id: 42,
            provider_package: "com.example.clock".into(),
            provider_class: "com.example.clock.ClockWidget".into(),
            profile: ProfileId(0),
            page: 0,
            col: 0,
            row: 1,
            span_cols: 2,
            span_rows: 2,
        })
        .unwrap();
    layout
        .place_widget(WidgetPlacement {
            app_widget_id: 43,
            provider_package: "com.secret.widget".into(),
            provider_class: "com.secret.widget.W".into(),
            profile: ProfileId(99),
            page: 0,
            col: 2,
            row: 1,
            span_cols: 2,
            span_rows: 2,
        })
        .unwrap();
    let mut settings = Settings::default();
    settings
        .icon_overrides
        .insert(app("com.secret.vault", 99), "vault_alt".into());
    settings
        .icon_overrides
        .insert(app("com.example.mail", 0), "mail_alt".into());
    let mut aliases = AliasStore::new();
    aliases
        .add_alias(app("com.example.mail", 0), "Poczta")
        .unwrap();
    aliases
        .add_alias(app("com.secret.vault", 99), "Skarbiec")
        .unwrap();
    (layout, settings, aliases)
}

#[test]
fn export_excludes_profile_and_widget_ids_and_history() {
    let (layout, settings, aliases) = mixed_state();
    let options = ExportOptions::excluding_profiles([ProfileId(99)]);
    let preview = preview_export(&layout, &settings, &aliases, &options).unwrap();
    assert_eq!(preview.excluded_folder_items, 1);
    assert_eq!(preview.excluded_placements, 1); // dock vault
    assert_eq!(preview.excluded_widgets, 1);
    assert_eq!(preview.excluded_aliases, 1);
    assert_eq!(preview.excluded_icon_overrides, 1);
    assert_eq!(preview.widgets.len(), 1);
    assert!(preview.layout.widgets.is_empty());
    preview.layout.validate().unwrap();

    let text = encode_export_bundle(&layout, &settings, &aliases, &options, 1_767_000_000).unwrap();
    for forbidden in [
        "app_widget_id",
        "com.secret",
        "Skarbiec",
        "frequency",
        "search_history",
        "badge_counts",
        "\"logs\"",
        "diagnostics",
        "42",
    ] {
        assert!(
            !text.contains(forbidden),
            "export leaks {forbidden}: {text}"
        );
    }
    assert!(text.contains("Poczta"));
    assert!(text.contains("com.example.clock"));

    let bundle = decode_export_bundle(&text).unwrap();
    assert_eq!(bundle.layout, preview.layout);
    assert_eq!(bundle.aliases, preview.aliases);
    assert_eq!(bundle.widgets, preview.widgets);
    assert_eq!(bundle.exported_at_unix, Some(1_767_000_000));
    // Re-binding a spec needs a fresh positive host id.
    assert!(bundle.widgets[0].bind(0).is_err());
    assert!(bundle.widgets[0].bind(-3).is_err());
    let bound = bundle.widgets[0].bind(7).unwrap();
    assert_eq!(bound.app_widget_id, 7);
    let mut restored = bundle.layout.clone();
    restored.place_widget(bound).unwrap();
    restored.validate().unwrap();
}

#[test]
fn export_without_exclusions_keeps_everything_but_ids() {
    let (layout, settings, aliases) = mixed_state();
    let text = encode_export_bundle(
        &layout,
        &settings,
        &aliases,
        &ExportOptions::default(),
        1_767_000_000,
    )
    .unwrap();
    assert!(!text.contains("app_widget_id"));
    let bundle = decode_export_bundle(&text).unwrap();
    assert_eq!(bundle.widgets.len(), 2);
    assert_eq!(bundle.aliases, aliases);
    let mut expected = layout.clone();
    expected.widgets.clear();
    assert_eq!(bundle.layout, expected);
    // Bad timestamp / invalid layout are errors, not bad backups.
    assert!(
        encode_export_bundle(&layout, &settings, &aliases, &ExportOptions::default(), -1).is_err()
    );
}

#[test]
fn legacy_v2_export_widget_ids_are_stripped_not_trusted() {
    // Hand-written M2-era envelope: widget carries a host id.
    let legacy = r#"{"format":"rustyhome-export","version":2,
      "manifest":{"app":"rustyhome","kind":"layout-export","exported_at_unix":1700000000},
      "layout":{"format":"rustyhome-layout","version":2,
        "grid":{"cols":4,"rows":5,"dock":4},"pages":[[]],
        "dock":[null,null,null,null],"folders":[],
        "widgets":[{"app_widget_id":999,"provider_package":"w.w",
          "provider_class":"w.w.Widget","profile":0,"page":0,"col":0,
          "row":0,"span_cols":2,"span_rows":2}],
        "next_folder_id":1}}"#;
    let bundle = decode_export_bundle(legacy).unwrap();
    assert!(bundle.layout.widgets.is_empty());
    assert_eq!(bundle.widgets.len(), 1);
    assert_eq!(bundle.widgets[0].provider_component(), "w.w/w.w.Widget");
    assert_eq!(bundle.envelope_version, 2);
}

// ---------- backup: undo + prepare ----------

#[test]
fn prepare_import_and_undo_snapshot_round_trip() {
    let (layout, settings, aliases) = mixed_state();
    let export = encode_export_bundle(
        &layout,
        &settings,
        &aliases,
        &ExportOptions::excluding_profiles([ProfileId(99)]),
        1_767_000_000,
    )
    .unwrap();
    // Current state is something else entirely.
    let mut current = Layout::new(GridSpec::default()).unwrap();
    current.place_app_first_free(app("a.a", 0));
    let current_settings = Settings::default();
    let mut current_aliases = AliasStore::new();
    current_aliases.add_alias(app("a.a", 0), "Alpha").unwrap();

    let prepared = prepare_import(
        &current,
        &current_settings,
        &current_aliases,
        &export,
        1_767_000_100,
    )
    .unwrap();
    assert_eq!(prepared.bundle.widgets.len(), 1);
    // Undo snapshot encodes/decodes locally with widget ids intact
    // (mixed_state as the "current" state proves ids survive).
    let snapshot =
        ImportUndoSnapshot::capture(&layout, &settings, &aliases, 1_767_000_100).unwrap();
    let encoded = snapshot.encode();
    assert!(encoded.contains("app_widget_id"));
    let decoded = ImportUndoSnapshot::decode(&encoded).unwrap();
    assert_eq!(decoded, snapshot);
    let (restored_layout, restored_settings, restored_aliases) = decoded.into_parts();
    assert_eq!(restored_layout, layout);
    assert_eq!(restored_settings, settings);
    assert_eq!(restored_aliases, aliases);
    // Hostile import: prepare fails, nothing to apply.
    assert!(prepare_import(
        &current,
        &current_settings,
        &current_aliases,
        "{not json",
        1_767_000_100
    )
    .is_err());
    // An export file is not an undo snapshot and vice versa.
    assert!(ImportUndoSnapshot::decode(&export).is_err());
    assert!(decode_export_bundle(&encoded).is_err());
}

// ---------- backup: hostile inputs ----------

fn envelope(layout_inner: &str) -> String {
    format!(
        "{{\"format\":\"rustyhome-export\",\"version\":3,\
         \"manifest\":{{\"app\":\"rustyhome\",\"kind\":\"layout-export\",\
         \"exported_at_unix\":1700000000,\"exclusions\":[\"log_data\"]}},\
         \"layout\":{layout_inner},\"aliases\":[]}}"
    )
}

fn layout_inner(pages: &str, widgets: &str) -> String {
    format!(
        "{{\"format\":\"rustyhome-layout\",\"version\":2,\
         \"grid\":{{\"cols\":4,\"rows\":5,\"dock\":4}},\"pages\":{pages},\
         \"dock\":[null,null,null,null],\"folders\":[],\
         \"widgets\":{widgets},\"next_folder_id\":1}}"
    )
}

#[test]
fn hostile_envelopes_are_rejected() {
    let good = envelope(&layout_inner("[[]]", "[]"));
    assert!(decode_export_bundle(&good).is_ok());

    let cases: Vec<String> = vec![
        // Future envelope / layout versions.
        good.replace("\"version\":3", "\"version\":4"),
        envelope(&layout_inner("[[]]", "[]").replace("\"version\":2", "\"version\":3")),
        // v1 envelope wrapping a v2 layout (inconsistent).
        good.replace("\"version\":3", "\"version\":1"),
        // Manifest lies.
        good.replace("\"app\":\"rustyhome\"", "\"app\":\"evil\""),
        good.replace("\"kind\":\"layout-export\"", "\"kind\":\"diagnostics\""),
        good.replace("1700000000", "-5"),
        good.replace("1700000000", "99999999999999"),
        good.replace("\"exclusions\":[\"log_data\"]", "\"exclusions\":[\"everything\"]"),
        // History/diagnostics keys smuggled in.
        good.replace("\"aliases\":[]", "\"aliases\":[],\"frequency_history\":[]"),
        good.replace("\"aliases\":[]", "\"aliases\":[],\"search_history\":[]"),
        good.replace("\"aliases\":[]", "\"aliases\":[],\"badge_counts\":{}"),
        // Duplicate keys (ambiguous version).
        good.replace("\"version\":3", "\"version\":3,\"version\":1"),
        // Non-canonical numbers.
        good.replace("\"version\":3", "\"version\":03"),
        good.replace("\"version\":3", "\"version\":3.0"),
        good.replace("\"version\":3", "\"version\":99999999999999999999"),
        // Trailing data / truncation.
        format!("{good} garbage"),
        good[..good.len() / 2].to_string(),
        // Aliases in a pre-v3 envelope.
        good.replace("\"version\":3", "\"version\":2"),
        // Negative profile, control char in package, multi-kind cell.
        envelope(&layout_inner(
            "[[{\"col\":0,\"row\":0,\"app\":{\"package\":\"a.a\",\"class\":\"a.a.Main\",\"profile\":-1}}]]",
            "[]",
        )),
        envelope(&layout_inner(
            "[[{\"col\":0,\"row\":0,\"app\":{\"package\":\"a\\u0000a\",\"class\":\"a.a.Main\",\"profile\":0}}]]",
            "[]",
        )),
        envelope(&layout_inner(
            "[[{\"col\":0,\"row\":0,\"app\":{\"package\":\"a.a\",\"class\":\"a.a.Main\",\"profile\":0},\"folder\":1}]]",
            "[]",
        )),
        // More cells than the grid has.
        envelope(&layout_inner(
            &format!(
                "[[{}]]",
                vec!["{\"col\":0,\"row\":0,\"app\":{\"package\":\"a.a\",\"class\":\"a.a.Main\",\"profile\":0}}"; 21]
                    .join(",")
            ),
            "[]",
        )),
        // Widget specs: overlap, out of bounds, zero span, bad
        // provider, cell underneath, missing page.
        envelope(&layout_inner(
            "[[]]",
            "[{\"provider_package\":\"w.w\",\"provider_class\":\"w.w.W\",\"profile\":0,\"page\":0,\"col\":0,\"row\":0,\"span_cols\":2,\"span_rows\":2},\
              {\"provider_package\":\"x.x\",\"provider_class\":\"x.x.W\",\"profile\":0,\"page\":0,\"col\":1,\"row\":1,\"span_cols\":2,\"span_rows\":2}]",
        )),
        envelope(&layout_inner(
            "[[]]",
            "[{\"provider_package\":\"w.w\",\"provider_class\":\"w.w.W\",\"profile\":0,\"page\":0,\"col\":3,\"row\":0,\"span_cols\":2,\"span_rows\":2}]",
        )),
        envelope(&layout_inner(
            "[[]]",
            "[{\"provider_package\":\"w.w\",\"provider_class\":\"w.w.W\",\"profile\":0,\"page\":0,\"col\":0,\"row\":0,\"span_cols\":0,\"span_rows\":2}]",
        )),
        envelope(&layout_inner(
            "[[]]",
            "[{\"provider_package\":\"w/w\",\"provider_class\":\"w.w.W\",\"profile\":0,\"page\":0,\"col\":0,\"row\":0,\"span_cols\":2,\"span_rows\":2}]",
        )),
        envelope(&layout_inner(
            "[[{\"col\":0,\"row\":0,\"app\":{\"package\":\"a.a\",\"class\":\"a.a.Main\",\"profile\":0}}]]",
            "[{\"provider_package\":\"w.w\",\"provider_class\":\"w.w.W\",\"profile\":0,\"page\":0,\"col\":0,\"row\":0,\"span_cols\":2,\"span_rows\":2}]",
        )),
        envelope(&layout_inner(
            "[[]]",
            "[{\"provider_package\":\"w.w\",\"provider_class\":\"w.w.W\",\"profile\":0,\"page\":9,\"col\":0,\"row\":0,\"span_cols\":2,\"span_rows\":2}]",
        )),
        // Folder id at the overflow edge.
        envelope(
            &layout_inner("[[]]", "[]")
                .replace("\"folders\":[]", "\"folders\":[{\"id\":9223372036854775807,\"name\":\"F\",\"items\":[{\"package\":\"a.a\",\"class\":\"a.a.Main\",\"profile\":0}]}]")
                .replace("\"next_folder_id\":1", "\"next_folder_id\":9223372036854775807"),
        ),
        // Lone / mismatched surrogates.
        envelope(&layout_inner(
            "[[{\"col\":0,\"row\":0,\"app\":{\"package\":\"a.a\",\"class\":\"a.a.Main\",\"profile\":0}}]]",
            "[]",
        ))
        .replace("\"a.a\"", "\"\\ud800\\u0041\""),
        // Deep nesting.
        format!("{{\"format\":\"rustyhome-export\",\"version\":3,\"x\":{}}}", "[".repeat(200)),
        // Node flood well under the byte cap.
        format!("[{}]", vec!["0"; 300_000].join(",")),
        // Oversize input.
        " ".repeat(MAX_IMPORT_BYTES + 1),
    ];
    for (i, case) in cases.iter().enumerate() {
        assert!(
            decode_export_bundle(case).is_err(),
            "hostile case {i} decoded: {}",
            &case[..case.len().min(200)]
        );
    }
}

#[test]
fn mutated_exports_never_panic_and_stay_valid() {
    let (layout, settings, aliases) = mixed_state();
    let text = encode_export_bundle(
        &layout,
        &settings,
        &aliases,
        &ExportOptions::default(),
        1_767_000_000,
    )
    .unwrap();
    let bytes = text.as_bytes();
    // Deterministic xorshift, same style as property.rs.
    let mut state = 0x5EED_u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for _ in 0..4000 {
        let mut mutated = bytes.to_vec();
        match next() % 3 {
            0 => mutated.truncate((next() as usize) % mutated.len()),
            1 => {
                let i = (next() as usize) % mutated.len();
                mutated[i] = next() as u8;
            }
            _ => {
                let i = (next() as usize) % mutated.len();
                mutated.insert(i, next() as u8);
            }
        }
        if let Ok(s) = std::str::from_utf8(&mutated) {
            if let Ok(bundle) = decode_export_bundle(s) {
                bundle.layout.validate().unwrap();
                assert!(bundle.layout.widgets.is_empty());
                bundle.aliases.validate().unwrap();
            }
            if let Ok(snapshot) = ImportUndoSnapshot::decode(s) {
                snapshot.layout().validate().unwrap();
            }
            if let Ok(store) = decode_frequency(s) {
                if !store.is_enabled() {
                    assert!(store.is_empty());
                }
            }
            let _ = decode_aliases(s);
        }
    }
}

#[test]
fn bundle_entry_names_zip_slip_guard() {
    assert!(is_safe_bundle_entry_name("manifest.json"));
    assert!(is_safe_bundle_entry_name("icons/mail.png"));
    for bad in [
        "../evil",
        "a/../../evil",
        "/abs/path",
        "a\\b",
        "C:\\evil",
        "a//b",
        "./x",
        "a/./b",
        "",
        "a\u{0}b",
    ] {
        assert!(!is_safe_bundle_entry_name(bad), "{bad:?}");
    }
    assert!(!is_safe_bundle_entry_name(&"x".repeat(129)));
}
