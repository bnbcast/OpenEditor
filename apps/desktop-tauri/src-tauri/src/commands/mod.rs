//! Tauri command modules.
//!
//! All commands from every agent/module MUST be registered in the single
//! `tauri::generate_handler![...]` call in `crate::run` (`src/lib.rs`).
//! Tauri 2 panics/errors if `generate_handler!` is invoked more than once,
//! and a command not listed there is simply not invocable from the frontend.
//! Add new commands here (or in submodules declared from this file) and add
//! their paths to that one handler list.
//!
//! Wired modules correspond exactly to the `.rs` files present in this
//! directory at integration time (T25). Expected-but-absent modules are NOT
//! declared (declaring a missing file would break compilation); see the T25
//! report for the pending list.
//!
//! NOTE on `cloud_fetch`: `system.rs` (T13) defines a stub `cloud_fetch`
//! and `cloud.rs` (T22) defines the functional replacement with the same
//! command name. Tauri derives the command name from the fn name, so
//! registering BOTH panics on duplicate registration (per `cloud.rs`
//! header). Only `cloud::cloud_fetch` is registered in `lib.rs`;
//! `system::cloud_fetch` remains in `system.rs` as dead/stub code.

/// `asset:` protocol scope grants (`asset_allow_file` /
/// `asset_allow_directory`). Requires `app.security.assetProtocol` in
/// `tauri.conf.json` (wired by T25 per this module's header snippet).
pub mod assets;
/// Aurora creation-scene3d renderer parity stubs (probe + unavailable
/// rejections; no `.manage()` state).
pub mod aurora;
/// BYOK cloud fetch (functional `cloud_fetch`; replaces the `system` stub).
pub mod cloud;
/// Default-path ffmpeg argv builder (`export_build_args`, T43); no state.
pub mod export_args;
/// Tauri export frame pipe (`export_*_pipe` / `export_write_frame` /
/// `export_end_input`); requires `.manage(ExportPipeJobs::default())`.
pub mod export_pipe;
/// Export probe / prepare commands (`export_probe_*` / staged audio, T88);
/// requires `.manage(ExportProbeState::default())`.
pub mod export_probe;
/// Parallel segment-export session store (`export_segments_*`); requires
/// `.manage(ExportSegmentsState::default())`.
pub mod export_segments;
/// ffmpeg sidecar jobs (`probe_hardware`, `export_start`, `export_cancel`);
/// requires `.manage(FfmpegJobs::default())`.
pub mod ffmpeg;
/// WOFF2-font Brotli decompression (`fonts_brotli_decompress`, T68);
/// no `.manage()` state.
pub mod fonts;
/// Filesystem + native-dialog commands (see `FS_COMMANDS` in `fs.rs`).
/// Requires the dialog plugin registered in `lib.rs`.
pub mod fs;
/// Ingest proxy queue + verified copy-to-project (`ingest_*`, T56);
/// process-global statics, no `.manage()` state.
pub mod ingest;
/// MCP file / app-info commands (`mcp_*` / `mcp_files_*`, T51);
/// no `.manage()` state.
pub mod mcp_files;
/// Media Browser + ingest + watch folders. The watch poller is started
/// from `lib.rs` setup via `media::start_watch_poller`.
pub mod media;
/// Media ops: proxy / transcode / extract-audio, URL fetch, RAW-still
/// develop and native-decode queries (`media_*`, T343); process-global
/// statics, no `.manage()` state.
pub mod media_ops;
/// Onboarding mirror + automation bridge commands (no `.manage()` state).
pub mod onboarding;
/// Native VST3 plugin hosting; requires
/// `.manage(PlughostState::default())`.
pub mod plughost;
/// Live (realtime) VST3 insert sessions; requires
/// `.manage(PlughostLiveState::default())`.
pub mod plughost_live;
/// Installed effect-plugin (`.orplugin`) folder store; no `.manage()` state.
pub mod plugins;
/// Project Manager estimate/start/cancel + segment-export window skeleton
/// (cancel flags are process-global statics; no `.manage()` state).
pub mod project;
/// Scratch-disk render-cache settings/stats/clear (no `.manage()` state).
pub mod render_cache;
/// Blender humanoid-rigging sidecar commands (canonical + alias names;
/// no `.manage()` state).
pub mod rigging;
/// Parallel segment-export ffmpeg backend; requires
/// `.manage(SegmentState::default())`.
pub mod segments;
/// Miscellaneous bridge services: keychain, language, fonts, samples,
/// Ollama probe, microphone permission. See `services.rs` for the full list.
pub mod services;
/// Crash reporting (local-only), hard-disabled updater, cloud status stub
/// (`cloud_get_status` only here; the invocable `cloud_fetch` is in
/// `cloud.rs`). `install_crash_hook` is called once from `lib.rs` setup.
pub mod system;
/// Window controls + unsaved-changes close guard (`win_*`, `lifecycle_*`).
/// The builder-wide close guard is wired in `lib.rs` via
/// `on_window_event` + `handle_close_requested`.
pub mod window;
/// Auxiliary windows: linked-composition + hidden segment-worker windows
/// (`linkedcomp-*` / `segment-*` labels; see `capabilities/default.json`).
pub mod windows_aux;

/// Smoke-test command: verifies the Rust <-> webview IPC bridge end-to-end.
/// Frontend: `invoke('ping')` -> `"pong"`.
#[tauri::command]
pub fn ping() -> &'static str {
    "pong"
}
