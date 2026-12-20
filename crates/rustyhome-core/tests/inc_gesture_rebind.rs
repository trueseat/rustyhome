//! Increment CORE: gesture settings in the backup envelope and
//! widget-rebind queue persistence.
//!
//! Contracts under test:
//! - gestures travel as an optional v3 `gestures` object (no
//!   envelope version bump, so 0.4.0 ignores the field and imports
//!   the rest); old exports without it import as `gestures: None`;
//! - hostile gesture values are clamped per gesture (unknown
//!   action -> that gesture's default) while structural hostility
//!   (wrong type, forbidden history keys, pre-v3 placement)
//!   refuses the whole file; frequency data is never exported;
//! - the rebind queue round-trips order-preserved with no host
//!   ids, and a hostile/corrupt/future-version queue file is
//!   refused whole, never partially applied.

use rustyhome_core::gestures::*;
use rustyhome_core::model::*;
use rustyhome_core::persist::*;
use rustyhome_core::search::AliasStore;

fn app(pkg: &str, profile: i32) -> AppId {
    AppId::new(pkg, format!("{pkg}.Main"), ProfileId(profile)).unwrap()
}

fn state() -> (Layout, Settings, AliasStore) {
    let mut layout = Layout::new(GridSpec::default()).unwrap();
    layout.place_app_first_free(app("com.example.mail", 0));
    layout
        .place_widget(WidgetPlacement {
            app_widget_id: 7,
            provider_package: "com.example.clock".into(),
            provider_class: "com.example.clock.ClockWidget".into(),
            profile: ProfileId(0),
            page: 0,
            col: 0,
            row: 1,
            span_cols: 4,
            span_rows: 2,
        })
        .unwrap();
    let mut aliases = AliasStore::new();
    aliases
        .add_alias(app("com.example.mail", 0), "Poczta")
        .unwrap();
    (layout, Settings::default(), aliases)
}

/// Every gesture off its default, so a round-trip that silently
/// substituted defaults would fail.
fn custom_gestures() -> GestureConfig {
    GestureConfig {
        swipe_up: GestureAction::Notifications,
        swipe_down: GestureAction::OpenDrawer,
        double_tap_empty: GestureAction::AddWidget,
        long_press_empty: GestureAction::PreviousPage,
        two_finger_swipe_up: GestureAction::Torch,
        two_finger_swipe_down: GestureAction::Camera,
        edge_swipe_left: GestureAction::Calculator,
        edge_swipe_right: GestureAction::Sleep,
    }
}

fn export_with_gestures() -> String {
    let (layout, settings, aliases) = state();
    encode_export_bundle(
        &layout,
        &settings,
        &aliases,
        &ExportOptions::default().with_gestures(custom_gestures()),
        1_767_000_000,
    )
    .unwrap()
}

/// Minimal valid v3 envelope with a caller-supplied `gestures`
/// fragment (or none), for hostile-value cases.
fn envelope_with_gestures(gestures_fragment: &str) -> String {
    format!(
        "{{\"format\":\"rustyhome-export\",\"version\":3,\
         \"manifest\":{{\"app\":\"rustyhome\",\"kind\":\"layout-export\",\
         \"exported_at_unix\":1700000000,\"exclusions\":[\"log_data\"]}},\
         \"layout\":{{\"format\":\"rustyhome-layout\",\"version\":2,\
         \"grid\":{{\"cols\":4,\"rows\":5,\"dock\":4}},\"pages\":[[]],\
         \"dock\":[null,null,null,null],\"folders\":[],\"widgets\":[],\
         \"next_folder_id\":1}}{gestures_fragment},\"aliases\":[]}}"
    )
}

// ---------- gestures in the envelope ----------

