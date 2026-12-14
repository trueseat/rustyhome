package dev.rustyhome;

import android.app.Activity;
import android.app.role.RoleManager;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.pm.LauncherActivityInfo;
import android.content.pm.LauncherApps;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.drawable.Drawable;
import android.os.Build;
import android.os.Debug;
import android.os.Process;
import android.os.UserHandle;
import android.os.UserManager;
import android.provider.Settings;
import android.util.Base64;

import java.io.ByteArrayOutputStream;
import java.util.HashMap;
import java.util.List;
import java.util.Map;

/**
 * Thin Java bridge called from Rust via JNI (rustyhome-platform crate).
 * All data stays on device; nothing here touches the network.
 */
public final class LauncherBridge {
    private LauncherBridge() {}

    private static final class Target {
        final ComponentName component;
        final UserHandle user;
        Target(ComponentName c, UserHandle u) { component = c; user = u; }
    }

    private static final Map<String, Target> TARGETS = new HashMap<>();

    private static String keyFor(Activity activity, LauncherActivityInfo info) {
        UserManager um = (UserManager) activity.getSystemService(Context.USER_SERVICE);
        long serial = um != null ? um.getSerialNumberForUser(info.getUser()) : 0;
        ComponentName c = info.getComponentName();
        return c.getPackageName() + "/" + c.getClassName() + "@" + serial;
    }

    private static String iconPngBase64(Drawable icon, int sizePx) {
        try {
            Bitmap bitmap = Bitmap.createBitmap(sizePx, sizePx, Bitmap.Config.ARGB_8888);
            Canvas canvas = new Canvas(bitmap);
            icon.setBounds(0, 0, sizePx, sizePx);
            icon.draw(canvas);
            ByteArrayOutputStream out = new ByteArrayOutputStream();
            bitmap.compress(Bitmap.CompressFormat.PNG, 100, out);
            bitmap.recycle();
            return Base64.encodeToString(out.toByteArray(), Base64.NO_WRAP);
        } catch (Exception e) {
            return "";
        }
    }

    /**
     * One app per line: key \t label \t package \t base64-png-icon.
     * Enumerates every profile (personal, work, private space as exposed).
     */
    public static String listApps(Activity activity) {
        LauncherApps launcherApps =
                (LauncherApps) activity.getSystemService(Context.LAUNCHER_APPS_SERVICE);
        if (launcherApps == null) return "";
        StringBuilder sb = new StringBuilder();
        synchronized (TARGETS) {
            TARGETS.clear();
            for (UserHandle profile : launcherApps.getProfiles()) {
                List<LauncherActivityInfo> activities =
                        launcherApps.getActivityList(null, profile);
                for (LauncherActivityInfo info : activities) {
                    String key = keyFor(activity, info);
                    TARGETS.put(key, new Target(info.getComponentName(), info.getUser()));
                    String label = String.valueOf(info.getLabel())
                            .replace('\t', ' ').replace('\n', ' ');
                    sb.append(key).append('\t')
                      .append(label).append('\t')
                      .append(info.getComponentName().getPackageName()).append('\t')
                      .append(iconPngBase64(info.getIcon(0), 144))
                      .append('\n');
                }
            }
        }
        return sb.toString();
    }

    public static void launch(Activity activity, String key) {
        Target target;
        synchronized (TARGETS) {
            target = TARGETS.get(key);
        }
        if (target == null) return;
        LauncherApps launcherApps =
                (LauncherApps) activity.getSystemService(Context.LAUNCHER_APPS_SERVICE);
        if (launcherApps != null) {
            launcherApps.startMainActivity(target.component, target.user, null, null);
        }
    }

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
        Debug.MemoryInfo[] infos = new Debug.MemoryInfo[1];
        Debug.getMemoryInfo(Process.myPid(), infos);
        return infos[0] != null ? String.valueOf(infos[0].getTotalPss()) : "0";
    }
}
