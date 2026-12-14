//! Audio mixer panel prototype (T540): per-track gain / mute / solo
//! state, a master gain, pure effective-gain logic, and dB <-> linear
//! conversion helpers.
//!
//! State only: editing mutates [`MixerState`] / [`TrackMixerState`] in
//! place — no playback wiring yet. When the preview/export mixdown
//! lands, feed it [`MixerState::effective_gain_dbs`] (one effective dB
//! per track, in track order) together with
//! [`MixerState::master_linear_gain`], or map a track back onto the
//! project model ([`crate::model::Track`]): `muted`/`soloed` correspond
//! to `Track.muted`/`Track.solo`, and `gain_db` converts to the linear
//! `AudioRack.volume` (1.0 = 0 dB) via [`gain_db_to_linear`].
//!
//! Effective-gain rule (mirrors the web engine's
//! `packages/core/src/audio/track-audibility.ts`, minus solo-safe,
//! which this prototype deliberately omits):
//!
//! ```text
//! audible = !muted && (!any_solo || soloed)
//! ```
//!
//! - Mute always wins: a muted track is silent even if it is soloed.
//! - If any track is soloed, every non-soloed track is silenced.
//! - With no solo anywhere, every unmuted track plays at its own gain.
//!
//! A silenced track's effective gain is [`SILENCE_DB`]
//! (`f32::NEG_INFINITY`); [`gain_db_to_linear`] maps it (and any value
//! `<= -60` dB) to exactly `0.0`, so silenced tracks contribute nothing
//! to a mix. A track faded all the way down but not muted instead
//! reports the finite floor [`MIN_GAIN_DB`] — use
//! [`TrackMixerState::is_audible`] to tell the two apart.
//!
//! Wire-up in the app crate: hold a [`MixerState`] field and, inside
//! any panel/window, call [`render_mixer_panel`]:
//!
//! ```ignore
//! egui::SidePanel::right("mixer_panel").show(ctx, |ui| {
//!     mixer::render_mixer_panel(ui, &mut self.mixer);
//! });
//! ```

use egui::{Slider, Ui};

/// Minimum track/master gain, in dB (fader fully down; treated as
/// silence by [`gain_db_to_linear`]).
pub const MIN_GAIN_DB: f32 = -60.0;
/// Maximum track/master gain, in dB.
pub const MAX_GAIN_DB: f32 = 12.0;
/// Effective gain of a silenced (muted or solo-suppressed) track.
pub const SILENCE_DB: f32 = f32::NEG_INFINITY;

/// Clamp a gain in dB into `-60..=12`.
///
/// Non-finite input (`NaN`, `+inf`, `-inf`) falls back to unity gain
/// (`0.0` dB), mirroring the stored-state sanitizers in
/// `effects`/`inspector`; `-0.0` is normalised to `0.0`. Finite input
/// outside the range saturates at the nearer bound. Note this is the
/// *stored fader* clamp — the pure conversion helpers
/// ([`gain_db_to_linear`] / [`linear_to_gain_db`]) do not clamp their
/// upper end.
pub fn clamp_gain_db(value: f32) -> f32 {
    if value.is_finite() {
        let clamped = value.clamp(MIN_GAIN_DB, MAX_GAIN_DB);
        if clamped == 0.0 {
            0.0
        } else {
            clamped
        }
    } else {
        0.0
    }
}

/// Convert a gain in dB to a linear amplitude multiplier:
/// `10^(db/20)` (so `0` dB -> `1.0`, `+6.02` dB -> `2.0`, `-6.02` dB ->
/// `0.5`).
///
/// Floor guard: any value `<= -60` dB — including [`SILENCE_DB`]
/// (`-inf`, the effective gain of a muted/solo-suppressed track) —
/// yields exactly `0.0` rather than the `0.001` the bare formula would
/// give at `-60`. There is deliberately no upper clamp: this is the
/// pure formula, so e.g. `+20` dB -> `10.0`. `NaN` propagates. Clamp
/// untrusted input with [`clamp_gain_db`] first if a bounded result is
/// required.
pub fn gain_db_to_linear(gain_db: f32) -> f32 {
    if gain_db <= MIN_GAIN_DB {
        0.0
    } else {
        10f32.powf(gain_db / 20.0)
    }
}

