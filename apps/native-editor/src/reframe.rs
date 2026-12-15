//! Pure auto-reframe core (T2727; audit T2690): subject boxes in,
//! smoothed `position.x/.y` + `scale.x/.y` transform keyframes out.
//! No spawn, no UI, no project mutation — the caller supplies one
//! [`SubjectBox`] (or `None` for a missed detection) per sampled
//! time and this module turns the series into web-shaped
//! [`crate::model::Keyframe`]s. Skin-heuristic detection over
//! caller-supplied RGBA grabs is included (T2742, the web fallback
//! below); grabbing/decoding frames and committing keyframes stay
//! in the app job (see STOP at the end of this header).
//!
//! Web references ported (read-only):
//! - Live path (the section actually uses it):
//!   `packages/core/src/ai/subject-reframe.ts` — motion table
//!   (`:40-44`), hold-last + median-of-3 + dead-zone/exponential
//!   easing (`smoothSubjectPath`, `:261-314`), geometry
//!   (`reframeLayout` `:325-343`, `positionForFocus` `:346-361`,
//!   `visibleSourceRect` `:364-377`), keyframes
//!   (`REFRAME_PROPERTIES` `:379`, `reduceTrack` `:382-397`,
//!   `buildReframeKeyframes` `:403-446`, `mergeReframeKeyframes`
//!   `:474-482`), sample times (`:449-456`),
//!   `resolveCanvasFitDimensions`
//!   (`packages/core/src/video/canvas-fit.ts:12-58`).
//! - Skin-heuristic fallback detector (the web section's secondary
//!   source when the MediaPipe person matte is unavailable):
//!   `detectSubjectHeuristic` (`auto-reframe-engine.ts:203-214`) ->
//!   `detectSkinRegions` (`:383-410`) -> `isSkinColor` (`:412-423`)
//!   over connected regions (`findConnectedRegions`/`floodFillRegion`,
//!   `:425-508`), dominant pick by `pickDominantSubject`
//!   (`subject-reframe.ts:159-171`).
//! - Settings defaults: `DEFAULT_REFRAME_SETTINGS`
//!   (`auto-reframe-engine.ts:156-165`): target `9:16`, motion
//!   `default`, `followSubject: true`, `centerBias: 0.3`,
//!   `padding: 0.1`, `smoothing: 0.8`.
//! - Legacy (unused by the section; its box-window smoothing is the
//!   origin of the brief's "moving-average" wording):
//!   `smoothKeyframes` (`auto-reframe-engine.ts:575-606`) uses a
//!   centred window `max(3, round(smoothing * 10))` — at the default
//!   `0.8` that is window 8. [`legacy_box_window`] ports the size;
//!   [`ReframeSmoothing::CausalBox`] applies it trailing-only.
//!
//! Deviations from web (deliberate, task T2727):
//! - [`SubjectBox`] is top-left `{x, y, w, h, confidence}` fractions
//!   (the legacy engine's `DetectedFace`, `auto-reframe-engine.ts:
//!   125-131`), not the live `SubjectBox{cx, cy, width, height,
//!   area}` (`subject-reframe.ts:11-18`). [`SubjectBox::from_center`]
//!   bridges; [`SubjectBox::focus`] reproduces web `focusOf`
//!   (`:174-179`) exactly. `confidence` has no live-path counterpart
//!   (the matte path carries area, not confidence).
//! - [`compute_reframe_transform`] is the brief's aspect-only
//!   geometry: it returns a *normalized* centre + zoom-relative-to-
//!   cover scale, and zooms by subject size (`padding`/`max_zoom`).
//!   The live web path never zooms by subject size — its lane scale
//!   is fixed by [`reframe_layout`] and only position moves. Web
//!   parity is `max_zoom: 1.0` (see [`build_reframe_keyframes_from_focus_path`],
//!   the verbatim port). Here `padding` is a per-side margin as a
//!   fraction of the subject size; the legacy engine's padding
//!   offset is multiplied by `0` (`auto-reframe-engine.ts:545-547`),
//!   so there is no web semantics to match.
//! - [`build_reframe_keyframes`] emits `scale.x/.y` at every kept
//!   sample time (the transform's zoom can change), where web emits
//!   one pair at t=0. It also cap-guards distinct keyframe times to
//!   [`NATIVE_MAX_KEYFRAMED_TRANSFORM_TIMES`] (64, the T2677 native
//!   export segmentation cap, `export.rs:4300`) by doubling the
//!   stride, instead of letting export reject the clip (audit T2690
//!   R3). Web accepts up to 240 samples.
//! - Degenerate geometry is a typed `Err` here; web propagates
//!   zeroes/NaNs. The legacy heuristic's fabricated centre box when
//!   no skin is found (`auto-reframe-engine.ts:362-372`) is *not*
//!   copied: a miss stays `None` and is held/centred by smoothing.
//! - Skin detector (T2742): web flood-fills on an 8 px lattice
//!   (`blockSize = 8`, `auto-reframe-engine.ts:437,494-497`) and
//!   inflates each box by `+blockSize` (`:505-506`); the port flood-
//!   fills at full resolution (same 4-connected component semantics
//!   as the web matte path, `subject-reframe.ts:100-128`) so box
//!   edges are exact at any grab size instead of shifted to the
//!   lattice. Region confidence is the skin-pixel fill fraction of
//!   the bounding box, not web's constant `0.7` (`:409`).
//!   [`subject_box_from_frame`] adds a 1%-of-frame box-area gate
//!   ([`SKIN_MIN_AREA_FRACTION`], mirroring the matte path's
//!   `MIN_COMPONENT_FRACTION`, `subject-reframe.ts:50`) that the
//!   web skin path does not have — stricter for tiny faces.
//!
//! STOP (app job, deferred — see the T2742 report): the pure skin
//! detector landed here, but no native grab loop exists yet. The
//! app must grab stills at [`reframe_sample_times`] (mapped through
//! [`clip_local_to_source_time`]) via `preview::grab_frame_rgba_with`
//! on a worker thread, feed them to [`sample_subjects`], and commit
//! via [`plan_reframe_transforms`] + [`build_reframe_keyframes`]
//! following the T2699 tracking-apply pattern in `app.rs`
//! (`apply_motion_tracking_for_selected_clip`: status refusals with
//! no mutation, undo snapshot before the write, dirty + store sync
//! after). Export already renders these lanes (T2677); native
//! preview evaluation of transform keyframes is unverified (audit
//! T2690 R1) — ship export-first with a notice.

use crate::model::Keyframe;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt;

/// Web tracking sample rate: 3 fps (`subject-reframe.ts:47`).
pub const REFRAME_SAMPLE_FPS: f64 = 3.0;
/// Web sample cap per clip (`subject-reframe.ts:48`).
pub const REFRAME_MAX_SAMPLES: usize = 240;
/// Native export cap on keyframed-transform segmentation pieces per
/// clip (`export.rs:4300`, T2677). The builder cap-guards keyframe
/// times to this so exported projects do not hit the extract
/// rejection for cap reasons alone (audit T2690 R3).
pub const NATIVE_MAX_KEYFRAMED_TRANSFORM_TIMES: usize = 64;
/// Collinearity tolerance for position lanes, project pixels
/// (web `buildReframeKeyframes`, `subject-reframe.ts:418,422`).
pub const REDUCE_TOLERANCE_PX: f64 = 0.5;
/// Default target aspect (w/h): the web `9:16` preset
/// (`auto-reframe-engine.ts:159`).
pub const DEFAULT_TARGET_ASPECT: f64 = 9.0 / 16.0;
/// Default source aspect (w/h) assumed by the aspect-only
/// geometry; the app job overrides it from the clip's stored dims.
pub const DEFAULT_SOURCE_ASPECT: f64 = 16.0 / 9.0;
/// Legacy default padding (`auto-reframe-engine.ts:161`), here a
/// per-side margin fraction of the subject size.
pub const DEFAULT_PADDING: f64 = 0.1;
/// Legacy default smoothing (`auto-reframe-engine.ts:162`); only
/// used to derive the causal box window via [`legacy_box_window`].
pub const DEFAULT_LEGACY_SMOOTHING: f64 = 0.8;
/// Default extra zoom allowed beyond cover fit. Task extension —
/// the live web path fixes zoom at 1.0 relative to cover.
pub const DEFAULT_MAX_ZOOM: f64 = 3.0;
/// Web default center bias (`auto-reframe-engine.ts:164`).
pub const DEFAULT_CENTER_BIAS: f64 = 0.3;

/// The four transform lanes auto-reframe writes
/// (`subject-reframe.ts:379`). Never `crop.*` lanes.
pub const REFRAME_PROPERTIES: [&str; 4] =
    ["position.x", "position.y", "scale.x", "scale.y"];

/// Failures of the pure reframe core.
#[derive(Debug, Clone, PartialEq)]
pub enum ReframeError {
    InvalidSubject(&'static str),
    InvalidSettings(&'static str),
    InvalidGeometry(&'static str),
    InvalidSamples(&'static str),
    InvalidTransform(&'static str),
}

impl fmt::Display for ReframeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReframeError::InvalidSubject(m) => write!(f, "invalid subject box: {m}"),
            ReframeError::InvalidSettings(m) => write!(f, "invalid reframe settings: {m}"),
            ReframeError::InvalidGeometry(m) => write!(f, "invalid reframe geometry: {m}"),
            ReframeError::InvalidSamples(m) => write!(f, "invalid subject samples: {m}"),
            ReframeError::InvalidTransform(m) => write!(f, "invalid reframe transform: {m}"),
        }
    }
}

impl std::error::Error for ReframeError {}

fn clamp_finite(value: f64, lo: f64, hi: f64, fallback: f64) -> f64 {
    if value.is_finite() {
        value.clamp(lo, hi)
    } else {
        fallback
    }
}

/// A detected subject in normalized source-frame fractions:
/// top-left corner `(x, y)`, size `(w, h)`, `confidence` in `0..=1`.
/// Partially off-frame boxes are legal (clamped to the frame by
/// [`SubjectBox::sanitized`]); fully-outside or zero-size boxes are
/// degenerate and rejected by [`SubjectBox::validate`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SubjectBox {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub confidence: f64,
}

impl SubjectBox {
    pub fn new(x: f64, y: f64, w: f64, h: f64, confidence: f64) -> Self {
        Self { x, y, w, h, confidence }
    }

    /// Bridge from the live web shape `{cx, cy, width, height}`
    /// (`subject-reframe.ts:11-18`).
    pub fn from_center(cx: f64, cy: f64, w: f64, h: f64, confidence: f64) -> Self {
        Self { x: cx - w / 2.0, y: cy - h / 2.0, w, h, confidence }
    }

    pub fn center_x(&self) -> f64 {
        self.x + self.w / 2.0
    }

    pub fn center_y(&self) -> f64 {
        self.y + self.h / 2.0
    }

    /// Web `focusOf` (`subject-reframe.ts:174-179`): centre-x,
    /// upper-body y (top + 0.4 * height), normalized.
    pub fn focus(&self) -> (f64, f64) {
        (self.center_x(), self.y + self.h * 0.4)
    }

    /// Box area as a fraction of the frame (not the matte pixel
    /// fraction the web path's `area` field carries).
    pub fn box_area(&self) -> f64 {
        self.w * self.h
    }

