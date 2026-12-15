# rustyhome M1 — implementation plan

Date: 2026-12-15. Companion to [PLAN.md](PLAN.md) (M1 scope/exit
criteria) and [RESEARCH.md](RESEARCH.md). Prepared on branch
`m1-prep` **in parallel with the M0 device test**: everything marked
"prepared" below is valuable regardless of the spike verdict and
presumes nothing about spike UX. M1 proper starts only after Adam's
device verdict on the M0 kill criteria (docs/M0-SPIKE.md checklist).
GPUI is a hard requirement (D1); privacy constraints are hard
(no telemetry/ads/internet/log scraping, zero permissions target).

## Already prepared on this branch

- `crates/rustyhome-core/` — UI-free, zero-dependency pure Rust:
  - `model.rs`: identity = component + profile; home pages (sparse
    grid), dock, folders (create by drop-on, merge, dissolve at one
    item), move/swap, grid resize with reflow (dock shrink that
    would lose items is refused), prune on confirmed uninstall /
    profile deletion, settings, drawer sort modes.
  - `search.rs`: pre-normalized incremental search — case and
    diacritics folding (Polish first-class), exact/prefix/word-prefix/
    initials/substring/alias/package/fuzzy-subsequence ranking,
    multi-token, typing-session candidate narrowing (exact, not
    approximate). Empty query = drawer order.
  - `persist.rs`: layout format v1 (canonical JSON, hand-rolled
    parser with size/depth caps, unknown fields ignored, future
    versions refused), atomic write (tmp + fsync + rename + dir
    fsync), `.bak` rotation with load fallback, export bundle shape
    (`rustyhome-export` envelope; M2 puts it in a ZIP via SAF).
  - `icon_cache.rs`: cache key = component + profile + pack + shape +
    themed colours + pixel size + app version/update time; FNV-1a
    disk file names; invalidation events (package/profile/pack/shape/
    theme/size; locale is a correct no-op); byte-budgeted LRU memory
    cache with pinned home/dock icons (default 24 MB), disk eviction
    planner + `cacheDir/icons` store (default 48 MB), rasterization
    request prioritization (home > drawer > prefetch, deduplicated).
  - 29 unit tests, clippy/fmt clean, `Core` CI job.
- CI: `Core` workflow (fmt/clippy/test for the core crate);
  `Android` workflow now also runs on `m1-prep`.

Not prepared, deliberately: anything GPUI- or Android-shaped (views,
gestures, JNI surface, widget overlay). That is the part the M0
verdict can change.

## Work packages, sequenced

Sizes are relative (S/M/L), GPUI path, one developer. WP0 is the
gate; WP1–WP3 are the spine; WP4–WP7 layer on; WP8 closes.

### WP0 — M0 verdict intake (S, blocking)

Record device numbers in docs/M0-SPIKE.md, rule each kill criterion
pass/fail, decide D4 (package visibility without
`QUERY_ALL_PACKAGES`), emoji/size strategy, opt-level z vs 3.
Acceptance: written verdict; any failed criterion has an explicit
owner decision (accept / fix in WP1 / stop). See "What M0 results
would change" below.

### WP1 — Platform bridge v1 (M)

Grow `rustyhome-platform` + `LauncherBridge.java` from spike to
contract: batched app enumeration (component, profile, label,
version, update time, icon raster at requested px), `LauncherApps`
callback events (added/removed/changed, profile available/
unavailable), launch with source bounds, app-info/uninstall intents,
HOME-role request + state, insets/safe-area, trim-memory and
locale/density change forwarding. Coarse JNI batches only, never
per-icon/per-frame (RESEARCH.md §7). Identity mapping to core
`AppId` lives here and nowhere else.
Acceptance: enumeration complete vs stock launcher drawer (D4
evidence); install/uninstall/update of an app updates the model
live; no permission added to the manifest (CI gate stays empty).

### WP2 — Home shell on core model (L)

GPUI views over `Layout`: pages with paging, dock, icon+label cells,
wallpaper transparency, render-on-demand (idle = zero frames).
Layout loaded via core `load_layout` (backup fallback surfaced in
diagnostics, not silently), saved debounced via `save_layout` after
every mutation. First run: seed dock/home from a small default set
or empty + onboarding (WP7).
Acceptance: layout survives reboot, process death, app update;
cold/warm budgets from PLAN.md M0 still met with real layout;
`Layout::validate` clean after every operation in debug builds.

### WP3 — Drawer + search (M)