/// Convert a linear amplitude multiplier to a gain in dB:
/// `20 * log10(linear)` — the inverse of [`gain_db_to_linear`].
///
/// A non-positive linear gain (silence, or an invalid negative value)
/// yields [`SILENCE_DB`] (`-inf`); there is no upper clamp, so gains
/// above the `+12` dB fader maximum map to values above `+12` dB.
/// `NaN` propagates.
pub fn linear_to_gain_db(linear: f32) -> f32 {
    if linear <= 0.0 {
        SILENCE_DB
    } else {
        20.0 * linear.log10()
    }
}

/// Mixer state for one track: fader gain plus mute/solo toggles.
///
/// `gain_db` is expected to stay within `-60..=12`; call
/// [`Self::sanitize`] after any untrusted edit (the panel does this
/// before and after its widgets run, and the effective-gain getters
/// clamp on the fly without mutating).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrackMixerState {
    /// Fader gain in dB, `-60..=12` (`0` = unity).
    pub gain_db: f32,
    /// Explicit mute. Always wins over solo (see the module docs).
    pub muted: bool,
    /// Solo toggle. When any track is soloed, non-soloed tracks are
    /// silenced.
    pub soloed: bool,
}

impl Default for TrackMixerState {
    fn default() -> Self {
        Self {
            gain_db: 0.0,
            muted: false,
            soloed: false,
        }
    }
}

impl TrackMixerState {
    /// Create a track state, clamping `gain_db` via [`clamp_gain_db`]
    /// (non-finite -> `0.0`).
    pub fn new(gain_db: f32, muted: bool, soloed: bool) -> Self {
        Self {
            gain_db: clamp_gain_db(gain_db),
            muted,
            soloed,
        }
    }

    /// Clamp `gain_db` into `-60..=12` in place (non-finite -> `0.0`);
    /// `muted`/`soloed` are left untouched.
    pub fn sanitize(&mut self) {
        self.gain_db = clamp_gain_db(self.gain_db);
    }

    /// Restore unity gain with mute/solo off.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Whether this track sounds, given whether *any* track (this one
    /// included) is soloed: `!muted && (!any_solo || soloed)`.
    ///
    /// Pass [`any_soloed`] over the whole track list for consistency;
    /// the combination `soloed = true, any_solo = false` is impossible
    /// in that usage but still well-defined here (audible if unmuted).
    pub fn is_audible(&self, any_solo: bool) -> bool {
        !self.muted && (!any_solo || self.soloed)
    }

    /// Whether this track is being silenced *by another track's solo*
    /// (as opposed to its own mute): solo active somewhere, and this
    /// track neither muted nor soloed itself. Useful for dimming a
    /// suppressed channel row in the panel.
    pub fn is_solo_suppressed(&self, any_solo: bool) -> bool {
        any_solo && !self.muted && !self.soloed
    }

    /// Effective gain of this track in dB under the global mute/solo
    /// rule: the (on-the-fly clamped) fader gain when audible,
    /// [`SILENCE_DB`] when muted or solo-suppressed. Pure: `self` is
    /// not mutated.
    pub fn effective_gain_db(&self, any_solo: bool) -> f32 {
        if self.is_audible(any_solo) {
            clamp_gain_db(self.gain_db)
        } else {
            SILENCE_DB
        }
    }

    /// Effective linear gain of this track: `0.0` when silenced,
    /// otherwise [`gain_db_to_linear`] of the clamped fader gain. The
    /// result is always finite and within `0.0..=10^0.6` (~3.98), even
    /// for a dirty (unsanitized) track.
    pub fn effective_linear_gain(&self, any_solo: bool) -> f32 {
        gain_db_to_linear(self.effective_gain_db(any_solo))
    }

    /// This track's own fader gain as a linear multiplier, ignoring
    /// mute/solo entirely (the gain is clamped via
    /// [`clamp_gain_db`] on the fly). Prefer
    /// [`Self::effective_linear_gain`] for mixdown.
    pub fn linear_gain(&self) -> f32 {
        gain_db_to_linear(clamp_gain_db(self.gain_db))
    }
}

