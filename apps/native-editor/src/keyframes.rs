//! Keyframes panel prototype (T552): keyframe list for the selected clip,
//! add-at-playhead for a chosen property, delete, and interpolation state,
//! with pure conversion to/from [`crate::model::Keyframe`].
//!
//! Source of truth (web / core):
//! - `packages/core/src/types/timeline.ts` — `Keyframe`
//!   `{id, time, property, value, easing, bezierHandles?, roving?,
//!   interpolationIn?, interpolationOut?, spatialMode?, spatialIn?,
//!   spatialOut?}` and the `EASING_TYPES` list, which includes both
//!   `"linear"` and `"hold"`. The Rust mirror [`crate::model::Keyframe`]
//!   has exactly those fields (`easing` is its TS string spelling).
//! - `packages/core/src/video/video-engine.ts` (`getAnimatedTransform`) —
//!   keyframe `time` is **clip-local** seconds: the engine evaluates
//!   keyframes at `time - clip.startTime`, so `0` is the clip's first
//!   instant. The channels it reads for the transform are
//!   `"position.x"`, `"position.y"`, `"scale.x"`, `"scale.y"` and
//!   `"opacity"` (there is no bare `"scale"` channel).
//! - `apps/web/.../inspector/KeyframesSection.tsx` — the web panel adds a
//!   keyframe at `localTime = playhead - clip.startTime` (only while the
//!   playhead is inside the clip) with the property's current value, and
//!   offers `"position.x"`, `"position.y"`, `"scale.x"`, `"scale.y"`,
//!   `"rotation"`, `"opacity"` and `"volume"` channels. This prototype
//!   offers the five choices named in the spec — Position X, Position Y,
//!   Scale, Opacity, Volume — where **Scale keys both `scale.x` and
//!   `scale.y`** (each from its own clip field, preserving a non-uniform
//!   scale) because the engine evaluates the axes separately. Rotation
//!   is out of scope here; an existing `"rotation"` keyframe still lists
//!   and round-trips through the view like any other property string.
//!
//! Time base: [`KeyframeView::at_sec`] is clip-local seconds and is
//! copied verbatim from/to `model::Keyframe.time` — it is *not* timeline
//! seconds. The panel converts the timeline playhead with
//! [`clip_local_time`] (playhead minus `clip.start_time`, only inside
//! `0..=clip.duration`) and converts a clicked row back with
//! [`timeline_sec_at`] for the caller to seek to.
//!
//! Values: [`KeyframeView::value`] is an `f64`, while `model::Keyframe.value`
//! is an opaque `serde_json::Value` (a number for the channels above, but
//! colours/points/bools for others). Conversion reads numbers via
//! `as_f64()` and maps every non-number to `0.0` — lossy for those other
//! channels, and [`KeyframeView::apply_to_model`] overwrites `value`, so
//! the model→view→model round trip is exact only for numeric values.
//! New keyframes take the clip's current field values in model units:
//! `transform.position.x/.y`, `transform.scale.x/.y` (1.5, not 150%),
//! `transform.opacity` (the raw channel the engine drives — *not* the
//! inspector's effective opacity with the `blendOpacity` factor applied),
//! and `clip.volume`.
//!
//! Interpolation is **panel state only**. [`Interpolation`] has just
//! `Linear` (`"linear"`) and `Hold` (`"hold"`); it is the easing written
//! by [`KeyframeView::to_model_with_id`] / [`KeyframesPanelState::to_models`]
//! and shown in the panel. Reading a model keyframe is honest about the
//! rest of `EASING_TYPES`: [`Interpolation::from_model`] reads only the
//! `easing` field and returns `None` for `"ease"`, `"ease-in-out"`,
//! `"bezier"`, `"smoothstep"`, … — they are never coerced to `Linear`.
//! The model's `interpolation_in`/`interpolation_out`
//! (`"auto-bezier" | "continuous-bezier"`) and `spatial_mode` are
//! different concepts (handle/path modes): they are not read as
//! `Interpolation` and are preserved untouched by
//! [`KeyframeView::apply_to_model`].
//!
//! Easing curves (T775): [`EasingCurve`] is the panel-local evaluation
//! vocabulary ([`ease`] / [`interpolate_value`] / [`value_at`]) — six
//! curves including `Hold`. It is **not** stored on a keyframe view
//! (views carry no easing) and the model conversion stays lossy:
//! [`EasingCurve::to_interpolation`] maps `Hold` back to
//! [`Interpolation::Hold`] and every other curve to
//! [`Interpolation::Linear`], because the model `easing` strings this
//! panel writes are only `"linear"`/`"hold"` (see
//! [`EasingCurve::from_interpolation`]). A chosen non-linear curve
//! therefore affects in-memory evaluation via
//! [`KeyframesPanelState::chosen_curve`] but collapses to `"linear"`
//! when written through [`KeyframesPanelState::to_models`].
//!
//! Easing-curve preview (T1709, migration 3.4.11 partial):
//! [`easing_curve_points`] samples a curve's graph in `0..=1` and
//! [`paint_easing_curve`] paints it; see those fns for the
//! per-variant cubic-bezier control-point mapping. Preview only —
//! evaluation ([`ease`] / [`lane_value_at`]) and the model
//! conversion above are unchanged.
//!
//! State only: the panel mutates a [`KeyframesPanelState`] in place — it
//! does not touch the project or the selected clip's `keyframes`. Seed it
//! with [`KeyframesPanelState::from_clip`] (re-seed with
//! [`KeyframesPanelState::sync_from_clip`] when the selected clip
//! changes), and persist with [`KeyframesPanelState::to_models`] or, to
//! preserve ids/handles of existing keys, per-view
//! [`KeyframeView::apply_to_model`] /
//! [`KeyframeView::apply_to_model_with_interpolation`]:
//!
//! ```ignore
//! egui::SidePanel::right("keyframes_panel").show(ctx, |ui| {
//!     if let Some(seek_sec) = keyframes::render_keyframes_panel(
//!         ui,
//!         &mut self.keyframes,
//!         self.selected_clip.as_ref(),
//!         self.transport.playhead_sec,
//!     ) {
//!         self.transport.playhead_sec = seek_sec;
//!     }
//! });
//! ```
//!
//! Timeline-clip bridge (T720): [`crate::timeline::TimelineClip`] also
//! carries bare clip-local `keyframe_secs` (the diamonds painted along
//! the clip in `timeline.rs`), with no property/value — a different,
//! thinner source than `model::Clip::keyframes` above. This module does
//! not import the timeline types; [`keyframe_rows_for_clip`] takes the
//! plain `(start_sec, duration_sec, keyframe_secs)` triple and returns
//! sorted [`KeyframeRow`]s, [`KeyframesPanelState::set_from_clip`] stores
//! them (with a clamped/cleared selected-row index), and
//! [`render_clip_keyframes_panel`] lists them with per-row delete
//! buttons that mutate the caller's `&mut Vec<f32>` via
//! [`delete_keyframe_at`] / [`add_keyframe_at`]. The integrator owns that
//! vec (e.g. `timeline_clips[i].keyframe_secs`) and applies the returned
//! seek target (`selected_row_timeline_sec` / row click) itself.
//!
//! Clipboard-style ops on the same bare secs vec (T869):
//! [`copy_keyframes_in_range`] copies a clip-local range rebased to `0`
//! at the (sanitized) range start, [`paste_keyframes_at`] pastes such
//! offsets at a destination time via per-item [`add_keyframe_at`]
//! inserts, and [`shift_keyframes_dropping_negative`] shifts every
//! entry by a delta, dropping entries that would go negative. All are
//! pure list operations on the integrator-owned vec.
//!
//! Typed clipboard ops on the full model keyframes (T1774):
//! [`copy_keyframes`] copies selected [`model::Keyframe`]s by index
//! into a [`KeyframeClipboard`] sorted by `time` with ids stripped to
//! the empty default, and [`paste_keyframes`] rebases them so the
//! first entry lands at a destination time, mints fresh ids, and
//! returns the inserted count. Unlike the bare-secs ops above,
//! property, value, easing and every other model field travel with
//! the copy, and time collisions are kept (both entries, sorted by
//! time) rather than deduped.
//!
//! Range-query helpers on the full model keyframes (T1884):
//! [`keyframe_indices_in_range`] returns the slice indices whose
//! `time` falls in the half-open range `[start_sec, end_sec)` —
//! mirroring `marker_indices_in_range` in
//! [`crate::markers`] (T1778) — and [`nearest_keyframe_index`]
//! returns the index nearest a query time (ties go to the earlier
//! index). [`keyframe_at_time`] (T1950) returns the first keyframe
//! whose sanitized time equals a query time within
//! [`KEYFRAME_TIME_EPSILON_SEC`]. These helpers scan the whole slice
//! in `O(n)` with no sorted-order assumption, and none modifies the
//! slice.
//!
//! Model-keyframe deletion by time (T2040):
//! [`delete_keyframe_at_time`] removes the first keyframe (in slice
//! order) whose sanitized time is within a caller-supplied epsilon
//! of a query time, and [`delete_keyframes_in_range`] removes every
//! keyframe in a half-open `[start, end)` range, returning the
//! count removed. Both reuse the T1884 valid-time rule (invalid
//! stored times are skipped/retained, never coerced to `0.0`);
//! an invalid query or bound leaves the vec untouched.
//!
//! Model-keyframe time ordering (T1932):
//! [`sort_model_keyframes_by_time`] stable-sorts a
//! `Vec<model::Keyframe>` by sanitized `time` only (finite times keep
//! their value, every non-finite time sorts as `+inf`, i.e. last), and
//! [`keyframes_are_sorted`] reports whether the sanitized times are
//! already non-decreasing. The sort's name differs from the existing
//! [`sort_keyframes`] because that public helper already sorts
//! `[KeyframeView]`s (by time, then property/value); the private
//! `(time, property)` model write-back order used by the lane helpers
//! below is unchanged.
//!
//! Lane unification (T1204, `KEYFRAME-LANES-DESIGN.md` §5–§6):
//! `model::Clip.keyframes` is the canonical store and
//! `TimelineClip::keyframe_secs` a derived cache — the sorted,
//! de-duplicated union of lane times from [`derived_keyframe_secs`] /
//! [`derived_keyframe_secs_from_model`]. Synchronized lane writes
//! ([`add_keyframe_time_synchronized`] /
//! [`add_keyframe_time_synchronized_for_property`] /
//! [`remove_keyframe_time_synchronized`]) operate on `model::Clip`
//! directly, [`apply_panel_views_to_clip`] merges panel views back by
//! [`KeyframeView::id`] without touching untouched lanes' easing or
//! handles (and never rewrites non-numeric baseline values), and the
//! bare-secs helpers above remain the transition/test surface. The
//! integrator rebuilds timeline clips with the derived secs and
//! re-derives them after every lane write.
//!
//! Model-lane evaluation (T2002): [`model_lane_value_at`] evaluates one
//! property lane directly on `&[model::Keyframe]` — trimmed property
//! match, valid-time filtering, Number-only values, and each segment
//! eased with its predecessor key's easing — sharing the interpolation
//! core with the view-based [`lane_value_at`] (which keeps its exact
//! property match, single caller-supplied curve, and view-value
//! coercion semantics unchanged). [`keyframe_count_for_property`]
//! (T2146) counts stored keyframes for one property using that same
//! trimmed, case-sensitive property compare, with no time/value
//! filtering.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use egui::{Button, DragValue, Ui};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model;

// ---------------------------------------------------------------------------
// Small sanitize helpers (same rule as captions.rs / preview.rs)
// ---------------------------------------------------------------------------

/// Non-finite or negative times become `0.0`.
fn sanitize_sec(sec: f64) -> f64 {
    if sec.is_finite() && sec > 0.0 {
        sec
    } else {
        0.0
    }
}

/// `value` when finite, otherwise `fallback`.
fn finite_or(value: f64, fallback: f64) -> f64 {
    if value.is_finite() {
        value
    } else {
        fallback
    }
}

/// `f32` twin of [`sanitize_sec`], mirroring timeline.rs's
/// `sanitize_non_negative`: non-finite or negative becomes `0.0`
/// (an exact `0.0`/`-0.0` stays `0.0`, which is the same value).
fn sanitize_sec_f32(sec: f32) -> f32 {
    if sec.is_finite() && sec > 0.0 {
        sec
    } else {
        0.0
    }
}

/// Clamp a selected-row index into a list of `len` rows: `Some(i)`
/// becomes `Some(min(i, len - 1))` for a non-empty list and `None` for
/// an empty one (the captions C2 pattern: never leave a stale
/// out-of-bounds selection behind).
fn sanitize_selected_row_index(selected: Option<usize>, len: usize) -> Option<usize> {
    match selected {
        None => None,
        Some(_) if len == 0 => None,
        Some(idx) => Some(idx.min(len - 1)),
    }
}

/// Numeric value of a model keyframe `value`; every non-number (string
/// colour, point object, bool, null, …) becomes `0.0`. See the module
/// docs on the lossy view conversion. Pure.
pub fn numeric_value(value: &Value) -> f64 {
    value.as_f64().unwrap_or(0.0)
}

/// `f64` → model JSON number; non-finite has no JSON representation and
/// becomes `null` (callers editing from the panel always hold finite
/// values — DragValue and the clip fields are sanitized on the way in).
fn number_value(value: f64) -> Value {
    serde_json::Number::from_f64(value).map_or(Value::Null, Value::Number)
}

// ---------------------------------------------------------------------------
// Interpolation (panel state only)
// ---------------------------------------------------------------------------

/// Per-segment interpolation offered by this panel: the two model
/// `easing` strings it can write. State only — see the module docs. The
/// full `EASING_TYPES` union in core is much wider; anything else reads
/// back as `None` via [`Self::from_model`] rather than being coerced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum Interpolation {
    /// `"linear"` — straight interpolation to the next keyframe.
    #[default]
    #[serde(rename = "linear")]
    Linear,
    /// `"hold"` — keep this keyframe's value until the next keyframe.
    #[serde(rename = "hold")]
    Hold,
}

/// Alias for [`Interpolation`] (panel-state naming).
pub type KeyframeInterpolation = Interpolation;

impl Interpolation {
    /// Every interpolation, in panel display order.
    pub const ALL: [Self; 2] = [Self::Linear, Self::Hold];

    /// The exact `model::Keyframe.easing` string: `"linear"` / `"hold"`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Linear => "linear",
            Self::Hold => "hold",
        }
    }

    /// Alias for [`Self::as_str`]: the model wire string.
    pub fn wire_str(self) -> &'static str {
        self.as_str()
    }

    /// Parse a model `easing` string (exact, case-sensitive). `"ease"`,
    /// `"ease-in-out"`, `"bezier"` and every other `EASING_TYPES` member
    /// are `None` — this panel only writes `linear`/`hold` and does not
    /// pretend the others are linear.
    pub fn from_wire_str(wire: &str) -> Option<Self> {
        match wire {
            "linear" => Some(Self::Linear),
            "hold" => Some(Self::Hold),
            _ => None,
        }
    }

    /// Alias for [`Self::from_wire_str`].
    pub fn from_easing_str(easing: &str) -> Option<Self> {
        Self::from_wire_str(easing)
    }

    /// Interpolation of a model keyframe, reading **only** its `easing`
    /// field. `interpolation_in`/`interpolation_out`/`spatial_mode` are
    /// handle/path modes, not easings, and are deliberately ignored.
    /// `None` for any easing outside `linear`/`hold`. Pure.
    pub fn from_model(keyframe: &model::Keyframe) -> Option<Self> {
        Self::from_wire_str(&keyframe.easing)
    }

    /// Display label.
    pub fn label(self) -> &'static str {
        match self {
            Self::Linear => "Linear",
            Self::Hold => "Hold",
        }
    }
}

impl std::fmt::Display for Interpolation {
    /// Formats as the model wire string, like [`Self::as_str`].
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

// ---------------------------------------------------------------------------
// Easing curves (panel-local evaluation; model conversion is lossy)
// ---------------------------------------------------------------------------

/// Easing curve used to evaluate a segment between two keyframes
/// ([`ease`], [`interpolate_value`], [`value_at`]).
///
/// This is a panel-local evaluation vocabulary, wider than the model:
/// [`Interpolation`] (and the `model::Keyframe.easing` strings this
/// panel writes) has only `Linear`/`Hold`, so the mapping in
/// [`Self::to_interpolation`] is **lossy** — `Hold` maps back to
/// [`Interpolation::Hold`] and every other curve (`SmoothStep`,
/// `EaseInQuad`, `EaseOutQuad`, `EaseInOutCubic`, plain `Linear`)
/// maps to [`Interpolation::Linear`]. Converting a model keyframe
/// back with [`Self::from_interpolation`] can therefore only ever
/// yield `Linear`/`Hold`; the non-linear curves exist only in
/// memory (e.g. [`KeyframesPanelState::chosen_curve`]) and evaluating
/// with them does not persist their identity into the model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum EasingCurve {
    /// `t` — straight interpolation (the default).
    #[default]
    Linear,
    /// `3t² − 2t³` (smoothstep): slow at both ends, `0.5 → 0.5`.
    SmoothStep,
    /// `t²`: slow start, `0.5 → 0.25`.
    EaseInQuad,
    /// `1 − (1−t)²`: fast start, `0.5 → 0.75`.
    EaseOutQuad,
    /// `4t³` below `t = 0.5`, `1 − (−2t+2)³/2` from `0.5` on: slow at
    /// both ends, `0.5 → 0.5`.
    EaseInOutCubic,
    /// Step: `0` for every `t < 1`, `1` at `t >= 1` (see [`ease`]).
    Hold,
}

impl EasingCurve {
    /// Every curve, in panel display order.
    pub const ALL: [Self; 6] = [
        Self::Linear,
        Self::SmoothStep,
        Self::EaseInQuad,
        Self::EaseOutQuad,
        Self::EaseInOutCubic,
        Self::Hold,
    ];

    /// Display label. (Not a model wire string — the model only
    /// writes `"linear"`/`"hold"` via [`Interpolation`].)
    pub fn label(self) -> &'static str {
        match self {
            Self::Linear => "Linear",
            Self::SmoothStep => "SmoothStep",
            Self::EaseInQuad => "EaseInQuad",
            Self::EaseOutQuad => "EaseOutQuad",
            Self::EaseInOutCubic => "EaseInOutCubic",
            Self::Hold => "Hold",
        }
    }

    /// Curve for a model [`Interpolation`]: `Linear → Linear`,
    /// `Hold → Hold`. This direction is exact — but it is also all
    /// the model can express, so a keyframe stored through
    /// [`Self::to_interpolation`] never reads back as a non-linear
    /// curve (see the type docs on the lossy round trip).
    pub fn from_interpolation(interpolation: Interpolation) -> Self {
        match interpolation {
            Interpolation::Linear => Self::Linear,
            Interpolation::Hold => Self::Hold,
        }
    }

    /// Model [`Interpolation`] for this curve: `Hold → Hold`, and
    /// **every other curve → `Linear`**. Lossy by necessity — the
    /// model `easing` strings this panel writes are only
    /// `"linear"`/`"hold"`, so `SmoothStep`/`EaseInQuad`/
    /// `EaseOutQuad`/`EaseInOutCubic` collapse to plain linear when
    /// persisted (e.g. via [`KeyframesPanelState::to_models`]) even
    /// though they evaluate distinctly in memory via [`ease`].
    pub fn to_interpolation(self) -> Interpolation {
        match self {
            Self::Hold => Interpolation::Hold,
            Self::Linear
            | Self::SmoothStep
            | Self::EaseInQuad
            | Self::EaseOutQuad
            | Self::EaseInOutCubic => Interpolation::Linear,
        }
    }

    /// Eased progress for segment parameter `t`; see [`ease`].
    pub fn ease(self, t: f32) -> f32 {
        ease(self, t)
    }

    /// Interpolated value between `from`/`to`; see
    /// [`interpolate_value`].
    pub fn interpolate_value(self, from: f32, to: f32, t: f32) -> f32 {
        interpolate_value(self, from, to, t)
    }
}

impl Interpolation {
    /// [`EasingCurve`] for this interpolation; see
    /// [`EasingCurve::from_interpolation`] (exact in this direction).
    pub fn to_easing_curve(self) -> EasingCurve {
        EasingCurve::from_interpolation(self)
    }

    /// [`Interpolation`] for a curve; lossy ([`EasingCurve::to_interpolation`]):
    /// every non-`Hold` curve maps to [`Self::Linear`].
    pub fn from_easing_curve(curve: EasingCurve) -> Self {
        curve.to_interpolation()
    }
}

impl std::fmt::Display for EasingCurve {
    /// Formats as the display [`Self::label`].
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

/// Next easing curve after `curve` in declaration (display) order —
/// [`EasingCurve::ALL`] order: `Linear → SmoothStep → EaseInQuad →
/// EaseOutQuad → EaseInOutCubic → Hold` — wrapping from
/// [`EasingCurve::Hold`] back to [`EasingCurve::Linear`]. Inverse of
/// [`prev_easing`]. Pure.
pub fn next_easing(curve: EasingCurve) -> EasingCurve {
    let index = EasingCurve::ALL
        .iter()
        .position(|&candidate| candidate == curve)
        .unwrap_or(0);
    EasingCurve::ALL[(index + 1) % EasingCurve::ALL.len()]
}

/// Previous easing curve before `curve` in declaration (display)
/// order — [`EasingCurve::ALL`] order: `Linear → SmoothStep →
/// EaseInQuad → EaseOutQuad → EaseInOutCubic → Hold` — wrapping
/// from [`EasingCurve::Linear`] back to [`EasingCurve::Hold`].
/// Inverse of [`next_easing`]. Pure.
pub fn prev_easing(curve: EasingCurve) -> EasingCurve {
    let index = EasingCurve::ALL
        .iter()
        .position(|&candidate| candidate == curve)
        .unwrap_or(0);
    EasingCurve::ALL[(index + EasingCurve::ALL.len() - 1) % EasingCurve::ALL.len()]
}

/// Display label for `curve`; delegates to [`EasingCurve::label`],
/// so the exact strings are the documented variant labels
/// (`"Linear"`, `"SmoothStep"`, `"EaseInQuad"`, `"EaseOutQuad"`,
/// `"EaseInOutCubic"`, `"Hold"`). Pure.
pub fn easing_label(curve: EasingCurve) -> &'static str {
    curve.label()
}

/// Segment parameter for [`ease`]: non-finite becomes `0.0` (not
/// clamped to an endpoint — `+∞` eases from the start, like `NaN`),
/// finite values clamp to `0.0..=1.0`.
fn sanitize_ease_t(t: f32) -> f32 {
    if t.is_finite() {
        t.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// `f32` value for evaluation: non-finite becomes `0.0`.
fn sanitize_f32_value(value: f32) -> f32 {
    if value.is_finite() {
        value
    } else {
        0.0
    }
}

/// Eased progress of `curve` at segment parameter `t`.
///
/// `t` is sanitized first (see `sanitize_ease_t`: non-finite → `0.0`,
/// otherwise clamped to `0..=1`). Endpoints are exact for every
/// curve: `ease(curve, 0) == 0` and `ease(curve, 1) == 1` — including
/// [`EasingCurve::Hold`], whose documented step is `0` for every
/// `t < 1` and `1` at `t >= 1` (i.e. it holds the previous keyframe's
/// value for the whole segment and jumps at the next keyframe).
/// Formulas: Linear `t`; SmoothStep `3t²−2t³`; EaseInQuad `t²`;
/// EaseOutQuad `1−(1−t)²`; EaseInOutCubic `4t³` for `t < 0.5` else
/// `1−(−2t+2)³/2`. Pure.
pub fn ease(curve: EasingCurve, t: f32) -> f32 {
    let t = sanitize_ease_t(t);
    // Exact endpoints for every curve (Hold's step lands on 1 here).
    if t == 0.0 {
        return 0.0;
    }
    if t == 1.0 {
        return 1.0;
    }
    match curve {
        EasingCurve::Linear => t,
        EasingCurve::SmoothStep => t * t * (3.0 - 2.0 * t),
        EasingCurve::EaseInQuad => t * t,
        EasingCurve::EaseOutQuad => 1.0 - (1.0 - t) * (1.0 - t),
        EasingCurve::EaseInOutCubic => {
            if t < 0.5 {
                4.0 * t * t * t
            } else {
                let u = -2.0 * t + 2.0;
                1.0 - (u * u * u) / 2.0
            }
        }
        // `t < 1` here (the endpoint returned above): still holding.
        EasingCurve::Hold => 0.0,
    }
}

/// Value interpolated from `from` to `to` by `curve` at `t`:
/// `from + (to − from) · ease(curve, t)`.
///
/// Non-finite `from`/`to` sanitize to `0.0` (each independently);
/// `t` is sanitized by [`ease`]. The eased endpoints are exact:
/// `t == 0` (or any `t` easing to `0`, e.g. [`EasingCurve::Hold`]
/// below `1`) returns the sanitized `from`, and `t` easing to `1`
/// returns the sanitized `to`. The interior blends in `f64` so the
/// `to − from` difference cannot overflow `f32` when the endpoints
/// are large opposite-signed values. Pure.
pub fn interpolate_value(curve: EasingCurve, from: f32, to: f32, t: f32) -> f32 {
    let from = sanitize_f32_value(from);
    let to = sanitize_f32_value(to);
    let eased = ease(curve, t);
    if eased == 0.0 {
        from
    } else if eased == 1.0 {
        to
    } else {
        let value =
            f64::from(from) + (f64::from(to) - f64::from(from)) * f64::from(eased);
        sanitize_f32_value(value as f32)
    }
}

// ---------------------------------------------------------------------------
// Easing curve editor preview (T1709; migration 3.4.11 partial)
// ---------------------------------------------------------------------------
//
// [`EasingCurve`] is a unit-variant enum — it stores no bezier handles
// (model `bezier_handles` live on `model::Keyframe` and are untouched
// here) — so the cubic-bezier control points below are derived per
// variant, with shared endpoints `(0, 0)` / `(1, 1)`:
//
// - `Linear` — `((1/3, 1/3), (2/3, 2/3))`: the diagonal `y = x`.
// - `SmoothStep` (`3t² − 2t³`) — `((1/3, 0), (2/3, 1))`.
// - `EaseInQuad` (`t²`) — `((1/3, 0), (2/3, 1/3))`.
// - `EaseOutQuad` (`1 − (1−t)²`) — `((1/3, 2/3), (2/3, 1))`.
// - `EaseInOutCubic` — **no single cubic bezier**: [`ease`] defines it
//   piecewise (`4t³` below `0.5`, mirrored above), so its points are
//   sampled straight from [`ease`].
// - `Hold` — **no cubic bezier**: it is the discontinuous step
//   (`0` for `t < 1`, `1` at `t = 1`); its points are likewise sampled
//   straight from [`ease`], so the painted polyline runs flat along
//   `y = 0` and jumps at the final point.
//
// For the four bezier variants the control-point x coordinates are
// thirds, so `Bx(u) = u` and `By(u)` is algebraically the [`ease`]
// polynomial — the sampled points therefore agree with the values
// [`lane_value_at`] evaluates (T1204) instead of drifting like a
// CSS-style approximation would. This section is preview only.

/// Samples per curve painted by [`paint_easing_curve`].
pub const EASING_CURVE_PAINT_SAMPLES: usize = 64;

/// Stroke color of the curve drawn by [`paint_easing_curve`]: the
/// timeline clip blue (`80, 140, 220`, as in `timeline.rs`). This file
/// painted no shapes before T1709, so the neighboring timeline /
/// speed-curve palette is followed.
pub const EASING_CURVE_COLOR: egui::Color32 = egui::Color32::from_rgb(80, 140, 220);

/// Legacy (dark) color of the faint `0.25` / `0.5` / `0.75` grid lines
/// drawn by [`paint_easing_curve`]: the timeline track gray
/// (`52, 52, 60`). The painter no longer reads this directly — it goes
/// through [`keyframes_slab_colors`] (the `grid` field, T2258) so the
/// grid follows the theme; this constant remains the exact dark-branch
/// value.
pub const EASING_CURVE_GRID_COLOR: egui::Color32 = egui::Color32::from_rgb(52, 52, 60);

/// Theme-aware chrome colours for the easing-curve slab painted by
/// [`paint_easing_curve`] (T2258, theme audit #3): the slab background
/// fill and the faint quarter grid lines — the paint this file used to
/// hardcode dark. The curve stroke ([`EASING_CURVE_COLOR`]) is a
/// semantic data colour and is deliberately NOT in here: it keeps its
/// hue in both themes, as do the timeline's keyframe diamonds (painted
/// in `timeline.rs`, not here). Pure value type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyframesSlabColors {
    /// Slab background fill, painted behind the grid and curve. In the
    /// dark branch this is [`egui::Color32::TRANSPARENT`] — the exact
    /// legacy paint, which allocated the rect but filled nothing — so
    /// dark rendering is unchanged; in the light branch it is the light
    /// theme's `panel_fill`, so the slab reads as a panel surface there.
    pub slab_bg: egui::Color32,
    /// Faint `0.25` / `0.5` / `0.75` grid lines on both axes.
    pub grid: egui::Color32,
}

/// Slab chrome colours for theme `dark` (T2258): the dark branch returns
/// the EXACT legacy paint (transparent slab, [`EASING_CURVE_GRID_COLOR`]
/// grid), so dark rendering is pixel-identical to before; the light
/// branch seeds both fields from `Visuals::light()`, mirroring the
/// `timeline_palette` derivations in `timeline.rs` (read-only
/// reference, not called here — that palette is timeline-internal and
/// this fn takes only the `dark` flag): `panel_fill` for the slab
/// background and `window_stroke.color` for the grid. Pure.
pub fn keyframes_slab_colors(dark: bool) -> KeyframesSlabColors {
    if dark {
        KeyframesSlabColors {
            slab_bg: egui::Color32::TRANSPARENT,
            grid: EASING_CURVE_GRID_COLOR,
        }
    } else {
        let visuals = egui::Visuals::light();
        KeyframesSlabColors {
            slab_bg: visuals.panel_fill,
            grid: visuals.window_stroke.color,
        }
    }
}

/// Cubic-bezier control points `(P1, P2)` for `curve` between the
/// shared endpoints `(0, 0)` / `(1, 1)` — see the section docs for the
/// per-variant mapping. `None` for [`EasingCurve::EaseInOutCubic`]
/// (piecewise) and [`EasingCurve::Hold`] (discontinuous step), which
/// have no single-cubic-bezier graph and are sampled from [`ease`]
/// instead by [`easing_curve_points`]. Pure.
fn easing_curve_control_points(curve: EasingCurve) -> Option<((f32, f32), (f32, f32))> {
    match curve {
        EasingCurve::Linear => Some(((1.0 / 3.0, 1.0 / 3.0), (2.0 / 3.0, 2.0 / 3.0))),
        EasingCurve::SmoothStep => Some(((1.0 / 3.0, 0.0), (2.0 / 3.0, 1.0))),
        EasingCurve::EaseInQuad => Some(((1.0 / 3.0, 0.0), (2.0 / 3.0, 1.0 / 3.0))),
        EasingCurve::EaseOutQuad => Some(((1.0 / 3.0, 2.0 / 3.0), (2.0 / 3.0, 1.0))),
        EasingCurve::EaseInOutCubic | EasingCurve::Hold => None,
    }
}

/// One axis of the cubic bezier with endpoints `p0` / `p3` at parameter
/// `u` (`3(1−u)²u·p1 + 3(1−u)u²·p2` between `(1−u)³·p0` and `u³·p3`).
/// `u` is sanitized like [`ease`]'s `t` (non-finite → `0`, otherwise
/// clamped to `0..=1`) and the result is sanitized to a finite `f32`.
/// Pure.
fn cubic_bezier_axis(p0: f32, p1: f32, p2: f32, p3: f32, u: f32) -> f32 {
    let u = sanitize_ease_t(u);
    let v = 1.0 - u;
    sanitize_f32_value(
        v * v * v * p0 + 3.0 * v * v * u * p1 + 3.0 * v * u * u * p2 + u * u * u * p3,
    )
}

/// Sampled graph of `curve` in the unit square: `samples` points
/// `(x, y)` at parameters `t = i / (samples − 1)` for `i` in
/// `0..samples` (the `SPEED_CURVE_SAMPLES` convention in `speed.rs`:
/// `samples` is a point count, endpoints included) —
/// migration 3.4.11 partial easing-curve editor (T1709).
///
/// Sampling follows the bezier mapping documented on the section
/// above: the four variants with [`easing_curve_control_points`]
/// evaluate the cubic bezier with endpoints `(0, 0)` / `(1, 1)` at
/// `t`; [`EasingCurve::EaseInOutCubic`] and [`EasingCurve::Hold`]
/// sample `(t, ease(curve, t))` as straight polyline points, which
/// is the graph [`lane_value_at`] evaluates either way. Endpoints
/// are exact for every variant — the first point is `(0, 0)` and,
/// when `samples >= 2`, the last is `(1, 1)` (including `Hold`,
/// flat at `y = 0` until that final point).
///
/// Edge cases: `samples == 0` yields an empty vec; `samples == 1`
/// yields just `[(0, 0)]`. Every coordinate is sanitized to a finite
/// value in `0..=1`. Pure.
pub fn easing_curve_points(curve: &EasingCurve, samples: usize) -> Vec<(f32, f32)> {
    if samples == 0 {
        return Vec::new();
    }
    let curve = *curve;
    let control_points = easing_curve_control_points(curve);
    let last_index = samples - 1;
    let mut points = Vec::with_capacity(samples);
    for index in 0..samples {
        if index == 0 {
            points.push((0.0, 0.0));
            continue;
        }
        // `index > 0` implies `samples >= 2`, so `last_index >= 1`.
        if index == last_index {
            points.push((1.0, 1.0));
            continue;
        }
        let t = index as f32 / last_index as f32;
        let point = match control_points {
            Some((c1, c2)) => (
                cubic_bezier_axis(0.0, c1.0, c2.0, 1.0, t),
                cubic_bezier_axis(0.0, c1.1, c2.1, 1.0, t),
            ),
            None => (t, ease(curve, t)),
        };
        points.push((
            sanitize_f32_value(point.0).clamp(0.0, 1.0),
            sanitize_f32_value(point.1).clamp(0.0, 1.0),
        ));
    }
    points
}

/// Paint the easing curve `curve` into the next `size` points of `ui`
/// (T1709; migration 3.4.11 partial): faint grid lines at
/// `0.25` / `0.5` / `0.75` on both axes, then the
/// [`easing_curve_points`] polyline through
/// [`EASING_CURVE_PAINT_SAMPLES`] points scaled into the allocated
/// rect with `y` flipped (so `(0, 0)` sits at the rect's bottom-left
/// and `(1, 1)` at its top-right).
///
/// Layout follows the speed-curve painter in `speed.rs`: the exact
/// `size` is allocated up front with
/// `ui.allocate_exact_size(size, egui::Sense::hover())` — degenerate
/// sizes (a non-finite or non-positive component sanitized to `0`)
/// still allocate (at zero size) and then paint nothing, so the
/// surrounding layout does not collapse or panic. Painting is
/// clipped to the allocated rect. Colors are
/// [`EASING_CURVE_COLOR`] (curve, `2.0` stroke — a semantic data
/// colour, the same in both themes) and the slab chrome from
/// [`keyframes_slab_colors`] (slab fill, then grid at `1.0` stroke),
/// read once at entry from `ui.visuals().dark_mode` so the slab
/// follows the theme (T2258; dark branch = exact legacy paint).
///
/// Call-site with the chosen panel curve:
///
/// ```ignore
/// keyframes::paint_easing_curve(
///     ui,
///     &state.chosen_curve,
///     egui::vec2(ui.available_width(), 64.0),
/// );
/// ```
pub fn paint_easing_curve(ui: &mut egui::Ui, curve: &EasingCurve, size: egui::Vec2) {
    // T2258: theme-aware slab chrome read once at paint entry from the
    // live visuals (dark branch = exact legacy colours). The curve
    // stroke below stays the semantic `EASING_CURVE_COLOR`.
    let slab_colors = keyframes_slab_colors(ui.visuals().dark_mode);
    let width = if size.x.is_finite() && size.x > 0.0 {
        size.x
    } else {
        0.0
    };
    let height = if size.y.is_finite() && size.y > 0.0 {
        size.y
    } else {
        0.0
    };
    let (rect, _response) =
        ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }

    let painter = ui.painter().with_clip_rect(rect);
    // Slab background first (transparent in dark — the legacy paint
    // filled nothing), then the faint grid under the curve.
    painter.rect_filled(rect, egui::Rounding::ZERO, slab_colors.slab_bg);
    // Faint grid at quarters on both axes, painted under the curve.
    for fraction in [0.25, 0.5, 0.75] {
        let x = rect.left() + fraction * rect.width();
        painter.line_segment(
            [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
            egui::Stroke::new(1.0_f32, slab_colors.grid),
        );
        let y = rect.bottom() - fraction * rect.height();
        painter.line_segment(
            [egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)],
            egui::Stroke::new(1.0_f32, slab_colors.grid),
        );
    }

    let points: Vec<egui::Pos2> = easing_curve_points(curve, EASING_CURVE_PAINT_SAMPLES)
        .iter()
        .map(|&(point_x, point_y)| {
            egui::pos2(
                rect.left() + sanitize_f32_value(point_x) * rect.width(),
                rect.bottom() - sanitize_f32_value(point_y) * rect.height(),
            )
        })
        .collect();
    painter.add(egui::Shape::Path(egui::epaint::PathShape::line(
        points,
        egui::Stroke::new(2.0_f32, EASING_CURVE_COLOR),
    )));
}

// ---------------------------------------------------------------------------
// Chosen property (panel selector for new keyframes)
// ---------------------------------------------------------------------------

/// A property a new keyframe can be added for. [`Self::Scale`] is the
/// pair choice: the web engine has no bare `"scale"` channel, so adding
/// one Scale keyframe writes both `"scale.x"` and `"scale.y"` (see
/// [`Self::wire_strs`]); every other choice writes exactly one channel.
/// Existing keyframes with any other property string still convert and
/// list — this enum only drives the add selector and parses those five
/// channels back ([`Self::from_wire_str`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum KeyframeProperty {
    /// `"position.x"`.
    #[default]
    #[serde(rename = "position.x")]
    PositionX,
    /// `"position.y"`.
    #[serde(rename = "position.y")]
    PositionY,
    /// `"scale.x"` + `"scale.y"` (written as a pair; serialises as the
    /// primary wire string `"scale.x"`).
    #[serde(rename = "scale.x")]
    Scale,
    /// `"opacity"`.
    #[serde(rename = "opacity")]
    Opacity,
    /// `"volume"`.
    #[serde(rename = "volume")]
    Volume,
}

impl KeyframeProperty {
    /// Every choice, in panel display order.
    pub const ALL: [Self; 5] = [
        Self::PositionX,
        Self::PositionY,
        Self::Scale,
        Self::Opacity,
        Self::Volume,
    ];

