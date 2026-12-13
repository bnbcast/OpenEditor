# Building OpenReel

OpenReel is a pnpm workspace (`apps/*`, `packages/*`, see `pnpm-workspace.yaml`)
with three build targets that share one web renderer:

- **Web** — `apps/web` (`@openreel/web`), the browser editor.
- **Desktop** — `apps/desktop` (`@openreel/desktop`), an Electron shell around
  the same renderer, built with `OPENREEL_DESKTOP=1`.
- **Android** — `apps/mobile` (`@openeditor/mobile`), a Capacitor shell around
  the same renderer, built with `OPENREEL_MOBILE=1`.

Current version everywhere (root, web, desktop, mobile `package.json`): **2.0.2**.

## Prerequisites

| Tool | Version | Needed for |
| --- | --- | --- |
| Node.js | 22 | everything (CI pins 22; the root `engines` floor of >=18 is not what CI/dev use) |
| pnpm | 11.7.0 (pinned via `packageManager` in root `package.json`) | everything |
| Git | any recent | cloning, tags |
| JDK 21 + Android SDK platform 36 / build-tools 36.0.0 | — | **only** local Android generation/build (see [Android](#android-capacitor-local)) |

Enable the pinned pnpm through Corepack (ships with Node 22):

```bash
corepack enable
corepack prepare pnpm@11.7.0 --activate   # optional; `packageManager` already pins it
pnpm --version                            # 11.7.0
```

CI does the equivalent with `pnpm/action-setup@v4` (reads `packageManager`) and
`actions/setup-node@v4` with `node-version: 22`. No JDK/Android SDK is needed for
web or desktop builds, locally or in CI — CI provisions Java 21
(`actions/setup-java@v4`, temurin) and the SDK
(`android-actions/setup-android@v4`, `platforms;android-36 build-tools;36.0.0`)
itself, only in the Android workflow.

## Install

```bash
pnpm install --frozen-lockfile   # exact command CI uses in every workflow
```

## Web

```bash
pnpm build:wasm   # once after a fresh clone: builds @openreel/core's FFT/WAV/beat .wasm
pnpm dev          # -> @openreel/web `vite` (http://localhost:5173)
pnpm build        # build:wasm + @openreel/web build (tsc --noEmit && vite build) -> apps/web/dist
pnpm preview      # serve the production build locally
```

- `pnpm build` at the root runs `build:wasm` for you; the filtered
  `pnpm --filter @openreel/web build` does not, which is why CI runs
  `pnpm build:wasm` as a separate step first.
- Deploy (Cloudflare Pages, `wrangler pages deploy dist --project-name=openreel`):
  `pnpm deploy` / `pnpm deploy:preview` at the root.

## Desktop (Electron)

All commands from the repo root, filtered to `@openreel/desktop`:

```bash
pnpm --filter @openreel/desktop dev            # predev builds the renderer, then tsup --watch + electron .
pnpm --filter @openreel/desktop build          # build:renderer (OPENREEL_DESKTOP=1 web build) + build:main (tsup)
pnpm --filter @openreel/desktop pack           # fetch:ffmpeg + build + electron-builder --dir  (unpacked app, no installer)
pnpm --filter @openreel/desktop dist           # fetch:ffmpeg + build + electron-builder        (installers)
```

- `pack` produces the unpacked app directory (e.g. `apps/desktop/release/win-unpacked/`);
  `dist` produces installers per `apps/desktop/electron-builder.yml` (Windows NSIS x64,
  macOS dmg/zip arm64+x64, Linux AppImage/deb x64), named `OpenReel-<version>-<arch>.<ext>`
  under `apps/desktop/release/` (gitignored).
- `fetch:ffmpeg` downloads the per-platform ffmpeg sidecar into
  `apps/desktop/resources/bin/` (gitignored binaries; see `MANIFEST.json` there).
  `build:main` also builds the native plughost/vst3host helpers and prepares the
  aurora native module before running `tsup`.
- **CI does not call `pnpm dist`.** `release.yml` runs the same steps explicitly on
  `windows-latest`: `pnpm build:wasm`, `fetch:ffmpeg`, web build with
  `OPENREEL_DESKTOP=1` set at the step level, `build:main`, then
  `pnpm exec electron-builder --win nsis --x64 --publish never` from `apps/desktop`.

## Desktop (Tauri, experimental)

`apps/desktop-tauri` is a parallel Tauri shell around the same renderer.
**Electron (`apps/desktop`) remains the canonical desktop app until Tauri
reaches parity** — see `docs/TAURI_RELEASE.md` for the full release guide,
parity status, and rollback. No local Rust toolchain is needed (Cargo is
absent locally by design): GitHub builds it on `windows-latest`, provisioning
Node 22/pnpm and Rust stable (`x86_64-pc-windows-msvc`) itself. Both Tauri
workflows currently use `pnpm install --no-frozen-lockfile` until the root
lockfile is regenerated with `apps/desktop-tauri` included.

| Trigger (`.github/workflows/tauri-desktop.yml`, "Tauri Desktop (Rust)") | Result |
| --- | --- |
| `workflow_dispatch` from a branch, `release=false` (default) | Build only; uploads workflow artifact `tauri-windows-x64` (7-day retention), no draft release. |
| Same dispatch with `release=true` | Warning only — draft creation is a no-op from a non-tag ref; dispatch from a `tauri-v*` tag instead. |
| Push of a `tauri-v*` tag, or dispatch with `release=true` from that tag ref | Build, create/reuse a **draft** GitHub release for the tag, and upload assets to it. Publishing is always manual. |

- **Gate:** `.github/workflows/tauri-check.yml` ("Tauri Check (Rust)", push to
  `main` when Tauri paths change, plus manual dispatch) mirrors the build setup
  without bundling, then runs `cargo test` (must pass) and report-only
  `cargo clippy --all-targets` (no `-D warnings`). On failure it uploads the
  `tauri-cargo-logs` artifact.
- **Version bump:** before tagging `tauri-vX.Y.Z` (its own namespace,
  independent of Electron `v*`), set the same `X.Y.Z` in
  `apps/desktop-tauri/src-tauri/Cargo.toml` (`[package] version`),
  `apps/desktop-tauri/src-tauri/tauri.conf.json` (`version`),
  `apps/desktop-tauri/package.json`, and the repo-root `package.json`. The
  tag-push version guard checks all four and fails fast on a mismatch; it is
  skipped on `workflow_dispatch`, so check manually before dispatching from a
  tag with `release=true`. Example: `git tag tauri-v2.0.2`.
- **Sidecar/ffmpeg staging (automatic in CI):** `pnpm build:wasm`, then the
  renderer with `OPENREEL_DESKTOP=1 pnpm --filter @openreel/web build` ->
  `apps/web/dist` (the `frontendDist` target), then ffmpeg is fetched if
  missing (`pnpm --filter @openreel/desktop fetch:ffmpeg`) and copied from
  `apps/desktop/resources/bin/win32-x64/ffmpeg.exe` to the triple-suffixed
  `apps/desktop-tauri/src-tauri/binaries/ffmpeg-x86_64-pc-windows-msvc.exe`
  the bundler's `externalBin` requires. Icons are then generated
  (`pnpm exec tauri icon ../desktop/build/icon.png`, producing the required
  `icon.ico`) and the bundle built with
  `pnpm exec tauri build --bundles nsis,msi`. Draft assets: NSIS installer,
  MSI, raw exe, and `SHA256SUMS.txt`.
- **Unsigned:** like the default Electron Windows build, no signing secrets
  are wired up, so SmartScreen will likely warn ("Windows protected your
  PC" -> **More info -> Run anyway**, from a release page you trust). There is
  no updater feed; updates are manual downloads from newer `tauri-v*`
  releases.

## Android (Capacitor, local)

Config lives in `apps/mobile/capacitor.config.ts`: `appId video.openeditor.android`,
`webDir ../web/dist` (i.e. Capacitor copies `apps/web/dist`). The mobile package
(`@openeditor/mobile`) exposes `sync`, `open:android`, and `run:android` scripts.

The generated native project (`apps/mobile/android/`) is **not** regenerated by CI —
`android.yml` syncs into it as-is. If it is absent on your machine, generate it once
(this is the only step that needs JDK 21 + Android SDK 36 installed locally, for the
Gradle build that follows):

```bash
# from apps/mobile, one time only, if apps/mobile/android is missing:
pnpm exec cap add android
```

Then build exactly as CI does — mobile-mode web build first, sync, Gradle:

```bash
# 1. Web bundle in mobile mode (from repo root; PowerShell: $env:OPENREEL_MOBILE="1" first)
OPENREEL_MOBILE=1 pnpm --filter @openreel/web build

# 2. Sync into the Capacitor project (from apps/mobile)
pnpm exec cap sync android        # same as: pnpm --filter @openeditor/mobile sync

# 3. Gradle debug build (from apps/mobile/android; use gradlew.bat on Windows)
./gradlew assembleDebug
# -> apps/mobile/android/app/build/outputs/apk/debug/app-debug.apk
```

Release variant locally (same Gradle invocation CI uses for signed releases):

```bash
./gradlew bundleRelease assembleRelease
# -> .../outputs/apk/release/app-release.apk and .../outputs/bundle/release/app-release.aab
```

### Signing (local)

The generated project's `app/build.gradle` reads `apps/mobile/android/keystore.properties`
with these keys (CI writes this file from secrets; see below):

```properties
storeFile=<path to your .keystore file>
storePassword=<keystore password>
keyAlias=<key alias>
keyPassword=<key password>
```

`keystore.properties`, `*.keystore`, and `*.jks` are gitignored — **never commit
them**. In CI, signing is optional: if any of the `ANDROID_KEYSTORE_BASE64`,
`ANDROID_KEY_ALIAS`, `ANDROID_KEYSTORE_PASSWORD`, `ANDROID_KEY_PASSWORD` secrets is
missing, the workflow warns and falls back to a debug build instead of failing.

## CI workflows

| Workflow | Triggers | What it does |
| --- | --- | --- |
| `.github/workflows/ci.yml` ("CI") | push/PR to `feat/ios-app`, `main` | Ubuntu: typecheck, i18n checks, lint, `build:wasm`, `pnpm test`; then `pnpm build`; perf smoke (bundle budgets + `perf:gate`); Playwright e2e in 10 shards on pinned `ubuntu-24.04`. All installs use `--frozen-lockfile`. |
| `.github/workflows/desktop-readiness.yml` ("Desktop Readiness") | push/PR with desktop path filters, `workflow_dispatch`, weekly schedule (Tue 04:41 UTC) | Typecheck + unit tests on macOS/Linux/Windows; real-Electron + ffmpeg suites on macOS; `windows-release-check` job (manual only) builds the Windows installer and smoke-tests it. |
| `.github/workflows/release.yml` ("Release Desktop (Windows)") | `v*` tags, `workflow_dispatch` | Windows desktop installer on `windows-latest`. Manual run: workflow artifact only, nothing published. Tag: uploads to a **draft** GitHub release. Unsigned unless `WIN_CSC_LINK` + `WIN_CSC_KEY_PASSWORD` secrets are set. |
| `.github/workflows/android.yml` ("Android") | `android-v*` tags, `workflow_dispatch` (choose `debug`/`release`) | Capacitor build on Ubuntu with JDK 21 + SDK 36: `OPENREEL_MOBILE=1` web build, `cap sync android`, Gradle. Manual run: workflow artifact only. Tag: release build uploaded to a **draft** GitHub release. |
| `.github/workflows/perf-gate.yml` ("Perf Gate") | weekly schedule, `workflow_dispatch` | Web perf tests + desktop perf budgets (macOS). Not a required check. |

## Releasing (tags)

Two independent tag namespaces; push either or both. Both flows create a **draft**
GitHub release and upload artifacts to it — publishing is always a manual review
step afterwards, nothing goes public automatically.

**Desktop** — tag must match the version in `apps/desktop/package.json` (CI fails
otherwise), e.g. for the current version:

```bash
git tag v2.0.2
git push origin v2.0.2
```

`release.yml` creates the draft, builds on `windows-latest`, and uploads
`OpenReel-*.exe`, `*.blockmap`, and `latest*.yml` to it.

**Android** — tag must be `android-vX.Y.Z` (the part after `android-v` must match
`^[0-9]+\.[0-9]+\.[0-9]+$`; the workflow errors otherwise). The tag value becomes
the version name; the version code is the workflow run number:

```bash
git tag android-v2.0.2
git push origin android-v2.0.2
```

`android.yml` builds the release variant (signed only if all four
`ANDROID_KEYSTORE_*`/`ANDROID_KEY_*` secrets are set, debug fallback otherwise),
stages `openreel-android-2.0.2-release.apk` / `.aab` + `SHA256SUMS.txt`, and a
separate publish job uploads them to a draft release for the tag.

## Troubleshooting

### `pnpm install --frozen-lockfile` fails ("lockfile is not up to date")

CI always installs with `--frozen-lockfile`, so any `package.json` change must come
with a regenerated lockfile. Regenerate locally with a plain install (no
`--frozen-lockfile`), inspect the diff, and commit `pnpm-lock.yaml`:

```bash
pnpm install            # updates pnpm-lock.yaml
git add pnpm-lock.yaml  # commit it with the package.json change
```

### `OPENREEL_DESKTOP` vs `OPENREEL_MOBILE`

Both are read only by `apps/web/vite.config.ts` at web-build time; they select how
the shared renderer is bundled. Build the web app **once per target**, with exactly
one mode set:

| Mode | Effect | Used by |
| --- | --- | --- |
| _(unset)_ | Base `/`; full web bundle including the ffmpeg.wasm fallback | `pnpm dev`, `pnpm build`, `pnpm deploy` |
| `OPENREEL_DESKTOP=1` | Base `./` with relative asset URLs; ffmpeg.wasm cores stripped from the bundle (desktop uses the native ffmpeg sidecar instead); desktop chunking/preload optimizations | `pnpm --filter @openreel/desktop build:renderer` (and `dev`/`pack`/`dist` via it) |
| `OPENREEL_MOBILE=1` | Base `./` with relative asset URLs for the Capacitor WebView; ffmpeg.wasm kept | Android workflow and the local Android build above |

Symptoms of the wrong mode: a desktop/Android build that requests assets from the
server root (`/assets/...` 404s inside `app://`/WebView -> base path wrong), or a
desktop bundle that still carries the multi-MB wasm ffmpeg cores (-> built without
`OPENREEL_DESKTOP=1`).

Windows note: the inline `VAR=1 command` form used in the desktop `build:renderer`
script (and shown above) is POSIX-shell syntax and does not work in `cmd.exe` or
PowerShell — this is why `release.yml` sets `OPENREEL_DESKTOP` at the step level.
On Windows use Git Bash for those commands, or set the variable for the session:

```powershell
$env:OPENREEL_DESKTOP = "1"
pnpm --filter @openreel/web build
Remove-Item Env:OPENREEL_DESKTOP
```
