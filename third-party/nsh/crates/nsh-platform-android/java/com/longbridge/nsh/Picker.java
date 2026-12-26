package com.longbridge.nsh;

import android.app.Activity;
import android.content.ClipData;
import android.content.ContentResolver;
import android.content.Context;
import android.content.Intent;
import android.database.Cursor;
import android.graphics.Bitmap;
import android.graphics.BitmapFactory;
import android.graphics.Matrix;
import android.media.ExifInterface;
import android.net.Uri;
import android.os.Build;
import android.os.Bundle;
import android.os.ext.SdkExtensions;
import android.provider.MediaStore;
import android.provider.OpenableColumns;
import android.util.Log;
import java.io.ByteArrayInputStream;
import java.io.ByteArrayOutputStream;
import java.io.InputStream;
import java.util.ArrayList;
import java.util.List;

/**
 * {@code Picker.pickImages}: the system's Photo Picker ({@code
 * MediaStore.ACTION_PICK_IMAGES}, API 33+ or 30+ with the SDK extension), else
 * a document picker for images ({@code ACTION_GET_CONTENT}). It needs no
 * permission: the system hands over only what the user picks. The result
 * comes back to a headless fragment the picker adds to the view's activity,
 * so the embedding app forwards nothing. The picked images are read on a
 * thread of their own and go to the engine at once ({@link Native#picked}),
 * which prepares them (scaled down, HEIC as JPEG; {@code
 * nsh_core::picker::prepare_image}) with what this class decodes and encodes
 * ({@link #probe}, {@link #encode}).
 *
 * <p>{@code Picker.pickFiles}: the system's document picker ({@code
 * ACTION_OPEN_DOCUMENT}), which needs no permission either. The files go to
 * the engine opened ({@link Opened}), and it reads their bytes as they are
 * into native memory, never into the Java heap; one larger than the request
 * reads is not read: it answers with its name and size only.
 */
final class Picker {
    private static final String TAG = "nsh";
    private static final String FRAGMENT = "com.longbridge.nsh.Picker";

    /** What a pick asks ({@code nsh_core::picker::PickRequest}). */
    static final class Request {
        int id;
        int limit;
        /** 0: no limit. */
        int maxDimension;
        /** Negative: none given. */
        float quality;
        boolean current;
        /** A pick of files of any type ({@code nsh_core::picker::FilePickRequest}). */
        boolean files;
        /** Path requests copy to cache instead of returning bytes. */
        Mounter paths;
        boolean folders;
        /** The extensions a pick of files offers; none: any file. */
        String[] extensions = new String[0];
        /** The largest file a pick of files reads; a larger one answers with its name and size only. */
        int maxBytes;
        /** The view's engine, when the pick ends. */
        NshView view;
    }

    private Picker() {}

    /** Shows the picker for {@code request}; one that cannot be shown answers with nothing. */
    @SuppressWarnings("deprecation")
    static void show(Context context, Request request) {
        Activity activity = SystemUi.activity(context);
        if (activity == null || activity.isFinishing()) {
            Log.w(TAG, "the photo picker needs an activity");
            answerNothing(request, "the document picker needs an activity");
            return;
        }
        Intent intent;
        if (request.files) {
            intent = documents(request);
        } else if (Build.VERSION.SDK_INT >= 33 || (Build.VERSION.SDK_INT >= 30
                && SdkExtensions.getExtensionVersion(Build.VERSION_CODES.R) >= 2)) {
            // The system's Photo Picker: checked here, where lint sees the guard.
            intent = new Intent(MediaStore.ACTION_PICK_IMAGES);
            intent.setType("image/*");
            if (request.limit > 1) {
                int max = Math.min(request.limit, MediaStore.getPickImagesMaxLimit());
                if (max > 1) intent.putExtra(MediaStore.EXTRA_PICK_IMAGES_MAX, max);
            }
        } else {
            intent = new Intent(Intent.ACTION_GET_CONTENT);
            intent.setType("image/*");
            intent.addCategory(Intent.CATEGORY_OPENABLE);
            intent.putExtra(Intent.EXTRA_ALLOW_MULTIPLE, request.limit > 1);
        }
        android.app.FragmentManager manager = activity.getFragmentManager();
        // After the activity saved its state (the app went to the background) no fragment may be added, and Android
        // would not show the picker anyway: adding one would throw on the UI thread.
        Results results = manager.isStateSaved() ? null : (Results) manager.findFragmentByTag(FRAGMENT);
        if (results == null && !manager.isStateSaved()) {
            results = new Results();
            try {
                manager.beginTransaction().add(results, FRAGMENT).commitNow();
            } catch (IllegalStateException e) {
                Log.w(TAG, "cannot add the picker's fragment", e);
                results = null;
            }
        }
        if (results == null) {
            Log.w(TAG, "the picker cannot be shown while the app is in the background");
            answerNothing(request, "the app is in the background");
            return;
        }
        results.start(intent, request);
    }

