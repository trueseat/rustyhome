package dev.rustyhome;

import android.content.Intent;
import android.content.res.Configuration;
import android.os.Bundle;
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
    @Override
    protected void onCreate(Bundle state) {
        // Wallpaper behind the home screen (M0 transparency test).
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_SHOW_WALLPAPER);
        super.onCreate(state);
        // Start receiving LauncherApps package callbacks; Rust drains
        // the queue via poll_events.
        LauncherBridge.ensureCallbacks(this);
        // Widget host + overlay layer above the GPUI surface.
        WidgetBridge.attach(this);
        // Pin-widget / pin-shortcut confirmation intents.
        WidgetBridge.handleIntent(this, getIntent());
        hideInputProxyFromAccessibility();
    }

    @Override
    protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        WidgetBridge.handleIntent(this, intent);
    }

    @Override
    protected void onResume() {
        super.onResume();
        WidgetBridge.onResume(this);
        hideInputProxyFromAccessibility();
        LauncherBridge.queueEvent("resume");
    }

    @Override
    protected void onPause() {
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
        // Never descend into a widget's RemoteViews subtree: the
        // proxy is ours, and a widget view is not ours to hide.
        if (className.contains("AppWidgetHostView")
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
