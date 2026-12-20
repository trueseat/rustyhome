# rustyhome — privacy

Updated 2026-12-18 for 0.7.0. Claims below describe 0.7.0;
0.3.0 and earlier declared only the two signature-level
permissions and had no notification-shade gesture. Re-check every
claim at each release; any feature that changes a claim here
updates this page in the same change.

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
| `EXPAND_STATUS_BAR` | **Yes, since 0.4.0** | Swipe-down expands the notification shade, the standard launcher gesture. Normal protection level: auto-granted at install, no runtime prompt, and it grants no data access — the only thing it allows is expanding (or collapsing) the status-bar shade. It cannot read notifications. Added on explicit owner request 2026-12-17 after the first device test; before 0.4.0 swipe-down opened rustyhome settings instead. |
| `BIND_APPWIDGET` | Declared | Signature-level: declaring it grants nothing by itself. Required to host widgets; binding still needs the per-widget system consent prompt, revocable by removing the widget. |
| `ACCESS_HIDDEN_PROFILES` | Declared | Signature-level. Required for Private Space visibility as `ROLE_HOME` holder; grants profile enumeration, not access to locked content. |
| Everything else | No | Those three are the only `<uses-permission>` entries. CI enforces the exact allow-list and fails the build on any addition. |

Feature notes:

- Notification badges use a `NotificationListenerService` the user
  enables explicitly in Android settings — it is not a manifest
  permission. Badges are off by default, opt-in, count-only,
  in-memory only (never persisted or exported), and the listener
  never reads notification title/text/extras; a CI grep gate
  enforces that the code path does not touch them.
- Widgets use `AppWidgetHost`; binding goes through the standard
  user-consent flow (`ACTION_APPWIDGET_BIND`).
- Agent-native API (0.7.0, [AGENT.md](AGENT.md)): an exported
  local service other on-device apps can call. It grants nothing
  by itself: every capability (observe/present/rearrange/launch)
  needs the owner's in-launcher approval, caller identity comes
  from Binder, locked Private Space content is redacted, grants
  are revocable in Settings, and every request is audit-logged
  on device only. No network is involved; an agent app the owner
  approves could itself send what it observes elsewhere — that
  is the owner's choice of agent, exactly as with any app given
  data. rustyhome itself still cannot send anything anywhere.
- Icon packs are discovered through narrow `<queries>` intents and
  read as resources only — pack code is never executed, and no
  storage permission is requested.

## No-internet proof (check it yourself)

```sh
aapt2 dump permissions rustyhome-<version>-arm64-v8a.apk   # 0.4.0+: exactly BIND_APPWIDGET + ACCESS_HIDDEN_PROFILES + EXPAND_STATUS_BAR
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
| Launch/search history | Frequency counts only if the user opts in (off by default; PLAN D5). Last-opened times for the Apps "By usage" mode are recorded for launches through rustyhome only; local, clearable in Settings, never exported | No |

- `android:allowBackup="false"`: no cloud backup, no device-to-device
  transfer by default. Layout export/import is a local file (JSON,
  ZIP since 0.3.0, or passphrase-encrypted `.rhb` since 0.11.0 —
  AES-256-GCM/PBKDF2, passphrase never stored) the user controls
  via the system file picker or a chosen auto-backup folder — format and exclusions in
  [BACKUP-FORMAT.md](BACKUP-FORMAT.md). Badge counts, history,
  logs, and diagnostics are never in an export.
- Work-profile / Private Space apps are handled per profile. The
  design rule is that a locked Private Space is excluded at
  enumeration, so it cannot leak into search, badges, the widget
  picker, or exports; exports exclude Private Space items by
  default with an explicit opt-in (since 0.3.0). The Private Space
  states are not yet verified on device — see the caveats in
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
