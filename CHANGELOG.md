# Changelog

All notable changes to this fork are documented here.

## [2.0.2] - 2026-12-14

### Tauri (experimental)

- **Tauri Rust shell (experimental):** parallel Tauri 2 shell in
  `apps/desktop-tauri` with its own `tauri-v*` draft-release workflow.
  Electron (`apps/desktop`) remains the canonical desktop app until Tauri
  reaches parity; see `docs/TAURI_RELEASE.md`.

### Android / mobile

- **Android intake / export fixes:** share-intent intake, MediaStore export
  save, and settings deep-link fixes, plus phone-shell fixes for larger
  screens.
- **Mobile sheet fixes:** fixes to the mobile sheets (queue/export delivery
  and related phone UI).

### Desktop (Electron)

- **Lifecycle / mic / MCP fixes:** desktop lifecycle fail-open handling,
  microphone permission fixes, and MCP shutdown fixes.

## [2.0.1] - 2026-12-13

Fork release based on OpenReel v2.0.1 (upstream snapshot `Augani/openreel-video @ d6bbac4`, MIT), security-audited and hardened for self-hosted use.

### Fork hardening / security

- **Telemetry / phone-home removed:**
  - Desktop crash reporter is now local-only (console logging); it no longer POSTs error reports to an external server (`api.openreel.video/crash`).
  - PostHog analytics removed from the web app.
  - Desktop auto-updater disabled in code (`updatesEnabled = false`) — installs no longer poll the upstream release feed.
  - Cloud defaults changed to self-host; no upstream cloud endpoint is assumed.
- **Remote-code fallbacks removed:** no `esm.sh` fallback loading of remote modules.
- **Motion code expressions off by default:** project-file-controlled expressions (compiled via `new Function`) do not execute on open; see Known limitations.

### Cleanup

- Deleted unused stacks from the upstream tree: `apps/image`, the agent-runner, and the Claude workflows (plus related Claude review scripts/labels).

### Android

- New Capacitor shell in `apps/mobile` (`appId: video.openeditor.android`, app name "OpenEditor", `webDir: ../web/dist`) wrapping the web editor, with an Android CI workflow (`.github/workflows/android.yml`).
- **Own phone UI gate fix:** the mobile-web blocker and the phone-editor gate now recognise the native shell — plain mobile browsers are still blocked, but the installed app shows its own phone UI (`MobileProjectHome` / phone editor). Service-worker registration is skipped inside the APK.
- **Android platform detection alongside `window.openreel`:** the `window.openreel.platform === "desktop"` check is complemented by Capacitor platform detection (`window.Capacitor.getPlatform() === "android"`), so the Android shell is treated as a distinct native-mobile platform, not desktop or web.
- **Export delivery:** on native mobile, exports stream to an OPFS temp file, are copied to the app Cache (`exports/<filename>`) via Capacitor Filesystem on close, and are offered on the Android share sheet (best-effort) — bypassing the browser save dialog / anchor download.
- **Back button:** hardware/gesture back follows modal → home → editor force-save-then-recents (stays in the editor if the save fails) → exit from home; backgrounding the app also force-saves, and the splash screen is hidden on native launch.

### Desktop CI

- Windows-only, unsigned release workflow (`.github/workflows/release.yml`): builds the NSIS x64 installer on `windows-latest`, uploads a workflow artifact on manual runs, and stages a **draft** GitHub release on `v*` tags. No publish feed, no macOS signing/notarisation flow. Builds are unsigned unless the optional `WIN_CSC_LINK` / `WIN_CSC_KEY_PASSWORD` secrets are set.

### Known limitations

- **Unsigned Windows executable:** installers are not code-signed by default, so Windows SmartScreen will warn on first run ("unknown publisher").
- **Debug-signed APK fallback:** Android release builds require the `ANDROID_KEYSTORE_*` / `ANDROID_KEY_*` secrets; if any keystore secret is missing, the Android workflow warns and falls back to a debug-signed APK instead of a signed release build (not store-ready).
- **CDN model loaders (phase 2):** some on-device model loaders still fetch from CDNs (e.g. MediaPipe face-landmarker model/WASM in multicam face reactions) and are not yet bundled for fully offline use.
- **Motion code expressions are opt-in:** code expressions are disabled unless trusted app chrome sets `globalThis.__OPENREEL_ALLOW_CODE_EXPRESSIONS = true`; project files alone cannot enable them.
