//! Transitions panel prototype (T537): per-cut transition kind/duration
//! state, an egui panel for editing it, pure conversion to
//! [`crate::model::Transition`], and a pure ffmpeg `xfade` filter-arg
//! builder ([`build_xfade_args`], T606) for the subset of kinds with a
//! direct `xfade` equivalent.
//!
//! Source of truth (web / core):
//! - `packages/core/src/types/effects.ts` — `TRANSITION_TYPES` (the exact
//!   wire strings mirrored by [`TransitionKind::as_str`]) and
//!   `TransitionParams`. Note there is no bare `"dissolve"` type in core:
//!   the dissolve-family types are `"crossfade"`, `"filmDissolve"` and
//!   `"additiveDissolve"`.
//! - `packages/core/src/types/timeline.ts` — the `Transition` interface:
//!   `{id, clipAId, clipBId?, edge?, type, duration, params}`. The Rust
//!   mirror [`crate::model::Transition`] has exactly those fields
//!   (`transition_type` serialises as `"type"`); it has **no** `horizontal`
//!   field — direction/orientation choices live inside `params` in the web
//!   model (e.g. `wipe.direction`, `splitReveal.orientation`), which this
//!   prototype does not model yet, so converted transitions carry empty
//!   `params`. (Web per-kind param defaults live in
//!   `video/transition-default-params.ts` for the integrator to port when
//!   param controls land.)
//! - `packages/core/src/video/transition-presets.ts` —
//!   `FALLBACK_DEFAULT_TRANSITION` (`crossfade`, 1s): the default kind and
//!   duration used here.
//!
//! State only: the panel mutates a [`TransitionsState`] in place — it does
//! not touch the project or any `Track.transitions` yet. When wiring into
//! the app, hold a `TransitionsState` field, call
//! [`render_transitions_panel`] with the track's cut count
//! (`clips.len().saturating_sub(1)`), and on save/apply convert with
//! [`TransitionsState::to_models`] (clip ids in timeline order; cut `i`
//! sits between clips `i` and `i + 1`):
//!
//! ```ignore
//! egui::SidePanel::right("transitions_panel").show(ctx, |ui| {
//!     transitions::render_transitions_panel(ui, &mut self.transitions, cut_count);
//! });
//! let models = self.transitions.to_models(&clip_ids);
//! ```

use std::collections::BTreeMap;

use egui::{Button, Grid, Slider, Ui};
use serde::{Deserialize, Serialize};

use crate::model;

/// Minimum transition duration offered by the panel, in seconds.
pub const MIN_DURATION_SEC: f64 = 0.1;
/// Maximum transition duration offered by the panel, in seconds.
pub const MAX_DURATION_SEC: f64 = 2.0;
/// Default transition duration in seconds (web fallback default: 1s).
pub const DEFAULT_DURATION_SEC: f64 = 1.0;

/// Clamp a duration into `0.1..=2.0` seconds.
///
/// Non-finite input falls back to [`DEFAULT_DURATION_SEC`].
pub fn clamp_duration_sec(duration_sec: f64) -> f64 {
    if duration_sec.is_finite() {
        duration_sec.clamp(MIN_DURATION_SEC, MAX_DURATION_SEC)
    } else {
        DEFAULT_DURATION_SEC
    }
}

/// One transition type, mirroring `TRANSITION_TYPES` in
/// `packages/core/src/types/effects.ts` exactly. [`Self::as_str`] (and the
/// serde spelling) is the core wire string, e.g. `DipToBlack` is
/// `"dipToBlack"`, `FilmDissolve` is `"filmDissolve"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum TransitionKind {
    /// `"crossfade"` — also the web fallback default transition.
    #[default]
    #[serde(rename = "crossfade")]
    Crossfade,
    #[serde(rename = "dipToBlack")]
    DipToBlack,
    #[serde(rename = "dipToWhite")]
    DipToWhite,
    #[serde(rename = "wipe")]
    Wipe,
    #[serde(rename = "slide")]
    Slide,
    #[serde(rename = "zoom")]
    Zoom,
    #[serde(rename = "push")]
    Push,
    #[serde(rename = "circleReveal")]
    CircleReveal,
    #[serde(rename = "blur")]
    Blur,
    #[serde(rename = "whipPan")]
    WhipPan,
    #[serde(rename = "radialWipe")]
    RadialWipe,
    #[serde(rename = "pixelate")]
    Pixelate,
    #[serde(rename = "glitch")]
    Glitch,
    #[serde(rename = "blinds")]
    Blinds,
    #[serde(rename = "diamondReveal")]
    DiamondReveal,
    #[serde(rename = "spin")]
    Spin,
    #[serde(rename = "flip")]
    Flip,
    #[serde(rename = "splitReveal")]
    SplitReveal,
    #[serde(rename = "flash")]
    Flash,
    #[serde(rename = "filmBurn")]
    FilmBurn,
    #[serde(rename = "mosaic")]
    Mosaic,
    #[serde(rename = "ripple")]
    Ripple,
    #[serde(rename = "pageTurn")]
    PageTurn,
    #[serde(rename = "colorSplit")]
    ColorSplit,
    #[serde(rename = "irisRound")]
    IrisRound,
    #[serde(rename = "irisBox")]
    IrisBox,
    #[serde(rename = "irisCross")]
    IrisCross,
    #[serde(rename = "irisDiamond")]
    IrisDiamond,
    #[serde(rename = "bandWipe")]
    BandWipe,
    #[serde(rename = "barnDoor")]
    BarnDoor,
    #[serde(rename = "clockWipe")]
    ClockWipe,
    #[serde(rename = "gradientWipe")]
    GradientWipe,
    #[serde(rename = "filmDissolve")]
    FilmDissolve,
    #[serde(rename = "additiveDissolve")]
    AdditiveDissolve,
    #[serde(rename = "cubeSpin")]
    CubeSpin,
    #[serde(rename = "crossZoom")]
    CrossZoom,
    #[serde(rename = "pagePeel")]
    PagePeel,
    #[serde(rename = "checkerboard")]
    Checkerboard,
    #[serde(rename = "checkerWipe")]
    CheckerWipe,
    #[serde(rename = "inset")]
    Inset,
    #[serde(rename = "split")]
    Split,
    #[serde(rename = "wedgeWipe")]
    WedgeWipe,
    #[serde(rename = "randomBlocks")]
    RandomBlocks,
    #[serde(rename = "randomWipe")]
    RandomWipe,
    #[serde(rename = "flipOver")]
    FlipOver,
    #[serde(rename = "morphCut")]
    MorphCut,
}

