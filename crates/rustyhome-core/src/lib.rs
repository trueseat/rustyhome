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
//! Gesture settings ([`gestures::GestureConfig`], formerly
//! shell-only `gestures.txt`) now live in core and travel in the
//! export envelope as an optional `gestures` object; the pending
//! widget-rebind queue persists as a local file
//! ([`persist::WidgetRebindQueue`]) so a restart no longer drops
//! widgets awaiting restore.

pub mod badges;
pub mod gestures;
pub mod icon_cache;
pub mod icon_pack;
pub mod model;
pub mod persist;
pub mod search;

pub use badges::BadgeCounts;
pub use gestures::{GestureAction, GestureConfig};
pub use icon_cache::{
    DiskIconCache, IconKey, IconRequest, InvalidationEvent, MemoryIconCache, RequestPriority,
};
pub use icon_pack::{parse_appfilter, AppFilter};
pub use model::{
    AppEntry, AppId, CellMoveOutcome, DrawerSort, Folder, FolderAfterRemove, FolderExtract,
    FolderId, GridDirection, GridSpec, IconShape, Layout, LayoutError, Loc, Page, PageDirection,
    Placement, ProfileId, PruneReport, Settings, ShortcutPlacement, WidgetPlacement,
};
pub use persist::{
    clear_rebind_queue, decode_aliases, decode_export, decode_export_bundle, decode_frequency,
    decode_layout, encode_aliases, encode_export, encode_export_bundle, encode_frequency,
    encode_layout, is_safe_bundle_entry_name, load_layout, load_rebind_queue, prepare_import,
    prepare_import_with_gestures, preview_export, save_layout, save_rebind_queue, ExportBundle,
    ExportOptions, ExportPreview, ExportedWidget, ImportUndoSnapshot, PreparedImport,
    WidgetRebindQueue, EXPORT_FORMAT_VERSION, FORMAT_VERSION, MAX_EXPORT_BYTES, MAX_IMPORT_BYTES,
    MAX_REBIND_SPECS, REBIND_FORMAT, REBIND_FORMAT_VERSION,
};
pub use search::{
    clean_alias, normalize, AliasError, AliasStore, FolderSearchEntry, FrequencyStore, SearchHit,
    SearchIndex, SearchSession, SearchTarget, ShortcutSearchEntry, UnifiedSearchHit,
};
