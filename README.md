# OpenEditor

A free, open-source video editor for Windows, Android, and the web — forked
from [OpenReel Video](https://github.com/Augani/openreel-video) (MIT) and
hardened for self-hosting: no telemetry, no account, no watermarks, no
upstream phone-home.

- **Windows desktop app** — native Electron build with hardware-accelerated
  FFmpeg export (H.264/HEVC/ProRes), multi-track timeline, keyframes,
  captions, effects, and audio tools.
- **Android app** — Capacitor shell (`apps/mobile`, `video.openeditor.android`)
  running the same editor with a phone-first UI: projects home, touch
  timeline (pinch zoom, centered playhead), tool dock, bottom sheets for
  captions/AI/export, hardware back-button handling.
- **Web editor** — the same codebase in any modern desktop browser
  (WebCodecs/WebGPU), projects and media stay on your device.

## Downloads

See the [latest GitHub Release](https://github.com/bnbcast/OpenEditor/releases/latest).
When 2.0.2 is published, its assets there will be named:

- Windows: `OpenReel-2.0.2-x64.exe` (tag `v2.0.2`) — unsigned build, so
  Windows SmartScreen will warn; choose *More info → Run anyway* only if you
  trust this repository.
- Android: `openreel-android-2.0.2-release.apk` (tag `android-v2.0.2`) —
  signed APK for sideloading (allow installs from your browser/file manager
  for this one-time install), plus the `.aab` bundle for Play Store upload
  and `SHA256SUMS.txt` checksums.

### Tauri (Rust) — experimental Windows build

An experimental Tauri (Rust) Windows build of the same editor — a
smaller/lighter shell than Electron — is available via GitHub Actions
artifacts (`tauri-windows-x64`) / draft releases when tagged `tauri-v*`.
It is unsigned, and the Electron build remains the primary Windows build
until parity is reached. See [docs/TAURI_RELEASE.md](docs/TAURI_RELEASE.md).

## Privacy

This fork sends nothing by default:

- Crash reporting is local-only (console logging, no network).
- Analytics (PostHog) removed entirely — no SDK, no events.
- Auto-update checks disabled; no upstream release feed is polled.
- Cloud/collab/share endpoints default to `localhost` / same-origin
  (self-host `apps/cloud` if you want them) instead of upstream servers.
- Optional AI/TTS/stock features only contact the endpoint *you* configure
  with *your own* API key, only when you use them.

## Build from source

Requirements: Node.js 22 and pnpm 11.7.0 (via Corepack). Releases are built
by GitHub Actions — see [docs/BUILDING.md](docs/BUILDING.md) for the full
guide (web, desktop, Android, signing, tags).

Quick start (web):

```bash
git clone https://github.com/bnbcast/OpenEditor.git
cd OpenEditor
corepack enable
pnpm install
pnpm build:wasm
pnpm dev
```

Android (Capacitor, `apps/mobile`):

```bash
pnpm build:wasm
OPENREEL_MOBILE=1 pnpm --filter @openreel/web build   # PowerShell: $env:OPENREEL_MOBILE="1"
cd apps/mobile
pnpm exec cap sync android
# then open android/ in Android Studio or build via CI (android.yml)
```

Desktop and Android **releases** are produced by the `release.yml`
(Windows) and `android.yml` workflows on `v*` / `android-v*` tags — drafts
are created for review and published manually. Signing secrets
(`WIN_CSC_*`, `ANDROID_KEYSTORE_*`) are optional for unsigned/debug
fallbacks on manual runs; tag releases require Android signing secrets.

## Documentation

- [Building](docs/BUILDING.md) — local + CI build instructions
- [Android verification](docs/ANDROID_VERIFICATION.md) — feature/UX checklists
- [Changelog](CHANGELOG.md)

## Project layout

| Path | What |
| --- | --- |
| `apps/web` | Editor web app (React + Vite + TypeScript) |
| `apps/desktop` | Electron desktop shell (Windows/macOS/Linux) |
| `apps/mobile` | Capacitor Android shell + generated `android/` project |
| `apps/cloud` | Optional self-hostable cloud worker (collab/rooms, shares, templates) |
| `apps/studio` | Effect/filter authoring app for the fxpkg marketplace format |
| `packages/core` | Rendering, export, timeline, audio, captions engines |
| `packages/agent` | AI editing agent tool registry |
| `packages/collab` | Collaboration protocol (transport-injected) |

## License

MIT — see [LICENSE](LICENSE). Copyright (c) 2024-2026 Augustus Otu and
Contributors (upstream OpenReel), with modifications by the OpenEditor fork.
The upstream copyright notice is retained in `LICENSE` as required by MIT.
