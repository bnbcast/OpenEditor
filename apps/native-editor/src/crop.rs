//! Crop panel prototype (T554): per-edge crop fractions, aspect-preset
//! fitting inside the source texture rect, an egui panel (one slider per
//! edge, preset buttons, reset), and pure conversion to/from
//! [`crate::model::Crop`].
//!
//! Source of truth (web / core):
//! - `packages/core/src/types/timeline.ts` — `Transform.crop` is
//!   `{x, y, width, height}`; `model::Crop` mirrors it exactly.
//! - `packages/core/src/video/video-engine.ts` — the crop is in
//!   normalised texture fractions: the source rect is
//!   `(crop.x * frame.width, crop.y * frame.height,
//!   crop.width * frame.width, crop.height * frame.height)`, falling
//!   back to `{x: 0, y: 0, width: 1, height: 1}` when absent.
//!
//! [`CropRect`] is the editor-facing spelling of that rectangle: how
//! much to shave off each edge, as a fraction of the texture dimension
//! on that axis. The mapping ([`CropRect::to_model_crop`]) is
//!
//! | model field | value                                  |
//! |-------------|----------------------------------------|
//! | `x`         | `left`                                 |
//! | `y`         | `top`                                  |
//! | `width`     | `1 - left - right`                     |
//! | `height`    | `1 - top - bottom`                     |
//!
//! State only: the panel mutates a [`CropRect`] in place — it does not
//! touch the project or any `Transform.crop` yet. When wiring into the
//! app, hold a `CropRect` field plus the source texture size, call
//! [`render_crop_panel`], and on save/apply convert with
//! [`CropRect::to_model_crop`] (or [`CropRect::to_model_crop_option`],
//! which is `None` for the identity/no-crop rect):
//!
//! ```ignore
//! egui::SidePanel::right("crop_panel").show(ctx, |ui| {
//!     crop::render_crop_panel(ui, &mut self.crop, tex_w as f32, tex_h as f32);
//! });
//! clip.transform.crop = self.crop.to_model_crop_option();
//! ```

use std::str::FromStr;

use egui::{Button, Slider, Ui};

use crate::model;

/// Smallest edge fraction (of the texture dimension on that axis).
pub const MIN_EDGE_FRACTION: f32 = 0.0;
/// Largest single-edge fraction: one edge may shave at most 90% of the
/// texture on its axis.
pub const MAX_EDGE_FRACTION: f32 = 0.9;
/// Smallest visible fraction kept on each axis after sanitising, so a
/// crop can never collapse to zero/negative area (a renderer would
/// divide by it). Opposite edges together may shave at most
/// `1 - MIN_VISIBLE_FRACTION`.
pub const MIN_VISIBLE_FRACTION: f32 = 0.01;
/// Largest allowed `left + right` / `top + bottom` pair sum
/// (`1 - MIN_VISIBLE_FRACTION`): the pair is scaled back to this bound
/// when it would otherwise swallow the whole texture.
pub const MAX_EDGE_PAIR_FRACTION: f32 = 0.99;

/// Clamp one edge fraction into `0.0..=0.9`.
///
/// Non-finite input falls back to `0.0` (no shave on that edge).
pub fn clamp_edge(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(MIN_EDGE_FRACTION, MAX_EDGE_FRACTION)
    } else {
        0.0
    }
}

/// Scale an opposite-edge pair (`left`/`right` or `top`/`bottom`) down
/// proportionally when their sum would leave less than
/// [`MIN_VISIBLE_FRACTION`] visible. Proportional scaling preserves
/// the pair's ratio; in-range pairs are untouched.
fn sanitize_pair(low_edge: &mut f32, high_edge: &mut f32) {
    let sum = *low_edge + *high_edge;
    if sum > MAX_EDGE_PAIR_FRACTION {
        let scale = MAX_EDGE_PAIR_FRACTION / sum;
        *low_edge *= scale;
        *high_edge *= scale;
    }
}

/// Crop rectangle as per-edge shaves, each a fraction `0.0..=0.9` of the
/// source texture dimension on that axis (`left`/`right` of the width,
/// `top`/`bottom` of the height). The visible rect is
/// `left .. 1 - right` by `top .. 1 - bottom` in texture fractions.
///
/// [`Default`] is the identity (no crop): every edge `0.0`. Direct
/// field writes may violate the invariants; call
/// [`sanitize`](Self::sanitize) (the panel and every conversion do).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct CropRect {
    /// Fraction shaved off the left, `0.0..=0.9` after sanitising.
    pub left: f32,
    /// Fraction shaved off the top, `0.0..=0.9` after sanitising.
    pub top: f32,
    /// Fraction shaved off the right, `0.0..=0.9` after sanitising.
    pub right: f32,
    /// Fraction shaved off the bottom, `0.0..=0.9` after sanitising.
    pub bottom: f32,
}

impl CropRect {
    /// Create a rect from edge fractions, sanitised (see
    /// [`sanitize`](Self::sanitize)).
    pub fn new(left: f32, top: f32, right: f32, bottom: f32) -> Self {
        let mut rect = Self {
            left,
            top,
            right,
            bottom,
        };
        rect.sanitize();
        rect
    }

    /// Clamp every edge into `0.0..=0.9` in place (non-finite edges
    /// become `0.0`), then enforce `left + right <= 0.99` and
    /// `top + bottom <= 0.99` (at least [`MIN_VISIBLE_FRACTION`] of the
    /// texture stays visible on each axis) by scaling an over-full
    /// pair down proportionally.
    pub fn sanitize(&mut self) {
        self.left = clamp_edge(self.left);
        self.top = clamp_edge(self.top);
        self.right = clamp_edge(self.right);
        self.bottom = clamp_edge(self.bottom);
        sanitize_pair(&mut self.left, &mut self.right);
        sanitize_pair(&mut self.top, &mut self.bottom);
    }

    /// A sanitised copy; `self` is not mutated.
    pub fn sanitized(&self) -> Self {
        let mut clean = *self;
        clean.sanitize();
        clean
    }

