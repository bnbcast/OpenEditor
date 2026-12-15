//! Crop panel prototype (T554): per-edge crop fractions, aspect-preset
//! fitting inside the source texture rect, an egui panel (one slider
//! plus a numeric `%` `DragValue` per edge, preset buttons, reset), and
//! pure conversion to/from [`crate::model::Crop`].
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
//!
//! Direct manipulation on the preview (T790) is pure geometry only —
//! no egui interact is wired here. The preview/app side owns pointer
//! events and supplies the picture-mapped crop rect plus, per drag
//! frame, egui's per-frame `drag_delta()` in screen px:
//!
//! ```ignore
//! // `picture_rect` = the FULL (uncropped) frame rect on screen.
//! let screen_crop = crop::crop_rect_in_picture(&self.crop, picture_rect);
//! // On press: `let handle = crop::handle_at(screen_crop, pos, crop::HANDLE_TOLERANCE_PX);`
//! // Each drag frame, with the handle captured on press:
//! if let Some(handle) = active_handle {
//!     let start = self.crop;
//!     self.crop = crop::apply_handle_drag(&start, handle, response.drag_delta(), picture_rect);
//! }
//! ```
//!
//! `apply_handle_drag` expects the per-frame delta applied to the
//! current rect; a cumulative delta since press must instead be
//! applied to the snapshot taken at press time. Passing the cropped
//! screen rect as `picture_rect` would be wrong — the conversion
//! denominator must stay the full picture size.

use std::str::FromStr;

use egui::{Button, DragValue, Pos2, Rect, Slider, Ui, Vec2};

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
/// Largest single-edge percentage (`MAX_EDGE_FRACTION * 100`, i.e.
/// `90.0`): the `DragValue` range in the panel and the clamp bound of
/// [`edge_from_percent`].
pub const MAX_EDGE_PERCENT: f32 = MAX_EDGE_FRACTION * 100.0;

/// Clamp one edge fraction into `0.0..=0.9`.
///
/// Non-finite input falls back to `0.0` (no shave on that edge).
pub fn clamp_edge(value: f32) -> f32 {
    if value.is_finite() {
        let clamped = value.clamp(MIN_EDGE_FRACTION, MAX_EDGE_FRACTION);
        // `f32::clamp` returns `-0.0` unchanged for a `-0.0` input;
        // normalize so sign-bit checks and equality with `0.0`
        // literals behave (sanitize contract).
        if clamped == 0.0 { 0.0 } else { clamped }
    } else {
        0.0
    }
}

/// One edge fraction as percentage points (`0.0..=MAX_EDGE_PERCENT`):
/// `clamp_edge(edge) * 100.0`, so the edge is sanitised exactly as in
/// [`CropRect::sanitize`] first (non-finite -> `0.0`, `< 0` -> `0.0`,
/// `> 0.9` -> `90.0`). Inverse of [`edge_from_percent`] for a single
/// edge. Pure.
pub fn edge_percent(edge: f32) -> f32 {
    clamp_edge(edge) * 100.0
}

