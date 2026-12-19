package org.foxyxplorer.slint.androidtest;

import android.app.NativeActivity;
import android.content.Intent;
import android.database.Cursor;
import android.net.Uri;
import android.os.ParcelFileDescriptor;
import android.provider.OpenableColumns;
import java.io.IOException;
import java.util.Locale;

/** A single read-only Storage Access Framework request, consumed by the Slint thread. */
public final class FoxyActivity extends NativeActivity {
    private static final int PICK_IMG = 51;
    private static final int PENDING = -1, CANCELLED = -2, FAILED = -3;
    private ParcelFileDescriptor ready;
    private int state = PENDING;
    private String label = "";
    private boolean destroyed;

    public void chooseImg() {
        runOnUiThread(new Runnable() {
            @Override public void run() {
                if (isFinishing() || isDestroyed()) return;
                // IMG has no consistent MIME type across Android document providers.
                Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT)
                        .addCategory(Intent.CATEGORY_OPENABLE)
                        .setType("*/*")
                        .putExtra(Intent.EXTRA_LOCAL_ONLY, true);
                try {
                    startActivityForResult(intent, PICK_IMG);
                } catch (RuntimeException e) {
                    fail("Не удалось открыть выбор файла");
                }
            }
        });
    }

    @Override protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request, result, data);
        if (request != PICK_IMG) return;
        if (result != RESULT_OK) {
            synchronized (this) { state = CANCELLED; }
            return;
        }
        final Uri uri = data == null ? null : data.getData();
        if (uri == null || !"content".equals(uri.getScheme())) {
            fail("Выберите локальный файл IMG");
            return;
        }
        new Thread(new Runnable() {
            @Override public void run() { openDocument(uri); }
        }, "foxy-document").start();
    }

    private void openDocument(Uri uri) {
        String name = null;
        try (Cursor c = getContentResolver().query(uri,
                new String[]{OpenableColumns.DISPLAY_NAME}, null, null, null)) {
            if (c != null && c.moveToFirst()) name = c.getString(0);
        } catch (RuntimeException ignored) {
            // Metadata is optional. The Garmin reader validates the contents.
        }
        if (name == null || name.isEmpty()) name = "Garmin.img";
        if (!name.toLowerCase(Locale.ROOT).endsWith(".img")) {
            fail("Выберите карту Garmin с расширением .img");
            return;
        }
        try {
            ParcelFileDescriptor file = getContentResolver().openFileDescriptor(uri, "r");
            if (file == null) {
                fail("Файл недоступен");
                return;
            }
            synchronized (this) {
                if (!destroyed) {
                    ready = file;
                    label = name;
                    return;
                }
            }
            file.close();
        } catch (IOException | RuntimeException e) {
            fail("Не удалось прочитать файл IMG");
        }
    }

    private synchronized void fail(String reason) {
        state = FAILED;
        label = reason;
    }

    public synchronized String imgLabel() { return label; }

    public synchronized int takeImgFd() {
        if (ready != null) {
            int fd = ready.detachFd(); // ownership moves to std::fs::File exactly once
            ready = null;
            return fd;
        }
        int result = state;
        state = PENDING;
        return result;
    }

    @Override protected void onDestroy() {
        synchronized (this) {
            destroyed = true;
            if (ready != null) {
                try { ready.close(); } catch (IOException ignored) {}
                ready = null;
            }
        }
        super.onDestroy();
    }
}