    /// Restore the identity (no crop, all edges `0.0`).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Whether this rect crops nothing (sanitised form is all zeros).
    pub fn is_identity(&self) -> bool {
        self.sanitized() == Self::default()
    }

    /// Visible width as a texture fraction (`1 - left - right` of the
    /// sanitised rect); always in `MIN_VISIBLE_FRACTION..=1`.
    pub fn width_fraction(&self) -> f32 {
        let clean = self.sanitized();
        1.0 - clean.left - clean.right
    }

    /// Visible height as a texture fraction (`1 - top - bottom` of the
    /// sanitised rect); always in `MIN_VISIBLE_FRACTION..=1`.
    pub fn height_fraction(&self) -> f32 {
        let clean = self.sanitized();
        1.0 - clean.top - clean.bottom
    }

    /// Horizontal centre of the visible rect, as a texture fraction.
    pub fn center_x(&self) -> f32 {
        let clean = self.sanitized();
        clean.left + (1.0 - clean.left - clean.right) * 0.5
    }

    /// Vertical centre of the visible rect, as a texture fraction.
    pub fn center_y(&self) -> f32 {
        let clean = self.sanitized();
        clean.top + (1.0 - clean.top - clean.bottom) * 0.5
    }

    /// Convert to a project-file [`model::Crop`] (the
    /// `Transform.crop` value): `x = left`, `y = top`,
    /// `width = 1 - left - right`, `height = 1 - top - bottom`, all in
    /// texture fractions, sanitised on a copy. Pure: `self` is not
    /// mutated.
    pub fn to_model_crop(&self) -> model::Crop {
        let clean = self.sanitized();
        model::Crop {
            x: clean.left as f64,
            y: clean.top as f64,
            width: (1.0 - clean.left - clean.right) as f64,
            height: (1.0 - clean.top - clean.bottom) as f64,
        }
    }

    /// Like [`to_model_crop`](Self::to_model_crop) but `None` for the
    /// identity rect, so callers can store an absent `Transform.crop`
    /// instead of a full-frame one.
    pub fn to_model_crop_option(&self) -> Option<model::Crop> {
        if self.is_identity() {
            None
        } else {
            Some(self.to_model_crop())
        }
    }

    /// Build a rect from a project-file [`model::Crop`]:
    /// `left = x`, `top = y`, `right = 1 - x - width`,
    /// `bottom = 1 - y - height`, sanitised. Non-finite `x`/`y` fall
    /// back to `0.0` and non-finite `width`/`height` to `1.0` (full
    /// texture), mirroring [`clamp_edge`]'s fallback direction; the
    /// result is always a valid [`CropRect`].
    ///
    /// Crops the rect cannot represent (an edge over `0.9`, or a
    /// visible sliver under [`MIN_VISIBLE_FRACTION`]) are clamped by
    /// sanitising, so the round trip is exact only for representable
    /// crops.
    pub fn from_model_crop(crop: &model::Crop) -> Self {
        let finite_or = |value: f64, fallback: f64| {
            if value.is_finite() {
                value
            } else {
                fallback
            }
        };
        let x = finite_or(crop.x, 0.0);
        let y = finite_or(crop.y, 0.0);
        let width = finite_or(crop.width, 1.0);
        let height = finite_or(crop.height, 1.0);
        Self::new(
            x as f32,
            y as f32,
            (1.0 - x - width) as f32,
            (1.0 - y - height) as f32,
        )
    }

    /// Shrink this rect (keeping its centre) to the largest rect with
    /// `preset`'s aspect ratio that fits inside it, for a texture of
    /// `texture_width` × `texture_height` px. See [`fit_aspect`].
    /// [`AspectPreset::Free`] and invalid texture sizes leave the
    /// sanitised rect unchanged.
    pub fn fit_aspect(self, preset: AspectPreset, texture_width: f32, texture_height: f32) -> Self {
        fit_aspect(self, preset, texture_width, texture_height)
    }

    /// In-place form of [`fit_aspect`](Self::fit_aspect).
    pub fn apply_aspect(&mut self, preset: AspectPreset, texture_width: f32, texture_height: f32) {
        *self = self.sanitized().fit_aspect(preset, texture_width, texture_height);
    }
}

/// Free-function form of [`CropRect::to_model_crop`]: build a
/// [`model::Crop`] from a crop rect. Pure.
pub fn to_model_crop(rect: &CropRect) -> model::Crop {
    rect.to_model_crop()
}

/// One aspect-ratio preset for the crop rect. [`Free`](Self::Free)
/// imposes no constraint; every other variant is `width / height` of
/// the *visible* (post-crop) rect in texture pixels — see
/// [`AspectPreset::aspect`] and [`fit_aspect`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum AspectPreset {
    /// No aspect constraint listed (the rect is left as edited).
    #[default]
    Free,
    /// `9:16` portrait (e.g. Shorts/Reels).
    Portrait9x16,
    /// `1:1` square.
    Square1x1,
    /// `16:9` landscape (e.g. standard video).
    Landscape16x9,
    /// `4:3` classic landscape.
    Classic4x3,
    /// `3:4` classic portrait.
    Portrait3x4,
    /// `4:5` portrait (feed standard).
    Portrait4x5,
    /// `21:9` cinema landscape.
    Cinema21x9,
}

/// Every [`AspectPreset`], in panel order (`Free` first).
pub const ASPECT_PRESETS: [AspectPreset; 8] = [
    AspectPreset::Free,
    AspectPreset::Portrait9x16,
    AspectPreset::Square1x1,
    AspectPreset::Landscape16x9,
    AspectPreset::Classic4x3,
    AspectPreset::Portrait3x4,
    AspectPreset::Portrait4x5,
    AspectPreset::Cinema21x9,
];

impl AspectPreset {
    /// Every preset, in panel order (same list as [`ASPECT_PRESETS`],
    /// for `AspectPreset::ALL` call sites).
    pub const ALL: &'static [AspectPreset; 8] = &ASPECT_PRESETS;

