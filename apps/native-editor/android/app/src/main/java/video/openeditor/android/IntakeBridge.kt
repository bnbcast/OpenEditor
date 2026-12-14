package video.openeditor.android

import android.content.Context
import android.content.Intent
import android.net.Uri

/**
 * P1 API SKETCH ONLY (T1063 skeleton; T937 B4) — no implementation.
 *
 * Intended port of the Capacitor custom plugin
 * `apps/mobile/android/app/src/main/java/video/openeditor/android/IntakePlugin.java`
 * into a plain Kotlin bridge owned by `MainActivity`:
 *  - collect Uris from VIEW data / EXTRA_STREAM / ClipData
 *    (IntakePlugin.java:193-232),
 *  - copy each into `cacheDir/intake` (UUID-prefixed, display-name/mime
 *    sanitised) on a background thread (IntakePlugin.java:250-301),
 *  - dedupe double-delivered launch intents by intent key
 *    (IntakePlugin.java:58-68,169-181),
 *  - hold a consume-once pending batch for the cold-launch pull
 *    (IntakePlugin.java:108-116) and deliver warm batches via callback.
 *
 * The Capacitor `notifyListeners`/`PluginCall` surface is replaced by the
 * [onIntake] callback (T937 B2: request/callback pairs over the JNI channel,
 * never failing startup). Project-file-vs-media routing stays egui-side.
 *
 * Sibling TODO (not sketched here): the SAF picker bridge (T937 B3, effort L,
 * `ACTION_OPEN_DOCUMENT` multi-select) must reuse [copyToIntake]'s
 * sanitise/copy logic; it gets its own bridge at P1.
 *
 * Every method below throws [NotImplementedError] on purpose: this file is a
 * signature sketch for the P1 bridge work, not runnable code.
 */
class IntakeBridge(private val context: Context) {

    /** One copied intake file; mirrors IntakePlugin.IntakeFile {path,name,mime}. */
    data class IntakeFile(
        val path: String,
        val name: String,
        val mime: String,
    )

    /** Warm-delivery callback (replaces Capacitor "intake" event). TODO(B2): wire to the Rust event channel. */
    var onIntake: ((List<IntakeFile>) -> Unit)? = null

    /** Cold launch: ingest the launch intent, retaining the batch as pending. TODO(B4). */
    fun handleLaunchIntent(intent: Intent?) {
        throw NotImplementedError("T1063 skeleton sketch — T937 B4: port IntakePlugin.load()/ingest()")
    }

    /** Warm re-delivery while running (singleTask). TODO(B4): port handleOnNewIntent + intent-key dedupe. */
    fun onNewIntent(intent: Intent?) {
        throw NotImplementedError("T1063 skeleton sketch — T937 B4: port IntakePlugin.handleOnNewIntent()/ingest()")
    }

    /** Consume-once pending batch for the first Rust pull. TODO(B4): port getPendingIntake(). */
    fun getPendingIntake(): List<IntakeFile> {
        throw NotImplementedError("T1063 skeleton sketch — T937 B4: consume-once pending batch")
    }

    /** TODO(B4): port collectUris() — VIEW data, EXTRA_STREAM (single/multi), ClipData, de-duplicated. */
    private fun collectUris(intent: Intent?): List<Uri> {
        throw NotImplementedError("T1063 skeleton sketch — T937 B4: port IntakePlugin.collectUris()")
    }

    /** TODO(B4): port copyToIntake() — ContentResolver copy into cacheDir/intake, UUID-prefixed + sanitised. */
    private fun copyToIntake(uri: Uri, intentType: String?): IntakeFile? {
        throw NotImplementedError("T1063 skeleton sketch — T937 B4/B13: port IntakePlugin.copyToIntake()")
    }

    /** TODO(B4): port intentKey() — action + data + sorted stream-Uri hash/list identity. */
    private fun intentKey(intent: Intent?, uris: List<Uri>): String {
        throw NotImplementedError("T1063 skeleton sketch — T937 B4: port IntakePlugin.intentKey()")
    }
}
