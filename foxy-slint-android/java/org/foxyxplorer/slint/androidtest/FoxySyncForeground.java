package org.foxyxplorer.slint.androidtest;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.net.wifi.WifiManager;
import android.os.Build;
import android.os.IBinder;
import android.os.SystemClock;
import android.util.Log;

/** Keep the existing Rust FoxySync worker eligible to run while the UI is hidden.
 * No independent protocol, file access or automatic restart belongs here. */
public final class FoxySyncForeground extends Service {
    private static final String TAG = "FoxySyncForeground";
    private static final String CHANNEL = "foxysync";
    private static final String TOKEN = "sync_token";
    private static final String STOP = "org.foxyxplorer.slint.androidtest.STOP_SYNC";
    private static final int NOTICE = 40721;
    private static final Object LOCK = new Object();
    private static long next, desired, ready;
    private static String failure = "";
    private long active;
    private WifiManager.MulticastLock multicast;

    static long request(Context context) {
        synchronized (LOCK) {
            // Never replace another live worker's registration on a second launch.
            if (desired != 0) throw new IllegalStateException("FoxySync уже запущен");
            long token = ++next;
            desired = token;
            ready = 0;
            failure = "";
            Intent intent = new Intent(context, FoxySyncForeground.class).putExtra(TOKEN, token);
            try {
                if (Build.VERSION.SDK_INT >= 26) context.startForegroundService(intent);
                else context.startService(intent);
            } catch (RuntimeException e) {
                desired = 0;
                LOCK.notifyAll();
                throw e;
            }
            return token;
        }
    }

    static String awaitReady(long token) {
        synchronized (LOCK) {
            long deadline = SystemClock.elapsedRealtime() + 8000;
            while (token != 0 && desired == token && ready != token && failure.isEmpty()) {
                long remaining = deadline - SystemClock.elapsedRealtime();
                if (remaining <= 0) return "Не удалось запустить фоновую службу FoxySync";
                try { LOCK.wait(remaining); }
                catch (InterruptedException e) {
                    Thread.currentThread().interrupt();
                    return "Запуск FoxySync прерван";
                }
            }
            return status(token);
        }
    }

    static String status(long token) {
        synchronized (LOCK) {
            if (token != 0 && desired == token && ready == token && failure.isEmpty()) return "";
            return failure.isEmpty() ? "Фоновая служба FoxySync остановлена" : failure;
        }
    }

    /** Cancel a pending startup wait without stopping an already running service. */
    static void cancel(long token) {
        synchronized (LOCK) {
            if (token != 0 && desired == token && ready != token) {
                failure = "Запуск FoxySync отменён";
                LOCK.notifyAll();
            }
        }
    }

    static void finish(Context context, long token) {
        synchronized (LOCK) {
            if (token == 0 || desired != token) return;
            boolean promoted = ready == token;
            desired = 0;
            ready = 0;
            LOCK.notifyAll();
            // The queued start, if any, must promote itself before stopping.
            if (!promoted) return;
            try { context.stopService(new Intent(context, FoxySyncForeground.class)); }
            catch (RuntimeException e) { Log.w(TAG, "stopService", e); }
        }
    }

    @Override public IBinder onBind(Intent intent) { return null; }

    private Notification notification(long token) {
        if (Build.VERSION.SDK_INT >= 26) {
            NotificationChannel channel = new NotificationChannel(CHANNEL, "FoxySync",
                NotificationManager.IMPORTANCE_LOW);
            getSystemService(NotificationManager.class).createNotificationChannel(channel);
        }
        int flags = PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE;
        Intent open = new Intent(this, FoxyActivity.class)
            .setAction(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER)
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK | Intent.FLAG_ACTIVITY_CLEAR_TOP
                | Intent.FLAG_ACTIVITY_SINGLE_TOP);
        Intent stop = new Intent(this, FoxySyncForeground.class)
            .setAction(STOP).putExtra(TOKEN, token);
        Notification.Builder builder = Build.VERSION.SDK_INT >= 26
            ? new Notification.Builder(this, CHANNEL) : new Notification.Builder(this);
        return builder.setSmallIcon(android.R.drawable.stat_notify_sync)
            .setContentTitle("FoxySync")
            .setContentText("Обмен файлами в локальной сети")
            .setContentIntent(PendingIntent.getActivity(this, 0, open, flags))
            .addAction(android.R.drawable.ic_menu_close_clear_cancel, "Остановить",
                PendingIntent.getService(this, 1, stop, flags))
            .setOngoing(true).setOnlyAlertOnce(true).build();
    }

    private void acquireMulticast() {
        if (multicast != null) return;
        try {
            WifiManager wifi = (WifiManager) getApplicationContext().getSystemService(Context.WIFI_SERVICE);
            if (wifi != null) {
                WifiManager.MulticastLock lock = wifi.createMulticastLock("FoxySync");
                lock.setReferenceCounted(false);
                lock.acquire();
                multicast = lock;
            }
        } catch (RuntimeException e) {
            // Manual IP remains usable if multicast discovery is restricted.
            Log.w(TAG, "Wi-Fi multicast lock unavailable", e);
        }
    }

    @Override public int onStartCommand(Intent intent, int flags, int startId) {
        long token = intent == null ? 0 : intent.getLongExtra(TOKEN, 0);
        synchronized (LOCK) {
            if (intent != null && STOP.equals(intent.getAction())) {
                if (token != 0 && desired == token) {
                    failure = "FoxySync остановлен из уведомления";
                    ready = 0;
                    desired = 0;
                    LOCK.notifyAll();
                    stopForeground(STOP_FOREGROUND_REMOVE);
                    stopSelf();
                } else if (desired == 0) {
                    stopSelf();
                }
                return START_NOT_STICKY;
            }
            try {
                // Even a cancelled queued start must satisfy the startForegroundService deadline.
                Notification notice = notification(token);
                // Two-argument overload uses the service type declared in the manifest.
                startForeground(NOTICE, notice);
                active = token;
                if (token != 0 && token == desired && failure.isEmpty()) {
                    acquireMulticast();
                    ready = token;
                    Log.i(TAG, "Foreground FoxySync started");
                } else if (desired == 0 || token == desired) {
                    stopForeground(STOP_FOREGROUND_REMOVE);
                    stopSelf();
                }
            } catch (RuntimeException e) {
                Log.e(TAG, "startForeground", e);
                if (desired == token) {
                    failure = "Фоновая служба FoxySync: " + e;
                    ready = 0;
                    stopSelf();
                } else if (desired == 0) {
                    stopSelf();
                }
            }
            LOCK.notifyAll();
        }
        return START_NOT_STICKY;
    }

    @Override public void onDestroy() {
        synchronized (LOCK) {
            if (multicast != null) {
                try { multicast.release(); } catch (RuntimeException e) { Log.w(TAG, "release multicast", e); }
                multicast = null;
            }
            if (active != 0 && desired == active) {
                if (failure.isEmpty()) failure = "Фоновая служба FoxySync завершена";
                ready = 0;
            }
            LOCK.notifyAll();
        }
        Log.i(TAG, "Foreground FoxySync stopped");
        super.onDestroy();
    }
}