    /// Display label.
    pub fn label(self) -> &'static str {
        match self {
            Self::PositionX => "Position X",
            Self::PositionY => "Position Y",
            Self::Scale => "Scale",
            Self::Opacity => "Opacity",
            Self::Volume => "Volume",
        }
    }

    /// Primary wire (model `property`) string. For [`Self::Scale`] this
    /// is `"scale.x"`; the full channel set is [`Self::wire_strs`].
    pub fn wire_str(self) -> &'static str {
        match self {
            Self::PositionX => "position.x",
            Self::PositionY => "position.y",
            Self::Scale => "scale.x",
            Self::Opacity => "opacity",
            Self::Volume => "volume",
        }
    }

    /// Alias for [`Self::wire_str`]: the model wire string.
    pub fn property_str(self) -> &'static str {
        self.wire_str()
    }

    /// Every model `property` channel one add writes: a single channel
    /// except [`Self::Scale`], which writes `["scale.x", "scale.y"]` in
    /// that order. There is deliberately no bare `"scale"` entry — the
    /// engine would ignore it.
    pub fn wire_strs(self) -> &'static [&'static str] {
        match self {
            Self::PositionX => &["position.x"],
            Self::PositionY => &["position.y"],
            Self::Scale => &["scale.x", "scale.y"],
            Self::Opacity => &["opacity"],
            Self::Volume => &["volume"],
        }
    }

    /// Parse a model `property` string back into a panel choice (exact,
    /// case-sensitive). `"scale.y"` parses as [`Self::Scale`] (the pair
    /// choice that writes it). Bare `"scale"` and every other channel
    /// (`"rotation"`, effect/plugin channels, …) are `None` — such
    /// keyframes still list via their raw string, they just cannot be
    /// re-selected as an add target.
    pub fn from_wire_str(wire: &str) -> Option<Self> {
        match wire {
            "position.x" => Some(Self::PositionX),
            "position.y" => Some(Self::PositionY),
            "scale.x" | "scale.y" => Some(Self::Scale),
            "opacity" => Some(Self::Opacity),
            "volume" => Some(Self::Volume),
            _ => None,
        }
    }

    /// Web default for the channel (`KeyframesSection.tsx`
    /// `ANIMATABLE_PROPERTIES`): position `0`, scale/opacity/volume `1`.
    /// Used as the fallback when the clip field holding the current
    /// value is non-finite.
    pub fn default_value(self) -> f64 {
        match self {
            Self::PositionX | Self::PositionY => 0.0,
            Self::Scale | Self::Opacity | Self::Volume => 1.0,
        }
    }

    /// `(channel, current value)` pairs this choice would keyframe on
    /// `clip`, in [`Self::wire_strs`] order: one pair except
    /// [`Self::Scale`], which reads `transform.scale.x` and
    /// `transform.scale.y` separately. `opacity` is the raw
    /// `transform.opacity` channel (not the inspector's effective
    /// opacity). Non-finite clip fields fall back to
    /// [`Self::default_value`]. Pure.
    pub fn values_for_clip(self, clip: &model::Clip) -> Vec<(&'static str, f64)> {
        let fallback = self.default_value();
        match self {
            Self::PositionX => {
                vec![("position.x", finite_or(clip.transform.position.x, fallback))]
            }
            Self::PositionY => {
                vec![("position.y", finite_or(clip.transform.position.y, fallback))]
            }
            Self::Scale => vec![
                ("scale.x", finite_or(clip.transform.scale.x, fallback)),
                ("scale.y", finite_or(clip.transform.scale.y, fallback)),
            ],
            Self::Opacity => {
                vec![("opacity", finite_or(clip.transform.opacity, fallback))]
            }
            Self::Volume => vec![("volume", finite_or(clip.volume, fallback))],
        }
    }

    /// Current value of this choice's primary channel on `clip` (for
    /// [`Self::Scale`], `transform.scale.x`). Pure.
    pub fn current_value(self, clip: &model::Clip) -> f64 {
        self.values_for_clip(clip)[0].1
    }
}

// ---------------------------------------------------------------------------
// View model + model conversion
// ---------------------------------------------------------------------------

/// One keyframe as shown/edited by the panel. `at_sec` is clip-local
/// seconds (the model `time` verbatim — see the module docs),
/// `property` is the model property path verbatim (e.g. `"position.x"`,
/// but also `"rotation"` or effect channels from existing projects),
/// and `value` is the numeric model value ([`numeric_value`]).
///
/// Carries the model key's identity in [`Self::id`] (captured by
/// [`Self::from_model`]; `None` = newly added, no identity yet — see
/// [`apply_panel_views_to_clip`]), but no easing/handles: those stay
/// on [`model::Keyframe`] and survive an edit via
/// [`Self::apply_to_model`]; interpolation for *new* keys is panel
/// state ([`KeyframesPanelState::interpolation`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeyframeView {
    /// Model keyframe identity captured by [`Self::from_model`]
    /// (`Some(id)`; an empty model placeholder id normalizes to
    /// `None`). `None` (also the serde default for old JSON without
    /// an `id` field, and omitted when serializing `None`) marks a
    /// newly added key with no baseline identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Clip-local seconds; `0` is the clip's first instant.
    pub at_sec: f64,
    pub property: String,
    pub value: f64,
}

impl KeyframeView {
    /// Faithful constructor: fields are stored as given (no sanitizing)
    /// and `id` is `None` (a newly added key with no baseline
    /// identity), so a view built from a model value converts back
    /// unchanged apart from identity. Use
    /// [`make_keyframe_views_at_playhead`] for playhead-based creation.
    pub fn new(at_sec: f64, property: impl Into<String>, value: f64) -> Self {
        Self {
            id: None,
            at_sec,
            property: property.into(),
            value,
        }
    }

    /// View from a persistence-model keyframe (reads `id`, `time`,
    /// `property` and the numeric `value`; see [`numeric_value`] for
    /// non-numbers). An empty placeholder model `id` normalizes to
    /// `id: None` — it is not a usable identity for write-back
    /// matching (see [`apply_panel_views_to_clip`]).
    pub fn from_model(keyframe: &model::Keyframe) -> Self {
        Self {
            id: if keyframe.id.is_empty() {
                None
            } else {
                Some(keyframe.id.clone())
            },
            at_sec: keyframe.time,
            property: keyframe.property.clone(),
            value: numeric_value(&keyframe.value),
        }
    }

    /// Fresh persistence-model keyframe for this key carrying this
    /// view's `id` if present (otherwise the placeholder empty `id` of
    /// the historical behaviour) and the default
    /// [`Interpolation::Linear`] easing. At the persistence boundary
    /// prefer [`Self::to_model_with_id`] (new key),
    /// [`Self::apply_to_model`] (editing an existing key), or
    /// [`apply_panel_views_to_clip`] (whole panel) so
    /// ids/easings/handles are not lost.
    pub fn to_model(&self) -> model::Keyframe {
        self.to_model_with_id(self.id.clone().unwrap_or_default(), Interpolation::Linear)
    }

    /// Fresh persistence-model keyframe for this key under `id`, with
    /// `easing` set from `interpolation`; every optional field
    /// (`bezier_handles`, `roving`, `interpolation_in/out`,
    /// `spatial_mode/in/out`) is `None` and `extra` is empty.
    pub fn to_model_with_id(
        &self,
        id: impl Into<String>,
        interpolation: Interpolation,
    ) -> model::Keyframe {
        model::Keyframe {
            id: id.into(),
            time: self.at_sec,
            property: self.property.clone(),
            value: number_value(self.value),
            easing: interpolation.as_str().to_string(),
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

    /// Clone `base` with `time`/`property`/`value` overwritten from this
    /// view. Every other field of `base` (id, easing, bezier handles,
    /// roving, interpolation/spatial modes, `extra`) is preserved, so
    /// `view.apply_to_model(original) == original` whenever the view
    /// came from `original` via [`Self::from_model`] and the original
    /// value was numeric (see the module docs on non-numeric values).
    pub fn apply_to_model(&self, base: &model::Keyframe) -> model::Keyframe {
        let mut keyframe = base.clone();
        keyframe.time = self.at_sec;
        keyframe.property = self.property.clone();
        keyframe.value = number_value(self.value);
        keyframe
    }

    /// Like [`Self::apply_to_model`] but also overwrites `easing` from
    /// `interpolation`. Handles, spatial modes, id and `extra` are
    /// still preserved from `base`.
    pub fn apply_to_model_with_interpolation(
        &self,
        base: &model::Keyframe,
        interpolation: Interpolation,
    ) -> model::Keyframe {
        let mut keyframe = self.apply_to_model(base);
        keyframe.easing = interpolation.as_str().to_string();
        keyframe
    }

    /// The panel property choice this key's channel parses as, if any
    /// ([`KeyframeProperty::from_wire_str`]); `None` for channels this
    /// panel cannot add (`"rotation"`, effect/plugin channels, …).
    pub fn property_kind(&self) -> Option<KeyframeProperty> {
        KeyframeProperty::from_wire_str(&self.property)
    }

    /// Timeline seek target for a click on this keyframe on the clip
    /// starting at `clip_start_sec`: `clip_start + at_sec`, both
    /// sanitized. Pure.
    pub fn seek_target(&self, clip_start_sec: f64) -> f64 {
        timeline_sec_at(clip_start_sec, self.at_sec)
    }

    /// `"1.50s · position.x · 12.50"` list label.
    pub fn label(&self) -> String {
        format!("{:.2}s · {} · {:.2}", self.at_sec, self.property, self.value)
    }
}

impl From<&model::Keyframe> for KeyframeView {
    fn from(keyframe: &model::Keyframe) -> Self {
        Self::from_model(keyframe)
    }
}

impl From<model::Keyframe> for KeyframeView {
    fn from(keyframe: model::Keyframe) -> Self {
        Self::from_model(&keyframe)
    }
}

impl From<&KeyframeView> for model::Keyframe {
    /// Same placeholder-id semantics as [`KeyframeView::to_model`].
    fn from(view: &KeyframeView) -> Self {
        view.to_model()
    }
}

impl From<KeyframeView> for model::Keyframe {
    /// Same placeholder-id semantics as [`KeyframeView::to_model`].
    fn from(view: KeyframeView) -> Self {
        view.to_model()
    }
}

/// Views for a slice of persistence-model keyframes, **in slice order**
/// (no sorting — [`views_from_clip`] and
/// [`KeyframesPanelState::from_model`] sort). Pure.
pub fn views_from_model(keyframes: &[model::Keyframe]) -> Vec<KeyframeView> {
    keyframes.iter().map(KeyframeView::from_model).collect()
}

/// Sorted views for a clip's keyframes (see [`sort_keyframes`]). Pure.
pub fn views_from_clip(clip: &model::Clip) -> Vec<KeyframeView> {
    let mut views = views_from_model(&clip.keyframes);
    sort_keyframes(&mut views);
    views
}

/// `f64` view value read as the `f32` this module evaluates in:
/// non-finite (including values that overflow `f32` on cast) → `0.0`.
fn f32_value_or_zero(value: f64) -> f32 {
    sanitize_f32_value(value as f32)
}

/// Interpolated value of `property` at clip-local `at_sec` among
/// `keyframes`, using `curve` for whichever segment contains the
/// time. `None` when no keyframe carries the property.
///
/// Filtering matches the property's **primary** channel
/// ([`KeyframeProperty::wire_str`]) exactly — for
/// [`KeyframeProperty::Scale`] that is `"scale.x"` only (consistent
/// with [`KeyframeProperty::current_value`]); `"scale.y"` keys are
/// not read here, since this fn returns one scalar and the engine
/// evaluates the scale axes separately. Matching keyframes are
/// sorted by `at_sec` on a copy (the input slice is not mutated).
/// A non-finite `at_sec` sanitizes to `0.0` (finite negative times
/// are kept, so keys before `0` still bracket normally).
///
/// Before the first matching keyframe the value is that keyframe's,
/// at/after the last it is the last keyframe's (a single matching
/// keyframe therefore answers its own value at every time). Between
/// two keyframes the segment parameter
/// `(at_sec − prev.at_sec) / (next.at_sec − prev.at_sec)` is eased
/// with `curve` via [`interpolate_value`] — with
/// [`EasingCurve::Hold`] that is the previous keyframe's value until
/// the next keyframe's time. Views carry no per-key easing, so the
/// one caller-supplied `curve` applies to every segment; duplicate
/// times resolve to the later keyframe at that instant (positive-
/// span segment search), and a query no positive-span segment
/// contains (only possible with degenerate/non-finite key times)
/// falls back to the last matching value.
///
/// [`KeyframeView::value`] is `f64` but the result is `f32` per the
/// evaluation vocabulary above: values cast via `f32_value_or_zero`
/// (non-finite after cast → `0.0`). Pure.
pub fn value_at(
    keyframes: &[KeyframeView],
    property: KeyframeProperty,
    at_sec: f64,
    curve: EasingCurve,
) -> Option<f32> {
    let channel = property.wire_str();
    let mut matching: Vec<&KeyframeView> = keyframes
        .iter()
        .filter(|view| view.property == channel)
        .collect();
    if matching.is_empty() {
        return None;
    }
    // Stable sort on the copy, same ordering rule as sort_keyframes:
    // non-finite times compare equal and fall through in input order.
    matching.sort_by(|a, b| {
        a.at_sec
            .partial_cmp(&b.at_sec)
            .unwrap_or(Ordering::Equal)
    });
    let query = if at_sec.is_finite() { at_sec } else { 0.0 };
    let first = matching[0];
    let last = matching[matching.len() - 1];
    if query <= first.at_sec {
        return Some(f32_value_or_zero(first.value));
    }
    if query >= last.at_sec {
        return Some(f32_value_or_zero(last.value));
    }
    for segment in matching.windows(2) {
        let (prev, next) = (segment[0], segment[1]);
        if query >= prev.at_sec && query < next.at_sec {
            let span = next.at_sec - prev.at_sec;
            // The window condition implies a positive span for finite
            // times; guard anyway so degenerate times never divide.
            let t = if span.is_finite() && span > 0.0 {
                ((query - prev.at_sec) / span) as f32
            } else {
                0.0
            };
            return Some(interpolate_value(
                curve,
                f32_value_or_zero(prev.value),
                f32_value_or_zero(next.value),
                t,
            ));
        }
    }
    // Unreachable for finite sorted times strictly between first and
    // last; only degenerate/non-finite key times land here.
    Some(f32_value_or_zero(last.value))
}

// ---------------------------------------------------------------------------
// Keyframe lanes unification (T1204; KEYFRAME-LANES-DESIGN.md §5–§6)
// ---------------------------------------------------------------------------
//
// `model::Clip.keyframes` is the canonical store; a timeline clip's bare
// `keyframe_secs` is a derived cache (sorted, de-duplicated union of lane
// times), never authoritative state. The helpers below are the write
// paths the integrator wires in `app.rs`: derivation for rebuilds, and
// synchronized add/remove plus identity-preserving panel write-back for
// edits. The legacy bare-secs helpers further down are retained unchanged
// (transition/test surface) — see the module docs.

/// Shared projection behind [`derived_keyframe_secs`] /
/// [`derived_keyframe_secs_from_model`]: cast each time `f64 -> f32`
/// first (the timeline's native unit), drop non-finite or negative
/// *results* (a huge finite `f64` casting to `+inf` drops too; a tiny
/// negative casting to `-0.0` normalizes to `0.0` and is kept), sort
/// ascending, de-duplicate exact `f32` equality. No duration filter:
/// times past the clip's current duration stay in the vec and are
/// filtered by the painting/row predicates, so lengthening a trimmed
/// clip resurfaces them. Pure.
fn derived_secs_from_times(times: impl Iterator<Item = f64>) -> Vec<f32> {
    let mut secs: Vec<f32> = times
        .filter_map(|time| {
            if !time.is_finite() {
                return None;
            }
            let sec = time as f32;
            if !sec.is_finite() || sec < 0.0 {
                return None;
            }
            Some(if sec == 0.0 { 0.0 } else { sec })
        })
        .collect();
    secs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
    secs.dedup();
    secs
}

/// Sorted, de-duplicated union of every lane time in `lanes`, as
/// `f32` clip-local seconds for `TimelineClip::keyframe_secs` /
/// `TimelineClip::with_keyframes` — see the sanitize/sort/dedupe rule
/// on the projection above (non-finite and negative results dropped,
/// no duration filter, duplicates across lanes collapse to one
/// entry). Pure view projection: `lanes` is never mutated, and model
/// keys are not touched (a dropped time here still exists on its
/// lane). For model lanes directly use
/// [`derived_keyframe_secs_from_model`].
pub fn derived_keyframe_secs(lanes: &[KeyframeView]) -> Vec<f32> {
    derived_secs_from_times(lanes.iter().map(|view| view.at_sec))
}

/// [`derived_keyframe_secs`] over persistence-model lanes
/// (`clip.keyframes`): the rebuild projection
/// (`TimelineClip::new(..).with_keyframes(derived_keyframe_secs_from_model(&clip.keyframes))`
/// in `app.rs`). Only `time` is read, so non-numeric lane values
/// still contribute their times. Pure.
pub fn derived_keyframe_secs_from_model(keyframes: &[model::Keyframe]) -> Vec<f32> {
    derived_secs_from_times(keyframes.iter().map(|keyframe| keyframe.time))
}

/// Property lanes present in `keyframes` (properties with at least
/// one key), in first-appearance order, duplicates removed — the
/// synchronized-add default lane set (see
/// [`add_keyframe_time_synchronized`]). Pure.
pub fn lane_properties(keyframes: &[model::Keyframe]) -> Vec<String> {
    lane_properties_from_iters(keyframes.iter().map(|keyframe| keyframe.property.as_str()))
}

/// [`lane_properties`] over panel views (e.g. a
/// `KeyframesPanelState` list not yet written back). Pure.
pub fn lane_properties_from_views(keyframes: &[KeyframeView]) -> Vec<String> {
    lane_properties_from_iters(keyframes.iter().map(|view| view.property.as_str()))
}

fn lane_properties_from_iters<'a>(properties: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut lanes: Vec<String> = Vec::new();
    for property in properties {
        if !lanes.iter().any(|lane| lane.as_str() == property) {
            lanes.push(property.to_string());
        }
    }
    lanes
}

/// Shared `(time, value, curve)` evaluation core behind
/// [`lane_value_at`] and [`model_lane_value_at`] (T2002): `entries`
/// must already be sorted ascending by time (stable for equal times)
/// and filtered by the caller; this core owns only the interpolation
/// semantics both public fns document — before/at the first entry the
/// first value answers, at/after the last entry the last value
/// answers, otherwise the positive-span segment containing
/// `query_sec` is eased with its **predecessor** entry's curve
/// ([`ease`], blended in `f64`), so [`EasingCurve::Hold`] holds the
/// predecessor's value until the next entry's time. Entry values are
/// read through [`finite_or`] (non-finite → `0.0`; a non-finite blend
/// likewise yields `0.0`), and a query no positive-span segment
/// contains falls back to the last entry's value (the `lane_value_at`
/// fallback for degenerate times). `None` only for an empty slice.
/// Pure.
fn lane_triples_value_at(
    entries: &[(f64, f64, EasingCurve)],
    query_sec: f64,
) -> Option<f64> {
    if entries.is_empty() {
        return None;
    }
    let first = entries[0];
    let last = entries[entries.len() - 1];
    if query_sec <= first.0 {
        return Some(finite_or(first.1, 0.0));
    }
    if query_sec >= last.0 {
        return Some(finite_or(last.1, 0.0));
    }
    for segment in entries.windows(2) {
        let (prev, next) = (segment[0], segment[1]);
        if query_sec >= prev.0 && query_sec < next.0 {
            let span = next.0 - prev.0;
            if !(span.is_finite() && span > 0.0) {
                continue;
            }
            let eased = f64::from(ease(prev.2, ((query_sec - prev.0) / span) as f32));
            let from = finite_or(prev.1, 0.0);
            let to = finite_or(next.1, 0.0);
            if eased == 0.0 {
                return Some(from);
            }
            if eased == 1.0 {
                return Some(to);
            }
            return Some(finite_or(from + (to - from) * eased, 0.0));
        }
    }
    Some(finite_or(last.1, 0.0))
}

/// Interpolated `f64` value of one arbitrary property lane at
/// clip-local `at_sec` among `keyframes` — the string-keyed
/// generalisation of [`value_at`] (typed to `KeyframeProperty`'s
/// primary channel, `f32` result), for lanes this panel cannot add
/// (`"rotation"`, effect/plugin channels) as well as known ones.
/// `None` when no view carries `property`.
///
/// Semantics mirror `value_at`: matching views are sorted by
/// `at_sec` on a copy (input untouched); a non-finite `at_sec`
/// sanitizes to `0.0`; before/at the first key the first value
/// answers, at/after the last the last value answers; between keys
/// the segment parameter is eased with `curve` ([`ease`]) and
/// blended in `f64`. Non-finite view values sanitize to `0.0`; a
/// non-finite blend likewise yields `0.0`. Note views have already
/// coerced non-numeric model values to `0.0` (see [`numeric_value`])
/// — callers seeding *model* lanes should apply the numeric guard
/// first, as [`add_keyframe_time_synchronized`] does (or evaluate the
/// model lane directly with [`model_lane_value_at`], which applies
/// that guard itself). Pure.
pub fn lane_value_at(
    keyframes: &[KeyframeView],
    property: &str,
    at_sec: f64,
    curve: EasingCurve,
) -> Option<f64> {
    let mut matching: Vec<&KeyframeView> = keyframes
        .iter()
        .filter(|view| view.property == property)
        .collect();
    matching.sort_by(|a, b| {
        a.at_sec
            .partial_cmp(&b.at_sec)
            .unwrap_or(Ordering::Equal)
    });
    let query = if at_sec.is_finite() { at_sec } else { 0.0 };
    // Same caller-supplied `curve` on every segment (see the docs
    // above); the shared core (T2002) owns the interpolation itself.
    let entries: Vec<(f64, f64, EasingCurve)> = matching
        .iter()
        .map(|view| (view.at_sec, finite_or(view.value, 0.0), curve))
        .collect();
    lane_triples_value_at(&entries, query)
}

/// Interpolated `f64` value of one property lane of `model::Keyframe`s
/// at clip-local `time_sec` (T2002) — the model-slice counterpart of
/// [`lane_value_at`], sharing its interpolation core
/// (`lane_triples_value_at`). `None` when no usable keyframe carries
/// the property (see the filters below) or when `time_sec` is invalid.
///
/// Filtering, applied per keyframe before evaluation:
///
/// - **Property (trim compare):** a keyframe matches when
///   `keyframe.property.trim() == property.trim()` — both sides are
///   trimmed of surrounding whitespace, the comparison stays
///   case-sensitive, and inner whitespace is preserved (so
///   `" position.x "` matches `"position.x"`, but `"position . x"`
///   does not, and an empty/whitespace-only query matches only keys
///   whose trimmed property is also empty). This is deliberately more
///   forgiving than [`lane_value_at`]'s exact match.
/// - **Time (sanitized):** stored times and the query go through
///   [`valid_keyframe_sec`] (`-0.0` becomes `0.0`; finite and
///   `>= 0.0` only) — the same rule as the T1884/T1950 model-slice
///   helpers. An invalid **stored** time (non-finite or negative) is
///   skipped entirely, never coerced to `0.0`; an invalid **query**
///   (`time_sec` non-finite or negative; `-0.0` is valid and queries
///   `0.0`) yields `None`. (So, unlike [`lane_value_at`], a negative
///   query does not answer the first value and a non-finite query
///   does not become `0.0`.)
/// - **Value (Number only):** `model::Keyframe.value` is an opaque
///   `serde_json::Value`; only JSON numbers are read (`as_f64()`).
///   Every non-number (string colour, bool, null, point object, …)
///   **skips the keyframe entirely** — it is not coerced to `0.0` as
///   the lossy view conversion ([`numeric_value`]) does — and a
///   skipped key does not anchor a segment: interpolation bridges
///   between the surrounding numeric keys, and a trailing non-numeric
///   key does not extend the lane. A (defensively) non-finite number
///   is likewise skipped.
///
/// Evaluation: matching `(time, value, curve)` triples are collected
/// on a copy (the input slice is not mutated, no sorted order is
/// assumed) and stable-sorted by time, then evaluated with the same
/// interpolation as [`lane_value_at`] — before/at the first key the
/// first value answers, at/after the last key the last value answers
/// (a single usable key answers its value at every valid time), and
/// between keys the segment is eased with the **predecessor** key's
/// easing. Duplicate times keep slice order (stable sort), so at a
/// duplicated instant the later key in the slice wins (positive-span
/// segment search, as in [`lane_value_at`]).
///
/// Easing comes from each predecessor key's own `easing` string via
/// [`Interpolation::from_model`] → [`Interpolation::to_easing_curve`]
/// (exact, case-sensitive `"linear"`/`"hold"` only), falling back to
/// [`EasingCurve::Linear`] for every other easing (`"ease"`,
/// `"ease-in-out"`, `"bezier"`, `"smoothstep"`, empty, …) — the panel
/// lossiness documented on [`EasingCurve::from_interpolation`] and
/// the same fallback [`add_keyframe_time_synchronized`] uses when
/// seeding a lane. [`EasingCurve::Hold`] keeps the predecessor's
/// value for the whole segment, jumping at the next key's time. The
/// successor key's easing never governs a segment. Pure.
pub fn model_lane_value_at(
    keyframes: &[model::Keyframe],
    property: &str,
    time_sec: f64,
) -> Option<f64> {
    let query_sec = valid_keyframe_sec(time_sec)?;
    let wanted = property.trim();
    let mut entries: Vec<(f64, f64, EasingCurve)> = keyframes
        .iter()
        .filter_map(|keyframe| {
            if keyframe.property.trim() != wanted {
                return None;
            }
            let keyframe_sec = valid_keyframe_sec(keyframe.time)?;
            // Number only: `as_f64()` is `None` for every non-number
            // `Value`, so string/bool/null/object keys skip above via
            // `?` instead of coercing to `0.0`.
            let value = keyframe.value.as_f64()?;
            if !value.is_finite() {
                return None;
            }
            let curve = Interpolation::from_model(keyframe)
                .map(Interpolation::to_easing_curve)
                .unwrap_or(EasingCurve::Linear);
            Some((keyframe_sec, value, curve))
        })
        .collect();
    if entries.is_empty() {
        return None;
    }
    // Stable sort on the copy, same ordering rule as lane_value_at:
    // equal times keep slice order.
    entries.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(Ordering::Equal));
    lane_triples_value_at(&entries, query_sec)
}

/// Number of stored keyframes carrying `property` (T2146): the count
/// of `keyframes` whose property matches under the same trim compare
/// as [`model_lane_value_at`] (T2002) —
/// `keyframe.property.trim() == property.trim()`, both sides trimmed,
/// case-sensitive, inner whitespace preserved (so `" opacity "` counts
/// for `"opacity"`, `"Opacity"` does not, `"position . x"` does not
/// count for `"position.x"`, and an empty/whitespace-only query
/// matches only keys whose trimmed property is also empty).
///
/// Unlike [`model_lane_value_at`]'s evaluation filtering, this is a
/// pure property count over the stored slice: no valid-time, numeric
/// value, or easing filter is applied, so a key with an invalid time
/// or a non-numeric value still counts for its property. Scans the
/// whole slice in `O(n)`, assumes no sorted order, and does not mutate
/// the slice. Pure.
pub fn keyframe_count_for_property(keyframes: &[model::Keyframe], property: &str) -> usize {
    let wanted = property.trim();
    keyframes
        .iter()
        .filter(|keyframe| keyframe.property.trim() == wanted)
        .count()
}

/// Sort model keyframes by `(time, property)` (stable; non-finite
/// times compare equal and fall through to the property key) — the
/// write-back order of the lane helpers below. Private: views sort
/// with [`sort_keyframes`].
fn sort_model_keyframes(keyframes: &mut [model::Keyframe]) {
    keyframes.sort_by(|a, b| {
        a.time
            .partial_cmp(&b.time)
            .unwrap_or(Ordering::Equal)
            .then_with(|| a.property.cmp(&b.property))
    });
}

/// Synchronized add (design §5.2/§6.1): seed a keyframe at
/// clip-local `at_sec` on every lane in `seed_lanes` that does not
/// already hold a key at exactly `at_sec`, and return how many keys
/// were inserted. Existing keys at `at_sec` on *other* lanes are
/// preserved untouched, as is an existing key on a seeded lane
/// (exact-time duplicate guard per lane — `mint_id` is not called
/// for skipped lanes).
///
/// Seed value per lane:
///
/// - lane already present: its interpolated value at `at_sec`
///   ([`lane_value_at`] over the lane's views, evaluated with the
///   preceding key's easing curve when the panel can name it
///   (`linear`/`hold`), otherwise linear — the documented panel
///   lossiness for wider model easings), so a mid-segment key lies
///   on the existing curve and does not distort it — unless any key on
///   the lane holds a non-numeric model value, in which case the
///   lane is skipped (a numeric seed would fabricate data; see the
///   non-numeric guard on [`apply_panel_views_to_clip`]);
/// - lane absent but a known [`KeyframeProperty`] channel: the
///   clip's current field value
///   ([`KeyframeProperty::values_for_clip`]);
/// - lane absent and unknown (`"rotation"`, effect/plugin
///   channels): skipped — this helper has no caller-supplied
///   fallback for such lanes, and fabricating `0.0` would be wrong.
///
/// New keys get `easing = interpolation`, no handles/spatial/`extra`,
/// and `id = mint_id(property, at_sec)` (called once per inserted
/// key, in `seed_lanes` order with duplicates/empties dropped; the
/// caller owns id uniqueness). `clip.keyframes` is re-sorted by
/// `(time, property)` when anything was inserted. A non-finite or
/// negative `at_sec` inserts nothing (`0`, clip and mint untouched;
/// `-0.0` normalizes to `0.0`). No duration check — the caller
/// gates `at_sec` to the clip span (the panel playhead does).
pub fn add_keyframe_time_synchronized(
    clip: &mut model::Clip,
    at_sec: f64,
    seed_lanes: &[String],
    interpolation: Interpolation,
    mint_id: &mut dyn FnMut(&str, f64) -> String,
) -> usize {
    if !at_sec.is_finite() || at_sec < 0.0 {
        return 0;
    }
    let at_sec = if at_sec == 0.0 { 0.0 } else { at_sec };
    let mut inserted = 0usize;
    let mut seen: Vec<String> = Vec::new();
    for lane in seed_lanes {
        if lane.is_empty() || seen.iter().any(|existing| existing == lane) {
            continue;
        }
        seen.push(lane.clone());
        if clip
            .keyframes
            .iter()
            .any(|keyframe| keyframe.property == *lane && keyframe.time == at_sec)
        {
            continue;
        }
        let present = clip
            .keyframes
            .iter()
            .any(|keyframe| keyframe.property == *lane);
        let seed_value = if present {
            if clip
                .keyframes
                .iter()
                .filter(|keyframe| keyframe.property == *lane)
                .any(|keyframe| keyframe.value.as_f64().is_none())
            {
                None
            } else {
                let lane_model: Vec<model::Keyframe> = clip
                    .keyframes
                    .iter()
                    .filter(|keyframe| keyframe.property == *lane)
                    .cloned()
                    .collect();
                let lane_views = views_from_model(&lane_model);
                // Curve of the segment being seeded: the preceding
                // key's easing when the panel can name it, else
                // linear (panel lossiness for wider model easings).
                // `interpolation` itself only stamps the *new* key's
                // easing, it does not re-evaluate the existing lane.
                let curve = lane_model
                    .iter()
                    .filter(|keyframe| keyframe.time.is_finite() && keyframe.time <= at_sec)
                    .max_by(|a, b| a.time.partial_cmp(&b.time).unwrap_or(Ordering::Equal))
                    .and_then(Interpolation::from_model)
                    .map(Interpolation::to_easing_curve)
                    .unwrap_or(EasingCurve::Linear);
                lane_value_at(&lane_views, lane, at_sec, curve)
            }
        } else {
            match KeyframeProperty::from_wire_str(lane) {
                Some(property) => property
                    .values_for_clip(clip)
                    .into_iter()
                    .find(|(channel, _)| *channel == lane.as_str())
                    .map(|(_, value)| value),
                None => None,
            }
        };
        let Some(value) = seed_value else {
            continue;
        };
        if !value.is_finite() {
            continue;
        }
        let id = mint_id(lane, at_sec);
        clip.keyframes.push(
            KeyframeView::new(at_sec, lane.clone(), value)
                .to_model_with_id(id, interpolation),
        );
        inserted += 1;
    }
    if inserted > 0 {
        sort_model_keyframes(&mut clip.keyframes);
    }
    inserted
}

/// [`add_keyframe_time_synchronized`] seeded with one chosen panel
/// property's lane(s) ([`KeyframeProperty::wire_strs`] — the
/// `scale.x`/`scale.y` pair for [`KeyframeProperty::Scale`]): the
/// bridge-panel "add at playhead" for the currently chosen
/// property. Existing lanes at `at_sec` (seeded or not) are
/// preserved per that fn's rules. Returns the inserted count.
/// Pure model write; re-deriving timeline secs is the caller's job
/// ([`derived_keyframe_secs_from_model`]).
pub fn add_keyframe_time_synchronized_for_property(
    clip: &mut model::Clip,
    at_sec: f64,
    property: KeyframeProperty,
    interpolation: Interpolation,
    mint_id: &mut dyn FnMut(&str, f64) -> String,
) -> usize {
    let seed_lanes: Vec<String> = property
        .wire_strs()
        .iter()
        .map(|channel| (*channel).to_string())
        .collect();
    add_keyframe_time_synchronized(clip, at_sec, &seed_lanes, interpolation, mint_id)
}

/// Synchronized remove (design §5.2/§6.1): remove *every* lane key
/// whose finite model time lies within [`KEYFRAME_SECS_EPS`] of
/// clip-local `at_sec`, returning how many keys were removed. Keys
/// with non-finite times are retained (they are not "at" any time),
/// and a non-finite `at_sec` removes nothing (`0`) — the predicate
/// is guarded so `NaN` can never wipe a lane list. A finite
/// negative `at_sec` removes matching negative-time keys (derived
/// secs never surface such rows; this is the model escape hatch).
/// Pure model write; re-deriving timeline secs and re-seeding the
/// panel are the caller's job.
pub fn remove_keyframe_time_synchronized(clip: &mut model::Clip, at_sec: f64) -> usize {
    if !at_sec.is_finite() {
        return 0;
    }
    let before = clip.keyframes.len();
    clip.keyframes.retain(|keyframe| {
        !(keyframe.time.is_finite()
            && (keyframe.time - at_sec).abs() <= f64::from(KEYFRAME_SECS_EPS))
    });
    before - clip.keyframes.len()
}

/// Identity-preserving panel write-back (design §5.3): merge
/// `state.keyframes` into `clip.keyframes` by keyframe id.
///
/// Matching is by [`KeyframeView::id`] against a snapshot of
/// `clip.keyframes` taken at entry:
///
/// - view with `Some(id)` matching an unused baseline key whose
///   model value is numeric and whose view value is finite:
///   `view.apply_to_model(baseline)` — only `time`/`property`/
///   `value` change; baseline `id`, `easing`, bezier handles,
///   roving, interpolation/spatial modes and `extra` carry over
///   untouched (so untouched lanes keep their original easing —
///   including easings this panel cannot name — and handles);
/// - view with `Some(id)` matching a baseline key with a
///   *non-numeric* model value (colour/point/bool/…): the baseline
///   key is carried over untouched and view edits to it are
///   ignored (its view value is the coerced `0.0` placeholder —
///   writing it back would silently corrupt the lane). The same
///   carry-over applies when the view value itself is non-finite;
/// - view with `id = None`/empty, or `Some(id)` matching no unused
///   baseline key: a new key via
///   `view.to_model_with_id(id, state.interpolation)`. An unmatched
///   non-empty `Some(id)` is carried as the new key's id
///   (pre-minted identity) unless that id is already present in
///   the output, in which case `mint_id(view)` supplies a fresh
///   one. New keys with a non-finite view value are skipped (never
///   written as JSON `null`); `mint_id` is called once per minted
///   key, in view order, and must return unique ids;
/// - baseline keys whose ids do not appear in any view are dropped
///   (panel deletions) — including non-numeric keys: present in
///   views they are carried untouched, absent they are deleted.
///   Duplicate baseline ids / duplicate view ids are consumed
///   one-for-one in order. Baseline keys with empty placeholder
///   ids cannot be matched (`Some("")` views are new keys) and are
///   dropped unless re-created as new keys by the views.
///
/// Afterwards `clip.keyframes` is sorted by `(time, property)`.
///
/// Contract: call only on the clip `state` was seeded from
/// ([`KeyframesPanelState::sync_from_clip`]) and only after panel
/// edits; an empty `state.keyframes` therefore deletes every lane
/// key. Baseline numeric-ness is read from `clip` at entry (not a
/// snapshot taken at seed time), so external model edits between
/// seeding and write-back are re-judged — re-seed
/// (`sync_from_clip`) after external lane edits instead of writing
/// back stale views. Pure model write: timeline secs/panel rows
/// are re-derived by the caller
/// ([`derived_keyframe_secs_from_model`]).
pub fn apply_panel_views_to_clip(
    state: &KeyframesPanelState,
    clip: &mut model::Clip,
    mint_id: &mut dyn FnMut(&KeyframeView) -> String,
) {
    let baseline = clip.keyframes.clone();
    let mut used = vec![false; baseline.len()];
    let mut merged: Vec<model::Keyframe> = Vec::with_capacity(state.keyframes.len());
    for view in &state.keyframes {
        let view_id = view.id.as_deref().filter(|id| !id.is_empty());
        let matched = view_id.and_then(|id| {
            baseline
                .iter()
                .enumerate()
                .find(|(index, keyframe)| !used[*index] && keyframe.id == id)
                .map(|(index, _)| index)
        });
        if let Some(index) = matched {
            used[index] = true;
            let base = &baseline[index];
            if base.value.as_f64().is_some() && view.value.is_finite() {
                merged.push(view.apply_to_model(base));
            } else {
                merged.push(base.clone());
            }
            continue;
        }
        if !view.value.is_finite() {
            continue;
        }
        let id = match view_id {
            Some(id) if !merged.iter().any(|keyframe| keyframe.id == id) => id.to_string(),
            _ => mint_id(view),
        };
        merged.push(view.to_model_with_id(id, state.interpolation));
    }
    sort_model_keyframes(&mut merged);
    clip.keyframes = merged;
}

// ---------------------------------------------------------------------------
// Pure helpers: time conversion, sorting, add-at-playhead, delete
// ---------------------------------------------------------------------------

/// Clip-local time of the timeline `playhead_sec` on `clip`:
/// `playhead_sec - clip.start_time`, `Some` only while inside
/// `0..=clip.duration` (the web panel's `insideClip` gate, endpoints
/// included). `None` for a non-finite playhead or a playhead outside the
/// clip. A non-finite `start_time` counts as `0.0` and a non-finite or
/// negative `duration` as `0.0`. Pure.
pub fn clip_local_time(clip: &model::Clip, playhead_sec: f64) -> Option<f64> {
    if !playhead_sec.is_finite() {
        return None;
    }
    let start = finite_or(clip.start_time, 0.0);
    let duration = if clip.duration.is_finite() && clip.duration > 0.0 {
        clip.duration
    } else {
        0.0
    };
    let local = playhead_sec - start;
    if local.is_finite() && local >= 0.0 && local <= duration {
        Some(local)
    } else {
        None
    }
}

/// Timeline seconds for a clip-local `at_sec` on a clip starting at
/// `clip_start_sec` (both sanitized: non-finite/negative → `0.0`). Pure.
pub fn timeline_sec_at(clip_start_sec: f64, at_sec: f64) -> f64 {
    sanitize_sec(clip_start_sec) + sanitize_sec(at_sec)
}

