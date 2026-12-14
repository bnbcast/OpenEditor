//! Text clips for the native editor (T512): style model, pure overlay
//! layout, preview-overlay painting, and the add-text-at-playhead workflow.
//!
//! Coordination with `preview.rs` (T502, landed and read): `PreviewPane`
//! owns the transport (`playhead_sec: f64`, seconds) and paints the picture
//! into a `Rect` it allocates in `ui()`, letterboxing the decoded texture
//! with its `fit_size` helper. This module is deliberately independent of
//! that painting code — callers pass the picture `Rect` and the playhead
//! time in:
//!
//! ```ignore
//! // After the texture is drawn (use the fitted texture rect when a
//! // frame is present, else the allocated pane rect):
//! crate::text_clip::render_preview_overlay(
//!     ui.painter(),
//!     picture_rect,
//!     &self.text_clips,
//!     self.transport.playhead_sec,
//! );
//! ```
//!
//! T529 spec names / integrator shims: the canonical entry points are
//! [`visible_text_clips`], [`render_text_overlay`],
//! [`preview_overlay_for`], and [`make_text_clip_at`]; the pre-existing
//! T512 names (`visible_clips`, `render_preview_overlay`,
//! `create_text_clip_at_playhead`) remain and delegate to the same logic.
//! This module stays independent of the pane's painting code: the
//! integrator (in `app.rs` or `PreviewPane::ui`) owns supplying the
//! rects. Entrance/exit animation is stored per clip on the style
//! (`TextClipStyle::animation` / `animation_edge_sec`, T995; the pure
//! T881 helpers [`opacity_at`] / [`slide_offset_y`] still take animation
//! and edge explicitly): [`render_preview_overlay_styled`] paints each
//! clip with its own style animation, and the pre-existing
//! `render_preview_overlay` delegates to it — clips with the default
//! `TextAnimation::None` paint exactly as before. The legacy
//! [`render_preview_overlay_with_animation`] keeps its signature but is
//! now a fallback: its uniform animation/edge apply only to clips whose
//! style animation is `None`. The one-call wiring, using the fitted
//! (letterboxed) texture rect when a frame was drawn and the pane rect
//! otherwise, is [`preview_overlay_for`] (see its docs);
//! [`overlay_rect_for`] resolves
//! `Some(fitted)` over the pane rect and ignores a non-finite or
//! degenerate fitted rect. Passing an estimated full-pane rect instead
//! of the fitted picture rect positions text over the letterbox bars —
//! that wiring choice is the caller's, not this module's.
//!
//! Times are `f64` seconds throughout, matching `preview::TransportState`
//! and `model::TextClip::{start_time, duration}`. Note this module's
//! [`TextClip`] is the *native preview* clip; `model::TextClip` is the
//! project-file mirror (nested `TextStyle`, transform, runs, ...). The
//! fields intentionally share names (`start_time`/`duration`) so mapping
//! between the two is mechanical. `timeline.rs` uses `f32` seconds —
//! convert at that boundary.
//!
//! Defaults follow the web title engine (`packages/core/src/text`):
//! 48px white centered text (`DEFAULT_TEXT_STYLE` in `types.ts`) and a
//! 5-second duration (`createTextClip` in `title-engine.ts`).
//! `font_size_px` is screen-space: it is used verbatim in preview-rect
//! coordinates and is *not* scaled by the source/picture resolution or
//! the preview size (only the wrap width scales with the rect).

use egui::{Align2, Color32, FontId, Painter, Pos2, Rect, Vec2};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;

use crate::model;

// ---------------------------------------------------------------------------
// Constants / defaults
// ---------------------------------------------------------------------------

/// Text created by the add-text workflow.
pub const DEFAULT_TEXT: &str = "New Title";

/// Font size (px) for a new clip; matches web `DEFAULT_TEXT_STYLE.fontSize`.
pub const DEFAULT_FONT_SIZE_PX: f32 = 48.0;

/// Default font family for a new clip; mirrors the model
/// `TextStyle` default (`default_text_font_family` in `model.rs`,
/// itself private to that module: `"Inter"`, web
/// `DEFAULT_TEXT_STYLE.fontFamily`) and `inspector::DEFAULT_FONT_FAMILY`.
pub const DEFAULT_FONT_FAMILY: &str = "Inter";

/// Minimum font size (px) applied by [`TextClipStyle::font_id`]/layout.
/// Parity with `inspector::MIN_FONT_SIZE` (8px; the inspector slider's
/// lower bound).
pub const MIN_FONT_SIZE_PX: f32 = 8.0;

/// Maximum font size (px) applied by [`TextClipStyle::font_id`]/layout.
/// Parity with `inspector::MAX_FONT_SIZE` (500px; the inspector slider's
/// upper bound), so crafted project JSON cannot request unbounded glyphs.
pub const MAX_FONT_SIZE_PX: f32 = 500.0;

/// Duration (seconds) for a clip created at the playhead; matches the web
/// title engine's default (`duration ?? 5`).
pub const DEFAULT_DURATION_SEC: f64 = 5.0;

/// Horizontal inset from the preview edge for left/right-aligned text.
pub const PREVIEW_PADDING_PX: f32 = 16.0;

/// Background-box padding around the text (web rich-text defaults: 8x4).
pub const BG_PADDING_X_PX: f32 = 8.0;
pub const BG_PADDING_Y_PX: f32 = 4.0;

/// Text outline (stroke) width (px) for a new clip: `0.0` = off.
pub const DEFAULT_OUTLINE_WIDTH_PX: f32 = 0.0;

/// Maximum sanitized text outline width (px); larger finite widths clamp
/// to this, non-finite widths sanitize to `0.0` (off).
pub const MAX_OUTLINE_WIDTH_PX: f32 = 24.0;

/// Default text outline color: opaque black (RGBA `[f32; 4]`, linear
/// 0..=1 channels).
pub const DEFAULT_OUTLINE_COLOR: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

/// Unit directions for the outline passes, as `(x, y)` multipliers of the
/// sanitized outline width: 4 cardinal directions at distance `w`, plus
/// 4 diagonals at `w / sqrt(2)` per axis (distance `w`) for roundness.
/// Cardinal-first order is part of [`outline_offsets`]' contract.
pub const OUTLINE_OFFSETS: [(f32, f32); 8] = [
    (1.0, 0.0),
    (-1.0, 0.0),
    (0.0, 1.0),
    (0.0, -1.0),
    (std::f32::consts::FRAC_1_SQRT_2, std::f32::consts::FRAC_1_SQRT_2),
    (std::f32::consts::FRAC_1_SQRT_2, -std::f32::consts::FRAC_1_SQRT_2),
    (-std::f32::consts::FRAC_1_SQRT_2, std::f32::consts::FRAC_1_SQRT_2),
    (-std::f32::consts::FRAC_1_SQRT_2, -std::f32::consts::FRAC_1_SQRT_2),
];

/// Vertical gap between stacked overlay clips.
pub const STACK_GAP_PX: f32 = 8.0;

/// Drop-shadow color painted behind overlay text.
/// `from_rgba_premultiplied` is `const` in egui 0.29 (unlike
/// `from_rgba_unmultiplied`) and yields the same bytes for black:
/// premultiplying 0 stays 0.
pub const SHADOW_COLOR: Color32 = Color32::from_rgba_premultiplied(0, 0, 0, 160);

/// Same sanitize rule as `preview.rs::sanitize_sec`: non-finite or negative
/// times become `0.0`. (That helper is private to `preview.rs`.)
fn sanitize_sec(sec: f64) -> f64 {
    if sec.is_finite() && sec > 0.0 {
        sec
    } else {
        0.0
    }
}

/// Clamp a font size into `MIN_FONT_SIZE_PX..=MAX_FONT_SIZE_PX`
/// (8..=500, inspector parity); non-finite sizes fall back to
/// [`DEFAULT_FONT_SIZE_PX`]. The clamp bounds are finite constants with
/// `min < max`, so this never panics.
fn sanitize_font_size_px(size: f32) -> f32 {
    if size.is_finite() {
        size.clamp(MIN_FONT_SIZE_PX, MAX_FONT_SIZE_PX)
    } else {
        DEFAULT_FONT_SIZE_PX
    }
}

/// Sanitize a font-family string (T2360): surrounding whitespace is
/// trimmed and case is preserved (catalog families keep their
/// file-name casing); an empty/whitespace-only value falls back to
/// [`DEFAULT_FONT_FAMILY`] (`"Inter"`, the model `TextStyle` default).
/// Same rule as `inspector::sanitize_font_family`.
fn sanitize_font_family(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        DEFAULT_FONT_FAMILY.to_string()
    } else {
        trimmed.to_string()
    }
}

/// Clamp an outline width into `0.0..=MAX_OUTLINE_WIDTH_PX` (0..=24);
/// non-finite widths sanitize to `0.0` (off), negatives clamp to `0.0`.
fn sanitize_outline_width_px(width: f32) -> f32 {
    if width.is_finite() {
        width.clamp(0.0, MAX_OUTLINE_WIDTH_PX)
    } else {
        0.0
    }
}

/// Sanitize a per-clip style animation edge (seconds, T995): mirrors the
/// T881 `sanitize_edge_sec` fallback (finite `> 0.0` kept, anything else
/// becomes [`DEFAULT_ANIMATION_EDGE_SEC`] = 1.0s) plus a documented cap —
/// finite values above [`MAX_ANIMATION_EDGE_SEC`] (10s) clamp to 10s, so
/// crafted project JSON cannot request an arbitrarily long edge. The cap
/// applies only to the stored style edge, read via
/// [`TextClipStyle::sanitized_animation_edge_sec`]; the explicit T881
/// `edge_sec` parameters of [`opacity_at`] / [`slide_offset_y`] keep the
/// uncapped rule.
fn sanitize_animation_edge_sec(edge_sec: f64) -> f64 {
    if edge_sec.is_finite() && edge_sec > 0.0 {
        edge_sec.min(MAX_ANIMATION_EDGE_SEC)
    } else {
        DEFAULT_ANIMATION_EDGE_SEC
    }
}

/// One `[f32; 4]` channel (linear 0..=1) clamped to a byte; non-finite
/// channels become 0.
fn channel_to_u8(v: f32) -> u8 {
    let v = if v.is_finite() { v } else { 0.0 };
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// Convert an RGBA `[f32; 4]` (linear 0..=1 per channel) to [`Color32`],
/// clamping out-of-range / non-finite channels.
pub fn color32_from_rgba(rgba: [f32; 4]) -> Color32 {
    Color32::from_rgba_unmultiplied(
        channel_to_u8(rgba[0]),
        channel_to_u8(rgba[1]),
        channel_to_u8(rgba[2]),
        channel_to_u8(rgba[3]),
    )
}

/// Pure outline-pass offsets for a stroke width `width` (px): the width is
/// sanitized first (finite clamped to `0.0..=24.0`, non-finite -> `0.0`),
/// so zero/negative/non-finite widths yield an empty vec (outline off, no
/// extra paint passes — the default style is pixel-identical to having no
/// outline). A positive sanitized width yields exactly 8 offsets from
/// [`OUTLINE_OFFSETS`]: 4 cardinal at distance `width` and 4 diagonal at
/// per-axis `width * 0.7071` (also distance `width`), for a round stroke.
pub fn outline_offsets(width: f32) -> Vec<Vec2> {
    let w = sanitize_outline_width_px(width);
    if w <= 0.0 {
        return Vec::new();
    }
    OUTLINE_OFFSETS
        .iter()
        .map(|&(x, y)| Vec2::new(x * w, y * w))
        .collect()
}

// ---------------------------------------------------------------------------
// Style
// ---------------------------------------------------------------------------

/// Horizontal alignment of overlay text within the preview rect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TextAlign {
    Left,
    #[default]
    Center,
    Right,
}

impl TextAlign {
    /// egui anchor for painting this alignment at the vertically-centered
    /// anchor point (e.g. `LEFT_CENTER`).
    pub fn anchor2(self) -> Align2 {
        match self {
            TextAlign::Left => Align2::LEFT_CENTER,
            TextAlign::Center => Align2::CENTER_CENTER,
            TextAlign::Right => Align2::RIGHT_CENTER,
        }
    }
}

fn default_style_text() -> String {
    DEFAULT_TEXT.to_string()
}

fn default_font_size_px() -> f32 {
    DEFAULT_FONT_SIZE_PX
}

fn default_font_family() -> String {
    DEFAULT_FONT_FAMILY.to_string()
}

fn default_style_color() -> [f32; 4] {
    [1.0, 1.0, 1.0, 1.0]
}

fn default_outline_width_px() -> f32 {
    DEFAULT_OUTLINE_WIDTH_PX
}

fn default_outline_color() -> [f32; 4] {
    DEFAULT_OUTLINE_COLOR
}

fn default_animation_edge_sec() -> f64 {
    DEFAULT_ANIMATION_EDGE_SEC
}

/// Visual style of a text clip: the string, its font family/size,
/// color/alignment, an optional background-box color, an optional outline
/// (stroke) width/color, and a per-clip entrance/exit animation (T995).
/// Colors are RGBA `[f32; 4]` with linear 0..=1 channels (straight alpha).
///
/// Serde: every field has a default (the [`Default`] impl's values), so
/// partial/legacy JSON missing individual fields still loads; an
/// unrecognised `align` spelling still fails the whole document (strict
/// schema for that enum). `text` length is not capped here — clips come
/// from trusted project data, and the renderer paints what it is given.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextClipStyle {
    #[serde(default = "default_style_text")]
    pub text: String,
    #[serde(default = "default_font_size_px")]
    pub font_size_px: f32,
    /// Font family name (e.g. `"Inter"`), mirroring
    /// `model::TextStyle::font_family` (T2360). Default
    /// [`DEFAULT_FONT_FAMILY`] (`"Inter"`), so legacy JSON without this
    /// field loads with the model default. Stored verbatim on load and
    /// sanitized at the model-conversion boundaries via
    /// [`Self::sanitized_font_family`] (trimmed; blank ->
    /// [`DEFAULT_FONT_FAMILY`]). Preview painting still uses egui's
    /// proportional font stack ([`Self::font_id`]) — resolving this
    /// family to a loaded font for preview text rendering is a
    /// follow-up in `app`/`preview` (out of scope here); model
    /// persistence of the family likewise still flows through the
    /// app-side direct-to-model sync (T2311) plus the matched-apply
    /// preservation in [`apply_text_clips_to_project`].
    #[serde(default = "default_font_family")]
    pub font_family: String,
    #[serde(default = "default_style_color")]
    pub color: [f32; 4],
    #[serde(default)]
    pub align: TextAlign,
    /// Background box color, or `None` for no box (shadow still drawn).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bg: Option<[f32; 4]>,
    /// Outline (stroke) width in px; `0.0` = off (the default, so legacy
    /// JSON without this field loads with no outline). Sanitized to
    /// `0.0..=24.0` at paint time (non-finite -> `0.0`).
    #[serde(default = "default_outline_width_px")]
    pub outline_width_px: f32,
    /// Outline (stroke) color; default opaque black. Channels are clamped
    /// via [`color32_from_rgba`] at paint time.
    #[serde(default = "default_outline_color")]
    pub outline_color: [f32; 4],
    /// Per-clip entrance/exit animation (T995). `#[serde(default)]` is
    /// [`TextAnimation::None`] (the enum's `Default`), so legacy JSON
    /// without this field loads unanimated and paints exactly as before.
    /// Inspector wiring for this field is out of scope for T995 (model,
    /// serde, and preview rendering only).
    #[serde(default)]
    pub animation: TextAnimation,
    /// Entrance/exit edge duration (seconds) for `animation`;
    /// default [`DEFAULT_ANIMATION_EDGE_SEC`] (1.0s), so legacy JSON
    /// without this field loads with the default edge. Stored verbatim
    /// on load and sanitized at paint time via
    /// [`Self::sanitized_animation_edge_sec`] (finite `> 0.0` kept,
    /// capped at [`MAX_ANIMATION_EDGE_SEC`] = 10s, else 1.0s).
    #[serde(default = "default_animation_edge_sec")]
    pub animation_edge_sec: f64,
}

impl Default for TextClipStyle {
    /// `"New Title"`, `"Inter"` 48px white, centered, no background, no
    /// outline (width `0.0`, opaque black), no animation
    /// (`TextAnimation::None`, 1.0s edge) — the web title defaults,
    /// narrowed to this native style struct.
    fn default() -> Self {
        Self {
            text: DEFAULT_TEXT.to_string(),
            font_size_px: DEFAULT_FONT_SIZE_PX,
            font_family: DEFAULT_FONT_FAMILY.to_string(),
            color: [1.0, 1.0, 1.0, 1.0],
            align: TextAlign::Center,
            bg: None,
            outline_width_px: DEFAULT_OUTLINE_WIDTH_PX,
            outline_color: DEFAULT_OUTLINE_COLOR,
            animation: TextAnimation::None,
            animation_edge_sec: DEFAULT_ANIMATION_EDGE_SEC,
        }
    }
}

impl TextClipStyle {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Self::default()
        }
    }

    /// egui font for this style; the size is clamped into
    /// `MIN_FONT_SIZE_PX..=MAX_FONT_SIZE_PX` (8..=500, inspector parity)
    /// and falls back to [`DEFAULT_FONT_SIZE_PX`] when non-finite.
    pub fn font_id(&self) -> FontId {
        FontId::proportional(sanitize_font_size_px(self.font_size_px))
    }

    pub fn color32(&self) -> Color32 {
        color32_from_rgba(self.color)
    }

    pub fn bg_color32(&self) -> Option<Color32> {
        self.bg.map(color32_from_rgba)
    }

    /// Sanitized font family (T2360): `font_family` trimmed (case
    /// preserved); empty/whitespace-only falls back to
    /// [`DEFAULT_FONT_FAMILY`] (`"Inter"`). See `sanitize_font_family`.
    pub fn sanitized_font_family(&self) -> String {
        sanitize_font_family(&self.font_family)
    }

    /// Sanitized outline width: `outline_width_px` clamped to
    /// `0.0..=24.0`, non-finite -> `0.0` (off).
    pub fn sanitized_outline_width_px(&self) -> f32 {
        sanitize_outline_width_px(self.outline_width_px)
    }

    /// Sanitized per-clip animation edge (seconds): `animation_edge_sec`
    /// kept when finite and `> 0.0`, capped at [`MAX_ANIMATION_EDGE_SEC`]
    /// (10s); zero/negative/non-finite falls back to
    /// [`DEFAULT_ANIMATION_EDGE_SEC`] (1.0s). See
    /// `sanitize_animation_edge_sec`.
    pub fn sanitized_animation_edge_sec(&self) -> f64 {
        sanitize_animation_edge_sec(self.animation_edge_sec)
    }

    pub fn outline_color32(&self) -> Color32 {
        color32_from_rgba(self.outline_color)
    }

    /// Pure layout: where this style's text (and background box) lands
    /// inside `preview`, given the already-measured `text_size`.
    ///
    /// Text is vertically centered in the preview; horizontally it follows
    /// `align` with a [`PREVIEW_PADDING_PX`] inset for left/right. Oversized
    /// text is clamped into the padded preview (both axes) rather than
    /// overflowing it. A non-finite preview yields a zero layout and never
    /// panics; a degenerate (zero-area) preview yields a zero-size layout
    /// at its center, and an inverted preview is normalized first. The background
    /// rect is the text rect expanded by the bg padding and intersected
    /// with the preview so it never paints outside the picture.
    pub fn layout(&self, preview: Rect, text_size: Vec2) -> TextLayout {
        layout_text(self, preview, text_size)
    }
}

// ---------------------------------------------------------------------------
// Pure layout
// ---------------------------------------------------------------------------

/// Result of [`TextClipStyle::layout`]: everything the painter needs.
#[derive(Debug, Clone, PartialEq)]
pub struct TextLayout {
    pub font_id: FontId,
    /// Rect the measured text occupies inside the preview.
    pub text_rect: Rect,
    /// Rect to fill with the bg color (text rect + padding, clipped to the
    /// preview rect).
    pub bg_rect: Rect,
    /// Informational anchor + alignment describing `text_rect`'s placement
    /// (before any stacking translation). The renderer does **not** paint
    /// via these fields — painting a measured galley must use
    /// `Painter::galley(text_rect.min(), galley, color)`. Painting via
    /// `Painter::text(anchor_pos, anchor, ..)` would re-lay out with no
    /// wrap width and can differ from the measured galley (multiline).
    pub anchor: Align2,
    pub anchor_pos: Pos2,
}

impl TextLayout {
    /// Shift the whole layout (used to stack multiple visible clips).
    /// Note: shifting can move `bg_rect` outside the preview it was
    /// clipped to — painters stacking layouts must re-intersect
    /// `bg_rect` with the preview rect (the overlay renderer does, and
    /// also paints under a clip rect).
    pub fn translated(mut self, offset: Vec2) -> Self {
        self.text_rect = self.text_rect.translate(offset);
        self.bg_rect = self.bg_rect.translate(offset);
        self.anchor_pos += offset;
        self
    }
}

/// Pure layout function (see [`TextClipStyle::layout`]). Free-function form
/// so it can be unit-tested / reused without constructing a style first.
/// A non-positive measured height falls back to the font size.
pub fn layout_text(style: &TextClipStyle, preview: Rect, text_size: Vec2) -> TextLayout {
    let font_size = sanitize_font_size_px(style.font_size_px);
    let font_id = FontId::proportional(font_size);
    let anchor = style.align.anchor2();

    // `f32::clamp` panics on NaN bounds, so a non-finite preview (e.g. one
    // derived from a NaN `fit_size`) must never reach the clamps below:
    // return an empty/zero layout instead (T1).
    if !preview.is_finite() {
        return TextLayout {
            font_id,
            text_rect: Rect::ZERO,
            bg_rect: Rect::ZERO,
            anchor,
            anchor_pos: Pos2::ZERO,
        };
    }

    // Normalize an inverted rect (min > max on an axis): `from_min_max`
    // does not, and negative width/height would invert every bound below.
    let preview = Rect::from_min_max(
        Pos2::new(
            preview.min.x.min(preview.max.x),
            preview.min.y.min(preview.max.y),
        ),
        Pos2::new(
            preview.min.x.max(preview.max.x),
            preview.min.y.max(preview.max.y),
        ),
    );
    // Center via `min + size/2` rather than `Rect::center()`'s
    // `(min + max) / 2`, which overflows to Inf for finite coords near
    // `f32::MAX`.
    let center = Pos2::new(
        preview.left() + preview.width() * 0.5,
        preview.top() + preview.height() * 0.5,
    );

    // Degenerate (zero-area) preview: a zero-size layout at its center,
    // which lies inside the preview. No clamp is reachable with a valid
    // bound pair here, so nothing can panic.
    if preview.width() <= 0.0 || preview.height() <= 0.0 {
        let zero = Rect::from_center_size(center, Vec2::ZERO);
        return TextLayout {
            font_id,
            text_rect: zero,
            bg_rect: zero,
            anchor,
            anchor_pos: center,
        };
    }

    // Padded inner preview. On an axis smaller than twice the padding the
    // padded span collapses to the center point (zero size), keeping
    // `padded_min <= padded_max` finite on both axes — the precondition
    // that makes the `clamp` calls below panic-free.
    let mut padded_min_x = preview.left() + PREVIEW_PADDING_PX;
    let mut padded_max_x = preview.right() - PREVIEW_PADDING_PX;
    if padded_max_x < padded_min_x {
        padded_min_x = center.x;
        padded_max_x = center.x;
    }
    let mut padded_min_y = preview.top() + PREVIEW_PADDING_PX;
    let mut padded_max_y = preview.bottom() - PREVIEW_PADDING_PX;
    if padded_max_y < padded_min_y {
        padded_min_y = center.y;
        padded_max_y = center.y;
    }
    let padded_width = padded_max_x - padded_min_x;
    let padded_height = padded_max_y - padded_min_y;

    // Sanitize the measured size, then shrink it into the padded preview
    // (T2): oversized text reports a rect spanning the full padded area
    // instead of one overflowing the picture on the right/bottom.
    let measured_width = if text_size.x.is_finite() && text_size.x > 0.0 {
        text_size.x
    } else {
        0.0
    };
    let measured_height = if text_size.y.is_finite() && text_size.y > 0.0 {
        text_size.y
    } else {
        font_size
    };
    let width = measured_width.min(padded_width);
    let height = measured_height.min(padded_height);

    // Anchor point: horizontally by alignment (inset from the padded edge),
    // vertically centered.
    let anchor_pos = match style.align {
        TextAlign::Left => Pos2::new(padded_min_x, center.y),
        TextAlign::Center => center,
        TextAlign::Right => Pos2::new(padded_max_x, center.y),
    };

    // Text rect from the anchor, then clamped into the padded preview.
    // Bounds are finite and `min <= max` by construction
    // (`width <= padded_width` ⇒ `padded_max_x - width >= padded_min_x`).
    let mut text_rect = Rect::from_center_size(
        Pos2::new(
            anchor_pos.x
                + match style.align {
                    TextAlign::Left => width / 2.0,
                    TextAlign::Center => 0.0,
                    TextAlign::Right => -width / 2.0,
                },
            center.y,
        ),
        Vec2::new(width, height),
    );
    let max_left = padded_max_x - width;
    text_rect.min.x = text_rect.min.x.clamp(padded_min_x, max_left);
    text_rect.max.x = text_rect.min.x + width;
    let max_top = padded_max_y - height;
    text_rect.min.y = text_rect.min.y.clamp(padded_min_y, max_top);
    text_rect.max.y = text_rect.min.y + height;

    // Re-derive the anchor point from the (possibly clamped) rect so the
    // invariant "anchor + size == text_rect" always holds.
    let anchor_pos = Pos2::new(
        match style.align {
            TextAlign::Left => text_rect.left(),
            TextAlign::Center => text_rect.min.x + text_rect.width() * 0.5,
            TextAlign::Right => text_rect.right(),
        },
        text_rect.min.y + text_rect.height() * 0.5,
    );

    let bg_rect = text_rect
        .expand2(Vec2::new(BG_PADDING_X_PX, BG_PADDING_Y_PX))
        .intersect(preview);

    TextLayout {
        font_id,
        text_rect,
        bg_rect,
        anchor,
        anchor_pos,
    }
}

// ---------------------------------------------------------------------------
// Clip + visibility (pure)
// ---------------------------------------------------------------------------

fn default_duration_sec() -> f64 {
    DEFAULT_DURATION_SEC
}

/// A native text clip on the timeline: placement plus style.
///
/// Distinct from `model::TextClip` (the project-file mirror); see the
/// module docs. Times are seconds.
///
/// Serde: every field has a default (`""`/`0.0`/`5s`/default style), so
/// partial/legacy JSON loads instead of failing wholesale.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextClip {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub start_time: f64,
    #[serde(default = "default_duration_sec")]
    pub duration: f64,
    #[serde(default)]
    pub style: TextClipStyle,
    /// Rich-text runs (T1670; see the "Rich-text runs" section after the
    /// persistence bridge). Empty means the implicit single run over
    /// `style.text` (web `runsForText` migration); when non-empty, the
    /// run texts concatenate to `style.text` — the pure run ops maintain
    /// that sync. Serde: absent/empty on legacy JSON, and skipped on
    /// serialize while empty, so pre-runs clips round-trip unchanged.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runs: Vec<TextRun>,
}

/// Editor-state name for a native text clip (T529): an alias, not a second
/// model — `Vec<TextClipState>` and `Vec<TextClip>` are the same list, so
/// no mapping is needed between the creation action
/// ([`make_text_clip_at`]) and the preview overlay ([`visible_text_clips`]).
pub type TextClipState = TextClip;

impl TextClip {
    /// Construct with sanitized placement: start clamped to `>= 0`
    /// (non-finite -> 0), duration falling back to
    /// [`DEFAULT_DURATION_SEC`] when non-finite or non-positive.
    /// `runs` starts empty (the implicit single run over `style.text`);
    /// populate it via the rich-text run ops or a struct literal.
    pub fn new(
        id: impl Into<String>,
        start_time: f64,
        duration: f64,
        style: TextClipStyle,
    ) -> Self {
        Self {
            id: id.into(),
            start_time: sanitize_sec(start_time),
            duration: if duration.is_finite() && duration > 0.0 {
                duration
            } else {
                DEFAULT_DURATION_SEC
            },
            style,
            runs: Vec::new(),
        }
    }

    pub fn end_time(&self) -> f64 {
        self.start_time + self.duration
    }

    /// Half-open visibility: visible at the (sanitized) start, gone at
    /// start + duration. A negative finite `start_time` is clamped to
    /// `0.0` — matching [`TextClip::new`] — so raw literal/deserialized
    /// clips (fields are `pub`) behave like constructed ones: a raw clip
    /// with `start_time = -2.0, duration = 5.0` is visible on `[0, 5)`.
    /// Non-finite times/durations (or a non-positive duration) are never
    /// visible.
    pub fn is_visible_at(&self, time_sec: f64) -> bool {
        if !time_sec.is_finite()
            || !self.start_time.is_finite()
            || !self.duration.is_finite()
            || self.duration <= 0.0
        {
            return false;
        }
        let start = self.start_time.max(0.0);
        time_sec >= start && time_sec < start + self.duration
    }
}

/// Sanitized `(start, duration)` timing pair for `clip` (T1887): both
/// fields pass through this module's [`sanitize_sec`] (finite and
/// `> 0.0` kept, otherwise `0.0`), so a raw literal/deserialized clip
/// (fields are `pub`, bypassing [`TextClip::new`]) reports the same
/// span a constructed clip would — except that a non-positive or
/// non-finite stored `duration` reports `0.0` here, not
/// [`DEFAULT_DURATION_SEC`]: `new` substitutes the default only when
/// *constructing*, while this helper purely reports what is stored,
/// sanitized. Pure.
pub fn text_clip_span(clip: &TextClip) -> (f64, f64) {
    (sanitize_sec(clip.start_time), sanitize_sec(clip.duration))
}

/// Sanitized end time (seconds since the timeline origin) for `clip`
/// (T1887): the start and duration from [`text_clip_span`] added
/// together. Finite operands whose sum overflows to `+inf` (e.g.
/// `1e308 + 1e308`) clamp to `f64::MAX` instead of sanitizing to
/// `0.0` — the treatment [`find_free_start`] already gives a
/// non-finite clip end. Pure.
pub fn text_clip_end_sec(clip: &TextClip) -> f64 {
    let (start, duration) = text_clip_span(clip);
    let end = start + duration;
    if end.is_finite() {
        end
    } else {
        f64::MAX
    }
}

/// Compact duration label for `clip` (T1887), in the single documented
/// format `"{duration}s"`: the sanitized duration from
/// [`text_clip_span`] rendered with Rust's `Display` for `f64` (no
/// fixed decimals, no rounding), so whole seconds carry no decimal
/// point (`30.0` -> `"30s"`, `0.0` -> `"0s"`) and fractional seconds
/// keep their digits (`2.5` -> `"2.5s"`). A degenerate stored
/// duration (zero/negative/non-finite, e.g. `NaN` on a raw clip)
/// sanitizes to `0.0` and labels as `"0s"` (see [`text_clip_span`]
/// for why this is not the [`TextClip::new`] 5s fallback). Pure.
pub fn text_clip_duration_label(clip: &TextClip) -> String {
    format!("{}s", text_clip_span(clip).1)
}

