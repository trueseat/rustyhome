//! rustyhome-core: the UI-free launcher core.
//!
//! Model, search, persistence, icon-cache policy, icon-pack parsing
//! and badge counts as pure Rust with zero dependencies and no
//! Android/GPUI types, so it is unit-testable on any host and cannot
//! grow the APK or weaken the privacy posture (no network, no
//! permissions, local files only). The GPUI shell and the Java bridge
//! consume this crate; nothing here consumes them.
//!
//! Prepared on the `m1-prep` branch while the M0 device verdict is
//! pending: everything in this crate is needed regardless of how the
//! spike UX measurements land. See docs/M1-PLAN.md. M2 adds widgets,
//! pinned shortcuts, badges and icon packs to the model.

pub mod badges;
pub mod icon_cache;
pub mod icon_pack;
pub mod model;
pub mod persist;
pub mod search;

pub use badges::BadgeCounts;
pub use icon_cache::{
    DiskIconCache, IconKey, IconRequest, InvalidationEvent, MemoryIconCache, RequestPriority,
};
pub use icon_pack::{parse_appfilter, AppFilter};
pub use model::{
    AppEntry, AppId, DrawerSort, Folder, FolderAfterRemove, FolderId, GridSpec, IconShape, Layout,
    LayoutError, Loc, Page, Placement, ProfileId, PruneReport, Settings, ShortcutPlacement,
    WidgetPlacement,
};
pub use persist::{
    decode_export, decode_layout, encode_export, encode_layout, load_layout, save_layout,
    FORMAT_VERSION,
};
pub use search::{normalize, SearchHit, SearchIndex, SearchSession};
