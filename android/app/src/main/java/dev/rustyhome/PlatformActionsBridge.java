package dev.rustyhome;

import android.app.Activity;
import android.app.SearchManager;
import android.content.ActivityNotFoundException;
import android.content.Context;
import android.content.Intent;
import android.content.pm.PackageManager;
import android.hardware.camera2.CameraAccessException;
import android.hardware.camera2.CameraCharacteristics;
import android.hardware.camera2.CameraManager;
import android.net.Uri;
import android.os.Handler;
import android.os.Looper;
import android.provider.AlarmClock;
import android.provider.MediaStore;
import android.provider.Settings;

import java.util.Locale;

/**
 * Quick platform actions for the shell (torch, camera, calculator,
 * alarm/timer, settings pages, web search, dial/message), called
 * from Rust via JNI like {@link LauncherBridge}. Everything here
 * is an intent to another app or a permission-free system API:
 * no new manifest permission is needed or declared, nothing
 * touches the network from this process, and no action runs
 * except when the shell calls it (the shell must only call
 * {@code web_search} / {@code dial} / {@code message} on an
 * explicit user tap — the query/number then goes to the browser /
 * dialer / messaging app the user sees, never anywhere else).
 *
 * <p>One dispatch entry point, {@link #action(Activity, String,
 * String)}, so the shell has a single bridge command to learn.
 * Commands and their {@code arg} (tab-separated fields; labels
 * and bodies must not contain tab/newline — they are flattened
 * and capped here regardless):
 * <ul>
 *   <li>{@code torch_toggle} — arg "" → "ok\t0" or "ok\t1" (new
 *       state). CameraManager.setTorchMode; needs no CAMERA
 *       permission. Error when the device has no flash unit.</li>
 *   <li>{@code torch_set} — arg "0"/"1" → "ok\t0"/"ok\t1".</li>
 *   <li>{@code torch_state} — arg "" → "ok\t0"/"ok\t1".</li>
 *   <li>{@code camera_open} — arg ""/"photo"/"video" → "ok".
 *       STILL_IMAGE_CAMERA, then IMAGE_CAPTURE (video:
 *       VIDEO_CAPTURE, then IMAGE_CAPTURE).</li>
 *   <li>{@code calculator_open} — arg "" → "ok". MAIN +
 *       CATEGORY_APP_CALCULATOR, then known calculator packages.</li>
 *   <li>{@code alarm_set} — arg "hour\tminute[\tlabel]" →
 *       "ok" when the clock app accepted the set-alarm intent,
 *       "ok\tfallback_show_alarms" when it refused (some clock
 *       apps demand the SET_ALARM permission, which rustyhome
 *       deliberately does not declare) and the alarms list was
 *       opened instead — the shell should tell the user the
 *       alarm was NOT set in that case. SKIP_UI is never used:
 *       the clock app always shows its confirmation UI.</li>
 *   <li>{@code alarm_show} — arg "" → "ok" (SHOW_ALARMS).</li>
 *   <li>{@code timer_set} — arg "seconds[\tlabel]" → "ok" /
 *       "ok\tfallback_show_timers", same caveat as alarm_set.</li>
 *   <li>{@code timer_show} — arg "" → "ok" (SHOW_TIMERS).</li>
 *   <li>{@code settings_open} — arg page, one of
 *       wifi|bluetooth|display|apps|battery|sound|location|main
 *       → "ok", or "ok\tfallback_main" when the page intent had
 *       no handler and main Settings opened instead. Battery is
 *       the battery-usage summary, then battery-saver settings,
 *       then main.</li>
 *   <li>{@code web_search} — arg "query" or
 *       "query\turlTemplate" where urlTemplate contains "%s" and
 *       starts with https:// or http:// (the shell/user picks
 *       the engine; this bridge hardcodes none) → "ok". Without
 *       a template, ACTION_WEB_SEARCH goes to whatever app
 *       handles it; no handler is an honest error, never a
 *       silently chosen search engine.</li>
 *   <li>{@code dial} — arg number → "ok". ACTION_DIAL with the
 *       number prefilled; the user presses call. No CALL_PHONE
 *       permission, nothing is dialed by us.</li>
 *   <li>{@code message} — arg "number[\tbody]" → "ok".
 *       ACTION_SENDTO smsto: with the body prefilled; the user
 *       presses send. No SEND_SMS permission.</li>
 *   <li>{@code lock_screen} — always
 *       "unsupported: ..." Locking needs device-admin
 *       (DevicePolicyManager.lockNow) or an accessibility
 *       service (GLOBAL_ACTION_LOCK_SCREEN); rustyhome is
 *       neither and will not become either for this. The shell
 *       should grey the action out (see capabilities).</li>
 * </ul>
 * Returns are "ok" / "ok\t&lt;detail&gt;" on success,
 * "error: &lt;reason&gt;" on failure and "unsupported:
 * &lt;reason&gt;" for lock_screen. Unknown commands are an
 * error, never a silent no-op.
 *
 * <p>{@link #capabilities(Activity)} returns one line per action
 * group, "name\t1-or-0\tdetail", names: torch, camera,
 * calculator, alarm, timer, settings, web_search, dial, message,
 * lock_screen (always 0). Resolution results are cached for
 * {@value #CAPABILITIES_TTL_MS} ms so opening a quick-actions
 * surface does not re-query PackageManager on old devices; a
 * newly installed handler app can therefore take up to that
 * long to appear (the action itself is never gated on the
 * cache — it always tries the real intent).
 *
 * <p>Torch/camera availability is scanned once and cached;
 * a camera-availability callback invalidates the cache when a
 * camera appears/disappears. Torch state is tracked via
 * TorchCallback, which also reports changes made outside
 * rustyhome (quick-settings tile) as a "torch_changed 0/1"
 * event via {@link LauncherBridge#queueEvent} — the initial
 * state report on registration is not queued, only changes.
 */