/// First clip in `clips` whose stored [`TextClip::id`] equals `id`
/// (T1935), or `None` if there is no such clip. Pure.
///
/// The query `id` is trimmed of surrounding whitespace first; a blank
/// query (empty or whitespace-only after trimming) yields `None`
/// without matching — not even a clip whose stored `id` is blank.
/// Comparison against the stored `id` is otherwise exact
/// (case-sensitive, stored value verbatim). Duplicate ids are not
/// rejected: the first match in slice order wins, as documented here
/// and in [`text_clip_index_by_id`], which this delegates to so the
/// two helpers cannot disagree.
pub fn text_clip_by_id<'a>(clips: &'a [TextClip], id: &str) -> Option<&'a TextClip> {
    let index = text_clip_index_by_id(clips, id)?;
    Some(&clips[index])
}

/// Index of the first clip in `clips` whose stored [`TextClip::id`]
/// equals `id` (T1935), or `None` if there is no such clip. Pure.
///
/// Same rule as [`text_clip_by_id`]: the query `id` is trimmed, a
/// blank query yields `None`, comparison against the stored `id` is
/// otherwise exact (case-sensitive, stored value verbatim), and the
/// first match in slice order wins when ids are duplicated.
pub fn text_clip_index_by_id(clips: &[TextClip], id: &str) -> Option<usize> {
    let id = id.trim();
    if id.is_empty() {
        return None;
    }
    clips.iter().position(|clip| clip.id == id)
}

/// Trimmed id of the first clip in `clips` (T2148), or `None`. Pure.
///
/// Only the first clip is examined — this is *not* a scan for the first
/// non-blank id: an empty slice yields `None`, and so does a first clip
/// whose stored [`TextClip::id`] is blank (empty or whitespace-only),
/// even when a later clip has a non-blank id. Otherwise the returned
/// `&str` is a subslice of that first clip's stored `id` with
/// surrounding whitespace trimmed (`str::trim`); interior whitespace is
/// preserved verbatim. For all trimmed non-blank ids, see
/// [`text_clip_ids`].
pub fn first_text_clip_id<'a>(clips: &'a [TextClip]) -> Option<&'a str> {
    let id = clips.first()?.id.trim();
    if id.is_empty() {
        None
    } else {
        Some(id)
    }
}

/// All trimmed non-blank clip ids in `clips`, in slice order (T2148).
/// Pure.
///
/// Unlike [`first_text_clip_id`] — which examines only the first clip —
/// this scans the whole slice: each stored [`TextClip::id`] is trimmed
/// of surrounding whitespace (`str::trim`), blank ids are skipped, and
/// the surviving ids are collected as owned `String`s in slice order.
/// Duplicate ids are preserved (no deduplication), and an empty slice
/// (or one whose ids are all blank) yields an empty vec.
pub fn text_clip_ids(clips: &[TextClip]) -> Vec<String> {
    clips
        .iter()
        .map(|clip| clip.id.trim())
        .filter(|id| !id.is_empty())
        .map(|id| id.to_string())
        .collect()
}

/// The clips visible at `time_sec`, in slice order. Pure.
pub fn visible_clips(clips: &[TextClip], time_sec: f64) -> Vec<&TextClip> {
    clips
        .iter()
        .filter(|clip| clip.is_visible_at(time_sec))
        .collect()
}

/// T529 spec name for [`visible_clips`]: the clips visible at the
/// playhead, in slice order. Pure filter — a clip is visible iff
/// `max(start_time, 0) <= playhead_sec < max(start_time, 0) + duration`
/// (half-open: visible at its start instant, gone at its end instant;
/// a negative finite start is clamped to 0 as in [`TextClip::new`];
/// non-finite playhead/clip times and non-positive durations are never
/// visible).
pub fn visible_text_clips(clips: &[TextClip], playhead_sec: f64) -> Vec<&TextClip> {
    visible_clips(clips, playhead_sec)
}

/// Indices (in slice order) of the clips visible at `time_sec` (T1952):
/// the index counterpart of [`visible_clips`] for callers that need to
/// address the slice (selection/mutation) rather than borrow the clips.
/// Pure.
///
/// A clip is included iff its sanitized span from [`text_clip_span`]
/// contains `time_sec` half-open, `start <= time_sec < start + duration`
/// (visible at its start instant, gone at its end instant) — mirroring
/// [`TextClip::is_visible_at`], so a negative finite stored start clamps
/// to `0.0` and a non-positive/non-finite stored duration sanitizes to
/// an empty span. A non-finite stored start is likewise never visible,
/// as in `is_visible_at` (the explicit guard covers the case
/// `text_clip_span` alone would sanitize to `0.0`). A non-finite
/// `time_sec` yields an empty vec.
pub fn text_clips_visible_at(clips: &[TextClip], time_sec: f64) -> Vec<usize> {
    if !time_sec.is_finite() {
        return Vec::new();
    }
    clips
        .iter()
        .enumerate()
        .filter_map(|(index, clip)| {
            if !clip.start_time.is_finite() {
                return None;
            }
            let (start, duration) = text_clip_span(clip);
            (time_sec >= start && time_sec < start + duration).then_some(index)
        })
        .collect()
}

/// Index of the topmost clip visible at `time_sec` (T1952), or `None`.
/// Pure.
///
/// "Topmost" follows painter order, which is slice order: clips paint
/// sequentially in slice order, so later clips paint over earlier ones
/// and the topmost visible clip is the last visible one — the highest
/// index returned by [`text_clips_visible_at`], which this delegates to
/// so the two helpers cannot disagree. A non-finite `time_sec` yields
/// `None`.
pub fn topmost_text_clip_at(clips: &[TextClip], time_sec: f64) -> Option<usize> {
    text_clips_visible_at(clips, time_sec).last().copied()
}

/// Index of the topmost clip whose text rect contains the canvas point
/// `(x, y)`, or `None` (T2128). Pure.
///
/// The canvas is the rect `(0, 0)..(canvas_w, canvas_h)` and the point
/// must lie inside it. Each clip's rect is its resting
/// [`TextLayout::text_rect`] from [`TextClipStyle::layout`] — the same
/// factored helper the painter uses (`render_preview_overlay_inner`
/// lays out every visible clip that way over the preview rect) — so
/// placement follows this module's native semantics: `style.align`
/// with [`PREVIEW_PADDING_PX`] insets, vertically centered, clamped
/// into the padded canvas. The native [`TextClip`] has no
/// `model::Transform` (bridge import drops the whole transform, see
/// [`model_to_text_clip`]), so `Transform::position`/`anchor` play no
/// part here, exactly as in the painter.
///
/// There is no painter in this pure query, so the galley size the
/// painter measures is estimated instead (T1856
/// [`estimate_text_width_px`] for the width and
/// [`estimate_text_line_count`] at the painter's wrap width,
/// `canvas_w - 2 * PREVIEW_PADDING_PX` floored at `1.0`, for the
/// height, at the sanitized font size) — a heuristic that can be off
/// by a font-dependent margin, as documented on the estimators. The
/// signature carries no time, so timeline visibility, the painter's
/// multi-clip stack translation, and any `SlideUpIn` slide offset are
/// not applied: every non-blank clip is tested at its individual
/// resting layout, and empty/whitespace-only text is skipped just as
/// the painter skips it. "Topmost" is painter order (slice order):
/// the last containing clip wins, mirroring [`topmost_text_clip_at`].
/// A non-finite point or canvas size, or a non-positive canvas,
/// yields `None`.
pub fn text_clip_at_point(
    clips: &[TextClip],
    x: f32,
    y: f32,
    canvas_w: f32,
    canvas_h: f32,
) -> Option<usize> {
    if !x.is_finite()
        || !y.is_finite()
        || !canvas_w.is_finite()
        || !canvas_h.is_finite()
        || canvas_w <= 0.0
        || canvas_h <= 0.0
    {
        return None;
    }
    let canvas = Rect::from_min_max(Pos2::ZERO, Pos2::new(canvas_w, canvas_h));
    let point = Pos2::new(x, y);
    if !canvas.contains(point) {
        return None;
    }
    // Same wrap-width formula as `render_preview_overlay_inner`.
    let wrap_width = (canvas_w - 2.0 * PREVIEW_PADDING_PX).max(1.0);
    // Reverse slice order: the last containing clip is topmost.
    for (index, clip) in clips.iter().enumerate().rev() {
        if clip.style.text.trim().is_empty() {
            continue;
        }
        let font_size = sanitize_font_size_px(clip.style.font_size_px);
        // Clamp before the `f64 -> f32` cast so an absurd estimate
        // saturates at the canvas size instead of becoming infinite;
        // `layout` clamps into the padded canvas anyway.
        let width = estimate_text_width_px(&clip.style.text, f64::from(font_size))
            .clamp(0.0, f64::from(canvas_w)) as f32;
        let lines = estimate_text_line_count(
            &clip.style.text,
            f64::from(font_size),
            f64::from(wrap_width),
        );
        let height = (f64::from(font_size) * lines.max(1) as f64)
            .clamp(0.0, f64::from(canvas_h)) as f32;
        let layout = clip.style.layout(canvas, Vec2::new(width, height));
        if layout.text_rect.contains(point) {
            return Some(index);
        }
    }
    None
}

/// Half-open interval overlap for `[a_start, a_start+a_dur)` vs
/// `[b_start, b_start+b_dur)`: intervals that merely touch at an endpoint
/// do not overlap. Non-finite inputs or non-positive durations never
/// overlap. Pure.
pub fn overlaps(a_start: f64, a_duration: f64, b_start: f64, b_duration: f64) -> bool {
    if !a_start.is_finite()
        || !b_start.is_finite()
        || !a_duration.is_finite()
        || !b_duration.is_finite()
        || a_duration <= 0.0
        || b_duration <= 0.0
    {
        return false;
    }
    a_start < b_start + b_duration && b_start < a_start + a_duration
}

/// First start `>= sanitize(preferred)` whose `[start, start+duration)`
/// overlaps none of `existing` (assumed to be the same track's clips).
/// Cascades past back-to-back clips. Pure.
pub fn find_free_start(preferred_start: f64, duration_sec: f64, existing: &[TextClip]) -> f64 {
    let duration = if duration_sec.is_finite() && duration_sec > 0.0 {
        duration_sec
    } else {
        DEFAULT_DURATION_SEC
    };
    let mut start = sanitize_sec(preferred_start);
    loop {
        let next = existing
            .iter()
            .filter(|clip| overlaps(start, duration, clip.start_time, clip.duration))
            // A finite clip can have a non-finite end (`1e308 + 1e308`);
            // treat it as `f64::MAX` instead of filtering it away, which
            // would return the overlapping `start` unchanged.
            .map(|clip| {
                let end = clip.end_time();
                if end.is_finite() {
                    end
                } else {
                    f64::MAX
                }
            })
            .filter(|end| *end > start)
            .min_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        match next {
            Some(end) => start = end,
            None => return start,
        }
    }
}

// ---------------------------------------------------------------------------
// Add-text workflow
// ---------------------------------------------------------------------------

/// Smallest unused `"text-N"` id (`N >= 1`) for `existing`
/// (`"text-1"` when empty; `"text-1"` again for `[text-2]`). Pure.
pub fn next_text_clip_id(existing: &[TextClip]) -> String {
    let taken: std::collections::HashSet<&str> =
        existing.iter().map(|clip| clip.id.as_str()).collect();
    let mut n: usize = 1;
    loop {
        let candidate = format!("text-{n}");
        if !taken.contains(candidate.as_str()) {
            return candidate;
        }
        n += 1;
    }
}

/// Pure placement for a new clip with `style` at the playhead: duration
/// [`DEFAULT_DURATION_SEC`], start nudged forward by [`find_free_start`]
/// until it overlaps no clip in `existing`. Does not mutate `existing`.
pub fn create_text_clip_at_playhead_with_style(
    id: impl Into<String>,
    playhead_sec: f64,
    style: TextClipStyle,
    existing: &[TextClip],
) -> TextClip {
    let start = find_free_start(playhead_sec, DEFAULT_DURATION_SEC, existing);
    TextClip {
        id: id.into(),
        start_time: start,
        duration: DEFAULT_DURATION_SEC,
        style,
        runs: Vec::new(),
    }
}

/// Pure placement for a new default-styled clip at the playhead: text
/// `"New Title"`, duration [`DEFAULT_DURATION_SEC`], start nudged forward
/// by [`find_free_start`] until it overlaps no clip in `existing`.
/// Does not mutate `existing`.
pub fn create_text_clip_at_playhead(
    id: impl Into<String>,
    playhead_sec: f64,
    existing: &[TextClip],
) -> TextClip {
    create_text_clip_at_playhead_with_style(
        id,
        playhead_sec,
        TextClipStyle::default(),
        existing,
    )
}

/// Create-text-clip action (T529): a new [`TextClipState`] carrying
/// `style` at the playhead, with the default
/// [`DEFAULT_DURATION_SEC`] duration and the playhead sanitized
/// (`>= 0`, non-finite -> 0). Pure; inserts nothing.
///
/// The id is the placeholder `"text-1"` (`next_text_clip_id(&[])`): this
/// two-argument form sees no existing clips, so it cannot guarantee
/// uniqueness or avoid overlaps. For insertion into a live list use
/// [`add_text_clip_at_playhead`] (default style) or
/// [`create_text_clip_at_playhead_with_style`] with
/// `next_text_clip_id(&clips)` and the live slice.
pub fn make_text_clip_at(playhead_sec: f64, style: TextClipStyle) -> TextClipState {
    create_text_clip_at_playhead_with_style(next_text_clip_id(&[]), playhead_sec, style, &[])
}

/// Workflow entry point (“Add text”): create a default `"New Title"` clip
/// at the playhead (auto-id via [`next_text_clip_id`], nudged past any
/// overlap), push it onto `clips`, and return it.
pub fn add_text_clip_at_playhead(clips: &mut Vec<TextClip>, playhead_sec: f64) -> TextClip {
    let clip = create_text_clip_at_playhead(next_text_clip_id(clips), playhead_sec, clips);
    clips.push(clip.clone());
    clip
}

// ---------------------------------------------------------------------------
// Entrance/exit animation (pure)
// ---------------------------------------------------------------------------

/// Default entrance/exit edge duration (seconds) used when a caller passes
/// a non-finite or non-positive `edge_sec` to [`opacity_at`] /
/// [`slide_offset_y`] (see the sanitize rule there).
pub const DEFAULT_ANIMATION_EDGE_SEC: f64 = 1.0;

/// Maximum sanitized **per-clip style** animation edge (seconds, T995): a
/// finite stored `TextClipStyle::animation_edge_sec` above this clamps to
/// 10s at paint time (see `sanitize_animation_edge_sec` /
/// [`TextClipStyle::sanitized_animation_edge_sec`]). It does not cap the
/// explicit `edge_sec` parameters of [`opacity_at`] / [`slide_offset_y`]
/// or the uniform fallback of [`render_preview_overlay_with_animation`],
/// which keep the uncapped T881 rule.
pub const MAX_ANIMATION_EDGE_SEC: f64 = 10.0;

/// How far (as a fraction of the text height) a `SlideUpIn` clip starts
/// below its resting position: at the clip start the offset is
/// `height * SLIDE_UP_OFFSET_FRACTION`, easing to `0.0` over the edge.
pub const SLIDE_UP_OFFSET_FRACTION: f32 = 0.5;

/// Entrance/exit animation for a text clip (T881; stored per clip on
/// [`TextClipStyle::animation`] since T995). The pure helpers
/// [`opacity_at`] / [`slide_offset_y`] still take the animation (and edge)
/// explicitly; the styled renderer ([`render_preview_overlay_styled`])
/// reads each clip's style animation, and
/// [`render_preview_overlay_with_animation`] uses its uniform parameters
/// only for clips whose style animation is `None`. [`TextAnimation::None`]
/// is the default (`#[serde(default)]` on the style field) and reproduces
/// the pre-animation renderer exactly (opacity `1.0`, no offset).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextAnimation {
    #[default]
    None,
    FadeIn,
    FadeOut,
    FadeInOut,
    SlideUpIn,
}

/// Sanitize an explicit animation edge duration (seconds, T881): finite
/// and `> 0.0` is kept (uncapped), anything else (zero/negative/non-finite)
/// becomes [`DEFAULT_ANIMATION_EDGE_SEC`] (`1.0`s). The stored style edge
/// goes through `sanitize_animation_edge_sec` instead, which adds the 10s
/// [`MAX_ANIMATION_EDGE_SEC`] cap.
fn sanitize_edge_sec(edge_sec: f64) -> f64 {
    if edge_sec.is_finite() && edge_sec > 0.0 {
        edge_sec
    } else {
        DEFAULT_ANIMATION_EDGE_SEC
    }
}

/// Seconds since the clip start at `time_sec`, using the same start
/// sanitization as [`TextClip::is_visible_at`] (negative finite starts
/// clamp to `0.0`). A non-finite start yields `NaN` (callers sanitize).
fn local_elapsed_sec(clip: &TextClip, time_sec: f64) -> f64 {
    if clip.start_time.is_finite() {
        time_sec - clip.start_time.max(0.0)
    } else {
        f64::NAN
    }
}

/// Fade-in curve over `local_t` (seconds since clip start) with the edge
/// sanitized via [`sanitize_edge_sec`]: `local_t < 0.0` -> `0.0`,
/// `local_t >= edge` -> `1.0`, else `local_t / edge`. Non-finite `local_t`
/// yields `1.0` for `+inf` (past any finite edge) and `0.0` otherwise.
fn fade_in_opacity(local_t: f64, edge_sec: f64) -> f32 {
    let edge = sanitize_edge_sec(edge_sec);
    if !local_t.is_finite() {
        return if local_t == f64::INFINITY {
            1.0
        } else {
            0.0
        };
    }
    if local_t < 0.0 {
        0.0
    } else if local_t >= edge {
        1.0
    } else {
        (local_t / edge) as f32
    }
}

/// Fade-out curve: the mirror of [`fade_in_opacity`] at the clip end —
/// `(duration - local_t) / edge`, clamped to `0.0` at/after the end and
/// to `1.0` at/before `duration - edge`. A non-finite local time or a
/// non-finite/non-positive `duration` yields `0.0` (such a clip is never
/// visible; see [`TextClip::is_visible_at`]).
fn fade_out_opacity(local_t: f64, duration: f64, edge_sec: f64) -> f32 {
    let edge = sanitize_edge_sec(edge_sec);
    if !local_t.is_finite() || !duration.is_finite() || duration <= 0.0 {
        return 0.0;
    }
    let remaining = duration - local_t;
    if remaining <= 0.0 {
        0.0
    } else if remaining >= edge {
        1.0
    } else {
        (remaining / edge) as f32
    }
}

/// Pure entrance/exit opacity for `clip` at `time_sec` under `animation`,
/// in `0.0..=1.0`. With local `t = time_sec - start` (start sanitized as
/// in [`TextClip::is_visible_at`]) and `edge_sec` sanitized to
/// [`DEFAULT_ANIMATION_EDGE_SEC`] when not finite and `> 0.0`:
///
/// - `None`: always `1.0`.
/// - `FadeIn` / `SlideUpIn`: `0.0` for `t < 0`, `t / edge` during the
///   edge, `1.0` for `t >= edge` (no exit fade — past the clip end the
///   curve stays `1.0`; the renderer simply does not paint invisible
///   clips, see [`visible_clips`]).
/// - `FadeOut`: `(duration - t) / edge`, clamped to `1.0` before the exit
///   edge and to `0.0` at/after the end.
/// - `FadeInOut`: the minimum of the fade-in and fade-out curves.
///
/// A non-finite `time_sec` or clip start yields `0.0` for every animated
/// variant (and `1.0` for `None`); a non-finite/non-positive duration
/// zeroes the fade-out component.
pub fn opacity_at(
    clip: &TextClip,
    animation: TextAnimation,
    time_sec: f64,
    edge_sec: f64,
) -> f32 {
    if animation == TextAnimation::None {
        return 1.0;
    }
    if !time_sec.is_finite() || !clip.start_time.is_finite() {
        return 0.0;
    }
    let t = local_elapsed_sec(clip, time_sec);
    let opacity = match animation {
        TextAnimation::None => 1.0,
        TextAnimation::FadeIn | TextAnimation::SlideUpIn => fade_in_opacity(t, edge_sec),
        TextAnimation::FadeOut => fade_out_opacity(t, clip.duration, edge_sec),
        TextAnimation::FadeInOut => {
            fade_in_opacity(t, edge_sec).min(fade_out_opacity(t, clip.duration, edge_sec))
        }
    };
    opacity.clamp(0.0, 1.0)
}

/// Pure vertical slide offset (px, positive = downward in egui
/// coordinates) for `animation` at local time `t_sec` (seconds since the
/// clip start — the caller computes `time_sec - clip.start_time`) over
/// an edge of `edge_sec` seconds (sanitized as in [`opacity_at`]).
///
/// Only `SlideUpIn` moves: `(1 - progress) * text_height *
/// [`SLIDE_UP_OFFSET_FRACTION`]`, where `progress` is the fade-in curve
/// (`t / edge` clamped to `0.0..=1.0`). The clip therefore starts
/// `text_height * 0.5` below its resting position and slides up to `0.0`
/// by the end of the edge. Every other animation yields `0.0`, as does a
/// non-finite or non-positive `text_height`.
pub fn slide_offset_y(
    animation: TextAnimation,
    t_sec: f64,
    edge_sec: f64,
    text_height: f32,
) -> f32 {
    if animation != TextAnimation::SlideUpIn {
        return 0.0;
    }
    let height = if text_height.is_finite() && text_height > 0.0 {
        text_height
    } else {
        0.0
    };
    if height <= 0.0 {
        return 0.0;
    }
    (1.0 - fade_in_opacity(t_sec, edge_sec)) * height * SLIDE_UP_OFFSET_FRACTION
}

/// Scale a color's (straight/unmultiplied) alpha by `opacity`, preserving
/// its RGB channels. `opacity` is clamped to `0.0..=1.0`; a non-finite
/// opacity is treated as `1.0`, and any opacity `>= 1.0` returns `color`
/// unchanged — so the `TextAnimation::None` render path is byte-identical
/// to the pre-animation renderer. Internal callers pass
/// [`opacity_at`]'s already-clamped output.
fn with_opacity(color: Color32, opacity: f32) -> Color32 {
    let opacity = if opacity.is_finite() {
        opacity.clamp(0.0, 1.0)
    } else {
        1.0
    };
    if opacity >= 1.0 {
        return color;
    }
    let [r, g, b, a] = color.to_srgba_unmultiplied();
    let a = (f32::from(a) * opacity).round() as u8;
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

/// Resolve the animation actually applied to one clip at paint time
/// (T995): a clip whose style animation is not [`TextAnimation::None`]
/// wins outright — its animation and sanitized (10s-capped) style edge;
/// otherwise the uniform fallback `uniform` (from
/// [`render_preview_overlay_with_animation`], edge sanitized by the
/// uncapped T881 rule) applies; with no fallback, `None` at the default
/// edge (inert). This is the single resolution the renderer uses per
/// clip, so the styled and uniform entry points cannot drift apart.
fn effective_animation(
    clip: &TextClip,
    uniform: Option<(TextAnimation, f64)>,
) -> (TextAnimation, f64) {
    if clip.style.animation != TextAnimation::None {
        (clip.style.animation, clip.style.sanitized_animation_edge_sec())
    } else if let Some((animation, edge_sec)) = uniform {
        (animation, sanitize_edge_sec(edge_sec))
    } else {
        (TextAnimation::None, DEFAULT_ANIMATION_EDGE_SEC)
    }
}

// ---------------------------------------------------------------------------
// Preview overlay painting
// ---------------------------------------------------------------------------

/// Draw every clip visible at `time_sec` over the preview `rect`, each
/// with its own style animation. Delegates to
/// [`render_preview_overlay_styled`] (T995): per-clip
/// `style.animation` / `style.animation_edge_sec` now apply, so a clip
/// carrying an animation animates through this old entry point with no
/// caller change. Clips with the default `TextAnimation::None` still
/// paint exactly as the pre-animation renderer did (opacity `1.0`, slide
/// offset `0.0`) — existing callers (including [`render_text_overlay`] /
/// [`preview_overlay_for`]) need no change. See the delegated-to function
/// for paint order, stacking, and clipping.
pub fn render_preview_overlay(painter: &Painter, rect: Rect, clips: &[TextClip], time_sec: f64) {
    render_preview_overlay_styled(painter, rect, clips, time_sec);
}

/// Draw every clip visible at `time_sec` over the preview `rect`, each
/// with its **own** `style.animation` / `style.animation_edge_sec`
/// (sanitized via [`TextClipStyle::sanitized_animation_edge_sec`]): no
/// uniform animation is imposed, so two visible clips can fade/slide
/// differently in the same call, and a `TextAnimation::None` clip paints
/// unanimated. This is the canonical styled entry point (T995);
/// [`render_preview_overlay`] delegates here.
///
/// Optional background box, optional text outline (stroke), then text
/// with a drop shadow. Paint order per clip: background fill, outline
/// passes (only when the sanitized outline width is `> 0.0`), shadow
/// galley, main galley. [`TextLayout`] is unchanged by the outline or
/// the animation: the offset passes may extend past the glyph/text rect,
/// and the painter clip rect below clips any overflow to the picture.
///
/// Animation is applied per clip as follows (all layers scaled — see
/// [`opacity_at`]): the clip's opacity multiplies the alpha of *every*
/// painted layer (background fill, outline passes, drop shadow, and main
/// text — no layer is exempt), and its [`slide_offset_y`] is added to the
/// vertical stack translation, shifting the text/bg rects (and anchor)
/// down by that amount for the entrance. The slide never affects the
/// stack block-height computation, and the translated bg rect is
/// re-intersected with `rect` (and everything is painted under the clip
/// rect), so a slid-down clip cannot paint outside the picture. With
/// `TextAnimation::None` both are identities (opacity `1.0` leaves colors
/// byte-unchanged, offset `0.0`), reproducing the pre-animation paint.
///
/// `clips` is expected to be pre-filtered with [`visible_clips`] (matching
/// the playhead), but each clip is re-checked against `time_sec` here so
/// passing the full list is equally correct. Empty/whitespace-only text is
/// skipped. Multiple visible clips are stacked as a vertically-centered
/// block (each individually laid out by [`TextClipStyle::layout`], then
/// translated by the stack offset). Painting is clipped to `rect`
/// (`with_clip_rect`): stacked blocks taller than the preview, oversized
/// glyphs, outline overflow, and the drop shadow cannot paint outside
/// the picture. A non-finite or degenerate (zero/negative-area) `rect`
/// paints nothing.
///
/// Font sizes are screen-space px (see the module docs): only the wrap
/// width scales with `rect`, the glyph size does not.
///
/// Call-site: paint after the frame texture, over the fitted picture
/// rect; see the module docs.
pub fn render_preview_overlay_styled(
    painter: &Painter,
    rect: Rect,
    clips: &[TextClip],
    time_sec: f64,
) {
    render_preview_overlay_inner(painter, rect, clips, time_sec, None);
}

/// Draw every clip visible at `time_sec` over the preview `rect`,
/// keeping the T881 uniform-animation signature for compatibility, with
/// the T995 precedence rule (see `effective_animation`): a clip whose
/// style animation is not [`TextAnimation::None`] paints with its style
/// animation/edge and ignores the uniform parameters; only clips whose
/// style animation is `None` fall back to the uniform `animation`
/// (edge `edge_sec`, sanitized as in [`opacity_at`]). This is a change
/// from T881, where the uniform animation applied to every clip — for
/// clips all carrying `TextAnimation::None` (the T881-era default) the
/// paint is identical. Prefer [`render_preview_overlay_styled`] (which
/// this delegates past, with no uniform fallback) for new callers; see
/// it for paint order, stacking, and clipping.
pub fn render_preview_overlay_with_animation(
    painter: &Painter,
    rect: Rect,
    clips: &[TextClip],
    time_sec: f64,
    animation: TextAnimation,
    edge_sec: f64,
) {
    render_preview_overlay_inner(painter, rect, clips, time_sec, Some((animation, edge_sec)));
}

/// Shared overlay paint loop behind [`render_preview_overlay_styled`]
/// (`uniform: None`) and [`render_preview_overlay_with_animation`]
/// (`uniform: Some(..)`, fallback only for `TextAnimation::None` clips).
fn render_preview_overlay_inner(
    painter: &Painter,
    rect: Rect,
    clips: &[TextClip],
    time_sec: f64,
    uniform: Option<(TextAnimation, f64)>,
) {
    if !rect.is_finite() || rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }
    // Measure + lay out first so the stack can be centered as a block.
    let wrap_width = (rect.width() - 2.0 * PREVIEW_PADDING_PX).max(1.0);
    let mut items: Vec<(
        Arc<egui::Galley>,
        TextLayout,
        Color32,
        Option<Color32>,
        Vec<Vec2>,
        Color32,
        f32,
        f32,
    )> = Vec::new();
    for clip in visible_clips(clips, time_sec) {
        if clip.style.text.trim().is_empty() {
            continue;
        }
        let font_id = clip.style.font_id();
        // Lay out uncolored (PLACEHOLDER) so the same galley can be painted
        // multiple times with different colors: outline passes (when on),
        // shadow, then real text.
        let galley = painter.layout(
            clip.style.text.clone(),
            font_id,
            Color32::PLACEHOLDER,
            wrap_width,
        );
        let layout = clip.style.layout(rect, galley.rect.size());
        // Per-clip animation state (T995 resolution over the T881
        // helpers): style animation wins, uniform is only a fallback for
        // `None` clips (see `effective_animation`). Opacity scales every
        // painted layer's alpha below; slide_y shifts this clip's layout
        // rects down during a SlideUpIn entrance (on top of the stack
        // offset).
        let (effective_animation, effective_edge) = effective_animation(clip, uniform);
        let opacity = opacity_at(clip, effective_animation, time_sec, effective_edge);
        let slide_y = slide_offset_y(
            effective_animation,
            local_elapsed_sec(clip, time_sec),
            effective_edge,
            layout.text_rect.height(),
        );
        items.push((
            galley,
            layout,
            clip.style.color32(),
            clip.style.bg_color32(),
            outline_offsets(clip.style.outline_width_px),
            clip.style.outline_color32(),
            opacity,
            slide_y,
        ));
    }
    if items.is_empty() {
        return;
    }

    // Stack offsets: each clip is laid out centered on its own; translate
    // so the whole block (heights + gaps) is centered on the preview.
    let total_height: f32 = items
        .iter()
        .map(|(_, l, _, _, _, _, _, _)| l.text_rect.height())
        .sum::<f32>()
        + STACK_GAP_PX * (items.len() - 1) as f32;
    let mut preceding = 0.0_f32; // heights + gaps of clips above this one
    for (galley, layout, color, bg, stroke_offsets, outline_color, opacity, slide_y) in items {
        let height = layout.text_rect.height();
        let dy = preceding - (total_height - height) / 2.0;
        preceding += height + STACK_GAP_PX;
        // Stack offset plus this clip's SlideUpIn entrance offset (0.0 for
        // every other animation); translates text_rect, bg_rect, and
        // anchor_pos together. `total_height` above is computed from the
        // un-slid heights, so sliding never changes the stack layout.
        let mut layout = layout.translated(Vec2::new(0.0, dy + slide_y));
        // Stacking can push the (individually clipped) bg box outside the
        // picture; re-intersect after translation.
        layout.bg_rect = layout.bg_rect.intersect(rect);

        let clipped = painter.with_clip_rect(rect);
        // Animation opacity scales every layer's alpha (bg, outline,
        // shadow, main text); at opacity 1.0 each is returned unchanged.
        if let Some(bg) = bg {
            if layout.bg_rect.is_positive() {
                // `4.0` rounding mirrors preview.rs's rect_filled call.
                clipped.rect_filled(layout.bg_rect, 4.0, with_opacity(bg, opacity));
            }
        }
        let shadow_offset = (layout.font_id.size * 0.04).clamp(1.0, 3.0);
        let origin = layout.text_rect.min;
        // Outline (stroke) passes: after the bg fill, before the shadow
        // and main text. Empty when the sanitized width is 0 (off), so
        // the default style makes no extra galley calls and paints
        // pixel-identically to before.
        let scaled_outline_color = with_opacity(outline_color, opacity);
        for offset in &stroke_offsets {
            clipped.galley(origin + *offset, galley.clone(), scaled_outline_color);
        }
        clipped.galley(
            origin + Vec2::new(shadow_offset, shadow_offset),
            galley.clone(),
            with_opacity(SHADOW_COLOR, opacity),
        );
        clipped.galley(origin, galley, with_opacity(color, opacity));
    }
}

