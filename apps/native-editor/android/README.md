# Native-editor Android skeleton — `apps/native-editor/android/`

**Status: T1063 skeleton only.** A minimal Gradle project that *would* package
the Rust egui editor on Android, plus P1 bridge API sketches. Nothing here has
been built: no Gradle run, no `cargo` run (no Rust toolchain is installed —
that decision is pending, see Prerequisites). No `Cargo.toml`/`lib.rs` changes
were made by T1063; the Cargo changes below are a report-only list for P0.

Sources this skeleton is built from:

- **T736** `ci-logs/ANDROID-NATIVE-SPIKE.md` §1.2/§5.2/§6 (P0/P1) — at
  `VideoEditor/ci-logs/` (parent of this repo checkout, not in-repo).
- **T937** `ci-logs/CAPACITOR-PLUGINS-AUDIT.md` §5 (B1–B14 bridge list) — same
  parent `ci-logs/` directory.
- **T924** `ci-logs/ANDROID-NDK-READINESS.md` — same directory (NDK pinning,
  toolchain prerequisites).
- Pins copied read-only from `apps/mobile/android/` (the Capacitor project),
  except the deliberate `applicationId` divergence below (T1312).

## App identity — alpha `applicationId` (T1312 collision warning)

> **Warning (T1312, per `ci-logs/ANDROID-GAP-AUDIT.md` T1236 §3.1):** this
> skeleton must not ship under the Capacitor app's `applicationId`
> `video.openeditor.android`. Copied verbatim (as originally skeletoned), the
> native APK is indistinguishable from an update of the shipped app: signed
> with the same release key it **silently replaces it in-place** (a skeleton
> with no editor over a working app); signed with any other key `adb install -r`
> fails with `INSTALL_FAILED_UPDATE_INCOMPATIBLE` (uninstall-first destroys
> the Capacitor app's data). Co-installation / A-B testing is impossible
> under a single id.

The fix in `app/build.gradle` splits the two identities that mobile conflates:

| | Value here | Value in shipped Capacitor app |
|---|---|---|
| `namespace` (AGP code package / R class) | `video.openeditor.android` (**unchanged**) | `video.openeditor.android` |
| `applicationId` (installed-package identity) | `video.openeditor.android.alpha` | `video.openeditor.android` |
| Kotlin `package` declarations | `video.openeditor.android` (**unchanged** — namespace != applicationId) | n/a |
| Launch component | `video.openeditor.android.alpha/video.openeditor.android.MainActivity` | `video.openeditor.android/.MainActivity` |

- The alpha package **co-installs side-by-side** with the shipped app; the
  mirrored signing contract (below) does not turn it into that app's update
  while the package differs. It is retained so the eventual swapped-back
  release can satisfy the identical-key requirement.
- No manifest change was needed and none was made: `AndroidManifest.xml`
  declares no `package` attribute and names the activity relatively
  (`.MainActivity`), which AGP resolves against the `namespace`, not the
  `applicationId`. (Verified T1312: manifest L2/L39.)
- The future FileProvider authority is written `${applicationId}.fileprovider`
  (manifest TODO), so the alpha build derives
  `video.openeditor.android.alpha.fileprovider` automatically once declared.
- **Keep the alpha id until replacement gates G0–G6 all pass**
  (`ANDROID-GAP-AUDIT.md` §4). The final swap is the one-line `applicationId`
  change back to `video.openeditor.android` **plus** gate G0's data-migration
  plan (Capacitor WebView OPFS/IndexedDB projects → native file dirs; none
  exists yet — a bare id swap makes the user's project list silently appear
  empty) and a `versionCode` strictly greater than the shipped build.
  Do not swap on the id change alone.

## Pins mirrored from `apps/mobile/android/`

| Pin | Value | Copied from |
|---|---|---|
| AGP | 8.13.0 | `apps/mobile/android/build.gradle:10` |
| `google-services` 4.4.4 | **not copied** (no push plugin natively) | `build.gradle:11` |
| compileSdk / targetSdk | 36 / 36 | `variables.gradle:3-4` |
| minSdk | 24 | `variables.gradle:2` |
| Gradle wrapper | 8.14.3 (present — copied verbatim from mobile, T1534; see below) | `gradle/wrapper/gradle-wrapper.properties:3` (mirrored at `gradle/wrapper/gradle-wrapper.properties:3` here) |
| `namespace` | `video.openeditor.android` (unchanged) | `app/build.gradle:29` |
| `applicationId` | `video.openeditor.android.alpha` — **deliberately divergent** (T1312, see identity warning above) | `app/build.gradle:32` (do not copy verbatim) |
| Java | 21 | `app/capacitor.build.gradle:4-7` (kept "verbatim", T937 §1) |
| Signing contract | optional `android/keystore.properties`, PKCS12, debug keyless | `app/build.gradle:9-26,44-63` (guarded block mirrored in `app/build.gradle`) |
| `org.gradle.jvmargs` / `android.useAndroidX` | `-Xmx1536m` / `true` | `gradle.properties:12,22` |

Not mirrored, deliberately: `capacitor.settings.gradle`, the Cordova scaffold
module, `project(':capacitor-android')` and the other plugin modules, the
`flatDir` Capacitor libs repo, and the mobile manifest's permissions/intake
filters/FileProvider (P1, T937 B4/B6/B10 — noted as TODOs in the manifest).

## Files in this skeleton

| File | What it is |
|---|---|
| `settings.gradle` | `include ':app'` only (no Capacitor/Cordova). |
| `build.gradle` (root) | AGP 8.13.0 classpath + SDK `ext` pins above; Kotlin plugin placeholder (see TODO in-file: mobile is Java-only, there is no in-repo Kotlin pin to mirror — verify compatibility at P0). |
| `gradle.properties` | AndroidX/JVM flags mirroring mobile. |
| `gradlew` / `gradlew.bat` | Gradle wrapper scripts, copied verbatim from `apps/mobile/android/` (T1534). `gradlew` is recorded executable (`100755`, via `git update-index --add --chmod=+x`). |
| `gradle/wrapper/gradle-wrapper.jar` + `gradle-wrapper.properties` | Wrapper pinned to Gradle **8.14.3** (`distributionUrl` = `gradle-8.14.3-all.zip`), copied verbatim from mobile (T1534); the jar is byte-identical to the mobile source. |
| `app/build.gradle` | `namespace "video.openeditor.android"` with alpha `applicationId "video.openeditor.android.alpha"` (T1312 — see identity warning above), `abiFilters 'arm64-v8a', 'x86_64'` (32-bit dropped, T736 §4.2), guarded signing mirror, **pinned `ndkVersion` (T1459)**, **commented-out cargo-ndk hook stub** (`buildCargoNdk` task sketch at the bottom). |
| `app/src/main/AndroidManifest.xml` | `NativeActivity` path (see Activities), `.MainActivity` `exported=true`, label `OpenEditor`, `android.app.lib_name=main`, LAUNCHER filter only. |
| `…/video/openeditor/android/MainActivity.kt` | Empty `NativeActivity` subclass stub (zero-Java P0 path). |
| `…/video/openeditor/android/IntakeBridge.kt` | **Sketch only** (T937 B4): signatures + porting notes from `IntakePlugin.java`; every method throws `NotImplementedError`. |
| `…/video/openeditor/android/MediaStoreBridge.kt` | **Sketch only** (T937 B5): `saveToMovies(sourcePath, name, mimeType)` signature + `IS_PENDING`/API-29 notes from `MediaStorePlugin.java`; throws `NotImplementedError`. |
| `README.md` | This file. |

Intentionally absent: `res/` (icons/themes/strings — the manifest uses a
literal label and no custom theme), `jniLibs/` (cargo-ndk output lands
here at P0), tests, and any in-skeleton CI workflow. `app/proguard-rules.pro`
is present as a comment-only P0 placeholder (PR-B; release minification is
`minifyEnabled false`, so no keeps are required yet). The Gradle wrapper is no
longer absent: `gradlew`/`gradlew.bat` and `gradle/wrapper/*` were copied
verbatim from `apps/mobile/android/` pinned to Gradle 8.14.3 (T1534, above).
A literal `android:label="OpenEditor"` replaces mobile's
`@string/app_name` because there is no `res/` in this skeleton.

## Activity choice: NativeActivity (P0) vs GameActivity (open decision)

Per T736 §1.2/§6-P0, the P0-cheapest path is **`android.app.NativeActivity`**
(eframe feature `android-native-activity`): built into Android, no Java/Kotlin
compile of a support library, no Maven fetch of AndroidX Games, no AppCompat.
That is what the manifest + `MainActivity.kt` stub assume.

**TODO(P0, in the manifest and `MainActivity.kt`):** decide NativeActivity vs
**GameActivity** (`com.google.androidgames.activity.GameActivity`, eframe
`android-game-activity`, GameTextInput IME, AppCompat parent) from the P0
text-entry test — egui text fields (captions/AI chat) are the risk, and the
dead `@capacitor/keyboard` wrapper is *not* the spec (T937 §2 row 6, B11).
Flipping the decision means changing activity class (manifest + `.kt`),
Cargo feature, and Gradle dependencies together. Note T937 B1: the P1
bridges (SAF, intake, MediaStore, share) force *some* Java/Kotlin host either
way — a hand-written `NativeActivity` subclass is that host on the P0 path.

## P0 spike steps (T736 §6-P0, adapted to this skeleton)

Exit criteria: debug APK installs via `adb` on the API 36 x86_64 emulator
**and** one physical arm64 device; egui renders (welcome screen or plain
hello-egui); touch tap registers; logcat clean of panics across
background/foreground (suspend/resume).

1. **Toolchain first** (Prerequisites below) — including the pending
   reinstall-vs-CI-only Rust decision (T924 §5.A1). No cargo runs in T1063.
2. **Apply the required Cargo changes** (next section) in a separate,
   reviewed change — T1063 deliberately did not touch Cargo.
3. **Pin `ndkVersion`** in `app/build.gradle` (the commented placeholder):
   one explicit NDK version, used identically in the local/CI `sdkmanager`
   package list, `ANDROID_NDK_HOME`, and Gradle (T924 §2/§5). Criteria:
   wgpu 22 / android-activity 0.6.1 compatibility + 16 KB page-size alignment
   at targetSdk 36. Also verify the Kotlin plugin placeholder pin (root
   `build.gradle` TODO) against AGP 8.13.0/Gradle 8.14.3/JDK 21.
4. **Use the committed Gradle wrapper** (T1534): `gradlew`/`gradlew.bat` +
   `gradle/wrapper/*` are copied verbatim from `apps/mobile/android/`, pinned
   to Gradle **8.14.3** (properties `distributionUrl` =
   `gradle-8.14.3-all.zip`, matching
   `apps/mobile/android/gradle/wrapper/gradle-wrapper.properties:3`) — no
   `gradle wrapper` generation step is needed. If it ever must be regenerated,
   pin `--gradle-version 8.14.3` so the properties still match mobile's. Also
   create `app/proguard-rules.pro` if the release block is exercised.
5. **Uncomment/wire the cargo-ndk hook** in `app/build.gradle` (sketch at the
   bottom of that file): cargo-ndk builds the `main` cdylib per ABI
   (`arm64-v8a`, `x86_64`) into `app/src/main/jniLibs/<abi>/libmain.so`;
   confirm exact cargo-ndk flags at P0. `cargo-apk` is only a throwaway
   hello-world shortcut (T736 §5.2.4) — cargo-ndk + Gradle is the shippable
   shape and reuses the signing contract above.
6. **Build/install/smoke:** `assembleDebug` → `adb install` on emulator +
   one physical arm64 device. Launch component is
   `video.openeditor.android.alpha/video.openeditor.android.MainActivity`
   (alpha `applicationId` / namespace-qualified activity — T1312 identity
   section above). Evidence = screenshot + logcat +
   process-alive (uiautomator text dumps do not work for egui, T736 §5.2.6).
   Spike workflow note: `.github/workflows/native-android-spike.yml` (T1394)
   gates its `Gradle assembleDebug (native skeleton)` step on the wrapper —
   `if [ ! -x ./gradlew ]` warns and skips (`exit 0`), otherwise it runs
   `chmod +x ./gradlew && ./gradlew assembleDebug …` (`continue-on-error:
   true`). Now that the wrapper exists (T1534), a dispatch will actually run
   that step instead of skipping; no workflow edit was needed.
7. **Record in the spike log:** wgpu adapter/backend actually selected
   (SwiftShader Vulkan vs GLES on emulator; Adreno/Mali on device), whether
   a glow retry path ever engages, `.so` size per ABI, and the IME/
   virtual-keyboard behaviour for a text field (feeds the step-0 activity
   decision above).
8. **Cfg-gate desktop-only code** (in the Cargo change, step 2): every `rfd`
   call site behind `#[cfg(not(target_os = "android"))]` with stub `None`
   returns (`project_io.rs` open/save, `app.rs` media multi-pick,
   `export_dialog.rs` export save — T736 §3); gate MCP-server start and any
   `ffplay` spawns similarly; verify with
   `cargo check --target aarch64-linux-android`.

P1 (not this skeleton): bridge host + JNI plumbing (B1/B2), SAF picker (B3),
intake (B4) and MediaStore (B5) implementations behind the two `.kt` sketches,
share-out (B6), settings deep-link (B7), haptics (B8), back/lifecycle (B9),
runtime permissions (B10), splash/status/insets/IME (B11), orientation (B12),
`AndroidApp`-based storage paths (B13). P2 (media backend / FFmpeg licensing)
is out of scope here entirely (T736 §4/§6).

## Required Cargo changes — REPORT ONLY (do not apply in T1063)

None of these were made by T1063. Current state verified read-only against
`apps/native-editor/Cargo.toml` at skeleton time.

1. **cdylib crate-type.** The lib must be named `main` for Android
   (`android-activity`/winit requirement, T736 §1.2):
   ```toml
   [lib]
   name = "main"
   crate-type = ["cdylib", "rlib"]
   ```
   Adding `"rlib"` alongside `"cdylib"` keeps the desktop binary/tests
   linking the same library target (confirm at P0; keep the `[[bin]]`
   `openeditor-native` for desktop). PR-A has applied this change: the
   lib is now `main` with `crate-type = ["cdylib", "rlib"]` —
   **this change was required before cargo-ndk has anything to stage.**
2. **Activity-backend feature (preferred) vs direct `android-activity` dep.**
   Preferred: enable ONE eframe feature —
   `eframe = { version = "0.29", features = ["wgpu", "android-native-activity"] }`
   (today only `"wgpu"`, `Cargo.toml:36`; features exist upstream at
   eframe 0.29.1 `Cargo.toml:110-111`, forwarding eframe → egui-winit →
   winit 0.30 → android-activity 0.6.1, already in the lock graph).
   Alternative `android-game-activity` (GameActivity) — decide at P0.
   A *direct* `android-activity = "0.6"` dependency is **not** recommended:
   winit's docs say exactly one glue version may link and apps should consume
   the re-exported `winit::platform::android::activity::*` API instead
   (T736 §1.2). If a direct dep is ever used, it must stay version-locked to
   winit's android-activity to avoid duplicate-glue link errors.
3. **`event_loop_builder` / `AndroidApp` plumbing.** Add a
   `#[cfg(target_os = "android")] android_main(app: AndroidApp)` entrypoint
   that captures a clone of the `AndroidApp` and threads it through
   `NativeOptions.event_loop_builder` → `with_android_app(...)` **before**
   `build()` (T736 §1.2/§1.3; winit panics otherwise). Today
   `launch_native` in `app.rs` sets no `event_loop_builder` and `main.rs`
   is a desktop argv `fn main()` — gate the argv/CLI path off Android and
   watch the cached-event-loop / wgpu→glow retry interaction on a second
   `resumed` (T736 §1.3 caveat).
4. **Platform gating so Android compiles at all:** cfg-gate the `rfd` call
   sites (no Android backend exists in rfd 0.15), MCP start and `ffplay`
   spawns (T736 §3, P0 step 4/8 above). `eframe` defaults pull glow etc.;
   confirm no desktop-only default breaks the Android cross-check.
5. **FFI/`unsafe` split (P1, T937 B2):** the crate is
   `#![forbid(unsafe_code)]` (`src/lib.rs:8`). Any JNI/FFI layer (SAF,
   clipboard, MediaStore) needs a separate FFI crate or a scoped allow —
   decide in P1, do not relax the crate-wide forbid implicitly.
6. **Storage paths from `AndroidApp` (P1, T937 B13):** settings/crash/
   projects resolution currently assumes `APPDATA`/`XDG_CONFIG_HOME`/`HOME`
   with a relative `.config/OpenEditor` fallback that can be unwritable on
   Android. Wire internal/cache/external dirs from the captured
   `AndroidApp` (another reason step 3 captures it in P0, not later).

## Prerequisites before any P0 build (T924 §5 — none satisfied locally yet)

- **Gradle wrapper — present, pinned (T1534):** `gradlew` +
  `gradle/wrapper/gradle-wrapper.properties` pin Gradle **8.14.3**, copied
  verbatim from `apps/mobile/android/`; no local Gradle install or
  `gradle wrapper` generation is needed (a first run downloads the
  `8.14.3-all` distribution named by `distributionUrl`). No Gradle run was
  made by T1534.
- **JDK 21** (matches CI `android.yml`; required by Gradle 8.14.3/AGP 8.13.0).
- **Android SDK:** `platforms;android-36`, `build-tools;36.0.0`,
  `platform-tools` (plus `emulator` + the API 36 `google_apis` x86_64 image
  for local smoke), licenses accepted.
- **NDK at the one pinned version** (step 3 above) + `ANDROID_HOME` /
  `ANDROID_NDK_HOME` env wired consistently (3-place agreement).
- **Rust toolchain** (pending decision — T1063 ran no cargo): rustup stable
  locally *or* CI-only P0; then `rustup target add aarch64-linux-android
  x86_64-linux-android`.
- **`cargo-ndk`** installed pinned (`cargo install cargo-ndk --locked`).
- **A physical arm64 device** with USB debugging (P0 exit criteria want
  emulator *and* device; wgpu-on-real-GPU is otherwise unverified).
- Disk headroom for SDK+NDK+emulator image+`target/` (T924 §5.A3).

Signing for release reuses the mobile contract above (four CI secrets →
`keystore.properties`; tag builds fail without them, debug builds work
keyless), but **not** the same `applicationId`: this skeleton installs as
`video.openeditor.android.alpha` (T1312). Per the T736 §8 / T1236 warning at
the top of this file, do not replace the shipped Capacitor app under
`video.openeditor.android` until replacement gates G0–G6 all pass (native
parity + the P2 media backend + gate G0's data-migration plan + identical
signing key + strictly greater `versionCode`); the swap itself is then a
one-line `applicationId` change back.
