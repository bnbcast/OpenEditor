//! Thin eframe shell for the native editor.
//!
//! The app itself (`NativeEditorApp`, layout, run helpers) lives in the
//! library (`openreel_native_editor::app`); this binary only adapts the
//! optional preview-spike CLI arguments inherited from the T502 spike:
//!
//! ```text
//! cargo run -p openreel-native-editor -- <media-path> <width> <height> [duration-sec] [fps]
//! ```
//!
//! With no (valid) arguments the full editor starts on the welcome
//! screen. ffmpeg is looked up via `OPENREEL_FFMPEG` (see
//! `preview::ffmpeg_path`).

use openreel_native_editor::app::{
    run_native_with_app, run_native_with_fallback, NativeEditorApp,
};
use std::env;

fn main() -> eframe::Result<()> {
    openreel_native_editor::crash::install_crash_hook();
    let mut args = env::args().skip(1);
    if let Some(path) = args.next() {
        let parse = |slot: Option<String>| slot.and_then(|s| s.parse::<f64>().ok());
        let width = parse(args.next()).unwrap_or(0.0) as u32;
        let height = parse(args.next()).unwrap_or(0.0) as u32;
        if width > 0 && height > 0 {
            let duration = parse(args.next()).unwrap_or(0.0);
            let fps = parse(args.next()).unwrap_or(0.0);
            return run_native_with_app(NativeEditorApp::with_preview_source(
                path, width, height, duration, fps,
            ));
        }
        eprintln!(
            "preview spike: usage: <media-path> <width> <height> [duration-sec] [fps] \
             (probe dimensions are required; starting the full editor)"
        );
    }
    run_native_with_fallback()
}
