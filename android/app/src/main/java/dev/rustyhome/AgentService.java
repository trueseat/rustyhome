package dev.rustyhome;

import android.app.Service;
import android.content.Intent;
import android.os.Binder;
import android.os.Handler;
import android.os.IBinder;
import android.os.Looper;
import android.os.Message;
import android.os.Messenger;

/**
 * Exported bound service for agent requests from other apps
 * (action {@code dev.rustyhome.action.AGENT_SERVICE}, Messenger IPC;
 * see {@link AgentBridge} for the protocol and trust model).
 *
 * <p>Exported with no permission by design: any app may ask, the
 * Rust shell's capability prompt (showing the Binder-derived caller
 * package) gates anything actually happening. This service only
 * forwards requests to {@link AgentBridge}; it executes nothing.
 */
public final class AgentService extends Service {
    private final Messenger messenger = new Messenger(
            new Handler(Looper.getMainLooper()) {
                @Override
                public void handleMessage(Message msg) {
                    AgentBridge.handleMessage(AgentService.this, msg);
                }
            });

    @Override
    public IBinder onBind(Intent intent) {
        // Diagnostics only: the Messenger binder is shared, so
        // per-message identity comes from Message.sendingUid.
        AgentBridge.noteBind(this, Binder.getCallingUid());
        return messenger.getBinder();
    }
}