/// T529 spec name for [`render_preview_overlay`]: draw every clip visible
/// at `playhead_sec` over `rect` (per-clip style animation included, via
/// the styled delegation). See that function for stacking,
/// shadow/background, and empty-text behaviour.
pub fn render_text_overlay(
    painter: &Painter,
    rect: Rect,
    clips: &[TextClip],
    playhead_sec: f64,
) {
    render_preview_overlay(painter, rect, clips, playhead_sec);
}

/// Picture rect to paint the overlay into: the fitted (letterboxed)
/// texture `picture_rect` when a frame was drawn, else the allocated
/// `pane_rect`. A non-finite or degenerate (zero/negative-area) fitted
/// rect is ignored in favour of `pane_rect`, so a bad fitted rect (e.g.
/// from a NaN `fit_size`) cannot poison the overlay. Pure.
pub fn overlay_rect_for(pane_rect: Rect, picture_rect: Option<Rect>) -> Rect {
    match picture_rect {
        Some(picture) if picture.is_finite() && picture.is_positive() => picture,
        _ => pane_rect,
    }
}

/// Integrator entry point (T529) for painting text over the preview pane:
/// resolves [`overlay_rect_for`] and delegates to [`render_text_overlay`].
///
/// Call site — after the texture (or placeholder) is drawn, passing the
/// fitted texture rect as `picture_rect` when a frame was drawn and
/// `None` otherwise. The caller owns obtaining the fitted rect (from
/// the pane's picture-rect accessor, when it exposes one); this module
/// only resolves which rect to paint into:
///
/// ```ignore
/// crate::text_clip::preview_overlay_for(
///     ui.painter(),
///     pane_rect,
///     picture_rect, // Option<Rect>: Some(fitted) when drawn, else None
///     &self.text_clips,
///     self.transport.playhead_sec,
/// );
/// ```
pub fn preview_overlay_for(
    painter: &Painter,
    pane_rect: Rect,
    picture_rect: Option<Rect>,
    clips: &[TextClip],
    playhead_sec: f64,
) {
    render_text_overlay(
        painter,
        overlay_rect_for(pane_rect, picture_rect),
        clips,
        playhead_sec,
    );
}

// ---------------------------------------------------------------------------
// Persistence bridge: TextClip <-> model::TextClip
// ---------------------------------------------------------------------------
//
// Mirrors the shapes bridge (shapes.rs §Persistence bridge): pure per-clip
// mappers plus Project.text_clips helpers. Everything the native view
// cannot represent (whole transform, font weight/style, vertical
// align, line height, letter spacing, shadow, decoration, fill/strokes/
// background_box/shader, animation, keyframes, effects, blend, emphasis,
// behind_subject, metadata, text3d, scroll, runs, extras) is dropped on
// import and — on a matched apply — carried over from the existing model
// clip verbatim; fresh clips get the web defaults (DEFAULT_TEXT_STYLE /
// DEFAULT_TEXT_TRANSFORM in core text/types.ts). Font family is
// represented (T2360): seeded sanitized from the model on import and
// written sanitized by `text_clip_to_model`, so appends carry the mirror
// family; a matched apply still preserves the existing model family
// verbatim (see `apply_text_clips_to_project`). Text colours quantise to
// #rrggbb (alpha dropped, read back as 1.0). "justify" imports as Center.
// The per-channel quantiser is the existing `channel_to_u8` above (same
// rule the shapes copy uses), so it is not redefined here.

/// RGB as a core `#rrggbb` hex colour (alpha has no model counterpart here).
fn rgba_to_hex_color(rgba: [f32; 4]) -> String {
    format!(
        "#{:02x}{:02x}{:02x}",
        channel_to_u8(rgba[0]),
        channel_to_u8(rgba[1]),
        channel_to_u8(rgba[2])
    )
}

/// Parse `#rrggbb` / `rrggbb` into linear RGBA with alpha 1. Six-digit
/// only; the `is_ascii` guard keeps multibyte input from panicking on
/// byte slices (copied from shapes.rs, where the app-side copy lacked it).
fn parse_hex_color(text: &str) -> Option<[f32; 4]> {
    let hex = text.trim().trim_start_matches('#');
    if hex.len() != 6 || !hex.is_ascii() {
        return None;
    }
    let channel = |pair: &str| u8::from_str_radix(pair, 16).ok().map(|v| v as f32 / 255.0);
    Some([
        channel(&hex[0..2])?,
        channel(&hex[2..4])?,
        channel(&hex[4..6])?,
        1.0,
    ])
}

/// Core `DEFAULT_TEXT_TRANSFORM` (centred, unit scale). NOTE: for text,
/// `scale` is a glyph-scale multiplier (identity = 1,1) — unlike the
/// shapes bridge, where scale encodes the rect size. Do not reuse
/// `rect_frac_from_transform` semantics here.
fn default_text_transform() -> model::Transform {
    model::Transform {
        position: model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.5 },
        scale: model::Point { extra: std::collections::BTreeMap::new(), x: 1.0, y: 1.0 },
        rotation: 0.0,
        anchor: model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.5 },
        opacity: 1.0,
        border_radius: None,
        fit_mode: None,
        rotate_3d: None,
        perspective: None,
        transform_style: None,
        crop: None,
        extra: BTreeMap::new(),
    }
}

impl TextClip {
    /// Convert to a project-file [`model::TextClip`] on track `track_id`.
    /// Method form of [`text_clip_to_model`]; pure — `self` is sanitised
    /// on a copy via [`TextClip::new`], never mutated.
    pub fn to_model(&self, track_id: &str) -> model::TextClip {
        text_clip_to_model(self, track_id)
    }

    /// Native preview clip from a project-file [`model::TextClip`].
    /// Method form of [`model_to_text_clip`]; pure, sanitised on import.
    pub fn from_model(clip: &model::TextClip) -> Self {
        model_to_text_clip(clip)
    }
}

/// Convert a native [`TextClip`] to a project-file [`model::TextClip`]
/// (`Project.text_clips` entry) on track `track_id`. Pure. Mapping per
/// the module's bridge table: view-owned fields fresh (id, sanitised
/// times, top-level `text`, sanitised font family, font size, colours,
/// align, single stroke); everything else takes the web defaults
/// (`None`/empty) — matched-clip preservation lives in
/// [`apply_text_clips_to_project`], not here.
pub fn text_clip_to_model(clip: &TextClip, track_id: &str) -> model::TextClip {
    let clean = TextClip::new(
        clip.id.clone(),
        clip.start_time,
        clip.duration,
        clip.style.clone(),
    );
    let outline = clean.style.sanitized_outline_width_px();
    model::TextClip {
        id: clean.id,
        track_id: track_id.to_string(),
        start_time: clean.start_time,
        duration: clean.duration,
        text: clean.style.text.clone(),
        style: model::TextStyle {
            font_family: clean.style.sanitized_font_family(),
            font_size: f64::from(sanitize_font_size_px(clean.style.font_size_px)),
            font_weight: serde_json::json!("bold"),
            font_style: "normal".to_string(),
            color: rgba_to_hex_color(clean.style.color),
            background_color: clean.style.bg.map(rgba_to_hex_color),
            stroke_color: (outline > 0.0).then(|| rgba_to_hex_color(clean.style.outline_color)),
            stroke_width: (outline > 0.0).then(|| f64::from(outline)),
            shadow_color: None,
            shadow_blur: None,
            shadow_offset_x: None,
            shadow_offset_y: None,
            text_align: match clean.style.align {
                TextAlign::Left => "left".to_string(),
                TextAlign::Center => "center".to_string(),
                TextAlign::Right => "right".to_string(),
            },
            vertical_align: "middle".to_string(),
            line_height: 1.2,
            letter_spacing: 0.0,
            text_decoration: None,
            fill: None,
            strokes: None,
            background_box: None,
            shader: None,
            extra: BTreeMap::new(),
        },
        transform: default_text_transform(),
        animation: None,
        keyframes: Vec::new(),
        effects: None,
        blend_mode: None,
        blend_opacity: None,
        emphasis_animation: None,
        behind_subject: None,
        metadata: None,
        text3d: None,
        scroll: None,
        runs: None,
        extra: BTreeMap::new(),
    }
}

/// Convert a project-file [`model::TextClip`] back to the native preview
/// clip. Pure; sanitised on import via [`TextClip::new`] plus the seeded
/// outline pair and the sanitised font family (T2360). Dropped (no view
/// counterpart; preserved on matched apply): `track_id`, whole
/// `transform`, font weight/style, shadow fields, vertical align, line
/// height, letter spacing, decoration, fill/strokes/background_box/
/// shader, web `animation`, keyframes, effects, blend fields, emphasis,
/// behind_subject, metadata, text3d, scroll, runs, extras. `"justify"`
/// imports as [`TextAlign::Center`] (the view has no Justify variant).
pub fn model_to_text_clip(clip: &model::TextClip) -> TextClip {
    let mut style = TextClipStyle::default();
    style.text = clip.text.clone();
    if clip.style.font_size.is_finite() && clip.style.font_size > 0.0 {
        style.font_size_px = clip.style.font_size as f32;
    }
    style.font_family = sanitize_font_family(&clip.style.font_family);
    if let Some(color) = parse_hex_color(&clip.style.color) {
        style.color = color;
    }
    if let Some(bg) = clip
        .style
        .background_color
        .as_deref()
        .and_then(parse_hex_color)
    {
        style.bg = Some(bg);
    }
    style.align = match clip.style.text_align.as_str() {
        "left" => TextAlign::Left,
        "right" => TextAlign::Right,
        _ => TextAlign::Center,
    };
    if let Some(width) = clip.style.stroke_width {
        style.outline_width_px = sanitize_outline_width_px(width as f32);
    }
    if let Some(color) = clip
        .style
        .stroke_color
        .as_deref()
        .and_then(parse_hex_color)
    {
        style.outline_color = color;
    }
    TextClip::new(clip.id.clone(), clip.start_time, clip.duration, style)
}

/// Preview clips for a slice of model text clips, in slice order. Pure.
pub fn text_clips_from_model(clips: &[model::TextClip]) -> Vec<TextClip> {
    clips.iter().map(model_to_text_clip).collect()
}

/// Snapshot `project.text_clips` as native preview clips, in vec order.
/// `None` (and `Some(vec![])`) snapshots to empty. Pure.
pub fn text_clips_snapshot_from_project(project: &model::Project) -> Vec<TextClip> {
    text_clips_from_model(project.text_clips.as_deref().unwrap_or(&[]))
}

/// Append `clip` to `project.text_clips` (initialising the vec when
/// `None`) as `text_clip_to_model(clip, track_id)`; returns the new
/// index. No id uniqueness check and no empty-id minting — the caller
/// owns ids ([`next_text_clip_id`]); a duplicate (or empty) id simply
/// appends. Minting for empty ids happens only on the
/// [`apply_text_clips_to_project`] append path.
pub fn add_text_to_project(
    project: &mut model::Project,
    clip: &TextClip,
    track_id: &str,
) -> usize {
    let model_clip = text_clip_to_model(clip, track_id);
    let clips = project.text_clips.get_or_insert_default();
    clips.push(model_clip);
    clips.len() - 1
}

/// Remove the first `project.text_clips` entry with this id; `false`
/// (no mutation) when absent/`None`. Leaves `Some(vec![])` after the
/// last removal.
pub fn remove_text_from_project(project: &mut model::Project, id: &str) -> bool {
    let Some(clips) = project.text_clips.as_mut() else {
        return false;
    };
    let Some(index) = clips.iter().position(|clip| clip.id == id) else {
        return false;
    };
    clips.remove(index);
    true
}

/// Write `clips` into `project.text_clips` immediately, one at a time,
/// returning how many were written. Preferred write-back (over any
/// replace-all sync): never deletes a model clip. Matched clips (first
/// id match, non-empty id) update in place; model-only fields carry
/// over from the matched clip — including its `track_id`, whole
/// `transform`, and `style.font_family` — except `runs`, which is dropped
/// when the text changed (stale runs would override the edit in web
/// rich-text rendering). Appended clips instead carry the mirror's
/// sanitised font family via [`text_clip_to_model`] (T2360).
/// Unmatched model clips survive untouched; empty input is a no-op.
/// New clips (no match) append on `track_id`; an empty-id new clip
/// first gets an id minted by [`next_text_clip_id`] over the project's
/// current clips (so repeated empty-id clips in one call mint distinct
/// ids, as each append lands in the project before the next mint).
pub fn apply_text_clips_to_project(
    project: &mut model::Project,
    clips: &[TextClip],
    track_id: &str,
) -> usize {
    let mut written = 0;
    for clip in clips {
        let matched_index = if clip.id.is_empty() {
            None
        } else {
            project
                .text_clips
                .as_ref()
                .and_then(|cs| cs.iter().position(|c| c.id == clip.id))
        };
        match matched_index {
            Some(index) => {
                let existing = project
                    .text_clips
                    .as_ref()
                    .expect("matched index implies text_clips is Some")[index]
                    .clone();
                let mut fresh = text_clip_to_model(clip, track_id);
                // Model-only fields: carry over from the matched clip.
                // `font_family` is carried over too (below): the mirror
                // now seeds/writes it (T2360), but on a matched apply the
                // existing model family stays authoritative until the
                // app-side sync sites (T2311 direct-to-model write, out
                // of scope here) move to the mirror — appends, having no
                // existing clip, use the mirror family from
                // `text_clip_to_model`.
                fresh.track_id = existing.track_id;
                fresh.transform = existing.transform;
                fresh.animation = existing.animation;
                fresh.keyframes = existing.keyframes;
                fresh.effects = existing.effects;
                fresh.blend_mode = existing.blend_mode;
                fresh.blend_opacity = existing.blend_opacity;
                fresh.emphasis_animation = existing.emphasis_animation;
                fresh.behind_subject = existing.behind_subject;
                fresh.metadata = existing.metadata;
                fresh.text3d = existing.text3d;
                fresh.scroll = existing.scroll;
                fresh.extra = existing.extra;
                fresh.runs = if fresh.text == existing.text {
                    existing.runs
                } else {
                    None
                };
                fresh.style.font_family = existing.style.font_family;
                fresh.style.font_weight = existing.style.font_weight;
                fresh.style.font_style = existing.style.font_style;
                fresh.style.shadow_color = existing.style.shadow_color;
                fresh.style.shadow_blur = existing.style.shadow_blur;
                fresh.style.shadow_offset_x = existing.style.shadow_offset_x;
                fresh.style.shadow_offset_y = existing.style.shadow_offset_y;
                fresh.style.vertical_align = existing.style.vertical_align;
                fresh.style.line_height = existing.style.line_height;
                fresh.style.letter_spacing = existing.style.letter_spacing;
                fresh.style.text_decoration = existing.style.text_decoration;
                fresh.style.fill = existing.style.fill;
                fresh.style.strokes = existing.style.strokes;
                fresh.style.background_box = existing.style.background_box;
                fresh.style.shader = existing.style.shader;
                fresh.style.extra = existing.style.extra;
                project
                    .text_clips
                    .as_mut()
                    .expect("matched index implies text_clips is Some")[index] = fresh;
            }
            None => {
                if clip.id.is_empty() {
                    // Apply-add path only: mint against the project's
                    // current clips (already-appended clips from this
                    // call are included, so mints stay distinct).
                    let existing = text_clips_snapshot_from_project(project);
                    let mut minted = clip.clone();
                    minted.id = next_text_clip_id(&existing);
                    add_text_to_project(project, &minted, track_id);
                } else {
                    add_text_to_project(project, clip, track_id);
                }
            }
        }
        written += 1;
    }
    written
}

// ---------------------------------------------------------------------------
// Rich-text runs (pure ops, T1670; MIGRATION 3.5.14 PARTIAL)
// ---------------------------------------------------------------------------
//
// Representation note (verified against this tree, correcting the task
// premise): `model::TextClip::runs` is `Option<serde_json::Value>`
// ("`TextRun[]` rich-text runs; not yet ported", `model.rs`) — there is
// no typed `TextRun` struct in Rust to mirror. The typed shape is the
// web one: `TextRun { text, style }` / `TextRunStyle` in
// `packages/core/src/text/types.ts`. The native types below mirror that
// shape field-for-field (serde camelCase; an absent field inherits the
// clip style), using `model.rs` conventions for the shared fields
// (`font_weight`/`fill` opaque `Value`, `font_size: f64`, `color` a hex
// `String`). There are no separate `bold`/`italic` booleans in the
// model: bold is a `font_weight` (`"bold"` or a number) and italic is
// `font_style: "italic"`.
//
// Runs live on the native [`TextClip`] (`runs`, added above): empty is
// the implicit single run over `style.text` (web `runsForText` lazy
// migration); when non-empty the run texts concatenate to
// `style.text`. The T1346 bridge above is intentionally untouched —
// `text_clip_to_model` still writes fresh `runs: None` and a matched
// apply still preserves model runs iff the text is unchanged — so
// wiring these native runs into the model `Value` (and into the
// painter, which still paints `style.text` as one style) is follow-up
// work. The ops here keep `style.text` in sync with the concatenated
// run texts whenever `runs` is non-empty, which is what makes that
// bridge rule drop stale model runs after a text edit. All offsets in
// this section are *char* offsets (Unicode scalar values), never byte
// offsets.

/// Per-run style overrides of one rich-text run, mirroring web
/// `TextRunStyle` (`packages/core/src/text/types.ts`) field-for-field.
/// Every field is optional: `None` inherits from the clip's
/// [`TextClipStyle`]. Serde uses the web camelCase names and omits
/// absent fields, so a run serializes exactly as the web `runs` entries
/// do (modulo the still-unwired model bridge; see the section docs).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextRunStyle {
    /// `fontFamily`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_family: Option<String>,
    /// `fontWeight`: `100..=900 | "normal" | "bold"` — number or string,
    /// kept opaque like `model::TextStyle::font_weight`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_weight: Option<serde_json::Value>,
    /// `fontStyle`: `"normal" | "italic"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_style: Option<String>,
    /// `fontSize` (px in web/model units).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_size: Option<f64>,
    /// `color`: hex colour string (web/model convention, unlike the
    /// native clip style's `[f32; 4]`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// `fill`: solid/gradient paint, kept opaque like
    /// `model::TextStyle::fill` (`TextFill` is not yet ported).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fill: Option<serde_json::Value>,
    /// `letterSpacing` (px).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub letter_spacing: Option<f64>,
    /// `baselineShift` (px; positive raises the run).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_shift: Option<f64>,
    /// `underline`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub underline: Option<bool>,
    /// `smallCaps`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub small_caps: Option<bool>,
    /// `ligatures` (standard ligatures; web default on).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ligatures: Option<bool>,
    /// `tabularFigures`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tabular_figures: Option<bool>,
}

/// One rich-text run (`TextRun` on the web): a contiguous piece of the
/// clip text plus its style overrides. When a clip's `runs` is
/// non-empty, the run texts concatenate (in order) to the clip's plain
/// text. Pure data; painting rich runs is follow-up work (see the
/// section docs).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TextRun {
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub style: TextRunStyle,
}

impl TextRun {
    pub fn new(text: impl Into<String>, style: TextRunStyle) -> Self {
        Self {
            text: text.into(),
            style,
        }
    }
}

/// Style patch for [`set_run_style`], mirroring the [`TextRunStyle`]
/// fields with one extra level of `Option` so all three web
/// `applyRunStyle` actions are expressible: outer `None` leaves the
/// field unchanged, `Some(None)` clears the override (the text goes
/// back to inheriting the clip style), and `Some(Some(value))` sets
/// it. `Default::default()` is the empty patch (changes nothing).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RunStylePatch {
    pub font_family: Option<Option<String>>,
    pub font_weight: Option<Option<serde_json::Value>>,
    pub font_style: Option<Option<String>>,
    pub font_size: Option<Option<f64>>,
    pub color: Option<Option<String>>,
    pub fill: Option<Option<serde_json::Value>>,
    pub letter_spacing: Option<Option<f64>>,
    pub baseline_shift: Option<Option<f64>>,
    pub underline: Option<Option<bool>>,
    pub small_caps: Option<Option<bool>>,
    pub ligatures: Option<Option<bool>>,
    pub tabular_figures: Option<Option<bool>>,
}

/// Byte offset of the char at `char_offset` in `text` (`char_indices`
/// nth), or `text.len()` when `char_offset` is exactly the char count;
/// `None` when `char_offset` is out of range. This is the only
/// char-to-byte conversion the run ops use, so a multi-byte scalar is
/// never split.
fn byte_offset_for_char(text: &str, char_offset: usize) -> Option<usize> {
    text.char_indices()
        .nth(char_offset)
        .map(|(byte, _)| byte)
        .or_else(|| (char_offset == text.chars().count()).then_some(text.len()))
}

/// The substring of `text` spanning chars `[from_char, to_char)`.
/// Callers pass in-range offsets; out-of-range ends degrade to
/// `text.len()` via [`byte_offset_for_char`] and an empty span yields
/// `""`, so this never panics on a char boundary.
fn slice_run_text(text: &str, from_char: usize, to_char: usize) -> String {
    let start = byte_offset_for_char(text, from_char).unwrap_or(text.len());
    let end = byte_offset_for_char(text, to_char).unwrap_or(text.len());
    if start >= end {
        String::new()
    } else {
        text[start..end].to_string()
    }
}

/// The runs a clip effectively has: its explicit `runs`, or the single
/// implicit run over `style.text` (default style) when `runs` is empty
/// and the text is non-empty; empty when both are empty. Pure helper —
/// materializes nothing on the clip itself.
fn effective_runs(clip: &TextClip) -> Vec<TextRun> {
    if !clip.runs.is_empty() {
        return clip.runs.clone();
    }
    if clip.style.text.is_empty() {
        Vec::new()
    } else {
        vec![TextRun {
            text: clip.style.text.clone(),
            style: TextRunStyle::default(),
        }]
    }
}

/// Keep `style.text` equal to the concatenated run texts. Only called
/// after an op that left `runs` non-empty; with empty `runs`,
/// `style.text` itself is the authoritative plain text.
fn sync_style_text_from_runs(clip: &mut TextClip) {
    if !clip.runs.is_empty() {
        clip.style.text = clip.runs.iter().map(|run| run.text.as_str()).collect();
    }
}

fn patch_is_empty(patch: &RunStylePatch) -> bool {
    patch.font_family.is_none()
        && patch.font_weight.is_none()
        && patch.font_style.is_none()
        && patch.font_size.is_none()
        && patch.color.is_none()
        && patch.fill.is_none()
        && patch.letter_spacing.is_none()
        && patch.baseline_shift.is_none()
        && patch.underline.is_none()
        && patch.small_caps.is_none()
        && patch.ligatures.is_none()
        && patch.tabular_figures.is_none()
}

/// Apply one patch to one style in place (see [`RunStylePatch`] for the
/// three-way field semantics).
fn apply_patch(style: &mut TextRunStyle, patch: &RunStylePatch) {
    if let Some(value) = &patch.font_family {
        style.font_family = value.clone();
    }
    if let Some(value) = &patch.font_weight {
        style.font_weight = value.clone();
    }
    if let Some(value) = &patch.font_style {
        style.font_style = value.clone();
    }
    if let Some(value) = &patch.font_size {
        style.font_size = *value;
    }
    if let Some(value) = &patch.color {
        style.color = value.clone();
    }
    if let Some(value) = &patch.fill {
        style.fill = value.clone();
    }
    if let Some(value) = &patch.letter_spacing {
        style.letter_spacing = *value;
    }
    if let Some(value) = &patch.baseline_shift {
        style.baseline_shift = *value;
    }
    if let Some(value) = &patch.underline {
        style.underline = *value;
    }
    if let Some(value) = &patch.small_caps {
        style.small_caps = *value;
    }
    if let Some(value) = &patch.ligatures {
        style.ligatures = *value;
    }
    if let Some(value) = &patch.tabular_figures {
        style.tabular_figures = *value;
    }
}

/// Web `normalizeRuns` parity: drop empty runs and merge adjacent runs
/// whose styles are equal (concatenating their texts).
fn normalize_merged_runs(runs: Vec<TextRun>) -> Vec<TextRun> {
    let mut out: Vec<TextRun> = Vec::new();
    for run in runs {
        if run.text.is_empty() {
            continue;
        }
        match out.last_mut() {
            Some(last) if last.style == run.style => last.text.push_str(&run.text),
            _ => out.push(run),
        }
    }
    out
}

/// Split `clip.runs[run_index]` (the implicit single run when `runs` is
/// empty) at `char_offset` chars into its text: the first half keeps
/// the run's place and style, the second half inherits a clone of the
/// same style, so the two halves are adjacent equal-style runs until a
/// later [`set_run_style`] differentiates them. The split point is a
/// char boundary via [`byte_offset_for_char`] (`char_indices` nth), so
/// multi-byte scalars are never cut. Returns `true` iff a split
/// happened.
///
/// Only strictly interior offsets split: `char_offset == 0`, `==` the
/// run's char length (the end), beyond it, an out-of-range
/// `run_index`, or an empty run/clip all return `false` with **no
/// mutation** (in particular, a failed split of an implicit-run clip
/// does not materialize `runs`). On success `style.text` is re-synced
/// to the (unchanged) concatenated text. Pure.
pub fn split_run_at(clip: &mut TextClip, run_index: usize, char_offset: usize) -> bool {
    let effective = effective_runs(clip);
    let Some(run) = effective.get(run_index) else {
        return false;
    };
    let char_len = run.text.chars().count();
    if char_offset == 0 || char_offset >= char_len {
        return false;
    }
    let Some(byte) = byte_offset_for_char(&run.text, char_offset) else {
        return false;
    };
    let first = TextRun {
        text: run.text[..byte].to_string(),
        style: run.style.clone(),
    };
    let second = TextRun {
        text: run.text[byte..].to_string(),
        style: run.style.clone(),
    };
    let mut runs = effective;
    runs.remove(run_index);
    runs.insert(run_index, second);
    runs.insert(run_index, first);
    clip.runs = runs;
    sync_style_text_from_runs(clip);
    true
}

/// Apply `style_patch` to the intersection of `range` (char offsets
/// over the concatenated run texts) with the clip's runs, splitting
/// runs at the range boundaries first (the shared char-boundary
/// slicing behind [`split_run_at`]) so no run is ever partially
/// styled. Returns the number of run *segments* — after that
/// boundary splitting, before the final merge of adjacent equal-style
/// runs — that received the patch. Afterwards adjacent equal-style
/// runs are merged and empty runs dropped (web `normalizeRuns`
/// parity), and `style.text` is re-synced (the text itself never
/// changes).
///
/// `range` is clamped to the total char count: an end past the text
/// styles through the last char. An empty range (including a reversed
/// one), a range starting at/after the end, or an empty patch
/// (`RunStylePatch::default()`) returns `0` with no mutation — not
/// even implicit-run materialization. On an implicit-run clip
/// (`runs` empty) a successful call materializes the run(s) over
/// `style.text`. Field semantics: see [`RunStylePatch`] (outer `None`
/// = leave, `Some(None)` = clear the override, `Some(Some(v))` = set).
/// Pure.
pub fn set_run_style(
    clip: &mut TextClip,
    range: Range<usize>,
    style_patch: RunStylePatch,
) -> usize {
    if range.is_empty() || patch_is_empty(&style_patch) {
        return 0;
    }
    let effective = effective_runs(clip);
    let total: usize = effective.iter().map(|run| run.text.chars().count()).sum();
    let start = range.start.min(total);
    let end = range.end.min(total);
    if start >= end {
        return 0;
    }

    let mut out: Vec<TextRun> = Vec::new();
    let mut patched = 0_usize;
    let mut cursor = 0_usize;
    for run in effective {
        let run_len = run.text.chars().count();
        let run_start = cursor;
        let run_end = cursor + run_len;
        cursor = run_end;
        if run_len == 0 {
            continue;
        }
        // Segment before the range (whole run when it ends at/before
        // `start`): unchanged style.
        let before_end = start.min(run_end);
        if run_start < before_end {
            out.push(TextRun {
                text: slice_run_text(&run.text, 0, before_end - run_start),
                style: run.style.clone(),
            });
        }
        // Segment inside the range: patched style.
        let mid_start = start.max(run_start);
        let mid_end = end.min(run_end);
        if mid_start < mid_end {
            let mut style = run.style.clone();
            apply_patch(&mut style, &style_patch);
            out.push(TextRun {
                text: slice_run_text(
                    &run.text,
                    mid_start - run_start,
                    mid_end - run_start,
                ),
                style,
            });
            patched += 1;
        }
        // Segment after the range (whole run when it starts at/after
        // `end`): unchanged style.
        let after_start = end.max(run_start);
        if after_start < run_end {
            out.push(TextRun {
                text: slice_run_text(&run.text, after_start - run_start, run_len),
                style: run.style.clone(),
            });
        }
    }

    clip.runs = normalize_merged_runs(out);
    sync_style_text_from_runs(clip);
    patched
}

/// The clip's plain text: the concatenated run texts when `runs` is
/// non-empty (runs are authoritative), otherwise `style.text` (the
/// implicit-run case). Pure.
pub fn plain_text(clip: &TextClip) -> String {
    if clip.runs.is_empty() {
        clip.style.text.clone()
    } else {
        clip.runs.iter().map(|run| run.text.as_str()).collect()
    }
}

/// Replace the clip's runs with a single run holding `text`, styled like
/// the current first run (or the default all-inherit
/// [`TextRunStyle`] when there is no explicit run to inherit from), and
/// set `style.text` to `text`. This is the plain-text edit path: the
/// editor edits one text field, rich segmentation collapses to a
/// single run, and the first run's overrides survive the edit.
/// Empty `text` clears `runs` back to the implicit form (plain text
/// `""`). Other clip fields are untouched. Pure.
pub fn set_plain_text_preserving_first_run_style(clip: &mut TextClip, text: &str) {
    let first_style = clip
        .runs
        .first()
        .map(|run| run.style.clone())
        .unwrap_or_default();
    if text.is_empty() {
        clip.runs.clear();
    } else {
        clip.runs = vec![TextRun {
            text: text.to_string(),
            style: first_style,
        }];
    }
    clip.style.text = text.to_string();
}

// ---------------------------------------------------------------------------
// Rich-text run lookups (pure, T1762)
// ---------------------------------------------------------------------------
//
// Additive over the T1670 run ops above: read-only index/range/style
// lookups by *char* offset. Char counting is `chars().count()` (Unicode
// scalar values) over [`plain_text`] — the same char semantics as
// [`split_run_at`] / [`set_run_style`], never byte offsets and never
// grapheme clusters. Ranges are half-open `[start, end)` char offsets
// into the plain text.
//
// Implicit-run convention: a clip with empty `runs` has one virtual
// implicit run at index `0` covering all of `style.text` (which is its
// [`plain_text`]). The helpers below report that run without
// materializing `runs` on the clip. This includes the empty-text case:
// run 0 still exists virtually with range `(0, 0)`, even though no char
// index maps to it (there are no chars). (This differs from the private
// `effective_runs` materialization helper above, which yields no run
// for empty text; the lookups here deliberately follow the
// "`implicit = 1`, run 0 = `(0, char_count)`" rule.) Explicit empty
// runs (possible via struct literals / JSON, though the T1670 ops
// normalize them away) contain no chars: they never own a char index,
// but `char_range_of_run` still reports their empty `[n, n)` range.

