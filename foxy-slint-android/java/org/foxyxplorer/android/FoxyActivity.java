package org.foxyxplorer.android;

import android.app.NativeActivity;
import android.app.AlertDialog;
import android.content.UriPermission;
import android.content.Context;
import android.content.res.Configuration;
import android.content.res.Resources;
import android.view.ContextThemeWrapper;
import android.view.LayoutInflater;
import android.os.Build;
import android.os.Bundle;
import android.util.Log;
import android.content.Intent;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.database.Cursor;
import android.net.Uri;
import android.os.ParcelFileDescriptor;
import android.provider.DocumentsContract;
import android.provider.DocumentsContract.Document;
import android.graphics.Typeface;
import android.text.TextUtils;
import android.view.Gravity;
import android.view.HapticFeedbackConstants;
import android.view.View;
import android.view.ViewGroup;
import android.view.WindowManager;
import android.widget.AdapterView;
import android.widget.ArrayAdapter;
import android.widget.BaseAdapter;
import android.widget.Button;
import android.widget.CheckedTextView;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.Spinner;
import android.widget.ScrollView;
import android.widget.TextView;
import android.widget.Toast;
import java.io.*;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.Collections;
import java.util.Comparator;
import java.util.Locale;
import java.util.HashSet;
import java.util.LinkedHashMap;
import java.util.UUID;

/** Android document access. All map parsing and rendering remain in Rust. */
public final class FoxyActivity extends NativeActivity {
    private static final String TAG = "FoxyActivity";
    private static final int PICK_ROOT = 53, PICK_EXPORT = 55;
    private static final int PENDING = -1, CANCELLED = -2, FAILED = -3, KIT = -4, ROOT = -5, GEODATA = -6, SESSION_SAVED = -7, CLEAR_SESSION = -8, REMOTE = -9, FTP_SAVED = -10, FTP_PROFILE = -11, FTP_CONFIRMED = -12, FTP_PUBLISHED = -13, DELETE_OBJECTS = -14, FTP_MISSING = -15, WIKIMAPIA_SAVED = -16;
    private static final int ACCESS = Intent.FLAG_GRANT_READ_URI_PERMISSION
        | Intent.FLAG_GRANT_WRITE_URI_PERMISSION;
    private static final String WORKSPACE = "Foxyxplorer";
    private ParcelFileDescriptor ready;
    private int state = PENDING;
    private String label = "", reference = "", sourceReference = "", progress = "";
    private volatile boolean destroyed;
    // The Rust mobile settings are authoritative. No recreation or application
    // configuration override: System mode always reads the real device mode.
    private volatile String foxyTheme = "dark";
    private Boolean barsDark;

    private boolean darkTheme() {
        if ("light".equals(foxyTheme)) return false;
        if ("dark".equals(foxyTheme)) return true;
        return (getResources().getConfiguration().uiMode & Configuration.UI_MODE_NIGHT_MASK)
            == Configuration.UI_MODE_NIGHT_YES;
    }

    // JNI called at startup, on selection and periodically in System mode.
    public String applyFoxyTheme(String mode) {
        if ("dark".equals(mode) || "light".equals(mode) || "system".equals(mode))
            foxyTheme = mode;
        final boolean dark = darkTheme();
        runOnUiThread(() -> applyBarAppearance(darkTheme()));
        return dark ? "dark" : "light";
    }

    @SuppressWarnings("deprecation")
    private void applyBarAppearance(boolean dark) {
        if (isFinishing() || isDestroyed() || (barsDark != null && barsDark == dark)) return;
        View decor = getWindow().getDecorView();
        if (Build.VERSION.SDK_INT >= 29) decor.setForceDarkAllowed(false);
        if (Build.VERSION.SDK_INT >= 30 && getWindow().getInsetsController() != null) {
            int mask = android.view.WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS
                | android.view.WindowInsetsController.APPEARANCE_LIGHT_NAVIGATION_BARS;
            getWindow().getInsetsController().setSystemBarsAppearance(dark ? 0 : mask, mask);
        } else {
            int mask = View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR;
            if (Build.VERSION.SDK_INT >= 26) mask |= View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR;
            int flags = decor.getSystemUiVisibility();
            decor.setSystemUiVisibility(dark ? flags & ~mask : flags | mask);
        }
        barsDark = dark;
    }

    // Hide only the system navigation bar. The status bar remains visible;
    // Slint's existing safe-area-insets reserve its actual height and any
    // display cutouts. A swipe at the edge can transiently reveal navigation.
    @SuppressWarnings("deprecation")
    private void applyImmersiveNavigation() {
        if (isFinishing() || isDestroyed()) return;
        getWindow().clearFlags(WindowManager.LayoutParams.FLAG_FULLSCREEN);
        View decor = getWindow().getDecorView();
        if (Build.VERSION.SDK_INT >= 30 && getWindow().getInsetsController() != null) {
            android.view.WindowInsetsController controller = getWindow().getInsetsController();
            controller.setSystemBarsBehavior(
                android.view.WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE);
            controller.show(android.view.WindowInsets.Type.statusBars());
            controller.hide(android.view.WindowInsets.Type.navigationBars());
        } else {
            // Preserve the theme/light-bar appearance and other existing flags.
            int flags = decor.getSystemUiVisibility();
            flags &= ~View.SYSTEM_UI_FLAG_FULLSCREEN;
            flags |= View.SYSTEM_UI_FLAG_HIDE_NAVIGATION
                | View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY
                | View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION;
            decor.setSystemUiVisibility(flags);
        }
    }

    @Override public void onConfigurationChanged(Configuration configuration) {
        super.onConfigurationChanged(configuration);
        barsDark = null;
        applyImmersiveNavigation();
        applyBarAppearance(darkTheme());
    }

    @Override public void onWindowFocusChanged(boolean hasFocus) {
        super.onWindowFocusChanged(hasFocus);
        if (hasFocus) {
            // SAF, Share, permission dialogs and the notification shade can
            // restore system bars. Do not change their own window policies.
            applyImmersiveNavigation();
            barsDark = null;
            applyBarAppearance(darkTheme());
        }
    }

    private Context dialogContext() {
        // Replace rather than overlay the Activity theme, so a light
        // text/selection attribute cannot leak into a dark dialog or vice versa.
        Resources.Theme theme = getResources().newTheme();
        theme.applyStyle(darkTheme() ? android.R.style.Theme_Material
            : android.R.style.Theme_Material_Light, true);
        return new ContextThemeWrapper(this, theme);
    }

    private AlertDialog.Builder themedDialog() {
        return new AlertDialog.Builder(dialogContext()) {
            @Override public AlertDialog create() {
                AlertDialog dialog = super.create();
                if (Build.VERSION.SDK_INT >= 29) {
                    // Android Force Dark must not invert an explicitly light
                    // dialog when the device is in system night mode.
                    dialog.setOnShowListener(ignored -> {
                        if (dialog.getWindow() != null)
                            dialog.getWindow().getDecorView().setForceDarkAllowed(false);
                    });
                }
                return dialog;
            }

            @Override public AlertDialog show() {
                AlertDialog dialog = create();
                dialog.show();
                return dialog;
            }
        };
    }

