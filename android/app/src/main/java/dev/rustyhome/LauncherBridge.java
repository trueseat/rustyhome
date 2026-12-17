package dev.rustyhome;

import android.app.Activity;
import android.app.WallpaperManager;
import android.app.role.RoleManager;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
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
import android.graphics.RectF;
import android.graphics.drawable.AdaptiveIconDrawable;
import android.graphics.drawable.Drawable;
import android.net.Uri;
import android.os.Build;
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
import java.util.List;
import java.util.Map;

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
 *       \t versionCode \t lastUpdateMs</li>
 *   <li>shortcuts, one per line: id \t label</li>
 *   <li>pollEvents, one event per line, e.g. "added &lt;pkg&gt; &lt;profileId&gt;",
 *       "removed/changed/available/unavailable/shortcuts ...", "resume",
 *       "trim", "home_intent" (explicit MAIN+HOME / MAIN+LAUNCHER intent;
 *       Rust resets to the home surface)</li>
 *   <li>launch/appInfo/uninstall/launchShortcut return "ok" on success,
 *       otherwise a one-line error message.</li>
 *   <li>configInfo: fontScale \t uiMode \t night(0 undefined, 1 no,
 *       2 yes) \t densityDpi. MainActivity also queues a
 *       "config_changed &lt;fontScale&gt; &lt;uiMode&gt; &lt;night&gt;"
 *       event on configuration change; poll configInfo at startup and
 *       on resume too (font-scale changes recreate the activity).</li>
 *   <li>listProfiles, one profile per line: profileId \t profileSerial
 *       \t isManaged(0/1) \t isQuiet(0/1) \t isPrimary(0/1)
 *       \t isPrivate(0/1). Feeds the pause/resume UI
 *       (WidgetBridge.setProfileQuiet) and the backup export
 *       exclusion (Private Space items stay out unless the user
 *       explicitly opts in). isPrivate is only known on API 35+
 *       (LauncherUserInfo user type); Private Space itself is an
 *       API 35+ feature, so 0 below that is truthful.</li>
 * </ul>
 */
public final class LauncherBridge {
    private LauncherBridge() {}

    private static final class Target {
        final ComponentName component;
        final UserHandle user;
        final boolean managed;
        LauncherActivityInfo info;
        Target(LauncherActivityInfo info, boolean managed) {
            this.info = info;
            this.component = info.getComponentName();
            this.user = info.getUser();
            this.managed = managed;
        }
    }

    /** Launch targets from the most recent listApps, by opaque key. */
    private static final Map<String, Target> TARGETS = new HashMap<>();
    /** ShortcutInfo by app key, then by sanitized shortcut id. */
    private static final Map<String, Map<String, ShortcutInfo>> SHORTCUTS = new HashMap<>();

    private static final int MAX_EVENTS = 512;
    private static final ArrayDeque<String> EVENTS = new ArrayDeque<>();
    private static boolean callbacksRegistered;

    private static final LauncherApps.Callback CALLBACK = new LauncherApps.Callback() {
        @Override public void onPackageRemoved(String pkg, UserHandle user) {
            queueEvent("removed " + pkg + " " + profileId(user));
        }
        @Override public void onPackageAdded(String pkg, UserHandle user) {
            queueEvent("added " + pkg + " " + profileId(user));
        }
        @Override public void onPackageChanged(String pkg, UserHandle user) {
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
            queueEvent("shortcuts " + pkg + " " + profileId(user));
        }
    };

    /** Queue an event for Rust's poll_events. Also used by MainActivity. */
    public static void queueEvent(String event) {
        synchronized (EVENTS) {
            while (EVENTS.size() >= MAX_EVENTS) EVENTS.pollFirst();
            EVENTS.addLast(event);
        }
    }

