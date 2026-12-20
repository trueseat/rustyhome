package dev.rustyhome;

import android.app.Activity;
import android.app.WallpaperManager;
import android.app.role.RoleManager;
import android.content.BroadcastReceiver;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.content.pm.LauncherActivityInfo;
import android.content.pm.LauncherApps;
import android.content.pm.PackageInfo;
import android.content.pm.PackageManager;
import android.content.pm.ShortcutInfo;
import android.content.res.Configuration;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.Paint;
import android.graphics.Path;
import android.graphics.PorterDuff;
import android.graphics.PorterDuffXfermode;
import android.graphics.RectF;
import android.graphics.drawable.AdaptiveIconDrawable;
import android.graphics.drawable.Drawable;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Debug;
import android.os.Handler;
import android.os.Looper;
import android.os.Process;
import android.os.UserHandle;
import android.os.UserManager;
import android.provider.Settings;
import android.util.Base64;
import android.view.View;
import android.view.accessibility.AccessibilityManager;

import java.io.ByteArrayOutputStream;
import java.io.File;
import java.util.ArrayDeque;
import java.util.ArrayList;
import java.util.Collections;
import java.util.Comparator;
import java.util.HashMap;
import java.util.HashSet;
import java.util.Iterator;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Set;

/**
 * Thin Java bridge called from Rust via JNI (rustyhome-platform crate).
 * All data stays on device; nothing here touches the network. The
 * only permission anything here needs is EXPAND_STATUS_BAR (normal
 * level, install-time) for {@link #expandNotifications}.
 *
 * <p>Wire formats (tab-separated, labels/ids sanitized of tab/newline):
 * <ul>
 *   <li>listApps, one app per line:
 *       key \t label \t package \t base64-png-icon \t class \t profileId
 *       \t profileSerial \t isManaged(0/1) \t isQuiet(0/1)
 *       \t versionCode \t lastUpdateMs \t isPrivate(0/1) \t isLocked(0/1)
 *       \t firstInstallMs.
 *       Apps of a locked Private Space profile are never listed (the
 *       profile is not even queried); a paused work/clone profile's
 *       apps are listed with isQuiet=1, as before.</li>
 *   <li>shortcuts, one per line: id \t label (one app, rank order,
 *       enabled only, capped; empty for a quiet profile)</li>
 *   <li>listAllShortcuts (search sweep), one shortcut per line:
 *       appKey \t shortcutId \t label \t appLabel \t package
 *       \t profileId \t profileSerial \t rank \t kindMask
 *       (1=dynamic, 2=manifest, 4=pinned) \t isManaged(0/1)
 *       \t isPrivate(0/1). Quiet profiles (locked Private Space,
 *       paused work/clone) contribute nothing and are not queried.
 *       Capped per app and in total; a cap hit also queues a
 *       "shortcuts_sweep_truncated" event. Empty when we are not
 *       the default launcher (no shortcut-host permission).</li>
 *   <li>pollEvents, one event per line, e.g. "added &lt;pkg&gt; &lt;profileId&gt;",
 *       "removed/changed/available/unavailable/shortcuts ...", "resume",
 *       "trim", "home_intent" (explicit MAIN+HOME / MAIN+LAUNCHER intent;
 *       Rust resets to the home surface), "profile_available
 *       &lt;profileId&gt;" / "profile_unavailable &lt;profileId&gt;" /
 *       "profile_removed &lt;profileId&gt;" (profile lock/pause/unlock
 *       broadcasts; Rust must re-list apps, profiles and the shortcut
 *       sweep and drop cached rows for an unavailable profile)</li>
 *   <li>launch/appInfo/uninstall/launchShortcut return "ok" on success,
 *       otherwise a one-line error message.</li>
 *   <li>configInfo: fontScale \t uiMode \t night(0 undefined, 1 no,
 *       2 yes) \t densityDpi. MainActivity also queues a
 *       "config_changed &lt;fontScale&gt; &lt;uiMode&gt; &lt;night&gt;"
 *       event on configuration change; poll configInfo at startup and
 *       on resume too (font-scale changes recreate the activity).</li>
 *   <li>listProfiles, one profile per line: profileId \t profileSerial
 *       \t isManaged(0/1) \t isQuiet(0/1) \t isPrimary(0/1)
 *       \t isPrivate(0/1) \t isLocked(0/1)
 *       \t entrypointHidden(0/1). Feeds the pause/resume UI
 *       (WidgetBridge.setProfileQuiet) and the backup export
 *       exclusion (Private Space items stay out unless the user
 *       explicitly opts in). isPrivate is only known on API 35+
 *       (LauncherUserInfo user type); Private Space itself is an
 *       API 35+ feature, so 0 below that is truthful. isLocked is a
 *       Private Space profile in quiet mode (locked); its row is
 *       still listed so the shell can offer an unlock entrypoint,
 *       but none of its apps/shortcuts are enumerated anywhere.
 *       entrypointHidden mirrors the system's
 *       private_space_entrypoint_hidden user config: when 1 and
 *       locked, the shell must not show even the entrypoint.</li>
 * </ul>
 */
public final class LauncherBridge {
    private LauncherBridge() {}

    private static final class Target {
        final ComponentName component;
        final UserHandle user;
        final boolean managed;
        final boolean privateProfile;
        final int profileId;
        final long profileSerial;
        LauncherActivityInfo info;
        Target(LauncherActivityInfo info, ProfileState profile) {
            this.info = info;
            this.component = info.getComponentName();
            this.user = info.getUser();
            this.managed = profile.managed;
            this.privateProfile = profile.privateProfile;
            this.profileId = profile.profileId;
            this.profileSerial = profile.serial;
        }
    }

    /**
     * One profile's classification + state, computed once per
     * enumeration so listApps / listAllShortcuts / listProfiles all
     * agree. {@code locked} is the fail-closed "must not enumerate
     * or reveal anything from this profile" state: a Private Space
     * profile in quiet mode, or (API 35+) a non-primary quiet
     * profile whose user type could not be determined — it might
     * be Private Space, so its apps/shortcuts stay hidden until a
     * later enumeration classifies it. A paused work/clone profile
     * (type known, quiet) is not locked: its apps stay listed with
     * isQuiet=1, but its shortcuts are not enumerated (they cannot
     * launch while paused).
     */
    static final class ProfileState {
        final UserHandle user;
        final int profileId;
        final long serial;
        final boolean primary;
        final boolean managed;
        final boolean privateProfile;
        final boolean quiet;
        final boolean locked;
        final boolean entrypointHidden;
        ProfileState(UserHandle user, int profileId, long serial, boolean primary,
                     boolean managed, boolean privateProfile, boolean quiet,
                     boolean locked, boolean entrypointHidden) {
            this.user = user;
            this.profileId = profileId;
            this.serial = serial;
            this.primary = primary;
            this.managed = managed;
            this.privateProfile = privateProfile;
            this.quiet = quiet;
            this.locked = locked;
            this.entrypointHidden = entrypointHidden;
        }
    }

    // Shortcut sweep caps (mirrored in rustyhome-platform's parser).
    // Per app keeps search useful without one chatty app flooding
    // it; the total bounds the wire string and the Rust index.
    static final int MAX_SHORTCUTS_PER_APP = 20;
    static final int MAX_SHORTCUTS_TOTAL = 1024;
    /** Packages queried per profile in one sweep (query-cost guard). */
    private static final int MAX_SWEEP_PACKAGES_PER_PROFILE = 512;
    private static final int MAX_SHORTCUT_LABEL_CHARS = 200;
    // Shortcut kind bits in the listAllShortcuts wire format.
    private static final int KIND_DYNAMIC = 1;
    private static final int KIND_MANIFEST = 2;
    private static final int KIND_PINNED = 4;

    /** Launch targets from the most recent listApps, by opaque key. */
    private static final Map<String, Target> TARGETS = new HashMap<>();
    /** ShortcutInfo by app key, then by sanitized shortcut id. */
    private static final Map<String, Map<String, ShortcutInfo>> SHORTCUTS = new HashMap<>();

    private static final int MAX_EVENTS = 512;
    private static final ArrayDeque<String> EVENTS = new ArrayDeque<>();
    private static boolean callbacksRegistered;
    private static boolean profileReceiverRegistered;
    /** Application context (never an Activity), for state checks in callbacks. */
    private static Context appContext;

