package video.openeditor.android;

import android.content.ClipData;
import android.content.ContentResolver;
import android.content.Intent;
import android.database.Cursor;
import android.net.Uri;
import android.os.Build;
import android.provider.OpenableColumns;
import android.util.Log;
import android.webkit.MimeTypeMap;
import com.getcapacitor.JSArray;
import com.getcapacitor.JSObject;
import com.getcapacitor.Plugin;
import com.getcapacitor.PluginCall;
import com.getcapacitor.PluginMethod;
import com.getcapacitor.annotation.CapacitorPlugin;
import java.io.File;
import java.io.FileOutputStream;
import java.io.InputStream;
import java.util.ArrayList;
import java.util.Collections;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Set;
import java.util.UUID;

/**
 * Android share / "open with" intake (F1).
 *
 * AndroidManifest declares VIEW / SEND / SEND_MULTIPLE filters on
 * MainActivity, but a bare BridgeActivity does nothing with those intents:
 * the shared media was silently dropped. This plugin closes that gap:
 *
 *  - load() (cold launch) and handleOnNewIntent() (singleTask re-delivery
 *    while the app is running) collect media Uris from the intent data,
 *    EXTRA_STREAM and the ClipData.
 *  - Each Uri is copied into cacheDir/intake via ContentResolver (the
 *    sender's temporary Uri grant covers the read, so no permission is
 *    needed) under a uuid-prefixed name, then JS is notified with
 *    { files: [{ path, name, mime }] } and the same list is kept as the
 *    pending batch for getPendingIntake().
 *
 * path is an absolute filesystem path; the WebView reads it back through
 * Capacitor.convertFileSrc(path) (served by Capacitor's local server).
 * Copying happens on a background thread: load()/onNewIntent run on the
 * main thread and shared videos can be large.
 */
@CapacitorPlugin(name = "OpenEditorIntake")
public class IntakePlugin extends Plugin {

    private static final String TAG = "OpenEditorIntake";
    private static final String EVENT_INTAKE = "intake";

    /** consume-once launch batch; replaced (never appended) per intent. */
    private volatile List<IntakeFile> pendingFiles = new ArrayList<>();

    /**
     * Identity of the last intent already handed to ingest(), from either
     * load() or handleOnNewIntent(). BridgeActivity delivers the launch
     * intent twice (load(), then onNewIntent() with the same intent);
     * without this guard each delivery copies the media again under fresh
     * UUID names, so JS dedupe-by-path cannot recognise the duplicates and
     * pendingFiles is overwritten by the second copy. Read/written only
     * under synchronized(this) in ingest(), which makes the
     * check-and-set atomic across the two delivery paths.
     */
    private volatile String lastIntentKey;

    private static class IntakeFile {
        final String path;
        final String name;
        final String mime;

        IntakeFile(String path, String name, String mime) {
            this.path = path;
            this.name = name;
            this.mime = mime;
        }

        JSObject toJSObject() {
            JSObject file = new JSObject();
            file.put("path", path);
            file.put("name", name);
            file.put("mime", mime);
            return file;
        }
    }

    @Override
    public void load() {
        if (getActivity() != null) {
            ingest(getActivity().getIntent());
        }
    }

    @Override
    protected void handleOnNewIntent(Intent intent) {
        super.handleOnNewIntent(intent);
        ingest(intent);
    }

    /**
     * Launch bridge: returns (and clears) the pending batch so a WebView
     * reload cannot re-import the same share. JS also de-duplicates by
     * path against the retained "intake" event for the same batch.
     */
    @PluginMethod
    public void getPendingIntake(PluginCall call) {
        List<IntakeFile> batch;
        synchronized (this) {
            batch = pendingFiles;
            pendingFiles = new ArrayList<>();
        }
        call.resolve(payload(batch));
    }

    private void ingest(Intent intent) {
        List<Uri> uris = collectUris(intent);
        if (uris.isEmpty()) {
            return;
        }
        // Check-and-set synchronously on the calling thread, before the
        // copy is handed to the background thread, so a load() followed
        // quickly by onNewIntent() for the same intent cannot both pass
        // the guard while the first copy is still in flight.
        String key = intentKey(intent, uris);
        synchronized (this) {
            if (key.equals(lastIntentKey)) {
                Log.d(TAG, "Skipping duplicate intake intent (same as last processed intent)");
                return;
            }
            // A different intent replaces the key, so that new intent is
            // in turn ingested exactly once.
            lastIntentKey = key;
        }
        String intentType = intent.getType();
        new Thread(
                () -> {
                    List<IntakeFile> copied = new ArrayList<>();
                    for (Uri uri : uris) {
                        IntakeFile file = copyToIntake(uri, intentType);
                        if (file != null) {
                            copied.add(file);
                        }
                    }
                    if (copied.isEmpty()) {
                        return;
                    }
                    synchronized (IntakePlugin.this) {
                        pendingFiles = copied;
                    }
                    // retainUntilConsumed: on a cold launch load() runs before
                    // any JS listener exists, so the batch is held for the
                    // first listener instead of being dropped.
                    notifyListeners(EVENT_INTAKE, payload(copied), true);
                },
                "OpenEditorIntake")
                .start();
    }

    /**
     * Identity of an intent for double-delivery dedupe: action + data
     * string + hash of the sorted stream Uri strings. Sorting makes the
     * key independent of the order in which senders populated EXTRA_STREAM
     * / ClipData; the collected Uris already cover the data Uri,
     * EXTRA_STREAM and ClipData of every supported action.
     */
    private static String intentKey(Intent intent, List<Uri> uris) {
        String action = intent == null ? null : intent.getAction();
        String dataString = intent == null ? null : intent.getDataString();
        List<String> sortedUriStrings = new ArrayList<>();
        for (Uri uri : uris) {
            sortedUriStrings.add(String.valueOf(uri));
        }
        Collections.sort(sortedUriStrings);
        int streamUrisHash = sortedUriStrings.hashCode();
        // The trailing sorted list keeps the key exact even if two
        // different shares ever collide on streamUrisHash.
        return action + "|" + dataString + "|" + streamUrisHash + "|" + sortedUriStrings;
    }