/// Every [`TransitionKind`], in the order of core's `TRANSITION_TYPES`.
pub const TRANSITION_KINDS: [TransitionKind; 46] = [
    TransitionKind::Crossfade,
    TransitionKind::DipToBlack,
    TransitionKind::DipToWhite,
    TransitionKind::Wipe,
    TransitionKind::Slide,
    TransitionKind::Zoom,
    TransitionKind::Push,
    TransitionKind::CircleReveal,
    TransitionKind::Blur,
    TransitionKind::WhipPan,
    TransitionKind::RadialWipe,
    TransitionKind::Pixelate,
    TransitionKind::Glitch,
    TransitionKind::Blinds,
    TransitionKind::DiamondReveal,
    TransitionKind::Spin,
    TransitionKind::Flip,
    TransitionKind::SplitReveal,
    TransitionKind::Flash,
    TransitionKind::FilmBurn,
    TransitionKind::Mosaic,
    TransitionKind::Ripple,
    TransitionKind::PageTurn,
    TransitionKind::ColorSplit,
    TransitionKind::IrisRound,
    TransitionKind::IrisBox,
    TransitionKind::IrisCross,
    TransitionKind::IrisDiamond,
    TransitionKind::BandWipe,
    TransitionKind::BarnDoor,
    TransitionKind::ClockWipe,
    TransitionKind::GradientWipe,
    TransitionKind::FilmDissolve,
    TransitionKind::AdditiveDissolve,
    TransitionKind::CubeSpin,
    TransitionKind::CrossZoom,
    TransitionKind::PagePeel,
    TransitionKind::Checkerboard,
    TransitionKind::CheckerWipe,
    TransitionKind::Inset,
    TransitionKind::Split,
    TransitionKind::WedgeWipe,
    TransitionKind::RandomBlocks,
    TransitionKind::RandomWipe,
    TransitionKind::FlipOver,
    TransitionKind::MorphCut,
];

impl TransitionKind {
    /// Every kind, in core `TRANSITION_TYPES` order (same list as
    /// [`TRANSITION_KINDS`], for `TransitionKind::ALL` call sites).
    pub const ALL: &'static [TransitionKind; 46] = &TRANSITION_KINDS;

    /// The exact core wire string, e.g. `"crossfade"`, `"dipToBlack"`,
    /// `"filmDissolve"`, `"morphCut"`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Crossfade => "crossfade",
            Self::DipToBlack => "dipToBlack",
            Self::DipToWhite => "dipToWhite",
            Self::Wipe => "wipe",
            Self::Slide => "slide",
            Self::Zoom => "zoom",
            Self::Push => "push",
            Self::CircleReveal => "circleReveal",
            Self::Blur => "blur",
            Self::WhipPan => "whipPan",
            Self::RadialWipe => "radialWipe",
            Self::Pixelate => "pixelate",
            Self::Glitch => "glitch",
            Self::Blinds => "blinds",
            Self::DiamondReveal => "diamondReveal",
            Self::Spin => "spin",
            Self::Flip => "flip",
            Self::SplitReveal => "splitReveal",
            Self::Flash => "flash",
            Self::FilmBurn => "filmBurn",
            Self::Mosaic => "mosaic",
            Self::Ripple => "ripple",
            Self::PageTurn => "pageTurn",
            Self::ColorSplit => "colorSplit",
            Self::IrisRound => "irisRound",
            Self::IrisBox => "irisBox",
            Self::IrisCross => "irisCross",
            Self::IrisDiamond => "irisDiamond",
            Self::BandWipe => "bandWipe",
            Self::BarnDoor => "barnDoor",
            Self::ClockWipe => "clockWipe",
            Self::GradientWipe => "gradientWipe",
            Self::FilmDissolve => "filmDissolve",
            Self::AdditiveDissolve => "additiveDissolve",
            Self::CubeSpin => "cubeSpin",
            Self::CrossZoom => "crossZoom",
            Self::PagePeel => "pagePeel",
            Self::Checkerboard => "checkerboard",
            Self::CheckerWipe => "checkerWipe",
            Self::Inset => "inset",
            Self::Split => "split",
            Self::WedgeWipe => "wedgeWipe",
            Self::RandomBlocks => "randomBlocks",
            Self::RandomWipe => "randomWipe",
            Self::FlipOver => "flipOver",
            Self::MorphCut => "morphCut",
        }
    }

    /// Alias for [`Self::as_str`]: the core wire string.
    pub fn wire_str(self) -> &'static str {
        self.as_str()
    }

    /// Parse a core wire string back into a kind (exact, case-sensitive;
    /// e.g. `"dissolve"` and `"crossFade"` are `None` — core has no such
    /// types).
    pub fn from_wire_str(wire: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|kind| kind.as_str() == wire)
    }

    /// Human-readable button label, e.g. `"Crossfade"`, `"Dip to Black"`.
    pub fn label(self) -> &'static str {
        match self {
            Self::Crossfade => "Crossfade",
            Self::DipToBlack => "Dip to Black",
            Self::DipToWhite => "Dip to White",
            Self::Wipe => "Wipe",
            Self::Slide => "Slide",
            Self::Zoom => "Zoom",
            Self::Push => "Push",
            Self::CircleReveal => "Circle Reveal",
            Self::Blur => "Blur",
            Self::WhipPan => "Whip Pan",
            Self::RadialWipe => "Radial Wipe",
            Self::Pixelate => "Pixelate",
            Self::Glitch => "Glitch",
            Self::Blinds => "Blinds",
            Self::DiamondReveal => "Diamond Reveal",
            Self::Spin => "Spin",
            Self::Flip => "Flip",
            Self::SplitReveal => "Split Reveal",
            Self::Flash => "Flash",
            Self::FilmBurn => "Film Burn",
            Self::Mosaic => "Mosaic",
            Self::Ripple => "Ripple",
            Self::PageTurn => "Page Turn",
            Self::ColorSplit => "Color Split",
            Self::IrisRound => "Iris Round",
            Self::IrisBox => "Iris Box",
            Self::IrisCross => "Iris Cross",
            Self::IrisDiamond => "Iris Diamond",
            Self::BandWipe => "Band Wipe",
            Self::BarnDoor => "Barn Door",
            Self::ClockWipe => "Clock Wipe",
            Self::GradientWipe => "Gradient Wipe",
            Self::FilmDissolve => "Film Dissolve",
            Self::AdditiveDissolve => "Additive Dissolve",
            Self::CubeSpin => "Cube Spin",
            Self::CrossZoom => "Cross Zoom",
            Self::PagePeel => "Page Peel",
            Self::Checkerboard => "Checkerboard",
            Self::CheckerWipe => "Checker Wipe",
            Self::Inset => "Inset",
            Self::Split => "Split",
            Self::WedgeWipe => "Wedge Wipe",
            Self::RandomBlocks => "Random Blocks",
            Self::RandomWipe => "Random Wipe",
            Self::FlipOver => "Flip Over",
            Self::MorphCut => "Morph Cut",
        }
    }
}

