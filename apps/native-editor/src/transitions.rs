//! Transitions panel prototype (T537): per-cut transition kind/duration
//! state, an egui panel for editing it, pure conversion to
//! [`crate::model::Transition`], and a pure ffmpeg `xfade` filter-arg
//! builder ([`build_xfade_args`], T606) for the subset of kinds with a
//! direct `xfade` equivalent.
//!
//! Clip-edge windows (T735): [`transition_window`] /
//! [`transition_progress_at`] are pure timeline helpers locating a
//! clip's in-/out-transition span and the eased progress inside it.
//! Neither project model carries per-clip transition fields
//! (`model::Clip` and `timeline::TimelineClip` have none) — transitions
//! live on `Track.transitions` (`model::Transition`, pair or edge) — so
//! [`transition_for_clip`] reads one clip's in/out transition out of
//! that list and [`CutTransition::from_model`] converts it to the view.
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

    /// Convert a project-file [`model::Transition`] back to a cut
    /// transition. Pure.
    ///
    /// `None` when `transition_type` is not a known core wire string
    /// (see [`TransitionKind::from_wire_str`]) — unknown kinds are never
    /// coerced to a default. The duration is sanitised on the way in
    /// ([`clamp_duration_sec`]: `0.1..=2.0`, non-finite -> 1s). Lossy in
    /// the same places [`Self::to_model`] is: clip ids, `edge`, `params`
    /// and `extra` have no counterpart on [`CutTransition`] and are
    /// dropped, so use [`transition_for_clip`] when the edge matters.
    pub fn from_model(transition: &model::Transition) -> Option<Self> {
        let kind = TransitionKind::from_wire_str(&transition.transition_type)?;
        Some(Self::new(kind, transition.duration))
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

/// Free-function form of [`CutTransition::from_model`]: convert a
/// project-file [`model::Transition`] to the view, or `None` for an
/// unknown kind. Pure.
pub fn from_model(transition: &model::Transition) -> Option<CutTransition> {
    CutTransition::from_model(transition)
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

// ---------------------------------------------------------------------------
// Clip-edge windows + progress (T735)
// ---------------------------------------------------------------------------

/// Which end of a clip a transition sits on: its first span (in) or its
/// last span (out). Mirrors `model::Transition.edge` (`"in"` / `"out"`):
/// a pair transition (`clipAId` + `clipBId`, no `edge`) is the out
/// transition of clip A and the in transition of clip B.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TransitionEdge {
    /// First `D` seconds of the clip.
    #[default]
    In,
    /// Last `D` seconds of the clip.
    Out,
}

impl TransitionEdge {
    /// The `model::Transition.edge` spelling: `"in"` / `"out"`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::In => "in",
            Self::Out => "out",
        }
    }

    /// Parse a `model::Transition.edge` string (exact, case-sensitive);
    /// anything else — including a pair transition's absent edge — is
    /// `None` here (callers derive a pair's edge from the clip side,
    /// see [`transition_for_clip`]).
    pub fn from_model_str(edge: &str) -> Option<Self> {
        match edge {
            "in" => Some(Self::In),
            "out" => Some(Self::Out),
            _ => None,
        }
    }
}

/// Sanitise a timeline-seconds input the way `timeline` does: finite
/// and positive values pass through, everything else (negative,
/// `-0.0`, non-finite) reads as `0.0`.
fn sanitize_non_negative_f64(value: f64) -> f64 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        0.0
    }
}

/// The transition duration that actually fits on a clip, in seconds:
/// the panel-clamped duration capped at half the clip.
///
/// This module previously had no clip-relative clamp (only the panel's
/// global `0.1..=2.0` in [`clamp_duration_sec`]), so this defines it:
/// `D_eff = min(clamp_duration_sec(transition_duration_sec),
/// clip_duration_sec / 2)`. Capping each side at half the clip means a
/// clip's in- and out-windows can never overlap — at saturation they
/// meet exactly at the clip midpoint.
///
/// Sanitising: a non-finite or negative `clip_duration_sec` counts as
/// `0.0` (so `D_eff` is `0.0`); a finite `transition_duration_sec`
/// `<= 0.0` is an explicit "no transition" (`0.0`, *not* the panel
/// minimum — callers wanting none should say so), while a non-finite
/// transition duration falls back like everywhere else here
/// ([`clamp_duration_sec`] -> 1s, then the half-clip cap). On a clip
/// shorter than `0.2`s the cap can push `D_eff` below
/// [`MIN_DURATION_SEC`]; that degenerate window is still well-defined.
/// Pure.
pub fn effective_transition_duration_sec(
    clip_duration_sec: f64,
    transition_duration_sec: f64,
) -> f64 {
    let clip_duration_sec = sanitize_non_negative_f64(clip_duration_sec);
    if clip_duration_sec == 0.0 {
        return 0.0;
    }
    if transition_duration_sec.is_finite() && transition_duration_sec <= 0.0 {
        return 0.0;
    }
    clamp_duration_sec(transition_duration_sec).min(clip_duration_sec / 2.0)
}

