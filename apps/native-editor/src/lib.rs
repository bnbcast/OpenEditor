//! OpenEditor native (egui) editor crate.
//!
//! Full native rewrite of the web editor (see MIGRATION.md). Integrator
//! note: parallel spike agents each rewrote this file during the initial
//! wave; this is the reconciled module list — every .rs file in src/ is
//! declared exactly once. Keep it that way when adding modules.

#![deny(unsafe_code)]

pub mod about;
pub mod ai_chat;
pub mod ai_http;
pub mod ai_keychain;
pub mod ai_settings;
pub mod app;
pub mod audio_mixdown;
pub mod audio_preview;
pub mod audio_rack;
pub mod autosave;
pub mod captions;
pub mod collab;
pub mod color;
pub mod crash;
pub mod crop;
pub mod effects;
pub mod export;
pub mod export_dialog;
pub mod export_queue;
pub mod fonts;
pub mod i18n;
pub mod inspector;
pub mod keyframes;
pub mod markers;
pub mod mcp_server;
pub mod media_pool;
pub mod mixer;
pub mod model;
pub mod onboarding;
pub mod playback;
pub mod preview;
pub mod project_io;
pub mod render_cache_panel;
pub mod settings;
pub mod shapes;
pub mod share;
pub mod shortcuts_help;
pub mod speed;
pub mod templates;
pub mod text_clip;
pub mod timeline;
pub mod timeline_ops;
pub mod transcript;
pub mod transitions;
pub mod transport;
pub mod undo;
pub mod voiceover;
pub mod waveform;
pub mod welcome;
pub mod whisper_sidecar;

pub use app::NativeEditorApp;
pub use project_io::{
    load_project, open_project_dialog, save_project, save_project_dialog, ProjectIoError,
    ProjectModel,
};

/// Android entrypoint (PR-A): the cdylib's `android_main` symbol. This
/// must live in the library crate root — the spike workflow builds
/// `--lib` only (`cargo ndk build --lib`, `cargo check --lib`), so an
/// `android_main` defined in the desktop binary (`src/main.rs`, which
/// carries a mirror of this entrypoint) is not linked into
/// `libmain.so`. NOTE: exact symbol/ABI form must be confirmed against
/// android-activity 0.6.1 at first CI (source unverified locally);
/// `#[unsafe(no_mangle)]` shown as in android-activity examples, with
/// an item-scoped `#[allow(unsafe_code)]`: a crate-level `forbid`
/// cannot be overridden, so the crate root uses `deny` (still an
/// error everywhere else) and only this entrypoint opts in. The
/// crash hook is installed here too, mirroring desktop `fn main`.
#[cfg(target_os = "android")]
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub fn android_main(app: winit::platform::android::activity::AndroidApp) {
    crate::crash::install_crash_hook();
    // `eprintln!` on Android routes to logcat; this is the
    // diagnostic for R8 pid-none exits, where discarding the
    // `Err` previously left no trace.
    let result = crate::app::run_native_android(app);
    match result {
        Ok(()) => {}
        Err(e) => eprintln!("openeditor: run_native_android failed: {e}"),
    }
}
