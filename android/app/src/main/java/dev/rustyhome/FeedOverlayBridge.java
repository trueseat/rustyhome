package dev.rustyhome;

import android.app.Activity;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;
import android.content.ServiceConnection;
import android.content.pm.PackageManager;
import android.content.pm.ResolveInfo;
import android.content.pm.ServiceInfo;
import android.net.Uri;
import android.os.Bundle;
import android.os.IBinder;
import android.os.Process;
import android.os.RemoteException;
import android.view.WindowManager;

import com.google.android.libraries.launcherclient.ILauncherOverlay;
import com.google.android.libraries.launcherclient.ILauncherOverlayCallback;

import java.util.List;

/**
 * Launcher side of the Launcher3 -1 panel contract
 * (com.android.launcher3.WINDOW_OVERLAY / ILauncherOverlay).
 * The provider app owns its window and any networking;
 * rustyhome only forwards scroll progress and lifecycle.
 * Binding happens only for the provider the user picked in
 * Settings (default: dev.rustyhome.feed when installed);
 * Off unbinds (kill switch). All overlay calls are oneway
 * and failure-isolated: a dead/slow provider can never block
 * or crash the home screen.
 */
public final class FeedOverlayBridge {
    private FeedOverlayBridge() {}

    public static final String ACTION = "com.android.launcher3.WINDOW_OVERLAY";
    public static final String DEFAULT_PROVIDER_PACKAGE = "dev.rustyhome.feed";

    private static ILauncherOverlay overlay;
    private static ServiceConnection connection;
    private static String boundPackage = "";
    private static String boundClass = "";
    private static int apiVersion = 0;
    private static boolean attached = false;
    private static float lastProgress = 0f;

    private static final ILauncherOverlayCallback CALLBACK =
            new ILauncherOverlayCallback.Stub() {
                @Override public void overlayScrollChanged(float progress) {
                    lastProgress = progress;
                    LauncherBridge.queueEvent("feed_progress " + progress);
                }
                @Override public void overlayStatusChanged(int status) {
                    LauncherBridge.queueEvent("feed_status " + status);
                }
            };

    // Per-binder death recipient: a stale binder dying after a
    // rebind must not clear the new connection.
    private static IBinder.DeathRecipient deathRecipient(IBinder service) {
        return () -> {
            synchronized (FeedOverlayBridge.class) {
                if (overlay == null || overlay.asBinder() != service) return;
                overlay = null;
                attached = false;
                lastProgress = 0f;
            }
            LauncherBridge.queueEvent("feed_died " + boundPackage);
        };
    }

    /** TSV lines: package \t class \t label \t apiVersion. */
    public static String listProviders(Activity activity) {
        StringBuilder out = new StringBuilder();
        try {
            PackageManager pm = activity.getPackageManager();
            List<ResolveInfo> found = pm.queryIntentServices(
                    new Intent(ACTION), PackageManager.GET_META_DATA);
            for (ResolveInfo info : found) {
                ServiceInfo si = info.serviceInfo;
                if (si == null) continue;
                int api = 0;
                if (si.metaData != null) {
                    api = si.metaData.getInt("service.api.version", 0);
                }
                CharSequence label = si.loadLabel(pm);
                out.append(si.packageName).append('\t')
                        .append(si.name).append('\t')
                        .append(flat(label == null ? si.packageName : label.toString()))
                        .append('\t').append(api).append('\n');
            }
        } catch (Exception ignored) {
            // Discovery failure = no providers; shell shows hint.
        }
        return out.toString();
    }

    public static synchronized String bind(Activity activity, String pkg, String cls) {
        if (pkg == null || pkg.isEmpty() || cls == null || cls.isEmpty()) {
            return "error: empty provider";
        }
        if (overlay != null && pkg.equals(boundPackage) && cls.equals(boundClass)) {
            // Already connected: re-announce it, or a shell that
            // reset its state (provider reselected) would wait
            // forever for an onServiceConnected that already fired.
            LauncherBridge.queueEvent("feed_connected " + boundPackage);
            return "ok";
        }
        unbind(activity);
        boundPackage = pkg;
        boundClass = cls;
        apiVersion = readApiVersion(activity, pkg, cls);
        Intent intent = new Intent(ACTION);
        intent.setComponent(new ComponentName(pkg, cls));
        intent.setData(Uri.parse("app://" + activity.getPackageName()
                + ":" + Process.myUid() + "?v=7&cv=9"));
        connection = new ServiceConnection() {
            @Override public void onServiceConnected(ComponentName name, IBinder service) {
                if (connection != this) return; // stale connection
                try {
                    overlay = ILauncherOverlay.Stub.asInterface(service);
                    if (service != null) service.linkToDeath(deathRecipient(service), 0);
                    if (!attach(activity)) {
                        // Attach failed: not a usable connection.
                        // Report failure only (never a following
                        // feed_connected that would clear it); the
                        // shell clears its bound state and the next
                        // bind unbinds this connection first.
                        overlay = null;
                        attached = false;
                        LauncherBridge.queueEvent("feed_failed attach " + boundPackage);
                        return;
                    }
                    LauncherBridge.queueEvent("feed_connected " + boundPackage);
                } catch (Exception e) {
                    overlay = null;
                    attached = false;
                    LauncherBridge.queueEvent("feed_failed connect " + boundPackage);
                }
            }
            @Override public void onServiceDisconnected(ComponentName name) {
                if (connection != this) return;
                overlay = null;
                attached = false;
                LauncherBridge.queueEvent("feed_disconnected " + boundPackage);
            }
            @Override public void onBindingDied(ComponentName name) {
                if (connection != this) return;
                overlay = null;
                attached = false;
                LauncherBridge.queueEvent("feed_died " + boundPackage);
            }
            @Override public void onNullBinding(ComponentName name) {
                if (connection != this) return;
                overlay = null;
                LauncherBridge.queueEvent("feed_failed null_binding " + boundPackage);
            }
        };
        try {
            boolean ok = activity.bindService(intent, connection,
                    Context.BIND_AUTO_CREATE);
            return ok ? "ok" : "error: bind refused";
        } catch (Exception e) {
            connection = null;
            return "error: bind failed";
        }
    }