    /// Target `width / height` of the visible rect in texture pixels,
    /// or `None` for [`Free`](Self::Free) (no constraint).
    pub fn aspect(self) -> Option<f32> {
        match self {
            Self::Free => None,
            Self::Portrait9x16 => Some(9.0 / 16.0),
            Self::Square1x1 => Some(1.0),
            Self::Landscape16x9 => Some(16.0 / 9.0),
            Self::Classic4x3 => Some(4.0 / 3.0),
            Self::Portrait3x4 => Some(3.0 / 4.0),
            Self::Portrait4x5 => Some(4.0 / 5.0),
            Self::Cinema21x9 => Some(21.0 / 9.0),
        }
    }

    /// Human-readable button label: `"Free"`, `"9:16"`, `"1:1"`,
    /// `"16:9"`, `"4:3"`, `"3:4"`, `"4:5"`, `"21:9"`.
    pub fn label(self) -> &'static str {
        match self {
            Self::Free => "Free",
            Self::Portrait9x16 => "9:16",
            Self::Square1x1 => "1:1",
            Self::Landscape16x9 => "16:9",
            Self::Classic4x3 => "4:3",
            Self::Portrait3x4 => "3:4",
            Self::Portrait4x5 => "4:5",
            Self::Cinema21x9 => "21:9",
        }
    }

    /// Parse a preset from its label (see [`label`](Self::label)),
    /// case-insensitively and ignoring surrounding whitespace; the
    /// `9x16` spelling is accepted as well as `9:16`. Anything else is
    /// `None`.
    pub fn from_label(label: &str) -> Option<Self> {
        let normalized = label.trim().to_ascii_lowercase().replace('x', ":");
        Self::ALL
            .iter()
            .copied()
            .find(|preset| preset.label().eq_ignore_ascii_case(&normalized))
    }
}

impl std::fmt::Display for AspectPreset {
    /// Formats as the preset label, like [`AspectPreset::label`].
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

impl FromStr for AspectPreset {
    type Err = ();

