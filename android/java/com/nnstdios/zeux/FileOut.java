package com.nnstdios.zeux;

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

/**
 * Hands one of Zeux's files to the app the user opens it with. Not exported: an app reads only
 * the file it was given, and only fetched media and saved files can be given at all.
 */
public class FileOut extends ContentProvider {
    static final String AUTHORITY = "com.nnstdios.zeux.files";

    static Uri uri(File f) {
        return new Uri.Builder().scheme("content").authority(AUTHORITY).path(f.getPath()).build();
    }

    private File file(Uri u) throws FileNotFoundException {
        Context c = getContext();
        try {
            File f = new File(u.getPath()).getCanonicalFile();
            // (never the accounts or their keys, which are beside these)
            String[] ok = { c.getCacheDir().getCanonicalPath(), new File(c.getFilesDir(), "zeux/cache").getCanonicalPath(),
                    "/storage/emulated" };
            for (String d : ok) {
                if (f.getPath().startsWith(d + "/")) {
                    return f;
                }
            }
        } catch (IOException e) {
            // (below)
        }
        throw new FileNotFoundException();
    }

    @Override
    public ParcelFileDescriptor openFile(Uri u, String mode) throws FileNotFoundException {
        return ParcelFileDescriptor.open(file(u), ParcelFileDescriptor.MODE_READ_ONLY);
    }

    @Override
    public Cursor query(Uri u, String[] columns, String s, String[] args, String order) {
        String[] cols = columns != null ? columns : new String[] { OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE };
        MatrixCursor out = new MatrixCursor(cols, 1);
        try {
            File f = file(u);
            Object[] row = new Object[cols.length];
            for (int i = 0; i < cols.length; i++) {
                row[i] = OpenableColumns.DISPLAY_NAME.equals(cols[i]) ? f.getName()
                        : OpenableColumns.SIZE.equals(cols[i]) ? (Object) f.length() : null;
            }
            out.addRow(row);
        } catch (FileNotFoundException e) {
            // (none)
        }
        return out;
    }

    @Override
    public String getType(Uri u) {
        return ZeuxActivity.mime(u.getPath());
    }

    @Override
    public boolean onCreate() {
        return true;
    }

    @Override
    public Uri insert(Uri u, ContentValues v) {
        return null;
    }

    @Override
    public int delete(Uri u, String s, String[] a) {
        return 0;
    }

    @Override
    public int update(Uri u, ContentValues v, String s, String[] a) {
        return 0;
    }
}
