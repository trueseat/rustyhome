# rustyhome — privacy

Updated 2026-12-17 against the signed 0.2.0 release (main
`7c2c901`). Re-check every claim at each release; any feature that
changes a claim here updates this page in the same change.

## The short version

No telemetry, no reporting, no ads, no internet connection, no log
scraping. Privacy here is not a setting: it is the absence of the
permissions and code that could violate it. Nothing leaves the
device, ever, because the app has no way to send anything anywhere.

## Permissions

| Permission | Requested? | Why |
|---|---|---|
| `INTERNET` | **Never** | The app has no network features. This is the strongest guarantee Android offers: without it, no code in the app can open a network connection. |
| `QUERY_ALL_PACKAGES` | No | Package visibility uses `LauncherApps` plus a narrow `<queries>` block for launcher intents (PLAN D4). |
| `EXPAND_STATUS_BAR` | No | Swipe-down opens rustyhome settings instead of the notification shade. Adding it needs explicit owner sign-off (M2-PLAN WP7); not granted as of 0.2.0. |
| `BIND_APPWIDGET` | Declared | Signature-level: declaring it grants nothing by itself. Required to host widgets; binding still needs the per-widget system consent prompt, revocable by removing the widget. |
| `ACCESS_HIDDEN_PROFILES` | Declared | Signature-level. Required for Private Space visibility as `ROLE_HOME` holder; grants profile enumeration, not access to locked content. |
| Everything else | No | Those two are the only `<uses-permission>` entries. CI enforces the exact allow-list and fails the build on any addition. |

Feature notes (shipped in 0.2.0):

- Notification badges use a `NotificationListenerService` the user
  enables explicitly in Android settings — it is not a manifest
  permission. Badges are off by default, opt-in, count-only,
  in-memory only (never persisted or exported), and the listener
  never reads notification title/text/extras; a CI grep gate
  enforces that the code path does not touch them.
- Widgets use `AppWidgetHost`; binding goes through the standard
  user-consent flow (`ACTION_APPWIDGET_BIND`).
- Icon packs are discovered through narrow `<queries>` intents and
  read as resources only — pack code is never executed, and no
  storage permission is requested.

## No-internet proof (check it yourself)

```sh
aapt2 dump permissions rustyhome-<version>-arm64-v8a.apk   # exactly BIND_APPWIDGET + ACCESS_HIDDEN_PROFILES
apksigner verify --print-certs rustyhome-<version>-arm64-v8a.apk
sha256sum -c SHA256SUMS.txt
```

The signer fingerprint must equal the one pinned in
[RELEASE.md](RELEASE.md). In the source: no HTTP client, no socket
code, no analytics/crash SDKs — CI greps for network/telemetry
markers (`reqwest`, `TcpStream`, `analytics`, `sentry`, `firebase`,
…) in `crates/`, the vendored platform layer, and the Java host, and
fails if any appear. Dependencies are framework APIs only on the
Android side (no AndroidX, no network stack).

## Data on the device

| Data | Where | Leaves device? |
|---|---|---|
| Home layout, dock, folders, settings | App-private storage, versioned file with atomic write + backup copy | No |
| Icon/label cache | App-private cache dir | No |
| Search index | In memory, built from installed-app labels | No |
| Badge counts | In memory only, if badges are enabled | No |
| Launch/search history | Only if the user opts in to frequency ranking (M2 WP8, in progress; PLAN D5); local, clearable, never exported | No |

- `android:allowBackup="false"`: no cloud backup, no device-to-device
  transfer by default. Layout export/import is a single local JSON
  file the user controls via the system file picker — format and
  exclusions in [BACKUP-FORMAT.md](BACKUP-FORMAT.md). Badge counts,
  history, logs, and diagnostics are never in an export.
- Work-profile / Private Space apps are handled per profile. The
  design rule is that a locked Private Space is excluded at
  enumeration, so it cannot leak into search, badges, the widget
  picker, or exports; the Private Space states are not yet verified
  on device (M2-PLAN WP6, M3-PLAN), and export currently has no
  Private Space filter or opt-in — see the caveats in
  [BACKUP-FORMAT.md](BACKUP-FORMAT.md).

## Logs

The app writes bounded diagnostic lines to the Android system log
(logcat) at Info level — startup timing, layout load/save outcomes,
platform events. No app-usage content, no notification content, no
search queries. Nothing reads logs back ("no log scraping"), and
nothing uploads them: there is no network permission to upload with.
Release builds should re-check log verbosity before v1 (PLAN M3).

## Updates

No in-app updater and no update check — both would need the network.
Updates come from wherever the user installed the app: GitHub
releases, the owner's F-Droid repository, or Obtainium. See
[RELEASE.md](RELEASE.md) and [FDROID.md](FDROID.md).
