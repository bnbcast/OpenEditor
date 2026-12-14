# OpenEditor Native — `apps/native-editor`

Full native rewrite of the OpenEditor web editor in Rust with
[egui](https://github.com/emilk/egui) (via `eframe`, wgpu), instead of a
webview running the React renderer. This crate is the single,
self-contained native editor app: project model, timeline, preview,
inspector, media pool, export and MCP host are all egui panels and pure
Rust state/logic in `src/` — no Tauri, no DOM, no frontend build.

| Item | Value (from `Cargo.toml`) |
|---|---|
| Package / library crate | `openreel-native-editor` / `openreel_native_editor` (`src/lib.rs`) |
| Shipped binary | `openeditor-native` (`src/main.rs`) |
| Version | `2.0.2` (`[package] version`; `native-v*` release tags must match it) |
| UI / windowing | `egui` 0.29, `eframe` 0.29 (wgpu feature) |
| Other dependencies | `serde` + `serde_json` (project JSON), `rfd` 0.15 (native open/save dialogs) |
| Project files | `.oreel` / `.openreel` JSON (see `model.rs` / `project_io.rs`) |

## Build and run

There is no Cargo workspace at the repo root for this crate, so cargo is
invoked with `--manifest-path` (and `-p` to select the package), from the
repo root:

```bash
# Test (this is the command CI gates on)
cargo test --manifest-path apps/native-editor/Cargo.toml

# Run the full editor (welcome screen → editor)
cargo run -p openreel-native-editor --manifest-path apps/native-editor/Cargo.toml

# Release build — produces apps/native-editor/target/release/openeditor-native[.exe]
cargo build --release --manifest-path apps/native-editor/Cargo.toml

# Lint (report-only in CI, see below)
cargo clippy --manifest-path apps/native-editor/Cargo.toml --all-targets
```

Optional preview-spike arguments are inherited from the original `T502`
spike (`src/main.rs`): `cargo run -p openreel-native-editor --manifest-path
apps/native-editor/Cargo.toml -- <media-path> <width> <height>
[duration-sec] [fps]` opens that media source directly (probe dimensions
are required); with no valid arguments the full editor starts on the
welcome screen.

Preview, waveform/media probing and export shell out to `ffmpeg`, looked
up as `OPENREEL_FFMPEG`, then `OPENREEL_FFMPEG_PATH` /
`OPENEDITOR_FFMPEG_PATH`, then bare `ffmpeg` on `PATH`
(`src/preview.rs`). This crate's `Cargo.lock` is committed, but
`apps/editor-core/Cargo.lock` is not yet, so builds intentionally use
plain `cargo` (no `--locked` / `--offline`), matching CI.

### CI workflows

Both workflows run on `windows-latest` with Rust stable
(`x86_64-pc-windows-msvc`):

- **`.github/workflows/native-check.yml`** — “Native Check (Rust)”: fast
  compile+test gate. Triggers on pushes to `main` touching
  `apps/native-editor/**`, `apps/editor-core/**` or the workflow itself,
  plus manual `workflow_dispatch`. Runs `cargo test` for this crate and
  for `apps/editor-core` (the must-pass gate), then report-only
  `cargo clippy --all-targets` for this crate (`continue-on-error`, no
  `-D warnings`). Cargo logs are uploaded as the `native-cargo-logs`
  artifact on failure.
- **`.github/workflows/native-desktop.yml`** — “Native Desktop (Rust)”:
  release build. Triggers on `native-v*` tags and manual dispatch.
  Verifies the tag version matches `[package] version`
  (`native-v2.0.2` for the current version), runs
  `cargo build --release --manifest-path apps/native-editor/Cargo.toml`,
  smoke-launches the built exe (process/window-title poll only, no
  screenshot harness), stages `openeditor-native.exe` + `SHA256SUMS.txt`
  as the `native-windows-x64` artifact (7 days), and — on tag pushes, or
  dispatch with `release=true` from a `native-v*` tag — uploads them to
  a **draft** GitHub release for manual review. Builds are unsigned and
  nothing is published automatically. Unlike the Tauri workflow there is
  no Tauri bundling, frontend build or sidecar staging: plain cargo is
  the whole pipeline.

## Module map (`src/`)

One line per file as of this writing (parallel agents were still landing
modules when this was written — re-check `src/` for newer files);
`lib.rs` is the reconciled module list, so declare each new module
there exactly once when adding files.

| File | What it is |
|---|---|
| `about.rs` | About window: app name, crate version, description, GitHub-repo and Close buttons (T565). |
| `ai_chat.rs` | AI chat panel: conversation state, starter-chip suggestions and the egui panel; pure state logic, no network or execution yet (T563). |
| `app.rs` | Application shell (`NativeEditorApp`): wires welcome, media pool, inspector, preview, timeline, settings, undo and MCP into one egui app (T523). |
| `audio_rack.rs` | Audio rack display panel: effect rows (name, kind, enabled/bypass) and an add-effect menu as pure view state over `model::AudioRack`; state only, no DSP (T559). |
| `autosave.rs` | Pure poll-driven autosave scheduling state (`due` / `mark_dirty` / `mark_saved`); owns no timer, thread or clock (T567). |
| `captions.rs` | Captions panel prototype: cue list, cue-text editing, add-at-playhead with next-cue clamping, delete, style-preset state (T536). |
| `color.rs` | Colour-grading panel: built-in look presets as a button grid applying a preset to `effects::EffectState` (T558). |
| `crop.rs` | Crop panel prototype: per-edge crop fractions, aspect-preset fitting inside the source rect, egui sliders/presets/reset, and pure conversion to/from `model::Crop` (T554). |
| `effects.rs` | Effects panel prototype: brightness/contrast/saturation/blur state, sliders and a pure ffmpeg filter-string builder; state only, no rendering/export wiring yet (T530). |
| `export.rs` | Serial ffmpeg export engine: builds the whole-file MP4 ffmpeg argv, spawns ffmpeg and surfaces progress parsed from its stderr (T513). |
| `export_dialog.rs` | Export dialog window for configuring a serial MP4 export, plus the raw-frame runner that feeds it (T531). |
| `export_queue.rs` | Export queue: ordered export jobs with pure state transitions, plus a single-job background runner (T539). |
| `fonts.rs` | Registers a system CJK font with egui so non-Latin text does not render as missing-glyph boxes. |
| `i18n.rs` | Locale loading and translation from the source-keyed dictionaries in `packages/i18n/src/{en,zh-CN,cs,fr,tr,vi}.json`. |
| `inspector.rs` | Inspector panel prototype: shows the selected clip's properties and two-way binds them to a `ClipPropsView` in place (T509). |
| `lib.rs` | Crate root: `#![forbid(unsafe_code)]`, the reconciled module list (each module declared exactly once), re-exports `NativeEditorApp` and the `project_io` helpers. |
| `main.rs` | Thin eframe binary shell for `openeditor-native`: adapts the optional preview-spike CLI arguments, otherwise launches the full editor from the library. |
| `markers.rs` | Markers panel prototype: sorted marker list, click-to-seek, add-at-playhead (clamped to duration), delete-selected and label editing (T551). |
| `mcp_server.rs` | Minimal MCP loopback server over plain HTTP/1.1 on `std::net::TcpListener`; a port of the desktop-tauri `mcp.rs` transport minus the renderer bridge. |
| `media_pool.rs` | Media pool panel: import list, background-thread duration probing (`ffprobe`/`ffmpeg -i`), and add-to-timeline actions (T511). |
| `mixer.rs` | Audio mixer panel prototype: per-track gain/mute/solo state, master gain, effective-gain logic and dB↔linear helpers; state only (T540). |
| `model.rs` | Typed Rust model of the `.oreel` / `.openreel` project JSON (project, settings, sequences, tracks, clips, media library, subtitles), sourced from `packages/core` types. |
| `preview.rs` | Preview pane: decodes one video frame at a time with ffmpeg into an egui texture, with transport controls; spike lineage (T502/T526) — see Known limits. |
| `project_io.rs` | Project file open/save: `load_project` / `save_project` for `.oreel` JSON plus native open/save dialogs via `rfd`. |
| `settings.rs` | App settings: pretty-JSON persistence and the egui settings window (T516). |
| `share.rs` | Share panel: generates a project share link (`{base}/p/{id}`) and copies it to the clipboard; the default builder produces a local placeholder link (T564). |
| `shortcuts_help.rs` | Keyboard-shortcuts help window; lists only keys actually handled in this crate (T541). |
| `speed.rs` | Clip-speed panel state: playback rate, reverse and pitch-correction toggles, egui panel and effective-duration math; state only (T553). |
| `templates.rs` | Templates gallery: the nine built-in web-editor templates as a filterable card grid with gradient thumbnails (T538). |
| `text_clip.rs` | Text clips: style model, pure overlay layout, preview-overlay painting and the add-text-at-playhead workflow (T512). |
| `timeline.rs` | Timeline widget: ruler with ticks/timecodes, track rows of clips, playhead, click-to-seek/select, drag-move with snapping, edge trim, split/delete/duplicate and waveform strips (T501/T524/T535). |
| `transcript.rs` | Transcript panel: read-only word-level view over caption cues, search filtering/highlighting, click-a-word-to-seek and pure SRT/WebVTT builders; state-only, no speech recognition or audio decode (T561). |
| `transitions.rs` | Transitions panel prototype: per-cut transition kind/duration state, egui editing panel and pure conversion to `model::Transition` (T537). |
| `transport.rs` | Transport and timeline-view state (playhead, shuttle/loop, zoom) plus egui keyboard shortcuts (T506). |
| `undo.rs` | Undo/redo command stack; timeline drags are recorded by `app.rs` on release. |
| `voiceover.rs` | Voiceover panel state machine: record/stop/cancel/reset lifecycle, microphone level meter via an injected sampler, device name and egui panel; pure transitions touching no device, clock or filesystem (T562). |
| `waveform.rs` | Audio waveform peaks: pure peak bucketing, background ffmpeg decode, and painter-based strip painting. |
| `welcome.rs` | Welcome / project-home screen shown at launch: format cards (9:16, 16:9, 1:1) for new projects and recent `.oreel` projects scanned from disk (T510). |

## Status and milestones

The authoritative plan is **[`MIGRATION.md`](MIGRATION.md)** (same
directory): a feature-area checklist mapping each web-editor area to a
milestone, its depends-on (notably the `T503` core-extraction gate) and
its verification method (unit tests, fixtures/goldens, integration,
manual GUI pass, perf budgets). Its rule: UI presence alone never marks
an item done — behaviour living in `packages/core` or the web
stores/services counts only once extracted or proven natively against
fixtures.

The milestone sequence (critical path `M1 → M2/T503 → M3 → … → M8`):

| M | Theme |
|---|---|
| M1 | Scaffold: workspace, windowing/titlebar/menus skeleton, CI build |
| M2 | Core & project IO (T503 gate): project/timeline model, media-probe types |
| M3 | Shell-complete + Welcome + basic edit/preview |
| M4 | Timeline & preview complete (all edit tools, transport, scopes) |
| M5 | Inspector, effects, transitions, LUTs |
| M6 | Assets full, AI/transcript/captions, voiceover, settings |
| M7 | Export (serial + parallel/segment), MCP, plughost, rigging, watch folders |
| M8 | Polish & parity audit (packaging, perf/soak, remaining-gap list) |

Current reality: this crate is an early-milestone integration snapshot —
the `app.rs` shell wires the modules above together and much of the
surface exists as working prototypes/pure logic, but that is **not**
parity with the web editor. Treat `MIGRATION.md` (not this README) as
the tracking document for what is actually done.

## Relation to `desktop-tauri` and `editor-core`

- **`apps/desktop-tauri`** (Tauri 2 shell) packages the **same
  `apps/web` React renderer** (`frontendDist: ../../web/dist`) in a
  native window with a Rust command host, in parallel with the canonical
  Electron shell in `apps/desktop`. It is a *reference implementation,
  not the target* for this crate: the native editor replaces that
  webview with egui, and ports Tauri command *logic/behaviour* where
  relevant (e.g. the `mcp.rs` transport in `mcp_server.rs`, the
  one-shot ffmpeg frame-decode shape from `media_ops.rs` in
  `preview.rs`, export argv conventions in `export.rs`) — not the
  Tauri shell itself, its hidden segment-worker windows, or its
  bundling pipeline. See `MIGRATION.md` §1.2/§3 and
  `apps/desktop-tauri/README.md`.
- **`apps/editor-core`** is a standalone, Tauri-free core crate
  (serde/serde_json + std only: default-path export argv builder and
  ffmpeg-probe stderr parsers) intended to be shared by the desktop
  shells. **This crate depends on it** via the path dependency
  `editor-core = { path = "../editor-core" }` in `Cargo.toml` —
  currently for probe-output parsing only
  (`editor_core::probe::parse_ffmpeg_probe` in `media_pool.rs`):
  `editor-core` is pure text (no process spawn / I/O), so spawning
  `ffprobe`/`ffmpeg` stays in `media_pool`. `native-check.yml` gates
  `editor-core` alongside this crate.

## Known limits

- **No local Rust toolchain on the dev machine.** Cargo is absent there
  by design, so `cargo run`/`cargo test` above are for a machine with a
  deliberately installed toolchain — and **CI (`native-check.yml`) is
  the compile/test gate** until then. Nothing here has been verified by
  a local build.
- **This crate's `Cargo.lock` is committed; `apps/editor-core`'s is
  not yet:** CI builds use plain `cargo` (no `--locked`) for both
  until the `editor-core` lock lands (see `native-check.yml`), so
  `editor-core` dependency resolution can drift between runs.
- **Clippy is report-only** in CI (`continue-on-error`, no `-D
  warnings`); `cargo test` is the must-pass gate.
- **Not at parity — many panels are prototypes/state-only.** As noted
  in the module map, e.g. `effects.rs` mutates state with no
  rendering/export wiring yet, `mixer.rs`/`speed.rs` are state only,
  and `inspector.rs` edits mutate the view struct with no persistence
  or preview side effects. Progress is tracked in `MIGRATION.md`, not
  by UI presence.
- **Preview is slideshow-paced, not realtime.** Each displayed frame is
  a separate ffmpeg spawn + seek (`-ss` before `-i`, plain
  `scale=<w>:<h>`, 8-bit `rgba` only), so the display rate is bounded
  by frame-grab latency, intermediate frames are dropped while a grab
  is in flight, and there is no audio. True realtime playback would
  need a persistent decode stream (see `preview.rs`).
- **ffmpeg is an external dependency** (env vars / `PATH` lookup
  above); without it, preview/waveform/probing/export fail at runtime.
- **Pinned older egui generation:** `egui`/`eframe` are pinned to 0.29
  and `rfd` to the 0.15 line (see the MSRV rationale in `Cargo.toml`);
  newer lines are deliberately avoided.
- **Releases are unsigned and draft-only:** `native-desktop.yml` never
  publishes automatically, and no code-signing secrets are wired up.