/// Whether at least one track in `tracks` is soloed. An empty slice
/// has no solo. (A muted-but-soloed track still counts — it is what
/// silences the others.)
pub fn any_soloed(tracks: &[TrackMixerState]) -> bool {
    tracks.iter().any(|track| track.soloed)
}

/// Pure effective-gain helper: [`TrackMixerState::effective_gain_db`]
/// as a free function, for callers that prefer it over the method.
pub fn effective_gain_db(track: &TrackMixerState, any_solo: bool) -> f32 {
    track.effective_gain_db(any_solo)
}

/// Pure audibility helper: [`TrackMixerState::is_audible`] as a free
/// function.
pub fn is_audible(track: &TrackMixerState, any_solo: bool) -> bool {
    track.is_audible(any_solo)
}

/// Effective gain in dB for every track in `tracks`, in order, under
/// the global mute/solo rule (see the module docs). Silenced tracks
/// report [`SILENCE_DB`].
pub fn effective_gain_dbs(tracks: &[TrackMixerState]) -> Vec<f32> {
    let any_solo = any_soloed(tracks);
    tracks
        .iter()
        .map(|track| track.effective_gain_db(any_solo))
        .collect()
}

/// Whole-mixer state: one [`TrackMixerState`] per track plus the
/// master (mix-bus) gain applied after every track.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct MixerState {
    /// Per-track mixer state, in track order.
    pub tracks: Vec<TrackMixerState>,
    /// Master gain in dB, `-60..=12` (`0` = unity). Uses the same
    /// range and sanitising as the track faders; there is no master
    /// mute in this prototype.
    pub master_gain_db: f32,
}

impl MixerState {
    /// Create a mixer from `tracks` (each sanitized) with unity
    /// master gain.
    pub fn new(tracks: Vec<TrackMixerState>) -> Self {
        let mut state = Self {
            tracks,
            master_gain_db: 0.0,
        };
        state.sanitize();
        state
    }

    /// Clamp every track gain and the master gain into `-60..=12` in
    /// place (non-finite -> `0.0`); mute/solo toggles are untouched.
    pub fn sanitize(&mut self) {
        for track in &mut self.tracks {
            track.sanitize();
        }
        self.master_gain_db = clamp_gain_db(self.master_gain_db);
    }

    /// Whether any track is currently soloed.
    pub fn any_soloed(&self) -> bool {
        any_soloed(&self.tracks)
    }

    /// Effective gain in dB of track `index` under the global
    /// mute/solo rule, or `None` if `index` is out of bounds.
    pub fn effective_gain_db(&self, index: usize) -> Option<f32> {
        self.tracks
            .get(index)
            .map(|track| track.effective_gain_db(self.any_soloed()))
    }

    /// Effective linear gain of track `index` (`0.0` when silenced),
    /// or `None` if `index` is out of bounds. Track gains only — the
    /// master gain is not folded in; multiply by
    /// [`Self::master_linear_gain`] for the post-master value.
    pub fn effective_linear_gain(&self, index: usize) -> Option<f32> {
        self.effective_gain_db(index)
            .map(gain_db_to_linear)
    }

    /// Effective gain in dB for every track, in order (see
    /// [`effective_gain_dbs`]).
    pub fn effective_gain_dbs(&self) -> Vec<f32> {
        effective_gain_dbs(&self.tracks)
    }

    /// Master gain in dB, clamped on the fly via [`clamp_gain_db`].
    pub fn effective_master_gain_db(&self) -> f32 {
        clamp_gain_db(self.master_gain_db)
    }

    /// Master gain as a linear multiplier: `1.0` at `0` dB, `0.0` at
    /// or below the `-60` dB floor, ~3.98 at `+12` dB.
    pub fn master_linear_gain(&self) -> f32 {
        gain_db_to_linear(clamp_gain_db(self.master_gain_db))
    }
}