    /// Parses a preset label; see [`AspectPreset::from_label`].
    fn from_str(label: &str) -> Result<Self, ()> {
        Self::from_label(label).ok_or(())
    }
}

/// Fit `preset`'s aspect into `rect` for a texture of
/// `texture_width` × `texture_height` px: the largest rect with the
/// preset's `width / height` (in texture pixels) that fits *inside*
/// the current visible rect, keeping the current rect's centre.
///
/// The texture size matters because crop fractions are per-axis, so
/// the same fractions are a different pixel aspect on a `1920×1080`
/// texture than on a square one — only the texture aspect
/// (`width / height`) matters, the absolute size cancels.
///
/// Pure: takes `rect` by value, returns a sanitised rect, and never
/// grows the visible area. [`AspectPreset::Free`] and non-finite or
/// non-positive texture dimensions return the sanitised rect
/// unchanged. Example: the full `1920×1080` rect fitted to `1:1`
/// becomes a centred square 1080 px wide (`left = right = 0.21875`).
///
/// The fit is exact unless it would breach a sanitize limit (the
/// `0.9` edge cap or the [`MIN_VISIBLE_FRACTION`] floor on a fitted
/// dimension, e.g. fitting into an already-sliver rect) — then the
/// returned rect is the sanitized compromise, still inside `rect`.
pub fn fit_aspect(
    rect: CropRect,
    preset: AspectPreset,
    texture_width: f32,
    texture_height: f32,
) -> CropRect {
    if !texture_width.is_finite()
        || !texture_height.is_finite()
        || texture_width <= 0.0
        || texture_height <= 0.0
    {
        return rect.sanitized();
    }
    fit_aspect_for_texture_aspect(rect, preset, texture_width / texture_height)
}

/// [`fit_aspect`] with the texture aspect (`width / height`) given
/// directly instead of pixel dimensions. Pure; see [`fit_aspect`] for
/// the fitting rules.
pub fn fit_aspect_for_texture_aspect(
    rect: CropRect,
    preset: AspectPreset,
    texture_aspect: f32,
) -> CropRect {
    let clean = rect.sanitized();
    let Some(target_aspect) = preset.aspect() else {
        return clean;
    };
    if !texture_aspect.is_finite() || texture_aspect <= 0.0 {
        return clean;
    }

    // Work in "pixels" with texture height normalised to 1: only the
    // texture aspect influences the result.
    let width_px = clean.width_fraction() * texture_aspect;
    let height_px = clean.height_fraction();
    if width_px <= 0.0 || height_px <= 0.0 {
        return clean;
    }

    let current_aspect = width_px / height_px;
    let (new_width_px, new_height_px) = if current_aspect > target_aspect {
        // Too wide for the target: keep the height, narrow the width.
        (height_px * target_aspect, height_px)
    } else {
        // Too tall (or exact): keep the width, shorten the height.
        (width_px, width_px / target_aspect)
    };
    // Respect the minimum visible size directly (instead of letting
    // the final sanitize pair-scaling resize one axis): for ordinary
    // rects this is a no-op and the fit stays exact.
    let new_width_fraction = (new_width_px / texture_aspect).clamp(
        MIN_VISIBLE_FRACTION,
        clean.width_fraction().max(MIN_VISIBLE_FRACTION),
    );
    let new_height_fraction = new_height_px.clamp(
        MIN_VISIBLE_FRACTION,
        clean.height_fraction().max(MIN_VISIBLE_FRACTION),
    );

    // Re-centre on the current rect's centre; the new rect lies inside
    // it, so the derived opposite edges are >= the current ones.
    let left = clean.center_x() - new_width_fraction * 0.5;
    let top = clean.center_y() - new_height_fraction * 0.5;
    let mut fitted = CropRect {
        left,
        top,
        right: 1.0 - (left + new_width_fraction),
        bottom: 1.0 - (top + new_height_fraction),
    };
    fitted.sanitize();
    fitted
}

/// The largest centred rect with `preset`'s aspect that fits in the
/// *full* texture (`texture_width` × `texture_height` px): equivalent
/// to `fit_aspect(CropRect::default(), preset, ..)`. Pure; invalid
/// texture sizes yield the identity rect.
pub fn fit_aspect_in_texture(
    preset: AspectPreset,
    texture_width: f32,
    texture_height: f32,
) -> CropRect {
    fit_aspect(CropRect::default(), preset, texture_width, texture_height)
}

/// Render the crop controls into `ui`: one slider per edge
/// (`0..=90%`, additionally capped by the opposite edge so the pair
/// always leaves at least [`MIN_VISIBLE_FRACTION`] visible), a row of
/// aspect-preset buttons ([`ASPECT_PRESETS`]; clicking one shrinks the
/// rect to that aspect inside the texture — see [`fit_aspect`]), a
/// visible-size readout, and a Reset button restoring the identity
/// rect.
///
/// `texture_width`/`texture_height` are the source texture size in
/// px. Non-finite or non-positive sizes disable the non-`Free` preset
/// buttons (their pixel aspect cannot be computed). Mutates `crop` in
/// place (state only, no side effects); values are sanitized before
/// and after the widgets run.
pub fn render_crop_panel(
    ui: &mut Ui,
    crop: &mut CropRect,
    texture_width: f32,
    texture_height: f32,
) {
    crop.sanitize();

    ui.heading("Crop");
    ui.separator();

    // Cap each edge slider by its opposite edge so a drag cannot cross
    // into a pair sum that sanitize would have to scale back.
    let max_for = |opposite: f32| {
        MAX_EDGE_FRACTION.min(MAX_EDGE_PAIR_FRACTION - opposite).max(MIN_EDGE_FRACTION)
    };
    let edge_slider = |ui: &mut Ui, value: &mut f32, text: &str, max: f32| {
        ui.add(
            Slider::new(value, MIN_EDGE_FRACTION..=max)
                .text(text)
                .clamping(egui::SliderClamping::Always)
                .show_value(true)
                .custom_formatter(|v, _| format!("{:.0}%", v * 100.0)),
        );
    };
    edge_slider(ui, &mut crop.left, "Left", max_for(crop.right));
    edge_slider(ui, &mut crop.top, "Top", max_for(crop.bottom));
    edge_slider(ui, &mut crop.right, "Right", max_for(crop.left));
    edge_slider(ui, &mut crop.bottom, "Bottom", max_for(crop.top));

    ui.label(format!(
        "Visible {:.0}% × {:.0}%",
        crop.width_fraction() * 100.0,
        crop.height_fraction() * 100.0
    ));

    let texture_valid = texture_width.is_finite()
        && texture_height.is_finite()
        && texture_width > 0.0
        && texture_height > 0.0;
    if !texture_valid {
        ui.label("Texture size unavailable — aspect presets disabled.");
    }

    // Preset buttons; collect the click and apply it after the row
    // closes so no borrow is held across the closure.
    let mut clicked_preset: Option<AspectPreset> = None;
    ui.horizontal_wrapped(|ui| {
        for preset in ASPECT_PRESETS {
            let enabled = texture_valid || preset == AspectPreset::Free;
            if ui.add_enabled(enabled, Button::new(preset.label())).clicked() {
                clicked_preset = Some(preset);
            }
        }
    });
    if let Some(preset) = clicked_preset {
        crop.apply_aspect(preset, texture_width, texture_height);
    }

    ui.add_space(4.0);
    if ui.button("Reset").clicked() {
        crop.reset();
    }

    crop.sanitize();
}

/// [`render_crop_panel`] with the texture size in whole pixels (the
/// shape preview/probe code reports, e.g. `[u32; 2]`).
pub fn render_crop_panel_with_size(
    ui: &mut Ui,
    crop: &mut CropRect,
    texture_width: u32,
    texture_height: u32,
) {
    render_crop_panel(ui, crop, texture_width as f32, texture_height as f32);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_close(actual: f32, expected: f32, what: &str) {
        assert!(
            (actual - expected).abs() < 1e-6,
            "{what}: {actual} != {expected}"
        );
    }

    fn assert_rect_close(actual: CropRect, expected: CropRect, what: &str) {
        assert_close(actual.left, expected.left, &format!("{what}.left"));
        assert_close(actual.top, expected.top, &format!("{what}.top"));
        assert_close(actual.right, expected.right, &format!("{what}.right"));
        assert_close(actual.bottom, expected.bottom, &format!("{what}.bottom"));
    }

    /// The sanitized invariants every rect must satisfy.
    fn assert_sanitized(rect: CropRect, what: &str) {
        for (name, edge) in [
            ("left", rect.left),
            ("top", rect.top),
            ("right", rect.right),
            ("bottom", rect.bottom),
        ] {
            assert!(
                (MIN_EDGE_FRACTION..=MAX_EDGE_FRACTION).contains(&edge),
                "{what}.{name} = {edge} out of 0..=0.9"
            );
        }
        assert!(rect.left + rect.right < 1.0, "{what}: left+right = {}",
            rect.left + rect.right);
        assert!(rect.top + rect.bottom < 1.0, "{what}: top+bottom = {}",
            rect.top + rect.bottom);
        assert!(rect.width_fraction() > 0.0, "{what}: width");
        assert!(rect.height_fraction() > 0.0, "{what}: height");
    }

    /// Visible pixel aspect of `rect` on a `w`×`h` texture.
    fn visible_aspect(rect: CropRect, w: f32, h: f32) -> f32 {
        (rect.width_fraction() * w) / (rect.height_fraction() * h)
    }

    // --- sanitize ----------------------------------------------------------

    #[test]
    fn default_is_identity_no_crop() {
        let rect = CropRect::default();
        assert_eq!(rect, CropRect { left: 0.0, top: 0.0, right: 0.0, bottom: 0.0 });
        assert!(rect.is_identity());
        assert_eq!(rect.width_fraction(), 1.0);
        assert_eq!(rect.height_fraction(), 1.0);
        assert_eq!(rect.center_x(), 0.5);
        assert_eq!(rect.center_y(), 0.5);
    }

    #[test]
    fn sanitize_clamps_each_edge_into_0_to_0_9() {
        let mut rect = CropRect { left: -0.5, top: 2.0, right: 0.95, bottom: -1.0 };
        rect.sanitize();
        // top/right clamped to 0.9; pairs (0 + 0.9) stay under 0.99.
        assert_eq!(rect, CropRect { left: 0.0, top: 0.9, right: 0.9, bottom: 0.0 });
        assert_sanitized(rect, "clamped");

        assert_eq!(clamp_edge(f32::NAN), 0.0);
        assert_eq!(clamp_edge(f32::INFINITY), 0.0);
        assert_eq!(clamp_edge(f32::NEG_INFINITY), 0.0);
        assert_eq!(clamp_edge(-3.0), MIN_EDGE_FRACTION);
        assert_eq!(clamp_edge(0.45), 0.45);
        assert_eq!(clamp_edge(7.0), MAX_EDGE_FRACTION);
    }

    #[test]
    fn sanitize_non_finite_edges_fall_back_to_zero() {
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut rect = CropRect { left: bad, top: bad, right: bad, bottom: bad };
            rect.sanitize();
            assert_eq!(rect, CropRect::default(), "edge {bad}");
        }
    }

