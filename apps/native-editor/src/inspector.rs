//! Native inspector panel prototype (T509).
//!
//! Shows the selected clip's properties and two-way binds them to a
//! [`ClipPropsView`] passed as `&mut`: edits mutate the struct in place and
//! emit no side effects (no events, persistence, or rendering changes).
//!
//! The T500 model has not landed yet, so [`ClipPropsView`] is defined locally
//! in this module. When the model lands, drop the local struct (and the
//! [`ClipProps`] alias) and point these widgets at the model type instead.
//!
//! Wire-up in the app crate: declare `mod inspector;` and, in the update
//! closure, call [`render_inspector_panel`]:
//!
//! ```ignore
//! inspector::render_inspector_panel(ctx, &mut self.selected_clip);
//! // or, inside an existing right-hand panel:
//! egui::SidePanel::right("inspector_panel").show(ctx, |ui| {
//!     inspector::render_inspector(ui, &mut self.selected_clip);
//! });
//! ```

use egui::{DragValue, Grid, ScrollArea, SidePanel, Slider, TextEdit};

/// Minimum clip scale, in percent.
pub const MIN_SCALE_PERCENT: f32 = 10.0;
/// Maximum clip scale, in percent.
pub const MAX_SCALE_PERCENT: f32 = 400.0;
/// Minimum clip opacity.
pub const MIN_OPACITY: f32 = 0.0;
/// Maximum clip opacity.
pub const MAX_OPACITY: f32 = 1.0;
/// Minimum clip rotation, in degrees.
pub const MIN_ROTATION_DEGREES: f32 = -180.0;
/// Maximum clip rotation, in degrees.
pub const MAX_ROTATION_DEGREES: f32 = 180.0;
/// Minimum clip volume (linear gain).
pub const MIN_VOLUME: f32 = 0.0;
/// Maximum clip volume (linear gain).
pub const MAX_VOLUME: f32 = 1.0;

/// Clamp a scale percentage into `10..=400`.
///
/// Non-finite input falls back to the neutral `100%`.
pub fn clamp_scale_percent(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(MIN_SCALE_PERCENT, MAX_SCALE_PERCENT)
    } else {
        100.0
    }
}

/// Clamp an opacity into `0..=1`.
///
/// Non-finite input falls back to fully opaque (`1.0`).
pub fn clamp_opacity(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(MIN_OPACITY, MAX_OPACITY)
    } else {
        MAX_OPACITY
    }
}

/// Clamp a rotation in degrees into `-180..=180`.
///
/// Non-finite input falls back to `0.0`.
pub fn clamp_rotation_degrees(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(MIN_ROTATION_DEGREES, MAX_ROTATION_DEGREES)
    } else {
        0.0
    }
}

/// Clamp a linear volume into `0..=1`.
///
/// Non-finite input falls back to `1.0`.
pub fn clamp_volume(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(MIN_VOLUME, MAX_VOLUME)
    } else {
        MAX_VOLUME
    }
}

/// Kind of clip shown in the inspector; gates the kind-specific controls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipKind {
    Video,
    Audio,
    Image,
    Text,
}

impl ClipKind {
    /// Whether this kind carries audible content (shows the volume slider).
    pub fn is_audio(self) -> bool {
        matches!(self, Self::Audio)
    }

    /// Whether this kind carries editable text content.
    pub fn is_text(self) -> bool {
        matches!(self, Self::Text)
    }

    /// Whether this kind is positioned/scaled on the canvas.
    pub fn is_visual(self) -> bool {
        !self.is_audio()
    }

    /// Human-readable label for display in the panel.
    pub fn label(self) -> &'static str {
        match self {
            Self::Video => "Video",
            Self::Audio => "Audio",
            Self::Image => "Image",
            Self::Text => "Text",
        }
    }
}

/// Editable properties of the selected clip, as shown in the inspector.
///
/// Local stand-in for the T500 model type until it lands.
#[derive(Clone, Debug, PartialEq)]
pub struct ClipPropsView {
    /// Clip display name.
    pub name: String,
    /// Clip kind; gates the volume and text-content controls.
    pub kind: ClipKind,
    /// Horizontal position on the canvas.
    pub position_x: f32,
    /// Vertical position on the canvas.
    pub position_y: f32,
    /// Clip scale in percent, clamped to `10..=400`.
    pub scale_percent: f32,
    /// Clip rotation in degrees, clamped to `-180..=180`.
    pub rotation_degrees: f32,
    /// Clip opacity, clamped to `0..=1`.
    pub opacity: f32,
    /// Clip volume (linear gain, `0..=1`); only meaningful for audio clips.
    pub volume: f32,
    /// Text content; only meaningful for text clips.
    pub text_content: String,
}

/// Alias matching the shorthand name used for the inspector's bound struct.
pub type ClipProps = ClipPropsView;