#[test]
fn gestures_round_trip_through_export() {
    let (layout, settings, aliases) = state();
    let options = ExportOptions::default().with_gestures(custom_gestures());
    let preview = preview_export(&layout, &settings, &aliases, &options).unwrap();
    assert_eq!(preview.gestures, Some(custom_gestures()));

    let text = export_with_gestures();
    // Envelope version stays 3 and the field is a plain top-level
    // object: a 0.4.0 build ignores the unknown key and imports
    // layout/settings/aliases/widgets as before.
    assert!(text.contains("\"version\":3"), "{text}");
    assert!(
        text.contains(
            "\"gestures\":{\"swipe_up\":\"notifications\",\"swipe_down\":\"drawer\",\
             \"double_tap_empty\":\"widgets\",\"long_press_empty\":\"previous-page\",\
             \"two_finger_swipe_up\":\"torch\",\"two_finger_swipe_down\":\"camera\",\
             \"edge_swipe_left\":\"calculator\",\"edge_swipe_right\":\"sleep\"}"
        ),
        "{text}"
    );
    // Frequency/history/host ids still have no representation.
    for forbidden in [
        "app_widget_id",
        "frequency",
        "launch_counts",
        "search_history",
        "badge_counts",
        "diagnostics",
    ] {
        assert!(
            !text.contains(forbidden),
            "export leaks {forbidden}: {text}"
        );
    }

    let bundle = decode_export_bundle(&text).unwrap();
    assert_eq!(bundle.gestures, Some(custom_gestures()));
    assert_eq!(bundle.envelope_version, 3);
    assert_eq!(bundle.widgets.len(), 1);
    assert_eq!(bundle.aliases, aliases);
    // Canonical: re-exporting the decoded state (widgets re-bound
    // under a fresh id, as the shell would) is byte-identical.
    let mut relayout = bundle.layout.clone();
    relayout
        .place_widget(bundle.widgets[0].bind(99).unwrap())
        .unwrap();
    let again = encode_export_bundle(
        &relayout,
        &bundle.settings,
        &bundle.aliases,
        &ExportOptions::default().with_gestures(bundle.gestures.unwrap()),
        1_767_000_000,
    )
    .unwrap();
    assert_eq!(again, text);
}

#[test]
fn export_without_gestures_is_byte_identical_to_pre_gesture_form() {
    let (layout, settings, aliases) = state();
    // Default options (the pre-wiring shell path) omit the field
    // rather than fabricating defaults.
    let text = encode_export_bundle(
        &layout,
        &settings,
        &aliases,
        &ExportOptions::default(),
        1_767_000_000,
    )
    .unwrap();
    assert!(!text.contains("gestures"), "{text}");
    assert_eq!(decode_export_bundle(&text).unwrap().gestures, None);
    // Legacy encode_export likewise carries no gestures.
    let legacy = encode_export(&layout, &settings, 1_767_000_000);
    assert!(!legacy.contains("gestures"), "{legacy}");
    assert_eq!(decode_export_bundle(&legacy).unwrap().gestures, None);
}

#[test]
fn old_exports_import_with_gestures_none() {
    // Hand-written v3 (0.4.0 shape), v2 and v1 envelopes: all
    // import, all report gestures: None so the shell leaves the
    // current gestures untouched instead of resetting them.
    let v3 = envelope_with_gestures("");
    assert_eq!(decode_export_bundle(&v3).unwrap().gestures, None);

    let v2 = r#"{"format":"rustyhome-export","version":2,
      "manifest":{"app":"rustyhome","kind":"layout-export","exported_at_unix":1700000000},
      "layout":{"format":"rustyhome-layout","version":2,
        "grid":{"cols":4,"rows":5,"dock":4},"pages":[[]],
        "dock":[null,null,null,null],"folders":[],"widgets":[],
        "next_folder_id":1}}"#;
    let bundle = decode_export_bundle(v2).unwrap();
    assert_eq!(bundle.gestures, None);
    assert_eq!(bundle.envelope_version, 2);

    let v1 = r#"{"format":"rustyhome-export","version":1,
      "manifest":{"app":"rustyhome"},
      "layout":{"format":"rustyhome-layout","version":1,
        "grid":{"cols":4,"rows":5,"dock":4},"pages":[[]],
        "dock":[null,null,null,null],"folders":[],"next_folder_id":1}}"#;
    assert_eq!(decode_export_bundle(v1).unwrap().gestures, None);
}

#[test]
fn gestures_are_not_filtered_by_profile_exclusions() {
    // Gestures name no profile/package, so excluding Private Space
    // must not drop or alter them.
    let (layout, settings, aliases) = state();
    let options =
        ExportOptions::excluding_profiles([ProfileId(99)]).with_gestures(custom_gestures());
    let text = encode_export_bundle(&layout, &settings, &aliases, &options, 1_767_000_000).unwrap();
    assert_eq!(
        decode_export_bundle(&text).unwrap().gestures,
        Some(custom_gestures())
    );
}