/// Sort keyframes by `at_sec` ascending, then `property`, then `value`
/// (stable for full ties; non-finite times compare equal to their
/// neighbours' times and fall through to the property key).
pub fn sort_keyframes(keyframes: &mut [KeyframeView]) {
    keyframes.sort_by(|a, b| {
        a.at_sec
            .partial_cmp(&b.at_sec)
            .unwrap_or(Ordering::Equal)
            .then_with(|| a.property.cmp(&b.property))
            .then_with(|| {
                a.value
                    .partial_cmp(&b.value)
                    .unwrap_or(Ordering::Equal)
            })
    });
}

/// Whether `keyframes` already holds `property` at exactly `at_sec`.
/// Exact-time equality is the duplicate guard for add-at-playhead: the
/// same playhead position recomputes the identical `f64`, so no epsilon
/// is needed (the web UI's 0.01s guard is a display concern, not data).
/// Pure.
pub fn has_keyframe_at(keyframes: &[KeyframeView], property: &str, at_sec: f64) -> bool {
    keyframes
        .iter()
        .any(|view| view.property == property && view.at_sec == at_sec)
}

/// Keyframe views a new keyframe for `property` would write at
/// `playhead_sec` (timeline seconds) on `clip`: empty when the playhead
/// is outside the clip ([`clip_local_time`]), one view per channel in
/// [`KeyframeProperty::wire_strs`] (two for [`KeyframeProperty::Scale`])
/// at the clip-local playhead time with the clip's current values.
/// Pure; does not check for duplicates — see
/// [`add_keyframe_at_playhead`] / [`KeyframesPanelState::add_keyframe_at_playhead`].
pub fn make_keyframe_views_at_playhead(
    clip: &model::Clip,
    playhead_sec: f64,
    property: KeyframeProperty,
) -> Vec<KeyframeView> {
    match clip_local_time(clip, playhead_sec) {
        Some(local) => property
            .values_for_clip(clip)
            .into_iter()
            .map(|(channel, value)| KeyframeView::new(local, channel, value))
            .collect(),
        None => Vec::new(),
    }
}

/// Add-at-playhead workflow entry point: build the views via
/// [`make_keyframe_views_at_playhead`], insert those not already present
/// (same property at the same clip-local time — see
/// [`has_keyframe_at`]; duplicates are skipped, never stacked), keep the
/// list sorted, and return the first inserted view. `None` when the
/// playhead is outside the clip or every channel already has a keyframe
/// there. For [`KeyframeProperty::Scale`] the returned view is the
/// `scale.x` key (or the `scale.y` key when only that one was new).
pub fn add_keyframe_at_playhead(
    keyframes: &mut Vec<KeyframeView>,
    clip: &model::Clip,
    playhead_sec: f64,
    property: KeyframeProperty,
) -> Option<KeyframeView> {
    let new_views = make_keyframe_views_at_playhead(clip, playhead_sec, property);
    let mut first_added: Option<KeyframeView> = None;
    for view in new_views {
        if !has_keyframe_at(keyframes, &view.property, view.at_sec) {
            if first_added.is_none() {
                first_added = Some(view.clone());
            }
            keyframes.push(view);
        }
    }
    if first_added.is_some() {
        sort_keyframes(keyframes);
    }
    first_added
}

/// Remove the keyframe at `index`, returning it; `None` (list unchanged)
/// when `index` is out of bounds. Pure list operation — selection
/// adjustment lives on [`KeyframesPanelState::delete_selected`] /
/// [`KeyframesPanelState::delete_at`].
pub fn delete_keyframe(
    keyframes: &mut Vec<KeyframeView>,
    index: usize,
) -> Option<KeyframeView> {
    if index < keyframes.len() {
        Some(keyframes.remove(index))
    } else {
        None
    }
}

/// Whether a key press is the plain Delete/Backspace press that
/// deletes the selected keyframe in [`render_keyframes_panel`]
/// (T1072): `egui::Key::Delete` or `egui::Key::Backspace` with **no
/// modifiers at all**. Any modifier (`Ctrl`/`Alt`/`Shift`/Cmd —
/// `command` or `mac_cmd`) makes it `false`, as does every other
/// key, so modified chords and ordinary typing never delete a
/// keyframe through this path. Pure classifier (the
/// `shortcuts_help::help_open_key_pressed` shape, but strict about
/// `Shift` too: there is no ripple-delete variant here to route a
/// shifted press to). The caller additionally gates on
/// `!crate::shortcuts_help::focused_widget_is_text_edit(ctx)`
/// (T2283) so a press destined for a text field / value editor is
/// never treated as a delete; egui 0.29's `wants_keyboard_input()`
/// is any-widget focus and would also suppress the key while a
/// button/slider/canvas merely retains focus. Pure.
pub fn delete_key_pressed(key: egui::Key, modifiers: egui::Modifiers) -> bool {
    (key == egui::Key::Delete || key == egui::Key::Backspace)
        && !modifiers.ctrl
        && !modifiers.alt
        && !modifiers.shift
        && !modifiers.command
        && !modifiers.mac_cmd
}

/// Set the `value` of the keyframe at `index` to `value`, returning
/// whether the write happened. Pure list operation used by the panel
/// per-row `DragValue` editors ([`render_keyframes_panel`]): on
/// `false` the list is unchanged (the caller's temp copy is simply
/// dropped, so the next frame re-reads the stored value — the
/// revert). `false` when `index` is out of bounds or `value` is
/// non-finite (`NaN`/`±∞` are never stored). Finite values are
/// stored verbatim, at any magnitude and sign: this file defines no
/// per-property value-range constants, so there is deliberately no
/// clamping here or in the panel's `DragValue` — finite-only.
/// Only `value` changes; `at_sec`/`property` and every other entry
/// are untouched.
pub fn set_keyframe_value(
    keyframes: &mut Vec<KeyframeView>,
    index: usize,
    value: f64,
) -> bool {
    if !value.is_finite() {
        return false;
    }
    match keyframes.get_mut(index) {
        Some(view) => {
            view.value = value;
            true
        }
        None => false,
    }
}

// ---------------------------------------------------------------------------
// Timeline clip `keyframe_secs` bridge (T720)
// ---------------------------------------------------------------------------
//
// `crate::timeline::TimelineClip` carries bare clip-local times in
// `keyframe_secs: Vec<f32>` (painted as diamonds by
// `timeline::keyframe_diamond_points`: finite times in
// `0.0..=duration_sec` paint, everything else is skipped, stored order
// and duplicates kept verbatim). The panel bridge below maps those
// plain seconds — no timeline type is imported here — to sorted rows
// and offers add/delete purely on the integrator-owned `Vec<f32>`.

/// Dedupe tolerance (seconds) for [`add_keyframe_at`]: an existing
/// finite entry within this distance of the new time counts as the
/// same keyframe.
pub const KEYFRAME_SECS_EPS: f32 = 1e-4;

/// One timeline-clip keyframe time as shown by the clip-rows panel:
/// a bare clip-local second (no property/value — see
/// [`KeyframeView`] for the richer model-keyframe view). Pure value
/// type built by [`keyframe_rows_for_clip`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct KeyframeRow {
    /// Clip-local seconds (`0.0` is the clip's first instant), copied
    /// verbatim from the entry in `keyframe_secs`.
    pub clip_local_sec: f32,
    /// Timeline seconds: sanitized clip start + [`Self::clip_local_sec`].
    pub timeline_sec: f32,
    /// **Original** position of this entry in the `keyframe_secs`
    /// slice passed to [`keyframe_rows_for_clip`] — pre-filter and
    /// pre-sort. This is *not* the row's position in the sorted rows
    /// vec (that position is the panel's `selected_row_index`); it is
    /// the index to hand [`delete_keyframe_at`] to remove exactly this
    /// entry from the integrator-owned vec.
    pub index: usize,
}

impl KeyframeRow {
    /// Faithful constructor: fields are stored as given (no
    /// sanitizing), so a row built by hand converts back unchanged.
    pub fn new(clip_local_sec: f32, timeline_sec: f32, index: usize) -> Self {
        Self {
            clip_local_sec,
            timeline_sec,
            index,
        }
    }

    /// Timeline timecode of this row ([`crate::preview::format_timecode`]
    /// of [`Self::timeline_sec`]), e.g. `"00:12.5"`.
    pub fn timecode(&self) -> String {
        crate::preview::format_timecode(self.timeline_sec as f64)
    }

    /// List label: `"00:12.5 · 2.50s local"` (timeline timecode +
    /// clip-local seconds).
    pub fn label(&self) -> String {
        format!("{} · {:.2}s local", self.timecode(), self.clip_local_sec)
    }
}

/// Map a timeline clip's bare `keyframe_secs` to sorted panel rows.
///
/// Only plain params are taken (no `timeline::TimelineClip` import):
/// `start_sec`/`duration_sec` are the clip's timeline start and length,
/// `keyframe_secs` its clip-local times. Sanitizing mirrors the
/// timeline helpers: a non-finite or negative `start_sec` /
/// `duration_sec` counts as `0.0` (`sanitize_non_negative` rule), and a
/// keyframe time is **skipped** (never clamped into range) when it is
/// non-finite or outside `0.0..=duration_sec` — the exact filter
/// `keyframe_diamond_points` paints with (a sanitized duration of
/// `0.0` therefore keeps only a time of exactly `0.0`). A finite sum
/// that overflows to a non-finite `timeline_sec` is likewise skipped.
///
/// Rows are sorted by clip-local time ascending, ties by original
/// index (stable, deterministic). Duplicates are **kept**, one row
/// per stored entry, matching the timeline's stored-verbatim rule.
/// Each row's [`KeyframeRow::index`] is the entry's position in the
/// input slice. Pure.
pub fn keyframe_rows_for_clip(
    start_sec: f32,
    duration_sec: f32,
    keyframe_secs: &[f32],
) -> Vec<KeyframeRow> {
    let start = sanitize_sec_f32(start_sec);
    let duration = sanitize_sec_f32(duration_sec);
    let mut rows: Vec<KeyframeRow> = keyframe_secs
        .iter()
        .enumerate()
        .filter_map(|(index, &sec)| {
            if !sec.is_finite() || sec < 0.0 || sec > duration {
                return None;
            }
            let timeline_sec = start + sec;
            if !timeline_sec.is_finite() {
                return None;
            }
            Some(KeyframeRow {
                clip_local_sec: sec,
                timeline_sec,
                index,
            })
        })
        .collect();
    rows.sort_by(|a, b| {
        a.clip_local_sec
            .partial_cmp(&b.clip_local_sec)
            .unwrap_or(Ordering::Equal)
            .then_with(|| a.index.cmp(&b.index))
    });
    rows
}

/// Insert `at_sec` (clip-local seconds) into an integrator-owned
/// `keyframe_secs` vec, keeping it sorted, and return the inserted
/// time. `None` (vec unchanged) when `at_sec` is non-finite or
/// negative, or when an existing finite entry is within
/// [`KEYFRAME_SECS_EPS`] of it (dedupe). The insert position is the
/// first stored entry greater than `at_sec` (non-finite stored
/// entries are skipped over by that scan), which is the sorted
/// position for the sorted vecs this fn maintains.
///
/// There is deliberately **no duration check** — this op cannot know
/// the clip's length; the caller gates the time to `0.0..=duration`
/// (the panel UI does, via the playhead-inside-clip test). Pure list
/// operation on the caller's vec.
pub fn add_keyframe_at(keyframe_secs: &mut Vec<f32>, at_sec: f32) -> Option<f32> {
    if !at_sec.is_finite() || at_sec < 0.0 {
        return None;
    }
    if keyframe_secs
        .iter()
        .any(|&sec| sec.is_finite() && (sec - at_sec).abs() <= KEYFRAME_SECS_EPS)
    {
        return None;
    }
    let pos = keyframe_secs
        .iter()
        .position(|&sec| sec.is_finite() && sec > at_sec)
        .unwrap_or(keyframe_secs.len());
    keyframe_secs.insert(pos, at_sec);
    Some(at_sec)
}

/// Remove the entry at `index` from an integrator-owned
/// `keyframe_secs` vec, returning the removed clip-local time;
/// `None` (vec unchanged) when `index` is out of bounds. `index` is a
/// position in the vec **as stored** — for a panel row that is
/// [`KeyframeRow::index`], not the row's sorted position. The stored
/// entry is removed verbatim (no sanitizing). Pure list operation.
pub fn delete_keyframe_at(keyframe_secs: &mut Vec<f32>, index: usize) -> Option<f32> {
    if index < keyframe_secs.len() {
        Some(keyframe_secs.remove(index))
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Clipboard-style ops on `keyframe_secs` (T869)
// ---------------------------------------------------------------------------

/// Copy the clip-local keyframe times in the inclusive range
/// `[start, end]` (seconds) out of `secs`, **rebased to `0` at the
/// range start**: each copied time `t` is returned as
/// `t - sanitized_start`, so a keyframe exactly at the range start
/// copies as `0.0` and the result is ready to paste at a destination
/// with [`paste_keyframes_at`] (which adds the destination time back).
///
/// Bounds are sanitized like the captions trim range
/// (`sanitized_trim_range` in `captions.rs`): a non-finite bound makes
/// the range invalid and copies nothing (empty vec — a `NaN`/`±∞`
/// bound is never silently coerced to `0.0` or to "the end"), a finite
/// negative bound sanitizes to `0.0` (`sanitize_sec_f32`), and a
/// sanitized `end` before the sanitized `start` copies nothing.
/// Equal sanitized bounds are a valid point range (unlike caption
/// trim, a single instant is a meaningful keyframe time here).
///
/// Only finite stored entries inside the inclusive range are copied;
/// non-finite and out-of-range entries are skipped. Duplicates are
/// kept — one copied time per stored entry, matching the timeline's
/// stored-verbatim rule — and the result is sorted ascending
/// regardless of the stored order. The input slice is untouched.
/// Pure.
pub fn copy_keyframes_in_range(secs: &[f32], start: f32, end: f32) -> Vec<f32> {
    if !start.is_finite() || !end.is_finite() {
        return Vec::new();
    }
    let range_start = sanitize_sec_f32(start);
    let range_end = sanitize_sec_f32(end);
    if range_end < range_start {
        return Vec::new();
    }
    let mut copied: Vec<f32> = secs
        .iter()
        .filter_map(|&sec| {
            if sec.is_finite() && sec >= range_start && sec <= range_end {
                Some(sec - range_start)
            } else {
                None
            }
        })
        .collect();
    copied.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
    copied
}

/// Paste clipboard `pasted` offsets (as produced by
/// [`copy_keyframes_in_range`], i.e. `0`-based) into the
/// integrator-owned `secs` vec at clip-local destination `at_sec`,
/// returning how many entries were actually inserted.
///
/// Each offset `o` targets `o + at_sec` and is inserted with
/// [`add_keyframe_at`] per item, in `pasted` slice order. **Chosen
/// ordering semantics** (versus appending everything and then sorting
/// the whole vec): there is no whole-vec sort or reorder — existing
/// entries are never moved relative to each other, and each new entry
/// lands at [`add_keyframe_at`]'s insert position (the first finite
/// stored entry greater than the target). A sorted vec therefore
/// stays sorted, consistent with the T720 add; an unsorted verbatim
/// vec (the timeline's storage convention, T702) keeps its stored
/// order apart from those insertions and is *not* made fully sorted.
///
/// Validation and dedupe are delegated entirely to
/// [`add_keyframe_at`] applied to the *result* `o + at_sec`: a result
/// that is non-finite (a non-finite offset/destination, or a sum
/// overflowing to infinity), negative, or within
/// [`KEYFRAME_SECS_EPS`] of an existing finite entry — including an
/// entry inserted earlier in this same paste — is skipped and not
/// counted. The offset and `at_sec` are not separately validated, so
/// e.g. a negative offset whose sum is still `>= 0.0` lands normally,
/// while `paste_keyframes_at(secs, &[0.0, 2.0], -1.0)` skips the
/// `-1.0` result and inserts only `1.0`.
///
/// There is deliberately **no duration check** (like
/// [`add_keyframe_at`], this op cannot know the clip's length); the
/// caller gates the destination to `0.0..=duration` if wanted. Pure
/// list operation on the caller's vec.
pub fn paste_keyframes_at(secs: &mut Vec<f32>, pasted: &[f32], at_sec: f32) -> usize {
    let mut inserted = 0;
    for &offset in pasted {
        if add_keyframe_at(secs, offset + at_sec).is_some() {
            inserted += 1;
        }
    }
    inserted
}

// ---------------------------------------------------------------------------
// Typed clipboard ops on `model::Keyframe` (T1774)
// ---------------------------------------------------------------------------

/// Clipboard payload for full model keyframes: the entries selected by
/// [`copy_keyframes`], sorted by `time` ascending with every `id`
/// stripped to the empty default (`String::new()`). The stripped id is
/// the "no identity" sentinel for this type — a clipboard entry never
/// carries a usable identity, so [`paste_keyframes`] always assigns a
/// freshly minted id instead of resurrecting (or colliding with) a
/// source id. Every other `model::Keyframe` field (`time`, `property`,
/// `value`, `easing`, handles and `extra`) is stored verbatim.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct KeyframeClipboard {
    pub entries: Vec<model::Keyframe>,
}

/// Copy the keyframes at `indices` out of `keyframes` into a
/// [`KeyframeClipboard`]: one entry per in-bounds index occurrence;
/// out-of-bounds indices are skipped (never panicking, never
/// clamped to a valid entry). The entries are sorted by `time`
/// ascending (stable for equal times, which keep their relative
/// `indices` order); a non-finite `time` compares equal to its
/// neighbours like [`sort_keyframes`]. Source ids are **not**
/// preserved — each copied entry's `id` is stripped to the empty
/// default (see [`KeyframeClipboard`]); all other fields are cloned
/// verbatim and the source slice is untouched. Pure.
pub fn copy_keyframes(
    keyframes: &[model::Keyframe],
    indices: &[usize],
) -> KeyframeClipboard {
    let mut entries: Vec<model::Keyframe> = indices
        .iter()
        .filter_map(|&index| keyframes.get(index))
        .cloned()
        .collect();
    for entry in &mut entries {
        entry.id = String::new();
    }
    entries.sort_by(|a, b| a.time.partial_cmp(&b.time).unwrap_or(Ordering::Equal));
    KeyframeClipboard { entries }
}

/// Paste `clipboard` into the integrator-owned `target` vec so its
/// first entry lands exactly at clip-local `at_sec`, returning how
/// many entries were actually inserted.
///
/// The shift is `offset = at_sec - first.time`, where `first` is the
/// first entry as stored (`entries.first()` — the earliest entry for a
/// clipboard built by [`copy_keyframes`], which sorts by time); each
/// entry's new time is `entry.time + offset`, so the copied spacing
/// is preserved. A non-finite `at_sec` inserts nothing (`0` returned,
/// `target` untouched, `id_mint` never called — never coerced to
/// `0.0`), and an entry whose shifted time is non-finite (a non-finite
/// stored time, or a sum overflowing to infinity) is skipped, also
/// without calling `id_mint`.
///
/// Every inserted entry is a verbatim clone of its clipboard entry
/// apart from `time` and `id`: `id` is `id_mint(n)`, where `n` is the
/// 0-based count of entries already inserted by this paste (so the
/// mint arguments are `0, 1, 2, …` over the inserted entries, in
/// clipboard order, with no gaps from skipped entries). Uniqueness of
/// the minted ids is the caller's responsibility; a minted id that
/// duplicates an existing one is still assigned verbatim.
///
/// **Collisions are kept, never deduped** (unlike
/// [`paste_keyframes_at`] on the bare secs vec): an entry landing on
/// an existing time — even an exact time+property+value duplicate of
/// an existing entry or of an earlier entry in the same paste — is
/// inserted anyway. When at least one entry is inserted, `target` is
/// left sorted by `time` ascending (stable, so at equal times
/// pre-existing entries stay before pasted ones and pasted entries
/// keep clipboard order); when nothing is inserted, `target` is
/// untouched, unsorted or not. There is deliberately **no**
/// negative-time or duration check (a finite negative shifted time is
/// kept verbatim, like the stored model times this op moves); the
/// caller gates the destination if wanted.
pub fn paste_keyframes(
    clipboard: &KeyframeClipboard,
    target: &mut Vec<model::Keyframe>,
    at_sec: f64,
    mut id_mint: impl FnMut(usize) -> String,
) -> usize {
    if !at_sec.is_finite() {
        return 0;
    }
    let Some(first) = clipboard.entries.first() else {
        return 0;
    };
    let offset = at_sec - first.time;
    let mut inserted = 0usize;
    for entry in &clipboard.entries {
        let time = entry.time + offset;
        if !time.is_finite() {
            continue;
        }
        let mut pasted = entry.clone();
        pasted.time = time;
        pasted.id = id_mint(inserted);
        target.push(pasted);
        inserted += 1;
    }
    if inserted > 0 {
        target.sort_by(|a, b| a.time.partial_cmp(&b.time).unwrap_or(Ordering::Equal));
    }
    inserted
}

// ---------------------------------------------------------------------------
// Range-query helpers on `model::Keyframe` (T1884)
// ---------------------------------------------------------------------------
//
// Index-returning companions to the bare-secs [`copy_keyframes_in_range`]
// (which copies and rebases times) and the typed clipboard ops above,
// plus the reference-returning exact-time lookup [`keyframe_at_time`]
// (T1950). These operate directly on a `&[model::Keyframe]` slice (the
// time field is `time`) and return positions in that slice (or, for
// `keyframe_at_time`, a reference into it), so callers can map hits
// back to selection/panel rows without cloning. These helpers share
// one validation rule, [`valid_keyframe_sec`]: a time is usable only
// when finite and `>= 0.0` (`-0.0` normalizes to `0.0` via
// [`sanitize_sec`]). Invalid *stored* keyframe times are skipped
// entirely — never coerced to `0.0` — so a corrupt `NaN`/`-inf` entry
// cannot spuriously match a range or query starting at `0.0`. None of
// these helpers assumes the slice is sorted by time: they scan the
// entries (`O(n)`; `keyframe_at_time` stops at its first match), so
// they are correct on any stored order.

/// Validated keyframe time for the range-query helpers below: `Some`
/// (normalized through [`sanitize_sec`], so `-0.0` becomes `0.0`) only
/// when `sec` is finite and `>= 0.0`; non-finite or negative input is
/// rejected (`None`) rather than silently coerced to `0.0`. This is the
/// [`crate::markers::marker_indices_in_range`] companion's
/// `valid_time_sec` rule, spelled with this file's [`sanitize_sec`].
fn valid_keyframe_sec(sec: f64) -> Option<f64> {
    if sec.is_finite() && sec >= 0.0 {
        Some(sanitize_sec(sec))
    } else {
        None
    }
}

/// Indices (in ascending slice-index order) of the keyframes whose
/// time falls in the half-open range `[start_sec, end_sec)`: a
/// keyframe exactly at `start_sec` is included, a keyframe exactly at
/// `end_sec` is excluded. This mirrors
/// [`crate::markers::marker_indices_in_range`] (T1778) and deliberately
/// differs from the bare-secs [`copy_keyframes_in_range`], whose range
/// is inclusive at both ends (an equal-bounds point range copies an
/// exact hit there; here `end_sec == start_sec` is empty).
///
/// An invalid bound (non-finite or negative, per
/// [`valid_keyframe_sec`]), an empty range (`end_sec == start_sec`), or
/// a swapped range (`end_sec < start_sec`) yields an empty vec.
/// Keyframes whose stored time is invalid are skipped. The slice is
/// scanned in full (`O(n)`, no sorted-order assumption) and is not
/// modified; the returned indices are in slice order, not time order.
/// Pure.
pub fn keyframe_indices_in_range(
    keyframes: &[model::Keyframe],
    start_sec: f64,
    end_sec: f64,
) -> Vec<usize> {
    let (Some(start_sec), Some(end_sec)) = (
        valid_keyframe_sec(start_sec),
        valid_keyframe_sec(end_sec),
    ) else {
        return Vec::new();
    };
    if end_sec <= start_sec {
        return Vec::new();
    }
    keyframes
        .iter()
        .enumerate()
        .filter_map(|(index, keyframe)| {
            let time_sec = valid_keyframe_sec(keyframe.time)?;
            (time_sec >= start_sec && time_sec < end_sec).then_some(index)
        })
        .collect()
}

/// Index of the keyframe nearest to `time_sec`, by absolute distance
/// `|keyframe_time - time_sec|` over valid times (see the section
/// docs): the smallest distance wins, and an exact tie goes to the
/// *earlier* index in slice order (the scan only replaces the best on
/// a strictly smaller distance). The whole slice is scanned (`O(n)`) —
/// no sorting assumption is needed.
///
/// Returns `None` for an empty slice, a slice with no keyframe at a
/// valid time, or an invalid query time (non-finite or negative per
/// [`valid_keyframe_sec`]; `-0.0` is valid and queries `0.0`). Pure.
pub fn nearest_keyframe_index(
    keyframes: &[model::Keyframe],
    time_sec: f64,
) -> Option<usize> {
    let query_sec = valid_keyframe_sec(time_sec)?;
    let mut best: Option<(usize, f64)> = None;
    for (index, keyframe) in keyframes.iter().enumerate() {
        let Some(keyframe_sec) = valid_keyframe_sec(keyframe.time) else {
            continue;
        };
        let distance = (keyframe_sec - query_sec).abs();
        if distance.is_finite()
            && best.map_or(true, |(_, best_distance)| distance < best_distance)
        {
            best = Some((index, distance));
        }
    }
    best.map(|(index, _)| index)
}

/// Exact-time tolerance (seconds) for [`keyframe_at_time`]: a stored
/// (sanitized) keyframe time counts as equal to the query time when
/// their absolute difference is **less than or equal to** this value
/// (so a difference of exactly `1e-9` matches; anything strictly
/// greater does not).
pub const KEYFRAME_TIME_EPSILON_SEC: f64 = 1e-9;

/// First keyframe at exactly `time_sec` (T1950), by sanitized
/// equality: the query time and each stored time are validated and
/// normalized through [`valid_keyframe_sec`] (`-0.0` becomes `0.0`;
/// non-finite or negative is rejected), and a keyframe matches when
/// `|stored_time - time_sec| <= KEYFRAME_TIME_EPSILON_SEC`.
/// When several keyframes match — exact duplicates, or distinct
/// times all within the epsilon of the query — the **first in slice
/// order** wins (not the closest), mirroring the earlier-index tie
/// rule of [`nearest_keyframe_index`].
///
/// Returns `None` for an empty slice, a slice with no keyframe at a
/// valid time within the epsilon of the query, or an invalid query
/// time (non-finite or negative per [`valid_keyframe_sec`]; `-0.0`
/// is valid and queries `0.0`). Invalid stored times are skipped,
/// never coerced to `0.0`. The slice is scanned in order (`O(n)` worst
/// case, stopping at the first match) — no sorted-order assumption —
/// and is not modified. Unlike [`nearest_keyframe_index`], a valid
/// query with no within-epsilon keyframe yields `None`, never the
/// closest keyframe. Pure.
pub fn keyframe_at_time<'a>(
    keyframes: &'a [model::Keyframe],
    time_sec: f64,
) -> Option<&'a model::Keyframe> {
    let query_sec = valid_keyframe_sec(time_sec)?;
    keyframes.iter().find(|keyframe| {
        valid_keyframe_sec(keyframe.time)
            .map_or(false, |keyframe_sec| {
                (keyframe_sec - query_sec).abs() <= KEYFRAME_TIME_EPSILON_SEC
            })
    })
}

// ---------------------------------------------------------------------------
// Model-keyframe deletion by time / range (T2040)
// ---------------------------------------------------------------------------
//
// Mutating companions to the T1884/T1950 lookups above, sharing their
// one validation rule ([`valid_keyframe_sec`]): query/bound times are
// validated through it, stored times are validated through it too —
// invalid stored entries are skipped (never coerced to `0.0`), so a
// corrupt `NaN`/`-inf`/negative entry cannot spuriously match a query
// or range starting at `0.0` (in [`delete_keyframes_in_range`] such
// entries are simply retained). Neither helper assumes the vec is
// sorted by time: both scan in slice order (`O(n)`).

/// Remove the first keyframe at (within `epsilon` of) `time_sec`
/// (T2040), returning whether one was removed: the vec is scanned in
/// slice order and the **first** entry whose sanitized time matches
/// is removed (`true`); when no entry matches, `false` is returned
/// with the vec untouched. Exactly one entry is removed on a hit —
/// later duplicates, and later entries also within the epsilon (even
/// an exact hit closer than an earlier within-epsilon entry), stay —
/// so this is first-in-slice, not closest-match, mirroring
/// [`keyframe_at_time`]; survivors keep their relative order.
///
/// Sanitizing:
///
/// - Query: validated through [`valid_keyframe_sec`] (T1884;
///   `-0.0` becomes `0.0`). An invalid query (non-finite or
///   negative) removes nothing and returns `false`.
/// - Stored times: validated through [`valid_keyframe_sec`] as
///   above; invalid stored times are skipped, never coerced to
///   `0.0`.
/// - `epsilon`: used verbatim when finite and `>= 0.0`; otherwise
///   (non-finite or negative) it sanitizes to `0.0`, i.e. exact
///   match only (`-0.0` satisfies the `>= 0.0` branch and is
///   likewise exact-only). A keyframe matches when
///   `|stored_time - time_sec| <= epsilon`, the boundary inclusive.
///
/// An empty vec yields `false`. Pure list operation on the caller's
/// vec; re-deriving timeline secs / panel rows is the caller's job.
pub fn delete_keyframe_at_time(
    keyframes: &mut Vec<model::Keyframe>,
    time_sec: f64,
    epsilon: f64,
) -> bool {
    let Some(query_sec) = valid_keyframe_sec(time_sec) else {
        return false;
    };
    let epsilon_sec = if epsilon.is_finite() && epsilon >= 0.0 {
        epsilon
    } else {
        0.0
    };
    let position = keyframes.iter().position(|keyframe| {
        valid_keyframe_sec(keyframe.time).map_or(false, |keyframe_sec| {
            (keyframe_sec - query_sec).abs() <= epsilon_sec
        })
    });
    match position {
        Some(index) => {
            keyframes.remove(index);
            true
        }
        None => false,
    }
}

/// Remove every keyframe whose sanitized time falls in the half-open
/// range `[start, end)` (T2040), returning how many were removed:
/// a keyframe exactly at `start` is removed, a keyframe exactly at
/// `end` is retained. This mirrors [`keyframe_indices_in_range`]'s
/// range (see its docs for the deliberate difference from the
/// inclusive bare-secs `copy_keyframes_in_range`). Survivors are
/// retained in their original relative order.
///
/// Bounds are validated through [`valid_keyframe_sec`] (T1884;
/// `-0.0` becomes `0.0`): an invalid bound (non-finite or negative,
/// either side) removes nothing (`0`) and leaves the vec untouched
/// — bounds are never sanitized/coerced to `0.0` or to "the end".
/// An empty range (`end == start`) or a swapped range
/// (`end < start`) likewise removes nothing (`0`, untouched).
/// Stored times are validated the same way: invalid stored times
/// are not in any range and are retained, never coerced to `0.0`.
///
/// An empty vec yields `0`. Pure list operation on the caller's
/// vec; re-deriving timeline secs / panel rows is the caller's job.
pub fn delete_keyframes_in_range(
    keyframes: &mut Vec<model::Keyframe>,
    start: f64,
    end: f64,
) -> usize {
    let (Some(start_sec), Some(end_sec)) = (
        valid_keyframe_sec(start),
        valid_keyframe_sec(end),
    ) else {
        return 0;
    };
    if end_sec <= start_sec {
        return 0;
    }
    let before = keyframes.len();
    keyframes.retain(|keyframe| {
        valid_keyframe_sec(keyframe.time).map_or(true, |time_sec| {
            !(time_sec >= start_sec && time_sec < end_sec)
        })
    });
    before - keyframes.len()
}

// ---------------------------------------------------------------------------
// Model-keyframe time ordering (T1932)
// ---------------------------------------------------------------------------
//
// Additive companions to the T1884 range-query helpers above: where
// those skip invalid stored times (`valid_keyframe_sec`), the ordering
// helpers below assign every non-finite time the sort key `+inf` so a
// corrupt entry sinks to the end instead of comparing "equal" to every
// neighbour (the `(time, property)` private write-back helper and the
// `[KeyframeView]` [`sort_keyframes`] both use `partial_cmp` with an
// `Ordering::Equal` fallback, which leaves `NaN` times interleaved).
// Finite negative times keep their value here (they order before `0`);
// this is deliberately neither `sanitize_sec` (negative -> `0.0`) nor
// `valid_keyframe_sec` (negative -> rejected).

/// Sanitized sort key for a stored model-keyframe `time` (T1932): the
/// time itself when finite, otherwise `f64::INFINITY`. Every non-finite
/// stored time — `NaN`, `+inf` **and** `-inf` — therefore sorts last
/// (after every finite time, including a stored finite `f64::MAX`).
/// The result is never `NaN`, so `partial_cmp` on two keys is always
/// `Some` (this is the ordering `f64::total_cmp` would give on the
/// sanitized keys, except `-0.0`/`0.0` stay *equal* here, preserving
/// the stable input order of zero-valued keys). Pure.
fn sanitized_keyframe_time(time: f64) -> f64 {
    if time.is_finite() {
        time
    } else {
        f64::INFINITY
    }
}

/// Stable-sort `keyframes` by sanitized `time` ascending (T1932; see
/// [`sanitized_keyframe_time`] for the key rule): finite times in
/// value order, then every non-finite time (`NaN`/`±inf`) last in its
/// original relative order. Equal sanitized times — including
/// `-0.0` vs `0.0` — keep their original relative order (stable sort;
/// distinguishable in tests by `id`), and no other field is consulted:
/// unlike the private `(time, property)` write-back helper and
/// [`sort_keyframes`] for views, there is no property/value tie-break.
///
/// Named `sort_model_keyframes_by_time`, not `sort_keyframes`,
/// because [`sort_keyframes`] already is the public sort for
/// `[KeyframeView]`. Only the order changes — stored `time` values
/// are not rewritten (`NaN` stays `NaN`, it just sorts last).
/// Pure list operation on the caller's vec.
pub fn sort_model_keyframes_by_time(keyframes: &mut Vec<model::Keyframe>) {
    keyframes.sort_by(|a, b| {
        sanitized_keyframe_time(a.time)
            .partial_cmp(&sanitized_keyframe_time(b.time))
            .unwrap()
    });
}

/// Whether `keyframes` is already sorted by sanitized `time`
/// (T1932): `true` when the [`sanitized_keyframe_time`] keys are
/// non-decreasing, so equal times (in any original order) and a
/// trailing run of non-finite times all count as sorted, while any
/// strictly decreasing adjacent pair — finite, or finite after a
/// non-finite entry — makes it `false`. Empty and single-entry
/// slices are sorted. Mirrors the ordering of
/// [`sort_model_keyframes_by_time`]: that fn turns any slice for
/// which this returns `false` into one for which it returns `true`,
/// and is a no-op (order-wise) on slices already `true` here. Pure.
pub fn keyframes_are_sorted(keyframes: &[model::Keyframe]) -> bool {
    keyframes.windows(2).all(|pair| {
        sanitized_keyframe_time(pair[0].time)
            .partial_cmp(&sanitized_keyframe_time(pair[1].time))
            .unwrap()
            != Ordering::Greater
    })
}

/// Shift every entry of `secs` by `delta` seconds, **dropping** the
/// entries that would go negative, and return
/// `(shifted, dropped)`: how many finite entries were kept at their
/// shifted times, and how many finite entries were removed because
/// `sec + delta < 0.0`. A result landing exactly on `0.0` is kept
/// (and counted as shifted). This is clamp-*drop*, not
/// clamp-to-zero: unlike `captions::shift_cues` (which clamps each
/// cue's applied delta so its start lands on `0.0` and its duration
/// survives), a bare keyframe time has no duration to preserve, so a
/// negative result removes the keyframe outright.
///
/// The surviving order is the original stored order — the vec is
/// never re-sorted (mirroring `captions::shift_cues` and the
/// timeline's unsorted-verbatim storage, T702).
///
/// Mirroring `captions::shift_cues` sanitizing:
///
/// * A non-finite or zero `delta` (including `-0.0`) is a no-op:
///   `(0, 0)` with `secs` untouched — in particular no entries are
///   dropped on a zero shift, however negative a stored entry is.
/// * A non-finite stored entry is retained verbatim and counted as
///   neither shifted nor dropped (the captions "skip" rule; this op
///   does not purge invalid entries other ops store verbatim).
/// * A finite entry whose shifted result overflows to a non-finite
///   value is likewise retained at its original time and counted as
///   neither (the captions overflow skip).
///
/// An empty vec yields `(0, 0)`. Pure list operation on the caller's
/// vec; no duration check (a shifted-past-the-end entry is kept —
/// display filtering against the clip duration is the caller's /
/// rows' job, as with [`add_keyframe_at`]).
pub fn shift_keyframes_dropping_negative(secs: &mut Vec<f32>, delta: f32) -> (usize, usize) {
    if !delta.is_finite() || delta == 0.0 {
        return (0, 0);
    }
    let mut shifted = 0;
    let mut dropped = 0;
    let mut kept: Vec<f32> = Vec::with_capacity(secs.len());
    for &sec in secs.iter() {
        if !sec.is_finite() {
            kept.push(sec);
            continue;
        }
        let result = sec + delta;
        if !result.is_finite() {
            // Overflow (finite + finite): retain the original time,
            // count neither — the captions overflow skip.
            kept.push(sec);
            continue;
        }
        if result < 0.0 {
            dropped += 1;
            continue;
        }
        kept.push(result);
        shifted += 1;
    }
    *secs = kept;
    (shifted, dropped)
}

// ---------------------------------------------------------------------------
// Panel state
// ---------------------------------------------------------------------------

/// State for the keyframes panel prototype: the selected clip's keyframe
/// list (views, sorted), the selected row, the property chosen for the
/// next add, the interpolation new keyframes will carry when
/// converted to models, and the easing curve chosen for evaluating
/// them ([`Self::chosen_curve`], kept in sync with the interpolation
/// by [`Self::set_chosen_curve`] / [`Self::set_interpolation`]). The
/// list is seeded from the selected clip with
/// [`Self::from_clip`] / [`Self::sync_from_clip`]; the panel does not
/// re-read the clip every frame, so unapplied adds/deletes/edits here
/// are not discarded implicitly.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct KeyframesPanelState {
    pub keyframes: Vec<KeyframeView>,
    /// Index into `keyframes` of the selected keyframe, if any (always
    /// in bounds after every mutating method on this type).
    pub selected: Option<usize>,
    /// Property the next add-at-playhead keyframes.
    pub chosen_property: KeyframeProperty,
    /// Interpolation written for newly added keyframes on model
    /// conversion ([`KeyframeView::to_model_with_id`],
    /// [`Self::to_models`]). State only: changing it does not rewrite
    /// existing views (they carry no easing) — use
    /// [`KeyframeView::apply_to_model_with_interpolation`] per existing
    /// keyframe to change a stored easing.
    pub interpolation: Interpolation,
    /// Easing curve chosen for evaluating keyframes ([`value_at`]
    /// with this panel's list). Defaults to [`EasingCurve::Linear`].
    /// Keep it in sync with [`Self::interpolation`] via
    /// [`Self::set_chosen_curve`] / [`Self::set_interpolation`] —
    /// direct field assignment (as some callers/tests do) bypasses
    /// the sync, leaving `interpolation` authoritative for model
    /// conversion ([`Self::to_models`]) until a setter runs. Note
    /// the sync is lossy in the curve→interpolation direction: only
    /// [`EasingCurve::Hold`] maps to [`Interpolation::Hold`], every
    /// other curve maps to [`Interpolation::Linear`] (see
    /// [`EasingCurve::to_interpolation`]).
    pub chosen_curve: EasingCurve,
    /// Timeline-clip bridge rows (T720): sorted bare keyframe times
    /// for the clip seeded by [`Self::set_from_clip`] (see
    /// [`keyframe_rows_for_clip`]). Independent of `keyframes` above —
    /// the two lists come from different sources (`TimelineClip`'s
    /// `keyframe_secs` vs `model::Clip::keyframes`) and are seeded by
    /// different calls. Empty until seeded.
    pub clip_rows: Vec<KeyframeRow>,
    /// Index into `clip_rows` (sorted row position — **not**
    /// [`KeyframeRow::index`], the position in the caller's raw secs
    /// vec) of the selected bridge row, if any. Kept safe by every
    /// mutating bridge method here: clamped to the last row when it
    /// falls past the end of a non-empty list after a re-seed, cleared
    /// when the list is empty.
    pub selected_row_index: Option<usize>,
    /// Sanitized clip start stored by the last
    /// [`Self::set_from_clip`] (non-finite/negative → `0.0`); lets
    /// [`Self::refresh_clip_rows`] re-derive [`Self::clip_rows`] from a
    /// mutated secs vec without the caller repeating the clip timing.
    pub clip_start_sec: f32,
    /// Sanitized clip duration stored by the last
    /// [`Self::set_from_clip`]; see [`Self::clip_start_sec`].
    pub clip_duration_sec: f32,
}

