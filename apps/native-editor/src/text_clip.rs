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
//! // Inside `PreviewPane::ui` (preview.rs), after the texture is drawn (use the fitted
//! // texture rect when a frame is present, else the allocated pane rect):
//! crate::text_clip::render_preview_overlay(
//!     ui.painter(),
//!     picture_rect,
//!     &self.text_clips,
//!     self.transport.playhead_sec,
//! );
//! ```
//!
//! T529 spec names / integrator shims (this module only — `preview.rs`
//! and `app.rs` are intentionally untouched so the T523 integrator can
//! wire without conflicting with in-flight work there): the canonical
//! entry points are [`visible_text_clips`], [`render_text_overlay`],
//! [`preview_overlay_for`], and [`make_text_clip_at`]; the pre-existing
//! T512 names (`visible_clips`, `render_preview_overlay`,
//! `create_text_clip_at_playhead`) remain and delegate to the same logic.
//! `PreviewPane` currently has no text-clip field and its `ui()` does not
//! call the overlay yet. The integrator's one-call wiring (after the
//! texture/placeholder is drawn in `PreviewPane::ui`, using the fitted
//! texture rect when a frame was drawn and the pane rect otherwise) is:
//!
//! ```ignore
//! crate::text_clip::preview_overlay_for(
//!     ui.painter(),
//!     pane_rect,              // allocated picture-area rect
//!     picture_rect,           // Some(fitted_rect) if drawn, else None
//!     &self.text_clips,       // field added to PreviewPane by integrator
//!     self.transport.playhead_sec,
//! );
//! ```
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

use egui::{Align2, Color32, FontId, Painter, Pos2, Rect, Vec2};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

// ---------------------------------------------------------------------------
// Constants / defaults
// ---------------------------------------------------------------------------

/// Text created by the add-text workflow.
pub const DEFAULT_TEXT: &str = "New Title";

/// Font size (px) for a new clip; matches web `DEFAULT_TEXT_STYLE.fontSize`.
pub const DEFAULT_FONT_SIZE_PX: f32 = 48.0;

/// Duration (seconds) for a clip created at the playhead; matches the web
/// title engine's default (`duration ?? 5`).
pub const DEFAULT_DURATION_SEC: f64 = 5.0;

/// Horizontal inset from the preview edge for left/right-aligned text.
pub const PREVIEW_PADDING_PX: f32 = 16.0;

/// Background-box padding around the text (web rich-text defaults: 8x4).
pub const BG_PADDING_X_PX: f32 = 8.0;
pub const BG_PADDING_Y_PX: f32 = 4.0;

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