public final class PlatformActionsBridge {
    private PlatformActionsBridge() {}

    private static final long CAPABILITIES_TTL_MS = 5 * 60 * 1000;
    private static final int MAX_LABEL_CHARS = 100;
    private static final int MAX_QUERY_CHARS = 512;
    private static final int MAX_BODY_CHARS = 1000;
    private static final int MAX_NUMBER_CHARS = 32;
    private static final int MAX_TIMER_SECONDS = 7 * 24 * 3600;
    private static final long TORCH_STATE_WAIT_MS = 500;

    private static final String[] CALCULATOR_PACKAGES = {
            "com.google.android.calculator",
            "com.android.calculator2",
            "com.sec.android.app.popupcalculator",
            "com.miui.calculator",
            "com.oneplus.calculator",
            "com.coloros.calculator",
    };

    // ---- torch state (guarded by PlatformActionsBridge.class) -----------
    private static boolean torchScanned;
    private static String torchCameraId; // null = no flash unit found
    private static boolean torchCallbackRegistered;
    private static Boolean torchOn; // null = not yet reported
    private static final Object TORCH_STATE_LOCK = new Object();

    private static String capabilitiesCache;
    private static long capabilitiesCacheAtMs;

    private static String sanitize(String s) {
        if (s == null) return "";
        return s.replace('\t', ' ').replace('\n', ' ').replace('\r', ' ');
    }

    private static String errorString(Exception e) {
        String msg = e.getMessage();
        return "error: " + e.getClass().getSimpleName()
                + (msg == null || msg.isEmpty() ? "" : ": " + sanitize(msg));
    }

    private static String flat(String s, int maxChars) {
        String out = sanitize(s).trim();
        return out.length() > maxChars ? out.substring(0, maxChars) : out;
    }

