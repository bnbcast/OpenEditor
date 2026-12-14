//! Tauri-free editor core shared by the desktop shells
//! (`ci-logs/NATIVE-CORE-SHARING.md`, Option B / Wave 0).
//!
//! This crate holds pure, sync logic with no Tauri types, no async runtime
//! and no UI types -- serde/serde_json + std only. Shells adapt it:
//! `desktop-tauri` keeps a thin tauri-command wrapper per command
//! (the `generate_handler!` list stays byte-identical), and a native/egui
//! shell can call the same functions directly from worker threads.

/// Pure audio layout/channel parsers (`parse_audio_stream_line`, `channel_count`).
pub mod audio_probe;

/// Pure one-shot decode argv builder (`build_decode_args`, `DecodeSpec`).
pub mod decode_args;

/// Default-path ffmpeg argv builder (pure `Value -> Vec<String>`).
pub mod export_args;

/// Canonical ffmpeg-family program resolution (`find_program`) and the
/// shared `stderr_tail` helper (T844).
pub mod ffmpeg;

/// Pure segment concat-join argv builder (`build_concat_join_args`, `ConcatJoinSpec`).
pub mod join_args;

/// Pure ffmpeg-probe stderr parsers (`parse_ffmpeg_probe` et al.).
pub mod probe;
