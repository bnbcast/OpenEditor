//! Color grading panel (T558): built-in look presets as a button grid
//! that applies a preset to an [`crate::effects::EffectState`].
//!
//! Source of truth (web / core): `FILTER_PRESETS` and
//! `FILTER_CATEGORIES` in `packages/core/src/video/filter-presets.ts` —
//! the five categories (`cinematic`, `vintage`, `mood`, `color`,
//! `stylized`) and all 30 presets, grouped by category in
//! [`LOOK_PRESETS`] (web order within each category; the web list
//! interleaves later additions), with their web ids, names and
//! descriptions kept verbatim.
//! (`packages/core/src/color/looks.ts` is the separate saved-user-looks
//! library; the built-in looks shipped with the editor are the filter
//! presets above.)
//!
//! Mapping to [`EffectState`] slider units (see `effects.rs`): a web
//! preset's `brightness`/`contrast`/`saturation` effect values are the
//! ffmpeg `eq` values, converted once, at authoring time, into the
//! centred `-100..=100` slider units:
//!
//! | web `eq` value                    | `EffectState` field |
//! |-----------------------------------|---------------------|
//! | `brightness` (`0` neutral)        | `brightness = value * 100` |
//! | `contrast` (`1` neutral)          | `contrast = (value - 1) * 100` |
//! | `saturation` (`1` neutral, `0` greyscale) | `saturation = (value - 1) * 100` |
//! | `blur` effect `radius`            | `blur_px = radius` (the `gblur` sigma) |
//!
//! Web preset effects with no `EffectState` field — `vignette`, `grain`,
//! `sharpen` and `hue` — are dropped: applying a preset sets exactly the
//! `eq`/`gblur` subset above (the rest is future work alongside fields
//! for them in `effects.rs`). A web effect that is absent means the
//! neutral value (`0` brightness / blur, `1` contrast / saturation).
//!
//! Applying a preset replaces the state's adjustments wholesale (it does
//! not merge into them) and enables the state, so a preset clicked while
//! the effects panel is toggled off still takes effect.
//!
//! Wire-up in the app crate: hold an `EffectState` field and, inside any
//! panel/window, call [`render_color_panel`] (e.g. next to
//! `effects::render_effects_panel`):
//!
//! ```ignore
//! egui::SidePanel::right("color_panel").show(ctx, |ui| {
//!     color::render_color_panel(ui, &mut self.effects);
//! });
//! ```
//!
//! The pure form for non-UI callers is [`apply_preset`] /
//! [`apply_preset_by_id`] (or [`LookPreset::to_effect_state`]); the
//! [`apply_look_preset`] / [`apply_look_preset_by_id`] names are the
//! same bridge spelled out, for call sites that would otherwise have
//! to qualify `color::apply_preset` against `effects::apply_preset`.
//!
//! Histogram scope (T777): [`histogram_from_rgba`] computes 256-bin
//! per-channel RGB + Rec.709 luma counts from packed RGBA bytes
//! (alpha ignored), [`RgbaHistogram::percentile_luma`] gives
//! auto-level points from the luma distribution, and
//! [`paint_histogram`] / [`render_histogram_section`] draw the RGB
//! curves. The RGBA bytes themselves are integrator-supplied (the
//! preview-frame grab bytes); wiring example:
//!
//! ```ignore
//! if let Some(hist) = color::histogram_from_rgba(&preview_rgba, width, height) {
//!     color::render_histogram_section(ui, &hist);
//! }
//! ```
//!
//! Vectorscope scope (T871): [`vectorscope_from_rgba`] complements the
//! histogram with a `grid` x `grid` Cb/Cr density grid (BT.601, alpha
//! ignored; see that function for the exact formula and bin semantics),
//! [`VectorscopeData::max_bin`] is its normaliser, and
//! [`paint_vectorscope`] / [`render_vectorscope_section`] draw it. The
//! RGBA bytes are integrator-supplied, as for the histogram; wiring
//! example:
//!
//! ```ignore
//! if let Some(scope) = color::vectorscope_from_rgba(&preview_rgba, width, height, 64) {
//!     color::render_vectorscope_section(ui, &scope);
//! }
//! ```
//!
//! White-balance scope (T1073): [`kelvin_to_rgb_gains`] converts a
//! colour temperature (kelvin) plus a tint (`-1.0..=1.0`) into
//! per-channel gains via the Tanner Helland blackbody approximation
//! (green-normalised; see that function for the exact model and its
//! limits), and [`apply_white_balance`] multiplies packed RGBA pixels
//! by those gains. The RGBA bytes are integrator-supplied, as for the
//! histogram/vectorscope; wiring example:
//!
//! ```ignore
//! let mut frame = preview_rgba.clone();
//! color::apply_white_balance(&mut frame, 3200.0, 0.0);
//! ```
//!
//! White-balance panel (T1280): [`ColorPanelState`] holds the
//! panel's `kelvin` (default 6500) and `tint` (default 0.0) alongside
//! the preset-grading [`EffectState`] ([`render_color_panel`]'s
//! signature is unchanged); [`render_white_balance_section`] /
//! [`render_color_panel_with_white_balance`] render the Kelvin/Tint
//! sliders and reset button, [`apply_white_balance_to_frame`] applies
//! the state to preview-frame RGBA bytes, and
//! [`reset_white_balance`] restores 6500 K / tint 0.0.
//!
//! Combined scopes panel (T1650): [`render_scopes_section`] (flat
//! packed RGBA) / [`render_scopes_section_with_dimensions`] (frame
//! bytes plus explicit `width` x `height`) compute both the histogram
//! and the vectorscope from one frame and paint them stacked under a
//! "Scopes" heading, and [`render_color_panel_with_scopes`] /
//! [`render_color_panel_with_scopes_and_dimensions`] append that
//! section below the white-balance controls in one call (the
//! existing panel signatures are unchanged). The RGBA bytes and
//! dimensions are integrator-supplied, as above; the preview pane
//! retains no raw frame bytes today (it keeps only the egui texture
//! behind `texture()`/`texture_size()`), so an integrator wanting
//! live scopes must retain the grabbed frame beside its texture, or
//! pass `None`, which renders the honest placeholder
//! [`SCOPES_UNAVAILABLE_LABEL`] instead of painting stale scopes:
//!
//! ```ignore
//! color::render_color_panel_with_scopes_and_dimensions(
//!     ui, &mut effects, &mut wb, frame_rgba.as_deref(), width, height);
//! ```
//!
//! Scopes cache + downscale (T2356, perf audit #1 residual): the
//! panel wrappers keep the last computed histogram+vectorscope in
//! [`ColorPanelState::scope_cache`] (a [`ScopeCache`]) keyed by
//! (fingerprint, width, height), so repainting the Color window
//! over an unchanged frame reuses the cached bins instead of
//! rescanning the frame (painting still happens per repaint). The
//! fingerprint is `crate::preview::frame_fingerprint` over the
//! *downscaled compute input* (see below), collision-accepting
//! like that helper: equal keys reuse the cached scopes, which is
//! sound because the cached scopes are a deterministic function of
//! exactly those compute bytes and dimensions — fingerprinting the
//! full frame instead would re-hash every source byte per repaint
//! (the cost `preview.rs` warns against) to guard a scan over at
//! most [`crate::preview::SCOPES_MAX_DIMENSION`]-sized input.
//! Frames with either axis above that cap (320) are
//! centre-sampled down to it before any builder runs, once per
//! miss, mirroring `preview.rs`'s `paint_scopes` (T2268); its
//! downscale helpers are crate-private, so the small pure
//! downscaler is duplicated locally with a cross-reference (the
//! cap constant itself is shared). Within the cap the frame is
//! borrowed byte-for-byte, so small frames keep exact counts;
//! above it, totals count sampled pixels (painters normalise by
//! their maxima, so shapes are unaffected). The cache is
//! best-effort and transient: it is excluded from
//! [`ColorPanelState`]'s `PartialEq`, an unavailable/short frame
//! paints the placeholder without consulting or clearing it, and
//! a failed compute is never stored.
//!
//! 3D LUT scope (T1215): [`Lut3d`] is a CPU-sampled 3D colour lattice
//! (preview design option D input) holding `size^3` interleaved RGB
//! entries with red varying fastest; [`Lut3d::sample`] trilinearly
//! interpolates it, [`Lut3d::apply`] rewrites packed RGBA in place
//! (alpha untouched), [`Lut3d::identity`] builds the pass-through
//! lattice, and [`Lut3d::from_cube_text`] parses a minimal `.cube`
//! file (only the default `0..=1` domain is supported — see that
//! function). The RGBA bytes are integrator-supplied, as above;
//! wiring example:
//!
//! ```ignore
//! let lut = color::Lut3d::from_cube_text(&cube_text)?;
//! let mut frame = preview_rgba.clone();
//! lut.apply(&mut frame);
//! ```
//!
//! LUT file loading (T1410): [`load_lut_from_cube_file`] reads a
//! `.cube` file under a 64 MiB cap ([`MAX_LUT_FILE_BYTES`], via
//! `crate::project_io::read_capped`), decodes it as strict UTF-8 and
//! delegates to [`Lut3d::from_cube_text`]; [`lut_file_is_cube`]
//! reports whether a path's extension is `cube` (case-insensitive),
//! for dialog/filter use — the loader itself does not gate on
//! extension. Wiring example:
//!
//! ```ignore
//! let lut = color::load_lut_from_cube_file(&path)?;
//! ```
//!
//! Combined grade pipeline (T1337): [`apply_color_grade`] is the
//! single preview/export entry point composing white balance and an
//! optional 3D LUT in WB-first order (LUTs are authored post-WB — see
//! that function), [`grade_is_identity`] reports its exact no-op case
//! (sanitized 6500 K / tint 0 with no LUT or an identity LUT), and
//! [`Lut3d::is_identity`] detects an identity lattice. Wiring example:
//!
//! ```ignore
//! color::apply_color_grade(&mut frame, 3200.0, 0.0, Some(&lut));
//! ```
//!
//! Existing grade-state inventory (before T1668): the preset panel
//! grades through `crate::effects::EffectState` (`brightness` /
//! `contrast` / `saturation` in `-100..=100`, `blur_px` in `0..=100`,
//! `enabled` — ffmpeg `eq`/`gblur` only); white balance is held
//! separately in [`ColorPanelState`] (`kelvin` / `tint`); look presets
//! are the 30 [`LOOK_PRESETS`]; and the 3D LUT scope is [`Lut3d`],
//! composed after white balance by [`apply_color_grade`]. There was
//! no pre-existing wheels, HSL or curves state.
//!
//! Partial colour-grade scope (T1668): [`ColorWheels`],
//! [`HslAdjustment`], the curves point list and the combined
//! [`ColorGradeState`] are new, separate state held alongside the
//! above (no existing panel signature changes). [`wheels_filter_chain`]
//! (ffmpeg `colorbalance` approximation), [`hsl_filter_chain`]
//! (`hue` + `eq`) and [`curves_filter_chain`] (`curves=r=`) are pure
//! builders returning `None` for identity, and
//! [`render_color_grade_section`] edits a [`ColorGradeState`] in a
//! panel. These builders are not wired into preview/export by this
//! change: an integrator appends `color_grade_filter_chain` output to
//! the export `-vf` value (and may apply the same order for preview)
//! in the documented wheels -> HSL -> curves order.
//!
//! LUT picker hosting (T1744, AUDIT-EFFECTS-36 §3.6.5): [`LutPickerState`]
//! is the lib-side state that was missing in front of the complete
//! (T1215/T1410) loader above — selected path, loaded [`Lut3d`],
//! intensity in `0..=1` and the last load error — with
//! [`render_lut_picker_section`] showing the current path, an
//! intensity slider, a Clear button and any error. Choosing the path
//! itself is app-side (an `rfd` dialog in the follow-up mount feeds
//! [`set_selected_path`], which loads immediately); no file dialog is
//! opened from this module. Note [`apply_color_grade`] has no
//! intensity parameter (full-strength [`Lut3d::apply`] only), so
//! intensity is applied per pixel by [`apply_lut_with_intensity`] or
//! baked into a same-size lattice by
//! [`LutPickerState::blended_lut`] for use as its `lut` argument.
//!
//! LUT picker export chain (T2060): [`lut_export_filter_chain`]
//! composes a [`LutPickerState`] with [`lut3d_filter_chain`] (T2023)
//! for export — `Ok(None)` while the picker is inactive, the `lut3d`
//! segment at full (sanitized `>= 0.999`) intensity (partial
//! intensities propagate that helper's honest `Err`), and
//! `Err("LUT active without selected path")` for an active state with
//! no selected path; [`lut_export_filter_chain_for_path`] is the
//! [`Path`] wrapper around the same helper.
//!
//! Named colour-grade presets (T1782): [`ColorGradePreset`] pairs a
//! display name with a [`ColorGradeState`], and
//! [`save_color_grade_presets`] / [`load_color_grade_presets`] persist
//! the list as pretty JSON at [`color_grade_presets_path`]
//! (`crate::settings::config_dir()/color-grade-presets.json`), mirroring
//! the transition presets (T1743): atomic temp+rename saves, a missing
//! or blank file loads as empty, and malformed JSON is an `Err` naming
//! the path. Loading sanitizes every preset (trimmed name, clamped
//! grade; a blank loaded name falls back to
//! [`UNTITLED_COLOR_GRADE_PRESET_NAME`]), while saving rejects a list
//! containing a blank-named preset with an `Err` (see
//! [`save_color_grade_presets`]).
//!
//! Clip colour-grade carrier conversions (T2550):
//! [`crate::model::ClipColorGrading`] is the typed web-wire carrier on
//! `Clip.color_grading` (see `model.rs`). This module converts
//! between it and the panel state: [`white_balance_from_color_grading`]
//! / [`with_white_balance`] (web temperature/tint offsets ↔ panel
//! kelvin/tint — a documented linear approximation, no exact
//! equivalence exists), [`color_panel_state_from_color_grading`]
//! seeds a [`ColorPanelState`], and
//! [`color_grade_state_from_color_grading`] /
//! [`with_color_grade_state`] convert the wheels/HSL/curves grade
//! (also approximate; each mapping documents its loss). Conversions
//! are pure and carrier-only: they do not change preview apply
//! (white balance only, per T2542) — the app-side seed/write-back
//! wiring in `app.rs` is the integrator's follow-up.
//!
//! Colour-grade preview apply (T2575): [`apply_color_grade_rgba`]
//! is the CPU preview counterpart of [`color_grade_filter_chain`]
//! (grade only — no white balance, no LUT): dimension-checked like
//! [`apply_white_balance_rgba`], identity-untouched, and mirroring
//! the export chain's segment order and parameters per pixel
//! (wheels -> HSL -> curves; see that function for the exact math
//! and its documented asymmetries, notably the red-only curve
//! stage). App-side preview wiring (clone retained frame, apply
//! after the WB block and before the LUT block, fingerprint-triple
//! guard) is the integrator's follow-up — see the function docs.
//!
//! Curves point editor (T2622): [`render_curves_editor`] edits a
//! curves point list in place (drag points, click empty canvas to
//! add, right-click / Alt-click a point to delete), with the pure
//! helpers [`curves_editor_normalize_points`],
//! [`curves_editor_hit_test`], [`curves_editor_drag_clamp`],
//! [`curves_editor_move_point`], [`curves_editor_add_point`] and
//! [`curves_editor_delete_point`] behind it. It is hosted in
//! [`render_color_grade_section`]; since T2645 both the editor
//! normalize and [`sanitize_curve_points`] preserve a supplied
//! endpoint `y` (web `CurvesEditor` parity — only a missing
//! endpoint is inserted, at the identity `y`), so the section's
//! trailing sanitize no longer snaps endpoint-`y` edits back.
//!
//! Per-hue-sector HSL (T2714): [`HslSectors`] is the 8-sector state
//! the web `HSLControls` edits (reds..magentas × hue/saturation/
//! luminance, stored on the carrier as `HslValues` arrays). The
//! scalar [`HslAdjustment`] above cannot express it (ffmpeg `hue`
//! is a global rotation and `eq` saturation/brightness are global),
//! so sectors are applied by generating a [`Lut3d`] from the exact
//! web sector math ([`hsl_sectors_to_lut3d`], [`Lut3d::to_cube_text`]
//! serializes it for the export `lut3d` segment) or directly per
//! pixel ([`apply_hsl_sectors_rgba`]); [`render_hsl_sectors_section`]
//! edits the sectors and [`hsl_sectors_from_color_grading`] /
//! [`with_hsl_sectors`] round-trip the carrier arrays without the
//! scalar mean/broadcast loss in the T2550 conversions. STOP-report
//! follow-ups outside this file: host the state/editor in `app.rs`
//! (with the preview fingerprint snapshot extended to include the
//! sectors, and the scalar HSL stage zeroed while sectors apply so
//! the grade is not applied twice), and in `export.rs` write the
//! generated cube text to a file and splice its `lut3d` segment at
//! the HSL stage position — see [`hsl_sectors_export_filter_chain`].

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use egui::epaint::PathShape;
use egui::{Color32, Grid, Pos2, Rect, Rounding, Shape, Stroke, Ui, Vec2};
use serde::{Deserialize, Serialize};

use crate::effects::EffectState;
use crate::model::{ClipColorGrading, ColorWheelValues, CurvePoint, CurvesValues, HslValues};

/// Grid buttons per row in [`render_color_panel`].
pub const PRESETS_PER_ROW: usize = 3;

/// One look category, mirroring `FILTER_CATEGORIES` in
/// `packages/core/src/video/filter-presets.ts` exactly: ids are the
/// lowercase wire strings (`"cinematic"`, ...), labels are the display
/// names (`"Cinematic"`, ...).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LookCategory {
    Cinematic,
    Vintage,
    Mood,
    Color,
    Stylized,
}

/// Every category, in core `FILTER_CATEGORIES` order.
pub const LOOK_CATEGORIES: [LookCategory; 5] = [
    LookCategory::Cinematic,
    LookCategory::Vintage,
    LookCategory::Mood,
    LookCategory::Color,
    LookCategory::Stylized,
];

impl LookCategory {
    /// Every category, in core `FILTER_CATEGORIES` order (same list as
    /// [`LOOK_CATEGORIES`], for `LookCategory::ALL` call sites).
    pub const ALL: &'static [LookCategory; 5] = &LOOK_CATEGORIES;

    /// The exact core category id, e.g. `"cinematic"`, `"stylized"`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cinematic => "cinematic",
            Self::Vintage => "vintage",
            Self::Mood => "mood",
            Self::Color => "color",
            Self::Stylized => "stylized",
        }
    }

    /// Alias for [`Self::as_str`]: the core category id.
    pub fn wire_str(self) -> &'static str {
        self.as_str()
    }

    /// Display label, e.g. `"Cinematic"`, `"Stylized"`.
    pub fn label(self) -> &'static str {
        match self {
            Self::Cinematic => "Cinematic",
            Self::Vintage => "Vintage",
            Self::Mood => "Mood",
            Self::Color => "Color",
            Self::Stylized => "Stylized",
        }
    }

    /// Parse a core category id back into a category (exact,
    /// case-sensitive; e.g. `"Cinematic"` is `None`).
    pub fn from_wire_str(wire: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|category| category.as_str() == wire)
    }
}

impl std::fmt::Display for LookCategory {
    /// Formats as the display label, like [`LookCategory::label`].
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

impl std::str::FromStr for LookCategory {
    type Err = ();

    /// Parses a core category id; see [`LookCategory::from_wire_str`].
    fn from_str(wire: &str) -> Result<Self, ()> {
        Self::from_wire_str(wire).ok_or(())
    }
}

/// One built-in look preset: the `eq`/`gblur`-expressible slice of a web
/// `FILTER_PRESETS` entry (see the module mapping table), stored
/// directly in [`EffectState`] slider units (`brightness`/`contrast`/
/// `saturation` in `-100..=100`, `blur_px` in `0..=100`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LookPreset {
    /// Web preset id, e.g. `"cinematic-teal-orange"`.
    pub id: &'static str,
    /// Display name, e.g. `"Teal & Orange"`.
    pub name: &'static str,
    /// Category the preset belongs to.
    pub category: LookCategory,
    /// Web description, e.g. `"Classic Hollywood color grade"`.
    pub description: &'static str,
    /// Brightness slider value, `-100..=100` (`0` neutral) — the web
    /// `eq` brightness multiplied by 100.
    pub brightness: f32,
    /// Contrast slider value, `-100..=100` (`0` neutral) — the web
    /// `eq` contrast with `1` subtracted, times 100.
    pub contrast: f32,
    /// Saturation slider value, `-100..=100` (`0` neutral, `-100`
    /// greyscale) — the web `eq` saturation with `1` subtracted, times
    /// 100.
    pub saturation: f32,
    /// Gaussian blur radius in px, `0..=100` (`0` neutral) — the web
    /// blur radius, used 1:1 as the ffmpeg `gblur` sigma.
    pub blur_px: f32,
}

impl LookPreset {
    /// The preset as an enabled [`EffectState`] (sanitized copy).
    pub fn to_effect_state(&self) -> EffectState {
        let mut state = EffectState {
            brightness: self.brightness,
            contrast: self.contrast,
            saturation: self.saturation,
            blur_px: self.blur_px,
            enabled: true,
        };
        state.sanitize();
        state
    }

    /// Alias for [`Self::to_effect_state`].
    pub fn effect_state(&self) -> EffectState {
        self.to_effect_state()
    }

    /// Category display label, e.g. `"Cinematic"`.
    pub fn category_label(&self) -> &'static str {
        self.category.label()
    }

    /// Apply this preset to `state` in place: replaces every adjustment
    /// with the preset's values (no merging — a preset with no blur
    /// clears a previously applied blur), enables the state, and
    /// sanitizes. Pure preset data in, mutated state out; no rendering.
    pub fn apply_to(&self, state: &mut EffectState) {
        *state = self.to_effect_state();
    }

    /// Whether `state` currently holds exactly this preset's grade:
    /// enabled, with matching (sanitized) adjustments. Used to
    /// highlight the preset's button in [`render_color_panel`].
    pub fn matches_state(&self, state: &EffectState) -> bool {
        if !state.enabled {
            return false;
        }
        let mut clean = state.clone();
        clean.sanitize();
        clean.brightness == self.brightness
            && clean.contrast == self.contrast
            && clean.saturation == self.saturation
            && clean.blur_px == self.blur_px
    }
}

/// The built-in look presets: all 30 `FILTER_PRESETS` entries from
/// `packages/core/src/video/filter-presets.ts`, grouped by category
/// (web order within each category), mapped to `EffectState` slider
/// units (web `vignette`/`grain`/`sharpen`/`hue` effects dropped — see
/// the module docs).
pub const LOOK_PRESETS: &[LookPreset] = &[
    // --- cinematic -------------------------------------------------------
    LookPreset {
        id: "cinematic-teal-orange",
        name: "Teal & Orange",
        category: LookCategory::Cinematic,
        description: "Classic Hollywood color grade",
        // eq: contrast=1.15, saturation=1.1 (vignette dropped)
        brightness: 0.0,
        contrast: 15.0,
        saturation: 10.0,
        blur_px: 0.0,
    },
    LookPreset {
        id: "cinematic-noir",
        name: "Film Noir",
        category: LookCategory::Cinematic,
        description: "High contrast black & white",
        // eq: saturation=0, contrast=1.4, brightness=-0.05 (vignette/grain dropped)
        brightness: -5.0,
        contrast: 40.0,
        saturation: -100.0,
        blur_px: 0.0,
    },
    LookPreset {
        id: "cinematic-blockbuster",
        name: "Blockbuster",
        category: LookCategory::Cinematic,
        description: "Bold, punchy Hollywood look",
        // eq: contrast=1.2, saturation=1.15, brightness=0.05 (sharpen dropped)
        brightness: 5.0,
        contrast: 20.0,
        saturation: 15.0,
        blur_px: 0.0,
    },
    LookPreset {
        id: "cinematic-bleach-bypass",
        name: "Bleach Bypass",
        category: LookCategory::Cinematic,
        description: "Gritty, desaturated high contrast",
        // eq: saturation=0.45, contrast=1.35 (sharpen/vignette dropped)
        brightness: 0.0,
        contrast: 35.0,
        saturation: -55.0,
        blur_px: 0.0,
    },
    LookPreset {
        id: "cinematic-day-for-night",
        name: "Day for Night",
        category: LookCategory::Cinematic,
        description: "Cool moonlit night look",
        // eq: brightness=-0.18, contrast=1.2, saturation=0.7 (hue/vignette dropped)
        brightness: -18.0,
        contrast: 20.0,
        saturation: -30.0,
        blur_px: 0.0,
    },
    // --- vintage ---------------------------------------------------------
    LookPreset {
        id: "vintage-70s",
        name: "70s Retro",
        category: LookCategory::Vintage,
        description: "Warm, faded 1970s aesthetic",
        // eq: saturation=0.85, contrast=0.9, brightness=0.05 (grain dropped)
        brightness: 5.0,
        contrast: -10.0,
        saturation: -15.0,
        blur_px: 0.0,
    },
    LookPreset {
        id: "vintage-polaroid",
        name: "Polaroid",
        category: LookCategory::Vintage,
        description: "Classic instant photo look",
        // eq: contrast=1.1, saturation=0.9 (vignette dropped)
        brightness: 0.0,
        contrast: 10.0,
        saturation: -10.0,
        blur_px: 0.0,
    },
    LookPreset {
        id: "vintage-vhs",
        name: "VHS",
        category: LookCategory::Vintage,
        description: "Nostalgic VHS tape effect",
        // eq: saturation=0.8, contrast=1.15; gblur sigma=0.5 (grain dropped)
        brightness: 0.0,
        contrast: 15.0,
        saturation: -20.0,
        blur_px: 0.5,
    },
    LookPreset {
        id: "vintage-sepia",
        name: "Sepia",
        category: LookCategory::Vintage,
        description: "Classic sepia tone",
        // eq: saturation=0.3, contrast=1.05, brightness=0.1
        brightness: 10.0,
        contrast: 5.0,
        saturation: -70.0,
        blur_px: 0.0,
    },
    LookPreset {
        id: "vintage-faded-film",
        name: "Faded Film",
        category: LookCategory::Vintage,
        description: "Washed-out lifted blacks",
        // eq: contrast=0.82, saturation=0.8, brightness=0.08 (grain/vignette dropped)
        brightness: 8.0,
        contrast: -18.0,
        saturation: -20.0,
        blur_px: 0.0,
    },
    LookPreset {
        id: "vintage-super8",
        name: "Super 8",
        category: LookCategory::Vintage,
        description: "Warm grainy home-movie feel",
        // eq: saturation=1.1, contrast=1.08 (hue/grain/vignette dropped)
        brightness: 0.0,
        contrast: 8.0,
        saturation: 10.0,
        blur_px: 0.0,
    },
    // --- mood ------------------------------------------------------------
    LookPreset {
        id: "mood-dreamy",
        name: "Dreamy",
        category: LookCategory::Mood,
        description: "Soft, ethereal atmosphere",
        // eq: brightness=0.1, saturation=0.85, contrast=0.9; gblur sigma=1
        brightness: 10.0,
        contrast: -10.0,
        saturation: -15.0,
        blur_px: 1.0,
    },
    LookPreset {
        id: "mood-moody",
        name: "Moody",
        category: LookCategory::Mood,
        description: "Dark, atmospheric feel",
        // eq: brightness=-0.15, contrast=1.25, saturation=0.75 (vignette dropped)
        brightness: -15.0,
        contrast: 25.0,
        saturation: -25.0,
        blur_px: 0.0,
    },
    LookPreset {
        id: "mood-golden-hour",
        name: "Golden Hour",
        category: LookCategory::Mood,
        description: "Warm sunset lighting",
        // eq: brightness=0.1, saturation=1.2, contrast=1.05
        brightness: 10.0,
        contrast: 5.0,
        saturation: 20.0,
        blur_px: 0.0,
    },
    LookPreset {
        id: "mood-cold",
        name: "Cold Blue",
        category: LookCategory::Mood,
        description: "Cool, icy atmosphere",
        // eq: saturation=0.9, brightness=0.05, contrast=1.1
        brightness: 5.0,
        contrast: 10.0,
        saturation: -10.0,
        blur_px: 0.0,
    },
    LookPreset {
        id: "mood-sunset",
        name: "Sunset",
        category: LookCategory::Mood,
        description: "Warm golden glow",
        // eq: saturation=1.2, brightness=0.06, contrast=1.08 (hue/vignette dropped)
        brightness: 6.0,
        contrast: 8.0,
        saturation: 20.0,
        blur_px: 0.0,
    },
    LookPreset {
        id: "mood-winter-chill",
        name: "Winter Chill",
        category: LookCategory::Mood,
        description: "Cold, crisp blue tone",
        // eq: saturation=0.78, brightness=0.1, contrast=1.1 (hue dropped)
        brightness: 10.0,
        contrast: 10.0,
        saturation: -22.0,
        blur_px: 0.0,
    },
    LookPreset {
        id: "mood-dramatic",
        name: "Dramatic",
        category: LookCategory::Mood,
        description: "Moody high-contrast with vignette",
        // eq: contrast=1.3, saturation=0.85, brightness=-0.06 (vignette dropped)
        brightness: -6.0,
        contrast: 30.0,
        saturation: -15.0,
        blur_px: 0.0,
    },
    // --- color -----------------------------------------------------------
    LookPreset {
        id: "color-vibrant",
        name: "Vibrant",
        category: LookCategory::Color,
        description: "Punchy, saturated colors",
        // eq: saturation=1.4, contrast=1.15, brightness=0.05
        brightness: 5.0,
        contrast: 15.0,
        saturation: 40.0,
        blur_px: 0.0,
    },
    LookPreset {
        id: "color-muted",
        name: "Muted",
        category: LookCategory::Color,
        description: "Soft, desaturated palette",
        // eq: saturation=0.6, contrast=0.95, brightness=0.05
        brightness: 5.0,
        contrast: -5.0,
        saturation: -40.0,
        blur_px: 0.0,
    },
    LookPreset {
        id: "color-bw-classic",
        name: "B&W Classic",
        category: LookCategory::Color,
        description: "Timeless black & white",
        // eq: saturation=0, contrast=1.1
        brightness: 0.0,
        contrast: 10.0,
        saturation: -100.0,
        blur_px: 0.0,
    },
    LookPreset {
        id: "color-bw-high-contrast",
        name: "B&W High Contrast",
        category: LookCategory::Color,
        description: "Dramatic black & white",
        // eq: saturation=0, contrast=1.5, brightness=-0.05
        brightness: -5.0,
        contrast: 50.0,
        saturation: -100.0,
        blur_px: 0.0,
    },
    LookPreset {
        id: "color-pop",
        name: "Pop",
        category: LookCategory::Color,
        description: "Vivid, punchy colors",
        // eq: saturation=1.45, contrast=1.18 (sharpen dropped)
        brightness: 0.0,
        contrast: 18.0,
        saturation: 45.0,
        blur_px: 0.0,
    },
    LookPreset {
        id: "color-pastel",
        name: "Pastel",
        category: LookCategory::Color,
        description: "Soft, airy low-contrast tones",
        // eq: contrast=0.82, saturation=0.82, brightness=0.14
        brightness: 14.0,
        contrast: -18.0,
        saturation: -18.0,
        blur_px: 0.0,
    },
    // --- stylized --------------------------------------------------------
    LookPreset {
        id: "stylized-cyberpunk",
        name: "Cyberpunk",
        category: LookCategory::Stylized,
        description: "Neon-lit futuristic look",
        // eq: saturation=1.3, contrast=1.3 (vignette dropped)
        brightness: 0.0,
        contrast: 30.0,
        saturation: 30.0,
        blur_px: 0.0,
    },
    LookPreset {
        id: "stylized-comic",
        name: "Comic Book",
        category: LookCategory::Stylized,
        description: "Bold, graphic novel style",
        // eq: contrast=1.5, saturation=1.4 (sharpen dropped)
        brightness: 0.0,
        contrast: 50.0,
        saturation: 40.0,
        blur_px: 0.0,
    },
    LookPreset {
        id: "stylized-soft-glow",
        name: "Soft Glow",
        category: LookCategory::Stylized,
        description: "Romantic soft focus effect",
        // eq: brightness=0.15, contrast=0.85, saturation=0.9; gblur sigma=1.5
        brightness: 15.0,
        contrast: -15.0,
        saturation: -10.0,
        blur_px: 1.5,
    },
    LookPreset {
        id: "stylized-dreamscape",
        name: "Dreamscape",
        category: LookCategory::Stylized,
        description: "Hazy, glowing dream look",
        // eq: brightness=0.18, saturation=1.15, contrast=0.9; gblur sigma=2.5
        brightness: 18.0,
        contrast: -10.0,
        saturation: 15.0,
        blur_px: 2.5,
    },
    LookPreset {
        id: "stylized-hdr",
        name: "Crisp HDR",
        category: LookCategory::Stylized,
        description: "Hyper-detailed punchy clarity",
        // eq: contrast=1.25, saturation=1.2 (sharpen dropped)
        brightness: 0.0,
        contrast: 25.0,
        saturation: 20.0,
        blur_px: 0.0,
    },
    LookPreset {
        id: "stylized-matrix",
        name: "Matrix",
        category: LookCategory::Stylized,
        description: "Green-tinted digital dystopia",
        // eq: saturation=1.1, contrast=1.2, brightness=-0.05 (hue dropped)
        brightness: -5.0,
        contrast: 20.0,
        saturation: 10.0,
        blur_px: 0.0,
    },
];

/// Number of built-in look presets ([`LOOK_PRESETS`] length).
pub const PRESET_COUNT: usize = LOOK_PRESETS.len();

/// The built-in preset with `id`, if any (exact, case-sensitive).
pub fn preset_by_id(id: &str) -> Option<&'static LookPreset> {
    LOOK_PRESETS.iter().find(|preset| preset.id == id)
}

/// Alias for [`preset_by_id`].
pub fn look_preset_by_id(id: &str) -> Option<&'static LookPreset> {
    preset_by_id(id)
}

/// The built-in preset whose display `name` matches `name`, if any:
/// surrounding whitespace is trimmed and the comparison is exact but
/// case-insensitive against [`LookPreset::name`] (not `id`); a blank
/// (empty or all-whitespace) query returns `None`.
pub fn look_preset_by_name(name: &str) -> Option<&'static LookPreset> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return None;
    }
    LOOK_PRESETS
        .iter()
        .find(|preset| preset.name.eq_ignore_ascii_case(trimmed))
}

/// Display names of the built-in presets, in [`LOOK_PRESETS`] catalog
/// order (each entry is the corresponding [`LookPreset::name`]).
pub fn look_preset_names() -> Vec<&'static str> {
    LOOK_PRESETS.iter().map(|preset| preset.name).collect()
}

/// Distinct display category names of the built-in presets, in
/// first-appearance order over [`LOOK_PRESETS`] (each entry is the
/// corresponding [`LookCategory::label`]; for the lowercase wire ids
/// see [`LookCategory::as_str`]).
pub fn look_preset_category_names() -> Vec<&'static str> {
    let mut names: Vec<&'static str> = Vec::new();
    for preset in LOOK_PRESETS {
        let label = preset.category.label();
        if !names.contains(&label) {
            names.push(label);
        }
    }
    names
}

/// Presets in `category`, in [`LOOK_PRESETS`] (web) order.
pub fn presets_by_category(category: LookCategory) -> Vec<&'static LookPreset> {
    LOOK_PRESETS
        .iter()
        .filter(|preset| preset.category == category)
        .collect()
}

/// How many built-in presets `category` selects, counted from the data.
pub fn count_for_category(category: LookCategory) -> usize {
    LOOK_PRESETS
        .iter()
        .filter(|preset| preset.category == category)
        .count()
}

/// Apply `preset` to `state` in place (see [`LookPreset::apply_to`]):
/// replaces every adjustment with the preset's, enables the state, and
/// sanitizes. Pure: no rendering or export wiring.
pub fn apply_preset(state: &mut EffectState, preset: &LookPreset) {
    preset.apply_to(state);
}

/// Apply the built-in preset with `id` to `state` in place. Returns
/// `true` when the id matched a preset; an unknown id leaves `state`
/// untouched and returns `false`.
pub fn apply_preset_by_id(state: &mut EffectState, id: &str) -> bool {
    match preset_by_id(id) {
        Some(preset) => {
            apply_preset(state, preset);
            true
        }
        None => false,
    }
}

/// Bridge from a look preset to an [`crate::effects::EffectState`]:
/// assigns `preset.to_effect_state()` (enabled, with the preset's
/// adjustments) into `state` wholesale — no merging — then
/// [`EffectState::sanitize`]s in place. `to_effect_state` already
/// sanitizes, so the second sanitize is idempotent; it also clamps a
/// hand-built out-of-range preset (all built-in [`LOOK_PRESETS`] are
/// already in range). Equivalent to [`apply_preset`]; this spelling
/// avoids the `color::apply_preset` / `effects::apply_preset` name
/// collision. Pure: no rendering or export wiring.
pub fn apply_look_preset(state: &mut crate::effects::EffectState, preset: &LookPreset) {
    *state = preset.to_effect_state();
    state.sanitize();
}

/// Apply the built-in look preset with `id` to `state` in place (see
/// [`apply_look_preset`]). Returns `true` when the id matched a preset
/// (exact, case-sensitive, via [`preset_by_id`]); an unknown id leaves
/// `state` untouched and returns `false`. Equivalent to
/// [`apply_preset_by_id`].
pub fn apply_look_preset_by_id(state: &mut crate::effects::EffectState, id: &str) -> bool {
    match preset_by_id(id) {
        Some(preset) => {
            apply_look_preset(state, preset);
            true
        }
        None => false,
    }
}

/// Render the color grading panel into `ui`: one labelled grid of preset
/// buttons per category (3 per row, the active preset highlighted, its
/// web description as the hover text). Clicking a button applies that
/// preset to `state` in place (see [`LookPreset::apply_to`]); nothing
/// else is wired up here.
pub fn render_color_panel(ui: &mut Ui, state: &mut EffectState) {
    ui.heading("Color Grading");
    ui.separator();

    // The currently applied preset (for button highlighting), resolved
    // before the grids so no borrow of `state` is held across them.
    let active_id: Option<&'static str> = LOOK_PRESETS
        .iter()
        .find(|preset| preset.matches_state(state))
        .map(|preset| preset.id);

    let mut clicked: Option<&'static LookPreset> = None;
    for category in LookCategory::ALL.iter().copied() {
        let presets = presets_by_category(category);
        ui.label(format!(
            "{} ({})",
            category.label(),
            count_for_category(category)
        ));
        let grid_id = match category {
            LookCategory::Cinematic => "look_presets_cinematic",
            LookCategory::Vintage => "look_presets_vintage",
            LookCategory::Mood => "look_presets_mood",
            LookCategory::Color => "look_presets_color",
            LookCategory::Stylized => "look_presets_stylized",
        };
        Grid::new(grid_id)
            .num_columns(PRESETS_PER_ROW)
            .spacing([6.0, 6.0])
            .show(ui, |ui| {
                for (index, preset) in presets.iter().enumerate() {
                    if ui
                        .selectable_label(active_id == Some(preset.id), preset.name)
                        .on_hover_text(preset.description)
                        .clicked()
                        && clicked.is_none()
                    {
                        clicked = Some(preset);
                    }
                    if (index + 1) % PRESETS_PER_ROW == 0 {
                        ui.end_row();
                    }
                }
            });
        ui.add_space(4.0);
    }

    if let Some(preset) = clicked {
        apply_preset(state, preset);
    }
}

/// Alias for [`render_color_panel`].
pub fn render_look_presets_panel(ui: &mut Ui, state: &mut EffectState) {
    render_color_panel(ui, state);
}

// --- histogram scope -------------------------------------------------------

/// Height (points) allocated by [`render_histogram_section`].
pub const HISTOGRAM_HEIGHT: f32 = 96.0;
/// Background painted behind the histogram curves (cf. waveform meter track).
/// The dark-branch slab colour: [`paint_histogram`] paints the themed
/// [`scope_slab_colors`] background instead of this constant directly
/// (equal to it in dark mode; see there).
pub const HISTOGRAM_BACKGROUND_COLOR: Color32 = Color32::from_rgb(0x33, 0x3a, 0x45);
/// Stroke color of the red channel curve in [`paint_histogram`].
pub const HISTOGRAM_RED_COLOR: Color32 = Color32::from_rgb(0xff, 0x00, 0x00);
/// Stroke color of the green channel curve in [`paint_histogram`].
pub const HISTOGRAM_GREEN_COLOR: Color32 = Color32::from_rgb(0x00, 0xff, 0x00);
/// Stroke color of the blue channel curve in [`paint_histogram`].
pub const HISTOGRAM_BLUE_COLOR: Color32 = Color32::from_rgb(0x00, 0x00, 0xff);

/// Blend `color` toward black by `amount` (0 = unchanged, 1 = black;
/// `amount` clamped to `0.0..=1.0`) — the same local derivation as
/// `timeline_palette`'s helpers in `timeline.rs`.
fn scope_slab_darken(color: Color32, amount: f32) -> Color32 {
    let amount = amount.clamp(0.0, 1.0);
    let blend = |channel: u8| (channel as f32 * (1.0 - amount)).round().clamp(0.0, 255.0) as u8;
    Color32::from_rgb(blend(color.r()), blend(color.g()), blend(color.b()))
}

/// Theme-aware scope-slab chrome colours (T2256, theme audit finding 3):
/// `(background, grid)` for the histogram/vectorscope slabs painted by
/// [`paint_histogram`] / [`paint_vectorscope`], mirroring
/// `timeline_palette` (T2235) in `timeline.rs`. The dark branch returns
/// the EXACT legacy hardcoded colours (background
/// [`HISTOGRAM_BACKGROUND_COLOR`] / [`VECTORSCOPE_BACKGROUND_COLOR`],
/// both `0x33, 0x3a, 0x45`; grid `52, 52, 60`, the legacy chrome grid
/// grey cf. the timeline's `grid_line`) so dark rendering is unchanged;
/// the light branch seeds from egui's stock light visuals —
/// `Visuals::light().panel_fill` darkened by `0.07` (cf. the timeline's
/// light `track_row_alt`) for the recessed slab background and
/// `Visuals::light().code_bg_color` darkened by `0.25` (cf. its light
/// `border`) for the grid tone. Neither scope currently paints
/// gridlines, so the paint entry points consume only the background
/// component (`.0`), threaded via `ui.visuals().dark_mode`; the grid
/// component is pinned here for the palette's completeness. Semantic/
/// data colours are deliberately NOT in here: the histogram channel
/// traces ([`HISTOGRAM_RED_COLOR`] and friends) and the vectorscope
/// bin colour ([`VECTORSCOPE_BIN_COLOR`], alpha-scaled per bin) keep
/// their hues in both themes. Pure.
pub(crate) fn scope_slab_colors(dark: bool) -> (Color32, Color32) {
    if dark {
        (
            Color32::from_rgb(0x33, 0x3a, 0x45),
            Color32::from_rgb(52, 52, 60),
        )
    } else {
        let visuals = egui::Visuals::light();
        (
            scope_slab_darken(visuals.panel_fill, 0.07),
            scope_slab_darken(visuals.code_bg_color, 0.25),
        )
    }
}

/// Per-channel 256-bin histogram of an RGBA frame: counts of each
/// byte value in the red/green/blue channels plus a Rec.709 luma
/// channel (see [`histogram_from_rgba`] for the exact luma formula).
/// Bin `i` of every array holds the number of pixels whose channel
/// value is `i`; alpha is never counted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RgbaHistogram {
    /// Counts per red byte value (`0..=255`).
    pub red: [u32; 256],
    /// Counts per green byte value (`0..=255`).
    pub green: [u32; 256],
    /// Counts per blue byte value (`0..=255`).
    pub blue: [u32; 256],
    /// Counts per Rec.709 luma value (`0..=255`, see [`histogram_from_rgba`]).
    pub luma: [u32; 256],
    /// Pixels counted (`width * height` for [`histogram_from_rgba`]
    /// results; the sum of any one channel's bins for those too).
    pub total_pixels: u64,
}

impl Default for RgbaHistogram {
    fn default() -> Self {
        Self {
            red: [0; 256],
            green: [0; 256],
            blue: [0; 256],
            luma: [0; 256],
            total_pixels: 0,
        }
    }
}

impl RgbaHistogram {
    /// Largest bin count across the RGB channels (the luma channel is
    /// deliberately excluded): the normaliser for [`paint_histogram`].
    /// `0` for an all-zero histogram.
    pub fn max_value(&self) -> u32 {
        self.red
            .iter()
            .chain(self.green.iter())
            .chain(self.blue.iter())
            .copied()
            .max()
            .unwrap_or(0)
    }

    /// Luma percentile for auto-levels: the smallest luma bin whose
    /// cumulative count reaches `ceil(p * N)` (`N` = total luma count,
    /// at least 1), so `p = 0.0` yields the first occupied bin, `p =
    /// 0.5` the median bin, and `p = 1.0` the last occupied bin.
    ///
    /// `p` is clamped to `0.0..=1.0` (`NaN` counts as `0.0`, like
    /// `waveform::clamp01`). An empty histogram (no luma counts,
    /// including `total_pixels == 0`) yields `0`.
    pub fn percentile_luma(&self, p: f32) -> u8 {
        let total: u64 = self.luma.iter().map(|&count| u64::from(count)).sum();
        if total == 0 {
            return 0;
        }
        let p = if p.is_nan() { 0.0 } else { p.clamp(0.0, 1.0) };
        let threshold = ((f64::from(p) * total as f64).ceil() as u64).max(1).min(total);
        let mut cumulative: u64 = 0;
        for (bin, &count) in self.luma.iter().enumerate() {
            cumulative += u64::from(count);
            if cumulative >= threshold {
                return bin as u8;
            }
        }
        // Unreachable: `threshold <= total` and the bins sum to `total`.
        255
    }
}

/// Rec.709 luma of one pixel, rounded to the nearest integer (half
/// away from zero, via `f32::round`) and clamped to `0..=255` — the
/// coefficients sum to 1.0, so in-range inputs stay in range up to
/// floating-point rounding, which the round/clamp absorbs.
fn luma_rec709(red: u8, green: u8, blue: u8) -> u8 {
    let luma = 0.2126 * f32::from(red) + 0.7152 * f32::from(green) + 0.0722 * f32::from(blue);
    luma.round().clamp(0.0, 255.0) as u8
}

/// Builds the [`RgbaHistogram`] of the `width` x `height` packed RGBA
/// frame in `rgba` (stride 4, byte order R, G, B, A; alpha ignored).
///
/// The luma bin of a pixel is Rec.709 luma
/// `0.2126*R + 0.7152*G + 0.0722*B`, rounded to nearest and clamped
/// to `0..=255` (see `luma_rec709`).
///
/// Returns `None` when `width` or `height` is `0`, when
/// `width * height * 4` overflows (checked arithmetic), or when
/// `rgba` holds fewer than `width * height * 4` bytes. Bytes beyond
/// the first `width * height` pixels — including a trailing
/// incomplete pixel — are ignored.
pub fn histogram_from_rgba(rgba: &[u8], width: u32, height: u32) -> Option<RgbaHistogram> {
    if width == 0 || height == 0 {
        return None;
    }
    let pixel_count = (width as usize).checked_mul(height as usize)?;
    let byte_len = pixel_count.checked_mul(4)?;
    if rgba.len() < byte_len {
        return None;
    }
    let mut hist = RgbaHistogram {
        total_pixels: pixel_count as u64,
        ..RgbaHistogram::default()
    };
    for pixel in rgba[..byte_len].chunks_exact(4) {
        let (red, green, blue) = (pixel[0], pixel[1], pixel[2]);
        hist.red[red as usize] += 1;
        hist.green[green as usize] += 1;
        hist.blue[blue as usize] += 1;
        hist.luma[luma_rec709(red, green, blue) as usize] += 1;
    }
    Some(hist)
}

/// Shadows/midtones/highlights fractions of `bins` (T1904): the share
/// of the total bin count falling in each third of the bin-index
/// range, returned as `(shadows, midtones, highlights)`.
///
/// `bins` is the actual bin type of [`RgbaHistogram`] /
/// [`histogram_from_rgba`] (`u32` counts, e.g. `&hist.luma` coerced
/// from `[u32; 256]`). With `n = bins.len()` the zones are the
/// following index ranges (integer division): shadows
/// `0..n / 3`, midtones `n / 3..2 * n / 3`, highlights
/// `2 * n / 3..n`. For the usual 256 bins that is shadows `0..85`,
/// midtones `85..170` and highlights `170..256`.
///
/// Each fraction is its zone sum over the sum of all bins, so a
/// non-empty total yields fractions summing to 1. When the total is
/// `0` — an empty slice or all-zero bins — the result is
/// `(0.0, 0.0, 0.0)` rather than a division by zero. Zone sums are
/// accumulated in `u64`, so large `u32` counts cannot overflow them.
pub fn histogram_zone_fractions(bins: &[u32]) -> (f64, f64, f64) {
    let shadow_end = bins.len() / 3;
    let midtone_end = bins.len().saturating_mul(2) / 3;
    let zone_sum = |zone: &[u32]| -> f64 {
        zone.iter().map(|&count| u64::from(count)).sum::<u64>() as f64
    };
    let shadows = zone_sum(&bins[..shadow_end]);
    let midtones = zone_sum(&bins[shadow_end..midtone_end]);
    let highlights = zone_sum(&bins[midtone_end..]);
    let total = shadows + midtones + highlights;
    if total == 0.0 {
        return (0.0, 0.0, 0.0);
    }
    (shadows / total, midtones / total, highlights / total)
}

/// One-line zone summary of `bins` (T1904): exactly
/// `"Shadows {s:.0}% · Midtones {m:.0}% · Highlights {h:.0}%"`, where
/// each percentage is the corresponding [`histogram_zone_fractions`]
/// fraction multiplied by `100` and formatted with `{:.0}` (rounded
/// to the nearest whole percent; the displayed values can therefore
/// sum to 99 or 101). An empty or all-zero `bins` yields
/// `"Shadows 0% · Midtones 0% · Highlights 0%"`.
pub fn histogram_summary_label(bins: &[u32]) -> String {
    let (shadows, midtones, highlights) = histogram_zone_fractions(bins);
    format!(
        "Shadows {:.0}% · Midtones {:.0}% · Highlights {:.0}%",
        shadows * 100.0,
        midtones * 100.0,
        highlights * 100.0
    )
}

/// Pure curve geometry behind [`paint_histogram`]: one point per bin,
/// `x` spanning `rect` left-to-right for bins `0..=255` and `y` rising
/// from `rect`'s bottom by `count / max` of its height (`max == 0`
/// flattens every point onto the bottom edge). Counts above `max`
/// are not clamped here; painting passes [`RgbaHistogram::max_value`].
fn histogram_channel_points(rect: Rect, bins: &[u32; 256], max: u32) -> Vec<Pos2> {
    let mut points = Vec::with_capacity(bins.len());
    for (bin, &count) in bins.iter().enumerate() {
        let x = rect.left() + bin as f32 * rect.width() / 255.0;
        let fraction = if max == 0 {
            0.0
        } else {
            count as f32 / max as f32
        };
        let y = rect.bottom() - fraction * rect.height();
        points.push(Pos2::new(x, y));
    }
    points
}

/// Paints the RGB curves of `hist` as line strips over a themed
/// scope-slab track ([`scope_slab_colors`] fed by
/// `ui.visuals().dark_mode`; the exact `HISTOGRAM_BACKGROUND_COLOR`
/// in dark mode) in an exact-size `size` rect,
/// each bin normalised to [`RgbaHistogram::max_value`] (shared across
/// channels, so relative channel heights stay comparable). A
/// non-finite or non-positive `size` paints nothing and allocates
/// nothing; an all-zero histogram paints only the background track.
pub fn paint_histogram(ui: &mut Ui, hist: &RgbaHistogram, size: Vec2) {
    if !size.x.is_finite() || !size.y.is_finite() || size.x <= 0.0 || size.y <= 0.0 {
        return;
    }
    let (rect, _response) = ui.allocate_exact_size(size, egui::Sense::hover());
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }
    let painter = ui.painter();
    let (slab_bg, _slab_grid) = scope_slab_colors(ui.visuals().dark_mode);
    painter.rect_filled(rect, Rounding::ZERO, slab_bg);
    let max = hist.max_value();
    if max == 0 {
        return;
    }
    for (bins, color) in [
        (&hist.red, HISTOGRAM_RED_COLOR),
        (&hist.green, HISTOGRAM_GREEN_COLOR),
        (&hist.blue, HISTOGRAM_BLUE_COLOR),
    ] {
        painter.add(Shape::Path(PathShape::line(
            histogram_channel_points(rect, bins, max),
            Stroke::new(1.0_f32, color),
        )));
    }
}

/// The histogram scope section for the color panel layout: a
/// "Histogram" collapsible header (open by default, following the
/// inspector's section pattern) painting [`paint_histogram`] at
/// [`HISTOGRAM_HEIGHT`] over the available width, or a placeholder
/// label when `hist` counts no pixels. Call it inside the same panel
/// as [`render_color_panel`], with a histogram built by the
/// integrator from the preview-frame grab bytes.
pub fn render_histogram_section(ui: &mut Ui, hist: &RgbaHistogram) {
    let _ = egui::CollapsingHeader::new("Histogram")
        .default_open(true)
        .show(ui, |ui| {
            if hist.total_pixels == 0 {
                ui.label("No preview frame.");
            } else {
                paint_histogram(ui, hist, Vec2::new(ui.available_width(), HISTOGRAM_HEIGHT));
            }
        });
}

/// [`render_color_panel`] plus the [`render_histogram_section`] below
/// it, in one call. Convenience wrapper for integrators holding both
/// the [`EffectState`] and a preview-derived histogram; the original
/// panel signature is unchanged.
pub fn render_color_panel_with_histogram(
    ui: &mut Ui,
    state: &mut EffectState,
    hist: &RgbaHistogram,
) {
    render_color_panel(ui, state);
    ui.add_space(4.0);
    render_histogram_section(ui, hist);
}

// --- vectorscope scope -----------------------------------------------------

/// Smallest grid accepted by [`vectorscope_from_rgba`] (smaller nonzero
/// grids are clamped up to this).
pub const VECTORSCOPE_MIN_GRID: usize = 16;
/// Largest grid accepted by [`vectorscope_from_rgba`] (larger grids are
/// clamped down to this).
pub const VECTORSCOPE_MAX_GRID: usize = 256;
/// Largest painted grid, per axis, in [`paint_vectorscope`]: finer data
/// grids are painted through aggregated blocks of a documented stride
/// (see that function), bounding the painter to at most
/// `VECTORSCOPE_MAX_PAINT_GRID * VECTORSCOPE_MAX_PAINT_GRID` rects.
pub const VECTORSCOPE_MAX_PAINT_GRID: usize = 128;
/// Height (points) allocated by [`render_vectorscope_section`].
pub const VECTORSCOPE_HEIGHT: f32 = 160.0;
/// Background painted behind the vectorscope bins (same dark track as
/// the histogram). The dark-branch slab colour: [`paint_vectorscope`]
/// paints the themed [`scope_slab_colors`] background instead of this
/// constant directly (equal to it in dark mode; see there).
pub const VECTORSCOPE_BACKGROUND_COLOR: Color32 = Color32::from_rgb(0x33, 0x3a, 0x45);
/// Base colour of the painted bins in [`paint_vectorscope`]; the alpha
/// of each bin rect scales with its normalized count over this colour.
pub const VECTORSCOPE_BIN_COLOR: Color32 = Color32::from_rgb(0x00, 0xff, 0x00);

/// Cb/Cr density grid of an RGBA frame: a `grid` x `grid` histogram of
/// the BT.601 chroma of every pixel (see [`vectorscope_from_rgba`] for
/// the formula), as produced by [`vectorscope_from_rgba`].
///
/// Bin semantics: `bins` has `grid * grid` entries and the bin index is
/// `cr_row * grid + cb_col`, where `cb_col` (`0..grid`) increases with
/// Cb (`0` = lowest Cb at the left edge, `grid - 1` = highest Cb at the
/// right edge) and `cr_row` (`0..grid`) increases with Cr (`0` = lowest
/// Cr, `grid - 1` = highest Cr). [`paint_vectorscope`] flips the row
/// axis when painting so +Cr points up and +Cb points right; grey
/// pixels (Cb = Cr = 128) land on the centre bin(s).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VectorscopeData {
    /// Per-bin pixel counts, `grid * grid` entries, indexed
    /// `cr_row * grid + cb_col` (see the struct docs).
    pub bins: Vec<u32>,
    /// Grid side length (the clamped grid of [`vectorscope_from_rgba`];
    /// `0` for a default/empty value).
    pub grid: usize,
    /// Pixels counted (`width * height` for [`vectorscope_from_rgba`]
    /// results; the sum of `bins` for those too).
    pub total: u64,
}

impl VectorscopeData {
    /// Largest bin count: the normaliser for [`paint_vectorscope`].
    /// `0` for an all-zero (or empty) grid.
    pub fn max_bin(&self) -> u32 {
        self.bins.iter().copied().max().unwrap_or(0)
    }
}

/// BT.601 chroma of one pixel (before binning):
/// `Cb = 128 - 0.168736*R - 0.331264*G + 0.5*B` and
/// `Cr = 128 + 0.5*R - 0.418688*G - 0.081312*B`, with `R`/`G`/`B` the
/// byte values as floats. The coefficients of each row sum to `0`
/// (Cb: `-0.168736 - 0.331264 + 0.5`; Cr: `0.5 - 0.418688 - 0.081312`),
/// so any grey pixel (`R == G == B`) yields exactly `Cb = Cr = 128`.
fn cb_cr_bt601(red: u8, green: u8, blue: u8) -> (f32, f32) {
    let (red, green, blue) = (f32::from(red), f32::from(green), f32::from(blue));
    let cb = 128.0 - 0.168736 * red - 0.331264 * green + 0.5 * blue;
    let cr = 128.0 + 0.5 * red - 0.418688 * green - 0.081312 * blue;
    (cb, cr)
}

/// Bin coordinate (`0..grid`) of one chroma value along one axis: the
/// value is rounded to the nearest integer and clamped to `0..=255`
/// (absorbing out-of-range results such as a saturated channel's
/// `255.5`), then scaled by `grid / 256` and truncated toward zero,
/// clamped to the last bin. Grey (`128`) maps to `grid / 2` — the exact
/// centre bin for odd grids.
fn vectorscope_axis_bin(value: f32, grid: usize) -> usize {
    debug_assert!(grid > 0);
    let value = value.round().clamp(0.0, 255.0);
    (((value * grid as f32) / 256.0) as usize).min(grid - 1)
}

/// Bin index of one `(Cb, Cr)` pair: `cr_row * grid + cb_col` (see
/// [`VectorscopeData`]).
fn vectorscope_bin_index(cb: f32, cr: f32, grid: usize) -> usize {
    vectorscope_axis_bin(cr, grid) * grid + vectorscope_axis_bin(cb, grid)
}

/// Builds the [`VectorscopeData`] of the `width` x `height` packed RGBA
/// frame in `rgba` (stride 4, byte order R, G, B, A; alpha ignored).
///
/// Per pixel the BT.601 chroma (see `cb_cr_bt601`) is
/// `Cb = 128 - 0.168736*R - 0.331264*G + 0.5*B` and
/// `Cr = 128 + 0.5*R - 0.418688*G - 0.081312*B`, rounded and clamped to
/// `0..=255`, then binned by `vectorscope_axis_bin` into
/// `cb_col`/`cr_row` and accumulated at `cr_row * grid + cb_col`.
///
/// `grid` is clamped to `16..=256` ([`VECTORSCOPE_MIN_GRID`]..=
/// [`VECTORSCOPE_MAX_GRID`]): a nonzero grid below/above the range uses
/// the nearest bound (and the clamped value is stored in the result),
/// while `grid == 0` is invalid and yields `None`.
///
/// Returns `None` when `width` or `height` is `0`, when `grid == 0`,
/// when `width * height * 4` overflows (checked arithmetic), or when
/// `rgba` holds fewer than `width * height * 4` bytes — the same
/// buffer checks as [`histogram_from_rgba`]. Bytes beyond the first
/// `width * height` pixels — including a trailing incomplete pixel —
/// are ignored.
pub fn vectorscope_from_rgba(
    rgba: &[u8],
    width: u32,
    height: u32,
    grid: usize,
) -> Option<VectorscopeData> {
    if width == 0 || height == 0 || grid == 0 {
        return None;
    }
    let pixel_count = (width as usize).checked_mul(height as usize)?;
    let byte_len = pixel_count.checked_mul(4)?;
    if rgba.len() < byte_len {
        return None;
    }
    let grid = grid.clamp(VECTORSCOPE_MIN_GRID, VECTORSCOPE_MAX_GRID);
    let mut data = VectorscopeData {
        // `grid <= 256`, so `grid * grid` cannot overflow.
        bins: vec![0; grid * grid],
        grid,
        total: pixel_count as u64,
    };
    for pixel in rgba[..byte_len].chunks_exact(4) {
        let (cb, cr) = cb_cr_bt601(pixel[0], pixel[1], pixel[2]);
        data.bins[vectorscope_bin_index(cb, cr, grid)] += 1;
    }
    Some(data)
}

/// Stride (in data bins) of one painted block in [`paint_vectorscope`]:
/// `1` for grids up to [`VECTORSCOPE_MAX_PAINT_GRID`], otherwise the
/// smallest stride keeping the painted grid at or below the cap.
fn vectorscope_paint_stride(grid: usize) -> usize {
    if grid <= VECTORSCOPE_MAX_PAINT_GRID {
        1
    } else {
        grid.div_ceil(VECTORSCOPE_MAX_PAINT_GRID)
    }
}

/// Summed count of the `stride` x `stride` data-bin block at painted
/// block (`cb_block`, `cr_block`) (edge blocks are clipped to the grid).
/// Assumes a well-formed `data` (`bins.len() == grid * grid`), as
/// checked by [`paint_vectorscope`] before calling.
fn vectorscope_block_count(
    data: &VectorscopeData,
    cb_block: usize,
    cr_block: usize,
    stride: usize,
) -> u32 {
    let cb_start = cb_block * stride;
    let cr_start = cr_block * stride;
    let cb_end = (cb_start + stride).min(data.grid);
    let cr_end = (cr_start + stride).min(data.grid);
    let mut count = 0_u32;
    for cr_row in cr_start..cr_end {
        for cb_col in cb_start..cb_end {
            count += data.bins[cr_row * data.grid + cb_col];
        }
    }
    count
}

/// Paints the bins of `data` as filled rects over a themed
/// scope-slab track ([`scope_slab_colors`] fed by
/// `ui.visuals().dark_mode`; the exact `VECTORSCOPE_BACKGROUND_COLOR`
/// in dark mode) in an exact-size `size` rect:
/// each bin's alpha is its count normalized by the largest painted
/// block count (`1..=255`, so the densest bin is opaque and fainter
/// bins blend toward the background). +Cb points right and +Cr points
/// up (the data's ascending `cr_row` axis is flipped to screen rows).
///
/// Grids finer than [`VECTORSCOPE_MAX_PAINT_GRID`] (128) per axis are
/// painted through a stride: bins are grouped into
/// `stride` x `stride` blocks (`stride = ceil(grid / 128)`, counts
/// summed, normalization over the largest block sum) and each block is
/// one rect, so painting issues at most `128 * 128` rects however fine
/// the data grid is. Empty bins/blocks are skipped.
///
/// A non-finite or non-positive `size` paints nothing and allocates
/// nothing. An inconsistent `data` (empty grid, or
/// `bins.len() != grid * grid`) and an all-zero grid paint only the
/// background track.
pub fn paint_vectorscope(ui: &mut Ui, data: &VectorscopeData, size: Vec2) {
    if !size.x.is_finite() || !size.y.is_finite() || size.x <= 0.0 || size.y <= 0.0 {
        return;
    }
    let (rect, _response) = ui.allocate_exact_size(size, egui::Sense::hover());
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }
    let painter = ui.painter();
    let (slab_bg, _slab_grid) = scope_slab_colors(ui.visuals().dark_mode);
    painter.rect_filled(rect, Rounding::ZERO, slab_bg);
    if data.grid == 0 || data.grid.checked_mul(data.grid) != Some(data.bins.len()) {
        return;
    }
    let stride = vectorscope_paint_stride(data.grid);
    let paint_grid = data.grid.div_ceil(stride);
    // Normaliser: largest block sum (the single-bin max when stride 1).
    let mut block_max = 0_u32;
    for cr_block in 0..paint_grid {
        for cb_block in 0..paint_grid {
            block_max = block_max.max(vectorscope_block_count(data, cb_block, cr_block, stride));
        }
    }
    if block_max == 0 {
        return;
    }
    let cell_width = rect.width() / data.grid as f32;
    let cell_height = rect.height() / data.grid as f32;
    for screen_row in 0..paint_grid {
        // Screen rows run top-to-bottom; data `cr_row` runs
        // lowest-Cr first, so flip: the top row is the highest Cr.
        let cr_block = paint_grid - 1 - screen_row;
        for cb_block in 0..paint_grid {
            let count = vectorscope_block_count(data, cb_block, cr_block, stride);
            if count == 0 {
                continue;
            }
            let cb_start = cb_block * stride;
            let cr_start = cr_block * stride;
            let block_cols = stride.min(data.grid - cb_start);
            let block_rows = stride.min(data.grid - cr_start);
            let block_width = block_cols as f32 * cell_width;
            let block_height = block_rows as f32 * cell_height;
            // Top edge of the block: `cr_start + block_rows` cells above the bottom.
            let top = rect.bottom() - (cr_start + block_rows) as f32 * cell_height;
            let block_rect = Rect::from_min_size(
                Pos2::new(rect.left() + cb_start as f32 * cell_width, top),
                Vec2::new(block_width, block_height),
            );
            let fraction = count as f32 / block_max as f32;
            let alpha = ((fraction * 255.0).round() as i32).clamp(1, 255) as u8;
            let color = Color32::from_rgba_unmultiplied(
                VECTORSCOPE_BIN_COLOR.r(),
                VECTORSCOPE_BIN_COLOR.g(),
                VECTORSCOPE_BIN_COLOR.b(),
                alpha,
            );
            painter.rect_filled(block_rect, Rounding::ZERO, color);
        }
    }
}

/// The vectorscope section for the color panel layout: a "Vectorscope"
/// collapsible header (open by default, following the inspector's
/// section pattern — cf. [`render_histogram_section`]) painting
/// [`paint_vectorscope`] at [`VECTORSCOPE_HEIGHT`] over the available
/// width, or a placeholder label when `data` counts no pixels. Call it
/// inside the same panel as [`render_color_panel`], with a vectorscope
/// built by the integrator from the preview-frame grab bytes (the
/// one-call convenience form is
/// [`render_color_panel_with_vectorscope`]; [`render_color_panel`]'s
/// own signature is unchanged).
pub fn render_vectorscope_section(ui: &mut Ui, data: &VectorscopeData) {
    let _ = egui::CollapsingHeader::new("Vectorscope")
        .default_open(true)
        .show(ui, |ui| {
            if data.total == 0 {
                ui.label("No preview frame.");
            } else {
                paint_vectorscope(ui, data, Vec2::new(ui.available_width(), VECTORSCOPE_HEIGHT));
            }
        });
}

/// [`render_color_panel`] plus the [`render_vectorscope_section`] below
/// it, in one call. Convenience wrapper for integrators holding both
/// the [`EffectState`] and a preview-derived vectorscope; the original
/// panel signature is unchanged.
pub fn render_color_panel_with_vectorscope(
    ui: &mut Ui,
    state: &mut EffectState,
    data: &VectorscopeData,
) {
    render_color_panel(ui, state);
    ui.add_space(4.0);
    render_vectorscope_section(ui, data);
}

// --- white-balance scope ---------------------------------------------------

/// Smallest accepted colour temperature for [`kelvin_to_rgb_gains`] /
/// [`apply_white_balance`] (finite inputs below this clamp up to it).
pub const WHITE_BALANCE_MIN_KELVIN: f64 = 1000.0;
/// Largest accepted colour temperature for [`kelvin_to_rgb_gains`] /
/// [`apply_white_balance`] (finite inputs above this clamp down to it).
pub const WHITE_BALANCE_MAX_KELVIN: f64 = 40_000.0;
/// Neutral reference temperature: non-finite (`NaN`/infinite) kelvin
/// inputs fall back to this (approximate daylight, gains ≈ `(1, 1, 1)`
/// at zero tint).
pub const WHITE_BALANCE_DEFAULT_KELVIN: f64 = 6500.0;
/// Tint strength: the peak green-gain change at `tint == ±1.0` is a
/// factor of `1.0 - WHITE_BALANCE_TINT_STRENGTH * tint` (i.e. `0.75`
/// for `tint == 1.0`, `1.25` for `tint == -1.0`).
pub const WHITE_BALANCE_TINT_STRENGTH: f32 = 0.25;
/// Threshold for [`kelvin_is_warm`]: sanitized kelvin strictly below
/// this is reported as warm. UI convention choice (documented here
/// as such, per T1926): a labelling heuristic for UI callers, not a
/// colourimetric/physical boundary and not derived from a spec —
/// integrators needing a different cut-off should compare against
/// their own threshold instead of relying on this one.
pub const WHITE_BALANCE_WARM_THRESHOLD_KELVIN: f64 = 4500.0;

/// Sanitized kelvin for [`kelvin_to_rgb_gains`]: non-finite values
/// become [`WHITE_BALANCE_DEFAULT_KELVIN`], finite values clamp to
/// `1000.0..=40000.0`.
fn sanitize_white_balance_kelvin(kelvin: f64) -> f64 {
    if kelvin.is_finite() {
        kelvin.clamp(WHITE_BALANCE_MIN_KELVIN, WHITE_BALANCE_MAX_KELVIN)
    } else {
        WHITE_BALANCE_DEFAULT_KELVIN
    }
}

/// Display label for a colour temperature: the sanitized kelvin
/// (see [`sanitize_white_balance_kelvin`]: non-finite falls back to
/// [`WHITE_BALANCE_DEFAULT_KELVIN`] = 6500 K, finite clamps to
/// `1000.0..=40000.0`) rounded to the nearest integer and suffixed
/// with `K`, e.g. `"6500K"`. Rounding is half away from zero
/// (`f64::round`): `3200.6 -> "3201K"`, `3200.5 -> "3201K"`,
/// `3200.4 -> "3200K"`. The WB slider currently formats inline via
/// egui's `.suffix("K")`; this is the pure helper for non-egui
/// callers (and tests) that need the same text without egui.
pub fn kelvin_label(kelvin: f64) -> String {
    // Sanitized range is finite and positive (1000..=40000), so the
    // `i64` cast cannot saturate or go negative.
    format!("{}K", sanitize_white_balance_kelvin(kelvin).round() as i64)
}

/// Whether a colour temperature counts as warm for UI purposes:
/// sanitized kelvin (see [`sanitize_white_balance_kelvin`]) strictly
/// below [`WHITE_BALANCE_WARM_THRESHOLD_KELVIN`] (4500 K). The
/// threshold is a documented UI convention choice, not a physical
/// boundary — see that constant. Comparison uses the sanitized
/// *unrounded* value, so e.g. `4499.6` is warm even though
/// [`kelvin_label`] rounds it to `"4500K"`, while `4500.0` itself
/// is not warm. Non-finite input sanitizes to 6500 K, hence not warm.
pub fn kelvin_is_warm(kelvin: f64) -> bool {
    sanitize_white_balance_kelvin(kelvin) < WHITE_BALANCE_WARM_THRESHOLD_KELVIN
}

/// Sanitized tint for [`kelvin_to_rgb_gains`]: non-finite values
/// become neutral (`0.0`), finite values clamp to `-1.0..=1.0`.
fn sanitize_white_balance_tint(tint: f32) -> f32 {
    if tint.is_finite() {
        tint.clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

/// Tanner Helland blackbody RGB approximation for a sanitized kelvin
/// (see [`sanitize_white_balance_kelvin`]; callers sanitize first):
/// with `t = kelvin / 100`, each channel is an empirical fit clamped
/// to `0.0..=255.0` — red is `255` up to `t = 66` then a power law in
/// `t - 60`, green is logarithmic in `t` up to `66` then a power law,
/// and blue is `0` up to `t = 19`, logarithmic in `t - 10` up to `66`,
/// then `255`. This is a cheap fit for display RGB, not a Planckian
/// computation through CIE XYZ.
fn blackbody_rgb_tanner_helland(kelvin: f64) -> (f64, f64, f64) {
    let t = kelvin / 100.0;
    let red = if t <= 66.0 {
        255.0
    } else {
        329.698_727_446 * (t - 60.0).powf(-0.133_204_759_2)
    };
    let green = if t <= 66.0 {
        99.470_802_586_1 * t.ln() - 161.119_568_166_1
    } else {
        288.122_169_528_3 * (t - 60.0).powf(-0.075_514_849_2)
    };
    let blue = if t <= 19.0 {
        0.0
    } else if t <= 66.0 {
        138.517_731_223_1 * (t - 10.0).ln() - 305.044_792_730_7
    } else {
        255.0
    };
    (
        red.clamp(0.0, 255.0),
        green.clamp(0.0, 255.0),
        blue.clamp(0.0, 255.0),
    )
}

/// Per-channel white-balance gains `(red, green, blue)` for a colour
/// temperature and tint.
///
/// Temperature part: the Tanner Helland blackbody RGB of `kelvin`
/// (see `blackbody_rgb_tanner_helland`) normalized so green is `1.0`
/// — red/blue are the blackbody red/blue divided by its green — so
/// the returned gains are relative weights, not absolute colours.
/// Warm temperatures boost red over blue (at `3200 K` the gains are
/// ≈ `(1.389, 1.0, 0.671)`), cool temperatures boost blue over red
/// (at `9000 K`, ≈ `(0.940, 1.0, 1.144)`), and `6500 K` is near-neutral
/// (≈ `(1.004, 1.0, 0.984)`, within `0.05` of `(1, 1, 1)` but not
/// exactly it, because the Helland fit does not pass exactly through
/// neutral at daylight). Multiplying by these gains therefore tints
/// *toward* the colour of `kelvin`; it is not the inverse correction
/// (dividing out) for light shot at `kelvin`.
///
/// Approximation limits: Helland is an empirical fit for display RGB
/// over roughly `1000..=40000 K` (its blue channel is `0` at or below
/// `1900 K`, so the blue gain is `0.0` there), not a spectral/Planckian
/// integration; treat extreme-temperature gains as a look, not colorimetry.
///
/// Sanitization: non-finite `kelvin` (`NaN`/infinite) falls back to
/// `6500 K` ([`WHITE_BALANCE_DEFAULT_KELVIN`]); finite `kelvin`
/// clamps to `1000.0..=40000.0`. Non-finite `tint` is `0.0`
/// (neutral); finite `tint` clamps to `-1.0..=1.0`.
///
/// Tint part (simple green/magenta model): the green gain — `1.0`
/// after the temperature normalization — is multiplied by
/// `1.0 - 0.25 * tint` ([`WHITE_BALANCE_TINT_STRENGTH`]): at
/// `tint == 1.0` green is cut to `0.75` (a magenta shift, red/blue
/// unchanged), at `tint == -1.0` green is raised to `1.25` (a green
/// shift), and `tint == 0.0` leaves every gain untouched.
pub fn kelvin_to_rgb_gains(kelvin: f64, tint: f32) -> (f32, f32, f32) {
    let kelvin = sanitize_white_balance_kelvin(kelvin);
    let tint = sanitize_white_balance_tint(tint);
    let (red, green, blue) = blackbody_rgb_tanner_helland(kelvin);
    // Green is strictly positive over the sanitized range (its
    // smallest value, at 1000 K, is ≈ 67.9 before clamping); fall
    // back to a neutral divisor rather than dividing by a degenerate
    // value if the fit ever changes.
    let green = if green > 0.0 && green.is_finite() { green } else { 1.0 };
    let green_gain = 1.0_f32 - WHITE_BALANCE_TINT_STRENGTH * tint;
    (
        (red / green) as f32,
        green_gain,
        (blue / green) as f32,
    )
}

/// One scaled channel byte for [`apply_white_balance`]: multiply,
/// round to nearest, clamp to `0..=255`.
fn scale_byte_for_white_balance(value: u8, gain: f32) -> u8 {
    (f32::from(value) * gain).round().clamp(0.0, 255.0) as u8
}

/// Applies [`kelvin_to_rgb_gains`] (`kelvin`, `tint`) to packed RGBA
/// bytes in place (stride 4, byte order R, G, B, A): each colour
/// channel is multiplied by its gain, rounded to nearest and clamped
/// to `0..=255`; alpha is untouched. A trailing incomplete pixel (a
/// final 1–3 bytes) is left untouched, as in
/// [`histogram_from_rgba`]/[`vectorscope_from_rgba`]; an empty slice
/// is a no-op.
///
/// At `6500 K` with `tint == 0.0` this is identity-ish (a `128` grey
/// pixel becomes `(128, 128, 126)`, since the Helland gains there are
/// ≈ `(1.004, 1.0, 0.984)` — see [`kelvin_to_rgb_gains`]); warm
/// temperatures boost red (a `128` grey at `3200 K` becomes
/// `(178, 128, 86)`) and cool temperatures boost blue. Non-finite and
/// out-of-range `kelvin`/`tint` sanitize exactly as in
/// [`kelvin_to_rgb_gains`].
pub fn apply_white_balance(rgba: &mut [u8], kelvin: f64, tint: f32) {
    let (red_gain, green_gain, blue_gain) = kelvin_to_rgb_gains(kelvin, tint);
    for pixel in rgba.chunks_exact_mut(4) {
        pixel[0] = scale_byte_for_white_balance(pixel[0], red_gain);
        pixel[1] = scale_byte_for_white_balance(pixel[1], green_gain);
        pixel[2] = scale_byte_for_white_balance(pixel[2], blue_gain);
        // pixel[3] (alpha) is deliberately untouched.
    }
}

/// Best-effort cache of the last computed scopes (T2356): the most
/// recent histogram+vectorscope pair, keyed by (fingerprint,
/// width, height) — see the module docs for the fingerprint
/// definition. One entry only, overwritten on every miss; empty
/// ([`Self::default`]) until the first successful compute. The
/// fields are private: integrators go through
/// [`Self::is_populated`], [`Self::clear`] and
/// [`render_scopes_section_with_dimensions_cached`]. Transient by
/// design — it is not persisted and it does not participate in
/// [`ColorPanelState`]'s `PartialEq` (cloning a panel state does
/// copy it, vectorscope bins included).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ScopeCache {
    /// Key of the stored entry: `crate::preview::frame_fingerprint`
    /// over the downscaled compute input (collision-accepting).
    fingerprint: u64,
    /// Original frame width of the stored entry.
    width: u32,
    /// Original frame height of the stored entry.
    height: u32,
    /// Histogram computed from the keyed compute input.
    histogram: RgbaHistogram,
    /// Vectorscope (at [`SCOPES_VECTORSCOPE_GRID`]) computed from
    /// the same input.
    vectorscope: VectorscopeData,
    /// Whether the fields above hold a computed entry (`false`
    /// distinguishes "never computed" from a computed entry whose
    /// fingerprint happens to be `0`).
    populated: bool,
}

impl ScopeCache {
    /// Create an empty cache (same as [`Self::default`]).
    pub fn new() -> Self {
        Self::default()
    }

    /// Drop any stored entry; the next lookup is a miss. Pure.
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Whether an entry is stored (see the struct docs).
    pub fn is_populated(&self) -> bool {
        self.populated
    }

    /// The stored entry's fingerprint, when populated.
    pub fn cached_fingerprint(&self) -> Option<u64> {
        self.populated.then_some(self.fingerprint)
    }

    /// The stored pair when its key equals
    /// (`fingerprint`, `width`, `height`), else `None`.
    fn get(
        &self,
        fingerprint: u64,
        width: u32,
        height: u32,
    ) -> Option<(&RgbaHistogram, &VectorscopeData)> {
        if self.populated
            && self.fingerprint == fingerprint
            && self.width == width
            && self.height == height
        {
            Some((&self.histogram, &self.vectorscope))
        } else {
            None
        }
    }

    /// Store `pair` under (`fingerprint`, `width`, `height`),
    /// replacing any previous entry.
    /// Whether the stored entry's key equals
    /// (`fingerprint`, `width`, `height`) — bool probe so callers
    /// can test hit/miss without holding a borrow across `store`.
    fn matches(&self, fingerprint: u64, width: u32, height: u32) -> bool {
        self.populated
            && self.fingerprint == fingerprint
            && self.width == width
            && self.height == height
    }

    fn store(
        &mut self,
        fingerprint: u64,
        width: u32,
        height: u32,
        histogram: RgbaHistogram,
        vectorscope: VectorscopeData,
    ) {
        self.fingerprint = fingerprint;
        self.width = width;
        self.height = height;
        self.histogram = histogram;
        self.vectorscope = vectorscope;
        self.populated = true;
    }
}

/// The cached scopes for (`fingerprint`, `width`, `height`) in
/// `cache`, computing and storing them on a miss (T2356): `compute`
/// runs only when [`ScopeCache::get`] misses, and a `None` from it
/// stores nothing (the next call recomputes). The returned pair
/// borrows `cache`. Pure apart from the one `compute` call on a
/// miss — factored this way so the hit/miss policy is testable
/// without any rendering.
fn scopes_for_frame<'a>(
    cache: &'a mut ScopeCache,
    fingerprint: u64,
    width: u32,
    height: u32,
    compute: impl FnOnce() -> Option<(RgbaHistogram, VectorscopeData)>,
) -> Option<(&'a RgbaHistogram, &'a VectorscopeData)> {
    if cache.matches(fingerprint, width, height) {
        return cache.get(fingerprint, width, height);
    }
    let (histogram, vectorscope) = compute()?;
    cache.store(fingerprint, width, height, histogram, vectorscope);
    cache.get(fingerprint, width, height)
}

/// White-balance panel state (T1280): the kelvin/tint held by the
/// color panel between frames.
///
/// The preset-grading state itself remains [`EffectState`] (see
/// [`render_color_panel`], whose signature is unchanged); an
/// integrator showing the white-balance controls holds one of these
/// alongside it, renders [`render_white_balance_section`] (or the
/// one-call [`render_color_panel_with_white_balance`]), and applies
/// the values to preview-frame RGBA bytes with
/// [`apply_white_balance_to_frame`]. [`Self::default`] is
/// daylight-neutral: `kelvin` 6500 ([`WHITE_BALANCE_DEFAULT_KELVIN`])
/// and `tint` 0.0, with an empty [`scope_cache`](Self::scope_cache)
/// (T2356).
///
/// Equality covers only `kelvin`/`tint` (the manual `PartialEq`
/// below): the scope cache is a transient, best-effort repaint
/// optimisation, so a state whose cache was populated by rendering
/// scopes still equals a pristine daylight-neutral one. Adding the
/// cache field dropped the former derived `Copy` (the vectorscope
/// bins are a `Vec`); construction stays via [`Self::default`] /
/// [`Self::new`] or struct-update syntax over them
/// (`ColorPanelState { kelvin, tint, ..Default::default() }`).
#[derive(Debug, Clone)]
pub struct ColorPanelState {
    /// Colour temperature in kelvin, `1000.0..=40000.0` (default
    /// 6500.0 daylight; see [`WHITE_BALANCE_DEFAULT_KELVIN`]).
    pub kelvin: f64,
    /// Green/magenta tint, `-1.0..=1.0` (default 0.0 neutral; see
    /// [`kelvin_to_rgb_gains`] for the exact model).
    pub tint: f32,
    /// Last computed scopes kept beside the white balance so the
    /// panel wrappers can reuse them across repaints of an
    /// unchanged frame (T2356; see [`ScopeCache`]). Empty until
    /// scopes are rendered through this state.
    pub scope_cache: ScopeCache,
}

impl PartialEq for ColorPanelState {
    /// `kelvin`/`tint` only — see the struct docs.
    fn eq(&self, other: &Self) -> bool {
        self.kelvin == other.kelvin && self.tint == other.tint
    }
}

impl Default for ColorPanelState {
    fn default() -> Self {
        Self {
            kelvin: WHITE_BALANCE_DEFAULT_KELVIN,
            tint: 0.0,
            scope_cache: ScopeCache::default(),
        }
    }
}

impl ColorPanelState {
    /// Create a daylight-neutral state (same as [`Self::default`]).
    pub fn new() -> Self {
        Self::default()
    }

    /// Clamp every numeric field into its valid range in place:
    /// finite `kelvin` clamps to `1000.0..=40000.0`, non-finite
    /// `kelvin` falls back to 6500 K; finite `tint` clamps to
    /// `-1.0..=1.0`, non-finite `tint` to 0.0 (the same sanitization
    /// as [`kelvin_to_rgb_gains`]).
    pub fn sanitize(&mut self) {
        self.kelvin = sanitize_white_balance_kelvin(self.kelvin);
        self.tint = sanitize_white_balance_tint(self.tint);
    }

    /// Restore daylight-neutral defaults (6500 K, tint 0.0); see
    /// [`reset_white_balance`].
    pub fn reset(&mut self) {
        reset_white_balance(self);
    }
}

/// Restores `state` to daylight-neutral white balance (kelvin 6500,
/// tint 0.0) in place. Pure: no rendering.
pub fn reset_white_balance(state: &mut ColorPanelState) {
    state.kelvin = WHITE_BALANCE_DEFAULT_KELVIN;
    state.tint = 0.0;
}

/// Applies `state`'s white balance to packed RGBA bytes in place
/// (stride 4, byte order R, G, B, A; alpha untouched, trailing
/// incomplete pixel untouched) by delegating to
/// [`apply_white_balance`] with `state.kelvin`/`state.tint` — the
/// panel-to-preview apply hook. Out-of-range or non-finite field
/// values sanitize exactly as in [`kelvin_to_rgb_gains`].
pub fn apply_white_balance_to_frame(state: &ColorPanelState, rgba: &mut [u8]) {
    apply_white_balance(rgba, state.kelvin, state.tint);
}

/// Sanitized tint in the `f64` domain of [`apply_white_balance_rgba`] /
/// [`white_balance_is_identity`]: non-finite values become neutral
/// (`0.0`), finite values clamp to `-1.0..=1.0` — the same rule as
/// `sanitize_white_balance_tint` for the `f32` core API, applied
/// before narrowing to `f32` so a large finite `f64` tint clamps to
/// `±1.0` instead of overflowing to infinity and then neutralizing.
fn sanitize_white_balance_tint_f64(tint: f64) -> f64 {
    if tint.is_finite() {
        tint.clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

/// Whether white balance with (`kelvin`, `tint`) is the nominal
/// exact identity for [`apply_white_balance_rgba`]: sanitized
/// `kelvin == 6500` ([`WHITE_BALANCE_DEFAULT_KELVIN`]) **and**
/// sanitized `tint == 0.0` (see `sanitize_white_balance_tint_f64`).
///
/// "Sanitized" matters: non-finite `kelvin` falls back to 6500 K and
/// non-finite `tint` to `0.0`, so e.g. `(NaN, NaN)` is identity;
/// finite inputs clamp (`1000..=40000` K / `-1.0..=1.0`) and only an
/// exact sanitized `6500` / `0.0` counts. This mirrors the
/// white-balance half of [`grade_is_identity`] (whose `tint` is the
/// `f32` core type).
pub fn white_balance_is_identity(kelvin: f64, tint: f64) -> bool {
    sanitize_white_balance_kelvin(kelvin) == WHITE_BALANCE_DEFAULT_KELVIN
        && sanitize_white_balance_tint_f64(tint) == 0.0
}

/// Applies white balance to one packed RGBA frame in place (stride
/// 4, byte order R, G, B, A; alpha untouched), delegating to
/// [`apply_white_balance`]: the dimension-checked convenience form
/// of that function for integrators holding a whole frame plus its
/// `width` x `height` (the preview/export seam), with `tint` in
/// `f64` (sanitized in `f64` first, then narrowed to the `f32` core
/// parameter — see `sanitize_white_balance_tint_f64`).
///
/// Returns `false` — without mutating any byte — when `width` or
/// `height` is `0`, when `width * height * 4` overflows (checked
/// arithmetic), or when `rgba.len()` is not exactly
/// `width * height * 4`. (Stricter than
/// [`histogram_from_rgba`]/[`vectorscope_from_rgba`], which ignore
/// trailing bytes: this is a whole-frame rewrite, so a length
/// mismatch is an integrator bug to surface, not to work around.)
///
/// Returns `true` on success, including the exact-identity case:
/// when [`white_balance_is_identity`] holds the buffer is left
/// byte-for-byte untouched. That shortcut deliberately differs
/// from standalone [`apply_white_balance`] at 6500 K / tint `0.0`,
/// which is only identity-*ish* (a `128` grey becomes
/// `(128, 128, 126)`, since the Helland gains there are
/// ≈ `(1.004, 1.0, 0.984)` — see [`kelvin_to_rgb_gains`]); it
/// follows the same pipeline convention as [`apply_color_grade`].
/// Outside that nominal case the result is exactly
/// [`apply_white_balance`]'s, and the slice length never changes.
///
/// App wiring follow-up (not done here): `app.rs`'s
/// `central_preview_ui` has no white-balance seam yet — preview
/// frames go through the ffmpeg effects chain, so the WB sliders
/// only edit [`ColorPanelState`]. Wiring this in means, at the
/// preview texture seam, cloning the retained
/// `PreviewPane::frame_rgba` bytes and calling this function with
/// `color_wb.kelvin` / `f64::from(color_wb.tint)` before upload
/// (and the same call on the export path, to keep parity).
pub fn apply_white_balance_rgba(
    rgba: &mut [u8],
    width: u32,
    height: u32,
    kelvin: f64,
    tint: f64,
) -> bool {
    if width == 0 || height == 0 {
        return false;
    }
    let Some(byte_len) = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
    else {
        return false;
    };
    if rgba.len() != byte_len {
        return false;
    }
    if white_balance_is_identity(kelvin, tint) {
        return true;
    }
    apply_white_balance(rgba, kelvin, sanitize_white_balance_tint_f64(tint) as f32);
    true
}

/// The white-balance section for the color panel layout: a Kelvin
/// slider (`1000..=40000` K, step 100), a Tint slider (`-1..=1`), and
/// a "Reset white balance" button restoring 6500 K / tint 0.0 (see
/// [`reset_white_balance`]). Fields are sanitized after the controls,
/// as in the effects panel. Call it inside the same panel as
/// [`render_color_panel`] (or use
/// [`render_color_panel_with_white_balance`]), and apply the result
/// to preview-frame bytes with [`apply_white_balance_to_frame`].
pub fn render_white_balance_section(ui: &mut Ui, state: &mut ColorPanelState) {
    ui.label("White Balance");
    ui.add(
        egui::Slider::new(&mut state.kelvin, 1000.0..=40000.0)
            .step_by(100.0)
            .suffix("K")
            .text("Kelvin")
            .clamping(egui::SliderClamping::Always),
    );
    ui.add(
        egui::Slider::new(&mut state.tint, -1.0..=1.0)
            .text("Tint")
            .clamping(egui::SliderClamping::Always),
    );
    if ui.button("Reset white balance").clicked() {
        reset_white_balance(state);
    }
    state.sanitize();
}

/// [`render_color_panel`] plus the [`render_white_balance_section`]
/// below it, in one call. Convenience wrapper for integrators holding
/// both the preset-grading [`EffectState`] and the white-balance
/// [`ColorPanelState`]; the original panel signature is unchanged.
pub fn render_color_panel_with_white_balance(
    ui: &mut Ui,
    effects: &mut EffectState,
    white_balance: &mut ColorPanelState,
) {
    render_color_panel(ui, effects);
    ui.add_space(4.0);
    render_white_balance_section(ui, white_balance);
}

// --- combined scopes section -----------------------------------------------

/// Vectorscope grid used by [`render_scopes_section_with_dimensions`]
/// (and, through it, [`render_scopes_section`]): the 64x64 grid of the
/// module-level wiring example.
pub const SCOPES_VECTORSCOPE_GRID: usize = 64;

/// Placeholder label painted by the combined scopes sections when no
/// usable preview frame was supplied (`None`, empty, zero dimensions,
/// or a buffer shorter than `width * height * 4`): scopes are only
/// ever painted from a real frame, never from stale data.
pub const SCOPES_UNAVAILABLE_LABEL: &str = "Scopes available during preview";

/// The "Scopes" heading plus [`SCOPES_UNAVAILABLE_LABEL`].
fn render_scopes_unavailable(ui: &mut Ui) {
    ui.label("Scopes");
    ui.label(SCOPES_UNAVAILABLE_LABEL);
}

/// Exact byte length of a `width` x `height` packed RGBA frame
/// (`width * height * 4`, checked); `None` for a zero dimension or
/// on overflow — the degenerate-input gate shared by the downscale
/// helpers below (mirroring `preview.rs`'s `expected_rgba_bytes` /
/// `scopes_input_usable`).
fn scopes_expected_bytes(width: u32, height: u32) -> Option<usize> {
    if width == 0 || height == 0 {
        return None;
    }
    (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)
}

/// Downscaled dimensions for a `width` x `height` frame capped so
/// neither axis exceeds `max_dimension`, preserving aspect ratio
/// (integer floor per axis, each axis at least 1 for a nonzero
/// input axis): `1920x1080` at cap 320 is `320x180`. A frame
/// already within the cap — or a zero dimension, or a zero cap —
/// is returned unchanged. Pure. Local mirror of the crate-private
/// `preview::scopes_downscaled_dimensions` (T2268); only the cap
/// constant ([`crate::preview::SCOPES_MAX_DIMENSION`]) is shared,
/// so the two panels can never drift on the cap itself.
fn scopes_downscaled_dimensions(width: u32, height: u32, max_dimension: u32) -> (u32, u32) {
    if width == 0 || height == 0 || max_dimension == 0 {
        return (width, height);
    }
    if width <= max_dimension && height <= max_dimension {
        return (width, height);
    }
    let longest = u64::from(width.max(height));
    let cap = u64::from(max_dimension);
    let scaled = |axis: u32| -> u32 { ((u64::from(axis) * cap) / longest).max(1) as u32 };
    (scaled(width), scaled(height))
}

/// Centre-sampled nearest-neighbour downscale of the `width` x
/// `height` packed RGBA frame in `rgba` to
/// [`scopes_downscaled_dimensions`] at `max_dimension`: output
/// pixel `(dx, dy)` copies the source pixel nearest its cell
/// centre, `src = ((2*d + 1) * src_dim) / (2 * dst_dim)` per axis
/// (clamped to the last source pixel), so only one source pixel
/// per output pixel is read — O(dst pixels), not O(src pixels).
/// Colour values are copied verbatim (alpha included, though the
/// scope builders ignore it); the result is exactly
/// `dst_width * dst_height * 4` bytes (trailing input bytes beyond
/// one frame are dropped, matching the builders). Returns `None`
/// for a zero dimension, a zero cap, a short buffer
/// ([`scopes_expected_bytes`]) or an overflowing output; a frame
/// already within the cap returns an owned copy at its original
/// dimensions (callers wanting the zero-copy path use
/// [`scopes_compute_frame`]). Pure. Local mirror of the
/// crate-private `preview::scopes_downscale_nearest` (T2268) —
/// duplicated because that helper is not crate-visible.
fn scopes_downscale_nearest(
    rgba: &[u8],
    width: u32,
    height: u32,
    max_dimension: u32,
) -> Option<(Vec<u8>, u32, u32)> {
    if max_dimension == 0 {
        return None;
    }
    let expected = scopes_expected_bytes(width, height)?;
    if rgba.len() < expected {
        return None;
    }
    let (dst_width, dst_height) = scopes_downscaled_dimensions(width, height, max_dimension);
    let byte_len = scopes_expected_bytes(dst_width, dst_height)?;
    let mut out = vec![0u8; byte_len];
    for dy in 0..dst_height {
        let src_y = (((2 * u64::from(dy) + 1) * u64::from(height)) / (2 * u64::from(dst_height)))
            .min(u64::from(height - 1)) as u32;
        for dx in 0..dst_width {
            let src_x =
                (((2 * u64::from(dx) + 1) * u64::from(width)) / (2 * u64::from(dst_width)))
                    .min(u64::from(width - 1)) as u32;
            let src = (u64::from(src_y) * u64::from(width) + u64::from(src_x)) as usize * 4;
            let dst = (dy as usize * dst_width as usize + dx as usize) * 4;
            out[dst..dst + 4].copy_from_slice(&rgba[src..src + 4]);
        }
    }
    Some((out, dst_width, dst_height))
}

/// The frame the combined scopes sections actually feed the
/// builders: the caller's bytes borrowed when the frame fits
/// [`crate::preview::SCOPES_MAX_DIMENSION`] (exact, zero-copy),
/// otherwise one shared [`scopes_downscale_nearest`] copy. Local
/// mirror of the crate-private `preview::ScopeComputeFrame`
/// (T2268).
enum ScopesComputeFrame<'a> {
    /// Original frame, within the cap: borrowed, truncated to
    /// exactly `width * height * 4` bytes.
    Borrowed(&'a [u8], u32, u32),
    /// Downscaled copy above the cap.
    Owned(Vec<u8>, u32, u32),
}

impl ScopesComputeFrame<'_> {
    fn rgba(&self) -> &[u8] {
        match self {
            ScopesComputeFrame::Borrowed(rgba, ..) => rgba,
            ScopesComputeFrame::Owned(rgba, ..) => rgba,
        }
    }

    fn width(&self) -> u32 {
        match self {
            ScopesComputeFrame::Borrowed(_, width, _) => *width,
            ScopesComputeFrame::Owned(_, width, _) => *width,
        }
    }

    fn height(&self) -> u32 {
        match self {
            ScopesComputeFrame::Borrowed(_, _, height) => *height,
            ScopesComputeFrame::Owned(_, _, height) => *height,
        }
    }
}

/// Builds the [`ScopesComputeFrame`] for the combined scopes
/// sections from the `width` x `height` packed RGBA frame in
/// `rgba`, or `None` for the degenerate inputs the sections
/// reject (zero/overflowing dimensions, short buffer). Pure apart
/// from the one downscale allocation above the cap.
fn scopes_compute_frame(rgba: &[u8], width: u32, height: u32) -> Option<ScopesComputeFrame<'_>> {
    let expected = scopes_expected_bytes(width, height)?;
    if rgba.len() < expected {
        return None;
    }
    let (dst_width, dst_height) =
        scopes_downscaled_dimensions(width, height, crate::preview::SCOPES_MAX_DIMENSION);
    if dst_width == width && dst_height == height {
        Some(ScopesComputeFrame::Borrowed(
            &rgba[..expected],
            width,
            height,
        ))
    } else {
        scopes_downscale_nearest(rgba, width, height, crate::preview::SCOPES_MAX_DIMENSION)
            .map(|(bytes, w, h)| ScopesComputeFrame::Owned(bytes, w, h))
    }
}

/// Both scopes of the combined section from one compute frame:
/// the histogram plus the vectorscope at
/// [`SCOPES_VECTORSCOPE_GRID`], via [`histogram_from_rgba`] /
/// [`vectorscope_from_rgba`]. `None` exactly when either builder
/// rejects the input.
fn compute_scopes(
    rgba: &[u8],
    width: u32,
    height: u32,
) -> Option<(RgbaHistogram, VectorscopeData)> {
    Some((
        histogram_from_rgba(rgba, width, height)?,
        vectorscope_from_rgba(rgba, width, height, SCOPES_VECTORSCOPE_GRID)?,
    ))
}

/// The combined scopes section for the color panel layout: a "Scopes"
/// heading under which the histogram section
/// ([`render_histogram_section`], painting [`paint_histogram`]) and
/// the vectorscope section ([`render_vectorscope_section`], painting
/// [`paint_vectorscope`] at [`SCOPES_VECTORSCOPE_GRID`]) are stacked,
/// both computed from the same `width` x `height` packed RGBA frame
/// in `rgba` (stride 4, byte order R, G, B, A; alpha ignored — see
/// [`histogram_from_rgba`] / [`vectorscope_from_rgba`] for the exact
/// per-pixel formulas and the "bytes beyond the first
/// `width * height` pixels are ignored" rule).
///
/// Compute input is downscaled first (T2356, mirroring
/// `preview::paint_scopes` at [`crate::preview::SCOPES_MAX_DIMENSION`]):
/// a frame with either axis above the cap is centre-sampled down
/// to it once and the one shared copy feeds both builders, so a
/// 1080p/4K frame costs a ~320px scan instead of a full-resolution
/// one per repaint; frames within the cap are borrowed
/// byte-for-byte (exact counts). Only builder totals/bin counts
/// scale with the sample count — the painters normalise by their
/// maxima, so shapes are unaffected.
///
/// When `rgba` is `None`/empty, either dimension is `0`, or `rgba`
/// holds fewer than `width * height * 4` bytes, no scope is painted:
/// the section shows [`SCOPES_UNAVAILABLE_LABEL`] instead, so a
/// missing preview frame is never disguised as live scopes. Call it
/// inside the same panel as [`render_color_panel`] (or use
/// [`render_color_panel_with_scopes_and_dimensions`]); the frame
/// bytes/dimensions are integrator-supplied (see the module docs for
/// the current preview-pane seam). This stateless form recomputes
/// the (downscaled) scopes on every call; prefer
/// [`render_scopes_section_with_dimensions_cached`] — as the panel
/// wrappers do through [`ColorPanelState::scope_cache`] — to reuse
/// them across repaints of an unchanged frame.
pub fn render_scopes_section_with_dimensions(
    ui: &mut Ui,
    rgba: Option<&[u8]>,
    width: u32,
    height: u32,
) {
    let Some(bytes) = rgba.filter(|bytes| !bytes.is_empty()) else {
        render_scopes_unavailable(ui);
        return;
    };
    let Some(frame) = scopes_compute_frame(bytes, width, height) else {
        render_scopes_unavailable(ui);
        return;
    };
    if let Some((hist, scope)) = compute_scopes(frame.rgba(), frame.width(), frame.height()) {
        ui.label("Scopes");
        render_histogram_section(ui, &hist);
        ui.add_space(4.0);
        render_vectorscope_section(ui, &scope);
    } else {
        render_scopes_unavailable(ui);
    }
}

/// [`render_scopes_section_with_dimensions`] with a [`ScopeCache`]
/// (T2356): when (`fingerprint`, `width`, `height`) already keys an
/// entry in `cache` — the fingerprint being
/// `crate::preview::frame_fingerprint` over the downscaled compute
/// input, collision-accepting — the cached histogram/vectorscope
/// are repainted and no builder runs; otherwise both are computed
/// from the (downscaled) frame, stored, and painted. Painting
/// itself is per call either way. Placeholder rules are exactly
/// [`render_scopes_section_with_dimensions`]'s, and an
/// unavailable/short frame neither consults nor clears `cache`.
pub fn render_scopes_section_with_dimensions_cached(
    ui: &mut Ui,
    cache: &mut ScopeCache,
    rgba: Option<&[u8]>,
    width: u32,
    height: u32,
) {
    let Some(bytes) = rgba.filter(|bytes| !bytes.is_empty()) else {
        render_scopes_unavailable(ui);
        return;
    };
    let Some(frame) = scopes_compute_frame(bytes, width, height) else {
        render_scopes_unavailable(ui);
        return;
    };
    let fingerprint =
        crate::preview::frame_fingerprint(frame.rgba(), frame.width(), frame.height());
    let computed = scopes_for_frame(cache, fingerprint, width, height, || {
        compute_scopes(frame.rgba(), frame.width(), frame.height())
    });
    if let Some((hist, scope)) = computed {
        ui.label("Scopes");
        render_histogram_section(ui, hist);
        ui.add_space(4.0);
        render_vectorscope_section(ui, scope);
    } else {
        render_scopes_unavailable(ui);
    }
}

/// [`render_scopes_section_with_dimensions`] for a flat packed-RGBA
/// buffer holding exactly one frame, without explicit dimensions:
/// every complete pixel (`len / 4`) in `rgba` is counted.
///
/// Both scope computations iterate packed RGBA as a flat
/// `chunks_exact(4)` sequence with no per-row logic, so for an
/// exact-frame buffer any `(width, height)` factoring with the same
/// pixel count yields identical counts; this function expresses that
/// as a `pixels x 1` shape instead of inventing frame dimensions
/// (so a flat buffer longer than the
/// [`crate::preview::SCOPES_MAX_DIMENSION`] cap is sampled down
/// exactly as in [`render_scopes_section_with_dimensions`]). An
/// empty/partial-pixel buffer shows [`SCOPES_UNAVAILABLE_LABEL`]. If
/// `rgba` may carry bytes beyond the frame (a prefix/suffix of a
/// larger buffer), prefer [`render_scopes_section_with_dimensions`],
/// which limits counting to the first `width * height` pixels.
pub fn render_scopes_section(ui: &mut Ui, rgba: &[u8]) {
    let pixels = rgba.len() / 4;
    // A buffer of more than `u32::MAX` pixels cannot be expressed as
    // a `u32` width; `0` routes it to the placeholder path above.
    let width = if pixels > u32::MAX as usize {
        0
    } else {
        pixels as u32
    };
    render_scopes_section_with_dimensions(ui, Some(rgba), width, 1);
}

/// [`render_color_panel_with_white_balance`] plus the combined
/// scopes section ([`render_scopes_section`], flat packed RGBA)
/// below the white-balance controls, in one call. Convenience
/// wrapper for integrators holding both panel states and a
/// preview-frame buffer; `None`/empty `rgba` renders
/// [`SCOPES_UNAVAILABLE_LABEL`] (see [`render_scopes_section`]).
/// The existing panel signatures are unchanged.
pub fn render_color_panel_with_scopes(
    ui: &mut Ui,
    effects: &mut EffectState,
    white_balance: &mut ColorPanelState,
    rgba: Option<&[u8]>,
) {
    render_color_panel_with_white_balance(ui, effects, white_balance);
    ui.add_space(4.0);
    match rgba {
        // Cached form (T2356): same `pixels x 1` factoring as
        // [`render_scopes_section`], keyed in the panel state's
        // scope cache.
        Some(bytes) => {
            let pixels = bytes.len() / 4;
            let width = if pixels > u32::MAX as usize {
                0
            } else {
                pixels as u32
            };
            render_scopes_section_with_dimensions_cached(
                ui,
                &mut white_balance.scope_cache,
                Some(bytes),
                width,
                1,
            );
        }
        None => render_scopes_unavailable(ui),
    }
}

/// [`render_color_panel_with_white_balance`] plus the combined
/// scopes section ([`render_scopes_section_with_dimensions`]) below
/// the white-balance controls, in one call. The explicit
/// `width` x `height` form for integrators whose preview seam
/// retains frame dimensions alongside the RGBA bytes (e.g. a
/// preview texture size); see [`render_scopes_section_with_dimensions`]
/// for the placeholder rules. The existing panel signatures are
/// unchanged.
pub fn render_color_panel_with_scopes_and_dimensions(
    ui: &mut Ui,
    effects: &mut EffectState,
    white_balance: &mut ColorPanelState,
    rgba: Option<&[u8]>,
    width: u32,
    height: u32,
) {
    render_color_panel_with_white_balance(ui, effects, white_balance);
    ui.add_space(4.0);
    // Cached form (T2356): reuses `white_balance`'s scope cache
    // across repaints of an unchanged frame (see
    // [`render_scopes_section_with_dimensions_cached`]).
    render_scopes_section_with_dimensions_cached(
        ui,
        &mut white_balance.scope_cache,
        rgba,
        width,
        height,
    );
}

// --- 3D LUT scope ----------------------------------------------------------

/// Smallest lattice side accepted by [`Lut3d::new`] /
/// [`Lut3d::from_cube_text`] (a 1x1x1 lattice cannot interpolate).
pub const LUT3D_MIN_SIZE: usize = 2;
/// Largest lattice side accepted by [`Lut3d::new`] /
/// [`Lut3d::from_cube_text`] (64^3 entries * 3 bytes is the CPU memory
/// budget for the preview path).
pub const LUT3D_MAX_SIZE: usize = 64;

/// Exact byte length of a well-formed lattice of side `size`
/// (`size^3 * 3`, checked; `None` on overflow).
fn lut3d_expected_len(size: usize) -> Option<usize> {
    size.checked_pow(3)?.checked_mul(3)
}

/// Output byte of the identity lattice at coordinate `index` of
/// `size`: `round(index * 255 / (size - 1))`, clamped to `0..=255`
/// (`0` for a degenerate `size < 2`, which [`Lut3d::identity`]
/// rejects before reaching here).
fn lut3d_lattice_byte(index: usize, size: usize) -> u8 {
    if size < 2 {
        return 0;
    }
    let scaled = index as f32 * 255.0 / (size - 1) as f32;
    scaled.round().clamp(0.0, 255.0) as u8
}

/// Trilinear axis position for one input byte: the lattice coordinate
/// `value / 255 * (size - 1)` clamped to `0..=(size - 1)`, split into
/// the bracketing lattice indices (`lo`, `hi == lo + 1` unless at the
/// top lattice point, where both are `size - 1`) and the fractional
/// weight `frac` (`0.0` at the top). Assumes `size >= 2`.
fn lut3d_axis(value: u8, size: usize) -> (usize, usize, f32) {
    debug_assert!(size >= 2);
    let max = (size - 1) as f32;
    let scaled = (f32::from(value) / 255.0 * max).clamp(0.0, max);
    let lo = scaled.floor() as usize;
    let hi = (lo + 1).min(size - 1);
    let frac = if hi == lo { 0.0 } else { scaled - lo as f32 };
    (lo, hi, frac)
}

/// Validates one `DOMAIN_MIN`/`DOMAIN_MAX` line of a `.cube` text
/// (see [`Lut3d::from_cube_text`]): exactly three components, each
/// parsing to exactly `expected` (`0.0` for the minimum, `1.0` for
/// the maximum). Anything else is an unsupported-domain error, not a
/// silently ignored remapping.
fn lut3d_validate_cube_domain(
    tokens: &[&str],
    keyword: &str,
    expected: f32,
    line_no: usize,
) -> Result<(), String> {
    if tokens.len() != 4 {
        return Err(format!(
            "line {line_no}: {keyword} expects exactly 3 components"
        ));
    }
    for token in &tokens[1..] {
        let value = token
            .parse::<f32>()
            .map_err(|_| format!("line {line_no}: invalid {keyword} component {token:?}"))?;
        if !value.is_finite() || value != expected {
            return Err(format!(
                "line {line_no}: unsupported {keyword} component {token:?}: \
                 only the default 0..=1 domain is supported \
                 (DOMAIN_MIN 0 0 0 / DOMAIN_MAX 1 1 1)"
            ));
        }
    }
    Ok(())
}

/// A CPU 3D colour-lookup-table lattice (preview design option D input).
///
/// `data` holds `size^3` interleaved RGB entries — output red, green
/// and blue bytes per lattice point — in row-major order with red
/// *fastest*: the entry for lattice coordinates `(r, g, b)` (each
/// `0..size`) starts at byte index `((b * size + g) * size + r) * 3`,
/// so `r` varies first, then `g`, then `b` (the `.cube` file order
/// too), and `data.len()` is exactly `size^3 * 3`. Lattice coordinate
/// `i` of `size` corresponds to the normalised input `i / (size - 1)`
/// (byte `round(i * 255 / (size - 1))`).
///
/// Construct through [`Lut3d::new`], [`Lut3d::identity`] or
/// [`Lut3d::from_cube_text`], which enforce the invariant
/// `2 <= size <= 64` plus the exact data length. The fields are
/// public for integrator inspection/sharing; a hand-built value that
/// breaks the invariant does not panic [`Lut3d::sample`] — it samples
/// as the identity instead (see there).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lut3d {
    /// Lattice side length: the lattice has `size^3` entries.
    pub size: usize,
    /// Interleaved RGB lattice bytes, red fastest (see the struct docs).
    pub data: Vec<u8>,
}

impl Lut3d {
    /// Builds a lattice from raw interleaved RGB `data` (red fastest,
    /// see the struct docs), validating the invariant.
    ///
    /// Returns `Err` when `size` is outside `2..=64`
    /// ([`LUT3D_MIN_SIZE`]..=[`LUT3D_MAX_SIZE`]) or when
    /// `data.len() != size^3 * 3` (checked arithmetic; the size check
    /// runs first, so an absurd `size` errors instead of overflowing).
    pub fn new(size: usize, data: Vec<u8>) -> Result<Self, String> {
        if !(LUT3D_MIN_SIZE..=LUT3D_MAX_SIZE).contains(&size) {
            return Err(format!(
                "LUT3D size {size} outside supported range \
                 {LUT3D_MIN_SIZE}..={LUT3D_MAX_SIZE}"
            ));
        }
        let expected = lut3d_expected_len(size)
            .ok_or_else(|| format!("LUT3D size {size} overflows the lattice byte count"))?;
        if data.len() != expected {
            return Err(format!(
                "LUT3D data length {} does not match size {size}: \
                 expected {expected} bytes (size^3 * 3)",
                data.len()
            ));
        }
        Ok(Self { size, data })
    }

    /// The pass-through lattice of side `size`: the entry at lattice
    /// coordinates `(r, g, b)` is
    /// `(round(r * 255 / (size - 1)), round(g * 255 / (size - 1)),
    /// round(b * 255 / (size - 1)))`, so [`Lut3d::sample`] reproduces
    /// lattice-point inputs exactly (and, for `size == 2`, every input
    /// exactly, the lattice being the whole RGB cube).
    ///
    /// # Panics
    ///
    /// Panics when `size` is outside `2..=64`: there is no `Result`
    /// in this signature, and the invariant cannot be satisfied
    /// otherwise. Use [`Lut3d::new`] for untrusted sizes.
    pub fn identity(size: usize) -> Self {
        assert!(
            (LUT3D_MIN_SIZE..=LUT3D_MAX_SIZE).contains(&size),
            "Lut3d::identity size {size} outside supported range \
             {LUT3D_MIN_SIZE}..={LUT3D_MAX_SIZE}"
        );
        let mut data = Vec::with_capacity(lut3d_expected_len(size).unwrap_or(0));
        for b in 0..size {
            for g in 0..size {
                for r in 0..size {
                    data.push(lut3d_lattice_byte(r, size));
                    data.push(lut3d_lattice_byte(g, size));
                    data.push(lut3d_lattice_byte(b, size));
                }
            }
        }
        Self { size, data }
    }

    /// Whether this lattice is exactly the pass-through identity
    /// lattice of its own side length: the data byte-for-byte equals
    /// `Lut3d::identity(size).data` for this value's `size`.
    ///
    /// Cost is O(`size^3`) lattice entries (`3 * size^3` bytes), plus
    /// the reference lattice `identity(size)` allocates — acceptable
    /// for a panel/preview identity check (worst case size 64), but
    /// callers checking every frame should cache the result for a
    /// given LUT instead of re-running it per frame.
    ///
    /// A malformed hand-built value — `size` outside `2..=64`, or
    /// `data.len() != size^3 * 3` (checked) — is never identity and
    /// returns `false` rather than panicking: the range/length
    /// validation runs before [`Lut3d::identity`] is consulted, since
    /// that constructor panics on an out-of-range size.
    pub fn is_identity(&self) -> bool {
        if !(LUT3D_MIN_SIZE..=LUT3D_MAX_SIZE).contains(&self.size) {
            return false;
        }
        if lut3d_expected_len(self.size) != Some(self.data.len()) {
            return false;
        }
        self.data == Lut3d::identity(self.size).data
    }

    /// The lattice entry at `(r, g, b)` as floats (missing bytes of a
    /// hand-built malformed lattice read as `0`; see [`Lut3d::sample`]
    /// for the malformed-value fallback that keeps this unreachable
    /// through the public constructor invariant).
    fn corner(&self, r: usize, g: usize, b: usize) -> [f32; 3] {
        let entry = (((b * self.size) + g) * self.size + r) * 3;
        let mut out = [0.0_f32; 3];
        for channel in 0..3 {
            out[channel] = f32::from(*self.data.get(entry + channel).unwrap_or(&0));
        }
        out
    }

    /// Samples the lattice at input `(r, g, b)` by trilinear
    /// interpolation, rounded to nearest and clamped to `0..=255`.
    ///
    /// Each channel byte maps to a lattice coordinate
    /// `value / 255 * (size - 1)` (clamped to the lattice), and the
    /// result is the trilinear blend of the 8 bracketing lattice
    /// entries (at the top lattice point the bracket collapses onto
    /// that point). Lattice-point inputs therefore reproduce their
    /// entry exactly, up to floating-point rounding of the coordinate
    /// (absorbed by the round/clamp).
    ///
    /// A hand-built malformed value (possible only through the public
    /// fields: `size < 2`, or `data.len() != size^3 * 3`) samples as
    /// the identity — returns the input unchanged — instead of
    /// panicking on the preview path. Values from [`Lut3d::new`] /
    /// [`Lut3d::identity`] / [`Lut3d::from_cube_text`] always satisfy
    /// the invariant and never take that path.
    pub fn sample(&self, r: u8, g: u8, b: u8) -> [u8; 3] {
        if self.size < LUT3D_MIN_SIZE || lut3d_expected_len(self.size) != Some(self.data.len()) {
            return [r, g, b];
        }
        let (r0, r1, tr) = lut3d_axis(r, self.size);
        let (g0, g1, tg) = lut3d_axis(g, self.size);
        let (b0, b1, tb) = lut3d_axis(b, self.size);
        let c000 = self.corner(r0, g0, b0);
        let c100 = self.corner(r1, g0, b0);
        let c010 = self.corner(r0, g1, b0);
        let c110 = self.corner(r1, g1, b0);
        let c001 = self.corner(r0, g0, b1);
        let c101 = self.corner(r1, g0, b1);
        let c011 = self.corner(r0, g1, b1);
        let c111 = self.corner(r1, g1, b1);
        let mut out = [0_u8; 3];
        for channel in 0..3 {
            let value = c000[channel] * (1.0 - tr) * (1.0 - tg) * (1.0 - tb)
                + c100[channel] * tr * (1.0 - tg) * (1.0 - tb)
                + c010[channel] * (1.0 - tr) * tg * (1.0 - tb)
                + c110[channel] * tr * tg * (1.0 - tb)
                + c001[channel] * (1.0 - tr) * (1.0 - tg) * tb
                + c101[channel] * tr * (1.0 - tg) * tb
                + c011[channel] * (1.0 - tr) * tg * tb
                + c111[channel] * tr * tg * tb;
            out[channel] = value.round().clamp(0.0, 255.0) as u8;
        }
        out
    }

    /// Applies the LUT to packed RGBA bytes in place (stride 4, byte
    /// order R, G, B, A): each pixel's colour channels are replaced by
    /// [`Lut3d::sample`] and alpha is untouched. A trailing incomplete
    /// pixel (a final 1-3 bytes) is left untouched, as in
    /// [`apply_white_balance`]; an empty slice is a no-op.
    pub fn apply(&self, rgba: &mut [u8]) {
        for pixel in rgba.chunks_exact_mut(4) {
            let sampled = self.sample(pixel[0], pixel[1], pixel[2]);
            pixel[0] = sampled[0];
            pixel[1] = sampled[1];
            pixel[2] = sampled[2];
            // pixel[3] (alpha) is deliberately untouched.
        }
    }

    /// Parses a minimal `.cube` (Adobe/Iridas Cube) 3D LUT from text.
    ///
    /// Accepted, tolerantly (leading/trailing whitespace, tabs and
    /// `#` comments — whole-line or trailing — are ignored, and
    /// keywords are matched case-insensitively):
    ///
    /// - one `LUT_3D_SIZE n` header (`n` in `2..=64`); a duplicate or
    ///   malformed header is an `Err`, as is a missing one. The header
    ///   may appear before or after the data lines.
    /// - `TITLE ...` lines, ignored entirely.
    /// - `DOMAIN_MIN` / `DOMAIN_MAX` lines (and the non-standard
    ///   six-component `DOMAIN min-r min-g min-b max-r max-g max-b`
    ///   shorthand): the input domain is *not* remapped by this
    ///   parser because [`Lut3d::sample`] is defined on `0..=1`, so
    ///   these lines are accepted only when they state exactly the
    ///   default domain (`0 0 0` / `1 1 1`, component-wise) and any
    ///   other domain is rejected with `Err` rather than silently
    ///   mis-sampled. An absent domain means the same default.
    /// - data lines of exactly 3 floats each in `0.0..=1.0` (finite;
    ///   out-of-range, non-finite or non-numeric tokens are `Err`),
    ///   converted to bytes by `round(v * 255)` clamped — so `0.5`
    ///   becomes `128`, `0.25` becomes `64`. Lines are stored in file
    ///   order, which is the `.cube` order (red fastest, then green,
    ///   then blue) and therefore this struct's lattice order.
    ///
    /// After the header checks the data must hold exactly `n^3`
    /// triples; any other count (short or long) is an `Err` naming
    /// the expected and actual counts, as is any other keyword line
    /// (including `LUT_1D_SIZE`, whose entries this minimal parser
    /// does not consume). The result is built through
    /// [`Lut3d::new`], so the size range and length are re-validated.
    pub fn from_cube_text(text: &str) -> Result<Self, String> {
        let mut size: Option<usize> = None;
        let mut data: Vec<u8> = Vec::new();
        for (index, raw_line) in text.lines().enumerate() {
            let line_no = index + 1;
            let without_comment = match raw_line.find('#') {
                Some(pos) => &raw_line[..pos],
                None => raw_line,
            };
            let line = without_comment.trim();
            if line.is_empty() {
                continue;
            }
            let tokens: Vec<&str> = line.split_whitespace().collect();
            let keyword = tokens[0].to_ascii_uppercase();
            match keyword.as_str() {
                "LUT_3D_SIZE" => {
                    if tokens.len() != 2 {
                        return Err(format!(
                            "line {line_no}: LUT_3D_SIZE expects exactly one size argument"
                        ));
                    }
                    if size.is_some() {
                        return Err(format!("line {line_no}: duplicate LUT_3D_SIZE"));
                    }
                    let parsed = tokens[1].parse::<usize>().map_err(|_| {
                        format!("line {line_no}: invalid LUT_3D_SIZE {:?}", tokens[1])
                    })?;
                    if !(LUT3D_MIN_SIZE..=LUT3D_MAX_SIZE).contains(&parsed) {
                        return Err(format!(
                            "line {line_no}: LUT_3D_SIZE {parsed} outside supported \
                             range {LUT3D_MIN_SIZE}..={LUT3D_MAX_SIZE}"
                        ));
                    }
                    size = Some(parsed);
                }
                "TITLE" => {
                    // Ignored entirely (including any quoted text).
                }
                "LUT_1D_SIZE" => {
                    return Err(format!(
                        "line {line_no}: LUT_1D_SIZE is not supported by this \
                         minimal 3D LUT parser"
                    ));
                }
                "DOMAIN_MIN" => {
                    lut3d_validate_cube_domain(&tokens, "DOMAIN_MIN", 0.0, line_no)?;
                }
                "DOMAIN_MAX" => {
                    lut3d_validate_cube_domain(&tokens, "DOMAIN_MAX", 1.0, line_no)?;
                }
                "DOMAIN" => {
                    if tokens.len() != 7 {
                        return Err(format!(
                            "line {line_no}: DOMAIN expects exactly 6 components \
                             (min RGB then max RGB)"
                        ));
                    }
                    for (pos, token) in tokens[1..].iter().enumerate() {
                        let expected = if pos < 3 { 0.0 } else { 1.0 };
                        let value = token.parse::<f32>().map_err(|_| {
                            format!("line {line_no}: invalid DOMAIN component {token:?}")
                        })?;
                        if !value.is_finite() || value != expected {
                            return Err(format!(
                                "line {line_no}: unsupported DOMAIN component \
                                 {token:?}: only the default 0..=1 domain is supported"
                            ));
                        }
                    }
                }
                _ => {
                    if tokens.len() != 3 {
                        return Err(format!(
                            "line {line_no}: expected LUT data triple (3 floats), \
                             found {} tokens",
                            tokens.len()
                        ));
                    }
                    for token in &tokens {
                        let value = token.parse::<f32>().map_err(|_| {
                            format!("line {line_no}: invalid LUT data value {token:?}")
                        })?;
                        if !value.is_finite() || !(0.0..=1.0).contains(&value) {
                            return Err(format!(
                                "line {line_no}: LUT data value {token:?} outside \
                                 the supported range 0.0..=1.0"
                            ));
                        }
                        data.push((value * 255.0).round().clamp(0.0, 255.0) as u8);
                    }
                }
            }
        }
        let size = size.ok_or_else(|| {
            "missing LUT_3D_SIZE header in .cube text".to_string()
        })?;
        // `size` was range-checked above, so the cube cannot overflow.
        let expected_triples = size * size * size;
        let actual_triples = data.len() / 3;
        if actual_triples != expected_triples {
            return Err(format!(
                "LUT data count mismatch for LUT_3D_SIZE {size}: \
                 expected {expected_triples} triples, found {actual_triples}"
            ));
        }
        Self::new(size, data)
    }
}

// --- 3D LUT file loading (T1410) -------------------------------------------

/// Maximum `.cube` file size accepted by [`load_lut_from_cube_file`]
/// (64 MiB). A `.cube` text LUT is at most a few MB even at size 64
/// (64^3 triples of short floats), so this is generous headroom while
/// keeping a crafted or accidental huge file from being read whole
/// into memory and parsed on the preview path.
pub const MAX_LUT_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// Whether `path` names a `.cube` LUT file: its extension equals
/// `"cube"` case-insensitively (`look.cube`, `look.CUBE` and
/// `archive.tar.cube` are `true`; `look.txt`, `look.cube.txt`, an
/// extensionless `look`, and a `cube` directory component are
/// `false`). Intended for open-dialog filters / picker validation;
/// [`load_lut_from_cube_file`] does not gate on the extension.
pub fn lut_file_is_cube(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("cube"))
}

/// Loads the `.cube` LUT at `path` from disk: reads the file capped
/// at [`MAX_LUT_FILE_BYTES`] (64 MiB) via
/// `crate::project_io::read_capped`, decodes the bytes as strict
/// UTF-8 (`.cube` is a text format, so invalid UTF-8 is an `Err`,
/// not lossy-replaced), and delegates parsing to
/// [`Lut3d::from_cube_text`]. The extension is not checked here —
/// gate pickers with [`lut_file_is_cube`] if desired.
///
/// Errors are strings naming `path`: an over-cap file fails before
/// parsing with a message naming the cap, other read failures
/// (missing file, permissions, …) name the underlying I/O error,
/// invalid UTF-8 is named as such, and parse errors propagate
/// unchanged from [`Lut3d::from_cube_text`].
pub fn load_lut_from_cube_file(path: &Path) -> Result<Lut3d, String> {
    load_lut_from_cube_file_with_cap(path, MAX_LUT_FILE_BYTES)
}

/// [`load_lut_from_cube_file`] with an explicit byte cap, factored
/// `pub(crate)` so tests (and internal callers) can exercise the
/// over-cap path with a small cap instead of a >64 MiB fixture file.
/// A file of exactly `max_bytes` is accepted; one byte over is not.
pub(crate) fn load_lut_from_cube_file_with_cap(
    path: &Path,
    max_bytes: u64,
) -> Result<Lut3d, String> {
    // Metadata pre-check: names this loader's actual cap precisely
    // (and fails before reading anything). A metadata failure (e.g.
    // a missing file) is ignored here and surfaces from the capped
    // read below with its path attached.
    if let Ok(metadata) = std::fs::metadata(path) {
        if metadata.len() > max_bytes {
            return Err(format!(
                "LUT file {} exceeds the {max_bytes}-byte cap ({} bytes)",
                path.display(),
                metadata.len()
            ));
        }
    }
    // TOCTOU-safe capped read: `read_capped` reads at most
    // `max_bytes + 1` bytes even if the file grows after the metadata
    // check above.
    let bytes = crate::project_io::read_capped(path, max_bytes).map_err(|err| {
        let message = err.to_string();
        if message.contains("exceeds") {
            // `read_capped`'s own over-cap wording hard-codes the
            // project-file limit, so restate it with this cap.
            format!("LUT file {} exceeds the {max_bytes}-byte cap", path.display())
        } else {
            format!("failed to read LUT file {}: {err}", path.display())
        }
    })?;
    let text = String::from_utf8(bytes)
        .map_err(|err| format!("LUT file {} is not valid UTF-8: {err}", path.display()))?;
    Lut3d::from_cube_text(&text)
}

// --- combined color-grade pipeline (T1337) ---------------------------------

/// The single combined white-balance + LUT grade pipeline for packed
/// RGBA bytes in place (stride 4, byte order R, G, B, A), shared by
/// the preview and export paths so the two cannot drift apart:
/// integrators must run this function (not an ad-hoc composition of
/// their own) on both paths to keep preview/export parity.
///
/// Order (the pipeline convention): **white balance first, then the
/// LUT**:
///
/// 1. [`apply_white_balance`] with (`kelvin`, `tint`), then
/// 2. [`Lut3d::apply`] with `lut`, when `lut` is `Some`.
///
/// LUTs are authored **post-WB** under this convention: a LUT's input
/// is assumed to be already white-balanced, so it is sampled on the
/// WB output, never on the original pixels. Reversing the order
/// gives different bytes in general and is not equivalent.
///
/// `lut == None` applies the white balance only. Alpha is untouched
/// by both stages, a trailing incomplete pixel (a final 1–3 bytes)
/// is left untouched, and an empty slice is a no-op.
///
/// Exact-identity shortcut: when [`grade_is_identity`] holds —
/// sanitized `kelvin == 6500` ([`WHITE_BALANCE_DEFAULT_KELVIN`]),
/// sanitized `tint == 0.0`, and `lut` is `None` or an identity LUT
/// ([`Lut3d::is_identity`]) — this function returns without touching
/// any byte. That is an exact identity by pipeline convention: it
/// deliberately differs from standalone [`apply_white_balance`] at
/// the same nominal parameters, which is only identity-*ish* because
/// the Tanner Helland gains at 6500 K are ≈ `(1.004, 1.0, 0.984)`,
/// not exactly `(1, 1, 1)` (a `128` grey becomes `(128, 128, 126)`
/// there; see [`kelvin_to_rgb_gains`]). Outside that nominal case
/// the function is exactly the sequential composition above: WB,
/// then LUT. A malformed `lut` (see [`Lut3d::sample`]) never takes
/// the shortcut; its `apply` samples as identity, so the net effect
/// is WB-only, but no identity is claimed for it.
///
/// Non-finite and out-of-range `kelvin`/`tint` sanitize exactly as in
/// [`kelvin_to_rgb_gains`] (and in [`grade_is_identity`], which this
/// function consults first).
pub fn apply_color_grade(rgba: &mut [u8], kelvin: f64, tint: f32, lut: Option<&Lut3d>) {
    if grade_is_identity(kelvin, tint, lut) {
        return;
    }
    apply_white_balance(rgba, kelvin, tint);
    if let Some(lut) = lut {
        lut.apply(rgba);
    }
}

/// Whether [`apply_color_grade`] with these parameters is guaranteed
/// to be an exact no-op (leave every byte untouched):
/// `sanitize_white_balance_kelvin(kelvin) == 6500` (i.e.
/// [`WHITE_BALANCE_DEFAULT_KELVIN`]) **and**
/// `sanitize_white_balance_tint(tint) == 0.0` **and** the LUT is
/// absent (`None`) or an identity lattice ([`Lut3d::is_identity`]).
///
/// "Sanitized" matters: non-finite `kelvin` falls back to 6500 K and
/// non-finite `tint` to `0.0`, so e.g. `(NaN, NaN, None)` is identity;
/// finite inputs clamp (`1000..=40000` K / `-1.0..=1.0`) and only an
/// exact sanitized `6500` / `0.0` counts — a clamped `1000 K` is not.
/// A malformed LUT is not identity ([`Lut3d::is_identity`] is `false`
/// for it), so it never makes a grade identity here.
///
/// This is the pipeline's nominal-neutral definition, and it is
/// truthful for [`apply_color_grade`] because that function
/// short-circuits on it (see there for how standalone
/// [`apply_white_balance`] at 6500 K / tint `0.0` differs by a
/// rounding-level tint). The identity-LUT check is O(`size^3`) (see
/// [`Lut3d::is_identity`]) and is only reached when the sanitized
/// white balance is already nominal-neutral.
pub fn grade_is_identity(kelvin: f64, tint: f32, lut: Option<&Lut3d>) -> bool {
    // Early returns keep the O(size^3) LUT check unreachable unless
    // the sanitized white balance is already nominal-neutral.
    if sanitize_white_balance_kelvin(kelvin) != WHITE_BALANCE_DEFAULT_KELVIN {
        return false;
    }
    if sanitize_white_balance_tint(tint) != 0.0 {
        return false;
    }
    match lut {
        None => true,
        Some(lut) => lut.is_identity(),
    }
}

// --- LUT picker hosting (T1744) --------------------------------------------

/// Smallest LUT picker intensity accepted by [`LutPickerState`]:
/// `0.0` is a byte-exact pass-through (see [`apply_lut_with_intensity`]).
pub const LUT_PICKER_MIN_INTENSITY: f32 = 0.0;
/// Largest LUT picker intensity accepted by [`LutPickerState`]: `1.0`
/// is the loaded LUT at full strength (plain [`Lut3d::apply`]).
pub const LUT_PICKER_MAX_INTENSITY: f32 = 1.0;
/// Intensity of a fresh or cleared [`LutPickerState`]: full strength,
/// so a newly picked LUT takes effect immediately. Non-finite
/// intensities sanitize back to this value (see
/// [`LutPickerState::sanitize`]).
pub const LUT_PICKER_DEFAULT_INTENSITY: f32 = 1.0;
/// Label shown by [`render_lut_picker_section`] when no LUT file path
/// has been selected yet.
pub const LUT_PICKER_NO_SELECTION_LABEL: &str = "No LUT selected";

/// Sanitized LUT intensity: finite values clamp to `0.0..=1.0`
/// ([`LUT_PICKER_MIN_INTENSITY`]..=[`LUT_PICKER_MAX_INTENSITY`]),
/// non-finite values fall back to [`LUT_PICKER_DEFAULT_INTENSITY`].
fn sanitize_lut_intensity(intensity: f32) -> f32 {
    if intensity.is_finite() {
        intensity.clamp(LUT_PICKER_MIN_INTENSITY, LUT_PICKER_MAX_INTENSITY)
    } else {
        LUT_PICKER_DEFAULT_INTENSITY
    }
}

/// Lib-side hosting state for a user-picked `.cube` 3D LUT (T1744,
/// AUDIT-EFFECTS-36 §3.6.5): the selected file path, the [`Lut3d`]
/// loaded from it, the blend intensity and the last load error, held
/// between frames alongside (not instead of) [`EffectState`],
/// [`ColorPanelState`] and [`ColorGradeState`].
///
/// This is the missing front end for the complete loader earlier in
/// this file ([`load_lut_from_cube_file`] / [`Lut3d::from_cube_text`]), which
/// previously had no callers: an integrator holds one of these,
/// renders [`render_lut_picker_section`], opens the platform file
/// dialog app-side (the follow-up mount; this module opens no dialog
/// and takes no `rfd` dependency) and feeds the chosen path to
/// `set_selected_path` (method
/// [`LutPickerState::set_selected_path`] or the free function of the
/// same name), which loads immediately. The loaded LUT then reaches
/// preview/export pixels through [`apply_lut_with_intensity`] (any
/// lattice size, per pixel) or through [`LutPickerState::blended_lut`]
/// baked into a same-size lattice for [`apply_color_grade`] — that
/// pipeline entry point has no intensity parameter, so it can only
/// consume the blended lattice at full strength.
///
/// Failure semantics (defined here, relied on by the tests): a failed
/// load **clears** any previously loaded LUT and records the loader's
/// message in `error`, while keeping `selected_path` (the attempted
/// path, so the UI can show what was picked) and `intensity`. There
/// is no stale-LUT fallback: after a failure the picker is inactive
/// and the frame grades exactly as if no LUT had been picked.
///
/// [`Self::default`] is empty and inactive: no path, no LUT, no
/// error, and intensity [`LUT_PICKER_DEFAULT_INTENSITY`] (`1.0`).
#[derive(Debug, Clone, PartialEq)]
pub struct LutPickerState {
    /// Path of the `.cube` file last handed to `set_selected_path`
    /// (kept even when loading it failed; `None` until then and after
    /// [`Self::clear`]).
    pub selected_path: Option<PathBuf>,
    /// LUT loaded from `selected_path`, when the last load succeeded
    /// (`None` before any load, after a failed load — see the struct
    /// docs — and after [`Self::clear`]).
    pub lut: Option<Lut3d>,
    /// Blend strength of the loaded LUT, `0.0..=1.0` (default
    /// [`LUT_PICKER_DEFAULT_INTENSITY`], `1.0` full strength; `0.0`
    /// is pass-through). Out-of-range or non-finite values are
    /// clamped/fallen back by [`Self::sanitize`] and by every apply
    /// path, which reads the sanitized value.
    pub intensity: f32,
    /// Message of the last failed load (the `Err` returned by
    /// [`Self::load_selected`], loader wording unchanged), when the
    /// last load attempt failed; `None` after a successful load,
    /// before any load, and after [`Self::clear`].
    pub error: Option<String>,
}

impl Default for LutPickerState {
    fn default() -> Self {
        Self {
            selected_path: None,
            lut: None,
            intensity: LUT_PICKER_DEFAULT_INTENSITY,
            error: None,
        }
    }
}

impl LutPickerState {
    /// Create an empty picker state (same as [`Self::default`]).
    pub fn new() -> Self {
        Self::default()
    }

    /// Clamp `intensity` into `0.0..=1.0` in place (non-finite values
    /// fall back to [`LUT_PICKER_DEFAULT_INTENSITY`]); see
    /// `sanitize_lut_intensity`. The path, LUT and error are left
    /// untouched.
    pub fn sanitize(&mut self) {
        self.intensity = sanitize_lut_intensity(self.intensity);
    }

    /// The `intensity` every apply path would use for this state:
    /// `self.intensity` sanitized (see [`Self::sanitize`]), without
    /// mutating the state.
    pub fn sanitized_intensity(&self) -> f32 {
        sanitize_lut_intensity(self.intensity)
    }

    /// Load the LUT at `selected_path` through
    /// [`load_lut_from_cube_file`], storing the result in `lut`.
    ///
    /// On success `error` is cleared and `Ok(())` is returned. On
    /// failure — including `selected_path == None`, reported as
    /// `"no LUT file selected"` — the previously loaded LUT (if any)
    /// is **cleared**, the error message is stored in `error` and
    /// also returned as `Err` (loader wording unchanged), and the
    /// picker is inactive afterwards; `selected_path` and
    /// `intensity` (sanitized) are kept. See the struct docs for why
    /// there is no keep-previous-LUT fallback.
    pub fn load_selected(&mut self) -> Result<(), String> {
        let Some(path) = self.selected_path.clone() else {
            let message = "no LUT file selected".to_string();
            self.lut = None;
            self.error = Some(message.clone());
            self.sanitize();
            return Err(message);
        };
        match load_lut_from_cube_file(&path) {
            Ok(lut) => {
                self.lut = Some(lut);
                self.error = None;
                self.sanitize();
                Ok(())
            }
            Err(message) => {
                self.lut = None;
                self.error = Some(message.clone());
                self.sanitize();
                Err(message)
            }
        }
    }

    /// Record `path` as the selected LUT file and load it
    /// immediately (see [`Self::load_selected`] for the success and
    /// failure semantics). This is the app-side seam for a file
    /// dialog: the follow-up mount opens `rfd` (or any platform
    /// picker), then calls this with the chosen path. Equivalent to
    /// the free `set_selected_path(state, path)` function.
    pub fn set_selected_path(&mut self, path: impl Into<PathBuf>) -> Result<(), String> {
        set_selected_path(self, path)
    }

    /// Reset to [`Self::default`]: no selected path, no loaded LUT,
    /// no error, and intensity back to
    /// [`LUT_PICKER_DEFAULT_INTENSITY`].
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Whether the picker currently grades frames: a LUT is loaded
    /// and its sanitized intensity is above `0.0`. An identity LUT at
    /// positive intensity still counts as active (this reports the
    /// selection, not whether the effect happens to change bytes;
    /// check [`Lut3d::is_identity`] for that).
    pub fn is_active(&self) -> bool {
        self.lut.is_some() && self.sanitized_intensity() > 0.0
    }

    /// The LUT lattice to hand [`apply_color_grade`] as its `lut`
    /// argument so the picked LUT takes effect at this state's
    /// intensity, blended entry-by-entry against `base` (same lattice
    /// order/size): each output byte is
    /// `round(base * (1 - t) + picked * t)` clamped to `0..=255` with
    /// the sanitized intensity `t`.
    ///
    /// Endpoints short-circuit before any size check: with no LUT
    /// loaded, or at sanitized intensity `0.0`, this returns
    /// `Some(base.clone())`; at intensity `1.0` it returns the picked
    /// LUT clone. Between the endpoints, a size mismatch between
    /// `base` and the picked LUT, or a malformed lattice on either
    /// side (see [`Lut3d::sample`]), yields `None` — there is no
    /// resampling of one lattice onto another's grid; use
    /// [`apply_lut_with_intensity`] per pixel for mismatched sizes
    /// instead. The returned lattice always passes
    /// [`Lut3d::new`]'s invariant at interior intensities.
    pub fn blended_lut(&self, base: &Lut3d) -> Option<Lut3d> {
        let Some(lut) = &self.lut else {
            return Some(base.clone());
        };
        let t = self.sanitized_intensity();
        if t <= 0.0 {
            return Some(base.clone());
        }
        if t >= 1.0 {
            return Some(lut.clone());
        }
        if lut.size != base.size
            || lut3d_expected_len(lut.size) != Some(lut.data.len())
            || lut3d_expected_len(base.size) != Some(base.data.len())
        {
            return None;
        }
        let data = base
            .data
            .iter()
            .zip(lut.data.iter())
            .map(|(&base_byte, &lut_byte)| {
                let blended = f32::from(base_byte) * (1.0 - t) + f32::from(lut_byte) * t;
                blended.round().clamp(0.0, 255.0) as u8
            })
            .collect();
        Lut3d::new(base.size, data).ok()
    }

    /// Alias for [`Self::blended_lut`]: the effective grade lattice
    /// (`base` blended toward the picked LUT at this state's
    /// intensity) for [`apply_color_grade`].
    pub fn blended_grade(&self, base: &Lut3d) -> Option<Lut3d> {
        self.blended_lut(base)
    }

    /// Apply the picked LUT to packed RGBA bytes in place at this
    /// state's sanitized intensity (see
    /// [`apply_lut_with_intensity`] for the exact blend); a no-op
    /// when no LUT is loaded or the sanitized intensity is `0.0`.
    pub fn apply_to_rgba(&self, rgba: &mut [u8]) {
        if let Some(lut) = &self.lut {
            apply_lut_blend_to_rgba(lut, self.sanitized_intensity(), rgba);
        }
    }

    /// Method spelling of [`apply_lut_with_intensity`].
    pub fn apply_lut_with_intensity(&self, rgba: &mut [u8]) {
        self.apply_to_rgba(rgba);
    }
}

/// Record `path` as `state`'s selected LUT file and load it
/// immediately (see [`LutPickerState::load_selected`] for the success
/// and failure semantics: a failed load clears any previously loaded
/// LUT, stores the message in `state.error` and returns it as `Err`).
/// This is the app-side seam for a file dialog — the follow-up mount
/// opens `rfd` (or any platform picker) and calls this with the
/// chosen path; this module itself opens no dialog. Equivalent to
/// [`LutPickerState::set_selected_path`].
pub fn set_selected_path(
    state: &mut LutPickerState,
    path: impl Into<PathBuf>,
) -> Result<(), String> {
    state.selected_path = Some(path.into());
    state.load_selected()
}

/// Blend core shared by the [`LutPickerState`] apply methods and
/// [`apply_lut_with_intensity`] (see there for the exact formula).
fn apply_lut_blend_to_rgba(lut: &Lut3d, intensity: f32, rgba: &mut [u8]) {
    let t = sanitize_lut_intensity(intensity);
    if t <= 0.0 {
        return;
    }
    if t >= 1.0 {
        lut.apply(rgba);
        return;
    }
    for pixel in rgba.chunks_exact_mut(4) {
        let sampled = lut.sample(pixel[0], pixel[1], pixel[2]);
        for channel in 0..3 {
            let blended =
                f32::from(pixel[channel]) * (1.0 - t) + f32::from(sampled[channel]) * t;
            pixel[channel] = blended.round().clamp(0.0, 255.0) as u8;
        }
        // pixel[3] (alpha) is deliberately untouched.
    }
}

/// Applies `state`'s picked LUT to packed RGBA bytes in place (stride
/// 4, byte order R, G, B, A) at `state`'s sanitized intensity,
/// blending per channel between the original byte and the
/// [`Lut3d::sample`] output: `round(original * (1 - t) + sampled * t)`
/// clamped to `0..=255`. Alpha is untouched and a trailing
/// incomplete pixel (a final 1–3 bytes) is left untouched, as in
/// [`Lut3d::apply`]; an empty slice is a no-op.
///
/// This exists because [`apply_color_grade`] — the combined
/// white-balance + LUT pipeline — takes an optional LUT at full
/// strength only and has no intensity parameter: at sanitized
/// intensity `1.0` this function is exactly [`Lut3d::apply`] with the
/// picked LUT, at `0.0` it is a byte-exact identity, and in between
/// it interpolates per pixel (any lattice size; no same-size lattice
/// is constructed — see [`LutPickerState::blended_lut`] for that
/// form). With no LUT loaded it is a no-op at any intensity. The
/// integrator composes it after white balance to keep the pipeline
/// order documented on [`apply_color_grade`] (WB first, then LUT):
/// `apply_white_balance` the frame, then call this.
pub fn apply_lut_with_intensity(state: &LutPickerState, rgba: &mut [u8]) {
    state.apply_to_rgba(rgba);
}

/// Percent label for a raw LUT intensity (T2128): sanitized via
/// `sanitize_lut_intensity` (finite values clamp to `0.0..=1.0`,
/// non-finite values fall back to [`LUT_PICKER_DEFAULT_INTENSITY`],
/// `1.0`) and formatted as `"{:.0}%"` of `sanitized * 100.0`.
pub fn lut_intensity_percent(intensity: f32) -> String {
    format!("{:.0}%", sanitize_lut_intensity(intensity) * 100.0)
}

/// Percent label for `state`'s LUT intensity (T2128): formatted as
/// `"{:.0}%"` of [`LutPickerState::sanitized_intensity`] `* 100.0`,
/// without mutating the state. Equivalent to
/// [`lut_intensity_percent`] applied to the sanitized intensity.
pub fn lut_intensity_label(state: &LutPickerState) -> String {
    format!("{:.0}%", state.sanitized_intensity() * 100.0)
}

/// The LUT picker section for the color panel layout (T1744): a "3D
/// LUT" heading, the currently selected path (or
/// [`LUT_PICKER_NO_SELECTION_LABEL`]), an Intensity slider over
/// `0.0..=1.0`, a "Clear LUT" button resetting the state via
/// [`LutPickerState::clear`], and the stored load error when the last
/// load failed. Choosing a new path is not done here — no file
/// dialog is opened from this module; the app-side follow-up mount
/// opens one (e.g. `rfd`) and calls `set_selected_path` with the
/// result (see [`LutPickerState`]). Fields are sanitized after the
/// controls, as in the white-balance section.
pub fn render_lut_picker_section(ui: &mut Ui, state: &mut LutPickerState) {
    ui.label("3D LUT");
    match &state.selected_path {
        Some(path) => {
            ui.label(path.display().to_string());
        }
        None => {
            ui.label(LUT_PICKER_NO_SELECTION_LABEL);
        }
    }
    if let Some(lut) = &state.lut {
        ui.label(format!(
            "LUT size: {}x{}x{}",
            lut.size, lut.size, lut.size
        ));
    }
    ui.add(
        egui::Slider::new(
            &mut state.intensity,
            LUT_PICKER_MIN_INTENSITY..=LUT_PICKER_MAX_INTENSITY,
        )
        .text("Intensity")
        .clamping(egui::SliderClamping::Always),
    );
    if ui.button("Clear LUT").clicked() {
        state.clear();
    }
    if let Some(error) = &state.error {
        ui.label(format!("LUT error: {error}"));
    }
    state.sanitize();
}

// --- partial colour grade: wheels / HSL / curves (T1668) -------------------

/// Smallest lift (shadow offset) accepted by [`ColorWheels`] /
/// [`wheels_filter_chain`]: ffmpeg `colorbalance` shadow parameters
/// run `-1.0..=1.0`.
pub const COLOR_WHEEL_LIFT_MIN: f32 = -1.0;
/// Largest lift (see [`COLOR_WHEEL_LIFT_MIN`]).
pub const COLOR_WHEEL_LIFT_MAX: f32 = 1.0;
/// Smallest gamma (exponent) accepted by [`ColorWheels`] /
/// [`wheels_filter_chain`]; `1.0` is neutral.
pub const COLOR_WHEEL_GAMMA_MIN: f32 = 0.25;
/// Largest gamma (see [`COLOR_WHEEL_GAMMA_MIN`]).
pub const COLOR_WHEEL_GAMMA_MAX: f32 = 4.0;
/// Smallest gain (highlight multiplier) accepted by [`ColorWheels`] /
/// [`wheels_filter_chain`]; `1.0` is neutral. The `0.0..=2.0` range
/// keeps the `gain - 1` highlight offset (see
/// [`wheels_filter_chain`]) inside ffmpeg `colorbalance`'s
/// `-1.0..=1.0` highlight range, so the panel gain slider uses
/// `0.0..=2.0` rather than the lift range `-1.0..=1.0` (which cannot
/// represent a gain above the neutral `1.0` multiplier).
pub const COLOR_WHEEL_GAIN_MIN: f32 = 0.0;
/// Largest gain (see [`COLOR_WHEEL_GAIN_MIN`]).
pub const COLOR_WHEEL_GAIN_MAX: f32 = 2.0;
/// Smallest hue shift in degrees accepted by [`HslAdjustment`] /
/// [`hsl_filter_chain`].
pub const HSL_HUE_MIN_DEG: f64 = -180.0;
/// Largest hue shift in degrees accepted by [`HslAdjustment`] /
/// [`hsl_filter_chain`].
pub const HSL_HUE_MAX_DEG: f64 = 180.0;
/// Smallest HSL saturation offset accepted by [`HslAdjustment`] /
/// [`hsl_filter_chain`]; `-1.0` maps to ffmpeg `eq` saturation `0`
/// (greyscale) and `0.0` is neutral.
pub const HSL_SATURATION_MIN: f64 = -1.0;
/// Largest HSL saturation offset accepted by [`HslAdjustment`] /
/// [`hsl_filter_chain`]; `1.0` maps to ffmpeg `eq` saturation `2`.
pub const HSL_SATURATION_MAX: f64 = 1.0;
/// Smallest HSL lightness offset accepted by [`HslAdjustment`] /
/// [`hsl_filter_chain`]; it is passed 1:1 as the ffmpeg `eq`
/// brightness offset, so `-1.0..=1.0` matches `eq` brightness.
pub const HSL_LIGHTNESS_MIN: f64 = -1.0;
/// Largest HSL lightness offset (see [`HSL_LIGHTNESS_MIN`]).
pub const HSL_LIGHTNESS_MAX: f64 = 1.0;
/// Honest panel label for the curves scope: point editing is a
/// separate follow-up; the section only shows the point count and
/// offers a reset (see [`render_color_grade_section`]).
pub const CURVE_POINT_EDITING_LABEL: &str = "Curve point editing coming soon";

/// The identity curves point list: the diagonal `(0, 0) -> (1, 1)`.
pub const CURVE_IDENTITY_POINTS: [(f64, f64); 2] = [(0.0, 0.0), (1.0, 1.0)];

/// Format a finite ffmpeg numeric value compactly (up to 4 decimal
/// places, trailing zeros and a bare dot trimmed, `-0` normalised to
/// `0`), mirroring `effects::build_eq_filter`'s formatting so the
/// grade builders and the `eq` builder agree byte-for-byte on shared
/// values. Callers pass sanitized (finite) values.
fn format_grade_number(value: f64) -> String {
    if value == 0.0 {
        return "0".to_string();
    }
    let mut text = format!("{value:.4}");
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

/// Sanitize one `f32` grade field: finite values clamp to
/// `min..=max`; non-finite values fall back to `neutral`.
fn sanitize_grade_f32(value: f32, min: f32, max: f32, neutral: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        neutral
    }
}

/// Sanitize one `f64` grade field (see `sanitize_grade_f32`).
fn sanitize_grade_f64(value: f64, min: f64, max: f64, neutral: f64) -> f64 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        neutral
    }
}

/// Lift/gamma/gain colour wheels (T1668): per-channel
/// (`[red, green, blue]`) shadow lift, midtone gamma and highlight
/// gain. [`Self::default`] is the identity grade (lift `0`, gamma
/// `1`, gain `1` per channel); see [`wheels_filter_chain`] for how
/// the fields map onto ffmpeg `colorbalance` and where that mapping
/// is only an approximation.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ColorWheels {
    /// Shadow lift per channel, `-1.0..=1.0` (default `0.0`).
    pub lift: [f32; 3],
    /// Midtone gamma (exponent) per channel, `0.25..=4.0`
    /// (default `1.0` neutral).
    pub gamma: [f32; 3],
    /// Highlight gain (multiplier) per channel, `0.0..=2.0`
    /// (default `1.0` neutral; see [`COLOR_WHEEL_GAIN_MIN`]).
    pub gain: [f32; 3],
}

impl Default for ColorWheels {
    fn default() -> Self {
        Self {
            lift: [0.0; 3],
            gamma: [1.0; 3],
            gain: [1.0; 3],
        }
    }
}

impl ColorWheels {
    /// Create the identity wheels (same as [`Self::default`]).
    pub fn new() -> Self {
        Self::default()
    }

    /// Clamp every field into its valid range in place: lift to
    /// `-1.0..=1.0`, gamma to `0.25..=4.0`, gain to `0.0..=2.0`;
    /// non-finite values fall back to neutral (`0` lift, `1` gamma
    /// and gain).
    pub fn sanitize(&mut self) {
        for value in &mut self.lift {
            *value = sanitize_grade_f32(
                *value,
                COLOR_WHEEL_LIFT_MIN,
                COLOR_WHEEL_LIFT_MAX,
                0.0,
            );
        }
        for value in &mut self.gamma {
            *value = sanitize_grade_f32(
                *value,
                COLOR_WHEEL_GAMMA_MIN,
                COLOR_WHEEL_GAMMA_MAX,
                1.0,
            );
        }
        for value in &mut self.gain {
            *value = sanitize_grade_f32(
                *value,
                COLOR_WHEEL_GAIN_MIN,
                COLOR_WHEEL_GAIN_MAX,
                1.0,
            );
        }
    }

    /// Whether this is the identity grade after sanitization (lift
    /// `0`, gamma `1`, gain `1` on every channel); non-finite fields
    /// sanitize to neutral first, so e.g. all-`NaN` lift/gamma/gain
    /// is identity.
    pub fn is_identity(&self) -> bool {
        let mut clean = *self;
        clean.sanitize();
        clean == Self::default()
    }
}

/// Midtone offset approximating a gamma exponent at mid-grey:
/// `0.5^gamma - 0.5`, so a `0.5` input maps to `0.5^gamma` exactly as
/// an exponent curve would there, and only approximately elsewhere
/// (see [`wheels_filter_chain`]).
fn wheel_gamma_to_mids_offset(gamma: f32) -> f64 {
    0.5_f64.powf(f64::from(gamma)) - 0.5
}

/// Build the ffmpeg `colorbalance` fragment for `wheels`, e.g.
/// `"colorbalance=rs=0.1:bs=-0.2:rm=-0.25:rh=0.5"`. Pure: `wheels` is
/// sanitized on a copy, never mutated. Returns `None` when the
/// sanitized wheels are identity (so an identity grade emits no
/// filter segment).
///
/// Mapping (ffmpeg `colorbalance` parameters in shadows / mids /
/// highlights order, non-neutral parameters only):
///
/// | wheels field | `colorbalance` parameter | value |
/// |--------------|--------------------------|-------|
/// | `lift[c]`    | `rs`/`gs`/`bs`           | `lift[c]` (offset, `-1..=1`) |
/// | `gamma[c]`   | `rm`/`gm`/`bm`           | `0.5^gamma[c] - 0.5` (see below) |
/// | `gain[c]`    | `rh`/`gh`/`bh`           | `gain[c] - 1` (offset, `-1..=1`) |
///
/// Honest approximation limits: ffmpeg `colorbalance` has no
/// exponent or multiplier parameters — every parameter is an
/// additive offset in its tonal region. Lift maps directly onto the
/// shadow offset. Gain (a multiplier) is approximated by the
/// additive highlight offset `gain - 1`, exact only in the sense
/// that a full-white highlight moves by that offset. Gamma (an
/// exponent) is approximated by a midtone offset chosen so mid-grey
/// (`0.5`) maps exactly as the exponent would (`0.5^gamma`); away
/// from mid-grey the offset curve and the exponent curve differ. An
/// exact exponent curve is available separately by sampling it into
/// points for [`curves_filter_chain`]; this builder deliberately
/// stays a single `colorbalance` segment, as specified.
pub fn wheels_filter_chain(wheels: &ColorWheels) -> Option<String> {
    let mut clean = *wheels;
    clean.sanitize();
    let mut params: Vec<String> = Vec::new();
    let shadow_names = ["rs", "gs", "bs"];
    let mids_names = ["rm", "gm", "bm"];
    let highlight_names = ["rh", "gh", "bh"];
    for channel in 0..3 {
        let text = format_grade_number(f64::from(clean.lift[channel]));
        if text != "0" {
            params.push(format!("{}={text}", shadow_names[channel]));
        }
    }
    for channel in 0..3 {
        let text = format_grade_number(wheel_gamma_to_mids_offset(clean.gamma[channel]));
        if text != "0" {
            params.push(format!("{}={text}", mids_names[channel]));
        }
    }
    for channel in 0..3 {
        let text = format_grade_number(f64::from(clean.gain[channel]) - 1.0);
        if text != "0" {
            params.push(format!("{}={text}", highlight_names[channel]));
        }
    }
    if params.is_empty() {
        None
    } else {
        Some(format!("colorbalance={}", params.join(":")))
    }
}

/// HSL adjustment (T1668): a global hue rotation plus saturation and
/// lightness offsets. [`Self::default`] (all zeroes) is identity;
/// see [`hsl_filter_chain`] for the exact ffmpeg mapping and its
/// approximation limits.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct HslAdjustment {
    /// Hue rotation in degrees, `-180.0..=180.0` (default `0.0`).
    pub hue_shift_deg: f64,
    /// Saturation offset, `-1.0..=1.0` (default `0.0` neutral;
    /// `-1.0` is greyscale via an `eq` saturation multiplier of `0`).
    pub saturation: f64,
    /// Lightness offset, `-1.0..=1.0` (default `0.0` neutral), passed
    /// 1:1 as the ffmpeg `eq` brightness offset.
    pub lightness: f64,
}

impl HslAdjustment {
    /// Create the identity adjustment (same as [`Self::default`]).
    pub fn new() -> Self {
        Self::default()
    }

    /// Clamp every field into its valid range in place: hue to
    /// `-180.0..=180.0` degrees, saturation and lightness to
    /// `-1.0..=1.0`; non-finite values fall back to neutral (`0.0`).
    pub fn sanitize(&mut self) {
        self.hue_shift_deg =
            sanitize_grade_f64(self.hue_shift_deg, HSL_HUE_MIN_DEG, HSL_HUE_MAX_DEG, 0.0);
        self.saturation =
            sanitize_grade_f64(self.saturation, HSL_SATURATION_MIN, HSL_SATURATION_MAX, 0.0);
        self.lightness =
            sanitize_grade_f64(self.lightness, HSL_LIGHTNESS_MIN, HSL_LIGHTNESS_MAX, 0.0);
    }

    /// Whether this is the identity adjustment after sanitization
    /// (all fields neutral); non-finite fields sanitize to neutral
    /// first.
    pub fn is_identity(&self) -> bool {
        let mut clean = *self;
        clean.sanitize();
        clean == Self::default()
    }
}

/// Build the ffmpeg fragment for `adjustment`, e.g.
/// `"hue=h=-45,eq=brightness=0.1:saturation=1.5"`. Pure:
/// `adjustment` is sanitized on a copy, never mutated. Returns
/// `None` when the sanitized adjustment is identity.
///
/// Segment ordering (documented, deterministic): the `hue=h=`
/// rotation segment first (when `hue_shift_deg` is non-neutral),
/// then a single `eq` segment listing `brightness=<lightness>`
/// (when `lightness` is non-neutral) followed by
/// `saturation=<1 + saturation>` (when `saturation` is
/// non-neutral). Neutral parameters are omitted, mirroring
/// `effects::build_eq_filter`.
///
/// Honest approximation limits: ffmpeg has no per-channel HSL
/// filter in this chain — hue is a global rotation, saturation is
/// the global `eq` chroma multiplier and lightness is the global
/// `eq` brightness offset. The field names follow the panel/API
/// vocabulary; the emitted filter is exactly the segments above.
pub fn hsl_filter_chain(adjustment: &HslAdjustment) -> Option<String> {
    let mut clean = *adjustment;
    clean.sanitize();
    let mut segments: Vec<String> = Vec::new();
    let hue_text = format_grade_number(clean.hue_shift_deg);
    if hue_text != "0" {
        segments.push(format!("hue=h={hue_text}"));
    }
    let mut eq_parts: Vec<String> = Vec::new();
    let lightness_text = format_grade_number(clean.lightness);
    if lightness_text != "0" {
        eq_parts.push(format!("brightness={lightness_text}"));
    }
    // Note: saturation_text may legitimately be "0" (sat == -1,
    // greyscale), so inclusion is keyed on the offset, not the text.
    let saturation_text = format_grade_number(1.0 + clean.saturation);
    if clean.saturation != 0.0 {
        eq_parts.push(format!("saturation={saturation_text}"));
    }
    if !eq_parts.is_empty() {
        segments.push(format!("eq={}", eq_parts.join(":")));
    }
    if segments.is_empty() {
        None
    } else {
        Some(segments.join(","))
    }
}

/// Sanitize one curves coordinate: finite values clamp to
/// `0.0..=1.0`; non-finite values fall back to `0.0`.
fn sanitize_curve_coordinate(value: f64) -> f64 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Sanitize a curves point list (see [`curves_filter_chain`] for the
/// full contract): coordinates clamp to `0.0..=1.0` (non-finite
/// become `0.0`, except a supplied right endpoint's `y` — see
/// below), points sort by `x` then `y`, and duplicate `x` values
/// keep only the lowest `y`.
///
/// Endpoint contract (T2645, web parity): for lists of at least two
/// points the result always spans `x = 0..=1`, but a *supplied*
/// endpoint's `y` is preserved (clamped to `0.0..=1.0`; non-finite
/// falls back to that side's identity default — `0.0` at the start,
/// `1.0` at the end), matching the web `CurvesEditor.tsx`, whose
/// endpoints move only vertically, and `buildCurveLut8` in
/// `color-grading-engine.ts`, which inserts `(0, 0)` / `(1, 1)`
/// only when no endpoint at that `x` is supplied and otherwise
/// applies the points as-is. Only a *missing* endpoint is
/// inserted, at `(0, 0)` / `(1, 1)`; interior points are kept
/// unchanged (coordinates sanitized as above). Lists of fewer
/// than two points are returned clamped and sorted without
/// inserted endpoints.
///
/// Behaviour change (T2645): before this change supplied endpoint
/// `y` values were forced to `0` / `1` here, so endpoint-`y` edits
/// snapped back at apply/host time. Sanitizing only maps points
/// at apply time — it never rewrites stored points — so clips
/// graded before this change with snapped endpoints stay snapped
/// (their persisted points on disk are unchanged), while stored
/// non-standard endpoints (e.g. from web projects) are now
/// honored instead of being discarded.
pub fn sanitize_curve_points(points: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let mut cleaned: Vec<(f64, f64)> = points
        .iter()
        .map(|&(x, y)| {
            let x = sanitize_curve_coordinate(x);
            // A right endpoint (after clamping) with a non-finite
            // `y` falls back to its identity default `1.0`, not the
            // generic `0.0` — mirroring the missing-endpoint insert
            // below. The left side's generic fallback `0.0` already
            // is its identity default.
            let y = if x == 1.0 && !y.is_finite() {
                1.0
            } else {
                sanitize_curve_coordinate(y)
            };
            (x, y)
        })
        .collect();
    cleaned.sort_by(|left, right| {
        left.0
            .partial_cmp(&right.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                left.1
                    .partial_cmp(&right.1)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    });
    if cleaned.len() < 2 {
        return cleaned;
    }
    // Preserve a supplied endpoint's `y` per side; insert the
    // identity endpoint only when none was supplied at that `x`.
    // Sorting by `x` then `y` plus skipping subsequent duplicates
    // keeps the lowest `y` per `x`, endpoints included — the same
    // rule [`curves_editor_normalize_points`] applies.
    let mut start_y = 0.0;
    let mut end_y = 1.0;
    let mut result: Vec<(f64, f64)> = Vec::new();
    let mut last_x: Option<f64> = None;
    for &(x, y) in &cleaned {
        if last_x == Some(x) {
            continue;
        }
        last_x = Some(x);
        if x == 0.0 {
            start_y = y;
        } else if x == 1.0 {
            end_y = y;
        } else {
            result.push((x, y));
        }
    }
    let mut sanitized = Vec::with_capacity(result.len() + 2);
    sanitized.push((0.0, start_y));
    sanitized.extend(result);
    sanitized.push((1.0, end_y));
    sanitized
}

/// Build the ffmpeg `curves` fragment for one shared point list,
/// e.g. `"curves=r='0/0 0.5/0.25 1/1'"`. Pure: `points` is sanitized
/// on a copy (see [`sanitize_curve_points`]), never mutated.
///
/// The single point list is emitted once, on the `r=` channel, in
/// the specified single-channel form; an integrator wanting the same
/// curve on green/blue must replicate the point list onto those
/// channels (or use ffmpeg's own channel options) at wiring time —
/// this builder does not silently claim `r=` covers them.
///
/// Returns `None` when `points` holds fewer than two points, or when
/// the sanitized curve is the identity diagonal (`y == x` at every
/// point, endpoints included — e.g. `[(0, 0), (1, 1)]` or any
/// all-diagonal list, sorted or not). Numbers are formatted with
/// the grade builders' shared 4-decimal trimming, as in the other
/// builders.
///
/// Endpoint `y` values are emitted verbatim from the sanitized
/// points (T2645): ffmpeg `curves` accepts endpoint `y != 0` / `1`
/// (e.g. `"curves=r='0/0.2 1/0.8'"`), so a supplied non-standard
/// endpoint makes the chain active rather than identity.
pub fn curves_filter_chain(points: &[(f64, f64)]) -> Option<String> {
    if points.len() < 2 {
        return None;
    }
    let cleaned = sanitize_curve_points(points);
    if cleaned.iter().all(|&(x, y)| x == y) {
        return None;
    }
    let text = cleaned
        .iter()
        .map(|&(x, y)| format!("{}/{}", format_grade_number(x), format_grade_number(y)))
        .collect::<Vec<String>>()
        .join(" ");
    Some(format!("curves=r='{text}'"))
}

/// Combined partial colour-grade panel state (T1668): the wheels,
/// HSL adjustment and curves point list held between frames,
/// alongside (not instead of) [`EffectState`], [`ColorPanelState`]
/// and [`Lut3d`]. [`Self::default`] is identity on every part
/// (identity wheels/HSL and the diagonal [`CURVE_IDENTITY_POINTS`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ColorGradeState {
    /// Lift/gamma/gain wheels (see [`ColorWheels`]).
    pub wheels: ColorWheels,
    /// Hue/saturation/lightness adjustment (see [`HslAdjustment`]).
    pub hsl: HslAdjustment,
    /// Shared curves points `(x, y)` in `0.0..=1.0` (see
    /// [`curves_filter_chain`]); identity is `[(0, 0), (1, 1)]`.
    pub curves_points: Vec<(f64, f64)>,
}

impl Default for ColorGradeState {
    fn default() -> Self {
        Self {
            wheels: ColorWheels::default(),
            hsl: HslAdjustment::default(),
            curves_points: CURVE_IDENTITY_POINTS.to_vec(),
        }
    }
}

impl ColorGradeState {
    /// Create the identity grade state (same as [`Self::default`]).
    pub fn new() -> Self {
        Self::default()
    }

    /// Sanitize every part in place: wheels and HSL fields clamp to
    /// their ranges (non-finite to neutral) and `curves_points` is
    /// replaced by [`sanitize_curve_points`] of itself.
    pub fn sanitize(&mut self) {
        self.wheels.sanitize();
        self.hsl.sanitize();
        self.curves_points = sanitize_curve_points(&self.curves_points);
    }

    /// Restore the identity grade (see [`Self::default`]).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Whether the whole grade is a no-op: identity wheels and HSL
    /// (after sanitization) and a curves list whose chain is `None`
    /// (fewer than two points, or the identity diagonal).
    pub fn is_identity(&self) -> bool {
        self.wheels.is_identity()
            && self.hsl.is_identity()
            && curves_filter_chain(&self.curves_points).is_none()
    }
}

/// Build the combined ffmpeg fragment for a [`ColorGradeState`]:
/// wheels, then HSL, then curves, joined with `,`; parts whose
/// builder returns `None` contribute nothing, and an identity grade
/// returns `None`. Pure: `grade` is never mutated. The segment
/// order is the panel's documented application order
/// (tonal wheels -> hue/saturation/lightness -> master curve).
pub fn color_grade_filter_chain(grade: &ColorGradeState) -> Option<String> {
    let segments: Vec<String> = vec![
        wheels_filter_chain(&grade.wheels),
        hsl_filter_chain(&grade.hsl),
        curves_filter_chain(&grade.curves_points),
    ]
    .into_iter()
    .flatten()
    .collect();
    if segments.is_empty() {
        None
    } else {
        Some(segments.join(","))
    }
}

// --- colour-grade preview apply (T2575) ------------------------------------

/// Clamp a normalized channel to `0.0..=1.0` (finite by construction
/// on sanitized grades; see [`apply_color_grade_rgba`]).
fn color_grade_clamp01(value: f32) -> f32 {
    value.clamp(0.0, 1.0)
}

/// One normalized channel back to a byte, rounded to nearest
/// (half away from zero, via `f32::round`) and clamped — the same
/// rounding the white-balance core apply uses on write-back.
fn color_grade_to_byte(value: f32) -> u8 {
    (color_grade_clamp01(value) * 255.0).round() as u8
}

/// Sample a curves point list at `x` by piecewise-linear
/// interpolation between successive control points — the exact
/// interpolation [`build_color_grade_curve_lut`] bakes into its
/// 256-entry LUT (extracted verbatim from that builder, T2622, so
/// the curves editor's polyline and the preview LUT are one graph:
/// the editor paints straight segments through the control points,
/// which is this function's graph between knots).
///
/// `points` is assumed already sanitized/normalized (finite,
/// clamped, sorted by increasing `x`); callers sanitize first
/// ([`sanitize_curve_points`] in the LUT builder,
/// [`curves_editor_normalize_points`] in the editor). For lists of
/// at least two points the value at or below the first `x` is the
/// first point's `y`, at or above the last `x` the last point's
/// `y`, and between knots it is the linear segment value (a
/// zero-width segment yields its right `y`, as before). An empty
/// list yields the sanitized `x` itself (the identity diagonal,
/// clamped) and a single point its `y` everywhere.
fn sample_curve_points(points: &[(f64, f64)], x: f64) -> f64 {
    if points.is_empty() {
        return sanitize_curve_coordinate(x);
    }
    if points.len() == 1 {
        return points[0].1;
    }
    if x <= points[0].0 {
        points[0].1
    } else if x >= points[points.len() - 1].0 {
        points[points.len() - 1].1
    } else {
        let mut interpolated = points[points.len() - 1].1;
        for pair in points.windows(2) {
            let (x0, y0) = pair[0];
            let (x1, y1) = pair[1];
            if x >= x0 && x <= x1 {
                interpolated = if x1 > x0 {
                    y0 + (x - x0) / (x1 - x0) * (y1 - y0)
                } else {
                    y1
                };
                break;
            }
        }
        interpolated
    }
}

/// Build the 256-entry curve LUT for [`apply_color_grade_rgba`] from
/// `points`: the list is sanitized first ([`sanitize_curve_points`]
/// — coordinates clamped, sorted by `x`, duplicate `x` dropped, a
/// supplied endpoint's `y` preserved and a missing endpoint
/// inserted at `(0, 0)` / `(1, 1)` for lists of at least two
/// points; T2645), then each byte `i` maps through piecewise-linear
/// interpolation between successive control points at `x = i / 255`
/// (outside the point range the nearest endpoint value holds — so
/// entry `0` is the start endpoint's `y` and entry `255` the end
/// endpoint's `y`, now honored as supplied; a list of fewer than
/// two points yields the identity LUT).
///
/// Piecewise-linear is the monotonic interpolation the preview
/// specifies: it passes exactly through every control point and
/// cannot overshoot between them. It is deliberately *not* ffmpeg
/// `curves`' default natural cubic spline (the chain emits no
/// `interp=` option, so export splines between knots) — the two
/// agree at the knots and differ slightly between them; that
/// residual is a documented preview/export asymmetry, accepted in
/// favour of a monotonic, overshoot-free preview LUT.
fn build_color_grade_curve_lut(points: &[(f64, f64)]) -> [u8; 256] {
    let cleaned = sanitize_curve_points(points);
    let mut lut = [0_u8; 256];
    if cleaned.len() < 2 {
        for (index, entry) in lut.iter_mut().enumerate() {
            *entry = index as u8;
        }
        return lut;
    }
    for (index, entry) in lut.iter_mut().enumerate() {
        let x = index as f64 / 255.0;
        let y = sample_curve_points(&cleaned, x);
        *entry = (y.clamp(0.0, 1.0) * 255.0).round() as u8;
    }
    lut
}

/// RGB -> HSL (web `rgb2hsl`, `color-grading-engine.ts:228-251` /
/// CPU `rgbToHsl` there): hue in `0.0..1.0` turns, saturation and
/// lightness in `0.0..=1.0`; achromatic inputs give hue/saturation
/// `0`. Only used for the hue stage of [`apply_color_grade_rgba`].
fn color_grade_rgb_to_hsl(red: f32, green: f32, blue: f32) -> (f32, f32, f32) {
    let max = red.max(green).max(blue);
    let min = red.min(green).min(blue);
    let lightness = (max + min) * 0.5;
    if max == min {
        return (0.0, 0.0, lightness);
    }
    let delta = max - min;
    let saturation = if lightness > 0.5 {
        delta / (2.0 - max - min)
    } else {
        delta / (max + min)
    };
    let hue = if max == red {
        (green - blue) / delta + if green < blue { 6.0 } else { 0.0 }
    } else if max == green {
        (blue - red) / delta + 2.0
    } else {
        (red - green) / delta + 4.0
    };
    (hue / 6.0, saturation, lightness)
}

/// One channel of [`color_grade_hsl_to_rgb`] (web `hue2rgb`,
/// `color-grading-engine.ts:253-260`): `t` (a hue plus a +/-1/3
/// channel offset, so within one turn of `[0, 1)`) wraps once.
fn color_grade_hue_to_rgb(p: f32, q: f32, t: f32) -> f32 {
    let mut t = t;
    if t < 0.0 {
        t += 1.0;
    }
    if t > 1.0 {
        t -= 1.0;
    }
    if t < 1.0 / 6.0 {
        p + (q - p) * 6.0 * t
    } else if t < 0.5 {
        q
    } else if t < 2.0 / 3.0 {
        p + (q - p) * (2.0 / 3.0 - t) * 6.0
    } else {
        p
    }
}

/// HSL -> RGB (web `hsl2rgb`, `color-grading-engine.ts:262-275`).
fn color_grade_hsl_to_rgb(hue: f32, saturation: f32, lightness: f32) -> [f32; 3] {
    if saturation == 0.0 {
        return [lightness; 3];
    }
    let q = if lightness < 0.5 {
        lightness * (1.0 + saturation)
    } else {
        lightness + saturation - lightness * saturation
    };
    let p = 2.0 * lightness - q;
    [
        color_grade_hue_to_rgb(p, q, hue + 1.0 / 3.0),
        color_grade_hue_to_rgb(p, q, hue),
        color_grade_hue_to_rgb(p, q, hue - 1.0 / 3.0),
    ]
}

/// Applies a [`ColorGradeState`] (wheels / scalar HSL / curves) to
/// one packed RGBA frame in place (stride 4, byte order R, G, B, A;
/// alpha untouched): the CPU preview counterpart of
/// [`color_grade_filter_chain`]. Grade only — no white balance and
/// no LUT; the preview composition is white balance (separate call,
/// [`apply_white_balance_rgba`]) -> this function -> LUT (existing
/// app block), matching the export segment order in
/// `export::color_grading_filter_segment` (WB first, then the grade
/// chain; queue-level LUT terminal).
///
/// Contract mirrors [`apply_white_balance_rgba`]: returns `false`
/// — without mutating any byte — when `width` or `height` is `0`,
/// when `width * height * 4` overflows (checked arithmetic), or
/// when `rgba.len()` is not exactly `width * height * 4` (validation
/// runs first, so even an identity grade returns `false` there).
/// Returns `true` on success, including the exact-identity case:
/// when the sanitized grade `is_identity` ([`ColorGradeState::is_identity`])
/// the buffer is left byte-for-byte untouched. Sanitization works
/// on a clone — `state` is never mutated, and non-finite fields
/// fall back to neutral exactly as in the filter builders.
///
/// Stage order and math mirror the export chain
/// ([`color_grade_filter_chain`]: wheels, then HSL, then curves).
/// Intermediate values stay in normalized float between stages and
/// round once on write-back (the curve stage's byte LUT quantizes
/// its red input, as a LUT must):
///
/// - **Wheels** reproduce the emitted `colorbalance` offsets
///   ([`wheels_filter_chain`]): `lift[c]` as the shadow offset,
///   `0.5^gamma[c] - 0.5` ([`wheel_gamma_to_mids_offset`]) as the
///   midtone offset, `gain[c] - 1` as the highlight offset. Mirroring
///   ffmpeg's `colorbalance` per-component sum, a pixel's
///   `l = max(r, g, b) + min(r, g, b)` (range `0.0..=2.0`) weights
///   the three offsets by `0.7 * clip((0.333 - l) * 4 + 0.5)`,
///   `0.7 * clip((l - 0.333) * 4 + 0.5) * clip((1 - l - 0.333) * 4
///   \+ 0.5)` and `0.7 * clip((l + 0.333 - 1) * 4 + 0.5)` respectively
///   (clips to `0.0..=1.0`), added to the channel and clamped.
///   Export parity wins over the web wheel shader
///   (`color-grading-engine.ts:179-189`: smoothstep weights on
///   Rec.601 luma, `pow(rgb, 1 / midtonesGamma)`, weighted gain
///   multiplier) and over the naive `pow(gain * in + lift,
///   1 / gamma)` reading: gamma here follows the native builder's
///   own semantics (the builder's midtone offset is exact at
///   mid-grey for an exponent of `gamma`, `0.5^gamma` — so
///   `gamma > 1` *lowers* midtones), and gain acts through its
///   emitted highlight offset (exact at full white: white moves by
///   `gain - 1`). The chain formats offsets to 4 decimal places;
///   the preview keeps full precision (sub-1/20000 offsets).
/// - **HSL** mirrors [`hsl_filter_chain`]'s segments: the `hue=h=`
///   rotation first, as an HSL hue shift (web shader convention:
///   `hue += hue_shift_deg / 360`), then the single `eq` segment —
///   saturation as the multiplier `1 + saturation` scaling each
///   channel around the pixel's Rec.709 luma (the coefficients of
///   [`luma_rec709`]; offset `-1.0` is a factor of `0`, i.e.
///   greyscale) and lightness as the `eq` brightness offset added
///   to every channel. The saturation/lightness pair commutes
///   (scaling around luma preserves luma; the offset shifts luma
///   only), as it must to mirror one `eq` segment. Hue rotation in
///   HSL space is a preview approximation of ffmpeg `hue` (which
///   rotates YUV chroma planes): greys are preserved either way.
/// - **Curves** build a 256-entry LUT from `curves_points` (see
///   `build_color_grade_curve_lut`) and apply it to the **red
///   channel only**, mirroring the chain's `curves=r='...'` form
///   exactly: green and blue pass this stage unchanged. This is a
///   deliberate, documented asymmetry — the web master curve
///   applies to every channel (and [`web_curves_from_native`]
///   already notes a native-authored curve is red-only at apply
///   time), but preview/export parity is the ground truth here, so
///   a strong curve tints the preview red exactly as the export
///   does.
///
/// App wiring follow-up (not done here — STOP-report scope): in
/// `app.rs`'s `central_preview_ui`, immediately after the T2542
/// white-balance guarded-apply block and before the T2051 LUT
/// block, clone the retained `PreviewPane::frame_rgba` bytes, call
/// this function with the sanitized `color_grade_state`, and
/// install via `PreviewPane::set_program_frame_rgba` under a new
/// fingerprint triple (`grade_applied_source_fp` /
/// `grade_applied_graded_fp` / a sanitized-state params snapshot)
/// mirroring the WB `wb_applied_*` guards — with the WB block's
/// cross-check extended so a finished grade composition is never
/// re-white-balanced (see the report for the full anchor list).
pub fn apply_color_grade_rgba(
    rgba: &mut [u8],
    width: u32,
    height: u32,
    state: &ColorGradeState,
) -> bool {
    if width == 0 || height == 0 {
        return false;
    }
    let Some(byte_len) = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
    else {
        return false;
    };
    if rgba.len() != byte_len {
        return false;
    }
    let mut clean = state.clone();
    clean.sanitize();
    if clean.is_identity() {
        return true;
    }

    // Wheels: the exact offsets `wheels_filter_chain` emits.
    let wheels_identity = clean.wheels.is_identity();
    let lift = clean.wheels.lift;
    let mids_offset = [
        wheel_gamma_to_mids_offset(clean.wheels.gamma[0]) as f32,
        wheel_gamma_to_mids_offset(clean.wheels.gamma[1]) as f32,
        wheel_gamma_to_mids_offset(clean.wheels.gamma[2]) as f32,
    ];
    let highlight_offset = [
        clean.wheels.gain[0] - 1.0,
        clean.wheels.gain[1] - 1.0,
        clean.wheels.gain[2] - 1.0,
    ];

    // HSL: hue segment, then the eq saturation/lightness pair.
    let hue_shift_deg = clean.hsl.hue_shift_deg as f32;
    let saturation_factor = (1.0 + clean.hsl.saturation) as f32;
    let lightness_offset = clean.hsl.lightness as f32;
    let hsl_identity = clean.hsl.is_identity();

    // Curves: `curves=r=` — red-only LUT, active only when the
    // chain builder would emit the segment.
    let curves_active = curves_filter_chain(&clean.curves_points).is_some();
    let curve_lut = build_color_grade_curve_lut(&clean.curves_points);

    for pixel in rgba.chunks_exact_mut(4) {
        let mut rgb = [
            f32::from(pixel[0]) / 255.0,
            f32::from(pixel[1]) / 255.0,
            f32::from(pixel[2]) / 255.0,
        ];

        // Wheels (`colorbalance`): additive tonal-region offsets
        // weighted by `l = max + min` (ffmpeg `get_component`).
        if !wheels_identity {
            let l = rgb[0].max(rgb[1]).max(rgb[2]) + rgb[0].min(rgb[1]).min(rgb[2]);
            let shadow_weight = ((0.333 - l) * 4.0 + 0.5).clamp(0.0, 1.0) * 0.7;
            let mids_weight = ((l - 0.333) * 4.0 + 0.5).clamp(0.0, 1.0)
                * ((1.0 - l - 0.333) * 4.0 + 0.5).clamp(0.0, 1.0)
                * 0.7;
            let highlight_weight = ((l + 0.333 - 1.0) * 4.0 + 0.5).clamp(0.0, 1.0) * 0.7;
            for channel in 0..3 {
                rgb[channel] = color_grade_clamp01(
                    rgb[channel]
                        + lift[channel] * shadow_weight
                        + mids_offset[channel] * mids_weight
                        + highlight_offset[channel] * highlight_weight,
                );
            }
        }

        // HSL: hue rotation, then saturation around luma plus the
        // lightness offset (`eq` brightness), as in the chain.
        if !hsl_identity {
            if hue_shift_deg != 0.0 {
                let (hue, saturation, lightness) =
                    color_grade_rgb_to_hsl(rgb[0], rgb[1], rgb[2]);
                let hue = (hue + hue_shift_deg / 360.0).rem_euclid(1.0);
                rgb = color_grade_hsl_to_rgb(hue, saturation, lightness);
                for channel in rgb.iter_mut() {
                    *channel = color_grade_clamp01(*channel);
                }
            }
            if saturation_factor != 1.0 {
                let luma = 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2];
                for channel in rgb.iter_mut() {
                    *channel = luma + (*channel - luma) * saturation_factor;
                }
            }
            if lightness_offset != 0.0 {
                for channel in rgb.iter_mut() {
                    *channel += lightness_offset;
                }
            }
            for channel in rgb.iter_mut() {
                *channel = color_grade_clamp01(*channel);
            }
        }

        // Curves: red-only LUT (see the function docs); green/blue
        // and alpha are untouched by this stage.
        let red = color_grade_to_byte(rgb[0]);
        pixel[0] = if curves_active {
            curve_lut[red as usize]
        } else {
            red
        };
        pixel[1] = color_grade_to_byte(rgb[1]);
        pixel[2] = color_grade_to_byte(rgb[2]);
    }
    true
}

// --- per-hue-sector HSL (T2714) --------------------------------------------
//
// Decision (by infra read): LUT generation IS feasible with the
// existing infrastructure in this file — [`Lut3d`] validates,
// samples (trilinear) and applies lattices, [`lut3d_filter_chain`]
// builds the export segment for a `.cube` path, `Lut3d` already
// parses `.cube` text (so a writer round-trips through it), and the
// web RGB<->HSL conversions already exist for the scalar preview
// (`color_grade_rgb_to_hsl` / `color_grade_hsl_to_rgb`). What was
// missing is only a cube writer and the sector math/state below.
// The scalar [`HslAdjustment`] / [`hsl_filter_chain`] path is left
// byte-for-byte unchanged: ffmpeg `hue` is a global rotation and
// `eq` saturation/brightness are global, so per-sector adjustments
// are NOT expressible there (the web engine applies them per sector
// in its HSL shader / `applyHslToData`).
//
// Sector definition (web-faithful, hard boundaries — no smoothing):
// a pixel's sector is `floor(hue_turns * 8) % 8` of its ORIGINAL
// hue (`HSLControls.tsx` colour ranges in index order; engine
// shader + `applyHslToData`), then that sector's adjustments apply:
// `hue = fract(hue + hue_deg / 360)`, saturation/luminance added
// and clamped to `0.0..=1.0`. Achromatic pixels have hue `0`, so
// they land in sector 0 (reds) exactly as on web — a reds
// saturation offset colourizes greys.
//
// Known approximation vs web: a generated LUT applied/sampled
// trilinearly (preview [`Lut3d::apply`] or ffmpeg `lut3d`) blends
// across sector-boundary cells, where the web shader switches
// hard at multiples of 45 degrees, and quantizes to 8 bits per
// lattice entry. [`apply_hsl_sectors_rgba`] applies the exact
// hard-sector math per pixel instead. Preview/export parity
// therefore requires choosing ONE path on both sides: the LUT
// (generate once with [`hsl_sectors_to_lut3d`], apply in preview,
// serialize the same lattice to `.cube` for export) or the direct
// per-pixel apply (web-exact in preview, no ffmpeg export
// equivalent in this slice — STOP, see
// [`hsl_sectors_export_filter_chain`]).

/// Number of per-hue HSL sectors: the web `COLOR_RANGES` length
/// (`HSLControls.tsx`) and the `HslValues` carrier array length
/// (`DEFAULT_HSL`, eight zeroes per array).
pub const HSL_SECTOR_COUNT: usize = 8;

/// Display names of the 8 HSL sectors, in carrier/web index order
/// (`HSLControls.tsx` `COLOR_RANGES` `fullLabel`s). Sector `i`
/// covers original hues in `[45*i, 45*(i+1))` degrees (see
/// [`hsl_sector_hue_range_deg`]).
pub const HSL_SECTOR_NAMES: [&str; HSL_SECTOR_COUNT] = [
    "Reds", "Oranges", "Yellows", "Greens", "Cyans", "Blues", "Purples", "Magentas",
];

/// One-letter tab labels of the 8 HSL sectors, in index order (the
/// web `HSLControls` colour-range tab letters).
pub const HSL_SECTOR_SHORT_LABELS: [&str; HSL_SECTOR_COUNT] =
    ["R", "O", "Y", "G", "C", "B", "P", "M"];

/// Lattice side of the LUT generated by [`hsl_sectors_to_lut3d`]:
/// 17 steps of 1/16 per axis — fine enough that the trilinear
/// interpolation error near sector boundaries stays small, coarse
/// enough to regenerate on a panel edit (17^3 = 4913 entries).
pub const HSL_SECTOR_LUT_SIZE: usize = 17;

/// Honest panel note under the per-sector editor: preview apply
/// exists in this module, but the export `.cube` file write and
/// segment splice are integrator follow-ups outside this file
/// (see [`hsl_sectors_export_filter_chain`]).
pub const HSL_SECTORS_EXPORT_NOTE_LABEL: &str =
    "Export applies per-color HSL via a generated LUT file — not wired yet";

/// egui temp-data id holding the HSL sectors editor's active
/// sector tab (`usize` index, default `0`), written back every
/// frame it is handled (the `render_curves_editor` pattern).
const HSL_SECTORS_EDITOR_TEMP_ID: &str = "openeditor.color.hsl_sectors.active";

/// Per-hue-sector HSL adjustments (T2714): one hue shift (degrees,
/// `-180.0..=180.0`), saturation offset and luminance offset
/// (fractions, `-1.0..=1.0`) per sector — exactly the web
/// `HSLValues` stored scales (`crate::model::HslValues`: hue in
/// degrees, saturation/luminance fractions added to HSL s/l) and
/// ranges (web sliders show saturation/luminance as `-100..=100`
/// percent of these fractions). [`Self::default`] (all zeroes) is
/// identity. Held separately from [`ColorGradeState`]'s scalar
/// [`HslAdjustment`] so existing panel/preview/export behaviour is
/// unchanged; round-trip the carrier via
/// [`hsl_sectors_from_color_grading`] / [`with_hsl_sectors`].
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct HslSectors {
    /// Hue rotation in degrees per sector, `-180.0..=180.0`.
    pub hue: [f64; HSL_SECTOR_COUNT],
    /// Saturation offset (fraction) per sector, `-1.0..=1.0`;
    /// added to the pixel's HSL saturation, clamped to `0.0..=1.0`
    /// at apply time.
    pub saturation: [f64; HSL_SECTOR_COUNT],
    /// Luminance offset (fraction) per sector, `-1.0..=1.0`; added
    /// to the pixel's HSL lightness, clamped to `0.0..=1.0` at
    /// apply time.
    pub luminance: [f64; HSL_SECTOR_COUNT],
}

impl HslSectors {
    /// Create the identity sectors (same as [`Self::default`]).
    pub fn new() -> Self {
        Self::default()
    }

    /// Clamp every sector into its valid range in place: hue to
    /// `-180.0..=180.0` degrees, saturation/luminance to
    /// `-1.0..=1.0` (the scalar [`HslAdjustment`] ranges);
    /// non-finite values fall back to neutral (`0.0`).
    pub fn sanitize(&mut self) {
        for value in &mut self.hue {
            *value = sanitize_grade_f64(*value, HSL_HUE_MIN_DEG, HSL_HUE_MAX_DEG, 0.0);
        }
        for value in &mut self.saturation {
            *value =
                sanitize_grade_f64(*value, HSL_SATURATION_MIN, HSL_SATURATION_MAX, 0.0);
        }
        for value in &mut self.luminance {
            *value =
                sanitize_grade_f64(*value, HSL_LIGHTNESS_MIN, HSL_LIGHTNESS_MAX, 0.0);
        }
    }

    /// Whether these sectors are the identity adjustment after
    /// sanitization (every sector neutral); non-finite fields
    /// sanitize to neutral first.
    pub fn is_identity(&self) -> bool {
        let mut clean = *self;
        clean.sanitize();
        clean == Self::default()
    }

    /// Restore the identity sectors (see [`Self::default`]).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Zero sector `index` (the web per-colour Reset); returns
    /// `false` — leaving `self` untouched — when `index` is out of
    /// range (`>=` [`HSL_SECTOR_COUNT`]).
    pub fn reset_sector(&mut self, index: usize) -> bool {
        if index >= HSL_SECTOR_COUNT {
            return false;
        }
        self.hue[index] = 0.0;
        self.saturation[index] = 0.0;
        self.luminance[index] = 0.0;
        true
    }

    /// Whether sector `index` carries any adjustment after
    /// sanitization (the web tab's "adjusted" marker / per-colour
    /// Reset visibility); `false` for an out-of-range `index`.
    /// Pure: never mutates.
    pub fn sector_has_adjustment(&self, index: usize) -> bool {
        if index >= HSL_SECTOR_COUNT {
            return false;
        }
        let mut clean = *self;
        clean.sanitize();
        clean.hue[index] != 0.0
            || clean.saturation[index] != 0.0
            || clean.luminance[index] != 0.0
    }

    /// The legacy scalar adjustment collapsing these sectors by
    /// per-array mean — the same collapse
    /// `crate::color`'s T2550 carrier conversion applies to
    /// `HslValues` (`hsl_adjustment_from_web`). Only an
    /// approximation for the scalar preview/export chain: a sector
    /// saturation/luminance offset is additive in HSL space, the
    /// scalar chain's is an `eq` multiplier/offset, so even uniform
    /// sectors do not map exactly (see [`hsl_filter_chain`]). Use
    /// the LUT/direct sector apply for sector semantics.
    pub fn scalar_mean(&self) -> HslAdjustment {
        let mut clean = *self;
        clean.sanitize();
        let mut adjustment = HslAdjustment {
            hue_shift_deg: mean_finite(&clean.hue),
            saturation: mean_finite(&clean.saturation),
            lightness: mean_finite(&clean.luminance),
        };
        adjustment.sanitize();
        adjustment
    }
}

/// Sector index (`0..8`) for a hue in turns, web-style:
/// `floor(hue * 8) % 8` after wrapping the hue into `[0, 1)`
/// (`rem_euclid`), so negative and `>= 1.0` hues wrap the way the
/// shader's `int(hsl.x * 8.0) % 8` on a `0.0..1.0` hue does.
/// Non-finite hues yield sector `0` (the achromatic/reds sector,
/// matching the web hue-`0` achromatic case). Pure.
pub fn hsl_sector_index_for_hue(hue_turns: f32) -> usize {
    if !hue_turns.is_finite() {
        return 0;
    }
    let wrapped = hue_turns.rem_euclid(1.0);
    ((wrapped * HSL_SECTOR_COUNT as f32) as usize) % HSL_SECTOR_COUNT
}

/// Original-hue degree range `[low, high)` of sector `index`
/// (`45 * index .. 45 * (index + 1)`); `None` for an out-of-range
/// `index`. Pure.
pub fn hsl_sector_hue_range_deg(index: usize) -> Option<(f64, f64)> {
    if index >= HSL_SECTOR_COUNT {
        return None;
    }
    let low = 45.0 * index as f64;
    Some((low, low + 45.0))
}

/// One pixel of [`apply_hsl_sectors_to_rgb01`] on an already
/// sanitized [`HslSectors`] (the shared core of the public apply
/// and the LUT generator, so the two cannot drift).
fn apply_hsl_sectors_to_rgb01_sanitized(
    red: f32,
    green: f32,
    blue: f32,
    sectors: &HslSectors,
) -> [f32; 3] {
    let (hue, saturation, lightness) = color_grade_rgb_to_hsl(red, green, blue);
    let index = hsl_sector_index_for_hue(hue);
    let hue = (hue + (sectors.hue[index] as f32) / 360.0).rem_euclid(1.0);
    let saturation = (saturation + sectors.saturation[index] as f32).clamp(0.0, 1.0);
    let lightness = (lightness + sectors.luminance[index] as f32).clamp(0.0, 1.0);
    let rgb = color_grade_hsl_to_rgb(hue, saturation, lightness);
    [
        color_grade_clamp01(rgb[0]),
        color_grade_clamp01(rgb[1]),
        color_grade_clamp01(rgb[2]),
    ]
}

/// Apply per-hue-sector HSL adjustments to one normalized RGB
/// pixel (channels in `0.0..=1.0`), mirroring the web engine's
/// HSL shader / `applyHslToData` exactly: the sector is chosen by
/// the pixel's ORIGINAL hue (`floor(h * 8) % 8`, achromatic = hue
/// `0` = reds), its hue shift adds `/360` turns (wrapped), and its
/// saturation/luminance offsets add clamped to `0.0..=1.0`.
/// `sectors` is sanitized on a copy, never mutated. Pure.
pub fn apply_hsl_sectors_to_rgb01(
    red: f32,
    green: f32,
    blue: f32,
    sectors: &HslSectors,
) -> [f32; 3] {
    let mut clean = *sectors;
    clean.sanitize();
    apply_hsl_sectors_to_rgb01_sanitized(red, green, blue, &clean)
}

/// Applies per-hue-sector HSL adjustments to one packed RGBA frame
/// in place (stride 4, byte order R, G, B, A; alpha untouched):
/// the exact per-pixel web sector math of
/// [`apply_hsl_sectors_to_rgb01`], with no LUT quantization or
/// trilinear boundary blending. Contract mirrors
/// [`apply_color_grade_rgba`]: returns `false` — without mutating
/// any byte — when `width` or `height` is `0`, when
/// `width * height * 4` overflows (checked arithmetic), or when
/// `rgba.len()` is not exactly `width * height * 4` (validation
/// runs first, so even identity sectors return `false` there);
/// returns `true` on success, including the exact-identity case
/// where the buffer is left untouched. `sectors` is sanitized on
/// a copy, never mutated.
///
/// Pipeline position (integrator wiring, STOP-report scope): this
/// is the HSL stage of the native grade order — after white
/// balance and the wheels stage, before the curves stage, i.e.
/// instead of (not in addition to) the scalar HSL stage inside
/// [`apply_color_grade_rgba`]. Applying both the scalar stage
/// (e.g. with [`HslSectors::scalar_mean`]) and this function double-
/// applies the grade and matches neither web nor export.
pub fn apply_hsl_sectors_rgba(
    rgba: &mut [u8],
    width: u32,
    height: u32,
    sectors: &HslSectors,
) -> bool {
    if width == 0 || height == 0 {
        return false;
    }
    let Some(byte_len) = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
    else {
        return false;
    };
    if rgba.len() != byte_len {
        return false;
    }
    let mut clean = *sectors;
    clean.sanitize();
    if clean.is_identity() {
        return true;
    }
    for pixel in rgba.chunks_exact_mut(4) {
        let rgb = apply_hsl_sectors_to_rgb01_sanitized(
            f32::from(pixel[0]) / 255.0,
            f32::from(pixel[1]) / 255.0,
            f32::from(pixel[2]) / 255.0,
            &clean,
        );
        pixel[0] = color_grade_to_byte(rgb[0]);
        pixel[1] = color_grade_to_byte(rgb[1]);
        pixel[2] = color_grade_to_byte(rgb[2]);
        // pixel[3] (alpha) is deliberately untouched.
    }
    true
}

/// Generate the [`Lut3d`] lattice applying `sectors` to every
/// lattice point, at [`HSL_SECTOR_LUT_SIZE`] (17): each lattice
/// coordinate `i` maps the normalized input `i / (size - 1)`
/// through [`apply_hsl_sectors_to_rgb01`] and stores the byte
/// result, red fastest (the [`Lut3d`] `.cube` order). Identity
/// sectors short-circuit to [`Lut3d::identity`] exactly. Pure;
/// `sectors` is sanitized on a copy, never mutated.
///
/// Use the result as the preview LUT ([`Lut3d::apply`]) for
/// preview/export parity, and [`Lut3d::to_cube_text`] on the same
/// lattice for the export file. Regenerating per panel edit is
/// 17^3 sector evaluations (cheap); callers should still not
/// regenerate per frame — cache the lattice with the state (the
/// `app.rs` fingerprint snapshot is the integrator's cue).
pub fn hsl_sectors_to_lut3d(sectors: &HslSectors) -> Result<Lut3d, String> {
    hsl_sectors_to_lut3d_with_size(sectors, HSL_SECTOR_LUT_SIZE)
}

/// [`hsl_sectors_to_lut3d`] at an explicit lattice `size` (for
/// tests and coarse/fast previews). `size` outside
/// `2..=64` ([`LUT3D_MIN_SIZE`]..=[`LUT3D_MAX_SIZE`]) is an `Err`
/// with [`Lut3d::new`]'s wording, checked before the identity
/// shortcut (which would panic in [`Lut3d::identity`]). Otherwise
/// the lattice is built through [`Lut3d::new`]. Pure.
pub fn hsl_sectors_to_lut3d_with_size(
    sectors: &HslSectors,
    size: usize,
) -> Result<Lut3d, String> {
    if !(LUT3D_MIN_SIZE..=LUT3D_MAX_SIZE).contains(&size) {
        return Err(format!(
            "LUT3D size {size} outside supported range \
             {LUT3D_MIN_SIZE}..={LUT3D_MAX_SIZE}"
        ));
    }
    let mut clean = *sectors;
    clean.sanitize();
    if clean.is_identity() {
        return Ok(Lut3d::identity(size));
    }
    let denom = (size - 1) as f32;
    let mut data = Vec::with_capacity(size * size * size * 3);
    for b in 0..size {
        for g in 0..size {
            for r in 0..size {
                let rgb = apply_hsl_sectors_to_rgb01_sanitized(
                    r as f32 / denom,
                    g as f32 / denom,
                    b as f32 / denom,
                    &clean,
                );
                data.push(color_grade_to_byte(rgb[0]));
                data.push(color_grade_to_byte(rgb[1]));
                data.push(color_grade_to_byte(rgb[2]));
            }
        }
    }
    Lut3d::new(size, data)
}

impl Lut3d {
    /// Serialize this lattice as `.cube` text: a `LUT_3D_SIZE n`
    /// header followed by one `r g b` triple per lattice entry
    /// (red fastest, the lattice order), each component the stored
    /// byte over `255` formatted to 6 decimal places.
    ///
    /// For a well-formed lattice (built via [`Lut3d::new`] /
    /// [`Lut3d::identity`] / [`Lut3d::from_cube_text`]) the round
    /// trip is exact: `Lut3d::from_cube_text(&lut.to_cube_text())`
    /// returns an equal lattice (the 6-decimal text error is
    /// `< 0.0002` byte after the parser's `round(v * 255)`). A
    /// hand-built malformed lattice emits only its complete triples
    /// (`data.chunks_exact(3)`) under its verbatim `size`, so it
    /// may not parse back — well-formed input is the contract.
    /// Pure.
    pub fn to_cube_text(&self) -> String {
        let mut text = format!("LUT_3D_SIZE {}\n", self.size);
        for triple in self.data.chunks_exact(3) {
            text.push_str(&format!(
                "{:.6} {:.6} {:.6}\n",
                f32::from(triple[0]) / 255.0,
                f32::from(triple[1]) / 255.0,
                f32::from(triple[2]) / 255.0,
            ));
        }
        text
    }
}

/// The `.cube` text of the LUT generated from `sectors` (see
/// [`hsl_sectors_to_lut3d`]): the exact bytes an integrator writes
/// to the `.cube` file the export `lut3d` segment names. Pure.
pub fn hsl_sectors_to_cube_text(sectors: &HslSectors) -> Result<String, String> {
    Ok(hsl_sectors_to_lut3d(sectors)?.to_cube_text())
}

/// Build the export `lut3d` segment applying `sectors` from the
/// `.cube` file at `cube_path` (full strength, via
/// [`lut3d_filter_chain`]): `Ok(Some("lut3d=<escaped>"))` for
/// non-identity sectors, `Ok(None)` for identity sectors (checked
/// first — no segment is needed whatever path is passed, unlike
/// [`lut3d_filter_chain`]'s blank-path-first rule). Path rejects
/// (blank, `'`, control characters, `://`) propagate from that
/// helper; `sectors` is sanitized on a copy, never mutated.
///
/// STOP-report (this helper deliberately does only the segment
/// string): writing [`hsl_sectors_to_cube_text`] output to
/// `cube_path` per export, and splicing the segment into the
/// export `-vf` chain at the HSL stage position (after wheels,
/// before curves) while suppressing the scalar
/// [`hsl_filter_chain`] segment for the same clip, are
/// `export.rs` integrator hunks outside this file's confinement.
/// Appending the segment after [`color_grade_filter_chain`]
/// wholesale would instead order it after curves and double-apply
/// HSL when the scalar mean segment is also present.
pub fn hsl_sectors_export_filter_chain(
    sectors: &HslSectors,
    cube_path: &str,
) -> Result<Option<String>, String> {
    if sectors.is_identity() {
        return Ok(None);
    }
    lut3d_filter_chain(cube_path, 1.0)
}

/// The [`HslSectors`] for a persisted grading: each carrier array
/// (`crate::model::HslValues`) read per sector index — missing
/// arrays/entries and entries past [`HSL_SECTOR_COUNT`] ignored
/// (the carrier keeps any longer stored arrays verbatim until an
/// integrator overwrites them via [`with_hsl_sectors`]), absent
/// `hsl` = identity, non-finite entries neutral `0`, finite
/// entries clamped to the sector ranges. Unlike the T2550 scalar
/// conversion this preserves per-sector variation. Pure.
pub fn hsl_sectors_from_color_grading(grading: &ClipColorGrading) -> HslSectors {
    let Some(hsl) = grading.hsl.as_ref() else {
        return HslSectors::default();
    };
    let sector_value = |values: &[f64], index: usize, min: f64, max: f64| -> f64 {
        values
            .get(index)
            .copied()
            .map(|value| sanitize_grade_f64(value, min, max, 0.0))
            .unwrap_or(0.0)
    };
    let mut sectors = HslSectors::default();
    for index in 0..HSL_SECTOR_COUNT {
        sectors.hue[index] =
            sector_value(&hsl.hue, index, HSL_HUE_MIN_DEG, HSL_HUE_MAX_DEG);
        sectors.saturation[index] = sector_value(
            &hsl.saturation,
            index,
            HSL_SATURATION_MIN,
            HSL_SATURATION_MAX,
        );
        sectors.luminance[index] = sector_value(
            &hsl.luminance,
            index,
            HSL_LIGHTNESS_MIN,
            HSL_LIGHTNESS_MAX,
        );
    }
    sectors.sanitize();
    sectors
}

/// Merge per-sector adjustments into a persisted grading: clones
/// `grading` and overwrites only its `hsl` arrays with the
/// sanitized sectors at the default length
/// ([`HSL_SECTOR_COUNT`]), preserving the existing `HslValues`
/// `extra` (or an empty extra de novo) and every other field —
/// wheels, curves, LUTs, white balance, tone, vignette, hue
/// curves, pipeline version, and all top-level `extra` keys —
/// verbatim. Identity sectors write explicit zero arrays (the
/// web-neutral shape), mirroring `web_hsl_from_native`.
///
/// Interaction with the scalar panel write-back: `with_color_grade_state`
/// broadcasts the scalar [`HslAdjustment`] over all 8
/// sectors, so an integrator persisting both must apply exactly
/// one of the two merges last for `hsl` (sectors last to preserve
/// per-sector variation). Pure.
pub fn with_hsl_sectors(
    grading: &ClipColorGrading,
    sectors: &HslSectors,
) -> ClipColorGrading {
    let mut clean = *sectors;
    clean.sanitize();
    let mut out = grading.clone();
    let extra = grading
        .hsl
        .as_ref()
        .map(|hsl| hsl.extra.clone())
        .unwrap_or_default();
    out.hsl = Some(HslValues {
        hue: clean.hue.to_vec(),
        saturation: clean.saturation.to_vec(),
        luminance: clean.luminance.to_vec(),
        extra,
    });
    out
}

// --- clip colour-grade carrier conversions (T2550) -------------------------
//
// `crate::model::ClipColorGrading` is the persisted web wire shape;
// the panel state here is `ColorPanelState` (kelvin/tint) +
// `ColorGradeState` (wheels/HSL/curves). None of the mappings below
// is an exact equivalence — each fn documents its chosen
// approximation and what it loses. Merges (`with_*`) clone the
// carrier and overwrite only the fields the panel owns, preserving
// everything else (LUT tables, tone, vignette, hue curves, pipeline
// version, and every `extra`) verbatim. Conversions are pure and
// sanitizing: non-finite inputs fall back to neutral and finite
// inputs clamp to the panel ranges, mirroring the existing
// `sanitize_*` rules in this module.

/// Web white-balance offset range half-width: web
/// `temperature`/`tint` are stored in `-100..=100` with neutral `0`
/// (`white-balance-eyedropper.ts:35-36` `WB_RANGE`,
/// `capabilities/manifest.ts:398-399`).
pub const WEB_WB_OFFSET_RANGE: f64 = 100.0;

/// Half-span of the linear temperature-offset ↔ kelvin map (see
/// [`web_temperature_offset_to_kelvin`]): offset `+100` (full warm)
/// maps to `6500 - 4500 = 2000` K and `-100` (full cool) to
/// `6500 + 4500 = 11000` K. A documented choice, not a measured
/// equivalence (see that function).
pub const WEB_WB_KELVIN_SPAN: f64 = 4500.0;

/// Sanitize one web white-balance offset: finite values clamp to
/// `-100..=100`; non-finite values become neutral `0` (the web
/// offset fn's own rule, `white-balance-eyedropper.ts:48-49`).
fn sanitize_web_wb_offset(offset: f64) -> f64 {
    if offset.is_finite() {
        offset.clamp(-WEB_WB_OFFSET_RANGE, WEB_WB_OFFSET_RANGE)
    } else {
        0.0
    }
}

/// Convert a web temperature offset (`-100..=100`, neutral `0`) to
/// native panel kelvin. Documented approximation — no exact
/// equivalence exists: the web model ADDS a fixed per-channel offset
/// (`r += 0.2T`, `g += kT`, `b -= 0.2T` with `T = offset/100` and the
/// green coefficient `k` switching `0.1` warm / `0.05` cool;
/// `white-balance-eyedropper.ts:10-16`, `video-effects-engine.ts:317-325`),
/// while the native model MULTIPLIES by green-normalised blackbody
/// gains (see [`kelvin_to_rgb_gains`]), so the effect differs by
/// pixel level (additive shifts shadows relatively more) and the
/// web green kink at `T = 0` has no native counterpart.
///
/// Chosen map (linear, direction-preserving, exact at neutral): a
/// positive web offset warms the picture (more red, less blue), and
/// native LOW kelvin also warms (red gain up, blue gain down), so
/// `kelvin = 6500 - (offset/100) * 4500` ([`WEB_WB_KELVIN_SPAN`]),
/// i.e. full warm `+100` -> `2000` K, full cool `-100` -> `11000` K,
/// sanitized to the native `1000..=40000` range. Non-finite offsets
/// are neutral (`6500` K); finite offsets clamp to `-100..=100`
/// first. Monotonically decreasing in the offset; the exact inverse
/// (within the clamped range) is [`kelvin_to_web_temperature_offset`].
pub fn web_temperature_offset_to_kelvin(offset: f64) -> f64 {
    let t = sanitize_web_wb_offset(offset) / WEB_WB_OFFSET_RANGE;
    sanitize_white_balance_kelvin(
        WHITE_BALANCE_DEFAULT_KELVIN - t * WEB_WB_KELVIN_SPAN,
    )
}

/// Convert native panel kelvin back to a web temperature offset:
/// the inverse linear map of [`web_temperature_offset_to_kelvin`],
/// `offset = (6500 - kelvin_sanitized) / 4500 * 100`, clamped to
/// `-100..=100`. Exact inverse inside the web range (offsets
/// `-100..=100` ↔ kelvin `2000..=11000`); LOSSY outside it — panel
/// kelvin below `2000` or above `11000` clamps to the corresponding
/// full offset, so a panel round-trip through the carrier cannot
/// represent those extremes. Non-finite kelvin sanitizes to
/// `6500` K first, hence offset `0`.
pub fn kelvin_to_web_temperature_offset(kelvin: f64) -> f64 {
    let kelvin = sanitize_white_balance_kelvin(kelvin);
    sanitize_web_wb_offset(
        (WHITE_BALANCE_DEFAULT_KELVIN - kelvin) / WEB_WB_KELVIN_SPAN * WEB_WB_OFFSET_RANGE,
    )
}

/// Convert a web tint offset (`-100..=100`, neutral `0`) to native
/// panel tint (`-1.0..=1.0`). Direction check: web positive tint is
/// magenta (adds red/blue, subtracts green:
/// `white-balance-eyedropper.ts:10-12`, `video-effects-engine.ts:347-349`)
/// and native positive tint is also magenta (green gain cut, see
/// [`kelvin_to_rgb_gains`]), so the normalized scales map 1:1 —
/// `offset / 100`, sanitized. Like temperature this is approximate
/// (additive vs multiplicative), exact only at neutral and in sign.
pub fn web_tint_offset_to_native_tint(offset: f64) -> f64 {
    sanitize_white_balance_tint_f64(
        sanitize_web_wb_offset(offset) / WEB_WB_OFFSET_RANGE,
    )
}

/// Convert native panel tint (`-1.0..=1.0`) back to a web tint
/// offset: the exact inverse of [`web_tint_offset_to_native_tint`]
/// (`tint * 100` after native sanitization).
pub fn native_tint_to_web_tint_offset(tint: f64) -> f64 {
    sanitize_web_wb_offset(sanitize_white_balance_tint_f64(tint) * WEB_WB_OFFSET_RANGE)
}

/// The panel white balance `(kelvin, tint)` for a persisted grading:
/// [`web_temperature_offset_to_kelvin`] of `temperature` and
/// [`web_tint_offset_to_native_tint`] of `tint`, with absent fields
/// reading as neutral (`0`), matching the web neutrality rule
/// (`color-grading-defaults.ts:201-202`). A neutral/absent grading
/// yields exactly `(6500, 0.0)`. Pure.
pub fn white_balance_from_color_grading(grading: &ClipColorGrading) -> (f64, f64) {
    (
        web_temperature_offset_to_kelvin(grading.temperature.unwrap_or(0.0)),
        web_tint_offset_to_native_tint(grading.tint.unwrap_or(0.0)),
    )
}

/// Merge panel white balance into a persisted grading: clones
/// `grading` and overwrites only `temperature`/`tint` with the
/// inverse-mapped offsets ([`kelvin_to_web_temperature_offset`] /
/// [`native_tint_to_web_tint_offset`], after panel sanitization).
/// Every other field — wheels, curves, LUTs, HSL, tone, vignette,
/// hue curves, pipeline version, and all `extra` keys — is preserved
/// verbatim. Writing the neutral panel (`6500` K / tint `0`) stores
/// explicit `0.0` offsets (web-neutral) rather than clearing the
/// fields. Pure.
pub fn with_white_balance(
    grading: &ClipColorGrading,
    kelvin: f64,
    tint: f64,
) -> ClipColorGrading {
    let mut out = grading.clone();
    out.temperature = Some(kelvin_to_web_temperature_offset(kelvin));
    out.tint = Some(native_tint_to_web_tint_offset(tint));
    out
}

/// A [`ColorPanelState`] seeded from a persisted grading (see
/// [`white_balance_from_color_grading`]); the scope cache stays
/// empty. The integrator's seed for the white-balance panel when a
/// clip with a stored grade is selected (T2550 app wiring).
pub fn color_panel_state_from_color_grading(
    grading: &ClipColorGrading,
) -> ColorPanelState {
    let (kelvin, tint) = white_balance_from_color_grading(grading);
    ColorPanelState {
        kelvin,
        tint: tint as f32,
        ..ColorPanelState::default()
    }
}

/// Arithmetic mean of three values (finite by construction at the
/// call sites, which sanitize first).
fn mean_of_3(values: [f64; 3]) -> f64 {
    values.iter().sum::<f64>() / 3.0
}

/// Mean of the finite entries of `values` (`0.0` when there are
/// none). Used to collapse web per-sector arrays to a native scalar.
fn mean_finite(values: &[f64]) -> f64 {
    let mut sum = 0.0;
    let mut count = 0usize;
    for &value in values {
        if value.is_finite() {
            sum += value;
            count += 1;
        }
    }
    if count == 0 {
        0.0
    } else {
        sum / count as f64
    }
}

/// Web wheels -> native wheels (see
/// [`color_grade_state_from_color_grading`] for the mapping and its
/// losses). The web shader computes
/// `rgb += shadows[c]*sw + lift*sw (+ midtones/highlights terms)`,
/// then `pow(rgb, 1/midtonesGamma)`, then multiplies highlights
/// (`color-grading-engine.ts:184-189`), so the shadow terms compose
/// exactly under one sum.
fn color_wheels_from_web(wheels: &ColorWheelValues) -> ColorWheels {
    // Mirror the web engine's guard: a non-positive/non-finite
    // gamma reads as neutral `1`, not as the native clamp floor
    // (`color-grading-engine.ts:770`).
    let gamma = if wheels.midtones_gamma.is_finite() && wheels.midtones_gamma > 0.0 {
        wheels.midtones_gamma
    } else {
        1.0
    };
    let lift = wheels.shadows_lift;
    let mut native = ColorWheels {
        // Exact composition: `shadows[c]` and scalar `shadowsLift`
        // are both added with the same shadow weight in the shader.
        lift: [
            (wheels.shadows.r + lift) as f32,
            (wheels.shadows.g + lift) as f32,
            (wheels.shadows.b + lift) as f32,
        ],
        gamma: [gamma as f32; 3],
        // Additive-then-multiplier composed into one multiplier,
        // exact at full white: web white moves by
        // `(1 + highlights[c]) * highlightsGain - 1`, which is the
        // native filter's `gain - 1` offset (see `wheels_filter_chain`).
        gain: [
            ((1.0 + wheels.highlights.r) * wheels.highlights_gain) as f32,
            ((1.0 + wheels.highlights.g) * wheels.highlights_gain) as f32,
            ((1.0 + wheels.highlights.b) * wheels.highlights_gain) as f32,
        ],
    };
    native.sanitize();
    native
}

/// Native wheels -> web wheels, merged into any existing web wheels
/// (see [`with_color_grade_state`]). Decomposition: scalar lift is
/// the channel mean and `shadows[c]` keeps the residual (so the
/// web->native sum recomposes the native lift exactly); scalar
/// gamma/gain are channel means and `highlights[c]` keeps the
/// per-channel gain residual via `gain[c]/mean - 1` (exact when the
/// mean is positive). The web `midtones[c]` additive offsets have
/// no native counterpart and are PRESERVED from `existing` (or `0`
/// for a new wheel set) instead of being clobbered.
fn web_wheels_from_native(
    existing: Option<&ColorWheelValues>,
    wheels: &ColorWheels,
) -> ColorWheelValues {
    let mut clean = *wheels;
    clean.sanitize();
    let lift = [
        f64::from(clean.lift[0]),
        f64::from(clean.lift[1]),
        f64::from(clean.lift[2]),
    ];
    let gamma = [
        f64::from(clean.gamma[0]),
        f64::from(clean.gamma[1]),
        f64::from(clean.gamma[2]),
    ];
    let gain = [
        f64::from(clean.gain[0]),
        f64::from(clean.gain[1]),
        f64::from(clean.gain[2]),
    ];
    let shadows_lift = mean_of_3(lift);
    let highlights_gain = mean_of_3(gain);
    let mut shadows = existing.map(|w| w.shadows.clone()).unwrap_or_default();
    shadows.r = lift[0] - shadows_lift;
    shadows.g = lift[1] - shadows_lift;
    shadows.b = lift[2] - shadows_lift;
    let mut highlights = existing.map(|w| w.highlights.clone()).unwrap_or_default();
    // A zero mean gain (black highlights on every channel) has no
    // residual decomposition; `highlightsGain = 0` with zero offsets
    // is the documented lossy fallback.
    if highlights_gain > 0.0 {
        highlights.r = gain[0] / highlights_gain - 1.0;
        highlights.g = gain[1] / highlights_gain - 1.0;
        highlights.b = gain[2] / highlights_gain - 1.0;
    } else {
        highlights.r = 0.0;
        highlights.g = 0.0;
        highlights.b = 0.0;
    }
    ColorWheelValues {
        shadows,
        midtones: existing.map(|w| w.midtones.clone()).unwrap_or_default(),
        highlights,
        shadows_lift,
        midtones_gamma: mean_of_3(gamma),
        highlights_gain,
        extra: existing.map(|w| w.extra.clone()).unwrap_or_default(),
    }
}

/// Web HSL -> native HSL: each 8-sector array collapses to its mean
/// (finite entries only; empty -> `0`). Stored scales match native
/// units directly (hue degrees; saturation/luminance fractions —
/// see `crate::model::HslValues`), then native sanitize clamps. LOSS:
/// per-sector variation is discarded (the carrier keeps it; only
/// the panel state is scalar).
fn hsl_adjustment_from_web(hsl: &HslValues) -> HslAdjustment {
    let mut adjustment = HslAdjustment {
        hue_shift_deg: mean_finite(&hsl.hue),
        saturation: mean_finite(&hsl.saturation),
        lightness: mean_finite(&hsl.luminance),
    };
    adjustment.sanitize();
    adjustment
}

/// Native HSL -> web HSL: broadcast the scalar to all 8 sectors
/// (the panel adjustment is global; a panel edit therefore
/// normalizes any per-sector web variation to a uniform array of
/// the default length `8`). The existing sub-object's `extra` is
/// preserved.
fn web_hsl_from_native(
    existing: Option<&HslValues>,
    adjustment: &HslAdjustment,
) -> HslValues {
    let mut clean = *adjustment;
    clean.sanitize();
    HslValues {
        hue: vec![clean.hue_shift_deg; 8],
        saturation: vec![clean.saturation; 8],
        luminance: vec![clean.lightness; 8],
        extra: existing.map(|h| h.extra.clone()).unwrap_or_default(),
    }
}

/// Web curves -> native points: the master `rgb` curve verbatim
/// (no endpoint forcing here — the native filter sanitizes at apply
/// time, see `sanitize_curve_points`, which since T2645 preserves
/// a supplied endpoint `y`, so web-authored endpoint-`y` edits are
/// now honored at apply time rather than snapped to `0` / `1`).
/// LOSS in panel state only:
/// the per-channel `red`/`green`/`blue` curves have no native
/// counterpart; the carrier retains them.
fn curves_points_from_web(curves: &CurvesValues) -> Vec<(f64, f64)> {
    curves.rgb.iter().map(|point| (point.x, point.y)).collect()
}

/// Native points -> web curves, merged: the single native list is
/// written to the `rgb` (master) channel ONLY; `red`/`green`/`blue`
/// and `extra` are preserved from `existing` (identity defaults
/// when de novo). Note the native filter emits this list on the
/// `r=` channel (see `curves_filter_chain`), so a native-authored
/// curve is red-only at apply time — the carrier writing it to the
/// web master channel is a deliberate, documented asymmetry.
fn web_curves_from_native(
    existing: Option<&CurvesValues>,
    points: &[(f64, f64)],
) -> CurvesValues {
    let mut curves = existing.map(|c| c.clone()).unwrap_or_default();
    curves.rgb = points
        .iter()
        .map(|&(x, y)| CurvePoint { x, y, extra: BTreeMap::new() })
        .collect();
    curves
}

/// The panel grade state for a persisted grading: wheels, HSL and
/// curves_points converted per the helpers above; absent web
/// sub-objects read as the native identity defaults. The web
/// white balance is NOT part of `ColorGradeState` — seed it via
/// [`color_panel_state_from_color_grading`]. Carrier-only: nothing
/// here changes preview apply (still white-balance only, T2542).
pub fn color_grade_state_from_color_grading(
    grading: &ClipColorGrading,
) -> ColorGradeState {
    ColorGradeState {
        wheels: grading
            .color_wheels
            .as_ref()
            .map(color_wheels_from_web)
            .unwrap_or_default(),
        hsl: grading
            .hsl
            .as_ref()
            .map(hsl_adjustment_from_web)
            .unwrap_or_default(),
        curves_points: grading
            .curves
            .as_ref()
            .map(curves_points_from_web)
            .unwrap_or_else(|| CURVE_IDENTITY_POINTS.to_vec()),
    }
}

/// Merge the panel grade state into a persisted grading: clones
/// `grading` and overwrites only `color_wheels`, `hsl` and `curves`
/// (per the `web_*_from_native` helpers; web-inexpressible parts —
/// wheel `midtones[c]` offsets, per-channel curves, nested `extra`s
/// — are preserved). White balance, LUTs, tone, vignette, hue
/// curves, pipeline version and top-level `extra` are untouched;
/// call [`with_white_balance`] for those. Pure.
pub fn with_color_grade_state(
    grading: &ClipColorGrading,
    grade: &ColorGradeState,
) -> ClipColorGrading {
    let mut out = grading.clone();
    out.color_wheels = Some(web_wheels_from_native(
        grading.color_wheels.as_ref(),
        &grade.wheels,
    ));
    out.hsl = Some(web_hsl_from_native(grading.hsl.as_ref(), &grade.hsl));
    out.curves = Some(web_curves_from_native(
        grading.curves.as_ref(),
        &grade.curves_points,
    ));
    out
}

/// Build the ffmpeg `lut3d` segment for one `.cube` file (T2023), as a
/// standalone segment separate from [`color_grade_filter_chain`]
/// (which is unchanged: wheels -> HSL -> curves only). An integrator
/// appends this segment to the export `-vf` chain with `,` when it
/// returns `Some`, e.g. `lut3d='look.cube'`.
///
/// Path escaping reuses the crate's pub filter-path escaper,
/// `crate::export::escape_subtitles_filter_path`: `\` -> `/`, every
/// `:` -> `\:` (so a Windows drive colon cannot split filter
/// options), wrapped in single quotes. Inside those quotes the
/// remaining filtergraph delimiters (`,`, `;`, `[`, `]`) and spaces
/// need no escaping (the export module documents them as probed
/// PASS), so the full minimal set `\` `:` `,` `;` `[` `]` is covered
/// by the reused escaper's conversion, colon escape and quoting.
/// Its named rejects propagate verbatim: a path containing `'`
/// (no working escape inside the quotes), a control character, or
/// `://` (a remote protocol must never be opened by the filter).
/// A blank path (empty or whitespace-only) is rejected first, with
/// `"LUT cube path must not be empty"`, before the intensity cases
/// below — so a blank path is an `Err` even at intensity `0`.
///
/// `intensity` is sanitized with the existing
/// `sanitize_lut_intensity` (finite values clamp to `0.0..=1.0`;
/// non-finite values fall back to the `1.0` default). Then:
///
/// - sanitized intensity `>= 0.999` (full strength, incl. values
///   clamped from above `1`): `Ok(Some("lut3d=<escaped>"))`, with no
///   extra `lut3d` options appended;
/// - sanitized intensity `0` (incl. values clamped from below):
///   `Ok(None)` — identity, no segment to append;
/// - any other (partial) intensity: `Err("partial LUT intensity
///   requires blend path")`. This is deliberate and honest: ffmpeg
///   `lut3d` has no blend/intensity option (its `interp` option
///   selects preview/identity sampling, not a mix factor), so a
///   partial intensity cannot be mapped onto a single `lut3d`
///   segment. Mapping it would require a dual-path graph (original
///   branch + `lut3d` branch + `blend`), which this single-segment
///   helper does not build; callers needing partial strength use
///   the CPU blend paths ([`apply_lut_with_intensity`] /
///   [`LutPickerState::blended_lut`]) or build that graph themselves.
pub fn lut3d_filter_chain(
    cube_path: &str,
    intensity: f32,
) -> Result<Option<String>, String> {
    if cube_path.trim().is_empty() {
        return Err("LUT cube path must not be empty".to_string());
    }
    let intensity = sanitize_lut_intensity(intensity);
    if intensity == 0.0 {
        return Ok(None);
    }
    if intensity < 0.999 {
        return Err("partial LUT intensity requires blend path".to_string());
    }
    let escaped = crate::export::escape_subtitles_filter_path(Path::new(cube_path))?;
    Ok(Some(format!("lut3d={escaped}")))
}

/// Build the export `lut3d` segment from a [`LutPickerState`] (T2060),
/// composing the picker (T1744) with [`lut3d_filter_chain`] (T2023).
/// An integrator appends the returned segment to the export `-vf`
/// chain with `,` when it returns `Some`, exactly as for
/// [`lut3d_filter_chain`].
///
/// Semantics, in order:
///
/// - inactive ([`LutPickerState::is_active`] is `false`: no LUT
///   loaded, or the sanitized intensity is `0`): `Ok(None)` — no
///   segment to append, whatever `selected_path` is kept. This check
///   comes first, so e.g. a failed load that kept a (possibly blank)
///   attempted path still yields `Ok(None)` here, unlike calling
///   [`lut3d_filter_chain`] directly on that path (whose blank-path
///   `Err` precedes its intensity cases).
/// - active but `selected_path` is `None`:
///   `Err("LUT active without selected path")`. Through the normal
///   loader flow this state cannot arise — `is_active` requires
///   `lut.is_some()`, and a LUT is only stored after a successful
///   load from a selected path ([`LutPickerState::set_selected_path`]
///   / [`LutPickerState::load_selected`]; a failed load clears `lut`
///   while keeping the path). The fields are `pub`, though, so a
///   hand-built state can be active without a path; the guard fails
///   loudly instead of panicking, silently dropping the grade, or
///   inventing a path.
/// - active with a path: delegates to
///   [`lut_export_filter_chain_for_path`] with the path's
///   `to_string_lossy()` spelling and
///   [`LutPickerState::sanitized_intensity`], i.e. to
///   `lut3d_filter_chain(path_str, intensity)` (see there for the
///   escaping and rejects). Full strength only: sanitized intensity
///   `>= 0.999` yields `Ok(Some("lut3d=<escaped>"))`, while any
///   partial intensity propagates that helper's
///   `Err("partial LUT intensity requires blend path")` verbatim — a
///   single `lut3d` segment cannot express a blend (see
///   [`lut3d_filter_chain`]; use the CPU paths
///   [`apply_lut_with_intensity`] / [`LutPickerState::blended_lut`]
///   for partial strength). Sanitized intensity `0` cannot reach
///   this branch, as it is inactive by definition.
pub fn lut_export_filter_chain(
    state: &LutPickerState,
) -> Result<Option<String>, String> {
    if !state.is_active() {
        return Ok(None);
    }
    match state.selected_path.as_deref() {
        Some(path) => lut_export_filter_chain_for_path(path, state.sanitized_intensity()),
        None => Err("LUT active without selected path".to_string()),
    }
}

/// Build the export `lut3d` segment for a [`Path`] (T2060): a thin
/// wrapper converting the path with `to_string_lossy()` (invalid
/// UTF-8 sequences become U+FFFD) and delegating to
/// [`lut3d_filter_chain`] with `intensity` unchanged. Every other
/// case is that helper's, verbatim: blank path `Err` first, then
/// sanitized intensity `0` -> `Ok(None)`, partial intensity ->
/// `Err("partial LUT intensity requires blend path")`, full
/// strength (`>= 0.999` sanitized) -> `Ok(Some("lut3d=<escaped>"))`,
/// and the path escaper's named rejects propagated. Unlike
/// [`lut_export_filter_chain`] there is no picker/inactive or
/// missing-path handling here — the caller supplies the path
/// directly.
pub fn lut_export_filter_chain_for_path(
    path: &Path,
    intensity: f32,
) -> Result<Option<String>, String> {
    let path_str = path.to_string_lossy();
    lut3d_filter_chain(&path_str, intensity)
}

// --- curves point editor (T2622) -----------------------------------------

/// Height (points) allocated by [`render_curves_editor`] (the web
/// `CurvesEditor.tsx` canvas is 200x200; the native panel takes the
/// available width at this fixed height, cf. [`VECTORSCOPE_HEIGHT`]).
pub const CURVES_EDITOR_HEIGHT: f32 = 160.0;
/// Inset (points) between the allocated canvas rect and the plot
/// rect in [`render_curves_editor`], mirroring the web editors'
/// `padding = 8` (`CurvesEditor.tsx`, `HueCurvesEditor.tsx`): the
/// endpoint centres sit this far inside the canvas so their
/// painted/hit circles are not clipped at the canvas edge.
pub const CURVES_EDITOR_PADDING: f32 = 8.0;
/// Minimum horizontal gap (data units) kept between neighbouring
/// curve points: interior drags clamp to `prev_x + GAP..=next_x -
/// GAP` (with `GAP` this constant, see [`curves_editor_drag_clamp`])
/// and click-to-add rejects a candidate this close to any existing
/// point. Mirrors the web `0.01` used by both `CurvesEditor.tsx`
/// (interior drag constraint) and `HueCurvesEditor.tsx`
/// (`MIN_POINT_GAP`), so `x` stays strictly increasing.
pub const CURVES_EDITOR_MIN_POINT_GAP: f64 = 0.01;
/// Screen-space hit radius (points) around a painted curve point
/// in [`render_curves_editor`], mirroring the web editors' larger
/// invisible hit circle (`r = 12` in `CurvesEditor.tsx`).
pub const CURVES_EDITOR_HIT_RADIUS: f32 = 12.0;
/// Painted radius (points) of an interior curve point in
/// [`render_curves_editor`] (active/hovered points paint 2 points
/// larger; web visible points are `r = 4`, selected `r = 6`).
pub const CURVES_EDITOR_POINT_RADIUS: f32 = 4.0;
/// Stroke/fill colour of the curve and its interior points in
/// [`render_curves_editor`]: the timeline-clip blue
/// (`80, 140, 220`) the easing-curve painter uses
/// (`keyframes::EASING_CURVE_COLOR`), a semantic data colour kept
/// in both themes.
pub const CURVES_EDITOR_LINE_COLOR: Color32 = Color32::from_rgb(80, 140, 220);
/// Fill colour of the two endpoint points in
/// [`render_curves_editor`]: the web editors' endpoint grey
/// (`#666` in `CurvesEditor.tsx`).
pub const CURVES_EDITOR_ENDPOINT_COLOR: Color32 = Color32::from_rgb(0x66, 0x66, 0x66);
/// Help line under the [`render_curves_editor`] canvas (web:
/// "Click to add point • Double-click to remove" — the native
/// delete gesture is right-click / Alt-click, see that function).
pub const CURVES_EDITOR_HELP_LABEL: &str =
    "Click to add point · Drag points · Right-click or Alt-click a point to delete";
/// egui temp-data id holding the curves editor's in-progress drag
/// index (`Option<usize>`), written back every frame it is handled
/// (the `speed.rs` new-key draft pattern) so a drag keeps its
/// latched point even when the pointer is clamped away from it.
const CURVES_EDITOR_DRAG_TEMP_ID: &str = "openeditor.color.curves_editor.drag";

/// Canonicalize a curves point list for [`render_curves_editor`]:
/// coordinates sanitize like [`sanitize_curve_points`] (finite
/// clamped to `0.0..=1.0`, non-finite to `0.0`), points sort by `x`
/// then `y`, duplicate `x` values keep only the lowest `y`, and
/// the result always has endpoints at `x = 0` / `x = 1` (missing
/// endpoints inserted at the identity `y` values `0` / `1`, so an
/// empty list becomes [`CURVE_IDENTITY_POINTS`]).
///
/// A supplied endpoint's `y` is *preserved* here (the web
/// `CurvesEditor.tsx` endpoints move vertically) — aligned with
/// [`sanitize_curve_points`] since T2645, which preserves it too
/// for lists of at least two points, so callers that sanitize
/// after editing (e.g. [`ColorGradeState::sanitize`]) no longer
/// discard endpoint-`y` edits. The one remaining difference is
/// list length: this normalize always returns the two endpoints
/// (an empty list becomes [`CURVE_IDENTITY_POINTS`]), whereas
/// `sanitize_curve_points` returns lists of fewer than two points
/// clamped/sorted without inserted endpoints. Pure.
pub fn curves_editor_normalize_points(points: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let mut cleaned: Vec<(f64, f64)> = points
        .iter()
        .map(|&(x, y)| (sanitize_curve_coordinate(x), sanitize_curve_coordinate(y)))
        .collect();
    cleaned.sort_by(|left, right| {
        left.0
            .partial_cmp(&right.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                left.1
                    .partial_cmp(&right.1)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    });
    let mut start_y = 0.0;
    let mut end_y = 1.0;
    let mut interior: Vec<(f64, f64)> = Vec::new();
    let mut last_x: Option<f64> = None;
    for &(x, y) in &cleaned {
        if last_x == Some(x) {
            continue;
        }
        last_x = Some(x);
        if x == 0.0 {
            start_y = y;
        } else if x == 1.0 {
            end_y = y;
        } else {
            interior.push((x, y));
        }
    }
    let mut normalized = Vec::with_capacity(interior.len() + 2);
    normalized.push((0.0, start_y));
    normalized.extend(interior);
    normalized.push((1.0, end_y));
    normalized
}

/// Map a data point `(x, y)` in the unit square to screen points
/// in `rect` (`x` left-to-right, `y` flipped so data `y = 0` is
/// the rect's bottom). Coordinates sanitize first (see
/// [`curves_editor_normalize_points`]). Assumes a valid rect
/// (positive size), as [`render_curves_editor`] guards. Pure.
pub fn curves_editor_data_to_screen(rect: Rect, point: (f64, f64)) -> Pos2 {
    let x = sanitize_curve_coordinate(point.0) as f32;
    let y = sanitize_curve_coordinate(point.1) as f32;
    Pos2::new(rect.left() + x * rect.width(), rect.bottom() - y * rect.height())
}

/// Map screen `pos` back to data coordinates in `rect` (the
/// inverse of [`curves_editor_data_to_screen`], clamped to
/// `0.0..=1.0` on both axes so a pointer dragged outside the plot
/// pins to its edge — the web editors' `clamp01` pointer mapping).
/// A non-positive or non-finite rect dimension yields `0.0` on
/// that axis; a non-finite quotient sanitizes to `0.0`. Pure.
pub fn curves_editor_screen_to_data(rect: Rect, pos: Pos2) -> (f64, f64) {
    let x = if rect.width() > 0.0 && rect.width().is_finite() {
        sanitize_curve_coordinate(f64::from((pos.x - rect.left()) / rect.width()))
    } else {
        0.0
    };
    let y = if rect.height() > 0.0 && rect.height().is_finite() {
        sanitize_curve_coordinate(f64::from((rect.bottom() - pos.y) / rect.height()))
    } else {
        0.0
    };
    (x, y)
}

/// Index of the screen point nearest `pos` within `radius`
/// (points), ties keeping the lowest index; `None` when no point
/// is within `radius`, the list is empty, or `radius` is negative
/// or non-finite. This is the editor's point hit test (the web
/// `r = 12` hit circles, reduced to nearest-within-radius over
/// the painted centres). Pure.
pub fn curves_editor_hit_test(screen_points: &[Pos2], pos: Pos2, radius: f32) -> Option<usize> {
    if !radius.is_finite() || radius < 0.0 {
        return None;
    }
    let mut best: Option<usize> = None;
    let mut best_distance = radius;
    for (index, point) in screen_points.iter().enumerate() {
        let dx = point.x - pos.x;
        let dy = point.y - pos.y;
        let distance = (dx * dx + dy * dy).sqrt();
        if distance <= radius && (best.is_none() || distance < best_distance) {
            best = Some(index);
            best_distance = distance;
        }
    }
    best
}

/// Clamp a drag of point `index` toward `target` (data
/// coordinates): `y` sanitizes/clamps to `0.0..=1.0`; the first
/// point keeps `x = 0` and the last keeps `x = 1` (only `y` moves,
/// as in `CurvesEditor.tsx`); an interior point's `x` clamps to
/// `prev_x + CURVES_EDITOR_MIN_POINT_GAP ..= next_x -
/// CURVES_EDITOR_MIN_POINT_GAP` so the list stays strictly
/// increasing. Returns `None` for an out-of-range `index` or a
/// list of fewer than two points (the editor normalizes first).
/// When the neighbour gap is too tight for the clamp range (or
/// the neighbour coordinates are non-finite), the point keeps its
/// current sanitized `x`. Assumes `points` is normalized/sorted
/// (see [`curves_editor_normalize_points`]). Pure.
pub fn curves_editor_drag_clamp(
    points: &[(f64, f64)],
    index: usize,
    target: (f64, f64),
) -> Option<(f64, f64)> {
    if points.len() < 2 {
        return None;
    }
    let current = *points.get(index)?;
    let y = sanitize_curve_coordinate(target.1);
    if index == 0 {
        return Some((0.0, y));
    }
    if index == points.len() - 1 {
        return Some((1.0, y));
    }
    let x = sanitize_curve_coordinate(target.0);
    let lower = points[index - 1].0 + CURVES_EDITOR_MIN_POINT_GAP;
    let upper = points[index + 1].0 - CURVES_EDITOR_MIN_POINT_GAP;
    let clamped_x = if lower.is_finite() && upper.is_finite() && lower <= upper {
        x.clamp(lower, upper)
    } else {
        sanitize_curve_coordinate(current.0)
    };
    Some((clamped_x, y))
}

/// Move point `index` toward `target` via
/// [`curves_editor_drag_clamp`]; returns `false` (leaving
/// `points` untouched) when there is no clamped position. Pure
/// state edit: no rendering. Assumes `points` is normalized.
pub fn curves_editor_move_point(
    points: &mut Vec<(f64, f64)>,
    index: usize,
    target: (f64, f64),
) -> bool {
    match curves_editor_drag_clamp(points, index, target) {
        Some(point) => {
            points[index] = point;
            true
        }
        None => false,
    }
}

/// Insert `target` (data coordinates, sanitized/clamped) into a
/// normalized/sorted point list at its sorted position and return
/// its index — the editor's click-to-add. Returns `None` (leaving
/// `points` untouched) when the candidate `x` is within
/// [`CURVES_EDITOR_MIN_POINT_GAP`] of any existing point's `x`
/// (this also rejects the endpoints themselves and the web
/// click-exclusion zones next to them). Pure state edit.
pub fn curves_editor_add_point(
    points: &mut Vec<(f64, f64)>,
    target: (f64, f64),
) -> Option<usize> {
    let candidate = (
        sanitize_curve_coordinate(target.0),
        sanitize_curve_coordinate(target.1),
    );
    if points
        .iter()
        .any(|point| (point.0 - candidate.0).abs() < CURVES_EDITOR_MIN_POINT_GAP)
    {
        return None;
    }
    let index = points.partition_point(|point| point.0 < candidate.0);
    points.insert(index, candidate);
    Some(index)
}

/// Remove interior point `index`; returns `false` (leaving
/// `points` untouched) for the endpoints (first/last), an
/// out-of-range index, or a list of fewer than three points. Pure
/// state edit.
pub fn curves_editor_delete_point(points: &mut Vec<(f64, f64)>, index: usize) -> bool {
    if points.get(index).is_none() || index == 0 || index == points.len() - 1 {
        return false;
    }
    points.remove(index);
    true
}

/// The curves point editor (T2622): a canvas plotting `points`
/// (canonicalized in place by [`curves_editor_normalize_points`]
/// on entry) over the available width at [`CURVES_EDITOR_HEIGHT`],
/// with [`CURVES_EDITOR_PADDING`] inset to the plot rect: slab
/// background and quarter grid (the themed [`scope_slab_colors`]),
/// the diagonal reference, straight polyline segments through the
/// control points, and filled point circles (grey endpoints,
/// accented interior points, larger when hovered/dragged),
/// followed by the help line and the point count.
///
/// The polyline is deliberately the graph of
/// `sample_curve_points` — piecewise-linear between knots, exactly
/// what [`build_color_grade_curve_lut`] / `apply_color_grade_rgba`
/// apply — *not* the web editors' Catmull-Rom spline display
/// (`CurvesEditor.tsx`) or hermite display
/// (`HueCurvesEditor.tsx`), and not ffmpeg `curves`' natural cubic
/// spline on export (see [`build_color_grade_curve_lut`]).
///
/// Interactions (single `click_and_drag` canvas, pointer position
/// mapped through [`curves_editor_screen_to_data`]):
///
/// - drag a point (hit within [`CURVES_EDITOR_HIT_RADIUS`],
///   latched in egui temp data for the drag's duration): `y`
///   follows everywhere, `x` follows for interior points, both
///   clamped by [`curves_editor_drag_clamp`]; endpoints keep
///   `x = 0` / `1`;
/// - click empty canvas: [`curves_editor_add_point`] (sorted
///   insert, too-close candidates rejected);
/// - right-click or Alt-click a point:
///   [`curves_editor_delete_point`] (endpoints refuse).
///
/// Endpoint `y` (T2645): this editor preserves endpoint `y`
/// ([`curves_editor_normalize_points`]), and
/// [`sanitize_curve_points`] — run by
/// [`ColorGradeState::sanitize`], [`curves_filter_chain`] and the
/// preview LUT builder — now preserves it too, so endpoint-`y`
/// drags survive the sanitize that follows this editor when it
/// is hosted.
///
/// Hosted in [`render_color_grade_section`] as
/// `render_curves_editor(ui, &mut grade.curves_points)`, followed
/// by that section's `grade.sanitize()` (which now keeps
/// endpoint `y`).
pub fn render_curves_editor(ui: &mut Ui, points: &mut Vec<(f64, f64)>) {
    *points = curves_editor_normalize_points(points);

    let drag_id = egui::Id::new(CURVES_EDITOR_DRAG_TEMP_ID);
    let mut dragged: Option<usize> = ui
        .ctx()
        .data(|data| data.get_temp::<Option<usize>>(drag_id))
        .flatten();
    if dragged.is_some_and(|index| index >= points.len()) {
        dragged = None;
    }

    let available_width = ui.available_width();
    let width = if available_width.is_finite() && available_width > 0.0 {
        available_width
    } else {
        0.0
    };
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(width, CURVES_EDITOR_HEIGHT),
        egui::Sense::click_and_drag(),
    );
    let pad = CURVES_EDITOR_PADDING;
    let plot_left = rect.left() + pad;
    let plot_top = rect.top() + pad;
    let plot = Rect::from_min_max(
        Pos2::new(plot_left, plot_top),
        Pos2::new(
            (rect.right() - pad).max(plot_left),
            (rect.bottom() - pad).max(plot_top),
        ),
    );
    if rect.width() <= 0.0
        || rect.height() <= 0.0
        || plot.width() <= 0.0
        || plot.height() <= 0.0
    {
        ui.ctx().data_mut(|data| {
            data.insert_temp(drag_id, None::<usize>);
        });
        ui.label(CURVES_EDITOR_HELP_LABEL);
        ui.label(format!("Curves: {} points", points.len()));
        return;
    }

    let mut screen_points: Vec<Pos2> = points
        .iter()
        .map(|&point| curves_editor_data_to_screen(plot, point))
        .collect();
    let pointer_pos = ui.input(|input| input.pointer.interact_pos());
    let alt_down = ui.input(|input| input.modifiers.alt);
    let hovered_point = pointer_pos
        .and_then(|pos| curves_editor_hit_test(&screen_points, pos, CURVES_EDITOR_HIT_RADIUS));

    // Delete first: a right-click (or Alt+primary click) on a
    // point removes it (interior only, via the pure helper); the
    // click-to-add below then cannot also fire on that click.
    let mut deleted_index: Option<usize> = None;
    if response.secondary_clicked() || (alt_down && response.clicked()) {
        if let Some(index) = hovered_point {
            deleted_index = Some(index);
        }
    }
    if let Some(index) = deleted_index {
        if curves_editor_delete_point(points, index) {
            match dragged {
                Some(dragged_index) if dragged_index == index => dragged = None,
                Some(dragged_index) if dragged_index > index => {
                    dragged = Some(dragged_index - 1);
                }
                _ => {}
            }
        }
    }

    // Drag: latch the hit point on drag start, then move it with
    // the pointer (clamped by the pure helper) until drag stop.
    if response.drag_started() {
        dragged = hovered_point;
    }
    if response.dragged() {
        if let Some(index) = dragged {
            if let Some(pos) = pointer_pos {
                let target = curves_editor_screen_to_data(plot, pos);
                curves_editor_move_point(points, index, target);
            }
        }
    }
    if response.drag_stopped() {
        dragged = None;
    }

    // A plain click that hit no point adds one there; a click on a
    // point (or a click consumed by the delete above) adds none.
    if response.clicked() && deleted_index.is_none() && hovered_point.is_none() {
        if let Some(pos) = pointer_pos {
            let target = curves_editor_screen_to_data(plot, pos);
            curves_editor_add_point(points, target);
        }
    }

    ui.ctx().data_mut(|data| {
        data.insert_temp(drag_id, dragged);
    });

    // Recompute the painted centres after any edit this frame so
    // the canvas reflects the new state immediately.
    screen_points = points
        .iter()
        .map(|&point| curves_editor_data_to_screen(plot, point))
        .collect();
    let hovered_point = pointer_pos
        .and_then(|pos| curves_editor_hit_test(&screen_points, pos, CURVES_EDITOR_HIT_RADIUS));
    let response = response.on_hover_text(CURVES_EDITOR_HELP_LABEL);
    let _response = if hovered_point.is_some() {
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        response.on_hover_cursor(egui::CursorIcon::Crosshair)
    };

    let painter = ui.painter();
    let (slab_bg, slab_grid) = scope_slab_colors(ui.visuals().dark_mode);
    painter.rect_filled(rect, Rounding::ZERO, slab_bg);
    for fraction in [0.25_f32, 0.5, 0.75] {
        let x = plot.left() + fraction * plot.width();
        painter.line_segment(
            [Pos2::new(x, plot.top()), Pos2::new(x, plot.bottom())],
            Stroke::new(1.0_f32, slab_grid),
        );
        let y = plot.bottom() - fraction * plot.height();
        painter.line_segment(
            [Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)],
            Stroke::new(1.0_f32, slab_grid),
        );
    }
    painter.line_segment(
        [
            curves_editor_data_to_screen(plot, (0.0, 0.0)),
            curves_editor_data_to_screen(plot, (1.0, 1.0)),
        ],
        Stroke::new(1.0_f32, slab_grid),
    );
    painter.rect_stroke(plot, Rounding::ZERO, Stroke::new(1.0_f32, slab_grid));
    if screen_points.len() >= 2 {
        painter.add(Shape::Path(PathShape::line(
            screen_points.clone(),
            Stroke::new(2.0_f32, CURVES_EDITOR_LINE_COLOR),
        )));
    }
    for (index, &pos) in screen_points.iter().enumerate() {
        let is_endpoint = index == 0 || index + 1 == screen_points.len();
        let is_active = dragged == Some(index) || hovered_point == Some(index);
        let radius = if is_active {
            CURVES_EDITOR_POINT_RADIUS + 2.0
        } else {
            CURVES_EDITOR_POINT_RADIUS
        };
        painter.circle_filled(pos, radius + 1.5, Color32::WHITE);
        let fill = if is_endpoint {
            CURVES_EDITOR_ENDPOINT_COLOR
        } else {
            CURVES_EDITOR_LINE_COLOR
        };
        painter.circle_filled(pos, radius, fill);
    }

    ui.label(CURVES_EDITOR_HELP_LABEL);
    ui.label(format!("Curves: {} points", points.len()));
}

/// One wheels row in [`render_color_grade_section`]: the row label
/// plus one `DragValue` per channel (`R`, `G`, `B`) over `range`.
fn render_color_wheel_row(
    ui: &mut Ui,
    label: &str,
    values: &mut [f32; 3],
    range: std::ops::RangeInclusive<f32>,
    speed: f64,
) {
    ui.horizontal(|ui| {
        ui.label(label);
        for (channel, name) in ["R", "G", "B"].iter().enumerate() {
            ui.label(*name);
            ui.add(
                egui::DragValue::new(&mut values[channel])
                    .range(range.clone())
                    .speed(speed),
            );
        }
    });
}

/// The partial colour-grade section for the color panel layout
/// (T1668): wheels rows (9 `DragValue`s — Lift `-1..=1`, Gamma
/// `0.25..=4`, Gain `0..=2`; see [`COLOR_WHEEL_GAIN_MIN`] for why
/// gain is not `-1..=1`), HSL sliders (hue `-180..=180` degrees,
/// saturation and lightness `-1..=1`), and the curves point
/// editor ([`render_curves_editor`], plus a "Reset curves"
/// button), plus a "Reset color grade" button restoring the whole
/// [`ColorGradeState`] to identity. Call it inside the same panel as
/// [`render_color_panel`]; the existing panel signatures are
/// unchanged. Pure state editing only: apply the result at export
/// with [`color_grade_filter_chain`]. Fields are sanitized after the
/// controls, as in the white-balance section.
pub fn render_color_grade_section(ui: &mut Ui, grade: &mut ColorGradeState) {
    ui.label("Color Grade");
    ui.label("Wheels");
    render_color_wheel_row(
        ui,
        "Lift",
        &mut grade.wheels.lift,
        COLOR_WHEEL_LIFT_MIN..=COLOR_WHEEL_LIFT_MAX,
        0.01,
    );
    render_color_wheel_row(
        ui,
        "Gamma",
        &mut grade.wheels.gamma,
        COLOR_WHEEL_GAMMA_MIN..=COLOR_WHEEL_GAMMA_MAX,
        0.01,
    );
    render_color_wheel_row(
        ui,
        "Gain",
        &mut grade.wheels.gain,
        COLOR_WHEEL_GAIN_MIN..=COLOR_WHEEL_GAIN_MAX,
        0.01,
    );
    ui.label("HSL");
    ui.add(
        egui::Slider::new(&mut grade.hsl.hue_shift_deg, HSL_HUE_MIN_DEG..=HSL_HUE_MAX_DEG)
            .suffix("°")
            .text("Hue shift")
            .clamping(egui::SliderClamping::Always),
    );
    ui.add(
        egui::Slider::new(&mut grade.hsl.saturation, HSL_SATURATION_MIN..=HSL_SATURATION_MAX)
            .text("Saturation")
            .clamping(egui::SliderClamping::Always),
    );
    ui.add(
        egui::Slider::new(&mut grade.hsl.lightness, HSL_LIGHTNESS_MIN..=HSL_LIGHTNESS_MAX)
            .text("Lightness")
            .clamping(egui::SliderClamping::Always),
    );
    ui.label("Curves");
    render_curves_editor(ui, &mut grade.curves_points);
    if ui.button("Reset curves").clicked() {
        grade.curves_points = CURVE_IDENTITY_POINTS.to_vec();
    }
    if ui.button("Reset color grade").clicked() {
        grade.reset();
    }
    grade.sanitize();
}

/// The per-hue-sector HSL editor (T2714): the web `HSLControls`
/// layout in egui form — a row of eight one-letter sector tabs
/// ([`HSL_SECTOR_SHORT_LABELS`], the active sector persisted in
/// egui temp data across frames), the active sector's name, and
/// its three sliders (hue `-180..=180` degrees, saturation and
/// luminance `-1.0..=1.0` fractions; the web sliders show the
/// latter two as `-100..=100` percent of the same stored values),
/// plus a per-colour "Reset color" button when the active sector
/// is adjusted, a "Reset all HSL colors" button when any sector
/// is, and the honest export note
/// ([`HSL_SECTORS_EXPORT_NOTE_LABEL`]). Sectors are sanitized
/// after the controls, as in [`render_color_grade_section`].
///
/// Pure state editing only: apply the result in preview with
/// [`apply_hsl_sectors_rgba`] or a generated [`Lut3d`]
/// ([`hsl_sectors_to_lut3d`] / [`Lut3d::apply`]), and at export
/// with [`hsl_sectors_export_filter_chain`] once the integrator
/// writes the cube file (STOP-report scope — see that function).
/// Hosting this section (a held [`HslSectors`] beside
/// `ColorGradeState`, seeded via [`hsl_sectors_from_color_grading`]
/// and written back via [`with_hsl_sectors`]) is the `app.rs`
/// follow-up.
pub fn render_hsl_sectors_section(ui: &mut Ui, sectors: &mut HslSectors) {
    ui.label("HSL by Color");
    let temp_id = egui::Id::new(HSL_SECTORS_EDITOR_TEMP_ID);
    let mut active: usize = ui
        .ctx()
        .data(|data| data.get_temp::<usize>(temp_id))
        .unwrap_or(0);
    if active >= HSL_SECTOR_COUNT {
        active = 0;
    }
    ui.horizontal(|ui| {
        for index in 0..HSL_SECTOR_COUNT {
            if ui
                .selectable_label(active == index, HSL_SECTOR_SHORT_LABELS[index])
                .clicked()
            {
                active = index;
            }
        }
    });
    ui.ctx().data_mut(|data| {
        data.insert_temp(temp_id, active);
    });

    let active_has_adjustment = sectors.sector_has_adjustment(active);
    let any_adjusted = !sectors.is_identity();
    let active_name = HSL_SECTOR_NAMES[active];
    if active_has_adjustment {
        ui.label(format!("{active_name} (adjusted)"));
    } else {
        ui.label(active_name);
    }
    ui.add(
        egui::Slider::new(&mut sectors.hue[active], HSL_HUE_MIN_DEG..=HSL_HUE_MAX_DEG)
            .suffix("°")
            .text("Hue")
            .clamping(egui::SliderClamping::Always),
    );
    ui.add(
        egui::Slider::new(
            &mut sectors.saturation[active],
            HSL_SATURATION_MIN..=HSL_SATURATION_MAX,
        )
        .text("Saturation")
        .clamping(egui::SliderClamping::Always),
    );
    ui.add(
        egui::Slider::new(
            &mut sectors.luminance[active],
            HSL_LIGHTNESS_MIN..=HSL_LIGHTNESS_MAX,
        )
        .text("Luminance")
        .clamping(egui::SliderClamping::Always),
    );
    if active_has_adjustment && ui.button("Reset color").clicked() {
        sectors.reset_sector(active);
    }
    if any_adjusted && ui.button("Reset all HSL colors").clicked() {
        sectors.reset();
    }
    ui.label(HSL_SECTORS_EXPORT_NOTE_LABEL);
    sectors.sanitize();
}

// --- named colour-grade presets (T1782) ------------------------------------

/// File name of the global colour-grade-presets JSON inside the
/// per-user config directory (see [`color_grade_presets_path`]).
pub const COLOR_GRADE_PRESETS_FILE_NAME: &str = "color-grade-presets.json";

/// Fallback display name [`ColorGradePreset::sanitize`] gives a preset
/// whose name is blank after trimming (mirrors the transition
/// presets' blank-name fallback, T1743). Note
/// [`save_color_grade_presets`] rejects blank names at list level
/// instead of applying this fallback (see there); the fallback covers
/// presets built by hand and names loaded from a hand-written file.
pub const UNTITLED_COLOR_GRADE_PRESET_NAME: &str = "Untitled grade";

/// One named colour-grade preset (T1782): a display `name` and the
/// [`ColorGradeState`] it applies, persistable via
/// [`save_color_grade_presets`] / [`load_color_grade_presets`] (the
/// transition-presets pattern, T1743). Sanitise with
/// [`ColorGradePreset::sanitize`] / [`sanitize_color_grade_preset`]
/// before use: the name is trimmed (blank ->
/// [`UNTITLED_COLOR_GRADE_PRESET_NAME`]) and the grade is clamped via
/// [`ColorGradeState::sanitize`].
///
/// JSON spelling: `{"name": "...", "grade": {"wheels": {"lift":
/// [0.0, 0.0, 0.0], "gamma": [1.0, 1.0, 1.0], "gain": [1.0, 1.0, 1.0]},
/// "hsl": {"hue_shift_deg": 0.0, "saturation": 0.0, "lightness": 0.0},
/// "curves_points": [[0.0, 0.0], [1.0, 1.0]]}}` (`curves_points`
/// serializes as `[x, y]` arrays). Missing `name` / `grade` fields
/// default (`""` / the identity grade) then sanitise.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ColorGradePreset {
    /// Display name; trimmed on sanitise, blank ->
    /// [`UNTITLED_COLOR_GRADE_PRESET_NAME`]. Saving a list containing
    /// a blank-named preset is an `Err` instead (see
    /// [`save_color_grade_presets`]).
    #[serde(default)]
    pub name: String,
    /// The grade this preset applies (see [`ColorGradeState`]);
    /// sanitised (clamped) on sanitise.
    #[serde(default)]
    pub grade: ColorGradeState,
}

impl Default for ColorGradePreset {
    /// An unnamed identity preset (blank name; sanitising gives it
    /// [`UNTITLED_COLOR_GRADE_PRESET_NAME`]).
    fn default() -> Self {
        Self {
            name: String::new(),
            grade: ColorGradeState::default(),
        }
    }
}

impl ColorGradePreset {
    /// A sanitised preset capturing `grade` under `name` (trimmed;
    /// blank -> [`UNTITLED_COLOR_GRADE_PRESET_NAME`]; grade clamped).
    pub fn new(name: impl Into<String>, grade: ColorGradeState) -> Self {
        let mut preset = Self {
            name: name.into(),
            grade,
        };
        preset.sanitize();
        preset
    }

    /// Sanitise in place: trim `name` (blank ->
    /// [`UNTITLED_COLOR_GRADE_PRESET_NAME`]) and sanitize the grade
    /// via [`ColorGradeState::sanitize`] (wheels/HSL clamped,
    /// non-finite to neutral, curves sorted with a supplied
    /// endpoint `y` preserved and missing endpoints inserted).
    /// After sanitising, the preset always applies cleanly.
    pub fn sanitize(&mut self) {
        let trimmed = self.name.trim();
        self.name = if trimmed.is_empty() {
            UNTITLED_COLOR_GRADE_PRESET_NAME.to_string()
        } else {
            trimmed.to_string()
        };
        self.grade.sanitize();
    }

    /// A sanitised copy (see [`Self::sanitize`]).
    pub fn sanitized(mut self) -> Self {
        self.sanitize();
        self
    }
}

/// Sanitise one preset in place (see [`ColorGradePreset::sanitize`]).
pub fn sanitize_color_grade_preset(preset: &mut ColorGradePreset) {
    preset.sanitize();
}

/// Sanitise every preset in `presets` in place, preserving order
/// (see [`ColorGradePreset::sanitize`]).
pub fn sanitize_color_grade_presets(presets: &mut [ColorGradePreset]) {
    for preset in presets {
        preset.sanitize();
    }
}

/// Default location of the global colour-grade-presets file:
/// `crate::settings::config_dir()/color-grade-presets.json` — the
/// per-user config dir (`$OPENREEL_CONFIG_DIR`, else
/// `%APPDATA%/OpenEditor`, else `$XDG_CONFIG_HOME/OpenEditor`, else
/// `$HOME/.config/OpenEditor`), so presets are global to the user,
/// not stored per project.
pub fn color_grade_presets_path() -> PathBuf {
    crate::settings::config_dir().join(COLOR_GRADE_PRESETS_FILE_NAME)
}

/// Atomically write `text` to `path`: create the parent dir if
/// needed, write + sync a uniquely named temp sibling in the same
/// directory, then rename it over `path` (on Windows, where
/// `rename` will not replace an existing file, remove the target
/// and rename once more). A failed save removes the temp file and
/// leaves any previous file at `path` in place (the settings
/// `save_to_path` / transition-presets shape, with a per-process
/// counter making temp names unique within a run).
fn write_color_grade_presets_json_atomically(path: &Path, text: &str) -> Result<(), String> {
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};

    static WRITE_COUNTER: AtomicU64 = AtomicU64::new(0);

    let parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    };
    std::fs::create_dir_all(&parent).map_err(|err| {
        format!(
            "failed to create color grade preset dir {}: {err}",
            parent.display()
        )
    })?;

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
            "failed to write color grade presets to {}: {err}",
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
                        "failed to save color grade presets to {}: {first_error}",
                        path.display()
                    ))
                }
            }
        }
    }
}

/// Save `presets` to `path` as a pretty JSON array, atomically
/// (temp sibling + rename, see the private writer above; parent
/// dirs are created). Sanitised copies are written — names trimmed,
/// grades clamped via [`ColorGradeState::sanitize`] — so the file
/// always loads back cleanly, and a preset with non-finite grade
/// values is written with neutral/clamped values rather than JSON
/// `null`.
///
/// Blank-name contract (list level): if any preset's name is blank
/// after trimming, this returns `Err(String)` naming the offending
/// index and `path`, and writes nothing (any previous file at
/// `path` is left intact). This is stricter than
/// [`ColorGradePreset::sanitize`], which falls back to
/// [`UNTITLED_COLOR_GRADE_PRESET_NAME`] for a single preset / on
/// load: a saved user list should carry the names the user actually
/// gave their presets, not silent generic ones. Call
/// [`sanitize_color_grade_presets`] first (or build presets with
/// [`ColorGradePreset::new`]) to apply that fallback explicitly.
/// `Err(String)` also on serialisation/IO failure.
pub fn save_color_grade_presets(
    path: impl AsRef<Path>,
    presets: &[ColorGradePreset],
) -> Result<(), String> {
    let path = path.as_ref();
    for (index, preset) in presets.iter().enumerate() {
        if preset.name.trim().is_empty() {
            return Err(format!(
                "cannot save color grade presets to {}: \
                 preset at index {index} has a blank name",
                path.display()
            ));
        }
    }
    let mut clean: Vec<ColorGradePreset> = presets.to_vec();
    sanitize_color_grade_presets(&mut clean);
    let mut json = serde_json::to_string_pretty(&clean).map_err(|err| {
        format!(
            "failed to serialize color grade presets for {}: {err}",
            path.display()
        )
    })?;
    json.push('\n');
    write_color_grade_presets_json_atomically(path, &json)
}

/// Load the global colour-grade presets from `path` (exactly what
/// [`save_color_grade_presets`] writes: a JSON array of
/// [`ColorGradePreset`] objects, missing fields defaulted). A
/// MISSING file is `Ok(vec![])` — no presets yet is a normal
/// first-run state — and so is an empty/whitespace-only file.
/// Loaded presets are sanitised (trimmed names with the
/// [`UNTITLED_COLOR_GRADE_PRESET_NAME`] fallback, clamped grades;
/// see [`ColorGradePreset::sanitize`]) in file order. Invalid JSON
/// (or a non-array top level) and other IO errors are `Err(String)`s
/// naming `path`; the corrupt file is left in place for the caller
/// to inspect or overwrite.
pub fn load_color_grade_presets(
    path: impl AsRef<Path>,
) -> Result<Vec<ColorGradePreset>, String> {
    let path = path.as_ref();
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => {
            return Err(format!(
                "failed to read color grade presets from {}: {err}",
                path.display()
            ))
        }
    };
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    let mut presets: Vec<ColorGradePreset> = serde_json::from_str(&text).map_err(|err| {
        format!(
            "invalid color grade presets in {}: {err}",
            path.display()
        )
    })?;
    sanitize_color_grade_presets(&mut presets);
    Ok(presets)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effects;

    fn preset(id: &str) -> &'static LookPreset {
        preset_by_id(id).expect("built-in look preset id")
    }

    fn dirty_state() -> EffectState {
        EffectState {
            brightness: 77.0,
            contrast: -66.0,
            saturation: 55.0,
            blur_px: 44.0,
            enabled: false,
        }
    }

    // --- preset list: count / names / categories -------------------------

    #[test]
    fn preset_list_matches_web_filter_presets_count_names_and_order() {
        // (id, name, category) from FILTER_PRESETS in
        // packages/core/src/video/filter-presets.ts, grouped by
        // category (web order within each category).
        let expected: [(&str, &str, LookCategory); 30] = [
            ("cinematic-teal-orange", "Teal & Orange", LookCategory::Cinematic),
            ("cinematic-noir", "Film Noir", LookCategory::Cinematic),
            ("cinematic-blockbuster", "Blockbuster", LookCategory::Cinematic),
            ("cinematic-bleach-bypass", "Bleach Bypass", LookCategory::Cinematic),
            ("cinematic-day-for-night", "Day for Night", LookCategory::Cinematic),
            ("vintage-70s", "70s Retro", LookCategory::Vintage),
            ("vintage-polaroid", "Polaroid", LookCategory::Vintage),
            ("vintage-vhs", "VHS", LookCategory::Vintage),
            ("vintage-sepia", "Sepia", LookCategory::Vintage),
            ("vintage-faded-film", "Faded Film", LookCategory::Vintage),
            ("vintage-super8", "Super 8", LookCategory::Vintage),
            ("mood-dreamy", "Dreamy", LookCategory::Mood),
            ("mood-moody", "Moody", LookCategory::Mood),
            ("mood-golden-hour", "Golden Hour", LookCategory::Mood),
            ("mood-cold", "Cold Blue", LookCategory::Mood),
            ("mood-sunset", "Sunset", LookCategory::Mood),
            ("mood-winter-chill", "Winter Chill", LookCategory::Mood),
            ("mood-dramatic", "Dramatic", LookCategory::Mood),
            ("color-vibrant", "Vibrant", LookCategory::Color),
            ("color-muted", "Muted", LookCategory::Color),
            ("color-bw-classic", "B&W Classic", LookCategory::Color),
            ("color-bw-high-contrast", "B&W High Contrast", LookCategory::Color),
            ("color-pop", "Pop", LookCategory::Color),
            ("color-pastel", "Pastel", LookCategory::Color),
            ("stylized-cyberpunk", "Cyberpunk", LookCategory::Stylized),
            ("stylized-comic", "Comic Book", LookCategory::Stylized),
            ("stylized-soft-glow", "Soft Glow", LookCategory::Stylized),
            ("stylized-dreamscape", "Dreamscape", LookCategory::Stylized),
            ("stylized-hdr", "Crisp HDR", LookCategory::Stylized),
            ("stylized-matrix", "Matrix", LookCategory::Stylized),
        ];
        assert_eq!(LOOK_PRESETS.len(), 30);
        assert_eq!(PRESET_COUNT, 30);
        assert_eq!(LOOK_PRESETS.len(), expected.len());
        for (actual, &(id, name, category)) in LOOK_PRESETS.iter().zip(expected.iter()) {
            assert_eq!(actual.id, id);
            assert_eq!(actual.name, name, "{id}");
            assert_eq!(actual.category, category, "{id}");
            assert!(!actual.description.is_empty(), "{id}");
            assert_eq!(preset_by_id(id), Some(actual), "{id}");
            assert_eq!(look_preset_by_id(id), Some(actual), "{id}");
        }
    }

    #[test]
    fn categories_match_web_filter_categories() {
        // FILTER_CATEGORIES in filter-presets.ts, in order.
        assert_eq!(LookCategory::ALL.len(), 5);
        let ids: Vec<&str> = LookCategory::ALL.iter().map(|c| c.as_str()).collect();
        assert_eq!(ids, ["cinematic", "vintage", "mood", "color", "stylized"]);
        let labels: Vec<&str> = LookCategory::ALL.iter().map(|c| c.label()).collect();
        assert_eq!(labels, ["Cinematic", "Vintage", "Mood", "Color", "Stylized"]);
        for category in LookCategory::ALL.iter().copied() {
            assert_eq!(category.wire_str(), category.as_str());
            assert_eq!(LookCategory::from_wire_str(category.as_str()), Some(category));
            assert_eq!(category.to_string(), category.label());
            assert_eq!(category.as_str().parse::<LookCategory>(), Ok(category));
        }
        // Case-sensitive, core spellings only.
        assert_eq!(LookCategory::from_wire_str("Cinematic"), None);
        assert_eq!(LookCategory::from_wire_str(""), None);
        assert_eq!(LookCategory::from_wire_str("noir"), None);
        assert_eq!("Cinematic".parse::<LookCategory>(), Err(()));
    }

    #[test]
    fn category_counts_cover_every_preset_once() {
        assert_eq!(count_for_category(LookCategory::Cinematic), 5);
        assert_eq!(count_for_category(LookCategory::Vintage), 6);
        assert_eq!(count_for_category(LookCategory::Mood), 7);
        assert_eq!(count_for_category(LookCategory::Color), 6);
        assert_eq!(count_for_category(LookCategory::Stylized), 6);
        let sum: usize = LookCategory::ALL
            .iter()
            .map(|category| count_for_category(*category))
            .sum();
        assert_eq!(sum, LOOK_PRESETS.len());

        // The per-category filters partition the list, order preserved.
        let mut seen: Vec<&'static str> = Vec::new();
        for category in LookCategory::ALL.iter().copied() {
            let presets = presets_by_category(category);
            assert_eq!(presets.len(), count_for_category(category), "{category:?}");
            for item in presets {
                assert_eq!(item.category, category);
                assert!(!seen.contains(&item.id), "duplicate {}", item.id);
                seen.push(item.id);
            }
        }
        assert_eq!(seen.len(), LOOK_PRESETS.len());
        let names: Vec<&str> = presets_by_category(LookCategory::Cinematic)
            .iter()
            .map(|preset| preset.name)
            .collect();
        assert_eq!(
            names,
            ["Teal & Orange", "Film Noir", "Blockbuster", "Bleach Bypass", "Day for Night"]
        );
    }

    #[test]
    fn ids_and_names_are_unique() {
        for (index, item) in LOOK_PRESETS.iter().enumerate() {
            for other in &LOOK_PRESETS[index + 1..] {
                assert_ne!(item.id, other.id);
                assert_ne!(item.name, other.name);
            }
        }
        assert_eq!(preset_by_id(""), None);
        assert_eq!(preset_by_id("teal-orange"), None);
        assert_eq!(preset_by_id("Teal & Orange"), None);
    }

    #[test]
    fn look_preset_by_name_matches_name_case_insensitively_after_trim() {
        let teal_and_orange = preset_by_id("cinematic-teal-orange").expect("catalog preset");
        assert_eq!(look_preset_by_name("Teal & Orange"), Some(teal_and_orange));
        assert_eq!(look_preset_by_name("teal & orange"), Some(teal_and_orange));
        assert_eq!(look_preset_by_name("TEAL & ORANGE"), Some(teal_and_orange));
        assert_eq!(look_preset_by_name("  Teal & Orange  "), Some(teal_and_orange));
        assert_eq!(look_preset_by_name("\tteal & orange\n"), Some(teal_and_orange));
        assert_eq!(
            look_preset_by_name("film noir").map(|preset| preset.id),
            Some("cinematic-noir")
        );
        // Every catalog name resolves to its own preset in any case.
        for item in LOOK_PRESETS {
            assert_eq!(look_preset_by_name(item.name), Some(item), "{}", item.name);
            assert_eq!(
                look_preset_by_name(&item.name.to_uppercase()),
                Some(item),
                "{}",
                item.name
            );
            assert_eq!(
                look_preset_by_name(&format!("  {} ", item.name.to_lowercase())),
                Some(item),
                "{}",
                item.name
            );
        }
    }

    #[test]
    fn look_preset_by_name_rejects_blank_unknown_and_id_queries() {
        assert_eq!(look_preset_by_name(""), None);
        assert_eq!(look_preset_by_name("   "), None);
        assert_eq!(look_preset_by_name("\t\n"), None);
        assert_eq!(look_preset_by_name("No Such Preset"), None);
        assert_eq!(look_preset_by_name("Teal"), None);
        // Exact on the `name` field only: a preset id is not a name.
        assert_eq!(look_preset_by_name("cinematic-teal-orange"), None);
    }

    #[test]
    fn look_preset_names_cover_catalog_in_order() {
        let names = look_preset_names();
        assert!(names.len() > 0);
        assert_eq!(names.len(), LOOK_PRESETS.len());
        assert_eq!(names.len(), PRESET_COUNT);
        let catalog_names: Vec<&'static str> =
            LOOK_PRESETS.iter().map(|preset| preset.name).collect();
        assert_eq!(names, catalog_names);
        assert_eq!(names.first(), Some(&"Teal & Orange"));
        assert_eq!(names.last(), Some(&"Matrix"));
        for (name, preset) in names.iter().zip(LOOK_PRESETS.iter()) {
            assert_eq!(*name, preset.name);
            assert_eq!(look_preset_by_name(name), Some(preset));
        }
    }

    #[test]
    fn look_preset_category_names_are_distinct_in_first_appearance_order() {
        let names = look_preset_category_names();
        assert!(!names.is_empty());

        // Derive the expected list by scanning the catalog itself, so
        // the test follows the presets rather than a hard-coded list:
        // distinct category labels in first-appearance order.
        let mut expected: Vec<&'static str> = Vec::new();
        let mut expected_categories: Vec<LookCategory> = Vec::new();
        for preset in LOOK_PRESETS {
            if !expected_categories.contains(&preset.category) {
                expected_categories.push(preset.category);
            }
            let label = preset.category.label();
            if !expected.contains(&label) {
                expected.push(label);
            }
        }
        assert_eq!(names, expected);
        assert_eq!(names.len(), expected_categories.len());

        // Every catalog preset's category is represented.
        for preset in LOOK_PRESETS {
            assert!(names.contains(&preset.category.label()), "{}", preset.id);
            assert!(names.contains(&preset.category_label()), "{}", preset.id);
        }

        // Names are unique (no repeats in catalog scan order).
        for (index, name) in names.iter().enumerate() {
            assert!(!names[..index].contains(name), "duplicate category {name}");
        }
    }

    #[test]
    fn preset_values_are_in_effects_ranges() {
        for item in LOOK_PRESETS {
            for value in [item.brightness, item.contrast, item.saturation] {
                assert!(
                    (effects::MIN_ADJUSTMENT..=effects::MAX_ADJUSTMENT).contains(&value),
                    "{}: {value}",
                    item.id
                );
            }
            assert!(
                (effects::MIN_BLUR_PX..=effects::MAX_BLUR_PX).contains(&item.blur_px),
                "{}: {}",
                item.id,
                item.blur_px
            );
            // No preset is the neutral grade: there is always a look.
            assert_ne!(item.to_effect_state(), EffectState::default(), "{}", item.id);
        }
        // Representative web descriptions are carried verbatim.
        assert_eq!(preset("cinematic-teal-orange").description, "Classic Hollywood color grade");
        assert_eq!(preset("mood-dramatic").description, "Moody high-contrast with vignette");
        assert_eq!(preset("stylized-hdr").description, "Hyper-detailed punchy clarity");
        assert_eq!(preset("vintage-vhs").category_label(), "Vintage");
    }

    // --- apply -------------------------------------------------------------

    #[test]
    fn apply_sets_every_field_from_the_preset() {
        // Teal & Orange: web eq contrast=1.15, saturation=1.1.
        let mut state = dirty_state();
        preset("cinematic-teal-orange").apply_to(&mut state);
        assert_eq!(state.brightness, 0.0);
        assert_eq!(state.contrast, 15.0);
        assert_eq!(state.saturation, 10.0);
        assert_eq!(state.blur_px, 0.0);
        assert!(state.enabled, "applying a preset enables the state");

        // Film Noir: web eq saturation=0, contrast=1.4, brightness=-0.05.
        let mut state = dirty_state();
        apply_preset(&mut state, preset("cinematic-noir"));
        assert_eq!(
            (state.brightness, state.contrast, state.saturation),
            (-5.0, 40.0, -100.0)
        );

        // Free-fn and method forms agree, and match to_effect_state().
        let mut via_method = dirty_state();
        preset("mood-moody").apply_to(&mut via_method);
        let mut via_fn = dirty_state();
        apply_preset(&mut via_fn, preset("mood-moody"));
        assert_eq!(via_method, via_fn);
        assert_eq!(via_method, preset("mood-moody").to_effect_state());
        assert_eq!(via_method, preset("mood-moody").effect_state());
    }

    #[test]
    fn apply_blur_presets_set_gblur_sigma_and_following_apply_clears_it() {
        // VHS: web blur radius 0.5 -> gblur sigma 0.5.
        let mut state = EffectState::default();
        assert!(apply_preset_by_id(&mut state, "vintage-vhs"));
        assert_eq!(state.blur_px, 0.5);
        assert_eq!(state.contrast, 15.0);
        assert_eq!(state.saturation, -20.0);

        // Dreamscape carries the strongest blur in the list.
        assert!(apply_preset_by_id(&mut state, "stylized-dreamscape"));
        assert_eq!(
            (state.brightness, state.contrast, state.saturation, state.blur_px),
            (18.0, -10.0, 15.0, 2.5)
        );

        // Applying replaces wholesale: a blur-less preset clears the blur.
        assert!(apply_preset_by_id(&mut state, "color-vibrant"));
        assert_eq!(state.blur_px, 0.0);
        assert_eq!(state.saturation, 40.0);
    }

    #[test]
    fn apply_by_unknown_id_leaves_state_untouched() {
        let mut state = dirty_state();
        assert!(!apply_preset_by_id(&mut state, "no-such-look"));
        assert!(!apply_preset_by_id(&mut state, ""));
        assert_eq!(state, dirty_state());
    }

    #[test]
    fn apply_look_preset_bridge_matches_to_effect_state_exactly() {
        for item in LOOK_PRESETS {
            // Built-in preset values are already in the EffectState
            // ranges, so sanitize is a no-op for them and the applied
            // state equals the raw preset fields exactly.
            for value in [item.brightness, item.contrast, item.saturation] {
                assert!(
                    (effects::MIN_ADJUSTMENT..=effects::MAX_ADJUSTMENT).contains(&value),
                    "{}: {value}",
                    item.id
                );
            }
            assert!(
                (effects::MIN_BLUR_PX..=effects::MAX_BLUR_PX).contains(&item.blur_px),
                "{}: {}",
                item.id,
                item.blur_px
            );

            let mut state = dirty_state();
            apply_look_preset(&mut state, item);
            assert_eq!(state, item.to_effect_state(), "{}", item.id);
            assert_eq!(state.brightness, item.brightness, "{}", item.id);
            assert_eq!(state.contrast, item.contrast, "{}", item.id);
            assert_eq!(state.saturation, item.saturation, "{}", item.id);
            assert_eq!(state.blur_px, item.blur_px, "{}", item.id);
            assert!(state.enabled, "{}", item.id);

            // The bridge agrees with the pre-existing apply_preset path.
            let mut via_apply_preset = dirty_state();
            apply_preset(&mut via_apply_preset, item);
            assert_eq!(state, via_apply_preset, "{}", item.id);
        }
    }

    #[test]
    fn apply_look_preset_by_id_overwrites_exactly_and_unknown_is_untouched() {
        let mut state = dirty_state();
        assert!(apply_look_preset_by_id(&mut state, "cinematic-noir"));
        assert_eq!(state, preset("cinematic-noir").to_effect_state());
        assert_eq!(
            (state.brightness, state.contrast, state.saturation, state.blur_px),
            (-5.0, 40.0, -100.0, 0.0)
        );
        assert!(state.enabled);

        let mut untouched = dirty_state();
        assert!(!apply_look_preset_by_id(&mut untouched, "no-such-look"));
        assert!(!apply_look_preset_by_id(&mut untouched, ""));
        // Case-sensitive: only the exact core id matches.
        assert!(!apply_look_preset_by_id(&mut untouched, "Cinematic-Noir"));
        assert_eq!(untouched, dirty_state());
    }

    #[test]
    fn apply_look_preset_sanitizes_out_of_range_preset_values() {
        // No built-in preset needs clamping (asserted above), but a
        // hand-built one does: sanitize clamps finite values into
        // range and falls back to neutral for non-finite ones.
        let wild = LookPreset {
            id: "test-wild",
            name: "Wild",
            category: LookCategory::Stylized,
            description: "out of range",
            brightness: 250.0,
            contrast: -300.0,
            saturation: f32::INFINITY,
            blur_px: 150.0,
        };
        let mut state = dirty_state();
        apply_look_preset(&mut state, &wild);
        assert_eq!(
            (state.brightness, state.contrast, state.saturation, state.blur_px),
            (100.0, -100.0, 0.0, 100.0)
        );
        assert!(state.enabled);
        assert_eq!(state, wild.to_effect_state());

        let negative = LookPreset { brightness: f32::NAN, blur_px: -4.0, ..wild };
        apply_look_preset(&mut state, &negative);
        assert_eq!(
            (state.brightness, state.contrast, state.saturation, state.blur_px),
            (0.0, -100.0, 0.0, 0.0)
        );
        assert_eq!(state, negative.to_effect_state());
    }

    #[test]
    fn applied_preset_round_trips_to_web_eq_and_gblur_values() {
        // Applying a preset and rebuilding the ffmpeg fragment must give
        // back the web preset's eq/gblur values (effects.rs mapping).
        let cases: [(&str, &str); 5] = [
            ("cinematic-teal-orange", "eq=contrast=1.15:saturation=1.1"),
            ("cinematic-noir", "eq=brightness=-0.05:contrast=1.4:saturation=0"),
            ("vintage-vhs", "eq=contrast=1.15:saturation=0.8,gblur=sigma=0.5"),
            (
                "stylized-soft-glow",
                "eq=brightness=0.15:contrast=0.85:saturation=0.9,gblur=sigma=1.5",
            ),
            (
                "stylized-dreamscape",
                "eq=brightness=0.18:contrast=0.9:saturation=1.15,gblur=sigma=2.5",
            ),
        ];
        for (id, expected_filter) in cases {
            let state = preset(id).to_effect_state();
            assert_eq!(
                effects::build_eq_filter(&state).as_deref(),
                Some(expected_filter),
                "{id}"
            );
        }

        // Preview params for a greyscale preset.
        let params = preset("color-bw-classic").to_effect_state().to_preview_adjust_params();
        assert!((params[0] - 0.0).abs() < 1e-6, "{params:?}");
        assert!((params[1] - 1.1).abs() < 1e-6, "{params:?}");
        assert!((params[2] - 0.0).abs() < 1e-6, "{params:?}");
    }

    #[test]
    fn matches_state_tracks_the_applied_preset() {
        let teal = preset("cinematic-teal-orange");
        let mut state = dirty_state();
        assert!(!teal.matches_state(&state));

        teal.apply_to(&mut state);
        assert!(teal.matches_state(&state));
        assert!(!preset("cinematic-blockbuster").matches_state(&state));

        // Same values but disabled: the look is inert, so no match.
        state.enabled = false;
        assert!(!teal.matches_state(&state));

        // Hand-edited sliders break the match.
        state.enabled = true;
        state.saturation += 1.0;
        assert!(!teal.matches_state(&state));
    }

    // -- theme-aware scope slabs (T2256) ----------------------------------
    // Dark branch = the exact legacy hardcoded slab colours, so dark
    // rendering is pixel-identical; light branch is seeded from egui's
    // stock `Visuals::light()` fields (mirrors the T2235 timeline
    // palette tests). The scope paint entry points thread
    // `ui.visuals().dark_mode` into `scope_slab_colors`.

    #[test]
    fn scope_slab_colors_dark_branch_equals_legacy_constants() {
        let (bg, grid) = scope_slab_colors(true);
        assert_eq!(bg, HISTOGRAM_BACKGROUND_COLOR);
        assert_eq!(bg, VECTORSCOPE_BACKGROUND_COLOR);
        assert_eq!(bg, Color32::from_rgb(0x33, 0x3a, 0x45));
        assert_eq!(grid, Color32::from_rgb(52, 52, 60));
    }

    #[test]
    fn scope_slab_colors_light_branch_differs_and_is_visuals_seeded() {
        let visuals = egui::Visuals::light();
        let (bg, grid) = scope_slab_colors(false);
        let (dark_bg, dark_grid) = scope_slab_colors(true);
        assert_ne!(bg, dark_bg);
        assert_ne!(grid, dark_grid);
        assert_ne!(bg, grid);
        // Seeded from the stock light visuals, darkened analogously to
        // the timeline palette's light surfaces.
        assert_eq!(bg, scope_slab_darken(visuals.panel_fill, 0.07));
        assert_eq!(grid, scope_slab_darken(visuals.code_bg_color, 0.25));
        // The recessed slab/grid stay distinct from their light seeds
        // (and hence from the surrounding light panel).
        assert_ne!(bg, visuals.panel_fill);
        assert_ne!(grid, visuals.code_bg_color);
    }

    // --- histogram ---------------------------------------------------------

    /// 2x2 frame: black, red, green, white (varied alpha; ignored).
    /// Rec.709 luma: black 0, red 54.213 -> 54, green 182.376 -> 182,
    /// white 255.
    fn hist_2x2_rgba() -> [u8; 16] {
        [
            0, 0, 0, 0, // black (alpha 0)
            255, 0, 0, 255, // red
            0, 255, 0, 128, // green
            255, 255, 255, 255, // white
        ]
    }

    fn hist_2x2() -> RgbaHistogram {
        histogram_from_rgba(&hist_2x2_rgba(), 2, 2).expect("2x2 RGBA buffer")
    }

    #[test]
    fn histogram_2x2_bins_are_exact() {
        let hist = hist_2x2();
        let mut red = [0_u32; 256];
        red[0] = 2; // black, green
        red[255] = 2; // red, white
        let mut green = [0_u32; 256];
        green[0] = 2; // black, red
        green[255] = 2; // green, white
        let mut blue = [0_u32; 256];
        blue[0] = 3; // black, red, green
        blue[255] = 1; // white
        let mut luma = [0_u32; 256];
        luma[0] = 1;
        luma[54] = 1;
        luma[182] = 1;
        luma[255] = 1;
        assert_eq!(hist.red, red);
        assert_eq!(hist.green, green);
        assert_eq!(hist.blue, blue);
        assert_eq!(hist.luma, luma);
        assert_eq!(hist.total_pixels, 4);
        for channel in [&hist.red, &hist.green, &hist.blue, &hist.luma] {
            assert_eq!(channel.iter().sum::<u32>(), 4);
        }
    }

    #[test]
    fn histogram_ignores_trailing_partial_pixel() {
        let mut rgba = hist_2x2_rgba().to_vec();
        rgba.extend_from_slice(&[200, 201, 202]); // incomplete 5th pixel
        assert_eq!(histogram_from_rgba(&rgba, 2, 2), Some(hist_2x2()));
    }

    #[test]
    fn histogram_short_buffer_and_zero_dimensions_are_none() {
        // 2x2 needs 16 bytes; 15 (and 0) are short.
        assert_eq!(histogram_from_rgba(&hist_2x2_rgba()[..15], 2, 2), None);
        assert_eq!(histogram_from_rgba(&[], 2, 2), None);
        // Zero width/height is always None, buffer notwithstanding.
        assert_eq!(histogram_from_rgba(&hist_2x2_rgba(), 0, 2), None);
        assert_eq!(histogram_from_rgba(&hist_2x2_rgba(), 2, 0), None);
        assert_eq!(histogram_from_rgba(&[], 0, 0), None);
        // Checked size arithmetic: u32::MAX * u32::MAX * 4 overflows usize.
        assert_eq!(histogram_from_rgba(&[], u32::MAX, u32::MAX), None);
    }

    #[test]
    fn histogram_luma_rec709_rounds_to_nearest() {
        // 0.2126*200 + 0.7152*100 + 0.0722*50 = 42.52 + 71.52 + 3.61
        // = 117.65 -> rounds to 118 (truncation would give 117).
        let hist = histogram_from_rgba(&[200, 100, 50, 255], 1, 1).expect("1x1 RGBA");
        assert_eq!(hist.luma[118], 1);
        assert_eq!(hist.luma[117], 0);
        assert_eq!(hist.red[200], 1);
        assert_eq!(hist.green[100], 1);
        assert_eq!(hist.blue[50], 1);
        assert_eq!(hist.total_pixels, 1);
    }

    #[test]
    fn histogram_max_value_is_the_largest_rgb_bin() {
        // 2x2: blue bin 0 holds 3 (red/green peaks are 2, luma peaks 1).
        assert_eq!(hist_2x2().max_value(), 3);

        // Luma is excluded even when it dwarfs every RGB bin.
        let mut hist = RgbaHistogram::default();
        hist.red[7] = 2;
        hist.green[9] = 5;
        hist.blue[1] = 1;
        hist.luma[3] = 99;
        assert_eq!(hist.max_value(), 5);
        assert_eq!(RgbaHistogram::default().max_value(), 0);
    }

    #[test]
    fn histogram_percentile_luma_endpoints_median_and_clamp() {
        // Luma counts: 0, 54, 182, 255 (one pixel each).
        let hist = hist_2x2();
        assert_eq!(hist.percentile_luma(0.0), 0);
        assert_eq!(hist.percentile_luma(0.25), 0); // ceil(0.25*4) = 1
        assert_eq!(hist.percentile_luma(0.5), 54); // ceil(0.5*4) = 2
        assert_eq!(hist.percentile_luma(1.0), 255);
        // `p` clamps to 0..=1; NaN counts as 0.0.
        assert_eq!(hist.percentile_luma(-1.0), 0);
        assert_eq!(hist.percentile_luma(2.0), 255);
        assert_eq!(hist.percentile_luma(f32::NAN), 0);
        assert_eq!(hist.percentile_luma(f32::INFINITY), 255);

        // p = 0 is the first *occupied* bin, not necessarily bin 0.
        let mut sparse = RgbaHistogram::default();
        sparse.luma[10] = 1;
        sparse.luma[20] = 3;
        sparse.total_pixels = 4;
        assert_eq!(sparse.percentile_luma(0.0), 10);
        assert_eq!(sparse.percentile_luma(0.25), 10);
        assert_eq!(sparse.percentile_luma(0.5), 20);
        assert_eq!(sparse.percentile_luma(1.0), 20);

        // Empty histogram: every percentile is 0.
        let empty = RgbaHistogram::default();
        assert_eq!(empty.percentile_luma(0.0), 0);
        assert_eq!(empty.percentile_luma(0.5), 0);
        assert_eq!(empty.percentile_luma(1.0), 0);
    }

    #[test]
    fn histogram_channel_points_normalise_to_max() {
        let rect = Rect::from_min_size(Pos2::new(10.0, 20.0), Vec2::new(255.0, 100.0));
        let mut bins = [0_u32; 256];
        bins[0] = 1;
        bins[255] = 4;
        let points = histogram_channel_points(rect, &bins, 4);
        assert_eq!(points.len(), 256);
        // bin 0: count 1 of max 4 -> quarter height above the bottom (y=120).
        assert_eq!(points[0], Pos2::new(10.0, 95.0));
        // Empty bin: on the bottom edge, x centered on its slot fraction.
        assert_eq!(points[128], Pos2::new(138.0, 120.0));
        // bin 255 at max: top edge, right edge.
        assert_eq!(points[255], Pos2::new(265.0, 20.0));
        // max == 0 flattens onto the bottom edge instead of dividing by zero.
        let flat = histogram_channel_points(rect, &bins, 0);
        assert!(flat.iter().all(|point| point.y == 120.0));
    }

    #[test]
    fn histogram_zone_fractions_uniform_bins_are_thirds() {
        // Length divisible by 3: each zone holds exactly one third.
        let (shadows, midtones, highlights) = histogram_zone_fractions(&[1_u32; 9]);
        for fraction in [shadows, midtones, highlights] {
            assert!((fraction - 1.0 / 3.0).abs() < 1e-12, "{fraction}");
        }
        assert!((shadows + midtones + highlights - 1.0).abs() < 1e-12);
        assert_eq!(
            histogram_summary_label(&[1_u32; 9]),
            "Shadows 33% · Midtones 33% · Highlights 33%"
        );

        // The 256-bin form: documented zones hold 85/85/86 uniform bins.
        assert_eq!(
            histogram_zone_fractions(&[1_u32; 256]),
            (85.0 / 256.0, 85.0 / 256.0, 86.0 / 256.0)
        );
        assert_eq!(
            histogram_summary_label(&[1_u32; 256]),
            "Shadows 33% · Midtones 33% · Highlights 34%"
        );
    }

    #[test]
    fn histogram_zone_fractions_single_spikes_land_in_their_zone() {
        let spike = |index: usize| {
            let mut bins = [0_u32; 256];
            bins[index] = 7;
            bins
        };
        assert_eq!(histogram_zone_fractions(&spike(0)), (1.0, 0.0, 0.0));
        assert_eq!(histogram_zone_fractions(&spike(128)), (0.0, 1.0, 0.0));
        assert_eq!(histogram_zone_fractions(&spike(255)), (0.0, 0.0, 1.0));
        // Boundary convention (see the fn docs): bin 85 starts the
        // midtones, bin 170 starts the highlights.
        assert_eq!(histogram_zone_fractions(&spike(84)), (1.0, 0.0, 0.0));
        assert_eq!(histogram_zone_fractions(&spike(85)), (0.0, 1.0, 0.0));
        assert_eq!(histogram_zone_fractions(&spike(170)), (0.0, 0.0, 1.0));

        assert_eq!(
            histogram_summary_label(&spike(0)),
            "Shadows 100% · Midtones 0% · Highlights 0%"
        );
        assert_eq!(
            histogram_summary_label(&spike(128)),
            "Shadows 0% · Midtones 100% · Highlights 0%"
        );
        assert_eq!(
            histogram_summary_label(&spike(255)),
            "Shadows 0% · Midtones 0% · Highlights 100%"
        );
    }

    #[test]
    fn histogram_zone_fractions_empty_and_all_zero_are_zero() {
        let empty: &[u32] = &[];
        assert_eq!(histogram_zone_fractions(empty), (0.0, 0.0, 0.0));
        assert_eq!(histogram_zone_fractions(&[0_u32; 256]), (0.0, 0.0, 0.0));
        assert_eq!(histogram_zone_fractions(&[0_u32; 3]), (0.0, 0.0, 0.0));
        assert_eq!(
            histogram_summary_label(empty),
            "Shadows 0% · Midtones 0% · Highlights 0%"
        );
        assert_eq!(
            histogram_summary_label(&[0_u32; 256]),
            "Shadows 0% · Midtones 0% · Highlights 0%"
        );
    }

    // --- vectorscope -------------------------------------------------------

    /// Expected bin of one pixel, computed in the test from the BT.601
    /// formula (`Cb = 128 - 0.168736*R - 0.331264*G + 0.5*B`,
    /// `Cr = 128 + 0.5*R - 0.418688*G - 0.081312*B`): each chroma value
    /// is rounded/clamped to `0..=255`, scaled by `grid / 256` and
    /// truncated (clamped to the last bin), and the index is
    /// `cr_row * grid + cb_col`.
    fn expected_vectorscope_bin(red: u8, green: u8, blue: u8, grid: usize) -> usize {
        let (red, green, blue) = (f32::from(red), f32::from(green), f32::from(blue));
        let cb = 128.0 - 0.168736 * red - 0.331264 * green + 0.5 * blue;
        let cr = 128.0 + 0.5 * red - 0.418688 * green - 0.081312 * blue;
        let axis = |value: f32| {
            (((value.round().clamp(0.0, 255.0) * grid as f32) / 256.0) as usize).min(grid - 1)
        };
        axis(cr) * grid + axis(cb)
    }

    #[test]
    fn vectorscope_2x2_bins_are_exact() {
        // Same 2x2 frame as the histogram tests (black, red, green,
        // white; varied alpha, ignored).
        // BT.601 chroma (grid 16):
        //   black/white: Cb = Cr = 128            -> col 8,  row 8  -> bin 136
        //   red:         Cb = 84.97232 -> 85, Cr = 255.5 -> 255     -> col 5,  row 15 -> bin 245
        //   green:       Cb = 43.52768 -> 44, Cr = 21.23456 -> 21   -> col 2,  row 1  -> bin 18
        assert_eq!(expected_vectorscope_bin(0, 0, 0, 16), 136);
        assert_eq!(expected_vectorscope_bin(255, 0, 0, 16), 245);
        assert_eq!(expected_vectorscope_bin(0, 255, 0, 16), 18);
        assert_eq!(expected_vectorscope_bin(255, 255, 255, 16), 136);

        let data = vectorscope_from_rgba(&hist_2x2_rgba(), 2, 2, 16).expect("2x2 RGBA buffer");
        let mut bins = vec![0_u32; 16 * 16];
        bins[136] = 2; // black + white (both Cb = Cr = 128)
        bins[245] = 1; // red
        bins[18] = 1; // green
        assert_eq!(data.bins, bins);
        assert_eq!(data.grid, 16);
        assert_eq!(data.total, 4);
        assert_eq!(data.bins.iter().sum::<u32>(), 4);
        assert_eq!(data.bins.iter().filter(|&&count| count > 0).count(), 3);
    }

    #[test]
    fn vectorscope_gray_pixel_is_center_bin() {
        // Any grey has Cb = Cr = 128 (the formula coefficients cancel),
        // so every grey lands on the same centre bin.
        for gray in [0_u8, 77, 128, 200, 255] {
            let (cb, cr) = cb_cr_bt601(gray, gray, gray);
            assert!((cb - 128.0).abs() < 0.01, "Cb for grey {gray}: {cb}");
            assert!((cr - 128.0).abs() < 0.01, "Cr for grey {gray}: {cr}");
        }
        // Odd grid 17: the exact centre bin (col == row == 8 of 0..17).
        let data = vectorscope_from_rgba(&[128, 128, 128, 255], 1, 1, 17).expect("1x1 RGBA");
        assert_eq!(expected_vectorscope_bin(128, 128, 128, 17), 144);
        assert_eq!(data.bins[144], 1);
        assert_eq!(144_usize, (17 * 17 - 1) / 2);
        assert_eq!(data.total, 1);
        assert_eq!(data.bins.iter().sum::<u32>(), 1);
        // Even grid 16: Cb = Cr = 128 maps to col == row == 8 (`grid / 2`).
        let even = vectorscope_from_rgba(&[90, 90, 90, 255], 1, 1, 16).expect("1x1 RGBA");
        assert_eq!(expected_vectorscope_bin(90, 90, 90, 16), 136);
        assert_eq!(even.bins[136], 1);
    }

    #[test]
    fn vectorscope_saturated_red_is_high_cr_low_cb_quadrant() {
        // Saturated red (255, 0, 0) by the BT.601 formula:
        //   Cb = 128 - 0.168736*255 = 84.97232 (< 128: low Cb),
        //   Cr = 128 + 0.5*255 = 255.5, clamped to 255 (> 128: high Cr).
        let cb = 128.0 - 0.168736 * 255.0;
        let cr = 128.0 + 0.5 * 255.0;
        assert!(cb < 128.0 && cr > 128.0, "Cb = {cb}, Cr = {cr}");

        let data = vectorscope_from_rgba(&[255, 0, 0, 255], 1, 1, 16).expect("1x1 RGBA");
        let bin = expected_vectorscope_bin(255, 0, 0, 16);
        assert_eq!(bin, 245);
        assert_eq!(data.bins[245], 1);
        assert_eq!(data.total, 1);
        // Quadrant on a grid-16 scope: cr_row 15 (top half — high Cr
        // paints up), cb_col 5 (left half — low Cb paints left).
        let (cr_row, cb_col) = (bin / 16, bin % 16);
        assert_eq!((cr_row, cb_col), (15, 5));
        assert!(cr_row >= 16 / 2, "high Cr half, row {cr_row}");
        assert!(cb_col < 16 / 2, "low Cb half, col {cb_col}");
    }

    #[test]
    fn vectorscope_invalid_inputs_are_none_and_grid_clamps() {
        let gray = [128_u8, 128, 128, 255];
        // grid == 0 is the only invalid grid: None (buffer notwithstanding).
        assert_eq!(vectorscope_from_rgba(&gray, 1, 1, 0), None);
        // Buffer checks mirror histogram_from_rgba.
        assert_eq!(vectorscope_from_rgba(&hist_2x2_rgba()[..15], 2, 2, 16), None);
        assert_eq!(vectorscope_from_rgba(&[], 2, 2, 16), None);
        assert_eq!(vectorscope_from_rgba(&gray, 0, 1, 16), None);
        assert_eq!(vectorscope_from_rgba(&gray, 1, 0, 16), None);
        assert_eq!(vectorscope_from_rgba(&[], 0, 0, 16), None);
        // Checked size arithmetic: u32::MAX * u32::MAX * 4 overflows.
        assert_eq!(vectorscope_from_rgba(&[], u32::MAX, u32::MAX, 16), None);

        // Nonzero grids outside 16..=256 clamp to the nearest bound
        // (and the clamped grid is what gets stored).
        let low = vectorscope_from_rgba(&gray, 1, 1, 1).expect("clamp up to minimum grid");
        assert_eq!(low.grid, VECTORSCOPE_MIN_GRID);
        assert_eq!(low.bins.len(), 16 * 16);
        assert_eq!(low.total, 1);
        let high = vectorscope_from_rgba(&gray, 1, 1, 1000).expect("clamp down to maximum grid");
        assert_eq!(high.grid, VECTORSCOPE_MAX_GRID);
        assert_eq!(high.bins.len(), 256 * 256);
        // Grey on a 256 grid: col == row == 128.
        assert_eq!(expected_vectorscope_bin(128, 128, 128, 256), 128 * 256 + 128);
        assert_eq!(high.bins[128 * 256 + 128], 1);

        // Trailing bytes past width * height pixels (including an
        // incomplete pixel) are ignored, as for the histogram.
        let baseline = vectorscope_from_rgba(&hist_2x2_rgba(), 2, 2, 16);
        let mut extended = hist_2x2_rgba().to_vec();
        extended.extend_from_slice(&[200, 201, 202]);
        assert_eq!(vectorscope_from_rgba(&extended, 2, 2, 16), baseline);
    }

    #[test]
    fn vectorscope_max_bin_is_the_largest_bin() {
        // 2x2: the centre bin holds black + white (2); red/green hold 1.
        let data = vectorscope_from_rgba(&hist_2x2_rgba(), 2, 2, 16).expect("2x2 RGBA buffer");
        assert_eq!(data.max_bin(), 2);

        let hand_built = VectorscopeData { bins: vec![0, 3, 9, 1], grid: 2, total: 13 };
        assert_eq!(hand_built.max_bin(), 9);
        assert_eq!(
            VectorscopeData { bins: vec![0, 0, 0, 0], grid: 2, total: 0 }.max_bin(),
            0
        );
        assert_eq!(VectorscopeData::default().max_bin(), 0);
    }

    #[test]
    fn vectorscope_paint_stride_caps_painted_grid_and_blocks_sum() {
        // Stride 1 at/below the paint cap; 2 above it (<= 256 max grid).
        assert_eq!(vectorscope_paint_stride(16), 1);
        assert_eq!(vectorscope_paint_stride(VECTORSCOPE_MAX_PAINT_GRID), 1);
        assert_eq!(vectorscope_paint_stride(129), 2);
        assert_eq!(vectorscope_paint_stride(VECTORSCOPE_MAX_GRID), 2);

        // Block counts sum their member bins (paint aggregation):
        // bins cr0cb0 = 2, cr0cb1 = 3, cr1cb0 = 4, cr1cb1 = 5 -> block 14.
        let mut data = VectorscopeData { bins: vec![0; 4 * 4], grid: 4, total: 0 };
        data.bins[0] = 2;
        data.bins[1] = 3;
        data.bins[4] = 4;
        data.bins[5] = 5;
        assert_eq!(vectorscope_block_count(&data, 0, 0, 2), 14);
        assert_eq!(vectorscope_block_count(&data, 1, 1, 2), 0);
        data.bins[15] = 7; // cr3cb3: block (1, 1) with stride 2
        assert_eq!(vectorscope_block_count(&data, 1, 1, 2), 7);
    }

    // --- white balance -----------------------------------------------------

    #[test]
    fn white_balance_gains_at_daylight_are_approx_identity() {
        // Tanner Helland at 6500 K (t = 65): RGB ≈ (255, 254.11,
        // 250.04), normalised by green -> ≈ (1.004, 1.0, 0.984).
        let (red, green, blue) = kelvin_to_rgb_gains(6500.0, 0.0);
        for gain in [red, green, blue] {
            assert!((gain - 1.0).abs() <= 0.05, "gain {gain} at 6500 K");
        }
        assert_eq!(green, 1.0, "green is the normaliser at zero tint");
        assert!((red - 1.0035).abs() < 0.001, "red gain {red}");
        assert!((blue - 0.9840).abs() < 0.001, "blue gain {blue}");
    }

    #[test]
    fn white_balance_warm_and_cool_gains_order_channels() {
        // Warm tungsten (3200 K): Helland RGB (255, 183.62, 123.12)
        // -> gains ≈ (1.389, 1.0, 0.671): red boosted, blue cut.
        let (red, green, blue) = kelvin_to_rgb_gains(3200.0, 0.0);
        assert!(red > blue, "warm red {red} must exceed blue {blue}");
        assert!(red > green && blue < green, "warm gains {:?}", (red, green, blue));
        assert!((red - 1.3887).abs() < 0.001, "warm red {red}");
        assert!((blue - 0.6705).abs() < 0.001, "warm blue {blue}");

        // Cool shade daylight (9000 K): Helland RGB ≈ (209.58,
        // 222.86, 255) -> gains ≈ (0.940, 1.0, 1.144).
        let (red, green, blue) = kelvin_to_rgb_gains(9000.0, 0.0);
        assert!(blue > red, "cool blue {blue} must exceed red {red}");
        assert!(blue > green && red < green, "cool gains {:?}", (red, green, blue));
        assert!((red - 0.9404).abs() < 0.001, "cool red {red}");
        assert!((blue - 1.1442).abs() < 0.001, "cool blue {blue}");
    }

    #[test]
    fn white_balance_kelvin_and_tint_clamps_and_sanitizes() {
        // Finite kelvin clamps into 1000..=40000 (identical gains to
        // the bound itself, not merely close ones).
        let at_min = kelvin_to_rgb_gains(WHITE_BALANCE_MIN_KELVIN, 0.0);
        assert_eq!(kelvin_to_rgb_gains(0.0, 0.0), at_min);
        assert_eq!(kelvin_to_rgb_gains(-500.0, 0.0), at_min);
        assert_eq!(kelvin_to_rgb_gains(999.0, 0.0), at_min);
        let at_max = kelvin_to_rgb_gains(WHITE_BALANCE_MAX_KELVIN, 0.0);
        assert_eq!(kelvin_to_rgb_gains(40_001.0, 0.0), at_max);
        assert_eq!(kelvin_to_rgb_gains(1.0e9, 0.0), at_max);
        assert_ne!(at_min, at_max);

        // Non-finite kelvin falls back to 6500 K exactly (whose gains
        // are within 0.05 of identity — see the daylight test).
        let daylight = kelvin_to_rgb_gains(6500.0, 0.0);
        for invalid in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(kelvin_to_rgb_gains(invalid, 0.0), daylight, "{invalid}");
        }

        // Tint model: green *= (1.0 - 0.25 * tint) on the normalised
        // green of 1.0; red/blue are unaffected by tint.
        let neutral = kelvin_to_rgb_gains(6500.0, 0.0);
        let magenta = kelvin_to_rgb_gains(6500.0, 1.0);
        assert_eq!(magenta.1, 0.75);
        let green_shift = kelvin_to_rgb_gains(6500.0, -1.0);
        assert_eq!(green_shift.1, 1.25);
        for shifted in [magenta, green_shift] {
            assert_eq!(shifted.0, neutral.0, "tint must not move red");
            assert_eq!(shifted.2, neutral.2, "tint must not move blue");
        }
        // Out-of-range tint clamps to the ±1 endpoints; non-finite
        // tint is neutral (identical to tint 0.0).
        assert_eq!(kelvin_to_rgb_gains(6500.0, 2.0), magenta);
        assert_eq!(kelvin_to_rgb_gains(6500.0, -5.0), green_shift);
        assert_eq!(kelvin_to_rgb_gains(6500.0, f32::NAN), neutral);
        assert_eq!(kelvin_to_rgb_gains(6500.0, f32::INFINITY), neutral);
        assert_eq!(kelvin_to_rgb_gains(6500.0, f32::NEG_INFINITY), neutral);
    }

    #[test]
    fn white_balance_apply_daylight_is_identity_ish_and_alpha_untouched() {
        // 128 * (1.0035, 1.0, 0.9840) = (128.45, 128, 125.95)
        // -> rounds to (128, 128, 126): identity-ish, alpha kept.
        let mut rgba = [128_u8, 128, 128, 255];
        apply_white_balance(&mut rgba, 6500.0, 0.0);
        assert_eq!(rgba, [128, 128, 126, 255]);

        // Non-finite kelvin takes the same 6500 K path.
        let mut invalid = [128_u8, 128, 128, 7];
        apply_white_balance(&mut invalid, f64::NAN, 0.0);
        assert_eq!(invalid, [128, 128, 126, 7]);
    }

    #[test]
    fn white_balance_apply_warm_boosts_red_tint_shifts_green_and_clamps() {
        // Warm (3200 K): 128 * (1.3887, 1.0, 0.6705) = (177.76, 128,
        // 85.83) -> (178, 128, 86): red boosted, blue cut.
        let mut warm = [128_u8, 128, 128, 255];
        apply_white_balance(&mut warm, 3200.0, 0.0);
        assert_eq!(warm, [178, 128, 86, 255]);

        // Cool (9000 K) is the mirror: 128 * (0.9404, 1.0, 1.1442)
        // = (120.37, 128, 146.46) -> (120, 128, 146).
        let mut cool = [128_u8, 128, 128, 255];
        apply_white_balance(&mut cool, 9000.0, 0.0);
        assert_eq!(cool, [120, 128, 146, 255]);

        // Tint at daylight only moves green: ±1 scales 128 by 0.75
        // (magenta, 96) or 1.25 (green, 160).
        let mut magenta = [128_u8, 128, 128, 255];
        apply_white_balance(&mut magenta, 6500.0, 1.0);
        assert_eq!(magenta, [128, 96, 126, 255]);
        let mut green_shift = [128_u8, 128, 128, 255];
        apply_white_balance(&mut green_shift, 6500.0, -1.0);
        assert_eq!(green_shift, [128, 160, 126, 255]);

        // Saturated channels clamp at 255 (warm red gain 1.3887 on
        // 255 would overflow unclamped); black stays black.
        let mut bright = [255_u8, 255, 255, 200, 0, 0, 0, 0];
        apply_white_balance(&mut bright, 3200.0, 0.0);
        assert_eq!(bright, [255, 255, 171, 200, 0, 0, 0, 0]);

        // A trailing incomplete pixel is untouched; empty is a no-op.
        let mut partial = [128_u8, 128, 128, 255, 10, 20, 30];
        apply_white_balance(&mut partial, 3200.0, 0.0);
        assert_eq!(partial, [178, 128, 86, 255, 10, 20, 30]);
        let mut empty: [u8; 0] = [];
        apply_white_balance(&mut empty, 3200.0, 1.0);
        assert!(empty.is_empty());
    }

    // --- white-balance panel state (T1280) ---------------------------------

    #[test]
    fn white_balance_panel_state_defaults_and_new_are_daylight_neutral() {
        let default = ColorPanelState::default();
        assert_eq!(default.kelvin, 6500.0);
        assert_eq!(default.kelvin, WHITE_BALANCE_DEFAULT_KELVIN);
        assert_eq!(default.tint, 0.0);
        assert_eq!(ColorPanelState::new(), default);
        // Struct-update syntax over Default keeps the neutral fields.
        let warm = ColorPanelState {
            kelvin: 3200.0,
            ..ColorPanelState::default()
        };
        assert_eq!(warm.kelvin, 3200.0);
        assert_eq!(warm.tint, 0.0);
    }

    #[test]
    fn white_balance_reset_restores_daylight_defaults() {
        let mut state = ColorPanelState {
            kelvin: 3200.0,
            tint: -0.75,
            ..ColorPanelState::default()
        };
        reset_white_balance(&mut state);
        assert_eq!(state.kelvin, 6500.0);
        assert_eq!(state.tint, 0.0);
        assert_eq!(state, ColorPanelState::default());

        // Method form agrees, and resetting a neutral state is a no-op.
        let mut state = ColorPanelState {
            kelvin: 9000.0,
            tint: 1.0,
            ..ColorPanelState::default()
        };
        state.reset();
        assert_eq!(state, ColorPanelState::default());
        reset_white_balance(&mut state);
        assert_eq!(state, ColorPanelState::default());
    }

    #[test]
    fn white_balance_panel_state_sanitize_clamps_and_neutralizes() {
        let mut state = ColorPanelState {
            kelvin: 500.0,
            tint: 2.0,
            ..ColorPanelState::default()
        };
        state.sanitize();
        assert_eq!(state.kelvin, WHITE_BALANCE_MIN_KELVIN);
        assert_eq!(state.tint, 1.0);

        let mut state = ColorPanelState {
            kelvin: 1.0e9,
            tint: -5.0,
            ..ColorPanelState::default()
        };
        state.sanitize();
        assert_eq!(state.kelvin, WHITE_BALANCE_MAX_KELVIN);
        assert_eq!(state.tint, -1.0);

        // Non-finite fields fall back to the daylight-neutral defaults.
        for (kelvin, tint) in [
            (f64::NAN, f32::NAN),
            (f64::INFINITY, f32::INFINITY),
            (f64::NEG_INFINITY, f32::NEG_INFINITY),
        ] {
            let mut state = ColorPanelState {
                kelvin,
                tint,
                ..ColorPanelState::default()
            };
            state.sanitize();
            assert_eq!(state, ColorPanelState::default(), "{kelvin}/{tint}");
        }
    }

    #[test]
    fn apply_white_balance_to_frame_delegates_to_apply_white_balance() {
        // Golden values from the apply_white_balance tests above.
        let warm = ColorPanelState {
            kelvin: 3200.0,
            tint: 0.0,
            ..ColorPanelState::default()
        };
        let mut frame = [128_u8, 128, 128, 255];
        apply_white_balance_to_frame(&warm, &mut frame);
        assert_eq!(frame, [178, 128, 86, 255]);

        let magenta = ColorPanelState {
            kelvin: 6500.0,
            tint: 1.0,
            ..ColorPanelState::default()
        };
        let mut frame = [128_u8, 128, 128, 255];
        apply_white_balance_to_frame(&magenta, &mut frame);
        assert_eq!(frame, [128, 96, 126, 255]);

        // The default (daylight-neutral) state is identity-ish.
        let mut frame = [128_u8, 128, 128, 255];
        apply_white_balance_to_frame(&ColorPanelState::default(), &mut frame);
        assert_eq!(frame, [128, 128, 126, 255]);

        // Delegation agrees byte-for-byte with the direct fn on a
        // multi-pixel buffer (alpha and trailing partial pixel kept).
        let state = ColorPanelState {
            kelvin: 9000.0,
            tint: -0.5,
            ..ColorPanelState::default()
        };
        let source: [u8; 11] = [10, 20, 30, 40, 250, 240, 230, 220, 7, 8, 9];
        let mut via_state = source;
        let mut via_fn = source;
        apply_white_balance_to_frame(&state, &mut via_state);
        apply_white_balance(&mut via_fn, state.kelvin, state.tint);
        assert_eq!(via_state, via_fn);
        assert_eq!(via_state[3], 40);
        assert_eq!(via_state[7], 220);
        assert_eq!(&via_state[8..], &source[8..]);
    }

    #[test]
    fn white_balance_is_identity_uses_sanitized_defaults() {
        // Nominal daylight neutral; `-0.0` tint is still `== 0.0`.
        assert!(white_balance_is_identity(6500.0, 0.0));
        assert!(white_balance_is_identity(WHITE_BALANCE_DEFAULT_KELVIN, -0.0));
        // Non-finite inputs sanitize to the neutral defaults.
        assert!(white_balance_is_identity(f64::NAN, f64::NAN));
        assert!(white_balance_is_identity(f64::INFINITY, f64::NEG_INFINITY));
        assert!(white_balance_is_identity(f64::NEG_INFINITY, 0.0));

        // Any real departure — or a clamped endpoint — is not identity.
        assert!(!white_balance_is_identity(3200.0, 0.0));
        assert!(!white_balance_is_identity(9000.0, 0.0));
        assert!(!white_balance_is_identity(6500.0, 1.0));
        assert!(!white_balance_is_identity(6500.0, -0.5));
        assert!(!white_balance_is_identity(500.0, 0.0)); // clamps to 1000 K
        assert!(!white_balance_is_identity(1.0e9, 0.0)); // clamps to 40000 K
        assert!(!white_balance_is_identity(6500.0, 2.0)); // clamps to 1.0
    }

    #[test]
    fn kelvin_label_sanitizes_and_rounds_half_away_from_zero() {
        // (input, expected): nominal/rounding cases first (halves
        // away from zero via f64::round), then sanitization.
        let cases: [(f64, &str); 13] = [
            (6500.0, "6500K"),
            (3200.6, "3201K"),
            (3200.5, "3201K"), // half away from zero
            (3200.4, "3200K"),
            (1000.0, "1000K"),
            (40_000.0, "40000K"),
            (500.0, "1000K"),     // finite clamps to the minimum
            (999.9, "1000K"),     // clamps to 1000 before rounding
            (1.0e9, "40000K"),    // finite clamps to the maximum
            (f64::NAN, "6500K"),  // non-finite falls back to default
            (f64::INFINITY, "6500K"),
            (f64::NEG_INFINITY, "6500K"),
            (4499.6, "4500K"), // label rounds even across the warm cut
        ];
        for (input, expected) in cases {
            assert_eq!(kelvin_label(input), expected, "kelvin {input}");
        }
    }

    #[test]
    fn kelvin_is_warm_uses_sanitized_strict_threshold() {
        // (input, expected): strict `< 4500` on the sanitized,
        // unrounded value (WHITE_BALANCE_WARM_THRESHOLD_KELVIN).
        let cases: [(f64, bool); 11] = [
            (1000.0, true),
            (3200.0, true),
            (4499.9, true),
            (4499.6, true), // warm even though kelvin_label -> "4500K"
            (4500.0, false), // threshold itself is not warm
            (6500.0, false),
            (40_000.0, false),
            (500.0, true), // clamps to 1000 K
            (1.0e9, false), // clamps to 40000 K
            (f64::NAN, false), // sanitizes to 6500 K
            (f64::INFINITY, false),
        ];
        for (input, expected) in cases {
            assert_eq!(kelvin_is_warm(input), expected, "kelvin {input}");
        }
        assert_eq!(
            WHITE_BALANCE_WARM_THRESHOLD_KELVIN, 4500.0,
            "documented UI-convention warm threshold"
        );
    }

    #[test]
    fn apply_white_balance_rgba_identity_is_byte_equal_noop() {
        // Exact-identity shortcut: at sanitized 6500 K / tint 0 the
        // frame is returned `true` and untouched byte-for-byte
        // (unlike standalone apply_white_balance, whose 128 grey
        // becomes (128, 128, 126) there).
        let source: [u8; 8] = [128, 128, 128, 255, 10, 20, 30, 40];
        let mut frame = source;
        assert!(apply_white_balance_rgba(&mut frame, 2, 1, 6500.0, 0.0));
        assert_eq!(frame, source);
        assert_eq!(frame.len(), source.len());

        // Sanitized-to-neutral parameters take the same no-op path.
        let mut frame = source;
        assert!(apply_white_balance_rgba(&mut frame, 2, 1, f64::NAN, f64::NAN));
        assert_eq!(frame, source);
    }

    #[test]
    fn apply_white_balance_rgba_strong_kelvin_shifts_channels() {
        // Low kelvin: red up, blue down (golden values mirror the
        // apply_white_balance tests: 128 grey at 3200 K -> (178, 128, 86)).
        let source: [u8; 8] = [128, 128, 128, 255, 64, 64, 64, 200];
        let mut frame = source;
        assert!(apply_white_balance_rgba(&mut frame, 2, 1, 3200.0, 0.0));
        assert_eq!(frame.len(), source.len());
        assert_ne!(frame, source);
        assert_eq!(frame, [178, 128, 86, 255, 89, 64, 43, 200]);
        assert!(frame[0] > source[0], "red rises at low kelvin");
        assert!(frame[2] < source[2], "blue falls at low kelvin");
        assert_eq!(frame[1], source[1], "green untouched at tint 0");
        assert_eq!(frame[3], source[3], "alpha untouched");
        assert_eq!(frame[7], source[7], "alpha untouched");

        // Non-identity delegation agrees byte-for-byte with the
        // direct f32 core fn on the same buffer/parameters.
        let mut via_core = source;
        apply_white_balance(&mut via_core, 3200.0, 0.0);
        assert_eq!(frame, via_core);

        // `f64` tint is sanitized before narrowing: 2.0 clamps to
        // the f32 tint-1.0 magenta case (128 green -> 96), it does
        // not overflow to infinity/neutral.
        let mut magenta = [128_u8, 128, 128, 255];
        assert!(apply_white_balance_rgba(&mut magenta, 1, 1, 6500.0, 2.0));
        assert_eq!(magenta, [128, 96, 126, 255]);
    }

    #[test]
    fn apply_white_balance_rgba_bad_dims_false_and_untouched() {
        let source: [u8; 8] = [128, 128, 128, 255, 10, 20, 30, 40];

        // Zero dimensions, even with a nominally matching buffer.
        for (width, height) in [(0, 1), (2, 0), (0, 0)] {
            let mut frame = source;
            assert!(!apply_white_balance_rgba(&mut frame, width, height, 3200.0, 0.0));
            assert_eq!(frame, source, "{width}x{height}");
        }

        // Length mismatch, both directions (exact-frame contract).
        let mut short = [128_u8, 128, 128, 255];
        assert!(!apply_white_balance_rgba(&mut short, 2, 1, 3200.0, 0.0));
        assert_eq!(short, [128, 128, 128, 255]);
        let mut long = source;
        assert!(!apply_white_balance_rgba(&mut long, 1, 1, 3200.0, 0.0));
        assert_eq!(long, source);

        // Overflowing dimensions are rejected before any mutation.
        let mut frame = source;
        assert!(!apply_white_balance_rgba(&mut frame, u32::MAX, u32::MAX, 3200.0, 0.0));
        assert_eq!(frame, source);

        // Identity parameters do not rescue bad dimensions: the
        // validation runs first, so this is `false`, not a no-op `true`.
        let mut frame = source;
        assert!(!apply_white_balance_rgba(&mut frame, 0, 1, 6500.0, 0.0));
        assert_eq!(frame, source);
        let mut frame = source;
        assert!(!apply_white_balance_rgba(&mut frame, 2, 2, 6500.0, 0.0));
        assert_eq!(frame, source);
    }

    #[test]
    fn white_balance_section_render_smoke_leaves_in_range_state_unchanged() {
        let ctx = egui::Context::default();
        let mut wb = ColorPanelState::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_white_balance_section(ui, &mut wb);
            });
        });
        assert_eq!(wb, ColorPanelState::default());

        // The combined panel wrapper renders the preset grid and the
        // white-balance section; without input neither state mutates.
        let mut effects = EffectState::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_color_panel_with_white_balance(ui, &mut effects, &mut wb);
            });
        });
        assert_eq!(wb, ColorPanelState::default());
        assert_eq!(effects, EffectState::default());
    }

    // --- combined scopes section -------------------------------------------

    #[test]
    fn scopes_section_render_smoke_with_synthetic_rgba() {
        // The flat-pixel invariance the flat section relies on: the
        // same 2x2 buffer as a 4x1 row counts identically, for both
        // scopes (neither computation has per-row logic).
        let rgba = hist_2x2_rgba();
        assert_eq!(
            histogram_from_rgba(&rgba, 4, 1),
            histogram_from_rgba(&rgba, 2, 2)
        );
        assert_eq!(
            vectorscope_from_rgba(&rgba, 4, 1, SCOPES_VECTORSCOPE_GRID),
            vectorscope_from_rgba(&rgba, 2, 2, SCOPES_VECTORSCOPE_GRID)
        );

        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_scopes_section(ui, &rgba);
                render_scopes_section_with_dimensions(ui, Some(&rgba), 2, 2);
            });
        });
    }

    #[test]
    fn scopes_section_none_empty_and_short_buffers_render_placeholder() {
        let ctx = egui::Context::default();
        let mut effects = EffectState::default();
        let mut wb = ColorPanelState::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                // Every unusable input takes the placeholder path
                // (painting nothing stale) and must not panic.
                render_scopes_section(ui, &[]);
                render_scopes_section(ui, &[1, 2, 3]);
                render_scopes_section_with_dimensions(ui, None, 0, 0);
                render_scopes_section_with_dimensions(ui, Some(&[]), 2, 2);
                render_scopes_section_with_dimensions(ui, Some(&[1, 2, 3]), 2, 2);
                render_color_panel_with_scopes(ui, &mut effects, &mut wb, None);
                render_color_panel_with_scopes_and_dimensions(
                    ui, &mut effects, &mut wb, None, 0, 0,
                );
            });
        });
        // Placeholder rendering alone mutates no panel state.
        assert_eq!(effects, EffectState::default());
        assert_eq!(wb, ColorPanelState::default());
        assert_eq!(SCOPES_VECTORSCOPE_GRID, 64);
        assert_eq!(SCOPES_UNAVAILABLE_LABEL, "Scopes available during preview");
    }

    #[test]
    fn scopes_wrappers_render_smoke_with_frame_leaves_state_unchanged() {
        let ctx = egui::Context::default();
        let rgba = hist_2x2_rgba();
        let mut effects = EffectState::default();
        let mut wb = ColorPanelState::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_color_panel_with_scopes(
                    ui,
                    &mut effects,
                    &mut wb,
                    Some(&rgba),
                );
                render_color_panel_with_scopes_and_dimensions(
                    ui,
                    &mut effects,
                    &mut wb,
                    Some(&rgba),
                    2,
                    2,
                );
            });
        });
        assert_eq!(effects, EffectState::default());
        assert_eq!(wb, ColorPanelState::default());
    }

    // --- scopes cache + downscale (T2356) ----------------------------------

    #[test]
    fn scopes_for_frame_reuses_cache_on_same_key_and_recomputes_on_miss() {
        use std::cell::Cell;
        let calls = Cell::new(0_usize);
        // Marker pair: `total_pixels` records which compute produced
        // the returned histogram, so a hit is distinguishable from a
        // recompute even before counting invocations.
        let marked = |total: u64| {
            let mut hist = hist_2x2();
            hist.total_pixels = total;
            (hist, VectorscopeData::default())
        };
        let mut cache = ScopeCache::default();
        assert!(!cache.is_populated());
        assert_eq!(cache.cached_fingerprint(), None);
        let fp = crate::preview::frame_fingerprint(&hist_2x2_rgba(), 2, 2);

        // Miss: compute runs once and stores under the key.
        {
            let (hist, _scope) = scopes_for_frame(&mut cache, fp, 2, 2, || {
                calls.set(calls.get() + 1);
                Some(marked(111))
            })
            .expect("first compute succeeds");
            assert_eq!(hist.total_pixels, 111);
        }
        assert_eq!(calls.get(), 1);
        assert!(cache.is_populated());
        assert_eq!(cache.cached_fingerprint(), Some(fp));

        // Hit (same fingerprint + dims): cached pair returned, the
        // compute closure is not invoked again.
        {
            let (hist, _scope) = scopes_for_frame(&mut cache, fp, 2, 2, || {
                calls.set(calls.get() + 1);
                Some(marked(222))
            })
            .expect("cache hit");
            assert_eq!(hist.total_pixels, 111, "hit reuses the stored pair");
        }
        assert_eq!(calls.get(), 1, "hit must not recompute");

        // Miss (different fingerprint): recomputes and replaces.
        {
            let (hist, _scope) = scopes_for_frame(&mut cache, fp + 1, 2, 2, || {
                calls.set(calls.get() + 1);
                Some(marked(222))
            })
            .expect("miss computes");
            assert_eq!(hist.total_pixels, 222);
        }
        assert_eq!(calls.get(), 2);

        // Miss (same fingerprint, different dims): keys include dims.
        {
            let (hist, _scope) = scopes_for_frame(&mut cache, fp + 1, 4, 2, || {
                calls.set(calls.get() + 1);
                Some(marked(333))
            })
            .expect("dims miss computes");
            assert_eq!(hist.total_pixels, 333);
        }
        assert_eq!(calls.get(), 3);

        // A failed compute stores nothing and evicts nothing: it
        // recomputes on every attempt, and the previous entry hits.
        for _ in 0..2 {
            assert!(
                scopes_for_frame(&mut cache, 9, 9, 9, || {
                    calls.set(calls.get() + 1);
                    None
                })
                .is_none()
            );
        }
        assert_eq!(calls.get(), 5);
        {
            let (hist, _scope) = scopes_for_frame(&mut cache, fp + 1, 4, 2, || {
                calls.set(calls.get() + 1);
                Some(marked(444))
            })
            .expect("previous entry still cached");
            assert_eq!(hist.total_pixels, 333);
        }
        assert_eq!(calls.get(), 5);

        // Clear drops the entry: the same key computes again.
        cache.clear();
        assert!(!cache.is_populated());
        {
            let (hist, _scope) = scopes_for_frame(&mut cache, fp + 1, 4, 2, || {
                calls.set(calls.get() + 1);
                Some(marked(444))
            })
            .expect("compute after clear");
            assert_eq!(hist.total_pixels, 444);
        }
        assert_eq!(calls.get(), 6);
    }

    #[test]
    fn color_panel_state_equality_ignores_scope_cache() {
        let mut state = ColorPanelState::default();
        state
            .scope_cache
            .store(42, 2, 2, hist_2x2(), VectorscopeData::default());
        assert!(state.scope_cache.is_populated());
        // The cache is transient: populated == pristine for equality.
        assert_eq!(state, ColorPanelState::default());
        let tinted = ColorPanelState {
            tint: 0.5,
            ..ColorPanelState::default()
        };
        assert_ne!(state, tinted);
    }

    #[test]
    fn scopes_downscaled_dimensions_mirror_preview_table() {
        // Same table as `preview.rs`'s T2268 tests (local mirror;
        // the cap itself is the shared preview constant).
        assert_eq!(scopes_downscaled_dimensions(320, 180, 320), (320, 180));
        assert_eq!(scopes_downscaled_dimensions(100, 50, 320), (100, 50));
        assert_eq!(scopes_downscaled_dimensions(0, 100, 320), (0, 100));
        assert_eq!(scopes_downscaled_dimensions(100, 0, 320), (100, 0));
        assert_eq!(scopes_downscaled_dimensions(1920, 1080, 0), (1920, 1080));
        assert_eq!(scopes_downscaled_dimensions(1920, 1080, 320), (320, 180));
        assert_eq!(scopes_downscaled_dimensions(1080, 1920, 320), (180, 320));
        assert_eq!(scopes_downscaled_dimensions(321, 100, 320), (320, 99));
        assert_eq!(scopes_downscaled_dimensions(1, 10000, 320), (1, 320));
        assert_eq!(scopes_downscaled_dimensions(10000, 1, 320), (320, 1));
        assert_eq!(crate::preview::SCOPES_MAX_DIMENSION, 320);
    }

    #[test]
    fn scopes_downscale_nearest_centre_samples_and_copies_verbatim() {
        // 4x4 frame whose R channel encodes the source pixel index.
        let mut rgba = vec![0u8; 4 * 4 * 4];
        for i in 0..16 {
            rgba[i * 4] = i as u8;
            rgba[i * 4 + 3] = 255;
        }
        // Cap 2 -> 2x2; cell centres pick source (1,1),(3,1),(1,3),(3,3).
        let (out, w, h) = scopes_downscale_nearest(&rgba, 4, 4, 2).expect("4x4 downscales");
        assert_eq!((w, h), (2, 2));
        let picked: Vec<u8> = out.iter().skip(3).step_by(4).copied().collect();
        assert_eq!(picked, vec![255, 255, 255, 255], "alpha copied verbatim");
        let reds: Vec<u8> = out.iter().step_by(4).copied().collect();
        assert_eq!(reds, vec![5, 7, 13, 15]);
        // 4x1 to cap 2 -> 2x1 picking source x=1 and x=3.
        let (out, w, h) = scopes_downscale_nearest(&rgba[..16], 4, 1, 2).expect("4x1 downscales");
        assert_eq!((w, h), (2, 1));
        assert_eq!(out, vec![1, 0, 0, 255, 3, 0, 0, 255]);
        // Already within the cap: identity content at original
        // dims, trailing bytes beyond one frame dropped.
        let mut with_tail = rgba.clone();
        with_tail.extend_from_slice(&[9, 9, 9, 9]);
        let (out, w, h) = scopes_downscale_nearest(&with_tail, 4, 4, 320).expect("identity");
        assert_eq!((w, h), (4, 4));
        assert_eq!(out, rgba);
        // Degenerate inputs are rejected.
        assert!(scopes_downscale_nearest(&[], 0, 0, 320).is_none());
        assert!(scopes_downscale_nearest(&[0u8; 16], 0, 2, 320).is_none());
        assert!(scopes_downscale_nearest(&[0u8; 15], 2, 2, 320).is_none(), "short buffer");
        assert!(scopes_downscale_nearest(&[0u8; 16], 2, 2, 0).is_none(), "zero cap");
        assert!(
            scopes_downscale_nearest(&[0u8; 16], u32::MAX, u32::MAX, 320).is_none(),
            "overflowing dims"
        );
    }

    #[test]
    fn scopes_compute_frame_borrows_small_frames_and_downscales_large_ones() {
        // Within the cap: borrowed, exact bytes/dims.
        let small = [7u8; 16];
        let frame = scopes_compute_frame(&small, 2, 2).expect("small frame usable");
        assert!(matches!(frame, ScopesComputeFrame::Borrowed(..)));
        assert_eq!(frame.rgba(), &small);
        assert_eq!((frame.width(), frame.height()), (2, 2));

        // Above the cap: one owned downscale to 320x240; builders
        // over it count sampled pixels (painters normalise, so
        // shapes are unaffected).
        let big = vec![200u8; 640 * 480 * 4];
        let frame = scopes_compute_frame(&big, 640, 480).expect("large frame usable");
        assert!(matches!(frame, ScopesComputeFrame::Owned(..)));
        assert_eq!((frame.width(), frame.height()), (320, 240));
        assert_eq!(frame.rgba().len(), 320 * 240 * 4);
        let (hist, scope) =
            compute_scopes(frame.rgba(), frame.width(), frame.height()).expect("scopes build");
        assert_eq!(hist.total_pixels, 320 * 240);
        assert_eq!(hist.red[200], 320 * 240);
        assert_eq!(scope.total, 320 * 240);
        assert_eq!(scope.grid, SCOPES_VECTORSCOPE_GRID);

        // Degenerate inputs stay `None`.
        assert!(scopes_compute_frame(&[], 0, 0).is_none());
        assert!(scopes_compute_frame(&small[..15], 2, 2).is_none());
        assert!(scopes_compute_frame(&small, u32::MAX, u32::MAX).is_none());
    }

    #[test]
    fn scopes_panel_wrappers_populate_cache_and_placeholder_does_not() {
        let ctx = egui::Context::default();
        let rgba = hist_2x2_rgba();
        let mut effects = EffectState::default();
        let mut wb = ColorPanelState::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                // Twice over the same frame: the second repaint is
                // the cache-hit path (painters still run per call).
                render_color_panel_with_scopes_and_dimensions(
                    ui,
                    &mut effects,
                    &mut wb,
                    Some(&rgba),
                    2,
                    2,
                );
                render_color_panel_with_scopes_and_dimensions(
                    ui,
                    &mut effects,
                    &mut wb,
                    Some(&rgba),
                    2,
                    2,
                );
            });
        });
        assert!(wb.scope_cache.is_populated(), "frame render populates the cache");
        // At/under the cap the compute input is the frame itself,
        // so the key is its full-frame fingerprint.
        assert_eq!(
            wb.scope_cache.cached_fingerprint(),
            Some(crate::preview::frame_fingerprint(&rgba, 2, 2))
        );
        // White-balance equality is unaffected by the populated cache.
        assert_eq!(wb, ColorPanelState::default());

        // Placeholder and short-buffer paths neither populate nor
        // consult the cache.
        let mut wb = ColorPanelState::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_color_panel_with_scopes_and_dimensions(ui, &mut effects, &mut wb, None, 0, 0);
                render_color_panel_with_scopes_and_dimensions(
                    ui,
                    &mut effects,
                    &mut wb,
                    Some(&rgba[..15]),
                    2,
                    2,
                );
            });
        });
        assert!(!wb.scope_cache.is_populated());
    }

    // --- 3D LUT ------------------------------------------------------------

    /// Hand-built pink-tint size-2 LUT (red fastest): red is lifted by
    /// 32 at zero and full at 255, green is halved at its top (255 ->
    /// 128), blue mirrors red's lift. Entries in `(r, g, b)` lattice
    /// order:
    /// `(0,0,0)->(32,0,32)`, `(1,0,0)->(255,0,32)`,
    /// `(0,1,0)->(32,128,32)`, `(1,1,0)->(255,128,32)`,
    /// `(0,0,1)->(32,0,255)`, `(1,0,1)->(255,0,255)`,
    /// `(0,1,1)->(32,128,255)`, `(1,1,1)->(255,128,255)`.
    fn lut3d_pink() -> Lut3d {
        Lut3d::new(
            2,
            vec![
                32, 0, 32, // (0,0,0)
                255, 0, 32, // (1,0,0)
                32, 128, 32, // (0,1,0)
                255, 128, 32, // (1,1,0)
                32, 0, 255, // (0,0,1)
                255, 0, 255, // (1,0,1)
                32, 128, 255, // (0,1,1)
                255, 128, 255, // (1,1,1)
            ],
        )
        .expect("valid pink LUT")
    }

    #[test]
    fn lut3d_new_validates_size_and_length() {
        assert_eq!(LUT3D_MIN_SIZE, 2);
        assert_eq!(LUT3D_MAX_SIZE, 64);
        assert_eq!(Lut3d::new(2, vec![0_u8; 24]).expect("size 2").size, 2);
        assert_eq!(
            Lut3d::new(64, vec![0_u8; 64 * 64 * 64 * 3])
                .expect("size 64")
                .data
                .len(),
            64 * 64 * 64 * 3
        );

        // Size outside 2..=64 errors (checked before any size^3
        // arithmetic, so even usize::MAX errors instead of overflowing).
        for size in [0_usize, 1, 65, usize::MAX] {
            let err = Lut3d::new(size, Vec::new()).unwrap_err();
            assert!(err.contains("size"), "size {size}: {err}");
            assert!(err.contains("2..=64"), "size {size}: {err}");
        }

        // Length must be exactly size^3 * 3 (24 for size 2).
        for len in [0_usize, 23, 25] {
            let err = Lut3d::new(2, vec![0_u8; len]).unwrap_err();
            assert!(err.contains("expected 24"), "len {len}: {err}");
        }
    }

    #[test]
    fn lut3d_identity_size2_is_exact_at_corners_and_arbitrary_pixels() {
        let lut = Lut3d::identity(2);
        assert_eq!(lut.size, 2);
        // Red fastest, then green, then blue.
        assert_eq!(
            lut.data,
            vec![
                0, 0, 0, // (0,0,0)
                255, 0, 0, // (1,0,0)
                0, 255, 0, // (0,1,0)
                255, 255, 0, // (1,1,0)
                0, 0, 255, // (0,0,1)
                255, 0, 255, // (1,0,1)
                0, 255, 255, // (0,1,1)
                255, 255, 255, // (1,1,1)
            ]
        );
        // Every lattice corner round-trips exactly.
        for r in [0_u8, 255] {
            for g in [0_u8, 255] {
                for b in [0_u8, 255] {
                    assert_eq!(lut.sample(r, g, b), [r, g, b], "corner ({r},{g},{b})");
                }
            }
        }
        // Size 2 spans the whole cube, so arbitrary fixed pixels are
        // exact too (identity is linear; trilinear reproduces it).
        for pixel in [
            [12_u8, 34, 56],
            [200, 15, 99],
            [255, 128, 0],
            [1, 2, 3],
            [254, 253, 252],
            [77, 77, 77],
            [90, 180, 30],
            [5, 250, 128],
        ] {
            assert_eq!(
                lut.sample(pixel[0], pixel[1], pixel[2]),
                pixel,
                "pixel {pixel:?}"
            );
        }
    }

    #[test]
    fn lut3d_identity_size16_reproduces_every_lattice_point() {
        // 255 / (16 - 1) = 17 exactly, so lattice inputs are i * 17.
        let lut = Lut3d::identity(16);
        assert_eq!(lut.size, 16);
        assert_eq!(lut.data.len(), 16 * 16 * 16 * 3);
        for bi in 0..16_usize {
            for gi in 0..16_usize {
                for ri in 0..16_usize {
                    let expected = [(ri * 17) as u8, (gi * 17) as u8, (bi * 17) as u8];
                    let entry = ((bi * 16 + gi) * 16 + ri) * 3;
                    assert_eq!(
                        &lut.data[entry..entry + 3],
                        expected.as_slice(),
                        "lattice entry ({ri},{gi},{bi})"
                    );
                    assert_eq!(
                        lut.sample(expected[0], expected[1], expected[2]),
                        expected,
                        "lattice point ({ri},{gi},{bi})"
                    );
                }
            }
        }
    }

    #[test]
    #[should_panic(expected = "outside supported range")]
    fn lut3d_identity_rejects_out_of_range_sizes() {
        let _ = Lut3d::identity(65);
    }

    #[test]
    fn lut3d_pink_tint_sample_and_apply_are_hand_computed() {
        let lut = lut3d_pink();
        // Lattice corners are exact.
        assert_eq!(lut.sample(0, 0, 0), [32, 0, 32]);
        assert_eq!(lut.sample(255, 0, 0), [255, 0, 32]);
        assert_eq!(lut.sample(0, 255, 0), [32, 128, 32]);
        assert_eq!(lut.sample(255, 255, 0), [255, 128, 32]);
        assert_eq!(lut.sample(255, 255, 255), [255, 128, 255]);
        // Midpoint grey: t = 128/255 ~= 0.50196 per axis.
        //   R' = B' = 32 + (255 - 32) * t ~= 143.94 -> 144
        //   G'        = 128 * t          ~=  64.25 ->  64
        assert_eq!(lut.sample(128, 128, 128), [144, 64, 144]);

        // Yellow goes salmon-pink, black lifts to (32, 0, 32), the grey
        // blends as above; alpha is untouched and the trailing
        // incomplete pixel (3 bytes) is left alone.
        let mut rgba = vec![
            255_u8, 255, 0, 200, // yellow, alpha 200
            0, 0, 0, 0, // black, alpha 0
            128, 128, 128, 255, // mid grey
            10, 20, 30, // trailing incomplete pixel
        ];
        lut.apply(&mut rgba);
        assert_eq!(
            rgba,
            vec![
                255, 128, 32, 200,
                32, 0, 32, 0,
                144, 64, 144, 255,
                10, 20, 30,
            ]
        );

        let mut empty: Vec<u8> = Vec::new();
        lut.apply(&mut empty);
        assert!(empty.is_empty());
    }

    #[test]
    fn lut3d_sample_of_malformed_hand_built_value_is_identity_not_panic() {
        // Only reachable through the public fields (the constructors
        // enforce the invariant): sampling falls back to identity.
        let bad_size = Lut3d { size: 0, data: Vec::new() };
        assert_eq!(bad_size.sample(12, 34, 56), [12, 34, 56]);
        let short_data = Lut3d { size: 2, data: vec![1, 2, 3] };
        assert_eq!(short_data.sample(200, 15, 99), [200, 15, 99]);
    }

    #[test]
    fn lut3d_from_cube_text_golden_size2() {
        // File order is red fastest; conversions are round(v * 255):
        // 0.5 -> 128 (127.5 rounds half away from zero), 0.25 -> 64.
        let text = r#"
# tiny golden cube
TITLE "pink tiny"
LUT_3D_SIZE 2 # trailing comment
DOMAIN_MIN 0.0 0.0 0.0
DOMAIN_MAX 1.0 1.0 1.0

0.0 0.0 0.0
1.0	0.5 0.0 # inline comment
0.0 1.0 0.0
1.0 1.0 0.25
0.0 0.0 1.0
1.0 0.0 1.0
0.0 1.0 1.0
1.0 1.0 1.0
"#;
        let lut = Lut3d::from_cube_text(text).expect("golden cube");
        assert_eq!(lut.size, 2);
        assert_eq!(
            lut.data,
            vec![
                0, 0, 0, // (0,0,0)
                255, 128, 0, // (1,0,0): 0.5 green -> 128
                0, 255, 0, // (0,1,0)
                255, 255, 64, // (1,1,0): 0.25 blue -> 64
                0, 0, 255, // (0,0,1)
                255, 0, 255, // (1,0,1)
                0, 255, 255, // (0,1,1)
                255, 255, 255, // (1,1,1)
            ]
        );
        // Ordering is red fastest: second entry answers red input.
        assert_eq!(lut.sample(255, 0, 0), [255, 128, 0]);
        assert_eq!(lut.sample(0, 255, 0), [0, 255, 0]);
        assert_eq!(lut.sample(0, 0, 255), [0, 0, 255]);
        assert_eq!(lut.sample(255, 255, 255), [255, 255, 255]);
    }

    #[test]
    fn lut3d_from_cube_text_rejects_missing_size_wrong_count_and_bad_domain() {
        // Missing LUT_3D_SIZE (with or without data).
        let err = Lut3d::from_cube_text("0.0 0.0 0.0\n1.0 1.0 1.0\n").unwrap_err();
        assert!(err.contains("missing LUT_3D_SIZE"), "{err}");
        let err = Lut3d::from_cube_text("# only a comment\n").unwrap_err();
        assert!(err.contains("missing LUT_3D_SIZE"), "{err}");
        let err = Lut3d::from_cube_text("").unwrap_err();
        assert!(err.contains("missing LUT_3D_SIZE"), "{err}");

        // Wrong count: 7 and 9 triples for a size-2 LUT (expects 8).
        for triples in [7_usize, 9] {
            let text = format!("LUT_3D_SIZE 2\n{}", "0.0 0.0 0.0\n".repeat(triples));
            let err = Lut3d::from_cube_text(&text).unwrap_err();
            assert!(err.contains("expected 8 triples"), "{triples}: {err}");
            assert!(err.contains(&format!("found {triples}")), "{triples}: {err}");
        }

        // Non-default domain is rejected, not silently ignored.
        let text = format!(
            "LUT_3D_SIZE 2\nDOMAIN_MAX 1.0 1.0 0.5\n{}",
            "0.0 0.0 0.0\n".repeat(8)
        );
        let err = Lut3d::from_cube_text(&text).unwrap_err();
        assert!(err.contains("DOMAIN_MAX"), "{err}");
        assert!(err.contains("unsupported"), "{err}");
        let text = format!(
            "LUT_3D_SIZE 2\nDOMAIN_MIN 0.1 0.0 0.0\n{}",
            "0.0 0.0 0.0\n".repeat(8)
        );
        let err = Lut3d::from_cube_text(&text).unwrap_err();
        assert!(err.contains("DOMAIN_MIN"), "{err}");

        // Out-of-range and malformed data values, and a short triple.
        let out_of_range = format!("LUT_3D_SIZE 2\n0.0 0.0 1.5\n{}", "0.0 0.0 0.0\n".repeat(7));
        let err = Lut3d::from_cube_text(&out_of_range).unwrap_err();
        assert!(err.contains("outside"), "{err}");

        let short_triple = format!("LUT_3D_SIZE 2\n0.0 0.0\n{}", "0.0 0.0 0.0\n".repeat(7));
        let err = Lut3d::from_cube_text(&short_triple).unwrap_err();
        assert!(err.contains("triple"), "{err}");

        let not_a_number = format!("LUT_3D_SIZE 2\n0.0 nope 0.0\n{}", "0.0 0.0 0.0\n".repeat(7));
        let err = Lut3d::from_cube_text(&not_a_number).unwrap_err();
        assert!(err.contains("invalid"), "{err}");

        // Size header itself: out of range and duplicated.
        let err = Lut3d::from_cube_text("LUT_3D_SIZE 65\n").unwrap_err();
        assert!(err.contains("LUT_3D_SIZE 65"), "{err}");
        let err = Lut3d::from_cube_text("LUT_3D_SIZE 2\nLUT_3D_SIZE 2\n").unwrap_err();
        assert!(err.contains("duplicate"), "{err}");
    }

    // --- 3D LUT file loading (T1410) ---------------------------------------

    /// Unique temp directory for the T1410 file-loader tests (pid +
    /// wall-clock nanos, so parallel tests never share a path).
    fn lut_file_temp_dir(tag: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "openreel-color-t1410-{tag}-{}-{nanos}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir for LUT file test");
        dir
    }

    /// Golden size-2 cube (red fastest) shared by the file-loader
    /// tests; conversions are `round(v * 255)` exactly as in
    /// `lut3d_from_cube_text_golden_size2` (`0.5 -> 128`, `0.25 -> 64`).
    fn lut_file_golden_cube_text() -> &'static str {
        r#"
LUT_3D_SIZE 2
0.0 0.0 0.0
1.0 0.5 0.0
0.0 1.0 0.0
1.0 1.0 0.25
0.0 0.0 1.0
1.0 0.0 1.0
0.0 1.0 1.0
1.0 1.0 1.0
"#
    }

    #[test]
    fn lut_file_is_cube_extension_table() {
        for (path, expected) in [
            ("look.cube", true),
            ("look.CUBE", true),
            ("look.Cube", true),
            ("look.cUbE", true),
            ("archive.tar.cube", true),
            ("some/dir/look.cube", true),
            ("look.txt", false),
            ("look.cub", false),
            ("look.cubes", false),
            ("look.cube.txt", false),
            ("look", false),
            ("cube", false),
            ("some.cube/look", false),
            ("some.cube/look.txt", false),
            ("", false),
        ] {
            assert_eq!(
                lut_file_is_cube(std::path::Path::new(path)),
                expected,
                "path {path:?}"
            );
        }
    }

    #[test]
    fn load_lut_from_cube_file_golden_size2_roundtrip_sample_exact() {
        let dir = lut_file_temp_dir("golden");
        let path = dir.join("golden.cube");
        let text = lut_file_golden_cube_text();
        std::fs::write(&path, text).expect("write golden cube");

        let lut = load_lut_from_cube_file(&path).expect("load golden cube from file");
        // Round-trip: loading the file is parsing the same text.
        assert_eq!(lut, Lut3d::from_cube_text(text).expect("parse golden text"));
        assert_eq!(lut.size, 2);
        assert_eq!(
            lut.data,
            vec![
                0, 0, 0, // (0,0,0)
                255, 128, 0, // (1,0,0): 0.5 green -> 128
                0, 255, 0, // (0,1,0)
                255, 255, 64, // (1,1,0): 0.25 blue -> 64
                0, 0, 255, // (0,0,1)
                255, 0, 255, // (1,0,1)
                0, 255, 255, // (0,1,1)
                255, 255, 255, // (1,1,1)
            ]
        );
        // Lattice corners sample exactly (red fastest: second entry
        // answers the red input, third the green, fifth the blue).
        assert_eq!(lut.sample(0, 0, 0), [0, 0, 0]);
        assert_eq!(lut.sample(255, 0, 0), [255, 128, 0]);
        assert_eq!(lut.sample(0, 255, 0), [0, 255, 0]);
        assert_eq!(lut.sample(255, 255, 0), [255, 255, 64]);
        assert_eq!(lut.sample(0, 0, 255), [0, 0, 255]);
        assert_eq!(lut.sample(255, 255, 255), [255, 255, 255]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_lut_from_cube_file_missing_file_is_err() {
        let dir = lut_file_temp_dir("missing");
        let path = dir.join("no-such-look.cube");
        assert!(!path.exists());

        let err = load_lut_from_cube_file(&path).unwrap_err();
        assert!(err.contains("failed to read LUT file"), "{err}");
        assert!(err.contains(&path.display().to_string()), "{err}");

        // The factored cap form reports a missing file the same way.
        let err = load_lut_from_cube_file_with_cap(&path, 1024).unwrap_err();
        assert!(err.contains("failed to read LUT file"), "{err}");
        assert!(err.contains(&path.display().to_string()), "{err}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_lut_from_cube_file_with_cap_rejects_over_cap_and_accepts_exact_cap() {
        assert_eq!(MAX_LUT_FILE_BYTES, 64 * 1024 * 1024);
        let dir = lut_file_temp_dir("oversize");
        let path = dir.join("golden.cube");
        let text = lut_file_golden_cube_text();
        std::fs::write(&path, text).expect("write golden cube");
        let len = text.len() as u64;

        // One byte over the cap: `Err` before parsing, naming the
        // actual cap and the path (no >64 MiB fixture needed).
        let err = load_lut_from_cube_file_with_cap(&path, len - 1).unwrap_err();
        assert!(err.contains("exceeds"), "{err}");
        assert!(err.contains(&format!("{}-byte cap", len - 1)), "{err}");
        assert!(err.contains(&path.display().to_string()), "{err}");

        // Exactly at the cap is accepted, as is the default-capped
        // public wrapper on the same file.
        assert_eq!(
            load_lut_from_cube_file_with_cap(&path, len)
                .expect("exactly at cap")
                .size,
            2
        );
        assert_eq!(load_lut_from_cube_file(&path).expect("default cap").size, 2);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_lut_from_cube_file_invalid_utf8_is_err() {
        // `.cube` is text: invalid UTF-8 is a strict `Err`, never
        // lossy-replaced and then parsed.
        let dir = lut_file_temp_dir("invalid-utf8");
        let path = dir.join("bad.cube");
        std::fs::write(&path, [0xff_u8, 0xfe, 0x41]).expect("write invalid cube");

        let err = load_lut_from_cube_file(&path).unwrap_err();
        assert!(err.contains("UTF-8"), "{err}");
        assert!(err.contains(&path.display().to_string()), "{err}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    // --- LUT picker hosting (T1744) ------------------------------------------

    #[test]
    fn lut_picker_default_is_empty_inactive_at_full_intensity() {
        assert_eq!(LUT_PICKER_MIN_INTENSITY, 0.0);
        assert_eq!(LUT_PICKER_MAX_INTENSITY, 1.0);
        assert_eq!(LUT_PICKER_DEFAULT_INTENSITY, 1.0);
        assert_eq!(LUT_PICKER_NO_SELECTION_LABEL, "No LUT selected");

        let state = LutPickerState::default();
        assert_eq!(state.selected_path, None);
        assert_eq!(state.lut, None);
        assert_eq!(state.error, None);
        assert_eq!(state.intensity, 1.0);
        assert_eq!(state.sanitized_intensity(), 1.0);
        assert!(!state.is_active());
        assert_eq!(LutPickerState::new(), state);
    }

    #[test]
    fn lut_picker_loads_temp_cube_fixture_via_set_selected_path() {
        // Minimal valid .cube per Lut3d::from_cube_text: a size-2
        // header plus exactly 8 triples in 0.0..=1.0 (default domain).
        let dir = lut_file_temp_dir("picker-golden");
        let path = dir.join("golden.cube");
        let text = lut_file_golden_cube_text();
        std::fs::write(&path, text).expect("write golden cube");

        // Free-function form: records the path and loads immediately.
        let mut state = LutPickerState::default();
        set_selected_path(&mut state, path.clone()).expect("load golden cube");
        assert_eq!(state.selected_path, Some(path.clone()));
        assert_eq!(state.error, None);
        assert_eq!(state.intensity, 1.0);
        assert!(state.is_active());
        let lut = state.lut.clone().expect("loaded LUT");
        assert_eq!(lut, Lut3d::from_cube_text(text).expect("parse golden text"));
        assert_eq!(lut.size, 2);
        assert_eq!(lut.sample(255, 0, 0), [255, 128, 0]); // 0.5 green -> 128
        assert_eq!(lut.sample(255, 255, 0), [255, 255, 64]); // 0.25 blue -> 64
        assert_eq!(lut.sample(255, 255, 255), [255, 255, 255]);

        // Method form, and load_selected alone on a hand-set path,
        // land on the same loaded LUT.
        let mut via_method = LutPickerState::default();
        via_method
            .set_selected_path(path.clone())
            .expect("load via method");
        assert_eq!(via_method, state);

        let mut via_load = LutPickerState {
            selected_path: Some(path),
            ..LutPickerState::default()
        };
        via_load.load_selected().expect("load_selected");
        assert_eq!(via_load.lut, Some(lut));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lut_picker_failed_load_clears_lut_sets_error_and_keeps_path() {
        let dir = lut_file_temp_dir("picker-bad");
        let good_path = dir.join("golden.cube");
        std::fs::write(&good_path, lut_file_golden_cube_text()).expect("write golden cube");

        let mut state = LutPickerState::default();
        state
            .set_selected_path(good_path)
            .expect("load golden cube");
        assert!(state.is_active());
        state.intensity = 0.5;

        // Bad (missing) path: Err returned, error stored identically,
        // previous LUT cleared (no stale fallback), attempted path
        // and intensity kept.
        let bad_path = dir.join("no-such-look.cube");
        assert!(!bad_path.exists());
        let err = set_selected_path(&mut state, bad_path.clone()).unwrap_err();
        assert!(err.contains("failed to read LUT file"), "{err}");
        assert!(err.contains(&bad_path.display().to_string()), "{err}");
        assert_eq!(state.error.as_deref(), Some(err.as_str()));
        assert_eq!(state.lut, None);
        assert_eq!(state.selected_path, Some(bad_path));
        assert_eq!(state.intensity, 0.5);
        assert!(!state.is_active());

        // Parse failure (valid file, wrong triple count) takes the
        // same path, with the parser's wording propagated unchanged.
        let short_path = dir.join("short.cube");
        std::fs::write(&short_path, "LUT_3D_SIZE 2\n0.0 0.0 0.0\n").expect("write short cube");
        let err = state.set_selected_path(short_path).unwrap_err();
        assert!(err.contains("expected 8 triples"), "{err}");
        assert_eq!(state.error.as_deref(), Some(err.as_str()));
        assert_eq!(state.lut, None);
        assert!(!state.is_active());

        // No path selected at all.
        let mut empty = LutPickerState::default();
        let err = empty.load_selected().unwrap_err();
        assert!(err.contains("no LUT file selected"), "{err}");
        assert_eq!(empty.error.as_deref(), Some(err.as_str()));
        assert_eq!(empty.lut, None);
        assert!(!empty.is_active());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lut_picker_clear_resets_to_default() {
        let mut state = LutPickerState {
            selected_path: Some(std::path::PathBuf::from("look.cube")),
            lut: Some(lut3d_pink()),
            intensity: 0.25,
            error: Some("boom".to_string()),
        };
        assert!(state.is_active());
        state.clear();
        assert_eq!(state, LutPickerState::default());
        assert!(!state.is_active());

        // Clearing an already-default state is a no-op.
        state.clear();
        assert_eq!(state, LutPickerState::default());
    }

    #[test]
    fn lut_picker_intensity_sanitizes_clamp_and_non_finite() {
        for (input, expected) in [
            (-0.5_f32, 0.0_f32),
            (0.0, 0.0),
            (0.25, 0.25),
            (1.0, 1.0),
            (2.0, 1.0),
            (f32::NAN, 1.0),
            (f32::INFINITY, 1.0),
            (f32::NEG_INFINITY, 1.0),
        ] {
            let mut state = LutPickerState {
                intensity: input,
                ..LutPickerState::default()
            };
            // The sanitized read never mutates...
            assert_eq!(state.sanitized_intensity(), expected, "input {input}");
            assert_eq!(
                state.intensity.to_bits(),
                input.to_bits(),
                "input {input}"
            );
            // ...while sanitize() rewrites the field.
            state.sanitize();
            assert_eq!(state.intensity, expected, "input {input}");
        }

        // is_active reads the sanitized intensity.
        let mut state = LutPickerState {
            lut: Some(lut3d_pink()),
            ..LutPickerState::default()
        };
        for (intensity, expected) in [
            (0.0_f32, false),
            (-1.0, false),
            (0.25, true),
            (1.0, true),
            (2.0, true),
            (f32::NAN, true), // sanitizes to the 1.0 default
        ] {
            state.intensity = intensity;
            assert_eq!(state.is_active(), expected, "intensity {intensity}");
        }
        // A loaded LUT is required however high the intensity.
        state.lut = None;
        state.intensity = 1.0;
        assert!(!state.is_active());
    }

    #[test]
    fn lut_intensity_percent_and_label_format_sanitized_values() {
        // Non-finite inputs sanitize to the 1.0 default (T1744), so
        // NaN/inf/-inf all label as "100%" (pinned actual behaviour).
        for (input, expected) in [
            (0.0_f32, "0%"),
            (0.25, "25%"),
            (0.5, "50%"),
            (1.0, "100%"),
            (-0.5, "0%"),
            (2.0, "100%"),
            (f32::NAN, "100%"),
            (f32::INFINITY, "100%"),
            (f32::NEG_INFINITY, "100%"),
        ] {
            assert_eq!(lut_intensity_percent(input), expected, "input {input}");
            let state = LutPickerState {
                intensity: input,
                ..LutPickerState::default()
            };
            assert_eq!(lut_intensity_label(&state), expected, "input {input}");
            // The label reads the sanitized intensity without mutating.
            assert_eq!(
                state.intensity.to_bits(),
                input.to_bits(),
                "input {input}"
            );
        }
        assert_eq!(lut_intensity_label(&LutPickerState::default()), "100%");
    }

    #[test]
    fn lut_picker_apply_intensity_zero_is_identity_and_endpoints_blend() {
        let source: Vec<u8> = vec![
            0, 0, 0, 255, // black -> pink (32, 0, 32)
            255, 255, 0, 200, // yellow -> pink (255, 128, 32)
            10, 20, 30, // trailing incomplete pixel
        ];
        let pink = lut3d_pink();
        let mut full = source.clone();
        pink.apply(&mut full);
        assert_eq!(
            full,
            vec![32, 0, 32, 255, 255, 128, 32, 200, 10, 20, 30]
        );
        // Midpoint: round((original + sampled) / 2) per channel:
        // black -> (16, 0, 16); yellow green (255 + 128)/2 = 191.5 -> 192.
        let half: Vec<u8> = vec![16, 0, 16, 255, 255, 192, 16, 200, 10, 20, 30];

        for (intensity, expected) in [
            (-1.0_f32, &source),
            (0.0, &source),
            (0.5, &half),
            (1.0, &full),
            (2.0, &full),
            (f32::NAN, &full), // sanitizes to the 1.0 default
        ] {
            let state = LutPickerState {
                lut: Some(pink.clone()),
                intensity,
                ..LutPickerState::default()
            };
            let mut frame = source.clone();
            apply_lut_with_intensity(&state, &mut frame);
            assert_eq!(&frame, expected, "intensity {intensity}");
            // The method spellings agree byte-for-byte.
            let mut via_method = source.clone();
            state.apply_to_rgba(&mut via_method);
            assert_eq!(&via_method, expected, "method, intensity {intensity}");
            let mut via_alias = source.clone();
            state.apply_lut_with_intensity(&mut via_alias);
            assert_eq!(&via_alias, expected, "alias, intensity {intensity}");
        }

        // No LUT loaded: a no-op at any intensity; empty is a no-op.
        let state = LutPickerState {
            intensity: 1.0,
            ..LutPickerState::default()
        };
        let mut frame = source.clone();
        apply_lut_with_intensity(&state, &mut frame);
        assert_eq!(frame, source);
        let mut empty: Vec<u8> = Vec::new();
        apply_lut_with_intensity(&state, &mut empty);
        assert!(empty.is_empty());
    }

    #[test]
    fn lut_picker_blended_lut_endpoints_midpoint_and_size_mismatch() {
        let base = Lut3d::identity(2);
        let pink = lut3d_pink();

        // No LUT picked: the base lattice, unchanged (either spelling).
        let empty = LutPickerState::default();
        assert_eq!(empty.blended_lut(&base), Some(base.clone()));
        assert_eq!(empty.blended_grade(&base), Some(base.clone()));

        for (intensity, expected) in [(0.0_f32, base.clone()), (1.0, pink.clone())] {
            let state = LutPickerState {
                lut: Some(pink.clone()),
                intensity,
                ..LutPickerState::default()
            };
            assert_eq!(
                state.blended_lut(&base),
                Some(expected),
                "intensity {intensity}"
            );
            assert_eq!(state.blended_grade(&base), state.blended_lut(&base));
        }

        // Midpoint, entry by entry: round((identity + pink) / 2).
        let state = LutPickerState {
            lut: Some(pink.clone()),
            intensity: 0.5,
            ..LutPickerState::default()
        };
        let blended = state.blended_lut(&base).expect("same-size blend");
        assert_eq!(blended.size, 2);
        assert_eq!(
            blended.data,
            vec![
                16, 0, 16, // (0,0,0)
                255, 0, 16, // (1,0,0)
                16, 192, 16, // (0,1,0): (255 + 128) / 2 = 191.5 -> 192
                255, 192, 16, // (1,1,0)
                16, 0, 255, // (0,0,1)
                255, 0, 255, // (1,0,1)
                16, 192, 255, // (0,1,1)
                255, 192, 255, // (1,1,1)
            ]
        );
        assert_eq!(state.blended_grade(&base), Some(blended));

        // Interior intensity against a different-size base: no
        // resampling is invented, so None...
        let base3 = Lut3d::identity(3);
        assert_eq!(state.blended_lut(&base3), None);
        assert_eq!(state.blended_grade(&base3), None);
        // ...while the endpoints still short-circuit to their lattice.
        let at_zero = LutPickerState {
            intensity: 0.0,
            ..state.clone()
        };
        assert_eq!(at_zero.blended_lut(&base3), Some(base3.clone()));
        let at_one = LutPickerState {
            intensity: 1.0,
            ..state
        };
        assert_eq!(at_one.blended_lut(&base3), Some(pink));
    }

    #[test]
    fn lut_picker_section_render_smoke_sanitizes_and_preserves_state() {
        let ctx = egui::Context::default();
        let mut state = LutPickerState::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_lut_picker_section(ui, &mut state);
            });
        });
        assert_eq!(state, LutPickerState::default());

        // Loaded LUT + out-of-range intensity + stored error: with no
        // input events the Clear button is not clicked, the error and
        // selection survive rendering, and intensity sanitizes to 1.0.
        let mut loaded = LutPickerState {
            selected_path: Some(std::path::PathBuf::from("look.cube")),
            lut: Some(lut3d_pink()),
            intensity: 2.0,
            error: Some("boom".to_string()),
        };
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_lut_picker_section(ui, &mut loaded);
            });
        });
        assert_eq!(loaded.intensity, 1.0);
        assert_eq!(loaded.error.as_deref(), Some("boom"));
        assert_eq!(
            loaded.selected_path,
            Some(std::path::PathBuf::from("look.cube"))
        );
        assert_eq!(loaded.lut, Some(lut3d_pink()));
        assert!(loaded.is_active());
    }

    // --- combined color-grade pipeline (T1337) -----------------------------

    #[test]
    fn lut3d_is_identity_true_only_for_the_exact_identity_lattice() {
        for size in [2_usize, 3, 16] {
            assert!(Lut3d::identity(size).is_identity(), "identity({size})");
        }
        // A hand-built clone of the identity data is identity too.
        let cloned = Lut3d::new(2, Lut3d::identity(2).data.clone()).expect("identity data");
        assert!(cloned.is_identity());

        // One flipped byte at either end breaks identity.
        let mut first_flipped = Lut3d::identity(2);
        first_flipped.data[0] = 1;
        assert!(!first_flipped.is_identity());
        let mut last_flipped = Lut3d::identity(2);
        let last = last_flipped.data.len() - 1;
        last_flipped.data[last] = 254;
        assert!(!last_flipped.is_identity());
    }

    #[test]
    fn lut3d_is_identity_false_for_non_identity_and_malformed() {
        assert!(!lut3d_pink().is_identity());
        assert!(!Lut3d::new(2, vec![0_u8; 24]).expect("valid size").is_identity());

        // Malformed hand-built values are false, never a panic from
        // `Lut3d::identity(size)` on an out-of-range size.
        for malformed in [
            Lut3d { size: 0, data: Vec::new() },
            Lut3d { size: 1, data: vec![0, 0, 0] },
            Lut3d { size: 2, data: vec![1, 2, 3] },
            Lut3d { size: 2, data: Vec::new() },
            Lut3d { size: 65, data: Vec::new() },
            Lut3d { size: usize::MAX, data: Vec::new() },
        ] {
            assert!(!malformed.is_identity(), "size {}", malformed.size);
        }
    }

    #[test]
    fn color_grade_none_lut_matches_apply_white_balance_byte_for_byte() {
        // Non-nominal-neutral parameters only: the exact 6500 K / tint
        // 0.0 + None case is the documented identity shortcut (next
        // test), where the pipeline is an exact no-op instead.
        let source: [u8; 19] = [
            128, 128, 128, 255, 10, 20, 30, 40, 250, 240, 230, 220, 0, 255, 1, 0, 7, 8, 9,
        ];
        for (kelvin, tint) in [
            (3200.0, 0.0),
            (9000.0, -0.5),
            (6500.0, 1.0),
            (500.0, 0.0),
            (f64::NAN, 0.5),
            (40_000.0, -1.0),
        ] {
            let mut via_grade = source;
            let mut via_wb = source;
            apply_color_grade(&mut via_grade, kelvin, tint, None);
            apply_white_balance(&mut via_wb, kelvin, tint);
            assert_eq!(via_grade, via_wb, "kelvin {kelvin}, tint {tint}");
            // Alpha and the trailing incomplete pixel are untouched.
            assert_eq!(via_grade[3], source[3]);
            assert_eq!(&via_grade[16..], &source[16..]);
        }
    }

    #[test]
    fn color_grade_default_white_balance_without_lut_is_exact_identity_clone() {
        // Standalone apply_white_balance at 6500 K / 0 would turn the
        // 128 grey into [128, 128, 126, ..]; the pipeline's nominal
        // identity shortcut must leave every byte exactly as cloned.
        let source: [u8; 15] = [
            128, 128, 128, 255, 10, 20, 30, 40, 0, 255, 128, 0, 9, 9, 9,
        ];
        let identity2 = Lut3d::identity(2);
        let identity16 = Lut3d::identity(16);
        for (kelvin, tint, lut) in [
            (6500.0, 0.0, None),
            (6500.0, 0.0, Some(&identity2)),
            (6500.0, 0.0, Some(&identity16)),
            (f64::NAN, f32::NAN, None),
            (f64::INFINITY, f32::INFINITY, Some(&identity2)),
        ] {
            let mut frame = source;
            apply_color_grade(&mut frame, kelvin, tint, lut);
            assert_eq!(frame, source, "kelvin {kelvin}, tint {tint}");
        }

        let mut empty: Vec<u8> = Vec::new();
        apply_color_grade(&mut empty, 3200.0, 0.5, Some(&identity2));
        apply_color_grade(&mut empty, 6500.0, 0.0, None);
        assert!(empty.is_empty());
    }

    #[test]
    fn color_grade_pipeline_is_white_balance_then_lut_oracle() {
        // WB first then LUT equals the sequential composition by the
        // existing functions (the oracle), byte for byte.
        let lut = lut3d_pink();
        let source: [u8; 19] = [
            128, 128, 128, 255, 255, 255, 0, 200, 0, 0, 0, 0, 12, 34, 56, 78, 10, 20, 30,
        ];
        let mut expected = source;
        apply_white_balance(&mut expected, 3200.0, 0.0);
        lut.apply(&mut expected);

        let mut actual = source;
        apply_color_grade(&mut actual, 3200.0, 0.0, Some(&lut));
        assert_eq!(actual, expected);

        // The documented order matters: LUT-then-WB differs (first
        // pixel: pink(128 grey) = (144, 64, 144), warmed to
        // (200, 64, 97), not the pipeline's (188, 64, 107)).
        let mut reversed = source;
        lut.apply(&mut reversed);
        apply_white_balance(&mut reversed, 3200.0, 0.0);
        assert_ne!(actual, reversed);
        assert_eq!(&actual[0..3], &[188, 64, 107]);

        // Alpha and the trailing incomplete pixel survive both stages.
        for index in [3_usize, 7, 11, 15] {
            assert_eq!(actual[index], source[index], "alpha at {index}");
        }
        assert_eq!(&actual[16..], &source[16..]);
    }

    #[test]
    fn color_grade_hard_coded_wb_then_pink_lut_byte_case() {
        // Hand-computed in two stages for the first/subject pixel:
        //   WB 3200 K / tint 0 on 128 grey -> (178, 128, 86)
        //     (128 * (1.3887, 1.0, 0.6705) rounded; see the
        //     apply_white_balance golden test).
        //   Pink size-2 LUT at (178, 128, 86), with
        //   tr = 178/255, tg = 128/255, tb = 86/255:
        //     R = 32 + (255 - 32) * tr ~= 187.66 -> 188
        //     G = 128 * tg             ~=  64.25 ->  64
        //     B = 32 + (255 - 32) * tb ~= 107.21 -> 107
        // Alpha is untouched.
        let lut = lut3d_pink();
        let mut frame = [128_u8, 128, 128, 255];
        apply_color_grade(&mut frame, 3200.0, 0.0, Some(&lut));
        assert_eq!(frame, [188, 64, 107, 255]);

        // The hard-coded bytes are also the sequential oracle's.
        let mut oracle = [128_u8, 128, 128, 255];
        apply_white_balance(&mut oracle, 3200.0, 0.0);
        lut.apply(&mut oracle);
        assert_eq!(frame, oracle);
    }

    #[test]
    fn grade_is_identity_cases_agree_with_apply_color_grade_noop() {
        let identity2 = Lut3d::identity(2);
        let identity16 = Lut3d::identity(16);
        let pink = lut3d_pink();
        let malformed = Lut3d { size: 0, data: Vec::new() };
        let short = Lut3d { size: 2, data: vec![1, 2, 3] };

        let cases: [(f64, f32, Option<&Lut3d>, bool); 14] = [
            (6500.0, 0.0, None, true),
            (f64::NAN, f32::NAN, None, true),
            (f64::NEG_INFINITY, f32::INFINITY, None, true),
            (6500.0, -0.0, None, true),
            (6500.0, 0.0, Some(&identity2), true),
            (6500.0, 0.0, Some(&identity16), true),
            (3200.0, 0.0, None, false),
            (9000.0, 0.0, None, false),
            (6499.9, 0.0, None, false),
            (6500.1, 0.0, None, false),
            (500.0, 0.0, None, false),
            (6500.0, 0.5, None, false),
            (6500.0, 0.0, Some(&pink), false),
            (6500.0, 0.0, Some(&malformed), false),
        ];
        // (6500, 0, short) is malformed-false too, checked separately
        // so the table above stays within its declared length.
        assert!(!grade_is_identity(6500.0, 0.0, Some(&short)));
        assert!(!grade_is_identity(3200.0, 0.0, Some(&identity2)));

        let source: [u8; 11] = [128, 128, 128, 255, 10, 20, 30, 40, 1, 2, 3];
        for &(kelvin, tint, lut, expected) in &cases {
            assert_eq!(
                grade_is_identity(kelvin, tint, lut),
                expected,
                "kelvin {kelvin}, tint {tint}"
            );
            if expected {
                let mut frame = source;
                apply_color_grade(&mut frame, kelvin, tint, lut);
                assert_eq!(frame, source, "identity case {kelvin}/{tint} must be a no-op");
            }
        }
    }

    // --- partial colour grade: wheels / HSL / curves (T1668) -------------

    #[test]
    fn color_wheels_default_is_identity_and_sanitizes() {
        let wheels = ColorWheels::default();
        assert_eq!(wheels.lift, [0.0, 0.0, 0.0]);
        assert_eq!(wheels.gamma, [1.0, 1.0, 1.0]);
        assert_eq!(wheels.gain, [1.0, 1.0, 1.0]);
        assert_eq!(ColorWheels::new(), wheels);
        assert!(wheels.is_identity());

        let mut wild = ColorWheels {
            lift: [5.0, -5.0, f32::NAN],
            gamma: [100.0, 0.0, f32::INFINITY],
            gain: [5.0, -1.0, f32::NAN],
        };
        wild.sanitize();
        assert_eq!(wild.lift, [1.0, -1.0, 0.0]);
        assert_eq!(wild.gamma, [4.0, 0.25, 1.0]);
        assert_eq!(wild.gain, [2.0, 0.0, 1.0]);
        assert!(!wild.is_identity());
    }

    #[test]
    fn wheels_filter_chain_identity_is_none() {
        assert_eq!(wheels_filter_chain(&ColorWheels::default()), None);
        // Non-finite fields sanitize to neutral, so still identity.
        let non_finite = ColorWheels {
            lift: [f32::NAN, f32::INFINITY, f32::NEG_INFINITY],
            gamma: [f32::NAN, f32::NAN, f32::NAN],
            gain: [f32::INFINITY, f32::NAN, f32::NEG_INFINITY],
        };
        assert_eq!(wheels_filter_chain(&non_finite), None);
        // -0.0 lift is neutral too.
        let negative_zero = ColorWheels { lift: [-0.0, 0.0, -0.0], ..ColorWheels::default() };
        assert_eq!(wheels_filter_chain(&negative_zero), None);
    }

    #[test]
    fn wheels_filter_chain_exact_hand_cases() {
        // Lift only: shadows rs/gs/bs.
        let lift_only = ColorWheels { lift: [0.1, 0.0, -0.2], ..ColorWheels::default() };
        assert_eq!(
            wheels_filter_chain(&lift_only).as_deref(),
            Some("colorbalance=rs=0.1:bs=-0.2")
        );
        // Gain only: highlights offset gain - 1.
        let gain_only = ColorWheels { gain: [1.5, 1.0, 0.5], ..ColorWheels::default() };
        assert_eq!(
            wheels_filter_chain(&gain_only).as_deref(),
            Some("colorbalance=rh=0.5:bh=-0.5")
        );
        // Gamma only: mids offset 0.5^gamma - 0.5 (2 -> -0.25, 1 -> 0,
        // 0.5 -> 0.2071).
        let gamma_only = ColorWheels { gamma: [2.0, 1.0, 0.5], ..ColorWheels::default() };
        assert_eq!(
            wheels_filter_chain(&gamma_only).as_deref(),
            Some("colorbalance=rm=-0.25:bm=0.2071")
        );
        // Combined: shadows, then mids, then highlights.
        let combined = ColorWheels {
            lift: [0.1, 0.0, -0.2],
            gamma: [2.0, 1.0, 0.5],
            gain: [1.5, 1.0, 0.5],
        };
        assert_eq!(
            wheels_filter_chain(&combined).as_deref(),
            Some("colorbalance=rs=0.1:bs=-0.2:rm=-0.25:bm=0.2071:rh=0.5:bh=-0.5")
        );
    }

    #[test]
    fn wheels_filter_chain_sanitizes_out_of_range_values() {
        // Lift clamps to +-1, gamma clamps to 4 (mids 0.5^4 - 0.5 =
        // -0.4375), gain clamps to 2 (highlight offset 1).
        let wild = ColorWheels {
            lift: [5.0, -5.0, 0.0],
            gamma: [100.0, 1.0, 1.0],
            gain: [5.0, 1.0, 1.0],
        };
        assert_eq!(
            wheels_filter_chain(&wild).as_deref(),
            Some("colorbalance=rs=1:gs=-1:rm=-0.4375:rh=1")
        );
        // The builder does not mutate its input.
        assert_eq!(wild.lift, [5.0, -5.0, 0.0]);
        assert_eq!(wild.gamma, [100.0, 1.0, 1.0]);
        assert_eq!(wild.gain, [5.0, 1.0, 1.0]);
    }

    #[test]
    fn hsl_adjustment_default_is_identity_and_sanitizes() {
        let adjustment = HslAdjustment::default();
        assert_eq!(adjustment.hue_shift_deg, 0.0);
        assert_eq!(adjustment.saturation, 0.0);
        assert_eq!(adjustment.lightness, 0.0);
        assert_eq!(HslAdjustment::new(), adjustment);
        assert!(adjustment.is_identity());

        let mut wild = HslAdjustment {
            hue_shift_deg: 400.0,
            saturation: 5.0,
            lightness: -5.0,
        };
        wild.sanitize();
        assert_eq!(wild.hue_shift_deg, 180.0);
        assert_eq!(wild.saturation, 1.0);
        assert_eq!(wild.lightness, -1.0);
        assert!(!wild.is_identity());

        let mut non_finite = HslAdjustment {
            hue_shift_deg: f64::NAN,
            saturation: f64::INFINITY,
            lightness: f64::NEG_INFINITY,
        };
        non_finite.sanitize();
        assert_eq!(non_finite, HslAdjustment::default());
    }

    #[test]
    fn hsl_filter_chain_identity_is_none() {
        assert_eq!(hsl_filter_chain(&HslAdjustment::default()), None);
        let non_finite = HslAdjustment {
            hue_shift_deg: f64::NAN,
            saturation: f64::INFINITY,
            lightness: f64::NAN,
        };
        assert_eq!(hsl_filter_chain(&non_finite), None);
    }

    #[test]
    fn hsl_filter_chain_exact_hand_cases() {
        // Hue only.
        let hue_only = HslAdjustment { hue_shift_deg: 30.0, ..HslAdjustment::default() };
        assert_eq!(hsl_filter_chain(&hue_only).as_deref(), Some("hue=h=30"));
        // Saturation only: eq multiplier 1 + 0.25.
        let saturation_only =
            HslAdjustment { saturation: 0.25, ..HslAdjustment::default() };
        assert_eq!(
            hsl_filter_chain(&saturation_only).as_deref(),
            Some("eq=saturation=1.25")
        );
        // Lightness only: eq brightness offset.
        let lightness_only =
            HslAdjustment { lightness: -0.1, ..HslAdjustment::default() };
        assert_eq!(
            hsl_filter_chain(&lightness_only).as_deref(),
            Some("eq=brightness=-0.1")
        );
        // Combined ordering: hue first, then eq brightness, then
        // eq saturation.
        let combined = HslAdjustment {
            hue_shift_deg: -45.0,
            saturation: 0.5,
            lightness: 0.1,
        };
        assert_eq!(
            hsl_filter_chain(&combined).as_deref(),
            Some("hue=h=-45,eq=brightness=0.1:saturation=1.5")
        );
        // Greyscale saturation offset -1 -> eq saturation 0.
        let greyscale = HslAdjustment { saturation: -1.0, ..HslAdjustment::default() };
        assert_eq!(
            hsl_filter_chain(&greyscale).as_deref(),
            Some("eq=saturation=0")
        );
    }

    #[test]
    fn hsl_filter_chain_sanitizes_out_of_range_values() {
        let wild = HslAdjustment {
            hue_shift_deg: 400.0,
            saturation: 5.0,
            lightness: -5.0,
        };
        assert_eq!(
            hsl_filter_chain(&wild).as_deref(),
            Some("hue=h=180,eq=brightness=-1:saturation=2")
        );
        // The builder does not mutate its input.
        assert_eq!(wild.hue_shift_deg, 400.0);
        assert_eq!(wild.saturation, 5.0);
        assert_eq!(wild.lightness, -5.0);
    }

    #[test]
    fn curves_filter_chain_identity_and_short_lists_are_none() {
        assert_eq!(curves_filter_chain(&[]), None);
        assert_eq!(curves_filter_chain(&[(0.5, 0.25)]), None);
        assert_eq!(curves_filter_chain(&[(0.0, 0.0), (1.0, 1.0)]), None);
        assert_eq!(
            curves_filter_chain(&[(0.0, 0.0), (0.5, 0.5), (1.0, 1.0)]),
            None
        );
        // Unsorted diagonal (standard endpoints supplied) is still
        // identity.
        assert_eq!(
            curves_filter_chain(&[(1.0, 1.0), (0.25, 0.25), (0.0, 0.0)]),
            None
        );
        // Two diagonal interior points: missing endpoints inserted
        // at (0, 0) / (1, 1), still the identity line.
        assert_eq!(curves_filter_chain(&[(0.2, 0.2), (0.8, 0.8)]), None);
    }

    #[test]
    fn curves_filter_chain_exact_hand_case() {
        assert_eq!(
            curves_filter_chain(&[(0.0, 0.0), (0.5, 0.25), (1.0, 1.0)]).as_deref(),
            Some("curves=r='0/0 0.5/0.25 1/1'")
        );
        assert_eq!(
            curves_filter_chain(&[(0.0, 0.0), (0.25, 0.5), (0.5, 0.5), (1.0, 1.0)])
                .as_deref(),
            Some("curves=r='0/0 0.25/0.5 0.5/0.5 1/1'")
        );
    }

    #[test]
    fn curves_sanitize_sorts_clamps_preserves_endpoint_y_and_dedupes() {
        // Unsorted, out-of-range interior coordinates clamp;
        // supplied endpoints (0, 0.9) / (1, 0.1) are preserved
        // (T2645; previously forced to (0, 0) / (1, 1)).
        let points = [(0.75, 1.5), (0.25, -0.5), (0.0, 0.9), (1.0, 0.1)];
        assert_eq!(
            sanitize_curve_points(&points),
            vec![(0.0, 0.9), (0.25, 0.0), (0.75, 1.0), (1.0, 0.1)]
        );
        assert_eq!(
            curves_filter_chain(&points).as_deref(),
            Some("curves=r='0/0.9 0.25/0 0.75/1 1/0.1'")
        );
        // Missing endpoints are inserted at (0, 0) / (1, 1), exactly
        // as before.
        assert_eq!(
            sanitize_curve_points(&[(0.5, 0.25), (0.25, 0.5)]),
            vec![(0.0, 0.0), (0.25, 0.5), (0.5, 0.25), (1.0, 1.0)]
        );
        // One supplied endpoint is preserved, the other inserted.
        assert_eq!(
            sanitize_curve_points(&[(0.0, 0.3), (0.5, 0.4)]),
            vec![(0.0, 0.3), (0.5, 0.4), (1.0, 1.0)]
        );
        assert_eq!(
            sanitize_curve_points(&[(0.5, 0.4), (1.0, 0.7)]),
            vec![(0.0, 0.0), (0.5, 0.4), (1.0, 0.7)]
        );
        // Supplied endpoint y clamps (rather than resetting to the
        // identity default) when finite but out of range.
        assert_eq!(
            sanitize_curve_points(&[(0.0, 2.0), (0.5, 0.5), (1.0, -1.0)]),
            vec![(0.0, 1.0), (0.5, 0.5), (1.0, 0.0)]
        );
        // Duplicate x keeps the lowest y (sort by x then y),
        // endpoints included.
        assert_eq!(
            curves_filter_chain(&[(0.0, 0.0), (0.5, 0.75), (0.5, 0.25), (1.0, 1.0)])
                .as_deref(),
            Some("curves=r='0/0 0.5/0.25 1/1'")
        );
        assert_eq!(
            sanitize_curve_points(&[
                (0.0, 0.9),
                (0.0, 0.2),
                (0.5, 0.5),
                (1.0, 0.8),
                (1.0, 0.3)
            ]),
            vec![(0.0, 0.2), (0.5, 0.5), (1.0, 0.3)]
        );
        // Non-finite coordinates fall back to 0 — except a supplied
        // right endpoint's y, which falls back to 1. A NaN x becomes
        // x = 0, so its finite y is a preserved start endpoint.
        assert_eq!(
            sanitize_curve_points(&[(f64::NAN, 0.5), (0.5, f64::INFINITY)]),
            vec![(0.0, 0.5), (0.5, 0.0), (1.0, 1.0)]
        );
        assert_eq!(
            sanitize_curve_points(&[(0.0, f64::NAN), (0.5, 0.25), (1.0, f64::INFINITY)]),
            vec![(0.0, 0.0), (0.5, 0.25), (1.0, 1.0)]
        );
        // Fewer than two points: clamped/sorted, no inserted endpoints.
        assert_eq!(sanitize_curve_points(&[(2.0, -1.0)]), vec![(1.0, 0.0)]);
        assert_eq!(sanitize_curve_points(&[]), Vec::<(f64, f64)>::new());
        // The builder does not mutate its input slice.
        assert_eq!(points, [(0.75, 1.5), (0.25, -0.5), (0.0, 0.9), (1.0, 0.1)]);
    }

    #[test]
    fn curves_endpoint_y_preserved_through_sanitize_lut_sample_and_filter_chain() {
        // T2645 web parity: supplied endpoint y survives sanitize,
        // is sampled at x = 0 / 1 by the preview LUT builder, and
        // is emitted verbatim by the ffmpeg curves chain.
        let points = [(0.0, 0.2), (0.5, 0.25), (1.0, 0.8)];
        let cleaned = sanitize_curve_points(&points);
        assert_eq!(cleaned, vec![(0.0, 0.2), (0.5, 0.25), (1.0, 0.8)]);
        assert_eq!(sample_curve_points(&cleaned, 0.0), 0.2);
        assert_eq!(sample_curve_points(&cleaned, 1.0), 0.8);
        let lut = build_color_grade_curve_lut(&points);
        assert_eq!(lut[0], 51);
        assert_eq!(lut[255], 204);
        assert_eq!(
            curves_filter_chain(&points).as_deref(),
            Some("curves=r='0/0.2 0.5/0.25 1/0.8'")
        );
        // Endpoint-only departure from the diagonal is active, not
        // identity (it sanitized to identity before T2645).
        assert_eq!(
            curves_filter_chain(&[(0.0, 0.2), (1.0, 0.8)]).as_deref(),
            Some("curves=r='0/0.2 1/0.8'")
        );
        // Missing endpoints still insert the identity defaults in
        // the LUT (entry 0 -> 0, entry 255 -> 255).
        let inserted = build_color_grade_curve_lut(&[(0.5, 0.25), (0.25, 0.5)]);
        assert_eq!(inserted[0], 0);
        assert_eq!(inserted[255], 255);
        // ColorGradeState::sanitize preserves endpoint y too (the
        // hosted-panel path), and such a grade is not identity.
        let mut grade = ColorGradeState {
            curves_points: points.to_vec(),
            ..ColorGradeState::default()
        };
        grade.sanitize();
        assert_eq!(grade.curves_points, vec![(0.0, 0.2), (0.5, 0.25), (1.0, 0.8)]);
        assert!(!grade.is_identity());
        // Preview apply honors both endpoints on the red channel
        // only; green/blue/alpha untouched by the curves stage.
        let mut frame = [0_u8, 10, 20, 255, 255, 30, 40, 128];
        assert!(apply_color_grade_rgba(&mut frame, 2, 1, &grade));
        assert_eq!(frame, [51, 10, 20, 255, 204, 30, 40, 128]);
    }

    #[test]
    fn color_grade_state_default_sanitize_reset_and_identity() {
        let mut grade = ColorGradeState::default();
        assert_eq!(grade.wheels, ColorWheels::default());
        assert_eq!(grade.hsl, HslAdjustment::default());
        assert_eq!(grade.curves_points, vec![(0.0, 0.0), (1.0, 1.0)]);
        assert_eq!(ColorGradeState::new(), grade);
        assert!(grade.is_identity());
        assert_eq!(color_grade_filter_chain(&grade), None);

        grade.wheels.lift = [5.0, 0.0, 0.0];
        grade.hsl.hue_shift_deg = 400.0;
        grade.curves_points = vec![(0.75, 1.5), (0.25, -0.5)];
        grade.sanitize();
        assert_eq!(grade.wheels.lift, [1.0, 0.0, 0.0]);
        assert_eq!(grade.hsl.hue_shift_deg, 180.0);
        assert_eq!(
            grade.curves_points,
            vec![(0.0, 0.0), (0.25, 0.0), (0.75, 1.0), (1.0, 1.0)]
        );
        assert!(!grade.is_identity());

        grade.reset();
        assert_eq!(grade, ColorGradeState::default());
        assert!(grade.is_identity());
    }

    #[test]
    fn color_grade_filter_chain_joins_wheels_hsl_curves_in_order() {
        let grade = ColorGradeState {
            wheels: ColorWheels { lift: [0.1, 0.0, 0.0], ..ColorWheels::default() },
            hsl: HslAdjustment { hue_shift_deg: 30.0, ..HslAdjustment::default() },
            curves_points: vec![(0.0, 0.0), (0.5, 0.25), (1.0, 1.0)],
        };
        assert_eq!(
            color_grade_filter_chain(&grade).as_deref(),
            Some("colorbalance=rs=0.1,hue=h=30,curves=r='0/0 0.5/0.25 1/1'")
        );
        // A grade with only a curves change emits only the curves part.
        let curves_only = ColorGradeState {
            curves_points: vec![(0.0, 0.0), (0.5, 0.25), (1.0, 1.0)],
            ..ColorGradeState::default()
        };
        assert_eq!(
            color_grade_filter_chain(&curves_only).as_deref(),
            Some("curves=r='0/0 0.5/0.25 1/1'")
        );
        assert!(!curves_only.is_identity());
    }

    #[test]
    fn apply_color_grade_rgba_identity_is_byte_equal_noop() {
        // Default grade: `true` and byte-for-byte untouched.
        let source: [u8; 8] = [128, 128, 128, 255, 10, 20, 30, 40];
        let mut frame = source;
        assert!(apply_color_grade_rgba(&mut frame, 2, 1, &ColorGradeState::default()));
        assert_eq!(frame, source);

        // Sanitized-to-neutral state takes the same no-op path:
        // non-finite wheel/HSL fields fall back to neutral and an
        // all-diagonal curve list is chain-identity.
        let sanitized_neutral = ColorGradeState {
            wheels: ColorWheels {
                lift: [f32::NAN, f32::INFINITY, f32::NEG_INFINITY],
                gamma: [f32::NAN; 3],
                gain: [f32::INFINITY; 3],
            },
            hsl: HslAdjustment {
                hue_shift_deg: f64::NAN,
                saturation: f64::INFINITY,
                lightness: f64::NEG_INFINITY,
            },
            curves_points: vec![(0.0, 0.0), (0.5, 0.5), (1.0, 1.0)],
        };
        assert!(sanitized_neutral.is_identity());
        let mut frame = source;
        assert!(apply_color_grade_rgba(&mut frame, 2, 1, &sanitized_neutral));
        assert_eq!(frame, source);

        // The caller's state is never mutated (sanitization is on a
        // clone): an out-of-range lift still applies clamped (black
        // lifts) but the state keeps its original values.
        let mut wild = ColorGradeState::default();
        wild.wheels.lift = [5.0, 0.0, 0.0];
        let mut black = [0_u8, 0, 0, 255];
        assert!(apply_color_grade_rgba(&mut black, 1, 1, &wild));
        assert!(black[0] > 0, "clamped lift still shifts black");
        assert_eq!(wild.wheels.lift, [5.0, 0.0, 0.0], "state not mutated");
    }

    #[test]
    fn apply_color_grade_rgba_lift_only_shifts_blacks() {
        // `colorbalance` shadow offsets weighted by ffmpeg's
        // `l = max + min` rule: at black (l = 0) the shadow weight
        // is the full 0.7 scale, so lift 0.2/0.1 land as 36/18;
        // at white (l = 2) the shadow weight is 0, so whites are
        // untouched by a lift-only grade. Alpha never moves.
        let grade = ColorGradeState {
            wheels: ColorWheels { lift: [0.2, 0.1, 0.0], ..ColorWheels::default() },
            ..ColorGradeState::default()
        };
        let mut frame = [0_u8, 0, 0, 255, 255, 255, 255, 200];
        assert!(apply_color_grade_rgba(&mut frame, 2, 1, &grade));
        assert_eq!(frame, [36, 18, 0, 255, 255, 255, 255, 200]);
    }

    #[test]
    fn apply_color_grade_rgba_gain_scales_whites() {
        // Gain acts through the emitted highlight offset
        // (`gain - 1`) at ffmpeg's 0.7 highlight weight: at full
        // white (l = 2, weight 0.7) red gain 0.5 moves 255 by
        // -0.5 * 0.7 to 166 (the builder's white anchor: a white
        // highlight moves by exactly the offset, scaled by the
        // filter's tonal weight), and a 128 grey (l ~= 1.0, same
        // weight) drops to 39. Untouched channels stay put.
        let grade = ColorGradeState {
            wheels: ColorWheels { gain: [0.5, 1.0, 1.0], ..ColorWheels::default() },
            ..ColorGradeState::default()
        };
        let mut frame = [255_u8, 255, 255, 255, 128, 128, 128, 90];
        assert!(apply_color_grade_rgba(&mut frame, 2, 1, &grade));
        assert_eq!(frame, [166, 255, 255, 255, 39, 128, 128, 90]);
    }

    #[test]
    fn apply_color_grade_rgba_gamma_midtone_direction() {
        // Gamma follows the native builder, not the web shader's
        // reciprocal pow: the emitted mids offset is
        // `0.5^gamma - 0.5`, so gamma 2 adds -0.25 (x0.7 mids
        // weight at a 64 grey, l ~= 0.502) and darkens 64 -> 19,
        // while gamma 0.5 adds +0.2071 and brightens 64 -> 101.
        // (Anchors from `wheels_filter_chain_exact_hand_cases`:
        // gamma 2 -> rm=-0.25, gamma 0.5 -> bm=0.2071.)
        let source = [64_u8, 64, 64, 255];
        let mut darkens = source;
        let grade2 = ColorGradeState {
            wheels: ColorWheels { gamma: [2.0, 2.0, 2.0], ..ColorWheels::default() },
            ..ColorGradeState::default()
        };
        assert!(apply_color_grade_rgba(&mut darkens, 1, 1, &grade2));
        assert_eq!(darkens, [19, 19, 19, 255]);
        assert!(darkens[0] < source[0], "gamma > 1 lowers midtones");

        let mut brightens = source;
        let grade_half = ColorGradeState {
            wheels: ColorWheels { gamma: [0.5, 0.5, 0.5], ..ColorWheels::default() },
            ..ColorGradeState::default()
        };
        assert!(apply_color_grade_rgba(&mut brightens, 1, 1, &grade_half));
        assert_eq!(brightens, [101, 101, 101, 255]);
        assert!(brightens[0] > source[0], "gamma < 1 raises midtones");
    }

    #[test]
    fn apply_color_grade_rgba_curves_diagonal_and_s_curve_red_only() {
        // Identity diagonal: chain-identity, so the frame is
        // returned `true` and unchanged.
        let source: [u8; 8] = [64, 64, 64, 255, 191, 128, 7, 80];
        let diagonal = ColorGradeState {
            curves_points: vec![(0.0, 0.0), (0.5, 0.5), (1.0, 1.0)],
            ..ColorGradeState::default()
        };
        let mut frame = source;
        assert!(apply_color_grade_rgba(&mut frame, 2, 1, &diagonal));
        assert_eq!(frame, source);

        // S-curve through (0.25, 0.05) / (0.75, 0.95), piecewise-
        // linear LUT: 64 -> 13 (pulled down), 191 -> 242 (pushed
        // up), endpoints fixed. The curve stage mirrors the
        // chain's `curves=r=` exactly, so green/blue are unchanged
        // by it (documented red-only asymmetry vs the web master
        // curve) and alpha never moves.
        let s_curve = ColorGradeState {
            curves_points: vec![(0.0, 0.0), (0.25, 0.05), (0.75, 0.95), (1.0, 1.0)],
            ..ColorGradeState::default()
        };
        let mut frame = [
            0_u8, 10, 20, 255, //
            64, 64, 64, 255, //
            191, 191, 191, 255, //
            255, 30, 40, 128,
        ];
        assert!(apply_color_grade_rgba(&mut frame, 4, 1, &s_curve));
        assert_eq!(
            frame,
            [
                0, 10, 20, 255, //
                13, 64, 64, 255, //
                242, 191, 191, 255, //
                255, 30, 40, 128,
            ]
        );
    }

    #[test]
    fn apply_color_grade_rgba_hsl_saturation_zero_factor_is_grayscale() {
        // Chain semantics: `eq` saturation factor is
        // `1 + saturation`, so the offset -1.0 (factor 0) collapses
        // every channel onto the Rec.709 luma
        // (0.2126*200 + 0.7152*100 + 0.0722*50 = 117.65 -> 118).
        let grade = ColorGradeState {
            hsl: HslAdjustment { saturation: -1.0, ..HslAdjustment::default() },
            ..ColorGradeState::default()
        };
        let mut frame = [200_u8, 100, 50, 255];
        assert!(apply_color_grade_rgba(&mut frame, 1, 1, &grade));
        assert_eq!(frame, [118, 118, 118, 255]);

        // Lightness is the `eq` brightness offset added to every
        // channel: +0.25 on a 100 grey -> 100 + 63.75 -> 164.
        let grade = ColorGradeState {
            hsl: HslAdjustment { lightness: 0.25, ..HslAdjustment::default() },
            ..ColorGradeState::default()
        };
        let mut frame = [100_u8, 100, 100, 255];
        assert!(apply_color_grade_rgba(&mut frame, 1, 1, &grade));
        assert_eq!(frame, [164, 164, 164, 255]);

        // Hue is the chain's leading `hue=h=` segment, as an HSL
        // hue shift: +120 degrees rotates pure red to pure green.
        let grade = ColorGradeState {
            hsl: HslAdjustment { hue_shift_deg: 120.0, ..HslAdjustment::default() },
            ..ColorGradeState::default()
        };
        let mut frame = [255_u8, 0, 0, 255];
        assert!(apply_color_grade_rgba(&mut frame, 1, 1, &grade));
        assert_eq!(frame, [0, 255, 0, 255]);
    }

    #[test]
    fn apply_color_grade_rgba_bad_dims_false_and_untouched() {
        // Mirror of the white-balance contract: validation runs
        // before the identity shortcut, so bad dimensions are
        // `false` (never a no-op `true`) and nothing mutates.
        let grade = ColorGradeState {
            wheels: ColorWheels { lift: [0.2, 0.0, 0.0], ..ColorWheels::default() },
            ..ColorGradeState::default()
        };
        let source: [u8; 8] = [128, 128, 128, 255, 10, 20, 30, 40];

        for (width, height) in [(0, 1), (2, 0), (0, 0)] {
            let mut frame = source;
            assert!(!apply_color_grade_rgba(&mut frame, width, height, &grade));
            assert_eq!(frame, source, "{width}x{height}");
        }

        // Length mismatch, both directions (exact-frame contract).
        let mut short = [128_u8, 128, 128, 255];
        assert!(!apply_color_grade_rgba(&mut short, 2, 1, &grade));
        assert_eq!(short, [128, 128, 128, 255]);
        let mut long = source;
        assert!(!apply_color_grade_rgba(&mut long, 1, 1, &grade));
        assert_eq!(long, source);

        // Overflowing dimensions are rejected before any mutation.
        let mut frame = source;
        assert!(!apply_color_grade_rgba(&mut frame, u32::MAX, u32::MAX, &grade));
        assert_eq!(frame, source);

        // Identity grade does not rescue bad dimensions.
        let mut frame = source;
        assert!(!apply_color_grade_rgba(
            &mut frame,
            2,
            2,
            &ColorGradeState::default()
        ));
        assert_eq!(frame, source);
    }

    #[test]
    fn color_grade_section_render_smoke_leaves_in_range_state_unchanged() {
        let ctx = egui::Context::default();
        let mut grade = ColorGradeState::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_color_grade_section(ui, &mut grade);
            });
        });
        assert_eq!(grade, ColorGradeState::default());

        // In-range custom state: rendering alone (no input events)
        // leaves the wheels/HSL untouched and only sanitizes the
        // curves list into canonical (sorted) form — with supplied
        // endpoint y preserved (T2645), so the section's trailing
        // sanitize does not snap editor endpoint-y edits back.
        let mut custom = ColorGradeState {
            wheels: ColorWheels { lift: [0.1, 0.0, 0.0], ..ColorWheels::default() },
            hsl: HslAdjustment { hue_shift_deg: 10.0, ..HslAdjustment::default() },
            curves_points: vec![(1.0, 0.8), (0.5, 0.25), (0.0, 0.2)],
        };
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_color_grade_section(ui, &mut custom);
            });
        });
        assert_eq!(custom.wheels.lift, [0.1, 0.0, 0.0]);
        assert_eq!(custom.hsl.hue_shift_deg, 10.0);
        assert_eq!(custom.curves_points, vec![(0.0, 0.2), (0.5, 0.25), (1.0, 0.8)]);
        assert_eq!(CURVE_POINT_EDITING_LABEL, "Curve point editing coming soon");
    }

    // --- curves point editor (T2622) -------------------------------------

    #[test]
    fn curves_editor_normalize_points_table() {
        type NormalizeCase = (Vec<(f64, f64)>, Vec<(f64, f64)>);
        let cases: Vec<NormalizeCase> = vec![
            (vec![], vec![(0.0, 0.0), (1.0, 1.0)]),
            (vec![(0.5, 0.25)], vec![(0.0, 0.0), (0.5, 0.25), (1.0, 1.0)]),
            (vec![(0.0, 0.3)], vec![(0.0, 0.3), (1.0, 1.0)]),
            (vec![(1.0, 0.7)], vec![(0.0, 0.0), (1.0, 0.7)]),
            (
                vec![(1.0, 0.8), (0.5, 0.25), (0.0, 0.2)],
                vec![(0.0, 0.2), (0.5, 0.25), (1.0, 0.8)],
            ),
            (
                vec![(0.5, 0.75), (0.5, 0.25)],
                vec![(0.0, 0.0), (0.5, 0.25), (1.0, 1.0)],
            ),
            (
                vec![(0.8, 0.8), (0.2, 0.2)],
                vec![(0.0, 0.0), (0.2, 0.2), (0.8, 0.8), (1.0, 1.0)],
            ),
            (
                vec![(2.0, -1.0), (f64::NAN, f64::INFINITY), (0.5, 0.5)],
                vec![(0.0, 0.0), (0.5, 0.5), (1.0, 0.0)],
            ),
            (vec![(0.0, 0.0), (1.0, 1.0)], vec![(0.0, 0.0), (1.0, 1.0)]),
        ];
        for (input, expected) in cases {
            assert_eq!(
                curves_editor_normalize_points(&input),
                expected,
                "input: {input:?}"
            );
        }
        assert_eq!(CURVES_EDITOR_MIN_POINT_GAP, 0.01);
        assert_eq!(CURVES_EDITOR_HIT_RADIUS, 12.0);
    }

    #[test]
    fn curves_editor_hit_test_table() {
        let points = [Pos2::new(10.0, 10.0), Pos2::new(50.0, 50.0), Pos2::new(90.0, 10.0)];
        let cases: Vec<(Pos2, f32, Option<usize>)> = vec![
            (Pos2::new(50.0, 55.0), 12.0, Some(1)),
            (Pos2::new(12.0, 10.0), 12.0, Some(0)),
            (Pos2::new(22.0, 10.0), 12.0, Some(0)),
            (Pos2::new(30.0, 30.0), 12.0, None),
            (Pos2::new(50.0, 50.0), 0.0, Some(1)),
            (Pos2::new(50.0, 51.0), 0.0, None),
            (Pos2::new(50.0, 50.0), -1.0, None),
            (Pos2::new(50.0, 50.0), f32::NAN, None),
            (Pos2::new(f32::NAN, 50.0), 12.0, None),
        ];
        for (pos, radius, expected) in cases {
            assert_eq!(
                curves_editor_hit_test(&points, pos, radius),
                expected,
                "pos: {pos:?} radius: {radius}"
            );
        }
        // Equidistant points keep the lowest index.
        let pair = [Pos2::new(0.0, 0.0), Pos2::new(10.0, 0.0)];
        assert_eq!(
            curves_editor_hit_test(&pair, Pos2::new(5.0, 0.0), 6.0),
            Some(0)
        );
        assert_eq!(
            curves_editor_hit_test(&[], Pos2::new(0.0, 0.0), 12.0),
            None
        );
    }

    #[test]
    fn curves_editor_coordinate_mapping_table() {
        let rect = Rect::from_min_max(Pos2::new(10.0, 20.0), Pos2::new(210.0, 220.0));
        assert_eq!(
            curves_editor_data_to_screen(rect, (0.0, 0.0)),
            Pos2::new(10.0, 220.0)
        );
        assert_eq!(
            curves_editor_data_to_screen(rect, (1.0, 1.0)),
            Pos2::new(210.0, 20.0)
        );
        assert_eq!(
            curves_editor_data_to_screen(rect, (0.5, 0.25)),
            Pos2::new(110.0, 170.0)
        );
        assert_eq!(
            curves_editor_screen_to_data(rect, Pos2::new(10.0, 220.0)),
            (0.0, 0.0)
        );
        assert_eq!(
            curves_editor_screen_to_data(rect, Pos2::new(210.0, 20.0)),
            (1.0, 1.0)
        );
        assert_eq!(
            curves_editor_screen_to_data(rect, Pos2::new(110.0, 120.0)),
            (0.5, 0.5)
        );
        // Outside the plot pins to the edges on both axes.
        assert_eq!(
            curves_editor_screen_to_data(rect, Pos2::new(-100.0, 999.0)),
            (0.0, 0.0)
        );
        assert_eq!(
            curves_editor_screen_to_data(rect, Pos2::new(999.0, -100.0)),
            (1.0, 1.0)
        );
        // A zero-width rect yields x = 0 while y still maps.
        let flat = Rect::from_min_max(Pos2::new(5.0, 5.0), Pos2::new(5.0, 105.0));
        assert_eq!(
            curves_editor_screen_to_data(flat, Pos2::new(5.0, 55.0)),
            (0.0, 0.5)
        );
    }

    #[test]
    fn curves_editor_drag_clamp_table() {
        let base = vec![(0.0, 0.0), (0.25, 0.5), (0.75, 0.5), (1.0, 1.0)];
        type DragClampCase =
            (Vec<(f64, f64)>, usize, (f64, f64), Option<(f64, f64)>);
        let cases: Vec<DragClampCase> = vec![
            (base.clone(), 1, (0.4, 0.4), Some((0.4, 0.4))),
            (base.clone(), 1, (0.9, 2.0), Some((0.74, 1.0))),
            (base.clone(), 1, (-1.0, -0.5), Some((0.01, 0.0))),
            (base.clone(), 0, (0.8, 0.3), Some((0.0, 0.3))),
            (base.clone(), 3, (0.1, 0.6), Some((1.0, 0.6))),
            (base.clone(), 1, (f64::INFINITY, f64::NAN), Some((0.01, 0.0))),
            (base.clone(), 99, (0.5, 0.5), None),
            (vec![(0.5, 0.5)], 0, (0.9, 0.9), None),
            (
                vec![(0.0, 0.0), (0.5, 0.0), (0.502, 0.5), (0.505, 1.0), (1.0, 1.0)],
                2,
                (0.9, 0.9),
                Some((0.502, 0.9)),
            ),
        ];
        for (points, index, target, expected) in cases {
            let got = curves_editor_drag_clamp(&points, index, target);
            match expected {
                Some((expected_x, expected_y)) => {
                    let (got_x, got_y) = got.expect("clamped point");
                    assert!(
                        (got_x - expected_x).abs() < 1e-9 && (got_y - expected_y).abs() < 1e-9,
                        "index {index} target {target:?}: got ({got_x}, {got_y}), \
                         expected ({expected_x}, {expected_y})"
                    );
                }
                None => assert_eq!(got, None, "index {index} target {target:?}"),
            }
        }

        let mut moved = base.clone();
        assert!(curves_editor_move_point(&mut moved, 1, (0.9, 0.25)));
        assert!((moved[1].0 - 0.74).abs() < 1e-9);
        assert_eq!(moved[1].1, 0.25);
        let before = moved.clone();
        assert!(!curves_editor_move_point(&mut moved, 99, (0.5, 0.5)));
        assert_eq!(moved, before);
    }

    #[test]
    fn curves_editor_add_point_table() {
        let base = vec![(0.0, 0.0), (0.5, 0.25), (1.0, 1.0)];
        type AddPointCase = ((f64, f64), Option<usize>, Vec<(f64, f64)>);
        let cases: Vec<AddPointCase> = vec![
            (
                (0.25, 0.5),
                Some(1),
                vec![(0.0, 0.0), (0.25, 0.5), (0.5, 0.25), (1.0, 1.0)],
            ),
            (
                (0.75, 0.75),
                Some(2),
                vec![(0.0, 0.0), (0.5, 0.25), (0.75, 0.75), (1.0, 1.0)],
            ),
            ((0.505, 0.9), None, base.clone()),
            ((0.005, 0.5), None, base.clone()),
            ((0.0, 0.5), None, base.clone()),
            ((1.0, 0.5), None, base.clone()),
            (
                (0.25, 2.0),
                Some(1),
                vec![(0.0, 0.0), (0.25, 1.0), (0.5, 0.25), (1.0, 1.0)],
            ),
            ((f64::NAN, 0.5), None, base.clone()),
        ];
        for (target, expected_index, expected_points) in cases {
            let mut points = base.clone();
            assert_eq!(
                curves_editor_add_point(&mut points, target),
                expected_index,
                "target: {target:?}"
            );
            assert_eq!(points, expected_points, "target: {target:?}");
        }
    }

    #[test]
    fn curves_editor_delete_point_table() {
        let base = vec![(0.0, 0.0), (0.25, 0.5), (0.75, 0.5), (1.0, 1.0)];

        let mut points = base.clone();
        assert!(curves_editor_delete_point(&mut points, 1));
        assert_eq!(points, vec![(0.0, 0.0), (0.75, 0.5), (1.0, 1.0)]);

        for index in [0_usize, 3, 99] {
            let mut points = base.clone();
            assert!(!curves_editor_delete_point(&mut points, index), "index {index}");
            assert_eq!(points, base, "index {index}");
        }

        let identity = vec![(0.0, 0.0), (1.0, 1.0)];
        for index in [0_usize, 1] {
            let mut points = identity.clone();
            assert!(!curves_editor_delete_point(&mut points, index), "index {index}");
            assert_eq!(points, identity, "index {index}");
        }
    }

    #[test]
    fn sample_curve_points_piecewise_linear_table() {
        let points = [(0.0, 0.0), (0.5, 0.25), (1.0, 1.0)];
        assert_eq!(sample_curve_points(&points, 0.0), 0.0);
        assert_eq!(sample_curve_points(&points, 0.25), 0.125);
        assert_eq!(sample_curve_points(&points, 0.5), 0.25);
        assert_eq!(sample_curve_points(&points, 0.75), 0.625);
        assert_eq!(sample_curve_points(&points, 1.0), 1.0);
        assert_eq!(sample_curve_points(&points, -1.0), 0.0);
        assert_eq!(sample_curve_points(&points, 2.0), 1.0);
        assert_eq!(sample_curve_points(&[], 0.5), 0.5);
        assert_eq!(sample_curve_points(&[], 2.0), 1.0);
        assert_eq!(sample_curve_points(&[(0.3, 0.7)], 0.9), 0.7);
    }

    #[test]
    fn curves_editor_render_smoke_leaves_canonical_points_unchanged() {
        let ctx = egui::Context::default();
        // No input events: rendering alone leaves every canonical
        // (already normalized) list unchanged, endpoints included
        // (the editor preserves endpoint y, and sanitize_curve_points
        // does too since T2645).
        for canonical in [
            vec![(0.0, 0.0), (1.0, 1.0)],
            vec![(0.0, 0.0), (0.5, 0.25), (1.0, 1.0)],
            vec![(0.0, 0.2), (0.5, 0.25), (1.0, 0.8)],
        ] {
            let mut points = canonical.clone();
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render_curves_editor(ui, &mut points);
                });
            });
            assert_eq!(points, canonical);
        }

        // An empty list canonicalizes to the identity diagonal.
        let mut empty: Vec<(f64, f64)> = Vec::new();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_curves_editor(ui, &mut empty);
            });
        });
        assert_eq!(empty, vec![(0.0, 0.0), (1.0, 1.0)]);
        assert_eq!(
            CURVES_EDITOR_HELP_LABEL,
            "Click to add point · Drag points · Right-click or Alt-click a point to delete"
        );
    }

    // --- named colour-grade presets (T1782) ------------------------------

    /// Unique-ish preset file path in a not-yet-created temp subdir
    /// (settings / transition-presets test pattern): save must create
    /// the parent.
    fn color_grade_preset_temp_path(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir()
            .join(format!(
                "openreel-color-grade-presets-test-{tag}-{}-{nanos}",
                std::process::id()
            ))
            .join(COLOR_GRADE_PRESETS_FILE_NAME)
    }

    fn custom_color_grade_state() -> ColorGradeState {
        ColorGradeState {
            wheels: ColorWheels {
                lift: [0.1, -0.2, 0.0],
                gamma: [1.25, 1.0, 0.75],
                gain: [1.5, 1.0, 0.5],
            },
            hsl: HslAdjustment {
                hue_shift_deg: -30.0,
                saturation: 0.25,
                lightness: -0.1,
            },
            curves_points: vec![(0.0, 0.0), (0.5, 0.25), (1.0, 1.0)],
        }
    }

    #[test]
    fn color_grade_presets_roundtrip_identity_and_custom_and_missing() {
        // Missing file (and missing parent): Ok(empty), no error.
        let missing = color_grade_preset_temp_path("missing");
        assert_eq!(load_color_grade_presets(&missing), Ok(Vec::new()));

        let path = color_grade_preset_temp_path("roundtrip");
        let presets = vec![
            ColorGradePreset::new("Identity", ColorGradeState::default()),
            // Unsanitised name on purpose: save sanitises its copies.
            ColorGradePreset {
                name: "  Custom look  ".to_string(),
                grade: custom_color_grade_state(),
            },
        ];
        save_color_grade_presets(&path, &presets).expect("presets save");
        // Saving again over the existing file exercises the Windows
        // rename-replace fallback in the atomic writer.
        save_color_grade_presets(&path, &presets).expect("presets re-save");

        let raw = std::fs::read_to_string(&path).expect("file written");
        assert!(
            raw.contains("\"Custom look\""),
            "preset name in JSON: {raw}"
        );
        assert!(raw.contains("\"curves_points\""), "grade in JSON: {raw}");

        let loaded = load_color_grade_presets(&path).expect("presets load");
        assert_eq!(
            loaded,
            vec![
                ColorGradePreset::new("Identity", ColorGradeState::default()),
                ColorGradePreset::new("Custom look", custom_color_grade_state()),
            ]
        );
        assert!(loaded[0].grade.is_identity());

        // Empty/whitespace file also loads as empty.
        std::fs::write(&path, "  \n").expect("blank file");
        assert_eq!(load_color_grade_presets(&path), Ok(Vec::new()));

        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn color_grade_presets_malformed_err_names_path() {
        let path = color_grade_preset_temp_path("malformed");
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).expect("temp dir");
        }
        std::fs::write(&path, "{not json").expect("corrupt file");
        let err = load_color_grade_presets(&path).expect_err("malformed JSON must Err");
        assert!(
            err.contains(&path.display().to_string()),
            "err names path: {err}"
        );

        // Non-array top level is malformed for this format too.
        std::fs::write(&path, "{}").expect("corrupt file");
        let err = load_color_grade_presets(&path).expect_err("non-array must Err");
        assert!(
            err.contains(&path.display().to_string()),
            "err names path: {err}"
        );

        if let Some(dir) = path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn color_grade_preset_sanitize_fallback_and_save_blank_name_err() {
        // Single-preset sanitize: blank -> Untitled, grade clamped.
        let mut preset = ColorGradePreset {
            name: "  ".to_string(),
            grade: ColorGradeState {
                wheels: ColorWheels {
                    lift: [5.0, 0.0, 0.0],
                    ..ColorWheels::default()
                },
                hsl: HslAdjustment {
                    hue_shift_deg: 400.0,
                    ..HslAdjustment::default()
                },
                curves_points: vec![(0.75, 1.5), (0.25, -0.5)],
            },
        };
        sanitize_color_grade_preset(&mut preset);
        assert_eq!(preset.name, UNTITLED_COLOR_GRADE_PRESET_NAME);
        assert_eq!(UNTITLED_COLOR_GRADE_PRESET_NAME, "Untitled grade");
        assert_eq!(preset.grade.wheels.lift, [1.0, 0.0, 0.0]);
        assert_eq!(preset.grade.hsl.hue_shift_deg, 180.0);
        assert_eq!(
            preset.grade.curves_points,
            vec![(0.0, 0.0), (0.25, 0.0), (0.75, 1.0), (1.0, 1.0)]
        );

        // List-level save: blank name is an Err and writes nothing.
        let path = color_grade_preset_temp_path("blank-name");
        let presets = vec![
            ColorGradePreset::new("Fine", ColorGradeState::default()),
            ColorGradePreset {
                name: "   ".to_string(),
                grade: ColorGradeState::default(),
            },
        ];
        let err = save_color_grade_presets(&path, &presets)
            .expect_err("blank name must Err on save");
        assert!(err.contains("blank"), "err mentions blank name: {err}");
        assert!(
            err.contains(&path.display().to_string()),
            "err names path: {err}"
        );
        assert!(!path.exists(), "failed save wrote no file");
    }

    #[test]
    fn color_grade_presets_path_uses_config_dir_and_file_name() {
        assert_eq!(COLOR_GRADE_PRESETS_FILE_NAME, "color-grade-presets.json");
        let config_dir = crate::settings::config_dir();
        let path = color_grade_presets_path();
        assert!(path.ends_with(COLOR_GRADE_PRESETS_FILE_NAME));
        assert_eq!(path.parent(), Some(config_dir.as_path()));
    }

    // --- lut3d filter segment (T2023) ------------------------------------

    #[test]
    fn lut3d_filter_chain_full_intensity_exact_strings() {
        assert_eq!(
            lut3d_filter_chain("look.cube", 1.0),
            Ok(Some("lut3d='look.cube'".to_string()))
        );
        // Sanitized threshold: 0.999 and anything clamped to 1.0 is
        // full strength; non-finite falls back to the 1.0 default
        // via sanitize_lut_intensity.
        for intensity in [0.999_f32, 1.5, f32::INFINITY, f32::NEG_INFINITY, f32::NAN] {
            assert_eq!(
                lut3d_filter_chain("look.cube", intensity),
                Ok(Some("lut3d='look.cube'".to_string())),
                "intensity {intensity}"
            );
        }
        // Windows path with spaces and filtergraph delimiters: the
        // reused escaper forward-slashes backslashes, escapes the
        // drive colon and single-quotes; `,`, `;`, `[`, `]` and the
        // space pass through unchanged inside the quotes.
        assert_eq!(
            lut3d_filter_chain(r"C:\Users\A B\cap,test\[x];y\look.cube", 1.0),
            Ok(Some(r"lut3d='C\:/Users/A B/cap,test/[x];y/look.cube'".to_string()))
        );
    }

    #[test]
    fn lut3d_filter_chain_zero_intensity_is_identity_none() {
        for intensity in [0.0_f32, -0.0, -1.0] {
            assert_eq!(
                lut3d_filter_chain("look.cube", intensity),
                Ok(None),
                "intensity {intensity}"
            );
        }
    }

    #[test]
    fn lut3d_filter_chain_partial_intensity_is_honest_err() {
        // Any non-zero intensity below the 0.999 full threshold,
        // however small, is a partial blend a single lut3d segment
        // cannot express (see the fn docs) -- exact Err, never a
        // faked segment or a silent identity.
        for intensity in [0.001_f32, 0.5, 0.998] {
            assert_eq!(
                lut3d_filter_chain("look.cube", intensity),
                Err("partial LUT intensity requires blend path".to_string()),
                "intensity {intensity}"
            );
        }
    }

    #[test]
    fn lut3d_filter_chain_blank_path_is_err() {
        for path in ["", "   ", "\t"] {
            assert_eq!(
                lut3d_filter_chain(path, 1.0),
                Err("LUT cube path must not be empty".to_string()),
                "path {path:?}"
            );
        }
        // Blank is checked before the intensity cases (documented
        // precedence), so it is an Err even at identity intensity.
        assert_eq!(
            lut3d_filter_chain("", 0.0),
            Err("LUT cube path must not be empty".to_string())
        );
    }

    #[test]
    fn lut3d_filter_chain_propagates_escaper_rejects() {
        // Apostrophe: no working escape inside the quotes -- reject.
        let err = lut3d_filter_chain(r"C:\Users\O'Brien\look.cube", 1.0)
            .expect_err("apostrophe path must be rejected");
        assert!(err.contains("single quote"), "{err}");

        // Control character -- reject.
        let err = lut3d_filter_chain("/tmp/cap\ntest/look.cube", 1.0)
            .expect_err("control-char path must be rejected");
        assert!(err.contains("control"), "{err}");

        // Remote-protocol shape -- reject before the filter opens it.
        let err = lut3d_filter_chain("https://example.com/look.cube", 1.0)
            .expect_err("URL path must be rejected");
        assert!(err.contains("://"), "{err}");
    }

    // --- LUT picker export chain (T2060) -----------------------------------

    #[test]
    fn lut_export_filter_chain_inactive_is_none() {
        // Default: no LUT loaded.
        assert_eq!(lut_export_filter_chain(&LutPickerState::default()), Ok(None));

        // Failed-load shape: a path is kept but no LUT is loaded.
        let no_lut = LutPickerState {
            selected_path: Some(PathBuf::from("look.cube")),
            lut: None,
            intensity: 1.0,
            error: Some("boom".to_string()),
        };
        assert!(!no_lut.is_active());
        assert_eq!(lut_export_filter_chain(&no_lut), Ok(None));

        // LUT loaded but sanitized intensity 0 (incl. clamped from
        // below): inactive, so no segment -- not the partial Err.
        for intensity in [0.0_f32, -1.0] {
            let state = LutPickerState {
                selected_path: Some(PathBuf::from("look.cube")),
                lut: Some(lut3d_pink()),
                intensity,
                error: None,
            };
            assert!(!state.is_active(), "intensity {intensity}");
            assert_eq!(
                lut_export_filter_chain(&state),
                Ok(None),
                "intensity {intensity}"
            );
        }
    }

    #[test]
    fn lut_export_filter_chain_active_full_intensity_golden() {
        // Active picker state built on the pink-LUT fixture, mirroring
        // the lut3d_filter_chain (T2023) golden strings.
        let mut state = LutPickerState {
            selected_path: Some(PathBuf::from("look.cube")),
            lut: Some(lut3d_pink()),
            intensity: 1.0,
            error: None,
        };
        assert!(state.is_active());
        assert_eq!(
            lut_export_filter_chain(&state),
            Ok(Some("lut3d='look.cube'".to_string()))
        );

        // Sanitized full strength: clamped-from-above and non-finite
        // intensities sanitize to 1.0 via sanitized_intensity().
        for intensity in [2.0_f32, f32::INFINITY, f32::NAN] {
            state.intensity = intensity;
            assert_eq!(
                lut_export_filter_chain(&state),
                Ok(Some("lut3d='look.cube'".to_string())),
                "intensity {intensity}"
            );
        }
        state.intensity = 1.0;

        // Windows path with a space: the reused escaper forward-
        // slashes backslashes, escapes the drive colon and quotes.
        state.selected_path = Some(PathBuf::from(r"C:\Users\A B\look.cube"));
        assert_eq!(
            lut_export_filter_chain(&state),
            Ok(Some(r"lut3d='C\:/Users/A B/look.cube'".to_string()))
        );
    }

    #[test]
    fn lut_export_filter_chain_partial_intensity_propagates_err() {
        // Active (sanitized intensity > 0) but below the 0.999 full
        // threshold: T2023's honest Err propagates verbatim -- never
        // a faked segment or a silent identity.
        for intensity in [0.001_f32, 0.5, 0.998] {
            let state = LutPickerState {
                selected_path: Some(PathBuf::from("look.cube")),
                lut: Some(lut3d_pink()),
                intensity,
                error: None,
            };
            assert!(state.is_active(), "intensity {intensity}");
            assert_eq!(
                lut_export_filter_chain(&state),
                Err("partial LUT intensity requires blend path".to_string()),
                "intensity {intensity}"
            );
        }
    }

    #[test]
    fn lut_export_filter_chain_active_without_path_is_err() {
        // Unreachable through the loader flow (see the fn docs), but
        // reachable with pub fields: hand-built active, no path.
        let state = LutPickerState {
            selected_path: None,
            lut: Some(lut3d_pink()),
            intensity: 1.0,
            error: None,
        };
        assert!(state.is_active());
        assert_eq!(
            lut_export_filter_chain(&state),
            Err("LUT active without selected path".to_string())
        );
    }

    #[test]
    fn lut_export_filter_chain_for_path_wrapper() {
        // Full strength golden, incl. the Windows-path spelling.
        assert_eq!(
            lut_export_filter_chain_for_path(Path::new("look.cube"), 1.0),
            Ok(Some("lut3d='look.cube'".to_string()))
        );
        assert_eq!(
            lut_export_filter_chain_for_path(Path::new(r"C:\Users\A B\look.cube"), 1.0),
            Ok(Some(r"lut3d='C\:/Users/A B/look.cube'".to_string()))
        );
        // Zero intensity is identity; partial propagates the Err;
        // blank path is the lut3d_filter_chain Err (checked first).
        assert_eq!(
            lut_export_filter_chain_for_path(Path::new("look.cube"), 0.0),
            Ok(None)
        );
        assert_eq!(
            lut_export_filter_chain_for_path(Path::new("look.cube"), 0.5),
            Err("partial LUT intensity requires blend path".to_string())
        );
        assert_eq!(
            lut_export_filter_chain_for_path(Path::new(""), 1.0),
            Err("LUT cube path must not be empty".to_string())
        );
    }

    // --- clip colour-grade carrier conversions (T2550) ---------------------

    /// Parse a web grading fixture into the typed carrier.
    fn carrier_grading_from_json(value: serde_json::Value) -> ClipColorGrading {
        serde_json::from_value(value).expect("web grading fixture must parse")
    }

    #[test]
    fn wb_offset_kelvin_identity_at_neutral_and_exact_round_trip() {
        // Neutral is exact in both directions.
        assert_eq!(white_balance_from_color_grading(&ClipColorGrading::default()), (6500.0, 0.0));
        assert_eq!(web_temperature_offset_to_kelvin(0.0), 6500.0);
        assert_eq!(kelvin_to_web_temperature_offset(6500.0), 0.0);
        assert_eq!(web_tint_offset_to_native_tint(0.0), 0.0);
        assert_eq!(native_tint_to_web_tint_offset(0.0), 0.0);

        // The documented linear vectors (4500 K half-span): exact in
        // f64 at these dyadic points, and exactly invertible.
        for (offset, kelvin) in [
            (-100.0, 11000.0),
            (-50.0, 8750.0),
            (0.0, 6500.0),
            (50.0, 4250.0),
            (100.0, 2000.0),
        ] {
            assert_eq!(web_temperature_offset_to_kelvin(offset), kelvin, "offset {offset}");
            assert_eq!(kelvin_to_web_temperature_offset(kelvin), offset, "kelvin {kelvin}");
        }
        for (offset, tint) in [
            (-100.0, -1.0),
            (-50.0, -0.5),
            (0.0, 0.0),
            (50.0, 0.5),
            (100.0, 1.0),
        ] {
            assert_eq!(web_tint_offset_to_native_tint(offset), tint, "offset {offset}");
            assert_eq!(native_tint_to_web_tint_offset(tint), offset, "tint {tint}");
        }
    }

    #[test]
    fn wb_conversions_direction_monotonic_and_sanitized() {
        // Direction: warm web offset <-> low kelvin (both warm the
        // picture); tint signs agree (positive = magenta on both).
        assert!(web_temperature_offset_to_kelvin(100.0) < 6500.0);
        assert!(web_temperature_offset_to_kelvin(-100.0) > 6500.0);
        assert!(kelvin_to_web_temperature_offset(3200.0) > 0.0);
        assert!(kelvin_to_web_temperature_offset(9000.0) < 0.0);
        assert!(web_tint_offset_to_native_tint(100.0) > 0.0);
        assert!(native_tint_to_web_tint_offset(1.0) > 0.0);
        // Monotonic: warmer offset -> strictly lower kelvin.
        let kelvins: Vec<f64> = [-100.0, -50.0, 0.0, 50.0, 100.0]
            .iter()
            .map(|&o| web_temperature_offset_to_kelvin(o))
            .collect();
        assert!(kelvins.windows(2).all(|w| w[0] > w[1]), "{kelvins:?}");

        // Sanitization: non-finite -> neutral; finite clamps. Panel
        // kelvin outside the web-authorable 2000..=11000 band clamps
        // to the full offset (documented loss).
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(web_temperature_offset_to_kelvin(bad), 6500.0, "{bad}");
            assert_eq!(kelvin_to_web_temperature_offset(bad), 0.0, "{bad}");
            assert_eq!(web_tint_offset_to_native_tint(bad), 0.0, "{bad}");
            assert_eq!(native_tint_to_web_tint_offset(bad), 0.0, "{bad}");
        }
        assert_eq!(web_temperature_offset_to_kelvin(9999.0), 2000.0);
        assert_eq!(web_temperature_offset_to_kelvin(-9999.0), 11000.0);
        assert_eq!(kelvin_to_web_temperature_offset(1000.0), 100.0);
        assert_eq!(kelvin_to_web_temperature_offset(40_000.0), -100.0);
        assert_eq!(native_tint_to_web_tint_offset(7.0), 100.0);
    }

    #[test]
    fn with_white_balance_merges_and_preserves_untouched_keys() {
        let grading = carrier_grading_from_json(serde_json::json!({
            "temperature": 10, "tint": 10,
            "lut": {"data": [1, 2], "size": 1, "intensity": 0.5},
            "futureGradingField": {"keep": true}
        }));
        let merged = with_white_balance(&grading, 3200.0, 0.5);
        // (6500 - 3200) / 4500 * 100 = 73.333... (warm, positive).
        let temperature = merged.temperature.expect("temperature written");
        assert!((temperature - 73.333_333_333_333_33).abs() < 1e-9, "{temperature}");
        assert_eq!(merged.tint, Some(50.0));
        // Untouched keys preserved verbatim.
        assert_eq!(merged.lut, grading.lut);
        assert_eq!(merged.extra, grading.extra);
        assert_eq!(merged.color_wheels, None);
        assert_eq!(merged.pipeline_version, None);
        // Original untouched (pure merge).
        assert_eq!(grading.temperature, Some(10.0));

        // Neutral panel writes explicit web-neutral zeroes.
        let neutral = with_white_balance(&grading, 6500.0, 0.0);
        assert_eq!(neutral.temperature, Some(0.0));
        assert_eq!(neutral.tint, Some(0.0));
        assert_eq!(neutral.lut, grading.lut);
    }

    #[test]
    fn color_panel_state_seeds_from_grading() {
        let grading = carrier_grading_from_json(
            serde_json::json!({"temperature": -100, "tint": 100}),
        );
        let state = color_panel_state_from_color_grading(&grading);
        assert_eq!(state.kelvin, 11000.0);
        assert_eq!(state.tint, 1.0);
        // Neutral/absent seeds exactly the daylight-neutral default.
        assert_eq!(
            color_panel_state_from_color_grading(&ClipColorGrading::default()),
            ColorPanelState::default()
        );
    }

    #[test]
    fn wheels_web_to_native_composes_shadow_and_highlight_terms() {
        let grading = carrier_grading_from_json(serde_json::json!({
            "colorWheels": {
                "shadows": {"r": 0.1, "g": -0.1, "b": 0.0},
                "midtones": {"r": 0.05, "g": -0.05, "b": 0.02},
                "highlights": {"r": 0.1, "g": 0.0, "b": -0.2},
                "shadowsLift": 0.2, "midtonesGamma": 1.5, "highlightsGain": 1.2
            }
        }));
        let wheels = color_grade_state_from_color_grading(&grading).wheels;
        // lift[c] = shadows[c] + shadowsLift (exact shader sum).
        assert!((f64::from(wheels.lift[0]) - 0.3).abs() < 1e-6, "{:?}", wheels.lift);
        assert!((f64::from(wheels.lift[1]) - 0.1).abs() < 1e-6, "{:?}", wheels.lift);
        assert!((f64::from(wheels.lift[2]) - 0.2).abs() < 1e-6, "{:?}", wheels.lift);
        // Scalar gamma broadcast to all channels.
        assert_eq!(wheels.gamma, [1.5, 1.5, 1.5]);
        // gain[c] = (1 + highlights[c]) * highlightsGain.
        assert!((f64::from(wheels.gain[0]) - 1.32).abs() < 1e-6, "{:?}", wheels.gain);
        assert!((f64::from(wheels.gain[1]) - 1.2).abs() < 1e-6, "{:?}", wheels.gain);
        assert!((f64::from(wheels.gain[2]) - 0.96).abs() < 1e-6, "{:?}", wheels.gain);

        // The web engine's gamma guard: non-positive gamma reads as
        // neutral 1 (not the native 0.25 clamp floor).
        for gamma in [0.0_f64, -1.0] {
            let grading = carrier_grading_from_json(serde_json::json!({
                "colorWheels": {"midtonesGamma": gamma}
            }));
            let wheels = color_grade_state_from_color_grading(&grading).wheels;
            assert_eq!(wheels.gamma, [1.0, 1.0, 1.0], "gamma {gamma}");
        }
    }

    #[test]
    fn wheels_native_to_web_round_trip_and_midtones_preserved() {
        // Existing web midtones offsets (native-inexpressible) must
        // survive a panel write-back merge.
        let grading = carrier_grading_from_json(serde_json::json!({
            "colorWheels": {
                "shadows": {"r": 9.0, "g": 9.0, "b": 9.0},
                "midtones": {"r": 0.05, "g": -0.05, "b": 0.02},
                "highlights": {"r": 9.0, "g": 9.0, "b": 9.0},
                "shadowsLift": 9.0, "midtonesGamma": 9.0, "highlightsGain": 9.0
            },
            "temperature": 15
        }));
        let grade = ColorGradeState {
            wheels: ColorWheels {
                lift: [0.3, 0.1, 0.2],
                gamma: [1.2, 1.5, 1.8],
                gain: [1.32, 1.2, 0.96],
            },
            hsl: HslAdjustment::default(),
            curves_points: CURVE_IDENTITY_POINTS.to_vec(),
        };
        let merged = with_color_grade_state(&grading, &grade);
        // White balance untouched by a grade merge.
        assert_eq!(merged.temperature, Some(15.0));
        let wheels = merged.color_wheels.as_ref().expect("wheels written");
        // Scalar lift = mean; shadows keep the residual.
        assert!((wheels.shadows_lift - 0.2).abs() < 1e-6, "{}", wheels.shadows_lift);
        assert!((wheels.shadows.r - 0.1).abs() < 1e-6, "{}", wheels.shadows.r);
        assert!((wheels.shadows.g + 0.1).abs() < 1e-6, "{}", wheels.shadows.g);
        assert!(wheels.shadows.b.abs() < 1e-6, "{}", wheels.shadows.b);
        // Scalar gamma/gain = channel means; highlights residual.
        assert!((wheels.midtones_gamma - 1.5).abs() < 1e-6, "{}", wheels.midtones_gamma);
        assert!((wheels.highlights_gain - 1.16).abs() < 1e-6, "{}", wheels.highlights_gain);
        assert!(
            (wheels.highlights.r - (1.32 / 1.16 - 1.0)).abs() < 1e-6,
            "{}",
            wheels.highlights.r
        );
        // Preserved, not clobbered.
        assert_eq!(wheels.midtones.r, 0.05);
        assert_eq!(wheels.midtones.g, -0.05);
        assert_eq!(wheels.midtones.b, 0.02);

        // Round-trip: lift and gain recompose exactly; per-channel
        // gamma collapses to the mean (documented loss).
        let back = color_grade_state_from_color_grading(&merged).wheels;
        for channel in 0..3 {
            assert!(
                (back.lift[channel] - grade.wheels.lift[channel]).abs() < 1e-6,
                "lift channel {channel}: {:?} vs {:?}",
                back.lift,
                grade.wheels.lift
            );
            assert!(
                (back.gain[channel] - grade.wheels.gain[channel]).abs() < 1e-6,
                "gain channel {channel}: {:?} vs {:?}",
                back.gain,
                grade.wheels.gain
            );
            assert!((back.gamma[channel] - 1.5).abs() < 1e-6, "gamma channel {channel}");
        }
    }

    #[test]
    fn hsl_mean_collapses_and_broadcast_round_trips() {
        let grading = carrier_grading_from_json(serde_json::json!({
            "hsl": {
                "hue": [16, 8, 0, 0, 0, 0, 0, 0],
                "saturation": [0.4, 0.2, 0, 0, 0, 0, 0, 0],
                "luminance": [-0.2, 0, 0, 0, 0, 0, 0, 0]
            }
        }));
        let hsl = color_grade_state_from_color_grading(&grading).hsl;
        assert!((hsl.hue_shift_deg - 3.0).abs() < 1e-12, "{}", hsl.hue_shift_deg);
        assert!((hsl.saturation - 0.075).abs() < 1e-12, "{}", hsl.saturation);
        assert!((hsl.lightness + 0.025).abs() < 1e-12, "{}", hsl.lightness);

        // Empty sector arrays read as neutral.
        let grading = carrier_grading_from_json(
            serde_json::json!({"hsl": {"hue": [], "saturation": [], "luminance": []}}),
        );
        assert_eq!(
            color_grade_state_from_color_grading(&grading).hsl,
            HslAdjustment::default()
        );

        // Native -> web broadcasts all 8 sectors; back-conversion
        // returns the same scalar adjustment.
        let adjustment = HslAdjustment {
            hue_shift_deg: 30.0,
            saturation: 0.25,
            lightness: -0.5,
        };
        let grade = ColorGradeState {
            hsl: adjustment,
            ..ColorGradeState::default()
        };
        let merged = with_color_grade_state(&ClipColorGrading::default(), &grade);
        let hsl = merged.hsl.as_ref().expect("hsl written");
        assert_eq!(hsl.hue, vec![30.0; 8]);
        assert_eq!(hsl.saturation, vec![0.25; 8]);
        assert_eq!(hsl.luminance, vec![-0.5; 8]);
        assert_eq!(color_grade_state_from_color_grading(&merged).hsl, adjustment);
    }

    #[test]
    fn curves_rgb_only_mapping_preserves_per_channel_curves() {
        let grading = carrier_grading_from_json(serde_json::json!({
            "curves": {
                "rgb": [{"x": 0, "y": 0}, {"x": 0.5, "y": 0.25}, {"x": 1, "y": 1}],
                "red": [{"x": 0, "y": 0}, {"x": 0.5, "y": 0.9}, {"x": 1, "y": 1}],
                "green": [{"x": 0, "y": 0.1}, {"x": 1, "y": 1}],
                "blue": [{"x": 0, "y": 0}, {"x": 1, "y": 1}]
            }
        }));
        // Native state carries the master curve only.
        let state = color_grade_state_from_color_grading(&grading);
        assert_eq!(state.curves_points, vec![(0.0, 0.0), (0.5, 0.25), (1.0, 1.0)]);

        // Panel edit writes `rgb` only; per-channel curves preserved.
        let grade = ColorGradeState {
            curves_points: vec![(0.0, 0.0), (0.25, 0.75), (1.0, 1.0)],
            ..ColorGradeState::default()
        };
        let merged = with_color_grade_state(&grading, &grade);
        let curves = merged.curves.as_ref().expect("curves written");
        let rgb: Vec<(f64, f64)> = curves.rgb.iter().map(|p| (p.x, p.y)).collect();
        assert_eq!(rgb, vec![(0.0, 0.0), (0.25, 0.75), (1.0, 1.0)]);
        let red: Vec<(f64, f64)> = curves.red.iter().map(|p| (p.x, p.y)).collect();
        assert_eq!(red, vec![(0.0, 0.0), (0.5, 0.9), (1.0, 1.0)]);
        assert_eq!(curves.green[0].y, 0.1);

        // De novo: per-channel curves default to identity diagonals.
        let merged = with_color_grade_state(&ClipColorGrading::default(), &grade);
        let curves = merged.curves.as_ref().expect("curves written");
        for channel in [&curves.red, &curves.green, &curves.blue] {
            let pts: Vec<(f64, f64)> = channel.iter().map(|p| (p.x, p.y)).collect();
            assert_eq!(pts, vec![(0.0, 0.0), (1.0, 1.0)]);
        }
    }

    #[test]
    fn grade_state_absent_is_identity_and_identity_merge_shapes() {
        // Absent grading -> native identity state.
        assert_eq!(
            color_grade_state_from_color_grading(&ClipColorGrading::default()),
            ColorGradeState::default()
        );
        // Merging the identity native grade de novo writes web-neutral
        // sub-objects equal to the web `DEFAULT_*` shapes, and leaves
        // absent white balance absent.
        let merged =
            with_color_grade_state(&ClipColorGrading::default(), &ColorGradeState::default());
        assert_eq!(merged.color_wheels, Some(ColorWheelValues::default()));
        assert_eq!(merged.hsl, Some(HslValues::default()));
        assert_eq!(merged.curves, Some(CurvesValues::default()));
        assert_eq!(merged.temperature, None);
        assert_eq!(merged.tint, None);
        assert_eq!(merged.lut, None);
    }

    // --- per-hue-sector HSL (T2714) ----------------------------------------

    #[test]
    fn hsl_sectors_default_sanitize_reset_and_identity() {
        let sectors = HslSectors::default();
        assert_eq!(sectors, HslSectors::new());
        assert!(sectors.is_identity());
        assert!(!sectors.sector_has_adjustment(0));

        let mut wild = HslSectors {
            hue: [400.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            saturation: [0.0, -5.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            luminance: [0.0, 0.0, 5.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        };
        wild.sanitize();
        assert_eq!(wild.hue[0], 180.0);
        assert_eq!(wild.saturation[1], -1.0);
        assert_eq!(wild.luminance[2], 1.0);
        assert!(!wild.is_identity());
        assert!(wild.sector_has_adjustment(0));
        assert!(wild.sector_has_adjustment(1));
        assert!(wild.sector_has_adjustment(2));
        assert!(!wild.sector_has_adjustment(3));
        assert!(!wild.sector_has_adjustment(HSL_SECTOR_COUNT));

        let mut non_finite = HslSectors {
            hue: [0.0, 0.0, 0.0, f64::NAN, 0.0, 0.0, 0.0, 0.0],
            saturation: [0.0, 0.0, 0.0, 0.0, f64::INFINITY, 0.0, 0.0, 0.0],
            luminance: [0.0, 0.0, 0.0, 0.0, 0.0, f64::NEG_INFINITY, 0.0, 0.0],
        };
        non_finite.sanitize();
        assert_eq!(non_finite, HslSectors::default());
        assert!(non_finite.is_identity());

        assert!(!wild.reset_sector(HSL_SECTOR_COUNT));
        assert!(wild.reset_sector(0));
        assert_eq!((wild.hue[0], wild.saturation[0], wild.luminance[0]), (0.0, 0.0, 0.0));
        wild.reset();
        assert_eq!(wild, HslSectors::default());
    }

    #[test]
    fn hsl_sector_index_and_range_tables() {
        for (hue, want) in [
            (0.0_f32, 0_usize),
            (0.124, 0),
            (0.125, 1),
            (0.25, 2),
            (0.5, 4),
            (0.999, 7),
            (1.0, 0),
            (-0.001, 7),
            (-0.125, 7),
            (f32::NAN, 0),
            (f32::INFINITY, 0),
        ] {
            assert_eq!(hsl_sector_index_for_hue(hue), want, "hue {hue}");
        }
        assert_eq!(hsl_sector_hue_range_deg(0), Some((0.0, 45.0)));
        assert_eq!(hsl_sector_hue_range_deg(7), Some((315.0, 360.0)));
        assert_eq!(hsl_sector_hue_range_deg(HSL_SECTOR_COUNT), None);
        // Web `COLOR_RANGES` order/labels (index 4 is Cyans, not "aqua").
        assert_eq!(HSL_SECTOR_NAMES[4], "Cyans");
        assert_eq!(HSL_SECTOR_SHORT_LABELS[4], "C");
        assert_eq!(HSL_SECTOR_COUNT, 8);
    }

    #[test]
    fn apply_hsl_sectors_to_rgb01_hand_cases() {
        fn assert_rgb(got: [f32; 3], want: [f32; 3]) {
            for channel in 0..3 {
                assert!(
                    (got[channel] - want[channel]).abs() < 1e-5,
                    "channel {channel}: got {got:?}, want {want:?}"
                );
            }
        }
        let identity = HslSectors::default();
        assert_rgb(apply_hsl_sectors_to_rgb01(1.0, 0.0, 0.0, &identity), [1.0, 0.0, 0.0]);
        assert_rgb(
            apply_hsl_sectors_to_rgb01(0.25, 0.5, 0.75, &identity),
            [0.25, 0.5, 0.75],
        );

        // Pure red is hue 0 -> reds sector: +120deg rotates to green.
        let hue = HslSectors {
            hue: [120.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            ..HslSectors::default()
        };
        assert_rgb(apply_hsl_sectors_to_rgb01(1.0, 0.0, 0.0, &hue), [0.0, 1.0, 0.0]);

        // Reds saturation -1 desaturates red to mid-grey (l = 0.5).
        let desat = HslSectors {
            saturation: [-1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            ..HslSectors::default()
        };
        assert_rgb(apply_hsl_sectors_to_rgb01(1.0, 0.0, 0.0, &desat), [0.5, 0.5, 0.5]);

        // Reds luminance +0.25 on red: hsl(0, 1, 0.75) = (1, 0.5, 0.5).
        let lum = HslSectors {
            luminance: [0.25, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            ..HslSectors::default()
        };
        assert_rgb(apply_hsl_sectors_to_rgb01(1.0, 0.0, 0.0, &lum), [1.0, 0.5, 0.5]);

        // Sector isolation: oranges/greens offsets do not touch red.
        let other = HslSectors {
            luminance: [0.0, 0.25, 0.0, 0.5, 0.0, 0.0, 0.0, 0.0],
            ..HslSectors::default()
        };
        assert_rgb(apply_hsl_sectors_to_rgb01(1.0, 0.0, 0.0, &other), [1.0, 0.0, 0.0]);

        // Achromatic hue is 0, so greys land in reds (web quirk):
        // hsl(0, 0.5, 0.5) = (0.75, 0.25, 0.25).
        let grey = HslSectors {
            saturation: [0.5, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            ..HslSectors::default()
        };
        assert_rgb(
            apply_hsl_sectors_to_rgb01(0.5, 0.5, 0.5, &grey),
            [0.75, 0.25, 0.25],
        );

        // Pure yellow's hue is 1/6 turn (max==red branch) -> oranges
        // sector 1, exactly as the web shader: hsl(1/6, 1, 0.75).
        let yellows = HslSectors {
            luminance: [0.0, 0.25, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            ..HslSectors::default()
        };
        assert_rgb(apply_hsl_sectors_to_rgb01(1.0, 1.0, 0.0, &yellows), [1.0, 1.0, 0.5]);
        let wrong_sector = HslSectors {
            luminance: [0.0, 0.0, 0.25, 0.0, 0.0, 0.0, 0.0, 0.0],
            ..HslSectors::default()
        };
        assert_rgb(
            apply_hsl_sectors_to_rgb01(1.0, 1.0, 0.0, &wrong_sector),
            [1.0, 1.0, 0.0],
        );
    }

    #[test]
    fn apply_hsl_sectors_rgba_contract_and_hand_case() {
        let sectors = HslSectors {
            luminance: [0.25, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            ..HslSectors::default()
        };
        let mut frame = vec![255_u8, 0, 0, 200];
        assert!(apply_hsl_sectors_rgba(&mut frame, 1, 1, &sectors));
        // hsl(0, 1, 0.75) -> (1, 0.5, 0.5); 0.5*255 rounds to 128.
        assert_eq!(frame, vec![255_u8, 128, 128, 200]);

        let mut untouched = vec![10_u8, 20, 30, 40];
        let source = untouched.clone();
        assert!(apply_hsl_sectors_rgba(
            &mut untouched,
            1,
            1,
            &HslSectors::default()
        ));
        assert_eq!(untouched, source);

        for (width, height) in [(0_u32, 1_u32), (1, 0), (2, 1)] {
            let mut bad = vec![1_u8, 2, 3, 4];
            assert!(!apply_hsl_sectors_rgba(&mut bad, width, height, &sectors));
            assert_eq!(bad, vec![1_u8, 2, 3, 4]);
        }
        let mut long = vec![1_u8, 2, 3, 4, 5];
        assert!(!apply_hsl_sectors_rgba(&mut long, 1, 1, &sectors));
        assert_eq!(long, vec![1_u8, 2, 3, 4, 5]);
        assert!(!apply_hsl_sectors_rgba(
            &mut long,
            u32::MAX,
            u32::MAX,
            &sectors
        ));
    }

    #[test]
    fn hsl_sectors_lut_generation_identity_and_corners() {
        assert_eq!(
            hsl_sectors_to_lut3d(&HslSectors::default()).expect("identity lut"),
            Lut3d::identity(HSL_SECTOR_LUT_SIZE)
        );

        let sectors = HslSectors {
            luminance: [0.25, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            ..HslSectors::default()
        };
        let lut = hsl_sectors_to_lut3d_with_size(&sectors, 2).expect("size-2 lut");
        assert_eq!(lut.size, 2);
        assert_eq!(lut.data.len(), 2 * 2 * 2 * 3);
        // Corner (1, 0, 0): red with reds luminance -> (255, 128, 128).
        assert_eq!(lut.sample(255, 0, 0), [255, 128, 128]);
        // Corner (0, 0, 0): grey at l=0 lifted to 0.25 -> 64.
        assert_eq!(lut.sample(0, 0, 0), [64, 64, 64]);

        let default_lut = hsl_sectors_to_lut3d(&sectors).expect("default-size lut");
        assert_eq!(default_lut.size, HSL_SECTOR_LUT_SIZE);
        assert_eq!(default_lut.sample(255, 0, 0), [255, 128, 128]);

        for size in [0_usize, 1, 65] {
            let err = hsl_sectors_to_lut3d_with_size(&sectors, size).unwrap_err();
            assert!(err.contains("outside supported range"), "{err}");
        }
    }

    #[test]
    fn lut3d_to_cube_text_exact_and_round_trips() {
        let expected = "LUT_3D_SIZE 2\n\
            0.000000 0.000000 0.000000\n\
            1.000000 0.000000 0.000000\n\
            0.000000 1.000000 0.000000\n\
            1.000000 1.000000 0.000000\n\
            0.000000 0.000000 1.000000\n\
            1.000000 0.000000 1.000000\n\
            0.000000 1.000000 1.000000\n\
            1.000000 1.000000 1.000000\n";
        assert_eq!(Lut3d::identity(2).to_cube_text(), expected);

        let sectors = HslSectors {
            hue: [0.0, 0.0, 0.0, 0.0, 0.0, 30.0, 0.0, 0.0],
            saturation: [0.0, 0.0, -0.5, 0.0, 0.0, 0.0, 0.0, 0.0],
            luminance: [0.25, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        };
        let lut = hsl_sectors_to_lut3d_with_size(&sectors, 2).expect("size-2 lut");
        let parsed = Lut3d::from_cube_text(&lut.to_cube_text()).expect("cube round trip");
        assert_eq!(parsed, lut);

        let identity_text = hsl_sectors_to_cube_text(&HslSectors::default())
            .expect("identity cube text");
        assert!(identity_text.starts_with("LUT_3D_SIZE 17\n"));
        assert_eq!(
            Lut3d::from_cube_text(&identity_text),
            Ok(Lut3d::identity(HSL_SECTOR_LUT_SIZE))
        );
    }

    #[test]
    fn hsl_sectors_carrier_round_trip_preserves_extras() {
        let grading = carrier_grading_from_json(serde_json::json!({
            "temperature": 10,
            "futureTop": true,
            "hsl": {
                "hue": [16, 8],
                "saturation": [0.4],
                "luminance": [-0.2, 0, 0, 0, 0, 0, 0, 0],
                "futureHsl": 1
            }
        }));
        let sectors = hsl_sectors_from_color_grading(&grading);
        assert_eq!(sectors.hue[0], 16.0);
        assert_eq!(sectors.hue[1], 8.0);
        assert_eq!(sectors.hue[2], 0.0);
        assert!((sectors.saturation[0] - 0.4).abs() < 1e-12);
        assert_eq!(sectors.saturation[1], 0.0);
        assert!((sectors.luminance[0] + 0.2).abs() < 1e-12);

        assert_eq!(
            hsl_sectors_from_color_grading(&ClipColorGrading::default()),
            HslSectors::default()
        );

        // Hand-built carrier: non-finite neutral, finite clamped.
        let wild = ClipColorGrading {
            hsl: Some(HslValues {
                hue: vec![f64::NAN, 999.0],
                saturation: vec![f64::INFINITY],
                luminance: vec![-5.0],
                extra: std::collections::BTreeMap::new(),
            }),
            ..ClipColorGrading::default()
        };
        let wild_sectors = hsl_sectors_from_color_grading(&wild);
        assert_eq!(wild_sectors.hue[0], 0.0);
        assert_eq!(wild_sectors.hue[1], 180.0);
        assert_eq!(wild_sectors.saturation[0], 0.0);
        assert_eq!(wild_sectors.luminance[0], -1.0);

        // Merge overwrites only `hsl`, preserving top-level fields,
        // the top-level extra, and the HslValues extra.
        let custom = HslSectors {
            hue: [30.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            saturation: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, -0.25, 0.0],
            luminance: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.5],
        };
        let merged = with_hsl_sectors(&grading, &custom);
        assert_eq!(merged.temperature, Some(10.0));
        assert_eq!(merged.extra.get("futureTop"), Some(&serde_json::json!(true)));
        let hsl = merged.hsl.as_ref().expect("hsl written");
        assert_eq!(hsl.hue.len(), HSL_SECTOR_COUNT);
        assert_eq!(hsl.hue[0], 30.0);
        assert_eq!(hsl.saturation[6], -0.25);
        assert_eq!(hsl.luminance[7], 0.5);
        assert_eq!(hsl.extra.get("futureHsl"), Some(&serde_json::json!(1)));
        assert_eq!(hsl_sectors_from_color_grading(&merged), custom);
    }

    #[test]
    fn hsl_sectors_scalar_mean_matches_t2550_collapse() {
        let sectors = HslSectors {
            hue: [16.0, 8.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            saturation: [0.4, 0.2, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            luminance: [-0.2, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        };
        let mean = sectors.scalar_mean();
        assert!((mean.hue_shift_deg - 3.0).abs() < 1e-12, "{}", mean.hue_shift_deg);
        assert!((mean.saturation - 0.075).abs() < 1e-12, "{}", mean.saturation);
        assert!((mean.lightness + 0.025).abs() < 1e-12, "{}", mean.lightness);
    }

    #[test]
    fn hsl_sectors_export_chain_identity_and_segment() {
        // Identity short-circuits before any path validation.
        assert_eq!(
            hsl_sectors_export_filter_chain(&HslSectors::default(), ""),
            Ok(None)
        );
        let sectors = HslSectors {
            luminance: [0.25, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            ..HslSectors::default()
        };
        assert_eq!(
            hsl_sectors_export_filter_chain(&sectors, "look.cube"),
            Ok(Some("lut3d='look.cube'".to_string()))
        );
        assert_eq!(
            hsl_sectors_export_filter_chain(&sectors, ""),
            Err("LUT cube path must not be empty".to_string())
        );
    }

    #[test]
    fn hsl_sectors_section_render_smoke_leaves_in_range_state_unchanged() {
        let ctx = egui::Context::default();
        let mut sectors = HslSectors::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_hsl_sectors_section(ui, &mut sectors);
            });
        });
        assert_eq!(sectors, HslSectors::default());

        let mut custom = HslSectors {
            hue: [10.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            saturation: [0.0, 0.25, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            luminance: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, -0.5],
        };
        let expected = custom;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_hsl_sectors_section(ui, &mut custom);
            });
        });
        assert_eq!(custom, expected);
        assert!(HSL_SECTORS_EXPORT_NOTE_LABEL.contains("not wired"));
    }
}
