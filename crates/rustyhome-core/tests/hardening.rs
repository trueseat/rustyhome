//! Hardening tests: hostile backup import + search edge cases.
//!
//! Complements `property.rs` (layout mutation invariants, single-byte
//! decoder mutations) and `m3_core.rs` (hand-written hostile
//! envelopes) with:
//!
//! - structured fuzz: random JSON documents and multi-byte splice
//!   mutations of valid files, fed to *every* decoder (layout, export
//!   bundle, aliases, frequency, import-undo). Contract: never panic;
//!   anything that decodes satisfies the model invariants and
//!   re-encodes to a canonical form that decodes to the same value
//!   (encode is a fixed point after the first pass);
//! - bounded-input boundaries: byte cap, nesting depth, node/object/
//!   array/string caps, and every collection cap in the format, each
//!   checked at the limit and one past it;
//! - parser strictness: duplicate keys (including `\u`-escaped
//!   spellings), non-canonical numbers, BOM, raw control characters;
//! - unicode: folder/shortcut/alias round-trips (combining marks,
//!   RTL, ZWJ emoji, surrogate-pair escapes) and search diacritic
//!   folding across Polish/Czech/Romanian/Turkish/Vietnamese labels,
//!   plus an exhaustive-BMP `normalize` property;
//! - search properties over a 320-app index: incremental session
//!   equals fresh queries under random edit sequences (append,
//!   backspace, paste, clear; app-only and unified; with frequency),
//!   ranking/limit invariants, huge queries/labels/alias lists stay
//!   bounded and correct;
//! - alias/frequency store properties under random operation
//!   sequences (caps, atomic rejection, off-means-empty).
//!
//! Four `#[ignore]`d regression tests at the bottom (plus one
//! ignored host perf harness) cover bugs found by this suite that
//! live in `src/` (outside this
//! track's file ownership). They assert the *desired* behaviour and
//! currently fail; un-ignore them when the fixes land. Details are
//! in each test's comment.
//!
//! Zero dependencies, fixed seeds: every failure reproduces.

use rustyhome_core::model::*;
use rustyhome_core::persist::*;
use rustyhome_core::search::*;

// ---------- shared helpers ----------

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

fn app(pkg: &str, profile: i32) -> AppId {
    AppId::new(pkg, format!("{pkg}.Main"), ProfileId(profile)).unwrap()
}