    /**
     * The document picker for a pick of files. The system filters by media
     * type: an extension it knows no type of makes the picker offer any file
     * rather than hide the ones asked for.
     */
    private static Intent documents(Request request) {
        if (request.folders) return new Intent(Intent.ACTION_OPEN_DOCUMENT_TREE);
        Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT);
        intent.addCategory(Intent.CATEGORY_OPENABLE);
        intent.setType("*/*");
        intent.putExtra(Intent.EXTRA_ALLOW_MULTIPLE, request.limit > 1);
        List<String> types = new ArrayList<>();
        for (String extension : request.extensions) {
            String type = android.webkit.MimeTypeMap.getSingleton().getMimeTypeFromExtension(extension);
            if (type == null) return intent;
            if (!types.contains(type)) types.add(type);
        }
        if (!types.isEmpty()) intent.putExtra(Intent.EXTRA_MIME_TYPES, types.toArray(new String[0]));
        return intent;
    }

    /**
     * Starts the pickers and hears their results: headless, kept across the
     * activity's configuration changes.
     */
    @SuppressWarnings("deprecation")
    public static final class Results extends android.app.Fragment {
        private final android.util.SparseArray<Request> pending = new android.util.SparseArray<>();
        private int next = 0x4e00;

        @Override
        public void onCreate(Bundle state) {
            super.onCreate(state);
            setRetainInstance(true);
        }

        void start(Intent intent, Request request) {
            int code = next++;
            if (next > 0x4eff) next = 0x4e00;
            pending.put(code, request);
            try {
                startActivityForResult(intent, code);
            } catch (RuntimeException e) {
                Log.w(TAG, "cannot show the photo picker", e);
                pending.remove(code);
                answerNothing(request, "cannot show the document picker");
            }
        }

        @Override
        public void onActivityResult(int code, int result, Intent data) {
            Request request = pending.get(code);
            if (request == null) {
                super.onActivityResult(code, result, data);
                return;
            }
            pending.remove(code);
            List<Uri> uris = new ArrayList<>();
            if (result == Activity.RESULT_OK && data != null) {
                ClipData clip = data.getClipData();
                if (clip != null) {
                    for (int i = 0; i < clip.getItemCount(); i++) uris.add(clip.getItemAt(i).getUri());
                } else if (data.getData() != null) {
                    uris.add(data.getData());
                }
            }
            if (uris.size() > request.limit) uris = uris.subList(0, request.limit);
            ContentResolver resolver = getActivity().getContentResolver();
            List<Uri> picked = uris;
            Log.i(TAG, "picked " + uris.size() + (request.files ? " file(s)" : " image(s)"));
            java.io.File cache = getActivity().getCacheDir();
            // The thread hands the files to the engine with a handle of its own, taken here on the UI thread: the
            // view may be destroyed while it reads them.
            long handle = request.paths != null ? 0 : Native.retain(request.view.handle);
            new Thread(() -> {
                try {
                    if (request.paths != null) copyPaths(resolver, picked, request, cache);
                    else if (request.files) answerFiles(request, handle, open(resolver, picked));
                    else answer(request, handle, read(resolver, picked));
                } finally {
                    if (handle != 0) Native.release(handle);
                }
            }, "nsh-picker").start();
        }
    }

    /** Answers {@code request} with nothing: the picker was not shown ({@code why}). */
    private static void answerNothing(Request request, String why) {
        if (request.paths != null) answerPaths(request, new ArrayList<>(), why);
        else if (request.files) answerFiles(request, request.view.handle, new ArrayList<>());
        else answer(request, request.view.handle, new ArrayList<>());
    }

    private static void answerPaths(Request request, List<String> paths, String error) {
        String[] keys = new String[paths.size() + 2];
        Object[] values = new Object[keys.length];
        keys[0] = "id";
        values[0] = (double) request.id;
        keys[1] = "error";
        values[1] = error;
        for (int i = 0; i < paths.size(); i++) {
            keys[i + 2] = "path";
            values[i + 2] = paths.get(i);
        }
        request.view.post(() -> request.paths.eventMap(1, Native.FILE_REQUEST, keys, values));
    }

    /** Streams provider data into unique app-owned copies, with bounded memory and no size cap. */
    private static void copyPaths(ContentResolver resolver, List<Uri> uris, Request request, java.io.File cache) {
        List<String> paths = new ArrayList<>();
        java.io.File directory = null;
        try {
            if (!uris.isEmpty()) {
                directory = new java.io.File(cache, "nsh-picked-" + java.util.UUID.randomUUID());
                if (!directory.mkdir()) throw new java.io.IOException("cannot create picker cache");
                for (int i = 0; i < uris.size(); i++) {
                    // Separate roots preserve identical names from different providers.
                    java.io.File root = new java.io.File(directory, Integer.toString(i));
                    if (!root.mkdir()) throw new java.io.IOException("cannot create picker cache");
                    Uri uri = uris.get(i);
                    if (request.folders) {
                        uri = android.provider.DocumentsContract.buildDocumentUriUsingTree(uri,
                                android.provider.DocumentsContract.getTreeDocumentId(uri));
                    }
                    paths.add(copyDocument(resolver, uri, root, request.folders).getAbsolutePath());
                }
            }
            answerPaths(request, paths, null);
        } catch (Exception e) {
            if (directory != null) deleteCopy(directory);
            Log.w(TAG, "cannot copy picked paths", e);
            answerPaths(request, new ArrayList<>(), "cannot copy picked paths: " + e.getMessage());
        }
    }

    private static java.io.File copyDocument(ContentResolver resolver, Uri uri, java.io.File parent,
            boolean tree) throws Exception {
        String name = displayName(resolver, uri);
        // Provider names are untrusted path components.
        if (name.isEmpty() || name.equals(".") || name.equals("..") || name.indexOf('/') >= 0
                || name.indexOf('\\') >= 0) throw new java.io.IOException("invalid document name");
        java.io.File file = new java.io.File(parent, name);
        if (tree && android.provider.DocumentsContract.Document.MIME_TYPE_DIR.equals(resolver.getType(uri))) {
            if (!file.mkdir()) throw new java.io.IOException("cannot create picked folder");
            Uri children = android.provider.DocumentsContract.buildChildDocumentsUriUsingTree(uri,
                    android.provider.DocumentsContract.getDocumentId(uri));
            try (Cursor cursor = resolver.query(children,
                    new String[] {android.provider.DocumentsContract.Document.COLUMN_DOCUMENT_ID}, null, null, null)) {
                if (cursor == null) throw new java.io.IOException("cannot read picked folder");
                while (cursor.moveToNext()) {
                    copyDocument(resolver, android.provider.DocumentsContract.buildDocumentUriUsingTree(uri,
                            cursor.getString(0)), file, true);
                }
            }
        } else {
            try (InputStream in = resolver.openInputStream(uri)) {
                PickedPaths.copy(in, file);
            }
        }
        return file;
    }

    private static void deleteCopy(java.io.File file) {
        java.io.File[] children = file.listFiles();
        if (children != null) for (java.io.File child : children) deleteCopy(child);
        if (!file.delete()) Log.w(TAG, "cannot remove failed picker copy: " + file);
    }

    /** One picked image, read as it is. */
    static final class Picked {
        String name;
        String type;
        byte[] bytes;
    }

    private static List<Picked> read(ContentResolver resolver, List<Uri> uris) {
        List<Picked> files = new ArrayList<>();
        for (Uri uri : uris) {
            try {
                Picked file = readImage(resolver, uri);
                if (file != null) files.add(file);
            } catch (Exception | OutOfMemoryError e) {
                Log.w(TAG, "cannot read a picked image", e);
            }
        }
        return files;
    }

    /**
     * Hands the picked {@code files} to the engine through {@code handle}: the view's on the UI thread, else one the
     * calling thread owns ({@link Native#retain}); 0: the view is gone.
     */
    private static void answer(Request request, long handle, List<Picked> files) {
        int n = files.size();
        String[] names = new String[n];
        String[] types = new String[n];
        byte[][] data = new byte[n][];
        for (int i = 0; i < n; i++) {
            Picked f = files.get(i);
            names[i] = f.name;
            types[i] = f.type;
            data[i] = f.bytes;
        }
        if (handle != 0) {
            Native.picked(handle, request.id, names, types, data, request.maxDimension, request.quality,
                    request.current);
        }
    }

    /**
     * A picked or pasted file, opened for the engine ({@link Native#pickedFiles}, {@link Native#paste}), which reads
     * its bytes from the descriptor straight into native memory: the Java heap (often ~192 MB) never holds them, so a
     * file as large as a pick reads (512 MiB) is read whole. Closed once the engine has read it.
     */
    static final class Opened implements java.io.Closeable {
        final String name;
        /** Its type as its provider says, lowercase; empty: none. */
        final String type;
        final android.content.res.AssetFileDescriptor source;

        private Opened(String name, String type, android.content.res.AssetFileDescriptor source) {
            this.name = name;
            this.type = type;
            this.source = source;
        }

        @Override
        public void close() {
            try {
                source.close();
            } catch (java.io.IOException e) {
                Log.w(TAG, "cannot close a picked file", e);
            }
        }

        static void closeAll(List<Opened> files) {
            for (Opened file : files) file.close();
        }
    }

    /**
     * {@code files} as the engine takes them: their names and types, and each one's descriptor, the offset its bytes
     * start at and their length (-1: unknown, to the end), which the engine reads while the files stay open.
     */
    static final class Handles {
        final String[] names;
        final String[] types;
        final int[] fds;
        final long[] offsets;
        final long[] lengths;

        Handles(List<Opened> files) {
            int n = files.size();
            names = new String[n];
            types = new String[n];
            fds = new int[n];
            offsets = new long[n];
            lengths = new long[n];
            for (int i = 0; i < n; i++) {
                Opened file = files.get(i);
                names[i] = file.name;
                types[i] = file.type;
                fds[i] = file.source.getParcelFileDescriptor().getFd();
                offsets[i] = file.source.getStartOffset();
                lengths[i] = file.source.getLength();
            }
        }
    }

    /** The file at {@code uri} opened for the engine to read ({@link Opened}). */
    static Opened open(ContentResolver resolver, Uri uri) throws Exception {
        String name = displayName(resolver, uri);
        String type = resolver.getType(uri);
        android.content.res.AssetFileDescriptor source = resolver.openAssetFileDescriptor(uri, "r");
        if (source == null) throw new java.io.FileNotFoundException("no file for " + uri);
        return new Opened(name, type != null ? type.toLowerCase(java.util.Locale.ROOT) : "", source);
    }

    /** The picked files at {@code uris}, opened; one that cannot be opened is logged and left out. */
    private static List<Opened> open(ContentResolver resolver, List<Uri> uris) {
        List<Opened> files = new ArrayList<>();
        for (Uri uri : uris) {
            try {
                files.add(open(resolver, uri));
            } catch (Exception e) {
                Log.w(TAG, "cannot open a picked file", e);
            }
        }
        return files;
    }

    /**
     * Hands the picked {@code files} to the engine through {@code handle} (as {@link #answer}), which reads them as
     * {@code request} says, then closes them.
     */
    private static void answerFiles(Request request, long handle, List<Opened> files) {
        try {
            if (handle != 0) {
                Handles h = new Handles(files);
                Native.pickedFiles(handle, request.id, h.names, h.types, h.fds, h.offsets, h.lengths,
                        request.maxBytes);
            }
        } finally {
            Opened.closeAll(files);
        }
    }

    /** A picked image as it is, its type what its provider says; {@link Native#picked} prepares it. */
    private static Picked readImage(ContentResolver resolver, Uri uri) throws Exception {
        byte[] bytes = readAll(resolver, uri);
        if (bytes == null) return null;
        Picked file = new Picked();
        file.name = displayName(resolver, uri);
        String type = resolver.getType(uri);
        file.type = type != null ? type : "";
        file.bytes = bytes;
        return file;
    }

    /**
     * {@code nsh_core::picker::prepare_image}'s reading of the image in {@code bytes} ({@code picker.rs}): {@code
     * [type, int[] {width, height, orientation}]}, its type {@code null} and its size zero when it is no image
     * Android decodes, its size with its EXIF orientation applied. Any thread.
     */
    static Object[] probe(byte[] bytes) {
        BitmapFactory.Options bounds = new BitmapFactory.Options();
        bounds.inJustDecodeBounds = true;
        BitmapFactory.decodeByteArray(bytes, 0, bytes.length, bounds);
        int orientation = orientation(bytes);
        boolean turned = turned(orientation);
        int width = Math.max(0, turned ? bounds.outHeight : bounds.outWidth);
        int height = Math.max(0, turned ? bounds.outWidth : bounds.outHeight);
        return new Object[] {bounds.outMimeType, new int[] {width, height, orientation}};
    }

    /**
     * {@code nsh_core::picker::prepare_image}'s encoding ({@code picker.rs}): the image in {@code bytes} stored with
     * EXIF {@code orientation}, decoded upright, scaled to {@code width} × {@code height} and encoded as a PNG
     * ({@code png}) or a JPEG of {@code quality} (0 to 1), as {@code [bytes, int[] {width, height}]}; {@code null}
     * when it cannot be. Any thread but the UI thread's work is better kept off it.
     */
    static Object[] encode(byte[] bytes, int orientation, int width, int height, boolean png, float quality) {
        try {
            boolean turned = turned(orientation);
            BitmapFactory.Options bounds = new BitmapFactory.Options();
            bounds.inJustDecodeBounds = true;
            BitmapFactory.decodeByteArray(bytes, 0, bytes.length, bounds);
            int longer = Math.max(bounds.outWidth, bounds.outHeight);
            int targetW = Math.max(1, width);
            int targetH = Math.max(1, height);
            BitmapFactory.Options decode = new BitmapFactory.Options();
            int sample = 1;
            while (longer / (sample * 2) >= Math.max(targetW, targetH)) sample *= 2;
            decode.inSampleSize = sample;
            Bitmap bitmap = BitmapFactory.decodeByteArray(bytes, 0, bytes.length, decode);
            if (bitmap == null) return null;
            Matrix matrix = orientationMatrix(orientation);
            int bw = turned ? bitmap.getHeight() : bitmap.getWidth();
            int bh = turned ? bitmap.getWidth() : bitmap.getHeight();
            matrix.postScale((float) targetW / bw, (float) targetH / bh);
            Bitmap scaled = Bitmap.createBitmap(bitmap, 0, 0, bitmap.getWidth(), bitmap.getHeight(), matrix, true);
            if (scaled != bitmap) bitmap.recycle();
            ByteArrayOutputStream out = new ByteArrayOutputStream();
            scaled.compress(png ? Bitmap.CompressFormat.PNG : Bitmap.CompressFormat.JPEG,
                    Math.round(Math.max(0f, Math.min(1f, quality)) * 100), out);
            int[] size = {scaled.getWidth(), scaled.getHeight()};
            scaled.recycle();
            return new Object[] {out.toByteArray(), size};
        } catch (Exception | OutOfMemoryError e) {
            Log.w(TAG, "cannot encode the image", e);
            return null;
        }
    }

    /** The bytes at {@code uri}, read into one array of their length when the provider tells it. */
    private static byte[] readAll(ContentResolver resolver, Uri uri) throws Exception {
        long length = -1;
        try (android.content.res.AssetFileDescriptor fd = resolver.openAssetFileDescriptor(uri, "r")) {
            if (fd != null) length = fd.getLength();
        } catch (Exception e) {
            // Unknown length: read it in pieces.
        }
        try (InputStream in = resolver.openInputStream(uri)) {
            if (in == null) return null;
            if (length > 0 && length < Integer.MAX_VALUE) {
                byte[] bytes = new byte[(int) length];
                int read = 0;
                for (int n; read < bytes.length && (n = in.read(bytes, read, bytes.length - read)) > 0; ) read += n;
                if (read == bytes.length && in.read() < 0) return bytes;
                ByteArrayOutputStream out = new ByteArrayOutputStream(read + 64 * 1024);
                out.write(bytes, 0, read);
                byte[] buffer = new byte[64 * 1024];
                for (int n; (n = in.read(buffer)) > 0; ) out.write(buffer, 0, n);
                return out.toByteArray();
            }
            ByteArrayOutputStream out = new ByteArrayOutputStream();
            byte[] buffer = new byte[64 * 1024];
            for (int n; (n = in.read(buffer)) > 0; ) out.write(buffer, 0, n);
            return out.toByteArray();
        }
    }

    /** The EXIF orientation the image in {@code bytes} is stored with (1: upright, as one that tells none). */
    static int orientation(byte[] bytes) {
        try {
            return new ExifInterface(new ByteArrayInputStream(bytes))
                    .getAttributeInt(ExifInterface.TAG_ORIENTATION, ExifInterface.ORIENTATION_NORMAL);
        } catch (Exception e) {
            return ExifInterface.ORIENTATION_NORMAL;
        }
    }

    /** Whether an image stored with EXIF {@code orientation} has its width and height swapped. */
    static boolean turned(int orientation) {
        return orientation >= 5 && orientation <= 8;
    }

    /** What turns an image stored with EXIF {@code orientation} upright. */
    static Matrix orientationMatrix(int orientation) {
        Matrix m = new Matrix();
        switch (orientation) {
            case ExifInterface.ORIENTATION_FLIP_HORIZONTAL: m.setScale(-1, 1); break;
            case ExifInterface.ORIENTATION_ROTATE_180: m.setRotate(180); break;
            case ExifInterface.ORIENTATION_FLIP_VERTICAL: m.setScale(1, -1); break;
            case ExifInterface.ORIENTATION_TRANSPOSE: m.setRotate(90); m.postScale(-1, 1); break;
            case ExifInterface.ORIENTATION_ROTATE_90: m.setRotate(90); break;
            case ExifInterface.ORIENTATION_TRANSVERSE: m.setRotate(-90); m.postScale(-1, 1); break;
            case ExifInterface.ORIENTATION_ROTATE_270: m.setRotate(-90); break;
            default: break;
        }
        return m;
    }

    static String displayName(ContentResolver resolver, Uri uri) {
        try (Cursor c = resolver.query(uri, new String[] {OpenableColumns.DISPLAY_NAME}, null, null, null)) {
            if (c != null && c.moveToFirst()) {
                String name = c.getString(0);
                if (name != null) return name;
            }
        } catch (Exception e) {
            // Some providers answer no queries.
        }
        String last = uri.getLastPathSegment();
        return last != null ? last : "image";
    }
}
