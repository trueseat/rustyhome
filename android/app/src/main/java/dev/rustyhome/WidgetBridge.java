package dev.rustyhome;

import android.app.Activity;
import android.appwidget.AppWidgetHost;
import android.appwidget.AppWidgetHostView;
import android.appwidget.AppWidgetManager;
import android.appwidget.AppWidgetProviderInfo;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.pm.LauncherApps;
import android.content.pm.ShortcutInfo;
import android.graphics.Bitmap;
import android.graphics.Canvas;
import android.graphics.drawable.Drawable;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Process;
import android.os.UserHandle;
import android.os.UserManager;
import android.util.Base64;
import android.view.GestureDetector;
import android.view.Gravity;
import android.view.MotionEvent;
import android.view.View;
import android.widget.FrameLayout;

import java.io.ByteArrayOutputStream;
import java.io.InputStream;
import java.io.OutputStream;
import java.lang.ref.WeakReference;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Collections;
import java.util.Comparator;
import java.util.HashMap;
import java.util.HashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;

/**
 * Widget host + pin-request + layout backup (SAF) bridge, called from
 * Rust via JNI like {@link LauncherBridge}. All data stays on device;
 * nothing here touches the network. Backup export/import only ever
 * runs through the system document picker, user-initiated.
 *
 * <p>Widgets are Android Views, so they live in an overlay
 * {@link FrameLayout} above the GPUI surface (added in
 * {@link #attach(Activity)} from MainActivity.onCreate). The layer
 * itself is not clickable/focusable, so touches outside widget bounds
 * fall through to GPUI. Rust owns layout: it calls
 * {@link #syncWidgets(Activity, String)} with dp rects and this class
 * mirrors them into host views.
 *
 * <p>Wire formats (tab-separated, labels sanitized of tab/newline):
 * <ul>
 *   <li>listProviders, one provider per line, sorted by label:
 *       key(pkg/class@profileSerial) \t label \t package \t class
 *       \t profileId \t profileSerial \t minWidthDp \t minHeightDp
 *       \t maxWidthDp \t maxHeightDp \t targetCellWidth
 *       \t targetCellHeight \t resizeMode
 *       \t configureComponent(pkg/class or empty)
 *       \t previewPngBase64 (may be empty).
 *       max and targetCell fields are API 31+ provider fields, 0 below that
 *       or when the provider leaves them unset.</li>
 *   <li>widgetInfo: key \t minWidthDp \t minHeightDp \t maxWidthDp
 *       \t maxHeightDp \t targetCellWidth \t targetCellHeight
 *       \t resizeMode \t configureComponent; empty if id unknown.</li>
 *   <li>pinInfo: shortcut -&gt; package \t shortcutId \t label;
 *       widget -&gt; key(pkg/class@profileSerial) \t label (the key
 *       feeds startBind directly); empty if no pin request pending.</li>
 *   <li>Events via LauncherBridge.queueEvent: "widget_ready &lt;id&gt;
 *       &lt;providerKey&gt;", "widget_cancelled &lt;id&gt;",
 *       "widget_gone &lt;id&gt;" (sync spec named an id the system no
 *       longer knows; once per id until it leaves the spec),
 *       "widget_longpress &lt;id&gt;", "pin_widget", "pin_shortcut",
 *       "export_done", "export_failed", "import_ready",
 *       "import_failed".</li>
 *   <li>startBind returns the allocated appWidgetId as a decimal
 *       string, or "error:..." (the id is only usable after the
 *       widget_ready event; widget_cancelled means it was deleted).
 *       Other String returns are "ok" / "error:..." unless noted.</li>
 * </ul>
 *
 * <p>Pin-widget flow: pinInfo gives the provider key; call startBind
 * with it, wait for widget_ready, then acceptPin(id). Accepting
 * before bind/configure completes is not supported by this bridge.
 * Pin-shortcut flow: pinInfo, then acceptPin(0) or declinePin().
 */
public final class WidgetBridge {
    private WidgetBridge() {}

    /**
     * AppWidgetHost id. NEVER change this value: bound widget ids are
     * stored by the system against (package, hostId), so a new id
     * orphans every widget the user has placed.
     */
    private static final int HOST_ID = 1024;

    // Activity result codes (LauncherBridge home-role request uses 1001).
    private static final int RC_BIND = 7101;
    private static final int RC_CONFIGURE = 7102;
    private static final int RC_EXPORT = 7103;
    private static final int RC_IMPORT = 7104;

    private static final int PREVIEW_MAX_PX = 96;
    private static final int PREVIEW_DENSITY_DPI = 320;
    private static final int MAX_IMPORT_BYTES = 4 * 1024 * 1024;

    private static AppWidgetHost host;
    private static FrameLayout layer;
    private static WeakReference<Activity> layerActivity;