    /** Dispatch one platform action. See class doc for commands. */
    public static String action(Activity activity, String command, String arg) {
        if (activity == null) return "error: no activity";
        if (command == null) return "error: null command";
        String a = arg == null ? "" : arg;
        try {
            switch (command) {
                case "torch_toggle": return torchToggle(activity);
                case "torch_set": return torchSet(activity, "1".equals(a.trim()));
                case "torch_state": return torchState(activity);
                case "camera_open": return cameraOpen(activity, a.trim());
                case "calculator_open": return calculatorOpen(activity);
                case "alarm_set": return alarmSet(activity, a);
                case "alarm_show":
                    return start(activity, new Intent(AlarmClock.ACTION_SHOW_ALARMS));
                case "timer_set": return timerSet(activity, a);
                case "timer_show":
                    return start(activity, new Intent(AlarmClock.ACTION_SHOW_TIMERS));
                case "settings_open": return settingsOpen(activity, a.trim());
                case "web_search": return webSearch(activity, a);
                case "dial": return dial(activity, a);
                case "message": return message(activity, a);
                case "lock_screen":
                    return "unsupported: locking the screen requires device-admin"
                            + " or an accessibility service, neither of which"
                            + " rustyhome uses";
                default:
                    return "error: unknown platform action " + sanitize(command);
            }
        } catch (Exception e) {
            return errorString(e);
        }
    }

    /** Start an intent, mapping ActivityNotFound to an error string. */
    private static String start(Activity activity, Intent intent) {
        try {
            activity.startActivity(intent);
            return "ok";
        } catch (ActivityNotFoundException e) {
            return "error: no app handles this action";
        } catch (Exception e) {
            return errorString(e);
        }
    }

    // ---- torch ------------------------------------------------------------

    private static CameraManager cameraManager(Activity activity) {
        return (CameraManager) activity.getSystemService(Context.CAMERA_SERVICE);
    }

    /**
     * The flash-unit camera id, scanned once and cached (back
     * camera preferred). Null when no camera has a flash.
     * Registers the torch/availability callbacks on first scan.
     */
    private static String torchCameraId(Activity activity) {
        synchronized (PlatformActionsBridge.class) {
            if (torchScanned) return torchCameraId;
        }
        CameraManager manager = cameraManager(activity);
        String found = null;
        if (manager != null) {
            try {
                String fallback = null;
                for (String id : manager.getCameraIdList()) {
                    CameraCharacteristics chars =
                            manager.getCameraCharacteristics(id);
                    Boolean flash = chars.get(
                            CameraCharacteristics.FLASH_INFO_AVAILABLE);
                    if (flash == null || !flash) continue;
                    Integer facing = chars.get(
                            CameraCharacteristics.LENS_FACING);
                    if (facing != null
                            && facing == CameraCharacteristics.LENS_FACING_BACK) {
                        found = id;
                        break;
                    }
                    if (fallback == null) fallback = id;
                }
                if (found == null) found = fallback;
            } catch (Exception e) {
                found = null;
            }
        }
        synchronized (PlatformActionsBridge.class) {
            torchCameraId = found;
            torchScanned = true;
        }
        if (manager != null && found != null) registerTorchCallbacks(manager);
        return found;
    }

    private static void registerTorchCallbacks(CameraManager manager) {
        synchronized (PlatformActionsBridge.class) {
            if (torchCallbackRegistered) return;
            torchCallbackRegistered = true;
        }
        Handler main = new Handler(Looper.getMainLooper());
        try {
            manager.registerTorchCallback(new CameraManager.TorchCallback() {
                @Override public void onTorchModeChanged(String cameraId, boolean enabled) {
                    Boolean previous;
                    synchronized (TORCH_STATE_LOCK) {
                        previous = torchOn;
                        torchOn = enabled;
                        TORCH_STATE_LOCK.notifyAll();
                    }
                    // Only changes, not the initial state report
                    // registration triggers: the shell reads state
                    // from torch_state / toggle results.
                    if (previous != null && previous != enabled) {
                        LauncherBridge.queueEvent(
                                "torch_changed " + (enabled ? "1" : "0"));
                    }
                }
                @Override public void onTorchModeUnavailable(String cameraId) {
                    synchronized (TORCH_STATE_LOCK) {
                        torchOn = null;
                        TORCH_STATE_LOCK.notifyAll();
                    }
                }
            }, main);
        } catch (Exception e) {
            // State tracking is best-effort; set/toggle still work
            // (toggle reports an error if state stays unknown).
        }
        try {
            manager.registerAvailabilityCallback(
                    new CameraManager.AvailabilityCallback() {
                        @Override public void onCameraUnavailable(String cameraId) {
                            invalidateTorchScan(cameraId);
                        }
                        @Override public void onCameraAvailable(String cameraId) {
                            invalidateTorchScan(cameraId);
                        }
                    }, main);
        } catch (Exception e) {
            // Cache invalidation is best-effort; a failed
            // setTorchMode also clears the scan (see torchSet).
        }
    }

