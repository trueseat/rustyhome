//! rustyhome launcher: GPUI home activity (M1 + M2).
//!
//! Home pages + dock + folders + drag & drop over the rustyhome-core
//! model, app drawer with incremental search, long-press menus with
//! app shortcuts, settings/onboarding, layout persistence, icon
//! memory/disk caches. M2 adds widgets (native AppWidgetHostView
//! overlay synced to grid rects; hidden whenever a GPUI overlay is
//! up, since native views always composite above the canvas),
//! opt-in count-only notification badges, icon packs with per-app
//! overrides, pin shortcut/widget confirmation, and SAF backup
//! export/import. Android access only via rustyhome-platform.
//! See docs/M1-PLAN.md and docs/M2-PLAN.md.
//!
//! M3 integration wiring: native widget move/resize editor,
//! accessibility announcements + system font scale, search extras
//! (user aliases, opt-in frequency ranking, shortcut/folder hits),
//! and backup completion (ZIP container, Private Space exclusion
//! with opt-in, import undo snapshot, widget rebind queue/prompts,
//! missing-app report). See docs/M3-PLAN.md and
//! docs/BACKUP-FORMAT.md.
//!
//! Touch delivery (0.5.0 device feedback: "gestures, widgets and
//! wallpaper are not working"): GPUI 0.3's touch recognizer does
//! NOT stream mouse down/move/up for a finger. A tap synthesizes
//! down+up at release, a pan arrives as `ScrollEvent`s, and a
//! stationary hold is offered as a claimable `LongPressEvent`.
//! The shell's original gesture/drag/long-press logic waited for
//! mouse-move streaming, so on device only taps and list
//! scrolling worked. Pans are now accumulated in `on_pan_scroll`
//! and long presses claimed via `long_press_canvas`; the mouse
//! paths remain for host/mouse input and synthesized taps. A
//! local-only diagnostics ring (Settings) records what arrived
//! and why it did or did not fire.
//!
//! Agent-native increment: local apps/agents can request home
//! changes through the core agent contract (capability grants,
//! approval prompt, audit log, agent cards, one-step undo). The
//! shell side lives behind the marked contract-adapter section
//! below; nothing here reaches the network (there is no internet
//! permission) and every non-describe request needs a grant or a
//! one-time approval.
//!
//! Post-0.4.0 integration increment: core-owned gesture settings
//! travel in backup export/import (and undo), the widget-rebind
//! queue persists in `widget-rebind.json` across restarts, the
//! platform shortcut sweep feeds unified search wholesale, and
//! locked Private Space rows vanish from apps/search/profile UI
//! immediately on profile events.

use gpui::{
    canvas, div, img, point, prelude::*, px, rgb, rgba, AccessibleAction, App, Context,
    DispatchPhase, Div, ElementId, LongPressEvent, RenderImage, ScrollDelta, ScrollEvent,
    ScrollHandle, ScrollSource, Toggled, TouchPhase, Window, WindowBackgroundAppearance,
    WindowOptions,
};
use rustyhome_core::apps_groups::{
    apps_window, build_apps_presentation_mode, AppsDisplayMode, AppsGroupEntry, AppsGroupKey,
    AppsRow,
};
use rustyhome_core::badges::BadgeCounts;
use rustyhome_core::icon_cache::{
    DiskIconCache, IconKey, InvalidationEvent, MemoryIconCache, DEFAULT_MEMORY_BUDGET,
};
use rustyhome_core::model::{
    AppId, DrawerSort, FolderId, GridSpec, IconShape, Layout, Loc, Placement, ProfileId, Settings,
    ShortcutPlacement, WidgetPlacement,
};
use rustyhome_core::persist::atomic_write;
use rustyhome_core::search::{
    AliasStore, FolderSearchEntry, FrequencyStore, SearchIndex, SearchTarget, ShortcutSearchEntry,
};
use rustyhome_core::{
    should_resync, ExportOptions, ExportedWidget, GestureAction, GestureConfig, ImportUndoSnapshot,
    WidgetRebindQueue, WidgetVisibilityTracker,
};
use rustyhome_platform as platform;
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

thread_local! {
    static PENDING_TEXT: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

// =====================================================================
// AGENT-NATIVE SHELL — CONTRACT ADAPTER (integrator: adapt ONLY here)
// =====================================================================
// The core `agent` module and the platform agent functions are built
// in parallel tracks. Every use of their names/signatures is funnelled
// through this section (type aliases + small wrappers + view structs),
// so if a name or signature differs slightly at merge time, this is
// the only place to fix. Assumed contract:
//
//   core::agent::{
//     Capability (Copy + Debug enum),
//     AgentRequest::parse_request(text: &str, caller: &str)
//         -> Result<AgentRequest, String>, fields { id: String,
//         method: String, .. },
//     required_capability(method: &str) -> Option<Capability>,
//     is_known_method(method: &str) -> bool,
//     apply_agent_request(req: &AgentRequest, &mut Layout,
//         &mut Settings, &mut GestureConfig, &mut CardStore,
//         apps: &[AppEntry], now: i64, current_page: usize,
//         screen: &str, locked_profiles: &[i32])
//         -> Result<AgentOutcome, String>,
//     AgentOutcome { result: String (JSON text),
//         effect: Option<AgentEffect>, mutated: bool,
//         undo: Option<AgentUndo> },
//     AgentEffect::{Launch(AppId), OpenDrawer, GoHome, OpenSettings,
//         DeleteWidget(i32)},
//     AgentUndo { layout, settings, gestures, cards: CardStore,
//         description: String },
//     GrantStore { grants: map caller -> iterable of Capability,
//         has(caller, cap), grant(caller, cap, now),
//         revoke(caller, cap), touch(caller, cap, now),
//         encode() -> String, decode(&str) -> Result<Self, String>,
//         Default },
//     AuditLog { entries: Vec<entry { caller, method, ok, detail,
//         .. }>, push(now, caller, method, ok, detail),
//         encode/decode as above, Default },
//     CardStore { cards: Vec<Card>, upsert(card), remove(id),
//         encode/decode as above, Default },
//     Card { id, title, body, owner: String,
//         components: Vec<CardComponent> },
//     CardComponent::{Heading(String), Text(String), Divider,
//         KeyValue { key, value }, Progress { label, value: f32 },
//         Checklist { items: Vec<(String, bool)> },
//         Button { label, action }},
//     CardAction::{Launch { package, class, profile: i32 },
//         OpenDrawer, GoHome, OpenSettings, Dismiss},
//     success_response(id: &str, result_json: &str) -> String,
//     error_response(id: &str, code: &str, message: &str) -> String,
//     describe_json() -> String, tool_schema_json() -> String,
//   }
//   platform::{agent_respond(req_id: &str, json: &str),
//              widget_diagnostics() -> String}
use rustyhome_core::agent as agent_core;

type AgentCapability = agent_core::Capability;
type AgentRequest = agent_core::AgentRequest;
type AgentGrants = agent_core::GrantStore;
type AgentAudit = agent_core::AuditLog;
type AgentCards = agent_core::CardStore;
type AgentUndo = agent_core::AgentUndo;

/// One agent request waiting for the user's decision. Exactly one
/// may be pending; further capability requests get a busy error.
struct PendingAgent {
    req_id: String,
    caller: String,
    request: AgentRequest,
    capability: AgentCapability,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AgentDecision {
    AllowOnce,
    AlwaysAllow,
    Deny,
}

/// Shell-owned view of a core `AgentEffect`, so effect handling
/// outside this section never names core agent types.
enum AgentEffectView {
    Launch(AppId),
    OpenDrawer,
    GoHome,
    OpenSettings,
    DeleteWidget(i32),
}

struct AgentApplied {
    result_json: String,
    effect: Option<AgentEffectView>,
    mutated: bool,
    undo: Option<AgentUndo>,
}

/// Shell-owned view of a core agent card (see `AgentEffectView`).
#[derive(Clone)]
struct AgentCardView {
    id: String,
    title: String,
    body: String,
    owner: String,
    components: Vec<AgentComponentView>,
}

#[derive(Clone)]
enum AgentComponentView {
    Heading(String),
    Text(String),
    Divider,
    KeyValue {
        key: String,
        value: String,
    },
    Progress {
        label: String,
        value: f32,
    },
    Checklist {
        items: Vec<(String, bool)>,
    },
    Button {
        label: String,
        action: AgentCardActionView,
    },
}

#[derive(Clone)]
enum AgentCardActionView {
    Launch {
        package: String,
        class: String,
        profile: i32,
    },
    OpenDrawer,
    GoHome,
    OpenSettings,
    Dismiss,
}

fn agent_parse_request(text: &str, caller: &str) -> Result<AgentRequest, String> {
    agent_core::parse_request(text, caller)
}

fn agent_request_id(request: &AgentRequest) -> String {
    request.id.clone()
}

fn agent_request_method(request: &AgentRequest) -> String {
    request.method.clone()
}

fn agent_is_known_method(method: &str) -> bool {
    agent_core::is_known_method(method)
}

fn agent_required_capability(method: &str) -> Option<AgentCapability> {
    agent_core::required_capability(method)
}

/// Human label for a capability, from its `Debug` name
/// (`LayoutWrite` -> "Layout write"). If core grows a real
/// `label()`/`as_str()`, use it here instead.
fn agent_capability_label(capability: &AgentCapability) -> String {
    let raw = format!("{capability:?}");
    let mut label = String::new();
    for (i, ch) in raw.chars().enumerate() {
        if ch == '_' {
            label.push(' ');
        } else if ch.is_ascii_uppercase() && i > 0 {
            label.push(' ');
            label.extend(ch.to_lowercase());
        } else {
            label.push(ch);
        }
    }
    label
}

/// `agent.describe` result: the core description plus the tool
/// schema, so an agent can discover the whole surface in one
/// grant-free call.
fn agent_describe_result_json() -> String {
    format!(
        "{{\"describe\":{},\"tools\":{},\"note\":\"Local-only rustyhome agent interface. Every method except agent.describe needs a capability grant or one-time user approval.\"}}",
        agent_core::describe_json(),
        agent_core::tool_schema_json(),
    )
}

fn agent_success_json(id: &str, result_json: &str) -> String {
    let result = agent_core::JsonValue::parse(result_json).unwrap_or(agent_core::JsonValue::Null);
    agent_core::success_response(id, result)
}

fn agent_error_json(id: &str, code: &str, message: &str) -> String {
    // JSON-RPC numeric codes; the string code rides in the message
    // prefix so agents can branch on it.
    let numeric = match code {
        "method_not_found" => -32601,
        "invalid_params" => -32602,
        "denied" => -32001,
        "busy" => -32002,
        _ => -32000,
    };
    agent_core::error_response(id, numeric, &format!("{code}: {message}"))
}

fn agent_platform_respond(req_id: &str, json: &str) {
    platform::agent_respond(req_id, json);
}

fn agent_platform_widget_diagnostics() -> String {
    platform::widget_diagnostics()
}

fn agent_grants_has(grants: &AgentGrants, caller: &str, capability: &AgentCapability) -> bool {
    grants.has(caller, *capability)
}

fn agent_grants_grant(
    grants: &mut AgentGrants,
    caller: &str,
    capability: &AgentCapability,
    now: i64,
) {
    let _ = grants.grant(caller, *capability, now);
}

fn agent_grants_revoke(grants: &mut AgentGrants, caller: &str, capability: &AgentCapability) {
    grants.revoke(caller, Some(*capability));
}

fn agent_grants_touch(
    grants: &mut AgentGrants,
    caller: &str,
    capability: &AgentCapability,
    now: i64,
) {
    let _ = capability;
    grants.touch(caller, now);
}

/// Grants as `(caller, capabilities)` rows, sorted by caller for a
/// stable Settings list.
fn agent_grant_rows(grants: &AgentGrants) -> Vec<(String, Vec<AgentCapability>)> {
    let mut rows: Vec<(String, Vec<AgentCapability>)> = grants
        .callers()
        .filter_map(|caller| {
            grants
                .get(caller)
                .map(|grant| (caller.to_string(), grant.capabilities.clone()))
        })
        .collect();
    rows.retain(|(_, capabilities)| !capabilities.is_empty());
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    rows
}

fn agent_encode_grants(grants: &AgentGrants) -> String {
    grants.encode()
}

/// A corrupt/hostile grants file fails closed: no standing grants,
/// every request prompts again. Never partially applied.
fn agent_decode_grants(text: &str) -> AgentGrants {
    match AgentGrants::decode(text) {
        Ok(grants) => grants,
        Err(e) => {
            log::error!("rustyhome: agent grants file unreadable ({e}); starting with none");
            AgentGrants::default()
        }
    }
}

fn agent_encode_audit(audit: &AgentAudit) -> String {
    audit.encode()
}

fn agent_decode_audit(text: &str) -> AgentAudit {
    match AgentAudit::decode(text) {
        Ok(audit) => audit,
        Err(e) => {
            log::error!("rustyhome: agent audit file unreadable ({e}); starting empty");
            AgentAudit::default()
        }
    }
}

fn agent_audit_push(
    audit: &mut AgentAudit,
    now: i64,
    caller: &str,
    method: &str,
    ok: bool,
    detail: &str,
) {
    audit.push(agent_core::AuditEntry {
        at: now,
        caller: caller.to_string(),
        method: method.to_string(),
        ok,
        detail: detail.to_string(),
    });
}

/// Newest-first audit lines for Settings/diagnostics.
fn agent_audit_lines(audit: &AgentAudit, limit: usize) -> Vec<String> {
    audit
        .entries()
        .iter()
        .rev()
        .take(limit)
        .map(|entry| {
            let outcome = if entry.ok { "ok" } else { "failed" };
            if entry.detail.is_empty() {
                format!("{} · {} · {outcome}", entry.caller, entry.method)
            } else {
                format!(
                    "{} · {} · {outcome} · {}",
                    entry.caller, entry.method, entry.detail
                )
            }
        })
        .collect()
}

fn agent_encode_cards(cards: &AgentCards) -> String {
    cards.encode()
}

fn agent_decode_cards(text: &str) -> AgentCards {
    match AgentCards::decode(text) {
        Ok(cards) => cards,
        Err(e) => {
            log::error!("rustyhome: agent cards file unreadable ({e}); starting empty");
            AgentCards::default()
        }
    }
}

fn agent_cards_len(cards: &AgentCards) -> usize {
    cards.cards().len()
}

fn agent_cards_remove(cards: &mut AgentCards, id: &str) {
    // User-initiated removal from Settings/home: owner "" may
    // remove any card only if core allows; fall back to the
    // card's own owner (the user is the device owner).
    let owner = cards
        .get(id)
        .map(|card| card.owner.clone())
        .unwrap_or_default();
    let _ = cards.remove(id, &owner);
}

fn agent_card_views(cards: &AgentCards) -> Vec<AgentCardView> {
    cards
        .cards()
        .iter()
        .map(|card| AgentCardView {
            id: card.id.clone(),
            title: card.title.clone(),
            body: card.body.clone(),
            owner: card.owner.clone(),
            components: card
                .components
                .iter()
                .map(|component| match component {
                    agent_core::CardComponent::Heading(text) => {
                        AgentComponentView::Heading(text.clone())
                    }
                    agent_core::CardComponent::Text(text) => AgentComponentView::Text(text.clone()),
                    agent_core::CardComponent::Divider => AgentComponentView::Divider,
                    agent_core::CardComponent::KeyValue { key, value } => {
                        AgentComponentView::KeyValue {
                            key: key.clone(),
                            value: value.clone(),
                        }
                    }
                    agent_core::CardComponent::Progress { label, value } => {
                        AgentComponentView::Progress {
                            label: label.clone(),
                            value: *value as f32,
                        }
                    }
                    agent_core::CardComponent::Checklist { items } => {
                        AgentComponentView::Checklist {
                            items: items.clone(),
                        }
                    }
                    agent_core::CardComponent::Button { label, action } => {
                        AgentComponentView::Button {
                            label: label.clone(),
                            action: match action {
                                agent_core::CardAction::Launch(app) => {
                                    AgentCardActionView::Launch {
                                        package: app.package.clone(),
                                        class: app.class.clone(),
                                        profile: app.profile.0,
                                    }
                                }
                                agent_core::CardAction::OpenDrawer => {
                                    AgentCardActionView::OpenDrawer
                                }
                                agent_core::CardAction::GoHome => AgentCardActionView::GoHome,
                                agent_core::CardAction::OpenSettings => {
                                    AgentCardActionView::OpenSettings
                                }
                                agent_core::CardAction::Dismiss => AgentCardActionView::Dismiss,
                            },
                        }
                    }
                })
                .collect(),
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn agent_apply(
    request: &AgentRequest,
    layout: &mut Layout,
    settings: &mut Settings,
    gestures: &mut GestureConfig,
    cards: &mut AgentCards,
    apps: &[rustyhome_core::model::AppEntry],
    now: i64,
    current_page: usize,
    screen: &str,
    locked_profiles: &[i32],
) -> Result<AgentApplied, String> {
    let outcome = agent_core::apply_agent_request(
        request,
        layout,
        settings,
        gestures,
        cards,
        apps,
        now,
        current_page,
        screen,
        locked_profiles,
    )?;
    Ok(AgentApplied {
        result_json: outcome.result.to_string(),
        effect: outcome.effect.map(|effect| match effect {
            agent_core::AgentEffect::Launch(app) => AgentEffectView::Launch(app),
            agent_core::AgentEffect::OpenDrawer => AgentEffectView::OpenDrawer,
            agent_core::AgentEffect::GoHome => AgentEffectView::GoHome,
            agent_core::AgentEffect::OpenSettings => AgentEffectView::OpenSettings,
            agent_core::AgentEffect::DeleteWidget(id) => AgentEffectView::DeleteWidget(id),
        }),
        mutated: outcome.mutated,
        undo: outcome.undo,
    })
}

/// Minimal base64 decoder for the `agent_request` platform event
/// (standard and URL-safe alphabets, padding optional). The shell
/// has no base64 dependency and the payload is one JSON request.
fn base64_decode(input: &str) -> Result<Vec<u8>, String> {
    fn value(byte: u8) -> Result<Option<u32>, String> {
        match byte {
            b'A'..=b'Z' => Ok(Some((byte - b'A') as u32)),
            b'a'..=b'z' => Ok(Some((byte - b'a' + 26) as u32)),
            b'0'..=b'9' => Ok(Some((byte - b'0' + 52) as u32)),
            b'+' | b'-' => Ok(Some(62)),
            b'/' | b'_' => Ok(Some(63)),
            b'=' => Ok(None),
            _ => Err(format!("invalid base64 byte 0x{byte:02x}")),
        }
    }
    let mut out = Vec::with_capacity(input.len() / 4 * 3 + 3);
    let mut acc: u32 = 0;
    let mut acc_bits: u32 = 0;
    let mut padding = 0usize;
    for &byte in input.as_bytes() {
        match value(byte)? {
            Some(v) => {
                if padding > 0 {
                    return Err("base64 data after padding".into());
                }
                acc = (acc << 6) | v;
                acc_bits += 6;
                if acc_bits >= 8 {
                    acc_bits -= 8;
                    out.push((acc >> acc_bits) as u8);
                }
            }
            None => {
                padding += 1;
                if padding > 2 {
                    return Err("too much base64 padding".into());
                }
            }
        }
    }
    // A lone trailing 6-bit group cannot encode a byte.
    if acc_bits >= 6 {
        return Err("truncated base64".into());
    }
    Ok(out)
}
// ===================== end contract adapter =====================

// No header chrome: Apps/Settings are app icons + gestures (0.4.0
// device feedback). Kept as a named zero so geometry stays explicit.
const HEADER_H: f32 = 0.0;
const DOTS_H: f32 = 48.0; // 48dp page-dot touch targets (audit G7)
const DOCK_H: f32 = 96.0;
/// Reserved height for the agent-cards strip at the top of Home
/// (present only while cards exist). `grid_top` includes it, so
/// grid cells, hit-testing and the native widget overlay all shift
/// together instead of the cards covering the first grid row.
const AGENT_CARDS_H: f32 = 184.0;
const LONG_PRESS_MS: u128 = 450;
/// Second-swipe confirm window for screen creation; equals
/// the status toast lifetime so the hint is visible for
/// exactly as long as it can be confirmed.
const CREATE_SCREEN_HINT_WINDOW: Duration = Duration::from_secs(4);

/// True when a swipe past the last screen confirms creation:
/// a hint was shown and has not yet expired.
fn create_screen_confirm(hint_until: Option<Instant>, now: Instant) -> bool {
    matches!(hint_until, Some(until) if now < until)
}
/// Drawer cell height; also the virtualization cell-row height.
const DRAWER_ROW_H: f32 = 92.0;
/// Apps group header height (48dp touch target, audit G7).
/// Headers and cell rows differ in height, so the row model
/// carries per-row heights into core `apps_window`.
const DRAWER_HEADER_H: f32 = 48.0;
/// Rows rendered above/below the visible drawer window.
const DRAWER_OVERSCAN_ROWS: usize = 2;
/// Dragging within this distance of a screen edge and releasing
/// moves the placement to the previous/next page (`finish_drop`).
const DRAG_EDGE_DROP: f32 = 24.0;
/// Dragging within this (wider) distance shows the edge page-turn
/// affordance, so the drop zone is discoverable before it arms.
const DRAG_EDGE_HINT: f32 = 56.0;

/// Small anchored context-menu popup (owner feedback: long-press
/// menus took the whole screen). App/shortcut/folder-icon, widget
/// and home-options menus render as a compact card next to the
/// long-pressed item over a light scrim; only large lists
/// (folder contents, Apps, Settings, pickers) and decision/input
/// dialogs (agent prompt, alias editor, pin/rebind prompts) keep
/// the full-width sheet. Longer menus scroll inside the popup.
const POPUP_W: f32 = 320.0;
const POPUP_MARGIN: f32 = 12.0;
const POPUP_GAP: f32 = 8.0;
/// Popup height cap as a fraction of the viewport height.
const POPUP_MAX_H_FRAC: f32 = 0.62;
/// Below this much room on both sides of the anchor (a widget
/// spanning most of the screen) the popup centres instead of
/// squeezing into a sliver next to the anchor.
const POPUP_MIN_SIDE_H: f32 = 160.0;

/// On-screen rect of the item a context menu belongs to (grid or
/// dock cell, widget rect, or a finger-sized box around a touch
/// point in the drawer/folder where no cell geometry is known).
#[derive(Clone, Copy, PartialEq, Debug)]
struct AnchorRect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl AnchorRect {
    fn point(pos: (f32, f32)) -> AnchorRect {
        AnchorRect {
            x: pos.0 - 28.0,
            y: pos.1 - 28.0,
            w: 56.0,
            h: 56.0,
        }
    }

    fn contains(&self, pos: (f32, f32)) -> bool {
        pos.0 >= self.x && pos.0 < self.x + self.w && pos.1 >= self.y && pos.1 < self.y + self.h
    }

    fn is_finite(&self) -> bool {
        self.x.is_finite() && self.y.is_finite() && self.w.is_finite() && self.h.is_finite()
    }
}

/// Where a context-menu popup goes. Exactly one of `top` (below
/// the anchor, or centred when there is no usable anchor) and
/// `bottom` (above the anchor) is set: anchoring by the bottom
/// edge lets a short menu hug the icon above it instead of
/// floating at a distance guessed from its estimated height,
/// while `max_h` still clamps it inside the safe area.
#[derive(Clone, Copy, PartialEq, Debug)]
struct PopupPlacement {
    x: f32,
    w: f32,
    max_h: f32,
    top: Option<f32>,
    bottom: Option<f32>,
}

impl PopupPlacement {
    /// Approximate occupied rect (height is the cap, so the real
    /// card may be shorter): used to keep pan-scrolling of the
    /// menu list to pans that start on the popup, not the scrim.
    fn bounds(&self, viewport_h: f32) -> AnchorRect {
        let y = match (self.top, self.bottom) {
            (Some(top), _) => top,
            (None, Some(bottom)) => (viewport_h - bottom - self.max_h).max(0.0),
            (None, None) => 0.0,
        };
        AnchorRect {
            x: self.x,
            y,
            w: self.w,
            h: self.max_h,
        }
    }
}

/// Place a popup of estimated height `estimated_h` near
/// `anchor`, clamped to the viewport safe area (`safe_top` /
/// `safe_bottom` are the system insets). Prefers below the
/// anchor, flips above when below cannot fit the estimate and
/// above has more room, and centres when there is no anchor
/// (screen-reader opening from the drawer/folder) or the anchor
/// leaves no usable room on either side. Pure so the clamp/flip
/// rules are unit-tested.
fn popup_placement(
    anchor: Option<AnchorRect>,
    viewport: (f32, f32),
    safe_top: f32,
    safe_bottom: f32,
    estimated_h: f32,
) -> PopupPlacement {
    let vw = if viewport.0.is_finite() && viewport.0 > 0.0 {
        viewport.0
    } else {
        400.0
    };
    let vh = if viewport.1.is_finite() && viewport.1 > 0.0 {
        viewport.1
    } else {
        800.0
    };
    let safe_top = if safe_top.is_finite() {
        safe_top.max(0.0)
    } else {
        0.0
    };
    let safe_bottom = if safe_bottom.is_finite() {
        safe_bottom.max(0.0)
    } else {
        0.0
    };
    let mut top_limit = safe_top + POPUP_MARGIN;
    let mut bottom_limit = vh - safe_bottom - POPUP_MARGIN;
    if bottom_limit <= top_limit {
        // Degenerate insets/viewport: fall back to plain margins.
        top_limit = POPUP_MARGIN.min(vh / 2.0);
        bottom_limit = (vh - POPUP_MARGIN).max(top_limit);
    }
    let w = POPUP_W.min(vw - 2.0 * POPUP_MARGIN).max(0.0);
    let max_h_cap = (vh * POPUP_MAX_H_FRAC)
        .min(bottom_limit - top_limit)
        .max(0.0);
    let estimated_h = if estimated_h.is_finite() && estimated_h > 0.0 {
        estimated_h.min(max_h_cap)
    } else {
        max_h_cap
    };
    let clamp_x = |center_x: f32| {
        let hi = (vw - POPUP_MARGIN - w).max(POPUP_MARGIN);
        (center_x - w / 2.0).clamp(POPUP_MARGIN, hi)
    };
    let centred = |x: f32| PopupPlacement {
        x,
        w,
        max_h: max_h_cap,
        top: Some(
            ((vh - estimated_h) / 2.0)
                .clamp(top_limit, (bottom_limit - estimated_h).max(top_limit)),
        ),
        bottom: None,
    };
    let Some(anchor) = anchor.filter(|a| a.is_finite()) else {
        return centred(clamp_x(vw / 2.0));
    };
    let x = clamp_x(anchor.x + anchor.w / 2.0);
    let below_top = anchor.y + anchor.h + POPUP_GAP;
    let below_space = bottom_limit - below_top;
    let above_bottom_edge = anchor.y - POPUP_GAP;
    let above_space = above_bottom_edge - top_limit;
    if below_space < POPUP_MIN_SIDE_H && above_space < POPUP_MIN_SIDE_H {
        // Anchor spans most of the screen (large widget): a
        // centred card is more usable than a sliver beside it.
        return centred(x);
    }
    if below_space >= estimated_h || below_space >= above_space {
        PopupPlacement {
            x,
            w,
            max_h: below_space.min(max_h_cap).max(0.0),
            top: Some(below_top.max(top_limit)),
            bottom: None,
        }
    } else {
        PopupPlacement {
            x,
            w,
            max_h: above_space.min(max_h_cap).max(0.0),
            top: None,
            // Distance from the viewport bottom; clamped so the
            // card's bottom edge never enters the bottom inset.
            bottom: Some((vh - above_bottom_edge).max(vh - bottom_limit)),
        }
    }
}

/// Whether a tap on the scrim may dismiss the overlay. The press
/// that opened the overlay (long press, options button, swipe)
/// must not dismiss it again on release: only a tap whose
/// press-down started after the overlay opened counts. A tap
/// with no recorded press-down (screen-reader activation) may
/// dismiss; the Close row and Back remain available regardless.
fn scrim_tap_dismisses(opened_at: Option<Instant>, tap_down_at: Option<Instant>) -> bool {
    match (opened_at, tap_down_at) {
        (Some(opened), Some(down)) => down > opened,
        _ => true,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Screen {
    Home,
    Drawer,
    Settings,
    /// Debug/diagnostics sub-screen, opened only from the
    /// single "Diagnostics" row in Settings; Back returns to
    /// Settings (like Widgets / the icon picker).
    Diagnostics,
    Widgets,
    OverridePicker,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BackupPassMode {
    Export,
    Import,
    AutoBackupNow,
}

#[derive(Clone, Copy)]
enum Source {
    Home(Loc),
    Drawer,
    Folder(FolderId),
}

#[derive(Clone)]
enum PressKind {
    App(AppId, Source),
    Folder(FolderId, Source),
    Shortcut(ShortcutPlacement, Source),
}

// Gesture settings are core types (`rustyhome_core::GestureAction` /
// `GestureConfig`): one definition for the settings UI, the
// shell-local `gestures.txt` (byte-compatible `encode_text` /
// `decode_text`), and the backup envelope's optional `gestures`
// object. Only actions that already exist elsewhere in the shell
// are mappable; no gesture can launch an arbitrary app or reach
// the network. Recents/quick-switch stays a system gesture: a
// third-party launcher cannot own it without an
// AccessibilityService, which rustyhome deliberately lacks.

/// Shell-local preferences with no core `Settings` field:
/// persisted in `shell-prefs.txt` next to the layout file, so
/// they are not part of layout export/import yet. (Gestures used
/// to be shell-local too; they are core-owned and exported now.)
///
/// `reduce_motion` (audit G15): the platform bridge does not expose
/// the system remove-animations / animator-duration-scale value to
/// the shell, so this is an explicit in-app setting, default off
/// (current behaviour). There are no timed animations in the shell
/// today — screen switches and overlays are instant — so the flag
/// gates the only non-essential motion that exists: finger-tracked
/// page-swipe offset and wallpaper parallax between pages. Direct
/// manipulation (drag ghost, scrolling) is never gated. Any future
/// animation/transition must check this flag before animating.
#[derive(Clone, PartialEq, Eq, Debug)]
struct ShellPrefs {
    reduce_motion: bool,
    /// Icon chips on Settings section headers/rows, on by
    /// default (device feedback: friendlier navigation).
    /// Shell-local like `reduce_motion`: not in backup export.
    settings_icons: bool,
    /// Collapsed Apps groups (browse mode only; search ignores
    /// this). Shell-local like the flags above: device UI state,
    /// not layout, so it stays out of backup export — a restore
    /// starts expanded rather than importing another device's
    /// profile ids as group keys.
    collapsed_groups: BTreeSet<AppsGroupKey>,
    /// Apps display mode (alphabetical / usage / install date).
    apps_mode: AppsDisplayMode,
    /// Low-end mode: flat scrims, no popup shadows, no page
    /// slide / wallpaper parallax, smaller icons. Manual toggle
    /// in Settings (Performance); a slow-frame hint can suggest
    /// it, never enables it silently.
    low_end: bool,
    /// Quick-menu pins, in display order: `cmd:<bridge command>`
    /// or `app:<profile>:<package>/<class>` (see `quick_pin_*`).
    /// Shell-local like the flags above.
    quick_pins: Vec<String>,
    /// Gesture slot the quick menu takes over while set (shell
    /// placeholder until core `GestureAction` grows a quick-menu
    /// action; the configured core action for that slot is then
    /// shadowed, which Settings states next to the row).
    quick_gesture: QuickGesture,
    /// Feed (-1 panel) provider package; None = Off (kill
    /// switch). Default is the rustyfeed companion; it is only
    /// bound when installed, and choosing Off unbinds.
    feed_provider: Option<String>,
}

/// Cap on persisted collapsed groups: letters + profiles + home
/// is far below this for any real device; the cap only stops a
/// corrupt/hostile prefs file from growing the set unboundedly.
const MAX_COLLAPSED_GROUPS: usize = 128;

impl Default for ShellPrefs {
    fn default() -> Self {
        ShellPrefs {
            reduce_motion: false,
            settings_icons: true,
            collapsed_groups: BTreeSet::new(),
            apps_mode: AppsDisplayMode::Alphabetical,
            low_end: false,
            quick_pins: default_quick_pins(),
            quick_gesture: QuickGesture::Off,
            feed_provider: Some(platform::DEFAULT_FEED_PACKAGE.to_string()),
        }
    }
}

impl ShellPrefs {
    fn encode(&self) -> String {
        let mut text = format!(
            "reduce_motion={}\nsettings_icons={}\napps_mode={}\nlow_end={}\nquick_gesture={}\nquick_pins_set=1\n",
            if self.reduce_motion { "1" } else { "0" },
            if self.settings_icons { "1" } else { "0" },
            self.apps_mode.id(),
            if self.low_end { "1" } else { "0" },
            self.quick_gesture.id()
        );
        // One line per quick pin, in order. `quick_pins_set=1`
        // above distinguishes "user removed every pin" (no lines)
        // from an old prefs file (defaults apply).
        text.push_str(&format!(
            "feed_provider={}\n",
            self.feed_provider.as_deref().unwrap_or("off")
        ));
        for pin in &self.quick_pins {
            text.push_str(&format!("quick_pin={pin}\n"));
        }
        // One line per collapsed group, in key order. Older
        // builds ignore the unknown key, so downgrading loses
        // only the collapse state.
        for key in &self.collapsed_groups {
            text.push_str(&format!("collapsed_group={}\n", key.id()));
        }
        text
    }

    /// Unknown keys/values are ignored (defaults kept), like
    /// `GestureConfig::decode_text`. Malformed group ids are
    /// dropped by `AppsGroupKey::parse_id`, duplicates collapse
    /// in the set, and the set is capped.
    fn decode(text: &str) -> ShellPrefs {
        let mut prefs = ShellPrefs::default();
        let mut quick_pins_set = false;
        let mut quick_pins: Vec<String> = Vec::new();
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            match key.trim() {
                "reduce_motion" => match value.trim() {
                    "1" | "true" => prefs.reduce_motion = true,
                    "0" | "false" => prefs.reduce_motion = false,
                    _ => {}
                },
                "settings_icons" => match value.trim() {
                    "1" | "true" => prefs.settings_icons = true,
                    "0" | "false" => prefs.settings_icons = false,
                    _ => {}
                },
                "apps_mode" => {
                    if let Some(mode) = AppsDisplayMode::parse_id(value.trim()) {
                        prefs.apps_mode = mode;
                    }
                }
                "collapsed_group" => {
                    let group = AppsGroupKey::parse_id(value.trim())
                        .filter(|_| prefs.collapsed_groups.len() < MAX_COLLAPSED_GROUPS);
                    if let Some(group) = group {
                        prefs.collapsed_groups.insert(group);
                    }
                }
                "low_end" => match value.trim() {
                    "1" | "true" => prefs.low_end = true,
                    "0" | "false" => prefs.low_end = false,
                    _ => {}
                },
                "quick_gesture" => {
                    if let Some(gesture) = QuickGesture::parse_id(value.trim()) {
                        prefs.quick_gesture = gesture;
                    }
                }
                "feed_provider" => {
                    let v = value.trim();
                    prefs.feed_provider = if v == "off" || v.is_empty() {
                        None
                    } else if v.len() <= 128
                        && v.chars()
                            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_')
                    {
                        Some(v.to_string())
                    } else {
                        prefs.feed_provider.clone()
                    };
                }
                "quick_pins_set" => quick_pins_set = value.trim() == "1",
                "quick_pin" => {
                    let pin = value.trim();
                    if valid_quick_pin(pin)
                        && quick_pins.len() < MAX_QUICK_PINS
                        && !quick_pins.iter().any(|p| p == pin)
                    {
                        quick_pins.push(pin.to_string());
                    }
                }
                _ => {}
            }
        }
        if quick_pins_set {
            prefs.quick_pins = quick_pins;
        }
        prefs
    }
}

/// Gesture slot the quick menu can take over (shell-local
/// placeholder: core `GestureAction` has no quick-menu action in
/// this worktree, and this track may not edit core. When the
/// integrator adds one, this enum and the shadowing in
/// `run_gesture_action` go away and the slot's core action simply
/// becomes "Quick menu".)
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum QuickGesture {
    Off,
    SwipeUp,
    SwipeDown,
    DoubleTap,
    LongPress,
}

impl QuickGesture {
    fn id(self) -> &'static str {
        match self {
            QuickGesture::Off => "off",
            QuickGesture::SwipeUp => "swipe-up",
            QuickGesture::SwipeDown => "swipe-down",
            QuickGesture::DoubleTap => "double-tap",
            QuickGesture::LongPress => "long-press",
        }
    }

    fn parse_id(text: &str) -> Option<QuickGesture> {
        [
            QuickGesture::Off,
            QuickGesture::SwipeUp,
            QuickGesture::SwipeDown,
            QuickGesture::DoubleTap,
            QuickGesture::LongPress,
        ]
        .into_iter()
        .find(|g| g.id() == text)
    }

    fn label(self) -> &'static str {
        match self {
            QuickGesture::Off => "Off",
            QuickGesture::SwipeUp => "Swipe up",
            QuickGesture::SwipeDown => "Swipe down",
            QuickGesture::DoubleTap => "Double-tap empty space",
            QuickGesture::LongPress => "Long-press empty space",
        }
    }

    fn next(self) -> QuickGesture {
        match self {
            QuickGesture::Off => QuickGesture::DoubleTap,
            QuickGesture::DoubleTap => QuickGesture::LongPress,
            QuickGesture::LongPress => QuickGesture::SwipeUp,
            QuickGesture::SwipeUp => QuickGesture::SwipeDown,
            QuickGesture::SwipeDown => QuickGesture::Off,
        }
    }
}

/// Cap on quick-menu pins: the overlay is one glanceable grid,
/// and the cap stops a corrupt prefs file growing it unboundedly.
const MAX_QUICK_PINS: usize = 12;

/// Default quick-menu pins: calculator, torch, camera, Settings,
/// search. Command pins dispatch through
/// `Home::dispatch_bridge_command`; nothing is enumerated to
/// render them, so the menu opens instantly.
fn default_quick_pins() -> Vec<String> {
    [
        "cmd:quick_calculator",
        "cmd:quick_torch",
        "cmd:quick_camera",
        "cmd:open_settings_page:main",
        "cmd:open_search",
    ]
    .iter()
    .map(|pin| pin.to_string())
    .collect()
}

/// Pin id for an app: `app:<profile>:<package>/<class>`.
/// Package/class carry no `/`, whitespace or control chars
/// (`AppId::validate`), so the encoding round-trips.
fn app_quick_pin_id(app: &AppId) -> String {
    format!("app:{}:{}/{}", app.profile.0, app.package, app.class)
}

/// The app a pin points at, if it is an app pin with a valid id.
fn quick_pin_app_id(pin: &str) -> Option<AppId> {
    let rest = pin.strip_prefix("app:")?;
    let (profile, component) = rest.split_once(':')?;
    let (package, class) = component.split_once('/')?;
    AppId::new(package, class, ProfileId(profile.parse().ok()?)).ok()
}

/// Whether a persisted pin id is well-formed (known command pin
/// or a valid app pin). Unknown ids drop on decode, like unknown
/// prefs keys: never guess.
fn valid_quick_pin(pin: &str) -> bool {
    if let Some(command) = pin.strip_prefix("cmd:") {
        matches!(
            command,
            "quick_calculator"
                | "quick_torch"
                | "quick_camera"
                | "open_search"
                | "open_settings_page:main"
                | "open_settings_page:diagnostics"
        )
    } else {
        quick_pin_app_id(pin).is_some()
    }
}

/// Label/glyph/colour for a command pin (`None` for app pins,
/// whose label/icon come from the app list).
fn quick_command_pin_meta(pin: &str) -> Option<(&'static str, &'static str, u32)> {
    match pin {
        "cmd:quick_calculator" => Some(("Calculator", "=", 0x0f766e)),
        "cmd:quick_torch" => Some(("Torch", "☀", 0xb45309)),
        "cmd:quick_camera" => Some(("Camera", "◎", 0x1d4ed8)),
        "cmd:open_settings_page:main" => Some(("Settings", "⚙", 0x3f6212)),
        "cmd:open_settings_page:diagnostics" => Some(("Diagnostics", "≡", 0x475569)),
        "cmd:open_search" => Some(("Search", "⌕", 0x7c3aed)),
        _ => None,
    }
}

/// Whether the slow-frame hint should suggest low-end mode:
/// measured frame p95 well past a 60 Hz budget, mode still off.
/// Hint only — enabling is always the user's tap.
fn low_end_hint(frame_p95_ms: f32, low_end: bool) -> bool {
    !low_end && frame_p95_ms > 32.0
}

/// Initial letter for a fallback icon tile: first alphanumeric
/// char, uppercased; `?` when the label has none.
fn fallback_initial(label: &str) -> String {
    label
        .chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_else(|| "?".to_string())
}

/// Deterministic fallback-tile colour from a seed (package +
/// label): same app, same colour, every render — no state, no
/// hashing of anything sensitive, palette entries all carry
/// white text at AA contrast.
fn fallback_tile_color(seed: &str) -> u32 {
    const PALETTE: [u32; 8] = [
        0x1d4ed8, 0x0f766e, 0x15803d, 0xb45309, 0xb91c1c, 0x7c3aed, 0xbe185d, 0x334155,
    ];
    let mut hash: u32 = 0x811c_9dc5;
    for byte in seed.bytes() {
        hash ^= u32::from(byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    PALETTE[(hash % PALETTE.len() as u32) as usize]
}

// ---- Apps search actions (calculator / units / commands) ----
//
// Isolated pure functions: the integrator may swap the local
// calc/unit evaluation for a core module later; the shell only
// needs `search_actions(query) -> Vec<SearchAction>` and the
// bridge command each row dispatches. Early reject keeps normal
// app search at full speed: a query that cannot be a calculation,
// conversion or keyword command returns empty after a few prefix
// checks, and evaluation input is length-capped.

/// One action row above Apps search results.
#[derive(Clone, PartialEq, Debug)]
struct SearchAction {
    label: String,
    detail: String,
    glyph: &'static str,
    color: u32,
    /// Bridge command for `Home::dispatch_bridge_command`, e.g.
    /// `copy_text:42`, `set_timer:300`, `web_search:cats`.
    command: String,
}

/// Action rows for an Apps search query, best first (at most 3).
fn search_actions(query: &str) -> Vec<SearchAction> {
    let q = query.trim();
    if q.is_empty() || q.chars().count() > 80 {
        return Vec::new();
    }
    // Calculation / unit conversion: must start like a number.
    let first = q.chars().next().unwrap_or(' ');
    if first.is_ascii_digit()
        || ((first == '-' || first == '.' || first == '(')
            && q.chars().nth(1).is_some_and(|c| c.is_ascii_digit()))
    {
        if let Some(action) = unit_conversion_action(q) {
            return vec![action];
        }
        if let Some(result) = eval_calculation(q) {
            let text = format_number(result);
            return vec![
                SearchAction {
                    label: format!("= {text}"),
                    detail: "Tap to copy the result".into(),
                    glyph: "=",
                    color: 0x0f766e,
                    command: format!("copy_text:{text}"),
                },
                SearchAction {
                    label: "Open calculator".into(),
                    detail: q.to_string(),
                    glyph: "=",
                    color: 0x0f766e,
                    command: "quick_calculator".into(),
                },
            ];
        }
        return Vec::new();
    }
    // Keyword commands: prefix match only, so ordinary app names
    // never pay for (or trip) these.
    let lower = q.to_lowercase();
    let mut actions = Vec::new();
    if let Some(rest) = keyword_rest(&lower, "timer") {
        let (label, command) = match parse_timer_seconds(rest) {
            Some(seconds) => (
                format!("Set timer for {}", format_duration(seconds)),
                format!("set_timer:{seconds}"),
            ),
            None => ("Set a timer".to_string(), "set_timer".to_string()),
        };
        actions.push(SearchAction {
            label,
            detail: "Opens the clock app".into(),
            glyph: "◷",
            color: 0xb45309,
            command,
        });
    } else if let Some(rest) = keyword_rest(&lower, "alarm") {
        let (label, command) = match parse_alarm_time(rest) {
            Some((h, m)) => (
                format!("Set alarm for {h:02}:{m:02}"),
                format!("set_alarm:{h:02}:{m:02}"),
            ),
            None => ("Set an alarm".to_string(), "set_alarm".to_string()),
        };
        actions.push(SearchAction {
            label,
            detail: "Opens the clock app".into(),
            glyph: "◷",
            color: 0xb45309,
            command,
        });
    } else if let Some(rest) = keyword_rest(&lower, "settings") {
        let page = rest.trim().replace(' ', "-");
        let (label, command) = if page.is_empty() {
            (
                "Open rustyhome Settings".to_string(),
                "open_settings_page:main".to_string(),
            )
        } else {
            (
                format!("Settings: {}", rest.trim()),
                format!("open_settings_page:{page}"),
            )
        };
        actions.push(SearchAction {
            label,
            detail: "rustyhome Settings".into(),
            glyph: "⚙",
            color: 0x3f6212,
            command,
        });
    } else if lower == "diagnostics" {
        actions.push(SearchAction {
            label: "Open Diagnostics".into(),
            detail: "rustyhome Settings".into(),
            glyph: "≡",
            color: 0x475569,
            command: "open_settings_page:diagnostics".into(),
        });
    } else if lower == "torch" || lower == "flashlight" {
        actions.push(SearchAction {
            label: "Torch".into(),
            detail: "Toggle the flashlight".into(),
            glyph: "☀",
            color: 0xb45309,
            command: "quick_torch".into(),
        });
    } else {
        for keyword in ["search", "web", "google"] {
            if let Some(rest) = keyword_rest(&lower, keyword) {
                let term = rest.trim();
                if !term.is_empty() {
                    actions.push(SearchAction {
                        label: format!("Search the web for “{term}”"),
                        detail: "Opens your browser".into(),
                        glyph: "⌕",
                        color: 0x7c3aed,
                        command: format!("web_search:{term}"),
                    });
                }
                break;
            }
        }
    }
    // Core-detected actions shell keywords don't cover:
    // call/message with a number, system settings keywords
    // (wifi, battery, ... incl. Polish). Name targets are not
    // resolved (no contacts access) and produce no row.
    if actions.is_empty() {
        for detected in rustyhome_core::detect_search_actions(q) {
            use rustyhome_core::search_actions::{ContactTarget, SearchAction as CoreAction};
            let row = match detected {
                CoreAction::Call {
                    target: ContactTarget::Number(number),
                } => Some(SearchAction {
                    label: format!("Call {number}"),
                    detail: "Opens the dialer, nothing dialed yet".into(),
                    glyph: "☎",
                    color: 0x15803d,
                    command: format!("dial:{number}"),
                }),
                CoreAction::Message {
                    target: ContactTarget::Number(number),
                } => Some(SearchAction {
                    label: format!("Message {number}"),
                    detail: "Opens messaging, nothing sent yet".into(),
                    glyph: "✉",
                    color: 0x15803d,
                    command: format!("message:{number}"),
                }),
                CoreAction::SettingsPage(page) => {
                    let name = page.as_str();
                    (name != "launcher").then(|| SearchAction {
                        label: format!("System settings: {name}"),
                        detail: "Opens Android Settings".into(),
                        glyph: "⚙",
                        color: 0x3f6212,
                        command: format!("open_settings_page:{name}"),
                    })
                }
                _ => None,
            };
            if let Some(row) = row {
                actions.push(row);
            }
            if actions.len() >= 3 {
                break;
            }
        }
    }
    actions
}

/// `Some(rest)` when `lower` is `keyword` alone or followed by a
/// space; `None` for mere prefixes ("timers" is an app search).
fn keyword_rest<'a>(lower: &'a str, keyword: &str) -> Option<&'a str> {
    let rest = lower.strip_prefix(keyword)?;
    if rest.is_empty() {
        Some(rest)
    } else if let Some(rest) = rest.strip_prefix(' ') {
        Some(rest.trim_start())
    } else {
        None
    }
}

/// Timer duration in seconds from "5", "5m", "90s", "1h30m",
/// "5 min", "2 hours" (bare number = minutes). `None` when the
/// text is not a duration.
fn parse_timer_seconds(rest: &str) -> Option<u64> {
    let rest = rest.trim();
    if rest.is_empty() {
        return None;
    }
    if let Ok(minutes) = rest.parse::<u64>() {
        return (minutes > 0 && minutes <= 7 * 24 * 60).then_some(minutes * 60);
    }
    let mut total: u64 = 0;
    let mut number = String::new();
    let mut chars = rest.chars().peekable();
    let mut any = false;
    while let Some(c) = chars.next() {
        if c.is_ascii_digit() {
            number.push(c);
        } else if c == ' ' && number.is_empty() {
            continue;
        } else {
            // Unit word/letter following the number.
            let mut unit = String::new();
            if c.is_alphabetic() {
                unit.push(c);
                while chars.peek().is_some_and(|n| n.is_alphabetic()) {
                    unit.push(chars.next().unwrap());
                }
            }
            let value: u64 = number.parse().ok()?;
            let factor = match unit.as_str() {
                "s" | "sec" | "secs" | "second" | "seconds" => 1,
                "m" | "min" | "mins" | "minute" | "minutes" => 60,
                "h" | "hr" | "hrs" | "hour" | "hours" => 3600,
                _ => return None,
            };
            total = total.checked_add(value.checked_mul(factor)?)?;
            number.clear();
            any = true;
        }
    }
    if !number.is_empty() || !any || total == 0 || total > 7 * 24 * 3600 {
        return None;
    }
    Some(total)
}

fn format_duration(seconds: u64) -> String {
    let (h, m, s) = (seconds / 3600, (seconds % 3600) / 60, seconds % 60);
    match (h, m, s) {
        (0, 0, s) => format!("{s} seconds"),
        (0, m, 0) => format!("{m} minutes"),
        (h, 0, 0) => format!("{h} hours"),
        (h, m, 0) => format!("{h} h {m} min"),
        (0, m, s) => format!("{m} min {s} s"),
        (h, m, s) => format!("{h} h {m} min {s} s"),
    }
}

/// Alarm time from "7", "7:30", "7am", "7:30 pm" (24 h result).
fn parse_alarm_time(rest: &str) -> Option<(u32, u32)> {
    let rest = rest.trim();
    if rest.is_empty() {
        return None;
    }
    let (rest, pm) = if let Some(r) = rest.strip_suffix("pm") {
        (r.trim(), Some(true))
    } else if let Some(r) = rest.strip_suffix("am") {
        (r.trim(), Some(false))
    } else {
        (rest, None)
    };
    let (h, m) = match rest.split_once(':') {
        Some((h, m)) => (h.trim().parse::<u32>().ok()?, m.trim().parse::<u32>().ok()?),
        None => (rest.parse::<u32>().ok()?, 0),
    };
    if m > 59 {
        return None;
    }
    let h = match pm {
        Some(true) if h < 12 => h + 12,
        Some(false) if h == 12 => 0,
        _ => h,
    };
    (h <= 23).then_some((h, m))
}

/// Evaluate a plain arithmetic query (`+ - * / % ^`, parens,
/// unary minus, `x`/`×`/`÷` as operators, trailing `%` as
/// percent). `None` for anything that is not a complete, finite
/// calculation — including a bare number, which stays an app
/// search. Recursive descent over at most 80 chars.
fn eval_calculation(query: &str) -> Option<f64> {
    let q = query.replace(['×', 'x', 'X'], "*").replace('÷', "/");
    // Charset gate + must contain an operator (a bare number or
    // a phone-number-like string is not a calculation).
    let mut has_operator = false;
    for (i, c) in q.chars().enumerate() {
        match c {
            '0'..='9' | '.' | ',' | ' ' | '(' | ')' => {}
            '+' | '*' | '/' | '%' | '^' => has_operator = true,
            '-' if i > 0 => has_operator = true,
            '-' => {}
            _ => return None,
        }
    }
    if !has_operator {
        return None;
    }
    let chars: Vec<char> = q.chars().filter(|c| *c != ' ').collect();
    let mut parser = CalcParser { chars, pos: 0 };
    let value = parser.expr()?;
    if parser.pos != parser.chars.len() || !value.is_finite() || value.abs() >= 1e15 {
        return None;
    }
    Some(value)
}

struct CalcParser {
    chars: Vec<char>,
    pos: usize,
}

impl CalcParser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn expr(&mut self) -> Option<f64> {
        let mut value = self.term()?;
        while matches!(self.peek(), Some('+' | '-')) {
            let op = self.peek().unwrap();
            self.pos += 1;
            let rhs = self.term()?;
            value = if op == '+' { value + rhs } else { value - rhs };
        }
        Some(value)
    }

    fn term(&mut self) -> Option<f64> {
        let mut value = self.factor()?;
        while matches!(self.peek(), Some('*' | '/' | '%')) {
            // A `%` not followed by an operand was already taken
            // as percent in `factor`; here it is modulo.
            let op = self.peek().unwrap();
            self.pos += 1;
            let rhs = self.factor()?;
            value = match op {
                '*' => value * rhs,
                '/' if rhs != 0.0 => value / rhs,
                '%' if rhs != 0.0 => value % rhs,
                _ => return None,
            };
        }
        Some(value)
    }

    fn factor(&mut self) -> Option<f64> {
        let mut value = self.unary()?;
        if self.peek() == Some('^') {
            self.pos += 1;
            value = value.powf(self.factor()?);
        }
        // Trailing percent: "50%" or "200+10%"-style operand.
        if self.peek() == Some('%')
            && !matches!(
                self.chars.get(self.pos + 1),
                Some(c) if c.is_ascii_digit() || *c == '(' || *c == '.'
            )
        {
            self.pos += 1;
            value /= 100.0;
        }
        Some(value)
    }

    fn unary(&mut self) -> Option<f64> {
        match self.peek() {
            Some('-') => {
                self.pos += 1;
                Some(-self.unary()?)
            }
            Some('+') => {
                self.pos += 1;
                self.unary()
            }
            _ => self.primary(),
        }
    }

    fn primary(&mut self) -> Option<f64> {
        match self.peek()? {
            '(' => {
                self.pos += 1;
                let value = self.expr()?;
                if self.peek() != Some(')') {
                    return None;
                }
                self.pos += 1;
                Some(value)
            }
            c if c.is_ascii_digit() || c == '.' || c == ',' => {
                let start = self.pos;
                let mut seen_dot = false;
                while let Some(c) = self.peek() {
                    if c.is_ascii_digit() {
                        self.pos += 1;
                    } else if (c == '.' || c == ',') && !seen_dot {
                        seen_dot = true;
                        self.pos += 1;
                    } else {
                        break;
                    }
                }
                let text: String = self.chars[start..self.pos]
                    .iter()
                    .collect::<String>()
                    .replace(',', ".");
                text.parse().ok()
            }
            _ => None,
        }
    }
}

/// Compact number for result cards: integers without decimals,
/// otherwise up to 6 decimal places, trailing zeros trimmed.
fn format_number(value: f64) -> String {
    if (value - value.round()).abs() < 1e-9 {
        return format!("{}", value.round() as i64);
    }
    let text = format!("{value:.6}");
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// Unit conversion action for "5 km to mi", "100f to c",
/// "2 kg lb", "5 km" (default counterpart). Length, mass,
/// volume and temperature only — the conversions people type
/// into a launcher.
fn unit_conversion_action(query: &str) -> Option<SearchAction> {
    // (aliases, dimension, factor to base unit, display name)
    const UNITS: &[(&[&str], &str, f64, &str)] = &[
        (&["km"], "length", 1000.0, "km"),
        (&["mi", "mile", "miles"], "length", 1609.344, "mi"),
        (
            &["m", "meter", "meters", "metre", "metres"],
            "length",
            1.0,
            "m",
        ),
        (&["ft", "foot", "feet"], "length", 0.3048, "ft"),
        (&["cm"], "length", 0.01, "cm"),
        (&["in", "inch", "inches"], "length", 0.0254, "in"),
        (&["mm"], "length", 0.001, "mm"),
        (&["kg"], "mass", 1000.0, "kg"),
        (&["lb", "lbs", "pound", "pounds"], "mass", 453.59237, "lb"),
        (&["g", "gram", "grams"], "mass", 1.0, "g"),
        (&["oz", "ounce", "ounces"], "mass", 28.349523125, "oz"),
        (
            &["l", "liter", "liters", "litre", "litres"],
            "volume",
            1000.0,
            "l",
        ),
        (&["gal", "gallon", "gallons"], "volume", 3785.411784, "gal"),
        (&["ml"], "volume", 1.0, "ml"),
        (&["c", "celsius"], "temp", 1.0, "°C"),
        (&["f", "fahrenheit"], "temp", 1.0, "°F"),
    ];
    let find = |name: &str| {
        UNITS
            .iter()
            .find(|(aliases, _, _, _)| aliases.contains(&name))
            .map(|(_, dim, factor, display)| (*dim, *factor, *display))
    };
    let lower = query.to_lowercase().replace('°', "");
    let tokens: Vec<&str> = lower.split_whitespace().collect();
    // Split a leading "5km" into number + unit.
    let (value, from_name, rest): (f64, &str, &[&str]) = {
        let first = tokens.first()?;
        let split = first
            .find(|c: char| c.is_alphabetic())
            .unwrap_or(first.len());
        let (number, unit) = first.split_at(split);
        let value: f64 = number.replace(',', ".").parse().ok()?;
        if unit.is_empty() {
            (value, *tokens.get(1)?, &tokens[2..])
        } else {
            (value, unit, &tokens[1..])
        }
    };
    let (from_dim, from_factor, from_display) = find(from_name)?;
    let to_name = match rest {
        [] => match from_display {
            "km" => "mi",
            "mi" => "km",
            "m" => "ft",
            "ft" => "m",
            "cm" => "in",
            "in" => "cm",
            "mm" => "in",
            "kg" => "lb",
            "lb" => "kg",
            "g" => "oz",
            "oz" => "g",
            "l" => "gal",
            "gal" => "l",
            "ml" => "l",
            "°C" => "f",
            _ => "c",
        },
        ["to", to] | ["in", to] | [to] => to,
        _ => return None,
    };
    let (to_dim, to_factor, to_display) = find(to_name)?;
    if from_dim != to_dim || from_display == to_display {
        return None;
    }
    let converted = if from_dim == "temp" {
        if from_display == "°C" {
            value * 9.0 / 5.0 + 32.0
        } else {
            (value - 32.0) * 5.0 / 9.0
        }
    } else {
        value * from_factor / to_factor
    };
    if !converted.is_finite() {
        return None;
    }
    let text = format_number(converted);
    Some(SearchAction {
        label: format!(
            "{} {from_display} = {text} {to_display}",
            format_number(value)
        ),
        detail: "Tap to copy the result".into(),
        glyph: "⇄",
        color: 0x1d4ed8,
        command: format!("copy_text:{text}"),
    })
}

/// One modal overlay layer. Several can be open in state at once
/// (e.g. a long-press menu over an open folder, or the alias editor
/// opened from that menu), but only the topmost may render: anything
/// underneath — body screen or a lower overlay — must not be
/// traversable by TalkBack or painted over the scrim (audit G6).
/// Priority matches `Home::back` dismissal order, so Back always
/// closes the layer the user can actually see/hear. Closing the
/// topmost layer reveals the one beneath (menu -> folder), which is
/// the existing state behaviour.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ModalLayer {
    /// Agent approval prompt: topmost of all — a capability
    /// decision must never hide under another overlay, and Back
    /// denies it (see `Home::back`).
    AgentPrompt,
    /// Quick-access menu: a fast popup grid of pinned commands /
    /// apps. Opening it closes menu/home-options/folder state,
    /// so it never stacks over them in practice.
    QuickMenu,
    HomeOptions,
    AliasEditor,
    RebindPrompt,
    PinPrompt,
    WidgetMenu,
    Menu,
    Folder,
}

/// Which overlays are open in state. `folder` must already exclude
/// a stale folder id (deleted while open) — see `Render::render`.
#[derive(Clone, Copy, Default)]
struct ModalFlags {
    agent_prompt: bool,
    quick_menu: bool,
    home_options: bool,
    alias_editor: bool,
    rebind_prompt: bool,
    pin_prompt: bool,
    widget_menu: bool,
    menu: bool,
    folder: bool,
}

/// What one Back press does: close exactly the topmost layer,
/// mirroring `topmost_modal` priority, then the screen stack
/// (Apps/Settings -> Home, Widgets/Icon-picker -> Settings).
/// At the home root Back is a no-op — a launcher must never
/// finish/close on Back (0.6.0 device report). Pure so the
/// layer stack is unit-tested; `Home::handle_back` applies it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum BackAction {
    DenyAgentPrompt,
    CloseQuickMenu,
    CloseHomeOptions,
    CancelWidgetEditor,
    CancelDrag,
    CloseAliasEditor,
    DeferRebindPrompt,
    DeclinePinPrompt,
    CloseWidgetMenu,
    CloseMenu,
    CancelFolderRename,
    CloseFolder,
    GoHome,
    GoSettings,
    Noop,
}

/// Layer state `back_decision` reads. `rebind_prompt` must
/// already exclude an empty queue (as in `ModalFlags`).
#[derive(Clone, Copy, Default)]
struct BackState {
    agent_pending: bool,
    quick_menu: bool,
    home_options: bool,
    widget_editor: bool,
    drag: bool,
    alias_editor: bool,
    rebind_prompt: bool,
    pin_prompt: bool,
    widget_menu: bool,
    menu: bool,
    rename_folder: bool,
    open_folder: bool,
    screen: Option<Screen>,
}

fn back_decision(state: BackState) -> BackAction {
    if state.agent_pending {
        BackAction::DenyAgentPrompt
    } else if state.quick_menu {
        BackAction::CloseQuickMenu
    } else if state.home_options {
        BackAction::CloseHomeOptions
    } else if state.widget_editor {
        BackAction::CancelWidgetEditor
    } else if state.drag {
        BackAction::CancelDrag
    } else if state.alias_editor {
        BackAction::CloseAliasEditor
    } else if state.rebind_prompt {
        BackAction::DeferRebindPrompt
    } else if state.pin_prompt {
        BackAction::DeclinePinPrompt
    } else if state.widget_menu {
        BackAction::CloseWidgetMenu
    } else if state.menu {
        BackAction::CloseMenu
    } else if state.rename_folder {
        BackAction::CancelFolderRename
    } else if state.open_folder {
        BackAction::CloseFolder
    } else {
        match state.screen {
            Some(Screen::Drawer) | Some(Screen::Settings) => BackAction::GoHome,
            Some(Screen::Diagnostics) | Some(Screen::Widgets) | Some(Screen::OverridePicker) => {
                BackAction::GoSettings
            }
            Some(Screen::Home) | None => BackAction::Noop,
        }
    }
}

fn topmost_modal(flags: ModalFlags) -> Option<ModalLayer> {
    if flags.agent_prompt {
        Some(ModalLayer::AgentPrompt)
    } else if flags.quick_menu {
        Some(ModalLayer::QuickMenu)
    } else if flags.home_options {
        Some(ModalLayer::HomeOptions)
    } else if flags.alias_editor {
        Some(ModalLayer::AliasEditor)
    } else if flags.rebind_prompt {
        Some(ModalLayer::RebindPrompt)
    } else if flags.pin_prompt {
        Some(ModalLayer::PinPrompt)
    } else if flags.widget_menu {
        Some(ModalLayer::WidgetMenu)
    } else if flags.menu {
        Some(ModalLayer::Menu)
    } else if flags.folder {
        Some(ModalLayer::Folder)
    } else {
        None
    }
}

/// Layers that render as a small anchored popup instead of a
/// full-width sheet (see `POPUP_W`). Everything else — folder
/// contents, decision/input dialogs — keeps the sheet.
fn is_popup_layer(layer: ModalLayer) -> bool {
    matches!(
        layer,
        ModalLayer::Menu | ModalLayer::WidgetMenu | ModalLayer::HomeOptions | ModalLayer::QuickMenu
    )
}

/// Apps/Search section summary heading: result count plus, while
/// searching, the per-section breakdown (apps / shortcuts /
/// folders) so the mixed ranked list has a spoken structure
/// without reordering hits into sections. Zero sections are
/// omitted; an empty result set says so plainly.
fn drawer_section_summary(
    searching: bool,
    apps: usize,
    shortcuts: usize,
    folders: usize,
    groups: usize,
    paused_note: &str,
) -> String {
    let total = apps + shortcuts + folders;
    if !searching {
        // Browse is grouped (on-home / letters / profiles);
        // name the group count and the collapse affordance,
        // since headers are the only new chrome. Kept to one
        // line: the drawer's view-height estimate assumes the
        // summary does not wrap. Search below stays flat, so it
        // never mentions groups.
        if groups > 1 {
            return format!(
                "{total} apps in {groups} groups · tap a group to collapse{paused_note}"
            );
        }
        return format!("{total} apps · long-press for options{paused_note}");
    }
    if total == 0 {
        return format!("No results{paused_note}");
    }
    let mut sections = Vec::new();
    for (count, singular, plural) in [
        (apps, "app", "apps"),
        (shortcuts, "shortcut", "shortcuts"),
        (folders, "folder", "folders"),
    ] {
        if count > 0 {
            sections.push(format!(
                "{count} {}",
                if count == 1 { singular } else { plural }
            ));
        }
    }
    format!(
        "{total} result{} · {}{paused_note}",
        if total == 1 { "" } else { "s" },
        sections.join(", ")
    )
}

/// Filter match for picker/settings lists, normalized exactly
/// like Apps search (core `normalize`: case/diacritic folding,
/// punctuation to spaces). Every query token must appear in the
/// joined haystacks; an empty query matches everything.
fn filter_matches(query: &str, haystacks: &[&str]) -> bool {
    let query = rustyhome_core::normalize(query);
    if query.is_empty() {
        return true;
    }
    let haystack = rustyhome_core::normalize(&haystacks.join(" "));
    query
        .split_whitespace()
        .all(|token| haystack.contains(token))
}

/// What a touch pan (GPUI `ScrollEvent` stream) should do once it
/// crosses a threshold. Pure so the thresholds are unit-tested;
/// `on_pan_scroll` supplies screen/modal gating around this.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum PanAction {
    Gesture(GestureAction),
    NextPage,
    PreviousPage,
    CloseDrawer,
}

const PAN_VERTICAL_PX: f32 = 64.0;
const PAN_PAGE_PX: f32 = 48.0;
const PAN_DRAWER_CLOSE_PX: f32 = 96.0;

/// Decide a pan's action from its accumulated delta. The GPUI
/// recognizer axis-locks pans, so one component is ~0; dominance
/// checks keep diagonal mouse-wheel-ish input honest anyway. No
/// duration gate: a slow deliberate swipe is still a swipe (icon
/// drag requires a claimed long press first, which suppresses the
/// pan entirely), and the old 700ms gate is part of why swipes
/// felt dead even where delivery worked.
/// While the -1 feed panel is open it owns touches; any pan
/// that still reaches the launcher (provider window behind /
/// not touchable) must not fire home gestures (shade, Apps,
/// page turn) underneath it. Only a clearly horizontal
/// leftward swipe closes the feed.
fn feed_open_pan_closes(dx: f32, dy: f32) -> bool {
    dx < -64.0 && dx.abs() > dy.abs() * 1.5
}

/// Whether the cached provider list must be re-queried before
/// trusting it for `selected`: never loaded yet, or the selected
/// package is absent from a non-empty stale list (0.12.1 bug: a
/// provider installed after an earlier refresh stayed invisible
/// until the user tapped Refresh, and Settings claimed
/// "not installed" from the empty initial list).
fn feed_needs_provider_refresh(
    loaded: bool,
    providers: &[platform::FeedProvider],
    selected: &str,
) -> bool {
    !loaded || !providers.iter().any(|p| p.package == selected)
}

/// What an open request (swipe past threshold, or Settings
/// "Open feed") should do given the binding state. Binding is
/// async: `bindService` returns long before
/// `onServiceConnected`, so an open issued in between must queue
/// and fire on `feed_connected` instead of being dropped
/// (0.12.1: the first swipe after start/update did nothing).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FeedOpenAction {
    OpenNow,
    QueueUntilConnected,
    Unavailable,
}

fn feed_open_action(selected: bool, bound: bool, connected: bool) -> FeedOpenAction {
    if !selected {
        FeedOpenAction::Unavailable
    } else if bound && connected {
        FeedOpenAction::OpenNow
    } else {
        FeedOpenAction::QueueUntilConnected
    }
}

/// Human reason for a provider failure event, shown in the
/// status toast, Settings and diagnostics instead of failing
/// silently (0.12.1 swallowed died/disconnected/null-binding).
/// `detail` is the event's second token: a reason for
/// `feed_failed`, the package for died/disconnected.
fn feed_failure_reason(kind: &str, detail: Option<&str>) -> String {
    match (kind, detail) {
        ("feed_failed", Some("null_binding")) => {
            "provider returned no binder (null binding); its overlay service did not start"
                .to_string()
        }
        ("feed_failed", Some("connect")) => "connecting to the provider failed".to_string(),
        ("feed_failed", Some("attach")) => {
            "provider connected but window attach failed".to_string()
        }
        ("feed_failed", Some("reattach")) => {
            "provider window re-attach failed (stale window token)".to_string()
        }
        ("feed_failed", Some("connect_timeout")) => "provider did not connect in time".to_string(),
        ("feed_failed", Some(other)) => format!("provider failed ({other})"),
        ("feed_failed", None) => "provider failed".to_string(),
        ("feed_died", _) => "provider process died".to_string(),
        ("feed_disconnected", _) => "provider disconnected".to_string(),
        _ => "provider unavailable".to_string(),
    }
}

/// Machine stage for a provider failure event, shown verbatim
/// in Settings/diagnostics ("last failure stage: null_binding")
/// so a device report names exactly where the panel path broke
/// (0.12.3: rustyfeed's .so failed to load, bind died at
/// null_binding, and nothing said so).
fn feed_failure_stage(kind: &str, detail: Option<&str>) -> String {
    match (kind, detail) {
        ("feed_failed", Some(stage)) => stage.to_string(),
        ("feed_failed", None) => "provider_failed".to_string(),
        ("feed_died", _) => "provider_died".to_string(),
        ("feed_disconnected", _) => "disconnected".to_string(),
        _ => "unavailable".to_string(),
    }
}

/// How long a queued open waits for `onServiceConnected`
/// before degrading visibly (hint / fallback activity) instead
/// of "connecting…" forever. Generous for a cold provider
/// process, short enough that the user is not left guessing.
const FEED_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

fn feed_connect_timed_out(bind_elapsed: Option<Duration>) -> bool {
    bind_elapsed.is_some_and(|elapsed| elapsed >= FEED_CONNECT_TIMEOUT)
}

/// What a panel-path failure should degrade to. An explicit
/// "Open feed now" tap that was waiting on the panel opens the
/// provider's own activity directly; a swipe/open panel failure
/// offers it in the hint panel; a background failure (eager
/// bind/resume, nobody waiting) only records status. Nothing
/// degrades to an app that is not installed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FeedFallback {
    OpenApp,
    OfferHint,
    StatusOnly,
}

fn feed_fallback_decision(
    explicit_pending: bool,
    user_waiting: bool,
    provider_installed: bool,
) -> FeedFallback {
    if !provider_installed {
        // Hint panel explains install / pick another provider.
        if user_waiting {
            FeedFallback::OfferHint
        } else {
            FeedFallback::StatusOnly
        }
    } else if explicit_pending {
        FeedFallback::OpenApp
    } else if user_waiting {
        FeedFallback::OfferHint
    } else {
        FeedFallback::StatusOnly
    }
}

/// Canonical `overlayStatusChanged` semantics: bit 0 means
/// the overlay is attached/present — NOT that the panel is
/// open. (rustyfeed historically sent 1=open / 0=closed
/// transitions; treating status 1 as "open" poisoned the
/// first swipe: feed_open stuck true, queued open cancelled,
/// home gestures blocked under a closed panel.) Open/closed
/// is derived from scroll progress endpoints and our own
/// open/close calls, which is correct under both semantics:
/// status 1 only marks presence, status 0 (detached, or
/// rustyfeed's fully-closed) means not open either way, and
/// neither touches a queued open.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FeedStatusEffect {
    Present,
    Absent,
}

fn feed_status_effect(status: i32) -> FeedStatusEffect {
    if status & 1 != 0 {
        FeedStatusEffect::Present
    } else {
        FeedStatusEffect::Absent
    }
}

/// Open/closed transition from `overlayScrollChanged`
/// progress endpoints. Intermediate progress changes nothing
/// (the panel owns input while animating). A progress-0
/// report only closes after the panel was actually up
/// (previous progress > 0.5), so the attach-time progress-0
/// report cannot cancel an open that was just requested.
fn feed_open_from_progress(previous: f32, progress: f32) -> Option<bool> {
    if progress >= 0.99 {
        Some(true)
    } else if progress <= 0.01 && previous > 0.5 {
        Some(false)
    } else {
        None
    }
}

/// One accurate status line for Settings -> Feed and
/// diagnostics: selected / installed / bound / connected, plus
/// the last error when there is one. Never claims
/// "not installed" before the provider list has been loaded.
#[allow(clippy::too_many_arguments)]
fn feed_status_line(
    selected: Option<&str>,
    providers_loaded: bool,
    providers: &[platform::FeedProvider],
    bound_package: &str,
    connected: bool,
    pending_open: bool,
    last_error: Option<&str>,
    last_failure_stage: Option<&str>,
) -> String {
    let Some(package) = selected else {
        return "Feed status: Off (no provider selected; swipe right does nothing)".to_string();
    };
    let mut line = if !providers_loaded {
        format!("Feed status: {package} selected; checking installed providers\u{2026}")
    } else if !providers.iter().any(|p| p.package == package) {
        format!(
            "Feed status: {package} selected but not installed (no WINDOW_OVERLAY provider found)"
        )
    } else if bound_package == package && connected {
        format!("Feed status: {package} installed, selected and connected")
    } else if bound_package == package {
        format!(
            "Feed status: {package} installed and selected; binding\u{2026} (waiting for the provider to connect)"
        )
    } else {
        format!("Feed status: {package} installed and selected; not bound yet")
    };
    if pending_open {
        line.push_str("; open queued until connected");
    }
    if let Some(error) = last_error {
        line.push_str(&format!("; last error: {error}"));
    }
    if let Some(stage) = last_failure_stage {
        line.push_str(&format!("; last failure stage: {stage}"));
    }
    line
}

fn pan_decision(
    on_home: bool,
    on_drawer: bool,
    drawer_at_top: bool,
    dx: f32,
    dy: f32,
    drawer_overscroll_dy: f32,
    swipe_up: GestureAction,
    swipe_down: GestureAction,
) -> Option<PanAction> {
    if on_drawer {
        // Pull-down-close is an overscroll gesture, not a scroll:
        // the list must have been at the top when the pan started
        // and the finger must travel past the top (offset clamped
        // at 0) by the threshold. A pan that scrolled the list
        // back to the top first never closes, however far it
        // travels in total.
        if drawer_at_top
            && drawer_overscroll_dy > PAN_DRAWER_CLOSE_PX
            && drawer_overscroll_dy > dx.abs()
        {
            return Some(PanAction::CloseDrawer);
        }
        return None;
    }
    if !on_home {
        return None;
    }
    if dy.abs() > PAN_VERTICAL_PX && dy.abs() > dx.abs() {
        let action = if dy < 0.0 { swipe_up } else { swipe_down };
        if action != GestureAction::None {
            return Some(PanAction::Gesture(action));
        }
        return None;
    }
    if dx.abs() > PAN_PAGE_PX && dx.abs() > dy.abs() {
        return Some(if dx < 0.0 {
            PanAction::NextPage
        } else {
            PanAction::PreviousPage
        });
    }
    None
}

/// Which scrollable list a touch pan drives manually. The root
/// pan handler drives the visible list itself, absolutely from
/// the pan-start offset, so a container that does also consume
/// the event cannot double-apply it.
///
/// Apps (Drawer) does not use a GPUI overflow container at all:
/// its offset is shell-owned (`Home::drawer_offset`) and the
/// virtualized window is shifted manually in `render_drawer`.
/// Root cause of the recurring "apps menu is not scrolling"
/// (0.6.0-0.8.0): the drawer grid was `overflow_y_scroll` with
/// empty virtualization spacer divs as flex-column children.
/// Flex items default to `flex_shrink: 1`, so the spacers (and
/// only the spacers — rows have min-content height) shrank to
/// zero to fit the grid bounds; GPUI's measured content height
/// collapsed to roughly one window, its `scroll_max` to ~200px,
/// and `clamp_scroll_position` reset the pan-driven offset
/// toward 0 on every prepaint. The pan handler, sign, clamp and
/// window maths were all correct; the layout ate the offset.
/// Verified against taffy 0.16 (GPUI's layout engine): spacer
/// 8000px + 11 rows in an 800px grid => spacer 0, content
/// 1012px, scroll_max 212px; with shrink-0, content 9012px.
/// Other lists keep GPUI containers (their children have real
/// min-content, so no collapse) plus the same root driving.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ListKind {
    Drawer,
    Settings,
    Widgets,
    Override,
    Menu,
    AgentCards,
}

impl ListKind {
    fn label(self) -> &'static str {
        match self {
            ListKind::Drawer => "drawer",
            ListKind::Settings => "settings",
            ListKind::Widgets => "widgets",
            ListKind::Override => "icon-picker",
            ListKind::Menu => "menu",
            ListKind::AgentCards => "agent-cards",
        }
    }
}

/// Most-negative list offset (fully scrolled) from the stored
/// content/view heights and GPUI's own `max_offset` magnitude,
/// whichever range is larger. GPUI additionally clamps the
/// offset to its measured scroll max every frame, so an
/// over-estimate here cannot overscroll the painted content.
fn scroll_min_offset(content_h: f32, view_h: f32, max_offset_y: f32) -> f32 {
    -((content_h - view_h).max(max_offset_y).max(0.0))
}

/// Absolute list offset for a pan: start offset plus total finger
/// travel (finger up, dy < 0, scrolls down: offset decreases),
/// clamped to `[min_offset, 0]`.
fn list_scroll_offset(start_offset: f32, total_dy: f32, min_offset: f32) -> f32 {
    (start_offset + total_dy).clamp(min_offset.min(0.0), 0.0)
}

/// Finger travel past the top of the list (the part the clamp
/// absorbed), for the drawer pull-down-close decision.
fn list_overscroll_dy(start_offset: f32, total_dy: f32) -> f32 {
    (total_dy + start_offset).max(0.0)
}

/// Why an Apps pan did not move the list, for diagnostics.
/// `blocked` is the pan-start gate (modal/drag/editor); a pan
/// that reached the list but was horizontal-dominant is the
/// other silent no-op worth naming on device.
fn apps_pan_block_reason(
    blocked: Option<&'static str>,
    drove_drawer: bool,
    dx: f32,
    dy: f32,
) -> &'static str {
    if let Some(reason) = blocked {
        return reason;
    }
    if !drove_drawer {
        return "no list under pan (modal/menu/drag state)";
    }
    if dx.abs() > dy.abs() {
        return "horizontal-dominant pan in Apps";
    }
    "none (list driven)"
}

/// Why a finished pan fired nothing, for the diagnostics ring.
fn pan_no_fire_reason(
    on_home: bool,
    on_drawer: bool,
    drawer_at_top: bool,
    dx: f32,
    dy: f32,
    swipe_up: GestureAction,
    swipe_down: GestureAction,
) -> &'static str {
    if on_drawer {
        return if !drawer_at_top {
            "drawer list not at top (list scroll)"
        } else if dy <= 0.0 {
            "drawer pan not downward"
        } else {
            "below drawer-close threshold"
        };
    }
    if !on_home {
        return "not on home screen (list scroll)";
    }
    if dy.abs() > PAN_VERTICAL_PX && dy.abs() > dx.abs() {
        let action = if dy < 0.0 { swipe_up } else { swipe_down };
        if action == GestureAction::None {
            return "gesture action set to Nothing in Settings";
        }
    }
    "below swipe threshold"
}

/// Stable identity for a press target, so the many per-cell
/// long-press listeners can tell whether a Moved/Ended phase is
/// theirs. Also used in diagnostics lines.
fn press_kind_key(kind: &PressKind) -> String {
    let source = match kind {
        PressKind::App(_, source)
        | PressKind::Folder(_, source)
        | PressKind::Shortcut(_, source) => match source {
            Source::Home(Loc::Home { page, col, row }) => format!("home p{page} c{col} r{row}"),
            Source::Home(Loc::Dock { slot }) => format!("dock {slot}"),
            Source::Drawer => "drawer".to_string(),
            Source::Folder(id) => format!("folder {}", id.0),
        },
    };
    match kind {
        PressKind::App(app, _) => format!("app {} ({source})", app.component()),
        PressKind::Folder(id, _) => format!("folder {} ({source})", id.0),
        PressKind::Shortcut(sc, _) => {
            format!(
                "shortcut {}:{} ({source})",
                sc.app.component(),
                sc.shortcut_id
            )
        }
    }
}

/// Append to the diagnostics ring, dropping the oldest entries.
/// Local display only: never logged, exported, or persisted.
fn push_diag_ring(ring: &mut VecDeque<String>, line: String, cap: usize) {
    ring.push_back(line);
    while ring.len() > cap {
        ring.pop_front();
    }
}

/// Drag edge page-turn affordance state for a drag position.
/// `armed` means releasing now performs the edge drop
/// (`DRAG_EDGE_DROP`, matching `finish_drop`); inside the wider
/// hint zone the label tells the user to keep dragging. `None`
/// outside the hint zone (or with a degenerate viewport).
#[derive(Clone, PartialEq, Eq, Debug)]
struct DragEdge {
    /// True for the left (previous page) edge.
    left: bool,
    armed: bool,
    label: String,
}

fn drag_edge(x: f32, viewport_w: f32, page: usize, pages: usize) -> Option<DragEdge> {
    if !x.is_finite() || viewport_w <= 2.0 * DRAG_EDGE_HINT || pages == 0 {
        return None;
    }
    let page = page.min(pages - 1);
    if x < DRAG_EDGE_HINT {
        let armed = x < DRAG_EDGE_DROP;
        let label = if page == 0 {
            "Already on the first page".to_string()
        } else if armed {
            format!("Release for page {} of {pages}", page)
        } else {
            format!("Keep dragging to the edge for page {} of {pages}", page)
        };
        Some(DragEdge {
            left: true,
            armed,
            label,
        })
    } else if x > viewport_w - DRAG_EDGE_HINT {
        let armed = x > viewport_w - DRAG_EDGE_DROP;
        let label = if page + 1 < pages {
            if armed {
                format!("Release for page {} of {pages}", page + 2)
            } else {
                format!("Keep dragging to the edge for page {} of {pages}", page + 2)
            }
        } else if armed {
            "Release to add a new page".to_string()
        } else {
            "Keep dragging to the edge to add a new page".to_string()
        };
        Some(DragEdge {
            left: false,
            armed,
            label,
        })
    } else {
        None
    }
}

/// Apps that count as "on home screen" for the first Apps
/// group: direct placements on a home page or the dock, plus
/// items of folders that are themselves placed. Shortcut
/// placements do not count (the shortcut is on home, its owning
/// app is not), and neither do items of an unplaced folder.
/// Pure so the membership rule is unit-tested.
fn home_app_ids(layout: &Layout) -> HashSet<AppId> {
    let mut apps = HashSet::new();
    let mut placed_folders: Vec<FolderId> = Vec::new();
    let collect =
        |placement: &Placement, apps: &mut HashSet<AppId>, placed_folders: &mut Vec<FolderId>| {
            match placement {
                Placement::App(app) => {
                    apps.insert(app.clone());
                }
                Placement::Folder(id) => placed_folders.push(*id),
                Placement::Shortcut(_) => {}
            }
        };
    for page in &layout.pages {
        for placement in page.cells.values() {
            collect(placement, &mut apps, &mut placed_folders);
        }
    }
    for placement in layout.dock.iter().flatten() {
        collect(placement, &mut apps, &mut placed_folders);
    }
    for id in placed_folders {
        if let Some(folder) = layout.folders.get(&id) {
            apps.extend(folder.items.iter().cloned());
        }
    }
    apps
}

/// Group title for one app's profile: `None` for the primary
/// (personal) profile, which groups by letter; `Some(title)`
/// for every other profile, which gets its own group. The
/// profile list decides which profile is primary when it is
/// available; without it, `ProfileId::PERSONAL` is personal and
/// the enumeration's managed/private flags name the rest.
/// `fallback_label` is `Home::profile_label` for the profile.
fn apps_profile_title(
    profile: ProfileId,
    is_primary: Option<bool>,
    managed: bool,
    private: bool,
    fallback_label: String,
) -> Option<String> {
    let personal = match is_primary {
        Some(primary) => primary,
        None => profile == ProfileId::PERSONAL,
    };
    if personal {
        return None;
    }
    if private {
        return Some("Private Space".to_string());
    }
    if managed {
        return Some("Work profile".to_string());
    }
    Some(fallback_label)
}

/// Clamp the system font scale before applying it as GPUI rem size.
/// The full Android range (up to ~2.0) would break fixed-height
/// cells/menus, so this is a deliberate partial G12: text scales,
/// layout geometry does not. Non-finite/non-positive means 1.0.
fn clamped_font_scale(font_scale: f32) -> f32 {
    if font_scale.is_finite() && font_scale > 0.0 {
        font_scale.clamp(0.85, 1.5)
    } else {
        1.0
    }
}

/// Snap a native widget-editor rect (dp, as synced to the overlay:
/// `x = 16 + col*cell_w + 4`, `w = span_cols*cell_w - 8`) to grid
/// cells. Returns `(col, row, span_cols, span_rows)`, always inside
/// the grid; overlap with placements/other widgets is the caller's
/// validation (layout clone + `validate`).
fn snap_widget_rect(
    grid: GridSpec,
    cell_w: f32,
    cell_h: f32,
    grid_top: f32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
) -> (u8, u8, u8, u8) {
    let col = (((x - 20.0) / cell_w.max(1.0)).round() as i32)
        .clamp(0, grid.cols.saturating_sub(1) as i32) as u8;
    let row = (((y - grid_top - 4.0) / cell_h.max(1.0)).round() as i32)
        .clamp(0, grid.rows.saturating_sub(1) as i32) as u8;
    let span_cols =
        (((w + 8.0) / cell_w.max(1.0)).round() as i32).clamp(1, (grid.cols - col) as i32) as u8;
    let span_rows =
        (((h + 8.0) / cell_h.max(1.0)).round() as i32).clamp(1, (grid.rows - row) as i32) as u8;
    (col, row, span_cols, span_rows)
}

/// Parse the alias editor's comma-separated text into alias strings
/// (validation/cleaning happens in `AliasStore::set_aliases`).
fn parse_alias_text(text: &str) -> Vec<String> {
    text.split(',')
        .map(|a| a.trim().to_string())
        .filter(|a| !a.is_empty())
        .collect()
}

/// ZIP backup entries: a small manifest plus the v3 export envelope
/// as `layout.json` (layout + settings + aliases + widget specs).
/// The manifest carries counts only — never profile ids or package
/// names of excluded items.
fn backup_zip_entries(
    bundle_text: &str,
    exported_at_unix: i64,
    excluded_items: usize,
) -> Vec<(String, Vec<u8>)> {
    let manifest = format!(
        "{{\"format\":\"rustyhome-backup-zip\",\"version\":1,\"exported_at_unix\":{exported_at_unix},\"entries\":[\"manifest.json\",\"layout.json\"],\"excluded_items\":{excluded_items}}}\n"
    );
    vec![
        ("manifest.json".to_string(), manifest.into_bytes()),
        ("layout.json".to_string(), bundle_text.as_bytes().to_vec()),
    ]
}

/// Extract the export-envelope text from validated ZIP entries.
/// Only the two known entries are accepted; a present manifest must
/// be ours, version 1. Anything else refuses the whole import.
fn layout_text_from_backup_entries(entries: &[(String, Vec<u8>)]) -> Result<String, String> {
    let mut layout: Option<String> = None;
    for (name, content) in entries {
        if !rustyhome_core::is_safe_bundle_entry_name(name) {
            return Err(format!("unsafe backup entry {name:?}"));
        }
        match name.as_str() {
            "manifest.json" => {
                let text = std::str::from_utf8(content)
                    .map_err(|_| "backup manifest is not UTF-8".to_string())?;
                if !text.contains("\"format\":\"rustyhome-backup-zip\"")
                    || !text.contains("\"version\":1")
                {
                    return Err("unrecognized backup manifest".into());
                }
            }
            "layout.json" => {
                layout = Some(
                    String::from_utf8(content.clone())
                        .map_err(|_| "backup layout is not UTF-8".to_string())?,
                );
            }
            other => return Err(format!("unknown backup entry {other:?}")),
        }
    }
    layout.ok_or_else(|| "backup has no layout.json".to_string())
}

/// Every app a layout references (placements, dock, folder items,
/// shortcut owners).
fn referenced_apps(layout: &Layout) -> BTreeSet<AppId> {
    let mut apps = BTreeSet::new();
    let mut collect = |placement: &Placement| match placement {
        Placement::App(app) => {
            apps.insert(app.clone());
        }
        Placement::Shortcut(sc) => {
            apps.insert(sc.app.clone());
        }
        Placement::Folder(_) => {}
    };
    for page in &layout.pages {
        for placement in page.cells.values() {
            collect(placement);
        }
    }
    for placement in layout.dock.iter().flatten() {
        collect(placement);
    }
    for folder in layout.folders.values() {
        apps.extend(folder.items.iter().cloned());
    }
    apps
}

/// Human-readable missing-app report for an import: referenced apps
/// that enumeration does not know, split into "profile not on this
/// device" (placements are kept, per prune discipline) and plain
/// missing apps (placements are pruned). Returns `(report, missing)`;
/// report is empty when nothing is missing.
fn missing_apps_report(
    layout: &Layout,
    installed: &HashSet<AppId>,
    present_profiles: &HashSet<ProfileId>,
) -> (String, usize) {
    let missing: Vec<AppId> = referenced_apps(layout)
        .into_iter()
        .filter(|app| !installed.contains(app))
        .collect();
    if missing.is_empty() {
        return (String::new(), 0);
    }
    let describe = |app: &AppId| {
        if app.profile == ProfileId::PERSONAL {
            app.package.clone()
        } else {
            format!("{} (profile {})", app.package, app.profile.0)
        }
    };
    let mut lines = Vec::new();
    let absent_profile: Vec<&AppId> = missing
        .iter()
        .filter(|app| !present_profiles.contains(&app.profile))
        .collect();
    let plain: Vec<&AppId> = missing
        .iter()
        .filter(|app| present_profiles.contains(&app.profile))
        .collect();
    let summarize = |apps: &[&AppId]| -> String {
        let shown: Vec<String> = apps.iter().take(12).map(|a| describe(a)).collect();
        let extra = apps.len().saturating_sub(shown.len());
        if extra > 0 {
            format!("{} and {extra} more", shown.join(", "))
        } else {
            shown.join(", ")
        }
    };
    if !plain.is_empty() {
        lines.push(format!(
            "{} app(s) not installed here, removed from layout: {}",
            plain.len(),
            summarize(&plain)
        ));
    }
    if !absent_profile.is_empty() {
        lines.push(format!(
            "{} app(s) in profiles not on this device, kept in layout: {}",
            absent_profile.len(),
            summarize(&absent_profile)
        ));
    }
    (lines.join("\n"), missing.len())
}

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Live native widget-editor session: the placement as it was when
/// editing started, plus the snapped preview rect
/// `(col, row, span_cols, span_rows)` from the latest drag event.
#[derive(Clone, Copy, PartialEq, Eq)]
enum WidgetEditorEvent {
    Move,
    Done,
    Cancel,
}

struct WidgetEditorState {
    id: i32,
    preview: Option<(u8, u8, u8, u8)>,
}

struct Press {
    id: u64,
    kind: PressKind,
    start: (f32, f32),
    pos: (f32, f32),
    at: Instant,
    menu_opened: bool,
}

struct Drag {
    placement: Placement,
    /// None when dragging in from the drawer/folder (not yet
    /// placed on home/dock).
    from: Option<Loc>,
    /// Folder the app is being dragged out of, if any.
    from_folder: Option<FolderId>,
    pos: (f32, f32),
}

/// Tap-to-place move mode: same payload as a drag, but the
/// destination is chosen by tapping a cell (Back / Cancel /
/// tapping the origin cancels). Guaranteed path that needs no
/// long-press, pan, or drag delivery at all.
struct MoveMode {
    placement: Placement,
    from: Option<Loc>,
    from_folder: Option<FolderId>,
    label: String,
}

/// Movement past this distance after a claimed long press turns
/// the press into a drag (menu closes).
const DRAG_START_PX: f32 = 18.0;

fn drag_should_start(dx: f32, dy: f32) -> bool {
    dx * dx + dy * dy > DRAG_START_PX * DRAG_START_PX
}

/// Whether a LongPressEvent Moved/Ended routes to the claimed
/// state: the claiming cell canvas (key match) or the always-
/// rendered root canvas (`kind: None`) — the latter is the only
/// listener left after the menu modal un-renders the body,
/// which is why drag never started before 0.8.0.
fn long_press_routes(kind_is_some: bool, state_key: &str, event_key: &str) -> bool {
    !kind_is_some || state_key == event_key
}

/// Drag ghost position from a pan: pan-start point plus total
/// accumulated finger travel. Absolute, so a move stream that
/// drops or coalesces events cannot drift the ghost.
fn drag_pos_from_pan(start: (f32, f32), dx: f32, dy: f32) -> (f32, f32) {
    (start.0 + dx, start.1 + dy)
}

/// One in-flight touch pan being accumulated from ScrollEvents.
struct PanState {
    start: (f32, f32),
    dx: f32,
    dy: f32,
    at: Instant,
    fired: bool,
    blocked: Option<&'static str>,
    drawer_at_top: bool,
    /// List this pan manually scrolls, if any (see `ListKind`).
    scroll_kind: Option<ListKind>,
    /// List offset when the pan started; driving is absolute
    /// from here plus accumulated dy.
    scroll_start_offset: f32,
    /// Latest driven offset (for the end-of-pan diagnostics line).
    scroll_offset: f32,
    /// Finger travel past the list top (drawer close decision).
    overscroll_dy: f32,
    /// List-scroll pans (Settings/Apps list) are not recorded:
    /// scrolling to the diagnostics section must not evict the
    /// gesture evidence from the ring.
    silent: bool,
}

/// A claimed GPUI long press: menu already open; movement turns
/// it into a drag, release drops (or leaves the menu up).
struct LongPressState {
    key: String,
    kind: Option<PressKind>,
    start: (f32, f32),
    dragging: bool,
}

struct Menu {
    title: String,
    app: Option<AppId>,
    folder: Option<FolderId>,
    shortcut: Option<ShortcutPlacement>,
    source: Source,
    shortcuts: Vec<platform::Shortcut>,
    /// Rect of the long-pressed item the popup anchors to;
    /// `None` (screen-reader opening from drawer/folder, where
    /// no cell geometry is known) centres the popup.
    anchor: Option<AnchorRect>,
}

#[derive(Clone)]
struct AppInfo {
    key: String,
    label: String,
    managed: bool,
    quiet: bool,
    /// Private Space profile (API 35+; false when unknown).
    private: bool,
    /// Locked Private Space. The bridge never enumerates these and
    /// `reload_apps` drops any row carrying it, so this is false
    /// for every stored app; kept so the drop is explicit.
    locked: bool,
    version_code: i64,
    last_update_ms: i64,
    first_install_ms: i64,
}

/// rustyhome's own surfaces as apps (0.4.0 feedback: Settings
/// should be an app, not a button; Apps opens by gesture or icon).
/// Synthetic entries injected into the app list so they appear in
/// Apps/search, can be placed/moved/removed/foldered like any app,
/// and persist in layout/backup as ordinary placements. Launch is
/// intercepted in `Home::launch`; they never reach the platform
/// launcher, app-info, or uninstall.
fn settings_app() -> AppId {
    AppId::new(
        "dev.rustyhome",
        "dev.rustyhome.SettingsActivity",
        ProfileId::PERSONAL,
    )
    .expect("static id")
}

fn quick_app() -> AppId {
    AppId::new(
        "dev.rustyhome",
        "dev.rustyhome.QuickActivity",
        ProfileId::PERSONAL,
    )
    .expect("static id")
}

fn apps_app() -> AppId {
    AppId::new(
        "dev.rustyhome",
        "dev.rustyhome.AppsActivity",
        ProfileId::PERSONAL,
    )
    .expect("static id")
}

fn is_synthetic(app: &AppId) -> bool {
    *app == settings_app() || *app == apps_app() || *app == quick_app()
}

fn synthetic_info(label: &str) -> AppInfo {
    AppInfo {
        key: String::new(),
        label: label.to_string(),
        managed: false,
        quiet: false,
        private: false,
        locked: false,
        version_code: 0,
        last_update_ms: 0,
        first_install_ms: 0,
    }
}

/// Whether a profile gets a row in the profile UI (Settings
/// pause/resume list). A locked Private Space whose entrypoint the
/// system hides must not be shown at all while locked; a locked
/// profile with a visible entrypoint keeps its row (that row is
/// the unlock affordance).
fn profile_row_visible(profile: &platform::ProfileInfo) -> bool {
    !(profile.is_locked && profile.is_entrypoint_hidden)
}

/// Map a platform shortcut sweep to search entries. The sweep is
/// keyed by `(app_key, id)`; each entry resolves to an enumerated
/// app by exact app key first, then by package+profile (the sweep
/// key names the package's first launcher activity, which may not
/// be the enumerated one). Entries whose app was not enumerated —
/// locked Private Space above all — or whose profile is locked or
/// quiet (paused work/clone shortcuts stay out of search until
/// unpaused) are dropped, as are `(app, id)` duplicates of entries
/// already in `seen` (pinned placements, which the caller inserts
/// first so they win).
fn sweep_search_entries(
    sweep: &[platform::ShortcutEntry],
    apps: &HashMap<AppId, AppInfo>,
    profiles: &[platform::ProfileInfo],
    seen: &mut HashSet<(AppId, String)>,
) -> Vec<ShortcutSearchEntry> {
    let profile_state = |profile_id: i32| {
        profiles
            .iter()
            .find(|p| p.profile_id == profile_id)
            .map(|p| (p.is_locked, p.is_quiet))
    };
    let mut out = Vec::new();
    let mut seen_keys: HashSet<(&str, &str)> = HashSet::new();
    for entry in sweep {
        if !seen_keys.insert((entry.app_key.as_str(), entry.id.as_str())) {
            continue;
        }
        if let Some((locked, quiet)) = profile_state(entry.profile_id) {
            if locked || quiet {
                continue;
            }
        }
        let app = apps
            .iter()
            .find(|(_app, info)| info.key == entry.app_key)
            .map(|(app, _info)| app.clone())
            .or_else(|| {
                apps.keys()
                    .filter(|app| app.package == entry.package && app.profile.0 == entry.profile_id)
                    .min_by(|a, b| a.class.cmp(&b.class))
                    .cloned()
            });
        let Some(app) = app else {
            continue;
        };
        if apps.get(&app).map(|info| info.locked).unwrap_or(true) {
            continue;
        }
        if !seen.insert((app.clone(), entry.id.clone())) {
            continue;
        }
        if let Ok(search_entry) =
            ShortcutSearchEntry::new(app, entry.id.clone(), entry.label.clone())
        {
            out.push(search_entry);
        }
    }
    out
}

pub struct Home {
    screen: Screen,
    layout: Layout,
    settings: Settings,
    apps: HashMap<AppId, AppInfo>,
    index: SearchIndex,
    icons: HashMap<AppId, Arc<RenderImage>>,
    mem_cache: MemoryIconCache,
    disk_cache: Option<DiskIconCache>,
    layout_path: Option<PathBuf>,
    page: usize,
    query: String,
    search_focused: bool,
    rename_folder: Option<FolderId>,
    rename_text: String,
    open_folder: Option<FolderId>,
    menu: Option<Menu>,
    press: Option<Press>,
    drag: Option<Drag>,
    /// Tap-to-place move mode (menu "Move (tap destination)"):
    /// guaranteed fallback when drag gestures fail on device.
    move_mode: Option<MoveMode>,
    press_seq: u64,
    gesture_start: Option<(f32, f32, Instant)>,
    gesture_id: u64,
    gesture_pos: (f32, f32),
    gesture_consumed: bool,
    last_empty_tap: Option<((f32, f32), Instant)>,
    gestures: GestureConfig,
    gestures_path: Option<PathBuf>,
    shell_prefs: ShellPrefs,
    shell_prefs_path: Option<PathBuf>,
    page_offset: f32,
    status: String,
    status_at: Instant,
    /// Two-swipe screen creation (owner feedback 2026-12-20):
    /// first swipe past the last screen shows the hint and arms
    /// this deadline; a second swipe before it expires creates
    /// the screen. Matches the 4 s status toast lifetime.
    create_screen_hint_until: Option<Instant>,
    home_held: bool,
    onboarding_dismissed: bool,
    insets: platform::Insets,
    viewport: (f32, f32),
    load_ms: u128,
    first_frame_ms: Option<u128>,
    /// Deferred startup stage: 0 apps, 1 shortcut sweep,
    /// 2 icons/badges, 3 done. `Home::new` only loads the
    /// layout + shell state so the first frame (wallpaper,
    /// grid, dock) paints immediately; enumeration, icon
    /// decode and the shortcut sweep run after it, one stage
    /// per tick (0.6.0 device report: slow first load).
    startup_stage: u8,
    startup_have_layout: bool,
    startup_layout_ms: u128,
    startup_apps_ms: Option<u128>,
    startup_sweep_ms: Option<u128>,
    startup_icons_ms: Option<u128>,
    frame_p95_ms: f32,
    frame_deltas: Vec<f32>,
    last_render: Option<Instant>,
    poll_started: bool,
    last_launch: Option<(AppId, Instant)>,
    // M2 state.
    badges: BadgeCounts,
    badge_access: bool,
    widget_providers: Vec<platform::WidgetProvider>,
    provider_icons: HashMap<String, Arc<RenderImage>>,
    /// Picker perf (0.10.1): provider list + decoded icons are
    /// cached across opens; opening shows the page instantly
    /// (skeleton when stale) and the load runs on the next poll
    /// tick, after first paint. Enumeration + per-provider
    /// icon rendering used to block the open for ages.
    widget_providers_at: Option<Instant>,
    widget_providers_loading: bool,
    widget_picker_load_ms: Option<u128>,
    pending_widget: Option<(i32, platform::WidgetProvider)>,
    pending_pin_widget: bool,
    widget_menu: Option<i32>,
    /// Last native widget error per id (widget_error events).
    /// Diagnostics only — never drawn over the widget (owner
    /// 2026-12-20); Settings diagnostics carries the stage.
    widget_errors: HashMap<i32, String>,
    /// Verified-visible widget state (fix09 never-disappear
    /// rule): an id counts as loaded only between the bridge's
    /// `widget_views` (native view verified visible with
    /// content) and the next `widget_unloaded`/`widget_error`/
    /// refresh/repair/removal for it. Every other placed widget
    /// draws its placeholder, so a blank/transparent/empty/
    /// detached native view can never make a widget disappear.
    widget_visibility: WidgetVisibilityTracker,
    /// Old appWidgetId being repaired/rebound: on widget_ready
    /// the new id replaces this placement in place (same rect),
    /// then the old binding is deleted.
    widget_repair_old: Option<i32>,
    last_widget_spec: String,
    pin_prompt: Option<String>,
    icon_packs: Vec<platform::IconPack>,
    override_app: Option<AppId>,
    override_drawables: Vec<String>,
    // M3 state.
    aliases: AliasStore,
    aliases_path: Option<PathBuf>,
    frequency: FrequencyStore,
    frequency_path: Option<PathBuf>,
    /// Local last-launched times (usage display mode): only
    /// launches through rustyhome, on-device, clearable in
    /// Settings, never exported.
    usage: std::collections::BTreeMap<AppId, i64>,
    usage_path: Option<PathBuf>,
    alias_edit: Option<AppId>,
    alias_text: String,
    /// Encrypted-backup passphrase prompt (export/import/auto).
    /// Passphrase is never stored; cleared on confirm/cancel.
    feed_providers: Vec<platform::FeedProvider>,
    /// True once `feed_providers` has been queried at least
    /// once; before that the empty list means "unknown", never
    /// "not installed".
    feed_providers_loaded: bool,
    feed_open: bool,
    feed_hint: bool,
    feed_bound_package: String,
    /// `onServiceConnected` has fired for `feed_bound_package`
    /// (bind alone is async and not yet usable).
    feed_connected: bool,
    /// Open intent queued while binding; fired on
    /// `feed_connected` so the first swipe is never dropped.
    feed_pending_open: bool,
    /// Last provider failure, for the Settings status line and
    /// diagnostics; cleared on a successful connect.
    feed_last_error: Option<String>,
    /// Machine stage of that failure (bind / connect /
    /// null_binding / attach / reattach / open / provider_died /
    /// disconnected / connect_timeout / not_installed /
    /// fallback), shown verbatim in status lines (0.12.3).
    feed_last_failure_stage: Option<String>,
    /// When the in-flight bind started; a queued open that
    /// waits past FEED_CONNECT_TIMEOUT degrades to the hint /
    /// fallback activity instead of hanging.
    feed_bind_started_at: Option<Instant>,
    /// The queued open came from Settings "Open feed now"
    /// (explicit): panel failure then opens the provider's
    /// own activity directly instead of only offering it.
    feed_pending_explicit: bool,
    /// Canonical overlayStatusChanged bit 0: overlay
    /// attached/present. Never treated as "panel open".
    feed_overlay_present: bool,
    /// Last overlayScrollChanged progress, for endpoint
    /// open/closed transitions (see feed_open_from_progress).
    feed_last_progress: f32,
    /// Provider list already refreshed for this Settings visit
    /// (reset when leaving Settings).
    feed_settings_refreshed: bool,
    backup_pass_mode: Option<BackupPassMode>,
    passphrase_text: String,
    profiles: Vec<platform::ProfileInfo>,
    font_scale: f32,
    night_mode: i32,
    accessibility_enabled: bool,
    include_private_in_export: bool,
    undo_path: Option<PathBuf>,
    undo_available: bool,
    undo_widget_ids: Vec<i32>,
    import_report: Option<String>,
    pending_rebind: Vec<ExportedWidget>,
    rebind_in_flight: Option<ExportedWidget>,
    rebind_prompt_open: bool,
    /// `widget-rebind.json` next to the layout: the persisted
    /// rebind queue, so a restart re-prompts instead of dropping
    /// widgets awaiting restore.
    rebind_path: Option<PathBuf>,
    widget_editor: Option<WidgetEditorState>,
    shortcut_cache: HashMap<AppId, Vec<platform::Shortcut>>,
    /// Latest platform shortcut sweep, replaced wholesale on every
    /// refresh (keyed by `(app_key, id)`); feeds unified search
    /// alongside pinned placements. See `refresh_shortcut_sweep`.
    sweep_shortcuts: Vec<platform::ShortcutEntry>,
    last_export_summary: Option<String>,
    announced_query: String,
    profile_change_pending: bool,
    query_changed_at: Option<Instant>,
    /// Shell-owned Apps list offset (<= 0), driven absolutely by
    /// the root pan handler and painted as a manual window shift
    /// in `render_drawer`. Deliberately NOT a GPUI `ScrollHandle`:
    /// GPUI's overflow clamp collapsed this offset every frame
    /// (see `ListKind`). Cell because `render_drawer` (`&self`)
    /// clamps it to the current content/view geometry.
    drawer_offset: std::cell::Cell<f32>,
    /// Drawer content/view heights from the last render, for the
    /// manual-scroll clamp (`render_drawer` takes `&self`, hence
    /// cells). Content height is exact: the grouped row model
    /// summed (headers `DRAWER_HEADER_H`, cell rows
    /// `DRAWER_ROW_H`).
    drawer_content_h: std::cell::Cell<f32>,
    drawer_view_h: std::cell::Cell<f32>,
    /// Apps pan diagnostics counters (Settings display only):
    /// every touch ScrollEvent seen while Apps was the surface,
    /// how many pans started, how many were blocked and why, and
    /// the last pan's offset before/after. This is the evidence
    /// that distinguishes "pan never arrived" from "pan arrived
    /// but offset was eaten" on device.
    apps_pan_events: u64,
    apps_pan_starts: u64,
    apps_pan_blocked: u64,
    apps_last_blocked: &'static str,
    apps_offset_before: f32,
    apps_offset_after: f32,
    /// List armed for post-release momentum driving, and the
    /// in-flight momentum drive `(kind, start_offset, total_dy)`.
    momentum_list: Option<ListKind>,
    momentum_drive: Option<(ListKind, f32, f32)>,
    /// Last Back press `(at, source)` for cross-source dedupe:
    /// GPUI's back gesture and the platform `back` event can
    /// both fire for one physical press.
    last_back: Option<(Instant, &'static str)>,
    settings_scroll: ScrollHandle,
    widgets_scroll: ScrollHandle,
    override_scroll: ScrollHandle,
    menu_scroll: ScrollHandle,
    reset_armed: bool,
    /// Quick-access menu overlay open (see `ModalLayer::QuickMenu`).
    quick_open: bool,
    /// When a quick pin was last removed by long-press, so the
    /// release click does not also dispatch the removed pin.
    quick_pin_removed_at: Option<Instant>,
    home_options: bool,
    /// Touch point the home-options popup anchors to (long-press
    /// empty space / swipe / double-tap position).
    home_options_anchor: Option<AnchorRect>,
    /// When the current overlay layer first rendered (or was
    /// explicitly reopened), and the last recorded press-down:
    /// together they stop the opening press from dismissing the
    /// overlay via the scrim on release (`scrim_tap_dismisses`).
    overlay_opened_at: Option<Instant>,
    last_tap_down_at: Option<Instant>,
    last_modal_layer: Option<ModalLayer>,
    /// Bounds of the popup rendered last frame, for gating
    /// menu-list pan scrolling to the popup itself. A cell
    /// because popup render takes `&self` (like drawer geometry).
    popup_bounds: std::cell::Cell<Option<AnchorRect>>,
    last_drop_at: Option<Instant>,
    // Touch-delivery diagnostics (local display only).
    diag: VecDeque<String>,
    diag_seq: u64,
    pan: Option<PanState>,
    long_press: Option<LongPressState>,
    tap_downs: u64,
    momentum_ignored: u64,
    last_wallpaper_offset: Option<f32>,
    wallpaper_syncs: u64,
    widget_syncs: u64,
    last_overlay_sync: Option<Instant>,
    // Agent-native state (see contract adapter at the top).
    // Grants/audit/cards persist next to the layout; the pending
    // prompt, undo snapshot and last-action note are session-only.
    agent_grants: AgentGrants,
    agent_grants_path: Option<PathBuf>,
    agent_audit: AgentAudit,
    agent_audit_path: Option<PathBuf>,
    agent_cards: AgentCards,
    agent_cards_path: Option<PathBuf>,
    agent_pending: Option<PendingAgent>,
    agent_undo: Option<AgentUndo>,
    agent_last_action: Option<String>,
    agent_cards_scroll: ScrollHandle,
}

fn decode_icon(png: &[u8]) -> Option<Arc<RenderImage>> {
    if png.is_empty() {
        return None;
    }
    let decoded = image::load_from_memory(png).ok()?.to_rgba8();
    // Invalid icons fall back to the initial-letter tile instead
    // of painting blank: empty/oversized rasters and fully
    // transparent images (a common broken-provider shape) are
    // rejected here, once, at decode time.
    let (w, h) = decoded.dimensions();
    if w == 0 || h == 0 || w > 1024 || h > 1024 {
        return None;
    }
    if decoded.pixels().all(|pixel| pixel[3] == 0) {
        return None;
    }
    let mut bgra = decoded;
    for pixel in bgra.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new(smallvec::smallvec![
        image::Frame::new(bgra)
    ])))
}

fn icon_key(app: &AppId, info: &AppInfo, settings: &Settings) -> IconKey {
    IconKey {
        app: app.clone(),
        pack: match (&settings.icon_pack, settings.icon_overrides.get(app)) {
            (Some(pack), Some(over)) => Some(format!("{pack}#{over}")),
            (Some(pack), None) => Some(pack.clone()),
            (None, Some(over)) => Some(format!("#{over}")),
            (None, None) => None,
        },
        shape: settings.icon_shape,
        themed: settings.themed_icons,
        theme_fg: 0x1a1a2e,
        theme_bg: 0xd6e4ff,
        size_px: 144,
        app_version_code: info.version_code,
        app_update_ms: info.last_update_ms,
    }
}

const DOCK_SEED: &[&[&str]] = &[
    &[
        "com.google.android.dialer",
        "com.android.dialer",
        "com.samsung.android.dialer",
    ],
    &[
        "com.google.android.apps.messaging",
        "com.android.mms",
        "com.samsung.android.messaging",
    ],
    &[
        "com.android.chrome",
        "org.mozilla.firefox",
        "com.brave.browser",
    ],
    &[
        "com.google.android.GoogleCamera",
        "com.android.camera2",
        "com.sec.android.app.camera",
    ],
];
const HOME_SEED: &[&[&str]] = &[
    &[
        "com.google.android.calendar",
        "com.samsung.android.calendar",
    ],
    &[
        "com.google.android.deskclock",
        "com.sec.android.app.clockpackage",
    ],
    &[
        "com.google.android.apps.photos",
        "com.sec.android.gallery3d",
    ],
    &["com.google.android.apps.maps"],
    &["com.android.vending"],
    &["com.google.android.gm"],
    &[
        "com.google.android.apps.docs",
        "com.google.android.apps.nbu.files",
    ],
];

fn seed_layout(apps: &HashMap<AppId, AppInfo>) -> Layout {
    let mut layout = Layout::new(GridSpec::default()).unwrap();
    let find = |candidates: &[&str]| -> Option<AppId> {
        candidates.iter().find_map(|pkg| {
            apps.keys()
                .find(|a| a.package == *pkg && a.profile == ProfileId::PERSONAL)
                .cloned()
        })
    };
    for (slot, candidates) in DOCK_SEED.iter().enumerate() {
        if let Some(app) = find(candidates) {
            let _ = layout.place_app(Loc::Dock { slot }, app);
        }
    }
    // Apps + rustyhome Settings icons first (gesture or icon).
    let _ = layout.place_app(
        Loc::Home {
            page: 0,
            col: 0,
            row: 0,
        },
        apps_app(),
    );
    let _ = layout.place_app(
        Loc::Home {
            page: 0,
            col: 1,
            row: 0,
        },
        settings_app(),
    );
    for (i, candidates) in HOME_SEED.iter().enumerate() {
        if let Some(app) = find(candidates) {
            if !layout.contains_app(&app) {
                let slot = i + 2;
                let loc = Loc::Home {
                    page: 0,
                    col: (slot % 4) as u8,
                    row: (slot / 4) as u8,
                };
                let _ = layout.place_app(loc, app);
            }
        }
    }
    layout
}

impl Home {
    fn new() -> Self {
        let started = Instant::now();
        let files_dir = platform::files_dir().map(PathBuf::from);
        let layout_path = files_dir.as_ref().map(|d| d.join("layout.json"));
        let disk_cache =
            platform::cache_dir().map(|d| DiskIconCache::new(PathBuf::from(d).join("icons")));
        let onboarding_dismissed = files_dir
            .as_ref()
            .map(|d| d.join("onboarding-dismissed").exists())
            .unwrap_or(false);
        let gestures_path = files_dir.as_ref().map(|d| d.join("gestures.txt"));
        let gestures = gestures_path
            .as_ref()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .map(|text| GestureConfig::decode_text(&text))
            .unwrap_or_default();
        let shell_prefs_path = files_dir.as_ref().map(|d| d.join("shell-prefs.txt"));
        let shell_prefs = shell_prefs_path
            .as_ref()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .map(|text| ShellPrefs::decode(&text))
            .unwrap_or_default();
        // M3 local files, next to the layout: aliases (live copy;
        // also carried by export), opt-in frequency counts (absent
        // file = opted out; a corrupt file is deleted and ranking
        // stays off rather than guessing), import undo snapshot.
        let aliases_path = files_dir.as_ref().map(|d| d.join("aliases.json"));
        let aliases = aliases_path
            .as_ref()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .and_then(|text| match rustyhome_core::decode_aliases(&text) {
                Ok(store) => Some(store),
                Err(e) => {
                    log::error!("rustyhome: aliases file unreadable ({e}); starting empty");
                    None
                }
            })
            .unwrap_or_default();
        let frequency_path = files_dir.as_ref().map(|d| d.join("frequency.json"));
        let frequency = match frequency_path
            .as_ref()
            .and_then(|path| std::fs::read_to_string(path).ok())
        {
            Some(text) => match rustyhome_core::decode_frequency(&text) {
                Ok(store) => store,
                Err(e) => {
                    log::error!(
                        "rustyhome: frequency file unreadable ({e}); deleting, ranking off"
                    );
                    if let Some(path) = &frequency_path {
                        let _ = std::fs::remove_file(path);
                    }
                    FrequencyStore::new()
                }
            },
            None => FrequencyStore::new(),
        };
        let usage_path = files_dir.as_ref().map(|d| d.join("usage.json"));
        let usage = match usage_path
            .as_ref()
            .and_then(|path| std::fs::read_to_string(path).ok())
        {
            Some(text) => match rustyhome_core::decode_usage(&text) {
                Ok(usage) => usage,
                Err(e) => {
                    log::error!("rustyhome: usage file unreadable ({e}); deleting");
                    if let Some(path) = &usage_path {
                        let _ = std::fs::remove_file(path);
                    }
                    Default::default()
                }
            },
            None => Default::default(),
        };
        let undo_path = files_dir.as_ref().map(|d| d.join("import-undo.json"));
        let (undo_available, undo_widget_ids) = match undo_path
            .as_ref()
            .and_then(|path| std::fs::read_to_string(path).ok())
        {
            Some(text) => match ImportUndoSnapshot::decode(&text) {
                Ok(snapshot) => (
                    true,
                    snapshot
                        .layout()
                        .widgets
                        .iter()
                        .map(|w| w.app_widget_id)
                        .collect(),
                ),
                Err(e) => {
                    log::error!("rustyhome: undo snapshot unreadable ({e}); deleting");
                    if let Some(path) = &undo_path {
                        let _ = std::fs::remove_file(path);
                    }
                    (false, Vec::new())
                }
            },
            None => (false, Vec::new()),
        };
        // Pending widget-rebind queue: restore it so a restart
        // re-prompts instead of dropping widgets awaiting restore.
        // A corrupt/hostile/future-version file is cleared and
        // reported, never partially applied; the layout is
        // untouched either way.
        let rebind_path = files_dir.as_ref().map(|d| d.join("widget-rebind.json"));
        let (pending_rebind, rebind_load_failed) = match rebind_path
            .as_ref()
            .map(|path| rustyhome_core::load_rebind_queue(path))
        {
            Some(Ok(Some(queue))) if !queue.is_empty() => (queue.widgets, false),
            Some(Ok(Some(_))) => {
                // Present-but-empty: "no file" is the single
                // representation of nothing pending.
                if let Some(path) = &rebind_path {
                    let _ = rustyhome_core::clear_rebind_queue(path);
                }
                (Vec::new(), false)
            }
            Some(Ok(None)) | None => (Vec::new(), false),
            Some(Err(e)) => {
                log::error!("rustyhome: rebind queue unreadable ({e}); clearing");
                if let Some(path) = &rebind_path {
                    let _ = rustyhome_core::clear_rebind_queue(path);
                }
                (Vec::new(), true)
            }
        };
        let rebind_prompt_open = !pending_rebind.is_empty();
        // Agent-native local files, next to the layout. Corrupt
        // files fail closed inside the adapter decoders (grants
        // especially: no standing access is ever guessed).
        let agent_grants_path = files_dir.as_ref().map(|d| d.join("agent-grants.json"));
        let agent_grants = agent_grants_path
            .as_ref()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .map(|text| agent_decode_grants(&text))
            .unwrap_or_default();
        let agent_audit_path = files_dir.as_ref().map(|d| d.join("agent-audit.json"));
        let agent_audit = agent_audit_path
            .as_ref()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .map(|text| agent_decode_audit(&text))
            .unwrap_or_default();
        let agent_cards_path = files_dir.as_ref().map(|d| d.join("agent-cards.json"));
        let agent_cards = agent_cards_path
            .as_ref()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .map(|text| agent_decode_cards(&text))
            .unwrap_or_default();
        let config = platform::config_info();

        let mut home = Home {
            screen: Screen::Home,
            layout: Layout::new(GridSpec::default()).unwrap(),
            settings: Settings::default(),
            apps: HashMap::new(),
            index: SearchIndex::build(&[], DrawerSort::Alphabetical),
            icons: HashMap::new(),
            mem_cache: MemoryIconCache::new(DEFAULT_MEMORY_BUDGET),
            disk_cache,
            layout_path,
            page: 0,
            query: String::new(),
            search_focused: false,
            rename_folder: None,
            rename_text: String::new(),
            open_folder: None,
            menu: None,
            press: None,
            drag: None,
            move_mode: None,
            press_seq: 0,
            gesture_start: None,
            gesture_id: 0,
            gesture_pos: (0.0, 0.0),
            gesture_consumed: false,
            last_empty_tap: None,
            gestures,
            gestures_path,
            shell_prefs,
            shell_prefs_path,
            page_offset: 0.0,
            status: String::new(),
            status_at: Instant::now(),
            create_screen_hint_until: None,
            home_held: platform::is_home_role_held(),
            onboarding_dismissed,
            insets: platform::safe_area(),
            viewport: (400.0, 800.0),
            load_ms: 0,
            first_frame_ms: None,
            startup_stage: 0,
            startup_have_layout: false,
            startup_layout_ms: 0,
            startup_apps_ms: None,
            startup_sweep_ms: None,
            startup_icons_ms: None,
            frame_p95_ms: 0.0,
            frame_deltas: Vec::new(),
            last_render: None,
            poll_started: false,
            last_launch: None,
            badges: BadgeCounts::new(),
            badge_access: platform::notification_access_enabled(),
            widget_providers: Vec::new(),
            widget_providers_at: None,
            widget_providers_loading: false,
            widget_picker_load_ms: None,
            provider_icons: HashMap::new(),
            pending_widget: None,
            pending_pin_widget: false,
            widget_menu: None,
            widget_errors: HashMap::new(),
            widget_visibility: WidgetVisibilityTracker::new(),
            widget_repair_old: None,
            last_widget_spec: String::new(),
            pin_prompt: None,
            icon_packs: Vec::new(),
            override_app: None,
            override_drawables: Vec::new(),
            aliases,
            aliases_path,
            frequency,
            frequency_path,
            usage,
            usage_path,
            alias_edit: None,
            alias_text: String::new(),
            feed_providers: Vec::new(),
            feed_providers_loaded: false,
            feed_open: false,
            feed_hint: false,
            feed_bound_package: String::new(),
            feed_connected: false,
            feed_pending_open: false,
            feed_last_error: None,
            feed_last_failure_stage: None,
            feed_bind_started_at: None,
            feed_pending_explicit: false,
            feed_overlay_present: false,
            feed_last_progress: 0.0,
            feed_settings_refreshed: false,
            backup_pass_mode: None,
            passphrase_text: String::new(),
            profiles: platform::list_profiles(),
            font_scale: config.font_scale,
            night_mode: config.night,
            accessibility_enabled: platform::accessibility_enabled(),
            include_private_in_export: false,
            undo_path,
            undo_available,
            undo_widget_ids,
            import_report: None,
            pending_rebind,
            rebind_in_flight: None,
            rebind_prompt_open,
            rebind_path,
            widget_editor: None,
            shortcut_cache: HashMap::new(),
            sweep_shortcuts: Vec::new(),
            last_export_summary: None,
            announced_query: String::new(),
            profile_change_pending: false,
            query_changed_at: None,
            drawer_offset: std::cell::Cell::new(0.0),
            drawer_content_h: std::cell::Cell::new(0.0),
            drawer_view_h: std::cell::Cell::new(0.0),
            apps_pan_events: 0,
            apps_pan_starts: 0,
            apps_pan_blocked: 0,
            apps_last_blocked: "none yet",
            apps_offset_before: 0.0,
            apps_offset_after: 0.0,
            momentum_list: None,
            momentum_drive: None,
            last_back: None,
            settings_scroll: ScrollHandle::new(),
            widgets_scroll: ScrollHandle::new(),
            override_scroll: ScrollHandle::new(),
            menu_scroll: ScrollHandle::new(),
            reset_armed: false,
            quick_open: false,
            quick_pin_removed_at: None,
            home_options: false,
            home_options_anchor: None,
            overlay_opened_at: None,
            last_tap_down_at: None,
            last_modal_layer: None,
            popup_bounds: std::cell::Cell::new(None),
            last_drop_at: None,
            diag: VecDeque::new(),
            diag_seq: 0,
            pan: None,
            long_press: None,
            tap_downs: 0,
            momentum_ignored: 0,
            last_wallpaper_offset: None,
            wallpaper_syncs: 0,
            widget_syncs: 0,
            last_overlay_sync: None,
            agent_grants,
            agent_grants_path,
            agent_audit,
            agent_audit_path,
            agent_cards,
            agent_cards_path,
            agent_pending: None,
            agent_undo: None,
            agent_last_action: None,
            agent_cards_scroll: ScrollHandle::new(),
        };

        // Layout only before the first frame. App enumeration
        // (with per-app icon decode), the shortcut sweep and
        // icon-pack refresh are deferred to `step_startup`,
        // driven after the first frame renders; the grid/dock
        // paint from the saved layout immediately, with letter
        // placeholders until icons land. Seeding a first-run
        // layout needs the app list, so it happens in stage 0.
        let layout_started = Instant::now();
        let mut have_layout = false;
        if let Some(path) = &home.layout_path {
            match rustyhome_core::load_layout(path) {
                Ok(loaded) => {
                    home.layout = loaded.layout;
                    home.settings = loaded.settings;
                    have_layout = true;
                    log::info!("rustyhome: layout loaded from {:?}", loaded.source);
                }
                Err(e) => log::info!("rustyhome: no saved layout ({e})"),
            }
        }
        home.startup_layout_ms = layout_started.elapsed().as_millis();
        home.startup_have_layout = have_layout;
        // Synthetic Apps/Settings entries exist from the start
        // so their icons/labels are right on the first frame.
        home.apps
            .insert(settings_app(), synthetic_info("rustyhome Settings"));
        home.apps.insert(apps_app(), synthetic_info("Apps"));
        home.apps.insert(quick_app(), synthetic_info("Quick menu"));
        home.rebuild_index();
        // 0.4.0 migration, once: existing layouts get Apps +
        // rustyhome Settings icons (removable afterwards; the
        // marker stops re-adding what the user removed).
        if let Some(dir) = platform::files_dir() {
            let marker = PathBuf::from(dir).join("settings-app-seeded");
            if !marker.exists() {
                let mut added = false;
                for app in [apps_app(), settings_app()] {
                    if !home.layout.contains_app(&app) {
                        home.layout.place_app_first_free(app);
                        added = true;
                    }
                }
                if added {
                    home.save();
                    if have_layout {
                        home.set_status(
                            "Apps and rustyhome Settings icons added — long-press to move or remove",
                        );
                    }
                }
                let _ = std::fs::write(marker, b"1");
            }
        }
        if rebind_load_failed {
            home.set_status(
                "Saved widget restore list was unreadable and was discarded — layout unchanged",
            );
        } else if !home.pending_rebind.is_empty() {
            home.set_status(format!(
                "{} widget(s) still to restore from import",
                home.pending_rebind.len()
            ));
        }
        home.load_ms = started.elapsed().as_millis();
        log::info!(
            "rustyhome: shell ready load {}ms (layout {}ms) t={}ms; apps/sweep/icons deferred",
            home.load_ms,
            home.startup_layout_ms,
            platform::elapsed_ms()
        );
        platform::set_text_input_callback(Some(Box::new(|text: &str| {
            PENDING_TEXT.with(|p| p.borrow_mut().push(text.to_string()));
        })));
        home
    }

    fn set_status(&mut self, msg: impl Into<String>) {
        self.status = msg.into();
        self.status_at = Instant::now();
        // Audit G4: the toast has no GPUI live region, so speak it
        // through the accessibility bridge. Best-effort no-op when
        // no accessibility service is running.
        if !self.status.is_empty() {
            let _ = platform::announce(&self.status);
        }
    }

    /// One deferred startup stage (see `startup_stage`).
    /// Returns true when startup is complete. Each stage is
    /// timed for the diagnostics breakdown.
    fn step_startup(&mut self) -> bool {
        match self.startup_stage {
            0 => {
                let at = Instant::now();
                self.reload_apps();
                if !self.startup_have_layout {
                    self.layout = seed_layout(&self.apps);
                    self.save();
                    self.set_status("Welcome to rustyhome — long-press apps to arrange");
                }
                self.prune_layout();
                self.pin_home_icons();
                self.startup_apps_ms = Some(at.elapsed().as_millis());
                self.diag(format!(
                    "startup: apps {} enumerated in {}ms",
                    self.apps.len(),
                    self.startup_apps_ms.unwrap_or(0)
                ));
                // Bind the feed provider eagerly (quietly: no
                // hint/toast if it is not installed) so the
                // first swipe is not racing onServiceConnected.
                // Explicit Off is respected.
                self.refresh_feed_providers();
                if self.shell_prefs.feed_provider.is_some() {
                    self.ensure_feed_bound_quiet();
                }
            }
            1 => {
                let at = Instant::now();
                self.refresh_shortcut_sweep();
                self.startup_sweep_ms = Some(at.elapsed().as_millis());
                self.diag(format!(
                    "startup: shortcut sweep in {}ms",
                    self.startup_sweep_ms.unwrap_or(0)
                ));
            }
            2 => {
                let at = Instant::now();
                if self.settings.icon_pack.is_some() || !self.settings.icon_overrides.is_empty() {
                    self.refresh_icons();
                }
                self.refresh_badges();
                self.pin_home_icons();
                self.startup_icons_ms = Some(at.elapsed().as_millis());
                self.diag(format!(
                    "startup: icons/badges in {}ms",
                    self.startup_icons_ms.unwrap_or(0)
                ));
            }
            _ => return true,
        }
        self.startup_stage += 1;
        if self.startup_stage >= 3 {
            log::info!(
                "rustyhome: startup complete: shell {}ms layout {}ms apps {:?}ms sweep {:?}ms icons {:?}ms first frame {:?}ms",
                self.load_ms,
                self.startup_layout_ms,
                self.startup_apps_ms,
                self.startup_sweep_ms,
                self.startup_icons_ms,
                self.first_frame_ms
            );
            return true;
        }
        false
    }

    /// Run any remaining startup stages synchronously. For
    /// actions that need the full app list before the deferred
    /// stages would have run (opening Apps, launching, agent
    /// requests): correctness over first-frame speed, once.
    fn finish_startup_now(&mut self) {
        while self.startup_stage < 3 {
            if self.step_startup() {
                break;
            }
        }
    }

    fn save_aliases(&mut self) {
        if let Some(path) = &self.aliases_path {
            let text = rustyhome_core::encode_aliases(&self.aliases);
            if let Err(e) = atomic_write(path, text.as_bytes()) {
                log::error!("rustyhome: save aliases failed: {e}");
                self.set_status("Could not save search aliases");
            }
        }
    }

    /// Persist frequency counts, or delete the file while the
    /// opt-in is off — "off" must mean no launch history on disk.
    fn save_frequency(&mut self) {
        let Some(path) = &self.frequency_path else {
            return;
        };
        match rustyhome_core::encode_frequency(&self.frequency) {
            Some(text) => {
                if let Err(e) = atomic_write(path, text.as_bytes()) {
                    log::error!("rustyhome: save frequency failed: {e}");
                }
            }
            None => {
                let _ = std::fs::remove_file(path);
            }
        }
    }

    /// Record a launch for opt-in frequency ranking. No-op (and no
    /// file write) while the opt-in is off.
    fn record_launch(&mut self, app: &AppId) {
        if self.frequency.record_launch(app) {
            self.save_frequency();
        }
        // Usage history for the Apps "By usage" mode: launches
        // through rustyhome only, local file, clearable in
        // Settings, never exported.
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        if now_ms > 0 {
            self.usage.insert(app.clone(), now_ms);
            if self.usage.len() > 2048 {
                if let Some(oldest) = self
                    .usage
                    .iter()
                    .min_by_key(|(_, at)| **at)
                    .map(|(app, _)| app.clone())
                {
                    self.usage.remove(&oldest);
                }
            }
            self.save_usage();
        }
    }

    fn save_usage(&mut self) {
        if let Some(path) = &self.usage_path {
            let text = rustyhome_core::encode_usage(&self.usage);
            if let Err(e) = atomic_write(path, text.as_bytes()) {
                log::error!("rustyhome: save usage failed: {e}");
            }
        }
    }

    fn clear_usage(&mut self) {
        self.usage.clear();
        if let Some(path) = &self.usage_path {
            let _ = std::fs::remove_file(path);
        }
    }

    fn refresh_profiles(&mut self) {
        let profiles = platform::list_profiles();
        if !profiles.is_empty() {
            self.profiles = profiles;
        }
    }

    /// Profiles positively identified as Private Space (API 35+).
    fn private_profiles(&self) -> Vec<ProfileId> {
        self.profiles
            .iter()
            .filter(|p| p.is_private)
            .map(|p| ProfileId(p.profile_id))
            .collect()
    }

    fn profile_label(&self, profile: ProfileId) -> String {
        match self.profiles.iter().find(|p| p.profile_id == profile.0) {
            Some(p) if p.is_private => "Private Space".to_string(),
            Some(p) if p.is_managed => "Work profile".to_string(),
            _ => format!("Profile {}", profile.0),
        }
    }

    fn profile_is_locked(&self, profile: ProfileId) -> bool {
        self.profiles
            .iter()
            .any(|p| p.profile_id == profile.0 && p.is_locked)
    }

    fn profile_is_quiet(&self, profile: ProfileId) -> bool {
        self.profiles
            .iter()
            .any(|p| p.profile_id == profile.0 && p.is_quiet)
    }

    fn locked_profile_ids(&self) -> HashSet<i32> {
        self.profiles
            .iter()
            .filter(|p| p.is_locked)
            .map(|p| p.profile_id)
            .collect()
    }

    /// Drop every cached row for one profile immediately (app,
    /// icon, menu-shortcut and sweep rows), before any re-list:
    /// a locked Private Space must vanish from Apps/search/home
    /// at once, not whenever enumeration next succeeds. Layout
    /// placements are kept (absence is not removal) but render
    /// blank while the profile is locked; the disk icon cache is
    /// left alone (hashed names, rebuilt on unlock).
    fn drop_profile_rows(&mut self, profile: ProfileId) {
        self.apps.retain(|app, _| app.profile != profile);
        self.icons.retain(|app, _| app.profile != profile);
        self.shortcut_cache.retain(|app, _| app.profile != profile);
        self.sweep_shortcuts
            .retain(|entry| entry.profile_id != profile.0);
        self.mem_cache
            .invalidate(&InvalidationEvent::ProfileRemoved { profile });
        if self
            .menu
            .as_ref()
            .and_then(|menu| menu.app.as_ref())
            .map(|app| app.profile == profile)
            .unwrap_or(false)
        {
            self.menu = None;
        }
        if self
            .alias_edit
            .as_ref()
            .map(|app| app.profile == profile)
            .unwrap_or(false)
        {
            self.alias_edit = None;
            self.alias_text.clear();
        }
        self.rebuild_index();
    }

    /// Refresh the shortcut sweep from the platform and replace
    /// the search shortcut set wholesale: the previous sweep is
    /// discarded entirely (keyed by `(app_key, id)`, first row
    /// wins), pinned placements still enter the index from the
    /// layout, and the per-app menu cache is cleared because the
    /// sweep is now authoritative (a later menu fetch repopulates
    /// that one app with fresher rows, e.g. past a sweep cap).
    /// Locked/quiet-profile rows are filtered here and again in
    /// `rebuild_index`, so a profile state change that arrives
    /// without a sweep still cannot leak them into search.
    fn refresh_shortcut_sweep(&mut self) {
        let mut seen: HashSet<(String, String)> = HashSet::new();
        self.sweep_shortcuts = platform::list_all_shortcuts()
            .into_iter()
            .filter(|entry| seen.insert((entry.app_key.clone(), entry.id.clone())))
            .filter(|entry| {
                !self.profile_is_locked(ProfileId(entry.profile_id))
                    && !self.profile_is_quiet(ProfileId(entry.profile_id))
            })
            .collect();
        self.shortcut_cache.clear();
        self.rebuild_index();
    }

    /// Persist the rebind queue after every mutation (import
    /// apply, restore started/finished/skipped, skip-all, undo,
    /// reset). The in-flight spec is included via
    /// `WidgetRebindQueue::from_pending`, so a crash mid-bind
    /// re-prompts that widget (at-least-once; the user can skip a
    /// duplicate). An empty queue clears the file: "no file" is
    /// the single representation of nothing pending. Returns
    /// whether the queue is safely on disk (or cleared).
    fn persist_rebind_queue(&mut self) -> bool {
        let Some(path) = self.rebind_path.clone() else {
            return true;
        };
        let result = WidgetRebindQueue::from_pending(
            &self.pending_rebind,
            self.rebind_in_flight.as_ref(),
            now_unix(),
        )
        .and_then(|queue| {
            if queue.is_empty() {
                rustyhome_core::clear_rebind_queue(&path)
            } else {
                rustyhome_core::save_rebind_queue(&path, &queue)
            }
        });
        match result {
            Ok(()) => true,
            Err(e) => {
                log::error!("rustyhome: save rebind queue failed: {e}");
                self.set_status("Could not save widget restore list");
                false
            }
        }
    }

    /// Coalesced reload/sweep flush for platform-event bursts:
    /// consecutive package/profile/shortcut events in one poll
    /// batch set flags instead of each re-enumerating apps and
    /// re-sweeping shortcuts; one flush runs before the next
    /// unrelated event (so ordering against import/widget events
    /// is preserved) and at the end of the batch.
    fn flush_pending_reload(&mut self, reload: &mut bool, sweep: &mut bool) {
        if *reload {
            self.reload_apps();
            self.prune_layout();
        }
        if *sweep {
            self.refresh_shortcut_sweep();
        }
        if *reload {
            self.pin_home_icons();
            self.refresh_badges();
        }
        *reload = false;
        *sweep = false;
    }

    fn save(&mut self) {
        if let Some(path) = &self.layout_path {
            if let Err(e) = rustyhome_core::save_layout(path, &self.layout, &self.settings) {
                log::error!("rustyhome: save layout failed: {e}");
                self.set_status(format!("Could not save layout: {e}"));
            }
        }
        debug_assert!(self.layout.validate().is_ok());
    }

    fn save_gestures(&mut self) {
        if let Some(path) = &self.gestures_path {
            if let Err(e) = std::fs::write(path, self.gestures.encode_text()) {
                log::error!("rustyhome: save gestures failed: {e}");
                self.set_status("Could not save gesture settings");
            }
        }
    }

    fn save_shell_prefs(&mut self) {
        if let Some(path) = &self.shell_prefs_path {
            if let Err(e) = std::fs::write(path, self.shell_prefs.encode()) {
                log::error!("rustyhome: save shell prefs failed: {e}");
                self.set_status("Could not save accessibility settings");
            }
        }
    }

    fn save_agent_grants(&mut self) {
        if let Some(path) = &self.agent_grants_path {
            let text = agent_encode_grants(&self.agent_grants);
            if let Err(e) = atomic_write(path, text.as_bytes()) {
                log::error!("rustyhome: save agent grants failed: {e}");
            }
        }
    }

    fn save_agent_audit(&mut self) {
        if let Some(path) = &self.agent_audit_path {
            let text = agent_encode_audit(&self.agent_audit);
            if let Err(e) = atomic_write(path, text.as_bytes()) {
                log::error!("rustyhome: save agent audit failed: {e}");
            }
        }
    }

    fn save_agent_cards(&mut self) {
        if let Some(path) = &self.agent_cards_path {
            let text = agent_encode_cards(&self.agent_cards);
            if let Err(e) = atomic_write(path, text.as_bytes()) {
                log::error!("rustyhome: save agent cards failed: {e}");
            }
        }
    }

    /// Record one agent-request outcome in the persisted audit log.
    /// Every request ends in exactly one record: executed, denied,
    /// busy, unknown method, or unparseable. A request still
    /// waiting on the approval prompt has no outcome yet.
    fn agent_audit_record(&mut self, caller: &str, method: &str, ok: bool, detail: &str) {
        agent_audit_push(
            &mut self.agent_audit,
            now_unix(),
            caller,
            method,
            ok,
            detail,
        );
        self.save_agent_audit();
    }

    /// One `agent_request <reqId> <caller> <base64>` platform
    /// event: decode, parse, then describe / execute under a
    /// standing grant / park behind the approval prompt. The
    /// caller identity comes from the platform event (the calling
    /// package), never from the request payload.
    fn on_agent_request_event(&mut self, req_id: &str, caller: &str, encoded: &str) {
        let text = match base64_decode(encoded)
            .and_then(|bytes| String::from_utf8(bytes).map_err(|e| e.to_string()))
        {
            Ok(text) => text,
            Err(e) => {
                agent_platform_respond(
                    req_id,
                    &agent_error_json("", "invalid_request", &format!("undecodable request: {e}")),
                );
                self.agent_audit_record(caller, "?", false, "undecodable request");
                return;
            }
        };
        let request = match agent_parse_request(&text, caller) {
            Ok(request) => request,
            Err(e) => {
                agent_platform_respond(req_id, &agent_error_json("", "invalid_request", &e));
                self.agent_audit_record(caller, "?", false, &format!("invalid request: {e}"));
                return;
            }
        };
        let id = agent_request_id(&request);
        let method = agent_request_method(&request);
        if !agent_is_known_method(&method) {
            agent_platform_respond(
                req_id,
                &agent_error_json(
                    &id,
                    "method_not_found",
                    &format!("unknown method: {method}"),
                ),
            );
            self.agent_audit_record(caller, &method, false, "unknown method");
            return;
        }
        // Discovery is grant-free: it only describes the surface.
        if method == "agent.describe" {
            agent_platform_respond(
                req_id,
                &agent_success_json(&id, &agent_describe_result_json()),
            );
            self.agent_audit_record(caller, &method, true, "describe");
            return;
        }
        match agent_required_capability(&method) {
            None => {
                // Fail closed: describe is the only grant-free
                // method. A known method with no capability
                // mapping must not execute unapproved.
                agent_platform_respond(
                    req_id,
                    &agent_error_json(
                        &id,
                        "error",
                        &format!("method has no capability mapping: {method}"),
                    ),
                );
                self.agent_audit_record(caller, &method, false, "no capability mapping");
            }
            Some(capability) => {
                if agent_grants_has(&self.agent_grants, caller, &capability) {
                    agent_grants_touch(&mut self.agent_grants, caller, &capability, now_unix());
                    self.save_agent_grants();
                    self.execute_agent_request(req_id.to_string(), caller.to_string(), request);
                } else if self.agent_pending.is_some() {
                    agent_platform_respond(
                        req_id,
                        &agent_error_json(
                            &id,
                            "busy",
                            "another agent request is awaiting user approval",
                        ),
                    );
                    self.agent_audit_record(
                        caller,
                        &method,
                        false,
                        "busy: another request awaiting approval",
                    );
                } else {
                    // Park it behind the topmost approval prompt.
                    // The current screen stays underneath; native
                    // widgets hide while the prompt is open (see
                    // `sync_widget_overlay`).
                    self.agent_pending = Some(PendingAgent {
                        req_id: req_id.to_string(),
                        caller: caller.to_string(),
                        request,
                        capability,
                    });
                    self.set_status(format!("Agent request from {caller} needs your approval"));
                    self.sync_widget_overlay();
                }
            }
        }
    }

    /// The user's decision on the pending prompt (buttons or Back
    /// = deny). Allow-once executes without storing anything;
    /// Always-allow persists the grant first, then executes.
    fn resolve_agent_pending(&mut self, decision: AgentDecision) {
        let Some(pending) = self.agent_pending.take() else {
            return;
        };
        match decision {
            AgentDecision::Deny => {
                let id = agent_request_id(&pending.request);
                let method = agent_request_method(&pending.request);
                agent_platform_respond(
                    &pending.req_id,
                    &agent_error_json(&id, "denied", "the user denied this request"),
                );
                self.agent_audit_record(&pending.caller, &method, false, "denied by user");
                self.set_status(format!("Agent request from {} denied", pending.caller));
                self.sync_widget_overlay();
            }
            AgentDecision::AllowOnce => {
                self.execute_agent_request(pending.req_id, pending.caller, pending.request);
            }
            AgentDecision::AlwaysAllow => {
                agent_grants_grant(
                    &mut self.agent_grants,
                    &pending.caller,
                    &pending.capability,
                    now_unix(),
                );
                self.save_agent_grants();
                self.execute_agent_request(pending.req_id, pending.caller, pending.request);
            }
        }
    }

    /// Execute an approved/granted request against live state.
    /// Apps handed to core exclude locked profiles (their rows are
    /// already dropped from `self.apps`; filtered again here so a
    /// stale row can never leak), and the locked profile ids go
    /// along so core can refuse placements into them.
    fn execute_agent_request(&mut self, req_id: String, caller: String, request: AgentRequest) {
        self.finish_startup_now();
        let id = agent_request_id(&request);
        let method = agent_request_method(&request);
        let mut locked_profiles: Vec<i32> = self.locked_profile_ids().into_iter().collect();
        locked_profiles.sort_unstable();
        let mut apps: Vec<rustyhome_core::model::AppEntry> = self
            .apps
            .iter()
            .filter(|(app, info)| !info.locked && !locked_profiles.contains(&app.profile.0))
            .map(|(app, info)| {
                rustyhome_core::model::AppEntry::new(app.clone(), info.label.clone())
            })
            .collect();
        apps.sort_by(|a, b| {
            a.label
                .to_lowercase()
                .cmp(&b.label.to_lowercase())
                .then_with(|| a.app.package.cmp(&b.app.package))
                .then_with(|| a.app.class.cmp(&b.app.class))
                .then_with(|| a.app.profile.0.cmp(&b.app.profile.0))
        });
        // Icon/badge settings may change under us; remember the
        // cheap-to-compare parts so a mutation refreshes exactly
        // what it invalidated instead of re-rasterizing everything.
        let icons_before = (
            self.settings.icon_pack.clone(),
            self.settings.icon_shape.as_str().to_string(),
            self.settings.themed_icons,
            self.settings.icon_overrides.clone(),
        );
        let badges_before = self.settings.badges_enabled;
        let screen = self.screen_name();
        let page = self.page;
        match agent_apply(
            &request,
            &mut self.layout,
            &mut self.settings,
            &mut self.gestures,
            &mut self.agent_cards,
            &apps,
            now_unix(),
            page,
            screen,
            &locked_profiles,
        ) {
            Ok(applied) => {
                if applied.mutated {
                    // Saves layout+settings, clamps the page,
                    // re-pins home icons, rebuilds search.
                    self.after_layout_change();
                    self.save_gestures();
                    self.save_agent_cards();
                    let icons_after = (
                        self.settings.icon_pack.clone(),
                        self.settings.icon_shape.as_str().to_string(),
                        self.settings.themed_icons,
                        self.settings.icon_overrides.clone(),
                    );
                    if icons_after != icons_before {
                        self.refresh_icons();
                    }
                    if self.settings.badges_enabled != badges_before {
                        self.refresh_badges();
                    }
                    self.sync_widget_overlay();
                    self.agent_last_action = Some(format!("{caller} · {method}"));
                    self.set_status(format!("Agent ({caller}) {method} — Undo in Settings"));
                }
                if applied.mutated {
                    // Undo must describe the last mutation, never
                    // an older one: replace even when core gave
                    // no snapshot for this change.
                    self.agent_undo = applied.undo;
                }
                // Respond before applying the effect: a launch can
                // background us, and the caller is still waiting.
                agent_platform_respond(&req_id, &agent_success_json(&id, &applied.result_json));
                self.agent_audit_record(
                    &caller,
                    &method,
                    true,
                    if applied.mutated { "mutated" } else { "ok" },
                );
                if let Some(effect) = applied.effect {
                    self.apply_agent_effect(effect);
                }
                self.sync_widget_overlay();
            }
            Err(e) => {
                agent_platform_respond(&req_id, &agent_error_json(&id, "error", &e));
                self.agent_audit_record(&caller, &method, false, &e);
                self.set_status(format!("Agent ({caller}) {method} failed: {e}"));
            }
        }
    }

    fn apply_agent_effect(&mut self, effect: AgentEffectView) {
        match effect {
            AgentEffectView::Launch(app) => self.launch(&app),
            AgentEffectView::OpenDrawer => {
                self.menu = None;
                self.open_folder = None;
                self.home_options = false;
                self.open_drawer();
            }
            AgentEffectView::GoHome => self.reset_to_home(),
            AgentEffectView::OpenSettings => {
                self.menu = None;
                self.open_folder = None;
                self.query.clear();
                self.search_focused = false;
                platform::hide_keyboard();
                self.screen = Screen::Settings;
            }
            AgentEffectView::DeleteWidget(id) => platform::delete_widget(id),
        }
    }

    /// One-step undo of the last mutating agent request: restore
    /// the whole snapshot (layout, settings, gestures, cards),
    /// persist, and resync. Single level by design; the snapshot
    /// is consumed.
    fn undo_agent_change(&mut self) {
        let Some(undo) = self.agent_undo.take() else {
            return;
        };
        let description = undo.description.clone();
        self.layout = undo.layout;
        // Restored placements have not been verified against
        // their native views in this state: placeholders first.
        self.widget_visibility.clear();
        self.widget_errors.clear();
        self.settings = undo.settings;
        self.gestures = undo.gestures;
        self.agent_cards = undo.cards;
        self.after_layout_change();
        self.save_gestures();
        self.save_agent_cards();
        // Icon/badge settings may have reverted with the snapshot.
        self.refresh_icons();
        self.refresh_badges();
        self.sync_widget_overlay();
        self.agent_last_action = None;
        self.set_status(format!("Agent change undone: {description}"));
    }

    fn remove_agent_card(&mut self, id: &str) {
        agent_cards_remove(&mut self.agent_cards, id);
        self.save_agent_cards();
        self.sync_widget_overlay();
    }

    fn run_agent_card_action(&mut self, card_id: &str, action: &AgentCardActionView) {
        match action {
            AgentCardActionView::Launch {
                package,
                class,
                profile,
            } => match AppId::new(package.clone(), class.clone(), ProfileId(*profile)) {
                Ok(app) => self.launch(&app),
                Err(_) => self.set_status("Card action target is not a valid app"),
            },
            AgentCardActionView::OpenDrawer => {
                self.menu = None;
                self.open_folder = None;
                self.open_drawer();
            }
            AgentCardActionView::GoHome => self.reset_to_home(),
            AgentCardActionView::OpenSettings => {
                self.query.clear();
                self.search_focused = false;
                platform::hide_keyboard();
                self.screen = Screen::Settings;
            }
            AgentCardActionView::Dismiss => self.remove_agent_card(card_id),
        }
    }

    /// Wallpaper parallax between pages, gated on reduced motion
    /// (G15): while reduced, the wallpaper stays centred instead
    /// of sliding on every page change.
    fn sync_wallpaper_offset(&mut self) {
        let x = if self.motion_reduced() {
            0.5
        } else {
            self.wallpaper_x()
        };
        // Dedupe so render/poll can call this freely; the
        // periodic force-resync in `poll_platform` clears the
        // cache, covering activity recreation / wallpaper-picker
        // returns where the system side may have reset the
        // offset while our last-sent value looks unchanged.
        // (Previously nothing synced at startup or on return to
        // Home at all.)
        if self.last_wallpaper_offset != Some(x) {
            self.last_wallpaper_offset = Some(x);
            self.wallpaper_syncs += 1;
            platform::set_wallpaper_offset(x);
        }
    }

    /// Open Apps: one surface, search field on top, all apps
    /// below; typing filters. Fresh open starts unfiltered at the
    /// top, keyboard down until the field is tapped.
    fn open_drawer(&mut self) {
        self.finish_startup_now();
        self.screen = Screen::Drawer;
        self.query.clear();
        self.search_focused = false;
        self.drawer_offset.set(0.0);
    }

    /// HOME always lands on the home screen (first page), whatever
    /// surface was open: Apps/search, Settings, folders, menus.
    fn reset_to_home(&mut self) {
        self.screen = Screen::Home;
        self.page = 0;
        self.page_offset = 0.0;
        self.query.clear();
        self.search_focused = false;
        self.menu = None;
        self.open_folder = None;
        self.rename_folder = None;
        self.widget_menu = None;
        self.alias_edit = None;
        self.home_options = false;
        self.quick_open = false;
        self.move_mode = None;
        self.drag = None;
        self.long_press = None;
        self.close_widget_editor();
        platform::hide_keyboard();
        self.sync_wallpaper_offset();
    }

    /// Effective core action for a gesture slot: when the quick
    /// menu owns the slot but its core action is `None`, a
    /// non-`None` sentinel arms the recognizers (pan decision,
    /// double-tap and long-press checks all gate on the core
    /// action); `run_gesture_action` intercepts by slot before
    /// the sentinel can run. Placeholder until core grows a
    /// quick-menu `GestureAction`.
    fn effective_gesture(&self, slot: QuickGesture, configured: GestureAction) -> GestureAction {
        if self.shell_prefs.quick_gesture == slot && configured == GestureAction::None {
            GestureAction::HomeOptions
        } else {
            configured
        }
    }

    /// Page slide / wallpaper parallax gate: reduce-motion or
    /// low-end mode both stop non-essential motion.
    fn motion_reduced(&self) -> bool {
        self.shell_prefs.reduce_motion || self.shell_prefs.low_end
    }

    /// Open the quick-access menu. Instant by construction: pins
    /// are shell prefs, command pins need no enumeration, app
    /// pins read the already-enumerated app map/icons.
    fn open_quick_menu(&mut self) {
        self.menu = None;
        self.home_options = false;
        self.open_folder = None;
        self.rename_folder = None;
        self.quick_open = true;
        self.overlay_opened_at = Some(Instant::now());
        self.menu_scroll.set_offset(point(px(0.0), px(0.0)));
        platform::hide_keyboard();
        self.search_focused = false;
    }

    /// Remove one quick pin (long-press in the quick menu, or the
    /// app-menu toggle). Persisted immediately.
    fn remove_quick_pin(&mut self, pin: &str) {
        if let Some(index) = self.shell_prefs.quick_pins.iter().position(|p| p == pin) {
            self.shell_prefs.quick_pins.remove(index);
            self.quick_pin_removed_at = Some(Instant::now());
            self.save_shell_prefs();
            self.set_status("Removed from quick menu");
        }
    }

    /// Pin/unpin an app in the quick menu (Apps long-press menu).
    fn toggle_quick_pin_app(&mut self, app: &AppId) {
        let pin = app_quick_pin_id(app);
        if self.shell_prefs.quick_pins.contains(&pin) {
            self.remove_quick_pin(&pin);
        } else if self.shell_prefs.quick_pins.len() >= MAX_QUICK_PINS {
            self.set_status(format!(
                "Quick menu is full ({MAX_QUICK_PINS} pins) — long-press a pin to remove it"
            ));
        } else {
            self.shell_prefs.quick_pins.push(pin);
            self.save_shell_prefs();
            self.set_status("Pinned to quick menu");
        }
    }

    /// Launch the first enumerated personal-profile app whose
    /// package is in `packages`; `false` when none is installed.
    fn launch_known_package(&mut self, packages: &[&str]) -> bool {
        let app = packages.iter().find_map(|package| {
            self.apps
                .keys()
                .find(|a| a.package == *package && a.profile == ProfileId::PERSONAL)
                .cloned()
        });
        match app {
            Some(app) => {
                self.launch(&app);
                true
            }
            None => false,
        }
    }

    /// Dispatch one bridge command by name. This worktree has no
    /// generic platform command channel and this track is
    /// shell-only, so commands the shell can already honour
    /// (Settings pages, search, copy, launching an installed
    /// calculator/camera) run here; the rest are placeholders
    /// that record the exact command name in diagnostics and say
    /// so in the status toast. The platform track aligns by
    /// implementing: `quick_torch`, `quick_camera`,
    /// `quick_calculator`, `open_settings_page:<page>`,
    /// `web_search:<query>`, `set_alarm[:HH:MM]`,
    /// `set_timer[:seconds]`, `copy_text:<text>`, `open_search`.
    fn dispatch_bridge_command(&mut self, command: &str) {
        self.diag(format!("bridge command {command}"));
        match command {
            "quick_calculator" => {
                if platform::open_calculator().is_err()
                    && !self.launch_known_package(&[
                        "com.google.android.calculator",
                        "com.android.calculator2",
                        "org.lineageos.calculator",
                        "com.sec.android.app.popupcalculator",
                    ])
                {
                    self.set_status("Calculator isn't available");
                }
            }
            "quick_camera" => {
                if platform::open_camera(false).is_err()
                    && !self.launch_known_package(&[
                        "com.google.android.GoogleCamera",
                        "com.android.camera2",
                        "com.android.camera",
                        "org.lineageos.snap",
                        "com.sec.android.app.camera",
                    ])
                {
                    self.set_status("Camera isn't available");
                }
            }
            "quick_torch" => match platform::torch_toggle() {
                Ok(on) => self.set_status(if on { "Torch on" } else { "Torch off" }),
                Err(e) => self.set_status(format!("Torch unavailable: {e}")),
            },
            "open_search" => {
                self.open_drawer();
                self.search_focused = true;
                platform::show_keyboard();
            }
            _ => {
                if let Some(page) = command.strip_prefix("open_settings_page:") {
                    self.open_settings_page(page, command);
                } else if let Some(text) = command.strip_prefix("copy_text:") {
                    // Existing clipboard bridge (named for
                    // diagnostics); the platform track renames /
                    // generalises it. User-initiated copy only.
                    match platform::copy_diagnostics(text) {
                        Ok(()) => self.set_status(format!("Copied {text}")),
                        Err(e) => self.set_status(format!("Copy failed: {e}")),
                    }
                } else if let Some(term) = command.strip_prefix("web_search:") {
                    // Tap-only: browser/handler intent, rustyhome
                    // itself has no INTERNET permission.
                    if let Err(e) = platform::web_search(term, None) {
                        self.set_status(format!("Web search unavailable: {e}"));
                    }
                } else if let Some(number) = command.strip_prefix("dial:") {
                    if let Err(e) = platform::dial(number) {
                        self.set_status(format!("Dialer unavailable: {e}"));
                    }
                } else if let Some(number) = command.strip_prefix("message:") {
                    if let Err(e) = platform::message(number, "") {
                        self.set_status(format!("Messaging unavailable: {e}"));
                    }
                } else if command == "set_alarm" || command.starts_with("set_alarm:") {
                    let parsed = command.strip_prefix("set_alarm:").and_then(|t| {
                        let (h, m) = t.split_once(':')?;
                        Some((h.parse::<u32>().ok()?, m.parse::<u32>().ok()?))
                    });
                    let result = match parsed {
                        Some((h, m)) => platform::set_alarm(h, m, ""),
                        None => platform::show_alarms().map(|()| String::new()),
                    };
                    match result {
                        Ok(detail) if detail.starts_with("fallback") => {
                            self.set_status("Clock app opened; alarm not set automatically")
                        }
                        Ok(_) => {}
                        Err(e) => self.set_status(format!("Alarm unavailable: {e}")),
                    }
                } else if command == "set_timer" || command.starts_with("set_timer:") {
                    let parsed = command
                        .strip_prefix("set_timer:")
                        .and_then(|t| t.parse::<u32>().ok());
                    let result = match parsed {
                        Some(seconds) => platform::set_timer(seconds, ""),
                        None => platform::show_timers().map(|()| String::new()),
                    };
                    match result {
                        Ok(detail) if detail.starts_with("fallback") => {
                            self.set_status("Clock app opened; timer not started automatically")
                        }
                        Ok(_) => {}
                        Err(e) => self.set_status(format!("Timer unavailable: {e}")),
                    }
                } else {
                    self.set_status("That action isn't available yet");
                }
            }
        }
    }

    /// `open_settings_page:<page>`: rustyhome pages open Settings
    /// filtered to that section (the filter is visible and
    /// clearable); unknown pages are system-settings placeholders
    /// for the platform track.
    fn open_settings_page(&mut self, page: &str, command: &str) {
        let filter = match page {
            "main" | "home" => Some(""),
            "diagnostics" => {
                self.menu = None;
                self.quick_open = false;
                self.screen = Screen::Diagnostics;
                self.search_focused = false;
                platform::hide_keyboard();
                return;
            }
            "widgets" => {
                self.quick_open = false;
                self.open_widgets();
                return;
            }
            "gestures" | "quick-menu" => Some("gestures"),
            "accessibility" => Some("accessibility"),
            "performance" | "low-end" => Some("performance"),
            "search" | "apps" => Some("search"),
            "backup" => Some("backup"),
            "agent" => Some("agent"),
            "profiles" => Some("profiles"),
            _ => None,
        };
        match filter {
            Some(filter) => {
                self.menu = None;
                self.quick_open = false;
                self.open_folder = None;
                self.query = filter.to_string();
                self.search_focused = false;
                platform::hide_keyboard();
                self.screen = Screen::Settings;
            }
            None => {
                // System settings pages (wifi, battery, ...) via
                // platform intent; unknown names stay honest.
                match platform::open_settings_page(page) {
                    Ok(_) => {
                        self.menu = None;
                        self.quick_open = false;
                    }
                    Err(_) => {
                        self.diag(format!("bridge command {command}: no shell page"));
                        self.set_status(format!("Settings page “{page}” isn't available"));
                    }
                }
            }
        }
    }

    /// `anchor` is the touch point that triggered the gesture,
    /// used to place the home-options popup next to it. `slot`
    /// names the gesture that fired, so a quick-menu-owned slot
    /// opens the quick menu instead of its core action.
    fn refresh_feed_providers(&mut self) {
        let before = self.feed_providers.len();
        let was_loaded = self.feed_providers_loaded;
        self.feed_providers = platform::feed_providers();
        self.feed_providers_loaded = true;
        if !was_loaded || self.feed_providers.len() != before {
            self.diag(format!(
                "feed providers refreshed: {} found",
                self.feed_providers.len()
            ));
        }
        // A stale "not installed" error must not outlive the
        // provider appearing in the list.
        if let Some(package) = self.shell_prefs.feed_provider.clone() {
            if self.feed_providers.iter().any(|p| p.package == package)
                && self
                    .feed_last_error
                    .as_deref()
                    .is_some_and(|e| e.contains("not installed"))
            {
                self.feed_last_error = None;
                self.feed_last_failure_stage = None;
            }
        }
    }

    /// Forget binding state (provider switch / Off). The Java
    /// side unbinds the old connection on the next bind/unbind.
    fn reset_feed_binding_state(&mut self) {
        self.feed_bound_package.clear();
        self.feed_connected = false;
        self.feed_pending_open = false;
        self.feed_pending_explicit = false;
        self.feed_bind_started_at = None;
        self.feed_overlay_present = false;
        self.feed_last_progress = 0.0;
        self.feed_open = false;
    }

    /// Record a panel-path failure with its stage, for the
    /// Settings status line, diagnostics and the hint panel.
    fn record_feed_failure(&mut self, stage: &str, reason: String) {
        self.diag(format!("feed failure stage={stage}: {reason}"));
        self.feed_last_failure_stage = Some(stage.to_string());
        self.feed_last_error = Some(reason);
    }

    fn feed_provider_installed(&self, package: &str) -> bool {
        self.feed_providers.iter().any(|p| p.package == package)
    }

    /// Degrade a panel-path failure visibly: explicit waiting
    /// opens the provider's own activity, swipe/open failures
    /// offer it in the hint panel, background failures only
    /// update status. `stage`/`reason` must already be recorded.
    fn degrade_feed_failure(&mut self, explicit_pending: bool, user_waiting: bool) {
        let Some(package) = self.shell_prefs.feed_provider.clone() else {
            return;
        };
        let installed = self.feed_provider_installed(&package);
        match feed_fallback_decision(explicit_pending, user_waiting, installed) {
            FeedFallback::OpenApp => self.open_feed_fallback_app(),
            FeedFallback::OfferHint => {
                self.feed_hint = true;
                if let Some(error) = self.feed_last_error.clone() {
                    self.set_status(format!("Feed panel unavailable: {error}"));
                }
            }
            FeedFallback::StatusOnly => {
                if let Some(error) = self.feed_last_error.clone() {
                    self.set_status(format!(
                        "Feed unavailable: {error} \u{2014} swipe right or Settings \u{2192} Feed \u{2192} Open feed to retry"
                    ));
                }
            }
        }
    }

    /// Launch the selected provider's own activity
    /// (rustyfeed: dev.rustyhome.feed/.MainActivity) as the
    /// fallback when the -1 panel path fails. Visible either
    /// way: success names the stage it degraded from, failure
    /// records stage=fallback and shows the hint panel.
    fn open_feed_fallback_app(&mut self) {
        let package = self
            .shell_prefs
            .feed_provider
            .clone()
            .unwrap_or_else(|| platform::DEFAULT_FEED_PACKAGE.to_string());
        let from_stage = self
            .feed_last_failure_stage
            .clone()
            .unwrap_or_else(|| "unavailable".to_string());
        match platform::feed_open_fallback(&package) {
            Ok(()) => {
                self.feed_hint = false;
                self.feed_pending_open = false;
                self.feed_pending_explicit = false;
                self.diag(format!(
                    "feed fallback: opened {package} activity (panel stage={from_stage})"
                ));
                self.set_status(format!(
                    "Feed panel unavailable (stage: {from_stage}) \u{2014} opened the {package} app instead"
                ));
            }
            Err(e) => {
                self.record_feed_failure(
                    "fallback",
                    format!("fallback activity for {package} failed: {e}"),
                );
                self.feed_hint = true;
                self.set_status(format!(
                    "Feed unavailable and fallback app could not open: {e}"
                ));
            }
        }
    }

    /// Bind the chosen provider if installed; returns true when
    /// a bind was started/already bound (connection completes
    /// asynchronously — see `feed_connected`). Missing companion
    /// -> install hint panel, never a silent dead swipe.
    fn ensure_feed_bound(&mut self) -> bool {
        self.ensure_feed_bound_mode(true)
    }

    /// Eager bind at shell start/resume/package events: same as
    /// `ensure_feed_bound` but never shows the hint panel or a
    /// toast unprompted; the reason still lands in
    /// `feed_last_error` + diagnostics for Settings.
    fn ensure_feed_bound_quiet(&mut self) -> bool {
        self.ensure_feed_bound_mode(false)
    }

    fn ensure_feed_bound_mode(&mut self, user_initiated: bool) -> bool {
        let Some(package) = self.shell_prefs.feed_provider.clone() else {
            return false;
        };
        if self.feed_bound_package == package {
            if self.feed_connected {
                // Connected is not enough: the activity window
                // may have been recreated since attach (new
                // token), leaving the panel attached to a dead
                // window. Re-attach if stale; on failure fall
                // through to a fresh bind below.
                match platform::feed_reattach() {
                    Ok(()) => return true,
                    Err(e) => {
                        self.record_feed_failure(
                            "reattach",
                            format!("window re-attach failed: {e}; rebinding"),
                        );
                        self.feed_connected = false;
                        self.feed_bound_package.clear();
                        self.feed_bind_started_at = None;
                    }
                }
            } else if !feed_connect_timed_out(self.feed_bind_started_at.map(|at| at.elapsed())) {
                return true; // bind in flight, still within budget
            } else {
                // Bind never connected (provider process died
                // loading, e.g. its .so failed): do not trust
                // the stale bound state forever — rebind.
                self.record_feed_failure(
                    "connect_timeout",
                    "provider did not connect in time; rebinding".to_string(),
                );
                self.feed_bound_package.clear();
                self.feed_bind_started_at = None;
            }
        }
        if feed_needs_provider_refresh(self.feed_providers_loaded, &self.feed_providers, &package) {
            self.refresh_feed_providers();
        }
        let Some(provider) = self
            .feed_providers
            .iter()
            .find(|p| p.package == package)
            .cloned()
        else {
            let reason = format!("{package} is not installed (no WINDOW_OVERLAY provider found)");
            if self.feed_last_error.as_deref() != Some(reason.as_str()) {
                self.record_feed_failure("not_installed", reason);
            } else {
                self.feed_last_failure_stage = Some("not_installed".to_string());
            }
            if user_initiated {
                self.feed_hint = true;
            }
            return false;
        };
        match platform::feed_bind(&provider.package, &provider.class) {
            Ok(()) => {
                self.feed_bound_package = package;
                self.feed_connected = false;
                self.feed_bind_started_at = Some(Instant::now());
                // Keep any previous failure stage until connect
                // actually succeeds; clearing it here hid the
                // stage that killed the last attempt.
                self.diag(format!(
                    "feed bind {} (waiting for connect)",
                    provider.package
                ));
                true
            }
            Err(e) => {
                self.feed_connected = false;
                self.feed_bind_started_at = None;
                let stage = if e.contains("reattach") {
                    "reattach"
                } else {
                    "bind"
                };
                let reason = format!("bind to {} failed: {e}", provider.package);
                if self.feed_last_error.as_deref() != Some(reason.as_str()) {
                    self.record_feed_failure(stage, reason);
                } else {
                    self.feed_last_failure_stage = Some(stage.to_string());
                }
                if user_initiated {
                    self.set_status(format!("Feed provider unavailable: {e}"));
                }
                false
            }
        }
    }

    /// Open the feed now, or queue the intent until the provider
    /// connects (swipe threshold). Failures degrade visibly:
    /// hint panel offering the provider's own activity.
    fn request_feed_open(&mut self) {
        self.request_feed_open_mode(false);
    }

    /// Settings "Open feed now": same panel path, but a panel
    /// failure (bind/open/died/null-binding/connect timeout)
    /// opens the provider's own activity directly instead of
    /// leaving the tap dead.
    fn request_feed_open_explicit(&mut self) {
        self.request_feed_open_mode(true);
    }

    fn request_feed_open_mode(&mut self, explicit: bool) {
        let Some(package) = self.shell_prefs.feed_provider.clone() else {
            self.set_status("Feed is off \u{2014} pick a provider in Settings \u{2192} Feed");
            return;
        };
        if !self.ensure_feed_bound() {
            // Bind/not-installed failure already recorded with
            // its stage; degrade instead of a dead tap/swipe.
            let installed = self.feed_provider_installed(&package);
            if explicit && installed {
                self.open_feed_fallback_app();
            } else if !installed {
                self.feed_hint = true;
            } else {
                self.degrade_feed_failure(false, true);
            }
            return;
        }
        match feed_open_action(
            true,
            !self.feed_bound_package.is_empty(),
            self.feed_connected,
        ) {
            FeedOpenAction::OpenNow => match platform::feed_open() {
                Ok(()) => {
                    self.feed_open = true;
                    self.feed_pending_open = false;
                    self.feed_pending_explicit = false;
                    self.diag("feed open".into());
                }
                Err(e) => {
                    let stage = if e.contains("reattach") {
                        "reattach"
                    } else {
                        "open"
                    };
                    self.record_feed_failure(stage, format!("open failed: {e}"));
                    self.feed_connected = false;
                    self.feed_bound_package.clear();
                    self.feed_bind_started_at = None;
                    if explicit {
                        // The user explicitly asked for the feed:
                        // reach it via the provider activity now
                        // rather than a reconnect loop.
                        self.open_feed_fallback_app();
                    } else {
                        // Swipe: queue and rebind once instead of
                        // a dead swipe; a second failure (event /
                        // timeout) offers the fallback in the hint.
                        self.feed_pending_open = true;
                        self.feed_pending_explicit = false;
                        if self.ensure_feed_bound_quiet() {
                            self.set_status(
                                "Feed reconnecting\u{2026} will open when the provider is ready",
                            );
                        } else {
                            self.feed_pending_open = false;
                            self.degrade_feed_failure(false, true);
                        }
                    }
                }
            },
            FeedOpenAction::QueueUntilConnected => {
                self.feed_pending_open = true;
                self.feed_pending_explicit = explicit;
                if self.feed_bind_started_at.is_none() {
                    self.feed_bind_started_at = Some(Instant::now());
                }
                self.diag("feed open queued until provider connects".into());
                self.set_status("Feed connecting\u{2026} will open when the provider is ready");
            }
            FeedOpenAction::Unavailable => {}
        }
    }

    /// Queued-open connect timeout, checked from poll_platform:
    /// no connect within FEED_CONNECT_TIMEOUT degrades to the
    /// fallback activity (explicit) or the hint offer (swipe),
    /// with stage=connect_timeout in the status line.
    fn check_feed_connect_timeout(&mut self) -> bool {
        if !self.feed_pending_open || self.feed_connected {
            return false;
        }
        if !feed_connect_timed_out(self.feed_bind_started_at.map(|at| at.elapsed())) {
            return false;
        }
        let explicit = self.feed_pending_explicit;
        self.feed_pending_open = false;
        self.feed_pending_explicit = false;
        self.feed_bound_package.clear();
        self.feed_bind_started_at = None;
        self.record_feed_failure(
            "connect_timeout",
            "provider did not connect in time".to_string(),
        );
        self.degrade_feed_failure(explicit, true);
        true
    }

    fn close_feed(&mut self) {
        self.feed_pending_open = false;
        self.feed_pending_explicit = false;
        if self.feed_open {
            let _ = platform::feed_close();
            self.feed_open = false;
        }
        self.feed_hint = false;
    }

    fn run_gesture_action(
        &mut self,
        action: GestureAction,
        anchor: Option<(f32, f32)>,
        slot: Option<QuickGesture>,
    ) {
        if slot.is_some()
            && slot == Some(self.shell_prefs.quick_gesture)
            && self.shell_prefs.quick_gesture != QuickGesture::Off
        {
            self.open_quick_menu();
            return;
        }
        match action {
            GestureAction::None => {}
            GestureAction::OpenDrawer => self.open_drawer(),
            GestureAction::Notifications => {
                if let Err(e) = platform::expand_notifications() {
                    self.set_status(format!("Notifications unavailable: {e}"));
                }
            }
            GestureAction::OpenSettings => self.screen = Screen::Settings,
            GestureAction::HomeOptions => {
                self.home_options = true;
                self.home_options_anchor = anchor.map(AnchorRect::point);
                self.overlay_opened_at = Some(Instant::now());
                self.menu_scroll.set_offset(point(px(0.0), px(0.0)));
            }
            GestureAction::AddWidget => {
                self.open_widgets();
            }
            GestureAction::QuickAccess => self.open_quick_menu(),
            GestureAction::Search => {
                self.open_drawer();
                self.search_focused = true;
                platform::show_keyboard();
            }
            GestureAction::Torch => self.dispatch_bridge_command("quick_torch"),
            GestureAction::Camera => self.dispatch_bridge_command("quick_camera"),
            GestureAction::Calculator => self.dispatch_bridge_command("quick_calculator"),
            GestureAction::Sleep => match platform::lock_screen() {
                Ok(()) => {}
                Err(e) => self.set_status(format!("Sleep unavailable: {e}")),
            },
            GestureAction::NextPage => self.next_page_or_hint(),
            GestureAction::PreviousPage => {
                if self.page > 0 {
                    let prev = self.page - 1;
                    self.set_page(prev);
                }
            }
        }
    }

    /// Non-primary profiles (work, Private Space, clone) as
    /// `(profile, paused, label)`, from `listProfiles` so a paused
    /// profile with no enumerated apps still gets a resume row.
    /// A locked Private Space with a hidden entrypoint gets no
    /// row at all (`profile_row_visible`). Falls back to the app
    /// enumeration when the profile list is unavailable (host
    /// build / older bridge); locked rows are never enumerated,
    /// so the fallback cannot resurrect one.
    fn managed_profiles(&self) -> Vec<(ProfileId, bool, String)> {
        if !self.profiles.is_empty() {
            let mut profiles: Vec<(ProfileId, bool, String)> = self
                .profiles
                .iter()
                .filter(|p| !p.is_primary && profile_row_visible(p))
                .map(|p| {
                    (
                        ProfileId(p.profile_id),
                        p.is_quiet,
                        self.profile_label(ProfileId(p.profile_id)),
                    )
                })
                .collect();
            profiles.sort_by_key(|(id, _, _)| id.0);
            // Disambiguate duplicate labels (two work profiles).
            let mut seen: HashMap<String, usize> = HashMap::new();
            for (_, _, label) in &mut profiles {
                *seen.entry(label.clone()).or_default() += 1;
            }
            for (id, _, label) in &mut profiles {
                if seen.get(label).copied().unwrap_or(0) > 1 {
                    *label = format!("{label} {}", id.0);
                }
            }
            return profiles;
        }
        let mut profiles: Vec<(ProfileId, bool, String)> = Vec::new();
        for (app, info) in &self.apps {
            if !info.managed {
                continue;
            }
            match profiles.iter_mut().find(|(id, _, _)| *id == app.profile) {
                Some((_, paused, _)) => *paused = *paused && info.quiet,
                None => profiles.push((app.profile, info.quiet, "Work profile".to_string())),
            }
        }
        profiles.sort_by_key(|(id, _, _)| id.0);
        profiles
    }

    fn toggle_profile_paused(&mut self, profile: ProfileId, paused: bool) {
        let label = self.profile_label(profile);
        match platform::set_profile_quiet(profile.0, !paused) {
            Ok(pending) => {
                self.profile_change_pending = pending;
                self.refresh_profiles();
                self.reload_apps();
                self.prune_layout();
                // Pause/resume changes sweep eligibility (quiet
                // profiles contribute no shortcuts).
                self.refresh_shortcut_sweep();
                self.pin_home_icons();
                self.set_status(if pending {
                    format!(
                        "{label} {} needs system confirmation",
                        if paused { "resume" } else { "pause" }
                    )
                } else if paused {
                    format!("{label} resumed")
                } else {
                    format!("{label} paused")
                });
            }
            Err(e) => self.set_status(format!("{label} toggle failed: {e}")),
        }
    }

    /// True when `pos` is on an empty home/dock cell (no placement,
    /// no widget) — the target area for double-tap / long-press
    /// empty-space gestures.
    /// Any modal overlay open in state (render shows only the
    /// topmost). Touch gestures for the covered screen must not
    /// fire through a modal either, not just TalkBack traversal.
    fn modal_flags(&self) -> ModalFlags {
        ModalFlags {
            agent_prompt: self.agent_pending.is_some(),
            quick_menu: self.quick_open,
            home_options: self.home_options,
            alias_editor: self.alias_edit.is_some(),
            rebind_prompt: self.rebind_prompt_open && !self.pending_rebind.is_empty(),
            pin_prompt: self.pin_prompt.is_some(),
            widget_menu: self.widget_menu.is_some(),
            menu: self.menu.is_some(),
            folder: self.open_folder.is_some(),
        }
    }

    fn modal_open(&self) -> bool {
        topmost_modal(self.modal_flags()).is_some()
    }

    /// The scrollable list a touch pan starting at `pos` drives,
    /// if any: the topmost modal's list when a modal is open
    /// (the popup menus), else the current screen's list.
    /// On Home only the agent-cards strip is a list; the rest of
    /// Home is gesture territory. A pan starting on the scrim
    /// around a popup drives nothing — the popup is small now,
    /// so swiping empty space must not scroll its list.
    fn current_list_kind(&self, pos: (f32, f32)) -> Option<ListKind> {
        match topmost_modal(self.modal_flags()) {
            Some(layer) if is_popup_layer(layer) => {
                return match self.popup_bounds.get() {
                    Some(bounds) if !bounds.contains(pos) => None,
                    _ => Some(ListKind::Menu),
                };
            }
            Some(_) => return None,
            None => {}
        }
        match self.screen {
            Screen::Drawer => Some(ListKind::Drawer),
            // Diagnostics reuses the Settings scroll handle/list.
            Screen::Settings | Screen::Diagnostics => Some(ListKind::Settings),
            Screen::Widgets => Some(ListKind::Widgets),
            Screen::OverridePicker => Some(ListKind::Override),
            Screen::Home => {
                if agent_cards_len(&self.agent_cards) > 0 && pos.1 < self.grid_top() {
                    Some(ListKind::AgentCards)
                } else {
                    None
                }
            }
        }
    }

    /// GPUI handle for the lists that still use overflow
    /// containers. Drawer has none (shell-owned offset); callers
    /// must special-case it before reaching here.
    fn list_scroll_handle(&self, kind: ListKind) -> ScrollHandle {
        match kind {
            ListKind::Drawer => self.settings_scroll.clone(), // unreachable by contract
            ListKind::Settings => self.settings_scroll.clone(),
            ListKind::Widgets => self.widgets_scroll.clone(),
            ListKind::Override => self.override_scroll.clone(),
            ListKind::Menu => self.menu_scroll.clone(),
            ListKind::AgentCards => self.agent_cards_scroll.clone(),
        }
    }

    fn list_offset(&self, kind: ListKind) -> f32 {
        match kind {
            ListKind::Drawer => self.drawer_offset.get(),
            _ => f32::from(self.list_scroll_handle(kind).offset().y),
        }
    }

    fn list_min_offset(&self, kind: ListKind) -> f32 {
        match kind {
            // Exact stored geometry; no GPUI max_offset exists
            // for Apps anymore (and the one that did was the bug).
            ListKind::Drawer => {
                scroll_min_offset(self.drawer_content_h.get(), self.drawer_view_h.get(), 0.0)
            }
            _ => -f32::from(self.list_scroll_handle(kind).max_offset().y).max(0.0),
        }
    }

    /// Drive a list to the absolute offset for `total_dy` of
    /// finger travel from `start_offset`. Returns the new offset.
    fn drive_list_scroll(&mut self, kind: ListKind, start_offset: f32, total_dy: f32) -> f32 {
        let new_offset = list_scroll_offset(start_offset, total_dy, self.list_min_offset(kind));
        if kind == ListKind::Drawer {
            self.drawer_offset.set(new_offset);
        } else {
            self.list_scroll_handle(kind)
                .set_offset(point(px(0.0), px(new_offset)));
        }
        new_offset
    }

    fn is_empty_home_pos(&self, pos: (f32, f32)) -> bool {
        if self.screen != Screen::Home || self.modal_open() {
            return false;
        }
        // The onboarding card overlays the top of the grid area
        // geometrically; don't treat its taps as empty-space.
        if !self.home_held && !self.onboarding_dismissed {
            return false;
        }
        match self.loc_at(pos) {
            Some(loc) => {
                self.placement_at(loc).is_none()
                    && match loc {
                        Loc::Home { page, col, row } => {
                            self.layout.widget_at(page, col, row).is_none()
                        }
                        Loc::Dock { .. } => true,
                    }
            }
            None => false,
        }
    }

    fn reload_apps(&mut self) {
        self.refresh_profiles();
        match platform::load_apps() {
            Ok(entries) => {
                let mut apps = HashMap::new();
                for e in entries {
                    // Locked Private Space is never enumerated by
                    // the bridge; drop any row that claims to be
                    // locked (or belongs to a locked profile)
                    // anyway, so it cannot be shown or searched.
                    if e.is_locked
                        || (e.is_private && e.is_quiet)
                        || self.profile_is_locked(ProfileId(e.profile_id))
                    {
                        continue;
                    }
                    let Ok(app) =
                        AppId::new(e.package.clone(), e.class.clone(), ProfileId(e.profile_id))
                    else {
                        continue;
                    };
                    let info = AppInfo {
                        key: e.key,
                        label: e.label,
                        managed: e.is_managed,
                        quiet: e.is_quiet,
                        private: e.is_private,
                        locked: e.is_locked,
                        version_code: e.version_code,
                        last_update_ms: e.last_update_ms,
                        first_install_ms: e.first_install_ms,
                    };
                    // Icon: enumeration PNG -> memory cache (pinned later
                    // for home/dock) + disk cache for next cold start.
                    let key = icon_key(&app, &info, &self.settings);
                    let png = if !e.icon_png.is_empty() {
                        e.icon_png
                    } else if let Some(disk) = &self.disk_cache {
                        disk.get(&key).unwrap_or_default()
                    } else {
                        Vec::new()
                    };
                    if !png.is_empty() {
                        if let Some(disk) = &self.disk_cache {
                            if disk.get(&key).is_none() {
                                let _ = disk.put(&key, &png);
                            }
                        }
                        self.mem_cache.insert(key, png.clone(), false);
                        if let Some(icon) = decode_icon(&png) {
                            self.icons.insert(app.clone(), icon);
                        }
                    }
                    apps.insert(app, info);
                }
                apps.insert(settings_app(), synthetic_info("rustyhome Settings"));
                apps.insert(apps_app(), synthetic_info("Apps"));
                apps.insert(quick_app(), synthetic_info("Quick menu"));
                self.apps = apps;
                // Cached icon/menu-shortcut rows for apps that are
                // no longer enumerated (uninstalled, profile
                // locked/removed) must not outlive the enumeration.
                self.icons.retain(|app, _| self.apps.contains_key(app));
                self.shortcut_cache
                    .retain(|app, _| self.apps.contains_key(app));
                self.rebuild_index();
            }
            Err(e) => {
                // Settings/Apps must stay reachable even if
                // enumeration fails.
                self.apps
                    .insert(settings_app(), synthetic_info("rustyhome Settings"));
                self.apps.insert(apps_app(), synthetic_info("Apps"));
                self.apps.insert(quick_app(), synthetic_info("Quick menu"));
                self.rebuild_index();
                self.set_status(format!("Could not list apps: {e}"));
            }
        }
    }

    fn rebuild_index(&mut self) {
        let mut entries: Vec<rustyhome_core::model::AppEntry> = self
            .apps
            .iter()
            .map(|(app, info)| {
                rustyhome_core::model::AppEntry::new(app.clone(), info.label.clone())
            })
            .collect();
        self.aliases.apply_to_entries(&mut entries);
        // Searchable shortcuts, deduped by (app, id) in priority
        // order: pinned placements (labels known locally), then
        // the platform sweep (every enabled dynamic/manifest/
        // pinned shortcut, replaced wholesale on refresh), then
        // shortcuts fetched for app menus since the last sweep.
        // Locked-profile rows are excluded at every layer, and
        // the core index additionally drops shortcuts whose app
        // was not enumerated, so a locked profile cannot leak
        // back in through any of them.
        let mut shortcuts: Vec<ShortcutSearchEntry> = Vec::new();
        let mut seen: HashSet<(AppId, String)> = HashSet::new();
        let push_pinned = |sc: &ShortcutPlacement,
                           shortcuts: &mut Vec<ShortcutSearchEntry>,
                           seen: &mut HashSet<(AppId, String)>| {
            if self.profile_is_locked(sc.app.profile) {
                return;
            }
            if !seen.insert((sc.app.clone(), sc.shortcut_id.clone())) {
                return;
            }
            if let Ok(entry) =
                ShortcutSearchEntry::new(sc.app.clone(), sc.shortcut_id.clone(), sc.label.clone())
            {
                shortcuts.push(entry);
            }
        };
        for page in &self.layout.pages {
            for placement in page.cells.values() {
                if let Placement::Shortcut(sc) = placement {
                    push_pinned(sc, &mut shortcuts, &mut seen);
                }
            }
        }
        for placement in self.layout.dock.iter().flatten() {
            if let Placement::Shortcut(sc) = placement {
                push_pinned(sc, &mut shortcuts, &mut seen);
            }
        }
        shortcuts.extend(sweep_search_entries(
            &self.sweep_shortcuts,
            &self.apps,
            &self.profiles,
            &mut seen,
        ));
        for (app, app_shortcuts) in &self.shortcut_cache {
            if self.profile_is_locked(app.profile) || self.profile_is_quiet(app.profile) {
                continue;
            }
            for shortcut in app_shortcuts {
                if !seen.insert((app.clone(), shortcut.id.clone())) {
                    continue;
                }
                if let Ok(entry) = ShortcutSearchEntry::new(
                    app.clone(),
                    shortcut.id.clone(),
                    shortcut.label.clone(),
                ) {
                    shortcuts.push(entry);
                }
            }
        }
        let folders: Vec<FolderSearchEntry> = self
            .layout
            .folders
            .values()
            .map(FolderSearchEntry::from_folder)
            .collect();
        self.index = SearchIndex::build_with_extras(
            &entries,
            &shortcuts,
            &folders,
            self.settings.drawer_sort,
        );
    }

    /// Remove placements for apps confirmed gone. Apps in profiles
    /// that enumeration did not report at all (locked Private Space,
    /// paused profile) are kept — absence of evidence is not removal.
    fn prune_layout(&mut self) {
        let present_profiles: HashSet<ProfileId> = self.apps.keys().map(|a| a.profile).collect();
        let mut keep: HashSet<AppId> = self.apps.keys().cloned().collect();
        let mut collect = |p: &Placement| {
            let app = match p {
                Placement::App(app) => Some(app),
                Placement::Shortcut(sc) => Some(&sc.app),
                Placement::Folder(_) => None,
            };
            if let Some(app) = app {
                if !present_profiles.contains(&app.profile) {
                    keep.insert(app.clone());
                }
            }
        };
        for page in &self.layout.pages {
            for p in page.cells.values() {
                collect(p);
            }
        }
        for p in self.layout.dock.iter().flatten() {
            collect(p);
        }
        for folder in self.layout.folders.values() {
            for app in &folder.items {
                if !present_profiles.contains(&app.profile) {
                    keep.insert(app.clone());
                }
            }
        }
        let report = self.layout.prune_missing(&keep);
        if report.placements_removed > 0 || report.folder_items_removed > 0 {
            log::info!("rustyhome: pruned {report:?}");
            self.save();
        }
        if self.page >= self.layout.pages.len() {
            self.page = self.layout.pages.len() - 1;
        }
    }

    fn pin_home_icons(&mut self) {
        let mut pinned: HashSet<AppId> = HashSet::new();
        for page in &self.layout.pages {
            for p in page.cells.values() {
                match p {
                    Placement::App(a) => {
                        pinned.insert(a.clone());
                    }
                    Placement::Shortcut(sc) => {
                        pinned.insert(sc.app.clone());
                    }
                    Placement::Folder(id) => {
                        if let Some(f) = self.layout.folders.get(id) {
                            pinned.extend(f.items.iter().cloned());
                        }
                    }
                }
            }
        }
        for p in self.layout.dock.iter().flatten() {
            match p {
                Placement::App(a) => {
                    pinned.insert(a.clone());
                }
                Placement::Shortcut(sc) => {
                    pinned.insert(sc.app.clone());
                }
                Placement::Folder(_) => {}
            }
        }
        for app in pinned {
            if let Some(info) = self.apps.get(&app) {
                let key = icon_key(&app, info, &self.settings);
                self.mem_cache.set_pinned(&key, true);
            }
        }
    }

    fn label_of(&self, app: &AppId) -> String {
        let Some(info) = self.apps.get(app) else {
            return app.package.clone();
        };
        let kind = if info.private
            || self
                .profiles
                .iter()
                .any(|p| p.profile_id == app.profile.0 && p.is_private)
        {
            Some("private")
        } else if info.managed {
            Some("work")
        } else {
            None
        };
        match (kind, info.quiet) {
            (Some(kind), true) => format!("{} · {kind} · paused", info.label),
            (Some(kind), false) => format!("{} · {kind}", info.label),
            (None, _) => info.label.clone(),
        }
    }

    fn launch(&mut self, app: &AppId) {
        if !is_synthetic(app) {
            self.finish_startup_now();
        }
        if *app == settings_app() {
            self.menu = None;
            self.open_folder = None;
            self.query.clear();
            self.search_focused = false;
            platform::hide_keyboard();
            self.screen = Screen::Settings;
            return;
        }
        if *app == apps_app() {
            self.menu = None;
            self.open_folder = None;
            self.open_drawer();
            return;
        }
        if *app == quick_app() {
            self.open_quick_menu();
            return;
        }
        if let Some((last, at)) = &self.last_launch {
            if last == app && at.elapsed() < Duration::from_millis(600) {
                return; // double-tap debounce
            }
        }
        let Some(info) = self.apps.get(app) else {
            self.set_status("App not available (profile locked?)");
            return;
        };
        if info.quiet {
            self.set_status(format!("{} is paused (profile off)", info.label));
            return;
        }
        let key = info.key.clone();
        let label = info.label.clone();
        match platform::launch_app(&key) {
            Ok(()) => {
                self.record_launch(app);
                self.last_launch = Some((app.clone(), Instant::now()));
                self.menu = None;
                self.open_folder = None;
                self.screen = Screen::Home;
                self.query.clear();
                self.search_focused = false;
                platform::hide_keyboard();
            }
            Err(e) => self.set_status(format!("Could not launch {label}: {e}")),
        }
    }

    fn open_menu(&mut self, kind: &PressKind, anchor: Option<AnchorRect>) {
        self.overlay_opened_at = Some(Instant::now());
        self.menu_scroll.set_offset(point(px(0.0), px(0.0)));
        match kind {
            PressKind::App(app, source) => {
                let shortcuts = if is_synthetic(app)
                    || self.profile_is_locked(app.profile)
                    || self.profile_is_quiet(app.profile)
                {
                    Vec::new()
                } else {
                    self.apps
                        .get(app)
                        .map(|info| platform::shortcuts(&info.key))
                        .unwrap_or_default()
                };
                if !shortcuts.is_empty() {
                    // Feed unified search until the next sweep
                    // replaces the set wholesale (see rebuild_index).
                    self.shortcut_cache.insert(
                        app.clone(),
                        shortcuts
                            .iter()
                            .map(|sc| platform::Shortcut {
                                id: sc.id.clone(),
                                label: sc.label.clone(),
                            })
                            .collect(),
                    );
                    self.rebuild_index();
                }
                self.menu = Some(Menu {
                    title: self.label_of(app),
                    app: Some(app.clone()),
                    folder: None,
                    shortcut: None,
                    source: *source,
                    shortcuts,
                    anchor,
                });
            }
            PressKind::Folder(id, source) => {
                let title = self
                    .layout
                    .folders
                    .get(id)
                    .map(|f| f.name.clone())
                    .unwrap_or_else(|| "Folder".into());
                self.menu = Some(Menu {
                    title,
                    app: None,
                    folder: Some(*id),
                    shortcut: None,
                    source: *source,
                    shortcuts: Vec::new(),
                    anchor,
                });
            }
            PressKind::Shortcut(sc, source) => {
                self.menu = Some(Menu {
                    title: sc.label.clone(),
                    app: None,
                    folder: None,
                    shortcut: Some(sc.clone()),
                    source: *source,
                    shortcuts: Vec::new(),
                    anchor,
                });
            }
        }
    }

    /// Anchor rect for a menu opened on `kind`: the exact cell
    /// rect on home/dock, else a finger-sized box around the
    /// touch point (drawer/folder), else `None` (screen-reader
    /// opening with no known geometry — popup centres).
    fn anchor_for_kind(&self, kind: &PressKind, pos: Option<(f32, f32)>) -> Option<AnchorRect> {
        let source = match kind {
            PressKind::App(_, source)
            | PressKind::Folder(_, source)
            | PressKind::Shortcut(_, source) => *source,
        };
        match source {
            Source::Home(loc) => Some(self.cell_rect(loc)),
            Source::Drawer | Source::Folder(_) => pos.map(AnchorRect::point),
        }
    }

    /// On-screen rect of a home/dock cell, matching render and
    /// `loc_at` geometry (including the page-slide offset).
    fn cell_rect(&self, loc: Loc) -> AnchorRect {
        match loc {
            Loc::Home { col, row, .. } => AnchorRect {
                x: 16.0 + col as f32 * self.cell_w() + self.page_offset,
                y: self.grid_top() + row as f32 * self.cell_h(),
                w: self.cell_w(),
                h: self.cell_h(),
            },
            Loc::Dock { slot } => {
                let slot_w = (self.viewport.0 - 32.0) / self.layout.grid.dock_slots as f32;
                AnchorRect {
                    x: 16.0 + slot as f32 * slot_w,
                    y: self.dock_top(),
                    w: slot_w,
                    h: DOCK_H,
                }
            }
        }
    }

    /// On-screen rect of a placed widget (same geometry as the
    /// native overlay sync and the placeholder).
    fn widget_rect(&self, widget: &WidgetPlacement) -> AnchorRect {
        AnchorRect {
            x: 16.0 + widget.col as f32 * self.cell_w() + self.page_offset,
            y: self.grid_top() + widget.row as f32 * self.cell_h(),
            w: widget.span_cols as f32 * self.cell_w(),
            h: widget.span_rows as f32 * self.cell_h(),
        }
    }

    fn popup_placement_for(&self, anchor: Option<AnchorRect>, estimated_h: f32) -> PopupPlacement {
        popup_placement(
            anchor,
            self.viewport,
            self.insets.top,
            self.insets.bottom,
            estimated_h,
        )
    }

    /// Rough height of the app/shortcut/folder menu, for the
    /// popup above/below decision only (the card sizes to its
    /// content up to the placement cap and scrolls past it).
    /// Rows are 48dp plus the 4dp gap; long labels may wrap, so
    /// this can underestimate — the cap and scrolling absorb it.
    fn menu_estimated_h(&self, menu: &Menu) -> f32 {
        // Title, Move (tap destination), Close.
        let mut rows = 3.0;
        if let Some(app) = &menu.app {
            // Each shortcut gets a launch row and a pin row.
            rows += menu.shortcuts.len() as f32 * 2.0;
            if !is_synthetic(app) {
                rows += 3.0; // icon override, app info, uninstall
            }
            rows += 1.5; // current-aliases label + edit row
            rows += 1.0; // pin to quick menu
            rows += match menu.source {
                Source::Drawer => 1.0,
                Source::Home(Loc::Dock { .. }) => 2.0,
                Source::Home(Loc::Home { page, .. }) => {
                    if page > 0 {
                        3.0
                    } else {
                        2.0
                    }
                }
                Source::Folder(_) => 4.0,
            };
            if app.profile != ProfileId::PERSONAL {
                rows += 1.0; // pause/resume profile
            }
        }
        if menu.shortcut.is_some() {
            rows += 1.0;
            if matches!(menu.source, Source::Home(_)) {
                rows += 1.0;
            }
        }
        if menu.folder.is_some() {
            rows += 2.0;
            if matches!(menu.source, Source::Home(_)) {
                rows += 1.0;
            }
        }
        rows * 52.0 + 24.0
    }

    /// Tap on the scrim around an overlay: dismiss exactly the
    /// topmost layer, mirroring `handle_back` for that layer.
    /// The agent approval prompt is the exception — a capability
    /// decision needs an explicit Allow/Deny (Back denies), so
    /// an outside tap must not decide it.
    fn dismiss_overlay_scrim(&mut self, layer: ModalLayer) {
        if !scrim_tap_dismisses(self.overlay_opened_at, self.last_tap_down_at) {
            self.diag(format!(
                "scrim tap ignored for {layer:?}: opening press release"
            ));
            return;
        }
        self.diag(format!("scrim tap dismisses {layer:?}"));
        match layer {
            ModalLayer::AgentPrompt => {}
            ModalLayer::QuickMenu => self.quick_open = false,
            ModalLayer::HomeOptions => self.home_options = false,
            ModalLayer::AliasEditor => {
                self.alias_edit = None;
                self.alias_text.clear();
                platform::hide_keyboard();
            }
            ModalLayer::RebindPrompt => self.rebind_prompt_open = false,
            ModalLayer::PinPrompt => {
                platform::decline_pin();
                self.pin_prompt = None;
            }
            ModalLayer::WidgetMenu => self.widget_menu = None,
            ModalLayer::Menu => self.menu = None,
            ModalLayer::Folder => {
                self.open_folder = None;
                self.rename_folder = None;
                platform::hide_keyboard();
            }
        }
    }

    // ---- geometry (shared by render + hit-testing) ----
    fn grid_top(&self) -> f32 {
        self.insets.top.max(20.0)
            + HEADER_H
            + self.agent_cards_reserved_h()
            // Move-mode banner reserves its height so tap
            // geometry (loc_at) matches the painted grid.
            + if self.move_mode.is_some() { 72.0 } else { 0.0 }
    }
    /// Height reserved above the grid for the agent-cards strip.
    /// Reserved whenever cards exist (even under a modal, where
    /// the strip itself is not rendered) so the grid and widget
    /// overlay never jump when a prompt opens or closes.
    fn agent_cards_reserved_h(&self) -> f32 {
        if agent_cards_len(&self.agent_cards) == 0 {
            0.0
        } else {
            AGENT_CARDS_H
        }
    }
    fn grid_h(&self) -> f32 {
        (self.viewport.1 - self.grid_top() - DOTS_H - DOCK_H - self.insets.bottom.max(8.0))
            .max(120.0)
    }
    fn cell_w(&self) -> f32 {
        (self.viewport.0 - 32.0) / self.layout.grid.cols as f32
    }
    fn cell_h(&self) -> f32 {
        self.grid_h() / self.layout.grid.rows as f32
    }
    fn dock_top(&self) -> f32 {
        self.grid_top() + self.grid_h() + DOTS_H
    }
    fn loc_at(&self, pos: (f32, f32)) -> Option<Loc> {
        let (x, y) = pos;
        if y >= self.dock_top() && y < self.dock_top() + DOCK_H {
            let slot_w = (self.viewport.0 - 32.0) / self.layout.grid.dock_slots as f32;
            let slot = ((x - 16.0) / slot_w).floor();
            if (0.0..self.layout.grid.dock_slots as f32).contains(&slot) {
                return Some(Loc::Dock {
                    slot: slot as usize,
                });
            }
            return None;
        }
        if y >= self.grid_top() && y < self.grid_top() + self.grid_h() {
            let col = ((x - 16.0) / self.cell_w()).floor();
            let row = ((y - self.grid_top()) / self.cell_h()).floor();
            if (0.0..self.layout.grid.cols as f32).contains(&col)
                && (0.0..self.layout.grid.rows as f32).contains(&row)
            {
                return Some(Loc::Home {
                    page: self.page,
                    col: col as u8,
                    row: row as u8,
                });
            }
        }
        None
    }
    fn placement_at(&self, loc: Loc) -> Option<Placement> {
        match loc {
            Loc::Home { page, col, row } => self
                .layout
                .pages
                .get(page)
                .and_then(|p| p.cells.get(&(col, row)).cloned()),
            Loc::Dock { slot } => self.layout.dock.get(slot).cloned().flatten(),
        }
    }

    fn finish_drop(&mut self, drag: Drag, pos: (f32, f32)) {
        self.diag(format!(
            "drag drop at ({:.0},{:.0}) from {:?} folder {:?}",
            pos.0, pos.1, drag.from, drag.from_folder
        ));
        // Drag to the header = remove from home/dock (or cancel a
        // drawer drag-in; from a folder it removes from the
        // folder without placing).
        if pos.1 < self.grid_top() - 8.0 {
            if let (Some(fid), Placement::App(app)) = (drag.from_folder, &drag.placement) {
                match self.layout.folder_remove(fid, app) {
                    Ok(_) => {
                        self.set_status("Removed from folder");
                        self.after_layout_change();
                        if !self.layout.folders.contains_key(&fid) {
                            self.open_folder = None;
                        }
                    }
                    Err(e) => self.set_status(format!("Remove failed: {e}")),
                }
                return;
            }
            let Some(from) = drag.from else { return };
            match self.layout.remove_at(from) {
                Ok(_) => {
                    self.set_status("Removed from home");
                    self.after_layout_change();
                }
                Err(e) => self.set_status(format!("Remove failed: {e}")),
            }
            return;
        }
        // Screen edges = move to previous/next page (creating one).
        if pos.0 < DRAG_EDGE_DROP || pos.0 > self.viewport.0 - DRAG_EDGE_DROP {
            let target_page = if pos.0 < DRAG_EDGE_DROP {
                if self.page == 0 {
                    self.set_status("Already on the first page");
                    return;
                }
                self.page - 1
            } else if self.page + 1 < self.layout.pages.len() {
                self.page + 1
            } else {
                self.layout.add_page()
            };
            if let Some((col, row)) = self.layout.first_free_cell(target_page) {
                let to = Loc::Home {
                    page: target_page,
                    col,
                    row,
                };
                let ok = match (drag.from, drag.from_folder, &drag.placement) {
                    (Some(from), _, _) => self.layout.move_placement(from, to).is_ok(),
                    (None, Some(fid), Placement::App(app)) => {
                        self.layout.folder_remove_to_cell(fid, app, to).is_ok()
                    }
                    _ => self.layout.place(to, drag.placement.clone()).is_ok(),
                };
                if ok {
                    self.page = target_page;
                    self.after_layout_change();
                    return;
                }
            }
            self.set_status("That page is full");
            return;
        }
        let Some(to) = self.loc_at(pos) else {
            return;
        };
        if Some(to) == drag.from {
            return;
        }
        let result = match (drag.from, drag.from_folder, &drag.placement) {
            (Some(from), _, _) if self.placement_at(to).is_some() => {
                // Drop onto an occupied cell: folder create/merge/add.
                self.layout.drop_on(from, to, "Folder").map(|_| ())
            }
            (Some(from), _, _) => self.layout.move_placement(from, to),
            (None, Some(fid), Placement::App(app)) => {
                // Drag out of a folder onto a home/dock cell
                // (occupied cells are refused by core).
                let result = self.layout.folder_remove_to_cell(fid, app, to).map(|_| ());
                if result.is_ok() && !self.layout.folders.contains_key(&fid) {
                    self.open_folder = None;
                }
                result
            }
            (None, _, _) if self.placement_at(to).is_some() => {
                self.set_status("Cell occupied — drop on a free cell");
                return;
            }
            (None, _, _) => self.layout.place(to, drag.placement.clone()),
        };
        match result {
            Ok(()) => self.after_layout_change(),
            Err(e) => self.set_status(format!("Move failed: {e}")),
        }
    }

    fn after_layout_change(&mut self) {
        // Verified state for placements that no longer exist is
        // forgotten; placed widgets keep theirs.
        let placed: HashSet<i32> = self
            .layout
            .widgets
            .iter()
            .map(|w| w.app_widget_id)
            .collect();
        self.widget_visibility.retain_placed(&placed);
        self.widget_errors.retain(|id, _| placed.contains(id));
        // Empty pages persist until explicitly removed (home
        // options): a screen the user added must not vanish when
        // they arrange another page.
        if self.page >= self.layout.pages.len() {
            self.page = self.layout.pages.len() - 1;
        }
        self.pin_home_icons();
        self.save();
        self.rebuild_index();
        self.sync_wallpaper_offset();
    }

    fn wallpaper_x(&self) -> f32 {
        let n = self.layout.pages.len().max(1);
        if n <= 1 {
            0.5
        } else {
            self.page as f32 / (n - 1) as f32
        }
    }

    fn set_page(&mut self, page: usize) {
        // Leaving the last screen disarms a pending
        // create-screen confirm.
        self.create_screen_hint_until = None;
        if page < self.layout.pages.len() && page != self.page {
            self.close_widget_editor();
            self.page = page;
            self.sync_wallpaper_offset();
            // Audit G4: page changes are otherwise silent.
            let _ =
                platform::announce(&format!("Page {} of {}", page + 1, self.layout.pages.len()));
        }
    }

    /// Swipe/gesture to the next screen. Past the last screen
    /// creation is a two-swipe confirm (owner feedback
    /// 2026-12-18, refined 2026-12-20): the first swipe shows
    /// "Swipe right again to create a new screen" and arms a
    /// 4 s window; moving right one more time inside the
    /// window creates the screen, navigates to it, and shows
    /// "Screen created". An expired hint re-arms instead of
    /// creating. + button / home options still create directly.
    fn next_page_or_hint(&mut self) {
        if self.page + 1 < self.layout.pages.len() {
            self.create_screen_hint_until = None;
            let next = self.page + 1;
            self.set_page(next);
        } else if create_screen_confirm(self.create_screen_hint_until, Instant::now()) {
            self.create_screen_hint_until = None;
            self.diag("next-page at last screen: second swipe, screen created".into());
            self.add_page();
        } else {
            self.create_screen_hint_until = Some(Instant::now() + CREATE_SCREEN_HINT_WINDOW);
            self.diag("next-page at last screen: hint shown, awaiting second swipe".into());
            self.set_status("Swipe right again to create a new screen");
        }
    }

    fn add_page(&mut self) {
        self.create_screen_hint_until = None;
        let page = self.layout.add_page();
        self.page = page;
        self.save();
        self.sync_wallpaper_offset();
        self.set_status(format!(
            "Screen created — screen {} of {}",
            page + 1,
            self.layout.pages.len()
        ));
    }

    fn remove_current_page(&mut self) {
        let page = self.page;
        match self.layout.remove_page(page) {
            Ok(()) => {
                if self.page >= self.layout.pages.len() {
                    self.page = self.layout.pages.len() - 1;
                }
                self.after_layout_change();
                self.set_status(format!(
                    "Screen removed — {} screen(s) left",
                    self.layout.pages.len()
                ));
            }
            Err(_) => {
                self.set_status("Only an empty screen can be removed (and not the last one)");
            }
        }
    }

    // ---- input ----
    /// Activate one unified search hit (tap or Enter).
    fn activate_search_target(&mut self, target: &SearchTarget) {
        match target {
            SearchTarget::App(app) => self.launch(app),
            SearchTarget::Shortcut {
                app,
                shortcut_id,
                label,
            } => {
                let placement = ShortcutPlacement {
                    app: app.clone(),
                    shortcut_id: shortcut_id.clone(),
                    label: label.clone(),
                };
                self.launch_shortcut_placement(&placement);
            }
            SearchTarget::Folder { id, .. } => {
                self.open_folder = Some(*id);
                self.query.clear();
                self.search_focused = false;
                platform::hide_keyboard();
            }
        }
    }

    /// Save the alias editor's text for its app. Keeps the editor
    /// open on a validation error so the text is not lost.
    fn save_alias_edit(&mut self) {
        let Some(app) = self.alias_edit.clone() else {
            return;
        };
        let aliases = parse_alias_text(&self.alias_text);
        match self.aliases.set_aliases(app, &aliases) {
            Ok(()) => {
                self.alias_edit = None;
                self.alias_text.clear();
                self.save_aliases();
                self.rebuild_index();
                platform::hide_keyboard();
                self.set_status(if aliases.is_empty() {
                    "Search aliases cleared"
                } else {
                    "Search aliases saved"
                });
            }
            Err(e) => self.set_status(format!("Alias not saved: {e}")),
        }
    }

    fn drain_text(&mut self) -> bool {
        let texts: Vec<String> = PENDING_TEXT.with(|p| p.borrow_mut().drain(..).collect());
        if texts.is_empty() {
            return false;
        }
        let query_before = self.query.clone();
        for text in texts {
            match text.as_str() {
                "\x08" => {
                    if self.backup_pass_mode.is_some() {
                        self.passphrase_text.pop();
                    } else if self.alias_edit.is_some() {
                        self.alias_text.pop();
                    } else if self.rename_folder.is_some() {
                        self.rename_text.pop();
                    } else {
                        self.query.pop();
                    }
                }
                "\x1b" => {
                    self.backup_pass_mode = None;
                    self.passphrase_text.clear();
                    self.alias_edit = None;
                    self.rename_folder = None;
                    self.search_focused = false;
                    platform::hide_keyboard();
                }
                "\n" | "\r" => {
                    if self.backup_pass_mode.is_some() {
                        self.confirm_backup_passphrase();
                    } else if self.alias_edit.is_some() {
                        self.save_alias_edit();
                    } else if let Some(id) = self.rename_folder.take() {
                        let name = self.rename_text.trim().to_string();
                        if !name.is_empty() {
                            match self.layout.folder_rename(id, &name) {
                                Ok(()) => self.after_layout_change(),
                                Err(e) => self.set_status(format!("Rename failed: {e}")),
                            }
                        }
                        platform::hide_keyboard();
                    } else if self.screen == Screen::Drawer {
                        // Enter activates the top result: a
                        // calculation/conversion action, else the
                        // top unified search hit, else a keyword
                        // action (timer/alarm/settings/web).
                        let actions = search_actions(&self.query);
                        let hits = self.index.query_all_with_frequency(
                            &self.query,
                            Some(&self.frequency),
                            1,
                        );
                        let calc_first = actions
                            .first()
                            .is_some_and(|a| a.command.starts_with("copy_text:"));
                        if calc_first || hits.is_empty() {
                            if let Some(action) = actions.first() {
                                let command = action.command.clone();
                                self.dispatch_bridge_command(&command);
                            }
                        } else if let Some(hit) = hits.first() {
                            let target = hit.target.clone();
                            self.activate_search_target(&target);
                        }
                    } else {
                        // Filter fields (widgets/icons/Settings/
                        // folder): Enter just dismisses the
                        // keyboard, never launches anything.
                        self.search_focused = false;
                        platform::hide_keyboard();
                    }
                }
                other if !other.starts_with('\x1b') => {
                    if self.backup_pass_mode.is_some() {
                        if self.passphrase_text.chars().count() < 256 {
                            self.passphrase_text.push_str(other);
                        }
                    } else if self.alias_edit.is_some() {
                        if self.alias_text.chars().count() < 512 {
                            self.alias_text.push_str(other);
                        }
                    } else if self.rename_folder.is_some() {
                        self.rename_text.push_str(other);
                    } else {
                        self.query.push_str(other);
                    }
                }
                _ => {}
            }
        }
        if self.query != query_before {
            // New result set starts at the top of every list the
            // shared query filters.
            self.drawer_offset.set(0.0);
            self.widgets_scroll.set_offset(point(px(0.0), px(0.0)));
            self.settings_scroll.set_offset(point(px(0.0), px(0.0)));
            self.override_scroll.set_offset(point(px(0.0), px(0.0)));
            self.diag(format!(
                "filter query changed on {} ({} chars)",
                self.screen_name(),
                self.query.chars().count()
            ));
            self.query_changed_at = Some(Instant::now());
            if self.query.is_empty() {
                self.announced_query.clear();
            }
        }
        true
    }

    fn poll_platform(&mut self) -> bool {
        // Deferred widget-picker load: the page (skeleton or
        // cached list) painted first; enumeration runs here.
        if self.widget_providers_loading {
            self.widget_providers_loading = false;
            self.load_widget_providers();
            return true;
        }
        // Periodic force-resync (10s): if the Activity/surface
        // was recreated or the wallpaper picker reset system
        // state while this entity survived, deduped specs would
        // otherwise never be re-sent and widgets/wallpaper
        // would stay stale until the next layout change.
        let stale = self
            .last_overlay_sync
            .map(|at| at.elapsed() > Duration::from_secs(10))
            .unwrap_or(true);
        if stale && (!self.layout.widgets.is_empty() || self.screen == Screen::Home) {
            self.last_widget_spec.clear();
            self.last_wallpaper_offset = None;
            self.last_overlay_sync = Some(Instant::now());
            self.sync_widget_overlay();
            if self.screen == Screen::Home {
                self.sync_wallpaper_offset();
            }
        }
        let mut changed = self.drain_text();
        if self.check_feed_connect_timeout() {
            changed = true;
        }
        // Refresh the feed provider list when Settings opens so
        // the Feed section never renders from the empty/stale
        // initial list ("rustyfeed \u{2014} not installed" while
        // installed, 0.12.1). Once per Settings visit.
        if self.screen == Screen::Settings {
            if !self.feed_settings_refreshed {
                self.feed_settings_refreshed = true;
                self.refresh_feed_providers();
                changed = true;
            }
        } else {
            self.feed_settings_refreshed = false;
        }
        // Audit G5: announce the search result count, debounced so
        // TalkBack is not spammed per keystroke.
        if self.screen == Screen::Drawer
            && !self.query.is_empty()
            && self.query != self.announced_query
            && self
                .query_changed_at
                .map(|at| at.elapsed() > Duration::from_millis(600))
                .unwrap_or(false)
        {
            self.announced_query = self.query.clone();
            let count = self
                .index
                .query_all_with_frequency(&self.query, Some(&self.frequency), 0)
                .len();
            let _ = platform::announce(&if count == 0 {
                format!("No results for {}", self.query)
            } else {
                format!("{count} results")
            });
        }
        // No drawer windowing safety net needed: the offset is
        // shell-owned and `render_drawer` windows from it on
        // every frame (the old poll existed because GPUI could
        // move/clamp the handle behind the shell's back).
        let held = platform::is_home_role_held();
        if held != self.home_held {
            self.home_held = held;
            changed = true;
        }
        // Package/profile/shortcut events coalesce: a burst (app
        // update + shortcuts + profile broadcast in one batch)
        // re-enumerates apps and re-sweeps shortcuts once, not per
        // event. The flush runs before the next unrelated event
        // so ordering against import/widget events is preserved,
        // and once more at the end of the batch.
        let mut pending_reload = false;
        let mut pending_sweep = false;
        for event in platform::poll_events() {
            // Agent requests carry a base64 payload (card content,
            // layout edits): never log it.
            if event.starts_with("agent_request ") {
                log::info!("rustyhome: platform event agent_request (payload redacted)");
            } else {
                log::info!("rustyhome: platform event {event}");
            }
            let mut parts = event.split_whitespace();
            let kind = parts.next();
            let coalescible = matches!(
                kind,
                Some(
                    "added"
                        | "removed"
                        | "changed"
                        | "available"
                        | "unavailable"
                        | "profile_quiet"
                        | "profile_available"
                        | "profile_unavailable"
                        | "profile_removed"
                        | "shortcuts"
                )
            );
            if !coalescible {
                self.flush_pending_reload(&mut pending_reload, &mut pending_sweep);
            }
            match kind {
                Some("added") | Some("removed") | Some("changed") | Some("available")
                | Some("unavailable") => {
                    // Package event: re-list apps and re-sweep
                    // shortcuts (a removed/changed package's
                    // shortcuts must leave search with it).
                    pending_reload = true;
                    pending_sweep = true;
                    changed = true;
                    // The feed provider may have just been
                    // installed/updated/removed: re-query and
                    // bind eagerly if it appeared unbound.
                    self.refresh_feed_providers();
                    if self.feed_bound_package.is_empty()
                        && self.shell_prefs.feed_provider.as_ref().is_some_and(|pkg| {
                            self.feed_providers.iter().any(|p| &p.package == pkg)
                        })
                    {
                        self.ensure_feed_bound_quiet();
                    }
                }
                Some("profile_available") => {
                    // Profile unlocked/resumed: re-list profiles
                    // (via reload), apps and the shortcut sweep.
                    let _profile = parts.next();
                    pending_reload = true;
                    pending_sweep = true;
                    changed = true;
                }
                Some("profile_unavailable") | Some("profile_removed") => {
                    // Profile locked/paused/removed: drop its
                    // cached app/icon/shortcut rows immediately,
                    // then re-list profiles/apps/sweep (a paused
                    // work profile's apps come back enumerated as
                    // quiet; a locked Private Space's do not).
                    if let Some(profile) = parts.next().and_then(|v| v.parse::<i32>().ok()) {
                        self.drop_profile_rows(ProfileId(profile));
                    }
                    pending_reload = true;
                    pending_sweep = true;
                    changed = true;
                }
                Some("shortcuts_sweep_truncated") => {
                    // A sweep cap was hit; search holds the first
                    // shortcuts only. Status note only — no
                    // shortcut data is logged or shown.
                    self.set_status(
                        "Too many app shortcuts to list them all — search shows the first ones",
                    );
                    changed = true;
                }
                Some("back") => {
                    // Android OnBackPressedCallback (never
                    // finishes the activity): close the topmost
                    // layer, no-op at the home root.
                    self.handle_back("platform");
                    changed = true;
                }
                Some("home_intent") => {
                    self.close_feed();
                    self.reset_to_home();
                    changed = true;
                }
                Some("feed_status") => {
                    // Canonical bit 0 = overlay attached/present,
                    // NOT open (see feed_status_effect). Never
                    // set feed_open or cancel a queued open here:
                    // that poisoned the first swipe when a
                    // provider reported attach status 1.
                    let status: i32 = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                    match feed_status_effect(status) {
                        FeedStatusEffect::Present => {
                            self.feed_overlay_present = true;
                            self.diag(format!(
                                "feed overlay present (status={status}); not treated as open"
                            ));
                        }
                        FeedStatusEffect::Absent => {
                            self.feed_overlay_present = false;
                            self.feed_open = false;
                            self.diag(format!("feed overlay absent/closed (status={status})"));
                        }
                    }
                    changed = true;
                }
                Some(kind @ ("feed_died" | "feed_disconnected" | "feed_failed")) => {
                    let detail = parts.next();
                    let event_package = if kind == "feed_failed" {
                        parts.next()
                    } else {
                        detail
                    };
                    // Stale event queued before Off/provider
                    // switch: never toast or clear the new binding.
                    if event_package
                        .is_some_and(|pkg| self.shell_prefs.feed_provider.as_deref() != Some(pkg))
                        || (kind == "feed_failed"
                            && event_package.is_none()
                            && self.shell_prefs.feed_provider.is_none())
                    {
                        self.diag(format!("stale {kind} event ignored"));
                        continue;
                    }
                    let reason = feed_failure_reason(kind, detail);
                    let stage = feed_failure_stage(kind, detail);
                    // Was the user waiting on / looking at the
                    // panel? Then degrade to the fallback
                    // activity (explicit) or its hint offer;
                    // a background eager-bind death only
                    // updates the status line + toast.
                    let user_waiting = self.feed_pending_open || self.feed_open;
                    let explicit = self.feed_pending_explicit;
                    self.feed_open = false;
                    self.feed_connected = false;
                    self.feed_bound_package.clear();
                    self.feed_pending_open = false;
                    self.feed_pending_explicit = false;
                    self.feed_bind_started_at = None;
                    self.feed_overlay_present = false;
                    self.feed_last_progress = 0.0;
                    self.record_feed_failure(&stage, reason);
                    self.diag("feed provider unavailable; home unaffected".to_string());
                    self.degrade_feed_failure(explicit, user_waiting);
                    changed = true;
                }
                Some("feed_connected") => {
                    if let Some(package) = parts.next() {
                        if self.shell_prefs.feed_provider.as_deref() != Some(package) {
                            self.diag("stale feed_connected event ignored".into());
                            continue;
                        }
                        self.feed_bound_package = package.to_string();
                    }
                    self.feed_connected = true;
                    self.feed_last_error = None;
                    self.feed_last_failure_stage = None;
                    self.feed_bind_started_at = None;
                    self.diag("feed provider connected".into());
                    if self.feed_pending_open {
                        self.feed_pending_open = false;
                        let explicit = self.feed_pending_explicit;
                        self.feed_pending_explicit = false;
                        match platform::feed_open() {
                            Ok(()) => {
                                self.feed_open = true;
                                self.diag("queued feed open fired on connect".into());
                            }
                            Err(e) => {
                                let stage = if e.contains("reattach") {
                                    "reattach"
                                } else {
                                    "open"
                                };
                                self.record_feed_failure(
                                    stage,
                                    format!("open after connect failed: {e}"),
                                );
                                self.feed_connected = false;
                                self.feed_bound_package.clear();
                                self.degrade_feed_failure(explicit, true);
                            }
                        }
                    }
                    changed = true;
                }
                Some("feed_progress") => {
                    // Progress endpoints are the open/closed
                    // authority (canonical scroll progress and
                    // rustyfeed's transition reports agree here).
                    if let Some(progress) = parts.next().and_then(|v| v.parse::<f32>().ok()) {
                        if let Some(open) =
                            feed_open_from_progress(self.feed_last_progress, progress)
                        {
                            self.feed_open = open;
                            if open {
                                self.feed_connected = true;
                                self.feed_overlay_present = true;
                                self.feed_pending_open = false;
                                self.feed_pending_explicit = false;
                                self.feed_bind_started_at = None;
                            }
                            self.diag(format!(
                                "feed panel {} (progress={progress:.2})",
                                if open { "open" } else { "closed" }
                            ));
                            changed = true;
                        }
                        self.feed_last_progress = progress;
                    }
                }
                Some("trim") => {
                    self.mem_cache.clear_unpinned();
                }
                Some("resume") => {
                    self.insets = platform::safe_area();
                    self.badge_access = platform::notification_access_enabled();
                    self.refresh_badges();
                    // Font scale changes recreate the activity, but
                    // re-read config/profiles/a11y on resume too.
                    let config = platform::config_info();
                    self.font_scale = config.font_scale;
                    self.night_mode = config.night;
                    self.accessibility_enabled = platform::accessibility_enabled();
                    // If a profile locked/unlocked while we were
                    // away and its broadcast was missed, catch up
                    // now: newly locked rows drop immediately,
                    // then apps/sweep re-list.
                    let locked_before = self.locked_profile_ids();
                    self.refresh_profiles();
                    let locked_after = self.locked_profile_ids();
                    if locked_before != locked_after {
                        for profile in locked_after.difference(&locked_before) {
                            self.drop_profile_rows(ProfileId(*profile));
                        }
                        pending_reload = true;
                        pending_sweep = true;
                    }
                    // On resume: re-attach the overlay if the
                    // activity window token changed while away
                    // (ensure_feed_bound_quiet re-attaches when
                    // connected, rebinds when the bind died /
                    // timed out, and binds eagerly when selected
                    // and unbound). Explicit Off is respected;
                    // quiet — failures land in the status line
                    // with their stage, no hint/toast unprompted.
                    if self.shell_prefs.feed_provider.is_some() {
                        self.ensure_feed_bound_quiet();
                    }
                    changed = true;
                }
                Some("config_changed") => {
                    // config_changed <fontScale> <uiMode> <night>
                    if let Some(scale) = parts.next().and_then(|v| v.parse::<f32>().ok()) {
                        if scale.is_finite() && scale > 0.0 {
                            self.font_scale = scale;
                        }
                    }
                    let _ui_mode = parts.next();
                    if let Some(night) = parts.next().and_then(|v| v.parse::<i32>().ok()) {
                        self.night_mode = night;
                    }
                    self.insets = platform::safe_area();
                    changed = true;
                }
                Some("profile_quiet") => {
                    // profile_quiet <profileId> <0/1> <ok/pending>:
                    // refresh enumeration so paused/resumed state
                    // (and Private Space lock) is truthful.
                    let _profile = parts.next();
                    let quiet = parts.next() == Some("1");
                    let pending = parts.next() == Some("pending");
                    self.refresh_profiles();
                    pending_reload = true;
                    pending_sweep = true;
                    // The toggle already announced the immediate
                    // outcome; here only announce a pending change
                    // completing, to avoid double-speaking.
                    if pending {
                        self.profile_change_pending = true;
                    } else if self.profile_change_pending {
                        self.profile_change_pending = false;
                        self.set_status(if quiet {
                            "Profile paused"
                        } else {
                            "Profile resumed"
                        });
                    }
                    changed = true;
                }
                Some("shortcuts") => {
                    // shortcuts <pkg> <profileId>: that app's
                    // shortcuts changed. Drop its menu-cached rows
                    // now and re-sweep; the sweep replaces the
                    // search shortcut set wholesale.
                    let pkg = parts.next().unwrap_or("");
                    let profile: i32 = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                    self.shortcut_cache
                        .retain(|app, _| !(app.package == pkg && app.profile.0 == profile));
                    self.rebuild_index();
                    pending_sweep = true;
                    changed = true;
                }
                Some("badges") => {
                    self.refresh_badges();
                    changed = true;
                }
                Some("widget_ready") => {
                    let id: i32 = parts.next().and_then(|v| v.parse().ok()).unwrap_or(-1);
                    self.on_widget_ready(id);
                    changed = true;
                }
                Some("widget_views") => {
                    // Bridge verified the native view visible with
                    // content (in layer, attached, VISIBLE,
                    // measured > 0, visible content descendant).
                    // Only now may the placeholder hide. Events
                    // for ids no longer placed are ignored so a
                    // stale report cannot resurrect loaded state.
                    if let Some(id) = parts.next().and_then(|v| v.parse::<i32>().ok()) {
                        if self.layout.widget(id).is_some() {
                            self.widget_visibility.on_verified(id);
                            self.widget_errors.remove(&id);
                            let detail: Vec<&str> = parts.collect();
                            self.diag(format!(
                                "widget_views id={id} verified {}",
                                detail.join(" ")
                            ));
                            changed = true;
                        }
                    }
                }
                Some("widget_unloaded") => {
                    // Reverse transition: views became empty /
                    // no-content / detached / invisible /
                    // unmeasured, the view was removed/recreated,
                    // or refresh/repair invalidated it. Placeholder
                    // (and its menu) comes back; placement is kept.
                    if let Some(id) = parts.next().and_then(|v| v.parse::<i32>().ok()) {
                        let stage = parts.next().unwrap_or("unloaded").to_string();
                        let was_verified = self.widget_visibility.on_unloaded(id, &stage);
                        if self.layout.widget(id).is_some()
                            && !matches!(stage.as_str(), "awaiting_views" | "view_created")
                        {
                            self.widget_errors.insert(id, stage.clone());
                        }
                        self.diag(format!(
                            "widget_unloaded id={id} stage={stage} was_verified={was_verified}"
                        ));
                        // No status toast (owner 2026-12-20: the
                        // "widget not visible" message is not
                        // needed now widgets work); the stage is
                        // in diagnostics above.
                        changed = true;
                    }
                }
                Some("widget_cancelled") => {
                    self.pending_widget = None;
                    self.pending_pin_widget = false;
                    if self.widget_repair_old.take().is_some() {
                        self.set_status("Widget repair cancelled — old widget kept");
                    }
                    if self.status.starts_with("Widget repair cancelled") {
                        // Repair status already set above.
                    } else if let Some(spec) = self.rebind_in_flight.take() {
                        // Queue mutation (in-flight spec skipped):
                        // persist what remains before prompting.
                        self.persist_rebind_queue();
                        self.set_status(format!(
                            "Widget restore skipped: {}",
                            spec.provider_package
                        ));
                        self.rebind_prompt_open = !self.pending_rebind.is_empty();
                    } else {
                        self.set_status("Widget setup cancelled");
                    }
                    changed = true;
                }
                Some("widget_longpress") => {
                    if let Some(id) = parts.next().and_then(|v| v.parse::<i32>().ok()) {
                        self.close_widget_editor();
                        self.widget_menu = Some(id);
                        self.overlay_opened_at = Some(Instant::now());
                        self.menu_scroll.set_offset(point(px(0.0), px(0.0)));
                        changed = true;
                    }
                }
                Some("widget_gone") => {
                    // System no longer knows this id (stale/unbound
                    // binding, e.g. created under a broken version).
                    // Keep the placement so Repair can rebind it in
                    // place; deleting it destroyed the user's layout
                    // and the evidence. Remove stays in the menu.
                    if let Some(id) = parts.next().and_then(|v| v.parse::<i32>().ok()) {
                        if self.widget_editor.as_ref().map(|e| e.id) == Some(id) {
                            self.close_widget_editor();
                        }
                        self.widget_visibility.on_unloaded(id, "stale_binding");
                        self.widget_errors
                            .insert(id, "stale_binding — tap widget, then Repair".into());
                        self.diag(format!("widget_gone id={id}: placement kept for repair"));
                        self.set_status("Widget binding stale — tap it and choose Repair / rebind");
                        changed = true;
                    }
                }
                Some("widget_error") => {
                    // Native host failure (create/recreate/size/
                    // awaiting-views): placement is kept,
                    // diagnostics carry the stage/detail (never
                    // drawn over the widget). Never removes it.
                    if let Some(id) = parts.next().and_then(|v| v.parse::<i32>().ok()) {
                        let stage = parts.next().unwrap_or("error").to_string();
                        let detail: Vec<&str> = parts.collect();
                        let msg = if detail.is_empty() {
                            stage.clone()
                        } else {
                            format!("{stage} {}", detail.join(" "))
                        };
                        self.diag(format!("widget_error id={id} {msg}"));
                        // An error invalidates verified state: the
                        // placeholder returns instead of a blank
                        // rect with no menu target.
                        self.widget_visibility.on_unloaded(id, &stage);
                        self.widget_errors.insert(id, msg);
                        changed = true;
                    }
                }
                Some("pin_widget") => {
                    self.pin_prompt = Some("widget".into());
                    self.screen = Screen::Home;
                    changed = true;
                }
                Some("pin_shortcut") => {
                    self.pin_prompt = Some("shortcut".into());
                    self.screen = Screen::Home;
                    changed = true;
                }
                Some("export_done") => {
                    let summary = self
                        .last_export_summary
                        .take()
                        .unwrap_or_else(|| "Backup exported".to_string());
                    self.set_status(summary);
                    changed = true;
                }
                Some("export_failed") => {
                    self.last_export_summary = None;
                    self.set_status("Export failed or cancelled");
                    changed = true;
                }
                Some("import_ready") => {
                    self.on_import_ready();
                    changed = true;
                }
                Some("import_zip_ready") => {
                    self.on_import_zip_ready();
                    changed = true;
                }
                Some("import_failed") => {
                    self.set_status("Import failed or cancelled");
                    changed = true;
                }
                Some("import_encrypted_failed") => {
                    let reason = parts.next().unwrap_or("io");
                    self.set_status(match reason {
                        "wrong_passphrase" => {
                            "Encrypted import failed: wrong passphrase or corrupted file"
                        }
                        "not_encrypted" => "That file is not a rustyhome encrypted backup",
                        "unsupported_version" => "Encrypted backup version not supported",
                        "too_large" => "Encrypted backup file too large",
                        "cancelled" => "Encrypted import cancelled",
                        _ => "Encrypted import failed",
                    });
                    changed = true;
                }
                Some("auto_backup_done") => {
                    self.set_status("Encrypted auto-backup written");
                    changed = true;
                }
                Some("auto_backup_failed") => {
                    let reason = parts.next().unwrap_or("");
                    self.set_status(format!("Auto-backup failed {reason}"));
                    changed = true;
                }
                Some("auto_backup_folder_ready") => {
                    self.set_status("Auto-backup folder chosen");
                    changed = true;
                }
                Some("auto_backup_folder_failed") => {
                    self.set_status("Auto-backup folder not chosen");
                    changed = true;
                }
                Some("widget_editor_move") => {
                    self.on_widget_editor_event(WidgetEditorEvent::Move, &mut parts);
                    changed = true;
                }
                Some("widget_editor_done") => {
                    self.on_widget_editor_event(WidgetEditorEvent::Done, &mut parts);
                    changed = true;
                }
                Some("widget_editor_cancel") => {
                    self.on_widget_editor_event(WidgetEditorEvent::Cancel, &mut parts);
                    changed = true;
                }
                Some("agent_request") => {
                    // agent_request <reqId> <caller> <base64>
                    let req_id = parts.next().unwrap_or("").to_string();
                    let caller = parts.next().unwrap_or("").to_string();
                    let encoded = parts.next().unwrap_or("").to_string();
                    if req_id.is_empty() || caller.is_empty() || encoded.is_empty() {
                        log::error!("rustyhome: malformed agent_request event");
                    } else {
                        self.on_agent_request_event(&req_id, &caller, &encoded);
                    }
                    changed = true;
                }
                Some("widget_editor_failed") => {
                    self.widget_editor = None;
                    self.set_status("Widget editor unavailable for that widget");
                    changed = true;
                }
                _ => {}
            }
        }
        self.flush_pending_reload(&mut pending_reload, &mut pending_sweep);
        changed
    }

    /// Record one diagnostics line (Settings display only; never
    /// logged or persisted — privacy hard rule).
    fn diag(&mut self, line: String) {
        self.diag_seq += 1;
        let seq = self.diag_seq;
        push_diag_ring(&mut self.diag, format!("#{seq} {line}"), 24);
    }

    fn screen_name(&self) -> &'static str {
        match self.screen {
            Screen::Home => "home",
            Screen::Drawer => "apps",
            Screen::Settings => "settings",
            Screen::Diagnostics => "diagnostics",
            Screen::Widgets => "widgets",
            Screen::OverridePicker => "icon-picker",
        }
    }

    /// Touch pan delivery. GPUI's recognizer turns a finger pan
    /// into ScrollEvents (axis-locked, position = pan start,
    /// delta = movement since the last event, Started delta =
    /// full travel from touch-down); post-release momentum keeps
    /// arriving as Moved/Ended with no Started. Accumulate the
    /// delta and fire the configured gesture / page turn /
    /// drawer-close at the same thresholds the old mouse-move
    /// logic used.
    ///
    /// List screens: the visible list is scrolled manually from
    /// here (see `ListKind` for why Apps has no GPUI overflow
    /// container). Vertical pans drive the list offset absolutely
    /// from the pan-start offset; horizontal pans are ignored
    /// there; drawer pull-down-close needs overscroll past the
    /// top of a list that started at the top. Momentum after
    /// release keeps driving the same list, including the final
    /// momentum `Ended` delta (previously dropped).
    ///
    /// Delivery audit (0.8.0): this root `on_scroll` is gated by
    /// GPUI on `hitbox.should_handle_scroll` (mouse hit test at
    /// the pan-start position, recomputed per dispatch); the
    /// root hitbox spans the window and nothing in Apps occludes
    /// it (cells/search are normal hitboxes, the long-press
    /// canvas registers none), children cannot stop scroll
    /// propagation (no listener here calls stop_propagation),
    /// search focus/keyboard state is not consulted, and the
    /// only gates are drag / widget-editor / modal-without-list.
    /// The Apps counters below prove arrival vs blocking on
    /// device instead of re-litigating delivery each release.
    fn on_pan_scroll(&mut self, ev: &ScrollEvent, _cx: &mut Context<Self>) {
        let (ddx, ddy) = match ev.delta {
            ScrollDelta::Pixels(delta) => (f32::from(delta.x), f32::from(delta.y)),
            ScrollDelta::Lines(delta) => (delta.x * 20.0, delta.y * 20.0),
        };
        if ev.source != ScrollSource::Touch {
            // Mouse wheel / trackpad: GPUI containers scroll the
            // other lists themselves; Apps has no container, so
            // drive its shell-owned offset here (same sign
            // convention as GPUI's container: offset += delta).
            if self.screen == Screen::Drawer && !self.modal_open() && self.drag.is_none() {
                let start = self.drawer_offset.get();
                self.drive_list_scroll(ListKind::Drawer, start, ddy);
            }
            return;
        }
        // Apps diagnostics counters: count every touch scroll
        // event that arrives while Apps is the surface (or while
        // an Apps pan/momentum is in flight, e.g. the Ended that
        // closes it).
        let apps_event = self.screen == Screen::Drawer
            || self
                .pan
                .as_ref()
                .map(|pan| pan.scroll_kind == Some(ListKind::Drawer))
                .unwrap_or(false)
            || self.momentum_list == Some(ListKind::Drawer);
        if apps_event {
            self.apps_pan_events += 1;
        }
        match ev.touch_phase {
            TouchPhase::Started => {
                // A new finger ends any momentum drive.
                self.momentum_list = None;
                self.momentum_drive = None;
                // Drag pan: only an active drag owns this pan.
                // A claimed long press suppresses the pan stream
                // in GPUI's recognizer (it emits LongPressEvent
                // Moved/Ended instead, routed via the root
                // canvas), so a pan arriving while a long press
                // is merely claimed is a different touch — it
                // must not hijack into dragging that item.
                if self.long_press.is_some() && self.drag.is_none() {
                    self.diag("pan while long-press claimed (unexpected): not a drag pan".into());
                }
                if self.drag.is_some() {
                    if self.screen == Screen::Drawer {
                        self.apps_pan_starts += 1;
                        self.apps_pan_blocked += 1;
                        self.apps_last_blocked = "drag";
                        self.apps_offset_before = self.drawer_offset.get();
                        self.apps_offset_after = self.drawer_offset.get();
                    }
                    self.pan = Some(PanState {
                        start: (f32::from(ev.position.x), f32::from(ev.position.y)),
                        dx: ddx,
                        dy: ddy,
                        at: Instant::now(),
                        fired: false,
                        blocked: Some("drag"),
                        drawer_at_top: false,
                        scroll_kind: None,
                        scroll_start_offset: 0.0,
                        scroll_offset: 0.0,
                        overscroll_dy: 0.0,
                        silent: true,
                    });
                    self.update_drag_from_pan();
                    return;
                }
                let pos = (f32::from(ev.position.x), f32::from(ev.position.y));
                let drawer_at_top = self.drawer_offset.get() >= -1.0;
                let list_kind = self.current_list_kind(pos);
                let blocked = if self.widget_editor.is_some() {
                    Some("widget editor open")
                } else if self.modal_open() && list_kind.is_none() {
                    Some("modal overlay open")
                } else if self.screen != Screen::Home
                    && self.screen != Screen::Drawer
                    && list_kind.is_none()
                {
                    Some("not on home screen (list scroll)")
                } else {
                    None
                };
                // A blocked pan drives nothing.
                let scroll_kind = if blocked.is_none() { list_kind } else { None };
                let scroll_start_offset = scroll_kind
                    .map(|kind| self.list_offset(kind))
                    .unwrap_or(0.0);
                if self.screen == Screen::Drawer {
                    self.apps_pan_starts += 1;
                    self.apps_offset_before = self.drawer_offset.get();
                    self.apps_offset_after = self.drawer_offset.get();
                    if blocked.is_some() || scroll_kind != Some(ListKind::Drawer) {
                        self.apps_pan_blocked += 1;
                        self.apps_last_blocked = apps_pan_block_reason(
                            blocked,
                            scroll_kind == Some(ListKind::Drawer),
                            ddx,
                            ddy,
                        );
                    }
                }
                let silent = scroll_kind.is_some()
                    || matches!(blocked, Some("not on home screen (list scroll)"));
                self.pan = Some(PanState {
                    start: pos,
                    dx: ddx,
                    dy: ddy,
                    at: Instant::now(),
                    fired: false,
                    blocked,
                    drawer_at_top,
                    scroll_kind,
                    scroll_start_offset,
                    scroll_offset: scroll_start_offset,
                    overscroll_dy: 0.0,
                    silent,
                });
                if !silent {
                    self.diag(format!(
                        "pan start {} at ({:.0},{:.0}){}",
                        self.screen_name(),
                        ev.position.x,
                        ev.position.y,
                        blocked
                            .map(|b| format!(" blocked: {b}"))
                            .unwrap_or_default()
                    ));
                }
                self.evaluate_pan();
            }
            TouchPhase::Moved => {
                if self.pan.is_none() {
                    // Post-release momentum: keep driving the
                    // list the released pan was scrolling (never
                    // a new gesture). Horizontal momentum and
                    // momentum for a list no longer on screen are
                    // ignored.
                    let Some(kind) = self.momentum_list else {
                        self.momentum_ignored += 1;
                        return;
                    };
                    let pos = (f32::from(ev.position.x), f32::from(ev.position.y));
                    if self.current_list_kind(pos) != Some(kind) || ddx.abs() > ddy.abs() {
                        self.momentum_ignored += 1;
                        return;
                    }
                    let (start_offset, total_dy) = match self.momentum_drive {
                        Some((drive_kind, start, total)) if drive_kind == kind => {
                            (start, total + ddy)
                        }
                        _ => (self.list_offset(kind), ddy),
                    };
                    self.momentum_drive = Some((kind, start_offset, total_dy));
                    self.drive_list_scroll(kind, start_offset, total_dy);
                    return;
                }
                let is_drag_pan = self
                    .pan
                    .as_ref()
                    .map(|pan| pan.blocked == Some("drag"))
                    .unwrap_or(false);
                let pan = self.pan.as_mut().expect("pan checked above");
                pan.dx += ddx;
                pan.dy += ddy;
                if is_drag_pan {
                    self.update_drag_from_pan();
                } else {
                    self.evaluate_pan();
                }
            }
            TouchPhase::Ended | TouchPhase::Cancelled => {
                let Some(mut pan) = self.pan.take() else {
                    // Momentum finished (or a phase we never saw
                    // start): apply the final momentum delta
                    // (the recognizer's last step arrives as
                    // Ended; dropping it truncated every fling),
                    // then close out the drive.
                    if let Some((kind, start_offset, total_dy)) = self.momentum_drive.take() {
                        let total_dy = total_dy + ddy;
                        let end_offset = self.drive_list_scroll(kind, start_offset, total_dy);
                        if kind == ListKind::Drawer {
                            self.apps_offset_after = end_offset;
                        }
                        self.diag(format!(
                            "{} momentum scroll offset {start_offset:.0}->{end_offset:.0} dy={total_dy:.0}",
                            kind.label()
                        ));
                    } else if let Some(kind) = self.momentum_list {
                        // Fling with no Moved tick before Ended.
                        let start_offset = self.list_offset(kind);
                        let end_offset = self.drive_list_scroll(kind, start_offset, ddy);
                        if kind == ListKind::Drawer {
                            self.apps_offset_after = end_offset;
                        }
                    } else {
                        self.momentum_ignored += 1;
                    }
                    self.momentum_list = None;
                    return;
                };
                pan.dx += ddx;
                pan.dy += ddy;
                let ms = pan.at.elapsed().as_millis();
                if pan.blocked == Some("drag") {
                    // Drop on pan Ended, whichever stream ends
                    // first (long-press Ended is the other). If
                    // that path already dropped, drag/long_press
                    // are gone and this is a no-op.
                    self.pan = Some(pan);
                    self.update_drag_from_pan();
                    let pan = self.pan.take().expect("pan restored");
                    if ev.touch_phase == TouchPhase::Cancelled {
                        if self.drag.take().is_some() {
                            self.diag("drag cancelled via pan".into());
                        }
                    } else if let Some(drag) = self.drag.take() {
                        let pos = drag.pos;
                        self.last_drop_at = Some(Instant::now());
                        self.diag(format!(
                            "drag drop via pan at ({:.0},{:.0}) dx={:.0} dy={:.0} {ms}ms",
                            pos.0, pos.1, pan.dx, pan.dy
                        ));
                        self.finish_drop(drag, pos);
                    } else {
                        self.diag(format!(
                            "drag pan ended without drag dx={:.0} dy={:.0} {ms}ms",
                            pan.dx, pan.dy
                        ));
                    }
                    self.long_press = None;
                    self.press = None;
                    self.page_offset = 0.0;
                    return;
                }
                if ev.touch_phase == TouchPhase::Cancelled {
                    if let Some(kind) = pan.scroll_kind {
                        self.diag(format!(
                            "{} pan cancelled scroll offset {:.0}->{:.0} dy={:.0} {ms}ms",
                            kind.label(),
                            pan.scroll_start_offset,
                            pan.scroll_offset,
                            pan.dy
                        ));
                    } else if !pan.silent {
                        self.diag(format!(
                            "pan cancelled dx={:.0} dy={:.0} {ms}ms",
                            pan.dx, pan.dy
                        ));
                    }
                    self.momentum_list = None;
                    self.momentum_drive = None;
                } else {
                    if !pan.fired {
                        // Last chance on the release delta.
                        self.pan = Some(pan);
                        self.evaluate_pan();
                        pan = self.pan.take().expect("pan restored");
                    }
                    if let Some(kind) = pan.scroll_kind {
                        // One diagnostics line per list pan: what
                        // the offset did, why it did/didn't move,
                        // and whether it closed the drawer.
                        let reason = apps_pan_block_reason(
                            pan.blocked,
                            kind == ListKind::Drawer,
                            pan.dx,
                            pan.dy,
                        );
                        if kind == ListKind::Drawer {
                            self.apps_offset_before = pan.scroll_start_offset;
                            self.apps_offset_after = pan.scroll_offset;
                            if reason != "none (list driven)" {
                                self.apps_pan_blocked += 1;
                                self.apps_last_blocked = reason;
                            }
                        }
                        self.diag(format!(
                            "{} pan scroll offset {:.0}->{:.0} dy={:.0} overscroll={:.0} at_top_start={} fired={} blocked={} {ms}ms",
                            kind.label(),
                            pan.scroll_start_offset,
                            pan.scroll_offset,
                            pan.dy,
                            pan.overscroll_dy,
                            pan.drawer_at_top,
                            pan.fired,
                            reason
                        ));
                    } else if !pan.fired && !pan.silent {
                        let reason = pan.blocked.unwrap_or_else(|| {
                            pan_no_fire_reason(
                                self.screen == Screen::Home,
                                self.screen == Screen::Drawer,
                                pan.drawer_at_top,
                                pan.dx,
                                pan.dy,
                                self.effective_gesture(
                                    QuickGesture::SwipeUp,
                                    self.gestures.swipe_up,
                                ),
                                self.effective_gesture(
                                    QuickGesture::SwipeDown,
                                    self.gestures.swipe_down,
                                ),
                            )
                        });
                        self.diag(format!(
                            "pan end no-fire from ({:.0},{:.0}) dx={:.0} dy={:.0} {ms}ms: {reason}",
                            pan.start.0, pan.start.1, pan.dx, pan.dy
                        ));
                    }
                    if self.feed_bound_package.is_empty() == false
                        && pan.fired
                        && self.page == 0
                        && pan.dx > 24.0
                    {
                        let progress = (pan.dx / self.viewport.0.max(1.0)).clamp(0.0, 1.0);
                        if let Err(e) = platform::feed_scroll("end", progress) {
                            if self.feed_connected {
                                self.diag(format!("feed scroll end failed: {e}"));
                            }
                        }
                        if progress > 0.35 {
                            // Queues until connected if the bind
                            // is still in flight (first swipe).
                            self.request_feed_open();
                        } else {
                            self.feed_pending_open = false;
                            let _ = platform::feed_close();
                            self.feed_open = false;
                        }
                    }
                    // Arm momentum for the list just scrolled,
                    // unless the pan fired (e.g. drawer closed:
                    // the list is gone).
                    self.momentum_list = if pan.fired { None } else { pan.scroll_kind };
                    self.momentum_drive = None;
                }
                self.page_offset = 0.0;
            }
        }
    }

    /// Drive the pan's list (if any) and fire the pan's action
    /// once it crosses a threshold; otherwise track the
    /// page-slide offset for horizontal home pans.
    fn evaluate_pan(&mut self) {
        let Some(pan) = &self.pan else { return };
        if pan.fired || pan.blocked.is_some() {
            return;
        }
        if self.feed_open {
            // The feed panel owns input while open; never fire
            // home gestures underneath it. Leftward swipe is
            // the close gesture (provider also handles it).
            let (dx, dy) = (pan.dx, pan.dy);
            if feed_open_pan_closes(dx, dy) {
                if let Some(pan) = &mut self.pan {
                    pan.fired = true;
                }
                self.diag(format!("pan fired close-feed dx={dx:.0} dy={dy:.0}"));
                self.close_feed();
            }
            return;
        }
        let (dx, dy, drawer_at_top, scroll_kind, scroll_start_offset, pan_start) = (
            pan.dx,
            pan.dy,
            pan.drawer_at_top,
            pan.scroll_kind,
            pan.scroll_start_offset,
            pan.start,
        );
        let ms = pan.at.elapsed().as_millis();
        // Manual list scrolling: vertical-dominant pans only;
        // horizontal pans in a list are ignored (axis-locked
        // recognizer makes this mostly a diagonal guard).
        let mut overscroll_dy = 0.0;
        if let Some(kind) = scroll_kind {
            if dy.abs() >= dx.abs() {
                let new_offset = self.drive_list_scroll(kind, scroll_start_offset, dy);
                overscroll_dy = list_overscroll_dy(scroll_start_offset, dy);
                if let Some(pan) = &mut self.pan {
                    pan.scroll_offset = new_offset;
                    pan.overscroll_dy = overscroll_dy;
                }
            }
            if kind != ListKind::Drawer {
                return; // list pans never fire gestures
            }
        }
        // Feed (-1 panel): rightward pan on the first home page
        // forwards progress to the overlay provider instead of
        // a (nonexistent) previous page.
        if self.screen == Screen::Home
            && self.page == 0
            && dx > 24.0
            && dx > dy.abs() * 1.5
            && self.shell_prefs.feed_provider.is_some()
        {
            if self.ensure_feed_bound() {
                let progress = (dx / self.viewport.0.max(1.0)).clamp(0.0, 1.0);
                let pan_was_fired = self.pan.as_ref().map(|pan| pan.fired).unwrap_or(true);
                if !pan_was_fired {
                    if let Err(e) = platform::feed_scroll("start", 0.0) {
                        self.diag(format!(
                            "feed scroll start dropped ({e}); open will queue until connected"
                        ));
                    }
                }
                if let Some(pan) = &mut self.pan {
                    pan.fired = true;
                }
                if let Err(e) = platform::feed_scroll("move", progress) {
                    if self.feed_connected {
                        self.diag(format!("feed scroll move failed: {e}"));
                    }
                }
                self.page_offset = dx.min(self.viewport.0);
                return;
            }
            if let Some(pan) = &mut self.pan {
                pan.fired = true;
            }
            return;
        }
        // Edge swipes: horizontal pan starting at a screen edge
        // fires its configured action instead of changing page.
        // (Two-finger swipes are configurable in Settings but
        // GPUI's touch recognizer does not report finger count,
        // so they cannot fire yet — noted honestly there.)
        if self.screen == Screen::Home && dx.abs() > 64.0 && dx.abs() > dy.abs() * 1.5 {
            let edge_action = if pan_start.0 < 28.0 && dx > 0.0 {
                Some(self.gestures.edge_swipe_left)
            } else if pan_start.0 > self.viewport.0 - 28.0 && dx < 0.0 {
                Some(self.gestures.edge_swipe_right)
            } else {
                None
            };
            if let Some(action) = edge_action {
                if action != GestureAction::None {
                    if let Some(pan) = &mut self.pan {
                        pan.fired = true;
                    }
                    self.page_offset = 0.0;
                    self.diag(format!(
                        "pan fired edge-swipe {} dx={dx:.0}",
                        action.label()
                    ));
                    self.run_gesture_action(action, Some(pan_start), None);
                    return;
                }
            }
        }
        let decision = pan_decision(
            self.screen == Screen::Home,
            self.screen == Screen::Drawer,
            drawer_at_top,
            dx,
            dy,
            overscroll_dy,
            self.effective_gesture(QuickGesture::SwipeUp, self.gestures.swipe_up),
            self.effective_gesture(QuickGesture::SwipeDown, self.gestures.swipe_down),
        );
        match decision {
            Some(action) => {
                if let Some(pan) = &mut self.pan {
                    pan.fired = true;
                }
                self.page_offset = 0.0;
                match action {
                    PanAction::Gesture(gesture) => {
                        self.diag(format!(
                            "pan fired {} dx={dx:.0} dy={dy:.0} {ms}ms",
                            gesture.label()
                        ));
                        self.run_gesture_action(
                            gesture,
                            Some(pan_start),
                            Some(if dy < 0.0 {
                                QuickGesture::SwipeUp
                            } else {
                                QuickGesture::SwipeDown
                            }),
                        );
                    }
                    PanAction::NextPage => {
                        self.diag(format!("pan fired next-page dx={dx:.0} dy={dy:.0} {ms}ms"));
                        self.next_page_or_hint();
                    }
                    PanAction::PreviousPage => {
                        if self.page > 0 {
                            self.diag(format!(
                                "pan fired previous-page dx={dx:.0} dy={dy:.0} {ms}ms"
                            ));
                            let prev = self.page - 1;
                            self.set_page(prev);
                        } else {
                            self.diag(format!(
                                "pan blocked previous-page dx={dx:.0}: already first page"
                            ));
                        }
                    }
                    PanAction::CloseDrawer => {
                        self.diag(format!(
                            "pan fired close-apps overscroll={overscroll_dy:.0} dy={dy:.0} {ms}ms"
                        ));
                        self.reset_to_home();
                    }
                }
            }
            None => {
                // Finger-tracked page slide (horizontal home pans).
                if self.screen == Screen::Home && scroll_kind.is_none() && dx.abs() > dy.abs() {
                    self.page_offset = if self.motion_reduced() {
                        0.0
                    } else {
                        dx.clamp(-120.0, 120.0)
                    };
                }
            }
        }
    }

    /// Start dragging `kind` from `pos` (menu closes). Home/dock
    /// placements drag in place; drawer apps/shortcuts drag in
    /// (Apps closes); folder apps drag out (folder closes).
    /// Returns whether a drag started. Shared by the long-press
    /// Moved stream, the mouse path, and the pan stream — on
    /// device the pan ScrollEvents may be the only move stream
    /// that actually arrives (same delivery gap as list
    /// scrolling), so all three must behave identically.
    fn drag_for_kind(&self, kind: &PressKind, pos: (f32, f32)) -> Option<Drag> {
        match kind {
            PressKind::App(_, Source::Home(loc))
            | PressKind::Folder(_, Source::Home(loc))
            | PressKind::Shortcut(_, Source::Home(loc)) => {
                let from = *loc;
                self.placement_at(from).map(|placement| Drag {
                    placement,
                    from: Some(from),
                    from_folder: None,
                    pos,
                })
            }
            PressKind::App(app, Source::Drawer) => Some(Drag {
                placement: Placement::App(app.clone()),
                from: None,
                from_folder: None,
                pos,
            }),
            PressKind::Shortcut(sc, Source::Drawer) => Some(Drag {
                placement: Placement::Shortcut(sc.clone()),
                from: None,
                from_folder: None,
                pos,
            }),
            PressKind::App(app, Source::Folder(fid)) => Some(Drag {
                placement: Placement::App(app.clone()),
                from: None,
                from_folder: Some(*fid),
                pos,
            }),
            _ => None,
        }
    }

    fn start_drag_for_kind(&mut self, kind: &PressKind, pos: (f32, f32), via: &str) -> bool {
        let Some(drag) = self.drag_for_kind(kind, pos) else {
            self.diag(format!(
                "drag not started via {via} {}: no placement",
                press_kind_key(kind)
            ));
            return false;
        };
        self.menu = None;
        self.open_folder = None;
        if self.screen == Screen::Drawer {
            self.screen = Screen::Home;
            self.query.clear();
            self.search_focused = false;
            platform::hide_keyboard();
        }
        self.diag(format!(
            "drag started via {via} {} at ({:.0},{:.0})",
            press_kind_key(kind),
            pos.0,
            pos.1
        ));
        self.drag = Some(drag);
        true
    }

    /// Enter tap-to-place move mode from a menu (guaranteed
    /// fallback: needs only taps, which demonstrably arrive).
    fn start_move_mode(&mut self, kind: &PressKind, label: String) {
        let Some(drag) = self.drag_for_kind(kind, (0.0, 0.0)) else {
            self.set_status("Nothing to move there");
            return;
        };
        self.menu = None;
        self.open_folder = None;
        self.screen = Screen::Home;
        self.query.clear();
        self.search_focused = false;
        platform::hide_keyboard();
        self.diag(format!("move mode started {}", press_kind_key(kind)));
        self.set_status(format!("Moving {label}: tap a destination cell"));
        self.move_mode = Some(MoveMode {
            placement: drag.placement,
            from: drag.from,
            from_folder: drag.from_folder,
            label,
        });
    }

    /// Destination tap while in move mode. Returns true when the
    /// tap was consumed (placed, or cancelled on the origin).
    fn move_mode_tap(&mut self, pos: (f32, f32)) -> bool {
        if self.move_mode.is_none() || self.screen != Screen::Home || self.modal_open() {
            return false;
        }
        let Some(to) = self.loc_at(pos) else {
            return false; // dots/header: keep waiting (page change)
        };
        let mode = self.move_mode.take().expect("checked above");
        if Some(to) == mode.from {
            self.diag("move mode cancelled on origin".into());
            self.set_status("Move cancelled");
            return true;
        }
        self.diag(format!(
            "move mode drop {} at ({:.0},{:.0})",
            mode.label, pos.0, pos.1
        ));
        self.finish_drop(
            Drag {
                placement: mode.placement,
                from: mode.from,
                from_folder: mode.from_folder,
                pos,
            },
            pos,
        );
        true
    }

    fn cancel_move_mode(&mut self) {
        if self.move_mode.take().is_some() {
            self.diag("move mode cancelled".into());
            self.set_status("Move cancelled");
        }
    }

    /// Feed the current pan's accumulated travel into the drag:
    /// start it once past the threshold (long press claimed,
    /// menu open), then follow the finger absolutely. No-op
    /// once the drag was dropped/cancelled by another path
    /// (long-press Ended, Back), so a late pan event can never
    /// resurrect it.
    fn update_drag_from_pan(&mut self) {
        let Some(pan) = &self.pan else { return };
        let (start, dx, dy) = (pan.start, pan.dx, pan.dy);
        let pos = drag_pos_from_pan(start, dx, dy);
        if let Some(drag) = &mut self.drag {
            drag.pos = pos;
            return;
        }
        if !drag_should_start(dx, dy) {
            return;
        }
        let kind = self
            .long_press
            .as_ref()
            .and_then(|state| state.kind.clone());
        if let Some(kind) = kind {
            if self.start_drag_for_kind(&kind, pos, "pan") {
                if let Some(state) = &mut self.long_press {
                    state.dragging = true;
                }
            }
        }
    }

    /// Claimed GPUI long press (stationary hold ~500ms). `kind`
    /// is the cell under the finger, or None for the root
    /// empty-space listener. Returns true when claimed: the
    /// caller then prevent-defaults, which suppresses the tap
    /// and routes Moved/Ended here for drag-and-drop. Unclaimed
    /// holds fall through to the synthesized tap on release.
    fn on_long_press(
        &mut self,
        kind: Option<PressKind>,
        phase: TouchPhase,
        start: (f32, f32),
        pos: (f32, f32),
        inside: bool,
    ) -> bool {
        match phase {
            TouchPhase::Started => {
                if !inside {
                    return false;
                }
                if self.long_press.is_some() || self.drag.is_some() {
                    if kind.is_some() {
                        self.diag("long-press unclaimed: another long-press/drag active".into());
                    }
                    return false;
                }
                if self.move_mode.is_some() && kind.is_some() {
                    self.diag("long-press unclaimed: move mode active".into());
                    return false;
                }
                match kind {
                    Some(kind) => {
                        if self.modal_open() && self.open_folder.is_none() {
                            self.diag(format!(
                                "long-press unclaimed {}: modal overlay open",
                                press_kind_key(&kind)
                            ));
                            return false;
                        }
                        let key = press_kind_key(&kind);
                        self.diag(format!("long-press claimed {key}: menu opened"));
                        let anchor = self.anchor_for_kind(&kind, Some(start));
                        self.open_menu(&kind, anchor);
                        self.long_press = Some(LongPressState {
                            key,
                            kind: Some(kind),
                            start,
                            dragging: false,
                        });
                        true
                    }
                    None => {
                        // Root listener: empty home space only.
                        // Cell listeners run first (bubble,
                        // front-to-back) and stop propagation when
                        // they claim, so reaching here with a
                        // placement under the finger means that
                        // cell declined (modal) — do not fire.
                        if !self.is_empty_home_pos(start) {
                            return false;
                        }
                        let action = self.effective_gesture(
                            QuickGesture::LongPress,
                            self.gestures.long_press_empty,
                        );
                        if action == GestureAction::None {
                            self.diag("long-press empty unclaimed: action set to Nothing".into());
                            return false;
                        }
                        self.diag(format!(
                            "long-press empty claimed: {}",
                            if self.shell_prefs.quick_gesture == QuickGesture::LongPress {
                                "Quick menu"
                            } else {
                                action.label()
                            }
                        ));
                        self.long_press = Some(LongPressState {
                            key: "empty".into(),
                            kind: None,
                            start,
                            dragging: false,
                        });
                        self.run_gesture_action(action, Some(start), Some(QuickGesture::LongPress));
                        true
                    }
                }
            }
            TouchPhase::Moved => {
                let key = kind
                    .as_ref()
                    .map(press_kind_key)
                    .unwrap_or_else(|| "empty".into());
                let Some(state) = &mut self.long_press else {
                    return false;
                };
                // Root-canvas routing (0.8.0 drag fix): claiming
                // the long press opens the menu, and a modal
                // un-renders the body — including the very cell
                // canvas that claimed it. The claimed recognizer
                // also suppresses the pan stream, so Moved then
                // arrived only at the always-rendered root canvas
                // (kind None, key "empty"), mismatched the state
                // key, and was dropped: drag could never start.
                // The root canvas therefore routes Moved/Ended to
                // whatever long press is claimed.
                if !long_press_routes(kind.is_some(), &state.key, &key) {
                    return false;
                }
                if let Some(drag) = &mut self.drag {
                    drag.pos = pos;
                    return true;
                }
                let dx = pos.0 - state.start.0;
                let dy = pos.1 - state.start.1;
                if !drag_should_start(dx, dy) {
                    return true;
                }
                // Movement after long-press = drag (menu closes).
                let Some(kind) = state.kind.clone() else {
                    return true;
                };
                let started = self.start_drag_for_kind(&kind, pos, "long-press");
                if let Some(state) = &mut self.long_press {
                    state.dragging = started;
                }
                true
            }
            TouchPhase::Ended | TouchPhase::Cancelled => {
                let key = kind
                    .as_ref()
                    .map(press_kind_key)
                    .unwrap_or_else(|| "empty".into());
                let Some(state) = self.long_press.take() else {
                    return false;
                };
                // Root-canvas routing, as in Moved above.
                if !long_press_routes(kind.is_some(), &state.key, &key) {
                    self.long_press = Some(state);
                    return false;
                }
                let key = state.key.clone();
                if phase == TouchPhase::Cancelled {
                    self.drag = None;
                    self.diag(format!("long-press cancelled {key}"));
                    return true;
                }
                if let Some(drag) = self.drag.take() {
                    self.last_drop_at = Some(Instant::now());
                    self.diag(format!(
                        "long-press drop {key} at ({:.0},{:.0})",
                        pos.0, pos.1
                    ));
                    self.finish_drop(drag, pos);
                } else {
                    self.diag(format!("long-press released {key}"));
                }
                true
            }
        }
    }

    fn on_press_down(&mut self, kind: PressKind, pos: (f32, f32), cx: &mut Context<Self>) {
        self.press_seq += 1;
        let id = self.press_seq;
        self.press = Some(Press {
            id,
            kind,
            start: pos,
            pos,
            at: Instant::now(),
            menu_opened: false,
        });
        // Long-press timer: open the menu while still holding; moving
        // after that turns it into a drag (menu closes).
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(LONG_PRESS_MS as u64))
                .await;
            let _ = weak.update(cx, |this, cx| {
                let should_open = match &this.press {
                    Some(p) if p.id == id && !p.menu_opened && this.drag.is_none() => {
                        let dx = p.pos.0 - p.start.0;
                        let dy = p.pos.1 - p.start.1;
                        dx * dx + dy * dy < 24.0 * 24.0
                    }
                    _ => false,
                };
                if should_open {
                    let kind = this.press.as_ref().map(|p| (p.kind.clone(), p.start));
                    if let Some((kind, start)) = kind {
                        if let Some(p) = &mut this.press {
                            p.menu_opened = true;
                        }
                        let anchor = this.anchor_for_kind(&kind, Some(start));
                        this.open_menu(&kind, anchor);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn on_root_move(&mut self, pos: (f32, f32), cx: &mut Context<Self>) {
        if let Some(drag) = &mut self.drag {
            drag.pos = pos;
            cx.notify();
            return;
        }
        let Some(press) = &mut self.press else {
            // Background gesture tracking (page swipe / configured
            // swipe up/down).
            self.gesture_pos = pos;
            if let Some((sx, sy, at)) = self.gesture_start {
                // Apps: swipe down from the top closes to home.
                if self.screen == Screen::Drawer
                    && !self.modal_open()
                    && pos.1 - sy > 110.0
                    && (pos.1 - sy) > (pos.0 - sx).abs() * 1.5
                    && at.elapsed().as_millis() < 700
                    && self.drawer_offset.get() >= -1.0
                {
                    self.gesture_start = None;
                    self.reset_to_home();
                    cx.notify();
                    return;
                }
                let dx = pos.0 - sx;
                let dy = pos.1 - sy;
                if self.screen == Screen::Home && !self.modal_open() && !self.gesture_consumed {
                    if dy.abs() > 72.0
                        && dy.abs() > dx.abs() * 1.5
                        && at.elapsed().as_millis() < 700
                    {
                        let action = if dy < 0.0 {
                            self.effective_gesture(QuickGesture::SwipeUp, self.gestures.swipe_up)
                        } else {
                            self.effective_gesture(
                                QuickGesture::SwipeDown,
                                self.gestures.swipe_down,
                            )
                        };
                        if action != GestureAction::None {
                            self.gesture_start = None;
                            self.run_gesture_action(
                                action,
                                Some((sx, sy)),
                                Some(if dy < 0.0 {
                                    QuickGesture::SwipeUp
                                } else {
                                    QuickGesture::SwipeDown
                                }),
                            );
                            cx.notify();
                            return;
                        }
                    }
                    // Reduced motion (G15): no finger-tracked page
                    // slide; the page still turns on the swipe
                    // threshold/release, instantly.
                    self.page_offset = if self.motion_reduced() {
                        0.0
                    } else {
                        dx.clamp(-120.0, 120.0)
                    };
                    cx.notify();
                }
            }
            return;
        };
        press.pos = pos;
        let dx = pos.0 - press.start.0;
        let dy = pos.1 - press.start.1;
        let dist2 = dx * dx + dy * dy;
        // Quick vertical swipe from an icon runs the configured
        // swipe action, not a drag.
        if self.screen == Screen::Home
            && !press.menu_opened
            && dy.abs() > 90.0
            && dy.abs() > dx.abs() * 1.5
            && press.at.elapsed().as_millis() < 700
        {
            // Field-disjoint version of `effective_gesture`:
            // `press` mutably borrows `self.press` here.
            let (slot, configured) = if dy < 0.0 {
                (QuickGesture::SwipeUp, self.gestures.swipe_up)
            } else {
                (QuickGesture::SwipeDown, self.gestures.swipe_down)
            };
            let action =
                if self.shell_prefs.quick_gesture == slot && configured == GestureAction::None {
                    GestureAction::HomeOptions
                } else {
                    configured
                };
            if action != GestureAction::None {
                let start = press.start;
                self.press = None;
                self.run_gesture_action(
                    action,
                    Some(start),
                    Some(if dy < 0.0 {
                        QuickGesture::SwipeUp
                    } else {
                        QuickGesture::SwipeDown
                    }),
                );
                cx.notify();
                return;
            }
        }
        // Horizontal page swipe before long-press.
        if self.screen == Screen::Home
            && !press.menu_opened
            && dx.abs() > 48.0
            && dx.abs() > dy.abs() * 1.5
            && press.at.elapsed().as_millis() < 700
        {
            if dx < 0.0 {
                self.next_page_or_hint();
            } else if self.page > 0 {
                let prev = self.page - 1;
                self.set_page(prev);
            }
            self.press = None;
            self.page_offset = 0.0;
            cx.notify();
            return;
        }
        // Drag starts after long-press (menu open) + movement.
        // Home/dock placements drag in place; drawer apps drag in
        // (drawer closes, drop places on home). Folder items keep
        // menu actions.
        let long_enough = press.at.elapsed().as_millis() >= LONG_PRESS_MS;
        if long_enough && dist2 > DRAG_START_PX * DRAG_START_PX {
            let kind = press.kind.clone();
            if self.start_drag_for_kind(&kind, pos, "mouse") {
                cx.notify();
            }
        }
    }

    fn on_root_up(&mut self, pos: (f32, f32), cx: &mut Context<Self>) {
        self.page_offset = 0.0;
        if let Some(drag) = self.drag.take() {
            self.press = None;
            self.last_drop_at = Some(Instant::now());
            self.finish_drop(drag, pos);
            cx.notify();
            return;
        }
        if let Some((sx, sy, at)) = self.gesture_start.take() {
            let dx = pos.0 - sx;
            let dy = pos.1 - sy;
            if self.screen == Screen::Home
                && self.press.is_none()
                && !self.gesture_consumed
                && dx.abs() > 48.0
                && dx.abs() > dy.abs() * 1.2
                && at.elapsed().as_millis() < 700
            {
                if dx < 0.0 {
                    self.next_page_or_hint();
                } else if self.page > 0 {
                    let prev = self.page - 1;
                    self.set_page(prev);
                }
                cx.notify();
                return;
            }
            // Double-tap on empty home space. A single empty tap
            // does nothing today, so no tap delay is needed.
            let empty_tap = self.press.is_none()
                && !self.gesture_consumed
                && dx * dx + dy * dy < 24.0 * 24.0
                && at.elapsed().as_millis() < 400
                && self.is_empty_home_pos(pos);
            if empty_tap
                && self.effective_gesture(QuickGesture::DoubleTap, self.gestures.double_tap_empty)
                    != GestureAction::None
            {
                let is_double = match self.last_empty_tap {
                    Some(((lx, ly), lat)) => {
                        lat.elapsed().as_millis() < 350
                            && (pos.0 - lx).powi(2) + (pos.1 - ly).powi(2) < 48.0 * 48.0
                    }
                    None => false,
                };
                if is_double {
                    self.last_empty_tap = None;
                    let action = self
                        .effective_gesture(QuickGesture::DoubleTap, self.gestures.double_tap_empty);
                    self.run_gesture_action(action, Some(pos), Some(QuickGesture::DoubleTap));
                    cx.notify();
                    return;
                }
                self.last_empty_tap = Some((pos, Instant::now()));
            }
        }
        self.gesture_consumed = false;
        let Some(press) = self.press.take() else {
            return;
        };
        let dx = pos.0 - press.start.0;
        let dy = pos.1 - press.start.1;
        let tap = dx * dx + dy * dy < 24.0 * 24.0 && press.at.elapsed().as_millis() < 600;
        if tap && !press.menu_opened {
            match &press.kind {
                PressKind::App(app, _) => {
                    let app = app.clone();
                    self.launch(&app);
                }
                PressKind::Folder(id, _) => {
                    self.open_folder = Some(*id);
                }
                PressKind::Shortcut(sc, _) => {
                    let sc = sc.clone();
                    self.launch_shortcut_placement(&sc);
                }
            }
            cx.notify();
        } else if press.at.elapsed().as_millis() >= LONG_PRESS_MS && !press.menu_opened {
            // Timer race fallback: treat as long-press.
            let anchor = self.anchor_for_kind(&press.kind, Some(press.start));
            self.open_menu(&press.kind, anchor);
            cx.notify();
        }
    }

    /// One Back press from `source` (`"gpui-gesture"` or
    /// `"platform"`): close exactly the topmost layer (see
    /// `back_decision`), never the app. Every press is recorded
    /// in diagnostics. The two sources can both fire for one
    /// physical press (GPUI predictive-back gesture + Android
    /// OnBackPressedCallback queueing a `back` platform event),
    /// so a different-source press within 600ms of the last is
    /// treated as the same press; deliberate repeated presses
    /// from one source always count.
    fn handle_back(&mut self, source: &'static str) -> BackAction {
        if let Some((at, last_source)) = self.last_back {
            if last_source != source && at.elapsed() < Duration::from_millis(600) {
                self.diag(format!(
                    "back: duplicate from {source} ignored (already handled via {last_source})"
                ));
                return BackAction::Noop;
            }
        }
        self.last_back = Some((Instant::now(), source));
        if self.feed_open || self.feed_hint || self.feed_pending_open {
            // Back also cancels a queued feed open, so the panel
            // cannot pop up after the provider connects.
            self.close_feed();
            return BackAction::Noop;
        }
        let action = back_decision(BackState {
            agent_pending: self.agent_pending.is_some(),
            quick_menu: self.quick_open,
            home_options: self.home_options,
            widget_editor: self.widget_editor.is_some(),
            drag: self.drag.is_some() || self.move_mode.is_some(),
            alias_editor: self.alias_edit.is_some(),
            rebind_prompt: self.rebind_prompt_open && !self.pending_rebind.is_empty(),
            pin_prompt: self.pin_prompt.is_some(),
            widget_menu: self.widget_menu.is_some(),
            menu: self.menu.is_some(),
            rename_folder: self.rename_folder.is_some(),
            open_folder: self.open_folder.is_some(),
            screen: Some(self.screen),
        });
        self.diag(format!(
            "back via {source}: {action:?} (screen {}, modal {:?})",
            self.screen_name(),
            topmost_modal(self.modal_flags())
        ));
        match action {
            BackAction::DenyAgentPrompt => {
                // The caller gets a `denied` error; nothing is
                // granted or executed.
                self.resolve_agent_pending(AgentDecision::Deny);
            }
            BackAction::CloseQuickMenu => self.quick_open = false,
            BackAction::CloseHomeOptions => self.home_options = false,
            BackAction::CancelWidgetEditor => self.close_widget_editor(),
            BackAction::CancelDrag => {
                self.drag = None;
                self.move_mode = None;
                self.long_press = None;
                self.press = None;
                self.page_offset = 0.0;
            }
            BackAction::CloseAliasEditor => {
                self.alias_edit = None;
                self.alias_text.clear();
                platform::hide_keyboard();
            }
            BackAction::DeferRebindPrompt => {
                // Defer: queue and placeholders stay; Settings reopens.
                self.rebind_prompt_open = false;
            }
            BackAction::DeclinePinPrompt => {
                platform::decline_pin();
                self.pin_prompt = None;
            }
            BackAction::CloseWidgetMenu => self.widget_menu = None,
            BackAction::CloseMenu => self.menu = None,
            BackAction::CancelFolderRename => {
                self.rename_folder = None;
                platform::hide_keyboard();
            }
            BackAction::CloseFolder => self.open_folder = None,
            BackAction::GoHome => {
                // Apps/search or Settings -> Home (page preserved;
                // only the HOME intent resets to the first page).
                self.screen = Screen::Home;
                self.query.clear();
                self.search_focused = false;
                platform::hide_keyboard();
            }
            BackAction::GoSettings => {
                // Widgets / icon picker -> Settings, where both
                // are launched from.
                self.screen = Screen::Settings;
                self.query.clear();
                self.search_focused = false;
                self.override_app = None;
                platform::hide_keyboard();
            }
            BackAction::Noop => {}
        }
        action
    }

    fn back(&mut self, cx: &mut Context<Self>) {
        self.handle_back("gpui-gesture");
        cx.notify();
    }

    // ---- M2 helpers ----
    fn refresh_badges(&mut self) {
        if self.settings.badges_enabled {
            self.badges.set_counts(
                platform::badge_counts()
                    .into_iter()
                    .map(|(pkg, profile, count)| (pkg, ProfileId(profile), count)),
            );
        } else {
            self.badges.clear();
        }
    }

    fn badge_count(&self, app: &AppId) -> u32 {
        if self.settings.badges_enabled {
            self.badges.count_for_app(app)
        } else {
            0
        }
    }

    fn launch_shortcut_placement(&mut self, sc: &ShortcutPlacement) {
        if let Some((last, at)) = &self.last_launch {
            if last == &sc.app && at.elapsed() < Duration::from_millis(600) {
                return;
            }
        }
        if self.profile_is_locked(sc.app.profile) {
            self.set_status("Shortcut app not available (profile locked)");
            return;
        }
        let Some(info) = self.apps.get(&sc.app) else {
            self.set_status("Shortcut app not available");
            return;
        };
        if info.quiet {
            self.set_status(format!("{} is paused (profile off)", info.label));
            return;
        }
        let key = info.key.clone();
        match platform::launch_shortcut(&key, &sc.shortcut_id) {
            Ok(()) => {
                self.record_launch(&sc.app);
                self.last_launch = Some((sc.app.clone(), Instant::now()));
                self.menu = None;
                self.open_folder = None;
                self.screen = Screen::Home;
                self.query.clear();
                self.search_focused = false;
                platform::hide_keyboard();
            }
            Err(e) => self.set_status(format!("Shortcut failed: {e}")),
        }
    }

    /// Open the widget picker with a fresh filter. Instant:
    /// a fresh cached list renders immediately; a stale/empty
    /// cache shows the skeleton and loads on the next poll
    /// tick (after first paint), never blocking the open.
    fn open_widgets(&mut self) {
        self.query.clear();
        self.search_focused = false;
        self.widgets_scroll.set_offset(point(px(0.0), px(0.0)));
        self.screen = Screen::Widgets;
        let fresh = self
            .widget_providers_at
            .map(|at| at.elapsed() < Duration::from_secs(300))
            .unwrap_or(false);
        if !fresh {
            self.widget_providers_loading = true;
        }
    }

    fn load_widget_providers(&mut self) {
        let started = Instant::now();
        self.widget_providers = platform::list_widget_providers();
        // Keep already-decoded icons; decode only new keys.
        let keys: std::collections::HashSet<&str> = self
            .widget_providers
            .iter()
            .map(|p| p.key.as_str())
            .collect();
        self.provider_icons.retain(|k, _| keys.contains(k.as_str()));
        for provider in &self.widget_providers {
            if !self.provider_icons.contains_key(&provider.key) {
                if let Some(icon) = decode_icon(&provider.icon_png) {
                    self.provider_icons.insert(provider.key.clone(), icon);
                }
            }
        }
        self.widget_providers_at = Some(Instant::now());
        self.widget_picker_load_ms = Some(started.elapsed().as_millis());
        self.diag(format!(
            "widget picker loaded {} provider(s) in {}ms",
            self.widget_providers.len(),
            started.elapsed().as_millis()
        ));
    }

    fn widget_span(provider: &platform::WidgetProvider, grid: GridSpec) -> (u8, u8) {
        let span = |target: i32, min_dp: i32, max_cells: u8| -> u8 {
            let cells = if target > 0 {
                target
            } else if min_dp > 0 {
                // ~70dp per cell is the platform sizing rule of thumb.
                (min_dp + 30) / 70
            } else {
                2
            };
            cells.clamp(1, max_cells as i32) as u8
        };
        (
            span(provider.target_cell_w, provider.min_width_dp, grid.cols),
            span(provider.target_cell_h, provider.min_height_dp, grid.rows),
        )
    }

    fn on_widget_ready(&mut self, id: i32) {
        let Some((pending_id, provider)) = self.pending_widget.take() else {
            return;
        };
        if pending_id != id {
            platform::delete_widget(id);
            return;
        }
        // Repair: swap the fresh binding into the old placement.
        if let Some(old_id) = self.widget_repair_old.take() {
            let mut replaced = false;
            for w in &mut self.layout.widgets {
                if w.app_widget_id == old_id {
                    w.app_widget_id = id;
                    w.provider_package = provider.package.clone();
                    w.provider_class = provider.class.clone();
                    w.profile = ProfileId(provider.profile_id);
                    replaced = true;
                }
            }
            if replaced {
                self.widget_errors.remove(&old_id);
                self.widget_visibility.on_unloaded(old_id, "repaired");
                self.widget_visibility.on_unloaded(id, "awaiting_views");
                self.last_widget_spec.clear();
                platform::delete_widget(old_id);
                self.screen = Screen::Home;
                self.after_layout_change();
                self.diag(format!("widget repair done old={old_id} new={id}"));
                self.set_status(format!("Widget repaired: {}", provider.package));
            } else {
                platform::delete_widget(id);
                self.set_status("Widget repair: placement gone, new binding removed");
            }
            return;
        }
        // Import rebind: place at the exported rect/span when it
        // still fits, else first free rect on that page, else a new
        // page. The spec is consumed either way; failure is
        // reported, never silently dropped.
        if let Some(spec) = self.rebind_in_flight.take() {
            // Spec consumed either way: persist the remaining
            // queue before reporting/prompting for the next one.
            self.persist_rebind_queue();
            let placed = self.place_rebound_widget(id, &spec);
            match placed {
                Ok(page) => {
                    self.page = page;
                    self.screen = Screen::Home;
                    self.after_layout_change();
                    self.set_status(format!("Widget restored: {}", spec.provider_package));
                }
                Err(e) => {
                    platform::delete_widget(id);
                    self.set_status(format!(
                        "Could not restore widget {}: {e}",
                        spec.provider_package
                    ));
                }
            }
            self.rebind_prompt_open = !self.pending_rebind.is_empty();
            return;
        }
        let (span_cols, span_rows) = Self::widget_span(&provider, self.layout.grid);
        let mut page = self.page;
        let spot = self
            .layout
            .first_free_rect(page, span_cols, span_rows)
            .or_else(|| {
                page = self.layout.add_page();
                self.layout.first_free_rect(page, span_cols, span_rows)
            });
        let Some((col, row)) = spot else {
            platform::delete_widget(id);
            self.set_status("No room for that widget");
            return;
        };
        let placement = WidgetPlacement {
            app_widget_id: id,
            provider_package: provider.package.clone(),
            provider_class: provider.class.clone(),
            profile: ProfileId(provider.profile_id),
            page,
            col,
            row,
            span_cols,
            span_rows,
        };
        match self.layout.place_widget(placement) {
            Ok(()) => {
                self.page = page;
                self.screen = Screen::Home;
                self.after_layout_change();
                self.set_status(format!("Widget added: {}", provider.label));
                if self.pending_pin_widget {
                    self.pending_pin_widget = false;
                    self.pin_prompt = None;
                    if let Err(e) = platform::accept_pin(id) {
                        self.set_status(format!("Pin accept failed: {e}"));
                    }
                }
            }
            Err(e) => {
                platform::delete_widget(id);
                self.set_status(format!("Could not place widget: {e}"));
            }
        }
    }

    fn place_rebound_widget(&mut self, id: i32, spec: &ExportedWidget) -> Result<usize, String> {
        let span_cols = spec.span_cols.min(self.layout.grid.cols).max(1);
        let span_rows = spec.span_rows.min(self.layout.grid.rows).max(1);
        let mut candidate = spec.clone();
        candidate.span_cols = span_cols;
        candidate.span_rows = span_rows;
        if candidate.page >= self.layout.pages.len() {
            candidate.page = self.layout.pages.len() - 1;
        }
        // Exported rect first.
        let placement = candidate.bind(id).map_err(|e| e.to_string())?;
        if self.layout.place_widget(placement).is_ok() {
            return Ok(candidate.page);
        }
        // Then first free rect on the exported page.
        if let Some((col, row)) = self
            .layout
            .first_free_rect(candidate.page, span_cols, span_rows)
        {
            candidate.col = col;
            candidate.row = row;
            let placement = candidate.bind(id).map_err(|e| e.to_string())?;
            self.layout
                .place_widget(placement)
                .map_err(|e| e.to_string())?;
            return Ok(candidate.page);
        }
        // Then a fresh page.
        let page = self.layout.add_page();
        candidate.page = page;
        candidate.col = 0;
        candidate.row = 0;
        let placement = candidate.bind(id).map_err(|e| e.to_string())?;
        self.layout
            .place_widget(placement)
            .map_err(|e| e.to_string())?;
        Ok(page)
    }

    // ---- native widget editor (M3 track G) ----
    /// Open the native move/resize frame for a placed widget. The
    /// widget menu closes first and the overlay is re-synced
    /// visible before the editor shows, in JNI queue order.
    fn open_widget_editor(&mut self, id: i32) {
        let Some(widget) = self.layout.widget(id).cloned() else {
            self.set_status("Widget no longer placed");
            return;
        };
        self.widget_menu = None;
        self.menu = None;
        self.screen = Screen::Home;
        self.page = widget.page;
        self.page_offset = 0.0;
        self.last_widget_spec.clear();
        self.sync_widget_overlay();
        let info = platform::widget_info(id);
        let (resize_mode, min_w, min_h, max_w, max_h) = match &info {
            Some(info) => (
                info.resize_mode,
                info.min_width_dp,
                info.min_height_dp,
                info.max_width_dp,
                info.max_height_dp,
            ),
            // Provider unknown to the system: move-only frame.
            None => (0, 0, 0, 0, 0),
        };
        match platform::show_widget_editor(id, resize_mode, min_w, min_h, max_w, max_h) {
            Ok(()) => {
                self.widget_editor = Some(WidgetEditorState { id, preview: None });
                self.set_status(
                    "Drag the widget to move it, drag its edges to resize. Done editing when finished.",
                );
            }
            Err(e) => self.set_status(format!("Widget editor failed: {e}")),
        }
    }

    fn close_widget_editor(&mut self) {
        if self.widget_editor.take().is_some() {
            let _ = platform::hide_widget_editor();
            // Force an overlay re-sync so the host view returns to
            // the layout rect even if the spec string is unchanged.
            self.last_widget_spec.clear();
        }
    }

    /// Snapped rect for an editor drag rect, plus whether it fits.
    fn widget_editor_target(
        &self,
        id: i32,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    ) -> Option<((u8, u8, u8, u8), bool)> {
        let widget = self.layout.widget(id)?;
        let snapped = snap_widget_rect(
            self.layout.grid,
            self.cell_w(),
            self.cell_h(),
            self.grid_top(),
            x,
            y,
            w,
            h,
        );
        let mut trial = self.layout.clone();
        let fits = match trial.widgets.iter_mut().find(|w| w.app_widget_id == id) {
            Some(candidate) => {
                candidate.page = widget.page;
                candidate.col = snapped.0;
                candidate.row = snapped.1;
                candidate.span_cols = snapped.2;
                candidate.span_rows = snapped.3;
                trial.validate().is_ok()
            }
            None => false,
        };
        Some((snapped, fits))
    }

    fn on_widget_editor_event(
        &mut self,
        kind: WidgetEditorEvent,
        parts: &mut std::str::SplitWhitespace<'_>,
    ) {
        let Some(id) = parts.next().and_then(|v| v.parse::<i32>().ok()) else {
            return;
        };
        let mut num = || parts.next().and_then(|v| v.parse::<f32>().ok());
        let (x, y, w, h) = (num(), num(), num(), num());
        let (Some(x), Some(y), Some(w), Some(h)) = (x, y, w, h) else {
            return;
        };
        if self.widget_editor.as_ref().map(|e| e.id) != Some(id) {
            return;
        }
        let Some((snapped, fits)) = self.widget_editor_target(id, x, y, w, h) else {
            self.close_widget_editor();
            return;
        };
        match kind {
            WidgetEditorEvent::Move => {
                if let Some(editor) = &mut self.widget_editor {
                    editor.preview = Some(snapped);
                }
            }
            WidgetEditorEvent::Cancel => {
                if let Some(editor) = &mut self.widget_editor {
                    editor.preview = None;
                }
                self.last_widget_spec.clear();
                self.set_status("Widget move cancelled");
            }
            WidgetEditorEvent::Done => {
                if let Some(editor) = &mut self.widget_editor {
                    editor.preview = None;
                }
                if !fits {
                    self.last_widget_spec.clear();
                    self.set_status("Widget does not fit there — unchanged");
                    return;
                }
                let mut trial = self.layout.clone();
                if let Some(candidate) = trial.widgets.iter_mut().find(|w| w.app_widget_id == id) {
                    candidate.col = snapped.0;
                    candidate.row = snapped.1;
                    candidate.span_cols = snapped.2;
                    candidate.span_rows = snapped.3;
                }
                if trial.validate().is_ok() {
                    self.layout = trial;
                    self.after_layout_change();
                    // Editor stays open (frame follows the snapped
                    // sync) for further adjustment; Done chip closes.
                    self.set_status(format!(
                        "Widget at column {}, row {}, size {} by {}",
                        snapped.0 + 1,
                        snapped.1 + 1,
                        snapped.2,
                        snapped.3
                    ));
                } else {
                    self.last_widget_spec.clear();
                    self.set_status("Widget does not fit there — unchanged");
                }
            }
        }
    }

    // ---- backup export / import / undo / rebind (M3 track C) ----
    /// Export via preview + v3 bundle encoding. Private Space
    /// profiles are excluded unless the user opted in for this
    /// session (Settings switch, default off, warning in its
    /// label); work/clone profiles travel, since their layout is
    /// legitimate backup content. Frequency counts, badge counts
    /// and logs have no representation in the format.
    fn export_backup(&mut self, zip: bool) {
        self.refresh_profiles();
        let private = self.private_profiles();
        let excluded: Vec<ProfileId> = if self.include_private_in_export {
            Vec::new()
        } else {
            private.clone()
        };
        // Gestures always travel: they name no profile or package,
        // so Private Space exclusion never filters them.
        let options = ExportOptions::excluding_profiles(excluded).with_gestures(self.gestures);
        let preview = match rustyhome_core::preview_export(
            &self.layout,
            &self.settings,
            &self.aliases,
            &options,
        ) {
            Ok(preview) => preview,
            Err(e) => {
                self.set_status(format!("Export failed: {e}"));
                return;
            }
        };
        let excluded_items = preview.excluded_placements
            + preview.excluded_folder_items
            + preview.excluded_widgets
            + preview.excluded_aliases
            + preview.excluded_icon_overrides;
        let exported_at = now_unix();
        let bundle = match rustyhome_core::encode_export_bundle(
            &self.layout,
            &self.settings,
            &self.aliases,
            &options,
            exported_at,
        ) {
            Ok(bundle) => bundle,
            Err(e) => {
                self.set_status(format!("Export failed: {e}"));
                return;
            }
        };
        let mut summary = if zip {
            "Backup ZIP exported".to_string()
        } else {
            "Backup JSON exported".to_string()
        };
        if excluded_items > 0 {
            summary.push_str(&format!(
                " ({excluded_items} Private Space item(s) excluded)"
            ));
        } else if self.include_private_in_export && !private.is_empty() {
            summary.push_str(" (includes Private Space items)");
        }
        let result = if zip {
            let entries = backup_zip_entries(&bundle, exported_at, excluded_items);
            match platform::encode_backup_zip_spec(&entries) {
                Ok(spec) => platform::export_backup_zip(&spec),
                Err(e) => Err(e),
            }
        } else {
            platform::export_layout(&bundle)
        };
        match result {
            Ok(()) => self.last_export_summary = Some(summary),
            Err(e) => self.set_status(format!("Export failed: {e}")),
        }
    }

    fn confirm_backup_passphrase(&mut self) {
        let Some(mode) = self.backup_pass_mode.take() else {
            return;
        };
        let passphrase = std::mem::take(&mut self.passphrase_text);
        platform::hide_keyboard();
        if passphrase.chars().count() < platform::MIN_BACKUP_PASSPHRASE_CHARS
            && mode != BackupPassMode::Import
        {
            self.backup_pass_mode = Some(mode);
            self.set_status(format!(
                "Passphrase needs at least {} characters",
                platform::MIN_BACKUP_PASSPHRASE_CHARS
            ));
            platform::show_keyboard();
            return;
        }
        match mode {
            BackupPassMode::Import => {
                if let Err(e) = platform::import_encrypted_backup_zip(&passphrase) {
                    self.set_status(format!("Import failed: {e}"));
                }
            }
            BackupPassMode::Export | BackupPassMode::AutoBackupNow => {
                match self.encrypted_backup_spec() {
                    Ok(spec) => {
                        let result = if mode == BackupPassMode::Export {
                            platform::export_encrypted_backup_zip(&spec, &passphrase)
                        } else {
                            platform::auto_backup_now(&spec, &passphrase)
                        };
                        match result {
                            Ok(()) => self.set_status(
                                "Encrypted backup started (AES-256-GCM, passphrase never stored)",
                            ),
                            Err(e) => self.set_status(format!("Encrypted backup failed: {e}")),
                        }
                    }
                    Err(e) => self.set_status(format!("Encrypted backup failed: {e}")),
                }
            }
        }
    }

    fn encrypted_backup_spec(&mut self) -> Result<String, String> {
        self.refresh_profiles();
        let excluded: Vec<ProfileId> = if self.include_private_in_export {
            Vec::new()
        } else {
            self.private_profiles()
        };
        let options = ExportOptions::excluding_profiles(excluded).with_gestures(self.gestures);
        let exported_at = now_unix();
        let bundle = rustyhome_core::encode_export_bundle(
            &self.layout,
            &self.settings,
            &self.aliases,
            &options,
            exported_at,
        )
        .map_err(|e| e.to_string())?;
        let entries = backup_zip_entries(&bundle, exported_at, 0);
        platform::encode_backup_zip_spec(&entries)
    }

    fn on_import_ready(&mut self) {
        let Some(text) = platform::take_imported_layout() else {
            self.set_status("Import failed: empty file");
            return;
        };
        self.import_from_text(&text);
    }

    fn on_import_zip_ready(&mut self) {
        let Some(spec) = platform::take_imported_backup_zip() else {
            self.set_status("Import failed: empty backup");
            return;
        };
        let entries = match platform::parse_backup_zip_spec(&spec) {
            Ok(entries) => entries,
            Err(e) => {
                self.set_status(format!("Import failed: {e}"));
                return;
            }
        };
        match layout_text_from_backup_entries(&entries) {
            Ok(text) => self.import_from_text(&text),
            Err(e) => self.set_status(format!("Import failed: {e}")),
        }
    }

    /// Validate an import (v1-v3 envelope, or a bare layout object
    /// whose widget host ids are converted to rebind specs, never
    /// trusted) and apply it with an undo snapshot persisted first.
    /// On any error the current layout is untouched.
    fn import_from_text(&mut self, text: &str) {
        let prepared = match rustyhome_core::prepare_import_with_gestures(
            &self.layout,
            &self.settings,
            &self.aliases,
            Some(self.gestures),
            text,
            now_unix(),
        ) {
            Ok(prepared) => prepared,
            Err(envelope_error) => {
                // Bare layout object (e.g. a copy of the on-device
                // layout file), as accepted before M3.
                match rustyhome_core::decode_layout(text) {
                    Ok((mut layout, settings)) => {
                        let widgets = layout
                            .widgets
                            .drain(..)
                            .map(|w| ExportedWidget::from_placement(&w))
                            .collect();
                        let undo = match ImportUndoSnapshot::capture_with_gestures(
                            &self.layout,
                            &self.settings,
                            &self.aliases,
                            Some(self.gestures),
                            now_unix(),
                        ) {
                            Ok(undo) => undo,
                            Err(e) => {
                                self.set_status(format!("Import failed: {e}"));
                                return;
                            }
                        };
                        rustyhome_core::PreparedImport {
                            bundle: rustyhome_core::ExportBundle {
                                layout,
                                settings,
                                aliases: AliasStore::new(),
                                widgets,
                                // Bare layout carries no gestures:
                                // current ones stay untouched.
                                gestures: None,
                                exported_at_unix: None,
                                envelope_version: 0,
                            },
                            undo,
                        }
                    }
                    Err(_) => {
                        self.set_status(format!("Import failed: {envelope_error}"));
                        return;
                    }
                }
            }
        };
        self.apply_prepared_import(prepared);
    }

    fn apply_prepared_import(&mut self, prepared: rustyhome_core::PreparedImport) {
        let rustyhome_core::PreparedImport { bundle, undo } = prepared;
        // Persist the undo snapshot before changing anything; if it
        // cannot be written, the import does not happen.
        if let Some(path) = &self.undo_path {
            if let Err(e) = atomic_write(path, undo.encode().as_bytes()) {
                self.set_status(format!("Import aborted, could not save undo: {e}"));
                return;
            }
        }
        // A superseded undo snapshot's orphaned widget ids are
        // deleted now (they were kept bound only for that undo).
        let current_ids: HashSet<i32> = self
            .layout
            .widgets
            .iter()
            .map(|w| w.app_widget_id)
            .collect();
        for id in self.undo_widget_ids.drain(..) {
            if !current_ids.contains(&id) {
                platform::delete_widget(id);
            }
        }
        self.undo_widget_ids = undo
            .layout()
            .widgets
            .iter()
            .map(|w| w.app_widget_id)
            .collect();
        self.undo_available = self.undo_path.is_some();

        // Missing-app report against the imported layout, before
        // pruning decides what stays.
        self.refresh_profiles();
        let installed: HashSet<AppId> = self.apps.keys().cloned().collect();
        let mut present_profiles: HashSet<ProfileId> =
            self.apps.keys().map(|a| a.profile).collect();
        present_profiles.extend(self.profiles.iter().map(|p| ProfileId(p.profile_id)));
        present_profiles.insert(ProfileId::PERSONAL);
        let (missing_report, missing_count) =
            missing_apps_report(&bundle.layout, &installed, &present_profiles);

        self.close_widget_editor();
        self.widget_menu = None;
        self.menu = None;
        self.open_folder = None;
        self.alias_edit = None;
        // Old widget host ids stay bound (views un-synced) while
        // undo is available, so undo restores live widgets; they
        // are deleted on undo-dismiss or the next import.
        self.layout = bundle.layout;
        self.widget_visibility.clear();
        self.widget_errors.clear();
        self.settings = bundle.settings;
        self.aliases = bundle.aliases;
        // Gestures replace wholesale only when the envelope
        // carried them; an older export (None) leaves the current
        // ones untouched, never reset to defaults.
        if let Some(gestures) = bundle.gestures {
            self.gestures = gestures;
            self.save_gestures();
        }
        self.page = 0;
        self.pending_rebind = bundle.widgets;
        self.rebind_in_flight = None;
        // Persist the queue before prompting, so a restart (or a
        // crash before the first prompt) re-prompts instead of
        // dropping the widgets. An empty queue clears any queue
        // a previous import left behind.
        let rebind_saved = self.persist_rebind_queue();
        self.rebind_prompt_open = !self.pending_rebind.is_empty();
        self.save_aliases();
        self.rebuild_index();
        self.prune_layout();
        self.refresh_icons();
        self.refresh_badges();
        self.after_layout_change();

        let widget_count = self.pending_rebind.len();
        let mut report_lines = Vec::new();
        if !missing_report.is_empty() {
            report_lines.push(missing_report);
        }
        if widget_count > 0 {
            report_lines.push(format!(
                "{widget_count} widget(s) to restore — rustyhome will prompt for each;                  placeholders mark their places until then."
            ));
            if !rebind_saved {
                report_lines.push(
                    "Warning: the widget restore list could not be saved;                      restarting rustyhome before restoring may lose it."
                        .to_string(),
                );
            }
        }
        if self.undo_available {
            report_lines.push("Undo is available in Settings until dismissed.".to_string());
        }
        self.import_report = if report_lines.is_empty() {
            None
        } else {
            Some(report_lines.join("\n"))
        };
        self.screen = Screen::Home;
        let mut status = "Layout imported".to_string();
        if widget_count > 0 {
            status.push_str(&format!(" · {widget_count} widget(s) to restore"));
        }
        if missing_count > 0 {
            status.push_str(&format!(" · {missing_count} app(s) missing"));
        }
        if self.undo_available {
            status.push_str(" · undo in Settings");
        }
        self.set_status(status);
    }

    /// Restore the pre-import snapshot exactly (layout incl. widget
    /// host ids, settings, aliases). Widgets bound since the import
    /// are deleted; frequency counts are untouched throughout.
    fn undo_import(&mut self) {
        let Some(path) = &self.undo_path else {
            return;
        };
        let snapshot = match std::fs::read_to_string(path)
            .map_err(|e| e.to_string())
            .and_then(|text| ImportUndoSnapshot::decode(&text).map_err(|e| e.to_string()))
        {
            Ok(snapshot) => snapshot,
            Err(e) => {
                self.set_status(format!("Undo unavailable: {e}"));
                return;
            }
        };
        // Read before into_parts consumes the snapshot. None
        // (snapshot from an older build) leaves gestures as-is.
        let restored_gestures = snapshot.gestures();
        let (layout, settings, aliases) = snapshot.into_parts();
        let restored_ids: HashSet<i32> = layout.widgets.iter().map(|w| w.app_widget_id).collect();
        for widget in &self.layout.widgets {
            if !restored_ids.contains(&widget.app_widget_id) {
                platform::delete_widget(widget.app_widget_id);
            }
        }
        self.close_widget_editor();
        self.layout = layout;
        self.widget_visibility.clear();
        self.widget_errors.clear();
        self.settings = settings;
        self.aliases = aliases;
        if let Some(gestures) = restored_gestures {
            self.gestures = gestures;
            self.save_gestures();
        }
        self.page = 0;
        self.pending_rebind.clear();
        self.rebind_in_flight = None;
        self.rebind_prompt_open = false;
        // Undo supersedes the queue: clear its persisted file.
        self.persist_rebind_queue();
        self.import_report = None;
        self.undo_available = false;
        self.undo_widget_ids.clear();
        if let Some(path) = &self.undo_path {
            let _ = std::fs::remove_file(path);
        }
        self.save_aliases();
        self.rebuild_index();
        self.prune_layout();
        self.refresh_icons();
        self.refresh_badges();
        self.after_layout_change();
        self.screen = Screen::Home;
        self.set_status("Import undone");
    }

    /// Dismiss undo: delete the snapshot and the orphaned pre-import
    /// widget ids it was keeping alive.
    fn dismiss_undo(&mut self) {
        let current_ids: HashSet<i32> = self
            .layout
            .widgets
            .iter()
            .map(|w| w.app_widget_id)
            .collect();
        for id in self.undo_widget_ids.drain(..) {
            if !current_ids.contains(&id) {
                platform::delete_widget(id);
            }
        }
        self.undo_available = false;
        if let Some(path) = &self.undo_path {
            let _ = std::fs::remove_file(path);
        }
        self.set_status("Undo dismissed");
    }

    /// Start binding the next queued widget spec. Provider key is
    /// rebuilt from the spec plus the profile's current serial; a
    /// profile that is not on this device cannot bind and the spec
    /// is reported and dropped.
    /// Repair a stuck widget: bind a fresh appWidgetId for the
    /// same provider and, on widget_ready, swap it into the
    /// existing placement (same page/rect/span) and delete the
    /// old binding. Covers placements created under broken
    /// versions whose binding is stale/unbound/provider-mismatched
    /// — no amount of replay/nudge can fill those. Consent (when
    /// the system requires it) is the user's flow, as with add.
    fn start_widget_repair(&mut self, old_id: i32) {
        if self.pending_widget.is_some() || self.rebind_in_flight.is_some() {
            self.set_status("Widget setup already in progress");
            return;
        }
        let Some(w) = self.layout.widget(old_id).cloned() else {
            self.set_status("Widget no longer placed");
            return;
        };
        self.refresh_profiles();
        let serial = self
            .profiles
            .iter()
            .find(|p| p.profile_id == w.profile.0)
            .map(|p| p.profile_serial);
        let Some(serial) = serial else {
            self.set_status(format!(
                "Cannot repair {}: profile {} is not on this device",
                w.provider_package, w.profile.0
            ));
            return;
        };
        let key = format!("{}/{}@{}", w.provider_package, w.provider_class, serial);
        match platform::start_widget_bind(&key) {
            Ok(id) => {
                let provider = platform::WidgetProvider {
                    key,
                    label: w.provider_package.clone(),
                    package: w.provider_package.clone(),
                    class: w.provider_class.clone(),
                    profile_id: w.profile.0,
                    profile_serial: serial,
                    min_width_dp: 0,
                    min_height_dp: 0,
                    max_width_dp: 0,
                    max_height_dp: 0,
                    target_cell_w: w.span_cols as i32,
                    target_cell_h: w.span_rows as i32,
                    resize_mode: 0,
                    configure: String::new(),
                    icon_png: Vec::new(),
                };
                self.pending_widget = Some((id, provider));
                self.widget_repair_old = Some(old_id);
                // Old placement shows its placeholder during
                // repair instead of a possibly blank native view.
                self.widget_visibility.on_unloaded(old_id, "awaiting_views");
                self.widget_menu = None;
                self.diag(format!(
                    "widget repair started old={old_id} new={id} {}",
                    w.provider_package
                ));
                self.set_status(format!("Repairing widget {}…", w.provider_package));
            }
            Err(e) => self.set_status(format!("Widget repair failed: {e}")),
        }
    }

    fn start_next_rebind(&mut self) {
        if self.rebind_in_flight.is_some() || self.pending_widget.is_some() {
            self.set_status("Widget setup already in progress");
            return;
        }
        let Some(spec) = self.pending_rebind.first().cloned() else {
            self.rebind_prompt_open = false;
            return;
        };
        self.refresh_profiles();
        let serial = self
            .profiles
            .iter()
            .find(|p| p.profile_id == spec.profile.0)
            .map(|p| p.profile_serial);
        let Some(serial) = serial else {
            self.pending_rebind.remove(0);
            self.persist_rebind_queue();
            self.set_status(format!(
                "Cannot restore {}: profile {} is not on this device",
                spec.provider_package, spec.profile.0
            ));
            self.rebind_prompt_open = !self.pending_rebind.is_empty();
            return;
        };
        let key = format!(
            "{}/{}@{}",
            spec.provider_package, spec.provider_class, serial
        );
        match platform::start_widget_bind(&key) {
            Ok(id) => {
                self.pending_rebind.remove(0);
                let provider = platform::WidgetProvider {
                    key,
                    label: spec.provider_package.clone(),
                    package: spec.provider_package.clone(),
                    class: spec.provider_class.clone(),
                    profile_id: spec.profile.0,
                    profile_serial: serial,
                    min_width_dp: 0,
                    min_height_dp: 0,
                    max_width_dp: 0,
                    max_height_dp: 0,
                    target_cell_w: spec.span_cols as i32,
                    target_cell_h: spec.span_rows as i32,
                    resize_mode: 0,
                    configure: String::new(),
                    icon_png: Vec::new(),
                };
                self.pending_widget = Some((id, provider));
                self.rebind_in_flight = Some(spec);
                self.rebind_prompt_open = false;
                // Persist with the in-flight spec included
                // (from_pending puts it back at the head), so a
                // crash mid-bind re-prompts this widget.
                self.persist_rebind_queue();
                self.set_status("Setting up widget…");
            }
            Err(e) => {
                self.pending_rebind.remove(0);
                self.persist_rebind_queue();
                self.set_status(format!("Cannot restore {}: {e}", spec.provider_package));
                self.rebind_prompt_open = !self.pending_rebind.is_empty();
            }
        }
    }

    /// Sync the native widget overlay to grid geometry. Native views
    /// composite above the GPUI canvas, so widgets are visible only
    /// on the plain home screen (no drawer/folder/menu/settings/
    /// pin prompt) — the documented M2 overlay rule.
    fn sync_widget_overlay(&mut self) {
        let visible_screen = self.screen == Screen::Home
            && self.agent_pending.is_none()
            && !self.home_options
            && self.menu.is_none()
            && self.open_folder.is_none()
            && self.widget_menu.is_none()
            && self.pin_prompt.is_none()
            && self.alias_edit.is_none()
            && !self.rebind_prompt_open
            && self.drag.is_none();
        let cw = self.cell_w();
        let ch = self.cell_h();
        let mut spec = String::new();
        for w in &self.layout.widgets {
            let visible =
                visible_screen && w.page == self.page && !self.profile_is_locked(w.profile);
            let x = 16.0 + w.col as f32 * cw + self.page_offset + 4.0;
            let y = self.grid_top() + w.row as f32 * ch + 4.0;
            let width = w.span_cols as f32 * cw - 8.0;
            let height = w.span_rows as f32 * ch - 8.0;
            // 7th field: expected provider component, so the
            // bridge can detect a stale id now bound to a
            // different provider (provider_mismatch).
            spec.push_str(&format!(
                "{},{:.1},{:.1},{:.1},{:.1},{},{}/{}\n",
                w.app_widget_id,
                x,
                y,
                width.max(1.0),
                height.max(1.0),
                if visible { 1 } else { 0 },
                w.provider_package,
                w.provider_class
            ));
        }
        // Force a periodic re-sync even when every widget is
        // verified: spec-equality suppression must not strand a
        // widget whose native view was detached/removed from the
        // overlay after it verified. The bridge re-parents,
        // revalidates the binding and re-probes on every sync,
        // reporting widget_unloaded if it blanked meanwhile.
        let stale_sync = self
            .last_overlay_sync
            .map(|at| at.elapsed() > Duration::from_secs(10))
            .unwrap_or(true);
        if should_resync(spec != self.last_widget_spec, stale_sync, !spec.is_empty()) {
            if platform::sync_widgets(&spec) {
                self.last_widget_spec = spec.clone();
                self.widget_syncs += 1;
                self.last_overlay_sync = Some(Instant::now());
            } else {
                self.diag("widget overlay sync failed (JNI); will retry".into());
                self.last_overlay_sync = Some(Instant::now());
            }
        }
    }

    // ---- render helpers ----
    /// Fallback tile for a missing/invalid icon: deterministic
    /// colour + initial letter, never a blank or translucent
    /// ghost. Same shape language as the synthetic icons.
    fn fallback_tile_el(&self, label: &str, seed: &str, size: f32) -> gpui::AnyElement {
        div()
            .size(px(size))
            .rounded_xl()
            .bg(rgb(fallback_tile_color(seed)))
            .flex()
            .items_center()
            .justify_center()
            .text_color(rgb(0xffffff))
            .text_size(px((size * 0.45).max(10.0)))
            .child(fallback_initial(label))
            .into_any_element()
    }

    fn icon_el(&self, app: &AppId, size: f32) -> gpui::AnyElement {
        // Low-end mode renders icons smaller (cheaper raster /
        // compositing on old GPUs); cell geometry is unchanged,
        // the badge wrapper centres the smaller icon.
        let size = if self.shell_prefs.low_end {
            size * 0.85
        } else {
            size
        };
        if *app == quick_app() {
            return div()
                .size(px(size))
                .rounded_full()
                .bg(rgb(0x7c3aed))
                .flex()
                .items_center()
                .justify_center()
                .text_color(rgb(0xffffff))
                .child("⚡")
                .into_any_element();
        }
        if *app == settings_app() {
            return div()
                .size(px(size))
                .rounded_full()
                .bg(rgb(0x3f6212))
                .flex()
                .items_center()
                .justify_center()
                .text_color(rgb(0xffffff))
                .child("⚙")
                .into_any_element();
        }
        if *app == apps_app() {
            let dot = |_: usize| div().size(px(size / 5.0)).rounded_full().bg(rgb(0xffffff));
            return div()
                .size(px(size))
                .rounded_full()
                .bg(rgb(0x7c2d12))
                .flex()
                .flex_wrap()
                .items_center()
                .justify_center()
                .gap(px(size / 10.0))
                .p(px(size / 5.0))
                .children((0..4).map(dot))
                .into_any_element();
        }
        match self.icons.get(app) {
            Some(icon) => img(icon.clone()).size(px(size)).into_any_element(),
            None => {
                let label = self.label_of(app);
                let seed = format!("{}/{}", app.package, app.class);
                self.fallback_tile_el(&label, &seed, size)
            }
        }
    }

    fn folder_icon_el(&self, id: FolderId, size: f32) -> gpui::AnyElement {
        let items: Vec<AppId> = self
            .layout
            .folders
            .get(&id)
            .map(|f| {
                f.items
                    .iter()
                    .filter(|app| !self.profile_is_locked(app.profile))
                    .take(4)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let mut mini = div()
            .size(px(size))
            .rounded_xl()
            .bg(rgba(0xffffff2e))
            .flex()
            .flex_wrap()
            .items_center()
            .justify_center()
            .p(px(4.0))
            .gap(px(2.0));
        for app in &items {
            mini = mini.child(self.icon_el(app, size / 2.0 - 6.0));
        }
        mini.into_any_element()
    }

    /// Invisible full-cell canvas claiming GPUI long presses for
    /// this cell (or, with `kind: None`, empty home space at the
    /// root). GPUI has no div-level long-press listener; the
    /// claim path is `window.on_mouse_event::<LongPressEvent>`
    /// during paint plus `prevent_default` on Started. The
    /// canvas paints nothing and registers no hitbox of its own,
    /// so taps/scrolls pass through untouched; bounds captured
    /// at paint decide whether the hold started on this cell.
    fn long_press_canvas(
        &self,
        kind: Option<PressKind>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let weak = cx.weak_entity();
        canvas(
            |_, _, _| {},
            move |bounds, _, window, _cx| {
                let weak = weak.clone();
                let kind = kind.clone();
                window.on_mouse_event(move |ev: &LongPressEvent, phase, window, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    let start = (
                        f32::from(ev.start_position.x),
                        f32::from(ev.start_position.y),
                    );
                    let pos = (f32::from(ev.position.x), f32::from(ev.position.y));
                    let inside = bounds.contains(&ev.start_position);
                    let claimed = weak
                        .update(cx, |this, cx| {
                            let claimed =
                                this.on_long_press(kind.clone(), ev.phase, start, pos, inside);
                            cx.notify();
                            claimed
                        })
                        .unwrap_or(false);
                    if ev.phase == TouchPhase::Started && claimed {
                        window.prevent_default();
                        cx.stop_propagation();
                    }
                });
            },
        )
        .absolute()
        .inset_0()
        .into_any_element()
    }

    /// Visible options button (audit G2): TalkBack/accesskit has no
    /// long-click, so when enabled each cell gets a real button that
    /// opens the same menu as long-press.
    fn options_button(
        &self,
        kind: PressKind,
        label: &str,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        div()
            .id(ElementId::Name(format!("options-{label}").into()))
            .role(gpui::Role::Button)
            .aria_label(format!("Options for {label}"))
            .absolute()
            .top(px(0.0))
            .right(px(0.0))
            // 48dp touch target (audit G7); translucent so the icon
            // underneath stays readable.
            .size(px(48.0))
            .rounded_full()
            .bg(rgba(0x00000033))
            .flex()
            .items_center()
            .justify_center()
            .text_color(rgb(0xffffff))
            .child("⋯")
            .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, _win, cx| {
                cx.stop_propagation();
                let pos = (f32::from(ev.position().x), f32::from(ev.position().y));
                let anchor = this.anchor_for_kind(&kind, Some(pos));
                this.open_menu(&kind, anchor);
                cx.notify();
            }))
    }

    fn app_cell(
        &self,
        app: &AppId,
        source: Source,
        w: f32,
        h: f32,
        show_label: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let label = self.label_of(app);
        let kind = PressKind::App(app.clone(), source);
        let menu_kind = kind.clone();
        let weak = cx.weak_entity();
        let click_app = app.clone();
        let mut cell = div()
            .id(ElementId::Name(
                format!("cell-{}-{:?}", app.component(), source_tag(source)).into(),
            ))
            .role(gpui::Role::Button)
            .aria_label(label.clone())
            .relative()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .w(px(w))
            .h(px(h))
            .gap_1()
            .child(self.icon_with_badge(app, 52.0))
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |this, ev: &gpui::MouseDownEvent, _win, cx| {
                    let pos = (f32::from(ev.position.x), f32::from(ev.position.y));
                    this.on_press_down(kind.clone(), pos, cx);
                }),
            )
            // TalkBack Action::Click path (audit G1): cells were
            // mouse-down only, so screen readers could hear but not
            // launch. Guards keep long-press/drag from double-firing;
            // launch() itself debounces.
            .on_click(cx.listener(move |this, _ev, _win, cx| {
                if this.menu.is_some() || this.drag.is_some() || this.move_mode.is_some() {
                    return;
                }
                if let Some(at) = this.last_drop_at {
                    if at.elapsed() < Duration::from_millis(400) {
                        return;
                    }
                }
                this.launch(&click_app);
                cx.notify();
            }))
            // Screen-reader context menu (audit G2, shell half):
            // advertised in the tree; whether TalkBack's
            // double-tap-and-hold reaches it depends on the
            // accesskit_android long-click mapping, so the visible
            // options buttons remain the guaranteed path.
            .on_a11y_action(AccessibleAction::ShowContextMenu, move |_, _, cx| {
                let kind = menu_kind.clone();
                let _ = weak.update(cx, |this, cx| {
                    let anchor = this.anchor_for_kind(&kind, None);
                    this.open_menu(&kind, anchor);
                    cx.notify();
                });
            });
        cell = cell.child(self.long_press_canvas(Some(PressKind::App(app.clone(), source)), cx));
        if self.settings.show_options_buttons {
            cell = cell.child(self.options_button(PressKind::App(app.clone(), source), &label, cx));
        }
        if show_label {
            cell = cell.child(
                div()
                    .max_w(px(w - 6.0))
                    .px_1()
                    .rounded_full()
                    .bg(rgba(0x00000059))
                    .text_xs()
                    .text_center()
                    .truncate()
                    .text_color(rgb(0xffffff))
                    .child(label),
            );
        }
        cell
    }

    fn badge_el(&self, count: u32) -> Option<Div> {
        if count == 0 || !self.settings.badges_enabled {
            return None;
        }
        let label = if self.settings.badge_numbers {
            if count > 99 {
                "99+".to_string()
            } else {
                count.to_string()
            }
        } else {
            String::new()
        };
        Some(
            div()
                .absolute()
                .top(px(-2.0))
                .right(px(-6.0))
                .min_w(px(if label.is_empty() { 12.0 } else { 20.0 }))
                .h(px(if label.is_empty() { 12.0 } else { 20.0 }))
                .px_1()
                .rounded_full()
                .bg(rgb(0xdc2626))
                .flex()
                .items_center()
                .justify_center()
                .text_xs()
                .text_color(rgb(0xffffff))
                .child(label),
        )
    }

    fn icon_with_badge(&self, app: &AppId, size: f32) -> Div {
        let mut wrap = div()
            .relative()
            .size(px(size))
            .flex()
            .items_center()
            .justify_center()
            .child(self.icon_el(app, size));
        if let Some(badge) = self.badge_el(self.badge_count(app)) {
            wrap = wrap.child(badge);
        }
        wrap
    }

    fn shortcut_cell(
        &self,
        sc: &ShortcutPlacement,
        source: Source,
        w: f32,
        h: f32,
        show_label: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let kind = PressKind::Shortcut(sc.clone(), source);
        let menu_kind = kind.clone();
        let weak = cx.weak_entity();
        let click_sc = sc.clone();
        let mut cell = div()
            .id(ElementId::Name(
                format!("shortcut-{}-{}", sc.app.component(), sc.shortcut_id).into(),
            ))
            .role(gpui::Role::Button)
            // Spoken label carries the owning app + kind (G9):
            // visible shortcut labels alone ("New tab") are
            // ambiguous in a mixed search list.
            .aria_label(format!(
                "{}, shortcut for {}",
                sc.label,
                self.label_of(&sc.app)
            ))
            .relative()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .w(px(w))
            .h(px(h))
            .gap_1()
            .child(self.icon_with_badge(&sc.app, 52.0))
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |this, ev: &gpui::MouseDownEvent, _win, cx| {
                    let pos = (f32::from(ev.position.x), f32::from(ev.position.y));
                    this.on_press_down(kind.clone(), pos, cx);
                }),
            )
            .on_click(cx.listener(move |this, _ev, _win, cx| {
                if this.menu.is_none() && this.drag.is_none() && this.move_mode.is_none() {
                    this.launch_shortcut_placement(&click_sc);
                    cx.notify();
                }
            }))
            .on_a11y_action(AccessibleAction::ShowContextMenu, move |_, _, cx| {
                let kind = menu_kind.clone();
                let _ = weak.update(cx, |this, cx| {
                    let anchor = this.anchor_for_kind(&kind, None);
                    this.open_menu(&kind, anchor);
                    cx.notify();
                });
            });
        cell =
            cell.child(self.long_press_canvas(Some(PressKind::Shortcut(sc.clone(), source)), cx));
        if self.settings.show_options_buttons {
            cell = cell.child(self.options_button(
                PressKind::Shortcut(sc.clone(), source),
                &sc.label,
                cx,
            ));
        }
        if show_label {
            cell = cell.child(
                div()
                    .w(px(w - 6.0))
                    .text_xs()
                    .text_center()
                    .truncate()
                    .text_color(rgb(0xffffff))
                    .child(sc.label.clone()),
            );
        }
        cell
    }

    fn folder_cell(
        &self,
        id: FolderId,
        source: Source,
        w: f32,
        h: f32,
        show_label: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let name = self
            .layout
            .folders
            .get(&id)
            .map(|f| f.name.clone())
            .unwrap_or_else(|| "Folder".into());
        let kind = PressKind::Folder(id, source);
        let menu_kind = kind.clone();
        let weak = cx.weak_entity();
        let item_count = self
            .layout
            .folders
            .get(&id)
            .map(|f| f.items.len())
            .unwrap_or(0);
        let mut cell = div()
            .id(ElementId::Name(format!("folder-{}", id.0).into()))
            .role(gpui::Role::Button)
            .aria_label(format!("Folder {name}, {item_count} apps"))
            .aria_expanded(self.open_folder == Some(id))
            .relative()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .w(px(w))
            .h(px(h))
            .gap_1()
            .child({
                let total = if self.settings.badges_enabled {
                    self.layout
                        .folders
                        .get(&id)
                        .map(|f| self.badges.total_for_apps(&f.items))
                        .unwrap_or(0)
                } else {
                    0
                };
                let mut wrap = div()
                    .relative()
                    .size(px(52.0))
                    .child(self.folder_icon_el(id, 52.0));
                if let Some(badge) = self.badge_el(total) {
                    wrap = wrap.child(badge);
                }
                wrap
            })
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |this, ev: &gpui::MouseDownEvent, _win, cx| {
                    let pos = (f32::from(ev.position.x), f32::from(ev.position.y));
                    this.on_press_down(kind.clone(), pos, cx);
                }),
            )
            .on_click(cx.listener(move |this, _ev, _win, cx| {
                if this.menu.is_none() && this.drag.is_none() && this.move_mode.is_none() {
                    this.open_folder = Some(id);
                    cx.notify();
                }
            }))
            .on_a11y_action(AccessibleAction::ShowContextMenu, move |_, _, cx| {
                let kind = menu_kind.clone();
                let _ = weak.update(cx, |this, cx| {
                    let anchor = this.anchor_for_kind(&kind, None);
                    this.open_menu(&kind, anchor);
                    cx.notify();
                });
            });
        cell = cell.child(self.long_press_canvas(Some(PressKind::Folder(id, source)), cx));
        if self.settings.show_options_buttons {
            cell = cell.child(self.options_button(PressKind::Folder(id, source), &name, cx));
        }
        if show_label {
            cell = cell.child(
                div()
                    .w(px(w - 6.0))
                    .text_xs()
                    .text_center()
                    .truncate()
                    .text_color(rgb(0xffffff))
                    .child(name),
            );
        }
        cell
    }

    fn placement_cell(
        &self,
        placement: &Placement,
        loc: Loc,
        w: f32,
        h: f32,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let locked = match placement {
            Placement::App(app) => self.profile_is_locked(app.profile),
            Placement::Shortcut(sc) => self.profile_is_locked(sc.app.profile),
            Placement::Folder(_) => false,
        };
        if locked {
            return div()
                .id(ElementId::Name(
                    format!("locked-cell-{}", source_tag(Source::Home(loc))).into(),
                ))
                .w(px(w))
                .h(px(h));
        }
        let cell = match placement {
            Placement::App(app) => self.app_cell(
                app,
                Source::Home(loc),
                w,
                h,
                self.settings.show_home_labels,
                cx,
            ),
            Placement::Folder(id) => self.folder_cell(
                *id,
                Source::Home(loc),
                w,
                h,
                self.settings.show_home_labels,
                cx,
            ),
            Placement::Shortcut(sc) => self.shortcut_cell(
                sc,
                Source::Home(loc),
                w,
                h,
                self.settings.show_home_labels,
                cx,
            ),
        };
        match loc {
            Loc::Home { col, row, .. } => cell
                .aria_row_index(row as usize)
                .aria_column_index(col as usize),
            Loc::Dock { slot } => cell
                .aria_position_in_set(slot + 1)
                .aria_size_of_set(self.layout.grid.dock_slots as usize),
        }
    }

    /// Static text as a real accessibility node (audit G9): plain
    /// GPUI text produces no node, so headings/labels were silent.
    fn heading(&self, id: &str, text: String, level: usize) -> gpui::Stateful<Div> {
        div()
            .id(ElementId::Name(id.to_string().into()))
            .role(gpui::Role::Heading)
            .aria_level(level)
            .aria_label(text.clone())
            .text_color(rgb(0xffffff))
            .child(text)
    }

    fn label_node(&self, id: &str, text: String) -> gpui::Stateful<Div> {
        div()
            .id(ElementId::Name(id.to_string().into()))
            .role(gpui::Role::Label)
            .aria_label(text.clone())
            .child(text)
    }

    /// Scroll container semantics (audit G3): ScrollView role plus
    /// ScrollUp/ScrollDown actions driving the tracked handle by
    /// most of a page, so TalkBack scroll gestures have a target.
    fn scrollable(
        &self,
        el: gpui::Stateful<Div>,
        label: String,
        handle: ScrollHandle,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        self.scrollable_as(el, label, handle, gpui::Role::ScrollView, cx)
    }

    /// `scrollable` with a caller-chosen role: the context-menu
    /// popup is a Menu that also scrolls, so it keeps the Menu
    /// role and label while retaining the scroll actions.
    fn scrollable_as(
        &self,
        el: gpui::Stateful<Div>,
        label: String,
        handle: ScrollHandle,
        role: gpui::Role,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let page = (self.viewport.1 * 0.7).max(200.0);
        let down_handle = handle.clone();
        let up_handle = handle.clone();
        let weak_down = cx.weak_entity();
        let weak_up = cx.weak_entity();
        let scroll_by = |handle: &ScrollHandle, delta: f32| {
            let offset = handle.offset();
            let max = handle.max_offset();
            let min_y = if f32::from(max.y) > 0.0 {
                -f32::from(max.y)
            } else {
                f32::from(offset.y) + delta
            };
            let y = (f32::from(offset.y) + delta).clamp(min_y.min(0.0), 0.0);
            handle.set_offset(point(offset.x, px(y)));
        };
        el.role(role)
            .aria_label(label)
            .track_scroll(&handle)
            .on_a11y_action(AccessibleAction::ScrollDown, move |_, _, cx| {
                scroll_by(&down_handle, -page);
                let _ = weak_down.update(cx, |_this, cx| cx.notify());
            })
            .on_a11y_action(AccessibleAction::ScrollUp, move |_, _, cx| {
                scroll_by(&up_handle, page);
                let _ = weak_up.update(cx, |_this, cx| cx.notify());
            })
    }

    /// Search/filter field shared by Apps-adjacent lists (widget
    /// picker, icon picker, Settings, large folders): same
    /// query state and keyboard behaviour as Apps search, with
    /// a Clear button while filtering. Typing arrives through
    /// `drain_text`; Enter only activates a hit in Apps.
    fn filter_field(&self, id: &str, placeholder: &str, cx: &mut Context<Self>) -> Div {
        let mut row = div().flex().flex_row().items_center().gap_2().child(
            div()
                .id(ElementId::Name(id.to_string().into()))
                .role(gpui::Role::SearchInput)
                .aria_label(placeholder.to_string())
                .aria_value(self.query.clone())
                .aria_placeholder(placeholder.to_string())
                .flex_1()
                .min_h(px(48.0))
                .flex()
                .items_center()
                .px_4()
                .py_3()
                .rounded_full()
                .bg(rgba(0xffffff2e))
                .text_color(rgb(0xffffff))
                .child(if self.query.is_empty() {
                    format!("{placeholder}…")
                } else {
                    self.query.clone()
                })
                .on_click(cx.listener(|this, _ev, _win, cx| {
                    this.search_focused = true;
                    platform::show_keyboard();
                    cx.notify();
                })),
        );
        if !self.query.is_empty() {
            row = row.child(self.chip_aria(
                &format!("{id}-clear"),
                "Clear".into(),
                format!("Clear {placeholder} filter"),
                cx,
                |this, _cx| {
                    this.query.clear();
                },
            ));
        }
        row
    }

    /// Coloured icon chip for Settings headers/rows: a drawn
    /// rounded square with a text glyph — no icon font, no
    /// assets. Decorative; the row/heading label carries the
    /// meaning for TalkBack.
    fn settings_icon_chip(&self, glyph: &str, color: u32) -> Div {
        div()
            .size(px(36.0))
            .rounded_lg()
            .bg(rgb(color))
            .flex()
            .items_center()
            .justify_center()
            .text_sm()
            .text_color(rgb(0xffffff))
            .child(glyph.to_string())
    }

    /// Settings section header with an icon chip (unless the
    /// user turned Settings icons off).
    fn section_heading(&self, id: &str, glyph: &str, color: u32, title: &str, level: usize) -> Div {
        let mut row = div().flex().flex_row().items_center().gap_2().pt_2();
        if self.shell_prefs.settings_icons {
            row = row.child(self.settings_icon_chip(glyph, color));
        }
        row.child(
            self.heading(id, title.to_string(), level)
                .flex_1()
                .text_base(),
        )
    }

    /// Settings row with an icon chip (see `section_heading`).
    fn menu_row_icon(
        &self,
        id: String,
        glyph: &str,
        color: u32,
        label: String,
        cx: &mut Context<Self>,
        action: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> gpui::Stateful<Div> {
        if !self.shell_prefs.settings_icons {
            return self.menu_row(id, label, cx, action);
        }
        div()
            .id(ElementId::Name(id.into()))
            .role(gpui::Role::Button)
            .aria_label(label.clone())
            .w_full()
            .min_h(px(48.0))
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .px_3()
            .py_2()
            .rounded_lg()
            .bg(rgba(0xffffff14))
            .text_color(rgb(0xffffff))
            .child(self.settings_icon_chip(glyph, color))
            .child(div().flex_1().child(label))
            .on_click(cx.listener(move |this, _ev, _win, cx| {
                action(this, cx);
                cx.notify();
            }))
    }

    /// Settings switch row with an icon chip.
    fn switch_row_icon(
        &self,
        id: &str,
        glyph: &str,
        color: u32,
        label: &str,
        on: bool,
        cx: &mut Context<Self>,
        action: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> gpui::Stateful<Div> {
        if !self.shell_prefs.settings_icons {
            return self.switch_row(id, label, on, cx, action);
        }
        div()
            .id(ElementId::Name(id.to_string().into()))
            .role(gpui::Role::Switch)
            .aria_label(label.to_string())
            .aria_toggled(if on { Toggled::True } else { Toggled::False })
            .w_full()
            .min_h(px(48.0))
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .px_3()
            .py_2()
            .rounded_lg()
            .bg(rgba(0xffffff14))
            .text_color(rgb(0xffffff))
            .child(self.settings_icon_chip(glyph, color))
            .child(
                div()
                    .flex_1()
                    .child(format!("{label}: {}", if on { "on" } else { "off" })),
            )
            .on_click(cx.listener(move |this, _ev, _win, cx| {
                action(this, cx);
                cx.notify();
            }))
    }

    fn chip(
        &self,
        id: &str,
        label: String,
        cx: &mut Context<Self>,
        action: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> gpui::Stateful<Div> {
        self.chip_aria(id, label.clone(), label, cx, action)
    }

    /// Chip whose spoken label carries more context than the
    /// visible text (e.g. visible "Clear", spoken "Clear search
    /// query" — audit G9).
    fn chip_aria(
        &self,
        id: &str,
        label: String,
        aria: String,
        cx: &mut Context<Self>,
        action: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> gpui::Stateful<Div> {
        div()
            .id(ElementId::Name(id.to_string().into()))
            .role(gpui::Role::Button)
            .aria_label(aria)
            // 48dp minimum touch target (audit G7).
            .min_h(px(48.0))
            .min_w(px(48.0))
            .px_4()
            .py_2()
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .bg(rgba(0xffffff40))
            .text_sm()
            .text_color(rgb(0xffffff))
            .child(label)
            .on_click(cx.listener(move |this, _ev, _win, cx| {
                action(this, cx);
                cx.notify();
            }))
    }

    fn menu_row(
        &self,
        id: String,
        label: String,
        cx: &mut Context<Self>,
        action: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> gpui::Stateful<Div> {
        self.row_impl(id, label.clone(), label, gpui::Role::Button, cx, action)
    }

    /// Shared action row. Settings/dialog rows are Buttons;
    /// rows inside a context-menu popup are MenuItems. Either
    /// way the row keeps a 48dp touch target (audit G7).
    fn row_impl(
        &self,
        id: String,
        label: String,
        aria: String,
        role: gpui::Role,
        cx: &mut Context<Self>,
        action: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> gpui::Stateful<Div> {
        div()
            .id(ElementId::Name(id.into()))
            .role(role)
            .aria_label(aria)
            .w_full()
            .min_h(px(48.0))
            .flex()
            .items_center()
            .px_4()
            .py_3()
            .rounded_lg()
            .bg(rgba(0xffffff14))
            .text_color(rgb(0xffffff))
            .child(label)
            .on_click(cx.listener(move |this, _ev, _win, cx| {
                action(this, cx);
                cx.notify();
            }))
    }

    /// Compact anchored context-menu card at `placement`,
    /// recording its bounds for pan-scroll gating. Clicks on
    /// the card never reach the scrim dismiss handler.
    fn popup_panel(
        &self,
        id: &str,
        placement: PopupPlacement,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        self.popup_bounds
            .set(Some(placement.bounds(self.viewport.1)));
        let mut panel = div()
            .id(ElementId::Name(id.to_string().into()))
            .absolute()
            .left(px(placement.x))
            .w(px(placement.w))
            .max_h(px(placement.max_h))
            .overflow_y_scroll()
            .p_3()
            .rounded_2xl()
            .bg(rgba(0x1c1c22f5))
            .border_1()
            .border_color(rgba(0xffffff2e))
            .flex()
            .flex_col()
            .gap_1()
            .on_click(cx.listener(|_this, _ev, _win, cx| {
                cx.stop_propagation();
            }));
        // Low-end mode: no shadow rasterisation for popups.
        if !self.shell_prefs.low_end {
            panel = panel.shadow_lg();
        }
        match (placement.top, placement.bottom) {
            (Some(top), _) => panel.top(px(top)),
            (None, Some(bottom)) => panel.bottom(px(bottom)),
            (None, None) => panel,
        }
    }
}

impl Home {
    /// Context-menu popup row: a MenuItem inside the popup's
    /// Menu role, with the same actions as the old sheet rows.
    fn popup_row(
        &self,
        id: String,
        label: String,
        cx: &mut Context<Self>,
        action: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> gpui::Stateful<Div> {
        self.row_impl(id, label.clone(), label, gpui::Role::MenuItem, cx, action)
    }

    /// Popup row whose spoken label carries more context than
    /// the visible text (e.g. which app a shortcut belongs to, G9).
    fn popup_row_aria(
        &self,
        id: String,
        label: String,
        aria: String,
        cx: &mut Context<Self>,
        action: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> gpui::Stateful<Div> {
        self.row_impl(id, label, aria, gpui::Role::MenuItem, cx, action)
    }

    /// Boolean setting as a real Switch with toggled state (G8),
    /// instead of a Button with the state baked into its label.
    fn switch_row(
        &self,
        id: &str,
        label: &str,
        on: bool,
        cx: &mut Context<Self>,
        action: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> gpui::Stateful<Div> {
        div()
            .id(ElementId::Name(id.to_string().into()))
            .role(gpui::Role::Switch)
            .aria_label(label.to_string())
            .aria_toggled(if on { Toggled::True } else { Toggled::False })
            .w_full()
            .min_h(px(48.0))
            .flex()
            .items_center()
            .px_4()
            .py_3()
            .rounded_lg()
            .bg(rgba(0xffffff14))
            .text_color(rgb(0xffffff))
            .child(format!("{label}: {}", if on { "on" } else { "off" }))
            .on_click(cx.listener(move |this, _ev, _win, cx| {
                action(this, cx);
                cx.notify();
            }))
    }
}

fn source_tag(source: Source) -> String {
    match source {
        Source::Home(Loc::Home { page, col, row }) => format!("h{page}-{col}-{row}"),
        Source::Home(Loc::Dock { slot }) => format!("dock{slot}"),
        Source::Drawer => "drawer".into(),
        Source::Folder(id) => format!("folder{}", id.0),
    }
}

impl Home {
    fn render_home(&self, cx: &mut Context<Self>) -> Div {
        let cols = self.layout.grid.cols;
        let rows = self.layout.grid.rows;
        let cw = self.cell_w();
        let ch = self.cell_h();
        let page = self.page.min(self.layout.pages.len() - 1);

        let mut grid = div()
            .id("home-grid")
            .role(gpui::Role::Grid)
            .aria_label(format!(
                "Home screen page {} of {}",
                page + 1,
                self.layout.pages.len()
            ))
            .aria_row_count(rows as usize)
            .aria_column_count(cols as usize)
            .flex()
            .flex_col()
            .w_full()
            .px_4()
            .ml(px(self.page_offset));
        for row in 0..rows {
            let mut row_el = div().flex().flex_row().w_full();
            for col in 0..cols {
                let loc = Loc::Home { page, col, row };
                match self.placement_at(loc) {
                    Some(p) => row_el = row_el.child(self.placement_cell(&p, loc, cw, ch, cx)),
                    None => {
                        let mut cell = div()
                            .id(ElementId::Name(
                                format!("empty-cell-{}-{}", col, row).into(),
                            ))
                            .w(px(cw))
                            .h(px(ch));
                        if self.move_mode.is_some() {
                            cell = cell
                                .role(gpui::Role::Button)
                                .aria_label(format!(
                                    "Place here, column {}, row {}",
                                    col + 1,
                                    row + 1
                                ))
                                .rounded_2xl()
                                .bg(rgba(0x8ab4f833));
                        }
                        row_el = row_el.child(cell);
                    }
                }
            }
            grid = grid.child(row_el);
        }

        let mut dots = div()
            .id("page-dots")
            .role(gpui::Role::Group)
            .aria_label(format!(
                "Screens, page {} of {}",
                page + 1,
                self.layout.pages.len()
            ))
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .h(px(DOTS_H));
        for i in 0..self.layout.pages.len() {
            let active = i == page;
            dots = dots.child(
                div()
                    .id(ElementId::Name(format!("dot-{i}").into()))
                    .role(gpui::Role::Button)
                    .aria_label(if active {
                        // aria_selected alone may not be spoken by
                        // every screen reader (G8).
                        format!("Page {} of {}, current", i + 1, self.layout.pages.len())
                    } else {
                        format!("Page {} of {}", i + 1, self.layout.pages.len())
                    })
                    .aria_selected(active)
                    .aria_position_in_set(i + 1)
                    .aria_size_of_set(self.layout.pages.len())
                    // 48dp hit area around the small visual dot (G7).
                    .size(px(48.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .size(px(if active { 10.0 } else { 8.0 }))
                            .rounded_full()
                            .bg(if active {
                                rgba(0xffffffff)
                            } else {
                                // Raised alpha for contrast (G14).
                                rgba(0xffffff99)
                            }),
                    )
                    .on_click(cx.listener(move |this, _ev, _win, cx| {
                        this.set_page(i);
                        cx.notify();
                    })),
            );
        }

        dots = dots.child(
            div()
                .id("dot-add-page")
                .role(gpui::Role::Button)
                .aria_label("Add screen")
                .size(px(48.0))
                .flex()
                .items_center()
                .justify_center()
                .text_color(rgba(0xffffffcc))
                .child("+")
                .on_click(cx.listener(move |this, _ev, _win, cx| {
                    this.add_page();
                    cx.notify();
                })),
        );

        let dock_slots = self.layout.grid.dock_slots;
        let dock_w = (self.viewport.0 - 32.0) / dock_slots as f32;
        let mut dock = div()
            .id("dock")
            .role(gpui::Role::Group)
            .aria_label("Dock")
            .flex()
            .flex_row()
            .mx_4()
            .h(px(DOCK_H))
            .rounded_3xl()
            .bg(rgba(0x00000038))
            .items_center();
        for slot in 0..dock_slots as usize {
            let loc = Loc::Dock { slot };
            match self.placement_at(loc) {
                Some(p) => dock = dock.child(self.placement_cell(&p, loc, dock_w, DOCK_H, cx)),
                None => {
                    let mut cell = div().w(px(dock_w)).h(px(DOCK_H));
                    if self.move_mode.is_some() {
                        cell = cell.rounded_2xl().bg(rgba(0x8ab4f833));
                    }
                    dock = dock.child(cell);
                }
            }
        }

        let mut root = div().flex().flex_col().w_full().flex_1();
        // Agent cards strip: reserved space at the top of Home
        // (`grid_top` accounts for it), rendered only on the plain
        // home screen — Render suppresses the whole body under a
        // modal, and the pending check keeps it out from under
        // the approval prompt even if that ever changes.
        if agent_cards_len(&self.agent_cards) > 0 && self.agent_pending.is_none() {
            root = root.child(self.render_agent_cards(cx));
        }
        if !self.home_held && !self.onboarding_dismissed {
            root = root.child(
                div()
                    .mx_4()
                    .mb_2()
                    .p_4()
                    .rounded_2xl()
                    .bg(rgba(0x1c1c22e6))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        self.heading(
                            "onboard-title",
                            "Make rustyhome your home app".into(),
                            1,
                        )
                        .text_lg(),
                    )
                    .child(
                        self.label_node(
                            "onboard-body",
                            "No tracking, no ads, no internet permission. Layout stays on this device."
                                .into(),
                        )
                        .text_xs()
                        .text_color(rgb(0xd8d8d8)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_2()
                            .child(self.chip(
                                "onboard-set",
                                "Set as default".into(),
                                cx,
                                |this, _cx| {
                                    platform::request_home_role();
                                    this.home_held = platform::is_home_role_held();
                                },
                            ))
                            .child(self.chip(
                                "onboard-dismiss",
                                "Not now".into(),
                                cx,
                                |this, _cx| {
                                    this.onboarding_dismissed = true;
                                    if let Some(dir) = platform::files_dir() {
                                        let _ = std::fs::write(
                                            PathBuf::from(dir).join("onboarding-dismissed"),
                                            b"1",
                                        );
                                    }
                                },
                            )),
                    ),
            );
        }
        if let Some(mode) = &self.move_mode {
            root = root.child(
                div()
                    .mx_4()
                    .mb_2()
                    .h(px(64.0))
                    .p_3()
                    .rounded_2xl()
                    .bg(rgba(0x1c1c22e6))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        self.label_node(
                            "move-mode-banner",
                            format!(
                                "Moving {} — tap a cell or dock slot, or change page first",
                                mode.label
                            ),
                        )
                        .flex_1()
                        .text_sm(),
                    )
                    .child(
                        self.chip("move-mode-cancel", "Cancel".into(), cx, |this, _cx| {
                            this.cancel_move_mode();
                        }),
                    ),
            );
        }
        root.child(grid).child(dots).child(dock)
    }

    /// Agent cards panel: fixed-height, scrollable strip above the
    /// grid. Each card shows its title, a `via <owner>` badge (the
    /// app that put it there — cards are never anonymous), body,
    /// components, and a dismiss button.
    fn render_agent_cards(&self, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let cards = agent_card_views(&self.agent_cards);
        let mut panel = div()
            .id("agent-cards")
            .mx_4()
            .mb_2()
            .p_3()
            .h(px(AGENT_CARDS_H - 8.0))
            .overflow_y_scroll()
            .rounded_2xl()
            .bg(rgba(0x1c1c22e6))
            .flex()
            .flex_col()
            .gap_2()
            .child(
                self.heading(
                    "agent-cards-title",
                    format!("Agent cards ({})", cards.len()),
                    2,
                )
                .text_sm(),
            );
        for (ci, card) in cards.iter().enumerate() {
            let dismiss_id = card.id.clone();
            let dismiss_title = card.title.clone();
            let mut card_el = div()
                .flex()
                .flex_col()
                .gap_1()
                .p_3()
                .rounded_lg()
                .bg(rgba(0xffffff14))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(
                            self.heading(&format!("agent-card-{ci}-title"), card.title.clone(), 3)
                                .flex_1()
                                .text_sm(),
                        )
                        .child(
                            div()
                                .px_2()
                                .py_1()
                                .rounded_full()
                                .bg(rgba(0xffffff2e))
                                .text_xs()
                                .text_color(rgb(0xd8d8d8))
                                .child(format!("via {}", card.owner)),
                        )
                        .child(self.chip_aria(
                            &format!("agent-card-{ci}-dismiss"),
                            "✕".into(),
                            format!("Dismiss card {dismiss_title}"),
                            cx,
                            move |this, _cx| {
                                this.remove_agent_card(&dismiss_id);
                            },
                        )),
                );
            if !card.body.is_empty() {
                card_el = card_el.child(
                    self.label_node(&format!("agent-card-{ci}-body"), card.body.clone())
                        .text_sm()
                        .text_color(rgb(0xe8e8e8)),
                );
            }
            for (ki, component) in card.components.iter().enumerate() {
                let id = format!("agent-card-{ci}-c{ki}");
                card_el = card_el.child(match component {
                    AgentComponentView::Heading(text) => self
                        .heading(&id, text.clone(), 3)
                        .text_sm()
                        .into_any_element(),
                    AgentComponentView::Text(text) => self
                        .label_node(&id, text.clone())
                        .text_sm()
                        .text_color(rgb(0xe8e8e8))
                        .into_any_element(),
                    AgentComponentView::Divider => div()
                        .w_full()
                        .h(px(1.0))
                        .bg(rgba(0xffffff33))
                        .into_any_element(),
                    AgentComponentView::KeyValue { key, value } => div()
                        .flex()
                        .flex_row()
                        .gap_2()
                        .child(
                            self.label_node(&format!("{id}-key"), key.clone())
                                .flex_1()
                                .text_xs()
                                .text_color(rgb(0xbdbdbd)),
                        )
                        .child(
                            self.label_node(&format!("{id}-value"), value.clone())
                                .text_xs()
                                .text_color(rgb(0xffffff)),
                        )
                        .into_any_element(),
                    AgentComponentView::Progress { label, value } => {
                        // Accept both 0..=1 and 0..=100 scales.
                        let fraction =
                            if *value > 1.0 { value / 100.0 } else { *value }.clamp(0.0, 1.0);
                        let percent = (fraction * 100.0).round() as i32;
                        let bar_w = ((self.viewport.0 - 96.0).max(40.0) * fraction).max(0.0);
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                self.label_node(&id, format!("{label}: {percent}%"))
                                    .text_xs()
                                    .text_color(rgb(0xe8e8e8)),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .h(px(8.0))
                                    .rounded_full()
                                    .bg(rgba(0xffffff2e))
                                    .child(
                                        div()
                                            .w(px(bar_w))
                                            .h(px(8.0))
                                            .rounded_full()
                                            .bg(rgb(0x8ab4f8)),
                                    ),
                            )
                            .into_any_element()
                    }
                    AgentComponentView::Checklist { items } => {
                        let mut list = div().flex().flex_col().gap_1();
                        for (ii, (item, done)) in items.iter().enumerate() {
                            list = list.child(
                                self.label_node(
                                    &format!("{id}-item{ii}"),
                                    format!("{} {item}", if *done { "✓" } else { "○" }),
                                )
                                .text_sm()
                                .text_color(if *done {
                                    rgb(0xbdbdbd)
                                } else {
                                    rgb(0xffffff)
                                }),
                            );
                        }
                        list.into_any_element()
                    }
                    AgentComponentView::Button { label, action } => {
                        let action = action.clone();
                        let card_id = card.id.clone();
                        self.chip(&id, label.clone(), cx, move |this, _cx| {
                            this.run_agent_card_action(&card_id, &action);
                        })
                        .into_any_element()
                    }
                });
            }
            panel = panel.child(card_el);
        }
        self.scrollable(
            panel,
            "Agent cards".into(),
            self.agent_cards_scroll.clone(),
            cx,
        )
    }

    /// Approval prompt for the pending agent request: topmost
    /// modal, caller + capability + method named plainly, three
    /// decisions. Back denies (see `Home::back`).
    fn render_agent_prompt(&self, cx: &mut Context<Self>) -> Div {
        let Some(pending) = &self.agent_pending else {
            return div();
        };
        let caller = pending.caller.clone();
        let method = agent_request_method(&pending.request);
        let capability = agent_capability_label(&pending.capability);
        let panel = div()
            .id("agent-prompt")
            .role(gpui::Role::Dialog)
            .aria_label(format!("Agent access request from {caller}"))
            .mx_4()
            .mb_4()
            .p_4()
            .rounded_3xl()
            .bg(rgba(0x1c1c22f5))
            .flex()
            .flex_col()
            .gap_2()
            .child(
                self.heading("agent-prompt-title", "Allow agent access?".into(), 1)
                    .text_lg(),
            )
            .child(
                self.label_node(
                    "agent-prompt-detail",
                    format!(
                        "{caller} wants to use {capability} ({method}). This happens only on this device. Allow once applies to this request only; Always allow remembers it for this app — revoke any time in Settings under Agent access."
                    ),
                )
                .text_sm()
                .text_color(rgb(0xd8d8d8)),
            )
            .child(self.menu_row(
                "agent-allow-once".into(),
                "Allow once".into(),
                cx,
                |this, _cx| {
                    this.resolve_agent_pending(AgentDecision::AllowOnce);
                },
            ))
            .child(self.menu_row(
                "agent-always-allow".into(),
                format!("Always allow {capability} for {caller}"),
                cx,
                |this, _cx| {
                    this.resolve_agent_pending(AgentDecision::AlwaysAllow);
                },
            ))
            .child(self.menu_row(
                "agent-deny".into(),
                "Deny".into(),
                cx,
                |this, _cx| {
                    this.resolve_agent_pending(AgentDecision::Deny);
                },
            ))
            .child(
                self.label_node(
                    "agent-prompt-back",
                    "Pressing Back denies this request.".into(),
                )
                .text_xs()
                .text_color(rgb(0xbdbdbd)),
            );
        div().flex().flex_col().child(panel)
    }

    /// One collapsible Apps group header: a 48dp button row
    /// with chevron, title and count. Toggling persists the
    /// collapsed set in shell prefs immediately; the render
    /// clamp keeps the shell-owned offset inside the shrunken
    /// or grown content. Search never shows headers, so a
    /// collapsed group can never hide a search match.
    fn apps_group_header(
        &self,
        key: AppsGroupKey,
        title: String,
        count: usize,
        collapsed: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let aria = format!(
            "{title} group, {count} {}",
            if count == 1 { "app" } else { "apps" }
        );
        div()
            .id(ElementId::Name(format!("apps-group-{}", key.id()).into()))
            .role(gpui::Role::Button)
            .aria_label(aria)
            .aria_expanded(!collapsed)
            .w_full()
            .h(px(DRAWER_HEADER_H))
            .flex_shrink_0()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_3()
            .rounded_lg()
            .bg(rgba(0xffffff14))
            .text_color(rgb(0xffffff))
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(0xd0d0d0))
                    .child(if collapsed { "\u{25b8}" } else { "\u{25be}" }),
            )
            .child(div().flex_1().text_base().child(title.clone()))
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(0xd0d0d0))
                    .child(count.to_string()),
            )
            .on_click(cx.listener(move |this, _ev, _win, cx| {
                let now_collapsed = if this.shell_prefs.collapsed_groups.contains(&key) {
                    this.shell_prefs.collapsed_groups.remove(&key);
                    false
                } else {
                    this.shell_prefs.collapsed_groups.insert(key);
                    true
                };
                this.save_shell_prefs();
                let _ = platform::announce(&format!(
                    "{title} group {}",
                    if now_collapsed {
                        "collapsed"
                    } else {
                        "expanded"
                    }
                ));
                cx.notify();
            }))
    }

    fn render_drawer(&self, cx: &mut Context<Self>) -> Div {
        let cols = self.layout.grid.cols.max(4) as usize;
        let cw = (self.viewport.0 - 16.0) / cols as f32;
        // Unified search: apps, shortcuts and folders, with the
        // opt-in frequency bonus. Empty query is drawer order
        // (apps only) by core contract.
        let hits = self
            .index
            .query_all_with_frequency(&self.query, Some(&self.frequency), 0);
        let searching = !self.query.is_empty();
        // Calculator / unit / keyword action rows above results.
        // `search_actions` early-rejects ordinary app queries, so
        // normal search pays only a few prefix checks per frame.
        let actions = if searching {
            search_actions(&self.query)
        } else {
            Vec::new()
        };
        let actions_h = if actions.is_empty() {
            0.0
        } else {
            actions.len() as f32 * 60.0 + 8.0
        };
        let search_label = if self.query.is_empty() {
            "Search apps\u{2026}".to_string()
        } else {
            self.query.clone()
        };
        // Grouped presentation (core `apps_groups`): browse is
        // partitioned into on-home / alphabetical / per-profile
        // groups with collapsible headers; search stays flat in
        // relevance order and ignores the collapsed set, so a
        // match in a collapsed group still shows.
        let home_ids = if searching {
            HashSet::new()
        } else {
            home_app_ids(&self.layout)
        };
        let entries: Vec<AppsGroupEntry> = hits
            .iter()
            .map(|hit| {
                let (label, profile, managed, private) = match &hit.target {
                    SearchTarget::App(app) => {
                        let info = self.apps.get(app);
                        (
                            info.map(|i| i.label.clone())
                                .unwrap_or_else(|| app.package.clone()),
                            app.profile,
                            info.map(|i| i.managed).unwrap_or(false),
                            info.map(|i| i.private).unwrap_or(false),
                        )
                    }
                    SearchTarget::Shortcut { app, label, .. } => {
                        let info = self.apps.get(app);
                        (
                            label.clone(),
                            app.profile,
                            info.map(|i| i.managed).unwrap_or(false),
                            info.map(|i| i.private).unwrap_or(false),
                        )
                    }
                    SearchTarget::Folder { name, .. } => {
                        (name.clone(), ProfileId::PERSONAL, false, false)
                    }
                };
                let is_primary = self
                    .profiles
                    .iter()
                    .find(|p| p.profile_id == profile.0)
                    .map(|p| p.is_primary);
                AppsGroupEntry {
                    target: hit.target.clone(),
                    label,
                    on_home: hit
                        .target
                        .app()
                        .map(|app| home_ids.contains(app))
                        .unwrap_or(false),
                    profile,
                    profile_title: apps_profile_title(
                        profile,
                        is_primary,
                        managed,
                        private,
                        self.profile_label(profile),
                    ),
                    last_launched_ms: hit
                        .target
                        .app()
                        .and_then(|app| self.usage.get(app).copied()),
                    install_ms: hit
                        .target
                        .app()
                        .and_then(|app| self.apps.get(app))
                        .map(|info| info.first_install_ms)
                        .unwrap_or(0),
                }
            })
            .collect();
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let presentation = build_apps_presentation_mode(
            entries,
            searching,
            &self.shell_prefs.collapsed_groups,
            cols,
            self.shell_prefs.apps_mode,
            now_ms,
        );
        let row_heights: Vec<f32> = presentation
            .rows
            .iter()
            .map(|row| row.height(DRAWER_HEADER_H, DRAWER_ROW_H))
            .collect();
        // True windowing: only the visible rows plus overscan
        // exist as elements — and therefore in the accessibility
        // tree. The offset is shell-owned and the row block is
        // shifted manually (`AppsWindow::shift_y`); there is
        // deliberately no GPUI overflow container, scroll handle,
        // or spacer div here — spacers flex-shrank to zero and
        // GPUI's clamp ate the offset (see `ListKind`). Headers
        // only change the per-row heights fed to the same maths.
        let view_h =
            (self.viewport.1 - self.insets.top.max(20.0) - HEADER_H - 120.0 - actions_h).max(200.0);
        // Exact content height (headers + cell rows) for the
        // manual-scroll clamp.
        self.drawer_content_h.set(row_heights.iter().sum());
        self.drawer_view_h.set(view_h);
        // Clamp the owned offset to current geometry every frame
        // (query narrowed / group collapsed / rotation while
        // scrolled deep), then window from it. Nothing else can
        // move this offset.
        let min_offset = self.list_min_offset(ListKind::Drawer);
        let offset = self.drawer_offset.get().clamp(min_offset, 0.0);
        self.drawer_offset.set(offset);
        let window = apps_window(&row_heights, -offset, view_h, DRAWER_OVERSCAN_ROWS);
        let mut grid = div()
            .id("drawer-grid")
            .flex()
            .flex_col()
            .w_full()
            .px_2()
            .overflow_hidden()
            .flex_1()
            .min_h(px(0.0));
        // Accessibility position counts visible cells only
        // (collapsed groups contribute none), across the whole
        // list, not just the rendered window.
        let mut visible_index: usize = presentation.rows[..window.start_row]
            .iter()
            .map(|row| match row {
                AppsRow::Header { .. } => 0,
                AppsRow::Cells { targets } => targets.len(),
            })
            .sum();
        for (row_index, row) in presentation
            .rows
            .iter()
            .enumerate()
            .skip(window.start_row)
            .take(window.end_row - window.start_row)
        {
            let first = row_index == window.start_row;
            match row {
                AppsRow::Header {
                    key,
                    title,
                    count,
                    collapsed,
                } => {
                    let mut header =
                        self.apps_group_header(*key, title.clone(), *count, *collapsed, cx);
                    if first && window.shift_y != 0.0 {
                        header = header.mt(px(window.shift_y));
                    }
                    grid = grid.child(header);
                }
                AppsRow::Cells { targets } => {
                    // flex_shrink_0: rows must never compress to
                    // fit the grid (the spacer-shrink bug class);
                    // overflow is clipped and the shift positions
                    // the block.
                    let mut row_el = div()
                        .flex()
                        .flex_row()
                        .w_full()
                        .h(px(DRAWER_ROW_H))
                        .flex_shrink_0();
                    if first && window.shift_y != 0.0 {
                        row_el = row_el.mt(px(window.shift_y));
                    }
                    for (col, target) in targets.iter().enumerate() {
                        let cell = match target {
                            SearchTarget::App(app) => self.app_cell(
                                app,
                                Source::Drawer,
                                cw,
                                DRAWER_ROW_H,
                                self.settings.show_drawer_labels,
                                cx,
                            ),
                            SearchTarget::Shortcut {
                                app,
                                shortcut_id,
                                label,
                            } => self.shortcut_cell(
                                &ShortcutPlacement {
                                    app: app.clone(),
                                    shortcut_id: shortcut_id.clone(),
                                    label: label.clone(),
                                },
                                Source::Drawer,
                                cw,
                                DRAWER_ROW_H,
                                self.settings.show_drawer_labels,
                                cx,
                            ),
                            SearchTarget::Folder { id, .. } => self.folder_cell(
                                *id,
                                Source::Drawer,
                                cw,
                                DRAWER_ROW_H,
                                self.settings.show_drawer_labels,
                                cx,
                            ),
                        };
                        visible_index += 1;
                        row_el = row_el.child(
                            cell.aria_position_in_set(visible_index)
                                .aria_size_of_set(presentation.visible_items)
                                .aria_row_index(row_index)
                                .aria_column_index(col),
                        );
                    }
                    grid = grid.child(row_el);
                }
            }
        }
        if hits.is_empty() && actions.is_empty() {
            // Empty state: heading + next step + (while searching)
            // a clear action right here, not only in the search
            // row. An empty query with no apps is a different
            // state from a search with no matches.
            let (title, hint) = if self.query.is_empty() {
                (
                    "No apps found".to_string(),
                    "Apps installed on this device will appear here.".to_string(),
                )
            } else {
                (
                    format!("No results for \u{201c}{}\u{201d}", self.query),
                    "Check the spelling, try a shorter search, or clear the search to see all apps."
                        .to_string(),
                )
            };
            let mut empty = div()
                .flex()
                .flex_col()
                .items_center()
                .gap_2()
                .flex_shrink_0()
                .w_full()
                .py_8()
                .px_4()
                .child(
                    self.heading("drawer-empty-title", title, 2)
                        .text_center()
                        .text_color(rgb(0xffffff)),
                )
                .child(
                    self.label_node("drawer-empty-hint", hint)
                        .text_center()
                        .text_xs()
                        .text_color(rgb(0xd8d8d8)),
                );
            if !self.query.is_empty() {
                empty = empty.child(self.chip_aria(
                    "drawer-empty-clear",
                    "Clear search".into(),
                    "Clear search query".into(),
                    cx,
                    |this, _cx| {
                        this.query.clear();
                        this.drawer_offset.set(0.0);
                        let _ = platform::announce("Search cleared");
                    },
                ));
            }
            grid = grid.child(empty);
        }
        // TalkBack scroll actions drive the same shell-owned
        // offset by most of a page (audit G3, without a GPUI
        // scroll handle).
        let page = (view_h * 0.85).max(200.0);
        let weak_down = cx.weak_entity();
        let weak_up = cx.weak_entity();
        let grid = grid
            .role(gpui::Role::ScrollView)
            .aria_label(if searching {
                format!("Search results, {} results", hits.len())
            } else if presentation.groups.len() > 1 {
                format!(
                    "All apps, {} apps in {} groups",
                    hits.len(),
                    presentation.groups.len()
                )
            } else {
                format!("All apps, {} apps", hits.len())
            })
            .on_a11y_action(AccessibleAction::ScrollDown, move |_, _, cx| {
                let _ = weak_down.update(cx, |this, cx| {
                    let start = this.drawer_offset.get();
                    this.drive_list_scroll(ListKind::Drawer, start, -page);
                    cx.notify();
                });
            })
            .on_a11y_action(AccessibleAction::ScrollUp, move |_, _, cx| {
                let _ = weak_up.update(cx, |this, cx| {
                    let start = this.drawer_offset.get();
                    this.drive_list_scroll(ListKind::Drawer, start, page);
                    cx.notify();
                });
            });
        // No Close chrome (owner feedback 2026-12-20): Back,
        // pull-down past the top, and Home all close Apps, so
        // the search row is just the field plus Clear while
        // searching.
        let mut search_row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .mx_4()
            .my_2()
            .child(
                div()
                    .id("search")
                    .role(gpui::Role::SearchInput)
                    .aria_label("Search apps")
                    .aria_description("Filters apps, shortcuts and folders as you type")
                    .aria_value(self.query.clone())
                    .aria_placeholder("Search apps")
                    .flex_1()
                    .min_h(px(48.0))
                    .flex()
                    .items_center()
                    .px_4()
                    .py_3()
                    .rounded_full()
                    .bg(rgba(0xffffff40))
                    .text_color(rgb(0xffffff))
                    .child(search_label)
                    .on_click(cx.listener(|this, _ev, _win, cx| {
                        this.search_focused = true;
                        platform::show_keyboard();
                        cx.notify();
                    })),
            );
        // Display-mode button (owner feedback 2026-12-20): one
        // tap cycles alphabetical -> usage -> install newest ->
        // install oldest. Pure re-presentation of enumerated
        // entries, so switching is immediate; persisted.
        {
            let mode = self.shell_prefs.apps_mode;
            search_row = search_row.child(self.chip_aria(
                "apps-mode",
                format!("{} {}", mode.glyph(), mode.label()),
                format!("Apps display mode: {}. Tap to change", mode.label()),
                cx,
                |this, _cx| {
                    this.shell_prefs.apps_mode = this.shell_prefs.apps_mode.next();
                    this.drawer_offset.set(0.0);
                    this.save_shell_prefs();
                    let _ = platform::announce(&format!(
                        "Apps display: {}",
                        this.shell_prefs.apps_mode.label()
                    ));
                },
            ));
        }
        if !self.query.is_empty() {
            // Clear-query control (audit G13). Spoken label says
            // what is being cleared; clearing announces itself and
            // leaves the keyboard/search focus as it was, so the
            // user can immediately type a new query.
            search_row = search_row.child(self.chip_aria(
                "search-clear",
                "Clear".into(),
                "Clear search query".into(),
                cx,
                |this, _cx| {
                    this.query.clear();
                    this.drawer_offset.set(0.0);
                    let _ = platform::announce("Search cleared");
                },
            ));
        }
        let paused_note = if self.managed_profiles().iter().any(|(_, paused, _)| *paused) {
            " \u{b7} a profile is paused"
        } else {
            ""
        };
        // Section summary as a level-2 heading (G9): browse
        // names the group count; while searching it breaks the
        // mixed ranked list down by section (apps / shortcuts /
        // folders) without reordering hits out of relevance
        // order.
        let (mut n_apps, mut n_shortcuts, mut n_folders) = (0usize, 0usize, 0usize);
        for hit in &hits {
            match hit.target {
                SearchTarget::App(_) => n_apps += 1,
                SearchTarget::Shortcut { .. } => n_shortcuts += 1,
                SearchTarget::Folder { .. } => n_folders += 1,
            }
        }
        let count_label = drawer_section_summary(
            searching,
            n_apps,
            n_shortcuts,
            n_folders,
            presentation.groups.len(),
            paused_note,
        );
        let mut root = div()
            .flex()
            .flex_col()
            .w_full()
            .flex_1()
            .min_h(px(0.0))
            .child(
                self.heading("apps-title", "Apps".into(), 1)
                    .px_4()
                    .pt_2()
                    .text_lg(),
            )
            .child(search_row)
            .child(
                self.heading("drawer-count", count_label, 2)
                    .px_4()
                    .pb_1()
                    .text_xs()
                    // Raised from #aaaaaa (3.1:1 on scrim) for AA (G14).
                    .text_color(rgb(0xd0d0d0)),
            );
        if !actions.is_empty() {
            let mut rows = div().flex().flex_col().gap_2().px_4().pb_2();
            for (i, action) in actions.iter().enumerate() {
                let command = action.command.clone();
                rows = rows.child(
                    div()
                        .id(ElementId::Name(format!("search-action-{i}").into()))
                        .role(gpui::Role::Button)
                        .aria_label(format!("{}. {}", action.label, action.detail))
                        .w_full()
                        .min_h(px(52.0))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_3()
                        .px_3()
                        .py_2()
                        .rounded_lg()
                        .bg(rgba(0xffffff26))
                        .text_color(rgb(0xffffff))
                        .child(self.settings_icon_chip(action.glyph, action.color))
                        .child(
                            div()
                                .flex_1()
                                .flex()
                                .flex_col()
                                .child(div().truncate().child(action.label.clone()))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(0xd0d0d0))
                                        .truncate()
                                        .child(action.detail.clone()),
                                ),
                        )
                        .on_click(cx.listener(move |this, _ev, _win, cx| {
                            let command = command.clone();
                            this.dispatch_bridge_command(&command);
                            cx.notify();
                        })),
                );
            }
            root = root.child(rows);
        }
        root.child(grid)
    }

    /// Local-only diagnostics for the 0.5.0 device report
    /// (gestures / widgets / wallpaper not working): what touch
    /// input actually arrived, why pans did or did not fire, and
    /// the wallpaper/widget overlay state as known to the shell.
    /// Display only — never logged, persisted, or exported.
    fn diagnostics_lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        lines.push("rustyhome 0.12.3 (versionCode 1203)".to_string());
        lines.push(format!(
            "Gestures: swipe up = {}, swipe down = {}, double-tap empty = {}, long-press empty = {}",
            self.gestures.swipe_up.label(),
            self.gestures.swipe_down.label(),
            self.gestures.double_tap_empty.label(),
            self.gestures.long_press_empty.label(),
        ));
        lines.push(format!(
            "Touch: {} tap-down(s), {} momentum event(s) ignored, pan {}, long-press {}",
            self.tap_downs,
            self.momentum_ignored,
            if self.pan.is_some() { "active" } else { "idle" },
            if self.long_press.is_some() {
                "claimed"
            } else {
                "idle"
            },
        ));
        lines.push(
            "Note: pans/long-presses starting on a native widget view go to the widget, \
             not the shell, so they record nothing here."
                .to_string(),
        );
        lines.push(
            "How to read: swipe up/down/left/right or long-press an icon, then return here.              A pan with no 'pan start' line means touch never reached the shell;              'pan end no-fire' says why it did not fire."
                .to_string(),
        );
        lines.push(format!(
            "Wallpaper: screen {}, scrim {} (home 10% dark, other screens 85%), transparent window requested, page {} of {}, offset last sent {}, {} sync(s), reduce motion {}",
            self.screen_name(),
            if self.screen == Screen::Home {
                "10%"
            } else {
                "85%"
            },
            self.page + 1,
            self.layout.pages.len(),
            self.last_wallpaper_offset
                .map(|x| format!("{x:.2}"))
                .unwrap_or_else(|| "never".into()),
            self.wallpaper_syncs,
            if self.shell_prefs.reduce_motion {
                "on (offset pinned 0.50)"
            } else {
                "off"
            },
        ));
        let visible_widgets = self
            .layout
            .widgets
            .iter()
            .filter(|w| w.page == self.page && !self.profile_is_locked(w.profile))
            .count();
        lines.push(format!(
            "Widgets: {} placed, {} on this page, {} provider(s) loaded (picker load {}), pending bind {}, menu {}, editor {}, {} overlay sync(s), last sync {}",
            self.layout.widgets.len(),
            visible_widgets,
            self.widget_providers.len(),
            self.widget_picker_load_ms
                .map(|ms| format!("{ms}ms"))
                .unwrap_or_else(|| "never".into()),
            self.pending_widget
                .as_ref()
                .map(|(id, _)| id.to_string())
                .unwrap_or_else(|| "none".into()),
            self.widget_menu
                .map(|id| id.to_string())
                .unwrap_or_else(|| "none".into()),
            self.widget_editor
                .as_ref()
                .map(|e| e.id.to_string())
                .unwrap_or_else(|| "none".into()),
            self.widget_syncs,
            self.last_overlay_sync
                .map(|at| format!("{}s ago", at.elapsed().as_secs()))
                .unwrap_or_else(|| "never".into()),
        ));
        if self.last_widget_spec.is_empty() {
            lines.push("Widget overlay spec last sent: (empty — no widgets)".into());
        } else {
            for spec_line in self.last_widget_spec.lines() {
                lines.push(format!(
                    "Widget overlay spec (id,x,y,w,h,visible): {spec_line}"
                ));
            }
        }
        lines.push(feed_status_line(
            self.shell_prefs.feed_provider.as_deref(),
            self.feed_providers_loaded,
            &self.feed_providers,
            &self.feed_bound_package,
            self.feed_connected,
            self.feed_pending_open,
            self.feed_last_error.as_deref(),
            self.feed_last_failure_stage.as_deref(),
        ));
        lines.push(format!(
            "Feed bridge (bound\\tattached\\tprogress\\tapi\\tlastFailureStage\\ttokenAttached): {}",
            platform::feed_status()
        ));
        lines.push(format!(
            "Feed panel: open {}, overlay present {} (status bit0, not open), last progress {:.2}",
            self.feed_open, self.feed_overlay_present, self.feed_last_progress
        ));
        lines.push(format!(
            "Viewport {:.0}x{:.0}, insets top {:.0} bottom {:.0}, home role {}",
            self.viewport.0,
            self.viewport.1,
            self.insets.top,
            self.insets.bottom,
            if self.home_held { "held" } else { "not held" },
        ));
        if self.diag.is_empty() {
            lines.push("Touch events: none recorded yet this session".into());
        } else {
            lines.push(format!("Touch events (last {}):", self.diag.len()));
            lines.extend(self.diag.iter().cloned());
        }
        lines.push(format!(
            "Startup: shell {}ms (layout {}ms), apps {} in {}, sweep {}, icons {}, first frame {}, stage {}/3",
            self.load_ms,
            self.startup_layout_ms,
            self.apps.len(),
            self.startup_apps_ms
                .map(|ms| format!("{ms}ms"))
                .unwrap_or_else(|| "pending".into()),
            self.startup_sweep_ms
                .map(|ms| format!("{ms}ms"))
                .unwrap_or_else(|| "pending".into()),
            self.startup_icons_ms
                .map(|ms| format!("{ms}ms"))
                .unwrap_or_else(|| "pending".into()),
            self.first_frame_ms
                .map(|ms| format!("{ms}ms"))
                .unwrap_or_else(|| "pending".into()),
            self.startup_stage.min(3),
        ));
        lines.push(format!(
            "Apps scroll: offset {:.0} (shell-owned), content {:.0}, view {:.0}, min_offset {:.0}, momentum {}, {} group(s) collapsed",
            self.drawer_offset.get(),
            self.drawer_content_h.get(),
            self.drawer_view_h.get(),
            self.list_min_offset(ListKind::Drawer),
            self.momentum_list
                .map(|kind| kind.label())
                .unwrap_or("none"),
            self.shell_prefs.collapsed_groups.len(),
        ));
        lines.push(format!(
            "Apps pan: {} event(s), {} pan start(s), {} blocked (last: {}), last offset {:.0}->{:.0}",
            self.apps_pan_events,
            self.apps_pan_starts,
            self.apps_pan_blocked,
            self.apps_last_blocked,
            self.apps_offset_before,
            self.apps_offset_after,
        ));
        for line in agent_platform_widget_diagnostics().lines() {
            if !line.trim().is_empty() {
                lines.push(format!("Widget platform: {line}"));
            }
        }
        let grant_rows = agent_grant_rows(&self.agent_grants);
        let grant_total: usize = grant_rows.iter().map(|(_, caps)| caps.len()).sum();
        lines.push(format!(
            "Agent: {} caller(s) with grants ({} capabilit{}), {} card(s), pending {}, undo {}, last action {}",
            grant_rows.len(),
            grant_total,
            if grant_total == 1 { "y" } else { "ies" },
            agent_cards_len(&self.agent_cards),
            self.agent_pending
                .as_ref()
                .map(|pending| format!(
                    "{} {}",
                    pending.caller,
                    agent_request_method(&pending.request)
                ))
                .unwrap_or_else(|| "none".into()),
            if self.agent_undo.is_some() {
                "available"
            } else {
                "none"
            },
            self.agent_last_action.as_deref().unwrap_or("none"),
        ));
        lines
    }

    fn render_settings(&self, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let g = self.layout.grid;
        let sort_label = match self.settings.drawer_sort {
            DrawerSort::Alphabetical => "Alphabetical",
            DrawerSort::ProfileThenAlphabetical => "Work profile last",
        };
        // No diagnostics work here: summary/lines live on
        // the Diagnostics sub-screen (render_diagnostics).
        // Settings search: filter whole sections by normalized
        // keywords (same matching as Apps/widgets). Empty query
        // shows everything, as before.
        let q = &self.query;
        let show_home = filter_matches(
            q,
            &["home screen layout columns rows grid dock labels icon shape themed drawer order settings icons"],
        );
        let show_accessibility =
            filter_matches(q, &["accessibility reduce motion talkback options buttons"]);
        let show_gestures = filter_matches(
            q,
            &["gestures swipe double tap long press quick menu torch camera calculator pins"],
        );
        let show_performance = filter_matches(
            q,
            &["performance low end slow old device battery animation shadow"],
        );
        let show_diagnostics = filter_matches(
            q,
            &["diagnostics debug touch wallpaper widget scroll back startup"],
        );
        let show_widgets = filter_matches(q, &["widgets badges notifications icon pack icons"]);
        let show_search = filter_matches(
            q,
            &["apps search frequency ranking aliases calculator timer alarm"],
        );
        let show_backup = filter_matches(
            q,
            &["backup export import restore undo wallpaper default home reset privacy system"],
        );
        let show_agent = filter_matches(q, &["agent access grants audit cards undo capability"]);
        let show_feed = filter_matches(
            q,
            &["feed discovery minus one reddit wykop overlay provider panel"],
        );
        let show_profiles = filter_matches(q, &["profiles work private space pause"]);
        let any_section = show_home
            || show_accessibility
            || show_performance
            || show_gestures
            || show_diagnostics
            || show_widgets
            || show_search
            || show_backup
            || show_agent
            || show_feed
            || show_profiles;
        let mut col = div()
            .id("settings-scroll")
            .flex()
            .flex_col()
            .gap_2()
            .px_4()
            .pb_4()
            .overflow_y_scroll()
            .flex_1()
            .min_h(px(0.0))
            .child(
                self.heading("settings-title", "rustyhome Settings".into(), 1)
                    .text_lg(),
            )
            .child(self.filter_field("settings-search", "Search settings", cx));
        if show_home {
            col = col
                .child(self.section_heading(
                    "settings-home",
                    "⌂",
                    0x2563eb,
                    "Home screen",
                    2,
                ))
                .child(self.switch_row_icon(
                    "set-settings-icons",
                    "◆",
                    0x2563eb,
                    "Settings icons",
                    self.shell_prefs.settings_icons,
                    cx,
                    |this, _cx| {
                        this.shell_prefs.settings_icons =
                            !this.shell_prefs.settings_icons;
                        this.save_shell_prefs();
                    },
                ))
                .child(
                    self.label_node(
                        "settings-icons-note",
                        "Icon chips on Settings sections and rows. Stored on this device only; not part of backup export.".into(),
                    )
                    .text_xs()
                    .text_color(rgb(0xd0d0d0)),
                )
                .child(self.menu_row_icon(
                    "set-cols".into(),
                    "▦",
                    0x2563eb,
                format!("Home columns: {} (tap to change)", g.cols),
                cx,
                |this, _cx| {
                    let cols = if this.layout.grid.cols >= 5 { 4 } else { 5 };
                    let mut grid = this.layout.grid;
                    grid.cols = cols;
                    grid.dock_slots = cols;
                    match this.layout.resize_grid(grid) {
                        Ok(()) => this.after_layout_change(),
                        Err(e) => this.set_status(format!("Resize failed: {e}")),
                    }
                },
            ))
            .child(self.menu_row_icon(
                "set-rows".into(),
                "▦",
                0x2563eb,
                format!("Home rows: {} (tap to change)", g.rows),
                cx,
                |this, _cx| {
                    let rows = if this.layout.grid.rows >= 6 { 5 } else { 6 };
                    let mut grid = this.layout.grid;
                    grid.rows = rows;
                    match this.layout.resize_grid(grid) {
                        Ok(()) => this.after_layout_change(),
                        Err(e) => this.set_status(format!("Resize failed: {e}")),
                    }
                },
            ))
            .child(self.menu_row_icon(
                "set-sort".into(),
                "↕",
                0x2563eb,
                format!("Drawer order: {sort_label}"),
                cx,
                |this, _cx| {
                    this.settings.drawer_sort = match this.settings.drawer_sort {
                        DrawerSort::Alphabetical => DrawerSort::ProfileThenAlphabetical,
                        DrawerSort::ProfileThenAlphabetical => DrawerSort::Alphabetical,
                    };
                    this.rebuild_index();
                    this.save();
                },
            ))
            .child(self.switch_row_icon(
                "set-home-labels",
                "Aa",
                0x2563eb,
                "Home labels",
                self.settings.show_home_labels,
                cx,
                |this, _cx| {
                    this.settings.show_home_labels = !this.settings.show_home_labels;
                    this.save();
                },
            ))
            .child(self.switch_row_icon(
                "set-drawer-labels",
                "Aa",
                0x2563eb,
                "Drawer labels",
                self.settings.show_drawer_labels,
                cx,
                |this, _cx| {
                    this.settings.show_drawer_labels = !this.settings.show_drawer_labels;
                    this.save();
                },
            ))
            .child(self.menu_row_icon(
                "set-shape".into(),
                "◆",
                0x2563eb,
                format!("Icon shape: {}", self.settings.icon_shape.as_str()),
                cx,
                |this, _cx| {
                    this.settings.icon_shape = match this.settings.icon_shape {
                        IconShape::Circle => IconShape::RoundedSquare,
                        IconShape::RoundedSquare => IconShape::Squircle,
                        IconShape::Squircle => IconShape::Square,
                        IconShape::Square => IconShape::Teardrop,
                        IconShape::Teardrop => IconShape::Circle,
                    };
                    this.refresh_icons();
                    this.save();
                },
            ))
            .child(self.switch_row_icon(
                "set-themed",
                "◆",
                0x2563eb,
                "Themed icons",
                self.settings.themed_icons,
                cx,
                |this, _cx| {
                    this.settings.themed_icons = !this.settings.themed_icons;
                    this.refresh_icons();
                    this.save();
                },
            ))
            .child(self.switch_row_icon(
                "set-options-buttons",
                "⋯",
                0x2563eb,
                "Options buttons on icons (TalkBack menus)",
                self.settings.show_options_buttons,
                cx,
                |this, _cx| {
                    this.settings.show_options_buttons =
                        !this.settings.show_options_buttons;
                    this.save();
                },
            ))
            ;
        }
        if show_accessibility {
            col = col.child(self.section_heading(
                "settings-accessibility",
                "Aa",
                0x15803d,
                "Accessibility",
                2,
            ))
            .child(self.switch_row_icon(
                "set-reduce-motion",
                "◐",
                0x15803d,
                "Reduce motion",
                self.shell_prefs.reduce_motion,
                cx,
                |this, _cx| {
                    this.shell_prefs.reduce_motion = !this.shell_prefs.reduce_motion;
                    this.page_offset = 0.0;
                    this.save_shell_prefs();
                    // Centre the wallpaper now when turning on;
                    // restore per-page parallax when turning off.
                    this.sync_wallpaper_offset();
                },
            ))
            .child(
                self.label_node(
                    "settings-reduce-motion-note",
                    "Stops the page-swipe slide and wallpaper parallax. Screen switches are already instant; dragging and scrolling still follow your finger. The system remove-animations setting is not exposed to rustyhome yet, so this switch is separate.".into(),
                )
                .text_xs()
                .text_color(rgb(0xd0d0d0)),
            )
            ;
        }
        if show_performance {
            col = col
                .child(self.section_heading(
                    "settings-performance",
                    "◐",
                    0x0e7490,
                    "Performance",
                    2,
                ))
                .child(self.switch_row_icon(
                    "set-low-end",
                    "◐",
                    0x0e7490,
                    "Low-end mode (older devices)",
                    self.shell_prefs.low_end,
                    cx,
                    |this, _cx| {
                        this.shell_prefs.low_end = !this.shell_prefs.low_end;
                        this.page_offset = 0.0;
                        this.save_shell_prefs();
                        this.sync_wallpaper_offset();
                        this.set_status(if this.shell_prefs.low_end {
                            "Low-end mode on"
                        } else {
                            "Low-end mode off"
                        });
                    },
                ))
                .child(
                    self.label_node(
                        "settings-low-end-note",
                        "Flat scrims instead of translucent layers, no popup shadows, no page-slide or wallpaper parallax, and smaller icons. Stored on this device only; not part of backup export.".into(),
                    )
                    .text_xs()
                    .text_color(rgb(0xd0d0d0)),
                );
            if low_end_hint(self.frame_p95_ms, self.shell_prefs.low_end) {
                col = col.child(self.menu_row_icon(
                    "set-low-end-hint".into(),
                    "◐",
                    0x0e7490,
                    format!(
                        "Frames look slow here (p95 {:.0} ms) — tap to turn on low-end mode",
                        self.frame_p95_ms
                    ),
                    cx,
                    |this, _cx| {
                        this.shell_prefs.low_end = true;
                        this.page_offset = 0.0;
                        this.save_shell_prefs();
                        this.sync_wallpaper_offset();
                    },
                ));
            }
        }
        if show_gestures {
            col = col.child(self.section_heading(
                "settings-gestures",
                "↕",
                0x7c3aed,
                "Gestures & quick menu",
                2,
            ))
            .child(
                self.label_node(
                    "settings-gestures-note",
                    "Swipe left/right changes screen (past the last screen adds one). Recents / quick-switch is a system gesture — rustyhome cannot own it without an accessibility service, which it deliberately does not use.".into(),
                )
                .text_xs()
                .text_color(rgb(0xd0d0d0)),
            )
            .child(self.menu_row_icon(
                "set-gesture-swipe-up".into(),
                "↑",
                0x7c3aed,
                format!("Swipe up: {}", self.gestures.swipe_up.label()),
                cx,
                |this, _cx| {
                    this.gestures.swipe_up = this.gestures.swipe_up.next();
                    this.save_gestures();
                },
            ))
            .child(self.menu_row_icon(
                "set-gesture-swipe-down".into(),
                "↓",
                0x7c3aed,
                format!("Swipe down: {}", self.gestures.swipe_down.label()),
                cx,
                |this, _cx| {
                    this.gestures.swipe_down = this.gestures.swipe_down.next();
                    this.save_gestures();
                },
            ))
            .child(self.menu_row_icon(
                "set-gesture-double-tap".into(),
                "●",
                0x7c3aed,
                format!(
                    "Double-tap empty space: {}",
                    self.gestures.double_tap_empty.label()
                ),
                cx,
                |this, _cx| {
                    this.gestures.double_tap_empty = this.gestures.double_tap_empty.next();
                    this.save_gestures();
                },
            ))
            .child(self.menu_row_icon(
                "set-gesture-edge-left".into(),
                "→",
                0x7c3aed,
                format!("Edge swipe from left: {}", self.gestures.edge_swipe_left.label()),
                cx,
                |this, _cx| {
                    this.gestures.edge_swipe_left = this.gestures.edge_swipe_left.next();
                    this.save_gestures();
                },
            ))
            .child(self.menu_row_icon(
                "set-gesture-edge-right".into(),
                "←",
                0x7c3aed,
                format!("Edge swipe from right: {}", self.gestures.edge_swipe_right.label()),
                cx,
                |this, _cx| {
                    this.gestures.edge_swipe_right = this.gestures.edge_swipe_right.next();
                    this.save_gestures();
                },
            ))
            .child(self.menu_row_icon(
                "set-gesture-two-finger-up".into(),
                "↑↑",
                0x7c3aed,
                format!(
                    "Two-finger swipe up: {} (recognizer pending)",
                    self.gestures.two_finger_swipe_up.label()
                ),
                cx,
                |this, _cx| {
                    this.gestures.two_finger_swipe_up = this.gestures.two_finger_swipe_up.next();
                    this.save_gestures();
                },
            ))
            .child(self.menu_row_icon(
                "set-gesture-two-finger-down".into(),
                "↓↓",
                0x7c3aed,
                format!(
                    "Two-finger swipe down: {} (recognizer pending)",
                    self.gestures.two_finger_swipe_down.label()
                ),
                cx,
                |this, _cx| {
                    this.gestures.two_finger_swipe_down =
                        this.gestures.two_finger_swipe_down.next();
                    this.save_gestures();
                },
            ))
            .child(self.menu_row_icon(
                "set-gesture-long-press".into(),
                "●",
                0x7c3aed,
                format!(
                    "Long-press empty space: {}",
                    self.gestures.long_press_empty.label()
                ),
                cx,
                |this, _cx| {
                    this.gestures.long_press_empty = this.gestures.long_press_empty.next();
                    this.save_gestures();
                },
            ))
            ;
        }
        if show_gestures {
            col = col
                .child(self.menu_row_icon(
                    "set-quick-gesture".into(),
                    "⚡",
                    0x7c3aed,
                    format!(
                        "Quick menu gesture: {} (tap to change)",
                        self.shell_prefs.quick_gesture.label()
                    ),
                    cx,
                    |this, _cx| {
                        this.shell_prefs.quick_gesture =
                            this.shell_prefs.quick_gesture.next();
                        this.save_shell_prefs();
                    },
                ))
                .child(
                    self.label_node(
                        "settings-quick-note",
                        "The quick menu is a fast grid of pinned actions (calculator, torch, camera, Settings, search by default). While a gesture is chosen above it opens the quick menu instead of that gesture's action above. You can also open it from the Quick menu icon in Apps, and pin apps from their long-press menu in Apps; long-press a pin to remove it.".into(),
                    )
                    .text_xs()
                    .text_color(rgb(0xd0d0d0)),
                )
                .child(self.menu_row_icon(
                    "set-quick-open".into(),
                    "⚡",
                    0x7c3aed,
                    "Open quick menu".into(),
                    cx,
                    |this, _cx| {
                        this.open_quick_menu();
                    },
                ));
        }
        if show_widgets {
            col = col
                .child(self.section_heading(
                    "settings-widgets-icons",
                    "+",
                    0xea580c,
                    "Widgets, badges & icons",
                    2,
                ))
                .child(self.menu_row_icon(
                    "set-widgets".into(),
                    "+",
                    0xea580c,
                    "Add widget…".into(),
                    cx,
                    |this, _cx| {
                        this.open_widgets();
                    },
                ))
                .child(self.switch_row_icon(
                    "set-badges",
                    "●",
                    0xea580c,
                    "Notification badges (count only, on-device)",
                    self.settings.badges_enabled,
                    cx,
                    |this, _cx| {
                        this.settings.badges_enabled = !this.settings.badges_enabled;
                        if this.settings.badges_enabled && !platform::notification_access_enabled()
                        {
                            platform::open_notification_access_settings();
                            this.set_status("Grant notification access for rustyhome badges");
                        }
                        this.badge_access = platform::notification_access_enabled();
                        this.refresh_badges();
                        this.save();
                    },
                ))
                .child(self.menu_row_icon(
                    "set-badge-style".into(),
                    "●",
                    0xea580c,
                    format!(
                        "Badge style: {}",
                        if self.settings.badge_numbers {
                            "number"
                        } else {
                            "dot"
                        }
                    ),
                    cx,
                    |this, _cx| {
                        this.settings.badge_numbers = !this.settings.badge_numbers;
                        this.save();
                    },
                ))
                .child(self.menu_row_icon(
                    "set-badge-access".into(),
                    "●",
                    0xea580c,
                    format!(
                        "Notification access: {}…",
                        if self.badge_access {
                            "granted"
                        } else {
                            "not granted"
                        }
                    ),
                    cx,
                    |_this, _cx| {
                        platform::open_notification_access_settings();
                    },
                ))
                .child(self.menu_row_icon(
                    "set-icon-pack".into(),
                    "◆",
                    0xea580c,
                    format!(
                    "Icon pack: {}",
                    self.settings
                        .icon_pack
                        .clone()
                        .unwrap_or_else(|| "system".into())
                ),
                    cx,
                    |this, _cx| {
                        if this.icon_packs.is_empty() {
                            this.icon_packs = platform::list_icon_packs();
                        }
                        // Cycle: system -> each pack -> system.
                        let current = this.settings.icon_pack.clone();
                        let next = match &current {
                            None => this.icon_packs.first().map(|p| p.package.clone()),
                            Some(cur) => {
                                let idx = this.icon_packs.iter().position(|p| &p.package == cur);
                                match idx {
                                    Some(i) if i + 1 < this.icon_packs.len() => {
                                        Some(this.icon_packs[i + 1].package.clone())
                                    }
                                    _ => None,
                                }
                            }
                        };
                        if this.icon_packs.is_empty() {
                            this.set_status("No icon packs installed");
                        }
                        this.settings.icon_pack = next;
                        this.refresh_icons();
                        this.save();
                    },
                ));
        }
        if show_search {
            col = col
                .child(self.section_heading("settings-search", "⌕", 0x0f766e, "Apps & search", 2))
                .child(self.switch_row_icon(
                    "set-frequency",
                    "⌕",
                    0x0f766e,
                    "Rank search by launch frequency (on-device only, never exported)",
                    self.frequency.is_enabled(),
                    cx,
                    |this, _cx| {
                        let enable = !this.frequency.is_enabled();
                        this.frequency.set_enabled(enable);
                        // Off deletes the counts and the file.
                        this.save_frequency();
                        this.set_status(if enable {
                            "Launch-frequency ranking on (counts stay on this device)"
                        } else {
                            "Launch-frequency ranking off, counts deleted"
                        });
                    },
                ))
                .child(self.menu_row_icon(
                    "set-frequency-clear".into(),
                    "✕",
                    0x0f766e,
                    format!(
                        "Clear launch-frequency data ({} app(s) counted)",
                        self.frequency.len()
                    ),
                    cx,
                    |this, _cx| {
                        this.frequency.clear();
                        this.save_frequency();
                        this.set_status("Launch-frequency data cleared");
                    },
                ))
                .child(self.menu_row_icon(
                    "set-apps-mode".into(),
                    "▦",
                    0x0f766e,
                    format!(
                        "Apps display mode: {} (tap to change)",
                        self.shell_prefs.apps_mode.label()
                    ),
                    cx,
                    |this, _cx| {
                        this.shell_prefs.apps_mode = this.shell_prefs.apps_mode.next();
                        this.save_shell_prefs();
                        this.set_status(format!(
                            "Apps display: {}",
                            this.shell_prefs.apps_mode.label()
                        ));
                    },
                ))
                .child(self.menu_row_icon(
                    "set-usage-clear".into(),
                    "✕",
                    0x0f766e,
                    format!(
                        "Clear usage history ({} app(s); last-opened times for By usage, on-device only, never exported)",
                        self.usage.len()
                    ),
                    cx,
                    |this, _cx| {
                        this.clear_usage();
                        this.set_status("Usage history cleared");
                    },
                ));
        }
        if show_feed {
            col = col
                .child(self.section_heading("settings-feed", "▤", 0x0369a1, "Feed (-1 panel)", 2))
                .child(
                    self.label_node(
                        "settings-feed-note",
                        "Swipe right on the first screen, or use Open feed below. If the panel fails, Open feed opens the provider app instead and the status line names the failure stage. The provider app owns the panel and any network; rustyhome stays offline. Default: rustyfeed (Reddit + Wykop).".into(),
                    )
                    .text_xs()
                    .text_color(rgb(0xd0d0d0)),
                )
                .child(
                    self.label_node(
                        "settings-feed-status",
                        feed_status_line(
                            self.shell_prefs.feed_provider.as_deref(),
                            self.feed_providers_loaded,
                            &self.feed_providers,
                            &self.feed_bound_package,
                            self.feed_connected,
                            self.feed_pending_open,
                            self.feed_last_error.as_deref(),
                            self.feed_last_failure_stage.as_deref(),
                        ),
                    )
                    .text_xs()
                    .text_color(rgb(0xd0d0d0)),
                )
                .child(self.menu_row_icon(
                    "set-feed-open".into(),
                    "\u{25b6}",
                    0x0369a1,
                    if self.shell_prefs.feed_provider.is_none() {
                        "Open feed (off \u{2014} pick a provider first)".into()
                    } else {
                        "Open feed now".into()
                    },
                    cx,
                    |this, _cx| {
                        // Panel belongs over Home; closing it
                        // returns there, not to Settings.
                        if this.shell_prefs.feed_provider.is_some() {
                            this.screen = Screen::Home;
                            this.page = 0;
                            this.page_offset = 0.0;
                        }
                        this.request_feed_open_explicit();
                    },
                ))
                .child(self.menu_row_icon(
                    "set-feed-off".into(),
                    "✕",
                    0x0369a1,
                    if self.shell_prefs.feed_provider.is_none() {
                        "Feed: Off (selected)".into()
                    } else {
                        "Feed: Off".into()
                    },
                    cx,
                    |this, _cx| {
                        this.shell_prefs.feed_provider = None;
                        this.save_shell_prefs();
                        this.close_feed();
                        let _ = platform::feed_unbind();
                        this.reset_feed_binding_state();
                        this.feed_last_error = None;
                        this.feed_last_failure_stage = None;
                        this.set_status("Feed off");
                    },
                ))
                .child(self.menu_row_icon(
                    "set-feed-refresh".into(),
                    "↻",
                    0x0369a1,
                    "Refresh provider list".into(),
                    cx,
                    |this, _cx| {
                        this.refresh_feed_providers();
                        if this.shell_prefs.feed_provider.is_some()
                            && this.feed_bound_package.is_empty()
                        {
                            this.ensure_feed_bound_quiet();
                        }
                        this.set_status(format!(
                            "{} feed provider(s) found",
                            this.feed_providers.len()
                        ));
                    },
                ));
            // Default companion row even when not installed.
            // "not installed" only once the list has loaded.
            let companion_installed = self
                .feed_providers
                .iter()
                .any(|p| p.package == platform::DEFAULT_FEED_PACKAGE);
            col = col.child(self.menu_row_icon(
                "set-feed-default".into(),
                "▤",
                0x0369a1,
                format!(
                    "rustyfeed (Reddit + Wykop){}{}{}",
                    if !self.feed_providers_loaded {
                        " \u{2014} checking\u{2026}"
                    } else if companion_installed {
                        " \u{2014} installed"
                    } else {
                        " \u{2014} not installed"
                    },
                    if self.shell_prefs.feed_provider.as_deref()
                        == Some(platform::DEFAULT_FEED_PACKAGE)
                    {
                        " (selected)"
                    } else {
                        ""
                    },
                    if self.feed_bound_package == platform::DEFAULT_FEED_PACKAGE
                        && self.feed_connected
                    {
                        " (connected)"
                    } else if self.feed_bound_package == platform::DEFAULT_FEED_PACKAGE {
                        " (binding\u{2026})"
                    } else {
                        ""
                    }
                ),
                cx,
                |this, _cx| {
                    this.shell_prefs.feed_provider =
                        Some(platform::DEFAULT_FEED_PACKAGE.to_string());
                    this.save_shell_prefs();
                    this.reset_feed_binding_state();
                    this.refresh_feed_providers();
                    if this.ensure_feed_bound() {
                        this.set_status("Feed provider: rustyfeed (connecting\u{2026})");
                    } else if let Some(error) = this.feed_last_error.clone() {
                        this.set_status(format!("Feed unavailable: {error}"));
                    } else {
                        this.set_status("Install rustyfeed from F-Droid to use the feed");
                    }
                },
            ));
            for provider in self.feed_providers.clone() {
                if provider.package == platform::DEFAULT_FEED_PACKAGE {
                    continue;
                }
                let package = provider.package.clone();
                let selected = self.shell_prefs.feed_provider.as_deref() == Some(package.as_str());
                let bound_here = self.feed_bound_package == package;
                col = col.child(self.menu_row_icon(
                    format!("set-feed-{}", provider.package),
                    "▤",
                    0x0369a1,
                    format!(
                        "{} ({}) \u{2014} installed{}{}",
                        provider.label,
                        provider.package,
                        if selected { " (selected)" } else { "" },
                        if bound_here && self.feed_connected {
                            " (connected)"
                        } else if bound_here {
                            " (binding\u{2026})"
                        } else {
                            ""
                        }
                    ),
                    cx,
                    move |this, _cx| {
                        this.shell_prefs.feed_provider = Some(package.clone());
                        this.save_shell_prefs();
                        this.reset_feed_binding_state();
                        if this.ensure_feed_bound() {
                            this.set_status(format!(
                                "Feed provider: {package} (connecting\u{2026})"
                            ));
                        } else if let Some(error) = this.feed_last_error.clone() {
                            this.set_status(format!("Feed unavailable: {error}"));
                        }
                    },
                ));
            }
        }
        if show_backup {
            if let Some(mode) = self.backup_pass_mode {
                let title = match mode {
                    BackupPassMode::Export => "Passphrase for encrypted export",
                    BackupPassMode::Import => "Passphrase for encrypted import",
                    BackupPassMode::AutoBackupNow => "Passphrase for auto-backup",
                };
                col = col.child(
                    div()
                        .id("backup-pass-panel")
                        .role(gpui::Role::Dialog)
                        .aria_label(title)
                        .mx_4()
                        .p_4()
                        .rounded_3xl()
                        .bg(rgba(0x1c1c22f5))
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(self.heading("backup-pass-title", title.into(), 2).text_lg())
                        .child(
                            self.label_node(
                                "backup-pass-note",
                                "AES-256-GCM, PBKDF2 600k. Never stored; without it the backup cannot be opened.".into(),
                            )
                            .text_xs()
                            .text_color(rgb(0xd0d0d0)),
                        )
                        .child(
                            div()
                                .id("backup-pass-input")
                                .role(gpui::Role::TextInput)
                                .aria_label("Backup passphrase")
                                .min_h(px(48.0))
                                .flex()
                                .items_center()
                                .px_4()
                                .py_3()
                                .rounded_full()
                                .bg(rgba(0xffffff2e))
                                .text_color(rgb(0xffffff))
                                .child(if self.passphrase_text.is_empty() {
                                    "Passphrase".to_string()
                                } else {
                                    format!("{}▏", "•".repeat(self.passphrase_text.chars().count()))
                                })
                                .on_click(cx.listener(|_this, _ev, _win, cx| {
                                    platform::show_keyboard();
                                    cx.notify();
                                })),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .gap_2()
                                .child(self.chip("backup-pass-confirm", "Continue".into(), cx, |this, _cx| {
                                    this.confirm_backup_passphrase();
                                }))
                                .child(self.chip("backup-pass-cancel", "Cancel".into(), cx, |this, _cx| {
                                    this.backup_pass_mode = None;
                                    this.passphrase_text.clear();
                                    platform::hide_keyboard();
                                })),
                        ),
                );
            }
            col = col.child(self.section_heading(
                "settings-backup",
                "↻",
                0x92400e,
                "Backup & system",
                2,
            ))
            .child(self.menu_row_icon(
                "set-export-zip".into(),
                "↑",
                0x92400e,
                "Export backup ZIP…".into(),
                cx,
                |this, _cx| {
                    this.export_backup(true);
                },
            ))
            .child(self.menu_row_icon(
                "set-export".into(),
                "↑",
                0x92400e,
                "Export backup JSON…".into(),
                cx,
                |this, _cx| {
                    this.export_backup(false);
                },
            ))
            .child(self.switch_row_icon(
                "set-export-private",
                "◐",
                0x92400e,
                "Include Private Space in export (warning: its package names will be in the file)",
                self.include_private_in_export,
                cx,
                |this, _cx| {
                    this.include_private_in_export = !this.include_private_in_export;
                    if this.include_private_in_export {
                        this.set_status(
                            "Private Space items will be included in the next export",
                        );
                    }
                },
            ))
            .child(self.menu_row_icon(
                "set-import-zip".into(),
                "↓",
                0x92400e,
                "Import backup ZIP…".into(),
                cx,
                |this, _cx| {
                    if let Err(e) = platform::import_backup_zip() {
                        this.set_status(format!("Import failed: {e}"));
                    }
                },
            ))
            .child(self.menu_row_icon(
                "set-import".into(),
                "↓",
                0x92400e,
                "Import backup JSON…".into(),
                cx,
                |this, _cx| {
                    if let Err(e) = platform::import_layout() {
                        this.set_status(format!("Import failed: {e}"));
                    }
                },
            ))
            .child(self.menu_row_icon(
                "set-export-encrypted".into(),
                "🔒",
                0x92400e,
                "Export encrypted backup (.rhb)…".into(),
                cx,
                |this, _cx| {
                    this.backup_pass_mode = Some(BackupPassMode::Export);
                    this.passphrase_text.clear();
                    platform::show_keyboard();
                },
            ))
            .child(self.menu_row_icon(
                "set-import-encrypted".into(),
                "🔓",
                0x92400e,
                "Import encrypted backup (.rhb)…".into(),
                cx,
                |this, _cx| {
                    this.backup_pass_mode = Some(BackupPassMode::Import);
                    this.passphrase_text.clear();
                    platform::show_keyboard();
                },
            ))
            .child(self.menu_row_icon(
                "set-auto-backup-folder".into(),
                "↻",
                0x92400e,
                {
                    let st = platform::auto_backup_status();
                    if st.configured && st.permission_held {
                        "Auto-backup folder: chosen (tap to change)".into()
                    } else if st.configured {
                        "Auto-backup folder: permission lost (tap to re-choose)".into()
                    } else {
                        "Choose auto-backup folder…".into()
                    }
                },
                cx,
                |this, _cx| match platform::choose_auto_backup_folder() {
                    Ok(()) => this.set_status("Choose a folder for encrypted auto-backups"),
                    Err(e) => this.set_status(format!("Folder picker failed: {e}")),
                },
            ))
            .child(self.menu_row_icon(
                "set-auto-backup-now".into(),
                "↑",
                0x92400e,
                "Write encrypted auto-backup now…".into(),
                cx,
                |this, _cx| {
                    this.backup_pass_mode = Some(BackupPassMode::AutoBackupNow);
                    this.passphrase_text.clear();
                    platform::show_keyboard();
                },
            ))
            .child(self.menu_row_icon(
                "set-wallpaper".into(),
                "★",
                0x92400e, "Wallpaper…".into(), cx, |_this, _cx| {
                platform::open_wallpaper_picker();
            }))
            .child(self.menu_row_icon(
                "set-default".into(),
                "⌂",
                0x92400e,
                if self.home_held {
                    "Default home app: rustyhome".into()
                } else {
                    "Set rustyhome as default home app…".into()
                },
                cx,
                |this, _cx| {
                    platform::request_home_role();
                    this.home_held = platform::is_home_role_held();
                },
            ))
            .child(self.menu_row_icon(
                "set-home-settings".into(),
                "⚙",
                0x92400e, "System home settings…".into(), cx, |_this, _cx| {
                platform::open_home_settings();
            }))
            .child(self.menu_row_icon(
                "set-reset".into(),
                "↻",
                0xb91c1c,
                if self.reset_armed {
                    "Tap again to confirm reset (layout and widgets are removed)".into()
                } else {
                    "Reset layout to defaults".into()
                },
                cx,
                |this, _cx| {
                    if !this.reset_armed {
                        this.reset_armed = true;
                        this.set_status("Tap reset again to confirm");
                        return;
                    }
                    this.reset_armed = false;
                    this.close_widget_editor();
                    for w in &this.layout.widgets {
                        platform::delete_widget(w.app_widget_id);
                    }
                    // Reset supersedes any import undo/rebind state.
                    this.dismiss_undo();
                    this.pending_rebind.clear();
                    this.rebind_in_flight = None;
                    this.rebind_prompt_open = false;
                    this.persist_rebind_queue();
                    this.import_report = None;
                    this.layout = seed_layout(&this.apps);
                    this.widget_visibility.clear();
                    this.widget_errors.clear();
                    this.page = 0;
                    this.after_layout_change();
                    this.set_status("Layout reset");
                },
            ))
            .child(
                self.label_node(
                    "settings-privacy",
                    "Privacy: no tracking, no reporting, no ads, no internet permission, no log scraping. Badges and launch-frequency ranking are opt-in and on-device only; frequency counts are never exported. Private Space items are excluded from export unless you opt in above. Layout, aliases and icon cache stay on this device."
                        .into(),
                )
                .text_xs()
                .text_color(rgb(0xd0d0d0)),
            )
            ;
        }
        if show_agent {
            col = self.render_agent_settings(col, cx);
        }
        if show_backup {
            if self.undo_available {
                col = col
                    .child(self.menu_row_icon(
                        "set-undo-import".into(),
                        "←",
                        0x92400e,
                        "Undo last import".into(),
                        cx,
                        |this, _cx| {
                            this.undo_import();
                        },
                    ))
                    .child(self.menu_row_icon(
                        "set-dismiss-undo".into(),
                        "✕",
                        0x92400e,
                        "Dismiss import undo".into(),
                        cx,
                        |this, _cx| {
                            this.dismiss_undo();
                        },
                    ));
            }
            if !self.pending_rebind.is_empty() {
                col = col.child(self.menu_row_icon(
                    "set-rebind".into(),
                    "+",
                    0xea580c,
                    format!(
                        "Restore {} widget(s) from import…",
                        self.pending_rebind.len()
                    ),
                    cx,
                    |this, _cx| {
                        this.screen = Screen::Home;
                        this.rebind_prompt_open = true;
                    },
                ));
            }
            if let Some(report) = &self.import_report {
                col = col.child(
                    self.label_node("settings-import-report", format!("Last import: {report}"))
                        .text_xs()
                        .text_color(rgb(0xd0d0d0)),
                );
            }
        }
        let managed = self.managed_profiles();
        if show_profiles && !managed.is_empty() {
            col =
                col.child(self.section_heading("settings-profiles", "◐", 0x334155, "Profiles", 2));
            for (profile, paused, label) in managed.iter().cloned() {
                col = col.child(self.switch_row_icon(
                    &format!("set-profile-{}", profile.0),
                    "◐",
                    0x334155,
                    &label,
                    !paused,
                    cx,
                    move |this, _cx| {
                        this.toggle_profile_paused(profile, paused);
                    },
                ));
            }
        }
        if !self.query.is_empty() && !any_section {
            col = col
                .child(
                    self.label_node(
                        "settings-no-match",
                        format!("No settings match \u{201c}{}\u{201d}", self.query),
                    )
                    .py_8()
                    .text_center()
                    .text_color(rgb(0xd8d8d8)),
                )
                .child(self.chip(
                    "settings-clear-filter",
                    "Clear filter".into(),
                    cx,
                    |this, _cx| {
                        this.query.clear();
                    },
                ));
        }
        if show_diagnostics {
            col = col.child(self.menu_row_icon(
                "set-diagnostics".into(),
                "≡",
                0x475569,
                "Diagnostics".into(),
                cx,
                |this, _cx| {
                    this.screen = Screen::Diagnostics;
                    this.settings_scroll.set_offset(point(px(0.0), px(0.0)));
                },
            ));
        }
        col = col
            .child(self.chip("settings-close", "Back".into(), cx, |this, _cx| {
                this.screen = Screen::Home;
                this.reset_armed = false;
            }))
            .child(div().h(px(8.0)));
        self.scrollable(col, "Settings".into(), self.settings_scroll.clone(), cx)
    }

    /// Diagnostics sub-screen: everything debug-shaped that used
    /// to clutter main Settings (summary line, touch/wallpaper/
    /// widget diagnostics ring, copy/share/clear) lives here,
    /// opened from the single "Diagnostics" row in Settings.
    /// Back (button or gesture) returns to Settings. Local only:
    /// copy/share are user-initiated, nothing is sent anywhere.
    fn render_diagnostics(&self, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let summary = format!(
            "{} apps · load {}ms · first frame {}ms · frame p95 {:.1}ms · PSS {}MiB · home role: {} · pages {} · font scale {:.2} · accessibility {} · aliases {} · frequency {} · low-end {} · quick pins {} · quick gesture {}",
            self.apps.len(),
            self.load_ms,
            self.first_frame_ms.unwrap_or(0),
            self.frame_p95_ms,
            platform::pss_kb() / 1024,
            if self.home_held { "held" } else { "not held" },
            self.layout.pages.len(),
            self.font_scale,
            if self.accessibility_enabled {
                "on"
            } else {
                "off"
            },
            self.aliases.total_aliases(),
            if self.frequency.is_enabled() {
                "on"
            } else {
                "off"
            },
            if self.shell_prefs.low_end { "on" } else { "off" },
            self.shell_prefs.quick_pins.len(),
            self.shell_prefs.quick_gesture.label(),
        );
        let mut col = div()
            .id("diagnostics-scroll")
            .flex()
            .flex_col()
            .gap_2()
            .px_4()
            .pb_4()
            .overflow_y_scroll()
            .flex_1()
            .min_h(px(0.0))
            .child(self.heading("diagnostics-title", "Diagnostics".into(), 1).text_lg())
            .child(
                self.label_node(
                    "diagnostics-note",
                    "Local only, for bug reports. Nothing here leaves the device unless you copy or share it.".into(),
                )
                .text_xs()
                .text_color(rgb(0xd0d0d0)),
            )
            .child(
                self.label_node("diagnostics-summary", summary)
                    .text_xs()
                    .text_color(rgb(0xd8d8d8)),
            )
            .child(self.section_heading(
                "diagnostics-touch",
                "≡",
                0x475569,
                "Touch, wallpaper & widget diagnostics",
                2,
            ));
        for (i, line) in self.diagnostics_lines().iter().enumerate() {
            col = col.child(
                self.label_node(&format!("diagnostics-line-{i}"), line.clone())
                    .text_xs()
                    .text_color(rgb(0xd8d8d8)),
            );
        }
        col = col
            .child(self.chip_aria(
                "diagnostics-copy",
                "Copy diagnostics".into(),
                "Copy full diagnostics text to clipboard".into(),
                cx,
                |this, _cx| {
                    let text = this.diagnostics_lines().join("\n");
                    match platform::copy_diagnostics(&text) {
                        Ok(()) => this.set_status("Diagnostics copied"),
                        Err(e) => this.set_status(format!("Copy diagnostics failed: {e}")),
                    }
                },
            ))
            .child(self.chip_aria(
                "diagnostics-share",
                "Share diagnostics…".into(),
                "Share full diagnostics text via the system chooser".into(),
                cx,
                |this, _cx| {
                    let text = this.diagnostics_lines().join("\n");
                    match platform::share_diagnostics(&text) {
                        Ok(()) => this.set_status("Choose where to send diagnostics"),
                        Err(e) => this.set_status(format!("Share diagnostics failed: {e}")),
                    }
                },
            ))
            .child(self.chip_aria(
                "diagnostics-clear",
                "Clear diagnostics".into(),
                "Clear touch diagnostics".into(),
                cx,
                |this, _cx| {
                    this.diag.clear();
                    this.tap_downs = 0;
                    this.momentum_ignored = 0;
                },
            ))
            .child(
                self.chip("diagnostics-back", "Back".into(), cx, |this, _cx| {
                    this.screen = Screen::Settings;
                }),
            )
            .child(div().h(px(8.0)));
        self.scrollable(col, "Diagnostics".into(), self.settings_scroll.clone(), cx)
    }

    /// Settings "Agent access": what the local agent interface is,
    /// standing grants with per-capability revoke, one-step undo,
    /// agent cards with remove, and the recent audit trail.
    fn render_agent_settings(
        &self,
        mut col: gpui::Stateful<Div>,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        col = col
            .child(self.section_heading(
                "settings-agent",
                "✦",
                0x4f46e5,
                "Agent access",
                2,
            ))
            .child(
                self.label_node(
                    "settings-agent-note",
                    "Apps on this device can ask rustyhome to change your home screen through a local agent interface. It is local-only: rustyhome has no internet permission and nothing leaves the device. Every request needs your approval unless you always allow that capability for that app. Requests are recorded in the audit list below, and the last change can be undone.".into(),
                )
                .text_xs()
                .text_color(rgb(0xd0d0d0)),
            );
        if let Some(pending) = &self.agent_pending {
            col = col.child(
                self.label_node(
                    "settings-agent-pending",
                    format!(
                        "Waiting for your decision: {} wants {} ({}).",
                        pending.caller,
                        agent_capability_label(&pending.capability),
                        agent_request_method(&pending.request)
                    ),
                )
                .text_xs()
                .text_color(rgb(0xffd479)),
            );
        }
        let grant_rows = agent_grant_rows(&self.agent_grants);
        if grant_rows.is_empty() {
            col = col.child(
                self.label_node(
                    "settings-agent-grants-empty",
                    "No app has standing agent access.".into(),
                )
                .text_xs()
                .text_color(rgb(0xd0d0d0)),
            );
        }
        for (caller, capabilities) in &grant_rows {
            col = col.child(
                self.label_node(&format!("settings-agent-grant-{caller}"), caller.clone())
                    .text_sm(),
            );
            for capability in capabilities {
                let label = agent_capability_label(capability);
                let revoke_caller = caller.clone();
                let revoke_capability = *capability;
                col = col.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(
                            self.label_node(
                                &format!("settings-agent-cap-{caller}-{label}"),
                                label.clone(),
                            )
                            .flex_1()
                            .text_xs()
                            .text_color(rgb(0xd8d8d8)),
                        )
                        .child(self.chip_aria(
                            &format!("settings-agent-revoke-{caller}-{label}"),
                            "Revoke".into(),
                            format!("Revoke {label} for {caller}"),
                            cx,
                            move |this, _cx| {
                                agent_grants_revoke(
                                    &mut this.agent_grants,
                                    &revoke_caller,
                                    &revoke_capability,
                                );
                                this.save_agent_grants();
                                this.set_status(format!(
                                    "Agent access revoked for {revoke_caller}"
                                ));
                            },
                        )),
                );
            }
        }
        if let Some(last) = &self.agent_last_action {
            col = col.child(
                self.label_node("settings-agent-last", format!("Last agent change: {last}"))
                    .text_xs()
                    .text_color(rgb(0xd0d0d0)),
            );
        }
        if let Some(undo) = &self.agent_undo {
            col = col.child(self.menu_row(
                "settings-agent-undo".into(),
                format!("Undo last agent change ({})", undo.description),
                cx,
                |this, _cx| {
                    this.undo_agent_change();
                },
            ));
        } else {
            col = col.child(
                self.label_node(
                    "settings-agent-undo-none",
                    "No agent change to undo.".into(),
                )
                .text_xs()
                .text_color(rgb(0xd0d0d0)),
            );
        }
        let cards = agent_card_views(&self.agent_cards);
        col = col.child(
            self.label_node(
                "settings-agent-cards",
                format!("Agent cards ({})", cards.len()),
            )
            .text_sm(),
        );
        for (ci, card) in cards.iter().enumerate() {
            let remove_id = card.id.clone();
            let remove_title = card.title.clone();
            col = col.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        self.label_node(
                            &format!("settings-agent-card-{ci}"),
                            format!("{} · via {}", card.title, card.owner),
                        )
                        .flex_1()
                        .text_xs()
                        .text_color(rgb(0xd8d8d8)),
                    )
                    .child(self.chip_aria(
                        &format!("settings-agent-card-remove-{ci}"),
                        "Remove".into(),
                        format!("Remove card {remove_title}"),
                        cx,
                        move |this, _cx| {
                            this.remove_agent_card(&remove_id);
                        },
                    )),
            );
        }
        col = col.child(
            self.label_node("settings-agent-audit", "Recent agent requests".into())
                .text_sm(),
        );
        let audit_lines = agent_audit_lines(&self.agent_audit, 10);
        if audit_lines.is_empty() {
            col = col.child(
                self.label_node(
                    "settings-agent-audit-empty",
                    "No agent requests yet.".into(),
                )
                .text_xs()
                .text_color(rgb(0xd0d0d0)),
            );
        }
        for (i, line) in audit_lines.iter().enumerate() {
            col = col.child(
                self.label_node(&format!("settings-agent-audit-{i}"), line.clone())
                    .text_xs()
                    .text_color(rgb(0xd8d8d8)),
            );
        }
        col
    }

    fn render_widgets(&self, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let providers: Vec<&platform::WidgetProvider> = self
            .widget_providers
            .iter()
            .filter(|provider| filter_matches(&self.query, &[&provider.label, &provider.package]))
            .collect();
        let mut col = div()
            .id("widgets-scroll")
            .flex()
            .flex_col()
            .gap_2()
            .px_4()
            .pb_4()
            .overflow_y_scroll()
            .flex_1()
            .min_h(px(0.0))
            .child(
                self.heading("widgets-title", "Add widget".into(), 1)
                    .text_lg(),
            )
            .child(self.filter_field("widgets-search", "Search widgets", cx))
            .child(
                self.label_node(
                    "widgets-note",
                    format!(
                        "{} widget(s) · Widgets run in their own app; rustyhome only hosts them.",
                        providers.len()
                    ),
                )
                .text_xs()
                .text_color(rgb(0xd0d0d0)),
            );
        if self.widget_providers_loading && self.widget_providers.is_empty() {
            col = col.child(
                self.label_node("widgets-loading", "Loading widgets…".into())
                    .py_8()
                    .text_center()
                    .text_color(rgb(0xd8d8d8)),
            );
        } else if self.widget_providers.is_empty() {
            col = col.child(
                self.label_node("widgets-empty", "No widget providers found".into())
                    .py_8()
                    .text_center()
                    .text_color(rgb(0xd8d8d8)),
            );
        } else if providers.is_empty() {
            col = col
                .child(
                    self.label_node(
                        "widgets-no-match",
                        format!("No widgets match \u{201c}{}\u{201d}", self.query),
                    )
                    .py_8()
                    .text_center()
                    .text_color(rgb(0xd8d8d8)),
                )
                .child(self.chip(
                    "widgets-clear-filter",
                    "Clear filter".into(),
                    cx,
                    |this, _cx| {
                        this.query.clear();
                    },
                ));
        }
        // Render cap: painting hundreds of rows (each with an
        // image) is what made the page crawl; search narrows.
        let total_providers = providers.len();
        for provider in providers.into_iter().take(60) {
            let (span_cols, span_rows) = Self::widget_span(provider, self.layout.grid);
            let label = format!(
                "{} · {}×{} · {}",
                provider.label, span_cols, span_rows, provider.package
            );
            let key = provider.key.clone();
            let icon = self.provider_icons.get(&provider.key).cloned();
            let mut row = div()
                .id(ElementId::Name(format!("widget-provider-{key}").into()))
                .role(gpui::Role::Button)
                .aria_label(label.clone())
                .flex()
                .flex_row()
                .items_center()
                .gap_3()
                .min_h(px(48.0))
                .w_full()
                .px_4()
                .py_3()
                .rounded_lg()
                .bg(rgba(0xffffff14))
                .text_color(rgb(0xffffff));
            match icon {
                Some(icon) => row = row.child(img(icon).size(px(40.0))),
                None => {
                    row = row.child(self.fallback_tile_el(&provider.label, &provider.package, 40.0))
                }
            }
            row = row.child(div().flex_1().truncate().child(label));
            col = col.child(row.on_click(cx.listener(move |this, _ev, _win, cx| {
                let Some(provider) = this.widget_providers.iter().find(|p| p.key == key).cloned()
                else {
                    return;
                };
                match platform::start_widget_bind(&key) {
                    Ok(id) => {
                        this.pending_widget = Some((id, provider));
                        this.set_status("Setting up widget…");
                    }
                    Err(e) => this.set_status(format!("Widget bind failed: {e}")),
                }
                cx.notify();
            })));
        }
        let mut col = col;
        if total_providers > 60 {
            col = col.child(
                self.label_node(
                    "widgets-more",
                    format!("Showing first 60 of {total_providers} — search to narrow"),
                )
                .text_xs()
                .text_color(rgb(0xd0d0d0)),
            );
        }
        let col = col.child(self.chip("widgets-close", "Back".into(), cx, |this, _cx| {
            this.query.clear();
            this.search_focused = false;
            platform::hide_keyboard();
            this.screen = Screen::Settings;
        }));
        self.scrollable(col, "Add widget".into(), self.widgets_scroll.clone(), cx)
    }

    fn render_override_picker(&self, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let app_label = self
            .override_app
            .as_ref()
            .map(|a| self.label_of(a))
            .unwrap_or_default();
        let query = self.query.clone();
        let mut col = div()
            .id("override-scroll")
            .flex()
            .flex_col()
            .gap_2()
            .px_4()
            .pb_4()
            .overflow_y_scroll()
            .flex_1()
            .min_h(px(0.0))
            .child(
                self.heading("override-title", format!("Icon for {app_label}"), 1)
                    .text_lg(),
            )
            .child(self.filter_field("override-search", "Filter icons", cx))
            .child(self.menu_row(
                "override-clear".into(),
                "Use pack default".into(),
                cx,
                |this, _cx| {
                    if let Some(app) = this.override_app.take() {
                        this.settings.icon_overrides.remove(&app);
                        this.refresh_icons();
                        this.save();
                    }
                    this.screen = Screen::Home;
                    this.query.clear();
                    platform::hide_keyboard();
                },
            ));
        let mut shown = 0usize;
        for name in &self.override_drawables {
            if shown >= 200 {
                break;
            }
            if !filter_matches(&query, &[name]) {
                continue;
            }
            shown += 1;
            let drawable = name.clone();
            col = col.child(self.menu_row(
                format!("override-{drawable}"),
                drawable.clone(),
                cx,
                move |this, _cx| {
                    if let Some(app) = this.override_app.take() {
                        this.settings.icon_overrides.insert(app, drawable.clone());
                        this.refresh_icons();
                        this.save();
                        this.set_status("Icon override set");
                    }
                    this.screen = Screen::Home;
                    this.query.clear();
                    platform::hide_keyboard();
                },
            ));
        }
        if shown == 0 && !self.query.is_empty() {
            col = col.child(
                self.label_node(
                    "override-no-match",
                    format!("No icons match \u{201c}{}\u{201d}", self.query),
                )
                .py_8()
                .text_center()
                .text_color(rgb(0xd8d8d8)),
            );
        }
        let col = col.child(self.chip("override-close", "Back".into(), cx, |this, _cx| {
            this.screen = Screen::Settings;
            this.query.clear();
            this.search_focused = false;
            platform::hide_keyboard();
        }));
        self.scrollable(col, "Icon picker".into(), self.override_scroll.clone(), cx)
    }

    /// Widget context menu: small popup anchored to the widget
    /// rect (centred when the widget spans most of the screen).
    /// All resize/move/refresh/repair/remove actions are kept;
    /// the long list scrolls inside the popup.
    fn render_widget_menu(&self, id: i32, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let widget = self.layout.widget(id).cloned();
        let title = widget
            .as_ref()
            .map(|w| format!("Widget · {}", w.provider_package))
            .unwrap_or_else(|| "Widget".into());
        let anchor = widget.as_ref().map(|w| self.widget_rect(w));
        // Title, summary, editor, two headings, size/move rows,
        // refresh, repair, remove, Close.
        let placement = self.popup_placement_for(anchor, 18.0 * 52.0 + 24.0);
        let mut panel = self
            .popup_panel("widget-menu", placement, cx)
            .child(self.heading("widget-menu-title", title, 1).text_lg());
        if let Some(w) = widget {
            let (sc, sr, page, col, row) = (w.span_cols, w.span_rows, w.page, w.col, w.row);
            let grid = self.layout.grid;
            panel = panel.child(
                self.label_node(
                    "widget-menu-summary",
                    format!(
                        "Size {sc} by {sr} cells · page {} · column {} · row {}",
                        page + 1,
                        col + 1,
                        row + 1
                    ),
                )
                .text_xs()
                .text_color(rgb(0xd0d0d0)),
            );
            // Boundary actions stay visible but explain themselves
            // instead of silently doing nothing; successes report
            // the new size/position (also the TalkBack feedback,
            // since the panel stays open while adjusting).
            type WidgetAction = Box<dyn Fn(&mut Home)>;
            let resize = |label: String, cols: u8, rows: u8, blocked: Option<&'static str>| {
                let action: WidgetAction = Box::new(move |this: &mut Self| {
                    if let Some(why) = blocked {
                        this.set_status(why);
                        return;
                    }
                    match this.layout.resize_widget(id, cols, rows) {
                        Ok(()) => {
                            this.after_layout_change();
                            this.set_status(format!("Widget size {cols} by {rows}"));
                        }
                        Err(e) => this.set_status(format!("Resize failed: {e}")),
                    }
                });
                (label, action)
            };
            let move_to =
                |label: String, target: (usize, u8, u8), blocked: Option<&'static str>| {
                    let action: WidgetAction = Box::new(move |this: &mut Self| {
                        if let Some(why) = blocked {
                            this.set_status(why);
                            return;
                        }
                        match this.layout.move_widget(id, target.0, target.1, target.2) {
                            Ok(()) => {
                                this.page = target.0;
                                this.after_layout_change();
                                this.set_status(format!(
                                    "Widget moved to page {}, column {}, row {}",
                                    target.0 + 1,
                                    target.1 + 1,
                                    target.2 + 1
                                ));
                            }
                            Err(e) => this.set_status(format!("Move failed: {e}")),
                        }
                    });
                    (label, action)
                };
            panel = panel.child(self.popup_row(
                "w-editor".into(),
                "Resize / move by dragging…".into(),
                cx,
                move |this, _cx| {
                    this.open_widget_editor(id);
                },
            ));
            panel = panel.child(self.heading("widget-menu-size", "Size".into(), 2));
            let size_actions = vec![
                resize(
                    format!("Wider (now {sc} columns)"),
                    sc + 1,
                    sr,
                    (col + sc >= grid.cols).then_some("Already at the right edge"),
                ),
                resize(
                    format!("Narrower (now {sc} columns)"),
                    sc.saturating_sub(1).max(1),
                    sr,
                    (sc <= 1).then_some("Already 1 column wide"),
                ),
                resize(
                    format!("Taller (now {sr} rows)"),
                    sc,
                    sr + 1,
                    (row + sr >= grid.rows).then_some("Already at the bottom edge"),
                ),
                resize(
                    format!("Shorter (now {sr} rows)"),
                    sc,
                    sr.saturating_sub(1).max(1),
                    (sr <= 1).then_some("Already 1 row tall"),
                ),
            ];
            for (i, (label, action)) in size_actions.into_iter().enumerate() {
                panel = panel.child(self.popup_row(
                    format!("w-size-{i}"),
                    label,
                    cx,
                    move |this, _cx| {
                        action(this);
                    },
                ));
            }
            panel = panel.child(self.heading("widget-menu-move", "Move".into(), 2));
            let mut move_actions = vec![
                move_to(
                    "Move left".into(),
                    (page, col.saturating_sub(1), row),
                    (col == 0).then_some("Already at the left edge"),
                ),
                move_to(
                    "Move right".into(),
                    (page, col + 1, row),
                    (col + sc >= grid.cols).then_some("Already at the right edge"),
                ),
                move_to(
                    "Move up".into(),
                    (page, col, row.saturating_sub(1)),
                    (row == 0).then_some("Already at the top edge"),
                ),
                move_to(
                    "Move down".into(),
                    (page, col, row + 1),
                    (row + sr >= grid.rows).then_some("Already at the bottom edge"),
                ),
            ];
            if page > 0 {
                if let Some((c, r)) = self.layout.first_free_rect(page - 1, sc, sr) {
                    move_actions.push(move_to(
                        "Move to previous page".into(),
                        (page - 1, c, r),
                        None,
                    ));
                } else {
                    move_actions.push(move_to(
                        "Move to previous page".into(),
                        (page, col, row),
                        Some("Previous page has no room"),
                    ));
                }
            }
            // Create a new page inside the action, not during render.
            let next_action: WidgetAction = Box::new(move |this: &mut Self| {
                let target = if page + 1 < this.layout.pages.len() {
                    page + 1
                } else {
                    this.layout.add_page()
                };
                match this.layout.first_free_rect(target, sc, sr) {
                    Some((c, r)) => match this.layout.move_widget(id, target, c, r) {
                        Ok(()) => {
                            this.page = target;
                            this.after_layout_change();
                            this.set_status(format!("Widget moved to page {}", target + 1));
                        }
                        Err(e) => this.set_status(format!("Move failed: {e}")),
                    },
                    None => this.set_status("Next page has no room"),
                }
            });
            move_actions.push(("Move to next page".into(), next_action));
            for (i, (label, action)) in move_actions.into_iter().enumerate() {
                panel = panel.child(self.popup_row(
                    format!("w-move-{i}"),
                    label,
                    cx,
                    move |this, _cx| {
                        action(this);
                    },
                ));
            }
            panel = panel.child(self.popup_row(
                "w-refresh".into(),
                "Refresh widget".into(),
                cx,
                move |this, _cx| {
                    platform::refresh_widget(id);
                    // Placeholder back until the refreshed native
                    // view verifies visible again.
                    this.widget_visibility.on_unloaded(id, "awaiting_views");
                    this.widget_errors.remove(&id);
                    this.widget_menu = None;
                    this.set_status("Refreshing widget…");
                },
            ));
            panel = panel.child(self.popup_row(
                "w-repair".into(),
                "Repair / rebind widget".into(),
                cx,
                move |this, _cx| {
                    this.start_widget_repair(id);
                },
            ));
            panel = panel.child(self.popup_row(
                "w-remove".into(),
                "Remove widget".into(),
                cx,
                move |this, _cx| {
                    this.layout.remove_widget(id);
                    this.widget_visibility.on_unloaded(id, "removed");
                    this.widget_errors.remove(&id);
                    platform::delete_widget(id);
                    this.widget_menu = None;
                    this.after_layout_change();
                    this.set_status("Widget removed");
                },
            ));
        }
        let panel = panel.child(self.chip_aria(
            "widget-menu-close",
            "Close".into(),
            "Close widget options".into(),
            cx,
            |this, _cx| {
                this.widget_menu = None;
            },
        ));
        // Scrollable Menu: many rows overflow the popup cap.
        self.scrollable_as(
            panel,
            "Widget options".into(),
            self.menu_scroll.clone(),
            gpui::Role::Menu,
            cx,
        )
    }

    fn render_alias_editor(&self, app: &AppId, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let label = self.label_of(app);
        let panel = div()
            .id("alias-panel")
            .role(gpui::Role::Dialog)
            .aria_label(format!("Search aliases for {label}"))
            .mx_4()
            .mb_4()
            .p_4()
            .rounded_3xl()
            .bg(rgba(0x1c1c22f5))
            .flex()
            .flex_col()
            .gap_2()
            .child(
                self.heading(
                    "alias-title",
                    format!("Search aliases for {label}"),
                    1,
                )
                .text_lg(),
            )
            .child(
                self.label_node(
                    "alias-note",
                    "Comma-separated names that find this app in search. Stored on this device and included in backup export."
                        .into(),
                )
                .text_xs()
                .text_color(rgb(0xd0d0d0)),
            )
            .child(
                div()
                    .id("alias-input")
                    .role(gpui::Role::TextInput)
                    .aria_label(format!("Search aliases for {label}"))
                    .aria_value(self.alias_text.clone())
                    .aria_placeholder("e.g. mail, inbox")
                    .min_h(px(48.0))
                    .flex()
                    .items_center()
                    .px_4()
                    .py_3()
                    .rounded_full()
                    .bg(rgba(0xffffff2e))
                    .text_color(rgb(0xffffff))
                    .child(if self.alias_text.is_empty() {
                        "e.g. mail, inbox".to_string()
                    } else {
                        format!("{}▏", self.alias_text)
                    })
                    .on_click(cx.listener(|_this, _ev, _win, cx| {
                        platform::show_keyboard();
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .child(self.chip("alias-save", "Save aliases".into(), cx, |this, _cx| {
                        this.save_alias_edit();
                    }))
                    .child(self.chip("alias-clear", "Clear aliases".into(), cx, |this, _cx| {
                        this.alias_text.clear();
                        this.save_alias_edit();
                    }))
                    .child(self.chip("alias-cancel", "Cancel".into(), cx, |this, _cx| {
                        this.alias_edit = None;
                        this.alias_text.clear();
                        platform::hide_keyboard();
                    })),
            );
        div()
            .id("alias-wrap")
            .flex()
            .flex_col()
            .on_click(cx.listener(|_this, _ev, _win, cx| {
                cx.stop_propagation();
            }))
            .child(panel)
    }

    fn render_rebind_prompt(&self, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let Some(spec) = self.pending_rebind.first() else {
            return div().id("rebind-empty");
        };
        let remaining = self.pending_rebind.len();
        let panel = div()
            .id("rebind-panel")
            .role(gpui::Role::Dialog)
            .aria_label("Restore widget?")
            .mx_4()
            .mb_4()
            .p_4()
            .rounded_3xl()
            .bg(rgba(0x1c1c22f5))
            .flex()
            .flex_col()
            .gap_2()
            .child(
                self.heading("rebind-title", "Restore widget?".into(), 1)
                    .text_lg(),
            )
            .child(
                self.label_node(
                    "rebind-detail",
                    format!(
                        "{} · page {} · column {} · row {} · {} by {} cells · {remaining} widget(s) remaining. Restoring may ask for system confirmation.",
                        if self.profile_is_locked(spec.profile) {
                            "Widget in a locked profile"
                        } else {
                            &spec.provider_package
                        },
                        spec.page + 1,
                        spec.col + 1,
                        spec.row + 1,
                        spec.span_cols,
                        spec.span_rows
                    ),
                )
                .text_xs()
                .text_color(rgb(0xd0d0d0)),
            )
            .child(self.menu_row(
                "rebind-restore".into(),
                "Restore this widget".into(),
                cx,
                |this, _cx| {
                    this.start_next_rebind();
                },
            ))
            .child(self.menu_row(
                "rebind-skip".into(),
                "Skip this widget".into(),
                cx,
                |this, _cx| {
                    if !this.pending_rebind.is_empty() {
                        let skipped = this.pending_rebind.remove(0);
                        this.persist_rebind_queue();
                        this.set_status(format!(
                            "Widget restore skipped: {}",
                            skipped.provider_package
                        ));
                    }
                    this.rebind_prompt_open = !this.pending_rebind.is_empty();
                },
            ))
            .child(self.menu_row(
                "rebind-skip-all".into(),
                "Skip all remaining widgets".into(),
                cx,
                |this, _cx| {
                    this.pending_rebind.clear();
                    this.rebind_prompt_open = false;
                    this.persist_rebind_queue();
                    this.set_status("Widget restore skipped");
                },
            ))
            .child(self.chip("rebind-later", "Later".into(), cx, |this, _cx| {
                this.rebind_prompt_open = false;
            }));
        div()
            .id("rebind-wrap")
            .flex()
            .flex_col()
            .on_click(cx.listener(|_this, _ev, _win, cx| {
                cx.stop_propagation();
            }))
            .child(panel)
    }

    fn render_pin_prompt(&self, kind: &str, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let info = platform::pin_info();
        let mut parts = info.split('\t');
        let first = parts.next().unwrap_or("").to_string();
        let second = parts.next().unwrap_or("").to_string();
        let third = parts.next().unwrap_or("").to_string();
        let (title, detail) = if kind == "widget" {
            ("Add widget to home?".to_string(), second.clone())
        } else {
            ("Add shortcut to home?".to_string(), third.clone())
        };
        let kind_owned = kind.to_string();
        let panel = div()
            .id("pin-panel")
            .role(gpui::Role::Dialog)
            .aria_label(title.clone())
            .mx_4()
            .mb_4()
            .p_4()
            .rounded_3xl()
            .bg(rgba(0x1c1c22f5))
            .flex()
            .flex_col()
            .gap_2()
            .child(self.heading("pin-title", title, 1).text_lg())
            .child(
                self.label_node("pin-detail", format!("{detail} · {first}"))
                    .text_sm()
                    .text_color(rgb(0xd8d8d8)),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .child(self.chip("pin-accept", "Add".into(), cx, move |this, _cx| {
                        if kind_owned == "widget" {
                            // Bind first; acceptPin completes in
                            // on_widget_ready with the bound id.
                            let info = platform::pin_info();
                            let provider_key = info.split('\t').next().unwrap_or("").to_string();
                            if this.widget_providers.is_empty() {
                                this.load_widget_providers();
                            }
                            let provider = this
                                .widget_providers
                                .iter()
                                .find(|p| p.key == provider_key)
                                .cloned();
                            match provider {
                                Some(provider) => {
                                    match platform::start_widget_bind(&provider_key) {
                                        Ok(id) => {
                                            this.pending_widget = Some((id, provider));
                                            this.pending_pin_widget = true;
                                            this.pin_prompt = None;
                                        }
                                        Err(e) => {
                                            this.set_status(format!("Widget bind failed: {e}"))
                                        }
                                    }
                                }
                                None => this.set_status("Widget provider not found"),
                            }
                        } else {
                            let info = platform::pin_info();
                            let mut p = info.split('\t');
                            let pkg = p.next().unwrap_or("").to_string();
                            let sid = p.next().unwrap_or("").to_string();
                            let label = p.next().unwrap_or("Shortcut").to_string();
                            let app = this
                                .apps
                                .keys()
                                .find(|a| a.package == pkg && a.profile == ProfileId::PERSONAL)
                                .cloned()
                                .or_else(|| this.apps.keys().find(|a| a.package == pkg).cloned());
                            match app {
                                Some(app) => {
                                    let placement = Placement::Shortcut(ShortcutPlacement {
                                        app,
                                        shortcut_id: sid,
                                        label,
                                    });
                                    let page = this.page;
                                    if let Some((col, row)) = this.layout.first_free_cell(page) {
                                        let _ = this
                                            .layout
                                            .place(Loc::Home { page, col, row }, placement);
                                    }
                                    match platform::accept_pin(0) {
                                        Ok(()) => {
                                            this.after_layout_change();
                                            this.set_status("Shortcut added to home");
                                        }
                                        Err(e) => this.set_status(format!("Pin failed: {e}")),
                                    }
                                }
                                None => this.set_status("Shortcut app not found"),
                            }
                            this.pin_prompt = None;
                        }
                    }))
                    .child(self.chip("pin-decline", "Cancel".into(), cx, |this, _cx| {
                        platform::decline_pin();
                        this.pin_prompt = None;
                    })),
            );
        div()
            .id("pin-wrap")
            .flex()
            .flex_col()
            .on_click(cx.listener(|_this, _ev, _win, cx| {
                cx.stop_propagation();
            }))
            .child(panel)
    }

    fn refresh_icons(&mut self) {
        // Shape/themed changed: re-rasterize through the bridge and
        // refill caches. Synchronous batch; acceptable on a settings
        // tap, never on the frame path.
        self.icons.clear();
        let shape = self.settings.icon_shape.as_str().to_string();
        let themed = self.settings.themed_icons;
        let apps: Vec<(AppId, AppInfo)> = self
            .apps
            .iter()
            .map(|(a, i)| (a.clone(), i.clone()))
            .collect();
        let pack = self.settings.icon_pack.clone().unwrap_or_default();
        for (app, info) in apps {
            if is_synthetic(&app) {
                continue;
            }
            let over = self
                .settings
                .icon_overrides
                .get(&app)
                .cloned()
                .unwrap_or_default();
            let png = platform::icon_png(
                &info.key,
                &app.component(),
                144,
                &shape,
                themed,
                &pack,
                &over,
            );
            if png.is_empty() {
                continue;
            }
            let key = icon_key(&app, &info, &self.settings);
            if let Some(disk) = &self.disk_cache {
                let _ = disk.put(&key, &png);
            }
            self.mem_cache.insert(key, png.clone(), false);
            if let Some(icon) = decode_icon(&png) {
                self.icons.insert(app, icon);
            }
        }
        self.pin_home_icons();
    }
}

impl Home {
    fn render_folder_overlay(&self, id: FolderId, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let folder = self.layout.folders.get(&id);
        let name = folder.map(|f| f.name.clone()).unwrap_or_default();
        // Locked-profile items are not shown (placement kept in
        // the layout for unlock, absent from the folder view).
        let items: Vec<AppId> = folder
            .map(|f| {
                f.items
                    .iter()
                    .filter(|app| !self.profile_is_locked(app.profile))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let cols = self.layout.grid.cols.max(4);
        let cw = (self.viewport.0 - 64.0) / cols as f32;
        let renaming = self.rename_folder == Some(id);
        // Large folders get the shared filter field; small ones
        // stay a plain grid (no chrome for a handful of apps).
        let show_filter = items.len() > 12;
        let items: Vec<AppId> = if show_filter {
            items
                .into_iter()
                .filter(|app| filter_matches(&self.query, &[&self.label_of(app), &app.package]))
                .collect()
        } else {
            items
        };
        let mut grid = div()
            .id("folder-grid")
            .role(gpui::Role::Group)
            .aria_label(format!("Folder {name} contents, {} apps", items.len()))
            .flex()
            .flex_wrap()
            .w_full();
        for (index, app) in items.iter().enumerate() {
            grid = grid.child(
                self.app_cell(app, Source::Folder(id), cw, 92.0, true, cx)
                    .aria_position_in_set(index + 1)
                    .aria_size_of_set(items.len())
                    .aria_row_index(index / cols as usize)
                    .aria_column_index(index % cols as usize),
            );
        }
        let mut panel = div()
            .id("folder-panel")
            .role(gpui::Role::Dialog)
            .aria_label(format!("Folder {name}, {} apps", items.len()))
            .mx_4()
            .p_4()
            .rounded_3xl()
            .bg(rgba(0x1c1c22f2))
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        self.heading(
                            "folder-title",
                            format!("Folder {name}, {} apps", items.len()),
                            1,
                        )
                        .text_lg(),
                    )
                    .child(
                        self.chip("folder-rename", "Rename".into(), cx, move |this, _cx| {
                            this.rename_folder = Some(id);
                            this.rename_text = this
                                .layout
                                .folders
                                .get(&id)
                                .map(|f| f.name.clone())
                                .unwrap_or_default();
                            platform::show_keyboard();
                        }),
                    ),
            );
        if renaming {
            panel = panel.child(
                div()
                    .id("rename-input")
                    .role(gpui::Role::TextInput)
                    .aria_label("Folder name")
                    .aria_value(self.rename_text.clone())
                    .aria_placeholder("Folder name")
                    .min_h(px(48.0))
                    .flex()
                    .items_center()
                    .px_4()
                    .py_3()
                    .rounded_full()
                    .bg(rgba(0xffffff2e))
                    .text_color(rgb(0xffffff))
                    .child(format!("{}▏", self.rename_text)),
            );
            panel = panel.child(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .child(
                        self.chip("rename-save", "Save name".into(), cx, move |this, _cx| {
                            let name = this.rename_text.trim().to_string();
                            if !name.is_empty() {
                                match this.layout.folder_rename(id, &name) {
                                    Ok(()) => this.after_layout_change(),
                                    Err(e) => this.set_status(format!("Rename failed: {e}")),
                                }
                            }
                            this.rename_folder = None;
                            platform::hide_keyboard();
                        }),
                    )
                    .child(
                        self.chip("rename-cancel", "Cancel".into(), cx, |this, _cx| {
                            this.rename_folder = None;
                            platform::hide_keyboard();
                        }),
                    ),
            );
        }
        let mut panel = panel;
        if show_filter {
            panel = panel.child(self.filter_field("folder-search", "Search folder", cx));
            if items.is_empty() {
                panel = panel.child(
                    self.label_node(
                        "folder-no-match",
                        format!("No apps match \u{201c}{}\u{201d}", self.query),
                    )
                    .py_4()
                    .text_center()
                    .text_color(rgb(0xd8d8d8)),
                );
            }
        }
        let panel = panel.child(grid).child(self.chip_aria(
            "folder-close",
            "Close".into(),
            format!("Close folder {name}"),
            cx,
            |this, _cx| {
                this.open_folder = None;
                this.rename_folder = None;
                platform::hide_keyboard();
            },
        ));
        div()
            .id("folder-wrap")
            .flex()
            .flex_col()
            .on_click(cx.listener(|_this, _ev, _win, cx| {
                cx.stop_propagation();
            }))
            .child(panel)
    }

    /// Long-press empty home space: screens, widgets, wallpaper,
    /// Apps, rustyhome Settings — no header buttons anywhere.
    /// Small popup anchored to the touch point.
    /// Long-press claim canvas for one quick-menu pin: holding a
    /// pin removes it. Deliberately separate from
    /// `long_press_canvas` / `on_long_press` — the pin grid is
    /// inside a modal (where app long-presses are unclaimed by
    /// design) and must not enter the press/drag state machine.
    /// Same claim shape: canvas, bubble phase, bounds at paint,
    /// `prevent_default` on a claimed Started.
    fn quick_pin_long_press_canvas(&self, pin: String, cx: &mut Context<Self>) -> gpui::AnyElement {
        let weak = cx.weak_entity();
        canvas(
            |_, _, _| {},
            move |bounds, _, window, _cx| {
                let weak = weak.clone();
                let pin = pin.clone();
                window.on_mouse_event(move |ev: &LongPressEvent, phase, window, cx| {
                    if phase != DispatchPhase::Bubble
                        || ev.phase != TouchPhase::Started
                        || !bounds.contains(&ev.start_position)
                    {
                        return;
                    }
                    let removed = weak
                        .update(cx, |this, cx| {
                            if this.quick_open {
                                this.remove_quick_pin(&pin);
                                cx.notify();
                                true
                            } else {
                                false
                            }
                        })
                        .unwrap_or(false);
                    if removed {
                        window.prevent_default();
                        cx.stop_propagation();
                    }
                });
            },
        )
        .absolute()
        .inset_0()
        .into_any_element()
    }

    /// Quick-access menu: one popup grid of pins, rendered from
    /// shell prefs + the already-enumerated app map only — no
    /// enumeration, icon loading or shortcut fetch on open, so
    /// it is instant even on old devices. Tap a pin to run it,
    /// long-press to remove it; pin apps from their Apps
    /// long-press menu.
    fn render_quick_menu(&self, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let pins = &self.shell_prefs.quick_pins;
        let rows = pins.len().div_ceil(4).max(1);
        let placement = self.popup_placement_for(None, 120.0 + rows as f32 * 84.0);
        let mut panel = self.popup_panel("quick-menu", placement, cx).child(
            self.heading("quick-title", "Quick menu".into(), 1)
                .text_lg(),
        );
        if pins.is_empty() {
            panel = panel
                .child(
                    self.label_node(
                        "quick-empty",
                        "No pins yet. Long-press an app in Apps and choose “Pin to quick menu”, or restore the defaults.".into(),
                    )
                    .text_xs()
                    .text_color(rgb(0xd0d0d0)),
                )
                .child(self.popup_row(
                    "quick-restore".into(),
                    "Restore default pins".into(),
                    cx,
                    |this, _cx| {
                        this.shell_prefs.quick_pins = default_quick_pins();
                        this.save_shell_prefs();
                    },
                ));
        }
        for chunk in pins.chunks(4) {
            let mut row = div().flex().flex_row().gap_2().w_full();
            for pin in chunk {
                let (label, icon): (String, gpui::AnyElement) =
                    if let Some((label, glyph, color)) = quick_command_pin_meta(pin) {
                        (
                            label.to_string(),
                            div()
                                .size(px(48.0))
                                .rounded_xl()
                                .bg(rgb(color))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_color(rgb(0xffffff))
                                .child(glyph)
                                .into_any_element(),
                        )
                    } else if let Some(app) = quick_pin_app_id(pin) {
                        (self.label_of(&app), self.icon_el(&app, 48.0))
                    } else {
                        continue;
                    };
                let tap_pin = pin.clone();
                let remove_pin = pin.clone();
                let weak = cx.weak_entity();
                let tile = div()
                    .id(ElementId::Name(format!("quick-pin-{pin}").into()))
                    .role(gpui::Role::Button)
                    .aria_label(format!("{label}. Long-press to remove from quick menu"))
                    .relative()
                    .flex_1()
                    .min_h(px(76.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_1()
                    .rounded_lg()
                    .bg(rgba(0xffffff14))
                    .text_color(rgb(0xffffff))
                    .child(icon)
                    .child(
                        div()
                            .w_full()
                            .px_1()
                            .text_xs()
                            .text_center()
                            .truncate()
                            .child(label),
                    )
                    .child(self.quick_pin_long_press_canvas(pin.clone(), cx))
                    .on_click(cx.listener(move |this, _ev, _win, cx| {
                        if let Some(at) = this.quick_pin_removed_at {
                            if at.elapsed() < Duration::from_millis(600) {
                                return;
                            }
                        }
                        this.quick_open = false;
                        if let Some(command) = tap_pin.strip_prefix("cmd:") {
                            let command = command.to_string();
                            this.dispatch_bridge_command(&command);
                        } else if let Some(app) = quick_pin_app_id(&tap_pin) {
                            this.launch(&app);
                        }
                        cx.notify();
                    }))
                    // TalkBack has no long-press: context-menu
                    // action removes the pin (audit G2 pattern).
                    .on_a11y_action(AccessibleAction::ShowContextMenu, move |_, _, cx| {
                        let pin = remove_pin.clone();
                        let _ = weak.update(cx, |this, cx| {
                            this.remove_quick_pin(&pin);
                            cx.notify();
                        });
                    });
                row = row.child(tile);
            }
            // Keep short last rows aligned to the 4-column grid.
            for _ in chunk.len()..4 {
                row = row.child(div().flex_1());
            }
            panel = panel.child(row);
        }
        panel = panel
            .child(
                self.label_node(
                    "quick-hint",
                    "Long-press a pin to remove it. Pin apps from their long-press menu in Apps."
                        .into(),
                )
                .text_xs()
                .text_color(rgb(0xd0d0d0)),
            )
            .child(self.chip_aria(
                "quick-close",
                "Close".into(),
                "Close quick menu".into(),
                cx,
                |this, _cx| {
                    this.quick_open = false;
                },
            ));
        self.scrollable_as(
            panel,
            "Quick menu".into(),
            self.menu_scroll.clone(),
            gpui::Role::Menu,
            cx,
        )
    }

    fn render_home_options(&self, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let page = self.page + 1;
        let pages = self.layout.pages.len();
        // Title, six actions, Close.
        let placement = self.popup_placement_for(self.home_options_anchor, 8.0 * 52.0 + 24.0);
        let panel = self
            .popup_panel("home-options", placement, cx)
            .child(
                self.heading(
                    "home-options-title",
                    format!("Home — screen {page} of {pages}"),
                    1,
                )
                .text_lg(),
            )
            .child(self.popup_row(
                "home-opt-quick".into(),
                "Quick menu".into(),
                cx,
                |this, _cx| {
                    this.home_options = false;
                    this.open_quick_menu();
                },
            ))
            .child(
                self.popup_row("home-opt-apps".into(), "Apps".into(), cx, |this, _cx| {
                    this.home_options = false;
                    this.open_drawer();
                }),
            )
            .child(self.popup_row(
                "home-opt-add-page".into(),
                "Add screen".into(),
                cx,
                |this, _cx| {
                    this.home_options = false;
                    this.add_page();
                },
            ))
            .child(self.popup_row(
                "home-opt-remove-page".into(),
                "Remove this screen (empty screens only)".into(),
                cx,
                |this, _cx| {
                    this.home_options = false;
                    this.remove_current_page();
                },
            ))
            .child(self.popup_row(
                "home-opt-widgets".into(),
                "Add widget…".into(),
                cx,
                |this, _cx| {
                    this.home_options = false;
                    this.open_widgets();
                },
            ))
            .child(self.popup_row(
                "home-opt-wallpaper".into(),
                "Wallpaper…".into(),
                cx,
                |this, _cx| {
                    this.home_options = false;
                    platform::open_wallpaper_picker();
                },
            ))
            .child(self.popup_row(
                "home-opt-settings".into(),
                "rustyhome Settings".into(),
                cx,
                |this, _cx| {
                    this.home_options = false;
                    this.screen = Screen::Settings;
                },
            ))
            .child(self.chip_aria(
                "home-opt-close",
                "Close".into(),
                "Close home options".into(),
                cx,
                |this, _cx| {
                    this.home_options = false;
                },
            ));
        self.scrollable_as(
            panel,
            format!("Home options, screen {page} of {pages}"),
            self.menu_scroll.clone(),
            gpui::Role::Menu,
            cx,
        )
    }

    /// App/shortcut/folder-icon context menu (home, dock,
    /// drawer and folder contents alike): small popup anchored
    /// to the long-pressed item, keeping every existing action;
    /// long shortcut lists scroll inside the popup.
    fn render_menu_overlay(&self, menu: &Menu, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let placement = self.popup_placement_for(menu.anchor, self.menu_estimated_h(menu));
        let mut panel = self
            .popup_panel("app-menu", placement, cx)
            .child(self.heading("menu-title", menu.title.clone(), 1).text_lg());

        // Tap-to-place move: guaranteed alternative to drag.
        {
            let kind = if let Some(app) = &menu.app {
                Some(PressKind::App(app.clone(), menu.source))
            } else if let Some(fid) = menu.folder {
                Some(PressKind::Folder(fid, menu.source))
            } else {
                menu.shortcut
                    .as_ref()
                    .map(|sc| PressKind::Shortcut(sc.clone(), menu.source))
            };
            if let Some(kind) = kind {
                if self.drag_for_kind(&kind, (0.0, 0.0)).is_some() {
                    let label = menu.title.clone();
                    panel = panel.child(self.popup_row(
                        "menu-move-tap".into(),
                        "Move (tap destination)".into(),
                        cx,
                        move |this, _cx| {
                            this.start_move_mode(&kind, label.clone());
                        },
                    ));
                }
            }
        }

        if let Some(app) = &menu.app {
            let app = app.clone();
            for shortcut in &menu.shortcuts {
                let sid = shortcut.id.clone();
                let app2 = app.clone();
                let aria = format!("{} shortcut for {}", shortcut.label, menu.title);
                panel = panel.child(self.popup_row_aria(
                    format!("shortcut-{sid}"),
                    shortcut.label.clone(),
                    aria,
                    cx,
                    move |this, _cx| {
                        let placement = ShortcutPlacement {
                            app: app2.clone(),
                            shortcut_id: sid.clone(),
                            label: String::new(),
                        };
                        this.launch_shortcut_placement(&placement);
                    },
                ));
            }
            for shortcut in &menu.shortcuts {
                let sid = shortcut.id.clone();
                let slabel = shortcut.label.clone();
                let a = app.clone();
                panel = panel.child(self.popup_row(
                    format!("pin-shortcut-{sid}"),
                    format!("Pin shortcut to home: {slabel}"),
                    cx,
                    move |this, _cx| {
                        let placement = Placement::Shortcut(ShortcutPlacement {
                            app: a.clone(),
                            shortcut_id: sid.clone(),
                            label: slabel.clone(),
                        });
                        let page = this.page;
                        match this.layout.first_free_cell(page) {
                            Some((col, row)) => {
                                let loc = Loc::Home { page, col, row };
                                match this.layout.place(loc, placement) {
                                    Ok(()) => {
                                        this.after_layout_change();
                                        this.set_status("Shortcut pinned to home");
                                    }
                                    Err(e) => this.set_status(format!("Pin failed: {e}")),
                                }
                            }
                            None => this.set_status("Home page is full"),
                        }
                        this.menu = None;
                        this.screen = Screen::Home;
                    },
                ));
            }
            if !is_synthetic(&app) {
                let a = app.clone();
                panel = panel.child(self.popup_row(
                    "menu-icon-override".into(),
                    "Icon override…".into(),
                    cx,
                    move |this, _cx| match &this.settings.icon_pack {
                        Some(pack) => {
                            this.override_drawables = platform::pack_drawables(pack);
                            this.override_app = Some(a.clone());
                            this.query.clear();
                            this.menu = None;
                            this.screen = Screen::OverridePicker;
                        }
                        None => this.set_status("Choose an icon pack in Settings first"),
                    },
                ));
            }
            {
                let a = app.clone();
                let current = self.aliases.aliases_for(&app).join(", ");
                panel = panel.child(
                    self.label_node(
                        "menu-aliases-current",
                        if current.is_empty() {
                            "Search aliases: none".to_string()
                        } else {
                            format!("Search aliases: {current}")
                        },
                    )
                    .text_xs()
                    .text_color(rgb(0xd0d0d0)),
                );
                panel = panel.child(self.popup_row(
                    "menu-aliases".into(),
                    "Edit search aliases…".into(),
                    cx,
                    move |this, _cx| {
                        this.alias_text = this.aliases.aliases_for(&a).join(", ");
                        this.alias_edit = Some(a.clone());
                        this.menu = None;
                        platform::show_keyboard();
                    },
                ));
            }
            {
                let a = app.clone();
                let pinned = self
                    .shell_prefs
                    .quick_pins
                    .contains(&app_quick_pin_id(&app));
                panel = panel.child(self.popup_row(
                    "menu-quick-pin".into(),
                    if pinned {
                        "Remove from quick menu".into()
                    } else {
                        "Pin to quick menu".into()
                    },
                    cx,
                    move |this, _cx| {
                        this.toggle_quick_pin_app(&a);
                        this.menu = None;
                    },
                ));
            }
            match menu.source {
                Source::Drawer => {
                    let a = app.clone();
                    panel = panel.child(self.popup_row(
                        "menu-add-home".into(),
                        "Add to home screen".into(),
                        cx,
                        move |this, _cx| {
                            if this.layout.contains_app(&a) {
                                this.set_status("Already on home screen");
                            } else {
                                let loc = this.layout.place_app_first_free(a.clone());
                                if let Loc::Home { page, .. } = loc {
                                    this.page = page;
                                }
                                this.after_layout_change();
                                this.set_status("Added to home screen");
                            }
                            this.menu = None;
                        },
                    ));
                }
                Source::Home(loc) => {
                    panel = panel.child(self.popup_row(
                        "menu-remove".into(),
                        "Remove from home".into(),
                        cx,
                        move |this, _cx| {
                            match this.layout.remove_at(loc) {
                                Ok(_) => {
                                    this.after_layout_change();
                                    this.set_status("Removed from home");
                                }
                                Err(e) => this.set_status(format!("Remove failed: {e}")),
                            }
                            this.menu = None;
                        },
                    ));
                    // TalkBack / no-drag move alternative.
                    let a = app.clone();
                    panel = panel.child(self.popup_row(
                        "menu-move-page".into(),
                        match loc {
                            Loc::Dock { .. } => "Move to home screen".into(),
                            Loc::Home { .. } => "Move to next page".into(),
                        },
                        cx,
                        move |this, _cx| {
                            let _ = a;
                            let target = match loc {
                                Loc::Home { page, .. } if page + 1 < this.layout.pages.len() => {
                                    page + 1
                                }
                                Loc::Home { .. } => this.layout.add_page(),
                                Loc::Dock { .. } => this.page,
                            };
                            if let Some((col, row)) = this.layout.first_free_cell(target) {
                                let to = Loc::Home {
                                    page: target,
                                    col,
                                    row,
                                };
                                if this.layout.move_placement(loc, to).is_ok() {
                                    this.page = target;
                                    this.after_layout_change();
                                }
                            } else {
                                this.set_status("Next page is full");
                            }
                            this.menu = None;
                        },
                    ));
                    if let Loc::Home { page, .. } = loc {
                        if page > 0 {
                            panel = panel.child(self.popup_row(
                                "menu-move-prev-page".into(),
                                "Move to previous page".into(),
                                cx,
                                move |this, _cx| {
                                    let target = page - 1;
                                    if let Some((col, row)) = this.layout.first_free_cell(target) {
                                        let to = Loc::Home {
                                            page: target,
                                            col,
                                            row,
                                        };
                                        if this.layout.move_placement(loc, to).is_ok() {
                                            this.page = target;
                                            this.after_layout_change();
                                        }
                                    } else {
                                        this.set_status("Previous page is full");
                                    }
                                    this.menu = None;
                                },
                            ));
                        }
                    }
                }
                Source::Folder(fid) => {
                    let a = app.clone();
                    panel = panel.child(self.popup_row(
                        "menu-folder-remove".into(),
                        "Remove from folder".into(),
                        cx,
                        move |this, _cx| {
                            match this.layout.folder_remove(fid, &a) {
                                Ok(_) => {
                                    this.after_layout_change();
                                    if !this.layout.folders.contains_key(&fid) {
                                        this.open_folder = None;
                                    }
                                }
                                Err(e) => this.set_status(format!("Remove failed: {e}")),
                            }
                            this.menu = None;
                        },
                    ));
                    for (row_id, label, delta) in [
                        ("menu-folder-earlier", "Move earlier in folder", -1i32),
                        ("menu-folder-later", "Move later in folder", 1i32),
                    ] {
                        let a = app.clone();
                        panel = panel.child(self.popup_row(
                            row_id.into(),
                            label.into(),
                            cx,
                            move |this, _cx| {
                                if let Some(index) = this
                                    .layout
                                    .folders
                                    .get(&fid)
                                    .and_then(|f| f.items.iter().position(|i| i == &a))
                                {
                                    match this.layout.folder_move_item_by(fid, index, delta) {
                                        Ok(_) => this.after_layout_change(),
                                        Err(e) => this.set_status(format!("Move failed: {e}")),
                                    }
                                }
                                this.menu = None;
                            },
                        ));
                    }
                    let a = app.clone();
                    panel = panel.child(self.popup_row(
                        "menu-folder-home".into(),
                        "Move to home screen".into(),
                        cx,
                        move |this, _cx| {
                            let _ = this.layout.folder_remove(fid, &a);
                            if !this.layout.contains_app(&a) {
                                this.layout.place_app_first_free(a.clone());
                            }
                            if !this.layout.folders.contains_key(&fid) {
                                this.open_folder = None;
                            }
                            this.after_layout_change();
                            this.menu = None;
                        },
                    ));
                }
            }
            if let Some(info) = self.apps.get(&app) {
                if app.profile != ProfileId::PERSONAL {
                    let profile = app.profile;
                    let paused = info.quiet;
                    let profile_label = self.profile_label(profile);
                    panel = panel.child(self.popup_row(
                        "menu-profile".into(),
                        if paused {
                            format!("Resume {profile_label}")
                        } else {
                            format!("Pause {profile_label}")
                        },
                        cx,
                        move |this, _cx| {
                            this.menu = None;
                            this.toggle_profile_paused(profile, paused);
                        },
                    ));
                }
            }
            if !is_synthetic(&app) {
                let a = app.clone();
                panel = panel.child(self.popup_row(
                    "menu-info".into(),
                    "App info".into(),
                    cx,
                    move |this, _cx| {
                        if let Some(info) = this.apps.get(&a) {
                            if let Err(e) = platform::app_info(&info.key) {
                                this.set_status(format!("App info failed: {e}"));
                            }
                        }
                        this.menu = None;
                    },
                ));
                let a = app.clone();
                panel = panel.child(self.popup_row(
                    "menu-uninstall".into(),
                    "Uninstall".into(),
                    cx,
                    move |this, _cx| {
                        if let Some(info) = this.apps.get(&a) {
                            if let Err(e) = platform::uninstall(&info.key) {
                                this.set_status(format!("Uninstall failed: {e}"));
                            }
                        }
                        this.menu = None;
                    },
                ));
            }
        }

        if let Some(sc) = &menu.shortcut {
            let sc2 = sc.clone();
            panel = panel.child(self.popup_row(
                "menu-shortcut-open".into(),
                "Open shortcut".into(),
                cx,
                move |this, _cx| {
                    this.launch_shortcut_placement(&sc2);
                },
            ));
            if let Source::Home(loc) = menu.source {
                panel = panel.child(self.popup_row(
                    "menu-shortcut-remove".into(),
                    "Remove from home".into(),
                    cx,
                    move |this, _cx| {
                        match this.layout.remove_at(loc) {
                            Ok(_) => this.after_layout_change(),
                            Err(e) => this.set_status(format!("Remove failed: {e}")),
                        }
                        this.menu = None;
                    },
                ));
            }
        }

        if let Some(fid) = menu.folder {
            panel = panel.child(self.popup_row(
                "menu-folder-open".into(),
                "Open folder".into(),
                cx,
                move |this, _cx| {
                    this.open_folder = Some(fid);
                    this.menu = None;
                },
            ));
            panel = panel.child(self.popup_row(
                "menu-folder-rename".into(),
                "Rename folder".into(),
                cx,
                move |this, _cx| {
                    this.open_folder = Some(fid);
                    this.rename_folder = Some(fid);
                    this.rename_text = this
                        .layout
                        .folders
                        .get(&fid)
                        .map(|f| f.name.clone())
                        .unwrap_or_default();
                    this.menu = None;
                    platform::show_keyboard();
                },
            ));
            if let Source::Home(loc) = menu.source {
                panel = panel.child(self.popup_row(
                    "menu-folder-remove".into(),
                    "Remove folder from home".into(),
                    cx,
                    move |this, _cx| {
                        match this.layout.remove_at(loc) {
                            Ok(_) => this.after_layout_change(),
                            Err(e) => this.set_status(format!("Remove failed: {e}")),
                        }
                        this.menu = None;
                    },
                ));
            }
        }

        let panel = panel.child(self.chip_aria(
            "menu-close",
            "Close".into(),
            format!("Close options for {}", menu.title),
            cx,
            |this, _cx| {
                this.menu = None;
            },
        ));
        self.scrollable_as(
            panel,
            format!("Options for {}", menu.title),
            self.menu_scroll.clone(),
            gpui::Role::Menu,
            cx,
        )
    }
}

impl Render for Home {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bounds = window.bounds();
        self.viewport = (f32::from(bounds.size.width), f32::from(bounds.size.height));
        // System font scale (audit G12, partial): rem-based text and
        // spacing scale, clamped so fixed-height cells/menus stay
        // usable at large scales.
        window.set_rem_size(px(16.0 * clamped_font_scale(self.font_scale)));
        if self.first_frame_ms.is_none() {
            self.first_frame_ms = Some(platform::elapsed_ms());
            log::info!(
                "rustyhome: first frame t={}ms pss={}KiB",
                platform::elapsed_ms(),
                platform::pss_kb()
            );
        }
        let now = Instant::now();
        if let Some(last) = self.last_render {
            let delta = now.duration_since(last).as_secs_f32() * 1000.0;
            if delta < 100.0 {
                self.frame_deltas.push(delta);
                if self.frame_deltas.len() > 240 {
                    self.frame_deltas.remove(0);
                }
                let mut sorted = self.frame_deltas.clone();
                sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                self.frame_p95_ms =
                    sorted[((sorted.len() as f32 * 0.95) as usize).min(sorted.len() - 1)];
            }
        }
        self.last_render = Some(now);
        self.drain_text();
        if self.widget_editor.is_some()
            && (self.screen != Screen::Home
                || self.menu.is_some()
                || self.open_folder.is_some()
                || self.widget_menu.is_some()
                || self.pin_prompt.is_some()
                || self.alias_edit.is_some()
                || self.rebind_prompt_open
                || self.agent_pending.is_some())
        {
            self.close_widget_editor();
        }
        self.sync_widget_overlay();
        if self.screen == Screen::Home {
            self.sync_wallpaper_offset();
        }

        if !self.poll_started {
            self.poll_started = true;
            // Deferred startup stages, one per tick after the
            // first frame, re-rendering as each lands (icons
            // pop in, then search shortcuts, then pack icons).
            cx.spawn(async move |weak, cx| loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let done = weak
                    .update(cx, |this, cx| {
                        let done = this.step_startup();
                        cx.notify();
                        done
                    })
                    .unwrap_or(true);
                if done {
                    break;
                }
            })
            .detach();
            cx.spawn(async move |weak, cx| loop {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                let alive = weak
                    .update(cx, |this, cx| {
                        if this.poll_platform() {
                            cx.notify();
                        }
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            })
            .detach();
        }

        let top_pad = self.insets.top.max(20.0);
        let bottom_pad = self.insets.bottom.max(8.0);

        // A folder deleted while open (import/prune) must not
        // leave a modal with no panel: clear the stale state
        // instead of rendering a blank, untraversable screen.
        if let Some(fid) = self.open_folder {
            if !self.layout.folders.contains_key(&fid) {
                self.open_folder = None;
                self.rename_folder = None;
            }
        }
        // Modal in the accessibility tree (audit G6): while any
        // overlay is open the covered body is not rendered, and of
        // the overlays themselves only the topmost renders (see
        // `ModalLayer`) — a menu over a folder, or the alias
        // editor over both, leaves nothing traversable or painted
        // behind its scrim. Visual cost: wallpaper + scrim only
        // behind the panel; context-menu popups use a light scrim
        // so the wallpaper stays visible around the small card.
        let modal = topmost_modal(self.modal_flags());
        let overlay_open = modal.is_some();
        if modal != self.last_modal_layer {
            self.last_modal_layer = modal;
            if modal.is_some() {
                self.overlay_opened_at = Some(Instant::now());
            }
        }
        if !modal.map(is_popup_layer).unwrap_or(false) {
            self.popup_bounds.set(None);
        }
        let body: gpui::AnyElement = if overlay_open {
            div().flex_1().into_any_element()
        } else {
            match self.screen {
                Screen::Home => self.render_home(cx).into_any_element(),
                Screen::Drawer => self.render_drawer(cx).into_any_element(),
                Screen::Settings => self.render_settings(cx).into_any_element(),
                Screen::Diagnostics => self.render_diagnostics(cx).into_any_element(),
                Screen::Widgets => self.render_widgets(cx).into_any_element(),
                Screen::OverridePicker => self.render_override_picker(cx).into_any_element(),
            }
        };

        let mut root = div()
            .id("root")
            .flex()
            .flex_col()
            .size_full()
            .relative()
            // Wallpaper shows through on Home (light scrim only);
            // Apps/Settings keep a readable scrim. The GPUI surface
            // itself is transparent (vendored patch, 0.4.0) — before
            // that it was opaque and the wallpaper never showed.
            .bg(if self.shell_prefs.low_end && overlay_open {
                // Low-end: flat near-opaque scrim instead of
                // compositing the wallpaper under every
                // overlay (there is no blur to disable; the
                // translucent layers are the cost).
                rgba(0x101014f2)
            } else if (self.screen == Screen::Home && !overlay_open)
                || modal.map(is_popup_layer).unwrap_or(false)
            {
                rgba(0x1010141a)
            } else {
                rgba(0x101014d9)
            })
            .text_color(rgb(0xffffff))
            .pt(px(top_pad))
            .pb(px(bottom_pad))
            // Touch pans arrive as ScrollEvents, not mouse moves
            // (see module docs): accumulate them at the root.
            // Scroll containers do not stop propagation, so this
            // sees every pan; `on_pan_scroll` gates by screen.
            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _win, cx| {
                this.on_pan_scroll(ev, cx);
                cx.notify();
            }))
            .capture_any_mouse_down(cx.listener(|this, ev: &gpui::MouseDownEvent, _win, cx| {
                let pos = (f32::from(ev.position.x), f32::from(ev.position.y));
                this.tap_downs += 1;
                this.last_tap_down_at = Some(Instant::now());
                if matches!(this.screen, Screen::Home | Screen::Drawer) {
                    this.diag(format!(
                        "tap-down {} at ({:.0},{:.0}) clicks={}",
                        this.screen_name(),
                        pos.0,
                        pos.1,
                        ev.click_count
                    ));
                }
                this.gesture_id += 1;
                let id = this.gesture_id;
                this.gesture_start = Some((pos.0, pos.1, Instant::now()));
                this.gesture_pos = pos;
                this.gesture_consumed = false;
                // Long-press on empty home space (only armed when
                // configured, so default behaviour is untouched).
                if (this.gestures.long_press_empty != GestureAction::None
                    || this.shell_prefs.quick_gesture == QuickGesture::LongPress)
                    && this.is_empty_home_pos(pos)
                {
                    cx.spawn(async move |weak, cx| {
                        cx.background_executor()
                            .timer(Duration::from_millis(LONG_PRESS_MS as u64))
                            .await;
                        let _ = weak.update(cx, |this, cx| {
                            let still = this.gesture_id == id
                                && this.gesture_start.is_some()
                                && this.press.is_none()
                                && this.drag.is_none()
                                && (this.gesture_pos.0 - pos.0).powi(2)
                                    + (this.gesture_pos.1 - pos.1).powi(2)
                                    < 24.0 * 24.0
                                && this.is_empty_home_pos(pos);
                            if still {
                                this.gesture_consumed = true;
                                let action = this.effective_gesture(
                                    QuickGesture::LongPress,
                                    this.gestures.long_press_empty,
                                );
                                this.run_gesture_action(
                                    action,
                                    Some(pos),
                                    Some(QuickGesture::LongPress),
                                );
                                cx.notify();
                            }
                        });
                    })
                    .detach();
                }
            }))
            .on_mouse_move(cx.listener(|this, ev: &gpui::MouseMoveEvent, _win, cx| {
                if ev.pressed_button.is_some() {
                    let pos = (f32::from(ev.position.x), f32::from(ev.position.y));
                    this.on_root_move(pos, cx);
                }
            }))
            .on_mouse_up(
                gpui::MouseButton::Left,
                cx.listener(|this, ev: &gpui::MouseUpEvent, _win, cx| {
                    let pos = (f32::from(ev.position.x), f32::from(ev.position.y));
                    this.on_root_up(pos, cx);
                }),
            )
            .on_back_gesture(cx.listener(|this, _ev, _win, cx| {
                this.back(cx);
            }))
            // Move-mode destination tap (root: empty cells have
            // no handlers of their own; occupied-cell clicks are
            // guarded in the cell handlers and bubble here).
            .on_click(cx.listener(|this, ev: &gpui::ClickEvent, _win, cx| {
                let pos = (f32::from(ev.position().x), f32::from(ev.position().y));
                if this.move_mode_tap(pos) {
                    cx.stop_propagation();
                }
                cx.notify();
            }))
            // Empty-space long-press claim, behind everything so
            // cell canvases (bubble, front-to-back) claim first.
            .child(self.long_press_canvas(None, cx))
            .child(body);

        if let Some(layer) = modal {
            // Exactly one overlay renders: the topmost. Lower
            // layers stay in state and reappear when it closes.
            let panel: gpui::AnyElement = match layer {
                ModalLayer::AgentPrompt => self.render_agent_prompt(cx).into_any_element(),
                ModalLayer::Folder => {
                    let fid = self.open_folder.expect("folder layer implies open folder");
                    self.render_folder_overlay(fid, cx).into_any_element()
                }
                ModalLayer::QuickMenu => self.render_quick_menu(cx).into_any_element(),
                ModalLayer::HomeOptions => self.render_home_options(cx).into_any_element(),
                ModalLayer::Menu => {
                    // Rebuild panel from a snapshot to avoid borrow issues.
                    let menu = self.menu.as_ref().expect("menu layer implies menu");
                    let snapshot = Menu {
                        title: menu.title.clone(),
                        app: menu.app.clone(),
                        folder: menu.folder,
                        shortcut: menu.shortcut.clone(),
                        source: menu.source,
                        anchor: menu.anchor,
                        shortcuts: menu
                            .shortcuts
                            .iter()
                            .map(|s| platform::Shortcut {
                                id: s.id.clone(),
                                label: s.label.clone(),
                            })
                            .collect(),
                    };
                    self.render_menu_overlay(&snapshot, cx).into_any_element()
                }
                ModalLayer::AliasEditor => {
                    let app = self
                        .alias_edit
                        .clone()
                        .expect("alias layer implies alias edit");
                    self.render_alias_editor(&app, cx).into_any_element()
                }
                ModalLayer::RebindPrompt => self.render_rebind_prompt(cx).into_any_element(),
                ModalLayer::WidgetMenu => {
                    let id = self.widget_menu.expect("widget layer implies widget menu");
                    self.render_widget_menu(id, cx).into_any_element()
                }
                ModalLayer::PinPrompt => {
                    let kind = self
                        .pin_prompt
                        .clone()
                        .expect("pin layer implies pin prompt");
                    self.render_pin_prompt(&kind, cx).into_any_element()
                }
            };
            // Scrim tap dismisses the topmost layer (Back does
            // the same); the agent prompt alone needs an explicit
            // decision. Popup panels are siblings above the
            // scrim, positioned at their anchor; sheet panels
            // sit inside the scrim and stop click propagation.
            let mut scrim = div()
                .id("overlay-scrim")
                .absolute()
                .inset_0()
                .flex()
                .flex_col()
                .bg(if self.shell_prefs.low_end {
                    rgba(0x000000b3)
                } else if is_popup_layer(layer) {
                    rgba(0x00000033)
                } else {
                    rgba(0x00000055)
                });
            if layer != ModalLayer::AgentPrompt {
                scrim = scrim.on_click(cx.listener(move |this, _ev, _win, cx| {
                    this.dismiss_overlay_scrim(layer);
                    cx.notify();
                }));
            }
            if is_popup_layer(layer) {
                root = root.child(scrim).child(panel);
            } else {
                let scrim = scrim.child(panel);
                root = root.child(if layer == ModalLayer::Folder {
                    scrim.justify_center()
                } else {
                    scrim.justify_end()
                });
            }
        }
        if self.screen == Screen::Home && !overlay_open {
            // Placeholder under each native widget view, including
            // during drag/move (native view hidden or moving): an
            // unverified widget always marks its occupied rect.
            // Only a modal overlay hides it, and the modal itself
            // is then the visible surface.
            let cw = self.cell_w();
            let ch = self.cell_h();
            for w in &self.layout.widgets {
                if w.page != self.page || self.profile_is_locked(w.profile) {
                    continue;
                }
                // Only verified-visible widgets get no
                // placeholder. Anything else — loading, empty,
                // transparent, detached, stale — keeps it, so
                // the widget never disappears.
                if !self.widget_visibility.placeholder_visible(w.app_widget_id) {
                    continue;
                }
                let widget_id = w.app_widget_id;
                root = root.child(
                    div()
                        .id(ElementId::Name(
                            format!("widget-placeholder-{widget_id}").into(),
                        ))
                        .role(gpui::Role::Button)
                        .aria_label(format!("Widget options, {}", w.provider_package))
                        .absolute()
                        .left(px(16.0 + w.col as f32 * cw + self.page_offset + 4.0))
                        .top(px(self.grid_top() + w.row as f32 * ch + 4.0))
                        .w(px(w.span_cols as f32 * cw - 8.0))
                        .h(px(w.span_rows as f32 * ch - 8.0))
                        .rounded_2xl()
                        // No text (owner 2026-12-20: "Widget not
                        // visible message is not needed. Now the
                        // widgets works fine."): the panel window
                        // draws real content over this rect, and
                        // any placeholder text showed through
                        // transparent areas of working widgets.
                        // The subtle rect + tap/long-press target
                        // remain for a widget with truly no
                        // content; its stage lives in Settings
                        // diagnostics only.
                        .bg(rgba(0xffffff14))
                        // Menu target either way: when the native
                        // view is absent/hidden this click lands;
                        // when a blank native view covers the
                        // placeholder, the bridge intercepts the
                        // tap/long-press and opens the same menu
                        // instead of delivering an invisible click
                        // to the provider.
                        .on_click(cx.listener(move |this, _ev, _win, cx| {
                            // During drag/move the placeholder is a
                            // visual occupied-rect marker only; it
                            // must not hijack the gesture.
                            if this.drag.is_some() || this.move_mode.is_some() {
                                return;
                            }
                            this.diag(format!(
                                "widget placeholder tapped id={widget_id} (native view absent?)"
                            ));
                            this.widget_menu = Some(widget_id);
                            this.overlay_opened_at = Some(Instant::now());
                            this.menu_scroll.set_offset(point(px(0.0), px(0.0)));
                            cx.notify();
                        })),
                );
            }
        }
        if self.screen == Screen::Home && !overlay_open {
            // Placeholders for imported widgets awaiting rebind:
            // honest markers at their exported rects (the prompt /
            // Settings row drives the actual bind flow).
            let cw = self.cell_w();
            let ch = self.cell_h();
            for spec in &self.pending_rebind {
                if spec.page != self.page || self.profile_is_locked(spec.profile) {
                    continue;
                }
                root = root.child(
                    div()
                        .id(ElementId::Name(
                            format!(
                                "rebind-placeholder-{}-{}-{}",
                                spec.provider_package, spec.col, spec.row
                            )
                            .into(),
                        ))
                        .role(gpui::Role::Label)
                        .aria_label(format!("Widget to restore: {}", spec.provider_package))
                        .absolute()
                        .left(px(16.0 + spec.col as f32 * cw + self.page_offset + 4.0))
                        .top(px(self.grid_top() + spec.row as f32 * ch + 4.0))
                        .w(px(spec.span_cols as f32 * cw - 8.0))
                        .h(px(spec.span_rows as f32 * ch - 8.0))
                        .rounded_2xl()
                        .bg(rgba(0x8ab4f833))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_xs()
                        .text_color(rgb(0xffffff))
                        .child(format!("Restore widget: {}", spec.provider_package)),
                );
            }
            // Snapped ghost while dragging in the native editor.
            if let Some(editor) = &self.widget_editor {
                if let Some((col, row, span_cols, span_rows)) = editor.preview {
                    let fits = self.layout.rect_free(
                        self.page,
                        col,
                        row,
                        span_cols,
                        span_rows,
                        Some(editor.id),
                    );
                    root = root.child(
                        div()
                            .absolute()
                            .left(px(16.0 + col as f32 * cw + 4.0))
                            .top(px(self.grid_top() + row as f32 * ch + 4.0))
                            .w(px(span_cols as f32 * cw - 8.0))
                            .h(px(span_rows as f32 * ch - 8.0))
                            .rounded_2xl()
                            .bg(if fits {
                                rgba(0x8ab4f84d)
                            } else {
                                rgba(0xb91c1c66)
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_xs()
                            .text_color(rgb(0xffffff))
                            .child(format!(
                                "Column {}, row {} · {} by {}",
                                col + 1,
                                row + 1,
                                span_cols,
                                span_rows
                            )),
                    );
                }
            }
        }
        if self.widget_editor.is_some() {
            root = root.child(
                div()
                    .absolute()
                    .bottom(px(bottom_pad + DOCK_H + 84.0))
                    .left(px(0.0))
                    .right(px(0.0))
                    .flex()
                    .justify_center()
                    .child(self.chip(
                        "widget-editor-done",
                        "Done editing widget".into(),
                        cx,
                        |this, _cx| {
                            this.close_widget_editor();
                            this.set_status("Widget editing done");
                        },
                    )),
            );
        }
        if let Some(drag) = &self.drag {
            // Drop-target cell highlight (home grid or dock),
            // under the ghost. Occupied targets highlight too:
            // dropping there folders/swaps.
            if self.screen == Screen::Home {
                if let Some(loc) = self.loc_at(drag.pos) {
                    let (tx, ty, tw, th) = match loc {
                        Loc::Home { col, row, .. } => (
                            16.0 + col as f32 * self.cell_w(),
                            self.grid_top() + row as f32 * self.cell_h(),
                            self.cell_w(),
                            self.cell_h(),
                        ),
                        Loc::Dock { slot } => {
                            let slot_w =
                                (self.viewport.0 - 32.0) / self.layout.grid.dock_slots as f32;
                            (16.0 + slot as f32 * slot_w, self.dock_top(), slot_w, DOCK_H)
                        }
                    };
                    root = root.child(
                        div()
                            .absolute()
                            .left(px(tx + 4.0))
                            .top(px(ty + 4.0))
                            .w(px((tw - 8.0).max(1.0)))
                            .h(px((th - 8.0).max(1.0)))
                            .rounded_2xl()
                            .bg(rgba(0x8ab4f866)),
                    );
                }
            }
            let ghost = match &drag.placement {
                Placement::App(app) => self.icon_el(app, 56.0),
                Placement::Folder(id) => self.folder_icon_el(*id, 56.0),
                Placement::Shortcut(sc) => self.icon_el(&sc.app, 56.0),
            };
            root = root.child(
                div()
                    .absolute()
                    .left(px(drag.pos.0 - 28.0))
                    .top(px(drag.pos.1 - 28.0))
                    .child(ghost),
            );
            if drag.pos.1 < self.grid_top() - 8.0 {
                root = root.child(
                    div()
                        .absolute()
                        .top(px(top_pad + 4.0))
                        .left(px(self.viewport.0 / 2.0 - 70.0))
                        .px_4()
                        .py_2()
                        .rounded_full()
                        .bg(rgba(0xb91c1cf2))
                        .text_color(rgb(0xffffff))
                        .child("Release to remove"),
                );
            }
            // Edge page-turn affordance: the edge drop existed
            // with no feedback until release. Inside the hint
            // zone a strip + label show where the placement will
            // go; the strip strengthens once releasing would
            // actually turn the page (`armed`). Plain divs, no
            // a11y nodes: drag is touch-only and the menu
            // move-to-page rows are the TalkBack path.
            if let Some(edge) = drag_edge(
                drag.pos.0,
                self.viewport.0,
                self.page,
                self.layout.pages.len(),
            ) {
                let strip = div()
                    .absolute()
                    .top(px(self.grid_top()))
                    .w(px(DRAG_EDGE_HINT))
                    .h(px(self.grid_h()))
                    .bg(if edge.armed {
                        rgba(0x8ab4f866)
                    } else {
                        rgba(0x8ab4f82e)
                    });
                root = root.child(if edge.left {
                    strip.left(px(0.0))
                } else {
                    strip.right(px(0.0))
                });
                root = root.child(
                    div()
                        .absolute()
                        .top(px(top_pad + 52.0))
                        .left(px(24.0))
                        .right(px(24.0))
                        .flex()
                        .justify_center()
                        .child(
                            div()
                                .px_4()
                                .py_2()
                                .rounded_full()
                                .bg(if edge.armed {
                                    rgba(0x1d4ed8f2)
                                } else {
                                    rgba(0x1c1c22e6)
                                })
                                .text_sm()
                                .text_color(rgb(0xffffff))
                                .child(edge.label),
                        ),
                );
            }
        }
        // The status alert stays reachable over a modal on
        // purpose: it is transient feedback about the topmost
        // layer's own action (also announced via the bridge in
        // `set_status`), not underlying-body content.
        if self.feed_hint {
            // Degraded panel path (0.12.3): name the failure and
            // its stage, and offer the provider's own activity
            // directly — not only the not-installed case.
            let hint_package = self
                .shell_prefs
                .feed_provider
                .clone()
                .unwrap_or_else(|| platform::DEFAULT_FEED_PACKAGE.to_string());
            let hint_installed = self.feed_provider_installed(&hint_package);
            let hint_note = match (&self.feed_last_error, &self.feed_last_failure_stage) {
                (Some(error), Some(stage)) if hint_installed => format!(
                    "Feed panel unavailable: {error} (stage: {stage}). Open the {hint_package} app instead, retry the panel, or pick another provider in Settings \u{2192} Feed. rustyhome itself stays offline."
                ),
                _ => "rustyfeed (Reddit + Wykop) is not installed. Install it from your F-Droid repo, or pick another provider in Settings \u{2192} Feed. rustyhome itself stays offline.".to_string(),
            };
            let mut hint_row = div().flex().flex_row().flex_wrap().gap_2();
            if hint_installed {
                hint_row = hint_row.child(self.chip(
                    "feed-hint-open-app",
                    format!("Open {hint_package} app"),
                    cx,
                    |this, _cx| {
                        this.open_feed_fallback_app();
                    },
                ));
                hint_row = hint_row.child(self.chip(
                    "feed-hint-retry",
                    "Retry panel".into(),
                    cx,
                    |this, _cx| {
                        this.feed_hint = false;
                        this.request_feed_open();
                    },
                ));
            }
            hint_row = hint_row
                .child(self.chip(
                    "feed-hint-settings",
                    "Feed settings".into(),
                    cx,
                    |this, _cx| {
                        this.feed_hint = false;
                        this.query = "feed".into();
                        this.screen = Screen::Settings;
                        this.refresh_feed_providers();
                    },
                ))
                .child(
                    self.chip("feed-hint-off", "Turn feed off".into(), cx, |this, _cx| {
                        this.shell_prefs.feed_provider = None;
                        this.save_shell_prefs();
                        this.feed_hint = false;
                        let _ = platform::feed_unbind();
                        this.reset_feed_binding_state();
                        this.feed_last_error = None;
                        this.feed_last_failure_stage = None;
                    }),
                )
                .child(
                    self.chip("feed-hint-close", "Close".into(), cx, |this, _cx| {
                        this.feed_hint = false;
                    }),
                );
            root = root.child(
                div()
                    .id("feed-hint")
                    .role(gpui::Role::Dialog)
                    .aria_label("Feed unavailable")
                    .absolute()
                    .top(px(96.0))
                    .left(px(24.0))
                    .right(px(24.0))
                    .p_4()
                    .rounded_3xl()
                    .bg(rgba(0x1c1c22f5))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(self.heading("feed-hint-title", "Feed".into(), 1).text_lg())
                    .child(
                        self.label_node("feed-hint-note", hint_note)
                            .text_sm()
                            .text_color(rgb(0xd0d0d0)),
                    )
                    .child(hint_row),
            );
        }
        if !self.status.is_empty() && self.status_at.elapsed() < Duration::from_secs(4) {
            root = root.child(
                div()
                    .id("status")
                    .role(gpui::Role::Alert)
                    .aria_label(self.status.clone())
                    .absolute()
                    .bottom(px(bottom_pad + DOCK_H + 36.0))
                    .left(px(24.0))
                    .right(px(24.0))
                    .px_4()
                    .py_2()
                    .rounded_full()
                    .bg(rgba(0x1c1c22e6))
                    .text_sm()
                    .text_center()
                    .text_color(rgb(0xffffff))
                    .child(self.status.clone()),
            );
        }
        root
    }
}

pub fn open_home(cx: &mut App) {
    let open_window = cx.open_window(
        WindowOptions {
            window_bounds: None,
            // Wallpaper behind the home screen: GPUI applies this
            // at window open; the default (Opaque) would toggle the
            // transparent surface back off (0.4.0 wallpaper fix).
            window_background: WindowBackgroundAppearance::Transparent,
            ..Default::default()
        },
        |_window, cx| cx.new(|_| Home::new()),
    );
    cx.spawn(async move |_cx| match open_window.await {
        Ok(_) => log::info!("home window opened t={}ms", platform::elapsed_ms()),
        Err(e) => log::error!("open_window failed: {e:#}"),
    })
    .detach();
    cx.activate(true);
}

#[cfg(target_os = "android")]
#[no_mangle]
fn android_main(app: android_activity::AndroidApp) {
    platform::run(app, open_home);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_screen_two_swipe_confirm_window() {
        let t0 = Instant::now();
        // First swipe past the last screen: no hint armed yet,
        // so it shows the hint instead of creating.
        assert!(!create_screen_confirm(None, t0));
        // Second swipe inside the window confirms creation.
        let until = t0 + CREATE_SCREEN_HINT_WINDOW;
        assert!(create_screen_confirm(Some(until), t0));
        assert!(create_screen_confirm(
            Some(until),
            t0 + CREATE_SCREEN_HINT_WINDOW - Duration::from_millis(1)
        ));
        // At/after expiry the hint re-arms; no creation.
        assert!(!create_screen_confirm(Some(until), until));
        assert!(!create_screen_confirm(
            Some(until),
            until + Duration::from_secs(1)
        ));
    }

    #[test]
    fn apps_pan_sequence_drives_offset_and_grouped_window() {
        // Simulate the root pan handler's arithmetic end to end
        // over grouped rows (headers + cell rows): absolute
        // offset from pan start, clamp from stored geometry,
        // window follows. This is the sequence that GPUI's clamp
        // used to reset to ~0 every frame when the spacers
        // flex-shrank (scroll_max collapsed to ~212px); grouping
        // must not change it. Window maths itself is unit-tested
        // in core `apps_groups`.
        // 10 groups of header + 10 cell rows each.
        let mut row_heights = Vec::new();
        for _ in 0..10 {
            row_heights.push(DRAWER_HEADER_H);
            row_heights.extend([DRAWER_ROW_H; 10]);
        }
        let content_h: f32 = row_heights.iter().sum();
        let view_h = 736.0;
        let min_offset = scroll_min_offset(content_h, view_h, 0.0);
        assert_eq!(min_offset, -(content_h - view_h));
        // Finger up 600px from the top.
        let offset = list_scroll_offset(0.0, -600.0, min_offset);
        assert_eq!(offset, -600.0);
        let w = apps_window(&row_heights, -offset, view_h, DRAWER_OVERSCAN_ROWS);
        assert!(w.start_row > 0, "window advanced past the first rows");
        assert_eq!(w.content_h, content_h);
        assert!(w.shift_y <= 0.0);
        // Momentum continues from the released offset, including
        // a final Ended delta.
        let offset = list_scroll_offset(offset, -300.0, min_offset);
        let offset = list_scroll_offset(offset, -40.0, min_offset);
        assert_eq!(offset, -940.0);
        // Finger down past the top: clamp 0, overscroll feeds
        // pull-down-close only from a top start.
        assert_eq!(list_scroll_offset(offset, 2000.0, min_offset), 0.0);
        assert_eq!(list_overscroll_dy(0.0, 150.0), 150.0);
        // Bottom clamp: last window, not blank.
        let offset = list_scroll_offset(0.0, -99999.0, min_offset);
        assert_eq!(offset, min_offset);
        let w = apps_window(&row_heights, -offset, view_h, DRAWER_OVERSCAN_ROWS);
        assert_eq!(w.end_row, row_heights.len());
    }

    #[test]
    fn home_app_ids_counts_direct_and_placed_folder_items_only() {
        let mut layout = Layout::new(GridSpec::default()).unwrap();
        let direct = AppId::new("a.direct", "a.direct.Main", ProfileId::PERSONAL).unwrap();
        let in_folder = AppId::new("b.foldered", "b.foldered.Main", ProfileId::PERSONAL).unwrap();
        let orphan_item = AppId::new("c.orphan", "c.orphan.Main", ProfileId::PERSONAL).unwrap();
        let shortcut_owner =
            AppId::new("d.shortcut", "d.shortcut.Main", ProfileId::PERSONAL).unwrap();
        let docked = AppId::new("e.docked", "e.docked.Main", ProfileId(10)).unwrap();
        layout.pages[0]
            .cells
            .insert((0, 0), Placement::App(direct.clone()));
        layout.pages[0]
            .cells
            .insert((1, 0), Placement::Folder(FolderId(1)));
        layout.pages[0].cells.insert(
            (2, 0),
            Placement::Shortcut(ShortcutPlacement {
                app: shortcut_owner.clone(),
                shortcut_id: "new".to_string(),
                label: "New".to_string(),
            }),
        );
        layout.dock[0] = Some(Placement::App(docked.clone()));
        layout.folders.insert(
            FolderId(1),
            rustyhome_core::model::Folder {
                id: FolderId(1),
                name: "Placed".to_string(),
                items: vec![in_folder.clone()],
            },
        );
        // Unplaced folder: its items are not on home.
        layout.folders.insert(
            FolderId(2),
            rustyhome_core::model::Folder {
                id: FolderId(2),
                name: "Orphan".to_string(),
                items: vec![orphan_item.clone()],
            },
        );
        let home = home_app_ids(&layout);
        assert!(home.contains(&direct));
        assert!(home.contains(&in_folder));
        assert!(home.contains(&docked));
        assert!(!home.contains(&orphan_item));
        assert!(!home.contains(&shortcut_owner));
        assert_eq!(home.len(), 3);
    }

    #[test]
    fn apps_profile_title_personal_letters_others_own_group() {
        // Primary profile groups by letter, whatever its id.
        assert_eq!(
            apps_profile_title(ProfileId(0), Some(true), false, false, "Profile 0".into()),
            None
        );
        assert_eq!(
            apps_profile_title(ProfileId(7), Some(true), false, false, "Profile 7".into()),
            None
        );
        // Non-primary: private/managed names win, else fallback.
        assert_eq!(
            apps_profile_title(ProfileId(12), Some(false), false, true, "Profile 12".into()),
            Some("Private Space".to_string())
        );
        assert_eq!(
            apps_profile_title(ProfileId(10), Some(false), true, false, "Profile 10".into()),
            Some("Work profile".to_string())
        );
        assert_eq!(
            apps_profile_title(
                ProfileId(11),
                Some(false),
                false,
                false,
                "Profile 11".into()
            ),
            Some("Profile 11".to_string())
        );
        // No profile list: PERSONAL is personal, flags name rest.
        assert_eq!(
            apps_profile_title(ProfileId::PERSONAL, None, false, false, "Profile 0".into()),
            None
        );
        assert_eq!(
            apps_profile_title(ProfileId(10), None, true, false, "Profile 10".into()),
            Some("Work profile".to_string())
        );
    }

    #[test]
    fn apps_pan_block_reasons_name_the_gate() {
        assert_eq!(
            apps_pan_block_reason(Some("modal overlay open"), false, 0.0, -100.0),
            "modal overlay open"
        );
        assert_eq!(
            apps_pan_block_reason(Some("drag"), false, 0.0, -100.0),
            "drag"
        );
        assert_eq!(
            apps_pan_block_reason(None, false, 0.0, -100.0),
            "no list under pan (modal/menu/drag state)"
        );
        assert_eq!(
            apps_pan_block_reason(None, true, 120.0, -40.0),
            "horizontal-dominant pan in Apps"
        );
        assert_eq!(
            apps_pan_block_reason(None, true, 10.0, -200.0),
            "none (list driven)"
        );
    }

    #[test]
    fn gesture_config_round_trip_and_defaults() {
        let config = GestureConfig {
            swipe_up: GestureAction::Notifications,
            swipe_down: GestureAction::None,
            double_tap_empty: GestureAction::OpenSettings,
            long_press_empty: GestureAction::AddWidget,
            ..GestureConfig::default()
        };
        assert_eq!(GestureConfig::decode_text(&config.encode_text()), config);
        // Standard launcher defaults (0.4.0).
        let default = GestureConfig::default();
        assert_eq!(default.swipe_up, GestureAction::OpenDrawer);
        assert_eq!(default.swipe_down, GestureAction::Notifications);
        assert_eq!(default.double_tap_empty, GestureAction::QuickAccess);
        assert_eq!(default.long_press_empty, GestureAction::HomeOptions);
        // Legacy "search" now maps to the real Search action
        // (Apps with search focused).
        assert_eq!(
            GestureConfig::decode_text("swipe_up=search\n").swipe_up,
            GestureAction::Search
        );
    }

    #[test]
    fn gesture_config_decode_ignores_unknown() {
        let config = GestureConfig::decode_text(
            "swipe_up=bogus\nfuture_key=drawer\nswipe_down=next-page\ngarbage line\n",
        );
        assert_eq!(config.swipe_up, GestureAction::OpenDrawer);
        assert_eq!(config.swipe_down, GestureAction::NextPage);
        assert_eq!(GestureAction::None.next(), GestureAction::OpenDrawer);
        assert_eq!(
            GestureAction::Sleep.next(),
            GestureAction::None,
            "cycle wraps"
        );
        assert!(is_synthetic(&settings_app()));
        assert!(is_synthetic(&apps_app()));
        assert!(is_synthetic(&quick_app()));
    }
    #[test]
    fn font_scale_clamp_is_safe() {
        assert_eq!(clamped_font_scale(1.0), 1.0);
        assert_eq!(clamped_font_scale(1.3), 1.3);
        assert_eq!(clamped_font_scale(2.0), 1.5);
        assert_eq!(clamped_font_scale(0.5), 0.85);
        assert_eq!(clamped_font_scale(0.0), 1.0);
        assert_eq!(clamped_font_scale(f32::NAN), 1.0);
        assert_eq!(clamped_font_scale(f32::INFINITY), 1.0);
    }

    #[test]
    fn widget_editor_snap_round_trips_grid_rects() {
        // 4x5 grid, 90x110 cells, grid top 100: col 1 row 2 span 2x2
        // syncs to x=16+90+4, y=100+220+4, w=172, h=212.
        let grid = GridSpec::default();
        assert_eq!(
            snap_widget_rect(grid, 90.0, 110.0, 100.0, 110.0, 324.0, 172.0, 212.0),
            (1, 2, 2, 2)
        );
        // Slight drags snap back; big drags move a cell.
        assert_eq!(
            snap_widget_rect(grid, 90.0, 110.0, 100.0, 130.0, 340.0, 172.0, 212.0),
            (1, 2, 2, 2)
        );
        assert_eq!(
            snap_widget_rect(grid, 90.0, 110.0, 100.0, 165.0, 324.0, 172.0, 212.0),
            (2, 2, 2, 2)
        );
        // Out-of-grid drags clamp inside; span clamps to remaining room.
        assert_eq!(
            snap_widget_rect(grid, 90.0, 110.0, 100.0, -500.0, 5000.0, 5000.0, 5000.0),
            (0, 4, 4, 1)
        );
        assert_eq!(
            snap_widget_rect(grid, 90.0, 110.0, 100.0, 290.0, 104.0, 262.0, 102.0),
            (3, 0, 1, 1)
        );
    }

    #[test]
    fn alias_text_parsing() {
        assert_eq!(
            parse_alias_text("mail, inbox ,, bank"),
            vec!["mail", "inbox", "bank"]
        );
        assert!(parse_alias_text("").is_empty());
        assert!(parse_alias_text(" , ,").is_empty());
    }

    #[test]
    fn backup_zip_entries_round_trip_and_refuse_unknown() {
        let entries = backup_zip_entries("{\"format\":\"rustyhome-export\"}", 123, 2);
        assert_eq!(entries.len(), 2);
        let spec = platform::encode_backup_zip_spec(&entries).unwrap();
        let parsed = platform::parse_backup_zip_spec(&spec).unwrap();
        assert_eq!(
            layout_text_from_backup_entries(&parsed).unwrap(),
            "{\"format\":\"rustyhome-export\"}"
        );
        // Unknown entry, foreign manifest, and missing layout refuse.
        let unknown = vec![
            ("manifest.json".to_string(), entries[0].1.clone()),
            ("evil.sh".to_string(), b"x".to_vec()),
            ("layout.json".to_string(), b"{}".to_vec()),
        ];
        assert!(layout_text_from_backup_entries(&unknown).is_err());
        let foreign = vec![
            (
                "manifest.json".to_string(),
                b"{\"format\":\"other\",\"version\":1}".to_vec(),
            ),
            ("layout.json".to_string(), b"{}".to_vec()),
        ];
        assert!(layout_text_from_backup_entries(&foreign).is_err());
        assert!(layout_text_from_backup_entries(&entries[..1]).is_err());
    }

    #[test]
    fn missing_apps_report_splits_absent_profiles() {
        let mut layout = Layout::new(GridSpec::default()).unwrap();
        let mail = AppId::new("a.mail", "a.mail.Main", ProfileId::PERSONAL).unwrap();
        let work = AppId::new("a.work", "a.work.Main", ProfileId(10)).unwrap();
        let gone = AppId::new("a.gone", "a.gone.Main", ProfileId::PERSONAL).unwrap();
        layout
            .place_app(Loc::Dock { slot: 0 }, mail.clone())
            .unwrap();
        layout
            .place_app(
                Loc::Home {
                    page: 0,
                    col: 0,
                    row: 0,
                },
                work,
            )
            .unwrap();
        layout
            .place_app(
                Loc::Home {
                    page: 0,
                    col: 1,
                    row: 0,
                },
                gone,
            )
            .unwrap();
        let installed: HashSet<AppId> = [mail].into_iter().collect();
        let present: HashSet<ProfileId> = [ProfileId::PERSONAL].into_iter().collect();
        let (report, missing) = missing_apps_report(&layout, &installed, &present);
        assert_eq!(missing, 2);
        assert!(report.contains("a.gone"), "{report}");
        assert!(report.contains("a.work (profile 10)"), "{report}");
        assert!(report.contains("kept in layout"), "{report}");
        let (empty, zero) = missing_apps_report(
            &layout,
            &referenced_apps(&layout).into_iter().collect(),
            &present,
        );
        assert_eq!(zero, 0);
        assert!(empty.is_empty());
    }

    #[test]
    fn topmost_modal_picks_one_layer_in_back_order() {
        assert_eq!(topmost_modal(ModalFlags::default()), None);
        // Menu over an open folder: only the menu renders, the
        // folder beneath is not traversable (G6).
        let flags = ModalFlags {
            menu: true,
            folder: true,
            ..Default::default()
        };
        assert_eq!(topmost_modal(flags), Some(ModalLayer::Menu));
        // Alias editor opened from that menu outranks both.
        let flags = ModalFlags {
            alias_editor: true,
            ..flags
        };
        assert_eq!(topmost_modal(flags), Some(ModalLayer::AliasEditor));
        // Folder alone, and home options over everything.
        let flags = ModalFlags {
            folder: true,
            ..Default::default()
        };
        assert_eq!(topmost_modal(flags), Some(ModalLayer::Folder));
        let flags = ModalFlags {
            agent_prompt: false,
            quick_menu: false,
            home_options: true,
            alias_editor: true,
            rebind_prompt: true,
            pin_prompt: true,
            widget_menu: true,
            menu: true,
            folder: true,
        };
        assert_eq!(topmost_modal(flags), Some(ModalLayer::HomeOptions));
        // Quick menu outranks home options, under the agent prompt.
        let flags = ModalFlags {
            quick_menu: true,
            ..flags
        };
        assert_eq!(topmost_modal(flags), Some(ModalLayer::QuickMenu));
        // The agent approval prompt outranks every other layer.
        let flags = ModalFlags {
            agent_prompt: true,
            quick_menu: false,
            ..flags
        };
        assert_eq!(topmost_modal(flags), Some(ModalLayer::AgentPrompt));
        let flags = ModalFlags {
            agent_prompt: false,
            home_options: false,
            alias_editor: false,
            ..flags
        };
        assert_eq!(topmost_modal(flags), Some(ModalLayer::RebindPrompt));
    }

    #[test]
    fn base64_decode_vectors() {
        assert_eq!(base64_decode("").unwrap(), b"");
        assert_eq!(base64_decode("TWFu").unwrap(), b"Man");
        assert_eq!(base64_decode("TWE=").unwrap(), b"Ma");
        assert_eq!(base64_decode("TQ==").unwrap(), b"M");
        assert_eq!(base64_decode("TWE").unwrap(), b"Ma");
        // URL-safe alphabet.
        assert_eq!(base64_decode("-_8=").unwrap(), vec![251, 255]);
        assert!(base64_decode("T*Fu").is_err());
        assert!(base64_decode("T").is_err());
        assert!(base64_decode("TQ==QQ").is_err());
        assert!(base64_decode("TQ===").is_err());
    }

    #[test]
    fn back_decision_layer_stack() {
        let home = BackState {
            screen: Some(Screen::Home),
            ..Default::default()
        };
        // Home root: Back never closes the launcher.
        assert_eq!(back_decision(home), BackAction::Noop);
        // Screen stack.
        assert_eq!(
            back_decision(BackState {
                screen: Some(Screen::Drawer),
                ..Default::default()
            }),
            BackAction::GoHome
        );
        assert_eq!(
            back_decision(BackState {
                screen: Some(Screen::Settings),
                ..Default::default()
            }),
            BackAction::GoHome
        );
        assert_eq!(
            back_decision(BackState {
                screen: Some(Screen::Widgets),
                ..Default::default()
            }),
            BackAction::GoSettings
        );
        assert_eq!(
            back_decision(BackState {
                screen: Some(Screen::OverridePicker),
                ..Default::default()
            }),
            BackAction::GoSettings
        );
        // Diagnostics is a Settings sub-screen: Back returns there.
        assert_eq!(
            back_decision(BackState {
                screen: Some(Screen::Diagnostics),
                ..Default::default()
            }),
            BackAction::GoSettings
        );
        // Quick menu closes before the screen underneath moves.
        assert_eq!(
            back_decision(BackState {
                quick_menu: true,
                screen: Some(Screen::Drawer),
                ..Default::default()
            }),
            BackAction::CloseQuickMenu
        );
        // Agent prompt denies first, over everything.
        assert_eq!(
            back_decision(BackState {
                agent_pending: true,
                menu: true,
                open_folder: true,
                screen: Some(Screen::Settings),
                ..Default::default()
            }),
            BackAction::DenyAgentPrompt
        );
        // Menu over folder: close the menu, folder stays.
        assert_eq!(
            back_decision(BackState {
                menu: true,
                open_folder: true,
                ..home
            }),
            BackAction::CloseMenu
        );
        // Folder rename cancels before the folder closes.
        assert_eq!(
            back_decision(BackState {
                rename_folder: true,
                open_folder: true,
                ..home
            }),
            BackAction::CancelFolderRename
        );
        assert_eq!(
            back_decision(BackState {
                open_folder: true,
                ..home
            }),
            BackAction::CloseFolder
        );
        // Dialogs/prompts and the widget editor cancel in place,
        // even over a non-home screen.
        for (state, expected) in [
            (
                BackState {
                    home_options: true,
                    ..home
                },
                BackAction::CloseHomeOptions,
            ),
            (
                BackState {
                    widget_editor: true,
                    ..home
                },
                BackAction::CancelWidgetEditor,
            ),
            (
                BackState {
                    alias_editor: true,
                    screen: Some(Screen::Drawer),
                    ..Default::default()
                },
                BackAction::CloseAliasEditor,
            ),
            (
                BackState {
                    rebind_prompt: true,
                    ..home
                },
                BackAction::DeferRebindPrompt,
            ),
            (
                BackState {
                    pin_prompt: true,
                    ..home
                },
                BackAction::DeclinePinPrompt,
            ),
            (
                BackState {
                    widget_menu: true,
                    ..home
                },
                BackAction::CloseWidgetMenu,
            ),
            (
                BackState {
                    drag: true,
                    screen: Some(Screen::Drawer),
                    ..Default::default()
                },
                BackAction::CancelDrag,
            ),
        ] {
            assert_eq!(back_decision(state), expected);
        }
    }

    fn assert_approx(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() < 0.01,
            "expected {expected}, got {actual}"
        );
    }

    #[test]
    fn popup_placement_below_anchor_clamps_to_edges() {
        // Top-left home icon: popup below it, clamped to the
        // left margin instead of centring off-screen.
        let anchor = AnchorRect {
            x: 16.0,
            y: 100.0,
            w: 92.0,
            h: 110.0,
        };
        let p = popup_placement(Some(anchor), (400.0, 800.0), 24.0, 16.0, 300.0);
        assert_approx(p.w, POPUP_W);
        assert_approx(p.x, POPUP_MARGIN);
        assert_approx(p.top.unwrap(), 218.0);
        assert_eq!(p.bottom, None);
        assert_approx(p.max_h, 496.0); // 62% of 800
                                       // Right-edge icon: clamped to the right margin.
        let anchor = AnchorRect { x: 292.0, ..anchor };
        let p = popup_placement(Some(anchor), (400.0, 800.0), 24.0, 16.0, 300.0);
        assert_approx(p.x, 400.0 - POPUP_MARGIN - POPUP_W);
        // Middle icon: centred on the icon.
        let anchor = AnchorRect { x: 154.0, ..anchor };
        let p = popup_placement(Some(anchor), (400.0, 800.0), 24.0, 16.0, 300.0);
        assert_approx(p.x, 200.0 - POPUP_W / 2.0);
    }

    #[test]
    fn popup_placement_flips_above_dock_and_low_icons() {
        // Dock icon at the bottom: popup above it, anchored by
        // its bottom edge so a short menu hugs the dock.
        let dock = AnchorRect {
            x: 154.0,
            y: 680.0,
            w: 92.0,
            h: 96.0,
        };
        let p = popup_placement(Some(dock), (400.0, 800.0), 24.0, 16.0, 300.0);
        assert_eq!(p.top, None);
        assert_approx(p.bottom.unwrap(), 800.0 - (680.0 - POPUP_GAP));
        assert_approx(p.max_h, 496.0);
        // Bounds rect sits above the dock.
        let bounds = p.bounds(800.0);
        assert!(bounds.contains((200.0, 300.0)));
        assert!(!bounds.contains((200.0, 700.0)));
        // Low grid icon where the estimate fits above but not
        // below also flips.
        let low = AnchorRect {
            x: 154.0,
            y: 500.0,
            w: 92.0,
            h: 90.0,
        };
        let p = popup_placement(Some(low), (400.0, 800.0), 24.0, 16.0, 400.0);
        assert_eq!(p.top, None);
        assert!(p.bottom.is_some());
        // When neither side fits the estimate, the roomier side
        // wins and max_h shrinks to the available space (the
        // menu scrolls inside).
        let mid = AnchorRect { y: 350.0, ..low };
        let p = popup_placement(Some(mid), (400.0, 800.0), 24.0, 16.0, 900.0);
        assert_approx(p.top.unwrap(), 448.0);
        assert_approx(p.max_h, 772.0 - 448.0);
    }

    #[test]
    fn popup_placement_centres_without_anchor_or_room() {
        // Screen-reader opening from drawer/folder: centred.
        let p = popup_placement(None, (400.0, 800.0), 24.0, 16.0, 300.0);
        assert_approx(p.x, 200.0 - POPUP_W / 2.0);
        assert_approx(p.top.unwrap(), 250.0);
        assert_eq!(p.bottom, None);
        // Widget spanning most of the screen: no usable room
        // beside it, so the popup centres over it.
        let big_widget = AnchorRect {
            x: 16.0,
            y: 100.0,
            w: 368.0,
            h: 560.0,
        };
        let p = popup_placement(Some(big_widget), (400.0, 800.0), 24.0, 16.0, 300.0);
        assert_approx(p.top.unwrap(), 250.0);
        assert_approx(p.x, 200.0 - POPUP_W / 2.0);
    }

    #[test]
    fn popup_placement_small_viewport_and_insets() {
        // Narrow phone: width shrinks to the margins, height
        // cap follows the viewport fraction.
        let anchor = AnchorRect {
            x: 114.0,
            y: 40.0,
            w: 92.0,
            h: 80.0,
        };
        let p = popup_placement(Some(anchor), (320.0, 480.0), 0.0, 0.0, 400.0);
        assert_approx(p.w, 320.0 - 2.0 * POPUP_MARGIN);
        assert_approx(p.x, POPUP_MARGIN);
        assert_approx(p.max_h, 480.0 * POPUP_MAX_H_FRAC);
        assert_approx(p.top.unwrap(), 128.0);
        // Anchor below the visible area with a large bottom
        // inset: the card's bottom edge stays above the inset.
        let offscreen = AnchorRect {
            x: 154.0,
            y: 900.0,
            w: 92.0,
            h: 90.0,
        };
        let p = popup_placement(Some(offscreen), (400.0, 800.0), 100.0, 50.0, 300.0);
        assert_eq!(p.top, None);
        assert_approx(p.bottom.unwrap(), 62.0); // 50 inset + 12 margin
                                                // Degenerate inputs never panic and still place a card.
        let nan_anchor = AnchorRect {
            x: f32::NAN,
            y: 0.0,
            w: 10.0,
            h: 10.0,
        };
        let p = popup_placement(
            Some(nan_anchor),
            (f32::NAN, f32::NAN),
            f32::NAN,
            f32::NAN,
            f32::NAN,
        );
        assert_approx(p.w, POPUP_W);
        assert!(p.top.is_some());
        assert!(p.max_h > 0.0);
    }

    #[test]
    fn scrim_tap_dismisses_only_after_opening_press() {
        let opened = Instant::now();
        // The opening press went down before the overlay opened:
        // its release must not dismiss.
        assert!(!scrim_tap_dismisses(Some(opened), Some(opened)));
        assert!(!scrim_tap_dismisses(
            Some(opened + Duration::from_millis(450)),
            Some(opened)
        ));
        // A fresh tap after opening dismisses.
        assert!(scrim_tap_dismisses(
            Some(opened),
            Some(opened + Duration::from_millis(1))
        ));
        // No recorded press (screen-reader activation) or no
        // recorded open: dismiss is allowed.
        assert!(scrim_tap_dismisses(Some(opened), None));
        assert!(scrim_tap_dismisses(None, Some(opened)));
        assert!(scrim_tap_dismisses(None, None));
    }

    #[test]
    fn popup_layers_are_context_menus_only() {
        // Converted to anchored popups.
        assert!(is_popup_layer(ModalLayer::Menu));
        assert!(is_popup_layer(ModalLayer::WidgetMenu));
        assert!(is_popup_layer(ModalLayer::HomeOptions));
        // Kept as sheets/dialogs: large list and decisions.
        assert!(!is_popup_layer(ModalLayer::Folder));
        assert!(!is_popup_layer(ModalLayer::AgentPrompt));
        assert!(!is_popup_layer(ModalLayer::AliasEditor));
        assert!(!is_popup_layer(ModalLayer::RebindPrompt));
        assert!(!is_popup_layer(ModalLayer::PinPrompt));
    }

    #[test]
    fn long_press_root_routing_after_menu_modal() {
        // Claiming cell canvas: key match routes, mismatch does not.
        assert!(long_press_routes(true, "app:x", "app:x"));
        assert!(!long_press_routes(true, "app:x", "app:y"));
        // Root canvas (kind None, key "empty") routes to whatever
        // is claimed — the menu modal un-rendered the cell canvas,
        // so this is the only Moved/Ended path on device.
        assert!(long_press_routes(false, "app:x", "empty"));
        assert!(long_press_routes(false, "empty", "empty"));
    }

    #[test]
    fn drag_pan_logic() {
        assert!(!drag_should_start(0.0, 0.0));
        assert!(!drag_should_start(18.0, 0.0));
        assert!(drag_should_start(19.0, 0.0));
        assert!(drag_should_start(13.0, 13.0));
        assert_eq!(
            drag_pos_from_pan((100.0, 200.0), 30.0, -50.0),
            (130.0, 150.0)
        );
        assert_eq!(drag_pos_from_pan((100.0, 200.0), 0.0, 0.0), (100.0, 200.0));
    }

    #[test]
    fn filter_matches_normalized_tokens() {
        assert!(filter_matches("", &["anything"]));
        assert!(filter_matches("  ", &["anything"]));
        assert!(filter_matches("clock", &["Clock", "com.example.clock"]));
        assert!(filter_matches(
            "CLOCK widget",
            &["Clock widget", "com.example"]
        ));
        assert!(filter_matches("zegar", &["Zegar \u{2014} widget"]));
        // Diacritic folding like Apps search (Polish first-class).
        assert!(filter_matches("lodz", &["\u{141}\u{f3}d\u{17a}"]));
        assert!(!filter_matches("clock missing", &["Clock", "com.example"]));
        assert!(!filter_matches("xyz", &["Clock"]));
    }

    #[test]
    fn shell_prefs_round_trip_and_defaults() {
        // Default is motion as before (G15 setting, opt-in);
        // Settings icons are on by default; no group collapsed.
        assert!(!ShellPrefs::default().reduce_motion);
        assert!(ShellPrefs::default().settings_icons);
        assert!(ShellPrefs::default().collapsed_groups.is_empty());
        let prefs = ShellPrefs {
            reduce_motion: true,
            settings_icons: false,
            collapsed_groups: [
                AppsGroupKey::Home,
                AppsGroupKey::Letter('a'),
                AppsGroupKey::Letter('#'),
                AppsGroupKey::Profile(ProfileId(10)),
            ]
            .into_iter()
            .collect(),
            apps_mode: AppsDisplayMode::Usage,
            ..ShellPrefs::default()
        };
        assert_eq!(ShellPrefs::decode(&prefs.encode()), prefs);
        assert_eq!(
            ShellPrefs::default().apps_mode,
            AppsDisplayMode::Alphabetical
        );
        assert_eq!(
            ShellPrefs::decode("apps_mode=bogus\n").apps_mode,
            AppsDisplayMode::Alphabetical
        );
        assert!(ShellPrefs::decode("reduce_motion=true\n").reduce_motion);
        // Old files without the keys keep icons on, all expanded.
        let old = ShellPrefs::decode("reduce_motion=1\n");
        assert!(old.settings_icons);
        assert!(old.collapsed_groups.is_empty());
        assert!(!ShellPrefs::decode("settings_icons=0\n").settings_icons);
        // Unknown keys/values keep defaults, never guess.
        assert!(!ShellPrefs::decode("future=1\nreduce_motion=bogus\n").reduce_motion);
        assert!(!ShellPrefs::decode("").reduce_motion);
    }

    #[test]
    fn shell_prefs_collapsed_groups_decode_defensively() {
        // Duplicates collapse; malformed/foreign ids drop.
        let prefs = ShellPrefs::decode(
            "collapsed_group=home\ncollapsed_group=home\n\
             collapsed_group=letter-62\ncollapsed_group=bogus\n\
             collapsed_group=profile--1\ncollapsed_group=search-apps\n",
        );
        assert_eq!(
            prefs.collapsed_groups,
            [AppsGroupKey::Home, AppsGroupKey::Letter('b')]
                .into_iter()
                .collect()
        );
        // A hostile file cannot grow the set past the cap.
        let mut text = String::new();
        for profile in 0..(MAX_COLLAPSED_GROUPS + 50) {
            text.push_str(&format!("collapsed_group=profile-{profile}\n"));
        }
        assert_eq!(
            ShellPrefs::decode(&text).collapsed_groups.len(),
            MAX_COLLAPSED_GROUPS
        );
    }

    #[test]
    fn shell_prefs_low_end_quick_round_trip() {
        let prefs = ShellPrefs {
            low_end: true,
            quick_pins: vec![
                "cmd:quick_torch".into(),
                "app:0:com.example.app/com.example.app.Main".into(),
            ],
            quick_gesture: QuickGesture::DoubleTap,
            ..ShellPrefs::default()
        };
        assert_eq!(ShellPrefs::decode(&prefs.encode()), prefs);
        // Old file: defaults (low-end off, default pins, no gesture).
        let old = ShellPrefs::decode("reduce_motion=1\n");
        assert!(!old.low_end);
        assert_eq!(old.quick_pins, default_quick_pins());
        assert_eq!(old.quick_gesture, QuickGesture::Off);
        // User removed every pin: stays empty, defaults do not return.
        assert!(ShellPrefs::decode("quick_pins_set=1\n")
            .quick_pins
            .is_empty());
        // Hostile/corrupt pins drop; duplicates collapse; cap holds.
        let decoded = ShellPrefs::decode(
            "quick_pins_set=1\nquick_pin=cmd:quick_torch\nquick_pin=cmd:quick_torch\n\
             quick_pin=cmd:rm_rf\nquick_pin=app:-1:com.x/com.x.Main\nquick_pin=garbage\n",
        );
        assert_eq!(decoded.quick_pins, vec!["cmd:quick_torch".to_string()]);
        let mut text = String::from("quick_pins_set=1\n");
        for i in 0..(MAX_QUICK_PINS + 5) {
            text.push_str(&format!(
                "quick_pin=app:0:com.example{i}/com.example{i}.Main\n"
            ));
        }
        assert_eq!(ShellPrefs::decode(&text).quick_pins.len(), MAX_QUICK_PINS);
        assert_eq!(
            ShellPrefs::decode("quick_gesture=bogus\n").quick_gesture,
            QuickGesture::Off
        );
    }

    #[test]
    fn quick_pin_ids_round_trip() {
        let app = AppId::new("com.example.app", "com.example.app.Main", ProfileId(10)).unwrap();
        assert_eq!(quick_pin_app_id(&app_quick_pin_id(&app)), Some(app));
        assert!(valid_quick_pin("cmd:open_settings_page:main"));
        assert!(!valid_quick_pin("cmd:open_settings_page:wifi"));
        assert_eq!(quick_pin_app_id("cmd:quick_torch"), None);
        assert_eq!(default_quick_pins().len(), 5);
    }

    #[test]
    fn search_actions_calculation() {
        let actions = search_actions("2+3*4");
        assert_eq!(actions[0].label, "= 14");
        assert_eq!(actions[0].command, "copy_text:14");
        assert_eq!(actions[1].command, "quick_calculator");
        assert_eq!(search_actions("(2+3)*4")[0].label, "= 20");
        assert_eq!(search_actions("10/4")[0].label, "= 2.5");
        assert_eq!(search_actions("2^10")[0].label, "= 1024");
        assert_eq!(search_actions("50%")[0].label, "= 0.5");
        assert_eq!(search_actions("1,5+1,5")[0].label, "= 3");
        // Not calculations: bare number, division by zero, app names.
        assert!(search_actions("42").is_empty());
        assert!(search_actions("1/0").is_empty());
        assert!(search_actions("calculator").is_empty());
        assert!(search_actions("2+").is_empty());
    }

    #[test]
    fn search_actions_units() {
        assert_eq!(search_actions("5 km to mi")[0].label, "5 km = 3.106856 mi");
        assert_eq!(
            search_actions("100f to c")[0].label,
            "100 °F = 37.777778 °C"
        );
        assert_eq!(search_actions("2 kg lb")[0].command, "copy_text:4.409245");
        // Default counterpart.
        assert!(search_actions("5 km")[0].label.ends_with(" mi"));
        // Mismatched dimensions / unknown units are app searches.
        assert!(search_actions("5 km to kg").is_empty());
        assert!(search_actions("5 parsecs").is_empty());
    }

    #[test]
    fn search_actions_keywords() {
        assert_eq!(search_actions("timer 5m")[0].command, "set_timer:300");
        assert_eq!(search_actions("timer 1h30m")[0].command, "set_timer:5400");
        assert_eq!(search_actions("timer")[0].command, "set_timer");
        assert_eq!(search_actions("alarm 7:30")[0].command, "set_alarm:07:30");
        assert_eq!(search_actions("alarm 7pm")[0].command, "set_alarm:19:00");
        assert_eq!(
            search_actions("settings gestures")[0].command,
            "open_settings_page:gestures"
        );
        assert_eq!(
            search_actions("settings")[0].command,
            "open_settings_page:main"
        );
        assert_eq!(
            search_actions("search rustyhome")[0].command,
            "web_search:rustyhome"
        );
        assert_eq!(search_actions("torch")[0].command, "quick_torch");
        // Prefixes of keywords and ordinary names stay app searches.
        assert!(search_actions("timers").is_empty());
        assert!(search_actions("settingsapp").is_empty());
        assert!(search_actions("firefox").is_empty());
        assert!(search_actions("").is_empty());
    }

    #[test]
    fn fallback_tile_initial_and_color_are_deterministic() {
        assert_eq!(fallback_initial("Firefox"), "F");
        assert_eq!(fallback_initial("  łódź"), "Ł");
        assert_eq!(fallback_initial(""), "?");
        assert_eq!(
            fallback_tile_color("com.example/.Main"),
            fallback_tile_color("com.example/.Main")
        );
    }

    #[test]
    fn low_end_hint_only_when_slow_and_off() {
        assert!(low_end_hint(40.0, false));
        assert!(!low_end_hint(40.0, true));
        assert!(!low_end_hint(16.0, false));
        assert!(!low_end_hint(0.0, false));
    }

    #[test]
    fn drawer_section_summary_breaks_down_sections() {
        // Browse names the group count and collapse affordance.
        assert_eq!(
            drawer_section_summary(false, 42, 0, 0, 9, ""),
            "42 apps in 9 groups · tap a group to collapse"
        );
        // A single group needs no group chrome in the summary.
        assert_eq!(
            drawer_section_summary(false, 3, 0, 0, 1, ""),
            "3 apps · long-press for options"
        );
        // Search is flat: groups never mentioned, breakdown by
        // kind instead.
        assert_eq!(
            drawer_section_summary(true, 5, 2, 1, 0, ""),
            "8 results · 5 apps, 2 shortcuts, 1 folder"
        );
        // Zero sections omitted; singulars handled.
        assert_eq!(
            drawer_section_summary(true, 1, 0, 0, 0, " · a profile is paused"),
            "1 result · 1 app · a profile is paused"
        );
        assert_eq!(drawer_section_summary(true, 0, 0, 0, 0, ""), "No results");
    }

    #[test]
    fn drag_edge_hint_and_armed_zones() {
        // Middle of the screen: no affordance.
        assert_eq!(drag_edge(200.0, 400.0, 1, 3), None);
        // Hint zone (24..56): visible but not armed.
        let edge = drag_edge(40.0, 400.0, 1, 3).unwrap();
        assert!(edge.left && !edge.armed);
        assert_eq!(edge.label, "Keep dragging to the edge for page 1 of 3");
        // Drop zone (<24, matching finish_drop): armed.
        let edge = drag_edge(10.0, 400.0, 1, 3).unwrap();
        assert!(edge.left && edge.armed);
        assert_eq!(edge.label, "Release for page 1 of 3");
        // First page has nowhere to go.
        let edge = drag_edge(10.0, 400.0, 0, 3).unwrap();
        assert_eq!(edge.label, "Already on the first page");
        // Right edge: next page, then new page past the last.
        let edge = drag_edge(390.0, 400.0, 0, 3).unwrap();
        assert!(!edge.left && edge.armed);
        assert_eq!(edge.label, "Release for page 2 of 3");
        let edge = drag_edge(390.0, 400.0, 2, 3).unwrap();
        assert_eq!(edge.label, "Release to add a new page");
        let edge = drag_edge(360.0, 400.0, 2, 3).unwrap();
        assert!(!edge.armed);
        assert_eq!(edge.label, "Keep dragging to the edge to add a new page");
        // Degenerate inputs never panic or arm.
        assert_eq!(drag_edge(f32::NAN, 400.0, 0, 3), None);
        assert_eq!(drag_edge(10.0, 80.0, 0, 3), None);
        assert_eq!(drag_edge(10.0, 400.0, 0, 0), None);
        // Stale page index clamps instead of mislabelling.
        let edge = drag_edge(390.0, 400.0, 9, 3).unwrap();
        assert_eq!(edge.label, "Release to add a new page");
    }

    fn profile_info(
        profile_id: i32,
        is_private: bool,
        is_quiet: bool,
        is_locked: bool,
        is_entrypoint_hidden: bool,
    ) -> platform::ProfileInfo {
        platform::ProfileInfo {
            profile_id,
            profile_serial: profile_id as i64 + 100,
            is_managed: false,
            is_quiet,
            is_primary: profile_id == 0,
            is_private,
            is_locked,
            is_entrypoint_hidden,
        }
    }

    #[test]
    fn profile_row_hidden_only_when_locked_and_entrypoint_hidden() {
        // Locked + entrypoint hidden: no row at all.
        assert!(!profile_row_visible(&profile_info(
            12, true, true, true, true
        )));
        // Locked with a visible entrypoint: row is the unlock path.
        assert!(profile_row_visible(&profile_info(
            12, true, true, true, false
        )));
        // Unlocked private, paused work, personal: rows shown.
        assert!(profile_row_visible(&profile_info(
            12, true, false, false, true
        )));
        assert!(profile_row_visible(&profile_info(
            10, false, true, false, false
        )));
        assert!(profile_row_visible(&profile_info(
            0, false, false, false, false
        )));
    }

    fn sweep_entry(
        app_key: &str,
        id: &str,
        package: &str,
        profile_id: i32,
    ) -> platform::ShortcutEntry {
        platform::ShortcutEntry {
            app_key: app_key.into(),
            id: id.into(),
            label: format!("{package} {id}"),
            app_label: package.into(),
            package: package.into(),
            profile_id,
            profile_serial: profile_id as i64 + 100,
            rank: 0,
            is_dynamic: true,
            is_manifest: false,
            is_pinned: false,
            is_managed: false,
            is_private: profile_id == 12,
        }
    }

    #[test]
    fn sweep_entries_resolve_dedupe_and_drop_locked_or_quiet() {
        let mail = AppId::new("a.mail", "a.mail.Main", ProfileId::PERSONAL).unwrap();
        let work = AppId::new("a.work", "a.work.Main", ProfileId(10)).unwrap();
        let mut apps: HashMap<AppId, AppInfo> = HashMap::new();
        let mut info = synthetic_info("Mail");
        info.key = "a.mail/a.mail.Main@100".into();
        apps.insert(mail.clone(), info);
        let mut info = synthetic_info("Work");
        info.key = "a.work/a.work.Main@110".into();
        info.quiet = true;
        apps.insert(work.clone(), info);
        let profiles = vec![
            profile_info(0, false, false, false, false),
            profile_info(10, false, true, false, false), // paused work
            profile_info(12, true, true, true, true),    // locked private
        ];
        let sweep = vec![
            // Exact app-key match.
            sweep_entry("a.mail/a.mail.Main@100", "compose", "a.mail", 0),
            // Duplicate (app_key, id): dropped.
            sweep_entry("a.mail/a.mail.Main@100", "compose", "a.mail", 0),
            // Package+profile fallback (different activity key).
            sweep_entry("a.mail/a.mail.Other@100", "search", "a.mail", 0),
            // Paused work profile: out of search until unpaused.
            sweep_entry("a.work/a.work.Main@110", "chat", "a.work", 10),
            // Locked private profile, app not enumerated: dropped.
            sweep_entry("a.secret/a.secret.Main@112", "vault", "a.secret", 12),
            // Unknown package: dropped.
            sweep_entry("a.gone/a.gone.Main@100", "x", "a.gone", 0),
        ];
        // A pinned placement already seen wins over the sweep row.
        let mut seen: HashSet<(AppId, String)> =
            [(mail.clone(), "search".to_string())].into_iter().collect();
        let entries = sweep_search_entries(&sweep, &apps, &profiles, &mut seen);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].app, mail);
        assert_eq!(entries[0].shortcut_id, "compose");
    }

    fn feed_provider(package: &str) -> platform::FeedProvider {
        platform::FeedProvider {
            package: package.to_string(),
            class: format!("{package}.OverlayService"),
            label: package.to_string(),
            api_version: 7,
        }
    }

    #[test]
    fn feed_provider_refresh_when_unloaded_or_selected_missing() {
        let providers = vec![feed_provider("com.example.feed")];
        // Never loaded: empty list means unknown, must refresh.
        assert!(feed_needs_provider_refresh(
            false,
            &[],
            platform::DEFAULT_FEED_PACKAGE
        ));
        // Loaded but selected absent from a non-empty stale list
        // (installed after an earlier refresh): must refresh.
        assert!(feed_needs_provider_refresh(
            true,
            &providers,
            platform::DEFAULT_FEED_PACKAGE
        ));
        // Loaded and selected present: cache is usable.
        assert!(!feed_needs_provider_refresh(
            true,
            &providers,
            "com.example.feed"
        ));
    }

    #[test]
    fn feed_open_queues_until_connected() {
        assert_eq!(
            feed_open_action(false, false, false),
            FeedOpenAction::Unavailable
        );
        // Bind started, onServiceConnected not yet fired: queue,
        // never drop (first swipe after start/update).
        assert_eq!(
            feed_open_action(true, true, false),
            FeedOpenAction::QueueUntilConnected
        );
        assert_eq!(
            feed_open_action(true, false, false),
            FeedOpenAction::QueueUntilConnected
        );
        assert_eq!(feed_open_action(true, true, true), FeedOpenAction::OpenNow);
    }

    #[test]
    fn feed_status_line_never_claims_not_installed_before_load() {
        let line = feed_status_line(
            Some(platform::DEFAULT_FEED_PACKAGE),
            false,
            &[],
            "",
            false,
            false,
            None,
            None,
        );
        assert!(line.contains("checking"), "{line}");
        assert!(!line.contains("not installed"), "{line}");
        // Loaded, absent: now "not installed" is accurate.
        let line = feed_status_line(
            Some(platform::DEFAULT_FEED_PACKAGE),
            true,
            &[],
            "",
            false,
            false,
            None,
            Some("not_installed"),
        );
        assert!(line.contains("not installed"), "{line}");
        assert!(line.contains("last failure stage: not_installed"), "{line}");
        // Installed + bound + connected, with queued open + error.
        let providers = vec![feed_provider(platform::DEFAULT_FEED_PACKAGE)];
        let line = feed_status_line(
            Some(platform::DEFAULT_FEED_PACKAGE),
            true,
            &providers,
            platform::DEFAULT_FEED_PACKAGE,
            true,
            true,
            Some("provider process died"),
            Some("provider_died"),
        );
        assert!(line.contains("installed, selected and connected"), "{line}");
        assert!(line.contains("open queued"), "{line}");
        assert!(line.contains("last error: provider process died"), "{line}");
        assert!(line.contains("last failure stage: provider_died"), "{line}");
        // Binding in flight and Off.
        let line = feed_status_line(
            Some(platform::DEFAULT_FEED_PACKAGE),
            true,
            &providers,
            platform::DEFAULT_FEED_PACKAGE,
            false,
            false,
            None,
            None,
        );
        assert!(line.contains("binding"), "{line}");
        assert!(
            feed_status_line(None, true, &providers, "", false, false, None, None).contains("Off")
        );
    }

    #[test]
    fn feed_failure_reasons_are_specific() {
        assert!(feed_failure_reason("feed_failed", Some("null_binding")).contains("null binding"));
        assert!(feed_failure_reason("feed_failed", Some("attach")).contains("attach"));
        assert!(feed_failure_reason("feed_failed", Some("connect")).contains("connecting"));
        assert!(feed_failure_reason("feed_died", Some("dev.rustyhome.feed")).contains("died"));
        assert!(
            feed_failure_reason("feed_disconnected", Some("dev.rustyhome.feed"))
                .contains("disconnected")
        );
        assert!(feed_failure_reason("feed_failed", Some("reattach")).contains("re-attach"));
        assert!(
            feed_failure_reason("feed_failed", Some("connect_timeout")).contains("did not connect")
        );
    }

    #[test]
    fn feed_failure_stages_are_named() {
        assert_eq!(
            feed_failure_stage("feed_failed", Some("null_binding")),
            "null_binding"
        );
        assert_eq!(feed_failure_stage("feed_failed", Some("attach")), "attach");
        assert_eq!(
            feed_failure_stage("feed_died", Some("dev.rustyhome.feed")),
            "provider_died"
        );
        assert_eq!(
            feed_failure_stage("feed_disconnected", Some("dev.rustyhome.feed")),
            "disconnected"
        );
        assert_eq!(feed_failure_stage("feed_failed", None), "provider_failed");
    }

    #[test]
    fn feed_connect_timeout_bounds_the_wait() {
        assert!(!feed_connect_timed_out(None));
        assert!(!feed_connect_timed_out(Some(Duration::from_secs(1))));
        assert!(feed_connect_timed_out(Some(FEED_CONNECT_TIMEOUT)));
        assert!(feed_connect_timed_out(Some(Duration::from_secs(60))));
    }

    #[test]
    fn feed_fallback_decision_degrades_visibly() {
        // Explicit "Open feed now" waiting on a dead panel:
        // open the provider's own activity.
        assert_eq!(
            feed_fallback_decision(true, true, true),
            FeedFallback::OpenApp
        );
        // Swipe / open panel failure: offer it in the hint.
        assert_eq!(
            feed_fallback_decision(false, true, true),
            FeedFallback::OfferHint
        );
        // Background eager-bind death: status only, no popup.
        assert_eq!(
            feed_fallback_decision(false, false, true),
            FeedFallback::StatusOnly
        );
        // Never launch an app that is not installed; the hint
        // explains install instead.
        assert_eq!(
            feed_fallback_decision(true, true, false),
            FeedFallback::OfferHint
        );
        assert_eq!(
            feed_fallback_decision(false, false, false),
            FeedFallback::StatusOnly
        );
    }

    #[test]
    fn feed_status_attach_is_not_open() {
        // Canonical overlayStatusChanged(1) = attached/present.
        // It must never be read as "panel open" (that poisoned
        // the first swipe / cancelled queued opens).
        assert_eq!(feed_status_effect(1), FeedStatusEffect::Present);
        assert_eq!(feed_status_effect(3), FeedStatusEffect::Present);
        assert_eq!(feed_status_effect(0), FeedStatusEffect::Absent);
        assert_eq!(feed_status_effect(2), FeedStatusEffect::Absent);
    }

    #[test]
    fn feed_open_comes_from_progress_endpoints() {
        // Fully open endpoint opens; intermediate does nothing.
        assert_eq!(feed_open_from_progress(0.0, 1.0), Some(true));
        assert_eq!(feed_open_from_progress(0.0, 0.5), None);
        assert_eq!(feed_open_from_progress(1.0, 0.5), None);
        // Close transition only after the panel was up.
        assert_eq!(feed_open_from_progress(1.0, 0.0), Some(false));
        assert_eq!(feed_open_from_progress(0.8, 0.0), Some(false));
        // Attach-time progress 0 (previous also 0) must not
        // cancel a just-requested/queued open.
        assert_eq!(feed_open_from_progress(0.0, 0.0), None);
    }

    #[test]
    fn feed_open_pan_only_leftward_closes() {
        assert!(feed_open_pan_closes(-100.0, 10.0));
        assert!(!feed_open_pan_closes(-100.0, 90.0)); // vertical scroll
        assert!(!feed_open_pan_closes(100.0, 0.0)); // opening direction
        assert!(!feed_open_pan_closes(-40.0, 0.0)); // below threshold
        assert!(!feed_open_pan_closes(0.0, -120.0)); // swipe up
    }

    #[test]
    fn pan_decision_home_gestures_and_pages() {
        let up = GestureAction::OpenDrawer;
        let down = GestureAction::Notifications;
        // Swipe up / down fire the configured actions.
        assert_eq!(
            pan_decision(true, false, false, 0.0, -80.0, 0.0, up, down),
            Some(PanAction::Gesture(GestureAction::OpenDrawer))
        );
        assert_eq!(
            pan_decision(true, false, false, 0.0, 80.0, 0.0, up, down),
            Some(PanAction::Gesture(GestureAction::Notifications))
        );
        // Horizontal pans turn pages.
        assert_eq!(
            pan_decision(true, false, false, -60.0, 0.0, 0.0, up, down),
            Some(PanAction::NextPage)
        );
        assert_eq!(
            pan_decision(true, false, false, 60.0, 0.0, 0.0, up, down),
            Some(PanAction::PreviousPage)
        );
        // Below threshold / diagonal-ambiguous: nothing.
        assert_eq!(
            pan_decision(true, false, false, 0.0, -40.0, 0.0, up, down),
            None
        );
        assert_eq!(
            pan_decision(true, false, false, -40.0, 0.0, 0.0, up, down),
            None
        );
        // Action set to Nothing: vertical pan does not fall
        // through to a page turn.
        assert_eq!(
            pan_decision(
                true,
                false,
                false,
                0.0,
                -80.0,
                0.0,
                GestureAction::None,
                down
            ),
            None
        );
        // List screens never hijack pans.
        assert_eq!(
            pan_decision(false, false, false, 0.0, -200.0, 0.0, up, down),
            None
        );
    }

    #[test]
    fn pan_decision_drawer_close_only_at_top() {
        let up = GestureAction::OpenDrawer;
        let down = GestureAction::Notifications;
        // At the top from the start, deliberate overscroll closes.
        assert_eq!(
            pan_decision(false, true, true, 0.0, 120.0, 120.0, up, down),
            Some(PanAction::CloseDrawer)
        );
        // Scrolled list: pull-down is list scrolling, not close,
        // however much overscroll accumulates after reaching top.
        assert_eq!(
            pan_decision(false, true, false, 0.0, 400.0, 200.0, up, down),
            None
        );
        // Total travel past the threshold is not enough: only
        // overscroll past the top counts (pan scrolled up first,
        // then back: dy large, overscroll small).
        assert_eq!(
            pan_decision(false, true, true, 0.0, 300.0, 40.0, up, down),
            None
        );
        // Upward pans in Apps scroll the list, never close.
        assert_eq!(
            pan_decision(false, true, true, 0.0, -120.0, 0.0, up, down),
            None
        );
        // Short overscroll does not close.
        assert_eq!(
            pan_decision(false, true, true, 0.0, 60.0, 60.0, up, down),
            None
        );
        // Horizontal-dominant pans are ignored in Apps.
        assert_eq!(
            pan_decision(false, true, true, 200.0, 120.0, 120.0, up, down),
            None
        );
    }

    #[test]
    fn list_scroll_offset_clamps_and_tracks_finger() {
        // Finger up scrolls down: offset decreases from start.
        assert_eq!(list_scroll_offset(0.0, -200.0, -1000.0), -200.0);
        assert_eq!(list_scroll_offset(-200.0, -50.0, -1000.0), -250.0);
        // Finger down scrolls back toward the top, clamped at 0.
        assert_eq!(list_scroll_offset(-200.0, 150.0, -1000.0), -50.0);
        assert_eq!(list_scroll_offset(-200.0, 400.0, -1000.0), 0.0);
        // Bottom clamp.
        assert_eq!(list_scroll_offset(-900.0, -400.0, -1000.0), -1000.0);
        // Content shorter than the view: no scrolling at all.
        assert_eq!(list_scroll_offset(0.0, -400.0, 0.0), 0.0);
        // Overscroll is only the travel past the top.
        assert_eq!(list_overscroll_dy(0.0, 120.0), 120.0);
        assert_eq!(list_overscroll_dy(-200.0, 250.0), 50.0);
        assert_eq!(list_overscroll_dy(-200.0, 100.0), 0.0);
        assert_eq!(list_overscroll_dy(0.0, -120.0), 0.0);
        // Min offset: larger of stored geometry / GPUI max_offset.
        assert_eq!(scroll_min_offset(2000.0, 800.0, 0.0), -1200.0);
        assert_eq!(scroll_min_offset(2000.0, 800.0, 1500.0), -1500.0);
        assert_eq!(scroll_min_offset(500.0, 800.0, 0.0), 0.0);
    }

    #[test]
    fn pan_no_fire_reasons_are_specific() {
        let up = GestureAction::OpenDrawer;
        let down = GestureAction::Notifications;
        assert_eq!(
            pan_no_fire_reason(true, false, false, 0.0, -10.0, up, down),
            "below swipe threshold"
        );
        assert_eq!(
            pan_no_fire_reason(true, false, false, 0.0, -80.0, GestureAction::None, down),
            "gesture action set to Nothing in Settings"
        );
        assert_eq!(
            pan_no_fire_reason(false, true, false, 0.0, 120.0, up, down),
            "drawer list not at top (list scroll)"
        );
        assert_eq!(
            pan_no_fire_reason(false, false, false, 0.0, -120.0, up, down),
            "not on home screen (list scroll)"
        );
    }

    #[test]
    fn diag_ring_is_bounded_and_ordered() {
        let mut ring = VecDeque::new();
        for i in 0..30 {
            push_diag_ring(&mut ring, format!("event {i}"), 24);
        }
        assert_eq!(ring.len(), 24);
        assert_eq!(ring.front().unwrap(), "event 6");
        assert_eq!(ring.back().unwrap(), "event 29");
    }

    #[test]
    fn press_kind_key_distinguishes_targets() {
        let app = AppId::new("a.mail", "a.mail.Main", ProfileId::PERSONAL).unwrap();
        let home = press_kind_key(&PressKind::App(
            app.clone(),
            Source::Home(Loc::Home {
                page: 1,
                col: 2,
                row: 3,
            }),
        ));
        let drawer = press_kind_key(&PressKind::App(app, Source::Drawer));
        assert_ne!(home, drawer);
        assert!(home.contains("a.mail/a.mail.Main"));
        assert!(home.contains("p1 c2 r3"));
        assert_eq!(
            press_kind_key(&PressKind::Folder(
                FolderId(7),
                Source::Home(Loc::Dock { slot: 0 })
            )),
            "folder 7 (dock 0)"
        );
    }
}