/// A state exercising every format feature at once, with unicode in
/// the user-visible strings.
fn fixture() -> (Layout, Settings, AliasStore, FrequencyStore) {
    let mut layout = Layout::new(GridSpec::default()).unwrap();
    layout
        .place_app(
            Loc::Home {
                page: 0,
                col: 0,
                row: 0,
            },
            app("pl.zabka.app", 0),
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
        .drop_on(
            Loc::Home {
                page: 0,
                col: 1,
                row: 0,
            },
            Loc::Home {
                page: 0,
                col: 0,
                row: 0,
            },
            "Narzędzia 🛠️ مرحبا",
        )
        .unwrap();
    layout
        .place_app(Loc::Dock { slot: 0 }, app("com.example.mail", 10))
        .unwrap();
    layout
        .place_widget(WidgetPlacement {
            app_widget_id: 7,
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
    let mut settings = Settings::default();
    settings
        .icon_overrides
        .insert(app("com.example.mail", 10), "mail_alt".into());
    settings.icon_pack = Some("com.example.iconpack".into());
    let mut aliases = AliasStore::new();
    aliases
        .add_alias(app("pl.zabka.app", 0), "Żabka sklep")
        .unwrap();
    aliases
        .add_alias(app("com.example.mail", 10), "Poczta")
        .unwrap();
    let mut frequency = FrequencyStore::new();
    frequency.set_enabled(true);
    frequency.record_launch(&app("com.example.mail", 10));
    (layout, settings, aliases, frequency)
}

fn fixture_texts() -> Vec<String> {
    let (layout, settings, aliases, frequency) = fixture();
    vec![
        encode_layout(&layout, &settings),
        encode_export_bundle(
            &layout,
            &settings,
            &aliases,
            &ExportOptions::default(),
            1_767_000_000,
        )
        .unwrap(),
        encode_aliases(&aliases),
        encode_frequency(&frequency).unwrap(),
        ImportUndoSnapshot::capture(&layout, &settings, &aliases, 1_767_000_000)
            .unwrap()
            .encode(),
    ]
}

/// Feed `text` to every decoder. Returns how many accepted it.
/// Any acceptance must satisfy the invariants and canonicalise:
/// decode -> encode -> decode is the identity, and the second
/// encode is byte-identical to the first.
fn check_all_decoders(text: &str) -> usize {
    let mut accepted = 0;
    if let Ok((layout, settings)) = decode_layout(text) {
        accepted += 1;
        layout.validate().unwrap();
        settings.validate().unwrap();
        let once = encode_layout(&layout, &settings);
        let (layout2, settings2) = decode_layout(&once).unwrap();
        assert_eq!((&layout2, &settings2), (&layout, &settings));
        assert_eq!(encode_layout(&layout2, &settings2), once);
    }
    if let Ok(bundle) = decode_export_bundle(text) {
        accepted += 1;
        bundle.layout.validate().unwrap();
        bundle.settings.validate().unwrap();
        bundle.aliases.validate().unwrap();
        assert!(
            bundle.layout.widgets.is_empty(),
            "imported layout must not carry widget host ids"
        );
        for spec in &bundle.widgets {
            spec.validate().unwrap();
        }
        // Re-exporting the decoded state (widget specs are the
        // shell's to re-bind, so they do not re-enter here) must
        // decode back to the same layout/settings/aliases.
        let re = encode_export_bundle(
            &bundle.layout,
            &bundle.settings,
            &bundle.aliases,
            &ExportOptions::default(),
            bundle.exported_at_unix.unwrap_or(0),
        )
        .unwrap();
        let bundle2 = decode_export_bundle(&re).unwrap();
        assert_eq!(bundle2.layout, bundle.layout);
        assert_eq!(bundle2.settings, bundle.settings);
        assert_eq!(bundle2.aliases, bundle.aliases);
        assert!(bundle2.widgets.is_empty());
    }
    if let Ok(store) = decode_aliases(text) {
        accepted += 1;
        store.validate().unwrap();
        let once = encode_aliases(&store);
        assert_eq!(decode_aliases(&once).unwrap(), store);
        assert_eq!(encode_aliases(&decode_aliases(&once).unwrap()), once);
    }
    if let Ok(store) = decode_frequency(text) {
        accepted += 1;
        if store.is_enabled() {
            let once = encode_frequency(&store).unwrap();
            assert_eq!(decode_frequency(&once).unwrap(), store);
        } else {
            // Off means no counts exist, in memory or on disk.
            assert!(store.is_empty());
            assert_eq!(encode_frequency(&store), None);
        }
        assert!(store.len() <= MAX_FREQUENCY_ENTRIES);
        for count in store.counts().values() {
            assert!((1..=MAX_LAUNCH_COUNT).contains(count));
        }
    }
    if let Ok(snapshot) = ImportUndoSnapshot::decode(text) {
        accepted += 1;
        snapshot.layout().validate().unwrap();
        snapshot.settings().validate().unwrap();
        snapshot.aliases().validate().unwrap();
        let once = snapshot.encode();
        assert_eq!(ImportUndoSnapshot::decode(&once).unwrap(), snapshot);
    }
    accepted
}

// ---------- structured fuzz: random JSON ----------

const JSON_KEYS: &[&str] = &[
    "format",
    "version",
    "layout",
    "manifest",
    "aliases",
    "pages",
    "dock",
    "folders",
    "widgets",
    "grid",
    "cols",
    "rows",
    "app",
    "package",
    "class",
    "profile",
    "name",
    "items",
    "settings",
    "counts",
    "enabled",
    "created_at_unix",
    "exported_at_unix",
    "exclusions",
    "kind",
    "col",
    "row",
    "folder",
    "shortcut",
    "shortcut_id",
    "label",
    "next_folder_id",
    "icon_pack",
    "icon_overrides",
    "drawable",
    "app_widget_id",
    "provider_package",
    "provider_class",
    "span_cols",
    "span_rows",
    "page",
    "frequency",
    "logs",
    "x",
    "",
];
const JSON_STRINGS: &[&str] = &[
    "rustyhome-layout",
    "rustyhome-export",
    "rustyhome-aliases",
    "rustyhome-frequency",
    "rustyhome-import-undo",
    "rustyhome",
    "layout-export",
    "a.a",
    "a.a.Main",
    "Żabka",
    "e\u{301}clair",
    "مرحبا",
    "🛠️",
    "",
    "alphabetical",
    "profile_then_alphabetical",
    "circle",
    "log_data",
    "a/b",
    "a b",
    "\u{7}",
    "x",
];
const JSON_NUMBERS: &[&str] = &[
    "0",
    "1",
    "2",
    "3",
    "4",
    "-1",
    "-0",
    "10",
    "99",
    "255",
    "256",
    "1024",
    "1700000000",
    "4102444800",
    "4102444801",
    "2147483647",
    "2147483648",
    "9223372036854775807",
    "-9223372036854775808",
];

fn json_string_literal(s: &str) -> String {
    let mut out = String::from("\"");
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn random_json(rng: &mut Rng, depth: usize) -> String {
    let choice = if depth >= 5 {
        rng.below(5)
    } else {
        rng.below(9)
    };
    match choice {
        0 => "null".into(),
        1 => rng.pick(&["true", "false"]).to_string(),
        2 => rng.pick(JSON_NUMBERS).to_string(),
        3 | 4 => json_string_literal(rng.pick(JSON_STRINGS)),
        5 | 6 => {
            let n = rng.below(5);
            let items: Vec<String> = (0..n).map(|_| random_json(rng, depth + 1)).collect();
            format!("[{}]", items.join(","))
        }
        _ => {
            let n = rng.below(6);
            let mut pairs = Vec::new();
            for _ in 0..n {
                pairs.push(format!(
                    "{}:{}",
                    json_string_literal(rng.pick(JSON_KEYS)),
                    random_json(rng, depth + 1)
                ));
            }
            format!("{{{}}}", pairs.join(","))
        }
    }
}

#[test]
fn random_json_documents_never_panic_any_decoder() {
    let mut rng = Rng(0x0BAD_C0DE);
    for i in 0..6000 {
        // Bias half the documents toward a plausible envelope shape
        // so the deeper validation paths get exercised, not just the
        // format check.
        let text = if i % 2 == 0 {
            format!(
                "{{\"format\":{},\"version\":{},\"layout\":{},\"aliases\":{},\"counts\":{},\"enabled\":{},\"manifest\":{}}}",
                json_string_literal(rng.pick(JSON_STRINGS)),
                rng.pick(JSON_NUMBERS),
                random_json(&mut rng, 1),
                random_json(&mut rng, 1),
                random_json(&mut rng, 1),
                rng.pick(&["true", "false"]),
                random_json(&mut rng, 1),
            )
        } else {
            random_json(&mut rng, 0)
        };
        check_all_decoders(&text);
    }
}

// ---------- structured fuzz: splice mutations of valid files ----------

#[test]
fn splice_mutations_of_valid_files_never_panic_and_stay_canonical() {
    let texts = fixture_texts();
    let mut rng = Rng(0xFEED_FACE);
    let mut accepted = 0usize;
    for _ in 0..8000 {
        let base = rng.pick(&texts).clone();
        let bytes = base.as_bytes();
        let mut mutated = bytes.to_vec();
        match rng.below(6) {
            // Delete a slice.
            0 => {
                let start = rng.below(mutated.len());
                let end = (start + 1 + rng.below(64)).min(mutated.len());
                mutated.drain(start..end);
            }
            // Duplicate a slice elsewhere (key/section duplication).
            1 => {
                let start = rng.below(mutated.len());
                let end = (start + 1 + rng.below(64)).min(mutated.len());
                let slice: Vec<u8> = mutated[start..end].to_vec();
                let at = rng.below(mutated.len() + 1);
                for (i, b) in slice.iter().enumerate() {
                    mutated.insert(at + i, *b);
                }
            }
            // Swap two slices.
            2 => {
                let a = rng.below(mutated.len());
                let b = rng.below(mutated.len());
                mutated.swap(a, b);
                let a = rng.below(mutated.len());
                mutated[a] = *rng.pick(b"{}[],:\"0123456789truefalsn\\u ".as_slice());
            }
            // Insert a random JSON fragment.
            3 => {
                let frag = random_json(&mut rng, 3);
                let at = rng.below(mutated.len() + 1);
                for (i, b) in frag.bytes().enumerate() {
                    mutated.insert(at + i, b);
                }
            }
            // Truncate.
            4 => mutated.truncate(rng.below(mutated.len())),
            // Several byte flips at once.
            _ => {
                for _ in 0..1 + rng.below(8) {
                    let i = rng.below(mutated.len());
                    mutated[i] = rng.next() as u8;
                }
            }
        }
        if let Ok(s) = std::str::from_utf8(&mutated) {
            accepted += check_all_decoders(s);
        }
    }
    // The mutation mix must actually reach the accept paths
    // sometimes, otherwise this test proves little.
    assert!(accepted > 0, "no mutated file ever decoded");
}

// ---------- bounded inputs: caps at the limit and one past ----------

fn envelope_with_unknown(unknown_value: &str) -> String {
    format!(
        "{{\"format\":\"rustyhome-export\",\"version\":3,\
         \"manifest\":{{\"app\":\"rustyhome\",\"kind\":\"layout-export\",\
         \"exported_at_unix\":1700000000,\"exclusions\":[\"log_data\"]}},\
         \"layout\":{{\"format\":\"rustyhome-layout\",\"version\":2,\
         \"grid\":{{\"cols\":4,\"rows\":5,\"dock\":4}},\"pages\":[[]],\
         \"dock\":[null,null,null,null],\"folders\":[],\"widgets\":[],\
         \"next_folder_id\":1}},\"aliases\":[],\"x\":{unknown_value}}}"
    )
}

fn layout_doc(pages: &str, folders: &str, widgets: &str, settings: &str) -> String {
    format!(
        "{{\"format\":\"rustyhome-layout\",\"version\":2,\
         \"grid\":{{\"cols\":4,\"rows\":5,\"dock\":4}},\"pages\":{pages},\
         \"dock\":[null,null,null,null],\"folders\":{folders},\
         \"widgets\":{widgets},\"next_folder_id\":1,\"settings\":{settings}}}"
    )
}

#[test]
fn byte_cap_is_exact_for_every_decoder() {
    let texts = fixture_texts();
    for text in &texts {
        // Whitespace padding to exactly the cap still decodes…
        let mut padded = text.clone();
        padded.push_str(&" ".repeat(MAX_IMPORT_BYTES - padded.len()));
        assert_eq!(padded.len(), MAX_IMPORT_BYTES);
        assert!(check_all_decoders(&padded) >= 1);
        // …one byte more is refused by every decoder.
        padded.push(' ');
        assert_eq!(check_all_decoders(&padded), 0);
    }
    assert_eq!(check_all_decoders(&" ".repeat(MAX_IMPORT_BYTES + 1)), 0);
    assert_eq!(check_all_decoders(""), 0);
    assert_eq!(check_all_decoders("   \n\t "), 0);
}

#[test]
fn parser_resource_caps_are_bounded() {
    // Nesting: moderate depth in an unknown field is fine, deep is
    // refused without stack overflow (100k brackets).
    let nest = |n: usize| format!("{}{}", "[".repeat(n), "]".repeat(n));
    assert!(decode_export_bundle(&envelope_with_unknown(&nest(40))).is_ok());
    assert!(decode_export_bundle(&envelope_with_unknown(&nest(200))).is_err());
    assert!(decode_export_bundle(&nest(100_000)).is_err());
    assert!(decode_export_bundle(&"[".repeat(100_000)).is_err());

    // String length cap (64 KiB): at the cap ok, one past refused.
    let s = |n: usize| format!("\"{}\"", "a".repeat(n));
    assert!(decode_export_bundle(&envelope_with_unknown(&s(64 * 1024))).is_ok());
    assert!(decode_export_bundle(&envelope_with_unknown(&s(64 * 1024 + 1))).is_err());

    // Object pair cap (1024) in an unknown field.
    let obj = |n: usize| {
        let pairs: Vec<String> = (0..n).map(|i| format!("\"k{i}\":0")).collect();
        format!("{{{}}}", pairs.join(","))
    };
    assert!(decode_export_bundle(&envelope_with_unknown(&obj(1024))).is_ok());
    assert!(decode_export_bundle(&envelope_with_unknown(&obj(1025))).is_err());

    // Array length cap (100_000) and node cap: a flood well under
    // the byte cap must not become unbounded heap nodes.
    let arr = |n: usize| format!("[{}]", vec!["0"; n].join(","));
    assert!(decode_export_bundle(&envelope_with_unknown(&arr(100_000))).is_ok());
    assert!(decode_export_bundle(&envelope_with_unknown(&arr(100_001))).is_err());
    // Many small objects: node flood across containers.
    let flood = format!("[{}]", vec!["{\"a\":0}"; 70_000].join(","));
    assert!(decode_export_bundle(&envelope_with_unknown(&flood)).is_err());
}

#[test]
fn collection_caps_are_bounded() {
    // Pages: 64 ok, 65 refused.
    let pages = |n: usize| format!("[{}]", vec!["[]"; n].join(","));
    assert!(decode_layout(&layout_doc(&pages(64), "[]", "[]", "{}")).is_ok());
    assert!(decode_layout(&layout_doc(&pages(65), "[]", "[]", "{}")).is_err());

    // Folders: 1025 refused by count before validation.
    let folder = "{\"id\":1,\"name\":\"F\",\"items\":[{\"package\":\"a.a\",\"class\":\"a.a.Main\",\"profile\":0}]}";
    let folders = format!("[{}]", vec![folder; 1025].join(","));
    assert!(decode_layout(&layout_doc("[[]]", &folders, "[]", "{}")).is_err());

    // Folder items: 257 refused.
    let item = "{\"package\":\"a.a\",\"class\":\"a.a.Main\",\"profile\":0}";
    let big_folder = format!(
        "[{{\"id\":1,\"name\":\"F\",\"items\":[{}]}}]",
        vec![item; 257].join(",")
    );
    assert!(decode_layout(&layout_doc("[[]]", &big_folder, "[]", "{}")).is_err());

    // Widgets: 1025 refused by count.
    let widget = "{\"app_widget_id\":1,\"provider_package\":\"w.w\",\"provider_class\":\"w.w.W\",\"profile\":0,\"page\":0,\"col\":0,\"row\":0,\"span_cols\":1,\"span_rows\":1}";
    let widgets = format!("[{}]", vec![widget; 1025].join(","));
    assert!(decode_layout(&layout_doc("[[]]", "[]", &widgets, "{}")).is_err());

    // Icon overrides: 1025 refused.
    let over =
        "{\"app\":{\"package\":\"a.a\",\"class\":\"a.a.Main\",\"profile\":0},\"drawable\":\"d\"}";
    let settings = format!("{{\"icon_overrides\":[{}]}}", vec![over; 1025].join(","));
    assert!(decode_layout(&layout_doc("[[]]", "[]", "[]", &settings)).is_err());

    // Aliases: 1025 apps refused; total cap 4096 (512 apps × 8 ok,
    // 513 × 8 refused).
    let alias_doc = |apps: usize, per_app: usize| {
        let entries: Vec<String> = (0..apps)
            .map(|i| {
                let list: Vec<String> = (0..per_app).map(|j| format!("\"a{j}\"")).collect();
                format!(
                    "{{\"app\":{{\"package\":\"a{i}.a\",\"class\":\"a{i}.a.Main\",\"profile\":0}},\"aliases\":[{}]}}",
                    list.join(",")
                )
            })
            .collect();
        format!(
            "{{\"format\":\"rustyhome-aliases\",\"version\":1,\"aliases\":[{}]}}",
            entries.join(",")
        )
    };
    assert!(decode_aliases(&alias_doc(1025, 1)).is_err());
    assert!(decode_aliases(&alias_doc(512, 8)).is_ok());
    assert!(decode_aliases(&alias_doc(513, 8)).is_err());
    // Per-app cap via import.
    assert!(decode_aliases(&alias_doc(1, 9)).is_err());

    // Frequency: 2049 entries refused; count range exact.
    let freq_doc = |entries: usize, count: i64| {
        let list: Vec<String> = (0..entries)
            .map(|i| {
                format!(
                    "{{\"app\":{{\"package\":\"a{i}.a\",\"class\":\"a{i}.a.Main\",\"profile\":0}},\"count\":{count}}}"
                )
            })
            .collect();
        format!(
            "{{\"format\":\"rustyhome-frequency\",\"version\":1,\"enabled\":true,\"counts\":[{}]}}",
            list.join(",")
        )
    };
    assert!(decode_frequency(&freq_doc(2048, 1)).is_ok());
    assert!(decode_frequency(&freq_doc(2049, 1)).is_err());
    assert!(decode_frequency(&freq_doc(1, 0)).is_err());
    assert!(decode_frequency(&freq_doc(1, -1)).is_err());
    assert!(decode_frequency(&freq_doc(1, MAX_LAUNCH_COUNT as i64)).is_ok());
    assert!(decode_frequency(&freq_doc(1, MAX_LAUNCH_COUNT as i64 + 1)).is_err());
}

// ---------- parser strictness ----------

#[test]
fn parser_rejects_ambiguous_or_noncanonical_documents() {
    let good = envelope_with_unknown("0");
    assert!(decode_export_bundle(&good).is_ok());
    let cases: Vec<String> = vec![
        // UTF-8 BOM is not JSON whitespace.
        format!("\u{feff}{good}"),
        // Duplicate key spelled with a \u escape is still a duplicate.
        good.replace("\"version\":3", "\"version\":3,\"\\u0076ersion\":3"),
        // Duplicate key in a nested object.
        envelope_with_unknown("{\"a\":1,\"a\":2}"),
        // Non-canonical / non-integer numbers.
        good.replace("\"version\":3", "\"version\":+3"),
        good.replace("\"version\":3", "\"version\":3."),
        good.replace("\"version\":3", "\"version\":.3"),
        good.replace("\"version\":3", "\"version\":3e0"),
        good.replace("\"version\":3", "\"version\":NaN"),
        good.replace("\"version\":3", "\"version\":Infinity"),
        good.replace("\"version\":3", "\"version\":0x3"),
        good.replace("\"version\":3", "\"version\":--3"),
        // Structural sloppiness.
        good.replace("\"aliases\":[]", "\"aliases\":[],"),
        good.replace("\"aliases\"", "'aliases'"),
        good.replace("\"aliases\":[]", "aliases:[]"),
        envelope_with_unknown("[1,2,]"),
        envelope_with_unknown("{'a':1}"),
        // Bad strings: raw control char, bad escapes, lone surrogates.
        envelope_with_unknown("\"\u{1}\""),
        envelope_with_unknown("\"\\x\""),
        envelope_with_unknown("\"\\u12g4\""),
        envelope_with_unknown("\"\\udc00\""), // lone low surrogate
        envelope_with_unknown("\"\\ud800\""), // lone high surrogate
        envelope_with_unknown("\"\\ud800\\ud800\""), // high + high
        envelope_with_unknown("\"unterminated"),
        // Literals must be exact.
        envelope_with_unknown("tru"),
        envelope_with_unknown("truex"),
        envelope_with_unknown("nul"),
    ];
    for (i, case) in cases.iter().enumerate() {
        assert!(
            decode_export_bundle(case).is_err(),
            "strictness case {i} decoded: {}",
            &case[..case.len().min(160)]
        );
    }
    // -0 is canonical JSON for 0: accepted as a profile, refused as
    // a version only because version 0 does not exist.
    let cell = |profile: &str| {
        layout_doc(
            &format!(
                "[[{{\"col\":0,\"row\":0,\"app\":{{\"package\":\"a.a\",\"class\":\"a.a.Main\",\"profile\":{}}}}}]]",
                profile
            ),
            "[]",
            "[]",
            "{}",
        )
    };
    assert!(decode_layout(&cell("-0")).is_ok());
    assert!(decode_layout(&cell("2147483647")).is_ok());
    assert!(decode_layout(&cell("2147483648")).is_err());
    assert!(decode_layout(&cell("-2147483648")).is_err());
}

// ---------- unicode round-trips through backup ----------

#[test]
fn unicode_names_round_trip_and_escapes_match_literals() {
    // Folder name at exactly the 64-char cap, mixing scripts; one
    // char past it is refused.
    let name64 = "Ż".repeat(64);
    let folder_doc = |name_json: &str| {
        layout_doc(
            "[[{\"col\":0,\"row\":0,\"folder\":1}]]",
            &format!(
                "[{{\"id\":1,\"name\":{name_json},\"items\":[{{\"package\":\"a.a\",\"class\":\"a.a.Main\",\"profile\":0}},{{\"package\":\"b.b\",\"class\":\"b.b.Main\",\"profile\":0}}]}}]"
            ),
            "[]",
            "{}",
        )
    };
    let (layout, _) = decode_layout(&folder_doc(&json_string_literal(&name64))).unwrap();
    assert_eq!(layout.folders[&FolderId(1)].name, name64);
    assert!(decode_layout(&folder_doc(&json_string_literal(&"Ż".repeat(65)))).is_err());
    // Control characters in a folder name are refused even escaped.
    assert!(decode_layout(&folder_doc("\"a\\u0007b\"")).is_err());
    assert!(decode_layout(&folder_doc("\"   \"")).is_err());

    // Surrogate-pair escape decodes to the same string as the
    // literal emoji; combining sequence stays as written.
    let (escaped, _) = decode_layout(&folder_doc("\"\\ud83d\\ude00 e\\u0301\"")).unwrap();
    let (literal, _) = decode_layout(&folder_doc(&json_string_literal("😀 e\u{301}"))).unwrap();
    assert_eq!(escaped, literal);

    // Full fixture (RTL + ZWJ emoji folder, diacritic aliases)
    // round-trips through every container.
    for text in fixture_texts() {
        assert!(check_all_decoders(&text) >= 1);
    }
    let (layout, settings, aliases, _) = fixture();
    let bundle = decode_export_bundle(
        &encode_export_bundle(&layout, &settings, &aliases, &ExportOptions::default(), 1).unwrap(),
    )
    .unwrap();
    assert_eq!(bundle.aliases, aliases);
    assert!(bundle
        .layout
        .folders
        .values()
        .any(|f| f.name.contains("مرحبا")));
}

// ---------- search: synthetic 320-app index ----------

const LABEL_WORDS: &[&str] = &[
    "Żabka",
    "Źródło",
    "Gęślą",
    "Příliš",
    "Řeka",
    "București",
    "Școală",
    "Işık",
    "Ğağ",
    "Đà",
    "Nẵng",
    "Huế",
    "Café",
    "Straße",
    "Niño",
    "Ångström",
    "Œuvre",
    "Maps",
    "Mail",
    "Galeria",
    "Bank",
    "Muzyka",
    "Zdjęcia",
    "Kalendarz",
    "Pogoda",
    "Sklep",
    "Poczta",
    "مرحبا",
    "Привет",
    "地图",
    "音楽",
];

fn synthetic_entries(n: usize) -> Vec<AppEntry> {
    (0..n)
        .map(|i| {
            let label = format!(
                "{} {} {}",
                LABEL_WORDS[i % LABEL_WORDS.len()],
                LABEL_WORDS[(i / LABEL_WORDS.len() + 7) % LABEL_WORDS.len()],
                i
            );
            let mut entry = AppEntry::new(
                AppId::new(
                    format!("com.example.app{i}"),
                    format!("com.example.app{i}.Main"),
                    ProfileId(if i % 17 == 0 { 10 } else { 0 }),
                )
                .unwrap(),
                label,
            );
            if i % 5 == 0 {
                entry.aliases.push(format!("alias{i} sklep"));
            }
            entry
        })
        .collect()
}

fn synthetic_index() -> (Vec<AppEntry>, SearchIndex, FrequencyStore) {
    let entries = synthetic_entries(320);
    let shortcuts: Vec<ShortcutSearchEntry> = (0..40)
        .map(|i| {
            ShortcutSearchEntry::new(
                entries[i * 3].app.clone(),
                format!("shortcut{i}"),
                format!("Żabka akcja {i}"),
            )
            .unwrap()
        })
        .collect();
    let folders: Vec<FolderSearchEntry> = (0..20)
        .map(|i| FolderSearchEntry::new(FolderId(i + 1), format!("Narzędzia {i}")).unwrap())
        .collect();
    let index = SearchIndex::build_with_extras(
        &entries,
        &shortcuts,
        &folders,
        DrawerSort::ProfileThenAlphabetical,
    );
    let mut frequency = FrequencyStore::new();
    frequency.set_enabled(true);
    for i in (0..320).step_by(11) {
        for _ in 0..(i % 40) {
            frequency.record_launch(&entries[i].app);
        }
    }
    (entries, index, frequency)
}

#[test]
fn normalize_folds_diacritics_and_is_idempotent_over_the_bmp() {
    let cases = [
        ("Żabka Źródło Gęślą Jaźń", "zabka zrodlo gesla jazn"),
        ("Příliš žluťoučký kůň", "prilis zlutoucky kun"),
        ("București Școală Ţară", "bucuresti scoala tara"),
        ("Işık Ğağ Şişli", "isik gag sisli"),
        ("Đà Nẵng Huế Cần", "da nang hue can"),
        (
            "Café Straße Niño Ångström Œuvre",
            "cafe strasse nino angstrom oeuvre",
        ),
        ("e\u{301}clair Z\u{307}aba", "eclair zaba"),
        ("  A---B___C!!!  ", "a b c"),
        ("مرحبا Привет 地图", "مرحبا привет 地图"),
        ("", ""),
        ("!!! \u{1f600} ???", ""),
    ];
    for (input, want) in cases {
        assert_eq!(normalize(input), want, "normalize({input:?})");
        assert_eq!(normalize(want), want, "not idempotent for {want:?}");
    }
    // Exhaustive BMP: never panics, output is a fixed point, and the
    // space-collapsing invariant holds for every single char.
    for cp in 0..=0xFFFFu32 {
        let Some(ch) = char::from_u32(cp) else {
            continue;
        };
        let once = normalize(&ch.to_string());
        assert_eq!(normalize(&once), once, "U+{cp:04X} -> {once:?}");
        assert!(
            !once.starts_with(' ') && !once.ends_with(' ') && !once.contains("  "),
            "U+{cp:04X} -> {once:?}"
        );
    }
    // Diacritic-free queries find diacritic labels, and vice versa.
    let (_entries, index, _freq) = synthetic_index();
    assert!(!index.query("zabka", 0).is_empty());
    assert!(!index.query("ŻABKA", 0).is_empty());
    assert!(!index.query("zrodlo", 0).is_empty());
    assert!(!index.query("bucuresti", 0).is_empty());
    assert!(!index.query("isik", 0).is_empty());
}

#[test]
fn search_session_equals_fresh_queries_under_random_edits() {
    let (_entries, index, frequency) = synthetic_index();
    assert_eq!(index.len(), 320);
    assert_eq!(index.extras_len(), 60);
    let mut rng = Rng(0x05EE_D320);
    let mut session = SearchSession::new(&index);
    let mut query = String::new();
    let alphabet: Vec<char> = "abdegiklmoprstuwzżźąę 0123456789-".chars().collect();
    for step in 0..1500 {
        match rng.below(10) {
            0..=4 => query.push(*rng.pick(&alphabet)), // type
            5..=6 => {
                query.pop();
            } // backspace
            7 => query.push_str(rng.pick(&["zabka", "sklep", " alias", "Ża", " 12"])), // paste
            8 => query.clear(),
            _ => {
                query = rng
                    .pick(&["", "z", "za", "zabka sklep", "!!!", "مرحبا"])
                    .to_string()
            }
        }
        let limit = *rng.pick(&[0usize, 1, 5, 50, 10_000]);
        let unified = rng.below(2) == 0;
        let (got, want) = if unified {
            (
                session.query_all_with_frequency(&query, Some(&frequency), limit),
                index.query_all_with_frequency(&query, Some(&frequency), limit),
            )
        } else {
            let got: Vec<UnifiedSearchHit> = session
                .query_with_frequency(&query, Some(&frequency), limit)
                .into_iter()
                .map(|h| UnifiedSearchHit {
                    target: SearchTarget::App(h.app),
                    score: h.score,
                })
                .collect();
            let want: Vec<UnifiedSearchHit> = index
                .query_with_frequency(&query, Some(&frequency), limit)
                .into_iter()
                .map(|h| UnifiedSearchHit {
                    target: SearchTarget::App(h.app),
                    score: h.score,
                })
                .collect();
            (got, want)
        };
        assert_eq!(
            got, want,
            "step {step} query {query:?} limit {limit} unified {unified}"
        );
        if limit > 0 {
            assert!(got.len() <= limit);
        }
        assert!(
            got.windows(2).all(|w| w[0].score >= w[1].score),
            "scores not non-increasing for {query:?}"
        );
    }
}

#[test]
fn search_ranking_limit_and_empty_query_invariants() {
    let (_entries, index, frequency) = synthetic_index();
    // Empty / punctuation-only = drawer order, apps only, score 0.
    for q in ["", "   ", "!!!", "\u{1f600}"] {
        let hits = index.query_all(q, 0);
        assert_eq!(hits.len(), 320, "query {q:?}");
        assert!(hits.iter().all(|h| h.target.is_app() && h.score == 0));
        assert_eq!(
            hits.iter()
                .filter_map(|h| h.target.app().cloned())
                .collect::<Vec<_>>(),
            index.drawer()
        );
    }
    // Limit is a pure prefix of the unlimited ranking.
    for q in ["z", "za", "sklep", "a", "alias", "narzedzia", "zabka akcja"] {
        let full = index.query_all_with_frequency(q, Some(&frequency), 0);
        for limit in [1usize, 3, 17] {
            assert_eq!(
                index.query_all_with_frequency(q, Some(&frequency), limit),
                full[..limit.min(full.len())].to_vec(),
                "query {q:?} limit {limit}"
            );
        }
        // Multi-token matches are a subset of each single token's.
        let both: Vec<_> = index
            .query("zabka sklep", 0)
            .iter()
            .map(|h| h.app.clone())
            .collect();
        let one: Vec<_> = index
            .query("zabka", 0)
            .iter()
            .map(|h| h.app.clone())
            .collect();
        assert!(both.iter().all(|a| one.contains(a)));
    }
    // A disabled frequency store changes nothing.
    let off = FrequencyStore::new();
    assert_eq!(
        index.query_all_with_frequency("zabka", Some(&off), 0),
        index.query_all("zabka", 0)
    );
    // Extras never appear in app-only results; folders/shortcuts do
    // appear unified, and a same-named app outranks its shortcut.
    assert!(index.query("narzedzia", 0).is_empty());
    assert!(!index.query_all("narzedzia", 0).is_empty());
}

#[test]
fn search_extras_cannot_leak_or_duplicate() {
    let entries = synthetic_entries(4);
    let ghost = app("com.example.ghost", 0);
    let mut dup_shortcut =
        ShortcutSearchEntry::new(entries[0].app.clone(), "s1", "Pierwszy").unwrap();
    let shortcuts = vec![
        ShortcutSearchEntry::new(ghost, "s0", "Duch").unwrap(), // owner not enumerated
        dup_shortcut.clone(),
        {
            dup_shortcut.label = "Drugi".into();
            dup_shortcut
        },
        ShortcutSearchEntry {
            app: entries[1].app.clone(),
            shortcut_id: String::new(), // invalid: skipped
            label: "Zły".into(),
            aliases: Vec::new(),
        },
    ];
    let folders = vec![
        FolderSearchEntry::new(FolderId(1), "Folder A").unwrap(),
        FolderSearchEntry::new(FolderId(1), "Folder B").unwrap(), // duplicate id
        FolderSearchEntry {
            id: FolderId(0), // invalid: skipped
            name: "Zero".into(),
            aliases: Vec::new(),
        },
    ];
    let index =
        SearchIndex::build_with_extras(&entries, &shortcuts, &folders, DrawerSort::Alphabetical);
    assert_eq!(index.extras_len(), 2);
    assert!(index.query_all("duch", 0).is_empty());
    assert_eq!(index.query_all("pierwszy", 0).len(), 1);
    assert!(index.query_all("drugi", 0).is_empty());
    assert_eq!(index.query_all("folder", 0).len(), 1);
}

#[test]
fn huge_search_inputs_stay_correct_and_bounded_by_input() {
    let (_entries, index, _freq) = synthetic_index();
    // One huge token, many tokens, huge whitespace/punctuation runs.
    assert!(index.query(&"a".repeat(200_000), 0).is_empty());
    assert!(index.query(&"zabka ".repeat(5_000), 0).len() <= 320);
    assert_eq!(index.query(&" ".repeat(200_000), 0).len(), 320);
    assert_eq!(index.query(&"!".repeat(200_000), 7).len(), 7);
    assert!(index.query(&"ż".repeat(50_000), 0).is_empty());
    // A hostile enumerated label/alias list: index build and query
    // complete and the entry is still findable by its real prefix.
    // (No core cap exists for app labels/aliases — see report; this
    // pins that the cost stays proportional to the input given.)
    let mut hostile = AppEntry::new(
        app("com.example.hostile", 0),
        format!("Zabka {}", "x".repeat(200_000)),
    );
    hostile.aliases = (0..2_000)
        .map(|i| format!("alias{i} {}", "y".repeat(200)))
        .collect();
    let mut entries = synthetic_entries(320);
    entries.push(hostile);
    let index = SearchIndex::build(&entries, DrawerSort::Alphabetical);
    assert!(index
        .query("zabka", 0)
        .iter()
        .any(|h| h.app.package == "com.example.hostile"));
    assert!(index
        .query("alias1999", 0)
        .iter()
        .any(|h| h.app.package == "com.example.hostile"));
}

// ---------- alias / frequency store properties ----------

#[test]
fn alias_and_frequency_stores_hold_invariants_under_random_ops() {
    let mut rng = Rng(0xA11A5);
    let apps: Vec<AppId> = (0..40)
        .map(|i| app(&format!("com.example.a{i}"), 0))
        .collect();
    let mut aliases = AliasStore::new();
    let mut frequency = FrequencyStore::new();
    for _ in 0..3000 {
        let target = rng.pick(&apps).clone();
        match rng.below(8) {
            0 => {
                let before = aliases.clone();
                let alias = format!(
                    "{} {}",
                    rng.pick(&["Żabka", "sklep", "!!!", "x"]),
                    rng.below(50)
                );
                if aliases.add_alias(target.clone(), &alias).is_err() {
                    assert_eq!(aliases, before, "rejected add mutated the store");
                }
            }
            1 => {
                let before = aliases.clone();
                let list: Vec<String> = (0..rng.below(11)).map(|i| format!("alias{i}")).collect();
                if aliases.set_aliases(target.clone(), &list).is_err() {
                    assert_eq!(aliases, before, "rejected set mutated the store");
                }
            }
            2 => {
                aliases.remove_alias(&target, rng.pick(&["zabka", "sklep 1", "nope"]));
            }
            3 => aliases.clear_app(&target),
            4 => {
                frequency.record_launch(&target);
            }
            5 => frequency.set_enabled(rng.below(2) == 0),
            6 => frequency.clear(),
            _ => {
                let _ = aliases.prune_missing(&apps.iter().take(20).cloned().collect());
            }
        }
        aliases.validate().unwrap();
        assert!(aliases.app_count() <= MAX_ALIAS_APPS);
        assert!(aliases.total_aliases() <= MAX_ALIASES_TOTAL);
        if !frequency.is_enabled() {
            assert!(frequency.is_empty(), "off must mean no counts");
            assert_eq!(encode_frequency(&frequency), None);
            assert_eq!(frequency.bonus_for(&target), 0);
        }
        assert!(frequency.len() <= MAX_FREQUENCY_ENTRIES);
        assert!((0..=MAX_FREQUENCY_BONUS).contains(&frequency.bonus_for(&target)));
    }
    // Bonus is monotone in count and capped.
    let mut store = FrequencyStore::new();
    store.set_enabled(true);
    let mut last = 0;
    for _ in 0..200 {
        store.record_launch(&apps[0]);
        let bonus = store.bonus_for(&apps[0]);
        assert!(bonus >= last && bonus <= MAX_FREQUENCY_BONUS);
        last = bonus;
    }
    assert_eq!(last, MAX_FREQUENCY_BONUS);
    // At the entry cap, recording a new app evicts instead of growing.
    let full: std::collections::BTreeMap<AppId, u32> = (0..MAX_FREQUENCY_ENTRIES)
        .map(|i| (app(&format!("com.example.f{i}"), 0), 5))
        .collect();
    let mut store = FrequencyStore::restore(true, full).unwrap();
    assert!(store.record_launch(&app("com.example.new", 0)));
    assert_eq!(store.len(), MAX_FREQUENCY_ENTRIES);
    assert_eq!(store.count(&app("com.example.new", 0)), 1);
}

// ---------- host perf harness (ignored; scripts/perf/search-host.sh) ----------

/// Host-only algorithmic timing over 320 synthetic apps. Prints
/// median/p95 per operation. These are host numbers for spotting
/// algorithmic regressions — NOT device numbers and not evidence
/// for the PERFORMANCE.md B7 budget.
#[test]
#[ignore = "perf harness: run via scripts/perf/search-host.sh"]
fn perf_search_host_320_apps() {
    use std::time::Instant;
    let entries = synthetic_entries(320);
    let bench = |name: &str, iters: usize, mut f: Box<dyn FnMut() -> usize>| {
        let mut sink = 0usize;
        for _ in 0..20 {
            sink = sink.wrapping_add(f()); // warmup, untimed
        }
        let mut samples: Vec<f64> = Vec::with_capacity(iters);
        for _ in 0..iters {
            let t = Instant::now();
            sink = sink.wrapping_add(f());
            samples.push(t.elapsed().as_secs_f64() * 1e6);
        }
        samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let median = samples[samples.len() / 2];
        let p95 = samples[(samples.len() * 95 / 100).min(samples.len() - 1)];
        println!(
            "perf {name}: min {:.1} us, median {median:.1} us, p95 {p95:.1} us (sink {sink})",
            samples[0]
        );
    };
    let entries2 = entries.clone();
    bench(
        "index_build_320",
        200,
        Box::new(move || SearchIndex::build(&entries2, DrawerSort::Alphabetical).len()),
    );
    let (_e, index, frequency) = synthetic_index();
    let index = std::sync::Arc::new(index);
    let frequency = std::sync::Arc::new(frequency);
    for (name, q) in [
        ("query_1char", "z"),
        ("query_prefix", "zabka"),
        ("query_multi_token", "zabka sklep"),
        ("query_no_match", "qqqq"),
        ("query_all_extras", "narzedzia"),
    ] {
        let (index, frequency) = (index.clone(), frequency.clone());
        bench(
            name,
            2000,
            Box::new(move || {
                index
                    .query_all_with_frequency(q, Some(&frequency), 50)
                    .len()
            }),
        );
    }
    let index2 = index.clone();
    bench(
        "session_typing_zabka_sklep",
        2000,
        Box::new(move || {
            let mut session = SearchSession::new(&index2);
            let mut total = 0;
            let mut q = String::new();
            for ch in "zabka sklep".chars() {
                q.push(ch);
                total += session.query_all(&q, 50).len();
            }
            total
        }),
    );
}

// ---------- regression tests for bugs found in src/ (ignored) ----------
// Each asserts the desired behaviour and currently fails. Un-ignore
// when the fix lands; do not weaken the assertion to match the bug.

/// BUG: `SearchSession` remembers candidates by target identity
/// (`position(|e| e.target == hit.target)`), so two index entries
/// with the same `AppId` (duplicate enumeration, different labels)
/// collapse to the first entry. Narrowing then loses the second
/// entry's hits: session results differ from a fresh query, which
/// the session contract says must never happen. Fix direction:
/// carry entry indices through `query_candidates`, or de-duplicate
/// app entries in `build_with_extras` like shortcuts/folders.
#[test]
#[ignore = "bug in src/search.rs: duplicate AppId entries collapse in SearchSession narrowing"]
fn regression_session_duplicate_app_entries() {
    let dup = app("com.example.dup", 0);
    let entries = vec![
        AppEntry::new(dup.clone(), "Alpha"),
        AppEntry::new(dup, "Alpine"),
        AppEntry::new(app("com.example.other", 0), "Other"),
    ];
    let index = SearchIndex::build(&entries, DrawerSort::Alphabetical);
    let mut session = SearchSession::new(&index);
    assert_eq!(session.query("alp", 0), index.query("alp", 0));
    assert_eq!(session.query("alpi", 0), index.query("alpi", 0));
    assert_eq!(index.query("alpi", 0).len(), 1);
}

/// BUG: `score_entry` sums per-token scores into an `i32` with no
/// token cap. A pasted query of ~2.2M repeated matching tokens
/// overflows: panic in debug builds, wrapped negative score (exact
/// match ranked last) in release. Fix direction: cap tokens/query
/// length in `query_candidates`, or saturating-add the total.
#[test]
#[ignore = "bug in src/search.rs: unbounded token count overflows i32 score"]
fn regression_huge_repeated_token_query_score_overflow() {
    let entries = vec![AppEntry::new(app("com.example.a", 0), "A")];
    let index = SearchIndex::build(&entries, DrawerSort::Alphabetical);
    let hits = index.query(&"a ".repeat(2_200_000), 0);
    assert_eq!(hits.len(), 1);
    assert!(hits[0].score > 0, "score wrapped: {}", hits[0].score);
}

/// BUG: `normalize` misses Turkish dotted capital İ (U+0130, whose
/// lowercase is `i` + combining dot U+0307, folded to `"i "` — so
/// "İstanbul" becomes `"i stanbul"` and an "istanbul" query only
/// fuzzy-matches) and the Vietnamese horn vowels ơ/ư (and their
/// toned forms Ớ Ờ Ở Ỡ Ợ Ứ Ừ Ử Ữ Ự), which stay unfolded, so "pho"
/// does not prefix-match "Phở". Fix direction: fold U+0130 to `i`
/// (drop U+0307 after it, or pre-map) and add ơ/ư families to the
/// o/u arms in `fold_char`.
#[test]
#[ignore = "bug in src/search.rs: normalize misses İ and Vietnamese ơ/ư"]
fn regression_normalize_turkish_and_vietnamese_horn_vowels() {
    assert_eq!(normalize("İstanbul"), "istanbul");
    assert_eq!(normalize("Phở Hưng"), "pho hung");
    assert_eq!(normalize("Ớ Ợ Ứ Ự"), "o o u u");
}

/// BUG (performance/DoS): the JSON parser's `string()` revalidates
/// the entire remaining input as UTF-8 for every character
/// (`from_utf8(&bytes[pos..])`), so decoding is quadratic in
/// (string length × remaining bytes). A legal 64 KiB string near
/// the start of a near-4 MiB import makes the decoder scan
/// gigabytes. Fix direction: decode one char from a bounded
/// (≤4-byte) window, or validate the input once up front (it is
/// already `&str`).
#[test]
#[ignore = "bug in src/persist.rs: string() revalidates remaining input per char (quadratic)"]
fn regression_parser_long_string_is_not_quadratic() {
    let mut text = envelope_with_unknown(&format!("\"{}\"", "a".repeat(64 * 1024)));
    text.push_str(&" ".repeat(MAX_IMPORT_BYTES - text.len()));
    let t = std::time::Instant::now();
    assert!(decode_export_bundle(&text).is_ok());
    assert!(
        t.elapsed() < std::time::Duration::from_secs(2),
        "decode took {:?}",
        t.elapsed()
    );
}