/// Percentage points to an edge fraction: finite input is clamped to
/// `0.0..=MAX_EDGE_PERCENT` and divided by `100.0`; non-finite input
/// falls back to `MIN_EDGE_FRACTION` (`0.0`), mirroring [`clamp_edge`]
/// (so `+inf` yields `0.0`, not `0.9`). Single-edge only — the
/// opposite-edge pair sum is not enforced here;
/// [`CropRect::sanitize`] (`sanitize_pair`) handles that. Pure.
pub fn edge_from_percent(pct: f32) -> f32 {
    if pct.is_finite() {
        let edge = pct.clamp(MIN_EDGE_FRACTION * 100.0, MAX_EDGE_PERCENT) / 100.0;
        if edge == 0.0 { 0.0 } else { edge }
    } else {
        MIN_EDGE_FRACTION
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
        model::Crop { extra: std::collections::BTreeMap::new(),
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

/// Named aspect-ratio presets as `(label, target width / height)`
/// pairs, for integer-pixel callers of [`crop_to_aspect`] /
/// [`preset_crop`].
///
/// This is a separate, narrower list than [`ASPECT_PRESETS`] — which
/// already names the [`AspectPreset`] panel order (`Free`, `9:16`,
/// `1:1`, `16:9`, `4:3`, `3:4`, `4:5`, `21:9`) — hence the distinct
/// name; the six ratios here are exactly the presets
/// [`preset_crop`] accepts.
pub const ASPECT_PRESET_RATIOS: &[(&str, f64)] = &[
    ("16:9", 16.0 / 9.0),
    ("9:16", 9.0 / 16.0),
    ("4:3", 4.0 / 3.0),
    ("3:4", 3.0 / 4.0),
    ("1:1", 1.0),
    ("21:9", 21.0 / 9.0),
];

/// The largest centred rect with aspect `target_ratio`
/// (`visible width / visible height`, in source pixels) that fits
/// inside a `source_w` × `source_h` source, expressed as
/// [`CropRect`] shave fractions.
///
/// Derivation: with visible fractions `vw`/`vh` of the source width
/// and height, the visible pixel aspect is
/// `(vw * source_w) / (vh * source_h) = target_ratio`. Maximising
/// the visible area sets one fraction to `1.0`:
///
/// - source wider than the target (`source_w / source_h >=
///   target_ratio`): keep the full height (`vh = 1`) and shrink the
///   width, `vw = target_ratio / src_ar`;
/// - source narrower than the target: keep the full width
///   (`vw = 1`) and shrink the height, `vh = src_ar / target_ratio`;
/// - equal aspects keep the whole frame (`vw = vh = 1`, identity).
///
/// Unified: `vw = min(1, target_ratio / src_ar)` and
/// `vh = min(1, src_ar / target_ratio)`, centred so
/// `left = right = (1 - vw) / 2` and `top = bottom = (1 - vh) / 2`.
/// E.g. `1920×1080` to `9:16`: `vw = (9/16) / (16/9) = 0.31640625`,
/// so `left = right = 0.341796875` and `top = bottom = 0`.
///
/// The constructed rect is passed through [`CropRect::sanitize`], so
/// the result always satisfies the [`CropRect`] invariants; for
/// extreme ratios (visible fraction under [`MIN_VISIBLE_FRACTION`]
/// on an axis) sanitising widens that axis to the minimum visible
/// sliver and the aspect is then only approximate.
///
/// Zero source dimensions, or a non-finite / non-positive
/// `target_ratio`, yield the identity [`CropRect::default`] (full
/// frame, no crop). Pure. For the `f32` texture-panel spelling of
/// the same fit see [`fit_aspect_in_texture`].
pub fn crop_to_aspect(source_w: u32, source_h: u32, target_ratio: f64) -> CropRect {
    if source_w == 0 || source_h == 0 || !target_ratio.is_finite() || target_ratio <= 0.0 {
        return CropRect::default();
    }
    let src_ar = source_w as f64 / source_h as f64;
    let visible_w = (target_ratio / src_ar).min(1.0);
    let visible_h = (src_ar / target_ratio).min(1.0);
    let horizontal_shave = ((1.0 - visible_w) * 0.5) as f32;
    let vertical_shave = ((1.0 - visible_h) * 0.5) as f32;
    let mut rect = CropRect {
        left: horizontal_shave,
        top: vertical_shave,
        right: horizontal_shave,
        bottom: vertical_shave,
    };
    rect.sanitize();
    rect
}

/// [`crop_to_aspect`] for a named preset in [`ASPECT_PRESET_RATIOS`]:
/// `preset_crop(w, h, name)` is `Some(crop_to_aspect(w, h, ratio))`
/// when `name` matches a preset label, and `None` on a miss.
///
/// The name is matched case-insensitively, ignoring surrounding
/// whitespace, and the `9x16` spelling is accepted as well as
/// `9:16` (mirroring [`AspectPreset::from_label`]); anything else —
/// including `Free` and `4:5`, which are panel presets in
/// [`ASPECT_PRESETS`] but not ratios here — is `None`. A matching
/// name with invalid dimensions yields `Some` of the identity rect,
/// following [`crop_to_aspect`]'s invalid-input rule. Pure.
pub fn preset_crop(source_w: u32, source_h: u32, preset_name: &str) -> Option<CropRect> {
    let normalized = preset_name.trim().to_ascii_lowercase().replace('x', ":");
    let (_, ratio) = ASPECT_PRESET_RATIOS
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(&normalized))?;
    Some(crop_to_aspect(source_w, source_h, *ratio))
}

/// Default hit tolerance (screen px) around crop handles, used by
/// [`handle_at`] whenever the caller-supplied tolerance is not finite
/// and positive.
pub const HANDLE_TOLERANCE_PX: f32 = 8.0;

/// A direct-manipulation handle on the picture-mapped crop rect:
/// four corners, four edge midpoints' worth of edge band, and the
/// interior (`Move`). See [`handle_at`] for hit priority and
/// [`apply_handle_drag`] for drag semantics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CropHandle {
    /// Top-left corner: adjusts `left` and `top`.
    TopLeft,
    /// Top-right corner: adjusts `right` and `top`.
    TopRight,
    /// Bottom-left corner: adjusts `left` and `bottom`.
    BottomLeft,
    /// Bottom-right corner: adjusts `right` and `bottom`.
    BottomRight,
    /// Top edge: adjusts `top` only.
    Top,
    /// Bottom edge: adjusts `bottom` only.
    Bottom,
    /// Left edge: adjusts `left` only.
    Left,
    /// Right edge: adjusts `right` only.
    Right,
    /// Interior: shifts the whole visible rect, preserving its size.
    Move,
}

/// Sanitise a hit tolerance: finite and `> 0` values pass through,
/// everything else (zero, negative, NaN, infinite) falls back to
/// [`HANDLE_TOLERANCE_PX`].
fn sanitize_tolerance(tolerance_px: f32) -> f32 {
    if tolerance_px.is_finite() && tolerance_px > 0.0 {
        tolerance_px
    } else {
        HANDLE_TOLERANCE_PX
    }
}

/// Hit-test `point` (screen px, egui coordinates: y down) against
/// `rect`, the picture-mapped crop rect in px — i.e.
/// [`crop_rect_in_picture`] applied to the full picture rect.
///
/// Priority is strict:
///
/// 1. **Corners** — a square hit box (`|dx| <= tol && |dy| <= tol`)
///    around each corner point, checked `TopLeft`, `TopRight`,
///    `BottomLeft`, `BottomRight`;
/// 2. **Edges** — within `tol` perpendicular to the edge line segment
///    and within the segment's span along the edge, checked `Top`,
///    `Bottom`, `Left`, `Right`;
/// 3. **Interior** — inside the rect (but not caught above, including
///    points just inside an edge within `tol`, which the edge wins)
///    yields [`CropHandle::Move`];
/// 4. Anything else — outside every hit band — yields `None`.
///
/// `tolerance_px` is sanitised before use: non-finite
/// or non-positive values use [`HANDLE_TOLERANCE_PX`] (`8.0` px). An
/// inverted `rect` is normalised; a non-finite `point`, a non-finite
/// rect coordinate, or a zero-area rect yields `None`. Pure.
pub fn handle_at(rect: Rect, point: Pos2, tolerance_px: f32) -> Option<CropHandle> {
    if !point.x.is_finite()
        || !point.y.is_finite()
        || !rect.min.x.is_finite()
        || !rect.min.y.is_finite()
        || !rect.max.x.is_finite()
        || !rect.max.y.is_finite()
    {
        return None;
    }
    let min_x = rect.min.x.min(rect.max.x);
    let max_x = rect.min.x.max(rect.max.x);
    let min_y = rect.min.y.min(rect.max.y);
    let max_y = rect.min.y.max(rect.max.y);
    if max_x - min_x <= 0.0 || max_y - min_y <= 0.0 {
        return None;
    }
    let tol = sanitize_tolerance(tolerance_px);

    // Corners first: square hit box around the corner point.
    let near_corner = |cx: f32, cy: f32| {
        (point.x - cx).abs() <= tol && (point.y - cy).abs() <= tol
    };
    if near_corner(min_x, min_y) {
        return Some(CropHandle::TopLeft);
    }
    if near_corner(max_x, min_y) {
        return Some(CropHandle::TopRight);
    }
    if near_corner(min_x, max_y) {
        return Some(CropHandle::BottomLeft);
    }
    if near_corner(max_x, max_y) {
        return Some(CropHandle::BottomRight);
    }

    // Edges next: perpendicular distance within `tol`, projection
    // within the edge segment's span (endpoints inclusive).
    if (point.y - min_y).abs() <= tol && point.x >= min_x && point.x <= max_x {
        return Some(CropHandle::Top);
    }
    if (point.y - max_y).abs() <= tol && point.x >= min_x && point.x <= max_x {
        return Some(CropHandle::Bottom);
    }
    if (point.x - min_x).abs() <= tol && point.y >= min_y && point.y <= max_y {
        return Some(CropHandle::Left);
    }
    if (point.x - max_x).abs() <= tol && point.y >= min_y && point.y <= max_y {
        return Some(CropHandle::Right);
    }

    // Interior last.
    if point.x >= min_x && point.x <= max_x && point.y >= min_y && point.y <= max_y {
        return Some(CropHandle::Move);
    }
    None
}

/// Map a [`CropRect`] onto a picture rect in screen px: the rect of
/// `picture_rect` left visible by `crop`
/// (`left .. 1-right` by `top .. 1-bottom` of its size). This is the
/// `rect` argument [`handle_at`] expects. An empty, inverted or
/// non-finite `picture_rect` (zero/non-finite width or height) yields
/// a zero rect at the origin. Pure.
pub fn crop_rect_in_picture(crop: &CropRect, picture_rect: Rect) -> Rect {
    let width = picture_rect.width();
    let height = picture_rect.height();
    if !width.is_finite()
        || !height.is_finite()
        || width <= 0.0
        || height <= 0.0
        || !picture_rect.min.x.is_finite()
        || !picture_rect.min.y.is_finite()
    {
        return Rect::from_min_max(Pos2::ZERO, Pos2::ZERO);
    }
    let clean = crop.sanitized();
    Rect::from_min_max(
        Pos2::new(
            picture_rect.min.x + clean.left * width,
            picture_rect.min.y + clean.top * height,
        ),
        Pos2::new(
            picture_rect.min.x + (1.0 - clean.right) * width,
            picture_rect.min.y + (1.0 - clean.bottom) * height,
        ),
    )
}

/// Clamp `value` into `0.0..=0.9` and additionally so the pair with
/// `opposite` keeps at least [`MIN_VISIBLE_FRACTION`] visible
/// (`value + opposite <= MAX_EDGE_PAIR_FRACTION`). This mirrors the
/// panel sliders' per-edge cap (`render_crop_panel`'s `max_for`), so
/// dragging one edge never disturbs the opposite edge; the final
/// [`CropRect::sanitize`] in the drag functions is then a safety net.
fn clamp_edge_against(value: f32, opposite: f32) -> f32 {
    let upper = MAX_EDGE_FRACTION
        .min(MAX_EDGE_PAIR_FRACTION - opposite)
        .max(MIN_EDGE_FRACTION);
    if value.is_finite() {
        value.clamp(MIN_EDGE_FRACTION, upper)
    } else {
        MIN_EDGE_FRACTION
    }
}

/// Clamp a `Move` delta on one axis so the visible rect stays inside
/// the texture while preserving size exactly: the low edge
/// (`left`/`top`) must stay in `0.0..=MAX_EDGE_FRACTION` and the high
/// edge (`right`/`bottom`, which moves against the delta) likewise.
fn clamp_move_delta(delta: f32, low_edge: f32, high_edge: f32) -> f32 {
    let lo = (-low_edge).max(high_edge - MAX_EDGE_FRACTION);
    let hi = high_edge.min(MAX_EDGE_FRACTION - low_edge);
    if lo <= hi {
        delta.clamp(lo, hi)
    } else {
        // Unreachable for a sanitised rect; never panic on clamp
        // bounds, just don't move on this axis.
        0.0
    }
}

fn finite_or_zero(value: f32) -> f32 {
    if value.is_finite() {
        value
    } else {
        0.0
    }
}

/// Apply a direct-manipulation drag to `crop` given a handle and a
/// delta already expressed in texture fractions (pan right/down is
/// positive, egui screen direction).
///
/// Semantics per handle (`dx`/`dy` are the fraction deltas; only the
/// relevant component is used by edge handles):
///
/// - `Left`: `left += dx` · `Right`: `right -= dx` ·
///   `Top`: `top += dy` · `Bottom`: `bottom -= dy` — dragging a
///   visible edge right/down shrinks the crop from that side,
///   dragging it left/up grows it back toward the texture edge.
/// - Corners combine their two edges (e.g. `TopRight`: `right` and
///   `top`).
/// - `Move`: `left += dx`, `right -= dx`, `top += dy`, `bottom -= dy`,
///   with the shift clamped so the visible rect stays inside
///   `0..1` on both axes — width/height fractions are preserved
///   exactly.
///
/// Adjusted edges are clamped at the texture bound (`0`), at
/// [`MAX_EDGE_FRACTION`], and against the opposite edge so at least
/// [`MIN_VISIBLE_FRACTION`] stays visible; the constructed rect is
/// then passed through [`CropRect::sanitize`] as a safety net, so the
/// result always satisfies the invariants (see [`CropRect`]). The
/// input is sanitised first and never mutated; non-finite delta
/// components fall back to `0` on that axis, and finite deltas are
/// clamped to one full texture axis (`-1..=1`) before applying —
/// anything larger lands on the same clamps anyway. Pure. Prefer
/// [`apply_handle_drag`] when the delta is in screen px.
pub fn apply_handle_drag_frac(crop: &CropRect, handle: CropHandle, delta_frac: Vec2) -> CropRect {
    let clean = crop.sanitized();
    let dx = finite_or_zero(delta_frac.x).clamp(-1.0, 1.0);
    let dy = finite_or_zero(delta_frac.y).clamp(-1.0, 1.0);

    let mut out = clean;
    match handle {
        CropHandle::Left => out.left = clamp_edge_against(clean.left + dx, clean.right),
        CropHandle::Right => out.right = clamp_edge_against(clean.right - dx, clean.left),
        CropHandle::Top => out.top = clamp_edge_against(clean.top + dy, clean.bottom),
        CropHandle::Bottom => out.bottom = clamp_edge_against(clean.bottom - dy, clean.top),
        CropHandle::TopLeft => {
            out.left = clamp_edge_against(clean.left + dx, clean.right);
            out.top = clamp_edge_against(clean.top + dy, clean.bottom);
        }
        CropHandle::TopRight => {
            out.right = clamp_edge_against(clean.right - dx, clean.left);
            out.top = clamp_edge_against(clean.top + dy, clean.bottom);
        }
        CropHandle::BottomLeft => {
            out.left = clamp_edge_against(clean.left + dx, clean.right);
            out.bottom = clamp_edge_against(clean.bottom - dy, clean.top);
        }
        CropHandle::BottomRight => {
            out.right = clamp_edge_against(clean.right - dx, clean.left);
            out.bottom = clamp_edge_against(clean.bottom - dy, clean.top);
        }
        CropHandle::Move => {
            let mx = clamp_move_delta(dx, clean.left, clean.right);
            let my = clamp_move_delta(dy, clean.top, clean.bottom);
            out.left = clean.left + mx;
            out.right = clean.right - mx;
            out.top = clean.top + my;
            out.bottom = clean.bottom - my;
        }
    }
    out.sanitize();
    out
}

/// Convert one px delta component to a texture fraction via the
/// picture size on that axis, saturating to one full axis; a
/// non-finite delta or size yields `0` on that axis.
fn px_to_frac(delta_px: f32, picture_size: f32) -> f32 {
    if !delta_px.is_finite() || !picture_size.is_finite() || picture_size <= 0.0 {
        return 0.0;
    }
    let frac = delta_px / picture_size;
    if frac.is_nan() {
        0.0
    } else {
        frac.clamp(-1.0, 1.0)
    }
}

/// [`apply_handle_drag_frac`] with the delta in screen px: `delta_px`
/// (e.g. egui's per-frame `drag_delta()`) is converted to texture
/// fractions via `picture_rect`'s size — the on-screen rect of the
/// FULL, uncropped picture, never the cropped screen rect, so the
/// denominator does not shrink as the crop does. A zero, inverted or
/// non-finite picture size is a no-op returning the sanitised input;
/// a non-finite delta component falls back to `0` on that axis.
/// Pure. See [`apply_handle_drag_frac`] for per-handle semantics.
pub fn apply_handle_drag(
    crop: &CropRect,
    handle: CropHandle,
    delta_px: Vec2,
    picture_rect: Rect,
) -> CropRect {
    let width = picture_rect.width();
    let height = picture_rect.height();
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return crop.sanitized();
    }
    apply_handle_drag_frac(
        crop,
        handle,
        Vec2::new(px_to_frac(delta_px.x, width), px_to_frac(delta_px.y, height)),
    )
}