    /** Host views by appWidgetId. UI thread only. */
    private static final Map<Integer, AppWidgetHostView> VIEWS = new HashMap<>();
    /** Last size reported to the provider, id -> {widthDp, heightDp}. UI thread only. */
    private static final Map<Integer, int[]> LAST_SIZES = new HashMap<>();
    /** Ids already reported via widget_gone. UI thread only. */
    private static final Set<Integer> GONE_NOTIFIED = new HashSet<>();

    // Pending bind/configure flow (guarded by WidgetBridge.class).
    private static int pendingBindId = -1;
    private static String pendingProviderKey;
    private static ComponentName pendingConfigure;

    // Pending pin request (guarded by WidgetBridge.class).
    private static Intent pendingPinIntent;
    private static LauncherApps.PinItemRequest pendingPinRequest;

    // Pending SAF backup state (guarded by WidgetBridge.class).
    private static String pendingExportText;
    private static String importedLayout;

    // Long-press de-duplication: gesture detector and the view's own
    // long-click (accessibility) can both fire for one press.
    private static int lastLongPressId = -1;
    private static long lastLongPressMs;

    // ---- host / overlay lifecycle ---------------------------------------

    /** Host whose views intercept long-press (launchers reserve it). */
    private static final class Host extends AppWidgetHost {
        Host(Context context, int hostId) {
            super(context, hostId);
        }

        @Override
        protected AppWidgetHostView onCreateView(Context context, int appWidgetId,
                                                 AppWidgetProviderInfo info) {
            return new HostView(context);
        }
    }

    private static final class HostView extends AppWidgetHostView {
        private final GestureDetector detector;
        private boolean longPressFired;

        HostView(Context context) {
            super(context);
            detector = new GestureDetector(context,
                    new GestureDetector.SimpleOnGestureListener() {
                        @Override
                        public void onLongPress(MotionEvent e) {
                            longPressFired = true;
                            queueLongPress(getAppWidgetId());
                        }
                    });
        }

        @Override
        public boolean onInterceptTouchEvent(MotionEvent ev) {
            if (ev.getActionMasked() == MotionEvent.ACTION_DOWN) {
                longPressFired = false;
            }
            detector.onTouchEvent(ev);
            // Once the long-press fired, take over the gesture so the
            // widget does not also receive the release as a click.
            return longPressFired;
        }

        @Override
        public boolean onTouchEvent(MotionEvent ev) {
            detector.onTouchEvent(ev);
            return longPressFired || super.onTouchEvent(ev);
        }
    }

    private static void queueLongPress(int appWidgetId) {
        if (appWidgetId < 0) return;
        long now = System.currentTimeMillis();
        synchronized (WidgetBridge.class) {
            if (appWidgetId == lastLongPressId && now - lastLongPressMs < 700) return;
            lastLongPressId = appWidgetId;
            lastLongPressMs = now;
        }
        LauncherBridge.queueEvent("widget_longpress " + appWidgetId);
    }

    private static synchronized AppWidgetHost ensureHost(Activity activity) {
        if (host == null) {
            host = new Host(activity.getApplicationContext(), HOST_ID);
        }
        return host;
    }

