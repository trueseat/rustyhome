//! Agent protocol tests: JSON codec, capability table, observe
//! redaction, rearrange/present/launch application, undo,
//! atomicity, and hostile store decoding.

use rustyhome_core::agent::*;
use rustyhome_core::model::*;
use rustyhome_core::{GestureAction, GestureConfig};

const NOW: i64 = 1_700_000_000;
const CALLER: &str = "com.example.agent";
const LOCKED: &[i32] = &[10];

fn app(pkg: &str, profile: i32) -> AppId {
    AppId::new(pkg, format!("{pkg}.Main"), ProfileId(profile)).unwrap()
}

fn entry(pkg: &str, label: &str, profile: i32) -> AppEntry {
    AppEntry::new(app(pkg, profile), label)
}

struct Fixture {
    layout: Layout,
    settings: Settings,
    gestures: GestureConfig,
    cards: CardStore,
    apps: Vec<AppEntry>,
}

fn home(page: usize, col: u8, row: u8) -> Loc {
    Loc::Home { page, col, row }
}

impl Fixture {
    /// mail/maps on home row 0, a locked-profile bank app beside
    /// them, chat in the dock, one visible and one locked widget.
    fn new() -> Fixture {
        let mut layout = Layout::new(GridSpec::default()).unwrap();
        layout.place_app(home(0, 0, 0), app("com.mail", 0)).unwrap();
        layout.place_app(home(0, 1, 0), app("com.maps", 0)).unwrap();
        layout
            .place_app(home(0, 2, 0), app("com.bank", 10))
            .unwrap();
        layout
            .place_app(Loc::Dock { slot: 0 }, app("com.chat", 0))
            .unwrap();
        layout
            .place_widget(WidgetPlacement {
                app_widget_id: 7,
                provider_package: "com.weather".into(),
                provider_class: "com.weather.Widget".into(),
                profile: ProfileId(0),
                page: 0,
                col: 0,
                row: 2,
                span_cols: 2,
                span_rows: 1,
            })
            .unwrap();
        layout
            .place_widget(WidgetPlacement {
                app_widget_id: 8,
                provider_package: "com.bank".into(),
                provider_class: "com.bank.Widget".into(),
                profile: ProfileId(10),
                page: 0,
                col: 2,
                row: 2,
                span_cols: 2,
                span_rows: 1,
            })
            .unwrap();
        Fixture {
            layout,
            settings: Settings::default(),
            gestures: GestureConfig::default(),
            cards: CardStore::new(),
            // Deliberately includes the locked app: core must
            // filter it even if the shell forgot to.
            apps: vec![
                entry("com.mail", "Mail", 0),
                entry("com.maps", "Maps", 0),
                entry("com.chat", "Chat", 0),
                entry("com.notes", "Notes", 0),
                entry("com.bank", "Bank", 10),
            ],
        }
    }

    fn call(&mut self, method: &str, params: &str) -> Result<AgentOutcome, String> {
        self.call_as(CALLER, method, params)
    }