    /// Strict validation: all fields finite, positive size,
    /// confidence in `0..=1`, and the box intersects the unit frame.
    pub fn validate(&self) -> Result<(), ReframeError> {
        if !(self.x.is_finite()
            && self.y.is_finite()
            && self.w.is_finite()
            && self.h.is_finite()
            && self.confidence.is_finite())
        {
            return Err(ReframeError::InvalidSubject("fields must be finite"));
        }
        if self.w <= 0.0 || self.h <= 0.0 {
            return Err(ReframeError::InvalidSubject("size must be positive"));
        }
        if !(0.0..=1.0).contains(&self.confidence) {
            return Err(ReframeError::InvalidSubject(
                "confidence must be within 0..=1",
            ));
        }
        if self.x + self.w <= 0.0 || self.y + self.h <= 0.0 || self.x >= 1.0 || self.y >= 1.0 {
            return Err(ReframeError::InvalidSubject(
                "box lies outside the frame",
            ));
        }
        Ok(())
    }

    /// Box clamped into the unit frame (confidence clamped to
    /// `0..=1`). Assumes finite fields; call [`SubjectBox::validate`]
    /// first for the strict check.
    pub fn sanitized(&self) -> Self {
        let x0 = clamp_finite(self.x, 0.0, 1.0, self.x);
        let y0 = clamp_finite(self.y, 0.0, 1.0, self.y);
        let x1 = clamp_finite(self.x + self.w, 0.0, 1.0, self.x + self.w);
        let y1 = clamp_finite(self.y + self.h, 0.0, 1.0, self.y + self.h);
        Self {
            x: x0,
            y: y0,
            w: (x1 - x0).max(0.0),
            h: (y1 - y0).max(0.0),
            confidence: clamp_finite(self.confidence, 0.0, 1.0, 0.0),
        }
    }

    /// Whether the detector feed should trust this box at the given
    /// confidence floor: finite, positive size, intersects the
    /// frame, confidence not below the floor. (Pipeline misses use
    /// this; [`SubjectBox::validate`] is the strict single-box gate.)
    pub fn is_usable(&self, min_confidence: f64) -> bool {
        if !(self.x.is_finite()
            && self.y.is_finite()
            && self.w.is_finite()
            && self.h.is_finite()
            && self.confidence.is_finite())
        {
            return false;
        }
        self.w > 0.0
            && self.h > 0.0
            && self.confidence >= min_confidence
            && self.x + self.w > 0.0
            && self.y + self.h > 0.0
            && self.x < 1.0
            && self.y < 1.0
    }
}

/// One sampled detection: clip-local `time` in seconds and the
/// subject found then (`None` = miss; smoothing holds the last).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SubjectSample {
    pub time: f64,
    pub subject: Option<SubjectBox>,
}

/// Camera centre in normalized source coordinates at a clip-local
/// time (web `FocusPoint`, `subject-reframe.ts:249-254`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct FocusPoint {
    pub time: f64,
    pub x: f64,
    pub y: f64,
}

/// Premiere-style motion preset: how eagerly the camera follows.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum ReframeMotionPreset {
    Slower,
    #[default]
    Default,
    Faster,
}

/// Web motion parameters (`subject-reframe.ts:40-44`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MotionParams {
    /// Smoothing time constant, seconds.
    pub tau: f64,
    /// Dead-zone half-width, normalized source units.
    pub dead_zone: f64,
}

impl ReframeMotionPreset {
    pub fn params(self) -> MotionParams {
        match self {
            ReframeMotionPreset::Slower => MotionParams { tau: 1.2, dead_zone: 0.12 },
            ReframeMotionPreset::Default => MotionParams { tau: 0.6, dead_zone: 0.07 },
            ReframeMotionPreset::Faster => MotionParams { tau: 0.25, dead_zone: 0.03 },
        }
    }
}

/// How a transform series is smoothed. `Exponential` is the live
/// web path (median-of-3 + dead-zone exponential ease); `CausalBox`
/// is the brief's trailing moving average over the transform
/// series, sized like the legacy engine's window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReframeSmoothing {
    Exponential,
    CausalBox { window: usize },
}

impl Default for ReframeSmoothing {
    fn default() -> Self {
        ReframeSmoothing::Exponential
    }
}

impl ReframeSmoothing {
    /// Trailing window derived from a legacy `smoothing` scalar
    /// (`auto-reframe-engine.ts:582`): `max(3, round(s * 10))`.
    pub fn causal_box_from_legacy(smoothing: f64) -> Self {
        ReframeSmoothing::CausalBox { window: legacy_box_window(smoothing) }
    }
}

/// Legacy box-window size for a `smoothing` scalar
/// (`auto-reframe-engine.ts:582`): `max(3, round(smoothing * 10))`,
/// so the default `0.8` yields 8.
pub fn legacy_box_window(smoothing: f64) -> usize {
    if !smoothing.is_finite() {
        return 3;
    }
    let rounded = (smoothing * 10.0).round();
    if rounded <= 3.0 {
        3
    } else {
        rounded as usize
    }
}

/// Settings for the aspect-only geometry and the smoothing
/// pipeline. `target_aspect` is the intended canvas aspect
/// (preset); [`compute_reframe_transform`] takes the canvas aspect
/// explicitly and treats that argument as authoritative — the app
/// job passes the same value in both places (the target dims it
/// will resize/commit to). `source_aspect` is required by the
/// normalized math; web passes pixel dims instead (see
/// [`ReframeGeometry`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ReframeSettings {
    /// Canvas aspect (w/h) the reframe targets. Default `9/16`.
    pub target_aspect: f64,
    /// Source aspect (w/h). Default `16/9`.
    pub source_aspect: f64,
    /// Per-side subject margin as a fraction of the subject size,
    /// used only for the zoom fit. Default `0.1`.
    pub padding: f64,
    /// Maximum zoom beyond cover fit (`>= 1`). Default `3.0`;
    /// `1.0` reproduces the web live path's fixed scale.
    pub max_zoom: f64,
    /// Detections below this confidence are treated as misses.
    pub min_confidence: f64,
    pub smoothing: ReframeSmoothing,
    pub motion: ReframeMotionPreset,
    /// Blend toward frame centre, `0..=1` (web `:268`). Default `0.3`.
    pub center_bias: f64,
    pub follow_subject: bool,
    /// Optional per-sample cap on centre/scale movement, applied
    /// after smoothing. `None` = unbounded (web).
    pub max_delta_per_frame: Option<f64>,
}

impl Default for ReframeSettings {
    fn default() -> Self {
        Self {
            target_aspect: DEFAULT_TARGET_ASPECT,
            source_aspect: DEFAULT_SOURCE_ASPECT,
            padding: DEFAULT_PADDING,
            max_zoom: DEFAULT_MAX_ZOOM,
            min_confidence: 0.0,
            smoothing: ReframeSmoothing::Exponential,
            motion: ReframeMotionPreset::Default,
            center_bias: DEFAULT_CENTER_BIAS,
            follow_subject: true,
            max_delta_per_frame: None,
        }
    }
}

impl ReframeSettings {
    /// Clamped copy that is always usable: non-finite/out-of-range
    /// scalars fall back to defaults or clamp into range (padding
    /// `0..=1`, max zoom `1..=16`, biases/confidence `0..=1`,
    /// aspects finite-positive clamped to `0.01..=100`, box window
    /// `1..=64`, delta kept only when finite-positive).
    pub fn sanitize(&self) -> Self {
        let aspects = |v: f64, fallback: f64| {
            if v.is_finite() && v > 0.0 {
                v.clamp(0.01, 100.0)
            } else {
                fallback
            }
        };
        let smoothing = match self.smoothing {
            ReframeSmoothing::Exponential => ReframeSmoothing::Exponential,
            ReframeSmoothing::CausalBox { window } => ReframeSmoothing::CausalBox {
                window: if window == 0 {
                    legacy_box_window(DEFAULT_LEGACY_SMOOTHING)
                } else {
                    window.min(64)
                },
            },
        };
        Self {
            target_aspect: aspects(self.target_aspect, DEFAULT_TARGET_ASPECT),
            source_aspect: aspects(self.source_aspect, DEFAULT_SOURCE_ASPECT),
            padding: clamp_finite(self.padding, 0.0, 1.0, DEFAULT_PADDING),
            max_zoom: clamp_finite(self.max_zoom, 1.0, 16.0, DEFAULT_MAX_ZOOM),
            min_confidence: clamp_finite(self.min_confidence, 0.0, 1.0, 0.0),
            smoothing,
            motion: self.motion,
            center_bias: clamp_finite(self.center_bias, 0.0, 1.0, DEFAULT_CENTER_BIAS),
            follow_subject: self.follow_subject,
            max_delta_per_frame: match self.max_delta_per_frame {
                Some(v) if v.is_finite() && v > 0.0 => Some(v),
                _ => None,
            },
        }
    }