impl KeyframesPanelState {
    /// An empty state: no keyframes, Position X / Linear chosen.
    pub fn new() -> Self {
        Self::default()
    }

    /// Panel state seeded from persistence-model keyframes (converted
    /// via [`views_from_model`] and sorted).
    pub fn from_model(keyframes: &[model::Keyframe]) -> Self {
        let mut views = views_from_model(keyframes);
        sort_keyframes(&mut views);
        Self {
            keyframes: views,
            ..Self::default()
        }
    }

    /// Panel state seeded from the selected clip's keyframes.
    pub fn from_clip(clip: &model::Clip) -> Self {
        Self::from_model(&clip.keyframes)
    }

    /// Replace the list with `clip`'s keyframes (e.g. after the selected
    /// clip changed), keeping the chosen property, interpolation and
    /// chosen curve.
    /// The selection is kept only if still in bounds. The timeline-secs
    /// bridge rows ([`Self::clip_rows`]) belonged to the previously
    /// seeded clip, so they are cleared rather than left showing
    /// another clip's keyframes — re-seed them with
    /// [`Self::set_from_clip`] / [`render_clip_keyframes_panel`] (call
    /// it after this when both lists are used).
    pub fn sync_from_clip(&mut self, clip: &model::Clip) {
        self.keyframes = views_from_clip(clip);
        if let Some(idx) = self.selected {
            if idx >= self.keyframes.len() {
                self.selected = None;
            }
        }
        self.clip_rows.clear();
        self.selected_row_index = None;
    }

    /// Choose the easing curve for evaluation and sync
    /// [`Self::interpolation`] to it: [`EasingCurve::Hold`] →
    /// [`Interpolation::Hold`], every other curve →
    /// [`Interpolation::Linear`] (lossy — see
    /// [`EasingCurve::to_interpolation`]). Prefer this over assigning
    /// [`Self::chosen_curve`] directly.
    pub fn set_chosen_curve(&mut self, curve: EasingCurve) {
        self.chosen_curve = curve;
        self.interpolation = curve.to_interpolation();
    }

    /// Choose the model interpolation and sync [`Self::chosen_curve`]
    /// to it: [`Interpolation::Linear`] resets the curve to
    /// [`EasingCurve::Linear`] (discarding any non-linear curve
    /// previously chosen), [`Interpolation::Hold`] →
    /// [`EasingCurve::Hold`]. Prefer this over assigning
    /// [`Self::interpolation`] directly when the curve matters.
    pub fn set_interpolation(&mut self, interpolation: Interpolation) {
        self.interpolation = interpolation;
        self.chosen_curve = EasingCurve::from_interpolation(interpolation);
    }

    /// Number of keyframes currently in the panel list.
    pub fn len(&self) -> usize {
        self.keyframes.len()
    }

    /// Whether the panel list is empty.
    pub fn is_empty(&self) -> bool {
        self.keyframes.is_empty()
    }

    /// The selected keyframe, if the selection is in bounds.
    pub fn selected_keyframe(&self) -> Option<&KeyframeView> {
        self.selected.and_then(|idx| self.keyframes.get(idx))
    }

    /// Select `index` (out-of-bounds clears the selection) and return
    /// the timeline seek target for that row on a clip starting at
    /// `clip_start_sec`. Pure state update — applying the seek to the
    /// transport is the caller's job.
    pub fn click_keyframe(&mut self, index: usize, clip_start_sec: f64) -> Option<f64> {
        match self.keyframes.get(index) {
            Some(view) => {
                let target = view.seek_target(clip_start_sec);
                self.selected = Some(index);
                Some(target)
            }
            None => {
                self.selected = None;
                None
            }
        }
    }

    /// Timeline seek target for the keyframe at `index` without changing
    /// the selection; `None` when out of bounds.
    pub fn seek_target_for_keyframe(&self, index: usize, clip_start_sec: f64) -> Option<f64> {
        self.keyframes
            .get(index)
            .map(|view| view.seek_target(clip_start_sec))
    }

    // -- Timeline clip `keyframe_secs` bridge (T720) --------------------

    /// (Re)seed the bridge rows from a timeline clip's plain timing:
    /// stores the sanitized `start_sec`/`duration_sec` and
    /// `keyframe_rows_for_clip(start_sec, duration_sec, keyframe_secs)`.
    /// The chosen property/interpolation and the model-keyframe list
    /// are untouched. A previous [`Self::selected_row_index`] is kept
    /// safe across the re-seed: clamped to the last row of a
    /// still-non-empty list, cleared when the list is empty (the
    /// captions C2 pattern — never a stale index, never a panic).
    pub fn set_from_clip(
        &mut self,
        start_sec: f32,
        duration_sec: f32,
        keyframe_secs: &[f32],
    ) {
        self.clip_start_sec = sanitize_sec_f32(start_sec);
        self.clip_duration_sec = sanitize_sec_f32(duration_sec);
        self.clip_rows = keyframe_rows_for_clip(start_sec, duration_sec, keyframe_secs);
        self.selected_row_index =
            sanitize_selected_row_index(self.selected_row_index, self.clip_rows.len());
    }

    /// Re-derive [`Self::clip_rows`] from a mutated secs vec using the
    /// clip timing stored by the last [`Self::set_from_clip`] (the
    /// selection is clamped/cleared exactly as there). Call after the
    /// integrator edits `keyframe_secs` behind the panel's back
    /// (undo, split, trim, …).
    pub fn refresh_clip_rows(&mut self, keyframe_secs: &[f32]) {
        let start = self.clip_start_sec;
        let duration = self.clip_duration_sec;
        self.set_from_clip(start, duration, keyframe_secs);
    }

    /// The selected bridge row, if the selection is in bounds.
    pub fn selected_row(&self) -> Option<&KeyframeRow> {
        self.selected_row_index
            .and_then(|idx| self.clip_rows.get(idx))
    }

    /// Timeline seconds of the selected bridge row — the seek target
    /// for the caller to apply to the playhead (`f32`, the timeline's
    /// native unit; cast to `f64` for the `f64` transport). `None`
    /// when nothing valid is selected.
    pub fn selected_row_timeline_sec(&self) -> Option<f32> {
        self.selected_row().map(|row| row.timeline_sec)
    }

    /// Clip-local seconds of the selected bridge row; `None` when
    /// nothing valid is selected.
    pub fn selected_row_clip_local_sec(&self) -> Option<f32> {
        self.selected_row().map(|row| row.clip_local_sec)
    }

    /// Select the bridge row at `row_index` (a position in the sorted
    /// [`Self::clip_rows`]) and return its timeline seek target;
    /// an out-of-bounds index clears the selection and returns `None`.
    /// Pure state update — applying the seek is the caller's job.
    pub fn click_clip_row(&mut self, row_index: usize) -> Option<f32> {
        match self.clip_rows.get(row_index) {
            Some(row) => {
                let target = row.timeline_sec;
                self.selected_row_index = Some(row_index);
                Some(target)
            }
            None => {
                self.selected_row_index = None;
                None
            }
        }
    }

    /// Timeline seek target for the bridge row at `row_index` without
    /// changing the selection; `None` when out of bounds.
    pub fn seek_target_for_clip_row(&self, row_index: usize) -> Option<f32> {
        self.clip_rows.get(row_index).map(|row| row.timeline_sec)
    }

    /// Delete the bridge row at `row_index` (a position in the sorted
    /// [`Self::clip_rows`]) from the integrator-owned `keyframe_secs`
    /// vec and return the removed clip-local time. The vec entry
    /// removed is the one the row was built from
    /// ([`KeyframeRow::index`] — raw storage position), so unsorted /
    /// invalid-entry-laden vecs delete the right keyframe; rows are
    /// then re-derived from the mutated vec with the stored clip
    /// timing. Selection follows the captions pattern: a selection
    /// after the deleted row shifts down one, a selection on the
    /// deleted row lands on the row that took its place (clamped to
    /// the new last row, or cleared when empty), an earlier selection
    /// is kept. `None` (vec and rows unchanged) when `row_index` is
    /// out of bounds or the stored rows no longer line up with the
    /// vec — call [`Self::refresh_clip_rows`] first if the vec was
    /// edited elsewhere (the panel UI refreshes every frame).
    pub fn delete_clip_row_at(
        &mut self,
        keyframe_secs: &mut Vec<f32>,
        row_index: usize,
    ) -> Option<f32> {
        let raw_index = self.clip_rows.get(row_index)?.index;
        let removed = delete_keyframe_at(keyframe_secs, raw_index)?;
        self.selected_row_index = match self.selected_row_index {
            Some(sel) if sel > row_index => Some(sel - 1),
            // On the deleted row: take its place; refresh below clamps
            // to the new last row or clears when the list is empty.
            Some(sel) if sel == row_index => Some(row_index),
            other => other,
        };
        self.refresh_clip_rows(keyframe_secs);
        Some(removed)
    }

    /// Add a clip-local keyframe time to the integrator-owned
    /// `keyframe_secs` vec via [`add_keyframe_at`] (sorted insert,
    /// `KEYFRAME_SECS_EPS` dedupe), re-derive the rows, select the
    /// inserted row, and return the inserted time. `None` (vec and
    /// selection unchanged) when the time is rejected. Note the rows
    /// are filtered to the stored clip duration, so an `at_sec`
    /// outside `0.0..=clip_duration_sec` is inserted into the vec but
    /// shows no row (and selects nothing) — the panel UI gates the
    /// playhead inside the clip before calling this.
    pub fn add_clip_keyframe_at(
        &mut self,
        keyframe_secs: &mut Vec<f32>,
        at_sec: f32,
    ) -> Option<f32> {
        let inserted = add_keyframe_at(keyframe_secs, at_sec)?;
        self.refresh_clip_rows(keyframe_secs);
        self.selected_row_index = self
            .clip_rows
            .iter()
            .position(|row| (row.clip_local_sec - inserted).abs() <= KEYFRAME_SECS_EPS);
        Some(inserted)
    }

    /// Add a keyframe at the playhead for [`Self::chosen_property`] with
    /// the clip's current values (see [`add_keyframe_at_playhead`]);
    /// the first added keyframe becomes the selection. Returns the
    /// added view, or `None` when the playhead is outside `clip` or the
    /// channel(s) already have a keyframe at that clip-local time.
    /// [`Self::interpolation`] is not stored on the view (views carry
    /// no easing); it applies when the views are converted with
    /// [`Self::to_models`].
    pub fn add_keyframe_at_playhead(
        &mut self,
        clip: &model::Clip,
        playhead_sec: f64,
    ) -> Option<KeyframeView> {
        let added = add_keyframe_at_playhead(
            &mut self.keyframes,
            clip,
            playhead_sec,
            self.chosen_property,
        );
        if let Some(view) = &added {
            self.selected = self.keyframes.iter().position(|existing| existing == view);
        }
        added
    }

    /// Replace the selected keyframe's value (via
    /// [`set_keyframe_value`]). Returns `false` — value unchanged —
    /// when nothing valid is selected or `value` is non-finite.
    pub fn update_selected_value(&mut self, value: f64) -> bool {
        match self.selected {
            Some(idx) => set_keyframe_value(&mut self.keyframes, idx, value),
            None => false,
        }
    }

    /// Delete the keyframe at `index` and return it (`None` when out of
    /// bounds, list unchanged). The selection moves to the keyframe
    /// that took `index`, or to the new last keyframe, or `None` when
    /// the list is empty; deleting an unselected row keeps a selection
    /// that was before it and shifts one that was after it.
    pub fn delete_at(&mut self, index: usize) -> Option<KeyframeView> {
        let removed = delete_keyframe(&mut self.keyframes, index)?;
        self.selected = match self.selected {
            Some(sel) if sel > index => {
                if self.keyframes.is_empty() {
                    // Unreachable (sel > index implies a row remains),
                    // kept for symmetry with delete_selected.
                    None
                } else {
                    Some(sel - 1)
                }
            }
            Some(sel) if sel == index => {
                if self.keyframes.is_empty() {
                    None
                } else if index < self.keyframes.len() {
                    Some(index)
                } else {
                    Some(self.keyframes.len() - 1)
                }
            }
            other => other,
        };
        Some(removed)
    }

    /// Delete the selected keyframe and return it (`None` when nothing
    /// valid is selected). Selection moves to the keyframe that took
    /// the deleted keyframe's index, or to the new last keyframe, or
    /// `None` when the list is empty.
    pub fn delete_selected(&mut self) -> Option<KeyframeView> {
        let idx = self.selected.filter(|idx| *idx < self.keyframes.len())?;
        self.delete_at(idx)
    }

    /// Sort the keyframe list (see [`sort_keyframes`]) and drop a stale
    /// selection if it fell out of bounds.
    pub fn sort_keyframes(&mut self) {
        sort_keyframes(&mut self.keyframes);
        if let Some(idx) = self.selected {
            if idx >= self.keyframes.len() {
                self.selected = None;
            }
        }
    }

    /// Convert every view to a [`model::Keyframe`], in list (sorted)
    /// order, minting deterministic ids `"{clip_id}-keyframe-{i}"` and
    /// writing [`Self::interpolation`] as every key's `easing`. This is
    /// a fresh-key conversion: original ids, easings, bezier handles
    /// and extras are not preserved — prefer per-view
    /// [`KeyframeView::apply_to_model`] /
    /// [`KeyframeView::apply_to_model_with_interpolation`] when editing
    /// existing keyframes in place. Pure.
    pub fn to_models(&self, clip_id: &str) -> Vec<model::Keyframe> {
        self.keyframes
            .iter()
            .enumerate()
            .map(|(index, view)| {
                view.to_model_with_id(
                    format!("{clip_id}-keyframe-{index}"),
                    self.interpolation,
                )
            })
            .collect()
    }

    /// Render the panel into `ui`; see [`render_keyframes_panel`].
    pub fn ui(
        &mut self,
        ui: &mut Ui,
        clip: Option<&model::Clip>,
        playhead_sec: f64,
    ) -> Option<f64> {
        render_keyframes_panel(ui, self, clip, playhead_sec)
    }

    /// Render the timeline-clip bridge panel into `ui`; see
    /// [`render_clip_keyframes_panel`].
    pub fn ui_clip_rows(
        &mut self,
        ui: &mut Ui,
        clip_start_sec: f32,
        clip_duration_sec: f32,
        keyframe_secs: &mut Vec<f32>,
        playhead_sec: f32,
    ) -> Option<f32> {
        render_clip_keyframes_panel(
            ui,
            self,
            clip_start_sec,
            clip_duration_sec,
            keyframe_secs,
            playhead_sec,
        )
    }
}

// ---------------------------------------------------------------------------
// Panel rendering
// ---------------------------------------------------------------------------

/// Render the keyframes panel: chosen-property selector, interpolation
/// selector (state only — applies to newly added keyframes), "Add
/// keyframe at playhead" (enabled only while the playhead is inside
/// `clip` and the chosen property's primary channel has no keyframe at
/// that clip-local time), the sorted keyframe list for the selected
/// clip (each row is `"<at>s · <property>"` plus a per-row value
/// `DragValue`; clicking the label selects the row), and — for the
/// selected keyframe — a value field plus "Delete keyframe" (also
/// triggered by a plain Delete/Backspace press, see
/// [`delete_key_pressed`]; gated on text-edit focus only
/// ([`crate::shortcuts_help::focused_widget_is_text_edit`], T2283 —
/// not egui's any-focus `wants_keyboard_input`), so editing a value
/// field still edits text, and the accepted press is *consumed* at
/// the delete site so no later handler in the frame also fires).
/// Row value edits go through a temp copy + `changed()`
/// ([`set_keyframe_value`], finite-only — this file has no
/// per-property value-range constants to clamp to).
///
/// `clip` is the selected clip: its timing gates the add button, its
/// current fields supply new keyframes' values, and its `start_time`
/// converts clicked rows to timeline seek targets. The editable list
/// itself lives in `state` (seed it with
/// [`KeyframesPanelState::from_clip`]); this function never writes to
/// `clip`. With no clip selected, only a note is shown.
///
/// Returns `Some(timeline_sec)` when a keyframe row was clicked this
/// frame: the seek target the caller should apply to the playhead.
pub fn render_keyframes_panel(
    ui: &mut Ui,
    state: &mut KeyframesPanelState,
    clip: Option<&model::Clip>,
    playhead_sec: f64,
) -> Option<f64> {
    let mut seek_target: Option<f64> = None;

    ui.heading("Keyframes");
    ui.separator();

    let Some(clip) = clip else {
        ui.label("No clip selected");
        return None;
    };

    // Panel-level Delete key (T1072; gate + consumption fixed
    // T2283, audit P1 #4): snapshot a plain Delete/Backspace press
    // ([`delete_key_pressed`]) gated on *text-edit* focus only
    // (`crate::shortcuts_help::focused_widget_is_text_edit`, the
    // T2272 probe) — egui 0.29's `wants_keyboard_input()` is
    // `focused().is_some()` for ANY widget, so the old gate left
    // this key dead whenever a button/slider/canvas retained focus
    // after a click. A panel has no single hovered/focused widget
    // response to gate on like the timeline canvas, so this
    // function's own execution (the caller only renders it while
    // its panel/window is shown) is the scope; the snapshot is
    // taken here and applied in the selected-keyframe editor below
    // (combined with the "Delete keyframe" button into one
    // `delete_selected` call, so key + click in one frame still
    // delete at most one keyframe); while a value `DragValue` or
    // other text edit has focus the gate blocks it and
    // Delete/Backspace keep editing the value text.
    //
    // The snapshot only *peeks* (`key_pressed`): consumption is
    // deferred to the delete site below, so the press is removed
    // from this frame's input (`consume_key`) only when a keyframe
    // is actually targeted and deleted — with no valid selection
    // (or a text edit focused) the event stays in the input for
    // handlers later in the frame. In `app` the keyframes window
    // renders before the timeline panel, so consuming at the
    // delete site makes this panel win the press and the timeline's
    // later `key_pressed(Delete)` peek sees nothing (the timeline's
    // own canvas-only delete scope, T2275, additionally keeps its
    // Delete from answering while the pointer is in this panel and
    // the canvas itself is neither hovered nor focused).
    // `consume_key`
    // matches modifiers *logically* in egui 0.29 (extra Shift/Alt
    // ignored), so it is called only after the strict
    // `delete_key_pressed` classifier (no modifiers at all) has
    // accepted the press — a Shift+Delete (the timeline's
    // ripple-delete) therefore never reaches it and is left intact.
    let delete_key_candidate_this_frame =
        !crate::shortcuts_help::focused_widget_is_text_edit(ui.ctx())
            && ui.input(|input| {
                (input.key_pressed(egui::Key::Delete)
                    && delete_key_pressed(egui::Key::Delete, input.modifiers))
                    || (input.key_pressed(egui::Key::Backspace)
                        && delete_key_pressed(egui::Key::Backspace, input.modifiers))
            });

    // Chosen property for the next add.
    ui.horizontal(|ui| {
        ui.label("Property:");
        for property in KeyframeProperty::ALL {
            ui.selectable_value(&mut state.chosen_property, property, property.label());
        }
    });

    // Interpolation for newly added keyframes (state only). Routed
    // through a temp + the setter so picking Linear also resets
    // `chosen_curve` (and Hold picks the Hold curve).
    {
        let mut interpolation = state.interpolation;
        ui.horizontal(|ui| {
            ui.label("Interpolation:");
            for choice in Interpolation::ALL {
                ui.selectable_value(&mut interpolation, choice, choice.label());
            }
        });
        if interpolation != state.interpolation {
            state.set_interpolation(interpolation);
        }
    }

    // Easing curve for evaluating keyframes (state only, T775).
    // Picking a curve syncs the interpolation above (lossy: only
    // Hold maps to Hold, everything else to Linear).
    {
        let mut curve = state.chosen_curve;
        ui.horizontal(|ui| {
            ui.label("Easing:");
            for choice in EasingCurve::ALL {
                ui.selectable_value(&mut curve, choice, choice.label());
            }
        });
        if curve != state.chosen_curve {
            state.set_chosen_curve(curve);
        }
    }

    // Add-at-playhead button, gated like the web panel: playhead inside
    // the clip and no keyframe yet for the primary channel there.
    let can_add = clip_local_time(clip, playhead_sec).is_some_and(|local| {
        !has_keyframe_at(
            &state.keyframes,
            state.chosen_property.wire_str(),
            local,
        )
    });
    if ui
        .add_enabled(can_add, Button::new("Add keyframe at playhead"))
        .clicked()
    {
        state.add_keyframe_at_playhead(clip, playhead_sec);
    }

    // Keyframe list for the selected clip: click selects the row and
    // yields its timeline seek target.
    egui::ScrollArea::vertical()
        .max_height(180.0)
        .show(ui, |ui| {
            if state.keyframes.is_empty() {
                ui.label("No keyframes");
            }
            for idx in 0..state.keyframes.len() {
                // Row label without the value (`KeyframeView::label`
                // minus its trailing value): the value is shown by
                // the per-row DragValue instead of being duplicated.
                let (row_label, is_selected, current_value) = {
                    let view = &state.keyframes[idx];
                    (
                        format!("{:.2}s · {}", view.at_sec, view.property),
                        state.selected == Some(idx),
                        view.value,
                    )
                };
                ui.horizontal(|ui| {
                    if ui.selectable_label(is_selected, row_label).clicked() {
                        seek_target = state.click_keyframe(idx, clip.start_time);
                    }
                    // Per-row value edit (temp + changed, the
                    // inspector pattern): DragValue edits a copy;
                    // only a changed temp is written back, via
                    // `set_keyframe_value` — a non-finite temp is
                    // rejected there and the stored value stands.
                    // No per-property range consts exist in this
                    // file, so no DragValue range clamp is set.
                    let mut temp_value = current_value;
                    if ui.add(DragValue::new(&mut temp_value).speed(0.1)).changed() {
                        set_keyframe_value(&mut state.keyframes, idx, temp_value);
                    }
                });
            }
        });

    // Selected-keyframe value editor + delete.
    match state.selected.filter(|idx| *idx < state.keyframes.len()) {
        Some(idx) => {
            ui.horizontal(|ui| {
                ui.label("Value:");
                // Same temp + changed + setter path as the per-row
                // editors above (previously a direct `&mut` binding
                // into the stored value, bypassing the finite check).
                let mut temp_value = state.keyframes[idx].value;
                if ui.add(DragValue::new(&mut temp_value).speed(0.1)).changed() {
                    set_keyframe_value(&mut state.keyframes, idx, temp_value);
                }
            });
            // Button click or the snapshotted plain Delete/Backspace
            // candidate above — one call either way (see the
            // snapshot). The keyboard path consumes the press here,
            // at the only point a keyframe is known targeted (a
            // valid selection, this arm): `consume_key` removes it
            // from this frame's input so a handler later in the
            // frame (the timeline's Delete peek) cannot also fire
            // on the same press (audit P1 #4 double-fire), and it
            // returns false if an earlier handler already consumed
            // it — then the keyframe survives. A button click
            // deletes regardless: it is a mouse press, not the
            // consumed key event (the consume still runs on a click
            // frame so a same-frame plain Delete cannot additionally
            // fire a later handler).
            let button_clicked = ui.button("Delete keyframe").clicked();
            let key_consumed = delete_key_candidate_this_frame
                && ui.input_mut(|input| {
                    // Both keys attempted (no short-circuit) so a
                    // same-frame Delete+Backspace batch is fully
                    // consumed; at most one keyframe deletes below.
                    // Gated by the strict `delete_key_pressed`
                    // snapshot, so `consume_key`'s logical modifier
                    // matching (extra Shift/Alt ignored) can never
                    // swallow a Shift+Delete on its own.
                    let delete_consumed =
                        input.consume_key(egui::Modifiers::NONE, egui::Key::Delete);
                    let backspace_consumed =
                        input.consume_key(egui::Modifiers::NONE, egui::Key::Backspace);
                    delete_consumed || backspace_consumed
                });
            if button_clicked || key_consumed {
                state.delete_selected();
            }
        }
        None => {
            state.selected = None;
            ui.label("Select a keyframe");
        }
    }

    seek_target
}

