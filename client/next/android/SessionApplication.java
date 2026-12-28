package dev.looklook.next;

import android.app.Activity;
import android.app.Application;
import android.os.Bundle;
import android.webkit.CookieManager;
import java.util.concurrent.Executors;
import java.util.concurrent.Executor;
import java.util.concurrent.atomic.AtomicBoolean;

/** Let WebView persist its own cookies before Android reclaims the process.
 * Never read a cookie, copy a token into app storage or extend a session. */
public final class SessionApplication extends Application implements Application.ActivityLifecycleCallbacks {
    private final Executor writer = Executors.newSingleThreadExecutor();
    private final AtomicBoolean pending = new AtomicBoolean();

    @Override public void onCreate() {
        super.onCreate();
        registerActivityLifecycleCallbacks(this);
    }

    private void checkpoint() {
        if (!pending.compareAndSet(false, true)) return;
        writer.execute(() -> {
            pending.set(false);
            try {
                CookieManager.getInstance().flush();
            } catch (RuntimeException e) {
                // Android devices can ship without an enabled WebView provider.
                android.util.Log.w("Looklook", "WebView storage is unavailable");
            }
        });
    }

    @Override public void onActivityPaused(Activity a) { checkpoint(); }
    @Override public void onActivityStopped(Activity a) { checkpoint(); }
    @Override public void onActivityCreated(Activity a, Bundle state) {}
    @Override public void onActivityStarted(Activity a) {}
    @Override public void onActivityResumed(Activity a) {}
    @Override public void onActivitySaveInstanceState(Activity a, Bundle outState) {}
    @Override public void onActivityDestroyed(Activity a) {}
}
