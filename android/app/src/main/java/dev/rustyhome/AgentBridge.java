package dev.rustyhome;

import android.content.Context;
import android.content.pm.PackageManager;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.os.Message;
import android.os.Messenger;
import android.os.RemoteException;
import android.os.SystemClock;
import android.util.Base64;

import java.nio.charset.StandardCharsets;
import java.util.ArrayDeque;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.concurrent.atomic.AtomicLong;

/**
 * Agent request bridge behind {@link AgentService}: other apps send
 * JSON (JSON-RPC by convention; this class does not parse it) and
 * the Rust shell decides what, if anything, to do with it.
 *
 * <p>Protocol (Messenger IPC):
 * <ul>
 *   <li>Request: {@code what=1}, data Bundle {@code "json"} = request
 *       JSON string (max 64 KiB UTF-8), {@code replyTo} = a Messenger
 *       for the response (required; requests without one are dropped).</li>
 *   <li>Response: {@code what=2}, data Bundle {@code "json"} = response
 *       JSON string, sent to the request's {@code replyTo}.</li>
 * </ul>
 *
 * <p>Trust model: the service is exported with no permission, so any
 * app can <em>ask</em>. Nothing is executed here: each accepted
 * request is queued to Rust as a platform event
 * {@code "agent_request <reqId> <callerPackage> <base64(json)>"}
 * (via {@link LauncherBridge#queueEvent}), and the shell's
 * capability prompt — showing the caller package — gates any action
 * before it calls {@link #respond(String, String)}. Caller identity
 * comes from {@code Message.sendingUid}, which the system sets for
 * Messenger-delivered messages (public since API 21; minSdk is 26)
 * and the sender cannot spoof; packages are resolved with
 * {@code PackageManager.getPackagesForUid}. If the uid is unknown
 * (-1) or resolves to no package, the caller is reported as
 * {@code "unknown"} and the shell prompt must treat it as such.
 * (The uid seen in {@code onBind} is recorded for diagnostics only:
 * the Messenger binder is shared by all clients, so it cannot
 * attribute individual messages.)
 *
 * <p>Abuse caps, all answered with a JSON-RPC error response
 * ({@code {"jsonrpc":"2.0","id":null,"error":{...}}}) rather than
 * silence where a replyTo exists: 64 KiB request/response size,
 * 30 requests/minute per caller uid, 64 pending requests total,
 * and a 120 s timeout per request if the shell never responds.
 */
public final class AgentBridge {
    private AgentBridge() {}

    public static final String ACTION_AGENT_SERVICE =
            "dev.rustyhome.action.AGENT_SERVICE";
    public static final int WHAT_REQUEST = 1;
    public static final int WHAT_RESPONSE = 2;
    public static final int MAX_JSON_BYTES = 64 * 1024;
    public static final long REQUEST_TIMEOUT_MS = 120_000;
    public static final int RATE_LIMIT_PER_MINUTE = 30;
    public static final int MAX_PENDING = 64;

    private static final Handler MAIN = new Handler(Looper.getMainLooper());
    private static final AtomicLong NEXT_ID = new AtomicLong(1);

    private static final class Pending {
        final Messenger replyTo;
        final long createdMs;
        final String callerPackage;
        Runnable timeout;

        Pending(Messenger replyTo, long createdMs, String callerPackage) {
            this.replyTo = replyTo;
            this.createdMs = createdMs;
            this.callerPackage = callerPackage;
        }
    }

    // Guarded by AgentBridge.class. respond() is called from the
    // Rust/JNI thread; handleMessage runs on the main looper.
    private static final Map<String, Pending> PENDING = new HashMap<>();
    private static final Map<Integer, ArrayDeque<Long>> RATE = new HashMap<>();
    private static int lastBindUid = -1;
    private static String lastBindPackages = "";
    private static long acceptedCount;
    private static long rejectedCount;

    private static long nowMs() {
        return SystemClock.elapsedRealtime();
    }

    /** Record the binder caller seen in AgentService.onBind (diagnostics). */
    static void noteBind(Context context, int uid) {
        String packages = packagesForUid(context, uid);
        synchronized (AgentBridge.class) {
            lastBindUid = uid;
            lastBindPackages = packages;
        }
    }

    private static String packagesForUid(Context context, int uid) {
        if (uid <= 0) return "";
        try {
            PackageManager pm = context.getPackageManager();
            String[] packages = pm != null ? pm.getPackagesForUid(uid) : null;
            if (packages == null || packages.length == 0) return "";
            StringBuilder sb = new StringBuilder(packages[0]);
            for (int i = 1; i < packages.length; i++) {
                sb.append('+').append(packages[i]);
            }
            return sb.toString();
        } catch (Exception e) {
            return "";
        }
    }

    /** Caller package token for the shell prompt/event: first package, or "unknown". */
    private static String callerPackage(Context context, int uid) {
        String packages = packagesForUid(context, uid);
        if (packages.isEmpty()) return "unknown";
        int plus = packages.indexOf('+');
        String first = plus >= 0 ? packages.substring(0, plus) : packages;
        // Event tokens are space-separated; package names never
        // contain spaces, but never trust that blindly.
        return first.replace(' ', '_').replace('\n', '_');
    }

    private static String errorJson(int code, String message) {
        return "{\"jsonrpc\":\"2.0\",\"id\":null,\"error\":{\"code\":" + code
                + ",\"message\":\"" + message + "\"}}";
    }

