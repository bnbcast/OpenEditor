package video.openeditor.android

import android.app.NativeActivity

/**
 * P0 stub for the native-editor Android entry activity (T1063 skeleton).
 *
 * Deliberately empty: `NativeActivity` is built into Android, so this
 * subclass exists only so the manifest component (`.MainActivity`) has a
 * class to resolve to. All real entry behaviour lives in Rust
 * (`android_main` in the `main` cdylib — a report-only Cargo change, see
 * `apps/native-editor/android/README.md`; T736 spike sections 1.2-1.3).
 *
 * TODO(P0 GameActivity/IME decision): if the P0 text-entry test shows
 * NativeActivity's IME path is inadequate, change the superclass to
 * `com.google.androidgames.activity.GameActivity` (GameTextInput) and flip
 * the eframe feature + Gradle dependencies together (T736 section 1.2).
 *
 * TODO(P1, T937 B1): turn this into the bridge-activity host — initialise
 * the JNI bridges (IntakeBridge / MediaStoreBridge sketches alongside this
 * file) BEFORE the Rust loop starts, and own onNewIntent, back-press,
 * permission results and activity results from here. Nothing is wired yet.
 */
class MainActivity : NativeActivity() {
    // Intentionally empty in the P0 skeleton. No onCreate/onNewIntent
    // overrides, no bridge registration, no Capacitor anything.
}