Virtualized drawer grid/list over core `SearchIndex`; IME search
field wired to `SearchSession`; profile badging and (per settings)
profile-grouped ordering; live updates rebuild the index off the
render path. Locked Private Space apps never appear in search
(RESEARCH.md §5) — enumeration must exclude or mark them at WP1.
Acceptance: typing stays within frame budget with 300+ apps;
diacritics queries (e.g. "zrodlo" → "Źródło") hit; empty query is
stable drawer order; drawer scroll p95 within budget.

### WP4 — Drag & drop, folders, long-press (L)

Long-press pickup, drag ghost, drop targets (move/swap/create-folder/
add-to-folder per core `drop_on`), page-edge drag to adjacent/new
page, remove/uninstall/app-info actions, folder open/rename/reorder/
remove. This is the known polish sink (PLAN.md M1 risks): timebox
animation polish, correctness first.
Acceptance: every core model operation reachable by touch; no
operation can produce an invalid layout; drag does not fight page
swipe or drawer gestures; TalkBack can move/remove without drag
(alternative actions) if accessibility is release-blocking.

### WP5 — Icons done properly (M)

Adaptive icon rasterization in the bridge (foreground/background/
monochrome layers, shape mask baked once at grid px), themed icons,
core memory+disk caches wired in (pinned home/dock set maintained on
layout change), placeholder-then-fill with `prioritize` order,
invalidation from WP1 events, trim-memory → `clear_unpinned`.
Acceptance: no icon decode/mask on render thread; cache hit path is
one texture; app update changes its icon without restart; memory
within budget (idle PSS ≤100 MB) with warmed drawer.

### WP6 — Launch, shortcuts, gestures, wallpaper (M)

Launch with source-bounds animation + double-tap debounce;
long-press shortcut menu (read + launch; pinning is M2); swipe-up
drawer / swipe-down notifications (`EXPAND_STATUS_BAR` decision —
first permission candidate, needs explicit owner sign-off against
the zero-permissions target); wallpaper offsets on page swipe;
predictive back (close drawer/folder/search, then nothing).
Acceptance: launch failures (disabled/suspended/paused profile)
are visible, not silent; gestures don't break widget-free M1
surface; manifest permission list still matches the CI allow-list
exactly, whatever WP6 decides.

### WP7 — Settings, onboarding, ROLE_HOME (S–M)

Settings screen bound to core `Settings` + grid size (resize via
core reflow); onboarding + `ROLE_HOME` request flow (no nagging,
fallback to home-settings); diagnostics view (frame ring buffer,
PSS, layout load source) — local only, user-exported only.
Acceptance: fresh install → default home in under a minute;
changing grid size loses nothing; settings survive restart.

### WP8 — Hardening + daily-drive gate (M)

Signing key created (D3) before first shared APK; debug/release CI;
privacy gates extended (dependency audit, APK size report);
process-death/rotation/density/locale/dark-mode matrix; a week of
owner daily-driving as default launcher (PLAN.md M1 exit).
Acceptance: M1 exit criteria in PLAN.md, item by item, with numbers.

## Risks carried from RESEARCH.md

1. GPUI Android maturity (IME, TalkBack, targetSdk 36 insets,
   lifecycle, wallpaper alpha) — WP0 evidence decides how much of
   WP2–WP4 is fighting the platform layer.
2. Widget overlay sync — M2, but WP2 page/drawer geometry should
   keep axis-aligned page-local rects so the overlay has a chance.
3. GPUI version churn — pins stay exact; re-vendor is deliberate,
   never drive-by during M1.
4. APK size / cold start / PSS — 13.57 MB CI artifact already;
   emoji font decision (WP0) is the big lever; core crate adds
   ~nothing (zero deps).
5. OEM variance (gesture nav, Private Space, clones, Mali/Adreno) —
   test matrix is whatever devices Adam has; record it in WP0.
6. Private Space/profile correctness — leakage via search/export is
   a product failure; WP1/WP3 carry the obligation, core identity
   already keys by profile.
7. Signing-key custody — WP8, before any shared APK.

## What M0 device results would change

- **Cold start / warm Home / scroll / PSS fail:** WP2 starts with a
  performance pass (opt-level, pipeline warm-up, surface lifecycle)
  before features; feature order unchanged, schedule grows. A large
  miss reopens the "is GPUI viable here" conversation with Adam —
  it does not silently switch tracks (D1).
- **IME search unusable:** WP3 search field needs a different input
  strategy (composition bubble à la claude-web-terminal, or native
  EditText overlay). Core search is unaffected.
