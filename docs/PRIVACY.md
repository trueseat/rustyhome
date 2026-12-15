# rustyhome — privacy

Draft 2026-12-15, written against the M1 build (main `4b6e6ba`).
Re-check every claim at each release; M2 features (widgets, badges,
icon packs) must update this page in the same change that lands them.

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
| `EXPAND_STATUS_BAR` | No | Swipe-down opens rustyhome settings instead of the notification shade (M1 default). |
| Everything else | No | The manifest declares **zero** `<uses-permission>` entries. CI fails the build if one appears (manifest allow-list is empty). |

M2 notes, to be confirmed when those features land:

- Notification badges use a `NotificationListenerService` the user
  enables explicitly in Android settings — it is not a manifest
  permission, badges are opt-in, count-only, on-device, and
  notification content is never stored or logged.
- Widgets use `AppWidgetHost`; binding goes through the standard
  user-consent flow (`ACTION_APPWIDGET_BIND`), not a permission.
- Icon packs are read through standard intent queries; no storage
  permission.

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
| Launch/search history | Only if the user opts in to frequency ranking (PLAN D5); local, clearable | No |

- `android:allowBackup="false"`: no cloud backup, no device-to-device
  transfer by default. Layout export/import is a local file the user
  controls (planned M2, versioned ZIP via the system file picker).
- Work-profile / Private Space apps are handled per profile; a locked
  Private Space is never enumerated into search, badges, or exports.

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
