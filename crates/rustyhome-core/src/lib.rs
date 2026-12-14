//! rustyhome-core: the UI-free launcher core.
//!
//! Model, search, persistence and icon-cache policy as pure Rust with
//! zero dependencies and no Android/GPUI types, so it is unit-testable
//! on any host and cannot grow the APK or weaken the privacy posture
//! (no network, no permissions, local files only). The GPUI shell and
//! the Java bridge consume this crate; nothing here consumes them.
//!
//! Prepared on the `m1-prep` branch while the M0 device verdict is
//! pending: everything in this crate is needed regardless of how the
//! spike UX measurements land. See docs/M1-PLAN.md.

pub mod icon_cache;
pub mod model;
pub mod persist;
pub mod search;

pub use icon_cache::{
    DiskIconCache, IconKey, IconRequest, InvalidationEvent, MemoryIconCache, RequestPriority,
};
pub use model::{
    AppEntry, AppId, DrawerSort, Folder, FolderId, GridSpec, IconShape, Layout, Loc, Page,
    Placement, ProfileId, Settings,
};
pub use persist::{
    decode_export, decode_layout, encode_export, encode_layout, load_layout, save_layout,
};
pub use search::{normalize, SearchHit, SearchIndex, SearchSession};
