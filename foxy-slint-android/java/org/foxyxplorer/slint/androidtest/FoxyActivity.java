package org.foxyxplorer.slint.androidtest;

import android.app.NativeActivity;
import android.app.AlertDialog;
import android.content.UriPermission;
import android.os.Build;
import android.content.Intent;
import android.database.Cursor;
import android.net.Uri;
import android.os.ParcelFileDescriptor;
import android.provider.DocumentsContract;
import android.provider.DocumentsContract.Document;
import android.graphics.Typeface;
import android.text.TextUtils;
import android.view.Gravity;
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
    private static final int PICK_ROOT = 53;
    private static final int PENDING = -1, CANCELLED = -2, FAILED = -3, KIT = -4, ROOT = -5, GEODATA = -6, SESSION_SAVED = -7, CLEAR_SESSION = -8;
    private static final int ACCESS = Intent.FLAG_GRANT_READ_URI_PERMISSION
        | Intent.FLAG_GRANT_WRITE_URI_PERMISSION;
    private static final String WORKSPACE = "Foxyxplorer";
    private ParcelFileDescriptor ready;
    private int state = PENDING;
    private String label = "", reference = "", sourceReference = "", progress = "";
    private volatile boolean destroyed;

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
                    : !e.directory);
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
                        new AlertDialog.Builder(FoxyActivity.this)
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

    private static final String SESSION_SUFFIX = ".foxy-mobile";
    private static final long SESSION_MAX_BYTES = 512L * 1024L * 1024L;

    private static boolean sessionFile(Entry entry) {
        return !entry.directory && entry.name.length() > SESSION_SUFFIX.length()
            && entry.name.toLowerCase(Locale.ROOT).endsWith(SESSION_SUFFIX);
    }

    private static String sessionDisplayName(String name) {
        return name.toLowerCase(Locale.ROOT).endsWith(SESSION_SUFFIX)
            ? name.substring(0, name.length() - SESSION_SUFFIX.length()) : name;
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
                for (int i = 0; i < names.length; i++) names[i] = sessionDisplayName(entries.get(i).name);
                runOnUiThread(() -> {
                    if (isFinishing() || isDestroyed()) { fail("Диалог недоступен"); return; }
                    try {
                        new AlertDialog.Builder(FoxyActivity.this)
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

    public void confirmClearSession() {
        runOnUiThread(() -> {
            if (isFinishing() || isDestroyed()) { fail("Диалог недоступен"); return; }
            try {
                new AlertDialog.Builder(FoxyActivity.this)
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
                EditText name = new EditText(FoxyActivity.this);
                name.setSingleLine(true);
                name.setHint("Имя сессии");
                name.setText(sessionDisplayName(suggested));
                name.selectAll();
                LinearLayout content = new LinearLayout(FoxyActivity.this);
                int inset = (int)(20 * getResources().getDisplayMetrics().density + 0.5f);
                content.setPadding(inset, 0, inset, 0);
                content.addView(name, new LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));
                AlertDialog dialog = new AlertDialog.Builder(FoxyActivity.this)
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
                    new AlertDialog.Builder(FoxyActivity.this)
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
                // Keep a recognizable, openable .foxy-mobile backup if the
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
                LinearLayout header = new LinearLayout(FoxyActivity.this);
                header.setOrientation(LinearLayout.VERTICAL);
                header.setPadding(inset, inset, inset, inset / 4);
                TextView heading = new TextView(FoxyActivity.this);
                heading.setText(title);
                heading.setTextSize(18);
                heading.setTypeface(null, Typeface.BOLD);
                heading.setMaxLines(2);
                heading.setEllipsize(TextUtils.TruncateAt.END);
                header.addView(heading);

                LinearLayout tools = new LinearLayout(FoxyActivity.this);
                tools.setGravity(Gravity.CENTER_VERTICAL);
                tools.setOrientation(LinearLayout.HORIZONTAL);

                Spinner filter = new Spinner(FoxyActivity.this);
                String[] labels = new String[GEO_EXTENSIONS.length];
                labels[0] = "Все форматы";
                for (int i = 1; i < labels.length; i++)
                    labels[i] = GEO_EXTENSIONS[i].toUpperCase(Locale.ROOT);
                ArrayAdapter<String> formats = new ArrayAdapter<>(FoxyActivity.this,
                    android.R.layout.simple_spinner_item, labels);
                formats.setDropDownViewResource(android.R.layout.simple_spinner_dropdown_item);
                filter.setAdapter(formats);
                filter.setSelection(extensionFilter, false);
                filter.setContentDescription("Фильтр по расширению");
                tools.addView(filter, new LinearLayout.LayoutParams(0,
                    ViewGroup.LayoutParams.WRAP_CONTENT, 1));

                Button all = new Button(FoxyActivity.this);
                all.setAllCaps(false);
                all.setText("Выбрать все");
                tools.addView(all, new LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT));
                header.addView(tools, new LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT));

                TextView status = new TextView(FoxyActivity.this);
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
                            TextView row = new TextView(FoxyActivity.this);
                            row.setText(item == null ? "↑  На уровень выше" : "▸  " + item.name);
                            row.setTextSize(16);
                            row.setPadding(inset, inset, inset, inset);
                            row.setGravity(Gravity.CENTER_VERTICAL);
                            return row;
                        }
                        CheckedTextView row = (CheckedTextView)getLayoutInflater().inflate(
                            android.R.layout.simple_list_item_multiple_choice, container, false);
                        row.setText(item.name);
                        row.setChecked(selected.containsKey(new PickedGeo(parents, item).relative));
                        row.setClickable(false);
                        row.setFocusable(false);
                        return row;
                    }
                };
                AlertDialog dialog = new AlertDialog.Builder(FoxyActivity.this)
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
