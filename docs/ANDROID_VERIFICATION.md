# Android (Capacitor) verification checklist

Scope: the **Capacitor Android build of the web app** (`apps/mobile`,
`appId video.openeditor.android`, installed APK/AAB from the Android CI
workflow). This repo ships no separate native Kotlin/Swift apps; the
Capacitor build below is the only Android build verified here.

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

### Emulator verification runbook

Run this only **after** the signed release for the tag is published —
e.g. `android-v2.0.2`: the `android.yml` tag build creates a *draft*
release with `openreel-android-2.0.2-release.apk`/`.aab` +
`SHA256SUMS.txt` (signed builds only); publish that draft first and
confirm those assets are present. Then:

1. **Dispatch:** Actions → **Android Emulator Verification**
   (`.github/workflows/android-emulator.yml`, dispatch-only; API 36,
   Pixel 7 profile, `google_apis`/`x86_64`) → Run workflow with `tag` =
   `android-v2.0.2`. Explicitly override the workflow default
   (`android-v2.0.1`) — do not rely on it.
2. **Checksum (manual):** the download step runs
   `sha256sum -c apk/SHA256SUMS.txt 2>/dev/null || true` — non-fatal,
   output suppressed, and only the APK pattern is downloaded — so a
   green step is **not** checksum proof. Compare the downloaded APK's
   SHA-256 against the release `SHA256SUMS.txt` yourself and record the
   digest in the sign-off table before accepting the run.