    #[test]
    fn sanitize_leaves_in_range_values_unchanged() {
        let rect = CropRect { left: 0.1, top: 0.2, right: 0.3, bottom: 0.05 };
        assert_eq!(rect.sanitized(), rect);
        assert_eq!(CropRect::new(0.1, 0.2, 0.3, 0.05), rect);

        // Exactly at the per-edge cap, opposite edge 0: pair sum 0.9.
        let capped = CropRect { left: 0.9, top: 0.0, right: 0.0, bottom: 0.9 };
        assert_eq!(capped.sanitized(), capped);
    }

    #[test]
    fn sanitize_scales_over_full_pairs_proportionally() {
        // left + right = 1.6 > 0.99: both scale by 0.99 / 1.6.
        let mut rect = CropRect { left: 0.8, top: 0.0, right: 0.8, bottom: 0.0 };
        rect.sanitize();
        assert_close(rect.left, 0.495, "left");
        assert_close(rect.right, 0.495, "right");
        assert_close(rect.left + rect.right, MAX_EDGE_PAIR_FRACTION, "left+right");
        assert_close(rect.width_fraction(), MIN_VISIBLE_FRACTION, "visible width");

        // Unequal pair keeps its ratio (0.9 : 0.3 = 3 : 1).
        let mut rect = CropRect { left: 0.9, top: 0.0, right: 0.3, bottom: 0.0 };
        rect.sanitize();
        assert_close(rect.left, 0.7425, "left");
        assert_close(rect.right, 0.2475, "right");
        assert_close(rect.left / rect.right, 3.0, "ratio preserved");

        // top + bottom is handled the same way.
        let mut rect = CropRect { left: 0.0, top: 0.9, right: 0.0, bottom: 0.9 };
        rect.sanitize();
        assert_close(rect.top, 0.495, "top");
        assert_close(rect.bottom, 0.495, "bottom");
        assert_close(rect.height_fraction(), MIN_VISIBLE_FRACTION, "visible height");
    }

    #[test]
    fn sanitize_pair_at_zero_and_at_the_limit_is_untouched() {
        // Sum exactly 0.0 and exactly `MAX_EDGE_PAIR_FRACTION`
        // (`MAX / 2 + MAX / 2` is exact in `f32`): the `>` bound
        // leaves both pairs unchanged.
        let mut low = 0.0;
        let mut high = 0.0;
        sanitize_pair(&mut low, &mut high);
        assert_eq!((low, high), (0.0, 0.0));

        let half = MAX_EDGE_PAIR_FRACTION / 2.0;
        let (mut low, mut high) = (half, half);
        sanitize_pair(&mut low, &mut high);
        assert_eq!((low, high), (half, half));
    }

    #[test]
    fn sanitize_pair_just_over_the_limit_lands_on_the_limit() {
        // left + right = 1.0 was all it took to be over-full.
        let rect = CropRect { left: 0.5, top: 0.25, right: 0.5, bottom: 0.25 }.sanitized();
        assert_close(rect.left + rect.right, MAX_EDGE_PAIR_FRACTION, "left+right");
        assert_close(rect.top + rect.bottom, 0.5, "top+bottom untouched");
        assert_sanitized(rect, "pair at limit");
    }

    #[test]
    fn sanitize_invariants_hold_across_extreme_inputs() {
        let cases = [
            CropRect { left: 0.9, top: 0.9, right: 0.9, bottom: 0.9 },
            CropRect { left: 5.0, top: -5.0, right: 5.0, bottom: -5.0 },
            CropRect { left: 0.9, top: 0.9, right: 0.0, bottom: 0.0 },
            CropRect { left: 0.0, top: 0.0, right: 0.9, bottom: 0.9 },
            CropRect { left: f32::NAN, top: 0.9, right: 0.9, bottom: 0.9 },
            CropRect { left: 0.34, top: 0.33, right: 0.33, bottom: 0.34 },
        ];
        for (index, case) in cases.iter().enumerate() {
            let clean = case.sanitized();
            assert_sanitized(clean, &format!("case {index}"));
            // Sanitizing again is a no-op (up to float rounding at the
            // pair-sum boundary).
            assert_rect_close(clean.sanitized(), clean, &format!("case {index}"));
        }
    }

    #[test]
    fn sanitized_copy_does_not_mutate_and_reset_restores_identity() {
        let raw = CropRect { left: 2.0, top: 0.5, right: 2.0, bottom: 0.5 };
        let clean = raw.sanitized();
        assert_eq!(raw.left, 2.0, "input untouched");
        assert_sanitized(clean, "copy");

        let mut rect = CropRect::new(0.4, 0.3, 0.2, 0.1);
        rect.reset();
        assert_eq!(rect, CropRect::default());
        assert!(rect.is_identity());
    }

