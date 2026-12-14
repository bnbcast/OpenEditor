//! Native inspector panel prototype (T509).
//!
//! Shows the selected clip's properties and two-way binds them to a
//! [`ClipPropsView`] passed as `&mut`: edits mutate the struct in place and
//! emit no side effects (no events, persistence, or rendering changes).
//!
//! [`ClipPropsView`] is defined locally in this module as a standalone view
//! struct (the T500 model has since landed as [`crate::model`]). The
//! `from_model_clip*` / `apply_to_model_clip` adapters on [`ClipPropsView`]
//! bind the view to [`crate::model::Clip`] without replacing the standalone
//! struct or its widgets-facing API.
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

use crate::model;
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
/// Minimum clip stereo pan (hard left).
pub const MIN_PAN: f32 = -1.0;
/// Maximum clip stereo pan (hard right).
pub const MAX_PAN: f32 = 1.0;
/// Default clip stereo pan (center).
pub const DEFAULT_PAN: f32 = 0.0;
/// Minimum text font size, in px (matches the web Text section's size
/// input minimum).
pub const MIN_FONT_SIZE: f32 = 8.0;
/// Maximum text font size, in px (matches the web Text section's size
/// input maximum).
pub const MAX_FONT_SIZE: f32 = 500.0;
/// Default text font size, in px (web `DEFAULT_TEXT_STYLE.fontSize` /
/// native `text_clip::DEFAULT_FONT_SIZE_PX`).
pub const DEFAULT_FONT_SIZE: f32 = 48.0;
/// Default text alignment (web `DEFAULT_TEXT_STYLE.textAlign`).
pub const DEFAULT_ALIGN: &str = "center";
/// Minimum stabilization smoothness.
pub const MIN_SMOOTHNESS: f32 = 0.0;
/// Maximum stabilization smoothness.
pub const MAX_SMOOTHNESS: f32 = 1.0;
/// Default stabilization smoothness (midpoint of `0..=1`).
pub const DEFAULT_SMOOTHNESS: f32 = 0.5;
/// Honest availability note shown in the stabilization section: the native
/// build has no stabilization analysis yet, so toggling or adjusting the
/// settings below stores view state only and runs no processing.
pub const STABILIZATION_UNAVAILABLE_NOTE: &str = "Analysis not available in native build yet";
/// Honest availability note shown in the audio section: `model::Clip` has
/// no scalar pan or muted field (see [`ClipPropsView::pan`]), so editing
/// pan/mute below stores view state only — it is not saved to the clip
/// model. Clip `volume`, by contrast, is model-backed.
pub const PAN_MUTE_VIEW_ONLY_NOTE: &str =
    "Pan/Mute are view-only — not saved to the clip model yet";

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

/// Multiplicative alpha factor for a clip's `blend_opacity`.
///
/// TS ground truth: `blendOpacity` is stored on a `0..100` scale and the
/// renderers apply `clamp(blendOpacity / 100, 0, 1)` on top of
/// `transform.opacity` (`packages/core/src/video/video-engine.ts`,
/// `packages/core/src/graphics/blend-opacity.ts`). An absent or
/// non-finite value is neutral (`1.0`), mirroring TS.
fn blend_opacity_factor(blend_opacity: Option<f64>) -> f64 {
    match blend_opacity {
        Some(value) if value.is_finite() => (value / 100.0).clamp(0.0, 1.0),
        _ => 1.0,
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

/// Clamp a stereo pan into `-1..=1` (`-1` hard left, `1` hard right).
///
/// Non-finite input falls back to center ([`DEFAULT_PAN`], `0.0`).
pub fn clamp_pan(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(MIN_PAN, MAX_PAN)
    } else {
        DEFAULT_PAN
    }
}

/// Format a stereo pan for display: `"Center"` at (or rounding to) `0`,
/// otherwise `"L<percent>"` / `"R<percent>"` — e.g. `pan_label(-0.5)` is
/// `"L50"`, `pan_label(0.3)` is `"R30"`, `pan_label(0.0)` is `"Center"`.
///
/// The input is sanitized first (see [`clamp_pan`]): out-of-range values
/// saturate at `L100`/`R100` and non-finite input is `"Center"`. The
/// percent is `abs(pan) * 100` rounded to the nearest integer, so values
/// within half a percent of center also read `"Center"`.
pub fn pan_label(pan: f32) -> String {
    let pan = clamp_pan(pan);
    let percent = (pan.abs() * 100.0).round() as i64;
    if percent == 0 {
        "Center".to_string()
    } else if pan < 0.0 {
        format!("L{percent}")
    } else {
        format!("R{percent}")
    }
}

/// Clamp stabilization smoothness into `0..=1`.
///
/// Non-finite input falls back to the neutral [`DEFAULT_SMOOTHNESS`].
pub fn clamp_smoothness(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(MIN_SMOOTHNESS, MAX_SMOOTHNESS)
    } else {
        DEFAULT_SMOOTHNESS
    }
}

/// Clamp a text font size into `8..=500` px.
///
/// Non-finite input falls back to [`DEFAULT_FONT_SIZE`] (`48.0`).
pub fn clamp_font_size(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(MIN_FONT_SIZE, MAX_FONT_SIZE)
    } else {
        DEFAULT_FONT_SIZE
    }
}

/// Sanitize a text alignment string to one of the segmented-button values
/// `"left" | "center" | "right"`.
///
/// Surrounding whitespace and case are normalized first. Anything else —
/// including values the native three-button alignment control cannot
/// represent, such as `"justify"` (which `app.rs` maps to center when
/// loading a model text clip) — falls back to [`DEFAULT_ALIGN`].
pub fn sanitize_align(align: &str) -> String {
    match align.trim().to_ascii_lowercase().as_str() {
        "left" => "left".to_string(),
        "right" => "right".to_string(),
        _ => DEFAULT_ALIGN.to_string(),
    }
}

/// Clamp one RGBA channel into `0..=1`; non-finite input falls back to
/// `fallback` (0 for color channels, 1 for alpha — see
/// [`clamp_rgba`]).
fn clamp_color_channel(value: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        fallback
    }
}

