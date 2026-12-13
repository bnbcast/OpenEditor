# Android (Capacitor) verification checklist

Scope: the **Capacitor Android build of the web app** (`apps/mobile`,
`appId video.openeditor.android`, installed APK/AAB from the Android CI
workflow). This is not the separate native Kotlin/Swift apps described in
[`MOBILE-PARITY.md`](MOBILE-PARITY.md) and
[`MOBILE-OFFLINE.md`](MOBILE-OFFLINE.md) — those docs and their guardrails
(`scripts/check-mobile-offline.mjs` etc.) do not verify this build.

Verification has three tiers, and the table below says plainly which tier
covers each feature:

1. **Playwright mobile project** (`mobile-pixel`, Pixel 7 emulation) and unit
   tests — automated, runs in a desktop-class browser.
2. **CI Android workflow artifact** — the Android workflow
   (`.github/workflows/android.yml`) builds the APK/AAB. That proves the
   native project builds and can be installed; it does **not** prove any
   feature works at runtime.
3. **Manual device pass** — a person installs the artifact on a real device
   (or emulator with a real Android WebView) and performs the steps. Anything
   marked **manual-only** has no automated coverage today; do not read the
   desktop Playwright projects (`gpu` / `fallback-*`, 1600×900) as evidence
   for it.

Record every manual pass in the sign-off table at the bottom. A build is not
"verified on Android" because tier 1 or 2 passed.

## Automated gate test (tier 1)

`apps/web/e2e/mobile/android-ui.spec.ts` (project `mobile-pixel` in
`apps/web/playwright.config.ts`; the desktop projects ignore `e2e/mobile/`):

- **With** a Capacitor stub (`window.Capacitor.getPlatform() === "android"`,
  `isNativePlatform() === true`, installed via `addInitScript` *before* the
  first navigation — the entry point reads it synchronously): the
  mobile-web blocker is absent and `MobileProjectHome` is shown
  (`.mobile-project-home[data-platform="android"]`, "Projects" heading,
  "New project" button).
- **Without** the stub (plain Pixel 7 Android UA): the blocker **is** shown
  ("Edit on a computer…" heading, App Store / Google Play links, no home, no
  canvas). This is the regression guard against letting any mobile browser
  into the editor.

Run it (from `apps/web`, dependencies installed; Playwright's `webServer`
config starts Vite itself):

```sh
pnpm exec playwright test --project=mobile-pixel android-ui.spec.ts
```

In CI (`.github/workflows/ci.yml`, `e2e` job) the duration-balanced shard
planner (`apps/web/e2e/shard-plan.mjs`) lists every project, so the
`mobile-pixel` tests are assigned to one shard; shards the planner assigns
no `mobile-pixel` test run none of them (see `planGrep` in
`playwright.config.ts`).

Limits of tier 1, stated honestly: Pixel 7 emulation is Chrome with a mobile
UA/viewport/touch — it is **not** an Android WebView, and the stub provides
only the two Capacitor methods the gate reads. Real Capacitor plugins
(camera/filesystem picker, share, app back-button, splash/status bar) are
absent in the browser, so nothing exercised through them is covered.

## CI build artifact (tier 2)

Get the APK from the Android workflow run (manual `workflow_dispatch` with
`debug`/`release`, or an `android-vX.Y.Z` tag for release):

- Workflow artifact `android-<variant>-<version>/` containing
  `openreel-android-<version>-debug.apk` (debug), or
  `openreel-android-<version>-release.apk` / `.aab` (release), plus
  `SHA256SUMS.txt`. Confirm the exact names in the workflow file — it is the
  source of truth if it changes.
- Check the job log for the resolved variant: a release build without the
  `ANDROID_KEYSTORE_*` / `ANDROID_KEY_*` secrets warns and falls back to a
  debug build. Record which one you actually installed (tier 2 passing on a
  debug fallback is not a signed-release verification).
- Install with `adb install <apk>` (device USB debugging) or by copying the
  APK to the device and allowing installs from that source.

## Feature checklist