    private static final LauncherApps.Callback CALLBACK = new LauncherApps.Callback() {
        @Override public void onPackageRemoved(String pkg, UserHandle user) {
            // Drop cached targets/shortcuts at once: a removed app
            // must not stay launchable from cache until the reload.
            purgePackageCaches(pkg, user);
            purgePackageVersionAndIcons(pkg);
            queueEvent("removed " + pkg + " " + profileId(user));
        }
        @Override public void onPackageAdded(String pkg, UserHandle user) {
            queueEvent("added " + pkg + " " + profileId(user));
        }
        @Override public void onPackageChanged(String pkg, UserHandle user) {
            // An update can change the icon and version fields;
            // drop both caches so the next enumeration re-reads.
            purgePackageVersionAndIcons(pkg);
            queueEvent("changed " + pkg + " " + profileId(user));
        }
        @Override public void onPackagesAvailable(String[] pkgs, UserHandle user, boolean replacing) {
            for (String pkg : pkgs) queueEvent("available " + pkg + " " + profileId(user));
        }
        @Override public void onPackagesUnavailable(String[] pkgs, UserHandle user, boolean replacing) {
            for (String pkg : pkgs) queueEvent("unavailable " + pkg + " " + profileId(user));
        }
        @Override public void onPackagesSuspended(String[] pkgs, UserHandle user) {
            for (String pkg : pkgs) queueEvent("changed " + pkg + " " + profileId(user));
        }
        @Override public void onPackagesUnsuspended(String[] pkgs, UserHandle user) {
            for (String pkg : pkgs) queueEvent("changed " + pkg + " " + profileId(user));
        }
        @Override public void onShortcutsChanged(String pkg, List<ShortcutInfo> shortcuts, UserHandle user) {
            // Never store the delivered list: for a quiet/locked
            // profile it must not enter any cache, and for an
            // available profile the next sweep/menu query re-reads
            // it under the caps. The event alone tells Rust to
            // drop its cached rows for this app.
            if (isQuietNow(user)) purgePackageShortcutCaches(pkg, user);
            queueEvent("shortcuts " + pkg + " " + profileId(user));
        }
    };

    /**
     * Profile lock/pause/unlock broadcasts (protected system
     * broadcasts, runtime-registered only). On unavailable the
     * profile's cached targets/shortcuts are purged immediately —
     * before Rust even polls the event — so nothing from a newly
     * locked Private Space stays launchable or discoverable.
     * Action strings are literals: the generic ACTION_PROFILE_*
     * constants are API 34/35+, and a literal is the same string
     * on every version.
     */
    private static final BroadcastReceiver PROFILE_RECEIVER = new BroadcastReceiver() {
        @Override public void onReceive(Context context, Intent intent) {
            if (intent == null || intent.getAction() == null) return;
            UserHandle user = profileUserExtra(intent);
            int pid = profileId(user);
            String action = intent.getAction();
            if (action.endsWith("PROFILE_UNAVAILABLE")
                    || action.endsWith("PROFILE_INACCESSIBLE")) {
                if (user != null) purgeProfileCaches(user);
                queueEvent("profile_unavailable " + pid);
            } else if (action.endsWith("PROFILE_REMOVED")) {
                if (user != null) purgeProfileCaches(user);
                queueEvent("profile_removed " + pid);
            } else if (action.endsWith("PROFILE_AVAILABLE")
                    || action.endsWith("PROFILE_ACCESSIBLE")
                    || action.endsWith("PROFILE_ADDED")
                    || action.endsWith("PROFILE_UNLOCKED")) {
                queueEvent("profile_available " + pid);
            }
        }
    };

    private static UserHandle profileUserExtra(Intent intent) {
        try {
            if (Build.VERSION.SDK_INT >= 33) {
                return intent.getParcelableExtra(Intent.EXTRA_USER, UserHandle.class);
            }
            @SuppressWarnings("deprecation")
            UserHandle user = intent.getParcelableExtra(Intent.EXTRA_USER);
            return user;
        } catch (Exception e) {
            return null;
        }
    }

    /** Queue an event for Rust's poll_events. Also used by MainActivity. */
    public static void queueEvent(String event) {
        synchronized (EVENTS) {
            while (EVENTS.size() >= MAX_EVENTS) EVENTS.pollFirst();
            EVENTS.addLast(event);
        }
    }

    /**
     * Register the LauncherApps package callback and the profile
     * state receiver once per process. Each is retried on a later
     * call if registration fails.
     */
    public static void ensureCallbacks(Activity activity) {
        synchronized (LauncherBridge.class) {
            if (activity == null) return;
            if (appContext == null) appContext = activity.getApplicationContext();
            if (!callbacksRegistered) {
                try {
                    LauncherApps launcherApps =
                            (LauncherApps) activity.getSystemService(Context.LAUNCHER_APPS_SERVICE);
                    if (launcherApps != null) {
                        launcherApps.registerCallback(CALLBACK, new Handler(Looper.getMainLooper()));
                        callbacksRegistered = true;
                    }
                } catch (Exception e) {
                    // Leave unregistered; a later call retries.
                }
            }
            if (!profileReceiverRegistered && appContext != null) {
                try {
                    IntentFilter filter = new IntentFilter();
                    if (Build.VERSION.SDK_INT >= 35) {
                        // Generic profile broadcasts cover managed,
                        // private and clone profiles. Registering
                        // the managed variants too would double-fire
                        // for work profiles, so pick one family.
                        filter.addAction("android.intent.action.PROFILE_AVAILABLE");
                        filter.addAction("android.intent.action.PROFILE_UNAVAILABLE");
                        filter.addAction("android.intent.action.PROFILE_ACCESSIBLE");
                        filter.addAction("android.intent.action.PROFILE_INACCESSIBLE");
                        filter.addAction("android.intent.action.PROFILE_ADDED");
                        filter.addAction("android.intent.action.PROFILE_REMOVED");
                    } else {
                        filter.addAction(Intent.ACTION_MANAGED_PROFILE_AVAILABLE);
                        filter.addAction(Intent.ACTION_MANAGED_PROFILE_UNAVAILABLE);
                        filter.addAction(Intent.ACTION_MANAGED_PROFILE_UNLOCKED);
                        filter.addAction(Intent.ACTION_MANAGED_PROFILE_ADDED);
                        filter.addAction(Intent.ACTION_MANAGED_PROFILE_REMOVED);
                    }
                    if (Build.VERSION.SDK_INT >= 33) {
                        appContext.registerReceiver(PROFILE_RECEIVER, filter,
                                Context.RECEIVER_NOT_EXPORTED);
                    } else {
                        appContext.registerReceiver(PROFILE_RECEIVER, filter);
                    }
                    profileReceiverRegistered = true;
                } catch (Exception e) {
                    // Leave unregistered; a later call retries. State
                    // is still re-checked at every enumeration.
                }
            }
        }
    }

    // ---- cache purging (locked/removed profiles must not leak) ---------

    /** Drop every cached target/shortcut belonging to {@code user}. */
    private static void purgeProfileCaches(UserHandle user) {
        if (user == null) return;
        Set<String> keys = new HashSet<>();
        Set<Long> serials = new HashSet<>();
        synchronized (TARGETS) {
            Iterator<Map.Entry<String, Target>> it = TARGETS.entrySet().iterator();
            while (it.hasNext()) {
                Map.Entry<String, Target> entry = it.next();
                if (user.equals(entry.getValue().user)) {
                    keys.add(entry.getKey());
                    serials.add(entry.getValue().profileSerial);
                    it.remove();
                }
            }
        }
        synchronized (SHORTCUTS) {
            for (String key : keys) SHORTCUTS.remove(key);
        }
        // Rendered icons reveal the app just as much as its row:
        // a locked profile's icons must not be served from cache.
        for (long serial : serials) purgeIconCacheForSerial(serial);
    }

    private static void purgePackageCaches(String pkg, UserHandle user) {
        if (pkg == null || user == null) return;
        Set<String> keys = new HashSet<>();
        synchronized (TARGETS) {
            Iterator<Map.Entry<String, Target>> it = TARGETS.entrySet().iterator();
            while (it.hasNext()) {
                Map.Entry<String, Target> entry = it.next();
                Target target = entry.getValue();
                if (user.equals(target.user)
                        && pkg.equals(target.component.getPackageName())) {
                    keys.add(entry.getKey());
                    it.remove();
                }
            }
        }
        synchronized (SHORTCUTS) {
            for (String key : keys) SHORTCUTS.remove(key);
        }
    }

    private static void purgePackageShortcutCaches(String pkg, UserHandle user) {
        if (pkg == null || user == null) return;
        Set<String> keys = new HashSet<>();
        synchronized (TARGETS) {
            for (Map.Entry<String, Target> entry : TARGETS.entrySet()) {
                Target target = entry.getValue();
                if (user.equals(target.user)
                        && pkg.equals(target.component.getPackageName())) {
                    keys.add(entry.getKey());
                }
            }
        }
        synchronized (SHORTCUTS) {
            for (String key : keys) SHORTCUTS.remove(key);
        }
    }

    private static String sanitize(String s) {
        if (s == null) return "";
        return s.replace('\t', ' ').replace('\n', ' ').replace('\r', ' ');
    }

    private static String errorString(Exception e) {
        String msg = e.getMessage();
        return "error: " + e.getClass().getSimpleName()
                + (msg == null || msg.isEmpty() ? "" : ": " + sanitize(msg));
    }

    /** Android user id parsed from UserHandle's toString ("UserHandle{10}"). */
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

    /** LauncherUserInfo facts (API 35+); type null when unknown. */
    private static final class UserTypeInfo {
        String type;
        boolean entrypointHidden;
    }

