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
import android.graphics.Color;
import android.graphics.Paint;
import android.graphics.drawable.Drawable;
import android.graphics.drawable.GradientDrawable;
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
import java.util.zip.ZipEntry;
import java.util.zip.ZipInputStream;
import java.util.zip.ZipOutputStream;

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
 *       "import_failed", "import_zip_ready",
 *       "widget_editor_move/done/cancel &lt;id&gt; &lt;xDp&gt; &lt;yDp&gt;
 *       &lt;wDp&gt; &lt;hDp&gt;" (ints, dp; move is live during a drag,
 *       done/cancel end it), "widget_editor_failed &lt;id&gt;",
 *       "profile_quiet &lt;profileId&gt; &lt;0/1&gt; &lt;ok/pending&gt;".</li>
 *   <li>Backup ZIP spec (exportBackupZip argument and
 *       takeImportedBackupZip result): one entry per line,
 *       name \t base64(content). Names are validated on both sides
 *       (no absolute paths, "..", backslashes or duplicates; entry
 *       and size caps below) before anything is written or handed
 *       to Rust.</li>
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
    private static final int RC_EXPORT_ZIP = 7105;
    private static final int RC_IMPORT_ZIP = 7106;

    private static final int PREVIEW_MAX_PX = 96;
    private static final int PREVIEW_DENSITY_DPI = 320;
    private static final int MAX_IMPORT_BYTES = 4 * 1024 * 1024;

    // Backup ZIP caps (hostile-file guard; a layout backup is small).
    private static final int MAX_ZIP_ENTRIES = 64;
    private static final int MAX_ZIP_ENTRY_BYTES = 4 * 1024 * 1024;
    private static final int MAX_ZIP_TOTAL_BYTES = 8 * 1024 * 1024;
    private static final int MAX_ZIP_FILE_BYTES = 8 * 1024 * 1024;

    private static AppWidgetHost host;
    private static FrameLayout layer;
    private static WeakReference<Activity> layerActivity;

    /** Host views by appWidgetId. UI thread only. */
    private static final Map<Integer, AppWidgetHostView> VIEWS = new HashMap<>();
    /** Last size reported to the provider, id -> {widthDp, heightDp}. UI thread only. */
    private static final Map<Integer, int[]> LAST_SIZES = new HashMap<>();
    /** Ids already reported via widget_gone. UI thread only. */
    private static final Set<Integer> GONE_NOTIFIED = new HashSet<>();
    /** Last synced rect per id: {x, y, w, h, visible} in dp. UI thread only. */
    private static final Map<Integer, float[]> RECTS = new HashMap<>();

    // ---- widget editor (native move/resize frame) state, UI thread only ----
    private static final int DIR_MOVE = 0;
    private static final int DIR_N = 1;
    private static final int DIR_S = 2;
    private static final int DIR_E = 3;
    private static final int DIR_W = 4;
    private static final int DIR_NE = 5;
    private static final int DIR_NW = 6;
    private static final int DIR_SE = 7;
    private static final int DIR_SW = 8;
    /** Space around the widget rect inside the editor container, dp. */
    private static final float EDITOR_PAD_DP = 24f;
    /** Handle touch target, dp (drawn circle is smaller). */
    private static final float HANDLE_DP = 40f;
    private static final int EDITOR_ACCENT = Color.rgb(0x8A, 0xB4, 0xF8);

    private static FrameLayout editor;
    private static View editorFrame;
    private static final List<View> editorHandles = new ArrayList<>();
    private static int editorId = -1;
    private static float editorMinW;
    private static float editorMinH;
    private static float editorMaxW; // <= 0: unbounded
    private static float editorMaxH; // <= 0: unbounded
    /** Current editor rect {x, y, w, h} in dp while editing. */
    private static float[] editorRect;
    private static boolean editorDragging;
    private static int dragDir;
    private static float dragStartRawX;
    private static float dragStartRawY;
    private static float[] dragStartRect;
    private static int[] lastMoveEmitted;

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
    private static List<String[]> pendingExportZipEntries;
    private static String importedBackupZip;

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
        // Editor handles may extend past the widget (and screen) edge.
        newLayer.setClipChildren(false);
        newLayer.setClipToPadding(false);
        // Re-parent surviving host views (activity recreation).
        for (AppWidgetHostView view : VIEWS.values()) {
            if (view.getParent() instanceof FrameLayout) {
                ((FrameLayout) view.getParent()).removeView(view);
            }
            newLayer.addView(view);
        }
        // Editor frame stays above every host view.
        if (editor != null) {
            if (editor.getParent() instanceof FrameLayout) {
                ((FrameLayout) editor.getParent()).removeView(editor);
            }
            newLayer.addView(editor);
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
        long serial = 0;
        try {
            serial = um != null && user != null ? um.getSerialNumberForUser(user) : 0;
        } catch (Exception e) {
            serial = 0;
        }
        // Same synthetic negative fallback as LauncherBridge: a
        // non-primary profile reporting 0 would collide with the
        // primary profile in provider keys.
        if (serial == 0 && user != null && !user.equals(Process.myUserHandle())) {
            return -(Math.abs((long) profileId(user)) + 1L);
        }
        return serial;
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
     * work, private space as exposed), sorted by label. A locked
     * Private Space profile is skipped without querying it: its
     * provider labels/previews would reveal its apps. See class
     * doc for the wire format.
     */
    public static String listProviders(Activity activity) {
        LauncherApps launcherApps =
                (LauncherApps) activity.getSystemService(Context.LAUNCHER_APPS_SERVICE);
        AppWidgetManager manager = AppWidgetManager.getInstance(activity);
        if (launcherApps == null || manager == null) return "";
        UserManager um = userManager(activity);
        List<ProviderRow> rows = new ArrayList<>();
        for (UserHandle profile : launcherApps.getProfiles()) {
            if (LauncherBridge.isLockedProfile(activity, launcherApps, profile)) {
                continue;
            }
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
            case RC_EXPORT_ZIP:
                handleExportZipResult(activity, resultCode, data);
                return true;
            case RC_IMPORT_ZIP:
                handleImportZipResult(activity, resultCode, data);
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
            RECTS.remove(id);
            // Rust removed the widget: editor goes away silently
            // (no cancel event; Rust initiated this).
            if (id == editorId) hideEditorOnUi();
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
                if (editor != null) editor.bringToFront();
                LAST_SIZES.remove(id); // force a size report below
            }
            RECTS.put(id, rect.clone());

            if (id == editorId && rect[4] == 0f) {
                // Hidden under drawer/menu/etc.: editor must not float.
                hideEditorOnUi();
            }
            if (id == editorId && editorDragging) {
                // The drag owns this rect until done/cancel; a sync
                // (e.g. Rust snapping in reply to widget_editor_move)
                // is recorded in RECTS above but must not fight the
                // finger. Rust commits its snapped rect on done.
                continue;
            }
            positionView(view, rect[0], rect[1], rect[2], rect[3], density);
            view.setVisibility(rect[4] == 0f ? View.GONE : View.VISIBLE);
            reportSize(id, view, Math.round(rect[2]), Math.round(rect[3]));
            if (id == editorId && editor != null) {
                // Not dragging: frame follows Rust's (snapped) rect.
                editorRect = new float[]{rect[0], rect[1], rect[2], rect[3]};
                layoutEditor(activity);
            }
        }
    }

    /** Place a host view at a dp rect in the overlay layer. UI thread. */
    private static void positionView(View view, float xDp, float yDp,
                                     float wDp, float hDp, float density) {
        FrameLayout.LayoutParams params = new FrameLayout.LayoutParams(
                Math.max(1, Math.round(wDp * density)),
                Math.max(1, Math.round(hDp * density)));
        params.gravity = Gravity.TOP | Gravity.START;
        params.leftMargin = Math.round(xDp * density);
        params.topMargin = Math.round(yDp * density);
        view.setLayoutParams(params);
    }

    /** Report a dp size to the provider when it changed. UI thread. */
    private static void reportSize(int id, AppWidgetHostView view,
                                   int widthDpIn, int heightDpIn) {
        int widthDp = Math.max(1, widthDpIn);
        int heightDp = Math.max(1, heightDpIn);
        int[] last = LAST_SIZES.get(id);
        if (last != null && last[0] == widthDp && last[1] == heightDp) return;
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

    /** Remove the view (if any) and unbind the widget id. */
    public static String deleteWidget(final Activity activity, final int appWidgetId) {
        activity.runOnUiThread(new Runnable() {
            @Override
            public void run() {
                AppWidgetHostView view = VIEWS.remove(appWidgetId);
                if (view != null && layer != null) layer.removeView(view);
                LAST_SIZES.remove(appWidgetId);
                GONE_NOTIFIED.remove(appWidgetId);
                RECTS.remove(appWidgetId);
                if (appWidgetId == editorId) hideEditorOnUi();
            }
        });
        try {
            ensureHost(activity).deleteAppWidgetId(appWidgetId);
            return "ok";
        } catch (Exception e) {
            return errorString(e);
        }
    }

    // ---- widget editor: native move/resize frame + handles -----------------
    //
    // GPUI cannot draw over a widget, so move/resize chrome is native:
    // a frame over the widget (drag inside = move) plus edge/corner
    // handles per the provider resizeMode (1 = horizontal, 2 =
    // vertical, 3 = both, 0 = move only). Dragging is free-form in dp;
    // Rust owns grid snapping and the layout model. Events (existing
    // LauncherBridge.queueEvent pattern, drained by pollEvents):
    //   widget_editor_move   <id> <x> <y> <w> <h>  live, int dp,
    //                        emitted when the rounded rect changes
    //   widget_editor_done   <id> <x> <y> <w> <h>  finger up: commit
    //   widget_editor_cancel <id> <x> <y> <w> <h>  gesture cancelled;
    //                        rect is the restored pre-drag rect
    //   widget_editor_failed <id>                  show refused (widget
    //                        not placed/visible in the last sync)
    // During a drag the editor owns the host view rect: syncWidgets
    // for that id is recorded but not applied until done/cancel, so
    // Rust may reply to move events with a snapped rect and it takes
    // effect (frame included) once the finger lifts and Rust syncs
    // the committed rect. Hiding via hideWidgetEditor, removing the
    // widget from the sync spec, hiding it (visible=0) or deleting it
    // dismisses the editor silently (Rust initiated all of those).

    /**
     * Show the move/resize frame for a placed, visible widget.
     * min/max are dp clamps (max &lt;= 0 means unbounded; min &lt;= 0
     * means a 40dp floor). Returns "ok" once queued on the UI thread
     * (failure arrives as widget_editor_failed) or "error:..." for
     * bad arguments. Showing for another widget replaces the editor.
     */
    public static String showWidgetEditor(final Activity activity, final int appWidgetId,
                                          final int resizeMode,
                                          final int minWidthDp, final int minHeightDp,
                                          final int maxWidthDp, final int maxHeightDp) {
        if (appWidgetId < 0) return "error: bad appWidgetId";
        if (maxWidthDp > 0 && minWidthDp > maxWidthDp) return "error: minWidth > maxWidth";
        if (maxHeightDp > 0 && minHeightDp > maxHeightDp) return "error: minHeight > maxHeight";
        activity.runOnUiThread(new Runnable() {
            @Override
            public void run() {
                showEditorOnUi(activity, appWidgetId, resizeMode,
                        minWidthDp, minHeightDp, maxWidthDp, maxHeightDp);
            }
        });
        return "ok";
    }

    /** Dismiss the editor frame if shown. No event (Rust initiated). */
    public static String hideWidgetEditor(final Activity activity) {
        activity.runOnUiThread(new Runnable() {
            @Override
            public void run() {
                hideEditorOnUi();
            }
        });
        return "ok";
    }

    private static void showEditorOnUi(Activity activity, int appWidgetId, int resizeMode,
                                       int minWidthDp, int minHeightDp,
                                       int maxWidthDp, int maxHeightDp) {
        attach(activity);
        float[] rect = RECTS.get(appWidgetId);
        if (rect == null || rect[4] == 0f || !VIEWS.containsKey(appWidgetId)
                || layer == null) {
            LauncherBridge.queueEvent("widget_editor_failed " + appWidgetId);
            return;
        }
        hideEditorOnUi();
        editorId = appWidgetId;
        editorMinW = minWidthDp > 0 ? minWidthDp : 40f;
        editorMinH = minHeightDp > 0 ? minHeightDp : 40f;
        editorMaxW = maxWidthDp;
        editorMaxH = maxHeightDp;
        editorRect = new float[]{rect[0], rect[1], rect[2], rect[3]};
        editorDragging = false;
        lastMoveEmitted = null;

        float density = activity.getResources().getDisplayMetrics().density;
        FrameLayout container = new FrameLayout(activity);
        container.setClipChildren(false);
        container.setClipToPadding(false);
        container.setClickable(false);
        container.setFocusable(false);

        // Frame: covers the widget, drag = move. It also blocks the
        // widget's own clicks/long-press while editing, by design.
        View frame = new View(activity);
        GradientDrawable bg = new GradientDrawable();
        bg.setColor(Color.argb(0x1A, 0x8A, 0xB4, 0xF8));
        bg.setStroke(Math.max(1, Math.round(2f * density)), EDITOR_ACCENT);
        bg.setCornerRadius(12f * density);
        frame.setBackground(bg);
        frame.setContentDescription("Move widget. Drag to move.");
        frame.setClickable(true);
        frame.setFocusable(true);
        frame.setOnTouchListener(editorTouchListener(activity, DIR_MOVE));
        container.addView(frame);
        editorFrame = frame;

        boolean horizontal = (resizeMode & AppWidgetProviderInfo.RESIZE_HORIZONTAL) != 0;
        boolean vertical = (resizeMode & AppWidgetProviderInfo.RESIZE_VERTICAL) != 0;
        if (horizontal) {
            addHandle(activity, container, DIR_W, "Resize widget, left edge");
            addHandle(activity, container, DIR_E, "Resize widget, right edge");
        }
        if (vertical) {
            addHandle(activity, container, DIR_N, "Resize widget, top edge");
            addHandle(activity, container, DIR_S, "Resize widget, bottom edge");
        }
        if (horizontal && vertical) {
            addHandle(activity, container, DIR_NW, "Resize widget, top left corner");
            addHandle(activity, container, DIR_NE, "Resize widget, top right corner");
            addHandle(activity, container, DIR_SW, "Resize widget, bottom left corner");
            addHandle(activity, container, DIR_SE, "Resize widget, bottom right corner");
        }
        editor = container;
        layer.addView(container);
        layoutEditor(activity);
    }

    private static void addHandle(Activity activity, FrameLayout container,
                                  int dir, String description) {
        HandleView handle = new HandleView(activity);
        handle.setTag(Integer.valueOf(dir));
        handle.setContentDescription(description);
        handle.setClickable(true);
        handle.setFocusable(true);
        handle.setOnTouchListener(editorTouchListener(activity, dir));
        container.addView(handle);
        editorHandles.add(handle);
    }

    /** Drawn resize handle: white disc, accent ring, centred in its touch target. */
    private static final class HandleView extends View {
        private final Paint fill = new Paint(Paint.ANTI_ALIAS_FLAG);
        private final Paint ring = new Paint(Paint.ANTI_ALIAS_FLAG);

        HandleView(Context context) {
            super(context);
            fill.setColor(Color.WHITE);
            fill.setStyle(Paint.Style.FILL);
            ring.setColor(EDITOR_ACCENT);
            ring.setStyle(Paint.Style.STROKE);
        }

        @Override
        protected void onDraw(Canvas canvas) {
            super.onDraw(canvas);
            float density = getResources().getDisplayMetrics().density;
            float cx = getWidth() / 2f;
            float cy = getHeight() / 2f;
            float radius = 11f * density;
            ring.setStrokeWidth(Math.max(1f, 2f * density));
            canvas.drawCircle(cx, cy, radius, fill);
            canvas.drawCircle(cx, cy, radius, ring);
        }
    }

    private static void hideEditorOnUi() {
        if (editor != null && layer != null) layer.removeView(editor);
        editor = null;
        editorFrame = null;
        editorHandles.clear();
        editorId = -1;
        editorRect = null;
        editorDragging = false;
        dragStartRect = null;
        lastMoveEmitted = null;
    }

    /** Position container, frame and handles from editorRect. UI thread. */
    private static void layoutEditor(Activity activity) {
        if (editor == null || editorRect == null) return;
        float density = activity.getResources().getDisplayMetrics().density;
        float x = editorRect[0];
        float y = editorRect[1];
        float w = editorRect[2];
        float h = editorRect[3];

        FrameLayout.LayoutParams containerParams = new FrameLayout.LayoutParams(
                Math.max(1, Math.round((w + 2f * EDITOR_PAD_DP) * density)),
                Math.max(1, Math.round((h + 2f * EDITOR_PAD_DP) * density)));
        containerParams.gravity = Gravity.TOP | Gravity.START;
        containerParams.leftMargin = Math.round((x - EDITOR_PAD_DP) * density);
        containerParams.topMargin = Math.round((y - EDITOR_PAD_DP) * density);
        editor.setLayoutParams(containerParams);

        if (editorFrame != null) {
            FrameLayout.LayoutParams frameParams = new FrameLayout.LayoutParams(
                    Math.max(1, Math.round(w * density)),
                    Math.max(1, Math.round(h * density)));
            frameParams.gravity = Gravity.TOP | Gravity.START;
            frameParams.leftMargin = Math.round(EDITOR_PAD_DP * density);
            frameParams.topMargin = Math.round(EDITOR_PAD_DP * density);
            editorFrame.setLayoutParams(frameParams);
        }
        for (View handle : editorHandles) {
            int dir = ((Integer) handle.getTag()).intValue();
            float fx = dir == DIR_W || dir == DIR_NW || dir == DIR_SW ? 0f
                    : dir == DIR_E || dir == DIR_NE || dir == DIR_SE ? 1f : 0.5f;
            float fy = dir == DIR_N || dir == DIR_NW || dir == DIR_NE ? 0f
                    : dir == DIR_S || dir == DIR_SW || dir == DIR_SE ? 1f : 0.5f;
            FrameLayout.LayoutParams handleParams = new FrameLayout.LayoutParams(
                    Math.round(HANDLE_DP * density), Math.round(HANDLE_DP * density));
            handleParams.gravity = Gravity.TOP | Gravity.START;
            handleParams.leftMargin = Math.round(
                    (EDITOR_PAD_DP + fx * w - HANDLE_DP / 2f) * density);
            handleParams.topMargin = Math.round(
                    (EDITOR_PAD_DP + fy * h - HANDLE_DP / 2f) * density);
            handle.setLayoutParams(handleParams);
        }
    }

    /** Clamp to [min, max]; max &lt;= 0 is unbounded, screen room wins over min. */
    private static float clamp(float value, float min, float max) {
        if (max > 0 && value > max) value = max;
        if (value < min && (max <= 0 || min <= max)) value = min;
        return value;
    }

    /**
     * Rect for a drag delta (dp) from dragStartRect in direction dir,
     * clamped to editor min/max and to the layer bounds when known.
     */
    private static float[] draggedRect(Activity activity, int dir, float dxDp, float dyDp) {
        float x = dragStartRect[0];
        float y = dragStartRect[1];
        float w = dragStartRect[2];
        float h = dragStartRect[3];
        float right = x + w;
        float bottom = y + h;
        float layerWDp = 0f;
        float layerHDp = 0f;
        if (layer != null && layer.getWidth() > 0) {
            float density = activity.getResources().getDisplayMetrics().density;
            layerWDp = layer.getWidth() / density;
            layerHDp = layer.getHeight() / density;
        }
        if (dir == DIR_MOVE) {
            x = Math.max(0f, x + dxDp);
            y = Math.max(0f, y + dyDp);
            if (layerWDp > 0) x = Math.min(x, Math.max(0f, layerWDp - w));
            if (layerHDp > 0) y = Math.min(y, Math.max(0f, layerHDp - h));
            return new float[]{x, y, w, h};
        }
        boolean west = dir == DIR_W || dir == DIR_NW || dir == DIR_SW;
        boolean east = dir == DIR_E || dir == DIR_NE || dir == DIR_SE;
        boolean north = dir == DIR_N || dir == DIR_NW || dir == DIR_NE;
        boolean south = dir == DIR_S || dir == DIR_SW || dir == DIR_SE;
        if (east) {
            float maxW = editorMaxW;
            if (layerWDp > 0) {
                float room = layerWDp - x;
                maxW = maxW > 0 ? Math.min(maxW, room) : room;
            }
            w = clamp(w + dxDp, editorMinW, maxW);
        }
        if (west) {
            float maxW = editorMaxW > 0 ? Math.min(editorMaxW, right) : right;
            w = clamp(w - dxDp, editorMinW, maxW);
            x = right - w;
        }
        if (south) {
            float maxH = editorMaxH;
            if (layerHDp > 0) {
                float room = layerHDp - y;
                maxH = maxH > 0 ? Math.min(maxH, room) : room;
            }
            h = clamp(h + dyDp, editorMinH, maxH);
        }
        if (north) {
            float maxH = editorMaxH > 0 ? Math.min(editorMaxH, bottom) : bottom;
            h = clamp(h - dyDp, editorMinH, maxH);
            y = bottom - h;
        }
        return new float[]{x, y, w, h};
    }

    private static String editorEvent(String kind, int id, float[] rect) {
        return kind + " " + id + " " + Math.round(rect[0]) + " " + Math.round(rect[1])
                + " " + Math.round(rect[2]) + " " + Math.round(rect[3]);
    }

    /** Apply editorRect to frame + host view (no provider size report). */
    private static void applyEditorRect(Activity activity) {
        layoutEditor(activity);
        AppWidgetHostView view = VIEWS.get(editorId);
        if (view != null && editorRect != null) {
            float density = activity.getResources().getDisplayMetrics().density;
            positionView(view, editorRect[0], editorRect[1],
                    editorRect[2], editorRect[3], density);
        }
    }

    private static View.OnTouchListener editorTouchListener(
            final Activity activity, final int dir) {
        return new View.OnTouchListener() {
            @Override
            public boolean onTouch(View v, MotionEvent event) {
                if (editorId < 0 || editorRect == null) return false;
                float density = activity.getResources().getDisplayMetrics().density;
                switch (event.getActionMasked()) {
                    case MotionEvent.ACTION_DOWN:
                        if (editorDragging) return true; // one drag at a time
                        editorDragging = true;
                        dragDir = dir;
                        dragStartRawX = event.getRawX();
                        dragStartRawY = event.getRawY();
                        dragStartRect = editorRect.clone();
                        lastMoveEmitted = null;
                        if (v.getParent() != null) {
                            v.getParent().requestDisallowInterceptTouchEvent(true);
                        }
                        return true;
                    case MotionEvent.ACTION_MOVE:
                        if (!editorDragging || dragDir != dir || dragStartRect == null) {
                            return true;
                        }
                        editorRect = draggedRect(activity, dir,
                                (event.getRawX() - dragStartRawX) / density,
                                (event.getRawY() - dragStartRawY) / density);
                        applyEditorRect(activity);
                        int[] rounded = new int[]{
                                Math.round(editorRect[0]), Math.round(editorRect[1]),
                                Math.round(editorRect[2]), Math.round(editorRect[3])};
                        if (lastMoveEmitted == null
                                || rounded[0] != lastMoveEmitted[0]
                                || rounded[1] != lastMoveEmitted[1]
                                || rounded[2] != lastMoveEmitted[2]
                                || rounded[3] != lastMoveEmitted[3]) {
                            lastMoveEmitted = rounded;
                            LauncherBridge.queueEvent(
                                    editorEvent("widget_editor_move", editorId, editorRect));
                        }
                        return true;
                    case MotionEvent.ACTION_UP: {
                        if (!editorDragging || dragDir != dir) return true;
                        editorDragging = false;
                        dragStartRect = null;
                        float[] done = editorRect.clone();
                        // Keep RECTS truthful until Rust syncs its snap.
                        float[] synced = RECTS.get(editorId);
                        RECTS.put(editorId, new float[]{done[0], done[1], done[2], done[3],
                                synced != null ? synced[4] : 1f});
                        AppWidgetHostView view = VIEWS.get(editorId);
                        if (view != null) {
                            reportSize(editorId, view,
                                    Math.round(done[2]), Math.round(done[3]));
                        }
                        LauncherBridge.queueEvent(
                                editorEvent("widget_editor_done", editorId, done));
                        return true;
                    }
                    case MotionEvent.ACTION_CANCEL: {
                        if (!editorDragging || dragDir != dir) return true;
                        editorDragging = false;
                        if (dragStartRect != null) editorRect = dragStartRect.clone();
                        dragStartRect = null;
                        applyEditorRect(activity);
                        AppWidgetHostView view = VIEWS.get(editorId);
                        if (view != null) {
                            reportSize(editorId, view,
                                    Math.round(editorRect[2]), Math.round(editorRect[3]));
                        }
                        LauncherBridge.queueEvent(
                                editorEvent("widget_editor_cancel", editorId, editorRect));
                        return true;
                    }
                    default:
                        return true;
                }
            }
        };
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


    // ---- layout backup ZIP via SAF ------------------------------------------
    //
    // Versioned-archive form of the backup above (WP9): Rust owns the
    // entry set (manifest.json, layout.json, settings, ...); this
    // bridge only moves bytes through the document picker and refuses
    // hostile archives before Rust ever sees them. Spec format both
    // ways: one entry per line, "name \t base64(content)".
    // Validation, applied on export (before the picker opens) and on
    // import (before import_zip_ready): 1..64 entries, names are
    // relative paths of [A-Za-z0-9._/-] with no empty, "." or ".."
    // segment, no leading "/" or backslash (zip-slip), no duplicates;
    // each entry <= 4 MiB uncompressed, total <= 8 MiB, and the picked
    // file itself <= 8 MiB. Nothing is extracted to disk here, so a
    // rejected archive changes nothing. Schema/version checks stay in
    // Rust, which parses the entries.

    /** True when name is a safe relative backup entry path. */
    static boolean isSafeZipEntryName(String name) {
        if (name == null || name.isEmpty() || name.length() > 256) return false;
        if (name.startsWith("/") || name.endsWith("/") || name.contains("\\")
                || name.contains(":")) {
            return false;
        }
        for (int i = 0; i < name.length(); i++) {
            char c = name.charAt(i);
            boolean ok = (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z')
                    || (c >= '0' && c <= '9') || c == '.' || c == '_'
                    || c == '-' || c == '/';
            if (!ok) return false;
        }
        for (String segment : name.split("/", -1)) {
            if (segment.isEmpty() || segment.equals(".") || segment.equals("..")) {
                return false;
            }
        }
        return true;
    }

    /**
     * Parse + validate an export spec into {name, base64} pairs.
     * Returns null and sets errorOut[0] on any violation.
     */
    private static List<String[]> parseZipSpec(String spec, String[] errorOut) {
        List<String[]> entries = new ArrayList<>();
        Set<String> names = new HashSet<>();
        long total = 0;
        if (spec != null) {
            for (String line : spec.split("\n")) {
                if (line.trim().isEmpty()) continue;
                String[] parts = line.split("\t", -1);
                if (parts.length != 2) {
                    errorOut[0] = "error: malformed backup entry line";
                    return null;
                }
                String name = parts[0].trim();
                if (!isSafeZipEntryName(name)) {
                    errorOut[0] = "error: unsafe backup entry name " + sanitize(name);
                    return null;
                }
                if (!names.add(name)) {
                    errorOut[0] = "error: duplicate backup entry " + sanitize(name);
                    return null;
                }
                byte[] content;
                try {
                    content = Base64.decode(parts[1].trim(), Base64.DEFAULT);
                } catch (IllegalArgumentException e) {
                    errorOut[0] = "error: bad base64 for " + sanitize(name);
                    return null;
                }
                if (content.length > MAX_ZIP_ENTRY_BYTES) {
                    errorOut[0] = "error: backup entry too large " + sanitize(name);
                    return null;
                }
                total += content.length;
                if (total > MAX_ZIP_TOTAL_BYTES) {
                    errorOut[0] = "error: backup too large";
                    return null;
                }
                entries.add(new String[]{name, parts[1].trim()});
                if (entries.size() > MAX_ZIP_ENTRIES) {
                    errorOut[0] = "error: too many backup entries";
                    return null;
                }
            }
        }
        if (entries.isEmpty()) {
            errorOut[0] = "error: empty backup";
            return null;
        }
        return entries;
    }

    /**
     * Export a backup ZIP through the document picker. Spec format
     * and validation above; invalid specs return "error:..."
     * synchronously and no picker opens. Otherwise "ok" once the
     * picker is launched; completion is export_done/export_failed.
     */
    public static String exportBackupZip(Activity activity, String spec) {
        String[] error = new String[1];
        List<String[]> entries = parseZipSpec(spec, error);
        if (entries == null) return error[0];
        synchronized (WidgetBridge.class) {
            pendingExportZipEntries = entries;
        }
        Intent intent = new Intent(Intent.ACTION_CREATE_DOCUMENT);
        intent.addCategory(Intent.CATEGORY_OPENABLE);
        intent.setType("application/zip");
        intent.putExtra(Intent.EXTRA_TITLE, "rustyhome-backup.zip");
        try {
            activity.startActivityForResult(intent, RC_EXPORT_ZIP);
            return "ok";
        } catch (Exception e) {
            synchronized (WidgetBridge.class) {
                pendingExportZipEntries = null;
            }
            return errorString(e);
        }
    }

    private static void handleExportZipResult(final Activity activity, int resultCode,
                                              Intent data) {
        final List<String[]> entries;
        synchronized (WidgetBridge.class) {
            entries = pendingExportZipEntries;
            pendingExportZipEntries = null;
        }
        final Uri uri = data != null ? data.getData() : null;
        if (resultCode != Activity.RESULT_OK || uri == null || entries == null) {
            LauncherBridge.queueEvent("export_failed");
            return;
        }
        new Thread(new Runnable() {
            @Override
            public void run() {
                boolean ok = false;
                OutputStream raw = null;
                ZipOutputStream zip = null;
                try {
                    raw = activity.getContentResolver().openOutputStream(uri, "wt");
                    if (raw != null) {
                        zip = new ZipOutputStream(raw);
                        for (String[] entry : entries) {
                            ZipEntry zipEntry = new ZipEntry(entry[0]);
                            // Fixed timestamp: same backup, same bytes.
                            zipEntry.setTime(0L);
                            zip.putNextEntry(zipEntry);
                            zip.write(Base64.decode(entry[1], Base64.DEFAULT));
                            zip.closeEntry();
                        }
                        zip.finish();
                        zip.flush();
                        ok = true;
                    }
                } catch (Exception e) {
                    ok = false;
                } finally {
                    if (zip != null) {
                        try {
                            zip.close();
                        } catch (Exception ignored) {
                            // outcome already decided
                        }
                    } else if (raw != null) {
                        try {
                            raw.close();
                        } catch (Exception ignored) {
                            // outcome already decided
                        }
                    }
                }
                LauncherBridge.queueEvent(ok ? "export_done" : "export_failed");
            }
        }, "rustyhome-export-zip").start();
    }

    /**
     * Import a backup ZIP through the document picker. Returns "ok"
     * once launched; completion is import_zip_ready (then call
     * takeImportedBackupZip) or import_failed. Hostile archives
     * (zip-slip names, duplicates, oversize) are refused wholesale.
     */
    public static String importBackupZip(Activity activity) {
        Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT);
        intent.addCategory(Intent.CATEGORY_OPENABLE);
        intent.setType("*/*");
        intent.putExtra(Intent.EXTRA_MIME_TYPES, new String[]{
                "application/zip", "application/x-zip-compressed",
                "application/octet-stream"});
        try {
            activity.startActivityForResult(intent, RC_IMPORT_ZIP);
            return "ok";
        } catch (Exception e) {
            return errorString(e);
        }
    }

    private static void handleImportZipResult(final Activity activity, int resultCode,
                                              Intent data) {
        final Uri uri = data != null ? data.getData() : null;
        if (resultCode != Activity.RESULT_OK || uri == null) {
            LauncherBridge.queueEvent("import_failed");
            return;
        }
        new Thread(new Runnable() {
            @Override
            public void run() {
                String spec = null;
                InputStream in = null;
                try {
                    in = activity.getContentResolver().openInputStream(uri);
                    if (in != null) spec = readBackupZip(in);
                } catch (Exception e) {
                    spec = null;
                } finally {
                    if (in != null) {
                        try {
                            in.close();
                        } catch (Exception ignored) {
                            // outcome already decided
                        }
                    }
                }
                if (spec == null) {
                    LauncherBridge.queueEvent("import_failed");
                } else {
                    synchronized (WidgetBridge.class) {
                        importedBackupZip = spec;
                    }
                    LauncherBridge.queueEvent("import_zip_ready");
                }
            }
        }, "rustyhome-import-zip").start();
    }

    /**
     * Read and validate a backup ZIP into spec form, or null when
     * anything is off. Counts actual inflated bytes (declared entry
     * sizes in a hostile archive lie), so zip bombs hit the caps.
     */
    private static String readBackupZip(InputStream in) throws Exception {
        // Cap the compressed file first, then inflate from memory.
        ByteArrayOutputStream fileBuffer = new ByteArrayOutputStream();
        byte[] chunk = new byte[8192];
        int totalFile = 0;
        int read;
        while ((read = in.read(chunk)) != -1) {
            totalFile += read;
            if (totalFile > MAX_ZIP_FILE_BYTES) return null;
            fileBuffer.write(chunk, 0, read);
        }
        ZipInputStream zip = new ZipInputStream(
                new java.io.ByteArrayInputStream(fileBuffer.toByteArray()));
        try {
            StringBuilder spec = new StringBuilder();
            Set<String> names = new HashSet<>();
            long total = 0;
            int count = 0;
            ZipEntry entry;
            while ((entry = zip.getNextEntry()) != null) {
                count++;
                if (count > MAX_ZIP_ENTRIES) return null;
                String name = entry.getName();
                if (entry.isDirectory() || !isSafeZipEntryName(name)
                        || !names.add(name)) {
                    return null;
                }
                ByteArrayOutputStream content = new ByteArrayOutputStream();
                int entryTotal = 0;
                while ((read = zip.read(chunk)) != -1) {
                    entryTotal += read;
                    total += read;
                    if (entryTotal > MAX_ZIP_ENTRY_BYTES
                            || total > MAX_ZIP_TOTAL_BYTES) {
                        return null;
                    }
                    content.write(chunk, 0, read);
                }
                spec.append(name).append('\t')
                        .append(Base64.encodeToString(
                                content.toByteArray(), Base64.NO_WRAP))
                        .append('\n');
                zip.closeEntry();
            }
            return count == 0 ? null : spec.toString();
        } finally {
            zip.close();
        }
    }

    /** Imported backup ZIP spec, returned once and cleared. "" if none. */
    public static String takeImportedBackupZip(Activity activity) {
        synchronized (WidgetBridge.class) {
            String spec = importedBackupZip;
            importedBackupZip = null;
            return spec != null ? spec : "";
        }
    }

    // ---- profile quiet mode ---------------------------------------------------

    /**
     * Pause/resume a profile (work profile quiet mode, private space
     * lock). profileId is the user id from listApps/listProviders /
     * LauncherBridge.listProfiles. The primary profile cannot be
     * paused and is refused. Returns "ok" when applied immediately,
     * "pending" when the system needs user confirmation first
     * (re-list apps/profiles on resume to observe the result), or
     * "error:...". Either outcome also queues
     * "profile_quiet &lt;profileId&gt; &lt;0/1&gt; &lt;ok/pending&gt;"
     * so Rust can refresh without polling.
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
        if (target.equals(Process.myUserHandle())) {
            return "error: primary profile cannot be paused";
        }
        try {
            boolean applied = um.requestQuietModeEnabled(quiet, target);
            LauncherBridge.queueEvent("profile_quiet " + profileId + " "
                    + (quiet ? "1" : "0") + " " + (applied ? "ok" : "pending"));
            return applied ? "ok" : "pending";
        } catch (Exception e) {
            return errorString(e);
        }
    }
}
