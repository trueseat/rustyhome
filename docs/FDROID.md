# rustyhome — F-Droid readiness audit

Audit date: 2026-12-15, against main `4b6e6ba` (M1); status note
2026-12-18: signed 0.2.0/0.3.0/0.4.0 have since shipped (0.4.0
2026-12-17, main `dfb6f01`) and are live in the owner's repo, and
0.4.0 declares a third permission, `EXPAND_STATUS_BAR` (normal
level, owner sign-off 2026-12-17 — [PRIVACY.md](PRIVACY.md)). The
official-F-Droid blockers below are unchanged. Two different
targets, very different readiness:

1. **Owner's own F-Droid repo** (`trueseat/fdroid-repo`, live, serves
   SoftEther Server Manager + Xerox plugin): rustyhome can be added
   as soon as the first signed release exists. Metadata draft is
   ready in this repo (below).
2. **Official F-Droid** (f-droid.org): not submittable yet; blockers
   listed below. Nothing here is a surprise — most resolve with time,
   a licence decision, and going public.

## What is already right

- No `INTERNET`; only the declared permission set in [PRIVACY.md](PRIVACY.md) (two signature-level HOME-role declarations, plus normal-level `EXPAND_STATUS_BAR` since 0.4.0), no ads/trackers/analytics, no
  proprietary dependencies (framework APIs only, no AndroidX, no Play
  Services). No anti-features to declare.
- Literal `versionName`/`versionCode` in
  `android/app/build.gradle.kts` with a documented monotonic scheme
  (see [RELEASE.md](RELEASE.md)) — `fdroid checkupdates` can read
  them.
- Release build without signing secrets produces an **unsigned** APK
  (never debug-signed), `dependenciesInfo` excluded, cargo invoked
  with `--locked` in the release workflow.
- Dedicated developer signing key with pinned fingerprint
  ([RELEASE.md](RELEASE.md)), so the own-repo APKs and any future
  official-F-Droid reproducible build can share one signature.
- Vendored gpui-mobile is Apache-2.0 (election recorded in
  `vendor/gpui-mobile/VENDOR.md`), GPUI itself Apache-2.0.

## Own repo (trueseat/fdroid-repo) — done for 0.2.0–0.4.0

Executed: rustyhome releases are published in the owner's repo;
the steps below are the record of how, and the per-release update
path. Screenshots for the listing still do not exist.

Metadata draft: `docs/fdroid/dev.rustyhome.yml` in this repo, shaped
like the existing `metadata/*.yml` files there. To publish:

1. First signed GitHub release exists (tag + APK + SHA256SUMS).
2. Copy the draft to `metadata/dev.rustyhome.yml` in fdroid-repo;
   add `metadata/dev.rustyhome/en-US/` icon + screenshots (icon can
   be rendered from `ic_launcher_foreground.xml`; screenshots need a
   device — none exist yet).
3. Generalise fdroid-repo's `scripts/add-release.sh` (currently
   vpnsmgr-specific) or add `add-rustyhome.sh`: download
   `rustyhome-<version>-arm64-v8a.apk` from the release, regenerate
   the signed index, push; Pages serves it. The repo index key and
   fingerprint stay the same, so existing subscribers just see a new
   app.
4. Note in the listing: arm64 only, min Android 8 (API 26), debug
   builds do not update to signed builds.

Categories: the fdroid-repo `config.yml` currently declares
Connectivity + System; rustyhome fits **System** (official F-Droid
also has no launcher-specific category; System is the norm).

## Official F-Droid — blockers

| # | Severity | Blocker | Fix |
|---|---|---|---|
| 1 | High | **No licence chosen** for rustyhome itself (PLAN D6/Q5, owner decision). No `LICENSE` file in repo. | Owner picks (Apache-2.0 aligns with GPUI/gpui-mobile); add `LICENSE` + `NOTICE` for vendored code. |
| 2 | High | **Repo is private.** Official F-Droid builds from public source. | Go public (PLAN Q5 timing: M1/M3/stays private). Own-repo distribution does not need this. |
| 3 | High | **Six-month rule**: F-Droid wants ≥6 months public development (exceptions: proven users, author already on F-Droid). Repo created 2026-12-14. | Time, bridged by the own repo; an RFP issue can start the conversation earlier. |
| 4 | Medium | **Rust build recipe untested** on the F-Droid buildserver: cargo-ndk + NDK r27 + AGP 9.1.0 + Gradle 9.9.2 + JDK 21 is very new; buildserver JDK/AGP support must be verified in their container. `rust-toolchain.toml` says `stable` (unpinned version) — pin an exact Rust version for reproducibility. cargo-ndk pinned 4.1.2 in release workflow (android.yml still unpinned). | Write and test an fdroiddata recipe (`rustup` srclib, pinned cargo-ndk, aarch64 target) before submitting. |
| 5 | Medium | **Reproducibility unproven**: no path remapping (`--remap-path-prefix`), no `SOURCE_DATE_EPOCH` handling, `keepDebugSymbols` in packaging, fat LTO + `codegen-units=1` helps determinism but is unverified. | Two-build byte comparison; fix diffs; then `Binaries:` + `AllowedAPKSigningKeys:` for same-signature official builds. |
| 6 | Medium | **No fastlane metadata**: no icon PNG, no screenshots, no full description in repo. Draft text is in `docs/fdroid/`; assets need a device/emulator capture. | Add `fastlane/android/en-US/` (title, short/full description, icon, phone screenshots, changelogs per versionCode). |
| 7 | Low | **arm64-only** APK. F-Droid accepts per-ABI; listing must state it. | Optional armeabi-v7a/x86_64 builds at M3 (PLAN D3). |
| 8 | Low | Vendored gpui-mobile: source is in-repo (good for F-Droid), but the audit budget in PLAN D2 (8–13 person-days) should complete before asking F-Droid reviewers to trust it. | Finish D2 audit; keep `VENDOR.md` diff log current. |

## Signing decision (recorded)

Developer key stays the app identity everywhere: GitHub releases,
own F-Droid repo, and — if reproducibility lands — official F-Droid
via reproducible same-signature builds. F-Droid-signed as fallback
only, with a reinstall warning. This matches the vpnsmgr-rs decision
and avoids a signature break later.
