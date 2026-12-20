//! rustyhome-core: the UI-free launcher core.
//!
//! Model, search, persistence, icon-cache policy, icon-pack parsing
//! and badge counts as pure Rust with zero dependencies and no
//! Android/GPUI types, so it is unit-testable on any host and cannot
//! grow the APK or weaken the privacy posture (no network, no
//! permissions, local files only). The GPUI shell and the Java bridge
//! consume this crate; nothing here consumes them.
//!
//! M2 added widgets, pinned shortcuts, badges and icon packs to the
//! model. M3 (track A) adds search extras — user aliases
//! ([`search::AliasStore`]), opt-in frequency ranking
//! ([`search::FrequencyStore`], off by default, never exported),
//! shortcut/folder search results ([`search::SearchTarget`]) — and
//! backup robustness: export envelope v3 with widget specs instead
//! of host ids, profile exclusions, hostile-input validation, and
//! an import undo snapshot ([`persist::prepare_import`]).
//!
//! Drag-alternative model operations (accessibility audit G10)
//! live in [`model`]: create/add-to-folder without drag
//! ([`model::Layout::create_folder`],
//! [`model::Layout::add_placement_to_folder`]), in-folder reorder
//! ([`model::Layout::folder_move_item_by`]), move/swap to a cell,
//! one-cell nudge, previous/next-page moves for placements and
//! widgets, and atomic extract-from-folder to home
//! ([`model::Layout::folder_remove_to_home`]). All are
//! invariant-preserving and atomic on error, like the drag
//! operations they mirror.
//!
//! The agent-native protocol ([`agent`]) lets an external agent
//! observe the launcher, present cards, rearrange the home screen
//! and launch apps over JSON requests, gated by per-caller
//! capability grants with an audit log and undo snapshots. It is
//! pure core logic: the shell authenticates callers, filters
//! locked-profile apps, persists mutations and performs effects.
//!
//! The grouped Apps surface ([`apps_groups`]) partitions the
//! drawer into on-home / alphabetical / per-profile groups with
//! collapsible headers, keeps search flat and relevance-ordered
//! across collapsed groups, and owns the variable-height row
//! window maths behind the shell-owned scroll offset.
//!
//! Gesture settings ([`gestures::GestureConfig`], formerly
//! shell-only `gestures.txt`) now live in core and travel in the
//! export envelope as an optional `gestures` object; the pending
//! widget-rebind queue persists as a local file
//! ([`persist::WidgetRebindQueue`]) so a restart no longer drops
//! widgets awaiting restore.
//!
//! Search actions ([`search_actions`]) detect calculator, unit
//! conversion, timer/alarm, settings-page, explicit web-search
//! and explicit call/message descriptors from the search query —
//! pure data the shell executes, with no contacts access and no
//! network in core. Quick-access pins ([`quick_access`]) are the
//! configurable app/built-in shortcut list behind the
//! `QuickAccess` gesture. Icon fallback (initial-letter
//! placeholder, pack/theme-versioned cache keys) lives in
//! [`icon_cache`].

pub mod agent;
pub mod apps_groups;
pub mod badges;
pub mod gestures;
pub mod icon_cache;
pub mod icon_pack;
pub mod model;
pub mod persist;
pub mod quick_access;
pub mod search;
pub mod search_actions;
pub mod widget_visibility;

pub use agent::{
    apply_agent_request, card_from_json, card_to_json, describe_json, error_response,
    is_known_method, method_names, parse_request, required_capability, success_response,
    tool_schema_json, valid_caller, AgentEffect, AgentOutcome, AgentRequest, AgentUndo, AuditEntry,
    AuditLog, Capability, Card, CardAction, CardComponent, CardStore, Grant, GrantStore, JsonValue,
    AGENT_PROTOCOL_VERSION, CARD_ACTION_TYPES, CARD_COMPONENT_TYPES, MAX_AGENT_PAGES,
    MAX_AUDIT_ENTRIES, MAX_CARDS, MAX_GRANT_CALLERS, MAX_JSON_BYTES, MAX_JSON_DEPTH,
    MAX_JSON_NODES,
};
pub use apps_groups::{
    apps_window, build_apps_presentation, build_apps_presentation_mode, group_browse_apps,
    group_usage_apps, sort_install_apps, usage_bucket, AppsDisplayMode, AppsGroup, AppsGroupEntry,
    AppsGroupKey, AppsPresentation, AppsRow, AppsWindow, USAGE_TITLES,
};
pub use badges::BadgeCounts;
pub use gestures::{GestureAction, GestureConfig};
pub use icon_cache::{
    classify_icon_bytes, icon_fallback, placeholder_for, DiskIconCache, IconAvailability,
    IconFallback, IconKey, IconRequest, IconVersions, InvalidationEvent, MemoryIconCache,
    PlaceholderIcon, RequestPriority, VersionedIconKey, PLACEHOLDER_PALETTE_SIZE,
};
pub use icon_pack::{parse_appfilter, AppFilter};
pub use model::{
    AppEntry, AppId, CellMoveOutcome, DrawerSort, Folder, FolderAfterRemove, FolderExtract,
    FolderId, GridDirection, GridSpec, IconShape, Layout, LayoutError, Loc, Page, PageDirection,
    Placement, ProfileId, PruneReport, Settings, ShortcutPlacement, WidgetPlacement,
};
pub use persist::{
    clear_rebind_queue, decode_aliases, decode_export, decode_export_bundle, decode_frequency,
    decode_layout, decode_usage, encode_aliases, encode_export, encode_export_bundle,
    encode_frequency, encode_layout, encode_usage, is_safe_bundle_entry_name, load_layout,
    load_rebind_queue, prepare_import, prepare_import_with_gestures, preview_export, save_layout,
    save_rebind_queue, ExportBundle, ExportOptions, ExportPreview, ExportedWidget,
    ImportUndoSnapshot, PreparedImport, WidgetRebindQueue, EXPORT_FORMAT_VERSION, FORMAT_VERSION,
    MAX_EXPORT_BYTES, MAX_IMPORT_BYTES, MAX_REBIND_SPECS, REBIND_FORMAT, REBIND_FORMAT_VERSION,
};
pub use quick_access::{
    BuiltinAction, QuickAccessConfig, QuickAccessError, QuickAccessPin, MAX_QUICK_ACCESS_PINS,
};
pub use search::{
    clean_alias, normalize, AliasError, AliasStore, FolderSearchEntry, FrequencyStore, SearchHit,
    SearchIndex, SearchSession, SearchTarget, ShortcutSearchEntry, UnifiedSearchHit,
};
pub use search_actions::{
    convert_unit, detect_search_actions, evaluate_expression, format_number, CalcError,
    ContactTarget, SearchAction, SettingsPage, UnitCategory, UnitConversion, MAX_EXPRESSION_DEPTH,
    MAX_EXPRESSION_LEN, MAX_QUERY_LEN, MAX_SEARCH_ACTIONS, MAX_TIMER_SECS,
};

pub use widget_visibility::{
    assess_probe, should_resync, NativeWidgetProbe, WidgetStage, WidgetVisibilityTracker,
};