    /**
     * Create the host and the overlay layer above the GPUI surface.
     * Call from MainActivity.onCreate after super.onCreate. Safe to
     * call again after activity recreation: existing host views are
     * re-parented into the new layer.
     */
    public static void attach(Activity activity) {
        ensureHost(activity);
        if (layer != null && layerActivity != null
                && layerActivity.get() == activity && layer.getParent() != null) {
            return;
        }
        FrameLayout newLayer = new FrameLayout(activity);
        newLayer.setClickable(false);
        newLayer.setFocusable(false);
        newLayer.setFocusableInTouchMode(false);
        // Re-parent surviving host views (activity recreation).
        for (AppWidgetHostView view : VIEWS.values()) {
            if (view.getParent() instanceof FrameLayout) {
                ((FrameLayout) view.getParent()).removeView(view);
            }
            newLayer.addView(view);
        }
        layer = newLayer;
        layerActivity = new WeakReference<>(activity);
        activity.addContentView(newLayer, new FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT));
    }

    /** MainActivity.onResume hook: widget updates flow while visible. */
    public static void onResume(Activity activity) {
        try {
            ensureHost(activity).startListening();
        } catch (Exception e) {
            // Host listening is best-effort; syncWidgets still places views.
        }
    }

    /** MainActivity.onPause hook. */
    public static void onPause(Activity activity) {
        try {
            AppWidgetHost h;
            synchronized (WidgetBridge.class) {
                h = host;
            }
            if (h != null) h.stopListening();
        } catch (Exception e) {
            // ignore
        }
    }

    // ---- small helpers ----------------------------------------------------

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

    private static UserManager userManager(Activity activity) {
        return (UserManager) activity.getSystemService(Context.USER_SERVICE);
    }

    private static long serialFor(UserManager um, UserHandle user) {
        try {
            return um != null && user != null ? um.getSerialNumberForUser(user) : 0;
        } catch (Exception e) {
            return 0;
        }
    }

    private static String providerKey(ComponentName provider, long profileSerial) {
        return provider.getPackageName() + "/" + provider.getClassName()
                + "@" + profileSerial;
    }

    private static String configureString(ComponentName configure) {
        return configure == null ? ""
                : configure.getPackageName() + "/" + configure.getClassName();
    }

    // maxResize and targetCell provider fields exist only on API 31+.
    private static int maxWidthDp(AppWidgetProviderInfo info) {
        return Build.VERSION.SDK_INT >= 31 ? info.maxResizeWidth : 0;
    }

    private static int maxHeightDp(AppWidgetProviderInfo info) {
        return Build.VERSION.SDK_INT >= 31 ? info.maxResizeHeight : 0;
    }

    private static int targetCellWidth(AppWidgetProviderInfo info) {
        return Build.VERSION.SDK_INT >= 31 ? info.targetCellWidth : 0;
    }

    private static int targetCellHeight(AppWidgetProviderInfo info) {
        return Build.VERSION.SDK_INT >= 31 ? info.targetCellHeight : 0;
    }

    private static String providerLabel(Activity activity, AppWidgetProviderInfo info) {
        String label = null;
        try {
            label = info.loadLabel(activity.getPackageManager());
        } catch (Exception e) {
            // Cross-profile label lookup can fail; fall through.
        }
        if (label == null || label.isEmpty()) label = info.label;
        if (label == null || label.isEmpty()) {
            label = info.provider != null ? info.provider.getClassName() : "";
        }
        return sanitize(label);
    }

    /** Render a drawable fit inside maxPx x maxPx as base64 PNG, "" on failure. */
    private static String renderDrawableBase64(Drawable drawable, int maxPx) {
        if (drawable == null) return "";
        Bitmap bitmap = null;
        try {
            int iw = drawable.getIntrinsicWidth();
            int ih = drawable.getIntrinsicHeight();
            int w;
            int h;
            if (iw <= 0 || ih <= 0) {
                w = maxPx;
                h = maxPx;
            } else {
                float scale = Math.min((float) maxPx / iw, (float) maxPx / ih);
                w = Math.max(1, Math.round(iw * scale));
                h = Math.max(1, Math.round(ih * scale));
            }
            bitmap = Bitmap.createBitmap(w, h, Bitmap.Config.ARGB_8888);
            Canvas canvas = new Canvas(bitmap);
            Drawable d = drawable.mutate();
            d.setBounds(0, 0, w, h);
            d.draw(canvas);
            ByteArrayOutputStream out = new ByteArrayOutputStream();
            bitmap.compress(Bitmap.CompressFormat.PNG, 100, out);
            return Base64.encodeToString(out.toByteArray(), Base64.NO_WRAP);
        } catch (Exception e) {
            return "";
        } finally {
            if (bitmap != null) bitmap.recycle();
        }
    }

    private static String previewBase64(Activity activity, AppWidgetProviderInfo info) {
        Drawable drawable = null;
        try {
            drawable = info.loadPreviewImage(activity, PREVIEW_DENSITY_DPI);
        } catch (Exception e) {
            // fall through to icon
        }
        if (drawable == null) {
            try {
                drawable = info.loadIcon(activity, PREVIEW_DENSITY_DPI);
            } catch (Exception e) {
                return "";
            }
        }
        return renderDrawableBase64(drawable, PREVIEW_MAX_PX);
    }

    // ---- provider enumeration ---------------------------------------------

    private static final class ProviderRow {
        final String label;
        final String key;
        final String line;
        ProviderRow(String label, String key, String line) {
            this.label = label;
            this.key = key;
            this.line = line;
        }
    }

    /**
     * All widget providers in every LauncherApps profile (personal,
     * work, private space as exposed), sorted by label.
     * See class doc for the wire format.
     */
    public static String listProviders(Activity activity) {
        LauncherApps launcherApps =
                (LauncherApps) activity.getSystemService(Context.LAUNCHER_APPS_SERVICE);
        AppWidgetManager manager = AppWidgetManager.getInstance(activity);
        if (launcherApps == null || manager == null) return "";
        UserManager um = userManager(activity);
        List<ProviderRow> rows = new ArrayList<>();
        for (UserHandle profile : launcherApps.getProfiles()) {
            long serial = serialFor(um, profile);
            int pid = profileId(profile);
            List<AppWidgetProviderInfo> providers;
            try {
                providers = manager.getInstalledProvidersForProfile(profile);
            } catch (Exception e) {
                continue;
            }
            if (providers == null) continue;
            for (AppWidgetProviderInfo info : providers) {
                if (info == null || info.provider == null) continue;
                String label = providerLabel(activity, info);
                String key = providerKey(info.provider, serial);
                String line = key + '\t' + label + '\t'
                        + info.provider.getPackageName() + '\t'
                        + info.provider.getClassName() + '\t'
                        + pid + '\t' + serial + '\t'
                        + info.minWidth + '\t' + info.minHeight + '\t'
                        + maxWidthDp(info) + '\t' + maxHeightDp(info) + '\t'
                        + targetCellWidth(info) + '\t' + targetCellHeight(info) + '\t'
                        + info.resizeMode + '\t'
                        + configureString(info.configure) + '\t'
                        + previewBase64(activity, info);
                rows.add(new ProviderRow(label, key, line));
            }
        }
        Collections.sort(rows, new Comparator<ProviderRow>() {
            @Override
            public int compare(ProviderRow a, ProviderRow b) {
                int byLabel = String.CASE_INSENSITIVE_ORDER.compare(a.label, b.label);
                return byLabel != 0 ? byLabel : a.key.compareTo(b.key);
            }
        });
        StringBuilder sb = new StringBuilder();
        for (ProviderRow row : rows) {
            sb.append(row.line).append('\n');
        }
        return sb.toString();
    }

    /** Provider/size fields for a bound widget id; "" if unknown. */
    public static String widgetInfo(Activity activity, int appWidgetId) {
        try {
            AppWidgetManager manager = AppWidgetManager.getInstance(activity);
            AppWidgetProviderInfo info =
                    manager != null ? manager.getAppWidgetInfo(appWidgetId) : null;
            if (info == null || info.provider == null) return "";
            long serial = serialFor(userManager(activity), info.getProfile());
            return providerKey(info.provider, serial) + '\t'
                    + info.minWidth + '\t' + info.minHeight + '\t'
                    + maxWidthDp(info) + '\t' + maxHeightDp(info) + '\t'
                    + targetCellWidth(info) + '\t' + targetCellHeight(info) + '\t'
                    + info.resizeMode + '\t'
                    + configureString(info.configure);
        } catch (Exception e) {
            return "";
        }
    }

    // ---- bind / configure flow --------------------------------------------

    /**
     * Allocate a widget id and bind it to the provider named by
     * providerKey (from listProviders/pinInfo). If binding is not
     * already allowed, the system consent UI is launched; a provider
     * configure activity, when present, runs after binding. Returns
     * the allocated id, or "error:...". Completion is reported via
     * widget_ready / widget_cancelled events. Only one bind flow can
     * be pending at a time.
     */
    public static String startBind(Activity activity, String providerKey) {
        if (providerKey == null) return "error: null provider key";
        int slash = providerKey.indexOf('/');
        int at = providerKey.lastIndexOf('@');
        if (slash <= 0 || at <= slash + 1 || at == providerKey.length() - 1) {
            return "error: malformed provider key " + sanitize(providerKey);
        }
        String pkg = providerKey.substring(0, slash);
        String cls = providerKey.substring(slash + 1, at);
        long serial;
        try {
            serial = Long.parseLong(providerKey.substring(at + 1));
        } catch (NumberFormatException e) {
            return "error: malformed provider key " + sanitize(providerKey);
        }
        UserManager um = userManager(activity);
        UserHandle user = um != null ? um.getUserForSerialNumber(serial) : null;
        if (user == null) return "error: unknown profile serial " + serial;
        ComponentName provider = new ComponentName(pkg, cls);

        // Resolve the provider first so configure handling is known
        // before anything is allocated.
        AppWidgetManager manager = AppWidgetManager.getInstance(activity);
        if (manager == null) return "error: AppWidgetManager unavailable";
        AppWidgetProviderInfo info = null;
        try {
            List<AppWidgetProviderInfo> providers =
                    manager.getInstalledProvidersForProfile(user);
            if (providers != null) {
                for (AppWidgetProviderInfo candidate : providers) {
                    if (candidate != null && provider.equals(candidate.provider)) {
                        info = candidate;
                        break;
                    }
                }
            }
        } catch (Exception e) {
            return errorString(e);
        }
        if (info == null) return "error: unknown provider " + sanitize(providerKey);

        synchronized (WidgetBridge.class) {
            if (pendingBindId != -1) return "error: bind already in progress";
        }
        AppWidgetHost h = ensureHost(activity);
        int appWidgetId;
        try {
            appWidgetId = h.allocateAppWidgetId();
        } catch (Exception e) {
            return errorString(e);
        }
        synchronized (WidgetBridge.class) {
            pendingBindId = appWidgetId;
            pendingProviderKey = providerKey;
            pendingConfigure = info.configure;
        }

        boolean allowed = false;
        try {
            allowed = manager.bindAppWidgetIdIfAllowed(appWidgetId, user, provider, null);
        } catch (Exception e) {
            // SecurityException etc.: fall through to the consent UI.
            allowed = false;
        }
        if (allowed) {
            maybeConfigure(activity);
            return String.valueOf(appWidgetId);
        }
        Intent intent = new Intent(AppWidgetManager.ACTION_APPWIDGET_BIND);
        intent.putExtra(AppWidgetManager.EXTRA_APPWIDGET_ID, appWidgetId);
        intent.putExtra(AppWidgetManager.EXTRA_APPWIDGET_PROVIDER, provider);
        intent.putExtra(AppWidgetManager.EXTRA_APPWIDGET_PROVIDER_PROFILE, user);
        try {
            activity.startActivityForResult(intent, RC_BIND);
        } catch (Exception e) {
            cancelPending(activity);
            return errorString(e);
        }
        return String.valueOf(appWidgetId);
    }

    /**
     * After a successful bind: run the provider configure activity if
     * it has one, else finish. If the configure activity cannot be
     * launched (missing/not exported/cross-profile), the widget is
     * still bound and usable, so finish as ready rather than deleting
     * a widget the user just approved.
     */
    private static void maybeConfigure(Activity activity) {
        int appWidgetId;
        ComponentName configure;
        synchronized (WidgetBridge.class) {
            appWidgetId = pendingBindId;
            configure = pendingConfigure;
        }
        if (appWidgetId == -1) return;
        if (configure == null) {
            finishReady();
            return;
        }
        try {
            ensureHost(activity).startAppWidgetConfigureActivityForResult(
                    activity, appWidgetId, 0, RC_CONFIGURE, null);
        } catch (Exception e) {
            finishReady();
        }
    }

    private static void finishReady() {
        int appWidgetId;
        String key;
        synchronized (WidgetBridge.class) {
            appWidgetId = pendingBindId;
            key = pendingProviderKey;
            pendingBindId = -1;
            pendingProviderKey = null;
            pendingConfigure = null;
        }
        if (appWidgetId != -1) {
            LauncherBridge.queueEvent("widget_ready " + appWidgetId
                    + (key != null ? " " + key : ""));
        }
    }

    private static void cancelPending(Activity activity) {
        int appWidgetId;
        synchronized (WidgetBridge.class) {
            appWidgetId = pendingBindId;
            pendingBindId = -1;
            pendingProviderKey = null;
            pendingConfigure = null;
        }
        if (appWidgetId == -1) return;
        try {
            ensureHost(activity).deleteAppWidgetId(appWidgetId);
        } catch (Exception e) {
            // Still report the cancellation below.
        }
        LauncherBridge.queueEvent("widget_cancelled " + appWidgetId);
    }

    /**
     * Process death during the bind/configure UI loses the pending
     * statics; rebuild them from the result intent + system state so
     * the flow can still complete instead of orphaning a bound id.
     */
    private static void recoverPending(Activity activity, Intent data) {
        synchronized (WidgetBridge.class) {
            if (pendingBindId != -1) return;
        }
        if (data == null) return;
        int appWidgetId = data.getIntExtra(
                AppWidgetManager.EXTRA_APPWIDGET_ID, -1);
        if (appWidgetId == -1) return;
        String info = widgetInfo(activity, appWidgetId);
        String key = null;
        ComponentName configure = null;
        if (!info.isEmpty()) {
            String[] fields = info.split("\t", -1);
            key = fields[0];
            if (fields.length > 8 && !fields[8].isEmpty()) {
                int slash = fields[8].indexOf('/');
                if (slash > 0) {
                    configure = new ComponentName(
                            fields[8].substring(0, slash),
                            fields[8].substring(slash + 1));
                }
            }
        }
        synchronized (WidgetBridge.class) {
            pendingBindId = appWidgetId;
            pendingProviderKey = key;
            pendingConfigure = configure;
        }
    }

    /**
     * MainActivity forwards every onActivityResult here first.
     * Returns true when the request code belonged to this bridge.
     */
    public static boolean onActivityResult(Activity activity, int requestCode,
                                           int resultCode, Intent data) {
        switch (requestCode) {
            case RC_BIND:
                recoverPending(activity, data);
                if (resultCode == Activity.RESULT_OK) {
                    maybeConfigure(activity);
                } else {
                    cancelPending(activity);
                }
                return true;
            case RC_CONFIGURE:
                recoverPending(activity, data);
                if (resultCode == Activity.RESULT_OK) {
                    finishReady();
                } else {
                    cancelPending(activity);
                }
                return true;
            case RC_EXPORT:
                handleExportResult(activity, resultCode, data);
                return true;
            case RC_IMPORT:
                handleImportResult(activity, resultCode, data);
                return true;
            default:
                return false;
        }
    }

    // ---- view sync ----------------------------------------------------------

    /**
     * Mirror Rust's widget layout into host views. Spec: one widget
     * per line, "id,x,y,w,h,visible" in dp (logical px); visible is
     * 0/1. Empty/null spec removes every view. Views not in the spec
     * are removed (the binding is kept; deleteWidget unbinds).
     * Safe to call from any thread.
     */
    public static void syncWidgets(final Activity activity, final String spec) {
        activity.runOnUiThread(new Runnable() {
            @Override
            public void run() {
                syncWidgetsOnUi(activity, spec);
            }
        });
    }

    private static void syncWidgetsOnUi(Activity activity, String spec) {
        attach(activity);
        AppWidgetHost h = ensureHost(activity);
        AppWidgetManager manager = AppWidgetManager.getInstance(activity);
        float density = activity.getResources().getDisplayMetrics().density;

        // Parse desired layout: id -> {x, y, w, h, visible} in dp.
        Map<Integer, float[]> desired = new HashMap<>();
        if (spec != null) {
            for (String line : spec.split("\n")) {
                line = line.trim();
                if (line.isEmpty()) continue;
                String[] parts = line.split(",");
                if (parts.length < 6) continue;
                try {
                    int id = Integer.parseInt(parts[0].trim());
                    float[] rect = new float[5];
                    for (int i = 0; i < 5; i++) {
                        rect[i] = Float.parseFloat(parts[i + 1].trim());
                    }
                    desired.put(id, rect);
                } catch (NumberFormatException e) {
                    // Skip malformed lines; Rust owns the format.
                }
            }
        }

        // Remove views (and bookkeeping) no longer in the spec.
        List<Integer> stale = new ArrayList<>();
        for (Integer id : VIEWS.keySet()) {
            if (!desired.containsKey(id)) stale.add(id);
        }
        for (Integer id : stale) {
            AppWidgetHostView view = VIEWS.remove(id);
            if (view != null && layer != null) layer.removeView(view);
            LAST_SIZES.remove(id);
        }
        GONE_NOTIFIED.retainAll(desired.keySet());

        for (Map.Entry<Integer, float[]> entry : desired.entrySet()) {
            int id = entry.getKey();
            float[] rect = entry.getValue();
            AppWidgetHostView view = VIEWS.get(id);
            if (view == null) {
                AppWidgetProviderInfo info = null;
                try {
                    info = manager != null ? manager.getAppWidgetInfo(id) : null;
                } catch (Exception e) {
                    info = null;
                }
                if (info == null) {
                    if (GONE_NOTIFIED.add(id)) {
                        LauncherBridge.queueEvent("widget_gone " + id);
                    }
                    continue;
                }
                try {
                    view = h.createView(activity, id, info);
                } catch (Exception e) {
                    if (GONE_NOTIFIED.add(id)) {
                        LauncherBridge.queueEvent("widget_gone " + id);
                    }
                    continue;
                }
                final int viewId = id;
                view.setOnLongClickListener(new View.OnLongClickListener() {
                    @Override
                    public boolean onLongClick(View v) {
                        queueLongPress(viewId);
                        return true;
                    }
                });
                VIEWS.put(id, view);
                if (layer != null) layer.addView(view);
                LAST_SIZES.remove(id); // force a size report below
            }

            int widthDp = Math.max(1, Math.round(rect[2]));
            int heightDp = Math.max(1, Math.round(rect[3]));
            FrameLayout.LayoutParams params = new FrameLayout.LayoutParams(
                    Math.max(1, Math.round(rect[2] * density)),
                    Math.max(1, Math.round(rect[3] * density)));
            params.gravity = Gravity.TOP | Gravity.START;
            params.leftMargin = Math.round(rect[0] * density);
            params.topMargin = Math.round(rect[1] * density);
            view.setLayoutParams(params);
            view.setVisibility(rect[4] == 0f ? View.GONE : View.VISIBLE);

            int[] last = LAST_SIZES.get(id);
            if (last == null || last[0] != widthDp || last[1] != heightDp) {
                LAST_SIZES.put(id, new int[]{widthDp, heightDp});
                try {
                    Bundle options = new Bundle();
                    options.putInt(AppWidgetManager.OPTION_APPWIDGET_MIN_WIDTH, widthDp);
                    options.putInt(AppWidgetManager.OPTION_APPWIDGET_MAX_WIDTH, widthDp);
                    options.putInt(AppWidgetManager.OPTION_APPWIDGET_MIN_HEIGHT, heightDp);
                    options.putInt(AppWidgetManager.OPTION_APPWIDGET_MAX_HEIGHT, heightDp);
                    options.putInt(AppWidgetManager.OPTION_APPWIDGET_HOST_CATEGORY,
                            AppWidgetProviderInfo.WIDGET_CATEGORY_HOME_SCREEN);
                    if (Build.VERSION.SDK_INT >= 31) {
                        view.updateAppWidgetSize(options, Collections.singletonList(
                                new android.util.SizeF(widthDp, heightDp)));
                    } else {
                        view.updateAppWidgetSize(
                                options, widthDp, heightDp, widthDp, heightDp);
                    }
                } catch (Exception e) {
                    // Provider will still get its default size.
                }
            }
        }
    }

    /** Remove the view (if any) and unbind the widget id. */
    public static String deleteWidget(final Activity activity, final int appWidgetId) {
        activity.runOnUiThread(new Runnable() {
            @Override
            public void run() {
                AppWidgetHostView view = VIEWS.remove(appWidgetId);
                if (view != null && layer != null) layer.removeView(view);
                LAST_SIZES.remove(appWidgetId);
                GONE_NOTIFIED.remove(appWidgetId);
            }
        });
        try {
            ensureHost(activity).deleteAppWidgetId(appWidgetId);
            return "ok";
        } catch (Exception e) {
            return errorString(e);
        }
    }

    // ---- pin requests -------------------------------------------------------

    /**
     * MainActivity forwards onCreate/onNewIntent intents here.
     * Returns true when the intent was a pin confirmation request;
     * the pending request is then available via pinInfo/acceptPin.
     */
    public static boolean handleIntent(Activity activity, Intent intent) {
        if (intent == null || intent.getAction() == null) return false;
        boolean widget = LauncherApps.ACTION_CONFIRM_PIN_APPWIDGET.equals(intent.getAction());
        boolean shortcut = LauncherApps.ACTION_CONFIRM_PIN_SHORTCUT.equals(intent.getAction());
        if (!widget && !shortcut) return false;
        LauncherApps.PinItemRequest request = null;
        try {
            LauncherApps launcherApps =
                    (LauncherApps) activity.getSystemService(Context.LAUNCHER_APPS_SERVICE);
            if (launcherApps != null) request = launcherApps.getPinItemRequest(intent);
        } catch (Exception e) {
            request = null;
        }
        synchronized (WidgetBridge.class) {
            pendingPinIntent = intent;
            pendingPinRequest = request;
        }
        LauncherBridge.queueEvent(widget ? "pin_widget" : "pin_shortcut");
        return true;
    }

    private static LauncherApps.PinItemRequest validPinRequest() {
        synchronized (WidgetBridge.class) {
            if (pendingPinRequest == null) return null;
            try {
                if (!pendingPinRequest.isValid()) {
                    pendingPinIntent = null;
                    pendingPinRequest = null;
                    return null;
                }
            } catch (Exception e) {
                pendingPinIntent = null;
                pendingPinRequest = null;
                return null;
            }
            return pendingPinRequest;
        }
    }

    /** Pending pin request details; see class doc. "" if none/invalid. */
    public static String pinInfo(Activity activity) {
        LauncherApps.PinItemRequest request = validPinRequest();
        if (request == null) return "";
        try {
            if (request.getRequestType()
                    == LauncherApps.PinItemRequest.REQUEST_TYPE_SHORTCUT) {
                ShortcutInfo info = request.getShortcutInfo();
                if (info == null) return "";
                CharSequence label = info.getShortLabel();
                if (label == null || label.length() == 0) label = info.getLongLabel();
                if (label == null || label.length() == 0) label = info.getId();
                return sanitize(info.getPackage()) + '\t'
                        + sanitize(info.getId()) + '\t'
                        + sanitize(String.valueOf(label));
            }
            AppWidgetProviderInfo info = request.getAppWidgetProviderInfo(activity);
            if (info == null || info.provider == null) return "";
            long serial = serialFor(userManager(activity), info.getProfile());
            return providerKey(info.provider, serial) + '\t'
                    + providerLabel(activity, info);
        } catch (Exception e) {
            return "";
        }
    }

    /**
     * Accept the pending pin request. For a widget, appWidgetId must
     * be the id from a completed startBind (widget_ready received);
     * for a shortcut pass 0.
     */
    public static String acceptPin(Activity activity, int appWidgetId) {
        LauncherApps.PinItemRequest request = validPinRequest();
        if (request == null) return "error: no pending pin request";
        try {
            boolean ok;
            if (request.getRequestType()
                    == LauncherApps.PinItemRequest.REQUEST_TYPE_APPWIDGET
                    && appWidgetId > 0) {
                Bundle options = new Bundle();
                options.putInt(AppWidgetManager.EXTRA_APPWIDGET_ID, appWidgetId);
                ok = request.accept(options);
            } else {
                ok = request.accept();
            }
            if (!ok) return "error: pin request not accepted";
            synchronized (WidgetBridge.class) {
                pendingPinIntent = null;
                pendingPinRequest = null;
            }
            return "ok";
        } catch (Exception e) {
            return errorString(e);
        }
    }

    /** Drop the pending pin request without accepting it. */
    public static String declinePin(Activity activity) {
        synchronized (WidgetBridge.class) {
            pendingPinIntent = null;
            pendingPinRequest = null;
        }
        return "ok";
    }

    // ---- layout backup via SAF ----------------------------------------------

    /**
     * Export layout text through the system document picker
     * (ACTION_CREATE_DOCUMENT). Returns "ok" once the picker is
     * launched; completion arrives as export_done / export_failed.
     */
    public static String exportLayout(Activity activity, String text) {
        if (text == null) return "error: null layout text";
        synchronized (WidgetBridge.class) {
            pendingExportText = text;
        }
        Intent intent = new Intent(Intent.ACTION_CREATE_DOCUMENT);
        intent.addCategory(Intent.CATEGORY_OPENABLE);
        intent.setType("application/json");
        intent.putExtra(Intent.EXTRA_TITLE, "rustyhome-layout.json");
        try {
            activity.startActivityForResult(intent, RC_EXPORT);
            return "ok";
        } catch (Exception e) {
            synchronized (WidgetBridge.class) {
                pendingExportText = null;
            }
            return errorString(e);
        }
    }

    private static void handleExportResult(final Activity activity, int resultCode,
                                           Intent data) {
        final String text;
        synchronized (WidgetBridge.class) {
            text = pendingExportText;
            pendingExportText = null;
        }
        final Uri uri = data != null ? data.getData() : null;
        if (resultCode != Activity.RESULT_OK || uri == null || text == null) {
            LauncherBridge.queueEvent("export_failed");
            return;
        }
        // Document providers can be slow; write off the UI thread.
        new Thread(new Runnable() {
            @Override
            public void run() {
                boolean ok = false;
                OutputStream out = null;
                try {
                    out = activity.getContentResolver().openOutputStream(uri, "wt");
                    if (out != null) {
                        out.write(text.getBytes(StandardCharsets.UTF_8));
                        out.flush();
                        ok = true;
                    }
                } catch (Exception e) {
                    ok = false;
                } finally {
                    if (out != null) {
                        try {
                            out.close();
                        } catch (Exception ignored) {
                            // outcome already decided
                        }
                    }
                }
                LauncherBridge.queueEvent(ok ? "export_done" : "export_failed");
            }
        }, "rustyhome-export").start();
    }

    /**
     * Import layout text through the system document picker
     * (ACTION_OPEN_DOCUMENT). Returns "ok" once the picker is
     * launched; completion arrives as import_ready (then call
     * takeImportedLayout) or import_failed.
     */
    public static String importLayout(Activity activity) {
        Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT);
        intent.addCategory(Intent.CATEGORY_OPENABLE);
        intent.setType("*/*");
        intent.putExtra(Intent.EXTRA_MIME_TYPES, new String[]{
                "application/json", "text/plain", "application/octet-stream"});
        try {
            activity.startActivityForResult(intent, RC_IMPORT);
            return "ok";
        } catch (Exception e) {
            return errorString(e);
        }
    }

    private static void handleImportResult(final Activity activity, int resultCode,
                                           Intent data) {
        final Uri uri = data != null ? data.getData() : null;
        if (resultCode != Activity.RESULT_OK || uri == null) {
            LauncherBridge.queueEvent("import_failed");
            return;
        }
        new Thread(new Runnable() {
            @Override
            public void run() {
                String text = null;
                InputStream in = null;
                try {
                    in = activity.getContentResolver().openInputStream(uri);
                    if (in != null) {
                        ByteArrayOutputStream buffer = new ByteArrayOutputStream();
                        byte[] chunk = new byte[8192];
                        int total = 0;
                        int read;
                        while ((read = in.read(chunk)) != -1) {
                            total += read;
                            if (total > MAX_IMPORT_BYTES) {
                                throw new IllegalStateException("layout file too large");
                            }
                            buffer.write(chunk, 0, read);
                        }
                        text = new String(buffer.toByteArray(), StandardCharsets.UTF_8);
                    }
                } catch (Exception e) {
                    text = null;
                } finally {
                    if (in != null) {
                        try {
                            in.close();
                        } catch (Exception ignored) {
                            // outcome already decided
                        }
                    }
                }
                if (text == null) {
                    LauncherBridge.queueEvent("import_failed");
                } else {
                    synchronized (WidgetBridge.class) {
                        importedLayout = text;
                    }
                    LauncherBridge.queueEvent("import_ready");
                }
            }
        }, "rustyhome-import").start();
    }

    /** Imported layout text, returned once and cleared. "" if none. */
    public static String takeImportedLayout(Activity activity) {
        synchronized (WidgetBridge.class) {
            String text = importedLayout;
            importedLayout = null;
            return text != null ? text : "";
        }
    }

    // ---- profile quiet mode ---------------------------------------------------

    /**
     * Pause/resume a profile (work profile quiet mode, private space
     * lock). profileId is the user id from listApps/listProviders.
     * Returns "ok" when applied immediately, "pending" when the
     * system needs user confirmation first (re-list apps on resume
     * to observe the result), or "error:...".
     */
    public static String setProfileQuiet(Activity activity, int profileId, boolean quiet) {
        LauncherApps launcherApps =
                (LauncherApps) activity.getSystemService(Context.LAUNCHER_APPS_SERVICE);
        UserManager um = userManager(activity);
        if (launcherApps == null || um == null) return "error: profile services unavailable";
        UserHandle target = null;
        for (UserHandle profile : launcherApps.getProfiles()) {
            if (profileId(profile) == profileId) {
                target = profile;
                break;
            }
        }
        if (target == null) return "error: unknown profile " + profileId;
        try {
            boolean applied = um.requestQuietModeEnabled(quiet, target);
            return applied ? "ok" : "pending";
        } catch (Exception e) {
            return errorString(e);
        }
    }
}