/// Render the timeline-clip bridge panel (T720): the sorted
/// `keyframe_secs` rows for one clip (timeline timecode + clip-local
/// seconds per row; clicking a row selects it), a per-row Delete
/// button, and "Add keyframe at playhead" (enabled only while the
/// playhead is inside the clip and no stored time is within
/// [`KEYFRAME_SECS_EPS`] of the playhead's clip-local time).
///
/// The rows are re-derived from `keyframe_secs` on every call
/// ([`KeyframesPanelState::set_from_clip`]), so edits made elsewhere
/// (undo/split/trim) show up immediately and the selected-row index
/// is clamped/cleared against the fresh list. Add/delete mutate the
/// **caller's** `keyframe_secs` vec (the integrator-owned
/// `TimelineClip::keyframe_secs`) via [`KeyframesPanelState::add_clip_keyframe_at`] /
/// [`KeyframesPanelState::delete_clip_row_at`]; this fn never touches
/// the model-keyframe list in `state`. Passing the clip timing as
/// plain `f32`s (rather than a `&TimelineClip`) lets the caller split
/// the borrow: copy `start_sec`/`duration_sec` out, then pass
/// `&mut clip.keyframe_secs`.
///
/// Returns `Some(timeline_sec)` when a row was clicked this frame:
/// the seek target the caller should apply to the playhead (cast to
/// `f64` for the transport). The existing model-based
/// [`render_keyframes_panel`] is unchanged; there was no app caller
/// for either panel yet (checked in `app.rs`), so both signatures
/// coexist.
pub fn render_clip_keyframes_panel(
    ui: &mut Ui,
    state: &mut KeyframesPanelState,
    clip_start_sec: f32,
    clip_duration_sec: f32,
    keyframe_secs: &mut Vec<f32>,
    playhead_sec: f32,
) -> Option<f32> {
    let mut seek_target: Option<f32> = None;

    ui.heading("Clip Keyframes");
    ui.separator();

    // Re-derive rows from the integrator-owned vec every frame; this
    // also stores the sanitized clip timing and clamps/clears the
    // selected-row index against the fresh list.
    state.set_from_clip(clip_start_sec, clip_duration_sec, keyframe_secs);
    let duration = state.clip_duration_sec;
    let local_playhead = if playhead_sec.is_finite() {
        Some(playhead_sec - state.clip_start_sec)
    } else {
        None
    };

    // Add-at-playhead, gated like the model panel: playhead inside
    // the clip and no stored time within the dedupe eps of it.
    let can_add = local_playhead.is_some_and(|local| {
        local >= 0.0
            && local <= duration
            && !keyframe_secs
                .iter()
                .any(|&sec| sec.is_finite() && (sec - local).abs() <= KEYFRAME_SECS_EPS)
    });
    if ui
        .add_enabled(can_add, Button::new("Add keyframe at playhead"))
        .clicked()
    {
        if let Some(local) = local_playhead {
            state.add_clip_keyframe_at(keyframe_secs, local);
        }
    }

    // Row list: click selects + seeks; Delete removes that row's
    // stored entry from the caller's vec.
    egui::ScrollArea::vertical()
        .max_height(180.0)
        .show(ui, |ui| {
            if state.clip_rows.is_empty() {
                ui.label("No keyframes");
            }
            // Snapshot: add/delete below re-derive state.clip_rows.
            let rows = state.clip_rows.clone();
            for (pos, row) in rows.iter().enumerate() {
                let mut deleted = false;
                ui.horizontal(|ui| {
                    if ui
                        .selectable_label(state.selected_row_index == Some(pos), row.label())
                        .clicked()
                    {
                        seek_target = state.click_clip_row(pos);
                    }
                    if ui.button("Delete").clicked() {
                        state.delete_clip_row_at(keyframe_secs, pos);
                        deleted = true;
                    }
                });
                if deleted {
                    // Remaining snapshot rows are stale this frame.
                    break;
                }
            }
        });

    seek_target
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap as Map;

    fn model_keyframe(
        id: &str,
        time: f64,
        property: &str,
        value: Value,
        easing: &str,
    ) -> model::Keyframe {
        let mut extra: Map<String, Value> = Map::new();
        extra.insert(
            "futureKey".to_string(),
            Value::String("keep me".to_string()),
        );
        model::Keyframe {
            id: id.to_string(),
            time,
            property: property.to_string(),
            value,
            easing: easing.to_string(),
            bezier_handles: Some(serde_json::json!({
                "in": {"x": 0.25, "y": 0.5},
                "out": {"x": 0.75, "y": 0.5}
            })),
            roving: Some(true),
            interpolation_in: Some("auto-bezier".to_string()),
            interpolation_out: Some("continuous-bezier".to_string()),
            spatial_mode: Some("bezier".to_string()),
            spatial_in: Some(model::Point { extra: std::collections::BTreeMap::new(), x: -1.0, y: 2.0 }),
            spatial_out: Some(model::Point { extra: std::collections::BTreeMap::new(), x: 3.0, y: -4.0 }),
            extra,
        }
    }

    /// Fully constructed model clip (no `Default` on `model::Clip` /
    /// `model::Transform`, so every field is spelled out). Starts at
    /// timeline 10s, runs 4s: playhead 12.0 is clip-local 2.0.
    fn sample_clip() -> model::Clip {
        model::Clip {
            id: "clip-1".to_string(),
            media_id: "media-1".to_string(),
            track_id: "track-1".to_string(),
            start_time: 10.0,
            duration: 4.0,
            in_point: 0.0,
            out_point: 4.0,
            effects: Vec::new(),
            audio_effects: Vec::new(),
            transform: model::Transform {
                position: model::Point { extra: std::collections::BTreeMap::new(), x: 12.5, y: -7.25 },
                scale: model::Point { extra: std::collections::BTreeMap::new(), x: 1.5, y: 2.0 },
                rotation: -30.0,
                anchor: model::Point { extra: std::collections::BTreeMap::new(), x: 0.5, y: 0.5 },
                opacity: 0.8,
                border_radius: None,
                fit_mode: None,
                rotate_3d: None,
                perspective: None,
                transform_style: None,
                crop: None,
                extra: Map::default(),
            },
            blend_mode: None,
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
            extra: Map::default(),
        }
    }

    fn view(at_sec: f64, property: &str, value: f64) -> KeyframeView {
        KeyframeView::new(at_sec, property, value)
    }

    fn view_with_id(at_sec: f64, property: &str, value: f64, id: &str) -> KeyframeView {
        let mut view = view(at_sec, property, value);
        view.id = Some(id.to_string());
        view
    }

    // -- conversion: model -> view ----------------------------------------

    #[test]
    fn from_model_reads_time_property_and_numeric_value() {
        let model = model_keyframe("k1", 1.5, "position.x", serde_json::json!(42.5), "linear");
        let converted = KeyframeView::from_model(&model);
        assert_eq!(converted, view_with_id(1.5, "position.x", 42.5, "k1"));
        // Trait forms agree.
        assert_eq!(KeyframeView::from(&model), converted);
        assert_eq!(KeyframeView::from(model.clone()), converted);
    }

    #[test]
    fn from_model_maps_non_numeric_values_to_zero() {
        for value in [
            serde_json::json!("#ff0000"),
            serde_json::json!(true),
            serde_json::json!(null),
            serde_json::json!({"x": 1.0, "y": 2.0}),
            serde_json::json!([1.0, 2.0]),
        ] {
            let model = model_keyframe("k", 0.5, "opacity", value.clone(), "linear");
            assert_eq!(
                KeyframeView::from_model(&model).value,
                0.0,
                "non-numeric value {value} reads as 0.0"
            );
            assert_eq!(numeric_value(&value), 0.0);
        }
        // Integer JSON numbers are numeric too.
        assert_eq!(numeric_value(&serde_json::json!(3)), 3.0);
        assert_eq!(numeric_value(&serde_json::json!(-2.25)), -2.25);
    }

    // -- conversion: view -> model, apply_to_model -------------------------

    #[test]
    fn apply_to_model_roundtrip_preserves_unmapped_fields() {
        let original =
            model_keyframe("k1", 1.5, "opacity", serde_json::json!(0.25), "ease-in-out");
        let view = KeyframeView::from_model(&original);
        // Unedited numeric view restores the original exactly: id,
        // easing, bezier handles, roving, interpolation/spatial modes
        // and extra are all preserved by apply_to_model.
        assert_eq!(view.apply_to_model(&original), original);
    }

    #[test]
    fn apply_to_model_overwrites_only_time_property_value() {
        let original =
            model_keyframe("k1", 1.5, "opacity", serde_json::json!(0.25), "ease-in-out");
        let edited = view(3.0, "volume", 0.75);
        let applied = edited.apply_to_model(&original);
        assert_eq!(applied.time, 3.0);
        assert_eq!(applied.property, "volume");
        assert_eq!(applied.value, serde_json::json!(0.75));
        // Untouched model fields survive the edit.
        assert_eq!(applied.id, original.id);
        assert_eq!(applied.easing, "ease-in-out", "plain apply keeps easing");
        assert_eq!(applied.bezier_handles, original.bezier_handles);
        assert_eq!(applied.roving, original.roving);
        assert_eq!(applied.interpolation_in, original.interpolation_in);
        assert_eq!(applied.interpolation_out, original.interpolation_out);
        assert_eq!(applied.spatial_mode, original.spatial_mode);
        assert_eq!(applied.spatial_in, original.spatial_in);
        assert_eq!(applied.spatial_out, original.spatial_out);
        assert_eq!(applied.extra, original.extra);
    }

    #[test]
    fn apply_to_model_with_interpolation_sets_only_easing() {
        let original =
            model_keyframe("k1", 1.5, "opacity", serde_json::json!(0.25), "ease-in-out");
        let applied = view(1.5, "opacity", 0.25)
            .apply_to_model_with_interpolation(&original, Interpolation::Hold);
        assert_eq!(applied.easing, "hold");
        assert_eq!(applied.id, original.id);
        assert_eq!(applied.bezier_handles, original.bezier_handles);
        assert_eq!(applied.extra, original.extra);
    }

    #[test]
    fn to_model_with_id_maps_all_fields() {
        let view = view(2.0, "scale.x", 1.5);
        let model = view.to_model_with_id("kf-9", Interpolation::Hold);
        assert_eq!(model.id, "kf-9");
        assert_eq!(model.time, 2.0);
        assert_eq!(model.property, "scale.x");
        assert_eq!(model.value, serde_json::json!(1.5));
        assert_eq!(model.easing, "hold");
        assert_eq!(model.bezier_handles, None);
        assert_eq!(model.roving, None);
        assert_eq!(model.interpolation_in, None);
        assert_eq!(model.interpolation_out, None);
        assert_eq!(model.spatial_mode, None);
        assert_eq!(model.spatial_in, None);
        assert_eq!(model.spatial_out, None);
        assert!(model.extra.is_empty());

        // Serialised with the model key spellings.
        let json = serde_json::to_string(&model).unwrap();
        assert!(json.contains("\"id\":\"kf-9\""), "{json}");
        assert!(json.contains("\"time\":2.0"), "{json}");
        assert!(json.contains("\"property\":\"scale.x\""), "{json}");
        assert!(json.contains("\"easing\":\"hold\""), "{json}");
        assert!(!json.contains("bezierHandles"), "{json}");

        // View -> model -> view round trip (fresh-key semantics, plus
        // the identity the model key now carries back into the view).
        assert_eq!(
            KeyframeView::from_model(&model),
            view_with_id(2.0, "scale.x", 1.5, "kf-9")
        );
    }

    #[test]
    fn to_model_placeholder_uses_empty_id_and_linear() {
        let view = view(0.5, "opacity", 0.5);
        let model = view.to_model();
        assert_eq!(model.id, "");
        assert_eq!(model.easing, "linear");
        assert_eq!(model::Keyframe::from(&view), model);
        assert_eq!(model::Keyframe::from(view.clone()), model);
    }

    // -- interpolation ------------------------------------------------------

    #[test]
    fn interpolation_wire_strings_and_labels() {
        assert_eq!(Interpolation::ALL.len(), 2);
        assert_eq!(Interpolation::Linear.as_str(), "linear");
        assert_eq!(Interpolation::Hold.as_str(), "hold");
        assert_eq!(Interpolation::Linear.wire_str(), "linear");
        assert_eq!(Interpolation::Hold.to_string(), "hold");
        assert_eq!(Interpolation::Linear.label(), "Linear");
        assert_eq!(Interpolation::Hold.label(), "Hold");
        assert_eq!(Interpolation::default(), Interpolation::Linear);
        assert_eq!(Interpolation::from_wire_str("linear"), Some(Interpolation::Linear));
        assert_eq!(Interpolation::from_wire_str("hold"), Some(Interpolation::Hold));
        assert_eq!(Interpolation::from_easing_str("hold"), Some(Interpolation::Hold));
        assert_eq!(
            serde_json::to_string(&Interpolation::Hold).unwrap(),
            "\"hold\""
        );
        assert_eq!(
            serde_json::from_str::<Interpolation>("\"linear\"").unwrap(),
            Interpolation::Linear
        );
    }

    #[test]
    fn interpolation_from_model_reads_only_easing_honestly() {
        let linear = model_keyframe("a", 0.0, "opacity", serde_json::json!(0.5), "linear");
        assert_eq!(Interpolation::from_model(&linear), Some(Interpolation::Linear));
        let hold = model_keyframe("b", 0.0, "opacity", serde_json::json!(0.5), "hold");
        assert_eq!(Interpolation::from_model(&hold), Some(Interpolation::Hold));

        // Other EASING_TYPES members are not coerced to Linear, even
        // though this keyframe also carries interpolation_in/out and a
        // spatial_mode (those are handle/path modes, not easings).
        for easing in ["ease", "ease-in", "ease-out", "ease-in-out", "bezier", "smoothstep", ""] {
            let other = model_keyframe("c", 0.0, "opacity", serde_json::json!(0.5), easing);
            assert_eq!(
                Interpolation::from_model(&other),
                None,
                "easing {easing:?} must not coerce"
            );
            assert_eq!(Interpolation::from_wire_str(easing), None);
        }
        assert_eq!(Interpolation::from_wire_str("Linear"), None);
        assert_eq!(Interpolation::from_wire_str(" linear"), None);
    }

    // -- property choices -----------------------------------------------------

    #[test]
    fn property_wire_strings_labels_and_defaults() {
        assert_eq!(KeyframeProperty::ALL.len(), 5);
        assert_eq!(KeyframeProperty::PositionX.wire_str(), "position.x");
        assert_eq!(KeyframeProperty::PositionY.wire_str(), "position.y");
        assert_eq!(KeyframeProperty::Scale.wire_str(), "scale.x");
        assert_eq!(KeyframeProperty::Opacity.wire_str(), "opacity");
        assert_eq!(KeyframeProperty::Volume.wire_str(), "volume");
        assert_eq!(KeyframeProperty::Scale.property_str(), "scale.x");

        let labels: Vec<&str> = KeyframeProperty::ALL.iter().map(|p| p.label()).collect();
        assert_eq!(labels, ["Position X", "Position Y", "Scale", "Opacity", "Volume"]);
        assert_eq!(KeyframeProperty::default(), KeyframeProperty::PositionX);

        // Web ANIMATABLE_PROPERTIES defaults.
        assert_eq!(KeyframeProperty::PositionX.default_value(), 0.0);
        assert_eq!(KeyframeProperty::PositionY.default_value(), 0.0);
        assert_eq!(KeyframeProperty::Scale.default_value(), 1.0);
        assert_eq!(KeyframeProperty::Opacity.default_value(), 1.0);
        assert_eq!(KeyframeProperty::Volume.default_value(), 1.0);

        // Serde uses the primary wire strings.
        assert_eq!(
            serde_json::to_string(&KeyframeProperty::Scale).unwrap(),
            "\"scale.x\""
        );
        assert_eq!(
            serde_json::to_string(&KeyframeProperty::PositionY).unwrap(),
            "\"position.y\""
        );
    }

    #[test]
    fn property_wire_strs_scale_is_the_axis_pair() {
        assert_eq!(
            KeyframeProperty::PositionX.wire_strs(),
            &["position.x"] as &[&str]
        );
        assert_eq!(
            KeyframeProperty::PositionY.wire_strs(),
            &["position.y"] as &[&str]
        );
        // The honest scale mapping: the engine reads scale.x/scale.y
        // separately and has no bare "scale" channel.
        assert_eq!(
            KeyframeProperty::Scale.wire_strs(),
            &["scale.x", "scale.y"] as &[&str]
        );
        assert_eq!(
            KeyframeProperty::Opacity.wire_strs(),
            &["opacity"] as &[&str]
        );
        assert_eq!(
            KeyframeProperty::Volume.wire_strs(),
            &["volume"] as &[&str]
        );
    }

    #[test]
    fn property_from_wire_str_parses_channels_back() {
        assert_eq!(KeyframeProperty::from_wire_str("position.x"), Some(KeyframeProperty::PositionX));
        assert_eq!(KeyframeProperty::from_wire_str("position.y"), Some(KeyframeProperty::PositionY));
        assert_eq!(KeyframeProperty::from_wire_str("scale.x"), Some(KeyframeProperty::Scale));
        assert_eq!(KeyframeProperty::from_wire_str("scale.y"), Some(KeyframeProperty::Scale));
        assert_eq!(KeyframeProperty::from_wire_str("opacity"), Some(KeyframeProperty::Opacity));
        assert_eq!(KeyframeProperty::from_wire_str("volume"), Some(KeyframeProperty::Volume));
        // No bare "scale" channel in the engine; rotation and effect
        // channels are outside this panel's five choices.
        assert_eq!(KeyframeProperty::from_wire_str("scale"), None);
        assert_eq!(KeyframeProperty::from_wire_str("rotation"), None);
        assert_eq!(KeyframeProperty::from_wire_str("effect.brightness"), None);
        assert_eq!(KeyframeProperty::from_wire_str("Position.x"), None);
        assert_eq!(KeyframeProperty::from_wire_str(""), None);

        // Views classify by their raw property string.
        assert_eq!(view(0.0, "scale.y", 2.0).property_kind(), Some(KeyframeProperty::Scale));
        assert_eq!(view(0.0, "rotation", 45.0).property_kind(), None);
    }

    #[test]
    fn property_current_values_read_clip_fields() {
        let clip = sample_clip();
        assert_eq!(KeyframeProperty::PositionX.current_value(&clip), 12.5);
        assert_eq!(KeyframeProperty::PositionY.current_value(&clip), -7.25);
        assert_eq!(KeyframeProperty::Scale.current_value(&clip), 1.5);
        assert_eq!(KeyframeProperty::Opacity.current_value(&clip), 0.8);
        assert_eq!(KeyframeProperty::Volume.current_value(&clip), 0.6);

        // Scale reads both axes separately (non-uniform preserved).
        assert_eq!(
            KeyframeProperty::Scale.values_for_clip(&clip),
            vec![("scale.x", 1.5), ("scale.y", 2.0)]
        );
        assert_eq!(
            KeyframeProperty::PositionX.values_for_clip(&clip),
            vec![("position.x", 12.5)]
        );
    }

    #[test]
    fn property_current_values_fall_back_on_non_finite_fields() {
        let mut clip = sample_clip();
        clip.transform.position.x = f64::NAN;
        clip.transform.scale.y = f64::INFINITY;
        clip.transform.opacity = f64::NEG_INFINITY;
        clip.volume = f64::NAN;
        assert_eq!(KeyframeProperty::PositionX.current_value(&clip), 0.0);
        assert_eq!(
            KeyframeProperty::Scale.values_for_clip(&clip),
            vec![("scale.x", 1.5), ("scale.y", 1.0)]
        );
        assert_eq!(KeyframeProperty::Opacity.current_value(&clip), 1.0);
        assert_eq!(KeyframeProperty::Volume.current_value(&clip), 1.0);
    }

    // -- time conversion -------------------------------------------------------

    #[test]
    fn clip_local_time_gates_to_clip_span() {
        let clip = sample_clip(); // start 10, duration 4
        assert_eq!(clip_local_time(&clip, 12.0), Some(2.0));
        assert_eq!(clip_local_time(&clip, 10.0), Some(0.0), "start endpoint included");
        assert_eq!(clip_local_time(&clip, 14.0), Some(4.0), "end endpoint included");
        assert_eq!(clip_local_time(&clip, 9.99), None, "before the clip");
        assert_eq!(clip_local_time(&clip, 14.01), None, "after the clip");
        assert_eq!(clip_local_time(&clip, f64::NAN), None);
        assert_eq!(clip_local_time(&clip, f64::INFINITY), None);

        // Degenerate duration: only the exact start instant qualifies.
        let mut still = sample_clip();
        still.duration = 0.0;
        assert_eq!(clip_local_time(&still, 10.0), Some(0.0));
        assert_eq!(clip_local_time(&still, 10.5), None);
    }

    #[test]
    fn timeline_sec_at_and_seek_targets_round_trip() {
        assert_eq!(timeline_sec_at(10.0, 2.5), 12.5);
        assert_eq!(timeline_sec_at(f64::NAN, 2.5), 2.5);
        assert_eq!(timeline_sec_at(10.0, -1.0), 10.0);
        let key = view(1.5, "opacity", 0.5);
        assert_eq!(key.seek_target(10.0), 11.5);
        assert_eq!(key.label(), "1.50s · opacity · 0.50");
    }

    // -- make / add at playhead --------------------------------------------------

    #[test]
    fn make_views_at_playhead_uses_clip_local_time_and_current_values() {
        let clip = sample_clip();
        let views = make_keyframe_views_at_playhead(&clip, 11.5, KeyframeProperty::PositionX);
        assert_eq!(views, vec![view(1.5, "position.x", 12.5)]);

        let views = make_keyframe_views_at_playhead(&clip, 11.5, KeyframeProperty::Volume);
        assert_eq!(views, vec![view(1.5, "volume", 0.6)]);

        // Scale writes the axis pair at the same local time.
        let views = make_keyframe_views_at_playhead(&clip, 11.5, KeyframeProperty::Scale);
        assert_eq!(
            views,
            vec![view(1.5, "scale.x", 1.5), view(1.5, "scale.y", 2.0)]
        );
    }

    #[test]
    fn make_views_at_playhead_outside_clip_is_empty() {
        let clip = sample_clip();
        assert!(make_keyframe_views_at_playhead(&clip, 5.0, KeyframeProperty::Opacity).is_empty());
        assert!(make_keyframe_views_at_playhead(&clip, 20.0, KeyframeProperty::Scale).is_empty());
        assert!(make_keyframe_views_at_playhead(&clip, f64::NAN, KeyframeProperty::Opacity).is_empty());
    }

    #[test]
    fn has_keyframe_at_matches_property_and_exact_time() {
        let views = vec![view(1.5, "opacity", 0.5), view(1.5, "volume", 0.6)];
        assert!(has_keyframe_at(&views, "opacity", 1.5));
        assert!(has_keyframe_at(&views, "volume", 1.5));
        assert!(!has_keyframe_at(&views, "opacity", 1.6));
        assert!(!has_keyframe_at(&views, "position.x", 1.5));
        assert!(!has_keyframe_at(&[], "opacity", 0.0));
    }

    #[test]
    fn sort_keyframes_orders_by_time_then_property() {
        let mut views = vec![
            view(3.0, "opacity", 0.5),
            view(1.0, "volume", 0.6),
            view(1.0, "opacity", 0.5),
            view(2.0, "position.x", 0.0),
        ];
        sort_keyframes(&mut views);
        assert_eq!(
            views,
            vec![
                view(1.0, "opacity", 0.5),
                view(1.0, "volume", 0.6),
                view(2.0, "position.x", 0.0),
                view(3.0, "opacity", 0.5),
            ]
        );
    }

    #[test]
    fn views_from_model_preserves_order_views_from_clip_sorts() {
        let mut clip = sample_clip();
        clip.keyframes = vec![
            model_keyframe("late", 3.0, "opacity", serde_json::json!(0.5), "linear"),
            model_keyframe("early", 1.0, "volume", serde_json::json!(0.6), "hold"),
        ];
        let from_model = views_from_model(&clip.keyframes);
        assert_eq!(from_model[0].at_sec, 3.0, "slice order preserved");
        let from_clip = views_from_clip(&clip);
        assert_eq!(
            from_clip[0],
            view_with_id(1.0, "volume", 0.6, "early"),
            "clip views sorted"
        );
        assert_eq!(from_clip[1], view_with_id(3.0, "opacity", 0.5, "late"));
    }

    // -- panel state ------------------------------------------------------------

    #[test]
    fn state_from_clip_converts_and_sorts_with_defaults() {
        let mut clip = sample_clip();
        clip.keyframes = vec![
            model_keyframe("late", 3.0, "opacity", serde_json::json!(0.5), "linear"),
            model_keyframe("early", 1.0, "position.x", serde_json::json!(10.0), "linear"),
            model_keyframe("rot", 2.0, "rotation", serde_json::json!(45.0), "linear"),
        ];
        let state = KeyframesPanelState::from_clip(&clip);
        assert_eq!(state.len(), 3);
        assert_eq!(
            state.keyframes[0],
            view_with_id(1.0, "position.x", 10.0, "early")
        );
        // Channels outside the five choices still list by raw string.
        assert_eq!(state.keyframes[1], view_with_id(2.0, "rotation", 45.0, "rot"));
        assert_eq!(state.keyframes[2], view_with_id(3.0, "opacity", 0.5, "late"));
        assert_eq!(state.selected, None);
        assert_eq!(state.chosen_property, KeyframeProperty::PositionX);
        assert_eq!(state.interpolation, Interpolation::Linear);
        assert!(!state.is_empty());
        assert!(KeyframesPanelState::default().is_empty());
    }

    #[test]
    fn state_add_at_playhead_inserts_sorted_and_selects() {
        let clip = sample_clip();
        let mut state = KeyframesPanelState {
            keyframes: vec![view(3.0, "opacity", 0.5)],
            chosen_property: KeyframeProperty::Opacity,
            ..KeyframesPanelState::default()
        };
        // Playhead 11.5 on a clip starting at 10 is clip-local 1.5.
        let added = state
            .add_keyframe_at_playhead(&clip, 11.5)
            .expect("opacity keyframe added at playhead");
        assert_eq!(added, view(1.5, "opacity", 0.8));
        assert_eq!(state.len(), 2);
        assert_eq!(state.keyframes[0], added, "inserted in time order");
        assert_eq!(state.selected, Some(0));
        assert_eq!(state.selected_keyframe(), Some(&added));
    }

    #[test]
    fn state_add_at_playhead_scale_inserts_both_axes() {
        let clip = sample_clip();
        let mut state = KeyframesPanelState {
            chosen_property: KeyframeProperty::Scale,
            ..KeyframesPanelState::default()
        };
        let added = state
            .add_keyframe_at_playhead(&clip, 12.0)
            .expect("scale keyframe added at playhead");
        assert_eq!(added, view(2.0, "scale.x", 1.5), "first added is scale.x");
        assert_eq!(
            state.keyframes,
            vec![view(2.0, "scale.x", 1.5), view(2.0, "scale.y", 2.0)]
        );
        assert_eq!(state.selected, Some(0));
    }

    #[test]
    fn state_add_at_playhead_rejects_outside_and_duplicates() {
        let clip = sample_clip();
        let mut state = KeyframesPanelState {
            keyframes: vec![view(1.5, "opacity", 0.8), view(1.5, "scale.x", 1.5)],
            chosen_property: KeyframeProperty::Opacity,
            ..KeyframesPanelState::default()
        };
        // Duplicate: same channel at the same clip-local time.
        assert_eq!(state.add_keyframe_at_playhead(&clip, 11.5), None);
        assert_eq!(state.len(), 2, "duplicate add inserts nothing");
        assert_eq!(state.selected, None, "failed add leaves selection alone");

        // Outside the clip (timeline 5.0 is before the clip at 10.0).
        assert_eq!(state.add_keyframe_at_playhead(&clip, 5.0), None);
        assert_eq!(state.len(), 2);

        // Scale with scale.x present but scale.y new: only scale.y is
        // inserted and returned.
        state.chosen_property = KeyframeProperty::Scale;
        let added = state
            .add_keyframe_at_playhead(&clip, 11.5)
            .expect("scale.y keyframe added");
        assert_eq!(added, view(1.5, "scale.y", 2.0));
        assert_eq!(state.len(), 3);
        assert_eq!(state.selected, Some(2), "scale.y sorts after scale.x at 1.5s");

        // Fully duplicated Scale add now inserts nothing.
        assert_eq!(state.add_keyframe_at_playhead(&clip, 11.5), None);
        assert_eq!(state.len(), 3);
    }

    #[test]
    fn state_edit_and_delete_selected_adjust_selection() {
        let mut state = KeyframesPanelState {
            keyframes: vec![
                view(0.0, "opacity", 0.1),
                view(1.0, "opacity", 0.5),
                view(2.0, "opacity", 0.9),
            ],
            selected: Some(1),
            ..KeyframesPanelState::default()
        };
        assert!(state.update_selected_value(0.25));
        assert_eq!(state.keyframes[1].value, 0.25);

        // Delete middle: selection lands on the row that shifted into 1.
        let removed = state.delete_selected().expect("selected keyframe removed");
        assert_eq!(removed, view(1.0, "opacity", 0.25));
        assert_eq!(state.len(), 2);
        assert_eq!(state.selected, Some(1));
        let last = view(2.0, "opacity", 0.9);
        assert_eq!(state.selected_keyframe(), Some(&last));

        // Delete the last row: selection falls back to the new last row.
        let removed = state.delete_selected().expect("selected keyframe removed");
        assert_eq!(removed.at_sec, 2.0);
        assert_eq!(state.selected, Some(0));

        // Delete the only remaining row: selection clears; further
        // deletes/edits are no-ops.
        assert!(state.delete_selected().is_some());
        assert_eq!(state.selected, None);
        assert!(state.delete_selected().is_none());
        assert!(!state.update_selected_value(1.0));
    }

    #[test]
    fn delete_selected_clamps_selection_and_noops_without_valid_selection() {
        // Delete the first row: selection stays at index 0, which now
        // holds the former second row (the row that took its place).
        let mut state = KeyframesPanelState {
            keyframes: vec![
                view(0.0, "opacity", 0.1),
                view(1.0, "opacity", 0.5),
                view(2.0, "opacity", 0.9),
            ],
            selected: Some(0),
            ..KeyframesPanelState::default()
        };
        assert_eq!(
            state.delete_selected(),
            Some(view(0.0, "opacity", 0.1)),
            "first keyframe removed"
        );
        assert_eq!(state.len(), 2);
        assert_eq!(state.selected, Some(0));
        let now_first = view(1.0, "opacity", 0.5);
        assert_eq!(state.selected_keyframe(), Some(&now_first));

        // No selection: no-op, list and selection untouched.
        let mut state = KeyframesPanelState {
            keyframes: vec![view(0.0, "opacity", 0.1), view(1.0, "opacity", 0.5)],
            selected: None,
            ..KeyframesPanelState::default()
        };
        assert_eq!(state.delete_selected(), None);
        assert_eq!(state.len(), 2, "nothing removed without a selection");
        assert_eq!(state.selected, None);

        // Stale (out-of-bounds) selection: no-op, list untouched.
        let mut state = KeyframesPanelState {
            keyframes: vec![view(0.0, "opacity", 0.1), view(1.0, "opacity", 0.5)],
            selected: Some(99),
            ..KeyframesPanelState::default()
        };
        assert_eq!(state.delete_selected(), None);
        assert_eq!(state.len(), 2, "stale selection removes nothing");

        // Empty list: no-op.
        let mut state = KeyframesPanelState {
            keyframes: Vec::new(),
            selected: Some(0),
            ..KeyframesPanelState::default()
        };
        assert_eq!(state.delete_selected(), None);
        assert_eq!(state.len(), 0);
    }

    #[test]
    fn delete_key_pressed_plain_delete_and_backspace_only() {
        use egui::{Key, Modifiers};

        // Plain (unmodified) Delete / Backspace: the delete press.
        assert!(delete_key_pressed(Key::Delete, Modifiers::NONE));
        assert!(delete_key_pressed(Key::Backspace, Modifiers::NONE));

        // Any modifier disqualifies both keys — modified chords
        // belong to other handlers / text editing, never delete.
        let modified = [
            Modifiers {
                ctrl: true,
                ..Modifiers::NONE
            },
            Modifiers {
                alt: true,
                ..Modifiers::NONE
            },
            Modifiers {
                shift: true,
                ..Modifiers::NONE
            },
            Modifiers {
                command: true,
                ..Modifiers::NONE
            },
            Modifiers {
                mac_cmd: true,
                ..Modifiers::NONE
            },
            Modifiers {
                ctrl: true,
                shift: true,
                ..Modifiers::NONE
            },
        ];
        for modifiers in modified {
            assert!(
                !delete_key_pressed(Key::Delete, modifiers),
                "modified Delete must not delete: {modifiers:?}"
            );
            assert!(
                !delete_key_pressed(Key::Backspace, modifiers),
                "modified Backspace must not delete: {modifiers:?}"
            );
        }

        // Every other key is not a delete press, even plain.
        for key in [Key::Escape, Key::Enter, Key::F1, Key::A] {
            assert!(
                !delete_key_pressed(key, Modifiers::NONE),
                "{key:?} must not delete"
            );
        }
    }

    // -- panel Delete key harness (T2283, audit P1 #4) -------------------
    //
    // Headless egui harness (the `shortcuts_help`/transport focus
    // pattern): a synthetic key press lands in the same frame the
    // panel renders, and the frame's input is re-read after the panel
    // to prove whether the press was consumed for handlers later in
    // the frame (the timeline's Delete peek) or left in place.

    fn panel_delete_state(selected: Option<usize>) -> KeyframesPanelState {
        KeyframesPanelState {
            keyframes: vec![view(0.0, "opacity", 0.1), view(1.0, "opacity", 0.5)],
            selected,
            ..KeyframesPanelState::default()
        }
    }

    fn panel_key_press(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    /// Render the model-keyframes panel for one frame carrying a
    /// single synthetic key press; return whether `key` is still
    /// present in the frame input afterwards (i.e. NOT consumed).
    fn run_panel_key_frame(
        ctx: &egui::Context,
        state: &mut KeyframesPanelState,
        clip: &model::Clip,
        key: egui::Key,
        modifiers: egui::Modifiers,
    ) -> bool {
        let mut still_pressed = false;
        let _ = ctx.run(
            egui::RawInput {
                events: vec![panel_key_press(key, modifiers)],
                modifiers,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let _ = render_keyframes_panel(ui, &mut *state, Some(clip), 11.0);
                    still_pressed = ui.ctx().input(|input| input.key_pressed(key));
                });
            },
        );
        still_pressed
    }

    #[test]
    fn panel_plain_delete_and_backspace_delete_selected_and_consume() {
        use egui::{Key, Modifiers};

        for key in [Key::Delete, Key::Backspace] {
            let ctx = egui::Context::default();
            let clip = sample_clip();
            let mut state = panel_delete_state(Some(0));
            let still_pressed =
                run_panel_key_frame(&ctx, &mut state, &clip, key, Modifiers::NONE);
            assert_eq!(
                state.len(),
                1,
                "{key:?}: the selected keyframe must be deleted"
            );
            assert_eq!(
                state.keyframes[0],
                view(1.0, "opacity", 0.5),
                "{key:?}: only the selected keyframe must be removed"
            );
            assert!(
                !still_pressed,
                "{key:?}: the press must be consumed at the delete site \
                 so a handler later in the frame (the timeline) cannot \
                 also fire on it (audit P1 #4 double-fire)"
            );
        }
    }

    #[test]
    fn panel_modified_delete_neither_deletes_nor_consumes() {
        use egui::{Key, Modifiers};

        // `consume_key` matches modifiers logically in egui 0.29
        // (extra Shift/Alt ignored), so the strict classifier gate in
        // front of it must keep Shift+Delete (the timeline's
        // ripple-delete) and Alt+Delete fully intact.
        for modifiers in [
            Modifiers {
                shift: true,
                ..Modifiers::NONE
            },
            Modifiers {
                alt: true,
                ..Modifiers::NONE
            },
        ] {
            let ctx = egui::Context::default();
            let clip = sample_clip();
            let mut state = panel_delete_state(Some(0));
            let still_pressed =
                run_panel_key_frame(&ctx, &mut state, &clip, Key::Delete, modifiers);
            assert_eq!(
                state.len(),
                2,
                "{modifiers:?}: modified Delete must not delete a keyframe"
            );
            assert!(
                still_pressed,
                "{modifiers:?}: modified Delete must stay in the input \
                 for its own handler (e.g. timeline ripple-delete)"
            );
        }
    }

    #[test]
    fn panel_plain_delete_without_selection_is_not_consumed() {
        use egui::{Key, Modifiers};

        let ctx = egui::Context::default();
        let clip = sample_clip();
        let mut state = panel_delete_state(None);
        let still_pressed =
            run_panel_key_frame(&ctx, &mut state, &clip, Key::Delete, Modifiers::NONE);
        assert_eq!(state.len(), 2, "nothing targeted, nothing deleted");
        assert!(
            still_pressed,
            "with no valid selection the press must not be consumed: \
             consumption happens only at an actual delete (T2283)"
        );
    }

    #[test]
    fn panel_plain_delete_fires_with_button_focus_but_not_text_focus() {
        use egui::{Key, Modifiers};

        // Focused button: egui 0.29 `wants_keyboard_input()` is true
        // for ANY focused widget, which used to suppress this key
        // entirely (audit P1 #4 dead-key half). The text-edit-only
        // probe must let the press through.
        //
        // Harness ordering matters (T2294): the stand-in widget must
        // be created BEFORE the panel in the focus frame, mirroring
        // frame 1. egui auto-ids are a per-`Ui` counter seeded from
        // the `Ui` id, so the stand-in re-takes its frame-1 id only
        // at the same counter position; if the panel renders first,
        // its non-focusable heading label takes that id instead and
        // `Context::create_widget` surrenders focus for every
        // non-focusable widget it registers, leaving the gate's
        // probe blind by panel time (focus still read correctly at
        // the top of the frame). The focused id and the probe are
        // therefore both captured in-harness immediately before the
        // panel call and asserted, so an ordering slip fails as a
        // harness precondition, not as a gate defect. (Real app:
        // `TextEditState` is persisted every frame a text edit is
        // created and the probe reads that persisted state, so from
        // the frame after focus is gained the gate is blind to
        // intra-frame ordering; the inspector also renders before
        // the keyframes window in `app::update`.)
        let ctx = egui::Context::default();
        let clip = sample_clip();
        let mut state = panel_delete_state(Some(0));
        let mut button_id = None;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let response = ui.button("Activate");
                button_id = Some(response.id);
                response.request_focus();
            });
        });
        let mut focused_at_panel = None;
        let mut text_focused_at_panel = true;
        let _ = ctx.run(
            egui::RawInput {
                events: vec![panel_key_press(Key::Delete, Modifiers::NONE)],
                modifiers: Modifiers::NONE,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let _ = ui.button("Activate");
                    focused_at_panel = ctx.memory(|m| m.focused());
                    text_focused_at_panel =
                        crate::shortcuts_help::focused_widget_is_text_edit(ctx);
                    let _ = render_keyframes_panel(ui, &mut state, Some(&clip), 11.0);
                });
            },
        );
        assert_eq!(
            focused_at_panel, button_id,
            "harness: button must hold focus in the panel frame"
        );
        assert!(
            !text_focused_at_panel,
            "harness: focused button must not read as text focus at the panel"
        );
        assert_eq!(
            state.len(),
            1,
            "plain Delete must fire while a (non-text) button is focused"
        );

        // Focused text edit: the gate blocks and nothing is consumed.
        let ctx = egui::Context::default();
        let clip = sample_clip();
        let mut state = panel_delete_state(Some(0));
        let mut text = String::from("hi");
        let mut text_id = None;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let response = ui.add(egui::TextEdit::singleline(&mut text));
                text_id = Some(response.id);
                response.request_focus();
            });
        });
        let mut focused_at_panel = None;
        let mut text_focused_at_panel = false;
        let _ = ctx.run(
            egui::RawInput {
                events: vec![panel_key_press(Key::Delete, Modifiers::NONE)],
                modifiers: Modifiers::NONE,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let _ = ui.add(egui::TextEdit::singleline(&mut text));
                    focused_at_panel = ctx.memory(|m| m.focused());
                    text_focused_at_panel =
                        crate::shortcuts_help::focused_widget_is_text_edit(ctx);
                    let _ = render_keyframes_panel(ui, &mut state, Some(&clip), 11.0);
                });
            },
        );
        assert_eq!(
            focused_at_panel, text_id,
            "harness: text edit must hold focus in the panel frame"
        );
        assert!(
            text_focused_at_panel,
            "harness: focused text edit must read as text focus at the panel"
        );
        assert_eq!(
            state.len(),
            2,
            "plain Delete must not delete while a text edit is focused"
        );
    }

    #[test]
    fn state_delete_at_shifts_selection() {
        let mut state = KeyframesPanelState {
            keyframes: vec![
                view(0.0, "opacity", 0.1),
                view(1.0, "opacity", 0.5),
                view(2.0, "opacity", 0.9),
            ],
            selected: Some(2),
            ..KeyframesPanelState::default()
        };
        // Deleting before the selection shifts it down.
        assert_eq!(state.delete_at(0), Some(view(0.0, "opacity", 0.1)));
        assert_eq!(state.selected, Some(1));
        // Out of bounds: nothing removed, selection untouched.
        assert_eq!(state.delete_at(99), None);
        assert_eq!(state.selected, Some(1));
        assert_eq!(state.len(), 2);
    }

    #[test]
    fn state_click_returns_timeline_seek_target() {
        let mut state = KeyframesPanelState {
            keyframes: vec![view(1.5, "opacity", 0.5), view(3.0, "volume", 0.6)],
            ..KeyframesPanelState::default()
        };
        // Clip starts at timeline 10.0: local 1.5 seeks to 11.5.
        assert_eq!(state.click_keyframe(0, 10.0), Some(11.5));
        assert_eq!(state.selected, Some(0));
        assert_eq!(state.seek_target_for_keyframe(1, 10.0), Some(13.0));
        assert_eq!(state.selected, Some(0), "peek does not reselect");
        // Out-of-bounds click yields no seek and clears the selection.
        assert_eq!(state.click_keyframe(99, 10.0), None);
        assert_eq!(state.selected, None);
    }

    #[test]
    fn state_sync_from_clip_replaces_but_keeps_choices() {
        let mut clip = sample_clip();
        clip.keyframes =
            vec![model_keyframe("a", 1.0, "opacity", serde_json::json!(0.5), "linear")];
        let mut state = KeyframesPanelState {
            keyframes: vec![view(0.0, "opacity", 0.1), view(1.0, "opacity", 0.2)],
            selected: Some(1),
            chosen_property: KeyframeProperty::Volume,
            interpolation: Interpolation::Hold,
            ..KeyframesPanelState::default()
        };
        state.sync_from_clip(&clip);
        assert_eq!(state.keyframes, vec![view_with_id(1.0, "opacity", 0.5, "a")]);
        assert_eq!(state.selected, None, "stale selection dropped");
        assert_eq!(state.chosen_property, KeyframeProperty::Volume);
        assert_eq!(state.interpolation, Interpolation::Hold);
    }

    #[test]
    fn state_to_models_mints_ids_and_applies_interpolation() {
        let mut state = KeyframesPanelState {
            keyframes: vec![view(0.5, "opacity", 0.5), view(2.0, "volume", 0.75)],
            interpolation: Interpolation::Hold,
            ..KeyframesPanelState::default()
        };
        let models = state.to_models("clip-1");
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "clip-1-keyframe-0");
        assert_eq!(models[0].time, 0.5);
        assert_eq!(models[0].property, "opacity");
        assert_eq!(models[0].value, serde_json::json!(0.5));
        assert_eq!(models[0].easing, "hold", "state interpolation is written");
        assert_eq!(models[1].id, "clip-1-keyframe-1");
        assert_eq!(models[1].property, "volume");
        assert_eq!(models[1].easing, "hold");

        state.interpolation = Interpolation::Linear;
        assert_eq!(state.to_models("clip-1")[0].easing, "linear");
        assert!(KeyframesPanelState::default().to_models("clip-1").is_empty());
    }

    #[test]
    fn free_add_and_delete_helpers_agree_with_state() {
        let clip = sample_clip();
        let mut views = vec![view(3.0, "opacity", 0.5)];
        let added = add_keyframe_at_playhead(&mut views, &clip, 11.0, KeyframeProperty::Opacity)
            .expect("free add inserts");
        assert_eq!(added, view(1.0, "opacity", 0.8));
        assert_eq!(views[0], added, "free add keeps the list sorted");
        assert_eq!(delete_keyframe(&mut views, 0), Some(added));
        assert_eq!(views.len(), 1);
        assert_eq!(delete_keyframe(&mut views, 42), None);
        assert_eq!(views.len(), 1, "out-of-bounds delete is a no-op");
    }

    // -- per-row value editing: `set_keyframe_value` -------------------------

    #[test]
    fn set_keyframe_value_writes_only_the_target_row() {
        let mut views = vec![
            view(0.0, "opacity", 0.1),
            view(1.5, "position.x", 12.5),
            view(3.0, "volume", 0.6),
        ];
        assert!(set_keyframe_value(&mut views, 1, -40.25));
        assert_eq!(
            views,
            vec![
                view(0.0, "opacity", 0.1),
                view(1.5, "position.x", -40.25),
                view(3.0, "volume", 0.6),
            ],
            "only the target value changes; time/property/neighbours intact"
        );
        // Ends, zero, and a repeated overwrite all land.
        assert!(set_keyframe_value(&mut views, 0, 0.0));
        assert!(set_keyframe_value(&mut views, 2, 1.0));
        assert!(set_keyframe_value(&mut views, 2, 2.0));
        assert_eq!(views[0].value, 0.0);
        assert_eq!(views[2].value, 2.0);
    }

    #[test]
    fn set_keyframe_value_rejects_out_of_bounds_and_non_finite() {
        let original = vec![view(0.0, "opacity", 0.1), view(1.0, "opacity", 0.5)];

        // Out of bounds (index == len and beyond): false, unchanged.
        let mut views = original.clone();
        for index in [2, 99] {
            assert!(!set_keyframe_value(&mut views, index, 1.0), "index {index}");
            assert_eq!(views, original);
        }

        // Non-finite at a valid index: false, stored value stands
        // (the UI drops its temp — the revert).
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(!set_keyframe_value(&mut views, 1, bad), "value {bad}");
            assert_eq!(views, original, "non-finite {bad} must not be stored");
        }

        // Both invalid at once is still just false, unchanged.
        assert!(!set_keyframe_value(&mut views, 99, f64::NAN));
        assert_eq!(views, original);

        // Empty list: every index is out of bounds.
        let mut empty: Vec<KeyframeView> = Vec::new();
        assert!(!set_keyframe_value(&mut empty, 0, 1.0));
        assert!(!set_keyframe_value(&mut empty, 0, f64::NAN));
        assert!(empty.is_empty());
    }

    #[test]
    fn set_keyframe_value_is_finite_only_with_no_range_clamp() {
        // This file has no per-property value-range consts, so any
        // finite magnitude/sign is stored verbatim (no clamping to
        // e.g. 0..=1 for opacity/volume).
        let mut views = vec![view(0.0, "opacity", 0.5), view(1.0, "volume", 0.5)];
        assert!(set_keyframe_value(&mut views, 0, 42.0));
        assert!(set_keyframe_value(&mut views, 1, -7.25));
        assert!(set_keyframe_value(&mut views, 0, f64::MAX));
        assert_eq!(views[0].value, f64::MAX, "finite extremes are not clamped");
        assert_eq!(views[1].value, -7.25);
    }

    #[test]
    fn state_update_selected_value_delegates_to_the_finite_setter() {
        let mut state = KeyframesPanelState {
            keyframes: vec![view(0.0, "opacity", 0.1), view(1.0, "opacity", 0.5)],
            selected: Some(1),
            ..KeyframesPanelState::default()
        };
        assert!(state.update_selected_value(0.25));
        assert_eq!(state.keyframes[1].value, 0.25);
        // Non-finite is rejected (previously stored verbatim).
        for bad in [f64::NAN, f64::INFINITY] {
            assert!(!state.update_selected_value(bad), "value {bad}");
            assert_eq!(state.keyframes[1].value, 0.25);
        }
        // No / stale selection stays false, list untouched.
        state.selected = None;
        assert!(!state.update_selected_value(1.0));
        state.selected = Some(99);
        assert!(!state.update_selected_value(1.0));
        assert_eq!(state.keyframes[1].value, 0.25);
    }

    // -- timeline clip `keyframe_secs` bridge (T720) --------------------------

    #[test]
    fn keyframe_rows_for_clip_sorts_skips_invalid_and_keeps_original_index() {
        // Start 10, duration 4: only finite times in 0.0..=4.0 survive
        // (timeline diamond semantics — skipped, never clamped).
        let secs = [
            2.0,          // idx 0
            f32::NAN,     // idx 1 skipped
            0.5,          // idx 2
            -1.0,         // idx 3 skipped
            1.0,          // idx 4
            99.0,         // idx 5 skipped (past duration end)
            f32::INFINITY, // idx 6 skipped
            4.0,          // idx 7 kept (end endpoint inclusive)
        ];
        let rows = keyframe_rows_for_clip(10.0, 4.0, &secs);
        assert_eq!(
            rows,
            vec![
                KeyframeRow::new(0.5, 10.5, 2),
                KeyframeRow::new(1.0, 11.0, 4),
                KeyframeRow::new(2.0, 12.0, 0),
                KeyframeRow::new(4.0, 14.0, 7),
            ]
        );
        assert!(keyframe_rows_for_clip(10.0, 4.0, &[]).is_empty());
    }

    #[test]
    fn keyframe_rows_for_clip_sanitizes_start_and_duration() {
        // Non-finite/negative start counts as 0.0 (timeline rule).
        let rows = keyframe_rows_for_clip(f32::NAN, 4.0, &[1.5]);
        assert_eq!(rows, vec![KeyframeRow::new(1.5, 1.5, 0)]);
        let rows = keyframe_rows_for_clip(-5.0, 4.0, &[1.5]);
        assert_eq!(rows, vec![KeyframeRow::new(1.5, 1.5, 0)]);

        // Sanitized duration 0.0: only an exact 0.0 time is in range.
        let rows = keyframe_rows_for_clip(10.0, f32::NAN, &[0.0, 0.5]);
        assert_eq!(rows, vec![KeyframeRow::new(0.0, 10.0, 0)]);
        let rows = keyframe_rows_for_clip(10.0, -2.0, &[0.0, 0.5]);
        assert_eq!(rows, vec![KeyframeRow::new(0.0, 10.0, 0)]);
    }

    #[test]
    fn keyframe_rows_for_clip_keeps_duplicates_in_original_order() {
        let rows = keyframe_rows_for_clip(0.0, 4.0, &[1.0, 1.0, 0.5]);
        assert_eq!(
            rows,
            vec![
                KeyframeRow::new(0.5, 0.5, 2),
                KeyframeRow::new(1.0, 1.0, 0),
                KeyframeRow::new(1.0, 1.0, 1),
            ]
        );
    }

    #[test]
    fn keyframe_row_timecode_and_label_use_timeline_sec() {
        let row = KeyframeRow::new(2.5, 12.5, 3);
        assert_eq!(row.timecode(), "00:12.5");
        assert_eq!(row.label(), "00:12.5 · 2.50s local");
    }

    #[test]
    fn add_keyframe_at_inserts_sorted_dedupes_eps_and_rejects_invalid() {
        let mut secs = vec![0.5, 2.0];
        assert_eq!(add_keyframe_at(&mut secs, 1.0), Some(1.0));
        assert_eq!(secs, vec![0.5, 1.0, 2.0], "inserted in sorted position");

        // Within 1e-4 of an existing entry: deduped, vec unchanged.
        assert_eq!(add_keyframe_at(&mut secs, 1.00005), None);
        assert_eq!(add_keyframe_at(&mut secs, 1.0), None);
        assert_eq!(secs, vec![0.5, 1.0, 2.0]);

        // Outside the eps: inserted (sorted, before 2.0).
        assert_eq!(add_keyframe_at(&mut secs, 1.001), Some(1.001));
        assert_eq!(secs, vec![0.5, 1.0, 1.001, 2.0]);

        // Non-finite / negative times rejected.
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -0.5] {
            assert_eq!(add_keyframe_at(&mut secs, bad), None, "{bad} rejected");
        }
        assert_eq!(secs.len(), 4);

        // Ends and the empty vec.
        let mut empty: Vec<f32> = Vec::new();
        assert_eq!(add_keyframe_at(&mut empty, 0.0), Some(0.0));
        assert_eq!(add_keyframe_at(&mut secs, 3.0), Some(3.0));
        assert_eq!(*secs.last().unwrap(), 3.0);
    }

    #[test]
    fn delete_keyframe_at_removes_by_stored_index_and_bounds_check() {
        let mut secs = vec![0.5, 1.0, 2.0];
        assert_eq!(delete_keyframe_at(&mut secs, 1), Some(1.0));
        assert_eq!(secs, vec![0.5, 2.0]);
        // Out of bounds: no-op.
        assert_eq!(delete_keyframe_at(&mut secs, 99), None);
        assert_eq!(secs, vec![0.5, 2.0]);
        assert_eq!(delete_keyframe_at(&mut Vec::<f32>::new(), 0), None);
    }

    // -- clipboard-style ops on `keyframe_secs` (T869) -------------------------

    #[test]
    fn copy_keyframes_in_range_inclusive_boundaries_rebase_and_sort() {
        // Deliberately unsorted, with a duplicate: the copy is sorted
        // and duplicates are kept (one per stored entry).
        let secs = [2.5, 1.0, 0.75, 2.0, 1.5, 1.0];
        // Both endpoints are inclusive; just-outside entries (0.75,
        // 2.5) are excluded. Results are rebased to 0 at start (1.0):
        // 1.0 -> 0.0, 1.5 -> 0.5, 2.0 -> 1.0.
        assert_eq!(
            copy_keyframes_in_range(&secs, 1.0, 2.0),
            vec![0.0, 0.0, 0.5, 1.0]
        );
        // The source slice is untouched.
        assert_eq!(secs, [2.5, 1.0, 0.75, 2.0, 1.5, 1.0]);
        // A later/earlier start rebases against that start.
        assert_eq!(copy_keyframes_in_range(&[0.5, 1.0], 0.5, 1.0), vec![0.0, 0.5]);
        assert_eq!(copy_keyframes_in_range(&[0.5, 1.0], 0.0, 1.0), vec![0.5, 1.0]);
    }

    #[test]
    fn copy_keyframes_in_range_sanitizes_bounds_and_skips_invalid() {
        let secs = [0.0, 0.5, 1.0, 1.5, f32::NAN, f32::INFINITY, -1.0];
        // Finite negative bounds sanitize to 0.0 (and rebase against
        // the sanitized start); invalid stored entries are skipped.
        assert_eq!(
            copy_keyframes_in_range(&secs, -5.0, 1.0),
            vec![0.0, 0.5, 1.0]
        );
        // Equal bounds are a valid point range: only an exact hit
        // copies, rebased to 0.0.
        assert_eq!(copy_keyframes_in_range(&secs, 0.5, 0.5), vec![0.0]);
        // Sanitized end before start: nothing copies.
        assert!(copy_keyframes_in_range(&secs, 2.0, 1.0).is_empty());
        // A non-finite bound makes the range invalid: nothing copies
        // (never coerced to 0.0, never treated as "to the end").
        for (start, end) in [
            (f32::NAN, 2.0),
            (0.0, f32::NAN),
            (f32::NEG_INFINITY, 2.0),
            (0.0, f32::INFINITY),
        ] {
            assert!(
                copy_keyframes_in_range(&secs, start, end).is_empty(),
                "non-finite bound ({start}, {end}) copies nothing"
            );
        }
        // Range with no stored entries in it, and the empty input.
        assert!(copy_keyframes_in_range(&[3.0], 0.0, 1.0).is_empty());
        assert!(copy_keyframes_in_range(&[], 0.0, 1.0).is_empty());
    }

    #[test]
    fn paste_keyframes_at_offsets_inserts_sorted_and_dedupes() {
        let mut secs = vec![0.5, 3.0];
        // Offsets land at 2.0 and 1.0; the repeated 0.0 offset is
        // deduped against the entry inserted earlier in this paste.
        assert_eq!(paste_keyframes_at(&mut secs, &[1.0, 0.0, 0.0], 1.0), 2);
        assert_eq!(secs, vec![0.5, 1.0, 2.0, 3.0], "inserted in sorted order");

        // Exact and within-eps landings on an existing entry dedupe.
        assert_eq!(paste_keyframes_at(&mut secs, &[0.0], 1.0), 0);
        assert_eq!(paste_keyframes_at(&mut secs, &[0.0], 1.00005), 0);
        assert_eq!(secs, vec![0.5, 1.0, 2.0, 3.0]);

        // Just outside the eps inserts (sorted, before 2.0).
        assert_eq!(paste_keyframes_at(&mut secs, &[0.0], 1.001), 1);
        assert_eq!(secs, vec![0.5, 1.0, 1.001, 2.0, 3.0]);
    }

    #[test]
    fn paste_keyframes_at_skips_invalid_results() {
        let mut secs = vec![1.0];
        // NaN/inf offsets and the negative result (-5.0 + 1.0) are
        // skipped; only 0.5 + 1.0 = 1.5 lands.
        assert_eq!(
            paste_keyframes_at(
                &mut secs,
                &[f32::NAN, f32::INFINITY, -5.0, 0.5],
                1.0
            ),
            1
        );
        assert_eq!(secs, vec![1.0, 1.5]);

        // Only the *result* is validated (delegated to
        // add_keyframe_at): at -1.0 the -1.0 result is skipped while
        // the 1.0 result still lands; likewise a negative offset
        // whose sum is valid lands.
        let mut secs = vec![4.0];
        assert_eq!(paste_keyframes_at(&mut secs, &[0.0, 2.0], -1.0), 1);
        assert_eq!(secs, vec![1.0, 4.0]);
        assert_eq!(paste_keyframes_at(&mut secs, &[-0.5], 2.0), 1);
        assert_eq!(secs, vec![1.0, 1.5, 4.0]);

        // Non-finite destination / overflowing sums insert nothing.
        assert_eq!(paste_keyframes_at(&mut secs, &[0.0, 1.0], f32::NAN), 0);
        assert_eq!(
            paste_keyframes_at(&mut secs, &[f32::MAX], f32::MAX),
            0,
            "MAX + MAX overflows to a skipped non-finite result"
        );
        assert_eq!(secs, vec![1.0, 1.5, 4.0]);
    }

    #[test]
    fn paste_keyframes_at_empty_inputs_and_unsorted_existing_vec() {
        // Empty clipboard: nothing inserted, vec untouched.
        let mut secs = vec![1.0];
        assert_eq!(paste_keyframes_at(&mut secs, &[], 5.0), 0);
        assert_eq!(secs, vec![1.0]);

        // Empty destination: every valid offset inserts, sorted.
        let mut secs: Vec<f32> = Vec::new();
        assert_eq!(paste_keyframes_at(&mut secs, &[1.0, 0.0], 2.0), 2);
        assert_eq!(secs, vec![2.0, 3.0]);

        // Unsorted verbatim storage (T702) is never re-sorted as a
        // whole: the new entry lands at add_keyframe_at's scan
        // position (first finite entry > 1.0 is the stored 2.0 at
        // index 0), existing entries keep their relative order.
        let mut secs = vec![2.0, 0.5];
        assert_eq!(paste_keyframes_at(&mut secs, &[0.0], 1.0), 1);
        assert_eq!(secs, vec![1.0, 2.0, 0.5]);
    }

    #[test]
    fn shift_keyframes_dropping_negative_counts_and_preserves_order() {
        // Positive shift: everything shifts, nothing drops, and the
        // stored (unsorted) order is preserved — never re-sorted.
        let mut secs = vec![2.0, 0.5];
        assert_eq!(shift_keyframes_dropping_negative(&mut secs, 1.0), (2, 0));
        assert_eq!(secs, vec![3.0, 1.5]);

        // Negative shift: 0.5 - 1.0 < 0 drops; a result landing
        // exactly on 0.0 is kept and counted as shifted.
        let mut secs = vec![0.5, 1.0, 2.0];
        assert_eq!(shift_keyframes_dropping_negative(&mut secs, -1.0), (2, 1));
        assert_eq!(secs, vec![0.0, 1.0]);

        // Everything drops.
        let mut secs = vec![0.5];
        assert_eq!(shift_keyframes_dropping_negative(&mut secs, -1.0), (0, 1));
        assert!(secs.is_empty());

        // A finite negative stored entry is judged by its result:
        // shifting into range counts as shifted, staying negative
        // drops.
        let mut secs = vec![-1.0, 1.0];
        assert_eq!(shift_keyframes_dropping_negative(&mut secs, 2.0), (2, 0));
        assert_eq!(secs, vec![1.0, 3.0]);
        let mut secs = vec![-1.0];
        assert_eq!(shift_keyframes_dropping_negative(&mut secs, 0.5), (0, 1));
        assert!(secs.is_empty());
    }

    #[test]
    fn shift_keyframes_dropping_negative_invalid_delta_and_entries() {
        // Zero / non-finite delta: no-op, even a negative stored
        // entry is not dropped (the captions shift guard).
        for delta in [0.0, -0.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut secs = vec![0.5, -1.0];
            assert_eq!(
                shift_keyframes_dropping_negative(&mut secs, delta),
                (0, 0),
                "delta {delta} is a no-op"
            );
            assert_eq!(secs, vec![0.5, -1.0]);
        }

        // Non-finite stored entries are retained verbatim and count
        // as neither shifted nor dropped; the finite entry shifts.
        let mut secs = vec![f32::NAN, 1.0, f32::INFINITY];
        assert_eq!(shift_keyframes_dropping_negative(&mut secs, 1.0), (1, 0));
        assert_eq!(secs.len(), 3);
        assert!(secs[0].is_nan(), "NaN entry retained verbatim");
        assert_eq!(secs[1], 2.0);
        assert_eq!(secs[2], f32::INFINITY);

        // A finite entry whose result overflows is retained at its
        // original time and counts as neither.
        let mut secs = vec![f32::MAX];
        assert_eq!(
            shift_keyframes_dropping_negative(&mut secs, f32::MAX),
            (0, 0)
        );
        assert_eq!(secs, vec![f32::MAX]);

        // Empty input, valid or invalid delta alike.
        let mut secs: Vec<f32> = Vec::new();
        assert_eq!(shift_keyframes_dropping_negative(&mut secs, 1.0), (0, 0));
        assert_eq!(shift_keyframes_dropping_negative(&mut secs, f32::NAN), (0, 0));
        assert!(secs.is_empty());
    }

    #[test]
    fn copy_then_paste_round_trip_lands_rebased() {
        // 0.5 is below the range and 2.5 above it, so both are
        // excluded; 1.0/1.5/2.0 are inside the inclusive range
        // [1.0, 2.0] and rebase to 0.0/0.5/1.0. (2.0 is the inclusive
        // end: without that entry there is no 1.0 offset to copy —
        // 2.5 would rebase to 1.5, and is out of range anyway.)
        let source = [0.5, 1.0, 1.5, 2.0, 2.5];
        let copied = copy_keyframes_in_range(&source, 1.0, 2.0);
        assert_eq!(copied, vec![0.0, 0.5, 1.0]);
        // Pasting the rebased copy at 2.0 lands the original pattern
        // (relative spacing preserved) anchored at the destination.
        let mut dest = vec![4.0];
        assert_eq!(paste_keyframes_at(&mut dest, &copied, 2.0), 3);
        assert_eq!(dest, vec![2.0, 2.5, 3.0, 4.0]);
        assert_eq!(source, [0.5, 1.0, 1.5, 2.0, 2.5], "copy source untouched");
    }

    // -- typed clipboard ops on `model::Keyframe` (T1774) --------------------

    #[test]
    fn copy_keyframes_subset_skips_oob_sorts_by_time_and_strips_ids() {
        let source = vec![
            model_keyframe("late", 2.0, "position.x", serde_json::json!(20.0), "hold"),
            model_keyframe("early", 0.5, "position.x", serde_json::json!(5.0), "linear"),
            model_keyframe(
                "mid",
                1.5,
                "opacity",
                serde_json::json!(0.75),
                "ease-in-out",
            ),
            model_keyframe("skipped", 3.0, "position.y", serde_json::json!(30.0), "linear"),
        ];
        // Indices are deliberately out of time order and include
        // out-of-bounds entries, which are skipped (not clamped).
        let clipboard = copy_keyframes(&source, &[2, 0, 99, 1, usize::MAX]);
        let times: Vec<f64> = clipboard.entries.iter().map(|entry| entry.time).collect();
        assert_eq!(times, vec![0.5, 1.5, 2.0], "sorted by time");
        // Ids are stripped to the empty default; everything else
        // (property, value, easing, handles, extra) is verbatim.
        assert!(clipboard.entries.iter().all(|entry| entry.id.is_empty()));
        let properties: Vec<&str> = clipboard
            .entries
            .iter()
            .map(|entry| entry.property.as_str())
            .collect();
        assert_eq!(properties, vec!["position.x", "opacity", "position.x"]);
        let values: Vec<Value> = clipboard
            .entries
            .iter()
            .map(|entry| entry.value.clone())
            .collect();
        assert_eq!(
            values,
            vec![
                serde_json::json!(5.0),
                serde_json::json!(0.75),
                serde_json::json!(20.0)
            ]
        );
        let easings: Vec<&str> = clipboard
            .entries
            .iter()
            .map(|entry| entry.easing.as_str())
            .collect();
        assert_eq!(easings, vec!["linear", "ease-in-out", "hold"]);
        assert_eq!(
            clipboard.entries[2].bezier_handles,
            source[0].bezier_handles
        );
        assert_eq!(clipboard.entries[0].extra, source[1].extra);
        // The source slice is untouched, ids included.
        assert_eq!(source[0].id, "late");
        assert_eq!(source[2].id, "mid");
        // Empty selection / empty source copy nothing.
        assert!(copy_keyframes(&source, &[]).entries.is_empty());
        assert!(copy_keyframes(&[], &[0, 1]).entries.is_empty());
    }

    #[test]
    fn paste_keyframes_offset_math_exact_and_mint_calls() {
        let source = vec![
            model_keyframe("a", 1.0, "position.x", serde_json::json!(1.0), "linear"),
            model_keyframe("b", 2.5, "position.x", serde_json::json!(2.0), "hold"),
            model_keyframe("c", 4.0, "position.x", serde_json::json!(3.0), "linear"),
        ];
        let clipboard = copy_keyframes(&source, &[2, 0, 1]);
        let mut target = vec![model_keyframe(
            "existing",
            0.0,
            "position.x",
            serde_json::json!(99.0),
            "linear",
        )];
        let mut mint_calls: Vec<usize> = Vec::new();
        // offset = 10.0 - 1.0 = 9.0: 1.0 -> 10.0, 2.5 -> 11.5, 4.0 -> 13.0.
        let inserted = paste_keyframes(&clipboard, &mut target, 10.0, |n| {
            mint_calls.push(n);
            format!("minted-{n}")
        });
        assert_eq!(inserted, 3);
        assert_eq!(mint_calls, vec![0, 1, 2], "one mint per inserted entry");
        let times: Vec<f64> = target.iter().map(|entry| entry.time).collect();
        assert_eq!(times, vec![0.0, 10.0, 11.5, 13.0]);
        let ids: Vec<&str> = target.iter().map(|entry| entry.id.as_str()).collect();
        assert_eq!(ids, vec!["existing", "minted-0", "minted-1", "minted-2"]);
        let values: Vec<Value> = target.iter().map(|entry| entry.value.clone()).collect();
        assert_eq!(
            values,
            vec![
                serde_json::json!(99.0),
                serde_json::json!(1.0),
                serde_json::json!(2.0),
                serde_json::json!(3.0)
            ]
        );
        let easings: Vec<&str> = target.iter().map(|entry| entry.easing.as_str()).collect();
        assert_eq!(easings, vec!["linear", "linear", "hold", "linear"]);
        // Neither the clipboard nor the source times/ids moved.
        let clipboard_times: Vec<f64> = clipboard
            .entries
            .iter()
            .map(|entry| entry.time)
            .collect();
        assert_eq!(clipboard_times, vec![1.0, 2.5, 4.0]);
        assert!(clipboard.entries.iter().all(|entry| entry.id.is_empty()));
        assert_eq!(source[0].id, "a");
    }

    #[test]
    fn paste_keyframes_empty_clipboard_and_nonfinite_at_insert_nothing() {
        let source = vec![model_keyframe(
            "a",
            1.0,
            "position.x",
            serde_json::json!(1.0),
            "linear",
        )];
        let clipboard = copy_keyframes(&source, &[0]);
        let mut target = vec![model_keyframe(
            "existing",
            0.0,
            "position.x",
            serde_json::json!(99.0),
            "linear",
        )];
        let original = target.clone();
        let mut mint_calls: Vec<usize> = Vec::new();
        // Empty clipboard: nothing inserted, mint never called.
        assert_eq!(
            paste_keyframes(&KeyframeClipboard::default(), &mut target, 5.0, |n| {
                mint_calls.push(n);
                format!("minted-{n}")
            }),
            0
        );
        assert_eq!(
            paste_keyframes(
                &KeyframeClipboard { entries: Vec::new() },
                &mut target,
                5.0,
                |n| {
                    mint_calls.push(n);
                    format!("minted-{n}")
                }
            ),
            0
        );
        // Non-finite destination: sanitized to a no-op, never to 0.0.
        for at_sec in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                paste_keyframes(&clipboard, &mut target, at_sec, |n| {
                    mint_calls.push(n);
                    format!("minted-{n}")
                }),
                0,
                "at_sec {at_sec} inserts nothing"
            );
        }
        assert!(mint_calls.is_empty(), "mint never called");
        assert_eq!(target, original, "target untouched");
    }

    #[test]
    fn paste_keyframes_keeps_both_on_collision_and_exact_duplicate() {
        let source = vec![model_keyframe(
            "src",
            1.0,
            "position.x",
            serde_json::json!(7.0),
            "linear",
        )];
        let clipboard = copy_keyframes(&source, &[0]);
        // The pasted entry is an exact time+property+value duplicate of
        // the existing entry (apart from id): both are kept, existing
        // first at the equal time (stable sort).
        let mut target = vec![model_keyframe(
            "existing",
            10.0,
            "position.x",
            serde_json::json!(7.0),
            "linear",
        )];
        assert_eq!(
            paste_keyframes(&clipboard, &mut target, 10.0, |n| format!("minted-{n}")),
            1
        );
        assert_eq!(target.len(), 2);
        let times: Vec<f64> = target.iter().map(|entry| entry.time).collect();
        assert_eq!(times, vec![10.0, 10.0]);
        let ids: Vec<&str> = target.iter().map(|entry| entry.id.as_str()).collect();
        assert_eq!(ids, vec!["existing", "minted-0"]);

        // Duplicates within the clipboard itself are likewise kept.
        let entry = model_keyframe(
            "stored",
            1.0,
            "position.x",
            serde_json::json!(7.0),
            "linear",
        );
        let dup_clipboard = KeyframeClipboard {
            entries: vec![entry.clone(), entry],
        };
        let mut target: Vec<model::Keyframe> = Vec::new();
        assert_eq!(
            paste_keyframes(&dup_clipboard, &mut target, 5.0, |n| format!("minted-{n}")),
            2
        );
        let times: Vec<f64> = target.iter().map(|entry| entry.time).collect();
        assert_eq!(times, vec![5.0, 5.0]);
        let ids: Vec<&str> = target.iter().map(|entry| entry.id.as_str()).collect();
        assert_eq!(ids, vec!["minted-0", "minted-1"]);
    }

    #[test]
    fn paste_keyframes_skips_nonfinite_times_without_minting() {
        // Manually built clipboard: the NaN-time entry's shifted time
        // is non-finite, so it is skipped and consumes no mint call
        // (mint arguments stay contiguous over the inserted entries).
        let clipboard = KeyframeClipboard {
            entries: vec![
                model_keyframe("a", 1.0, "position.x", serde_json::json!(1.0), "linear"),
                model_keyframe(
                    "bad",
                    f64::NAN,
                    "position.x",
                    serde_json::json!(2.0),
                    "linear",
                ),
                model_keyframe("c", 2.0, "position.x", serde_json::json!(3.0), "linear"),
            ],
        };
        let mut target: Vec<model::Keyframe> = Vec::new();
        let mut mint_calls: Vec<usize> = Vec::new();
        // offset = 10.0 - 1.0 = 9.0: 1.0 -> 10.0, 2.0 -> 11.0.
        let inserted = paste_keyframes(&clipboard, &mut target, 10.0, |n| {
            mint_calls.push(n);
            format!("minted-{n}")
        });
        assert_eq!(inserted, 2);
        assert_eq!(mint_calls, vec![0, 1]);
        let times: Vec<f64> = target.iter().map(|entry| entry.time).collect();
        assert_eq!(times, vec![10.0, 11.0]);
        let ids: Vec<&str> = target.iter().map(|entry| entry.id.as_str()).collect();
        assert_eq!(ids, vec!["minted-0", "minted-1"]);
    }

    // -- range-query helpers on `model::Keyframe` (T1884) --------------------

    #[test]
    fn keyframe_indices_in_range_table_half_open_invalid_swapped_and_edges() {
        let kf = |id: &str, time: f64| {
            model_keyframe(id, time, "position.x", serde_json::json!(0.0), "linear")
        };
        // Sorted: indices 0..=5 at times 0, 2, 5, 5, 9, 12.
        let keyframes = vec![
            kf("a", 0.0),
            kf("b", 2.0),
            kf("c-first", 5.0),
            kf("c-second", 5.0),
            kf("d", 9.0),
            kf("e", 12.0),
        ];
        let cases: &[(f64, f64, &[usize])] = &[
            (2.0, 9.0, &[1, 2, 3]), // start inclusive, end exclusive, both dups
            (0.0, 13.0, &[0, 1, 2, 3, 4, 5]), // covers everything
            (0.0, 12.0, &[0, 1, 2, 3, 4]), // keyframe exactly at end excluded
            (5.0, 6.0, &[2, 3]),             // both keyframes at 5.0
            (3.0, 5.0, &[]),                 // gap; 5.0 itself excluded
            (12.0, 13.0, &[5]),              // last keyframe, start-inclusive
            (13.0, 99.0, &[]),               // past the end
            (5.0, 5.0, &[]),               // empty range (unlike the inclusive
            // `copy_keyframes_in_range` point range)
            (0.0, 0.0, &[]),                 // empty range at zero
            (9.0, 2.0, &[]),                 // swapped bounds -> empty
            (f64::NAN, 9.0, &[]),            // invalid bounds -> empty (never
            (0.0, f64::NAN, &[]),            // sanitized to 0.0 or to "the end")
            (0.0, f64::INFINITY, &[]),
            (f64::NEG_INFINITY, 9.0, &[]),
            (-1.0, 9.0, &[]),
            (0.0, -1.0, &[]),
            (-0.0, -0.0, &[]), // both -0.0 bounds valid but range empty
            (-0.0, 2.0, &[0]), // -0.0 bound is valid, normalized to 0.0
        ];
        for &(start, end, expected) in cases {
            assert_eq!(
                keyframe_indices_in_range(&keyframes, start, end),
                expected,
                "[{start}, {end})"
            );
        }
        // The input slice is untouched.
        let before = keyframes.clone();
        assert_eq!(keyframe_indices_in_range(&keyframes, 2.0, 9.0), [1, 2, 3]);
        assert_eq!(keyframes, before, "input slice untouched");

        assert!(
            keyframe_indices_in_range(&[], 0.0, 10.0).is_empty(),
            "empty slice"
        );
    }

    #[test]
    fn keyframe_indices_in_range_skips_invalid_times_and_keeps_slice_order() {
        let kf = |id: &str, time: f64| {
            model_keyframe(id, time, "position.x", serde_json::json!(0.0), "linear")
        };
        // Invalid stored times are skipped (never sanitized to 0.0);
        // valid neighbors keep their original indices.
        let keyframes = vec![
            kf("nan", f64::NAN),
            kf("neg", -1.0),
            kf("zero", 0.0),
            kf("inf", f64::INFINITY),
            kf("five", 5.0),
            kf("neg-inf", f64::NEG_INFINITY),
        ];
        assert_eq!(keyframe_indices_in_range(&keyframes, 0.0, 10.0), [2, 4]);

        // Unsorted input: every entry is scanned (no sorted-order
        // assumption) and indices come back in slice order, not
        // re-sorted by time.
        let unsorted = vec![
            kf("five-a", 5.0),
            kf("two", 2.0),
            kf("five-b", 5.0),
            kf("nine", 9.0),
        ];
        assert_eq!(keyframe_indices_in_range(&unsorted, 0.0, 6.0), [0, 1, 2]);
        assert_eq!(keyframe_indices_in_range(&unsorted, 5.0, 9.0), [0, 2]);
    }

    #[test]
    fn nearest_keyframe_index_table_ties_edges_and_unsorted() {
        let kf = |id: &str, time: f64| {
            model_keyframe(id, time, "position.x", serde_json::json!(0.0), "linear")
        };
        // Sorted: indices 0..=4 at times 0, 2, 5, 9, 12.
        let keyframes = vec![
            kf("a", 0.0),
            kf("b", 2.0),
            kf("c", 5.0),
            kf("d", 9.0),
            kf("e", 12.0),
        ];
        let cases: &[(f64, Option<usize>)] = &[
            (0.0, Some(0)),     // exact first
            (5.0, Some(2)),     // exact
            (12.0, Some(4)),    // exact last
            (4.0, Some(2)),     // dist 1 to 5 beats 2 to 2
            (6.0, Some(2)),     // dist 1 to 5 beats 3 to 9
            (11.0, Some(4)),    // dist 1 to 12
            (100.0, Some(4)),   // past the end -> last
            (3.5, Some(1)),     // tie 2 vs 5 (1.5 each, binary-exact) -> earlier
            (7.0, Some(2)),     // tie 5 vs 9 (2 each) -> earlier
            (1.0, Some(0)),     // tie 0 vs 2 (1 each) -> earlier
            (10.5, Some(3)),    // tie 9 vs 12 (1.5 each) -> earlier
            (-0.0, Some(0)),    // -0.0 query is valid, normalizes to 0.0
        ];
        for &(query, expected) in cases {
            assert_eq!(
                nearest_keyframe_index(&keyframes, query),
                expected,
                "query {query}"
            );
        }

        // Before the first / after the last on a shifted slice, and a
        // single-keyframe slice.
        let shifted = vec![kf("a", 5.0), kf("b", 10.0)];
        assert_eq!(nearest_keyframe_index(&shifted, 0.0), Some(0));
        assert_eq!(nearest_keyframe_index(&shifted, 99.0), Some(1));
        assert_eq!(nearest_keyframe_index(&[kf("only", 3.0)], 0.0), Some(0));

        // Duplicate times: distance ties go to the earlier index.
        let dups = vec![kf("first", 5.0), kf("second", 5.0), kf("third", 10.0)];
        assert_eq!(nearest_keyframe_index(&dups, 5.0), Some(0), "exact dup tie");
        assert_eq!(nearest_keyframe_index(&dups, 6.0), Some(0), "both dups dist 1");

        // Unsorted slice: nearest by distance regardless of order
        // (whole slice scanned, no sorted-order assumption).
        let unsorted = vec![kf("a", 10.0), kf("b", 0.0), kf("c", 5.0)];
        assert_eq!(nearest_keyframe_index(&unsorted, 4.0), Some(2));
        assert_eq!(nearest_keyframe_index(&unsorted, 9.0), Some(0));
        assert_eq!(nearest_keyframe_index(&unsorted, 5.0), Some(2), "exact hit wins");
        let tie = vec![kf("a", 10.0), kf("b", 0.0)];
        assert_eq!(nearest_keyframe_index(&tie, 5.0), Some(0), "tie -> earlier index");
    }

    #[test]
    fn nearest_keyframe_index_invalid_query_empty_and_invalid_times() {
        let kf = |id: &str, time: f64| {
            model_keyframe(id, time, "position.x", serde_json::json!(0.0), "linear")
        };
        let keyframes = vec![kf("a", 0.0), kf("b", 5.0)];
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0] {
            assert_eq!(nearest_keyframe_index(&keyframes, bad), None, "query {bad}");
        }
        assert_eq!(nearest_keyframe_index(&[], 1.0), None, "empty slice");

        // Invalid stored times are skipped, not coerced to 0.0; their
        // indices are simply never returned.
        let dirty = vec![kf("nan", f64::NAN), kf("five", 5.0), kf("neg", -2.0)];
        assert_eq!(nearest_keyframe_index(&dirty, 0.0), Some(1));
        let all_bad = vec![
            kf("nan", f64::NAN),
            kf("neg", -1.0),
            kf("inf", f64::INFINITY),
        ];
        assert_eq!(nearest_keyframe_index(&all_bad, 1.0), None, "no valid times");
    }

    #[test]
    fn keyframe_at_time_exact_first_match_epsilon_boundaries_and_unsorted() {
        let kf = |id: &str, time: f64| {
            model_keyframe(id, time, "position.x", serde_json::json!(0.0), "linear")
        };
        let id_at = |keyframes: &[model::Keyframe], query: f64| -> Option<String> {
            keyframe_at_time(keyframes, query).map(|keyframe| keyframe.id.clone())
        };
        assert_eq!(KEYFRAME_TIME_EPSILON_SEC, 1e-9);

        // Sorted: exact hits at the first, middle, and last times.
        let keyframes = vec![
            kf("a", 0.0),
            kf("b", 2.0),
            kf("c", 5.0),
            kf("d", 9.0),
            kf("e", 12.0),
        ];
        let before = keyframes.clone();
        assert_eq!(id_at(&keyframes, 0.0), Some("a".to_string()), "exact first");
        assert_eq!(id_at(&keyframes, 5.0), Some("c".to_string()), "exact middle");
        assert_eq!(id_at(&keyframes, 12.0), Some("e".to_string()), "exact last");
        assert_eq!(id_at(&keyframes, -0.0), Some("a".to_string()), "-0.0 query normalizes to 0.0");
        // No keyframe within the epsilon -> None, never the nearest
        // (contrast `nearest_keyframe_index`, which would return one).
        assert_eq!(id_at(&keyframes, 3.0), None, "between keyframes");
        assert_eq!(id_at(&keyframes, 100.0), None, "past the end");
        assert_eq!(keyframes, before, "input slice untouched");

        // A stored -0.0 matches query 0.0 (both sanitized to 0.0).
        let neg_zero = vec![kf("neg-zero", -0.0)];
        assert_eq!(id_at(&neg_zero, 0.0), Some("neg-zero".to_string()));

        // Duplicate exact times: first in slice order wins (by
        // identity, not just by id).
        let dups = vec![kf("first", 5.0), kf("second", 5.0), kf("third", 10.0)];
        assert!(
            std::ptr::eq(
                keyframe_at_time(&dups, 5.0).expect("exact duplicate hit"),
                &dups[0]
            ),
            "duplicate times -> first entry"
        );

        // Distinct times both within the epsilon of the query: the
        // first in slice order wins even when a later entry matches
        // the query exactly (first-match, not closest-match).
        let within = vec![kf("within-first", 5.0), kf("exact-second", 5.0 + 5e-10)];
        assert_eq!(
            id_at(&within, 5.0 + 5e-10),
            Some("within-first".to_string()),
            "first within-epsilon match wins, not closest"
        );

        // Unsorted slice: every entry is scanned (no sorted-order
        // assumption), so hits are found at any position.
        let unsorted = vec![kf("a", 10.0), kf("b", 0.0), kf("c", 5.0)];
        assert_eq!(id_at(&unsorted, 5.0), Some("c".to_string()));
        assert_eq!(id_at(&unsorted, 10.0), Some("a".to_string()));
        assert_eq!(id_at(&unsorted, 0.0), Some("b".to_string()));

        // Epsilon boundaries at a nonzero time, using margins that
        // stay clear of binary representation noise around the
        // boundary itself.
        let five = vec![kf("five", 5.0)];
        assert_eq!(id_at(&five, 5.0 + 5e-10), Some("five".to_string()), "within epsilon above");
        assert_eq!(id_at(&five, 5.0 - 5e-10), Some("five".to_string()), "within epsilon below");
        assert_eq!(id_at(&five, 5.0 + 2e-9), None, "outside epsilon above");
        assert_eq!(id_at(&five, 5.0 - 2e-9), None, "outside epsilon below");

        // The exact boundary (diff == epsilon, inclusive) is checked
        // at 0.0, where the difference is the epsilon literal itself
        // -- so the comparison is exact, not representation-dependent.
        // The stored side mirrors the query side.
        let zero = vec![kf("zero", 0.0)];
        assert_eq!(
            id_at(&zero, KEYFRAME_TIME_EPSILON_SEC),
            Some("zero".to_string()),
            "diff == epsilon matches (inclusive)"
        );
        assert_eq!(id_at(&zero, 9e-10), Some("zero".to_string()), "diff < epsilon matches");
        assert_eq!(id_at(&zero, 2e-9), None, "diff > epsilon does not match");
        let at_eps = vec![kf("at-eps", KEYFRAME_TIME_EPSILON_SEC)];
        assert_eq!(id_at(&at_eps, 0.0), Some("at-eps".to_string()), "stored diff == epsilon");
        let inside_eps = vec![kf("inside-eps", 5e-10)];
        assert_eq!(id_at(&inside_eps, 0.0), Some("inside-eps".to_string()));
        let outside_eps = vec![kf("outside-eps", 2e-9)];
        assert_eq!(id_at(&outside_eps, 0.0), None, "stored diff > epsilon");
    }

    #[test]
    fn keyframe_at_time_invalid_query_empty_and_invalid_stored_times() {
        let kf = |id: &str, time: f64| {
            model_keyframe(id, time, "position.x", serde_json::json!(0.0), "linear")
        };
        let id_at = |keyframes: &[model::Keyframe], query: f64| -> Option<String> {
            keyframe_at_time(keyframes, query).map(|keyframe| keyframe.id.clone())
        };
        let keyframes = vec![kf("a", 0.0), kf("b", 5.0)];
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0, -1e-12] {
            assert_eq!(keyframe_at_time(&keyframes, bad), None, "query {bad}");
        }
        assert_eq!(keyframe_at_time(&[], 1.0), None, "empty slice");
        assert_eq!(keyframe_at_time(&[], 0.0), None, "empty slice at zero");

        // Invalid stored times are skipped, not coerced to 0.0: a
        // genuine later 0.0 is still found, and the entries before
        // it are passed over without matching.
        let dirty = vec![
            kf("nan", f64::NAN),
            kf("neg", -2.0),
            kf("inf", f64::INFINITY),
            kf("neg-inf", f64::NEG_INFINITY),
            kf("zero", 0.0),
            kf("five", 5.0),
        ];
        assert_eq!(id_at(&dirty, 0.0), Some("zero".to_string()));
        assert_eq!(id_at(&dirty, 5.0), Some("five".to_string()));

        // With no genuine 0.0 present, invalid entries cannot
        // spuriously match a query at 0.0.
        let no_zero = vec![
            kf("nan", f64::NAN),
            kf("neg", -1.0),
            kf("inf", f64::INFINITY),
            kf("five", 5.0),
        ];
        assert_eq!(id_at(&no_zero, 0.0), None);
        let all_bad = vec![
            kf("nan", f64::NAN),
            kf("neg", -1.0),
            kf("inf", f64::INFINITY),
        ];
        assert_eq!(keyframe_at_time(&all_bad, 1.0), None, "no valid times");
        assert_eq!(keyframe_at_time(&all_bad, 0.0), None, "no valid times at zero");
    }

    // -- model-keyframe deletion by time / range (T2040) --------------------

    #[test]
    fn delete_keyframe_at_time_first_match_epsilon_boundaries_and_unsorted() {
        let kf = |id: &str, time: f64| {
            model_keyframe(id, time, "position.x", serde_json::json!(0.0), "linear")
        };
        let ids = |keyframes: &[model::Keyframe]| -> Vec<String> {
            keyframes
                .iter()
                .map(|keyframe| keyframe.id.clone())
                .collect()
        };

        // Exact hit in the middle: only that entry is removed, the
        // survivors keep their relative order.
        let mut keyframes = vec![
            kf("a", 0.0),
            kf("b", 2.0),
            kf("c", 5.0),
            kf("d", 9.0),
        ];
        assert!(delete_keyframe_at_time(&mut keyframes, 5.0, 0.0));
        assert_eq!(ids(&keyframes), vec!["a", "b", "d"]);

        // No match within the epsilon: `false`, vec untouched.
        let before = keyframes.clone();
        assert!(!delete_keyframe_at_time(&mut keyframes, 3.0, 0.25));
        assert_eq!(keyframes, before, "no match -> untouched");

        // First in slice order wins, even when a later entry matches
        // the query exactly (first-match, not closest-match). This
        // also pins the inclusive boundary: |5.5 - 5.0| == 0.5.
        let mut within = vec![kf("within-first", 5.5), kf("exact-second", 5.0), kf("far", 9.0)];
        assert!(delete_keyframe_at_time(&mut within, 5.0, 0.5));
        assert_eq!(ids(&within), vec!["exact-second", "far"]);

        // Exact duplicates: exactly one (the first) is removed.
        let mut dups = vec![kf("first", 5.0), kf("second", 5.0)];
        assert!(delete_keyframe_at_time(&mut dups, 5.0, 0.0));
        assert_eq!(ids(&dups), vec!["second"]);

        // Unsorted slice: the hit is found at any position.
        let mut unsorted = vec![kf("a", 10.0), kf("b", 0.0), kf("c", 5.0)];
        assert!(delete_keyframe_at_time(&mut unsorted, 0.0, 0.0));
        assert_eq!(ids(&unsorted), vec!["a", "c"]);

        // Epsilon boundaries with binary-exact margins: a difference
        // of exactly the epsilon matches (both sides); strictly
        // outside does not.
        let mut above = vec![kf("five", 5.0)];
        assert!(
            delete_keyframe_at_time(&mut above, 5.5, 0.5),
            "diff == epsilon above (inclusive)"
        );
        assert!(above.is_empty());
        let mut below = vec![kf("five", 5.0)];
        assert!(
            delete_keyframe_at_time(&mut below, 4.5, 0.5),
            "diff == epsilon below (inclusive)"
        );
        assert!(below.is_empty());
        let mut outside = vec![kf("five", 5.0)];
        let before_outside = outside.clone();
        assert!(!delete_keyframe_at_time(&mut outside, 5.75, 0.5));
        assert_eq!(outside, before_outside, "outside epsilon -> untouched");

        // `-0.0` query and stored `-0.0` both normalize to `0.0` and
        // match exactly, even at epsilon `0.0`.
        let mut neg_zero = vec![kf("neg-zero", -0.0), kf("five", 5.0)];
        assert!(delete_keyframe_at_time(&mut neg_zero, -0.0, 0.0));
        assert_eq!(ids(&neg_zero), vec!["five"]);
    }

    #[test]
    fn delete_keyframe_at_time_invalid_query_epsilon_sanitize_and_invalid_stored() {
        let kf = |id: &str, time: f64| {
            model_keyframe(id, time, "position.x", serde_json::json!(0.0), "linear")
        };
        let ids = |keyframes: &[model::Keyframe]| -> Vec<String> {
            keyframes
                .iter()
                .map(|keyframe| keyframe.id.clone())
                .collect()
        };

        // An invalid epsilon sanitizes to `0.0` (exact only): the
        // off-time entry is passed over (not deleted as "within" a
        // huge/infinite epsilon) and the exact entry is removed.
        for epsilon in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0] {
            let mut keyframes = vec![kf("off", 5.5), kf("exact", 5.0)];
            assert!(
                delete_keyframe_at_time(&mut keyframes, 5.0, epsilon),
                "epsilon {epsilon} -> exact only"
            );
            assert_eq!(ids(&keyframes), vec!["off"], "epsilon {epsilon}");
        }
        // `-0.0` epsilon is likewise exact-only.
        let mut neg_eps = vec![kf("off", 5.5), kf("exact", 5.0)];
        assert!(delete_keyframe_at_time(&mut neg_eps, 5.0, -0.0));
        assert_eq!(ids(&neg_eps), vec!["off"]);

        // Invalid epsilon with no exact hit: `false`, untouched.
        let mut off_only = vec![kf("off", 5.5)];
        let before_off = off_only.clone();
        assert!(!delete_keyframe_at_time(&mut off_only, 5.0, f64::INFINITY));
        assert_eq!(off_only, before_off);

        // Invalid query: `false`, untouched — even with a wide
        // epsilon and a `0.0` keyframe present.
        let mut keyframes = vec![kf("zero", 0.0), kf("five", 5.0)];
        let before = keyframes.clone();
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0] {
            assert!(
                !delete_keyframe_at_time(&mut keyframes, bad, 10.0),
                "query {bad}"
            );
        }
        assert_eq!(keyframes, before, "invalid query -> untouched");

        // Empty vec: `false`.
        let mut empty: Vec<model::Keyframe> = Vec::new();
        assert!(!delete_keyframe_at_time(&mut empty, 0.0, 1.0));
        assert!(empty.is_empty());

        // Invalid stored times are skipped, not coerced to `0.0`: a
        // genuine later `0.0` is removed and the invalid entries
        // before it stay.
        let mut dirty = vec![
            kf("nan", f64::NAN),
            kf("neg", -2.0),
            kf("inf", f64::INFINITY),
            kf("neg-inf", f64::NEG_INFINITY),
            kf("zero", 0.0),
            kf("five", 5.0),
        ];
        assert!(delete_keyframe_at_time(&mut dirty, 0.0, 0.0));
        assert_eq!(ids(&dirty), vec!["nan", "neg", "inf", "neg-inf", "five"]);

        // With no genuine exact hit, invalid entries cannot
        // spuriously match a query at `0.0`.
        let mut no_zero = vec![
            kf("nan", f64::NAN),
            kf("neg", -1.0),
            kf("inf", f64::INFINITY),
            kf("five", 5.0),
        ];
        assert!(!delete_keyframe_at_time(&mut no_zero, 0.0, 0.0));
        assert_eq!(ids(&no_zero), vec!["nan", "neg", "inf", "five"]);
    }

    #[test]
    fn delete_keyframes_in_range_half_open_counts_and_edges() {
        let kf = |id: &str, time: f64| {
            model_keyframe(id, time, "position.x", serde_json::json!(0.0), "linear")
        };
        let ids = |keyframes: &[model::Keyframe]| -> Vec<String> {
            keyframes
                .iter()
                .map(|keyframe| keyframe.id.clone())
                .collect()
        };
        // Indices 0..=5 at times 0, 2, 5, 5, 9, 12.
        let source = vec![
            kf("a", 0.0),
            kf("b", 2.0),
            kf("c-first", 5.0),
            kf("c-second", 5.0),
            kf("d", 9.0),
            kf("e", 12.0),
        ];

        // Half-open `[2, 9)`: start inclusive, end exclusive, both
        // duplicates at 5.0 go; survivors keep their order.
        let mut keyframes = source.clone();
        assert_eq!(delete_keyframes_in_range(&mut keyframes, 2.0, 9.0), 3);
        assert_eq!(ids(&keyframes), vec!["a", "d", "e"]);

        // A keyframe exactly at `end` is retained (`[0, 12)` keeps 12).
        let mut end_at = source.clone();
        assert_eq!(delete_keyframes_in_range(&mut end_at, 0.0, 12.0), 5);
        assert_eq!(ids(&end_at), vec!["e"]);

        // Empty and swapped ranges remove nothing, vec untouched.
        let mut keep = source.clone();
        assert_eq!(delete_keyframes_in_range(&mut keep, 5.0, 5.0), 0, "empty range");
        assert_eq!(keep, source, "empty range -> untouched");
        assert_eq!(
            delete_keyframes_in_range(&mut keep, 9.0, 2.0),
            0,
            "swapped range"
        );
        assert_eq!(keep, source, "swapped range -> untouched");
        assert_eq!(delete_keyframes_in_range(&mut keep, 0.0, 0.0), 0);
        assert_eq!(keep, source);

        // A gap range (5.0 itself excluded) and a past-the-end range
        // remove nothing.
        assert_eq!(delete_keyframes_in_range(&mut keep, 3.0, 5.0), 0);
        assert_eq!(keep, source);
        assert_eq!(delete_keyframes_in_range(&mut keep, 13.0, 99.0), 0);
        assert_eq!(keep, source);

        // A range covering everything removes all valid entries.
        let mut all = source.clone();
        assert_eq!(delete_keyframes_in_range(&mut all, 0.0, 13.0), 6);
        assert!(all.is_empty(), "covering range empties the vec");

        // `-0.0` bounds are valid and normalize to `0.0`: stored
        // `-0.0`/`0.0` are at the inclusive start, `2.0` is the
        // exclusive end.
        let mut neg_zero = vec![kf("neg-zero", -0.0), kf("zero", 0.0), kf("two", 2.0)];
        assert_eq!(delete_keyframes_in_range(&mut neg_zero, -0.0, 2.0), 2);
        assert_eq!(ids(&neg_zero), vec!["two"]);

        // Unsorted slice: removals at any position, survivors keep
        // slice order.
        let mut unsorted = vec![
            kf("nine", 9.0),
            kf("two", 2.0),
            kf("five", 5.0),
            kf("zero", 0.0),
        ];
        assert_eq!(delete_keyframes_in_range(&mut unsorted, 2.0, 6.0), 2);
        assert_eq!(ids(&unsorted), vec!["nine", "zero"]);
    }

    #[test]
    fn delete_keyframes_in_range_invalid_bounds_and_stored_times() {
        let kf = |id: &str, time: f64| {
            model_keyframe(id, time, "position.x", serde_json::json!(0.0), "linear")
        };
        let ids = |keyframes: &[model::Keyframe]| -> Vec<String> {
            keyframes
                .iter()
                .map(|keyframe| keyframe.id.clone())
                .collect()
        };

        // Any invalid bound (either side): `0` removed, vec
        // untouched — never sanitized to `0.0` or to "the end".
        let mut keyframes = vec![kf("zero", 0.0), kf("five", 5.0)];
        let before = keyframes.clone();
        let cases: &[(f64, f64)] = &[
            (f64::NAN, 9.0),
            (0.0, f64::NAN),
            (f64::NAN, f64::NAN),
            (0.0, f64::INFINITY),
            (f64::NEG_INFINITY, 9.0),
            (0.0, f64::NEG_INFINITY),
            (-1.0, 9.0),
            (0.0, -1.0),
        ];
        for &(start, end) in cases {
            assert_eq!(
                delete_keyframes_in_range(&mut keyframes, start, end),
                0,
                "[{start}, {end}) invalid bounds -> 0"
            );
            assert_eq!(keyframes, before, "[{start}, {end}) untouched");
        }

        // Invalid stored times are retained (in range or not), never
        // coerced to `0.0`: even a range starting at `0.0` leaves
        // them, while the valid `0.0`/`5.0` entries are removed.
        let mut dirty = vec![
            kf("nan", f64::NAN),
            kf("neg", -2.0),
            kf("zero", 0.0),
            kf("inf", f64::INFINITY),
            kf("five", 5.0),
            kf("neg-inf", f64::NEG_INFINITY),
        ];
        assert_eq!(delete_keyframes_in_range(&mut dirty, 0.0, 10.0), 2);
        assert_eq!(ids(&dirty), vec!["nan", "neg", "inf", "neg-inf"]);

        // Empty vec: `0`.
        let mut empty: Vec<model::Keyframe> = Vec::new();
        assert_eq!(delete_keyframes_in_range(&mut empty, 0.0, 10.0), 0);
        assert!(empty.is_empty());
    }

    // -- model-keyframe time ordering (T1932) -------------------------------

    #[test]
    fn sort_model_keyframes_by_time_shuffled_nan_and_infinities_last_stable() {
        let kf = |id: &str, time: f64, property: &str| {
            model_keyframe(id, time, property, serde_json::json!(0.0), "linear")
        };
        // Shuffled finite times, a finite negative, equal times at 5.0
        // whose properties ("volume" before "position.x") would swap
        // under a property tie-break, and interleaved non-finite times.
        let mut keyframes = vec![
            kf("late", 9.0, "opacity"),
            kf("tie-first", 5.0, "volume"),
            kf("nan-first", f64::NAN, "opacity"),
            kf("early", 1.0, "position.x"),
            kf("tie-second", 5.0, "position.x"),
            kf("neg-inf", f64::NEG_INFINITY, "position.y"),
            kf("middle", 2.0, "scale.x"),
            kf("pos-inf", f64::INFINITY, "volume"),
            kf("nan-second", f64::NAN, "scale.y"),
            kf("negative", -2.0, "rotation"),
        ];
        assert!(!keyframes_are_sorted(&keyframes), "shuffled input");

        sort_model_keyframes_by_time(&mut keyframes);

        let ids: Vec<String> = keyframes.iter().map(|keyframe| keyframe.id.clone()).collect();
        assert_eq!(
            ids,
            vec![
                "negative",     // finite -2.0 keeps its value, sorts first
                "early",        // 1.0
                "middle",       // 2.0
                "tie-first",    // 5.0: original order kept (stable, no
                "tie-second",   //      property tie-break)
                "late",         // 9.0
                "nan-first",    // non-finite -> +inf key, original order
                "neg-inf",      //      among themselves
                "pos-inf",
                "nan-second",
            ]
        );
        assert!(keyframes_are_sorted(&keyframes), "sorted after sort");
        // Sorting only reorders: stored times are never rewritten.
        let nan_first = keyframes
            .iter()
            .find(|keyframe| keyframe.id == "nan-first")
            .expect("nan-first present");
        assert!(nan_first.time.is_nan(), "stored NaN time untouched");

        // Idempotent: a second sort of the sorted vec changes nothing.
        sort_model_keyframes_by_time(&mut keyframes);
        let ids_again: Vec<String> =
            keyframes.iter().map(|keyframe| keyframe.id.clone()).collect();
        assert_eq!(ids_again, ids);
    }

    #[test]
    fn sort_model_keyframes_by_time_equal_and_zero_times_keep_original_order() {
        let kf = |id: &str, time: f64| {
            model_keyframe(id, time, "position.x", serde_json::json!(0.0), "linear")
        };
        // -0.0 and 0.0 are equal sanitized keys, as are exact
        // duplicates, already in input order here; the sort must be a
        // stable no-op on the id order.
        let mut keyframes = vec![
            kf("neg-zero", -0.0),
            kf("zero", 0.0),
            kf("dup-first", 3.0),
            kf("dup-second", 3.0),
            kf("dup-third", 3.0),
        ];
        assert!(keyframes_are_sorted(&keyframes));
        sort_model_keyframes_by_time(&mut keyframes);
        let ids: Vec<&str> = keyframes.iter().map(|keyframe| keyframe.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["neg-zero", "zero", "dup-first", "dup-second", "dup-third"]
        );

        // Empty and single-entry vecs sort (and are reported sorted)
        // without panicking, even with a non-finite single time.
        let mut empty: Vec<model::Keyframe> = Vec::new();
        sort_model_keyframes_by_time(&mut empty);
        assert!(empty.is_empty() && keyframes_are_sorted(&empty));
        let mut single = vec![kf("only-nan", f64::NAN)];
        sort_model_keyframes_by_time(&mut single);
        assert_eq!(single.len(), 1);
        assert!(keyframes_are_sorted(&single));
    }

    #[test]
    fn keyframes_are_sorted_uses_sanitized_non_decreasing_times() {
        let kf = |id: &str, time: f64| {
            model_keyframe(id, time, "position.x", serde_json::json!(0.0), "linear")
        };
        let cases: &[(&[f64], bool)] = &[
            (&[], true),                              // empty
            (&[5.0], true),                          // single
            (&[f64::NAN], true),                     // single non-finite
            (&[0.0, 2.0, 2.0, 9.0], true),           // equal times non-decreasing
            (&[2.0, 1.0], false),                    // decreasing pair
            (&[9.0, 9.0, 1.0], false),               // late decrease
            (&[-2.0, 0.0], true),                    // finite negative kept
            (&[-0.0, 0.0], true),                    // -0.0 == 0.0 keys
            (&[0.0, -0.0], true),                    // either zero order
            (&[5.0, f64::NAN], true),                // NaN sanitized to +inf: last
            (&[f64::NAN, 5.0], false),               // finite after NaN decreases
            (&[5.0, f64::NEG_INFINITY], true),       // -inf also sanitized to +inf
            (&[f64::NEG_INFINITY, 5.0], false),      // -inf key is +inf, not first
            (&[f64::NAN, f64::INFINITY, f64::NEG_INFINITY], true), // all +inf keys
            (&[f64::INFINITY, f64::INFINITY], true), // equal +inf keys
        ];
        for (times, expected) in cases {
            let keyframes: Vec<model::Keyframe> = times
                .iter()
                .enumerate()
                .map(|(index, time)| kf(&format!("k{index}"), *time))
                .collect();
            assert_eq!(keyframes_are_sorted(&keyframes), *expected, "times {times:?}");
        }
    }

    #[test]
    fn set_from_clip_clamps_selection_and_selection_getters_are_safe() {
        // Seed rows (sorted locals 0.5, 1.0, 2.0) with a stale
        // selection past the end: clamped to the last row, not cleared.
        let mut state = KeyframesPanelState {
            selected_row_index: Some(5),
            ..Default::default()
        };
        state.set_from_clip(10.0, 4.0, &[2.0, 0.5, 1.0]);
        assert_eq!(state.clip_start_sec, 10.0);
        assert_eq!(state.clip_duration_sec, 4.0);
        assert_eq!(state.clip_rows.len(), 3);
        assert_eq!(state.selected_row_index, Some(2));
        assert_eq!(state.selected_row(), Some(&KeyframeRow::new(2.0, 12.0, 0)));
        assert_eq!(state.selected_row_timeline_sec(), Some(12.0));
        assert_eq!(state.selected_row_clip_local_sec(), Some(2.0));

        // Clicking a row selects it and yields its seek target.
        assert_eq!(state.click_clip_row(0), Some(10.5));
        assert_eq!(state.selected_row_index, Some(0));
        assert_eq!(state.seek_target_for_clip_row(1), Some(11.0));
        assert_eq!(state.selected_row_index, Some(0), "peek does not reselect");
        // Out-of-bounds click clears the selection.
        assert_eq!(state.click_clip_row(99), None);
        assert_eq!(state.selected_row_index, None);
        assert_eq!(state.selected_row(), None);
        assert_eq!(state.selected_row_timeline_sec(), None);

        // Empty clip: selection cleared, getters yield None.
        state.selected_row_index = Some(0);
        state.set_from_clip(10.0, 4.0, &[]);
        assert!(state.clip_rows.is_empty());
        assert_eq!(state.selected_row_index, None);
        assert_eq!(state.selected_row_timeline_sec(), None);
        assert_eq!(state.click_clip_row(0), None);
    }

    #[test]
    fn delete_clip_row_at_uses_original_index_and_adjusts_selection() {
        // Raw vec deliberately unsorted: sorted row positions do not
        // match raw storage positions (row.index does).
        let mut secs = vec![2.0, 0.5, 1.0];
        let mut state = KeyframesPanelState::default();
        state.set_from_clip(10.0, 4.0, &secs);
        // pos 0 -> raw idx 1 (0.5); pos 1 -> raw idx 2 (1.0);
        // pos 2 -> raw idx 0 (2.0).
        assert_eq!(state.click_clip_row(2), Some(12.0));

        // Delete row pos 0 (local 0.5): raw entry idx 1 removed; the
        // selection (after it) shifts down one sorted position.
        assert_eq!(state.delete_clip_row_at(&mut secs, 0), Some(0.5));
        assert_eq!(secs, vec![2.0, 1.0]);
        assert_eq!(
            state.clip_rows,
            vec![KeyframeRow::new(1.0, 11.0, 1), KeyframeRow::new(2.0, 12.0, 0)]
        );
        assert_eq!(state.selected_row_index, Some(1));
        assert_eq!(state.selected_row_timeline_sec(), Some(12.0));

        // Delete the selected last row: selection clamps to new last.
        assert_eq!(state.delete_clip_row_at(&mut secs, 1), Some(2.0));
        assert_eq!(secs, vec![1.0]);
        assert_eq!(state.selected_row_index, Some(0));
        assert_eq!(state.selected_row_clip_local_sec(), Some(1.0));

        // Out of bounds: nothing removed, selection untouched.
        assert_eq!(state.delete_clip_row_at(&mut secs, 99), None);
        assert_eq!(secs, vec![1.0]);
        assert_eq!(state.selected_row_index, Some(0));

        // Delete the only row: selection clears.
        assert_eq!(state.delete_clip_row_at(&mut secs, 0), Some(1.0));
        assert!(secs.is_empty());
        assert_eq!(state.selected_row_index, None);
        assert_eq!(state.selected_row_timeline_sec(), None);
    }

    #[test]
    fn add_clip_keyframe_at_inserts_selects_and_dedupes() {
        let mut secs = vec![0.5, 2.0];
        let mut state = KeyframesPanelState::default();
        state.set_from_clip(10.0, 4.0, &secs);

        assert_eq!(state.add_clip_keyframe_at(&mut secs, 1.0), Some(1.0));
        assert_eq!(secs, vec![0.5, 1.0, 2.0]);
        assert_eq!(state.selected_row_index, Some(1), "inserted row selected");
        assert_eq!(state.selected_row_timeline_sec(), Some(11.0));

        // Duplicate within eps: rejected, selection unchanged.
        assert_eq!(state.add_clip_keyframe_at(&mut secs, 1.00005), None);
        assert_eq!(secs, vec![0.5, 1.0, 2.0]);
        assert_eq!(state.selected_row_index, Some(1));
    }

    #[test]
    fn sync_from_clip_clears_bridge_rows() {
        let mut state = KeyframesPanelState::default();
        state.set_from_clip(10.0, 4.0, &[0.5, 1.0]);
        state.click_clip_row(1);
        assert_eq!(state.clip_rows.len(), 2);
        state.sync_from_clip(&sample_clip());
        assert!(state.clip_rows.is_empty(), "stale bridge rows dropped");
        assert_eq!(state.selected_row_index, None);
    }

    #[test]
    fn refresh_clip_rows_picks_up_external_edits_and_clamps() {
        let mut secs = vec![0.5, 1.0];
        let mut state = KeyframesPanelState::default();
        state.set_from_clip(10.0, 4.0, &secs);
        state.selected_row_index = Some(1);
        // External edit (e.g. undo removed the 1.0 keyframe).
        secs.retain(|&sec| sec != 1.0);
        state.refresh_clip_rows(&secs);
        assert_eq!(state.clip_rows, vec![KeyframeRow::new(0.5, 10.5, 0)]);
        assert_eq!(state.selected_row_index, Some(0), "clamped to last row");
    }

    // -- easing curves (T775) --------------------------------------------------

    #[test]
    fn easing_curve_endpoints_are_exact_for_every_curve() {
        assert_eq!(EasingCurve::ALL.len(), 6);
        assert_eq!(EasingCurve::default(), EasingCurve::Linear);
        for curve in EasingCurve::ALL {
            assert_eq!(ease(curve, 0.0), 0.0, "{curve:?} at 0");
            assert_eq!(ease(curve, 1.0), 1.0, "{curve:?} at 1");
            assert_eq!(curve.ease(0.0), 0.0, "{curve:?} method at 0");
            assert_eq!(curve.ease(1.0), 1.0, "{curve:?} method at 1");
        }
    }

    #[test]
    fn easing_curve_midpoints_match_the_formulas() {
        // All inputs/outputs are exact binary fractions.
        assert_eq!(ease(EasingCurve::Linear, 0.5), 0.5);
        assert_eq!(ease(EasingCurve::SmoothStep, 0.5), 0.5);
        assert_eq!(ease(EasingCurve::EaseInQuad, 0.5), 0.25);
        assert_eq!(ease(EasingCurve::EaseOutQuad, 0.5), 0.75);
        assert_eq!(ease(EasingCurve::EaseInOutCubic, 0.5), 0.5);

        // Quarter points pin the shapes, not just the midpoints.
        assert_eq!(ease(EasingCurve::SmoothStep, 0.25), 0.15625);
        assert_eq!(ease(EasingCurve::EaseInOutCubic, 0.25), 0.0625);
        assert_eq!(ease(EasingCurve::EaseInOutCubic, 0.75), 0.9375);
        assert_eq!(ease(EasingCurve::EaseInQuad, 0.25), 0.0625);
        assert_eq!(ease(EasingCurve::EaseOutQuad, 0.25), 0.4375);
    }

    #[test]
    fn easing_curve_hold_is_a_step_at_one() {
        assert_eq!(ease(EasingCurve::Hold, 0.0), 0.0);
        assert_eq!(ease(EasingCurve::Hold, 0.5), 0.0);
        assert_eq!(ease(EasingCurve::Hold, 0.999), 0.0);
        assert_eq!(ease(EasingCurve::Hold, 1.0), 1.0);
    }

    #[test]
    fn easing_curve_sanitizes_t_clamps_and_non_finite_to_zero() {
        for curve in EasingCurve::ALL {
            assert_eq!(ease(curve, -0.5), 0.0, "{curve:?} below range clamps");
            assert_eq!(ease(curve, f32::NAN), 0.0, "{curve:?} NaN -> 0");
            assert_eq!(
                ease(curve, f32::NEG_INFINITY),
                0.0,
                "{curve:?} -inf -> 0"
            );
            // Non-finite -> 0 takes precedence over clamping: +inf
            // eases from the start, it does not clamp to the end.
            assert_eq!(
                ease(curve, f32::INFINITY),
                0.0,
                "{curve:?} +inf sanitizes to 0, not clamped to 1"
            );
        }
        // Finite past-the-end clamps to the exact end.
        assert_eq!(ease(EasingCurve::Linear, 2.0), 1.0);
        assert_eq!(ease(EasingCurve::Hold, 2.0), 1.0);
    }

    #[test]
    fn easing_curve_interpolation_mapping_is_lossy_except_hold() {
        // Interpolation -> curve is exact.
        assert_eq!(
            EasingCurve::from_interpolation(Interpolation::Linear),
            EasingCurve::Linear
        );
        assert_eq!(
            EasingCurve::from_interpolation(Interpolation::Hold),
            EasingCurve::Hold
        );
        assert_eq!(
            Interpolation::Linear.to_easing_curve(),
            EasingCurve::Linear
        );
        assert_eq!(Interpolation::Hold.to_easing_curve(), EasingCurve::Hold);

        // Curve -> interpolation: Hold survives, everything else
        // collapses to Linear (the model only writes linear/hold).
        assert_eq!(EasingCurve::Hold.to_interpolation(), Interpolation::Hold);
        for curve in [
            EasingCurve::Linear,
            EasingCurve::SmoothStep,
            EasingCurve::EaseInQuad,
            EasingCurve::EaseOutQuad,
            EasingCurve::EaseInOutCubic,
        ] {
            assert_eq!(
                curve.to_interpolation(),
                Interpolation::Linear,
                "{curve:?} collapses to Linear in the model"
            );
            assert_eq!(Interpolation::from_easing_curve(curve), Interpolation::Linear);
        }
        assert_eq!(
            Interpolation::from_easing_curve(EasingCurve::Hold),
            Interpolation::Hold
        );
        // Round trip back to a curve loses the non-linear identity.
        assert_eq!(
            EasingCurve::from_interpolation(EasingCurve::EaseInQuad.to_interpolation()),
            EasingCurve::Linear
        );
    }

    #[test]
    fn next_easing_cycles_through_all_variants_and_returns_to_start() {
        // Declaration/display order is exactly EasingCurve::ALL, and
        // cycling ALL.len() steps from any start returns to it.
        assert_eq!(EasingCurve::ALL, [
            EasingCurve::Linear,
            EasingCurve::SmoothStep,
            EasingCurve::EaseInQuad,
            EasingCurve::EaseOutQuad,
            EasingCurve::EaseInOutCubic,
            EasingCurve::Hold,
        ]);
        let mut visited = Vec::new();
        let mut curve = EasingCurve::Linear;
        for _ in 0..EasingCurve::ALL.len() {
            visited.push(curve);
            curve = next_easing(curve);
        }
        assert_eq!(visited.as_slice(), &EasingCurve::ALL);
        assert_eq!(curve, EasingCurve::Linear, "full cycle returns to start");
        // Adjacency and wrap-around at the declaration boundary.
        assert_eq!(next_easing(EasingCurve::Linear), EasingCurve::SmoothStep);
        assert_eq!(next_easing(EasingCurve::SmoothStep), EasingCurve::EaseInQuad);
        assert_eq!(next_easing(EasingCurve::EaseInQuad), EasingCurve::EaseOutQuad);
        assert_eq!(
            next_easing(EasingCurve::EaseOutQuad),
            EasingCurve::EaseInOutCubic
        );
        assert_eq!(next_easing(EasingCurve::EaseInOutCubic), EasingCurve::Hold);
        assert_eq!(next_easing(EasingCurve::Hold), EasingCurve::Linear);
    }

    #[test]
    fn prev_easing_is_inverse_of_next_easing_and_wraps() {
        for curve in EasingCurve::ALL {
            assert_eq!(prev_easing(next_easing(curve)), curve, "{curve:?} via next");
            assert_eq!(next_easing(prev_easing(curve)), curve, "{curve:?} via prev");
        }
        assert_eq!(prev_easing(EasingCurve::Linear), EasingCurve::Hold);
        assert_eq!(prev_easing(EasingCurve::Hold), EasingCurve::EaseInOutCubic);
        // Cycling backwards ALL.len() steps also returns to the start.
        let mut curve = EasingCurve::Linear;
        for _ in 0..EasingCurve::ALL.len() {
            curve = prev_easing(curve);
        }
        assert_eq!(curve, EasingCurve::Linear);
    }

    #[test]
    fn easing_label_reuses_easing_curve_label_strings() {
        for curve in EasingCurve::ALL {
            assert_eq!(easing_label(curve), curve.label(), "{curve:?}");
        }
        assert_eq!(easing_label(EasingCurve::Linear), "Linear");
        assert_eq!(easing_label(EasingCurve::SmoothStep), "SmoothStep");
        assert_eq!(easing_label(EasingCurve::EaseInQuad), "EaseInQuad");
        assert_eq!(easing_label(EasingCurve::EaseOutQuad), "EaseOutQuad");
        assert_eq!(easing_label(EasingCurve::EaseInOutCubic), "EaseInOutCubic");
        assert_eq!(easing_label(EasingCurve::Hold), "Hold");
    }

    #[test]
    fn interpolate_value_blends_endpoints_and_sanitizes() {
        assert_eq!(interpolate_value(EasingCurve::Linear, 10.0, 20.0, 0.5), 15.0);
        assert_eq!(
            interpolate_value(EasingCurve::EaseInQuad, 10.0, 20.0, 0.5),
            12.5
        );
        assert_eq!(
            interpolate_value(EasingCurve::EaseOutQuad, 10.0, 20.0, 0.5),
            17.5
        );
        // Exact endpoints for every curve, Hold included.
        for curve in EasingCurve::ALL {
            assert_eq!(interpolate_value(curve, 3.0, 7.0, 0.0), 3.0, "{curve:?} t=0");
            assert_eq!(interpolate_value(curve, 3.0, 7.0, 1.0), 7.0, "{curve:?} t=1");
        }
        // Hold: `from` for the whole segment, `to` only at t >= 1.
        assert_eq!(interpolate_value(EasingCurve::Hold, 3.0, 7.0, 0.999), 3.0);
        assert_eq!(EasingCurve::Hold.interpolate_value(3.0, 7.0, 0.5), 3.0);

        // Non-finite endpoints sanitize to 0 independently.
        assert_eq!(
            interpolate_value(EasingCurve::Linear, f32::NAN, 10.0, 0.5),
            5.0
        );
        assert_eq!(
            interpolate_value(EasingCurve::Linear, 10.0, f32::INFINITY, 0.5),
            5.0
        );
        assert_eq!(
            interpolate_value(EasingCurve::Linear, f32::NAN, f32::NAN, 0.5),
            0.0
        );
        // Non-finite t eases as 0 -> the sanitized `from`.
        assert_eq!(
            interpolate_value(EasingCurve::Linear, 4.0, 8.0, f32::NAN),
            4.0
        );
    }

    #[test]
    fn value_at_segments_boundaries_and_property_filter() {
        // Deliberately unsorted; volume is a separate single-key channel.
        let keys = vec![
            view(2.0, "opacity", 10.0),
            view(0.0, "opacity", 0.0),
            view(1.0, "volume", 99.0),
            view(4.0, "opacity", 20.0),
        ];
        // Before first / at first / at last / after last.
        assert_eq!(value_at(&keys, KeyframeProperty::Opacity, -1.0, EasingCurve::Linear), Some(0.0));
        assert_eq!(value_at(&keys, KeyframeProperty::Opacity, 0.0, EasingCurve::Linear), Some(0.0));
        assert_eq!(value_at(&keys, KeyframeProperty::Opacity, 2.0, EasingCurve::Linear), Some(10.0));
        assert_eq!(value_at(&keys, KeyframeProperty::Opacity, 4.0, EasingCurve::Linear), Some(20.0));
        assert_eq!(value_at(&keys, KeyframeProperty::Opacity, 99.0, EasingCurve::Linear), Some(20.0));

        // Segment midpoints under different curves (input order intact).
        assert_eq!(value_at(&keys, KeyframeProperty::Opacity, 1.0, EasingCurve::Linear), Some(5.0));
        assert_eq!(value_at(&keys, KeyframeProperty::Opacity, 3.0, EasingCurve::Linear), Some(15.0));
        assert_eq!(
            value_at(&keys, KeyframeProperty::Opacity, 1.0, EasingCurve::EaseInQuad),
            Some(2.5)
        );
        assert_eq!(
            value_at(&keys, KeyframeProperty::Opacity, 3.0, EasingCurve::EaseInQuad),
            Some(12.5)
        );
        assert_eq!(
            value_at(&keys, KeyframeProperty::Opacity, 1.0, EasingCurve::SmoothStep),
            Some(5.0)
        );

        // Hold keeps the previous key's value until the next key.
        assert_eq!(value_at(&keys, KeyframeProperty::Opacity, 1.0, EasingCurve::Hold), Some(0.0));
        assert_eq!(value_at(&keys, KeyframeProperty::Opacity, 1.999, EasingCurve::Hold), Some(0.0));
        assert_eq!(value_at(&keys, KeyframeProperty::Opacity, 3.5, EasingCurve::Hold), Some(10.0));

        // Property filter: volume has a single key (its value everywhere);
        // a property with no keys is None.
        assert_eq!(value_at(&keys, KeyframeProperty::Volume, 0.0, EasingCurve::Linear), Some(99.0));
        assert_eq!(value_at(&keys, KeyframeProperty::Volume, 100.0, EasingCurve::Linear), Some(99.0));
        assert_eq!(value_at(&keys, KeyframeProperty::PositionX, 1.0, EasingCurve::Linear), None);

        // Non-finite query sanitizes to t=0 -> first value.
        assert_eq!(
            value_at(&keys, KeyframeProperty::Opacity, f64::NAN, EasingCurve::Linear),
            Some(0.0)
        );
        // value_at sorts a copy: the caller's slice is untouched.
        assert_eq!(keys[0], view(2.0, "opacity", 10.0));
    }

    #[test]
    fn value_at_empty_and_single_keyframes() {
        assert_eq!(
            value_at(&[], KeyframeProperty::Opacity, 0.0, EasingCurve::Linear),
            None
        );
        let single = vec![view(1.5, "opacity", 0.25)];
        for at in [-10.0, 1.5, 42.0] {
            assert_eq!(
                value_at(&single, KeyframeProperty::Opacity, at, EasingCurve::EaseInOutCubic),
                Some(0.25),
                "single key answers at {at}"
            );
        }
        assert_eq!(
            value_at(&single, KeyframeProperty::Volume, 1.5, EasingCurve::Linear),
            None,
            "different property on a non-empty list is still None"
        );
    }

    #[test]
    fn value_at_scale_reads_primary_channel_only() {
        // Scale evaluates its primary "scale.x" channel; "scale.y" keys
        // are a separate scalar the engine reads independently.
        let keys = vec![
            view(0.0, "scale.x", 1.0),
            view(0.0, "scale.y", 100.0),
            view(2.0, "scale.x", 3.0),
            view(2.0, "scale.y", 200.0),
        ];
        assert_eq!(
            value_at(&keys, KeyframeProperty::Scale, 1.0, EasingCurve::Linear),
            Some(2.0),
            "midpoint of scale.x 1->3, scale.y ignored"
        );
    }

    #[test]
    fn panel_chosen_curve_and_interpolation_setters_stay_in_sync() {
        let mut state = KeyframesPanelState::default();
        assert_eq!(state.chosen_curve, EasingCurve::Linear);
        assert_eq!(state.interpolation, Interpolation::Linear);

        // Curve -> interpolation: only Hold carries over (lossy).
        state.set_chosen_curve(EasingCurve::SmoothStep);
        assert_eq!(state.chosen_curve, EasingCurve::SmoothStep);
        assert_eq!(state.interpolation, Interpolation::Linear);
        state.set_chosen_curve(EasingCurve::EaseInQuad);
        assert_eq!(state.chosen_curve, EasingCurve::EaseInQuad);
        assert_eq!(state.interpolation, Interpolation::Linear);
        state.set_chosen_curve(EasingCurve::Hold);
        assert_eq!(state.chosen_curve, EasingCurve::Hold);
        assert_eq!(state.interpolation, Interpolation::Hold);

        // Interpolation -> curve: Linear resets any curve to Linear.
        state.set_interpolation(Interpolation::Linear);
        assert_eq!(state.chosen_curve, EasingCurve::Linear);
        assert_eq!(state.interpolation, Interpolation::Linear);
        state.set_chosen_curve(EasingCurve::EaseOutQuad);
        state.set_interpolation(Interpolation::Linear);
        assert_eq!(
            state.chosen_curve,
            EasingCurve::Linear,
            "setting Linear resets a non-linear curve"
        );
        state.set_interpolation(Interpolation::Hold);
        assert_eq!(state.chosen_curve, EasingCurve::Hold);
        assert_eq!(state.interpolation, Interpolation::Hold);

        // A clip re-seed keeps both choices.
        state.set_chosen_curve(EasingCurve::SmoothStep);
        state.sync_from_clip(&sample_clip());
        assert_eq!(state.chosen_curve, EasingCurve::SmoothStep);
        assert_eq!(state.interpolation, Interpolation::Linear);
    }

    // -- lane unification: derived secs (T1204) ------------------------------

    #[test]
    fn derived_keyframe_secs_unions_lanes_sorts_dedupes_and_drops_invalid() {
        let lanes = vec![
            view(2.0, "opacity", 0.5),
            view(0.5, "volume", 0.6),
            view(1.0, "opacity", 0.9),
            view(1.0, "position.x", 10.0),
            view(2.0, "scale.x", 1.0),
            view(-1.0, "opacity", 0.0),
            view(f64::NAN, "opacity", 0.0),
            view(f64::INFINITY, "opacity", 0.0),
            view(99.0, "volume", 1.0),
            view(-0.0, "volume", 0.0),
            view(0.5, "opacity", 0.1),
        ];
        let original = lanes.clone();
        assert_eq!(
            derived_keyframe_secs(&lanes),
            vec![0.0, 0.5, 1.0, 2.0, 99.0],
            "union across lanes, sorted, deduped; negative/non-finite dropped, \
             past-duration kept (painters filter)"
        );
        // NaN-aware input-preservation check: derived `PartialEq` on
        // `KeyframeView` compares `at_sec` with `==`, and `NaN != NaN`,
        // so `assert_eq!(lanes, original)` fails even for an untouched
        // clone. `to_bits` keeps the NaN lane (and the `-0.0` lane's
        // sign) honestly comparable.
        assert_eq!(lanes.len(), original.len());
        assert!(
            lanes.iter().zip(&original).all(|(view, expected)| {
                view.id == expected.id
                    && view.property == expected.property
                    && view.value == expected.value
                    && view.at_sec.to_bits() == expected.at_sec.to_bits()
            }),
            "projection does not mutate its input"
        );
        assert!(derived_keyframe_secs(&[]).is_empty());
    }

    #[test]
    fn derived_keyframe_secs_from_model_matches_views_projection() {
        let mut clip = sample_clip();
        clip.keyframes = vec![
            model_keyframe("b", 2.0, "volume", serde_json::json!(0.6), "linear"),
            // Non-numeric lane values still contribute their times.
            model_keyframe("a", 1.0, "opacity", serde_json::json!("#ff0000"), "linear"),
            model_keyframe("c", 1.0, "position.x", serde_json::json!(3.0), "linear"),
            model_keyframe("d", f64::NAN, "opacity", serde_json::json!(0.0), "linear"),
            model_keyframe("e", -2.0, "opacity", serde_json::json!(0.0), "linear"),
        ];
        let model_secs = derived_keyframe_secs_from_model(&clip.keyframes);
        assert_eq!(model_secs, vec![1.0, 2.0]);
        assert_eq!(model_secs, derived_keyframe_secs(&views_from_clip(&clip)));
        assert!(
            derived_keyframe_secs_from_model(&[]).is_empty(),
            "no lanes, no secs"
        );
    }

    #[test]
    fn lane_properties_first_appearance_and_lane_value_at_any_property() {
        let mut clip = sample_clip();
        clip.keyframes = vec![
            model_keyframe("v2", 2.0, "volume", serde_json::json!(0.6), "linear"),
            model_keyframe("o1", 0.0, "opacity", serde_json::json!(0.0), "linear"),
            model_keyframe("v1", 0.0, "volume", serde_json::json!(0.2), "linear"),
            model_keyframe("r1", 0.0, "rotation", serde_json::json!(0.0), "linear"),
            model_keyframe("r2", 4.0, "rotation", serde_json::json!(90.0), "linear"),
        ];
        // Model slice order: first appearance wins, duplicates removed.
        assert_eq!(
            lane_properties(&clip.keyframes),
            vec![
                "volume".to_string(),
                "opacity".to_string(),
                "rotation".to_string()
            ]
        );
        let views = views_from_clip(&clip);
        // Views are sorted by (time, property) first, so their
        // first-appearance order is the sorted lanes' order.
        assert_eq!(
            lane_properties_from_views(&views),
            vec![
                "opacity".to_string(),
                "rotation".to_string(),
                "volume".to_string()
            ]
        );

        // Arbitrary (panel-unaddable) lane interpolates; endpoints clamp.
        assert_eq!(
            lane_value_at(&views, "rotation", 2.0, EasingCurve::Linear),
            Some(45.0)
        );
        assert_eq!(
            lane_value_at(&views, "rotation", -10.0, EasingCurve::Linear),
            Some(0.0)
        );
        assert_eq!(
            lane_value_at(&views, "rotation", 99.0, EasingCurve::Linear),
            Some(90.0)
        );
        assert_eq!(
            lane_value_at(&views, "rotation", 3.9, EasingCurve::Hold),
            Some(0.0),
            "Hold keeps the previous key's value"
        );
        assert_eq!(lane_value_at(&views, "opacity", 1.0, EasingCurve::Linear), Some(0.0));
        assert_eq!(lane_value_at(&views, "missing", 1.0, EasingCurve::Linear), None);
        assert_eq!(lane_value_at(&[], "opacity", 1.0, EasingCurve::Linear), None);
    }

    // -- model-lane evaluation (T2002) ----------------------------------------

    #[test]
    fn model_lane_value_at_per_predecessor_easing_and_endpoints_unsorted_input() {
        // Deliberately unsorted slice order; evaluation sorts a copy.
        let keyframes = vec![
            model_keyframe("op-2", 5.0, "opacity", serde_json::json!(20.0), "linear"),
            model_keyframe("op-0", 1.0, "opacity", serde_json::json!(0.0), "linear"),
            model_keyframe("vol-1", 2.0, "volume", serde_json::json!(100.0), "linear"),
            model_keyframe("op-1", 3.0, "opacity", serde_json::json!(10.0), "hold"),
            model_keyframe("vol-0", 0.0, "volume", serde_json::json!(0.0), "ease-in-out"),
        ];
        let before = keyframes.clone();

        // Before/at the first opacity key (t=1) and at/after the last
        // (t=5) the endpoint values answer.
        assert_eq!(model_lane_value_at(&keyframes, "opacity", 0.0), Some(0.0));
        assert_eq!(model_lane_value_at(&keyframes, "opacity", 1.0), Some(0.0));
        assert_eq!(model_lane_value_at(&keyframes, "opacity", 5.0), Some(20.0));
        assert_eq!(model_lane_value_at(&keyframes, "opacity", 99.0), Some(20.0));
        // Segment 1..3 is governed by the t=1 key's "linear" easing.
        assert_eq!(model_lane_value_at(&keyframes, "opacity", 2.0), Some(5.0));
        // Segment 3..5 is governed by the t=3 key's "hold" easing: the
        // t=3 value answers for the whole segment, jumping at t=5.
        assert_eq!(model_lane_value_at(&keyframes, "opacity", 3.0), Some(10.0));
        assert_eq!(model_lane_value_at(&keyframes, "opacity", 4.0), Some(10.0));
        assert_eq!(model_lane_value_at(&keyframes, "opacity", 4.5), Some(10.0));
        // A wider model easing the panel cannot name ("ease-in-out")
        // falls back to linear (documented panel lossiness): midpoint.
        assert_eq!(model_lane_value_at(&keyframes, "volume", 1.0), Some(50.0));

        // The input slice is never mutated or reordered.
        assert_eq!(keyframes, before);
    }

    #[test]
    fn model_lane_value_at_trims_property_and_skips_non_numeric_and_invalid_times() {
        let keyframes = vec![
            // Invalid stored times first: skipped, never coerced to 0.0
            // (either would otherwise answer the t=0 query).
            model_keyframe("bad-nan", f64::NAN, "opacity", serde_json::json!(999.0), "linear"),
            model_keyframe("bad-neg", -1.0, "opacity", serde_json::json!(-999.0), "linear"),
            model_keyframe("a", 0.0, "  opacity", serde_json::json!(0.0), "linear"),
            // Non-numeric values skip their key entirely (no 0.0
            // coercion, no segment anchor): the 0..2 segment bridges
            // straight from "a" to "c" even though this key says "hold".
            model_keyframe(
                "b-skip",
                1.0,
                "opacity",
                Value::String("0.5".to_string()),
                "hold",
            ),
            model_keyframe("c", 2.0, "opacity ", serde_json::json!(100.0), "linear"),
            model_keyframe("other", 2.0, "volume", serde_json::json!(999.0), "linear"),
            model_keyframe("d-skip", 3.0, "opacity", Value::Bool(true), "hold"),
            model_keyframe("e-skip", 4.0, "opacity", Value::Null, "linear"),
        ];

        // Trim compare on both sides: padded stored properties match a
        // padded query; the match stays case-sensitive.
        assert_eq!(model_lane_value_at(&keyframes, "  opacity  ", 0.0), Some(0.0));
        assert_eq!(model_lane_value_at(&keyframes, "opacity", 1.0), Some(50.0));
        assert_eq!(model_lane_value_at(&keyframes, "opacity", 2.0), Some(100.0));
        // After the last *numeric* key the last numeric value answers;
        // the skipped t=3/t=4 keys do not extend or alter the lane.
        assert_eq!(model_lane_value_at(&keyframes, "opacity", 2.5), Some(100.0));
        assert_eq!(model_lane_value_at(&keyframes, "opacity", 99.0), Some(100.0));
        assert_eq!(model_lane_value_at(&keyframes, "Opacity", 1.0), None);
        assert_eq!(model_lane_value_at(&keyframes, "volume", 1.0), Some(999.0));
    }

    #[test]
    fn model_lane_value_at_none_cases_single_key_and_invalid_query() {
        let keyframes = vec![
            model_keyframe("s", 2.0, "opacity", serde_json::json!(7.0), "linear"),
            model_keyframe("s-skip", 3.0, "opacity", Value::String("x".to_string()), "linear"),
            model_keyframe("v", 0.0, "volume", serde_json::json!(1.0), "linear"),
        ];
        // A single usable key answers its value at every valid time.
        assert_eq!(model_lane_value_at(&keyframes, "opacity", 0.0), Some(7.0));
        assert_eq!(model_lane_value_at(&keyframes, "opacity", 2.0), Some(7.0));
        assert_eq!(model_lane_value_at(&keyframes, "opacity", 99.0), Some(7.0));
        // `-0.0` is a valid query (normalizes to 0.0).
        assert_eq!(model_lane_value_at(&keyframes, "volume", -0.0), Some(1.0));

        assert_eq!(model_lane_value_at(&[], "opacity", 1.0), None, "empty slice");
        assert_eq!(model_lane_value_at(&keyframes, "missing", 1.0), None, "no such lane");
        let only_non_numeric = vec![model_keyframe(
            "n",
            0.0,
            "opacity",
            Value::String("red".to_string()),
            "linear",
        )];
        assert_eq!(
            model_lane_value_at(&only_non_numeric, "opacity", 0.0),
            None,
            "only non-numeric keys"
        );
        let only_invalid_time =
            vec![model_keyframe("i", f64::NAN, "opacity", serde_json::json!(1.0), "linear")];
        assert_eq!(
            model_lane_value_at(&only_invalid_time, "opacity", 0.0),
            None,
            "only invalid-time keys"
        );
        // Invalid queries (non-finite or negative) yield None, even
        // when the lane itself is usable.
        for bad_query in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0] {
            assert_eq!(
                model_lane_value_at(&keyframes, "opacity", bad_query),
                None,
                "query {bad_query}"
            );
        }
    }

    #[test]
    fn model_lane_value_at_duplicate_times_later_slice_entry_wins_at_instant() {
        let keyframes = vec![
            model_keyframe("d0", 0.0, "opacity", serde_json::json!(0.0), "linear"),
            model_keyframe("d1a", 1.0, "opacity", serde_json::json!(10.0), "linear"),
            model_keyframe("d1b", 1.0, "opacity", serde_json::json!(20.0), "linear"),
            model_keyframe("d2", 2.0, "opacity", serde_json::json!(30.0), "linear"),
        ];
        assert_eq!(model_lane_value_at(&keyframes, "opacity", 0.5), Some(5.0));
        // At the duplicated instant the later key in slice order wins,
        // and the following segment starts from it (as lane_value_at).
        assert_eq!(model_lane_value_at(&keyframes, "opacity", 1.0), Some(20.0));
        assert_eq!(model_lane_value_at(&keyframes, "opacity", 1.5), Some(25.0));
        assert_eq!(model_lane_value_at(&keyframes, "opacity", 2.0), Some(30.0));
    }

    // -- keyframe count for property (T2146) ----------------------------------

    #[test]
    fn keyframe_count_for_property_trims_both_sides_case_sensitive_inner_whitespace() {
        let keyframes = vec![
            model_keyframe("a", 0.0, "opacity", serde_json::json!(0.0), "linear"),
            model_keyframe("b", 1.0, "  opacity", serde_json::json!(0.0), "linear"),
            model_keyframe("c", 2.0, "opacity ", serde_json::json!(0.0), "linear"),
            model_keyframe("d", 3.0, "\topacity\n", serde_json::json!(0.0), "linear"),
            model_keyframe("e", 4.0, "Opacity", serde_json::json!(0.0), "linear"),
            model_keyframe("f", 5.0, "OPACITY", serde_json::json!(0.0), "linear"),
            model_keyframe("g", 6.0, "volume", serde_json::json!(0.0), "linear"),
            model_keyframe("h", 7.0, "position . x", serde_json::json!(0.0), "linear"),
            model_keyframe("i", 8.0, "position.x", serde_json::json!(0.0), "linear"),
        ];

        // Trim compare on both sides, exactly as in model_lane_value_at.
        assert_eq!(keyframe_count_for_property(&keyframes, "opacity"), 4);
        assert_eq!(keyframe_count_for_property(&keyframes, "  opacity  "), 4);
        assert_eq!(keyframe_count_for_property(&keyframes, "\topacity\n"), 4);
        // Case-sensitive: only the identically-cased keys count.
        assert_eq!(keyframe_count_for_property(&keyframes, "Opacity"), 1);
        assert_eq!(keyframe_count_for_property(&keyframes, "OPACITY"), 1);
        // Inner whitespace is preserved, never normalized away.
        assert_eq!(keyframe_count_for_property(&keyframes, "position.x"), 1);
        assert_eq!(keyframe_count_for_property(&keyframes, "position . x"), 1);
        // Other lanes and missing properties.
        assert_eq!(keyframe_count_for_property(&keyframes, "volume"), 1);
        assert_eq!(keyframe_count_for_property(&keyframes, "missing"), 0);
        assert_eq!(keyframe_count_for_property(&[], "opacity"), 0, "empty slice");
    }

    #[test]
    fn keyframe_count_for_property_empty_query_and_no_time_or_value_filter() {
        let keyframes = vec![
            // Empty/whitespace-only trimmed properties: reachable only
            // from an equally empty/whitespace-only query.
            model_keyframe(
                "empty",
                f64::NAN,
                "",
                Value::String("red".to_string()),
                "linear",
            ),
            model_keyframe("spaces", -1.0, "   ", Value::Bool(true), "linear"),
            // Invalid times and non-numeric values still count: this is
            // a pure property count, not model_lane_value_at's
            // usable-key evaluation filter.
            model_keyframe(
                "opacity-nan",
                f64::NAN,
                "opacity",
                Value::String("0.5".to_string()),
                "linear",
            ),
            model_keyframe("opacity-neg", -2.0, " opacity ", Value::Null, "linear"),
            model_keyframe(
                "opacity-inf",
                f64::INFINITY,
                "opacity",
                serde_json::json!({ "x": 1.0 }),
                "hold",
            ),
            model_keyframe("volume", 0.0, "volume", serde_json::json!(1.0), "linear"),
        ];
        let ids_before: Vec<String> = keyframes
            .iter()
            .map(|keyframe| keyframe.id.clone())
            .collect();

        assert_eq!(keyframe_count_for_property(&keyframes, ""), 2);
        assert_eq!(keyframe_count_for_property(&keyframes, "   "), 2);
        assert_eq!(keyframe_count_for_property(&keyframes, "\t\n"), 2);
        assert_eq!(keyframe_count_for_property(&keyframes, "opacity"), 3);
        assert_eq!(keyframe_count_for_property(&keyframes, " opacity "), 3);
        assert_eq!(keyframe_count_for_property(&keyframes, "volume"), 1);
        // The slice is only read, never mutated or reordered.
        let ids_after: Vec<String> = keyframes
            .iter()
            .map(|keyframe| keyframe.id.clone())
            .collect();
        assert_eq!(ids_after, ids_before);
    }

    // -- lane unification: synchronized add/remove (T1204) --------------------

    #[test]
    fn add_keyframe_time_synchronized_seeds_chosen_lane_and_preserves_existing_at_time() {
        let mut clip = sample_clip();
        let volume_at_time =
            model_keyframe("vol-1", 1.0, "volume", serde_json::json!(0.6), "ease-in-out");
        let opacity_start =
            model_keyframe("op-0", 0.0, "opacity", serde_json::json!(0.0), "linear");
        let opacity_end =
            model_keyframe("op-2", 2.0, "opacity", serde_json::json!(1.0), "linear");
        clip.keyframes = vec![
            opacity_start.clone(),
            volume_at_time.clone(),
            opacity_end.clone(),
        ];

        let mint_calls = std::cell::Cell::new(0usize);
        let mut mint = |property: &str, at_sec: f64| {
            mint_calls.set(mint_calls.get() + 1);
            format!("minted-{property}-{at_sec}-{}", mint_calls.get())
        };
        let inserted = add_keyframe_time_synchronized(
            &mut clip,
            1.0,
            &["position.x".to_string()],
            Interpolation::Linear,
            &mut mint,
        );
        assert_eq!(inserted, 1);
        assert_eq!(mint_calls.get(), 1);
        assert_eq!(
            clip.keyframes
                .iter()
                .map(|keyframe| (keyframe.time, keyframe.property.as_str()))
                .collect::<Vec<_>>(),
            vec![
                (0.0, "opacity"),
                (1.0, "position.x"),
                (1.0, "volume"),
                (2.0, "opacity")
            ],
            "sorted by (time, property) after the synchronized add"
        );
        let seeded = clip
            .keyframes
            .iter()
            .find(|keyframe| keyframe.property == "position.x")
            .expect("chosen lane seeded");
        assert_eq!(
            seeded.value,
            serde_json::json!(12.5),
            "absent known lane seeds from the clip field"
        );
        assert!(seeded.id.starts_with("minted-position.x-"), "{}", seeded.id);
        assert_eq!(seeded.easing, "linear");
        assert!(
            clip.keyframes.contains(&volume_at_time),
            "existing lane at the same time preserved exactly"
        );
        assert!(clip.keyframes.contains(&opacity_start));
        assert!(clip.keyframes.contains(&opacity_end));

        // Exact duplicate on the seeded lane: nothing inserted, the
        // mint is not called again, existing keys untouched.
        let before = clip.keyframes.clone();
        assert_eq!(
            add_keyframe_time_synchronized(
                &mut clip,
                1.0,
                &["position.x".to_string()],
                Interpolation::Linear,
                &mut mint,
            ),
            0
        );
        assert_eq!(mint_calls.get(), 1);
        assert_eq!(clip.keyframes, before);
    }

    #[test]
    fn add_keyframe_time_synchronized_seeds_present_lanes_at_interpolated_values() {
        let mut clip = sample_clip();
        let originals = vec![
            model_keyframe("op0", 0.0, "opacity", serde_json::json!(0.0), "linear"),
            model_keyframe("op2", 2.0, "opacity", serde_json::json!(1.0), "linear"),
            model_keyframe("vo0", 0.0, "volume", serde_json::json!(0.2), "linear"),
            model_keyframe("vo2", 2.0, "volume", serde_json::json!(0.6), "linear"),
        ];
        clip.keyframes = originals.clone();

        let seed_lanes = lane_properties(&clip.keyframes);
        assert_eq!(
            seed_lanes,
            vec!["opacity".to_string(), "volume".to_string()]
        );
        let mint_calls = std::cell::Cell::new(0usize);
        let mut mint = |property: &str, at_sec: f64| {
            mint_calls.set(mint_calls.get() + 1);
            format!("minted-{property}-{at_sec}-{}", mint_calls.get())
        };
        let inserted = add_keyframe_time_synchronized(
            &mut clip,
            1.0,
            &seed_lanes,
            Interpolation::Hold,
            &mut mint,
        );
        assert_eq!(inserted, 2, "both present lanes seeded at the new time");
        assert_eq!(mint_calls.get(), 2);

        let opacity_mid = clip
            .keyframes
            .iter()
            .find(|keyframe| keyframe.property == "opacity" && keyframe.time == 1.0)
            .expect("opacity mid-segment key");
        assert_eq!(
            opacity_mid.value,
            serde_json::json!(0.5),
            "linear segment midpoint 0 -> 1"
        );
        assert_eq!(
            opacity_mid.easing, "hold",
            "new keys carry the caller interpolation"
        );
        let volume_mid = clip
            .keyframes
            .iter()
            .find(|keyframe| keyframe.property == "volume" && keyframe.time == 1.0)
            .expect("volume mid-segment key");
        let volume_value = volume_mid.value.as_f64().expect("numeric seed");
        assert!(
            (volume_value - 0.4).abs() < 1e-12,
            "volume midpoint 0.2 -> 0.6 seeds ~0.4, got {volume_value}"
        );
        for original in &originals {
            assert!(
                clip.keyframes.contains(original),
                "existing {} key preserved",
                original.property
            );
        }
        assert_eq!(
            derived_keyframe_secs_from_model(&clip.keyframes),
            vec![0.0, 1.0, 2.0],
            "union gains the synchronized time once"
        );
    }

    #[test]
    fn add_keyframe_time_synchronized_for_property_scale_seeds_both_axes() {
        let mut clip = sample_clip();
        let mint_calls = std::cell::Cell::new(0usize);
        let mut mint = |property: &str, at_sec: f64| {
            mint_calls.set(mint_calls.get() + 1);
            format!("minted-{property}-{at_sec}-{}", mint_calls.get())
        };
        let inserted = add_keyframe_time_synchronized_for_property(
            &mut clip,
            2.0,
            KeyframeProperty::Scale,
            Interpolation::Linear,
            &mut mint,
        );
        assert_eq!(inserted, 2, "Scale seeds the scale.x/scale.y pair");
        assert_eq!(clip.keyframes.len(), 2);
        assert_eq!(clip.keyframes[0].property, "scale.x");
        assert_eq!(clip.keyframes[0].value, serde_json::json!(1.5));
        assert!(clip.keyframes[0].id.starts_with("minted-scale.x-"));
        assert_eq!(clip.keyframes[1].property, "scale.y");
        assert_eq!(clip.keyframes[1].value, serde_json::json!(2.0));
        assert!(clip.keyframes[1].id.starts_with("minted-scale.y-"));

        // The property wrapper preserves an existing other lane at the
        // same time (here: opacity) while seeding the chosen lane.
        let mut clip = sample_clip();
        let opacity_at_time =
            model_keyframe("op-2", 2.0, "opacity", serde_json::json!(0.3), "linear");
        clip.keyframes = vec![opacity_at_time.clone()];
        let inserted = add_keyframe_time_synchronized_for_property(
            &mut clip,
            2.0,
            KeyframeProperty::PositionX,
            Interpolation::Linear,
            &mut mint,
        );
        assert_eq!(inserted, 1);
        assert!(clip.keyframes.contains(&opacity_at_time));
        let seeded = clip
            .keyframes
            .iter()
            .find(|keyframe| keyframe.property == "position.x")
            .expect("position.x seeded");
        assert_eq!(seeded.value, serde_json::json!(12.5));
    }

    #[test]
    fn add_keyframe_time_synchronized_guards_invalid_time_unknown_and_non_numeric() {
        let mut clip = sample_clip();
        clip.keyframes = vec![
            model_keyframe(
                "c0",
                0.0,
                "effect.color",
                serde_json::json!("#ff0000"),
                "linear",
            ),
            model_keyframe(
                "c2",
                2.0,
                "effect.color",
                serde_json::json!("#00ff00"),
                "linear",
            ),
        ];
        let before = clip.keyframes.clone();
        let mint_calls = std::cell::Cell::new(0usize);
        let mut mint = |property: &str, at_sec: f64| {
            mint_calls.set(mint_calls.get() + 1);
            format!("minted-{property}-{at_sec}-{}", mint_calls.get())
        };

        for bad_time in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0] {
            assert_eq!(
                add_keyframe_time_synchronized(
                    &mut clip,
                    bad_time,
                    &["opacity".to_string()],
                    Interpolation::Linear,
                    &mut mint,
                ),
                0,
                "invalid time {bad_time} inserts nothing"
            );
        }
        assert_eq!(
            add_keyframe_time_synchronized(
                &mut clip,
                1.0,
                &["rotation".to_string()],
                Interpolation::Linear,
                &mut mint,
            ),
            0,
            "absent unknown lane is skipped, not fabricated as 0.0"
        );
        assert_eq!(
            add_keyframe_time_synchronized(
                &mut clip,
                1.0,
                &["effect.color".to_string()],
                Interpolation::Linear,
                &mut mint,
            ),
            0,
            "present non-numeric lane is skipped, not seeded numerically"
        );
        assert_eq!(clip.keyframes, before, "guards leave the lane list untouched");
        assert_eq!(mint_calls.get(), 0, "mint is never called for skipped lanes");
    }

    #[test]
    fn remove_keyframe_time_synchronized_removes_all_lanes_within_eps() {
        let mut clip = sample_clip();
        let keep_outside =
            model_keyframe("outside", 1.001, "volume", serde_json::json!(0.6), "linear");
        let keep_late =
            model_keyframe("late", 2.0, "opacity", serde_json::json!(1.0), "linear");
        let keep_nan =
            model_keyframe("nan", f64::NAN, "opacity", serde_json::json!(0.0), "linear");
        clip.keyframes = vec![
            model_keyframe("op1", 1.0, "opacity", serde_json::json!(0.5), "linear"),
            model_keyframe("vo1", 1.0, "volume", serde_json::json!(0.6), "linear"),
            model_keyframe(
                "pos-eps",
                1.00005,
                "position.x",
                serde_json::json!(3.0),
                "linear",
            ),
            keep_outside.clone(),
            keep_late.clone(),
            keep_nan.clone(),
        ];

        assert_eq!(remove_keyframe_time_synchronized(&mut clip, f64::NAN), 0);
        assert_eq!(clip.keyframes.len(), 6, "non-finite time removes nothing");

        assert_eq!(remove_keyframe_time_synchronized(&mut clip, 1.0), 3);
        assert_eq!(
            clip.keyframes.len(),
            3,
            "all lanes at/within eps of 1.0 removed; outside-eps and \
             non-finite-time keys retained in stored order"
        );
        assert_eq!(clip.keyframes[0], keep_outside);
        assert_eq!(clip.keyframes[1], keep_late);
        // The retained NaN-time key cannot take part in a whole-struct
        // `assert_eq!`: derived `PartialEq` compares `time` with `==`,
        // and `NaN != NaN`. Compare every other field exactly (via a
        // time-normalized clone) and assert the time is still NaN.
        assert!(
            clip.keyframes[2].time.is_nan(),
            "non-finite-time key retained verbatim"
        );
        let mut retained_nan = clip.keyframes[2].clone();
        retained_nan.time = 0.0;
        let mut expected_nan = keep_nan;
        expected_nan.time = 0.0;
        assert_eq!(retained_nan, expected_nan);
        assert_eq!(remove_keyframe_time_synchronized(&mut clip, 1.0), 0);
    }

    // -- lane unification: panel write-back (T1204) ---------------------------

    #[test]
    fn apply_panel_views_to_clip_preserves_easing_and_handles_on_untouched_lanes() {
        let mut clip = sample_clip();
        let opacity =
            model_keyframe("k-op", 0.0, "opacity", serde_json::json!(0.0), "ease-in-out");
        let volume = model_keyframe("k-vol", 0.0, "volume", serde_json::json!(0.2), "hold");
        let position =
            model_keyframe("k-pos", 2.0, "position.x", serde_json::json!(10.0), "bezier");
        clip.keyframes = vec![opacity.clone(), volume.clone(), position.clone()];

        let mut state = KeyframesPanelState::from_clip(&clip);
        // The panel-wide interpolation must not be forced onto
        // existing keys by write-back (blanket `to_models` would).
        state.interpolation = Interpolation::Linear;
        let opacity_index = state
            .keyframes
            .iter()
            .position(|view| view.id.as_deref() == Some("k-op"))
            .expect("opacity view seeded by id");
        assert!(set_keyframe_value(&mut state.keyframes, opacity_index, 0.9));

        let mint_calls = std::cell::Cell::new(0usize);
        let mut mint = |view: &KeyframeView| {
            mint_calls.set(mint_calls.get() + 1);
            format!("minted-{}-{}", view.property, mint_calls.get())
        };
        apply_panel_views_to_clip(&state, &mut clip, &mut mint);

        assert_eq!(mint_calls.get(), 0, "every view matched a baseline id");
        assert_eq!(clip.keyframes.len(), 3);
        assert_eq!(
            clip.keyframes
                .iter()
                .map(|keyframe| keyframe.id.as_str())
                .collect::<Vec<_>>(),
            vec!["k-op", "k-vol", "k-pos"],
            "ids preserved, sorted by (time, property)"
        );
        let applied_opacity = clip
            .keyframes
            .iter()
            .find(|keyframe| keyframe.id == "k-op")
            .expect("opacity key still present");
        assert_eq!(applied_opacity.value, serde_json::json!(0.9), "edit landed");
        assert_eq!(
            applied_opacity.easing, "ease-in-out",
            "edited key keeps its baseline easing"
        );
        assert_eq!(applied_opacity.bezier_handles, opacity.bezier_handles);
        assert_eq!(applied_opacity.extra, opacity.extra);
        assert!(
            clip.keyframes.contains(&volume),
            "untouched volume lane preserved exactly (easing/handles)"
        );
        assert!(
            clip.keyframes.contains(&position),
            "untouched position lane preserved exactly (custom easing)"
        );
    }

    #[test]
    fn apply_panel_views_to_clip_mints_new_keys_and_drops_deleted_ids() {
        let mut clip = sample_clip();
        let keep = model_keyframe("keep", 0.0, "opacity", serde_json::json!(0.1), "ease");
        let drop = model_keyframe("drop", 1.0, "volume", serde_json::json!(0.6), "linear");
        clip.keyframes = vec![keep.clone(), drop.clone()];

        let mut state = KeyframesPanelState::from_clip(&clip);
        state.interpolation = Interpolation::Hold;
        state
            .keyframes
            .retain(|view| view.id.as_deref() != Some("drop"));
        state.keyframes.push(view(1.5, "opacity", 0.75));
        state.keyframes.push(view_with_id(3.0, "volume", 0.9, "pre-minted"));

        let mint_calls = std::cell::Cell::new(0usize);
        let mut mint = |view: &KeyframeView| {
            mint_calls.set(mint_calls.get() + 1);
            format!("minted-{}-{}", view.property, mint_calls.get())
        };
        apply_panel_views_to_clip(&state, &mut clip, &mut mint);

        assert_eq!(
            mint_calls.get(),
            1,
            "only the id-less view is minted; the pre-minted id is carried"
        );
        assert_eq!(clip.keyframes.len(), 3);
        assert!(
            clip.keyframes.contains(&keep),
            "untouched key preserved exactly (panel-unnamable easing)"
        );
        assert!(
            !clip.keyframes.iter().any(|keyframe| keyframe.id == "drop"),
            "deleted-by-absence id is gone"
        );
        let minted = clip
            .keyframes
            .iter()
            .find(|keyframe| keyframe.time == 1.5)
            .expect("new key landed");
        assert!(minted.id.starts_with("minted-opacity-"), "{}", minted.id);
        assert_eq!(minted.easing, "hold", "new keys use panel interpolation");
        assert_eq!(minted.value, serde_json::json!(0.75));
        let preminted = clip
            .keyframes
            .iter()
            .find(|keyframe| keyframe.time == 3.0)
            .expect("pre-minted key landed");
        assert_eq!(preminted.id, "pre-minted");
        assert_eq!(preminted.easing, "hold");
        assert_eq!(
            clip.keyframes
                .iter()
                .map(|keyframe| keyframe.time)
                .collect::<Vec<_>>(),
            vec![0.0, 1.5, 3.0],
            "write-back is sorted by (time, property)"
        );
    }

    #[test]
    fn apply_panel_views_to_clip_never_rewrites_non_numeric_baseline_values() {
        let color = model_keyframe(
            "k-color",
            0.5,
            "effect.color",
            serde_json::json!("#ff0000"),
            "ease",
        );
        let opacity =
            model_keyframe("k-op", 0.5, "opacity", serde_json::json!(0.25), "linear");

        let mut clip = sample_clip();
        clip.keyframes = vec![color.clone(), opacity.clone()];
        let mut state = KeyframesPanelState::from_clip(&clip);
        // The colour view carries the coerced 0.0 placeholder; even
        // deliberate value/time edits to it must not write back.
        let color_index = state
            .keyframes
            .iter()
            .position(|view| view.id.as_deref() == Some("k-color"))
            .expect("colour view seeded by id");
        state.keyframes[color_index].value = 123.0;
        state.keyframes[color_index].at_sec = 9.0;
        // A non-finite edit to a numeric lane is likewise carried
        // over untouched instead of becoming JSON null.
        let opacity_index = state
            .keyframes
            .iter()
            .position(|view| view.id.as_deref() == Some("k-op"))
            .expect("opacity view seeded by id");
        state.keyframes[opacity_index].value = f64::NAN;

        let mint_calls = std::cell::Cell::new(0usize);
        let mut mint = |view: &KeyframeView| {
            mint_calls.set(mint_calls.get() + 1);
            format!("minted-{}-{}", view.property, mint_calls.get())
        };
        apply_panel_views_to_clip(&state, &mut clip, &mut mint);
        assert_eq!(mint_calls.get(), 0);
        assert!(
            clip.keyframes.contains(&color),
            "non-numeric baseline carried exactly (value, time, easing)"
        );
        assert!(
            clip.keyframes.contains(&opacity),
            "non-finite view value does not overwrite a numeric baseline"
        );

        // Deleting the non-numeric view (id absent) still deletes it:
        // the guard protects its *value*, not its existence.
        let mut clip = sample_clip();
        clip.keyframes = vec![color.clone(), opacity.clone()];
        let mut state = KeyframesPanelState::from_clip(&clip);
        state
            .keyframes
            .retain(|view| view.id.as_deref() != Some("k-color"));
        apply_panel_views_to_clip(&state, &mut clip, &mut mint);
        assert_eq!(clip.keyframes, vec![opacity]);
    }

    #[test]
    fn keyframe_view_id_capture_serde_default_and_to_model() {
        let model = model_keyframe("k1", 1.0, "opacity", serde_json::json!(0.5), "linear");
        let identified = KeyframeView::from_model(&model);
        assert_eq!(identified.id, Some("k1".to_string()));
        assert_eq!(view(1.0, "opacity", 0.5).id, None, "new() has no identity");

        let mut placeholder = model.clone();
        placeholder.id = String::new();
        assert_eq!(
            KeyframeView::from_model(&placeholder).id,
            None,
            "empty placeholder ids normalize to None"
        );

        // Serde: old JSON without `id` decodes to None; None is
        // omitted on write; Some(id) round-trips.
        let decoded: KeyframeView =
            serde_json::from_str(r#"{"at_sec":1.0,"property":"opacity","value":0.5}"#)
                .expect("legacy view JSON without id");
        assert_eq!(decoded, view(1.0, "opacity", 0.5));
        let encoded_none = serde_json::to_string(&decoded).unwrap();
        assert!(!encoded_none.contains("\"id\""), "{encoded_none}");
        let encoded_some = serde_json::to_string(&identified).unwrap();
        assert!(encoded_some.contains("\"id\":\"k1\""), "{encoded_some}");
        assert_eq!(
            serde_json::from_str::<KeyframeView>(&encoded_some).unwrap(),
            identified
        );

        // `to_model` carries a present id; id-less views keep the
        // historical empty placeholder.
        assert_eq!(identified.to_model().id, "k1");
        assert_eq!(view(1.0, "opacity", 0.5).to_model().id, "");
    }

    // -- easing curve editor preview (T1709; migration 3.4.11 partial) ------

    #[test]
    fn easing_curve_control_points_mapping_matches_section_docs() {
        // Exact single-cubic-bezier variants (endpoints (0,0)/(1,1) are
        // shared; x controls are thirds so Bx(u) = u).
        assert_eq!(
            easing_curve_control_points(EasingCurve::Linear),
            Some(((1.0 / 3.0, 1.0 / 3.0), (2.0 / 3.0, 2.0 / 3.0)))
        );
        assert_eq!(
            easing_curve_control_points(EasingCurve::SmoothStep),
            Some(((1.0 / 3.0, 0.0), (2.0 / 3.0, 1.0)))
        );
        assert_eq!(
            easing_curve_control_points(EasingCurve::EaseInQuad),
            Some(((1.0 / 3.0, 0.0), (2.0 / 3.0, 1.0 / 3.0)))
        );
        assert_eq!(
            easing_curve_control_points(EasingCurve::EaseOutQuad),
            Some(((1.0 / 3.0, 2.0 / 3.0), (2.0 / 3.0, 1.0)))
        );
        // Piecewise / discontinuous: sampled from `ease` instead.
        assert_eq!(easing_curve_control_points(EasingCurve::EaseInOutCubic), None);
        assert_eq!(easing_curve_control_points(EasingCurve::Hold), None);
    }

    #[test]
    fn easing_curve_points_endpoints_and_bounds_all_variants() {
        for curve in EasingCurve::ALL {
            for samples in [2usize, 3, 5, 17, 64] {
                let points = easing_curve_points(&curve, samples);
                assert_eq!(points.len(), samples, "{curve:?} samples={samples}");
                assert_eq!(points[0], (0.0, 0.0), "{curve:?} first point");
                assert_eq!(
                    points[points.len() - 1],
                    (1.0, 1.0),
                    "{curve:?} last point"
                );
                for &(x, y) in &points {
                    assert!(x.is_finite() && y.is_finite(), "{curve:?} finite point");
                    assert!(
                        (0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y),
                        "{curve:?} point ({x}, {y}) inside the unit square"
                    );
                }
            }
        }
    }

    #[test]
    fn easing_curve_points_linear_is_the_diagonal() {
        let points = easing_curve_points(&EasingCurve::Linear, 5);
        let expected = [(0.0, 0.0), (0.25, 0.25), (0.5, 0.5), (0.75, 0.75), (1.0, 1.0)];
        assert_eq!(points.len(), expected.len());
        for (&(x, y), &(expected_x, expected_y)) in points.iter().zip(expected.iter()) {
            assert!(
                (x - expected_x).abs() < 1e-5 && (y - expected_y).abs() < 1e-5,
                "linear point ({x}, {y}) != ({expected_x}, {expected_y})"
            );
            assert!((x - y).abs() < 1e-5, "linear point ({x}, {y}) off-diagonal");
        }
    }

    #[test]
    fn easing_curve_points_match_ease_for_all_curves() {
        // The preview must trace the graph `lane_value_at` evaluates:
        // every sampled y equals `ease(curve, x)` (bezier variants are
        // algebraically the same polynomial, the rest sample `ease`).
        for curve in EasingCurve::ALL {
            let points = easing_curve_points(&curve, 17);
            assert_eq!(points.len(), 17, "{curve:?}");
            for &(x, y) in &points {
                let expected = ease(curve, x);
                assert!(
                    (y - expected).abs() < 1e-5,
                    "{curve:?} at x={x}: y={y}, ease={expected}"
                );
            }
        }
        // Known midpoints (samples = 5 puts index 2 at x = 0.5).
        let midpoint_y = |curve: EasingCurve| easing_curve_points(&curve, 5)[2].1;
        assert!((midpoint_y(EasingCurve::SmoothStep) - 0.5).abs() < 1e-5);
        assert!((midpoint_y(EasingCurve::EaseInQuad) - 0.25).abs() < 1e-5);
        assert!((midpoint_y(EasingCurve::EaseOutQuad) - 0.75).abs() < 1e-5);
        assert!((midpoint_y(EasingCurve::EaseInOutCubic) - 0.5).abs() < 1e-5);
    }

    #[test]
    fn easing_curve_points_ease_in_out_cubic_x_is_monotonic() {
        // Piecewise-cubic variant: x follows the bezier-style parameter
        // t = i / (samples - 1) exactly, so x strictly increases and
        // y never decreases; the centre passes through (0.5, 0.5).
        let points = easing_curve_points(&EasingCurve::EaseInOutCubic, 33);
        assert_eq!(points.len(), 33);
        for pair in points.windows(2) {
            assert!(
                pair[1].0 > pair[0].0,
                "x must strictly increase: {:?} -> {:?}",
                pair[0],
                pair[1]
            );
            assert!(
                pair[1].1 >= pair[0].1,
                "y must not decrease: {:?} -> {:?}",
                pair[0],
                pair[1]
            );
        }
        let centre = points[16];
        assert!((centre.0 - 0.5).abs() < 1e-6, "centre x {}", centre.0);
        assert!((centre.1 - 0.5).abs() < 1e-6, "centre y {}", centre.1);
    }

    #[test]
    fn easing_curve_points_hold_is_flat_until_the_final_point() {
        let points = easing_curve_points(&EasingCurve::Hold, 5);
        assert_eq!(
            points,
            vec![(0.0, 0.0), (0.25, 0.0), (0.5, 0.0), (0.75, 0.0), (1.0, 1.0)]
        );
    }

    #[test]
    fn easing_curve_points_samples_edge_cases() {
        for curve in EasingCurve::ALL {
            assert!(
                easing_curve_points(&curve, 0).is_empty(),
                "{curve:?} samples=0 is empty"
            );
            assert_eq!(
                easing_curve_points(&curve, 1),
                vec![(0.0, 0.0)],
                "{curve:?} samples=1 is just the start point"
            );
            assert_eq!(
                easing_curve_points(&curve, 2),
                vec![(0.0, 0.0), (1.0, 1.0)],
                "{curve:?} samples=2 is just the endpoints"
            );
        }
    }

    #[test]
    fn paint_easing_curve_smoke_headless_all_curves_and_sizes() {
        // Headless egui harness (same pattern as the markers/waveform
        // smoke tests): painting every curve at a normal size and at
        // degenerate sizes (zero / negative / non-finite components,
        // which allocate zero and paint nothing) must not panic.
        let ctx = egui::Context::default();
        for curve in EasingCurve::ALL {
            for size in [
                egui::vec2(120.0, 64.0),
                egui::vec2(0.0, 0.0),
                egui::vec2(0.0, 64.0),
                egui::vec2(120.0, 0.0),
                egui::vec2(-8.0, 64.0),
                egui::vec2(120.0, -8.0),
                egui::vec2(f32::NAN, 64.0),
                egui::vec2(120.0, f32::INFINITY),
                egui::vec2(f32::NEG_INFINITY, f32::NAN),
            ] {
                let _ = ctx.run(egui::RawInput::default(), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        paint_easing_curve(ui, &curve, size);
                    });
                });
            }
        }
    }

    // -- theme slab colours (T2258) --------------------------------------
    // Dark branch = exact legacy paint (grid pin; the slab was unfilled,
    // so `slab_bg` is transparent), light branch seeded from
    // `Visuals::light()` mirroring `timeline_palette`. The curve stroke
    // colour is semantic and stays fixed in both themes.

    #[test]
    fn keyframes_slab_colors_dark_branch_equals_legacy_constants() {
        let colors = keyframes_slab_colors(true);
        assert_eq!(colors.slab_bg, egui::Color32::TRANSPARENT);
        assert_eq!(colors.grid, egui::Color32::from_rgb(52, 52, 60));
        assert_eq!(colors.grid, EASING_CURVE_GRID_COLOR);
        // Semantic curve data colour is not part of the slab palette and
        // keeps its legacy value in both themes.
        assert_eq!(EASING_CURVE_COLOR, egui::Color32::from_rgb(80, 140, 220));
    }

    #[test]
    fn keyframes_slab_colors_light_branch_differs_and_is_visuals_seeded() {
        let light = keyframes_slab_colors(false);
        let dark = keyframes_slab_colors(true);
        assert_ne!(light, dark);
        assert_ne!(light.slab_bg, dark.slab_bg);
        assert_ne!(light.grid, dark.grid);
        let visuals = egui::Visuals::light();
        assert_eq!(light.slab_bg, visuals.panel_fill);
        assert_eq!(light.grid, visuals.window_stroke.color);
        // Grid stays visible against the slab in light too.
        assert_ne!(light.grid, light.slab_bg);
    }
}
