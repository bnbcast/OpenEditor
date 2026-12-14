//! Thin Tauri adapter for the default-path ffmpeg argv builder (T43, Wave 0).
//!
//! The builder logic (pure ctx `Value -> Vec<String>`, error strings and
//! unit tests) lives in the Tauri-free `editor-core` crate:
//! `editor_core::export_args::build_args`. See that module's header for the
//! supported subset (SDR 8-bit MP4, h264/h265 software CRF, whole-file and
//! MPEG-TS segment modes, embedded-caption sidecar) and the Electron
//! mapping table -- unchanged by this move.
//!
//! This file deliberately does NOT use a plain
//! `pub use editor_core::export_args::*;` re-export for the command itself:
//! the frozen handler entry `commands::export_args::export_build_args` in
//! `src/lib.rs` must be a `#[tauri::command]` function (the macro-generated
//! command item that `generate_handler!` consumes), and `editor-core` must
//! stay Tauri-free so it cannot carry that attribute. Keeping this wrapper
//! preserves the module path, the command name (`export_build_args`, as
//! invoked by the frontend) and the exact signature, with no logic left
//! duplicated here. No `.manage()` state (as before).

/// Re-export of the pure core for crate-internal callers of this module.
pub use editor_core::export_args::build_args;

use serde_json::Value;

/// Build the ffmpeg argv for `export_start_pipe` from T21's
/// `TauriFfmpegArgsContext` (see `editor_core::export_args` for the
/// Electron default path, the mapping table and the unsupported cases,
/// which remain honest `Err("unsupported ... yet: ...")`s).
#[tauri::command]
pub fn export_build_args(ctx: Value) -> Result<Vec<String>, String> {
    build_args(&ctx)
}