/// The timeline window `(start_sec, end_sec)` a clip's in- or
/// out-transition occupies: the first `D` seconds of the clip for
/// [`TransitionEdge::In`], the last `D` seconds for
/// [`TransitionEdge::Out`], with `D` from
/// [`effective_transition_duration_sec`].
///
/// `clip_start_sec` and `clip_duration_sec` are sanitised like
/// `timeline` clips (non-finite/negative -> `0.0`). With no effective
/// transition (`D == 0.0`, e.g. a zero duration, a zero-length clip, or
/// a `0.0` transition duration) the window is empty at the clip's edge:
/// `(start, start)` for in, `(end, end)` for out. Pure.
pub fn transition_window(
    clip_start_sec: f64,
    clip_duration_sec: f64,
    transition_duration_sec: f64,
    edge: TransitionEdge,
) -> (f64, f64) {
    let start_sec = sanitize_non_negative_f64(clip_start_sec);
    let clip_duration_sec = sanitize_non_negative_f64(clip_duration_sec);
    let duration_sec = effective_transition_duration_sec(clip_duration_sec, transition_duration_sec);
    match edge {
        TransitionEdge::In => (start_sec, start_sec + duration_sec),
        TransitionEdge::Out => {
            let end_sec = start_sec + clip_duration_sec;
            (end_sec - duration_sec, end_sec)
        }
    }
}

/// [`transition_window`] for a [`CutTransition`]: reads (never mutates)
/// its kind/duration and windows by `edge`. Pure.
pub fn transition_window_for_cut(
    clip_start_sec: f64,
    clip_duration_sec: f64,
    cut: &CutTransition,
    edge: TransitionEdge,
) -> (f64, f64) {
    transition_window(clip_start_sec, clip_duration_sec, cut.duration_sec, edge)
}

/// Ease a raw `0.0..=1.0` transition progress value: the smoothstep
/// polynomial `t * t * (3 - 2t)`.
///
/// This module had no easing function before T735 (the panel/xfade
/// code never needs one), so this is the one canonical curve
/// [`transition_progress_at`] applies — there was nothing to reuse.
/// Input is clamped: `<= 0.0` (and NaN) -> `0.0`, `>= 1.0` -> `1.0`;
/// `0.0`, `0.5` and `1.0` map to exactly `0.0`, `0.5` and `1.0`, and
/// the curve is monotonic on `0.0..=1.0`. Pure.
pub fn ease_transition(t: f32) -> f32 {
    if !(t > 0.0) {
        0.0
    } else if t >= 1.0 {
        1.0
    } else {
        t * t * (3.0 - 2.0 * t)
    }
}

/// Eased `0.0..=1.0` progress of `time_sec` through a transition
/// `window` (as returned by [`transition_window`]): `0.0` at/before
/// the window start, `1.0` at/after its end, [`ease_transition`]
/// applied in between.
///
/// Degenerate windows are a step: an empty or inverted window reads
/// `0.0` before its start and `1.0` from its start on (the limit of
/// the clamped ramp as the width -> 0, and what a `D == 0.0` "no
/// transition" window should report past the clip edge). Non-finite
/// window bounds are sanitised (start -> `0.0`, end -> start, i.e. the
/// step case); a NaN `time_sec` reads `0.0`, `+inf` reads `1.0` and
/// `-inf` reads `0.0` (for any finite window). Pure.
pub fn transition_progress_at(time_sec: f64, window: (f64, f64)) -> f32 {
    let start_sec = if window.0.is_finite() { window.0 } else { 0.0 };
    let end_sec = if window.1.is_finite() { window.1 } else { start_sec };
    if !(end_sec > start_sec) {
        return if time_sec >= start_sec { 1.0 } else { 0.0 };
    }
    let raw = ((time_sec - start_sec) / (end_sec - start_sec)).clamp(0.0, 1.0);
    ease_transition(raw as f32)
}