- **TalkBack broken:** if Adam rules accessibility release-blocking
  (open question 3), WP2/WP4 gain an accessibility-tree work package
  and M1 exit moves; if best-effort, it becomes an M3 audit item
  with the limitation stated plainly.
- **Wallpaper opaque:** drawn-wallpaper fallback (read wallpaper
  bitmap needs a permission decision) or accept solid background —
  owner call; WP2/WP6 shape changes, core does not.
- **Enumeration incomplete without `QUERY_ALL_PACKAGES` (D4):**
  documented owner decision with privacy justification and CI
  manifest snapshot either way; WP1 scope changes, core does not.
- **Insets wrong at targetSdk 35/36:** platform-layer fix in WP1
  before WP2 layout work; grid geometry in core is inset-agnostic.
- **Everything passes:** merge `m1-prep`, start WP1 immediately;
  core APIs are the contract.

## Decisions Adam will need after the device test

1. M0 verdict per kill criterion; accept/fix/stop for any failure.
2. D4: `QUERY_ALL_PACKAGES` yes/no if enumeration is incomplete.
3. TalkBack: release-blocking or best-effort for M1 (open Q3).
4. Widgets in v1 or v1.1 (open Q2) — shapes WP2 geometry headroom.
5. Emoji strategy (none/subset/monochrome/system) vs APK budget.
6. First-permission call: `EXPAND_STATUS_BAR` for swipe-down
   notifications, or stay at zero permissions in M1.
7. Licence + repo visibility timing (open Q5); D2D backup (open Q6)
   can wait for M2 export.
8. Default first-run layout: seeded apps or empty home.

## Defaults chosen for M1 build (2026-12-15, owner may reverse)

Chosen per plan recommendations so the build does not block; each is
a one-line reversal:

1. **D4 package visibility:** no `QUERY_ALL_PACKAGES`; LauncherApps +
   narrow `<queries>` (M0 enumeration worked on owner's device).
2. **TalkBack:** best-effort in M1 (roles/labels on every interactive
   element, menu alternatives to drag), full audit in M3.
3. **Widgets:** v1.1 / M2, not M1. Home geometry keeps axis-aligned
   page-local rects for the future overlay.
4. **Emoji:** no bundled emoji font; system font fallback only
   (APK budget).
5. **Permissions:** zero in M1 — no `EXPAND_STATUS_BAR`; swipe-down
   opens search/settings instead of notifications.
6. **Licence/visibility:** repo stays private, licence decision
   deferred to first release (M3).
7. **First run:** seeded layout (dock + first page from common apps
   found on device, by package-name heuristics; empty cells stay
   empty) + ROLE_HOME onboarding card, dismissible, no nagging.

## M1 build status (2026-12-15)

Implemented and CI-verified (Core + Android green, privacy gates
pass, debug APK 13,825,911 bytes, zero permissions):

- WP1 bridge: all-profile enumeration, adaptive/themed icon
  rasterization with shape masks + work badge, shortcuts, app
  info/uninstall, package/profile callbacks, ROLE_HOME, wallpaper
  offset/picker, files/cache dirs.
- WP2 home shell: pages/dock from core model, page swipe + dots,
  wallpaper transparency + offsets, seeded first run, persistence
  (atomic, backup fallback) across restart.
- WP3 drawer+search: core SearchIndex (diacritics folding, ranked),
  IME field, Enter launches top hit, work-profile labels.
- WP4 drag & drop: long-press menu, drag ghost, move, drop-on
  folder create/merge/add, drag-to-header remove, edge page move,
  folder open/rename/remove/move-to-home, menu move alternatives.
- WP5 icons: memory LRU (pinned home/dock) + disk cache wired,
  shape/themed settings re-rasterize, trim-memory clears unpinned.
- WP6 launch/shortcuts/gestures: debounce, paused-profile refusal,
  long-press shortcuts, swipe-up drawer, swipe-down settings
  (zero-permission choice), back gesture closes layers.
- WP7 settings/onboarding: grid size via core reflow, drawer sort,
  labels, icon shape/themed, wallpaper, default-home, reset layout,
  local diagnostics, dismissible onboarding card.

Partial / honest gaps (need device iteration):
- Drawer renders all apps (no virtualization yet); drag from drawer
  or folder to home is via menu actions, not direct drag; drop on
  occupied cell always creates/merges a folder (no swap/rearrange
  animation); no page-drag live preview beyond offset; search uses
  SearchIndex::query per frame rather than a stored SearchSession.
- Signing key (WP8/D3) not created: CI artifact is debug-signed.
  Daily-drive week + per-criterion numbers are the owner's device
  test. Widgets/badges/icon packs remain M2.