    private static void invalidateTorchScan(String cameraId) {
        synchronized (PlatformActionsBridge.class) {
            if (cameraId != null && cameraId.equals(torchCameraId)) {
                torchScanned = false;
                torchCameraId = null;
            }
        }
        synchronized (TORCH_STATE_LOCK) {
            torchOn = null;
            TORCH_STATE_LOCK.notifyAll();
        }
    }

    /**
     * Current torch state, waiting briefly for the callback's
     * initial report on first use. Null when unknown (no flash,
     * or the report never arrived). Never waits on the main
     * thread, where the callback itself is delivered.
     */
    private static Boolean awaitTorchState(Activity activity) {
        if (torchCameraId(activity) == null) return null;
        synchronized (TORCH_STATE_LOCK) {
            if (torchOn != null) return torchOn;
            if (Looper.myLooper() == Looper.getMainLooper()) return null;
            long deadline = System.currentTimeMillis() + TORCH_STATE_WAIT_MS;
            while (torchOn == null) {
                long remaining = deadline - System.currentTimeMillis();
                if (remaining <= 0) break;
                try {
                    TORCH_STATE_LOCK.wait(remaining);
                } catch (InterruptedException e) {
                    Thread.currentThread().interrupt();
                    break;
                }
            }
            return torchOn;
        }
    }

    private static String torchState(Activity activity) {
        if (torchCameraId(activity) == null) return "error: no flash unit";
        Boolean on = awaitTorchState(activity);
        if (on == null) return "error: torch state unknown";
        return "ok\t" + (on ? "1" : "0");
    }

    private static String torchSet(Activity activity, boolean on) {
        String id = torchCameraId(activity);
        if (id == null) return "error: no flash unit";
        CameraManager manager = cameraManager(activity);
        if (manager == null) return "error: CameraManager unavailable";
        try {
            manager.setTorchMode(id, on);
        } catch (CameraAccessException | IllegalArgumentException e) {
            // Stale cached id (camera gone / in use): drop the
            // scan so the next call re-resolves, report honestly.
            synchronized (PlatformActionsBridge.class) {
                torchScanned = false;
                torchCameraId = null;
            }
            return errorString(e);
        }
        synchronized (TORCH_STATE_LOCK) {
            torchOn = on;
            TORCH_STATE_LOCK.notifyAll();
        }
        return "ok\t" + (on ? "1" : "0");
    }

    private static String torchToggle(Activity activity) {
        if (torchCameraId(activity) == null) return "error: no flash unit";
        Boolean on = awaitTorchState(activity);
        if (on == null) return "error: torch state unknown";
        return torchSet(activity, !on);
    }

    // ---- camera / calculator ------------------------------------------------

    private static String cameraOpen(Activity activity, String mode) {
        String[] actions;
        if ("video".equals(mode)) {
            actions = new String[]{
                    MediaStore.ACTION_VIDEO_CAPTURE,
                    MediaStore.ACTION_IMAGE_CAPTURE};
        } else if (mode.isEmpty() || "photo".equals(mode)) {
            actions = new String[]{
                    "android.media.action.STILL_IMAGE_CAMERA",
                    MediaStore.ACTION_IMAGE_CAPTURE};
        } else {
            return "error: unknown camera mode " + sanitize(mode);
        }
        for (String actionName : actions) {
            try {
                activity.startActivity(new Intent(actionName));
                return "ok";
            } catch (ActivityNotFoundException e) {
                // try the next form
            }
        }
        return "error: no camera app found";
    }

    private static String calculatorOpen(Activity activity) {
        Intent intent = new Intent(Intent.ACTION_MAIN)
                .addCategory(Intent.CATEGORY_APP_CALCULATOR);
        try {
            activity.startActivity(intent);
            return "ok";
        } catch (ActivityNotFoundException e) {
            // fall through to known packages
        }
        PackageManager pm = activity.getPackageManager();
        for (String pkg : CALCULATOR_PACKAGES) {
            try {
                Intent launch = pm.getLaunchIntentForPackage(pkg);
                if (launch != null) {
                    activity.startActivity(launch);
                    return "ok";
                }
            } catch (Exception e) {
                // try the next package
            }
        }
        return "error: no calculator app found";
    }

