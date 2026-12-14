//! Thin eframe shell hosting the preview pane (T502 spike).
//!
//! Usage (probe dimensions/duration are passed in; probing itself is a
//! separate spike):
//!
//! ```text
//! cargo run -p openreel-native-editor -- <media-path> <width> <height> [duration-sec] [fps]
//! ```
//!
//! With no arguments the pane shows its placeholder text. ffmpeg is looked
//! up via `OPENREEL_FFMPEG` (see `preview::ffmpeg_path`).

use openreel_native_editor::preview::PreviewPane;
use std::env;

struct NativeEditorApp {
    preview: PreviewPane,
}

impl NativeEditorApp {
    fn from_args() -> Self {
        let mut preview = PreviewPane::default();
        let mut args = env::args().skip(1);
        if let Some(path) = args.next() {
            let parse = |slot: Option<String>| slot.and_then(|s| s.parse::<f64>().ok());
            let width = parse(args.next()).unwrap_or(0.0) as u32;
            let height = parse(args.next()).unwrap_or(0.0) as u32;
            if width > 0 && height > 0 {
                preview.set_source(path, width, height);
                if let Some(duration) = parse(args.next()) {
                    preview.transport.duration_sec = duration;
                }
                if let Some(fps) = parse(args.next()) {
                    if fps > 0.0 {
                        preview.transport.frame_rate = fps;
                    }
                }
            } else {
                eprintln!(
                    "preview spike: usage: <media-path> <width> <height> [duration-sec] [fps] \
                     (probe dimensions are required; showing placeholder)"
                );
            }
        }
        Self { preview }
    }
}

impl Default for NativeEditorApp {
    fn default() -> Self {
        Self::from_args()
    }
}

impl eframe::App for NativeEditorApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        egui::CentralPanel::default().show(ctx, |ui| {
            self.preview.ui(ui);
        });
    }
}

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([960.0, 560.0]),
        ..Default::default()
    };
    eframe::run_native(
        "OpenReel Native Editor (preview spike)",
        options,
        Box::new(|_cc| Ok(Box::new(NativeEditorApp::default()))),
    )
}
