package dev.rustyhome;

import android.app.Activity;
import android.app.Notification;
import android.content.ComponentName;
import android.content.Intent;
import android.net.Uri;
import android.os.Process;
import android.os.UserHandle;
import android.provider.Settings;
import android.service.notification.NotificationListenerService;
import android.service.notification.NotificationListenerService.Ranking;
import android.service.notification.NotificationListenerService.RankingMap;
import android.service.notification.StatusBarNotification;

import java.util.ArrayList;
import java.util.Collections;
import java.util.Comparator;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.Set;

/**
 * Badge counts for the launcher, fed by {@link BadgeListenerService}.
 * Called from Rust via JNI like {@link LauncherBridge}; the Activity
 * parameters exist for that uniform bridge shape.
 *
 * <p>Privacy contract (docs/RESEARCH.md, "Badges"): opt-in only — the
 * user must enable notification access for rustyhome in system
 * settings, it cannot be self-granted — count-only, in-memory only,
 * nothing persisted, nothing logged, no network. This file NEVER reads
 * a notification's title, text, extras, ticker, or any other content.
 * The only per-notification facts touched are: posting package, profile
 * user id, the ongoing and group-summary flags, and the system's
 * {@link Ranking#canShowBadge()} verdict. That claim is auditable by
 * reading this file and {@link BadgeListenerService}: no other
 * notification accessor appears in either.
 *
 * <p>Wire format: {@link #counts(Activity)} returns one line per
 * (package, profile) with a non-zero count,
 * {@code package \t profileId \t count}, sorted by package then
 * profileId, each line newline-terminated; empty string when there
 * are no badges (including when access was never granted). When the
 * counts change, {@code "badges"} is queued via
 * {@link LauncherBridge#queueEvent(String)} and Rust re-reads
 * {@link #counts(Activity)}; the event itself carries no data.
 */
public final class BadgeBridge {
    private BadgeBridge() {}

    /** Map key: one app in one profile (personal, work, private, ...). */
    private static final class Key {
        final String pkg;
        final int profileId;
        Key(String pkg, int profileId) {
            this.pkg = pkg;
            this.profileId = profileId;
        }
        @Override public boolean equals(Object o) {
            if (this == o) return true;
            if (!(o instanceof Key)) return false;
            Key other = (Key) o;
            return profileId == other.profileId && pkg.equals(other.pkg);
        }
        @Override public int hashCode() {
            return 31 * pkg.hashCode() + profileId;
        }
    }

    /**
     * Immutable snapshot of the current counts; empty until the
     * listener connects. Volatile: written by listener callbacks,
     * read by {@link #counts(Activity)} from the Rust thread.
     */
    private static volatile Map<Key, Integer> snapshot = Collections.emptyMap();

    /**
     * Android user id parsed from UserHandle's toString
     * ("UserHandle{10}"). UserHandle.getIdentifier() is a hidden API,
     * so this mirrors LauncherBridge's profileId parsing exactly —
     * badge profileIds must match the profileId column of listApps
     * for Rust to join counts onto apps.
     */
    private static int profileId(UserHandle user) {
        if (user == null) return 0;
        String s = user.toString();
        int open = s.indexOf('{');
        int close = s.indexOf('}', open + 1);
        if (open >= 0 && close > open) {
            try {
                return Integer.parseInt(s.substring(open + 1, close).trim());
            } catch (NumberFormatException e) {
                // fall through
            }
        }
        return user.equals(Process.myUserHandle()) ? 0 : -1;
    }

    private static String sanitize(String s) {
        if (s == null) return "";
        return s.replace('\t', ' ').replace('\n', ' ').replace('\r', ' ');
    }