#[test]
fn hostile_gesture_values_clamp_per_gesture() {
    // Unknown action (newer build), missing fields, unknown extra
    // keys: degrade to defaults per gesture, rest imports.
    let text = envelope_with_gestures(
        ",\"gestures\":{\"swipe_up\":\"flashlight\",\"swipe_down\":\"settings\",\
         \"future_gesture\":\"drawer\"}",
    );
    let gestures = decode_export_bundle(&text).unwrap().gestures.unwrap();
    assert_eq!(gestures.swipe_up, GestureAction::OpenDrawer); // default
    assert_eq!(gestures.swipe_down, GestureAction::OpenSettings);
    // Missing fields (incl. the newer two-finger/edge ones, as in
    // a pre-quick-access backup) keep their defaults.
    assert_eq!(gestures.double_tap_empty, GestureAction::QuickAccess);
    assert_eq!(gestures.long_press_empty, GestureAction::HomeOptions);
    assert_eq!(gestures.two_finger_swipe_down, GestureAction::QuickAccess);
    assert_eq!(gestures.edge_swipe_right, GestureAction::QuickAccess);

    // Empty object = all defaults, still Some (the export did
    // carry a gestures object).
    let text = envelope_with_gestures(",\"gestures\":{}");
    assert_eq!(
        decode_export_bundle(&text).unwrap().gestures,
        Some(GestureConfig::default())
    );

    // "search" is the Search action (Apps surface, search focused),
    // as in gestures.txt.
    let text = envelope_with_gestures(",\"gestures\":{\"swipe_up\":\"search\"}");
    assert_eq!(
        decode_export_bundle(&text)
            .unwrap()
            .gestures
            .unwrap()
            .swipe_up,
        GestureAction::Search
    );

    // An action string that tries to name an app is just unknown.
    let text = envelope_with_gestures(
        ",\"gestures\":{\"double_tap_empty\":\"launch:com.evil/com.evil.Main\"}",
    );
    assert_eq!(
        decode_export_bundle(&text)
            .unwrap()
            .gestures
            .unwrap()
            .double_tap_empty,
        GestureAction::QuickAccess // clamped to the default, never a launch
    );
}

#[test]
fn structurally_hostile_gestures_refuse_whole_import() {
    let cases = [
        // Not an object.
        ",\"gestures\":\"drawer\"",
        ",\"gestures\":[\"drawer\"]",
        ",\"gestures\":null",
        ",\"gestures\":7",
        // Known field with a non-string value.
        ",\"gestures\":{\"swipe_up\":7}",
        ",\"gestures\":{\"swipe_up\":null}",
        ",\"gestures\":{\"swipe_up\":true}",
        ",\"gestures\":{\"swipe_up\":[\"drawer\"]}",
        ",\"gestures\":{\"swipe_up\":{\"action\":\"drawer\"}}",
        // Overlong / control-char strings are structural, not a
        // future action name.
        ",\"gestures\":{\"swipe_up\":\"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"}",
        ",\"gestures\":{\"swipe_up\":\"draw\\u0007er\"}",
        // Forbidden history/diagnostics keys smuggled inside.
        ",\"gestures\":{\"frequency\":{\"com.example.mail\":42}}",
        ",\"gestures\":{\"swipe_up\":\"drawer\",\"launch_counts\":[]}",
        ",\"gestures\":{\"badge_counts\":{}}",
        // Duplicate key (parser-level refusal).
        ",\"gestures\":{\"swipe_up\":\"drawer\",\"swipe_up\":\"none\"}",
    ];
    for fragment in cases {
        let text = envelope_with_gestures(fragment);
        assert!(
            decode_export_bundle(&text).is_err(),
            "hostile gestures decoded: {fragment}"
        );
    }

    // Gestures in a pre-v3 envelope are inconsistent (like
    // aliases) and refused, not silently honoured.
    let v2_with_gestures = envelope_with_gestures(",\"gestures\":{\"swipe_up\":\"none\"}")
        .replace("\"version\":3", "\"version\":2");
    assert!(decode_export_bundle(&v2_with_gestures).is_err());
}

#[test]
fn frequency_data_is_never_exported_or_imported_with_gestures() {
    // Even with gestures opted in, there is no parameter that
    // could add frequency data, and a file claiming to carry it
    // (top level or inside gestures) is refused whole.
    let text = export_with_gestures();
    assert!(!text.contains("frequency"), "{text}");
    let smuggled = format!(
        "{},\"frequency\":{{\"com.example.mail\":42}}}}\n",
        text.trim_end().strip_suffix('}').unwrap()
    );
    assert_ne!(smuggled, text);
    assert!(decode_export_bundle(&smuggled).is_err());
}

