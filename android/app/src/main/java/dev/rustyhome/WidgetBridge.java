package dev.rustyhome;

import android.app.Activity;
import android.appwidget.AppWidgetHost;
import android.appwidget.AppWidgetHostView;
import android.appwidget.AppWidgetManager;
import android.appwidget.AppWidgetProviderInfo;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.SharedPreferences;
import android.content.UriPermission;
import android.database.Cursor;
import android.content.pm.LauncherApps;
import android.content.pm.ShortcutInfo;
import android.graphics.Bitmap;
import android.graphics.PixelFormat;
import android.graphics.Canvas;
import android.graphics.Color;
import android.graphics.Paint;
import android.graphics.drawable.AdaptiveIconDrawable;
import android.graphics.drawable.ColorDrawable;
import android.graphics.drawable.Drawable;
import android.graphics.drawable.DrawableContainer;
import android.graphics.drawable.GradientDrawable;
import android.graphics.drawable.LayerDrawable;
import android.graphics.drawable.GradientDrawable;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.SystemClock;
import android.widget.RemoteViews;
import android.os.Process;
import android.provider.DocumentsContract;
import android.os.UserHandle;
import android.os.UserManager;
import android.util.Base64;
import android.view.GestureDetector;
import android.view.Gravity;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowManager;
import android.widget.FrameLayout;
import android.widget.ImageView;
import android.widget.ProgressBar;
import android.widget.TextView;