/// Sanitize an RGBA color (`0..=1` per channel): every channel is clamped
/// into range, with non-finite color channels falling back to `0.0` and a
/// non-finite alpha falling back to opaque (`1.0`).
fn clamp_rgba(rgba: [f32; 4]) -> [f32; 4] {
    [
        clamp_color_channel(rgba[0], 0.0),
        clamp_color_channel(rgba[1], 0.0),
        clamp_color_channel(rgba[2], 0.0),
        clamp_color_channel(rgba[3], 1.0),
    ]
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
    /// Whether this kind is an audio clip (kind identity; see
    /// [`has_audio`](Self::has_audio) for the audio-section gate).
    pub fn is_audio(self) -> bool {
        matches!(self, Self::Audio)
    }

    /// Whether this kind can carry audible audio (shows the Audio
    /// section): audio clips, and video clips, whose sound rides on the
    /// same unified `model::Clip` (its `volume` field). Image and text
    /// clips carry no audio and do not show the section.
    pub fn has_audio(self) -> bool {
        matches!(self, Self::Audio | Self::Video)
    }

    /// Whether this kind is motion video (shows the stabilization section).
    pub fn is_video(self) -> bool {
        matches!(self, Self::Video)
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

/// Resolve a clip kind from the referenced media item's type
/// (`Clip.media_id` -> `MediaItem.media_type` context).
impl From<model::MediaType> for ClipKind {
    fn from(media_type: model::MediaType) -> Self {
        match media_type {
            model::MediaType::Video => Self::Video,
            model::MediaType::Audio => Self::Audio,
            model::MediaType::Image => Self::Image,
        }
    }
}

/// Resolve a clip kind from the owning track's type (track context).
///
/// `TrackType::Graphics` (shape/SVG/sticker clips) has no dedicated
/// inspector kind; it maps to [`ClipKind::Image`] as the closest visual,
/// non-text kind.
impl From<model::TrackType> for ClipKind {
    fn from(track_type: model::TrackType) -> Self {
        match track_type {
            model::TrackType::Video => Self::Video,
            model::TrackType::Audio => Self::Audio,
            model::TrackType::Image => Self::Image,
            model::TrackType::Text => Self::Text,
            model::TrackType::Graphics => Self::Image,
        }
    }
}

/// Stabilization settings for a clip, as shown in the inspector.
///
/// View state only: the native build has no stabilization analysis yet
/// (see [`STABILIZATION_UNAVAILABLE_NOTE`]), so mutating this struct runs
/// no analysis or rendering processing. `model::Clip::stabilization` is
/// still an untyped `Option<Value>` ("not yet ported" in `model.rs`), so
/// this state is not read from or written to the model clip — see
/// [`ClipPropsView::from_model_clip_with_context`] and
/// [`ClipPropsView::apply_to_model_clip`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StabilizationState {
    /// Whether stabilization is enabled (preference only; no analysis runs).
    pub enabled: bool,
    /// Smoothing amount, clamped to `0..=1` by [`sanitize`](Self::sanitize).
    pub smoothness: f32,
}

impl StabilizationState {
    /// Create a state, clamping `smoothness` into `0..=1`.
    pub fn new(enabled: bool, smoothness: f32) -> Self {
        let mut state = Self { enabled, smoothness };
        state.sanitize();
        state
    }

    /// Clamp `smoothness` into `0..=1` in place.
    ///
    /// Non-finite input falls back to [`DEFAULT_SMOOTHNESS`]; `enabled` is
    /// left untouched.
    pub fn sanitize(&mut self) {
        self.smoothness = clamp_smoothness(self.smoothness);
    }
}

impl Default for StabilizationState {
    fn default() -> Self {
        Self {
            enabled: false,
            smoothness: DEFAULT_SMOOTHNESS,
        }
    }
}

/// Editable properties of the selected clip, as shown in the inspector.
///
/// Standalone view struct for the inspector widgets; bind it to the
/// landed model type with [`ClipPropsView::from_model_clip`] /
/// [`ClipPropsView::apply_to_model_clip`].
#[derive(Clone, Debug, PartialEq)]
pub struct ClipPropsView {
    /// Clip display name.
    pub name: String,
    /// Clip kind; gates the audio-section and text-content controls.
    pub kind: ClipKind,
    /// Horizontal position on the canvas.
    pub position_x: f32,
    /// Vertical position on the canvas.
    pub position_y: f32,
    /// Clip scale in percent, clamped to `10..=400`.
    pub scale_percent: f32,
    /// Clip rotation in degrees, clamped to `-180..=180`.
    pub rotation_degrees: f32,
    /// Effective (rendered) clip opacity, clamped to `0..=1`: the product
    /// of `transform.opacity` and the `blend_opacity / 100` factor. See
    /// [`from_model_clip_with_context`](Self::from_model_clip_with_context)
    /// and [`apply_to_model_clip`](Self::apply_to_model_clip).
    pub opacity: f32,
    /// Clip volume (linear gain, `0..=1`); only meaningful for kinds that
    /// carry audio (see [`ClipKind::has_audio`]). Model-backed
    /// (`model::Clip::volume`); muting (below) disables this slider in the
    /// UI but never zeroes the stored value.
    pub volume: f32,
    /// Clip stereo pan, clamped to `-1..=1` (see [`clamp_pan`]); only
    /// meaningful for kinds that carry audio.
    ///
    /// View-only: `model::Clip` has no scalar pan field — its
    /// `surround_pan` is an untyped, not-yet-ported `Option<Value>` and
    /// `automation.pan` is a time-varying lane, not a scalar position —
    /// so this is neither read from nor written to the model clip (see
    /// [`from_model_clip_with_context`](Self::from_model_clip_with_context)
    /// and [`apply_to_model_clip`](Self::apply_to_model_clip)): it resets
    /// to center when the view is rebuilt and is lost on save.
    pub pan: f32,
    /// Whether the clip is muted in the inspector; only meaningful for
    /// kinds that carry audio.
    ///
    /// View-only: `model::Clip` has no muted field (`Track::muted` is
    /// track-level, not per-clip), so this is neither read from nor
    /// written to the model clip and is lost on save, exactly like
    /// [`pan`](Self::pan). While set, the volume slider is disabled but
    /// the stored `volume` is preserved untouched.
    pub muted: bool,
    /// Text content; only meaningful for text clips.
    pub text_content: String,
    /// Stabilization settings; only meaningful for video clips. View-only
    /// (see [`StabilizationState`]): no analysis runs in the native build.
    pub stabilization: StabilizationState,
    /// Text font size in px, clamped to `8..=500`; only meaningful for
    /// text clips. Maps to `model::TextStyle::font_size` /
    /// `text_clip::TextClipStyle::font_size_px` at the app boundary.
    pub font_size: f32,
    /// Horizontal text alignment: `"left" | "center" | "right"`, sanitized
    /// by [`sanitize_align`] (anything else falls back to `"center"`); only
    /// meaningful for text clips. Maps to `model::TextStyle::text_align`.
    pub align: String,
    /// Whether a background box is shown behind the text; only meaningful
    /// for text clips. When `false`, the text has no background box
    /// (`model::TextStyle::background_color` is transparent / the native
    /// style's `bg` is `None`).
    pub show_background: bool,
    /// Background-box color as RGBA (`0..=1` per channel, straight alpha);
    /// only meaningful for text clips while `show_background` is set.
    /// Maps to `text_clip::TextClipStyle::bg`.
    pub background_color: [f32; 4],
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
            pan: DEFAULT_PAN,
            muted: false,
            text_content: String::new(),
            stabilization: StabilizationState::default(),
            font_size: DEFAULT_FONT_SIZE,
            align: DEFAULT_ALIGN.to_string(),
            show_background: false,
            background_color: [0.0, 0.0, 0.0, 1.0],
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
        self.pan = clamp_pan(self.pan);
        self.stabilization.sanitize();
        self.font_size = clamp_font_size(self.font_size);
        let align = sanitize_align(&self.align);
        self.align = align;
        self.background_color = clamp_rgba(self.background_color);
    }

    /// Background-box color for a text clip: `Some(background_color)`
    /// (channels clamped to `0..=1`, exactly as in
    /// [`sanitize`](Self::sanitize)) while `show_background` is set, or
    /// `None` for no background box. This is the value to write into
    /// `text_clip::TextClipStyle::bg` at the app boundary.
    pub fn background_color_rgba(&self) -> Option<[f32; 4]> {
        if self.show_background {
            Some(clamp_rgba(self.background_color))
        } else {
            None
        }
    }

    /// Build a view from a model clip.
    ///
    /// [`model::Clip`] has no `name`, kind, or text field — the name and
    /// kind live on the referenced `MediaItem` (resolved via `media_id`)
    /// or its track, and text content lives on the separate
    /// [`model::TextClip`]. This convenience form therefore uses
    /// `clip.media_id` as the display name and defaults `kind` to
    /// [`ClipKind::Video`]; prefer
    /// [`from_model_clip_with_context`](Self::from_model_clip_with_context)
    /// when the caller has resolved that context.
    ///
    /// Field mapping (see [`apply_to_model_clip`](Self::apply_to_model_clip)
    /// for write-back): `position_x`/`position_y` from
    /// `transform.position.x`/`.y`, `scale_percent` from
    /// `transform.scale.x * 100` (percent; `scale.y` has no view field),
    /// `rotation_degrees` from `transform.rotation`, `opacity` as the
    /// effective rendered opacity
    /// `transform.opacity * (blend_opacity / 100)` — `blend_opacity` is
    /// on TS's `0..100` scale, absent/non-finite counts as a factor of
    /// `1.0`, and the factor is clamped to `0..=1` — and `volume` from
    /// `clip.volume`. `pan`/`muted` start from their neutral defaults
    /// (center, unmuted) because `model::Clip` has no scalar pan or
    /// muted field to read (see [`pan`](Self::pan) /
    /// [`muted`](Self::muted)). `stabilization` likewise starts from its
    /// neutral default because `model::Clip::stabilization` is not yet
    /// ported (see [`StabilizationState`]). Bounded fields are clamped by
    /// [`sanitize`](Self::sanitize).
    pub fn from_model_clip(clip: &model::Clip) -> Self {
        Self::from_model_clip_with_kind(clip, ClipKind::Video)
    }

    /// Build a view from a model clip with an explicit kind context.
    ///
    /// Use this when the kind was resolved from the media item
    /// (`clip.media_id` -> `MediaItem.media_type`, see
    /// `ClipKind::from(model::MediaType)`) or from the owning track
    /// (`model::TrackType`). The name falls back to `clip.media_id`.
    pub fn from_model_clip_with_kind(clip: &model::Clip, kind: ClipKind) -> Self {
        Self::from_model_clip_with_context(clip, kind, clip.media_id.clone())
    }

    /// Build a view from a model clip with explicit kind and name context.
    ///
    /// `name` should be the referenced media item's name when the caller
    /// has resolved `clip.media_id`; `text_content` is left empty because
    /// [`model::Clip`] carries no text (see [`model::TextClip`]), and the
    /// remaining text fields (`font_size`, `align`, `show_background`,
    /// `background_color`) likewise start from their neutral defaults.
    pub fn from_model_clip_with_context(
        clip: &model::Clip,
        kind: ClipKind,
        name: impl Into<String>,
    ) -> Self {
        // Effective rendered opacity: TS multiplies `transform.opacity`
        // by the `blend_opacity / 100` factor (see `blend_opacity_factor`).
        let opacity = clip.transform.opacity * blend_opacity_factor(clip.blend_opacity);
        let mut view = Self {
            name: name.into(),
            kind,
            position_x: clip.transform.position.x as f32,
            position_y: clip.transform.position.y as f32,
            scale_percent: clip.transform.scale.x as f32 * 100.0,
            rotation_degrees: clip.transform.rotation as f32,
            opacity: opacity as f32,
            volume: clip.volume as f32,
            // `model::Clip` has no scalar `pan`/`muted` to read:
            // `surround_pan` is an untyped, not-yet-ported
            // `Option<Value>` (preserved untouched on write-back, never
            // guessed at), `automation.pan` is a time-varying lane, and
            // `muted` exists only track-level (`Track::muted`). Both
            // view fields therefore start neutral (center, unmuted).
            pan: DEFAULT_PAN,
            muted: false,
            text_content: String::new(),
            // `model::Clip::stabilization` is an untyped `Option<Value>`
            // that is not yet ported, so the view starts from the neutral
            // default instead of guessing a mapping (see
            // `StabilizationState`).
            stabilization: StabilizationState::default(),
            // `model::Clip` carries no text style either (that lives on
            // the separate `model::TextClip`), so the text fields start
            // from their neutral defaults (`48px`, centered, no
            // background) — callers with a resolved text clip overwrite
            // them, as `app.rs` does for `text_content`.
            font_size: DEFAULT_FONT_SIZE,
            align: DEFAULT_ALIGN.to_string(),
            show_background: false,
            background_color: [0.0, 0.0, 0.0, 1.0],
        };
        view.sanitize();
        view
    }

    /// Write this view's editable fields back into a model clip.
    ///
    /// Writes `clip.volume` and the `transform` fields
    /// `position.x`/`.y`, `scale.x`/`.y` (the single `scale_percent`
    /// applied uniformly, divided by 100), `rotation`, and `opacity`.
    /// Values are clamped exactly as in [`sanitize`](Self::sanitize)
    /// without mutating `self`.
    ///
    /// Opacity: `clip.blend_opacity` is preserved untouched — it stays
    /// on TS's `0..100` scale (or `None`), because TS consumers render
    /// `transform.opacity * blend_opacity / 100`, so writing the view's
    /// `0..=1` opacity into both fields would double-apply it. Instead
    /// `transform.opacity = view_opacity / factor`, where `factor` is
    /// the clamped `blend_opacity / 100` (or `1.0` when absent), clamped
    /// to `0..=1`. Two consequences: if `factor < 1` and the view opacity
    /// exceeds it, `transform.opacity` saturates at `1.0` and the
    /// achievable effective opacity maxes out at `factor`; if
    /// `factor == 0` (`blend_opacity` of `0`, clamped from below) the
    /// clip renders always transparent, so `transform.opacity` is left
    /// unchanged and this slider is effectively inert until the blend
    /// opacity is raised elsewhere.
    ///
    /// Pan/mute similarly have no model-clip field to write to:
    /// `model::Clip` has no scalar pan (`surround_pan` is an untyped,
    /// not-yet-ported `Option<Value>`; `automation.pan` is a lane) and
    /// no per-clip `muted` (`Track::muted` is track-level), so `pan` and
    /// `muted` are view-only here — they are not written anywhere, the
    /// model's `surround_pan`/`automation` are preserved untouched, and
    /// rebuilding the view from a model clip resets them (they are lost
    /// on save). Muting never zeroes `clip.volume`: the edited volume
    /// is written as-is (the UI merely disables the volume slider while
    /// muted).
    ///
    /// `name`, `kind`, and the text fields (`text_content`, `font_size`,
    /// `align`, `show_background`, `background_color`) have no
    /// [`model::Clip`] field to write to (name/kind come from the
    /// media/track context, text style lives on [`model::TextClip`] /
    /// its `TextStyle`), so they are view-only here.
    /// `stabilization` is likewise view-only for now:
    /// `model::Clip::stabilization` is an untyped `Option<Value>` that
    /// is not yet ported, so it is preserved untouched rather than
    /// guessed at (and no analysis runs — see
    /// [`STABILIZATION_UNAVAILABLE_NOTE`]). All other model fields
    /// (identity, timing, effects, anchor, ...) are left untouched.
    pub fn apply_to_model_clip(&self, clip: &mut model::Clip) {
        let position_x = if self.position_x.is_finite() {
            self.position_x
        } else {
            0.0
        };
        let position_y = if self.position_y.is_finite() {
            self.position_y
        } else {
            0.0
        };
        let scale = clamp_scale_percent(self.scale_percent) / 100.0;
        let opacity = clamp_opacity(self.opacity);

        // Written even while `muted`: mute is view-only state and must
        // not destroy the stored volume (the slider is only disabled).
        clip.volume = clamp_volume(self.volume) as f64;
        // `clip.blend_opacity` is deliberately not written: TS applies it
        // (on its 0..100 scale) on top of `transform.opacity`, so only
        // `transform.opacity` is back-solved from the view's effective
        // opacity. A zero factor renders always transparent regardless of
        // `transform.opacity`; leave it unchanged (slider inert).
        let factor = blend_opacity_factor(clip.blend_opacity);
        if factor > 0.0 {
            clip.transform.opacity = (opacity as f64 / factor).clamp(0.0, 1.0);
        }
        clip.transform.position.x = position_x as f64;
        clip.transform.position.y = position_y as f64;
        clip.transform.scale.x = scale as f64;
        clip.transform.scale.y = scale as f64;
        clip.transform.rotation = clamp_rotation_degrees(self.rotation_degrees) as f64;
    }
}