| Feature | Automated evidence | CI artifact proves | Manual device — **manual-only** unless stated |
| --- | --- | --- | --- |
| Native gate / mobile home | Playwright `mobile-pixel` spec above; unit tests `MobileBlocker.test.tsx`, `MobileProjectHome.test.tsx` | Build only | Launch installed app: blocker must **not** appear, home shows; same build in a plain mobile browser must still show the blocker |
| Import media | Unit only (`MobileProjectHome.test.tsx` mocks the picker/`importMedia`); desktop e2e import helpers run at 1600×900 | Build only | **Manual-only:** system picker, permissions, scoped-storage media, large files (see §1) |
| Timeline touch editing | None for touch (desktop mouse e2e is not touch evidence) | Build only | **Manual-only:** taps, drags, pinch/scroll conflict with the WebView (see §2) |
| Captions | Desktop e2e only (`transcript.spec.ts`, `captions-broadcast.spec.ts`, `text-graphics-ui.spec.ts` at 1600×900) | Build only | **Manual-only:** caption panel usable at phone size, keyboard, export (see §3) |
| Export & share | Desktop e2e export specs (Chrome/WebCodecs, desktop projects) | Build only | **Manual-only:** Android share sheet / saved file playable, backgrounding during export (see §4) |
| Project save / reopen | Unit only (`MobileProjectHome.test.tsx`: preserve-before-replace, draft cards, mocked); the Playwright spec only shows the (empty) home mounts | Build only | **Manual-only** for real persistence: kill/relaunch, storage eviction (see §5) |
| Android back button | None (needs the real `@capacitor/app` plugin; a browser stub cannot fire `backButton`) | Build only | **Manual-only:** modal → route → save-then-recent → exit priority (see §6) |
| Offline launch | None (Playwright serves from a local dev server; the stub has no service worker / native origin) | Build only | **Manual-only:** airplane-mode cold launch from the installed app (see §7) |

### 1. Import

- [ ] New project → "Choose videos and photos…" opens the system picker;
      granting photo/video permission imports a video and a photo into a new
      project and lands in the editor.
- [ ] Cancelling the picker is harmless (still on home, no empty project).
- [ ] Denying permission shows a recoverable error, not a stuck spinner.
- [ ] A large/long clip imports without the app being killed; reopening the
      draft still shows the media (proxies/thumbnails may regenerate — note
      how long that takes).

### 2. Timeline touch

- [ ] Tap a clip to select it; drag to move/trim with a finger — edges are
      grabbable at phone size and do not fight page scroll.
- [ ] Horizontal timeline scroll/pinch-zoom works without scrolling the
      whole page; the playhead follows scrubbing by touch.
- [ ] No hover-dependent controls are unreachable by touch; menus tapped
      open stay on screen (not under the status bar / gesture area).
- [ ] Rotate to landscape and back: layout adapts, no clipped panels.

### 3. Captions

- [ ] Open Text & captions on the imported clip; import/generate captions
      (use an SRT/VTT or transcript fixture with known cues).
- [ ] Cue text is editable with the on-screen keyboard without the keyboard
      covering the field being edited; cues appear on the program monitor
      at their times.
- [ ] Export with captions (burn-in and/or sidecar as the export dialog
      offers) and play the result back: captions present and in sync.

### 4. Export & share

- [ ] Export a short timeline to MP4; the file is saved where the UI claims
      (device storage) and plays in the device gallery/player.
- [ ] Share from the app: the Android share sheet opens and the target app
      receives the exported file/video.
- [ ] Background the app / lock the screen mid-export and return: export
      either completes or fails recoverably — no silent loss, no frozen UI.
- [ ] A failed export (e.g. storage full) surfaces an error and leaves the
      project open and editable.

### 5. Project save / reopen

- [ ] Make an edit, leave to the Projects home: the draft appears with a
      thumbnail and "Edited …" time; reopening it restores the edit.
- [ ] Force-stop the app (Settings → Apps → Force stop) and relaunch:
      drafts survive; reopening still restores the project.
- [ ] Start a second project from home: the first project's work is not
      overwritten (it remains listed and openable).
- [ ] Note any case where WebView storage eviction / "clear cache" loses a
      draft — record it as a finding, do not silently accept it.

### 6. Android back button

Expected priority (from `useAndroidBackButton`, verify it matches the build
you installed — if the hook is absent or changed, record actual behaviour):

- [ ] With a modal/dialog open: back closes it and stays in place.
- [ ] On a non-welcome, non-editor route: back goes to the welcome/home.
- [ ] In the editor: back force-saves, then goes to recents; if the save
      fails it stays in the editor (work not silently dropped). Editing
      after returning confirms the saved state was kept.
- [ ] On the welcome/home route: back exits the app.
- [ ] Gesture-back and 3-button-navigation back both behave the same.

### 7. Offline launch

- [ ] Enable airplane mode (no Wi-Fi/cellular), force-stop the app, and
      cold-launch from the launcher: the app opens to home/editor offline.
- [ ] Reopen a saved draft offline (§5) and play the timeline (already
      imported media must not require the network).
- [ ] Confirm the app makes no blocking network attempt on launch (no
      endless spinner, no hard failure). Restoring connectivity afterwards
      causes no duplicate project or lost draft.

## Sign-off record

Fill one row per tested build. "Manual" rows above are pass/fail per device —
a feature with no manual row filled is **not verified**, whatever CI says.

| Date | Build (artifact name + SHA256SUMS entry) | Device / Android / WebView version | Tester | Gate (Playwright) | Import | Timeline touch | Captions | Export/share | Save/reopen | Back button | Offline launch | Notes / findings |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| | | | | | | | | | | | | |