    fn call_as(
        &mut self,
        caller: &str,
        method: &str,
        params: &str,
    ) -> Result<AgentOutcome, String> {
        let text = format!(r#"{{"id":"t1","method":"{method}","params":{params}}}"#);
        let req = parse_request(&text, caller).unwrap();
        apply_agent_request(
            &req,
            &mut self.layout,
            &mut self.settings,
            &mut self.gestures,
            &mut self.cards,
            &self.apps,
            NOW,
            0,
            "home",
            LOCKED,
        )
    }
}

// ------------------------------------------------------------------
// JSON codec
// ------------------------------------------------------------------

#[test]
fn json_round_trip_and_helpers() {
    let text =
        r#"{"a":[1,2.5,-0,true,false,null,"x\ny\"z\\","é😀"],"b":{"c":1e300},"d":1.5e-7,"e":0.1}"#;
    let value = JsonValue::parse(text).unwrap();
    let reparsed = JsonValue::parse(&value.to_string()).unwrap();
    assert_eq!(value, reparsed);
    assert_eq!(value.get("a").unwrap().as_str(), None);
    assert_eq!(value.get("missing"), None);
    assert_eq!(JsonValue::parse("42").unwrap().as_i64(), Some(42));
    assert_eq!(JsonValue::parse("4.5").unwrap().as_i64(), None);
    assert_eq!(JsonValue::parse("-3").unwrap().as_usize(), None);
    assert_eq!(JsonValue::parse("3").unwrap().as_usize(), Some(3));
    assert_eq!(JsonValue::parse("true").unwrap().as_bool(), Some(true));
    assert_eq!(JsonValue::parse(r#""hi""#).unwrap().as_str(), Some("hi"));
    // Escapes: serializer escapes control chars, parser restores.
    let tricky = JsonValue::Str("a\u{1}b\tc\rd".into());
    assert_eq!(JsonValue::parse(&tricky.to_string()).unwrap(), tricky);
    // Surrogate pair escape.
    assert_eq!(
        JsonValue::parse(r#""\ud83d\ude00""#).unwrap().as_str(),
        Some("😀")
    );
    // Duplicate keys: last wins.
    let dup = JsonValue::parse(r#"{"k":1,"k":2}"#).unwrap();
    assert_eq!(dup.get("k").unwrap().as_i64(), Some(2));
    // Numbers keep exact round-trip at extremes.
    for n in [1e300, -1e300, 1.5e-7, 0.1, 123_456_789.0, -0.0] {
        let v = JsonValue::Num(n);
        assert_eq!(JsonValue::parse(&v.to_string()).unwrap(), v, "{n}");
    }
    // Non-finite serializes as null, never invalid JSON.
    assert_eq!(JsonValue::Num(f64::NAN).to_string(), "null");
    assert_eq!(JsonValue::Num(f64::INFINITY).to_string(), "null");
}

#[test]
fn json_hostile_input_rejected() {
    for bad in [
        "",
        "{",
        "[1,]",
        r#"{"a":1} trailing"#,
        "01",
        "1.",
        ".5",
        "+1",
        "NaN",
        "Infinity",
        "1e999", // overflows f64
        "tru",
        r#""unterminated"#,
        r#""bad \x escape""#,
        r#""lone \ud83d surrogate""#,
        r#""lone \ude00 surrogate""#,
        "{'single':1}",
        "[1 2]",
    ] {
        assert!(JsonValue::parse(bad).is_err(), "accepted: {bad:?}");
    }
    // Raw control character inside a string.
    assert!(JsonValue::parse("\"a\u{1}b\"").is_err());
    assert!(JsonValue::parse("\"a\nb\"").is_err());
    // Depth cap.
    let deep = format!("{}0{}", "[".repeat(20), "]".repeat(20));
    assert!(JsonValue::parse(&deep).is_err());
    let ok_deep = format!("{}0{}", "[".repeat(10), "]".repeat(10));
    assert!(JsonValue::parse(&ok_deep).is_ok());
    // Size cap.
    let big = format!("\"{}\"", "x".repeat(MAX_JSON_BYTES));
    assert!(JsonValue::parse(&big).is_err());
    // Node cap (within the size cap).
    let many = format!("[{}]", vec!["0"; MAX_JSON_NODES + 1].join(","));
    assert!(many.len() < MAX_JSON_BYTES);
    assert!(JsonValue::parse(&many).is_err());
}

// ------------------------------------------------------------------
// Capabilities, schema, request parsing
// ------------------------------------------------------------------

#[test]
fn capability_mapping_covers_every_method() {
    use Capability::*;
    let expected: &[(&str, Option<Capability>)] = &[
        ("agent.describe", None),
        ("launcher.observe", Some(Observe)),
        ("apps.list", Some(Observe)),
        ("layout.get", Some(Observe)),
        ("settings.get", Some(Observe)),
        ("gestures.get", Some(Observe)),
        ("widgets.list", Some(Observe)),
        ("card.list", Some(Observe)),
        ("card.upsert", Some(Present)),
        ("card.remove", Some(Present)),
        ("layout.move", Some(Rearrange)),
        ("layout.place_app", Some(Rearrange)),
        ("layout.remove", Some(Rearrange)),
        ("folder.create", Some(Rearrange)),
        ("folder.rename", Some(Rearrange)),
        ("folder.add", Some(Rearrange)),
        ("folder.remove_item", Some(Rearrange)),
        ("page.add", Some(Rearrange)),
        ("page.remove", Some(Rearrange)),
        ("widget.move", Some(Rearrange)),
        ("widget.resize", Some(Rearrange)),
        ("widget.remove", Some(Rearrange)),
        ("settings.set", Some(Rearrange)),
        ("gestures.set", Some(Rearrange)),
        ("apps.launch", Some(Launch)),
        ("apps.open_drawer", Some(Launch)),
        ("launcher.home", Some(Launch)),
        ("launcher.open_settings", Some(Launch)),
    ];
    assert_eq!(method_names().len(), expected.len());
    for (method, cap) in expected {
        assert!(is_known_method(method), "{method}");
        assert_eq!(required_capability(method), *cap, "{method}");
    }
    assert!(!is_known_method("layout.explode"));
    assert_eq!(required_capability("layout.explode"), None);
    for cap in Capability::ALL {
        assert_eq!(Capability::parse(cap.as_str()), Some(cap));
        assert!(!cap.label().is_empty());
    }
    assert_eq!(Capability::parse("root"), None);
}

#[test]
fn schema_and_describe_contain_all_methods() {
    let schema = JsonValue::parse(&tool_schema_json()).unwrap();
    let Some(JsonValue::Arr(tools)) = schema.get("tools") else {
        panic!("schema has no tools array");
    };
    assert_eq!(tools.len(), method_names().len());
    for method in method_names() {
        let tool = tools
            .iter()
            .find(|t| t.get("name").and_then(JsonValue::as_str) == Some(method))
            .unwrap_or_else(|| panic!("schema missing {method}"));
        let input = tool.get("inputSchema").unwrap();
        assert_eq!(input.get("type").unwrap().as_str(), Some("object"));
        let Some(JsonValue::Obj(properties)) = input.get("properties") else {
            panic!("{method} properties not an object");
        };
        let Some(JsonValue::Arr(required)) = input.get("required") else {
            panic!("{method} required not an array");
        };
        for req in required {
            let name = req.as_str().unwrap();
            assert!(
                properties.iter().any(|(k, _)| k == name),
                "{method} requires {name} but does not declare it"
            );
        }
        // Capability is visible in the description.
        let desc = tool.get("description").unwrap().as_str().unwrap();
        match required_capability(method) {
            Some(cap) => assert!(desc.contains(cap.as_str()), "{method}: {desc}"),
            None => assert!(desc.contains("no capability"), "{method}: {desc}"),
        }
    }

    let describe = describe_json();
    assert_eq!(
        describe.get("version").unwrap().as_i64(),
        Some(AGENT_PROTOCOL_VERSION as i64)
    );
    let Some(JsonValue::Arr(methods)) = describe.get("methods") else {
        panic!("describe has no methods");
    };
    assert_eq!(methods.len(), method_names().len());
    let Some(JsonValue::Arr(components)) = describe.get("card_components") else {
        panic!("describe has no card_components");
    };
    assert_eq!(components.len(), CARD_COMPONENT_TYPES.len());
}

#[test]
fn parse_request_caller_from_transport_wins() {
    // Body claims to be someone else; transport identity wins.
    let req = parse_request(
        r#"{"id":"1","caller":"com.evil","method":"apps.list"}"#,
        CALLER,
    )
    .unwrap();
    assert_eq!(req.caller, CALLER);
    assert_eq!(req.params, JsonValue::Null);
    // No transport identity: body caller is used.
    let req = parse_request(
        r#"{"id":"1","caller":"com.body","method":"apps.list","params":{}}"#,
        "",
    )
    .unwrap();
    assert_eq!(req.caller, "com.body");
    // Neither: rejected.
    assert!(parse_request(r#"{"id":"1","method":"apps.list"}"#, "").is_err());
    // Integer id (JSON-RPC style).
    let req = parse_request(r#"{"id":42,"method":"apps.list"}"#, CALLER).unwrap();
    assert_eq!(req.id, "42");
    // Hostile envelopes.
    for bad in [
        r#"{"method":"apps.list"}"#,                       // no id
        r#"{"id":"","method":"apps.list"}"#,               // empty id
        r#"{"id":"a b","method":"apps.list"}"#,            // id charset
        r#"{"id":"1"}"#,                                   // no method
        r#"{"id":"1","method":"Apps.List"}"#,              // method charset
        r#"{"id":"1","method":"apps.list","params":[1]}"#, // params not object
        r#"[1,2]"#,                                        // not an object
        "not json",
    ] {
        assert!(parse_request(bad, CALLER).is_err(), "accepted: {bad}");
    }
    let long_id = format!(r#"{{"id":"{}","method":"apps.list"}}"#, "x".repeat(65));
    assert!(parse_request(&long_id, CALLER).is_err());
    assert!(parse_request(r#"{"id":"1","method":"apps.list"}"#, "bad caller!").is_err());
}

#[test]
fn response_envelopes() {
    let ok = JsonValue::parse(&success_response("7", JsonValue::Bool(true))).unwrap();
    assert_eq!(ok.get("jsonrpc").unwrap().as_str(), Some("2.0"));
    assert_eq!(ok.get("id").unwrap().as_str(), Some("7"));
    assert_eq!(ok.get("result").unwrap().as_bool(), Some(true));
    let err = JsonValue::parse(&error_response("7", -32601, "unknown_method: x")).unwrap();
    assert_eq!(
        err.get("error").unwrap().get("code").unwrap().as_i64(),
        Some(-32601)
    );
}

// ------------------------------------------------------------------
// Observe + redaction
// ------------------------------------------------------------------

#[test]
fn observe_redacts_locked_profile() {
    let mut fx = Fixture::new();
    // A folder mixing a visible and a locked app.
    let folder = fx
        .layout
        .create_folder(home(0, 0, 0), home(0, 1, 0), "Stuff")
        .unwrap();
    fx.layout.folder_add(folder, app("com.bank", 10)).unwrap();
    fx.settings
        .icon_overrides
        .insert(app("com.bank", 10), "bank_icon".into());
    fx.settings
        .icon_overrides
        .insert(app("com.mail", 0), "mail_icon".into());

    for method in [
        "layout.get",
        "launcher.observe",
        "apps.list",
        "widgets.list",
    ] {
        let outcome = fx.call(method, "{}").unwrap();
        let text = outcome.result.to_string();
        assert!(
            !text.contains("com.bank"),
            "{method} leaked locked app: {text}"
        );
        assert!(!outcome.mutated);
        assert!(outcome.undo.is_none());
        assert!(outcome.effect.is_none());
    }
    let layout = fx.call("layout.get", "{}").unwrap().result;
    let text = layout.to_string();
    assert!(text.contains(r#"{"redacted":true}"#), "{text}");
    assert!(
        text.contains("com.mail"),
        "visible folder item kept: {text}"
    );
    assert!(text.contains("com.weather"), "visible widget kept: {text}");

    let apps = fx.call("apps.list", "{}").unwrap().result;
    assert_eq!(apps.get("count").unwrap().as_i64(), Some(4));

    let observe = fx.call("launcher.observe", "{}").unwrap().result;
    assert_eq!(observe.get("screen").unwrap().as_str(), Some("home"));
    assert_eq!(observe.get("current_page").unwrap().as_i64(), Some(0));
    assert_eq!(observe.get("app_count").unwrap().as_i64(), Some(4));

    let settings = fx.call("settings.get", "{}").unwrap().result;
    let text = settings.to_string();
    assert!(text.contains("mail_icon"));
    assert!(
        !text.contains("bank_icon"),
        "locked override leaked: {text}"
    );

    // Observe methods reject smuggled params.
    let err = fx.call("apps.list", r#"{"profile":10}"#).unwrap_err();
    assert!(err.starts_with("invalid_params:"), "{err}");
}

// ------------------------------------------------------------------
// Rearrange
// ------------------------------------------------------------------

#[test]
fn rearrange_move_swap_and_undo_restores() {
    let mut fx = Fixture::new();
    let before = fx.layout.clone();
    let outcome = fx
        .call(
            "layout.move",
            r#"{"from":{"area":"home","page":0,"col":0,"row":0},"to":{"area":"home","page":0,"col":1,"row":0}}"#,
        )
        .unwrap();
    assert!(outcome.mutated);
    assert_eq!(
        outcome.result.get("outcome").unwrap().as_str(),
        Some("swapped")
    );
    assert_eq!(
        fx.layout.placement_at(home(0, 0, 0)),
        Some(&Placement::App(app("com.maps", 0)))
    );
    // Undo snapshot restores the exact prior state.
    let undo = outcome.undo.unwrap();
    assert!(undo.description.contains("layout.move"));
    assert!(undo.description.contains(CALLER));
    fx.layout = undo.layout;
    fx.settings = undo.settings;
    fx.gestures = undo.gestures;
    fx.cards = undo.cards;
    assert_eq!(fx.layout, before);

    // Move to dock, then a no-op move reports mutated=false.
    fx.call(
        "layout.move",
        r#"{"from":{"area":"dock","index":0},"to":{"area":"home","col":3,"row":0}}"#,
    )
    .unwrap();
    let noop = fx
        .call(
            "layout.move",
            r#"{"from":{"area":"home","col":3,"row":0},"to":{"area":"home","col":3,"row":0}}"#,
        )
        .unwrap();
    assert!(!noop.mutated);
    assert_eq!(
        noop.result.get("outcome").unwrap().as_str(),
        Some("unchanged")
    );

    // Moving the locked placement (or onto it) is forbidden and atomic.
    let before = fx.layout.clone();
    for params in [
        r#"{"from":{"area":"home","col":2,"row":0},"to":{"area":"home","col":3,"row":1}}"#,
        r#"{"from":{"area":"home","col":0,"row":0},"to":{"area":"home","col":2,"row":0}}"#,
    ] {
        let err = fx.call("layout.move", params).unwrap_err();
        assert!(err.starts_with("forbidden:"), "{err}");
        assert_eq!(fx.layout, before);
    }
    // Empty source / bad loc.
    let err = fx
        .call(
            "layout.move",
            r#"{"from":{"area":"home","col":3,"row":4},"to":{"area":"dock","index":1}}"#,
        )
        .unwrap_err();
    assert!(err.starts_with("not_found:"), "{err}");
    let err = fx
        .call(
            "layout.move",
            r#"{"from":{"area":"moon"},"to":{"area":"dock","index":1}}"#,
        )
        .unwrap_err();
    assert!(err.starts_with("invalid_params:"), "{err}");
}

#[test]
fn rearrange_place_and_remove_app() {
    let mut fx = Fixture::new();
    // Explicit loc.
    let outcome = fx
        .call(
            "layout.place_app",
            r#"{"package":"com.notes","class":"com.notes.Main","loc":{"area":"dock","index":1}}"#,
        )
        .unwrap();
    assert!(outcome.mutated);
    assert_eq!(
        fx.layout.placement_at(Loc::Dock { slot: 1 }),
        Some(&Placement::App(app("com.notes", 0)))
    );
    // Occupied loc conflicts; invisible/locked app not found.
    let err = fx
        .call(
            "layout.place_app",
            r#"{"package":"com.notes","class":"com.notes.Main","loc":{"area":"dock","index":1}}"#,
        )
        .unwrap_err();
    assert!(err.starts_with("conflict:"), "{err}");
    for params in [
        r#"{"package":"com.bank","class":"com.bank.Main","profile":10}"#,
        r#"{"package":"com.ghost","class":"com.ghost.Main"}"#,
    ] {
        let err = fx.call("layout.place_app", params).unwrap_err();
        assert!(err.starts_with("not_found:"), "{err}");
    }
    // No loc: first free home cell.
    let outcome = fx
        .call(
            "layout.place_app",
            r#"{"package":"com.notes","class":"com.notes.Main"}"#,
        )
        .unwrap();
    let loc = outcome.result.get("loc").unwrap().clone();
    assert_eq!(loc.get("area").unwrap().as_str(), Some("home"));

    // Remove, then removing again is not_found; locked is forbidden.
    fx.call("layout.remove", r#"{"loc":{"area":"dock","index":1}}"#)
        .unwrap();
    let err = fx
        .call("layout.remove", r#"{"loc":{"area":"dock","index":1}}"#)
        .unwrap_err();
    assert!(err.starts_with("not_found:"), "{err}");
    let err = fx
        .call(
            "layout.remove",
            r#"{"loc":{"area":"home","col":2,"row":0}}"#,
        )
        .unwrap_err();
    assert!(err.starts_with("forbidden:"), "{err}");
    assert!(fx.layout.placement_at(home(0, 2, 0)).is_some());
}

#[test]
fn rearrange_folder_lifecycle() {
    let mut fx = Fixture::new();
    // Create from two placements.
    let outcome = fx
        .call(
            "folder.create",
            r#"{"loc":{"area":"home","col":0,"row":0},"other":{"area":"home","col":1,"row":0},"name":"Daily"}"#,
        )
        .unwrap();
    let folder_id = outcome.result.get("folder_id").unwrap().as_i64().unwrap();
    assert_eq!(fx.layout.folders[&FolderId(folder_id as u64)].name, "Daily");
    assert_eq!(
        fx.layout.folders[&FolderId(folder_id as u64)].items.len(),
        2
    );
    assert!(fx.layout.placement_at(home(0, 1, 0)).is_none());

    // Rename + add a visible app; locked app cannot be added.
    fx.call(
        "folder.rename",
        &format!(r#"{{"folder_id":{folder_id},"name":"Every day"}}"#),
    )
    .unwrap();
    fx.call(
        "folder.add",
        &format!(r#"{{"folder_id":{folder_id},"package":"com.notes","class":"com.notes.Main"}}"#),
    )
    .unwrap();
    let err = fx
        .call(
            "folder.add",
            &format!(
                r#"{{"folder_id":{folder_id},"package":"com.bank","class":"com.bank.Main","profile":10}}"#
            ),
        )
        .unwrap_err();
    assert!(err.starts_with("not_found:"), "{err}");
    let err = fx
        .call("folder.rename", r#"{"folder_id":999,"name":"X"}"#)
        .unwrap_err();
    assert!(err.starts_with("not_found:"), "{err}");

    // Remove an item back to home; folder kept with 2 items.
    let outcome = fx
        .call(
            "folder.remove_item",
            &format!(r#"{{"folder_id":{folder_id},"index":2}}"#),
        )
        .unwrap();
    assert_eq!(
        outcome.result.get("folder_after").unwrap().as_str(),
        Some("kept")
    );
    assert!(fx.layout.contains_app(&app("com.notes", 0)));
    // Remove another: one remains, folder dissolves.
    let outcome = fx
        .call(
            "folder.remove_item",
            &format!(r#"{{"folder_id":{folder_id},"index":0}}"#),
        )
        .unwrap();
    assert_eq!(
        outcome.result.get("folder_after").unwrap().as_str(),
        Some("dissolved")
    );
    assert!(fx.layout.folders.is_empty());
    fx.layout.validate().unwrap();

    // Single-app folder.create (no other), default name.
    let outcome = fx
        .call("folder.create", r#"{"loc":{"area":"dock","index":0}}"#)
        .unwrap();
    let id = outcome.result.get("folder_id").unwrap().as_i64().unwrap() as u64;
    assert_eq!(fx.layout.folders[&FolderId(id)].name, "Folder");
    assert_eq!(fx.layout.folders[&FolderId(id)].items.len(), 1);
    fx.layout.validate().unwrap();
    // Creating over a folder / empty / locked cell fails.
    for (params, prefix) in [
        (r#"{"loc":{"area":"dock","index":0}}"#, "conflict:"),
        (r#"{"loc":{"area":"home","col":3,"row":4}}"#, "not_found:"),
        (r#"{"loc":{"area":"home","col":2,"row":0}}"#, "forbidden:"),
    ] {
        let err = fx.call("folder.create", params).unwrap_err();
        assert!(err.starts_with(prefix), "{params}: {err}");
    }
}

#[test]
fn rearrange_pages_and_widgets() {
    let mut fx = Fixture::new();
    let outcome = fx.call("page.add", "{}").unwrap();
    assert_eq!(outcome.result.get("page").unwrap().as_i64(), Some(1));
    // Non-empty page cannot be removed; empty one can; last cannot.
    let err = fx.call("page.remove", r#"{"page":0}"#).unwrap_err();
    assert!(err.starts_with("conflict:"), "{err}");
    fx.call("page.remove", r#"{"page":1}"#).unwrap();
    let err = fx.call("page.remove", r#"{"page":0}"#).unwrap_err();
    assert!(err.starts_with("conflict:"), "{err}");
    let err = fx.call("page.remove", r#"{"page":9}"#).unwrap_err();
    assert!(err.starts_with("not_found:"), "{err}");

    // Widget move/resize/remove with effect.
    fx.call("page.add", "{}").unwrap();
    fx.call(
        "widget.move",
        r#"{"app_widget_id":7,"page":1,"col":1,"row":1}"#,
    )
    .unwrap();
    assert_eq!(fx.layout.widget(7).unwrap().page, 1);
    fx.call(
        "widget.resize",
        r#"{"app_widget_id":7,"span_cols":3,"span_rows":2}"#,
    )
    .unwrap();
    assert_eq!(fx.layout.widget(7).unwrap().span_cols, 3);
    let outcome = fx.call("widget.remove", r#"{"app_widget_id":7}"#).unwrap();
    assert_eq!(outcome.effect, Some(AgentEffect::DeleteWidget(7)));
    assert!(fx.layout.widget(7).is_none());

    // Locked widget is untouchable; missing widget not_found.
    for (method, params, prefix) in [
        (
            "widget.move",
            r#"{"app_widget_id":8,"page":0,"col":0,"row":4}"#,
            "forbidden:",
        ),
        ("widget.remove", r#"{"app_widget_id":8}"#, "forbidden:"),
        ("widget.remove", r#"{"app_widget_id":42}"#, "not_found:"),
        (
            "widget.resize",
            r#"{"app_widget_id":42,"span_cols":1,"span_rows":1}"#,
            "not_found:",
        ),
    ] {
        let err = fx.call(method, params).unwrap_err();
        assert!(err.starts_with(prefix), "{method}: {err}");
    }
    assert!(fx.layout.widget(8).is_some());
}

#[test]
fn rearrange_settings_and_gestures_atomic() {
    let mut fx = Fixture::new();
    let outcome = fx
        .call(
            "settings.set",
            r#"{"show_home_labels":false,"icon_shape":"squircle","themed_icons":true}"#,
        )
        .unwrap();
    assert!(outcome.mutated);
    assert!(!fx.settings.show_home_labels);
    assert_eq!(fx.settings.icon_shape, IconShape::Squircle);
    assert!(fx.settings.themed_icons);
    // Untouched fields keep their values.
    assert!(fx.settings.show_drawer_labels);

    // Bad value after a good one: nothing changes.
    let before = fx.settings.clone();
    let err = fx
        .call(
            "settings.set",
            r#"{"show_home_labels":true,"icon_shape":"hexagon"}"#,
        )
        .unwrap_err();
    assert!(err.starts_with("invalid_params:"), "{err}");
    assert_eq!(fx.settings, before);
    // Unknown field and empty subset rejected.
    assert!(fx
        .call("settings.set", r#"{"badges_enabled":true}"#)
        .is_err());
    assert!(fx.call("settings.set", "{}").is_err());
    assert!(fx
        .call("settings.set", r#"{"themed_icons":"yes"}"#)
        .is_err());

    fx.call(
        "gestures.set",
        r#"{"swipe_down":"drawer","double_tap_empty":"settings"}"#,
    )
    .unwrap();
    assert_eq!(fx.gestures.swipe_down, GestureAction::OpenDrawer);
    assert_eq!(fx.gestures.double_tap_empty, GestureAction::OpenSettings);
    assert_eq!(fx.gestures.swipe_up, GestureAction::OpenDrawer);
    let before = fx.gestures;
    assert!(fx
        .call("gestures.set", r#"{"swipe_up":"launch-app"}"#)
        .is_err());
    assert_eq!(fx.gestures, before);
    assert!(fx.call("gestures.set", "{}").is_err());
}

// ------------------------------------------------------------------
// Cards
// ------------------------------------------------------------------

const RICH_CARD: &str = r#"{
    "id":"briefing","title":"Morning briefing","body":"Two things today.",
    "components":[
        {"type":"heading","text":"Weather"},
        {"type":"text","text":"Sunny, 21C"},
        {"type":"divider"},
        {"type":"key_value","key":"Next","value":"Standup 09:30"},
        {"type":"progress","label":"Battery","value":0.75},
        {"type":"checklist","items":[{"label":"Water plants","done":true},{"label":"Call bank"}]},
        {"type":"button","label":"Open mail","action":{"type":"launch","package":"com.mail","class":"com.mail.Main"}},
        {"type":"button","label":"Dismiss","action":{"type":"dismiss"}}
    ]}"#;

#[test]
fn card_present_list_remove_and_owner_rules() {
    let mut fx = Fixture::new();
    let outcome = fx.call("card.upsert", RICH_CARD).unwrap();
    assert!(outcome.mutated);
    assert_eq!(
        outcome.result.get("replaced").unwrap().as_bool(),
        Some(false)
    );
    let card = fx.cards.get("briefing").unwrap();
    assert_eq!(card.owner, CALLER);
    assert_eq!(card.updated_at, NOW);
    assert_eq!(card.components.len(), 8);

    let list = fx.call("card.list", "{}").unwrap().result;
    let Some(JsonValue::Arr(cards)) = list.get("cards") else {
        panic!("no cards array");
    };
    assert_eq!(cards.len(), 1);
    assert_eq!(
        cards[0].get("title").unwrap().as_str(),
        Some("Morning briefing")
    );

    // Another caller cannot replace or remove it.
    let err = fx
        .call_as("com.other.agent", "card.upsert", RICH_CARD)
        .unwrap_err();
    assert!(err.starts_with("forbidden:"), "{err}");
    let err = fx
        .call_as("com.other.agent", "card.remove", r#"{"id":"briefing"}"#)
        .unwrap_err();
    assert!(err.starts_with("forbidden:"), "{err}");
    // The owner can replace and remove.
    let outcome = fx.call("card.upsert", RICH_CARD).unwrap();
    assert_eq!(
        outcome.result.get("replaced").unwrap().as_bool(),
        Some(true)
    );
    fx.call("card.remove", r#"{"id":"briefing"}"#).unwrap();
    assert!(fx.cards.cards().is_empty());
    let err = fx.call("card.remove", r#"{"id":"briefing"}"#).unwrap_err();
    assert!(err.starts_with("not_found:"), "{err}");
}

#[test]
fn card_validation_hostile() {
    let mut fx = Fixture::new();
    for (params, why) in [
        (r#"{"id":"bad id!","title":"T"}"#, "id charset"),
        (r#"{"id":"ok","title":""}"#, "empty title"),
        (r#"{"id":"ok","title":"a\u0001b"}"#, "title control"),
        (
            r#"{"id":"ok","title":"T","owner":"com.evil"}"#,
            "owner spoof",
        ),
        (
            r#"{"id":"ok","title":"T","components":[{"type":"webview","url":"https://x"}]}"#,
            "unknown component",
        ),
        (
            r#"{"id":"ok","title":"T","components":[{"type":"progress","label":"x","value":1.5}]}"#,
            "progress range",
        ),
        (
            r#"{"id":"ok","title":"T","components":[{"type":"button","label":"x","action":{"type":"open_url","url":"https://x"}}]}"#,
            "unknown action",
        ),
        (
            r#"{"id":"ok","title":"T","components":[{"type":"button","label":"x","action":{"type":"launch","package":"bad pkg","class":"x.Main"}}]}"#,
            "launch target",
        ),
    ] {
        let err = fx.call("card.upsert", params).unwrap_err();
        assert!(err.starts_with("invalid_params:"), "{why}: {err}");
    }
    // Button launching a locked/invisible app: not_found.
    for params in [
        r#"{"id":"ok","title":"T","components":[{"type":"button","label":"x","action":{"type":"launch","package":"com.bank","class":"com.bank.Main","profile":10}}]}"#,
        r#"{"id":"ok","title":"T","components":[{"type":"button","label":"x","action":{"type":"launch","package":"com.ghost","class":"com.ghost.Main"}}]}"#,
    ] {
        let err = fx.call("card.upsert", params).unwrap_err();
        assert!(err.starts_with("not_found:"), "{err}");
    }
    // Component count cap.
    let many = format!(
        r#"{{"id":"ok","title":"T","components":[{}]}}"#,
        vec![r#"{"type":"divider"}"#; 17].join(",")
    );
    assert!(fx.call("card.upsert", &many).is_err());
    // Title length cap.
    let long_title = format!(r#"{{"id":"ok","title":"{}"}}"#, "x".repeat(121));
    assert!(fx.call("card.upsert", &long_title).is_err());
    assert!(fx.cards.cards().is_empty());
}

#[test]
fn card_store_cap_and_empty_owner() {
    let mut store = CardStore::new();
    for i in 0..MAX_CARDS {
        let card = card_from_json(
            &JsonValue::parse(&format!(r#"{{"id":"c{i}","title":"T{i}"}}"#)).unwrap(),
            CALLER,
            NOW,
        )
        .unwrap();
        assert!(!store.upsert(card).unwrap());
    }
    let ninth = card_from_json(
        &JsonValue::parse(r#"{"id":"c9","title":"T9"}"#).unwrap(),
        CALLER,
        NOW,
    )
    .unwrap();
    let err = store.upsert(ninth).unwrap_err();
    assert!(err.starts_with("conflict:"), "{err}");
    // Replacing at the cap is fine.
    let replacement = card_from_json(
        &JsonValue::parse(r#"{"id":"c0","title":"New"}"#).unwrap(),
        CALLER,
        NOW,
    )
    .unwrap();
    assert!(store.upsert(replacement).unwrap());

    // Empty-owner (shell-internal) card: anyone may replace/remove.
    let mut store = CardStore::new();
    let internal = card_from_json(
        &JsonValue::parse(r#"{"id":"sys","title":"System"}"#).unwrap(),
        "",
        NOW,
    )
    .unwrap();
    store.upsert(internal).unwrap();
    let takeover = card_from_json(
        &JsonValue::parse(r#"{"id":"sys","title":"Mine"}"#).unwrap(),
        CALLER,
        NOW,
    )
    .unwrap();
    store.upsert(takeover).unwrap();
    assert_eq!(store.get("sys").unwrap().owner, CALLER);
}

#[test]
fn card_store_encode_decode_hostile() {
    let mut fx = Fixture::new();
    fx.call("card.upsert", RICH_CARD).unwrap();
    let encoded = fx.cards.encode();
    let decoded = CardStore::decode(&encoded).unwrap();
    assert_eq!(decoded, fx.cards);

    for bad in [
        "not json",
        r#"{"version":2,"cards":[]}"#,
        r#"{"version":1}"#,
        // duplicate ids
        r#"{"version":1,"cards":[
            {"id":"a","title":"T","body":"","owner":"com.x","updated_at":1,"components":[]},
            {"id":"a","title":"T","body":"","owner":"com.y","updated_at":1,"components":[]}]}"#,
        // bad timestamp
        r#"{"version":1,"cards":[
            {"id":"a","title":"T","body":"","owner":"com.x","updated_at":-5,"components":[]}]}"#,
        // unknown component smuggled into the store
        r#"{"version":1,"cards":[
            {"id":"a","title":"T","body":"","owner":"com.x","updated_at":1,
             "components":[{"type":"script","code":"evil"}]}]}"#,
        // invalid owner
        r#"{"version":1,"cards":[
            {"id":"a","title":"T","body":"","owner":"bad owner!","updated_at":1,"components":[]}]}"#,
    ] {
        assert!(CardStore::decode(bad).is_err(), "accepted: {bad}");
    }
    // Over the card cap.
    let cards: Vec<String> = (0..MAX_CARDS + 1)
        .map(|i| {
            format!(
                r#"{{"id":"c{i}","title":"T","body":"","owner":"com.x","updated_at":1,"components":[]}}"#
            )
        })
        .collect();
    let over = format!(r#"{{"version":1,"cards":[{}]}}"#, cards.join(","));
    assert!(CardStore::decode(&over).is_err());
}

// ------------------------------------------------------------------
// Grants and audit
// ------------------------------------------------------------------

#[test]
fn grants_lifecycle_and_codec() {
    let mut grants = GrantStore::new();
    assert!(!grants.has(CALLER, Capability::Observe));
    grants.grant(CALLER, Capability::Rearrange, NOW).unwrap();
    grants.grant(CALLER, Capability::Observe, NOW + 10).unwrap();
    grants.grant(CALLER, Capability::Observe, NOW + 20).unwrap(); // idempotent
    assert!(grants.has(CALLER, Capability::Observe));
    assert!(grants.has(CALLER, Capability::Rearrange));
    assert!(!grants.has(CALLER, Capability::Launch));
    // Capabilities stored in ALL order, granted_at from first grant.
    let grant = grants.get(CALLER).unwrap();
    assert_eq!(
        grant.capabilities,
        vec![Capability::Observe, Capability::Rearrange]
    );
    assert_eq!(grant.granted_at, NOW);
    grants.touch(CALLER, NOW + 100);
    assert_eq!(grants.get(CALLER).unwrap().last_used_at, NOW + 100);
    grants.touch("com.unknown", NOW); // no-op, no panic

    let decoded = GrantStore::decode(&grants.encode()).unwrap();
    assert_eq!(decoded, grants);

    assert!(grants.revoke(CALLER, Some(Capability::Observe)));
    assert!(!grants.has(CALLER, Capability::Observe));
    assert!(grants.has(CALLER, Capability::Rearrange));
    assert!(!grants.revoke(CALLER, Some(Capability::Launch)));
    assert!(grants.revoke(CALLER, None));
    assert!(grants.is_empty());
    assert!(!grants.revoke(CALLER, None));

    assert!(grants
        .grant("bad caller!", Capability::Observe, NOW)
        .is_err());
}

#[test]
fn grants_decode_hostile() {
    for bad in [
        "[]",
        r#"{"version":1}"#,
        r#"{"version":99,"grants":[]}"#,
        // unknown capability must not silently grant or drop
        r#"{"version":1,"grants":[{"caller":"com.x","capabilities":["root"],"granted_at":1,"last_used_at":1}]}"#,
        r#"{"version":1,"grants":[{"caller":"bad caller","capabilities":["observe"],"granted_at":1,"last_used_at":1}]}"#,
        r#"{"version":1,"grants":[{"caller":"com.x","capabilities":["observe"],"granted_at":-1,"last_used_at":1}]}"#,
        r#"{"version":1,"grants":[{"caller":"com.x","capabilities":["observe"],"granted_at":1,"last_used_at":99999999999}]}"#,
    ] {
        assert!(GrantStore::decode(bad).is_err(), "accepted: {bad}");
    }
    // Duplicate caller: last wins. Empty capabilities: dropped.
    let store = GrantStore::decode(
        r#"{"version":1,"grants":[
            {"caller":"com.x","capabilities":["observe","launch"],"granted_at":1,"last_used_at":2},
            {"caller":"com.x","capabilities":["present"],"granted_at":3,"last_used_at":4},
            {"caller":"com.y","capabilities":[],"granted_at":1,"last_used_at":1}]}"#,
    )
    .unwrap();
    assert_eq!(store.len(), 1);
    assert!(store.has("com.x", Capability::Present));
    assert!(!store.has("com.x", Capability::Launch));
    assert_eq!(store.get("com.x").unwrap().granted_at, 3);
}

#[test]
fn audit_log_cap_sanitize_and_codec() {
    let mut log = AuditLog::new();
    for i in 0..MAX_AUDIT_ENTRIES + 50 {
        log.push(AuditEntry {
            at: NOW + i as i64,
            caller: CALLER.into(),
            method: "layout.move".into(),
            ok: i % 2 == 0,
            detail: format!("entry {i}"),
        });
    }
    assert_eq!(log.entries().len(), MAX_AUDIT_ENTRIES);
    assert_eq!(log.entries()[0].detail, "entry 50");
    assert_eq!(
        log.entries()[MAX_AUDIT_ENTRIES - 1].detail,
        format!("entry {}", MAX_AUDIT_ENTRIES + 49)
    );

    // Control characters and over-long fields are sanitized.
    log.push(AuditEntry {
        at: NOW,
        caller: "com.x\nFAKE LOG LINE".into(),
        method: "m".repeat(500),
        ok: false,
        detail: "d".repeat(1000),
    });
    let last = &log.entries()[MAX_AUDIT_ENTRIES - 1];
    assert!(!last.caller.contains('\n'));
    assert!(last.method.chars().count() <= 64);
    assert!(last.detail.chars().count() <= 256);

    let decoded = AuditLog::decode(&log.encode()).unwrap();
    assert_eq!(decoded, log);

    for bad in [
        "nope",
        r#"{"version":1,"entries":[{"at":-1,"caller":"com.x","method":"m","ok":true,"detail":""}]}"#,
        r#"{"version":1,"entries":[{"at":1,"caller":"com.x","method":"m","ok":"yes","detail":""}]}"#,
    ] {
        assert!(AuditLog::decode(bad).is_err(), "accepted: {bad}");
    }
    // Over-cap stored log keeps the newest entries.
    let entries: Vec<String> = (0..MAX_AUDIT_ENTRIES + 10)
        .map(|i| {
            format!(
                r#"{{"at":{},"caller":"com.x","method":"m","ok":true,"detail":"e{i}"}}"#,
                NOW + i as i64
            )
        })
        .collect();
    let text = format!(r#"{{"version":1,"entries":[{}]}}"#, entries.join(","));
    let decoded = AuditLog::decode(&text).unwrap();
    assert_eq!(decoded.entries().len(), MAX_AUDIT_ENTRIES);
    assert_eq!(decoded.entries()[0].detail, "e10");
}

// ------------------------------------------------------------------
// Launch + misc dispatch
// ------------------------------------------------------------------

#[test]
fn launch_validation_and_effects() {
    let mut fx = Fixture::new();
    let outcome = fx
        .call(
            "apps.launch",
            r#"{"package":"com.mail","class":"com.mail.Main"}"#,
        )
        .unwrap();
    assert_eq!(
        outcome.effect,
        Some(AgentEffect::Launch(app("com.mail", 0)))
    );
    assert!(!outcome.mutated);
    assert!(outcome.undo.is_none());

    // Locked and unknown apps cannot be launched.
    for params in [
        r#"{"package":"com.bank","class":"com.bank.Main","profile":10}"#,
        r#"{"package":"com.ghost","class":"com.ghost.Main"}"#,
        // Right package, wrong profile: a different app.
        r#"{"package":"com.mail","class":"com.mail.Main","profile":10}"#,
    ] {
        let err = fx.call("apps.launch", params).unwrap_err();
        assert!(err.starts_with("not_found:"), "{err}");
    }

    for (method, effect) in [
        ("apps.open_drawer", AgentEffect::OpenDrawer),
        ("launcher.home", AgentEffect::GoHome),
        ("launcher.open_settings", AgentEffect::OpenSettings),
    ] {
        let outcome = fx.call(method, "{}").unwrap();
        assert_eq!(outcome.effect, Some(effect), "{method}");
    }

    // Unknown method and describe.
    let err = fx.call("layout.explode", "{}").unwrap_err();
    assert!(err.starts_with("unknown_method:"), "{err}");
    let outcome = fx.call("agent.describe", "{}").unwrap();
    assert_eq!(
        outcome.result.get("version").unwrap().as_i64(),
        Some(AGENT_PROTOCOL_VERSION as i64)
    );
}