/// Render one track's mixer row: a label, `M` (mute) and `S` (solo)
/// toggle buttons (highlighted while active), and a dB fader slider
/// showing its value. The fader stays editable while muted/soloed —
/// mute/solo only gate audibility, they do not lock the gain.
///
/// Mutates `track` in place (no side effects); the gain is sanitized
/// before and after the widgets run.
pub fn render_track_mixer_row(ui: &mut Ui, label: &str, track: &mut TrackMixerState) {
    track.sanitize();

    ui.horizontal(|ui| {
        ui.label(label);
        if ui
            .selectable_label(track.muted, "M")
            .on_hover_text("Mute")
            .clicked()
        {
            track.muted = !track.muted;
        }
        if ui
            .selectable_label(track.soloed, "S")
            .on_hover_text("Solo")
            .clicked()
        {
            track.soloed = !track.soloed;
        }
        ui.add(
            Slider::new(&mut track.gain_db, MIN_GAIN_DB..=MAX_GAIN_DB)
                .clamping(egui::SliderClamping::Always)
                .show_value(true)
                .custom_formatter(|v, _| format!("{v:+.1} dB")),
        );
    });

    track.sanitize();
}

/// Render the mixer panel into an existing `ui`: a heading, one row
/// per track (auto-labelled `Track 1`, `Track 2`, …, since
/// [`MixerState`] carries no names — use [`render_track_mixer_row`]
/// directly for named tracks), then a separator and the master gain
/// slider. An empty mixer shows a `No audio tracks` placeholder row
/// but still renders the master slider.
///
/// Mutates `state` in place (state only, no side effects); all gains
/// are sanitized before and after the widgets run.
pub fn render_mixer_panel(ui: &mut Ui, state: &mut MixerState) {
    state.sanitize();

    ui.heading("Mixer");
    ui.separator();

    if state.tracks.is_empty() {
        ui.label("No audio tracks");
    } else {
        for (index, track) in state.tracks.iter_mut().enumerate() {
            render_track_mixer_row(ui, &format!("Track {}", index + 1), track);
        }
    }

    ui.separator();
    ui.add(
        Slider::new(&mut state.master_gain_db, MIN_GAIN_DB..=MAX_GAIN_DB)
            .text("Master")
            .clamping(egui::SliderClamping::Always)
            .show_value(true)
            .custom_formatter(|v, _| format!("{v:+.1} dB")),
    );

    state.sanitize();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(gain_db: f32, muted: bool, soloed: bool) -> TrackMixerState {
        TrackMixerState {
            gain_db,
            muted,
            soloed,
        }
    }

    fn approx(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() < 1e-4,
            "expected {expected}, got {actual}"
        );
    }

    // --- state: defaults / sanitize / reset ----------------------------

    #[test]
    fn defaults_are_unity_unmuted_unsoloed() {
        let t = TrackMixerState::default();
        assert_eq!(t.gain_db, 0.0);
        assert!(!t.muted);
        assert!(!t.soloed);
    }

    #[test]
    fn new_clamps_gain() {
        assert_eq!(TrackMixerState::new(999.0, false, false).gain_db, MAX_GAIN_DB);
        assert_eq!(TrackMixerState::new(-999.0, true, true).gain_db, MIN_GAIN_DB);
        assert_eq!(TrackMixerState::new(f32::NAN, false, false).gain_db, 0.0);
        let t = TrackMixerState::new(-3.5, true, false);
        assert_eq!(t, track(-3.5, true, false));
    }

    #[test]
    fn sanitize_clamps_gain_into_range() {
        let mut t = track(999.0, false, false);
        t.sanitize();
        assert_eq!(t.gain_db, MAX_GAIN_DB);

        let mut t = track(-999.0, false, false);
        t.sanitize();
        assert_eq!(t.gain_db, MIN_GAIN_DB);
    }

    #[test]
    fn sanitize_leaves_in_range_gain_and_toggles_unchanged() {
        for gain in [MIN_GAIN_DB, -30.0, -0.5, 0.0, 5.25, MAX_GAIN_DB] {
            let mut t = track(gain, true, true);
            t.sanitize();
            assert_eq!(t, track(gain, true, true), "gain {gain}");
        }
    }

    #[test]
    fn sanitize_non_finite_falls_back_to_unity() {
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut t = track(bad, true, false);
            t.sanitize();
            assert_eq!(t.gain_db, 0.0, "gain {bad}");
            // toggles untouched
            assert!(t.muted);
            assert!(!t.soloed);
            assert_eq!(clamp_gain_db(bad), 0.0, "clamp {bad}");
        }
    }

    #[test]
    fn clamp_gain_db_bounds_and_negative_zero() {
        assert_eq!(clamp_gain_db(-61.0), MIN_GAIN_DB);
        assert_eq!(clamp_gain_db(13.0), MAX_GAIN_DB);
        assert_eq!(clamp_gain_db(-60.0), MIN_GAIN_DB);
        assert_eq!(clamp_gain_db(12.0), MAX_GAIN_DB);
        assert_eq!(clamp_gain_db(-0.0), 0.0);
        assert!(clamp_gain_db(-0.0).is_sign_positive());
    }

    #[test]
    fn reset_restores_defaults() {
        let mut t = track(-20.0, true, true);
        t.reset();
        assert_eq!(t, TrackMixerState::default());
    }

    // --- dB <-> linear conversion --------------------------------------

    #[test]
    fn db_to_linear_known_points() {
        approx(gain_db_to_linear(0.0), 1.0);
        approx(gain_db_to_linear(6.020_6), 2.0);
        approx(gain_db_to_linear(-6.020_6), 0.5);
        approx(gain_db_to_linear(-20.0), 0.1);
        approx(gain_db_to_linear(20.0), 10.0);
        approx(gain_db_to_linear(MAX_GAIN_DB), 3.981_071_7);
        // just above the floor guard: still the bare formula
        approx(gain_db_to_linear(-59.9), 0.001_011_58);
    }

    #[test]
    fn db_to_linear_at_and_below_floor_is_exactly_zero() {
        assert_eq!(gain_db_to_linear(MIN_GAIN_DB), 0.0);
        assert_eq!(gain_db_to_linear(-60.1), 0.0);
        assert_eq!(gain_db_to_linear(-120.0), 0.0);
        assert_eq!(gain_db_to_linear(SILENCE_DB), 0.0);
        assert_eq!(gain_db_to_linear(f32::NEG_INFINITY), 0.0);
    }

    #[test]
    fn linear_to_db_known_points() {
        approx(linear_to_gain_db(1.0), 0.0);
        approx(linear_to_gain_db(2.0), 6.020_6);
        approx(linear_to_gain_db(0.5), -6.020_6);
        approx(linear_to_gain_db(0.1), -20.0);
        approx(linear_to_gain_db(10.0), 20.0);
        approx(linear_to_gain_db(3.981_071_7), MAX_GAIN_DB);
    }

    #[test]
    fn linear_to_db_non_positive_is_silence() {
        assert_eq!(linear_to_gain_db(0.0), SILENCE_DB);
        assert_eq!(linear_to_gain_db(-1.0), SILENCE_DB);
        assert_eq!(linear_to_gain_db(SILENCE_DB), SILENCE_DB);
        assert!(linear_to_gain_db(0.0).is_infinite());
    }

    #[test]
    fn db_linear_round_trips() {
        for db in [-59.0, -30.0, -6.0, -0.5, 0.0, 3.0, 12.0] {
            approx(linear_to_gain_db(gain_db_to_linear(db)), db);
        }
        for linear in [0.01, 0.1, 0.5, 1.0, 2.0, 3.981_071_7] {
            approx(gain_db_to_linear(linear_to_gain_db(linear)), linear);
        }
    }

    // --- solo / mute logic ---------------------------------------------

    /// Independent restatement of the rule: mute always wins; with no
    /// solo anywhere every unmuted track plays; under solo only soloed
    /// tracks play.
    fn expected_audible(muted: bool, soloed: bool, any_solo: bool) -> bool {
        if muted {
            return false;
        }
        if !any_solo {
            return true;
        }
        soloed
    }

    #[test]
    fn solo_logic_matrix_exhaustive() {
        for muted in [false, true] {
            for soloed in [false, true] {
                for any_solo in [false, true] {
                    let t = track(-9.0, muted, soloed);
                    let expected = expected_audible(muted, soloed, any_solo);
                    assert_eq!(
                        t.is_audible(any_solo),
                        expected,
                        "muted={muted} soloed={soloed} any_solo={any_solo}"
                    );
                    assert_eq!(is_audible(&t, any_solo), expected);
                    let effective = t.effective_gain_db(any_solo);
                    assert_eq!(effective_gain_db(&t, any_solo), effective);
                    if expected {
                        assert_eq!(effective, -9.0, "audible keeps fader gain");
                    } else {
                        assert_eq!(effective, SILENCE_DB, "silenced -> -inf dB");
                        assert_eq!(t.effective_linear_gain(any_solo), 0.0);
                    }
                }
            }
        }
    }

    #[test]
    fn mute_wins_over_solo() {
        // A muted track stays silent even when it is the soloed one.
        let t = track(-3.0, true, true);
        assert!(!t.is_audible(true));
        assert_eq!(t.effective_gain_db(true), SILENCE_DB);
        assert_eq!(t.effective_linear_gain(true), 0.0);
        // …and solo-suppression is not blamed for its own mute.
        assert!(!t.is_solo_suppressed(true));
    }

    #[test]
    fn solo_suppressed_reporting() {
        // Non-soloed, unmuted track while another track solos.
        let t = track(0.0, false, false);
        assert!(t.is_solo_suppressed(true));
        assert!(!t.is_solo_suppressed(false));
        // Soloed track itself is not suppressed.
        assert!(!track(0.0, false, true).is_solo_suppressed(true));
        // A muted track is muted, not solo-suppressed.
        assert!(!track(0.0, true, false).is_solo_suppressed(true));
    }

    #[test]
    fn any_soloed_scan() {
        assert!(!any_soloed(&[]));
        assert!(!any_soloed(&[track(0.0, false, false)]));
        assert!(!any_soloed(&[
            track(0.0, false, false),
            track(0.0, true, false),
        ]));
        assert!(any_soloed(&[track(0.0, false, true)]));
        assert!(any_soloed(&[
            track(0.0, false, false),
            track(0.0, false, false),
            track(0.0, false, true),
        ]));
        // A muted-but-soloed track still counts as the solo.
        assert!(any_soloed(&[track(0.0, true, true)]));
    }

    #[test]
    fn effective_gain_sanitizes_on_the_fly_without_mutating() {
        let cases = [
            (999.0, MAX_GAIN_DB),
            (-999.0, MIN_GAIN_DB),
            (f32::NAN, 0.0),
            (f32::INFINITY, 0.0),
            (f32::NEG_INFINITY, 0.0),
        ];
        for (raw, expected) in cases {
            let t = track(raw, false, false);
            assert_eq!(t.effective_gain_db(false), expected, "gain {raw}");
            let linear = t.effective_linear_gain(false);
            assert!(linear.is_finite(), "linear for {raw} must be finite");
            approx(linear, gain_db_to_linear(expected));
            // NaN-safe untouched check: `NaN != NaN` under `==`, so
            // compare bit patterns (also catches any on-the-fly
            // sanitizing/clamping having written back to `t`).
            assert_eq!(t.gain_db.to_bits(), raw.to_bits(), "input untouched");
        }
        // linear_gain follows the same on-the-fly clamp
        approx(track(999.0, false, false).linear_gain(), 3.981_071_7);
        approx(track(f32::NAN, false, false).linear_gain(), 1.0);
    }

    #[test]
    fn audible_at_floor_differs_from_silenced() {
        // Fader fully down but not muted: finite floor, yet linear 0.
        let down = track(MIN_GAIN_DB, false, false);
        assert!(down.is_audible(false));
        assert_eq!(down.effective_gain_db(false), MIN_GAIN_DB);
        assert_eq!(down.effective_linear_gain(false), 0.0);
        // Muted at unity: silenced (-inf), also linear 0.
        let muted = track(0.0, true, false);
        assert!(!muted.is_audible(false));
        assert_eq!(muted.effective_gain_db(false), SILENCE_DB);
        assert_eq!(muted.effective_linear_gain(false), 0.0);
    }

    #[test]
    fn effective_gain_dbs_whole_mixer_scenarios() {
        // No solo: unmuted tracks play at their fader gains.
        let tracks = [
            track(-6.0, false, false),
            track(3.0, true, false),
            track(0.0, false, false),
        ];
        assert_eq!(
            effective_gain_dbs(&tracks),
            vec![-6.0, SILENCE_DB, 0.0]
        );

        // One solo: only the soloed track plays.
        let tracks = [
            track(-6.0, false, true),
            track(3.0, false, false),
            track(0.0, true, false),
        ];
        assert_eq!(
            effective_gain_dbs(&tracks),
            vec![-6.0, SILENCE_DB, SILENCE_DB]
        );

        // Two solos: both play; a muted solo silences only itself,
        // while still suppressing the non-soloed track.
        let tracks = [
            track(-6.0, false, true),
            track(3.0, true, true),
            track(1.5, false, false),
        ];
        assert_eq!(
            effective_gain_dbs(&tracks),
            vec![-6.0, SILENCE_DB, SILENCE_DB]
        );

        // Clearing the solo restores every unmuted track.
        let cleared: Vec<TrackMixerState> = tracks
            .iter()
            .map(|t| TrackMixerState {
                soloed: false,
                ..*t
            })
            .collect();
        assert_eq!(effective_gain_dbs(&cleared), vec![-6.0, SILENCE_DB, 1.5]);
    }

    // --- MixerState (tracks + master) ----------------------------------

    #[test]
    fn mixer_state_new_sanitizes_tracks_and_defaults_master() {
        let mut mixer = MixerState::new(vec![track(999.0, false, false), track(f32::NAN, true, true)]);
        assert_eq!(mixer.tracks[0].gain_db, MAX_GAIN_DB);
        assert_eq!(mixer.tracks[1].gain_db, 0.0);
        assert_eq!(mixer.master_gain_db, 0.0);
        mixer.master_gain_db = f32::INFINITY;
        mixer.sanitize();
        assert_eq!(mixer.master_gain_db, 0.0);
        mixer.master_gain_db = -999.0;
        mixer.sanitize();
        assert_eq!(mixer.master_gain_db, MIN_GAIN_DB);
    }

    #[test]
    fn mixer_state_effective_gains_and_index_bounds() {
        let mixer = MixerState::new(vec![
            track(-6.0, false, true),
            track(0.0, false, false),
            track(2.0, true, false),
        ]);
        assert!(mixer.any_soloed());
        assert_eq!(mixer.effective_gain_dbs(), vec![-6.0, SILENCE_DB, SILENCE_DB]);
        assert_eq!(mixer.effective_gain_db(0), Some(-6.0));
        assert_eq!(mixer.effective_gain_db(1), Some(SILENCE_DB));
        assert_eq!(mixer.effective_gain_db(3), None);
        approx(mixer.effective_linear_gain(0).expect("in bounds"), 0.501_187_2);
        assert_eq!(mixer.effective_linear_gain(1), Some(0.0));
        assert_eq!(mixer.effective_linear_gain(99), None);
    }

    #[test]
    fn mixer_state_empty_has_no_solo_and_no_gains() {
        let mixer = MixerState::default();
        assert!(!mixer.any_soloed());
        assert!(mixer.effective_gain_dbs().is_empty());
        assert_eq!(mixer.effective_gain_db(0), None);
    }

    #[test]
    fn master_linear_gain_points() {
        let mut mixer = MixerState::default();
        approx(mixer.master_linear_gain(), 1.0);
        mixer.master_gain_db = MAX_GAIN_DB;
        approx(mixer.master_linear_gain(), 3.981_071_7);
        mixer.master_gain_db = MIN_GAIN_DB;
        assert_eq!(mixer.master_linear_gain(), 0.0);
        // Dirty master values clamp on the fly (non-finite -> unity).
        mixer.master_gain_db = f32::NAN;
        assert_eq!(mixer.effective_master_gain_db(), 0.0);
        approx(mixer.master_linear_gain(), 1.0);
        mixer.master_gain_db = 999.0;
        assert_eq!(mixer.effective_master_gain_db(), MAX_GAIN_DB);
    }
}