/// Number of runs in `clip`: `clip.runs.len()` when runs are explicit,
/// or `1` for the implicit single run when `runs` is empty (including
/// an empty-text implicit clip; see the section docs). Pure.
pub fn run_count(clip: &TextClip) -> usize {
    if clip.runs.is_empty() {
        1
    } else {
        clip.runs.len()
    }
}

/// Index of the run containing the char at `char_index` (a Unicode
/// scalar offset into [`plain_text`]). Valid char indices are
/// `0..char_count`, where `char_count` is
/// `plain_text(clip).chars().count()`; `char_index == char_count` (the
/// end, one past the last char) and anything beyond it return `None`,
/// as does every index on an empty-text clip. For an implicit-run clip
/// (`runs` empty) every valid index returns `Some(0)`: the one implicit
/// run covers all chars. Explicit empty runs contain no chars and are
/// never returned. Pure; materializes nothing.
pub fn run_index_at_char(clip: &TextClip, char_index: usize) -> Option<usize> {
    if char_index >= plain_text(clip).chars().count() {
        return None;
    }
    if clip.runs.is_empty() {
        return Some(0);
    }
    let mut start = 0_usize;
    for (index, run) in clip.runs.iter().enumerate() {
        let end = start + run.text.chars().count();
        if char_index < end {
            return Some(index);
        }
        start = end;
    }
    None
}

/// Clone of the style of the run containing the char at `char_index`
/// (see [`run_index_at_char`] for the valid index range). For an
/// implicit-run clip this is `TextRunStyle::default()` (the
/// all-inherit style — `TextRunStyle` derives `Default`, verified in
/// the T1670 section above). Returns `None` exactly where
/// [`run_index_at_char`] does: at/past the end of the plain text, or on
/// an empty-text clip. Explicit empty runs own no chars, so their
/// styles are unreachable here. Pure; materializes nothing.
pub fn run_style_at_char(clip: &TextClip, char_index: usize) -> Option<TextRunStyle> {
    let run_index = run_index_at_char(clip, char_index)?;
    if clip.runs.is_empty() {
        Some(TextRunStyle::default())
    } else {
        clip.runs.get(run_index).map(|run| run.style.clone())
    }
}

/// Half-open char range `[start, end)` of run `run_index` in
/// [`plain_text`] (char offsets, `chars().count()` per run, matching
/// [`split_run_at`]). The implicit run 0 of an empty-`runs` clip spans
/// the whole plain text, `(0, char_count)` — `(0, 0)` for empty text.
/// An explicit empty run spans `[n, n)` at its concatenation point.
/// Returns `None` when `run_index >= run_count(clip)`. Pure;
/// materializes nothing.
pub fn char_range_of_run(clip: &TextClip, run_index: usize) -> Option<(usize, usize)> {
    if clip.runs.is_empty() {
        return (run_index == 0).then_some((0, plain_text(clip).chars().count()));
    }
    let mut start = 0_usize;
    for (index, run) in clip.runs.iter().enumerate() {
        let end = start + run.text.chars().count();
        if index == run_index {
            return Some((start, end));
        }
        start = end;
    }
    None
}

// ---------------------------------------------------------------------------
// Rich-text runs <-> model Value (pure, T2004)
// ---------------------------------------------------------------------------
//
// Completes the T1670 follow-up noted above: conversion between the
// native typed runs ([`TextRun`] / [`TextRunStyle`]) and the project
// model's unported runs field (`model::TextClip::runs: Option<Value>`,
// "TextRun[] rich-text runs; not yet ported" in `model.rs`). The shape
// is the web one from `packages/core/src/text/types.ts`
// (`TextClip.runs?: TextRun[]`, `TextRun { text, style }`): a JSON
// array of `{"text": …, "style": {…}}` objects. These helpers are
// pure conversions only; assigning the result to a model clip's
// `runs` field (and reading it back) is the caller's job.

/// Serialize native `runs` to the model `runs` value: a JSON array
/// with one `{"text": …, "style": {…}}` object per run, in slice
/// order (the web `TextRun` shape). Pure.
///
/// The style object comes from serializing [`TextRunStyle`] via serde
/// ([`serde_json::to_value`]), so it uses the web camelCase keys and
/// omits every `None` override (`skip_serializing_if` on each field):
/// a default all-inherit style therefore serializes as `"style": {}`.
/// `to_value` is infallible for this plain struct (every field is a
/// `String`/`Value`/`f64`/`bool` option), but documented fallback on
/// the (theoretical) error is `Value::Null` for that run's style —
/// the run and its text are still emitted, never dropped or panicked
/// on. An empty `runs` slice yields an empty array (`[]`); use
/// [`model_runs_value_for_clip`] for the model-facing `Option` form,
/// which maps the empty/implicit case to `None` instead.
pub fn runs_to_model_value(runs: &[TextRun]) -> serde_json::Value {
    serde_json::Value::Array(
        runs.iter()
            .map(|run| {
                serde_json::json!({
                    "text": run.text,
                    "style": serde_json::to_value(&run.style)
                        .unwrap_or(serde_json::Value::Null),
                })
            })
            .collect(),
    )
}

/// Parse native runs from a model `runs` value (the shape
/// [`runs_to_model_value`] builds / the web `TextRun[]` JSON).
/// Tolerant and pure: it never panics and never fails wholesale.
///
/// Rules, per item of the top-level array:
///
/// - a non-array `value` (including `Null` and objects) yields an
///   empty vec;
/// - a non-object array item is skipped;
/// - an item whose `text` is missing or not a string is skipped
///   (documented: there is no text to keep; an empty string *is* a
///   string, so such an item is kept verbatim);
/// - an item whose `style` is missing or not an object (including
///   `null`) keeps its text with [`TextRunStyle::default()`] (the
///   all-inherit style);
/// - an object `style` is deserialized whole via
///   `serde_json::from_value(style.clone()).unwrap_or_default()` —
///   a documented whole-style fallback: `from_value` fails the
///   entire style if any one field has a bad type, so that run
///   falls back to `TextRunStyle::default()` even if sibling fields
///   in the same style object were valid (this is deliberately not
///   per-field salvage). Unknown style keys are ignored by serde.
///
/// Surviving items are kept verbatim, in order: no normalization
/// (empty-run dropping / adjacent merging) is applied here — that
/// remains the T1670 run ops' job.
pub fn runs_from_model_value(value: &serde_json::Value) -> Vec<TextRun> {
    let Some(items) = value.as_array() else {
        return Vec::new();
    };
    let mut runs = Vec::new();
    for item in items {
        let Some(object) = item.as_object() else {
            continue;
        };
        let Some(text) = object.get("text").and_then(|field| field.as_str()) else {
            continue;
        };
        let style: TextRunStyle = match object.get("style") {
            Some(style_value) if style_value.is_object() => {
                serde_json::from_value(style_value.clone()).unwrap_or_default()
            }
            _ => TextRunStyle::default(),
        };
        runs.push(TextRun {
            text: text.to_string(),
            style,
        });
    }
    runs
}

/// The model `runs` value for `clip` (`model::TextClip::runs:
/// Option<Value>`), or `None` when `clip.runs` is empty. Pure.
///
/// Parity with the T1670 implicit-run convention (and web
/// `runsForText` lazy migration): empty native runs mean the single
/// implicit run over `style.text`, which the model represents by
/// *absent* runs — so this returns `None` (the model field is
/// `skip_serializing_if = "Option::is_none"`, hence absent rather
/// than `[]` on write) and callers must not materialize an
/// equivalent one-run array for such clips. Any non-empty `runs`
/// yields `Some(runs_to_model_value(&clip.runs))`.
pub fn model_runs_value_for_clip(clip: &TextClip) -> Option<serde_json::Value> {
    if clip.runs.is_empty() {
        None
    } else {
        Some(runs_to_model_value(&clip.runs))
    }
}

// ---------------------------------------------------------------------------
// Emphasis animation value (pure, T1786)
// ---------------------------------------------------------------------------
//
// Mirrors the web `EmphasisAnimation` shape in
// `packages/core/src/graphics/types.ts` (lines 87-125, verified
// read-only): `EmphasisAnimationType` is the 26-member string union
// copied verbatim into [`EMPHASIS_ANIMATION_KINDS`] below, and the
// interface's core fields are `type` / `speed` / `intensity` / `loop`
// (lines 115-119; the remaining fields — `focusPoint`, `zoomScale`,
// `holdDuration`, `startTime`, `animationDuration` — are optional web
// extras this native struct deliberately does not carry). The project
// model stores the whole object opaquely as
// `emphasis_animation: Option<Value>` (`model.rs`, "EmphasisAnimation;
// not yet ported"), so [`emphasis_animation_value`] builds the `Value`
// a caller assigns there and [`parse_emphasis_animation`] reads one
// back. Neither touches the T1670 runs / T1762 lookups above.

/// Every valid web emphasis kind, verbatim from `EmphasisAnimationType`
/// (`packages/core/src/graphics/types.ts:87-113`). Matching is exact
/// (case-sensitive, no trimming); anything else is invalid. `"none"`
/// is a real web kind (the explicit no-animation value), so it
/// validates like any other member.
pub const EMPHASIS_ANIMATION_KINDS: [&str; 26] = [
    "none",
    "pulse",
    "shake",
    "bounce",
    "float",
    "spin",
    "flash",
    "heartbeat",
    "swing",
    "wobble",
    "jello",
    "rubber-band",
    "tada",
    "vibrate",
    "flicker",
    "glow",
    "breathe",
    "wave",
    "tilt",
    "zoom-pulse",
    "focus-zoom",
    "pan-left",
    "pan-right",
    "pan-up",
    "pan-down",
    "ken-burns",
];

/// Minimum sanitized emphasis speed. `types.ts:115-119` types `speed`
/// as a bare `number` and documents no range, so this fallback range
/// (`0.1..=10`) is the documented native clamp (see
/// `sanitize_emphasis_speed`).
pub const MIN_EMPHASIS_SPEED: f64 = 0.1;

/// Maximum sanitized emphasis speed (fallback range `0.1..=10`; no
/// range is documented in `types.ts`, see [`MIN_EMPHASIS_SPEED`]).
pub const MAX_EMPHASIS_SPEED: f64 = 10.0;

/// Emphasis speed used when a non-finite speed is sanitized (`1.0`, the
/// web UI's `DEFAULT_EMPHASIS.speed` —
/// `apps/web/src/components/editor/inspector/EmphasisAnimationSection.tsx:144-149`).
pub const DEFAULT_EMPHASIS_SPEED: f64 = 1.0;

/// Minimum sanitized emphasis intensity. `types.ts:115-119` types
/// `intensity` as a bare `number` and documents no range, so this
/// fallback range (`0..=1`) is the documented native clamp (see
/// `sanitize_emphasis_intensity`).
pub const MIN_EMPHASIS_INTENSITY: f64 = 0.0;

/// Maximum sanitized emphasis intensity (fallback range `0..=1`; no
/// range is documented in `types.ts`, see [`MIN_EMPHASIS_INTENSITY`]).
pub const MAX_EMPHASIS_INTENSITY: f64 = 1.0;

/// Emphasis intensity used when a non-finite intensity is sanitized
/// (`1.0`, the web UI's `DEFAULT_EMPHASIS.intensity` —
/// `apps/web/src/components/editor/inspector/EmphasisAnimationSection.tsx:144-149`).
pub const DEFAULT_EMPHASIS_INTENSITY: f64 = 1.0;

/// Whether `kind` is one of the 26 web `EmphasisAnimationType` members
/// ([`EMPHASIS_ANIMATION_KINDS`]). Exact match only.
fn is_emphasis_animation_kind(kind: &str) -> bool {
    EMPHASIS_ANIMATION_KINDS.contains(&kind)
}

/// Sanitize an emphasis speed: finite values clamp to
/// `MIN_EMPHASIS_SPEED..=MAX_EMPHASIS_SPEED` (`0.1..=10`, the fallback
/// range documented on [`MIN_EMPHASIS_SPEED`] — `types.ts` documents
/// no range); non-finite values fall back to
/// [`DEFAULT_EMPHASIS_SPEED`] (`1.0`) rather than clamping to an end,
/// matching this module's other sanitizers.
fn sanitize_emphasis_speed(speed: f64) -> f64 {
    if speed.is_finite() {
        speed.clamp(MIN_EMPHASIS_SPEED, MAX_EMPHASIS_SPEED)
    } else {
        DEFAULT_EMPHASIS_SPEED
    }
}

/// Sanitize an emphasis intensity: finite values clamp to
/// `MIN_EMPHASIS_INTENSITY..=MAX_EMPHASIS_INTENSITY` (`0..=1`, the
/// fallback range documented on [`MIN_EMPHASIS_INTENSITY`] —
/// `types.ts` documents no range); non-finite values fall back to
/// [`DEFAULT_EMPHASIS_INTENSITY`] (`1.0`).
fn sanitize_emphasis_intensity(intensity: f64) -> f64 {
    if intensity.is_finite() {
        intensity.clamp(MIN_EMPHASIS_INTENSITY, MAX_EMPHASIS_INTENSITY)
    } else {
        DEFAULT_EMPHASIS_INTENSITY
    }
}

/// The native emphasis animation: the core fields of web
/// `EmphasisAnimation` (`packages/core/src/graphics/types.ts:115-125`).
///
/// Field names here are the mandated native spellings (`kind` /
/// `looping`); serde renames them to the exact web keys — `kind` is
/// `"type"` and `looping` is `"loop"`, while `speed` / `intensity`
/// already match — so serializing this struct yields precisely
/// `{type, speed, intensity, loop}` and deserializing reads that
/// shape. All four fields are required (as in the web interface);
/// there are no serde defaults. The web's optional extras
/// (`focusPoint`, `zoomScale`, `holdDuration`, `startTime`,
/// `animationDuration`) have no counterpart here and are dropped by
/// [`parse_emphasis_animation`].
///
/// Values built via [`emphasis_animation_value`] /
/// [`parse_emphasis_animation`] are sanitized (valid kind, speed
/// clamped to `0.1..=10`, intensity to `0..=1`); a struct decoded
/// directly through serde keeps its numbers verbatim — use the
/// parser when sanitization is wanted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EmphasisAnimation {
    /// Web `type`: one of [`EMPHASIS_ANIMATION_KINDS`].
    #[serde(rename = "type")]
    pub kind: String,
    /// Web `speed` (sanitized to `0.1..=10` by the builder/parser).
    pub speed: f64,
    /// Web `intensity` (sanitized to `0..=1` by the builder/parser).
    pub intensity: f64,
    /// Web `loop`.
    #[serde(rename = "loop")]
    pub looping: bool,
}

/// Build the project-model `emphasis_animation` value for a text clip
/// from its parts, using the exact web keys
/// (`{"type": kind, "speed": …, "intensity": …, "loop": looping}`),
/// suitable for `model` clips' `emphasis_animation: Option<Value>`
/// field. Pure.
///
/// `kind` must be one of the 26 web kinds in
/// [`EMPHASIS_ANIMATION_KINDS`] (exact match); any other spelling —
/// including empty, differently-cased, or whitespace-padded — yields
/// `None` and builds nothing. `speed` / `intensity` are sanitized via
/// `sanitize_emphasis_speed` / `sanitize_emphasis_intensity` (finite:
/// clamped to `0.1..=10` / `0..=1`, the fallback ranges documented on
/// [`MIN_EMPHASIS_SPEED`] / [`MIN_EMPHASIS_INTENSITY`] since
/// `types.ts` documents no numeric range; non-finite: `1.0` / `1.0`).
pub fn emphasis_animation_value(
    kind: &str,
    speed: f64,
    intensity: f64,
    looping: bool,
) -> Option<serde_json::Value> {
    if !is_emphasis_animation_kind(kind) {
        return None;
    }
    Some(serde_json::json!({
        "type": kind,
        "speed": sanitize_emphasis_speed(speed),
        "intensity": sanitize_emphasis_intensity(intensity),
        "loop": looping,
    }))
}

/// Parse an [`EmphasisAnimation`] from a project-model
/// `emphasis_animation` value (the shape [`emphasis_animation_value`]
/// builds / the web `EmphasisAnimation` JSON). Pure.
///
/// Returns `None` for a non-object `value`, for a missing or
/// wrong-typed required key (`type` must be a string `kind`, `speed` /
/// `intensity` numbers, `loop` a bool — the four required web fields),
/// and for a `type` that is not one of the 26 web kinds in
/// [`EMPHASIS_ANIMATION_KINDS`]. Extra keys are ignored, so a web
/// value carrying the optional extras (`focusPoint`, `zoomScale`,
/// `holdDuration`, `startTime`, `animationDuration`, …) parses to its
/// core fields. `speed` / `intensity` are sanitized exactly as in
/// [`emphasis_animation_value`] (clamped to `0.1..=10` / `0..=1`).
pub fn parse_emphasis_animation(value: &serde_json::Value) -> Option<EmphasisAnimation> {
    let object = value.as_object()?;
    let kind = object.get("type")?.as_str()?;
    if !is_emphasis_animation_kind(kind) {
        return None;
    }
    let speed = object.get("speed")?.as_f64()?;
    let intensity = object.get("intensity")?.as_f64()?;
    let looping = object.get("loop")?.as_bool()?;
    Some(EmphasisAnimation {
        kind: kind.to_string(),
        speed: sanitize_emphasis_speed(speed),
        intensity: sanitize_emphasis_intensity(intensity),
        looping,
    })
}

// ---------------------------------------------------------------------------
// Heuristic text-width / line-count estimation (pure, T1856)
// ---------------------------------------------------------------------------
//
// HEURISTIC ONLY: the two functions below are deliberately simple
// per-character-factor estimates. They are NOT real font metrics: no font
// is loaded, shaped, or measured, and no glyph advance, kerning, ligature,
// hinting, or font-weight/stretch variation is considered. Actual rendered
// widths come from egui's measured galley paint path elsewhere in this
// module; use these helpers only for rough layout fallback / pure tests
// where no painter or font database is available, and expect them to be
// off by a font-dependent margin.

/// Per-character estimated advance, in em (multiples of the font size),
/// for [`estimate_text_width_px`]. Wide ranges are checked first, then the
/// space carve-out, then the remaining ASCII printables; everything else
/// (controls, non-ASCII outside the wide ranges, …) falls through to the
/// `0.8em` "other" factor.
fn estimated_char_em_width(ch: char) -> f64 {
    let cp = ch as u32;
    if (0x1100..=0x11FF).contains(&cp)
        || (0x2E80..=0x9FFF).contains(&cp)
        || (0xAC00..=0xD7AF).contains(&cp)
        || (0xF900..=0xFAFF).contains(&cp)
        || (0xFF00..=0xFF60).contains(&cp)
    {
        1.0
    } else if ch == ' ' {
        0.3
    } else if (0x20..=0x7E).contains(&cp) {
        // ASCII printable; the space (`0x20`) is carved out above at 0.3em.
        0.55
    } else {
        0.8
    }
}

/// Estimate the width of `text` at `font_size` (px) with a documented
/// HEURISTIC — not real font metrics (see the T1856 section note above).
/// Pure.
///
/// The estimate is `font_size * sum(per-char em factors)` with:
///
/// - wide CJK ranges (`0x1100..=0x11FF`, `0x2E80..=0x9FFF`,
///   `0xAC00..=0xD7AF`, `0xF900..=0xFAFF`, `0xFF00..=0xFF60`): `1.0em`
///   per char;
/// - space (`' '`): `0.3em`;
/// - other ASCII printable (`0x20..=0x7E`, space excluded as above):
///   `0.55em` per char;
/// - any other char (controls incl. tab/newline, non-ASCII outside the
///   wide ranges, …): `0.8em` per char.
///
/// Sanitization: a non-finite or non-positive `font_size` yields `0.0`
/// (the documented result — no fallback size is substituted). Empty text
/// yields `0.0` for any valid font size.
pub fn estimate_text_width_px(text: &str, font_size: f64) -> f64 {
    if !font_size.is_finite() || font_size <= 0.0 {
        return 0.0;
    }
    text.chars().map(estimated_char_em_width).sum::<f64>() * font_size
}

