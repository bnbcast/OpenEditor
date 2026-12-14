//! Effects panel (T530): brightness / contrast / saturation / blur
//! state, egui sliders, and pure ffmpeg filter-string builders.
//!
//! Editing mutates [`EffectState`] in place. [`build_eq_filter`] builds
//! one state's filter fragment; [`ffmpeg_filter_chain`] joins a slice
//! of states (in slice order) into one export-time `-vf` value.
//! Neither is wired into any argv yet (see "Export wiring gap" below),
//! and there is no preview-time application: the native preview
//! uploads raw decoded frames as egui textures with no
//! shader/colour-correction path, and the adjustments are not fed
//! into the preview grab filter either — so they are export-only
//! (v1) and not visible in preview. [`EffectState::to_preview_adjust_params`]
//! remains available for a future shader-style
//! `[brightness, contrast, saturation]` triple.
//!
//! Mapping to ffmpeg `eq` units (the web editor's normalised units are
//! brightness `-1..=1`, contrast/saturation `0..=3`; here the neutral
//! centred UI ranges map linearly onto the `eq` defaults):
//!
//! | UI field      | UI range    | ffmpeg `eq` value        |
//! |---------------|-------------|--------------------------|
//! | `brightness`  | `-100..=100`| `brightness / 100` (`-1..=1`, default `0`) |
//! | `contrast`    | `-100..=100`| `1 + contrast / 100` (`0..=2`, default `1`) |
//! | `saturation`  | `-100..=100`| `1 + saturation / 100` (`0..=2`, default `1`) |
//! | `blur_px`     | `0..=100`   | `gblur=sigma=<blur_px>` (1:1, px sigma) |
//!
//! There is deliberately no hue field, so [`build_eq_filter`] never emits
//! a `hue=` segment; saturation lives in `eq=saturation=..`. A hue-rotation
//! slider (ffmpeg `hue=h=<degrees>`) is future work alongside a `hue`
//! field.
//!
//! Export chain ([`ffmpeg_filter_chain`]): each enabled, non-neutral
//! [`EffectState`] contributes its [`build_eq_filter`] fragment, in
//! slice order, joined with `,`; disabled/neutral states contribute
//! nothing, and an empty result is `None`. Blur reuses the existing
//! `blur_px` -> `gblur=sigma=` mapping (the field is defined 1:1 as
//! the `gblur` sigma — see the table above), not a divergent
//! `boxblur=` token. There are no fields/kinds for grayscale, sepia,
//! invert, vignette, hue, grain or sharpen in [`EffectState`], so
//! they are unsupported and skipped by construction: the chain never
//! emits `hue=s=0`, a sepia `colorchannelmixer=` matrix, `negate`, or
//! `vignette=`. (Greyscale is approximated the existing way:
//! `saturation = -100` -> `eq` `saturation=0`.) Likewise
//! [`EffectState`] has no raw/custom filter-string field, so there is
//! deliberately no passthrough helper for one.
//!
//! Export wiring gap (honest status): no export builder accepts this
//! chain today. `editor-core`'s `build_args` hardcodes
//! `-vf scale=out_color_matrix=bt709:out_range=tv` and reads no
//! vf/filter key from its ctx/settings, and the native `export.rs`
//! argv builder hardcodes the same `-vf`. An integrator must add an
//! extra-vf option there (e.g. append `,<chain>` after the `scale=`
//! segment) before export actually applies these effects; passing
//! the chain through the current ctx would be silently ignored.
//!
//! Wire-up in the app crate: hold an `EffectState` field and, inside any
//! panel/window, call [`render_effects_panel`]:
//!
//! ```ignore
//! egui::SidePanel::right("effects_panel").show(ctx, |ui| {
//!     effects::render_effects_panel(ui, &mut self.effects);
//! });
//! ```

use egui::{Slider, Ui};

/// Minimum brightness / contrast / saturation slider value.
pub const MIN_ADJUSTMENT: f32 = -100.0;
/// Maximum brightness / contrast / saturation slider value.
pub const MAX_ADJUSTMENT: f32 = 100.0;
/// Minimum blur, in px (no blur).
pub const MIN_BLUR_PX: f32 = 0.0;
/// Maximum blur, in px (matches the web blur effect's `radius: 0..=100`).
pub const MAX_BLUR_PX: f32 = 100.0;