fn sanitize_font_size_px(size: f32) -> f32 {
    if size.is_finite() && size > 0.0 {
        size
    } else {
        DEFAULT_FONT_SIZE_PX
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

/// Visual style of a text clip: the string, its font size/color/alignment,
/// and an optional background-box color. Colors are RGBA `[f32; 4]` with
/// linear 0..=1 channels (straight alpha).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextClipStyle {
    pub text: String,
    pub font_size_px: f32,
    pub color: [f32; 4],
    pub align: TextAlign,
    /// Background box color, or `None` for no box (shadow still drawn).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bg: Option<[f32; 4]>,
}

impl Default for TextClipStyle {
    /// `"New Title"`, 48px white, centered, no background — the web title
    /// defaults, narrowed to this native style struct.
    fn default() -> Self {
        Self {
            text: DEFAULT_TEXT.to_string(),
            font_size_px: DEFAULT_FONT_SIZE_PX,
            color: [1.0, 1.0, 1.0, 1.0],
            align: TextAlign::Center,
            bg: None,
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

    /// egui font for this style; the size falls back to
    /// [`DEFAULT_FONT_SIZE_PX`] when non-finite or non-positive.
    pub fn font_id(&self) -> FontId {
        FontId::proportional(sanitize_font_size_px(self.font_size_px))
    }

    pub fn color32(&self) -> Color32 {
        color32_from_rgba(self.color)
    }

    pub fn bg_color32(&self) -> Option<Color32> {
        self.bg.map(color32_from_rgba)
    }

    /// Pure layout: where this style's text (and background box) lands
    /// inside `preview`, given the already-measured `text_size`.
    ///
    /// Text is vertically centered in the preview; horizontally it follows
    /// `align` with a [`PREVIEW_PADDING_PX`] inset for left/right. Oversized
    /// text is clamped into the padded preview rather than overflowing it.
    /// The background rect is the text rect expanded by the bg padding and
    /// intersected with the preview so it never paints outside the picture.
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
    /// Anchor point + alignment for `Painter::text`-style painting of lines
    /// laid out from `text_rect.min()` equivalence: painting a galley whose
    /// size is `text_size` with `anchor` at `anchor_pos` lands it exactly
    /// on `text_rect` (before any stacking translation).
    pub anchor: Align2,
    pub anchor_pos: Pos2,
}

impl TextLayout {
    /// Shift the whole layout (used to stack multiple visible clips).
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
    let width = if text_size.x.is_finite() && text_size.x > 0.0 {
        text_size.x
    } else {
        0.0
    };
    let height = if text_size.y.is_finite() && text_size.y > 0.0 {
        text_size.y
    } else {
        font_size
    };

    let center = preview.center();
    // Anchor point: horizontally by alignment (inset from the padded edge),
    // vertically centered.
    let anchor_pos = match style.align {
        TextAlign::Left => Pos2::new(preview.left() + PREVIEW_PADDING_PX, center.y),
        TextAlign::Center => center,
        TextAlign::Right => Pos2::new(preview.right() - PREVIEW_PADDING_PX, center.y),
    };
    let anchor = style.align.anchor2();

    // Text rect from the anchor, then clamped into the padded preview so
    // oversized text starts at the inset instead of overflowing.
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
    let min_x = preview.left() + PREVIEW_PADDING_PX;
    let max_left = (preview.right() - PREVIEW_PADDING_PX - width).max(min_x);
    text_rect.min.x = text_rect.min.x.clamp(min_x, max_left);
    text_rect.max.x = text_rect.min.x + width;

    // Re-derive the anchor point from the (possibly clamped) rect so the
    // invariant "anchor + size == text_rect" always holds.
    let anchor_pos = Pos2::new(
        match style.align {
            TextAlign::Left => text_rect.left(),
            TextAlign::Center => text_rect.center().x,
            TextAlign::Right => text_rect.right(),
        },
        center.y,
    );

    let bg_rect = text_rect
        .expand2(Vec2::new(BG_PADDING_X_PX, BG_PADDING_Y_PX))
        .intersect(preview);

    TextLayout {
        font_id: FontId::proportional(font_size),
        text_rect,
        bg_rect,
        anchor,
        anchor_pos,
    }
}

// ---------------------------------------------------------------------------
// Clip + visibility (pure)
// ---------------------------------------------------------------------------

/// A native text clip on the timeline: placement plus style.
///
/// Distinct from `model::TextClip` (the project-file mirror); see the
/// module docs. Times are seconds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextClip {
    pub id: String,
    pub start_time: f64,
    pub duration: f64,
    pub style: TextClipStyle,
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
        }
    }

    pub fn end_time(&self) -> f64 {
        self.start_time + self.duration
    }

    /// Half-open visibility: visible at `start_time`, gone at `end_time`.
    /// Non-finite times/durations (or a non-positive duration) are never
    /// visible.
    pub fn is_visible_at(&self, time_sec: f64) -> bool {
        time_sec.is_finite()
            && self.start_time.is_finite()
            && self.duration.is_finite()
            && self.duration > 0.0
            && time_sec >= self.start_time
            && time_sec < self.end_time()
    }
}

/// The clips visible at `time_sec`, in slice order. Pure.
pub fn visible_clips<'a>(clips: &'a [TextClip], time_sec: f64) -> Vec<&'a TextClip> {
    clips
        .iter()
        .filter(|clip| clip.is_visible_at(time_sec))
        .collect()
}

/// T529 spec name for [`visible_clips`]: the clips visible at the
/// playhead, in slice order. Pure filter — a clip is visible iff
/// `start_time <= playhead_sec < start_time + duration` (half-open:
/// visible at its start instant, gone at its end instant; non-finite
/// playhead/clip times and non-positive durations are never visible).
pub fn visible_text_clips<'a>(
    clips: &'a [TextClip],
    playhead_sec: f64,
) -> Vec<&'a TextClip> {
    visible_clips(clips, playhead_sec)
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
            .map(|clip| clip.end_time())
            .filter(|end| end.is_finite() && *end > start)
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

