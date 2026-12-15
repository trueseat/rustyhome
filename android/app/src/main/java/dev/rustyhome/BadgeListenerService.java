package dev.rustyhome;

import android.service.notification.NotificationListenerService;
import android.service.notification.StatusBarNotification;

/**
 * Notification listener whose sole job is feeding badge counts to
 * {@link BadgeBridge}. Declared in the manifest with
 * {@code BIND_NOTIFICATION_LISTENER_SERVICE}; it only runs after the
 * user explicitly enables notification access for rustyhome in system
 * settings (opt-in, off by default, cannot be self-granted).
 *
 * <p>Privacy: the posted/removed callbacks deliberately ignore their
 * {@link StatusBarNotification} argument — no title, text, extras, or
 * ticker is ever read here or in {@link BadgeBridge}, nothing is
 * logged, and nothing is persisted. Every callback just triggers a
 * recount of package + profile + flags; see {@link BadgeBridge} for
 * the full contract. Recounting from {@code getActiveNotifications()}
 * on each change (instead of incrementally tracking posts/removals)
 * keeps the counts self-correcting after missed or coalesced events;
 * the active set is small and changes are user-paced.
 */
public final class BadgeListenerService extends NotificationListenerService {

    @Override
    public void onListenerConnected() {
        BadgeBridge.recompute(this);
    }

    @Override
    public void onNotificationPosted(StatusBarNotification sbn) {
        BadgeBridge.recompute(this);
    }

    @Override
    public void onNotificationRemoved(StatusBarNotification sbn) {
        BadgeBridge.recompute(this);
    }

    /**
     * Ranking changes can flip {@code canShowBadge()} (e.g. the user
     * toggles a channel's notification-dot setting) without any
     * notification being posted or removed, so recount then too.
     */
    @Override
    public void onNotificationRankingUpdate(RankingMap rankingMap) {
        BadgeBridge.recompute(this);
    }

    @Override
    public void onListenerDisconnected() {
        // Access revoked or listener unbound: badges must not linger.
        BadgeBridge.clear();
    }
}