    #[test]
    fn width_and_height_fractions_use_the_sanitized_rect() {
        let rect = CropRect { left: 0.9, top: 0.0, right: 0.9, bottom: 0.25 };
        assert_close(rect.width_fraction(), MIN_VISIBLE_FRACTION, "width");
        assert_close(rect.height_fraction(), 0.75, "height");
        assert_close(rect.center_x(), 0.5, "center_x of scaled pair");
        // center_y: top 0 + 0.75 / 2.
        assert_close(rect.center_y(), 0.375, "center_y");
    }

    // --- aspect presets ------------------------------------------------------

    #[test]
    fn preset_labels_aspects_and_order() {
        let labels: Vec<&str> = ASPECT_PRESETS.iter().map(|p| p.label()).collect();
        assert_eq!(
            labels,
            ["Free", "9:16", "1:1", "16:9", "4:3", "3:4", "4:5", "21:9"]
        );
        assert_eq!(AspectPreset::ALL.len(), 8);
        assert_eq!(AspectPreset::default(), AspectPreset::Free);

        assert_eq!(AspectPreset::Free.aspect(), None);
        assert_close(AspectPreset::Portrait9x16.aspect().unwrap(), 9.0 / 16.0, "9:16");
        assert_eq!(AspectPreset::Square1x1.aspect(), Some(1.0));
        assert_close(AspectPreset::Landscape16x9.aspect().unwrap(), 16.0 / 9.0, "16:9");
        assert_close(AspectPreset::Classic4x3.aspect().unwrap(), 4.0 / 3.0, "4:3");
        assert_close(AspectPreset::Portrait3x4.aspect().unwrap(), 3.0 / 4.0, "3:4");
        assert_close(AspectPreset::Portrait4x5.aspect().unwrap(), 4.0 / 5.0, "4:5");
        assert_close(AspectPreset::Cinema21x9.aspect().unwrap(), 21.0 / 9.0, "21:9");

        // The spec-named presets exist with those spellings.
        assert_eq!(AspectPreset::Portrait9x16.label(), "9:16");
        assert_eq!(AspectPreset::Square1x1.label(), "1:1");
        assert_eq!(AspectPreset::Landscape16x9.label(), "16:9");
        assert_eq!(AspectPreset::Free.label(), "Free");
    }

    #[test]
    fn preset_parsing_accepts_labels_and_rejects_the_rest() {
        for preset in ASPECT_PRESETS {
            assert_eq!(AspectPreset::from_label(preset.label()), Some(preset));
            assert_eq!(preset.label().parse::<AspectPreset>(), Ok(preset));
            assert_eq!(preset.to_string(), preset.label());
        }
        assert_eq!(AspectPreset::from_label("9x16"), Some(AspectPreset::Portrait9x16));
        assert_eq!(AspectPreset::from_label(" 16:9 "), Some(AspectPreset::Landscape16x9));
        assert_eq!(AspectPreset::from_label("free"), Some(AspectPreset::Free));
        assert_eq!(AspectPreset::from_label("16/9"), None);
        assert_eq!(AspectPreset::from_label(""), None);
        assert_eq!("wide".parse::<AspectPreset>(), Err(()));
    }

    // --- fit_aspect ------------------------------------------------------------

    #[test]
    fn fit_aspect_free_returns_the_sanitized_rect_unchanged() {
        let rect = CropRect::new(0.1, 0.2, 0.3, 0.05);
        assert_eq!(fit_aspect(rect, AspectPreset::Free, 1920.0, 1080.0), rect);
        assert_eq!(rect.fit_aspect(AspectPreset::Free, 1920.0, 1080.0), rect);
    }

    #[test]
    fn fit_aspect_matching_texture_aspect_leaves_full_rect_alone() {
        // 16:9 preset on a 1920x1080 texture: already exact.
        let fitted = fit_aspect(CropRect::default(), AspectPreset::Landscape16x9, 1920.0, 1080.0);
        assert_eq!(fitted, CropRect::default());

        // 9:16 preset on a 1080x1920 texture: already exact.
        let fitted = fit_aspect(CropRect::default(), AspectPreset::Portrait9x16, 1080.0, 1920.0);
        assert_eq!(fitted, CropRect::default());
    }

    #[test]
    fn fit_aspect_square_centres_in_landscape_texture() {
        // 1080x1080 px of 1920x1080: width fraction 0.5625, centred.
        let fitted = fit_aspect(CropRect::default(), AspectPreset::Square1x1, 1920.0, 1080.0);
        assert_rect_close(
            fitted,
            CropRect { left: 0.21875, top: 0.0, right: 0.21875, bottom: 0.0 },
            "1:1 in 1920x1080",
        );
        assert_close(visible_aspect(fitted, 1920.0, 1080.0), 1.0, "pixel aspect");
    }

    #[test]
    fn fit_aspect_portrait_centres_in_landscape_texture() {
        // 9:16 of 1080 px height = 607.5 px wide = 0.31640625 of width.
        let fitted = fit_aspect(CropRect::default(), AspectPreset::Portrait9x16, 1920.0, 1080.0);
        assert_rect_close(
            fitted,
            CropRect { left: 0.341_796_88, top: 0.0, right: 0.341_796_88, bottom: 0.0 },
            "9:16 in 1920x1080",
        );
        assert_close(visible_aspect(fitted, 1920.0, 1080.0), 9.0 / 16.0, "pixel aspect");
    }