    /// Strict validation (no clamping): every scalar finite and in
    /// range, max zoom `>= 1`, box window `>= 1`.
    pub fn validate(&self) -> Result<(), ReframeError> {
        let bad = ReframeError::InvalidSettings;
        if !(self.target_aspect.is_finite() && self.target_aspect > 0.0) {
            return Err(bad("target_aspect must be finite and positive"));
        }
        if !(self.source_aspect.is_finite() && self.source_aspect > 0.0) {
            return Err(bad("source_aspect must be finite and positive"));
        }
        if !(self.padding.is_finite() && (0.0..=1.0).contains(&self.padding)) {
            return Err(bad("padding must be within 0..=1"));
        }
        if !(self.max_zoom.is_finite() && self.max_zoom >= 1.0) {
            return Err(bad("max_zoom must be finite and >= 1"));
        }
        if !(self.min_confidence.is_finite() && (0.0..=1.0).contains(&self.min_confidence)) {
            return Err(bad("min_confidence must be within 0..=1"));
        }
        if !(self.center_bias.is_finite() && (0.0..=1.0).contains(&self.center_bias)) {
            return Err(bad("center_bias must be within 0..=1"));
        }
        if let ReframeSmoothing::CausalBox { window } = self.smoothing {
            if window == 0 {
                return Err(bad("causal box window must be >= 1"));
            }
        }
        if let Some(delta) = self.max_delta_per_frame {
            if !(delta.is_finite() && delta > 0.0) {
                return Err(bad("max_delta_per_frame must be finite and positive"));
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Skin-heuristic detection (web fallback port, T2742)
// ---------------------------------------------------------------------------
//
// Web chain being ported: `detectSubjectHeuristic`
// (`auto-reframe-engine.ts:203-214`) maps `detectSkinRegions`
// (`:383-410`) pixel boxes to normalized centre boxes (area = bbox
// fraction, `:211`) and returns `pickDominantSubject`
// (`subject-reframe.ts:159-171`). The legacy `detectFacesSimple`
// wrapper (`:352-381`) fabricates a centre box when no skin is found
// (`:362-372`); that wart is deliberately not ported (a miss is
// `None`, held/centred by smoothing). No MediaPipe/matte code lives
// here — this is only the colour fallback, labelled heuristic by
// web (`AutoReframeSection.tsx:421-429`, audit T2690 §1.1).

/// Minimum region width/height as a fraction of the frame
/// (web `detectSkinRegions` filters, `auto-reframe-engine.ts:403`):
/// regions must be strictly larger than this on both axes.
pub const SKIN_MIN_DIM_FRACTION: f64 = 0.05;
/// Region box aspect limits, strict (web `:404-407`):
/// `width / height` must lie in `(0.5, 2.0)`.
pub const SKIN_MIN_ASPECT: f64 = 0.5;
/// See [`SKIN_MIN_ASPECT`].
pub const SKIN_MAX_ASPECT: f64 = 2.0;
/// Max regions returned (web `.slice(0, 3)`, `:408`), in scan order.
pub const SKIN_MAX_REGIONS: usize = 3;
/// Minimum skin pixels per region (web `pixelCount < 10` reject,
/// `:500`). Web counts block-lattice samples; the port counts real
/// pixels (see the module-header deviation note).
pub const SKIN_MIN_PIXELS: usize = 10;
/// Minimum bounding-box area as a fraction of the frame for
/// [`subject_box_from_frame`] to accept a region. Native gate with
/// no skin-path web counterpart; mirrors the matte path's 1%
/// component floor (`subject-reframe.ts:50`).
pub const SKIN_MIN_AREA_FRACTION: f64 = 0.01;

/// Web `isSkinColor` (`auto-reframe-engine.ts:412-423`), verbatim
/// thresholds on 0..=255 channels (alpha ignored, as web):
/// reject when `r <= 95 || g <= 40 || b <= 20`, when
/// `max(r,g,b) - min(r,g,b) <= 15`, when `|r - g| <= 15`, when
/// `r <= g || r <= b`, or on the bright wash-out
/// `r > 220 && g > 210 && b > 170`.
pub fn is_skin_rgb(r: u8, g: u8, b: u8) -> bool {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);

    if r <= 95 || g <= 40 || b <= 20 {
        return false;
    }
    if max - min <= 15 {
        return false;
    }
    if (i16::from(r) - i16::from(g)).abs() <= 15 {
        return false;
    }
    if r <= g || r <= b {
        return false;
    }
    if r > 220 && g > 210 && b > 170 {
        return false;
    }

    true
}

/// All skin regions in one RGBA frame (`width * height * 4` bytes,
/// alpha ignored) as normalized top-left [`SubjectBox`]es, in
/// row-major discovery order. Port of web `detectSkinRegions`
/// (`auto-reframe-engine.ts:383-410`) + `findConnectedRegions`
/// (`:425-460`): build the skin map with [`is_skin_rgb`], take
/// 4-connected components, keep components with `>=`
/// [`SKIN_MIN_PIXELS`] pixels whose box is strictly wider/taller
/// than [`SKIN_MIN_DIM_FRACTION`] of the frame and whose aspect is
/// strictly inside (`SKIN_MIN_ASPECT`, `SKIN_MAX_ASPECT`), capped
/// at [`SKIN_MAX_REGIONS`]. Web does not merge separate blobs —
/// each component is its own region.
///
/// Deviations (module header): full-resolution flood fill instead
/// of web's 8 px block lattice (`:437,494-497`) with `+blockSize`
/// box inflation (`:505-506`), so boxes are pixel-exact; and
/// `confidence` is the skin fill fraction of the box
/// (`count / box_pixels`, `0..=1`) instead of web's constant `0.7`
/// (`:409`) — a solid skin rect scores `1.0`, sparse speckle blob
/// scores near `0`.
///
/// Degenerate input (zero dims, checked size overflow, or a buffer
/// shorter than `width * height * 4`) yields an empty vec, never a
/// panic. Runs in O(width * height) time and memory (skin +
/// visited maps); the caller owns grab sizing.
pub fn detect_skin_regions(rgba: &[u8], width: u32, height: u32) -> Vec<SubjectBox> {
    if width == 0 || height == 0 {
        return Vec::new();
    }
    let w = width as usize;
    let h = height as usize;
    let Some(pixel_count) = w.checked_mul(h) else {
        return Vec::new();
    };
    let Some(required) = pixel_count.checked_mul(4) else {
        return Vec::new();
    };
    if rgba.len() < required {
        return Vec::new();
    }

    let mut skin = vec![0u8; pixel_count];
    for i in 0..pixel_count {
        let idx = i * 4;
        if is_skin_rgb(rgba[idx], rgba[idx + 1], rgba[idx + 2]) {
            skin[i] = 1;
        }
    }

    let mut visited = vec![0u8; pixel_count];
    let mut stack: Vec<usize> = Vec::new();
    let mut regions: Vec<SubjectBox> = Vec::new();

    for start in 0..pixel_count {
        if skin[start] == 0 || visited[start] != 0 {
            continue;
        }
        // 4-connected flood fill, visited marked on push (the web
        // matte labelling pattern, `subject-reframe.ts:100-128`).
        let mut pixel_count_region = 0usize;
        let mut min_x = w;
        let mut max_x = 0usize;
        let mut min_y = h;
        let mut max_y = 0usize;
        stack.clear();
        stack.push(start);
        visited[start] = 1;
        while let Some(idx) = stack.pop() {
            pixel_count_region += 1;
            let x = idx % w;
            let y = idx / w;
            min_x = min_x.min(x);
            max_x = max_x.max(x);
            min_y = min_y.min(y);
            max_y = max_y.max(y);
            if x > 0 {
                let neighbour = idx - 1;
                if skin[neighbour] != 0 && visited[neighbour] == 0 {
                    visited[neighbour] = 1;
                    stack.push(neighbour);
                }
            }
            if x + 1 < w {
                let neighbour = idx + 1;
                if skin[neighbour] != 0 && visited[neighbour] == 0 {
                    visited[neighbour] = 1;
                    stack.push(neighbour);
                }
            }
            if y > 0 {
                let neighbour = idx - w;
                if skin[neighbour] != 0 && visited[neighbour] == 0 {
                    visited[neighbour] = 1;
                    stack.push(neighbour);
                }
            }
            if y + 1 < h {
                let neighbour = idx + w;
                if skin[neighbour] != 0 && visited[neighbour] == 0 {
                    visited[neighbour] = 1;
                    stack.push(neighbour);
                }
            }
        }

        if pixel_count_region < SKIN_MIN_PIXELS {
            continue;
        }
        let box_w = max_x - min_x + 1;
        let box_h = max_y - min_y + 1;
        if (box_w as f64) <= width as f64 * SKIN_MIN_DIM_FRACTION
            || (box_h as f64) <= height as f64 * SKIN_MIN_DIM_FRACTION
        {
            continue;
        }
        let aspect = box_w as f64 / box_h as f64;
        if aspect <= SKIN_MIN_ASPECT || aspect >= SKIN_MAX_ASPECT {
            continue;
        }
        regions.push(SubjectBox {
            x: min_x as f64 / width as f64,
            y: min_y as f64 / height as f64,
            w: box_w as f64 / width as f64,
            h: box_h as f64 / height as f64,
            confidence: pixel_count_region as f64 / (box_w * box_h) as f64,
        });
        if regions.len() >= SKIN_MAX_REGIONS {
            break;
        }
    }
    regions
}

/// Dominant region by web `pickDominantSubject`
/// (`subject-reframe.ts:159-171`): score = bbox area fraction times
/// a centre-distance falloff, `area * (1 - 0.6 * min(1, dist /
/// 0.7071))` with `dist` from the frame centre. Ties keep the
/// earlier (scan-order) region, as web's strict `>` does.
#[allow(clippy::approx_constant)] // web literal 0.7071 verbatim (score parity)
fn dominant_skin_box(regions: &[SubjectBox]) -> Option<SubjectBox> {
    let mut best: Option<SubjectBox> = None;
    let mut best_score = f64::NEG_INFINITY;
    for region in regions {
        let dist =
            ((region.center_x() - 0.5).powi(2) + (region.center_y() - 0.5).powi(2)).sqrt();
        let score = region.box_area() * (1.0 - 0.6 * (dist / 0.7071).min(1.0));
        if score > best_score {
            best_score = score;
            best = Some(*region);
        }
    }
    best
}

/// Best subject box for one RGBA frame: the dominant skin region
/// (web `detectSubjectHeuristic`, `auto-reframe-engine.ts:203-214`,
/// via [`detect_skin_regions`] + the `pickDominantSubject` score),
/// gated by [`SKIN_MIN_AREA_FRACTION`] on box area and by
/// `settings.min_confidence` on the region's skin fill fraction
/// (confidence; clamped to `0..=1`, non-finite falls back to `0`).
/// `None` when no region passes — web's fabricated centre box
/// (`:362-372`) is not copied.
pub fn subject_box_from_frame(
    rgba: &[u8],
    width: u32,
    height: u32,
    settings: &ReframeSettings,
) -> Option<SubjectBox> {
    let regions: Vec<SubjectBox> = detect_skin_regions(rgba, width, height)
        .into_iter()
        .filter(|region| region.box_area() >= SKIN_MIN_AREA_FRACTION)
        .collect();
    let subject = dominant_skin_box(&regions)?;
    let min_confidence = clamp_finite(settings.min_confidence, 0.0, 1.0, 0.0);
    if subject.confidence < min_confidence {
        return None;
    }
    Some(subject)
}

/// Map grabbed frames to [`SubjectSample`]s with default settings
/// (`ReframeSettings::default`, whose `min_confidence` is `0.0`).
/// The app supplies one `(clip-local time, RGBA, width, height)`
/// per grab — grabs taken at [`reframe_sample_times`] via
/// `preview::grab_frame_rgba_with` (see module STOP) — and this
/// helper runs [`subject_box_from_frame`] per frame, preserving
/// the given times verbatim (a short/empty buffer is a `None`
/// miss at that time, never a dropped sample).
pub fn sample_subjects(frames: &[(f64, &[u8], u32, u32)]) -> Vec<SubjectSample> {
    sample_subjects_with_settings(frames, &ReframeSettings::default())
}

/// [`sample_subjects`] with explicit settings (only
/// `min_confidence` affects detection; the rest is applied again
/// downstream by the planning pipeline).
pub fn sample_subjects_with_settings(
    frames: &[(f64, &[u8], u32, u32)],
    settings: &ReframeSettings,
) -> Vec<SubjectSample> {
    frames
        .iter()
        .map(|&(time, rgba, width, height)| SubjectSample {
            time,
            subject: subject_box_from_frame(rgba, width, height, settings),
        })
        .collect()
}

/// Normalized reframe result: centre of the visible rect in source
/// fractions, and `scale` = zoom relative to cover fit (`1.0` =
/// exactly cover-cropped). Convert to pixel lanes with
/// [`build_reframe_keyframes`] (which applies the web
/// [`position_for_focus`] maths), not by hand.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReframeTransform {
    pub center_x: f64,
    pub center_y: f64,
    pub scale: f64,
}

impl ReframeTransform {
    /// Frame-centred, cover-fit transform (no subject following).
    pub fn centered() -> Self {
        Self { center_x: 0.5, center_y: 0.5, scale: 1.0 }
    }

    pub fn validate(&self) -> Result<(), ReframeError> {
        if !(self.center_x.is_finite() && self.center_y.is_finite()) {
            return Err(ReframeError::InvalidTransform("centre must be finite"));
        }
        if !(self.scale.is_finite() && self.scale > 0.0) {
            return Err(ReframeError::InvalidTransform("scale must be finite and positive"));
        }
        Ok(())
    }
}

fn positive_aspect(value: f64, what: &'static str) -> Result<f64, ReframeError> {
    if value.is_finite() && value > 0.0 {
        Ok(value)
    } else {
        Err(ReframeError::InvalidSettings(what))
    }
}

/// Aspect (w/h) from pixel dimensions.
pub fn aspect_ratio(width: f64, height: f64) -> Result<f64, ReframeError> {
    if width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0 {
        Ok(width / height)
    } else {
        Err(ReframeError::InvalidGeometry(
            "dimensions must be finite and positive",
        ))
    }
}

/// Canvas pixel dims for a target aspect (legacy
/// `getTargetConfig` custom-ratio shape,
/// `auto-reframe-engine.ts:317-335`): portrait aspects keep the
/// canvas HEIGHT, landscape/square keep the canvas WIDTH — the
/// kept side is the canvas's own dimension, not its long side
/// (1920x1080 canvas at 9:16 yields 607.5x1080, height kept).
pub fn canvas_dimensions_for_aspect(
    aspect: f64,
    canvas_width: f64,
    canvas_height: f64,
) -> Result<(f64, f64), ReframeError> {
    let aspect = positive_aspect(aspect, "aspect must be finite and positive")?;
    if !(canvas_width.is_finite()
        && canvas_height.is_finite()
        && canvas_width > 0.0
        && canvas_height > 0.0)
    {
        return Err(ReframeError::InvalidGeometry(
            "canvas dimensions must be finite and positive",
        ));
    }
    if aspect >= 1.0 {
        Ok((canvas_width, canvas_width / aspect))
    } else {
        Ok((canvas_height * aspect, canvas_height))
    }
}

/// Visible source fractions under cover fit: the wider dimension
/// shows the whole axis, the other is cropped to the canvas
/// aspect. E.g. 16:9 source into 9:16 canvas shows
/// `(81/256, 1)` of the frame.
pub fn cover_visible_fractions(
    source_aspect: f64,
    canvas_aspect: f64,
) -> Result<(f64, f64), ReframeError> {
    let source_aspect = positive_aspect(source_aspect, "source_aspect must be finite and positive")?;
    let canvas_aspect = positive_aspect(canvas_aspect, "canvas_aspect must be finite and positive")?;
    Ok((
        (canvas_aspect / source_aspect).min(1.0),
        (source_aspect / canvas_aspect).min(1.0),
    ))
}

/// Visible source fractions for a transform: cover fractions
/// divided by its zoom `scale`.
pub fn visible_fractions(
    transform: &ReframeTransform,
    source_aspect: f64,
    canvas_aspect: f64,
) -> Result<(f64, f64), ReframeError> {
    transform.validate()?;
    let (vw, vh) = cover_visible_fractions(source_aspect, canvas_aspect)?;
    Ok((vw / transform.scale, vh / transform.scale))
}

fn clamp_center(centre: f64, visible: f64) -> f64 {
    if visible >= 1.0 {
        0.5
    } else {
        centre.clamp(visible / 2.0, 1.0 - visible / 2.0)
    }
}

/// Aspect-only reframe geometry (the brief's core entry point):
/// map the subject to the canvas centre at a zoom that fits the
/// padded subject inside the visible rect, clamped so the scaled
/// frame always covers the canvas and the visible rect never
/// leaves the source (cf. web `positionForFocus` clamping,
/// `subject-reframe.ts:353-358`).
///
/// `canvas_aspect` is authoritative for the target; `settings`
/// supplies `source_aspect`, `padding`, `max_zoom`, `center_bias`
/// and `follow_subject` (sanitized internally). With
/// `follow_subject: false` the result is [`ReframeTransform::centered`].
/// Zoom fit: the padded subject (`w * (1 + 2*padding)` etc.) must
/// fit the visible rect, whose normalized aspect is
/// `canvas_aspect / source_aspect`, so
/// `visible_w_needed = max(w_pad, h_pad * canvas/source)` and
/// `scale = clamp(cover_w / visible_w_needed, 1, max_zoom)`.
pub fn compute_reframe_transform(
    subject: &SubjectBox,
    canvas_aspect: f64,
    settings: &ReframeSettings,
) -> Result<ReframeTransform, ReframeError> {
    subject.validate()?;
    positive_aspect(canvas_aspect, "canvas_aspect must be finite and positive")?;
    let settings = settings.sanitize();
    if !settings.follow_subject {
        return Ok(ReframeTransform::centered());
    }
    let subject = subject.sanitized();
    let (cover_w, cover_h) = cover_visible_fractions(settings.source_aspect, canvas_aspect)?;

    let padded_w = subject.w * (1.0 + 2.0 * settings.padding);
    let padded_h = subject.h * (1.0 + 2.0 * settings.padding);
    let needed_w = padded_w.max(padded_h * canvas_aspect / settings.source_aspect);
    // needed_w > 0: the box validated with positive size.
    let scale = (cover_w / needed_w).clamp(1.0, settings.max_zoom);
    let visible_w = cover_w / scale;
    let visible_h = cover_h / scale;

    let bias = settings.center_bias;
    let cx = subject.center_x() * (1.0 - bias) + 0.5 * bias;
    let cy = subject.center_y() * (1.0 - bias) + 0.5 * bias;
    Ok(ReframeTransform {
        center_x: clamp_center(cx, visible_w),
        center_y: clamp_center(cy, visible_h),
        scale,
    })
}

// ---------------------------------------------------------------------------
// Web-parity focus-path smoothing (`smoothSubjectPath`, :261-314)
// ---------------------------------------------------------------------------

fn dead_zone_step(error: f64, dead: f64) -> f64 {
    let mag = error.abs();
    if mag <= dead {
        0.0
    } else {
        error.signum() * (mag - dead)
    }
}

fn median3(a: f64, b: f64, c: f64) -> f64 {
    // Web formula (`subject-reframe.ts:285-286`).
    a.max(b).min(a.min(b).max(c))
}

/// Port of web `smoothSubjectPath` (`subject-reframe.ts:261-314`):
/// hold-last through misses (leading misses backfill the first
/// target, as web), median-of-3 glitch rejection, then exponential
/// easing toward the target outside the preset's dead zone, with
/// an optional centre-bias blend. Infallible like web; subjects
/// whose focus point is non-finite are treated as misses (web
/// would propagate NaN — deviation).
pub fn smooth_focus_path(
    samples: &[SubjectSample],
    motion: ReframeMotionPreset,
    follow: bool,
    center_bias: f64,
) -> Vec<FocusPoint> {
    let params = motion.params();
    let bias = clamp_finite(center_bias, 0.0, 1.0, 0.0);

    let targets: Vec<Option<(f64, f64)>> = samples
        .iter()
        .map(|s| {
            if !follow {
                return None;
            }
            let subject = s.subject?;
            let (fx, fy) = subject.focus();
            if !(fx.is_finite() && fy.is_finite()) {
                return None;
            }
            Some((fx * (1.0 - bias) + 0.5 * bias, fy * (1.0 - bias) + 0.5 * bias))
        })
        .collect();

    let first = targets.iter().flatten().next().copied();
    let mut last = first.unwrap_or((0.5, 0.5));
    let mut filled: Vec<(f64, f64)> = Vec::with_capacity(targets.len());
    for target in &targets {
        if let Some(target) = target {
            last = *target;
        }
        filled.push(last);
    }

    let robust: Vec<(f64, f64)> = filled
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let prev = filled[i.saturating_sub(1)];
            let next = filled[(i + 1).min(filled.len() - 1)];
            (median3(prev.0, p.0, next.0), median3(prev.1, p.1, next.1))
        })
        .collect();
    let filled = robust;