/// Alias of [`apply_handle_drag`] under the `drag_crop` spelling.
/// Pure; see [`apply_handle_drag`] for semantics.
pub fn drag_crop(
    crop: &CropRect,
    handle: CropHandle,
    delta_px: Vec2,
    picture_rect: Rect,
) -> CropRect {
    apply_handle_drag(crop, handle, delta_px, picture_rect)
}

/// Render the crop controls into `ui`: one slider per edge
/// (`0..=90%`, additionally capped by the opposite edge so the pair
/// always leaves at least [`MIN_VISIBLE_FRACTION`] visible), each row
/// carrying a numeric `%` [`DragValue`] beside the slider as its
/// readout/edit (the slider's own value label is hidden in favour of
/// it), a row of aspect-preset buttons ([`ASPECT_PRESETS`]; clicking
/// one shrinks the rect to that aspect inside the texture — see
/// [`fit_aspect`]), a visible-size readout, and a Reset button
/// restoring the identity rect.
///
/// Pair-clamp interaction: the slider is capped by its opposite edge
/// (`max_for`), but the `%` `DragValue` deliberately spans the full
/// per-edge `0..=MAX_EDGE_PERCENT` (`90%`) range. A typed/changed
/// percent goes through a temp bound to the widget, then
/// `edge_from_percent(pct)` is written into the edge and the rect is
/// sanitised (after every row, and again at the end). If the typed
/// edge over-fills its pair, `sanitize_pair` proportionally scales
/// *both* edges back to [`MAX_EDGE_PAIR_FRACTION`] — e.g. typing
/// `80%` Left with `50%` Right already present lands at
/// `80/130 * 99%` / `50/130 * 99%`, not at `80%` — preserving the
/// pair's ratio and never leaving a zero/negative visible area.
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
        ui.horizontal(|ui| {
            ui.add(
                Slider::new(value, MIN_EDGE_FRACTION..=max)
                    .text(text)
                    .clamping(egui::SliderClamping::Always)
                    .show_value(false),
            );
            // Numeric % readout/edit beside the slider: percent temp
            // bound to the DragValue, applied only on `changed()`.
            // Full 0..=90% range (not capped by the opposite edge);
            // the caller sanitises after the row, so an over-full
            // pair is scaled back by `sanitize_pair` (see doc above).
            let mut pct = edge_percent(*value);
            if ui
                .add(
                    DragValue::new(&mut pct)
                        .range(MIN_EDGE_FRACTION * 100.0..=MAX_EDGE_PERCENT)
                        .speed(1.0)
                        .suffix("%"),
                )
                .changed()
            {
                *value = edge_from_percent(pct);
            }
        });
    };
    // Sanitise after each row so a `DragValue` edit that over-fills a
    // pair is pair-scaled before the next row reads its opposite cap.
    edge_slider(ui, &mut crop.left, "Left", max_for(crop.right));
    crop.sanitize();
    edge_slider(ui, &mut crop.top, "Top", max_for(crop.bottom));
    crop.sanitize();
    edge_slider(ui, &mut crop.right, "Right", max_for(crop.left));
    crop.sanitize();
    edge_slider(ui, &mut crop.bottom, "Bottom", max_for(crop.top));
    crop.sanitize();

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

    // --- edge percent helpers + numeric panel edit (T1004) -------------------

    #[test]
    fn edge_percent_matrix_sanitizes_via_clamp_edge() {
        for (edge, expected) in [
            (0.0, 0.0),
            (0.1, 10.0),
            (0.45, 45.0),
            (0.9, 90.0),
            (-0.5, 0.0),
            (2.0, 90.0),
            (f32::NAN, 0.0),
            (f32::INFINITY, 0.0),
            (f32::NEG_INFINITY, 0.0),
        ] {
            assert_close(edge_percent(edge), expected, &format!("edge_percent({edge})"));
        }
        assert_eq!(MAX_EDGE_PERCENT, 90.0);
        assert_close(edge_percent(MAX_EDGE_FRACTION), MAX_EDGE_PERCENT, "at cap");
    }

    #[test]
    fn edge_from_percent_matrix_clamps_finite_else_zero() {
        for (pct, expected) in [
            (0.0, 0.0),
            (10.0, 0.1),
            (45.0, 0.45),
            (90.0, 0.9),
            (-10.0, 0.0),
            (180.0, 0.9),
            // Non-finite falls back to 0 (mirrors clamp_edge), even
            // for +inf, which must NOT saturate to the 0.9 cap.
            (f32::NAN, 0.0),
            (f32::INFINITY, 0.0),
            (f32::NEG_INFINITY, 0.0),
        ] {
            assert_close(
                edge_from_percent(pct),
                expected,
                &format!("edge_from_percent({pct})"),
            );
        }
        // Round trips in both directions (single edge, no pair cap).
        for pct in [0.0, 10.0, 12.5, 45.0, 90.0] {
            assert_close(edge_percent(edge_from_percent(pct)), pct, "pct round trip");
        }
        for edge in [0.0, 0.1, 0.125, 0.45, 0.9] {
            assert_close(edge_from_percent(edge_percent(edge)), edge, "edge round trip");
        }
    }

    #[test]
    fn edge_percent_setter_then_sanitize_scales_over_full_pair() {
        // The panel's numeric-edit path, applied directly: set the
        // edge fraction from percent, then sanitize(). Left 80%
        // typed over an existing Right 50%: the pair sum (1.30)
        // exceeds MAX_EDGE_PAIR_FRACTION, so sanitize_pair scales
        // BOTH edges by 0.99 / 1.30 (ratio 80:50 preserved).
        let mut rect = CropRect::new(0.0, 0.0, 0.5, 0.0);
        rect.left = edge_from_percent(80.0);
        rect.sanitize();
        assert!(
            rect.left + rect.right <= MAX_EDGE_PAIR_FRACTION + 1e-6,
            "left+right = {}",
            rect.left + rect.right
        );
        assert_close(rect.left + rect.right, MAX_EDGE_PAIR_FRACTION, "left+right at cap");
        assert_close(rect.left, 0.8 * (MAX_EDGE_PAIR_FRACTION / 1.3), "left scaled");
        assert_close(rect.right, 0.5 * (MAX_EDGE_PAIR_FRACTION / 1.3), "right scaled");
        assert_close(rect.left / rect.right, 80.0 / 50.0, "pair ratio preserved");
        assert_sanitized(rect, "left 80% + right 50%");

        // Same interaction on the vertical pair.
        let mut rect = CropRect::new(0.1, 0.0, 0.2, 0.5);
        rect.top = edge_from_percent(80.0);
        rect.sanitize();
        assert!(
            rect.top + rect.bottom <= MAX_EDGE_PAIR_FRACTION + 1e-6,
            "top+bottom = {}",
            rect.top + rect.bottom
        );
        assert_close(rect.top, 0.8 * (MAX_EDGE_PAIR_FRACTION / 1.3), "top scaled");
        assert_close(rect.bottom, 0.5 * (MAX_EDGE_PAIR_FRACTION / 1.3), "bottom scaled");
        assert_close(rect.left, 0.1, "horizontal pair untouched");
        assert_close(rect.right, 0.2, "horizontal pair untouched");
        assert_sanitized(rect, "top 80% + bottom 50%");

        // In-range typed percent is untouched by sanitize.
        let mut rect = CropRect::new(0.0, 0.0, 0.5, 0.0);
        rect.left = edge_from_percent(30.0);
        rect.sanitize();
        assert_close(rect.left, 0.3, "left 30% in range");
        assert_close(rect.right, 0.5, "right untouched in range");

        // Typed percent above the per-edge cap clamps to 90% first.
        let mut rect = CropRect {
            left: edge_from_percent(150.0),
            ..Default::default()
        };
        rect.sanitize();
        assert_close(rect.left, 0.9, "left clamped to 90%");
        assert_sanitized(rect, "left 150%");
    }

    #[test]
    fn render_crop_panel_smoke_sanitizes_and_leaves_valid_rect_unchanged() {
        use egui::{Context, RawInput};

        let ctx = Context::default();
        // No input events: sliders/DragValues must not move a valid
        // rect on their own; rendering proves the rows run headless.
        let mut rect = CropRect::new(0.1, 0.2, 0.3, 0.05);
        let before = rect;
        let _ = ctx.run(RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_crop_panel(ui, &mut rect, 1920.0, 1080.0);
            });
        });
        assert_eq!(rect, before, "valid rect unchanged without input");
        assert_sanitized(rect, "smoke valid");

        // Panel sanitizes before/after the widgets: over-full pair
        // scales to the cap, NaN -> 0, over-cap -> 0.9.
        let mut dirty = CropRect { left: 0.8, top: f32::NAN, right: 0.5, bottom: 2.0 };
        let _ = ctx.run(RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_crop_panel(ui, &mut dirty, 1920.0, 1080.0);
            });
        });
        assert_sanitized(dirty, "smoke dirty");
        assert!(
            dirty.left + dirty.right <= MAX_EDGE_PAIR_FRACTION + 1e-6,
            "left+right = {}",
            dirty.left + dirty.right
        );
        assert_close(dirty.top, 0.0, "smoke dirty top");
        assert_close(dirty.bottom, 0.9, "smoke dirty bottom");

        // Identity rect with an unavailable texture size renders too
        // (aspect presets disabled label, no panic).
        let mut empty = CropRect::default();
        let _ = ctx.run(RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_crop_panel(ui, &mut empty, 0.0, 0.0);
            });
        });
        assert_eq!(empty, CropRect::default());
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

    // --- crop_to_aspect / preset_crop (T891) --------------------------------

    #[test]
    fn crop_to_aspect_ratios_table_is_the_six_spec_presets() {
        let expected: [(&str, f64); 6] = [
            ("16:9", 16.0 / 9.0),
            ("9:16", 9.0 / 16.0),
            ("4:3", 4.0 / 3.0),
            ("3:4", 3.0 / 4.0),
            ("1:1", 1.0),
            ("21:9", 21.0 / 9.0),
        ];
        assert_eq!(ASPECT_PRESET_RATIOS, &expected[..]);
        // The pre-existing panel list is untouched by the new table.
        assert_eq!(ASPECT_PRESETS.len(), 8);
    }

    #[test]
    fn crop_to_aspect_landscape_to_portrait_shaves_left_and_right() {
        // 1920x1080 (src_ar 16/9) to 9:16 (narrower than the source):
        // full height is kept, visible width fraction is
        // (9/16) / (16/9) = 0.31640625, centred.
        let rect = crop_to_aspect(1920, 1080, 9.0 / 16.0);
        let visible_w = ((9.0_f64 / 16.0) / (1920.0_f64 / 1080.0)) as f32;
        let expected_shave = ((1.0 - visible_w as f64) * 0.5) as f32;
        assert_close(visible_w, 0.316_406_25, "visible width fraction");
        assert_close(expected_shave, 0.341_796_88, "expected shave");
        assert_close(rect.left, expected_shave, "left");
        assert_close(rect.right, expected_shave, "right");
        assert_close(rect.top, 0.0, "top");
        assert_close(rect.bottom, 0.0, "bottom");
        assert_close(rect.width_fraction(), visible_w, "width fraction");
        assert_close(rect.height_fraction(), 1.0, "height fraction");
        assert_close(visible_aspect(rect, 1920.0, 1080.0), 9.0 / 16.0, "pixel aspect");
        assert_sanitized(rect, "1920x1080 to 9:16");
    }

    #[test]
    fn crop_to_aspect_same_aspect_is_identity() {
        // 16:9 source into 16:9, 9:16 source into 9:16, square into 1:1.
        assert_eq!(crop_to_aspect(1920, 1080, 16.0 / 9.0), CropRect::default());
        assert_eq!(crop_to_aspect(1080, 1920, 9.0 / 16.0), CropRect::default());
        assert_eq!(crop_to_aspect(1000, 1000, 1.0), CropRect::default());
    }

    #[test]
    fn crop_to_aspect_square_to_widescreen_shaves_top_and_bottom() {
        // 1000x1000 (src_ar 1) to 16:9 (wider than the source): full
        // width is kept, visible height fraction is
        // 1 / (16/9) = 0.5625, centred.
        let rect = crop_to_aspect(1000, 1000, 16.0 / 9.0);
        let visible_h = ((1000.0_f64 / 1000.0) / (16.0_f64 / 9.0)) as f32;
        let expected_shave = ((1.0 - visible_h as f64) * 0.5) as f32;
        assert_close(visible_h, 0.5625, "visible height fraction");
        assert_close(expected_shave, 0.21875, "expected shave");
        assert_close(rect.top, expected_shave, "top");
        assert_close(rect.bottom, expected_shave, "bottom");
        assert_close(rect.left, 0.0, "left");
        assert_close(rect.right, 0.0, "right");
        assert_close(rect.height_fraction(), visible_h, "height fraction");
        assert_close(
            visible_aspect(rect, 1000.0, 1000.0),
            16.0 / 9.0,
            "pixel aspect",
        );
        assert_sanitized(rect, "square to 16:9");
    }

    #[test]
    fn crop_to_aspect_wider_preset_shrinks_height_on_landscape_source() {
        // 21:9 is wider than a 16:9 source: visible height fraction
        // (16/9) / (21/9) = 16/21, centred top/bottom shaves.
        let rect = crop_to_aspect(1920, 1080, 21.0 / 9.0);
        assert_close(rect.left, 0.0, "left");
        assert_close(rect.right, 0.0, "right");
        assert_close(rect.height_fraction(), 16.0 / 21.0, "height fraction");
        assert_close(rect.top, (1.0 - 16.0 / 21.0) * 0.5, "top");
        assert_close(rect.bottom, (1.0 - 16.0 / 21.0) * 0.5, "bottom");
        assert_close(visible_aspect(rect, 1920.0, 1080.0), 21.0 / 9.0, "pixel aspect");
        assert_sanitized(rect, "1920x1080 to 21:9");
    }

    #[test]
    fn crop_to_aspect_invalid_inputs_return_full_frame() {
        for (w, h, ratio) in [
            (0, 1080, 1.0),
            (1920, 0, 1.0),
            (0, 0, 16.0 / 9.0),
            (1920, 1080, 0.0),
            (1920, 1080, -1.0),
            (1920, 1080, f64::NAN),
            (1920, 1080, f64::INFINITY),
            (1920, 1080, f64::NEG_INFINITY),
        ] {
            assert_eq!(
                crop_to_aspect(w, h, ratio),
                CropRect::default(),
                "source {w}x{h}, ratio {ratio}"
            );
        }
    }

    #[test]
    fn crop_to_aspect_extreme_ratio_is_sanitized_to_a_sliver() {
        // A ratio far below the source aspect would shave more than
        // MAX_EDGE_PAIR_FRACTION off the width; sanitising scales the
        // pair back so MIN_VISIBLE_FRACTION stays visible instead.
        let rect = crop_to_aspect(1920, 1080, f64::MIN_POSITIVE);
        assert_sanitized(rect, "extreme narrow ratio");
        assert_close(rect.width_fraction(), MIN_VISIBLE_FRACTION, "sliver width");
        assert_close(rect.left, rect.right, "sliver stays centred");
        let rect = crop_to_aspect(1920, 1080, f64::MAX);
        assert_sanitized(rect, "extreme wide ratio");
        assert_close(rect.height_fraction(), MIN_VISIBLE_FRACTION, "sliver height");
        assert_close(rect.top, rect.bottom, "sliver stays centred");
    }

    #[test]
    fn preset_crop_looks_up_every_named_ratio() {
        for &(name, ratio) in ASPECT_PRESET_RATIOS {
            assert_eq!(
                preset_crop(1920, 1080, name),
                Some(crop_to_aspect(1920, 1080, ratio)),
                "preset {name}"
            );
        }
        // Agrees with the portrait math above, and with the panel
        // `fit_aspect` spelling of the same fit.
        let rect = preset_crop(1920, 1080, "9:16").unwrap();
        assert_close(rect.left, 0.341_796_88, "9:16 left");
        assert_rect_close(
            rect,
            fit_aspect_in_texture(AspectPreset::Portrait9x16, 1920.0, 1080.0),
            "preset_crop vs fit_aspect_in_texture 9:16",
        );
        assert_rect_close(
            preset_crop(1000, 1000, "16:9").unwrap(),
            fit_aspect_in_texture(AspectPreset::Landscape16x9, 1000.0, 1000.0),
            "preset_crop vs fit_aspect_in_texture 16:9",
        );
        // Spelling flexibility mirrors AspectPreset::from_label.
        assert_eq!(
            preset_crop(1920, 1080, " 9x16 "),
            Some(crop_to_aspect(1920, 1080, 9.0 / 16.0))
        );
        // A known name with invalid dimensions is the full frame.
        assert_eq!(preset_crop(0, 1080, "16:9"), Some(CropRect::default()));
    }

    #[test]
    fn preset_crop_unknown_name_is_none() {
        for miss in ["", "wide", "16/9", "16:10", "Free", "4:5", "9:16:9"] {
            assert_eq!(preset_crop(1920, 1080, miss), None, "preset {miss:?}");
        }
    }

    // --- model conversion ------------------------------------------------------

    #[test]
    fn to_model_crop_maps_edges_to_xywh_fractions() {
        let model = CropRect::default().to_model_crop();
        assert_eq!(model, model::Crop { extra: std::collections::BTreeMap::new(), x: 0.0, y: 0.0, width: 1.0, height: 1.0 });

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
        let rect = CropRect::from_model_crop(&model::Crop { extra: std::collections::BTreeMap::new(),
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
            model::Crop { extra: std::collections::BTreeMap::new(), x: 0.0, y: 0.0, width: 1.0, height: 1.0 },
            model::Crop { extra: std::collections::BTreeMap::new(), x: 0.2, y: 0.25, width: 0.6, height: 0.5 },
            model::Crop { extra: std::collections::BTreeMap::new(), x: 0.1, y: 0.0, width: 0.8, height: 0.9 },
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
        let rect = CropRect::from_model_crop(&model::Crop { extra: std::collections::BTreeMap::new(),
            x: -0.5,
            y: f64::NAN,
            width: 2.0,
            height: 0.0,
        });
        assert_eq!(rect, CropRect { left: 0.0, top: 0.0, right: 0.0, bottom: 0.9 });

        // Non-finite width/height fall back to the full texture.
        let rect = CropRect::from_model_crop(&model::Crop { extra: std::collections::BTreeMap::new(),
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

    // --- direct manipulation: handle_at (T790) -----------------------------

    /// Screen crop rect (100,100)..(500,400) used by the hit tests.
    fn screen_crop() -> Rect {
        Rect::from_min_size(Pos2::new(100.0, 100.0), Vec2::new(400.0, 300.0))
    }

    #[test]
    fn handle_at_corners_win_over_edges() {
        let rect = screen_crop();
        // Exact corners.
        assert_eq!(handle_at(rect, Pos2::new(100.0, 100.0), HANDLE_TOLERANCE_PX), Some(CropHandle::TopLeft));
        assert_eq!(handle_at(rect, Pos2::new(500.0, 100.0), HANDLE_TOLERANCE_PX), Some(CropHandle::TopRight));
        assert_eq!(handle_at(rect, Pos2::new(100.0, 400.0), HANDLE_TOLERANCE_PX), Some(CropHandle::BottomLeft));
        assert_eq!(handle_at(rect, Pos2::new(500.0, 400.0), HANDLE_TOLERANCE_PX), Some(CropHandle::BottomRight));
        // Near a corner the point is also inside the Top/Left edge
        // bands; the corner must win.
        assert_eq!(handle_at(rect, Pos2::new(102.0, 103.0), HANDLE_TOLERANCE_PX), Some(CropHandle::TopLeft));
        assert_eq!(handle_at(rect, Pos2::new(498.0, 102.0), HANDLE_TOLERANCE_PX), Some(CropHandle::TopRight));
        assert_eq!(handle_at(rect, Pos2::new(103.0, 397.0), HANDLE_TOLERANCE_PX), Some(CropHandle::BottomLeft));
        assert_eq!(handle_at(rect, Pos2::new(497.0, 398.0), HANDLE_TOLERANCE_PX), Some(CropHandle::BottomRight));
        // Just outside the rect diagonally, inside the square corner
        // hit box (|dx| <= 8 && |dy| <= 8).
        assert_eq!(handle_at(rect, Pos2::new(94.0, 95.0), HANDLE_TOLERANCE_PX), Some(CropHandle::TopLeft));
        assert_eq!(handle_at(rect, Pos2::new(506.0, 406.0), HANDLE_TOLERANCE_PX), Some(CropHandle::BottomRight));
    }

    #[test]
    fn handle_at_edges_win_over_move_and_interior_is_move() {
        let rect = screen_crop();
        // Edge midpoints.
        assert_eq!(handle_at(rect, Pos2::new(300.0, 100.0), HANDLE_TOLERANCE_PX), Some(CropHandle::Top));
        assert_eq!(handle_at(rect, Pos2::new(300.0, 400.0), HANDLE_TOLERANCE_PX), Some(CropHandle::Bottom));
        assert_eq!(handle_at(rect, Pos2::new(100.0, 250.0), HANDLE_TOLERANCE_PX), Some(CropHandle::Left));
        assert_eq!(handle_at(rect, Pos2::new(500.0, 250.0), HANDLE_TOLERANCE_PX), Some(CropHandle::Right));
        // Within tolerance outside the rect, and just inside it:
        // the edge band wins over Move in both cases.
        assert_eq!(handle_at(rect, Pos2::new(300.0, 94.0), HANDLE_TOLERANCE_PX), Some(CropHandle::Top));
        assert_eq!(handle_at(rect, Pos2::new(300.0, 105.0), HANDLE_TOLERANCE_PX), Some(CropHandle::Top));
        assert_eq!(handle_at(rect, Pos2::new(94.0, 250.0), HANDLE_TOLERANCE_PX), Some(CropHandle::Left));
        assert_eq!(handle_at(rect, Pos2::new(105.0, 250.0), HANDLE_TOLERANCE_PX), Some(CropHandle::Left));
        assert_eq!(handle_at(rect, Pos2::new(506.0, 250.0), HANDLE_TOLERANCE_PX), Some(CropHandle::Right));
        assert_eq!(handle_at(rect, Pos2::new(300.0, 406.0), HANDLE_TOLERANCE_PX), Some(CropHandle::Bottom));
        // Exactly at the tolerance boundary still hits (inclusive).
        assert_eq!(handle_at(rect, Pos2::new(300.0, 92.0), HANDLE_TOLERANCE_PX), Some(CropHandle::Top));
        // Interior beyond every edge band.
        assert_eq!(handle_at(rect, Pos2::new(300.0, 250.0), HANDLE_TOLERANCE_PX), Some(CropHandle::Move));
        assert_eq!(handle_at(rect, Pos2::new(120.0, 120.0), HANDLE_TOLERANCE_PX), Some(CropHandle::Move));
    }

    #[test]
    fn handle_at_tolerance_miss_is_none() {
        let rect = screen_crop();
        // 9 px past the edge band (tolerance 8), away from corners.
        assert_eq!(handle_at(rect, Pos2::new(300.0, 91.0), HANDLE_TOLERANCE_PX), None);
        assert_eq!(handle_at(rect, Pos2::new(91.0, 250.0), HANDLE_TOLERANCE_PX), None);
        assert_eq!(handle_at(rect, Pos2::new(509.0, 250.0), HANDLE_TOLERANCE_PX), None);
        assert_eq!(handle_at(rect, Pos2::new(300.0, 409.0), HANDLE_TOLERANCE_PX), None);
        assert_eq!(handle_at(rect, Pos2::new(600.0, 250.0), HANDLE_TOLERANCE_PX), None);
        assert_eq!(handle_at(rect, Pos2::new(300.0, 50.0), HANDLE_TOLERANCE_PX), None);
        // A tighter caller tolerance misses where the default hits...
        assert_eq!(handle_at(rect, Pos2::new(300.0, 96.0), 2.0), None);
        assert_eq!(handle_at(rect, Pos2::new(300.0, 96.0), HANDLE_TOLERANCE_PX), Some(CropHandle::Top));
        // ...and a wider one hits further out.
        assert_eq!(handle_at(rect, Pos2::new(300.0, 85.0), 20.0), Some(CropHandle::Top));
    }

    #[test]
    fn handle_at_sanitizes_tolerance_and_rejects_invalid_geometry() {
        let rect = screen_crop();
        assert_eq!(HANDLE_TOLERANCE_PX, 8.0);
        for bad in [0.0, -1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            // Falls back to 8 px: 6 px away hits, 9 px away misses.
            assert_eq!(
                handle_at(rect, Pos2::new(300.0, 94.0), bad),
                Some(CropHandle::Top),
                "tolerance {bad}"
            );
            assert_eq!(handle_at(rect, Pos2::new(300.0, 91.0), bad), None, "tolerance {bad}");
        }
        // Non-finite point and zero-area rect hit nothing.
        assert_eq!(handle_at(rect, Pos2::new(f32::NAN, 250.0), HANDLE_TOLERANCE_PX), None);
        assert_eq!(handle_at(rect, Pos2::new(300.0, f32::INFINITY), HANDLE_TOLERANCE_PX), None);
        let degenerate = Rect::from_min_size(Pos2::new(100.0, 100.0), Vec2::ZERO);
        assert_eq!(handle_at(degenerate, Pos2::new(100.0, 100.0), HANDLE_TOLERANCE_PX), None);
        // An inverted rect is normalised before hit-testing.
        let inverted = Rect {
            min: Pos2::new(500.0, 400.0),
            max: Pos2::new(100.0, 100.0),
        };
        assert_eq!(handle_at(inverted, Pos2::new(100.0, 100.0), HANDLE_TOLERANCE_PX), Some(CropHandle::TopLeft));
        assert_eq!(handle_at(inverted, Pos2::new(300.0, 250.0), HANDLE_TOLERANCE_PX), Some(CropHandle::Move));
    }

    #[test]
    fn crop_rect_in_picture_maps_fractions_to_screen_px() {
        let picture = Rect::from_min_size(Pos2::new(100.0, 50.0), Vec2::new(800.0, 400.0));
        let crop = CropRect::new(0.1, 0.25, 0.2, 0.1);
        let mapped = crop_rect_in_picture(&crop, picture);
        assert_close(mapped.min.x, 180.0, "min.x");
        assert_close(mapped.min.y, 150.0, "min.y");
        // max.x uses (1 - right), not the width fraction from the
        // picture origin: 100 + (1 - 0.2) * 800 = 740 (width 560 =
        // (1 - 0.1 - 0.2) * 800, from min.x 180).
        assert_close(mapped.max.x, 740.0, "max.x");
        assert_close(mapped.max.y, 410.0, "max.y");
        // Identity crop maps to the whole picture.
        assert_eq!(crop_rect_in_picture(&CropRect::default(), picture), picture);
        // Invalid picture sizes yield the zero rect at the origin.
        for size in [Vec2::ZERO, Vec2::new(800.0, 0.0), Vec2::new(f32::NAN, 400.0)] {
            let bad = crop_rect_in_picture(&crop, Rect::from_min_size(Pos2::new(100.0, 50.0), size));
            assert_eq!(bad.min, Pos2::ZERO, "size {size:?}");
            assert_eq!(bad.max, Pos2::ZERO, "size {size:?}");
        }
    }

    // --- direct manipulation: drag (T790) ----------------------------------

    /// 1000x1000 picture at the origin: 100 px == 0.1 fraction.
    fn drag_picture() -> Rect {
        Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 1000.0))
    }

    /// Base crop for the drag tests: visible 0.6 x 0.7.
    fn drag_base() -> CropRect {
        CropRect::new(0.1, 0.2, 0.3, 0.1)
    }

    #[test]
    fn apply_handle_drag_each_edge_direction() {
        let base = drag_base();
        let pic = drag_picture();
        let drag = |handle: CropHandle, dx: f32, dy: f32| {
            apply_handle_drag(&base, handle, Vec2::new(dx, dy), pic)
        };
        // Dragging a visible edge right/down shrinks from that side;
        // dragging it left/up grows back toward the texture edge.
        assert_rect_close(drag(CropHandle::Left, 100.0, 0.0),
            CropRect { left: 0.2, top: 0.2, right: 0.3, bottom: 0.1 }, "Left +x");
        assert_rect_close(drag(CropHandle::Left, -100.0, 0.0),
            CropRect { left: 0.0, top: 0.2, right: 0.3, bottom: 0.1 }, "Left -x");
        assert_rect_close(drag(CropHandle::Right, 100.0, 0.0),
            CropRect { left: 0.1, top: 0.2, right: 0.2, bottom: 0.1 }, "Right +x");
        assert_rect_close(drag(CropHandle::Right, -100.0, 0.0),
            CropRect { left: 0.1, top: 0.2, right: 0.4, bottom: 0.1 }, "Right -x");
        assert_rect_close(drag(CropHandle::Top, 0.0, 100.0),
            CropRect { left: 0.1, top: 0.3, right: 0.3, bottom: 0.1 }, "Top +y");
        assert_rect_close(drag(CropHandle::Top, 0.0, -100.0),
            CropRect { left: 0.1, top: 0.1, right: 0.3, bottom: 0.1 }, "Top -y");
        assert_rect_close(drag(CropHandle::Bottom, 0.0, 100.0),
            CropRect { left: 0.1, top: 0.2, right: 0.3, bottom: 0.0 }, "Bottom +y");
        assert_rect_close(drag(CropHandle::Bottom, 0.0, -100.0),
            CropRect { left: 0.1, top: 0.2, right: 0.3, bottom: 0.2 }, "Bottom -y");
        // Edge handles ignore the orthogonal delta component.
        assert_rect_close(drag(CropHandle::Left, 100.0, 500.0),
            CropRect { left: 0.2, top: 0.2, right: 0.3, bottom: 0.1 }, "Left ignores dy");
        assert_rect_close(drag(CropHandle::Top, 500.0, 100.0),
            CropRect { left: 0.1, top: 0.3, right: 0.3, bottom: 0.1 }, "Top ignores dx");
        // The fraction form and the `drag_crop` alias agree.
        assert_eq!(
            apply_handle_drag_frac(&base, CropHandle::Left, Vec2::new(0.1, 0.0)),
            drag(CropHandle::Left, 100.0, 0.0)
        );
        assert_eq!(
            drag_crop(&base, CropHandle::Right, Vec2::new(100.0, -50.0), pic),
            drag(CropHandle::Right, 100.0, -50.0)
        );
        // Input is never mutated.
        assert_eq!(base, drag_base());
    }

    #[test]
    fn apply_handle_drag_each_corner_direction() {
        let base = drag_base();
        let pic = drag_picture();
        let drag = |handle: CropHandle, dx: f32, dy: f32| {
            apply_handle_drag(&base, handle, Vec2::new(dx, dy), pic)
        };
        assert_rect_close(drag(CropHandle::TopLeft, 100.0, 100.0),
            CropRect { left: 0.2, top: 0.3, right: 0.3, bottom: 0.1 }, "TopLeft ++");
        assert_rect_close(drag(CropHandle::TopRight, 100.0, 100.0),
            CropRect { left: 0.1, top: 0.3, right: 0.2, bottom: 0.1 }, "TopRight ++");
        assert_rect_close(drag(CropHandle::BottomLeft, 100.0, 100.0),
            CropRect { left: 0.2, top: 0.2, right: 0.3, bottom: 0.0 }, "BottomLeft ++");
        assert_rect_close(drag(CropHandle::BottomRight, 100.0, 100.0),
            CropRect { left: 0.1, top: 0.2, right: 0.2, bottom: 0.0 }, "BottomRight ++");
        assert_rect_close(drag(CropHandle::TopLeft, -100.0, -100.0),
            CropRect { left: 0.0, top: 0.1, right: 0.3, bottom: 0.1 }, "TopLeft --");
        assert_rect_close(drag(CropHandle::BottomRight, -100.0, -100.0),
            CropRect { left: 0.1, top: 0.2, right: 0.4, bottom: 0.2 }, "BottomRight --");
    }

    #[test]
    fn apply_handle_drag_clamps_at_texture_bounds_0_and_1() {
        let base = drag_base();
        let pic = drag_picture();
        // Growing past the texture edge stops at fraction 0 on that
        // side (visible edge at 0 or 1); the other edges stay put.
        let grown = apply_handle_drag(&base, CropHandle::Left, Vec2::new(-1000.0, 0.0), pic);
        assert_close(grown.left, 0.0, "Left grows to 0");
        let grown = apply_handle_drag(&base, CropHandle::Right, Vec2::new(1000.0, 0.0), pic);
        assert_close(grown.right, 0.0, "Right grows to 0 (visible max.x = 1)");
        let grown = apply_handle_drag(&base, CropHandle::Top, Vec2::new(0.0, -1000.0), pic);
        assert_close(grown.top, 0.0, "Top grows to 0");
        let grown = apply_handle_drag(&base, CropHandle::Bottom, Vec2::new(0.0, 1000.0), pic);
        assert_close(grown.bottom, 0.0, "Bottom grows to 0 (visible max.y = 1)");
        let grown = apply_handle_drag_frac(&base, CropHandle::Left, Vec2::new(-5.0, 0.0));
        assert_close(grown.left, 0.0, "frac Left grows to 0");
        assert_sanitized(grown, "grown past bounds");
    }

    #[test]
    fn apply_handle_drag_preserves_min_visible_size() {
        let base = drag_base();
        let pic = drag_picture();
        // Shrinking one axis to nothing stops at MIN_VISIBLE_FRACTION
        // visible, leaving the opposite edge untouched.
        let shrunk = apply_handle_drag(&base, CropHandle::Left, Vec2::new(10000.0, 0.0), pic);
        assert_close(shrunk.left, 0.69, "Left capped at 0.99 - right");
        assert_close(shrunk.right, 0.3, "Left drag leaves right");
        assert_close(shrunk.width_fraction(), MIN_VISIBLE_FRACTION, "min width (Left)");
        assert_sanitized(shrunk, "Left shrunk to min");

        let shrunk = apply_handle_drag(&base, CropHandle::Right, Vec2::new(-10000.0, 0.0), pic);
        assert_close(shrunk.right, 0.89, "Right capped at 0.99 - left");
        assert_close(shrunk.left, 0.1, "Right drag leaves left");
        assert_close(shrunk.width_fraction(), MIN_VISIBLE_FRACTION, "min width (Right)");
        assert_sanitized(shrunk, "Right shrunk to min");

        let shrunk = apply_handle_drag(&base, CropHandle::Top, Vec2::new(0.0, 10000.0), pic);
        assert_close(shrunk.top, 0.89, "Top capped at 0.99 - bottom");
        assert_close(shrunk.bottom, 0.1, "Top drag leaves bottom");
        assert_close(shrunk.height_fraction(), MIN_VISIBLE_FRACTION, "min height (Top)");
        assert_sanitized(shrunk, "Top shrunk to min");

        let shrunk = apply_handle_drag(&base, CropHandle::Bottom, Vec2::new(0.0, -10000.0), pic);
        assert_close(shrunk.bottom, 0.79, "Bottom capped at 0.99 - top");
        assert_close(shrunk.top, 0.2, "Bottom drag leaves top");
        assert_close(shrunk.height_fraction(), MIN_VISIBLE_FRACTION, "min height (Bottom)");
        assert_sanitized(shrunk, "Bottom shrunk to min");

        // Corner drags clamp both axes independently.
        let shrunk = apply_handle_drag(&base, CropHandle::TopLeft, Vec2::new(10000.0, 10000.0), pic);
        assert_close(shrunk.left, 0.69, "TopLeft left capped");
        assert_close(shrunk.top, 0.89, "TopLeft top capped");
        assert_sanitized(shrunk, "TopLeft shrunk to min");
    }

    #[test]
    fn apply_handle_drag_move_preserves_size_and_clamps_inside() {
        let base = drag_base();
        let pic = drag_picture();
        let moved = apply_handle_drag(&base, CropHandle::Move, Vec2::new(50.0, -30.0), pic);
        assert_rect_close(moved,
            CropRect { left: 0.15, top: 0.17, right: 0.25, bottom: 0.13 }, "Move by (50,-30)px");
        assert_close(moved.width_fraction(), base.width_fraction(), "Move keeps width");
        assert_close(moved.height_fraction(), base.height_fraction(), "Move keeps height");

        // Huge positive shift: visible rect pins to the bottom-right
        // texture corner (right == bottom == 0), size preserved.
        let pinned = apply_handle_drag(&base, CropHandle::Move, Vec2::new(10000.0, 10000.0), pic);
        assert_rect_close(pinned,
            CropRect { left: 0.4, top: 0.3, right: 0.0, bottom: 0.0 }, "Move pinned ++");
        assert_close(pinned.width_fraction(), base.width_fraction(), "pinned width");
        assert_close(pinned.height_fraction(), base.height_fraction(), "pinned height");
        assert_sanitized(pinned, "Move pinned ++");

        // Huge negative shift: pins to the top-left texture corner.
        let pinned = apply_handle_drag(&base, CropHandle::Move, Vec2::new(-10000.0, -10000.0), pic);
        assert_rect_close(pinned,
            CropRect { left: 0.0, top: 0.0, right: 0.4, bottom: 0.3 }, "Move pinned --");
        assert_close(pinned.width_fraction(), base.width_fraction(), "pinned width --");
        assert_close(pinned.height_fraction(), base.height_fraction(), "pinned height --");
        assert_sanitized(pinned, "Move pinned --");
    }

    #[test]
    fn apply_handle_drag_zero_or_invalid_picture_is_noop() {
        let base = drag_base();
        let delta = Vec2::new(100.0, 100.0);
        for size in [Vec2::ZERO, Vec2::new(0.0, 1000.0), Vec2::new(1000.0, 0.0)] {
            let pic = Rect::from_min_size(Pos2::ZERO, size);
            assert_eq!(apply_handle_drag(&base, CropHandle::Move, delta, pic), base, "size {size:?}");
            assert_eq!(apply_handle_drag(&base, CropHandle::TopLeft, delta, pic), base, "size {size:?}");
        }
        // Non-finite picture sizes are a no-op too.
        for pic in [
            Rect::from_min_size(Pos2::ZERO, Vec2::new(f32::NAN, 1000.0)),
            Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, f32::INFINITY)),
        ] {
            assert_eq!(apply_handle_drag(&base, CropHandle::Move, delta, pic), base);
        }
        // An unsanitised input comes back sanitised, not raw.
        let raw = CropRect { left: 0.9, top: 0.0, right: 0.9, bottom: 0.0 };
        let pic = Rect::from_min_size(Pos2::ZERO, Vec2::ZERO);
        assert_eq!(apply_handle_drag(&raw, CropHandle::Move, delta, pic), raw.sanitized());
    }

    #[test]
    fn apply_handle_drag_zero_and_nonfinite_deltas() {
        let base = drag_base();
        let pic = drag_picture();
        let all_handles = [
            CropHandle::TopLeft, CropHandle::TopRight, CropHandle::BottomLeft,
            CropHandle::BottomRight, CropHandle::Top, CropHandle::Bottom,
            CropHandle::Left, CropHandle::Right, CropHandle::Move,
        ];
        for handle in all_handles {
            assert_eq!(
                apply_handle_drag_frac(&base, handle, Vec2::ZERO),
                base,
                "zero frac delta {handle:?}"
            );
            assert_eq!(
                apply_handle_drag(&base, handle, Vec2::ZERO, pic),
                base,
                "zero px delta {handle:?}"
            );
        }
        // Non-finite components fall back to 0 on their own axis.
        assert_eq!(
            apply_handle_drag_frac(&base, CropHandle::Move, Vec2::new(f32::NAN, f32::INFINITY)),
            base
        );
        let partial = apply_handle_drag(&base, CropHandle::TopLeft, Vec2::new(f32::NAN, 100.0), pic);
        assert_rect_close(partial,
            CropRect { left: 0.1, top: 0.3, right: 0.3, bottom: 0.1 }, "NaN dx ignored, dy applied");
        // A non-square picture converts each axis by its own size:
        // 100 px right on a 500 px wide picture is 0.2 of the width.
        let wide = Rect::from_min_size(Pos2::ZERO, Vec2::new(500.0, 1000.0));
        let moved = apply_handle_drag(&base, CropHandle::Left, Vec2::new(100.0, 0.0), wide);
        assert_close(moved.left, 0.3, "per-axis px->frac conversion");
    }
}