    // ---- alarm / timer --------------------------------------------------------

    private static String alarmSet(Activity activity, String arg) {
        String[] parts = arg.split("\t", -1);
        if (parts.length < 2) return "error: alarm_set needs hour and minute";
        int hour;
        int minute;
        try {
            hour = Integer.parseInt(parts[0].trim());
            minute = Integer.parseInt(parts[1].trim());
        } catch (NumberFormatException e) {
            return "error: alarm hour/minute not a number";
        }
        if (hour < 0 || hour > 23 || minute < 0 || minute > 59) {
            return "error: alarm time out of range";
        }
        Intent intent = new Intent(AlarmClock.ACTION_SET_ALARM)
                .putExtra(AlarmClock.EXTRA_HOUR, hour)
                .putExtra(AlarmClock.EXTRA_MINUTES, minute);
        // EXTRA_SKIP_UI deliberately never set: it is the part
        // that requires the SET_ALARM permission, and the clock
        // app's own confirmation UI is the honest UX anyway.
        if (parts.length > 2) {
            String label = flat(parts[2], MAX_LABEL_CHARS);
            if (!label.isEmpty()) intent.putExtra(AlarmClock.EXTRA_MESSAGE, label);
        }
        try {
            activity.startActivity(intent);
            return "ok";
        } catch (Exception e) {
            // No clock app, or it demands SET_ALARM: open the
            // alarms list so the user can still set it by hand,
            // and say so in the detail field.
            String shown = start(activity, new Intent(AlarmClock.ACTION_SHOW_ALARMS));
            return "ok".equals(shown) ? "ok\tfallback_show_alarms" : shown;
        }
    }

    private static String timerSet(Activity activity, String arg) {
        String[] parts = arg.split("\t", -1);
        int seconds;
        try {
            seconds = Integer.parseInt(parts[0].trim());
        } catch (Exception e) {
            return "error: timer seconds not a number";
        }
        if (seconds <= 0 || seconds > MAX_TIMER_SECONDS) {
            return "error: timer length out of range";
        }
        Intent intent = new Intent(AlarmClock.ACTION_SET_TIMER)
                .putExtra(AlarmClock.EXTRA_LENGTH, seconds);
        if (parts.length > 1) {
            String label = flat(parts[1], MAX_LABEL_CHARS);
            if (!label.isEmpty()) intent.putExtra(AlarmClock.EXTRA_MESSAGE, label);
        }
        try {
            activity.startActivity(intent);
            return "ok";
        } catch (Exception e) {
            String shown = start(activity, new Intent(AlarmClock.ACTION_SHOW_TIMERS));
            return "ok".equals(shown) ? "ok\tfallback_show_timers" : shown;
        }
    }

    // ---- settings pages ---------------------------------------------------------

