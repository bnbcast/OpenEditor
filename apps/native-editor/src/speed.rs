//! Clip speed panel state (T553): playback rate, reverse and
//! pitch-correction toggles, an egui panel for editing them, and pure
//! effective-duration math.
//!
//! State only: editing mutates [`SpeedState`] in place — there are
//! deliberately **no converters** to the project model yet (this is
//! editor-panel state, like `effects::EffectState`). When the
//! preview/export wiring lands, the integrator can map the fields onto
//! `crate::model::Clip`'s `speed` / `reversed` / `pitch_correction` and
//! use [`SpeedState::effective_duration`] to resize the clip:
//! `effective = source_duration / rate` (so `rate > 1` shortens the
//! clip, `rate < 1` lengthens it). Reversing changes only playback
//! direction and pitch correction only audio handling, so neither
//! affects the effective duration's magnitude.
//!
//! Wire-up in the app crate: hold a [`SpeedState`] field and, inside any
//! panel/window, call [`render_speed_panel`]:
//!
//! ```ignore
//! egui::SidePanel::right("speed_panel").show(ctx, |ui| {
//!     speed::render_speed_panel(ui, &mut self.speed);
//! });
//! ```

use egui::{Slider, Ui};

/// Minimum playback rate offered by the panel (`0.1×`).
pub const MIN_RATE: f64 = 0.1;
/// Maximum playback rate offered by the panel (`4×`).
pub const MAX_RATE: f64 = 4.0;
/// Default (normal) playback rate, `1.0×`.
pub const DEFAULT_RATE: f64 = 1.0;

/// Preset playback rates offered as panel buttons, in ascending order.
pub const PRESETS: [f64; 6] = [0.25, 0.5, 1.0, 1.5, 2.0, 4.0];

/// Clamp a playback rate into `0.1..=4.0`.
///
/// Non-finite input (`NaN`, `+inf`, `-inf`) falls back to
/// [`DEFAULT_RATE`] (`1.0×`).
pub fn clamp_rate(rate: f64) -> f64 {
    if rate.is_finite() {
        rate.clamp(MIN_RATE, MAX_RATE)
    } else {
        DEFAULT_RATE
    }
}

/// Effective (timeline) duration in seconds for a piece of source media
/// at `rate`: `source_duration_sec / clamped_rate`. E.g. 10s of source
/// at `2.0×` occupies 5s; at `0.5×` it occupies 20s.
///
/// Pure: the rate is clamped on the fly via [`clamp_rate`] (non-finite
/// rate falls back to `1.0×`). A non-finite or non-positive source
/// duration yields `0.0`.
pub fn effective_duration(source_duration_sec: f64, rate: f64) -> f64 {
    if source_duration_sec.is_finite() && source_duration_sec > 0.0 {
        source_duration_sec / clamp_rate(rate)
    } else {
        0.0
    }
}

/// Playback speed settings for one clip.
///
/// `rate` is expected to stay within `0.1..=4.0`; call [`Self::sanitize`]
/// after any untrusted edit (the panel does this before and after its
/// widgets run, and [`Self::effective_duration`] clamps on the fly
/// without mutating). [`Self::default`] is normal forward playback:
/// `1.0×`, not reversed, pitch-corrected.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpeedState {
    /// Playback rate multiplier, `0.1..=4.0` after sanitising
    /// (`1.0` = normal speed; above `1.0` is faster/shorter).
    pub rate: f64,
    /// Play backwards. Direction only — does not change the effective
    /// duration produced by [`Self::effective_duration`].
    pub reverse: bool,
    /// Keep audio pitch natural when the rate differs from `1.0×`
    /// (time-stretch instead of resample). Defaults to `true`.
    pub pitch_correct: bool,
}

impl Default for SpeedState {
    fn default() -> Self {
        Self {
            rate: DEFAULT_RATE,
            reverse: false,
            pitch_correct: true,
        }
    }
}

impl SpeedState {
    /// Create a state, clamping `rate` into `0.1..=4.0` (non-finite
    /// falls back to [`DEFAULT_RATE`]); the toggles are taken as given.
    /// For the neutral state use [`Self::default`].
    pub fn new(rate: f64, reverse: bool, pitch_correct: bool) -> Self {
        Self {
            rate: clamp_rate(rate),
            reverse,
            pitch_correct,
        }
    }

    /// Create a forward, pitch-corrected state at `rate` (clamped via
    /// [`Self::new`]).
    pub fn with_rate(rate: f64) -> Self {
        Self::new(rate, false, true)
    }