// ---------- gestures + import undo ----------

#[test]
fn prepare_import_with_gestures_captures_undo_gestures() {
    let (layout, settings, aliases) = state();
    let current_gestures = GestureConfig {
        swipe_up: GestureAction::HomeOptions,
        ..GestureConfig::default()
    };
    let prepared = prepare_import_with_gestures(
        &layout,
        &settings,
        &aliases,
        Some(current_gestures),
        &export_with_gestures(),
        1_767_000_100,
    )
    .unwrap();
    assert_eq!(prepared.bundle.gestures, Some(custom_gestures()));
    assert_eq!(prepared.undo.gestures(), Some(current_gestures));

    // Undo snapshot round-trips gestures through its local file
    // form; into_parts tuple is unchanged for the existing shell.
    let encoded = prepared.undo.encode();
    assert!(encoded.contains("\"gestures\""), "{encoded}");
    let decoded = ImportUndoSnapshot::decode(&encoded).unwrap();
    assert_eq!(decoded, prepared.undo);
    assert_eq!(decoded.gestures(), Some(current_gestures));
    let (restored_layout, _, _) = decoded.into_parts();
    assert_eq!(restored_layout, layout);

    // Legacy paths capture no gestures: undo leaves gestures as-is.
    let legacy = prepare_import(
        &layout,
        &settings,
        &aliases,
        &export_with_gestures(),
        1_767_000_100,
    )
    .unwrap();
    assert_eq!(legacy.undo.gestures(), None);
    assert!(!legacy.undo.encode().contains("\"gestures\""));
    // An undo file without the field (older build) still decodes.
    let decoded_legacy = ImportUndoSnapshot::decode(&legacy.undo.encode()).unwrap();
    assert_eq!(decoded_legacy.gestures(), None);

    // Hostile gestures inside an undo file refuse it whole.
    let hostile = encoded.replace("\"swipe_up\":\"home-options\"", "\"swipe_up\":7");
    assert_ne!(hostile, encoded);
    assert!(ImportUndoSnapshot::decode(&hostile).is_err());
}

// ---------- widget rebind queue ----------

fn spec(pkg: &str, profile: i32, page: usize, col: u8, row: u8, sc: u8, sr: u8) -> ExportedWidget {
    ExportedWidget {
        provider_package: pkg.into(),
        provider_class: format!("{pkg}.Widget"),
        profile: ProfileId(profile),
        page,
        col,
        row,
        span_cols: sc,
        span_rows: sr,
    }
}

fn sample_queue() -> WidgetRebindQueue {
    WidgetRebindQueue::new(
        vec![
            spec("com.example.clock", 0, 0, 0, 1, 4, 2),
            spec("com.example.weather", 10, 1, 0, 0, 2, 2),
            // Same provider again at a different rect is legit.
            spec("com.example.clock", 0, 1, 2, 0, 2, 2),
        ],
        1_767_000_000,
    )
    .unwrap()
}

#[test]
fn rebind_queue_round_trips_order_preserved_without_host_ids() {
    let queue = sample_queue();
    let text = queue.encode().unwrap();
    assert!(
        text.contains("\"format\":\"rustyhome-widget-rebind\""),
        "{text}"
    );
    assert!(text.contains("\"version\":1"), "{text}");
    assert!(!text.contains("app_widget_id"), "{text}");
    assert!(!text.contains("frequency"), "{text}");
    let decoded = WidgetRebindQueue::decode(&text).unwrap();
    assert_eq!(decoded, queue);
    assert_eq!(decoded.widgets[0].provider_package, "com.example.clock");
    assert_eq!(decoded.widgets[1].profile, ProfileId(10));
    // Canonical re-encode.
    assert_eq!(decoded.encode().unwrap(), text);

    // Empty queue round-trips (shell should clear the file
    // instead, but the format itself is total).
    let empty = WidgetRebindQueue::new(Vec::new(), 1_767_000_000).unwrap();
    assert!(empty.is_empty());
    assert_eq!(
        WidgetRebindQueue::decode(&empty.encode().unwrap()).unwrap(),
        empty
    );
}