/// Whether `transition` is the `edge` transition of clip `clip_id`:
/// an explicit edge transition on clip A (`edge` `"in"`/`"out"`), or —
/// for a pair transition with no `edge` — the clip-B (in) / clip-A
/// (out) side of the pair.
fn transition_matches_edge(
    transition: &model::Transition,
    clip_id: &str,
    edge: TransitionEdge,
) -> bool {
    let edge_str = transition.edge.as_deref();
    let is_clip_a = transition.clip_a_id == clip_id;
    match edge {
        TransitionEdge::In => {
            (is_clip_a && edge_str == Some("in"))
                || (edge_str.is_none() && transition.clip_b_id.as_deref() == Some(clip_id))
        }
        TransitionEdge::Out => {
            is_clip_a
                && (edge_str == Some("out")
                    || (edge_str.is_none() && transition.clip_b_id.is_some()))
        }
    }
}

/// The in- or out-transition of clip `clip_id` from a track's
/// `transitions` list (`Track.transitions` — `model::Clip` itself has
/// no transition fields to read), converted to the panel view. Pure.
///
/// The first matching transition (see `transition_matches_edge`) with
/// a known kind wins; matching transitions with an unknown
/// `transition_type` is skipped, never coerced. `None` when nothing
/// matches (or `clip_id` is empty). The returned duration is
/// panel-sanitised ([`clamp_duration_sec`]) and, when
/// `clip_duration_sec` is finite and positive, capped at the clip
/// duration — the storage-level cap; the *window* cap (half the clip
/// per side) lives in [`effective_transition_duration_sec`], applied
/// when a window is computed, not here.
pub fn transition_for_clip(
    clip_id: &str,
    transitions: &[model::Transition],
    edge: TransitionEdge,
    clip_duration_sec: f64,
) -> Option<CutTransition> {
    if clip_id.is_empty() {
        return None;
    }
    let mut cut = transitions
        .iter()
        .filter(|transition| transition_matches_edge(transition, clip_id, edge))
        .find_map(|transition| CutTransition::from_model(transition))?;
    let clip_duration_sec = sanitize_non_negative_f64(clip_duration_sec);
    if clip_duration_sec > 0.0 && cut.duration_sec > clip_duration_sec {
        cut.duration_sec = clip_duration_sec;
    }
    Some(cut)
}

