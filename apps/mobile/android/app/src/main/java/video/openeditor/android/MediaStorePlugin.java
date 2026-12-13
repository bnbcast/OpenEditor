package video.openeditor.android;

import android.content.ContentResolver;
import android.content.ContentValues;
import android.net.Uri;
import android.os.Build;
import android.os.Environment;
import android.provider.MediaStore;
import android.webkit.MimeTypeMap;
import com.getcapacitor.JSObject;
import com.getcapacitor.Plugin;
import com.getcapacitor.PluginCall;
import com.getcapacitor.PluginMethod;
import com.getcapacitor.annotation.CapacitorPlugin;
import java.io.File;
import java.io.FileInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.util.Locale;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/**
 * Copies a finished export from the app cache into the shared media store
 * under {@code Movies/OpenEditor}, so the file stays visible in gallery /
 * file-manager apps after the share sheet is dismissed (the cache copy is
 * invisible to the user and may be purged by the OS).
 *
 * <p>On Android 10 (API 29) and above this uses scoped storage: inserting
 * into the media collections with a {@code RELATIVE_PATH} needs no storage
 * permission for files this app contributes. The app's minSdk is 24
 * (android/variables.gradle), so every API-29+ column
 * ({@code RELATIVE_PATH}, {@code IS_PENDING}) is guarded by a runtime SDK
 * check and pre-Android-10 devices take the legacy {@code DATA} fallback.
 *
 * <p>Primary target is the Video collection in {@code Movies/OpenEditor}
 * (audio/image exports take their matching media collection; anything else
 * falls through). Any failure there falls back to a MediaStore.Files copy.
 * Rows are inserted {@code IS_PENDING = 1} and only published
 * ({@code IS_PENDING = 0}) after the copy completes; a failed copy deletes
 * the pending row so no invisible zero-byte orphan is left behind.
 */
@CapacitorPlugin(name = "OpenEditorMediaStore")
public class MediaStorePlugin extends Plugin {

    private static final String RELATIVE_PATH_VALUE = "Movies/OpenEditor";
    private static final String DEFAULT_NAME = "export.mp4";
    private static final int COPY_BUFFER_BYTES = 64 * 1024;

    private final ExecutorService executor = Executors.newCachedThreadPool();

    /** Minimal opened-source abstraction so a failed primary copy can reopen the source for the fallback. */
    private static class Source {
        final File file;
        final Uri uri;
        final long length;

        Source(File file, Uri uri, long length) {
            this.file = file;
            this.uri = uri;
            this.length = length;
        }

        InputStream open(ContentResolver resolver) throws IOException {
            if (file != null) {
                return new FileInputStream(file);
            }
            InputStream input = resolver.openInputStream(uri);
            if (input == null) {
                throw new IOException("Could not open source export: " + uri);
            }
            return input;
        }
    }

    private static class Result {
        final String uri;
        final String path;

        Result(String uri, String path) {
            this.uri = uri;
            this.path = path;
        }
    }

    /**
     * @param call { name, sourcePath, mimeType? } — sourcePath is either an
     *             absolute path, a {@code file://}/{@code content://} URI, or a
     *             path relative to the app cache directory (e.g.
     *             {@code exports/<name>}, as written by export-delivery.ts).
     *             Resolves { uri, path } of the media-store copy.
     */
    @PluginMethod
    public void saveToMovies(PluginCall call) {
        String sourcePath = call.getString("sourcePath");
        if (sourcePath == null || sourcePath.trim().isEmpty()) {
            call.reject("saveToMovies requires a non-empty sourcePath");
            return;
        }
        String requestedName = sanitizeDisplayName(call.getString("name"));
        String mimeType = call.getString("mimeType");
        String trimmedSourcePath = sourcePath.trim();

        executor.execute(() -> {
            try {
                ContentResolver resolver = getContext().getContentResolver();
                Source source = resolveSource(resolver, trimmedSourcePath);
                String name = requestedName.isEmpty() ? fallbackName(source) : requestedName;
                String resolvedMime = resolveMimeType(mimeType, name);

                Result result;
                try {
                    result = saveToMediaCollection(resolver, source, name, resolvedMime);
                } catch (Exception primaryError) {
                    try {
                        result = saveToFilesCollection(resolver, source, name, resolvedMime);
                    } catch (Exception fallbackError) {
                        IOException combined = new IOException(
                            "Movies save failed (" + primaryError.getMessage()
                                + "); Files fallback failed (" + fallbackError.getMessage() + ")",
                            fallbackError
                        );
                        combined.addSuppressed(primaryError);
                        throw combined;
                    }
                }

                JSObject ret = new JSObject();
                ret.put("uri", result.uri);
                ret.put("path", result.path);
                call.resolve(ret);
            } catch (Exception error) {
                call.reject("Failed to save export to Movies/OpenEditor: " + error.getMessage(), error);
            }
        });
    }