    private static UserTypeInfo userTypeInfo(LauncherApps launcherApps, UserHandle user) {
        UserTypeInfo result = new UserTypeInfo();
        if (Build.VERSION.SDK_INT >= 35 && launcherApps != null) {
            // LauncherUserInfo (API 35+) distinguishes managed from
            // private space / clone profiles. Guarded: never
            // invoked below 35.
            try {
                android.content.pm.LauncherUserInfo info = launcherApps.getLauncherUserInfo(user);
                if (info != null) {
                    result.type = info.getUserType();
                    // LauncherUserInfo.getUserConfig() and its
                    // PRIVATE_SPACE_ENTRYPOINT_HIDDEN bundle key
                    // postdate compileSdk 35, so read them
                    // reflectively: present on newer Android
                    // (where the hidden-entrypoint state exists),
                    // absent means not hidden. Public API only.
                    try {
                        Object config = info.getClass()
                                .getMethod("getUserConfig").invoke(info);
                        if (config instanceof Bundle) {
                            result.entrypointHidden = ((Bundle) config).getBoolean(
                                    "private_space_entrypoint_hidden", false);
                        }
                    } catch (Exception e) {
                        // Older Android: no hidden-entrypoint config.
                    }
                }
            } catch (Exception e) {
                // fall through: type unknown (handled fail-closed
                // by profileState when the profile is quiet)
            }
        }
        return result;
    }

    private static boolean isPrivateType(String type) {
        // UserManager.USER_TYPE_PROFILE_PRIVATE value; matched by
        // suffix so an OEM-namespaced variant still counts.
        return type != null && type.endsWith(".PRIVATE");
    }

    /**
     * Classify one profile and read its state. This is the single
     * place locked/paused/hidden is decided; every enumeration
     * (apps, shortcuts, widget providers, badges, profile list)
     * goes through it so they cannot disagree.
     *
     * <p>Fail-closed rules: if the quiet check throws for a
     * non-primary profile it counts as quiet; on API 35+ a quiet
     * non-primary profile whose type is unknown counts as locked
     * (it might be Private Space). isPrivate itself stays
     * positive-identification only, so backup exclusion never
     * silently drops a work/clone profile it failed to classify —
     * but enumeration still hides it while quiet+unknown.
     */
    static ProfileState profileState(LauncherApps launcherApps,
                                     UserManager um, UserHandle user) {
        boolean primary = user.equals(Process.myUserHandle());
        int pid = profileId(user);
        UserTypeInfo typeInfo = primary ? new UserTypeInfo()
                : userTypeInfo(launcherApps, user);
        boolean privateProfile = !primary && isPrivateType(typeInfo.type);
        boolean managed;
        if (primary) {
            managed = false;
        } else if (typeInfo.type != null) {
            managed = UserManager.USER_TYPE_PROFILE_MANAGED.equals(typeInfo.type);
        } else {
            // No public API for "is this other profile managed"
            // below API 35 (UserManager.isManagedProfile(int) is
            // hidden), and the type call can fail above it.
            // Non-primary profiles exposed to a launcher are work
            // profiles in practice (OEM clone profiles are the
            // known false positive).
            managed = true;
        }
        boolean quiet;
        if (primary) {
            quiet = false;
        } else {
            try {
                quiet = um != null && um.isQuietModeEnabled(user);
                if (um == null) quiet = true;
            } catch (Exception e) {
                quiet = true;
            }
        }
        boolean locked = quiet && !primary
                && (privateProfile
                    || (Build.VERSION.SDK_INT >= 35 && typeInfo.type == null));
        long serial = serialFor(um, user, pid, primary);
        return new ProfileState(user, pid, serial, primary, managed,
                privateProfile, quiet, locked,
                privateProfile && typeInfo.entrypointHidden);
    }

    /** All LauncherApps profiles with state, deduped by profile id. */
    static List<ProfileState> profileStates(Context context, LauncherApps launcherApps) {
        List<ProfileState> states = new ArrayList<>();
        if (launcherApps == null) return states;
        UserManager um = context != null
                ? (UserManager) context.getSystemService(Context.USER_SERVICE) : null;
        List<UserHandle> profiles;
        try {
            profiles = launcherApps.getProfiles();
        } catch (Exception e) {
            return states;
        }
        if (profiles == null) return states;
        Set<Integer> seen = new HashSet<>();
        for (UserHandle profile : profiles) {
            if (profile == null) continue;
            ProfileState state = profileState(launcherApps, um, profile);
            if (seen.add(state.profileId)) states.add(state);
        }
        return states;
    }

    /** True when this profile must reveal nothing (locked Private Space). */
    static boolean isLockedProfile(Context context, LauncherApps launcherApps,
                                   UserHandle user) {
        if (user == null || user.equals(Process.myUserHandle())) return false;
        UserManager um = context != null
                ? (UserManager) context.getSystemService(Context.USER_SERVICE) : null;
        return profileState(launcherApps, um, user).locked;
    }

    /** Profile ids currently locked, for badge/provider filtering. */
    static Set<Integer> lockedProfileIds(Context context) {
        Set<Integer> locked = new HashSet<>();
        if (context == null) return locked;
        LauncherApps launcherApps =
                (LauncherApps) context.getSystemService(Context.LAUNCHER_APPS_SERVICE);
        for (ProfileState state : profileStates(context, launcherApps)) {
            if (state.locked) locked.add(state.profileId);
        }
        return locked;
    }

    /**
     * Quiet check from a callback (no Activity at hand). Unknown
     * counts as quiet for non-primary profiles: the only use is
     * deciding whether to purge shortcut caches, where purging is
     * the safe direction.
     */
    private static boolean isQuietNow(UserHandle user) {
        if (user == null || user.equals(Process.myUserHandle())) return false;
        Context context = appContext;
        if (context == null) return true;
        try {
            UserManager um = (UserManager) context.getSystemService(Context.USER_SERVICE);
            return um == null || um.isQuietModeEnabled(user);
        } catch (Exception e) {
            return true;
        }
    }

    /**
     * True when {@code target}'s profile is locked right now.
     * Only private targets pay the state re-check; work/clone
     * targets keep the system behaviour (launch prompts to
     * unpause). A locked result also purges the profile's caches.
     */
    private static boolean targetLockedNow(Activity activity, Target target) {
        if (target == null || !target.privateProfile) return false;
        LauncherApps launcherApps = launcherApps(activity);
        UserManager um = (UserManager) activity.getSystemService(Context.USER_SERVICE);
        boolean locked = profileState(launcherApps, um, target.user).locked;
        if (locked) purgeProfileCaches(target.user);
        return locked;
    }

    /**
     * Profile serial, with a synthetic negative fallback for
     * non-primary profiles when the system lookup fails: app keys
     * embed the serial, and two profiles both reporting 0 would
     * collide in TARGETS and could cross-launch. Negative serials
     * never come from the system, so they cannot collide with a
     * real one; the same fallback is used in every wire format.
     */
    private static long serialFor(UserManager um, UserHandle user, int pid, boolean primary) {
        long serial = 0;
        try {
            serial = um != null ? um.getSerialNumberForUser(user) : 0;
        } catch (Exception e) {
            serial = 0;
        }
        if (serial == 0 && !primary) return -(Math.abs((long) pid) + 1L);
        return serial;
    }

    /**
     * [versionCode, lastUpdateMs, firstInstallMs] by package,
     * cached process-wide: listApps used to re-query
     * PackageManager for every app on every enumeration, which
     * is binder IPC per app on old devices. Entries are purged
     * by the LauncherApps callback on package changed/removed,
     * so an update is picked up on the next enumeration. The
     * map is bounded; overflow clears it wholesale (a re-query
     * round is cheaper than LRU bookkeeping here).
     */
    private static final int MAX_VERSION_CACHE = 1024;
    private static final Map<String, long[]> VERSION_CACHE = new HashMap<>();

    private static void purgePackageVersionAndIcons(String pkg) {
        if (pkg == null) return;
        synchronized (VERSION_CACHE) {
            VERSION_CACHE.remove(pkg);
        }
        purgeIconCacheForPackage(pkg);
    }

    /**
     * [versionCode, lastUpdateMs, firstInstallMs] via PackageManager, 0s if unknown.
     * Note: this queries the primary profile's PackageManager, so an app
     * installed only in a work profile reports 0/0 (there is no public
     * cross-profile PackageInfo API).
     */
    private static long[] packageVersion(Activity activity, String pkg) {
        synchronized (VERSION_CACHE) {
            long[] cached = VERSION_CACHE.get(pkg);
            if (cached != null) return cached;
        }
        long[] result = new long[] {0, 0, 0};
        try {
            PackageInfo info = activity.getPackageManager().getPackageInfo(pkg, 0);
            result[0] = Build.VERSION.SDK_INT >= 28
                    ? info.getLongVersionCode() : info.versionCode;
            result[1] = info.lastUpdateTime;
            result[2] = info.firstInstallTime;
        } catch (PackageManager.NameNotFoundException | RuntimeException e) {
            // keep 0/0
        }
        synchronized (VERSION_CACHE) {
            if (VERSION_CACHE.size() >= MAX_VERSION_CACHE) VERSION_CACHE.clear();
            VERSION_CACHE.put(pkg, result);
        }
        return result;
    }

    // ---- icon rendering -------------------------------------------------

    /** Density (dpi) to request so a nominal 48dp icon covers sizePx. */
    private static int densityFor(int sizePx) {
        return Math.max(160, Math.min(640, sizePx * 10 / 3));
    }