    private static int readApiVersion(Activity activity, String pkg, String cls) {
        try {
            ServiceInfo si = activity.getPackageManager().getServiceInfo(
                    new ComponentName(pkg, cls), PackageManager.GET_META_DATA);
            if (si.metaData != null) {
                return si.metaData.getInt("service.api.version", 0);
            }
        } catch (Exception ignored) {}
        return 0;
    }

    private static boolean attach(Activity activity) {
        if (overlay == null) return false;
        try {
            WindowManager.LayoutParams lp =
                    new WindowManager.LayoutParams();
            lp.copyFrom(activity.getWindow().getAttributes());
            if (apiVersion >= 3) {
                Bundle bundle = new Bundle();
                bundle.putParcelable("layout_params", lp);
                overlay.windowAttached2(bundle, CALLBACK);
            } else {
                overlay.windowAttached(lp, CALLBACK, 0);
            }
            attached = true;
            if (apiVersion >= 4) {
                try { overlay.setActivityState(1); } catch (Exception ignored) {}
            }
            return true;
        } catch (Exception e) {
            attached = false;
            return false;
        }
    }

    /** phase: start | move | end. Progress 0..1. */
    public static synchronized String scroll(Activity activity, String arg) {
        String[] parts = arg.split("\\t", -1);
        String phase = parts.length > 0 ? parts[0] : "";
        float progress = 0f;
        try { progress = Float.parseFloat(parts.length > 1 ? parts[1] : "0"); } catch (Exception ignored) {}
        if (overlay == null) return "error: not bound";
        float p = Math.max(0f, Math.min(1f, progress));
        try {
            switch (phase) {
                case "start": overlay.startScroll(); break;
                case "move": overlay.onScroll(p); lastProgress = p; break;
                case "end": overlay.endScroll(); break;
                default: return "error: bad phase";
            }
            return "ok";
        } catch (RemoteException | RuntimeException e) {
            // No feed_died event here: the synchronous error is
            // the signal (the shell queues/rebinds on it). An
            // async event would arrive after that rebind and
            // wrongly clear the new binding as "died".
            overlay = null;
            attached = false;
            return "error: provider died";
        }
    }

    public static synchronized String open(Activity activity) {
        if (overlay == null) return "error: not bound";
        try {
            overlay.openOverlay(0);
            lastProgress = 1f;
            return "ok";
        } catch (Exception e) {
            // Synchronous error only, as in scroll(): the shell
            // queues the open and rebinds; a queued feed_died
            // would land after the rebind and clear it.
            overlay = null;
            attached = false;
            return "error: provider died";
        }
    }

    public static synchronized String close(Activity activity) {
        if (overlay == null) return "ok";
        try {
            overlay.closeOverlay(0);
            lastProgress = 0f;
            return "ok";
        } catch (Exception e) {
            overlay = null;
            return "ok";
        }
    }

    public static synchronized String unbind(Activity activity) {
        try {
            if (overlay != null) {
                try { overlay.closeOverlay(0); } catch (Exception ignored) {}
                try { overlay.windowDetached(false); } catch (Exception ignored) {}
            }
        } finally {
            overlay = null;
            attached = false;
            lastProgress = 0f;
            if (connection != null) {
                try { activity.unbindService(connection); } catch (Exception ignored) {}
                connection = null;
            }
            boundPackage = "";
            boundClass = "";
        }
        return "ok";
    }

    /** boundPackage \t attached(0/1) \t progress \t apiVersion */
    public static synchronized String status(Activity activity) {
        return boundPackage + "\t" + (attached ? "1" : "0")
                + "\t" + lastProgress + "\t" + apiVersion;
    }

    private static String flat(String s) {
        return s.replace('\t', ' ').replace('\n', ' ').replace('\r', ' ');
    }
}