/// [`transition_window`] for the `edge` transition of clip `clip_id`
/// found in `transitions` (see [`transition_for_clip`]): the clip's
/// edge window in timeline seconds. When the clip has no such
/// transition the window is empty at that clip edge (exactly what
/// [`transition_window`] returns for a `0.0` transition duration).
/// Pure.
pub fn transition_window_for_clip(
    clip_start_sec: f64,
    clip_duration_sec: f64,
    clip_id: &str,
    transitions: &[model::Transition],
    edge: TransitionEdge,
) -> (f64, f64) {
    match transition_for_clip(clip_id, transitions, edge, clip_duration_sec) {
        Some(cut) => transition_window_for_cut(clip_start_sec, clip_duration_sec, &cut, edge),
        None => transition_window(clip_start_sec, clip_duration_sec, 0.0, edge),
    }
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

    // --- clip-edge windows + progress + model read-back (T735)--------------

    fn model_transition(
        id: &str,
        clip_a_id: &str,
        clip_b_id: Option<&str>,
        edge: Option<&str>,
        transition_type: &str,
        duration: f64,
    ) -> crate::model::Transition {
        crate::model::Transition {
            id: id.to_string(),
            clip_a_id: clip_a_id.to_string(),
            clip_b_id: clip_b_id.map(str::to_string),
            edge: edge.map(str::to_string),
            transition_type: transition_type.to_string(),
            duration,
            params: std::collections::BTreeMap::new(),
            extra: std::collections::BTreeMap::new(),
        }
    }

    #[test]
    fn effective_duration_clamps_to_panel_range_then_half_the_clip() {
        // Panel range (`0.1..=2.0`) binds on a long clip.
        assert_eq!(effective_transition_duration_sec(10.0, 1.0), 1.0);
        assert_eq!(effective_transition_duration_sec(10.0, 99.0), MAX_DURATION_SEC);
        assert_eq!(effective_transition_duration_sec(10.0, 0.05), MIN_DURATION_SEC);

        // Half-the-clip cap binds on a short clip (transition longer
        // than the clip, and longer than half of it).
        assert_eq!(effective_transition_duration_sec(1.0, 2.0), 0.5);
        assert_eq!(effective_transition_duration_sec(0.4, 2.0), 0.2);
        assert_eq!(
            effective_transition_duration_sec(0.1, 1.0),
            0.05,
            "degenerate tiny clip: cap goes below the panel minimum"
        );

        // Explicit no-transition and degenerate clips.
        assert_eq!(effective_transition_duration_sec(4.0, 0.0), 0.0);
        assert_eq!(effective_transition_duration_sec(4.0, -1.0), 0.0);
        assert_eq!(effective_transition_duration_sec(0.0, 1.0), 0.0);
        assert_eq!(effective_transition_duration_sec(-5.0, 1.0), 0.0);
        assert_eq!(effective_transition_duration_sec(f64::NAN, 1.0), 0.0);

        // Non-finite transition duration -> the 1s default, half-capped.
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(effective_transition_duration_sec(10.0, bad), 1.0, "{bad}");
            assert_eq!(effective_transition_duration_sec(1.0, bad), 0.5, "{bad}");
        }
    }

    #[test]
    fn transition_window_in_is_first_d_out_is_last_d() {
        assert_eq!(
            transition_window(10.0, 4.0, 1.0, TransitionEdge::In),
            (10.0, 11.0)
        );
        assert_eq!(
            transition_window(10.0, 4.0, 1.0, TransitionEdge::Out),
            (13.0, 14.0)
        );

        // Transition longer than the clip: D clamps to half per side,
        // so the two windows touch at the midpoint and never overlap.
        let in_window = transition_window(0.0, 1.0, 2.0, TransitionEdge::In);
        let out_window = transition_window(0.0, 1.0, 2.0, TransitionEdge::Out);
        assert_eq!(in_window, (0.0, 0.5));
        assert_eq!(out_window, (0.5, 1.0));
        assert_eq!(in_window.1, out_window.0, "windows meet at the midpoint");

        // No transition: empty window at the respective clip edge.
        assert_eq!(
            transition_window(10.0, 4.0, 0.0, TransitionEdge::In),
            (10.0, 10.0)
        );
        assert_eq!(
            transition_window(10.0, 4.0, 0.0, TransitionEdge::Out),
            (14.0, 14.0)
        );
        assert_eq!(
            transition_window(3.0, 0.0, 1.0, TransitionEdge::In),
            (3.0, 3.0)
        );
        assert_eq!(
            transition_window(3.0, 0.0, 1.0, TransitionEdge::Out),
            (3.0, 3.0)
        );

        // Sanitised start/duration (timeline convention: bad -> 0).
        assert_eq!(
            transition_window(-5.0, 4.0, 1.0, TransitionEdge::In),
            (0.0, 1.0)
        );
        assert_eq!(
            transition_window(f64::NAN, 4.0, 1.0, TransitionEdge::In),
            (0.0, 1.0)
        );
        assert_eq!(
            transition_window(10.0, f64::NAN, 1.0, TransitionEdge::Out),
            (10.0, 10.0)
        );

        // Cut form agrees with the scalar form and does not mutate.
        let cut = CutTransition::new(TransitionKind::Wipe, 1.0);
        assert_eq!(
            transition_window_for_cut(10.0, 4.0, &cut, TransitionEdge::Out),
            transition_window(10.0, 4.0, 1.0, TransitionEdge::Out)
        );
        let raw_zero = CutTransition {
            kind: TransitionKind::Wipe,
            duration_sec: 0.0,
        };
        assert_eq!(
            transition_window_for_cut(10.0, 4.0, &raw_zero, TransitionEdge::In),
            (10.0, 10.0),
            "a raw 0 duration reads as no transition here"
        );
        assert_eq!(raw_zero.duration_sec, 0.0, "pure: input untouched");
    }

    #[test]
    fn ease_transition_endpoints_and_monotonicity() {
        assert_eq!(ease_transition(0.0), 0.0);
        assert_eq!(ease_transition(0.5), 0.5);
        assert_eq!(ease_transition(1.0), 1.0);
        assert_eq!(ease_transition(0.25), 0.15625);
        assert_eq!(ease_transition(0.75), 0.84375);

        // Clamped outside the unit interval; NaN reads as not started.
        assert_eq!(ease_transition(-1.0), 0.0);
        assert_eq!(ease_transition(2.0), 1.0);
        assert_eq!(ease_transition(f32::NAN), 0.0);
        assert_eq!(ease_transition(f32::INFINITY), 1.0);
        assert_eq!(ease_transition(f32::NEG_INFINITY), 0.0);

        let mut previous = 0.0f32;
        for i in 0..=20 {
            let eased = ease_transition(i as f32 / 20.0);
            assert!(eased >= previous, "monotonic at step {i}");
            assert!((0.0..=1.0).contains(&eased));
            previous = eased;
        }
        assert_eq!(previous, 1.0);
    }

    #[test]
    fn transition_progress_at_zero_mid_one_and_outside_the_window() {
        let window = (10.0, 11.0);
        assert_eq!(transition_progress_at(9.5, window), 0.0, "before");
        assert_eq!(transition_progress_at(10.0, window), 0.0, "at start");
        assert_eq!(transition_progress_at(10.25, window), 0.15625, "eased quarter");
        assert_eq!(transition_progress_at(10.5, window), 0.5, "mid");
        assert_eq!(transition_progress_at(11.0, window), 1.0, "at end");
        assert_eq!(transition_progress_at(99.0, window), 1.0, "after");

        // Clip-local windows work the same (no >= 0 assumption).
        assert_eq!(transition_progress_at(1.0, (0.0, 2.0)), 0.5);

        // Empty/inverted windows are a step at their start.
        assert_eq!(transition_progress_at(4.99, (5.0, 5.0)), 0.0);
        assert_eq!(transition_progress_at(5.0, (5.0, 5.0)), 1.0);
        assert_eq!(transition_progress_at(6.0, (5.0, 5.0)), 1.0);
        assert_eq!(transition_progress_at(10.5, (11.0, 10.0)), 0.0);
        assert_eq!(transition_progress_at(11.0, (11.0, 10.0)), 1.0);

        // Non-finite inputs.
        assert_eq!(transition_progress_at(f64::NAN, window), 0.0);
        assert_eq!(transition_progress_at(f64::INFINITY, window), 1.0);
        assert_eq!(transition_progress_at(f64::NEG_INFINITY, window), 0.0);
        assert_eq!(transition_progress_at(0.5, (f64::NAN, f64::NAN)), 1.0);
        assert_eq!(transition_progress_at(-1.0, (f64::NAN, f64::NAN)), 0.0);
    }

    #[test]
    fn edge_spellings_match_model_edge_strings() {
        assert_eq!(TransitionEdge::default(), TransitionEdge::In);
        assert_eq!(TransitionEdge::In.as_str(), "in");
        assert_eq!(TransitionEdge::Out.as_str(), "out");
        assert_eq!(TransitionEdge::from_model_str("in"), Some(TransitionEdge::In));
        assert_eq!(TransitionEdge::from_model_str("out"), Some(TransitionEdge::Out));
        for bad in ["IN", "In", "", " in", "side"] {
            assert_eq!(TransitionEdge::from_model_str(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn from_model_round_trips_and_rejects_unknown_kinds() {
        let cut = CutTransition::new(TransitionKind::Wipe, 0.75);
        let model = cut.to_model("t1", "a", Some("b"));
        assert_eq!(CutTransition::from_model(&model), Some(cut));
        assert_eq!(from_model(&model), Some(cut));

        // Unknown wire strings are None, never coerced to a default.
        for bad_type in ["dissolve", "nope", "", "Crossfade"] {
            let bad = model_transition("t2", "a", Some("b"), None, bad_type, 0.5);
            assert_eq!(CutTransition::from_model(&bad), None, "{bad_type:?}");
        }

        // Duration sanitised on the way in, like the panel everywhere.
        let long = model_transition("t3", "a", Some("b"), None, "zoom", 99.0);
        assert_eq!(
            CutTransition::from_model(&long),
            Some(CutTransition::new(TransitionKind::Zoom, MAX_DURATION_SEC))
        );
        let nan = model_transition("t4", "a", Some("b"), None, "zoom", f64::NAN);
        assert_eq!(
            CutTransition::from_model(&nan),
            Some(CutTransition::new(TransitionKind::Zoom, DEFAULT_DURATION_SEC))
        );
    }

    #[test]
    fn transition_for_clip_reads_pair_and_edge_transitions() {
        let transitions = vec![
            model_transition("t-pair", "a", Some("b"), None, "wipe", 0.75),
            model_transition("t-in", "c", None, Some("in"), "zoom", 0.5),
            model_transition("t-out", "d", None, Some("out"), "dipToBlack", 0.25),
            model_transition("t-bad", "e", Some("f"), None, "dissolve", 1.0),
            model_transition("t-good", "e", Some("g"), None, "glitch", 1.25),
            model_transition("t-long", "h", Some("i"), None, "slide", 99.0),
        ];
        let wipe = CutTransition::new(TransitionKind::Wipe, 0.75);
        // Pair transition: out of clip A, in of clip B.
        assert_eq!(
            transition_for_clip("b", &transitions, TransitionEdge::In, 10.0),
            Some(wipe)
        );
        assert_eq!(
            transition_for_clip("a", &transitions, TransitionEdge::Out, 10.0),
            Some(wipe)
        );
        assert_eq!(transition_for_clip("a", &transitions, TransitionEdge::In, 10.0), None);
        assert_eq!(transition_for_clip("b", &transitions, TransitionEdge::Out, 10.0), None);

        // Explicit edge transitions.
        assert_eq!(
            transition_for_clip("c", &transitions, TransitionEdge::In, 10.0),
            Some(CutTransition::new(TransitionKind::Zoom, 0.5))
        );
        assert_eq!(transition_for_clip("c", &transitions, TransitionEdge::Out, 10.0), None);
        assert_eq!(
            transition_for_clip("d", &transitions, TransitionEdge::Out, 10.0),
            Some(CutTransition::new(TransitionKind::DipToBlack, 0.25))
        );
        assert_eq!(transition_for_clip("d", &transitions, TransitionEdge::In, 10.0), None);

        // Unknown-kind matches are skipped for the next known match,
        // and are None when no known match remains.
        assert_eq!(
            transition_for_clip("e", &transitions, TransitionEdge::Out, 10.0),
            Some(CutTransition::new(TransitionKind::Glitch, 1.25))
        );
        assert_eq!(transition_for_clip("f", &transitions, TransitionEdge::In, 10.0), None);

        // Storage cap: panel clamp first, then the clip duration when
        // it is usable; an unusable clip duration leaves the panel value.
        assert_eq!(
            transition_for_clip("h", &transitions, TransitionEdge::Out, 10.0),
            Some(CutTransition::new(TransitionKind::Slide, MAX_DURATION_SEC))
        );
        assert_eq!(
            transition_for_clip("h", &transitions, TransitionEdge::Out, 0.5),
            Some(CutTransition {
                kind: TransitionKind::Slide,
                duration_sec: 0.5,
            })
        );
        assert_eq!(
            transition_for_clip("a", &transitions, TransitionEdge::Out, f64::NAN),
            Some(wipe)
        );

        assert_eq!(transition_for_clip("", &transitions, TransitionEdge::In, 10.0), None);
        assert_eq!(transition_for_clip("zzz", &transitions, TransitionEdge::In, 10.0), None);
        assert_eq!(transition_for_clip("a", &[], TransitionEdge::Out, 10.0), None);
    }

    #[test]
    fn transition_window_for_clip_combines_lookup_and_window() {
        let transitions = vec![model_transition(
            "t-pair",
            "a",
            Some("b"),
            None,
            "wipe",
            0.75,
        )];
        assert_eq!(
            transition_window_for_clip(4.0, 10.0, "b", &transitions, TransitionEdge::In),
            (4.0, 4.75)
        );
        assert_eq!(
            transition_window_for_clip(0.0, 10.0, "a", &transitions, TransitionEdge::Out),
            (9.25, 10.0)
        );
        // No such transition: empty window pinned to the clip edge.
        assert_eq!(
            transition_window_for_clip(0.0, 10.0, "a", &transitions, TransitionEdge::In),
            (0.0, 0.0)
        );
        assert_eq!(
            transition_window_for_clip(0.0, 10.0, "zzz", &transitions, TransitionEdge::Out),
            (10.0, 10.0)
        );

        // End to end: window midpoint progresses to eased 0.5.
        let window = transition_window_for_clip(4.0, 10.0, "b", &transitions, TransitionEdge::In);
        assert_eq!(transition_progress_at(4.375, window), 0.5);
    }
}