    #[test]
    fn fit_aspect_wider_preset_shrinks_height_instead() {
        // 21:9 is wider than the 16:9 texture: full width, centred
        // height of 1920 * 9/21 px = 0.761904... of the height.
        let fitted = fit_aspect(CropRect::default(), AspectPreset::Cinema21x9, 1920.0, 1080.0);
        assert_close(fitted.left, 0.0, "left");
        assert_close(fitted.right, 0.0, "right");
        assert_close(fitted.top, 0.11904762, "top");
        assert_close(fitted.bottom, 0.11904762, "bottom");
        assert_close(
            visible_aspect(fitted, 1920.0, 1080.0),
            21.0 / 9.0,
            "pixel aspect",
        );
    }

    #[test]
    fn fit_aspect_on_portrait_texture() {
        // 16:9 on 1080x1920: height 607.5 px = 0.31640625 of height.
        let fitted = fit_aspect(CropRect::default(), AspectPreset::Landscape16x9, 1080.0, 1920.0);
        assert_rect_close(
            fitted,
            CropRect { left: 0.0, top: 0.341_796_88, right: 0.0, bottom: 0.341_796_88 },
            "16:9 in 1080x1920",
        );

        // 1:1 on 1080x1920: height fraction 0.5625, centred.
        let fitted = fit_aspect(CropRect::default(), AspectPreset::Square1x1, 1080.0, 1920.0);
        assert_rect_close(
            fitted,
            CropRect { left: 0.0, top: 0.21875, right: 0.0, bottom: 0.21875 },
            "1:1 in 1080x1920",
        );
    }

    #[test]
    fn fit_aspect_keeps_the_current_centre_and_never_expands() {
        // Visible 0.6 x 0.6 of a 1920x1080 texture, centre (0.4, 0.5):
        // 1152x648 px.
        let rect = CropRect::new(0.1, 0.2, 0.3, 0.2);
        let fitted = fit_aspect(rect, AspectPreset::Square1x1, 1920.0, 1080.0);
        // Keep the 648 px height; width becomes 648 px = 0.3375 of the
        // texture width, centred on x=0.4.
        assert_rect_close(
            fitted,
            CropRect { left: 0.23125, top: 0.2, right: 0.43125, bottom: 0.2 },
            "1:1 inside cropped rect",
        );
        assert_close(fitted.center_x(), 0.4, "centre x preserved");
        assert_close(fitted.center_y(), 0.5, "centre y preserved");
        assert!(fitted.width_fraction() <= rect.width_fraction());
        assert!(fitted.height_fraction() <= rect.height_fraction());

        // 9:16 keeps the height too: width 364.5 px = 0.18984375.
        let fitted = fit_aspect(rect, AspectPreset::Portrait9x16, 1920.0, 1080.0);
        assert_rect_close(
            fitted,
            CropRect { left: 0.305_078_12, top: 0.2, right: 0.505_078_14, bottom: 0.2 },
            "9:16 inside cropped rect",
        );
    }

    #[test]
    fn fit_aspect_in_texture_is_full_frame_fit() {
        for preset in ASPECT_PRESETS {
            assert_eq!(
                fit_aspect_in_texture(preset, 1280.0, 720.0),
                fit_aspect(CropRect::default(), preset, 1280.0, 720.0),
                "{preset:?}"
            );
        }
        // ...and equals the texture-aspect form.
        assert_eq!(
            fit_aspect_in_texture(AspectPreset::Square1x1, 1920.0, 1080.0),
            fit_aspect_for_texture_aspect(CropRect::default(), AspectPreset::Square1x1, 16.0 / 9.0)
        );
    }

    #[test]
    fn fit_aspect_invalid_texture_returns_sanitized_rect() {
        let rect = CropRect::new(0.1, 0.1, 0.1, 0.1);
        for (w, h) in [
            (0.0, 1080.0),
            (1920.0, 0.0),
            (-1920.0, 1080.0),
            (1920.0, -1080.0),
            (f32::NAN, 1080.0),
            (1920.0, f32::INFINITY),
        ] {
            assert_eq!(
                fit_aspect(rect, AspectPreset::Square1x1, w, h),
                rect,
                "texture {w}x{h}"
            );
            assert_eq!(
                fit_aspect_for_texture_aspect(rect, AspectPreset::Square1x1, w / h),
                rect.sanitized(),
                "texture aspect from {w}x{h}"
            );
        }
        assert_eq!(
            fit_aspect_for_texture_aspect(rect, AspectPreset::Portrait9x16, 0.0),
            rect
        );
        assert_eq!(
            fit_aspect_for_texture_aspect(rect, AspectPreset::Portrait9x16, f32::NAN),
            rect
        );
    }

    #[test]
    fn fit_aspect_result_is_sanitized_and_exact_for_all_presets() {
        let rects = [
            CropRect::default(),
            CropRect::new(0.1, 0.2, 0.3, 0.2),
            CropRect::new(0.45, 0.05, 0.05, 0.45),
        ];
        let textures = [(1920.0, 1080.0), (1080.0, 1920.0), (1000.0, 1000.0), (640.0, 480.0)];
        for rect in rects {
            for (w, h) in textures {
                for preset in ASPECT_PRESETS {
                    let fitted = fit_aspect(rect, preset, w, h);
                    assert_sanitized(fitted, &format!("{preset:?} on {w}x{h}"));
                    // Never larger than the (sanitized) starting rect.
                    assert!(
                        fitted.width_fraction() <= rect.width_fraction() + 1e-6,
                        "{preset:?}"
                    );
                    assert!(
                        fitted.height_fraction() <= rect.height_fraction() + 1e-6,
                        "{preset:?}"
                    );
                    if let Some(target) = preset.aspect() {
                        let actual = visible_aspect(fitted, w, h);
                        assert!(
                            (actual - target).abs() / target < 1e-4,
                            "{preset:?} on {w}x{h}: aspect {actual} != {target}"
                        );
                    }
                }
            }
        }
        // apply_aspect mutates in place with the same result.
        let mut rect = CropRect::default();
        rect.apply_aspect(AspectPreset::Square1x1, 1920.0, 1080.0);
        assert_eq!(rect, fit_aspect_in_texture(AspectPreset::Square1x1, 1920.0, 1080.0));
    }

