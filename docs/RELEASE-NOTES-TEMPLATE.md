# rustyhome release notes — template

Copy the block below for each release (GitHub release body and the
matching [CHANGELOG.md](CHANGELOG.md) entry). Delete sections that
do not apply; never leave placeholder text in a published note.
Procedure and signing identity: [RELEASE.md](RELEASE.md).

Rules:

- Only claim what was verified. If the device-test checklist or perf
  budgets were not run for this release, say so in one line instead
  of implying they were.
- Any permission change gets its own bullet with the justification,
  and [PRIVACY.md](PRIVACY.md) is updated in the same change.
- Any backup-format change states whether older exports still
  import ([BACKUP-FORMAT.md](BACKUP-FORMAT.md)).
- Known issues are listed, not buried. "None known" only if true.

---

## rustyhome X.Y.Z (versionCode N)

One or two sentences: what this release is for.

### Added

- …

### Changed

- …

### Fixed

- …

### Privacy / permissions

- Permissions: exactly `BIND_APPWIDGET` and
  `ACCESS_HIDDEN_PROFILES` (signature-level declarations) plus
  `EXPAND_STATUS_BAR` (normal level, notification-shade gesture,
  since 0.4.0); no `INTERNET`, no `QUERY_ALL_PACKAGES`.
- Backup format: version N; exports from X.Y.Z import / do not
  import because …

### Known issues

- …

### Verify this download

```sh
sha256sum -c SHA256SUMS.txt
apksigner verify --print-certs rustyhome-X.Y.Z-arm64-v8a.apk
aapt2 dump permissions rustyhome-X.Y.Z-arm64-v8a.apk
```

Signer certificate SHA-256 must be
`dbed1bb987b6506fc81d81475ff447f5e0c3a775b9e5de491417af9cb52d56a2`
(pinned in [RELEASE.md](RELEASE.md)). The permission dump must list
exactly the three declarations above and no `INTERNET`.

### Install / update

- arm64-v8a only. Install the APK, or update from the owner's
  F-Droid repository.
- Signed releases update in place. Upgrading from a debug-signed
  M0/M1 build needs one uninstall/reinstall (different signer) —
  export your layout first (Settings → Export layout).
- After installing, set rustyhome as the default home app when
  prompted (or in system Settings → Default apps → Home app).