impl std::fmt::Display for TransitionKind {
    /// Formats as the core wire string, like [`TransitionKind::as_str`].
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for TransitionKind {
    type Err = ();

    /// Parses a core wire string; see [`TransitionKind::from_wire_str`].
    fn from_str(wire: &str) -> Result<Self, ()> {
        Self::from_wire_str(wire).ok_or(())
    }
}

/// The transition set on one cut: a kind plus a duration in seconds
/// (`0.1..=2.0` in the panel). The project-file mirror is
/// [`crate::model::Transition`]; convert with [`Self::to_model`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CutTransition {
    /// Transition kind; serialises as its core wire string.
    pub kind: TransitionKind,
    /// Duration in seconds, `0.1..=2.0` after sanitising.
    pub duration_sec: f64,
}

impl Default for CutTransition {
    /// The web fallback default: `crossfade` for 1s.
    fn default() -> Self {
        Self {
            kind: TransitionKind::Crossfade,
            duration_sec: DEFAULT_DURATION_SEC,
        }
    }
}

impl CutTransition {
    /// Create a cut transition, clamping `duration_sec` into `0.1..=2.0`
    /// (non-finite falls back to [`DEFAULT_DURATION_SEC`]).
    pub fn new(kind: TransitionKind, duration_sec: f64) -> Self {
        Self {
            kind,
            duration_sec: clamp_duration_sec(duration_sec),
        }
    }

    /// Clamp the duration into `0.1..=2.0` in place.
    pub fn sanitize(&mut self) {
        self.duration_sec = clamp_duration_sec(self.duration_sec);
    }

    /// Convert to a project-file [`model::Transition`]. Pure: takes the
    /// transition `id` and the two clip ids at the cut; `self` is not
    /// mutated (the duration is clamped on a copy).
    ///
    /// With `clip_b_id = Some(b)` the result is a pair transition
    /// (`clipAId`/`clipBId`, no `edge`). With `None` it mirrors the web
    /// `buildTransitionAtCut`: a single-clip edge transition on clip A
    /// (`edge = "out"`, no `clipBId`). `params`/`extra` are empty — this
    /// prototype models no per-kind parameters, and `model::Transition`
    /// has no `horizontal`/direction field to fill.
    pub fn to_model(
        &self,
        id: &str,
        clip_a_id: &str,
        clip_b_id: Option<&str>,
    ) -> model::Transition {
        let mut clean = *self;
        clean.sanitize();
        model::Transition {
            id: id.to_string(),
            clip_a_id: clip_a_id.to_string(),
            clip_b_id: clip_b_id.map(str::to_string),
            edge: if clip_b_id.is_none() {
                Some("out".to_string())
            } else {
                None
            },
            transition_type: clean.kind.as_str().to_string(),
            duration: clean.duration_sec,
            params: BTreeMap::new(),
            extra: BTreeMap::new(),
        }
    }

    /// Like [`Self::to_model`] but derives a deterministic id from the clip
    /// ids (`"transition-{a}-{b}"`, or `"transition-{a}"` for an edge
    /// transition). Pure.
    pub fn to_model_for_clips(
        &self,
        clip_a_id: &str,
        clip_b_id: Option<&str>,
    ) -> model::Transition {
        let id = match clip_b_id {
            Some(b) => format!("transition-{clip_a_id}-{b}"),
            None => format!("transition-{clip_a_id}"),
        };
        self.to_model(&id, clip_a_id, clip_b_id)
    }
}

/// Free-function form of [`CutTransition::to_model`]: build a
/// [`model::Transition`] from a cut transition, an id and the clip ids at
/// the cut. Pure.
pub fn to_model(
    cut: &CutTransition,
    id: &str,
    clip_a_id: &str,
    clip_b_id: Option<&str>,
) -> model::Transition {
    cut.to_model(id, clip_a_id, clip_b_id)
}

/// ffmpeg `xfade` transition names for the subset of [`TransitionKind`]s
/// with a direct `xfade` equivalent, in core `TRANSITION_TYPES` order.
///
/// [`CutTransition`] carries no per-kind params, so direction-dependent
/// kinds use the web defaults from
/// `packages/core/src/video/transition-default-params.ts` (`wipe` and
/// `slide` default to `direction: "left"`), hence `wipeleft`/`slideleft`.
/// `crossfade` maps to ffmpeg's `fade` (its plain crossfade) while
/// `filmDissolve` maps to `dissolve`.
///
/// Deliberately absent (unsupported, see [`xfade_transition_name`]): every
/// other kind — including `push` (no `xfade` name preserves the web
/// slide-vs-push distinction), `additiveDissolve` (`dissolve` is not
/// additive blending), `morphCut`, `glitch`, and the mask/iris/checker
/// families, which have no direct `xfade` equivalent.
pub const XFADE_TRANSITIONS: [(TransitionKind, &str); 10] = [
    (TransitionKind::Crossfade, "fade"),
    (TransitionKind::DipToBlack, "fadeblack"),
    (TransitionKind::DipToWhite, "fadewhite"),
    (TransitionKind::Wipe, "wipeleft"),
    (TransitionKind::Slide, "slideleft"),
    (TransitionKind::Zoom, "zoomin"),
    (TransitionKind::CircleReveal, "circleopen"),
    (TransitionKind::RadialWipe, "radial"),
    (TransitionKind::Pixelate, "pixelize"),
    (TransitionKind::FilmDissolve, "dissolve"),
];

/// The ffmpeg `xfade` transition name for `kind`, from
/// [`XFADE_TRANSITIONS`], or `None` when the kind has no direct `xfade`
/// equivalent (see the table docs for the unsupported rationale). Pure.
pub fn xfade_transition_name(kind: TransitionKind) -> Option<&'static str> {
    XFADE_TRANSITIONS
        .iter()
        .find(|(candidate, _)| *candidate == kind)
        .map(|(_, name)| *name)
}

