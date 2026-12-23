package com.longbridge.nsh;

import android.content.ContentProvider;
import android.content.ContentValues;
import android.content.Context;
import android.content.pm.PackageManager;
import android.content.pm.ProviderInfo;
import android.database.Cursor;
import android.database.MatrixCursor;
import android.net.Uri;
import android.os.Build;
import android.os.ParcelFileDescriptor;
import android.provider.OpenableColumns;
import java.io.File;
import java.io.FileNotFoundException;

/**
 * Narrow, read-only {@link ContentProvider} dedicated exclusively to handing
 * digest-verified staged APKs ({@code <cacheDir>/nsh-updater-apks/update-<sha256>.apk})
 * to Android's package installer.
 *
 * <p>The manifest registers this provider only for direct-APK builds that
 * configure whole-app updates (never for Play Store App Bundles, development
 * hosts, or embedded AARs). Its presence in the installed manifest, verified
 * against both class name and authority, gates direct-APK self-updates so a
 * merged {@code REQUEST_INSTALL_PACKAGES} permission from a dependency cannot
 * turn a Play Store build into a direct-APK installer.
 */
public final class UpdateApkProvider extends ContentProvider {
    static String authority(Context context) {
        return context == null ? null : UpdateApkRules.authority(context.getPackageName());
    }

    static File stagingDir(Context context) {
        return context == null ? null : UpdateApkRules.stagingRoot(context.getCacheDir());
    }

    /**
     * Whether this app's manifest registers {@link UpdateApkProvider} at
     * {@code <package>.nsh-updater} as non-exported with URI permission grants.
     */
    static boolean isRegistered(Context context) {
        if (context == null) return false;
        String pkg = context.getPackageName();
        String auth = UpdateApkRules.authority(pkg);
        if (auth == null) return false;
        ProviderInfo info = resolveProvider(context, auth);
        if (info == null) return false;
        return UpdateApkRules.isValidProvider(
                pkg,
                info.packageName,
                info.name,
                info.exported,
                info.grantUriPermissions,
                UpdateApkProvider.class.getName());
    }

    /**
     * Builds the narrow {@code content://<package>.nsh-updater/<name>} URI for
     * a verified staged APK, or {@code null} when the provider is not
     * registered or {@code file} is outside the private staging directory.
     */
    static Uri uriForFile(Context context, File file) {
        if (!isRegistered(context)) return null;
        File staged = UpdateApkRules.resolveStagedFile(context.getCacheDir(), file);
        if (staged == null) return null;
        return new Uri.Builder()
                .scheme("content")
                .authority(authority(context))
                .appendPath(staged.getName())
                .build();
    }

    private static ProviderInfo resolveProvider(Context context, String authority) {
        PackageManager pm = context.getPackageManager();
        if (Build.VERSION.SDK_INT >= 33) {
            return pm.resolveContentProvider(authority, PackageManager.ComponentInfoFlags.of(0));
        }
        @SuppressWarnings("deprecation")
        ProviderInfo legacy = pm.resolveContentProvider(authority, 0);
        return legacy;
    }

    private File fileFor(Uri uri) {
        Context context = getContext();
        if (context == null || uri == null || !"content".equals(uri.getScheme())) return null;
        String name = UpdateApkRules.extractFileName(
                authority(context), uri.getAuthority(), uri.getPath());
        if (name == null) return null;
        return UpdateApkRules.resolveStagedFile(context.getCacheDir(), name);
    }

    @Override
    public boolean onCreate() {
        return true;
    }

    @Override
    public Cursor query(Uri uri, String[] projection, String selection,
            String[] selectionArgs, String sortOrder) {
        File file = fileFor(uri);
        if (file == null) {
            throw new SecurityException("not a staged update APK: " + uri);
        }
        String[] columns = projection != null ? projection : new String[] {
                OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE,
        };
        MatrixCursor cursor = new MatrixCursor(columns);
        Object[] row = new Object[columns.length];
        for (int i = 0; i < columns.length; i++) {
            if (OpenableColumns.DISPLAY_NAME.equals(columns[i])) {
                row[i] = file.getName();
            } else if (OpenableColumns.SIZE.equals(columns[i])) {
                row[i] = file.length();
            }
        }
        cursor.addRow(row);
        return cursor;
    }

    @Override
    public String getType(Uri uri) {
        return fileFor(uri) == null ? null : UpdateApkRules.APK_MIME;
    }

    @Override
    public ParcelFileDescriptor openFile(Uri uri, String mode)
            throws FileNotFoundException {
        if (!"r".equals(mode)) {
            throw new SecurityException("UpdateApkProvider only supports read-only access");
        }
        File file = fileFor(uri);
        if (file == null) {
            throw new FileNotFoundException(uri == null ? "null" : uri.toString());
        }
        return ParcelFileDescriptor.open(file, ParcelFileDescriptor.MODE_READ_ONLY);
    }

    @Override
    public Uri insert(Uri uri, ContentValues values) {
        throw new UnsupportedOperationException();
    }

    @Override
    public int delete(Uri uri, String selection, String[] selectionArgs) {
        throw new UnsupportedOperationException();
    }

    @Override
    public int update(Uri uri, ContentValues values, String selection,
            String[] selectionArgs) {
        throw new UnsupportedOperationException();
    }
}
