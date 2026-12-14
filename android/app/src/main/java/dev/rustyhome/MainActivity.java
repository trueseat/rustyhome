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
    }
}