3. **Evidence:** download artifact `android-emulator-evidence-android-v2.0.2`
   (uploaded `if: always()`, 7-day retention): `launch.png`,
   `offline-launch.png`, `editor-after-new-project.png`, `export-sheet.png`,
   `after-back.png`, `after-back2.png`, `window_dump*.xml`
   (`window_dump.xml`, `window_dump_editor.xml`,
   `window_dump_export_sheet.xml`, `window_dump_after_back.xml`,
   `window_dump_after_back2.xml`), `logcat.txt`, `offline-logcat.txt`.
   Judge each phase against its criteria — the script hard-fails on an
   empty pid, a missing tap target, or a sheet that stays open, but the
   second BACK is logged/warned only (see table):

   | Phase | Pass criteria |
   | --- | --- |
   | Install / launch | `adb install -r` succeeds, `video.openeditor.android` is listed, `.MainActivity` starts, pid non-empty; `launch.png` shows `MobileProjectHome` (Projects/New project), **not** the mobile-web blocker; no `FATAL`/`AndroidRuntime` in `logcat.txt` |
   | Offline cold start | Airplane mode on → force-stop → cold launch: pid returns, `offline-launch.png` shows home/editor, no `FATAL` in `offline-logcat.txt` (script hard-fails only on empty pid — check the PNG/log yourself); connectivity is restored afterwards |
   | New-project tap | `New project` found in `window_dump.xml` and tapped; pid still alive; `editor-after-new-project.png` shows the editor (script does not assert editor text — check visually) |
   | Export sheet | `Export` tapped from `window_dump_editor.xml`; `export-sheet.png` shows the sheet and `window_dump_export_sheet.xml` contains `Save to device` (script hard-fails if absent) |
   | BACK ×2 | BACK #1 (sheet open): `Save to device` absent from `window_dump_after_back.xml`, `after-back.png` shows editor, pid **survives** (both hard-fail in script). BACK #2 (bare editor): `after-back2.png` / `window_dump_after_back2.xml` show recents/home after save — reviewer-judged only: script merely logs the pid and warns on dump failure, so a green run alone is not BACK #2 proof |

   A green emulator run is real-WebView (tier 2+) evidence for the phases
   above; it does not replace the manual device pass below (import, touch,
   captions, export/share, save/reopen still need a real device).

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
| 2026-12-13 | `openreel-android-2.0.1-release.apk` (SHA256 `017cccc9…05 4ac` matches `SHA256SUMS.txt` in release `android-v2.0.1`); debug dispatch artifact `android-debug-2.0.1` | Pixel 7 emulation (Playwright, screenshot audit S02/S04); Android emulator API 36, Pixel 7 profile (CI run 49123995145) | Automated (local + CI) | PASS — local prod-bundle run: Capacitor-stub bypass shows `MobileProjectHome`, plain Android UA still blocked (2/2); S02 PASS screenshots (mobile home/templates/learn/detail/search, `ci-logs/screenshot-audit/02-mobile-home/`, 8 PNGs — emulation only, not a device pass) | MANUAL-ONLY (system picker unproven; S02 menu screenshot is not an import) | PASS in emulation (S03 run2, 28/0) + MANUAL-ONLY on device — S03 mobile editor PASS 28/0 (`03-mobile-editor/run2.log`, 4 tests passed; per-tool report 28 PASS / 0 FAIL) with first-run tour defect (T61) and All tools sheet defect (T62) fixed — verified in that emulation run, pending device re-verify (dev runs T122); S04 landscape dock FAIL on pre-fix screenshot `04-mobile-landscape/01-landscape.png` (F6 fixed in source, rerun T121 pending; T109 menu/ruler fixes also in source, pending re-verify) — see evidence table below | FAIL + MANUAL-ONLY — S14 FAIL: AI sheet translate leak (`14-mobile-ai-captions/01-ai-sheet.png`, sheet shifted/clipped with underlying editor leaking through) — T62 fix in source, dev rerun T132 pending re-verify; on-device captions unproven | FAIL + MANUAL-ONLY — S16 FAIL: 720p button outside viewport (`16-export-mobile-queue/`; tap timed out "element is outside of the viewport", queue panel not found in earlier rerun) — T64 footer+scroll fix in source, rerun T123 pending re-verify; T198 queue entry added; signed APK builds but encode/share on device unproven | MANUAL-ONLY | MANUAL-ONLY (unit tests pass; device gesture unproven) | MANUAL-ONLY | APK verified structurally: 1,863 entries, `assets/public` 894 files, `APK Sig Block 42` present, appId `video.openeditor.android` + version `2.0.1` in manifest. CI dispatch + signed tag builds SUCCESS. Emulator install/launch VERIFIED: run 49123995145 SUCCESS (API 36, Pixel 7 profile), artifact `android-emulator-evidence-android-v2.0.1` — screenshot shows MobileProjectHome rendered (Projects/New project/Record/AI edit/Templates/Drafts, bottom nav), logcat has no FATAL/AndroidRuntime. Screenshot audit 2026-12-13 (emulation, `ci-logs/screenshot-audit/`; updated T259): S02 PASS screenshots; S03 PASS 28/0 in run2 (tour T61 + AllTools T62 fixed and verified in that emulation run — pending device re-verify, dev runs T122); S04 FAIL landscape dock overflow on pre-fix capture (F6 fixed in source, rerun T121 pending; T109 menu/ruler fixes in source, pending re-verify); S14 FAIL AI sheet translate leak (T62 fix in source, dev rerun T132 pending); S16 FAIL 720p outside viewport (T64 footer+scroll fix in source, rerun T123 pending; T198 queue entry added); S01 FAIL Esc/skip on welcome (T191/T192 fixes in source, rerun T196 pending). F3 redundant-format-card fix also in tree, pending re-verify. "Fixed in source" = present in source, **not** verified until its named rerun passes; only S03's T61/T62 are verified (in emulation run2) so far. No feature below marked PASS on device evidence alone. |
| — pending | Electron `v2.0.2` (`.github/workflows/release.yml`): `OpenReel-2.0.2-x64.exe` (+ `OpenReel-*-x64.exe.blockmap`; draft release `v2.0.2` / workflow artifact `windows-installer`) | — pending | — pending | — pending | — pending | — pending | — pending | — pending | — pending | — pending | — pending | — pending |
| 2026-12-14 | `openreel-android-2.0.2-release.apk` (SHA256 `eb6fc47d4a78816f5686c0d38e8aa5b50d61099ebd564b423384c51970f84e0e` matches `SHA256SUMS.txt` in `ci-logs/android-2.0.2/SHA256SUMS.txt` — locally recomputed SHA-256 of `ci-logs/android-2.0.2/openreel-android-2.0.2-release.apk` equals that entry and the release asset digest; + `openreel-android-2.0.2-release.aab` SHA256 `682abf6ed1706cd1f69f29f1db60f07288914f5163f6289707aba1b41e31ee70` in the same file); build run 49193475871 attempt 3 SUCCESS; draft release `android-v2.0.2` id 481020362 status DRAFT (`draft=true`, `published_at=null`, not yet published) / workflow artifact `android-release-2.0.2` | Android emulator API 36, Pixel 7 profile (CI emulator run 49202682063; evidence `ci-logs/android-2.0.2/emulator3/`) | Automated (CI) | — pending (no Playwright gate result recorded for this row; emulator evidence below is tier 2+) | MANUAL-ONLY — emulator exercised the new-project tap only, no media import via the system picker | MANUAL-ONLY on device — emulator taps only, no touch timeline editing proven | MANUAL-ONLY — captions on device unproven | PARTIAL in emulator — export sheet opened with `Save to device` present (`window_dump_export_sheet.xml`); actual encode/share/save MANUAL-ONLY | MANUAL-ONLY — no kill/relaunch persistence pass on device (emulator BACK #2 landing on Projects is not a save/reopen proof) | PASS in emulator — BACK #1 closed the export sheet (`Save to device` absent from `window_dump_after_back.xml`, pid survived); BACK #2 dump shows Projects/recents (`window_dump_after_back2.xml`) | PASS in emulator — offline cold launch pid returned, `offline-launch.png` captured, no FATAL in `offline-logcat.txt` | Emulator run 49202682063 SUCCESS, ALL PHASES PASS (emulator3 evidence: install `Status: ok`, launch pid, offline launch, new-project tap, export sheet, BACK ×2; logcats have no FATAL EXCEPTION). Draft release 481020362 is DRAFT, not yet published — publish it and complete a real-device pass before calling any MANUAL-ONLY cell verified. |
| — pending | Tauri `tauri-v2.0.2` (experimental, `.github/workflows/tauri-desktop.yml`): NSIS `bundle/nsis/*.exe` + MSI `bundle/msi/*.msi` + raw `openeditor-desktop.exe` + `SHA256SUMS.txt` (draft release `tauri-v2.0.2` / workflow artifact `tauri-windows-x64`; exact NSIS/MSI filenames are bundler-generated — record as uploaded) | — pending | — pending | — pending | — pending | — pending | — pending | — pending | — pending | — pending | — pending | — pending |

> **2.0.2 placeholders (unverified):** the three rows above are sign-off
> placeholders only — every result cell is `— pending`, so no 2.0.2 build is
> verified by their presence. Before filling a row, verify the download
> against `SHA256SUMS.txt` where the workflow ships one (Android
> `android-v2.0.2` and Tauri `tauri-v2.0.2`): follow the emulator verification
> runbook (T313) above — publish/confirm the signed Android draft first, then
> manually compare the downloaded APK's SHA-256 against the release
> `SHA256SUMS.txt` and record the digest in the Build cell (a green emulator
> step alone is not checksum proof). The Electron `v2.0.2` workflow
> (`release.yml`) stages no `SHA256SUMS.txt` — only `OpenReel-*.exe` +
> `*.blockmap` — so record a locally computed SHA-256
> (`Get-FileHash <file> -Algorithm SHA256`) there instead of citing a release
> checksum entry.

### Screenshot-audit evidence (2026-12-13, `ci-logs/screenshot-audit/`; updated T259)

Emulation screenshots only — tier 1. They are **not** a manual device pass
(tier 3), and a working-tree fix being "in tree" is not verification until a
rebuilt artifact is re-captured. Actual PNGs present when this was written:

| Shot | Status | PNGs actually present now | Notes |
| --- | --- | --- | --- |
| S01 welcome / format picker (`01-welcome/`) | **FAIL — Esc/skip (fix in source, rerun T196 pending)** | `01-initial.png`, `21-before-skip-switch.png`, `24-before-esc.png`, `25-esc-after.png` (among the full welcome set) | After Esc, `25-esc-after.png` still shows the format picker (footer still reads "Press Esc to skip") — Esc/skip FAIL on captured evidence. T191/T192 fixes are in source; rerun T196 pending. Status: **fixed-in-source, pending re-verify — not verified.** |
| S02 mobile home (`02-mobile-home/`) | **PASS (screenshots)** | `03-templates-tab.png`, `04-learn-tab.png`, `05-projects-tab-back.png`, `06-new-project-menu.png`, `07-new-project-editor.png`, `08-templates-via-quick-card.png`, `09-template-detail.png`, `10-search-no-match.png` | Home/templates/learn/detail/search render in Pixel 7 emulation. Two defects in the same set: new-project menu overlap and editor-after-start-empty timeline label clip (Findings below). No `01-`/`02-` PNGs in this directory. |
| S04 mobile landscape (`04-mobile-landscape/`) | **FAIL (defect)** | `00-home-landscape.png`, `00b-new-project-menu-landscape.png`, `01-landscape.png` | `01-landscape.png` shows the tool dock overflowing the 390px-high landscape viewport: Effects clipped at the bottom edge, Find tool off-screen. `run-rerun.log` measured Effects bottom ≈394.98px and Find tool bottom ≈462.78px against a 390px viewport. F6 fixed in source (below), rerun T121 pending — **fixed-in-source, pending re-verify, not verified**. T109 menu/ruler fixes also in source, pending the same T121 rerun. |
| S03 mobile editor (`03-mobile-editor/`) | **PASS 28/0 (run2) — emulation only; pending device re-verify (dev runs T122)** | Root PNGs incl. `00-home.png`, `00b-new-project-menu.png`, `00c-first-run-tour.png`, `01-editor.png`, `01-preview-area.png`, `01-timeline-empty.png`, `02-edit-all-tools.png`, `10-all-tools-sheet.png`, `10b-all-tools-scroll-mid.png`, `10c-all-tools-scroll-bottom.png`, `11-alltools-*.png` (15 opened tiles), `20-timeline-after-tap.png`, `21-preview-after-play-tap.png`, `22-preview-canvas-tap.png` (+ `report.json`/`report.md`, `run2.log`) | `run2.log`: 4 tests passed; per-tool report counts 28 PASS / 0 FAIL (clip-dependent tiles render disabled on the empty project and are recorded BLOCKED in the report — not FAIL, but still need media to exercise). First-run tour defect (T61) and All tools sheet defect (T62) are fixed and **verified in this run2** (tour capture `00c-…`; All tools sheet + tiles open in `10-`/`11-alltools-*.png`) — superseding run1's "sheet did not open" FAIL. Tier 1 emulation only: **pending device re-verify (dev runs T122)** — do not read run2 as a device pass. |
| S14 mobile AI + captions (`14-mobile-ai-captions/`) | **FAIL — AI sheet translate leak (fix in source, dev rerun T132 pending)** | `00-home.png`, `00b-new-project-menu.png`, `00c-editor-empty.png`, `01-ai-sheet.png` (+ attempt/preview logs) | `01-ai-sheet.png` shows the AI sheet shifted/clipped (translate leak): sheet content is cut off at the left edge and the underlying "Start your project" card / timeline leaks around it. T62 fix is in source; dev rerun T132 pending. Status: **fixed-in-source, pending re-verify — not verified.** Earlier attempts also failed pre-capture (`ERR_HTTP_RESPONSE_CODE_FAILURE`, shot lock), but the captured sheet above is the current FAIL evidence. |
| S16 export mobile queue (`16-export-mobile-queue/`) | **FAIL — 720p outside viewport (fix in source, rerun T123 pending)** | `00-mobile-editor-empty.png`, `01-mobile-export-sheet.png`, `02a-mobile-editor-queue-entry-check.png` (+ `00-topbar.json`, `01-sheet-initial.json`, `rerun.log`) | 720p tap timed out ("element is outside of the viewport") and the export sheet itself is partially off-viewport in `01-mobile-export-sheet.png`; the earlier rerun also did not find the export-queue panel (`rerun.log`, 2 failed). T64 footer+scroll fix is in source, rerun T123 pending; T198 queue entry added in source. Status: **fixed-in-source, pending re-verify — not verified.** Device export/share stays MANUAL-ONLY. |

Emulator (tier 2+, real Android WebView): CI run **49123995145 SUCCESS**
(API 36, Pixel 7 profile) is already recorded in the sign-off row above —
install/launch of the `android-v2.0.1` artifact, `android-emulator-evidence`
artifact with a `MobileProjectHome` screenshot and clean logcat. That run
predates the F3/F6 fixes and the T61/T62, T64, T109, and T191/T192 fixes; it
does not verify any of them.

## Findings

Captured on the pre-fix build/screenshots above. Statuses are kept distinct:
"**fixed-in-source, pending re-verify**" means the change is present in source
but **not verified** — no rebuilt APK/emulator/dist-e2e re-capture of that fix
exists yet (named rerun task given per finding). "**Verified in emulation**"
is used only where a captured run already exercised the fix (S03 T61/T62 in
run2, tier 1) — still not a device pass. Do not promote any finding to PASS
until its named rerun passes (ideally tier 3, at minimum a fresh
emulator/dist-e2e screenshot set).

1. **Landscape dock overflow (S04) — FAIL on captured evidence; F6 fixed in
   source, rerun T121 pending (fixed-in-source, not verified); T109
   menu/ruler fixes also in source.** In `04-mobile-landscape/01-landscape.png`
   (844×390) the right-hand tool dock needs ≈68px per tool × 6 tools but has
   only 338px (`390 − 52` topbar): Effects is clipped and Find tool is below
   the fold (log: Find tool bottom ≈462.78px). F6 (`apps/web/src/components/editor/mobile/mobile-landscape.css`)
   changes the landscape dock buttons to shrink-to-fit (`flex: 1 1 0`, 2px
   padding/gap, 24px icon, 11px label, higher-specificity selector) with an
   `overflow-y:auto` scroll fallback only below ≈324px viewport height.
   **Pending (rerun T121):** re-capture S04 on the rebuilt build (emulator
   at minimum, device preferred), confirm all six dock tools are reachable,
   and re-check the T109 menu/ruler fixes in the same run. Until T121 passes
   this stays FAIL-on-capture / fixed-in-source, not verified.
2. **Redundant format card after "Start empty" (S02) — F3 fix in tree,
   pending re-verify.** In `02-mobile-home/07-new-project-editor.png` the
   editor still shows the "Start your project — Pick a format…" card
   (`EmptyProjectStart`) immediately after the user already picked
   "Start empty · Vertical · 9:16" from the new-project menu. F3
   (`apps/web/src/components/welcome/MobileProjectHome.tsx`) now calls
   `useOnboardingStore.markFormatChosen(createdProjectId)` after
   `createNewProject`, so the card hides only for that project; the unit
   test in `MobileProjectHome.test.tsx` was updated to assert the call
   order. **Pending:** re-capture the editor-after-start-empty flow and
   confirm the card no longer appears (unit test alone is not screenshot
   evidence).
3. **Editor-after-start-empty timeline label clip (S02) — OPEN.**
   In `02-mobile-home/07-new-project-editor.png` the empty-timeline label
   "Drag clips here to start your sequence" is struck through/clipped by
   the vertical playhead line at 0:00 (the playhead renders over the
   centred label text). Same empty-editor state recurs in the S16 captures
   (`00-mobile-editor-empty.png`). No fix for this is claimed in tree;
   re-check when (2) is re-captured.
4. **New-project menu overlap (S02) — OPEN.** In
   `02-mobile-home/06-new-project-menu.png` the open "New project" dropdown
   menu overlays the Templates quick-action card and the text beneath it
   (the Drafts/"See all" area is partially obscured behind the menu). The
   menu items remain tappable in the screenshot, but the covered content is
   not visible while the menu is open. A T109 menu fix is in source (see
   finding 1) but is unverified — status stays OPEN / fixed-in-source pending
   re-verify until the T121 rerun re-captures this menu; re-check then.
5. **Drafts heading in landscape compaction (S04; F6 note) — OPEN /
   re-verify with F6.** In `04-mobile-landscape/00-home-landscape.png`
   (844×390) the "Drafts" heading and "See all" link sit at the very bottom
   edge of the home content and are partially clipped by the bottom
   navigation bar — the landscape home needs compaction (or scroll padding)
   so the heading row is fully clear of the nav. The F6 diff in tree
   addresses the *editor* dock (finding 1); do not assume it fixes this
   home-screen heading. Confirm on the S04 re-capture, and fix the home
   landscape spacing if it persists. Re-check with the T109 ruler/landscape
   fixes on rerun T121 (in source, pending re-verify).

6. **Mobile editor tour + All tools sheet (S03; T61/T62) — PASS 28/0 in
   run2 emulation; device re-verify pending (dev runs T122).** Run1 recorded
   the All tools sheet (Edit) as FAIL ("sheet did not open"); in run2
   (`03-mobile-editor/run2.log`, 4 tests passed, per-tool report 28 PASS /
   0 FAIL) the All tools sheet and its tiles open (`10-all-tools-sheet.png`,
   `11-alltools-*.png`) and the first-run tour is captured
   (`00c-first-run-tour.png`). The T61 tour and T62 AllTools defects are
   therefore **fixed and verified in tier-1 emulation run2** — the only
   verified fixes in this list so far — but **pending device re-verify**
   (dev runs T122); clip-dependent tiles were disabled on the empty project
   (BLOCKED in the report, not FAIL) and still need media to exercise.
7. **AI sheet translate leak (S14; T62) — FAIL on captured evidence; T62 fix
   in source, dev rerun T132 pending (fixed-in-source, not verified).** In
   `14-mobile-ai-captions/01-ai-sheet.png` the AI sheet is shifted/clipped
   and the underlying editor leaks around it. **Pending:** dev rerun T132 —
   re-capture the AI sheet and confirm it is fully on-screen with no
   underlay leak before promoting this.
8. **Export 720p outside viewport + queue entry (S16; T64/T198) — FAIL on
   captured evidence; T64 footer+scroll fix in source, rerun T123 pending,
   T198 queue entry added (fixed-in-source, not verified).** The 720p tap
   timed out ("element is outside of the viewport") and the sheet is partly
   off-viewport in `01-mobile-export-sheet.png`; the earlier rerun also did
   not find the export-queue panel. **Pending:** rerun T123 — confirm 720p
   is reachable in-viewport (footer/scroll) and the T198 queue entry opens
   the queue panel.
9. **Welcome Esc/skip (S01; T191/T192) — FAIL on captured evidence; T191/T192
   fixes in source, rerun T196 pending (fixed-in-source, not verified).** In
   `01-welcome/25-esc-after.png` the format picker still shows after Esc
   (footer still reads "Press Esc to skip"). **Pending:** rerun T196 —
   confirm Esc and the skip control both dismiss the welcome picker.

Until each named rerun passes on a rebuilt artifact, the honest statuses
remain: gate/home **PASS in emulation only** (S02 screenshots + run
49123995145 launch), S01 welcome Esc/skip **FAIL (captured; T191/T192 in
source, rerun T196 pending)**, S03 mobile editor **PASS 28/0 in emulation
run2 (T61/T62 fixed and verified there; device re-verify dev runs T122
pending)**, landscape dock/timeline **FAIL (pre-fix S04 capture; F6 + T109
in source, rerun T121 pending)**, S14 captions/AI sheet **FAIL (translate
leak captured; T62 in source, dev rerun T132 pending)**, S16 export
**FAIL (720p outside viewport captured; T64 + T198 in source, rerun T123
pending)**, findings 2–3 **pending re-verify / OPEN** as above, and import,
timeline touch (on device), captions (on device), export/share,
save/reopen, back button, and offline launch **MANUAL-ONLY** on a real
device.