impl Default for ClipPropsView {
    fn default() -> Self {
        Self::new(ClipKind::Video, String::new())
    }
}

/// Render the stabilization section into an existing `ui`.
///
/// Shows the `enabled` toggle and the `smoothness` slider (in `0..=1`,
/// displayed as a percentage, inert while disabled) bound to
/// `stabilization`, which is sanitized first. This is honest placeholder
/// state only: the native build has no stabilization analysis yet, so the
/// section always shows [`STABILIZATION_UNAVAILABLE_NOTE`] and editing the
/// controls runs no analysis or processing — there is deliberately no
/// "Analyse" button, progress, or applied-result affordance here.
pub fn render_stabilization_section(
    ui: &mut egui::Ui,
    stabilization: &mut StabilizationState,
) {
    stabilization.sanitize();

    let _ = egui::CollapsingHeader::new("Stabilization")
        .default_open(true)
        .show(ui, |ui| {
            ui.checkbox(&mut stabilization.enabled, "Enabled");
            ui.add_enabled(
                stabilization.enabled,
                Slider::new(
                    &mut stabilization.smoothness,
                    MIN_SMOOTHNESS..=MAX_SMOOTHNESS,
                )
                .text("Smoothness")
                .clamping(egui::SliderClamping::Always)
                .custom_formatter(|v, _| format!("{:.0}%", v * 100.0)),
            );
            ui.label(STABILIZATION_UNAVAILABLE_NOTE);
        });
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
                                    .clamping(egui::SliderClamping::Always)
                                    .custom_formatter(|v, _| format!("{v:.0}%")),
                                );
                                ui.end_row();

                                ui.label("Rotation");
                                ui.add(
                                    Slider::new(
                                        &mut clip.rotation_degrees,
                                        MIN_ROTATION_DEGREES..=MAX_ROTATION_DEGREES,
                                    )
                                    .clamping(egui::SliderClamping::Always)
                                    .custom_formatter(|v, _| format!("{v:.0}°")),
                                );
                                ui.end_row();

                                ui.label("Opacity");
                                ui.add(
                                    Slider::new(
                                        &mut clip.opacity,
                                        MIN_OPACITY..=MAX_OPACITY,
                                    )
                                    .clamping(egui::SliderClamping::Always)
                                    .custom_formatter(|v, _| format!("{:.0}%", v * 100.0)),
                                );
                                ui.end_row();
                            });
                    });
                ui.add_space(8.0);
            }

            // Stabilization (video clips only; placeholder state — no
            // analysis runs in the native build yet, see the section).
            if clip.kind.is_video() {
                render_stabilization_section(ui, &mut clip.stabilization);
                ui.add_space(8.0);
            }

            // Audio (audio and video clips: both can carry sound on the
            // unified model clip; image/text clips have none).
            if clip.kind.has_audio() {
                let _ = egui::CollapsingHeader::new("Audio")
                    .default_open(true)
                    .show(ui, |ui| {
                        ui.checkbox(&mut clip.muted, "Mute");
                        // While muted the volume slider is disabled (but
                        // its stored value is preserved, never zeroed).
                        ui.add_enabled(
                            !clip.muted,
                            Slider::new(&mut clip.volume, MIN_VOLUME..=MAX_VOLUME)
                                .text("Volume")
                                .clamping(egui::SliderClamping::Always)
                                .custom_formatter(|v, _| format!("{:.0}%", v * 100.0)),
                        );
                        if clip.muted {
                            ui.label("Volume disabled while muted");
                        }
                        ui.add(
                            Slider::new(&mut clip.pan, MIN_PAN..=MAX_PAN)
                                .text("Pan")
                                .clamping(egui::SliderClamping::Always)
                                .custom_formatter(|v, _| pan_label(v as f32)),
                        );
                        ui.label(PAN_MUTE_VIEW_ONLY_NOTE);
                    });
                ui.add_space(8.0);
            }

            // Text (text clips only).
            if clip.kind.is_text() {
                let _ = egui::CollapsingHeader::new("Text")
                    .default_open(true)
                    .show(ui, |ui| {
                        ui.label("Text content");
                        ui.add(
                            TextEdit::multiline(&mut clip.text_content)
                                .hint_text("Clip text")
                                .desired_rows(3)
                                .desired_width(ui.available_width()),
                        );
                        ui.add_space(4.0);

                        ui.add(
                            Slider::new(
                                &mut clip.font_size,
                                MIN_FONT_SIZE..=MAX_FONT_SIZE,
                            )
                            .text("Font size")
                            .clamping(egui::SliderClamping::Always)
                            .custom_formatter(|v, _| format!("{v:.0}px")),
                        );

                        // Alignment segmented buttons; `align` is stored
                        // as `"left" | "center" | "right"` (sanitized to
                        // `"center"` for anything else).
                        ui.horizontal(|ui| {
                            ui.label("Align");
                            for (value, label) in
                                [("left", "Left"), ("center", "Center"), ("right", "Right")]
                            {
                                if ui.selectable_label(clip.align == value, label).clicked() {
                                    clip.align = value.to_string();
                                }
                            }
                        });

                        ui.checkbox(&mut clip.show_background, "Background");
                        if clip.show_background {
                            ui.horizontal(|ui| {
                                ui.label("Background color");
                                let mut bg =
                                    crate::text_clip::color32_from_rgba(clip.background_color);
                                egui::widgets::color_picker::color_edit_button_srgba(
                                    ui,
                                    &mut bg,
                                    egui::widgets::color_picker::Alpha::OnlyBlend,
                                );
                                clip.background_color = [
                                    f32::from(bg.r()) / 255.0,
                                    f32::from(bg.g()) / 255.0,
                                    f32::from(bg.b()) / 255.0,
                                    f32::from(bg.a()) / 255.0,
                                ];
                            });
                        }
                    });
                ui.add_space(8.0);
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
    fn pan_clamp_within_minus_one_to_one() {
        assert_eq!(clamp_pan(-2.0), MIN_PAN);
        assert_eq!(clamp_pan(-1.0), -1.0);
        assert_eq!(clamp_pan(-0.5), -0.5);
        assert_eq!(clamp_pan(0.0), 0.0);
        assert_eq!(clamp_pan(0.3), 0.3);
        assert_eq!(clamp_pan(1.0), MAX_PAN);
        assert_eq!(clamp_pan(2.0), MAX_PAN);
        assert_eq!(DEFAULT_PAN, 0.0);
    }

    #[test]
    fn pan_clamp_non_finite_falls_back_to_center() {
        assert_eq!(clamp_pan(f32::NAN), DEFAULT_PAN);
        assert_eq!(clamp_pan(f32::INFINITY), DEFAULT_PAN);
        assert_eq!(clamp_pan(f32::NEG_INFINITY), DEFAULT_PAN);
    }

    #[test]
    fn pan_label_formats_left_center_right() {
        // (input, expected): percent is abs(pan) * 100, rounded.
        let cases = [
            (-1.0, "L100"),
            (-0.5, "L50"),
            (-0.3, "L30"),
            (-0.01, "L1"),
            (0.0, "Center"),
            (0.01, "R1"),
            (0.3, "R30"),
            (0.456, "R46"),
            (0.5, "R50"),
            (1.0, "R100"),
        ];
        for (pan, expected) in cases {
            assert_eq!(pan_label(pan), expected, "pan = {pan}");
        }
    }

    #[test]
    fn pan_label_sanitizes_input() {
        // Out of range saturates; non-finite and near-center read Center.
        assert_eq!(pan_label(-2.0), "L100");
        assert_eq!(pan_label(2.0), "R100");
        assert_eq!(pan_label(-0.0), "Center");
        assert_eq!(pan_label(0.004), "Center");
        assert_eq!(pan_label(-0.004), "Center");
        assert_eq!(pan_label(f32::NAN), "Center");
        assert_eq!(pan_label(f32::INFINITY), "Center");
        assert_eq!(pan_label(f32::NEG_INFINITY), "Center");
    }

    #[test]
    fn pan_mute_view_only_note_is_honest() {
        // Exact wording shown by the audio section: pan/mute are not
        // claimed to persist when the model clip has no field for them.
        assert_eq!(
            PAN_MUTE_VIEW_ONLY_NOTE,
            "Pan/Mute are view-only — not saved to the clip model yet"
        );
    }

    #[test]
    fn font_size_clamp_within_8_to_500() {
        assert_eq!(clamp_font_size(0.0), MIN_FONT_SIZE);
        assert_eq!(clamp_font_size(7.9), MIN_FONT_SIZE);
        assert_eq!(clamp_font_size(-12.0), MIN_FONT_SIZE);
        assert_eq!(clamp_font_size(501.0), MAX_FONT_SIZE);
        assert_eq!(clamp_font_size(10_000.0), MAX_FONT_SIZE);
        assert_eq!(clamp_font_size(MIN_FONT_SIZE), MIN_FONT_SIZE);
        assert_eq!(clamp_font_size(MAX_FONT_SIZE), MAX_FONT_SIZE);
        assert_eq!(clamp_font_size(48.0), 48.0);
        assert_eq!(clamp_font_size(100.5), 100.5);
    }

    #[test]
    fn font_size_clamp_non_finite_falls_back_to_default() {
        assert_eq!(clamp_font_size(f32::NAN), DEFAULT_FONT_SIZE);
        assert_eq!(clamp_font_size(f32::INFINITY), DEFAULT_FONT_SIZE);
        assert_eq!(clamp_font_size(f32::NEG_INFINITY), DEFAULT_FONT_SIZE);
        assert_eq!(DEFAULT_FONT_SIZE, 48.0);
    }

    #[test]
    fn align_sanitize_keeps_valid_values() {
        assert_eq!(sanitize_align("left"), "left");
        assert_eq!(sanitize_align("center"), "center");
        assert_eq!(sanitize_align("right"), "right");
        // Case and surrounding whitespace are normalized.
        assert_eq!(sanitize_align(" LEFT "), "left");
        assert_eq!(sanitize_align("Center"), "center");
        assert_eq!(sanitize_align("RIGHT"), "right");
    }

    #[test]
    fn align_sanitize_falls_back_to_center() {
        assert_eq!(sanitize_align(""), DEFAULT_ALIGN);
        assert_eq!(sanitize_align("   "), DEFAULT_ALIGN);
        assert_eq!(sanitize_align("middle"), DEFAULT_ALIGN);
        assert_eq!(sanitize_align("centre"), DEFAULT_ALIGN);
        assert_eq!(sanitize_align("blah"), DEFAULT_ALIGN);
        // Not one of the three segmented-button values (the native
        // preview align enum has no justify), so it falls back too.
        assert_eq!(sanitize_align("justify"), DEFAULT_ALIGN);
        assert_eq!(DEFAULT_ALIGN, "center");
    }

    #[test]
    fn text_defaults_are_neutral() {
        let clip = ClipPropsView::default();
        assert_eq!(clip.font_size, DEFAULT_FONT_SIZE);
        assert_eq!(clip.align, DEFAULT_ALIGN);
        assert!(!clip.show_background);
        assert_eq!(clip.background_color, [0.0, 0.0, 0.0, 1.0]);
        assert_eq!(clip.background_color_rgba(), None);

        let text = ClipPropsView::new(ClipKind::Text, "title");
        assert_eq!(text.font_size, 48.0);
        assert_eq!(text.align, "center");
    }

    #[test]
    fn sanitize_clamps_text_fields() {
        let mut clip = ClipPropsView::new(ClipKind::Text, "title");
        clip.font_size = 999.0;
        clip.align = "diagonal".to_string();
        clip.background_color = [2.0, -1.0, f32::NAN, 3.0];

        clip.sanitize();

        assert_eq!(clip.font_size, MAX_FONT_SIZE);
        assert_eq!(clip.align, "center");
        // Channels clamp to 0..=1; a non-finite color channel falls
        // back to 0.0.
        assert_eq!(clip.background_color, [1.0, 0.0, 0.0, 1.0]);

        clip.font_size = 1.0;
        clip.align = " Right ".to_string();
        clip.background_color = [0.25, 0.5, 0.75, f32::NAN];
        clip.sanitize();

        assert_eq!(clip.font_size, MIN_FONT_SIZE);
        assert_eq!(clip.align, "right");
        // A non-finite alpha falls back to opaque.
        assert_eq!(clip.background_color, [0.25, 0.5, 0.75, 1.0]);

        clip.font_size = f32::NAN;
        clip.sanitize();
        assert_eq!(clip.font_size, DEFAULT_FONT_SIZE);
    }

    #[test]
    fn sanitize_keeps_valid_align_values() {
        for value in ["left", "center", "right"] {
            let mut clip = ClipPropsView::new(ClipKind::Text, "title");
            clip.align = value.to_string();
            clip.sanitize();
            assert_eq!(clip.align, value);
        }
    }

    #[test]
    fn background_color_rgba_gated_by_show_background() {
        let mut clip = ClipPropsView::new(ClipKind::Text, "title");
        clip.background_color = [1.0, 0.5, 0.0, 0.8];
        assert_eq!(clip.background_color_rgba(), None);

        clip.show_background = true;
        assert_eq!(clip.background_color_rgba(), Some([1.0, 0.5, 0.0, 0.8]));

        // Out-of-range channels are clamped in the returned value too.
        clip.background_color = [2.0, -1.0, 0.25, f32::INFINITY];
        assert_eq!(
            clip.background_color_rgba(),
            Some([1.0, 0.0, 0.25, 1.0])
        );
    }

    #[test]
    fn smoothness_clamp_within_zero_to_one() {
        assert_eq!(clamp_smoothness(-0.1), MIN_SMOOTHNESS);
        assert_eq!(clamp_smoothness(1.1), MAX_SMOOTHNESS);
        assert_eq!(clamp_smoothness(MIN_SMOOTHNESS), 0.0);
        assert_eq!(clamp_smoothness(0.5), 0.5);
        assert_eq!(clamp_smoothness(MAX_SMOOTHNESS), 1.0);
    }

    #[test]
    fn smoothness_clamp_non_finite_falls_back_to_default() {
        assert_eq!(clamp_smoothness(f32::NAN), DEFAULT_SMOOTHNESS);
        assert_eq!(clamp_smoothness(f32::INFINITY), DEFAULT_SMOOTHNESS);
        assert_eq!(clamp_smoothness(f32::NEG_INFINITY), DEFAULT_SMOOTHNESS);
    }

    #[test]
    fn stabilization_defaults_are_disabled_and_neutral() {
        let state = StabilizationState::default();
        assert!(!state.enabled);
        assert_eq!(state.smoothness, DEFAULT_SMOOTHNESS);
        assert_eq!(DEFAULT_SMOOTHNESS, 0.5);

        // The clip view carries the same neutral default.
        let clip = ClipPropsView::default();
        assert_eq!(clip.stabilization, StabilizationState::default());
    }

    #[test]
    fn stabilization_sanitize_clamps_smoothness_and_keeps_enabled() {
        let mut high = StabilizationState {
            enabled: true,
            smoothness: 2.0,
        };
        high.sanitize();
        assert_eq!(high.smoothness, MAX_SMOOTHNESS);
        assert!(high.enabled);

        let mut low = StabilizationState {
            enabled: false,
            smoothness: -1.0,
        };
        low.sanitize();
        assert_eq!(low.smoothness, MIN_SMOOTHNESS);
        assert!(!low.enabled);

        let mut non_finite = StabilizationState::new(true, f32::NAN);
        assert_eq!(non_finite.smoothness, DEFAULT_SMOOTHNESS);
        assert!(non_finite.enabled);
        non_finite.smoothness = f32::INFINITY;
        non_finite.sanitize();
        assert_eq!(non_finite.smoothness, DEFAULT_SMOOTHNESS);

        // The constructor sanitizes too.
        assert_eq!(StabilizationState::new(false, 9.0).smoothness, MAX_SMOOTHNESS);
        assert_eq!(
            StabilizationState::new(false, -9.0).smoothness,
            MIN_SMOOTHNESS
        );
    }

    #[test]
    fn stabilization_unavailable_note_is_honest() {
        // Exact wording shown by the render section: no analysis is
        // claimed or faked in the native build.
        assert_eq!(
            STABILIZATION_UNAVAILABLE_NOTE,
            "Analysis not available in native build yet"
        );
    }

    #[test]
    fn stabilization_is_video_only() {
        assert!(ClipKind::Video.is_video());
        assert!(!ClipKind::Audio.is_video());
        assert!(!ClipKind::Image.is_video());
        assert!(!ClipKind::Text.is_video());
    }

    #[test]
    fn clip_sanitize_clamps_stabilization_smoothness() {
        let mut clip = ClipPropsView::new(ClipKind::Video, "clip");
        clip.stabilization.enabled = true;
        clip.stabilization.smoothness = 7.5;

        clip.sanitize();

        assert_eq!(clip.stabilization.smoothness, MAX_SMOOTHNESS);
        assert!(clip.stabilization.enabled);
    }

    #[test]
    fn model_adapter_leaves_stabilization_unported_and_untouched() {
        let mut clip = sample_model_clip();
        // An existing (unported) model value must survive a round trip
        // through the view untouched: the view does not guess a mapping.
        clip.stabilization = Some(serde_json::json!({"enabled": true, "strength": 0.7}));

        let mut view = ClipPropsView::from_model_clip(&clip);
        assert_eq!(view.stabilization, StabilizationState::default());

        view.stabilization.enabled = true;
        view.stabilization.smoothness = 0.9;
        view.apply_to_model_clip(&mut clip);

        assert_eq!(
            clip.stabilization,
            Some(serde_json::json!({"enabled": true, "strength": 0.7}))
        );
    }

    #[test]
    fn pan_and_mute_are_view_only_and_leave_model_untouched() {
        let mut clip = sample_model_clip();
        // An existing (unported) model value must survive a round trip
        // through the view untouched: the view does not guess a mapping
        // from it (in particular not into the scalar `pan`).
        clip.surround_pan =
            Some(serde_json::json!({"x": 0.25, "y": 1.0, "divergence": 0.0, "lfeSend": 0.0}));
        let surround_before = clip.surround_pan.clone();

        let mut view = ClipPropsView::from_model_clip_with_kind(&clip, ClipKind::Audio);
        // Neutral defaults, not read from `surround_pan.x` (0.25).
        assert_eq!(view.pan, DEFAULT_PAN);
        assert!(!view.muted);

        view.pan = -0.5;
        view.muted = true;
        view.volume = 0.75;
        view.apply_to_model_clip(&mut clip);

        // Volume is model-backed and written as edited: muting disables
        // its slider in the UI but never zeroes the stored value.
        assert_eq!(clip.volume, 0.75);
        // No scalar pan/muted field exists on the model clip to write:
        // the unported `surround_pan` is preserved untouched.
        assert_eq!(clip.surround_pan, surround_before);

        // Model -> view again loses pan/mute (honest non-persistence:
        // they are native view state only, lost on save/rebuild).
        let view2 = ClipPropsView::from_model_clip_with_kind(&clip, ClipKind::Audio);
        assert_eq!(view2.pan, DEFAULT_PAN);
        assert!(!view2.muted);
        assert_eq!(view2.volume, 0.75);
    }

    #[test]
    fn sanitize_clamps_out_of_range_fields() {
        let mut clip = ClipPropsView::new(ClipKind::Video, "clip");
        clip.scale_percent = 999.0;
        clip.opacity = -1.0;
        clip.rotation_degrees = 270.0;
        clip.volume = 2.0;
        clip.pan = -2.5;
        clip.position_x = f32::NAN;

        clip.sanitize();

        assert_eq!(clip.scale_percent, MAX_SCALE_PERCENT);
        assert_eq!(clip.opacity, MIN_OPACITY);
        assert_eq!(clip.rotation_degrees, MAX_ROTATION_DEGREES);
        assert_eq!(clip.volume, MAX_VOLUME);
        assert_eq!(clip.pan, MIN_PAN);
        assert_eq!(clip.position_x, 0.0);

        clip.pan = f32::NAN;
        clip.sanitize();
        assert_eq!(clip.pan, DEFAULT_PAN);
    }

    #[test]
    fn defaults_are_neutral() {
        let clip = ClipPropsView::default();
        assert_eq!(clip.scale_percent, 100.0);
        assert_eq!(clip.opacity, 1.0);
        assert_eq!(clip.rotation_degrees, 0.0);
        assert_eq!(clip.volume, 1.0);
        assert_eq!(clip.pan, DEFAULT_PAN);
        assert_eq!(clip.pan, 0.0);
        assert!(!clip.muted);
        assert_eq!(clip.font_size, DEFAULT_FONT_SIZE);
        assert_eq!(clip.align, DEFAULT_ALIGN);
        assert!(!clip.show_background);
        assert_eq!(clip.background_color, [0.0, 0.0, 0.0, 1.0]);
    }

    #[test]
    fn kind_gates_match_controls() {
        assert!(ClipKind::Audio.is_audio());
        assert!(!ClipKind::Video.is_audio());
        // The Audio section (volume/pan/mute) shows for audio and video
        // clips, which both carry sound in the unified model clip.
        assert!(ClipKind::Audio.has_audio());
        assert!(ClipKind::Video.has_audio());
        assert!(!ClipKind::Image.has_audio());
        assert!(!ClipKind::Text.has_audio());
        assert!(!ClipKind::Audio.is_visual());
        assert!(ClipKind::Text.is_visual());
        assert!(ClipKind::Text.is_text());
        assert!(!ClipKind::Video.is_text());
    }

    /// Fully constructed model clip (no `Default` on `model::Clip` /
    /// `model::Transform`, so every field is spelled out).
    fn sample_model_clip() -> crate::model::Clip {
        use std::collections::BTreeMap;

        crate::model::Clip {
            id: "clip-1".to_string(),
            media_id: "media-1".to_string(),
            track_id: "track-1".to_string(),
            start_time: 1.0,
            duration: 4.0,
            in_point: 0.0,
            out_point: 4.0,
            effects: Vec::new(),
            audio_effects: Vec::new(),
            transform: crate::model::Transform {
                position: crate::model::Point { x: 12.5, y: -7.25 },
                scale: crate::model::Point { x: 1.5, y: 1.5 },
                rotation: -30.0,
                anchor: crate::model::Point { x: 0.5, y: 0.5 },
                opacity: 0.8,
                border_radius: None,
                fit_mode: None,
                rotate_3d: None,
                perspective: None,
                transform_style: None,
                crop: None,
                extra: BTreeMap::default(),
            },
            blend_mode: None,
            // TS 0..100 scale: factor 0.5, so effective opacity is
            // transform.opacity (0.8) * 0.5 = 0.4.
            blend_opacity: Some(50.0),
            color_grading: None,
            volume: 0.6,
            surround_pan: None,
            channel_map: None,
            fade: None,
            automation: None,
            keyframes: Vec::new(),
            speed: None,
            reversed: None,
            smooth_slow_mo: None,
            time_interpolation: None,
            interpolation_quality: None,
            stabilization: None,
            emphasis_animation: None,
            chroma_key: None,
            object_removal: None,
            speed_keyframes: None,
            freeze_frames: None,
            pitch_correction: None,
            color_interpretation: None,
            ocio_input_space: None,
            audio_type: None,
            audio_track_index: None,
            label: None,
            markers: None,
            metadata: None,
            group_id: None,
            extra: BTreeMap::default(),
        }
    }

    #[test]
    fn from_model_clip_maps_model_fields() {
        let clip = sample_model_clip();

        let view = ClipPropsView::from_model_clip(&clip);
        // No name/kind on model::Clip: media_id fallback + Video default.
        assert_eq!(view.name, "media-1");
        assert_eq!(view.kind, ClipKind::Video);
        assert_eq!(view.position_x, 12.5);
        assert_eq!(view.position_y, -7.25);
        assert_eq!(view.scale_percent, 150.0); // transform.scale.x 1.5 * 100
        assert_eq!(view.rotation_degrees, -30.0);
        // Effective opacity: transform.opacity 0.8 * (blend_opacity 50 / 100).
        assert!((view.opacity - 0.4).abs() < 1e-6, "opacity = {}", view.opacity);
        assert_eq!(view.volume, 0.6);
        // No scalar pan/muted on model::Clip: neutral view defaults.
        assert_eq!(view.pan, DEFAULT_PAN);
        assert!(!view.muted);
        assert_eq!(view.text_content, "");
        // model::Clip carries no text style: neutral text defaults.
        assert_eq!(view.font_size, DEFAULT_FONT_SIZE);
        assert_eq!(view.align, DEFAULT_ALIGN);
        assert!(!view.show_background);
        assert_eq!(view.background_color, [0.0, 0.0, 0.0, 1.0]);

        // Caller-supplied media/track context wins over the defaults.
        let audio =
            ClipPropsView::from_model_clip_with_context(&clip, ClipKind::Audio, "take.wav");
        assert_eq!(audio.kind, ClipKind::Audio);
        assert_eq!(audio.name, "take.wav");
        assert_eq!(
            ClipPropsView::from_model_clip_with_kind(&clip, ClipKind::Image).name,
            "media-1"
        );
    }

    #[test]
    fn model_clip_round_trip_through_view() {
        let mut clip = sample_model_clip();
        let mut view = ClipPropsView::from_model_clip_with_kind(&clip, ClipKind::Video);
        // View-only: model::Clip has no name field to write this back to.
        view.name = "Renamed".to_string();
        view.position_x = 20.0;
        view.position_y = -3.0;
        view.scale_percent = 200.0;
        view.rotation_degrees = 45.0;
        view.opacity = 0.2;
        view.volume = 0.75;

        view.apply_to_model_clip(&mut clip);

        assert_eq!(clip.transform.position.x, 20.0);
        assert_eq!(clip.transform.position.y, -3.0);
        assert_eq!(clip.transform.scale.x, 2.0); // 200% / 100
        assert_eq!(clip.transform.scale.y, 2.0);
        assert_eq!(clip.transform.rotation, 45.0);
        // Back-solved: view 0.2 / factor (50 / 100 = 0.5) = 0.4, with the
        // blend opacity itself preserved untouched on its 0..100 scale.
        // Tolerance is 1e-6, not tighter: the view stores opacity as f32,
        // so the widened f64 result differs from decimal 0.4 by ~6e-9.
        assert!(
            (clip.transform.opacity - 0.4).abs() < 1e-6,
            "transform.opacity = {}",
            clip.transform.opacity
        );
        assert_eq!(clip.blend_opacity, Some(50.0));
        assert_eq!(clip.volume, 0.75);
        // Identity/timing untouched by the adapter.
        assert_eq!(clip.id, "clip-1");
        assert_eq!(clip.media_id, "media-1");
        assert_eq!(clip.track_id, "track-1");
        assert_eq!(clip.start_time, 1.0);
        assert_eq!(clip.duration, 4.0);

        // Model -> view again yields the edited values (round trip).
        let view2 = ClipPropsView::from_model_clip_with_kind(&clip, ClipKind::Video);
        assert_eq!(view2.position_x, 20.0);
        assert_eq!(view2.position_y, -3.0);
        assert_eq!(view2.scale_percent, 200.0);
        assert_eq!(view2.rotation_degrees, 45.0);
        assert!((view2.opacity - 0.2).abs() < 1e-6, "opacity = {}", view2.opacity);
        assert_eq!(view2.volume, 0.75);
    }

    #[test]
    fn blend_opacity_factor_matches_ts_scale() {
        // 0..100 scale -> 0..1 factor, clamped; absent/non-finite neutral.
        assert_eq!(blend_opacity_factor(Some(50.0)), 0.5);
        assert_eq!(blend_opacity_factor(Some(100.0)), 1.0);
        assert_eq!(blend_opacity_factor(Some(0.0)), 0.0);
        assert_eq!(blend_opacity_factor(Some(250.0)), 1.0);
        assert_eq!(blend_opacity_factor(Some(-5.0)), 0.0);
        assert_eq!(blend_opacity_factor(None), 1.0);
        assert_eq!(blend_opacity_factor(Some(f64::NAN)), 1.0);
    }

    #[test]
    fn blend_opacity_none_writes_transform_opacity_directly() {
        let mut clip = sample_model_clip();
        clip.blend_opacity = None;

        let view = ClipPropsView::from_model_clip(&clip);
        // Effective opacity is transform.opacity itself (0.8).
        assert!((view.opacity - 0.8).abs() < 1e-6, "opacity = {}", view.opacity);

        let mut view = view;
        view.opacity = 0.3;
        view.apply_to_model_clip(&mut clip);

        assert_eq!(clip.blend_opacity, None);
        // 1e-6 (not 1e-9): view.opacity is f32, so `0.3` reaches the model
        // widened as 0.3000000119..., ~1.2e-8 from f64 0.3.
        assert!(
            (clip.transform.opacity - 0.3).abs() < 1e-6,
            "transform.opacity = {}",
            clip.transform.opacity
        );
    }

    #[test]
    fn blend_opacity_zero_leaves_transform_opacity_unchanged() {
        let mut clip = sample_model_clip();
        clip.blend_opacity = Some(0.0);

        let mut view = ClipPropsView::from_model_clip(&clip);
        // Rendered always transparent at a zero blend factor.
        assert_eq!(view.opacity, 0.0);

        view.opacity = 0.6;
        view.apply_to_model_clip(&mut clip);

        // Slider is inert: transform.opacity is left as it was.
        assert_eq!(clip.transform.opacity, 0.8);
        assert_eq!(clip.blend_opacity, Some(0.0));
    }

    #[test]
    fn blend_opacity_factor_below_view_clamps_transform_at_one() {
        let mut clip = sample_model_clip();
        let mut view = ClipPropsView::from_model_clip(&clip);
        // View opacity 0.8 exceeds the 0.5 factor: 0.8 / 0.5 = 1.6,
        // clamped to 1.0, so the effective opacity saturates at 0.5.
        view.opacity = 0.8;
        view.apply_to_model_clip(&mut clip);

        assert_eq!(clip.transform.opacity, 1.0);
        assert_eq!(clip.blend_opacity, Some(50.0));
        let view2 = ClipPropsView::from_model_clip(&clip);
        assert_eq!(view2.opacity, 0.5);
    }

    #[test]
    fn kind_from_media_and_track_type_context() {
        assert_eq!(
            ClipKind::from(crate::model::MediaType::Video),
            ClipKind::Video
        );
        assert_eq!(
            ClipKind::from(crate::model::MediaType::Audio),
            ClipKind::Audio
        );
        assert_eq!(
            ClipKind::from(crate::model::MediaType::Image),
            ClipKind::Image
        );
        assert_eq!(
            ClipKind::from(crate::model::TrackType::Text),
            ClipKind::Text
        );
        // No dedicated graphics kind: closest visual, non-text kind.
        assert_eq!(
            ClipKind::from(crate::model::TrackType::Graphics),
            ClipKind::Image
        );
    }
}