    private static String settingsOpen(Activity activity, String page) {
        String[] actions;
        switch (page) {
            case "wifi":
                actions = new String[]{Settings.ACTION_WIFI_SETTINGS};
                break;
            case "bluetooth":
                actions = new String[]{Settings.ACTION_BLUETOOTH_SETTINGS};
                break;
            case "display":
                actions = new String[]{Settings.ACTION_DISPLAY_SETTINGS};
                break;
            case "apps":
                actions = new String[]{Settings.ACTION_APPLICATION_SETTINGS};
                break;
            case "battery":
                actions = new String[]{
                        Intent.ACTION_POWER_USAGE_SUMMARY,
                        Settings.ACTION_BATTERY_SAVER_SETTINGS};
                break;
            case "sound":
                actions = new String[]{Settings.ACTION_SOUND_SETTINGS};
                break;
            case "location":
                actions = new String[]{Settings.ACTION_LOCATION_SOURCE_SETTINGS};
                break;
            case "mobile-network":
                actions = new String[]{Settings.ACTION_NETWORK_OPERATOR_SETTINGS,
                        Settings.ACTION_WIRELESS_SETTINGS};
                break;
            case "storage":
                actions = new String[]{Settings.ACTION_INTERNAL_STORAGE_SETTINGS,
                        Settings.ACTION_MEMORY_CARD_SETTINGS};
                break;
            case "notifications":
                actions = new String[]{Settings.ACTION_APP_NOTIFICATION_SETTINGS,
                        Settings.ACTION_NOTIFICATION_LISTENER_SETTINGS};
                break;
            case "wallpaper":
                actions = new String[]{Intent.ACTION_SET_WALLPAPER};
                break;
            case "accessibility":
                actions = new String[]{Settings.ACTION_ACCESSIBILITY_SETTINGS};
                break;
            case "privacy":
                actions = new String[]{Settings.ACTION_PRIVACY_SETTINGS};
                break;
            case "security":
                actions = new String[]{Settings.ACTION_SECURITY_SETTINGS};
                break;
            case "date-time":
                actions = new String[]{Settings.ACTION_DATE_SETTINGS};
                break;
            case "language":
                actions = new String[]{Settings.ACTION_LOCALE_SETTINGS,
                        Settings.ACTION_INPUT_METHOD_SETTINGS};
                break;
            case "about":
                actions = new String[]{Settings.ACTION_DEVICE_INFO_SETTINGS};
                break;
            case "main":
                actions = new String[]{Settings.ACTION_SETTINGS};
                break;
            default:
                return "error: unknown settings page " + sanitize(page);
        }
        for (String actionName : actions) {
            try {
                activity.startActivity(new Intent(actionName));
                return "ok";
            } catch (ActivityNotFoundException e) {
                // try the next form, then main settings below
            }
        }
        if (!"main".equals(page)) {
            String shown = start(activity, new Intent(Settings.ACTION_SETTINGS));
            return "ok".equals(shown) ? "ok\tfallback_main" : shown;
        }
        return "error: no settings app found";
    }

    // ---- web search / dial / message ---------------------------------------------
    // Tap-only actions: the shell calls these solely from an
    // explicit user tap. The query/number/body go to the app the
    // user then sees (browser/dialer/messenger); this process has
    // no INTERNET permission and sends nothing anywhere itself.

    private static String webSearch(Activity activity, String arg) {
        String[] parts = arg.split("\t", -1);
        String query = flat(parts[0], MAX_QUERY_CHARS);
        if (query.isEmpty()) return "error: empty search query";
        if (parts.length > 1 && !parts[1].trim().isEmpty()) {
            String template = parts[1].trim();
            String lower = template.toLowerCase(Locale.ROOT);
            if (!(lower.startsWith("https://") || lower.startsWith("http://"))
                    || !template.contains("%s")) {
                return "error: search url template must be http(s) and contain %s";
            }
            String url = template.replace("%s", Uri.encode(query));
            return start(activity, new Intent(Intent.ACTION_VIEW, Uri.parse(url)));
        }
        Intent intent = new Intent(Intent.ACTION_WEB_SEARCH)
                .putExtra(SearchManager.QUERY, query);
        try {
            activity.startActivity(intent);
            return "ok";
        } catch (ActivityNotFoundException e) {
            return "error: no app handles web search; configure a search url template";
        }
    }

    /**
     * Keep only dialable characters: digits, a leading +, and
     * * # (service codes). Separators people type (space, -, .,
     * parentheses) are dropped. "" when nothing dialable remains.
     */
    private static String cleanNumber(String raw) {
        if (raw == null) return "";
        StringBuilder out = new StringBuilder();
        String trimmed = raw.trim();
        for (int i = 0; i < trimmed.length() && out.length() < MAX_NUMBER_CHARS; i++) {
            char c = trimmed.charAt(i);
            if ((c >= '0' && c <= '9') || c == '*' || c == '#') {
                out.append(c);
            } else if (c == '+' && out.length() == 0) {
                out.append(c);
            }
        }
        // A lone "+" or "*" is not a number.
        boolean hasDigit = false;
        for (int i = 0; i < out.length(); i++) {
            char c = out.charAt(i);
            if (c >= '0' && c <= '9') hasDigit = true;
        }
        return hasDigit ? out.toString() : "";
    }