/// Next unused `"text-N"` id for `existing` (`"text-1"` when empty). Pure.
pub fn next_text_clip_id(existing: &[TextClip]) -> String {
    let mut n = existing.len() + 1;
    loop {
        let candidate = format!("text-{n}");
        if !existing.iter().any(|clip| clip.id == candidate) {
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
// Preview overlay painting
// ---------------------------------------------------------------------------

/// Draw every clip visible at `time_sec` over the preview `rect`: optional
/// background box, then text with a drop shadow.
///
/// `clips` is expected to be pre-filtered with [`visible_clips`] (matching
/// the playhead), but each clip is re-checked against `time_sec` here so
/// passing the full list is equally correct. Empty/whitespace-only text is
/// skipped. Multiple visible clips are stacked as a vertically-centered
/// block (each individually laid out by [`TextClipStyle::layout`], then
/// translated by the stack offset).
///
/// Call-site (T502 `preview.rs`): paint after the frame texture, over the
/// fitted picture rect; see the module docs.
pub fn render_preview_overlay(painter: &Painter, rect: Rect, clips: &[TextClip], time_sec: f64) {
    // Measure + lay out first so the stack can be centered as a block.
    let wrap_width = (rect.width() - 2.0 * PREVIEW_PADDING_PX).max(1.0);
    let mut items: Vec<(Arc<egui::Galley>, TextLayout, Color32, Option<Color32>)> = Vec::new();
    for clip in visible_clips(clips, time_sec) {
        if clip.style.text.trim().is_empty() {
            continue;
        }
        let font_id = clip.style.font_id();
        // Lay out uncolored (PLACEHOLDER) so the same galley can be painted
        // twice with different colors: shadow, then real text.
        let galley = painter.layout(
            clip.style.text.clone(),
            font_id,
            Color32::PLACEHOLDER,
            wrap_width,
        );
        let layout = clip.style.layout(rect, galley.rect.size());
        items.push((galley, layout, clip.style.color32(), clip.style.bg_color32()));
    }
    if items.is_empty() {
        return;
    }

    // Stack offsets: each clip is laid out centered on its own; translate
    // so the whole block (heights + gaps) is centered on the preview.
    let total_height: f32 = items.iter().map(|(_, l, _, _)| l.text_rect.height()).sum::<f32>()
        + STACK_GAP_PX * (items.len() - 1) as f32;
    let mut preceding = 0.0_f32; // heights + gaps of clips above this one
    for (galley, layout, color, bg) in items {
        let height = layout.text_rect.height();
        let dy = preceding - (total_height - height) / 2.0;
        preceding += height + STACK_GAP_PX;
        let layout = layout.translated(Vec2::new(0.0, dy));

        if let Some(bg) = bg {
            // `4.0` rounding mirrors preview.rs's rect_filled call.
            painter.rect_filled(layout.bg_rect, 4.0, bg);
        }
        let shadow_offset = (layout.font_id.size * 0.04).clamp(1.0, 3.0);
        let origin = layout.text_rect.min;
        painter.galley(
            origin + Vec2::new(shadow_offset, shadow_offset),
            galley.clone(),
            SHADOW_COLOR,
        );
        painter.galley(origin, galley, color);
    }
}

/// T529 spec name for [`render_preview_overlay`]: draw every clip visible
/// at `playhead_sec` over `rect`. See that function for stacking,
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
/// `pane_rect`. Pure.
pub fn overlay_rect_for(pane_rect: Rect, picture_rect: Option<Rect>) -> Rect {
    picture_rect.unwrap_or(pane_rect)
}

/// Integrator entry point (T529) for painting text over the preview pane:
/// resolves [`overlay_rect_for`] and delegates to [`render_text_overlay`].
///
/// Not yet called from `preview.rs` (confined to this module; the T523
/// integrator owns that wiring). Intended call site — after the texture
/// (or placeholder) is drawn in `PreviewPane::ui`, passing the fitted
/// texture rect as `picture_rect` when a frame was drawn and `None`
/// otherwise:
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
        assert_eq!(style.color, [1.0, 1.0, 1.0, 1.0]);
        assert_eq!(style.align, TextAlign::Center);
        assert_eq!(style.bg, None);
    }

    #[test]
    fn font_id_sanitizes_bad_sizes() {
        for bad in [0.0, -12.0, f32::NAN, f32::INFINITY] {
            let style = TextClipStyle {
                font_size_px: bad,
                ..TextClipStyle::default()
            };
            assert_eq!(style.font_id(), FontId::proportional(DEFAULT_FONT_SIZE_PX));
        }
        let style = TextClipStyle {
            font_size_px: 24.0,
            ..TextClipStyle::default()
        };
        assert_eq!(style.font_id(), FontId::proportional(24.0));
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
        let layout = TextClipStyle::default().layout(preview(), Vec2::new(2000.0, 50.0));
        assert_eq!(layout.text_rect.left(), PREVIEW_PADDING_PX);
        assert!(layout.text_rect.left() >= preview().left());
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
        };
        assert!(!raw.is_visible_at(0.0));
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
        }];
        assert!(visible_text_clips(&raw, 0.0).is_empty());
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
            color: [1.0, 0.8, 0.0, 1.0],
            align: TextAlign::Left,
            bg: Some([0.0, 0.0, 0.0, 0.5]),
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
        let gappy = vec![clip("text-2", 0.0, 1.0)];
        assert_eq!(next_text_clip_id(&gappy), "text-3");
    }

    #[test]
    fn overlay_rect_for_prefers_fitted_picture_rect_else_pane_rect() {
        let pane = preview();
        let fitted = Rect::from_min_max(Pos2::new(100.0, 20.0), Pos2::new(700.0, 430.0));
        assert_eq!(overlay_rect_for(pane, Some(fitted)), fitted);
        assert_eq!(overlay_rect_for(pane, None), pane);
    }

    #[test]
    fn clip_and_style_serde_round_trip() {
        let mut style = TextClipStyle::default();
        style.bg = Some([0.0, 0.0, 0.0, 0.5]);
        let c = TextClip::new("t1", 1.5, 4.0, style);
        let json = serde_json::to_string(&c).expect("serialize");
        let back: TextClip = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back, c);
    }
}