impl ClipPropsView {
    /// Create clip props with neutral defaults for the given kind.
    pub fn new(kind: ClipKind, name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            kind,
            position_x: 0.0,
            position_y: 0.0,
            scale_percent: 100.0,
            rotation_degrees: 0.0,
            opacity: 1.0,
            volume: 1.0,
            text_content: String::new(),
        }
    }

    /// Clamp every bounded field into its valid range in place.
    ///
    /// Non-finite positions are reset to `0.0`.
    pub fn sanitize(&mut self) {
        if !self.position_x.is_finite() {
            self.position_x = 0.0;
        }
        if !self.position_y.is_finite() {
            self.position_y = 0.0;
        }
        self.scale_percent = clamp_scale_percent(self.scale_percent);
        self.rotation_degrees = clamp_rotation_degrees(self.rotation_degrees);
        self.opacity = clamp_opacity(self.opacity);
        self.volume = clamp_volume(self.volume);
    }
}

impl Default for ClipPropsView {
    fn default() -> Self {
        Self::new(ClipKind::Video, String::new())
    }
}

/// Render the inspector contents into an existing `ui`.
///
/// Intended to be called from a right-hand side panel, e.g.
/// `egui::SidePanel::right("inspector_panel").show(ctx, |ui| render_inspector(ui, selected))`.
/// Mutates `selected` in place (state only, no side effects); when `selected`
/// is `None`, only a placeholder label is shown.
pub fn render_inspector(ui: &mut egui::Ui, selected: &mut Option<ClipProps>) {
    ui.heading("Inspector");
    ui.separator();

    let Some(clip) = selected.as_mut() else {
        ui.label("No clip selected.");
        return;
    };
    clip.sanitize();

    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.label(format!("Kind: {}", clip.kind.label()));
            ui.add_space(4.0);

            // Name.
            ui.label("Name");
            ui.add(
                TextEdit::singleline(&mut clip.name)
                    .hint_text("Clip name")
                    .desired_width(ui.available_width()),
            );
            ui.add_space(8.0);

            // Transform (visual kinds only; audio clips have no canvas transform).
            if clip.kind.is_visual() {
                let _ = egui::CollapsingHeader::new("Transform")
                    .default_open(true)
                    .show(ui, |ui| {
                        Grid::new("inspector_transform")
                            .num_columns(2)
                            .spacing([8.0, 4.0])
                            .show(ui, |ui| {
                                ui.label("Position X");
                                ui.add(
                                    DragValue::new(&mut clip.position_x)
                                        .speed(1.0)
                                        .prefix("X "),
                                );
                                ui.end_row();

                                ui.label("Position Y");
                                ui.add(
                                    DragValue::new(&mut clip.position_y)
                                        .speed(1.0)
                                        .prefix("Y "),
                                );
                                ui.end_row();

                                ui.label("Scale");
                                ui.add(
                                    Slider::new(
                                        &mut clip.scale_percent,
                                        MIN_SCALE_PERCENT..=MAX_SCALE_PERCENT,
                                    )
                                    .clamp_to_range(true)
                                    .custom_formatter(|v, _| format!("{v:.0}%")),
                                );
                                ui.end_row();

                                ui.label("Rotation");
                                ui.add(
                                    Slider::new(
                                        &mut clip.rotation_degrees,
                                        MIN_ROTATION_DEGREES..=MAX_ROTATION_DEGREES,
                                    )
                                    .clamp_to_range(true)
                                    .custom_formatter(|v, _| format!("{v:.0}°")),
                                );
                                ui.end_row();

                                ui.label("Opacity");
                                ui.add(
                                    Slider::new(
                                        &mut clip.opacity,
                                        MIN_OPACITY..=MAX_OPACITY,
                                    )
                                    .clamp_to_range(true)
                                    .custom_formatter(|v, _| format!("{:.0}%", v * 100.0)),
                                );
                                ui.end_row();
                            });
                    });
                ui.add_space(8.0);
            }

            // Volume (audio clips only).
            if clip.kind.is_audio() {
                let _ = egui::CollapsingHeader::new("Audio")
                    .default_open(true)
                    .show(ui, |ui| {
                        ui.add(
                            Slider::new(&mut clip.volume, MIN_VOLUME..=MAX_VOLUME)
                                .text("Volume")
                                .clamp_to_range(true)
                                .custom_formatter(|v, _| format!("{:.0}%", v * 100.0)),
                        );
                    });
                ui.add_space(8.0);
            }

            // Text content (text clips only).
            if clip.kind.is_text() {
                ui.label("Text content");
                ui.add(
                    TextEdit::multiline(&mut clip.text_content)
                        .hint_text("Clip text")
                        .desired_rows(3)
                        .desired_width(ui.available_width()),
                );
            }
        });
}

