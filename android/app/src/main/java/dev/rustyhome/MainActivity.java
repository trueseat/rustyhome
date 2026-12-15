package dev.rustyhome;

import android.os.Bundle;
import android.view.WindowManager;

import dev.gpui.mobile.GpuiInputActivity;

/**
 * Home activity. Extends the vendored GPUI input activity (IME +
 * accessibility host); all UI is GPUI/Rust.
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
    }

    @Override
    protected void onResume() {
        super.onResume();
        LauncherBridge.queueEvent("resume");
    }

    @Override
    public void onTrimMemory(int level) {
        super.onTrimMemory(level);
        LauncherBridge.queueEvent("trim");
    }
}