    private Result saveToMediaCollection(ContentResolver resolver, Source source, String name, String mimeType)
        throws IOException {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) {
            throw new IOException("Scoped Movies collection requires Android 10 (API 29)+");
        }
        return copyIntoCollection(
            resolver,
            primaryCollectionForMime(mimeType),
            source,
            name,
            mimeType,
            RELATIVE_PATH_VALUE,
            null
        );
    }

    private Result saveToFilesCollection(ContentResolver resolver, Source source, String name, String mimeType)
        throws IOException {
        File legacyDataFile = null;
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) {
            // Pre-scoped-storage fallback: address the file by its legacy
            // DATA path under the public Movies directory. Needs the legacy
            // external-storage permission on those old devices; if denied,
            // the insert/copy throws and the call rejects (the caller treats
            // this plugin as best-effort and keeps the cache copy).
            File dir = new File(
                Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_MOVIES),
                "OpenEditor"
            );
            // Best-effort: mkdirs() result is advisory only; a failed insert below reports the real error.
            dir.mkdirs();
            legacyDataFile = new File(dir, name);
        }
        return copyIntoCollection(
            resolver,
            MediaStore.Files.getContentUri("external"),
            source,
            name,
            mimeType,
            Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q ? RELATIVE_PATH_VALUE : null,
            legacyDataFile
        );
    }

    private Result copyIntoCollection(
        ContentResolver resolver,
        Uri collection,
        Source source,
        String name,
        String mimeType,
        String relativePath,
        File legacyDataFile
    ) throws IOException {
        boolean scoped = Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q;
        ContentValues values = new ContentValues();
        values.put(MediaStore.MediaColumns.DISPLAY_NAME, name);
        values.put(MediaStore.MediaColumns.MIME_TYPE, mimeType);
        if (source.length > 0) {
            values.put(MediaStore.MediaColumns.SIZE, source.length);
        }
        if (scoped) {
            values.put(MediaStore.MediaColumns.RELATIVE_PATH, relativePath);
            values.put(MediaStore.MediaColumns.IS_PENDING, 1);
        } else if (legacyDataFile != null) {
            values.put(MediaStore.MediaColumns.DATA, legacyDataFile.getAbsolutePath());
        }

        Uri uri = resolver.insert(collection, values);
        if (uri == null) {
            throw new IOException("MediaStore insert returned no URI for " + collection);
        }

        try {
            OutputStream output = resolver.openOutputStream(uri, "w");
            if (output == null) {
                throw new IOException("Could not open media-store destination: " + uri);
            }
            try (OutputStream out = output; InputStream in = source.open(resolver)) {
                byte[] buffer = new byte[COPY_BUFFER_BYTES];
                int read;
                while ((read = in.read(buffer)) != -1) {
                    out.write(buffer, 0, read);
                }
                out.flush();
            }
        } catch (Exception copyError) {
            try {
                resolver.delete(uri, null, null);
            } catch (RuntimeException deleteError) {
                copyError.addSuppressed(deleteError);
            }
            if (copyError instanceof IOException) {
                throw (IOException) copyError;
            }
            throw new IOException("Failed to copy export into media store", copyError);
        }

        if (scoped) {
            ContentValues publish = new ContentValues();
            publish.put(MediaStore.MediaColumns.IS_PENDING, 0);
            resolver.update(uri, publish, null, null);
        }

        String path = scoped && relativePath != null
            ? relativePath + "/" + name
            : (legacyDataFile != null ? legacyDataFile.getAbsolutePath() : uri.toString());
        return new Result(uri.toString(), path);
    }

    private static Uri primaryCollectionForMime(String mimeType) {
        if (mimeType != null && mimeType.startsWith("audio/")) {
            return MediaStore.Audio.Media.EXTERNAL_CONTENT_URI;
        }
        if (mimeType != null && mimeType.startsWith("image/")) {
            return MediaStore.Images.Media.EXTERNAL_CONTENT_URI;
        }
        // Video exports are the primary case for this plugin; unknown types
        // also land here first and fall back to MediaStore.Files on error.
        return MediaStore.Video.Media.EXTERNAL_CONTENT_URI;
    }

    private Source resolveSource(ContentResolver resolver, String sourcePath) throws IOException {
        if (sourcePath.startsWith("content://")) {
            Uri uri = Uri.parse(sourcePath);
            long length = -1;
            try {
                // StatSize is -1 when unknown; SIZE is then simply omitted.
                android.content.res.AssetFileDescriptor stat = resolver.openAssetFileDescriptor(uri, "r");
                if (stat != null) {
                    try {
                        length = stat.getLength();
                    } finally {
                        stat.close();
                    }
                }
            } catch (IOException | RuntimeException statError) {
                length = -1;
            }
            return new Source(null, uri, length);
        }

        File file;
        if (sourcePath.startsWith("file://")) {
            String path = Uri.parse(sourcePath).getPath();
            if (path == null || path.isEmpty()) {
                throw new IOException("Invalid file URI: " + sourcePath);
            }
            file = new File(path);
        } else if (sourcePath.startsWith("/")) {
            file = new File(sourcePath);
        } else {
            // Cache-relative (e.g. "exports/<name>" from export-delivery.ts).
            file = new File(getContext().getCacheDir(), sourcePath);
        }

        if (!file.isFile()) {
            throw new IOException("Source export file not found: " + file.getAbsolutePath());
        }
        if (file.length() == 0) {
            throw new IOException("Source export file is empty: " + file.getAbsolutePath());
        }
        return new Source(file, null, file.length());
    }

    private static String fallbackName(Source source) {
        if (source.file != null) {
            String fromFile = sanitizeDisplayName(source.file.getName());
            if (!fromFile.isEmpty()) {
                return fromFile;
            }
        }
        return DEFAULT_NAME;
    }

    private static String resolveMimeType(String requestedMime, String name) {
        if (requestedMime != null && !requestedMime.trim().isEmpty()) {
            return requestedMime.trim().toLowerCase(Locale.US);
        }
        int dot = name.lastIndexOf('.');
        String extension = dot >= 0 && dot < name.length() - 1
            ? name.substring(dot + 1).toLowerCase(Locale.US)
            : "";
        String mapped = MimeTypeMap.getSingleton().getMimeTypeFromExtension(extension);
        if (mapped != null) {
            return mapped;
        }
        if ("mkv".equals(extension)) {
            return "video/x-matroska";
        }
        return "application/octet-stream";
    }

    private static String sanitizeDisplayName(String raw) {
        if (raw == null) {
            return "";
        }
        String normalized = raw.replace('\\', '/');
        int slash = normalized.lastIndexOf('/');
        if (slash >= 0) {
            normalized = normalized.substring(slash + 1);
        }
        StringBuilder cleaned = new StringBuilder(normalized.length());
        for (int i = 0; i < normalized.length(); i++) {
            char ch = normalized.charAt(i);
            if (ch >= 0x20 && ch != 0x7f) {
                cleaned.append(ch);
            }
        }
        String result = cleaned.toString().trim();
        if (result.isEmpty() || ".".equals(result) || "..".equals(result)) {
            return "";
        }
        return result;
    }
}
