package dev.rustyhome;

import android.content.Intent;
import android.os.Bundle;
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
        LauncherBridge.queueEvent("resume");
    }

    @Override
    protected void onPause() {
        WidgetBridge.onPause(this);
        super.onPause();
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
