package video.openeditor.android

import android.content.Context

/**
 * P1 API SKETCH ONLY (T1063 skeleton; T937 B5) — no implementation.
 *
 * Intended port of the Capacitor custom plugin
 * `apps/mobile/android/app/src/main/java/video/openeditor/android/MediaStorePlugin.java`
 * into a plain Kotlin bridge owned by `MainActivity`, called from Rust (over
 * the T937 B2 JNI channel) after an export is written to the cache dir:
 *  - copy the finished export into `Movies/OpenEditor` via MediaStore scoped
 *    storage (mime-routed collection: Video default, Audio/Images;
 *    MediaStore.Files fallback) — MediaStorePlugin.java:243-253,158-183,
 *  - insert `IS_PENDING=1`, copy (64 KiB buffer), publish `IS_PENDING=0`;
 *    delete the pending row on failure (MediaStorePlugin.java:185-241),
 *  - API < 29: resolve `{skipped:true}` instead of a legacy path needing
 *    undeclared WRITE_EXTERNAL_STORAGE (MediaStorePlugin.java:110-122).
 *
 * The Capacitor `PluginCall` resolve/reject becomes this function's return
 * value / a JNI callback; the call stays best-effort from the Rust side
 * exactly as `export-delivery.ts` treats it today (T937 section 2, row 12).
 *
 * Every method below throws [NotImplementedError] on purpose: this file is a
 * signature sketch for the P1 bridge work, not runnable code.
 */
class MediaStoreBridge(private val context: Context) {

    /**
     * Result of a Movies save; mirrors MediaStorePlugin's resolve payloads
     * `{uri, path}` and the pre-API-29 `{skipped:true, path}` no-op success.
     */
    data class SaveResult(
        val uri: String?,
        val path: String,
        val skipped: Boolean,
    )

    /**
     * TODO(B5): port MediaStorePlugin.saveToMovies() — [sourcePath] is an
     * absolute path, a file:// or content:// Uri, or cache-relative
     * (e.g. `exports/<name>`); [name]/[mimeType] optional, with the plugin's
     * fallback-name/mime resolution (MediaStorePlugin.java:288-324).
     */
    fun saveToMovies(sourcePath: String, name: String?, mimeType: String?): SaveResult {
        throw NotImplementedError("T1063 skeleton sketch — T937 B5: port MediaStorePlugin.saveToMovies()")
    }

    // Sketched private helpers (signatures live in these comments only):
    // TODO(B5): resolveSource()          — cache-relative/abs/file/content source (MediaStorePlugin.java:255-296)
    // TODO(B5): primaryCollectionForMime() — Video default, Audio/Images (MediaStorePlugin.java:243-253)
    // TODO(B5): copyIntoCollection()     — IS_PENDING publish/delete-on-failure hygiene (MediaStorePlugin.java:185-241)

    companion object {
        /** RELATIVE_PATH for the scoped-storage insert (MediaStorePlugin.java:49). */
        const val RELATIVE_PATH_VALUE = "Movies/OpenEditor"

        /** Fallback display name when none is supplied. */
        const val DEFAULT_NAME = "export.mp4"

        /** Copy buffer size (MediaStorePlugin.java:51). */
        const val COPY_BUFFER_BYTES = 64 * 1024
    }
}