    let mut path = Vec::with_capacity(samples.len());
    let mut cam = filled.first().copied().unwrap_or((0.5, 0.5));
    for (i, sample) in samples.iter().enumerate() {
        if i > 0 {
            let dt = (sample.time - samples[i - 1].time).max(1e-3);
            let alpha = 1.0 - (-dt / params.tau).exp();
            cam = (
                cam.0 + dead_zone_step(filled[i].0 - cam.0, params.dead_zone) * alpha,
                cam.1 + dead_zone_step(filled[i].1 - cam.1, params.dead_zone) * alpha,
            );
        }
        path.push(FocusPoint { time: sample.time, x: cam.0, y: cam.1 });
    }
    path
}

// ---------------------------------------------------------------------------
// Transform-series pipeline: raw transforms -> smoothing -> clamp
// ---------------------------------------------------------------------------

fn validate_sample_times(samples: &[SubjectSample]) -> Result<(), ReframeError> {
    let mut previous: Option<f64> = None;
    for sample in samples {
        if !sample.time.is_finite() {
            return Err(ReframeError::InvalidSamples("sample times must be finite"));
        }
        if let Some(previous) = previous {
            if sample.time <= previous {
                return Err(ReframeError::InvalidSamples(
                    "sample times must be strictly increasing",
                ));
            }
        }
        previous = Some(sample.time);
    }
    Ok(())
}

/// Raw (unsmoothed) per-sample transforms: each usable subject
/// through [`compute_reframe_transform`]; misses, below-floor
/// confidence and degenerate boxes hold the last usable transform
/// (leading misses hold the first usable one, as web backfills;
/// none at all -> centred). `follow_subject: false` centres
/// everything. Times must be finite and strictly increasing.
pub fn transforms_for_samples(
    samples: &[SubjectSample],
    canvas_aspect: f64,
    settings: &ReframeSettings,
) -> Result<Vec<(f64, ReframeTransform)>, ReframeError> {
    validate_sample_times(samples)?;
    positive_aspect(canvas_aspect, "canvas_aspect must be finite and positive")?;
    let settings = settings.sanitize();

    if !settings.follow_subject {
        return Ok(samples
            .iter()
            .map(|s| (s.time, ReframeTransform::centered()))
            .collect());
    }

    let raw: Vec<Option<ReframeTransform>> = samples
        .iter()
        .map(|s| match s.subject {
            Some(subject) if subject.is_usable(settings.min_confidence) => {
                compute_reframe_transform(&subject, canvas_aspect, &settings).ok()
            }
            _ => None,
        })
        .collect();

    let mut current = raw
        .iter()
        .flatten()
        .next()
        .copied()
        .unwrap_or_else(ReframeTransform::centered);
    let mut out = Vec::with_capacity(samples.len());
    for (sample, transform) in samples.iter().zip(raw.iter()) {
        if let Some(transform) = transform {
            current = *transform;
        }
        out.push((sample.time, current));
    }
    Ok(out)
}

fn validate_series(
    series: &[(f64, ReframeTransform)],
) -> Result<(), ReframeError> {
    let mut previous: Option<f64> = None;
    for (time, transform) in series {
        if !time.is_finite() {
            return Err(ReframeError::InvalidTransform("series times must be finite"));
        }
        transform.validate()?;
        if let Some(previous) = previous {
            if *time <= previous {
                return Err(ReframeError::InvalidTransform(
                    "series times must be strictly increasing",
                ));
            }
        }
        previous = Some(*time);
    }
    Ok(())
}