/// Format a finite, non-negative seconds value for an ffmpeg filter
/// argument: fixed 6-decimal precision with trailing zeros (and a bare
/// trailing `.`) trimmed, so `1.0` renders as `"1"` and `0.0`/`-0.0` as
/// `"0"`.
fn format_xfade_sec(value: f64) -> String {
    if value == 0.0 {
        return "0".to_string();
    }
    let mut text = format!("{value:.6}");
    while text.ends_with('0') {
        text.pop();
    }
    if text.ends_with('.') {
        text.pop();
    }
    if text == "-0" {
        text = "0".to_string();
    }
    text
}

/// Build the ffmpeg `xfade` filter argument for a cut transition at
/// `offset_sec`, e.g. `"xfade=transition=fade:duration=1:offset=4.5"`.
///
/// Returns a one-element `Vec` — the single argv/filter element a caller
/// splices between its own input labels inside a `-filter_complex`
/// graph (e.g. `[a][b]<arg>[out]`). This helper invents no stream
/// labels: chaining, padding and label naming stay with the caller, who
/// owns the graph.
///
/// Pure: `cut_transition` is sanitised on a copy, never mutated (its
/// duration is clamped via [`clamp_duration_sec`]). Returns `None` when
/// the kind has no direct `xfade` equivalent (see [`XFADE_TRANSITIONS`])
/// or when `offset_sec` is negative or non-finite — an invalid offset
/// is a caller bug, not something to silently clamp to 0.
pub fn build_xfade_args(
    cut_transition: &CutTransition,
    offset_sec: f64,
) -> Option<Vec<String>> {
    let transition = xfade_transition_name(cut_transition.kind)?;
    if !offset_sec.is_finite() || offset_sec < 0.0 {
        return None;
    }
    let mut clean = *cut_transition;
    clean.sanitize();
    Some(vec![format!(
        "xfade=transition={transition}:duration={}:offset={}",
        format_xfade_sec(clean.duration_sec),
        format_xfade_sec(offset_sec)
    )])
}

/// Per-cut transition state for one track: a transition per cut index
/// (cut `i` is between clips `i` and `i + 1`) plus the cut currently
/// selected in the panel. In-memory panel state only — persist via
/// [`Self::to_models`].
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TransitionsState {
    /// Transition per cut index, 0-based.
    pub cuts: BTreeMap<usize, CutTransition>,
    /// Cut index the panel is editing.
    pub selected_cut: usize,
}

/// Alias for [`TransitionsState`] (panel-state naming).
pub type CutTransitionsState = TransitionsState;

impl TransitionsState {
    /// An empty state: no cuts, cut 0 selected.
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of cuts currently stored.
    pub fn len(&self) -> usize {
        self.cuts.len()
    }

    /// Whether no cuts are stored.
    pub fn is_empty(&self) -> bool {
        self.cuts.is_empty()
    }

    /// The transition stored at `cut`, if any.
    pub fn get(&self, cut: usize) -> Option<CutTransition> {
        self.cuts.get(&cut).copied()
    }

    /// Store `cut` at `cut_index`, sanitising it first.
    pub fn set_cut(&mut self, cut_index: usize, mut cut: CutTransition) {
        cut.sanitize();
        self.cuts.insert(cut_index, cut);
    }

    /// The selected cut's transition, or the default (`crossfade`, 1s)
    /// when the selected cut has none stored. Pure read: inserts nothing.
    pub fn selected(&self) -> CutTransition {
        self.get(self.selected_cut).unwrap_or_default()
    }

    /// The selected cut's transition, inserting the default when absent,
    /// sanitised on the way out.
    pub fn selected_mut(&mut self) -> &mut CutTransition {
        let cut = self.cuts.entry(self.selected_cut).or_default();
        cut.sanitize();
        cut
    }

    /// Set the selected cut's kind.
    pub fn set_selected_kind(&mut self, kind: TransitionKind) {
        self.selected_mut().kind = kind;
    }

    /// Set the selected cut's duration (clamped to `0.1..=2.0`).
    pub fn set_selected_duration(&mut self, duration_sec: f64) {
        self.selected_mut().duration_sec = clamp_duration_sec(duration_sec);
    }

    /// Clamp every stored duration into range in place.
    pub fn sanitize(&mut self) {
        for cut in self.cuts.values_mut() {
            cut.sanitize();
        }
    }

    /// Make `cuts` cover exactly the cuts `0..cut_count`: defaults are
    /// inserted for missing cuts, entries at or past `cut_count` are
    /// dropped, durations sanitised, and the selection clamped into
    /// range (0 when there are no cuts).
    pub fn sync_cut_count(&mut self, cut_count: usize) {
        self.cuts.retain(|index, _| *index < cut_count);
        for index in 0..cut_count {
            self.cuts.entry(index).or_default();
        }
        self.sanitize();
        self.clamp_selected(cut_count);
    }

    /// Clamp `selected_cut` into `0..cut_count` (0 when `cut_count` is 0).
    pub fn clamp_selected(&mut self, cut_count: usize) {
        if cut_count == 0 {
            self.selected_cut = 0;
        } else if self.selected_cut >= cut_count {
            self.selected_cut = cut_count - 1;
        }
    }

    /// Select `index`, clamped into `0..cut_count`.
    pub fn select_cut(&mut self, index: usize, cut_count: usize) {
        self.selected_cut = index;
        self.clamp_selected(cut_count);
    }

    /// Move the selection one cut back (saturates at cut 0). Returns
    /// whether the selection changed.
    pub fn select_prev(&mut self, cut_count: usize) -> bool {
        self.clamp_selected(cut_count);
        if self.selected_cut > 0 {
            self.selected_cut -= 1;
            true
        } else {
            false
        }
    }

    /// Move the selection one cut forward (saturates at the last cut).
    /// Returns whether the selection changed.
    pub fn select_next(&mut self, cut_count: usize) -> bool {
        self.clamp_selected(cut_count);
        if cut_count > 0 && self.selected_cut + 1 < cut_count {
            self.selected_cut += 1;
            true
        } else {
            false
        }
    }

    /// Apply the selected cut's kind+duration to every cut in
    /// `0..cut_count`: missing cuts are materialised with it and stale
    /// entries past the end are dropped (see [`Self::sync_cut_count`]),
    /// so afterwards the map holds exactly `cut_count` copies of the
    /// selected transition.
    pub fn apply_to_all_cuts(&mut self, cut_count: usize) {
        self.sync_cut_count(cut_count);
        let current = self.selected();
        for index in 0..cut_count {
            self.cuts.insert(index, current);
        }
    }