    /** Register the LauncherApps package callback once per process. */
    public static void ensureCallbacks(Activity activity) {
        synchronized (LauncherBridge.class) {
            if (callbacksRegistered) return;
            try {
                LauncherApps launcherApps =
                        (LauncherApps) activity.getSystemService(Context.LAUNCHER_APPS_SERVICE);
                if (launcherApps == null) return;
                launcherApps.registerCallback(CALLBACK, new Handler(Looper.getMainLooper()));
                callbacksRegistered = true;
            } catch (Exception e) {
                // Leave unregistered; a later call retries.
            }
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

    /** LauncherUserInfo user type (API 35+), or null when unknown. */
    private static String userType(LauncherApps launcherApps, UserHandle user) {
        if (Build.VERSION.SDK_INT >= 35) {
            // LauncherUserInfo (API 35+) distinguishes managed from private
            // space / clone profiles. Guarded: never invoked below 35.
            try {
                android.content.pm.LauncherUserInfo info = launcherApps.getLauncherUserInfo(user);
                if (info != null) return info.getUserType();
            } catch (Exception e) {
                // fall through: type unknown
            }
        }
        return null;
    }

    private static boolean isManagedProfile(Activity activity, LauncherApps launcherApps,
                                            UserHandle user) {
        if (user.equals(Process.myUserHandle())) return false;
        String type = userType(launcherApps, user);
        if (type != null) {
            return UserManager.USER_TYPE_PROFILE_MANAGED.equals(type);
        }
        // No public API for "is this other profile managed" below API 35
        // (UserManager.isManagedProfile(int) is hidden). Non-primary
        // profiles exposed to a launcher there are work profiles in
        // practice (OEM clone profiles are the known false positive).
        return true;
    }

    /**
     * True only when the profile is positively identified as Private
     * Space (API 35+ user type). Unknown type (below 35, or the call
     * failed) is false: backup exclusion must not silently drop a
     * work/clone profile it merely failed to classify.
     */
    private static boolean isPrivateProfile(LauncherApps launcherApps, UserHandle user) {
        if (user.equals(Process.myUserHandle())) return false;
        String type = userType(launcherApps, user);
        return type != null && type.toUpperCase(java.util.Locale.ROOT).contains("PRIVATE");
    }

    private static boolean isQuiet(UserManager um, UserHandle user) {
        try {
            return um != null && um.isQuietModeEnabled(user);
        } catch (Exception e) {
            return false;
        }
    }

    private static long serialFor(UserManager um, UserHandle user) {
        try {
            return um != null ? um.getSerialNumberForUser(user) : 0;
        } catch (Exception e) {
            return 0;
        }
    }

    /**
     * [versionCode, lastUpdateMs] via PackageManager, 0/0 if unknown.
     * Note: this queries the primary profile's PackageManager, so an app
     * installed only in a work profile reports 0/0 (there is no public
     * cross-profile PackageInfo API).
     */
    private static long[] packageVersion(Activity activity, String pkg,
                                         Map<String, long[]> cache) {
        long[] cached = cache.get(pkg);
        if (cached != null) return cached;
        long[] result = new long[] {0, 0};
        try {
            PackageInfo info = activity.getPackageManager().getPackageInfo(pkg, 0);
            result[0] = Build.VERSION.SDK_INT >= 28
                    ? info.getLongVersionCode() : info.versionCode;
            result[1] = info.lastUpdateTime;
        } catch (PackageManager.NameNotFoundException | RuntimeException e) {
            // keep 0/0
        }
        cache.put(pkg, result);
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

    private static String renderIconBase64(Activity activity, Drawable icon, int sizePx,
                                           String shape, boolean themed, boolean managed) {
        if (icon == null) return "";
        int size = Math.max(1, Math.min(1024, sizePx));
        Bitmap bitmap = null;
        try {
            bitmap = Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888);
            Canvas canvas = new Canvas(bitmap);
            Path clip = shapePath(shape, size);
            canvas.save();
            canvas.clipPath(clip);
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
                    canvas.drawPath(clip, bg);
                    Drawable mono = monochrome.mutate();
                    mono.setTint(themedColor(activity, night, false));
                    drawLayer(mono, canvas, size);
                    drawn = true;
                } else {
                    drawLayer(adaptive.getBackground(), canvas, size);
                    drawLayer(adaptive.getForeground(), canvas, size);
                    drawn = true;
                }
            }
            if (!drawn) {
                Drawable d = icon.mutate();
                d.setBounds(0, 0, size, size);
                d.draw(canvas);
            }
            canvas.restore();
            if (managed) {
                // Work-profile badge: filled circle, bottom-right.
                Paint ring = new Paint(Paint.ANTI_ALIAS_FLAG);
                ring.setColor(Color.WHITE);
                Paint fill = new Paint(Paint.ANTI_ALIAS_FLAG);
                fill.setColor(Color.rgb(0x5F, 0x63, 0x68));
                float cx = size * 0.78f;
                float cy = size * 0.78f;
                canvas.drawCircle(cx, cy, size * 0.17f, ring);
                canvas.drawCircle(cx, cy, size * 0.13f, fill);
            }
            ByteArrayOutputStream out = new ByteArrayOutputStream();
            bitmap.compress(Bitmap.CompressFormat.PNG, 100, out);
            return Base64.encodeToString(out.toByteArray(), Base64.NO_WRAP);
        } catch (Exception e) {
            return "";
        } finally {
            if (bitmap != null) bitmap.recycle();
        }
    }