    private static Path shapePath(String shape, int size) {
        Path path = new Path();
        float s = size;
        if ("square".equals(shape)) {
            path.addRect(0, 0, s, s, Path.Direction.CW);
        } else if ("rounded_square".equals(shape)) {
            float r = s * 0.25f;
            path.addRoundRect(new RectF(0, 0, s, s), r, r, Path.Direction.CW);
        } else if ("teardrop".equals(shape)) {
            float r = s * 0.5f;
            float small = s * 0.12f;
            // radii order: TL, TR, BR, BL (x,y pairs); BR is the point.
            float[] radii = {r, r, r, r, small, small, r, r};
            path.addRoundRect(new RectF(0, 0, s, s), radii, Path.Direction.CW);
        } else if ("squircle".equals(shape)) {
            // Superellipse |x|^4 + |y|^4 = 1 sampled as a polygon;
            // at icon sizes 72 segments are indistinguishable from curves.
            float c = s / 2f;
            int segments = 72;
            for (int i = 0; i <= segments; i++) {
                double t = 2.0 * Math.PI * i / segments;
                double cos = Math.cos(t);
                double sin = Math.sin(t);
                float x = c + c * (float) (Math.signum(cos) * Math.pow(Math.abs(cos), 0.5));
                float y = c + c * (float) (Math.signum(sin) * Math.pow(Math.abs(sin), 0.5));
                if (i == 0) path.moveTo(x, y); else path.lineTo(x, y);
            }
            path.close();
        } else { // "circle" and anything unknown
            path.addCircle(s / 2f, s / 2f, s / 2f, Path.Direction.CW);
        }
        return path;
    }

    private static int themedColor(Activity activity, boolean night, boolean background) {
        try {
            int res;
            if (background) {
                res = night ? android.R.color.system_accent2_800
                            : android.R.color.system_accent1_100;
            } else {
                res = night ? android.R.color.system_accent1_200
                            : android.R.color.system_accent1_700;
            }
            return activity.getColor(res);
        } catch (Exception e) {
            return background ? (night ? Color.rgb(0x2B, 0x36, 0x45) : Color.rgb(0xD3, 0xE3, 0xFD))
                              : (night ? Color.rgb(0xA8, 0xC7, 0xFA) : Color.rgb(0x0B, 0x57, 0xD0));
        }
    }

    private static void drawLayer(Drawable layer, Canvas canvas, int size) {
        if (layer == null) return;
        // Adaptive layers live in a 108dp viewport whose center 72dp is
        // visible; expand bounds by 1.5x so the 72dp viewport fills the
        // bitmap exactly.
        int inset = Math.round(size * 0.25f);
        Drawable d = layer.mutate();
        d.setBounds(-inset, -inset, size + inset, size + inset);
        d.draw(canvas);
    }

    /**
     * Hard cap on rendered icon size. Was 1024: a single icon at
     * that size is a 4 MiB bitmap plus PNG/base64 copies, for a
     * glyph the shell shows at well under 200px. 256px covers
     * the largest home/dock rendering on xxxhdpi with headroom
     * and bounds decode + encode cost on old devices. Requests
     * above the cap are rendered at the cap (the shell scales
     * the PNG to its slot either way).
     */
    static final int MAX_ICON_PX = 256;

    static int clampIconPx(int sizePx) {
        return Math.max(1, Math.min(MAX_ICON_PX, sizePx));
    }

    /**
     * Icon size for listApps rows: ~56dp at the display density,
     * clamped to 96..144px. Low-density (old) devices get a
     * smaller bitmap to decode/encode/cache per app; high-density
     * devices keep the previous 144px. The shell scales the PNG
     * to its slot, so this only trades sharpness it cannot show
     * for memory it can feel.
     */
    private static int listIconSizePx(Activity activity) {
        int dpi = activity.getResources().getDisplayMetrics().densityDpi;
        int px = Math.round(56f * dpi / 160f);
        return Math.max(96, Math.min(144, px));
    }

    // Rendered-icon cache: listApps re-rendered every app's icon
    // (drawable load + rasterize + PNG + base64) on every
    // enumeration. Keyed by app key + size + shape + themed +
    // night + managed + versionCode + lastUpdateMs, so an app
    // update misses naturally even if a callback is lost; the
    // LauncherApps callback and profile purges also drop entries
    // eagerly. Bounded by entries and total base64 chars; eldest
    // (least recently used) evicted first.
    private static final int MAX_ICON_CACHE_ENTRIES = 192;
    private static final int MAX_ICON_CACHE_CHARS = 4_000_000;
    private static final Map<String, String> ICON_CACHE =
            new LinkedHashMap<String, String>(64, 0.75f, true);
    private static int iconCacheChars;

    private static String iconCacheKey(String appKey, int size, String shape,
                                       boolean themed, boolean night,
                                       boolean managed, long[] version) {
        return appKey + '|' + size + '|' + shape + '|' + (themed ? 1 : 0)
                + '|' + (night ? 1 : 0) + '|' + (managed ? 1 : 0)
                + '|' + version[0] + '|' + version[1];
    }

    private static String iconCacheGet(String key) {
        synchronized (ICON_CACHE) {
            return ICON_CACHE.get(key);
        }
    }

    private static void iconCachePut(String key, String base64) {
        if (base64 == null || base64.isEmpty()) return;
        synchronized (ICON_CACHE) {
            String previous = ICON_CACHE.put(key, base64);
            iconCacheChars += base64.length()
                    - (previous == null ? 0 : previous.length());
            Iterator<Map.Entry<String, String>> it =
                    ICON_CACHE.entrySet().iterator();
            while ((ICON_CACHE.size() > MAX_ICON_CACHE_ENTRIES
                    || iconCacheChars > MAX_ICON_CACHE_CHARS) && it.hasNext()) {
                Map.Entry<String, String> eldest = it.next();
                if (eldest.getKey().equals(key) && ICON_CACHE.size() > 1) continue;
                iconCacheChars -= eldest.getValue().length();
                it.remove();
            }
        }
    }

    private static void purgeIconCacheForPackage(String pkg) {
        String prefix = pkg + "/";
        synchronized (ICON_CACHE) {
            Iterator<Map.Entry<String, String>> it =
                    ICON_CACHE.entrySet().iterator();
            while (it.hasNext()) {
                Map.Entry<String, String> entry = it.next();
                if (entry.getKey().startsWith(prefix)) {
                    iconCacheChars -= entry.getValue().length();
                    it.remove();
                }
            }
        }
    }

    private static void purgeIconCacheForSerial(long serial) {
        String marker = "@" + serial + "|";
        synchronized (ICON_CACHE) {
            Iterator<Map.Entry<String, String>> it =
                    ICON_CACHE.entrySet().iterator();
            while (it.hasNext()) {
                Map.Entry<String, String> entry = it.next();
                if (entry.getKey().contains(marker)) {
                    iconCacheChars -= entry.getValue().length();
                    it.remove();
                }
            }
        }
    }

    /**
     * Apply the icon shape as an anti-aliased alpha mask.
     * Canvas.clipPath (the previous approach) is aliased and
     * left visibly jagged circle edges at home-icon sizes;
     * DST_IN with an anti-aliased path keeps partial-alpha edge
     * pixels instead. Square needs no mask.
     */
    private static void applyShapeMask(Canvas canvas, String shape, int size) {
        if ("square".equals(shape)) return;
        Paint mask = new Paint(Paint.ANTI_ALIAS_FLAG);
        mask.setXfermode(new PorterDuffXfermode(PorterDuff.Mode.DST_IN));
        canvas.drawPath(shapePath(shape, size), mask);
    }

    private static void drawManagedBadge(Canvas canvas, int size) {
        // Work-profile badge: filled circle, bottom-right,
        // drawn after the shape mask so it can overlap the edge.
        Paint ring = new Paint(Paint.ANTI_ALIAS_FLAG);
        ring.setColor(Color.WHITE);
        Paint fill = new Paint(Paint.ANTI_ALIAS_FLAG);
        fill.setColor(Color.rgb(0x5F, 0x63, 0x68));
        float cx = size * 0.78f;
        float cy = size * 0.78f;
        canvas.drawCircle(cx, cy, size * 0.17f, ring);
        canvas.drawCircle(cx, cy, size * 0.13f, fill);
    }

    private static String bitmapBase64(Bitmap bitmap) {
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        bitmap.compress(Bitmap.CompressFormat.PNG, 100, out);
        return Base64.encodeToString(out.toByteArray(), Base64.NO_WRAP);
    }

    /** True when a sampled grid finds no opaque-enough pixel. */
    private static boolean isBlank(Bitmap bitmap, int size) {
        int step = Math.max(1, size / 24);
        for (int y = step / 2; y < size; y += step) {
            for (int x = step / 2; x < size; x += step) {
                if (Color.alpha(bitmap.getPixel(x, y)) > 16) return false;
            }
        }
        return Color.alpha(bitmap.getPixel(size / 2, size / 2)) <= 16;
    }

    private static final int[] LETTER_COLORS = {
            Color.rgb(0x5F, 0x63, 0x68), Color.rgb(0x1A, 0x73, 0xE8),
            Color.rgb(0x18, 0x80, 0x38), Color.rgb(0xB0, 0x60, 0x00),
            Color.rgb(0xA5, 0x0E, 0x0E), Color.rgb(0x68, 0x1D, 0x9E),
            Color.rgb(0x00, 0x77, 0x8B), Color.rgb(0xC2, 0x18, 0x5B),
    };