    private JSObject payload(List<IntakeFile> files) {
        JSArray array = new JSArray();
        for (IntakeFile file : files) {
            array.put(file.toJSObject());
        }
        JSObject data = new JSObject();
        data.put("files", array);
        return data;
    }

    private List<Uri> collectUris(Intent intent) {
        Set<Uri> uris = new LinkedHashSet<>();
        if (intent == null) {
            return new ArrayList<>();
        }
        String action = intent.getAction();
        if (!Intent.ACTION_VIEW.equals(action)
                && !Intent.ACTION_SEND.equals(action)
                && !Intent.ACTION_SEND_MULTIPLE.equals(action)) {
            return new ArrayList<>();
        }

        if (Intent.ACTION_VIEW.equals(action) && intent.getData() != null) {
            uris.add(intent.getData());
        }
        if (Intent.ACTION_SEND.equals(action)) {
            Uri stream = getParcelableExtra(intent, Intent.EXTRA_STREAM, Uri.class);
            if (stream != null) {
                uris.add(stream);
            }
        }
        if (Intent.ACTION_SEND_MULTIPLE.equals(action)) {
            List<Uri> streams = getParcelableArrayListExtra(intent, Intent.EXTRA_STREAM, Uri.class);
            if (streams != null) {
                uris.addAll(streams);
            }
        }

        // Some senders only populate the ClipData (or add the same Uri there).
        ClipData clipData = intent.getClipData();
        if (clipData != null) {
            for (int i = 0; i < clipData.getItemCount(); i++) {
                Uri uri = clipData.getItemAt(i).getUri();
                if (uri != null) {
                    uris.add(uri);
                }
            }
        }
        return new ArrayList<>(uris);
    }

    @SuppressWarnings("deprecation")
    private static <T extends android.os.Parcelable> T getParcelableExtra(Intent intent, String key, Class<T> clazz) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            return intent.getParcelableExtra(key, clazz);
        }
        return (T) intent.getParcelableExtra(key);
    }

    @SuppressWarnings("deprecation")
    private static <T extends android.os.Parcelable> ArrayList<T> getParcelableArrayListExtra(Intent intent, String key, Class<T> clazz) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            return intent.getParcelableArrayListExtra(key, clazz);
        }
        return (ArrayList<T>) intent.getParcelableArrayListExtra(key);
    }

    private IntakeFile copyToIntake(Uri uri, String intentType) {
        ContentResolver resolver = getContext().getContentResolver();
        String mime = saneMime(resolver.getType(uri));
        if (mime == null) {
            mime = saneMime(intentType);
        }
        if (mime == null) {
            mime = "application/octet-stream";
        }

        String name = sanitizeFileName(queryDisplayName(resolver, uri));
        if (name == null) {
            name = sanitizeFileName(uri.getLastPathSegment());
        }
        if (name == null) {
            name = "shared-media";
        }
        if (!name.contains(".")) {
            String ext = MimeTypeMap.getSingleton().getExtensionFromMimeType(mime);
            if (ext != null && !ext.isEmpty()) {
                name = name + "." + ext;
            }
        }

        File dir = new File(getContext().getCacheDir(), "intake");
        if (!dir.exists() && !dir.mkdirs()) {
            Log.w(TAG, "Could not create intake cache dir");
            return null;
        }
        File dest = new File(dir, UUID.randomUUID().toString() + "-" + name);
        try (InputStream in = resolver.openInputStream(uri);
                FileOutputStream out = new FileOutputStream(dest)) {
            if (in == null) {
                dest.delete();
                return null;
            }
            byte[] buffer = new byte[16384];
            int read;
            while ((read = in.read(buffer)) != -1) {
                out.write(buffer, 0, read);
            }
        } catch (Exception ex) {
            Log.w(TAG, "Could not copy shared Uri " + uri, ex);
            dest.delete();
            return null;
        }
        if (dest.length() == 0) {
            dest.delete();
            return null;
        }
        return new IntakeFile(dest.getAbsolutePath(), name, mime);
    }

    private static String saneMime(String mime) {
        if (mime == null) {
            return null;
        }
        String clean = mime.trim();
        if (clean.isEmpty() || clean.contains("*")) {
            return null;
        }
        return clean;
    }

    private static String queryDisplayName(ContentResolver resolver, Uri uri) {
        Cursor cursor = null;
        try {
            cursor =
                    resolver.query(
                            uri, new String[] { OpenableColumns.DISPLAY_NAME }, null, null, null);
            if (cursor != null && cursor.moveToFirst()) {
                int index = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME);
                if (index >= 0) {
                    return cursor.getString(index);
                }
            }
        } catch (Exception ex) {
            Log.w(TAG, "Could not read display name for " + uri, ex);
        } finally {
            if (cursor != null) {
                cursor.close();
            }
        }
        return null;
    }

    private static String sanitizeFileName(String raw) {
        if (raw == null) {
            return null;
        }
        String name = raw.replace('\\', '/');
        int slash = name.lastIndexOf('/');
        if (slash >= 0) {
            name = name.substring(slash + 1);
        }
        name = name.trim();
        if (name.isEmpty() || ".".equals(name) || "..".equals(name)) {
            return null;
        }
        return name;
    }
}