    /**
     * Recount from the service's active notifications and publish a new
     * snapshot, queueing {@code "badges"} only if the counts changed.
     *
     * <p>Counting choices, matching standard launchers: ongoing
     * notifications are skipped (media playback, calls, foreground
     * services are status, not unread items), group summaries are
     * skipped so a group counts its children once rather than
     * children-plus-summary, and notifications whose ranking says
     * {@code canShowBadge()} is false are skipped, which is how the
     * user's per-channel "show notification dot" setting is honoured.
     */
    public static void recompute(NotificationListenerService service) {
        if (service == null) return;
        StatusBarNotification[] active;
        try {
            active = service.getActiveNotifications();
        } catch (Exception e) {
            // Not connected (or access revoked mid-flight): keep the
            // last snapshot; onListenerDisconnected clears it.
            return;
        }
        RankingMap rankingMap = null;
        try {
            rankingMap = service.getCurrentRanking();
        } catch (Exception e) {
            // Ranking unavailable: count without the canShowBadge
            // filter rather than showing no badges at all.
        }
        Map<Key, Integer> counts = new HashMap<>();
        Ranking ranking = new Ranking();
        if (active != null) {
            for (StatusBarNotification sbn : active) {
                if (sbn == null || sbn.isOngoing()) continue;
                Notification notification = sbn.getNotification();
                if (notification != null
                        && (notification.flags & Notification.FLAG_GROUP_SUMMARY) != 0) {
                    continue;
                }
                if (rankingMap != null) {
                    try {
                        if (rankingMap.getRanking(sbn.getKey(), ranking)
                                && !ranking.canShowBadge()) {
                            continue;
                        }
                    } catch (Exception e) {
                        // Unrankable entry: count it.
                    }
                }
                String pkg = sbn.getPackageName();
                if (pkg == null || pkg.isEmpty()) continue;
                int profileId = profileId(sbn.getUser());
                Key key = new Key(pkg, profileId);
                Integer count = counts.get(key);
                counts.put(key, count == null ? 1 : count + 1);
            }
        }
        publish(counts);
    }

    /** Drop all counts (listener disconnected / access revoked). */
    public static void clear() {
        publish(Collections.<Key, Integer>emptyMap());
    }

    /** Swap in a new immutable snapshot; notify Rust only on change. */
    private static void publish(Map<Key, Integer> counts) {
        Map<Key, Integer> next = counts.isEmpty()
                ? Collections.<Key, Integer>emptyMap()
                : Collections.unmodifiableMap(new HashMap<>(counts));
        synchronized (BadgeBridge.class) {
            if (next.equals(snapshot)) return;
            snapshot = next;
        }
        LauncherBridge.queueEvent("badges");
    }

    /**
     * Current badge counts, {@code package \t profileId \t count} per
     * line (see class doc). Counts come from the in-memory
     * snapshot; the Activity is used only to filter out profiles
     * that are locked right now (Private Space), whose package
     * names must not leak through a stale snapshot taken before
     * locking. Filtering is at read time, so counts reappear
     * after unlock if the notifications are still active.
     */
    public static String counts(Activity activity) {
        Map<Key, Integer> current = snapshot;
        if (current.isEmpty()) return "";
        Set<Integer> locked = LauncherBridge.lockedProfileIds(activity);
        List<Key> keys = new ArrayList<>(current.keySet());
        Collections.sort(keys, new Comparator<Key>() {
            @Override public int compare(Key a, Key b) {
                int byPackage = a.pkg.compareTo(b.pkg);
                return byPackage != 0 ? byPackage
                        : Integer.compare(a.profileId, b.profileId);
            }
        });
        StringBuilder sb = new StringBuilder();
        for (Key key : keys) {
            if (locked.contains(key.profileId)) continue;
            sb.append(sanitize(key.pkg)).append('\t')
              .append(key.profileId).append('\t')
              .append(current.get(key)).append('\n');
        }
        return sb.toString();
    }

    /**
     * Whether the user has enabled notification access for our
     * listener. Reads the {@code enabled_notification_listeners}
     * secure setting (colon-separated flattened component names) and
     * compares whole components, so a similarly named package or class
     * cannot false-positive the way a substring check could.
     */
    public static boolean accessEnabled(Activity activity) {
        if (activity == null) return false;
        try {
            String enabled = Settings.Secure.getString(
                    activity.getContentResolver(), "enabled_notification_listeners");
            if (enabled == null || enabled.isEmpty()) return false;
            ComponentName ours = new ComponentName(
                    activity.getPackageName(), BadgeListenerService.class.getName());
            for (String entry : enabled.split(":")) {
                ComponentName component = ComponentName.unflattenFromString(entry.trim());
                if (ours.equals(component)) return true;
            }
        } catch (Exception e) {
            // Unreadable setting: report disabled; the settings screen
            // remains the source of truth for the user.
        }
        return false;
    }

    /**
     * Open the system notification-access settings so the user can
     * opt in (or out). Falls back to our app-details page, from which
     * the same toggle is reachable on most OEM builds.
     */
    public static void openAccessSettings(Activity activity) {
        if (activity == null) return;
        try {
            activity.startActivity(
                    new Intent(Settings.ACTION_NOTIFICATION_LISTENER_SETTINGS));
        } catch (Exception e) {
            try {
                activity.startActivity(new Intent(
                        Settings.ACTION_APPLICATION_DETAILS_SETTINGS,
                        Uri.fromParts("package", activity.getPackageName(), null)));
            } catch (Exception ignored) {
                // nothing sensible left to try
            }
        }
    }
}