/// Clamp a brightness/contrast/saturation slider value into `-100..=100`.
///
/// Non-finite input falls back to the neutral `0.0`.
pub fn clamp_adjustment(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(MIN_ADJUSTMENT, MAX_ADJUSTMENT)
    } else {
        0.0
    }
}

/// Clamp a brightness value into `-100..=100` (see [`clamp_adjustment`]).
pub fn clamp_brightness(value: f32) -> f32 {
    clamp_adjustment(value)
}

/// Clamp a contrast value into `-100..=100` (see [`clamp_adjustment`]).
pub fn clamp_contrast(value: f32) -> f32 {
    clamp_adjustment(value)
}

/// Clamp a saturation value into `-100..=100` (see [`clamp_adjustment`]).
pub fn clamp_saturation(value: f32) -> f32 {
    clamp_adjustment(value)
}

/// Clamp a blur radius into `0..=100` px.
///
/// Non-finite input falls back to no blur (`0.0`).
pub fn clamp_blur_px(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(MIN_BLUR_PX, MAX_BLUR_PX)
    } else {
        0.0
    }
}

/// Brightness / contrast / saturation / blur adjustments for one clip.
///
/// Slider units are centred percent-style points: the three adjustments
/// run `-100..=100` with `0` neutral, `blur_px` runs `0..=100` with `0`
/// neutral. [`Self::default`] is the neutral, enabled state.
#[derive(Clone, Debug, PartialEq)]
pub struct EffectState {
    /// Brightness adjustment, `-100..=100` (`0` neutral).
    pub brightness: f32,
    /// Contrast adjustment, `-100..=100` (`0` neutral).
    pub contrast: f32,
    /// Saturation adjustment, `-100..=100` (`0` neutral; `-100` greyscale).
    pub saturation: f32,
    /// Gaussian blur radius in px, `0..=100` (`0` neutral). Used 1:1 as
    /// the ffmpeg `gblur` sigma.
    pub blur_px: f32,
    /// Master on/off switch; when `false` every adjustment is inert
    /// ([`build_eq_filter`] returns `None`, preview params are neutral).
    pub enabled: bool,
}

impl Default for EffectState {
    fn default() -> Self {
        Self {
            brightness: 0.0,
            contrast: 0.0,
            saturation: 0.0,
            blur_px: 0.0,
            enabled: true,
        }
    }
}

impl EffectState {
    /// Create a neutral, enabled state (same as [`Self::default`]).
    pub fn new() -> Self {
        Self::default()
    }

    /// Clamp every numeric field into its valid range in place.
    ///
    /// Non-finite values fall back to neutral (`0.0`); `enabled` is
    /// left untouched.
    pub fn sanitize(&mut self) {
        self.brightness = clamp_brightness(self.brightness);
        self.contrast = clamp_contrast(self.contrast);
        self.saturation = clamp_saturation(self.saturation);
        self.blur_px = clamp_blur_px(self.blur_px);
    }

    /// Restore the neutral defaults, including `enabled = true`.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// `[brightness, contrast, saturation]` packed in ffmpeg `eq` units
    /// (see the module mapping table), for later `vf`/`eq` or preview
    /// shader use. Blur is not packed here — it only appears in
    /// [`build_eq_filter`] as `gblur`.
    ///
    /// Values are sanitized on the fly (the struct is not mutated); a
    /// disabled state packs the neutral `[0.0, 1.0, 1.0]` regardless of
    /// the stored slider values.
    pub fn to_preview_adjust_params(&self) -> [f32; 3] {
        if !self.enabled {
            return [0.0, 1.0, 1.0];
        }
        [
            clamp_brightness(self.brightness) / 100.0,
            1.0 + clamp_contrast(self.contrast) / 100.0,
            1.0 + clamp_saturation(self.saturation) / 100.0,
        ]
    }
}

