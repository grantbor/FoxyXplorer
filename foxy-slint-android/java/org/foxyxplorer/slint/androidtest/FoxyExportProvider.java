package org.foxyxplorer.slint.androidtest;

import android.content.ContentProvider;
import android.content.ContentValues;
import android.content.Context;
import android.database.Cursor;
import android.database.MatrixCursor;
import android.net.Uri;
import android.os.ParcelFileDescriptor;
import android.provider.OpenableColumns;

import java.io.File;
import java.io.FileNotFoundException;
import java.io.IOException;
import java.util.List;
import java.util.Locale;

/** Read-only, URI-granted access to individually generated export copies.
 * This intentionally exposes no session, map, credential or source directory. */
public final class FoxyExportProvider extends ContentProvider {
    static final String DIRECTORY = "mobile-exports";

    private static File checkedFile(Context context, String folder, String name) throws IOException {
        if (folder == null || !folder.startsWith("export-") || !component(folder) || !component(name))
            throw new IOException("Некорректный экспорт");
        File root = new File(context.getFilesDir(), DIRECTORY).getCanonicalFile();
        File dir = new File(root, folder).getCanonicalFile();
        File file = new File(dir, name).getCanonicalFile();
        if (!root.equals(dir.getParentFile()) || !folder.equals(dir.getName()) ||
                !dir.equals(file.getParentFile()) || !name.equals(file.getName()) || !file.isFile())
            throw new IOException("Экспорт недоступен");
        return file;
    }

    private static boolean component(String text) {
        return text != null && !text.isEmpty() && !text.equals(".") && !text.equals("..")
            && text.indexOf('/') < 0 && text.indexOf('\\') < 0 && text.indexOf('\0') < 0;
    }

    static Uri uriForFile(Context context, File input) throws IOException {
        File file = input.getCanonicalFile();
        File parent = file.getParentFile();
        if (parent == null || !checkedFile(context, parent.getName(), file.getName()).equals(file))
            throw new IOException("Некорректное расположение экспорта");
        return new Uri.Builder().scheme("content")
            .authority(context.getPackageName() + ".exports")
            .appendPath(parent.getName()).appendPath(file.getName()).build();
    }

    static String mime(String name) {
        String lower = name.toLowerCase(Locale.ROOT);
        if (lower.endsWith(".gpx")) return "application/gpx+xml";
        if (lower.endsWith(".kml")) return "application/vnd.google-earth.kml+xml";
        return "application/octet-stream";
    }

    private File resolve(Uri uri) throws FileNotFoundException {
        List<String> parts = uri.getPathSegments();
        if (!"content".equals(uri.getScheme()) || !(getContext().getPackageName() + ".exports").equals(uri.getAuthority())
                || parts.size() != 2) throw new FileNotFoundException("Invalid export URI");
        try { return checkedFile(getContext(), parts.get(0), parts.get(1)); }
        catch (IOException e) { throw new FileNotFoundException(e.getMessage()); }
    }

    @Override public boolean onCreate() { return true; }

    @Override public String getType(Uri uri) {
        try { return mime(resolve(uri).getName()); }
        catch (FileNotFoundException e) { return null; }
    }

    @Override public Cursor query(Uri uri, String[] projection, String selection,
            String[] selectionArgs, String sortOrder) {
        if (projection == null) projection = new String[]{OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE};
        MatrixCursor cursor = new MatrixCursor(projection, 1);
        try {
            File f = resolve(uri);
            Object[] row = new Object[projection.length];
            for (int i = 0; i < projection.length; ++i) {
                if (OpenableColumns.DISPLAY_NAME.equals(projection[i])) row[i] = f.getName();
                else if (OpenableColumns.SIZE.equals(projection[i])) row[i] = f.length();
            }
            cursor.addRow(row);
            return cursor;
        } catch (FileNotFoundException e) { return cursor; }
    }

    @Override public ParcelFileDescriptor openFile(Uri uri, String mode) throws FileNotFoundException {
        if (!"r".equals(mode)) throw new FileNotFoundException("Read-only export");
        return ParcelFileDescriptor.open(resolve(uri), ParcelFileDescriptor.MODE_READ_ONLY);
    }

    @Override public Uri insert(Uri uri, ContentValues values) { throw new UnsupportedOperationException(); }
    @Override public int update(Uri uri, ContentValues values, String selection, String[] args) {
        throw new UnsupportedOperationException();
    }
    @Override public int delete(Uri uri, String selection, String[] args) { throw new UnsupportedOperationException(); }
}