    private static boolean sendJson(Messenger replyTo, String json) {
        if (replyTo == null) return false;
        Message msg = Message.obtain(null, WHAT_RESPONSE);
        Bundle data = new Bundle();
        data.putString("json", json);
        msg.setData(data);
        try {
            replyTo.send(msg);
            return true;
        } catch (RemoteException e) {
            return false;
        }
    }

    private static void reject(Messenger replyTo, int code, String message) {
        synchronized (AgentBridge.class) {
            rejectedCount++;
        }
        sendJson(replyTo, errorJson(code, message));
    }

    /** Sliding-window rate check; records the request if allowed. */
    private static boolean rateAllowed(int uid, long now) {
        synchronized (AgentBridge.class) {
            ArrayDeque<Long> hits = RATE.get(uid);
            if (hits == null) {
                hits = new ArrayDeque<>();
                RATE.put(uid, hits);
            }
            while (!hits.isEmpty() && now - hits.peekFirst() >= 60_000) {
                hits.pollFirst();
            }
            if (hits.size() >= RATE_LIMIT_PER_MINUTE) return false;
            hits.addLast(now);
            return true;
        }
    }

    /** Expire pending requests older than the timeout (error response). */
    private static void sweepExpired(long now) {
        List<Pending> expired = new ArrayList<>();
        synchronized (AgentBridge.class) {
            List<String> ids = new ArrayList<>();
            for (Map.Entry<String, Pending> e : PENDING.entrySet()) {
                if (now - e.getValue().createdMs >= REQUEST_TIMEOUT_MS) {
                    ids.add(e.getKey());
                }
            }
            for (String id : ids) {
                Pending pending = PENDING.remove(id);
                if (pending != null) {
                    if (pending.timeout != null) {
                        MAIN.removeCallbacks(pending.timeout);
                    }
                    expired.add(pending);
                }
            }
        }
        for (Pending pending : expired) {
            reject(pending.replyTo, -32001,
                    "timeout: no response from rustyhome shell");
        }
    }

    /**
     * Handle one Messenger message (main looper). Accepted requests
     * are queued to Rust as
     * {@code "agent_request <reqId> <callerPackage> <base64(json)>"};
     * the shell answers with {@link #respond(String, String)}.
     */
    static void handleMessage(Context context, Message msg) {
        if (msg == null || msg.what != WHAT_REQUEST) return;
        Messenger replyTo = msg.replyTo;
        if (replyTo == null) {
            synchronized (AgentBridge.class) {
                rejectedCount++;
            }
            return;
        }
        long now = nowMs();
        sweepExpired(now);
        Bundle data = msg.getData();
        String json = data != null ? data.getString("json") : null;
        if (json == null || json.isEmpty()) {
            reject(replyTo, -32600, "invalid request: missing json");
            return;
        }
        byte[] jsonBytes = json.getBytes(StandardCharsets.UTF_8);
        if (jsonBytes.length > MAX_JSON_BYTES) {
            reject(replyTo, -32600, "invalid request: json exceeds 64 KiB");
            return;
        }
        int uid = msg.sendingUid;
        if (!rateAllowed(uid, now)) {
            reject(replyTo, -32000, "rate limited: 30 requests per minute");
            return;
        }
        String caller = callerPackage(context, uid);
        final String reqId = "r" + NEXT_ID.getAndIncrement();
        final Pending pending = new Pending(replyTo, now, caller);
        synchronized (AgentBridge.class) {
            if (PENDING.size() >= MAX_PENDING) {
                reject(replyTo, -32000, "too many pending agent requests");
                return;
            }
            PENDING.put(reqId, pending);
            acceptedCount++;
        }
        pending.timeout = new Runnable() {
            @Override
            public void run() {
                sweepExpired(nowMs());
            }
        };
        MAIN.postDelayed(pending.timeout, REQUEST_TIMEOUT_MS);
        LauncherBridge.queueEvent("agent_request " + reqId + " " + caller + " "
                + Base64.encodeToString(jsonBytes, Base64.NO_WRAP));
    }

    /**
     * Send the shell's response JSON for a pending request.
     * Returns false if the reqId is unknown/expired, the response
     * exceeds 64 KiB (an error response is sent instead), or the
     * caller's Messenger is dead. Safe from any thread.
     */
    public static boolean respond(String reqId, String json) {
        if (reqId == null) return false;
        sweepExpired(nowMs());
        Pending pending;
        synchronized (AgentBridge.class) {
            pending = PENDING.remove(reqId);
        }
        if (pending == null) return false;
        if (pending.timeout != null) MAIN.removeCallbacks(pending.timeout);
        if (json == null
                || json.getBytes(StandardCharsets.UTF_8).length > MAX_JSON_BYTES) {
            reject(pending.replyTo, -32603,
                    "internal error: response missing or exceeds 64 KiB");
            return false;
        }
        return sendJson(pending.replyTo, json);
    }

    /** Multi-line agent diagnostics (pending count, last bind caller, counters). */
    public static String diagnostics() {
        synchronized (AgentBridge.class) {
            return "agent_diagnostics v1\n"
                    + "pending=" + PENDING.size()
                    + " accepted=" + acceptedCount
                    + " rejected=" + rejectedCount + "\n"
                    + "last_bind_uid=" + lastBindUid
                    + " last_bind_packages=" + lastBindPackages + "\n";
        }
    }
}
