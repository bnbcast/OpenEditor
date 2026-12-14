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
/// Deliberately carries no id/easing/handles: those stay on
/// [`model::Keyframe`] and survive an edit via
/// [`Self::apply_to_model`]; interpolation for *new* keys is panel
/// state ([`KeyframesPanelState::interpolation`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeyframeView {
    /// Clip-local seconds; `0` is the clip's first instant.
    pub at_sec: f64,
    pub property: String,
    pub value: f64,
}

impl KeyframeView {
    /// Faithful constructor: fields are stored as given (no sanitizing),
    /// so a view built from a model value converts back unchanged. Use
    /// [`make_keyframe_views_at_playhead`] for playhead-based creation.
    pub fn new(at_sec: f64, property: impl Into<String>, value: f64) -> Self {
        Self {
            at_sec,
            property: property.into(),
            value,
        }
    }

    /// View from a persistence-model keyframe (reads `time`, `property`
    /// and the numeric `value`; see [`numeric_value`] for non-numbers).
    pub fn from_model(keyframe: &model::Keyframe) -> Self {
        Self {
            at_sec: keyframe.time,
            property: keyframe.property.clone(),
            value: numeric_value(&keyframe.value),
        }
    }

    /// Fresh persistence-model keyframe for this key with a placeholder
    /// empty `id` and the default [`Interpolation::Linear`] easing. At
    /// the persistence boundary prefer [`Self::to_model_with_id`] (new
    /// key) or [`Self::apply_to_model`] (editing an existing key) so
    /// ids/easings/handles are not lost.
    pub fn to_model(&self) -> model::Keyframe {
        self.to_model_with_id(String::new(), Interpolation::Linear)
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

// ---------------------------------------------------------------------------
// Panel state
// ---------------------------------------------------------------------------

/// State for the keyframes panel prototype: the selected clip's keyframe
/// list (views, sorted), the selected row, the property chosen for the
/// next add, and the interpolation new keyframes will carry when
/// converted to models. The list is seeded from the selected clip with
/// [`Self::from_clip`] / [`Self::sync_from_clip`]; the panel does not
/// re-read the clip every frame, so unapplied adds/deletes/edits here
/// are not discarded implicitly.
#[derive(Debug, Clone, PartialEq)]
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
}

impl Default for KeyframesPanelState {
    fn default() -> Self {
        Self {
            keyframes: Vec::new(),
            selected: None,
            chosen_property: KeyframeProperty::default(),
            interpolation: Interpolation::default(),
        }
    }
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
    /// clip changed), keeping the chosen property and interpolation.
    /// The selection is kept only if still in bounds.
    pub fn sync_from_clip(&mut self, clip: &model::Clip) {
        self.keyframes = views_from_clip(clip);
        if let Some(idx) = self.selected {
            if idx >= self.keyframes.len() {
                self.selected = None;
            }
        }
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

    /// Replace the selected keyframe's value. Returns `false` when
    /// nothing valid is selected.
    pub fn update_selected_value(&mut self, value: f64) -> bool {
        match self.selected.and_then(|idx| self.keyframes.get_mut(idx)) {
            Some(view) => {
                view.value = value;
                true
            }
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
}

// ---------------------------------------------------------------------------
// Panel rendering
// ---------------------------------------------------------------------------

/// Render the keyframes panel: chosen-property selector, interpolation
/// selector (state only — applies to newly added keyframes), "Add
/// keyframe at playhead" (enabled only while the playhead is inside
/// `clip` and the chosen property's primary channel has no keyframe at
/// that clip-local time), the sorted keyframe list for the selected
/// clip (clicking a row selects it), and — for the selected keyframe —
/// a value field plus "Delete keyframe".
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

    // Chosen property for the next add.
    ui.horizontal(|ui| {
        ui.label("Property:");
        for property in KeyframeProperty::ALL {
            ui.selectable_value(&mut state.chosen_property, property, property.label());
        }
    });

    // Interpolation for newly added keyframes (state only).
    ui.horizontal(|ui| {
        ui.label("Interpolation:");
        for interpolation in Interpolation::ALL {
            ui.selectable_value(
                &mut state.interpolation,
                interpolation,
                interpolation.label(),
            );
        }
    });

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
                let (label, is_selected) = {
                    let view = &state.keyframes[idx];
                    (view.label(), state.selected == Some(idx))
                };
                if ui.selectable_label(is_selected, label).clicked() {
                    seek_target = state.click_keyframe(idx, clip.start_time);
                }
            }
        });

    // Selected-keyframe value editor + delete.
    match state.selected.filter(|idx| *idx < state.keyframes.len()) {
        Some(idx) => {
            ui.horizontal(|ui| {
                ui.label("Value:");
                ui.add(DragValue::new(&mut state.keyframes[idx].value).speed(0.1));
            });
            if ui.button("Delete keyframe").clicked() {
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
            spatial_in: Some(model::Point { x: -1.0, y: 2.0 }),
            spatial_out: Some(model::Point { x: 3.0, y: -4.0 }),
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
                position: model::Point { x: 12.5, y: -7.25 },
                scale: model::Point { x: 1.5, y: 2.0 },
                rotation: -30.0,
                anchor: model::Point { x: 0.5, y: 0.5 },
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

    // -- conversion: model -> view ----------------------------------------

    #[test]
    fn from_model_reads_time_property_and_numeric_value() {
        let model = model_keyframe("k1", 1.5, "position.x", serde_json::json!(42.5), "linear");
        let converted = KeyframeView::from_model(&model);
        assert_eq!(converted, view(1.5, "position.x", 42.5));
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

        // View -> model -> view round trip (fresh-key semantics).
        assert_eq!(KeyframeView::from_model(&model), view);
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
        assert_eq!(from_clip[0], view(1.0, "volume", 0.6), "clip views sorted");
        assert_eq!(from_clip[1], view(3.0, "opacity", 0.5));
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
        assert_eq!(state.keyframes[0], view(1.0, "position.x", 10.0));
        // Channels outside the five choices still list by raw string.
        assert_eq!(state.keyframes[1], view(2.0, "rotation", 45.0));
        assert_eq!(state.keyframes[2], view(3.0, "opacity", 0.5));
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
        };
        state.sync_from_clip(&clip);
        assert_eq!(state.keyframes, vec![view(1.0, "opacity", 0.5)]);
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
}