    /// Clamp `rate` into `0.1..=4.0` in place (non-finite -> `1.0`);
    /// `reverse`/`pitch_correct` are left untouched.
    pub fn sanitize(&mut self) {
        self.rate = clamp_rate(self.rate);
    }

    /// Restore the defaults: `1.0×`, forward, pitch-corrected.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Set the rate, clamped into `0.1..=4.0` (non-finite -> `1.0`).
    pub fn set_rate(&mut self, rate: f64) {
        self.rate = clamp_rate(rate);
    }

    /// Whether the (on-the-fly clamped) rate matches `preset`, within
    /// `1e-9`. Used to highlight the active preset button.
    pub fn is_preset(&self, preset: f64) -> bool {
        (clamp_rate(self.rate) - preset).abs() < 1e-9
    }

    /// The entry of [`PRESETS`] matching the (on-the-fly clamped) rate,
    /// or `None` when the rate is between presets.
    pub fn selected_preset(&self) -> Option<f64> {
        PRESETS.iter().copied().find(|preset| self.is_preset(*preset))
    }

    /// Effective (timeline) duration in seconds of
    /// `source_duration_sec` of source media at this state's rate:
    /// `source_duration_sec / clamped_rate` (see the free function
    /// [`effective_duration`]).
    ///
    /// Pure: `self` is not mutated (the rate is clamped on the fly, so
    /// an unsanitised `rate` of `100.0` behaves as `4.0×`).
    /// `reverse` and `pitch_correct` do not affect the result.
    pub fn effective_duration(&self, source_duration_sec: f64) -> f64 {
        effective_duration(source_duration_sec, self.rate)
    }
}