import java.io.ByteArrayOutputStream;
import java.io.InputStream;
import java.io.OutputStream;
import java.lang.ref.WeakReference;
import java.nio.charset.StandardCharsets;
import java.util.ArrayDeque;
import java.util.Arrays;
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
 * <p>Widgets are Android Views, and each one lives in its OWN
 * {@code TYPE_APPLICATION_PANEL} sub-window attached to the activity
 * window (see {@link #ensurePanelGeometry}). This is load-bearing,
 * not a style choice: MainActivity is a NativeActivity, and
 * NativeActivity calls {@code Window.takeSurface()}, whose contract
 * is that "the window's view hierarchy will no longer draw into the
 * surface" — GPUI/wgpu owns the activity window's surface outright.
 * There is no SurfaceView in the hierarchy to z-order against
 * (NativeActivity's content view is a plain View), so a widget layer
 * added with addContentView/bringToFront/elevation is measured,
 * laid out and touch-dispatched but NEVER DRAWN. That was the
 * 0.2.0-0.9.0 "widgets not showing" bug: every probe said
 * verified-visible while the pixels never existed. A panel
 * sub-window gets its own SurfaceFlinger layer above the activity
 * window, so the widget composites over GPUI; being exactly the
 * widget rect, touches inside go to the widget and touches outside
 * fall through to the activity window (GPUI's native input queue).
 * No permission is needed for an attached panel window. Rust owns
 * layout: it calls {@link #syncWidgets(Activity, String)} with dp
 * rects and this class mirrors them into host views + panel windows.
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
 *       "widget_error &lt;id&gt; &lt;stage&gt; &lt;message_token&gt;"
 *       (info_missing/create_failed/recreate_failed/size_failed;
 *       message has spaces as underscores; de-duplicated per
 *       id+stage+message until views arrive — the shell should show
 *       an error placeholder, and create_failed does NOT remove the
 *       placement: creation is retried),
 *       "widget_views &lt;id&gt; ..." (ONLY when the native view is
 *       verified visible with content: in its panel window,
 *       attached, VISIBLE, alpha &gt; 0, measured &gt; 0, childCount
 *       &gt; 0 and at least one visible content descendant),
 *       "widget_unloaded &lt;id&gt; &lt;stage&gt;" (the reverse: views
 *       became empty/no-content/detached/invisible/unmeasured, the
 *       view was removed/recreated, or refresh/repair/error
 *       invalidated it — the shell must restore the placeholder;
 *       loaded state is never a one-way latch),
 *       "widget_longpress &lt;id&gt;", "pin_widget", "pin_shortcut",
 *       "export_done", "export_failed" (plain and encrypted export
 *       share these; the shell tracks which it started),
 *       "import_ready", "import_failed", "import_zip_ready"
 *       (plain and encrypted import share this; then call
 *       takeImportedBackupZip), "import_encrypted_failed
 *       &lt;reason&gt;" (reason: wrong_passphrase, corrupt,
 *       not_encrypted, unsupported_version, too_large, cancelled,
 *       io — distinct from import_failed so the shell can offer a
 *       passphrase retry), "auto_backup_folder_ready",
 *       "auto_backup_folder_failed", "auto_backup_done",
 *       "auto_backup_failed &lt;reason&gt;",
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
 * <p>Host listening runs for the process lifetime (Launcher3
 * pattern): it starts in {@link #attach(Activity)} and is NOT
 * stopped on pause, because the bind-consent / configure activities
 * pause us exactly while the provider sends its first RemoteViews,
 * and a provider may not resend until its next periodic update.
 * Views created after listening started additionally get a
 * debounced stop/start "replay" (startListening returns the
 * service's stored RemoteViews for every bound id) plus an
 * ACTION_APPWIDGET_UPDATE nudge to the provider; a view that still
 * has received no RemoteViews after a grace period is recreated
 * (bounded, spaced) with another replay + nudge. See
 * {@link #diagnostics()} for the stage/error trail this leaves.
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
    private static final int RC_EXPORT_ENCRYPTED = 7107;
    private static final int RC_IMPORT_ENCRYPTED = 7108;
    private static final int RC_AUTO_FOLDER = 7109;

    // Picker icon only (0.10.1 perf): loadPreviewImage per
    // provider was cross-package resource loading + bitmap
    // render + PNG + base64 for every provider on every open.
    private static final int PREVIEW_MAX_PX = 64;
    // 240dpi so a nominal 48dp icon loads at 72px and downscales
    // to PREVIEW_MAX_PX instead of upscaling a 48px (160dpi) load.
    private static final int PREVIEW_DENSITY_DPI = 240;
    private static final long PROVIDER_CACHE_TTL_MS = 5 * 60 * 1000;
    private static String providerCache;
    private static String providerCacheFingerprint;
    private static long providerCacheAtMs;
    private static boolean providerPrewarmStarted;
    private static final int MAX_IMPORT_BYTES = 4 * 1024 * 1024;

    // Backup ZIP caps (hostile-file guard; a layout backup is small).
    private static final int MAX_ZIP_ENTRIES = 64;
    private static final int MAX_ZIP_ENTRY_BYTES = 4 * 1024 * 1024;
    private static final int MAX_ZIP_TOTAL_BYTES = 8 * 1024 * 1024;
    private static final int MAX_ZIP_FILE_BYTES = 8 * 1024 * 1024;

    private static AppWidgetHost host;

    // ---- per-widget panel windows (see class doc) ----------------------
    // UI thread only. PANELS holds one container FrameLayout per
    // placed id; the container is the root view of a
    // TYPE_APPLICATION_PANEL window while the widget is desired
    // visible (PANEL_ADDED), and is detached from the WindowManager
    // while hidden by the shell. The editor chrome gets the same
    // treatment one sub-window type higher
    // (TYPE_APPLICATION_ATTACHED_DIALOG) so it is always above the
    // widget panel it edits.
    private static final Map<Integer, FrameLayout> PANELS = new HashMap<>();
    private static final Map<Integer, WindowManager.LayoutParams> PANEL_PARAMS =
            new HashMap<>();
    private static final Set<Integer> PANEL_ADDED = new HashSet<>();
    private static WindowManager.LayoutParams editorPanelParams;
    private static boolean editorPanelAdded;
    /** WindowManager the panels were added through (for removal). */
    private static WindowManager panelWindowManager;
    /** Activity the panels are attached to; a change forces re-add. */
    private static WeakReference<Activity> panelActivity;
    /** Re-entrancy guard: ensurePanel -> detach/attach callbacks. */
    private static boolean ensuringPanel;

    /** Host views by appWidgetId. UI thread only. */
    private static final Map<Integer, AppWidgetHostView> VIEWS = new HashMap<>();
    /** Last size reported to the provider, id -> {widthDp, heightDp}. UI thread only. */
    private static final Map<Integer, int[]> LAST_SIZES = new HashMap<>();
    /** Ids already reported via widget_gone. UI thread only. */
    private static final Set<Integer> GONE_NOTIFIED = new HashSet<>();
    /** Last synced rect per id: {x, y, w, h, visible} in dp. UI thread only. */
    private static final Map<Integer, float[]> RECTS = new HashMap<>();

    /** Tag on panel containers so MainActivity traversals skip them. */
    public static final String LAYER_TAG = "rustyhome_widget_layer";

    // ---- diagnostics + blank-widget recovery state ----------------------
    // STATES and the diag scalars are guarded by WidgetBridge.class so
    // diagnostics() (called from the Rust/JNI thread) reads a coherent
    // snapshot; view-derived fields (childCount/visibility/rect/panel)
    // are snapshotted into them on the UI thread at sync / update /
    // attach / resume time rather than read off-thread.
    private static final long RECOVERY_GRACE_MS = 3000;
    private static final long RECOVERY_INTERVAL_MS = 5000;
    private static final int RECOVERY_MAX_RECREATES = 8;
    private static final long REPLAY_DELAY_MS = 250;
    private static final int MAX_DIAG_ERRORS = 32;
    private static final Handler UI_HANDLER = new Handler(Looper.getMainLooper());

    private static final class WidgetState {
        String stage = "view_created";
        String provider = "";
        long createdMs;
        long lastRecoveryMs;
        long viewsMs;
        int recreated;
        boolean receivedViews;
        int childCount;
        int visibility = View.VISIBLE;
        String rect = "";
        String lastError = "";
        // Spec/view-attachment snapshot (see diagnostics()).
        boolean specReceived;
        long lastSpecMs;
        long lastCreateAttemptMs;
        boolean attached;
        boolean parentIsLayer;
        int layerIndex = -1;
        String rectPx = "";
        String errorNotified = "";
        // Binding validity + measured geometry (0.8.0).
        String bound = "?";
        String expectedProvider = "";
        String measured = "";
        int windowVisibility = -1;
        // Verified-visible state (fix09 never-disappear rule).
        boolean verifiedVisible;
        boolean desiredVisible;
        int visibleContentCount;
        // Panel-window + provider-info snapshot (diagnostics v2).
        boolean panelAdded;
        String panelRectPx = "";
        String providerInfo = "";
        /** Last stage reported to the shell; transitions only. */
        String lastReportedStage = "";
        boolean exhaustedReported;
    }

    private static final Map<Integer, WidgetState> STATES = new HashMap<>();
    private static final ArrayDeque<String> DIAG_ERRORS = new ArrayDeque<>();
    private static boolean listening;
    private static long listeningSinceMs;
    private static String lastListenError = "";
    private static String pendingStage = "none";
    private static int panelsSnapshot;
    private static int panelsAddedSnapshot;
    private static boolean panelTokenSnapshot;
    private static String decorOffsetSnapshot = "";
    private static String panelErrorSnapshot = "";
    private static boolean replayScheduled;
    private static WeakReference<Activity> lastActivity;
    private static long syncCount;
    private static long lastSyncMs;
    private static String lastSpecIds = "";
    private static String lastSpec;
    private static String hostBoundIdsSnapshot = "";
    private static boolean editorPanelAddedSnapshot;

    private static long nowMs() {
        return SystemClock.elapsedRealtime();
    }

    /** Stage-tagged diagnostic ring (picker/bind/consent/configure/ready/sync/create/size/...). */
    private static void recordDiag(String stage, String message) {
        synchronized (WidgetBridge.class) {
            while (DIAG_ERRORS.size() >= MAX_DIAG_ERRORS) DIAG_ERRORS.pollFirst();
            DIAG_ERRORS.addLast(nowMs() + " [" + stage + "] " + sanitize(message));
        }
    }

    private static void recordError(String stage, Exception e) {
        recordDiag(stage, errorString(e));
    }

    private static void setPendingStage(String stage) {
        synchronized (WidgetBridge.class) {
            pendingStage = stage;
        }
        recordDiag(stage, "pending_stage=" + stage);
    }

    private static WidgetState stateFor(int id) {
        synchronized (WidgetBridge.class) {
            WidgetState st = STATES.get(id);
            if (st == null) {
                st = new WidgetState();
                st.createdMs = nowMs();
                STATES.put(id, st);
            }
            return st;
        }
    }

    /** Snapshot panel-window state for diagnostics(). UI thread. */
    private static void snapshotPanels() {
        Activity a = panelActivity != null ? panelActivity.get() : null;
        boolean token = false;
        String offset = "";
        if (a != null && a.getWindow() != null
                && a.getWindow().getDecorView() != null) {
            View decor = a.getWindow().getDecorView();
            token = decor.getWindowToken() != null;
            int[] loc = new int[2];
            decor.getLocationOnScreen(loc);
            offset = loc[0] + "," + loc[1];
        }
        synchronized (WidgetBridge.class) {
            panelsSnapshot = PANELS.size();
            panelsAddedSnapshot = PANEL_ADDED.size();
            panelTokenSnapshot = token;
            decorOffsetSnapshot = offset;
            editorPanelAddedSnapshot = editorPanelAdded;
        }
    }

    /** Snapshot a host view's attachment/z-order/px rect. UI thread. */
    private static void snapshotView(int id, AppWidgetHostView view) {
        if (view == null) return;
        WidgetState st = stateFor(id);
        WindowManager.LayoutParams lp = PANEL_PARAMS.get(id);
        String px = lp != null
                ? lp.x + "," + lp.y + "," + lp.width + "," + lp.height : "";
        synchronized (WidgetBridge.class) {
            st.attached = view.isAttachedToWindow();
            st.parentIsLayer = view.getParent() == PANELS.get(id);
            st.panelAdded = PANEL_ADDED.contains(id);
            st.panelRectPx = px;
            st.layerIndex = PANELS.get(id) != null
                    ? PANELS.get(id).indexOfChild(view) : -1;
            st.childCount = view.getChildCount();
            st.visibility = view.getVisibility();
            st.measured = view.getMeasuredWidth() + "x" + view.getMeasuredHeight();
            st.windowVisibility = view.getWindowVisibility();
            if (!px.isEmpty()) st.rectPx = px;
        }
    }

    /**
     * Record + queue a widget_error event, de-duplicated per
     * id+stage+message until RemoteViews arrive. Never swallowed:
     * diagnostics() keeps last_error and the stage-tagged ring.
     */
    private static void notifyWidgetError(int id, String stage, String message) {
        String token = sanitize(message).replace(' ', '_');
        if (token.length() > 120) token = token.substring(0, 120);
        WidgetState st = stateFor(id);
        synchronized (WidgetBridge.class) {
            st.lastError = sanitize(message);
            String key = stage + " " + token;
            if (key.equals(st.errorNotified)) return;
            st.errorNotified = key;
        }
        recordDiag(stage, "widget_error id=" + id + " " + sanitize(message));
        LauncherBridge.queueEvent("widget_error " + id + " " + stage + " " + token);
    }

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
    // Encrypted-backup pending state. Passphrases live here only
    // between the shell's call and the picker result/worker
    // finishing, as char[] so they can be wiped; they are never
    // persisted anywhere.
    private static List<String[]> pendingEncryptedExportEntries;
    private static char[] pendingExportPassphrase;
    private static char[] pendingImportPassphrase;

    // Encrypted backup / auto-backup (see BackupCrypto).
    private static final int MAX_ENCRYPTED_FILE_BYTES =
            MAX_ZIP_FILE_BYTES + 4096;
    private static final String AUTO_BACKUP_PREFS = "rustyhome_backup";
    private static final String AUTO_BACKUP_FOLDER_KEY = "auto_folder_uri";
    private static final String AUTO_BACKUP_PREFIX = "rustyhome-auto-backup-";
    private static final String AUTO_BACKUP_SUFFIX = ".rhb";
    private static final int AUTO_BACKUP_KEEP = 5;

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

        /**
         * While the native view is not verified visible with
         * content, it must not swallow touches invisibly: the
         * placeholder under it says tap/long-press for options,
         * so intercept the gesture and open the widget menu
         * instead of delivering a click to a blank/transparent
         * provider layout. Verified widgets get their touches
         * (long-press still reserved for the launcher menu).
         */
        private boolean unverifiedTouchTarget() {
            int id = getAppWidgetId();
            return id >= 0 && desiredVisibleFor(id)
                    && !isVerifiedVisible(id) && id != editorId;
        }

        @Override
        public boolean onInterceptTouchEvent(MotionEvent ev) {
            if (ev.getActionMasked() == MotionEvent.ACTION_DOWN) {
                longPressFired = false;
            }
            detector.onTouchEvent(ev);
            // Once the long-press fired, take over the gesture so the
            // widget does not also receive the release as a click.
            return longPressFired || unverifiedTouchTarget();
        }

        @Override
        public boolean onTouchEvent(MotionEvent ev) {
            detector.onTouchEvent(ev);
            if (unverifiedTouchTarget()) {
                if (ev.getActionMasked() == MotionEvent.ACTION_UP
                        && !longPressFired) {
                    queueLongPress(getAppWidgetId());
                }
                return true;
            }
            return longPressFired || super.onTouchEvent(ev);
        }

        private boolean isCurrentView() {
            int id = getAppWidgetId();
            return id >= 0 && VIEWS.get(id) == this;
        }

        @Override
        protected void onAttachedToWindow() {
            super.onAttachedToWindow();
            if (isCurrentView()) {
                final int id = getAppWidgetId();
                post(new Runnable() {
                    @Override
                    public void run() {
                        if (isCurrentView()) {
                            verifyWidget(id, "attached", true);
                        }
                    }
                });
            }
        }

        @Override
        protected void onDetachedFromWindow() {
            super.onDetachedFromWindow();
            // Removal from the overlay/window unloads immediately
            // (placeholder back), except our own re-parenting,
            // which re-verifies right after re-adding. A replaced
            // old view (recreate) is no longer current and its
            // replacement already reported the unload.
            if (!reparenting && isCurrentView()
                    && desiredVisibleFor(getAppWidgetId())) {
                reportUnloaded(getAppWidgetId(), "view_detached",
                        "detached from window");
            }
        }

        @Override
        protected void onLayout(boolean changed, int left, int top,
                                int right, int bottom) {
            super.onLayout(changed, left, top, right, bottom);
            if (isCurrentView()) {
                verifyWidget(getAppWidgetId(), "layout", true);
            }
        }

        @Override
        protected void onVisibilityChanged(View changedView, int visibility) {
            super.onVisibilityChanged(changedView, visibility);
            if (isCurrentView()) {
                final int id = getAppWidgetId();
                post(new Runnable() {
                    @Override
                    public void run() {
                        if (isCurrentView()) {
                            verifyWidget(id, "visibility changed", true);
                        }
                    }
                });
            }
        }

        @Override
        public void onWindowVisibilityChanged(int visibility) {
            super.onWindowVisibilityChanged(visibility);
            if (isCurrentView()) {
                final int id = getAppWidgetId();
                post(new Runnable() {
                    @Override
                    public void run() {
                        if (isCurrentView()) {
                            verifyWidget(id, "window visibility", true);
                        }
                    }
                });
            }
        }

        @Override
        public void updateAppWidget(RemoteViews views) {
            int id = getAppWidgetId();
            try {
                super.updateAppWidget(views);
            } catch (Exception e) {
                // A throwing RemoteViews apply must not crash the
                // host callback; record it, unload (placeholder
                // back — an error must never keep a widget
                // "loaded"), and let recovery retry.
                recordError("sync", e);
                if (id >= 0) {
                    reportUnloaded(id, "views_apply_failed",
                            "updateAppWidget threw");
                    notifyWidgetError(id, "views_apply_failed",
                            errorString(e));
                    scheduleRecoveryCheck(id, RECOVERY_GRACE_MS);
                }
                return;
            }
            if (id < 0) return;
            WidgetState st = stateFor(id);
            boolean delivered = views != null && getChildCount() > 0;
            synchronized (WidgetBridge.class) {
                // A null RemoteViews (setAppWidget placeholder
                // call) is not delivery. Delivery alone is not
                // visibility either: receivedViews only records
                // that a root arrived; verifiedVisible (set by
                // verifyWidget) is what hides the placeholder.
                st.receivedViews = delivered;
                if (delivered) st.viewsMs = nowMs();
                st.childCount = getChildCount();
                st.visibility = getVisibility();
                if (!delivered) st.verifiedVisible = false;
            }
            snapshotView(id, this);
            recordDiag("sync", (delivered ? "views_received" : "views_empty")
                    + " id=" + id + " children=" + getChildCount());
            if (!delivered) {
                // Empty/null update after a good one: the widget
                // just blanked — placeholder back immediately,
                // recovery replays/nudges/recreates.
                reportUnloaded(id, "views_empty", "empty update");
                scheduleRecoveryCheck(id, RECOVERY_GRACE_MS);
                return;
            }
            // New children may not be measured yet: probe now
            // (verifies immediately if already laid out), again
            // after the layout pass, and let recovery confirm.
            verifyWidget(id, "views received", false);
            final int viewId = id;
            post(new Runnable() {
                @Override
                public void run() {
                    if (isCurrentView()) {
                        verifyWidget(viewId, "views laid out", true);
                    }
                }
            });
            scheduleRecoveryCheck(id, RECOVERY_GRACE_MS);
        }
    }


    // ---- verified-visible probe (fix09 never-disappear rule) -------------
    // Mirrors rustyhome-core widget_visibility::assess_probe. The
    // 0.8.0 bug: widget_views fired on any childCount > 0, before
    // attach/layout and without checking the child showed anything,
    // and loaded/received state then latched forever — a blank,
    // transparent, empty or detached native view hid the shell
    // placeholder and disabled recovery, so the widget disappeared.
    // Now widget_views fires only for a verified-visible view, and
    // every fall out of that state fires widget_unloaded so the
    // placeholder (and its menu) comes back.

    /** True while attach/sync/recreate re-parents views on purpose. */
    private static boolean reparenting;

    private static boolean drawableShowsContent(Drawable d) {
        if (d == null) return false;
        if (d instanceof ColorDrawable) {
            return ((ColorDrawable) d).getAlpha() > 0;
        }
        if (d instanceof GradientDrawable) {
            try {
                android.content.res.ColorStateList color =
                        ((GradientDrawable) d).getColor();
                if (color != null) return Color.alpha(color.getDefaultColor()) > 0;
            } catch (Exception ignored) {
                // Fall through to the generic alpha check.
            }
            return d.getAlpha() != 0;
        }
        if (d instanceof LayerDrawable) {
            LayerDrawable layers = (LayerDrawable) d;
            for (int i = 0; i < layers.getNumberOfLayers(); i++) {
                if (drawableShowsContent(layers.getDrawable(i))) return true;
            }
            return false;
        }
        if (d instanceof DrawableContainer) {
            return drawableShowsContent(((DrawableContainer) d).getCurrent());
        }
        // Unknown drawable: alpha -1 means "not supported", which
        // for an inflated RemoteViews background/image is content.
        return d.getAlpha() != 0;
    }

    private static boolean viewShowsContent(View v) {
        if (v instanceof TextView) {
            CharSequence text = ((TextView) v).getText();
            if (text != null && text.toString().trim().length() > 0) return true;
        }
        if (v instanceof ImageView
                && drawableShowsContent(((ImageView) v).getDrawable())) {
            return true;
        }
        if (v instanceof ProgressBar) return true;
        // AnalogClock draws itself: no text/image/background to see.
        if ("android.widget.AnalogClock".equals(v.getClass().getName())) {
            return true;
        }
        if (drawableShowsContent(v.getBackground())) return true;
        if (Build.VERSION.SDK_INT >= 23
                && drawableShowsContent(v.getForeground())) return true;
        return false;
    }

    /**
     * Count descendants that visibly show something. The host view
     * itself is not counted (its background is ours to set); every
     * counted descendant is VISIBLE, alpha-positive and measured
     * above zero, as is every ancestor up to the host.
     */
    private static int countVisibleContent(View v, boolean isHost) {
        if (!isHost && (v.getVisibility() != View.VISIBLE
                || v.getAlpha() <= 0.01f
                || v.getMeasuredWidth() <= 0
                || v.getMeasuredHeight() <= 0)) {
            return 0;
        }
        int count = !isHost && viewShowsContent(v) ? 1 : 0;
        if (v instanceof ViewGroup) {
            ViewGroup group = (ViewGroup) v;
            for (int i = 0; i < group.getChildCount(); i++) {
                count += countVisibleContent(group.getChildAt(i), false);
            }
        }
        return count;
    }

    /**
     * Probe one host view; returns the stage token. Only
     * "views_verified_visible" may hide the placeholder, and
     * "hidden_by_shell" (sync spec wants it off screen) is not a
     * failure. UI thread.
     */
    private static String probeStage(int id, AppWidgetHostView view,
                                     boolean desiredVisible) {
        WidgetState st = stateFor(id);
        int content = view != null ? countVisibleContent(view, true) : 0;
        synchronized (WidgetBridge.class) {
            st.desiredVisible = desiredVisible;
            st.visibleContentCount = content;
            if (view != null) {
                st.childCount = view.getChildCount();
                st.visibility = view.getVisibility();
                st.measured = view.getMeasuredWidth() + "x"
                        + view.getMeasuredHeight();
                st.attached = view.isAttachedToWindow();
                st.parentIsLayer = view.getParent() == PANELS.get(id);
                st.panelAdded = PANEL_ADDED.contains(id);
                st.windowVisibility = view.getWindowVisibility();
            }
        }
        if (!desiredVisible) return "hidden_by_shell";
        if (view == null || view.getChildCount() <= 0) return "views_empty";
        if (view.getParent() != PANELS.get(id)) return "view_not_in_layer";
        // The panel window IS the drawing surface now: without it
        // the view hierarchy exists but no pixels can appear (the
        // takeSurface bug). Never verify without it.
        if (!PANEL_ADDED.contains(id)) return "panel_not_added";
        if (!view.isAttachedToWindow()) return "view_detached";
        if (view.getVisibility() != View.VISIBLE
                || view.getWindowVisibility() != View.VISIBLE) {
            return "view_invisible";
        }
        if (view.getAlpha() <= 0.01f) return "view_transparent";
        if (view.getMeasuredWidth() <= 0 || view.getMeasuredHeight() <= 0) {
            return "view_unmeasured";
        }
        if (content <= 0) return "views_no_content";
        return "views_verified_visible";
    }

    private static boolean desiredVisibleFor(int id) {
        float[] rect = RECTS.get(id);
        return rect != null && rect[4] != 0f;
    }

    /**
     * Report an unload transition to the shell (placeholder back).
     * De-duplicated per stage; a verified report re-arms it.
     */
    private static void reportUnloaded(int id, String stage, String reason) {
        WidgetState st = stateFor(id);
        synchronized (WidgetBridge.class) {
            st.verifiedVisible = false;
            st.stage = stage;
            if (stage.equals(st.lastReportedStage)) return;
            st.lastReportedStage = stage;
        }
        recordDiag("sync", "widget_unloaded id=" + id + " stage=" + stage
                + " (" + reason + ")");
        LauncherBridge.queueEvent("widget_unloaded " + id + " " + stage);
    }

    /**
     * Probe and report transitions. Verified reports immediately.
     * Failure reports immediately when {@code confirmFailure} (the
     * caller already waited a layout pass / recovery grace) or the
     * stage is definitive (empty, detached, not in its panel,
     * panel window missing, invisible, transparent); a transient
     * (no-content/unmeasured right after an update, before the new
     * children measure) is re-probed shortly and only then
     * reported, so a healthy update does not flicker the
     * placeholder. Returns the stage. UI thread.
     */
    private static String verifyWidget(final int id, String reason,
                                       boolean confirmFailure) {
        AppWidgetHostView view = VIEWS.get(id);
        boolean desired = desiredVisibleFor(id);
        if (desired && view != null && !PANEL_ADDED.contains(id)
                && !ensuringPanel) {
            // Self-heal: a desired-visible widget whose panel window
            // is missing (token was not ready, WM refused, activity
            // recreated) gets its window (re)added before probing,
            // instead of waiting for the next sync that may not come.
            Activity a = lastActivity != null ? lastActivity.get() : null;
            if (a != null) ensurePanel(a, id);
        }
        String stage = probeStage(id, view, desired);
        WidgetState st = stateFor(id);
        if ("views_verified_visible".equals(stage)) {
            boolean report;
            synchronized (WidgetBridge.class) {
                st.verifiedVisible = true;
                st.exhaustedReported = false;
                st.recreated = 0;
                st.receivedViews = true;
                st.stage = stage;
                st.errorNotified = "";
                report = !stage.equals(st.lastReportedStage);
                st.lastReportedStage = stage;
            }
            if (report) {
                recordDiag("sync", "widget_views id=" + id + " verified"
                        + " children=" + view.getChildCount()
                        + " content=" + st.visibleContentCount
                        + " measured=" + st.measured + " (" + reason + ")");
                LauncherBridge.queueEvent("widget_views " + id
                        + " children=" + view.getChildCount()
                        + " content=" + st.visibleContentCount
                        + " measured=" + st.measured);
            }
            return stage;
        }
        synchronized (WidgetBridge.class) {
            st.verifiedVisible = false;
            if (!"hidden_by_shell".equals(stage)) st.stage = stage;
        }
        if ("hidden_by_shell".equals(stage)) {
            // Intentional hiding is not a failure and does not
            // unload: the widget is re-probed when shown again,
            // and that probe reports any failure then. Re-arm the
            // transition dedup so showing re-reports either way.
            synchronized (WidgetBridge.class) {
                if ("views_verified_visible".equals(st.lastReportedStage)) {
                    st.lastReportedStage = stage;
                }
            }
            return stage;
        }
        boolean definitive = "views_empty".equals(stage)
                || "view_not_in_layer".equals(stage)
                || "panel_not_added".equals(stage)
                || "view_detached".equals(stage)
                || "view_invisible".equals(stage)
                || "view_transparent".equals(stage);
        if (confirmFailure || definitive) {
            reportUnloaded(id, stage, reason);
        } else {
            UI_HANDLER.postDelayed(new Runnable() {
                @Override
                public void run() {
                    if (VIEWS.containsKey(id)) {
                        verifyWidget(id, "confirm after " + reason, true);
                    }
                }
            }, 150);
        }
        return stage;
    }

    private static boolean isVerifiedVisible(int id) {
        synchronized (WidgetBridge.class) {
            WidgetState st = STATES.get(id);
            return st != null && st.verifiedVisible;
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
     * Start receiving widget updates, once. Listening then runs for
     * the process lifetime (see class doc): never stopped on pause.
     * Idempotent; failures are recorded for diagnostics().
     */
    private static void ensureListening(Activity activity) {
        AppWidgetHost h = ensureHost(activity);
        synchronized (WidgetBridge.class) {
            if (listening) return;
        }
        try {
            h.startListening();
            synchronized (WidgetBridge.class) {
                listening = true;
                listeningSinceMs = nowMs();
                lastListenError = "";
            }
            recordDiag("sync", "startListening ok");
        } catch (Exception e) {
            synchronized (WidgetBridge.class) {
                listening = false;
                lastListenError = errorString(e);
            }
            recordError("sync", e);
        }
    }

    /**
     * Debounced stop/start of listening. startListening makes the
     * service replay its stored RemoteViews for every bound id to
     * the views currently in the host map, which is the reliable way
     * to fill a view created after listening first started (the
     * initial replay found no view and was dropped; the provider
     * may not resend for a long time). Updates arriving during the
     * brief stop are stored by the service and replayed on start.
     */
    private static void scheduleReplay(final Activity activity, final String reason) {
        synchronized (WidgetBridge.class) {
            if (replayScheduled) return;
            replayScheduled = true;
        }
        UI_HANDLER.postDelayed(new Runnable() {
            @Override
            public void run() {
                synchronized (WidgetBridge.class) {
                    replayScheduled = false;
                }
                Activity a = activity;
                if (a == null && lastActivity != null) a = lastActivity.get();
                if (a == null) {
                    recordDiag("sync", "replay skipped: no activity (" + reason + ")");
                    return;
                }
                AppWidgetHost h = ensureHost(a);
                try {
                    h.stopListening();
                } catch (Exception e) {
                    recordError("sync", e);
                }
                synchronized (WidgetBridge.class) {
                    listening = false;
                }
                ensureListening(a);
                recordDiag("sync", "replay restart (" + reason + ")");
            }
        }, REPLAY_DELAY_MS);
    }

    /** Ask the provider to send fresh RemoteViews for one id. UI thread. */
    private static void nudgeProvider(Activity activity, int id,
                                      AppWidgetProviderInfo info) {
        if (info == null || info.provider == null) return;
        try {
            Intent intent = new Intent(AppWidgetManager.ACTION_APPWIDGET_UPDATE);
            intent.setComponent(info.provider);
            intent.putExtra(AppWidgetManager.EXTRA_APPWIDGET_IDS, new int[]{id});
            intent.addFlags(Intent.FLAG_INCLUDE_STOPPED_PACKAGES);
            // Same-profile providers receive this; a cross-profile
            // provider may not (no INTERACT_ACROSS_USERS, by design),
            // in which case the listening replay is what fills it.
            activity.sendBroadcast(intent);
            recordDiag("sync", "nudge id=" + id + " provider="
                    + info.provider.flattenToShortString());
        } catch (Exception e) {
            WidgetState st = stateFor(id);
            synchronized (WidgetBridge.class) {
                st.lastError = errorString(e);
            }
            recordError("sync", e);
        }
    }

    // ---- panel windows ---------------------------------------------------
    // Each widget (and the editor) is the root of an attached
    // sub-window above the activity window. See the class doc for
    // why nothing inside the activity window can ever draw.

    /** Container for one widget's panel window, created on demand. UI thread. */
    private static FrameLayout containerFor(Activity activity, int id) {
        FrameLayout container = PANELS.get(id);
        if (container == null) {
            container = new FrameLayout(activity);
            container.setTag(LAYER_TAG);
            container.setClickable(false);
            container.setFocusable(false);
            container.setFocusableInTouchMode(false);
            container.setClipChildren(false);
            container.setClipToPadding(false);
            PANELS.put(id, container);
        }
        return container;
    }

    /**
     * Sub-window params for a panel at a dp rect. Coordinates are
     * relative to the attached (activity) window for sub-windows;
     * FLAG_LAYOUT_IN_SCREEN + NO_LIMITS plus the decor's on-screen
     * offset make the dp rect land exactly where GPUI drew the
     * placeholder, including under the status bar / cutout.
     * NOT_FOCUSABLE keeps IME/back with the activity;
     * NOT_TOUCH_MODAL lets touches outside the rect reach GPUI.
     */
    private static WindowManager.LayoutParams panelParams(
            Activity activity, int type, float xDp, float yDp,
            float wDp, float hDp) {
        float density = activity.getResources().getDisplayMetrics().density;
        int[] loc = new int[2];
        View decor = activity.getWindow() != null
                ? activity.getWindow().getDecorView() : null;
        if (decor != null) decor.getLocationOnScreen(loc);
        WindowManager.LayoutParams params = new WindowManager.LayoutParams(
                Math.max(1, Math.round(wDp * density)),
                Math.max(1, Math.round(hDp * density)),
                type,
                WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE
                        | WindowManager.LayoutParams.FLAG_NOT_TOUCH_MODAL
                        | WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN
                        | WindowManager.LayoutParams.FLAG_LAYOUT_NO_LIMITS
                        | WindowManager.LayoutParams.FLAG_HARDWARE_ACCELERATED,
                PixelFormat.TRANSLUCENT);
        params.gravity = Gravity.TOP | Gravity.START;
        params.x = loc[0] + Math.round(xDp * density);
        params.y = loc[1] + Math.round(yDp * density);
        params.token = decor != null ? decor.getWindowToken() : null;
        params.setTitle("rustyhome widget panel");
        if (Build.VERSION.SDK_INT >= 28) {
            params.layoutInDisplayCutoutMode =
                    WindowManager.LayoutParams
                            .LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS;
        }
        return params;
    }

    private static void recordPanelError(String what, Exception e) {
        synchronized (WidgetBridge.class) {
            panelErrorSnapshot = what + ": " + errorString(e);
        }
        recordError("panel", e);
    }

    /**
     * Add or move one widget's panel window to a dp rect. Returns
     * false (and records why) when the activity window token is not
     * ready yet or the WindowManager refuses; the caller/probe then
     * reports stage panel_not_added and a later sync/resume/verify
     * retries. UI thread.
     */
    private static boolean ensurePanelGeometry(Activity activity, int id,
                                               float xDp, float yDp,
                                               float wDp, float hDp) {
        AppWidgetHostView view = VIEWS.get(id);
        if (view == null || ensuringPanel) return PANEL_ADDED.contains(id);
        ensuringPanel = true;
        try {
            FrameLayout container = containerFor(activity, id);
            if (view.getParent() != container) {
                reparenting = true;
                try {
                    if (view.getParent() instanceof ViewGroup) {
                        ((ViewGroup) view.getParent()).removeView(view);
                    }
                    view.setLayoutParams(new FrameLayout.LayoutParams(
                            FrameLayout.LayoutParams.MATCH_PARENT,
                            FrameLayout.LayoutParams.MATCH_PARENT));
                    container.addView(view);
                } finally {
                    reparenting = false;
                }
            }
            container.setVisibility(View.VISIBLE);
            container.setAlpha(1f);
            WindowManager.LayoutParams params = panelParams(activity,
                    WindowManager.LayoutParams.TYPE_APPLICATION_PANEL,
                    xDp, yDp, wDp, hDp);
            if (params.token == null) {
                // Decor not attached yet (onCreate): retry once the
                // activity window exists. Until then the placeholder
                // (GPUI-drawn) stays up with stage panel_not_added.
                recordDiag("panel", "panel deferred id=" + id
                        + ": no window token yet");
                final Activity a = activity;
                View decor = activity.getWindow().getDecorView();
                if (decor != null) {
                    decor.post(new Runnable() {
                        @Override
                        public void run() {
                            ensurePanel(a, id);
                            if (VIEWS.containsKey(id)) {
                                verifyWidget(id, "panel token ready", false);
                            }
                        }
                    });
                }
                snapshotPanels();
                return false;
            }
            WindowManager wm = activity.getWindowManager();
            panelWindowManager = wm;
            try {
                if (PANEL_ADDED.contains(id)) {
                    wm.updateViewLayout(container, params);
                } else {
                    wm.addView(container, params);
                    PANEL_ADDED.add(id);
                    recordDiag("panel", "panel added id=" + id + " rect_px="
                            + params.x + "," + params.y + ","
                            + params.width + "," + params.height);
                }
            } catch (Exception e) {
                // BadToken (activity finishing/recreating) or a stale
                // added-state: drop the added mark so the next
                // sync/resume/verify re-adds cleanly.
                PANEL_ADDED.remove(id);
                recordPanelError("panel add/update id=" + id, e);
                snapshotPanels();
                return false;
            }
            PANEL_PARAMS.put(id, params);
            snapshotPanels();
            return true;
        } finally {
            ensuringPanel = false;
        }
    }

    /** Ensure one widget's panel matches its last synced rect. UI thread. */
    private static boolean ensurePanel(Activity activity, int id) {
        float[] rect = RECTS.get(id);
        if (rect == null || rect[4] == 0f || !VIEWS.containsKey(id)) {
            removePanel(id);
            return false;
        }
        return ensurePanelGeometry(activity, id,
                rect[0], rect[1], rect[2], rect[3]);
    }

    /** Remove one widget's panel window (view/container are kept). UI thread. */
    private static void removePanel(int id) {
        if (!PANEL_ADDED.remove(id)) return;
        FrameLayout container = PANELS.get(id);
        if (container != null && panelWindowManager != null) {
            try {
                panelWindowManager.removeViewImmediate(container);
            } catch (Exception e) {
                recordPanelError("panel remove id=" + id, e);
            }
        }
        snapshotPanels();
    }

    /** Remove every panel window (activity change / destroy). UI thread. */
    private static void removeAllPanels() {
        for (Integer id : new ArrayList<>(PANEL_ADDED)) {
            removePanel(id);
        }
        removeEditorPanel();
        snapshotPanels();
    }

    /** Add/move every desired-visible widget panel + the editor. UI thread. */
    private static void ensureAllPanels(Activity activity) {
        for (Integer id : new ArrayList<>(VIEWS.keySet())) {
            ensurePanel(activity, id);
        }
        if (editor != null) layoutEditor(activity);
        snapshotPanels();
    }

    /** Editor chrome panel (one sub-window type above widget panels). */
    private static boolean ensureEditorPanel(Activity activity,
                                             float xDp, float yDp,
                                             float wDp, float hDp) {
        if (editor == null) return false;
        WindowManager.LayoutParams params = panelParams(activity,
                WindowManager.LayoutParams.TYPE_APPLICATION_ATTACHED_DIALOG,
                xDp, yDp, wDp, hDp);
        if (params.token == null) {
            recordDiag("panel", "editor panel deferred: no window token");
            return false;
        }
        WindowManager wm = activity.getWindowManager();
        panelWindowManager = wm;
        try {
            if (editorPanelAdded) {
                wm.updateViewLayout(editor, params);
            } else {
                wm.addView(editor, params);
                editorPanelAdded = true;
                recordDiag("panel", "editor panel added");
            }
        } catch (Exception e) {
            editorPanelAdded = false;
            recordPanelError("editor panel add/update", e);
            snapshotPanels();
            return false;
        }
        editorPanelParams = params;
        snapshotPanels();
        return true;
    }

    private static void removeEditorPanel() {
        if (!editorPanelAdded) return;
        editorPanelAdded = false;
        if (editor != null && panelWindowManager != null) {
            try {
                panelWindowManager.removeViewImmediate(editor);
            } catch (Exception e) {
                recordPanelError("editor panel remove", e);
            }
        }
        snapshotPanels();
    }

    /**
     * MainActivity.onDestroy hook: panel windows must not outlive
     * the activity window they are attached to (leaked-window
     * crash). Host views/containers survive for a recreated
     * activity, which re-adds the panels in attach().
     */
    public static void detach(Activity activity) {
        removeAllPanels();
        if (panelActivity != null && panelActivity.get() == activity) {
            panelActivity = null;
        }
        recordDiag("panel", "detach: all panels removed");
    }

    /**
     * Create the host and (re)attach widget panel windows to this
     * activity. Call from MainActivity.onCreate/onResume. Safe after
     * activity recreation: panels added through the old activity are
     * removed first, host views are re-parented into their
     * containers, and desired-visible widgets get fresh panel
     * windows on the new token. Listening starts here (not on
     * resume) so the provider's first update is never missed.
     */
    public static void attach(Activity activity) {
        prewarmProviders(activity);
        ensureHost(activity);
        ensureListening(activity);
        lastActivity = new WeakReference<>(activity);
        Activity previous = panelActivity != null ? panelActivity.get() : null;
        if (previous != activity) {
            if (!PANEL_ADDED.isEmpty() || editorPanelAdded) {
                recordDiag("panel", "attach: activity changed, removing "
                        + PANEL_ADDED.size() + " panel(s)");
                removeAllPanels();
            }
            // Containers (and editor chrome) capture the old
            // Activity as their Context; drop them so they are
            // recreated against the new activity. Host views are
            // re-parented below.
            PANELS.clear();
            PANEL_PARAMS.clear();
            if (editor != null) hideEditorOnUi();
            panelActivity = new WeakReference<>(activity);
        }
        // Re-parent surviving host views into their panel containers.
        // Alpha is restored; visibility follows the last sync rect
        // (desiredVisible), not whatever a previous incarnation left.
        reparenting = true;
        try {
            for (Map.Entry<Integer, AppWidgetHostView> e : VIEWS.entrySet()) {
                AppWidgetHostView view = e.getValue();
                FrameLayout container = containerFor(activity, e.getKey());
                if (view.getParent() != container) {
                    if (view.getParent() instanceof ViewGroup) {
                        ((ViewGroup) view.getParent()).removeView(view);
                    }
                    view.setLayoutParams(new FrameLayout.LayoutParams(
                            FrameLayout.LayoutParams.MATCH_PARENT,
                            FrameLayout.LayoutParams.MATCH_PARENT));
                    container.addView(view);
                }
                view.setVisibility(desiredVisibleFor(e.getKey())
                        ? View.VISIBLE : View.GONE);
                view.setAlpha(1f);
            }
        } finally {
            reparenting = false;
        }
        ensureAllPanels(activity);
        // Re-parented views are unverified until probed with their
        // panel window in place: replay stored views and re-check
        // any wanted on screen but not verified visible with content.
        boolean anyAwaiting = false;
        for (Integer id : new ArrayList<>(VIEWS.keySet())) {
            String stage = verifyWidget(id, "attach", false);
            if (!"views_verified_visible".equals(stage)
                    && !"hidden_by_shell".equals(stage)) {
                anyAwaiting = true;
            }
        }
        if (anyAwaiting) {
            scheduleReplay(activity, "attach awaiting");
            for (Integer id : new ArrayList<>(VIEWS.keySet())) {
                scheduleRecoveryCheck(id, RECOVERY_GRACE_MS);
            }
        }
        snapshotPanels();
        recordDiag("panel", "attach panels=" + PANELS.size()
                + " added=" + PANEL_ADDED.size()
                + " awaiting=" + anyAwaiting);
    }

    /**
     * MainActivity.onResume hook. Re-asserts the panel windows
     * (token/activity may have changed) and, for widgets still
     * awaiting RemoteViews, replays stored views + re-checks.
     * Listening is already running; it is never stopped on pause.
     */
    public static void onResume(Activity activity) {
        lastActivity = new WeakReference<>(activity);
        attach(activity);
        ensureListening(activity);
        ensureAllPanels(activity);
        boolean anyAwaiting = false;
        for (Integer id : new ArrayList<>(VIEWS.keySet())) {
            String stage = verifyWidget(id, "resume", false);
            if (!"views_verified_visible".equals(stage)
                    && !"hidden_by_shell".equals(stage)) {
                anyAwaiting = true;
            }
        }
        if (anyAwaiting) {
            scheduleReplay(activity, "resume awaiting");
            for (Integer id : new ArrayList<>(VIEWS.keySet())) {
                scheduleRecoveryCheck(id, 1500);
            }
        }
        recordDiag("sync", "resume awaiting=" + anyAwaiting);
    }

    /**
     * MainActivity.onPause hook. Deliberately does NOT stop
     * listening: the bind-consent and configure activities pause us
     * exactly while the provider sends its first RemoteViews, and
     * dropping that update leaves a blank widget until the
     * provider's next periodic update (Launcher3 keeps listening
     * for the process lifetime for the same reason).
     */
    public static void onPause(Activity activity) {
        // Panels are attached sub-windows: WindowManager hides them
        // with the activity window when another app comes forward,
        // and they stay below bind-consent/configure activities.
        // Removing them here would only add flicker + re-add races
        // on resume. Listening likewise stays on (see above).
        recordDiag("sync", "pause (listening + panels kept)");
    }

    // ---- diagnostics copy/share (user-initiated, local only) -------------

    /**
     * Copy diagnostics text to the clipboard. Only ever called from
     * the Settings "Copy diagnostics" button; nothing is sent
     * anywhere. Returns "ok" / "error:...".
     */
    public static String copyDiagnostics(Activity activity, String text) {
        try {
            ClipboardManager clipboard = (ClipboardManager)
                    activity.getSystemService(Context.CLIPBOARD_SERVICE);
            if (clipboard == null) return "error: no clipboard service";
            clipboard.setPrimaryClip(
                    ClipData.newPlainText("rustyhome diagnostics", text));
            return "ok";
        } catch (Exception e) {
            return errorString(e);
        }
    }

    /**
     * Share diagnostics text via the system chooser (ACTION_SEND).
     * Only ever called from the Settings "Share diagnostics" button;
     * the user picks the destination, rustyhome itself has no
     * network. Returns "ok" / "error:...".
     */
    public static String shareDiagnostics(Activity activity, String text) {
        try {
            Intent send = new Intent(Intent.ACTION_SEND);
            send.setType("text/plain");
            send.putExtra(Intent.EXTRA_SUBJECT, "rustyhome diagnostics");
            send.putExtra(Intent.EXTRA_TEXT, text);
            activity.startActivity(
                    Intent.createChooser(send, "Share rustyhome diagnostics"));
            return "ok";
        } catch (Exception e) {
            return errorString(e);
        }
    }

    // ---- blank-widget recovery + diagnostics ------------------------------

    private static void scheduleRecoveryCheck(final int id, long delayMs) {
        UI_HANDLER.postDelayed(new Runnable() {
            @Override
            public void run() {
                checkWidgetViews(id);
            }
        }, delayMs);
    }

    /**
     * UI thread. A view that has received no RemoteViews after the
     * grace period is recreated (host.createView again) and the
     * provider nudged, at most every RECOVERY_INTERVAL_MS and
     * RECOVERY_MAX_RECREATES times per placement; a listening replay
     * follows each recreate. Also invoked from syncWidgets.
     */
    private static void checkWidgetViews(int id) {
        AppWidgetHostView view = VIEWS.get(id);
        if (view == null) {
            // Wanted on screen but no native view at all: unload
            // (placeholder back) and ask sync to recreate it.
            if (desiredVisibleFor(id)) {
                reportUnloaded(id, "view_missing", "recovery check");
                Activity a = lastActivity != null ? lastActivity.get() : null;
                if (a != null) scheduleSyncRetry(a);
            }
            return;
        }
        snapshotView(id, view);
        // The only early-outs are verified-visible and intentional
        // hiding. receivedViews/childCount alone never stop
        // recovery again (that latch was the disappearance).
        String stage = verifyWidget(id, "recovery check", true);
        if ("views_verified_visible".equals(stage)
                || "hidden_by_shell".equals(stage)) {
            return;
        }
        WidgetState st = stateFor(id);
        long now = nowMs();
        synchronized (WidgetBridge.class) {
            // Grace from view creation (or last delivery, if the
            // provider just sent a root that has not laid out).
            long since = Math.max(st.createdMs, st.viewsMs);
            if (since > 0 && now - since < RECOVERY_GRACE_MS
                    && st.recreated == 0) {
                scheduleRecoveryCheck(id, RECOVERY_GRACE_MS - (now - since));
                return;
            }
            if (st.recreated >= RECOVERY_MAX_RECREATES) {
                if (!st.exhaustedReported) {
                    st.exhaustedReported = true;
                    st.stage = "awaiting_views_exhausted";
                    recordDiag("create", "awaiting_views_exhausted id=" + id
                            + " last_stage=" + stage);
                    notifyWidgetError(id, "awaiting_views_exhausted",
                            "not visible (" + stage + ") after "
                                    + st.recreated + " recreates");
                    // Non-terminal: one slow retry cycle a minute
                    // later (provider may wake up / be updated).
                    // The placeholder stays up throughout.
                    UI_HANDLER.postDelayed(new Runnable() {
                        @Override
                        public void run() {
                            WidgetState s2 = stateFor(id);
                            synchronized (WidgetBridge.class) {
                                if (!s2.verifiedVisible) {
                                    s2.recreated = 0;
                                    s2.createdMs = 0;
                                    s2.viewsMs = 0;
                                    s2.lastRecoveryMs = 0;
                                    s2.exhaustedReported = false;
                                    s2.errorNotified = "";
                                }
                            }
                            checkWidgetViews(id);
                        }
                    }, 60000);
                }
                return;
            }
            if (now - st.lastRecoveryMs < RECOVERY_INTERVAL_MS
                    && st.lastRecoveryMs != 0) {
                scheduleRecoveryCheck(id,
                        RECOVERY_INTERVAL_MS - (now - st.lastRecoveryMs));
                return;
            }
        }
        if (id == editorId) {
            // Never swap the view out from under the editor/drag.
            scheduleRecoveryCheck(id, RECOVERY_INTERVAL_MS);
            return;
        }
        Activity activity = lastActivity != null ? lastActivity.get() : null;
        if (activity == null) {
            recordDiag("create", "recovery skipped id=" + id + ": no activity");
            scheduleRecoveryCheck(id, RECOVERY_INTERVAL_MS);
            return;
        }
        // Before recreating, try the cheap fills once per interval:
        // replay stored RemoteViews + nudge. Recreate is what
        // follows if the next check still fails; to keep the old
        // bounded cadence, recreate directly when a replay/nudge
        // already happened for this blank spell (lastRecoveryMs).
        recreateView(activity, id);
        scheduleRecoveryCheck(id, RECOVERY_INTERVAL_MS);
    }

    /** Replace a blank host view with a fresh one at the same rect. UI thread. */
    private static void recreateView(Activity activity, int id) {
        float[] rect = RECTS.get(id);
        AppWidgetHostView old = VIEWS.get(id);
        if (rect == null || old == null) return;
        AppWidgetManager manager = AppWidgetManager.getInstance(activity);
        AppWidgetProviderInfo info = null;
        try {
            info = manager != null ? manager.getAppWidgetInfo(id) : null;
        } catch (Exception e) {
            recordError("create", e);
        }
        WidgetState st = stateFor(id);
        if (info == null) {
            synchronized (WidgetBridge.class) {
                st.stage = "info_missing";
                st.lastRecoveryMs = nowMs();
            }
            reportUnloaded(id, "info_missing", "recreate");
            notifyWidgetError(id, "info_missing",
                    "getAppWidgetInfo null on recreate");
            if (GONE_NOTIFIED.add(id)) {
                LauncherBridge.queueEvent("widget_gone " + id);
            }
            return;
        }
        AppWidgetHostView view;
        try {
            view = ensureHost(activity).createView(activity, id, info);
        } catch (Exception e) {
            synchronized (WidgetBridge.class) {
                st.lastRecoveryMs = nowMs();
            }
            reportUnloaded(id, "recreate_failed", "recreate");
            notifyWidgetError(id, "recreate_failed", errorString(e));
            return;
        }
        final int viewId = id;
        view.setOnLongClickListener(new View.OnLongClickListener() {
            @Override
            public boolean onLongClick(View v) {
                queueLongPress(viewId);
                return true;
            }
        });
        view.setVisibility(rect[4] == 0f ? View.GONE : View.VISIBLE);
        view.setAlpha(1f);
        // The replacement is unverified until probed: unload first
        // so the placeholder covers the gap, whatever the old view
        // had reported.
        synchronized (WidgetBridge.class) {
            st.lastReportedStage = "";
        }
        reportUnloaded(id, "awaiting_views", "view recreated");
        // Swap inside the same panel container/window: the panel
        // stays added, only the host view changes.
        reparenting = true;
        try {
            VIEWS.put(id, view);
            if (old.getParent() instanceof ViewGroup) {
                ((ViewGroup) old.getParent()).removeView(old);
            }
        } finally {
            reparenting = false;
        }
        positionView(activity, id, view, rect[0], rect[1], rect[2],
                rect[3], rect[4] != 0f);
        LAST_SIZES.remove(id);
        synchronized (WidgetBridge.class) {
            st.recreated++;
            st.createdMs = nowMs();
            st.lastRecoveryMs = nowMs();
            st.receivedViews = view.getChildCount() > 0;
            st.verifiedVisible = false;
            st.viewsMs = 0;
            st.stage = "awaiting_views";
            st.childCount = view.getChildCount();
            st.visibility = view.getVisibility();
            st.provider = info.provider != null
                    ? info.provider.flattenToShortString() : "";
        }
        recordDiag("create", "recreated id=" + id + " attempt=" + st.recreated);
        snapshotView(id, view);
        ensurePanel(activity, id);
        reportSize(id, view, Math.round(rect[2]), Math.round(rect[3]));
        rewriteOptions(activity, id);
        scheduleReplay(activity, "recreate id=" + id);
        nudgeProvider(activity, id, info);
        verifyWidget(id, "recreated", false);
    }

    /**
     * Force an options rewrite for one id (system-delivered
     * onAppWidgetOptionsChanged, unlike the nudge broadcast which
     * an exported=false provider receiver silently drops). UI thread.
     */
    private static void rewriteOptions(Activity activity, int id) {
        float[] rect = RECTS.get(id);
        if (rect == null) return;
        try {
            AppWidgetManager manager = AppWidgetManager.getInstance(activity);
            if (manager == null) return;
            Bundle options = new Bundle();
            int w = Math.max(1, Math.round(rect[2]));
            int h = Math.max(1, Math.round(rect[3]));
            options.putInt(AppWidgetManager.OPTION_APPWIDGET_MIN_WIDTH, w);
            options.putInt(AppWidgetManager.OPTION_APPWIDGET_MAX_WIDTH, w);
            options.putInt(AppWidgetManager.OPTION_APPWIDGET_MIN_HEIGHT, h);
            options.putInt(AppWidgetManager.OPTION_APPWIDGET_MAX_HEIGHT, h);
            options.putInt(AppWidgetManager.OPTION_APPWIDGET_HOST_CATEGORY,
                    AppWidgetProviderInfo.WIDGET_CATEGORY_HOME_SCREEN);
            manager.updateAppWidgetOptions(id, options);
            recordDiag("sync", "options rewritten id=" + id + " " + w + "x" + h);
        } catch (Exception e) {
            recordError("sync", e);
        }
    }

    /**
     * User-initiated refresh (widget menu): reset recovery
     * counters, replay stored views, rewrite options, nudge.
     * Safe from any thread.
     */
    public static String refreshWidget(final Activity activity, final int id) {
        activity.runOnUiThread(new Runnable() {
            @Override
            public void run() {
                WidgetState st = stateFor(id);
                synchronized (WidgetBridge.class) {
                    st.recreated = 0;
                    st.createdMs = 0;
                    st.viewsMs = 0;
                    st.lastRecoveryMs = 0;
                    st.errorNotified = "";
                    st.verifiedVisible = false;
                    st.lastReportedStage = "";
                    st.stage = "awaiting_views";
                }
                // Refresh invalidates verified state: placeholder
                // back until the refreshed view verifies again.
                reportUnloaded(id, "awaiting_views", "refresh requested");
                recordDiag("sync", "refresh requested id=" + id);
                rewriteOptions(activity, id);
                scheduleReplay(activity, "refresh id=" + id);
                AppWidgetManager manager = AppWidgetManager.getInstance(activity);
                AppWidgetProviderInfo info = null;
                try {
                    info = manager != null ? manager.getAppWidgetInfo(id) : null;
                } catch (Exception e) {
                    recordError("sync", e);
                }
                nudgeProvider(activity, id, info);
                scheduleRecoveryCheck(id, RECOVERY_GRACE_MS);
            }
        });
        return "ok";
    }

    /**
     * Multi-line widget diagnostics for the shell's diagnostics
     * surface. Snapshot-based (see STATES note), safe from any
     * thread. Format:
     * <pre>
     * widget_diagnostics v2
     * device=.. sdk=.. release=..
     * listening=1 listening_age_ms=.. last_listen_error=..
     * host_id=1024 panels=.. panels_added=.. panel_token=0/1
     *   decor_offset=x,y editor_panel_added=0/1 panel_error=..
     * sync_count=.. last_sync_age_ms=.. last_spec_ids=1,2,3
     * pending_bind_id=.. pending_stage=.. pending_provider=..
     * widgets=N
     * widget id=.. stage=.. provider=.. spec_received=0/1
     *   last_spec_age_ms=.. received=0/1 child_count=..
     *   visibility=.. attached=0/1 parent_is_panel=0/1 panel_added=0/1
     *   panel_rect_px=x,y,w,h provider_info=min=.. max=.. ..
     *   rect=x,y,w,h,visible rect_px=x,y,w,h recreated=.. age_ms=..
     *   views_age_ms=.. last_error=..
     * errors:
     * &lt;elapsedMs&gt; [stage] message   (ring, oldest first)
     * </pre>
     * Stages: info_missing / awaiting_views /
     * views_verified_visible / views_empty / views_no_content /
     * view_not_in_layer / panel_not_added / view_detached /
     * view_invisible /
     * view_transparent / view_unmeasured / view_missing /
     * hidden_by_shell / awaiting_views_exhausted per widget;
     * picker/bind/consent/configure/ready/cancelled for the pending
     * bind flow.
     */
    public static String diagnostics() {
        long now = nowMs();
        StringBuilder sb = new StringBuilder();
        synchronized (WidgetBridge.class) {
            sb.append("widget_diagnostics v2\n");
            sb.append("device=").append(sanitize(Build.MANUFACTURER))
                    .append(' ').append(sanitize(Build.MODEL))
                    .append(" sdk=").append(Build.VERSION.SDK_INT)
                    .append(" release=")
                    .append(sanitize(Build.VERSION.RELEASE))
                    .append('\n');
            sb.append("listening=").append(listening ? 1 : 0)
                    .append(" listening_age_ms=")
                    .append(listening ? now - listeningSinceMs : -1)
                    .append(" last_listen_error=").append(lastListenError)
                    .append('\n');
            sb.append("host_id=").append(HOST_ID)
                    .append(" panels=").append(panelsSnapshot)
                    .append(" panels_added=").append(panelsAddedSnapshot)
                    .append(" panel_token=").append(panelTokenSnapshot ? 1 : 0)
                    .append(" decor_offset=").append(decorOffsetSnapshot)
                    .append(" editor_panel_added=")
                    .append(editorPanelAddedSnapshot ? 1 : 0)
                    .append(" panel_error=").append(panelErrorSnapshot)
                    .append('\n');
            sb.append("sync_count=").append(syncCount)
                    .append(" last_sync_age_ms=")
                    .append(lastSyncMs > 0 ? now - lastSyncMs : -1)
                    .append(" last_spec_ids=").append(lastSpecIds)
                    .append('\n');
            sb.append("host_bound_ids=").append(hostBoundIdsSnapshot).append('\n');
            sb.append("pending_bind_id=").append(pendingBindId)
                    .append(" pending_stage=").append(pendingStage)
                    .append(" pending_provider=")
                    .append(pendingProviderKey != null ? pendingProviderKey : "")
                    .append('\n');
            List<Integer> ids = new ArrayList<>(STATES.keySet());
            Collections.sort(ids);
            sb.append("widgets=").append(ids.size()).append('\n');
            for (Integer id : ids) {
                WidgetState st = STATES.get(id);
                sb.append("widget id=").append(id)
                        .append(" stage=").append(st.stage)
                        .append(" provider=").append(st.provider)
                        .append(" spec_received=").append(st.specReceived ? 1 : 0)
                        .append(" last_spec_age_ms=")
                        .append(st.lastSpecMs > 0 ? now - st.lastSpecMs : -1)
                        .append(" received=").append(st.receivedViews ? 1 : 0)
                        .append(" verified=").append(st.verifiedVisible ? 1 : 0)
                        .append(" desired_visible=")
                        .append(st.desiredVisible ? 1 : 0)
                        .append(" content_count=")
                        .append(st.visibleContentCount)
                        .append(" last_reported=").append(st.lastReportedStage)
                        .append(" child_count=").append(st.childCount)
                        .append(" visibility=").append(st.visibility)
                        .append(" attached=").append(st.attached ? 1 : 0)
                        .append(" parent_is_panel=")
                        .append(st.parentIsLayer ? 1 : 0)
                        .append(" panel_added=").append(st.panelAdded ? 1 : 0)
                        .append(" panel_rect_px=").append(st.panelRectPx)
                        .append(" provider_info=").append(st.providerInfo)
                        .append(" rect=").append(st.rect)
                        .append(" rect_px=").append(st.rectPx)
                        .append(" bound=").append(st.bound)
                        .append(" expected=").append(st.expectedProvider)
                        .append(" measured=").append(st.measured)
                        .append(" window_visibility=").append(st.windowVisibility)
                        .append(" recreated=").append(st.recreated)
                        .append(" age_ms=").append(now - st.createdMs)
                        .append(" views_age_ms=")
                        .append(st.viewsMs > 0 ? now - st.viewsMs : -1)
                        .append(" last_error=").append(st.lastError)
                        .append('\n');
            }
            sb.append("errors:\n");
            for (String line : DIAG_ERRORS) {
                sb.append(line).append('\n');
            }
        }
        return sb.toString();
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
            if (drawable instanceof AdaptiveIconDrawable) {
                // Adaptive layers live in a 108dp viewport whose
                // center 72dp is visible; expand bounds by 1.5x
                // (as LauncherBridge.drawLayer) or the preview
                // shows the icon shrunken inside its padding.
                AdaptiveIconDrawable adaptive = (AdaptiveIconDrawable) drawable;
                int insetX = Math.round(w * 0.25f);
                int insetY = Math.round(h * 0.25f);
                Drawable bg = adaptive.getBackground();
                if (bg != null) {
                    Drawable d = bg.mutate();
                    d.setBounds(-insetX, -insetY, w + insetX, h + insetY);
                    d.draw(canvas);
                }
                Drawable fg = adaptive.getForeground();
                if (fg != null) {
                    Drawable d = fg.mutate();
                    d.setBounds(-insetX, -insetY, w + insetX, h + insetY);
                    d.draw(canvas);
                }
            } else {
                Drawable d = drawable.mutate();
                d.setBounds(0, 0, w, h);
                d.draw(canvas);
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

    private static String previewBase64(Activity activity, AppWidgetProviderInfo info) {
        // Icon only: preview images are the expensive part
        // (cross-package drawable load + render + PNG encode
        // per provider) and the picker row shows a 40dp icon.
        try {
            return renderDrawableBase64(
                    info.loadIcon(activity, PREVIEW_DENSITY_DPI), PREVIEW_MAX_PX);
        } catch (Exception e) {
            return "";
        }
    }

    /** Cheap profile/lock fingerprint so a cached provider list
     *  is never served after a profile locks (its labels would
     *  reveal that profile's apps) or profiles change. */
    private static String providerFingerprint(Activity activity) {
        try {
            LauncherApps launcherApps = (LauncherApps)
                    activity.getSystemService(Context.LAUNCHER_APPS_SERVICE);
            if (launcherApps == null) return "";
            UserManager um = userManager(activity);
            StringBuilder sb = new StringBuilder();
            for (UserHandle profile : launcherApps.getProfiles()) {
                sb.append(serialFor(um, profile)).append(':')
                        .append(LauncherBridge.isLockedProfile(activity, launcherApps, profile)
                                ? '1' : '0')
                        .append(';');
            }
            return sb.toString();
        } catch (Exception e) {
            return "";
        }
    }

    /** Warm the provider cache off the UI thread at attach so
     *  the first picker open is a cache hit. */
    private static void prewarmProviders(final Activity activity) {
        synchronized (WidgetBridge.class) {
            if (providerPrewarmStarted) return;
            providerPrewarmStarted = true;
        }
        new Thread(new Runnable() {
            @Override public void run() {
                try { listProviders(activity); } catch (Exception ignored) {}
            }
        }, "rustyhome-widget-providers").start();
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
        long startedMs = System.currentTimeMillis();
        String fingerprint = providerFingerprint(activity);
        synchronized (WidgetBridge.class) {
            if (providerCache != null
                    && fingerprint.equals(providerCacheFingerprint)
                    && startedMs - providerCacheAtMs < PROVIDER_CACHE_TTL_MS) {
                recordDiag("picker", "providers cache hit ms="
                        + (System.currentTimeMillis() - startedMs));
                return providerCache;
            }
        }
        setPendingStage("picker");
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
                recordError("picker", e);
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
        String result = sb.toString();
        synchronized (WidgetBridge.class) {
            providerCache = result;
            providerCacheFingerprint = fingerprint;
            providerCacheAtMs = System.currentTimeMillis();
        }
        recordDiag("picker", "providers=" + rows.size()
                + " cache miss ms=" + (System.currentTimeMillis() - startedMs));
        return result;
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
        setPendingStage("bind");
        lastActivity = new WeakReference<>(activity);
        // Listening must be running before the bind so the
        // provider's first RemoteViews (sent while the consent /
        // configure activity pauses us) are captured, not dropped.
        ensureListening(activity);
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
            recordError("bind", e);
            return errorString(e);
        }
        if (info == null) {
            recordDiag("bind", "unknown provider " + sanitize(providerKey));
            return "error: unknown provider " + sanitize(providerKey);
        }

        synchronized (WidgetBridge.class) {
            if (pendingBindId != -1) return "error: bind already in progress";
        }
        AppWidgetHost h = ensureHost(activity);
        int appWidgetId;
        try {
            appWidgetId = h.allocateAppWidgetId();
        } catch (Exception e) {
            recordError("bind", e);
            return errorString(e);
        }
        recordDiag("bind", "allocated id=" + appWidgetId
                + " provider=" + sanitize(providerKey));
        synchronized (WidgetBridge.class) {
            pendingBindId = appWidgetId;
            pendingProviderKey = providerKey;
            pendingConfigure = info.configure;
        }

        // Options at bind time (Launcher3 pattern): providers
        // that size from options (Glance SizeMode, chart bitmaps)
        // otherwise render an empty first RemoteViews and cache
        // it; onAppWidgetOptionsChanged is a no-op by default.
        Bundle bindOptions = new Bundle();
        bindOptions.putInt(AppWidgetManager.OPTION_APPWIDGET_MIN_WIDTH,
                Math.max(1, info.minWidth));
        bindOptions.putInt(AppWidgetManager.OPTION_APPWIDGET_MIN_HEIGHT,
                Math.max(1, info.minHeight));
        bindOptions.putInt(AppWidgetManager.OPTION_APPWIDGET_MAX_WIDTH,
                maxWidthDp(info) > 0 ? maxWidthDp(info) : Math.max(1, info.minWidth));
        bindOptions.putInt(AppWidgetManager.OPTION_APPWIDGET_MAX_HEIGHT,
                maxHeightDp(info) > 0 ? maxHeightDp(info) : Math.max(1, info.minHeight));
        bindOptions.putInt(AppWidgetManager.OPTION_APPWIDGET_HOST_CATEGORY,
                AppWidgetProviderInfo.WIDGET_CATEGORY_HOME_SCREEN);
        boolean allowed = false;
        try {
            allowed = manager.bindAppWidgetIdIfAllowed(
                    appWidgetId, user, provider, bindOptions);
        } catch (Exception e) {
            // SecurityException etc.: fall through to the consent UI.
            recordDiag("bind", "bindAppWidgetIdIfAllowed threw: "
                    + errorString(e));
            allowed = false;
        }
        recordDiag("bind", "bind_if_allowed=" + allowed + " id=" + appWidgetId);
        if (allowed) {
            maybeConfigure(activity);
            return String.valueOf(appWidgetId);
        }
        Intent intent = new Intent(AppWidgetManager.ACTION_APPWIDGET_BIND);
        intent.putExtra(AppWidgetManager.EXTRA_APPWIDGET_ID, appWidgetId);
        intent.putExtra(AppWidgetManager.EXTRA_APPWIDGET_PROVIDER, provider);
        intent.putExtra(AppWidgetManager.EXTRA_APPWIDGET_PROVIDER_PROFILE, user);
        intent.putExtra(AppWidgetManager.EXTRA_APPWIDGET_OPTIONS, bindOptions);
        setPendingStage("consent");
        // startBind runs on the Rust/JNI thread; activity launches
        // belong on the UI thread.
        final Intent consentIntent = intent;
        activity.runOnUiThread(new Runnable() {
            @Override
            public void run() {
                try {
                    activity.startActivityForResult(consentIntent, RC_BIND);
                } catch (Exception e) {
                    recordError("consent", e);
                    cancelPending(activity);
                }
            }
        });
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
        setPendingStage("configure");
        recordDiag("configure", "launch id=" + appWidgetId
                + " component=" + configure.flattenToShortString());
        final int configureId = appWidgetId;
        activity.runOnUiThread(new Runnable() {
            @Override
            public void run() {
                try {
                    ensureHost(activity).startAppWidgetConfigureActivityForResult(
                            activity, configureId, 0, RC_CONFIGURE, null);
                } catch (Exception e) {
                    recordError("configure", e);
                    finishReady();
                }
            }
        });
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
            setPendingStage("ready");
            recordDiag("ready", "widget_ready id=" + appWidgetId
                    + " provider=" + (key != null ? key : ""));
            WidgetState st = stateFor(appWidgetId);
            synchronized (WidgetBridge.class) {
                if (!st.verifiedVisible) st.stage = "awaiting_views";
                if (key != null) st.provider = key;
            }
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
        setPendingStage("cancelled");
        recordDiag("cancelled", "widget_cancelled id=" + appWidgetId);
        synchronized (WidgetBridge.class) {
            STATES.remove(appWidgetId);
        }
        try {
            ensureHost(activity).deleteAppWidgetId(appWidgetId);
        } catch (Exception e) {
            recordError("cancelled", e);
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
                recordDiag("consent", "result=" + resultCode);
                recoverPending(activity, data);
                if (resultCode == Activity.RESULT_OK) {
                    maybeConfigure(activity);
                } else {
                    cancelPending(activity);
                }
                return true;
            case RC_CONFIGURE:
                recordDiag("configure", "result=" + resultCode);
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
            case RC_EXPORT_ENCRYPTED:
                handleExportEncryptedResult(activity, resultCode, data);
                return true;
            case RC_IMPORT_ENCRYPTED:
                handleImportEncryptedResult(activity, resultCode, data);
                return true;
            case RC_AUTO_FOLDER:
                handleAutoFolderResult(activity, resultCode, data);
                return true;
            default:
                return false;
        }
    }

    // ---- view sync ----------------------------------------------------------

    /** Re-run the last sync spec after a create failure (retry). UI thread. */
    private static void scheduleSyncRetry(final Activity activity) {
        UI_HANDLER.postDelayed(new Runnable() {
            @Override
            public void run() {
                String spec;
                synchronized (WidgetBridge.class) {
                    spec = lastSpec;
                }
                Activity a = activity;
                if (a == null && lastActivity != null) a = lastActivity.get();
                if (a != null && spec != null) syncWidgetsOnUi(a, spec);
            }
        }, RECOVERY_INTERVAL_MS);
    }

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

    /**
     * Stale-binding validation, run on EVERY sync for every placed
     * id — not only when a view is first created. An existing view
     * whose binding went stale / provider-mismatched / unbound
     * (app updated, uninstalled, id recycled) can never receive
     * fresh RemoteViews; keeping it "loaded" was another
     * disappearance path. Returns the failure stage, or null when
     * the binding is usable. The placement is always kept; the
     * shell placeholder offers Repair. UI thread.
     */
    private static String validateBinding(AppWidgetManager manager, int id,
                                          String expected,
                                          AppWidgetProviderInfo info) {
        WidgetState st = stateFor(id);
        if (info == null) {
            synchronized (WidgetBridge.class) {
                st.bound = "0";
                st.expectedProvider = expected != null ? expected : "";
            }
            return "info_missing";
        }
        String actual = info.provider != null
                ? info.provider.getPackageName() + "/"
                        + info.provider.getClassName()
                : "";
        boolean bound = false;
        try {
            int[] boundIds = manager != null && info.provider != null
                    ? manager.getAppWidgetIds(info.provider) : null;
            if (boundIds != null) {
                for (int boundId : boundIds) {
                    if (boundId == id) bound = true;
                }
            }
        } catch (Exception e) {
            recordError("create", e);
            bound = true; // unknown: do not false-flag
        }
        synchronized (WidgetBridge.class) {
            st.bound = bound ? "1" : "0";
            st.expectedProvider = expected != null ? expected : "";
            st.provider = actual;
            // Provider requirements for diagnostics: what size /
            // configure / resize contract this provider declares.
            st.providerInfo = "min=" + info.minWidth + "x" + info.minHeight
                    + " max=" + maxWidthDp(info) + "x" + maxHeightDp(info)
                    + " target_cells=" + targetCellWidth(info) + "x"
                    + targetCellHeight(info)
                    + " resize=" + info.resizeMode
                    + " configure=" + configureString(info.configure)
                    + " category=" + info.widgetCategory;
        }
        if (expected != null && !expected.isEmpty()
                && !expected.equals(actual)) {
            return "provider_mismatch";
        }
        if (!bound) return "stale_binding";
        return null;
    }

    private static void syncWidgetsOnUi(Activity activity, String spec) {
        lastActivity = new WeakReference<>(activity);
        attach(activity);
        ensureListening(activity);
        AppWidgetHost h = ensureHost(activity);
        AppWidgetManager manager = AppWidgetManager.getInstance(activity);
        try {
            int[] hostIds = h.getAppWidgetIds();
            StringBuilder hb = new StringBuilder();
            if (hostIds != null) {
                for (int hostId : hostIds) {
                    if (hb.length() > 0) hb.append(',');
                    hb.append(hostId);
                }
            }
            synchronized (WidgetBridge.class) {
                hostBoundIdsSnapshot = hb.toString();
            }
        } catch (Exception e) {
            recordError("sync", e);
        }

        // Parse desired layout: id -> {x, y, w, h, visible} in dp,
        // plus optional 7th field expected provider pkg/class.
        Map<Integer, float[]> desired = new HashMap<>();
        Map<Integer, String> expectedProviders = new HashMap<>();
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
                    if (parts.length >= 7) {
                        expectedProviders.put(id, parts[6].trim());
                    }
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
            // Unload before dropping state: if this spec was
            // transiently empty/wrong while the placement still
            // exists in Rust, the placeholder must come back
            // instead of the widget vanishing with its view.
            reportUnloaded(id, "view_removed_from_spec", "sync");
            AppWidgetHostView view = VIEWS.remove(id);
            RECTS.remove(id);
            removePanel(id);
            PANELS.remove(id);
            PANEL_PARAMS.remove(id);
            if (view != null && view.getParent() instanceof ViewGroup) {
                ((ViewGroup) view.getParent()).removeView(view);
            }
            LAST_SIZES.remove(id);
            synchronized (WidgetBridge.class) {
                STATES.remove(id);
            }
            // Rust removed the widget: editor goes away silently
            // (no cancel event; Rust initiated this).
            if (id == editorId) hideEditorOnUi();
        }
        GONE_NOTIFIED.retainAll(desired.keySet());
        // Drop diagnostics state for ids Rust no longer places
        // (info_missing ids stay while they are in the spec).
        synchronized (WidgetBridge.class) {
            STATES.keySet().retainAll(desired.keySet());
            syncCount++;
            lastSyncMs = nowMs();
            lastSpec = spec;
            StringBuilder ids = new StringBuilder();
            List<Integer> sorted = new ArrayList<>(desired.keySet());
            Collections.sort(sorted);
            for (Integer id : sorted) {
                if (ids.length() > 0) ids.append(',');
                ids.append(id);
            }
            lastSpecIds = ids.toString();
        }

        for (Map.Entry<Integer, float[]> entry : desired.entrySet()) {
            int id = entry.getKey();
            float[] rect = entry.getValue();
            {
                WidgetState st = stateFor(id);
                synchronized (WidgetBridge.class) {
                    st.specReceived = true;
                    st.lastSpecMs = nowMs();
                    st.rect = rectString(rect);
                }
            }
            // Record the rect first so desiredVisible is correct
            // for every probe/unload below, including failures.
            RECTS.put(id, rect.clone());
            AppWidgetHostView view = VIEWS.get(id);
            boolean created = false;
            AppWidgetProviderInfo info = null;
            {
                // Validate the binding on every sync, existing
                // view or not (see validateBinding).
                try {
                    info = manager != null ? manager.getAppWidgetInfo(id) : null;
                } catch (Exception e) {
                    recordError("create", e);
                    info = null;
                }
                String invalid = validateBinding(manager, id,
                        expectedProviders.get(id), info);
                if (invalid != null) {
                    if (view != null) {
                        VIEWS.remove(id);
                        removePanel(id);
                        if (view.getParent() instanceof ViewGroup) {
                            ((ViewGroup) view.getParent()).removeView(view);
                        }
                        view = null;
                    }
                    if (id == editorId) hideEditorOnUi();
                    reportUnloaded(id, invalid, "sync validation");
                    notifyWidgetError(id, invalid,
                            "info_missing".equals(invalid)
                                    ? "getAppWidgetInfo null in sync"
                                    : invalid + " expected "
                                            + expectedProviders.get(id));
                    if (!"provider_mismatch".equals(invalid)
                            && GONE_NOTIFIED.add(id)) {
                        LauncherBridge.queueEvent("widget_gone " + id);
                    }
                    continue;
                }
            }
            if (view == null) {
                {
                    // Throttle create retries: sync can run often,
                    // and a throwing createView must not spin (or
                    // delete the placement via widget_gone — the
                    // provider exists, creation is retried instead).
                    WidgetState st = stateFor(id);
                    long now = nowMs();
                    synchronized (WidgetBridge.class) {
                        if ("create_failed".equals(st.stage)
                                && now - st.lastCreateAttemptMs
                                        < RECOVERY_INTERVAL_MS) {
                            continue;
                        }
                        st.lastCreateAttemptMs = now;
                    }
                }
                try {
                    view = h.createView(activity, id, info);
                } catch (Exception e) {
                    WidgetState st = stateFor(id);
                    synchronized (WidgetBridge.class) {
                        st.stage = "create_failed";
                    }
                    reportUnloaded(id, "create_failed", "sync create");
                    notifyWidgetError(id, "create_failed", errorString(e));
                    scheduleSyncRetry(activity);
                    continue;
                }
                created = true;
                final int viewId = id;
                view.setOnLongClickListener(new View.OnLongClickListener() {
                    @Override
                    public boolean onLongClick(View v) {
                        queueLongPress(viewId);
                        return true;
                    }
                });
                view.setVisibility(rect[4] == 0f ? View.GONE : View.VISIBLE);
                view.setAlpha(1f);
                VIEWS.put(id, view);
                // Panel window at the final rect before the first
                // layout pass (a view laid out at 0x0 can make
                // providers render empty); hidden widgets get no
                // panel window at all.
                positionView(activity, id, view, rect[0], rect[1],
                        rect[2], rect[3], rect[4] != 0f);
                LAST_SIZES.remove(id); // force a size report below
                WidgetState st = stateFor(id);
                synchronized (WidgetBridge.class) {
                    st.stage = "awaiting_views";
                    st.createdMs = nowMs();
                    st.receivedViews = view.getChildCount() > 0;
                    st.verifiedVisible = false;
                    st.lastReportedStage = "";
                    st.viewsMs = 0;
                    st.childCount = view.getChildCount();
                    st.visibility = view.getVisibility();
                    st.provider = info.provider != null
                            ? info.provider.flattenToShortString() : "";
                    st.lastError = "";
                }
                reportUnloaded(id, "awaiting_views", "view created");
                recordDiag("create", "view_created id=" + id
                        + " provider=" + st.provider
                        + " children=" + view.getChildCount());
                // The stored-RemoteViews replay from the original
                // startListening predates this view, so replay again
                // now that it is in the host map, and nudge the
                // provider for a fresh update. Recovery check after
                // the grace period if neither lands.
                scheduleReplay(activity, "create id=" + id);
                nudgeProvider(activity, id, info);
                scheduleRecoveryCheck(id, RECOVERY_GRACE_MS);
            }
            {
                WidgetState st = stateFor(id);
                synchronized (WidgetBridge.class) {
                    st.rect = rectString(rect);
                    st.visibility = view.getVisibility();
                    st.childCount = view.getChildCount();
                }
            }
            if (id == editorId && rect[4] == 0f) {
                // Hidden under drawer/menu/etc.: editor must not float.
                hideEditorOnUi();
            }
            if (id == editorId && editorDragging) {
                // The drag owns this rect until done/cancel; a sync
                // (e.g. Rust snapping in reply to widget_editor_move)
                // is recorded in RECTS above but must not fight the
                // finger. Rust commits its snapped rect on done.
                verifyWidget(id, "sync during editor drag", false);
                continue;
            }
            // Panel repair + positioning on every sync: positionView
            // re-parents the view into its container if needed,
            // adds/moves the panel window when desired visible, and
            // removes the panel window when hidden by the shell
            // (menus/drawer/Settings/other page) so GPUI surfaces are
            // never covered by a widget panel.
            positionView(activity, id, view, rect[0], rect[1],
                    rect[2], rect[3], rect[4] != 0f);
            view.setVisibility(rect[4] == 0f ? View.GONE : View.VISIBLE);
            view.setAlpha(1f);
            snapshotView(id, view);
            reportSize(id, view, Math.round(rect[2]), Math.round(rect[3]));
            if (id == editorId && editor != null) {
                // Not dragging: frame follows Rust's (snapped) rect.
                editorRect = new float[]{rect[0], rect[1], rect[2], rect[3]};
                layoutEditor(activity);
            }
            // Verify after positioning on every sync (the shell
            // force-resyncs periodically even when all widgets
            // verified): a view that blanked/detached since it
            // verified unloads here and recovery runs, instead of
            // staying invisible behind a hidden placeholder.
            String stage = verifyWidget(id, "sync", false);
            if (!created && rect[4] != 0f
                    && !"views_verified_visible".equals(stage)) {
                checkWidgetViews(id);
            }
        }
        snapshotPanels();
    }

    private static String rectString(float[] rect) {
        return Math.round(rect[0]) + "," + Math.round(rect[1]) + ","
                + Math.round(rect[2]) + "," + Math.round(rect[3]) + ","
                + (rect[4] == 0f ? 0 : 1);
    }

    /**
     * Place a host view at a dp rect: the view fills its panel
     * container, and the container's panel window is added/moved to
     * the rect (visible) or removed (hidden by the shell). UI thread.
     */
    private static void positionView(Activity activity, int id,
                                     AppWidgetHostView view,
                                     float xDp, float yDp,
                                     float wDp, float hDp,
                                     boolean visible) {
        if (!visible) {
            removePanel(id);
            // Still keep the view parented to its container so a
            // later show is a pure panel-window add.
            FrameLayout container = containerFor(activity, id);
            if (view.getParent() != container) {
                reparenting = true;
                try {
                    if (view.getParent() instanceof ViewGroup) {
                        ((ViewGroup) view.getParent()).removeView(view);
                    }
                    view.setLayoutParams(new FrameLayout.LayoutParams(
                            FrameLayout.LayoutParams.MATCH_PARENT,
                            FrameLayout.LayoutParams.MATCH_PARENT));
                    container.addView(view);
                } finally {
                    reparenting = false;
                }
            }
            return;
        }
        ensurePanelGeometry(activity, id, xDp, yDp, wDp, hDp);
    }

    /**
     * Report a dp size to the provider when it changed. UI thread.
     * Posted to the view so it runs after attach/layout: reporting
     * size for a not-yet-attached 0x0 view can make a provider
     * render (and cache) an empty layout. updateAppWidgetSize also
     * writes the options bundle (min/max/host category) through
     * AppWidgetManager, which triggers onAppWidgetOptionsChanged.
     */
    private static void reportSize(final int id, final AppWidgetHostView view,
                                   int widthDpIn, int heightDpIn) {
        final int widthDp = Math.max(1, widthDpIn);
        final int heightDp = Math.max(1, heightDpIn);
        int[] last = LAST_SIZES.get(id);
        if (last != null && last[0] == widthDp && last[1] == heightDp) return;
        LAST_SIZES.put(id, new int[]{widthDp, heightDp});
        view.post(new Runnable() {
            @Override
            public void run() {
                if (VIEWS.get(id) != view) return; // replaced/removed
                reportSizeNow(id, view, widthDp, heightDp);
            }
        });
    }

    private static void reportSizeNow(int id, AppWidgetHostView view,
                                      int widthDp, int heightDp) {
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
            notifyWidgetError(id, "size_failed", errorString(e));
        }
    }

    /** Remove the view (if any) and unbind the widget id. */
    public static String deleteWidget(final Activity activity, final int appWidgetId) {
        activity.runOnUiThread(new Runnable() {
            @Override
            public void run() {
                reportUnloaded(appWidgetId, "view_deleted", "deleteWidget");
                AppWidgetHostView view = VIEWS.remove(appWidgetId);
                RECTS.remove(appWidgetId);
                removePanel(appWidgetId);
                PANELS.remove(appWidgetId);
                PANEL_PARAMS.remove(appWidgetId);
                if (view != null && view.getParent() instanceof ViewGroup) {
                    ((ViewGroup) view.getParent()).removeView(view);
                }
                LAST_SIZES.remove(appWidgetId);
                GONE_NOTIFIED.remove(appWidgetId);
                RECTS.remove(appWidgetId);
                synchronized (WidgetBridge.class) {
                    STATES.remove(appWidgetId);
                }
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
        if (rect == null || rect[4] == 0f || !VIEWS.containsKey(appWidgetId)) {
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
        container.setTag(LAYER_TAG);
        // Editor chrome is its own attached-dialog sub-window above
        // the widget panel (inside the activity window it would
        // never draw — takeSurface, see class doc).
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
        removeEditorPanel();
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

        ensureEditorPanel(activity, x - EDITOR_PAD_DP, y - EDITOR_PAD_DP,
                w + 2f * EDITOR_PAD_DP, h + 2f * EDITOR_PAD_DP);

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
     * clamped to editor min/max and to the display bounds.
     */
    private static float[] draggedRect(Activity activity, int dir, float dxDp, float dyDp) {
        float x = dragStartRect[0];
        float y = dragStartRect[1];
        float w = dragStartRect[2];
        float h = dragStartRect[3];
        float right = x + w;
        float bottom = y + h;
        float density = activity.getResources().getDisplayMetrics().density;
        float layerWDp = activity.getResources().getDisplayMetrics()
                .widthPixels / density;
        float layerHDp = activity.getResources().getDisplayMetrics()
                .heightPixels / density;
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
            positionView(activity, editorId, view, editorRect[0],
                    editorRect[1], editorRect[2], editorRect[3], true);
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
        recordDiag("picker", widget ? "pin_widget intent" : "pin_shortcut intent");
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

    // ---- encrypted backup (passphrase) + auto-backup folder ------------------
    //
    // The encrypted form wraps exactly the backup ZIP above:
    // export builds the same ZIP bytes in memory and encrypts
    // them with BackupCrypto (AES-256-GCM, PBKDF2-HMAC-SHA256,
    // 600k iterations, versioned header); import decrypts, then
    // runs the same hostile-archive validation as plain import
    // before anything reaches Rust. A wrong passphrase fails
    // GCM authentication: import_encrypted_failed
    // wrong_passphrase, no partial spec, importedBackupZip
    // untouched. Encryption/decryption run on worker threads
    // (PBKDF2 is deliberately slow); the synchronous
    // encrypt/decrypt payload calls below run on the caller's
    // (Rust) thread and take on the order of a second.
    //
    // The passphrase is never stored: it exists as a char[] only
    // between the shell's call and the worker finishing, and is
    // wiped then. Auto-backup therefore needs the shell to
    // supply the passphrase on every run (prompt, or hold it in
    // memory for the session) — there is no stored credential
    // to steal, and no background scheduler in this bridge (no
    // WorkManager dependency, no alarm permission): the shell
    // triggers autoBackupNow on layout change / app start.
    // The chosen folder may be a cloud provider's folder; what
    // lands there is ciphertext only, but the timestamped file
    // names reveal when backups happened. Persisted URI
    // permission survives reboot, is revoked if the user clears
    // it / uninstalls, and providers can still refuse writes —
    // autoBackupStatus + the failure events surface that.

    private static void wipe(char[] chars) {
        if (chars != null) Arrays.fill(chars, '\0');
    }

    private static String cryptoError(BackupCrypto.CryptoException e) {
        switch (e.kind) {
            case WRONG_PASSPHRASE_OR_CORRUPT:
                return "error: wrong passphrase or corrupted backup";
            case NOT_ENCRYPTED:
                return "error: not a rustyhome encrypted backup";
            case UNSUPPORTED_VERSION:
                return "error: unsupported encrypted backup version";
            case TOO_LARGE:
                return "error: backup payload too large";
            case WEAK_PASSPHRASE:
                return "error: passphrase must be at least "
                        + BackupCrypto.MIN_PASSPHRASE_CHARS + " characters";
            case EMPTY_PASSPHRASE:
                return "error: passphrase is empty";
            default:
                return "error: encryption unavailable on this device";
        }
    }

    private static String cryptoReason(BackupCrypto.CryptoException e) {
        switch (e.kind) {
            case WRONG_PASSPHRASE_OR_CORRUPT: return "wrong_passphrase";
            case NOT_ENCRYPTED: return "not_encrypted";
            case UNSUPPORTED_VERSION: return "unsupported_version";
            case TOO_LARGE: return "too_large";
            case WEAK_PASSPHRASE: return "weak_passphrase";
            case EMPTY_PASSPHRASE: return "wrong_passphrase";
            default: return "io";
        }
    }

    /** ZIP bytes for validated spec entries (fixed timestamps). */
    private static byte[] zipBytesFromEntries(List<String[]> entries)
            throws Exception {
        ByteArrayOutputStream buffer = new ByteArrayOutputStream();
        ZipOutputStream zip = new ZipOutputStream(buffer);
        try {
            for (String[] entry : entries) {
                ZipEntry zipEntry = new ZipEntry(entry[0]);
                zipEntry.setTime(0L);
                zip.putNextEntry(zipEntry);
                zip.write(Base64.decode(entry[1], Base64.DEFAULT));
                zip.closeEntry();
            }
            zip.finish();
            zip.flush();
        } finally {
            zip.close();
        }
        return buffer.toByteArray();
    }

    /**
     * Encrypt a base64 payload with a passphrase; returns the
     * base64 envelope or "error:...". Payload cap is the backup
     * ZIP cap ({@value #MAX_ZIP_TOTAL_BYTES} bytes decoded).
     * Synchronous and deliberately slow (PBKDF2): call from the
     * Rust thread, never the UI thread.
     */
    public static String encryptBackupPayload(Activity activity,
                                              String base64Plain,
                                              String passphrase) {
        byte[] plain;
        try {
            plain = Base64.decode(base64Plain == null ? "" : base64Plain,
                    Base64.DEFAULT);
        } catch (IllegalArgumentException e) {
            return "error: bad base64 payload";
        }
        if (plain.length > MAX_ZIP_TOTAL_BYTES) {
            return "error: backup payload too large";
        }
        char[] pass = passphrase == null ? null : passphrase.toCharArray();
        try {
            byte[] envelope = BackupCrypto.encrypt(plain, pass);
            return Base64.encodeToString(envelope, Base64.NO_WRAP);
        } catch (BackupCrypto.CryptoException e) {
            return cryptoError(e);
        } finally {
            wipe(pass);
        }
    }

    /**
     * Decrypt a base64 envelope; returns the base64 plaintext or
     * "error:..." (wrong passphrase and corruption share one
     * message, and nothing partial is returned). Synchronous,
     * same threading note as encrypt.
     */
    public static String decryptBackupPayload(Activity activity,
                                              String base64Envelope,
                                              String passphrase) {
        byte[] envelope;
        try {
            envelope = Base64.decode(base64Envelope == null ? "" : base64Envelope,
                    Base64.DEFAULT);
        } catch (IllegalArgumentException e) {
            return "error: bad base64 payload";
        }
        if (envelope.length > MAX_ENCRYPTED_FILE_BYTES) {
            return "error: backup payload too large";
        }
        char[] pass = passphrase == null ? null : passphrase.toCharArray();
        try {
            byte[] plain = BackupCrypto.decrypt(envelope, pass);
            return Base64.encodeToString(plain, Base64.NO_WRAP);
        } catch (BackupCrypto.CryptoException e) {
            return cryptoError(e);
        } finally {
            wipe(pass);
        }
    }

    /**
     * Export an encrypted backup ZIP through the document
     * picker. Same spec/validation as exportBackupZip; the
     * passphrase must be at least
     * {@link BackupCrypto#MIN_PASSPHRASE_CHARS} characters.
     * "ok" once the picker launches; completion is the shared
     * export_done / export_failed event.
     */
    public static String exportEncryptedBackupZip(Activity activity, String spec,
                                                  String passphrase) {
        if (passphrase == null
                || passphrase.length() < BackupCrypto.MIN_PASSPHRASE_CHARS) {
            return "error: passphrase must be at least "
                    + BackupCrypto.MIN_PASSPHRASE_CHARS + " characters";
        }
        String[] error = new String[1];
        List<String[]> entries = parseZipSpec(spec, error);
        if (entries == null) return error[0];
        synchronized (WidgetBridge.class) {
            wipe(pendingExportPassphrase);
            pendingEncryptedExportEntries = entries;
            pendingExportPassphrase = passphrase.toCharArray();
        }
        Intent intent = new Intent(Intent.ACTION_CREATE_DOCUMENT);
        intent.addCategory(Intent.CATEGORY_OPENABLE);
        intent.setType("application/octet-stream");
        intent.putExtra(Intent.EXTRA_TITLE, "rustyhome-backup.rhb");
        try {
            activity.startActivityForResult(intent, RC_EXPORT_ENCRYPTED);
            return "ok";
        } catch (Exception e) {
            synchronized (WidgetBridge.class) {
                pendingEncryptedExportEntries = null;
                wipe(pendingExportPassphrase);
                pendingExportPassphrase = null;
            }
            return errorString(e);
        }
    }

    private static void handleExportEncryptedResult(final Activity activity,
                                                    int resultCode, Intent data) {
        final List<String[]> entries;
        final char[] passphrase;
        synchronized (WidgetBridge.class) {
            entries = pendingEncryptedExportEntries;
            passphrase = pendingExportPassphrase;
            pendingEncryptedExportEntries = null;
            pendingExportPassphrase = null;
        }
        final Uri uri = data != null ? data.getData() : null;
        if (resultCode != Activity.RESULT_OK || uri == null
                || entries == null || passphrase == null) {
            wipe(passphrase);
            LauncherBridge.queueEvent("export_failed");
            return;
        }
        new Thread(new Runnable() {
            @Override public void run() {
                boolean ok = false;
                OutputStream out = null;
                try {
                    byte[] envelope = BackupCrypto.encrypt(
                            zipBytesFromEntries(entries), passphrase);
                    out = activity.getContentResolver()
                            .openOutputStream(uri, "wt");
                    if (out != null) {
                        out.write(envelope);
                        out.flush();
                        ok = true;
                    }
                } catch (Exception e) {
                    ok = false;
                } finally {
                    wipe(passphrase);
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
        }, "rustyhome-export-encrypted").start();
    }

    /**
     * Import an encrypted backup through the document picker.
     * "ok" once launched; completion is import_zip_ready (then
     * takeImportedBackupZip, same as plain import) or
     * "import_encrypted_failed &lt;reason&gt;".
     */
    public static String importEncryptedBackupZip(Activity activity,
                                                  String passphrase) {
        if (passphrase == null || passphrase.isEmpty()) {
            return "error: passphrase is empty";
        }
        synchronized (WidgetBridge.class) {
            wipe(pendingImportPassphrase);
            pendingImportPassphrase = passphrase.toCharArray();
        }
        Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT);
        intent.addCategory(Intent.CATEGORY_OPENABLE);
        intent.setType("*/*");
        intent.putExtra(Intent.EXTRA_MIME_TYPES, new String[]{
                "application/octet-stream"});
        try {
            activity.startActivityForResult(intent, RC_IMPORT_ENCRYPTED);
            return "ok";
        } catch (Exception e) {
            synchronized (WidgetBridge.class) {
                wipe(pendingImportPassphrase);
                pendingImportPassphrase = null;
            }
            return errorString(e);
        }
    }

    private static void handleImportEncryptedResult(final Activity activity,
                                                    int resultCode, Intent data) {
        final char[] passphrase;
        synchronized (WidgetBridge.class) {
            passphrase = pendingImportPassphrase;
            pendingImportPassphrase = null;
        }
        final Uri uri = data != null ? data.getData() : null;
        if (resultCode != Activity.RESULT_OK || uri == null || passphrase == null) {
            wipe(passphrase);
            LauncherBridge.queueEvent("import_encrypted_failed cancelled");
            return;
        }
        new Thread(new Runnable() {
            @Override public void run() {
                String spec = null;
                String reason = "io";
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
                            if (total > MAX_ENCRYPTED_FILE_BYTES) {
                                reason = "too_large";
                                throw new IllegalStateException("too large");
                            }
                            buffer.write(chunk, 0, read);
                        }
                        byte[] plain = BackupCrypto.decrypt(
                                buffer.toByteArray(), passphrase);
                        // Same hostile-archive validation as plain
                        // import before Rust sees anything.
                        spec = readBackupZip(
                                new java.io.ByteArrayInputStream(plain));
                        if (spec == null) reason = "corrupt";
                    }
                } catch (BackupCrypto.CryptoException e) {
                    spec = null;
                    reason = cryptoReason(e);
                } catch (Exception e) {
                    spec = null;
                    if (!"too_large".equals(reason)) reason = "io";
                } finally {
                    wipe(passphrase);
                    if (in != null) {
                        try {
                            in.close();
                        } catch (Exception ignored) {
                            // outcome already decided
                        }
                    }
                }
                if (spec == null) {
                    LauncherBridge.queueEvent(
                            "import_encrypted_failed " + reason);
                } else {
                    synchronized (WidgetBridge.class) {
                        importedBackupZip = spec;
                    }
                    LauncherBridge.queueEvent("import_zip_ready");
                }
            }
        }, "rustyhome-import-encrypted").start();
    }

    // ---- auto-backup folder ---------------------------------------------------

    private static SharedPreferences backupPrefs(Context context) {
        return context.getSharedPreferences(AUTO_BACKUP_PREFS,
                Context.MODE_PRIVATE);
    }

    private static String autoBackupFolderUri(Context context) {
        try {
            return backupPrefs(context).getString(AUTO_BACKUP_FOLDER_KEY, null);
        } catch (Exception e) {
            return null;
        }
    }

    /** True when a persisted write grant for {@code uri} is held. */
    private static boolean hasPersistedWrite(Context context, String uri) {
        if (uri == null) return false;
        try {
            for (UriPermission permission
                    : context.getContentResolver().getPersistedUriPermissions()) {
                if (permission.isWritePermission()
                        && uri.equals(String.valueOf(permission.getUri()))) {
                    return true;
                }
            }
        } catch (Exception e) {
            // fall through: not held
        }
        return false;
    }

    /**
     * Ask the user to pick the auto-backup folder
     * (ACTION_OPEN_DOCUMENT_TREE). "ok" once launched; the
     * result arrives as auto_backup_folder_ready /
     * auto_backup_folder_failed, and the grant is persisted
     * (read+write) so later auto-backups need no picker.
     */
    public static String chooseAutoBackupFolder(Activity activity) {
        Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT_TREE);
        intent.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION
                | Intent.FLAG_GRANT_WRITE_URI_PERMISSION
                | Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION);
        try {
            activity.startActivityForResult(intent, RC_AUTO_FOLDER);
            return "ok";
        } catch (Exception e) {
            return errorString(e);
        }
    }

    private static void handleAutoFolderResult(Activity activity,
                                               int resultCode, Intent data) {
        Uri uri = data != null ? data.getData() : null;
        if (resultCode != Activity.RESULT_OK || uri == null) {
            LauncherBridge.queueEvent("auto_backup_folder_failed");
            return;
        }
        int flags = data.getFlags() & (Intent.FLAG_GRANT_READ_URI_PERMISSION
                | Intent.FLAG_GRANT_WRITE_URI_PERMISSION);
        if ((flags & Intent.FLAG_GRANT_WRITE_URI_PERMISSION) == 0) {
            LauncherBridge.queueEvent("auto_backup_folder_failed");
            return;
        }
        try {
            activity.getContentResolver()
                    .takePersistableUriPermission(uri, flags);
            String previous = autoBackupFolderUri(activity);
            if (previous != null && !previous.equals(String.valueOf(uri))) {
                try {
                    activity.getContentResolver().releasePersistableUriPermission(
                            Uri.parse(previous),
                            Intent.FLAG_GRANT_READ_URI_PERMISSION
                                    | Intent.FLAG_GRANT_WRITE_URI_PERMISSION);
                } catch (Exception ignored) {
                    // stale grant cleanup is best-effort
                }
            }
            backupPrefs(activity).edit()
                    .putString(AUTO_BACKUP_FOLDER_KEY, String.valueOf(uri))
                    .apply();
            LauncherBridge.queueEvent("auto_backup_folder_ready");
        } catch (Exception e) {
            LauncherBridge.queueEvent("auto_backup_folder_failed");
        }
    }

    /**
     * "configured\tpermissionHeld" as 0/1 fields: whether a
     * folder was chosen, and whether the persisted write grant
     * is still held (it can be revoked outside the app). The
     * folder URI itself is not handed to the shell.
     */
    public static String autoBackupStatus(Activity activity) {
        String uri = autoBackupFolderUri(activity);
        return (uri != null ? "1" : "0") + "\t"
                + (hasPersistedWrite(activity, uri) ? "1" : "0");
    }

    /** Forget the auto-backup folder and release its grant. */
    public static String clearAutoBackupFolder(Activity activity) {
        String uri = autoBackupFolderUri(activity);
        if (uri != null) {
            try {
                activity.getContentResolver().releasePersistableUriPermission(
                        Uri.parse(uri),
                        Intent.FLAG_GRANT_READ_URI_PERMISSION
                                | Intent.FLAG_GRANT_WRITE_URI_PERMISSION);
            } catch (Exception ignored) {
                // grant may already be gone; forgetting is the point
            }
        }
        try {
            backupPrefs(activity).edit().remove(AUTO_BACKUP_FOLDER_KEY).apply();
        } catch (Exception e) {
            return errorString(e);
        }
        return "ok";
    }

    /**
     * Write an encrypted backup into the chosen folder now:
     * rustyhome-auto-backup-&lt;epochMs&gt;.rhb, keeping the
     * newest {@value #AUTO_BACKUP_KEEP} and deleting older ones
     * with that name pattern. Same spec/passphrase rules as
     * exportEncryptedBackupZip. "ok" means started; completion
     * is auto_backup_done / "auto_backup_failed &lt;reason&gt;"
     * (no_folder, permission_lost, weak_passphrase, io). The
     * shell supplies the passphrase every run — see section doc.
     */
    public static String autoBackupNow(Activity activity, String spec,
                                       String passphrase) {
        if (passphrase == null
                || passphrase.length() < BackupCrypto.MIN_PASSPHRASE_CHARS) {
            return "error: passphrase must be at least "
                    + BackupCrypto.MIN_PASSPHRASE_CHARS + " characters";
        }
        String[] error = new String[1];
        final List<String[]> entries = parseZipSpec(spec, error);
        if (entries == null) return error[0];
        final String folderUri = autoBackupFolderUri(activity);
        if (folderUri == null) return "error: no auto-backup folder chosen";
        if (!hasPersistedWrite(activity, folderUri)) {
            return "error: auto-backup folder permission lost;"
                    + " choose the folder again";
        }
        final Context context = activity.getApplicationContext();
        final char[] pass = passphrase.toCharArray();
        new Thread(new Runnable() {
            @Override public void run() {
                String reason = null;
                try {
                    byte[] envelope = BackupCrypto.encrypt(
                            zipBytesFromEntries(entries), pass);
                    writeAutoBackup(context, Uri.parse(folderUri), envelope);
                } catch (BackupCrypto.CryptoException e) {
                    reason = cryptoReason(e);
                } catch (SecurityException e) {
                    reason = "permission_lost";
                } catch (Exception e) {
                    reason = "io";
                } finally {
                    wipe(pass);
                }
                LauncherBridge.queueEvent(reason == null
                        ? "auto_backup_done"
                        : "auto_backup_failed " + reason);
            }
        }, "rustyhome-auto-backup").start();
        return "ok";
    }

    /** Create the timestamped file in the tree, then prune old ones. */
    private static void writeAutoBackup(Context context, Uri treeUri,
                                        byte[] envelope) throws Exception {
        android.content.ContentResolver resolver = context.getContentResolver();
        String treeDocId = DocumentsContract.getTreeDocumentId(treeUri);
        Uri parentDocUri = DocumentsContract.buildDocumentUriUsingTree(
                treeUri, treeDocId);
        String name = AUTO_BACKUP_PREFIX + System.currentTimeMillis()
                + AUTO_BACKUP_SUFFIX;
        Uri created = DocumentsContract.createDocument(
                resolver, parentDocUri, "application/octet-stream", name);
        if (created == null) throw new IllegalStateException("create failed");
        OutputStream out = null;
        try {
            out = resolver.openOutputStream(created, "wt");
            if (out == null) throw new IllegalStateException("open failed");
            out.write(envelope);
            out.flush();
        } finally {
            if (out != null) out.close();
        }
        pruneAutoBackups(context, treeUri, treeDocId);
    }

    /** Delete all but the newest AUTO_BACKUP_KEEP auto-backups. */
    private static void pruneAutoBackups(Context context, Uri treeUri,
                                         String treeDocId) {
        android.content.ContentResolver resolver = context.getContentResolver();
        Uri childrenUri = DocumentsContract.buildChildDocumentsUriUsingTree(
                treeUri, treeDocId);
        List<String[]> backups = new ArrayList<>(); // {docId, name, modified}
        Cursor cursor = null;
        try {
            cursor = resolver.query(childrenUri, new String[]{
                    DocumentsContract.Document.COLUMN_DOCUMENT_ID,
                    DocumentsContract.Document.COLUMN_DISPLAY_NAME,
                    DocumentsContract.Document.COLUMN_LAST_MODIFIED},
                    null, null, null);
            if (cursor == null) return;
            while (cursor.moveToNext()) {
                String docId = cursor.getString(0);
                String name = cursor.getString(1);
                long modified = cursor.isNull(2) ? 0 : cursor.getLong(2);
                if (docId != null && name != null
                        && name.startsWith(AUTO_BACKUP_PREFIX)
                        && name.endsWith(AUTO_BACKUP_SUFFIX)) {
                    backups.add(new String[]{docId, name,
                            String.valueOf(modified)});
                }
            }
        } catch (Exception e) {
            return; // pruning is housekeeping; the backup itself landed
        } finally {
            if (cursor != null) cursor.close();
        }
        Collections.sort(backups, new Comparator<String[]>() {
            @Override public int compare(String[] a, String[] b) {
                long byModified = Long.compare(
                        Long.parseLong(b[2]), Long.parseLong(a[2]));
                return byModified != 0 ? byModified : b[1].compareTo(a[1]);
            }
        });
        for (int i = AUTO_BACKUP_KEEP; i < backups.size(); i++) {
            try {
                DocumentsContract.deleteDocument(resolver,
                        DocumentsContract.buildDocumentUriUsingTree(
                                treeUri, backups.get(i)[0]));
            } catch (Exception ignored) {
                // a stuck old file is not a failed backup
            }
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