#[test]
fn rebind_queue_from_pending_keeps_in_flight_spec() {
    let a = spec("a.a", 0, 0, 0, 0, 2, 2);
    let b = spec("b.b", 0, 0, 2, 0, 2, 2);
    // Bind for `a` started: shell removed it from pending. The
    // persisted queue must still contain it, at the head.
    let queue =
        WidgetRebindQueue::from_pending(std::slice::from_ref(&b), Some(&a), 1_767_000_000).unwrap();
    assert_eq!(queue.widgets, vec![a.clone(), b.clone()]);
    // Already queued (not yet removed): no duplicate.
    let queue =
        WidgetRebindQueue::from_pending(&[a.clone(), b.clone()], Some(&a), 1_767_000_000).unwrap();
    assert_eq!(queue.widgets, vec![a.clone(), b.clone()]);
    // No in-flight spec: pending as-is.
    let queue =
        WidgetRebindQueue::from_pending(std::slice::from_ref(&b), None, 1_767_000_000).unwrap();
    assert_eq!(queue.widgets, vec![b]);
}

fn queue_text(widgets: &str) -> String {
    format!(
        "{{\"format\":\"rustyhome-widget-rebind\",\"version\":1,\
         \"saved_at_unix\":1767000000,\"widgets\":{widgets}}}"
    )
}

fn spec_json(extra: &str) -> String {
    format!(
        "{{\"provider_package\":\"w.w\",\"provider_class\":\"w.w.Widget\",\
         \"profile\":0,\"page\":0,\"col\":0,\"row\":0,\"span_cols\":2,\"span_rows\":2{extra}}}"
    )
}

#[test]
fn hostile_rebind_queues_are_refused_whole() {
    let good = queue_text(&format!("[{}]", spec_json("")));
    assert!(WidgetRebindQueue::decode(&good).is_ok());

    let cases: Vec<String> = vec![
        // Wrong format / versions (future refused, never guessed).
        good.replace("rustyhome-widget-rebind", "rustyhome-export"),
        good.replace("\"version\":1", "\"version\":2"),
        good.replace("\"version\":1", "\"version\":0"),
        good.replace("\"version\":1,", ""),
        // Timestamp missing / out of range.
        good.replace("\"saved_at_unix\":1767000000,", ""),
        good.replace("1767000000", "-1"),
        good.replace("1767000000", "99999999999"),
        // Widgets missing / wrong type / spec not an object.
        queue_text("null"),
        "{\"format\":\"rustyhome-widget-rebind\",\"version\":1,\"saved_at_unix\":1767000000}"
            .into(),
        queue_text("[7]"),
        queue_text("[null]"),
        // A host id is refused, never stripped-and-trusted.
        queue_text(&format!("[{}]", spec_json(",\"app_widget_id\":999"))),
        // Forbidden history keys, top level and inside a spec.
        queue_text(&format!("[{}]", spec_json(",\"frequency\":{}"))),
        good.replace("\"widgets\"", "\"launch_counts\":[],\"widgets\""),
        // Duplicate spec / overlapping specs.
        queue_text(&format!("[{},{}]", spec_json(""), spec_json(""))),
        queue_text(&format!(
            "[{},{}]",
            spec_json(""),
            spec_json("").replace("\"col\":0", "\"col\":1")
        )),
        // Geometry no legal grid/page can hold.
        queue_text(&format!(
            "[{}]",
            spec_json("").replace("\"page\":0", "\"page\":64")
        )),
        queue_text(&format!(
            "[{}]",
            spec_json("").replace("\"page\":0", "\"page\":-1")
        )),
        queue_text(&format!(
            "[{}]",
            spec_json("").replace("\"col\":0", "\"col\":11")
        )), // 11 + span 2 > 12
        queue_text(&format!(
            "[{}]",
            spec_json("").replace("\"span_cols\":2", "\"span_cols\":0")
        )),
        queue_text(&format!(
            "[{}]",
            spec_json("").replace("\"span_rows\":2", "\"span_rows\":13")
        )),
        queue_text(&format!(
            "[{}]",
            spec_json("").replace("\"profile\":0", "\"profile\":-1")
        )),
        // Provider component hostility.
        queue_text(&format!(
            "[{}]",
            spec_json("").replace("\"w.w\"", "\"w.w/evil\"")
        )),
        queue_text(&format!(
            "[{}]",
            spec_json("").replace("\"provider_package\":\"w.w\"", "\"provider_package\":\"\"")
        )),
        queue_text(&format!(
            "[{}]",
            spec_json("").replace("\"w.w.Widget\"", "\"w.w Widget\"")
        )),
        // Missing spec field.
        queue_text(&format!(
            "[{}]",
            spec_json("").replace("\"span_cols\":2,", "")
        )),
        // Duplicate JSON key, trailing data, oversize.
        good.replace("\"version\":1", "\"version\":1,\"version\":1"),
        format!("{good} garbage"),
        " ".repeat(MAX_IMPORT_BYTES + 1),
        "{not json".into(),
        "".into(),
    ];
    for (i, case) in cases.iter().enumerate() {
        assert!(
            WidgetRebindQueue::decode(case).is_err(),
            "hostile queue case {i} decoded: {}",
            &case[..case.len().min(200)]
        );
    }

    // Spec-count cap: MAX_REBIND_SPECS + 1 distinct, non-overlapping
    // specs (vary page; 64 pages x 36 rects is plenty) still refuse.
    let mut many = String::from("[");
    for i in 0..=MAX_REBIND_SPECS {
        if i > 0 {
            many.push(',');
        }
        let page = i / 36;
        let cell = i % 36;
        many.push_str(&format!(
            "{{\"provider_package\":\"w.w\",\"provider_class\":\"w.w.Widget\",\
             \"profile\":0,\"page\":{page},\"col\":{},\"row\":{},\
             \"span_cols\":2,\"span_rows\":2}}",
            (cell % 6) * 2,
            (cell / 6) * 2
        ));
    }
    many.push(']');
    assert!(WidgetRebindQueue::decode(&queue_text(&many)).is_err());
}