    private static String dial(Activity activity, String arg) {
        String number = cleanNumber(arg);
        if (number.isEmpty()) return "error: no dialable number";
        // ACTION_DIAL only prefills; the user presses call.
        // Uri.encode keeps # from starting a fragment.
        Intent intent = new Intent(Intent.ACTION_DIAL,
                Uri.parse("tel:" + Uri.encode(number)));
        return start(activity, intent);
    }

    private static String message(Activity activity, String arg) {
        String[] parts = arg.split("\t", -1);
        String number = cleanNumber(parts[0]);
        if (number.isEmpty()) return "error: no dialable number";
        Intent intent = new Intent(Intent.ACTION_SENDTO,
                Uri.parse("smsto:" + Uri.encode(number)));
        if (parts.length > 1) {
            String body = flat(parts[1], MAX_BODY_CHARS);
            if (!body.isEmpty()) intent.putExtra("sms_body", body);
        }
        return start(activity, intent);
    }

    // ---- capabilities -------------------------------------------------------------

    private static boolean resolves(Activity activity, Intent intent) {
        try {
            return activity.getPackageManager()
                    .resolveActivity(intent, PackageManager.MATCH_DEFAULT_ONLY) != null;
        } catch (Exception e) {
            return false;
        }
    }

    /**
     * One "name\t1-or-0\tdetail" line per action group; see class
     * doc. Cached for {@link #CAPABILITIES_TTL_MS}; actions
     * themselves never consult this cache.
     */
    public static String capabilities(Activity activity) {
        if (activity == null) return "";
        long now = System.currentTimeMillis();
        synchronized (PlatformActionsBridge.class) {
            if (capabilitiesCache != null
                    && now - capabilitiesCacheAtMs < CAPABILITIES_TTL_MS) {
                return capabilitiesCache;
            }
        }
        PackageManager pm = activity.getPackageManager();
        boolean calculator = resolves(activity, new Intent(Intent.ACTION_MAIN)
                .addCategory(Intent.CATEGORY_APP_CALCULATOR));
        if (!calculator) {
            for (String pkg : CALCULATOR_PACKAGES) {
                try {
                    if (pm.getLaunchIntentForPackage(pkg) != null) {
                        calculator = true;
                        break;
                    }
                } catch (Exception e) {
                    // keep looking
                }
            }
        }
        StringBuilder sb = new StringBuilder();
        line(sb, "torch", torchCameraId(activity) != null, "flash unit");
        line(sb, "camera",
                resolves(activity, new Intent("android.media.action.STILL_IMAGE_CAMERA"))
                        || resolves(activity, new Intent(MediaStore.ACTION_IMAGE_CAPTURE)),
                "camera app");
        line(sb, "calculator", calculator, "calculator app");
        line(sb, "alarm",
                resolves(activity, new Intent(AlarmClock.ACTION_SHOW_ALARMS))
                        || resolves(activity, new Intent(AlarmClock.ACTION_SET_ALARM)),
                "clock app");
        line(sb, "timer",
                resolves(activity, new Intent(AlarmClock.ACTION_SHOW_TIMERS))
                        || resolves(activity, new Intent(AlarmClock.ACTION_SET_TIMER)),
                "clock app");
        line(sb, "settings",
                resolves(activity, new Intent(Settings.ACTION_SETTINGS)),
                "settings app");
        line(sb, "web_search",
                resolves(activity, new Intent(Intent.ACTION_WEB_SEARCH)),
                "web search handler (or configure a url template)");
        line(sb, "dial",
                resolves(activity, new Intent(Intent.ACTION_DIAL,
                        Uri.parse("tel:123"))),
                "dialer app");
        line(sb, "message",
                resolves(activity, new Intent(Intent.ACTION_SENDTO,
                        Uri.parse("smsto:123"))),
                "messaging app");
        line(sb, "lock_screen", false,
                "requires device-admin or accessibility; not used");
        String result = sb.toString();
        synchronized (PlatformActionsBridge.class) {
            capabilitiesCache = result;
            capabilitiesCacheAtMs = now;
        }
        return result;
    }

    private static void line(StringBuilder sb, String name, boolean available,
                             String detail) {
        sb.append(name).append('\t').append(available ? '1' : '0')
                .append('\t').append(detail).append('\n');
    }
}