/// Render the speed controls into an existing `ui`: a rate slider
/// (`0.1..=4.0`, value shown), one button per entry of [`PRESETS`]
/// (highlighted while its rate is active), Reverse and Pitch correct
/// checkboxes, and a Reset button restoring the defaults.
///
/// Mutates `state` in place (state only, no side effects); the rate is
/// sanitized before and after the widgets run.
pub fn render_speed_panel(ui: &mut Ui, state: &mut SpeedState) {
    state.sanitize();

    ui.heading("Speed");
    ui.separator();

    ui.add(
        Slider::new(&mut state.rate, MIN_RATE..=MAX_RATE)
            .text("Speed")
            .clamping(egui::SliderClamping::Always)
            .show_value(true)
            .custom_formatter(|v, _| format!("{v:.2}×")),
    );

    ui.label("Presets");
    ui.horizontal(|ui| {
        for preset in PRESETS {
            let selected = state.is_preset(preset);
            if ui.selectable_label(selected, format!("{preset}×")).clicked() {
                state.rate = preset;
            }
        }
    });

    ui.checkbox(&mut state.reverse, "Reverse");
    ui.checkbox(&mut state.pitch_correct, "Pitch correct");

    ui.add_space(4.0);
    if ui.button("Reset").clicked() {
        state.reset();
    }

    state.sanitize();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(rate: f64, reverse: bool, pitch_correct: bool) -> SpeedState {
        SpeedState {
            rate,
            reverse,
            pitch_correct,
        }
    }

    fn approx(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() < 1e-9,
            "expected {expected}, got {actual}"
        );
    }

    // --- state: defaults / sanitize / reset ------------------------------

    #[test]
    fn defaults_are_normal_speed_forward_and_pitch_correct() {
        let s = SpeedState::default();
        assert_eq!(s.rate, 1.0);
        assert_eq!(s.rate, DEFAULT_RATE);
        assert!(!s.reverse);
        assert!(s.pitch_correct);
        const { assert!(MIN_RATE < DEFAULT_RATE && DEFAULT_RATE < MAX_RATE) };
        assert_eq!(s.selected_preset(), Some(1.0));
    }

    #[test]
    fn new_clamps_rate_and_keeps_toggles() {
        assert_eq!(SpeedState::new(2.0, true, false), state(2.0, true, false));
        assert_eq!(SpeedState::new(99.0, false, true).rate, MAX_RATE);
        assert_eq!(SpeedState::new(5.0, false, true).rate, MAX_RATE);
        assert_eq!(SpeedState::new(0.0, false, true).rate, MIN_RATE);
        assert_eq!(SpeedState::new(0.05, false, true).rate, MIN_RATE);
        assert_eq!(SpeedState::new(-3.0, false, true).rate, MIN_RATE);
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                SpeedState::new(bad, true, false),
                state(DEFAULT_RATE, true, false),
                "non-finite rate {bad} falls back to the default rate"
            );
        }
        // with_rate: forward + pitch-corrected at the clamped rate.
        assert_eq!(SpeedState::with_rate(0.5), state(0.5, false, true));
        assert_eq!(SpeedState::with_rate(99.0), state(MAX_RATE, false, true));
        assert_eq!(SpeedState::with_rate(f64::NAN), SpeedState::default());
    }

    #[test]
    fn sanitize_clamps_rate_into_range() {
        let mut s = state(99.0, true, false);
        s.sanitize();
        assert_eq!(s, state(MAX_RATE, true, false));

        let mut s = state(0.0, false, true);
        s.sanitize();
        assert_eq!(s, state(MIN_RATE, false, true));

        let mut s = state(0.099, false, false);
        s.sanitize();
        assert_eq!(s.rate, MIN_RATE);

        let mut s = state(4.001, false, false);
        s.sanitize();
        assert_eq!(s.rate, MAX_RATE);
    }

    #[test]
    fn sanitize_leaves_in_range_values_and_toggles_unchanged() {
        for rate in [MIN_RATE, 0.25, 0.5, 1.0, 1.5, 2.0, 3.75, MAX_RATE] {
            let mut s = state(rate, true, false);
            s.sanitize();
            assert_eq!(s, state(rate, true, false), "rate {rate}");
        }
    }

    #[test]
    fn sanitize_non_finite_falls_back_to_default_rate() {
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let mut s = state(bad, true, false);
            s.sanitize();
            assert_eq!(s.rate, DEFAULT_RATE, "rate {bad}");
            assert_eq!(s.rate, 1.0, "rate {bad}");
            // toggles untouched
            assert!(s.reverse, "reverse {bad}");
            assert!(!s.pitch_correct, "pitch_correct {bad}");
            assert_eq!(clamp_rate(bad), DEFAULT_RATE, "clamp {bad}");
        }
    }

    #[test]
    fn clamp_rate_bounds_and_interior() {
        assert_eq!(clamp_rate(MIN_RATE), MIN_RATE);
        assert_eq!(clamp_rate(MAX_RATE), MAX_RATE);
        assert_eq!(clamp_rate(0.09), MIN_RATE);
        assert_eq!(clamp_rate(0.0), MIN_RATE);
        assert_eq!(clamp_rate(-1.0), MIN_RATE);
        assert_eq!(clamp_rate(4.01), MAX_RATE);
        assert_eq!(clamp_rate(100.0), MAX_RATE);
        assert_eq!(clamp_rate(1.75), 1.75);
        assert_eq!(clamp_rate(0.1 + 1e-12), 0.1 + 1e-12);
    }

    #[test]
    fn set_rate_clamps() {
        let mut s = SpeedState::default();
        s.set_rate(2.0);
        assert_eq!(s.rate, 2.0);
        s.set_rate(99.0);
        assert_eq!(s.rate, MAX_RATE);
        s.set_rate(0.0);
        assert_eq!(s.rate, MIN_RATE);
        s.set_rate(f64::NAN);
        assert_eq!(s.rate, DEFAULT_RATE);
        assert!(!s.reverse && s.pitch_correct, "toggles untouched");
    }

    #[test]
    fn reset_restores_defaults_including_pitch_correct() {
        let mut s = state(0.25, true, false);
        s.reset();
        assert_eq!(s, SpeedState::default());
        assert!(s.pitch_correct);
    }

    // --- presets ----------------------------------------------------------

    #[test]
    fn presets_are_the_specified_rates_in_order() {
        assert_eq!(PRESETS, [0.25, 0.5, 1.0, 1.5, 2.0, 4.0]);
        assert_eq!(PRESETS.len(), 6);
        // Ascending, all within the clamp range, normal speed included.
        for pair in PRESETS.windows(2) {
            assert!(pair[0] < pair[1], "presets ascending: {PRESETS:?}");
        }
        for preset in PRESETS {
            assert!((MIN_RATE..=MAX_RATE).contains(&preset), "preset {preset}");
            assert_eq!(clamp_rate(preset), preset, "preset {preset} unclamped");
        }
        assert!(PRESETS.contains(&DEFAULT_RATE), "1.0× is a preset");
        assert_eq!(PRESETS[PRESETS.len() - 1], MAX_RATE);
    }

    #[test]
    fn selected_preset_matches_clamped_rate() {
        for preset in PRESETS {
            let s = SpeedState::with_rate(preset);
            assert_eq!(s.selected_preset(), Some(preset), "preset {preset}");
            assert!(s.is_preset(preset), "preset {preset}");
            assert!(!s.is_preset(preset + 0.01), "preset {preset}");
        }
        // Between presets: no selection.
        let s = SpeedState::with_rate(1.3);
        assert_eq!(s.selected_preset(), None);
        assert!(!s.is_preset(1.0));
        assert!(!s.is_preset(1.5));
        // Unsanitised rates match by their clamped value.
        assert_eq!(state(99.0, false, true).selected_preset(), Some(MAX_RATE));
        assert_eq!(state(0.0, false, true).selected_preset(), None);
        assert_eq!(state(f64::NAN, false, true).selected_preset(), Some(1.0));
    }

    // --- effective duration ----------------------------------------------

    #[test]
    fn effective_duration_at_presets_is_source_divided_by_rate() {
        // 10s of source at each preset (expected values written out
        // independently of the implementation formula).
        let cases = [
            (0.25, 40.0),
            (0.5, 20.0),
            (1.0, 10.0),
            (1.5, 6.666666666666667),
            (2.0, 5.0),
            (4.0, 2.5),
        ];
        for (rate, expected) in cases {
            let s = SpeedState::with_rate(rate);
            approx(s.effective_duration(10.0), expected);
            approx(effective_duration(10.0, rate), expected);
            // Round-trip: effective × rate recovers the source length.
            approx(s.effective_duration(10.0) * rate, 10.0);
        }
        // Headline cases: 1× is identity, 2× halves, 0.5× doubles.
        assert_eq!(SpeedState::default().effective_duration(7.5), 7.5);
        assert_eq!(SpeedState::with_rate(2.0).effective_duration(7.5), 3.75);
        assert_eq!(SpeedState::with_rate(0.5).effective_duration(7.5), 15.0);
    }

    #[test]
    fn effective_duration_clamps_rate_without_mutating() {
        // Raw, unsanitised values (straight field writes): the getter
        // clamps on the fly and leaves the state untouched.
        let fast = state(100.0, false, true);
        approx(fast.effective_duration(10.0), 2.5); // clamped to 4×
        assert_eq!(fast.rate, 100.0, "pure: input untouched");

        let zero = state(0.0, false, true);
        approx(zero.effective_duration(10.0), 100.0); // clamped to 0.1×
        assert_eq!(zero.rate, 0.0, "pure: input untouched");

        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let s = state(bad, false, true);
            approx(s.effective_duration(10.0), 10.0); // falls back to 1×
            // Pure: input untouched (NaN != NaN, so compare specially).
            assert!(
                s.rate == bad || (s.rate.is_nan() && bad.is_nan()),
                "pure: input untouched for {bad}"
            );
        }
    }

    #[test]
    fn effective_duration_ignores_reverse_and_pitch_correct() {
        let forward = state(2.0, false, true);
        let reversed = state(2.0, true, true);
        let uncorrected = state(2.0, false, false);
        let both = state(2.0, true, false);
        for s in [forward, reversed, uncorrected, both] {
            approx(s.effective_duration(10.0), 5.0);
        }
    }

    #[test]
    fn effective_duration_bad_source_is_zero() {
        let s = SpeedState::with_rate(2.0);
        assert_eq!(s.effective_duration(0.0), 0.0);
        assert_eq!(s.effective_duration(-5.0), 0.0);
        assert_eq!(s.effective_duration(f64::NAN), 0.0);
        assert_eq!(s.effective_duration(f64::INFINITY), 0.0);
        assert_eq!(s.effective_duration(f64::NEG_INFINITY), 0.0);
        // Free-function form, including its own rate clamping.
        assert_eq!(effective_duration(10.0, 2.0), 5.0);
        approx(effective_duration(10.0, 0.0), 100.0);
        approx(effective_duration(10.0, f64::NAN), 10.0);
        assert_eq!(effective_duration(-1.0, 1.0), 0.0);
        assert_eq!(effective_duration(f64::NAN, 1.0), 0.0);
    }

    #[test]
    fn free_and_method_effective_duration_agree() {
        for rate in [0.0, 0.1, 0.25, 1.0, 1.5, 99.0, f64::NAN] {
            let s = state(rate, true, false);
            for source in [0.0, 3.25, 10.0] {
                approx(s.effective_duration(source), effective_duration(source, rate));
            }
        }
    }
}