/// Smooth a dense `(time, transform)` series per
/// `settings.smoothing`:
///
/// - `Exponential`: web rules adapted to transforms — median-of-3
///   per component, then centres ease with the motion preset's
///   tau/dead-zone and scale eases plainly with the same alpha
///   (`subject-reframe.ts:284-307`).
/// - `CausalBox { window }`: trailing moving average over the last
///   `window` samples including the current one (causal; lag on a
///   ramp is `(window - 1) / 2` samples).
///
/// Afterwards, `max_delta_per_frame` (when set) clamps each step's
/// centre and scale movement to that bound. Times must be finite
/// and strictly increasing (the exponential ease needs real `dt`).
pub fn smooth_transform_series(
    series: &[(f64, ReframeTransform)],
    settings: &ReframeSettings,
) -> Result<Vec<(f64, ReframeTransform)>, ReframeError> {
    validate_series(series)?;
    let settings = settings.sanitize();
    if series.is_empty() {
        return Ok(Vec::new());
    }

    let smoothed: Vec<ReframeTransform> = match settings.smoothing {
        ReframeSmoothing::Exponential => {
            let params = settings.motion.params();
            let robust: Vec<ReframeTransform> = series
                .iter()
                .enumerate()
                .map(|(i, (_, p))| {
                    let prev = series[i.saturating_sub(1)].1;
                    let next = series[(i + 1).min(series.len() - 1)].1;
                    ReframeTransform {
                        center_x: median3(prev.center_x, p.center_x, next.center_x),
                        center_y: median3(prev.center_y, p.center_y, next.center_y),
                        scale: median3(prev.scale, p.scale, next.scale),
                    }
                })
                .collect();
            let mut cam = robust[0];
            let mut out = vec![cam];
            for i in 1..series.len() {
                let dt = (series[i].0 - series[i - 1].0).max(1e-3);
                let alpha = 1.0 - (-dt / params.tau).exp();
                cam = ReframeTransform {
                    center_x: cam.center_x
                        + dead_zone_step(robust[i].center_x - cam.center_x, params.dead_zone)
                            * alpha,
                    center_y: cam.center_y
                        + dead_zone_step(robust[i].center_y - cam.center_y, params.dead_zone)
                            * alpha,
                    scale: cam.scale + (robust[i].scale - cam.scale) * alpha,
                };
                out.push(cam);
            }
            out
        }
        ReframeSmoothing::CausalBox { window } => {
            let window = window.max(1);
            series
                .iter()
                .enumerate()
                .map(|(i, _)| {
                    let lo = i + 1 - window.min(i + 1);
                    let slice = &series[lo..=i];
                    let n = slice.len() as f64;
                    ReframeTransform {
                        center_x: slice.iter().map(|(_, t)| t.center_x).sum::<f64>() / n,
                        center_y: slice.iter().map(|(_, t)| t.center_y).sum::<f64>() / n,
                        scale: slice.iter().map(|(_, t)| t.scale).sum::<f64>() / n,
                    }
                })
                .collect()
        }
    };

    let mut out: Vec<(f64, ReframeTransform)> =
        series.iter().map(|(t, _)| *t).zip(smoothed.iter().copied()).collect();
    if let Some(max_delta) = settings.max_delta_per_frame {
        for i in 1..out.len() {
            let previous = out[i - 1].1;
            let target = out[i].1;
            let clamp_step = |from: f64, to: f64| {
                from + (to - from).clamp(-max_delta, max_delta)
            };
            out[i].1 = ReframeTransform {
                center_x: clamp_step(previous.center_x, target.center_x),
                center_y: clamp_step(previous.center_y, target.center_y),
                scale: clamp_step(previous.scale, target.scale),
            };
        }
    }
    Ok(out)
}

/// Full pure pipeline: samples -> raw transforms -> smoothed,
/// delta-clamped transforms at the sample times.
pub fn plan_reframe_transforms(
    samples: &[SubjectSample],
    canvas_aspect: f64,
    settings: &ReframeSettings,
) -> Result<Vec<(f64, ReframeTransform)>, ReframeError> {
    let raw = transforms_for_samples(samples, canvas_aspect, settings)?;
    smooth_transform_series(&raw, settings)
}

/// Clip-local sample times at the tracking rate, always including
/// the end (web `reframeSampleTimes`, `subject-reframe.ts:449-456`):
/// 3 fps capped at 240 samples.
pub fn reframe_sample_times(duration: f64) -> Vec<f64> {
    if !(duration > 0.0) {
        return vec![0.0];
    }
    let step = (1.0 / REFRAME_SAMPLE_FPS).max(duration / REFRAME_MAX_SAMPLES as f64);
    let mut times = Vec::new();
    let mut t = 0.0;
    while t < duration {
        times.push((t * 10000.0).round() / 10000.0);
        t += step;
    }
    times.push(duration);
    times
}

/// Media time for a clip-local time, honouring speed and reverse
/// (web `clipLocalToSourceTime`, `subject-reframe.ts:459-468`).
/// For the app job's grab scheduling; the pure core itself is
/// time-base agnostic.
pub fn clip_local_to_source_time(
    in_point: f64,
    out_point: f64,
    speed: f64,
    reversed: bool,
    local_time: f64,
) -> f64 {
    let speed = if speed > 0.0 { speed } else { 1.0 };
    let raw = if reversed {
        out_point - local_time * speed
    } else {
        in_point + local_time * speed
    };
    raw.clamp(in_point, (out_point - 1e-3).max(in_point))
}

// ---------------------------------------------------------------------------
// Pixel geometry (web port): canvas fit, layout, position, visible rect
// ---------------------------------------------------------------------------

/// Fit mode for pixel geometry. Mirrors the web `FitMode` strings
/// the resolver understands (`canvas-fit.ts:35-38`); note
/// [`reframe_layout`] collapses everything except `Cover` to
/// `Contain`, exactly as web `reframeLayout` does (`:330`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReframeFitMode {
    Cover,
    Contain,
    Stretch,
    None,
}

impl ReframeFitMode {
    /// From the model's stored `transform.fitMode` string
    /// (`Option<&str>`); absent/empty/`"none"` -> `None` (the
    /// resolver reads it as contain, as web), unknown -> `Contain`.
    pub fn from_model_str(value: Option<&str>) -> Self {
        match value {
            Some("cover") => ReframeFitMode::Cover,
            Some("stretch") => ReframeFitMode::Stretch,
            Some("none") | None | Some("") => ReframeFitMode::None,
            _ => ReframeFitMode::Contain,
        }
    }
}

/// Pixel geometry for keyframe building: source and canvas dims
/// plus fit mode (web `ReframeGeometry`, `subject-reframe.ts:316-322`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReframeGeometry {
    pub source_width: f64,
    pub source_height: f64,
    pub canvas_width: f64,
    pub canvas_height: f64,
    pub fit_mode: ReframeFitMode,
}

impl ReframeGeometry {
    pub fn validate(&self) -> Result<(), ReframeError> {
        let dims = [
            self.source_width,
            self.source_height,
            self.canvas_width,
            self.canvas_height,
        ];
        if dims.iter().all(|d| d.is_finite() && *d > 0.0) {
            Ok(())
        } else {
            Err(ReframeError::InvalidGeometry(
                "source and canvas dimensions must be finite and positive",
            ))
        }
    }
}

/// Port of `resolveCanvasFitDimensions` (`canvas-fit.ts:12-58`):
/// drawn `(width, height)` for a source rect in the canvas.
/// Deviation: degenerate input is a typed `Err` (web falls back to
/// the canvas size and propagates zeroes downstream).
pub fn canvas_fit_dimensions(
    fit_mode: ReframeFitMode,
    source_width: f64,
    source_height: f64,
    canvas_width: f64,
    canvas_height: f64,
) -> Result<(f64, f64), ReframeError> {
    let dims = [source_width, source_height, canvas_width, canvas_height];
    if !dims.iter().all(|d| d.is_finite() && *d > 0.0) {
        return Err(ReframeError::InvalidGeometry(
            "canvas fit dimensions must be finite and positive",
        ));
    }
    if fit_mode == ReframeFitMode::Stretch {
        return Ok((canvas_width, canvas_height));
    }
    let source_aspect = source_width / source_height;
    let canvas_aspect = canvas_width / canvas_height;
    let fit_by_height = if fit_mode == ReframeFitMode::Cover {
        source_aspect > canvas_aspect
    } else {
        // Contain and None (web: absent/"none" reads as contain).
        source_aspect <= canvas_aspect
    };
    if fit_by_height {
        Ok((canvas_height * source_aspect, canvas_height))
    } else {
        Ok((canvas_width, canvas_width / source_aspect))
    }
}

/// Port of `reframeLayout` (`subject-reframe.ts:325-343`): returns
/// `(scale, draw_width, draw_height)` where the lane scale that
/// covers the canvas is this `scale` times any extra zoom.
pub fn reframe_layout(
    geometry: &ReframeGeometry,
) -> Result<(f64, f64, f64), ReframeError> {
    geometry.validate()?;
    let mode = if geometry.fit_mode == ReframeFitMode::Cover {
        ReframeFitMode::Cover
    } else {
        ReframeFitMode::Contain
    };
    let (fit_w, fit_h) = canvas_fit_dimensions(
        mode,
        geometry.source_width,
        geometry.source_height,
        geometry.canvas_width,
        geometry.canvas_height,
    )?;
    let scale = (geometry.canvas_width / fit_w).max(geometry.canvas_height / fit_h);
    Ok((scale, fit_w, fit_h))
}

/// Transform position (project pixels from centre) + lane scale
/// putting a normalized focus point at the crop centre, clamped
/// so the visible rect never leaves the source (web
/// `positionForFocus`, `subject-reframe.ts:346-361`). `extra_zoom`
/// is the normalized transform's zoom beyond cover fit; the
/// returned `scale` already includes it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PositionForFocus {
    pub x: f64,
    pub y: f64,
    pub scale: f64,
}

pub fn position_for_focus(
    focus_x: f64,
    focus_y: f64,
    geometry: &ReframeGeometry,
    extra_zoom: f64,
) -> Result<PositionForFocus, ReframeError> {
    if !(focus_x.is_finite() && focus_y.is_finite()) {
        return Err(ReframeError::InvalidGeometry("focus point must be finite"));
    }
    if !(extra_zoom.is_finite() && extra_zoom > 0.0) {
        return Err(ReframeError::InvalidGeometry(
            "extra zoom must be finite and positive",
        ));
    }
    let (layout_scale, draw_w, draw_h) = reframe_layout(geometry)?;
    let scaled_w = draw_w * layout_scale * extra_zoom;
    let scaled_h = draw_h * layout_scale * extra_zoom;
    let max_x = ((scaled_w - geometry.canvas_width) / 2.0).max(0.0);
    let max_y = ((scaled_h - geometry.canvas_height) / 2.0).max(0.0);
    let x = (-(focus_x - 0.5) * scaled_w).clamp(-max_x, max_x);
    let y = (-(focus_y - 0.5) * scaled_h).clamp(-max_y, max_y);
    let scale = layout_scale * extra_zoom;
    if !(x.is_finite() && y.is_finite() && scale.is_finite()) {
        return Err(ReframeError::InvalidGeometry("position overflowed finite range"));
    }
    Ok(PositionForFocus { x, y, scale })
}

/// Normalized source rectangle visible for a lane transform (web
/// `visibleSourceRect`, `subject-reframe.ts:364-377`). `scale` is
/// the full lane scale (layout scale times extra zoom).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VisibleSourceRect {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
}

pub fn visible_source_rect(
    position_x: f64,
    position_y: f64,
    scale: f64,
    geometry: &ReframeGeometry,
) -> Result<VisibleSourceRect, ReframeError> {
    if !(position_x.is_finite()
        && position_y.is_finite()
        && scale.is_finite()
        && scale > 0.0)
    {
        return Err(ReframeError::InvalidGeometry(
            "position and scale must be finite, scale positive",
        ));
    }
    let (_, draw_w, draw_h) = reframe_layout(geometry)?;
    let scaled_w = draw_w * scale;
    let scaled_h = draw_h * scale;
    let cx = 0.5 - position_x / scaled_w;
    let cy = 0.5 - position_y / scaled_h;
    let hw = geometry.canvas_width / scaled_w / 2.0;
    let hh = geometry.canvas_height / scaled_h / 2.0;
    let rect = VisibleSourceRect {
        left: cx - hw,
        top: cy - hh,
        right: cx + hw,
        bottom: cy + hh,
    };
    if !(rect.left.is_finite()
        && rect.top.is_finite()
        && rect.right.is_finite()
        && rect.bottom.is_finite())
    {
        return Err(ReframeError::InvalidGeometry("visible rect overflowed finite range"));
    }
    Ok(rect)
}

// ---------------------------------------------------------------------------
// Keyframe building
// ---------------------------------------------------------------------------