    /// Convert the stored transition at `cut_index` to a
    /// [`model::Transition`] given its id and the clip ids at that cut.
    /// `None` when no transition is stored at `cut_index`. Pure.
    pub fn to_model(
        &self,
        cut_index: usize,
        id: &str,
        clip_a_id: &str,
        clip_b_id: Option<&str>,
    ) -> Option<model::Transition> {
        self.get(cut_index)
            .map(|cut| cut.to_model(id, clip_a_id, clip_b_id))
    }

    /// Convert every stored cut to a [`model::Transition`], in cut order:
    /// cut `i` joins `clip_ids[i]` to `clip_ids[i + 1]` and gets the
    /// deterministic id `"transition-{i}"`. Cuts without a following clip
    /// (or with fewer than two clip ids) are skipped. Pure.
    pub fn to_models(&self, clip_ids: &[&str]) -> Vec<model::Transition> {
        let mut models = Vec::new();
        if clip_ids.len() < 2 {
            return models;
        }
        for (&index, cut) in &self.cuts {
            let next = index.checked_add(1).and_then(|i| clip_ids.get(i));
            if let Some(clip_b) = next {
                models.push(cut.to_model(
                    &format!("transition-{index}"),
                    clip_ids[index],
                    Some(clip_b),
                ));
            }
        }
        models
    }
}

