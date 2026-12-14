//! OpenEditor native (egui) editor crate.
//!
//! Full native rewrite of the web editor (see MIGRATION.md). Integrator
//! note: parallel spike agents each rewrote this file during the initial
//! wave; this is the reconciled module list — every .rs file in src/ is
//! declared exactly once. Keep it that way when adding modules.

#![forbid(unsafe_code)]

pub mod about;
pub mod app;
pub mod autosave;
pub mod captions;
pub mod color;
pub mod effects;
pub mod export;
pub mod export_dialog;
pub mod export_queue;
pub mod fonts;
pub mod i18n;
pub mod inspector;
pub mod mcp_server;
pub mod media_pool;
pub mod mixer;
pub mod model;
pub mod preview;
pub mod project_io;
pub mod settings;
pub mod share;
pub mod shortcuts_help;
pub mod speed;
pub mod templates;
pub mod text_clip;
pub mod timeline;
pub mod transitions;
pub mod transport;
pub mod undo;
pub mod waveform;
pub mod welcome;

pub use app::NativeEditorApp;
pub use project_io::{
    load_project, open_project_dialog, save_project, save_project_dialog, ProjectIoError,
    ProjectModel,
};