fn make_reframe_keyframe(
    clip_id: &str,
    property: &str,
    time: f64,
    value: f64,
    index: usize,
) -> Result<Keyframe, ReframeError> {
    let number = serde_json::Number::from_f64(value).ok_or(
        ReframeError::InvalidTransform("keyframe value must be finite"),
    )?;
    Ok(Keyframe {
        // Web parity id (`subject-reframe.ts:432`).
        id: format!("reframe-{clip_id}-{property}-{index}"),
        time,
        property: property.to_string(),
        value: Value::Number(number),
        easing: "linear".to_string(),
        bezier_handles: None,
        roving: None,
        interpolation_in: None,
        interpolation_out: None,
        spatial_mode: None,
        spatial_in: None,
        spatial_out: None,
        extra: BTreeMap::new(),
    })
}

/// Web `reduceTrack` (`subject-reframe.ts:382-397`): drop interior
/// points collinear with their kept predecessor and the next point
/// within `tolerance`. Points are `(time, value)`.
fn reduce_track(points: &[(f64, f64)], tolerance: f64) -> Vec<(f64, f64)> {
    if points.len() <= 2 {
        return points.to_vec();
    }
    let mut kept = vec![points[0]];
    for i in 1..points.len() - 1 {
        let a = kept[kept.len() - 1];
        let b = points[i + 1];
        let span = b.0 - a.0;
        let t = if span == 0.0 { 0.0 } else { (points[i].0 - a.0) / span };
        let expected = a.1 + (b.1 - a.1) * t;
        if (points[i].1 - expected).abs() > tolerance {
            kept.push(points[i]);
        }
    }
    kept.push(points[points.len() - 1]);
    kept
}

fn distinct_keyframe_times(keyframes: &[Keyframe]) -> usize {
    let mut times: Vec<f64> = keyframes.iter().map(|k| k.time).collect();
    times.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    times.dedup();
    times.len()
}

/// Stride-sample `(time, transform)` indices: every `stride`-th
/// starting at 0, always including the last.
fn strided_indices(len: usize, stride: usize) -> Vec<usize> {
    let stride = stride.max(1);
    let mut indices = vec![0];
    let mut i = 0usize;
    while i + stride < len {
        i += stride;
        indices.push(i);
    }
    if len > 0 && *indices.last().unwrap_or(&0) != len - 1 {
        indices.push(len - 1);
    }
    indices
}

fn build_with_stride(
    clip_id: &str,
    transforms: &[(f64, ReframeTransform)],
    geometry: &ReframeGeometry,
    stride: usize,
    existing: &[Keyframe],
) -> Result<Vec<Keyframe>, ReframeError> {
    let kept: Vec<Keyframe> = existing
        .iter()
        .filter(|k| !REFRAME_PROPERTIES.contains(&k.property.as_str()))
        .cloned()
        .collect();
    if transforms.is_empty() {
        return Ok(kept);
    }

    let mut px_points: Vec<(f64, f64)> = Vec::new();
    let mut py_points: Vec<(f64, f64)> = Vec::new();
    let mut scale_points: Vec<(f64, f64)> = Vec::new();
    for index in strided_indices(transforms.len(), stride) {
        let (time, transform) = transforms[index];
        let placed = position_for_focus(
            transform.center_x,
            transform.center_y,
            geometry,
            transform.scale,
        )?;
        px_points.push((time, placed.x));
        py_points.push((time, placed.y));
        scale_points.push((time, placed.scale));
    }

    let px = reduce_track(&px_points, REDUCE_TOLERANCE_PX);
    let py = reduce_track(&py_points, REDUCE_TOLERANCE_PX);
    // Zoom lanes are dimensionless; a near-zero absolute tolerance
    // keeps endpoints and drops only (near-)collinear interiors.
    let scale_lane = reduce_track(&scale_points, 1e-6);

    let mut out = kept;
    for (i, (time, value)) in scale_lane.iter().enumerate() {
        out.push(make_reframe_keyframe(clip_id, "scale.x", *time, *value, i)?);
    }
    for (i, (time, value)) in scale_lane.iter().enumerate() {
        out.push(make_reframe_keyframe(clip_id, "scale.y", *time, *value, i)?);
    }
    for (i, (time, value)) in px.iter().enumerate() {
        out.push(make_reframe_keyframe(clip_id, "position.x", *time, *value, i)?);
    }
    for (i, (time, value)) in py.iter().enumerate() {
        out.push(make_reframe_keyframe(clip_id, "position.y", *time, *value, i)?);
    }
    Ok(out)
}

/// Build web-shaped transform keyframes from a smoothed transform
/// series at clip-local times: direct values at the strided sample
/// times (stride `>= 1`, first/last always kept), collinearity-
/// reduced per lane, ids `reframe-{clip}-{property}-{i}` (web
/// parity), linear easing. Existing `position.x/.y`/`scale.x/.y`
/// lanes are dropped; every other lane is kept verbatim (web
/// `:403-446`); an empty series returns just the kept lanes.
///
/// Cap-guard: if the distinct keyframe times exceed
/// [`NATIVE_MAX_KEYFRAMED_TRANSFORM_TIMES`] (64, the native T2677
/// export segmentation cap), the stride doubles and the build
/// repeats until within cap — never a silent truncation.
pub fn build_reframe_keyframes(
    clip_id: &str,
    transforms: &[(f64, ReframeTransform)],
    geometry: &ReframeGeometry,
    stride: usize,
    existing: &[Keyframe],
) -> Result<Vec<Keyframe>, ReframeError> {
    if clip_id.is_empty() {
        return Err(ReframeError::InvalidTransform("clip id must not be empty"));
    }
    geometry.validate()?;
    validate_series(transforms)?;

    let mut effective_stride = stride.max(1);
    loop {
        let built = build_with_stride(clip_id, transforms, geometry, effective_stride, existing)?;
        if distinct_keyframe_times(&built) <= NATIVE_MAX_KEYFRAMED_TRANSFORM_TIMES
            || effective_stride >= transforms.len().max(1)
        {
            return Ok(built);
        }
        effective_stride = effective_stride.saturating_mul(2).max(effective_stride + 1);
    }
}

/// Web-verbatim builder from a smoothed focus path
/// (`buildReframeKeyframes`, `subject-reframe.ts:403-446`): fixed
/// geometry scale as one `scale.x/.y` pair at t=0, position lanes
/// reduced at 0.5 px tolerance, other lanes kept. Prefer
/// [`build_reframe_keyframes`] for zoom-varying transforms; this
/// exists for web-parity tests and callers holding a focus path.
pub fn build_reframe_keyframes_from_focus_path(
    clip_id: &str,
    path: &[FocusPoint],
    geometry: &ReframeGeometry,
    existing: &[Keyframe],
) -> Result<Vec<Keyframe>, ReframeError> {
    if clip_id.is_empty() {
        return Err(ReframeError::InvalidTransform("clip id must not be empty"));
    }
    geometry.validate()?;
    let kept: Vec<Keyframe> = existing
        .iter()
        .filter(|k| !REFRAME_PROPERTIES.contains(&k.property.as_str()))
        .cloned()
        .collect();
    if path.is_empty() {
        return Ok(kept);
    }
    for point in path {
        if !(point.time.is_finite() && point.x.is_finite() && point.y.is_finite()) {
            return Err(ReframeError::InvalidTransform("focus path must be finite"));
        }
    }

    let mut px_points = Vec::with_capacity(path.len());
    let mut py_points = Vec::with_capacity(path.len());
    let mut scale = f64::NAN;
    for point in path {
        let placed = position_for_focus(point.x, point.y, geometry, 1.0)?;
        scale = placed.scale;
        px_points.push((point.time, placed.x));
        py_points.push((point.time, placed.y));
    }
    let px = reduce_track(&px_points, REDUCE_TOLERANCE_PX);
    let py = reduce_track(&py_points, REDUCE_TOLERANCE_PX);

    let mut out = kept;
    out.push(make_reframe_keyframe(clip_id, "scale.x", 0.0, scale, 0)?);
    out.push(make_reframe_keyframe(clip_id, "scale.y", 0.0, scale, 0)?);
    for (i, (time, value)) in px.iter().enumerate() {
        out.push(make_reframe_keyframe(clip_id, "position.x", *time, *value, i)?);
    }
    for (i, (time, value)) in py.iter().enumerate() {
        out.push(make_reframe_keyframe(clip_id, "position.y", *time, *value, i)?);
    }
    Ok(out)
}