    // ---- app enumeration ------------------------------------------------

    /**
     * Enumerate launchable apps in every profile (personal, work,
     * private space as exposed). See class doc for the wire format;
     * icons are 144px circle-masked adaptive renders.
     */
    public static String listApps(Activity activity) {
        ensureCallbacks(activity);
        LauncherApps launcherApps =
                (LauncherApps) activity.getSystemService(Context.LAUNCHER_APPS_SERVICE);
        if (launcherApps == null) return "";
        UserManager um = (UserManager) activity.getSystemService(Context.USER_SERVICE);
        StringBuilder sb = new StringBuilder();
        Map<String, long[]> versionCache = new HashMap<>();
        synchronized (TARGETS) {
            TARGETS.clear();
            for (UserHandle profile : launcherApps.getProfiles()) {
                boolean managed = isManagedProfile(activity, launcherApps, profile);
                boolean quiet = isQuiet(um, profile);
                long serial = serialFor(um, profile);
                int pid = profileId(profile);
                List<LauncherActivityInfo> activities;
                try {
                    activities = launcherApps.getActivityList(null, profile);
                } catch (Exception e) {
                    continue;
                }
                for (LauncherActivityInfo info : activities) {
                    ComponentName c = info.getComponentName();
                    String key = c.getPackageName() + "/" + c.getClassName() + "@" + serial;
                    TARGETS.put(key, new Target(info, managed));
                    long[] version = packageVersion(activity, c.getPackageName(), versionCache);
                    String icon;
                    try {
                        icon = renderIconBase64(activity, info.getIcon(densityFor(144)),
                                144, "circle", false, managed);
                    } catch (Exception e) {
                        icon = "";
                    }
                    sb.append(key).append('\t')
                      .append(sanitize(String.valueOf(info.getLabel()))).append('\t')
                      .append(c.getPackageName()).append('\t')
                      .append(icon).append('\t')
                      .append(c.getClassName()).append('\t')
                      .append(pid).append('\t')
                      .append(serial).append('\t')
                      .append(managed ? '1' : '0').append('\t')
                      .append(quiet ? '1' : '0').append('\t')
                      .append(version[0]).append('\t')
                      .append(version[1]).append('\n');
                }
            }
        }
        return sb.toString();
    }

