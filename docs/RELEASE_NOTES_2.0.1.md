# OpenReel 2.0.1 — GitHub release bodies (draft)

> Maintainer note (not part of either release body): copy Body 1 into the
> `v2.0.1` GitHub release and Body 2 into the `android-v2.0.1` GitHub
> release. Before publishing, confirm the uploaded asset names match the
> lists below — the workflows are the source of truth
> (`.github/workflows/release.yml` for Windows, `.github/workflows/android.yml`
> for Android). In particular, do not rename a `-debug.apk` asset to
> `-release.apk`; if the Android upload contains a debug asset, the
> debug-fallback caveat in Body 2 must stay prominent.

---

## Body 1 — GitHub release `v2.0.1` (Windows desktop)

# OpenReel 2.0.1 — Windows desktop

OpenReel 2.0.1 for Windows (64-bit). This is a fork-of-OpenReel build with
analytics/telemetry removed and automatic update checks disabled.

## Download

| Asset | What it is |
| --- | --- |
| `OpenReel-2.0.1-x64.exe` | Windows x64 NSIS installer — this is the file to download and run |
| `OpenReel-2.0.1-x64.exe.blockmap` | Differential/blockmap metadata generated alongside the installer — not a standalone installer; do not run it on its own |

## Unsigned build — Windows SmartScreen

This Windows build is **unsigned** (no Authenticode certificate was used to
sign the installer). Windows SmartScreen will therefore likely show a
“Windows protected your PC” warning on first launch. That warning is
expected for an unsigned build; it does not mean the download is corrupt.

- Only continue if you downloaded `OpenReel-2.0.1-x64.exe` from this release
  page.
- Click **More info**, then **Run anyway** to proceed with the installer.
- If you did not expect this file, do not run it.

## Install instructions

1. Download `OpenReel-2.0.1-x64.exe` from the assets above.
2. Double-click the installer.
3. If SmartScreen appears, click **More info → Run anyway** (see the
   unsigned-build note above).
4. Follow the installer prompts to complete setup, then launch OpenReel
   from the Start menu / desktop shortcut.

Updates for this fork are manual: the app does not poll for new versions on
launch (see “Privacy hardening” below). Download a newer installer from
GitHub Releases when one is available and run it to update.

## Privacy hardening in this fork

- **Analytics/telemetry removed.** The PostHog analytics SDK is no longer
  loaded or configured: `track()` / `identify()` in the web app are
  deliberate no-ops, and no usage events (such as project created/opened/
  exported) are collected or sent to an analytics host. No analytics keys
  are configured in this build, and the shipped `.env.example` warns
  against adding any `VITE_PUBLIC_*` analytics keys.
- **No upstream update polling.** Automatic update checks are disabled and
  no update publish feed is configured, so this build never checks or
  installs updates from the upstream OpenReel release channel. The
  `.blockmap` asset is installer metadata only; it does not make the app
  check for updates.

## License and credit

OpenReel is free and open-source software released under the **MIT
License** (see `LICENSE` in the repository). This build is a fork of
OpenReel; original OpenReel work is © Augustus Otu and Contributors.
Bundled third-party components (for example the ffmpeg sidecar binaries)
remain under their own licences, with attribution shipped with the app.

---

## Body 2 — GitHub release `android-v2.0.1` (Android)

# OpenReel 2.0.1 — Android

OpenReel 2.0.1 for Android, distributed as a sideloadable APK (plus an
Android App Bundle for developers / store submission). This is a
fork-of-OpenReel build with analytics/telemetry removed.

## Download

| Asset | What it is |
| --- | --- |
| `openreel-android-2.0.1-release.apk` | Android APK — the file to sideload onto a phone or tablet |
| `openreel-android-2.0.1-release.aab` | Android App Bundle — for developers / Play submission; it cannot be installed directly on a device |
| `SHA256SUMS.txt` | SHA-256 checksums for the APK/AAB assets in this release, for verifying an intact download |

## Requirements

- **Android 10 or later.**
- **An up-to-date Android WebView.** The editor runs inside the system
  WebView, so update **Android System WebView** / **Chrome WebView** in
  the Play Store before installing, and again if the app opens blank or
  export behaves unexpectedly. WebView features vary by device and
  version; an out-of-date WebView is the first thing to rule out.

## Install instructions (sideload the APK)

1. (Optional, recommended) Download `SHA256SUMS.txt` with the APK and
   verify the APK’s checksum before installing, e.g.
   `sha256sum -c SHA256SUMS.txt` on a computer.
2. Download `openreel-android-2.0.1-release.apk` onto the device (or copy
   it over from a computer).
3. Allow installs from your download source: Android blocks APK installs
   by default. Go to **Settings → Apps → Special app access → Install
   unknown apps**, select the browser or file manager you downloaded the
   APK with, and enable **Allow from this source**. (Menu wording varies
   slightly by Android version and device maker.)
4. Open the downloaded APK and tap **Install**, then open OpenReel from
   the launcher.
5. You can turn the “Install unknown apps” allowance back off afterwards.

Sideloaded APKs do not update through the Play Store. To update, download
the APK from a newer GitHub release and install it manually. If an
existing differently-signed install is present, Android may refuse an
in-place upgrade — back up any projects you care about before changing
installs.

## Signing note — read the asset name (debug-fallback caveat)

The Android release workflow builds a **release** variant only when the
release-signing secrets are configured; if signing material is missing it
warns and **falls back to a debug build** instead of failing.

- Assets named `openreel-android-2.0.1-release.apk` /
  `openreel-android-2.0.1-release.aab` are the release-variant assets
  listed above. This note makes no claim about a specific signing
  identity or keystore.
- If the asset you downloaded is instead named
  `openreel-android-2.0.1-debug.apk`, it is a **debug-signed fallback
  build**, not a signed release: treat it as a test/sideload build only,
  and do not expect it to upgrade a release-signed (e.g. Play-installed)
  copy of the app. Check the exact asset name on the release page before
  installing.

## Feature notes on Android

- **Export: use H.264 MP4 at 1080p or lower as the reliable default.**
  Export paths depend on WebView/WebCodecs support, which varies by
  device and WebView version. H.264 MP4 up to 1080p is the recommended
  setting for successful, reasonably quick exports on phones; higher
  resolutions and other codecs may be slower, unavailable, or fail on
  some devices. Try a short export first to validate your device/WebView
  combination before committing to a long timeline.
- Keep the app in the foreground with the screen on during export;
  backgrounding or locking the device mid-export can interrupt it.
- The editor runs in the installed app’s WebView — use the APK rather
  than expecting the desktop/browser editor experience in a mobile
  browser.

## Privacy note

As with the desktop build, analytics/telemetry are removed in this fork:
no analytics SDK is configured and no usage events are collected or sent
to an analytics host; standard editing happens on the device.

## License and credit

OpenReel is free and open-source software released under the **MIT
License** (see `LICENSE` in the repository). This build is a fork of
OpenReel; original OpenReel work is © Augustus Otu and Contributors.
