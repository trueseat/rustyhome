package dev.rustyhome;

import android.appwidget.AppWidgetManager;
import android.appwidget.AppWidgetProvider;
import android.content.Context;
import android.os.Bundle;
import android.widget.RemoteViews;

import java.text.SimpleDateFormat;
import java.util.Date;
import java.util.Locale;

/**
 * Built-in self-test widget (0.8.0): proves the whole host
 * pipeline on device — picker enumeration, bind, RemoteViews
 * delivery, overlay attach — with a provider we control. If
 * this widget renders but a third-party widget stays on
 * "Loading widget…", the fault is that provider/binding, and
 * Repair / rebind is the path. If this also stays loading, the
 * host pipeline itself is broken and diagnostics say where.
 * Local only: no network, no data collection.
 */
public final class TestWidgetProvider extends AppWidgetProvider {
    @Override
    public void onUpdate(Context context, AppWidgetManager manager, int[] ids) {
        for (int id : ids) {
            updateOne(context, manager, id);
        }
    }

    @Override
    public void onAppWidgetOptionsChanged(Context context, AppWidgetManager manager,
                                          int id, Bundle options) {
        updateOne(context, manager, id);
    }

    private void updateOne(Context context, AppWidgetManager manager, int id) {
        RemoteViews views = new RemoteViews(
                context.getPackageName(), R.layout.widget_test);
        String time = new SimpleDateFormat("HH:mm:ss", Locale.US).format(new Date());
        Bundle options = manager.getAppWidgetOptions(id);
        int minW = options != null
                ? options.getInt(AppWidgetManager.OPTION_APPWIDGET_MIN_WIDTH) : -1;
        int minH = options != null
                ? options.getInt(AppWidgetManager.OPTION_APPWIDGET_MIN_HEIGHT) : -1;
        views.setTextViewText(R.id.widget_test_text,
                "rustyhome test widget\nid=" + id + " · " + time
                        + "\noptions " + minW + "x" + minH + "dp");
        manager.updateAppWidget(id, views);
    }
}
