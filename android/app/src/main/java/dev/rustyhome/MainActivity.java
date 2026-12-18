package dev.rustyhome;

import android.content.Intent;
import android.content.res.Configuration;
import android.graphics.PixelFormat;
import android.os.Build;
import android.os.Bundle;
import android.window.OnBackInvokedCallback;
import android.view.SurfaceView;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowManager;

import dev.gpui.mobile.GpuiInputActivity;

/**
 * Home activity. Extends the vendored GPUI input activity (IME +
 * accessibility host); all UI is GPUI/Rust, except the widget overlay
 * layer owned by WidgetBridge.
 */
public final class MainActivity extends GpuiInputActivity {
    // Held strongly for the activity's lifetime (API 33+ predictive
    // back); null below API 33, where onBackPressed is the path.
    private OnBackInvokedCallback backCallback;

    @Override
    protected void onCreate(Bundle state) {
        // Wallpaper behind the home screen. FLAG_SHOW_WALLPAPER +
        // theme windowShowWallpaper put the wallpaper behind this
        // window; the window and the GPUI SurfaceView must also carry
        // an alpha channel or SurfaceFlinger composites an opaque
        // (black) layer over it. NativeActivity creates its
        // SurfaceView with the default opaque holder format, so set
        // TRANSLUCENT here, before the surface is created (the view is
        // not attached yet during onCreate).
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_SHOW_WALLPAPER);
        getWindow().setFormat(PixelFormat.TRANSLUCENT);
        super.onCreate(state);
        makeSurfaceTranslucent(getWindow().getDecorView());
        // Start receiving LauncherApps package callbacks; Rust drains
        // the queue via poll_events.
        LauncherBridge.ensureCallbacks(this);
        // Widget host + overlay layer above the GPUI surface.
        WidgetBridge.attach(this);
        // Pin-widget / pin-shortcut confirmation intents.
        WidgetBridge.handleIntent(this, getIntent());
        // Cold start from the HOME button / our own launcher icon:
        // queue now; the static event queue persists until Rust's
        // first poll_events, so this is not lost.
        queueHomeIntentIfNeeded(getIntent());
        hideInputProxyFromAccessibility();
        registerBackCallback();
    }

    /**
     * Back (button or predictive-back gesture) must go back within
     * the shell, never close the launcher. Both paths queue a
     * "back" platform event; Rust pops its layer stack (drawer /
     * menu / editor / search) and decides what back means there.
     * This activity never finishes on back.
     *
     * <p>API 33+: OnBackInvokedCallback via the activity's
     * OnBackInvokedDispatcher, with
     * android:enableOnBackInvokedCallback="true" in the manifest so
     * the predictive gesture is dispatched here instead of running
     * the system close animation to completion. onBackInvoked is
     * the commit point of the gesture, so a cancelled predictive
     * swipe queues nothing.
     *
     * <p>Below API 33 (and as a belt-and-braces path if the
     * dispatcher is ever disabled): the legacy onBackPressed
     * override below, which deliberately never calls super.
     * The two paths are mutually exclusive per API level, so one
     * press queues exactly one "back" event.
     */
    private void registerBackCallback() {
        if (Build.VERSION.SDK_INT < 33 || backCallback != null) return;
        backCallback = new OnBackInvokedCallback() {
            @Override
            public void onBackInvoked() {
                LauncherBridge.queueEvent("back");
            }
        };
        getOnBackInvokedDispatcher().registerOnBackInvokedCallback(
                android.window.OnBackInvokedDispatcher.PRIORITY_DEFAULT,
                backCallback);
    }

    @SuppressWarnings("deprecation") // pre-API-33 path; see above
    @Override
    public void onBackPressed() {
        LauncherBridge.queueEvent("back");
        // Never super.onBackPressed(): that finishes the activity,
        // and back in a launcher goes back a layer, not out.
    }

    @Override
    protected void onDestroy() {
        if (Build.VERSION.SDK_INT >= 33 && backCallback != null) {
            getOnBackInvokedDispatcher()
                    .unregisterOnBackInvokedCallback(backCallback);
            backCallback = null;
        }
        super.onDestroy();
    }

    /**
     * Set PixelFormat.TRANSLUCENT on the first SurfaceView under
     * {@code view} — NativeActivity's GPUI surface. The widget
     * overlay layer (tagged WidgetBridge.LAYER_TAG) and any
     * AppWidgetHostView subtree are skipped entirely: onResume
     * re-asserts this after widgets exist, and a widget's own
     * SurfaceView (video/map widgets) must keep its own format.
     * Idempotent.
     */
    private static boolean makeSurfaceTranslucent(View view) {
        if (view == null) return false;
        if (WidgetBridge.LAYER_TAG.equals(view.getTag())) return false;
        String className = view.getClass().getName();
        if (className.contains("AppWidgetHostView")
                || className.endsWith("$HostView")) {
            return false;
        }
        if (view instanceof SurfaceView) {
            ((SurfaceView) view).getHolder().setFormat(PixelFormat.TRANSLUCENT);
            return true;
        }
        if (view instanceof ViewGroup) {
            ViewGroup group = (ViewGroup) view;
            for (int i = 0; i < group.getChildCount(); i++) {
                if (makeSurfaceTranslucent(group.getChildAt(i))) return true;
            }
        }
        return false;
    }

    /**
     * Home must always return home: an explicit MAIN+HOME intent
     * (HOME button/gesture) or MAIN+LAUNCHER (tapping our own icon
     * in another launcher/drawer) queues a "home_intent" platform
     * event; Rust resets to the home surface on it. Deliberately
     * NOT queued from onResume — returning from an app via recents
     * or back is not a home press. Pin confirmation intents
     * (CONFIRM_PIN_SHORTCUT / CONFIRM_PIN_APPWIDGET) are not
     * ACTION_MAIN, so they never trigger this.
     */
    private static void queueHomeIntentIfNeeded(Intent intent) {
        if (intent == null || !Intent.ACTION_MAIN.equals(intent.getAction())) return;
        if (intent.hasCategory(Intent.CATEGORY_HOME)
                || intent.hasCategory(Intent.CATEGORY_LAUNCHER)) {
            LauncherBridge.queueEvent("home_intent");
        }
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        WidgetBridge.handleIntent(this, intent);
        queueHomeIntentIfNeeded(intent);
    }

    @Override
    protected void onResume() {
        super.onResume();
        // Re-assert wallpaper transparency: surface recreation
        // (return from picker/configure/another launcher) can reset
        // the holder format to opaque, hiding the wallpaper again.
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_SHOW_WALLPAPER);
        getWindow().setFormat(PixelFormat.TRANSLUCENT);
        makeSurfaceTranslucent(getWindow().getDecorView());
        WidgetBridge.onResume(this);
        hideInputProxyFromAccessibility();
        LauncherBridge.queueEvent("resume");
    }

    @Override
    protected void onPause() {
        // WidgetBridge.onPause deliberately keeps the AppWidgetHost
        // listening (bind/configure activities pause us while the
        // provider sends its first RemoteViews).
        WidgetBridge.onPause(this);
        super.onPause();
    }

    @Override
    public void onConfigurationChanged(Configuration newConfig) {
        super.onConfigurationChanged(newConfig);
        // uiMode/density are in the manifest configChanges list, so
        // night-mode and density changes land here instead of
        // recreating the activity. fontScale is not listed: a font
        // scale change recreates us, and Rust re-reads
        // LauncherBridge.configInfo on startup/resume. Either way
        // Rust learns the new values without polling.
        int night = newConfig.uiMode & Configuration.UI_MODE_NIGHT_MASK;
        int nightCode = night == Configuration.UI_MODE_NIGHT_YES ? 2
                : night == Configuration.UI_MODE_NIGHT_NO ? 1 : 0;
        LauncherBridge.queueEvent("config_changed " + newConfig.fontScale
                + " " + newConfig.uiMode + " " + nightCode);
        hideInputProxyFromAccessibility();
    }

    @Override
    public void gpuiShowKeyboard(int keyboardType, long session) {
        super.gpuiShowKeyboard(keyboardType, session);
        // The vendored InputProxy EditText is created lazily inside
        // super (posted to the UI thread); queue the hide after it so
        // the view exists whichever thread JNI called us on.
        View decor = getWindow().getDecorView();
        if (decor != null) {
            decor.post(new Runnable() {
                @Override
                public void run() {
                    hideInputProxyFromAccessibility();
                }
            });
        }
    }

    /**
     * Keep the vendored hidden IME proxy (a 1x1 alpha-0 EditText,
     * GpuiInputActivity.InputProxy) out of the accessibility tree:
     * TalkBack must land on GPUI's own nodes, not an unlabelled empty
     * edit box. The vendor file is not ours to edit, so find the
     * view by class name under the decor view and mark it
     * NO_HIDE_DESCENDANTS. Focus/IME behaviour is untouched (it must
     * keep real focus while the keyboard is up). Idempotent; called
     * after creation points (onCreate/onResume/config change/keyboard
     * show) because the proxy is created lazily and activity
     * recreation replaces it.
     */
    private void hideInputProxyFromAccessibility() {
        try {
            View decor = getWindow().getDecorView();
            if (decor != null) hideInputProxyIn(decor);
        } catch (Exception e) {
            // Cosmetic for accessibility; never break the activity.
        }
    }

    private static void hideInputProxyIn(View view) {
        String className = view.getClass().getName();
        if (className.endsWith("$InputProxy") || className.endsWith(".InputProxy")) {
            view.setImportantForAccessibility(
                    View.IMPORTANT_FOR_ACCESSIBILITY_NO_HIDE_DESCENDANTS);
            view.setContentDescription(null);
            return;
        }
        // Never descend into the widget layer / a widget's
        // RemoteViews subtree: the proxy is ours, and a widget view
        // is not ours to hide.
        if (WidgetBridge.LAYER_TAG.equals(view.getTag())
                || className.contains("AppWidgetHostView")
                || className.endsWith("$HostView")) {
            return;
        }
        if (view instanceof ViewGroup) {
            ViewGroup group = (ViewGroup) view;
            for (int i = 0; i < group.getChildCount(); i++) {
                hideInputProxyIn(group.getChildAt(i));
            }
        }
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        if (WidgetBridge.onActivityResult(this, requestCode, resultCode, data)) {
            return;
        }
        super.onActivityResult(requestCode, resultCode, data);
    }

    @Override
    public void onTrimMemory(int level) {
        super.onTrimMemory(level);
        LauncherBridge.queueEvent("trim");
    }
}
