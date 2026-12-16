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
//! Shared pair windows (T778): per-clip windows computed independently
//! can differ in length at one cut when the two clip durations differ,
//! so [`shared_pair_transition_duration`] / [`pair_transition_windows`]
//! give the A-out and B-in sides ONE shared duration, and
//! [`transition_for_pair`] resolves the single transition governing a
//! cut (exact pair first, then edge fallback).
//!
//! Transition handle geometry (T1783): [`transition_handles`] /
//! [`TransitionHandles`] / [`handles_fit`] are pure data for a
//! transition centred on a cut — how much handle exists on each side
//! of the cut inside the neighbouring clips, and the duration that
//! geometry allows. No timeline handles are drawn or dragged here;
//! rendering/interaction stays with the timeline caller.
//!
//! Transition alignment (T2413, MIGRATION 3.6.4): pair windows sit
//! on their cut per [`TransitionAlignment`] (`model::TransitionAlignment`,
//! re-exported here): `Start` is `[cut, cut + D]`, `Center` (the
//! default — absent `params.alignment` in web project JSON) is the
//! centred `[cut - D / 2, cut + D / 2]`, and `End` is
//! `[cut - D, cut]`, mirroring `TransitionEngine.getTransitionWindow`
//! in `packages/core/src/video/transition-engine.ts`. Stored cuts
//! carry it on [`CutTransition::alignment`]; project persistence is
//! `params.alignment` via `model::Transition::alignment` /
//! `set_alignment` (never a top-level field), so Center keeps the
//! pre-T2413 empty `params` and every centred golden below. The
//! scalar helpers gained `*_aligned` forms plus
//! [`transition_window_at_cut`]; the unaligned names delegate with
//! Center. Clip-edge windows ([`transition_window`]) and the shared
//! pair halves ([`pair_transition_windows`]) are unaffected: web
//! alignment applies to pair cuts only (the web inspector hides it
//! for edge transitions), and each pair half is already one side.
//!
//! Per-kind defaults (T872): [`TRANSITION_KIND_INFOS`] gives every
//! [`TransitionKind`] its own display name (the [`TransitionKind::label`]
//! strings), default duration and `[min, max]` duration range — all
//! nested inside the global `0.1..=2.0`s panel range — via
//! [`kind_info`] / [`default_duration_for`] / [`clamp_duration_for`].
//! The global [`clamp_duration_sec`] stays for compatibility (the
//! existing panel / [`CutTransition::new`] / [`CutTransition::sanitize`]
//! paths keep using it); new code that knows the kind should prefer
//! the per-kind clamp/defaults, which supersede the global range
//! wherever they are narrower.
//!
//! Global presets + per-kind panel clamp (T1743; params/alignment
//! carried since T2877, MIGRATION 3.6.4): the panel's duration
//! controls are now bounded by the SELECTED kind's own range via
//! [`clamp_transition_duration`] (the audit found the
//! slider/setters using only the global range), and
//! [`TransitionPreset`] + [`apply_preset_to_state`] / [`save_presets`]
//! / [`load_presets`] give named, persistable presets (per-user
//! config JSON, atomic temp+rename saves, missing file loads as
//! empty), sanitised per-kind on save/load and on apply. Web
//! presets (`packages/core/src/video/transition-presets.ts`
//! `TransitionPreset`) carry `params: Record<string, unknown>` —
//! `buildTransitionAtCut` there reads `params.alignment` and
//! clones the rest verbatim — so a native preset likewise carries
//! [`TransitionPreset::params`] plus [`TransitionPreset::alignment`]
//! (the lifted `params.alignment`, mirroring
//! [`CutTransition`]): applying a preset that carries them writes
//! them onto the selected cut, while a pre-T2877 preset carrying
//! neither leaves the cut's alignment/params exactly as they were
//! (absent serialises as absent, so old files stay byte-identical).
//!
//! Transition cards + per-kind params (T2517, MIGRATION 3.6.4):
//! the Transitions window kind grid is now a 3-column card grid
//! (one card per kind: a decorative two-tone painted swatch, the
//! display name, and the web card description from
//! [`TransitionKindInfo::description`] — ported from
//! `apps/web/src/bridges/transition-cards.ts` `TRANSITION_CARDS`);
//! clicking a card writes through
//! [`TransitionsState::set_selected_kind`]. Below the duration
//! controls (window panel and inspector section alike), segmented
//! Direction / Orientation / Axis / Corner rows appear ONLY for
//! kinds whose web inspector controls read that param
//! ([`param_support`], derived from
//! `apps/web/.../TransitionInspector.tsx` `renderTypeParams` and
//! `packages/core/src/video/transition-default-params.ts`); picks
//! write the wire keys `params.direction` / `params.orientation` /
//! `params.axis` / `params.corner` onto [`CutTransition::params`]
//! via [`TransitionsState::set_selected_param`], merged into the
//! map — never replacing it — so `params.alignment` handling in
//! [`CutTransition::to_model`] cannot clobber them (and vice
//! versa). The swatches are honest decoration (a two-tone diagonal
//! blend by kind family), not live previews: web cards play the
//! real transition over footage.
//!
//! Inspector transition section (T1835; kind picker + alignment
//! radio T2498, MIGRATION 3.6.4):
//! [`render_transition_section`] is the collapsible `"Transition"`
//! section for embedding in an inspector-style UI: a kind
//! `ComboBox` over every [`TransitionKind`] (the
//! [`TRANSITION_KIND_INFOS`] display names the Transitions window
//! grid uses), a duration drag value bounded by the SELECTED
//! kind's own range ([`kind_info`] / [`clamp_transition_duration`],
//! T1743), and a Start/Center/End alignment radio mirroring the
//! window panel. All three write through the window's setters
//! ([`TransitionsState::set_selected_kind`] /
//! [`TransitionsState::set_selected_duration`] /
//! [`TransitionsState::set_selected_alignment`]) on the same
//! [`CutTransition`], which already carries kind + duration +
//! alignment — so no extra view fields are needed for the
//! inspector's per-clip snapshot (`inspector.rs`
//! `render_transition_snapshot_section` mounts the section over a
//! transient [`TransitionsState`] seeded from the view's cut and
//! copies the selected cut back; the app's T2465 write-back then
//! upserts that cut, alignment included via `params.alignment`,
//! onto the owning track — see [`render_transition_section`]).
//! [`TransitionsState`] carries no cut-time field (`selected_cut`
//! is a cut INDEX only), so the section labels the selected cut by
//! index when one is stored at it and otherwise shows a weak
//! `"No transition selected"` note.
//!
//! Active transitions at a time (T1905):
//! [`transitions_at_time`] returns the stored cut indices whose
//! aligned window (strictly inside `[cut_time, cut_time + duration]`
//! for Start, `[cut_time - duration, cut_time]` for End, the centred
//! `|time - cut_time| < duration / 2` for Center — the T2413
//! alignment of each stored cut) contains a playhead time, and
//! [`cut_transition_progress_at`] maps the centred window to raw
//! linear `0.0..=1.0` progress (`None` outside it;
//! [`cut_transition_progress_at_aligned`] is the per-alignment
//! form). The latter is `cut_`-prefixed because
//! T735's [`transition_progress_at`] already occupies the plain
//! name for eased clip-edge progress (clamped, never `None`); Rust
//! has no overloading and the semantics differ (cut window vs
//! clip-edge, raw `f64` `Option` vs eased `f32`).
//!
//! Kind-picker search (T1074): [`filter_transition_kinds`] filters
//! [`TRANSITION_KIND_INFOS`] by trimmed, case-insensitive substring
//! against each kind's display name ([`TransitionKind::label`]) and
//! wire/debug name ([`TransitionKind::as_str`]); a blank query returns
//! the whole table in order. [`TransitionsState::query`] holds the
//! panel search text (see [`render_transitions_panel`] and
//! [`TransitionsState::filtered_kinds`]).
//!
//! Multi-clip xfade chain (T1218, compositing P3):
//! [`build_xfade_chain_filter`] joins `inputs` streams (`[0:v]`,
//! `[1:v]`, …) with one [`XfadeStep`] per cut into a single
//! `-filter_complex` fragment (`[x0]`, `[x1]`, … intermediates, `[v]`
//! output), reusing the [`build_xfade_args`] mapping
//! ([`xfade_transition_name`]) and rejecting unmapped kinds by name.
//!
//! Track identity label (T1371, T1248 interim honesty):
//! [`TransitionsState::track_name`] optionally names the track whose
//! cuts the panel is editing; [`track_label`] formats it as
//! `"Track: {name}"` (`""` when unset/blank) and
//! [`render_transitions_panel`] shows it at the panel top only when
//! non-empty. The state still holds one global cuts map — the label
//! makes that scope visible instead of silently implying every track;
//! the app integrator sets `track_name` per selected track (see
//! [`render_transitions_panel`]).
//!
//! Track persistence write-back (T986): [`apply_transitions_to_track`] /
//! [`sync_track_transitions`] replace a `model::Track`'s `transitions`
//! from a `&[CutTransition]` (clip ids taken from `track.clips` in
//! stored order, fed through the existing
//! [`TransitionsState::to_models`] mapping), and
//! [`transitions_from_track`] reads a track back via
//! [`CutTransition::from_model`]. Replace-all semantics: stale entries
//! — and unknown-kind entries, which `from_model` filters out — are
//! dropped; see those functions for the data-loss caveat.
//!
//! Indexed transition cuts (T1307): [`apply_transition_cuts_to_track`] /
//! [`transition_cuts_from_track`] upsert and read back pair transitions
//! by cut index (cut `i` between clips `i` and `i + 1`) on
//! `Track.transitions` — the actual storage, since `model::Clip` has
//! no transition fields and `model::Timeline` has no transitions vec
//! (it holds `tracks`) — with [`apply_transition_cuts_to_timeline`] /
//! [`transition_cuts_from_timeline`] as first-track wrappers. Unlike
//! T986's replace-all, indexed application upserts one pair in place
//! and leaves every other entry untouched.
//!
//! State seeding from indexed cuts (T1984): [`seed_transitions_state`] /
//! [`load_cuts_into_state`] put `(cut_index, CutTransition)` pairs into a
//! [`TransitionsState`] (the state-side counterpart of the T1307 bridge
//! reads above), and [`seed_transitions_state_from_track_cuts`] /
//! [`load_track_cuts_into_state`] accept the bridge's
//! `(usize, TransitionKind, f64, TransitionAlignment)` quadruples
//! directly (T2423: alignment threaded through, so seeded cuts keep
//! their model `params.alignment` instead of resetting to Center).
//!
//! Transition pixel rects (T2061): [`transition_pixel_rects`] maps
//! each stored cut's aligned transition window (centred for
//! Center cuts — the pre-T2413 behaviour, see T2413 above) to a
//! viewport-relative `(cut_index, x_left, width)` rect in pixels for
//! timeline overlays. Partially visible rects are included with
//! UNCLAMPED coordinates (negative `x_left`, or extending past the
//! viewport's right edge); clipping is the caller's job.
//!
//! Nearest-cut lookup (T2066): [`nearest_cut_index_at_time`] /
//! [`cut_index_at_or_before`] scan a parallel `cut_times` slice (as
//! in [`transitions_at_time`]) for the cut closest to / at-or-before
//! a time, without consulting stored transitions — the returned
//! index is a slice position the caller can use as a key into the
//! `BTreeMap<usize, CutTransition>` storage (or
//! [`TransitionsState`]). Nearest ties keep the earlier index,
//! at-or-before ties keep the last index (see each function).
//!
//! Clearing + counting stored cuts (T2082): [`clear_transitions`]
//! empties the sparse `cuts` map and resets `selected_cut` to the
//! `0` empty-state sentinel (leaving `track_name`/`query` untouched),
//! and [`transition_cut_count`] is the free-function form of
//! [`TransitionsState::len`] — stored sparse entries only, not the
//! track's total cut count.
//!
//! Removing a single stored cut (T2129): [`remove_transition_at`] /
//! [`remove_selected_transition`] drop one sparse entry (the selected
//! cut, or an explicit cut index), returning whether one was stored
//! there. Selection is then normalised with the
//! [`load_cuts_into_state`] fallback: preserved when still stored,
//! otherwise the first remaining key, or `0` when none remain.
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
//!   model (e.g. `wipe.direction`, `splitReveal.orientation`). Since
//!   T2517 [`CutTransition::params`] carries those entries (and, on
//!   read, every other web param verbatim except `alignment`, which
//!   lifts onto [`CutTransition::alignment`] and is written back as
//!   `params.alignment` for Start/End cuts — Center writes nothing,
//!   the web-canonical absent spelling — so Center cuts with no
//!   other params keep the pre-T2413 empty `params` exactly). Web
//!   per-kind param defaults live in
//!   `video/transition-default-params.ts`; the direction /
//!   orientation / axis / corner subset this panel edits is tabled
//!   in [`param_support`] / [`param_default_for`].
//! - `packages/core/src/video/transition-presets.ts` —
//!   `FALLBACK_DEFAULT_TRANSITION` (`crossfade`, 1s): the default kind and
//!   duration used here. Its `TransitionPreset` also carries
//!   `params` (with `alignment` inside it — there is no top-level
//!   alignment field in web), which native presets preserve since
//!   T2877 (see [`TransitionPreset::params`] /
//!   [`TransitionPreset::alignment`]).
//!
//! State only: the panel mutates a [`TransitionsState`] in place — it does
//! not touch the project or any `Track.transitions` itself. When wiring into
//! the app, hold a `TransitionsState` field, call
//! [`render_transitions_panel`] with the track's cut count
//! (`clips.len().saturating_sub(1)`), and on save/apply write back with
//! [`apply_transitions_to_track`] / [`sync_track_transitions`] (T986,
//! which feed the cuts through [`TransitionsState::to_models`] using the
//! track's clip ids in stored order; cut `i` sits between clips `i` and
//! `i + 1`), or convert manually with `to_models` as below:
//!
//! ```ignore
//! egui::SidePanel::right("transitions_panel").show(ctx, |ui| {
//!     transitions::render_transitions_panel(ui, &mut self.transitions, cut_count);
//! });
//! let models = self.transitions.to_models(&clip_ids);
//! ```

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use egui::{Button, Grid, Slider, TextEdit, Ui};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model;

/// Canonical transition alignment type (T2413): `model::TransitionAlignment`
/// (`"start" | "center" | "end"`, from web `CommonTransitionParams`),
/// re-exported so transition callers name it in this module's
/// namespace, next to [`TransitionKind`].
pub use crate::model::TransitionAlignment;

/// Minimum transition duration offered by the panel, in seconds.
pub const MIN_DURATION_SEC: f64 = 0.1;
/// Maximum transition duration offered by the panel, in seconds.
pub const MAX_DURATION_SEC: f64 = 2.0;
/// Default transition duration in seconds (web fallback default: 1s).
pub const DEFAULT_DURATION_SEC: f64 = 1.0;

/// Clamp a duration into `0.1..=2.0` seconds.
///
/// Non-finite input falls back to [`DEFAULT_DURATION_SEC`].
///
/// Retained for compatibility: the panel and the existing
/// [`CutTransition::new`] / [`CutTransition::sanitize`] paths use this
/// global range. New code that knows the kind should prefer the
/// per-kind [`clamp_duration_for`], which supersedes this global clamp
/// wherever a kind's own range is narrower.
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

// ---------------------------------------------------------------------------
// Per-kind defaults table (T872)
// ---------------------------------------------------------------------------

/// Per-kind panel defaults for one [`TransitionKind`]: its display name
/// and its own default / minimum / maximum duration in seconds.
///
/// Every range in [`TRANSITION_KIND_INFOS`] is nested inside the global
/// [`MIN_DURATION_SEC`]..=[`MAX_DURATION_SEC`] panel range, and every
/// default lies inside its own range, so a per-kind-clamped duration
/// always also satisfies the global [`clamp_duration_sec`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TransitionKindInfo {
    /// The kind these defaults belong to.
    pub kind: TransitionKind,
    /// Human-readable display name (the [`TransitionKind::label`] string).
    pub display_name: &'static str,
    /// One-line card description (T2517), ported verbatim from
    /// `TRANSITION_CARDS` in
    /// `apps/web/src/bridges/transition-cards.ts` (the web picker
    /// card strings, e.g. `Crossfade` -> `"Smooth blend between
    /// clips"`). Shown under the display name on each Transitions
    /// window card; native `display_name` above stays the
    /// [`TransitionKind::label`] spelling even where the web card
    /// name differs (`Blur` vs web `"Blur Dissolve"`).
    pub description: &'static str,
    /// Default duration in seconds offered for this kind.
    pub default_duration_sec: f64,
    /// Minimum duration in seconds offered for this kind.
    pub min_duration_sec: f64,
    /// Maximum duration in seconds offered for this kind.
    pub max_duration_sec: f64,
}

/// Per-kind defaults for every [`TransitionKind`], in
/// `TransitionKind::ALL` / core `TRANSITION_TYPES` order: exactly one
/// entry per kind.
///
/// Display names are the [`TransitionKind::label`] strings. Durations:
/// `Crossfade` keeps the web fallback default exactly (1s within the
/// global `0.1..=2.0`s); short punch-in effects (`Flash`, `Glitch`,
/// dips, `WhipPan`, …) default shorter and cap lower, neutral reveals /
/// wipes / slides default to 1s across the full global range, and slow
/// dramatic kinds (`FilmBurn`, `MorphCut`, page turns/peels,
/// `CubeSpin`, `FilmDissolve`) default longer with a higher floor.
/// There is no per-kind duration table in web core to mirror (only the
/// `crossfade` 1s fallback — see the module docs), so these are the
/// native panel's per-kind choices, all within the global range.
///
/// This is a `static`, not a `const`: every use of a `const` slice is
/// inlined and may be materialized as a distinct promoted static, so
/// pointers returned by [`filter_transition_kinds`] need not be
/// `std::ptr::eq` to pointers taken from a separately iterated
/// `const` copy (holds on some toolchains but not, e.g., in Linux
/// CI). A `static` has one canonical address, so all lookups
/// return pointers into the same table.
pub static TRANSITION_KIND_INFOS: &'static [TransitionKindInfo] = &[
    TransitionKindInfo {
        kind: TransitionKind::Crossfade,
        display_name: "Crossfade",
        description: "Smooth blend between clips",
        default_duration_sec: 1.0,
        min_duration_sec: 0.1,
        max_duration_sec: 2.0,
    },
    TransitionKindInfo {
        kind: TransitionKind::DipToBlack,
        display_name: "Dip to Black",
        description: "Fade through black",
        default_duration_sec: 0.5,
        min_duration_sec: 0.1,
        max_duration_sec: 2.0,
    },
    TransitionKindInfo {
        kind: TransitionKind::DipToWhite,
        display_name: "Dip to White",
        description: "Fade through white",
        default_duration_sec: 0.5,
        min_duration_sec: 0.1,
        max_duration_sec: 1.5,
    },
    TransitionKindInfo {
        kind: TransitionKind::Wipe,
        display_name: "Wipe",
        description: "Wipe from one clip to another",
        default_duration_sec: 1.0,
        min_duration_sec: 0.1,
        max_duration_sec: 2.0,
    },
    TransitionKindInfo {
        kind: TransitionKind::Slide,
        display_name: "Slide",
        description: "Slide incoming clip over outgoing",
        default_duration_sec: 1.0,
        min_duration_sec: 0.1,
        max_duration_sec: 2.0,
    },
    TransitionKindInfo {
        kind: TransitionKind::Zoom,
        display_name: "Zoom",
        description: "Zoom transition between clips",
        default_duration_sec: 1.0,
        min_duration_sec: 0.1,
        max_duration_sec: 2.0,
    },
    TransitionKindInfo {
        kind: TransitionKind::Push,
        display_name: "Push",
        description: "Push outgoing clip with incoming",
        default_duration_sec: 1.0,
        min_duration_sec: 0.1,
        max_duration_sec: 2.0,
    },
    TransitionKindInfo {
        kind: TransitionKind::CircleReveal,
        display_name: "Circle Reveal",
        description: "Iris reveal from the center",
        default_duration_sec: 1.0,
        min_duration_sec: 0.1,
        max_duration_sec: 2.0,
    },
    TransitionKindInfo {
        kind: TransitionKind::Blur,
        display_name: "Blur",
        description: "Blur out and back into the next clip",
        default_duration_sec: 0.75,
        min_duration_sec: 0.1,
        max_duration_sec: 2.0,
    },
    TransitionKindInfo {
        kind: TransitionKind::WhipPan,
        display_name: "Whip Pan",
        description: "Fast motion-blurred pan",
        default_duration_sec: 0.5,
        min_duration_sec: 0.1,
        max_duration_sec: 1.5,
    },
    TransitionKindInfo {
        kind: TransitionKind::RadialWipe,
        display_name: "Radial Wipe",
        description: "Clock-style angular sweep",
        default_duration_sec: 1.0,
        min_duration_sec: 0.1,
        max_duration_sec: 2.0,
    },
    TransitionKindInfo {
        kind: TransitionKind::Pixelate,
        display_name: "Pixelate",
        description: "Chunky pixel mosaic through the cut",
        default_duration_sec: 0.75,
        min_duration_sec: 0.1,
        max_duration_sec: 1.5,
    },
    TransitionKindInfo {
        kind: TransitionKind::Glitch,
        display_name: "Glitch",
        description: "Digital slice displacement",
        default_duration_sec: 0.5,
        min_duration_sec: 0.1,
        max_duration_sec: 1.0,
    },
    TransitionKindInfo {
        kind: TransitionKind::Blinds,
        display_name: "Blinds",
        description: "Repeating slat reveal",
        default_duration_sec: 1.0,
        min_duration_sec: 0.1,
        max_duration_sec: 2.0,
    },
    TransitionKindInfo {
        kind: TransitionKind::DiamondReveal,
        display_name: "Diamond Reveal",
        description: "Geometric center reveal",
        default_duration_sec: 1.0,
        min_duration_sec: 0.1,
        max_duration_sec: 2.0,
    },
    TransitionKindInfo {
        kind: TransitionKind::Spin,
        display_name: "Spin",
        description: "Rotating scale handoff",
        default_duration_sec: 1.0,
        min_duration_sec: 0.1,
        max_duration_sec: 2.0,
    },
    TransitionKindInfo {
        kind: TransitionKind::Flip,
        display_name: "Flip",
        description: "Card-style horizontal or vertical flip",
        default_duration_sec: 1.0,
        min_duration_sec: 0.1,
        max_duration_sec: 2.0,
    },
    TransitionKindInfo {
        kind: TransitionKind::SplitReveal,
        display_name: "Split Reveal",
        description: "Reveal outward from the center",
        default_duration_sec: 1.0,
        min_duration_sec: 0.1,
        max_duration_sec: 2.0,
    },
    TransitionKindInfo {
        kind: TransitionKind::Flash,
        display_name: "Flash",
        description: "High-energy white flash edit",
        default_duration_sec: 0.3,
        min_duration_sec: 0.1,
        max_duration_sec: 1.0,
    },
    TransitionKindInfo {
        kind: TransitionKind::FilmBurn,
        display_name: "Film Burn",
        description: "Warm analog light leak through the edit",
        default_duration_sec: 1.5,
        min_duration_sec: 0.25,
        max_duration_sec: 2.0,
    },
    TransitionKindInfo {
        kind: TransitionKind::Mosaic,
        display_name: "Mosaic",
        description: "Shuffled tile reveal between shots",
        default_duration_sec: 0.75,
        min_duration_sec: 0.1,
        max_duration_sec: 1.5,
    },
    TransitionKindInfo {
        kind: TransitionKind::Ripple,
        display_name: "Ripple",
        description: "Fluid horizontal wave distortion",
        default_duration_sec: 1.0,
        min_duration_sec: 0.1,
        max_duration_sec: 2.0,
    },
    TransitionKindInfo {
        kind: TransitionKind::PageTurn,
        display_name: "Page Turn",
        description: "Fold the outgoing shot away like a page",
        default_duration_sec: 1.25,
        min_duration_sec: 0.25,
        max_duration_sec: 2.0,
    },
    TransitionKindInfo {
        kind: TransitionKind::ColorSplit,
        display_name: "Color Split",
        description: "Prismatic channel ghosts through the cut",
        default_duration_sec: 0.75,
        min_duration_sec: 0.1,
        max_duration_sec: 1.5,
    },
    TransitionKindInfo {
        kind: TransitionKind::IrisRound,
        display_name: "Iris Round",
        description: "Circular iris opens from a point",
        default_duration_sec: 1.0,
        min_duration_sec: 0.1,
        max_duration_sec: 2.0,
    },
    TransitionKindInfo {
        kind: TransitionKind::IrisBox,
        display_name: "Iris Box",
        description: "Rectangular iris opens from a point",
        default_duration_sec: 1.0,
        min_duration_sec: 0.1,
        max_duration_sec: 2.0,
    },
    TransitionKindInfo {
        kind: TransitionKind::IrisCross,
        display_name: "Iris Cross",
        description: "Plus-shaped iris opens from a point",
        default_duration_sec: 1.0,
        min_duration_sec: 0.1,
        max_duration_sec: 2.0,
    },
    TransitionKindInfo {
        kind: TransitionKind::IrisDiamond,
        display_name: "Iris Diamond",
        description: "Diamond iris with feather and border",
        default_duration_sec: 1.0,
        min_duration_sec: 0.1,
        max_duration_sec: 2.0,
    },
    TransitionKindInfo {
        kind: TransitionKind::BandWipe,
        display_name: "Band Wipe",
        description: "Alternating bands slide in from opposite sides",
        default_duration_sec: 1.0,
        min_duration_sec: 0.1,
        max_duration_sec: 2.0,
    },
    TransitionKindInfo {
        kind: TransitionKind::BarnDoor,
        display_name: "Barn Door",
        description: "Doors open from the centre line",
        default_duration_sec: 1.0,
        min_duration_sec: 0.1,
        max_duration_sec: 2.0,
    },
    TransitionKindInfo {
        kind: TransitionKind::ClockWipe,
        display_name: "Clock Wipe",
        description: "Sweep around a pivot with feather and border",
        default_duration_sec: 1.0,
        min_duration_sec: 0.1,
        max_duration_sec: 2.0,
    },
    TransitionKindInfo {
        kind: TransitionKind::GradientWipe,
        display_name: "Gradient Wipe",
        description: "Reveal by a gradient or your own luma image",
        default_duration_sec: 1.0,
        min_duration_sec: 0.1,
        max_duration_sec: 2.0,
    },
    TransitionKindInfo {
        kind: TransitionKind::FilmDissolve,
        display_name: "Film Dissolve",
        description: "Cross dissolve blended in linear light",
        default_duration_sec: 1.25,
        min_duration_sec: 0.25,
        max_duration_sec: 2.0,
    },
    TransitionKindInfo {
        kind: TransitionKind::AdditiveDissolve,
        display_name: "Additive Dissolve",
        description: "Dissolve that brightens through the middle",
        default_duration_sec: 1.0,
        min_duration_sec: 0.1,
        max_duration_sec: 2.0,
    },
    TransitionKindInfo {
        kind: TransitionKind::CubeSpin,
        display_name: "Cube Spin",
        description: "Turn a cube from one shot to the next",
        default_duration_sec: 1.25,
        min_duration_sec: 0.25,
        max_duration_sec: 2.0,
    },
    TransitionKindInfo {
        kind: TransitionKind::CrossZoom,
        display_name: "Cross Zoom",
        description: "Zoom into the outgoing shot, settle out of the next",
        default_duration_sec: 1.0,
        min_duration_sec: 0.1,
        max_duration_sec: 2.0,
    },
    TransitionKindInfo {
        kind: TransitionKind::PagePeel,
        display_name: "Page Peel",
        description: "Peel the outgoing page off from a corner",
        default_duration_sec: 1.25,
        min_duration_sec: 0.25,
        max_duration_sec: 2.0,
    },
    TransitionKindInfo {
        kind: TransitionKind::Checkerboard,
        display_name: "Checkerboard",
        description: "Squares of the next shot open in two waves",
        default_duration_sec: 1.0,
        min_duration_sec: 0.1,
        max_duration_sec: 2.0,
    },
    TransitionKindInfo {
        kind: TransitionKind::CheckerWipe,
        display_name: "Checker Wipe",
        description: "A grid of squares wipes in, alternating ways",
        default_duration_sec: 1.0,
        min_duration_sec: 0.1,
        max_duration_sec: 2.0,
    },
    TransitionKindInfo {
        kind: TransitionKind::Inset,
        display_name: "Inset",
        description: "A rectangle grows from a corner",
        default_duration_sec: 1.0,
        min_duration_sec: 0.1,
        max_duration_sec: 2.0,
    },
    TransitionKindInfo {
        kind: TransitionKind::Split,
        display_name: "Split",
        description: "The outgoing shot splits and slides apart",
        default_duration_sec: 1.0,
        min_duration_sec: 0.1,
        max_duration_sec: 2.0,
    },
    TransitionKindInfo {
        kind: TransitionKind::WedgeWipe,
        display_name: "Wedge Wipe",
        description: "A fan opens from the centre",
        default_duration_sec: 1.0,
        min_duration_sec: 0.1,
        max_duration_sec: 2.0,
    },
    TransitionKindInfo {
        kind: TransitionKind::RandomBlocks,
        display_name: "Random Blocks",
        description: "Blocks appear in a seeded random order",
        default_duration_sec: 1.0,
        min_duration_sec: 0.1,
        max_duration_sec: 2.0,
    },
    TransitionKindInfo {
        kind: TransitionKind::RandomWipe,
        display_name: "Random Wipe",
        description: "A wipe with a ragged, seeded edge",
        default_duration_sec: 1.0,
        min_duration_sec: 0.1,
        max_duration_sec: 2.0,
    },
    TransitionKindInfo {
        kind: TransitionKind::FlipOver,
        display_name: "Flip Over",
        description: "Flip the shot over to the next in perspective",
        default_duration_sec: 1.0,
        min_duration_sec: 0.1,
        max_duration_sec: 2.0,
    },
    TransitionKindInfo {
        kind: TransitionKind::MorphCut,
        display_name: "Morph Cut",
        description: "Hides a jump cut in one continuous shot: the two sides are matched and morphed. Analysed in the background (a cross dissolve until then, or if the shots differ too much)",
        default_duration_sec: 1.5,
        min_duration_sec: 0.25,
        max_duration_sec: 2.0,
    },
];

/// The [`TRANSITION_KIND_INFOS`] entry for `kind`.
///
/// Total: the table covers every kind (enforced by the module tests),
/// so this always finds its entry; the `Crossfade` fallback is purely
/// defensive and unreachable while that coverage holds.
pub fn kind_info(kind: TransitionKind) -> &'static TransitionKindInfo {
    TRANSITION_KIND_INFOS
        .iter()
        .find(|info| info.kind == kind)
        .unwrap_or(&TRANSITION_KIND_INFOS[0])
}

/// The per-kind default duration in seconds for `kind`, from
/// [`TRANSITION_KIND_INFOS`] (see [`kind_info`]).
pub fn default_duration_for(kind: TransitionKind) -> f64 {
    kind_info(kind).default_duration_sec
}

/// Clamp `duration_sec` into `kind`'s own `[min, max]` range from
/// [`TRANSITION_KIND_INFOS`] (the per-kind superseding form of
/// [`clamp_duration_sec`]; every per-kind range is nested inside the
/// global `0.1..=2.0`s, so the result also passes the global clamp).
///
/// Non-finite input falls back to the kind's own
/// [`TransitionKindInfo::default_duration_sec`] (not the global 1s —
/// e.g. `Flash` falls back to 0.3s).
pub fn clamp_duration_for(kind: TransitionKind, duration_sec: f64) -> f64 {
    let info = kind_info(kind);
    if duration_sec.is_finite() {
        duration_sec.clamp(info.min_duration_sec, info.max_duration_sec)
    } else {
        info.default_duration_sec
    }
}

/// Clamp `duration_sec` into `kind`'s own `[min, max]` range (T1743):
/// the per-kind entry point the panel duration controls and preset
/// apply/sanitise use, so a kind such as `Flash` (`0.1..=1.0`s) or
/// `FilmBurn` (`0.25..=2.0`s) never carries a duration outside its
/// own range from [`TRANSITION_KIND_INFOS`] even though the global
/// range is `0.1..=2.0`s. Finite input clamps into the range;
/// non-finite input falls back to the kind's own default (e.g.
/// `Flash` -> 0.3s). Equivalent to [`clamp_duration_for`], kept as
/// the named operation for call sites that read as "clamp a
/// transition duration for this kind".
pub fn clamp_transition_duration(kind: TransitionKind, duration_sec: f64) -> f64 {
    clamp_duration_for(kind, duration_sec)
}

/// Wire-string form of [`clamp_transition_duration`] (T1743) for
/// callers holding a kind as its core wire string (e.g. a
/// [`TransitionPreset`] before parsing): a known wire string
/// clamps into that kind's own range exactly like the typed form;
/// an unknown/blank wire string falls back to the global
/// [`clamp_duration_sec`] (`0.1..=2.0`s, non-finite -> 1s), since
/// there is no per-kind range to apply.
pub fn clamp_transition_duration_for_wire_str(kind_wire: &str, duration_sec: f64) -> f64 {
    match TransitionKind::from_wire_str(kind_wire.trim()) {
        Some(kind) => clamp_transition_duration(kind, duration_sec),
        None => clamp_duration_sec(duration_sec),
    }
}

// ---------------------------------------------------------------------------
// Per-kind segmented params (T2517)
// ---------------------------------------------------------------------------
//
// Web evidence (read-only): `renderTypeParams` in
// `apps/web/src/components/editor/inspector/TransitionInspector.tsx`
// renders, per kind, a `DirectionSelector` / `CornerSelector` over
// `params.<key>`:
// - `params.direction` in `left|right|up|down` (default `"left"`):
//   wipe, slide, push, whipPan, cubeSpin, flipOver, checkerWipe,
//   randomWipe (each selector's `options` + the `(params.direction
//   as string) || "left"` fallbacks);
// - `params.direction` in `left|right` only: pageTurn;
// - `params.direction` in `vertical|horizontal` (default
//   `"vertical"`): blinds — orientation VALUES under the direction
//   KEY (selector options `["vertical", "horizontal"]`);
// - `params.orientation` in `horizontal|vertical` (default
//   `"horizontal"`): splitReveal, bandWipe, barnDoor, split;
// - `params.axis` in `horizontal|vertical` (default
//   `"horizontal"`): flip;
// - `params.corner` in `topLeft|topRight|bottomLeft|bottomRight`
//   (the `CORNERS` table): pagePeel (default `"bottomRight"`),
//   inset (default `"topLeft"`).
// Defaults match `getDefaultTransitionParams` in
// `packages/core/src/video/transition-default-params.ts` (e.g.
// wipe `{direction: "left"}`, blinds `{direction: "vertical"}`,
// pagePeel `{corner: "bottomRight"}`, inset (mask) `{corner:
// "topLeft"}`). Every other kind's web controls are numeric/other
// params (softness, intensity, center, tiles, …) — out of scope for
// the segmented rows here; those params still round-trip verbatim
// through [`CutTransition::params`] (T2517). Note the web cards
// table (`transition-cards.ts`) flags `spin` `hasDirection: true`,
// but the inspector's spin case renders only a `rotations` slider
// and the engine reads only `params.rotations` — so spin supports
// none of the four segmented keys here.

/// Wire values for `params.direction` on the four-way kinds, in web
/// selector order (first is the web default, `"left"`).
pub const TRANSITION_DIRECTION_VALUES: &[&str] = &["left", "right", "up", "down"];
/// Wire values for `params.direction` on `pageTurn` (web selector
/// options `["left", "right"]`).
pub const TRANSITION_DIRECTION_VALUES_LR: &[&str] = &["left", "right"];
/// Wire values for `params.direction` on `blinds`: orientation
/// values under the direction key, in web selector order (first is
/// the web default, `"vertical"`).
pub const TRANSITION_DIRECTION_VALUES_VH: &[&str] = &["vertical", "horizontal"];
/// Wire values for `params.orientation` (and `params.axis` on
/// `flip`), in web selector order (first is the web default,
/// `"horizontal"`).
pub const TRANSITION_ORIENTATION_VALUES: &[&str] = &["horizontal", "vertical"];
/// Wire values for `params.axis` on `flip` (same set/order as
/// [`TRANSITION_ORIENTATION_VALUES`], a different params key).
pub const TRANSITION_AXIS_VALUES: &[&str] = &["horizontal", "vertical"];
/// Wire values for `params.corner`, in the web `CORNERS` table
/// order (`TransitionInspector.tsx`).
pub const TRANSITION_CORNER_VALUES: &[&str] =
    &["topLeft", "topRight", "bottomLeft", "bottomRight"];

/// The segmented-param keys this panel edits, in row order:
/// `params.direction`, `params.orientation`, `params.axis`,
/// `params.corner` (T2517).
pub const TRANSITION_PARAM_KEYS: [&str; 4] = ["direction", "orientation", "axis", "corner"];

/// Which segmented params ([`param_support`]) one
/// [`TransitionKind`] takes: the allowed wire values per
/// `params` key, empty slices meaning "no control for that key".
/// Pure data derived from the web inspector/defaults cited above.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TransitionParamSupport {
    /// Allowed `params.direction` wire values ([] = unsupported).
    pub direction_values: &'static [&'static str],
    /// Allowed `params.orientation` wire values ([] = unsupported).
    pub orientation_values: &'static [&'static str],
    /// Allowed `params.axis` wire values (`flip` only; [] otherwise).
    pub axis_values: &'static [&'static str],
    /// Whether `params.corner` is supported (values:
    /// [`TRANSITION_CORNER_VALUES`]).
    pub corner: bool,
}

impl TransitionParamSupport {
    /// Whether any segmented control should render for this kind.
    pub fn has_any(self) -> bool {
        !self.direction_values.is_empty()
            || !self.orientation_values.is_empty()
            || !self.axis_values.is_empty()
            || self.corner
    }

    /// Whether `key` is a segmented param this kind supports.
    pub fn supports(self, key: &str) -> bool {
        self.values_for(key).is_some()
    }

    /// The allowed wire values for `key` (`"direction"` /
    /// `"orientation"` / `"axis"` / `"corner"`), or `None` when the
    /// kind does not take that key (or the key is not a segmented
    /// param at all). Pure.
    pub fn values_for(self, key: &str) -> Option<&'static [&'static str]> {
        match key {
            "direction" if !self.direction_values.is_empty() => Some(self.direction_values),
            "orientation" if !self.orientation_values.is_empty() => {
                Some(self.orientation_values)
            }
            "axis" if !self.axis_values.is_empty() => Some(self.axis_values),
            "corner" if self.corner => Some(TRANSITION_CORNER_VALUES),
            _ => None,
        }
    }
}

/// The segmented-param support for `kind` (T2517): pure table over
/// the web evidence in the section docs above. Kinds absent from
/// every arm below (crossfade, the dissolves/dips, zoom, blur,
/// radial/pixelate/glitch reveals, iris family, clock/gradient
/// wipes, checkerboard, wedge/random blocks, morphCut, …) support
/// none of the four keys — their panel rows stay hidden.
pub fn param_support(kind: TransitionKind) -> TransitionParamSupport {
    match kind {
        TransitionKind::Wipe
        | TransitionKind::Slide
        | TransitionKind::Push
        | TransitionKind::WhipPan
        | TransitionKind::CubeSpin
        | TransitionKind::FlipOver
        | TransitionKind::CheckerWipe
        | TransitionKind::RandomWipe => TransitionParamSupport {
            direction_values: TRANSITION_DIRECTION_VALUES,
            ..TransitionParamSupport::default()
        },
        TransitionKind::PageTurn => TransitionParamSupport {
            direction_values: TRANSITION_DIRECTION_VALUES_LR,
            ..TransitionParamSupport::default()
        },
        TransitionKind::Blinds => TransitionParamSupport {
            direction_values: TRANSITION_DIRECTION_VALUES_VH,
            ..TransitionParamSupport::default()
        },
        TransitionKind::SplitReveal
        | TransitionKind::BandWipe
        | TransitionKind::BarnDoor
        | TransitionKind::Split => TransitionParamSupport {
            orientation_values: TRANSITION_ORIENTATION_VALUES,
            ..TransitionParamSupport::default()
        },
        TransitionKind::Flip => TransitionParamSupport {
            axis_values: TRANSITION_AXIS_VALUES,
            ..TransitionParamSupport::default()
        },
        TransitionKind::PagePeel | TransitionKind::Inset => TransitionParamSupport {
            corner: true,
            ..TransitionParamSupport::default()
        },
        _ => TransitionParamSupport::default(),
    }
}

/// The web-default wire value for segmented param `key` on `kind`
/// (T2517), from `transition-default-params.ts` (see the section
/// docs): direction defaults to the first allowed value (`"left"`,
/// `"vertical"` for blinds), orientation/axis to `"horizontal"`,
/// corner to `"bottomRight"` (pagePeel) / `"topLeft"` (inset).
/// `None` when `kind` does not support `key`. Pure.
pub fn param_default_for(kind: TransitionKind, key: &str) -> Option<&'static str> {
    let support = param_support(kind);
    match key {
        "corner" if support.corner => Some(match kind {
            TransitionKind::PagePeel => "bottomRight",
            _ => "topLeft",
        }),
        _ => support.values_for(key).and_then(|values| values.first().copied()),
    }
}

/// Kind-picker search (T1074): the [`TRANSITION_KIND_INFOS`] entries
/// matching `query`, in table order.
///
/// Matching is a trimmed, Unicode-lowercased substring test (the
/// templates-gallery search pattern, T781) against, per kind:
///
/// - [`TransitionKindInfo::display_name`] (the [`TransitionKind::label`]
///   display name, e.g. `"Radial Wipe"`),
/// - the kind's label via [`TransitionKind::label`] (the same string as
///   `display_name` today, checked explicitly so the filter stays
///   correct if the two ever diverge), and
/// - the core wire name via [`TransitionKind::as_str`] /
///   [`TransitionKind::wire_str`] (e.g. `"dipToBlack"`), plus the `Debug`
///   variant name lowercased (`DipToBlack` — the same letters as the
///   lowercased wire string, so wire- and variant-style queries with no
///   spaces both match even though they are not substrings of the
///   spaced display name).
///
/// A blank query (empty or all-whitespace after trimming) returns every
/// entry — all 46 kinds in [`TRANSITION_KIND_INFOS`] /
/// [`TransitionKind::ALL`] order. The returned references borrow the
/// static table (no copies are made). Pure.
pub fn filter_transition_kinds(query: &str) -> Vec<&'static TransitionKindInfo> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return TRANSITION_KIND_INFOS.iter().collect();
    }
    TRANSITION_KIND_INFOS
        .iter()
        .filter(|info| {
            info.display_name.to_lowercase().contains(&needle)
                || info.kind.label().to_lowercase().contains(&needle)
                || info.kind.as_str().to_lowercase().contains(&needle)
                || format!("{:?}", info.kind).to_lowercase().contains(&needle)
        })
        .collect()
}

/// The transition set on one cut: a kind plus a duration in seconds
/// (`0.1..=2.0` in the panel), an alignment, and the web
/// `params` entries (T2517). The project-file mirror is
/// [`crate::model::Transition`]; convert with [`Self::to_model`].
///
/// NOTE (T2517): adding `params` dropped the derived `Copy` this
/// struct used to have — callers that copied a `CutTransition` now
/// clone it (`TransitionsState::selected` / `get` return clones).
/// Struct literals must name `params` (or use `..Default::default()`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CutTransition {
    /// Transition kind; serialises as its core wire string.
    pub kind: TransitionKind,
    /// Duration in seconds, `0.1..=2.0` after sanitising.
    pub duration_sec: f64,
    /// Where the transition window sits on the cut (T2413): web
    /// `CommonTransitionParams.alignment`, persisted as
    /// `params.alignment` on the [`model::Transition`] mirror.
    /// `Center` (the default, and what pre-T2413 JSON without the
    /// key loads as) keeps the centred window; `Start`/`End` shift
    /// the whole window after/before the cut — see
    /// [`transition_window_at_cut`]. This field is the ONLY home of
    /// the alignment on the cut: `params` below never carries an
    /// `"alignment"` key ([`Self::from_model`] lifts it out,
    /// [`Self::to_model`] writes it back via
    /// `model::Transition::set_alignment`).
    #[serde(default)]
    pub alignment: TransitionAlignment,
    /// Web `Transition.params` entries other than `alignment`
    /// (T2517): the segmented keys the panel edits
    /// (`direction` / `orientation` / `axis` / `corner`, see
    /// [`param_support`]) plus any other web params preserved
    /// verbatim on read (e.g. wipe `softness`). Empty by default,
    /// and skipped on serialise when empty so pre-T2517 JSON
    /// shapes are unchanged. Writes go through
    /// [`Self::set_param_str`] / [`Self::set_kind_param`] (merge
    /// into this map; the `alignment` field is never touched by a
    /// non-alignment write, and an `"alignment"` write is routed
    /// onto the field instead of into the map).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, Value>,
}

impl Default for CutTransition {
    /// The web fallback default: `crossfade` for 1s, centred, no params.
    fn default() -> Self {
        Self {
            kind: TransitionKind::Crossfade,
            duration_sec: DEFAULT_DURATION_SEC,
            alignment: TransitionAlignment::Center,
            params: BTreeMap::new(),
        }
    }
}

impl CutTransition {
    /// Create a cut transition, clamping `duration_sec` into `0.1..=2.0`
    /// (non-finite falls back to [`DEFAULT_DURATION_SEC`]).
    ///
    /// This keeps the global clamp for compatibility; new code that
    /// wants a kind's own range should clamp with [`clamp_duration_for`]
    /// (or start from [`Self::new_with_default`]).
    pub fn new(kind: TransitionKind, duration_sec: f64) -> Self {
        Self {
            kind,
            duration_sec: clamp_duration_sec(duration_sec),
            alignment: TransitionAlignment::Center,
            params: BTreeMap::new(),
        }
    }

    /// Create a cut transition like [`Self::new`] but with an
    /// explicit [`TransitionAlignment`] (T2413) instead of the
    /// Center default. Key callers: the app/inspector alignment
    /// radio (follow-up wiring, see the T2413 module docs) and
    /// tests pinning per-alignment windows.
    pub fn new_with_alignment(
        kind: TransitionKind,
        duration_sec: f64,
        alignment: TransitionAlignment,
    ) -> Self {
        Self {
            kind,
            duration_sec: clamp_duration_sec(duration_sec),
            alignment,
            params: BTreeMap::new(),
        }
    }

    /// Create a cut transition of `kind` at that kind's own default
    /// duration ([`default_duration_for`], from [`TRANSITION_KIND_INFOS`]).
    ///
    /// Additive companion to [`Self::new`]: e.g.
    /// `new_with_default(Crossfade)` is exactly [`Self::default`]
    /// (crossfade, 1s), while `new_with_default(Flash)` starts at 0.3s.
    pub fn new_with_default(kind: TransitionKind) -> Self {
        Self {
            kind,
            duration_sec: default_duration_for(kind),
            alignment: TransitionAlignment::Center,
            params: BTreeMap::new(),
        }
    }

    /// The stored string value of web param `key` (T2517), when the
    /// entry exists and is a string. Pure read.
    pub fn param_str(&self, key: &str) -> Option<&str> {
        self.params.get(key).and_then(Value::as_str)
    }

    /// Merge one string param into [`Self::params`] (T2517): inserts
    /// or replaces ONLY `key`'s entry — every other entry (and the
    /// `alignment` field) is left untouched, so a direction write
    /// can never clobber a stored alignment or vice versa. The
    /// `"alignment"` key is special: the cut's alignment lives on
    /// [`Self::alignment`], never in the map, so an alignment write
    /// with a known wire value routes onto the field (and drops any
    /// stray map entry), and an unknown alignment value is ignored.
    pub fn set_param_str(&mut self, key: &str, value: &str) {
        if key == "alignment" {
            if let Some(alignment) = TransitionAlignment::from_wire_str(value) {
                self.alignment = alignment;
            }
            self.params.remove("alignment");
            return;
        }
        self.params
            .insert(key.to_string(), Value::String(value.to_string()));
    }

    /// Merge one param into [`Self::params`] (T2517); string
    /// `"alignment"` values route onto [`Self::alignment`] exactly
    /// as in [`Self::set_param_str`]. Non-alignment keys of any
    /// JSON value are stored verbatim.
    pub fn set_param(&mut self, key: impl Into<String>, value: Value) {
        let key = key.into();
        if key == "alignment" {
            if let Some(alignment) =
                value.as_str().and_then(TransitionAlignment::from_wire_str)
            {
                self.alignment = alignment;
            }
            self.params.remove("alignment");
            return;
        }
        self.params.insert(key, value);
    }

    /// Validated segmented-param write (T2517): sets `key` to
    /// `value` in [`Self::params`] only when [`param_support`] says
    /// this cut's kind takes `key` AND `value` is one of its allowed
    /// wire values; returns whether the write happened. On `false`
    /// nothing is mutated. For unvalidated writes (e.g. preserving
    /// web params on read) use [`Self::set_param_str`].
    pub fn set_kind_param(&mut self, key: &str, value: &str) -> bool {
        let Some(values) = param_support(self.kind).values_for(key) else {
            return false;
        };
        if !values.contains(&value) {
            return false;
        }
        self.params
            .insert(key.to_string(), Value::String(value.to_string()));
        true
    }

    /// Drop segmented-param entries this cut's kind no longer takes
    /// (T2517): for each of `direction` / `orientation` / `axis` /
    /// `corner`, the entry is removed when [`param_support`] has no
    /// values for that key on the CURRENT kind, or when its stored
    /// value is not a string among the allowed wire values. All
    /// other params (e.g. web `softness`) are preserved verbatim,
    /// as is the `alignment` field (a stray `"alignment"` map entry,
    /// impossible via the setters above, is also removed — the
    /// field wins). Called by
    /// [`TransitionsState::set_selected_kind`] so a kind switch
    /// cannot strand a stale direction on a kind that ignores it
    /// (cf. web `handleTypeChange`, which rebuilds params from the
    /// new kind's defaults).
    pub fn retain_supported_params(&mut self) {
        let support = param_support(self.kind);
        self.params.remove("alignment");
        for key in TRANSITION_PARAM_KEYS {
            let Some(values) = support.values_for(key) else {
                self.params.remove(key);
                continue;
            };
            let valid = self
                .param_str(key)
                .is_some_and(|value| values.contains(&value));
            if self.params.contains_key(key) && !valid {
                self.params.remove(key);
            }
        }
    }

    /// Clamp the duration into `0.1..=2.0` in place.
    pub fn sanitize(&mut self) {
        self.duration_sec = clamp_duration_sec(self.duration_sec);
    }

    /// Clamp the duration into this cut's OWN kind range in place
    /// (T1743, via [`clamp_transition_duration`]): unlike
    /// [`Self::sanitize`] (global range, kept for compatibility),
    /// a `Flash` cut at 2s becomes 1s and a `FilmBurn` cut at 0.1s
    /// becomes 0.25s. Non-finite falls back to the kind's default.
    pub fn sanitize_per_kind(&mut self) {
        self.duration_sec = clamp_transition_duration(self.kind, self.duration_sec);
    }

    /// Convert to a project-file [`model::Transition`]. Pure: takes the
    /// transition `id` and the two clip ids at the cut; `self` is not
    /// mutated (the duration is clamped on a copy).
    ///
    /// With `clip_b_id = Some(b)` the result is a pair transition
    /// (`clipAId`/`clipBId`, no `edge`). With `None` it mirrors the web
    /// `buildTransitionAtCut`: a single-clip edge transition on clip A
    /// (`edge = "out"`, no `clipBId`). `extra` is empty; `params`
    /// starts as a clone of [`Self::params`] (T2517 — direction /
    /// orientation / axis / corner and any preserved web params),
    /// then alignment merges in (T2413): a Start/End cut writes
    /// `params.alignment` (via `model::Transition::set_alignment`,
    /// which touches only that key), while Center writes nothing,
    /// keeping a params-less Center cut's `params` exactly empty as
    /// before T2517. Neither write clobbers the other: the map clone
    /// carries no `"alignment"` key by invariant (see the field
    /// docs), and `set_alignment` removes/inserts only its own key.
    /// Alignment is written for edge models too so it round-trips;
    /// the clip-edge windows themselves ignore it (web does the same).
    pub fn to_model(
        &self,
        id: &str,
        clip_a_id: &str,
        clip_b_id: Option<&str>,
    ) -> model::Transition {
        let mut clean = self.clone();
        clean.sanitize();
        let mut model_transition = model::Transition {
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
            params: clean.params.clone(),
            extra: BTreeMap::new(),
        };
        model_transition.set_alignment(clean.alignment);
        model_transition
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
    /// ([`clamp_duration_sec`]: `0.1..=2.0`, non-finite -> 1s).
    /// Alignment (T2413) is read from `params.alignment` via
    /// `model::Transition::alignment` (absent/unknown -> Center,
    /// the web else-branch), so web-authored Start/End cuts load
    /// with their window intact. Every OTHER `params` entry is
    /// preserved verbatim on [`Self::params`] (T2517 — direction /
    /// orientation / axis / corner plus web-only numeric params
    /// such as `softness` now survive a read-modify-write cycle;
    /// the `"alignment"` key itself is lifted onto the field and
    /// NOT duplicated into the map). Still lossy elsewhere: clip
    /// ids, `edge` and `extra` have no counterpart on
    /// [`CutTransition`] and are dropped, so use
    /// [`transition_for_clip`] when the edge matters.
    pub fn from_model(transition: &model::Transition) -> Option<Self> {
        let kind = TransitionKind::from_wire_str(&transition.transition_type)?;
        let mut cut = Self::new(kind, transition.duration);
        cut.alignment = transition.alignment();
        cut.params = transition
            .params
            .iter()
            .filter(|(key, _)| key.as_str() != "alignment")
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        Some(cut)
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
/// This builder is kind-only (it does not read
/// [`CutTransition::params`]), so direction-dependent kinds use the
/// web defaults from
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
    let mut clean = cut_transition.clone();
    clean.sanitize();
    Some(vec![format!(
        "xfade=transition={transition}:duration={}:offset={}",
        format_xfade_sec(clean.duration_sec),
        format_xfade_sec(offset_sec)
    )])
}

/// One step of a multi-clip `xfade` chain (T1218): the transition at one
/// cut between two consecutive input streams.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct XfadeStep {
    /// Transition kind; must have a direct ffmpeg `xfade` equivalent
    /// (see [`xfade_transition_name`]) or the chain builder rejects it.
    pub kind: TransitionKind,
    /// Transition duration in seconds. Finite values are clamped into
    /// the kind's own `[min, max]` range via [`clamp_duration_for`]
    /// (so an over-long duration lands on the kind's max); a non-finite
    /// duration is rejected instead of silently defaulted — see
    /// [`build_xfade_chain_filter`].
    pub duration_sec: f64,
    /// Cumulative timeline position, in seconds, at which this
    /// transition starts within the concatenated stream. The caller
    /// computes it (it depends on every preceding clip's duration less
    /// the overlaps already taken); [`build_xfade_chain_filter`] only
    /// validates that it is finite and `>= 0.0` and emits it verbatim.
    pub offset_sec: f64,
}

/// Build a chained ffmpeg `xfade` filter fragment for `inputs`
/// consecutive streams joined by `steps` (T1218, compositing P3), e.g.
/// for two inputs `"[0:v][1:v]xfade=transition=fade:duration=1:offset=4.5[v]"`,
/// and for three inputs
/// `"[0:v][1:v]xfade=...[x0];[x0][2:v]xfade=...[v]"` — intermediate
/// results are labelled `[x0]`, `[x1]`, … and the final output is `[v]`.
/// Numbers are formatted with the same helper as [`build_xfade_args`]
/// (the private `format_xfade_sec`: 6-decimal fixed, trailing zeros trimmed).
///
/// Pure: `steps` is only read. `steps[i]` joins stream `i` (or the
/// `[x{i-1}]` chain result) to stream `i + 1`, so the caller owns the
/// graph around the fragment: inputs must already be the `[i:v]`
/// streams, padded/scaled to a common size/framerate, and `[v]` is the
/// label to consume downstream.
///
/// Validation (every failure is an `Err` naming the offending step):
///
/// - `inputs < 2`, or `steps.len() != inputs - 1` — a chain needs
///   exactly one step per cut;
/// - a step whose kind has no direct `xfade` equivalent
///   ([`xfade_transition_name`] is `None`, the 36 kinds outside
///   [`XFADE_TRANSITIONS`]) — rejected by name (wire string and
///   `Debug` variant), never coerced to a substitute transition: a
///   silently different transition would also shift every later
///   cumulative `offset_sec`;
/// - a step whose `offset_sec` is negative or non-finite
///   (`-0.0` is a valid zero and renders as `0`);
/// - a step whose `duration_sec` is non-finite. Finite durations are
///   sanitised with [`clamp_duration_for`] — clamped into the kind's
///   own `[min, max]` range (e.g. 99s on `DipToWhite` becomes its
///   1.5s max, 0s on `Crossfade` its 0.1s min) — and a clamped
///   duration that is somehow still non-finite or `<= 0.0` is also an
///   `Err` (defensive: unreachable while every per-kind minimum in
///   [`TRANSITION_KIND_INFOS`] is positive). Non-finite is rejected
///   rather than taking [`clamp_duration_for`]'s per-kind default
///   because durations here are caller-computed timeline values (like
///   `offset_sec`, which is likewise rejected): silently substituting
///   a default would desynchronise the rest of the chain.
pub fn build_xfade_chain_filter(inputs: usize, steps: &[XfadeStep]) -> Result<String, String> {
    if inputs < 2 {
        return Err(format!(
            "xfade chain requires at least 2 inputs, got {inputs}"
        ));
    }
    let expected_steps = inputs - 1;
    if steps.len() != expected_steps {
        return Err(format!(
            "xfade chain requires {expected_steps} step(s) for {inputs} input(s) \
             (steps.len() == inputs - 1), got {}",
            steps.len()
        ));
    }

    let mut out = String::new();
    for (idx, step) in steps.iter().enumerate() {
        let transition = xfade_transition_name(step.kind).ok_or_else(|| {
            format!(
                "xfade chain step {idx}: unsupported transition kind {} ({:?}) \
                 has no direct ffmpeg xfade equivalent",
                step.kind.as_str(),
                step.kind
            )
        })?;
        if !step.offset_sec.is_finite() || step.offset_sec < 0.0 {
            return Err(format!(
                "xfade chain step {idx}: offset_sec must be finite and >= 0, \
                 got {} for kind {} ({:?})",
                step.offset_sec,
                step.kind.as_str(),
                step.kind
            ));
        }
        if !step.duration_sec.is_finite() {
            return Err(format!(
                "xfade chain step {idx}: duration_sec must be finite, got {} \
                 for kind {} ({:?})",
                step.duration_sec,
                step.kind.as_str(),
                step.kind
            ));
        }
        let duration_sec = clamp_duration_for(step.kind, step.duration_sec);
        if !duration_sec.is_finite() || duration_sec <= 0.0 {
            return Err(format!(
                "xfade chain step {idx}: duration_sec {} clamped to invalid \
                 duration {duration_sec} for kind {} ({:?})",
                step.duration_sec,
                step.kind.as_str(),
                step.kind
            ));
        }

        if idx > 0 {
            out.push(';');
        }
        let left_label = if idx == 0 {
            "[0:v]".to_string()
        } else {
            format!("[x{}]", idx - 1)
        };
        let out_label = if idx + 1 == steps.len() {
            "[v]".to_string()
        } else {
            format!("[x{idx}]")
        };
        out.push_str(&format!(
            "{left_label}[{}:v]xfade=transition={transition}:duration={}:offset={}{out_label}",
            idx + 1,
            format_xfade_sec(duration_sec),
            format_xfade_sec(step.offset_sec)
        ));
    }
    Ok(out)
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
    if t.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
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
    if end_sec.partial_cmp(&start_sec) != Some(std::cmp::Ordering::Greater) {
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

// ---------------------------------------------------------------------------
// Shared pair (cut) duration + windows + lookup (T778)
// ---------------------------------------------------------------------------

/// The ONE transition duration shared by both sides of a cut between
/// clip A and clip B, in seconds:
/// `min(effective_transition_duration_sec(clip_a, stored),
/// effective_transition_duration_sec(clip_b, stored))`.
///
/// Reusing the T735 per-clip effective duration on each side means the
/// shared value is the panel-clamped stored duration additionally
/// capped at half of *each* clip (`min(clamp(stored), a/2, b/2)`, with
/// the usual `stored <= 0.0` finite -> `0.0` / non-finite -> 1s rules
/// from [`effective_transition_duration_sec`]). It is therefore `0.0`
/// when either clip is degenerate (sanitised duration `0.0`: zero,
/// negative or non-finite) or the stored duration says "no transition".
/// On a very short clip it can fall below [`MIN_DURATION_SEC`], exactly
/// like the per-clip effective duration. Pure.
pub fn shared_pair_transition_duration(
    clip_a_duration_sec: f64,
    clip_b_duration_sec: f64,
    stored_duration_sec: f64,
) -> f64 {
    effective_transition_duration_sec(clip_a_duration_sec, stored_duration_sec).min(
        effective_transition_duration_sec(clip_b_duration_sec, stored_duration_sec),
    )
}

/// The pair windows at one cut: `(a_out_window, b_in_window)` in
/// timeline seconds, both of length `D =
/// shared_pair_transition_duration(a_dur, b_dur, stored)`:
///
/// - A-out: `(a_end - D, a_end)` with `a_end = a_start + a_dur`
///   (the last `D` seconds of clip A);
/// - B-in: `(b_start, b_start + D)` (the first `D` seconds of clip B).
///
/// T735's [`transition_window`] computed each side independently,
/// so at a cut between clips of different durations the two windows
/// could come out different lengths and a preview could not paint one
/// shared cut span. Here both sides use the same `D`, so the windows
/// always have equal length, and each stays inside its own clip
/// (`D` is at most half of each clip). Positions are anchored
/// independently — A pinned to A's end, B pinned to B's start — so
/// only the *duration* is shared: with contiguous clips
/// (`b_start == a_end`, the usual cut) the windows sit either side of
/// the shared cut-boundary time (`b_start`, i.e. `a_end`), adjacent
/// and non-overlapping (`(cut - D, cut)` and `(cut, cut + D)`); with a
/// gap between the clips the windows are separated by that gap, and
/// with overlapping clips they may overlap — equal `D` either way,
/// and painting/progress per side stays with
/// [`transition_progress_at`] on each window separately.
///
/// Starts/durations are sanitised exactly as in [`transition_window`]
/// (non-finite/negative -> `0.0`, via the same
/// `sanitize_non_negative_f64` helper), and `D` comes from
/// [`shared_pair_transition_duration`]. The windows are then built
/// directly from `D` rather than by calling `transition_window` per
/// side with `D` as the stored duration: that would re-clamp `D` to
/// the panel minimum (`0.1`) on the non-limiting side when the other
/// clip forces `D < 0.1`, breaking the equal-length guarantee. With
/// `D == 0.0` the windows are empty at the respective clip edges
/// (`(a_end, a_end)` and `(b_start, b_start)`), matching
/// `transition_window` for a `0.0` duration. `stored_duration_sec` is
/// the raw stored scalar (see [`effective_transition_duration_sec`]
/// for the `<= 0.0` / non-finite rules); a duration already sanitised
/// by [`transition_for_pair`] is also accepted. Pure.
pub fn pair_transition_windows(
    clip_a_start_sec: f64,
    clip_a_duration_sec: f64,
    clip_b_start_sec: f64,
    clip_b_duration_sec: f64,
    stored_duration_sec: f64,
) -> ((f64, f64), (f64, f64)) {
    let clip_a_start_sec = sanitize_non_negative_f64(clip_a_start_sec);
    let clip_a_duration_sec = sanitize_non_negative_f64(clip_a_duration_sec);
    let clip_b_start_sec = sanitize_non_negative_f64(clip_b_start_sec);
    let clip_b_duration_sec = sanitize_non_negative_f64(clip_b_duration_sec);
    let duration_sec = shared_pair_transition_duration(
        clip_a_duration_sec,
        clip_b_duration_sec,
        stored_duration_sec,
    );
    let clip_a_end_sec = clip_a_start_sec + clip_a_duration_sec;
    (
        (clip_a_end_sec - duration_sec, clip_a_end_sec),
        (clip_b_start_sec, clip_b_start_sec + duration_sec),
    )
}

/// The single transition governing the cut from clip `clip_a_id` to
/// clip `clip_b_id`, converted to the panel view. Pure.
///
/// Resolution precedence (mirroring T735's [`transition_for_clip`]:
/// within a tier the first match in list order with a known kind
/// wins, and matches with an unknown `transition_type` are skipped,
/// never coerced — so an unknown-kind match falls through to the next
/// match/tier and the result is `None` only when no known match
/// remains anywhere):
///
/// 1. Exact pair transition: `clip_a_id == a`, `clip_b_id == Some(b)`
///    and no `edge` (T735's pair shape). This tier wins over edge
///    transitions even when they appear earlier in the list. A
///    pair-shaped record carrying an `edge` is not tier 1 (it can
///    still be found by tier 2/3 below, e.g. `edge == "out"` on A).
/// 2. A-out fallback: [`transition_for_clip`] for clip A with
///    [`TransitionEdge::Out`] — so an explicit `"out"` edge on A, or
///    (inheriting T735's side matching) a no-edge pair starting at A.
/// 3. B-in fallback: [`transition_for_clip`] for clip B with
///    [`TransitionEdge::In`] — an explicit `"in"` edge on B, or a
///    no-edge pair ending at B.
///
/// `None` when either id is empty or nothing matches. The returned
/// duration is panel-sanitised ([`clamp_duration_sec`] via
/// [`CutTransition::from_model`]) only: this lookup takes no clip
/// durations, so there is no clip-duration storage cap (the fallback
/// calls pass a non-finite clip duration, which
/// [`transition_for_clip`] sanitises to "no cap"); the half-clip /
/// shared caps are applied later by
/// [`shared_pair_transition_duration`] / [`pair_transition_windows`]
/// when painting.
pub fn transition_for_pair(
    clip_a_id: &str,
    clip_b_id: &str,
    transitions: &[model::Transition],
) -> Option<CutTransition> {
    if clip_a_id.is_empty() || clip_b_id.is_empty() {
        return None;
    }
    // Tier 1: exact pair (no edge), first known kind in list order.
    if let Some(cut) = transitions
        .iter()
        .filter(|transition| {
            transition.edge.is_none()
                && transition.clip_a_id == clip_a_id
                && transition.clip_b_id.as_deref() == Some(clip_b_id)
        })
        .find_map(CutTransition::from_model)
    {
        return Some(cut);
    }
    // Tiers 2/3: A-out side first, then B-in side, exactly as
    // transition_for_clip resolves each side (unknown kinds skipped).
    // A non-finite clip duration means "no storage cap" there.
    transition_for_clip(clip_a_id, transitions, TransitionEdge::Out, f64::NAN).or_else(|| {
        transition_for_clip(clip_b_id, transitions, TransitionEdge::In, f64::NAN)
    })
}

// ---------------------------------------------------------------------------
// Aligned cut windows (T2413)
// ---------------------------------------------------------------------------

/// Raw aligned window arithmetic (T2413): `[start, end]` for a cut at
/// `cut_time_sec` with `duration_sec`, per `alignment` — Start
/// `[cut, cut + D]`, Center `[cut - D/2, cut + D/2]`, End
/// `[cut - D, cut]` (web `TransitionEngine.getTransitionWindow`).
/// Assumes finite `cut_time_sec` and finite positive `duration_sec`
/// (callers validate, as in [`cut_transition_progress_at`]); no
/// sanitising here. Pure.
fn aligned_cut_window(
    cut_time_sec: f64,
    duration_sec: f64,
    alignment: TransitionAlignment,
) -> (f64, f64) {
    match alignment {
        TransitionAlignment::Start => (cut_time_sec, cut_time_sec + duration_sec),
        TransitionAlignment::End => (cut_time_sec - duration_sec, cut_time_sec),
        TransitionAlignment::Center => {
            let half_sec = duration_sec / 2.0;
            (cut_time_sec - half_sec, cut_time_sec + half_sec)
        }
    }
}

/// The timeline window `(start_sec, end_sec)` a pair transition of
/// `duration_sec` occupies at a cut at `cut_time_sec`, per
/// `alignment` (T2413): Start `[cut, cut + D]`, Center
/// `[cut - D/2, cut + D/2]`, End `[cut - D, cut]` — the web
/// `TransitionEngine.getTransitionWindow` placement (the web
/// `cut` there is clip A's end, which for adjacent clips is clip
/// B's start). Callers painting timeline spans (e.g. `app.rs`
/// deriving `timeline::TimelineState::transition_spans`) should
/// use this instead of hard-coding the centred form.
///
/// Sanitising: a non-finite `cut_time_sec` yields the empty window
/// `(0.0, 0.0)`; a non-finite or `<= 0.0` `duration_sec` ("no
/// transition") yields the empty window at the cut `(cut, cut)`
/// for a finite cut. An empty window paints/progresses as nothing
/// (see [`crate::timeline::transition_span_rect`]'s empty-span
/// skip). Finite positive inputs are used as given — no panel
/// clamp and no window-bound overflow check (callers wanting the
/// progress query's `None`-on-overflow contract should use
/// [`cut_transition_progress_at_aligned`]). Pure.
pub fn transition_window_at_cut(
    cut_time_sec: f64,
    duration_sec: f64,
    alignment: TransitionAlignment,
) -> (f64, f64) {
    if !cut_time_sec.is_finite() {
        return (0.0, 0.0);
    }
    if !duration_sec.is_finite() || duration_sec <= 0.0 {
        return (cut_time_sec, cut_time_sec);
    }
    aligned_cut_window(cut_time_sec, duration_sec, alignment)
}

// ---------------------------------------------------------------------------
// Transition handle geometry (T1783)
// ---------------------------------------------------------------------------

/// Available transition handles on both sides of one cut, in seconds:
/// how far the cut's transition window may extend into the
/// previous clip (`before_sec`, from the cut back to the previous
/// clip's start) and into the next clip (`after_sec`, from the cut
/// forward to the next clip's end) — see [`transition_handles`] /
/// [`transition_handles_aligned`].
///
/// Pure data: nothing here is drawn or dragged on a timeline. A side
/// whose neighbour span is unknown is *unbounded* and reads as
/// `f64::INFINITY` (never `0.0`, which would wrongly say "no room"):
/// a finite handle says exactly how far the transition may reach on
/// that side before it would spill past the neighbour clip's outer
/// edge. Fields are plain values produced by [`transition_handles`];
/// they may also be built by hand, and [`handles_fit`] checks any
/// values safely (see there).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TransitionHandles {
    /// Handle before the cut, in seconds: `cut - prev_start`, clamped
    /// to `>= 0.0`, or `f64::INFINITY` when the previous span (or the
    /// cut itself) is missing/non-finite and so imposes no limit.
    pub before_sec: f64,
    /// Handle after the cut, in seconds: `next_end - cut`, clamped to
    /// `>= 0.0`, or `f64::INFINITY` when the next span (or the cut
    /// itself) is missing/non-finite and so imposes no limit.
    pub after_sec: f64,
    /// `duration_sec` as clamped by this geometry (see
    /// [`transition_handles`]): always finite and `>= 0.0` for values
    /// produced there. [`handles_fit`] recomputes the fit from
    /// `before_sec`/`after_sec` and ignores this field, so a different
    /// duration can be checked against the same handles.
    pub clamped_duration_sec: f64,
}

/// Transition handle geometry at one cut (T1783): the handles a
/// transition spanning its aligned window (T2413 — for Center,
/// *centred on the cut*, spanning `[cut - duration/2,
/// cut + duration/2]`) has inside its two neighbouring clips, plus
/// the duration that geometry allows. [`transition_handles`] is
/// this function at [`TransitionAlignment::Center`].
///
/// `prev_clip_span` / `next_clip_span` are each clip's timeline
/// `(start_sec, end_sec)` span, or `None` when that neighbour is
/// unknown. The available handles need only the outer bounds:
///
/// - before: `cut_time_sec - prev_start` (previous clip's start);
/// - after: `next_end - cut_time_sec` (next clip's end);
///
/// each clamped to `>= 0.0` (a previous clip starting after the cut,
/// or a next clip ending before it, leaves no handle on that side).
/// Only those outer bounds are consulted — the inner bounds
/// (`prev_end` / `next_start`) do not shorten a handle when the clips
/// gap or overlap at the cut. `clamped_duration_sec` is then the
/// largest duration whose aligned window fits its neighbours:
/// `min(duration_sec, 2 * before, 2 * after)` for Center (the whole
/// centred span must fit, so each side contributes twice its
/// handle), `min(duration_sec, after)` for Start (the window lies
/// wholly after the cut), and `min(duration_sec, before)` for End.
///
/// Missing spans are *unbounded on that side*: with no previous span
/// `before_sec` is `f64::INFINITY` and only the after side limits the
/// duration (e.g. `min(duration, 2 * after)` for Center); with
/// neither span the requested duration passes through untouched. A
/// zero-length neighbour on the side the alignment reaches into is
/// not missing — it yields a `0.0` handle there and clamps the
/// duration to `0.0` (for Start only the after handle can clamp,
/// for End only the before handle).
///
/// Sanitising (all inputs): a span counts as missing when either
/// bound is non-finite (the span is treated whole — a corrupt end
/// makes its start untrustworthy too); a non-finite `cut_time_sec`
/// makes *both* handles unbounded, since neither outer bound can be
/// measured from an unknown cut; a non-finite or `<= 0.0`
/// `duration_sec` reads as "no transition" (`0.0`, missing-duration
/// included — unlike [`effective_transition_duration_sec`]'s stored
/// durations this is caller-computed geometry, so nothing is silently
/// substituted). Finite values are otherwise used as given, even
/// negative timeline positions: only the resulting handles and the
/// clamped duration are floored at `0.0`.
///
/// This is geometry only: no panel clamp ([`clamp_duration_sec`] /
/// [`clamp_transition_duration`]) and no half-clip cap
/// ([`effective_transition_duration_sec`]) is applied — pass an
/// already-sanitised duration in. For handles built by this function
/// the result is well-defined throughout: `before_sec`/`after_sec`
/// are each finite `>= 0.0` or `+INFINITY`, and
/// `clamped_duration_sec` is always finite `>= 0.0` (the difference
/// of two finite inputs can only overflow to `±INFINITY`, which the
/// `>= 0.0` floor or the `min` absorbs). Pure. No timeline handles are
/// created — callers render/drag from these numbers themselves.
pub fn transition_handles_aligned(
    cut_time_sec: f64,
    duration_sec: f64,
    alignment: TransitionAlignment,
    prev_clip_span: Option<(f64, f64)>,
    next_clip_span: Option<(f64, f64)>,
) -> TransitionHandles {
    // A span with any non-finite bound is missing whole; a non-finite
    // cut has no measurable distance to either outer bound.
    let prev_span = prev_clip_span.filter(|span| span.0.is_finite() && span.1.is_finite());
    let next_span = next_clip_span.filter(|span| span.0.is_finite() && span.1.is_finite());
    let cut_sec = if cut_time_sec.is_finite() {
        Some(cut_time_sec)
    } else {
        None
    };
    let requested_sec = if duration_sec.is_finite() && duration_sec > 0.0 {
        duration_sec
    } else {
        0.0
    };

    let before_sec = match (cut_sec, prev_span) {
        (Some(cut), Some((prev_start, _))) => (cut - prev_start).max(0.0),
        _ => f64::INFINITY,
    };
    let after_sec = match (cut_sec, next_span) {
        (Some(cut), Some((_, next_end))) => (next_end - cut).max(0.0),
        _ => f64::INFINITY,
    };
    // INFINITY handles never limit (2.0 * INFINITY == INFINITY).
    // Start reaches only into the after handle, End only into the
    // before handle; Center reaches half into each (see above).
    let clamped_duration_sec = match alignment {
        TransitionAlignment::Start => requested_sec.min(after_sec),
        TransitionAlignment::End => requested_sec.min(before_sec),
        TransitionAlignment::Center => requested_sec
            .min(2.0 * before_sec)
            .min(2.0 * after_sec),
    };

    TransitionHandles {
        before_sec,
        after_sec,
        clamped_duration_sec,
    }
}

/// [`transition_handles_aligned`] at [`TransitionAlignment::Center`]
/// (the pre-T2413 centred behaviour, preserved exactly).
pub fn transition_handles(
    cut_time_sec: f64,
    duration_sec: f64,
    prev_clip_span: Option<(f64, f64)>,
    next_clip_span: Option<(f64, f64)>,
) -> TransitionHandles {
    transition_handles_aligned(
        cut_time_sec,
        duration_sec,
        TransitionAlignment::Center,
        prev_clip_span,
        next_clip_span,
    )
}

/// Whether an aligned transition of `duration_sec` fits inside
/// `handles` (T1783, alignment T2413): Center needs its
/// half-duration on each side — `duration_sec <= 2 * before_sec`
/// and `<= 2 * after_sec`; Start needs `duration_sec <= after_sec`
/// only; End needs `duration_sec <= before_sec` only.
/// [`handles_fit`] is this function at Center. This recomputes
/// from the two handle fields and ignores
/// [`TransitionHandles::clamped_duration_sec`], so any duration —
/// not just the one the handles were built with — can be checked
/// against the same cut geometry.
///
/// `duration_sec` must be finite and `>= 0.0`; negative or
/// non-finite durations never fit (not even `+INFINITY` against
/// unbounded `f64::INFINITY` handles). A `0.0` duration ("no
/// transition") fits any well-formed handles. Handles are otherwise
/// taken as given: a hand-built negative or NaN handle fits nothing
/// (the comparisons fail), and an `f64::INFINITY` handle admits every
/// finite duration on that side. Pure.
pub fn handles_fit_aligned(
    handles: &TransitionHandles,
    duration_sec: f64,
    alignment: TransitionAlignment,
) -> bool {
    if !duration_sec.is_finite() || duration_sec < 0.0 {
        return false;
    }
    match alignment {
        TransitionAlignment::Start => duration_sec <= handles.after_sec,
        TransitionAlignment::End => duration_sec <= handles.before_sec,
        TransitionAlignment::Center => {
            duration_sec <= 2.0 * handles.before_sec
                && duration_sec <= 2.0 * handles.after_sec
        }
    }
}

/// [`handles_fit_aligned`] at [`TransitionAlignment::Center`]
/// (the pre-T2413 centred behaviour, preserved exactly).
pub fn handles_fit(handles: &TransitionHandles, duration_sec: f64) -> bool {
    handles_fit_aligned(handles, duration_sec, TransitionAlignment::Center)
}

/// Per-cut transition state for one track: a transition per cut index
/// (cut `i` is between clips `i` and `i + 1`), the cut currently
/// selected in the panel, the kind-picker search text (T1074), and —
/// optionally — the name of the track those cuts belong to (T1371).
/// In-memory panel state only — persist via [`Self::to_models`]; the
/// search text and track name are panel-only and never written to a
/// model. The cuts map itself is still global to this state (one map
/// edited for whichever track the caller points the panel at); the
/// track name only makes that scope visible — see [`track_label`].
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TransitionsState {
    /// Transition per cut index, 0-based.
    pub cuts: BTreeMap<usize, CutTransition>,
    /// Cut index the panel is editing.
    pub selected_cut: usize,
    /// Name of the track whose cuts this state edits (T1371), as set
    /// by the app integrator per selected track (e.g. `"V2"`, or
    /// `crate::timeline::default_track_name(i)` for an indexed track).
    /// `render_transitions_panel` shows `"Track: {name}"` via
    /// [`track_label`] only when this is a non-blank `Some`; `None`
    /// (the default) renders no track label, exactly as before this
    /// field existed.
    pub track_name: Option<String>,
    /// Kind-picker search text (T1074): edited by the search box in
    /// [`render_transitions_panel`] and applied with
    /// [`filter_transition_kinds`] (see [`Self::filtered_kinds`]). Stored
    /// verbatim (trimming/casing is the filter's job); blank matches
    /// every kind. Defaults to empty, so a default/new state shows all
    /// 46 kinds exactly as before this field existed.
    pub query: String,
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
        self.cuts.get(&cut).cloned()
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

    /// Set the selected cut's kind, re-clamping the stored duration
    /// into the NEW kind's own range (T1743): switching a 2s
    /// `Crossfade` cut to `Flash` (max 1s) lands on 1s rather than
    /// carrying an out-of-range duration. Duration (when in the new
    /// kind's range), alignment and still-supported params are
    /// preserved (T2498/T2517 card-selection pattern); segmented
    /// params the NEW kind does not take (or whose stored value it
    /// does not allow) are pruned via
    /// [`CutTransition::retain_supported_params`], mirroring web
    /// `handleTypeChange` rebuilding params per kind.
    pub fn set_selected_kind(&mut self, kind: TransitionKind) {
        let cut = self.selected_mut();
        cut.kind = kind;
        cut.duration_sec = clamp_transition_duration(kind, cut.duration_sec);
        cut.retain_supported_params();
    }

    /// Set the selected cut's duration, clamped into the selected
    /// kind's own range (T1743, via [`clamp_transition_duration`];
    /// previously the global `0.1..=2.0` only, which let e.g. a
    /// `Glitch` cut sit at 2s despite its 1s cap).
    pub fn set_selected_duration(&mut self, duration_sec: f64) {
        let kind = self.selected().kind;
        let cut = self.selected_mut();
        cut.duration_sec = clamp_transition_duration(kind, duration_sec);
    }

    /// Set the selected cut's alignment (T2421, completing the
    /// T2413 core): inserts the selected cut when absent (via
    /// [`Self::selected_mut`], which also re-sanitises the duration
    /// into the global `0.1..=2.0`s range) and sets only
    /// [`CutTransition::alignment`] — kind and duration are otherwise
    /// untouched. There is deliberately NO per-alignment handle
    /// clamp here (Start `<=` clip-B duration, End `<=` clip-A,
    /// Center `<=` twice the smaller handle): [`TransitionsState`]
    /// carries no neighbour spans, so that clamp belongs to callers
    /// that know the spans, via [`transition_handles_aligned`] /
    /// [`handles_fit_aligned`] (T2413).
    pub fn set_selected_alignment(&mut self, alignment: TransitionAlignment) {
        self.selected_mut().alignment = alignment;
    }

    /// Set one segmented web param on the selected cut (T2517):
    /// writes `params[key] = value` (wire values, see
    /// [`param_support`]) merged into
    /// [`CutTransition::params`] — only that key's entry changes;
    /// kind, duration, alignment and every other param entry are
    /// preserved, so this write never clobbers `params.alignment`
    /// handling (and [`Self::set_selected_alignment`] never
    /// clobbers this entry: alignment lives on the cut field and
    /// merges into the model map only at `to_model` time).
    ///
    /// Returns `false` — mutating nothing, not even inserting the
    /// selected cut — when the selected kind does not support
    /// `key` or `value` is not an allowed wire value for it
    /// (validation happens on the pure [`Self::selected`] read
    /// BEFORE [`Self::selected_mut`]). On `true` the selected cut
    /// is inserted when absent, like the other setters.
    pub fn set_selected_param(&mut self, key: &str, value: &str) -> bool {
        let kind = self.selected().kind;
        let Some(values) = param_support(kind).values_for(key) else {
            return false;
        };
        if !values.contains(&value) {
            return false;
        }
        self.selected_mut()
            .params
            .insert(key.to_string(), Value::String(value.to_string()));
        true
    }

    /// [`Self::set_selected_param`] for `params.direction` (T2517).
    pub fn set_selected_direction(&mut self, value: &str) -> bool {
        self.set_selected_param("direction", value)
    }

    /// [`Self::set_selected_param`] for `params.orientation` (T2517).
    pub fn set_selected_orientation(&mut self, value: &str) -> bool {
        self.set_selected_param("orientation", value)
    }

    /// [`Self::set_selected_param`] for `params.axis` (T2517, `flip`).
    pub fn set_selected_axis(&mut self, value: &str) -> bool {
        self.set_selected_param("axis", value)
    }

    /// [`Self::set_selected_param`] for `params.corner` (T2517).
    pub fn set_selected_corner(&mut self, value: &str) -> bool {
        self.set_selected_param("corner", value)
    }

    /// The selected cut's stored string value for segmented param
    /// `key` (T2517), if any. Pure read — inserts nothing, and
    /// reports the STORED value only (the web default for an unset
    /// param is [`param_default_for`]; the panel's segmented rows
    /// combine the two via `effective_param_value`).
    pub fn selected_param_str(&self, key: &str) -> Option<String> {
        self.selected().param_str(key).map(str::to_string)
    }

    /// Set the kind-picker search text, stored verbatim (the filter
    /// trims and lowercases it; see [`filter_transition_kinds`]).
    pub fn set_query(&mut self, query: impl Into<String>) {
        self.query = query.into();
    }

    /// The [`TRANSITION_KIND_INFOS`] entries matching the current
    /// [`Self::query`] (T1074), in table order: all 46 kinds for a blank
    /// query. Pure read — inserts nothing and never touches `cuts`.
    pub fn filtered_kinds(&self) -> Vec<&'static TransitionKindInfo> {
        filter_transition_kinds(&self.query)
    }

    /// Method form of the free [`filter_transition_kinds`] over
    /// [`Self::query`]; identical to [`Self::filtered_kinds`].
    pub fn filtered_transition_kinds(&self) -> Vec<&'static TransitionKindInfo> {
        self.filtered_kinds()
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
            self.cuts.insert(index, current.clone());
        }
    }

    /// Apply a global [`TransitionPreset`] to the selected cut
    /// (T1743): method form of [`apply_preset_to_state`] — sets the
    /// selected kind and its per-kind-clamped duration (inserting
    /// the selected cut first when absent), plus the preset's
    /// carried alignment/params when it carries them (T2877).
    pub fn apply_transition_preset(&mut self, preset: &TransitionPreset) {
        apply_preset_to_state(self, preset);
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

// ---------------------------------------------------------------------------
// Clearing + counting stored cuts (T2082)
// ---------------------------------------------------------------------------

/// Clear every stored cut transition from `state` (T2082): empties
/// the sparse `cuts` map (`state.cuts.clear()`) and resets
/// `selected_cut` to `0`.
///
/// `0` is the empty-state sentinel already used throughout this file:
/// [`TransitionsState::default`] / [`TransitionsState::new`] select
/// cut `0`, [`TransitionsState::clamp_selected`] selects `0` when the
/// cut count is `0`, and an empty [`load_cuts_into_state`] falls back
/// to `0`. Since `cuts` is a sparse `BTreeMap<usize, CutTransition>`
/// (T1927), `0` here selects nothing stored — `state.get(0)` is
/// `None` after clearing (and [`TransitionsState::selected`] still
/// returns the `crossfade` default without inserting anything, as
/// it does for any unstored cut).
///
/// Every other field is left untouched: `track_name` and `query`
/// (the kind-picker search text) survive verbatim, so panel identity
/// and search state are preserved across a clear; clear them
/// separately if a full reset to [`TransitionsState::default`] is
/// wanted instead. Clearing an already-empty state is a no-op apart
/// from the `selected_cut = 0` reset.
pub fn clear_transitions(state: &mut TransitionsState) {
    state.cuts.clear();
    state.selected_cut = 0;
}

/// Number of cut transitions currently stored in `state` (T2082):
/// the free-function form of [`TransitionsState::len`] (T1927),
/// delegating to it directly.
///
/// This counts stored entries in the sparse `cuts` map only — a
/// state storing only cut `5` counts `1`, not `6`. It is NOT the
/// track's total cut count (`clips.len().saturating_sub(1)`; see
/// [`render_transitions_panel`]): unstored cuts have no entry and
/// are not counted. Pure read.
pub fn transition_cut_count(state: &TransitionsState) -> usize {
    state.len()
}

// ---------------------------------------------------------------------------
// Removing a single stored cut (T2129)
// ---------------------------------------------------------------------------

/// Remove the transition stored at `cut` from `state` (T2129):
/// `state.cuts.remove(&cut)`, returning `true` when an entry was
/// present there (and is now gone) and `false` when none was stored
/// at `cut` (the map is then unchanged; this does not insert a
/// default or renumber any other cut — the map stays sparse).
///
/// Selection is normalised afterwards with exactly the fallback
/// [`load_cuts_into_state`] applies (T1984): `selected_cut` is
/// preserved when it is still present in the map, otherwise it
/// becomes the first remaining key (the smallest cut index,
/// `BTreeMap` order), or `0` when no cuts remain. That normalisation
/// runs whether or not `cut` was present, so a dangling selection
/// (pointing at an unstored cut) snaps to the first remaining key /
/// `0` even on a `false` return, while a present selection is
/// preserved verbatim. Every other field (`track_name`, `query`)
/// is left untouched.
///
/// This deliberately does NOT reuse
/// [`TransitionsState::clamp_selected`]: that helper clamps by
/// dense range (`0..cut_count`, a track total this free function
/// is not given, landing on `cut_count - 1` whether or not that
/// cut is stored), which is wrong for the sparse map — e.g. with
/// cuts `{1, 5, 9}` removing `5` must select `1`, the first
/// remaining key. Contrast [`clear_transitions`] (T2082), which
/// drops every entry; this drops only the one at `cut`.
pub fn remove_transition_at(state: &mut TransitionsState, cut: usize) -> bool {
    let removed = state.cuts.remove(&cut).is_some();
    if state.get(state.selected_cut).is_none() {
        state.selected_cut = state.cuts.keys().next().copied().unwrap_or(0);
    }
    removed
}

/// Remove the transition at the currently selected cut (T2129):
/// [`remove_transition_at`] at `state.selected_cut`, returning
/// `true` when the selected cut had a stored transition (now
/// removed) and `false` when it had none.
///
/// Because a removed selected cut is by construction no longer
/// present, the selection always lands on the first remaining key
/// (or `0` when none remain) — see [`remove_transition_at`] for
/// the shared normalisation, including the dangling-selection
/// (`false` return) case, and for why
/// [`TransitionsState::clamp_selected`] is not used on this sparse
/// map. `track_name`/`query` are left untouched.
pub fn remove_selected_transition(state: &mut TransitionsState) -> bool {
    let selected = state.selected_cut;
    remove_transition_at(state, selected)
}

// ---------------------------------------------------------------------------
// Active transitions at a time (T1905)
// ---------------------------------------------------------------------------

/// Raw linear `0.0..=1.0` progress of `time_sec` through the
/// transition at a cut at `cut_time_sec` whose span is
/// `duration_sec`, placed per `alignment` (T2413; cf.
/// [`transition_window_at_cut`]): the closed aligned window —
/// `[cut_time_sec, cut_time_sec + duration_sec]` for Start,
/// `[cut_time_sec - duration_sec, cut_time_sec]` for End, and the
/// centred `[cut_time_sec - duration_sec / 2,
/// cut_time_sec + duration_sec / 2]` (cf. the centred span in
/// [`transition_handles`]) for Center — maps linearly to
/// `0.0..=1.0`: `0.0` at the window start, `0.5` at the window
/// middle (the cut itself only for Center), `1.0` at the window
/// end, i.e. `(time_sec - window_start) / duration_sec`, clamped
/// to `0.0..=1.0` against rounding at the ends.
/// [`cut_transition_progress_at`] is this function at Center.
///
/// `None` when `time_sec` lies outside that closed window, and also
/// when there is no well-defined window: any input non-finite
/// (`cut_time_sec`, `duration_sec` or `time_sec`), a non-finite
/// window bound (overflow at extreme magnitudes), or
/// `duration_sec <= 0.0` ("no transition" — a zero span has no
/// interior progress to report, not even at the cut). Endpoints are
/// inclusive here (`Some(0.0)` / `Some(1.0)`); contrast
/// [`transitions_at_time`], whose activeness test is strict
/// inside the aligned window, so a time exactly on a window edge
/// has progress here but is not reported active there.
///
/// `duration_sec` is used as given (finite and positive): no panel
/// clamp ([`clamp_duration_sec`] / [`clamp_transition_duration`]) is
/// applied, so pass an already-sanitised duration — stored
/// [`CutTransition`] durations normally are (see
/// [`CutTransition::sanitize`]). The result is un-eased linear
/// progress; apply [`ease_transition`] to it if easing is wanted.
/// (For the older clip-edge form — eased `f32` progress through a
/// [`transition_window`], clamped to `0.0..=1.0` and never `None` —
/// see [`transition_progress_at`]; this cut query is
/// `cut_`-prefixed precisely because that name is taken and Rust
/// has no overloading.) Pure.
pub fn cut_transition_progress_at_aligned(
    cut_time_sec: f64,
    duration_sec: f64,
    alignment: TransitionAlignment,
    time_sec: f64,
) -> Option<f64> {
    if !cut_time_sec.is_finite()
        || !duration_sec.is_finite()
        || duration_sec <= 0.0
        || !time_sec.is_finite()
    {
        return None;
    }
    let (start_sec, end_sec) = aligned_cut_window(cut_time_sec, duration_sec, alignment);
    if !start_sec.is_finite() || !end_sec.is_finite() {
        return None;
    }
    if time_sec < start_sec || time_sec > end_sec {
        return None;
    }
    Some(((time_sec - start_sec) / duration_sec).clamp(0.0, 1.0))
}

/// [`cut_transition_progress_at_aligned`] at
/// [`TransitionAlignment::Center`] (the pre-T2413 centred
/// behaviour, preserved exactly).
pub fn cut_transition_progress_at(
    cut_time_sec: f64,
    duration_sec: f64,
    time_sec: f64,
) -> Option<f64> {
    cut_transition_progress_at_aligned(
        cut_time_sec,
        duration_sec,
        TransitionAlignment::Center,
        time_sec,
    )
}

/// Indices of the stored cuts whose aligned transition is active at
/// `time_sec` (T1905, alignment T2413): cut `i` is active iff it is
/// stored in `state.cuts` and `time_sec` lies strictly inside cut
/// `i`'s aligned window (see [`transition_window_at_cut`]) — for a
/// Center cut that is the original
/// `|time_sec - cut_times[i]| < duration_i / 2` form (strict — a
/// time exactly half of cut `i`'s duration from its cut is NOT
/// active), where `duration_i` is that cut's stored
/// [`CutTransition::duration_sec`] and the alignment is its stored
/// [`CutTransition::alignment`]. Indices are returned in ascending
/// order. Pure read: `state` is never mutated.
///
/// `cut_times` is a dense parallel slice indexed by cut index:
/// `cut_times[i]` is the timeline time of cut `i` (the caller
/// computes it, e.g. from clip ends — [`TransitionsState`] itself
/// carries no cut times, only the `selected_cut` index and the
/// sparse `cuts` map). Length mismatch is handled by intersection,
/// i.e. effectively the minimum of the two sides: only indices
/// present in BOTH are considered. A stored cut at or past
/// `cut_times.len()` is ignored (no parallel time to test), and a
/// `cut_times` entry with no stored cut is ignored (no duration to
/// test against — the synthesised default from
/// [`TransitionsState::selected`] is deliberately NOT substituted,
/// so an unstored cut is never reported active).
///
/// Sanitising: a non-finite `time_sec` yields an empty vec. Per
/// cut, a non-finite `cut_times[i]`, or a non-finite / `<= 0.0`
/// stored duration, means that cut is never active (skipped; other
/// cuts are unaffected). Finite positive durations are used as
/// given with no re-clamp — stored cuts normally already carry
/// sanitised durations (0.1..=2.0s via
/// [`TransitionsState::set_cut`] / [`CutTransition::sanitize`]),
/// while a hand-built out-of-range duration simply defines its own
/// wider/narrower window, and `0.0` reads as "no transition".
/// An empty state or empty `cut_times` yields an empty vec.
///
/// Boundary note: activeness here is strict inside the aligned
/// window, whereas [`cut_transition_progress_at_aligned`] treats
/// its window as closed and reports `0.0`/`1.0` at the endpoints —
/// so at exactly a window edge that helper returns
/// `Some(0.0)`/`Some(1.0)` while this query omits the cut. A cut
/// whose aligned window bounds overflow to non-finite is skipped
/// (mirroring that helper's `None` there).
pub fn transitions_at_time(
    state: &TransitionsState,
    cut_times: &[f64],
    time_sec: f64,
) -> Vec<usize> {
    if !time_sec.is_finite() {
        return Vec::new();
    }
    let mut active = Vec::new();
    for (index, cut_time_sec) in cut_times.iter().enumerate() {
        let Some(cut) = state.get(index) else {
            continue;
        };
        if !cut_time_sec.is_finite() {
            continue;
        }
        let duration_sec = cut.duration_sec;
        if !duration_sec.is_finite() || duration_sec <= 0.0 {
            continue;
        }
        let (start_sec, end_sec) =
            aligned_cut_window(*cut_time_sec, duration_sec, cut.alignment);
        if !start_sec.is_finite() || !end_sec.is_finite() {
            continue;
        }
        if time_sec > start_sec && time_sec < end_sec {
            active.push(index);
        }
    }
    active
}

// ---------------------------------------------------------------------------
// Nearest cut lookup (T2066)
// ---------------------------------------------------------------------------

/// Index into `cut_times` of the cut nearest to `time_sec` (T2066):
/// the valid entry minimising `|time_sec - cut_times[i]|`. Ties
/// (entries equidistant from `time_sec`, including duplicate cut
/// times) keep the EARLIER index — the scan only replaces the
/// incumbent on a strictly smaller distance. Pure read. The slice
/// need not be sorted; every entry is scanned.
///
/// `cut_times` is a parallel slice indexed by cut index, as in
/// [`transitions_at_time`]: the returned index is a slice position
/// the caller can use as a key into the stored
/// `BTreeMap<usize, CutTransition>` (or [`TransitionsState`]). This
/// is a pure slice query — stored-transition presence/durations
/// are not consulted, so a cut with no stored transition can still
/// be the nearest; intersect with the storage when only stored
/// cuts count.
///
/// Sanitising (finite `>= 0.0`, mirroring the `offset_sec` guard
/// in [`build_xfade_args`] and the finite checks in
/// [`transitions_at_time`]): a non-finite or negative `time_sec`
/// yields `None` (`-0.0` is a valid zero). Per entry, a
/// non-finite or negative `cut_times[i]` is skipped (other entries
/// are unaffected), so a bogus negative entry is never reported
/// nearest merely for sitting close to an early playhead. An
/// empty slice, or one with no valid entries, yields `None`.
pub fn nearest_cut_index_at_time(cut_times: &[f64], time_sec: f64) -> Option<usize> {
    if !time_sec.is_finite() || time_sec < 0.0 {
        return None;
    }
    let mut best: Option<(usize, f64)> = None;
    for (index, &cut_time_sec) in cut_times.iter().enumerate() {
        if !cut_time_sec.is_finite() || cut_time_sec < 0.0 {
            continue;
        }
        let distance_sec = (time_sec - cut_time_sec).abs();
        match best {
            // Strict `<`: equidistant entries keep the earlier index.
            Some((_, best_distance_sec)) if distance_sec >= best_distance_sec => {}
            _ => best = Some((index, distance_sec)),
        }
    }
    best.map(|(index, _)| index)
}

/// Index into `cut_times` of the last cut at or before `time_sec`
/// (T2066): among the valid entries with `cut_times[i] <= time_sec`
/// (inclusive — a cut exactly at `time_sec` counts), the one with
/// the greatest cut time; `None` when no valid entry qualifies.
/// Ties (duplicate greatest cut times, which compare equal —
/// `0.0`/`-0.0` included) keep the LAST index: unlike
/// [`nearest_cut_index_at_time`] (ties keep the earlier index),
/// the scan replaces the incumbent on `>=`, so the final duplicate
/// wins. Pure read.
///
/// Robust to unsorted input: this is a scan-all maximum over
/// qualifying entries, NOT a binary search or a "last position in
/// slice order" walk — slice order only breaks ties, never
/// rank. E.g. `[20.0, 5.0, 10.0]` at `15.0` yields index `2`
/// (10.0 is the greatest cut `<= 15.0`), and `[10.0, 20.0, 5.0]`
/// at `9.0` yields index `2`.
///
/// `cut_times` is a parallel slice indexed by cut index, as in
/// [`transitions_at_time`] / [`nearest_cut_index_at_time`]; see
/// there for how the returned index keys into the stored
/// `BTreeMap<usize, CutTransition>` and for the shared
/// sanitising: a non-finite or negative `time_sec` yields `None`
/// (`-0.0` is a valid zero), and per entry a non-finite or
/// negative `cut_times[i]` is skipped. An empty slice, or one
/// with no valid qualifying entries, yields `None`.
pub fn cut_index_at_or_before(cut_times: &[f64], time_sec: f64) -> Option<usize> {
    if !time_sec.is_finite() || time_sec < 0.0 {
        return None;
    }
    let mut best: Option<(usize, f64)> = None;
    for (index, &cut_time_sec) in cut_times.iter().enumerate() {
        if !cut_time_sec.is_finite() || cut_time_sec < 0.0 || cut_time_sec > time_sec {
            continue;
        }
        match best {
            // `>=`: duplicate greatest cut times keep the LAST index.
            Some((_, best_cut_time_sec)) if cut_time_sec < best_cut_time_sec => {}
            _ => best = Some((index, cut_time_sec)),
        }
    }
    best.map(|(index, _)| index)
}

// ---------------------------------------------------------------------------
// Transition pixel rects (T2061)
// ---------------------------------------------------------------------------

/// Viewport-relative pixel rects for the stored cuts' aligned
/// transitions (T2061, alignment T2413): for cut `i`, the
/// transition window placed per [`CutTransition::alignment`] on
/// `cut_times[i]` becomes `(i, x_left, width)` in pixels, where
/// (all arithmetic in `f64`, cast to `f32` only for the result)
///
/// - `centre_px = cut_times[i] * px_per_sec - scroll_x_px` (the
///   cut's own pixel position),
/// - `width_px = duration_i * px_per_sec`, with `duration_i` the
///   stored [`CutTransition::duration_sec`] for cut `i`,
/// - `x_left = centre_px - width_px / 2` for Center (the pre-T2413
///   form), `centre_px` for Start (window after the cut), and
///   `centre_px - width_px` for End (window before the cut).
///
/// Rects are returned in ascending cut-index order. Pure read:
/// neither input is mutated.
///
/// `cut_times` is a dense parallel slice indexed by cut index, as
/// in [`transitions_at_time`], and `cuts` is the actual storage
/// shape (`TransitionsState::cuts`, `BTreeMap<usize, CutTransition>`).
/// Only indices present in BOTH are considered: a `cut_times` entry
/// with no stored cut is skipped (no duration — the synthesised
/// default from [`TransitionsState::selected`] is deliberately NOT
/// substituted), and a stored cut at or past `cut_times.len()` is
/// ignored (no parallel time to place it at).
///
/// Inclusion: only rects intersecting `[0, viewport_width_px]` are
/// returned — a rect is included iff `x_left + width > 0.0` and
/// `x_left < viewport_width_px`, so a rect merely touching an edge
/// (`right == 0.0` or `left == viewport_width_px`) is excluded. The
/// returned values are UNCLAMPED: a partially visible rect keeps its
/// true `x_left` (possibly negative) and `width` (possibly extending
/// past the viewport's right edge); clipping to the viewport is the
/// caller's job.
///
/// Sanitising: `px_per_sec` must be finite and `> 0.0`, otherwise
/// the result is empty; `scroll_x_px` must be finite (any sign — the
/// formula applies verbatim) and `viewport_width_px` finite and
/// `> 0.0`, otherwise empty. Per cut, a non-finite `cut_times[i]`,
/// or a non-finite / `<= 0.0` stored duration, skips only that cut
/// (other cuts are unaffected). A cut whose computed centre, width
/// or edges are non-finite (overflow at extreme magnitudes), or
/// non-finite after the `f32` cast, is likewise skipped. Finite
/// positive durations are used as given with no re-clamp — stored
/// cuts normally already carry sanitised durations (see
/// [`transitions_at_time`]).
pub fn transition_pixel_rects(
    cut_times: &[f64],
    cuts: &BTreeMap<usize, CutTransition>,
    px_per_sec: f64,
    scroll_x_px: f64,
    viewport_width_px: f64,
) -> Vec<(usize, f32, f32)> {
    if !px_per_sec.is_finite()
        || px_per_sec <= 0.0
        || !scroll_x_px.is_finite()
        || !viewport_width_px.is_finite()
        || viewport_width_px <= 0.0
    {
        return Vec::new();
    }
    let mut rects = Vec::new();
    for (index, &cut_time_sec) in cut_times.iter().enumerate() {
        let Some(cut) = cuts.get(&index) else {
            continue;
        };
        if !cut_time_sec.is_finite() {
            continue;
        }
        let duration_sec = cut.duration_sec;
        if !duration_sec.is_finite() || duration_sec <= 0.0 {
            continue;
        }
        let centre_px = cut_time_sec * px_per_sec - scroll_x_px;
        let width_px = duration_sec * px_per_sec;
        if !centre_px.is_finite() || !width_px.is_finite() || width_px <= 0.0 {
            continue;
        }
        let x_left_px = match cut.alignment {
            TransitionAlignment::Start => centre_px,
            TransitionAlignment::End => centre_px - width_px,
            TransitionAlignment::Center => centre_px - width_px / 2.0,
        };
        let x_right_px = x_left_px + width_px;
        if !x_left_px.is_finite() || !x_right_px.is_finite() {
            continue;
        }
        // Intersects [0, viewport_width_px]? Edge-touching excluded.
        // Partial rects are kept unclamped (see above).
        if x_right_px <= 0.0 || x_left_px >= viewport_width_px {
            continue;
        }
        let (x_left, width) = (x_left_px as f32, width_px as f32);
        if !x_left.is_finite() || !width.is_finite() {
            continue;
        }
        rects.push((index, x_left, width));
    }
    rects
}

// ---------------------------------------------------------------------------
// Track transitions write-back / read-back (T986)
// ---------------------------------------------------------------------------

/// Replace `track.transitions` with pair transitions built from `cuts`:
/// `cuts[i]` becomes the transition between `track.clips[i]` and
/// `track.clips[i + 1]`.
///
/// `CutTransition` carries no clip ids (only kind + duration +
/// alignment + params), so — unlike
/// [`TransitionsState::to_models`], which takes clip ids separately — the
/// ids here are taken verbatim from `track.clips` in stored order (the
/// clips are not re-sorted by start time). Internally the cuts are loaded
/// into a throwaway [`TransitionsState`] and converted with the existing
/// `to_models` mapping, so written transitions inherit its exact shape:
/// id `"transition-{i}"`, `clipAId`/`clipBId` set, no `edge`, empty
/// `extra`, `params` cloned from the cut (T2517) with a Start/End
/// cut's `params.alignment` merged in (T2413), and the duration panel-sanitised
/// ([`clamp_duration_sec`] via `CutTransition::to_model`) on a copy — the
/// shared `cuts` slice is not mutated and no kind is changed.
///
/// Replace-all semantics: the previous `track.transitions` vec is
/// discarded outright, not merged or appended to, so stale transitions
/// (for cuts that no longer exist or are no longer supplied) are removed.
/// Only the `transitions` field is touched; `track.clips` is only read
/// (for ids) and every other field is left unchanged.
///
/// Data-loss caveat: because the old vec is discarded and
/// [`CutTransition`] cannot represent everything a stored
/// `model::Transition` can, applying permanently drops anything not
/// represented in `cuts` — pre-existing entries with an unknown
/// `transition_type` (no core wire string, see
/// [`CutTransition::from_model`]), explicit edge transitions, and the
/// `extra`/id of even known-kind entries (ids are regenerated as
/// `"transition-{i}"`; `params` ARE carried on the cuts since
/// T2517 and written back). There is deliberately no preserving-unknown
/// variant: callers that must keep unknown entries should merge them
/// into `track.transitions` themselves after calling this, or not use
/// this helper. The same caveat applies to a read-modify-write round
/// trip via [`transitions_from_track`] (which filters unknown kinds
/// out) followed by this function.
///
/// Bounds: cuts past the last clip pair (`cuts.len()` exceeding
/// `track.clips.len().saturating_sub(1)`, including tracks with fewer
/// than two clips) are skipped, exactly as in
/// [`TransitionsState::to_models`], so fewer than `cuts.len()`
/// transitions may be written — use [`sync_track_transitions`] to get
/// the written count. An empty `cuts` therefore clears
/// `track.transitions`. No edge transitions are synthesised for the
/// first/last clip: only pair transitions between consecutive clips are
/// written.
pub fn apply_transitions_to_track(track: &mut model::Track, cuts: &[CutTransition]) {
    let mut state = TransitionsState::new();
    for (index, cut) in cuts.iter().enumerate() {
        state.set_cut(index, cut.clone());
    }
    let models = {
        let clip_ids: Vec<&str> = track.clips.iter().map(|clip| clip.id.as_str()).collect();
        state.to_models(&clip_ids)
    };
    track.transitions = models;
}

/// Read a track's transitions back into panel cuts: every entry of
/// `track.transitions` with a known core kind, in stored order, via
/// [`CutTransition::from_model`]. Pure read — `track` is not mutated.
///
/// This is the read-side counterpart of [`apply_transitions_to_track`]:
/// for known kinds it round-trips kind + (sanitised) duration +
/// alignment + `params` (T2517; `alignment` lifted out of the map
/// onto the field, every other entry verbatim).
///
/// Filtering / lossy caveats (inherited from `from_model`): entries
/// whose `transition_type` is not a known core wire string are dropped
/// (filtered out, never coerced to a default kind), durations are
/// panel-sanitised ([`clamp_duration_sec`]), and clip ids, `edge`
/// and `extra` have no counterpart on [`CutTransition`] and
/// are dropped. Consequently a read-modify-write cycle
/// (`transitions_from_track` then [`sync_track_transitions`])
/// permanently loses unknown-kind transitions and edge/extra detail
/// even for known kinds — see [`apply_transitions_to_track`] for the
/// replace-all data-loss caveat. An empty `transitions` vec reads back
/// as an empty vec.
pub fn transitions_from_track(track: &model::Track) -> Vec<CutTransition> {
    track
        .transitions
        .iter()
        .filter_map(CutTransition::from_model)
        .collect()
}

/// Replace `track.transitions` from `cuts` (see
/// [`apply_transitions_to_track`] for the replace-all mapping and
/// data-loss caveat) and return the number of transitions written.
///
/// This is the one-way write direction only (`cuts` -> track): existing
/// transitions are replaced, not read or merged. The count is
/// `track.transitions.len()` after the replace: it equals
/// `min(cuts.len(), track.clips.len().saturating_sub(1))` — so it is
/// `0` for empty `cuts` (which clears the track) and whenever the
/// track has fewer than two clips, and it falls short of `cuts.len()`
/// when `cuts` has more entries than there are clip pairs to attach
/// them to. [`apply_transitions_to_track`] is the same operation
/// without the count, for callers that do not need to detect
/// truncation.
pub fn sync_track_transitions(track: &mut model::Track, cuts: &[CutTransition]) -> usize {
    apply_transitions_to_track(track, cuts);
    track.transitions.len()
}

// ---------------------------------------------------------------------------
// Indexed transition cuts (T1307)
// ---------------------------------------------------------------------------
//
// `model::Clip` has no transition-in kind/duration fields to set (nor
// does `model::Timeline` carry a transitions vec — it holds `tracks`),
// so indexed cuts are applied against the actual storage,
// `model::Track::transitions` (`Vec<model::Transition>`): cut index
// `i` is the pair transition between `track.clips[i]` and
// `track.clips[i + 1]`, exactly as in [`apply_transitions_to_track`].
// The timeline-level wrappers below delegate to the first track (see
// their docs); use [`apply_transition_cuts_to_track`] directly to
// address any other track.

/// Apply indexed transition cuts to `track`: for each
/// `(clip_index, kind, duration_sec, alignment)`, upsert the pair
/// transition at cut `clip_index` (between `track.clips[clip_index]`
/// and the following clip) in `track.transitions`, and return how
/// many cut entries were applied.
///
/// This adapts the per-clip-field apply to the real storage: neither
/// `model::Clip` nor `model::Timeline` carries transition fields/vec
/// (see the section note above), so `clip_index` is a *cut* index —
/// the clip-A position — into `track.clips`, and the kind/duration
/// are written onto the matching `model::Transition` (`kind.as_str()`
/// into `transition_type`, `duration` clamped per-kind via
/// [`clamp_duration_for`]: finite values land in the kind's own
/// `[min, max]`, non-finite values fall back to the kind's default).
/// `alignment` (T2423) is written via
/// [`model::Transition::set_alignment`] — the same `params.alignment`
/// write [`CutTransition::to_model`] does — so Start/End land in
/// `params` and Center removes the key (absent is the web-canonical
/// Center spelling, keeping empty `params` empty).
///
/// Out-of-bounds entries are skipped and not counted: `clip_index`
/// must have a following clip (the last clip, any larger index, and
/// `usize::MAX` have no cut after them), and pairs whose either clip
/// id is empty are skipped (mirroring [`transition_for_pair`]).
///
/// Upsert, not replace-all (contrast [`apply_transitions_to_track`]):
/// if a pair transition (no `edge`, `clipAId`/`clipBId` matching)
/// already exists, the first such entry is updated in place — its
/// `id`, other `params` entries and `extra` are preserved, and its
/// `params.alignment` is set from the quadruple (explicit panel
/// state, seeded truthfully — T2423) — otherwise a new entry
/// is pushed with the deterministic id `"transition-{clip_index}"`
/// (the same shape [`TransitionsState::to_models`] writes) and empty
/// `params`/`extra` (plus `params.alignment` for Start/End). Every
/// other entry — other cuts, unknown-kind entries, and explicit edge
/// (`"in"`/`"out"`) transitions, which a pair entry outranks in
/// [`transition_for_pair`] — is left untouched; only
/// `track.transitions` is mutated, `track.clips` is only read (for
/// ids, in stored order).
///
/// Duplicate entries for one cut are applied in slice order (last
/// wins) and each counts toward the returned total. An empty `cuts`
/// slice therefore changes nothing and returns `0` (unlike T986's
/// replace-all, which would clear the track).
pub fn apply_transition_cuts_to_track(
    track: &mut model::Track,
    cuts: &[(usize, TransitionKind, f64, TransitionAlignment)],
) -> usize {
    let mut applied = 0;
    for &(clip_index, kind, duration_sec, alignment) in cuts {
        let Some(next_index) = clip_index.checked_add(1) else {
            continue;
        };
        let (Some(clip_a), Some(clip_b)) = (
            track.clips.get(clip_index),
            track.clips.get(next_index),
        ) else {
            continue;
        };
        if clip_a.id.is_empty() || clip_b.id.is_empty() {
            continue;
        }
        let clip_a_id = clip_a.id.clone();
        let clip_b_id = clip_b.id.clone();
        let duration = clamp_duration_for(kind, duration_sec);
        match track.transitions.iter().position(|transition| {
            transition.edge.is_none()
                && transition.clip_a_id == clip_a_id
                && transition.clip_b_id.as_deref() == Some(clip_b_id.as_str())
        }) {
            Some(position) => {
                let existing = &mut track.transitions[position];
                existing.transition_type = kind.as_str().to_string();
                existing.duration = duration;
                // T2423: explicit alignment writes `params.alignment`
                // (Center removes the key); other params preserved.
                existing.set_alignment(alignment);
            }
            None => {
                let mut created = model::Transition {
                    id: format!("transition-{clip_index}"),
                    clip_a_id,
                    clip_b_id: Some(clip_b_id),
                    edge: None,
                    transition_type: kind.as_str().to_string(),
                    duration,
                    params: BTreeMap::new(),
                    extra: BTreeMap::new(),
                };
                created.set_alignment(alignment);
                track.transitions.push(created);
            }
        }
        applied += 1;
    }
    applied
}

/// Read a track's indexed transition cuts back: one
/// `(clip_index, kind, duration_sec, alignment)` per cut with a
/// known-kind pair transition, in ascending cut-index order. Pure
/// read — `track` is not mutated. `alignment` is read from
/// `params.alignment` via [`model::Transition::alignment`] (T2423;
/// absent/unknown -> Center, the web default — the same read
/// [`CutTransition::from_model`] does).
///
/// This is the inverse of [`apply_transition_cuts_to_track`]: for
/// each consecutive clip pair (in stored order) the first pair entry
/// (no `edge`, matching `clipAId`/`clipBId`) whose `transition_type`
/// parses via [`TransitionKind::from_wire_str`] wins.
///
/// Skipped, never coerced (mirroring [`CutTransition::from_model`]):
/// pair entries whose `transition_type` is not a known core wire
/// string (an unknown entry does not block a later known entry for
/// the same cut), explicit edge transitions (read those per-clip via
/// [`transition_for_clip`]), cuts touching an empty clip id, and
/// duplicate pair entries past the first known one. The returned
/// duration is normalised per-kind ([`clamp_duration_for`]: finite
/// values into the kind's `[min, max]`, non-finite to the kind's
/// default), so a cut written by [`apply_transition_cuts_to_track`]
/// round-trips exactly, while a stored out-of-range duration is
/// reported clamped.
pub fn transition_cuts_from_track(
    track: &model::Track,
) -> Vec<(usize, TransitionKind, f64, TransitionAlignment)> {
    let mut cuts = Vec::new();
    for (clip_index, pair) in track.clips.windows(2).enumerate() {
        if pair[0].id.is_empty() || pair[1].id.is_empty() {
            continue;
        }
        let cut = track
            .transitions
            .iter()
            .filter(|transition| {
                transition.edge.is_none()
                    && transition.clip_a_id == pair[0].id
                    && transition.clip_b_id.as_deref() == Some(pair[1].id.as_str())
            })
            .find_map(|transition| {
                let kind = TransitionKind::from_wire_str(&transition.transition_type)?;
                Some((
                    clip_index,
                    kind,
                    clamp_duration_for(kind, transition.duration),
                    transition.alignment(),
                ))
            });
        if let Some(cut) = cut {
            cuts.push(cut);
        }
    }
    cuts
}

/// [`apply_transition_cuts_to_track`] on the timeline's first track:
/// `model::Timeline` has no transitions vec of its own (transitions
/// live on each `model::Track`), and the requested signature carries
/// no track selector, so `cuts` address `timeline.tracks[0]` only —
/// later tracks are left untouched. Returns the applied count, or
/// `0` when the timeline has no tracks (or every entry is
/// out-of-bounds for the first track). Prefer
/// [`apply_transition_cuts_to_track`] when a specific track is meant.
pub fn apply_transition_cuts_to_timeline(
    timeline: &mut model::Timeline,
    cuts: &[(usize, TransitionKind, f64, TransitionAlignment)],
) -> usize {
    match timeline.tracks.first_mut() {
        Some(track) => apply_transition_cuts_to_track(track, cuts),
        None => 0,
    }
}

/// [`transition_cuts_from_track`] on the timeline's first track (see
/// [`apply_transition_cuts_to_timeline`] for why first-track): the
/// inverse of that wrapper. Returns an empty vec for a timeline with
/// no tracks. Pure read.
pub fn transition_cuts_from_timeline(
    timeline: &model::Timeline,
) -> Vec<(usize, TransitionKind, f64, TransitionAlignment)> {
    match timeline.tracks.first() {
        Some(track) => transition_cuts_from_track(track),
        None => Vec::new(),
    }
}

// ---------------------------------------------------------------------------
// Seeding panel state from indexed cuts (T1984)
// ---------------------------------------------------------------------------

/// Build a [`TransitionsState`] seeded with `cuts` (T1984): a
/// [`TransitionsState::default`] (no track name, empty kind-picker
/// query) with every `(cut_index, cut)` pair inserted.
///
/// Insertion goes through [`TransitionsState::set_cut`], so each cut is
/// sanitised on the way in (duration clamped into the global
/// `0.1..=2.0`s via [`clamp_duration_sec`], non-finite -> 1s) and, for
/// duplicate indices, the LAST entry wins. `selected_cut` is the first
/// key of the resulting map — the smallest cut index, `BTreeMap`
/// order, regardless of input order — or `0` when `cuts` is empty.
/// (Implemented as default + [`load_cuts_into_state`]: the default
/// selection `0` is preserved when present, which is exactly the
/// first key in that case, and otherwise falls back to the first key.)
///
/// This is the state-side counterpart of the T1307 bridge reads: feed
/// it [`transition_cuts_from_track`]'s output converted to
/// [`CutTransition`]s, or use [`seed_transitions_state_from_track_cuts`]
/// to seed straight from those
/// `(usize, TransitionKind, f64, TransitionAlignment)` quadruples.
pub fn seed_transitions_state(cuts: &[(usize, CutTransition)]) -> TransitionsState {
    let mut state = TransitionsState::default();
    load_cuts_into_state(&mut state, cuts);
    state
}

/// Replace `state`'s cuts map with `cuts` (T1984): every previously
/// stored cut is dropped (loading `&[]` clears the map), then each
/// `(cut_index, cut)` pair is inserted via
/// [`TransitionsState::set_cut`] — sanitised as there (global
/// `0.1..=2.0`s clamp, non-finite -> 1s), duplicates last-wins.
///
/// Selection: `selected_cut` is preserved when it is still present in
/// the new map; otherwise it falls back to the first key of the new
/// map (the smallest cut index, `BTreeMap` order), or to `0` when the
/// new map is empty. Every other field (`track_name`, `query`) is
/// left untouched. Pure data move: `cuts` is only read.
pub fn load_cuts_into_state(state: &mut TransitionsState, cuts: &[(usize, CutTransition)]) {
    state.cuts.clear();
    for (index, cut) in cuts {
        state.set_cut(*index, cut.clone());
    }
    if state.get(state.selected_cut).is_none() {
        state.selected_cut = state.cuts.keys().next().copied().unwrap_or(0);
    }
}

/// [`seed_transitions_state`] for the T1307 bridge's own cut shape
/// (T1984): seed straight from [`transition_cuts_from_track`] /
/// [`transition_cuts_from_timeline`] output,
/// `&[(cut_index, kind, duration_sec, alignment)]`, with no
/// caller-side conversion. Each quadruple becomes a
/// [`CutTransition`] whose duration is normalised per-kind via
/// [`clamp_duration_for`] (exactly the normalisation the bridge
/// reads already apply) and whose `alignment` is carried through
/// (T2423 — seeded from the model's `params.alignment`, never reset
/// to Center), so a track written by
/// [`apply_transition_cuts_to_track`] round-trips into the state
/// unchanged. Selection and duplicate handling match
/// [`seed_transitions_state`]: first (smallest) key, or `0` when empty.
pub fn seed_transitions_state_from_track_cuts(
    cuts: &[(usize, TransitionKind, f64, TransitionAlignment)],
) -> TransitionsState {
    let mut state = TransitionsState::default();
    load_track_cuts_into_state(&mut state, cuts);
    state
}

/// [`load_cuts_into_state`] for the T1307 bridge's own cut shape
/// (T1984): replace `state`'s cuts map from
/// `&[(cut_index, kind, duration_sec, alignment)]` — e.g. the output
/// of [`transition_cuts_from_track`] / [`transition_cuts_from_timeline`]
/// — converting each quadruple with a per-kind [`clamp_duration_for`]
/// normalisation and carrying `alignment` onto the seeded cut
/// (T2423; see [`seed_transitions_state_from_track_cuts`]).
/// Replace-all, selection-preservation (else first key, else `0`) and
/// last-wins duplicates are exactly as in [`load_cuts_into_state`].
pub fn load_track_cuts_into_state(
    state: &mut TransitionsState,
    cuts: &[(usize, TransitionKind, f64, TransitionAlignment)],
) {
    let converted: Vec<(usize, CutTransition)> = cuts
        .iter()
        .map(|&(index, kind, duration_sec, alignment)| {
            (
                index,
                CutTransition {
                    kind,
                    duration_sec: clamp_duration_for(kind, duration_sec),
                    alignment,
                    params: BTreeMap::new(),
                },
            )
        })
        .collect();
    load_cuts_into_state(state, &converted);
}

// ---------------------------------------------------------------------------
// Global transition presets (T1743)
// ---------------------------------------------------------------------------
//
// Range-data evidence (AUDIT-EFFECTS-36): per-kind duration ranges
// already exist natively in this file — `TRANSITION_KIND_INFOS`
// (T872) carries a `[min, max]` + default for all 46 kinds — while
// web core has NO per-kind duration table to port (only the
// `crossfade` 1s fallback in `transition-presets.ts`; the T872
// table docs note the same). So presets clamp against the
// existing native ranges via `clamp_transition_duration` rather
// than against any invented web table.

/// File name of the global transition-presets JSON inside the
/// per-user config directory (see [`transition_presets_path`]).
pub const TRANSITION_PRESETS_FILE_NAME: &str = "transition-presets.json";

/// One named global transition preset (T1743; params/alignment
/// carried since T2877, MIGRATION 3.6.4): a display `name`,
/// a transition `kind` as its core wire string (e.g. `"flash"`,
/// `"crossfade"` — the `String` form, adapted from the typed
/// [`TransitionKind`] so the struct round-trips plain JSON and
/// hand-written preset files need no Rust enum knowledge), a
/// `duration_sec`, the cut alignment the preset carries, and the
/// web `params` entries it carries. Sanitise with
/// [`sanitize_preset`] / [`TransitionPreset::sanitize`] before
/// use: durations clamp into the kind's own range (see
/// [`clamp_transition_duration`]).
///
/// JSON spelling (camelCase): `{"name": "...", "kind": "flash",
/// "durationSec": 0.3}` for a preset carrying neither alignment
/// nor params (the pre-T2877 shape, byte-identical on save — both
/// new fields are skipped when absent/empty). The aliases
/// `"type"` (for `kind`) and `"duration"` (for `duration_sec`)
/// are also accepted on load, and missing fields default
/// (`""` / `0.0` / absent) then sanitise. A web-shaped preset
/// file entry — `{"name": "...", "type": "wipe", "duration": 0.8,
/// "params": {"direction": "right", "alignment": "end"}}` —
/// loads with `direction` in [`Self::params`] and `alignment`
/// lifted onto [`Self::alignment`] by sanitise (the web stores
/// it inside `params`; see [`Self::sanitize`]).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransitionPreset {
    /// Display name; trimmed on sanitise, blank -> the kind's label.
    #[serde(default)]
    pub name: String,
    /// Core wire string of the kind (see [`TransitionKind::as_str`]);
    /// trimmed on sanitise, unknown -> `"crossfade"` (the web
    /// fallback default kind).
    #[serde(default, alias = "type")]
    pub kind: String,
    /// Duration in seconds; clamped into the kind's range on
    /// sanitise (non-finite -> the kind's default).
    #[serde(default, alias = "duration")]
    pub duration_sec: f64,
    /// The alignment this preset carries (T2877): web
    /// `CommonTransitionParams.alignment`, i.e. the
    /// `params.alignment` entry of a web preset, lifted onto this
    /// field exactly as [`CutTransition::from_model`] lifts it.
    /// `None` means the preset carries NO alignment (every
    /// pre-T2877 preset, and anything built with
    /// [`Self::new`]): applying it leaves the selected cut's
    /// alignment untouched, serialising it writes no key, and
    /// [`Self::to_cut_transition`] reads it as
    /// [`TransitionAlignment::Center`] — the pre-T2877 behaviour
    /// in every case. `Some(Center)` (what
    /// [`Self::from_cut`] captures from a centred cut) is a real
    /// carried value: applying it resets the cut to Center, whose
    /// model spelling then omits `params.alignment` entirely (the
    /// web-canonical absent key, via
    /// `model::Transition::set_alignment` in
    /// [`CutTransition::to_model`]). Skipped on serialise when
    /// `None`, so old preset files stay byte-identical.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alignment: Option<TransitionAlignment>,
    /// Web `Transition.params` entries other than `alignment`
    /// (T2877; web `TransitionPreset.params`): direction /
    /// orientation / axis / corner plus any other web params,
    /// preserved verbatim (any JSON value). Empty means the
    /// preset carries no params (every pre-T2877 preset, and
    /// anything built with [`Self::new`]): applying it leaves the
    /// selected cut's params untouched, and it is skipped on
    /// serialise when empty. The map never carries an
    /// `"alignment"` key after sanitising — that entry lifts onto
    /// [`Self::alignment`] (see [`Self::sanitize`]), mirroring
    /// [`CutTransition::params`]. A non-empty map REPLACES the
    /// applied cut's params wholesale on apply (web
    /// `buildTransitionAtCut` clones the preset's params onto the
    /// new transition; there is no merge with the cut's old
    /// params), then segmented entries the preset kind does not
    /// take are pruned (see [`apply_preset_to_state`]).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, Value>,
}

impl TransitionPreset {
    /// A sanitised preset for `kind` at `duration_sec` under `name`
    /// (trimmed; blank falls back to the kind's label; the duration
    /// is clamped into the kind's own range). Carries NO alignment
    /// and NO params (`alignment: None`, empty `params` — the
    /// pre-T2877 shape): applying it changes only the selected
    /// cut's kind + duration. Set the public `alignment` / `params`
    /// fields (then sanitise) or use [`Self::from_cut`] to carry
    /// them.
    pub fn new(name: impl Into<String>, kind: TransitionKind, duration_sec: f64) -> Self {
        let mut preset = Self {
            name: name.into(),
            kind: kind.as_str().to_string(),
            duration_sec,
            alignment: None,
            params: BTreeMap::new(),
        };
        preset.sanitize();
        preset
    }

    /// A sanitised preset capturing `cut` exactly (T2877): kind,
    /// per-kind-clamped duration, [`Self::alignment`] =
    /// `Some(cut.alignment)` (Center included — a captured centred
    /// cut carries an explicit Center, distinct from a legacy
    /// preset's absent alignment) and [`Self::params`] = the cut's
    /// params verbatim (minus any stray `"alignment"` key, which
    /// cannot occur via the `CutTransition` setters but is dropped
    /// defensively — the field is its only home). Before T2877
    /// this captured only kind + duration, silently dropping the
    /// cut's alignment and every web param (e.g. a wipe's
    /// `direction`): web `saveTransitionPreset` saves
    /// type + duration + params from the source transition, and
    /// the native save path (`from_cut` is its builder) now does
    /// the same, so [`Self::to_cut_transition`] of the result
    /// reproduces the source cut (duration per-kind clamped).
    pub fn from_cut(name: impl Into<String>, cut: &CutTransition) -> Self {
        let mut preset = Self {
            name: name.into(),
            kind: cut.kind.as_str().to_string(),
            duration_sec: cut.duration_sec,
            alignment: Some(cut.alignment),
            params: cut
                .params
                .iter()
                .filter(|(key, _)| key.as_str() != "alignment")
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect(),
        };
        preset.sanitize();
        preset
    }

    /// The parsed kind, if `kind` (trimmed) is a known core wire
    /// string. Pure read.
    pub fn parsed_kind(&self) -> Option<TransitionKind> {
        TransitionKind::from_wire_str(self.kind.trim())
    }

    /// The parsed kind, or the default (`Crossfade`, the web
    /// fallback kind) when `kind` is unknown/blank. Pure read.
    pub fn kind_or_default(&self) -> TransitionKind {
        self.parsed_kind().unwrap_or_default()
    }

    /// Sanitise in place: trim `name` (blank -> the kind's display
    /// label), canonicalise `kind` to a known core wire string
    /// (trimmed; unknown/blank -> `"crossfade"`), clamp
    /// `duration_sec` into that kind's own range via
    /// [`clamp_transition_duration`] (non-finite -> its default),
    /// and lift a `params.alignment` entry onto
    /// [`Self::alignment`] (T2877): web presets store alignment
    /// inside `params` (there is no web top-level field), so a
    /// parseable string value there is the web-canonical spelling
    /// and wins over a top-level [`Self::alignment`] if a
    /// hand-written file carries both; the key is then removed
    /// from `params` either way (the field is its only home,
    /// mirroring [`CutTransition`]), and an unparseable/non-string
    /// value is dropped with the key, leaving any top-level
    /// alignment in place (absent = the preset carries none).
    /// After sanitising, the preset always applies cleanly.
    pub fn sanitize(&mut self) {
        if let Some(value) = self.params.remove("alignment") {
            if let Some(alignment) = value
                .as_str()
                .and_then(TransitionAlignment::from_wire_str)
            {
                self.alignment = Some(alignment);
            }
        }
        let kind = self.kind_or_default();
        self.kind = kind.as_str().to_string();
        self.duration_sec = clamp_transition_duration(kind, self.duration_sec);
        let trimmed = self.name.trim();
        self.name = if trimmed.is_empty() {
            kind.label().to_string()
        } else {
            trimmed.to_string()
        };
    }

    /// A sanitised copy (see [`Self::sanitize`]).
    pub fn sanitized(mut self) -> Self {
        self.sanitize();
        self
    }

    /// The cut transition this preset applies: its (sanitised)
    /// kind + per-kind-clamped duration, its carried alignment
    /// and params (T2877). Pure. A preset carrying NO alignment
    /// (`alignment: None` — every pre-T2877 preset) reads
    /// [`TransitionAlignment::Center`] here and empty params when
    /// it carries none, exactly the pre-T2877 output; note
    /// [`apply_preset_to_state`] is gentler than this constructor
    /// for absent fields (it leaves the selected cut's own
    /// alignment/params untouched instead of resetting them —
    /// see there).
    pub fn to_cut_transition(&self) -> CutTransition {
        let clean = self.clone().sanitized();
        CutTransition {
            kind: clean.kind_or_default(),
            duration_sec: clean.duration_sec,
            alignment: clean.alignment.unwrap_or_default(),
            params: clean.params,
        }
    }
}

/// Sanitise one preset in place (see [`TransitionPreset::sanitize`]).
pub fn sanitize_preset(preset: &mut TransitionPreset) {
    preset.sanitize();
}

/// Sanitise every preset in `presets` in place, preserving order
/// (see [`TransitionPreset::sanitize`]).
pub fn sanitize_presets(presets: &mut [TransitionPreset]) {
    for preset in presets {
        preset.sanitize();
    }
}

/// Apply `preset` to the SELECTED cut of `state` (T1743; carried
/// alignment/params since T2877): sets the selected cut's kind to
/// the preset's kind and its duration to the preset duration
/// clamped into that kind's own range via
/// [`clamp_transition_duration`], inserting the selected cut when
/// absent (via [`TransitionsState::selected_mut`]). The preset is
/// sanitised on a copy first, so an unknown kind lands on the
/// `crossfade` fallback and an out-of-range/non-finite duration
/// lands in range; `preset` itself is not mutated and no other
/// cut is touched.
///
/// Carried fields are conditional writes (T2877): when the preset
/// carries an alignment (`alignment: Some(_)` after sanitising —
/// including an explicit Center captured by
/// [`TransitionPreset::from_cut`]) the cut's alignment is set to
/// it; a non-empty carried `params` map REPLACES the cut's params
/// wholesale (web `buildTransitionAtCut` clones the preset's
/// params onto the new transition — no merge with the old cut's
/// params), after which segmented entries the new kind does not
/// support are pruned via
/// [`CutTransition::retain_supported_params`] (the
/// `set_selected_kind` precedent; non-segmented web params are
/// preserved verbatim). A preset carrying NEITHER (every
/// pre-T2877 preset: absent alignment, empty params) leaves the
/// cut's alignment and params exactly as they were — the
/// pre-T2877 behaviour, byte-identical — so applying a legacy
/// preset can never silently re-centre a Start/End cut or strand
/// /clear its directional params. (Consequence: a preset captured
/// from a params-less cut carries empty params and therefore does
/// not clear a target cut's existing params; its alignment still
/// carries, `Some(..)` being distinguishable from absent.)
pub fn apply_preset_to_state(state: &mut TransitionsState, preset: &TransitionPreset) {
    let clean = preset.clone().sanitized();
    let cut_transition = clean.to_cut_transition();
    let cut = state.selected_mut();
    cut.kind = cut_transition.kind;
    cut.duration_sec =
        clamp_transition_duration(cut_transition.kind, cut_transition.duration_sec);
    if let Some(alignment) = clean.alignment {
        cut.alignment = alignment;
    }
    if !clean.params.is_empty() {
        cut.params = clean.params.clone();
        cut.retain_supported_params();
    }
}

/// Default location of the global transition-presets file:
/// `crate::settings::config_dir()/transition-presets.json` — the
/// per-user config dir (`$OPENREEL_CONFIG_DIR`, else
/// `%APPDATA%/OpenEditor`, else `$XDG_CONFIG_HOME/OpenEditor`,
/// else `$HOME/.config/OpenEditor`), so presets are global to the
/// user, not stored per project.
pub fn transition_presets_path() -> PathBuf {
    crate::settings::config_dir().join(TRANSITION_PRESETS_FILE_NAME)
}

/// Alias for [`transition_presets_path`].
pub fn presets_path() -> PathBuf {
    transition_presets_path()
}

/// Atomically write `text` to `path`: create the parent dir if
/// needed, write + sync a uniquely named temp sibling in the same
/// directory, then rename it over `path` (on Windows, where
/// `rename` will not replace an existing file, remove the target
/// and rename once more). A failed save removes the temp file and
/// leaves any previous file at `path` in place (the settings
/// `save_to_path` shape, with a per-process counter making temp
/// names unique within a run).
fn write_transition_presets_json_atomically(path: &Path, text: &str) -> Result<(), String> {
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};

    static WRITE_COUNTER: AtomicU64 = AtomicU64::new(0);

    let parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    };
    std::fs::create_dir_all(&parent)
        .map_err(|err| format!("failed to create preset dir {}: {err}", parent.display()))?;

    let counter = WRITE_COUNTER.fetch_add(1, Ordering::SeqCst);
    let mut temp_os = path.as_os_str().to_owned();
    temp_os.push(format!(".tmp-{}-{counter}", std::process::id()));
    let temp_path = PathBuf::from(temp_os);

    let write_result = (|| -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()
    })();
    if let Err(err) = write_result {
        let _ = std::fs::remove_file(&temp_path);
        return Err(format!(
            "failed to write transition presets to {}: {err}",
            path.display()
        ));
    }

    match std::fs::rename(&temp_path, path) {
        Ok(()) => Ok(()),
        Err(first_error) => {
            // Windows `rename` refuses to replace an existing file.
            let _ = std::fs::remove_file(path);
            match std::fs::rename(&temp_path, path) {
                Ok(()) => Ok(()),
                Err(_) => {
                    let _ = std::fs::remove_file(&temp_path);
                    Err(format!(
                        "failed to save transition presets to {}: {first_error}",
                        path.display()
                    ))
                }
            }
        }
    }
}

/// Save `presets` to `path` as a pretty JSON array, atomically
/// (temp sibling + rename, see the private writer above; parent
/// dirs are created). Sanitised copies are written — names
/// trimmed, kinds canonicalised (unknown -> `crossfade`),
/// durations per-kind clamped — so the file always loads back
/// cleanly, and a preset with a non-finite duration is written
/// with its kind's default rather than JSON `null`. Carried
/// alignment/params (T2877) are written with the preset — a
/// `params.alignment` entry in a hand-built map is lifted onto
/// the top-level `alignment` key by the sanitise — and presets
/// carrying neither write exactly their pre-T2877 JSON.
/// `Err(String)` on serialisation/IO failure; a failed save
/// leaves any previous file at `path` intact.
pub fn save_presets(path: impl AsRef<Path>, presets: &[TransitionPreset]) -> Result<(), String> {
    let path = path.as_ref();
    let mut clean: Vec<TransitionPreset> = presets.to_vec();
    sanitize_presets(&mut clean);
    let mut json =
        serde_json::to_string_pretty(&clean).map_err(|err| err.to_string())?;
    json.push('\n');
    write_transition_presets_json_atomically(path, &json)
}

/// Long-name alias for [`save_presets`].
pub fn save_transition_presets(
    path: impl AsRef<Path>,
    presets: &[TransitionPreset],
) -> Result<(), String> {
    save_presets(path, presets)
}

/// Load the global transition presets from `path` (exactly what
/// [`save_presets`] writes: a JSON array of [`TransitionPreset`] objects,
/// missing fields defaulted). A MISSING file is `Ok(vec![])` — no
/// presets yet is a normal first-run state — and so is an
/// empty/whitespace-only file. Loaded presets are sanitised
/// (per-kind clamped durations, canonical kinds, trimmed names;
/// see [`TransitionPreset::sanitize`]) in file order. Invalid JSON
/// (or a non-array top level) and other IO errors are
/// `Err(String)`s naming `path`; the corrupt file is left in place
/// for the caller to inspect or overwrite.
pub fn load_presets(path: impl AsRef<Path>) -> Result<Vec<TransitionPreset>, String> {
    let path = path.as_ref();
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => {
            return Err(format!(
                "failed to read transition presets from {}: {err}",
                path.display()
            ))
        }
    };
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    let mut presets: Vec<TransitionPreset> = serde_json::from_str(&text).map_err(|err| {
        format!(
            "invalid transition presets in {}: {err}",
            path.display()
        )
    })?;
    sanitize_presets(&mut presets);
    Ok(presets)
}

/// Long-name alias for [`load_presets`].
pub fn load_transition_presets(path: impl AsRef<Path>) -> Result<Vec<TransitionPreset>, String> {
    load_presets(path)
}

/// The panel-top track label for `state` (T1371, T1248 interim
/// honesty): `"Track: {name}"` when
/// [`TransitionsState::track_name`] is a non-blank `Some(name)` (the
/// name is trimmed), or `""` when it is `None` (the default) or blank
/// — so [`render_transitions_panel`] can render a label only when
/// there is a track identity to show, and a default state renders
/// nothing extra. Pure: reads `state`, mutates nothing.
///
/// The integrator sets `track_name` per selected track before
/// rendering (this helper does not look the track up — the state
/// carries no track identity of its own, so there is nothing to look
/// up from):
///
/// ```ignore
/// self.transitions_state.track_name =
///     track.map(crate::timeline::default_track_name);
/// // or, when the track has a real name: Some(track.name.clone())
/// ```
pub fn track_label(state: &TransitionsState) -> String {
    match state.track_name.as_deref().map(str::trim) {
        Some(name) if !name.is_empty() => format!("Track: {name}"),
        _ => String::new(),
    }
}

/// Window/panel title for the transition at `state.selected_cut`
/// (T2161): `"Transition: {kind} ({duration:.1}s)"` (e.g.
/// `"Transition: Dip to Black (1.5s)"`) when a transition is stored
/// at the selected cut, or exactly `"No transition selected"` — the
/// weak label [`render_transition_section`] shows in that case
/// (T1835) — when none is stored (empty state, or a dangling
/// selection pointing at an unstored cut). Pure read: goes through
/// [`TransitionsState::get`], so it never inserts the synthesised
/// default [`TransitionsState::selected`] would return, and mutates
/// nothing.
pub fn selected_transition_title(state: &TransitionsState) -> String {
    if let Some(cut) = state.get(state.selected_cut) {
        format!("Transition: {} ({:.1}s)", cut.kind.label(), cut.duration_sec)
    } else {
        "No transition selected".to_string()
    }
}

/// Display label for one [`TransitionAlignment`] in the
/// Start/Center/End radios (`"Start"` / `"Center"` / `"End"`),
/// iterated in web radio order ([`TransitionAlignment::ALL`]).
/// Shared by [`render_transitions_panel`] and
/// [`render_transition_section`] so the two surfaces cannot
/// drift. (`model` has no label fn for alignment — only the
/// lowercase wire strings.)
fn alignment_label(alignment: TransitionAlignment) -> &'static str {
    match alignment {
        TransitionAlignment::Start => "Start",
        TransitionAlignment::Center => "Center",
        TransitionAlignment::End => "End",
    }
}

/// Segmented-row heading for a wire param key (T2517):
/// `"direction"` -> `"Direction"`, etc.
fn param_key_label(key: &str) -> &str {
    match key {
        "direction" => "Direction",
        "orientation" => "Orientation",
        "axis" => "Axis",
        "corner" => "Corner",
        other => other,
    }
}

/// Display label for one segmented wire value (T2517): corner
/// values gain their space (`"topLeft"` -> `"Top Left"`, the web
/// `CORNERS` labels); the rest are capitalised wire strings.
fn param_value_label(key: &str, value: &str) -> String {
    if key == "corner" {
        return match value {
            "topLeft" => "Top Left".to_string(),
            "topRight" => "Top Right".to_string(),
            "bottomLeft" => "Bottom Left".to_string(),
            "bottomRight" => "Bottom Right".to_string(),
            other => other.to_string(),
        };
    }
    match value {
        "left" => "Left".to_string(),
        "right" => "Right".to_string(),
        "up" => "Up".to_string(),
        "down" => "Down".to_string(),
        "horizontal" => "Horizontal".to_string(),
        "vertical" => "Vertical".to_string(),
        other => other.to_string(),
    }
}

/// The segmented value a param row should show selected for `cut`
/// (T2517): the stored string when it is a valid wire value for the
/// cut's kind, else the web default ([`param_default_for`]) —
/// mirroring the web inspector's `(params.x as string) || default`
/// fallbacks. `None` when the kind does not take `key`. Pure.
fn effective_param_value(cut: &CutTransition, key: &str) -> Option<String> {
    let values = param_support(cut.kind).values_for(key)?;
    if let Some(stored) = cut.param_str(key) {
        if values.contains(&stored) {
            return Some(stored.to_string());
        }
    }
    param_default_for(cut.kind, key).map(str::to_string)
}

/// Render the segmented Direction / Orientation / Axis / Corner
/// rows for the selected cut (T2517), one row per key in
/// [`TRANSITION_PARAM_KEYS`] order that [`param_support`] says the
/// selected kind takes — kinds with no segmented params render
/// nothing at all. Each pick is collected inside its row and
/// applied afterwards via [`TransitionsState::set_selected_param`]
/// (which re-validates and merges into `params`), so a no-click
/// frame inserts nothing. Shared by the Transitions window panel
/// and the inspector section so the two surfaces cannot drift.
/// The `selected` snapshot is taken once per call; rows edit
/// independent keys, so a same-frame pick in an earlier row does
/// not stale-date a later row's effective value.
fn render_transition_param_controls(ui: &mut Ui, state: &mut TransitionsState) {
    let selected = state.selected();
    let support = param_support(selected.kind);
    if !support.has_any() {
        return;
    }
    for key in TRANSITION_PARAM_KEYS {
        let Some(values) = support.values_for(key) else {
            continue;
        };
        let effective = effective_param_value(&selected, key);
        let mut clicked: Option<&'static str> = None;
        ui.horizontal(|ui| {
            ui.label(format!("{}:", param_key_label(key)));
            for &value in values {
                let is_selected = effective.as_deref() == Some(value);
                if ui
                    .selectable_label(is_selected, param_value_label(key, value))
                    .clicked()
                {
                    clicked = Some(value);
                }
            }
        });
        if let Some(value) = clicked {
            state.set_selected_param(key, value);
        }
    }
}

/// Decorative two-tone preview colours for a kind card (T2517),
/// grouped by transition family (dissolves, wipes, reveals/iris,
/// movement, distort/glitch). Pure data — the painter below is
/// deliberately a simple diagonal split, NOT a live preview of the
/// transition (web cards play the real engine over footage; these
/// swatches only hint at the family).
fn transition_preview_colors(kind: TransitionKind) -> ([u8; 3], [u8; 3]) {
    match kind {
        // Dissolves / dips / flashes.
        TransitionKind::Crossfade
        | TransitionKind::FilmDissolve
        | TransitionKind::AdditiveDissolve => ([64, 96, 160], [128, 80, 180]),
        TransitionKind::DipToBlack => ([40, 40, 48], [0, 0, 0]),
        TransitionKind::DipToWhite => ([190, 190, 200], [255, 255, 255]),
        TransitionKind::Flash => ([255, 220, 120], [255, 255, 255]),
        TransitionKind::FilmBurn => ([160, 60, 20], [255, 160, 60]),
        // Wipe family.
        TransitionKind::Wipe
        | TransitionKind::RadialWipe
        | TransitionKind::BandWipe
        | TransitionKind::BarnDoor
        | TransitionKind::ClockWipe
        | TransitionKind::GradientWipe
        | TransitionKind::CheckerWipe
        | TransitionKind::WedgeWipe
        | TransitionKind::RandomWipe => ([20, 140, 150], [240, 140, 50]),
        // Reveals / iris / page geometry.
        TransitionKind::CircleReveal
        | TransitionKind::DiamondReveal
        | TransitionKind::IrisRound
        | TransitionKind::IrisBox
        | TransitionKind::IrisCross
        | TransitionKind::IrisDiamond
        | TransitionKind::SplitReveal
        | TransitionKind::Inset
        | TransitionKind::PagePeel
        | TransitionKind::PageTurn => ([90, 60, 170], [60, 180, 200]),
        // Movement / rotation family.
        TransitionKind::Slide
        | TransitionKind::Push
        | TransitionKind::WhipPan
        | TransitionKind::Zoom
        | TransitionKind::Spin
        | TransitionKind::Flip
        | TransitionKind::FlipOver
        | TransitionKind::CubeSpin
        | TransitionKind::CrossZoom
        | TransitionKind::Split => ([170, 70, 60], [240, 190, 70]),
        // Distort / glitch family.
        TransitionKind::Pixelate
        | TransitionKind::Glitch
        | TransitionKind::Blinds
        | TransitionKind::Mosaic
        | TransitionKind::Ripple
        | TransitionKind::ColorSplit
        | TransitionKind::Checkerboard
        | TransitionKind::RandomBlocks
        | TransitionKind::MorphCut
        | TransitionKind::Blur => ([50, 160, 90], [170, 60, 140]),
    }
}

/// Paint a transition card's mini preview swatch (T2517): a
/// two-tone diagonal split of `rect` in the kind family's
/// [`transition_preview_colors`] — from-colour filled, to-colour
/// bottom-right triangle. Decorative only (see that fn).
/// Degenerate rects paint nothing.
fn paint_transition_preview(painter: &egui::Painter, rect: egui::Rect, kind: TransitionKind) {
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }
    let (from, to) = transition_preview_colors(kind);
    painter.rect_filled(
        rect,
        egui::Rounding::same(3.0),
        egui::Color32::from_rgb(from[0], from[1], from[2]),
    );
    let triangle = vec![rect.left_bottom(), rect.right_bottom(), rect.right_top()];
    painter.add(egui::Shape::convex_polygon(
        triangle,
        egui::Color32::from_rgb(to[0], to[1], to[2]),
        egui::Stroke::NONE,
    ));
}

/// Render the transitions panel into `ui`: a `"Track: {name}"` label
/// at the top when [`track_label`] is non-empty (T1371 — set
/// [`TransitionsState::track_name`] per selected track; `None`/blank
/// renders no label), then the cut selector (prev/next buttons plus
/// an index slider), a kind-search box (T1074, bound to
/// [`TransitionsState::query`]) filtering a 3-column grid of kind
/// CARDS (T2517: painted swatch + display name + web description,
/// click selects via [`TransitionsState::set_selected_kind`]), a
/// duration slider + drag value bounded by the SELECTED kind's own
/// `[min, max]` range (T1743, via [`clamp_transition_duration`]),
/// segmented Direction/Orientation/Axis/Corner param rows for
/// kinds that take them (T2517, [`render_transition_param_controls`]),
/// a Start/Center/End alignment radio for the selected cut (T2421,
/// via [`TransitionsState::set_selected_alignment`]; pair cuts
/// only — see the radio at `cut_count > 0` below), and an "Apply
/// to all cuts" button copying the selected cut's kind+duration
/// everywhere.
///
/// `cut_count` is the number of cuts on the edited track
/// (`clips.len().saturating_sub(1)`); the state is synced to it first
/// (missing cuts get the default transition). With no cuts, only a note
/// is shown. Mutates `state` in place; no project wiring.
pub fn render_transitions_panel(ui: &mut Ui, state: &mut TransitionsState, cut_count: usize) {
    ui.heading("Transitions");
    let label = track_label(state);
    if !label.is_empty() {
        ui.label(label);
    }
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

    // Kind-picker search (T1074), following the templates-gallery search
    // pattern (T781): a labelled single-line TextEdit with a hint and an
    // inline Clear button. The query is snapshotted (cloned) after the
    // edit widget runs, so the grid below filters by this frame's text —
    // edits and Clear apply immediately — without holding the
    // `state.query` borrow across the grid.
    ui.horizontal(|ui| {
        ui.label("Search:");
        ui.add(
            TextEdit::singleline(&mut state.query)
                .hint_text("Search transitions…")
                .desired_width(240.0),
        );
        if !state.query.is_empty() && ui.button("Clear").clicked() {
            state.query.clear();
        }
    });
    ui.add_space(6.0);
    let filtered_kinds = {
        let query_string = state.query.clone();
        filter_transition_kinds(&query_string)
    };

    // Kind cards grid (3 columns, T2517 — replacing the T1074-era
    // name-only buttons): one card per filtered kind with a painted
    // preview swatch, the display name and the web description
    // (`TransitionKindInfo::description`); the selected card's name
    // is highlighted and its swatch outlined. Clicking the swatch
    // or the name collects the kind and applies it after the grid
    // closes via `set_selected_kind` (which re-clamps the duration
    // into the new kind's range, preserving in-range duration,
    // alignment and still-supported params — T2498/T2517), so no
    // borrow is held across the closure. A blank query filters
    // nothing away, so the grid is the full 46-kind picker exactly
    // as before T1074.
    let current_kind = state.selected().kind;
    let mut clicked_kind: Option<TransitionKind> = None;
    if filtered_kinds.is_empty() {
        ui.label("No transitions match your search.");
    } else {
        let card_width = ((ui.available_width() - 12.0) / 3.0).clamp(88.0, 200.0);
        Grid::new("transition_kinds")
            .num_columns(3)
            .spacing([6.0, 6.0])
            .show(ui, |ui| {
                for (index, info) in filtered_kinds.iter().enumerate() {
                    let kind = info.kind;
                    let selected = kind == current_kind;
                    ui.set_width(card_width);
                    ui.vertical(|ui| {
                        let (rect, response) = ui.allocate_exact_size(
                            egui::vec2(card_width, 30.0),
                            egui::Sense::click(),
                        );
                        paint_transition_preview(ui.painter(), rect, kind);
                        if selected {
                            ui.painter().rect_stroke(
                                rect,
                                egui::Rounding::same(3.0),
                                egui::Stroke::new(2.0, ui.visuals().selection.bg_fill),
                            );
                        }
                        if response
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .clicked()
                        {
                            clicked_kind = Some(kind);
                        }
                        if ui
                            .selectable_label(selected, info.display_name)
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .clicked()
                        {
                            clicked_kind = Some(kind);
                        }
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(info.description).weak().small(),
                            )
                            .wrap(),
                        );
                    });
                    if (index + 1) % 3 == 0 {
                        ui.end_row();
                    }
                }
            });
    }
    if let Some(kind) = clicked_kind {
        state.set_selected_kind(kind);
    }

    // Duration controls (T1743): the existing slider site, now
    // bounded by the SELECTED kind's own `[min, max]` range
    // instead of the global range, plus a DragValue on the same
    // field/range for precise entry; the result is clamped via
    // `clamp_transition_duration` so a stored out-of-range value
    // (e.g. left over from a kind switch) is pulled in this frame.
    {
        let cut = state.selected_mut();
        let info = kind_info(cut.kind);
        ui.horizontal(|ui| {
            ui.add(
                Slider::new(
                    &mut cut.duration_sec,
                    info.min_duration_sec..=info.max_duration_sec,
                )
                    .text("Duration")
                    .clamping(egui::SliderClamping::Always)
                    .show_value(true)
                    .custom_formatter(|v, _| format!("{v:.2} s")),
            );
            ui.add(
                egui::DragValue::new(&mut cut.duration_sec)
                    .range(info.min_duration_sec..=info.max_duration_sec)
                    .speed(0.01)
                    .suffix(" s"),
            );
        });
        cut.duration_sec = clamp_transition_duration(cut.kind, cut.duration_sec);
    }

    // Per-kind segmented params (T2517): Direction / Orientation /
    // Axis / Corner rows, rendered only for kinds that take them
    // (`param_support`); writes merge into `params` via
    // `set_selected_param` without touching alignment/duration.
    render_transition_param_controls(ui, state);

    // Alignment radio (T2421, T2413 follow-up): Start/Center/End
    // selectable labels in web radio order
    // (`TransitionAlignment::ALL`). Pair cuts only: this panel is
    // reached only past the `cut_count == 0` early return above and
    // edits cuts between clips `i`/`i + 1` (synced by
    // `sync_cut_count`), never clip-edge transitions — matching the
    // web inspector hiding alignment for edge transitions. On
    // switch only `cut.alignment` is set (via
    // `set_selected_alignment`): `TransitionsState` carries no
    // neighbour spans, so the per-alignment max (Start = clip-B
    // duration, End = clip-A, Center = min handle * 2) cannot be
    // clamped here; callers with spans clamp via
    // `transition_handles_aligned` / `handles_fit_aligned` (T2413).
    // Collect the click and apply it after the row so no borrow is
    // held across the closure (kind-grid pattern above).
    {
        let current_alignment = state.selected().alignment;
        let mut clicked_alignment: Option<TransitionAlignment> = None;
        ui.horizontal(|ui| {
            ui.label("Alignment:");
            for alignment in TransitionAlignment::ALL.iter().copied() {
                let selected = alignment == current_alignment;
                if ui
                    .selectable_label(selected, alignment_label(alignment))
                    .clicked()
                {
                    clicked_alignment = Some(alignment);
                }
            }
        });
        if let Some(alignment) = clicked_alignment {
            state.set_selected_alignment(alignment);
        }
    }
    ui.label(format!("Type: {}", state.selected().kind.as_str()));

    ui.add_space(4.0);
    if ui.button("Apply to all cuts").clicked() {
        state.apply_to_all_cuts(cut_count);
    }

    state.sanitize();
}

/// Render the inspector `"Transition"` section into `ui` (T1835;
/// kind picker + alignment radio T2498, MIGRATION 3.6.4):
/// a collapsible `"Transition"` header — the inspector section
/// heading style (`egui::CollapsingHeader::new(..)
/// .default_open(true)`, as in `inspector.rs`; the panel above
/// uses a plain `ui.heading("Transitions")` instead) — containing,
/// for the selected cut:
///
/// - a Kind `ComboBox` over every [`TransitionKind`] in
///   [`TRANSITION_KIND_INFOS`] order, labelled with the same
///   `display_name` strings ([`TransitionKind::label`]) the
///   Transitions window grid uses;
/// - a duration `DragValue` bounded by the SELECTED kind's own
///   `[min, max]` range from [`kind_info`] (T1743), mirroring the
///   panel's duration drag value (speed 0.01, `" s"` suffix);
/// - segmented Direction/Orientation/Axis/Corner param rows when
///   the selected kind takes them (T2517,
///   [`render_transition_param_controls`], shared with the window
///   panel);
/// - a Start/Center/End alignment radio mirroring the window
///   panel (T2421): `alignment_label` over
///   [`TransitionAlignment::ALL`]. Pair cuts only — the selected
///   cut here is a pair cut between clips `i`/`i + 1`, never a
///   clip-edge transition (web hides alignment for edge
///   transitions, and the clip-edge windows ignore it).
///
/// Selection label: [`TransitionsState`] has NO cut-time field —
/// `selected_cut` is a cut INDEX (`usize`; cut `i` sits between
/// clips `i` and `i + 1`) and [`CutTransition`] carries only
/// kind + duration + alignment + params — so there is no timeline
/// time to format. When a transition is stored at `selected_cut`
/// the
/// section shows `"Cut {selected_cut + 1}"` (saturating add);
/// when none is stored it shows the weak label
/// `"No transition selected"` rather than presenting the
/// synthesised default returned by
/// [`TransitionsState::selected`] as if a transition were
/// selected. (An integrator that knows clip timings can render
/// its own time label alongside this section.)
///
/// Mutation: read-only until the user actually edits a control.
/// Kind/range/alignment reads go through
/// [`TransitionsState::selected`] (pure — inserts nothing); each
/// control edits a local copy / collects its click and only then
/// calls the window's setter —
/// [`TransitionsState::set_selected_kind`] (re-clamping the
/// duration into the new kind's range, T1743),
/// [`TransitionsState::set_selected_duration`] (explicit
/// [`clamp_transition_duration`] here too; double-clamping is
/// idempotent), [`TransitionsState::set_selected_alignment`], or
/// [`TransitionsState::set_selected_param`] (T2517 segmented rows)
/// — which insert the selected cut when absent, exactly like
/// the pre-T2498 duration drag did. A no-click frame therefore
/// leaves `state` unchanged (see the headless smoke test).
/// The duration and alignment rows re-read
/// `state.selected()` after the kind pick, so their bounds and
/// labels follow a kind change in the same frame.
///
/// Inspector wiring (T2331/T2465, verified end-to-end):
/// `inspector.rs::render_transition_snapshot_section` builds a
/// transient [`TransitionsState`] seeded from the view's
/// `transition`/`transition_cut_index` snapshot, renders this
/// section over it, and copies the selected cut back into the
/// view — [`CutTransition`] already carries kind + duration +
/// alignment + params, so kind/alignment/param edits need no new
/// view fields.
/// App-side, `transition_snapshot_for_model_clip` seeds that
/// snapshot from the stored pair transition on the cut AFTER
/// the selected clip, and `apply_inspector_to_model_clip`
/// upserts a changed view cut through the Transitions window's
/// state/write-back onto `model::Track::transitions`
/// (alignment as `params.alignment`; Center writes no key).
/// One inherited caveat: a pick that leaves the cut exactly at
/// the default (crossfade, 1s, Center) on a previously unstored
/// cut is treated by that write-back as unedited
/// materialization and not written (the T2303 guard in
/// `app.rs`) — same as re-picking the default in the window.
pub fn render_transition_section(ui: &mut Ui, state: &mut TransitionsState) {
    let _ = egui::CollapsingHeader::new("Transition")
        .default_open(true)
        .show(ui, |ui| {
            if state.get(state.selected_cut).is_some() {
                ui.label(format!(
                    "Cut {}",
                    state.selected_cut.saturating_add(1)
                ));
            } else {
                ui.label(egui::RichText::new("No transition selected").weak());
            }

            // Kind picker (T2498): a ComboBox over every kind in
            // TRANSITION_KIND_INFOS order — the same table (and
            // display_name strings) the Transitions window grid
            // iterates. Picks edit a local copy and write through
            // `set_selected_kind` (the window's setter: inserts
            // the selected cut when absent, re-clamps the duration
            // into the new kind's range) only on an actual click,
            // mirroring the window grid's collect-then-apply
            // pattern — a no-click frame inserts nothing.
            {
                let current_kind = state.selected().kind;
                let mut picked_kind = current_kind;
                let mut kind_clicked = false;
                ui.horizontal(|ui| {
                    ui.label("Kind");
                    egui::ComboBox::from_id_salt("Inspector transition kind")
                        .selected_text(current_kind.label())
                        .show_ui(ui, |ui| {
                            for info in TRANSITION_KIND_INFOS {
                                if ui
                                    .selectable_value(
                                        &mut picked_kind,
                                        info.kind,
                                        info.display_name,
                                    )
                                    .clicked()
                                {
                                    kind_clicked = true;
                                }
                            }
                        });
                });
                if kind_clicked {
                    state.set_selected_kind(picked_kind);
                }
            }

            // Duration (T1835/T1743): unchanged drag value,
            // re-reading the selection so the bounds follow a
            // kind pick made above in this same frame.
            {
                let selected = state.selected();
                let info = kind_info(selected.kind);
                ui.horizontal(|ui| {
                    ui.label("Duration");
                    let mut duration_sec = selected.duration_sec;
                    let response = ui.add(
                        egui::DragValue::new(&mut duration_sec)
                            .range(info.min_duration_sec..=info.max_duration_sec)
                            .speed(0.01)
                            .suffix(" s"),
                    );
                    if response.changed() {
                        let clamped =
                            clamp_transition_duration(selected.kind, duration_sec);
                        state.set_selected_duration(clamped);
                    }
                });
            }

            // Per-kind segmented params (T2517): Direction /
            // Orientation / Axis / Corner rows shared with the
            // window panel — rendered only when the selected kind
            // takes them; a no-click frame inserts nothing.
            render_transition_param_controls(ui, state);

            // Alignment radio (T2498): Start/Center/End selectable
            // labels mirroring the window panel (T2421) — collect
            // the click and apply it via `set_selected_alignment`
            // after the row, so a no-click frame inserts nothing
            // and a pick on an unstored cut inserts it (with the
            // synthesised default kind/duration), like the drag.
            {
                let current_alignment = state.selected().alignment;
                let mut clicked_alignment: Option<TransitionAlignment> = None;
                ui.horizontal(|ui| {
                    ui.label("Alignment:");
                    for alignment in TransitionAlignment::ALL.iter().copied() {
                        if ui
                            .selectable_label(
                                alignment == current_alignment,
                                alignment_label(alignment),
                            )
                            .clicked()
                        {
                            clicked_alignment = Some(alignment);
                        }
                    }
                });
                if let Some(alignment) = clicked_alignment {
                    state.set_selected_alignment(alignment);
                }
            }
        });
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
            alignment: TransitionAlignment::Center,
            params: BTreeMap::new(),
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
    fn set_selected_alignment_sets_only_alignment_and_inserts_when_absent() {
        // T2421: absent selected cut is inserted as the default
        // (crossfade, 1s) carrying the requested alignment.
        let mut state = TransitionsState::new();
        state.set_selected_alignment(TransitionAlignment::Start);
        assert_eq!(state.len(), 1);
        assert_eq!(
            state.selected(),
            CutTransition::new_with_alignment(
                TransitionKind::Crossfade,
                DEFAULT_DURATION_SEC,
                TransitionAlignment::Start,
            )
        );

        // Stored cut: switching alignment leaves kind/duration and
        // every other cut untouched (no neighbour-span clamp here).
        state.set_cut(
            0,
            CutTransition::new_with_alignment(
                TransitionKind::Wipe,
                0.5,
                TransitionAlignment::End,
            ),
        );
        state.set_cut(
            1,
            CutTransition::new_with_alignment(
                TransitionKind::Zoom,
                0.75,
                TransitionAlignment::Start,
            ),
        );
        state.set_selected_alignment(TransitionAlignment::Center);
        assert_eq!(state.selected().kind, TransitionKind::Wipe);
        assert_eq!(state.selected().duration_sec, 0.5);
        assert_eq!(state.selected().alignment, TransitionAlignment::Center);
        assert_eq!(
            state.get(1).map(|cut| cut.alignment),
            Some(TransitionAlignment::Start),
            "non-selected cuts are untouched"
        );
    }

    #[test]
    fn transition_section_kind_setter_preserves_in_range_duration_and_alignment() {
        // T2498: the inspector section's Kind ComboBox writes
        // through `set_selected_kind` (the window setter). A kind
        // change keeps an in-range duration and the stored
        // alignment — the setter re-clamps duration only when the
        // new kind's own range excludes it (see
        // `selected_kind_and_duration_setters_clamp_per_kind`).
        let mut state = TransitionsState::new();
        state.set_cut(
            0,
            CutTransition::new_with_alignment(
                TransitionKind::Wipe,
                0.5,
                TransitionAlignment::End,
            ),
        );
        // Flash range is 0.1..=1.0s, so 0.5s is in range for it.
        state.set_selected_kind(TransitionKind::Flash);
        assert_eq!(state.selected().kind, TransitionKind::Flash);
        assert_eq!(
            state.selected().duration_sec, 0.5,
            "kind change leaves an in-range duration unchanged"
        );
        assert_eq!(
            state.selected().alignment,
            TransitionAlignment::End,
            "kind change keeps the alignment"
        );
        // The model mirror carries both changes: wire type plus
        // params.alignment.
        let model = state.selected().to_model("t", "a", Some("b"));
        assert_eq!(model.transition_type, TransitionKind::Flash.as_str());
        assert_eq!(model.duration, 0.5);
        assert_eq!(
            model.params.get("alignment"),
            Some(&serde_json::Value::String("end".to_string()))
        );
        assert_eq!(model.alignment(), TransitionAlignment::End);
    }

    #[test]
    fn transition_section_alignment_setter_preserves_kind_duration_and_center_clears_params() {
        // T2498: the inspector section's alignment radio writes
        // through `set_selected_alignment`. Switching alignment
        // leaves kind/duration untouched, and Center clears the
        // model params key (absent is the web-canonical spelling
        // of center — see `model::Transition::set_alignment`).
        let mut state = TransitionsState::new();
        state.set_cut(
            0,
            CutTransition::new_with_alignment(
                TransitionKind::DipToBlack,
                0.5,
                TransitionAlignment::Center,
            ),
        );
        state.set_selected_alignment(TransitionAlignment::Start);
        assert_eq!(state.selected().kind, TransitionKind::DipToBlack);
        assert_eq!(state.selected().duration_sec, 0.5);
        assert_eq!(state.selected().alignment, TransitionAlignment::Start);
        let model = state.selected().to_model("t", "a", Some("b"));
        assert_eq!(
            model.params.get("alignment"),
            Some(&serde_json::Value::String("start".to_string()))
        );

        state.set_selected_alignment(TransitionAlignment::Center);
        assert_eq!(state.selected().kind, TransitionKind::DipToBlack);
        assert_eq!(state.selected().duration_sec, 0.5);
        assert_eq!(state.selected().alignment, TransitionAlignment::Center);
        let model = state.selected().to_model("t", "a", Some("b"));
        assert!(
            !model.params.contains_key("alignment"),
            "Center clears params.alignment: {model:?}"
        );
        assert_eq!(model.alignment(), TransitionAlignment::Center);
        assert_eq!(
            CutTransition::from_model(&model).map(|cut| cut.alignment),
            Some(TransitionAlignment::Center),
            "centered model round-trips as Center"
        );
    }

    // --- transition cards + per-kind params (T2517) -------------------------

    #[test]
    fn kind_infos_carry_web_card_descriptions() {
        // T2517: every info row carries its web card description
        // (TRANSITION_CARDS in apps/web/src/bridges/transition-cards.ts).
        assert_eq!(TRANSITION_KIND_INFOS.len(), 46);
        for info in TRANSITION_KIND_INFOS {
            assert!(!info.description.trim().is_empty(), "{:?}", info.kind);
        }
        let by_kind = |kind: TransitionKind| kind_info(kind).description;
        assert_eq!(by_kind(TransitionKind::Crossfade), "Smooth blend between clips");
        assert_eq!(by_kind(TransitionKind::Wipe), "Wipe from one clip to another");
        assert_eq!(by_kind(TransitionKind::Blinds), "Repeating slat reveal");
        assert_eq!(by_kind(TransitionKind::Inset), "A rectangle grows from a corner");
        assert_eq!(
            by_kind(TransitionKind::PagePeel),
            "Peel the outgoing page off from a corner"
        );
        assert!(
            by_kind(TransitionKind::MorphCut).starts_with("Hides a jump cut"),
            "morphCut web description: {}",
            by_kind(TransitionKind::MorphCut)
        );
        // Native display names stay the label spellings even where
        // the web card NAME differs (Blur vs web "Blur Dissolve").
        assert_eq!(kind_info(TransitionKind::Blur).display_name, "Blur");
        assert_eq!(kind_info(TransitionKind::Blur).description, "Blur out and back into the next clip");
    }

    #[test]
    fn param_support_table_matches_web_inspector_and_defaults() {
        // Direction, four-way (TransitionInspector DirectionSelector
        // default options) — web defaults all "left".
        for kind in [
            TransitionKind::Wipe,
            TransitionKind::Slide,
            TransitionKind::Push,
            TransitionKind::WhipPan,
            TransitionKind::CubeSpin,
            TransitionKind::FlipOver,
            TransitionKind::CheckerWipe,
            TransitionKind::RandomWipe,
        ] {
            let support = param_support(kind);
            assert_eq!(
                support.values_for("direction"),
                Some(&["left", "right", "up", "down"][..]),
                "{kind:?}"
            );
            assert_eq!(support.values_for("orientation"), None, "{kind:?}");
            assert_eq!(support.values_for("corner"), None, "{kind:?}");
            assert_eq!(param_default_for(kind, "direction"), Some("left"), "{kind:?}");
        }
        // PageTurn: direction left/right only.
        assert_eq!(
            param_support(TransitionKind::PageTurn).values_for("direction"),
            Some(&["left", "right"][..])
        );
        assert_eq!(param_default_for(TransitionKind::PageTurn, "direction"), Some("left"));
        // Blinds: orientation VALUES under the direction KEY.
        assert_eq!(
            param_support(TransitionKind::Blinds).values_for("direction"),
            Some(&["vertical", "horizontal"][..])
        );
        assert_eq!(param_support(TransitionKind::Blinds).values_for("orientation"), None);
        assert_eq!(param_default_for(TransitionKind::Blinds, "direction"), Some("vertical"));
        // Orientation kinds.
        for kind in [
            TransitionKind::SplitReveal,
            TransitionKind::BandWipe,
            TransitionKind::BarnDoor,
            TransitionKind::Split,
        ] {
            let support = param_support(kind);
            assert_eq!(
                support.values_for("orientation"),
                Some(&["horizontal", "vertical"][..]),
                "{kind:?}"
            );
            assert_eq!(support.values_for("direction"), None, "{kind:?}");
            assert_eq!(param_default_for(kind, "orientation"), Some("horizontal"), "{kind:?}");
        }
        // Corner kinds (pagePeel defaults bottomRight, inset topLeft).
        for kind in [TransitionKind::PagePeel, TransitionKind::Inset] {
            let support = param_support(kind);
            assert!(support.corner, "{kind:?}");
            assert_eq!(
                support.values_for("corner"),
                Some(&["topLeft", "topRight", "bottomLeft", "bottomRight"][..]),
                "{kind:?}"
            );
        }
        assert_eq!(param_default_for(TransitionKind::PagePeel, "corner"), Some("bottomRight"));
        assert_eq!(param_default_for(TransitionKind::Inset, "corner"), Some("topLeft"));
        // Flip: params.axis (not orientation).
        assert_eq!(
            param_support(TransitionKind::Flip).values_for("axis"),
            Some(&["horizontal", "vertical"][..])
        );
        assert_eq!(param_support(TransitionKind::Flip).values_for("orientation"), None);
        assert_eq!(param_default_for(TransitionKind::Flip, "axis"), Some("horizontal"));
        // Unsupported kinds (incl. spin — inspector renders only
        // `rotations`, despite the web card's hasDirection flag):
        // every segmented key hidden.
        for kind in [
            TransitionKind::Crossfade,
            TransitionKind::FilmDissolve,
            TransitionKind::AdditiveDissolve,
            TransitionKind::Zoom,
            TransitionKind::Blur,
            TransitionKind::Spin,
            TransitionKind::DipToBlack,
            TransitionKind::MorphCut,
        ] {
            let support = param_support(kind);
            assert!(!support.has_any(), "{kind:?} supports no segmented params");
            for key in TRANSITION_PARAM_KEYS {
                assert_eq!(support.values_for(key), None, "{kind:?} {key}");
                assert_eq!(param_default_for(kind, key), None, "{kind:?} {key}");
            }
        }
        // Every kind: supported keys have a default inside the
        // allowed values; unsupported keys default to None.
        for kind in TransitionKind::ALL.iter().copied() {
            for key in TRANSITION_PARAM_KEYS {
                match param_support(kind).values_for(key) {
                    Some(values) => {
                        let default = param_default_for(kind, key)
                            .unwrap_or_else(|| panic!("{kind:?} {key} needs a default"));
                        assert!(values.contains(&default), "{kind:?} {key}={default}");
                    }
                    None => assert_eq!(param_default_for(kind, key), None, "{kind:?} {key}"),
                }
            }
        }
        // Effective (displayed) value: stored-valid wins, else web default.
        let mut wipe = CutTransition::new(TransitionKind::Wipe, 0.75);
        assert_eq!(effective_param_value(&wipe, "direction").as_deref(), Some("left"));
        assert!(wipe.set_kind_param("direction", "right"));
        assert_eq!(effective_param_value(&wipe, "direction").as_deref(), Some("right"));
        // Invalid stored values are rejected by the validated setter.
        assert!(!wipe.set_kind_param("direction", "diagonal"));
        assert_eq!(wipe.param_str("direction"), Some("right"));
        let peel = CutTransition::new(TransitionKind::PagePeel, 1.0);
        assert_eq!(effective_param_value(&peel, "corner").as_deref(), Some("bottomRight"));
        let fade = CutTransition::default();
        assert_eq!(effective_param_value(&fade, "direction"), None);
    }

    #[test]
    fn transition_preview_colors_differ_by_kind_family() {
        for kind in TransitionKind::ALL.iter().copied() {
            let (from, to) = transition_preview_colors(kind);
            assert_ne!(from, to, "{kind:?} swatch is two-tone");
        }
        assert_ne!(
            transition_preview_colors(TransitionKind::Wipe),
            transition_preview_colors(TransitionKind::Crossfade)
        );
    }

    #[test]
    fn card_selection_setter_preserves_duration_alignment_and_supported_params() {
        // T2517/T2498: clicking a card writes through
        // `set_selected_kind`; an in-range duration, the stored
        // alignment and still-supported params survive the switch.
        let mut state = TransitionsState::new();
        state.set_cut(
            0,
            CutTransition::new_with_alignment(TransitionKind::Wipe, 0.5, TransitionAlignment::End),
        );
        assert!(state.set_selected_direction("right"));
        state.set_selected_kind(TransitionKind::Slide);
        assert_eq!(state.selected().kind, TransitionKind::Slide);
        assert_eq!(state.selected().duration_sec, 0.5, "in-range duration preserved");
        assert_eq!(state.selected().alignment, TransitionAlignment::End);
        assert_eq!(
            state.selected_param_str("direction").as_deref(),
            Some("right"),
            "slide also takes direction, so the param carries over"
        );
        // Switching to a kind that takes no segmented params keeps
        // duration/alignment but prunes the stale direction.
        state.set_selected_kind(TransitionKind::Flash);
        assert_eq!(state.selected().kind, TransitionKind::Flash);
        assert_eq!(state.selected().duration_sec, 0.5);
        assert_eq!(state.selected().alignment, TransitionAlignment::End);
        assert_eq!(state.selected_param_str("direction"), None, "pruned for Flash");
        let model = state.selected().to_model("t", "a", Some("b"));
        assert_eq!(model.transition_type, "flash");
        assert_eq!(
            model.params.get("alignment"),
            Some(&serde_json::Value::String("end".to_string()))
        );
        assert!(!model.params.contains_key("direction"), "{model:?}");
    }

    #[test]
    fn param_write_read_round_trip_via_model_mirror_preserves_alignment() {
        // Write direction on a Start-aligned wipe: both keys land in
        // the model params (merge — neither write clobbers the other).
        let mut state = TransitionsState::new();
        state.set_cut(
            0,
            CutTransition::new_with_alignment(TransitionKind::Wipe, 0.75, TransitionAlignment::Start),
        );
        assert!(state.set_selected_direction("right"));
        assert!(!state.set_selected_direction("diagonal"), "off-list value rejected");
        assert_eq!(state.selected_param_str("direction").as_deref(), Some("right"));
        assert!(!state.set_selected_orientation("horizontal"), "wipe takes no orientation");
        let model = state.selected().to_model("t", "a", Some("b"));
        assert_eq!(
            model.params.get("direction"),
            Some(&serde_json::Value::String("right".to_string()))
        );
        assert_eq!(
            model.params.get("alignment"),
            Some(&serde_json::Value::String("start".to_string())),
            "alignment survives the direction write: {model:?}"
        );
        // Read back: equal cut (alignment lifted out of the map).
        assert_eq!(
            CutTransition::from_model(&model),
            Some(state.selected().clone()),
            "param + alignment round-trip"
        );
        // Switching alignment to Center clears only its own key.
        state.set_selected_alignment(TransitionAlignment::Center);
        let centered = state.selected().to_model("t", "a", Some("b"));
        assert!(!centered.params.contains_key("alignment"), "{centered:?}");
        assert_eq!(
            centered.params.get("direction"),
            Some(&serde_json::Value::String("right".to_string())),
            "direction survives the alignment write"
        );

        // Corner kind: kind switch prunes direction, corner writes + reads.
        state.set_selected_kind(TransitionKind::Inset);
        assert_eq!(state.selected_param_str("direction"), None, "pruned for inset");
        assert!(state.set_selected_corner("bottomLeft"));
        let inset_model = state.selected().to_model("t", "a", Some("b"));
        assert_eq!(
            inset_model.params.get("corner"),
            Some(&serde_json::Value::String("bottomLeft".to_string()))
        );
        assert_eq!(
            CutTransition::from_model(&inset_model).and_then(|cut| {
                assert_eq!(cut.alignment, TransitionAlignment::Center);
                cut.param_str("corner").map(str::to_string)
            }),
            Some("bottomLeft".to_string())
        );

        // Orientation kind round-trip.
        state.set_selected_kind(TransitionKind::SplitReveal);
        assert_eq!(state.selected_param_str("corner"), None, "pruned for splitReveal");
        assert!(state.set_selected_orientation("vertical"));
        let split_model = state.selected().to_model("t", "a", Some("b"));
        assert_eq!(
            CutTransition::from_model(&split_model)
                .and_then(|cut| cut.param_str("orientation").map(str::to_string)),
            Some("vertical".to_string())
        );

        // Non-segmented web params survive read-modify-write verbatim.
        let mut src = model_transition("t2", "a", Some("b"), None, "wipe", 0.75);
        src.params.insert(
            "direction".to_string(),
            serde_json::Value::String("up".to_string()),
        );
        src.params.insert(
            "softness".to_string(),
            serde_json::Value::Number(serde_json::Number::from_f64(0.25).expect("0.25 finite")),
        );
        let cut = CutTransition::from_model(&src).expect("wipe model converts");
        assert_eq!(cut.param_str("direction"), Some("up"));
        assert_eq!(cut.params.get("softness").and_then(serde_json::Value::as_f64), Some(0.25));
        let back = cut.to_model("t2", "a", Some("b"));
        assert_eq!(back.params.get("softness"), src.params.get("softness"));
        assert_eq!(back.params.get("direction"), src.params.get("direction"));
    }

    #[test]
    fn set_selected_param_rejects_unsupported_without_inserting() {
        // Default selection is a crossfade (no segmented params):
        // every write is rejected BEFORE any cut is inserted.
        let mut state = TransitionsState::default();
        assert!(!state.set_selected_direction("left"));
        assert!(!state.set_selected_param("corner", "topLeft"));
        assert!(!state.set_selected_param("orientation", "horizontal"));
        assert!(!state.set_selected_param("axis", "horizontal"));
        assert!(!state.set_selected_param("bogus", "left"));
        assert!(state.is_empty(), "rejected writes insert nothing");
        // Stored crossfade: still rejected, stored cut untouched.
        state.set_cut(0, CutTransition::new(TransitionKind::Crossfade, 1.0));
        assert!(!state.set_selected_corner("topLeft"));
        assert!(state.selected().params.is_empty());
    }

    #[test]
    fn render_param_rows_no_click_smoke_leaves_state_unchanged() {
        // T2517: a stored direction-kind cut renders its segmented
        // rows in both surfaces; with no pointer input nothing is
        // applied (no params inserted/pruned, alignment kept).
        let mut state = TransitionsState::default();
        state.set_cut(
            0,
            CutTransition::new_with_alignment(TransitionKind::Wipe, 0.75, TransitionAlignment::Start),
        );
        assert!(state.set_selected_direction("right"));
        let before = state.clone();

        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_transitions_panel(ui, &mut state, 1);
            });
        });
        assert_eq!(state, before, "no-click panel render must not mutate state");

        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_transition_section(ui, &mut state);
            });
        });
        assert_eq!(state, before, "no-click section render must not mutate state");
    }

    // --- state: track identity label (T1371) --------------------------------

    #[test]
    fn track_label_is_empty_by_default_so_panel_renders_nothing_extra() {
        // Logical smoke for the panel's `if !label.is_empty()` guard:
        // both constructors leave track_name unset, so the label the
        // panel would (not) show is empty — behaviour unchanged.
        for state in [TransitionsState::new(), TransitionsState::default()] {
            assert_eq!(state.track_name, None);
            assert_eq!(track_label(&state), "", "default state shows no track label");
        }

        // Syncing/sanitising (what the panel does every frame) must
        // not invent or drop the identity.
        let mut state = TransitionsState::new();
        state.sync_cut_count(2);
        state.sanitize();
        assert_eq!(state.track_name, None);
        assert_eq!(track_label(&state), "");
    }

    #[test]
    fn track_label_formats_some_name_and_collapses_blank() {
        let mut state = TransitionsState::new();
        state.track_name = Some("V2".to_string());
        assert_eq!(track_label(&state), "Track: V2");

        // Pure read: formatting inserts nothing into the cuts map.
        assert!(state.is_empty(), "track_label must not mutate state");

        // Surrounding whitespace is trimmed; a blank name carries no
        // identity, so it collapses to the same "" as None.
        state.track_name = Some("  A1  ".to_string());
        assert_eq!(track_label(&state), "Track: A1");
        for blank in ["", "   "] {
            state.track_name = Some(blank.to_string());
            assert_eq!(track_label(&state), "", "blank {blank:?} shows no label");
        }

        state.track_name = None;
        assert_eq!(track_label(&state), "");
    }

    // --- selected transition title (T2161) ----------------------------------

    #[test]
    fn selected_transition_title_formats_stored_selected_cut() {
        let mut state = TransitionsState::new();
        state.set_cut(2, CutTransition::new(TransitionKind::DipToBlack, 1.5));
        state.selected_cut = 2;
        assert_eq!(
            selected_transition_title(&state),
            "Transition: Dip to Black (1.5s)"
        );
        // Pure read: formatting inserts nothing into the cuts map.
        assert_eq!(state.len(), 1, "selected_transition_title must not mutate state");
        assert_eq!(state.selected_cut, 2);

        // The title follows the selection, not the first stored cut.
        state.set_cut(0, CutTransition::new(TransitionKind::Wipe, 0.5));
        assert_eq!(
            selected_transition_title(&state),
            "Transition: Dip to Black (1.5s)"
        );
        state.selected_cut = 0;
        assert_eq!(selected_transition_title(&state), "Transition: Wipe (0.5s)");
    }

    #[test]
    fn selected_transition_title_empty_state_shows_no_transition_selected() {
        for state in [TransitionsState::new(), TransitionsState::default()] {
            assert_eq!(
                selected_transition_title(&state),
                "No transition selected"
            );
            assert!(
                state.is_empty(),
                "selected_transition_title must not mutate state"
            );
        }
    }

    #[test]
    fn selected_transition_title_dangling_selection_shows_no_transition_selected() {
        // A cut is stored, but the selection points at an unstored one:
        // mirror the T1835 weak label rather than presenting the
        // synthesised default from `selected()` as if selected.
        let mut state = TransitionsState::new();
        state.set_cut(2, CutTransition::new(TransitionKind::Crossfade, 1.0));
        state.selected_cut = 5;
        assert_eq!(
            selected_transition_title(&state),
            "No transition selected"
        );
        assert_eq!(state.len(), 1, "selected_transition_title must not mutate state");
        assert_eq!(state.selected_cut, 5);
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
            assert_eq!(state.get(index), Some(expected.clone()), "cut {index}");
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
            assert_eq!(state.get(index), Some(expected.clone()), "cut {index}");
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
            alignment: TransitionAlignment::Center,
            params: BTreeMap::new(),
        };
        let model = cut.to_model("t3", "a", Some("b"));
        assert_eq!(model.duration, MAX_DURATION_SEC);
        assert_eq!(cut.duration_sec, 99.0, "pure: input untouched");

        let nan_cut = CutTransition {
            kind: TransitionKind::Zoom,
            duration_sec: f64::NAN,
            alignment: TransitionAlignment::Center,
            params: BTreeMap::new(),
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
            alignment: TransitionAlignment::Center,
            params: BTreeMap::new(),
        };
        assert_eq!(
            build_xfade_args(&cut, 1.0),
            Some(vec!["xfade=transition=fade:duration=2:offset=1".to_string()])
        );
        assert_eq!(cut.duration_sec, 99.0, "pure: input untouched");

        let low = CutTransition {
            kind: TransitionKind::Crossfade,
            duration_sec: 0.0,
            alignment: TransitionAlignment::Center,
            params: BTreeMap::new(),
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
                alignment: TransitionAlignment::Center,
                params: BTreeMap::new(),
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

    // --- multi-clip xfade chain (T1218, compositing P3) ---------------------

    #[test]
    fn build_xfade_chain_filter_two_inputs_exact_string() {
        let steps = [XfadeStep {
            kind: TransitionKind::Crossfade,
            duration_sec: 1.0,
            offset_sec: 4.5,
        }];
        assert_eq!(
            build_xfade_chain_filter(2, &steps),
            Ok("[0:v][1:v]xfade=transition=fade:duration=1:offset=4.5[v]".to_string())
        );
    }

    #[test]
    fn build_xfade_chain_filter_three_inputs_chain_labels() {
        let steps = [
            XfadeStep {
                kind: TransitionKind::Crossfade,
                duration_sec: 1.0,
                offset_sec: 4.5,
            },
            XfadeStep {
                kind: TransitionKind::Wipe,
                duration_sec: 0.75,
                offset_sec: 9.25,
            },
        ];
        assert_eq!(
            build_xfade_chain_filter(3, &steps),
            Ok(concat!(
                "[0:v][1:v]xfade=transition=fade:duration=1:offset=4.5[x0];",
                "[x0][2:v]xfade=transition=wipeleft:duration=0.75:offset=9.25[v]",
            )
            .to_string())
        );

        // A fourth input extends the same labelling: [x1] intermediate,
        // only the last step lands on [v].
        let steps4 = [
            steps[0],
            steps[1],
            XfadeStep {
                kind: TransitionKind::FilmDissolve,
                duration_sec: 2.0,
                offset_sec: 13.0,
            },
        ];
        assert_eq!(
            build_xfade_chain_filter(4, &steps4),
            Ok(concat!(
                "[0:v][1:v]xfade=transition=fade:duration=1:offset=4.5[x0];",
                "[x0][2:v]xfade=transition=wipeleft:duration=0.75:offset=9.25[x1];",
                "[x1][3:v]xfade=transition=dissolve:duration=2:offset=13[v]",
            )
            .to_string())
        );
    }

    #[test]
    fn build_xfade_chain_filter_unmapped_kind_err_names_kind() {
        // Glitch has no direct xfade equivalent: rejected by name
        // (wire string and Debug variant), never coerced to a substitute.
        let steps = [XfadeStep {
            kind: TransitionKind::Glitch,
            duration_sec: 1.0,
            offset_sec: 0.0,
        }];
        let err = build_xfade_chain_filter(2, &steps).expect_err("glitch is unmapped");
        assert!(err.contains("glitch"), "{err}");
        assert!(err.contains("Glitch"), "{err}");
        assert!(err.contains(TransitionKind::Glitch.as_str()), "{err}");

        // Same when the unmapped kind is a later step of a longer chain.
        let steps3 = [
            XfadeStep {
                kind: TransitionKind::Crossfade,
                duration_sec: 1.0,
                offset_sec: 4.5,
            },
            XfadeStep {
                kind: TransitionKind::MorphCut,
                duration_sec: 1.0,
                offset_sec: 9.0,
            },
        ];
        let err = build_xfade_chain_filter(3, &steps3).expect_err("morphCut is unmapped");
        assert!(err.contains("morphCut"), "{err}");
        assert!(err.contains("step 1"), "{err}");
    }

    #[test]
    fn build_xfade_chain_filter_count_mismatch_err() {
        let one = [XfadeStep {
            kind: TransitionKind::Crossfade,
            duration_sec: 1.0,
            offset_sec: 0.0,
        }];
        let two = [one[0], one[0]];

        // Too few / too many steps for the input count.
        assert!(build_xfade_chain_filter(3, &one).is_err());
        assert!(build_xfade_chain_filter(2, &[]).is_err());
        assert!(build_xfade_chain_filter(2, &two).is_err());
        assert!(build_xfade_chain_filter(4, &two).is_err());

        // Fewer than two inputs can never form a chain.
        assert!(build_xfade_chain_filter(0, &[]).is_err());
        assert!(build_xfade_chain_filter(1, &[]).is_err());
        assert!(build_xfade_chain_filter(1, &one).is_err());

        // The mismatch message reports both counts.
        let err = build_xfade_chain_filter(3, &one).expect_err("count mismatch");
        assert!(err.contains("3") && err.contains('1'), "{err}");
    }

    #[test]
    fn build_xfade_chain_filter_clamps_duration_and_rejects_bad_numbers() {
        // Finite durations clamp into the kind's own range via
        // clamp_duration_for (T872): DipToWhite caps at its 1.5s max,
        // Crossfade floors at its 0.1s min.
        let steps = [XfadeStep {
            kind: TransitionKind::DipToWhite,
            duration_sec: 99.0,
            offset_sec: 0.0,
        }];
        assert_eq!(
            build_xfade_chain_filter(2, &steps),
            Ok("[0:v][1:v]xfade=transition=fadewhite:duration=1.5:offset=0[v]".to_string())
        );
        let steps = [XfadeStep {
            kind: TransitionKind::Crossfade,
            duration_sec: 0.0,
            offset_sec: 1.0,
        }];
        assert_eq!(
            build_xfade_chain_filter(2, &steps),
            Ok("[0:v][1:v]xfade=transition=fade:duration=0.1:offset=1[v]".to_string())
        );

        // Negative / non-finite offsets are caller bugs: Err, not clamped.
        for bad_offset in [-1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let steps = [XfadeStep {
                kind: TransitionKind::Crossfade,
                duration_sec: 1.0,
                offset_sec: bad_offset,
            }];
            let err = build_xfade_chain_filter(2, &steps)
                .expect_err(&format!("offset {bad_offset}"));
            assert!(err.contains("offset_sec"), "{err}");
        }
        // -0.0 is a valid zero offset and renders as `0`.
        let steps = [XfadeStep {
            kind: TransitionKind::Crossfade,
            duration_sec: 1.0,
            offset_sec: -0.0,
        }];
        assert_eq!(
            build_xfade_chain_filter(2, &steps),
            Ok("[0:v][1:v]xfade=transition=fade:duration=1:offset=0[v]".to_string())
        );

        // Non-finite durations are likewise rejected, not defaulted.
        for bad_duration in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let steps = [XfadeStep {
                kind: TransitionKind::Crossfade,
                duration_sec: bad_duration,
                offset_sec: 0.0,
            }];
            let err = build_xfade_chain_filter(2, &steps)
                .expect_err(&format!("duration {bad_duration}"));
            assert!(err.contains("duration_sec"), "{err}");
        }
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
            alignment: TransitionAlignment::Center,
            params: BTreeMap::new(),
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
        assert_eq!(CutTransition::from_model(&model), Some(cut.clone()));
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
            Some(wipe.clone())
        );
        assert_eq!(
            transition_for_clip("a", &transitions, TransitionEdge::Out, 10.0),
            Some(wipe.clone())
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
                alignment: TransitionAlignment::Center,
                params: BTreeMap::new(),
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

    // --- shared pair duration / windows / lookup (T778) --------------------

    #[test]
    fn shared_pair_duration_is_min_of_the_two_effective_durations() {
        // (clip_a, clip_b, stored, expected) — expected computed via
        // effective_transition_duration_sec on each side, then min.
        let cases = [
            // Spec case: eff(a)=min(1, 5)=1, eff(b)=min(1, 1)=1.
            (10.0, 2.0, 1.0, 1.0),
            (2.0, 10.0, 1.0, 1.0),
            // Spec case: stored 4 clamps to 2.0; eff(a)=min(2, 5)=2,
            // eff(b)=min(2, 1.5)=1.5 -> shared 1.5.
            (10.0, 3.0, 4.0, 1.5),
            (3.0, 10.0, 4.0, 1.5),
            (10.0, 10.0, 0.5, 0.5),
            (4.0, 10.0, 99.0, 2.0),
            (10.0, 1.0, 2.0, 0.5),
            // Tiny clip: half-clip cap below the panel minimum.
            (10.0, 0.125, 1.0, 0.0625),
            (0.125, 10.0, 1.0, 0.0625),
            // Non-finite stored -> the 1s default, then caps.
            (10.0, 3.0, f64::NAN, 1.0),
            (10.0, 3.0, f64::INFINITY, 1.0),
            (10.0, 3.0, f64::NEG_INFINITY, 1.0),
            // Explicit no-transition / degenerate clips.
            (10.0, 3.0, 0.0, 0.0),
            (10.0, 3.0, -1.0, 0.0),
            (0.0, 10.0, 1.0, 0.0),
            (10.0, 0.0, 1.0, 0.0),
            (-5.0, 10.0, 1.0, 0.0),
            (f64::NAN, 10.0, 1.0, 0.0),
            (10.0, f64::NEG_INFINITY, 1.0, 0.0),
        ];
        for (clip_a, clip_b, stored, expected) in cases {
            assert_eq!(
                shared_pair_transition_duration(clip_a, clip_b, stored),
                expected,
                "a={clip_a} b={clip_b} stored={stored}"
            );
            assert_eq!(
                shared_pair_transition_duration(clip_a, clip_b, stored),
                effective_transition_duration_sec(clip_a, stored)
                    .min(effective_transition_duration_sec(clip_b, stored)),
                "min-of-effective a={clip_a} b={clip_b} stored={stored}"
            );
        }
    }

    #[test]
    fn pair_windows_have_equal_length_at_the_cut_boundary() {
        // Contiguous clips (b_start == a_end == cut time 10): the
        // windows sit either side of the boundary. Per-clip T735
        // windows for stored=1 would both be 1 here, but for
        // stored=4 on a 10s/3s pair they would differ (2.0 vs 1.5) —
        // the shared D=1.5 makes both sides 1.5.
        let (a_window, b_window) = pair_transition_windows(0.0, 10.0, 10.0, 2.0, 1.0);
        assert_eq!(a_window, (9.0, 10.0));
        assert_eq!(b_window, (10.0, 11.0));
        assert_eq!(a_window.1, b_window.0, "adjacent at the cut boundary");
        assert_eq!(a_window.1 - a_window.0, b_window.1 - b_window.0);

        let (a_window, b_window) = pair_transition_windows(0.0, 10.0, 10.0, 3.0, 4.0);
        assert_eq!(a_window, (8.5, 10.0));
        assert_eq!(b_window, (10.0, 11.5));
        assert_eq!(a_window.1 - a_window.0, 1.5);
        assert_eq!(b_window.1 - b_window.0, 1.5);
        assert_eq!(
            1.5,
            shared_pair_transition_duration(10.0, 3.0, 4.0),
            "both windows use the shared duration"
        );

        // D below the panel minimum (forced by the tiny clip B):
        // still exactly equal, and B's half-clip cap is honoured.
        let (a_window, b_window) = pair_transition_windows(0.0, 4.0, 4.0, 0.125, 1.0);
        assert_eq!(a_window, (3.9375, 4.0));
        assert_eq!(b_window, (4.0, 4.0625));
        assert_eq!(a_window.1 - a_window.0, b_window.1 - b_window.0);

        // Non-zero starts, contiguous at t=14.
        assert_eq!(
            pair_transition_windows(10.0, 4.0, 14.0, 4.0, 1.0),
            ((13.0, 14.0), (14.0, 15.0))
        );
    }

    #[test]
    fn pair_windows_positions_are_independent_when_clips_gap_or_overlap() {
        // Gap: shared D=1, but the windows keep their own anchors —
        // A ends at 4, B starts at 6, so the gap remains between them.
        let (a_window, b_window) = pair_transition_windows(0.0, 4.0, 6.0, 4.0, 1.0);
        assert_eq!(a_window, (3.0, 4.0));
        assert_eq!(b_window, (6.0, 7.0));
        assert_eq!(a_window.1 - a_window.0, b_window.1 - b_window.0);

        // Overlap: B starts before A ends; windows may overlap, and
        // are still equal-length.
        let (a_window, b_window) = pair_transition_windows(0.0, 10.0, 8.0, 10.0, 1.0);
        assert_eq!(a_window, (9.0, 10.0));
        assert_eq!(b_window, (8.0, 9.0));
        assert_eq!(a_window.1 - a_window.0, b_window.1 - b_window.0);
    }

    #[test]
    fn pair_windows_zero_duration_and_degenerate_edges_are_empty_at_edges() {
        // Stored 0 / negative: no transition, empty at each edge.
        assert_eq!(
            pair_transition_windows(0.0, 10.0, 10.0, 5.0, 0.0),
            ((10.0, 10.0), (10.0, 10.0))
        );
        assert_eq!(
            pair_transition_windows(2.0, 4.0, 9.0, 4.0, -1.0),
            ((6.0, 6.0), (9.0, 9.0))
        );
        // Zero-length clip on either side forces D=0 for both.
        assert_eq!(
            pair_transition_windows(3.0, 0.0, 5.0, 4.0, 1.0),
            ((3.0, 3.0), (5.0, 5.0))
        );
        assert_eq!(
            pair_transition_windows(0.0, 4.0, 7.0, 0.0, 1.0),
            ((4.0, 4.0), (7.0, 7.0))
        );
        // Sanitised like transition_window: NaN start/duration -> 0.
        assert_eq!(
            pair_transition_windows(f64::NAN, 4.0, f64::NAN, f64::NAN, 1.0),
            ((4.0, 4.0), (0.0, 0.0))
        );
        assert_eq!(
            pair_transition_windows(-5.0, 4.0, -1.0, 4.0, 1.0),
            ((3.0, 4.0), (0.0, 1.0))
        );
        // Non-finite stored -> 1s default, half-capped per side.
        assert_eq!(
            pair_transition_windows(0.0, 10.0, 10.0, 3.0, f64::NAN),
            ((9.0, 10.0), (10.0, 11.0))
        );
    }

    #[test]
    fn transition_handles_table_symmetric_asymmetric_missing_and_zero() {
        // (name, cut, duration, prev span, next span, expected)
        // All values are exact binary fractions, so == is exact.
        let inf = f64::INFINITY;
        let cases: [(
            &str,
            f64,
            f64,
            Option<(f64, f64)>,
            Option<(f64, f64)>,
            TransitionHandles,
        ); 19] = [
            // Symmetric neighbours, centred duration fits untouched.
            (
                "symmetric_fits",
                10.0,
                2.0,
                Some((0.0, 10.0)),
                Some((10.0, 20.0)),
                TransitionHandles {
                    before_sec: 10.0,
                    after_sec: 10.0,
                    clamped_duration_sec: 2.0,
                },
            ),
            // Symmetric neighbours, duration clamped to 2 * handle.
            (
                "symmetric_clamped",
                10.0,
                30.0,
                Some((0.0, 10.0)),
                Some((10.0, 20.0)),
                TransitionHandles {
                    before_sec: 10.0,
                    after_sec: 10.0,
                    clamped_duration_sec: 20.0,
                },
            ),
            // Asymmetric: short previous clip, duration exactly 2 * before.
            (
                "asymmetric_prev_exact_fit",
                10.0,
                4.0,
                Some((8.0, 10.0)),
                Some((10.0, 20.0)),
                TransitionHandles {
                    before_sec: 2.0,
                    after_sec: 10.0,
                    clamped_duration_sec: 4.0,
                },
            ),
            // Asymmetric: short previous clip limits the duration.
            (
                "asymmetric_prev_limits",
                10.0,
                6.0,
                Some((8.0, 10.0)),
                Some((10.0, 20.0)),
                TransitionHandles {
                    before_sec: 2.0,
                    after_sec: 10.0,
                    clamped_duration_sec: 4.0,
                },
            ),
            // Asymmetric: short next clip limits the duration.
            (
                "asymmetric_next_limits",
                10.0,
                6.0,
                Some((0.0, 10.0)),
                Some((10.0, 12.0)),
                TransitionHandles {
                    before_sec: 10.0,
                    after_sec: 2.0,
                    clamped_duration_sec: 4.0,
                },
            ),
            // Missing spans: unbounded on that side, duration untouched.
            (
                "both_spans_missing",
                10.0,
                2.0,
                None,
                None,
                TransitionHandles {
                    before_sec: inf,
                    after_sec: inf,
                    clamped_duration_sec: 2.0,
                },
            ),
            (
                "prev_missing_only_next_limits",
                10.0,
                6.0,
                None,
                Some((10.0, 12.0)),
                TransitionHandles {
                    before_sec: inf,
                    after_sec: 2.0,
                    clamped_duration_sec: 4.0,
                },
            ),
            (
                "next_missing_only_prev_limits",
                10.0,
                6.0,
                Some((9.0, 10.0)),
                None,
                TransitionHandles {
                    before_sec: 1.0,
                    after_sec: inf,
                    clamped_duration_sec: 2.0,
                },
            ),
            // A span with any non-finite bound is missing whole (even
            // though only one bound feeds each handle).
            (
                "non_finite_spans_treated_missing",
                10.0,
                2.0,
                Some((f64::NAN, 10.0)),
                Some((10.0, inf)),
                TransitionHandles {
                    before_sec: inf,
                    after_sec: inf,
                    clamped_duration_sec: 2.0,
                },
            ),
            // A non-finite cut measures to neither outer bound.
            (
                "non_finite_cut_unbounded_both_sides",
                f64::NAN,
                2.0,
                Some((0.0, 10.0)),
                Some((10.0, 20.0)),
                TransitionHandles {
                    before_sec: inf,
                    after_sec: inf,
                    clamped_duration_sec: 2.0,
                },
            ),
            (
                "infinite_cut_unbounded_both_sides",
                inf,
                2.0,
                Some((0.0, 10.0)),
                Some((10.0, 20.0)),
                TransitionHandles {
                    before_sec: inf,
                    after_sec: inf,
                    clamped_duration_sec: 2.0,
                },
            ),
            // Non-finite / negative duration: no transition, handles kept.
            (
                "non_finite_duration_clamps_to_zero",
                10.0,
                f64::NAN,
                Some((0.0, 10.0)),
                Some((10.0, 20.0)),
                TransitionHandles {
                    before_sec: 10.0,
                    after_sec: 10.0,
                    clamped_duration_sec: 0.0,
                },
            ),
            (
                "negative_duration_clamps_to_zero",
                10.0,
                -2.0,
                Some((0.0, 10.0)),
                Some((10.0, 20.0)),
                TransitionHandles {
                    before_sec: 10.0,
                    after_sec: 10.0,
                    clamped_duration_sec: 0.0,
                },
            ),
            (
                "zero_duration_stays_zero",
                10.0,
                0.0,
                Some((0.0, 10.0)),
                Some((10.0, 20.0)),
                TransitionHandles {
                    before_sec: 10.0,
                    after_sec: 10.0,
                    clamped_duration_sec: 0.0,
                },
            ),
            // Zero-length clips at the cut: a real 0.0 handle (present
            // span), not the unbounded missing-span case.
            (
                "both_clips_zero_length_at_cut",
                10.0,
                2.0,
                Some((10.0, 10.0)),
                Some((10.0, 10.0)),
                TransitionHandles {
                    before_sec: 0.0,
                    after_sec: 0.0,
                    clamped_duration_sec: 0.0,
                },
            ),
            (
                "prev_zero_length_only",
                10.0,
                2.0,
                Some((10.0, 10.0)),
                Some((10.0, 20.0)),
                TransitionHandles {
                    before_sec: 0.0,
                    after_sec: 10.0,
                    clamped_duration_sec: 0.0,
                },
            ),
            (
                "next_zero_length_only",
                10.0,
                2.0,
                Some((0.0, 10.0)),
                Some((10.0, 10.0)),
                TransitionHandles {
                    before_sec: 10.0,
                    after_sec: 0.0,
                    clamped_duration_sec: 0.0,
                },
            ),
            // Handles floor at 0.0 when the outer bound lies past the cut.
            (
                "outer_bounds_past_cut_clamp_handles_to_zero",
                10.0,
                2.0,
                Some((12.0, 20.0)),
                Some((0.0, 8.0)),
                TransitionHandles {
                    before_sec: 0.0,
                    after_sec: 0.0,
                    clamped_duration_sec: 0.0,
                },
            ),
            // Only the outer bounds are consulted: a gap at the cut
            // does not shorten either handle.
            (
                "gap_uses_outer_bounds_only",
                10.0,
                2.0,
                Some((0.0, 8.0)),
                Some((12.0, 20.0)),
                TransitionHandles {
                    before_sec: 10.0,
                    after_sec: 10.0,
                    clamped_duration_sec: 2.0,
                },
            ),
        ];
        for (name, cut, duration, prev, next, expected) in cases {
            let got = transition_handles(cut, duration, prev, next);
            assert_eq!(got, expected, "{name}");
            // The clamped duration always fits its own handles.
            assert!(
                handles_fit(&got, got.clamped_duration_sec),
                "{name}: clamped duration {} must fit {got:?}",
                got.clamped_duration_sec
            );
        }
    }

    #[test]
    fn handles_fit_checks_half_duration_against_both_sides() {
        // Handles 2s / 3s: durations up to 4s fit, anything past the
        // tighter side does not; 0 ("no transition") always fits.
        let tight = transition_handles(10.0, 99.0, Some((8.0, 10.0)), Some((10.0, 13.0)));
        assert_eq!(
            tight,
            TransitionHandles {
                before_sec: 2.0,
                after_sec: 3.0,
                clamped_duration_sec: 4.0,
            }
        );
        assert!(handles_fit(&tight, 0.0));
        assert!(handles_fit(&tight, 4.0)); // exactly 2 * before
        assert!(!handles_fit(&tight, 5.0));
        assert!(!handles_fit(&tight, 6.0)); // fits after alone, not before
        assert!(!handles_fit(&tight, -1.0));
        assert!(!handles_fit(&tight, f64::NAN));
        assert!(!handles_fit(&tight, f64::INFINITY));

        // Unbounded (both spans missing): any finite duration fits,
        // a non-finite one never does.
        let unbounded = transition_handles(10.0, 2.0, None, None);
        assert!(handles_fit(&unbounded, 1_000_000.0));
        assert!(!handles_fit(&unbounded, f64::INFINITY));
        assert!(!handles_fit(&unbounded, f64::NAN));

        // Zero handles (zero-length clips at the cut): only 0 fits.
        let zero = transition_handles(
            10.0,
            2.0,
            Some((10.0, 10.0)),
            Some((10.0, 10.0)),
        );
        assert!(handles_fit(&zero, 0.0));
        assert!(!handles_fit(&zero, 0.5));

        // The fit is recomputed from before/after, ignoring the
        // clamped_duration_sec the handles were built with.
        let manual = TransitionHandles {
            before_sec: 2.0,
            after_sec: 2.0,
            clamped_duration_sec: 0.0,
        };
        assert!(handles_fit(&manual, 4.0));
        assert!(!handles_fit(&manual, 5.0));
    }

    #[test]
    fn transition_for_pair_exact_pair_wins_over_earlier_edge_transitions() {
        // Edge transitions deliberately precede the exact pair in the
        // list: tier 1 (exact pair) must still win.
        let transitions = vec![
            model_transition("t-a-out", "a", None, Some("out"), "zoom", 0.5),
            model_transition("t-pair", "a", Some("b"), None, "wipe", 0.75),
            model_transition("t-b-in", "b", None, Some("in"), "slide", 1.25),
        ];
        assert_eq!(
            transition_for_pair("a", "b", &transitions),
            Some(CutTransition::new(TransitionKind::Wipe, 0.75))
        );
        // Directional: querying the reversed pair finds nothing.
        assert_eq!(transition_for_pair("b", "a", &transitions), None);

        // Within tier 1, the first known-kind pair in list order wins.
        let duplicates = vec![
            model_transition("t-pair-1", "a", Some("b"), None, "wipe", 0.75),
            model_transition("t-pair-2", "a", Some("b"), None, "slide", 1.25),
        ];
        assert_eq!(
            transition_for_pair("a", "b", &duplicates),
            Some(CutTransition::new(TransitionKind::Wipe, 0.75))
        );

        // Duration is panel-sanitised only (no clip durations here).
        let long = vec![model_transition("t-long", "a", Some("b"), None, "zoom", 99.0)];
        assert_eq!(
            transition_for_pair("a", "b", &long),
            Some(CutTransition::new(TransitionKind::Zoom, MAX_DURATION_SEC))
        );
    }

    #[test]
    fn transition_for_pair_edge_fallback_is_a_out_before_b_in() {
        let transitions = vec![
            model_transition("t-b-in", "b", None, Some("in"), "slide", 1.25),
            model_transition("t-a-out", "a", None, Some("out"), "zoom", 0.5),
        ];
        // A-out (tier 2) wins over B-in (tier 3) regardless of order.
        assert_eq!(
            transition_for_pair("a", "b", &transitions),
            Some(CutTransition::new(TransitionKind::Zoom, 0.5))
        );
        // Each side alone resolves through its own tier.
        assert_eq!(
            transition_for_pair("a", "b", &transitions[..1]),
            Some(CutTransition::new(TransitionKind::Slide, 1.25))
        );
        assert_eq!(
            transition_for_pair("a", "b", &transitions[1..]),
            Some(CutTransition::new(TransitionKind::Zoom, 0.5))
        );

        // Inherited T735 side matching: a no-edge pair ending at B is
        // B's in-transition, and a no-edge pair starting at A is A's
        // out-transition (tier 2, so it also beats a B-in edge).
        let pair_into_b = vec![model_transition("t-x-b", "x", Some("b"), None, "wipe", 0.75)];
        assert_eq!(
            transition_for_pair("a", "b", &pair_into_b),
            Some(CutTransition::new(TransitionKind::Wipe, 0.75))
        );
        let pair_out_of_a = vec![
            model_transition("t-a-c", "a", Some("c"), None, "glitch", 1.25),
            model_transition("t-b-in", "b", None, Some("in"), "slide", 1.25),
        ];
        assert_eq!(
            transition_for_pair("a", "b", &pair_out_of_a),
            Some(CutTransition::new(TransitionKind::Glitch, 1.25))
        );

        // A pair-shaped record with an edge is not tier 1, but an
        // "out" edge on A still resolves it through tier 2.
        let edge_pair = vec![model_transition(
            "t-edge-pair",
            "a",
            Some("b"),
            Some("out"),
            "zoom",
            0.5,
        )];
        assert_eq!(
            transition_for_pair("a", "b", &edge_pair),
            Some(CutTransition::new(TransitionKind::Zoom, 0.5))
        );
    }

    #[test]
    fn transition_for_pair_skips_unknown_kinds_and_rejects_empty_ids() {
        // Unknown kind only -> None, never coerced to a default.
        let unknown_pair = vec![model_transition("bad", "a", Some("b"), None, "dissolve", 1.0)];
        assert_eq!(transition_for_pair("a", "b", &unknown_pair), None);

        // Unknown matches are skipped (T735 find_map semantics): an
        // unknown exact pair falls through to a known A-out edge...
        let unknown_then_edge = vec![
            model_transition("bad", "a", Some("b"), None, "dissolve", 1.0),
            model_transition("t-a-out", "a", None, Some("out"), "zoom", 0.5),
        ];
        assert_eq!(
            transition_for_pair("a", "b", &unknown_then_edge),
            Some(CutTransition::new(TransitionKind::Zoom, 0.5))
        );
        // ...and an unknown A-out falls through to a known B-in.
        let unknown_a_then_b = vec![
            model_transition("bad", "a", None, Some("out"), "nope", 1.0),
            model_transition("t-b-in", "b", None, Some("in"), "slide", 1.25),
        ];
        assert_eq!(
            transition_for_pair("a", "b", &unknown_a_then_b),
            Some(CutTransition::new(TransitionKind::Slide, 1.25))
        );
        let all_unknown = vec![
            model_transition("bad-1", "a", Some("b"), None, "dissolve", 1.0),
            model_transition("bad-2", "a", None, Some("out"), "nope", 1.0),
            model_transition("bad-3", "b", None, Some("in"), "", 1.0),
        ];
        assert_eq!(transition_for_pair("a", "b", &all_unknown), None);

        // Empty ids / empty list / no match.
        let pair = vec![model_transition("t-pair", "a", Some("b"), None, "wipe", 0.75)];
        assert_eq!(transition_for_pair("", "b", &pair), None);
        assert_eq!(transition_for_pair("a", "", &pair), None);
        assert_eq!(transition_for_pair("", "", &pair), None);
        assert_eq!(transition_for_pair("a", "b", &[]), None);
        // Not a no-match: tier 2 (A-out) inherits T735 side matching
        // (see the `transition_for_pair` docs and the `a->c` case in
        // `transition_for_pair_edge_fallback_is_a_out_before_b_in`),
        // so the a->b pair is still A's out-transition when the
        // queried B differs. A query touching neither side matches
        // nothing.
        assert_eq!(
            transition_for_pair("a", "zzz", &pair),
            Some(CutTransition::new(TransitionKind::Wipe, 0.75))
        );
        assert_eq!(transition_for_pair("zzz", "yyy", &pair), None);
    }

    // --- per-kind defaults table (T872) -------------------------------------

    #[test]
    fn kind_infos_cover_every_kind_exactly_once_in_all_order() {
        assert_eq!(TRANSITION_KIND_INFOS.len(), TransitionKind::ALL.len());
        assert_eq!(TRANSITION_KIND_INFOS.len(), 46);

        // Same order as `TransitionKind::ALL`.
        let table_kinds: Vec<TransitionKind> =
            TRANSITION_KIND_INFOS.iter().map(|info| info.kind).collect();
        let all_kinds: Vec<TransitionKind> = TransitionKind::ALL.iter().copied().collect();
        assert_eq!(table_kinds, all_kinds);

        // Exactly once each: unique in the table, and every kind present.
        use std::collections::HashSet;
        let seen: HashSet<TransitionKind> =
            TRANSITION_KIND_INFOS.iter().map(|info| info.kind).collect();
        assert_eq!(seen.len(), TRANSITION_KIND_INFOS.len(), "kinds unique");
        for kind in TransitionKind::ALL.iter().copied() {
            assert!(seen.contains(&kind), "{kind:?} present in table");
            assert_eq!(kind_info(kind).kind, kind, "{kind:?} lookup");
        }
    }

    #[test]
    fn kind_info_defaults_and_ranges_within_global_clamp() {
        for info in TRANSITION_KIND_INFOS {
            let kind = info.kind;
            for value in [info.default_duration_sec, info.min_duration_sec, info.max_duration_sec] {
                assert!(value.is_finite(), "{kind:?} finite value {value}");
                assert!(
                    (MIN_DURATION_SEC..=MAX_DURATION_SEC).contains(&value),
                    "{kind:?} value {value} within global {}..={}",
                    MIN_DURATION_SEC,
                    MAX_DURATION_SEC
                );
            }
            assert!(
                info.min_duration_sec < info.max_duration_sec,
                "{kind:?} min below max"
            );
            assert!(
                (info.min_duration_sec..=info.max_duration_sec)
                    .contains(&info.default_duration_sec),
                "{kind:?} default {} within [{}, {}]",
                info.default_duration_sec,
                info.min_duration_sec,
                info.max_duration_sec
            );
            assert_eq!(default_duration_for(kind), info.default_duration_sec, "{kind:?}");
            assert_eq!(info.display_name, kind.label(), "{kind:?} reuses label()");
        }

        // Crossfade keeps the global fallback exactly, so the per-kind
        // and global clamps agree for it on every sample.
        let crossfade = kind_info(TransitionKind::Crossfade);
        assert_eq!(crossfade.default_duration_sec, DEFAULT_DURATION_SEC);
        assert_eq!(crossfade.min_duration_sec, MIN_DURATION_SEC);
        assert_eq!(crossfade.max_duration_sec, MAX_DURATION_SEC);
        for sample in [
            -1.0,
            0.0,
            0.05,
            0.5,
            1.0,
            2.0,
            99.0,
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
        ] {
            assert_eq!(
                clamp_duration_for(TransitionKind::Crossfade, sample),
                clamp_duration_sec(sample),
                "crossfade sample {sample}"
            );
        }
    }

    #[test]
    fn kind_info_display_names_are_non_empty_and_unique() {
        use std::collections::BTreeSet;
        let mut names = BTreeSet::new();
        for info in TRANSITION_KIND_INFOS {
            assert!(
                !info.display_name.trim().is_empty(),
                "{:?} display name non-empty",
                info.kind
            );
            assert!(names.insert(info.display_name), "{:?} display name unique", info.kind);
        }
        assert_eq!(names.len(), TRANSITION_KIND_INFOS.len());
        assert_eq!(names.len(), TransitionKind::ALL.len());
    }

    #[test]
    fn clamp_duration_for_matrix_below_above_and_non_finite() {
        // Named sample kinds: the global-default kind, short punch-in
        // kinds, a raised-floor kind, and a plain standard kind.
        let samples = [
            TransitionKind::Crossfade,
            TransitionKind::Flash,
            TransitionKind::Glitch,
            TransitionKind::DipToBlack,
            TransitionKind::FilmBurn,
            TransitionKind::MorphCut,
            TransitionKind::Wipe,
        ];
        for kind in samples {
            let info = kind_info(kind);
            // Below the per-kind range -> its min; above -> its max.
            assert_eq!(clamp_duration_for(kind, 0.0), info.min_duration_sec, "{kind:?} below");
            assert_eq!(
                clamp_duration_for(kind, info.min_duration_sec - 1.0),
                info.min_duration_sec,
                "{kind:?} just below"
            );
            assert_eq!(clamp_duration_for(kind, 99.0), info.max_duration_sec, "{kind:?} above");
            assert_eq!(
                clamp_duration_for(kind, info.max_duration_sec + 1.0),
                info.max_duration_sec,
                "{kind:?} just above"
            );
            // Inside the range (default and midpoint) it is unchanged.
            assert_eq!(
                clamp_duration_for(kind, info.default_duration_sec),
                info.default_duration_sec,
                "{kind:?} default"
            );
            let midpoint = (info.min_duration_sec + info.max_duration_sec) / 2.0;
            assert_eq!(clamp_duration_for(kind, midpoint), midpoint, "{kind:?} midpoint");
            // Non-finite -> the kind's own default, never the global 1s
            // unless the kind's default happens to be 1s.
            for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
                assert_eq!(
                    clamp_duration_for(kind, bad),
                    info.default_duration_sec,
                    "{kind:?} non-finite {bad}"
                );
            }
            // Per-kind results always satisfy the global clamp too.
            for value in [0.0, 99.0, f64::NAN] {
                let clamped = clamp_duration_for(kind, value);
                assert_eq!(clamp_duration_sec(clamped), clamped, "{kind:?} value {value}");
            }
        }

        // Spot-check the differentiated rows literally.
        assert_eq!(clamp_duration_for(TransitionKind::Crossfade, 0.0), 0.1);
        assert_eq!(clamp_duration_for(TransitionKind::Crossfade, 99.0), 2.0);
        assert_eq!(clamp_duration_for(TransitionKind::Crossfade, f64::NAN), 1.0);
        assert_eq!(clamp_duration_for(TransitionKind::Flash, 0.0), 0.1);
        assert_eq!(clamp_duration_for(TransitionKind::Flash, 99.0), 1.0);
        assert_eq!(clamp_duration_for(TransitionKind::Flash, f64::NAN), 0.3);
        assert_eq!(clamp_duration_for(TransitionKind::Glitch, 99.0), 1.0);
        assert_eq!(clamp_duration_for(TransitionKind::Glitch, f64::NAN), 0.5);
        assert_eq!(clamp_duration_for(TransitionKind::DipToWhite, 99.0), 1.5);
        // FilmBurn's raised floor binds where the global 0.1 would not.
        assert_eq!(clamp_duration_for(TransitionKind::FilmBurn, 0.1), 0.25);
        assert_eq!(clamp_duration_for(TransitionKind::FilmBurn, f64::NAN), 1.5);
        assert_eq!(clamp_duration_for(TransitionKind::MorphCut, 0.0), 0.25);
        assert_eq!(clamp_duration_for(TransitionKind::MorphCut, f64::NAN), 1.5);

        // Exhaustively: every kind obeys its own row of the matrix.
        for info in TRANSITION_KIND_INFOS {
            let kind = info.kind;
            assert_eq!(clamp_duration_for(kind, 0.0), info.min_duration_sec, "{kind:?}");
            assert_eq!(clamp_duration_for(kind, 99.0), info.max_duration_sec, "{kind:?}");
            assert_eq!(
                clamp_duration_for(kind, f64::NAN),
                info.default_duration_sec,
                "{kind:?}"
            );
        }
    }

    #[test]
    fn new_with_default_uses_the_per_kind_default() {
        for kind in TransitionKind::ALL.iter().copied() {
            let cut = CutTransition::new_with_default(kind);
            assert_eq!(cut.kind, kind, "{kind:?}");
            assert_eq!(cut.duration_sec, default_duration_for(kind), "{kind:?}");
            assert_eq!(cut.duration_sec, kind_info(kind).default_duration_sec, "{kind:?}");
            assert!(
                (MIN_DURATION_SEC..=MAX_DURATION_SEC).contains(&cut.duration_sec),
                "{kind:?} within global range"
            );
        }

        // Crossfade: exactly the existing default; standard kinds agree
        // with `new(kind, 1.0)`; short/long kinds use their own default.
        assert_eq!(
            CutTransition::new_with_default(TransitionKind::Crossfade),
            CutTransition::default()
        );
        assert_eq!(
            CutTransition::new_with_default(TransitionKind::Wipe),
            CutTransition::new(TransitionKind::Wipe, 1.0)
        );
        assert_eq!(
            CutTransition::new_with_default(TransitionKind::Flash).duration_sec,
            0.3
        );
        assert_eq!(
            CutTransition::new_with_default(TransitionKind::Glitch).duration_sec,
            0.5
        );
        assert_eq!(
            CutTransition::new_with_default(TransitionKind::FilmBurn).duration_sec,
            1.5
        );
        assert_eq!(
            CutTransition::new_with_default(TransitionKind::MorphCut).duration_sec,
            1.5
        );
    }

    // --- kind-picker search filtering (T1074) ------------------------------

    fn kinds_of(infos: &[&'static TransitionKindInfo]) -> Vec<TransitionKind> {
        infos.iter().map(|info| info.kind).collect()
    }

    #[test]
    fn filter_transition_kinds_blank_query_returns_all_46_in_table_order() {
        let all_refs: Vec<&TransitionKindInfo> = TRANSITION_KIND_INFOS.iter().collect();
        let all_kinds: Vec<TransitionKind> = TransitionKind::ALL.iter().copied().collect();
        for blank in ["", "   ", " \t\n "] {
            let filtered = filter_transition_kinds(blank);
            assert_eq!(filtered.len(), 46, "blank {blank:?}");
            assert_eq!(filtered.len(), TRANSITION_KIND_INFOS.len(), "blank {blank:?}");
            // Same references (the static table), same order.
            assert_eq!(filtered, all_refs, "blank {blank:?}");
            assert_eq!(kinds_of(&filtered), all_kinds, "blank {blank:?}");
        }
    }

    #[test]
    fn filter_transition_kinds_wipe_subset_contains_wipe_kinds_in_table_order() {
        let filtered = filter_transition_kinds("wipe");
        let kinds = kinds_of(&filtered);

        // Subset property (not an exact list): the plain kind and every
        // *Wipe kind named in the table are present, non-wipe kinds are
        // not, and the result is a strict subset of the full table.
        for expected in [
            TransitionKind::Wipe,
            TransitionKind::RadialWipe,
            TransitionKind::BandWipe,
            TransitionKind::ClockWipe,
            TransitionKind::GradientWipe,
            TransitionKind::CheckerWipe,
            TransitionKind::WedgeWipe,
            TransitionKind::RandomWipe,
        ] {
            assert!(kinds.contains(&expected), "{expected:?} in {kinds:?}");
        }
        for excluded in [
            TransitionKind::Crossfade,
            TransitionKind::Slide,
            TransitionKind::Zoom,
            TransitionKind::MorphCut,
        ] {
            assert!(!kinds.contains(&excluded), "{excluded:?} filtered out");
        }
        assert!(!filtered.is_empty() && filtered.len() < TRANSITION_KIND_INFOS.len());

        // Every hit genuinely matches "wipe" on a searched name (display
        // name, label, wire or debug — all lowercased).
        for info in &filtered {
            assert!(
                info.display_name.to_lowercase().contains("wipe")
                    || info.kind.label().to_lowercase().contains("wipe")
                    || info.kind.as_str().to_lowercase().contains("wipe")
                    || format!("{:?}", info.kind).to_lowercase().contains("wipe"),
                "{:?} really matches",
                info.kind
            );
        }

        // Table order preserved (strictly increasing table positions),
        // and the references are the static entries: the first hit is
        // the table's own `Wipe` row (index 3, after Crossfade and the
        // two dips, none of which match).
        let positions: Vec<usize> = filtered
            .iter()
            .map(|info| {
                TRANSITION_KIND_INFOS
                    .iter()
                    .position(|candidate| candidate.kind == info.kind)
                    .expect("filtered kind is in the table")
            })
            .collect();
        assert!(positions.windows(2).all(|pair| pair[0] < pair[1]), "{positions:?}");
        assert!(std::ptr::eq(filtered[0], &TRANSITION_KIND_INFOS[3]));
        assert_eq!(filtered[0].kind, TransitionKind::Wipe);
    }

    #[test]
    fn filter_transition_kinds_is_trimmed_and_case_insensitive() {
        let lower = kinds_of(&filter_transition_kinds("wipe"));
        for variant in ["WIPE", "WiPe", "  wipe  ", "\tWIPE\n", " Wipe "] {
            assert_eq!(
                kinds_of(&filter_transition_kinds(variant)),
                lower,
                "query {variant:?}"
            );
        }

        // Case-insensitivity applies to the wire/debug spellings too,
        // and trimming to display-name queries with spaces.
        for query in ["dipToBlack", "DIPTOBLACK", "dip to black", "  Dip To Black  "] {
            assert_eq!(
                kinds_of(&filter_transition_kinds(query)),
                vec![TransitionKind::DipToBlack],
                "query {query:?}"
            );
        }
        assert_eq!(
            kinds_of(&filter_transition_kinds("FILMDISSOLVE")),
            vec![TransitionKind::FilmDissolve]
        );
        assert_eq!(
            kinds_of(&filter_transition_kinds("CrossFade")),
            vec![TransitionKind::Crossfade],
            "wire lowercased matches crossfade (unlike exact parsing)"
        );
    }

    #[test]
    fn filter_transition_kinds_matches_wire_and_debug_names_without_spaces() {
        // "diptoblack" is NOT a substring of the spaced display name, so
        // a hit can only come from the wire/debug name.
        assert!(!"Dip to Black".to_lowercase().contains("diptoblack"));
        assert_eq!(
            kinds_of(&filter_transition_kinds("diptoblack")),
            vec![TransitionKind::DipToBlack]
        );
        assert!(!"Radial Wipe".to_lowercase().contains("radialwipe"));
        assert_eq!(
            kinds_of(&filter_transition_kinds("radialwipe")),
            vec![TransitionKind::RadialWipe]
        );
        assert_eq!(
            kinds_of(&filter_transition_kinds("additivedissolve")),
            vec![TransitionKind::AdditiveDissolve]
        );
        // A spaced display query matches the spaced names instead.
        assert_eq!(
            kinds_of(&filter_transition_kinds("dip to")),
            vec![TransitionKind::DipToBlack, TransitionKind::DipToWhite]
        );
    }

    #[test]
    fn filter_transition_kinds_no_match_is_empty() {
        for query in ["zzzqqq", "no-such-transition", "wipewipewipe"] {
            assert!(filter_transition_kinds(query).is_empty(), "query {query:?}");
        }
    }

    #[test]
    fn transitions_state_query_defaults_blank_and_filters_kinds() {
        let mut state = TransitionsState::new();
        assert_eq!(state.query, "", "default query is blank");
        assert_eq!(state.filtered_kinds().len(), 46);
        assert_eq!(state.filtered_transition_kinds().len(), TRANSITION_KIND_INFOS.len());
        assert!(state.is_empty(), "reading the filtered kinds inserts nothing");

        state.query = "wipe".to_string();
        let filtered = state.filtered_kinds();
        assert!(!filtered.is_empty() && filtered.len() < 46);
        assert!(filtered.iter().any(|info| info.kind == TransitionKind::Wipe));
        assert!(filtered
            .iter()
            .all(|info| info.display_name.to_lowercase().contains("wipe")
                || info.kind.as_str().to_lowercase().contains("wipe")));
        // The method alias agrees with the primary method and with the
        // free function over the same text.
        assert_eq!(kinds_of(&state.filtered_transition_kinds()), kinds_of(&filtered));
        assert_eq!(
            kinds_of(&filtered),
            kinds_of(&filter_transition_kinds("wipe"))
        );

        // Stored verbatim; the filter trims/cases, so the hits are the
        // same, and setting the query never touches the stored cuts.
        state.set_query("  WIPE ");
        assert_eq!(state.query, "  WIPE ");
        assert_eq!(kinds_of(&state.filtered_kinds()), kinds_of(&filtered));
        assert!(state.is_empty(), "query edits never materialise cuts");

        state.query.clear();
        assert_eq!(state.filtered_kinds().len(), 46, "blank again shows all kinds");
    }

    // --- track transitions write-back / read-back (T986) -------------------

    /// Minimal `model::Clip` with the given id (other fields inert here):
    /// built from the same minimal JSON fixture as `model::test_clip`
    /// because spelling out every `model::Clip` field would swamp the
    /// transition tests — only `id` is read by the T986 helpers.
    fn model_clip_with_id(id: &str) -> crate::model::Clip {
        let mut clip: crate::model::Clip = serde_json::from_str(
            r#"{"id":"clip-test","mediaId":"media-test","trackId":"track-test","startTime":0,"duration":0,"inPoint":0,"outPoint":0,"transform":{"position":{"x":0.5,"y":0.5},"scale":{"x":1,"y":1},"rotation":0,"anchor":{"x":0.5,"y":0.5},"opacity":1}}"#,
        )
        .expect("minimal clip JSON must parse");
        clip.id = id.to_string();
        clip
    }

    /// `model::Track` with clips `clip_ids` (in order) and the given
    /// stored transitions — the track-side counterpart of the
    /// `model_transition` helper above.
    fn track_with_clip_ids(
        clip_ids: &[&str],
        transitions: Vec<crate::model::Transition>,
    ) -> crate::model::Track {
        crate::model::Track {
            id: "track-test".to_string(),
            track_type: crate::model::TrackType::Video,
            mode: None,
            role: None,
            name: "Track test".to_string(),
            clips: clip_ids.iter().map(|&id| model_clip_with_id(id)).collect(),
            transitions,
            locked: false,
            hidden: false,
            muted: false,
            solo: false,
            sync_lock: None,
            solo_safe: None,
            group_id: None,
            audio_rack: None,
            plugin_rack: None,
            output: None,
            automation: None,
            automation_mode: None,
            sends: None,
            surround_pan: None,
            extra: std::collections::BTreeMap::new(),
        }
    }

    #[test]
    fn apply_transitions_to_track_then_from_roundtrips_known_kinds() {
        let mut track = track_with_clip_ids(&["a", "b", "c"], Vec::new());
        let cuts = vec![
            CutTransition::new(TransitionKind::Wipe, 0.75),
            CutTransition::new(TransitionKind::Crossfade, 1.0),
        ];
        apply_transitions_to_track(&mut track, &cuts);

        // Same mapping as TransitionsState::to_models: cut i joins clips
        // i and i + 1 with the deterministic id "transition-{i}".
        assert_eq!(track.transitions.len(), 2);
        assert_eq!(track.transitions[0].id, "transition-0");
        assert_eq!(track.transitions[0].clip_a_id, "a");
        assert_eq!(track.transitions[0].clip_b_id.as_deref(), Some("b"));
        assert_eq!(track.transitions[0].edge, None);
        assert_eq!(track.transitions[0].transition_type, "wipe");
        assert_eq!(track.transitions[0].duration, 0.75);
        assert_eq!(track.transitions[1].id, "transition-1");
        assert_eq!(track.transitions[1].clip_a_id, "b");
        assert_eq!(track.transitions[1].clip_b_id.as_deref(), Some("c"));
        assert_eq!(track.transitions[1].edge, None);
        assert_eq!(track.transitions[1].transition_type, "crossfade");
        assert_eq!(track.transitions[1].duration, 1.0);
        assert!(
            track
                .transitions
                .iter()
                .all(|transition| transition.params.is_empty() && transition.extra.is_empty())
        );

        assert_eq!(transitions_from_track(&track), cuts);
    }

    #[test]
    fn apply_transitions_to_track_sanitizes_durations_and_touches_only_transitions() {
        let mut track = track_with_clip_ids(&["a", "b"], Vec::new());
        let raw = CutTransition {
            kind: TransitionKind::Zoom,
            duration_sec: 99.0,
            alignment: TransitionAlignment::Center,
            params: BTreeMap::new(),
        };
        apply_transitions_to_track(&mut track, &[raw]);

        // Duration clamped on the copy that reaches the model (via the
        // to_models/to_model path); the read-back agrees.
        assert_eq!(track.transitions.len(), 1);
        assert_eq!(track.transitions[0].duration, MAX_DURATION_SEC);
        assert_eq!(
            transitions_from_track(&track),
            vec![CutTransition::new(TransitionKind::Zoom, MAX_DURATION_SEC)]
        );

        // Only `transitions` changed: id/name and the clips (ids and
        // order, read for the mapping) are untouched.
        assert_eq!(track.id, "track-test");
        assert_eq!(track.name, "Track test");
        let clip_ids: Vec<&str> = track.clips.iter().map(|clip| clip.id.as_str()).collect();
        assert_eq!(clip_ids, vec!["a", "b"]);
        assert_eq!(track.clips.len(), 2);
    }

    #[test]
    fn sync_track_transitions_is_replace_all_and_drops_unknown_kinds() {
        let mut track = track_with_clip_ids(
            &["a", "b", "c"],
            vec![
                model_transition("stale-known", "a", Some("b"), None, "zoom", 0.5),
                model_transition("stale-unknown", "a", Some("b"), None, "dissolve", 1.0),
                model_transition("stale-edge", "c", None, Some("out"), "glitch", 1.25),
            ],
        );

        // Read-back first: known kinds only, stored order, the unknown
        // ("dissolve" is not a core type) entry filtered out.
        assert_eq!(
            transitions_from_track(&track),
            vec![
                CutTransition::new(TransitionKind::Zoom, 0.5),
                CutTransition::new(TransitionKind::Glitch, 1.25),
            ]
        );

        // Replace-all: stale known, unknown and edge entries are all
        // gone; only the supplied cut remains, with a fresh id.
        let written = sync_track_transitions(
            &mut track,
            &[CutTransition::new(TransitionKind::Wipe, 0.75)],
        );
        assert_eq!(written, 1);
        assert_eq!(track.transitions.len(), 1);
        assert_eq!(track.transitions[0].id, "transition-0");
        assert_eq!(track.transitions[0].transition_type, "wipe");
        assert_eq!(
            transitions_from_track(&track),
            vec![CutTransition::new(TransitionKind::Wipe, 0.75)]
        );

        // Documented data-loss caveat, count behaviour: an unknown-kind
        // entry does not survive a from -> sync read-modify-write cycle.
        let mut track = track_with_clip_ids(
            &["a", "b"],
            vec![
                model_transition("bad", "a", Some("b"), None, "nope", 1.0),
                model_transition("good", "a", Some("b"), None, "crossfade", 1.0),
            ],
        );
        let read_back = transitions_from_track(&track);
        assert_eq!(
            read_back,
            vec![CutTransition::new(TransitionKind::Crossfade, 1.0)]
        );
        assert_eq!(sync_track_transitions(&mut track, &read_back), 1);
        assert_eq!(track.transitions.len(), 1);
        assert_eq!(track.transitions[0].transition_type, "crossfade");
        assert!(track.transitions.iter().all(|transition| transition.id != "bad"));
    }

    #[test]
    fn empty_cuts_clear_track_transitions() {
        let mut track = track_with_clip_ids(
            &["a", "b"],
            vec![model_transition("t", "a", Some("b"), None, "wipe", 0.75)],
        );
        assert_eq!(sync_track_transitions(&mut track, &[]), 0);
        assert!(track.transitions.is_empty());
        assert!(transitions_from_track(&track).is_empty());

        track
            .transitions
            .push(model_transition("t2", "a", Some("b"), None, "zoom", 0.5));
        apply_transitions_to_track(&mut track, &[]);
        assert!(track.transitions.is_empty(), "apply with no cuts clears too");
    }

    #[test]
    fn sync_track_transitions_count_is_capped_by_clip_pairs() {
        let cuts = vec![
            CutTransition::new(TransitionKind::Wipe, 0.5),
            CutTransition::new(TransitionKind::Zoom, 0.5),
            CutTransition::new(TransitionKind::Glitch, 0.5),
        ];

        // Two clips = one pair: only the first cut is writable, the
        // rest have no following clip (to_models skipping inherited).
        let mut track = track_with_clip_ids(&["a", "b"], Vec::new());
        assert_eq!(sync_track_transitions(&mut track, &cuts), 1);
        assert_eq!(transitions_from_track(&track), vec![cuts[0].clone()]);

        // Fewer than two clips: nothing writable, and replace-all still
        // clears whatever was stored (incl. edge transitions).
        let mut single = track_with_clip_ids(
            &["only"],
            vec![model_transition("x", "only", None, Some("out"), "wipe", 1.0)],
        );
        assert_eq!(sync_track_transitions(&mut single, &cuts), 0);
        assert!(single.transitions.is_empty());

        let mut no_clips = track_with_clip_ids(
            &[],
            vec![model_transition("y", "a", Some("b"), None, "wipe", 1.0)],
        );
        assert_eq!(sync_track_transitions(&mut no_clips, &cuts), 0);
        assert!(no_clips.transitions.is_empty());
        assert!(transitions_from_track(&no_clips).is_empty());
    }

    // --- indexed transition cuts (T1307) -----------------------------------
    //
    // `model::Clip` has no transition fields and `model::Timeline` no
    // transitions vec, so these apply/read on `Track.transitions`
    // (cut index i = pair between clips i and i + 1).

    /// `model::Timeline` holding exactly `tracks` (other fields inert).
    fn timeline_with_tracks(
        tracks: Vec<crate::model::Track>,
    ) -> crate::model::Timeline {
        crate::model::Timeline {
            tracks,
            subtitles: Vec::new(),
            duration: 0.0,
            markers: Vec::new(),
            beat_markers: None,
            beat_analysis: None,
            background_fill_mode: None,
            layout_background_color: None,
            master_audio_rack: None,
            master_plugin_rack: None,
            audio_buses: None,
            mixer_snapshots: None,
            extra: std::collections::BTreeMap::new(),
        }
    }

    #[test]
    fn apply_transition_cuts_to_track_roundtrips_via_from_track() {
        let mut track = track_with_clip_ids(&["a", "b", "c"], Vec::new());
        let cuts = vec![
            (0, TransitionKind::Wipe, 0.75, TransitionAlignment::Start),
            (1, TransitionKind::Crossfade, 1.0, TransitionAlignment::Center),
        ];
        assert_eq!(apply_transition_cuts_to_track(&mut track, &cuts), 2);

        // Written as pair transitions on clips i / i + 1: wire kind,
        // clamped duration, deterministic id, no edge. T2423:
        // Start lands in `params.alignment`; Center leaves `params`
        // empty (the pre-T2413 golden spelling).
        assert_eq!(track.transitions.len(), 2);
        assert_eq!(track.transitions[0].id, "transition-0");
        assert_eq!(track.transitions[0].clip_a_id, "a");
        assert_eq!(track.transitions[0].clip_b_id.as_deref(), Some("b"));
        assert_eq!(track.transitions[0].edge, None);
        assert_eq!(track.transitions[0].transition_type, "wipe");
        assert_eq!(track.transitions[0].duration, 0.75);
        assert_eq!(track.transitions[1].clip_a_id, "b");
        assert_eq!(track.transitions[1].clip_b_id.as_deref(), Some("c"));
        assert_eq!(track.transitions[1].transition_type, "crossfade");
        assert_eq!(track.transitions[1].duration, 1.0);
        assert_eq!(
            track.transitions[0].params.get("alignment"),
            Some(&serde_json::Value::String("start".to_string())),
            "Start alignment persisted as params.alignment (T2423)"
        );
        assert_eq!(track.transitions[0].alignment(), TransitionAlignment::Start);
        assert!(
            track.transitions[1].params.is_empty(),
            "Center roundtrip leaves params empty (golden preserved)"
        );
        assert_eq!(track.transitions[1].alignment(), TransitionAlignment::Center);

        assert_eq!(transition_cuts_from_track(&track), cuts);
    }

    #[test]
    fn apply_transition_cuts_to_track_skips_oob_and_last_clip() {
        let mut track = track_with_clip_ids(&["a", "b"], Vec::new());
        // Only cut 0 has a following clip: 1 is the last clip, and
        // 99 / usize::MAX are out of bounds (checked_add must not
        // overflow). Skipped entries are not counted.
        let applied = apply_transition_cuts_to_track(
            &mut track,
            &[
                (0, TransitionKind::Wipe, 0.5, TransitionAlignment::Center),
                (1, TransitionKind::Zoom, 0.5, TransitionAlignment::Center),
                (99, TransitionKind::Glitch, 0.5, TransitionAlignment::Center),
                (usize::MAX, TransitionKind::Flash, 0.5, TransitionAlignment::Center),
            ],
        );
        assert_eq!(applied, 1);
        assert_eq!(track.transitions.len(), 1);
        assert_eq!(
            transition_cuts_from_track(&track),
            vec![(0, TransitionKind::Wipe, 0.5, TransitionAlignment::Center)]
        );

        // Single-clip and empty tracks have no cuts at all.
        let mut single = track_with_clip_ids(&["only"], Vec::new());
        assert_eq!(
            apply_transition_cuts_to_track(
                &mut single,
                &[(0, TransitionKind::Wipe, 0.5, TransitionAlignment::Center)]
            ),
            0
        );
        assert!(single.transitions.is_empty());
        let mut no_clips = track_with_clip_ids(&[], Vec::new());
        assert_eq!(
            apply_transition_cuts_to_track(
                &mut no_clips,
                &[(0, TransitionKind::Wipe, 0.5, TransitionAlignment::Center)]
            ),
            0
        );
    }

    #[test]
    fn apply_transition_cuts_to_track_clamps_duration_per_kind() {
        // Flash range is 0.1..=1.0 (default 0.3), narrower than the
        // global panel range, so clamping is the per-kind one.
        let mut track = track_with_clip_ids(&["a", "b", "c"], Vec::new());
        assert_eq!(
            apply_transition_cuts_to_track(
                &mut track,
                &[
                    (0, TransitionKind::Flash, 99.0, TransitionAlignment::Center),
                    (1, TransitionKind::Flash, 0.0, TransitionAlignment::Center),
                ],
            ),
            2
        );
        assert_eq!(track.transitions[0].transition_type, "flash");
        assert_eq!(track.transitions[0].duration, 1.0, "clamped to Flash max");
        assert_eq!(track.transitions[1].duration, 0.1, "clamped to Flash min");
        assert_eq!(
            transition_cuts_from_track(&track),
            vec![
                (0, TransitionKind::Flash, 1.0, TransitionAlignment::Center),
                (1, TransitionKind::Flash, 0.1, TransitionAlignment::Center),
            ]
        );

        // Non-finite falls back to the kind's own default (0.3 for
        // Flash), upserting the existing cut-0 entry in place.
        assert_eq!(
            apply_transition_cuts_to_track(
                &mut track,
                &[(0, TransitionKind::Flash, f64::NAN, TransitionAlignment::Center)]
            ),
            1
        );
        assert_eq!(track.transitions.len(), 2, "upsert, not append");
        assert_eq!(track.transitions[0].duration, 0.3);
    }

    #[test]
    fn apply_transition_cuts_to_track_upserts_and_preserves_other_entries() {
        let mut existing =
            model_transition("keep-me", "a", Some("b"), None, "crossfade", 1.0);
        existing.params.insert(
            "direction".to_string(),
            serde_json::Value::String("left".to_string()),
        );
        let mut track = track_with_clip_ids(
            &["a", "b", "c"],
            vec![
                existing,
                model_transition("edge-c", "c", None, Some("out"), "glitch", 1.25),
            ],
        );

        // Upsert cut 0: kind/duration change in place; id, other
        // params and the unrelated edge entry survive (unlike T986
        // replace-all). T2423: the quadruple's alignment is explicit
        // panel state — Start writes `params.alignment` alongside the
        // preserved `direction`, a later Center upsert removes it.
        assert_eq!(
            apply_transition_cuts_to_track(
                &mut track,
                &[(0, TransitionKind::Wipe, 0.75, TransitionAlignment::Start)],
            ),
            1
        );
        assert_eq!(track.transitions.len(), 2);
        assert_eq!(track.transitions[0].id, "keep-me");
        assert_eq!(track.transitions[0].transition_type, "wipe");
        assert_eq!(track.transitions[0].duration, 0.75);
        assert_eq!(
            track.transitions[0].params.get("direction"),
            Some(&serde_json::Value::String("left".to_string()))
        );
        assert_eq!(
            track.transitions[0].params.get("alignment"),
            Some(&serde_json::Value::String("start".to_string())),
            "Start upsert writes params.alignment, preserving other params"
        );
        assert_eq!(track.transitions[1].id, "edge-c");

        assert_eq!(
            apply_transition_cuts_to_track(
                &mut track,
                &[(0, TransitionKind::Wipe, 0.75, TransitionAlignment::Center)],
            ),
            1
        );
        assert_eq!(
            track.transitions[0].alignment(),
            TransitionAlignment::Center,
            "Center upsert removes params.alignment"
        );
        assert_eq!(
            track.transitions[0].params.get("direction"),
            Some(&serde_json::Value::String("left".to_string())),
            "other params still preserved after Center upsert"
        );

        // Empty cuts change nothing (no replace-all clearing).
        assert_eq!(apply_transition_cuts_to_track(&mut track, &[]), 0);
        assert_eq!(track.transitions.len(), 2);
    }

    #[test]
    fn transition_cuts_from_track_skips_unknown_wire_and_edge_entries() {
        // T2423: the known cut-0 entry carries `params.alignment`
        // "end", which the read-back must surface (not reset Center);
        // the cut-1 entry has no key and reads Center.
        let mut good = model_transition("good", "a", Some("b"), None, "zoom", 0.5);
        good.set_alignment(TransitionAlignment::End);
        let track = track_with_clip_ids(
            &["a", "b", "c"],
            vec![
                // Unknown wire ("dissolve" is not a core type): skipped,
                // not coerced, and not blocking the known entry below.
                model_transition("bad", "a", Some("b"), None, "dissolve", 1.0),
                good,
                model_transition("pair-bc", "b", Some("c"), None, "crossfade", 1.0),
                // Edge entry: not a pair cut, ignored here.
                model_transition("edge-c", "c", None, Some("out"), "wipe", 1.25),
            ],
        );
        assert_eq!(
            transition_cuts_from_track(&track),
            vec![
                (0, TransitionKind::Zoom, 0.5, TransitionAlignment::End),
                (1, TransitionKind::Crossfade, 1.0, TransitionAlignment::Center),
            ]
        );
    }

    #[test]
    fn apply_transition_cuts_to_timeline_targets_first_track_only() {
        // No tracks: nothing applied, nothing read.
        let mut empty = timeline_with_tracks(Vec::new());
        assert_eq!(
            apply_transition_cuts_to_timeline(
                &mut empty,
                &[(0, TransitionKind::Wipe, 0.75, TransitionAlignment::Center)],
            ),
            0
        );
        assert!(transition_cuts_from_timeline(&empty).is_empty());

        // First track only: the second track is untouched, and the
        // timeline read-back is the first track's inverse.
        let mut timeline = timeline_with_tracks(vec![
            track_with_clip_ids(&["a", "b", "c"], Vec::new()),
            track_with_clip_ids(&["x", "y"], Vec::new()),
        ]);
        assert_eq!(
            apply_transition_cuts_to_timeline(
                &mut timeline,
                &[(0, TransitionKind::Wipe, 0.75, TransitionAlignment::Center)],
            ),
            1
        );
        assert_eq!(timeline.tracks[0].transitions.len(), 1);
        assert!(timeline.tracks[1].transitions.is_empty());
        assert_eq!(
            transition_cuts_from_timeline(&timeline),
            vec![(0, TransitionKind::Wipe, 0.75, TransitionAlignment::Center)]
        );
    }

    // --- state seeding from indexed cuts (T1984) ---------------------------

    #[test]
    fn seed_transitions_state_empty_is_a_default_state() {
        let state = seed_transitions_state(&[]);
        assert_eq!(state, TransitionsState::default());
        assert_eq!(state.len(), 0);
        assert!(state.is_empty());
        assert_eq!(state.selected_cut, 0, "no cuts -> cut 0 selected");
        assert_eq!(state.get(0), None);
        assert_eq!(state.track_name, None);
        assert_eq!(state.query, "");
    }

    #[test]
    fn seed_transitions_state_inserts_all_and_selects_first_key() {
        let wipe = CutTransition::new(TransitionKind::Wipe, 0.75);
        let zoom = CutTransition::new(TransitionKind::Zoom, 1.25);
        // Unsorted input on purpose: "first key" is the smallest cut
        // index (BTreeMap order), not the first input entry.
        let state = seed_transitions_state(&[(5, zoom.clone()), (2, wipe.clone())]);
        assert_eq!(state.len(), 2);
        assert_eq!(state.get(2), Some(wipe.clone()));
        assert_eq!(state.get(5), Some(zoom));
        assert_eq!(state.get(0), None, "no materialised defaults");
        assert_eq!(state.selected_cut, 2, "first (smallest) key selected");
        assert_eq!(state.selected(), wipe);
        assert_eq!(state.track_name, None, "seed starts from default");
        assert_eq!(state.query, "");
    }

    #[test]
    fn seed_transitions_state_sanitises_and_last_duplicate_wins() {
        // Raw struct literals bypass CutTransition::new's clamp, so
        // seeding (via set_cut) must sanitise: 99s -> global max,
        // NaN -> the 1s default; a repeated index keeps the last entry.
        let raw = CutTransition {
            kind: TransitionKind::Glitch,
            duration_sec: 99.0,
            alignment: TransitionAlignment::Center,
            params: BTreeMap::new(),
        };
        let last = CutTransition {
            kind: TransitionKind::Zoom,
            duration_sec: f64::NAN,
            alignment: TransitionAlignment::Center,
            params: BTreeMap::new(),
        };
        let state = seed_transitions_state(&[(1, raw.clone()), (1, last), (3, raw)]);
        assert_eq!(state.len(), 2, "duplicate index collapses");
        assert_eq!(
            state.get(1),
            Some(CutTransition::new(TransitionKind::Zoom, f64::NAN)),
            "last duplicate wins, sanitised to 1s"
        );
        assert_eq!(
            state.get(3),
            Some(CutTransition::new(TransitionKind::Glitch, 99.0)),
            "sanitised to the global 2s max"
        );
        assert_eq!(state.selected_cut, 1);
    }

    #[test]
    fn load_cuts_into_state_replaces_map_and_preserves_selection_and_panel_fields() {
        let mut state = TransitionsState::default();
        state.set_cut(0, CutTransition::new(TransitionKind::Zoom, 1.5));
        state.set_cut(7, CutTransition::new(TransitionKind::Glitch, 0.5));
        state.selected_cut = 7;
        state.track_name = Some("V2".to_string());
        state.set_query("wi");

        let flash = CutTransition::new(TransitionKind::Flash, 0.3);
        let wipe = CutTransition::new(TransitionKind::Wipe, 0.75);
        load_cuts_into_state(&mut state, &[(7, flash.clone()), (1, wipe.clone())]);

        assert_eq!(state.len(), 2);
        assert_eq!(state.get(0), None, "stale cuts replaced, not merged");
        assert_eq!(state.get(7), Some(flash));
        assert_eq!(state.get(1), Some(wipe));
        assert_eq!(state.selected_cut, 7, "still present -> preserved");
        assert_eq!(
            state.track_name.as_deref(),
            Some("V2"),
            "panel fields untouched"
        );
        assert_eq!(state.query, "wi", "panel fields untouched");
    }

    #[test]
    fn load_cuts_into_state_falls_back_to_first_key_then_zero() {
        let mut state = TransitionsState::default();
        state.set_cut(4, CutTransition::default());
        state.selected_cut = 4;

        // Selected cut absent from the new map -> first (smallest) key.
        load_cuts_into_state(
            &mut state,
            &[
                (6, CutTransition::new(TransitionKind::Zoom, 1.0)),
                (2, CutTransition::new(TransitionKind::Wipe, 0.5)),
            ],
        );
        assert_eq!(state.len(), 2);
        assert_eq!(state.get(4), None);
        assert_eq!(state.selected_cut, 2, "first key of the new map");

        // Empty load clears the map and resets the selection to 0.
        load_cuts_into_state(&mut state, &[]);
        assert_eq!(state.len(), 0);
        assert!(state.is_empty());
        assert_eq!(state.get(2), None);
        assert_eq!(state.selected_cut, 0);
    }

    #[test]
    fn track_cut_seed_and_load_roundtrip_the_bridge_quadruples() {
        // Write a track through the T1307 bridge, read its
        // quadruples back, and seed straight from them: per-kind
        // clamping from the bridge (Flash 99s -> its 1s max) survives
        // seeding, which a plain CutTransition::new conversion would
        // not, and alignment survives too (T2423: Start on cut 0 is
        // seeded as Start, not reset to Center).
        let mut track = track_with_clip_ids(&["a", "b", "c"], Vec::new());
        assert_eq!(
            apply_transition_cuts_to_track(
                &mut track,
                &[
                    (0, TransitionKind::Wipe, 0.75, TransitionAlignment::Start),
                    (1, TransitionKind::Flash, 99.0, TransitionAlignment::Center),
                ],
            ),
            2
        );
        let quadruples = transition_cuts_from_track(&track);
        assert_eq!(
            quadruples,
            vec![
                (0, TransitionKind::Wipe, 0.75, TransitionAlignment::Start),
                (1, TransitionKind::Flash, 1.0, TransitionAlignment::Center),
            ]
        );

        let state = seed_transitions_state_from_track_cuts(&quadruples);
        assert_eq!(state.len(), 2);
        assert_eq!(
            state.get(0),
            Some(CutTransition::new_with_alignment(
                TransitionKind::Wipe,
                0.75,
                TransitionAlignment::Start,
            )),
            "seeded alignment is the model's Start, not Center (T2423)"
        );
        assert_eq!(
            state.get(1),
            Some(CutTransition {
                kind: TransitionKind::Flash,
                duration_sec: 1.0,
                alignment: TransitionAlignment::Center,
                params: BTreeMap::new(),
            }),
            "per-kind max preserved, not the global clamp"
        );
        assert_eq!(state.selected_cut, 0);

        // Load form: replaces an existing map with the same
        // selection fallback (selected 5 absent -> first key 0), and
        // non-finite durations take the kind's own default.
        let mut loaded = seed_transitions_state(&[(
            5,
            CutTransition::new(TransitionKind::Zoom, 1.0),
        )]);
        loaded.selected_cut = 5;
        load_track_cuts_into_state(
            &mut loaded,
            &[
                (1, TransitionKind::Flash, f64::NAN, TransitionAlignment::End),
                (0, TransitionKind::Wipe, 0.75, TransitionAlignment::Center),
            ],
        );
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded.get(5), None, "replaced, not merged");
        assert_eq!(
            loaded.get(1),
            Some(CutTransition {
                kind: TransitionKind::Flash,
                duration_sec: 0.3,
                alignment: TransitionAlignment::End,
                params: BTreeMap::new(),
            }),
            "Flash default on non-finite input; End alignment carried (T2423)"
        );
        assert_eq!(loaded.selected_cut, 0, "first key of the new map");

        // Empty bridge-style load clears and selects cut 0.
        load_track_cuts_into_state(&mut loaded, &[]);
        assert!(loaded.is_empty());
        assert_eq!(loaded.selected_cut, 0);
    }

    // --- per-kind clamp + global presets (T1743) ---------------------------

    #[test]
    fn clamp_transition_duration_uses_each_kinds_own_range() {
        // (kind, input, expected): ranges from TRANSITION_KIND_INFOS.
        // Full global range: Crossfade 0.1..=2.0, default 1.0.
        assert_eq!(clamp_transition_duration(TransitionKind::Crossfade, 99.0), 2.0);
        assert_eq!(clamp_transition_duration(TransitionKind::Crossfade, -1.0), 0.1);
        assert_eq!(clamp_transition_duration(TransitionKind::Crossfade, f64::NAN), 1.0);
        assert_eq!(clamp_transition_duration(TransitionKind::Crossfade, 0.75), 0.75);
        // Narrow caps: Flash/Glitch 0.1..=1.0 (defaults 0.3/0.5).
        assert_eq!(clamp_transition_duration(TransitionKind::Flash, 99.0), 1.0);
        assert_eq!(clamp_transition_duration(TransitionKind::Flash, 0.0), 0.1);
        assert_eq!(clamp_transition_duration(TransitionKind::Flash, f64::NAN), 0.3);
        assert_eq!(clamp_transition_duration(TransitionKind::Glitch, 99.0), 1.0);
        assert_eq!(clamp_transition_duration(TransitionKind::Glitch, f64::INFINITY), 0.5);
        // 1.5s caps: DipToWhite / WhipPan / Pixelate.
        assert_eq!(clamp_transition_duration(TransitionKind::DipToWhite, 99.0), 1.5);
        assert_eq!(clamp_transition_duration(TransitionKind::WhipPan, 99.0), 1.5);
        assert_eq!(clamp_transition_duration(TransitionKind::Pixelate, 2.0), 1.5);
        // Raised floors: FilmBurn / MorphCut 0.25..=2.0 (default 1.5).
        assert_eq!(clamp_transition_duration(TransitionKind::FilmBurn, 0.0), 0.25);
        assert_eq!(clamp_transition_duration(TransitionKind::FilmBurn, 99.0), 2.0);
        assert_eq!(clamp_transition_duration(TransitionKind::FilmBurn, f64::NAN), 1.5);
        assert_eq!(clamp_transition_duration(TransitionKind::MorphCut, 0.1), 0.25);
        assert_eq!(clamp_transition_duration(TransitionKind::MorphCut, f64::NAN), 1.5);

        // Wire-string form: known kinds clamp per-kind; unknown
        // ("dissolve" is not a core type) falls back to the global
        // range/default.
        assert_eq!(clamp_transition_duration_for_wire_str("flash", 99.0), 1.0);
        assert_eq!(clamp_transition_duration_for_wire_str(" filmBurn ", 0.0), 0.25);
        assert_eq!(clamp_transition_duration_for_wire_str("dissolve", 99.0), 2.0);
        assert_eq!(clamp_transition_duration_for_wire_str("dissolve", f64::NAN), 1.0);
        assert_eq!(clamp_transition_duration_for_wire_str("", 0.0), 0.1);
    }

    #[test]
    fn sanitize_preset_trims_clamps_and_falls_back() {
        let mut preset = TransitionPreset {
            name: "  Punch  ".to_string(),
            kind: " flash ".to_string(),
            duration_sec: 99.0,
            alignment: None,
            params: BTreeMap::new(),
        };
        sanitize_preset(&mut preset);
        assert_eq!(preset.name, "Punch");
        assert_eq!(preset.kind, "flash");
        assert_eq!(preset.duration_sec, 1.0, "clamped to Flash max");

        // Unknown kind -> crossfade fallback; blank name -> its label;
        // non-finite duration -> that kind's default.
        let mut fallback = TransitionPreset {
            name: "   ".to_string(),
            kind: "dissolve".to_string(),
            duration_sec: f64::NAN,
            alignment: None,
            params: BTreeMap::new(),
        };
        fallback.sanitize();
        assert_eq!(fallback.kind, "crossfade");
        assert_eq!(fallback.name, "Crossfade");
        assert_eq!(fallback.duration_sec, 1.0);
        assert_eq!(fallback.parsed_kind(), Some(TransitionKind::Crossfade));

        // Raised floor applies through the preset too. A
        // `new`-built preset carries no alignment/params (T2877),
        // so it still applies Center + empty params — the
        // pre-T2877 defaults, unchanged.
        let film = TransitionPreset::new("Slow burn", TransitionKind::FilmBurn, 0.0);
        assert_eq!(film.kind, "filmBurn");
        assert_eq!(film.duration_sec, 0.25);
        assert_eq!(
            film.to_cut_transition(),
            CutTransition {
                kind: TransitionKind::FilmBurn,
                duration_sec: 0.25,
                alignment: TransitionAlignment::Center,
                params: BTreeMap::new(),
            }
        );
    }

    #[test]
    fn apply_preset_to_state_sets_kind_and_per_kind_clamped_duration() {
        let preset = TransitionPreset {
            name: "Punch".to_string(),
            kind: "flash".to_string(),
            duration_sec: 99.0,
            alignment: None,
            params: BTreeMap::new(),
        };
        let mut state = TransitionsState::new();
        apply_preset_to_state(&mut state, &preset);
        assert_eq!(state.len(), 1, "selected cut inserted");
        assert_eq!(state.selected().kind, TransitionKind::Flash);
        assert_eq!(state.selected().duration_sec, 1.0, "Flash max, not global 2s");
        // The preset itself is not mutated by applying.
        assert_eq!(preset.duration_sec, 99.0);

        // Only the selected cut changes.
        let mut state = TransitionsState::new();
        state.sync_cut_count(2);
        state.set_cut(1, CutTransition::new(TransitionKind::Wipe, 0.5));
        state.selected_cut = 0;
        state.apply_transition_preset(&TransitionPreset::new(
            "Burn",
            TransitionKind::FilmBurn,
            f64::NAN,
        ));
        assert_eq!(state.selected().kind, TransitionKind::FilmBurn);
        assert_eq!(state.selected().duration_sec, 1.5, "FilmBurn default");
        assert_eq!(
            state.get(1),
            Some(CutTransition::new(TransitionKind::Wipe, 0.5)),
            "other cuts untouched"
        );
    }

    #[test]
    fn preset_apply_carries_alignment_and_directional_params_into_model_pair() {
        // T2877 (MIGRATION 3.6.4): web presets carry `params`
        // (incl. the alignment inside it), so applying one that
        // carries alignment + directional params writes both onto
        // the selected cut — replacing its stale alignment/params
        // wholesale, as web `buildTransitionAtCut` clones the
        // preset's params onto the new transition — and they
        // round-trip into the model pair (direction verbatim,
        // alignment as `params.alignment`). Supersedes the
        // pre-T2877 drop (apply touched kind+duration only).
        let preset = TransitionPreset {
            name: "Wipe right".to_string(),
            kind: "wipe".to_string(),
            duration_sec: 0.75,
            alignment: Some(TransitionAlignment::Start),
            params: BTreeMap::from([
                (
                    "direction".to_string(),
                    Value::String("right".to_string()),
                ),
                (
                    "softness".to_string(),
                    Value::Number(serde_json::Number::from_f64(0.5).unwrap()),
                ),
            ]),
        };
        let mut state = TransitionsState::new();
        state.set_cut(
            0,
            CutTransition {
                kind: TransitionKind::Crossfade,
                duration_sec: 1.0,
                alignment: TransitionAlignment::End,
                params: BTreeMap::from([(
                    "corner".to_string(),
                    Value::String("topLeft".to_string()),
                )]),
            },
        );
        apply_preset_to_state(&mut state, &preset);
        let cut = state.selected();
        assert_eq!(cut.kind, TransitionKind::Wipe);
        assert_eq!(cut.duration_sec, 0.75);
        assert_eq!(cut.alignment, TransitionAlignment::Start, "carried");
        assert_eq!(
            cut.params, preset.params,
            "carried params replace the cut's stale params wholesale \
             (stale corner gone, non-segmented softness verbatim)"
        );

        // Round-trip into the model pair: clipB present, no edge,
        // direction verbatim, alignment as params.alignment.
        let model = cut.to_model("t1", "a", Some("b"));
        assert_eq!(model.clip_b_id.as_deref(), Some("b"), "pair transition");
        assert_eq!(model.edge, None);
        assert_eq!(
            model.params.get("direction"),
            Some(&Value::String("right".to_string()))
        );
        assert_eq!(
            model.params.get("alignment"),
            Some(&Value::String("start".to_string()))
        );
        assert_eq!(model.alignment(), TransitionAlignment::Start);
        assert_eq!(
            CutTransition::from_model(&model),
            Some(cut.clone()),
            "model pair reads back as the applied cut"
        );
        let models = state.to_models(&["a", "b"]);
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].alignment(), TransitionAlignment::Start);
        assert_eq!(
            models[0].params.get("direction"),
            Some(&Value::String("right".to_string()))
        );
    }

    #[test]
    fn preset_apply_absent_alignment_and_params_leaves_cut_unchanged() {
        // T2877 absent-key semantics: a pre-T2877 preset
        // (`new`-built: alignment None, empty params) must behave
        // byte-identically to before — serialised JSON unchanged,
        // `to_cut_transition` still Center + empty, and applying
        // it onto a cut leaves that cut's alignment and params
        // exactly as they were (only kind+duration change).
        let preset = TransitionPreset::new("Punch", TransitionKind::Flash, 0.3);
        assert_eq!(preset.alignment, None, "absent, not explicit Center");
        assert!(preset.params.is_empty());
        assert_eq!(
            serde_json::to_string(&preset).unwrap(),
            r#"{"name":"Punch","kind":"flash","durationSec":0.3}"#,
            "absent fields write no key: pre-T2877 bytes"
        );
        assert_eq!(
            preset.to_cut_transition(),
            CutTransition {
                kind: TransitionKind::Flash,
                duration_sec: 0.3,
                alignment: TransitionAlignment::Center,
                params: BTreeMap::new(),
            },
            "standalone construction still defaults Center + empty"
        );

        let mut state = TransitionsState::new();
        state.set_cut(
            0,
            CutTransition {
                kind: TransitionKind::Wipe,
                duration_sec: 0.5,
                alignment: TransitionAlignment::Start,
                params: BTreeMap::from([(
                    "direction".to_string(),
                    Value::String("up".to_string()),
                )]),
            },
        );
        apply_preset_to_state(&mut state, &preset);
        let cut = state.selected();
        assert_eq!(cut.kind, TransitionKind::Flash);
        assert_eq!(cut.duration_sec, 0.3);
        assert_eq!(
            cut.alignment,
            TransitionAlignment::Start,
            "absent alignment does not re-centre the cut"
        );
        assert_eq!(
            cut.params,
            BTreeMap::from([(
                "direction".to_string(),
                Value::String("up".to_string())
            )]),
            "absent params leave the cut's params untouched"
        );
    }

    #[test]
    fn preset_apply_center_alignment_omits_alignment_key_in_model() {
        // T2877 + T2413/T2517 absent-key semantics: an explicit
        // carried Center resets the cut to Center, and Center's
        // model spelling has NO `params.alignment` key at all
        // (absent is the web-canonical center), while carried
        // directional params still land.
        let preset = TransitionPreset {
            name: "Wipe down".to_string(),
            kind: "wipe".to_string(),
            duration_sec: 0.75,
            alignment: Some(TransitionAlignment::Center),
            params: BTreeMap::from([(
                "direction".to_string(),
                Value::String("down".to_string()),
            )]),
        };
        let mut state = TransitionsState::new();
        state.set_cut(
            0,
            CutTransition::new_with_alignment(
                TransitionKind::Wipe,
                0.5,
                TransitionAlignment::Start,
            ),
        );
        apply_preset_to_state(&mut state, &preset);
        let cut = state.selected();
        assert_eq!(
            cut.alignment,
            TransitionAlignment::Center,
            "explicit Center carries (unlike absent)"
        );
        let model = cut.to_model("t1", "a", Some("b"));
        assert_eq!(
            model.params,
            BTreeMap::from([(
                "direction".to_string(),
                Value::String("down".to_string())
            )]),
            "Center writes no alignment key; direction round-trips"
        );
        assert!(!model.params.contains_key("alignment"));
        assert_eq!(model.alignment(), TransitionAlignment::Center);
        assert_eq!(CutTransition::from_model(&model), Some(cut));

        // Documented asymmetry (see `apply_preset_to_state`): a
        // carried Center with EMPTY params resets alignment but
        // leaves existing params (empty cannot be told apart from
        // absent) — still with no alignment key in the model.
        let empty_params = TransitionPreset {
            name: "Wipe".to_string(),
            kind: "wipe".to_string(),
            duration_sec: 0.5,
            alignment: Some(TransitionAlignment::Center),
            params: BTreeMap::new(),
        };
        apply_preset_to_state(&mut state, &empty_params);
        // `state` still holds the first applied cut (direction
        // down); re-point it at a params-bearing cut first.
        state.set_cut(
            0,
            CutTransition {
                kind: TransitionKind::Wipe,
                duration_sec: 0.5,
                alignment: TransitionAlignment::End,
                params: BTreeMap::from([(
                    "direction".to_string(),
                    Value::String("up".to_string()),
                )]),
            },
        );
        apply_preset_to_state(&mut state, &empty_params);
        let cut = state.selected();
        assert_eq!(cut.alignment, TransitionAlignment::Center);
        assert_eq!(
            cut.params,
            BTreeMap::from([(
                "direction".to_string(),
                Value::String("up".to_string())
            )]),
            "empty carried params = absent: existing params kept"
        );
        let model = cut.to_model("t1", "a", Some("b"));
        assert!(!model.params.contains_key("alignment"));
    }

    #[test]
    fn preset_from_cut_captures_alignment_and_params_and_persists() {
        // T2877 save side: `from_cut` (the builder behind the
        // app's Save-preset flow) captured only kind+duration
        // before, dropping alignment and every web param. It now
        // captures the cut exactly — alignment always `Some(..)`,
        // Center included — so `to_cut_transition` reproduces the
        // source cut and the carried fields persist to JSON.
        // (The app wrapper/docs pinning the old drop live in
        // `app.rs`; see the T2877 report.)
        let cut = CutTransition {
            kind: TransitionKind::SplitReveal,
            duration_sec: 0.75,
            alignment: TransitionAlignment::End,
            params: BTreeMap::from([(
                "orientation".to_string(),
                Value::String("vertical".to_string()),
            )]),
        };
        let preset = TransitionPreset::from_cut("  Split  ", &cut);
        assert_eq!(preset.name, "Split", "name trimmed");
        assert_eq!(preset.kind, "splitReveal");
        assert_eq!(preset.duration_sec, 0.75);
        assert_eq!(
            preset.alignment,
            Some(TransitionAlignment::End),
            "alignment captured, no longer dropped"
        );
        assert_eq!(preset.params, cut.params, "params captured verbatim");
        assert_eq!(
            preset.to_cut_transition(),
            cut,
            "captured preset reproduces the source cut"
        );

        let centered = CutTransition {
            kind: TransitionKind::Wipe,
            duration_sec: 0.5,
            alignment: TransitionAlignment::Center,
            params: BTreeMap::from([(
                "direction".to_string(),
                Value::String("left".to_string()),
            )]),
        };
        let centered_preset = TransitionPreset::from_cut("Wipe left", &centered);
        assert_eq!(
            centered_preset.alignment,
            Some(TransitionAlignment::Center),
            "captured Center is explicit Some(..), unlike absent"
        );
        assert_eq!(centered_preset.to_cut_transition(), centered);

        // Carried fields survive the presets file round-trip.
        let path = transition_preset_temp_path("carry");
        let presets = vec![preset.clone(), centered_preset.clone()];
        save_presets(&path, &presets).expect("carrying presets save");
        let raw = std::fs::read_to_string(&path).expect("file written");
        assert!(raw.contains("\"alignment\":\"end\""), "{raw}");
        assert!(
            raw.contains("\"orientation\":\"vertical\""),
            "{raw}"
        );
        assert!(raw.contains("\"direction\":\"left\""), "{raw}");
        assert_eq!(
            load_presets(&path).expect("carrying presets load"),
            presets,
            "alignment + params round-trip through the file"
        );
        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn preset_sanitize_lifts_web_params_alignment_and_apply_prunes() {
        // T2877 web shape: a web preset file entry stores
        // alignment INSIDE `params` (no top-level field) beside
        // its other params. Loading + sanitising lifts it onto
        // the alignment field and out of the map, mirroring
        // `CutTransition::from_model`.
        let web: TransitionPreset = serde_json::from_str(
            r#"{"name":"Web wipe","type":"wipe","duration":0.8,"params":{"direction":"right","alignment":"end","softness":0.5}}"#,
        )
        .expect("web-shaped preset must parse");
        let clean = web.sanitized();
        assert_eq!(clean.kind, "wipe", "type alias");
        assert_eq!(clean.duration_sec, 0.8, "duration alias");
        assert_eq!(clean.alignment, Some(TransitionAlignment::End));
        assert!(!clean.params.contains_key("alignment"));
        assert_eq!(
            clean.params.get("direction"),
            Some(&Value::String("right".to_string()))
        );
        assert_eq!(
            clean.params.get("softness").and_then(Value::as_f64),
            Some(0.5),
            "non-segmented web params preserved verbatim"
        );

        // Both spellings present (hand-written file): the
        // web-canonical `params.alignment` wins, key removed.
        let both: TransitionPreset = serde_json::from_str(
            r#"{"name":"Both","kind":"wipe","durationSec":0.8,"alignment":"start","params":{"alignment":"end"}}"#,
        )
        .expect("both-spellings preset must parse");
        let both = both.sanitized();
        assert_eq!(both.alignment, Some(TransitionAlignment::End));
        assert!(both.params.is_empty());

        // Unparseable `params.alignment`: key dropped, preset
        // carries no alignment (top-level kept if present).
        let bogus: TransitionPreset = serde_json::from_str(
            r#"{"name":"Bogus","kind":"wipe","durationSec":0.8,"params":{"alignment":"bogus","direction":"left"}}"#,
        )
        .expect("bogus-alignment preset must parse");
        let bogus = bogus.sanitized();
        assert_eq!(bogus.alignment, None);
        assert_eq!(
            bogus.params,
            BTreeMap::from([(
                "direction".to_string(),
                Value::String("left".to_string())
            )])
        );
        assert_eq!(
            bogus.to_cut_transition().alignment,
            TransitionAlignment::Center,
            "absent reads Center standalone, as before T2877"
        );

        // Pruning on apply: segmented params the preset's kind
        // does not take (`orientation` on wipe) are dropped by
        // the replace+`retain_supported_params` write, while a
        // supported direction and the alignment land.
        let preset = TransitionPreset {
            name: "Wipe up".to_string(),
            kind: "wipe".to_string(),
            duration_sec: 0.75,
            alignment: Some(TransitionAlignment::Start),
            params: BTreeMap::from([
                (
                    "orientation".to_string(),
                    Value::String("vertical".to_string()),
                ),
                (
                    "direction".to_string(),
                    Value::String("up".to_string()),
                ),
            ]),
        };
        let mut state = TransitionsState::new();
        apply_preset_to_state(&mut state, &preset);
        let cut = state.selected();
        assert_eq!(cut.alignment, TransitionAlignment::Start);
        assert_eq!(
            cut.params,
            BTreeMap::from([(
                "direction".to_string(),
                Value::String("up".to_string())
            )]),
            "unsupported segmented param pruned, supported one kept"
        );
    }

    #[test]
    fn selected_kind_and_duration_setters_clamp_per_kind() {
        let mut state = TransitionsState::new();
        state.set_cut(0, CutTransition::default()); // crossfade 1s
        state.set_selected_duration(2.0);
        assert_eq!(state.selected().duration_sec, 2.0);
        // Switching kind re-clamps into the new kind's range.
        state.set_selected_kind(TransitionKind::Flash);
        assert_eq!(state.selected().kind, TransitionKind::Flash);
        assert_eq!(state.selected().duration_sec, 1.0, "re-clamped to Flash max");
        // Duration edits clamp against the selected kind, not global.
        state.set_selected_duration(99.0);
        assert_eq!(state.selected().duration_sec, 1.0);
        state.set_selected_kind(TransitionKind::FilmBurn);
        state.set_selected_duration(0.0);
        assert_eq!(state.selected().duration_sec, 0.25, "FilmBurn floor");
    }

    /// Unique-ish preset file path in a not-yet-created temp subdir
    /// (settings-test pattern): save must create the parent.
    fn transition_preset_temp_path(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir()
            .join(format!(
                "openreel-transitions-presets-test-{tag}-{}-{nanos}",
                std::process::id()
            ))
            .join(TRANSITION_PRESETS_FILE_NAME)
    }

    #[test]
    fn transition_presets_persistence_roundtrip_and_missing_file() {
        // Missing file (and missing parent): Ok(empty), no error.
        let missing = transition_preset_temp_path("missing");
        assert_eq!(load_presets(&missing), Ok(Vec::new()));
        assert_eq!(load_transition_presets(&missing), Ok(Vec::new()));

        let path = transition_preset_temp_path("roundtrip");
        let presets = vec![
            TransitionPreset::new("Soft fade", TransitionKind::Crossfade, 0.75),
            TransitionPreset::new("Punch", TransitionKind::Flash, 0.3),
            // Unsanitised on purpose: save sanitises its copies.
            TransitionPreset {
                name: "  Slow burn ".to_string(),
                kind: "filmBurn".to_string(),
                duration_sec: 99.0,
                alignment: None,
                params: BTreeMap::new(),
            },
        ];
        save_presets(&path, &presets).expect("presets save");
        save_transition_presets(&path, &presets).expect("alias save");

        let raw = std::fs::read_to_string(&path).expect("file written");
        assert!(raw.contains("\"filmBurn\""), "wire kind in JSON: {raw}");

        let loaded = load_presets(&path).expect("presets load");
        assert_eq!(
            loaded,
            vec![
                TransitionPreset::new("Soft fade", TransitionKind::Crossfade, 0.75),
                TransitionPreset::new("Punch", TransitionKind::Flash, 0.3),
                TransitionPreset::new("Slow burn", TransitionKind::FilmBurn, 2.0),
            ]
        );

        // Empty file also loads as empty.
        std::fs::write(&path, "  \n").expect("blank file");
        assert_eq!(load_presets(&path), Ok(Vec::new()));

        // Corrupt JSON is an Err, not a silent empty.
        std::fs::write(&path, "{not json").expect("corrupt file");
        assert!(load_presets(&path).is_err());

        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn transition_presets_path_uses_config_file_name() {
        assert!(transition_presets_path().ends_with(TRANSITION_PRESETS_FILE_NAME));
        assert_eq!(presets_path(), transition_presets_path());
    }

    #[test]
    fn render_transition_section_smoke_headless_default_state_unchanged() {
        // Headless egui harness (same pattern as the inspector /
        // markers section smokes): rendering the section with a
        // default state (nothing stored, cut 0 selected — the
        // weak "No transition selected" branch) must not panic,
        // and with no pointer input neither the kind ComboBox,
        // the drag value, nor the alignment radio (T2498) may be
        // applied, so the state is left exactly unchanged (in
        // particular the synthesised default is NOT inserted).
        let mut state = TransitionsState::default();
        let before = state.clone();
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_transition_section(ui, &mut state);
            });
        });
        assert_eq!(
            state, before,
            "no-click headless render must not mutate state"
        );
        assert!(state.is_empty(), "no cut inserted by a no-click render");

        // Stored-cut branch ("Cut N" label): a stored in-range
        // transition likewise renders without panic and without
        // mutation on a no-click pass. The stored cut uses a
        // non-default alignment (End) so the T2498 ComboBox/radio
        // initial states are covered too, not just their absence
        // of a click on the synthesised default.
        let mut stored = TransitionsState::default();
        stored.set_cut(
            0,
            CutTransition::new_with_alignment(
                TransitionKind::Flash,
                0.3,
                TransitionAlignment::End,
            ),
        );
        let stored_before = stored.clone();
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_transition_section(ui, &mut stored);
            });
        });
        assert_eq!(
            stored, stored_before,
            "no-click render of a stored cut must not mutate state"
        );
    }

    #[test]
    fn render_transitions_panel_no_click_smoke_keeps_alignment() {
        // T2421 smoke (mirrors the section smoke above; no prior
        // headless harness covered `render_transitions_panel`):
        // rendering the panel for one pair cut — including the
        // Start/Center/End alignment radio — with no pointer input
        // must not panic and must not mutate state, in particular
        // the stored cut's alignment.
        let mut state = TransitionsState::default();
        state.set_cut(
            0,
            CutTransition::new_with_alignment(
                TransitionKind::Crossfade,
                DEFAULT_DURATION_SEC,
                TransitionAlignment::Start,
            ),
        );
        let before = state.clone();
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_transitions_panel(ui, &mut state, 1);
            });
        });
        assert_eq!(
            state, before,
            "no-click panel render must not mutate state"
        );
        assert_eq!(
            state.selected().alignment,
            TransitionAlignment::Start,
            "radio renders without a click, so alignment is unchanged"
        );
    }

    #[test]
    fn cut_transition_progress_at_table() {
        // (cut_time_sec, duration_sec, time_sec, expected). All
        // offsets are binary-exact fractions, so equality is exact.
        // Centred window for cut 5.0 / duration 2.0 is [4.0, 6.0];
        // endpoints are inclusive (0.0 / 1.0) here — contrast the
        // strict activeness test in `transitions_at_time`.
        let cases: [(f64, f64, f64, Option<f64>); 23] = [
            (5.0, 2.0, 4.0, Some(0.0)),
            (5.0, 2.0, 4.5, Some(0.25)),
            (5.0, 2.0, 5.0, Some(0.5)),
            (5.0, 2.0, 5.5, Some(0.75)),
            (5.0, 2.0, 6.0, Some(1.0)),
            (5.0, 2.0, 3.5, None),
            (5.0, 2.0, 6.5, None),
            // Centred window for cut 10.0 / duration 1.0 is [9.5, 10.5].
            (10.0, 1.0, 9.5, Some(0.0)),
            (10.0, 1.0, 9.75, Some(0.25)),
            (10.0, 1.0, 10.0, Some(0.5)),
            (10.0, 1.0, 10.25, Some(0.75)),
            (10.0, 1.0, 10.5, Some(1.0)),
            (10.0, 1.0, 11.0, None),
            // Degenerate or non-finite input: no well-defined window.
            (5.0, 0.0, 5.0, None),
            (5.0, -1.0, 5.0, None),
            (5.0, f64::NAN, 5.0, None),
            (5.0, f64::INFINITY, 5.0, None),
            (f64::NAN, 2.0, 5.0, None),
            (f64::INFINITY, 2.0, 5.0, None),
            (f64::NEG_INFINITY, 2.0, 5.0, None),
            (5.0, 2.0, f64::NAN, None),
            (5.0, 2.0, f64::INFINITY, None),
            (5.0, 2.0, f64::NEG_INFINITY, None),
        ];
        for (cut_time_sec, duration_sec, time_sec, expected) in cases {
            assert_eq!(
                cut_transition_progress_at(cut_time_sec, duration_sec, time_sec),
                expected,
                "cut={cut_time_sec} duration={duration_sec} time={time_sec}"
            );
        }
    }

    #[test]
    fn transitions_at_time_table() {
        // Stored durations (via `set_cut`, so panel-sanitised):
        // cut 0 -> 2.0s (half 1.0), cut 1 -> 1.0s (half 0.5),
        // cut 2 -> 0.5s (half 0.25). All sampled times/offsets are
        // binary-exact. Endpoints at exactly half a duration are
        // NOT active (strict `< duration / 2`).
        let mut state = TransitionsState::new();
        state.set_cut(0, CutTransition::new(TransitionKind::Crossfade, 2.0));
        state.set_cut(1, CutTransition::new(TransitionKind::Wipe, 1.0));
        state.set_cut(2, CutTransition::new(TransitionKind::Flash, 0.5));
        let cut_times = [5.0, 10.0, 20.0];
        let cases: [(f64, Vec<usize>); 15] = [
            (5.0, vec![0]),
            (4.5, vec![0]),
            (5.5, vec![0]),
            (4.0, vec![]),
            (6.0, vec![]),
            (10.0, vec![1]),
            (9.75, vec![1]),
            (10.5, vec![]),
            (20.125, vec![2]),
            (19.75, vec![]),
            (7.5, vec![]),
            (f64::NAN, vec![]),
            (f64::INFINITY, vec![]),
            (f64::NEG_INFINITY, vec![]),
            (2.5, vec![]),
        ];
        for (time_sec, expected) in cases {
            assert_eq!(
                transitions_at_time(&state, &cut_times, time_sec),
                expected,
                "time={time_sec}"
            );
        }

        // Overlapping centred windows can both be active, in
        // ascending index order; at 4.5 cut 1 is exactly half its
        // duration away (strict exclusion).
        let mut overlap = TransitionsState::new();
        overlap.set_cut(0, CutTransition::new(TransitionKind::Crossfade, 2.0));
        overlap.set_cut(1, CutTransition::new(TransitionKind::Crossfade, 2.0));
        assert_eq!(
            transitions_at_time(&overlap, &[5.0, 5.5], 5.25),
            vec![0, 1]
        );
        assert_eq!(transitions_at_time(&overlap, &[5.0, 5.5], 4.5), vec![0]);

        // Sparse map + length mismatch (intersection / min): only
        // cut 1 is stored within the slice; unstored cut 0 is NOT
        // defaulted via `selected()`, and stored cut 5 lies past
        // `cut_times.len()` so it is ignored.
        let mut sparse = TransitionsState::new();
        sparse.set_cut(1, CutTransition::new(TransitionKind::Wipe, 1.0));
        sparse.set_cut(5, CutTransition::new(TransitionKind::Crossfade, 2.0));
        assert_eq!(
            transitions_at_time(&sparse, &[5.0, 10.0, 20.0], 5.0),
            Vec::<usize>::new()
        );
        assert_eq!(
            transitions_at_time(&sparse, &[5.0, 10.0, 20.0], 10.0),
            vec![1]
        );
        assert_eq!(
            transitions_at_time(&sparse, &[5.0], 5.0),
            Vec::<usize>::new()
        );

        // Empty state / empty slice.
        assert_eq!(
            transitions_at_time(&TransitionsState::new(), &[5.0], 5.0),
            Vec::<usize>::new()
        );
        assert_eq!(transitions_at_time(&state, &[], 5.0), Vec::<usize>::new());

        // A non-finite cut time skips only that cut.
        assert_eq!(
            transitions_at_time(&state, &[f64::NAN, 10.0, 20.0], 10.0),
            vec![1]
        );
        assert_eq!(
            transitions_at_time(&state, &[f64::NAN, 10.0, 20.0], 5.0),
            Vec::<usize>::new()
        );

        // Hand-built invalid durations (inserted directly into the
        // pub map, bypassing `set_cut` sanitising) are never
        // active; the one valid cut still is.
        let mut hand = TransitionsState::new();
        hand.cuts.insert(
            0,
            CutTransition {
                kind: TransitionKind::Crossfade,
                duration_sec: 0.0,
                alignment: TransitionAlignment::Center,
                params: BTreeMap::new(),
            },
        );
        hand.cuts.insert(
            1,
            CutTransition {
                kind: TransitionKind::Crossfade,
                duration_sec: f64::NAN,
                alignment: TransitionAlignment::Center,
                params: BTreeMap::new(),
            },
        );
        hand.cuts.insert(
            2,
            CutTransition {
                kind: TransitionKind::Crossfade,
                duration_sec: -1.0,
                alignment: TransitionAlignment::Center,
                params: BTreeMap::new(),
            },
        );
        hand.cuts.insert(
            3,
            CutTransition::new(TransitionKind::Wipe, 1.0),
        );
        let hand_times = [5.0, 10.0, 15.0, 20.0];
        assert_eq!(
            transitions_at_time(&hand, &hand_times, 5.0),
            Vec::<usize>::new()
        );
        assert_eq!(
            transitions_at_time(&hand, &hand_times, 10.0),
            Vec::<usize>::new()
        );
        assert_eq!(
            transitions_at_time(&hand, &hand_times, 15.0),
            Vec::<usize>::new()
        );
        assert_eq!(transitions_at_time(&hand, &hand_times, 20.0), vec![3]);
    }

    #[test]
    fn nearest_cut_index_at_time_table() {
        // (cut_times, time_sec, expected). Distances/ties use
        // binary-exact values, so tie behaviour is exact: ties
        // keep the EARLIER index. Invalid entries (non-finite or
        // negative) are skipped; non-finite/negative time is None.
        let cases: [(&[f64], f64, Option<usize>); 22] = [
            (&[5.0, 10.0, 20.0], 5.0, Some(0)),
            (&[5.0, 10.0, 20.0], 6.25, Some(0)),
            (&[5.0, 10.0, 20.0], 8.75, Some(1)),
            (&[5.0, 10.0, 20.0], 0.0, Some(0)),
            (&[5.0, 10.0, 20.0], 100.0, Some(2)),
            // Equidistant (2.5 from both): earlier index wins.
            (&[5.0, 10.0, 20.0], 7.5, Some(0)),
            (&[5.0, 10.0, 20.0], 15.0, Some(1)),
            // Duplicate cut times: earlier index wins the tie.
            (&[10.0, 5.0, 10.0], 10.0, Some(0)),
            // Unsorted slice: scan-all minimum, ties still earlier
            // index (20.0 at 0 is equidistant with 10.0 at 1).
            (&[20.0, 10.0, 5.0], 6.0, Some(2)),
            (&[20.0, 10.0], 15.0, Some(0)),
            // `-0.0` is a valid zero, as a cut and as the time.
            (&[-0.0, 5.0], 0.0, Some(0)),
            (&[0.0, 5.0], -0.0, Some(0)),
            // Empty / all-invalid slices.
            (&[], 5.0, None),
            (&[f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0], 5.0, None),
            // Invalid entries skipped, valid neighbours unaffected.
            (&[f64::NAN, 10.0, 20.0], 10.0, Some(1)),
            (&[f64::INFINITY, 5.0], 5.0, Some(1)),
            // Negative cut skipped even though |-5.0| alone would
            // be nearer to 0.0 than 10.0.
            (&[-5.0, 10.0], 0.0, Some(1)),
            (&[5.0, f64::NAN], 9.0, Some(0)),
            // Non-finite / negative time.
            (&[5.0, 10.0], f64::NAN, None),
            (&[5.0, 10.0], f64::INFINITY, None),
            (&[5.0, 10.0], f64::NEG_INFINITY, None),
            (&[0.0, 5.0], -1.0, None),
        ];
        for (cut_times, time_sec, expected) in cases {
            assert_eq!(
                nearest_cut_index_at_time(cut_times, time_sec),
                expected,
                "cut_times={cut_times:?} time={time_sec}"
            );
        }
    }

    #[test]
    fn cut_index_at_or_before_table() {
        // (cut_times, time_sec, expected). At-or-before is
        // inclusive; the greatest qualifying cut time wins and
        // duplicate greatest times keep the LAST index (contrast
        // `nearest_cut_index_at_time`, ties keep the earlier).
        // Invalid entries (non-finite or negative) are skipped;
        // non-finite/negative time is None; input need not be sorted.
        let cases: [(&[f64], f64, Option<usize>); 25] = [
            (&[5.0, 10.0, 20.0], 5.0, Some(0)),
            (&[5.0, 10.0, 20.0], 7.5, Some(0)),
            (&[5.0, 10.0, 20.0], 10.0, Some(1)),
            (&[5.0, 10.0, 20.0], 100.0, Some(2)),
            // Before the first cut: nothing qualifies.
            (&[5.0, 10.0, 20.0], 4.5, None),
            (&[5.0, 10.0, 20.0], 0.0, None),
            // Duplicate greatest qualifying time: last index wins.
            (&[5.0, 10.0, 10.0, 20.0], 10.0, Some(2)),
            (&[10.0, 5.0, 10.0], 10.0, Some(2)),
            (&[5.0, 5.0], 5.0, Some(1)),
            // `0.0`/`-0.0` compare equal: last index wins the tie.
            (&[0.0, -0.0], 0.0, Some(1)),
            (&[0.0, 5.0], -0.0, Some(0)),
            // Unsorted: greatest qualifying cut time, not slice order.
            (&[20.0, 5.0, 10.0], 15.0, Some(2)),
            (&[20.0, 5.0, 10.0], 6.0, Some(1)),
            (&[10.0, 20.0, 5.0], 9.0, Some(2)),
            (&[10.0, 20.0, 5.0], 4.0, None),
            (&[20.0, 5.0, 10.0], 20.0, Some(0)),
            // Empty / all-invalid slices.
            (&[], 5.0, None),
            (&[f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0], 100.0, None),
            // Invalid entries skipped, valid neighbours unaffected.
            (&[f64::NAN, 10.0, 20.0], 15.0, Some(1)),
            (&[f64::INFINITY, 5.0], 100.0, Some(1)),
            // Negative cut skipped even though -1.0 <= 0.0.
            (&[-1.0, 5.0], 0.0, None),
            (&[10.0, -5.0, 20.0], 15.0, Some(0)),
            // Non-finite / negative time.
            (&[5.0, 10.0], f64::NAN, None),
            (&[5.0, 10.0], f64::INFINITY, None),
            (&[0.0, 5.0], -1.0, None),
        ];
        for (cut_times, time_sec, expected) in cases {
            assert_eq!(
                cut_index_at_or_before(cut_times, time_sec),
                expected,
                "cut_times={cut_times:?} time={time_sec}"
            );
        }
    }

    #[test]
    fn transition_pixel_rects_table() {
        let cut = |duration_sec: f64| CutTransition {
            kind: TransitionKind::Crossfade,
            duration_sec,
            alignment: TransitionAlignment::Center,
            params: BTreeMap::new(),
        };
        // Base map/times: cut 0 -> 2.0s at 5s, cut 1 -> 1.0s at 10s,
        // cut 2 -> 0.5s at 20s. Every px/scroll/cut-time product
        // below is binary-exact, so f32 equality is exact.
        let cuts: BTreeMap<usize, CutTransition> =
            [(0, cut(2.0)), (1, cut(1.0)), (2, cut(0.5))]
                .into_iter()
                .collect();
        let cut_times = [5.0, 10.0, 20.0];
        // (px_per_sec, scroll_x_px, viewport_width_px, expected).
        // Included rects are (cut_index, x_left, width), UNCLAMPED.
        let cases: [(f64, f64, f64, Vec<(usize, f32, f32)>); 8] = [
            // px=100, scroll=0: cut0 centre 500 w200 left400; cut1
            // centre 1000 w100 left950 (right 1050 past the 1000px
            // viewport: kept unclamped); cut2 off-screen right.
            (100.0, 0.0, 1000.0, vec![(0, 400.0, 200.0), (1, 950.0, 100.0)]),
            // Scrolled 400px: cut0 left exactly 0, cut1 left 550.
            (100.0, 400.0, 1000.0, vec![(0, 0.0, 200.0), (1, 550.0, 100.0)]),
            // Scrolled 550px: cut0 centre -50, left -150 (partially
            // off the left edge: kept unclamped), right 50.
            (
                100.0,
                550.0,
                1000.0,
                vec![(0, -150.0, 200.0), (1, 400.0, 100.0)],
            ),
            // Viewport 400px: cut0 left == 400 == viewport (edge
            // touch, `left < viewport` false) and the rest are past
            // the right edge, so nothing is included.
            (100.0, 0.0, 400.0, vec![]),
            // Scrolled 600px: cut0 right == 0 (edge touch,
            // `right > 0` false) excluded; cut1 left 350 included.
            (100.0, 600.0, 1000.0, vec![(1, 350.0, 100.0)]),
            // Zoomed out (px=10): all three fit, unclamped.
            (
                10.0,
                0.0,
                1000.0,
                vec![(0, 40.0, 20.0), (1, 95.0, 10.0), (2, 197.5, 5.0)],
            ),
            // Negative (finite) scroll applies verbatim: cut0 centre
            // 600 left 500; cut1 left 1050 is past the viewport.
            (100.0, -100.0, 1000.0, vec![(0, 500.0, 200.0)]),
            // Fractional px=2.5: centres 12.5/25/50, widths 5/2.5/1.25.
            (
                2.5,
                0.0,
                1000.0,
                vec![(0, 10.0, 5.0), (1, 23.75, 2.5), (2, 49.375, 1.25)],
            ),
        ];
        for (px_per_sec, scroll_x_px, viewport_width_px, expected) in cases {
            assert_eq!(
                transition_pixel_rects(
                    &cut_times,
                    &cuts,
                    px_per_sec,
                    scroll_x_px,
                    viewport_width_px,
                ),
                expected,
                "px={px_per_sec} scroll={scroll_x_px} viewport={viewport_width_px}"
            );
        }

        // Invalid global geometry: non-positive / non-finite px,
        // non-finite scroll, non-positive / non-finite viewport.
        let invalid_globals: [(f64, f64, f64); 10] = [
            (0.0, 0.0, 1000.0),
            (-100.0, 0.0, 1000.0),
            (f64::NAN, 0.0, 1000.0),
            (f64::INFINITY, 0.0, 1000.0),
            (100.0, f64::NAN, 1000.0),
            (100.0, f64::INFINITY, 1000.0),
            (100.0, 0.0, 0.0),
            (100.0, 0.0, -10.0),
            (100.0, 0.0, f64::NAN),
            (100.0, 0.0, f64::INFINITY),
        ];
        for (px_per_sec, scroll_x_px, viewport_width_px) in invalid_globals {
            assert_eq!(
                transition_pixel_rects(
                    &cut_times,
                    &cuts,
                    px_per_sec,
                    scroll_x_px,
                    viewport_width_px,
                ),
                Vec::<(usize, f32, f32)>::new(),
                "px={px_per_sec} scroll={scroll_x_px} viewport={viewport_width_px}"
            );
        }

        // Sparse map + length mismatch (intersection): only cut 1
        // is stored within the slice (centre 1000, left 950);
        // unstored cuts 0/2 are skipped (no duration defaulted) and
        // stored cut 5 lies past `cut_times.len()`.
        let sparse: BTreeMap<usize, CutTransition> =
            [(1, cut(1.0)), (5, cut(2.0))].into_iter().collect();
        assert_eq!(
            transition_pixel_rects(&cut_times, &sparse, 100.0, 0.0, 1000.0),
            vec![(1, 950.0, 100.0)]
        );

        // Empty inputs on either side.
        assert_eq!(
            transition_pixel_rects(&cut_times, &BTreeMap::new(), 100.0, 0.0, 1000.0),
            Vec::<(usize, f32, f32)>::new()
        );
        assert_eq!(
            transition_pixel_rects(&[], &cuts, 100.0, 0.0, 1000.0),
            Vec::<(usize, f32, f32)>::new()
        );

        // A non-finite cut time skips only that cut.
        assert_eq!(
            transition_pixel_rects(&[f64::NAN, 10.0, 20.0], &cuts, 100.0, 0.0, 1000.0),
            vec![(1, 950.0, 100.0)]
        );

        // Hand-built invalid durations (raw map insert, bypassing
        // sanitising) are skipped; the one valid cut still rects:
        // cut 3 at 20s, centre 2000, w100, left 1950.
        let hand: BTreeMap<usize, CutTransition> = [
            (0, cut(0.0)),
            (1, cut(f64::NAN)),
            (2, cut(-1.0)),
            (3, cut(1.0)),
        ]
        .into_iter()
        .collect();
        assert_eq!(
            transition_pixel_rects(&[5.0, 10.0, 15.0, 20.0], &hand, 100.0, 0.0, 3000.0),
            vec![(3, 1950.0, 100.0)]
        );

        // Overflow: f64 centre overflows to infinity (1e308 * 100)
        // and skips the cut; likewise a finite f64 centre beyond
        // f32 range (1e37 * 100 = 1e39, inside a 1e40 viewport in
        // f64) is skipped once the `f32` cast would overflow.
        let one: BTreeMap<usize, CutTransition> = [(0, cut(1.0))].into_iter().collect();
        assert_eq!(
            transition_pixel_rects(&[1e308], &one, 100.0, 0.0, 1000.0),
            Vec::<(usize, f32, f32)>::new()
        );
        assert_eq!(
            transition_pixel_rects(&[1e37], &one, 100.0, 0.0, 1e40),
            Vec::<(usize, f32, f32)>::new()
        );
    }

    // --- aligned cut windows (T2413) ---------------------------------------

    #[test]
    fn transition_window_at_cut_places_window_per_alignment() {
        // Web getTransitionWindow (transition-engine.test.ts):
        // cut 5, duration 1 -> start [5,6], center [4.5,5.5], end [4,5].
        assert_eq!(
            transition_window_at_cut(5.0, 1.0, TransitionAlignment::Start),
            (5.0, 6.0)
        );
        assert_eq!(
            transition_window_at_cut(5.0, 1.0, TransitionAlignment::Center),
            (4.5, 5.5)
        );
        assert_eq!(
            transition_window_at_cut(5.0, 1.0, TransitionAlignment::End),
            (4.0, 5.0)
        );
        assert_eq!(
            transition_window_at_cut(5.0, 2.0, TransitionAlignment::Start),
            (5.0, 7.0)
        );
        assert_eq!(
            transition_window_at_cut(5.0, 2.0, TransitionAlignment::End),
            (3.0, 5.0)
        );
        // Degenerate: zero/negative/non-finite duration is empty at
        // the cut; a non-finite cut is empty at 0.0.
        for alignment in TransitionAlignment::ALL.iter().copied() {
            assert_eq!(
                transition_window_at_cut(5.0, 0.0, alignment),
                (5.0, 5.0),
                "{alignment:?}"
            );
            assert_eq!(
                transition_window_at_cut(5.0, -1.0, alignment),
                (5.0, 5.0),
                "{alignment:?}"
            );
            assert_eq!(
                transition_window_at_cut(5.0, f64::NAN, alignment),
                (5.0, 5.0),
                "{alignment:?}"
            );
            assert_eq!(
                transition_window_at_cut(f64::NAN, 1.0, alignment),
                (0.0, 0.0),
                "{alignment:?}"
            );
            assert_eq!(
                transition_window_at_cut(f64::INFINITY, 1.0, alignment),
                (0.0, 0.0),
                "{alignment:?}"
            );
        }
    }

    #[test]
    fn cut_transition_progress_at_aligned_table_and_center_delegate() {
        // (alignment, duration, time, expected) at cut 5.0. Windows:
        // Start [5,6], Center [4.5,5.5], End [4,5] (duration 1).
        // Endpoints inclusive (0.0/1.0), as in the centred form.
        let cases: [(TransitionAlignment, f64, Option<f64>); 16] = [
            (TransitionAlignment::Start, 5.0, Some(0.0)),
            (TransitionAlignment::Start, 5.25, Some(0.25)),
            (TransitionAlignment::Start, 5.5, Some(0.5)),
            (TransitionAlignment::Start, 6.0, Some(1.0)),
            (TransitionAlignment::Start, 4.75, None),
            (TransitionAlignment::Start, 6.25, None),
            (TransitionAlignment::End, 4.0, Some(0.0)),
            (TransitionAlignment::End, 4.5, Some(0.5)),
            (TransitionAlignment::End, 5.0, Some(1.0)),
            (TransitionAlignment::End, 3.75, None),
            (TransitionAlignment::End, 5.25, None),
            (TransitionAlignment::Center, 4.5, Some(0.0)),
            (TransitionAlignment::Center, 5.0, Some(0.5)),
            (TransitionAlignment::Center, 5.5, Some(1.0)),
            (TransitionAlignment::Center, 4.25, None),
            (TransitionAlignment::Center, 5.75, None),
        ];
        for (alignment, time_sec, expected) in cases {
            assert_eq!(
                cut_transition_progress_at_aligned(5.0, 1.0, alignment, time_sec),
                expected,
                "{alignment:?} time={time_sec}"
            );
        }
        // Degenerate aligned queries are None at every alignment.
        for alignment in TransitionAlignment::ALL.iter().copied() {
            assert_eq!(cut_transition_progress_at_aligned(5.0, 0.0, alignment, 5.0), None);
            assert_eq!(cut_transition_progress_at_aligned(5.0, f64::NAN, alignment, 5.0), None);
            assert_eq!(cut_transition_progress_at_aligned(f64::NAN, 1.0, alignment, 5.0), None);
            assert_eq!(cut_transition_progress_at_aligned(5.0, 1.0, alignment, f64::NAN), None);
        }
        // The pre-T2413 name delegates at Center on the old table's
        // binary-exact points (cut 5, duration 2 -> [4,6]).
        for (time_sec, expected) in [
            (4.0, Some(0.0)),
            (4.5, Some(0.25)),
            (5.0, Some(0.5)),
            (5.5, Some(0.75)),
            (6.0, Some(1.0)),
            (3.5, None),
            (6.5, None),
        ] {
            assert_eq!(cut_transition_progress_at(5.0, 2.0, time_sec), expected);
            assert_eq!(
                cut_transition_progress_at(5.0, 2.0, time_sec),
                cut_transition_progress_at_aligned(
                    5.0,
                    2.0,
                    TransitionAlignment::Center,
                    time_sec
                ),
            );
        }
    }

    #[test]
    fn transitions_at_time_honours_each_cuts_alignment() {
        // Cut 0 Start at 5 (window (5,7) strict), cut 1 End at 10
        // (window (8,10)), cut 2 Center at 20 (window (19.5,20.5)).
        let mut state = TransitionsState::new();
        state.set_cut(
            0,
            CutTransition::new_with_alignment(
                TransitionKind::Crossfade,
                2.0,
                TransitionAlignment::Start,
            ),
        );
        state.set_cut(
            1,
            CutTransition::new_with_alignment(
                TransitionKind::Crossfade,
                2.0,
                TransitionAlignment::End,
            ),
        );
        state.set_cut(
            2,
            CutTransition::new_with_alignment(
                TransitionKind::Crossfade,
                1.0,
                TransitionAlignment::Center,
            ),
        );
        let cut_times = [5.0, 10.0, 20.0];
        // Start: the cut itself and before it are NOT active.
        assert_eq!(transitions_at_time(&state, &cut_times, 5.0), Vec::<usize>::new());
        assert_eq!(transitions_at_time(&state, &cut_times, 4.5), Vec::<usize>::new());
        assert_eq!(transitions_at_time(&state, &cut_times, 5.5), vec![0]);
        assert_eq!(transitions_at_time(&state, &cut_times, 7.0), Vec::<usize>::new());
        // End: the cut itself and after it are NOT active.
        assert_eq!(transitions_at_time(&state, &cut_times, 10.0), Vec::<usize>::new());
        assert_eq!(transitions_at_time(&state, &cut_times, 10.5), Vec::<usize>::new());
        assert_eq!(transitions_at_time(&state, &cut_times, 9.0), vec![1]);
        assert_eq!(transitions_at_time(&state, &cut_times, 8.0), Vec::<usize>::new());
        // Center cut keeps the pre-T2413 strict half-duration form.
        assert_eq!(transitions_at_time(&state, &cut_times, 20.0), vec![2]);
        assert_eq!(transitions_at_time(&state, &cut_times, 19.5), Vec::<usize>::new());
        assert_eq!(transitions_at_time(&state, &cut_times, 20.5), Vec::<usize>::new());
    }

    #[test]
    fn transition_pixel_rects_honour_each_cuts_alignment() {
        let aligned = |duration_sec: f64, alignment: TransitionAlignment| CutTransition {
            kind: TransitionKind::Crossfade,
            duration_sec,
            alignment,
            params: BTreeMap::new(),
        };
        let cuts: BTreeMap<usize, CutTransition> = [
            (0, aligned(2.0, TransitionAlignment::Start)),
            (1, aligned(1.0, TransitionAlignment::End)),
            (2, aligned(0.5, TransitionAlignment::Center)),
        ]
        .into_iter()
        .collect();
        // px=100, scroll=0: cut0 centre 500, Start left = 500 (w200);
        // cut1 centre 1000, End left = 1000-100 = 900 (w100);
        // cut2 centre 2000, Center left = 2000-25 = 1975 (w50).
        assert_eq!(
            transition_pixel_rects(&[5.0, 10.0, 20.0], &cuts, 100.0, 0.0, 3000.0),
            vec![(0, 500.0, 200.0), (1, 900.0, 100.0), (2, 1975.0, 50.0)]
        );
        // A Start rect sitting wholly past the viewport's left edge
        // is excluded like any other edge-touch (right == 0).
        assert_eq!(
            transition_pixel_rects(&[5.0, 10.0, 20.0], &cuts, 100.0, 700.0, 3000.0),
            vec![(1, 200.0, 100.0), (2, 1275.0, 50.0)]
        );
    }

    #[test]
    fn transition_handles_aligned_clamp_only_reached_sides() {
        // Cut 10, prev (0,10) -> before 10; next (10,16) -> after 6.
        let prev = Some((0.0, 10.0));
        let next = Some((10.0, 16.0));
        // Duration 14: Start limited by after (6), End by before
        // (10), Center by 2*after (12).
        assert_eq!(
            transition_handles_aligned(10.0, 14.0, TransitionAlignment::Start, prev, next),
            TransitionHandles {
                before_sec: 10.0,
                after_sec: 6.0,
                clamped_duration_sec: 6.0,
            }
        );
        assert_eq!(
            transition_handles_aligned(10.0, 14.0, TransitionAlignment::End, prev, next),
            TransitionHandles {
                before_sec: 10.0,
                after_sec: 6.0,
                clamped_duration_sec: 10.0,
            }
        );
        assert_eq!(
            transition_handles_aligned(10.0, 14.0, TransitionAlignment::Center, prev, next),
            TransitionHandles {
                before_sec: 10.0,
                after_sec: 6.0,
                clamped_duration_sec: 12.0,
            }
        );
        // The unaligned name is the Center form (pre-T2413 golden).
        assert_eq!(
            transition_handles(10.0, 14.0, prev, next),
            transition_handles_aligned(10.0, 14.0, TransitionAlignment::Center, prev, next)
        );
        // A short window untouched by any alignment's missing-side
        // limit passes through (missing spans stay unbounded).
        for alignment in TransitionAlignment::ALL.iter().copied() {
            assert_eq!(
                transition_handles_aligned(10.0, 2.0, alignment, None, None)
                    .clamped_duration_sec,
                2.0,
                "{alignment:?}"
            );
        }
        // Fit checks mirror the clamps.
        let handles = transition_handles(10.0, 14.0, prev, next);
        assert!(handles_fit_aligned(&handles, 6.0, TransitionAlignment::Start));
        assert!(!handles_fit_aligned(&handles, 6.5, TransitionAlignment::Start));
        assert!(handles_fit_aligned(&handles, 10.0, TransitionAlignment::End));
        assert!(!handles_fit_aligned(&handles, 10.5, TransitionAlignment::End));
        assert!(handles_fit_aligned(&handles, 12.0, TransitionAlignment::Center));
        assert!(!handles_fit_aligned(&handles, 12.5, TransitionAlignment::Center));
        assert!(handles_fit(&handles, 12.0));
        assert!(!handles_fit(&handles, 13.0));
        assert!(!handles_fit_aligned(&handles, -1.0, TransitionAlignment::Start));
        assert!(!handles_fit_aligned(&handles, f64::NAN, TransitionAlignment::End));
        assert!(handles_fit_aligned(&handles, 0.0, TransitionAlignment::Start));
    }

    #[test]
    fn cut_alignment_round_trips_through_model_params() {
        // Center (the ::new default): empty params, as pre-T2413.
        let centered = CutTransition::new(TransitionKind::Wipe, 0.75);
        assert_eq!(centered.alignment, TransitionAlignment::Center);
        let model = centered.to_model("t", "a", Some("b"));
        assert!(model.params.is_empty(), "center writes no alignment param");
        assert_eq!(model.alignment(), TransitionAlignment::Center);
        assert_eq!(CutTransition::from_model(&model), Some(centered.clone()));

        // Start/End write params.alignment (never a top-level key).
        for (alignment, wire) in [
            (TransitionAlignment::Start, "start"),
            (TransitionAlignment::End, "end"),
        ] {
            let cut = CutTransition::new_with_alignment(
                TransitionKind::Wipe,
                0.75,
                alignment,
            );
            let model = cut.to_model("t", "a", Some("b"));
            assert_eq!(
                model.params.get("alignment"),
                Some(&serde_json::Value::String(wire.to_string())),
                "{wire}"
            );
            assert_eq!(model.alignment(), alignment, "{wire}");
            assert_eq!(CutTransition::from_model(&model), Some(cut.clone()), "{wire}");
            let json = serde_json::to_string(&model).unwrap();
            assert!(json.contains(&format!("\"alignment\":\"{wire}\"")), "{json}");
            // Edge models carry it too (clip-edge windows ignore it).
            let edge_model = cut.to_model("t", "a", None);
            assert_eq!(edge_model.alignment(), alignment, "{wire} edge");
            assert_eq!(CutTransition::from_model(&edge_model), Some(cut), "{wire} edge");
        }

        // Unknown params.alignment reads Center (web else-branch),
        // like a model built by hand with no alignment key.
        let mut unknown = centered.to_model("t", "a", Some("b"));
        unknown
            .params
            .insert("alignment".to_string(), serde_json::Value::String("bogus".to_string()));
        assert_eq!(unknown.alignment(), TransitionAlignment::Center);
        assert_eq!(
            CutTransition::from_model(&unknown).map(|cut| cut.alignment),
            Some(TransitionAlignment::Center)
        );

        // Panel-state JSON: pre-T2413 payloads (no alignment key)
        // load Center; the aligned spelling loads Start.
        let legacy: CutTransition =
            serde_json::from_str(r#"{"kind":"wipe","durationSec":0.5}"#)
                .expect("legacy cut JSON must parse");
        assert_eq!(legacy.alignment, TransitionAlignment::Center);
        assert_eq!(legacy.duration_sec, 0.5);
        let aligned_json: CutTransition =
            serde_json::from_str(r#"{"kind":"wipe","durationSec":0.5,"alignment":"start"}"#)
                .expect("aligned cut JSON must parse");
        assert_eq!(aligned_json.alignment, TransitionAlignment::Start);
        let serialized = serde_json::to_string(&aligned_json).unwrap();
        assert!(serialized.contains("\"alignment\":\"start\""), "{serialized}");
    }

    // --- clearing + counting stored cuts (T2082) ---------------------------

    #[test]
    fn clear_transitions_empties_cuts_resets_selection_keeps_panel_fields() {
        let mut state = TransitionsState::default();
        state.set_cut(0, CutTransition::new(TransitionKind::Zoom, 1.5));
        state.set_cut(2, CutTransition::new(TransitionKind::Wipe, 0.75));
        state.set_cut(5, CutTransition::new(TransitionKind::Glitch, 0.5));
        state.selected_cut = 5;
        state.track_name = Some("V2".to_string());
        state.set_query("wi");
        assert_eq!(transition_cut_count(&state), 3);
        assert_eq!(transition_cut_count(&state), state.len());

        clear_transitions(&mut state);

        assert!(state.is_empty());
        assert_eq!(state.len(), 0);
        assert_eq!(transition_cut_count(&state), 0);
        assert!(state.cuts.is_empty());
        assert_eq!(state.get(0), None);
        assert_eq!(state.get(2), None);
        assert_eq!(state.get(5), None);
        // 0 is the empty-state sentinel: nothing is stored at the
        // selected cut, and the pure `selected()` default read
        // inserts nothing.
        assert_eq!(state.selected_cut, 0, "0-sentinel reset");
        assert_eq!(state.selected(), CutTransition::default());
        assert_eq!(transition_cut_count(&state), 0, "selected() inserted nothing");
        // Panel fields survive a clear untouched.
        assert_eq!(state.track_name.as_deref(), Some("V2"));
        assert_eq!(state.query, "wi");
    }

    #[test]
    fn clear_transitions_on_empty_state_only_resets_an_arbitrary_selection() {
        let mut state = TransitionsState::new();
        state.selected_cut = 9;
        state.track_name = None;
        state.set_query("flash");

        clear_transitions(&mut state);

        assert!(state.is_empty());
        assert_eq!(transition_cut_count(&state), 0);
        assert_eq!(state.selected_cut, 0);
        assert_eq!(state.track_name, None);
        assert_eq!(state.query, "flash");

        // Idempotent: clearing the cleared state changes nothing.
        clear_transitions(&mut state);
        assert!(state.is_empty());
        assert_eq!(state.selected_cut, 0);
        assert_eq!(state.query, "flash");
    }

    #[test]
    fn transition_cut_count_counts_sparse_stored_entries_not_max_index() {
        let mut state = TransitionsState::default();
        assert_eq!(transition_cut_count(&state), 0);
        assert_eq!(transition_cut_count(&state), state.len());

        // Sparse map (T1927): only cut 5 stored -> 1, not 6.
        state.set_cut(5, CutTransition::new(TransitionKind::Crossfade, 1.0));
        assert_eq!(transition_cut_count(&state), 1);
        assert_eq!(transition_cut_count(&state), state.len());

        state.set_cut(1, CutTransition::new(TransitionKind::Wipe, 0.5));
        assert_eq!(transition_cut_count(&state), 2);
        assert_eq!(transition_cut_count(&state), state.len());

        // Overwriting an existing index does not change the count.
        state.set_cut(5, CutTransition::new(TransitionKind::Zoom, 1.5));
        assert_eq!(transition_cut_count(&state), 2);
        assert_eq!(transition_cut_count(&state), state.len());

        clear_transitions(&mut state);
        assert_eq!(transition_cut_count(&state), 0);
        assert_eq!(transition_cut_count(&state), state.len());
    }

    // --- removing a single stored cut (T2129) ------------------------------

    #[test]
    fn remove_selected_transition_removes_sparse_cut_and_reselects_first_remaining() {
        let mut state = TransitionsState::default();
        let wipe = CutTransition::new(TransitionKind::Wipe, 0.75);
        let glitch = CutTransition::new(TransitionKind::Glitch, 0.5);
        let zoom = CutTransition::new(TransitionKind::Zoom, 1.5);
        state.set_cut(9, zoom.clone());
        state.set_cut(1, wipe.clone());
        state.set_cut(5, glitch.clone());
        state.selected_cut = 5;
        state.track_name = Some("V2".to_string());
        state.set_query("wi");

        assert!(remove_selected_transition(&mut state));

        assert_eq!(state.len(), 2);
        assert_eq!(state.get(5), None, "selected sparse cut removed");
        assert_eq!(state.get(1), Some(wipe), "unrelated sparse cuts untouched");
        assert_eq!(state.get(9), Some(zoom), "unrelated sparse cuts untouched");
        assert_eq!(
            state.selected_cut, 1,
            "first remaining key, not the next key (9) or the 0 sentinel"
        );
        assert_eq!(state.track_name.as_deref(), Some("V2"));
        assert_eq!(state.query, "wi", "panel fields untouched");
    }

    #[test]
    fn remove_selected_transition_last_cut_resets_to_zero_and_absent_on_empty_is_false() {
        let mut state = TransitionsState::default();
        state.set_cut(5, CutTransition::new(TransitionKind::Wipe, 0.75));
        state.selected_cut = 5;

        assert!(remove_selected_transition(&mut state));
        assert!(state.is_empty());
        assert_eq!(state.get(5), None);
        assert_eq!(state.selected_cut, 0, "no remaining keys -> 0 sentinel");

        // Absent on an empty map: false, and the selection normalises
        // to the same 0 sentinel.
        state.selected_cut = 9;
        assert!(!remove_selected_transition(&mut state));
        assert!(state.is_empty());
        assert_eq!(state.selected_cut, 0);
    }

    #[test]
    fn remove_selected_transition_absent_dangling_selection_normalizes_to_first_key() {
        let mut state = TransitionsState::default();
        let wipe = CutTransition::new(TransitionKind::Wipe, 0.75);
        let glitch = CutTransition::new(TransitionKind::Glitch, 0.5);
        state.set_cut(1, wipe.clone());
        state.set_cut(5, glitch.clone());
        state.selected_cut = 3;

        assert!(!remove_selected_transition(&mut state));

        assert_eq!(state.len(), 2, "nothing stored at 3 to remove");
        assert_eq!(state.get(1), Some(wipe));
        assert_eq!(state.get(5), Some(glitch));
        assert_eq!(
            state.selected_cut, 1,
            "load_cuts_into_state fallback: dangling selection snaps to first key"
        );
    }

    #[test]
    fn remove_transition_at_preserves_present_selection_and_other_cuts() {
        let mut state = TransitionsState::default();
        let wipe = CutTransition::new(TransitionKind::Wipe, 0.75);
        let glitch = CutTransition::new(TransitionKind::Glitch, 0.5);
        let zoom = CutTransition::new(TransitionKind::Zoom, 1.5);
        state.set_cut(1, wipe.clone());
        state.set_cut(5, glitch.clone());
        state.set_cut(9, zoom.clone());
        state.selected_cut = 9;
        state.track_name = Some("V2".to_string());
        state.set_query("wi");

        assert!(remove_transition_at(&mut state, 1));

        assert_eq!(state.len(), 2);
        assert_eq!(state.get(1), None);
        assert_eq!(state.get(5), Some(glitch), "other sparse cuts untouched");
        assert_eq!(state.get(9), Some(zoom), "other sparse cuts untouched");
        assert_eq!(state.selected_cut, 9, "still-present selection preserved");
        assert_eq!(state.track_name.as_deref(), Some("V2"));
        assert_eq!(state.query, "wi", "panel fields untouched");

        // Absent explicit cut: false, and the still-present
        // selection (and map) is unchanged.
        assert!(!remove_transition_at(&mut state, 42));
        assert_eq!(state.len(), 2);
        assert_eq!(state.selected_cut, 9);
    }

    #[test]
    fn remove_transition_at_selected_falls_back_to_first_key_then_zero() {
        let mut state = TransitionsState::default();
        state.set_cut(1, CutTransition::new(TransitionKind::Wipe, 0.75));
        state.set_cut(5, CutTransition::new(TransitionKind::Glitch, 0.5));
        state.set_cut(9, CutTransition::new(TransitionKind::Zoom, 1.5));
        state.selected_cut = 5;

        assert!(remove_transition_at(&mut state, 5));
        assert_eq!(state.get(5), None);
        assert_eq!(state.selected_cut, 1, "selected removed -> first remaining key");

        assert!(remove_transition_at(&mut state, 9));
        assert_eq!(state.selected_cut, 1, "still present -> preserved");

        assert!(remove_transition_at(&mut state, 1));
        assert!(state.is_empty());
        assert_eq!(state.selected_cut, 0, "last cut removed -> 0 sentinel");

        assert!(!remove_transition_at(&mut state, 1), "already gone");
        assert_eq!(state.selected_cut, 0);
    }
}