    /**
     * Initial-letter fallback icon: what the shell gets when an
     * app has no drawable, its adaptive layers are both empty,
     * or rendering produced a blank bitmap — instead of an
     * empty string the shell can only draw as a hole. Colour is
     * a stable hash of the label, so an app keeps its colour
     * across enumerations. "" only if even this fails.
     */
    private static String renderLetterBase64(String label, int size,
                                             String shape, boolean managed) {
        Bitmap bitmap = null;
        try {
            String text = label == null ? "" : label.trim();
            String letter = "?";
            if (!text.isEmpty()) {
                int cp = text.codePointAt(0);
                if (Character.isLetterOrDigit(cp)) {
                    letter = new String(Character.toChars(
                            Character.toUpperCase(cp)));
                }
            }
            bitmap = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888);
            Canvas canvas = new Canvas(bitmap);
            Paint bg = new Paint(Paint.ANTI_ALIAS_FLAG);
            bg.setColor(LETTER_COLORS[(text.hashCode() & 0x7fffffff)
                    % LETTER_COLORS.length]);
            canvas.drawRect(0, 0, size, size, bg);
            Paint fg = new Paint(Paint.ANTI_ALIAS_FLAG);
            fg.setColor(Color.WHITE);
            fg.setTextAlign(Paint.Align.CENTER);
            fg.setTextSize(size * 0.52f);
            Paint.FontMetrics fm = fg.getFontMetrics();
            float baseline = size / 2f - (fm.ascent + fm.descent) / 2f;
            canvas.drawText(letter, size / 2f, baseline, fg);
            applyShapeMask(canvas, shape, size);
            if (managed) drawManagedBadge(canvas, size);
            return bitmapBase64(bitmap);
        } catch (Exception e) {
            return "";
        } finally {
            if (bitmap != null) bitmap.recycle();
        }
    }

    /**
     * Render one app icon to base64 PNG. {@code themed} uses the
     * monochrome layer on a system-tinted background when the
     * icon provides one (API 33+); without a monochrome layer it
     * falls back to the normal adaptive icon — the shell cannot
     * distinguish that case, by design (a themed row of holes
     * would be worse). Non-adaptive (legacy) drawables are drawn
     * full-bleed and shape-masked like adaptive ones. Any
     * missing/blank/failed render falls back to the
     * initial-letter icon for {@code label}.
     */
    private static String renderIconBase64(Activity activity, Drawable icon, int sizePx,
                                           String shape, boolean themed, boolean managed,
                                           String label) {
        int size = clampIconPx(sizePx);
        if (icon == null) return renderLetterBase64(label, size, shape, managed);
        Bitmap bitmap = null;
        try {
            bitmap = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888);
            Canvas canvas = new Canvas(bitmap);
            boolean drawn = false;
            if (icon instanceof AdaptiveIconDrawable) {
                AdaptiveIconDrawable adaptive = (AdaptiveIconDrawable) icon;
                Drawable monochrome = null;
                if (themed && Build.VERSION.SDK_INT >= 33) {
                    // getMonochrome is API 33+; guarded, never invoked below.
                    monochrome = adaptive.getMonochrome();
                }
                if (monochrome != null) {
                    boolean night = (activity.getResources().getConfiguration().uiMode
                            & Configuration.UI_MODE_NIGHT_MASK)
                            == Configuration.UI_MODE_NIGHT_YES;
                    Paint bg = new Paint(Paint.ANTI_ALIAS_FLAG);
                    bg.setColor(themedColor(activity, night, true));
                    canvas.drawRect(0, 0, size, size, bg);
                    Drawable mono = monochrome.mutate();
                    mono.setTint(themedColor(activity, night, false));
                    drawLayer(mono, canvas, size);
                    drawn = true;
                } else if (adaptive.getBackground() != null
                        || adaptive.getForeground() != null) {
                    drawLayer(adaptive.getBackground(), canvas, size);
                    drawLayer(adaptive.getForeground(), canvas, size);
                    drawn = true;
                }
                // Both layers null: not drawn — letter fallback
                // below, instead of a transparent hole.
            }
            if (!drawn && !(icon instanceof AdaptiveIconDrawable)) {
                Drawable d = icon.mutate();
                d.setBounds(0, 0, size, size);
                d.draw(canvas);
                drawn = true;
            }
            if (!drawn || isBlank(bitmap, size)) {
                return renderLetterBase64(label, size, shape, managed);
            }
            applyShapeMask(canvas, shape, size);
            if (managed) drawManagedBadge(canvas, size);
            return bitmapBase64(bitmap);
        } catch (Exception e) {
            return renderLetterBase64(label, size, shape, managed);
        } finally {
            if (bitmap != null) bitmap.recycle();
        }
    }

    // ---- app enumeration ------------------------------------------------

    /**
     * Enumerate launchable apps in every profile (personal, work,
     * private space as exposed). See class doc for the wire format;
     * icons are circle-masked adaptive renders at a density-scaled
     * size (96..144px, see listIconSizePx). A locked
     * profile is skipped without querying it at all, and shortcut
     * caches for apps that were not re-enumerated are dropped, so
     * a profile that locked since the last enumeration cannot
     * leak apps or shortcuts through this call or the caches.
     */
    public static String listApps(Activity activity) {
        ensureCallbacks(activity);
        LauncherApps launcherApps =
                (LauncherApps) activity.getSystemService(Context.LAUNCHER_APPS_SERVICE);
        if (launcherApps == null) return "";
        List<ProfileState> states = profileStates(activity, launcherApps);
        StringBuilder sb = new StringBuilder();
        int iconSize = listIconSizePx(activity);
        Set<String> enumeratedKeys = new HashSet<>();
        synchronized (TARGETS) {
            TARGETS.clear();
            for (ProfileState state : states) {
                if (state.locked) continue;
                List<LauncherActivityInfo> activities;
                try {
                    activities = launcherApps.getActivityList(null, state.user);
                } catch (Exception e) {
                    continue;
                }
                if (activities == null) continue;
                if (state.privateProfile
                        && isLockedProfile(activity, launcherApps, state.user)) {
                    // Locked while we were enumerating: reveal
                    // nothing from this profile.
                    continue;
                }
                for (LauncherActivityInfo info : activities) {
                    if (info == null) continue;
                    ComponentName c = info.getComponentName();
                    String key = c.getPackageName() + "/" + c.getClassName()
                            + "@" + state.serial;
                    if (!enumeratedKeys.add(key)) continue;
                    TARGETS.put(key, new Target(info, state));
                    long[] version = packageVersion(activity, c.getPackageName());
                    String label = sanitize(String.valueOf(info.getLabel()));
                    String cacheKey = iconCacheKey(key, iconSize, "circle",
                            false, false, state.managed, version);
                    String icon = iconCacheGet(cacheKey);
                    if (icon == null) {
                        try {
                            icon = renderIconBase64(activity,
                                    info.getIcon(densityFor(iconSize)),
                                    iconSize, "circle", false, state.managed, label);
                        } catch (Exception e) {
                            icon = renderLetterBase64(label, iconSize,
                                    "circle", state.managed);
                        }
                        iconCachePut(cacheKey, icon);
                    }
                    sb.append(key).append('\t')
                      .append(label).append('\t')
                      .append(c.getPackageName()).append('\t')
                      .append(icon).append('\t')
                      .append(c.getClassName()).append('\t')
                      .append(state.profileId).append('\t')
                      .append(state.serial).append('\t')
                      .append(state.managed ? '1' : '0').append('\t')
                      .append(state.quiet ? '1' : '0').append('\t')
                      .append(version[0]).append('\t')
                      .append(version[1]).append('\t')
                      .append(state.privateProfile ? '1' : '0').append('\t')
                      .append(state.locked ? '1' : '0').append('\t')
                      .append(version[2]).append('\n');
                }
            }
        }
        synchronized (SHORTCUTS) {
            SHORTCUTS.keySet().retainAll(enumeratedKeys);
        }
        return sb.toString();
    }

    /**
     * Re-render one app's icon; base64 PNG, "" only when the key
     * is unknown or its profile has locked. A missing/blank
     * drawable yields the initial-letter fallback, not "".
     * sizePx is clamped to {@link #MAX_ICON_PX}. Results are
     * served from the rendered-icon cache when possible (the
     * locked-profile check above runs before the cache lookup,
     * so a cached private icon is never served after locking).
     */
    public static String iconPng(Activity activity, String key, int sizePx,
                                 String shape, boolean themed) {
        Target target;
        synchronized (TARGETS) {
            target = TARGETS.get(key);
        }
        if (target == null) return "";
        // A cached private target must not render its icon once
        // the space has locked (that alone reveals the app).
        if (targetLockedNow(activity, target)) return "";
        int size = clampIconPx(sizePx);
        String shapeName = shape == null ? "circle" : shape;
        boolean night = (activity.getResources().getConfiguration().uiMode
                & Configuration.UI_MODE_NIGHT_MASK)
                == Configuration.UI_MODE_NIGHT_YES;
        long[] version = packageVersion(activity,
                target.component.getPackageName());
        String cacheKey = iconCacheKey(key, size, shapeName, themed, night,
                target.managed, version);
        String cached = iconCacheGet(cacheKey);
        if (cached != null) return cached;
        String label = sanitize(String.valueOf(target.info.getLabel()));
        try {
            Drawable icon = target.info.getIcon(densityFor(size));
            String rendered = renderIconBase64(activity, icon, size, shapeName,
                    themed, target.managed, label);
            if (!rendered.isEmpty()) {
                iconCachePut(cacheKey, rendered);
                return rendered;
            }
        } catch (Exception e) {
            // fall through to re-query
        }
        // Stored info may be stale (app updated); re-query once.
        try {
            LauncherApps launcherApps =
                    (LauncherApps) activity.getSystemService(Context.LAUNCHER_APPS_SERVICE);
            if (launcherApps == null) return "";
            for (LauncherActivityInfo info
                    : launcherApps.getActivityList(target.component.getPackageName(), target.user)) {
                if (info.getComponentName().equals(target.component)) {
                    synchronized (TARGETS) {
                        target.info = info;
                    }
                    String rendered = renderIconBase64(activity,
                            info.getIcon(densityFor(size)),
                            size, shapeName, themed, target.managed, label);
                    iconCachePut(cacheKey, rendered);
                    return rendered;
                }
            }
        } catch (Exception e) {
            // return empty below
        }
        return "";
    }

    // ---- launching / app actions ----------------------------------------

    private static Target targetFor(String key) {
        synchronized (TARGETS) {
            return TARGETS.get(key);
        }
    }

    private static LauncherApps launcherApps(Activity activity) {
        return (LauncherApps) activity.getSystemService(Context.LAUNCHER_APPS_SERVICE);
    }

    public static String launch(Activity activity, String key) {
        Target target = targetFor(key);
        if (target == null) return "error: unknown target " + sanitize(key);
        if (targetLockedNow(activity, target)) return "error: profile locked";
        LauncherApps launcherApps = launcherApps(activity);
        if (launcherApps == null) return "error: LauncherApps unavailable";
        try {
            // Throws for suspended apps / quiet (paused) profiles; the
            // caller surfaces that instead of silently doing nothing.
            // A locked Private Space never reaches here (guard above):
            // launching must not become an unlock oracle for a cached
            // key the shell should no longer be showing.
            launcherApps.startMainActivity(target.component, target.user, null, null);
            return "ok";
        } catch (Exception e) {
            return errorString(e);
        }
    }

    public static String appInfo(Activity activity, String key) {
        Target target = targetFor(key);
        if (target == null) return "error: unknown target " + sanitize(key);
        if (targetLockedNow(activity, target)) return "error: profile locked";
        LauncherApps launcherApps = launcherApps(activity);
        if (launcherApps == null) return "error: LauncherApps unavailable";
        try {
            launcherApps.startAppDetailsActivity(target.component, target.user, null, null);
            return "ok";
        } catch (Exception e) {
            return errorString(e);
        }
    }

    public static String uninstall(Activity activity, String key) {
        Target target = targetFor(key);
        if (target == null) return "error: unknown target " + sanitize(key);
        if (targetLockedNow(activity, target)) return "error: profile locked";
        try {
            Intent intent = new Intent(Intent.ACTION_DELETE,
                    Uri.fromParts("package", target.component.getPackageName(), null));
            intent.putExtra(Intent.EXTRA_USER, target.user);
            activity.startActivity(intent);
            return "ok";
        } catch (Exception e) {
            return errorString(e);
        }
    }

    // ---- shortcuts ------------------------------------------------------

    /**
     * True when we may read shortcut details at all: the default
     * launcher (HOME role) or the selected assistant. Without it
     * getShortcuts throws SecurityException; checking first keeps
     * the sweep from issuing hundreds of doomed queries.
     */
    private static boolean hasShortcutHostPermission(LauncherApps launcherApps) {
        try {
            return launcherApps != null && launcherApps.hasShortcutHostPermission();
        } catch (Exception e) {
            return false;
        }
    }

    private static String shortcutLabel(ShortcutInfo info) {
        CharSequence label = info.getShortLabel();
        if (label == null || label.length() == 0) label = info.getLongLabel();
        if (label == null || label.length() == 0) label = info.getId();
        String flat = sanitize(String.valueOf(label)).trim();
        if (flat.length() > MAX_SHORTCUT_LABEL_CHARS) {
            flat = flat.substring(0, MAX_SHORTCUT_LABEL_CHARS);
        }
        return flat;
    }

    private static int shortcutKindMask(ShortcutInfo info) {
        int mask = 0;
        try {
            if (info.isDynamic()) mask |= KIND_DYNAMIC;
            if (info.isDeclaredInManifest()) mask |= KIND_MANIFEST;
            if (info.isPinned()) mask |= KIND_PINNED;
        } catch (Exception e) {
            // Kind is descriptive only; 0 = unknown.
        }
        return mask;
    }

    /**
     * Query one package's shortcuts in one profile: dynamic +
     * manifest + pinned (our own pinned set; never
     * FLAG_MATCH_PINNED_BY_ANY_LAUNCHER, which needs assistant /
     * ACCESS_SHORTCUTS and would surface other launchers' pins).
     * Enabled only, deduped by id, rank order, capped per app.
     * Throws SecurityException (not the default launcher) /
     * IllegalStateException (profile locked or not running) for
     * the caller to handle per scope.
     */
    private static List<ShortcutInfo> queryShortcuts(LauncherApps launcherApps,
                                                     String pkg, UserHandle user) {
        LauncherApps.ShortcutQuery query = new LauncherApps.ShortcutQuery()
                .setPackage(pkg)
                .setQueryFlags(LauncherApps.ShortcutQuery.FLAG_MATCH_DYNAMIC
                        | LauncherApps.ShortcutQuery.FLAG_MATCH_MANIFEST
                        | LauncherApps.ShortcutQuery.FLAG_MATCH_PINNED);
        List<ShortcutInfo> found = launcherApps.getShortcuts(query, user);
        List<ShortcutInfo> usable = new ArrayList<>();
        if (found != null) {
            Set<String> seenIds = new HashSet<>();
            for (ShortcutInfo info : found) {
                if (info == null) continue;
                String id = sanitize(info.getId());
                if (id.isEmpty() || !seenIds.add(id)) continue;
                try {
                    if (!info.isEnabled()) continue;
                } catch (Exception e) {
                    continue;
                }
                usable.add(info);
            }
        }
        Collections.sort(usable, new Comparator<ShortcutInfo>() {
            @Override public int compare(ShortcutInfo a, ShortcutInfo b) {
                int byRank = Integer.compare(a.getRank(), b.getRank());
                if (byRank != 0) return byRank;
                int byLabel = String.CASE_INSENSITIVE_ORDER
                        .compare(shortcutLabel(a), shortcutLabel(b));
                return byLabel != 0 ? byLabel
                        : sanitize(a.getId()).compareTo(sanitize(b.getId()));
            }
        });
        if (usable.size() > MAX_SHORTCUTS_PER_APP) {
            return new ArrayList<>(usable.subList(0, MAX_SHORTCUTS_PER_APP));
        }
        return usable;
    }

    /** Replace the cached ShortcutInfo set for one app key. */
    private static void storeShortcuts(String key, List<ShortcutInfo> shortcuts) {
        Map<String, ShortcutInfo> byId = new HashMap<>();
        for (ShortcutInfo info : shortcuts) byId.put(sanitize(info.getId()), info);
        synchronized (SHORTCUTS) {
            if (byId.isEmpty()) SHORTCUTS.remove(key);
            else SHORTCUTS.put(key, byId);
        }
    }

    private static void dropShortcuts(String key) {
        synchronized (SHORTCUTS) {
            SHORTCUTS.remove(key);
        }
    }

    /**
     * App shortcuts for one app key, "id \t label" per line, rank
     * order, enabled only, capped. Empty when the app has none,
     * when we are not the default launcher, or when the app's
     * profile is quiet (paused work/clone or locked Private
     * Space: its shortcuts can neither launch nor be discovered).
     */
    public static String shortcuts(Activity activity, String key) {
        Target target = targetFor(key);
        if (target == null) {
            dropShortcuts(key);
            return "";
        }
        if (targetLockedNow(activity, target)) return "";
        LauncherApps launcherApps = launcherApps(activity);
        if (launcherApps == null || !hasShortcutHostPermission(launcherApps)) {
            dropShortcuts(key);
            return "";
        }
        UserManager um = (UserManager) activity.getSystemService(Context.USER_SERVICE);
        if (profileState(launcherApps, um, target.user).quiet) {
            dropShortcuts(key);
            return "";
        }
        List<ShortcutInfo> found;
        try {
            found = queryShortcuts(launcherApps,
                    target.component.getPackageName(), target.user);
        } catch (Exception e) {
            // SecurityException (role lost mid-call),
            // IllegalStateException (profile locked mid-call), etc.
            dropShortcuts(key);
            return "";
        }
        storeShortcuts(key, found);
        StringBuilder sb = new StringBuilder();
        for (ShortcutInfo info : found) {
            sb.append(sanitize(info.getId())).append('\t')
              .append(shortcutLabel(info)).append('\n');
        }
        return sb.toString();
    }

    /** One listAllShortcuts row plus its sort keys. */
    private static final class ShortcutRow {
        final long serial;
        final String pkg;
        final int rank;
        final String label;
        final String id;
        final String line;
        ShortcutRow(long serial, String pkg, int rank, String label,
                    String id, String line) {
            this.serial = serial;
            this.pkg = pkg;
            this.rank = rank;
            this.label = label;
            this.id = id;
            this.line = line;
        }
    }

    /**
     * Shortcut enumeration sweep for search: every enabled
     * dynamic/manifest/pinned shortcut of every launchable app in
     * every non-quiet profile, one getShortcuts query per
     * package+profile (failure-isolated per package). Wire format
     * in the class doc. Shortcuts attach to the package's first
     * launcher activity (class-name order) as appKey; launch via
     * launchShortcut(appKey, shortcutId), which uses the cached
     * ShortcutInfo, so multi-activity packages still launch the
     * right shortcut.
     *
     * <p>Quiet profiles are never queried: locked Private Space
     * contributes nothing (and its caches are purged), paused
     * work/clone shortcuts stay out of search until unpaused.
     * The sweep is authoritative for the shortcut cache: it
     * replaces SHORTCUTS wholesale, so rows for apps/profiles no
     * longer enumerated cannot linger. Without shortcut-host
     * permission it clears the cache and returns "".
     */
    public static String listAllShortcuts(Activity activity) {
        ensureCallbacks(activity);
        LauncherApps launcherApps = launcherApps(activity);
        if (launcherApps == null) return "";
        if (!hasShortcutHostPermission(launcherApps)) {
            synchronized (SHORTCUTS) {
                SHORTCUTS.clear();
            }
            return "";
        }
        List<ShortcutRow> rows = new ArrayList<>();
        Map<String, Map<String, ShortcutInfo>> newShortcuts = new HashMap<>();
        Map<String, Target> newTargets = new HashMap<>();
        boolean truncated = false;
        for (ProfileState state : profileStates(activity, launcherApps)) {
            if (state.locked) {
                purgeProfileCaches(state.user);
                continue;
            }
            if (state.quiet) continue;
            if (rows.size() >= MAX_SHORTCUTS_TOTAL) {
                truncated = true;
                break;
            }
            List<LauncherActivityInfo> activities;
            try {
                activities = launcherApps.getActivityList(null, state.user);
            } catch (Exception e) {
                continue;
            }
            if (activities == null) continue;
            // One query per package: pick the first launcher
            // activity (package, then class) as the app key.
            List<LauncherActivityInfo> sorted = new ArrayList<>();
            for (LauncherActivityInfo info : activities) {
                if (info != null) sorted.add(info);
            }
            Collections.sort(sorted, new Comparator<LauncherActivityInfo>() {
                @Override public int compare(LauncherActivityInfo a, LauncherActivityInfo b) {
                    int byPkg = a.getComponentName().getPackageName()
                            .compareTo(b.getComponentName().getPackageName());
                    return byPkg != 0 ? byPkg
                            : a.getComponentName().getClassName()
                                    .compareTo(b.getComponentName().getClassName());
                }
            });
            Map<String, LauncherActivityInfo> byPackage = new LinkedHashMap<>();
            for (LauncherActivityInfo info : sorted) {
                String pkg = info.getComponentName().getPackageName();
                if (!byPackage.containsKey(pkg)) byPackage.put(pkg, info);
            }
            // Hold this profile's results back until it finishes:
            // if it locks mid-sweep, nothing from it is committed.
            List<ShortcutRow> profileRows = new ArrayList<>();
            Map<String, Map<String, ShortcutInfo>> profileShortcuts = new HashMap<>();
            Map<String, Target> profileTargets = new HashMap<>();
            boolean profileAborted = false;
            int queried = 0;
            for (Map.Entry<String, LauncherActivityInfo> entry : byPackage.entrySet()) {
                if (rows.size() + profileRows.size() >= MAX_SHORTCUTS_TOTAL) {
                    truncated = true;
                    break;
                }
                if (queried >= MAX_SWEEP_PACKAGES_PER_PROFILE) {
                    truncated = true;
                    break;
                }
                queried++;
                String pkg = entry.getKey();
                LauncherActivityInfo info = entry.getValue();
                ComponentName component = info.getComponentName();
                String key = pkg + "/" + component.getClassName() + "@" + state.serial;
                profileTargets.put(key, new Target(info, state));
                List<ShortcutInfo> found;
                try {
                    found = queryShortcuts(launcherApps, pkg, state.user);
                } catch (SecurityException e) {
                    // Shortcut-host permission lost mid-sweep:
                    // surface nothing rather than a partial set
                    // read under a role we no longer hold.
                    synchronized (SHORTCUTS) {
                        SHORTCUTS.clear();
                    }
                    return "";
                } catch (IllegalStateException e) {
                    // Profile locked / stopped mid-sweep.
                    profileAborted = true;
                    break;
                } catch (Exception e) {
                    // One bad package must not sink the sweep.
                    continue;
                }
                if (found.isEmpty()) continue;
                Map<String, ShortcutInfo> byId = new HashMap<>();
                String appLabel = sanitize(String.valueOf(info.getLabel()));
                for (ShortcutInfo shortcut : found) {
                    if (rows.size() + profileRows.size() >= MAX_SHORTCUTS_TOTAL) {
                        truncated = true;
                        break;
                    }
                    String id = sanitize(shortcut.getId());
                    String label = shortcutLabel(shortcut);
                    byId.put(id, shortcut);
                    String line = key + '\t' + id + '\t' + label + '\t' + appLabel
                            + '\t' + pkg + '\t' + state.profileId + '\t' + state.serial
                            + '\t' + shortcut.getRank() + '\t' + shortcutKindMask(shortcut)
                            + '\t' + (state.managed ? '1' : '0')
                            + '\t' + (state.privateProfile ? '1' : '0') + '\n';
                    profileRows.add(new ShortcutRow(state.serial, pkg,
                            shortcut.getRank(), label, id, line));
                }
                if (!byId.isEmpty()) profileShortcuts.put(key, byId);
            }
            if (profileAborted
                    || (state.privateProfile
                        && isLockedProfile(activity, launcherApps, state.user))) {
                purgeProfileCaches(state.user);
                continue;
            }
            rows.addAll(profileRows);
            newShortcuts.putAll(profileShortcuts);
            newTargets.putAll(profileTargets);
        }
        synchronized (TARGETS) {
            TARGETS.putAll(newTargets);
        }
        synchronized (SHORTCUTS) {
            SHORTCUTS.clear();
            SHORTCUTS.putAll(newShortcuts);
        }
        Collections.sort(rows, new Comparator<ShortcutRow>() {
            @Override public int compare(ShortcutRow a, ShortcutRow b) {
                int bySerial = Long.compare(a.serial, b.serial);
                if (bySerial != 0) return bySerial;
                int byPkg = a.pkg.compareTo(b.pkg);
                if (byPkg != 0) return byPkg;
                int byRank = Integer.compare(a.rank, b.rank);
                if (byRank != 0) return byRank;
                int byLabel = String.CASE_INSENSITIVE_ORDER.compare(a.label, b.label);
                return byLabel != 0 ? byLabel : a.id.compareTo(b.id);
            }
        });
        StringBuilder sb = new StringBuilder();
        for (ShortcutRow row : rows) sb.append(row.line);
        if (truncated) queueEvent("shortcuts_sweep_truncated");
        return sb.toString();
    }

    public static String launchShortcut(Activity activity, String key, String shortcutId) {
        Target target = targetFor(key);
        if (target == null) {
            // No enumerated target: a stray cached ShortcutInfo
            // alone must never launch (its profile state cannot
            // be verified here).
            dropShortcuts(key);
            return "error: unknown target " + sanitize(key);
        }
        if (targetLockedNow(activity, target)) {
            return "error: profile locked";
        }
        ShortcutInfo info = null;
        synchronized (SHORTCUTS) {
            Map<String, ShortcutInfo> byId = SHORTCUTS.get(key);
            if (byId != null) info = byId.get(shortcutId);
        }
        if (info == null && target != null) {
            // Not queried yet (or stale); query once, then look
            // again. This is a user-initiated launch of a known id
            // (e.g. a pinned placement), not discovery, so a
            // paused work profile is queried here even though
            // enumeration excludes it; a locked Private Space was
            // refused above and is never queried.
            LauncherApps launcherApps = launcherApps(activity);
            if (launcherApps != null && hasShortcutHostPermission(launcherApps)) {
                try {
                    storeShortcuts(key, queryShortcuts(launcherApps,
                            target.component.getPackageName(), target.user));
                } catch (Exception e) {
                    dropShortcuts(key);
                }
                synchronized (SHORTCUTS) {
                    Map<String, ShortcutInfo> byId = SHORTCUTS.get(key);
                    if (byId != null) info = byId.get(shortcutId);
                }
            }
        }
        if (info == null) return "error: unknown shortcut " + sanitize(shortcutId);
        try {
            if (!info.isEnabled()) {
                synchronized (SHORTCUTS) {
                    Map<String, ShortcutInfo> byId = SHORTCUTS.get(key);
                    if (byId != null) byId.remove(shortcutId);
                }
                return "error: shortcut disabled";
            }
        } catch (Exception e) {
            return errorString(e);
        }
        LauncherApps launcherApps = launcherApps(activity);
        if (launcherApps == null) return "error: LauncherApps unavailable";
        try {
            launcherApps.startShortcut(info, null, null);
            return "ok";
        } catch (Exception e) {
            return errorString(e);
        }
    }

    // ---- dirs / events / wallpaper / settings ---------------------------

    public static String filesDir(Activity activity) {
        try {
            File dir = activity.getFilesDir();
            return dir != null ? dir.getAbsolutePath() : "";
        } catch (Exception e) {
            return "";
        }
    }

    public static String cacheDir(Activity activity) {
        try {
            File dir = activity.getCacheDir();
            return dir != null ? dir.getAbsolutePath() : "";
        } catch (Exception e) {
            return "";
        }
    }

    /** Drain the queued event strings, one per line. */
    public static String pollEvents(Activity activity) {
        ensureCallbacks(activity);
        StringBuilder sb = new StringBuilder();
        synchronized (EVENTS) {
            String event;
            while ((event = EVENTS.pollFirst()) != null) {
                sb.append(event).append('\n');
            }
        }
        return sb.toString();
    }

    public static void setWallpaperOffset(Activity activity, float x) {
        try {
            float clamped = Float.isNaN(x) ? 0f : Math.max(0f, Math.min(1f, x));
            android.os.IBinder token = activity.getWindow().getDecorView().getWindowToken();
            if (token == null) return;
            WallpaperManager.getInstance(activity).setWallpaperOffsets(token, clamped, 0f);
        } catch (Exception e) {
            // Wallpaper offset is cosmetic; never fail the caller.
        }
    }

    public static void openHomeSettings(Activity activity) {
        try {
            activity.startActivity(new Intent(Settings.ACTION_HOME_SETTINGS));
        } catch (Exception e) {
            try {
                activity.startActivity(new Intent(Settings.ACTION_SETTINGS));
            } catch (Exception ignored) {
                // nothing sensible left to try
            }
        }
    }

    public static void openWallpaperPicker(Activity activity) {
        try {
            activity.startActivity(new Intent(Intent.ACTION_SET_WALLPAPER));
        } catch (Exception e) {
            try {
                activity.startActivity(new Intent(WallpaperManager.ACTION_LIVE_WALLPAPER_CHOOSER));
            } catch (Exception ignored) {
                // nothing sensible left to try
            }
        }
    }

    /**
     * Expand the notification shade (standard launcher swipe-down
     * gesture; owner sign-off 2026-12-17). There is no public API:
     * StatusBarManager.expandNotificationsPanel is a hidden
     * (@UnsupportedAppUsage) method, reached by reflection, and it
     * requires the normal-level EXPAND_STATUS_BAR permission declared
     * in the manifest. It grants no data access — it only asks
     * SystemUI to open the shade, exactly what the system swipe does.
     * Returns "ok" or a one-line error; on OEMs/Android versions
     * where the hidden method is blocked the caller simply gets the
     * error and the gesture does nothing (the system swipe-down from
     * the status bar itself is unaffected).
     */
    public static String expandNotifications(Activity activity) {
        try {
            Object statusBar = activity.getSystemService(Context.STATUS_BAR_SERVICE);
            if (statusBar == null) return "error: StatusBarManager unavailable";
            java.lang.reflect.Method expand = statusBar.getClass()
                    .getMethod("expandNotificationsPanel");
            expand.invoke(statusBar);
            return "ok";
        } catch (Exception e) {
            Throwable cause = e instanceof java.lang.reflect.InvocationTargetException
                    && ((java.lang.reflect.InvocationTargetException) e).getCause() != null
                    ? ((java.lang.reflect.InvocationTargetException) e).getCause() : e;
            String msg = cause.getMessage();
            return "error: " + cause.getClass().getSimpleName()
                    + (msg == null || msg.isEmpty() ? "" : ": " + sanitize(msg));
        }
    }


    // ---- accessibility announcements / display config / profiles -----------

    /**
     * Speak text through the accessibility service (TalkBack) via
     * announceForAccessibility on the decor view: the bridge for
     * status toasts, page changes and search result counts, which
     * have no GPUI live region. No-op when no accessibility service
     * is running. Text is flattened to one line and capped; callers
     * pass user-facing strings only, never app content. Returns
     * "ok" / "error:...".
     */
    public static String announce(final Activity activity, String text) {
        if (text == null) return "error: null text";
        String flat = text.replace('\n', ' ').replace('\r', ' ').trim();
        if (flat.isEmpty()) return "error: empty text";
        if (flat.length() > 500) flat = flat.substring(0, 500);
        final String message = flat;
        activity.runOnUiThread(new Runnable() {
            @Override
            public void run() {
                try {
                    View decor = activity.getWindow().getDecorView();
                    if (decor != null) decor.announceForAccessibility(message);
                } catch (Exception e) {
                    // Announcement is best-effort; never fail the caller.
                }
            }
        });
        return "ok";
    }

    /** True when an accessibility service (e.g. TalkBack) is enabled. */
    public static boolean accessibilityEnabled(Activity activity) {
        try {
            AccessibilityManager manager = (AccessibilityManager)
                    activity.getSystemService(Context.ACCESSIBILITY_SERVICE);
            return manager != null && manager.isEnabled();
        } catch (Exception e) {
            return false;
        }
    }

    /**
     * System font scale and night mode for Rust text sizing/theming.
     * Format: fontScale \t uiMode \t night \t densityDpi; night is
     * 0 (undefined), 1 (no) or 2 (yes), matching
     * Configuration.UI_MODE_NIGHT_*. See class doc.
     */
    public static String configInfo(Activity activity) {
        Configuration config = activity.getResources().getConfiguration();
        int night = config.uiMode & Configuration.UI_MODE_NIGHT_MASK;
        int nightCode = night == Configuration.UI_MODE_NIGHT_YES ? 2
                : night == Configuration.UI_MODE_NIGHT_NO ? 1 : 0;
        return config.fontScale + "\t" + config.uiMode + "\t" + nightCode
                + "\t" + activity.getResources().getDisplayMetrics().densityDpi;
    }

    /**
     * Every LauncherApps profile (personal, work, private space as
     * exposed), including profiles with no launchable apps and a
     * locked Private Space (row only, for the unlock entrypoint;
     * none of its apps are enumerated), so the pause/resume UI
     * does not depend on listApps rows. Format in class doc.
     * Pause/resume itself is WidgetBridge.setProfileQuiet.
     * Primary first, then by serial, deduped by profile id.
     */
    public static String listProfiles(Activity activity) {
        ensureCallbacks(activity);
        LauncherApps launcherApps = launcherApps(activity);
        if (launcherApps == null) return "";
        List<ProfileState> states = profileStates(activity, launcherApps);
        Collections.sort(states, new Comparator<ProfileState>() {
            @Override public int compare(ProfileState a, ProfileState b) {
                if (a.primary != b.primary) return a.primary ? -1 : 1;
                int bySerial = Long.compare(a.serial, b.serial);
                return bySerial != 0 ? bySerial
                        : Integer.compare(a.profileId, b.profileId);
            }
        });
        StringBuilder sb = new StringBuilder();
        for (ProfileState state : states) {
            sb.append(state.profileId).append('\t')
              .append(state.serial).append('\t')
              .append(state.managed ? '1' : '0').append('\t')
              .append(state.quiet ? '1' : '0').append('\t')
              .append(state.primary ? '1' : '0').append('\t')
              .append(state.privateProfile ? '1' : '0').append('\t')
              .append(state.locked ? '1' : '0').append('\t')
              .append(state.entrypointHidden ? '1' : '0')
              .append('\n');
        }
        return sb.toString();
    }

    // ---- home role / diagnostics (M0) -----------------------------------

    public static boolean isHomeRoleHeld(Activity activity) {
        if (Build.VERSION.SDK_INT >= 29) {
            RoleManager rm = (RoleManager) activity.getSystemService(Context.ROLE_SERVICE);
            return rm != null && rm.isRoleHeld(RoleManager.ROLE_HOME);
        }
        Intent home = new Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_HOME);
        android.content.pm.ResolveInfo resolved = activity.getPackageManager()
                .resolveActivity(home, 0);
        return resolved != null
                && activity.getPackageName().equals(resolved.activityInfo.packageName);
    }

    /** Returns a short status string for logging. */
    public static String requestHomeRole(Activity activity) {
        if (Build.VERSION.SDK_INT >= 29) {
            RoleManager rm = (RoleManager) activity.getSystemService(Context.ROLE_SERVICE);
            if (rm != null && rm.isRoleAvailable(RoleManager.ROLE_HOME)
                    && !rm.isRoleHeld(RoleManager.ROLE_HOME)) {
                activity.startActivityForResult(
                        rm.createRequestRoleIntent(RoleManager.ROLE_HOME), 1001);
                return "role-request-started";
            }
            return "role-held-or-unavailable";
        }
        activity.startActivity(new Intent(Settings.ACTION_HOME_SETTINGS));
        return "home-settings-opened";
    }

    /** Total PSS of this process in KiB, as a decimal string. */
    public static String pssKb(Activity activity) {
        Debug.MemoryInfo info = new Debug.MemoryInfo();
        Debug.getMemoryInfo(info);
        return String.valueOf(info.getTotalPss());
    }
}