/// Merge freshly computed reframe keyframes into the clip's
/// current keyframes (web `mergeReframeKeyframes`,
/// `subject-reframe.ts:474-482`): the current lanes except the
/// four reframe properties, then the computed reframe lanes.
pub fn merge_reframe_keyframes(
    current: &[Keyframe],
    computed: &[Keyframe],
) -> Vec<Keyframe> {
    let mut out: Vec<Keyframe> = current
        .iter()
        .filter(|k| !REFRAME_PROPERTIES.contains(&k.property.as_str()))
        .cloned()
        .collect();
    out.extend(
        computed
            .iter()
            .filter(|k| REFRAME_PROPERTIES.contains(&k.property.as_str()))
            .cloned(),
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn box_at(cx: f64) -> SubjectBox {
        SubjectBox { x: cx - 0.1, y: 0.3, w: 0.2, h: 0.4, confidence: 0.9 }
    }

    fn samples_for(xs: &[Option<f64>]) -> Vec<SubjectSample> {
        xs.iter()
            .enumerate()
            .map(|(i, x)| SubjectSample {
                time: i as f64 / 3.0,
                subject: x.map(box_at),
            })
            .collect()
    }

    fn no_bias() -> ReframeSettings {
        ReframeSettings { center_bias: 0.0, ..Default::default() }
    }

    fn geometry() -> ReframeGeometry {
        // Web test GEO (`subject-reframe.test.ts:19-24`), fitMode absent.
        ReframeGeometry {
            source_width: 1920.0,
            source_height: 1080.0,
            canvas_width: 1080.0,
            canvas_height: 1920.0,
            fit_mode: ReframeFitMode::None,
        }
    }

    fn keyframe(id: &str, property: &str, value: f64) -> Keyframe {
        Keyframe {
            id: id.to_string(),
            time: 0.0,
            property: property.to_string(),
            value: serde_json::json!(value),
            easing: "linear".to_string(),
            bezier_handles: None,
            roving: None,
            interpolation_in: None,
            interpolation_out: None,
            spatial_mode: None,
            spatial_in: None,
            spatial_out: None,
            extra: BTreeMap::new(),
        }
    }

    fn lane_values<'a>(keyframes: &'a [Keyframe], property: &str) -> Vec<&'a Keyframe> {
        keyframes.iter().filter(|k| k.property == property).collect()
    }

    fn distinct_times(keyframes: &[Keyframe]) -> Vec<f64> {
        let mut times: Vec<f64> = keyframes.iter().map(|k| k.time).collect();
        times.sort_by(|a, b| a.partial_cmp(b).unwrap());
        times.dedup_by(|a, b| (*a - *b).abs() < 1e-9);
        times
    }

    #[test]
    fn static_subject_gives_constant_transform() {
        let settings = no_bias();
        let xs: Vec<Option<f64>> = vec![Some(0.4); 10];
        let planned = plan_reframe_transforms(&samples_for(&xs), 9.0 / 16.0, &settings).unwrap();
        assert_eq!(planned.len(), 10);
        // cover_w = (9/16)/(16/9) = 81/256; padded w = 0.2*1.2 = 0.24
        // beats padded h term 0.48*81/256; zoom = cover_w / 0.24.
        let expected_scale = (81.0 / 256.0) / 0.24;
        for (_, transform) in &planned {
            assert!((transform.center_x - 0.4).abs() < 1e-12);
            assert!((transform.center_y - 0.5).abs() < 1e-9);
            assert!((transform.scale - expected_scale).abs() < 1e-9, "scale {}", transform.scale);
        }
    }

    #[test]
    fn moving_subject_causal_box_lag_is_bounded() {
        let mut settings = no_bias();
        settings.padding = 0.0;
        settings.smoothing = ReframeSmoothing::CausalBox { window: 5 };
        let xs: Vec<Option<f64>> =
            (0..30).map(|i| Some(0.2 + 0.6 * i as f64 / 29.0)).collect();
        let planned = plan_reframe_transforms(&samples_for(&xs), 9.0 / 16.0, &settings).unwrap();
        // Trailing window 5 over a ramp lags by 2 steps = 2 * 0.6/29.
        let lag = 2.0 * 0.6 / 29.0;
        let last = planned.last().unwrap().1.center_x;
        assert!(last <= 0.8 + 1e-9, "overshoot: {last}");
        assert!(last >= 0.8 - lag - 1e-9, "lag too large: {last}");
        for window in planned.windows(2) {
            assert!(window[1].1.center_x >= window[0].1.center_x - 1e-12);
        }
    }

    #[test]
    fn max_delta_clamps_per_frame_steps() {
        let mut settings = no_bias();
        settings.max_delta_per_frame = Some(0.01);
        let xs: Vec<Option<f64>> = vec![Some(0.3), Some(0.3), Some(0.9), Some(0.9), Some(0.9)];
        let planned = plan_reframe_transforms(&samples_for(&xs), 9.0 / 16.0, &settings).unwrap();
        for window in planned.windows(2) {
            assert!((window[1].1.center_x - window[0].1.center_x).abs() <= 0.01 + 1e-12);
            assert!((window[1].1.scale - window[0].1.scale).abs() <= 0.01 + 1e-12);
        }
    }

    #[test]
    fn follow_off_centres_everything() {
        let mut settings = no_bias();
        settings.follow_subject = false;
        let planned = plan_reframe_transforms(
            &samples_for(&[Some(0.1), Some(0.9)]),
            9.0 / 16.0,
            &settings,
        )
        .unwrap();
        assert!(planned.iter().all(|(_, t)| *t == ReframeTransform::centered()));
    }

    #[test]
    fn aspect_conversions() {
        assert!((aspect_ratio(1080.0, 1920.0).unwrap() - 9.0 / 16.0).abs() < 1e-12);
        let (w, h) = canvas_dimensions_for_aspect(9.0 / 16.0, 1920.0, 1080.0).unwrap();
        // Portrait keeps canvas height (1080), width derives:
        // 1080 * 9/16 = 607.5 (web `getTargetConfig`).
        assert!((w - 607.5).abs() < 1e-9 && (h - 1080.0).abs() < 1e-9);
        let (vw, vh) = cover_visible_fractions(16.0 / 9.0, 9.0 / 16.0).unwrap();
        assert!((vw - 81.0 / 256.0).abs() < 1e-12 && vh == 1.0);
        let (vw, vh) = cover_visible_fractions(9.0 / 16.0, 16.0 / 9.0).unwrap();
        assert!(vw == 1.0 && (vh - 81.0 / 256.0).abs() < 1e-12);
        // Square source into square canvas, subject half the frame, no padding.
        let mut settings = no_bias();
        settings.source_aspect = 1.0;
        settings.padding = 0.0;
        let subject = SubjectBox { x: 0.25, y: 0.25, w: 0.5, h: 0.5, confidence: 1.0 };
        let transform = compute_reframe_transform(&subject, 1.0, &settings).unwrap();
        assert!((transform.scale - 2.0).abs() < 1e-12);
        assert!(aspect_ratio(0.0, 10.0).is_err());
    }

    #[test]
    fn centre_clamped_so_visible_rect_stays_in_source() {
        let settings = no_bias();
        let subject = SubjectBox { x: 0.0, y: 0.4, w: 0.1, h: 0.2, confidence: 0.9 };
        let transform = compute_reframe_transform(&subject, 9.0 / 16.0, &settings).unwrap();
        let (vw, vh) = visible_fractions(&transform, 16.0 / 9.0, 9.0 / 16.0).unwrap();
        assert!(transform.center_x >= vw / 2.0 - 1e-12);
        assert!(transform.center_x - vw / 2.0 >= -1e-12);
        assert!(transform.center_x + vw / 2.0 <= 1.0 + 1e-12);
        assert!(transform.center_y - vh / 2.0 >= -1e-12);
        assert!(transform.center_y + vh / 2.0 <= 1.0 + 1e-12);
    }

    #[test]
    fn degenerate_boxes_rejected() {
        let settings = no_bias();
        let zero_w = SubjectBox { x: 0.4, y: 0.4, w: 0.0, h: 0.2, confidence: 0.9 };
        assert!(compute_reframe_transform(&zero_w, 9.0 / 16.0, &settings).is_err());
        let nan_conf = SubjectBox { confidence: f64::NAN, ..box_at(0.5) };
        assert!(compute_reframe_transform(&nan_conf, 9.0 / 16.0, &settings).is_err());
        let outside = SubjectBox { x: 1.5, y: 0.4, w: 0.2, h: 0.2, confidence: 0.9 };
        assert!(compute_reframe_transform(&outside, 9.0 / 16.0, &settings).is_err());
        assert!(compute_reframe_transform(&box_at(0.5), 0.0, &settings).is_err());
        // Partially off-frame boxes clamp instead of rejecting.
        let clipped = compute_reframe_transform(
            &SubjectBox { x: -0.05, y: 0.4, w: 0.2, h: 0.2, confidence: 1.0 },
            9.0 / 16.0,
            &settings,
        )
        .unwrap();
        assert!(clipped.center_x >= 0.0 && clipped.center_x <= 1.0);
    }

    #[test]
    fn settings_sanitize_and_validate() {
        let mut settings = ReframeSettings {
            padding: f64::NAN,
            max_zoom: 0.5,
            center_bias: 2.0,
            max_delta_per_frame: Some(-1.0),
            smoothing: ReframeSmoothing::CausalBox { window: 0 },
            ..Default::default()
        };
        assert!(settings.validate().is_err());
        settings = settings.sanitize();
        assert_eq!(settings.padding, DEFAULT_PADDING);
        assert_eq!(settings.max_zoom, 1.0);
        assert_eq!(settings.center_bias, 1.0);
        assert_eq!(settings.max_delta_per_frame, None);
        assert_eq!(settings.smoothing, ReframeSmoothing::causal_box_from_legacy(0.8));
        assert!(settings.validate().is_ok());

        let defaults = ReframeSettings::default();
        assert_eq!(defaults.target_aspect, 9.0 / 16.0);
        assert_eq!(defaults.motion, ReframeMotionPreset::Default);
        assert_eq!(defaults.center_bias, 0.3);
        assert!(defaults.follow_subject);
        let params = ReframeMotionPreset::Slower.params();
        assert!(params.tau == 1.2 && params.dead_zone == 0.12);
        assert_eq!(legacy_box_window(0.8), 8);
        assert_eq!(legacy_box_window(0.0), 3);
    }

    #[test]
    fn web_focus_path_dead_zone_glitch_and_hold() {
        // Jitter inside the default dead zone -> constant (web :163-168).
        let jitter: Vec<Option<f64>> =
            (0..20).map(|i| Some(0.5 + if i % 2 == 1 { 0.02 } else { -0.02 })).collect();
        let path = smooth_focus_path(&samples_for(&jitter), ReframeMotionPreset::Default, true, 0.0);
        let min = path.iter().map(|p| p.x).fold(f64::INFINITY, f64::min);
        let max = path.iter().map(|p| p.x).fold(f64::NEG_INFINITY, f64::max);
        assert!(max - min < 1e-9);

        // Single-frame glitch rejected by median-of-3 (web :178-182).
        let glitch = smooth_focus_path(
            &samples_for(&[Some(0.3), Some(0.3), Some(0.3), Some(0.98), Some(0.3), Some(0.3), Some(0.3)]),
            ReframeMotionPreset::Faster,
            true,
            0.0,
        );
        assert!(glitch.iter().map(|p| p.x).fold(f64::NEG_INFINITY, f64::max) < 0.31);

        // Misses hold the last position (web :184-187).
        let held = smooth_focus_path(
            &samples_for(&[Some(0.3), Some(0.3), None, None, None]),
            ReframeMotionPreset::Default,
            true,
            0.0,
        );
        assert!((held[4].x - 0.3).abs() < 1e-9);

        // Follow off -> centred (web :189-192); bias pulls to centre (:195-198).
        let centred = smooth_focus_path(
            &samples_for(&[Some(0.1), Some(0.9)]),
            ReframeMotionPreset::Default,
            false,
            0.0,
        );
        assert!(centred.iter().all(|p| p.x == 0.5));
        let biased = smooth_focus_path(
            &samples_for(&[Some(0.9); 4]),
            ReframeMotionPreset::Faster,
            true,
            0.5,
        );
        assert!(biased[0].x < 0.9);
    }

    #[test]
    fn builder_lane_ids_times_and_kept_lanes() {
        let transform = ReframeTransform { center_x: 0.4, center_y: 0.5, scale: 1.0 };
        let series: Vec<(f64, ReframeTransform)> =
            (0..4).map(|i| (i as f64, transform)).collect();
        let existing = vec![
            keyframe("old-pos", "position.x", 5.0),
            keyframe("keep-opacity", "opacity", 0.5),
        ];
        let built = build_reframe_keyframes("c1", &series, &geometry(), 1, &existing).unwrap();

        assert!(built.iter().any(|k| k.id == "keep-opacity"));
        assert!(!built.iter().any(|k| k.id == "old-pos"));
        let px = lane_values(&built, "position.x");
        assert_eq!(px.len(), 2, "static lane reduces to endpoints");
        assert_eq!(px[0].id, "reframe-c1-position.x-0");
        assert_eq!(px[1].id, "reframe-c1-position.x-1");
        assert_eq!(px[0].time, 0.0);
        assert_eq!(px[1].time, 3.0);
        // Scaled (cover-equivalent) width; x = -(0.4-0.5)*scaledW.
        let drawn_w = 1920.0 * 16.0 / 9.0;
        let expected_x = 0.1 * drawn_w;
        assert!((px[0].value.as_f64().unwrap() - expected_x).abs() < 1e-6);
        let sx = lane_values(&built, "scale.x");
        assert_eq!(sx.len(), 2);
        // Web GEO lane scale (subject-reframe.test.ts:211):
        // 1920 / (1080 * 9/16) = 3.16049...
        let expected_scale = 1920.0 / (1080.0 * (9.0 / 16.0));
        assert!((sx[0].value.as_f64().unwrap() - expected_scale).abs() < 1e-9);
        assert!(built.iter().all(|k| k.easing == "linear" && k.value.is_number()));
        assert!(!built.iter().any(|k| k.property.starts_with("crop")));
    }

    #[test]
    fn builder_stride_selects_sample_times() {
        let series: Vec<(f64, ReframeTransform)> = (0..10)
            .map(|i| {
                (
                    i as f64,
                    ReframeTransform {
                        center_x: if i % 2 == 0 { 0.3 } else { 0.7 },
                        center_y: 0.5,
                        scale: 1.0,
                    },
                )
            })
            .collect();
        let built = build_reframe_keyframes("c1", &series, &geometry(), 3, &[]).unwrap();
        let times = distinct_times(&built);
        for t in &times {
            assert!([0.0, 3.0, 6.0, 9.0].contains(t), "unexpected time {t}");
        }
        assert!(times.contains(&0.0) && times.contains(&9.0));
        assert!(lane_values(&built, "position.x").len() >= 3);
    }

    #[test]
    fn builder_cap_guards_wild_paths_to_64_times() {
        let series: Vec<(f64, ReframeTransform)> = (0..200)
            .map(|i| {
                (
                    i as f64,
                    ReframeTransform {
                        center_x: if i % 2 == 0 { 0.3 } else { 0.7 },
                        center_y: if i % 3 == 0 { 0.4 } else { 0.6 },
                        scale: 1.0 + (i % 5) as f64 * 0.1,
                    },
                )
            })
            .collect();
        let built = build_reframe_keyframes("c1", &series, &geometry(), 1, &[]).unwrap();
        assert!(distinct_times(&built).len() <= NATIVE_MAX_KEYFRAMED_TRANSFORM_TIMES);
    }

    #[test]
    fn builder_empty_series_keeps_other_lanes() {
        let existing = vec![
            keyframe("a", "position.x", 5.0),
            keyframe("b", "opacity", 0.5),
        ];
        let built = build_reframe_keyframes("c1", &[], &geometry(), 1, &existing).unwrap();
        assert_eq!(built.len(), 1);
        assert_eq!(built[0].id, "b");
        assert!(build_reframe_keyframes("", &[], &geometry(), 1, &existing).is_err());
    }

    #[test]
    fn focus_path_builder_matches_web_shape() {
        let path = smooth_focus_path(
            &samples_for(&[Some(0.4); 3]),
            ReframeMotionPreset::Default,
            true,
            0.0,
        );
        let built =
            build_reframe_keyframes_from_focus_path("c1", &path, &geometry(), &[]).unwrap();
        let sx = lane_values(&built, "scale.x");
        assert_eq!(sx.len(), 1, "web emits a single scale pair at t=0");
        assert_eq!(sx[0].time, 0.0);
        assert_eq!(sx[0].id, "reframe-c1-scale.x-0");
        let expected_scale = 1920.0 / (1080.0 * (9.0 / 16.0));
        assert!((sx[0].value.as_f64().unwrap() - expected_scale).abs() < 1e-9);
    }

    #[test]
    fn position_for_focus_clamps_visible_rect() {
        let left = position_for_focus(0.0, 0.5, &geometry(), 1.0).unwrap();
        let rect = visible_source_rect(left.x, left.y, left.scale, &geometry()).unwrap();
        assert!(rect.left >= -1e-6, "left {}", rect.left);
        let right = position_for_focus(1.0, 0.5, &geometry(), 1.0).unwrap();
        let rect = visible_source_rect(right.x, right.y, right.scale, &geometry()).unwrap();
        assert!(rect.right <= 1.0 + 1e-6, "right {}", rect.right);
        assert!(position_for_focus(f64::NAN, 0.5, &geometry(), 1.0).is_err());
    }

    #[test]
    fn merge_replaces_reframe_lanes_keeps_opacity() {
        let merged = merge_reframe_keyframes(
            &[keyframe("a", "opacity", 0.5), keyframe("b", "position.x", 99.0)],
            &[keyframe("n1", "position.x", 10.0), keyframe("n2", "opacity", 1.0)],
        );
        let ids: Vec<&str> = merged.iter().map(|k| k.id.as_str()).collect();
        assert_eq!(ids, vec!["a", "n1"]);
    }

    #[test]
    fn sample_times_match_web_rate_and_cap() {
        let times = reframe_sample_times(3.0);
        assert_eq!(times.len(), 10);
        assert_eq!(*times.last().unwrap(), 3.0);
        assert!(reframe_sample_times(3600.0).len() <= 242);
        assert_eq!(reframe_sample_times(0.0), vec![0.0]);
    }

    #[test]
    fn invalid_sample_times_rejected_in_pipeline() {
        let settings = no_bias();
        let decreasing = vec![
            SubjectSample { time: 1.0, subject: Some(box_at(0.5)) },
            SubjectSample { time: 0.5, subject: Some(box_at(0.5)) },
        ];
        assert!(plan_reframe_transforms(&decreasing, 9.0 / 16.0, &settings).is_err());
        let nan_time = vec![SubjectSample { time: f64::NAN, subject: None }];
        assert!(plan_reframe_transforms(&nan_time, 9.0 / 16.0, &settings).is_err());
    }

    // --- Skin-heuristic detector (T2742) ---

    /// RGBA frame of non-skin background with one solid skin rect
    /// filled in; `rect` is `(x, y, w, h)` in pixels.
    fn frame_with_skin_rect(
        width: u32,
        height: u32,
        rects: &[(u32, u32, u32, u32)],
    ) -> Vec<u8> {
        // (200,150,120) passes `isSkinColor`; (40,40,90) never does.
        let mut rgba = vec![0u8; (width * height * 4) as usize];
        for i in 0..(width * height) as usize {
            rgba[i * 4] = 40;
            rgba[i * 4 + 1] = 40;
            rgba[i * 4 + 2] = 90;
            rgba[i * 4 + 3] = 255;
        }
        for &(x, y, w, h) in rects {
            for row in y..y + h {
                for col in x..x + w {
                    let idx = ((row * width + col) * 4) as usize;
                    rgba[idx] = 200;
                    rgba[idx + 1] = 150;
                    rgba[idx + 2] = 120;
                }
            }
        }
        rgba
    }

    fn default_subject(rgba: &[u8], width: u32, height: u32) -> Option<SubjectBox> {
        subject_box_from_frame(rgba, width, height, &ReframeSettings::default())
    }

    #[test]
    fn skin_rule_table_matches_web_thresholds() {
        // No web unit values exist for `isSkinColor` (grep: only a
        // stub detector in subject-reframe.test.ts:98-121), so the
        // table is derived condition by condition from
        // auto-reframe-engine.ts:412-423.
        let cases: &[(u8, u8, u8, bool)] = &[
            // Ordinary skin tones.
            (200, 150, 120, true),
            (180, 120, 90, true),
            (150, 100, 80, true),
            // Floor boundaries: r<=95 / g<=40 / b<=20 reject.
            (95, 70, 60, false),
            (96, 60, 40, true),
            (150, 40, 30, false),
            (150, 80, 20, false),
            (150, 80, 21, true),
            // Saturation / spread guards.
            (150, 140, 130, false), // |r-g| = 10 <= 15
            (140, 135, 130, false), // max-min = 10 <= 15
            // Ordering: r must exceed both g and b.
            (120, 140, 100, false),
            (120, 100, 140, false),
            // Bright wash-out r>220 && g>210 && b>170 rejects;
            // just under any one leg passes the other guards.
            (230, 211, 180, false),
            (220, 190, 180, true),
            (230, 200, 180, true),
            // Extremes.
            (0, 0, 0, false),
            (255, 255, 255, false),
        ];
        for &(r, g, b, expected) in cases {
            assert_eq!(is_skin_rgb(r, g, b), expected, "skin({r},{g},{b})");
        }
    }

    #[test]
    fn skin_rect_frame_detects_box() {
        let (w, h) = (100u32, 80u32);
        let rgba = frame_with_skin_rect(w, h, &[(30, 20, 30, 30)]);
        let regions = detect_skin_regions(&rgba, w, h);
        assert_eq!(regions.len(), 1);
        let region = regions[0];
        // Full-res flood: exact box (web lattice would shift by <8px).
        assert!((region.x - 0.30).abs() < 1e-9, "x {}", region.x);
        assert!((region.y - 0.25).abs() < 1e-9, "y {}", region.y);
        assert!((region.w - 0.30).abs() < 1e-9, "w {}", region.w);
        assert!((region.h - 30.0 / 80.0).abs() < 1e-9, "h {}", region.h);
        assert_eq!(region.confidence, 1.0, "solid rect fills its box");

        let subject = default_subject(&rgba, w, h).unwrap();
        assert_eq!(subject, region);
        assert!(subject.is_usable(0.0));
    }

    #[test]
    fn no_skin_frame_returns_none() {
        let (w, h) = (100u32, 80u32);
        let rgba = frame_with_skin_rect(w, h, &[]);
        assert!(detect_skin_regions(&rgba, w, h).is_empty());
        assert!(default_subject(&rgba, w, h).is_none());
        // Degenerate buffers are misses, not panics.
        assert!(detect_skin_regions(&[], 0, 0).is_empty());
        assert!(detect_skin_regions(&[200, 150, 120, 255], w, h).is_empty());
        assert!(default_subject(&[], w, h).is_none());
    }

    #[test]
    fn small_skin_noise_is_rejected() {
        // 3x3 speckles: below the 10-pixel and 5% gates (web :403,500).
        let mut rgba = frame_with_skin_rect(100, 100, &[(10, 10, 3, 3), (80, 80, 3, 3)]);
        assert!(detect_skin_regions(&rgba, 100, 100).is_empty());
        assert!(default_subject(&rgba, 100, 100).is_none());

        // 12x12 on 200x200 passes the web region gates (6% dims,
        // aspect 1) but its box area 0.36% fails the native
        // 1% min-area gate in subject_box_from_frame.
        rgba = frame_with_skin_rect(200, 200, &[(20, 20, 12, 12)]);
        assert_eq!(detect_skin_regions(&rgba, 200, 200).len(), 1);
        assert!(default_subject(&rgba, 200, 200).is_none());
    }

    #[test]
    fn dominant_pick_prefers_centre_weighted_web_score() {
        // Smaller centred rect beats a larger corner rect under
        // pickDominantSubject's centrality falloff
        // (subject-reframe.ts:163-164): centre 50x50 area .0625
        // scores .0625; corner 60x60 area .09 scores ~.052.
        let rgba = frame_with_skin_rect(200, 200, &[(0, 0, 60, 60), (75, 75, 50, 50)]);
        assert_eq!(detect_skin_regions(&rgba, 200, 200).len(), 2);
        let subject = default_subject(&rgba, 200, 200).unwrap();
        assert!((subject.x - 75.0 / 200.0).abs() < 1e-9, "picked x {}", subject.x);
        assert!((subject.w - 0.25).abs() < 1e-9);
    }

    #[test]
    fn sample_subjects_maps_frames_preserving_times() {
        let skin = frame_with_skin_rect(100, 80, &[(30, 20, 30, 30)]);
        let plain = frame_with_skin_rect(100, 80, &[]);
        let frames: [(f64, &[u8], u32, u32); 3] = [
            (0.0, &skin, 100, 80),
            (0.5, &plain, 100, 80),
            (1.0, &[], 100, 80),
        ];
        let samples = sample_subjects(&frames);
        assert_eq!(samples.len(), 3);
        assert_eq!(samples[0].time, 0.0);
        assert!(samples[0].subject.is_some());
        assert_eq!(samples[1].time, 0.5);
        assert!(samples[1].subject.is_none());
        assert_eq!(samples[2].time, 1.0);
        assert!(samples[2].subject.is_none(), "short buffer is a miss");

        // The settings-aware variant gates on min_confidence; a
        // solid rect's fill confidence is exactly 1.0.
        let strict = ReframeSettings { min_confidence: 1.0, ..Default::default() };
        let strict_samples = sample_subjects_with_settings(&frames[..1], &strict);
        assert!(strict_samples[0].subject.is_some(), "confidence 1.0 meets floor 1.0");
    }
}