    /** Re-render one app's icon; base64 PNG, "" if unknown/failed. */
    public static String iconPng(Activity activity, String key, int sizePx,
                                 String shape, boolean themed) {
        Target target;
        synchronized (TARGETS) {
            target = TARGETS.get(key);
        }
        if (target == null) return "";
        int size = Math.max(1, Math.min(1024, sizePx));
        try {
            Drawable icon = target.info.getIcon(densityFor(size));
            String rendered = renderIconBase64(activity, icon, size, shape, themed, target.managed);
            if (!rendered.isEmpty()) return rendered;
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
                    return renderIconBase64(activity, info.getIcon(densityFor(size)),
                            size, shape, themed, target.managed);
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
        LauncherApps launcherApps = launcherApps(activity);
        if (launcherApps == null) return "error: LauncherApps unavailable";
        try {
            // Throws for suspended apps / quiet (paused) profiles; the
            // caller surfaces that instead of silently doing nothing.
            launcherApps.startMainActivity(target.component, target.user, null, null);
            return "ok";
        } catch (Exception e) {
            return errorString(e);
        }
    }

    public static String appInfo(Activity activity, String key) {
        Target target = targetFor(key);
        if (target == null) return "error: unknown target " + sanitize(key);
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
     * App shortcuts for one app key, "id \t label" per line, rank order.
     * Empty when the app has none or we are not the default launcher
     * (getShortcuts throws SecurityException then).
     */
    public static String shortcuts(Activity activity, String key) {
        Target target = targetFor(key);
        if (target == null) return "";
        LauncherApps launcherApps = launcherApps(activity);
        if (launcherApps == null) return "";
        List<ShortcutInfo> found;
        try {
            LauncherApps.ShortcutQuery query = new LauncherApps.ShortcutQuery()
                    .setPackage(target.component.getPackageName())
                    .setQueryFlags(LauncherApps.ShortcutQuery.FLAG_MATCH_DYNAMIC
                            | LauncherApps.ShortcutQuery.FLAG_MATCH_MANIFEST
                            | LauncherApps.ShortcutQuery.FLAG_MATCH_PINNED);
            found = launcherApps.getShortcuts(query, target.user);
        } catch (Exception e) {
            // SecurityException when not the default launcher, etc.
            return "";
        }
        if (found == null) found = Collections.emptyList();
        List<ShortcutInfo> sorted = new ArrayList<>(found);
        Collections.sort(sorted, new Comparator<ShortcutInfo>() {
            @Override public int compare(ShortcutInfo a, ShortcutInfo b) {
                return Integer.compare(a.getRank(), b.getRank());
            }
        });
        Map<String, ShortcutInfo> byId = new HashMap<>();
        StringBuilder sb = new StringBuilder();
        for (ShortcutInfo info : sorted) {
            String id = sanitize(info.getId());
            byId.put(id, info);
            CharSequence label = info.getShortLabel();
            if (label == null || label.length() == 0) label = info.getLongLabel();
            if (label == null || label.length() == 0) label = info.getId();
            sb.append(id).append('\t').append(sanitize(String.valueOf(label))).append('\n');
        }
        synchronized (SHORTCUTS) {
            SHORTCUTS.put(key, byId);
        }
        return sb.toString();
    }

    public static String launchShortcut(Activity activity, String key, String shortcutId) {
        ShortcutInfo info = null;
        synchronized (SHORTCUTS) {
            Map<String, ShortcutInfo> byId = SHORTCUTS.get(key);
            if (byId != null) info = byId.get(shortcutId);
        }
        if (info == null) {
            // Not queried yet (or stale); query once, then look again.
            shortcuts(activity, key);
            synchronized (SHORTCUTS) {
                Map<String, ShortcutInfo> byId = SHORTCUTS.get(key);
                if (byId != null) info = byId.get(shortcutId);
            }
        }
        if (info == null) return "error: unknown shortcut " + sanitize(shortcutId);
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
     * exposed), including profiles with no launchable apps, so the
     * pause/resume UI does not depend on listApps rows. Format in
     * class doc. Pause/resume itself is WidgetBridge.setProfileQuiet.
     */
    public static String listProfiles(Activity activity) {
        LauncherApps launcherApps = launcherApps(activity);
        if (launcherApps == null) return "";
        UserManager um = (UserManager) activity.getSystemService(Context.USER_SERVICE);
        StringBuilder sb = new StringBuilder();
        for (UserHandle profile : launcherApps.getProfiles()) {
            sb.append(profileId(profile)).append('\t')
              .append(serialFor(um, profile)).append('\t')
              .append(isManagedProfile(activity, launcherApps, profile) ? '1' : '0')
              .append('\t')
              .append(isQuiet(um, profile) ? '1' : '0').append('\t')
              .append(profile.equals(Process.myUserHandle()) ? '1' : '0')
              .append('\t')
              .append(isPrivateProfile(launcherApps, profile) ? '1' : '0')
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