/// Format a finite ffmpeg numeric value compactly: up to 4 decimal
/// places, trailing zeros (and a bare dot) trimmed, `-0` normalised to
/// `0`. E.g. `0.25`, `1.2`, `0.7`, `2`, `-1`.
fn format_ffmpeg_number(value: f32) -> String {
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

/// Build the ffmpeg video-filter fragment for `state`, e.g.
/// `"eq=brightness=0.25:contrast=1.2:saturation=0.7,gblur=sigma=4"`.
///
/// Pure: `state` is sanitized on a copy, never mutated. Returns `None`
/// when the state is disabled or fully neutral. Otherwise emits an
/// `eq=` segment listing only the non-neutral `eq` parameters (default
/// parameters are omitted, mirroring ffmpeg's own defaults) and/or a
/// `gblur=sigma=<blur_px>` segment when `blur_px > 0`, joined with `,`
/// so the result can sit inside a `-vf` chain. No `hue=` segment is
/// ever emitted — there is no hue field (see the module docs).
pub fn build_eq_filter(state: &EffectState) -> Option<String> {
    if !state.enabled {
        return None;
    }
    let mut clean = state.clone();
    clean.sanitize();
    let params = clean.to_preview_adjust_params();

    let mut eq_parts: Vec<String> = Vec::new();
    if clean.brightness != 0.0 {
        eq_parts.push(format!(
            "brightness={}",
            format_ffmpeg_number(params[0])
        ));
    }
    if clean.contrast != 0.0 {
        eq_parts.push(format!("contrast={}", format_ffmpeg_number(params[1])));
    }
    if clean.saturation != 0.0 {
        eq_parts.push(format!(
            "saturation={}",
            format_ffmpeg_number(params[2])
        ));
    }

    let mut segments: Vec<String> = Vec::new();
    if !eq_parts.is_empty() {
        segments.push(format!("eq={}", eq_parts.join(":")));
    }
    if clean.blur_px > 0.0 {
        segments.push(format!(
            "gblur=sigma={}",
            format_ffmpeg_number(clean.blur_px)
        ));
    }

    if segments.is_empty() {
        None
    } else {
        Some(segments.join(","))
    }
}

/// Build one export-time ffmpeg `-vf` chain from a slice of effect
/// states, e.g.
/// `"eq=brightness=0.25:contrast=1.2:saturation=0.7,gblur=sigma=4,eq=saturation=1.5"`.
///
/// Deterministic: states contribute in slice order, each via
/// [`build_eq_filter`] (so the mapping, the slider clamps —
/// brightness `-100..=100` -> `eq` `-1..=1`, contrast -> `0..=2`,
/// saturation -> `0..=2`, within ffmpeg `eq`'s `0..=3` saturation
/// range, blur `0..=100` -> `gblur=sigma=` — and the `%.4f`-trimmed
/// formatting are exactly the single-state builder's), joined with
/// `,`. Disabled or fully neutral states contribute nothing (their
/// values are inert; kinds with no [`EffectState`] field —
/// grayscale, sepia, invert, vignette, hue, grain, sharpen — are
/// unsupported and never emitted), and the result is `None` when
/// nothing remains, including for an empty slice. Pure: the slice
/// is never mutated.
///
/// Export-only v1: no preview-time application exists (see the
/// module docs), and no export argv builder accepts the chain yet —
/// `editor-core`'s `build_args` (and the native `export.rs` builder)
/// hardcode `-vf scale=out_color_matrix=bt709:out_range=tv` with no
/// vf/filter ctx key, so an integrator must wire the chain in there
/// (e.g. appended after that `scale=` segment) for it to apply.
pub fn ffmpeg_filter_chain(effects: &[EffectState]) -> Option<String> {
    let segments: Vec<String> = effects
        .iter()
        .filter_map(|state| build_eq_filter(state))
        .collect();
    if segments.is_empty() {
        None
    } else {
        Some(segments.join(","))
    }
}

/// Render the effects controls into an existing `ui`: an enable
/// checkbox, one slider per adjustment (with its value shown), and a
/// Reset button restoring the defaults. Sliders are greyed out while
/// disabled. Mutates `state` in place (state only, no side effects);
/// values are sanitized before and after the widgets run.
pub fn render_effects_panel(ui: &mut Ui, state: &mut EffectState) {
    state.sanitize();

    ui.heading("Effects");
    ui.separator();
    ui.checkbox(&mut state.enabled, "Enabled");
    ui.add_space(4.0);

    let enabled = state.enabled;
    ui.add_enabled(
        enabled,
        Slider::new(&mut state.brightness, MIN_ADJUSTMENT..=MAX_ADJUSTMENT)
            .text("Brightness")
            .clamping(egui::SliderClamping::Always)
            .show_value(true)
            .custom_formatter(|v, _| format!("{v:+.0}")),
    );
    ui.add_enabled(
        enabled,
        Slider::new(&mut state.contrast, MIN_ADJUSTMENT..=MAX_ADJUSTMENT)
            .text("Contrast")
            .clamping(egui::SliderClamping::Always)
            .show_value(true)
            .custom_formatter(|v, _| format!("{v:+.0}")),
    );
    ui.add_enabled(
        enabled,
        Slider::new(&mut state.saturation, MIN_ADJUSTMENT..=MAX_ADJUSTMENT)
            .text("Saturation")
            .clamping(egui::SliderClamping::Always)
            .show_value(true)
            .custom_formatter(|v, _| format!("{v:+.0}")),
    );
    ui.add_enabled(
        enabled,
        Slider::new(&mut state.blur_px, MIN_BLUR_PX..=MAX_BLUR_PX)
            .text("Blur")
            .clamping(egui::SliderClamping::Always)
            .show_value(true)
            .custom_formatter(|v, _| format!("{v:.0} px")),
    );

    ui.add_space(4.0);
    if ui.button("Reset").clicked() {
        state.reset();
    }

    state.sanitize();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(brightness: f32, contrast: f32, saturation: f32, blur_px: f32) -> EffectState {
        EffectState {
            brightness,
            contrast,
            saturation,
            blur_px,
            enabled: true,
        }
    }

    // --- state: defaults / sanitize / reset ------------------------------

    #[test]
    fn defaults_are_neutral_and_enabled() {
        let s = EffectState::default();
        assert_eq!(s.brightness, 0.0);
        assert_eq!(s.contrast, 0.0);
        assert_eq!(s.saturation, 0.0);
        assert_eq!(s.blur_px, 0.0);
        assert!(s.enabled);
        assert_eq!(EffectState::new(), s);
    }

    #[test]
    fn sanitize_clamps_each_field_into_range() {
        let mut s = state(150.0, -150.0, 101.0, 250.0);
        s.sanitize();
        assert_eq!(s.brightness, MAX_ADJUSTMENT);
        assert_eq!(s.contrast, MIN_ADJUSTMENT);
        assert_eq!(s.saturation, MAX_ADJUSTMENT);
        assert_eq!(s.blur_px, MAX_BLUR_PX);

        let mut s = state(-150.0, 150.0, -101.0, -5.0);
        s.sanitize();
        assert_eq!(s.brightness, MIN_ADJUSTMENT);
        assert_eq!(s.contrast, MAX_ADJUSTMENT);
        assert_eq!(s.saturation, MIN_ADJUSTMENT);
        assert_eq!(s.blur_px, MIN_BLUR_PX);
    }

    #[test]
    fn sanitize_leaves_in_range_values_unchanged() {
        let mut s = state(-100.0, 33.5, 100.0, 42.25);
        s.sanitize();
        assert_eq!(s, state(-100.0, 33.5, 100.0, 42.25));
    }

    #[test]
    fn sanitize_non_finite_falls_back_to_neutral_per_field() {
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut s = state(bad, bad, bad, bad);
            s.sanitize();
            assert_eq!(s.brightness, 0.0, "brightness {bad}");
            assert_eq!(s.contrast, 0.0, "contrast {bad}");
            assert_eq!(s.saturation, 0.0, "saturation {bad}");
            assert_eq!(s.blur_px, 0.0, "blur {bad}");
        }
        assert_eq!(clamp_brightness(f32::NAN), 0.0);
        assert_eq!(clamp_contrast(999.0), MAX_ADJUSTMENT);
        assert_eq!(clamp_saturation(-999.0), MIN_ADJUSTMENT);
        assert_eq!(clamp_blur_px(f32::INFINITY), 0.0);
    }

    #[test]
    fn sanitize_does_not_touch_enabled() {
        let mut s = state(999.0, 0.0, 0.0, 0.0);
        s.enabled = false;
        s.sanitize();
        assert!(!s.enabled);
        assert_eq!(s.brightness, MAX_ADJUSTMENT);
    }

    #[test]
    fn reset_restores_defaults_including_enabled() {
        let mut s = state(80.0, -40.0, 25.0, 12.0);
        s.enabled = false;
        s.reset();
        assert_eq!(s, EffectState::default());
    }

    // --- preview adjust params -------------------------------------------

    #[test]
    fn preview_params_default_is_ffmpeg_neutral() {
        assert_eq!(EffectState::default().to_preview_adjust_params(), [0.0, 1.0, 1.0]);
    }

    #[test]
    fn preview_params_map_sliders_to_eq_units() {
        let p = state(50.0, 20.0, -30.0, 9.0).to_preview_adjust_params();
        assert!((p[0] - 0.5).abs() < 1e-6, "{p:?}");
        assert!((p[1] - 1.2).abs() < 1e-6, "{p:?}");
        assert!((p[2] - 0.7).abs() < 1e-6, "{p:?}");
    }

    #[test]
    fn preview_params_disabled_is_neutral_despite_values() {
        let mut s = state(50.0, 20.0, -30.0, 9.0);
        s.enabled = false;
        assert_eq!(s.to_preview_adjust_params(), [0.0, 1.0, 1.0]);
    }

    #[test]
    fn preview_params_sanitize_out_of_range_and_non_finite() {
        let p = state(999.0, -999.0, f32::NAN, 0.0).to_preview_adjust_params();
        assert!((p[0] - 1.0).abs() < 1e-6, "{p:?}");
        assert!((p[1] - 0.0).abs() < 1e-6, "{p:?}");
        assert!((p[2] - 1.0).abs() < 1e-6, "{p:?}");
    }

    // --- ffmpeg filter string --------------------------------------------

    #[test]
    fn build_filter_disabled_is_none() {
        let mut s = state(50.0, 20.0, -30.0, 4.0);
        s.enabled = false;
        assert_eq!(build_eq_filter(&s), None);
    }

    #[test]
    fn build_filter_defaults_is_none() {
        assert_eq!(build_eq_filter(&EffectState::default()), None);
        assert_eq!(build_eq_filter(&state(0.0, 0.0, 0.0, 0.0)), None);
    }

    #[test]
    fn build_filter_all_fields_exact_string() {
        let s = state(25.0, 20.0, -30.0, 4.0);
        assert_eq!(
            build_eq_filter(&s).as_deref(),
            Some("eq=brightness=0.25:contrast=1.2:saturation=0.7,gblur=sigma=4")
        );
    }

    #[test]
    fn build_filter_omits_default_eq_params_individually() {
        assert_eq!(
            build_eq_filter(&state(-10.0, 0.0, 0.0, 0.0)).as_deref(),
            Some("eq=brightness=-0.1")
        );
        assert_eq!(
            build_eq_filter(&state(0.0, 20.0, 0.0, 0.0)).as_deref(),
            Some("eq=contrast=1.2")
        );
        assert_eq!(
            build_eq_filter(&state(0.0, 0.0, 50.0, 0.0)).as_deref(),
            Some("eq=saturation=1.5")
        );
    }

    #[test]
    fn build_filter_blur_only_emits_gblur_without_eq() {
        assert_eq!(
            build_eq_filter(&state(0.0, 0.0, 0.0, 2.5)).as_deref(),
            Some("gblur=sigma=2.5")
        );
    }

    #[test]
    fn build_filter_extremes_map_to_ffmpeg_bounds() {
        assert_eq!(
            build_eq_filter(&state(-100.0, -100.0, 100.0, 100.0)).as_deref(),
            Some("eq=brightness=-1:contrast=0:saturation=2,gblur=sigma=100")
        );
    }

    #[test]
    fn build_filter_sanitizes_copy_without_mutating_input() {
        let s = state(200.0, 0.0, 0.0, 999.0);
        assert_eq!(
            build_eq_filter(&s).as_deref(),
            Some("eq=brightness=1,gblur=sigma=100")
        );
        assert_eq!(s.brightness, 200.0, "input untouched");
        assert_eq!(s.blur_px, 999.0, "input untouched");
    }

    #[test]
    fn build_filter_non_finite_is_neutral_and_none() {
        let s = state(f32::NAN, f32::INFINITY, f32::NAN, f32::INFINITY);
        assert_eq!(build_eq_filter(&s), None);
    }

    #[test]
    fn build_filter_never_emits_hue_segment() {
        // No hue field exists; saturation must not leak into hue=h=...
        let filter = build_eq_filter(&state(10.0, 10.0, 80.0, 3.0)).expect("non-neutral");
        assert!(filter.contains("saturation="), "{filter}");
        assert!(!filter.contains("hue="), "{filter}");
    }

    // --- export filter chain (ffmpeg_filter_chain) -------------------------

    #[test]
    fn chain_empty_slice_is_none() {
        assert_eq!(ffmpeg_filter_chain(&[]), None);
    }

    #[test]
    fn chain_all_skipped_is_none() {
        // Disabled, neutral and non-finite (sanitized to neutral)
        // states are unsupported/inert here and contribute nothing.
        let mut disabled = state(50.0, 20.0, -30.0, 4.0);
        disabled.enabled = false;
        let states = [
            EffectState::default(),
            disabled,
            state(f32::NAN, f32::INFINITY, 0.0, 0.0),
        ];
        assert_eq!(ffmpeg_filter_chain(&states), None);
    }

    #[test]
    fn chain_single_state_exact_string() {
        let s = state(25.0, 20.0, -30.0, 4.0);
        assert_eq!(
            ffmpeg_filter_chain(&[s]).as_deref(),
            Some("eq=brightness=0.25:contrast=1.2:saturation=0.7,gblur=sigma=4")
        );
    }

    #[test]
    fn chain_clamps_to_ffmpeg_bounds_and_formats_trimmed() {
        // Sliders clamp first, so eq lands in brightness -1..=1,
        // contrast 0..=2, saturation 0..=2 (within ffmpeg eq's
        // 0..=3), blur 999 -> sigma=100; numbers are %.4f-trimmed
        // ("1"/"0"/"2"/"100", never "1.0000").
        let s = state(200.0, -200.0, 200.0, 999.0);
        assert_eq!(
            ffmpeg_filter_chain(std::slice::from_ref(&s)).as_deref(),
            Some("eq=brightness=1:contrast=0:saturation=2,gblur=sigma=100")
        );
        assert_eq!(s.brightness, 200.0, "input slice untouched");
        assert_eq!(s.blur_px, 999.0, "input slice untouched");
        // Fractional values keep only their needed digits.
        assert_eq!(
            ffmpeg_filter_chain(&[state(10.0, 0.0, 0.0, 2.5)]).as_deref(),
            Some("eq=brightness=0.1,gblur=sigma=2.5")
        );
    }

    #[test]
    fn chain_preserves_slice_order() {
        let bright = state(10.0, 0.0, 0.0, 0.0);
        let blur = state(0.0, 0.0, 0.0, 3.0);
        assert_eq!(
            ffmpeg_filter_chain(&[bright.clone(), blur.clone()]).as_deref(),
            Some("eq=brightness=0.1,gblur=sigma=3")
        );
        assert_eq!(
            ffmpeg_filter_chain(&[blur, bright]).as_deref(),
            Some("gblur=sigma=3,eq=brightness=0.1")
        );
    }

    #[test]
    fn chain_skips_disabled_and_neutral_between_states() {
        let mut disabled = state(0.0, 0.0, 50.0, 9.0);
        disabled.enabled = false;
        let states = [
            state(10.0, 0.0, 0.0, 0.0),
            disabled,
            EffectState::default(),
            state(0.0, 0.0, 50.0, 0.0),
        ];
        assert_eq!(
            ffmpeg_filter_chain(&states).as_deref(),
            Some("eq=brightness=0.1,eq=saturation=1.5")
        );
    }

    #[test]
    fn chain_combined_exact_string() {
        let states = [
            state(25.0, 20.0, -30.0, 4.0),
            state(0.0, 0.0, 50.0, 0.0),
            state(0.0, 0.0, 0.0, 2.5),
        ];
        assert_eq!(
            ffmpeg_filter_chain(&states).as_deref(),
            Some(
                "eq=brightness=0.25:contrast=1.2:saturation=0.7,gblur=sigma=4,\
                 eq=saturation=1.5,gblur=sigma=2.5"
            )
        );
    }

    #[test]
    fn chain_greyscale_via_saturation_zero_and_no_unsupported_tokens() {
        // No grayscale/sepia/invert/vignette/hue fields exist on
        // EffectState, so those kinds are skipped by construction;
        // greyscale is the existing saturation=-100 -> eq
        // saturation=0 approximation. Blur stays the documented
        // gblur mapping, never a boxblur token.
        let chain =
            ffmpeg_filter_chain(&[state(10.0, 10.0, -100.0, 3.0)]).expect("non-neutral");
        assert_eq!(chain, "eq=brightness=0.1:contrast=1.1:saturation=0,gblur=sigma=3");
        for token in ["hue=", "negate", "colorchannelmixer=", "vignette=", "boxblur="] {
            assert!(!chain.contains(token), "{token} in {chain}");
        }
    }
}