    private void logLifecycle(String event) {
        // A second Activity would also create a second native UI/controller.
        // Do not log intent data, SAF URIs or other private information.
        Log.i(TAG, event + " instance=" + Integer.toHexString(System.identityHashCode(this))
            + " task=" + getTaskId());
    }

    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        applyImmersiveNavigation();
        logLifecycle("create");
    }

    @Override protected void onNewIntent(Intent intent) {
        super.onNewIntent(intent);
        setIntent(intent);
        logLifecycle("new intent");
    }

    @Override protected void onResume() {
        super.onResume();
        logLifecycle("resume");
        barsDark = null;
        applyImmersiveNavigation();
        applyBarAppearance(darkTheme());
    }

    /** First use: select the app's public folder, not the storage root. */
    public void chooseRoot() {
        chooseRootAt(DocumentsContract.buildDocumentUri(
            "com.android.externalstorage.documents", "primary:Documents"));
    }

    private void chooseRootAt(final Uri initial) {
        runOnUiThread(() -> {
            if (isFinishing() || isDestroyed()) { fail("Диалог недоступен"); return; }
            Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT_TREE)
                .putExtra(Intent.EXTRA_LOCAL_ONLY, true);
            if (Build.VERSION.SDK_INT >= 26)
                intent.putExtra(DocumentsContract.EXTRA_INITIAL_URI, initial);
            try {
                startActivityForResult(intent, PICK_ROOT);
            } catch (RuntimeException e) {
                fail("Не удалось открыть выбор рабочей папки");
            }
        });
    }

    private void cancelled() {
        synchronized (this) { state = CANCELLED; progress = ""; }
    }

    @Override protected void onActivityResult(int request, int result, Intent data) {
        super.onActivityResult(request, result, data);
        if (request == PICK_EXPORT) {
            finishExportSave(result, data);
            return;
        }
        if (request != PICK_ROOT) return;
        if (result != RESULT_OK) { cancelled(); return; }
        final Uri tree = data == null ? null : data.getData();
        if (tree == null || !DocumentsContract.isTreeUri(tree)) {
            fail("Выберите папку Foxyxplorer в Документах");
            return;
        }
        final int flags = data.getFlags() & ACCESS;
        new Thread(() -> acceptRoot(tree, flags), "foxy-workspace").start();
    }

    // Export has its own state; it must not consume the SAF import/session picker result.
    private volatile String exportStatus = "cancelled";
    private File pendingExportFile; // UI thread only

    /** Select a fragment of a source path with Android's standard handles.
     * TextView is intentionally not an EditText: no editable buffer or IME.
     * This dialog is independent of the file-picker/export state. */
    public String selectPropertySource(final String source) {
        if (isFinishing() || isDestroyed()) return "Диалог недоступен";
        runOnUiThread(() -> {
            if (isFinishing() || isDestroyed()) return;
            final AlertDialog.Builder builder = themedDialog();
            final TextView value = new TextView(builder.getContext());
            value.setText(source);
            value.setTextSize(16);
            value.setTextIsSelectable(true);
            final int pad = Math.round(20 * getResources().getDisplayMetrics().density);
            value.setPadding(pad, pad, pad, pad);
            ScrollView scroll = new ScrollView(value.getContext());
            scroll.addView(value);
            builder.setTitle("Исходник")
                .setView(scroll)
                .setNegativeButton("Закрыть", null)
                .setPositiveButton("Копировать всё", (dialog, which) -> {
                    ClipboardManager clipboard = (ClipboardManager)getSystemService(CLIPBOARD_SERVICE);
                    if (clipboard != null)
                        clipboard.setPrimaryClip(ClipData.newPlainText("Исходник", source));
                })
                .show();
        });
        return "";
    }

    /** Copy the exact shared-core coordinate representation, on the UI thread. */
    public String copyCoordinateText(final String text) {
        if (isFinishing() || isDestroyed()) return "Буфер обмена недоступен";
        final ClipboardManager clipboard = (ClipboardManager)getSystemService(CLIPBOARD_SERVICE);
        if (clipboard == null) return "Буфер обмена недоступен";
        runOnUiThread(() -> {
            if (!isFinishing() && !isDestroyed())
                clipboard.setPrimaryClip(ClipData.newPlainText("Координаты", text));
        });
        return "";
    }

    public String listHaptic() {
        runOnUiThread(() -> {
            if (!destroyed) getWindow().getDecorView().performHapticFeedback(HapticFeedbackConstants.LONG_PRESS);
        });
        return "";
    }

    /** Opens an external URL (GitHub, manual, release page) in the browser. */
    public String openUrl(final String url) {
        if (isFinishing() || isDestroyed()) return "Не удалось открыть ссылку";
        try {
            final Intent view = new Intent(Intent.ACTION_VIEW, android.net.Uri.parse(url));
            view.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK);
            startActivity(view);
        } catch (Exception e) {
            return "Не удалось открыть ссылку в браузере.";
        }
        return "";
    }

    public String pollExport() { return exportStatus; }

    public synchronized String beginExport(String path, String mode, String root, String kitRef, String kitName) {
        if (destroyed) return "Приложение закрыто";
        if ("pending".equals(exportStatus)) return "Экспорт уже выполняется";
        if (!"save".equals(mode) && !"share".equals(mode)) return "Неизвестный способ экспорта";
        final File file;
        final Uri content;
        try {
            file = new File(path).getCanonicalFile();
            content = FoxyExportProvider.uriForFile(this, file);
        } catch (IOException | RuntimeException e) {
            return "Экспорт: " + e.getMessage();
        }
        exportStatus = "pending";
        runOnUiThread(() -> {
            if (destroyed || isFinishing()) {
                exportStatus = "error:Приложение закрыто";
                return;
            }
            try {
                if ("share".equals(mode)) {
                    // Send as a document/attachment, not as plain text/XML.
                    Intent send = new Intent(Intent.ACTION_SEND).setType("application/octet-stream")
                        .putExtra(Intent.EXTRA_STREAM, content)
                        .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
                    send.setClipData(ClipData.newRawUri(file.getName(), content));
                    Intent chooser = Intent.createChooser(send, "Поделиться файлом");
                    chooser.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
                    startActivity(chooser);
                    // The receiving application opens the URI later; keep the copy.
                    exportStatus = "shared";
                } else {
                    pendingExportFile = file;
                    Intent save = new Intent(Intent.ACTION_CREATE_DOCUMENT)
                        .addCategory(Intent.CATEGORY_OPENABLE)
                        .setType(FoxyExportProvider.mime(file.getName()))
                        .putExtra(Intent.EXTRA_TITLE, file.getName());
                    // Prefer the active kit's 10-Tracks, if accessible. Files can
                    // navigate anywhere else, including 2OK and Downloads.
                    if (Build.VERSION.SDK_INT >= 26 && !root.isEmpty() && !kitRef.isEmpty()) {
                        try {
                            Uri tree = workspace(root);
                            Entry tracks = currentTracks(tree, currentKit(tree, kitRef, kitName), false);
                            if (tracks != null) save.putExtra(DocumentsContract.EXTRA_INITIAL_URI,
                                DocumentsContract.buildDocumentUriUsingTree(tree, tracks.id));
                        } catch (IOException | RuntimeException ignored) {}
                    }
                    startActivityForResult(save, PICK_EXPORT);
                }
            } catch (RuntimeException e) {
                pendingExportFile = null;
                exportStatus = "error:Не удалось открыть экспорт: " + e.getMessage();
            }
        });
        return "";
    }

    private static void removeExportCopy(File file) {
        if (file != null && file.delete()) {
            File parent = file.getParentFile();
            if (parent != null) parent.delete();
        }
    }

    private void finishExportSave(int result, Intent data) {
        final File file = pendingExportFile;
        pendingExportFile = null;
        if (file == null) return;
        if (result != RESULT_OK || data == null || data.getData() == null) {
            removeExportCopy(file);
            exportStatus = "cancelled";
            return;
        }
        final Uri dest = data.getData();
        new Thread(() -> {
            // Serialize publication with FoxySync/FoxyDrop's SAF reads/writes.
            synchronized (geoWriteLock) {
                try (InputStream in = new FileInputStream(file);
                     OutputStream out = getContentResolver().openOutputStream(dest, "w")) {
                    if (out == null) throw new IOException("Документ недоступен");
                    byte[] buffer = new byte[128 * 1024];
                    for (int n; (n = in.read(buffer)) != -1;) out.write(buffer, 0, n);
                    out.flush();
                } catch (IOException | RuntimeException e) {
                    exportStatus = "error:Не удалось сохранить файл: " + e.getMessage();
                    return;
                }
            }
            removeExportCopy(file);
            exportStatus = "saved";
        }, "foxy-export-save").start();
    }

    private String documentName(Uri uri) throws IOException {
        try (Cursor c = getContentResolver().query(uri,
                new String[]{Document.COLUMN_DISPLAY_NAME}, null, null, null)) {
            if (c != null && c.moveToFirst() && safeName(c.getString(0))) return c.getString(0);
        }
        throw new IOException("Не удалось определить имя документа");
    }

    private void acceptRoot(Uri tree, int flags) {
        try {
            String id = DocumentsContract.getTreeDocumentId(tree);
            Uri directory = DocumentsContract.buildDocumentUriUsingTree(tree, id);
            String name = documentName(directory);
            if (!WORKSPACE.equalsIgnoreCase(name)) {
                // User may select Documents to let us create the subfolder.
                // Keep NO persistent grant on Documents itself. Ask to confirm
                // the new/existing child in the picker before using it.
                if (!name.equalsIgnoreCase("Documents")
                    && !name.equalsIgnoreCase("My Documents")
                    && !name.equalsIgnoreCase("Документы")
                    && !id.equalsIgnoreCase("primary:Documents")) {
                    fail("Выберите Foxyxplorer или её родительскую папку Документы");
                    return;
                }
                Uri child = null;
                for (Entry entry : children(tree, id)) {
                    if (WORKSPACE.equalsIgnoreCase(entry.name)) {
                        if (!entry.directory) throw new IOException("Имя Foxyxplorer занято файлом");
                        child = DocumentsContract.buildDocumentUriUsingTree(tree, entry.id);
                        break;
                    }
                }
                if (child == null) {
                    if ((flags & Intent.FLAG_GRANT_WRITE_URI_PERMISSION) == 0)
                        throw new IOException("Нет разрешения создать папку Foxyxplorer");
                    child = DocumentsContract.createDocument(getContentResolver(),
                        directory, Document.MIME_TYPE_DIR, WORKSPACE);
                    if (child == null) throw new IOException("Не удалось создать папку Foxyxplorer");
                }
                synchronized (this) { progress = "Подтвердите доступ к папке Foxyxplorer"; }
                chooseRootAt(child);
                return;
            }
            if (flags != ACCESS) throw new IOException("Нужен доступ на чтение и запись");
            getContentResolver().takePersistableUriPermission(tree, flags);
            synchronized (this) {
                if (!destroyed) {
                    label = name;
                    reference = tree.toString();
                    progress = "";
                    state = ROOT;
                }
            }
        } catch (IOException | RuntimeException e) {
            fail("Не удалось подключить рабочую папку: " + e.getMessage());
        }
    }

    private Uri workspace(String ref) throws IOException {
        Uri tree = Uri.parse(ref);
        if (!DocumentsContract.isTreeUri(tree))
            throw new IOException("Некорректная рабочая папка");
        for (UriPermission permission : getContentResolver().getPersistedUriPermissions()) {
            if (permission.getUri().equals(tree) && permission.isReadPermission()
                && permission.isWritePermission()) return tree;
        }
        throw new IOException("Доступ к Foxyxplorer утрачен. Укажите папку в настройках");
    }

    public void releaseRoot(String ref) {
        try {
            getContentResolver().releasePersistableUriPermission(Uri.parse(ref), ACCESS);
        } catch (RuntimeException ignored) {}
    }

    public void chooseImg(String root) { chooseFromRoot(root, true); }
    public void chooseKit(String root) { chooseFromRoot(root, false); }

    /** The tree grant covers all entries. No further permission prompts. */
    private void chooseFromRoot(final String ref, final boolean img) {
        new Thread(() -> {
            try {
                final Uri tree = workspace(ref);
                final ArrayList<Entry> entries = children(tree, DocumentsContract.getTreeDocumentId(tree));
                entries.removeIf(e -> img
                    ? e.directory || !e.name.toLowerCase(Locale.ROOT).endsWith(".img")
                    : !e.directory || e.name.startsWith(DOWNLOAD_PREFIX));
                Collections.sort(entries, Comparator.comparing(e -> e.name, String.CASE_INSENSITIVE_ORDER));
                if (entries.isEmpty()) {
                    fail(img ? "В папке Foxyxplorer нет карт IMG" : "В папке Foxyxplorer нет комплектов");
                    return;
                }
                final String[] names = new String[entries.size()];
                for (int i = 0; i < entries.size(); i++) names[i] = entries.get(i).name;
                runOnUiThread(() -> {
                    if (isFinishing() || isDestroyed()) { fail("Диалог недоступен"); return; }
                    try {
                        themedDialog()
                            .setTitle(img ? "Карта Garmin IMG" : "Выберите комплект")
                            .setItems(names, (dialog, which) -> {
                                Entry entry = entries.get(which);
                                new Thread(() -> {
                                    if (img) openDocument(DocumentsContract.buildDocumentUriUsingTree(tree, entry.id));
                                    else copyKit(tree, entry.id);
                                }, img ? "foxy-document" : "foxy-kit").start();
                            })
                            .setNegativeButton("Отмена", (dialog, which) -> cancelled())
                            .setOnCancelListener(dialog -> cancelled())
                            .show();
                    } catch (RuntimeException e) { fail("Не удалось открыть список"); }
                });
            } catch (IOException | RuntimeException e) {
                fail("Не удалось прочитать Foxyxplorer: " + e.getMessage());
            }
        }, "foxy-list").start();
    }

    private static final String FTP_KEY = "FoxyXplorer.mobile.ftp.v1";
    private static final String WIKIMAPIA_KEY = "FoxyXplorer.mobile.wikimapia.v1";
    private static final String WIKIMAPIA_SLOT = "wikimapia";
    private static final String DOWNLOAD_PREFIX = ".foxy-download-";

    private javax.crypto.SecretKey credentialKey(String alias, boolean create) throws Exception {
        java.security.KeyStore store = java.security.KeyStore.getInstance("AndroidKeyStore");
        store.load(null);
        java.security.Key key = store.getKey(alias, null);
        if (key instanceof javax.crypto.SecretKey) return (javax.crypto.SecretKey)key;
        if (!create) throw new IOException("Нет ключа хранилища");
        javax.crypto.KeyGenerator generator = javax.crypto.KeyGenerator.getInstance(
            android.security.keystore.KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore");
        generator.init(new android.security.keystore.KeyGenParameterSpec.Builder(alias,
            android.security.keystore.KeyProperties.PURPOSE_ENCRYPT | android.security.keystore.KeyProperties.PURPOSE_DECRYPT)
            .setBlockModes(android.security.keystore.KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(android.security.keystore.KeyProperties.ENCRYPTION_PADDING_NONE)
            .setKeySize(256).build());
        return generator.generateKey();
    }

    private android.content.SharedPreferences ftpPrefs() {
        return getSharedPreferences("foxy-credentials", MODE_PRIVATE);
    }

    private boolean hasFtp() {
        return ftpPrefs().contains("profile");
    }

    private String readCredential(String alias, String slot) throws Exception {
        String stored = ftpPrefs().getString(slot, "");
        if (stored.isEmpty()) return "";
        byte[] all = android.util.Base64.decode(stored, android.util.Base64.NO_WRAP);
        if (all.length < 29) throw new IOException("Некорректные данные хранилища");
        javax.crypto.Cipher cipher = javax.crypto.Cipher.getInstance("AES/GCM/NoPadding");
        cipher.init(javax.crypto.Cipher.DECRYPT_MODE, credentialKey(alias, false),
            new javax.crypto.spec.GCMParameterSpec(128, all, 0, 12));
        return new String(cipher.doFinal(all, 12, all.length - 12), StandardCharsets.UTF_8);
    }

    private void saveCredential(String alias, String slot, String text) throws Exception {
        javax.crypto.Cipher cipher = javax.crypto.Cipher.getInstance("AES/GCM/NoPadding");
        cipher.init(javax.crypto.Cipher.ENCRYPT_MODE, credentialKey(alias, true));
        byte[] iv = cipher.getIV();
        if (iv.length != 12) throw new IOException("Неверный IV");
        byte[] encrypted = cipher.doFinal(text.getBytes(StandardCharsets.UTF_8));
        byte[] all = new byte[iv.length + encrypted.length];
        System.arraycopy(iv, 0, all, 0, iv.length);
        System.arraycopy(encrypted, 0, all, iv.length, encrypted.length);
        if (!ftpPrefs().edit().putString(slot,
            android.util.Base64.encodeToString(all, android.util.Base64.NO_WRAP)).commit())
            throw new IOException("Не удалось сохранить данные хранилища");
    }

    // Keep the existing FTP alias, preference slot and encrypted format.
    private String readFtp() throws Exception {
        return readCredential(FTP_KEY, "profile");
    }

    private void saveFtp(String json) throws Exception {
        saveCredential(FTP_KEY, "profile", json);
    }

    /** Called only when the user enables Wikimapia or changes the key.
        The prefix distinguishes a missing key from a Keystore error. */
    public String readWikimapiaForMap() {
        try {
            return "ok:" + readCredential(WIKIMAPIA_KEY, WIKIMAPIA_SLOT);
        } catch (Exception e) {
            return "error";
        }
    }

    public void editWikimapia() {
        runOnUiThread(() -> {
            try {
                AlertDialog.Builder builder = themedDialog();
                LinearLayout content = dialogFields(builder.getContext());
                boolean existing = ftpPrefs().contains(WIKIMAPIA_SLOT);
                boolean readable = !readWikimapiaForMap().equals("error");
                EditText key = field(content, "Личный ключ Wikimapia", "",
                    android.text.InputType.TYPE_CLASS_TEXT | android.text.InputType.TYPE_TEXT_VARIATION_PASSWORD);
                TextView note = new TextView(content.getContext());
                note.setText((!readable ? "Сохранённый ключ недоступен. Введите новый ключ или удалите прежний.\n" :
                    existing ? "Ключ сохранён. Пустое поле оставляет его без изменений.\n" : "")
                    + "Ключ хранится в зашифрованном виде с использованием Android Keystore. "
                    + "При включении слоя границы видимой области карты передаются Wikimapia по HTTPS.");
                content.addView(note);
                android.widget.ScrollView scroll = new android.widget.ScrollView(content.getContext());
                scroll.addView(content);
                AlertDialog dialog = builder.setTitle("Wikimapia").setView(scroll)
                    .setPositiveButton("Сохранить", null).setNeutralButton("Удалить", null)
                    .setNegativeButton("Отмена", (d, w) -> cancelled())
                    .setOnCancelListener(d -> cancelled()).create();
                dialog.show();
                dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(v -> {
                    String value = key.getText().toString().trim();
                    if (value.isEmpty()) {
                        if (existing && readable) { cancelled(); dialog.dismiss(); }
                        else Toast.makeText(this, "Введите личный ключ", Toast.LENGTH_SHORT).show();
                        return;
                    }
                    try {
                        saveCredential(WIKIMAPIA_KEY, WIKIMAPIA_SLOT, value);
                        key.setText("");
                        synchronized (this) { state = WIKIMAPIA_SAVED; label = "Ключ Wikimapia сохранён"; progress = ""; }
                        dialog.dismiss();
                    } catch (Exception e) {
                        Toast.makeText(this, "Не удалось сохранить ключ Wikimapia", Toast.LENGTH_LONG).show();
                    }
                });
                dialog.getButton(AlertDialog.BUTTON_NEUTRAL).setOnClickListener(v -> {
                    if (!ftpPrefs().edit().remove(WIKIMAPIA_SLOT).commit()) {
                        Toast.makeText(this, "Не удалось удалить ключ Wikimapia", Toast.LENGTH_LONG).show();
                        return;
                    }
                    key.setText("");
                    synchronized (this) { state = WIKIMAPIA_SAVED; label = "Ключ Wikimapia удалён"; progress = ""; }
                    dialog.dismiss();
                });
            } catch (RuntimeException e) { fail("Не удалось открыть настройки Wikimapia"); }
        });
    }

    /** Only the public place URL, never the API key, goes to the browser. */
    public String openWikimapiaUrl(String url) {
        Uri uri = Uri.parse(url);
        if (!"https".equals(uri.getScheme()) || !"wikimapia.org".equals(uri.getHost())) return "error";
        runOnUiThread(() -> {
            try {
                startActivity(new Intent(Intent.ACTION_VIEW, uri));
            } catch (RuntimeException e) {
                Toast.makeText(this, "Не удалось открыть Wikimapia в браузере", Toast.LENGTH_LONG).show();
            }
        });
        return "ok";
    }

    private LinearLayout dialogFields(Context context) {
        LinearLayout content = new LinearLayout(context);
        content.setOrientation(LinearLayout.VERTICAL);
        int inset = (int)(20 * getResources().getDisplayMetrics().density + 0.5f);
        content.setPadding(inset, 0, inset, 0);
        return content;
    }

    private EditText field(LinearLayout content, String title, String value, int type) {
        TextView caption = new TextView(content.getContext());
        caption.setText(title);
        content.addView(caption);
        EditText edit = new EditText(content.getContext());
        edit.setSingleLine(true);
        edit.setInputType(type);
        edit.setText(value);
        content.addView(edit, new LinearLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
        return edit;
    }

    /** Credentials are never serialized by the Rust session or settings layer. */
    public void editFtp() {
        runOnUiThread(() -> {
            try {
                org.json.JSONObject old = new org.json.JSONObject();
                boolean unavailable = false;
                try {
                    String json = readFtp();
                    if (!json.isEmpty()) old = new org.json.JSONObject(json);
                } catch (Exception e) { unavailable = true; }
                AlertDialog.Builder builder = themedDialog();
                LinearLayout content = dialogFields(builder.getContext());
                int normal = android.text.InputType.TYPE_CLASS_TEXT | android.text.InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS;
                EditText host = field(content, "FTP-сервер", old.optString("host"), normal);
                EditText port = field(content, "FTP-порт", old.optString("port", "21"), android.text.InputType.TYPE_CLASS_NUMBER);
                EditText login = field(content, "FTP-логин", old.optString("username"), normal);
                EditText password = field(content, "FTP-пароль", old.optString("password"),
                    android.text.InputType.TYPE_CLASS_TEXT | android.text.InputType.TYPE_TEXT_VARIATION_PASSWORD);
                TextView note = new TextView(content.getContext());
                note.setText((unavailable ? "Сохранённый профиль недоступен. Введите параметры заново.\n" : "")
                    + "FTP не шифрует соединение. Профиль хранится в зашифрованном виде с ключом Android Keystore.");
                content.addView(note);
                android.widget.ScrollView scroll = new android.widget.ScrollView(content.getContext());
                scroll.addView(content);
                AlertDialog dialog = builder.setTitle("FTP-профиль")
                    .setView(scroll).setPositiveButton("Сохранить", null)
                    .setNeutralButton("Удалить", null)
                    .setNegativeButton("Отмена", (d, w) -> cancelled())
                    .setOnCancelListener(d -> cancelled()).create();
                dialog.show();
                dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(v -> {
                    String h = host.getText().toString().trim(), u = login.getText().toString().trim();
                    String p = password.getText().toString();
                    int n;
                    try { n = Integer.parseInt(port.getText().toString()); }
                    catch (NumberFormatException e) { n = 0; }
                    if (h.isEmpty() || u.isEmpty() || p.isEmpty() || n < 1 || n > 65535 ||
                        h.matches(".*[/:\\\\].*") || (h + u + p).matches("(?s).*[\\r\\n].*")) {
                        Toast.makeText(this, "Проверьте сервер, порт, логин и пароль", Toast.LENGTH_LONG).show();
                        return;
                    }
                    try {
                        org.json.JSONObject profile = new org.json.JSONObject();
                        profile.put("host", h); profile.put("port", n);
                        profile.put("username", u); profile.put("password", p);
                        saveFtp(profile.toString());
                        password.setText("");
                        synchronized (this) { state = FTP_SAVED; label = "FTP-профиль сохранён"; progress = ""; }
                        dialog.dismiss();
                    } catch (Exception e) {
                        Toast.makeText(this, "Не удалось сохранить профиль в Android Keystore", Toast.LENGTH_LONG).show();
                    }
                });
                dialog.getButton(AlertDialog.BUTTON_NEUTRAL).setOnClickListener(v -> {
                    if (!ftpPrefs().edit().remove("profile").commit()) {
                        Toast.makeText(this, "Не удалось удалить профиль", Toast.LENGTH_LONG).show(); return;
                    }
                    password.setText("");
                    synchronized (this) { state = FTP_SAVED; label = "FTP-профиль удалён"; progress = ""; }
                    dialog.dismiss();
                });
            } catch (RuntimeException e) { fail("Не удалось открыть FTP-профиль"); }
        });
    }

    /** Input follows desktop: full HTTPS link or the kit directory name. */
    public void chooseRemote(String ref) {
        runOnUiThread(() -> {
            try {
                final Uri tree = workspace(ref);
                AlertDialog.Builder builder = themedDialog();
                LinearLayout content = dialogFields(builder.getContext());
                EditText input = field(content, "Ссылка HTTPS или имя комплекта", "",
                    android.text.InputType.TYPE_CLASS_TEXT | android.text.InputType.TYPE_TEXT_VARIATION_URI);
                input.setHint("2026-12-20_Kit");
                Spinner scope = new Spinner(content.getContext());
                ArrayAdapter<String> adapter = new ArrayAdapter<>(content.getContext(),
                    android.R.layout.simple_spinner_item,
                    new String[]{"Минимальный (1–3)", "Максимальный (1–7)"});
                adapter.setDropDownViewResource(android.R.layout.simple_spinner_dropdown_item);
                content.addView(scope);
                scope.setAdapter(adapter);
                scope.setSelection(1);
                android.widget.CheckBox ftp = new android.widget.CheckBox(content.getContext());
                ftp.setText("Проверить геоданные на FTP (без шифрования)");
                ftp.setEnabled(hasFtp()); ftp.setChecked(hasFtp());
                content.addView(ftp);
                AlertDialog dialog = builder.setTitle("Скачать комплект")
                    .setView(content).setPositiveButton("Скачать", null)
                    .setNegativeButton("Отмена", (d,w) -> cancelled())
                    .setOnCancelListener(d -> cancelled()).create();
                dialog.show();
                dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(v -> {
                    String name = input.getText().toString().trim();
                    if (name.isEmpty()) { input.setError("Укажите ссылку или имя"); return; }
                    try {
                        String candidate = name.contains("://") ? Uri.parse(name).getLastPathSegment()
                            : name.replaceFirst("/+$", "");
                        if (safeName(candidate)) {
                            try { ensureKitAbsent(tree, DocumentsContract.getTreeDocumentId(tree), candidate); }
                            catch (IOException e) { input.setError(e.getMessage()); return; }
                        }
                        String credentials = ftp.isChecked() ? readFtp() : "";
                        synchronized (this) {
                            label = name; reference = scope.getSelectedItemPosition() == 0 ? "0" : "1";
                            downloadCredentials = credentials;
                            state = REMOTE; progress = "";
                        }
                        dialog.dismiss();
                    } catch (Exception e) {
                        Toast.makeText(this, "FTP-профиль недоступен. Настройте его заново или отключите проверку.", Toast.LENGTH_LONG).show();
                    }
                });
            } catch (IOException | RuntimeException e) { fail("Рабочая папка недоступна"); }
        });
    }

    private String downloadCredentials = "";
    public synchronized String takeDownloadCredentials() {
        String json = downloadCredentials;
        downloadCredentials = "";
        return json;
    }

    private void ensureKitAbsent(Uri tree, String id, String name) throws IOException {
        for (Entry entry : children(tree, id)) {
            if (entry.name.equalsIgnoreCase(name))
                throw new IOException("Комплект уже существует: " + name);
        }
    }

    private Uri newDocument(Uri parent, String mime, String name) throws IOException {
        Uri created = DocumentsContract.createDocument(getContentResolver(), parent, mime, name);
        if (created == null) throw new IOException("Не удалось создать " + name);
        try {
            if (!name.equals(documentName(created))) throw new IOException("Хранилище изменило имя " + name);
            return created;
        } catch (IOException | RuntimeException e) {
            try { DocumentsContract.deleteDocument(getContentResolver(), created); }
            catch (Exception ignored) {}
            throw e;
        }
    }

    private void publishDirectory(File directory, Uri destination, long[] total) throws IOException {
        File[] entries = directory.listFiles();
        if (entries == null) throw new IOException("Не удалось прочитать подготовленный комплект");
        for (File entry : entries) {
            if (destroyed) throw new IOException("Сохранение прервано");
            if (!safeName(entry.getName()) || !entry.getCanonicalFile().equals(entry.getAbsoluteFile()))
                throw new IOException("Недопустимый путь");
            if (entry.isDirectory()) publishDirectory(entry,
                newDocument(destination, Document.MIME_TYPE_DIR, entry.getName()), total);
            else if (entry.isFile()) {
                String filename = entry.getName();
                String mime = android.webkit.MimeTypeMap.getSingleton().getMimeTypeFromExtension(
                    filename.substring(filename.lastIndexOf('.') + 1).toLowerCase(Locale.ROOT));
                Uri target = newDocument(destination, mime == null ? "application/octet-stream" : mime, filename);
                ParcelFileDescriptor fd = getContentResolver().openFileDescriptor(target, "w");
                if (fd == null) throw new IOException("Не удалось открыть " + entry.getName());
                try (FileOutputStream out = new ParcelFileDescriptor.AutoCloseOutputStream(fd);
                     InputStream in = new FileInputStream(entry)) {
                    byte[] buf = new byte[128 * 1024];
                    long last = -1; int n;
                    while ((n = in.read(buf)) != -1) {
                        if (destroyed) throw new IOException("Сохранение прервано");
                        out.write(buf, 0, n); total[0] += n;
                        long mib = total[0] / (1024 * 1024);
                        if (last != mib) {
                            synchronized (this) { progress = "Сохранение комплекта · " + mib + " МиБ · " + entry.getName(); }
                            last = mib;
                        }
                    }
                    out.getFD().sync();
                }
            } else throw new IOException("Недопустимый файл");
        }
    }

    /** Publish only a complete HTTPS transfer, using the existing workspace grant. */
    public void publishKit(String ref, String localPath) {
        new Thread(() -> {
            Uri staging = null;
            try {
                Uri tree = workspace(ref);
                File allowed = new File(getFilesDir(), "mobile-downloads").getCanonicalFile();
                File source = new File(localPath).getCanonicalFile();
                if (!source.isDirectory() || source.getParentFile() == null ||
                    !allowed.equals(source.getParentFile().getParentFile()) ||
                    !safeName(source.getName()) || source.getName().startsWith(DOWNLOAD_PREFIX))
                    throw new IOException("Некорректная подготовленная папка");
                String rootId = DocumentsContract.getTreeDocumentId(tree), name = source.getName();
                ensureKitAbsent(tree, rootId, name);
                Uri parent = DocumentsContract.buildDocumentUriUsingTree(tree, rootId);
                staging = newDocument(parent, Document.MIME_TYPE_DIR, DOWNLOAD_PREFIX + UUID.randomUUID());
                publishDirectory(source, staging, new long[]{0});
                if (destroyed) throw new IOException("Сохранение прервано");
                ensureKitAbsent(tree, rootId, name);
                Uri renamed = DocumentsContract.renameDocument(getContentResolver(), staging, name);
                if (renamed == null) throw new IOException("Не удалось завершить сохранение");
                staging = renamed;
                if (!name.equals(documentName(staging))) throw new IOException("Хранилище изменило имя комплекта");
                Uri complete = staging;
                staging = null; // Never remove a committed kit.
                copyKit(tree, DocumentsContract.getDocumentId(complete));
            } catch (IOException | RuntimeException e) {
                fail("Не удалось сохранить комплект: " + e.getMessage());
            } finally {
                if (staging != null) {
                    try { DocumentsContract.deleteDocument(getContentResolver(), staging); }
                    catch (Exception ignored) {}
                }
            }
        }, "foxy-publish-kit").start();
    }

    private static final String SESSION_SUFFIX = ".foxy";
    private static final String LEGACY_SESSION_SUFFIX = ".foxy-mobile";
    private static final long SESSION_MAX_BYTES = 512L * 1024L * 1024L;

    private static boolean sessionFile(Entry entry) {
        String lower = entry.name.toLowerCase(Locale.ROOT);
        return !entry.directory && ((lower.endsWith(SESSION_SUFFIX) && lower.length() > SESSION_SUFFIX.length())
            || (lower.endsWith(LEGACY_SESSION_SUFFIX) && lower.length() > LEGACY_SESSION_SUFFIX.length()));
    }

    private static String sessionDisplayName(String name) {
        String lower = name.toLowerCase(Locale.ROOT);
        for (String suffix : new String[]{LEGACY_SESSION_SUFFIX, SESSION_SUFFIX}) {
            if (lower.endsWith(suffix)) return name.substring(0, name.length() - suffix.length());
        }
        return name;
    }

    private static String sessionFilename(String entered) {
        String base = sessionDisplayName(entered.trim()).trim();
        if (!safeName(base) || base.getBytes(StandardCharsets.UTF_8).length > 180)
            return null;
        for (int i = 0; i < base.length(); i++)
            if (Character.isISOControl(base.charAt(i)) || ":*?\"<>|".indexOf(base.charAt(i)) >= 0) return null;
        return base + SESSION_SUFFIX;
    }

    /** Named sessions are ordinary files directly in the granted workspace. */
    public void chooseSession(final String ref) {
        new Thread(() -> {
            try {
                Uri tree = workspace(ref);
                ArrayList<Entry> entries = children(tree, DocumentsContract.getTreeDocumentId(tree));
                entries.removeIf(e -> !sessionFile(e));
                entries.sort(Comparator.comparing(e -> e.name, String.CASE_INSENSITIVE_ORDER));
                if (entries.isEmpty()) { fail("В папке Foxyxplorer нет сохранённых сессий"); return; }
                String[] names = new String[entries.size()];
                for (int i = 0; i < names.length; i++) {
                    String filename = entries.get(i).name;
                    names[i] = sessionDisplayName(filename);
                    if (filename.toLowerCase(Locale.ROOT).endsWith(LEGACY_SESSION_SUFFIX))
                        names[i] += " (" + LEGACY_SESSION_SUFFIX + ")";
                }
                runOnUiThread(() -> {
                    if (isFinishing() || isDestroyed()) { fail("Диалог недоступен"); return; }
                    try {
                        themedDialog()
                            .setTitle("Открыть сессию")
                            .setItems(names, (d, which) -> new Thread(() -> {
                                try {
                                    Entry entry = requireMember(children(tree,
                                        DocumentsContract.getTreeDocumentId(tree)), entries.get(which));
                                    Uri uri = DocumentsContract.buildDocumentUriUsingTree(tree, entry.id);
                                    ParcelFileDescriptor fd = getContentResolver().openFileDescriptor(uri, "r");
                                    if (fd == null) throw new IOException("Сессия недоступна");
                                    synchronized (FoxyActivity.this) {
                                        if (!destroyed) {
                                            ready = fd;
                                            label = entry.name;
                                            reference = uri.toString();
                                            progress = "";
                                        } else fd.close();
                                    }
                                } catch (IOException | RuntimeException e) {
                                    fail("Не удалось открыть сессию: " + e.getMessage());
                                }
                            }, "foxy-session-read").start())
                            .setNegativeButton("Отмена", (d, which) -> cancelled())
                            .setOnCancelListener(d -> cancelled())
                            .show();
                    } catch (RuntimeException e) { fail("Не удалось открыть список сессий"); }
                });
            } catch (IOException | RuntimeException e) {
                fail("Не удалось прочитать список сессий: " + e.getMessage());
            }
        }, "foxy-session-list").start();
    }

    /** Resolve a portable session's kit by its exact direct folder name. */
    public void reopenKit(final String ref, final String name) {
        new Thread(() -> {
            try {
                Uri tree = workspace(ref);
                Entry entry = null;
                for (Entry e : children(tree, DocumentsContract.getTreeDocumentId(tree))) {
                    if (!e.name.equals(name)) continue;
                    if (entry != null || !e.directory)
                        throw new IOException("Неоднозначное имя комплекта " + name);
                    entry = e;
                }
                if (entry == null) throw new IOException("Комплект не найден: " + name);
                copyKit(tree, entry.id);
            } catch (IOException | RuntimeException e) {
                fail("Не удалось открыть комплект сессии: " + e.getMessage());
            }
        }, "foxy-session-kit").start();
    }

    /** Removal affects the current Rust session, never SAF source documents. */
    public void confirmDeleteObjects(final String message) {
        runOnUiThread(() -> {
            if (isFinishing() || isDestroyed()) { fail("Диалог недоступен"); return; }
            try {
                themedDialog()
                    .setTitle("Удалить объекты?")
                    .setMessage(message)
                    .setPositiveButton("Удалить", (d, which) -> {
                        synchronized (FoxyActivity.this) { state = DELETE_OBJECTS; progress = ""; }
                    })
                    .setNegativeButton("Отмена", (d, which) -> cancelled())
                    .setOnCancelListener(d -> cancelled())
                    .show();
            } catch (RuntimeException e) { fail("Диалог недоступен"); }
        });
    }

    public void confirmClearSession() {
        runOnUiThread(() -> {
            if (isFinishing() || isDestroyed()) { fail("Диалог недоступен"); return; }
            try {
                themedDialog()
                    .setTitle("Очистить сессию?")
                    .setMessage("Текущие карты комплекта, треки и точки будут закрыты. Сохранённые сессии и исходные файлы останутся.")
                    .setPositiveButton("Очистить", (d, which) -> {
                        synchronized (FoxyActivity.this) { state = CLEAR_SESSION; progress = ""; }
                    })
                    .setNegativeButton("Отмена", (d, which) -> cancelled())
                    .setOnCancelListener(d -> cancelled())
                    .show();
            } catch (RuntimeException e) { fail("Диалог недоступен"); }
        });
    }

    /** Name only; a collision is confirmed separately, never silently overwritten. */
    public void saveSession(final String ref, final String localPath, final String suggested) {
        runOnUiThread(() -> {
            if (isFinishing() || isDestroyed()) { fail("Диалог недоступен"); return; }
            try {
                AlertDialog.Builder builder = themedDialog();
                EditText name = new EditText(builder.getContext());
                name.setSingleLine(true);
                name.setHint("Имя сессии");
                name.setText(sessionDisplayName(suggested));
                name.selectAll();
                LinearLayout content = new LinearLayout(name.getContext());
                int inset = (int)(20 * getResources().getDisplayMetrics().density + 0.5f);
                content.setPadding(inset, 0, inset, 0);
                content.addView(name, new LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
                AlertDialog dialog = builder
                    .setTitle("Сохранить сессию")
                    .setView(content)
                    .setPositiveButton("Сохранить", null)
                    .setNegativeButton("Отмена", (d, which) -> cancelled())
                    .setOnCancelListener(d -> cancelled())
                    .create();
                dialog.show();
                name.requestFocus();
                name.selectAll();
                if (dialog.getWindow() != null)
                    dialog.getWindow().setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_STATE_ALWAYS_VISIBLE);
                dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener(v -> {
                    String filename = sessionFilename(name.getText().toString());
                    if (filename == null) { name.setError("Недопустимое имя файла"); return; }
                    dialog.dismiss();
                    new Thread(() -> checkSessionTarget(ref, localPath, filename), "foxy-session-target").start();
                });
            } catch (RuntimeException e) { fail("Не удалось открыть сохранение сессии"); }
        });
    }

    private Entry findSessionTarget(Uri tree, String filename) throws IOException {
        Entry found = null;
        for (Entry e : children(tree, DocumentsContract.getTreeDocumentId(tree))) {
            if (!e.name.equalsIgnoreCase(filename)) continue;
            if (found != null || !sessionFile(e))
                throw new IOException("Имя занято или неоднозначно: " + filename);
            found = e;
        }
        return found;
    }

    private void checkSessionTarget(String ref, String localPath, String filename) {
        try {
            Uri tree = workspace(ref);
            Entry old = findSessionTarget(tree, filename);
            if (old == null) {
                writeSession(tree, localPath, filename, null);
                return;
            }
            runOnUiThread(() -> {
                if (isFinishing() || isDestroyed()) { fail("Диалог недоступен"); return; }
                try {
                    themedDialog()
                        .setTitle("Заменить сессию?")
                        .setMessage(sessionDisplayName(old.name))
                        .setPositiveButton("Заменить", (d, which) -> new Thread(() ->
                            writeSession(tree, localPath, old.name, old), "foxy-session-write").start())
                        .setNegativeButton("Отмена", (d, which) -> cancelled())
                        .setOnCancelListener(d -> cancelled())
                        .show();
                } catch (RuntimeException e) { fail("Диалог недоступен"); }
            });
        } catch (IOException | RuntimeException e) {
            fail("Не удалось сохранить сессию: " + e.getMessage());
        }
    }

    private Uri renameSessionDocument(Uri uri, String name) throws IOException {
        Uri changed = DocumentsContract.renameDocument(getContentResolver(), uri, name);
        if (changed == null) throw new IOException("Хранилище не разрешает переименование");
        return changed;
    }

    /** Write and sync a separate document first. On replacement keep the old
     * document as a backup until the new name has been published successfully. */
    private void writeSession(Uri tree, String localPath, String filename, Entry expected) {
        Uri temporary = null, backup = null;
        String backupName = null;
        try {
            File dir = new File(getFilesDir(), "mobile-named-transfer").getCanonicalFile();
            File source = new File(localPath).getCanonicalFile();
            if (!dir.equals(source.getParentFile()) || !source.isFile() ||
                    source.length() <= 0 || source.length() > SESSION_MAX_BYTES)
                throw new IOException("Недопустимый файл подготовки сессии");
            Uri root = DocumentsContract.buildDocumentUriUsingTree(tree, DocumentsContract.getTreeDocumentId(tree));
            temporary = DocumentsContract.createDocument(getContentResolver(), root,
                "application/octet-stream", "foxy-session-" + UUID.randomUUID() + ".tmp");
            if (temporary == null) throw new IOException("Не удалось создать временный файл");
            ParcelFileDescriptor fd = getContentResolver().openFileDescriptor(temporary, "w");
            if (fd == null) throw new IOException("Не удалось открыть временный файл");
            try (FileOutputStream out = new ParcelFileDescriptor.AutoCloseOutputStream(fd);
                 InputStream in = new FileInputStream(source)) {
                byte[] buffer = new byte[128 * 1024];
                long total = 0, lastMib = -1;
                int length;
                while ((length = in.read(buffer)) != -1) {
                    if (destroyed) throw new IOException("Сохранение прервано");
                    total += length;
                    if (total > SESSION_MAX_BYTES) throw new IOException("Сессия слишком большая");
                    out.write(buffer, 0, length);
                    long mib = total / (1024 * 1024);
                    if (mib != lastMib) {
                        lastMib = mib;
                        synchronized (this) { progress = "Сохранение сессии · " + mib + " МиБ"; }
                    }
                }
                out.getFD().sync();
            }
            if (destroyed) throw new IOException("Сохранение прервано");
            Entry current = findSessionTarget(tree, filename);
            if ((expected == null && current != null) || (expected != null &&
                    (current == null || !expected.id.equals(current.id) || !expected.name.equals(current.name))))
                throw new IOException("Файл сессии изменился; повторите сохранение");

            if (current != null) {
                // Keep a recognizable, openable .foxy backup if the
                // process is killed between the two rename operations.
                backupName = sessionDisplayName(filename) + " (backup-" + UUID.randomUUID() + ")" + SESSION_SUFFIX;
                backup = renameSessionDocument(DocumentsContract.buildDocumentUriUsingTree(tree, current.id), backupName);
                String actualBackup = documentName(backup);
                if (!backupName.equals(actualBackup)) {
                    backupName = actualBackup;
                    throw new IOException("Не удалось создать резервное имя");
                }
            }
            temporary = renameSessionDocument(temporary, filename);
            if (!filename.equals(documentName(temporary)))
                throw new IOException("Хранилище изменило имя сессии");
            // Commit. Never delete this document during cleanup.
            temporary = null;
            String warning = "";
            if (backup != null) {
                try {
                    if (!DocumentsContract.deleteDocument(getContentResolver(), backup))
                        throw new IOException("Не удалось удалить резервную копию");
                    backup = null;
                } catch (IOException | RuntimeException e) {
                    warning = "Резервная копия осталась: " + backupName;
                }
            }
            synchronized (this) {
                if (!destroyed) {
                    label = filename;
                    reference = warning;
                    progress = "";
                    state = SESSION_SAVED;
                }
            }
        } catch (IOException | RuntimeException e) {
            // Remove only the new document that we created. Restore the old
            // name if possible; otherwise retain the backup for recovery.
            if (temporary != null) {
                try { DocumentsContract.deleteDocument(getContentResolver(), temporary); }
                catch (IOException | RuntimeException ignored) {}
            }
            String recovery = "";
            if (backup != null) {
                try {
                    if (findSessionTarget(tree, filename) != null)
                        throw new IOException("Имя занято");
                    Uri restored = renameSessionDocument(backup, filename);
                    if (!filename.equals(documentName(restored)))
                        throw new IOException("Имя не восстановлено");
                } catch (IOException | RuntimeException ignored) {
                    recovery = " · Старая сессия сохранена под резервным именем " + backupName;
                }
            }
            fail("Не удалось сохранить сессию: " + e.getMessage() + recovery);
        }
    }

    private static final int MAX_GEO_FILES = 512, MAX_GEO_DEPTH = 32;
    private static final String[] GEO_EXTENSIONS = {"", "gpx", "plt", "wpt", "kml", "klm", "fit", "trk", "ms"};

    /** Browse only descendants of the active kit's original 10-Tracks. */
    /** Resolve exactly the currently opened kit within the persisted workspace. */
    private Entry currentKit(Uri tree, String kitRef, String expectedName) throws IOException {
        Uri uri = Uri.parse(kitRef);
        Entry result = null;
        for (Entry entry : children(tree, DocumentsContract.getTreeDocumentId(tree))) {
            if (entry.directory && DocumentsContract.buildDocumentUriUsingTree(tree, entry.id).equals(uri)) {
                if (result != null || !entry.name.equals(expectedName))
                    throw new IOException("Исходный комплект изменился; откройте его заново");
                result = entry;
            }
        }
        if (result == null) throw new IOException("Исходная папка комплекта недоступна");
        return result;
    }

    private Entry currentTracks(Uri tree, Entry kit, boolean create) throws IOException {
        Entry found = null;
        for (Entry entry : children(tree, kit.id)) {
            if (entry.name.equalsIgnoreCase("10-Tracks")) {
                if (found != null || !entry.directory || !entry.name.equals("10-Tracks"))
                    throw new IOException("Некорректная папка 10-Tracks");
                found = entry;
            }
        }
        if (found != null || !create) return found;
        Uri created = newDocument(DocumentsContract.buildDocumentUriUsingTree(tree, kit.id),
            Document.MIME_TYPE_DIR, "10-Tracks");
        return new Entry(DocumentsContract.getDocumentId(created), "10-Tracks", true);
    }


    // WPT+ uses a stable SAF destination and a private snapshot. Rust owns
    // the merge policy. No original document is truncated or edited in place.
    private static final long WPT_MAX = 64L * 1024 * 1024;
    private volatile String wptChoiceStatus = "cancelled";

    private File wptStage(String path) throws IOException {
        File root = new File(getFilesDir(), "mobile-wpt").getCanonicalFile();
        File dir = new File(path).getCanonicalFile();
        if (!dir.isDirectory() || !root.equals(dir.getParentFile()) ||
            !dir.getName().startsWith("wpt-"))
            throw new IOException("Некорректная подготовка WPT");
        return dir;
    }

    private static boolean wptFile(Entry e) {
        return !e.directory && safeName(e.name) && !e.name.startsWith(".")
            && e.name.toLowerCase(Locale.ROOT).endsWith(".wpt");
    }

    private Entry wptNamed(Uri tree, Entry parent, String name) throws IOException {
        Entry found = null;
        for (Entry e : children(tree, parent.id)) {
            if (!e.name.equalsIgnoreCase(name)) continue;
            if (found != null || !wptFile(e))
                throw new IOException("Имя занято или неоднозначно: " + name);
            found = e;
        }
        return found;
    }

    // Re-resolve the exact original path in the current kit at every step.
    private Entry wptParent(Uri tree, Entry kit, String relative, boolean create) throws IOException {
        Entry parent = currentTracks(tree, kit, create);
        if (parent == null) throw new IOException("Папка 10-Tracks отсутствует");
        if (relative.isEmpty()) return parent;
        String[] parts = relative.split("/", -1);
        if (parts.length > MAX_GEO_DEPTH) throw new IOException("Слишком глубокий путь WPT");
        for (String part : parts) {
            if (!safeName(part) || part.startsWith(".")) throw new IOException("Недопустимый путь WPT");
            parent = syncChild(tree, parent, part, true, false);
            if (parent == null) throw new IOException("Папка WPT изменилась");
        }
        return parent;
    }

    private void wptChoiceError(Exception e) {
        wptChoiceStatus = "error:" + (e.getMessage() == null ? e.toString() : e.getMessage());
    }

    public String pollWptChoice() { return wptChoiceStatus; }

    /** mode: new = today's name (confirm overwrite); ftp = append directly
     * within 10-Tracks; append = also allow nested folders for Save/Share. */
    public synchronized String beginWptChoice(String ref, String kitRef, String kitName,
                                               String stage, String mode, String daily) {
        if (destroyed) return "Приложение закрыто";
        if ("pending".equals(wptChoiceStatus)) return "Выбор WPT уже выполняется";
        if (!mode.equals("new") && !mode.equals("ftp") && !mode.equals("append"))
            return "Неизвестный режим WPT";
        wptChoiceStatus = "pending";
        if (mode.equals("new")) {
            new Thread(() -> {
                try {
                    if (!daily.matches("Waypoints_[0-9]{8}\\.wpt"))
                        throw new IOException("Некорректное имя WPT");
                    pickWptTarget(ref, kitRef, kitName, stage, "", daily, null, true);
                } catch (IOException | RuntimeException e) { wptChoiceError(e); }
            }, "foxy-wpt-new").start();
        } else {
            browseWpt(ref, kitRef, kitName, stage, "", mode.equals("append"));
        }
        return "";
    }

    private void browseWpt(String ref, String kitRef, String kitName, String stage,
                           String relative, boolean nested) {
        new Thread(() -> {
            try {
                Uri tree = workspace(ref);
                Entry kit = currentKit(tree, kitRef, kitName);
                Entry parent = wptParent(tree, kit, relative, false);
                ArrayList<Entry> list = new ArrayList<>();
                for (Entry e : children(tree, parent.id)) {
                    if (wptFile(e) || (nested && e.directory && safeName(e.name) && !e.name.startsWith(".")))
                        list.add(e);
                }
                list.sort(Comparator.comparing((Entry e) -> !e.directory)
                    .thenComparing(e -> e.name.toLowerCase(Locale.ROOT)).thenComparing(e -> e.name));
                ArrayList<String> labels = new ArrayList<>();
                if (!relative.isEmpty()) labels.add("На уровень выше");
                for (Entry e : list) labels.add(e.directory ? e.name + "/" : e.name);
                runOnUiThread(() -> {
                    if (destroyed || isFinishing()) { wptChoiceStatus = "cancelled"; return; }
                    try {
                        AlertDialog.Builder builder = themedDialog()
                            .setTitle("WPT+ · 10-Tracks" + (relative.isEmpty() ? "" : "/" + relative))
                            .setNegativeButton("Отмена", (d,w) -> wptChoiceStatus = "cancelled")
                            .setOnCancelListener(d -> wptChoiceStatus = "cancelled");
                        if (labels.isEmpty()) builder.setMessage("В этой папке нет файлов WPT");
                        else builder.setItems(labels.toArray(new String[0]), (d,i) -> {
                            if (!relative.isEmpty() && i == 0) {
                                int slash = relative.lastIndexOf('/');
                                browseWpt(ref, kitRef, kitName, stage,
                                    slash < 0 ? "" : relative.substring(0, slash), nested);
                                return;
                            }
                            Entry entry = list.get(i - (relative.isEmpty() ? 0 : 1));
                            if (entry.directory) {
                                browseWpt(ref, kitRef, kitName, stage,
                                    relative.isEmpty() ? entry.name : relative + "/" + entry.name, nested);
                            } else new Thread(() -> {
                                try {
                                    pickWptTarget(ref, kitRef, kitName, stage, relative, entry.name, entry.id, false);
                                } catch (IOException | RuntimeException e) { wptChoiceError(e); }
                            }, "foxy-wpt-select").start();
                        });
                        builder.show();
                    } catch (RuntimeException e) { wptChoiceError(e); }
                });
            } catch (IOException | RuntimeException e) { wptChoiceError(e); }
        }, "foxy-wpt-list").start();
    }

    private boolean sameWptDocument(Uri uri, File local) throws IOException {
        if (!local.isFile()) return false;
        try (InputStream a = getContentResolver().openInputStream(uri);
             InputStream b = new FileInputStream(local)) {
            return a != null && sameBytes(a, b, false);
        }
    }

    private void snapshotWpt(Uri uri, File file) throws IOException {
        if (!file.createNewFile()) throw new IOException("Повторная подготовка WPT");
        try (InputStream in = getContentResolver().openInputStream(uri);
             FileOutputStream out = new FileOutputStream(file)) {
            if (in == null) throw new IOException("Файл WPT недоступен");
            byte[] buf = new byte[128 * 1024]; long length = 0; int n;
            while ((n = in.read(buf)) != -1) {
                if (destroyed || (length += n) > WPT_MAX)
                    throw new IOException("WPT слишком большой или чтение прервано");
                out.write(buf, 0, n);
            }
            out.getFD().sync();
        }
        if (!sameWptDocument(uri, file)) throw new IOException("Файл WPT изменился; выберите его заново");
    }

    private void pickWptTarget(String ref, String kitRef, String kitName, String stage,
                               String relative, String name, String expectedId, boolean create)
                               throws IOException {
        final String receipt;
        final boolean overwrite;
        final String actualName;
        synchronized (geoWriteLock) {
            if (destroyed) throw new IOException("Приложение закрыто");
            File dir = wptStage(stage);
            Uri tree = workspace(ref);
            Entry kit = currentKit(tree, kitRef, kitName);
            Entry parent = wptParent(tree, kit, relative, create);
            Entry old = wptNamed(tree, parent, name);
            if (!create && (old == null || !old.id.equals(expectedId) || !old.name.equals(name)))
                throw new IOException("Файл WPT изменился; выберите его заново");
            actualName = old == null ? name : old.name;
            overwrite = create && old != null;
            if (old != null)
                snapshotWpt(DocumentsContract.buildDocumentUriUsingTree(tree, old.id), new File(dir, "original.wpt"));
            try {
                org.json.JSONObject data = new org.json.JSONObject();
                data.put("directory", relative);
                data.put("parent_id", parent.id);
                data.put("name", actualName);
                data.put("file_id", old == null ? "" : old.id);
                receipt = data.toString();
            } catch (org.json.JSONException e) { throw new IOException(e); }
        }
        if (!overwrite) { wptChoiceStatus = receipt; return; }
        runOnUiThread(() -> {
            if (destroyed || isFinishing()) { wptChoiceStatus = "cancelled"; return; }
            try {
                themedDialog().setTitle("Перезаписать?")
                    .setMessage("В 10-Tracks уже есть " + actualName + ". Его содержимое будет заменено выбранными точками.")
                    .setPositiveButton("Перезаписать", (d,w) -> wptChoiceStatus = receipt)
                    .setNegativeButton("Отмена", (d,w) -> wptChoiceStatus = "cancelled")
                    .setOnCancelListener(d -> wptChoiceStatus = "cancelled").show();
            } catch (RuntimeException e) { wptChoiceError(e); }
        });
    }

    private Entry checkWptTarget(Uri tree, Entry parent, String name, String fileId,
                                 File original) throws IOException {
        Entry old = wptNamed(tree, parent, name);
        if (fileId.isEmpty()) {
            if (old != null) throw new IOException("Файл WPT уже появился; повторите выбор");
        } else if (old == null || !old.id.equals(fileId) || !old.name.equals(name) ||
                !sameWptDocument(DocumentsContract.buildDocumentUriUsingTree(tree, old.id), original)) {
            throw new IOException("Исходный WPT изменился; повторите выбор");
        }
        return old;
    }

    /** Publish only after a complete merge. Keep a recoverable old WPT until
     * the replacement has been renamed, located, and verified byte for byte.
     * A no-op WPT+ just revalidates the original, preserving its exact bytes. */
    public String publishWpt(String ref, String kitRef, String kitName, String stage,
                             String target, String mode) {
        synchronized (geoWriteLock) {
            Uri temporary = null, backup = null;
            String backupName = "", name = "";
            boolean committed = false;
            Uri tree = null;
            Entry parent = null;
            try {
                if (destroyed) throw new IOException("Приложение закрыто");
                File dir = wptStage(stage);
                File original = new File(dir, "original.wpt"), merged = new File(dir, "merged.wpt");
                if (!merged.isFile() || merged.length() > WPT_MAX)
                    throw new IOException("Некорректный результат WPT");
                org.json.JSONObject choice = new org.json.JSONObject(target);
                String relative = choice.getString("directory");
                name = choice.getString("name");
                String id = choice.getString("file_id");
                if (!wptFile(new Entry("", name, false))) throw new IOException("Недопустимое имя WPT");
                tree = workspace(ref);
                parent = wptParent(tree, currentKit(tree, kitRef, kitName), relative, false);
                if (!parent.id.equals(choice.getString("parent_id"))) throw new IOException("Папка WPT изменилась");
                Entry old = checkWptTarget(tree, parent, name, id, original);
                if ("verify".equals(mode)) {
                    if (old == null || !sameWptDocument(DocumentsContract.buildDocumentUriUsingTree(tree, old.id), merged))
                        throw new IOException("Не удалось проверить исходный WPT");
                    return "ok:";
                }
                if (!"write".equals(mode)) throw new IOException("Неизвестная операция WPT");
                Uri parentUri = DocumentsContract.buildDocumentUriUsingTree(tree, parent.id);
                temporary = newDocument(parentUri, "application/octet-stream", "foxy-wpt-" + UUID.randomUUID() + ".tmp");
                writeFtpFile(merged, temporary, new long[]{0}, false);
                Entry checked = wptParent(tree, currentKit(tree, kitRef, kitName), relative, false);
                if (!checked.id.equals(parent.id)) throw new IOException("Каталог WPT изменился");
                old = checkWptTarget(tree, checked, name, id, original);
                if (old != null) {
                    backupName = "foxy-wpt-backup-" + UUID.randomUUID() + ".wpt";
                    backup = renameSessionDocument(DocumentsContract.buildDocumentUriUsingTree(tree, old.id), backupName);
                    if (!backupName.equals(documentName(backup))) {
                        backupName = documentName(backup);
                        throw new IOException("Не удалось создать резервное имя");
                    }
                    if (!sameWptDocument(backup, original)) throw new IOException("Исходный WPT изменился при сохранении");
                }
                temporary = renameSessionDocument(temporary, name);
                if (!name.equals(documentName(temporary))) throw new IOException("Хранилище изменило имя WPT");
                requireMember(children(tree, checked.id),
                    new Entry(DocumentsContract.getDocumentId(temporary), name, false));
                if (!sameWptDocument(temporary, merged)) throw new IOException("Сохранённый WPT не совпадает с подготовленным");
                committed = true;
                temporary = null;
                if (backup != null && !DocumentsContract.deleteDocument(getContentResolver(), backup))
                    return "ok:Резервная копия осталась: " + backupName;
                return "ok:";
            } catch (Exception e) {
                if (committed) return "ok:Резервная копия осталась: " + backupName;
                if (temporary != null) try { DocumentsContract.deleteDocument(getContentResolver(), temporary); }
                catch (Exception ignored) {}
                String recovery = "";
                if (backup != null) try {
                    if (wptNamed(tree, parent, name) != null) throw new IOException("Имя занято");
                    Uri restored = renameSessionDocument(backup, name);
                    if (!name.equals(documentName(restored))) throw new IOException("Имя не восстановлено");
                } catch (Exception ignored) { recovery = " · Старый WPT сохранён под резервным именем " + backupName; }
                return "error:Не удалось сохранить WPT: " + e.getMessage() + recovery;
            }
        }
    }

    public void chooseGeoSource(String ref, String kitRef, String kitName, String excluded) {
        new Thread(() -> {
            try {
                Uri tree = workspace(ref);
                currentKit(tree, kitRef, kitName);
                runOnUiThread(() -> {
                    if (isFinishing() || isDestroyed()) { fail("Диалог недоступен"); return; }
                    try {
                        // Without an FTP profile the existing local workflow is unchanged.
                        if (!hasFtp()) {
                            chooseGeodata(ref, kitRef, excluded);
                            return;
                        }
                        themedDialog().setTitle("Загрузить геоданные")
                            .setItems(new String[]{"Локальные файлы", "С FTP"}, (d, i) -> {
                                if (i == 0) { chooseGeodata(ref, kitRef, excluded); return; }
                                try {
                                    String profile = readFtp();
                                    if (profile.isEmpty()) { fail("Настройте FTP-профиль"); return; }
                                    synchronized (this) {
                                        downloadCredentials = profile;
                                        state = FTP_PROFILE;
                                        progress = "";
                                    }
                                } catch (Exception e) {
                                    fail("FTP-профиль недоступен. Проверьте настройки.");
                                }
                            })
                            .setNegativeButton("Отмена", (d,w) -> cancelled())
                            .setOnCancelListener(d -> cancelled()).show();
                    } catch (RuntimeException e) { fail("Диалог недоступен"); }
                });
            } catch (IOException | RuntimeException e) {
                fail("Не удалось открыть комплект: " + e.getMessage());
            }
        }, "foxy-geo-source").start();
    }

    public void confirmFtp(String message, boolean allowDownload, boolean missing) {
        runOnUiThread(() -> {
            if (isFinishing() || isDestroyed()) { fail("Диалог недоступен"); return; }
            try {
                AlertDialog.Builder dialog = themedDialog().setTitle("Геоданные с FTP")
                    .setMessage(message);
                if (allowDownload) {
                    if (missing) {
                        dialog.setPositiveButton("Только отсутствующие", (d,w) -> {
                            synchronized (this) { state = FTP_MISSING; progress = ""; }
                        }).setNegativeButton("Отмена", (d,w) -> cancelled());
                    } else {
                        // With no new names, closing is the default action.
                        dialog.setPositiveButton("Закрыть", (d,w) -> cancelled());
                    }
                    dialog.setNeutralButton("Все файлы", (d,w) -> {
                        synchronized (this) { state = FTP_CONFIRMED; progress = ""; }
                    });
                } else dialog.setPositiveButton("Закрыть", (d,w) -> cancelled());
                dialog.setOnCancelListener(d -> cancelled()).show();
            } catch (RuntimeException e) { fail("Диалог недоступен"); }
        });
    }

    private static boolean ftpGeoName(String name) {
        if (!safeName(name)) return false;
        String lower = name.toLowerCase(Locale.ROOT);
        return lower.endsWith(".plt") || lower.endsWith(".wpt");
    }

    // Actual files in the direct destination, not objects imported into the
    // session or files in the separate 2OK exchange subtree.
    public String ftpLocalNames(String ref, String kitRef, String kitName) {
        synchronized (geoWriteLock) {
            try {
                Uri tree = workspace(ref);
                Entry kit = currentKit(tree, kitRef, kitName);
                Entry tracks = currentTracks(tree, kit, false);
                org.json.JSONArray names = new org.json.JSONArray();
                if (tracks != null) for (Entry entry : children(tree, tracks.id)) {
                    if (!entry.directory && ftpGeoName(entry.name)) names.put(entry.name);
                }
                return names.toString();
            } catch (IOException | RuntimeException e) {
                return "Не удалось прочитать 10-Tracks: " + e;
            }
        }
    }

    private static String freeGeoName(String name, HashSet<String> occupied) throws IOException {
        int dot = name.lastIndexOf('.');
        String stem = name.substring(0, dot), ext = name.substring(dot);
        for (int i = 0; i <= 10000; i++) {
            String candidate = i == 0 ? name : stem + " (" + i + ")" + ext;
            if (occupied.add(candidate.toLowerCase(Locale.ROOT))) return candidate;
        }
        throw new IOException("Нет свободного имени: " + name);
    }

    private void writeFtpFile(File source, Uri target, long[] total, boolean reportProgress) throws IOException {
        ParcelFileDescriptor fd = getContentResolver().openFileDescriptor(target, "w");
        if (fd == null) throw new IOException("Не удалось открыть временный файл");
        try (FileOutputStream out = new ParcelFileDescriptor.AutoCloseOutputStream(fd);
             InputStream in = new FileInputStream(source)) {
            byte[] buf = new byte[128 * 1024];
            long last = -1; int n;
            while ((n = in.read(buf)) != -1) {
                if (destroyed) throw new IOException("Сохранение прервано");
                out.write(buf, 0, n); total[0] += n;
                long mib = total[0] / (1024 * 1024);
                if (reportProgress && last != mib) {
                    synchronized (this) { progress = "Сохранение FTP · " + mib + " МиБ · " + source.getName(); }
                    last = mib;
                }
            }
            out.getFD().sync();
        }
    }

    // Serialize SAF publication, not HTTP reception or download.
    private final Object geoWriteLock = new Object();

    public String localDropIps() {
        java.util.LinkedHashSet<String> ips = new java.util.LinkedHashSet<>();
        try {
            java.util.Enumeration<java.net.NetworkInterface> interfaces = java.net.NetworkInterface.getNetworkInterfaces();
            while (interfaces != null && interfaces.hasMoreElements()) {
                java.net.NetworkInterface iface = interfaces.nextElement();
                if (!iface.isUp()) continue;
                java.util.Enumeration<java.net.InetAddress> addresses = iface.getInetAddresses();
                while (addresses.hasMoreElements()) addDropIp(ips, addresses.nextElement());
            }
        } catch (Exception ignored) {}
        // Some Android releases restrict interface enumeration.
        try {
            android.net.ConnectivityManager cm = (android.net.ConnectivityManager)
                getSystemService(CONNECTIVITY_SERVICE);
            if (cm != null) for (android.net.Network network : cm.getAllNetworks()) {
                android.net.LinkProperties links = cm.getLinkProperties(network);
                if (links != null) for (android.net.LinkAddress address : links.getLinkAddresses())
                    addDropIp(ips, address.getAddress());
            }
        } catch (Exception ignored) {}
        return android.text.TextUtils.join("\n", ips);
    }

    private static void addDropIp(java.util.Set<String> ips, java.net.InetAddress ip) {
        if (ip instanceof java.net.Inet4Address && !ip.isLoopbackAddress() &&
            !ip.isAnyLocalAddress() && !ip.isLinkLocalAddress() && !ip.isMulticastAddress())
            ips.add(ip.getHostAddress());
    }

    public String prepareDrop(String ref, String kitRef, String kitName) {
        synchronized (geoWriteLock) {
            Uri probe = null;
            try {
                if (destroyed) throw new IOException("FoxyDrop остановлен");
                Uri tree = workspace(ref);
                Entry kit = currentKit(tree, kitRef, kitName);
                Entry tracks = currentTracks(tree, kit, true);
                Uri parent = DocumentsContract.buildDocumentUriUsingTree(tree, tracks.id);
                probe = newDocument(parent, "application/octet-stream", "foxy-drop-check-" + UUID.randomUUID() + ".tmp");
                if (!DocumentsContract.deleteDocument(getContentResolver(), probe))
                    throw new IOException("Не удалось удалить пробный файл");
                return "";
            } catch (IOException | RuntimeException e) {
                if (probe != null) try { DocumentsContract.deleteDocument(getContentResolver(), probe); }
                catch (Exception ignored) {}
                return "10-Tracks: " + e;
            }
        }
    }

    // Synchronous JNI call on a background worker; no picker state is changed.
    // HTTP success is sent only after the SAF copy and final rename succeed.
    public String publishDrop(String ref, String kitRef, String kitName, String localPath, String name) {
        synchronized (geoWriteLock) {
            Uri temporary = null;
            try {
                if (destroyed) throw new IOException("FoxyDrop остановлен");
                File allowed = new File(getFilesDir(), "mobile-drop").getCanonicalFile();
                File file = new File(localPath).getCanonicalFile();
                if (!file.isFile() || !file.equals(new File(localPath).getAbsoluteFile()) ||
                    !file.getName().startsWith(".foxydrop-") || !file.getName().endsWith(".part") ||
                    file.getParentFile() == null || !file.getParentFile().getName().startsWith("drop-") ||
                    !allowed.equals(file.getParentFile().getParentFile()) ||
                    file.length() > 100L * 1024 * 1024 || !safeName(name) || !geodataName(name))
                    throw new IOException("Некорректный файл FoxyDrop");
                Uri tree = workspace(ref);
                Entry kit = currentKit(tree, kitRef, kitName);
                Entry tracks = currentTracks(tree, kit, true);
                Uri parent = DocumentsContract.buildDocumentUriUsingTree(tree, tracks.id);
                temporary = newDocument(parent, "application/octet-stream", "foxy-drop-" + UUID.randomUUID() + ".tmp");
                ParcelFileDescriptor fd = getContentResolver().openFileDescriptor(temporary, "w");
                if (fd == null) throw new IOException("Не удалось открыть временный файл");
                try (FileOutputStream out = new ParcelFileDescriptor.AutoCloseOutputStream(fd);
                     InputStream in = new FileInputStream(file)) {
                    byte[] buf = new byte[128 * 1024]; int n;
                    while ((n = in.read(buf)) != -1) {
                        if (destroyed) throw new IOException("Сохранение прервано");
                        out.write(buf, 0, n);
                    }
                    out.getFD().sync();
                }
                if (destroyed) throw new IOException("Сохранение прервано");
                Entry checked = currentKit(tree, kitRef, kitName);
                requireMember(children(tree, checked.id), tracks);
                HashSet<String> occupied = new HashSet<>();
                for (Entry entry : children(tree, tracks.id)) occupied.add(entry.name.toLowerCase(Locale.ROOT));
                String finalName = freeGeoName(name, occupied);
                temporary = renameSessionDocument(temporary, finalName);
                if (!finalName.equals(documentName(temporary))) throw new IOException("Хранилище изменило имя " + finalName);
                temporary = null;
                return "";
            } catch (IOException | RuntimeException e) {
                String error = "Не удалось сохранить FoxyDrop: " + e;
                if (temporary != null) {
                    try {
                        if (!DocumentsContract.deleteDocument(getContentResolver(), temporary))
                            error += " · Проверьте временный файл в 10-Tracks";
                    } catch (Exception ignored) { error += " · Проверьте временный файл в 10-Tracks"; }
                }
                return error;
            }
        }
    }

    // The Rust transport uses a private, persistent mirror. Only the SAF
    // bridge scans the shared tree and publishes verified incoming bytes.
    private volatile boolean syncCancelled = true;
    private volatile long syncForegroundToken;
    public synchronized String beginSync() {
        if (destroyed) return "Приложение закрыто";
        try {
            syncForegroundToken = FoxySyncForeground.request(this);
            syncCancelled = false;
        } catch (RuntimeException e) {
            syncCancelled = true;
            return "Не удалось запустить фоновую службу FoxySync: " + e;
        }
        // Notification permission is optional for the service on Android 13+.
        if (Build.VERSION.SDK_INT >= 33) runOnUiThread(() -> {
            if (destroyed || syncCancelled) return;
            String permission = "android.permission.POST_NOTIFICATIONS";
            if (checkSelfPermission(permission) != android.content.pm.PackageManager.PERMISSION_GRANTED
                    && !getPreferences(MODE_PRIVATE).getBoolean("sync_notification_requested", false)) {
                getPreferences(MODE_PRIVATE).edit().putBoolean("sync_notification_requested", true).apply();
                requestPermissions(new String[]{permission}, 54);
            }
        });
        return "";
    }
    public String awaitSyncForeground() {
        if (destroyed || syncCancelled) return "FoxySync остановлен";
        return FoxySyncForeground.awaitReady(syncForegroundToken);
    }
    public String syncForegroundStatus() {
        if (destroyed || syncCancelled) return "FoxySync остановлен";
        return FoxySyncForeground.status(syncForegroundToken);
    }
    public String cancelSync() {
        syncCancelled = true;
        FoxySyncForeground.cancel(syncForegroundToken);
        return "";
    }
    public synchronized String finishSync() {
        syncCancelled = true;
        long token = syncForegroundToken;
        syncForegroundToken = 0;
        FoxySyncForeground.finish(this, token);
        return "";
    }

    private final java.util.HashMap<String, String> syncFingerprints = new java.util.HashMap<>();
    private static final long SYNC_GEO_MAX = 512L * 1024 * 1024;
    private static final long SYNC_FILE_MAX = 100L * 1024 * 1024;
    private static final long SYNC_TOTAL_MAX = 2L * 1024 * 1024 * 1024;
    private static final String SYNC_QUOTA = ".mobile-sync-quota";

    private File syncRoot(String path) throws IOException {
        File root = new File(path).getCanonicalFile();
        File base = new File(getFilesDir(), "mobile-sync").getCanonicalFile();
        if (!root.getName().equals("10-Tracks") || root.getParentFile() == null ||
            !root.getParentFile().getName().matches("[0-9a-f]{64}") ||
            !base.equals(root.getParentFile().getParentFile()) || !root.isDirectory())
            throw new IOException("Некорректный кэш FoxySync");
        return root;
    }

    private static boolean syncGeo(String name) {
        return !name.startsWith(".") && name.toLowerCase(Locale.ROOT).matches(".*\\.(gpx|plt|wpt|ms|fit|kml|trk)");
    }
    private static boolean syncExchange(String name) {
        return !name.startsWith(".") && (syncGeo(name) ||
            name.toLowerCase(Locale.ROOT).matches(".*\\.(jpg|jpeg|png|webp|pdf|txt|md|csv|zip)"));
    }
    private Entry syncChild(Uri tree, Entry parent, String name, boolean directory, boolean create) throws IOException {
        Entry found = null;
        for (Entry entry : children(tree, parent.id)) {
            if (!entry.name.equalsIgnoreCase(name)) continue;
            if (found != null || !entry.name.equals(name) || entry.directory != directory)
                throw new IOException("Конфликт имён FoxySync: " + name);
            found = entry;
        }
        if (found != null || !create) return found;
        Uri uri = newDocument(DocumentsContract.buildDocumentUriUsingTree(tree, parent.id),
            directory ? Document.MIME_TYPE_DIR : "application/octet-stream", name);
        return new Entry(DocumentsContract.getDocumentId(uri), name, directory);
    }
    private static final class SyncMeta {
        final Entry entry;
        final long[] stat;
        SyncMeta(Entry entry, long size, long modified) {
            this.entry = entry;
            this.stat = new long[]{size, modified};
        }
    }

    /** Fetch a whole directory's metadata with one provider query. */
    private ArrayList<SyncMeta> syncChildren(Uri tree, Entry dir) throws IOException {
        Uri location = DocumentsContract.buildChildDocumentsUriUsingTree(tree, dir.id);
        ArrayList<SyncMeta> result = new ArrayList<>();
        try (Cursor c = getContentResolver().query(location, new String[]{
                Document.COLUMN_DOCUMENT_ID, Document.COLUMN_DISPLAY_NAME, Document.COLUMN_MIME_TYPE,
                Document.COLUMN_SIZE, Document.COLUMN_LAST_MODIFIED}, null, null, null)) {
            if (c == null) throw new IOException("Папка FoxySync недоступна");
            while (c.moveToNext()) {
                if (destroyed || syncCancelled) throw new IOException("FoxySync остановлен");
                String name = c.getString(1);
                if (!safeName(name)) continue;
                Entry entry = new Entry(c.getString(0), name, Document.MIME_TYPE_DIR.equals(c.getString(2)));
                long size = c.isNull(3) ? -1 : c.getLong(3);
                result.add(new SyncMeta(entry, size, c.isNull(4) ? 0 : c.getLong(4)));
                if (result.size() > 10000) throw new IOException("Слишком много документов FoxySync");
            }
        }
        return result;
    }

    private long[] syncStat(Uri uri) throws IOException {
        try (Cursor c = getContentResolver().query(uri,
                new String[]{Document.COLUMN_SIZE, Document.COLUMN_LAST_MODIFIED}, null, null, null)) {
            if (c == null || !c.moveToFirst() || c.isNull(0))
                throw new IOException("Не удалось определить размер файла FoxySync");
            long size = c.getLong(0);
            if (size < 0) throw new IOException("Некорректный размер файла FoxySync");
            return new long[]{size, c.isNull(1) ? 0 : c.getLong(1)};
        }
    }

    private boolean sameBytes(InputStream left, InputStream right) throws IOException {
        return sameBytes(left, right, true);
    }

    private boolean sameBytes(InputStream left, InputStream right, boolean sync) throws IOException {
        byte[] a = new byte[128 * 1024], b = new byte[128 * 1024];
        while (true) {
            if (destroyed || (sync && syncCancelled))
                throw new IOException(sync ? "FoxySync остановлен" : "Чтение WPT прервано");
            int n = left.read(a);
            if (n < 0) return right.read() < 0;
            int offset = 0;
            while (offset < n) {
                int read = right.read(b, offset, n - offset);
                if (read < 0) return false;
                offset += read;
            }
            for (int i = 0; i < n; i++) if (a[i] != b[i]) return false;
        }
    }
    private boolean sameDocument(Uri uri, File local) throws IOException {
        if (!local.isFile() || syncStat(uri)[0] != local.length()) return false;
        try (InputStream a = getContentResolver().openInputStream(uri);
             InputStream b = new FileInputStream(local)) {
            return a != null && sameBytes(a, b);
        }
    }

    private static String mirrorFingerprint(Entry entry, long[] stat, File file) {
        return entry.id + "\n" + stat[0] + ":" + stat[1] + ":" + file.length() + ":" + file.lastModified();
    }

    private void refreshSyncFile(Uri tree, Entry entry, File dest, long[] stat, long limit) throws IOException {
        if (stat[0] > limit) return;
        String key = dest.getAbsolutePath();
        String fingerprint = mirrorFingerprint(entry, stat, dest);
        if (stat[1] > 0 && dest.isFile() && fingerprint.equals(syncFingerprints.get(key))) return;
        Uri uri = DocumentsContract.buildDocumentUriUsingTree(tree, entry.id);
        File temp = File.createTempFile(".mobile-sync-", ".tmp", dest.getParentFile());
        try {
            long count = 0;
            try (InputStream in = getContentResolver().openInputStream(uri);
                 FileOutputStream out = new FileOutputStream(temp)) {
                if (in == null) throw new IOException("Недоступен " + entry.name);
                byte[] buf = new byte[128 * 1024]; int n;
                while ((n = in.read(buf)) != -1) {
                    if (destroyed || syncCancelled || n > limit - count) throw new IOException("Копирование FoxySync прервано");
                    out.write(buf, 0, n); count += n;
                }
                out.getFD().sync();
            }
            if (count != stat[0] || !java.util.Arrays.equals(stat, syncStat(uri)))
                throw new IOException("Файл изменился при копировании: " + entry.name);
            boolean identical = false;
            if (dest.isFile() && dest.length() == count) {
                try (InputStream a = new FileInputStream(temp); InputStream b = new FileInputStream(dest)) {
                    identical = sameBytes(a, b);
                }
            }
            // Preserve the mirror stamp of byte-identical copies, including
            // received files, so the shared receipt ledger stays valid.
            if (!identical) {
                if (dest.isFile() && temp.lastModified() == dest.lastModified()
                    && !temp.setLastModified(dest.lastModified() + 1))
                    throw new IOException("Не удалось обновить метку времени кэша " + entry.name);
                if (!temp.renameTo(dest)) throw new IOException("Не удалось обновить кэш " + entry.name);
            }
            syncFingerprints.put(key, mirrorFingerprint(entry, stat, dest));
        } finally { temp.delete(); }
    }

    private void removeSyncPrivate(File file) throws IOException {
        if (file.isDirectory()) {
            File[] files = file.listFiles();
            if (files == null) throw new IOException("Недоступен кэш FoxySync");
            for (File child : files) removeSyncPrivate(child);
        }
        if (!file.delete()) throw new IOException("Не удалось очистить кэш " + file.getName());
        syncFingerprints.remove(file.getAbsolutePath());
    }

    private void refreshSyncDirectory(Uri tree, Entry dir, File local, boolean exchange, boolean hidden,
                                      int depth, long[] total, int[] count, java.util.Set<String> keep) throws IOException {
        if (depth > 32 || ++count[0] > 20000 || destroyed || syncCancelled) throw new IOException("Слишком большой каталог FoxySync");
        mkdir(local);
        java.util.HashSet<String> names = new java.util.HashSet<>();
        for (SyncMeta metadata : syncChildren(tree, dir)) {
            Entry e = metadata.entry;
            if (++count[0] > 20000) throw new IOException("Слишком много документов FoxySync");
            if (!names.add(e.name.toLowerCase(Locale.ROOT))) throw new IOException("Неоднозначное имя " + e.name);
            boolean excluded = hidden || e.name.startsWith(".");
            File dest = new File(local, e.name);
            if (e.directory) {
                if (exchange && excluded) {
                    long bytes = syncUsage(tree, e, depth + 1, count);
                    if (bytes > SYNC_TOTAL_MAX - total[0]) throw new IOException("Папка 2OK больше 2 ГиБ");
                    total[0] += bytes;
                    continue;
                }
                if ((exchange || syncGeo(e.name)) && dest.isFile()) removeSyncPrivate(dest);
                if (exchange) {
                    refreshSyncDirectory(tree, e, dest, true, false, depth + 1, total, count, keep);
                    keep.add(dest.getAbsolutePath());
                } else if (syncGeo(e.name)) {
                    // A directory named like a geofile occupies that name.
                    mkdir(dest);
                    keep.add(dest.getAbsolutePath());
                }
                continue;
            }
            if (!exchange && !syncGeo(e.name)) continue;
            long[] stat = metadata.stat;
            if (stat[0] < 0) throw new IOException("Размер неизвестен: " + e.name);
            if (exchange) {
                if (stat[0] > SYNC_TOTAL_MAX - total[0]) throw new IOException("Папка 2OK больше 2 ГиБ");
                total[0] += stat[0];
            }
            long limit = exchange ? SYNC_FILE_MAX : SYNC_GEO_MAX;
            if (excluded || !(exchange ? syncExchange(e.name) : syncGeo(e.name))) continue;
            if (dest.isDirectory()) removeSyncPrivate(dest);
            if (stat[0] > limit) {
                // Ineligible for transmission but must still occupy the
                // name, so collision aliases work as on desktop.
                long placeholderSize = exchange ? stat[0] : SYNC_GEO_MAX + 1;
                if (dest.exists() && dest.length() != placeholderSize) removeSyncPrivate(dest);
                try (java.io.RandomAccessFile placeholder = new java.io.RandomAccessFile(dest, "rw")) {
                    placeholder.setLength(placeholderSize);
                }
                syncFingerprints.remove(dest.getAbsolutePath());
            } else {
                refreshSyncFile(tree, e, dest, stat, limit);
            }
            keep.add(dest.getAbsolutePath());
            if (exchange) total[1] += stat[0];
        }
    }

    private void pruneSyncMirror(File dir, java.util.Set<String> keep, boolean exchange) throws IOException {
        File[] entries = dir.listFiles();
        if (entries == null) throw new IOException("Кэш FoxySync недоступен");
        for (File file : entries) {
            if (!exchange && !syncGeo(file.getName())) continue;
            if (file.isDirectory()) pruneSyncMirror(file, keep, true);
            if (!keep.contains(file.getAbsolutePath())) {
                if (!file.delete()) throw new IOException("Не удалось очистить кэш " + file.getName());
                syncFingerprints.remove(file.getAbsolutePath());
            }
        }
    }

    public String refreshSync(String ref, String kitRef, String kitName, String localPath, String channel) {
        synchronized (geoWriteLock) {
            try {
                File root = syncRoot(localPath);
                Uri tree = workspace(ref);
                Entry kit = currentKit(tree, kitRef, kitName);
                Entry tracks = currentTracks(tree, kit, true);
                boolean exchange = channel.equals("exchange");
                Entry dir = exchange ? syncChild(tree, tracks, "2OK", true, true) : tracks;
                File local = exchange ? new File(root, "2OK") : root;
                long[] total = {0, 0};
                java.util.HashSet<String> keep = new java.util.HashSet<>();
                refreshSyncDirectory(tree, dir, local, exchange, false, 0, total, new int[]{0}, keep);
                pruneSyncMirror(local, keep, exchange);
                // Account for public unsupported/hidden/over-size attachments
                // without copying them into the eligible mirror.
                if (exchange) {
                    try (java.io.RandomAccessFile quota = new java.io.RandomAccessFile(new File(local, SYNC_QUOTA), "rw")) {
                        quota.setLength(total[0] - total[1]);
                    }
                }
                return "";
            } catch (IOException | RuntimeException e) { return e.toString(); }
        }
    }

    public String checkSync(String ref, String kitRef, String kitName, String localPath, String relative) {
        synchronized (geoWriteLock) {
            try {
                if (destroyed || syncCancelled) throw new IOException("FoxySync остановлен");
                File root = syncRoot(localPath);
                String[] parts = relative.split("/", -1);
                boolean exchange = parts.length > 1 && parts[0].equals("2OK");
                if (parts.length > 33 || (!exchange && parts.length != 1))
                    throw new IOException("Некорректный путь FoxySync");
                for (String part : parts) if (!safeName(part) || part.startsWith("."))
                    throw new IOException("Некорректный путь FoxySync");
                Uri tree = workspace(ref);
                Entry parent = currentTracks(tree, currentKit(tree, kitRef, kitName), false);
                for (int i = 0; i + 1 < parts.length && parent != null; i++)
                    parent = syncChild(tree, parent, parts[i], true, false);
                if (parent == null) return "changed";
                Entry file = syncChild(tree, parent, parts[parts.length - 1], false, false);
                if (file == null) return "changed";
                Uri uri = DocumentsContract.buildDocumentUriUsingTree(tree, file.id);
                return sameDocument(uri, new File(root, relative)) ? "" : "changed";
            } catch (IOException | RuntimeException e) { return e.toString(); }
        }
    }

    public String publishSync(String ref, String kitRef, String kitName, String localPath,
                              String sourcePath, String relative, String replace) {
        synchronized (geoWriteLock) {
            Uri temporary = null, backup = null;
            boolean committed = false;
            String name = "";
            try {
                if (destroyed || syncCancelled) throw new IOException("FoxySync остановлен");
                File root = syncRoot(localPath);
                File file = new File(sourcePath).getCanonicalFile();
                if (!file.isFile() || !new File(root, ".foxysync-incoming").equals(file.getParentFile()) ||
                    !file.getName().endsWith(".part")) throw new IOException("Некорректный временный файл FoxySync");
                String[] parts = relative.split("/", -1);
                boolean exchange = parts.length > 1 && parts[0].equals("2OK");
                if (parts.length > 33 || (!exchange && parts.length != 1))
                    throw new IOException("Некорректный путь FoxySync");
                for (String part : parts) if (!safeName(part) || part.startsWith("."))
                    throw new IOException("Некорректный путь FoxySync");
                name = parts[parts.length - 1];
                if (!(exchange ? syncExchange(name) : syncGeo(name)) ||
                    file.length() > (exchange ? SYNC_FILE_MAX : SYNC_GEO_MAX))
                    throw new IOException("Недопустимый файл FoxySync");
                Uri tree = workspace(ref);
                Entry kit = currentKit(tree, kitRef, kitName);
                Entry parent = currentTracks(tree, kit, true);
                for (int i = 0; i + 1 < parts.length; i++) parent = syncChild(tree, parent, parts[i], true, true);
                Entry old = syncChild(tree, parent, name, false, false);
                File mirror = new File(root, relative);
                Uri oldUri = old == null ? null : DocumentsContract.buildDocumentUriUsingTree(tree, old.id);
                boolean replacing = replace.equals("true");
                if (replacing ? old == null || !sameDocument(oldUri, mirror) : old != null)
                    throw new IOException("Исходный файл изменился: " + relative);
                if (exchange) {
                    Entry exchangeRoot = syncChild(tree, currentTracks(tree, kit, false), "2OK", true, false);
                    long used = syncUsage(tree, exchangeRoot, 0, new int[]{0});
                    long previous = old == null ? 0 : syncStat(oldUri)[0];
                    if (used - previous + file.length() > SYNC_TOTAL_MAX)
                        throw new IOException("Превышен лимит 2OK");
                }
                Uri parentUri = DocumentsContract.buildDocumentUriUsingTree(tree, parent.id);
                temporary = newDocument(parentUri, "application/octet-stream", "foxy-sync-" + UUID.randomUUID() + ".tmp");
                ParcelFileDescriptor fd = getContentResolver().openFileDescriptor(temporary, "w");
                if (fd == null) throw new IOException("Не удалось открыть временный файл");
                try (FileOutputStream out = new ParcelFileDescriptor.AutoCloseOutputStream(fd);
                     InputStream in = new FileInputStream(file)) {
                    byte[] buf = new byte[128 * 1024]; int n;
                    while ((n = in.read(buf)) != -1) {
                        if (destroyed || syncCancelled) throw new IOException("FoxySync остановлен");
                        out.write(buf, 0, n);
                    }
                    out.getFD().sync();
                }
                if (destroyed || syncCancelled) throw new IOException("FoxySync остановлен");
                // Validate the full live path again before changing its name.
                Entry checked = currentTracks(tree, currentKit(tree, kitRef, kitName), false);
                for (int i = 0; i + 1 < parts.length; i++) checked = syncChild(tree, checked, parts[i], true, false);
                if (!checked.id.equals(parent.id)) throw new IOException("Каталог обмена изменился");
                Entry now = syncChild(tree, checked, name, false, false);
                if (replacing) {
                    if (now == null || !now.id.equals(old.id) || !sameDocument(oldUri, mirror))
                        throw new IOException("Исходный файл изменился: " + relative);
                    backup = renameSessionDocument(oldUri, "foxy-sync-backup-" + UUID.randomUUID() + ".tmp");
                } else if (now != null) throw new IOException("Файл уже существует: " + relative);
                temporary = renameSessionDocument(temporary, name);
                if (!name.equals(documentName(temporary))) throw new IOException("Хранилище изменило имя " + name);
                // A rename receipt alone is not enough: verify the resulting
                // document is listed in the exact original SAF directory and
                // its size matches before acknowledging it to the sender.
                String publishedId = DocumentsContract.getDocumentId(temporary);
                requireMember(children(tree, checked.id), new Entry(publishedId, name, false));
                if (syncStat(temporary)[0] != file.length())
                    throw new IOException("Размер сохранённого файла FoxySync не совпал: " + name);
                committed = true;
                temporary = null;
                syncFingerprints.remove(mirror.getAbsolutePath());
                android.util.Log.i("FoxySync", "Сохранён файл: " + publishedId + " (" + file.length() + " байт)");
                if (backup != null && !DocumentsContract.deleteDocument(getContentResolver(), backup))
                    android.util.Log.w("FoxySync", "Не удалён резервный файл " + backup);
                return "";
            } catch (IOException | RuntimeException e) {
                if (committed) return ""; // The verified final document is already installed.
                if (temporary != null) try { DocumentsContract.deleteDocument(getContentResolver(), temporary); }
                catch (Exception ignored) {}
                if (backup != null) try {
                    Uri restored = renameSessionDocument(backup, name);
                    if (!name.equals(documentName(restored))) throw new IOException("Имя резервной копии изменено");
                } catch (Exception restoreError) { return e + " · Проверьте резервный файл FoxySync: " + restoreError; }
                return e.toString();
            }
        }
    }

    private long syncUsage(Uri tree, Entry dir, int depth, int[] count) throws IOException {
        if (dir == null || depth > 32 || destroyed || syncCancelled) throw new IOException("Папка 2OK недоступна");
        long total = 0;
        for (SyncMeta metadata : syncChildren(tree, dir)) {
            Entry e = metadata.entry;
            if (++count[0] > 20000) throw new IOException("Слишком много документов FoxySync");
            long n = e.directory ? syncUsage(tree, e, depth + 1, count) : metadata.stat[0];
            if (n < 0) throw new IOException("Размер неизвестен: " + e.name);
            if (n > SYNC_TOTAL_MAX - total) throw new IOException("Папка 2OK больше 2 ГиБ");
            total += n;
        }
        return total;
    }

    /** The shared FTP service has completed all RETR and manifest checks.
     * Only now publish new documents. Never replace an existing document.
     * Roll back only URIs created by this batch if publication fails. */
    private static final class FtpPublication {
        final Uri tree;
        final Entry kit, tracks;
        final ArrayList<Entry> saved;
        FtpPublication(Uri tree, Entry kit, Entry tracks, ArrayList<Entry> saved) {
            this.tree = tree; this.kit = kit; this.tracks = tracks; this.saved = saved;
        }
    }

    // FTP downloads and PLT upload preparation save complete new SAF
    // documents. Explicit WPT replacements use publishWpt instead.
    // Caller holds geoWriteLock.
    private FtpPublication publishGeoBatch(String ref, String kitRef, String kitName,
                                            String localPath, String stagingRoot,
                                            boolean reportProgress, boolean missingOnly) throws IOException {
        ArrayList<Uri> created = new ArrayList<>();
        try {
            Uri tree = workspace(ref);
            Entry kit = currentKit(tree, kitRef, kitName);
            File allowed = new File(getFilesDir(), stagingRoot).getCanonicalFile();
            File directory = new File(localPath).getCanonicalFile();
            if (!directory.isDirectory() || !directory.getName().equals("10-Tracks") || directory.getParentFile() == null ||
                !allowed.equals(directory.getParentFile().getParentFile()))
                throw new IOException("Некорректная папка подготовки FTP");
            File[] files = directory.listFiles();
            if (files == null || files.length == 0 || files.length > 10000)
                throw new IOException("Нет подготовленных файлов FTP");
            java.util.Arrays.sort(files, Comparator.comparing(File::getName));
            for (File file : files) {
                if (!file.isFile() || !ftpGeoName(file.getName()) ||
                    !file.getCanonicalFile().equals(file.getAbsoluteFile()))
                    throw new IOException("Недопустимый файл FTP");
            }
            Entry tracks = currentTracks(tree, kit, true);
            Uri parent = DocumentsContract.buildDocumentUriUsingTree(tree, tracks.id);
            long[] bytes = {0};
            for (File file : files) {
                if (destroyed) throw new IOException("Сохранение прервано");
                Uri temp = newDocument(parent, "application/octet-stream", "foxy-ftp-" + UUID.randomUUID() + ".tmp");
                created.add(temp);
                writeFtpFile(file, temp, bytes, reportProgress);
            }
            if (destroyed) throw new IOException("Сохранение прервано");
            Entry checked = currentKit(tree, kitRef, kitName);
            requireMember(children(tree, checked.id), tracks);
            HashSet<String> occupied = new HashSet<>();
            for (Entry e : children(tree, tracks.id)) occupied.add(e.name.toLowerCase(Locale.ROOT));
            ArrayList<Entry> saved = new ArrayList<>();
            for (int i = 0; i < files.length; i++) {
                if (destroyed) throw new IOException("Сохранение прервано");
                if (missingOnly && occupied.contains(files[i].getName().toLowerCase(Locale.ROOT))) {
                    if (!DocumentsContract.deleteDocument(getContentResolver(), created.get(i)))
                        throw new IOException("Не удалось удалить временный файл FTP");
                    created.set(i, null);
                    continue;
                }
                String name = freeGeoName(files[i].getName(), occupied);
                Uri renamed = renameSessionDocument(created.get(i), name);
                created.set(i, renamed);
                if (!name.equals(documentName(renamed)))
                    throw new IOException("Хранилище изменило имя " + name);
                saved.add(new Entry(DocumentsContract.getDocumentId(renamed), name, false));
            }
            return new FtpPublication(tree, kit, tracks, saved);
        } catch (IOException | RuntimeException e) {
            int remaining = 0;
            for (Uri uri : created) {
                if (uri == null) continue;
                try {
                    if (!DocumentsContract.deleteDocument(getContentResolver(), uri)) remaining++;
                } catch (Exception ignored) { remaining++; }
            }
            throw new IOException("Не удалось сохранить геоданные FTP: " + e.getMessage() +
                (remaining == 0 ? "" : " · Проверьте 10-Tracks: не удалось убрать " + remaining + " новых документов"));
        }
    }

    public void publishFtp(String ref, String kitRef, String kitName, String localPath, boolean missingOnly) {
        new Thread(() -> {
            synchronized (geoWriteLock) {
                FtpPublication publication;
                try {
                    publication = publishGeoBatch(ref, kitRef, kitName, localPath, "mobile-ftp", true, missingOnly);
                } catch (IOException | RuntimeException e) {
                    fail(e.getMessage());
                    return;
                }
                try {
                    offerFtpImport(publication.tree, publication.kit, publication.tracks, publication.saved);
                } catch (RuntimeException e) {
                    ftpPublished("Файлы с FTP сохранены. Импорт не запущен: " + e.getMessage());
                }
            }
        }, "foxy-publish-ftp").start();
    }

    // Direct JNI calls from the upload preparation worker. The existing
    // Android Keystore profile is the only credential source. Do not copy
    // credentials to the picker state, UI, logs or the session.
    public String readFtpForUpload() {
        try {
            if (destroyed) return "";
            return readFtp();
        } catch (Exception e) { return ""; }
    }

    public String publishUpload(String ref, String kitRef, String kitName, String localPath) {
        synchronized (geoWriteLock) {
            try {
                FtpPublication publication = publishGeoBatch(ref, kitRef, kitName, localPath, "mobile-upload", false, false);
                org.json.JSONArray names = new org.json.JSONArray();
                for (Entry entry : publication.saved) names.put(entry.name);
                return names.toString();
            } catch (IOException | RuntimeException e) {
                return e.getMessage() == null ? "Не удалось сохранить файлы" : e.getMessage();
            }
        }
    }

    private void ftpPublished(String message) {
        synchronized (this) { label = message; state = FTP_PUBLISHED; progress = ""; }
    }

    private void offerFtpImport(Uri tree, Entry kit, Entry tracks, ArrayList<Entry> saved) {
        String message = "Сохранено файлов в 10-Tracks: " + saved.size();
        if (saved.isEmpty()) { ftpPublished("Все выбранные файлы уже присутствуют в 10-Tracks"); return; }
        runOnUiThread(() -> {
            if (isFinishing() || isDestroyed()) { ftpPublished(message); return; }
            try {
                AlertDialog.Builder dialog = themedDialog().setTitle("Геоданные с FTP");
                if (saved.size() <= MAX_GEO_FILES) {
                    dialog.setMessage(message + "\nИмпортировать сохранённые файлы в текущую сессию?")
                        .setPositiveButton("Импортировать", (d,w) ->
                            new Thread(() -> copyFtpForImport(tree, kit, tracks, saved, message),
                                "foxy-ftp-import").start())
                        .setNegativeButton("Закрыть", (d,w) -> ftpPublished(message));
                } else {
                    dialog.setMessage(message + "\nДля импорта выберите файлы из 10-Tracks (не более 512 за раз).")
                        .setPositiveButton("Закрыть", (d,w) -> ftpPublished(message));
                }
                dialog.setOnCancelListener(d -> ftpPublished(message)).show();
            } catch (RuntimeException e) { ftpPublished(message + " · Импорт не запущен"); }
        });
    }

    private void copyFtpForImport(Uri tree, Entry kit, Entry tracks, ArrayList<Entry> saved, String message) {
        File staging = null;
        try {
            // Validate exact document IDs again, including the parent chain.
            requireMember(children(tree, DocumentsContract.getTreeDocumentId(tree)), kit);
            requireMember(children(tree, kit.id), tracks);
            ArrayList<Entry> current = children(tree, tracks.id);
            staging = mkdir(new File(mkdir(new File(getFilesDir(), "mobile-geodata-imports")), "geo-" + UUID.randomUUID()));
            long[] bytes = {0};
            long mib = 1024L * 1024L;
            for (Entry entry : saved) {
                if (!ftpGeoName(entry.name)) throw new IOException("Недопустимый файл");
                copyFile(tree, requireMember(current, entry), staging, bytes, 64L * mib, 256L * mib, "Геоданные");
            }
            synchronized (this) {
                if (!destroyed) {
                    reference = staging.getAbsolutePath();
                    state = GEODATA;
                    progress = "";
                    staging = null;
                }
            }
        } catch (IOException | RuntimeException e) {
            ftpPublished(message + " · Не удалось импортировать: " + e.getMessage());
        } finally {
            if (staging != null) deleteTree(staging);
        }
    }

    public void chooseGeodata(final String ref, final String kitRef, final String excluded) {
        new Thread(() -> {
            try {
                Uri tree = workspace(ref);
                Entry kit = null;
                Uri kitUri = Uri.parse(kitRef);
                for (Entry entry : children(tree, DocumentsContract.getTreeDocumentId(tree))) {
                    if (entry.directory &&
                        DocumentsContract.buildDocumentUriUsingTree(tree, entry.id).equals(kitUri)) {
                        kit = entry;
                        break;
                    }
                }
                if (kit == null) throw new IOException("Исходная папка комплекта недоступна");
                Entry tracks = null;
                for (Entry entry : children(tree, kit.id)) {
                    if (entry.directory && entry.name.equals("10-Tracks")) {
                        tracks = entry;
                        break;
                    }
                }
                if (tracks == null) throw new IOException("В комплекте нет папки 10-Tracks");
                new GeoBrowser(tree, kit, tracks, excluded).browse(new ArrayList<>());
            } catch (IOException | RuntimeException e) {
                fail("Не удалось открыть 10-Tracks: " + e.getMessage());
            }
        }, "foxy-geodata-root").start();
    }

    private static String relativeFolder(ArrayList<Entry> parents) {
        StringBuilder path = new StringBuilder();
        for (Entry e : parents) {
            if (path.length() > 0) path.append('/');
            path.append(e.name);
        }
        return path.toString();
    }

    private static final class PickedGeo {
        final ArrayList<Entry> parents;
        final Entry file;
        final String relative;

        PickedGeo(ArrayList<Entry> parents, Entry file) {
            this.parents = new ArrayList<>(parents);
            this.file = file;
            String folder = relativeFolder(parents);
            this.relative = folder.isEmpty() ? file.name : folder + "/" + file.name;
        }
    }

    /** Match a child by both its name and document ID, never by a guessed URI. */
    private static Entry requireMember(ArrayList<Entry> entries, Entry expected) throws IOException {
        Entry found = null;
        for (Entry e : entries) {
            if (!e.name.equals(expected.name)) continue;
            if (found != null || e.directory != expected.directory || !e.id.equals(expected.id))
                throw new IOException("Изменился или неоднозначен документ " + expected.name);
            found = e;
        }
        if (found == null) throw new IOException("Документ недоступен: " + expected.name);
        return found;
    }

    private final class GeoBrowser {
        final Uri tree;
        final Entry kit, tracks;
        final String excluded;
        // Kept across navigation, accessed by the UI thread only.
        final LinkedHashMap<String, PickedGeo> selected = new LinkedHashMap<>();
        int extensionFilter = 0; // 0 = all formats; preserved within this browser

        GeoBrowser(Uri tree, Entry kit, Entry tracks, String excluded) {
            this.tree = tree;
            this.kit = kit;
            this.tracks = tracks;
            this.excluded = excluded;
        }

        private boolean eligible(Entry e, boolean atRoot) {
            return !e.directory && geodataName(e.name)
                && !(atRoot && excluded.equals(e.name));
        }

        private ArrayList<Entry> folderEntries(ArrayList<Entry> parents) throws IOException {
            if (parents.size() > MAX_GEO_DEPTH) throw new IOException("Слишком глубокая папка");
            String rootId = DocumentsContract.getTreeDocumentId(tree);
            requireMember(children(tree, rootId), kit);
            requireMember(children(tree, kit.id), tracks);
            HashSet<String> ancestors = new HashSet<>();
            ancestors.add(rootId);
            if (!ancestors.add(kit.id) || !ancestors.add(tracks.id))
                throw new IOException("Циклическая структура папок");
            String id = tracks.id;
            for (Entry parent : parents) {
                if (!parent.directory || !ancestors.add(parent.id))
                    throw new IOException("Циклическая структура папок");
                requireMember(children(tree, id), parent);
                id = parent.id;
            }
            return children(tree, id);
        }

        void browse(final ArrayList<Entry> parents) {
            new Thread(() -> {
                try {
                    ArrayList<Entry> entries = folderEntries(parents);
                    entries.removeIf(e -> !e.directory && !eligible(e, parents.isEmpty()));
                    Collections.sort(entries, Comparator
                        .comparing((Entry e) -> !e.directory)
                        .thenComparing(e -> e.name, String.CASE_INSENSITIVE_ORDER)
                        .thenComparing(e -> e.name));
                    // SAF providers must expose unambiguous logical names for copying.
                    HashSet<String> names = new HashSet<>();
                    for (Entry e : entries) {
                        if (!names.add(e.name))
                            throw new IOException("Повторяющееся имя " + e.name);
                    }
                    runOnUiThread(() -> show(parents, entries));
                } catch (IOException | RuntimeException e) {
                    fail("Не удалось прочитать папку геоданных: " + e.getMessage());
                }
            }, "foxy-geodata-list").start();
        }

        private void show(ArrayList<Entry> parents, ArrayList<Entry> entries) {
            if (isFinishing() || isDestroyed()) { fail("Диалог недоступен"); return; }
            try {
                final boolean up = !parents.isEmpty();
                final String folder = relativeFolder(parents);
                final String title = "Геоданные · 10-Tracks" + (up ? "/" + folder : "");
                final int inset = (int)(16 * getResources().getDisplayMetrics().density + 0.5f);
                final ArrayList<Entry> visibleEntries = new ArrayList<>();
                final ArrayList<PickedGeo> visibleFiles = new ArrayList<>();

                Runnable applyFilter = () -> {
                    visibleEntries.clear();
                    visibleFiles.clear();
                    String ext = GEO_EXTENSIONS[extensionFilter];
                    for (Entry entry : entries) {
                        if (entry.directory) {
                            visibleEntries.add(entry);
                        } else if (ext.isEmpty() || entry.name.toLowerCase(Locale.ROOT).endsWith("." + ext)) {
                            visibleEntries.add(entry);
                            visibleFiles.add(new PickedGeo(parents, entry));
                        }
                    }
                };
                applyFilter.run();

                // Keep native list and dialog buttons. The title area contains
                // the persistent filter, the current-folder selection command
                // and an explicit filtered vs. total selection count.
                AlertDialog.Builder builder = themedDialog();
                LinearLayout header = new LinearLayout(builder.getContext());
                header.setOrientation(LinearLayout.VERTICAL);
                header.setPadding(inset, inset, inset, inset / 4);
                TextView heading = new TextView(header.getContext());
                heading.setText(title);
                heading.setTextSize(18);
                heading.setTypeface(null, Typeface.BOLD);
                heading.setMaxLines(2);
                heading.setEllipsize(TextUtils.TruncateAt.END);
                header.addView(heading);

                LinearLayout tools = new LinearLayout(header.getContext());
                tools.setGravity(Gravity.CENTER_VERTICAL);
                tools.setOrientation(LinearLayout.HORIZONTAL);

                Spinner filter = new Spinner(header.getContext());
                String[] labels = new String[GEO_EXTENSIONS.length];
                labels[0] = "Все форматы";
                for (int i = 1; i < labels.length; i++)
                    labels[i] = GEO_EXTENSIONS[i].toUpperCase(Locale.ROOT);
                ArrayAdapter<String> formats = new ArrayAdapter<>(header.getContext(),
                    android.R.layout.simple_spinner_item, labels);
                formats.setDropDownViewResource(android.R.layout.simple_spinner_dropdown_item);
                filter.setAdapter(formats);
                filter.setSelection(extensionFilter, false);
                filter.setContentDescription("Фильтр по расширению");
                tools.addView(filter, new LinearLayout.LayoutParams(0,
                    ViewGroup.LayoutParams.WRAP_CONTENT, 1));

                Button all = new Button(header.getContext());
                all.setAllCaps(false);
                all.setText("Выбрать все");
                tools.addView(all, new LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT));
                header.addView(tools, new LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));

                TextView status = new TextView(header.getContext());
                status.setTextSize(13);
                status.setPadding(0, 0, 0, inset / 4);
                header.addView(status);

                BaseAdapter adapter = new BaseAdapter() {
                    @Override public int getCount() { return visibleEntries.size() + (up ? 1 : 0); }
                    @Override public Entry getItem(int position) {
                        return up && position == 0 ? null : visibleEntries.get(position - (up ? 1 : 0));
                    }
                    @Override public long getItemId(int position) { return position; }
                    @Override public View getView(int position, View recycled, ViewGroup container) {
                        Entry item = getItem(position);
                        if (item == null || item.directory) {
                            TextView row = new TextView(container.getContext());
                            row.setText(item == null ? "↑  На уровень выше" : "▸  " + item.name);
                            row.setTextSize(16);
                            row.setPadding(inset, inset, inset, inset);
                            row.setGravity(Gravity.CENTER_VERTICAL);
                            return row;
                        }
                        CheckedTextView row = (CheckedTextView)LayoutInflater.from(container.getContext()).inflate(
                            android.R.layout.simple_list_item_multiple_choice, container, false);
                        row.setText(item.name);
                        row.setChecked(selected.containsKey(new PickedGeo(parents, item).relative));
                        row.setClickable(false);
                        row.setFocusable(false);
                        return row;
                    }
                };
                AlertDialog dialog = builder
                    .setCustomTitle(header)
                    .setAdapter(adapter, null)
                    .setPositiveButton("Загрузить", (d, which) -> {
                        ArrayList<PickedGeo> files = new ArrayList<>(selected.values());
                        new Thread(() -> copy(files), "foxy-geodata").start();
                    })
                    .setNegativeButton("Отмена", (d, which) -> cancelled())
                    .setOnCancelListener(d -> cancelled())
                    .create();
                dialog.show();
                Runnable updateCount = () -> {
                    int here = 0;
                    for (PickedGeo picked : visibleFiles)
                        if (selected.containsKey(picked.relative)) here++;
                    status.setText("В списке: " + here + "/" + visibleFiles.size()
                        + " · всего выбрано: " + selected.size());
                    all.setEnabled(!visibleFiles.isEmpty());
                    all.setText(!visibleFiles.isEmpty() && here == visibleFiles.size()
                        ? "Снять выбор" : "Выбрать все");
                    dialog.getButton(AlertDialog.BUTTON_POSITIVE)
                        .setText("Загрузить (" + selected.size() + ")");
                    dialog.getButton(AlertDialog.BUTTON_POSITIVE).setEnabled(!selected.isEmpty());
                };
                updateCount.run();
                filter.setOnItemSelectedListener(new AdapterView.OnItemSelectedListener() {
                    @Override public void onItemSelected(AdapterView<?> parent, View view, int position, long id) {
                        if (!dialog.isShowing() || extensionFilter == position) return;
                        extensionFilter = position;
                        applyFilter.run();
                        adapter.notifyDataSetChanged();
                        dialog.getListView().setSelection(0);
                        updateCount.run();
                    }
                    @Override public void onNothingSelected(AdapterView<?> parent) {}
                });
                all.setOnClickListener(v -> {
                    int missing = 0;
                    for (PickedGeo picked : visibleFiles) {
                        if (!selected.containsKey(picked.relative)) {
                            if (picked.relative.getBytes(StandardCharsets.UTF_8).length > 3072) {
                                Toast.makeText(FoxyActivity.this, "Слишком длинный путь",
                                    Toast.LENGTH_SHORT).show();
                                return;
                            }
                            missing++;
                        }
                    }
                    if (missing == 0) {
                        for (PickedGeo picked : visibleFiles) selected.remove(picked.relative);
                    } else {
                        // An oversized bulk selection is rejected in full,
                        // rather than silently selecting just part of the list.
                        if (missing > MAX_GEO_FILES - selected.size()) {
                            Toast.makeText(FoxyActivity.this, "Не более 512 файлов за один раз. Уточните фильтр или выбор.",
                                Toast.LENGTH_LONG).show();
                            return;
                        }
                        for (PickedGeo picked : visibleFiles)
                            if (!selected.containsKey(picked.relative)) selected.put(picked.relative, picked);
                    }
                    adapter.notifyDataSetChanged();
                    updateCount.run();
                });
                dialog.getListView().setOnItemClickListener((p, view, position, id) -> {
                    Entry entry = (Entry)adapter.getItem(position);
                    if (entry == null || entry.directory) {
                        ArrayList<Entry> next = new ArrayList<>(parents);
                        if (entry == null) next.remove(next.size() - 1);
                        else {
                            if (next.size() >= MAX_GEO_DEPTH ||
                                (folder + "/" + entry.name).getBytes(StandardCharsets.UTF_8).length > 3072) {
                                Toast.makeText(FoxyActivity.this, "Слишком длинный путь",
                                    Toast.LENGTH_SHORT).show();
                                return;
                            }
                            next.add(entry);
                        }
                        dialog.dismiss();
                        browse(next);
                    } else {
                        PickedGeo chosen = new PickedGeo(parents, entry);
                        if (selected.containsKey(chosen.relative)) selected.remove(chosen.relative);
                        else if (selected.size() >= MAX_GEO_FILES)
                            Toast.makeText(FoxyActivity.this, "Не более 512 файлов за один раз",
                                Toast.LENGTH_SHORT).show();
                        else if (chosen.relative.getBytes(StandardCharsets.UTF_8).length > 3072)
                            Toast.makeText(FoxyActivity.this, "Слишком длинный путь",
                                Toast.LENGTH_SHORT).show();
                        else selected.put(chosen.relative, chosen);
                        adapter.notifyDataSetChanged();
                        updateCount.run();
                    }
                });
            } catch (RuntimeException e) { fail("Не удалось открыть список геоданных"); }
        }

        private void copy(ArrayList<PickedGeo> files) {
            File staging = null;
            try {
                if (files.isEmpty()) { cancelled(); return; }
                if (files.size() > MAX_GEO_FILES)
                    throw new IOException("Выберите не более 512 файлов за один раз");
                staging = mkdir(new File(mkdir(new File(getFilesDir(), "mobile-geodata-imports")),
                    "geo-" + UUID.randomUUID()));
                long[] bytes = {0};
                long mib = 1024L * 1024L;
                // Recheck the membership chain and preserve each relative path.
                // Cache validation only for identical parent paths AND IDs.
                files.sort(Comparator.comparing(f -> f.relative));
                ArrayList<Entry> previous = null, current = null;
                File dir = null;
                for (PickedGeo chosen : files) {
                    if (!eligible(chosen.file, chosen.parents.isEmpty()))
                        throw new IOException("Недопустимый файл " + chosen.relative);
                    if (previous == null || !sameParents(previous, chosen.parents)) {
                        current = folderEntries(chosen.parents);
                        dir = staging;
                        for (Entry parent : chosen.parents) dir = mkdir(new File(dir, parent.name));
                        previous = chosen.parents;
                    }
                    Entry file = requireMember(current, chosen.file);
                    copyFile(tree, file, dir, bytes, 64L * mib, 256L * mib, "Геоданные");
                }
                synchronized (FoxyActivity.this) {
                    if (!destroyed) {
                        reference = staging.getAbsolutePath();
                        progress = "";
                        state = GEODATA;
                        staging = null;
                    }
                }
            } catch (IOException | RuntimeException e) {
                fail("Не удалось прочитать геоданные: " + e.getMessage());
            } finally {
                if (staging != null) deleteTree(staging);
            }
        }

        private boolean sameParents(ArrayList<Entry> a, ArrayList<Entry> b) {
            if (a.size() != b.size()) return false;
            for (int i = 0; i < a.size(); i++) {
                if (!a.get(i).id.equals(b.get(i).id) || !a.get(i).name.equals(b.get(i).name))
                    return false;
            }
            return true;
        }
    }

    private static boolean geodataName(String name) {
        String lower = name.toLowerCase(Locale.ROOT);
        for (int i = 1; i < GEO_EXTENSIONS.length; i++)
            if (lower.endsWith("." + GEO_EXTENSIONS[i])) return true;
        return false;
    }

    /** Reopen only an IMG which is still directly inside the granted tree. */
    public void reopenImg(final String root, final String ref) {
        new Thread(() -> {
            try {
                Uri tree = workspace(root);
                Uri uri = Uri.parse(ref);
                for (Entry e : children(tree, DocumentsContract.getTreeDocumentId(tree))) {
                    if (!e.directory && e.name.toLowerCase(Locale.ROOT).endsWith(".img")
                        && DocumentsContract.buildDocumentUriUsingTree(tree, e.id).equals(uri)) {
                        openDocument(uri);
                        return;
                    }
                }
                fail("Настроенная карта IMG отсутствует в Foxyxplorer");
            } catch (IOException | RuntimeException e) {
                fail("Не удалось восстановить IMG: " + e.getMessage());
            }
        }, "foxy-document").start();
    }

    private void openDocument(Uri uri) {
        try {
            String name = documentName(uri);
            if (!name.toLowerCase(Locale.ROOT).endsWith(".img")) {
                fail("Выберите карту Garmin с расширением .img");
                return;
            }
            ParcelFileDescriptor file = getContentResolver().openFileDescriptor(uri, "r");
            if (file == null) { fail("Файл недоступен"); return; }
            synchronized (this) {
                if (!destroyed) {
                    ready = file;
                    label = name;
                    reference = uri.toString();
                    return;
                }
            }
            file.close();
        } catch (IOException | RuntimeException e) {
            fail("Не удалось прочитать IMG. При необходимости выберите его заново");
        }
    }

    private static final class Entry {
        final String id, name;
        final boolean directory;
        Entry(String id, String name, boolean directory) {
            this.id = id; this.name = name; this.directory = directory;
        }
    }

    private static boolean safeName(String name) {
        return name != null && !name.isEmpty() && !name.equals(".") && !name.equals("..")
            && name.indexOf('/') < 0 && name.indexOf('\\') < 0 && name.indexOf('\0') < 0;
    }

    private ArrayList<Entry> children(Uri tree, String parent) throws IOException {
        Uri location = DocumentsContract.buildChildDocumentsUriUsingTree(tree, parent);
        ArrayList<Entry> result = new ArrayList<>();
        try (Cursor c = getContentResolver().query(location,
                new String[]{Document.COLUMN_DOCUMENT_ID, Document.COLUMN_DISPLAY_NAME, Document.COLUMN_MIME_TYPE},
                null, null, null)) {
            if (c == null) throw new IOException("Папка недоступна");
            while (c.moveToNext()) {
                if (destroyed) throw new IOException("Импорт прерван");
                String name = c.getString(1);
                if (!safeName(name)) continue;
                result.add(new Entry(c.getString(0), name, Document.MIME_TYPE_DIR.equals(c.getString(2))));
                if (result.size() > 10000) throw new IOException("Слишком много файлов");
            }
        }
        return result;
    }

    private static File mkdir(File dir) throws IOException {
        if (!dir.isDirectory() && !dir.mkdirs()) throw new IOException("Не удалось создать " + dir.getName());
        return dir;
    }

    private void copyFile(Uri tree, Entry entry, File dir, long[] total) throws IOException {
        copyFile(tree, entry, dir, total, Long.MAX_VALUE, Long.MAX_VALUE, "Копирование комплекта");
    }

    private void copyFile(Uri tree, Entry entry, File dir, long[] total,
                          long maxFile, long maxTotal, String operation) throws IOException {
        // Only a new file in the private import directory is ever written.
        File dest = new File(dir, entry.name);
        if (!dest.createNewFile()) throw new IOException("Повторяющееся имя " + entry.name);
        Uri uri = DocumentsContract.buildDocumentUriUsingTree(tree, entry.id);
        try (InputStream in = getContentResolver().openInputStream(uri);
             FileOutputStream out = new FileOutputStream(dest)) {
            if (in == null) throw new IOException("Недоступен " + entry.name);
            byte[] buf = new byte[128 * 1024];
            long lastReport = -1, fileBytes = 0;
            int n;
            while ((n = in.read(buf)) != -1) {
                if (destroyed) throw new IOException("Импорт прерван");
                if (n > maxFile - fileBytes || n > maxTotal - total[0])
                    throw new IOException("Превышен допустимый размер импортируемых файлов");
                out.write(buf, 0, n);
                fileBytes += n;
                total[0] += n;
                long mib = total[0] / (1024 * 1024);
                if (mib != lastReport) {
                    lastReport = mib;
                    synchronized (this) { progress = operation + " · " + mib + " МиБ · " + entry.name; }
                }
            }
            out.getFD().sync();
        }
    }

    private static boolean useful(String name, boolean maps, boolean data) {
        String lower = name.toLowerCase(Locale.ROOT);
        return (maps && (lower.endsWith(".map") || lower.endsWith(".ozf2") || lower.endsWith(".ozf")))
            || (data && (lower.endsWith(".gpx") || (lower.endsWith(".wpt") && lower.contains("wiki"))));
    }

    private void copyLeaf(Uri tree, Entry folder, File parent, boolean maps, boolean data, long[] total) throws IOException {
        File dir = mkdir(new File(parent, folder.name));
        for (Entry file : children(tree, folder.id)) {
            if (!file.directory && useful(file.name, maps, data)) copyFile(tree, file, dir, total);
        }
    }

    private void copyKit(Uri tree, String id) {
        File staging = null;
        try {
            Uri rootUri = DocumentsContract.buildDocumentUriUsingTree(tree, id);
            String name = documentName(rootUri);
            staging = mkdir(new File(mkdir(new File(getFilesDir(), "mobile-kits")), "kit-" + UUID.randomUUID()));
            File root = mkdir(new File(staging, name));
            long[] bytes = {0};
            boolean pointsArchive = false;
            Entry tracks = null;
            for (Entry e : children(tree, id)) {
                if (!e.directory) {
                    if (e.name.equals("3-Points.zip")) {
                        copyFile(tree, e, root, bytes);
                        pointsArchive = true;
                    } else if (useful(e.name, true, true)) copyFile(tree, e, root, bytes);
                } else if (e.name.equals("Maps") || e.name.equals("Data")) {
                    copyLeaf(tree, e, root, e.name.equals("Maps"), e.name.equals("Data"), bytes);
                } else if (e.name.equals("10-Tracks")) {
                    // Preserve the mapless-kit marker; don't import user tracks.
                    mkdir(new File(root, e.name));
                    tracks = e;
                } else {
                    for (Entry child : children(tree, e.id)) {
                        if (child.directory && (child.name.equals("Maps") || child.name.equals("Data"))) {
                            copyLeaf(tree, child, mkdir(new File(root, e.name)),
                                    child.name.equals("Maps"), child.name.equals("Data"), bytes);
                        }
                    }
                }
            }
            if (pointsArchive) mkdir(new File(root, "10-Tracks"));
            // Some old mapless kits keep only the named grid in 10-Tracks.
            // Copy that reference GPX, never the ordinary work tracks.
            if (!pointsArchive && tracks != null) {
                for (Entry file : children(tree, tracks.id)) {
                    String lower = file.name.toLowerCase(Locale.ROOT);
                    if (!file.directory && lower.matches(".*_[0-9]+(m|km)\\.gpx")) {
                        copyFile(tree, file, new File(root, "10-Tracks"), bytes);
                    }
                }
            }
            synchronized (this) {
                if (!destroyed) {
                    label = name;
                    reference = root.getAbsolutePath();
                    sourceReference = rootUri.toString();
                    state = KIT;
                    progress = "";
                    staging = null; // Rust owns the candidate directory now.
                }
            }
        } catch (IOException | RuntimeException e) {
            fail("Не удалось скопировать комплект: " + e.getMessage());
        } finally {
            if (staging != null) deleteTree(staging);
        }
    }

    private static void deleteTree(File dir) {
        File[] entries = dir.listFiles();
        if (entries != null) for (File child : entries) deleteTree(child);
        dir.delete();
    }

    private synchronized void fail(String reason) {
        state = FAILED;
        label = reason;
        progress = "";
    }

    public synchronized String imgLabel() { return label; }
    public synchronized String documentReference() { return reference; }
    public synchronized String kitReference() { return sourceReference; }
    public synchronized String importProgress() { return progress; }

    public synchronized int takeImgFd() {
        if (ready != null) {
            int fd = ready.detachFd();
            ready = null;
            return fd;
        }
        int result = state;
        state = PENDING;
        return result;
    }

    @Override protected void onDestroy() {
        logLifecycle("destroy");
        synchronized (this) {
            destroyed = true;
            downloadCredentials = "";
            if (ready != null) {
                try { ready.close(); } catch (IOException ignored) {}
                ready = null;
            }
        }
        finishSync();
        super.onDestroy();
    }
}