/// Estimate the number of lines `text` wraps to at `font_size` (px) within
/// `max_width_px`, using [`estimate_text_width_px`]. HEURISTIC ONLY — not
/// real font metrics / shaped layout (see the T1856 section note above).
/// Pure.
///
/// Greedy word wrap: words are the whitespace-separated runs of
/// `text.split_whitespace()` (any run of whitespace — spaces, tabs,
/// newlines — is one separator; an explicit newline is *not* a forced
/// line break). Words are placed left to right, charging one estimated
/// space (`0.3em`, via the estimator on `" "`) between words sharing a
/// line; a word that would overflow `max_width_px` starts a new line
/// instead.
///
/// A single word wider than `max_width_px` is split into
/// `ceil(word_width / max_width_px)` chunks (documented chunking): it
/// starts on a fresh line when the current line already holds a word,
/// occupies that many lines, and its last (partial) chunk remains the
/// current line, so following words may join it if they fit. Chunk and
/// fit comparisons use a tiny `1e-9` relative epsilon so exact-fit cases
/// (an estimated width a hair above an exact multiple of/maximal width
/// through binary floating point) do not spuriously wrap or gain a chunk.
///
/// Sanitization / invariants:
///
/// - empty `text` => `0` lines;
/// - non-empty `text` => at least `1` line, including whitespace-only
///   text (no words) and invalid-size cases below;
/// - a non-finite or non-positive `max_width_px` => `1` line for
///   non-empty text (no usable wrap width; this also avoids infinite
///   chunking of an over-wide word);
/// - an invalid `font_size` (non-finite or `<= 0.0`) makes every
///   estimated width `0.0`, so non-empty text fits on the single line
///   => `1` (given a usable `max_width_px`).
pub fn estimate_text_line_count(text: &str, font_size: f64, max_width_px: f64) -> usize {
    if text.is_empty() {
        return 0;
    }
    if !max_width_px.is_finite() || max_width_px <= 0.0 {
        return 1;
    }
    let space_width = estimate_text_width_px(" ", font_size);
    let fit_eps = 1e-9 * max_width_px.max(1.0);
    let mut lines: usize = 1;
    let mut current_width: f64 = 0.0;
    let mut current_has_word = false;
    for word in text.split_whitespace() {
        let word_width = estimate_text_width_px(word, font_size);
        if word_width > max_width_px + fit_eps {
            // Over-wide word: ceil chunks (see docs). Never 0 chunks here
            // (word_width > max_width_px), but keep the floor for safety.
            let chunks = ((word_width / max_width_px) - 1e-9).ceil().max(1.0) as usize;
            if current_has_word {
                lines += 1;
            }
            lines += chunks - 1;
            current_width = word_width - (chunks - 1) as f64 * max_width_px;
            current_has_word = true;
            continue;
        }
        if !current_has_word {
            current_width = word_width;
            current_has_word = true;
        } else if current_width + space_width + word_width <= max_width_px + fit_eps {
            current_width += space_width + word_width;
        } else {
            lines += 1;
            current_width = word_width;
            current_has_word = true;
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn preview() -> Rect {
        Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(800.0, 450.0))
    }

    fn clip(id: &str, start: f64, duration: f64) -> TextClip {
        TextClip::new(id, start, duration, TextClipStyle::default())
    }

    // -- style defaults ----------------------------------------------------

    #[test]
    fn default_style_is_new_title_white_centered_48() {
        let style = TextClipStyle::default();
        assert_eq!(style.text, "New Title");
        assert_eq!(style.font_size_px, 48.0);
        assert_eq!(style.font_family, "Inter");
        assert_eq!(style.font_family, DEFAULT_FONT_FAMILY);
        assert_eq!(style.sanitized_font_family(), "Inter");
        assert_eq!(style.color, [1.0, 1.0, 1.0, 1.0]);
        assert_eq!(style.align, TextAlign::Center);
        assert_eq!(style.bg, None);
        // Outline off by default: 0 width, opaque black.
        assert_eq!(style.outline_width_px, 0.0);
        assert_eq!(style.outline_color, [0.0, 0.0, 0.0, 1.0]);
        assert_eq!(style.outline_color32(), Color32::BLACK);
        // No per-clip animation by default (T995): None + 1.0s edge.
        assert_eq!(style.animation, TextAnimation::None);
        assert_eq!(style.animation_edge_sec, DEFAULT_ANIMATION_EDGE_SEC);
        assert_eq!(style.sanitized_animation_edge_sec(), 1.0);
        assert_eq!(style.sanitized_outline_width_px(), 0.0);
        assert!(
            outline_offsets(style.outline_width_px).is_empty(),
            "default style makes no outline passes (pixel-identical)"
        );
    }

    #[test]
    fn font_id_sanitizes_bad_sizes() {
        // Non-finite -> default; finite out-of-range -> clamped 8..=500
        // (inspector parity: `clamp_font_size(0.0) == MIN_FONT_SIZE`).
        for (bad, expected) in [
            (f32::NAN, DEFAULT_FONT_SIZE_PX),
            (f32::INFINITY, DEFAULT_FONT_SIZE_PX),
            (f32::NEG_INFINITY, DEFAULT_FONT_SIZE_PX),
            (0.0, MIN_FONT_SIZE_PX),
            (-12.0, MIN_FONT_SIZE_PX),
            (1.0, MIN_FONT_SIZE_PX),
            (7.9, MIN_FONT_SIZE_PX),
        ] {
            let style = TextClipStyle {
                font_size_px: bad,
                ..TextClipStyle::default()
            };
            assert_eq!(style.font_id(), FontId::proportional(expected), "size {bad}");
        }
        let style = TextClipStyle {
            font_size_px: 24.0,
            ..TextClipStyle::default()
        };
        assert_eq!(style.font_id(), FontId::proportional(24.0));
    }

    #[test]
    fn font_family_sanitize_trims_and_defaults_blank() {
        // T2360: trim, preserve case, blank -> model default ("Inter").
        assert_eq!(DEFAULT_FONT_FAMILY, "Inter");
        for (input, expected) in [
            ("Inter", "Inter"),
            ("Lora", "Lora"),
            ("  Lora ", "Lora"),
            ("\tRoboto\n", "Roboto"),
            ("", "Inter"),
            ("   ", "Inter"),
            (" \t\n ", "Inter"),
        ] {
            assert_eq!(sanitize_font_family(input), expected, "input = {input:?}");
            let style = TextClipStyle {
                font_family: input.to_string(),
                ..TextClipStyle::default()
            };
            assert_eq!(style.sanitized_font_family(), expected, "style = {input:?}");
        }
        // The default matches the model `TextStyle` default.
        assert_eq!(
            TextClipStyle::default().font_family,
            crate::model::TextStyle::default().font_family
        );
    }

    #[test]
    fn font_size_is_clamped_to_8_to_500() {
        assert_eq!(MIN_FONT_SIZE_PX, 8.0);
        assert_eq!(MAX_FONT_SIZE_PX, 500.0);
        for (size, expected) in [
            (8.0, 8.0),
            (48.0, 48.0),
            (500.0, 500.0),
            (501.0, MAX_FONT_SIZE_PX),
            (10_000.0, MAX_FONT_SIZE_PX),
            (1e30, MAX_FONT_SIZE_PX),
        ] {
            let style = TextClipStyle {
                font_size_px: size,
                ..TextClipStyle::default()
            };
            assert_eq!(
                style.font_id(),
                FontId::proportional(expected),
                "size {size}"
            );
            // Layout goes through the same sanitize.
            assert_eq!(
                style.layout(preview(), Vec2::new(10.0, 10.0)).font_id,
                FontId::proportional(expected),
                "layout size {size}"
            );
        }
    }

    #[test]
    fn color32_conversion_clamps_channels() {
        assert_eq!(
            color32_from_rgba([2.0, -1.0, 0.5, 1.0]),
            Color32::from_rgba_unmultiplied(255, 0, 128, 255)
        );
        assert_eq!(
            color32_from_rgba([f32::NAN, 0.0, 0.0, 1.0]),
            Color32::from_rgba_unmultiplied(0, 0, 0, 255)
        );
    }

    // -- outline (stroke) ----------------------------------------------------

    #[test]
    fn outline_width_sanitize_clamps_0_to_24_and_rejects_non_finite() {
        assert_eq!(MAX_OUTLINE_WIDTH_PX, 24.0);
        for (bad, expected) in [
            (f32::NAN, 0.0),
            (f32::INFINITY, 0.0),
            (f32::NEG_INFINITY, 0.0),
            (-1.0, 0.0),
            (-0.5, 0.0),
            (0.0, 0.0),
            (1.5, 1.5),
            (24.0, 24.0),
            (24.1, MAX_OUTLINE_WIDTH_PX),
            (100.0, MAX_OUTLINE_WIDTH_PX),
            (1e30, MAX_OUTLINE_WIDTH_PX),
        ] {
            assert_eq!(
                sanitize_outline_width_px(bad),
                expected,
                "sanitize({bad})"
            );
            let style = TextClipStyle {
                outline_width_px: bad,
                ..TextClipStyle::default()
            };
            assert_eq!(
                style.sanitized_outline_width_px(),
                expected,
                "style sanitize({bad})"
            );
        }
        // Outline color goes through the same channel clamp as `color`.
        let style = TextClipStyle {
            outline_color: [2.0, -1.0, 0.5, f32::NAN],
            ..TextClipStyle::default()
        };
        assert_eq!(
            style.outline_color32(),
            Color32::from_rgba_unmultiplied(255, 0, 128, 0)
        );
    }

    #[test]
    fn outline_offsets_empty_for_zero_negative_and_non_finite() {
        // Zero (off) -> no passes: default-style rendering is unchanged.
        assert!(outline_offsets(0.0).is_empty());
        assert!(outline_offsets(-1.0).is_empty());
        assert!(outline_offsets(-24.0).is_empty());
        assert!(outline_offsets(f32::NAN).is_empty());
        assert!(outline_offsets(f32::INFINITY).is_empty());
        assert!(outline_offsets(f32::NEG_INFINITY).is_empty());
        assert!(outline_offsets(TextClipStyle::default().outline_width_px).is_empty());
    }

    #[test]
    fn outline_offsets_eight_passes_at_width_magnitude() {
        assert_eq!(OUTLINE_OFFSETS.len(), 8);
        let offsets = outline_offsets(4.0);
        assert_eq!(offsets.len(), 8, "4 cardinal + 4 diagonal");
        // Cardinal-first, exact.
        assert_eq!(offsets[0], Vec2::new(4.0, 0.0));
        assert_eq!(offsets[1], Vec2::new(-4.0, 0.0));
        assert_eq!(offsets[2], Vec2::new(0.0, 4.0));
        assert_eq!(offsets[3], Vec2::new(0.0, -4.0));
        // Diagonals: per-axis w * 0.7071, so magnitude is also w.
        let d = 4.0 * std::f32::consts::FRAC_1_SQRT_2;
        assert!((offsets[4].x - d).abs() < 1e-6 && (offsets[4].y - d).abs() < 1e-6);
        assert!((offsets[5].x - d).abs() < 1e-6 && (offsets[5].y + d).abs() < 1e-6);
        assert!((offsets[6].x + d).abs() < 1e-6 && (offsets[6].y - d).abs() < 1e-6);
        assert!((offsets[7].x + d).abs() < 1e-6 && (offsets[7].y + d).abs() < 1e-6);
        for o in &offsets {
            let mag = (o.x * o.x + o.y * o.y).sqrt();
            assert!((mag - 4.0).abs() < 1e-5, "offset {o:?} magnitude {mag}");
        }
        // Oversized widths clamp to 24 before scaling.
        let clamped = outline_offsets(100.0);
        assert_eq!(clamped.len(), 8);
        assert_eq!(clamped[0], Vec2::new(MAX_OUTLINE_WIDTH_PX, 0.0));
        for o in &clamped {
            let mag = (o.x * o.x + o.y * o.y).sqrt();
            assert!((mag - MAX_OUTLINE_WIDTH_PX).abs() < 1e-4, "clamped {o:?} {mag}");
        }
        // Any positive width (even < 2) still yields the bounded 8 passes.
        assert_eq!(outline_offsets(0.5).len(), 8);
        assert_eq!(outline_offsets(1.0).len(), 8);
    }

    #[test]
    fn outline_does_not_change_layout() {
        // TextLayout is unchanged by the outline: same rects with and
        // without a (max-width) outline; overflow is painter-clipped.
        let plain = TextClipStyle::default().layout(preview(), Vec2::new(200.0, 50.0));
        let outlined = TextClipStyle {
            outline_width_px: MAX_OUTLINE_WIDTH_PX,
            outline_color: [1.0, 0.0, 0.0, 1.0],
            ..TextClipStyle::default()
        }
        .layout(preview(), Vec2::new(200.0, 50.0));
        assert_eq!(outlined, plain);
    }

    // -- pure layout ---------------------------------------------------------

    #[test]
    fn layout_center_is_centered_in_preview() {
        let style = TextClipStyle::default();
        let layout = style.layout(preview(), Vec2::new(200.0, 50.0));
        assert_eq!(layout.font_id, FontId::proportional(48.0));
        assert_eq!(layout.text_rect.center(), preview().center());
        assert_eq!(layout.text_rect.left(), 300.0);
        assert_eq!(layout.text_rect.top(), 200.0);
        assert_eq!(layout.anchor_pos, preview().center());
        assert_eq!(layout.anchor, Align2::CENTER_CENTER);
    }

    #[test]
    fn layout_left_and_right_use_padding_inset() {
        let size = Vec2::new(200.0, 50.0);
        let left = TextClipStyle {
            align: TextAlign::Left,
            ..TextClipStyle::default()
        }
        .layout(preview(), size);
        assert_eq!(left.text_rect.left(), PREVIEW_PADDING_PX);
        assert_eq!(left.anchor_pos.x, PREVIEW_PADDING_PX);
        assert_eq!(left.text_rect.center().y, preview().center().y);

        let right = TextClipStyle {
            align: TextAlign::Right,
            ..TextClipStyle::default()
        }
        .layout(preview(), size);
        assert_eq!(right.text_rect.right(), 800.0 - PREVIEW_PADDING_PX);
        assert_eq!(right.anchor_pos.x, 800.0 - PREVIEW_PADDING_PX);
    }

    #[test]
    fn layout_oversized_text_is_clamped_into_padded_preview() {
        let style = TextClipStyle::default();
        // Wider than the preview: spans exactly the padded width.
        let wide = style.layout(preview(), Vec2::new(2000.0, 50.0));
        assert_eq!(wide.text_rect.left(), PREVIEW_PADDING_PX);
        assert_eq!(wide.text_rect.right(), 800.0 - PREVIEW_PADDING_PX);
        assert_eq!(wide.text_rect.width(), 800.0 - 2.0 * PREVIEW_PADDING_PX);
        assert!(wide.text_rect.left() >= preview().left());
        assert!(wide.text_rect.right() <= preview().right());

        // Taller than the preview: spans exactly the padded height.
        let tall = style.layout(preview(), Vec2::new(200.0, 2000.0));
        assert_eq!(tall.text_rect.top(), PREVIEW_PADDING_PX);
        assert_eq!(tall.text_rect.bottom(), 450.0 - PREVIEW_PADDING_PX);
        assert_eq!(tall.text_rect.height(), 450.0 - 2.0 * PREVIEW_PADDING_PX);
        assert!(tall.text_rect.top() >= preview().top());
        assert!(tall.text_rect.bottom() <= preview().bottom());

        // Oversized on both axes, every alignment: fully inside padded rect.
        for align in [TextAlign::Left, TextAlign::Center, TextAlign::Right] {
            let s = TextClipStyle {
                align,
                ..TextClipStyle::default()
            };
            let l = s.layout(preview(), Vec2::new(2000.0, 2000.0));
            assert!(l.text_rect.left() >= PREVIEW_PADDING_PX, "{align:?} left");
            assert!(l.text_rect.right() <= 800.0 - PREVIEW_PADDING_PX, "{align:?} right");
            assert!(l.text_rect.top() >= PREVIEW_PADDING_PX, "{align:?} top");
            assert!(l.text_rect.bottom() <= 450.0 - PREVIEW_PADDING_PX, "{align:?} bottom");
            assert!(preview().contains_rect(l.text_rect), "{align:?} inside");
            // Background box never paints outside the (unpadded) preview.
            assert!(preview().contains_rect(l.bg_rect), "{align:?} bg inside");
        }
    }

    #[test]
    fn layout_non_finite_preview_is_zero_and_does_not_panic() {
        let style = TextClipStyle::default();
        let bad_rects = [
            Rect::NAN,
            Rect::from_min_max(Pos2::new(f32::NAN, 0.0), Pos2::new(800.0, 450.0)),
            Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(f32::NAN, 450.0)),
            Rect::from_min_max(Pos2::new(0.0, f32::NAN), Pos2::new(800.0, 450.0)),
            Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(f32::INFINITY, 450.0)),
            Rect::from_min_max(Pos2::new(f32::NEG_INFINITY, 0.0), Pos2::new(800.0, 450.0)),
            Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(800.0, f32::INFINITY)),
        ];
        for bad in bad_rects {
            let layout = style.layout(bad, Vec2::new(200.0, 50.0));
            assert_eq!(layout.text_rect, Rect::ZERO, "rect {bad:?}");
            assert_eq!(layout.bg_rect, Rect::ZERO, "rect {bad:?}");
            assert_eq!(layout.anchor_pos, Pos2::ZERO, "rect {bad:?}");
            assert!(layout.text_rect.is_finite());
            assert!(layout.bg_rect.is_finite());
        }
        // Free-function form, with bad measured sizes too: no panic, finite.
        let layout = layout_text(&style, Rect::NAN, Vec2::new(f32::NAN, f32::NAN));
        assert_eq!(layout.text_rect, Rect::ZERO);
        let layout = style.layout(preview(), Vec2::new(f32::NAN, f32::INFINITY));
        assert!(layout.text_rect.is_finite());
        assert_eq!(layout.text_rect.width(), 0.0);
        assert_eq!(layout.text_rect.height(), DEFAULT_FONT_SIZE_PX);
    }

    #[test]
    fn layout_zero_negative_and_tiny_preview_rects_are_sane() {
        let style = TextClipStyle::default();
        let size = Vec2::new(200.0, 50.0);

        // Zero-area preview: zero-size layout at its center, no panic.
        let zero = Rect::from_min_max(Pos2::new(10.0, 10.0), Pos2::new(10.0, 10.0));
        let l = style.layout(zero, size);
        assert_eq!(l.text_rect.width(), 0.0);
        assert_eq!(l.text_rect.height(), 0.0);
        assert_eq!(l.text_rect.center(), Pos2::new(10.0, 10.0));
        assert!(l.text_rect.is_finite() && l.bg_rect.is_finite());

        // Inverted ("negative") preview: normalized, same as `preview()`.
        let inverted = Rect::from_min_max(Pos2::new(800.0, 450.0), Pos2::new(0.0, 0.0));
        let l = style.layout(inverted, size);
        assert_eq!(l.text_rect.center(), preview().center());
        assert_eq!(l.text_rect.left(), 300.0);
        assert!(preview().contains_rect(l.text_rect));

        // Smaller than twice the padding: rect collapses inside the preview.
        let tiny = Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(20.0, 10.0));
        let l = style.layout(tiny, size);
        assert!(l.text_rect.is_finite() && l.bg_rect.is_finite());
        assert!(tiny.contains_rect(l.text_rect), "{:?} in {tiny:?}", l.text_rect);
        assert_eq!(l.text_rect.width(), 0.0);
        assert_eq!(l.text_rect.height(), 0.0);

        // Zero width but real height: zero-width layout, still finite.
        let flat = Rect::from_min_max(Pos2::new(5.0, 0.0), Pos2::new(5.0, 450.0));
        let l = style.layout(flat, size);
        assert_eq!(l.text_rect.width(), 0.0);
        assert_eq!(l.text_rect.center().x, 5.0);
        assert!(l.text_rect.is_finite());
    }

    #[test]
    fn layout_bg_rect_expands_text_and_clips_to_preview() {
        let centered = TextClipStyle::default().layout(preview(), Vec2::new(200.0, 50.0));
        assert_eq!(
            centered.bg_rect,
            centered
                .text_rect
                .expand2(Vec2::new(BG_PADDING_X_PX, BG_PADDING_Y_PX))
                .intersect(preview())
        );
        assert!(centered.bg_rect.width() > centered.text_rect.width());

        // Left-aligned: bg starts at the text inset minus the bg padding
        // (16 - 8 = 8), still inside the preview.
        let left = TextClipStyle {
            align: TextAlign::Left,
            ..TextClipStyle::default()
        }
        .layout(preview(), Vec2::new(200.0, 50.0));
        assert_eq!(left.bg_rect.left(), PREVIEW_PADDING_PX - BG_PADDING_X_PX);
        assert!(left.bg_rect.left() >= preview().left());
    }

    #[test]
    fn layout_falls_back_to_font_size_for_bad_measured_height() {
        let layout = TextClipStyle::default().layout(preview(), Vec2::new(100.0, 0.0));
        assert_eq!(layout.text_rect.height(), DEFAULT_FONT_SIZE_PX);
    }

    // -- visibility ------------------------------------------------------------

    #[test]
    fn visibility_is_half_open() {
        let c = clip("a", 2.0, 3.0); // [2, 5)
        assert!(!c.is_visible_at(1.999));
        assert!(c.is_visible_at(2.0));
        assert!(c.is_visible_at(4.999));
        assert!(!c.is_visible_at(5.0));
        assert!(!c.is_visible_at(f64::NAN));
    }

    #[test]
    fn zero_or_bad_duration_is_never_visible() {
        // `new` sanitizes, so build raw to exercise the guard itself.
        let raw = TextClip {
            id: "x".into(),
            start_time: 0.0,
            duration: 0.0,
            style: TextClipStyle::default(),
            runs: Vec::new(),
        };
        assert!(!raw.is_visible_at(0.0));
    }

    #[test]
    fn raw_negative_start_is_clamped_in_visibility() {
        // Literal/serde-built clip bypassing `new`: [-2, -2+5) raw would be
        // visible on [0, 3); sanitized visibility is [0, 5).
        let raw = TextClip {
            id: "x".into(),
            start_time: -2.0,
            duration: 5.0,
            style: TextClipStyle::default(),
            runs: Vec::new(),
        };
        assert!(!raw.is_visible_at(-0.001));
        assert!(raw.is_visible_at(0.0));
        assert!(raw.is_visible_at(3.0), "past the raw end, inside the sanitized end");
        assert!(raw.is_visible_at(4.999));
        assert!(!raw.is_visible_at(5.0));

        // Non-finite start/duration on a raw clip is still never visible.
        for bad in [
            TextClip {
                start_time: f64::NAN,
                ..raw.clone()
            },
            TextClip {
                start_time: f64::INFINITY,
                ..raw.clone()
            },
            TextClip {
                duration: f64::NAN,
                ..raw.clone()
            },
        ] {
            assert!(!bad.is_visible_at(0.0));
        }
        // And via the filter.
        assert_eq!(visible_clips(std::slice::from_ref(&raw), 3.0).len(), 1);
        assert!(visible_clips(&[raw], 5.0).is_empty());
    }

    #[test]
    fn visible_clips_filters_and_preserves_order() {
        let clips = vec![clip("a", 0.0, 5.0), clip("b", 10.0, 5.0), clip("c", 3.0, 5.0)];
        let at_4: Vec<&str> = visible_clips(&clips, 4.0).iter().map(|c| c.id.as_str()).collect();
        assert_eq!(at_4, ["a", "c"]);
        assert!(visible_clips(&clips, 8.0).is_empty());
    }

    #[test]
    fn visible_text_clips_is_half_open_at_both_boundaries() {
        // T529: visible iff start <= playhead < start + duration.
        let clips = vec![clip("a", 2.0, 3.0), clip("b", 0.0, 10.0)]; // a: [2, 5)
        let ids = |t: f64| -> Vec<&str> {
            visible_text_clips(&clips, t).iter().map(|c| c.id.as_str()).collect()
        };
        assert_eq!(ids(1.999), ["b"], "just before a starts");
        assert_eq!(ids(2.0), ["a", "b"], "at a's start instant (inclusive)");
        assert_eq!(ids(4.999), ["a", "b"], "just before a ends");
        assert_eq!(ids(5.0), ["b"], "at a's end instant (exclusive)");
        assert!(visible_text_clips(&clips, f64::NAN).is_empty());
        assert!(visible_text_clips(&[], 0.0).is_empty());

        // A raw zero-duration clip is never visible via the filter either.
        let raw = vec![TextClip {
            id: "z".into(),
            start_time: 0.0,
            duration: 0.0,
            style: TextClipStyle::default(),
            runs: Vec::new(),
        }];
        assert!(visible_text_clips(&raw, 0.0).is_empty());
    }

    #[test]
    fn text_clips_visible_at_is_half_open_and_topmost_is_last_visible() {
        // a: [2, 5), b: [0, 10), c: [3, 6) — slice order is painter order.
        let clips = vec![
            clip("a", 2.0, 3.0),
            clip("b", 0.0, 10.0),
            clip("c", 3.0, 3.0),
        ];
        assert_eq!(text_clips_visible_at(&clips, 1.999), [1], "just before a starts");
        assert_eq!(text_clips_visible_at(&clips, 2.0), [0, 1], "at a's start (inclusive)");
        assert_eq!(text_clips_visible_at(&clips, 4.999), [0, 1, 2]);
        assert_eq!(text_clips_visible_at(&clips, 5.0), [1, 2], "a gone at its exact end");
        assert_eq!(text_clips_visible_at(&clips, 6.0), [1], "c gone at its exact end");
        assert_eq!(text_clips_visible_at(&clips, 9.999), [1]);
        assert!(text_clips_visible_at(&clips, 10.0).is_empty(), "b gone at its exact end");

        // Topmost = last visible in slice/painter order.
        assert_eq!(topmost_text_clip_at(&clips, 1.999), Some(1));
        assert_eq!(topmost_text_clip_at(&clips, 2.0), Some(1));
        assert_eq!(topmost_text_clip_at(&clips, 4.999), Some(2));
        assert_eq!(topmost_text_clip_at(&clips, 5.0), Some(2));
        assert_eq!(topmost_text_clip_at(&clips, 10.0), None);

        // The indices address exactly the clips `visible_clips` returns.
        let via_refs: Vec<&str> = visible_clips(&clips, 4.999)
            .iter()
            .map(|c| c.id.as_str())
            .collect();
        let via_indices: Vec<&str> = text_clips_visible_at(&clips, 4.999)
            .iter()
            .map(|&i| clips[i].id.as_str())
            .collect();
        assert_eq!(via_indices, via_refs);

        // Empty slice and non-finite times yield empty / None.
        let empty: &[TextClip] = &[];
        assert!(text_clips_visible_at(empty, 0.0).is_empty());
        assert_eq!(topmost_text_clip_at(empty, 0.0), None);
        for bad_time in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(text_clips_visible_at(&clips, bad_time).is_empty(), "{bad_time}");
            assert_eq!(topmost_text_clip_at(&clips, bad_time), None, "{bad_time}");
        }
    }

    #[test]
    fn text_clips_visible_at_uses_sanitized_span_for_raw_clips() {
        // Raw literal (pub fields bypass `new`): a negative finite start
        // clamps to 0, so the span is [0, 5), exactly as `is_visible_at`.
        let base = TextClip {
            id: "x".into(),
            start_time: -2.0,
            duration: 5.0,
            style: TextClipStyle::default(),
            runs: Vec::new(),
        };
        let raw = [base.clone()];
        assert!(text_clips_visible_at(&raw, -0.001).is_empty());
        assert_eq!(text_clips_visible_at(&raw, 0.0), [0]);
        assert_eq!(text_clips_visible_at(&raw, 3.0), [0]);
        assert_eq!(text_clips_visible_at(&raw, 4.999), [0]);
        assert!(text_clips_visible_at(&raw, 5.0).is_empty());
        assert_eq!(topmost_text_clip_at(&raw, 3.0), Some(0));

        // Non-finite stored start/duration and a zero duration are never
        // visible, mirroring `is_visible_at` (not merely sanitized to 0).
        for bad in [
            TextClip {
                start_time: f64::NAN,
                ..base.clone()
            },
            TextClip {
                start_time: f64::INFINITY,
                ..base.clone()
            },
            TextClip {
                duration: f64::NAN,
                ..base.clone()
            },
            TextClip {
                duration: 0.0,
                ..base.clone()
            },
        ] {
            let clips = [bad];
            assert!(text_clips_visible_at(&clips, 0.0).is_empty());
            assert_eq!(topmost_text_clip_at(&clips, 0.0), None);
        }
    }

    // -- at-point query (T2128) ---------------------------------------------------

    #[test]
    fn text_clip_at_point_center_hits_topmost_and_misses_outside_text() {
        // Two identical default clips ("New Title", 48px, centered):
        // both resting rects cover the canvas center, so painter
        // order (slice order) makes the last one topmost.
        let clips = vec![clip("a", 0.0, 5.0), clip("b", 0.0, 5.0)];
        assert_eq!(text_clip_at_point(&clips, 400.0, 225.0, 800.0, 450.0), Some(1));
        assert_eq!(text_clip_at_point(&clips, 10.0, 10.0, 800.0, 450.0), None);
        // Left of / above the centered text rect (well clear of its
        // heuristic-estimated edges), and outside the canvas.
        assert_eq!(text_clip_at_point(&clips, 20.0, 225.0, 800.0, 450.0), None);
        assert_eq!(text_clip_at_point(&clips, 400.0, 20.0, 800.0, 450.0), None);
        assert_eq!(text_clip_at_point(&clips, -1.0, 225.0, 800.0, 450.0), None);
        assert_eq!(text_clip_at_point(&clips, 900.0, 225.0, 800.0, 450.0), None);

        let empty: &[TextClip] = &[];
        assert_eq!(text_clip_at_point(empty, 400.0, 225.0, 800.0, 450.0), None);

        // Non-finite point/canvas and degenerate canvas never hit.
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(text_clip_at_point(&clips, bad, 225.0, 800.0, 450.0), None);
            assert_eq!(text_clip_at_point(&clips, 400.0, bad, 800.0, 450.0), None);
            assert_eq!(text_clip_at_point(&clips, 400.0, 225.0, bad, 450.0), None);
            assert_eq!(text_clip_at_point(&clips, 400.0, 225.0, 800.0, bad), None);
        }
        assert_eq!(text_clip_at_point(&clips, 400.0, 225.0, 0.0, 450.0), None);
        assert_eq!(text_clip_at_point(&clips, 400.0, 225.0, 800.0, -1.0), None);
    }

    #[test]
    fn text_clip_at_point_respects_align_and_skips_blank_text() {
        // Left-aligned short text hugs the padded left edge: a point
        // near that edge hits, the same point misses a centered clip.
        let mut left_style = TextClipStyle::default();
        left_style.text = "Hi".into();
        left_style.align = TextAlign::Left;
        let left = [TextClip::new("l", 0.0, 5.0, left_style)];
        assert_eq!(text_clip_at_point(&left, 20.0, 225.0, 800.0, 450.0), Some(0));
        assert_eq!(text_clip_at_point(&left, 780.0, 225.0, 800.0, 450.0), None);

        let mut right_style = TextClipStyle::default();
        right_style.text = "Hi".into();
        right_style.align = TextAlign::Right;
        let right = [TextClip::new("r", 0.0, 5.0, right_style)];
        assert_eq!(text_clip_at_point(&right, 780.0, 225.0, 800.0, 450.0), Some(0));
        assert_eq!(text_clip_at_point(&right, 20.0, 225.0, 800.0, 450.0), None);

        // Whitespace-only text is skipped like the painter skips it,
        // and a skipped later clip does not shadow an earlier hit.
        let mut blank_style = TextClipStyle::default();
        blank_style.text = "   ".into();
        let blank = TextClip::new("blank", 0.0, 5.0, blank_style);
        assert_eq!(
            text_clip_at_point(&[blank.clone()], 400.0, 225.0, 800.0, 450.0),
            None
        );
        let stacked = vec![clip("a", 0.0, 5.0), blank];
        assert_eq!(
            text_clip_at_point(&stacked, 400.0, 225.0, 800.0, 450.0),
            Some(0)
        );
    }

    // -- timing span / duration label (T1887) -----------------------------------

    #[test]
    fn text_clip_span_and_end_use_sanitized_stored_times() {
        let c = clip("a", 2.0, 3.0);
        assert_eq!(text_clip_span(&c), (2.0, 3.0));
        assert_eq!(text_clip_end_sec(&c), 5.0);

        // Raw clip (pub fields bypass `new`): a negative start clamps
        // to 0, as in visibility; the duration is kept verbatim.
        let raw = TextClip {
            id: "x".into(),
            start_time: -2.0,
            duration: 5.0,
            style: TextClipStyle::default(),
            runs: Vec::new(),
        };
        assert_eq!(text_clip_span(&raw), (0.0, 5.0));
        assert_eq!(text_clip_end_sec(&raw), 5.0);

        // Non-finite starts sanitize to 0; the duration still counts.
        for bad_start in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let raw = TextClip {
                start_time: bad_start,
                ..raw.clone()
            };
            assert_eq!(text_clip_span(&raw), (0.0, 5.0), "start {bad_start}");
            assert_eq!(text_clip_end_sec(&raw), 5.0, "start {bad_start}");
        }

        // Finite operands whose sum overflows clamp to `f64::MAX`
        // (documented on `text_clip_end_sec`), never back to 0.
        let huge = TextClip {
            start_time: 1e308,
            duration: 1e308,
            ..clip("huge", 0.0, 1.0)
        };
        assert_eq!(text_clip_span(&huge), (1e308, 1e308));
        assert_eq!(text_clip_end_sec(&huge), f64::MAX);
    }

    #[test]
    fn text_clip_span_and_label_degenerate_duration_is_zero() {
        // `clip()` goes through `TextClip::new`, which substitutes
        // `DEFAULT_DURATION_SEC` for a bad duration, so build raw
        // clips (as `zero_or_bad_duration_is_never_visible` does) to
        // exercise the helpers on the stored field itself: every
        // degenerate duration reports span 0, an end collapsed to
        // the sanitized start, and the label "0s".
        let base = clip("a", 2.0, 3.0);
        for bad in [0.0, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let raw = TextClip {
                duration: bad,
                ..base.clone()
            };
            assert_eq!(text_clip_span(&raw), (2.0, 0.0), "duration {bad}");
            assert_eq!(text_clip_end_sec(&raw), 2.0, "duration {bad}");
            assert_eq!(text_clip_duration_label(&raw), "0s", "duration {bad}");
        }
    }

    #[test]
    fn text_clip_duration_label_is_trimmed_seconds() {
        // Documented format (see `text_clip_duration_label`):
        // "{duration}s" via `Display` — no fixed decimals, no
        // rounding; whole seconds lose the decimal point.
        for (duration, expected) in [
            (30.0, "30s"),
            (2.5, "2.5s"),
            (5.0, "5s"),
            (1.25, "1.25s"),
            (0.5, "0.5s"),
            (0.1, "0.1s"),
        ] {
            let c = clip("a", 4.0, duration);
            assert_eq!(
                text_clip_duration_label(&c),
                expected,
                "duration {duration}"
            );
        }
        // The label depends only on the duration, never the start.
        assert_eq!(text_clip_duration_label(&clip("a", 100.0, 2.5)), "2.5s");
        assert_eq!(text_clip_duration_label(&clip("a", 0.0, 2.5)), "2.5s");
        assert_eq!(text_clip_duration_label(&clip("a", 0.0, 30.0)), "30s");
    }

    // -- lookup by id (T1935) -----------------------------------------------------

    #[test]
    fn text_clip_by_id_and_index_find_first_trimmed_match() {
        let clips = vec![
            clip("a", 0.0, 5.0),
            clip("b", 10.0, 5.0),
            clip("b", 20.0, 5.0), // duplicate id: first match wins
            clip("c", 30.0, 5.0),
        ];
        assert_eq!(text_clip_index_by_id(&clips, "a"), Some(0));
        assert_eq!(text_clip_by_id(&clips, "a"), Some(&clips[0]));
        // The query is trimmed before comparison.
        assert_eq!(text_clip_index_by_id(&clips, " b "), Some(1));
        assert_eq!(text_clip_by_id(&clips, "\tc\n"), Some(&clips[3]));
        assert_eq!(text_clip_index_by_id(&clips, "\tc\n"), Some(3));
        // Duplicates resolve to the first entry in slice order (the
        // 10s "b", not the 20s one), by reference and by value.
        let found = text_clip_by_id(&clips, "b").expect("b present");
        assert!(std::ptr::eq(found, &clips[1]), "first duplicate wins");
        assert_eq!(found.start_time, 10.0);
        assert_eq!(text_clip_index_by_id(&clips, "b"), Some(1));
    }

    #[test]
    fn text_clip_by_id_and_index_blank_and_missing_are_none() {
        // Blank-id clips are present to prove a blank query matches
        // nothing — not even them.
        let clips = vec![
            clip("", 0.0, 5.0),
            clip("   ", 5.0, 5.0),
            clip("a", 10.0, 5.0),
        ];
        for blank in ["", "   ", "\t\n"] {
            assert_eq!(text_clip_by_id(&clips, blank), None, "query {blank:?}");
            assert_eq!(
                text_clip_index_by_id(&clips, blank),
                None,
                "query {blank:?}"
            );
        }
        // A missing id, a case mismatch (comparison is exact after
        // trimming), and an empty slice are all `None`.
        assert_eq!(text_clip_by_id(&clips, "missing"), None);
        assert_eq!(text_clip_index_by_id(&clips, "missing"), None);
        assert_eq!(text_clip_by_id(&clips, "A"), None, "case-sensitive");
        assert_eq!(text_clip_index_by_id(&clips, "A"), None, "case-sensitive");
        assert_eq!(text_clip_by_id(&[], "a"), None);
        assert_eq!(text_clip_index_by_id(&[], "a"), None);
        // ...while a non-blank query still finds the real clip past
        // the blank-id entries.
        assert_eq!(text_clip_index_by_id(&clips, "a"), Some(2));
        assert_eq!(text_clip_by_id(&clips, " a "), Some(&clips[2]));
    }

    // -- first id / all ids (T2148) -------------------------------------------------

    #[test]
    fn first_text_clip_id_trims_first_clips_id() {
        let clips = vec![clip("  a  ", 0.0, 5.0), clip("b", 5.0, 5.0)];
        assert_eq!(first_text_clip_id(&clips), Some("a"));
        // Surrounding whitespace is trimmed; interior whitespace is kept.
        let clips = vec![clip("\t a b \n", 0.0, 5.0)];
        assert_eq!(first_text_clip_id(&clips), Some("a b"));
        // An empty slice has no first clip to examine.
        assert_eq!(first_text_clip_id(&[]), None);
    }

    #[test]
    fn first_text_clip_id_blank_first_is_none_without_scanning() {
        // Only the first clip is examined: a blank first id yields
        // `None` even though a later clip has a non-blank id (no scan).
        for blank in ["", "   ", "\t\n"] {
            let clips = vec![clip(blank, 0.0, 5.0), clip("later", 5.0, 5.0)];
            assert_eq!(
                first_text_clip_id(&clips),
                None,
                "first id {blank:?} is blank, later valid id must not be scanned"
            );
        }
        let clips = vec![clip("   ", 0.0, 5.0)];
        assert_eq!(first_text_clip_id(&clips), None);
    }

    #[test]
    fn text_clip_ids_collects_trimmed_nonblank_ids_in_order() {
        let clips = vec![
            clip("  a  ", 0.0, 5.0),
            clip("", 5.0, 5.0),
            clip("   ", 10.0, 5.0),
            clip("b", 15.0, 5.0),
            clip("\tc\n", 20.0, 5.0),
            clip("b", 25.0, 5.0),
        ];
        // Trimmed, blanks skipped, slice order kept, duplicate kept.
        assert_eq!(
            text_clip_ids(&clips),
            vec![
                "a".to_string(),
                "b".to_string(),
                "c".to_string(),
                "b".to_string()
            ]
        );
        // Interior whitespace is preserved, as in `first_text_clip_id`.
        let clips = vec![clip(" a b ", 0.0, 5.0)];
        assert_eq!(text_clip_ids(&clips), vec!["a b".to_string()]);
    }

    #[test]
    fn text_clip_ids_empty_and_all_blank_are_empty() {
        assert_eq!(text_clip_ids(&[]), Vec::<String>::new());
        let clips = vec![clip("", 0.0, 5.0), clip("  \t\n", 5.0, 5.0)];
        assert_eq!(text_clip_ids(&clips), Vec::<String>::new());
    }

    // -- placement / overlap logic ------------------------------------------------

    #[test]
    fn overlaps_half_open_boundaries() {
        assert!(overlaps(0.0, 5.0, 4.0, 5.0));
        assert!(overlaps(4.0, 5.0, 0.0, 5.0));
        assert!(!overlaps(0.0, 5.0, 5.0, 5.0), "touching endpoints do not overlap");
        assert!(!overlaps(5.0, 5.0, 0.0, 5.0));
        assert!(!overlaps(0.0, 0.0, 0.0, 5.0), "zero duration never overlaps");
        assert!(!overlaps(f64::NAN, 5.0, 0.0, 5.0));
    }

    #[test]
    fn create_at_playhead_defaults_when_free() {
        let c = create_text_clip_at_playhead("id-1", 2.5, &[]);
        assert_eq!(c.id, "id-1");
        assert_eq!(c.start_time, 2.5);
        assert_eq!(c.duration, DEFAULT_DURATION_SEC);
        assert_eq!(c.style.text, "New Title");
        assert_eq!(c.style, TextClipStyle::default());
    }

    #[test]
    fn create_at_playhead_sanitizes_bad_playhead() {
        assert_eq!(create_text_clip_at_playhead("i", -3.0, &[]).start_time, 0.0);
        assert_eq!(create_text_clip_at_playhead("i", f64::NAN, &[]).start_time, 0.0);
    }

    #[test]
    fn create_at_playhead_shifts_past_overlap() {
        let existing = vec![clip("a", 2.0, 1.0)]; // [2, 3)
        let c = create_text_clip_at_playhead("id-1", 2.5, &existing);
        assert_eq!(c.start_time, 3.0);
        assert_eq!(c.end_time(), 3.0 + DEFAULT_DURATION_SEC);
    }

    #[test]
    fn create_at_playhead_cascades_past_back_to_back_clips() {
        let existing = vec![clip("a", 0.0, 3.0), clip("b", 3.0, 3.0)]; // [0,3) [3,6)
        let c = create_text_clip_at_playhead("id-1", 0.0, &existing);
        assert_eq!(c.start_time, 6.0);
    }

    #[test]
    fn create_at_playhead_touching_end_is_not_an_overlap() {
        let existing = vec![clip("a", 0.0, 2.0)]; // [0, 2)
        let c = create_text_clip_at_playhead("id-1", 2.0, &existing);
        assert_eq!(c.start_time, 2.0);
    }

    fn custom_style() -> TextClipStyle {
        TextClipStyle {
            text: "Lower third".to_string(),
            font_size_px: 32.0,
            font_family: "Inter".to_string(),
            color: [1.0, 0.8, 0.0, 1.0],
            align: TextAlign::Left,
            bg: Some([0.0, 0.0, 0.0, 0.5]),
            outline_width_px: 2.5,
            outline_color: [0.0, 0.0, 0.0, 1.0],
            animation: TextAnimation::FadeInOut,
            animation_edge_sec: 0.75,
        }
    }

    #[test]
    fn make_text_clip_at_carries_given_style_at_playhead() {
        let style = custom_style();
        let state: TextClipState = make_text_clip_at(2.5, style.clone());
        assert_eq!(state.start_time, 2.5);
        assert_eq!(state.end_time(), 2.5 + DEFAULT_DURATION_SEC);
        assert_eq!(state.duration, DEFAULT_DURATION_SEC);
        assert_eq!(state.style, style);
        assert_eq!(state.id, "text-1", "documented placeholder id");
        assert!(state.is_visible_at(2.5));
    }

    #[test]
    fn make_text_clip_at_sanitizes_bad_playhead() {
        assert_eq!(make_text_clip_at(-3.0, TextClipStyle::default()).start_time, 0.0);
        assert_eq!(make_text_clip_at(f64::NAN, TextClipStyle::default()).start_time, 0.0);
        assert_eq!(
            make_text_clip_at(f64::INFINITY, TextClipStyle::default()).start_time,
            0.0
        );
    }

    #[test]
    fn create_with_style_preserves_style_and_shifts_past_overlap() {
        let existing = vec![clip("a", 2.0, 1.0)]; // [2, 3)
        let style = custom_style();
        let c = create_text_clip_at_playhead_with_style("id-9", 2.5, style.clone(), &existing);
        assert_eq!(c.id, "id-9");
        assert_eq!(c.start_time, 3.0);
        assert_eq!(c.style, style);
    }

    #[test]
    fn find_free_start_skips_only_overlapping_clips() {
        let existing = vec![clip("past", 0.0, 1.0), clip("future", 20.0, 5.0)];
        assert_eq!(find_free_start(5.0, DEFAULT_DURATION_SEC, &existing), 5.0);
    }

    #[test]
    fn find_free_start_infinite_end_jumps_to_max_not_overlapping_start() {
        // Finite start+duration whose end overflows to +Inf.
        let existing = vec![TextClip {
            id: "huge".into(),
            start_time: 1e308,
            duration: 1e308,
            style: TextClipStyle::default(),
            runs: Vec::new(),
        }];
        assert!(!existing[0].end_time().is_finite());
        assert_eq!(
            find_free_start(1.5e308, DEFAULT_DURATION_SEC, &existing),
            f64::MAX,
            "non-finite overlapping end is treated as f64::MAX, not filtered away"
        );
    }

    // -- add workflow ---------------------------------------------------------

    #[test]
    fn add_text_clip_at_playhead_pushes_and_returns_clip() {
        let mut clips = Vec::new();
        let first = add_text_clip_at_playhead(&mut clips, 1.0);
        assert_eq!(clips.len(), 1);
        assert_eq!(first.start_time, 1.0);
        assert_eq!(first.style.text, "New Title");
        assert!(first.id.starts_with("text-"));

        // Second add at the same playhead shifts past the first (5s default).
        let second = add_text_clip_at_playhead(&mut clips, 1.0);
        assert_eq!(clips.len(), 2);
        assert_eq!(second.start_time, 1.0 + DEFAULT_DURATION_SEC);
        assert_ne!(first.id, second.id);
        assert_eq!(clips[1], second);
    }

    #[test]
    fn next_text_clip_id_avoids_collisions() {
        assert_eq!(next_text_clip_id(&[]), "text-1");
        let clips = vec![clip("text-1", 0.0, 1.0), clip("text-2", 5.0, 1.0)];
        assert_eq!(next_text_clip_id(&clips), "text-3");
        // Smallest unused suffix, not one-past-the-count.
        let gappy = vec![clip("text-2", 0.0, 1.0)];
        assert_eq!(next_text_clip_id(&gappy), "text-1");
        let gappy2 = vec![clip("text-1", 0.0, 1.0), clip("text-3", 0.0, 1.0)];
        assert_eq!(next_text_clip_id(&gappy2), "text-2");
    }

    #[test]
    fn overlay_rect_for_prefers_fitted_picture_rect_else_pane_rect() {
        let pane = preview();
        let fitted = Rect::from_min_max(Pos2::new(100.0, 20.0), Pos2::new(700.0, 430.0));
        assert_eq!(overlay_rect_for(pane, Some(fitted)), fitted);
        assert_eq!(overlay_rect_for(pane, None), pane);
        // Non-finite or degenerate fitted rects fall back to the pane.
        assert_eq!(overlay_rect_for(pane, Some(Rect::NAN)), pane);
        assert_eq!(overlay_rect_for(pane, Some(Rect::ZERO)), pane);
        let inverted = Rect::from_min_max(Pos2::new(700.0, 430.0), Pos2::new(100.0, 20.0));
        assert_eq!(overlay_rect_for(pane, Some(inverted)), pane);
    }

    #[test]
    fn clip_and_style_serde_round_trip() {
        let style = TextClipStyle {
            bg: Some([0.0, 0.0, 0.0, 0.5]),
            outline_width_px: 3.5,
            outline_color: [1.0, 0.0, 0.0, 0.75],
            animation: TextAnimation::FadeInOut,
            animation_edge_sec: 2.5,
            ..Default::default()
        };
        let c = TextClip::new("t1", 1.5, 4.0, style);
        let json = serde_json::to_string(&c).expect("serialize");
        assert!(json.contains("\"animation\":\"fade_in_out\""), "{json}");
        assert!(json.contains("\"animation_edge_sec\":2.5"), "{json}");
        let back: TextClip = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back, c);
        // `bg: None` is skipped on serialize and defaults back to None.
        let plain = TextClip::new("t2", 0.0, 5.0, TextClipStyle::default());
        let json = serde_json::to_string(&plain).expect("serialize plain");
        assert!(!json.contains("\"bg\""), "bg skipped: {json}");
        let back: TextClip = serde_json::from_str(&json).expect("deserialize plain");
        assert_eq!(back, plain);
    }

    #[test]
    fn serde_defaults_fill_missing_fields() {
        // Style: only `text` present — the rest take `Default` values.
        let style: TextClipStyle =
            serde_json::from_str(r#"{"text":"Hi"}"#).expect("partial style");
        assert_eq!(style.text, "Hi");
        assert_eq!(style.font_size_px, DEFAULT_FONT_SIZE_PX);
        assert_eq!(style.font_family, DEFAULT_FONT_FAMILY);
        assert_eq!(style.color, [1.0, 1.0, 1.0, 1.0]);
        assert_eq!(style.align, TextAlign::Center);
        assert_eq!(style.bg, None);
        assert_eq!(style.outline_width_px, DEFAULT_OUTLINE_WIDTH_PX);
        assert_eq!(style.outline_color, DEFAULT_OUTLINE_COLOR);
        assert_eq!(style.animation, TextAnimation::None);
        assert_eq!(style.animation_edge_sec, DEFAULT_ANIMATION_EDGE_SEC);

        // Legacy JSON (written before the outline fields existed): every
        // pre-outline field present, no outline keys -> outline off/black.
        let legacy: TextClipStyle = serde_json::from_str(
            r#"{"text":"Old","font_size_px":32.0,"color":[1.0,0.0,0.0,1.0],"align":"left","bg":[0.0,0.0,0.0,0.5]}"#,
        )
        .expect("legacy style without outline fields");
        assert_eq!(legacy.text, "Old");
        assert_eq!(legacy.bg, Some([0.0, 0.0, 0.0, 0.5]));
        assert_eq!(legacy.outline_width_px, 0.0);
        assert_eq!(legacy.outline_color, [0.0, 0.0, 0.0, 1.0]);
        // Legacy JSON also predates the animation fields (T995): loads
        // unanimated with the default 1.0s edge.
        assert_eq!(legacy.animation, TextAnimation::None);
        assert_eq!(legacy.animation_edge_sec, 1.0);
        assert!(outline_offsets(legacy.outline_width_px).is_empty());
        // Legacy JSON also predates `font_family` (T2360): loads with
        // the model default family.
        assert_eq!(legacy.font_family, DEFAULT_FONT_FAMILY);

        // New JSON carrying outline fields round-trips them verbatim
        // (sanitizing happens at paint time, not on load).
        let outlined: TextClipStyle = serde_json::from_str(
            r#"{"text":"Hi","outline_width_px":3.5,"outline_color":[1.0,0.0,0.0,0.5]}"#,
        )
        .expect("style with outline fields");
        assert_eq!(outlined.outline_width_px, 3.5);
        assert_eq!(outlined.outline_color, [1.0, 0.0, 0.0, 0.5]);

        // JSON carrying the animation fields round-trips them verbatim
        // (sanitizing happens at paint time, not on load), snake_case
        // variant names included.
        let animated: TextClipStyle = serde_json::from_str(
            r#"{"text":"Hi","animation":"fade_in_out","animation_edge_sec":2.5}"#,
        )
        .expect("style with animation fields");
        assert_eq!(animated.animation, TextAnimation::FadeInOut);
        assert_eq!(animated.animation_edge_sec, 2.5);
        assert_eq!(animated.sanitized_animation_edge_sec(), 2.5);

        // JSON carrying `font_family` round-trips it verbatim on load
        // (sanitizing happens at conversion/paint time, not on load).
        let familial: TextClipStyle =
            serde_json::from_str(r#"{"text":"Hi","font_family":"Lora"}"#)
                .expect("style with font_family");
        assert_eq!(familial.font_family, "Lora");
        assert_eq!(familial.sanitized_font_family(), "Lora");
        let blank_family: TextClipStyle =
            serde_json::from_str(r#"{"text":"Hi","font_family":"  "}"#)
                .expect("style with blank font_family");
        assert_eq!(blank_family.font_family, "  ", "stored verbatim on load");
        assert_eq!(blank_family.sanitized_font_family(), DEFAULT_FONT_FAMILY);
        // An over-cap stored edge is kept verbatim on load, then clamped
        // to the 10s cap by the style sanitize path.
        let over_cap: TextClipStyle = serde_json::from_str(
            r#"{"animation":"slide_up_in","animation_edge_sec":999.0}"#,
        )
        .expect("style with over-cap edge");
        assert_eq!(over_cap.animation, TextAnimation::SlideUpIn);
        assert_eq!(over_cap.animation_edge_sec, 999.0);
        assert_eq!(over_cap.sanitized_animation_edge_sec(), MAX_ANIMATION_EDGE_SEC);

        // Style: empty object is the full default.
        let style: TextClipStyle = serde_json::from_str("{}").expect("empty style");
        assert_eq!(style, TextClipStyle::default());

        // Clip: missing fields default (duration 5s, default style).
        let clip: TextClip = serde_json::from_str(r#"{"id":"x"}"#).expect("partial clip");
        assert_eq!(clip.id, "x");
        assert_eq!(clip.start_time, 0.0);
        assert_eq!(clip.duration, DEFAULT_DURATION_SEC);
        assert_eq!(clip.style, TextClipStyle::default());

        let clip: TextClip = serde_json::from_str("{}").expect("empty clip");
        assert_eq!(clip.id, "");
        assert_eq!(clip.start_time, 0.0);
        assert_eq!(clip.duration, DEFAULT_DURATION_SEC);
        assert_eq!(clip.style, TextClipStyle::default());

        // A clip with an explicit nested style keeps the given fields and
        // defaults the rest.
        let clip: TextClip = serde_json::from_str(
            r#"{"id":"y","start_time":2.0,"duration":3.0,"style":{"text":"Yo","align":"left"}}"#,
        )
        .expect("clip with partial style");
        assert_eq!(clip.style.text, "Yo");
        assert_eq!(clip.style.align, TextAlign::Left);
        assert_eq!(clip.style.font_size_px, DEFAULT_FONT_SIZE_PX);
        assert_eq!(clip.style.outline_width_px, 0.0);
        assert_eq!(clip.style.outline_color, [0.0, 0.0, 0.0, 1.0]);
        assert_eq!(clip.style.animation, TextAnimation::None);
        assert_eq!(clip.style.animation_edge_sec, DEFAULT_ANIMATION_EDGE_SEC);
    }

    // -- entrance/exit animation (T881) -------------------------------------

    #[test]
    fn animation_opacity_fade_in_and_slide_up_curves() {
        // Clip [2, 7), edge 1s. All expectations are exact binary fractions.
        let c = clip("a", 2.0, 5.0);
        for animation in [TextAnimation::FadeIn, TextAnimation::SlideUpIn] {
            for (time, expected) in [
                (1.9, 0.0),  // before start
                (2.0, 0.0),  // at start
                (2.5, 0.5),  // mid-edge
                (2.75, 0.75),
                (3.0, 1.0),  // edge complete
                (4.0, 1.0),
                (6.999, 1.0), // still visible, no exit fade
                (7.0, 1.0),  // at end: curve stays 1 (renderer stops painting)
                (8.0, 1.0),  // after end
            ] {
                assert_eq!(
                    opacity_at(&c, animation, time, 1.0),
                    expected,
                    "{animation:?} at {time}"
                );
            }
        }
    }

    #[test]
    fn animation_opacity_fade_out_curve() {
        let c = clip("a", 2.0, 5.0); // [2, 7), edge 1s
        for (time, expected) in [
            (1.0, 1.0),  // before start: far from the exit edge
            (2.0, 1.0),  // at start
            (5.0, 1.0),
            (6.0, 1.0),  // exactly one edge before the end
            (6.5, 0.5),  // mid-exit-edge
            (6.75, 0.25),
            (7.0, 0.0),  // at end
            (8.0, 0.0),  // after end
        ] {
            assert_eq!(
                opacity_at(&c, TextAnimation::FadeOut, time, 1.0),
                expected,
                "FadeOut at {time}"
            );
        }
    }

    #[test]
    fn animation_opacity_fade_in_out_is_min_of_both_edges() {
        let c = clip("a", 2.0, 5.0); // [2, 7), edge 1s
        for (time, expected) in [
            (1.0, 0.0), // before start: fade-in component is 0
            (2.0, 0.0),
            (2.5, 0.5), // entrance edge
            (4.5, 1.0), // plateau
            (6.5, 0.5), // exit edge
            (7.0, 0.0),
            (8.0, 0.0),
        ] {
            assert_eq!(
                opacity_at(&c, TextAnimation::FadeInOut, time, 1.0),
                expected,
                "FadeInOut at {time}"
            );
        }
        // `None` is opaque at every time, before/during/after visibility.
        for time in [0.0, 1.9, 2.0, 4.5, 6.999, 7.0, 100.0] {
            assert_eq!(opacity_at(&c, TextAnimation::None, time, 1.0), 1.0);
        }
    }

    #[test]
    fn animation_edge_sanitizes_to_one_second_unless_finite_positive() {
        assert_eq!(DEFAULT_ANIMATION_EDGE_SEC, 1.0);
        let c = clip("a", 2.0, 5.0);
        for bad_edge in [0.0, -2.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                opacity_at(&c, TextAnimation::FadeIn, 2.5, bad_edge),
                0.5,
                "FadeIn half-edge, edge {bad_edge}"
            );
            assert_eq!(opacity_at(&c, TextAnimation::FadeIn, 3.0, bad_edge), 1.0);
            assert_eq!(
                opacity_at(&c, TextAnimation::FadeOut, 6.5, bad_edge),
                0.5,
                "FadeOut half-edge, edge {bad_edge}"
            );
            assert_eq!(
                opacity_at(&c, TextAnimation::FadeInOut, 2.5, bad_edge),
                0.5
            );
            // Slide progress uses the same sanitized edge.
            assert_eq!(
                slide_offset_y(TextAnimation::SlideUpIn, 0.5, bad_edge, 40.0),
                10.0,
                "slide half-edge, edge {bad_edge}"
            );
        }
        // A valid edge is honored (2s here).
        assert_eq!(opacity_at(&c, TextAnimation::FadeIn, 2.5, 2.0), 0.25);
        assert_eq!(opacity_at(&c, TextAnimation::FadeIn, 3.0, 2.0), 0.5);
        assert_eq!(opacity_at(&c, TextAnimation::FadeOut, 6.0, 2.0), 0.5);
        assert_eq!(
            slide_offset_y(TextAnimation::SlideUpIn, 0.5, 2.0, 40.0),
            15.0,
            "(1 - 0.25) * 40 * 0.5"
        );
    }

    #[test]
    fn animation_opacity_non_finite_inputs_are_zero_for_animated_variants() {
        let c = clip("a", 2.0, 5.0);
        for animation in [
            TextAnimation::FadeIn,
            TextAnimation::FadeOut,
            TextAnimation::FadeInOut,
            TextAnimation::SlideUpIn,
        ] {
            assert_eq!(opacity_at(&c, animation, f64::NAN, 1.0), 0.0, "{animation:?}");
        }
        assert_eq!(opacity_at(&c, TextAnimation::None, f64::NAN, 1.0), 1.0);

        // Raw clip with a non-finite start / duration (never visible).
        let bad_start = TextClip {
            start_time: f64::NAN,
            ..c.clone()
        };
        assert_eq!(opacity_at(&bad_start, TextAnimation::FadeIn, 0.0, 1.0), 0.0);
        assert_eq!(opacity_at(&bad_start, TextAnimation::None, 0.0, 1.0), 1.0);
        let bad_duration = TextClip {
            id: "bad-duration".to_string(),
            start_time: 0.0,
            duration: f64::NAN,
            style: TextClipStyle::default(),
            runs: Vec::new(),
        };
        assert_eq!(
            opacity_at(&bad_duration, TextAnimation::FadeOut, 0.0, 1.0),
            0.0
        );
        assert_eq!(
            opacity_at(&bad_duration, TextAnimation::FadeInOut, 0.5, 0.25),
            0.0
        );
    }

    #[test]
    fn slide_offset_y_slides_up_over_the_edge_and_is_zero_otherwise() {
        assert_eq!(SLIDE_UP_OFFSET_FRACTION, 0.5);
        // Height 40 => starts 20px below resting position, easing to 0.
        for (t, expected) in [
            (-1.0, 20.0), // before start: full offset
            (0.0, 20.0),  // at start
            (0.5, 10.0),  // half-edge (edge 1s)
            (0.75, 5.0),
            (1.0, 0.0), // edge complete
            (5.0, 0.0),
        ] {
            assert_eq!(
                slide_offset_y(TextAnimation::SlideUpIn, t, 1.0, 40.0),
                expected,
                "SlideUpIn t={t}"
            );
        }
        assert_eq!(slide_offset_y(TextAnimation::SlideUpIn, 0.0, 1.0, 48.0), 24.0);
        // Every other animation never offsets, at any local time.
        for animation in [
            TextAnimation::None,
            TextAnimation::FadeIn,
            TextAnimation::FadeOut,
            TextAnimation::FadeInOut,
        ] {
            for t in [0.0, 0.5, 1.0] {
                assert_eq!(slide_offset_y(animation, t, 1.0, 40.0), 0.0, "{animation:?}");
            }
        }
        // Bad heights sanitize to no offset.
        for bad_height in [0.0, -10.0, f32::NAN, f32::INFINITY] {
            assert_eq!(
                slide_offset_y(TextAnimation::SlideUpIn, 0.0, 1.0, bad_height),
                0.0,
                "height {bad_height}"
            );
        }
    }

    #[test]
    fn animation_none_is_the_identity_the_old_render_path_relies_on() {
        // Spot equivalence for `render_preview_overlay` on a default
        // (`None`) clip: T995 changed that entry point from delegating
        // with a uniform `None` to delegating styled/per-clip, but this
        // clip's style animation *is* `None`, so within visibility its
        // opacity is still always 1, its slide offset always 0, and
        // scaling any layer color by that opacity returns the color
        // unchanged. (Helper assertion, not a pixel test.)
        let c = clip("a", 2.0, 5.0); // [2, 7)
        let colors = [
            c.style.color32(),
            color32_from_rgba([0.0, 0.0, 0.0, 0.5]), // bg-style semi-transparent
            SHADOW_COLOR,
            c.style.outline_color32(),
        ];
        for time in [2.0, 2.5, 3.0, 4.5, 6.999] {
            assert!(c.is_visible_at(time), "visible at {time}");
            let opacity = opacity_at(&c, TextAnimation::None, time, 1.0);
            assert_eq!(opacity, 1.0);
            assert_eq!(
                slide_offset_y(
                    TextAnimation::None,
                    local_elapsed_sec(&c, time),
                    1.0,
                    48.0,
                ),
                0.0
            );
            for color in colors {
                assert_eq!(with_opacity(color, opacity), color, "color at {time}");
            }
        }
    }

    #[test]
    fn with_opacity_scales_alpha_preserving_unmultiplied_rgb() {
        // Opaque white at half opacity; semi-transparent red at half again.
        assert_eq!(
            with_opacity(Color32::WHITE, 0.5),
            Color32::from_rgba_unmultiplied(255, 255, 255, 128)
        );
        let semi_red = color32_from_rgba([1.0, 0.0, 0.0, 0.5]);
        assert_eq!(semi_red, Color32::from_rgba_unmultiplied(255, 0, 0, 128));
        assert_eq!(
            with_opacity(semi_red, 0.5),
            Color32::from_rgba_unmultiplied(255, 0, 0, 64)
        );
        assert_eq!(
            with_opacity(SHADOW_COLOR, 0.5),
            Color32::from_rgba_unmultiplied(0, 0, 0, 80)
        );
        // Identity at/above 1 (and for a non-finite opacity); transparent at 0.
        assert_eq!(with_opacity(semi_red, 1.0), semi_red);
        assert_eq!(with_opacity(semi_red, 1.25), semi_red);
        assert_eq!(with_opacity(semi_red, f32::NAN), semi_red);
        assert_eq!(with_opacity(Color32::WHITE, 0.0), Color32::TRANSPARENT);
    }

    #[test]
    fn text_animation_default_and_serde_round_trip() {
        assert_eq!(TextAnimation::default(), TextAnimation::None);
        for (animation, json) in [
            (TextAnimation::None, "\"none\""),
            (TextAnimation::FadeIn, "\"fade_in\""),
            (TextAnimation::FadeOut, "\"fade_out\""),
            (TextAnimation::FadeInOut, "\"fade_in_out\""),
            (TextAnimation::SlideUpIn, "\"slide_up_in\""),
        ] {
            assert_eq!(serde_json::to_string(&animation).expect("serialize"), json);
            let back: TextAnimation =
                serde_json::from_str(json).expect("deserialize animation");
            assert_eq!(back, animation);
        }
    }

    // -- per-clip style animation (T995) -------------------------------------

    #[test]
    fn style_animation_edge_sanitize_caps_at_10s_and_falls_back_to_1s() {
        assert_eq!(MAX_ANIMATION_EDGE_SEC, 10.0);
        for (bad, expected) in [
            (0.0, 1.0),
            (-2.0, 1.0),
            (f64::NAN, 1.0),
            (f64::INFINITY, 1.0),
            (f64::NEG_INFINITY, 1.0),
            (0.25, 0.25),
            (1.0, 1.0),
            (2.5, 2.5),
            (10.0, 10.0),
            (10.5, MAX_ANIMATION_EDGE_SEC),
            (100.0, MAX_ANIMATION_EDGE_SEC),
            (1e30, MAX_ANIMATION_EDGE_SEC),
        ] {
            assert_eq!(
                sanitize_animation_edge_sec(bad),
                expected,
                "sanitize_animation_edge_sec({bad})"
            );
            let style = TextClipStyle {
                animation: TextAnimation::FadeIn,
                animation_edge_sec: bad,
                ..TextClipStyle::default()
            };
            assert_eq!(
                style.sanitized_animation_edge_sec(),
                expected,
                "style sanitized edge for {bad}"
            );
        }
        // Contrast: the explicit T881 helper parameter stays uncapped
        // (the 10s cap is a style-field rule only). Edge 20s at t=1s into
        // the clip ([2, 7) at time 3.0) is a twentieth opaque.
        let c = clip("a", 2.0, 5.0);
        assert_eq!(
            opacity_at(&c, TextAnimation::FadeIn, 3.0, 20.0),
            (1.0_f64 / 20.0) as f32
        );
        // Through the style path the same stored 100s edge caps to 10s:
        // half of the capped edge into a long clip is half opaque.
        let long = TextClip::new(
            "long",
            0.0,
            30.0,
            TextClipStyle {
                animation: TextAnimation::FadeIn,
                animation_edge_sec: 100.0,
                ..TextClipStyle::default()
            },
        );
        let (animation, edge) = effective_animation(&long, None);
        assert_eq!((animation, edge), (TextAnimation::FadeIn, 10.0));
        assert_eq!(opacity_at(&long, animation, 5.0, edge), 0.5);
    }

    #[test]
    fn per_clip_animation_differs_from_none_clip_in_same_render() {
        // Helper-level core of the styled render: two clips visible at
        // the same time in one call resolve to different opacities —
        // the FadeIn clip is mid-fade at t=0.5s, the None clip is opaque.
        let faded = TextClip::new(
            "faded",
            0.0,
            5.0,
            TextClipStyle {
                text: "Fade".to_string(),
                animation: TextAnimation::FadeIn,
                animation_edge_sec: 1.0,
                ..TextClipStyle::default()
            },
        );
        let plain = clip("plain", 0.0, 5.0); // default style: animation None
        let clips = vec![faded.clone(), plain.clone()];
        assert_eq!(visible_clips(&clips, 0.5).len(), 2, "both visible at 0.5s");

        // Via the style fields directly (what the styled renderer reads).
        let styled_opacity = |c: &TextClip| {
            opacity_at(
                c,
                c.style.animation,
                0.5,
                c.style.sanitized_animation_edge_sec(),
            )
        };
        assert_eq!(styled_opacity(&faded), 0.5, "mid-fade at half the 1s edge");
        assert_eq!(styled_opacity(&plain), 1.0, "None clip stays opaque");
        assert_ne!(styled_opacity(&faded), styled_opacity(&plain));

        // Via the renderer's own resolution (`effective_animation`):
        // styled mode (no uniform fallback) agrees, clip by clip.
        let resolved: Vec<f32> = clips
            .iter()
            .map(|c| {
                let (animation, edge) = effective_animation(c, None);
                opacity_at(c, animation, 0.5, edge)
            })
            .collect();
        assert_eq!(resolved, [0.5, 1.0]);

        // Uniform fallback (`_with_animation`) applies ONLY to the None
        // clip: plain picks up FadeIn/2s (0.25 at 0.5s)…
        let (animation, edge) = effective_animation(&plain, Some((TextAnimation::FadeIn, 2.0)));
        assert_eq!((animation, edge), (TextAnimation::FadeIn, 2.0));
        assert_eq!(opacity_at(&plain, animation, 0.5, edge), 0.25);
        // …while the styled FadeIn clip ignores a conflicting uniform
        // FadeOut/9s entirely (style precedence, animation AND edge).
        let (animation, edge) = effective_animation(&faded, Some((TextAnimation::FadeOut, 9.0)));
        assert_eq!((animation, edge), (TextAnimation::FadeIn, 1.0));
        assert_eq!(opacity_at(&faded, animation, 0.5, edge), 0.5);

        // Per-clip slide behaves the same way: a SlideUpIn clip is
        // offset mid-entrance where the None clip is not.
        let sliding = TextClip::new(
            "slide",
            0.0,
            5.0,
            TextClipStyle {
                text: "Slide".to_string(),
                animation: TextAnimation::SlideUpIn,
                animation_edge_sec: 1.0,
                ..TextClipStyle::default()
            },
        );
        let (animation, edge) = effective_animation(&sliding, None);
        assert_eq!(
            slide_offset_y(animation, local_elapsed_sec(&sliding, 0.5), edge, 40.0),
            10.0,
            "half-edge slide: (1 - 0.5) * 40 * 0.5"
        );
        let (animation, edge) = effective_animation(&plain, None);
        assert_eq!(
            slide_offset_y(animation, local_elapsed_sec(&plain, 0.5), edge, 40.0),
            0.0
        );
    }

    #[test]
    fn styled_render_smoke_mixed_per_clip_animations_do_not_panic() {
        // Paint-level smoke (no pixel assertions, mirroring the shapes
        // overlay smoke): all three entry points over a mixed list —
        // a mid-fade FadeIn clip, a SlideUpIn clip, and an unanimated
        // clip visible together — plus degenerate inputs.
        let faded = TextClip::new(
            "faded",
            0.0,
            5.0,
            TextClipStyle {
                text: "Fade".to_string(),
                animation: TextAnimation::FadeIn,
                animation_edge_sec: 1.0,
                ..TextClipStyle::default()
            },
        );
        let sliding = TextClip::new(
            "slide",
            0.0,
            5.0,
            TextClipStyle {
                text: "Slide".to_string(),
                animation: TextAnimation::SlideUpIn,
                animation_edge_sec: 2.0,
                ..TextClipStyle::default()
            },
        );
        let mut plain = clip("plain", 0.0, 5.0);
        plain.style.text = "Plain".to_string();
        let clips = vec![faded, sliding, plain];

        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                // Mid-entrance for every animated clip (t = 0.5s).
                render_preview_overlay_styled(ui.painter(), preview(), &clips, 0.5);
                render_preview_overlay(ui.painter(), preview(), &clips, 0.5);
                render_preview_overlay_with_animation(
                    ui.painter(),
                    preview(),
                    &clips,
                    0.5,
                    TextAnimation::FadeOut,
                    2.0,
                );
                // Plateau, degenerate rects/times, empty list: no panic.
                render_preview_overlay_styled(ui.painter(), preview(), &clips, 4.0);
                render_preview_overlay_styled(ui.painter(), Rect::NAN, &clips, 0.5);
                render_preview_overlay_styled(ui.painter(), Rect::ZERO, &clips, 0.5);
                render_preview_overlay_styled(ui.painter(), preview(), &[], 0.5);
                render_preview_overlay_styled(ui.painter(), preview(), &clips, f64::NAN);
            });
        });
    }

    // -- persistence bridge: TextClip <-> model::TextClip (TEXTCLIP-PERSIST) -

    /// Minimal `Project` (no `Default` impl): only the serde-required
    /// fields; `text_clips` starts as `None` (mirrors the shapes helper).
    fn bridge_test_project() -> model::Project {
        serde_json::from_value(serde_json::json!({
            "id": "p1",
            "name": "Text Project",
            "createdAt": 0,
            "modifiedAt": 0,
            "settings": {
                "width": 1920,
                "height": 1080,
                "frameRate": 30.0,
                "sampleRate": 48000,
                "channels": 2,
            },
            "mediaLibrary": {},
            "timeline": {},
        }))
        .expect("minimal project JSON")
    }

    /// A w5-like model clip carrying sentinel values in every field the
    /// native view cannot represent, so a round-trip test can prove the
    /// matched apply preserves them all.
    fn sentinel_model_clip() -> model::TextClip {
        let view = TextClip::new(
            "text-1",
            1.0,
            5.0,
            TextClipStyle {
                text: "Compat title".to_string(),
                font_size_px: 64.0,
                color: [17.0 / 255.0, 24.0 / 255.0, 39.0 / 255.0, 1.0],
                align: TextAlign::Left,
                bg: Some([0.0, 0.0, 0.0, 1.0]),
                outline_width_px: 2.0,
                outline_color: [17.0 / 255.0, 24.0 / 255.0, 39.0 / 255.0, 1.0],
                ..TextClipStyle::default()
            },
        );
        let mut m = text_clip_to_model(&view, "track-video");
        // Style fields with sentinel values. `font_family` now has a
        // mirror counterpart (seeded on import, T2360); the rest have
        // no view counterpart and survive only via matched apply.
        m.style.font_family = "Lora".to_string();
        m.style.font_weight = serde_json::json!(700);
        m.style.font_style = "italic".to_string();
        m.style.shadow_color = Some("#000000".to_string());
        m.style.shadow_blur = Some(4.0);
        m.style.shadow_offset_x = Some(1.0);
        m.style.shadow_offset_y = Some(2.0);
        m.style.vertical_align = "top".to_string();
        m.style.line_height = 1.5;
        m.style.letter_spacing = 0.1;
        m.style.text_decoration = Some("underline".to_string());
        m.style.fill = Some(serde_json::json!({"type": "gradient", "sentinel": "fill"}));
        m.style.strokes = Some(serde_json::json!([{"sentinel": "strokes"}]));
        m.style.background_box = Some(serde_json::json!({"sentinel": "background_box"}));
        m.style.shader = Some(serde_json::json!({"sentinel": "shader"}));
        m.style
            .extra
            .insert("style_sentinel".to_string(), serde_json::json!("keep-style"));
        // Whole transform (position/rotation/opacity not editable in P0).
        m.transform.position = model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.8 };
        m.transform.scale = model::Point { extra: std::collections::BTreeMap::new(), x: 1.2, y: 1.2 };
        m.transform.rotation = 15.0;
        m.transform.opacity = 0.4;
        m.transform
            .extra
            .insert("transform_sentinel".to_string(), serde_json::json!("keep-transform"));
        // Clip-level model-only fields.
        m.animation = Some(serde_json::json!({"preset": "fade", "sentinel": "animation"}));
        m.keyframes = vec![model::Keyframe {
            id: "k1".to_string(),
            time: 0.5,
            property: "opacity".to_string(),
            value: serde_json::json!(0.5),
            easing: "linear".to_string(),
            bezier_handles: None,
            roving: None,
            interpolation_in: None,
            interpolation_out: None,
            spatial_mode: None,
            spatial_in: None,
            spatial_out: None,
            extra: BTreeMap::new(),
        }];
        m.effects = Some(vec![model::Effect {
            id: "e1".to_string(),
            effect_type: "brightness".to_string(),
            params: BTreeMap::new(),
            enabled: true,
            metadata: Some(serde_json::json!({"sentinel": "effect"})),
            extra: BTreeMap::new(),
        }]);
        m.blend_mode = Some("multiply".to_string());
        m.blend_opacity = Some(0.7);
        m.emphasis_animation = Some(serde_json::json!({"sentinel": "emphasis"}));
        m.behind_subject = Some(true);
        m.metadata = Some(serde_json::json!({"sentinel": "metadata"}));
        m.text3d = Some(serde_json::json!({"sentinel": "text3d"}));
        m.scroll = Some(serde_json::json!({"sentinel": "scroll"}));
        m.runs = Some(serde_json::json!([{"text": "Compat title", "sentinel": "runs"}]));
        m.extra
            .insert("clip_sentinel".to_string(), serde_json::json!("keep-clip"));
        m
    }

    #[test]
    fn bridge_to_model_default_clip_matches_web_defaults() {
        let view = TextClip::new("text-1", 1.0, 5.0, TextClipStyle::default());
        let m = view.to_model("track-text");
        // Free-fn and method forms agree.
        assert_eq!(m, text_clip_to_model(&view, "track-text"));
        assert_eq!(m.id, "text-1");
        assert_eq!(m.track_id, "track-text");
        assert_eq!(m.start_time, 1.0);
        assert_eq!(m.duration, 5.0);
        assert_eq!(m.text, "New Title", "top-level text, not style.text");
        assert_eq!(m.style.font_family, "Inter");
        assert_eq!(m.style.font_weight, serde_json::json!("bold"));
        assert_eq!(m.style.font_style, "normal");
        assert_eq!(m.style.font_size, 48.0);
        assert_eq!(m.style.color, "#ffffff");
        assert_eq!(m.style.background_color, None);
        assert_eq!(m.style.stroke_color, None, "native default outline is off");
        assert_eq!(m.style.stroke_width, None);
        assert_eq!(m.style.text_align, "center");
        assert_eq!(m.style.vertical_align, "middle");
        assert_eq!(m.style.line_height, 1.2);
        assert_eq!(m.style.letter_spacing, 0.0);
        assert_eq!(m.style.shadow_color, None);
        assert_eq!(m.style.shadow_blur, None);
        assert_eq!(m.style.shadow_offset_x, None);
        assert_eq!(m.style.shadow_offset_y, None);
        assert_eq!(m.style.text_decoration, None);
        assert_eq!(m.style.fill, None);
        assert_eq!(m.style.strokes, None);
        assert_eq!(m.style.background_box, None);
        assert_eq!(m.style.shader, None);
        assert!(m.style.extra.is_empty());
        assert_eq!(m.transform.position, model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.5 });
        assert_eq!(m.transform.scale, model::Point { extra: std::collections::BTreeMap::new(), x: 1.0, y: 1.0 });
        assert_eq!(m.transform.rotation, 0.0);
        assert_eq!(m.transform.anchor, model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.5 });
        assert_eq!(m.transform.opacity, 1.0);
        assert_eq!(m.transform.border_radius, None);
        assert_eq!(m.transform.fit_mode, None);
        assert_eq!(m.transform.rotate_3d, None);
        assert_eq!(m.transform.perspective, None);
        assert_eq!(m.transform.transform_style, None);
        assert_eq!(m.transform.crop, None);
        assert!(m.transform.extra.is_empty());
        assert_eq!(m.animation, None);
        assert!(m.keyframes.is_empty());
        assert_eq!(m.effects, None);
        assert_eq!(m.blend_mode, None);
        assert_eq!(m.blend_opacity, None);
        assert_eq!(m.emphasis_animation, None);
        assert_eq!(m.behind_subject, None);
        assert_eq!(m.metadata, None);
        assert_eq!(m.text3d, None);
        assert_eq!(m.scroll, None);
        assert_eq!(m.runs, None);
        assert!(m.extra.is_empty());
    }

    #[test]
    fn bridge_roundtrip_model_view_model_preserves_sentinel_extra_and_transform() {
        let model = sentinel_model_clip();
        let view = TextClip::from_model(&model);
        // Free-fn and method forms agree.
        assert_eq!(view, model_to_text_clip(&model));
        // View-owned fields seeded (incl. the single outline pair).
        assert_eq!(view.id, "text-1");
        assert_eq!(view.start_time, 1.0);
        assert_eq!(view.duration, 5.0);
        assert_eq!(view.style.text, "Compat title");
        assert_eq!(view.style.font_size_px, 64.0);
        assert_eq!(view.style.font_family, "Lora", "seeded from the model (T2360)");
        assert_eq!(view.style.color, [17.0 / 255.0, 24.0 / 255.0, 39.0 / 255.0, 1.0]);
        assert_eq!(view.style.bg, Some([0.0, 0.0, 0.0, 1.0]));
        assert_eq!(view.style.align, TextAlign::Left);
        assert_eq!(view.style.outline_width_px, 2.0);
        assert_eq!(
            view.style.outline_color,
            [17.0 / 255.0, 24.0 / 255.0, 39.0 / 255.0, 1.0]
        );

        // `to_model` alone stamps the fresh defaults for fields with
        // no view counterpart — sentinel preservation is the matched
        // apply's job, not the mapper's. `font_family` is view-owned
        // now (T2360), so the direct mapper carries the seeded mirror
        // family instead of the former hardcoded `"Inter"`.
        let direct = view.to_model("track-other");
        assert_eq!(direct.transform.position, model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.5 });
        assert_eq!(direct.style.font_family, "Lora");
        assert_eq!(direct.runs, None);

        // Edit view-owned fields only (text unchanged, so runs survive).
        let mut edited = view.clone();
        edited.start_time = 3.0;
        edited.duration = 4.0;
        edited.style.font_size_px = 32.0;

        let mut project = bridge_test_project();
        project.text_clips = Some(vec![model.clone()]);
        let written = apply_text_clips_to_project(&mut project, &[edited], "track-other");
        assert_eq!(written, 1);
        let clips = project.text_clips.as_ref().expect("text_clips present");
        assert_eq!(clips.len(), 1, "matched clip updates in place, no append");
        let out = &clips[0];
        // View-owned fields fresh; track_id preserved from the model clip
        // despite the different caller-supplied argument.
        assert_eq!(out.id, "text-1");
        assert_eq!(out.track_id, "track-video");
        assert_eq!(out.start_time, 3.0);
        assert_eq!(out.duration, 4.0);
        assert_eq!(out.text, "Compat title");
        assert_eq!(out.style.font_size, 32.0);
        assert_eq!(out.style.color, "#111827");
        assert_eq!(out.style.background_color, Some("#000000".to_string()));
        assert_eq!(out.style.stroke_color, Some("#111827".to_string()));
        assert_eq!(out.style.stroke_width, Some(2.0));
        assert_eq!(out.style.text_align, "left");
        // Every sentinel preserved verbatim (whole transform + extras).
        assert_eq!(out.transform, model.transform);
        assert_eq!(out.transform.position.y, 0.8);
        assert_eq!(out.extra, model.extra);
        assert_eq!(out.style.extra, model.style.extra);
        assert_eq!(out.style.font_family, "Lora");
        assert_eq!(out.style.font_weight, serde_json::json!(700));
        assert_eq!(out.style.font_style, "italic");
        assert_eq!(out.style.shadow_color, model.style.shadow_color);
        assert_eq!(out.style.shadow_blur, model.style.shadow_blur);
        assert_eq!(out.style.shadow_offset_x, model.style.shadow_offset_x);
        assert_eq!(out.style.shadow_offset_y, model.style.shadow_offset_y);
        assert_eq!(out.style.vertical_align, "top");
        assert_eq!(out.style.line_height, 1.5);
        assert_eq!(out.style.letter_spacing, 0.1);
        assert_eq!(out.style.text_decoration, model.style.text_decoration);
        assert_eq!(out.style.fill, model.style.fill);
        assert_eq!(out.style.strokes, model.style.strokes);
        assert_eq!(out.style.background_box, model.style.background_box);
        assert_eq!(out.style.shader, model.style.shader);
        assert_eq!(out.animation, model.animation);
        assert_eq!(out.keyframes, model.keyframes);
        assert_eq!(out.effects, model.effects);
        assert_eq!(out.blend_mode, model.blend_mode);
        assert_eq!(out.blend_opacity, model.blend_opacity);
        assert_eq!(out.emphasis_animation, model.emphasis_animation);
        assert_eq!(out.behind_subject, model.behind_subject);
        assert_eq!(out.metadata, model.metadata);
        assert_eq!(out.text3d, model.text3d);
        assert_eq!(out.scroll, model.scroll);
        assert_eq!(out.runs, model.runs, "text unchanged: runs preserved");
    }

    #[test]
    fn bridge_apply_text_change_drops_runs_but_keeps_other_sentinels() {
        let model = sentinel_model_clip();
        let mut project = bridge_test_project();
        project.text_clips = Some(vec![model.clone()]);
        let mut edited = model_to_text_clip(&model);
        edited.style.text = "Edited title".to_string();
        assert_eq!(
            apply_text_clips_to_project(&mut project, &[edited], "track-other"),
            1
        );
        let out = &project.text_clips.as_ref().expect("present")[0];
        assert_eq!(out.text, "Edited title");
        assert_eq!(out.runs, None, "stale runs dropped when the text changed");
        assert_eq!(out.transform, model.transform);
        assert_eq!(out.extra, model.extra);
        assert_eq!(out.style.font_family, "Lora");
        assert_eq!(out.track_id, "track-video");
    }

    #[test]
    fn bridge_apply_appends_new_mints_empty_ids_and_preserves_unmatched() {
        let sentinel = sentinel_model_clip(); // id "text-1"
        let mut other = sentinel.clone();
        other.id = "other-1".to_string();
        other.text = "Unmatched".to_string();
        let mut project = bridge_test_project();
        project.text_clips = Some(vec![sentinel.clone(), other.clone()]);

        let fresh = TextClip::new(
            "text-9",
            10.0,
            2.0,
            TextClipStyle {
                text: "Fresh".to_string(),
                ..TextClipStyle::default()
            },
        );
        let empty1 = TextClip::new(
            "",
            0.0,
            5.0,
            TextClipStyle {
                text: "Empty one".to_string(),
                ..TextClipStyle::default()
            },
        );
        let empty2 = TextClip::new(
            "",
            6.0,
            5.0,
            TextClipStyle {
                text: "Empty two".to_string(),
                ..TextClipStyle::default()
            },
        );
        let written =
            apply_text_clips_to_project(&mut project, &[fresh, empty1, empty2], "track-text");
        assert_eq!(written, 3);
        let clips = project.text_clips.as_ref().expect("present");
        assert_eq!(clips.len(), 5);
        // Unmatched model clips survive untouched, in place.
        assert_eq!(clips[0], sentinel);
        assert_eq!(clips[1], other);
        // Explicit new id appends verbatim on the caller-supplied track.
        assert_eq!(clips[2].id, "text-9");
        assert_eq!(clips[2].track_id, "track-text");
        assert_eq!(clips[2].text, "Fresh");
        assert_eq!(clips[2].transform.position, model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.5 });
        // Empty ids are minted on the apply-add path only: smallest
        // unused "text-N" over the project ("text-2", then "text-3" once
        // the first mint has landed in the project).
        assert_eq!(clips[3].id, "text-2");
        assert_eq!(clips[3].text, "Empty one");
        assert_eq!(clips[3].track_id, "track-text");
        assert_eq!(clips[4].id, "text-3");
        assert_eq!(clips[4].text, "Empty two");

        // `add_text_to_project` itself does not mint: an empty id
        // appends verbatim there (the caller owns ids on that path).
        let mut project2 = bridge_test_project();
        let bare = TextClip::new("", 0.0, 5.0, TextClipStyle::default());
        assert_eq!(add_text_to_project(&mut project2, &bare, "track-text"), 0);
        assert_eq!(project2.text_clips.as_ref().expect("present")[0].id, "");
    }

    #[test]
    fn bridge_font_family_roundtrip_model_mirror_model_preserved() {
        // T2360: model -> mirror -> model preserves the family
        // (sanitized: trimmed, blank -> default), in both the free-fn
        // and method conversion forms.
        for (model_family, expected) in [
            ("Lora", "Lora"),
            ("  Roboto ", "Roboto"),
            ("", "Inter"),
            ("   ", "Inter"),
        ] {
            let mut model = sentinel_model_clip();
            model.style.font_family = model_family.to_string();
            let view = model_to_text_clip(&model);
            assert_eq!(view.style.font_family, expected, "seed {model_family:?}");
            assert_eq!(view.to_model("track-x").style.font_family, expected);
            assert_eq!(
                text_clip_to_model(&view, "track-x").style.font_family,
                expected,
                "roundtrip {model_family:?}"
            );
            assert_eq!(TextClip::from_model(&model).style.font_family, expected);
        }
        // Mirror -> model: a chosen family flows (trimmed); blank
        // falls back to the default.
        let mut chosen = clip("t", 0.0, 5.0);
        chosen.style.font_family = "  Montserrat ".to_string();
        assert_eq!(chosen.to_model("track-x").style.font_family, "Montserrat");
        let mut blank = clip("t", 0.0, 5.0);
        blank.style.font_family = "   ".to_string();
        assert_eq!(
            blank.to_model("track-x").style.font_family,
            DEFAULT_FONT_FAMILY
        );
    }

    #[test]
    fn bridge_apply_append_uses_mirror_font_family() {
        // T2360: appends (no existing model clip to preserve) carry the
        // mirror's sanitized family instead of the former hardcoded
        // `"Inter"` in `text_clip_to_model`.
        let mut project = bridge_test_project();
        let roboto = TextClip::new(
            "text-9",
            10.0,
            2.0,
            TextClipStyle {
                text: "Fresh".to_string(),
                font_family: "Roboto".to_string(),
                ..TextClipStyle::default()
            },
        );
        let blank = TextClip::new(
            "",
            0.0,
            5.0,
            TextClipStyle {
                text: "Blank family".to_string(),
                font_family: "   ".to_string(),
                ..TextClipStyle::default()
            },
        );
        let padded = TextClip::new(
            "text-10",
            20.0,
            2.0,
            TextClipStyle {
                text: "Padded".to_string(),
                font_family: "  Lora ".to_string(),
                ..TextClipStyle::default()
            },
        );
        assert_eq!(
            apply_text_clips_to_project(&mut project, &[roboto, blank, padded], "track-text"),
            3
        );
        let clips = project.text_clips.as_ref().expect("present");
        assert_eq!(clips.len(), 3);
        assert_eq!(clips[0].style.font_family, "Roboto");
        assert_eq!(clips[1].id, "text-1", "empty id minted on append");
        assert_eq!(clips[1].style.font_family, DEFAULT_FONT_FAMILY);
        assert_eq!(clips[2].style.font_family, "Lora");
    }

    #[test]
    fn bridge_apply_empty_is_noop_and_never_clears() {
        // `None` project: stays `None` (not turned into `Some(vec![])`).
        let mut project = bridge_test_project();
        assert!(project.text_clips.is_none());
        assert_eq!(apply_text_clips_to_project(&mut project, &[], "track-text"), 0);
        assert!(project.text_clips.is_none());

        // Populated project: untouched.
        let model = sentinel_model_clip();
        project.text_clips = Some(vec![model.clone()]);
        assert_eq!(apply_text_clips_to_project(&mut project, &[], "track-text"), 0);
        assert_eq!(project.text_clips, Some(vec![model]));
    }

    #[test]
    fn bridge_add_text_to_project_initializes_none_and_appends() {
        let mut project = bridge_test_project();
        assert!(project.text_clips.is_none());
        let first = clip("text-1", 0.0, 5.0);
        assert_eq!(add_text_to_project(&mut project, &first, "track-text"), 0);
        let clips = project.text_clips.as_ref().expect("created");
        assert_eq!(clips.len(), 1);
        assert_eq!(clips[0].track_id, "track-text");
        assert_eq!(clips[0].text, "New Title");
        let second = clip("text-2", 5.0, 5.0);
        assert_eq!(add_text_to_project(&mut project, &second, "track-text"), 1);
        assert_eq!(project.text_clips.as_ref().expect("present").len(), 2);
    }

    #[test]
    fn bridge_remove_text_from_project_removes_first_match_only() {
        // `None` project: false, stays `None`.
        let mut project = bridge_test_project();
        assert!(!remove_text_from_project(&mut project, "dup"));
        assert!(project.text_clips.is_none());

        let first = TextClip::new(
            "dup",
            0.0,
            5.0,
            TextClipStyle {
                text: "First".to_string(),
                ..TextClipStyle::default()
            },
        );
        let second = TextClip::new(
            "dup",
            5.0,
            5.0,
            TextClipStyle {
                text: "Second".to_string(),
                ..TextClipStyle::default()
            },
        );
        add_text_to_project(&mut project, &first, "track-text");
        add_text_to_project(&mut project, &second, "track-text");

        // Missing id: false, no mutation.
        assert!(!remove_text_from_project(&mut project, "nope"));
        assert_eq!(project.text_clips.as_ref().expect("present").len(), 2);

        // Duplicate ids: only the first match is removed.
        assert!(remove_text_from_project(&mut project, "dup"));
        let clips = project.text_clips.as_ref().expect("present");
        assert_eq!(clips.len(), 1);
        assert_eq!(clips[0].text, "Second");

        // Last removal leaves `Some(vec![])`, and a further remove is a
        // no-op false (still `Some`, not back to `None`).
        assert!(remove_text_from_project(&mut project, "dup"));
        assert_eq!(project.text_clips, Some(Vec::new()));
        assert!(!remove_text_from_project(&mut project, "dup"));
        assert_eq!(project.text_clips, Some(Vec::new()));
    }

    #[test]
    fn bridge_snapshot_legacy_none_and_some_empty_are_empty_and_order_preserved() {
        // Legacy `None` (no `textClips` key) and `Some(vec![])` both
        // snapshot to empty.
        let mut project = bridge_test_project();
        assert!(text_clips_snapshot_from_project(&project).is_empty());
        project.text_clips = Some(Vec::new());
        assert!(text_clips_snapshot_from_project(&project).is_empty());

        let sentinel = sentinel_model_clip();
        let second = text_clip_to_model(&clip("text-2", 7.0, 3.0), "track-video");
        project.text_clips = Some(vec![sentinel.clone(), second]);
        let snapshot = text_clips_snapshot_from_project(&project);
        assert_eq!(snapshot.len(), 2);
        assert_eq!(
            snapshot.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
            ["text-1", "text-2"],
            "vec order preserved"
        );
        assert_eq!(snapshot[0], model_to_text_clip(&sentinel));
        assert_eq!(snapshot[1].start_time, 7.0);
        assert_eq!(snapshot[1].duration, 3.0);
        assert_eq!(snapshot[1].style.text, "New Title");
        assert_eq!(snapshot, text_clips_from_model(project.text_clips.as_deref().unwrap()));
    }

    #[test]
    fn bridge_from_model_justify_imports_as_center_and_writes_center() {
        // Documented lossy edge (design §5.3): the view has no Justify
        // variant, so "justify" imports as Center and a matched apply
        // writes "center" back. Pinned so a future fix is deliberate.
        let mut model = text_clip_to_model(&clip("text-1", 0.0, 5.0), "track-video");
        model.style.text_align = "justify".to_string();
        let view = model_to_text_clip(&model);
        assert_eq!(view.style.align, TextAlign::Center);
        let mut project = bridge_test_project();
        project.text_clips = Some(vec![model]);
        assert_eq!(apply_text_clips_to_project(&mut project, &[view], "track-x"), 1);
        assert_eq!(
            project.text_clips.as_ref().expect("present")[0].style.text_align,
            "center"
        );
    }

    // -- rich-text runs (T1670) ----------------------------------------------

    fn styled_run(text: &str, style: TextRunStyle) -> TextRun {
        TextRun::new(text, style)
    }

    fn runs_clip(text: &str, runs: Vec<TextRun>) -> TextClip {
        let mut c = TextClip::new(
            "t",
            0.0,
            5.0,
            TextClipStyle {
                text: text.to_string(),
                ..TextClipStyle::default()
            },
        );
        c.runs = runs;
        c
    }

    fn run_texts(clip: &TextClip) -> Vec<&str> {
        clip.runs.iter().map(|run| run.text.as_str()).collect()
    }

    fn red_run_style() -> TextRunStyle {
        TextRunStyle {
            color: Some("#ff0000".to_string()),
            ..TextRunStyle::default()
        }
    }

    #[test]
    fn split_run_at_mid_splits_and_second_half_inherits_style() {
        let mut c = runs_clip(
            "Hello World",
            vec![
                styled_run("Hello", red_run_style()),
                styled_run(" World", TextRunStyle::default()),
            ],
        );
        assert!(split_run_at(&mut c, 0, 2));
        // Two adjacent red runs stay split (split is not normalized away).
        assert_eq!(run_texts(&c), ["He", "llo", " World"]);
        assert_eq!(c.runs.len(), 3);
        assert_eq!(c.runs[0].style, red_run_style());
        assert_eq!(c.runs[1].style, red_run_style(), "second half inherits a style clone");
        assert_eq!(c.runs[2].style, TextRunStyle::default());
        assert_eq!(plain_text(&c), "Hello World");
        assert_eq!(c.style.text, "Hello World", "plain text kept in sync");
    }

    #[test]
    fn split_run_at_zero_end_and_oob_are_noops_without_mutation() {
        let mut c = runs_clip(
            "Hello World",
            vec![
                styled_run("Hello", red_run_style()),
                styled_run(" World", TextRunStyle::default()),
            ],
        );
        let before = c.clone();
        for (index, offset) in [
            (0_usize, 0_usize), // start of run
            (0, 5),             // end of run 0 (== char len, not interior)
            (0, 6),             // past end of run 0
            (1, 6),             // end of run 1 (" World" is 6 chars)
            (1, 99),            // far past end
            (2, 0),             // index == len
            (99, 1),            // index OOB
        ] {
            assert!(!split_run_at(&mut c, index, offset), "index {index} offset {offset}");
            assert_eq!(c, before, "no mutation for index {index} offset {offset}");
        }

        // Empty-runs clip (implicit run): failures must not materialize runs.
        let mut implicit = TextClip::new(
            "imp",
            0.0,
            5.0,
            TextClipStyle {
                text: "Hello".to_string(),
                ..TextClipStyle::default()
            },
        );
        assert!(!split_run_at(&mut implicit, 0, 0));
        assert!(!split_run_at(&mut implicit, 0, 5));
        assert!(!split_run_at(&mut implicit, 0, 6));
        assert!(!split_run_at(&mut implicit, 1, 1));
        assert!(implicit.runs.is_empty(), "failed splits leave the implicit form alone");
        assert_eq!(implicit.style.text, "Hello");

        // A valid interior split materializes the implicit run, both halves
        // with the default (all-inherit) style.
        assert!(split_run_at(&mut implicit, 0, 2));
        assert_eq!(run_texts(&implicit), ["He", "llo"]);
        assert_eq!(implicit.runs[0].style, TextRunStyle::default());
        assert_eq!(implicit.runs[1].style, TextRunStyle::default());
        assert_eq!(plain_text(&implicit), "Hello");
    }

    #[test]
    fn split_run_at_uses_char_boundaries_not_bytes() {
        // "aé🚀b": 4 chars, 8 bytes (é = 2 bytes, 🚀 = 4 bytes).
        assert_eq!("aé🚀b".chars().count(), 4);
        assert_eq!("aé🚀b".len(), 8);
        let mut c = runs_clip("aé🚀b", vec![styled_run("aé🚀b", red_run_style())]);
        // Char offset 2 is the rocket's first char (byte 3), not byte 2
        // (which would be inside é and panic on slicing).
        assert!(split_run_at(&mut c, 0, 2));
        assert_eq!(run_texts(&c), ["aé", "🚀b"]);
        // Splitting run 1 at char 1 separates the rocket from "b".
        assert!(split_run_at(&mut c, 1, 1));
        assert_eq!(run_texts(&c), ["aé", "🚀", "b"]);
        assert!(c.runs.iter().all(|run| run.style == red_run_style()));
        assert_eq!(plain_text(&c), "aé🚀b");
        assert_eq!(c.style.text, "aé🚀b");
    }

    #[test]
    fn set_run_style_across_runs_splits_at_boundaries_and_applies() {
        let mut c = runs_clip(
            "Hello World",
            vec![
                styled_run("Hello", TextRunStyle::default()),
                styled_run(" World", TextRunStyle::default()),
            ],
        );
        // Chars [3, 8) = "lo Wo": tail of run 0 plus head of run 1.
        let patched = set_run_style(
            &mut c,
            3..8,
            RunStylePatch {
                color: Some(Some("#ff0000".to_string())),
                font_size: Some(Some(24.0)),
                ..Default::default()
            },
        );
        assert_eq!(patched, 2, "two boundary-split segments received the patch");
        // Adjacent equal-style patched segments merge (normalizeRuns parity).
        assert_eq!(run_texts(&c), ["Hel", "lo Wo", "rld"]);
        let expected = TextRunStyle {
            color: Some("#ff0000".to_string()),
            font_size: Some(24.0),
            ..TextRunStyle::default()
        };
        assert_eq!(c.runs[0].style, TextRunStyle::default());
        assert_eq!(c.runs[1].style, expected);
        assert_eq!(c.runs[2].style, TextRunStyle::default());
        assert_eq!(plain_text(&c), "Hello World", "styling never changes the text");
        assert_eq!(c.style.text, "Hello World");
    }

    #[test]
    fn set_run_style_clamps_clears_and_noops() {
        let base = TextRunStyle {
            font_size: Some(24.0),
            underline: Some(true),
            ..TextRunStyle::default()
        };
        let mut c = runs_clip("Hello", vec![styled_run("Hello", base.clone())]);

        // Empty patch, empty range and reversed range: 0, no mutation.
        let before = c.clone();
        assert_eq!(
            set_run_style(
                &mut c,
                0..5,
                RunStylePatch::default(),
            ),
            0,
            "empty patch"
        );
        assert_eq!(
            set_run_style(
                &mut c,
                2..2,
                RunStylePatch {
                    font_size: Some(Some(10.0)),
                    ..Default::default()
                },
            ),
            0,
            "empty range"
        );
        assert_eq!(
            set_run_style(
                &mut c,
                std::ops::Range { start: 4, end: 1 },
                RunStylePatch {
                    font_size: Some(Some(10.0)),
                    ..Default::default()
                },
            ),
            0,
            "reversed range"
        );
        assert_eq!(c, before);

        // End clamps to the text length; Some(None) clears font_size back to
        // inheriting, Some(Some(false)) sets underline explicitly.
        let patched = set_run_style(
            &mut c,
            3..999,
            RunStylePatch {
                font_size: Some(None),
                underline: Some(Some(false)),
                ..Default::default()
            },
        );
        assert_eq!(patched, 1);
        assert_eq!(run_texts(&c), ["Hel", "lo"]);
        assert_eq!(c.runs[0].style, base, "before segment untouched");
        assert_eq!(c.runs[1].style.font_size, None, "Some(None) clears the override");
        assert_eq!(c.runs[1].style.underline, Some(false));

        // Start at/past the end (after clamping) is a no-op.
        let before = c.clone();
        assert_eq!(
            set_run_style(
                &mut c,
                99..100,
                RunStylePatch {
                    color: Some(Some("#00ff00".to_string())),
                    ..Default::default()
                },
            ),
            0
        );
        assert_eq!(c, before);
    }

    #[test]
    fn set_run_style_on_implicit_run_materializes_and_splits() {
        let mut c = TextClip::new(
            "imp",
            0.0,
            5.0,
            TextClipStyle {
                text: "Hello".to_string(),
                ..TextClipStyle::default()
            },
        );
        let patched = set_run_style(
            &mut c,
            1..3,
            RunStylePatch {
                underline: Some(Some(true)),
                ..Default::default()
            },
        );
        assert_eq!(patched, 1);
        assert_eq!(run_texts(&c), ["H", "el", "lo"]);
        assert_eq!(c.runs[0].style.underline, None);
        assert_eq!(c.runs[1].style.underline, Some(true));
        assert_eq!(c.runs[2].style.underline, None);
        assert_eq!(plain_text(&c), "Hello");
        assert_eq!(c.style.text, "Hello");

        // Empty clip: nothing to style, nothing materialized.
        let mut empty = TextClip::new(
            "empty",
            0.0,
            5.0,
            TextClipStyle {
                text: String::new(),
                ..TextClipStyle::default()
            },
        );
        assert_eq!(
            set_run_style(
                &mut empty,
                0..1,
                RunStylePatch {
                    underline: Some(Some(true)),
                    ..Default::default()
                },
            ),
            0
        );
        assert!(empty.runs.is_empty());
        assert!(!split_run_at(&mut empty, 0, 0));
    }

    #[test]
    fn plain_text_and_set_plain_text_roundtrip_preserves_first_run_style() {
        let first = TextRunStyle {
            color: Some("#00ff00".to_string()),
            font_size: Some(20.0),
            ..TextRunStyle::default()
        };
        let mut c = runs_clip(
            "Hello World",
            vec![
                styled_run("Hello", first.clone()),
                styled_run(" World", red_run_style()),
            ],
        );
        assert_eq!(plain_text(&c), "Hello World");

        // Plain-text edit path: collapse to one run, first style survives.
        set_plain_text_preserving_first_run_style(&mut c, "New");
        assert_eq!(plain_text(&c), "New");
        assert_eq!(c.style.text, "New");
        assert_eq!(c.runs.len(), 1);
        assert_eq!(c.runs[0].text, "New");
        assert_eq!(c.runs[0].style, first);

        // Clearing the text returns to the implicit (empty-runs) form.
        set_plain_text_preserving_first_run_style(&mut c, "");
        assert!(c.runs.is_empty());
        assert_eq!(plain_text(&c), "");
        assert_eq!(c.style.text, "");

        // Implicit clip: plain text is style.text; editing it materializes a
        // single default-styled run.
        let mut implicit = TextClip::new(
            "imp",
            0.0,
            5.0,
            TextClipStyle {
                text: "ABC".to_string(),
                ..TextClipStyle::default()
            },
        );
        assert_eq!(plain_text(&implicit), "ABC");
        set_plain_text_preserving_first_run_style(&mut implicit, "XY");
        assert_eq!(implicit.runs.len(), 1);
        assert_eq!(implicit.runs[0].text, "XY");
        assert_eq!(implicit.runs[0].style, TextRunStyle::default());
        assert_eq!(plain_text(&implicit), "XY");
        assert_eq!(implicit.style.text, "XY");
    }

    #[test]
    fn runs_serde_uses_web_camel_case_and_clip_roundtrips() {
        let c = runs_clip(
            "Hello",
            vec![
                styled_run(
                    "Hel",
                    TextRunStyle {
                        font_family: Some("Lora".to_string()),
                        font_size: Some(24.0),
                        ..TextRunStyle::default()
                    },
                ),
                styled_run("lo", TextRunStyle::default()),
            ],
        );
        let json = serde_json::to_string(&c).expect("serialize clip with runs");
        assert!(json.contains("\"runs\":[{\"text\":\"Hel\""), "{json}");
        assert!(json.contains("\"fontFamily\":\"Lora\""), "{json}");
        assert!(json.contains("\"fontSize\":24.0"), "{json}");
        let back: TextClip = serde_json::from_str(&json).expect("deserialize clip with runs");
        assert_eq!(back, c);

        // Empty runs are skipped on serialize and default back to empty, so
        // pre-runs clips keep their exact legacy JSON shape.
        let plain = clip("p", 0.0, 5.0);
        let plain_json = serde_json::to_string(&plain).expect("serialize plain clip");
        assert!(!plain_json.contains("\"runs\""), "{plain_json}");
        let back: TextClip = serde_json::from_str(&plain_json).expect("deserialize plain clip");
        assert_eq!(back, plain);
    }

    // -- rich-text run lookups (T1762) ---------------------------------------

    #[test]
    fn run_lookups_multi_run_boundaries_and_styles() {
        // Char layout of "Hello World" (11 chars): red run [0, 5),
        // default run [5, 11).
        let c = runs_clip(
            "Hello World",
            vec![
                styled_run("Hello", red_run_style()),
                styled_run(" World", TextRunStyle::default()),
            ],
        );
        assert_eq!(run_count(&c), 2);

        for (char_index, expected) in [
            (0_usize, Some(0_usize)),
            (4, Some(0)),  // last char of run 0
            (5, Some(1)),  // first char of run 1 (boundary belongs to run 1)
            (10, Some(1)), // last char overall (len - 1)
            (11, None),    // len: one past the last char
            (12, None),    // len + 1
            (999, None),
        ] {
            assert_eq!(
                run_index_at_char(&c, char_index),
                expected,
                "char {char_index}"
            );
        }

        assert_eq!(run_style_at_char(&c, 0), Some(red_run_style()));
        assert_eq!(run_style_at_char(&c, 4), Some(red_run_style()));
        assert_eq!(run_style_at_char(&c, 5), Some(TextRunStyle::default()));
        assert_eq!(run_style_at_char(&c, 10), Some(TextRunStyle::default()));
        assert_eq!(run_style_at_char(&c, 11), None, "len is past the end");
        assert_eq!(run_style_at_char(&c, 12), None, "len + 1 is past the end");

        assert_eq!(char_range_of_run(&c, 0), Some((0, 5)));
        assert_eq!(char_range_of_run(&c, 1), Some((5, 11)));
        assert_eq!(char_range_of_run(&c, 2), None, "index == run_count");
        assert_eq!(char_range_of_run(&c, 99), None);
    }

    #[test]
    fn run_lookups_implicit_clip_is_single_virtual_run() {
        let c = TextClip::new(
            "imp",
            0.0,
            5.0,
            TextClipStyle {
                text: "Hello".to_string(),
                ..TextClipStyle::default()
            },
        );
        assert!(c.runs.is_empty(), "precondition: implicit-run clip");

        assert_eq!(run_count(&c), 1, "implicit counts as one run");

        for char_index in 0_usize..5 {
            assert_eq!(run_index_at_char(&c, char_index), Some(0), "char {char_index}");
            assert_eq!(
                run_style_at_char(&c, char_index),
                Some(TextRunStyle::default()),
                "char {char_index}"
            );
        }
        // len == 5, len + 1 == 6.
        assert_eq!(run_index_at_char(&c, 5), None);
        assert_eq!(run_index_at_char(&c, 6), None);
        assert_eq!(run_style_at_char(&c, 5), None);
        assert_eq!(run_style_at_char(&c, 6), None);

        assert_eq!(char_range_of_run(&c, 0), Some((0, 5)));
        assert_eq!(char_range_of_run(&c, 1), None, "index == run_count");

        assert!(c.runs.is_empty(), "lookups are pure: nothing materialized");
    }

    #[test]
    fn run_lookups_empty_text_clip() {
        // Implicit empty clip: the virtual run 0 exists with range
        // (0, 0), but no char index (not even 0 == len) maps to it.
        let c = TextClip::new(
            "empty",
            0.0,
            5.0,
            TextClipStyle {
                text: String::new(),
                ..TextClipStyle::default()
            },
        );
        assert_eq!(run_count(&c), 1, "implicit=1 even for empty text");
        assert_eq!(run_index_at_char(&c, 0), None, "0 == len (no chars)");
        assert_eq!(run_index_at_char(&c, 1), None, "len + 1");
        assert_eq!(run_style_at_char(&c, 0), None);
        assert_eq!(run_style_at_char(&c, 1), None);
        assert_eq!(char_range_of_run(&c, 0), Some((0, 0)));
        assert_eq!(char_range_of_run(&c, 1), None);

        // Explicit single empty run: same ranges, count from `runs`.
        let explicit = runs_clip("", vec![styled_run("", red_run_style())]);
        assert_eq!(run_count(&explicit), 1);
        assert_eq!(run_index_at_char(&explicit, 0), None);
        assert_eq!(run_style_at_char(&explicit, 0), None);
        assert_eq!(char_range_of_run(&explicit, 0), Some((0, 0)));
        assert_eq!(char_range_of_run(&explicit, 1), None);
    }

    #[test]
    fn run_lookups_use_unicode_scalar_chars_not_bytes() {
        // "aé🚀b": 4 chars, 8 bytes. Run 0 = chars [0, 2), run 1 = [2, 4).
        assert_eq!("aé🚀b".chars().count(), 4);
        assert_eq!("aé🚀b".len(), 8);
        let c = runs_clip(
            "aé🚀b",
            vec![
                styled_run("aé", red_run_style()),
                styled_run("🚀b", TextRunStyle::default()),
            ],
        );
        assert_eq!(run_count(&c), 2);
        assert_eq!(run_index_at_char(&c, 0), Some(0));
        assert_eq!(run_index_at_char(&c, 1), Some(0), "é is char 1 (bytes 1..3)");
        assert_eq!(run_index_at_char(&c, 2), Some(1), "rocket is char 2 (bytes 3..7)");
        assert_eq!(run_index_at_char(&c, 3), Some(1));
        assert_eq!(run_index_at_char(&c, 4), None, "len in chars");
        assert_eq!(run_index_at_char(&c, 5), None, "len + 1 in chars");
        assert_eq!(run_style_at_char(&c, 1), Some(red_run_style()));
        assert_eq!(run_style_at_char(&c, 2), Some(TextRunStyle::default()));
        assert_eq!(char_range_of_run(&c, 0), Some((0, 2)));
        assert_eq!(char_range_of_run(&c, 1), Some((2, 4)));
        assert_eq!(char_range_of_run(&c, 2), None);
    }

    #[test]
    fn run_lookups_skip_explicit_empty_runs_for_chars() {
        // Empty explicit runs own no chars: char 0 lives in run 1, and
        // each empty run reports its empty [n, n) concatenation range.
        let c = runs_clip(
            "AB",
            vec![
                styled_run("", red_run_style()),
                styled_run("AB", red_run_style()),
                styled_run("", TextRunStyle::default()),
            ],
        );
        assert_eq!(run_count(&c), 3);
        assert_eq!(char_range_of_run(&c, 0), Some((0, 0)));
        assert_eq!(char_range_of_run(&c, 1), Some((0, 2)));
        assert_eq!(char_range_of_run(&c, 2), Some((2, 2)));
        assert_eq!(char_range_of_run(&c, 3), None);
        assert_eq!(run_index_at_char(&c, 0), Some(1));
        assert_eq!(run_index_at_char(&c, 1), Some(1));
        assert_eq!(run_index_at_char(&c, 2), None, "len");
        assert_eq!(run_style_at_char(&c, 0), Some(red_run_style()));
    }

    // -- rich-text runs <-> model Value (T2004) ------------------------------

    #[test]
    fn runs_to_model_value_styled_runs_roundtrip() {
        // Every TextRunStyle field exercised (camelCase web keys);
        // the middle run is the default all-inherit style, which
        // serializes as an empty style object.
        let runs = vec![
            styled_run(
                "Hello",
                TextRunStyle {
                    font_family: Some("Lora".to_string()),
                    font_weight: Some(serde_json::json!(700)),
                    font_style: Some("italic".to_string()),
                    font_size: Some(20.0),
                    color: Some("#ff0000".to_string()),
                    fill: Some(serde_json::json!({"type": "solid", "color": "#00ff00"})),
                    letter_spacing: Some(1.5),
                    baseline_shift: Some(-2.0),
                    underline: Some(true),
                    small_caps: Some(true),
                    ligatures: Some(false),
                    tabular_figures: Some(true),
                    ..TextRunStyle::default()
                },
            ),
            styled_run(" World", TextRunStyle::default()),
            styled_run("!", red_run_style()),
        ];
        let value = runs_to_model_value(&runs);
        assert_eq!(
            value,
            serde_json::json!([
                {
                    "text": "Hello",
                    "style": {
                        "fontFamily": "Lora",
                        "fontWeight": 700,
                        "fontStyle": "italic",
                        "fontSize": 20.0,
                        "color": "#ff0000",
                        "fill": {"type": "solid", "color": "#00ff00"},
                        "letterSpacing": 1.5,
                        "baselineShift": -2.0,
                        "underline": true,
                        "smallCaps": true,
                        "ligatures": false,
                        "tabularFigures": true,
                    },
                },
                {"text": " World", "style": {}},
                {"text": "!", "style": {"color": "#ff0000"}},
            ]),
            "web TextRun[] shape (text+style keys, camelCase)"
        );
        // Round-trip: parsing the model value reproduces the runs.
        assert_eq!(runs_from_model_value(&value), runs);
        // Empty input is the empty array here (the Option/None form
        // for implicit clips is model_runs_value_for_clip's job).
        assert_eq!(runs_to_model_value(&[]), serde_json::json!([]));
        assert!(runs_from_model_value(&serde_json::json!([])).is_empty());
    }

    #[test]
    fn model_runs_value_for_clip_implicit_none_and_explicit_some() {
        // Implicit single run (empty runs, T1670): None, so the model
        // writes absent `runs` (its Option<Value> skips None).
        let implicit = TextClip::new(
            "imp",
            0.0,
            5.0,
            TextClipStyle {
                text: "Hello".to_string(),
                ..TextClipStyle::default()
            },
        );
        assert!(implicit.runs.is_empty());
        assert_eq!(model_runs_value_for_clip(&implicit), None);

        // Explicit runs: Some(array), exactly runs_to_model_value.
        let explicit = runs_clip(
            "Hello World",
            vec![
                styled_run("Hello", red_run_style()),
                styled_run(" World", TextRunStyle::default()),
            ],
        );
        assert_eq!(
            model_runs_value_for_clip(&explicit),
            Some(serde_json::json!([
                {"text": "Hello", "style": {"color": "#ff0000"}},
                {"text": " World", "style": {}},
            ]))
        );
        assert_eq!(
            model_runs_value_for_clip(&explicit),
            Some(runs_to_model_value(&explicit.runs))
        );
        // And the Some value parses back to the clip's runs.
        let value = model_runs_value_for_clip(&explicit).expect("explicit runs are Some");
        assert_eq!(runs_from_model_value(&value), explicit.runs);
    }

    #[test]
    fn runs_from_model_value_tolerates_garbage() {
        // Non-array top level (incl. null/object/scalars): empty.
        for value in [
            serde_json::Value::Null,
            serde_json::json!("runs"),
            serde_json::json!(42),
            serde_json::json!(1.5),
            serde_json::json!(true),
            serde_json::json!({"text": "not an array"}),
        ] {
            assert!(
                runs_from_model_value(&value).is_empty(),
                "non-array {value}"
            );
        }

        let value = serde_json::json!([
            "not-an-object",
            42,
            null,
            ["nested", "array"],
            {"style": {"color": "#ff0000"}},               // text missing: skipped
            {"text": 42, "style": {"color": "#ff0000"}},   // text non-string: skipped
            {"text": null},                                // text null: skipped
            {"text": ""},                                  // empty string text: kept
            {"text": "ok"},                                // style missing: default
            {"text": "string-style", "style": "nope"},     // style non-object: default
            {"text": "null-style", "style": null},         // style null: default
            {"text": "list-style", "style": []},           // style non-object: default
            // One bad field type (fontSize as string) fails the whole
            // style via from_value -> documented whole-style fallback
            // to default, losing the valid color sibling too.
            {"text": "bad-field", "style": {"color": "#ff0000", "fontSize": "big"}},
            // Partial style object: present fields land, absent stay
            // None, unknown keys are ignored.
            {"text": "good", "style": {"color": "#0000ff", "fontStyle": "italic", "mystery": 1}},
            {"text": "extra-keys", "style": {}, "surprise": true},
        ]);
        assert_eq!(
            runs_from_model_value(&value),
            vec![
                styled_run("", TextRunStyle::default()),
                styled_run("ok", TextRunStyle::default()),
                styled_run("string-style", TextRunStyle::default()),
                styled_run("null-style", TextRunStyle::default()),
                styled_run("list-style", TextRunStyle::default()),
                styled_run("bad-field", TextRunStyle::default()),
                styled_run(
                    "good",
                    TextRunStyle {
                        color: Some("#0000ff".to_string()),
                        font_style: Some("italic".to_string()),
                        ..TextRunStyle::default()
                    },
                ),
                styled_run("extra-keys", TextRunStyle::default()),
            ],
            "order preserved; bad items skipped; bad styles fall back whole"
        );
    }

    // -- emphasis animation value (T1786) ------------------------------------

    /// The 26 web kinds, written out independently of
    /// [`EMPHASIS_ANIMATION_KINDS`] (verbatim from
    /// `EmphasisAnimationType`, `packages/core/src/graphics/types.ts:87-113`)
    /// so a typo in the constant cannot silently agree with itself.
    const WEB_EMPHASIS_KINDS: [&str; 26] = [
        "none",
        "pulse",
        "shake",
        "bounce",
        "float",
        "spin",
        "flash",
        "heartbeat",
        "swing",
        "wobble",
        "jello",
        "rubber-band",
        "tada",
        "vibrate",
        "flicker",
        "glow",
        "breathe",
        "wave",
        "tilt",
        "zoom-pulse",
        "focus-zoom",
        "pan-left",
        "pan-right",
        "pan-up",
        "pan-down",
        "ken-burns",
    ];

    #[test]
    fn emphasis_animation_roundtrips_each_web_kind() {
        assert_eq!(EMPHASIS_ANIMATION_KINDS, WEB_EMPHASIS_KINDS);
        for kind in WEB_EMPHASIS_KINDS {
            // Both loop spellings round-trip; alternate by position so
            // `loop: true` and `loop: false` are each covered.
            let looping = WEB_EMPHASIS_KINDS.iter().position(|k| *k == kind).unwrap() % 2 == 0;
            let value = emphasis_animation_value(kind, 1.5, 0.5, looping)
                .unwrap_or_else(|| panic!("builder rejected web kind {kind}"));
            // Exactly the web keys — no native `kind`/`looping` leak.
            assert_eq!(
                value,
                serde_json::json!({
                    "type": kind, "speed": 1.5, "intensity": 0.5, "loop": looping,
                }),
                "builder value for {kind}"
            );
            let parsed = parse_emphasis_animation(&value)
                .unwrap_or_else(|| panic!("parser rejected web kind {kind}"));
            assert_eq!(
                parsed,
                EmphasisAnimation {
                    kind: kind.to_string(),
                    speed: 1.5,
                    intensity: 0.5,
                    looping,
                },
                "roundtrip for {kind}"
            );
            // Serde names are the web keys: re-serializing the parsed
            // struct reproduces the builder's value byte-for-field,
            // and direct serde decoding of the value agrees.
            assert_eq!(
                serde_json::to_value(&parsed).expect("serialize parsed emphasis"),
                value,
                "serde re-serialization for {kind}"
            );
            let decoded: EmphasisAnimation =
                serde_json::from_value(value.clone()).expect("serde decode emphasis");
            assert_eq!(decoded, parsed, "serde decode for {kind}");
        }
    }

    #[test]
    fn emphasis_animation_rejects_invalid_kinds() {
        for bad in [
            "",
            "Pulse",
            "PULSE",
            "pulse ",
            " pulse",
            "zoom_pulse",
            "ken_burns",
            "rubber_band",
            "unknown",
            "nonee",
        ] {
            assert_eq!(
                emphasis_animation_value(bad, 1.0, 1.0, true),
                None,
                "builder kind {bad:?}"
            );
            assert_eq!(
                parse_emphasis_animation(&serde_json::json!({
                    "type": bad, "speed": 1.0, "intensity": 1.0, "loop": true,
                })),
                None,
                "parser kind {bad:?}"
            );
        }
    }

    #[test]
    fn emphasis_animation_sanitizes_speed_and_intensity() {
        // `types.ts` documents no numeric range, so the fallback
        // clamps are speed `0.1..=10` / intensity `0..=1`; non-finite
        // falls back to the defaults (1.0 / 1.0), not an endpoint.
        assert_eq!(MIN_EMPHASIS_SPEED, 0.1);
        assert_eq!(MAX_EMPHASIS_SPEED, 10.0);
        assert_eq!(MIN_EMPHASIS_INTENSITY, 0.0);
        assert_eq!(MAX_EMPHASIS_INTENSITY, 1.0);
        for (input, expected) in [
            (f64::NAN, DEFAULT_EMPHASIS_SPEED),
            (f64::INFINITY, DEFAULT_EMPHASIS_SPEED),
            (f64::NEG_INFINITY, DEFAULT_EMPHASIS_SPEED),
            (-1.0, MIN_EMPHASIS_SPEED),
            (0.0, MIN_EMPHASIS_SPEED),
            (0.05, MIN_EMPHASIS_SPEED),
            (0.1, 0.1),
            (1.0, 1.0),
            (3.0, 3.0),
            (10.0, 10.0),
            (10.5, MAX_EMPHASIS_SPEED),
            (1e30, MAX_EMPHASIS_SPEED),
        ] {
            let value = emphasis_animation_value("pulse", input, 0.5, true)
                .expect("pulse is a web kind");
            assert_eq!(
                value["speed"].as_f64(),
                Some(expected),
                "builder speed {input}"
            );
            // `json!` encodes non-finite f64 as null, so the parser
            // sees a missing speed and returns `None` there; the
            // non-finite fallback itself is covered by the builder.
            let hand_built = serde_json::json!({
                "type": "pulse", "speed": input, "intensity": 0.5, "loop": true,
            });
            if input.is_finite() {
                let parsed = parse_emphasis_animation(&hand_built)
                    .expect("hand-built pulse parses");
                assert_eq!(parsed.speed, expected, "parser speed {input}");
            } else {
                assert_eq!(parse_emphasis_animation(&hand_built), None, "parser speed {input}");
            }
        }
        // Same table for intensity.
        for (input, expected) in [
            (f64::NAN, DEFAULT_EMPHASIS_INTENSITY),
            (f64::INFINITY, DEFAULT_EMPHASIS_INTENSITY),
            (f64::NEG_INFINITY, DEFAULT_EMPHASIS_INTENSITY),
            (-2.0, MIN_EMPHASIS_INTENSITY),
            (-0.5, MIN_EMPHASIS_INTENSITY),
            (0.0, 0.0),
            (0.25, 0.25),
            (0.5, 0.5),
            (1.0, 1.0),
            (1.5, MAX_EMPHASIS_INTENSITY),
            (2.0, MAX_EMPHASIS_INTENSITY),
            (1e30, MAX_EMPHASIS_INTENSITY),
        ] {
            let value = emphasis_animation_value("shake", 1.0, input, false)
                .expect("shake is a web kind");
            assert_eq!(
                value["intensity"].as_f64(),
                Some(expected),
                "builder intensity {input}"
            );
            assert_eq!(value["loop"], serde_json::json!(false));
            // As for speed above: non-finite inputs encode as null
            // under `json!`, so only finite inputs reach the parser.
            let hand_built = serde_json::json!({
                "type": "shake", "speed": 1.0, "intensity": input, "loop": false,
            });
            if input.is_finite() {
                let parsed = parse_emphasis_animation(&hand_built)
                    .expect("hand-built shake parses");
                assert_eq!(parsed.intensity, expected, "parser intensity {input}");
            } else {
                assert_eq!(
                    parse_emphasis_animation(&hand_built),
                    None,
                    "parser intensity {input}"
                );
            }
        }
    }

    #[test]
    fn emphasis_animation_parser_rejects_non_objects_and_bad_fields() {
        // Non-object values (incl. the model's `None` as JSON null).
        for value in [
            serde_json::Value::Null,
            serde_json::json!("pulse"),
            serde_json::json!(42),
            serde_json::json!(1.5),
            serde_json::json!(true),
            serde_json::json!(["pulse", 1.0, 0.5, true]),
        ] {
            assert_eq!(parse_emphasis_animation(&value), None, "non-object {value}");
        }
        // Objects missing a required web field, or with a wrong-typed
        // one, parse to `None` (matching is on the web keys only:
        // native `kind`/`looping` spellings do not substitute).
        for value in [
            serde_json::json!({}),
            serde_json::json!({"type": "pulse"}),
            serde_json::json!({"type": "pulse", "speed": 1.0, "intensity": 0.5}),
            serde_json::json!({"kind": "pulse", "speed": 1.0, "intensity": 0.5, "looping": true}),
            serde_json::json!({"type": 42, "speed": 1.0, "intensity": 0.5, "loop": true}),
            serde_json::json!({"type": "pulse", "speed": "1", "intensity": 0.5, "loop": true}),
            serde_json::json!({"type": "pulse", "speed": 1.0, "intensity": "0.5", "loop": true}),
            serde_json::json!({"type": "pulse", "speed": 1.0, "intensity": 0.5, "loop": "true"}),
            serde_json::json!({"type": "pulse", "speed": null, "intensity": 0.5, "loop": true}),
        ] {
            assert_eq!(parse_emphasis_animation(&value), None, "bad fields {value}");
        }
        // Extra keys are ignored: a web value carrying the optional
        // extras parses to its core fields (with clamping applied).
        let with_extras = serde_json::json!({
            "type": "ken-burns",
            "speed": 99.0,
            "intensity": -1.0,
            "loop": false,
            "focusPoint": {"x": 0.5, "y": 0.5},
            "zoomScale": 1.5,
            "holdDuration": 0.3,
            "startTime": 1.0,
            "animationDuration": 4.0,
        });
        assert_eq!(
            parse_emphasis_animation(&with_extras),
            Some(EmphasisAnimation {
                kind: "ken-burns".to_string(),
                speed: MAX_EMPHASIS_SPEED,
                intensity: MIN_EMPHASIS_INTENSITY,
                looping: false,
            })
        );
    }

    // -- heuristic width / line-count estimation (T1856) --------------------
    // Every expected value below is the documented em-factor heuristic at
    // the given font size, not a real font metric (see the T1856 section
    // note above the estimator). Tolerance is used where the decimal
    // factor (0.55 / 0.3 / 0.8) is inexact in binary; the 1.0em CJK cases
    // are exact multiples.

    #[test]
    fn estimate_text_width_ascii_printable_is_0_55em_per_char() {
        // 0.55em * 100px = 55px per char, scaling linearly with font size.
        assert!((estimate_text_width_px("a", 100.0) - 55.0).abs() < 1e-9);
        assert!((estimate_text_width_px("abcd", 100.0) - 220.0).abs() < 1e-9);
        // Uppercase, digit, and punctuation are ASCII printable too.
        assert!((estimate_text_width_px("A1!", 100.0) - 165.0).abs() < 1e-9);
        assert!((estimate_text_width_px("aa", 10.0) - 11.0).abs() < 1e-9);
        assert!((estimate_text_width_px("a", 20.0) - 11.0).abs() < 1e-9);
    }

    #[test]
    fn estimate_text_width_wide_cjk_is_1em_per_char() {
        // One representative per documented wide range, at 100px = 100px.
        assert_eq!(estimate_text_width_px("\u{1100}", 100.0), 100.0); // Hangul Jamo
        assert_eq!(estimate_text_width_px("\u{4E2D}", 100.0), 100.0); // CJK ideograph
        assert_eq!(estimate_text_width_px("\u{AC00}", 100.0), 100.0); // Hangul syllable
        assert_eq!(estimate_text_width_px("\u{F900}", 100.0), 100.0); // CJK compat ideograph
        assert_eq!(estimate_text_width_px("\u{FF01}", 100.0), 100.0); // fullwidth '!'
        // Multiples scale per char and with the font size.
        assert_eq!(estimate_text_width_px("\u{4E2D}\u{4E2D}\u{4E2D}", 100.0), 300.0);
        assert_eq!(estimate_text_width_px("\u{4E2D}", 10.0), 10.0);
        assert_eq!(estimate_text_width_px("\u{4E2D}", 48.0), 48.0);
    }

    #[test]
    fn estimate_text_width_space_is_0_3em_and_other_is_0_8em() {
        // Space: 0.3em * 100px = 30px.
        assert!((estimate_text_width_px(" ", 100.0) - 30.0).abs() < 1e-9);
        // Mixed: 'a' (55) + ' ' (30) + 'a' (55) = 140px at 100px.
        assert!((estimate_text_width_px("a a", 100.0) - 140.0).abs() < 1e-9);
        // Other: 'é' (U+00E9) is neither ASCII printable nor wide => 0.8em.
        assert!((estimate_text_width_px("\u{00E9}", 100.0) - 80.0).abs() < 1e-9);
        assert!((estimate_text_width_px("\u{00E9}\u{00E9}", 10.0) - 16.0).abs() < 1e-9);
    }

    #[test]
    fn estimate_text_width_empty_and_invalid_font_size_are_zero() {
        assert_eq!(estimate_text_width_px("", 100.0), 0.0);
        assert_eq!(estimate_text_width_px("", 10.0), 0.0);
        // Documented sanitization: non-finite or non-positive sizes => 0.0.
        for bad in [0.0, -1.0, -100.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(estimate_text_width_px("abc", bad), 0.0, "font {bad}");
            assert_eq!(estimate_text_width_px("", bad), 0.0, "font {bad}");
        }
    }

    #[test]
    fn estimate_text_line_count_empty_is_zero_and_nonempty_is_at_least_one() {
        assert_eq!(estimate_text_line_count("", 10.0, 100.0), 0);
        assert_eq!(estimate_text_line_count("", 100.0, 25.0), 0);
        assert_eq!(estimate_text_line_count("", 0.0, 0.0), 0);
        // Whitespace-only is non-empty text with no words: documented 1.
        assert_eq!(estimate_text_line_count("   ", 10.0, 100.0), 1);
        assert_eq!(estimate_text_line_count("a", 10.0, 100.0), 1);
    }

    #[test]
    fn estimate_text_line_count_greedy_word_wrap_counts() {
        // At 10px: ASCII char = 5.5px, space = 3px.
        // "aa bb" = 11 + 3 + 11 = 25px: an exact fit on one line at 25px.
        assert_eq!(estimate_text_line_count("aa bb", 10.0, 25.0), 1);
        assert_eq!(estimate_text_line_count("aa bb", 10.0, 24.0), 2);
        // "aa bb cc": "aa bb" fills line 1 exactly, "cc" wraps to line 2.
        assert_eq!(estimate_text_line_count("aa bb cc", 10.0, 25.0), 2);
        // Greedy packing: "a a" = 5.5+3+5.5 = 14px fits line 1 at 14px,
        // the third "a" wraps.
        assert_eq!(estimate_text_line_count("a a a", 10.0, 14.0), 2);
        // Runs of whitespace collapse to the single charged space.
        assert_eq!(estimate_text_line_count("aa   bb", 10.0, 25.0), 1);
        assert_eq!(estimate_text_line_count("  aa bb  ", 10.0, 25.0), 1);
        // CJK at 10px: char = 10px, space = 3px; word "中文" = 20px fits
        // 20px exactly, adding "中" (20+3+10) wraps.
        assert_eq!(estimate_text_line_count("\u{4E2D}\u{4E2D}", 10.0, 20.0), 1);
        assert_eq!(estimate_text_line_count("\u{4E2D}\u{4E2D} \u{4E2D}", 10.0, 20.0), 2);
        // Generous width always yields the single line.
        assert_eq!(estimate_text_line_count("one two three four", 10.0, 10_000.0), 1);
    }

    #[test]
    fn estimate_text_line_count_long_word_splits_into_ceil_chunks() {
        // "aaaa" at 10px = 22px.
        assert_eq!(estimate_text_line_count("aaaa", 10.0, 22.0), 1); // exact fit
        assert_eq!(estimate_text_line_count("aaaa", 10.0, 11.0), 2); // ceil(22/11)
        assert_eq!(estimate_text_line_count("aaaa", 10.0, 8.0), 3); // ceil(22/8)
        // Exact multiple must not gain a spurious chunk: 44px at 22px = 2.
        assert_eq!(estimate_text_line_count("aaaaaaaa", 10.0, 22.0), 2);
        // Documented interaction: the over-wide word starts a fresh line
        // when the current line holds a word. "aa" (11px) on line 1,
        // "aaaaaa" (33px) chunks over lines 2-3 at 25px => 3 lines.
        assert_eq!(estimate_text_line_count("aa aaaaaa", 10.0, 25.0), 3);
        // The last partial chunk reopens greedy packing: after "aaaa"
        // (22px) chunks to a 11px remainder at 11px... the next word
        // cannot join a full chunk line, so "b" takes its own line.
        assert_eq!(estimate_text_line_count("aaaa b", 10.0, 11.0), 3);
    }

    #[test]
    fn estimate_text_line_count_invalid_sizes_count_nonempty_as_one() {
        // Documented fallback: no usable wrap width => a single line.
        for bad_max in [0.0, -5.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(estimate_text_line_count("aa bb cc", 10.0, bad_max), 1, "max {bad_max}");
        }
        // Invalid font size => zero estimated widths => everything fits.
        for bad_font in [0.0, -5.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(estimate_text_line_count("aa bb cc", bad_font, 10.0), 1, "font {bad_font}");
        }
    }
}