/// Show the inspector in a right-hand side panel.
///
/// Usage example:
///
/// ```ignore
/// fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
///     inspector::render_inspector_panel(ctx, &mut self.selected_clip);
/// }
/// ```
pub fn render_inspector_panel(ctx: &egui::Context, selected: &mut Option<ClipProps>) {
    SidePanel::right("inspector_panel")
        .resizable(true)
        .default_width(280.0)
        .show(ctx, |ui| {
            render_inspector(ui, selected);
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scale_clamp_below_minimum() {
        assert_eq!(clamp_scale_percent(0.0), MIN_SCALE_PERCENT);
        assert_eq!(clamp_scale_percent(9.9), MIN_SCALE_PERCENT);
        assert_eq!(clamp_scale_percent(-50.0), MIN_SCALE_PERCENT);
    }

    #[test]
    fn scale_clamp_above_maximum() {
        assert_eq!(clamp_scale_percent(401.0), MAX_SCALE_PERCENT);
        assert_eq!(clamp_scale_percent(10_000.0), MAX_SCALE_PERCENT);
    }

    #[test]
    fn scale_clamp_within_range_unchanged() {
        assert_eq!(clamp_scale_percent(MIN_SCALE_PERCENT), MIN_SCALE_PERCENT);
        assert_eq!(clamp_scale_percent(MAX_SCALE_PERCENT), MAX_SCALE_PERCENT);
        assert_eq!(clamp_scale_percent(100.0), 100.0);
        assert_eq!(clamp_scale_percent(250.5), 250.5);
    }

    #[test]
    fn scale_clamp_non_finite_falls_back_to_neutral() {
        assert_eq!(clamp_scale_percent(f32::NAN), 100.0);
        assert_eq!(clamp_scale_percent(f32::INFINITY), 100.0);
    }

    #[test]
    fn opacity_clamp_below_zero() {
        assert_eq!(clamp_opacity(-0.1), 0.0);
        assert_eq!(clamp_opacity(-1.0), 0.0);
    }

    #[test]
    fn opacity_clamp_above_one() {
        assert_eq!(clamp_opacity(1.1), 1.0);
        assert_eq!(clamp_opacity(2.0), 1.0);
    }

    #[test]
    fn opacity_clamp_within_range_unchanged() {
        assert_eq!(clamp_opacity(0.0), 0.0);
        assert_eq!(clamp_opacity(0.5), 0.5);
        assert_eq!(clamp_opacity(1.0), 1.0);
    }

    #[test]
    fn opacity_clamp_non_finite_falls_back_to_opaque() {
        assert_eq!(clamp_opacity(f32::NAN), 1.0);
    }

    #[test]
    fn rotation_clamp_within_minus_180_to_180() {
        assert_eq!(clamp_rotation_degrees(-270.0), -180.0);
        assert_eq!(clamp_rotation_degrees(270.0), 180.0);
        assert_eq!(clamp_rotation_degrees(-45.0), -45.0);
        assert_eq!(clamp_rotation_degrees(0.0), 0.0);
    }

    #[test]
    fn volume_clamp_within_zero_to_one() {
        assert_eq!(clamp_volume(-0.5), 0.0);
        assert_eq!(clamp_volume(1.5), 1.0);
        assert_eq!(clamp_volume(0.25), 0.25);
        assert_eq!(clamp_volume(f32::NAN), 1.0);
    }

    #[test]
    fn sanitize_clamps_out_of_range_fields() {
        let mut clip = ClipPropsView::new(ClipKind::Video, "clip");
        clip.scale_percent = 999.0;
        clip.opacity = -1.0;
        clip.rotation_degrees = 270.0;
        clip.volume = 2.0;
        clip.position_x = f32::NAN;

        clip.sanitize();

        assert_eq!(clip.scale_percent, MAX_SCALE_PERCENT);
        assert_eq!(clip.opacity, MIN_OPACITY);
        assert_eq!(clip.rotation_degrees, MAX_ROTATION_DEGREES);
        assert_eq!(clip.volume, MAX_VOLUME);
        assert_eq!(clip.position_x, 0.0);
    }

    #[test]
    fn defaults_are_neutral() {
        let clip = ClipPropsView::default();
        assert_eq!(clip.scale_percent, 100.0);
        assert_eq!(clip.opacity, 1.0);
        assert_eq!(clip.rotation_degrees, 0.0);
        assert_eq!(clip.volume, 1.0);
    }

    #[test]
    fn kind_gates_match_controls() {
        assert!(ClipKind::Audio.is_audio());
        assert!(!ClipKind::Video.is_audio());
        assert!(!ClipKind::Audio.is_visual());
        assert!(ClipKind::Text.is_visual());
        assert!(ClipKind::Text.is_text());
        assert!(!ClipKind::Video.is_text());
    }
}