    #[test]
    fn fit_aspect_into_a_sliver_rect_stays_valid() {
        // Sanitizes to a 1% x 1% sliver: no preset can keep its exact
        // aspect there without breaching a sanitize limit, so only
        // validity (never the exact aspect) is asserted here.
        let sliver = CropRect { left: 0.9, top: 0.9, right: 0.9, bottom: 0.9 };
        for preset in ASPECT_PRESETS {
            let fitted = fit_aspect(sliver, preset, 1920.0, 1080.0);
            assert_sanitized(fitted, &format!("sliver {preset:?}"));
            assert!(fitted.width_fraction() <= sliver.width_fraction() + 1e-6);
            assert!(fitted.height_fraction() <= sliver.height_fraction() + 1e-6);
        }
    }

    // --- model conversion ------------------------------------------------------

    #[test]
    fn to_model_crop_maps_edges_to_xywh_fractions() {
        let model = CropRect::default().to_model_crop();
        assert_eq!(model, model::Crop { x: 0.0, y: 0.0, width: 1.0, height: 1.0 });

        let rect = CropRect::new(0.1, 0.2, 0.3, 0.05);
        let model = rect.to_model_crop();
        assert!((model.x - 0.1).abs() < 1e-6, "x {}", model.x);
        assert!((model.y - 0.2).abs() < 1e-6, "y {}", model.y);
        assert!((model.width - 0.6).abs() < 1e-6, "width {}", model.width);
        assert!((model.height - 0.75).abs() < 1e-6, "height {}", model.height);

        // Free-function form agrees.
        assert_eq!(to_model_crop(&rect), model);
        // Serialises with core's field spellings on Transform.crop.
        // (Values are f32 widened to f64, so assert the keys, not the
        // exact decimal rendering.)
        let json = serde_json::to_string(&model).unwrap();
        for key in ["\"x\":", "\"y\":", "\"width\":", "\"height\":"] {
            assert!(json.contains(key), "{json}");
        }
    }

    #[test]
    fn to_model_crop_sanitizes_without_mutating() {
        let raw = CropRect { left: 0.9, top: 0.0, right: 0.9, bottom: 0.0 };
        let model = raw.to_model_crop();
        // Pair scaled to 0.495 + 0.495, leaving the 1% sliver.
        assert!((model.x - 0.495).abs() < 1e-6, "x {}", model.x);
        assert!((model.width - MIN_VISIBLE_FRACTION as f64).abs() < 1e-6, "width {}", model.width);
        assert_eq!(model.y, 0.0);
        assert_eq!(model.height, 1.0);
        assert_eq!(raw.left, 0.9, "input untouched");
        assert_eq!(raw.right, 0.9, "input untouched");
    }

    #[test]
    fn to_model_crop_option_is_none_only_for_identity() {
        assert_eq!(CropRect::default().to_model_crop_option(), None);
        // Unsanitized all-zero-ish rects are identity too.
        assert_eq!(CropRect { left: -1.0, top: f32::NAN, right: 0.0, bottom: 0.0 }.to_model_crop_option(), None);

        let rect = CropRect::new(0.25, 0.0, 0.0, 0.0);
        assert_eq!(rect.to_model_crop_option(), Some(rect.to_model_crop()));
    }

    #[test]
    fn from_model_crop_maps_xywh_back_to_edges() {
        let rect = CropRect::from_model_crop(&model::Crop {
            x: 0.25,
            y: 0.1,
            width: 0.5,
            height: 0.7,
        });
        assert_rect_close(
            rect,
            CropRect { left: 0.25, top: 0.1, right: 0.25, bottom: 0.2 },
            "from model",
        );
        assert_sanitized(rect, "from model");
    }

    #[test]
    fn model_crop_round_trips_through_crop_rect() {
        // Rect -> model -> rect.
        for rect in [
            CropRect::default(),
            CropRect::new(0.1, 0.2, 0.3, 0.05),
            CropRect::new(0.45, 0.45, 0.45, 0.45),
            CropRect::new(0.0, 0.5, 0.25, 0.0),
        ] {
            let back = CropRect::from_model_crop(&rect.to_model_crop());
            assert_rect_close(back, rect, "rect round trip");
        }

        // Model -> rect -> model (representable crops only).
        for crop in [
            model::Crop { x: 0.0, y: 0.0, width: 1.0, height: 1.0 },
            model::Crop { x: 0.2, y: 0.25, width: 0.6, height: 0.5 },
            model::Crop { x: 0.1, y: 0.0, width: 0.8, height: 0.9 },
        ] {
            let back = CropRect::from_model_crop(&crop).to_model_crop();
            assert!((back.x - crop.x).abs() < 1e-6, "x {} vs {}", back.x, crop.x);
            assert!((back.y - crop.y).abs() < 1e-6, "y {} vs {}", back.y, crop.y);
            assert!((back.width - crop.width).abs() < 1e-6, "width");
            assert!((back.height - crop.height).abs() < 1e-6, "height");
        }
    }

    #[test]
    fn from_model_crop_sanitizes_invalid_model_values() {
        // x=-0.5 -> left 0; width=2 -> right = 1-(-0.5)-2 < 0 -> 0;
        // y=NaN -> top 0; height=0 -> bottom = 1 -> clamped 0.9.
        let rect = CropRect::from_model_crop(&model::Crop {
            x: -0.5,
            y: f64::NAN,
            width: 2.0,
            height: 0.0,
        });
        assert_eq!(rect, CropRect { left: 0.0, top: 0.0, right: 0.0, bottom: 0.9 });

        // Non-finite width/height fall back to the full texture.
        let rect = CropRect::from_model_crop(&model::Crop {
            x: 0.1,
            y: 0.2,
            width: f64::INFINITY,
            height: f64::NAN,
        });
        assert_close(rect.left, 0.1, "left");
        assert_close(rect.top, 0.2, "top");
        assert_close(rect.right, 0.0, "right (full width from x=0.1 clamps at pair)");
        assert_sanitized(rect, "non-finite model size");
    }
}