/// Render the transitions panel into `ui`: cut selector (prev/next buttons
/// plus an index slider), a grid of kind buttons, a duration slider
/// (`0.1..=2.0`s), and an "Apply to all cuts" button copying the selected
/// cut's kind+duration everywhere.
///
/// `cut_count` is the number of cuts on the edited track
/// (`clips.len().saturating_sub(1)`); the state is synced to it first
/// (missing cuts get the default transition). With no cuts, only a note
/// is shown. Mutates `state` in place; no project wiring.
pub fn render_transitions_panel(ui: &mut Ui, state: &mut TransitionsState, cut_count: usize) {
    ui.heading("Transitions");
    ui.separator();

    if cut_count == 0 {
        state.sync_cut_count(0);
        ui.label("No cuts on this track yet — add a second clip.");
        return;
    }

    state.sync_cut_count(cut_count);

    // Cut selector: prev/next buttons plus the index slider.
    ui.horizontal(|ui| {
        let can_prev = state.selected_cut > 0;
        let can_next = state.selected_cut + 1 < cut_count;
        if ui.add_enabled(can_prev, Button::new("Prev")).clicked() {
            state.select_prev(cut_count);
        }
        if ui.add_enabled(can_next, Button::new("Next")).clicked() {
            state.select_next(cut_count);
        }
        ui.label(format!("Cut {} of {cut_count}", state.selected_cut + 1));
    });
    ui.add(
        Slider::new(&mut state.selected_cut, 0..=(cut_count - 1))
            .text("Cut")
            .clamping(egui::SliderClamping::Always)
            .show_value(true),
    );
    state.clamp_selected(cut_count);

    // Kind buttons grid (3 columns); collect the click and apply it after
    // the grid closes so no borrow is held across the closure.
    let current_kind = state.selected().kind;
    let mut clicked_kind: Option<TransitionKind> = None;
    Grid::new("transition_kinds")
        .num_columns(3)
        .spacing([6.0, 6.0])
        .show(ui, |ui| {
            for (index, kind) in TransitionKind::ALL.iter().enumerate() {
                let selected = *kind == current_kind;
                if ui.selectable_label(selected, kind.label()).clicked() {
                    clicked_kind = Some(*kind);
                }
                if (index + 1) % 3 == 0 {
                    ui.end_row();
                }
            }
        });
    if let Some(kind) = clicked_kind {
        state.set_selected_kind(kind);
    }

    // Duration slider.
    {
        let cut = state.selected_mut();
        ui.add(
            Slider::new(
                &mut cut.duration_sec,
                MIN_DURATION_SEC..=MAX_DURATION_SEC,
            )
            .text("Duration")
            .clamping(egui::SliderClamping::Always)
            .show_value(true)
            .custom_formatter(|v, _| format!("{v:.2} s")),
        );
    }
    ui.label(format!("Type: {}", state.selected().kind.as_str()));

    ui.add_space(4.0);
    if ui.button("Apply to all cuts").clicked() {
        state.apply_to_all_cuts(cut_count);
    }

    state.sanitize();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `TRANSITION_TYPES` from `packages/core/src/types/effects.ts`
    /// (lines 581-628), in order — the wire strings the kinds must match.
    const CORE_TRANSITION_TYPES: [&str; 46] = [
        "crossfade",
        "dipToBlack",
        "dipToWhite",
        "wipe",
        "slide",
        "zoom",
        "push",
        "circleReveal",
        "blur",
        "whipPan",
        "radialWipe",
        "pixelate",
        "glitch",
        "blinds",
        "diamondReveal",
        "spin",
        "flip",
        "splitReveal",
        "flash",
        "filmBurn",
        "mosaic",
        "ripple",
        "pageTurn",
        "colorSplit",
        "irisRound",
        "irisBox",
        "irisCross",
        "irisDiamond",
        "bandWipe",
        "barnDoor",
        "clockWipe",
        "gradientWipe",
        "filmDissolve",
        "additiveDissolve",
        "cubeSpin",
        "crossZoom",
        "pagePeel",
        "checkerboard",
        "checkerWipe",
        "inset",
        "split",
        "wedgeWipe",
        "randomBlocks",
        "randomWipe",
        "flipOver",
        "morphCut",
    ];

    // --- kind wire strings -------------------------------------------------

    #[test]
    fn kind_wire_strings_match_core_transition_types() {
        assert_eq!(TransitionKind::ALL.len(), 46);
        let wires: Vec<&str> = TransitionKind::ALL.iter().map(|k| k.as_str()).collect();
        assert_eq!(wires.as_slice(), CORE_TRANSITION_TYPES.as_slice());

        // The kinds named in the spec, spot-checked individually.
        assert_eq!(TransitionKind::Crossfade.as_str(), "crossfade");
        assert_eq!(TransitionKind::Wipe.as_str(), "wipe");
        assert_eq!(TransitionKind::Slide.as_str(), "slide");
        assert_eq!(TransitionKind::Zoom.as_str(), "zoom");
        assert_eq!(TransitionKind::Glitch.as_str(), "glitch");
        assert_eq!(TransitionKind::FilmDissolve.as_str(), "filmDissolve");
        assert_eq!(TransitionKind::AdditiveDissolve.as_str(), "additiveDissolve");

        // Round-trip every kind through its wire string.
        for kind in TransitionKind::ALL.iter().copied() {
            assert_eq!(TransitionKind::from_wire_str(kind.as_str()), Some(kind));
            assert_eq!(kind.wire_str(), kind.as_str());
            assert_eq!(kind.to_string(), kind.as_str());
            assert!(!kind.label().is_empty(), "{kind:?}");
        }

        // Serde uses the same wire strings.
        assert_eq!(
            serde_json::to_string(&TransitionKind::DipToBlack).unwrap(),
            "\"dipToBlack\""
        );
        assert_eq!(
            serde_json::from_str::<TransitionKind>("\"morphCut\"").unwrap(),
            TransitionKind::MorphCut
        );

        // Labels are button-ready and unique.
        use std::collections::BTreeSet;
        let labels: BTreeSet<&str> = TransitionKind::ALL.iter().map(|k| k.label()).collect();
        assert_eq!(labels.len(), 46);
    }

    #[test]
    fn kind_parsing_rejects_non_core_spellings() {
        // Core has no bare "dissolve" and is case-sensitive.
        assert_eq!(TransitionKind::from_wire_str("dissolve"), None);
        assert_eq!(TransitionKind::from_wire_str("crossFade"), None);
        assert_eq!(TransitionKind::from_wire_str("Crossfade"), None);
        assert_eq!(TransitionKind::from_wire_str(""), None);
        assert_eq!(TransitionKind::from_wire_str("wipe "), None);
        assert_eq!("glitch".parse::<TransitionKind>(), Ok(TransitionKind::Glitch));
        assert_eq!("nope".parse::<TransitionKind>(), Err(()));
        assert_eq!(TransitionKind::default(), TransitionKind::Crossfade);
    }

    // --- CutTransition basics ----------------------------------------------

    #[test]
    fn cut_transition_defaults_to_web_fallback() {
        let cut = CutTransition::default();
        assert_eq!(cut.kind, TransitionKind::Crossfade);
        assert_eq!(cut.duration_sec, 1.0);
        assert_eq!(cut.duration_sec, DEFAULT_DURATION_SEC);
        const { assert!(MIN_DURATION_SEC < DEFAULT_DURATION_SEC && DEFAULT_DURATION_SEC < MAX_DURATION_SEC) };
    }

    #[test]
    fn cut_transition_new_and_sanitize_clamp_duration() {
        assert_eq!(CutTransition::new(TransitionKind::Wipe, 0.75).duration_sec, 0.75);
        assert_eq!(CutTransition::new(TransitionKind::Wipe, 99.0).duration_sec, MAX_DURATION_SEC);
        assert_eq!(CutTransition::new(TransitionKind::Wipe, 0.0).duration_sec, MIN_DURATION_SEC);
        assert_eq!(CutTransition::new(TransitionKind::Wipe, -1.0).duration_sec, MIN_DURATION_SEC);
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                CutTransition::new(TransitionKind::Zoom, bad).duration_sec,
                DEFAULT_DURATION_SEC,
                "{bad}"
            );
        }

        let mut cut = CutTransition {
            kind: TransitionKind::Glitch,
            duration_sec: 42.0,
        };
        cut.sanitize();
        assert_eq!(cut.duration_sec, MAX_DURATION_SEC);
        assert_eq!(cut.kind, TransitionKind::Glitch, "sanitize leaves kind alone");
    }

    // --- state: selection / sync -------------------------------------------

    #[test]
    fn selected_is_default_without_inserting() {
        let mut state = TransitionsState::new();
        assert!(state.is_empty());
        assert_eq!(state.selected_cut, 0);
        assert_eq!(state.selected(), CutTransition::default());
        assert!(state.is_empty(), "reading the selection inserts nothing");

        state.set_selected_kind(TransitionKind::Zoom);
        assert_eq!(state.len(), 1);
        assert_eq!(state.selected().kind, TransitionKind::Zoom);
        state.set_selected_duration(99.0);
        assert_eq!(state.selected().duration_sec, MAX_DURATION_SEC);
    }

    #[test]
    fn sync_cut_count_materializes_prunes_and_clamps() {
        let mut state = TransitionsState::new();
        state.set_cut(0, CutTransition::new(TransitionKind::Wipe, 0.5));
        state.selected_cut = 7;

        state.sync_cut_count(3);
        assert_eq!(state.len(), 3);
        assert_eq!(state.get(0), Some(CutTransition::new(TransitionKind::Wipe, 0.5)));
        assert_eq!(state.get(1), Some(CutTransition::default()), "missing cuts default");
        assert_eq!(state.get(2), Some(CutTransition::default()));
        assert_eq!(state.selected_cut, 2, "selection clamped into range");

        state.sync_cut_count(1);
        assert_eq!(state.len(), 1, "stale cuts pruned");
        assert_eq!(state.selected_cut, 0);

        state.sync_cut_count(0);
        assert!(state.is_empty());
        assert_eq!(state.selected_cut, 0);
    }

    #[test]
    fn prev_next_selection_saturates_at_the_ends() {
        let mut state = TransitionsState::new();
        state.sync_cut_count(3);

        assert!(!state.select_prev(3), "already at the first cut");
        assert_eq!(state.selected_cut, 0);
        assert!(state.select_next(3));
        assert!(state.select_next(3));
        assert_eq!(state.selected_cut, 2);
        assert!(!state.select_next(3), "saturates at the last cut");
        assert_eq!(state.selected_cut, 2);
        assert!(state.select_prev(3));
        assert_eq!(state.selected_cut, 1);

        state.select_cut(99, 3);
        assert_eq!(state.selected_cut, 2, "select_cut clamps");

        let mut empty = TransitionsState::new();
        assert!(!empty.select_next(0));
        assert!(!empty.select_prev(0));
        assert_eq!(empty.selected_cut, 0);
    }

    // --- state: apply to all ------------------------------------------------

    #[test]
    fn apply_to_all_cuts_sets_every_cut() {
        let mut state = TransitionsState::new();
        state.sync_cut_count(3);
        state.set_cut(0, CutTransition::new(TransitionKind::Crossfade, 0.5));
        state.set_cut(2, CutTransition::new(TransitionKind::Zoom, 1.5));
        state.selected_cut = 1;
        state.set_cut(1, CutTransition::new(TransitionKind::Wipe, 0.75));

        state.apply_to_all_cuts(3);

        let expected = CutTransition::new(TransitionKind::Wipe, 0.75);
        assert_eq!(state.len(), 3);
        for index in 0..3 {
            assert_eq!(state.get(index), Some(expected), "cut {index}");
        }
    }

    #[test]
    fn apply_to_all_cuts_materializes_missing_and_prunes_stale() {
        // Only the selected cut was ever edited; applying still covers
        // every cut in range and drops cuts past the new end.
        let mut state = TransitionsState::new();
        state.set_cut(5, CutTransition::new(TransitionKind::Glitch, 2.0));
        state.selected_cut = 0;
        state.set_selected_kind(TransitionKind::Slide);
        state.set_selected_duration(0.25);

        state.apply_to_all_cuts(4);

        let expected = CutTransition::new(TransitionKind::Slide, 0.25);
        assert_eq!(state.len(), 4);
        for index in 0..4 {
            assert_eq!(state.get(index), Some(expected), "cut {index}");
        }
        assert_eq!(state.get(5), None, "stale cut pruned");

        state.apply_to_all_cuts(0);
        assert!(state.is_empty(), "no cuts in range, nothing stored");
    }

    // --- model conversion ----------------------------------------------------

    #[test]
    fn to_model_pair_transition_maps_all_fields() {
        let cut = CutTransition::new(TransitionKind::Wipe, 0.75);
        let model = cut.to_model("t1", "clipA", Some("clipB"));

        assert_eq!(model.id, "t1");
        assert_eq!(model.transition_type, "wipe");
        assert_eq!(model.duration, 0.75);
        assert_eq!(model.clip_a_id, "clipA");
        assert_eq!(model.clip_b_id.as_deref(), Some("clipB"));
        assert_eq!(model.edge, None);
        assert!(model.params.is_empty());
        assert!(model.extra.is_empty());

        // Serialised with the core/project key spellings; there is no
        // horizontal field on model::Transition to emit.
        let json = serde_json::to_string(&model).unwrap();
        assert!(json.contains("\"type\":\"wipe\""), "{json}");
        assert!(json.contains("\"clipAId\":\"clipA\""), "{json}");
        assert!(json.contains("\"clipBId\":\"clipB\""), "{json}");
        assert!(json.contains("\"duration\":0.75"), "{json}");
        assert!(!json.contains("horizontal"), "{json}");

        // Free-function form agrees.
        assert_eq!(to_model(&cut, "t1", "clipA", Some("clipB")), model);
    }

    #[test]
    fn to_model_without_clip_b_is_an_out_edge() {
        let cut = CutTransition::new(TransitionKind::DipToBlack, 0.5);
        let model = cut.to_model("t2", "clipA", None);

        assert_eq!(model.clip_a_id, "clipA");
        assert_eq!(model.clip_b_id, None);
        assert_eq!(model.edge.as_deref(), Some("out"));
        assert_eq!(model.transition_type, "dipToBlack");

        let json = serde_json::to_string(&model).unwrap();
        assert!(json.contains("\"edge\":\"out\""), "{json}");
        assert!(!json.contains("clipBId"), "{json}");
    }

    #[test]
    fn to_model_clamps_duration_without_mutating() {
        // Raw, unsanitised value (straight field write): conversion
        // clamps on its copy and leaves the input untouched.
        let cut = CutTransition {
            kind: TransitionKind::Zoom,
            duration_sec: 99.0,
        };
        let model = cut.to_model("t3", "a", Some("b"));
        assert_eq!(model.duration, MAX_DURATION_SEC);
        assert_eq!(cut.duration_sec, 99.0, "pure: input untouched");

        let nan_cut = CutTransition {
            kind: TransitionKind::Zoom,
            duration_sec: f64::NAN,
        };
        assert_eq!(nan_cut.to_model("t4", "a", Some("b")).duration, DEFAULT_DURATION_SEC);

        // Deterministic id derivation for callers that do not supply one.
        let derived = cut.to_model_for_clips("a", Some("b"));
        assert_eq!(derived.id, "transition-a-b");
        assert_eq!(derived.transition_type, "zoom");
        assert_eq!(cut.to_model_for_clips("a", None).id, "transition-a");
    }

    #[test]
    fn state_to_models_joins_consecutive_clip_ids() {
        let mut state = TransitionsState::new();
        state.sync_cut_count(3);
        state.set_cut(0, CutTransition::new(TransitionKind::Wipe, 0.5));
        state.set_cut(1, CutTransition::new(TransitionKind::Glitch, 1.5));
        // Cut 2 has no third clip below, so it cannot be converted here.

        let models = state.to_models(&["a", "b", "c"]);
        assert_eq!(models.len(), 2);

        assert_eq!(models[0].id, "transition-0");
        assert_eq!(models[0].clip_a_id, "a");
        assert_eq!(models[0].clip_b_id.as_deref(), Some("b"));
        assert_eq!(models[0].transition_type, "wipe");
        assert_eq!(models[0].duration, 0.5);

        assert_eq!(models[1].id, "transition-1");
        assert_eq!(models[1].clip_a_id, "b");
        assert_eq!(models[1].clip_b_id.as_deref(), Some("c"));
        assert_eq!(models[1].transition_type, "glitch");
        assert_eq!(models[1].duration, 1.5);

        // Per-cut conversion + missing-cut behaviour.
        let one = state.to_model(1, "custom", "b", Some("c")).unwrap();
        assert_eq!(one.id, "custom");
        assert_eq!(one.transition_type, "glitch");
        assert_eq!(state.to_model(9, "x", "a", Some("b")), None);

        // Fewer than two clips: no pairs to join.
        assert!(state.to_models(&["only"]).is_empty());
        assert!(state.to_models(&[]).is_empty());
    }

    // --- ffmpeg xfade args (T606) -------------------------------------------

    /// The supported subset and its ffmpeg `xfade` names — the mapping
    /// table [`build_xfade_args`] must honour exactly.
    const XFADE_EXPECTED: [(TransitionKind, &str); 10] = [
        (TransitionKind::Crossfade, "fade"),
        (TransitionKind::DipToBlack, "fadeblack"),
        (TransitionKind::DipToWhite, "fadewhite"),
        (TransitionKind::Wipe, "wipeleft"),
        (TransitionKind::Slide, "slideleft"),
        (TransitionKind::Zoom, "zoomin"),
        (TransitionKind::CircleReveal, "circleopen"),
        (TransitionKind::RadialWipe, "radial"),
        (TransitionKind::Pixelate, "pixelize"),
        (TransitionKind::FilmDissolve, "dissolve"),
    ];

    #[test]
    fn xfade_mapping_table_covers_exactly_the_supported_subset() {
        assert_eq!(XFADE_TRANSITIONS.len(), XFADE_EXPECTED.len());
        assert_eq!(XFADE_TRANSITIONS.as_slice(), XFADE_EXPECTED.as_slice());

        // Names are unique, ffmpeg-shaped (lowercase, no spaces/colons,
        // so they can sit verbatim after `transition=`), and each kind
        // appears at most once.
        use std::collections::{BTreeSet, HashSet};
        let names: BTreeSet<&str> = XFADE_TRANSITIONS.iter().map(|(_, name)| *name).collect();
        assert_eq!(names.len(), XFADE_TRANSITIONS.len(), "xfade names unique");
        // TransitionKind is Hash but not Ord, so it cannot go in a BTreeSet.
        let kinds: HashSet<TransitionKind> =
            XFADE_TRANSITIONS.iter().map(|(kind, _)| *kind).collect();
        assert_eq!(kinds.len(), XFADE_TRANSITIONS.len(), "kinds unique");
        for (_, name) in XFADE_TRANSITIONS {
            assert!(!name.is_empty());
            assert!(
                name.chars().all(|c| c.is_ascii_lowercase()),
                "ffmpeg xfade name {name:?}"
            );
        }

        // Direct lookup agrees with the table.
        for (kind, name) in XFADE_EXPECTED {
            assert_eq!(xfade_transition_name(kind), Some(name), "{kind:?}");
        }

        // Every other kind is unsupported: build_xfade_args/docs claim
        // only this subset, so the remaining 36 kinds must all be None.
        for kind in TransitionKind::ALL.iter().copied() {
            if !XFADE_EXPECTED.iter().any(|(supported, _)| *supported == kind) {
                assert_eq!(xfade_transition_name(kind), None, "{kind:?} unsupported");
                assert_eq!(
                    build_xfade_args(&CutTransition::new(kind, 1.0), 0.0),
                    None,
                    "{kind:?} unsupported"
                );
            }
        }
        // Spot-check the documented deliberate exclusions.
        assert_eq!(xfade_transition_name(TransitionKind::Push), None);
        assert_eq!(xfade_transition_name(TransitionKind::AdditiveDissolve), None);
        assert_eq!(xfade_transition_name(TransitionKind::MorphCut), None);
        assert_eq!(xfade_transition_name(TransitionKind::Glitch), None);
    }

    #[test]
    fn build_xfade_args_formats_the_mapping_table() {
        for (kind, name) in XFADE_EXPECTED {
            let cut = CutTransition::new(kind, 0.75);
            assert_eq!(
                build_xfade_args(&cut, 12.25),
                Some(vec![format!(
                    "xfade=transition={name}:duration=0.75:offset=12.25"
                )]),
                "{kind:?}"
            );
        }

        // The headline cases from the spec.
        assert_eq!(
            build_xfade_args(&CutTransition::default(), 4.5),
            Some(vec!["xfade=transition=fade:duration=1:offset=4.5".to_string()])
        );
        assert_eq!(
            build_xfade_args(&CutTransition::new(TransitionKind::Wipe, 1.0), 0.0),
            Some(vec!["xfade=transition=wipeleft:duration=1:offset=0".to_string()])
        );
        assert_eq!(
            build_xfade_args(&CutTransition::new(TransitionKind::FilmDissolve, 2.0), 3.0),
            Some(vec!["xfade=transition=dissolve:duration=2:offset=3".to_string()])
        );
    }

    #[test]
    fn build_xfade_args_clamps_duration_without_mutating() {
        // Raw, unsanitised duration (straight field write): clamped on
        // the copy that reaches the filter string, input untouched.
        let cut = CutTransition {
            kind: TransitionKind::Crossfade,
            duration_sec: 99.0,
        };
        assert_eq!(
            build_xfade_args(&cut, 1.0),
            Some(vec!["xfade=transition=fade:duration=2:offset=1".to_string()])
        );
        assert_eq!(cut.duration_sec, 99.0, "pure: input untouched");

        let low = CutTransition {
            kind: TransitionKind::Crossfade,
            duration_sec: 0.0,
        };
        assert_eq!(
            build_xfade_args(&low, 1.0),
            Some(vec!["xfade=transition=fade:duration=0.1:offset=1".to_string()])
        );

        // Non-finite duration falls back to the 1s default, like
        // clamp_duration_sec everywhere else in this module.
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let cut = CutTransition {
                kind: TransitionKind::Wipe,
                duration_sec: bad,
            };
            assert_eq!(
                build_xfade_args(&cut, 1.0),
                Some(vec!["xfade=transition=wipeleft:duration=1:offset=1".to_string()]),
                "{bad}"
            );
            assert!(cut.duration_sec.is_nan() || cut.duration_sec.is_infinite());
        }
    }

    #[test]
    fn build_xfade_args_rejects_invalid_offset_and_unsupported_kind() {
        let cut = CutTransition::new(TransitionKind::Crossfade, 1.0);
        for bad in [-1.0, -0.1, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(build_xfade_args(&cut, bad), None, "offset {bad}");
        }
        // -0.0 is a valid zero offset and renders as `0`, not `-0`.
        assert_eq!(
            build_xfade_args(&cut, -0.0),
            Some(vec!["xfade=transition=fade:duration=1:offset=0".to_string()])
        );
        // Unsupported kind stays None even at a valid offset/duration.
        assert_eq!(
            build_xfade_args(&CutTransition::new(TransitionKind::Glitch, 1.0), 2.0),
            None
        );
    }

    #[test]
    fn build_xfade_args_emits_one_label_free_filter_element() {
        let args = build_xfade_args(&CutTransition::new(TransitionKind::Slide, 0.5), 7.25)
            .expect("slide is supported");
        assert_eq!(args.len(), 1, "single filter element for the caller's graph");
        let arg = &args[0];
        assert!(arg.starts_with("xfade=transition="), "{arg}");
        // No invented stream labels, flag names or whitespace: the
        // caller places this between its own `[inA][inB]`/`[out]` labels.
        assert!(!arg.contains('[') && !arg.contains(']'), "{arg}");
        assert!(!arg.contains(|c: char| c.is_whitespace()), "{arg}");
        assert!(!arg.starts_with('-'), "{arg}");
    }
}