#[test]
fn rebind_queue_encode_validates_hand_built_state() {
    // Public fields mutated into an invalid queue: encode errors
    // instead of writing a bad file.
    let mut queue = sample_queue();
    queue.widgets.push(queue.widgets[0].clone()); // duplicate/overlap
    assert!(queue.encode().is_err());
    assert!(queue.validate().is_err());

    let mut queue = sample_queue();
    queue.saved_at_unix = -5;
    assert!(queue.encode().is_err());

    assert!(WidgetRebindQueue::new(vec![spec("w.w", 0, 99, 0, 0, 2, 2)], 1_767_000_000).is_err());
}

#[test]
fn rebind_queue_file_save_load_clear() {
    let dir =
        std::env::temp_dir().join(format!("rustyhome-core-rebind-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("widget-rebind.json");

    // Missing file = nothing pending; clearing is idempotent.
    assert_eq!(load_rebind_queue(&path).unwrap(), None);
    clear_rebind_queue(&path).unwrap();

    // Save -> simulated restart -> load restores the exact queue.
    let queue = sample_queue();
    save_rebind_queue(&path, &queue).unwrap();
    assert_eq!(load_rebind_queue(&path).unwrap(), Some(queue.clone()));

    // Mutated queue (head restored/skipped) re-saves in place.
    let mut shrunk = queue.clone();
    shrunk.widgets.remove(0);
    shrunk.saved_at_unix += 60;
    save_rebind_queue(&path, &shrunk).unwrap();
    assert_eq!(load_rebind_queue(&path).unwrap(), Some(shrunk));

    // Corrupt file is an error, never a partial queue.
    std::fs::write(&path, b"{torn").unwrap();
    assert!(load_rebind_queue(&path).is_err());

    clear_rebind_queue(&path).unwrap();
    assert_eq!(load_rebind_queue(&path).unwrap(), None);
    clear_rebind_queue(&path).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn mutated_gesture_and_rebind_inputs_never_panic() {
    let export = export_with_gestures();
    let queue = sample_queue().encode().unwrap();
    // Deterministic xorshift, same style as m3_core.rs.
    let mut state = 0x6E57_u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for source in [&export, &queue] {
        let bytes = source.as_bytes();
        for _ in 0..3000 {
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
                    // Gestures, when present, are closed-enum values
                    // by construction; re-exporting must succeed.
                    if let Some(gestures) = bundle.gestures {
                        assert!(GestureAction::ALL.contains(&gestures.swipe_up));
                    }
                }
                if let Ok(decoded) = WidgetRebindQueue::decode(s) {
                    decoded.validate().unwrap();
                    assert!(decoded.widgets.len() <= MAX_REBIND_SPECS);
                    assert!(decoded.encode().is_ok());
                }
                if let Ok(snapshot) = ImportUndoSnapshot::decode(s) {
                    snapshot.layout().validate().unwrap();
                }
            }
        }
    }
}
