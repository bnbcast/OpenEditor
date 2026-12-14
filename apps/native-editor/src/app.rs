//! Native editor application: layout scaffold and typed (placeholder) state.
//!
//! Targets the egui 0.30 API shipped with `eframe` 0.30: panels are added
//! outermost-first (`TopBottomPanel`, `SidePanel`, then `CentralPanel` last)
//! and preview placeholder painting uses `Painter::rect_filled` with
//! `egui::Rounding` (the 0.30 rounding type).

use eframe::egui;
use serde::{Deserialize, Serialize};

/// Playback status of the program/preview transport.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlaybackState {
    Stopped,
    Playing,
    Paused,
}

impl Default for PlaybackState {
    fn default() -> Self {
        Self::Stopped
    }
}

/// Transport controls state for the preview area.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TransportState {
    pub playback: PlaybackState,
    /// Playhead position in seconds.
    pub playhead_seconds: f64,
}

impl Default for TransportState {
    fn default() -> Self {
        Self {
            playback: PlaybackState::Stopped,
            playhead_seconds: 0.0,
        }
    }
}

/// State shown in the central preview ("Program") area.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PreviewState {
    pub transport: TransportState,
}

/// State shown in the bottom timeline panel.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TimelineState {
    /// Playhead position in seconds, mirrored from the transport.
    pub playhead_seconds: f64,
}

/// State shown in the right inspector panel.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct InspectorState {
    pub selected_clip_id: Option<String>,
}

/// Root application state for the native editor shell.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct NativeEditorApp {
    pub preview: PreviewState,
    pub timeline: TimelineState,
    pub inspector: InspectorState,
}

impl NativeEditorApp {
    pub fn new(_cc: &eframe::CreationContext<'_>) -> Self {
        Self::default()
    }
}

impl eframe::App for NativeEditorApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Top menu bar (outermost panel, added first).
        egui::TopBottomPanel::top("menu_bar").show(ctx, |ui| {
            egui::menu::bar(ui, |ui| {
                ui.menu_button("File", |ui| {
                    ui.button("New Project...");
                    ui.button("Open...");
                    ui.button("Save");
                });
                ui.menu_button("Edit", |ui| {
                    ui.button("Undo");
                    ui.button("Redo");
                });
                ui.menu_button("View", |ui| {
                    ui.button("Timeline");
                    ui.button("Inspector");
                });
                ui.menu_button("Help", |ui| {
                    ui.button("About OpenEditor");
                });
            });
        });

        // Right inspector panel.
        egui::SidePanel::right("inspector_panel")
            .default_width(280.0)
            .resizable(true)
            .show(ctx, |ui| {
                ui.heading("Inspector");
                match &self.inspector.selected_clip_id {
                    Some(id) => {
                        ui.label(format!("Selected clip: {id}"));
                    }
                    None => {
                        ui.label("No clip selected");
                    }
                }
            });

        // Bottom timeline panel.
        egui::TopBottomPanel::bottom("timeline_panel")
            .default_height(220.0)
            .resizable(true)
            .show(ctx, |ui| {
                ui.heading("Timeline");
                ui.label("Timeline placeholder");
                ui.label(format!(
                    "Playhead: {:.2}s",
                    self.timeline.playhead_seconds
                ));
            });

        // Central preview area (always added last).
        egui::CentralPanel::default().show(ctx, |ui| {
            let transport_height = 40.0;
            let available = ui.available_size();
            let preview_height = (available.y - transport_height).max(0.0);
            let desired = egui::vec2(available.x, preview_height);
            let (rect, _response) =
                ui.allocate_exact_size(desired, egui::Sense::hover());
            let painter = ui.painter();
            painter.rect_filled(
                rect,
                egui::Rounding::ZERO,
                egui::Color32::from_gray(24),
            );
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "Program",
                egui::FontId::proportional(18.0),
                egui::Color32::LIGHT_GRAY,
            );

            ui.horizontal(|ui| {
                if ui.button("Skip to start").clicked() {
                    self.preview.transport.playhead_seconds = 0.0;
                    self.timeline.playhead_seconds = 0.0;
                }
                if ui.button("Play").clicked() {
                    self.preview.transport.playback = PlaybackState::Playing;
                }
                if ui.button("Pause").clicked() {
                    self.preview.transport.playback = PlaybackState::Paused;
                }
                if ui.button("Stop").clicked() {
                    self.preview.transport.playback = PlaybackState::Stopped;
                }
                ui.label(format!(
                    "{:.2}s",
                    self.preview.transport.playhead_seconds
                ));
            });
        });
    }
}
