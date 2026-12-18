# rustyhome — release and signing

Status: first signed release **0.2.0 / versionCode 200** cut
2026-12-15; **0.3.0 / versionCode 300** shipped 2026-12-17 (main
`d0ad61d`); **0.4.0 / versionCode 400**
shipped 2026-12-17 (main `dfb6f01`, tag `v0.4.0`) — the
owner-feedback release ([CHANGELOG.md](CHANGELOG.md)), including
`EXPAND_STATUS_BAR` on the owner's standard-gestures request that
day; latest signed release **0.5.0 / versionCode 500** shipped
2026-12-18 (tag `v0.5.0`). Shipped is not device-verified: the
[DEVICE-TEST.md](DEVICE-TEST.md) checklist is still unrun. Distribution decision D3 in [PLAN.md](PLAN.md):
GitHub-first, dedicated signing key, cert fingerprint published and
pinned, no in-app updater (no `INTERNET` permission, ever).

## Signing identity

- Dedicated key, used for nothing else. Alias `rustyhome`,
  certificate `CN=rustyhome`, RSA 4096, validity 10000 days,
  PKCS12 keystore.
- **Certificate SHA-256 fingerprint:**
  `dbed1bb987b6506fc81d81475ff447f5e0c3a775b9e5de491417af9cb52d56a2`
  (also pinned in `.github/workflows/release.yml`; the release build
  fails if the APK signer does not match.)
- Keystore and password live outside the repo: `~/keys/rustyhome.jks`
  and `~/keys/rustyhome-password.txt` (chmod 600) on the maintainer
  machine, and as GitHub Actions secrets in `trueseat/rustyhome`:
  `ANDROID_KEYSTORE_BASE64`, `ANDROID_KEYSTORE_PASSWORD`,
  `ANDROID_KEY_ALIAS` (same names as vpnsmgr-rs / the Xerox plugin).
- GitHub secrets are write-only: CI can sign with the key but can
  never return it. The local keystore + password are the only
  recoverable copy and must be backed up in the owner's password
  manager (and ideally offline). If the key is lost, future versions
  cannot install as updates over signed installs. Never commit the
  keystore or password; never reuse this key for another app.

### How the key was created (for the record / disaster recovery)

```sh
PW=$(openssl rand -base64 32)
printf '%s' "$PW" > ~/keys/rustyhome-password.txt
chmod 600 ~/keys/rustyhome-password.txt
keytool -genkeypair -keystore ~/keys/rustyhome.jks -storetype PKCS12 \
  -alias rustyhome -keyalg RSA -keysize 4096 -validity 10000 \
  -dname "CN=rustyhome" -storepass "$PW" -keypass "$PW"
chmod 600 ~/keys/rustyhome.jks
gh secret set ANDROID_KEYSTORE_BASE64 --repo trueseat/rustyhome \
  < <(base64 -w0 ~/keys/rustyhome.jks)
gh secret set ANDROID_KEYSTORE_PASSWORD --repo trueseat/rustyhome --body "$PW"
gh secret set ANDROID_KEY_ALIAS --repo trueseat/rustyhome --body rustyhome
```

## Version scheme

Literal `versionName` / `versionCode` in
`android/app/build.gradle.kts` (F-Droid's checkupdates reads the
literals; it never runs Gradle). Scheme for releases:

```
versionCode = major*10000 + minor*100 + patch     (0.2.0 -> 200)
```

Pre-release debug builds used small codes (M0 = 1, M1 = 2,
`0.1.0-m1`). The first signed release jumps to its scheme value, so
codes stay monotonic. First signed release: **0.2.0 / versionCode 200** (2026-12-15,
after M2). Never reuse a code.

Next release target: none set yet (0.5.0 shipped 2026-12-18);
entries accumulate in [CHANGELOG.md](CHANGELOG.md) and the notes
follow [RELEASE-NOTES-TEMPLATE.md](RELEASE-NOTES-TEMPLATE.md).
Version literals change only in the release change itself, on the
owner's instruction to cut the release.

## Release procedure

1. Bump `versionName` + `versionCode` literals together; finalise
   the [CHANGELOG.md](CHANGELOG.md) entry and release notes from
   [RELEASE-NOTES-TEMPLATE.md](RELEASE-NOTES-TEMPLATE.md); re-check
   every claim in [PRIVACY.md](PRIVACY.md) and
   [BACKUP-FORMAT.md](BACKUP-FORMAT.md) against the build; run
   `scripts/check-doc-links.sh`; merge to `main`; CI green.
2. Tag `v<versionName>` exactly (the workflow fails on mismatch) and
   push the tag, or create the GitHub release — either triggers
   `.github/workflows/release.yml`. Re-running for an existing tag:
   workflow dispatch with the tag input.
3. The workflow: privacy gates → Rust cdylib (`cargo ndk`, `--locked`,
   NDK r27 pinned, cargo-ndk 4.1.2 pinned) → signed
   `assembleRelease` (keystore decoded from secrets; Gradle reads
   `RUSTYHOME_KEYSTORE_PATH` / `RUSTYHOME_KEYSTORE_PASSWORD` /
   `RUSTYHOME_KEY_ALIAS`) → verify the exact three-permission allow-list (0.4.0+) and signer
   fingerprint → `rustyhome-<version>-arm64-v8a.apk` +
   `SHA256SUMS.txt` uploaded to the release.
4. Verify the release assets by download: `sha256sum -c
   SHA256SUMS.txt`, `apksigner verify --print-certs` fingerprint
   equals the pinned value above, `aapt2 dump permissions` shows exactly the
   three declared permissions (`BIND_APPWIDGET` and
   `ACCESS_HIDDEN_PROFILES`, signature-level, plus
   `EXPAND_STATUS_BAR`, normal-level, since 0.4.0) and no
   `INTERNET`.
5. Add the APK to the owner's F-Droid repo (see
   [FDROID.md](FDROID.md)).

Without the signing env vars, `assembleRelease` produces an
**unsigned** APK (never debug-signed) — that is the F-Droid
reproducible-build path: build unsigned, sign with the developer key,
byte-compare.

## Current limits (honest)

- arm64-v8a only. Per-ABI + universal APKs (PLAN D3/M3) are not
  built yet; armeabi-v7a/x86_64 are best-effort later.
- Debug-signed M0/M1 APKs cannot update to the first signed release
  (different signer): one uninstall/reinstall, layout export first if
  it matters. After that, signed releases update in place.
- Release build is not yet reproducible byte-for-byte; see
  [FDROID.md](FDROID.md) for the gap list.
