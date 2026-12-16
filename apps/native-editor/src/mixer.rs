//! Audio mixer panel prototype (T540): per-track gain / pan / mute /
//! solo state, a master gain, pure effective-gain logic, and dB <->
//! linear conversion helpers.
//!
//! Editing mutates [`MixerState`] / [`TrackMixerState`] in place —
//! no playback wiring yet. When the preview/export mixdown lands,
//! feed it [`MixerState::effective_gain_dbs`] (one effective dB per
//! audio track, in audio-track order) together with
//! [`MixerState::master_linear_gain`].
//!
//! Project-model bridge (audio tracks only): build the panel state
//! with [`mixer_state_from_tracks`] /
//! [`mixer_state_and_bindings_from_tracks`] and write edits back with
//! [`apply_mixer_to_tracks`] / [`apply_mixer_state_to_tracks`]. The
//! model counterparts are `Track.muted` / `Track.solo` (mixer's
//! `soloed`) and — there is no `Track.gain_db` / `Track.pan` — the
//! linear `Track.audio_rack.volume` (1.0 = 0 dB, converted via
//! [`gain_db_to_linear`] / [`linear_to_gain_db`]) plus
//! `Track.audio_rack.pan` (`-1..=1`). A missing rack/volume/pan reads
//! as unity gain / centre pan. Non-audio tracks (`track_type !=
//! Audio`) are skipped in both directions, preserving their original
//! index in [`TrackMixerBinding::track_index`]. After an external
//! write to a track rack's `volume`/`pan` (the inspector's audio-FX
//! apply, T2907), re-seed just the mixer levels from the model with
//! [`sync_track_rack_levels_to_mixer`] — it overwrites only each
//! bound row's gain/pan (the model stays read-only, so rack
//! effects/`extra` are preserved by construction) and leaves
//! mute/solo, meters, automation, and the master untouched.
//!
//! Display names ride along in [`MixerState::track_names`], parallel
//! to `tracks` (lengths may differ — see the field docs):
//! [`track_names_from_tracks`] clones `Track.name` for audio tracks
//! only, in the same order as [`mixer_bindings_from_tracks`], so
//! `track_names[i]` names the track `bindings[i]` points at. Stored
//! names are raw; the panel trims at render time via
//! [`display_name_for_track`], falling back to `Track {i+1}` for
//! missing/blank names. The master gain is
//! timeline-level only — there is no per-track counterpart — and is
//! bridged separately against `Timeline.master_audio_rack` via
//! [`master_gain_db_from_timeline`] / [`apply_master_gain_db`] (or
//! the [`MixerState::sync_master_from_timeline`] /
//! [`MixerState::apply_master_to_timeline`] wrappers): the same
//! linear `volume` conversion in both directions, creating the
//! master rack on write when absent while preserving its effects/
//! `extra` and leaving `pan` untouched. The master limiter toggle
//! ([`MixerState::master_limiter_enabled`], default `true`) is
//! state-only for now: neither `Timeline` nor its
//! `master_audio_rack` (`AudioRack`: effects/volume/pan/`extra`
//! only) carries a limiter-enabled field, so the master sync/apply
//! wrappers neither read nor write it — they leave it exactly as-is
//! while syncing the gain. The mixdown design (T1107) reads it
//! downstream to gate its `alimiter` stage; no audio path in this
//! module consumes it yet. This is unrelated to
//! `timeline.rs`'s `TimelineState.track_mixer` vec, which is not
//! read or written here. `solo_safe`, model automation, rack effects/
//! `extra`, and per-clip volumes are otherwise left untouched (the
//! mixer-side automation lanes above are state-only in the sync
//! paths — the pure conversions
//! [`automation_offsets_to_model_volume`] /
//! [`model_volume_to_automation_offsets`] added for them are not
//! wired into any sync path either).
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
//! Playhead meter source (T1212): [`instant_level_at`] reads the
//! peak bucket under the playhead — bucket
//! `floor(time_sec * px_per_sec)`, i.e. one peak per pixel at the
//! current zoom — and [`tick_meters_from_peaks`] feeds each track's
//! bucket into [`TrackMixerState::tick_meter`] (attack/decay, see
//! [`TrackMixerState::meter_db`] for display). Out-of-range or
//! invalid times/zooms read as silence, so the meter decays;
//! [`track_level_at`] is the single-track selector over a
//! per-track peaks slice.
//!
//! Meter paint (T2277): [`render_track_mixer_row`] paints each
//! track's held `meter_level` as a horizontal bar (see
//! [`render_meter_bar`]) with its [`TrackMixerState::meter_db`]
//! readout, and [`render_mixer_panel`] paints the derived
//! [`master_peak_label`] (with its bar) in the master section —
//! both were previously computed but never painted. Paint is pure:
//! it reads the levels, it never advances them. There is no
//! separate peak-hold field: `meter_level` itself is the held peak
//! (instant attack / exponential decay in
//! [`TrackMixerState::tick_meter`]), so rows pass it as both level
//! and peak and the bar's peak tick only appears once a distinct
//! peak source exists. Producer follow-up (app shell, outside this
//! module): nothing in `app.rs` currently calls
//! [`MixerState::tick_all_meters`] /
//! [`MixerState::tick_meters_from_peaks`] per frame, so until the
//! app feeds playhead peaks (or an audio-engine poll) into those,
//! the painted bars honestly read silence (`0.0`, `-60` dB).
//!
//! Master meter override (T2849): [`MixerState::master_meter_override`]
//! holds an optional app-supplied master tap level
//! ([`MixerState::set_master_meter_override`] /
//! [`MixerState::clear_master_meter_override`]) that
//! [`master_peak_dbfs`] prefers over the derived peak. The tap is a
//! post-master-gain programme level, so the override path applies
//! *no* further master gain (unlike the derived path); the app
//! remains the single owner of tap capture/decay and merely mirrors
//! its held level here each poll — this module never decays it.
//!
//! Loudness readouts (T2857): [`render_mixer_panel`] takes an
//! app-supplied [`crate::loudness_meter::LoudnessSnapshot`] and
//! paints its M (momentary) / S (short-term) / I (integrated)
//! labels under the master meter line via [`loudness_labels`]
//! (a `None` snapshot or a non-finite/`None` value per readout
//! paints `—` for that readout only). A "Reset loudness" button on
//! the same line only *requests* a reset by setting the caller's
//! `loudness_reset_requested` flag — this module owns no meter, so
//! the app consumes the flag after the render and resets its own
//! meter on the next poll (see that flag's docs on the panel fn).
//!
//! Master limiter meter math (T1780): the pure helpers
//! [`limiter_reduction_db`] / [`limiter_gain_reduction_linear`] /
//! [`master_peak_after_gain`] quantify how far a master peak sits
//! over a ceiling, for metering/display. They do not read
//! [`MixerState::master_limiter_enabled`] — the caller gates on
//! that flag (see above) — and no audio path applies them yet.
//! [`master_peak_dbfs`] / [`master_peak_label`] (T2039) expose the
//! master-bus peak for display: when
//! [`MixerState::master_meter_override`] is `Some`, that app-supplied
//! post-master-gain programme tap level *is* the master level (T2849
//! — no further master gain is applied); when it is `None`, the peak
//! is derived (loudest audible track meter, after track faders and
//! the master gain). See [`master_peak_dbfs`] for the two paths and
//! the single-source ownership rule (the app owns tap/decay, the
//! mixer slot only mirrors it for paint).
//!
//! Track gain-automation lanes (MIGRATION 3.4.12 PARTIAL): mixer-side
//! [`AutomationPoint`]s (`time_sec`, `value_db` — a dB *offset* from
//! the track fader) grouped per mixer row in [`TrackAutomation`] /
//! [`MixerState::automation`], sampled with [`sample_automation`]
//! (linear interpolation, ends held, empty lane = `0` dB rest) and
//! folded into a base gain by [`effective_gain_db_at`] (base +
//! sample, clamped to `-60..=12` via [`clamp_gain_db`]).
//! [`add_automation_point`] / [`remove_automation_point`] maintain
//! the sorted lane (points within [`AUTOMATION_POINT_EPS_SEC`]
//! replace / match), [`render_automation_lane`] is the list
//! editor for one lane, and [`render_mixer_panel`] wires it in
//! per track behind the row's small "Automation" toggle (expanded
//! state in [`MixerState::automation_expanded`], playhead read
//! from [`MixerState::playhead_sec`] — the app sets that field per
//! frame; opening a lane for the first time creates its entry via
//! [`MixerState::ensure_automation_for`]).
//!
//! Model mapping gap (verified against `model.rs` and web
//! `types/timeline.ts` / `audio/track-automation.ts`): the project
//! model *does* have track-level lanes —
//! `Track.automation: Option<TrackAutomation>` with `volume` / `pan`
//! lanes of `AutomationPoint { time, value }` (plus
//! `Track.automation_mode`), and per-clip equivalents
//! (`Clip.automation`) — but there `volume` is an absolute *linear*
//! gain `0..4` (rest `1.0`) that **replaces** the rack fader while
//! playing, not a dB offset added to it. The mixer types above are
//! distinct from `model::AutomationPoint` /
//! `model::TrackAutomation`, use dB offsets (rest `0` dB), and are
//! **not** wired into the sync paths yet:
//! `mixer_state_*_from_tracks` leaves `MixerState::automation`
//! empty and `apply_*` never reads or writes `Track.automation`
//! (state-only for now, like the master limiter). Pure
//! point-for-point conversions do exist (T1687):
//! [`automation_offsets_to_model_volume_with_base`] /
//! [`automation_offsets_to_model_volume`] and
//! [`model_volume_to_automation_offsets_with_base`] /
//! [`model_volume_to_automation_offsets`] convert units *and*
//! semantics (absolute-linear-replaces vs offset-adds) for a
//! single volume lane, given a base fader gain — see their docs
//! for the documented lossy approximations (base frozen at
//! conversion time, `0..4` / `-60..=12` dB saturation, the
//! silence floor, and dropped point `extra`). Wiring them into
//! the sync paths is still a follow-up: it must pick that base
//! (the track fader at conversion time), decide lane
//! presence/absence (`Option<TrackAutomation>`.`volume` vs the
//! rest values), and translate [`TrackAutomation::track_index`]
//! — a mixer row index here — through [`TrackMixerBinding`]s to
//! project track indices. Pan automation and
//! `Track.automation_mode` remain unbridged.
//!
//! Wire-up in the app crate: hold a [`MixerState`] field and, inside
//! any panel/window, call [`render_mixer_panel`]:
//!
//! ```ignore
//! egui::SidePanel::right("mixer_panel").show(ctx, |ui| {
//!     let mut loudness_reset_requested = false;
//!     mixer::render_mixer_panel(
//!         ui,
//!         &mut self.mixer,
//!         self.loudness_snapshot,
//!         &mut loudness_reset_requested,
//!     );
//! });
//! ```
//!
//! Follow-up for the app shell: set the playhead before rendering
//! (`self.mixer.set_playhead_sec(playhead_sec)` or assign
//! `self.mixer.playhead_sec` directly) every frame, so the
//! expanded automation lanes sample / add points at the current
//! timeline position.

use std::collections::BTreeMap;

use egui::{DragValue, Slider, Ui};

use crate::model;

/// Minimum track/master gain, in dB (fader fully down; treated as
/// silence by [`gain_db_to_linear`]).
pub const MIN_GAIN_DB: f32 = -60.0;
/// Maximum track/master gain, in dB.
pub const MAX_GAIN_DB: f32 = 12.0;
/// Leftmost track pan (`-1` = fully left, matching the model's
/// `AudioRack.pan` range).
pub const MIN_PAN: f32 = -1.0;
/// Rightmost track pan (`1` = fully right).
pub const MAX_PAN: f32 = 1.0;
/// Effective gain of a silenced (muted or solo-suppressed) track.
pub const SILENCE_DB: f32 = f32::NEG_INFINITY;
/// Peak-meter decay time constant, in seconds (T1070): when the
/// instantaneous level does not exceed the held [`TrackMixerState::meter_level`],
/// the meter decays exponentially as
/// `level * exp(-dt / METER_DECAY_TAU_SEC)` — i.e. it falls to ~36.8 %
/// of its value after `0.25` s of quiet (and to ~13.5 % after `0.5` s),
/// rather than by a fixed linear amount per second. See
/// [`TrackMixerState::tick_meter`].
pub const METER_DECAY_TAU_SEC: f32 = 0.25;
/// Smallest time gap kept between neighbouring automation points, in
/// seconds (MIGRATION 3.4.12): adding a point within this distance of
/// an existing one replaces it, removing at a time within this
/// distance of the nearest point deletes that point, and sanitizing
/// collapses points this close together (last one wins). Mirrors the
/// web lanes' `LANE_POINT_GAP`
/// (`packages/core/src/audio/track-automation.ts`).
pub const AUTOMATION_POINT_EPS_SEC: f64 = 1e-3;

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

/// Clamp a pan into `-1..=1` (`0` = centre).
///
/// Mirrors [`clamp_gain_db`]: non-finite input (`NaN`, `+inf`, `-inf`)
/// falls back to centre (`0.0`), `-0.0` is normalised to `0.0`, and
/// finite input outside the range saturates at the nearer bound. The
/// bounds match the model rack's `pan` range
/// ([`MIN_PAN`]..=[`MAX_PAN`]).
pub fn clamp_pan(value: f32) -> f32 {
    if value.is_finite() {
        let clamped = value.clamp(MIN_PAN, MAX_PAN);
        if clamped == 0.0 {
            0.0
        } else {
            clamped
        }
    } else {
        0.0
    }
}

/// Clamp a peak-meter level into `0..=1` for sanitizing a (possibly
/// dirty, directly-written) [`TrackMixerState::meter_level`]: `NaN`
/// reads as silence (`0.0`), `+inf` saturates at full scale (`1.0`),
/// `-inf`/negative saturate at `0.0`, and `-0.0` is normalised to
/// `0.0`. Private: [`TrackMixerState::tick_meter`] checks the
/// *instantaneous* level for finiteness separately (a non-finite
/// sample decays the meter instead of attacking it);
/// [`instant_level_at`] reuses this clamp to sanitize peak
/// magnitudes (mirroring `crate::waveform::level_at_time`'s
/// `abs`-then-clamp handling).
fn clamp_meter_level(level: f32) -> f32 {
    if level.is_nan() {
        0.0
    } else {
        let clamped = level.clamp(0.0, 1.0);
        if clamped == 0.0 {
            0.0
        } else {
            clamped
        }
    }
}

/// Clamp a meter `(level, peak)` pair into paint fractions
/// `(level01, peak01)` for [`render_meter_bar`] (T2277): each value
/// is sanitized independently via `clamp_meter_level` (`NaN` ->
/// `0.0`, `+inf`/hot -> `1.0`, negative/`-inf` -> `0.0`, `-0.0`
/// normalised to `0.0`). No ordering is imposed — a peak below the
/// level is preserved as-is (the tick then sits inside the fill) —
/// so callers with only a held level pass it twice. Pure.
pub fn meter_fill_fraction(level: f32, peak: f32) -> (f32, f32) {
    (clamp_meter_level(level), clamp_meter_level(peak))
}

/// Sanitized stored playhead for [`MixerState::playhead_sec`]: a
/// finite positive time is kept as-is; everything else (negative,
/// `-0.0`, `NaN`, `±inf`) reads as the timeline start (`0.0`, sign
/// positive). Mirrors the query-time sanitizing in
/// [`sample_automation`] / [`render_automation_lane`].
fn sanitize_playhead_sec(playhead_sec: f64) -> f64 {
    if playhead_sec.is_finite() && playhead_sec > 0.0 {
        playhead_sec
    } else {
        0.0
    }
}

/// Format a stereo pan for display: `"Center"` at (or rounding to)
/// `0`, otherwise `"L<percent>"` / `"R<percent>"` — e.g.
/// `pan_label(-0.5)` is `"L50"`, `pan_label(0.3)` is `"R30"`,
/// `pan_label(0.0)` is `"Center"`.
///
/// The input is sanitized first via [`clamp_pan`]: out-of-range
/// values saturate at `L100`/`R100` and non-finite input is
/// `"Center"`. The percent is `abs(pan) * 100` rounded to the
/// nearest integer, so values within half a percent of centre also
/// read `"Center"`.
///
/// This mirrors the semantics of `crate::inspector::pan_label`
/// exactly, duplicated here because the mixer panel formats its pan
/// slider locally and this module deliberately keeps no dependency
/// on `inspector`. Integrator dedupe candidate: hoist one shared
/// `pan_label` (and the pan clamp beside it) into a common home and
/// re-export it from both modules.
pub fn pan_label(pan: f32) -> String {
    let pan = clamp_pan(pan);
    let percent = (pan.abs() * 100.0).round() as i64;
    if percent == 0 {
        "Center".to_string()
    } else if pan < 0.0 {
        format!("L{percent}")
    } else {
        format!("R{percent}")
    }
}

/// Format the master fader gain for display: `"{:.1} dB"` of the
/// sanitized [`MixerState::master_gain_db`] — e.g. `0.0` is
/// `"0.0 dB"`, `-6.0` is `"-6.0 dB"`, and `2.5` is `"2.5 dB"` (no
/// explicit `+` sign on positive gains).
///
/// The stored gain is sanitized first via [`clamp_gain_db`], so a
/// dirty directly-written value saturates at `-60..=12` dB,
/// non-finite input (`NaN`, `+inf`, `-inf`) reads as unity
/// (`"0.0 dB"`), and `-0.0` is normalised to `0.0` (`"0.0 dB"`,
/// never `"-0.0 dB"`). Pure: `state` is not mutated.
pub fn master_gain_label(state: &MixerState) -> String {
    format!("{:.1} dB", clamp_gain_db(state.master_gain_db))
}

/// Format one track's fader gain for display: `"{:.1} dB"` of the
/// sanitized [`TrackMixerState::gain_db`] — e.g. `0.0` is
/// `"0.0 dB"`, `-12.5` is `"-12.5 dB"`, and `2.5` is `"2.5 dB"` (no
/// explicit `+` sign on positive gains).
///
/// The stored gain is sanitized first via [`clamp_gain_db`], so a
/// dirty directly-written value saturates at `-60..=12` dB,
/// non-finite input (`NaN`, `+inf`, `-inf`) reads as unity
/// (`"0.0 dB"`), and `-0.0` is normalised to `0.0` (`"0.0 dB"`,
/// never `"-0.0 dB"`). This is the track's own fader gain: mute/solo
/// state does not affect the label (a muted track still shows its
/// fader position, not silence). Pure: `track` is not mutated.
pub fn track_gain_label(track: &TrackMixerState) -> String {
    format!("{:.1} dB", clamp_gain_db(track.gain_db))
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

/// Deepest limiter gain reduction reported by
/// [`limiter_reduction_db`], in dB (`-24` dB): a peak arbitrarily
/// far over the ceiling still only ever reports this much
/// reduction, so the meter/apply path stays bounded.
pub const LIMITER_MIN_REDUCTION_DB: f32 = -24.0;
/// Shallowest limiter gain reduction reported by
/// [`limiter_reduction_db`], in dB (`0` dB = no reduction, a
/// peak at or below the ceiling).
pub const LIMITER_MAX_REDUCTION_DB: f32 = 0.0;

/// Limiter gain reduction for a peak, in dB:
/// `min(0, ceiling_dbfs - peak_dbfs)`, clamped into
/// `-24..=0` ([`LIMITER_MIN_REDUCTION_DB`]..=
/// [`LIMITER_MAX_REDUCTION_DB`]).
///
/// Exactly `0.0` dB when the peak sits at or below the ceiling,
/// negative in proportion to how far the peak is above the
/// ceiling, and saturated at `-24` dB however far over the
/// peak goes. The result is `<= 0` — suitable to add to a gain,
/// or to convert into an apply-multiplier with
/// [`gain_db_to_linear`] — and is always finite; `-0.0` is
/// normalised to `0.0`.
///
/// Sanitizing: a non-finite `peak_dbfs` (`NaN`, `+inf`, `-inf`)
/// reports no reduction (`0.0` dB) — an invalid reading is never
/// treated as an over-ceiling peak, not even `+inf`. A `NaN`
/// ceiling likewise reports `0.0` dB (no trustworthy ceiling to
/// enforce) and a `+inf` ceiling reports `0.0` dB (the formula's
/// own answer), while a `-inf` ceiling saturates at
/// [`LIMITER_MIN_REDUCTION_DB`]. Pure meter math: whether the
/// limiter is engaged at all is the caller's decision (gate on
/// [`MixerState::master_limiter_enabled`]); nothing here reads
/// state.
pub fn limiter_reduction_db(peak_dbfs: f32, ceiling_dbfs: f32) -> f32 {
    if !peak_dbfs.is_finite() || ceiling_dbfs.is_nan() {
        return LIMITER_MAX_REDUCTION_DB;
    }
    let reduction = (ceiling_dbfs - peak_dbfs).min(LIMITER_MAX_REDUCTION_DB);
    let reduction = reduction.clamp(LIMITER_MIN_REDUCTION_DB, LIMITER_MAX_REDUCTION_DB);
    if reduction == 0.0 {
        0.0
    } else {
        reduction
    }
}

/// Linear counterpart of [`limiter_reduction_db`]: how many
/// times over the ceiling the peak sits, as the ratio
/// `peak_linear / ceiling_linear`, floored at `1.0` — the
/// minimum ratio is `1` (`1.0` = no reduction, peak at or below
/// the ceiling or silence; `2.0` = peak was twice the ceiling,
/// ~`6.02` dB over; and so on).
///
/// This is the *amount* by which the peak exceeds the ceiling,
/// not a multiplier to apply directly: bringing the peak down
/// to the ceiling divides it by this ratio (equivalently,
/// multiplies by its reciprocal `1 / ratio`, cf. the `<= 1`
/// apply-multiplier `gain_db_to_linear(limiter_reduction_db(..))`,
/// whose `-24` dB floor the dB helper clamps to but this ratio
/// does not — there is no upper clamp here).
///
/// Sanitizing: a non-finite `peak_linear` (`NaN`, `±inf`), a
/// non-positive peak, a `NaN` ceiling, or a negative ceiling
/// (including `-inf`) all read as `1.0` (no reduction); a `+inf`
/// ceiling also reads `1.0` for any finite peak. A ceiling of
/// exactly `0.0` with a finite positive peak yields `+inf` (no
/// finite ratio brings a positive peak down to a zero ceiling),
/// as can an overflowing finite ratio. Otherwise the result is
/// finite and `>= 1.0`.
pub fn limiter_gain_reduction_linear(peak_linear: f32, ceiling_linear: f32) -> f32 {
    if !peak_linear.is_finite()
        || peak_linear <= 0.0
        || ceiling_linear.is_nan()
        || ceiling_linear < 0.0
    {
        return 1.0;
    }
    if peak_linear <= ceiling_linear {
        1.0
    } else {
        (peak_linear / ceiling_linear).max(1.0)
    }
}

/// Master peak after the master gain, in dB: a saturating add
/// of `gain_db` onto `peak_dbfs`.
///
/// The gain is sanitized/clamped first via [`clamp_gain_db`]
/// (`-60..=12` dB, non-finite -> `0.0`), then added to a finite
/// peak, and the sum is clamped again via [`clamp_gain_db`] —
/// so e.g. `master_peak_after_gain(0.0, 999.0)` is `12.0` (the
/// gain saturates) and `master_peak_after_gain(10.0, 5.0)` is
/// also `12.0` (the sum saturates), while a quiet finite peak
/// saturates at the `-60` dB floor. A finite sum that overflowed
/// to `±inf` saturates at the nearer fader bound
/// ([`MAX_GAIN_DB`] / [`MIN_GAIN_DB`]) instead of being read by
/// [`clamp_gain_db`] as a non-finite `0.0`.
///
/// Non-finite peaks keep their meter meaning rather than the
/// fader clamp's non-finite-to-`0.0` fallback (which would read
/// silence as full scale): `NaN` reads as silence
/// ([`SILENCE_DB`], mirroring the meter rule that a non-finite
/// sample never attacks), `-inf` stays silence, and `+inf` stays
/// `+inf` (hot stays hot), whatever the gain. Pure math: the
/// caller decides whether a limiter stage follows, based on
/// [`MixerState::master_limiter_enabled`].
pub fn master_peak_after_gain(peak_dbfs: f32, gain_db: f32) -> f32 {
    if peak_dbfs.is_nan() {
        return SILENCE_DB;
    }
    if !peak_dbfs.is_finite() {
        return peak_dbfs;
    }
    let sum = peak_dbfs + clamp_gain_db(gain_db);
    if sum == f32::INFINITY {
        MAX_GAIN_DB
    } else if sum == f32::NEG_INFINITY {
        MIN_GAIN_DB
    } else {
        clamp_gain_db(sum)
    }
}

/// Master peak in dBFS for display (T2039; override T2849): the
/// override level when one is set (see below), otherwise the
/// loudest audible track's held peak meter after its fader, then
/// the master gain.
///
/// Override path (`state.master_meter_override == Some(level)`,
/// T2849): the stored linear level *is* the master-bus level —
/// an app-supplied programme tap reading taken post-master-gain —
/// so it is converted straight to dBFS with the same formula as
/// [`TrackMixerState::meter_db`] (`20 * log10(max(level, 1e-6))`
/// clamped into `-60..=0`) and **no further master gain is
/// applied**. (Contrast the derived path below, which applies
/// [`MixerState::master_gain_db`] on top of the per-track meters:
/// applying it again here would double-count the gain the tap
/// already includes.) The override wins over everything derived —
/// track meters, mute/solo, and the master gain are all ignored,
/// including the no-audible-tracks case — so a silent tap reads
/// the finite `-60` dB floor ([`MIN_GAIN_DB`]), never
/// [`SILENCE_DB`]; `-inf` is reserved for the derived path with no
/// contributor (below). A dirty directly-written `Some(..)` is
/// sanitized on the fly via `clamp_meter_level` (`NaN` -> silence,
/// `+inf`/hot -> full scale), exactly like a held track meter.
/// Single-source rule: the app shell owns tap capture and decay
/// (it mirrors its held level in via
/// [`MixerState::set_master_meter_override`] each poll); this slot
/// only carries that level to the paint, and this module never
/// decays it on its own. [`MixerState::clear_master_meter_override`]
/// restores the derived path.
///
/// Derived path (`None`): `MixerState` stores no derived master
/// meter reading of its own — the only meter state is each track's
/// [`TrackMixerState::meter_level`] — so the master peak is
/// derived here: for each track audible under the mute/solo rule
/// (see [`any_soloed`] / [`TrackMixerState::is_audible`]), take
/// [`TrackMixerState::meter_db`] (sanitized there: `NaN` -> the
/// `-60` dB floor, `+inf`/hot -> `0` dB, level clamped into
/// `0..=1`) plus its effective fader gain (silenced tracks are
/// skipped above, so this is [`clamp_gain_db`] of the fader), and
/// keep the maximum. [`master_peak_after_gain`] then applies
/// [`MixerState::master_gain_db`]: it sanitizes/clamps that gain
/// (`-60..=12` dB, non-finite -> `0.0`) and clamps the sum into
/// `-60..=12` dBFS, normalising `-0.0` to `0.0`. Tracks are not
/// summed — held peaks need not be simultaneous — so this is the
/// loudest single contributor, an approximation of the bus peak.
/// No limiter ceiling is applied here (pure meter math, like the
/// T1780 helpers): whether a limiter stage follows is the
/// caller's decision via [`MixerState::master_limiter_enabled`].
///
/// Derived path only: with no audible tracks (empty mixer, or
/// every track muted / solo-suppressed) there is no contributor
/// and the result is [`SILENCE_DB`] (`-inf`). An audible but
/// silent track instead reads the finite `-60` dB meter floor
/// through the clamped sum. Otherwise the derived result is
/// always finite and in `-60..=12` dBFS (the override path is
/// always finite and in `-60..=0`). Pure: `state` is not mutated,
/// and fields are sanitized on the fly, so dirty directly-written
/// values are safe.
pub fn master_peak_dbfs(state: &MixerState) -> f32 {
    // T2849 override first: the tap level is already post-master-gain,
    // so convert it directly (same formula as `TrackMixerState::meter_db`)
    // and apply NO further master gain.
    if let Some(level) = state.master_meter_override {
        let level = clamp_meter_level(level).max(1e-6);
        return (20.0 * level.log10()).clamp(MIN_GAIN_DB, 0.0);
    }
    let any_solo = state.any_soloed();
    let mut peak: Option<f32> = None;
    for track in &state.tracks {
        if !track.is_audible(any_solo) {
            continue;
        }
        let candidate = master_peak_after_gain(
            track.meter_db() + track.effective_gain_db(any_solo),
            state.master_gain_db,
        );
        peak = Some(match peak {
            Some(current) => current.max(candidate),
            None => candidate,
        });
    }
    peak.unwrap_or(SILENCE_DB)
}

/// Format the master peak for display (T2039): `"Peak {:.1} dBFS"`
/// of [`master_peak_dbfs`] — e.g. a full-scale peak is
/// `"Peak 0.0 dBFS"`, a half-scale held level (unity faders) is
/// `"Peak -6.0 dBFS"`, and the `-60` dB meter floor saturates at
/// `"Peak -60.0 dBFS"`.
///
/// Sanitizing follows [`master_peak_after_gain`]'s meter
/// conventions, deliberately not [`limiter_reduction_db`]'s: that
/// helper answers "how much reduction", where a non-finite peak
/// safely reports `0.0` (no reduction); a peak *label* reporting
/// `0.0` dBFS for an invalid reading would falsely claim full
/// scale. So a non-finite peak keeps its meter meaning here:
/// `NaN` reads as silence ([`SILENCE_DB`], `"Peak -inf dBFS"` —
/// also the no-audible-tracks result from [`master_peak_dbfs`]),
/// `-inf` likewise stays `"Peak -inf dBFS"`, and `+inf` stays
/// hot (`"Peak +inf dBFS"`). Finite peaks are formatted
/// `{:.1}`; `-0.0` never appears because the clamped-sum path
/// normalises it to `0.0`. Pure: `state` is not mutated.
pub fn master_peak_label(state: &MixerState) -> String {
    let peak_dbfs = master_peak_dbfs(state);
    if peak_dbfs == f32::INFINITY {
        "Peak +inf dBFS".to_string()
    } else if peak_dbfs.is_nan() || peak_dbfs == f32::NEG_INFINITY {
        "Peak -inf dBFS".to_string()
    } else {
        format!("Peak {peak_dbfs:.1} dBFS")
    }
}

/// Format the master limiter state for display: `"Limiter on"` when
/// [`MixerState::master_limiter_enabled`] is `true`, `"Limiter off"`
/// when it is `false`.
///
/// This is a pure read of the stored flag — `state` is not mutated,
/// and no other field (gain, tracks, mute/solo) affects the label.
/// The flag defaults to `true` in every constructor, so a default
/// state reads `"Limiter on"`.
pub fn master_limiter_state_label(state: &MixerState) -> &'static str {
    if state.master_limiter_enabled {
        "Limiter on"
    } else {
        "Limiter off"
    }
}

/// Format one loudness readout for [`loudness_labels`] (T2857):
/// `"{prefix} {value:.1} LUFS"` for a finite value, otherwise
/// `"{prefix} —"`. A missing (`None`) or non-finite value — the
/// `-inf` a silent/unstarted meter reports, but equally `NaN` or
/// `+inf` from a dirty snapshot — never paints a number. Pure.
fn format_loudness_value(prefix: &str, value: Option<f64>) -> String {
    match value {
        Some(value) if value.is_finite() => format!("{prefix} {value:.1} LUFS"),
        _ => format!("{prefix} —"),
    }
}

/// The three loudness readout labels `[M, S, I]` for the mixer
/// panel's loudness line (T2857): M = momentary (400 ms), S =
/// short-term (3 s), I = gated integrated, formatted by
/// [`format_loudness_value`] from the app-supplied
/// [`crate::loudness_meter::LoudnessSnapshot`]. Each readout is
/// judged independently: a `None` snapshot paints all three as
/// `—`, and a snapshot whose integrated is still `None` (no block
/// has passed both gates) while momentary is finite paints e.g.
/// `["M -14.0 LUFS", "S —", "I —"]`. Pure: `loudness` is not
/// mutated.
pub fn loudness_labels(
    loudness: Option<crate::loudness_meter::LoudnessSnapshot>,
) -> [String; 3] {
    let (momentary, short_term, integrated) = match loudness {
        Some(snapshot) => (
            Some(snapshot.momentary),
            Some(snapshot.short_term),
            snapshot.integrated,
        ),
        None => (None, None, None),
    };
    [
        format_loudness_value("M", momentary),
        format_loudness_value("S", short_term),
        format_loudness_value("I", integrated),
    ]
}

/// Mixer state for one track: fader gain, pan, plus mute/solo toggles.
///
/// `gain_db` is expected to stay within `-60..=12` and `pan` within
/// `-1..=1`; call [`Self::sanitize`] after any untrusted edit (the
/// panel does this before and after its widgets run, and the
/// effective-gain getters clamp on the fly without mutating). The
/// panel edits `pan` with a slider bound directly to this field
/// (see [`render_track_mixer_row`]), so the model bridge can
/// round-trip `AudioRack.pan` honestly instead of flattening it to
/// centre.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrackMixerState {
    /// Fader gain in dB, `-60..=12` (`0` = unity).
    pub gain_db: f32,
    /// Explicit mute. Always wins over solo (see the module docs).
    pub muted: bool,
    /// Solo toggle. When any track is soloed, non-soloed tracks are
    /// silenced.
    pub soloed: bool,
    /// Stereo pan, `-1..=1` (`0` = centre; `-1` left, `1` right).
    /// Mirrors the model rack's `pan` range; see [`clamp_pan`].
    pub pan: f32,
    /// Held peak-meter level, `0..=1` (`0` = silence, `1` = full
    /// scale); see [`Self::tick_meter`] / [`Self::meter_db`]. Runtime
    /// display state only — it is not part of the fader/mute/solo
    /// state above, is never written to the project model, and every
    /// constructor starts it at `0.0` (there is no meter reading to
    /// restore from a saved track).
    pub meter_level: f32,
}

impl Default for TrackMixerState {
    fn default() -> Self {
        Self {
            gain_db: 0.0,
            muted: false,
            soloed: false,
            pan: 0.0,
            meter_level: 0.0,
        }
    }
}

impl TrackMixerState {
    /// Create a track state, clamping `gain_db` via [`clamp_gain_db`]
    /// (non-finite -> `0.0`) with centre pan.
    pub fn new(gain_db: f32, muted: bool, soloed: bool) -> Self {
        Self::new_with_pan(gain_db, muted, soloed, 0.0)
    }

    /// Create a track state, clamping `gain_db` via [`clamp_gain_db`]
    /// and `pan` via [`clamp_pan`] (non-finite -> `0.0` in both).
    pub fn new_with_pan(gain_db: f32, muted: bool, soloed: bool, pan: f32) -> Self {
        Self {
            gain_db: clamp_gain_db(gain_db),
            muted,
            soloed,
            pan: clamp_pan(pan),
            meter_level: 0.0,
        }
    }

    /// Clamp `gain_db` into `-60..=12` and `pan` into `-1..=1` in
    /// place (non-finite -> `0.0`); `muted`/`soloed` are untouched.
    /// `meter_level` is likewise clamped into `0..=1` (`NaN` -> `0.0`,
    /// `+inf` -> `1.0`), so a dirty direct write cannot leave the
    /// meter out of range; an in-range level is preserved.
    pub fn sanitize(&mut self) {
        self.gain_db = clamp_gain_db(self.gain_db);
        self.pan = clamp_pan(self.pan);
        self.meter_level = clamp_meter_level(self.meter_level);
    }

    /// Restore unity gain, centre pan, with mute/solo off.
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

    /// Advance the peak meter by one frame (T1070).
    ///
    /// Attack is (near-)instant: a finite `instant_level` above the
    /// held level snaps the meter straight to it, clamped into
    /// `0..=1`, whatever `dt_sec` is. Otherwise the meter decays
    /// exponentially towards silence,
    /// `level * exp(-dt / METER_DECAY_TAU_SEC)` with
    /// [`METER_DECAY_TAU_SEC`] `= 0.25` s (so a full-scale peak reads
    /// ~0.368 after `0.25` s of quiet and ~0.135 after `0.5` s).
    ///
    /// Sanitizing: a non-finite `instant_level` (`NaN`, `±inf`) never
    /// attacks — it takes the decay path only, so a hot/`inf` sample
    /// cannot pin the meter at full scale. `dt_sec` is sanitized to
    /// `0.0` unless finite and `> 0.0`, so an invalid step freezes the
    /// decay (the meter holds) while still allowing the attack path
    /// above. A dirty held level is clamped into `0..=1` first
    /// (`NaN` -> silence). Only `meter_level` changes.
    pub fn tick_meter(&mut self, instant_level: f32, dt_sec: f32) {
        let dt = if dt_sec.is_finite() && dt_sec > 0.0 {
            dt_sec
        } else {
            0.0
        };
        let current = clamp_meter_level(self.meter_level);
        if instant_level.is_finite() {
            let instant = instant_level.clamp(0.0, 1.0);
            if instant > current {
                self.meter_level = instant;
                return;
            }
        }
        self.meter_level = clamp_meter_level(current * (-dt / METER_DECAY_TAU_SEC).exp());
    }

    /// Held peak-meter level in dB for display:
    /// `20 * log10(max(meter_level, 1e-6))`, clamped into `-60..=0`
    /// (`1.0` -> `0` dB, `0.5` -> ~`-6.02` dB, silence -> `-60` dB).
    ///
    /// The held level is clamped into `0..=1` first (via
    /// `clamp_meter_level`: `NaN` -> the `-60` dB floor, `+inf`/hot
    /// -> `0` dB), so the result is always finite and in range.
    /// Pure: `self` is not mutated.
    pub fn meter_db(&self) -> f32 {
        let level = clamp_meter_level(self.meter_level).max(1e-6);
        (20.0 * level.log10()).clamp(MIN_GAIN_DB, 0.0)
    }
}

/// Whether at least one track in `tracks` is soloed. An empty slice
/// has no solo. (A muted-but-soloed track still counts — it is what
/// silences the others.)
pub fn any_soloed(tracks: &[TrackMixerState]) -> bool {
    tracks.iter().any(|track| track.soloed)
}

/// Indices (positions in [`MixerState::tracks`], in increasing
/// order) of the tracks whose `soloed` flag is set (T1949). Empty
/// when no track is soloed. A muted-but-soloed track is included —
/// it still counts as the solo (see [`any_soloed`]). Pure: `state`
/// is not mutated.
pub fn soloed_track_indices(state: &MixerState) -> Vec<usize> {
    state
        .tracks
        .iter()
        .enumerate()
        .filter_map(|(index, track)| track.soloed.then_some(index))
        .collect()
}

/// Indices (positions in [`MixerState::tracks`], in increasing
/// order) of the tracks whose `muted` flag is set (T1949). Empty
/// when no track is muted. A track that is both muted and soloed
/// appears in both this list and [`soloed_track_indices`]. Pure:
/// `state` is not mutated.
pub fn muted_track_indices(state: &MixerState) -> Vec<usize> {
    state
        .tracks
        .iter()
        .enumerate()
        .filter_map(|(index, track)| track.muted.then_some(index))
        .collect()
}

/// Whether any track in `state` is soloed (T1949): the
/// [`MixerState`] form of [`any_soloed`], delegating to
/// [`MixerState::any_soloed`]. Equivalent to
/// `!soloed_track_indices(state).is_empty()`.
pub fn any_track_soloed(state: &MixerState) -> bool {
    state.any_soloed()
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

/// Pure audibility of `track` within `track_states` under the
/// standard mixer rule:
///
/// ```text
/// audible = !muted && (!any_solo || soloed)
/// ```
///
/// where `any_solo` is derived from `track_states` (see
/// [`any_soloed`]) and `muted`/`soloed` come from `track`. Intended
/// use: `track` is an element (or a copy) of `track_states`, so its
/// own solo flag is already reflected in `any_solo`. Passing a
/// soloed `track` that is *not* in `track_states` is still
/// well-defined (it counts as self-soloed), matching
/// [`TrackMixerState::is_audible`].
pub fn effective_audible(track_states: &[TrackMixerState], track: &TrackMixerState) -> bool {
    track.is_audible(any_soloed(track_states))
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

/// Sanitized display label for mixer row `index` given the stored
/// `track_names`: the trimmed stored name when one is present and
/// non-blank, otherwise the historic auto-label `Track {index+1}`
/// (the fallback for a missing entry, an empty name, or a
/// whitespace-only name). Pure: the stored names are never rewritten
/// — only their ends are trimmed for display, inner spacing is kept.
/// See also [`MixerState::track_display_name`].
pub fn display_name_for_track(track_names: &[String], index: usize) -> String {
    if let Some(raw) = track_names.get(index) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    format!("Track {}", index + 1)
}

// --- Track gain automation lanes (MIGRATION 3.4.12 PARTIAL) ----------

/// One point of a mixer-side gain automation lane: at `time_sec`
/// (timeline seconds) the lane contributes the dB *offset*
/// `value_db` relative to the track fader (folded in by
/// [`effective_gain_db_at`]; `0` dB = no change).
///
/// Well-formed points have a finite `time_sec >= 0.0` and a finite
/// `value_db` within `-60..=12` ([`MIN_GAIN_DB`]..=[`MAX_GAIN_DB`],
/// like the fader). The sampling/editing helpers tolerate dirty
/// points (unsorted, negative/non-finite times or values) by
/// sanitizing copies / in place — see [`sample_automation`] and
/// [`add_automation_point`]. Distinct type from
/// `model::AutomationPoint` (`{time, value}`, absolute linear
/// gain): see the module docs for the mapping gap.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AutomationPoint {
    /// Timeline position in seconds (expected finite and `>= 0.0`).
    pub time_sec: f64,
    /// Gain offset in dB relative to the track fader (expected
    /// finite, within `-60..=12`; clamped via [`clamp_gain_db`] by
    /// the helpers).
    pub value_db: f32,
}

/// Mixer-side gain automation lane for one mixer row: the points
/// sampled by [`sample_automation`] / [`effective_gain_db_at`].
///
/// `track_index` is a **mixer row index** — the position in
/// [`MixerState::tracks`] (audio-only order) — *not* an index into
/// the project-model track slice; translating to/from model tracks
/// requires the [`TrackMixerBinding`]s (see the module docs).
/// Distinct type from `model::TrackAutomation` (`{volume, pan}`
/// absolute-linear lanes), and this carries the volume lane only:
/// pan automation is not modelled here.
#[derive(Clone, Debug, PartialEq)]
pub struct TrackAutomation {
    /// Mixer row this lane belongs to (see the type docs).
    pub track_index: usize,
    /// Lane points. Well-formed lanes are sorted by `time_sec`
    /// with no two points within [`AUTOMATION_POINT_EPS_SEC`];
    /// constructors and [`Self::sanitize`] establish that.
    pub points: Vec<AutomationPoint>,
}

impl TrackAutomation {
    /// An empty lane for mixer row `track_index`.
    pub fn new(track_index: usize) -> Self {
        Self {
            track_index,
            points: Vec::new(),
        }
    }

    /// A lane for `track_index` from `points`, sanitized in place
    /// (invalid points dropped, values clamped via
    /// [`clamp_gain_db`], sorted by time, points within
    /// [`AUTOMATION_POINT_EPS_SEC`] collapsed keeping the last).
    pub fn with_points(track_index: usize, mut points: Vec<AutomationPoint>) -> Self {
        sanitize_automation_points(&mut points);
        Self {
            track_index,
            points,
        }
    }

    /// Sanitize `points` in place (see [`Self::with_points`] for
    /// the rules); `track_index` is untouched.
    pub fn sanitize(&mut self) {
        sanitize_automation_points(&mut self.points);
    }
}

/// Sanitize a lane's points in place: drop points with a
/// non-finite or negative `time_sec` or a non-finite `value_db`,
/// normalize `-0.0` times to `0.0`, clamp finite values via
/// [`clamp_gain_db`], sort ascending by time, then collapse
/// points within [`AUTOMATION_POINT_EPS_SEC`] of the previous
/// kept point keeping the *last* of each close group (so the
/// surviving points are strictly more than the epsilon apart).
/// A well-formed lane (see [`AutomationPoint`]) is unchanged.
fn sanitize_automation_points(points: &mut Vec<AutomationPoint>) {
    points.retain(|point| {
        point.time_sec.is_finite() && point.time_sec >= 0.0 && point.value_db.is_finite()
    });
    for point in points.iter_mut() {
        if point.time_sec == 0.0 {
            point.time_sec = 0.0;
        }
        point.value_db = clamp_gain_db(point.value_db);
    }
    points.sort_by(|left, right| left.time_sec.total_cmp(&right.time_sec));
    let mut kept: Vec<AutomationPoint> = Vec::with_capacity(points.len());
    for point in points.iter() {
        match kept.last_mut() {
            Some(last) if point.time_sec - last.time_sec <= AUTOMATION_POINT_EPS_SEC => {
                *last = *point;
            }
            _ => kept.push(*point),
        }
    }
    *points = kept;
}

/// A sanitized copy of `points` (see
/// [`sanitize_automation_points`]), for the pure sampler, which
/// must not mutate its input. Lanes are small, so the copy is
/// cheap relative to per-frame rendering.
fn sanitized_automation_points(points: &[AutomationPoint]) -> Vec<AutomationPoint> {
    let mut copy = points.to_vec();
    sanitize_automation_points(&mut copy);
    copy
}

/// Sample a mixer automation lane at `time_sec`: linear
/// interpolation between neighbouring points, the first/last
/// point's value held outside the lane's time range (ends
/// clamped), and `0.0` dB (the rest offset) for an empty lane.
///
/// Pure and non-mutating: the input slice may be dirty
/// (unsorted, invalid or out-of-range points) — it is sanitized
/// on a copy exactly as in [`sanitize_automation_points`]
/// (non-finite/negative times and non-finite values dropped,
/// finite values clamped to `-60..=12`, sorted, points within
/// [`AUTOMATION_POINT_EPS_SEC`] collapsed keeping the last),
/// so unsorted input samples the same as sorted input and the
/// caller's slice is never rewritten. The query time is likewise
/// sanitized: a non-finite `time_sec` reads the rest value
/// (`0.0` dB) and a finite negative time clamps to the timeline
/// start (`0.0` s, i.e. the first point's held value). The
/// result is always finite and within `-60..=12`.
pub fn sample_automation(points: &[AutomationPoint], time_sec: f64) -> f32 {
    if !time_sec.is_finite() {
        return 0.0;
    }
    let time_sec = time_sec.max(0.0);
    let points = sanitized_automation_points(points);
    let first = match points.first() {
        Some(first) => first,
        None => return 0.0,
    };
    if time_sec <= first.time_sec {
        return clamp_gain_db(first.value_db);
    }
    let last = points.last().expect("non-empty checked above");
    if time_sec >= last.time_sec {
        return clamp_gain_db(last.value_db);
    }
    // First point at or after the query; the guards above put it
    // in `1..points.len()`, so `upper - 1` is the previous point.
    let upper = points.partition_point(|point| point.time_sec < time_sec);
    let after = &points[upper];
    let before = &points[upper - 1];
    if time_sec == after.time_sec {
        return clamp_gain_db(after.value_db);
    }
    let span = after.time_sec - before.time_sec;
    if span <= 0.0 {
        // Unreachable for sanitized points (strictly increasing),
        // kept so a future dedupe change cannot divide by zero.
        return clamp_gain_db(after.value_db);
    }
    let progress = (time_sec - before.time_sec) / span;
    let value = f64::from(before.value_db)
        + (f64::from(after.value_db) - f64::from(before.value_db)) * progress;
    clamp_gain_db(value as f32)
}

/// Insert `point` into a lane, keeping it sorted by time, and
/// return whether the point was accepted.
///
/// Rejected (`false`, lane left completely untouched — not even
/// sanitized) when `point.time_sec` is non-finite or negative,
/// or `point.value_db` is non-finite. An accepted point's value
/// is clamped via [`clamp_gain_db`] and a `-0.0` time normalized
/// to `0.0`. Any existing point within
/// [`AUTOMATION_POINT_EPS_SEC`] of the new time is replaced by it
/// (all such points are removed first, so the result again has
/// no two points within the epsilon). Before inserting, the
/// existing lane is sanitized in place (see
/// [`sanitize_automation_points`]), so on a `true` return the
/// lane is well-formed: sorted, finite, clamped, and epsilon-
/// separated — handy for cleaning up a hand-built dirty lane by
/// adding to it.
pub fn add_automation_point(points: &mut Vec<AutomationPoint>, point: AutomationPoint) -> bool {
    if !point.time_sec.is_finite() || point.time_sec < 0.0 || !point.value_db.is_finite() {
        return false;
    }
    let point = AutomationPoint {
        time_sec: if point.time_sec == 0.0 {
            0.0
        } else {
            point.time_sec
        },
        value_db: clamp_gain_db(point.value_db),
    };
    sanitize_automation_points(points);
    points.retain(|existing| (existing.time_sec - point.time_sec).abs() > AUTOMATION_POINT_EPS_SEC);
    let index = points.partition_point(|existing| existing.time_sec < point.time_sec);
    points.insert(index, point);
    true
}

/// Remove the point nearest `time_sec` from a lane, if it is
/// within [`AUTOMATION_POINT_EPS_SEC`], and return whether a
/// point was removed.
///
/// The lane is sanitized in place first (see
/// [`sanitize_automation_points`]), so a dirty (unsorted /
/// invalid) lane is cleaned up even on a miss, and the nearest
/// search runs over sorted times. Ties resolve to the later
/// point. A non-finite `time_sec` query is rejected (`false`,
/// lane untouched — validation happens before sanitizing); a
/// finite negative query clamps to `0.0` s, matching
/// [`sample_automation`]. On a miss (`false` after the sanitize)
/// no point is removed.
pub fn remove_automation_point(points: &mut Vec<AutomationPoint>, time_sec: f64) -> bool {
    if !time_sec.is_finite() {
        return false;
    }
    let time_sec = time_sec.max(0.0);
    sanitize_automation_points(points);
    let nearest = points
        .iter()
        .enumerate()
        .min_by(|left, right| {
            (left.1.time_sec - time_sec)
                .abs()
                .total_cmp(&(right.1.time_sec - time_sec).abs())
        });
    match nearest {
        Some((index, point)) if (point.time_sec - time_sec).abs() <= AUTOMATION_POINT_EPS_SEC => {
            points.remove(index);
            true
        }
        _ => false,
    }
}

/// Effective fader gain in dB at `time_sec`: the base fader gain
/// plus the lane's sampled offset ([`sample_automation`]),
/// clamped to `-60..=12` via [`clamp_gain_db`].
///
/// Both inputs are sanitized on the fly: `base_db` via
/// [`clamp_gain_db`] (non-finite -> `0.0`), the lane via the
/// sampler's copy-sanitize, and the sum is clamped again — so
/// e.g. `effective_gain_db_at(12.0, &[(0 s, +12 dB)], 0.0)` is
/// `12.0`, not `24.0`, and the result is always finite. An empty
/// lane (or a non-finite query time) reduces to the clamped base
/// gain. This is the *offset* semantics of the mixer lanes; the
/// project model's volume lane instead *replaces* the fader with
/// an absolute linear gain (see the module docs).
pub fn effective_gain_db_at(base_db: f32, automation: &[AutomationPoint], time_sec: f64) -> f32 {
    clamp_gain_db(clamp_gain_db(base_db) + sample_automation(automation, time_sec))
}

/// Effective gain in dB of mixer row `index` at `time_sec` for
/// `state` (T2126): the free-function form of
/// [`MixerState::effective_gain_db_at`], to which this delegates
/// exactly — there is no gain, mute/solo, automation-sampling, or
/// bounds logic here of its own.
///
/// So the returned value is the method's verbatim: a muted or
/// solo-suppressed row reports [`SILENCE_DB`] (automation never
/// un-silences a row), an audible row reports its clamped fader
/// gain plus its lane's sampled offset at `time_sec`, and an
/// out-of-bounds `index` reports `None`. Pure: `state` is not
/// mutated. Distinct from [`effective_gain_db_at`], the pure
/// `base_db + offset` helper this ultimately builds on.
pub fn track_gain_db_at(state: &MixerState, index: usize, time_sec: f64) -> Option<f32> {
    state.effective_gain_db_at(index, time_sec)
}

/// Maximum absolute linear volume of a model volume-automation
/// point (the model `volume` lanes / `AudioRack.volume` range is
/// `0..4` in `model.rs`; `1.0` = unity / `0` dB).
const MODEL_VOLUME_MAX: f64 = 4.0;

/// A sanitized copy of model volume-lane points, mirroring
/// [`sanitized_automation_points`] for mixer lanes: points with a
/// non-finite or negative `time` or a non-finite `value` are
/// dropped, `-0.0` times are normalised to `0.0`, the rest are
/// sorted ascending by time, and points within
/// [`AUTOMATION_POINT_EPS_SEC`] of the previous kept point are
/// collapsed keeping the last. Finite non-positive values are
/// kept (the conversion floors them) and finite values above the
/// documented `0..4` range are kept unclamped (the conversion's
/// final dB clamp bounds them) — unlike mixer points, whose
/// values are clamped during sanitizing.
fn sanitized_model_volume_points(
    points: &[model::AutomationPoint],
) -> Vec<model::AutomationPoint> {
    let mut copy: Vec<model::AutomationPoint> = points
        .iter()
        .filter(|point| point.time.is_finite() && point.time >= 0.0 && point.value.is_finite())
        .cloned()
        .collect();
    for point in copy.iter_mut() {
        if point.time == 0.0 {
            point.time = 0.0;
        }
    }
    copy.sort_by(|left, right| left.time.total_cmp(&right.time));
    let mut kept: Vec<model::AutomationPoint> = Vec::with_capacity(copy.len());
    for point in copy.iter() {
        match kept.last_mut() {
            Some(last) if point.time - last.time <= AUTOMATION_POINT_EPS_SEC => {
                *last = point.clone();
            }
            _ => kept.push(point.clone()),
        }
    }
    kept
}

/// Convert a mixer gain-automation lane (dB *offsets* added to the
/// track fader, rest `0` dB — see [`AutomationPoint`]) into a
/// model volume lane (absolute *linear* gains `0..4`, rest `1.0`,
/// *replacing* the rack fader while playing — see the module
/// docs), baking in `base_db` (T1687). This is the primary API;
/// [`automation_offsets_to_model_volume`] delegates here with
/// `base_db = 0.0`.
///
/// Why a base is needed: an offset is only meaningful relative to
/// the fader it offsets. Mixer playback hears
/// `base_db + offset_db` (see [`effective_gain_db_at`]); model
/// playback hears the absolute lane value instead of the fader.
/// To preserve the heard level at a point, the absolute value
/// must be that sum, frozen at conversion time — pass the
/// track's current fader gain as `base_db`. The plain form
/// assumes a unity (`0` dB) fader, which is only correct for a
/// track whose fader sits at unity (or where the offset alone is
/// the intended absolute gain); for any other fader it is a
/// documented approximation that shifts every point by the
/// fader gain. Either way the semantics change afterwards: a
/// converted model lane no longer follows later fader moves.
///
/// Formula (in `f64`, per point): `base_db` is sanitised via
/// [`clamp_gain_db`] (non-finite -> `0.0`, saturating at
/// `-60..=12`), each offset likewise (via the sampler's copy —
/// see below), and
/// `value = clamp(10^((base_db + offset_db) / 20), 0, 4)`. The
/// sum is deliberately *not* clamped to the `-60..=12` fader
/// range the way [`effective_gain_db_at`] clamps it; only the
/// result is clamped, to the model's `0..4` range. Output times
/// are the input `time_sec`s and `extra` is empty (mixer points
/// carry no `extra` to preserve).
///
/// Sanitizing: pure and non-mutating. The input is sanitized on
/// a copy exactly as in [`sanitize_automation_points`] (via
/// [`sanitized_automation_points`]): non-finite/negative times
/// and non-finite values dropped, finite values clamped to
/// `-60..=12` dB, sorted by time, points within
/// [`AUTOMATION_POINT_EPS_SEC`] collapsed keeping the last. An
/// empty (or all-invalid) lane converts to an empty lane — no
/// rest point (`1.0`) is synthesised; lane presence/absence is
/// the caller's `Option` decision.
///
/// Documented lossy cases: an absolute gain above
/// `20 * log10(4) ~= 12.04` dB saturates at `4.0` (converting
/// back then yields `~12.04 - base_db`, not the original
/// offset). The bare `10^(db/20)` formula is used rather than
/// [`gain_db_to_linear`]'s floor guard, so an absolute
/// [`MIN_GAIN_DB`] (`-60` dB) converts to `0.001`, not exact
/// silence `0.0`, and finite inputs never yield exactly `0.0`
/// (the smallest sum, both bounds at `-60`, gives `1e-6`).
/// Converting back with the same base is exact (within float
/// tolerance) when nothing saturated, was floored, or was
/// dropped/deduped, per
/// [`model_volume_to_automation_offsets_with_base`]. Only the
/// volume lane is handled: no track-index translation (take a
/// single lane's points, e.g. from `TrackAutomation::points`),
/// no pan lane, no `automation_mode`.
pub fn automation_offsets_to_model_volume_with_base(
    points: &[AutomationPoint],
    base_db: f32,
) -> Vec<model::AutomationPoint> {
    let base = f64::from(clamp_gain_db(base_db));
    sanitized_automation_points(points)
        .iter()
        .map(|point| {
            let absolute_db = base + f64::from(point.value_db);
            let value = 10f64.powf(absolute_db / 20.0).clamp(0.0, MODEL_VOLUME_MAX);
            model::AutomationPoint {
                time: point.time_sec,
                value,
                extra: BTreeMap::new(),
            }
        })
        .collect()
}

/// Convert a mixer gain-automation lane (dB offsets, rest `0` dB)
/// into a model volume lane (absolute linear gains `0..4`, rest
/// `1.0`, replacing the fader), assuming a unity (`0` dB) base
/// fader: delegates to
/// [`automation_offsets_to_model_volume_with_base`] with
/// `base_db = 0.0` (so `0` dB -> `1.0`, `+6.02` dB -> `~2.0`).
///
/// This is only the correct bridge for a track whose fader is at
/// unity at conversion time; for any other fader pass the real
/// fader gain to the `_with_base` form. See it for the formula,
/// sanitizing, and the documented lossy cases (saturation at
/// `4.0`, `-60` dB -> `0.001` rather than exact silence, base
/// frozen at conversion time, empty lane -> empty lane).
pub fn automation_offsets_to_model_volume(
    points: &[AutomationPoint],
) -> Vec<model::AutomationPoint> {
    automation_offsets_to_model_volume_with_base(points, 0.0)
}

/// Convert a model volume lane (absolute *linear* gains,
/// nominally `0..4`, rest `1.0`, *replacing* the rack fader —
/// `model::TrackAutomation::volume` points) into a mixer
/// gain-automation lane (dB *offsets* added to the track fader,
/// rest `0` dB), relative to `base_db` (T1687). This is the
/// primary API; [`model_volume_to_automation_offsets`] delegates
/// here with `base_db = 0.0`.
///
/// Why a base is needed: in the model the lane value *is* the
/// level, while in the mixer the level is `base_db + offset_db`.
/// To preserve the heard level, the offset must be
/// `absolute_db - base_db` — `base_db` is the fader gain the
/// offsets will be added to (pass the track's current fader
/// gain). The plain form assumes a unity (`0` dB) fader, so its
/// offsets are just the absolute dB values; against a non-unity
/// fader that approximation shifts every point by the fader
/// gain (and after conversion the mixer lane *will* follow
/// later fader moves, unlike the replaced-fader model lane it
/// came from).
///
/// Formula (in `f64`, per point): `base_db` is sanitised via
/// [`clamp_gain_db`] (non-finite -> `0.0`, saturating at
/// `-60..=12`); `absolute_db = 20 * log10(value)` for
/// `value > 0`, or the finite floor [`MIN_GAIN_DB`] (`-60` dB)
/// for `value <= 0` — `log10(0)` is `-inf` and negative gains
/// have no dB at all, so silence is floored rather than mapped
/// to [`SILENCE_DB`], mirroring `gain_db_from_model_volume`.
/// The result offset is `clamp_gain_db(absolute_db - base_db)`,
/// so representable offsets span `-60..=12` dB relative to the
/// base. Output times are the input `time`s; point `extra` is
/// dropped (mixer [`AutomationPoint`]s have nowhere to carry
/// it).
///
/// Sanitizing: pure and non-mutating. Input points are sanitized
/// on a copy mirroring [`sanitize_automation_points`] for model
/// points (see `sanitized_model_volume_points`): non-finite/
/// negative times and non-finite values (`NaN`, `±inf`) dropped,
/// sorted by time, points within [`AUTOMATION_POINT_EPS_SEC`]
/// collapsed keeping the last. Finite non-positive values are
/// kept and floored as above; finite values above the documented
/// `4.0` maximum are *not* pre-clamped — their absolute dB is
/// converted and then bounded by the offset clamp (with the
/// plain base `0`, `4.0` and anything above it all read
/// [`MAX_GAIN_DB`], mirroring the rack-volume bridge). An empty
/// (or all-invalid) lane converts to an empty lane — no rest
/// point (`0` dB) is synthesised; lane presence/absence is the
/// caller's `Option` decision.
///
/// Documented lossy cases: `value <= 0` (exact model silence)
/// becomes the `-60` dB absolute floor — an offset of
/// `clamp_gain_db(MIN_GAIN_DB - base_db)` — and converting that
/// back yields `0.001` (plain base) rather than exact `0.0`,
/// or a larger, less silent value still when the offset clamp
/// bites (base above `0` dB). Absolute levels whose implied offset falls outside
/// `-60..=12` dB saturate at the nearer bound (e.g. tiny
/// positive values plain-convert to [`MIN_GAIN_DB`]). Converting
/// back and forth with the same base is exact (within float
/// tolerance) when the value is positive, its implied offset is
/// in range, and its absolute level is at most `~12.04` dB
/// (so the forward `4.0` clamp did not bite) — see
/// [`automation_offsets_to_model_volume_with_base`]. Only the
/// volume lane is handled: no track-index translation, no pan
/// lane, no `automation_mode`.
pub fn model_volume_to_automation_offsets_with_base(
    points: &[model::AutomationPoint],
    base_db: f32,
) -> Vec<AutomationPoint> {
    let base = f64::from(clamp_gain_db(base_db));
    sanitized_model_volume_points(points)
        .iter()
        .map(|point| {
            let absolute_db = if point.value <= 0.0 {
                f64::from(MIN_GAIN_DB)
            } else {
                20.0 * point.value.log10()
            };
            AutomationPoint {
                time_sec: point.time,
                value_db: clamp_gain_db((absolute_db - base) as f32),
            }
        })
        .collect()
}

/// Convert a model volume lane (absolute linear gains replacing
/// the fader) into a mixer gain-automation lane (dB offsets
/// added to the fader), assuming a unity (`0` dB) base fader:
/// delegates to [`model_volume_to_automation_offsets_with_base`]
/// with `base_db = 0.0` (so `1.0` -> `0` dB, `2.0` -> `~+6.02`
/// dB, and `0.0` -> the [`MIN_GAIN_DB`] floor rather than
/// `-inf`).
///
/// This is only the correct bridge when the offsets will play
/// against a unity fader; for any other fader pass the real
/// fader gain to the `_with_base` form. See it for the formula,
/// sanitizing, and the documented lossy cases (silence floor,
/// `-60..=12` dB offset saturation, dropped `extra`).
pub fn model_volume_to_automation_offsets(
    points: &[model::AutomationPoint],
) -> Vec<AutomationPoint> {
    model_volume_to_automation_offsets_with_base(points, 0.0)
}

/// Whole-mixer state: one [`TrackMixerState`] per track plus the
/// master (mix-bus) gain applied after every track.
#[derive(Clone, Debug, PartialEq)]
pub struct MixerState {
    /// Per-track mixer state, in track order.
    pub tracks: Vec<TrackMixerState>,
    /// Display names, parallel to `tracks`: `track_names[i]` is the
    /// (raw, unsanitized) name for `tracks[i]`, in the same
    /// audio-only order as the [`TrackMixerBinding`]s built from the
    /// same model slice (see [`track_names_from_tracks`]).
    ///
    /// Invariant (intent, not enforced): the two vecs line up 1:1.
    /// Their lengths *may* differ — e.g. a hand-built literal, or
    /// `tracks` extended after `Default` — in which case rendering
    /// falls back to `Track {i+1}` for missing/blank entries (see
    /// [`display_name_for_track`]). Constructors establish the
    /// parallel length: [`MixerState::new`] fills blank placeholders
    /// and `mixer_state_*_from_tracks` copies the real `Track.name`
    /// values; [`MixerState::sync_track_names`] re-establishes it
    /// after tracks are rebuilt. Stored names are kept verbatim —
    /// trimming is display-time only, and [`MixerState::sanitize`]
    /// deliberately does not rewrite them.
    pub track_names: Vec<String>,
    /// Master gain in dB, `-60..=12` (`0` = unity). Uses the same
    /// range and sanitising as the track faders; there is no master
    /// mute in this prototype.
    pub master_gain_db: f32,
    /// Optional app-supplied master-bus meter override, as a linear
    /// level in `0..=1` (T2849): `None` (every constructor) means no
    /// override, so [`master_peak_dbfs`] derives the master peak
    /// from the per-track meters and `master_gain_db` exactly as
    /// before; `Some(level)` means the level *is* the master level
    /// and wins over the derived peak (see [`master_peak_dbfs`]).
    ///
    /// The level is a POST-master-gain programme tap reading, so
    /// the override path applies no further master gain. Set it via
    /// [`MixerState::set_master_meter_override`] (sanitized into
    /// `0..=1`, `NaN` -> `0.0`) and drop it via
    /// [`MixerState::clear_master_meter_override`]; a dirty
    /// directly-written `Some(..)` is likewise sanitized on the fly
    /// by [`master_peak_dbfs`] and in place by
    /// [`MixerState::sanitize`] (which preserves `None`).
    ///
    /// Runtime display state only — like `meter_level`, it is never
    /// written to the project model, and [`MixerState::reset`]
    /// restores `None`. Single-source rule (T2849): the app shell
    /// owns tap capture and decay and merely mirrors its held level
    /// here each poll; this module paints it but never decays it.
    pub master_meter_override: Option<f32>,
    /// Whether the master limiter is enabled (`true` by default in
    /// every constructor — see the manual [`Default`] impl below,
    /// since a derived `Default` would give `false`).
    ///
    /// State-only for panel/model sync: the project model has no
    /// counterpart field — neither `Timeline` nor
    /// `Timeline.master_audio_rack` (`AudioRack`) carries a
    /// limiter-enabled field — so
    /// [`MixerState::sync_master_from_timeline`] and
    /// [`MixerState::apply_master_to_timeline`] neither read nor
    /// write it (they sync `master_gain_db` only and leave this flag
    /// exactly as-is, unlike the gain's absent-volume-reads-as-unity
    /// rule). The downstream mixdown design (T1107, which applies
    /// `alimiter` after the mix) reads this flag to gate that stage;
    /// nothing in this module renders audio with it yet.
    /// [`MixerState::sanitize`] preserves it (a `bool` needs no
    /// clamping); [`MixerState::reset`] restores it to `true`.
    pub master_limiter_enabled: bool,
    /// Per-row gain automation lanes (MIGRATION 3.4.12), each keyed
    /// by [`TrackAutomation::track_index`] = mixer row index
    /// (audio-only order, parallel in intent to `tracks` — *not* a
    /// project-model track index; see [`TrackAutomation`]).
    ///
    /// Starts empty in every constructor; entries are created on
    /// demand by [`MixerState::automation_for_mut`] and read via
    /// [`MixerState::automation_for`] (a missing row / entry reads
    /// as an empty lane, i.e. rest `0` dB). If duplicate entries
    /// for one row are hand-built, the *first* entry wins in both
    /// accessors. [`MixerState::sanitize`] sanitizes each lane's
    /// points in place. State-only for now: no constructor reads
    /// `model::Track::automation` into this vec and no write-back
    /// path reads it (see the module docs for the mapping gap —
    /// model volume lanes are absolute linear gains replacing the
    /// fader, these are dB offsets added to it).
    pub automation: Vec<TrackAutomation>,
    /// Current timeline playhead in seconds, for the automation
    /// lane editors in [`render_mixer_panel`] (T1735): the panel
    /// passes this verbatim to [`render_automation_lane`] for each
    /// expanded row. Starts at `0.0` in every constructor.
    ///
    /// App follow-up: the app shell sets this every frame before
    /// calling [`render_mixer_panel`] — directly
    /// (`mixer.playhead_sec = seconds`) or via
    /// [`MixerState::set_playhead_sec`]; nothing in this module
    /// advances it on its own. [`MixerState::sanitize`] normalizes
    /// it (finite positive kept; negative / `-0.0` / non-finite ->
    /// `0.0`, see `sanitize_playhead_sec`); [`MixerState::reset`]
    /// restores `0.0`.
    pub playhead_sec: f64,
    /// Whether each track row's automation lane editor is expanded
    /// in the panel (T1735), parallel in intent to `tracks`
    /// (`automation_expanded[i]` = row `i` open). Starts empty in
    /// every constructor — a missing/short entry reads as collapsed
    /// via [`MixerState::automation_expanded_for`], and
    /// [`MixerState::toggle_automation_expanded`] /
    /// [`MixerState::set_automation_expanded`] grow the vec with
    /// `false` padding on first toggle. [`MixerState::sanitize`]
    /// preserves it verbatim (bools need no clamping, length is not
    /// rewritten); [`MixerState::reset`] clears it.
    pub automation_expanded: Vec<bool>,
}

impl Default for MixerState {
    /// Empty track/name lists, unity master gain, and the master
    /// limiter enabled (`master_limiter_enabled: true`) — hence the
    /// manual impl instead of a derived one (which would default the
    /// flag to `false`).
    fn default() -> Self {
        Self {
            tracks: Vec::new(),
            track_names: Vec::new(),
            master_gain_db: 0.0,
            master_meter_override: None,
            master_limiter_enabled: true,
            automation: Vec::new(),
            playhead_sec: 0.0,
            automation_expanded: Vec::new(),
        }
    }
}

impl MixerState {
    /// Create a mixer from `tracks` (each sanitized) with unity
    /// master gain and the master limiter enabled. `track_names`
    /// starts as blank placeholders parallel to `tracks` (one `""`
    /// per track, rendered as
    /// `Track {i+1}`); supply real names via
    /// [`MixerState::sync_track_names`] or build the state with
    /// `mixer_state_from_tracks`, which reads `Track.name`.
    pub fn new(tracks: Vec<TrackMixerState>) -> Self {
        let track_names = vec![String::new(); tracks.len()];
        let mut state = Self {
            tracks,
            track_names,
            master_gain_db: 0.0,
            master_meter_override: None,
            master_limiter_enabled: true,
            automation: Vec::new(),
            playhead_sec: 0.0,
            automation_expanded: Vec::new(),
        };
        state.sanitize();
        state
    }

    /// Clamp every track gain and the master gain into `-60..=12` in
    /// place (non-finite -> `0.0`); mute/solo toggles and
    /// `master_limiter_enabled` are untouched (a `bool` needs no
    /// clamping, so either value is preserved exactly). A present
    /// `master_meter_override` is likewise clamped into `0..=1`
    /// (`NaN` -> `0.0`, `+inf` -> `1.0`) in place, while `None`
    /// stays `None` (no override is invented). Automation
    /// lanes are likewise sanitized in place (see
    /// [`TrackAutomation::sanitize`]): invalid points dropped,
    /// values clamped, times sorted — lane entries themselves
    /// (including empty lanes) are preserved. `playhead_sec` is
    /// normalized (finite positive kept; negative / `-0.0` /
    /// non-finite -> `0.0`) and `automation_expanded` is preserved
    /// verbatim (length included).
    pub fn sanitize(&mut self) {
        for track in &mut self.tracks {
            track.sanitize();
        }
        for lane in &mut self.automation {
            lane.sanitize();
        }
        self.master_gain_db = clamp_gain_db(self.master_gain_db);
        self.master_meter_override = self.master_meter_override.map(clamp_meter_level);
        self.playhead_sec = sanitize_playhead_sec(self.playhead_sec);
    }

    /// Restore [`Default`]: no tracks/names, unity master gain, and
    /// the master limiter enabled.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Set the stored playhead (see the [`MixerState::playhead_sec`]
    /// field docs): sanitized via `sanitize_playhead_sec` (finite
    /// positive kept; negative / `-0.0` / non-finite -> `0.0`). The
    /// app shell calls this (or assigns the field directly) per
    /// frame before [`render_mixer_panel`]; nothing here advances
    /// the playhead on its own. Only `playhead_sec` changes.
    pub fn set_playhead_sec(&mut self, playhead_sec: f64) {
        self.playhead_sec = sanitize_playhead_sec(playhead_sec);
    }

    /// Sanitized display label for row `index` (see
    /// [`display_name_for_track`]): the trimmed `track_names[index]`
    /// when present and non-blank, else `Track {index+1}`. Works for
    /// any `index` and any `track_names` length.
    pub fn track_display_name(&self, index: usize) -> String {
        display_name_for_track(&self.track_names, index)
    }

    /// Replace `track_names` with `names`, **resized to
    /// `tracks.len()`**: the given entries are cloned verbatim (no
    /// trimming — sanitizing is display-time, see
    /// [`display_name_for_track`]); if `names` is shorter than the
    /// track list the remainder is padded with `""` blanks (rendered
    /// as `Track {i+1}`), and any extra entries beyond `tracks.len()`
    /// are truncated away. After this call
    /// `track_names.len() == tracks.len()`; editing `tracks`
    /// afterwards may make the lengths differ again, which rendering
    /// tolerates. Track faders/master gain are untouched.
    pub fn sync_track_names(&mut self, names: &[String]) {
        self.track_names.clear();
        self.track_names.extend(names.iter().cloned());
        self.track_names.resize(self.tracks.len(), String::new());
    }

    /// Sync `track_names` from a model track slice via
    /// [`track_names_from_tracks`] (audio tracks only, in bindings
    /// order), then apply [`MixerState::sync_track_names`] resize
    /// semantics against the current `tracks` length. For a
    /// guaranteed 1:1 alignment, rebuild `tracks` from the same
    /// slice first (or use `mixer_state_from_tracks`, which sets
    /// both together).
    pub fn sync_track_names_from_tracks(&mut self, tracks: &[model::Track]) {
        let names = track_names_from_tracks(tracks);
        self.sync_track_names(&names);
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

    /// Automation lane points for mixer row `track` (see the
    /// [`MixerState::automation`] field docs): the first entry
    /// whose [`TrackAutomation::track_index`] is `track`, or an
    /// empty slice when there is none — a missing lane therefore
    /// samples as the `0` dB rest offset everywhere. Pure: never
    /// mutates (use [`Self::automation_for_mut`] to create/edit
    /// an entry).
    pub fn automation_for(&self, track: usize) -> &[AutomationPoint] {
        self.automation
            .iter()
            .find(|lane| lane.track_index == track)
            .map(|lane| lane.points.as_slice())
            .unwrap_or(&[])
    }

    /// Mutable automation lane points for mixer row `track`:
    /// like [`Self::automation_for`], but creates an empty
    /// [`TrackAutomation`] entry for `track` (appended to
    /// `automation`) when none exists yet, so the returned
    /// slice can be edited / passed to [`render_automation_lane`].
    /// Repeated calls for the same row return the same entry —
    /// no duplicates are created (hand-built duplicates still
    /// resolve first-entry-wins, see [`Self::automation_for`]).
    pub fn automation_for_mut(&mut self, track: usize) -> &mut Vec<AutomationPoint> {
        if let Some(position) = self
            .automation
            .iter()
            .position(|lane| lane.track_index == track)
        {
            return &mut self.automation[position].points;
        }
        let position = self.automation.len();
        self.automation.push(TrackAutomation::new(track));
        &mut self.automation[position].points
    }

    /// Ensure mixer row `track` has an automation lane entry and
    /// return its mutable points (T1735): the panel-facing name for
    /// [`Self::automation_for_mut`]'s create-on-first-use behaviour.
    /// When no entry exists yet a default empty
    /// [`TrackAutomation`] (`track_index == track`, no points) is
    /// pushed onto [`MixerState::automation`]; repeated calls for
    /// the same row reuse the first matching entry (no duplicates;
    /// hand-built duplicates still resolve first-entry-wins, see
    /// [`Self::automation_for`]). Factored out of the egui panel so
    /// the ensure-on-open rule is testable headlessly; the panel
    /// calls this the first frame a row's lane is expanded.
    pub fn ensure_automation_for(&mut self, track: usize) -> &mut Vec<AutomationPoint> {
        self.automation_for_mut(track)
    }

    /// Whether mixer row `track`'s automation lane editor is
    /// expanded in the panel (see the
    /// [`MixerState::automation_expanded`] field docs): the stored
    /// flag, or `false` (collapsed) for a missing/short entry.
    /// Pure: never mutates and never grows the vec.
    pub fn automation_expanded_for(&self, track: usize) -> bool {
        self.automation_expanded.get(track).copied().unwrap_or(false)
    }

    /// Set whether mixer row `track`'s automation lane editor is
    /// expanded (see [`Self::automation_expanded_for`]): grows
    /// `automation_expanded` with `false` padding up to `track`
    /// when it is shorter, then stores `expanded` at `track`.
    /// Setting `false` for a row past the current end still grows
    /// the vec (padding + the stored `false`). Only the expanded
    /// flags change.
    pub fn set_automation_expanded(&mut self, track: usize, expanded: bool) {
        if track >= self.automation_expanded.len() {
            self.automation_expanded.resize(track + 1, false);
        }
        self.automation_expanded[track] = expanded;
    }

    /// Flip row `track`'s automation-lane expanded flag (see
    /// [`Self::set_automation_expanded`] for the grow rule) and
    /// return the new value — the panel's per-row toggle handler.
    pub fn toggle_automation_expanded(&mut self, track: usize) -> bool {
        let expanded = !self.automation_expanded_for(track);
        self.set_automation_expanded(track, expanded);
        expanded
    }

    /// Effective gain in dB of mixer row `index` at `time_sec`:
    /// the row's fader gain plus its automation lane's sampled
    /// offset (see [`effective_gain_db_at`] and
    /// [`Self::automation_for`]), under the global mute/solo rule
    /// — a muted or solo-suppressed row reports [`SILENCE_DB`]
    /// (automation never un-silences a row), and an out-of-bounds
    /// `index` reports `None`. A row with no lane entry uses its
    /// clamped fader gain alone. Pure: nothing is mutated.
    pub fn effective_gain_db_at(&self, index: usize, time_sec: f64) -> Option<f32> {
        let track = self.tracks.get(index)?;
        if !track.is_audible(self.any_soloed()) {
            return Some(SILENCE_DB);
        }
        Some(effective_gain_db_at(
            track.gain_db,
            self.automation_for(index),
            time_sec,
        ))
    }

    /// Effective gain in dB for every track, in order (see
    /// [`effective_gain_dbs`]).
    pub fn effective_gain_dbs(&self) -> Vec<f32> {
        effective_gain_dbs(&self.tracks)
    }

    /// Advance every track's peak meter by one frame (T1070), zipping
    /// `levels` against `tracks` in order (see
    /// [`TrackMixerState::tick_meter`] for the attack/decay and
    /// sanitizing rules).
    ///
    /// Tracks beyond the end of `levels` tick with an instantaneous
    /// level of `0.0` — i.e. they only decay — and extra levels
    /// beyond the track count are ignored, so a short/empty `levels`
    /// slice (or an empty mixer) is safe. Only the tracks'
    /// `meter_level`s change; gains, pans, names and the master are
    /// untouched.
    pub fn tick_all_meters(&mut self, levels: &[f32], dt_sec: f32) {
        for (index, track) in self.tracks.iter_mut().enumerate() {
            let instant = levels.get(index).copied().unwrap_or(0.0);
            track.tick_meter(instant, dt_sec);
        }
    }

    /// Advance every track's peak meter from per-track waveform
    /// peaks at the playhead (T1212): the method form of the free
    /// [`crate::mixer::tick_meters_from_peaks`] helper — see it for
    /// the bucket, zip and sanitizing rules. Only the tracks'
    /// `meter_level`s change.
    pub fn tick_meters_from_peaks(
        &mut self,
        track_peaks: PerTrackPeaks<'_>,
        time_sec: f64,
        px_per_sec: f64,
        dt_sec: f32,
    ) {
        tick_meters_from_peaks(self, track_peaks, time_sec, px_per_sec, dt_sec);
    }

    /// Set the master meter override from a linear programme-tap
    /// level (T2849; see the [`MixerState::master_meter_override`]
    /// field docs): stores `Some(level)` sanitized via
    /// `clamp_meter_level` — clamped into `0..=1` (`NaN` -> `0.0`,
    /// `+inf` -> `1.0`, `-inf`/negative -> `0.0`, `-0.0` normalised
    /// to `0.0`). While set, [`master_peak_dbfs`] prefers this level
    /// over the derived peak and applies no further master gain
    /// (the tap is already post-master-gain). Only
    /// `master_meter_override` changes.
    ///
    /// Single-source rule: the app shell owns tap capture and decay
    /// (direct assignment on a fresh tap, exponential decay on a
    /// stale/paused poll) and calls this each poll to mirror its
    /// held level here for paint; nothing in this module decays the
    /// stored override on its own.
    pub fn set_master_meter_override(&mut self, level: f32) {
        self.master_meter_override = Some(clamp_meter_level(level));
    }

    /// Clear the master meter override (T2849): stores `None`, so
    /// [`master_peak_dbfs`] returns to the derived path (per-track
    /// meters after track faders and the master gain). Clearing an
    /// already-`None` override is a no-op. Only
    /// `master_meter_override` changes.
    pub fn clear_master_meter_override(&mut self) {
        self.master_meter_override = None;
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

    /// Sync `master_gain_db` from `timeline.master_audio_rack` (see
    /// [`master_gain_db_from_timeline`]): an absent rack/volume or a
    /// non-finite stored volume reads as unity (`0.0` dB). Only the
    /// master gain field changes; the per-track rows are untouched.
    /// `master_limiter_enabled` is state-only (the model has no
    /// limiter field to read — see its field docs) and is left
    /// exactly as-is, whatever the timeline holds.
    pub fn sync_master_from_timeline(&mut self, timeline: &model::Timeline) {
        self.master_gain_db = master_gain_db_from_timeline(timeline);
    }

    /// Write `master_gain_db` back to `timeline.master_audio_rack`
    /// (see [`apply_master_gain_db`]): the rack is created with an
    /// empty effects list when absent, otherwise its effects/`extra`
    /// and `pan` are preserved. Only the master rack's `volume`
    /// changes; the per-track rows are untouched.
    /// `master_limiter_enabled` is state-only (no model field to
    /// write it to) and is neither written nor altered here.
    pub fn apply_master_to_timeline(&self, timeline: &mut model::Timeline) {
        apply_master_gain_db(timeline, self.master_gain_db);
    }
}

// --- Playhead level source (T1212) ---------------------------------------

/// Per-track waveform peak slices for the playhead meter source
/// (T1212): entry `i` is track `i`'s peak buckets (one peak per
/// pixel at the current zoom; see [`instant_level_at`]).
pub type PerTrackPeaks<'a> = &'a [&'a [f32]];

/// Instantaneous peak level of one track's waveform `peaks` at the
/// playhead: the magnitude in bucket `floor(time_sec * px_per_sec)`.
///
/// Bucket geometry: `peaks` holds one bucket per pixel at the
/// current zoom (the layout [`crate::waveform::render_waveform`]
/// paints), so bucket `i` covers
/// `[i / px_per_sec, (i + 1) / px_per_sec)` seconds and the slice
/// spans `peaks.len() / px_per_sec` seconds. There is no
/// interpolation between buckets and no smoothing/state — the same
/// inputs always give the same level; decaying/holding is
/// [`TrackMixerState::tick_meter`]'s job (see
/// [`tick_meters_from_peaks`]).
///
/// Deliberately not delegating to
/// [`crate::waveform::level_at_time`]: its signature takes a
/// normalised `playhead01: f32`, not a time plus a zoom, and it
/// *clamps* the ends (`>= 1.0` reads the last bucket) where a
/// playhead source must read past-the-end as silence. The bucket
/// is therefore indexed locally; the peak sanitizing mirrors
/// `level_at_time`'s (`abs`, then clamp into `0..=1`) via
/// `clamp_meter_level`.
///
/// Silence (`0.0`) — never a panic, a neighbouring bucket, or a
/// non-finite result — for every unusable input: empty `peaks`, a
/// negative or non-finite `time_sec`, a non-finite or
/// non-positive `px_per_sec`, a `time_sec * px_per_sec` product
/// that overflows to infinity, and any time at or past the end of
/// the slice (bucket `>= peaks.len()`). A `NaN` peak reads as
/// silence, `±inf` saturates at full scale (via the `abs`), a
/// negative peak contributes its magnitude, and a finite peak
/// above `1.0` saturates at `1.0`. Pure: `peaks` is not mutated.
pub fn instant_level_at(peaks: &[f32], time_sec: f64, px_per_sec: f64) -> f32 {
    if peaks.is_empty()
        || !time_sec.is_finite()
        || time_sec < 0.0
        || !px_per_sec.is_finite()
        || px_per_sec <= 0.0
    {
        return 0.0;
    }
    // Bucket position in `f64`, checked against the slice length
    // before casting so a huge (but finite) product cannot wrap
    // the `usize` cast; `pos >= len` is the past-the-end case.
    let pos = time_sec * px_per_sec;
    if !pos.is_finite() || pos >= peaks.len() as f64 {
        return 0.0;
    }
    // `pos >= 0.0` here, so the cast floors it.
    clamp_meter_level(peaks[pos as usize].abs())
}

/// Instantaneous playhead level of one track out of a per-track
/// peaks slice: [`instant_level_at`] over
/// `track_peaks[track_index]` (see it for the bucket and
/// sanitizing rules).
///
/// A missing track — `track_index` at or past the end of
/// `track_peaks` — reads as silence (`0.0`), exactly like a track
/// whose peaks are empty, so callers can feed the result straight
/// into [`TrackMixerState::tick_meter`] and get the decay path.
/// Pure: nothing is mutated.
pub fn track_level_at(
    track_peaks: PerTrackPeaks<'_>,
    track_index: usize,
    time_sec: f64,
    px_per_sec: f64,
) -> f32 {
    match track_peaks.get(track_index) {
        Some(peaks) => instant_level_at(*peaks, time_sec, px_per_sec),
        None => 0.0,
    }
}

/// Advance every track's peak meter from per-track waveform peaks
/// at the playhead (T1212): each track's instantaneous level is
/// [`track_level_at`] over `track_peaks` in track order, fed into
/// [`TrackMixerState::tick_meter`] with `dt_sec` (see it for the
/// attack/decay and sanitizing rules — an attacking peak lands
/// even for an invalid `dt_sec`, while a decay step holds).
///
/// Zip semantics mirror [`MixerState::tick_all_meters`]: tracks
/// beyond the end of `track_peaks` (or with empty peaks) tick
/// with an instantaneous level of `0.0` — i.e. they only decay —
/// and extra peak slices beyond the track count are ignored, so
/// a short/empty `track_peaks` slice (or an empty mixer) is safe.
/// A playhead past the end of a track's peaks likewise reads as
/// silence and decays. Only the tracks' `meter_level`s change;
/// gains, pans, names and the master are untouched. The method
/// form is [`MixerState::tick_meters_from_peaks`].
pub fn tick_meters_from_peaks(
    state: &mut MixerState,
    track_peaks: PerTrackPeaks<'_>,
    time_sec: f64,
    px_per_sec: f64,
    dt_sec: f32,
) {
    for (index, track) in state.tracks.iter_mut().enumerate() {
        let instant = track_level_at(track_peaks, index, time_sec, px_per_sec);
        track.tick_meter(instant, dt_sec);
    }
}

// --- Project-model bridge ([`crate::model::Track`]) ----------------------
//
// Model reality (verified against `model.rs`): a track carries
// `muted: bool` and `solo: bool` directly, but there is no
// `Track.gain_db` / `Track.volume` / `Track.pan`. Gain and pan live
// in the optional `audio_rack: Option<AudioRack>` as linear
// `volume: Option<f64>` (0..4, 1.0 = 0 dB) and `pan: Option<f64>`
// (-1..1). Absent rack/volume/pan therefore reads as unity gain /
// centre pan on the way in, and is materialised (with an empty
// effects list) on the way out only for bound audio tracks. The
// timeline-level master rack follows the same volume conversion
// (but its `pan` is never written); see the master functions below
// `apply_mixer_state_to_tracks`.

/// Which entry of the project track slice a mixer row belongs to.
///
/// The mixer panel only lists *audio* tracks (see
/// [`mixer_bindings_from_tracks`]), so panel rows no longer line up
/// 1:1 with project track indices; this binding keeps the original
/// index so edits can be written back to the right track.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrackMixerBinding {
    /// Index into the original `&[model::Track]` slice this state
    /// was read from / must be written back to.
    pub track_index: usize,
    /// Sanitized mixer state for that track.
    pub state: TrackMixerState,
}

impl TrackMixerBinding {
    /// Create a binding, sanitizing `state` (gain via
    /// [`clamp_gain_db`], pan via [`clamp_pan`]).
    pub fn new(track_index: usize, state: TrackMixerState) -> Self {
        let mut state = state;
        state.sanitize();
        Self {
            track_index,
            state,
        }
    }
}

/// Whether a model track belongs in the mixer: **audio tracks only**
/// (`track_type == TrackType::Audio`), matching the rest of the
/// crate's track-kind handling. Video/image/text/graphics tracks
/// are skipped even though the model carries `muted`/`solo` on every
/// track and video tracks can hold audible clips — per-clip audio
/// (`Clip.volume`) is not mixer state and is never read or written
/// here.
fn is_audio_model_track(track: &model::Track) -> bool {
    track.track_type == model::TrackType::Audio
}

/// Whether any track counts as soloed for the metadata-only
/// audibility rule (see [`track_audible_metadata`]): any *non-hidden*
/// track with `solo` set.
///
/// A muted-but-soloed track still counts (it is what silences the
/// others), matching the web engine and the `audio_mixdown`
/// extractor; a hidden solo track neither plays nor suppresses
/// others, and `solo_safe` alone never counts as a solo. This is a
/// display approximation of the extractor's `any_solo`: it cannot
/// apply the extractor's extra "at least one audio-capable clip"
/// condition (that needs the media library), so a soloed track with
/// no audio-capable clip counts here but not in the mixdown. Pure.
pub fn any_solo_active(tracks: &[model::Track]) -> bool {
    tracks.iter().any(|track| !track.hidden && track.solo)
}

/// Metadata-only web-rule audibility of `tracks[index]` — the
/// display mirror of the rule the `audio_mixdown` extractor applies
/// in full:
///
/// ```text
/// audible = !hidden && !muted && (!any_solo || solo || solo_safe == Some(true))
/// ```
///
/// where `any_solo` is [`any_solo_active`] over the whole slice and
/// `index` is into the original (unfiltered) track slice, not a
/// mixer row. Only an explicit `solo_safe == Some(true)` exempts a
/// track from another track's solo: `None` (absent, e.g. older
/// projects) and `Some(false)` both read as off, matching the web
/// `soloSafe === true` check. Mute and hidden always win, including
/// over solo and solo-safe.
///
/// Display approximation: unlike the extractor (see
/// `audio_mixdown::mixdown_clips_from_project_with_skipped`), which
/// additionally requires a soloed track to hold at least one
/// audio-capable clip before it suppresses others, this helper has
/// no media library and so counts any non-hidden soloed track of
/// any type. Use it for panel/display state, not for deciding what
/// the mixdown renders. An out-of-bounds `index` is inaudible
/// (`false`), never a panic. Pure.
pub fn track_audible_metadata(tracks: &[model::Track], index: usize) -> bool {
    match tracks.get(index) {
        Some(track) => {
            !track.hidden
                && !track.muted
                && (!any_solo_active(tracks) || track.solo || track.solo_safe == Some(true))
        }
        None => false,
    }
}

/// Web-rule audibility of `tracks[index]` under the track's own
/// name; exactly [`track_audible_metadata`] (see it for the rule
/// and its documented divergence from the `audio_mixdown`
/// extractor's audio-capable-clip condition). Kept as the short
/// name for display callers. Pure; out-of-bounds `index` -> `false`.
pub fn track_audible(tracks: &[model::Track], index: usize) -> bool {
    track_audible_metadata(tracks, index)
}

/// Linear rack volume -> fader dB, sanitized.
///
/// `None` (absent rack or volume) is unity (`0.0` dB). A finite
/// non-positive volume is silence, reported as the finite floor
/// [`MIN_GAIN_DB`] (which [`gain_db_to_linear`] maps back to exactly
/// `0.0`) rather than [`SILENCE_DB`], so an unmuted-but-silent track
/// stays distinguishable from a muted one. Non-finite input falls
/// back to unity, mirroring [`clamp_gain_db`]. The dB conversion and
/// clamping happen in `f64` first so a dirty huge volume saturates
/// at [`MAX_GAIN_DB`] instead of overflowing the `f32` cast. (The
/// model's documented `0..4` volume range tops out at ~+12.04 dB,
/// just above the fader maximum, so a stored `4.0` round-trips as
/// ~3.98 — that saturation is the fader range, not data loss beyond
/// it.)
fn gain_db_from_model_volume(volume: Option<f64>) -> f32 {
    match volume {
        None => 0.0,
        Some(volume) if !volume.is_finite() => 0.0,
        Some(volume) if volume <= 0.0 => MIN_GAIN_DB,
        Some(volume) => {
            let db = 20.0 * volume.log10();
            if db >= MAX_GAIN_DB as f64 {
                MAX_GAIN_DB
            } else if db <= MIN_GAIN_DB as f64 {
                MIN_GAIN_DB
            } else {
                clamp_gain_db(db as f32)
            }
        }
    }
}

/// Rack pan -> mixer pan, sanitized: `None` is centre, non-finite
/// is centre, otherwise clamped into `-1..=1` via [`clamp_pan`]
/// (clamped in `f64` first, as in [`gain_db_from_model_volume`]).
fn pan_from_model_pan(pan: Option<f64>) -> f32 {
    match pan {
        None => 0.0,
        Some(pan) if !pan.is_finite() => 0.0,
        Some(pan) => clamp_pan(pan.clamp(MIN_PAN as f64, MAX_PAN as f64) as f32),
    }
}

/// Sanitized mixer state for one (audio) model track.
fn track_mixer_state_from_model_track(track: &model::Track) -> TrackMixerState {
    let (volume, pan) = match &track.audio_rack {
        Some(rack) => (rack.volume, rack.pan),
        None => (None, None),
    };
    let mut state = TrackMixerState {
        gain_db: gain_db_from_model_volume(volume),
        muted: track.muted,
        soloed: track.solo,
        pan: pan_from_model_pan(pan),
        // The model carries no meter reading: start at silence.
        meter_level: 0.0,
    };
    state.sanitize();
    state
}

/// Per-track bindings for the audio tracks in `tracks`, in original
/// order, each carrying its original slice index.
///
/// Every returned state is sanitized: gain via [`clamp_gain_db`]
/// (see [`gain_db_from_model_volume`] for the linear-volume edges)
/// and pan via [`clamp_pan`]. Non-audio tracks are skipped; an
/// all-non-audio or empty input yields an empty vec.
pub fn mixer_bindings_from_tracks(tracks: &[model::Track]) -> Vec<TrackMixerBinding> {
    tracks
        .iter()
        .enumerate()
        .filter(|(_, track)| is_audio_model_track(track))
        .map(|(track_index, track)| TrackMixerBinding {
            track_index,
            state: track_mixer_state_from_model_track(track),
        })
        .collect()
}

/// Display names for the audio tracks in `tracks`, cloned verbatim
/// from the model's `Track.name` (`model::Track::name`, a plain
/// `String`), in original order with non-audio tracks skipped.
///
/// Alignment guarantee: this applies the *same* audio-only filter
/// ([`is_audio_model_track`]) in the same order as
/// [`mixer_bindings_from_tracks`], so for the same slice
/// `names[i] == tracks[bindings[i].track_index].name` and
/// `names.len() == bindings.len()` — `names[i]` labels exactly the
/// row `bindings[i]` (and `MixerState::tracks[i]`, when built from
/// the same slice) belongs to. An all-non-audio or empty input
/// yields an empty vec. Names are *not* trimmed or otherwise
/// sanitized here; blank/whitespace names are stored raw and only
/// fall back to `Track {i+1}` at display time (see
/// [`display_name_for_track`]).
pub fn track_names_from_tracks(tracks: &[model::Track]) -> Vec<String> {
    tracks
        .iter()
        .filter(|track| is_audio_model_track(track))
        .map(|track| track.name.clone())
        .collect()
}

/// Whole-mixer state built from `tracks`: one sanitized
/// [`TrackMixerState`] per **audio** track, in audio-track order,
/// with unity master gain and the master limiter enabled (the
/// default; this tracks-only constructor cannot read the timeline,
/// and the limiter flag is state-only in any case). This constructor only receives tracks,
/// so it cannot read the timeline-level master; callers holding
/// the `Timeline` should call
/// [`MixerState::sync_master_from_timeline`] (or
/// [`master_gain_db_from_timeline`]) afterwards to seed the master
/// from `Timeline.master_audio_rack`.
///
/// Because non-audio tracks are skipped, `mixer.tracks[i]` is *not*
/// project track `i` in general. Use
/// [`mixer_state_and_bindings_from_tracks`] when the mapping back to
/// project indices is needed (the normal write-back flow), or pair
/// this with [`mixer_bindings_from_tracks`] — both apply the same
/// filter in the same order, so their states line up elementwise.
/// `track_names` is populated the same way (see
/// [`track_names_from_tracks`]), so `mixer.track_names[i]` lines up
/// with `mixer.tracks[i]` / `bindings[i]` elementwise.
pub fn mixer_state_from_tracks(tracks: &[model::Track]) -> MixerState {
    mixer_state_and_bindings_from_tracks(tracks).0
}

/// [`mixer_state_from_tracks`] plus the [`TrackMixerBinding`]s that
/// map each mixer row back to its original project track index.
/// The bindings' states are the rows the [`MixerState`] starts with;
/// after the panel edits the state, write back with
/// [`apply_mixer_state_to_tracks`]. The state's `track_names` come
/// from [`track_names_from_tracks`] over the same slice, so
/// `mixer.track_names[i] == tracks[bindings[i].track_index].name`
/// and all three vecs have the same (audio-only) length. The
/// mixer's `automation` lanes start empty: the model's
/// `Track.automation` lanes are *not* read here (absolute-linear
/// lanes replacing the fader vs the mixer's dB-offset lanes —
/// see the module docs for the mapping gap).
pub fn mixer_state_and_bindings_from_tracks(
    tracks: &[model::Track],
) -> (MixerState, Vec<TrackMixerBinding>) {
    let bindings = mixer_bindings_from_tracks(tracks);
    let mixer = MixerState {
        tracks: bindings.iter().map(|binding| binding.state).collect(),
        track_names: track_names_from_tracks(tracks),
        master_gain_db: 0.0,
        master_meter_override: None,
        master_limiter_enabled: true,
        automation: Vec::new(),
        playhead_sec: 0.0,
        automation_expanded: Vec::new(),
    };
    (mixer, bindings)
}

/// Write one sanitized mixer state onto one model track.
///
/// No-op for non-audio tracks (defensive: a stale or hand-built
/// binding must never mutate a video/text track). Writes only the
/// fields the model actually has: `muted`, `solo`, and — creating
/// the rack with an empty effects list when absent, otherwise
/// preserving its effects and `extra` — linear `volume`
/// (`gain_db_to_linear` of the clamped fader gain; `-60` dB writes
/// back as exactly `0.0`) and `pan`. Everything else is left
/// untouched, notably `solo_safe` (this prototype's audibility rule
/// deliberately omits solo-safe), track/clip automation, plugin
/// rack, sends, surround pan and per-clip volumes. Note the static
/// rack volume/pan is the base value: volume/pan automation, when
/// present, still overrides it during playback.
fn apply_track_mixer_state_to_model_track(track: &mut model::Track, state: &TrackMixerState) {
    if !is_audio_model_track(track) {
        return;
    }
    let mut state = *state;
    state.sanitize();

    track.muted = state.muted;
    track.solo = state.soloed;

    let rack = track.audio_rack.get_or_insert_with(|| model::AudioRack {
        effects: Vec::new(),
        volume: None,
        pan: None,
        extra: BTreeMap::new(),
    });
    rack.volume = Some(f64::from(gain_db_to_linear(state.gain_db)));
    rack.pan = Some(f64::from(state.pan));
}

/// Write `bindings` back onto `tracks` (see
/// [`apply_track_mixer_state_to_model_track`] for exactly which
/// model fields change).
///
/// Bindings whose `track_index` is out of bounds, or that point at
/// a non-audio track, are skipped; if a track is bound more than
/// once the last binding wins. Neither slice is reordered.
pub fn apply_mixer_to_tracks(bindings: &[TrackMixerBinding], tracks: &mut [model::Track]) {
    for binding in bindings {
        if let Some(track) = tracks.get_mut(binding.track_index) {
            apply_track_mixer_state_to_model_track(track, &binding.state);
        }
    }
}

/// Write an edited [`MixerState`] back onto `tracks` using
/// `bindings` (from [`mixer_state_and_bindings_from_tracks`]) for
/// the index mapping: `bindings[i]` supplies the project index and
/// `state.tracks[i]` supplies the (re-sanitized) values — the
/// bindings' own states are ignored, so panel edits made only in
/// the `MixerState` are not lost. Zips to the shorter of the two
/// lists; extra rows/bindings are ignored. This per-track
/// write-back does not write the master gain (it only receives
/// tracks); use [`apply_master_gain_db`] /
/// [`MixerState::apply_master_to_timeline`] for the timeline-level
/// master.
pub fn apply_mixer_state_to_tracks(
    state: &MixerState,
    bindings: &[TrackMixerBinding],
    tracks: &mut [model::Track],
) {
    for (binding, track_state) in bindings.iter().zip(state.tracks.iter()) {
        if let Some(track) = tracks.get_mut(binding.track_index) {
            apply_track_mixer_state_to_model_track(track, track_state);
        }
    }
}

/// Re-seed each bound track row's gain/pan from its model rack
/// (T2929): the model → mixer direction of the bridge, levels only.
///
/// Why this exists: the inspector's audio-FX snapshot writes the
/// owning track's rack via `AudioRackPanelState::apply_to_model`,
/// which overwrites rack `volume`/`pan` verbatim — the same fields
/// the mixer writes from its fader/pan state, so without a reseed
/// the two surfaces are last-writer-wins (T2907). Call this after
/// such an external rack write (the app's
/// `apply_inspector_to_model_clip`, after its audio-FX block) so the
/// panel row shows the rack's new levels instead of stale ones.
///
/// For each binding (in slice order, row = its position): resolve
/// `tracks[binding.track_index]`, skipping out-of-bounds bindings
/// and non-audio tracks (the same defensive no-ops as
/// [`apply_track_mixer_state_to_model_track`]), then copy the rack's
/// `volume`/`pan` through the same sanitizers the from-tracks
/// constructors use ([`gain_db_from_model_volume`] /
/// [`pan_from_model_pan`]) into **both** mirrors of the row —
/// `bindings[row].state` and, when present, `state.tracks[row]` —
/// so the painted panel row and the binding state other consumers
/// read (e.g. the app's automation base gain) cannot split-brain.
/// An absent rack/volume reads as unity (`0.0` dB) and an absent pan
/// as centre (`0.0`), exactly as a fresh
/// [`mixer_bindings_from_tracks`] build would read the same track:
/// a rack the inspector just cleared therefore resets the row to
/// unity/centre rather than leaving the stale fader. Non-finite
/// stored values fall back the same way; a finite non-positive
/// volume reads as the finite floor [`MIN_GAIN_DB`]; out-of-range
/// values saturate at the fader/pan bounds.
///
/// Nothing else changes. `tracks` is read-only, so rack effects
/// (including per-slot `bypassed`), rack/track `extra`, and every
/// other model field are preserved by construction — the mirror of
/// the write-back direction preserving effects/`extra` while
/// overwriting only volume/pan. On the mixer side only `gain_db`
/// and `pan` are written: `muted`/`soloed`, `meter_level`,
/// `track_names`, the master gain/limiter/meter override,
/// automation lanes, playhead, and expanded flags are all left
/// exactly as-is (unlike a wholesale
/// [`mixer_state_and_bindings_from_tracks`] rebuild, which would
/// reset meters, the limiter flag, and lane expansion). Length
/// mismatches are tolerated: a binding row with no
/// `state.tracks[row]` still syncs its binding state, and a state
/// row with no binding is untouched (it has no project track to
/// read). Duplicate bindings for one track each receive that
/// track's levels.
///
/// Scope: per-track only — [`TrackMixerBinding`]s carry no master
/// entry, and `MixerState` has no master pan field to reseed. The
/// master gain's model → mixer reseed already exists as
/// [`MixerState::sync_master_from_timeline`] /
/// [`master_gain_db_from_timeline`]; the inspector track-rack path
/// never writes `Timeline.master_audio_rack`, so no master reseed
/// is needed here.
pub fn sync_track_rack_levels_to_mixer(
    state: &mut MixerState,
    bindings: &mut [TrackMixerBinding],
    tracks: &[model::Track],
) {
    for (row, binding) in bindings.iter_mut().enumerate() {
        let Some(track) = tracks.get(binding.track_index) else {
            continue;
        };
        if !is_audio_model_track(track) {
            continue;
        }
        let (volume, pan) = match &track.audio_rack {
            Some(rack) => (rack.volume, rack.pan),
            None => (None, None),
        };
        let gain_db = gain_db_from_model_volume(volume);
        let pan = pan_from_model_pan(pan);
        binding.state.gain_db = gain_db;
        binding.state.pan = pan;
        if let Some(row_state) = state.tracks.get_mut(row) {
            row_state.gain_db = gain_db;
            row_state.pan = pan;
        }
    }
}

/// Master gain in dB read from `timeline.master_audio_rack`.
///
/// Uses the same linear-volume conversion as the per-track bridge
/// ([`gain_db_from_model_volume`]): an absent rack or absent
/// `volume`, and any non-finite stored volume, read as unity
/// (`0.0` dB, as [`clamp_gain_db`] falls back to); a finite
/// non-positive volume reads as the finite floor [`MIN_GAIN_DB`]
/// (which [`gain_db_to_linear`] maps back to exactly `0.0`); finite
/// positive volumes are converted and clamped into `-60..=12`.
/// Timeline-level only — this does not read
/// `timeline.rs`'s `TimelineState.track_mixer`.
pub fn master_gain_db_from_timeline(timeline: &model::Timeline) -> f32 {
    let volume = timeline
        .master_audio_rack
        .as_ref()
        .and_then(|rack| rack.volume);
    gain_db_from_model_volume(volume)
}

/// Write `gain_db` to `timeline.master_audio_rack.volume` as a
/// linear gain.
///
/// `gain_db` is sanitized via [`clamp_gain_db`] first (non-finite ->
/// unity `0.0` dB, out-of-range saturates at `-60..=12`), then
/// converted with [`gain_db_to_linear`] — so `-60` dB (or below,
/// after clamping) writes back as exactly `0.0`. Mirrors the
/// per-track rack handling: the master rack is created with an
/// empty effects list when absent, and otherwise its effects and
/// `extra` are preserved. `pan` is left untouched in both cases
/// (absent stays absent; a present value, however dirty, is not
/// sanitized or rewritten here). Nothing else on the timeline
/// changes.
pub fn apply_master_gain_db(timeline: &mut model::Timeline, gain_db: f32) {
    let gain_db = clamp_gain_db(gain_db);
    let rack = timeline.master_audio_rack.get_or_insert_with(|| model::AudioRack {
        effects: Vec::new(),
        volume: None,
        pan: None,
        extra: BTreeMap::new(),
    });
    rack.volume = Some(f64::from(gain_db_to_linear(gain_db)));
}

/// Paint one horizontal meter bar spanning the available width
/// (T2277), filled to `level` with the zone colours and geometry of
/// [`crate::waveform::render_meter`] / `crate::waveform::meter_rects`
/// (green `0.0..0.7`, yellow `0.7..0.9`, red `0.9..=1.0` — the pub
/// `crate::waveform::METER_*_COLOR` / `METER_*_START` constants — over
/// the theme slab track from `crate::waveform::waveform_slab_colors`).
///
/// `level`/`peak` are sanitized via [`meter_fill_fraction`]. When
/// the peak fraction is positive and differs from the level
/// fraction, a 2-point peak tick (white in dark mode, black in
/// light) is painted at the peak position, clamped inside the
/// bar; equal level/peak — the current per-track case, where
/// [`TrackMixerState::meter_level`] is itself the held peak —
/// draws no separate tick. The bar is [`crate::waveform::METER_HEIGHT`]
/// points tall, allocates its height even at zero width, and only
/// reads its inputs: nothing is mutated.
pub fn render_meter_bar(ui: &mut Ui, level: f32, peak: f32) -> egui::Response {
    let (level01, peak01) = meter_fill_fraction(level, peak);
    let width = ui.available_width();
    let width = if width.is_finite() { width.max(0.0) } else { 0.0 };
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(width, crate::waveform::METER_HEIGHT), egui::Sense::hover());
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return response;
    }
    let painter = ui.painter();
    let slab_colors = crate::waveform::waveform_slab_colors(ui.visuals().dark_mode);
    painter.rect_filled(rect, egui::Rounding::ZERO, slab_colors.meter_background);
    for (segment, color) in crate::waveform::meter_rects(rect, level01) {
        painter.rect_filled(segment, egui::Rounding::ZERO, color);
    }
    if peak01 > 0.0 && peak01 != level01 {
        let tick_width = 2.0f32.min(rect.width());
        let tick_x = (rect.left() + rect.width() * peak01 - tick_width / 2.0)
            .clamp(rect.left(), rect.right() - tick_width);
        let tick = egui::Rect::from_min_size(
            egui::pos2(tick_x, rect.top()),
            egui::vec2(tick_width, rect.height()),
        );
        let tick_color = if ui.visuals().dark_mode {
            egui::Color32::WHITE
        } else {
            egui::Color32::BLACK
        };
        painter.rect_filled(tick, egui::Rounding::ZERO, tick_color);
    }
    response
}

/// Render one track's mixer row: a label, `M` (mute) and `S` (solo)
/// toggle buttons (highlighted while active), and a dB fader slider
/// showing its value on the first line, plus a stereo pan slider
/// (formatted with [`pan_label`]) on a compact second line directly
/// beneath it, then a meter line (T2277): the held
/// [`TrackMixerState::meter_level`] painted by [`render_meter_bar`]
/// beside its [`TrackMixerState::meter_db`] readout. The pan gets
/// its own line because an egui slider takes the remaining width,
/// so a second slider in the same horizontal row would squeeze the
/// gain fader (the meter bar likewise takes the width left after
/// its labels, so it sits last on its line). The fader and pan
/// stay editable while muted/soloed — mute/solo only gate
/// audibility, they do not lock the gain or pan.
///
/// Mutates `track` in place (no side effects); gain and pan are
/// sanitized (clamped) before and after the widgets run.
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
    ui.add(
        Slider::new(&mut track.pan, MIN_PAN..=MAX_PAN)
            .text("Pan")
            .clamping(egui::SliderClamping::Always)
            .show_value(true)
            .custom_formatter(|v, _| pan_label(v as f32)),
    );
    // Meter line (T2277): paint only — `meter_level` is the held
    // peak (see tick_meter), so it serves as both level and peak;
    // the bar's peak tick stays hidden while the two are equal.
    // Until the app feeds tick_meters_from_peaks/tick_all_meters
    // (producer follow-up, see the module docs) this honestly
    // reads silence. Labels come first so the bar can claim the
    // exact remaining width.
    ui.horizontal(|ui| {
        ui.label("Meter");
        ui.label(format!("{:+.1} dB", track.meter_db()));
        render_meter_bar(ui, track.meter_level, track.meter_level);
    });

    track.sanitize();
}

/// Render the mixer panel into an existing `ui`: a heading, one row
/// per track (label, mute/solo toggles, gain fader and pan slider —
/// see [`render_track_mixer_row`]), then a separator and the master
/// section: the master gain slider with a "Master limiter" checkbox
/// bound directly to [`MixerState::master_limiter_enabled`] beside
/// it, and (T2277) a master meter line under it: the
/// [`master_peak_label`] readout with its bar (the
/// [`master_peak_dbfs`] peak — override when
/// [`MixerState::master_meter_override`] is set (T2849), otherwise
/// derived — converted back to a linear fraction via
/// [`gain_db_to_linear`], clamped by [`meter_fill_fraction`] inside
/// [`render_meter_bar`]).
/// Each row's label is
/// [`MixerState::track_display_name`] over `state.track_names`: the
/// trimmed stored name when present and non-blank, else the
/// auto-label `Track 1`, `Track 2`, … — so a shorter/longer
/// `track_names` vec (see the field docs) renders safely, and the
/// stored names themselves are never rewritten. A row that is
/// inaudible under the panel mute/solo rule (muted, or silenced by
/// another row's solo — see [`TrackMixerState::is_audible`]) gets a
/// ` (muted)` suffix on its label. Beneath each row's pan slider
/// sits a small "Automation" toggle (T1735, bound to
/// [`MixerState::automation_expanded`]): while a row is expanded
/// the panel calls [`render_automation_lane`] for that row with
/// [`MixerState::playhead_sec`] as the playhead, first ensuring
/// the row's lane entry exists via
/// [`MixerState::ensure_automation_for`] — so a lane entry is
/// created only when its toggle is first opened, never for a
/// collapsed row. The app sets `playhead_sec` per frame (see
/// [`MixerState::set_playhead_sec`]). An empty mixer shows a
/// `No audio tracks` placeholder row but still renders the master
/// slider and limiter checkbox.
///
/// Loudness line (T2857): directly under the master meter line,
/// the panel paints [`loudness_labels`] for the app-supplied
/// `loudness` snapshot (M/S/I; a `None` snapshot or a non-finite/
/// `None` readout paints `—`) followed by a "Reset loudness"
/// button. Clicking it sets `*loudness_reset_requested = true`;
/// the flag is otherwise left untouched (never cleared here), so
/// the caller owns initialization and consumption — this module
/// owns no meter and resets nothing itself (the app resets its
/// meter on the next poll after seeing the flag).
///
/// Mutates `state` in place (state only, no side effects beyond
/// the `loudness_reset_requested` latch above); all gains
/// and track pans are sanitized before and after the widgets run.
pub fn render_mixer_panel(
    ui: &mut Ui,
    state: &mut MixerState,
    loudness: Option<crate::loudness_meter::LoudnessSnapshot>,
    loudness_reset_requested: &mut bool,
) {
    state.sanitize();

    ui.heading("Mixer");
    ui.separator();

    if state.tracks.is_empty() {
        ui.label("No audio tracks");
    } else {
        // Labels are resolved up front (owned strings) so the
        // immutable `track_names` borrow does not overlap the
        // mutable per-track borrow below.
        let any_solo = state.any_soloed();
        let labels: Vec<String> = (0..state.tracks.len())
            .map(|index| {
                let label = state.track_display_name(index);
                // Panel-rule audibility: TrackMixerState carries no
                // hidden/solo_safe (see track_audible_metadata for
                // the model-track rule), so this is muted or
                // solo-suppressed under the panel rule.
                if state.tracks[index].is_audible(any_solo) {
                    label
                } else {
                    format!("{label} (muted)")
                }
            })
            .collect();
        // Borrow-safe per-row loop (T1735): iterate indices and
        // re-borrow `state` field-by-field each row, since the
        // track row needs `tracks[index]`, the toggle needs the
        // expanded flags, and the lane editor needs that row's
        // automation points plus the playhead — overlapping
        // `iter_mut()` borrows of `tracks` cannot serve all three.
        let track_count = state.tracks.len();
        for index in 0..track_count {
            render_track_mixer_row(ui, &labels[index], &mut state.tracks[index]);
            let mut expanded = state.automation_expanded_for(index);
            if ui
                .selectable_label(expanded, "Automation")
                .on_hover_text("Toggle gain automation lane")
                .clicked()
            {
                expanded = state.toggle_automation_expanded(index);
            }
            if expanded {
                // First open creates the default empty lane entry;
                // later opens reuse it (see ensure_automation_for).
                let playhead_sec = state.playhead_sec;
                let points = state.ensure_automation_for(index);
                render_automation_lane(ui, points, playhead_sec);
            }
        }
    }

    ui.separator();
    // Checkbox first so it claims its desired width before the
    // slider takes the remaining row width.
    ui.horizontal(|ui| {
        ui.checkbox(&mut state.master_limiter_enabled, "Master limiter");
        ui.add(
            Slider::new(&mut state.master_gain_db, MIN_GAIN_DB..=MAX_GAIN_DB)
                .text("Master")
                .clamping(egui::SliderClamping::Always)
                .show_value(true)
                .custom_formatter(|v, _| format!("{v:+.1} dB")),
        );
    });

    // Master meter line (T2277): paint the master peak (T2849:
    // the override level when set, otherwise the derived peak —
    // loudest audible track meter after faders + master gain).
    // Resolved to owned values first so the label/bar borrow
    // nothing from `state`; `-inf` (no audible tracks) converts to
    // `0.0` via gain_db_to_linear, hot peaks above 0 dBFS clamp to
    // full scale in meter_fill_fraction.
    let master_peak = master_peak_label(state);
    let master_level = gain_db_to_linear(master_peak_dbfs(state));
    ui.horizontal(|ui| {
        ui.label(master_peak);
        render_meter_bar(ui, master_level, master_level);
    });

    // Loudness line (T2857): M/S/I readouts under the master line,
    // then the reset request. Paint only — the meter lives in the
    // app, so the button latches the caller's flag and the app
    // resets on its next poll (see the fn docs).
    ui.horizontal(|ui| {
        for label in loudness_labels(loudness) {
            ui.label(label);
        }
        if ui
            .button("Reset loudness")
            .on_hover_text("Reset the loudness meter")
            .clicked()
        {
            *loudness_reset_requested = true;
        }
    });

    state.sanitize();
}

/// Render one track's gain automation lane editor (MIGRATION
/// 3.4.12 PARTIAL): a header line showing the lane's sampled
/// offset at the playhead and an "Add point at playhead" button,
/// then one row per point — a time `DragValue` (seconds, clamped
/// to `>= 0`), a value `DragValue` (dB, clamped to `-60..=12`),
/// and a "Remove" button.
///
/// The lane is sanitized before the widgets run and again after
/// (see [`sanitize_automation_points`]), so time edits re-sort
/// the lane and invalid/out-of-range entries cannot survive a
/// render. "Add point at playhead" seeds the new point with the
/// lane's current sampled value at the playhead, so adding a
/// point does not change playback until its value is dragged;
/// through [`add_automation_point`] it replaces any point within
/// [`AUTOMATION_POINT_EPS_SEC`] of the playhead instead of
/// duplicating it, and it is disabled for a non-finite
/// `playhead_sec` (a finite negative playhead clamps to `0` s,
/// matching [`sample_automation`]). Removing a row deletes
/// exactly that point (applied after the rows render, so the
/// remaining rows do not shift mid-frame). Mutates `points` in
/// place only (no side effects); no per-point labels beyond the
/// row number — the `DragValue`s show the values themselves.
///
/// Panel integration (T1735): [`render_mixer_panel`] calls this
/// per track while that row's "Automation" toggle is expanded,
/// passing the row's lane points (ensured via
/// [`MixerState::ensure_automation_for`] on first open) and
/// [`MixerState::playhead_sec`] as `playhead_sec` — the app sets
/// that field per frame (see [`MixerState::set_playhead_sec`]).
/// The panel loop iterates row indices and re-borrows per row, so
/// no split-borrow pre-pass is needed.
///
/// App-level alternative when a single track lane is edited
/// outside the panel:
///
/// ```ignore
/// render_automation_lane(ui, self.mixer.automation_for_mut(row), playhead_sec);
/// ```
pub fn render_automation_lane(ui: &mut Ui, points: &mut Vec<AutomationPoint>, playhead_sec: f64) {
    sanitize_automation_points(points);

    let playhead = if playhead_sec.is_finite() {
        playhead_sec.max(0.0)
    } else {
        0.0
    };
    let current_db = sample_automation(points, playhead_sec);
    ui.horizontal(|ui| {
        ui.label(format!(
            "Automation @ {playhead:.2}s: {current_db:+.1} dB"
        ));
        if ui
            .add_enabled(
                playhead_sec.is_finite(),
                egui::Button::new("Add point at playhead"),
            )
            .clicked()
        {
            add_automation_point(
                points,
                AutomationPoint {
                    time_sec: playhead,
                    value_db: current_db,
                },
            );
        }
    });

    if points.is_empty() {
        ui.label("No automation points");
    }
    let mut remove_index: Option<usize> = None;
    for index in 0..points.len() {
        ui.horizontal(|ui| {
            ui.label(format!("#{}", index + 1));
            ui.add(
                DragValue::new(&mut points[index].time_sec)
                    .speed(0.1)
                    .suffix("s")
                    .range(0.0..=f64::MAX),
            );
            ui.add(
                DragValue::new(&mut points[index].value_db)
                    .speed(0.1)
                    .suffix(" dB")
                    .range(MIN_GAIN_DB..=MAX_GAIN_DB),
            );
            if ui.button("Remove").clicked() {
                remove_index = Some(index);
            }
        });
    }
    if let Some(index) = remove_index {
        if index < points.len() {
            points.remove(index);
        }
    }

    sanitize_automation_points(points);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(gain_db: f32, muted: bool, soloed: bool) -> TrackMixerState {
        TrackMixerState {
            gain_db,
            muted,
            soloed,
            pan: 0.0,
            meter_level: 0.0,
        }
    }

    fn track_with_pan(
        gain_db: f32,
        muted: bool,
        soloed: bool,
        pan: f32,
    ) -> TrackMixerState {
        TrackMixerState {
            gain_db,
            muted,
            soloed,
            pan,
            meter_level: 0.0,
        }
    }

    fn track_with_meter(meter_level: f32) -> TrackMixerState {
        TrackMixerState {
            meter_level,
            ..TrackMixerState::default()
        }
    }

    fn approx(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() < 1e-4,
            "expected {expected}, got {actual}"
        );
    }

    fn approx_f64(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() < 1e-4,
            "expected {expected}, got {actual}"
        );
    }

    fn auto_point(time_sec: f64, value_db: f32) -> AutomationPoint {
        AutomationPoint { time_sec, value_db }
    }

    fn model_volume_point(time: f64, value: f64) -> model::AutomationPoint {
        model::AutomationPoint {
            time,
            value,
            extra: BTreeMap::new(),
        }
    }

    // --- state: defaults / sanitize / reset ----------------------------

    #[test]
    fn defaults_are_unity_unmuted_unsoloed() {
        let t = TrackMixerState::default();
        assert_eq!(t.gain_db, 0.0);
        assert!(!t.muted);
        assert!(!t.soloed);
        assert_eq!(t.pan, 0.0);
        assert_eq!(t.meter_level, 0.0);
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
    fn clamp_pan_bounds_non_finite_and_negative_zero() {
        assert_eq!(clamp_pan(-2.0), MIN_PAN);
        assert_eq!(clamp_pan(2.0), MAX_PAN);
        assert_eq!(clamp_pan(MIN_PAN), MIN_PAN);
        assert_eq!(clamp_pan(MAX_PAN), MAX_PAN);
        assert_eq!(clamp_pan(-0.25), -0.25);
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(clamp_pan(bad), 0.0, "pan {bad}");
        }
        assert_eq!(clamp_pan(-0.0), 0.0);
        assert!(clamp_pan(-0.0).is_sign_positive());
    }

    #[test]
    fn new_with_pan_and_sanitize_clamp_pan() {
        let t = TrackMixerState::new_with_pan(999.0, true, false, -999.0);
        assert_eq!(t, track_with_pan(MAX_GAIN_DB, true, false, MIN_PAN));
        let t = TrackMixerState::new_with_pan(f32::NAN, false, true, f32::INFINITY);
        assert_eq!(t, track_with_pan(0.0, false, true, 0.0));
        // `new` keeps its historic centre-pan default.
        assert_eq!(TrackMixerState::new(-3.5, false, false).pan, 0.0);

        let mut dirty = track_with_pan(-999.0, false, false, 999.0);
        dirty.sanitize();
        assert_eq!(dirty, track_with_pan(MIN_GAIN_DB, false, false, MAX_PAN));
        let mut dirty = track_with_pan(0.0, true, true, f32::NAN);
        dirty.sanitize();
        assert_eq!(dirty, track_with_pan(0.0, true, true, 0.0));
    }

    #[test]
    fn pan_label_formats_left_center_right() {
        // (input, expected): percent is abs(pan) * 100, rounded.
        // Mirrors `crate::inspector::pan_label`'s table.
        let cases = [
            (-1.0, "L100"),
            (-0.5, "L50"),
            (-0.3, "L30"),
            (-0.01, "L1"),
            (0.0, "Center"),
            (0.01, "R1"),
            (0.3, "R30"),
            (0.456, "R46"),
            (0.5, "R50"),
            (1.0, "R100"),
        ];
        for (pan, expected) in cases {
            assert_eq!(pan_label(pan), expected, "pan = {pan}");
        }
    }

    #[test]
    fn pan_label_sanitizes_input() {
        // Out of range saturates; non-finite and near-centre read Center.
        assert_eq!(pan_label(-2.0), "L100");
        assert_eq!(pan_label(2.0), "R100");
        assert_eq!(pan_label(-0.0), "Center");
        assert_eq!(pan_label(0.004), "Center");
        assert_eq!(pan_label(-0.004), "Center");
        assert_eq!(pan_label(f32::NAN), "Center");
        assert_eq!(pan_label(f32::INFINITY), "Center");
        assert_eq!(pan_label(f32::NEG_INFINITY), "Center");
    }

    #[test]
    fn master_gain_label_formats_master_gain_db() {
        let cases = [
            (0.0, "0.0 dB"),
            (-6.0, "-6.0 dB"),
            (2.5, "2.5 dB"),
            (-3.26, "-3.3 dB"),
            (12.0, "12.0 dB"),
            (-60.0, "-60.0 dB"),
        ];
        for (gain_db, expected) in cases {
            let state = MixerState {
                master_gain_db: gain_db,
                ..Default::default()
            };
            assert_eq!(master_gain_label(&state), expected, "gain = {gain_db}");
            // Pure: the stored gain is not rewritten.
            assert_eq!(state.master_gain_db, gain_db, "gain = {gain_db}");
        }
    }

    #[test]
    fn master_gain_label_sanitizes_input() {
        // Out-of-range saturates via `clamp_gain_db`; pure (no mutation).
        let mut state = MixerState {
            master_gain_db: 999.0,
            ..Default::default()
        };
        assert_eq!(master_gain_label(&state), "12.0 dB");
        assert_eq!(state.master_gain_db, 999.0);
        state.master_gain_db = -999.0;
        assert_eq!(master_gain_label(&state), "-60.0 dB");
        assert_eq!(state.master_gain_db, -999.0);
        // Non-finite falls back to unity; `-0.0` is normalised.
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            state.master_gain_db = bad;
            assert_eq!(master_gain_label(&state), "0.0 dB", "gain = {bad}");
        }
        state.master_gain_db = -0.0;
        assert_eq!(master_gain_label(&state), "0.0 dB");
    }

    #[test]
    fn track_gain_label_formats_track_gain_db() {
        let cases = [
            (0.0, "0.0 dB"),
            (-12.5, "-12.5 dB"),
            (2.5, "2.5 dB"),
            (1.26, "1.3 dB"),
            (12.0, "12.0 dB"),
            (-60.0, "-60.0 dB"),
        ];
        for (gain_db, expected) in cases {
            // Muted/soloed on purpose: the label is the fader gain,
            // unaffected by mute/solo state.
            let track = track(gain_db, true, true);
            assert_eq!(track_gain_label(&track), expected, "gain = {gain_db}");
            assert_eq!(track.gain_db, gain_db, "gain = {gain_db}");
        }
    }

    #[test]
    fn track_gain_label_sanitizes_input() {
        assert_eq!(track_gain_label(&track(999.0, false, false)), "12.0 dB");
        assert_eq!(track_gain_label(&track(-999.0, false, false)), "-60.0 dB");
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(
                track_gain_label(&track(bad, false, false)),
                "0.0 dB",
                "gain = {bad}"
            );
        }
        assert_eq!(track_gain_label(&track(-0.0, false, false)), "0.0 dB");
    }

    #[test]
    fn reset_restores_defaults() {
        let mut t = track(-20.0, true, true);
        t.reset();
        assert_eq!(t, TrackMixerState::default());
    }

    // --- peak meter (T1070) ----------------------------------------------

    #[test]
    fn meter_defaults_to_silence_in_every_constructor_and_reset() {
        assert_eq!(TrackMixerState::default().meter_level, 0.0);
        assert_eq!(TrackMixerState::new(-3.0, true, true).meter_level, 0.0);
        assert_eq!(
            TrackMixerState::new_with_pan(-3.0, true, true, 0.5).meter_level,
            0.0
        );
        assert_eq!(track(0.0, false, false).meter_level, 0.0);
        assert_eq!(track_with_pan(0.0, false, false, 0.5).meter_level, 0.0);

        // Reset also clears a held peak (via Default).
        let mut t = TrackMixerState::default();
        t.tick_meter(0.9, 0.016);
        assert_eq!(t.meter_level, 0.9);
        t.reset();
        assert_eq!(t, TrackMixerState::default());
    }

    #[test]
    fn meter_attack_snaps_from_silence_and_clamps() {
        // Instant-ish attack: straight to the sample, no ramp, even
        // for a tiny (or invalid) dt.
        let mut t = TrackMixerState::default();
        t.tick_meter(0.8, 0.016);
        assert_eq!(t.meter_level, 0.8);
        // A higher sample attacks again from the held level.
        t.tick_meter(0.95, f32::NAN);
        assert_eq!(t.meter_level, 0.95);
        // A lower sample does not pull the meter down (decay path,
        // covered below) — here dt = 0 freezes that decay entirely.
        t.tick_meter(0.1, 0.0);
        assert_eq!(t.meter_level, 0.95);

        // Finite samples saturate at full scale / silence.
        let mut t = TrackMixerState::default();
        t.tick_meter(2.5, 0.016);
        assert_eq!(t.meter_level, 1.0);
        let mut t = TrackMixerState::default();
        t.tick_meter(-0.5, 0.016);
        assert_eq!(t.meter_level, 0.0);
    }

    #[test]
    fn meter_decay_is_exponential_with_tau_quarter_second() {
        // exp(-dt / 0.25): dt = tau -> e^-1, dt = 2*tau -> e^-2,
        // dt = 0.1 -> e^-0.4, dt = 0.05 -> e^-0.2.
        assert_eq!(METER_DECAY_TAU_SEC, 0.25);
        let mut t = track_with_meter(1.0);
        t.tick_meter(0.0, 0.25);
        approx(t.meter_level, 0.367_879_4); // e^-1
        // A second quiet tau multiplies again: e^-1 * e^-1 = e^-2.
        t.tick_meter(0.0, 0.25);
        approx(t.meter_level, 0.135_335_3); // e^-2

        let mut t = track_with_meter(1.0);
        t.tick_meter(0.0, 0.1);
        approx(t.meter_level, 0.670_320_0); // e^-0.4

        let mut t = track_with_meter(1.0);
        t.tick_meter(0.0, 0.05);
        approx(t.meter_level, 0.818_730_8); // e^-0.2

        let mut t = track_with_meter(1.0);
        t.tick_meter(0.0, 0.5);
        approx(t.meter_level, 0.135_335_3); // e^-2 in one step

        // A lower (but nonzero) sample still takes the decay path:
        // the meter decays from its held peak, it does not chase the
        // sample down. 0.8 * e^-1.
        let mut t = track_with_meter(0.8);
        t.tick_meter(0.2, 0.25);
        approx(t.meter_level, 0.294_303_6);
    }

    #[test]
    fn meter_tick_invalid_inputs_decay_only_or_hold() {
        // Non-finite instant levels never attack (+inf does not pin
        // the meter at 1.0): they decay like silence. 0.8 * e^-1.
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut t = track_with_meter(0.8);
            t.tick_meter(bad, 0.25);
            approx(t.meter_level, 0.294_303_6);
        }
        // Invalid dt (non-finite or <= 0) sanitizes to 0: a
        // non-attacking tick holds the level exactly...
        for bad_dt in [0.0, -0.1, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut t = track_with_meter(0.8);
            t.tick_meter(0.0, bad_dt);
            assert_eq!(t.meter_level, 0.8, "dt {bad_dt}");
        }
        // ...but an attacking sample still lands with an invalid dt.
        let mut t = track_with_meter(0.2);
        t.tick_meter(0.7, f32::NAN);
        assert_eq!(t.meter_level, 0.7);
        // A dirty held level is clamped before use: NaN reads as
        // silence (so 0.4 attacks), hot clamps to full scale and
        // then decays (e^-1).
        let mut t = track_with_meter(f32::NAN);
        t.tick_meter(0.4, 0.25);
        assert_eq!(t.meter_level, 0.4);
        let mut t = track_with_meter(2.0);
        t.tick_meter(0.0, 0.25);
        approx(t.meter_level, 0.367_879_4);
    }

    #[test]
    fn meter_db_conversion_and_clamping() {
        assert_eq!(track_with_meter(1.0).meter_db(), 0.0);
        approx(track_with_meter(0.5).meter_db(), -6.020_6);
        approx(track_with_meter(0.1).meter_db(), -20.0);
        approx(track_with_meter(0.001).meter_db(), -60.0);
        // Silence and anything at/below the 1e-6 floor read the
        // finite -60 dB floor, never -inf/NaN.
        assert_eq!(track_with_meter(0.0).meter_db(), MIN_GAIN_DB);
        assert_eq!(track_with_meter(0.000_1).meter_db(), MIN_GAIN_DB);
        assert_eq!(track_with_meter(-0.5).meter_db(), MIN_GAIN_DB);
        assert_eq!(track_with_meter(f32::NAN).meter_db(), MIN_GAIN_DB);
        // Hot levels clamp to 0 dB.
        assert_eq!(track_with_meter(2.0).meter_db(), 0.0);
        assert_eq!(track_with_meter(f32::INFINITY).meter_db(), 0.0);
        // Pure: reading the meter does not mutate it.
        let t = track_with_meter(0.5);
        let _ = t.meter_db();
        assert_eq!(t.meter_level, 0.5);
    }

    #[test]
    fn meter_sanitize_clamps_dirty_level() {
        for (dirty, expected) in [
            (2.0, 1.0),
            (f32::INFINITY, 1.0),
            (-1.0, 0.0),
            (f32::NEG_INFINITY, 0.0),
            (f32::NAN, 0.0),
            (0.5, 0.5),
            (0.0, 0.0),
            (1.0, 1.0),
        ] {
            let mut t = track_with_meter(dirty);
            t.sanitize();
            assert_eq!(t.meter_level, expected, "dirty {dirty}");
        }
    }

    #[test]
    fn tick_all_meters_zips_levels_and_missing_levels_decay() {
        let mut mixer = MixerState::new(vec![
            track(0.0, false, false),
            track(-3.0, false, false),
            track(3.0, true, false),
        ]);
        mixer.tracks[1].meter_level = 0.8;
        mixer.tracks[2].meter_level = 0.5;
        let gains_before: Vec<f32> = mixer.tracks.iter().map(|t| t.gain_db).collect();

        // Row 0 attacks, row 1 decays (0.8 * e^-1), row 2 has no
        // level supplied and decays from its held peak (0.5 * e^-1).
        mixer.tick_all_meters(&[0.9, 0.0], 0.25);
        assert_eq!(mixer.tracks[0].meter_level, 0.9);
        approx(mixer.tracks[1].meter_level, 0.294_303_6);
        approx(mixer.tracks[2].meter_level, 0.183_939_7);
        // Only meter levels moved.
        assert_eq!(
            mixer.tracks.iter().map(|t| t.gain_db).collect::<Vec<_>>(),
            gains_before
        );

        // Empty levels: every track decays (here dt = 0.5 -> e^-2).
        mixer.tick_all_meters(&[], 0.5);
        approx(mixer.tracks[0].meter_level, 0.9 * 0.135_335_3);
        approx(mixer.tracks[1].meter_level, 0.294_303_6 * 0.135_335_3);
        approx(mixer.tracks[2].meter_level, 0.183_939_7 * 0.135_335_3);

        // Extra levels beyond the track count are ignored.
        let mut single = MixerState::new(vec![track_with_meter(0.2)]);
        single.tick_all_meters(&[0.0, 1.0], 0.25);
        assert_eq!(single.tracks.len(), 1);
        approx(single.tracks[0].meter_level, 0.2 * 0.367_879_4);

        // Invalid dt reaches every track: attacks land, decays hold.
        let mut mixer = MixerState::new(vec![
            track_with_meter(0.1),
            track_with_meter(0.8),
        ]);
        mixer.tick_all_meters(&[0.6, 0.0], f32::NAN);
        assert_eq!(mixer.tracks[0].meter_level, 0.6);
        assert_eq!(mixer.tracks[1].meter_level, 0.8);

        // An empty mixer ticks without panicking.
        let mut empty = MixerState::default();
        empty.tick_all_meters(&[1.0], 0.25);
        assert!(empty.tracks.is_empty());
    }

    // --- playhead level source (T1212) -----------------------------------

    #[test]
    fn instant_level_at_known_peaks_and_bucket_boundaries() {
        // px_per_sec = 4: each bucket spans 0.25 s, so the four
        // peaks cover [0, 1) s. The bucket is
        // floor(time_sec * px_per_sec); boundaries belong to the
        // bucket they start.
        let peaks = [0.1, 0.5, 0.9, 0.2];
        assert_eq!(instant_level_at(&peaks, 0.0, 4.0), 0.1);
        assert_eq!(instant_level_at(&peaks, 0.24, 4.0), 0.1);
        assert_eq!(instant_level_at(&peaks, 0.25, 4.0), 0.5);
        assert_eq!(instant_level_at(&peaks, 0.49, 4.0), 0.5);
        assert_eq!(instant_level_at(&peaks, 0.5, 4.0), 0.9);
        assert_eq!(instant_level_at(&peaks, 0.75, 4.0), 0.2);
        assert_eq!(instant_level_at(&peaks, 0.99, 4.0), 0.2);

        // The zoom remaps the same times: at 2 px/s each bucket
        // spans 0.5 s, so 0.99 s is still bucket 1, not bucket 3.
        assert_eq!(instant_level_at(&peaks, 0.49, 2.0), 0.1);
        assert_eq!(instant_level_at(&peaks, 0.5, 2.0), 0.5);
        assert_eq!(instant_level_at(&peaks, 0.99, 2.0), 0.5);

        // Peaks are magnitudes: a negative peak reads by abs.
        assert_eq!(instant_level_at(&[-0.5, 0.25], 0.05, 10.0), 0.5);
        assert_eq!(instant_level_at(&[-0.5, 0.25], 0.15, 10.0), 0.25);
    }

    #[test]
    fn instant_level_at_oob_and_invalid_inputs_are_silence() {
        let peaks = [0.1, 0.5, 0.9, 0.2];
        // At 4 px/s the slice spans exactly 1 s: a time at (or
        // past) the end is out of bounds -> silence, so a meter
        // fed from it decays instead of holding the last bucket.
        for time in [1.0, 1.25, 100.0, f64::INFINITY] {
            assert_eq!(instant_level_at(&peaks, time, 4.0), 0.0, "time {time}");
        }
        // Negative and non-finite times are silence too, as is a
        // huge finite product that overflows the bucket position.
        for time in [-0.001, -5.0, f64::NEG_INFINITY, f64::NAN] {
            assert_eq!(instant_level_at(&peaks, time, 4.0), 0.0, "time {time}");
        }
        assert_eq!(instant_level_at(&peaks, 1e308, 10.0), 0.0);
        // An unusable zoom cannot map time to a bucket.
        for px in [0.0, -4.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(instant_level_at(&peaks, 0.25, px), 0.0, "px {px}");
        }
        // Empty peaks: silence at every time/zoom.
        assert_eq!(instant_level_at(&[], 0.0, 4.0), 0.0);
        assert_eq!(instant_level_at(&[], f64::NAN, f64::NAN), 0.0);
        // -0.0 is the start of the timeline, not before it.
        assert_eq!(instant_level_at(&peaks, -0.0, 4.0), 0.1);
    }

    #[test]
    fn instant_level_at_sanitizes_peak_values() {
        // One bucket per 0.1 s at 10 px/s; sample each bucket at
        // its midpoint. NaN -> silence, ±inf and hot finite peaks
        // saturate at full scale, -0.0 reads as +0.0.
        let peaks = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -0.25, 2.0, -0.0];
        let expected = [0.0, 1.0, 1.0, 0.25, 1.0, 0.0];
        for (i, &want) in expected.iter().enumerate() {
            let time = i as f64 * 0.1 + 0.05;
            let got = instant_level_at(&peaks, time, 10.0);
            assert_eq!(got, want, "bucket {i}");
            assert!(got.is_finite(), "bucket {i} must stay finite");
        }
        assert!(instant_level_at(&peaks, 0.55, 10.0).is_sign_positive());
    }

    #[test]
    fn track_level_at_selects_one_track_and_missing_tracks_are_silence() {
        let track_peaks: [&[f32]; 4] = [&[0.1, 0.9], &[0.3, 0.4], &[], &[0.8]];
        // Bucket 1 at 10 px/s starts at 0.1 s.
        assert_eq!(track_level_at(&track_peaks, 0, 0.05, 10.0), 0.1);
        assert_eq!(track_level_at(&track_peaks, 0, 0.15, 10.0), 0.9);
        assert_eq!(track_level_at(&track_peaks, 1, 0.05, 10.0), 0.3);
        // An empty peaks slice is silence...
        assert_eq!(track_level_at(&track_peaks, 2, 0.05, 10.0), 0.0);
        // ...as is a single bucket read past its 0.1 s span...
        assert_eq!(track_level_at(&track_peaks, 3, 0.05, 10.0), 0.8);
        assert_eq!(track_level_at(&track_peaks, 3, 0.15, 10.0), 0.0);
        // ...and a track index with no peaks slice at all.
        assert_eq!(track_level_at(&track_peaks, 4, 0.05, 10.0), 0.0);
        assert_eq!(track_level_at(&track_peaks, 99, 0.05, 10.0), 0.0);
        assert_eq!(track_level_at(&track_peaks, 0, f64::NAN, 10.0), 0.0);
        // Agrees with instant_level_at on the selected slice.
        assert_eq!(
            track_level_at(&track_peaks, 1, 0.15, 10.0),
            instant_level_at(track_peaks[1], 0.15, 10.0)
        );
    }

    #[test]
    fn tick_meters_from_peaks_attacks_from_peaks_and_decays_oob() {
        let mut mixer = MixerState::new(vec![
            track(0.0, false, false),
            track(-3.0, false, false),
            track(3.0, true, false),
        ]);
        mixer.tracks[1].meter_level = 0.8;
        mixer.tracks[2].meter_level = 0.5;
        let gains_before: Vec<f32> = mixer.tracks.iter().map(|t| t.gain_db).collect();
        // Two peak slices for three tracks; bucket 1 at 10 px/s.
        let track_peaks: [&[f32]; 2] = [&[0.2, 0.9], &[0.4, 0.1]];

        // Track 0 attacks straight to its peak, track 1 decays
        // from its held level (0.8 * e^-1: its peak is lower),
        // track 2 has no peaks and decays (0.5 * e^-1).
        tick_meters_from_peaks(&mut mixer, &track_peaks, 0.15, 10.0, 0.25);
        assert_eq!(mixer.tracks[0].meter_level, 0.9);
        approx(mixer.tracks[1].meter_level, 0.294_303_6);
        approx(mixer.tracks[2].meter_level, 0.183_939_7);
        assert_eq!(
            mixer.tracks.iter().map(|t| t.gain_db).collect::<Vec<_>>(),
            gains_before,
            "only meter levels move"
        );

        // A playhead past every slice reads silence everywhere,
        // so a second tick decays each meter by another e^-1.
        tick_meters_from_peaks(&mut mixer, &track_peaks, 10.0, 10.0, 0.25);
        approx(mixer.tracks[0].meter_level, 0.9 * 0.367_879_4);
        approx(mixer.tracks[1].meter_level, 0.8 * 0.367_879_4 * 0.367_879_4);
        approx(mixer.tracks[2].meter_level, 0.5 * 0.367_879_4 * 0.367_879_4);

        // An invalid time also reads as silence (decay only),
        // while an invalid dt still lets an attacking peak land
        // (both via tick_meter's own sanitizing).
        let mut mixer = MixerState::new(vec![track_with_meter(0.8), track_with_meter(0.2)]);
        let peaks: [&[f32]; 2] = [&[1.0], &[0.9]];
        tick_meters_from_peaks(&mut mixer, &peaks, f64::NAN, 10.0, 0.25);
        approx(mixer.tracks[0].meter_level, 0.8 * 0.367_879_4);
        approx(mixer.tracks[1].meter_level, 0.2 * 0.367_879_4);
        tick_meters_from_peaks(&mut mixer, &peaks, 0.05, 10.0, f32::NAN);
        assert_eq!(mixer.tracks[0].meter_level, 1.0);
        assert_eq!(mixer.tracks[1].meter_level, 0.9);

        // The MixerState method form agrees; extra peak slices
        // beyond the track count are ignored, and an empty
        // track_peaks slice decays every track.
        let mut single = MixerState::new(vec![track_with_meter(0.2)]);
        let peaks: [&[f32]; 2] = [&[0.0, 0.6], &[1.0]];
        single.tick_meters_from_peaks(&peaks, 0.15, 10.0, 0.25);
        assert_eq!(single.tracks.len(), 1);
        assert_eq!(single.tracks[0].meter_level, 0.6);
        single.tick_meters_from_peaks(&[], 0.15, 10.0, 0.25);
        approx(single.tracks[0].meter_level, 0.6 * 0.367_879_4);

        // An empty mixer ticks without panicking.
        let mut empty = MixerState::default();
        tick_meters_from_peaks(&mut empty, &peaks, 0.0, 10.0, 0.25);
        assert!(empty.tracks.is_empty());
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

    // --- master limiter meter math (T1780) -----------------------------

    #[test]
    fn limiter_reduction_db_at_below_and_above_ceiling() {
        assert_eq!(LIMITER_MIN_REDUCTION_DB, -24.0);
        assert_eq!(LIMITER_MAX_REDUCTION_DB, 0.0);
        // Exactly at the ceiling: no reduction (and no `-0.0`).
        assert_eq!(limiter_reduction_db(-1.0, -1.0), 0.0);
        assert!(limiter_reduction_db(-1.0, -1.0).is_sign_positive());
        assert_eq!(limiter_reduction_db(-0.0, -0.0), 0.0);
        assert!(limiter_reduction_db(-0.0, -0.0).is_sign_positive());
        // Below the ceiling: still no reduction.
        assert_eq!(limiter_reduction_db(-6.0, -1.0), 0.0);
        assert_eq!(limiter_reduction_db(-60.0, 0.0), 0.0);
        // Above the ceiling: negative, in proportion to the excess.
        assert_eq!(limiter_reduction_db(0.0, -1.0), -1.0);
        assert_eq!(limiter_reduction_db(-0.5, -1.0), -0.5);
        assert_eq!(limiter_reduction_db(3.0, -3.0), -6.0);
        // Far above: saturates at the -24 dB floor, never below.
        assert_eq!(limiter_reduction_db(0.0, -24.0), LIMITER_MIN_REDUCTION_DB);
        assert_eq!(limiter_reduction_db(0.0, -25.0), LIMITER_MIN_REDUCTION_DB);
        assert_eq!(limiter_reduction_db(100.0, -1.0), LIMITER_MIN_REDUCTION_DB);
    }

    #[test]
    fn limiter_reduction_db_sanitizes_non_finite_inputs() {
        // Non-finite peak: no reduction, even for `+inf`.
        for bad_peak in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(
                limiter_reduction_db(bad_peak, -1.0),
                0.0,
                "peak {bad_peak}"
            );
        }
        // `NaN` / `+inf` ceiling: no reduction; `-inf` ceiling:
        // saturated at the floor.
        assert_eq!(limiter_reduction_db(-6.0, f32::NAN), 0.0);
        assert_eq!(limiter_reduction_db(-6.0, f32::INFINITY), 0.0);
        assert_eq!(
            limiter_reduction_db(-6.0, f32::NEG_INFINITY),
            LIMITER_MIN_REDUCTION_DB
        );
    }

    #[test]
    fn limiter_gain_reduction_linear_ratio_has_minimum_one() {
        // At or below the ceiling (and for silence): ratio 1.
        assert_eq!(limiter_gain_reduction_linear(1.0, 1.0), 1.0);
        assert_eq!(limiter_gain_reduction_linear(0.5, 1.0), 1.0);
        assert_eq!(limiter_gain_reduction_linear(0.0, 1.0), 1.0);
        // Above the ceiling: the over-ceiling ratio itself.
        assert_eq!(limiter_gain_reduction_linear(2.0, 1.0), 2.0);
        assert_eq!(limiter_gain_reduction_linear(4.0, 0.5), 8.0);
        approx(limiter_gain_reduction_linear(0.75, 0.5), 1.5);
        // Reciprocal of the dB helper's apply-multiplier: a peak
        // twice the ceiling is ~6.02 dB over, so the ratio
        // undoes `gain_db_to_linear(limiter_reduction_db(..))`.
        let ratio = limiter_gain_reduction_linear(2.0, 1.0);
        let multiplier = gain_db_to_linear(limiter_reduction_db(
            linear_to_gain_db(2.0),
            linear_to_gain_db(1.0),
        ));
        approx(ratio * multiplier, 1.0);
    }

    #[test]
    fn limiter_gain_reduction_linear_sanitizes_inputs() {
        // Non-finite or non-positive peak: ratio 1 (no reduction).
        for bad_peak in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1.0] {
            assert_eq!(
                limiter_gain_reduction_linear(bad_peak, 0.5),
                1.0,
                "peak {bad_peak}"
            );
        }
        // `NaN` / negative / `-inf` ceiling: ratio 1; a `+inf`
        // ceiling is never exceeded by a finite peak.
        for bad_ceiling in [f32::NAN, -1.0, f32::NEG_INFINITY] {
            assert_eq!(
                limiter_gain_reduction_linear(2.0, bad_ceiling),
                1.0,
                "ceiling {bad_ceiling}"
            );
        }
        assert_eq!(limiter_gain_reduction_linear(2.0, f32::INFINITY), 1.0);
        // A zero ceiling cannot be reached by finite scaling.
        assert_eq!(
            limiter_gain_reduction_linear(2.0, 0.0),
            f32::INFINITY
        );
    }

    #[test]
    fn master_peak_after_gain_is_a_saturating_add() {
        // Plain add for in-range values.
        assert_eq!(master_peak_after_gain(-6.0, 3.0), -3.0);
        assert_eq!(master_peak_after_gain(-6.0, 0.0), -6.0);
        assert_eq!(master_peak_after_gain(0.0, 12.0), MAX_GAIN_DB);
        // The gain itself saturates via `clamp_gain_db` first.
        assert_eq!(master_peak_after_gain(0.0, 999.0), MAX_GAIN_DB);
        assert_eq!(master_peak_after_gain(-6.0, 999.0), 6.0);
        // And so does the sum.
        assert_eq!(master_peak_after_gain(10.0, 5.0), MAX_GAIN_DB);
        assert_eq!(master_peak_after_gain(-100.0, 0.0), MIN_GAIN_DB);
        assert_eq!(master_peak_after_gain(-60.0, -60.0), MIN_GAIN_DB);
        // Extreme finite peaks saturate at the fader bounds.
        assert_eq!(master_peak_after_gain(f32::MAX, 12.0), MAX_GAIN_DB);
        assert_eq!(master_peak_after_gain(-f32::MAX, -12.0), MIN_GAIN_DB);
        // A non-finite gain falls back to unity via `clamp_gain_db`.
        for bad_gain in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(
                master_peak_after_gain(-6.0, bad_gain),
                -6.0,
                "gain {bad_gain}"
            );
        }
    }

    #[test]
    fn master_peak_after_gain_non_finite_peak_reads_as_meter_state() {
        // Silence stays silence and hot stays hot; a `NaN` reading
        // is silence, never full scale, whatever the gain.
        assert_eq!(master_peak_after_gain(f32::NEG_INFINITY, 6.0), SILENCE_DB);
        assert_eq!(
            master_peak_after_gain(f32::INFINITY, 6.0),
            f32::INFINITY
        );
        assert_eq!(master_peak_after_gain(f32::NAN, 6.0), SILENCE_DB);
        assert_eq!(master_peak_after_gain(f32::NAN, f32::NAN), SILENCE_DB);
    }

    // --- master peak label (T2039) -------------------------------------

    fn audible_track(meter_level: f32, gain_db: f32) -> TrackMixerState {
        let mut t = track(gain_db, false, false);
        t.meter_level = meter_level;
        t
    }

    fn mixer_with_tracks(
        tracks: Vec<TrackMixerState>,
        master_gain_db: f32,
    ) -> MixerState {
        MixerState {
            tracks,
            master_gain_db,
            ..Default::default()
        }
    }

    #[test]
    fn master_peak_dbfs_is_loudest_audible_post_fader_peak() {
        // Full scale, unity everywhere.
        let state = mixer_with_tracks(vec![audible_track(1.0, 0.0)], 0.0);
        assert_eq!(master_peak_dbfs(&state), 0.0);
        assert_eq!(master_peak_label(&state), "Peak 0.0 dBFS");
        // Half-scale held meter: 20*log10(0.5) ~= -6.02 dBFS.
        let state = mixer_with_tracks(vec![audible_track(0.5, 0.0)], 0.0);
        approx(master_peak_dbfs(&state), -6.020_6);
        assert_eq!(master_peak_label(&state), "Peak -6.0 dBFS");
        // The track fader folds in: a full-scale meter behind a
        // -6 dB fader peaks at -6 dBFS, not 0.
        let state = mixer_with_tracks(vec![audible_track(1.0, -6.0)], 0.0);
        assert_eq!(master_peak_dbfs(&state), -6.0);
        assert_eq!(master_peak_label(&state), "Peak -6.0 dBFS");
        // Loudest contributor wins, then the master gain applies:
        // max(-20, -6.0206) - 3 ~= -9.0206.
        let state = mixer_with_tracks(
            vec![audible_track(0.1, 0.0), audible_track(0.5, 0.0)],
            -3.0,
        );
        approx(master_peak_dbfs(&state), -9.020_6);
        assert_eq!(master_peak_label(&state), "Peak -9.0 dBFS");
        // Saturating: 0 + 12 (track) + 12 (master) clamps at +12.
        let state = mixer_with_tracks(vec![audible_track(1.0, 12.0)], 12.0);
        assert_eq!(master_peak_dbfs(&state), MAX_GAIN_DB);
        assert_eq!(master_peak_label(&state), "Peak 12.0 dBFS");
    }

    #[test]
    fn master_peak_dbfs_silence_and_no_audible_tracks() {
        // No tracks at all: no contributor reads as silence.
        let state = MixerState::default();
        assert_eq!(master_peak_dbfs(&state), SILENCE_DB);
        assert_eq!(master_peak_label(&state), "Peak -inf dBFS");
        // An audible but silent track reads the finite floor,
        // not -inf.
        let state = mixer_with_tracks(vec![audible_track(0.0, 0.0)], 0.0);
        assert_eq!(master_peak_dbfs(&state), MIN_GAIN_DB);
        assert_eq!(master_peak_label(&state), "Peak -60.0 dBFS");
        // Muted tracks never reach the master bus, however hot
        // their held meter is.
        let mut muted = audible_track(1.0, 0.0);
        muted.muted = true;
        let state = mixer_with_tracks(
            vec![muted, audible_track(0.1, 0.0)],
            0.0,
        );
        approx(master_peak_dbfs(&state), -20.0);
        assert_eq!(master_peak_label(&state), "Peak -20.0 dBFS");
        // All muted: silence again.
        let mut muted = audible_track(1.0, 0.0);
        muted.muted = true;
        let state = mixer_with_tracks(vec![muted], 0.0);
        assert_eq!(master_peak_dbfs(&state), SILENCE_DB);
        assert_eq!(master_peak_label(&state), "Peak -inf dBFS");
        // Solo: only the soloed track is audible; a hotter
        // solo-suppressed track does not count.
        let mut soloed = audible_track(0.1, 0.0);
        soloed.soloed = true;
        let state = mixer_with_tracks(
            vec![soloed, audible_track(1.0, 0.0)],
            0.0,
        );
        approx(master_peak_dbfs(&state), -20.0);
        assert_eq!(master_peak_label(&state), "Peak -20.0 dBFS");
    }

    #[test]
    fn master_peak_label_sanitizes_dirty_inputs() {
        // Dirty held meters sanitize via `meter_db`: NaN / -inf /
        // negative read the -60 floor, +inf clamps to full scale.
        for silent in [f32::NAN, f32::NEG_INFINITY, -0.5] {
            let state = mixer_with_tracks(vec![audible_track(silent, 0.0)], 0.0);
            assert_eq!(master_peak_dbfs(&state), MIN_GAIN_DB, "meter {silent}");
            assert_eq!(
                master_peak_label(&state),
                "Peak -60.0 dBFS",
                "meter {silent}"
            );
        }
        let state = mixer_with_tracks(vec![audible_track(f32::INFINITY, 0.0)], 0.0);
        assert_eq!(master_peak_dbfs(&state), 0.0);
        assert_eq!(master_peak_label(&state), "Peak 0.0 dBFS");
        // Dirty track fader: NaN -> unity (0 dB), out-of-range
        // saturates via `clamp_gain_db` (999 -> +12: -6.0206 + 12).
        let state = mixer_with_tracks(vec![audible_track(1.0, f32::NAN)], 0.0);
        assert_eq!(master_peak_label(&state), "Peak 0.0 dBFS");
        let state = mixer_with_tracks(vec![audible_track(0.5, 999.0)], 0.0);
        approx(master_peak_dbfs(&state), 5.979_4);
        assert_eq!(master_peak_label(&state), "Peak 6.0 dBFS");
        // Dirty master gain: NaN / +inf -> unity, out-of-range
        // saturates, and -0.0 never renders as "-0.0".
        for (master, expected) in [
            (f32::NAN, "Peak 0.0 dBFS"),
            (f32::INFINITY, "Peak 0.0 dBFS"),
            (999.0, "Peak 12.0 dBFS"),
            (-999.0, "Peak -60.0 dBFS"),
            (-0.0, "Peak 0.0 dBFS"),
        ] {
            let state = mixer_with_tracks(vec![audible_track(1.0, 0.0)], master);
            assert_eq!(master_peak_label(&state), expected, "master {master}");
        }
        // Pure: neither accessor rewrites the stored state.
        let state = mixer_with_tracks(vec![audible_track(0.5, 999.0)], f32::NAN);
        let _ = master_peak_dbfs(&state);
        let _ = master_peak_label(&state);
        assert_eq!(state.tracks[0].meter_level, 0.5);
        assert_eq!(state.tracks[0].gain_db, 999.0);
        assert!(state.master_gain_db.is_nan());
    }

    // --- master meter override (T2849) -----------------------------------

    #[test]
    fn master_meter_override_wins_over_derived_and_ignores_master_gain() {
        // Derived would read full scale (audible 1.0 meter, unity
        // gains); the override is the master level itself.
        let mut state = mixer_with_tracks(vec![audible_track(1.0, 0.0)], 0.0);
        assert_eq!(master_peak_dbfs(&state), 0.0);
        state.set_master_meter_override(0.5);
        assert_eq!(state.master_meter_override, Some(0.5));
        approx(master_peak_dbfs(&state), -6.020_6);
        assert_eq!(master_peak_label(&state), "Peak -6.0 dBFS");
        // No further master gain on the override path (the tap is
        // already post-master-gain): any master gain — including a
        // dirty NaN — leaves the reading untouched. The derived
        // path would have moved it by the full gain.
        for master_gain_db in [MIN_GAIN_DB, MAX_GAIN_DB, f32::NAN] {
            state.master_gain_db = master_gain_db;
            approx(master_peak_dbfs(&state), -6.020_6);
            assert_eq!(
                master_peak_label(&state),
                "Peak -6.0 dBFS",
                "master gain {master_gain_db} must not be re-applied"
            );
        }
        // A quieter override still wins, over a hot derived peak.
        state.set_master_meter_override(0.25);
        approx(master_peak_dbfs(&state), -12.041_2);
        assert_eq!(master_peak_label(&state), "Peak -12.0 dBFS");
        // The override wins even with no tracks at all (derived
        // would read SILENCE_DB): a present tap reading is honoured
        // verbatim, and a silent tap reads the -60 dB floor — the
        // finite meter floor, not the derived `-inf` no-contributor
        // result.
        let mut empty = MixerState::default();
        empty.set_master_meter_override(1.0);
        assert_eq!(master_peak_dbfs(&empty), 0.0);
        assert_eq!(master_peak_label(&empty), "Peak 0.0 dBFS");
        empty.set_master_meter_override(0.0);
        assert_eq!(master_peak_dbfs(&empty), MIN_GAIN_DB);
        assert_eq!(master_peak_label(&empty), "Peak -60.0 dBFS");
        // Pure: the accessors do not rewrite a (dirty) stored override.
        let dirty = MixerState {
            master_meter_override: Some(2.0),
            ..Default::default()
        };
        assert_eq!(master_peak_dbfs(&dirty), 0.0);
        assert_eq!(dirty.master_meter_override, Some(2.0));
    }

    #[test]
    fn master_meter_override_clear_restores_derived() {
        let mut state = mixer_with_tracks(vec![audible_track(0.5, 0.0)], -3.0);
        approx(master_peak_dbfs(&state), -9.020_6);
        state.set_master_meter_override(1.0);
        assert_eq!(master_peak_dbfs(&state), 0.0);
        state.clear_master_meter_override();
        assert_eq!(state.master_meter_override, None);
        approx(master_peak_dbfs(&state), -9.020_6);
        assert_eq!(master_peak_label(&state), "Peak -9.0 dBFS");
        // Clearing again is a no-op: the derived peak is unchanged.
        state.clear_master_meter_override();
        assert_eq!(state.master_meter_override, None);
        approx(master_peak_dbfs(&state), -9.020_6);
    }

    #[test]
    fn master_meter_override_setter_and_sanitize_table() {
        // (input, stored): interior values pass through, out-of-range
        // saturates into 0..=1, NaN -> silence, +inf -> full scale.
        let cases: &[(f32, f32)] = &[
            (0.0, 0.0),
            (0.25, 0.25),
            (1.0, 1.0),
            (-0.5, 0.0),
            (2.5, 1.0),
            (f32::NAN, 0.0),
            (f32::INFINITY, 1.0),
            (f32::NEG_INFINITY, 0.0),
        ];
        for &(input, expected) in cases {
            let mut state = MixerState::default();
            state.set_master_meter_override(input);
            assert_eq!(
                state.master_meter_override,
                Some(expected),
                "setter sanitizes {input}"
            );
            // A dirty directly-written Some(..) sanitizes the same
            // way in place via `sanitize`.
            let mut dirty = MixerState {
                master_meter_override: Some(input),
                ..Default::default()
            };
            dirty.sanitize();
            assert_eq!(
                dirty.master_meter_override,
                Some(expected),
                "sanitize sanitizes {input}"
            );
            // ...and reads the same on the fly, before any sanitize
            // (the `meter_db` formula; 0.0 reads exactly the floor).
            let raw = MixerState {
                master_meter_override: Some(input),
                ..Default::default()
            };
            let expected_dbfs = if expected == 0.0 {
                MIN_GAIN_DB
            } else if expected == 1.0 {
                0.0
            } else {
                20.0 * expected.log10()
            };
            approx(master_peak_dbfs(&raw), expected_dbfs);
        }
        // `-0.0` normalizes to positive `0.0` (never a signed zero).
        let mut state = MixerState::default();
        state.set_master_meter_override(-0.0);
        assert_eq!(
            state.master_meter_override.map(f32::to_bits),
            Some(0.0f32.to_bits())
        );
        // `sanitize` preserves `None` (it never invents an override);
        // `reset` (via Default) restores `None`.
        let mut state = MixerState::default();
        state.sanitize();
        assert_eq!(state.master_meter_override, None);
        state.set_master_meter_override(0.5);
        state.reset();
        assert_eq!(state.master_meter_override, None);
        assert_eq!(state, MixerState::default());
    }

    #[test]
    fn master_meter_override_none_keeps_derived_goldens() {
        // Every constructor starts with no override...
        assert_eq!(MixerState::default().master_meter_override, None);
        assert_eq!(MixerState::new(Vec::new()).master_meter_override, None);
        assert_eq!(
            mixer_state_from_tracks(&[]).master_meter_override,
            None
        );
        // ...so the derived goldens are exactly as before (these
        // mirror `master_peak_dbfs_is_loudest_audible_post_fader_peak`
        // and `master_peak_dbfs_silence_and_no_audible_tracks`).
        let state = MixerState::default();
        assert_eq!(state.master_meter_override, None);
        assert_eq!(master_peak_dbfs(&state), SILENCE_DB);
        assert_eq!(master_peak_label(&state), "Peak -inf dBFS");

        let state = mixer_with_tracks(vec![audible_track(0.0, 0.0)], 0.0);
        assert_eq!(state.master_meter_override, None);
        assert_eq!(master_peak_dbfs(&state), MIN_GAIN_DB);
        assert_eq!(master_peak_label(&state), "Peak -60.0 dBFS");

        let state = mixer_with_tracks(vec![audible_track(1.0, 0.0)], 0.0);
        assert_eq!(master_peak_dbfs(&state), 0.0);
        assert_eq!(master_peak_label(&state), "Peak 0.0 dBFS");

        let state = mixer_with_tracks(vec![audible_track(0.5, 0.0)], 0.0);
        approx(master_peak_dbfs(&state), -6.020_6);
        assert_eq!(master_peak_label(&state), "Peak -6.0 dBFS");

        let state = mixer_with_tracks(
            vec![audible_track(0.1, 0.0), audible_track(0.5, 0.0)],
            -3.0,
        );
        approx(master_peak_dbfs(&state), -9.020_6);
        assert_eq!(master_peak_label(&state), "Peak -9.0 dBFS");

        let state = mixer_with_tracks(vec![audible_track(1.0, 12.0)], 12.0);
        assert_eq!(master_peak_dbfs(&state), MAX_GAIN_DB);
        assert_eq!(master_peak_label(&state), "Peak 12.0 dBFS");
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
    fn soloed_and_muted_track_indices_scan_state() {
        // Empty state: no indices, no solo.
        let empty = MixerState::default();
        assert_eq!(soloed_track_indices(&empty), Vec::<usize>::new());
        assert_eq!(muted_track_indices(&empty), Vec::<usize>::new());
        assert!(!any_track_soloed(&empty));

        // Neither flag anywhere.
        let plain = MixerState::new(vec![track(0.0, false, false), track(-3.0, false, false)]);
        assert_eq!(soloed_track_indices(&plain), Vec::<usize>::new());
        assert_eq!(muted_track_indices(&plain), Vec::<usize>::new());
        assert!(!any_track_soloed(&plain));

        // Mixed (gain, muted, soloed) per row: a track that is both
        // muted and soloed (row 3) appears in both lists and still
        // counts as the solo.
        let mixed = MixerState::new(vec![
            track(0.0, false, false),
            track(-6.0, true, false),
            track(3.0, false, true),
            track(1.5, true, true),
        ]);
        assert_eq!(soloed_track_indices(&mixed), vec![2, 3]);
        assert_eq!(muted_track_indices(&mixed), vec![1, 3]);
        assert!(any_track_soloed(&mixed));
        // Delegation: agrees with the method and slice forms.
        assert_eq!(any_track_soloed(&mixed), mixed.any_soloed());
        assert_eq!(any_track_soloed(&mixed), any_soloed(&mixed.tracks));
        assert_eq!(
            any_track_soloed(&mixed),
            !soloed_track_indices(&mixed).is_empty()
        );

        // Muted-only state: muted indices listed, solo still absent.
        let muted_only = MixerState::new(vec![track(0.0, true, false), track(0.0, true, false)]);
        assert_eq!(muted_track_indices(&muted_only), vec![0, 1]);
        assert_eq!(soloed_track_indices(&muted_only), Vec::<usize>::new());
        assert!(!any_track_soloed(&muted_only));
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
    fn sync_track_names_resizes_to_tracks_and_keeps_raw_entries() {
        let mut mixer = MixerState::new(vec![
            track(0.0, false, false),
            track(-3.0, true, false),
        ]);
        // `new` starts with blank placeholders parallel to `tracks`.
        assert_eq!(
            mixer.track_names,
            vec![String::new(), String::new()],
            "blank placeholders, one per track"
        );

        // Equal length: entries stored verbatim (no trimming here).
        mixer.sync_track_names(&["  Vox  ".to_string(), "Bass".to_string()]);
        assert_eq!(
            mixer.track_names,
            vec!["  Vox  ".to_string(), "Bass".to_string()],
            "raw entries preserved; trimming is display-time only"
        );

        // Shorter input: padded with "" blanks up to tracks.len().
        mixer.sync_track_names(&["Only".to_string()]);
        assert_eq!(mixer.track_names, vec!["Only".to_string(), String::new()]);

        // Longer input: extras beyond tracks.len() truncated away.
        mixer.sync_track_names(&[
            "A".to_string(),
            "B".to_string(),
            "C".to_string(),
        ]);
        assert_eq!(mixer.track_names, vec!["A".to_string(), "B".to_string()]);

        // Empty input: every row padded blank (still parallel).
        mixer.sync_track_names(&[]);
        assert_eq!(
            mixer.track_names,
            vec![String::new(), String::new()],
            "resized to tracks.len(), not to names.len()"
        );

        // Name sync leaves the faders alone.
        assert_eq!(
            mixer.tracks,
            vec![track(0.0, false, false), track(-3.0, true, false)]
        );

        // No tracks: any supplied names truncate away entirely.
        let mut empty = MixerState::default();
        empty.sync_track_names(&["X".to_string()]);
        assert!(empty.track_names.is_empty());
    }

    #[test]
    fn track_display_name_trims_and_falls_back_to_track_n() {
        let names = vec![
            "  Lead  Vox  ".to_string(),
            String::new(),
            "   ".to_string(),
            "Bass".to_string(),
        ];
        // Ends trimmed, inner spacing kept.
        assert_eq!(display_name_for_track(&names, 0), "Lead  Vox");
        // Empty and whitespace-only stored names fall back.
        assert_eq!(display_name_for_track(&names, 1), "Track 2");
        assert_eq!(display_name_for_track(&names, 2), "Track 3");
        assert_eq!(display_name_for_track(&names, 3), "Bass");
        // Missing entries (index beyond the vec) fall back too.
        assert_eq!(display_name_for_track(&names, 4), "Track 5");
        assert_eq!(display_name_for_track(&names, 99), "Track 100");
        assert_eq!(display_name_for_track(&[], 0), "Track 1");

        // The method agrees with the free helper, including when
        // `track_names` is shorter than `tracks` (allowed mismatch).
        let mut mixer = MixerState::new(vec![TrackMixerState::default(); 5]);
        mixer.track_names = names;
        for index in 0..5 {
            assert_eq!(
                mixer.track_display_name(index),
                display_name_for_track(&mixer.track_names, index),
                "row {index}"
            );
        }
        assert_eq!(mixer.track_display_name(4), "Track 5");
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

    // --- effective_audible (slice-derived solo) --------------------------

    #[test]
    fn effective_audible_truth_table() {
        // No solo anywhere: unmuted plays, muted does not.
        let states = [track(0.0, false, false), track(0.0, true, false)];
        assert!(effective_audible(&states, &states[0]), "solo-none, unmuted");
        assert!(!effective_audible(&states, &states[1]), "solo-none, muted");

        // Solo-self: the soloed (unmuted) track plays…
        let states = [track(0.0, false, true), track(0.0, false, false)];
        assert!(effective_audible(&states, &states[0]), "solo-self");
        // …and the other track is solo-suppressed.
        assert!(!effective_audible(&states, &states[1]), "solo-other");

        // Mute wins over solo-self.
        let states = [track(0.0, true, true), track(0.0, false, false)];
        assert!(!effective_audible(&states, &states[0]), "muted solo-self");
        assert!(!effective_audible(&states, &states[1]), "suppressed by muted solo");

        // Two solos: both unmuted solos play, a muted third does not.
        let states = [
            track(0.0, false, true),
            track(0.0, false, true),
            track(0.0, true, false),
        ];
        assert!(effective_audible(&states, &states[0]));
        assert!(effective_audible(&states, &states[1]));
        assert!(!effective_audible(&states, &states[2]));

        // Empty slice has no solo; an unmuted unsoloed track plays.
        let lone = track(0.0, false, false);
        assert!(effective_audible(&[], &lone));

        // Agrees with is_audible + any_soloed scan, exhaustively.
        for muted in [false, true] {
            for soloed in [false, true] {
                for other_solo in [false, true] {
                    let states = [
                        track_with_pan(-9.0, muted, soloed, 0.25),
                        track(0.0, false, other_solo),
                    ];
                    assert_eq!(
                        effective_audible(&states, &states[0]),
                        states[0].is_audible(any_soloed(&states)),
                        "muted={muted} soloed={soloed} other_solo={other_solo}"
                    );
                }
            }
        }
    }

    // --- project-model bridge -------------------------------------------
    //
    // Minimal model tracks mirroring `project_io::empty_track` (the
    // crate's existing constructor helper), plus a rack builder in
    // the style of `audio_rack`'s test fixtures.

    fn model_track(
        id: &str,
        track_type: model::TrackType,
        muted: bool,
        solo: bool,
        audio_rack: Option<model::AudioRack>,
    ) -> model::Track {
        model::Track {
            id: id.to_string(),
            track_type,
            mode: Some("standard".to_string()),
            role: None,
            name: id.to_string(),
            clips: Vec::new(),
            transitions: Vec::new(),
            locked: false,
            hidden: false,
            muted,
            solo,
            sync_lock: None,
            solo_safe: None,
            group_id: None,
            audio_rack,
            plugin_rack: None,
            output: None,
            automation: None,
            automation_mode: None,
            sends: None,
            surround_pan: None,
            extra: BTreeMap::new(),
        }
    }

    fn model_rack(volume: Option<f64>, pan: Option<f64>) -> model::AudioRack {
        model::AudioRack {
            effects: Vec::new(),
            volume,
            pan,
            extra: BTreeMap::new(),
        }
    }

    fn rack_volume(track: &model::Track) -> Option<f64> {
        track.audio_rack.as_ref().and_then(|rack| rack.volume)
    }

    fn rack_pan(track: &model::Track) -> Option<f64> {
        track.audio_rack.as_ref().and_then(|rack| rack.pan)
    }

    fn model_timeline(master_audio_rack: Option<model::AudioRack>) -> model::Timeline {
        model::Timeline {
            tracks: Vec::new(),
            subtitles: Vec::new(),
            duration: 0.0,
            markers: Vec::new(),
            beat_markers: None,
            beat_analysis: None,
            background_fill_mode: None,
            layout_background_color: None,
            master_audio_rack,
            master_plugin_rack: None,
            audio_buses: None,
            mixer_snapshots: None,
            extra: BTreeMap::new(),
        }
    }

    fn master_volume(timeline: &model::Timeline) -> Option<f64> {
        timeline
            .master_audio_rack
            .as_ref()
            .and_then(|rack| rack.volume)
    }

    fn master_pan(timeline: &model::Timeline) -> Option<f64> {
        timeline.master_audio_rack.as_ref().and_then(|rack| rack.pan)
    }

    #[test]
    fn track_audible_metadata_rule_table() {
        // Local builder over `model_track` (hidden=false,
        // solo_safe=None defaults), overriding the fields under
        // test. Clips stay empty on purpose: the metadata rule does
        // not consult clip capability (that is the documented
        // divergence from the audio_mixdown extractor).
        fn mt(muted: bool, solo: bool, solo_safe: Option<bool>, hidden: bool) -> model::Track {
            let mut t = model_track("t", model::TrackType::Audio, muted, solo, None);
            t.solo_safe = solo_safe;
            t.hidden = hidden;
            t
        }

        // No solo anywhere: plain unmuted/visible plays; muted or
        // hidden never does, solo_safe notwithstanding.
        assert!(track_audible_metadata(&[mt(false, false, None, false)], 0));
        assert!(track_audible(&[mt(false, false, None, false)], 0), "alias");
        assert!(!track_audible_metadata(&[mt(true, false, None, false)], 0), "muted");
        assert!(!track_audible_metadata(&[mt(false, false, None, true)], 0), "hidden");
        assert!(
            !track_audible_metadata(&[mt(false, false, Some(true), true)], 0),
            "hidden solo-safe"
        );

        // solo_safe alone does not create a solo.
        let safe_only = vec![
            mt(false, false, Some(true), false),
            mt(false, false, None, false),
        ];
        assert!(!any_solo_active(&safe_only));
        assert!(track_audible_metadata(&safe_only, 0));
        assert!(track_audible_metadata(&safe_only, 1));

        // Another track's solo suppresses plain and Some(false)
        // tracks, spares the solo track and Some(true) solo-safe
        // tracks; mute and hidden always win.
        let tracks = vec![
            mt(false, true, None, false),        // 0 solo -> audible
            mt(false, false, None, false),       // 1 suppressed
            mt(false, false, Some(true), false), // 2 solo-safe -> audible
            mt(false, false, Some(false), false), // 3 suppressed
            mt(true, false, Some(true), false),  // 4 muted solo-safe -> silent
            mt(true, true, None, false),         // 5 muted solo -> silent
            mt(false, false, Some(true), true),  // 6 hidden solo-safe -> silent
        ];
        assert!(any_solo_active(&tracks));
        let expected = [true, false, true, false, false, false, false];
        for (index, want) in expected.iter().enumerate() {
            assert_eq!(track_audible_metadata(&tracks, index), *want, "index {index}");
            assert_eq!(track_audible(&tracks, index), *want, "index {index} (alias)");
        }

        // A muted solo still counts toward any_solo.
        let muted_solo = vec![
            mt(true, true, None, false),
            mt(false, false, None, false),
        ];
        assert!(any_solo_active(&muted_solo));
        assert!(!track_audible_metadata(&muted_solo, 0), "muted solo");
        assert!(
            !track_audible_metadata(&muted_solo, 1),
            "suppressed by muted solo"
        );

        // A hidden solo neither plays nor suppresses others.
        let hidden_solo = vec![
            mt(false, true, None, true),
            mt(false, false, None, false),
        ];
        assert!(!any_solo_active(&hidden_solo));
        assert!(!track_audible_metadata(&hidden_solo, 0), "hidden solo");
        assert!(track_audible_metadata(&hidden_solo, 1), "not suppressed");

        // Self-solo in a lone track is audible when unmuted/visible.
        assert!(track_audible_metadata(&[mt(false, true, None, false)], 0));
        assert!(!track_audible_metadata(&[mt(true, true, None, false)], 0));

        // Out-of-bounds indexes are inaudible, never a panic.
        assert!(!track_audible_metadata(&tracks, tracks.len()));
        assert!(!track_audible_metadata(&tracks, 999));
        assert!(!track_audible(&tracks, 999));
        assert!(!track_audible_metadata(&[], 0));
        assert!(!any_solo_active(&[]));
    }

    #[test]
    fn mixer_from_tracks_audio_only_sanitized_with_original_indices() {
        let tracks = vec![
            // 0: video — skipped even though the model has muted/solo.
            model_track(
                "v0",
                model::TrackType::Video,
                true,
                true,
                Some(model_rack(Some(0.25), Some(0.75))),
            ),
            // 1: audio, half gain, left-ish pan, soloed.
            model_track(
                "a1",
                model::TrackType::Audio,
                false,
                true,
                Some(model_rack(Some(0.5), Some(-0.25))),
            ),
            // 2: text — skipped.
            model_track("t2", model::TrackType::Text, false, false, None),
            // 3: audio, no rack at all -> unity / centre, muted.
            model_track("a3", model::TrackType::Audio, true, false, None),
            // 4: audio, silent volume + out-of-range pan -> floor / clamp.
            model_track(
                "a4",
                model::TrackType::Audio,
                false,
                false,
                Some(model_rack(Some(0.0), Some(2.0))),
            ),
            // 5: audio, hot volume + NaN pan -> gain clamp / centre.
            model_track(
                "a5",
                model::TrackType::Audio,
                false,
                false,
                Some(model_rack(Some(999.0), Some(f64::NAN))),
            ),
        ];

        let bindings = mixer_bindings_from_tracks(&tracks);
        let indices: Vec<usize> = bindings.iter().map(|b| b.track_index).collect();
        assert_eq!(indices, vec![1, 3, 4, 5]);

        let first = bindings[0].state;
        approx(first.gain_db, -6.020_6);
        assert!(!first.muted);
        assert!(first.soloed, "model `solo` maps to mixer `soloed`");
        assert_eq!(first.pan, -0.25);

        assert_eq!(bindings[1].state, track_with_pan(0.0, true, false, 0.0));

        let silent = bindings[2].state;
        assert_eq!(silent.gain_db, MIN_GAIN_DB, "volume 0.0 is the finite floor");
        assert_eq!(silent.pan, MAX_PAN);
        assert!(!silent.muted && !silent.soloed);

        let hot = bindings[3].state;
        assert_eq!(hot.gain_db, MAX_GAIN_DB, "volume 999 saturates the fader");
        assert_eq!(hot.pan, 0.0, "NaN pan falls back to centre");

        // The MixerState view carries the same states, in the same
        // (audio-only) order, with unity master.
        let (mixer, via_pair) = mixer_state_and_bindings_from_tracks(&tracks);
        assert_eq!(via_pair, bindings);
        assert_eq!(mixer.tracks.len(), bindings.len());
        for (row, binding) in mixer.tracks.iter().zip(bindings.iter()) {
            assert_eq!(*row, binding.state);
        }
        assert_eq!(mixer.master_gain_db, 0.0);
        assert_eq!(mixer_state_from_tracks(&tracks), mixer);
    }

    #[test]
    fn mixer_from_tracks_volume_and_pan_edges() {
        let cases: [(Option<f64>, f32); 5] = [
            (Some(-1.0), MIN_GAIN_DB),
            (Some(f64::NAN), 0.0),
            (Some(f64::INFINITY), 0.0),
            (Some(1.0), 0.0),
            (Some(2.0), 6.020_6),
        ];
        let tracks: Vec<model::Track> = cases
            .iter()
            .enumerate()
            .map(|(i, (volume, _))| {
                model_track(
                    &format!("a{i}"),
                    model::TrackType::Audio,
                    false,
                    false,
                    Some(model_rack(*volume, None)),
                )
            })
            .collect();
        // A rack with volume present but pan absent reads centre pan.
        let bindings = mixer_bindings_from_tracks(&tracks);
        for (binding, (_, expected_db)) in bindings.iter().zip(cases.iter()) {
            approx(binding.state.gain_db, *expected_db);
            assert_eq!(binding.state.pan, 0.0);
        }
        // Rack present, volume absent -> unity (same as no rack).
        let tracks = [model_track(
            "a",
            model::TrackType::Audio,
            false,
            false,
            Some(model_rack(None, Some(0.5))),
        )];
        let bindings = mixer_bindings_from_tracks(&tracks);
        assert_eq!(bindings[0].state, track_with_pan(0.0, false, false, 0.5));
    }

    #[test]
    fn mixer_from_tracks_empty_and_no_audio() {
        assert!(mixer_bindings_from_tracks(&[]).is_empty());
        assert_eq!(mixer_state_from_tracks(&[]), MixerState::default());
        let tracks = [
            model_track("v", model::TrackType::Video, true, true, None),
            model_track("i", model::TrackType::Image, false, false, None),
        ];
        assert!(mixer_bindings_from_tracks(&tracks).is_empty());
        assert!(mixer_state_from_tracks(&tracks).tracks.is_empty());
        let (_, bindings) = mixer_state_and_bindings_from_tracks(&tracks);
        assert!(bindings.is_empty());
    }

    #[test]
    fn track_names_from_tracks_audio_only_aligns_with_bindings() {
        // `model_track` copies its id into `name`; override `name`
        // on the audio rows to prove the source field and that
        // stored names stay raw (spaced / whitespace-only alike).
        let mut spaced = model_track("a1", model::TrackType::Audio, false, false, None);
        spaced.name = "  Drums  ".to_string();
        let mut blank_named =
            model_track("a3", model::TrackType::Audio, false, false, None);
        blank_named.name = "   ".to_string();
        let tracks = vec![
            model_track("v0", model::TrackType::Video, false, false, None), // 0 skipped
            spaced,                                                        // 1 audio
            model_track("t2", model::TrackType::Text, false, false, None), // 2 skipped
            blank_named,                                                   // 3 audio
            model_track("i4", model::TrackType::Image, false, false, None), // 4 skipped
            model_track("a5", model::TrackType::Audio, false, false, None), // 5 audio
        ];

        let bindings = mixer_bindings_from_tracks(&tracks);
        let names = track_names_from_tracks(&tracks);

        // Audio-only, original order, raw `Track.name` clones.
        assert_eq!(
            names,
            vec![
                "  Drums  ".to_string(),
                "   ".to_string(),
                "a5".to_string()
            ],
            "non-audio names (v0/t2/i4) absent, audio names verbatim"
        );
        assert_eq!(names.len(), bindings.len());

        // Elementwise alignment: row i names bindings[i]'s track.
        for (row, (name, binding)) in names.iter().zip(bindings.iter()).enumerate() {
            assert_eq!(binding.track_index, [1usize, 3, 5][row], "row {row}");
            assert_eq!(
                *name, tracks[binding.track_index].name,
                "row {row} must name the bound project track"
            );
        }

        // A state built from the same slice carries the same
        // alignment across names / tracks / bindings.
        let (mixer, pair_bindings) = mixer_state_and_bindings_from_tracks(&tracks);
        assert_eq!(pair_bindings, bindings);
        assert_eq!(mixer.track_names, names);
        assert_eq!(mixer.track_names.len(), mixer.tracks.len());
        assert_eq!(mixer_state_from_tracks(&tracks).track_names, names);

        // Display sanitizing differs from raw storage.
        assert_eq!(mixer.track_display_name(0), "Drums");
        assert_eq!(
            mixer.track_display_name(1),
            "Track 2",
            "whitespace-only stored name falls back at display time"
        );

        // The from-tracks sync helper lands on the same names when
        // the rows were rebuilt at matching length.
        let mut rebuilt = MixerState::new(vec![TrackMixerState::default(); 3]);
        rebuilt.sync_track_names_from_tracks(&tracks);
        assert_eq!(rebuilt.track_names, names);

        // Empty / no-audio inputs yield no names.
        assert!(track_names_from_tracks(&[]).is_empty());
        let no_audio = [model_track(
            "v",
            model::TrackType::Video,
            false,
            false,
            None,
        )];
        assert!(track_names_from_tracks(&no_audio).is_empty());
    }

    #[test]
    fn apply_mixer_to_tracks_writes_only_bound_audio_tracks() {
        // Rack for the third track carries an effect + unknown extra
        // that write-back must preserve; solo_safe/locked likewise.
        let mut racked = model_track(
            "a2",
            model::TrackType::Audio,
            false,
            false,
            Some(model::AudioRack {
                effects: vec![model::AudioRackEffect {
                    id: "fx-eq".to_string(),
                    effect_type: "eq".to_string(),
                    params: BTreeMap::new(),
                    bypassed: false,
                    automation: None,
                    extra: BTreeMap::new(),
                }],
                volume: Some(0.9),
                pan: Some(0.1),
                extra: BTreeMap::from([("vendor".to_string(), serde_json::json!("keep"))]),
            }),
        );
        racked.solo_safe = Some(true);
        racked.locked = true;

        let mut tracks = vec![
            model_track(
                "v0",
                model::TrackType::Video,
                false,
                false,
                Some(model_rack(Some(0.9), Some(0.3))),
            ),
            model_track("a1", model::TrackType::Audio, false, false, None),
            racked,
            model_track("t3", model::TrackType::Text, true, false, None),
        ];
        let untouched_video = tracks[0].clone();
        let untouched_text = tracks[3].clone();

        let bindings = vec![
            // Binding at a video track: must be ignored entirely.
            TrackMixerBinding::new(0, track_with_pan(-6.0, true, true, -1.0)),
            TrackMixerBinding {
                track_index: 1,
                state: track_with_pan(-6.020_6, true, false, 0.5),
            },
            // Raw dirty state: write-back sanitizes a copy.
            TrackMixerBinding {
                track_index: 2,
                state: track_with_pan(999.0, false, true, 999.0),
            },
            // Out of bounds: skipped without panicking.
            TrackMixerBinding::new(99, TrackMixerState::default()),
        ];
        apply_mixer_to_tracks(&bindings, &mut tracks);

        assert_eq!(tracks[0], untouched_video, "video track untouched");
        assert_eq!(tracks[3], untouched_text, "text track untouched");

        let created = &tracks[1];
        assert!(created.muted && !created.solo);
        approx(rack_volume(created).expect("rack created") as f32, 0.5);
        assert_eq!(rack_pan(created), Some(0.5));
        assert!(
            created.audio_rack.as_ref().expect("rack").effects.is_empty(),
            "created rack has no effects"
        );

        let preserved = &tracks[2];
        assert!(!preserved.muted && preserved.solo);
        let rack = preserved.audio_rack.as_ref().expect("rack preserved");
        approx(rack.volume.expect("volume") as f32, 3.981_071_7);
        assert_eq!(rack.pan, Some(1.0), "dirty pan clamped on write-back");
        assert_eq!(rack.effects.len(), 1, "rack effects preserved");
        assert_eq!(rack.effects[0].effect_type, "eq");
        assert_eq!(
            rack.extra.get("vendor"),
            Some(&serde_json::json!("keep")),
            "rack extra preserved"
        );
        assert_eq!(preserved.solo_safe, Some(true), "solo_safe untouched");
        assert!(preserved.locked, "unrelated track fields untouched");
    }

    #[test]
    fn apply_mixer_state_to_tracks_uses_state_rows_and_binding_indices() {
        let mut tracks = vec![
            model_track(
                "a0",
                model::TrackType::Audio,
                false,
                false,
                Some(model_rack(Some(1.0), Some(-0.5))),
            ),
            model_track("v1", model::TrackType::Video, false, false, None),
            model_track("a2", model::TrackType::Audio, true, false, None),
        ];
        let (mut mixer, bindings) = mixer_state_and_bindings_from_tracks(&tracks);
        assert_eq!(bindings.len(), 2);
        // Edit only the MixerState (second audio row = project idx 2);
        // the bindings' own states stay stale on purpose.
        mixer.tracks[1] = track_with_pan(-12.041_2, false, true, -0.75);
        mixer.master_gain_db = 6.0; // must not leak into any track
        apply_mixer_state_to_tracks(&mixer, &bindings, &mut tracks);

        // Untouched audio row round-trips its values.
        assert!(!tracks[0].muted && !tracks[0].solo);
        assert_eq!(rack_volume(&tracks[0]), Some(1.0));
        assert_eq!(rack_pan(&tracks[0]), Some(-0.5));

        let edited = &tracks[2];
        assert!(!edited.muted && edited.solo);
        approx(rack_volume(edited).expect("volume") as f32, 0.25);
        assert_eq!(rack_pan(edited), Some(-0.75));

        // Zips to the shorter list: a truncated state writes only
        // the rows present.
        let mut tracks = vec![
            model_track("a0", model::TrackType::Audio, false, false, None),
            model_track("a1", model::TrackType::Audio, false, false, None),
        ];
        let (mut mixer, bindings) = mixer_state_and_bindings_from_tracks(&tracks);
        mixer.tracks.truncate(1);
        mixer.tracks[0].muted = true;
        apply_mixer_state_to_tracks(&mixer, &bindings, &mut tracks);
        assert!(tracks[0].muted);
        assert!(!tracks[1].muted, "no state row -> no write");
    }

    #[test]
    fn mixer_bridge_round_trips_audio_tracks() {
        let tracks = vec![
            model_track("v0", model::TrackType::Video, false, false, None),
            model_track(
                "a1",
                model::TrackType::Audio,
                true,
                true,
                Some(model_rack(Some(0.25), Some(-0.75))),
            ),
            model_track(
                "a2",
                model::TrackType::Audio,
                false,
                false,
                Some(model_rack(Some(0.0), Some(0.0))),
            ),
        ];
        let mut round_tripped = tracks.clone();
        let first = mixer_bindings_from_tracks(&tracks);
        apply_mixer_to_tracks(&first, &mut round_tripped);
        let second = mixer_bindings_from_tracks(&round_tripped);

        assert_eq!(second.len(), first.len());
        for (before, after) in first.iter().zip(second.iter()) {
            assert_eq!(before.track_index, after.track_index);
            approx(after.state.gain_db, before.state.gain_db);
            assert_eq!(after.state.muted, before.state.muted);
            assert_eq!(after.state.soloed, before.state.soloed);
            assert_eq!(after.state.pan, before.state.pan);
        }
        // The silent track stays at the finite floor, not unity.
        assert_eq!(second[1].state.gain_db, MIN_GAIN_DB);
        assert_eq!(rack_volume(&round_tripped[2]), Some(0.0));
        // Non-audio track is byte-for-byte the same model value.
        assert_eq!(round_tripped[0], tracks[0]);
    }

    #[test]
    fn sync_track_rack_levels_to_mixer_copies_volume_and_pan_table() {
        // (rack, expected gain_db, expected pan): every row starts
        // from the same stale fader/pan, so absent-rack rows prove
        // the reseed overwrites (to unity/centre) rather than
        // leaving the stale row in place.
        let cases: Vec<(Option<model::AudioRack>, f32, f32)> = vec![
            (Some(model_rack(Some(0.5), Some(-0.5))), -6.020_6, -0.5),
            (None, 0.0, 0.0),
            (Some(model_rack(None, None)), 0.0, 0.0),
            (Some(model_rack(Some(0.0), Some(2.0))), MIN_GAIN_DB, MAX_PAN),
            (Some(model_rack(Some(f64::NAN), Some(f64::NAN))), 0.0, 0.0),
            (Some(model_rack(Some(4.0), Some(-2.0))), MAX_GAIN_DB, MIN_PAN),
        ];
        let tracks: Vec<model::Track> = cases
            .iter()
            .enumerate()
            .map(|(i, (rack, _, _))| {
                model_track(
                    &format!("a{i}"),
                    model::TrackType::Audio,
                    false,
                    false,
                    rack.clone(),
                )
            })
            .collect();
        let stale = track_with_pan(-12.0, false, false, 0.75);
        let mut state = MixerState::new(vec![stale; cases.len()]);
        let mut bindings: Vec<TrackMixerBinding> = (0..cases.len())
            .map(|i| TrackMixerBinding::new(i, stale))
            .collect();

        sync_track_rack_levels_to_mixer(&mut state, &mut bindings, &tracks);

        for (row, ((_, expected_db, expected_pan), binding)) in
            cases.iter().zip(bindings.iter()).enumerate()
        {
            approx(binding.state.gain_db, *expected_db);
            assert_eq!(binding.state.pan, *expected_pan, "binding row {row}");
            // Both mirrors agree: painted row and binding state.
            approx(state.tracks[row].gain_db, *expected_db);
            assert_eq!(state.tracks[row].pan, *expected_pan, "state row {row}");
        }
    }

    #[test]
    fn sync_track_rack_levels_to_mixer_preserves_row_and_model_state() {
        // Bound audio track (project idx 1) whose rack — written by
        // an external surface, e.g. the inspector — now reads
        // volume 0.25 / pan -0.75. Its effects (one enabled, one
        // bypassed) and rack extra must survive untouched, as must
        // the row's mute/solo/meter and all master state. The
        // video-bound and out-of-bounds rows must not move at all.
        let mut racked = model_track(
            "a1",
            model::TrackType::Audio,
            false,
            false,
            Some(model::AudioRack {
                effects: vec![
                    model::AudioRackEffect {
                        id: "fx-eq".to_string(),
                        effect_type: "eq".to_string(),
                        params: BTreeMap::new(),
                        bypassed: false,
                        automation: None,
                        extra: BTreeMap::new(),
                    },
                    model::AudioRackEffect {
                        id: "fx-gain".to_string(),
                        effect_type: "gain".to_string(),
                        params: BTreeMap::from([(
                            "gain".to_string(),
                            serde_json::json!(2.0),
                        )]),
                        bypassed: true,
                        automation: None,
                        extra: BTreeMap::new(),
                    },
                ],
                volume: Some(0.25),
                pan: Some(-0.75),
                extra: BTreeMap::from([("vendor".to_string(), serde_json::json!("keep"))]),
            }),
        );
        racked.muted = false;
        let tracks = vec![
            model_track(
                "v0",
                model::TrackType::Video,
                false,
                false,
                Some(model_rack(Some(0.25), Some(0.5))),
            ),
            racked,
        ];
        let tracks_before = tracks.clone();

        let mut stale = track_with_pan(-3.0, true, true, 0.25);
        stale.meter_level = 0.7;
        let mut state = MixerState::new(vec![stale, stale, stale]);
        state.master_gain_db = -4.5;
        state.master_limiter_enabled = false;
        let mut bindings = vec![
            TrackMixerBinding::new(0, stale),
            TrackMixerBinding::new(1, stale),
            TrackMixerBinding::new(999, stale),
        ];

        sync_track_rack_levels_to_mixer(&mut state, &mut bindings, &tracks);

        // Audio-bound row: levels copied to both mirrors...
        approx(state.tracks[1].gain_db, -12.041_2);
        assert_eq!(state.tracks[1].pan, -0.75);
        approx(bindings[1].state.gain_db, -12.041_2);
        assert_eq!(bindings[1].state.pan, -0.75);
        // ...but mute/solo/meter are NOT overwritten from the model
        // (the model track is unmuted/unsoloed; the row stays so).
        assert!(state.tracks[1].muted && state.tracks[1].soloed);
        assert_eq!(state.tracks[1].meter_level, 0.7);
        assert!(bindings[1].state.muted && bindings[1].state.soloed);
        // Non-audio-bound and out-of-bounds rows are untouched.
        assert_eq!(state.tracks[0], stale);
        assert_eq!(bindings[0].state, stale);
        assert_eq!(state.tracks[2], stale);
        assert_eq!(bindings[2].state, stale);
        // Master state is out of scope (no master binding exists;
        // its reseed is `sync_master_from_timeline`).
        assert_eq!(state.master_gain_db, -4.5);
        assert!(!state.master_limiter_enabled);
        // The model slice is read-only: effects (incl. bypassed),
        // rack extra, and levels are byte-for-byte preserved.
        assert_eq!(tracks, tracks_before);

        // Length mismatch: a short state still syncs the binding
        // rows past its end (and never panics).
        let mut short_state = MixerState::new(vec![stale]);
        let mut bindings = vec![
            TrackMixerBinding::new(1, stale),
            TrackMixerBinding::new(1, stale),
        ];
        sync_track_rack_levels_to_mixer(&mut short_state, &mut bindings, &tracks);
        approx(short_state.tracks[0].gain_db, -12.041_2);
        approx(bindings[0].state.gain_db, -12.041_2);
        approx(bindings[1].state.gain_db, -12.041_2);
        assert_eq!(bindings[1].state.pan, -0.75);

        // Empty inputs are a no-op.
        let mut empty_state = MixerState::default();
        let mut empty_bindings: Vec<TrackMixerBinding> = Vec::new();
        sync_track_rack_levels_to_mixer(&mut empty_state, &mut empty_bindings, &tracks);
        sync_track_rack_levels_to_mixer(&mut empty_state, &mut empty_bindings, &[]);
        assert_eq!(empty_state, MixerState::default());
    }

    // --- master (timeline-level) bridge --------------------------------

    #[test]
    fn master_from_timeline_absent_and_non_finite_read_unity() {
        // No rack at all -> unity.
        assert_eq!(master_gain_db_from_timeline(&model_timeline(None)), 0.0);
        // Rack present, volume absent -> unity (pan is irrelevant).
        let tl = model_timeline(Some(model_rack(None, Some(0.5))));
        assert_eq!(master_gain_db_from_timeline(&tl), 0.0);
        // Unity volume -> 0 dB.
        let tl = model_timeline(Some(model_rack(Some(1.0), None)));
        approx(master_gain_db_from_timeline(&tl), 0.0);
        // Non-finite stored volumes fall back to unity, mirroring
        // `clamp_gain_db` / the per-track conversion.
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let tl = model_timeline(Some(model_rack(Some(bad), None)));
            assert_eq!(master_gain_db_from_timeline(&tl), 0.0, "volume {bad}");
        }
        // Finite non-positive volume is the finite floor, as for tracks.
        for silent in [0.0, -1.0] {
            let tl = model_timeline(Some(model_rack(Some(silent), None)));
            assert_eq!(
                master_gain_db_from_timeline(&tl),
                MIN_GAIN_DB,
                "volume {silent}"
            );
        }
        // Hot volume saturates at the fader maximum.
        let tl = model_timeline(Some(model_rack(Some(999.0), None)));
        assert_eq!(master_gain_db_from_timeline(&tl), MAX_GAIN_DB);
    }

    #[test]
    fn master_round_trip_gain_linear_db_and_floor_exact_zero() {
        for db in [-59.0, -30.0, -6.020_6, -0.5, 0.0, 3.0, 12.0] {
            let mut tl = model_timeline(None);
            apply_master_gain_db(&mut tl, db);
            approx(
                master_volume(&tl).expect("rack created") as f32,
                gain_db_to_linear(db),
            );
            approx(master_gain_db_from_timeline(&tl), db);
        }
        // -60 dB floor: linear is exactly 0.0 (per T727), and reading
        // that silence back yields the finite floor exactly.
        let mut tl = model_timeline(None);
        apply_master_gain_db(&mut tl, MIN_GAIN_DB);
        assert_eq!(master_volume(&tl), Some(0.0), "floor writes exact 0.0");
        assert_eq!(master_gain_db_from_timeline(&tl), MIN_GAIN_DB);
    }

    #[test]
    fn apply_master_creates_rack_and_preserves_effects_extra_and_pan() {
        // Absent rack: created with empty effects/extra, pan stays
        // absent (untouched, not invented).
        let mut tl = model_timeline(None);
        apply_master_gain_db(&mut tl, -6.020_6);
        let rack = tl.master_audio_rack.as_ref().expect("rack created");
        approx(rack.volume.expect("volume") as f32, 0.5);
        assert_eq!(rack.pan, None, "created rack leaves pan absent");
        assert!(rack.effects.is_empty(), "created rack has no effects");
        assert!(rack.extra.is_empty(), "created rack has no extra");

        // Present rack: effects sentinel, extra and pan preserved;
        // only volume changes.
        let mut tl = model_timeline(Some(model::AudioRack {
            effects: vec![model::AudioRackEffect {
                id: "master-fx".to_string(),
                effect_type: "eq".to_string(),
                params: BTreeMap::new(),
                bypassed: false,
                automation: None,
                extra: BTreeMap::new(),
            }],
            volume: Some(0.9),
            pan: Some(-0.375),
            extra: BTreeMap::from([("vendor".to_string(), serde_json::json!("keep"))]),
        }));
        apply_master_gain_db(&mut tl, -6.020_6);
        let rack = tl.master_audio_rack.as_ref().expect("rack preserved");
        approx(rack.volume.expect("volume") as f32, 0.5);
        assert_eq!(rack.pan, Some(-0.375), "master pan untouched");
        assert_eq!(rack.effects.len(), 1, "master rack effects preserved");
        assert_eq!(rack.effects[0].id, "master-fx");
        assert_eq!(rack.effects[0].effect_type, "eq");
        assert_eq!(
            rack.extra.get("vendor"),
            Some(&serde_json::json!("keep")),
            "master rack extra preserved"
        );

        // Present rack with pan absent: apply must not invent a pan.
        let mut tl = model_timeline(Some(model_rack(Some(1.0), None)));
        apply_master_gain_db(&mut tl, 0.0);
        assert_eq!(master_pan(&tl), None, "absent pan untouched");
        assert_eq!(master_volume(&tl), Some(1.0));
    }

    #[test]
    fn apply_master_sanitizes_non_finite_and_clamps() {
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut tl = model_timeline(None);
            apply_master_gain_db(&mut tl, bad);
            assert_eq!(master_volume(&tl), Some(1.0), "gain {bad} -> unity");
            assert_eq!(master_gain_db_from_timeline(&tl), 0.0, "gain {bad}");
        }
        let mut tl = model_timeline(None);
        apply_master_gain_db(&mut tl, 999.0);
        approx(
            master_volume(&tl).expect("volume") as f32,
            gain_db_to_linear(MAX_GAIN_DB),
        );
        assert_eq!(master_gain_db_from_timeline(&tl), MAX_GAIN_DB);

        let mut tl = model_timeline(None);
        apply_master_gain_db(&mut tl, -999.0);
        assert_eq!(master_volume(&tl), Some(0.0), "clamped floor is exact 0.0");
        assert_eq!(master_gain_db_from_timeline(&tl), MIN_GAIN_DB);
    }

    #[test]
    fn mixer_state_master_wrappers_sync_and_apply() {
        let tracks_before = vec![track_with_pan(-3.0, true, false, 0.25)];
        let mut mixer = MixerState {
            tracks: tracks_before.clone(),
            track_names: vec!["Lead".to_string()],
            master_gain_db: 9.0,
            master_meter_override: None,
            master_limiter_enabled: false,
            automation: Vec::new(),
            playhead_sec: 0.0,
            automation_expanded: Vec::new(),
        };

        // Sync from an absent rack resets a dirty master to unity.
        let tl = model_timeline(None);
        mixer.sync_master_from_timeline(&tl);
        assert_eq!(mixer.master_gain_db, 0.0);
        assert_eq!(mixer.tracks, tracks_before, "sync leaves tracks alone");
        assert!(
            !mixer.master_limiter_enabled,
            "state-only limiter flag survives sync untouched"
        );

        // Sync reads the timeline-level master rack.
        let tl = model_timeline(Some(model_rack(Some(0.5), Some(-0.375))));
        mixer.sync_master_from_timeline(&tl);
        approx(mixer.master_gain_db, -6.020_6);
        assert_eq!(mixer.tracks, tracks_before, "sync leaves tracks alone");
        assert!(!mixer.master_limiter_enabled, "sync leaves limiter alone");

        // Apply writes the (sanitized) master back, preserving pan.
        mixer.master_gain_db = 3.0;
        let mut tl = tl;
        mixer.apply_master_to_timeline(&mut tl);
        approx(
            master_volume(&tl).expect("volume") as f32,
            gain_db_to_linear(3.0),
        );
        approx(master_gain_db_from_timeline(&tl), 3.0);
        assert_eq!(master_pan(&tl), Some(-0.375), "wrapper leaves pan alone");
        assert_eq!(mixer.tracks, tracks_before, "apply leaves tracks alone");
        assert!(
            !mixer.master_limiter_enabled,
            "apply neither writes nor alters the state-only limiter flag"
        );

        // A dirty (NaN) master sanitizes to unity on apply.
        mixer.master_gain_db = f32::NAN;
        mixer.apply_master_to_timeline(&mut tl);
        assert_eq!(master_volume(&tl), Some(1.0));
        assert_eq!(master_gain_db_from_timeline(&tl), 0.0);
        assert_eq!(master_pan(&tl), Some(-0.375), "pan still untouched");
        assert!(!mixer.master_limiter_enabled, "limiter still untouched");
    }

    // --- master limiter (state-only; T1290) ------------------------------
    //
    // The model (`Timeline` / `AudioRack`) has no limiter-enabled
    // field, so there is no sync channel to round-trip through:
    // the flag lives only in `MixerState`, defaults to `true`, and
    // the master sync/apply wrappers must leave it untouched while
    // syncing the gain around it.

    #[test]
    fn master_limiter_enabled_defaults_to_true_in_every_constructor() {
        assert!(MixerState::default().master_limiter_enabled);
        assert!(MixerState::new(Vec::new()).master_limiter_enabled);
        assert!(
            MixerState::new(vec![track(0.0, false, false)]).master_limiter_enabled
        );
        // The tracks-only bridge constructors cannot read a timeline
        // (and the flag is state-only anyway): they start enabled.
        assert!(mixer_state_from_tracks(&[]).master_limiter_enabled);
        let tracks = [model_track(
            "a",
            model::TrackType::Audio,
            false,
            false,
            None,
        )];
        assert!(mixer_state_from_tracks(&tracks).master_limiter_enabled);
        let (mixer, _) = mixer_state_and_bindings_from_tracks(&tracks);
        assert!(mixer.master_limiter_enabled);
        // The manual Default (not derived, which would be `false`)
        // agrees with the from-tracks empty case.
        assert_eq!(mixer_state_from_tracks(&[]), MixerState::default());
    }

    #[test]
    fn master_limiter_state_label_reports_both_states() {
        for (enabled, expected) in [(true, "Limiter on"), (false, "Limiter off")] {
            let state = MixerState {
                master_limiter_enabled: enabled,
                ..Default::default()
            };
            assert_eq!(
                master_limiter_state_label(&state),
                expected,
                "enabled = {enabled}"
            );
            // Pure: the stored flag is not rewritten.
            assert_eq!(state.master_limiter_enabled, enabled);
        }
        // The default-enabled flag reads as on.
        assert_eq!(
            master_limiter_state_label(&MixerState::default()),
            "Limiter on"
        );
    }

    #[test]
    fn master_limiter_enabled_sanitize_preserves_and_reset_restores() {
        for enabled in [true, false] {
            let mut mixer = MixerState {
                tracks: vec![track(999.0, true, false)],
                track_names: vec![String::new()],
                master_gain_db: f32::NAN,
                master_meter_override: None,
                master_limiter_enabled: enabled,
                automation: Vec::new(),
                playhead_sec: 0.0,
                automation_expanded: Vec::new(),
            };
            mixer.sanitize();
            assert_eq!(
                mixer.master_limiter_enabled, enabled,
                "sanitize preserves limiter = {enabled} while clamping gains"
            );
            assert_eq!(mixer.master_gain_db, 0.0);
            assert_eq!(mixer.tracks[0].gain_db, MAX_GAIN_DB);

            // Reset (via Default) restores the enabled default no
            // matter which way the flag was left.
            mixer.reset();
            assert!(mixer.master_limiter_enabled);
            assert_eq!(mixer, MixerState::default());
        }
    }

    #[test]
    fn master_limiter_enabled_is_state_only_across_sync_and_apply() {
        for enabled in [true, false] {
            // Sync from an absent rack: gain reads unity, the
            // state-only flag is left exactly as-is.
            let mut mixer = MixerState {
                master_limiter_enabled: enabled,
                ..Default::default()
            };
            mixer.sync_master_from_timeline(&model_timeline(None));
            assert_eq!(mixer.master_gain_db, 0.0);
            assert_eq!(mixer.master_limiter_enabled, enabled);

            // Sync from a present rack + apply back: the gain moves
            // in both directions, the flag never does, and the
            // model's pan (the untouched sentinel) is preserved.
            let mut tl = model_timeline(Some(model_rack(Some(0.5), Some(-0.375))));
            mixer.sync_master_from_timeline(&tl);
            approx(mixer.master_gain_db, -6.020_6);
            assert_eq!(mixer.master_limiter_enabled, enabled);

            mixer.master_gain_db = 3.0;
            mixer.apply_master_to_timeline(&mut tl);
            approx(
                master_volume(&tl).expect("volume") as f32,
                gain_db_to_linear(3.0),
            );
            assert_eq!(master_pan(&tl), Some(-0.375), "pan untouched");
            assert_eq!(mixer.master_limiter_enabled, enabled);

            // State-only roundtrip within one mixer: apply then sync
            // back round-trips the gain and preserves the flag.
            mixer.sync_master_from_timeline(&tl);
            approx(mixer.master_gain_db, 3.0);
            assert_eq!(mixer.master_limiter_enabled, enabled);

            // No model channel exists: a *different* mixer synced
            // from that timeline picks up the gain but keeps its own
            // (default-enabled) flag — `false` does not transfer,
            // because there is no field to transfer it through.
            let mut other = MixerState::default();
            other.sync_master_from_timeline(&tl);
            approx(other.master_gain_db, 3.0);
            assert!(
                other.master_limiter_enabled,
                "sync cannot read a limiter the model does not store \
                 (source mixer had limiter = {enabled})"
            );

            // Clone (the only persistence the flag has today)
            // round-trips the value itself.
            assert_eq!(mixer.clone().master_limiter_enabled, enabled);
        }
    }

    // --- track gain automation lanes (MIGRATION 3.4.12 PARTIAL) -----------

    #[test]
    fn sample_automation_linear_interpolation_and_held_ends() {
        // Empty lane reads the rest offset (0 dB) at every time,
        // including invalid queries.
        for time in [0.0, 1.5, -1.0, f64::NAN, f64::INFINITY] {
            assert_eq!(sample_automation(&[], time), 0.0, "time {time}");
        }
        // A single point is held at every time.
        let single = [auto_point(1.0, -6.0)];
        for time in [0.0, 0.5, 1.0, 2.0, 99.0] {
            assert_eq!(sample_automation(&single, time), -6.0, "time {time}");
        }
        // Two-point ramp -6 -> +6 over [0, 2]: linear between,
        // first/last held outside (negative queries clamp to 0 s).
        let ramp = [auto_point(0.0, -6.0), auto_point(2.0, 6.0)];
        let cases = [
            (-1.0, -6.0),
            (0.0, -6.0),
            (0.5, -3.0),
            (1.0, 0.0),
            (1.5, 3.0),
            (2.0, 6.0),
            (99.0, 6.0),
        ];
        for (time, expected) in cases {
            approx(sample_automation(&ramp, time), expected);
        }
        // Multi-segment lane: 0 -> -12 over [0, 1], -12 -> 0 over [1, 3].
        let lane = [
            auto_point(0.0, 0.0),
            auto_point(1.0, -12.0),
            auto_point(3.0, 0.0),
        ];
        approx(sample_automation(&lane, 0.5), -6.0);
        approx(sample_automation(&lane, 1.0), -12.0);
        approx(sample_automation(&lane, 2.0), -6.0);
        approx(sample_automation(&lane, 2.5), -3.0);
        approx(sample_automation(&lane, 3.0), 0.0);
    }

    #[test]
    fn sample_automation_sanitizes_dirty_points_without_mutating() {
        // Non-finite/negative times and non-finite values are
        // dropped from the copy: the lane samples as [(0, -6), (2, +6)]
        // and the NaN-valued point at 3 s does not replace the held end.
        let dirty = [
            auto_point(f64::NAN, 99.0),
            auto_point(2.0, 6.0),
            auto_point(-1.0, 3.0),
            auto_point(0.0, -6.0),
            auto_point(3.0, f32::NAN),
            auto_point(4.0, f32::INFINITY),
        ];
        approx(sample_automation(&dirty, 0.0), -6.0);
        approx(sample_automation(&dirty, 1.0), 0.0);
        approx(sample_automation(&dirty, 5.0), 6.0);
        // Non-finite queries read the rest offset even for a
        // non-empty lane.
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(sample_automation(&dirty, bad), 0.0, "time {bad}");
        }

        // Unsorted (but valid) input samples as sorted input and
        // the caller's slice is untouched, order included.
        let unsorted = vec![auto_point(2.0, 6.0), auto_point(0.0, -6.0)];
        let before = unsorted.clone();
        approx(sample_automation(&unsorted, 1.0), 0.0);
        assert_eq!(unsorted, before, "sampler must not mutate its input");

        // Finite out-of-range values clamp like fader gains, and
        // interpolation runs between the clamped endpoints.
        let hot = [auto_point(0.0, 999.0), auto_point(1.0, -999.0)];
        assert_eq!(sample_automation(&hot, 0.0), MAX_GAIN_DB);
        assert_eq!(sample_automation(&hot, 1.0), MIN_GAIN_DB);
        approx(sample_automation(&hot, 0.5), -24.0);
    }

    #[test]
    fn add_automation_point_inserts_sorted_and_replaces_within_eps() {
        assert_eq!(AUTOMATION_POINT_EPS_SEC, 1e-3);
        let mut points = Vec::new();
        assert!(add_automation_point(&mut points, auto_point(2.0, 6.0)));
        assert!(add_automation_point(&mut points, auto_point(0.0, -6.0)));
        assert!(add_automation_point(&mut points, auto_point(1.0, 0.0)));
        assert_eq!(
            points,
            vec![
                auto_point(0.0, -6.0),
                auto_point(1.0, 0.0),
                auto_point(2.0, 6.0)
            ],
            "insertions land in time order"
        );

        // Within EPS of an existing point: replaced (new time
        // and value), not duplicated.
        assert!(add_automation_point(&mut points, auto_point(1.0005, 3.0)));
        assert_eq!(points.len(), 3);
        assert_eq!(points[1], auto_point(1.0005, 3.0));

        // Exactly EPS away still replaces (<=): 0.001 - 0.0 == EPS.
        let mut edge = vec![auto_point(0.0, -6.0)];
        assert!(add_automation_point(&mut edge, auto_point(0.001, 6.0)));
        assert_eq!(edge, vec![auto_point(0.001, 6.0)]);

        // Just outside EPS inserts as its own point.
        let mut outside = vec![auto_point(0.0, -6.0)];
        assert!(add_automation_point(&mut outside, auto_point(0.0011, 6.0)));
        assert_eq!(
            outside,
            vec![auto_point(0.0, -6.0), auto_point(0.0011, 6.0)]
        );
    }

    #[test]
    fn add_automation_point_rejects_invalid_and_clamps_value() {
        let mut points = vec![auto_point(1.0, 0.0)];
        let before = points.clone();
        let rejected = [
            auto_point(f64::NAN, 0.0),
            auto_point(f64::INFINITY, 0.0),
            auto_point(f64::NEG_INFINITY, 0.0),
            auto_point(-1.0, 0.0),
            auto_point(0.0, f32::NAN),
            auto_point(0.0, f32::INFINITY),
            auto_point(0.0, f32::NEG_INFINITY),
        ];
        for bad in rejected {
            assert!(!add_automation_point(&mut points, bad), "point {bad:?}");
            assert_eq!(points, before, "rejected point leaves lane untouched");
        }

        // Finite out-of-range values saturate at the fader bounds,
        // and a -0.0 time is stored as +0.0.
        assert!(add_automation_point(&mut points, auto_point(2.0, 999.0)));
        assert!(add_automation_point(&mut points, auto_point(3.0, -999.0)));
        assert!(add_automation_point(&mut points, auto_point(-0.0, 1.5)));
        assert_eq!(points[0], auto_point(0.0, 1.5));
        assert!(points[0].time_sec.is_sign_positive());
        assert_eq!(points[2].value_db, MAX_GAIN_DB);
        assert_eq!(points[3].value_db, MIN_GAIN_DB);
    }

    #[test]
    fn remove_automation_point_removes_nearest_within_eps_only() {
        // Dirty (unsorted) lane: the sanitize-first pass sorts it,
        // then the nearest point to 1.0005 (within EPS) is removed.
        let mut points = vec![
            auto_point(2.0, 6.0),
            auto_point(0.0, -6.0),
            auto_point(1.0, 0.0),
        ];
        assert!(remove_automation_point(&mut points, 1.0005));
        assert_eq!(points, vec![auto_point(0.0, -6.0), auto_point(2.0, 6.0)]);

        // Misses remove nothing: nearest point is 0.6 s away.
        assert!(!remove_automation_point(&mut points, 1.4));
        assert_eq!(points, vec![auto_point(0.0, -6.0), auto_point(2.0, 6.0)]);

        // Non-finite queries are rejected without touching the lane.
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(!remove_automation_point(&mut points, bad), "time {bad}");
        }
        assert_eq!(points, vec![auto_point(0.0, -6.0), auto_point(2.0, 6.0)]);

        // Exact hit, then empty-lane behaviour.
        assert!(remove_automation_point(&mut points, 0.0));
        assert_eq!(points, vec![auto_point(2.0, 6.0)]);
        assert!(remove_automation_point(&mut points, 2.0));
        assert!(points.is_empty());
        assert!(!remove_automation_point(&mut points, 0.0));

        // A finite negative query clamps to 0 s and matches there.
        let mut at_start = vec![auto_point(0.0, 1.0), auto_point(5.0, 2.0)];
        assert!(remove_automation_point(&mut at_start, -3.0));
        assert_eq!(at_start, vec![auto_point(5.0, 2.0)]);
    }

    #[test]
    fn effective_gain_db_at_adds_sample_and_clamps() {
        let lane = [auto_point(0.0, -6.0), auto_point(2.0, 6.0)];
        approx(effective_gain_db_at(-3.0, &lane, 0.0), -9.0);
        approx(effective_gain_db_at(-3.0, &lane, 1.0), -3.0);
        approx(effective_gain_db_at(-3.0, &lane, 2.0), 3.0);
        approx(effective_gain_db_at(-3.0, &lane, 99.0), 3.0);

        // Empty lane / non-finite query: clamped base gain alone.
        assert_eq!(effective_gain_db_at(-3.0, &[], 1.0), -3.0);
        assert_eq!(effective_gain_db_at(-3.0, &lane, f64::NAN), -3.0);

        // The sum saturates at the fader bounds, never beyond.
        assert_eq!(
            effective_gain_db_at(MAX_GAIN_DB, &[auto_point(0.0, 12.0)], 0.0),
            MAX_GAIN_DB
        );
        assert_eq!(
            effective_gain_db_at(MIN_GAIN_DB, &[auto_point(0.0, -12.0)], 0.0),
            MIN_GAIN_DB
        );
        // Dirty base values sanitize like the fader (NaN -> unity).
        approx(effective_gain_db_at(f32::NAN, &lane, 0.0), -6.0);
        assert_eq!(effective_gain_db_at(-999.0, &[], 0.0), MIN_GAIN_DB);
        assert_eq!(effective_gain_db_at(999.0, &[], 0.0), MAX_GAIN_DB);
    }

    #[test]
    fn automation_offsets_to_model_volume_plain_zero_and_six_db() {
        let points = [
            auto_point(0.0, 0.0),
            auto_point(1.0, 6.0206),
            auto_point(2.0, -6.0206),
        ];
        let converted = automation_offsets_to_model_volume(&points);
        assert_eq!(converted.len(), 3);
        assert_eq!(converted[0].time, 0.0);
        assert_eq!(converted[1].time, 1.0);
        assert_eq!(converted[2].time, 2.0);
        approx_f64(converted[0].value, 1.0);
        approx_f64(converted[1].value, 2.0);
        approx_f64(converted[2].value, 0.5);
        assert!(converted.iter().all(|point| point.extra.is_empty()));
        // The plain form delegates with a unity base.
        assert_eq!(
            converted,
            automation_offsets_to_model_volume_with_base(&points, 0.0)
        );
        // Empty in -> empty out: no rest point is synthesised.
        assert!(automation_offsets_to_model_volume(&[]).is_empty());
    }

    #[test]
    fn automation_offsets_to_model_volume_with_base_bakes_fader_and_clamps() {
        let points = [auto_point(0.0, 0.0), auto_point(1.0, 6.0206)];

        // A -6.02 dB fader baked in: rest offset halves, +6.02 doubles to unity.
        let down = automation_offsets_to_model_volume_with_base(&points, -6.0206);
        approx_f64(down[0].value, 0.5);
        approx_f64(down[1].value, 1.0);

        // A +6.02 dB fader: rest doubles, +6.02 dB lands on the model max.
        let up = automation_offsets_to_model_volume_with_base(&points, 6.0206);
        approx_f64(up[0].value, 2.0);
        approx_f64(up[1].value, 4.0);

        // Beyond the model max the sum is not fader-clamped first:
        // 12 + 12 dB would be ~15.85 linear, saturated to exactly 4.0.
        let hot = automation_offsets_to_model_volume_with_base(&[auto_point(0.0, 12.0)], 12.0);
        assert_eq!(hot[0].value, 4.0);

        // Dirty bases sanitise like the fader: NaN -> unity, hot -> +12 dB.
        let nan_base = automation_offsets_to_model_volume_with_base(&points, f32::NAN);
        approx_f64(nan_base[0].value, 1.0);
        let hot_base = automation_offsets_to_model_volume_with_base(&points, 999.0);
        approx_f64(hot_base[0].value, 3.981_071_7);
    }

    #[test]
    fn model_volume_to_automation_offsets_plain_converts_and_floors() {
        let mut with_extra = model_volume_point(6.0, 1.0);
        with_extra
            .extra
            .insert("vendor".to_string(), serde_json::json!(1));
        let points = [
            model_volume_point(0.0, 1.0),
            model_volume_point(1.0, 2.0),
            model_volume_point(2.0, 0.5),
            model_volume_point(3.0, 0.0),
            model_volume_point(4.0, -2.0),
            model_volume_point(5.0, 0.001),
            with_extra,
        ];
        let converted = model_volume_to_automation_offsets(&points);
        assert_eq!(converted.len(), 7);
        approx(converted[0].value_db, 0.0);
        approx(converted[1].value_db, 6.0206);
        approx(converted[2].value_db, -6.0206);
        // log10(0) is -inf; silence floors at MIN_GAIN_DB, negatives too.
        assert_eq!(converted[3].value_db, MIN_GAIN_DB);
        assert_eq!(converted[4].value_db, MIN_GAIN_DB);
        approx(converted[5].value_db, MIN_GAIN_DB);
        // Point `extra` has nowhere to go on the mixer side; value still converts.
        approx(converted[6].value_db, 0.0);
        assert_eq!(converted[6].time_sec, 6.0);
        // The plain form delegates with a unity base.
        assert_eq!(
            converted,
            model_volume_to_automation_offsets_with_base(&points, 0.0)
        );
        // Empty in -> empty out: no rest point is synthesised.
        assert!(model_volume_to_automation_offsets(&[]).is_empty());
    }

    #[test]
    fn model_volume_to_automation_offsets_with_base_subtracts_base_and_clamps() {
        let points = [
            model_volume_point(0.0, 1.0),
            model_volume_point(1.0, 0.5),
            model_volume_point(2.0, 2.0),
        ];

        // Against a -6.02 dB fader the offsets shift up by 6.02 dB,
        // and the top point's implied +12.04 dB offset saturates.
        let shifted = model_volume_to_automation_offsets_with_base(&points, -6.0206);
        approx(shifted[0].value_db, 6.0206);
        approx(shifted[1].value_db, 0.0);
        assert_eq!(shifted[2].value_db, MAX_GAIN_DB);

        // Against a +6.02 dB fader a unity point needs a -6.02 dB offset.
        let down = model_volume_to_automation_offsets_with_base(&points[..1], 6.0206);
        approx(down[0].value_db, -6.0206);

        // Silence floors at MIN_GAIN_DB absolute, then the base is
        // subtracted and the offset clamped: -60 - (-6) = -54, and
        // -60 - 12 = -72 saturates at MIN_GAIN_DB.
        let silent = [model_volume_point(0.0, 0.0)];
        assert_eq!(
            model_volume_to_automation_offsets_with_base(&silent, -6.0)[0].value_db,
            -54.0
        );
        assert_eq!(
            model_volume_to_automation_offsets_with_base(&silent, 12.0)[0].value_db,
            MIN_GAIN_DB
        );

        // A dirty base sanitises like the fader: NaN -> unity base.
        assert_eq!(
            model_volume_to_automation_offsets_with_base(&points[..1], f32::NAN)[0].value_db,
            0.0
        );
    }

    #[test]
    fn automation_model_volume_conversions_sanitize_sort_and_dedupe_dirty_lanes() {
        // Forward: unsorted, invalid, out-of-range and within-eps
        // points sanitise exactly like sample_automation's copy,
        // without mutating the caller's slice.
        let dirty = vec![
            auto_point(2.0, 999.0),
            auto_point(0.0, 0.0),
            auto_point(0.0005, -6.0206),
            auto_point(f64::NAN, 0.0),
            auto_point(-1.0, 0.0),
            auto_point(3.0, f32::NAN),
            auto_point(4.0, f32::INFINITY),
        ];
        let original = dirty.clone();
        let converted = automation_offsets_to_model_volume(&dirty);
        // NaN-aware non-mutation check: derived `PartialEq` can never
        // hold for a lane containing NaN (`NaN != NaN`), however
        // untouched it is, so compare bit patterns instead (a clone
        // preserves them exactly, so this still proves non-mutation).
        assert!(
            dirty.len() == original.len()
                && dirty.iter().zip(&original).all(|(point, before)| {
                    point.time_sec.to_bits() == before.time_sec.to_bits()
                        && point.value_db.to_bits() == before.value_db.to_bits()
                }),
            "input lane is not mutated"
        );
        assert_eq!(converted.len(), 2);
        // The 0.0 s point collapsed into its within-eps neighbour (last wins).
        assert_eq!(converted[0].time, 0.0005);
        approx_f64(converted[0].value, 0.5);
        assert_eq!(converted[1].time, 2.0);
        approx_f64(converted[1].value, 3.981_071_7);

        // Reverse: same sanitising over model points (finite
        // non-positive kept and floored, finite > 4 not pre-clamped
        // but bounded by the final offset clamp), input untouched.
        let dirty_model = vec![
            model_volume_point(2.0, 4.0),
            model_volume_point(0.0, 1.0),
            model_volume_point(0.0005, 0.5),
            model_volume_point(f64::NAN, 1.0),
            model_volume_point(-1.0, 1.0),
            model_volume_point(3.0, f64::NAN),
            model_volume_point(4.0, f64::INFINITY),
            model_volume_point(5.0, -2.0),
        ];
        let original_model = dirty_model.clone();
        let offsets = model_volume_to_automation_offsets(&dirty_model);
        // Same NaN-aware check as above (model points carry `f64`s):
        // `assert_eq!` on the vecs could never pass with NaN points in
        // them, even though the conversion only reads sanitized copies.
        assert!(
            dirty_model.len() == original_model.len()
                && dirty_model
                    .iter()
                    .zip(&original_model)
                    .all(|(point, before)| {
                        point.time.to_bits() == before.time.to_bits()
                            && point.value.to_bits() == before.value.to_bits()
                            && point.extra == before.extra
                    }),
            "input lane is not mutated"
        );
        assert_eq!(offsets.len(), 3);
        assert_eq!(offsets[0].time_sec, 0.0005);
        approx(offsets[0].value_db, -6.0206);
        assert_eq!(offsets[1].time_sec, 2.0);
        assert_eq!(offsets[1].value_db, MAX_GAIN_DB);
        assert_eq!(offsets[2].time_sec, 5.0);
        assert_eq!(offsets[2].value_db, MIN_GAIN_DB);
    }

    #[test]
    fn automation_model_volume_conversions_roundtrip_in_range() {
        // Offsets -> model (plain) -> offsets: in-range values round-trip.
        let offsets = [
            auto_point(0.0, -12.0),
            auto_point(1.0, -6.0206),
            auto_point(2.0, 0.0),
            auto_point(3.0, 6.0206),
        ];
        let back = model_volume_to_automation_offsets(&automation_offsets_to_model_volume(
            &offsets,
        ));
        assert_eq!(back.len(), offsets.len());
        for (round_tripped, original) in back.iter().zip(offsets.iter()) {
            assert_eq!(round_tripped.time_sec, original.time_sec);
            approx(round_tripped.value_db, original.value_db);
        }

        // With a shared non-unity base the baked fader cancels out.
        let based = [auto_point(0.0, -6.0), auto_point(1.0, 0.0), auto_point(2.0, 3.0)];
        let back = model_volume_to_automation_offsets_with_base(
            &automation_offsets_to_model_volume_with_base(&based, -3.5),
            -3.5,
        );
        assert_eq!(back.len(), based.len());
        for (round_tripped, original) in back.iter().zip(based.iter()) {
            assert_eq!(round_tripped.time_sec, original.time_sec);
            approx(round_tripped.value_db, original.value_db);
        }

        // Model -> offsets (plain) -> model also round-trips in range.
        let model = [
            model_volume_point(0.0, 0.25),
            model_volume_point(1.0, 1.0),
            model_volume_point(2.0, 2.0),
        ];
        let back = automation_offsets_to_model_volume(&model_volume_to_automation_offsets(
            &model,
        ));
        assert_eq!(back.len(), model.len());
        for (round_tripped, original) in back.iter().zip(model.iter()) {
            assert_eq!(round_tripped.time, original.time);
            approx_f64(round_tripped.value, original.value);
        }
    }

    #[test]
    fn mixer_state_automation_defaults_accessors_and_sanitize() {
        // Every constructor starts with no lanes.
        assert!(MixerState::default().automation.is_empty());
        assert!(MixerState::new(Vec::new()).automation.is_empty());
        assert!(
            MixerState::new(vec![track(0.0, false, false)])
                .automation
                .is_empty()
        );

        let mut mixer = MixerState::default();
        // Missing entries read as the empty (rest) lane.
        assert!(mixer.automation_for(0).is_empty());
        assert!(mixer.automation_for(99).is_empty());

        // The mutable accessor creates the entry once and reuses it.
        mixer.automation_for_mut(1).push(auto_point(1.0, -3.0));
        assert_eq!(mixer.automation.len(), 1);
        assert_eq!(mixer.automation[0].track_index, 1);
        assert_eq!(
            mixer.automation_for(1),
            vec![auto_point(1.0, -3.0)].as_slice()
        );
        mixer.automation_for_mut(1).push(auto_point(2.0, 3.0));
        assert_eq!(mixer.automation.len(), 1, "same row reuses its entry");
        mixer.automation_for_mut(0).push(auto_point(0.0, 6.0));
        assert_eq!(mixer.automation.len(), 2);
        assert_eq!(mixer.automation_for(0), vec![auto_point(0.0, 6.0)].as_slice());
        assert!(mixer.automation_for(2).is_empty());

        // Sanitize cleans lane points in place (drops invalid,
        // clamps hot, sorts) without dropping entries.
        mixer.automation_for_mut(1).extend([
            auto_point(0.5, 999.0),
            auto_point(f64::NAN, 0.0),
            auto_point(-2.0, 0.0),
        ]);
        mixer.sanitize();
        assert_eq!(mixer.automation.len(), 2);
        assert_eq!(
            mixer.automation_for(1),
            vec![auto_point(0.5, MAX_GAIN_DB), auto_point(1.0, -3.0), auto_point(2.0, 3.0)]
                .as_slice()
        );

        // Points within EPS collapse keeping the last.
        let mut collapsed = TrackAutomation::with_points(
            0,
            vec![
                auto_point(0.0, 0.0),
                auto_point(0.0005, 5.0),
                auto_point(2.0, 1.0),
            ],
        );
        assert_eq!(
            collapsed.points,
            vec![auto_point(0.0005, 5.0), auto_point(2.0, 1.0)]
        );
        collapsed.sanitize();
        assert_eq!(
            collapsed.points,
            vec![auto_point(0.0005, 5.0), auto_point(2.0, 1.0)],
            "sanitize is idempotent on a clean lane"
        );

        // Reset (via Default) clears the lanes too.
        mixer.reset();
        assert_eq!(mixer, MixerState::default());
        assert!(mixer.automation.is_empty());
    }

    #[test]
    fn mixer_state_effective_gain_db_at_respects_mute_solo_and_bounds() {
        let mut mixer = MixerState::new(vec![
            track(-3.0, false, false),
            track(-3.0, false, false),
            track(-3.0, true, false),
        ]);
        mixer.automation_for_mut(0).push(auto_point(0.0, -6.0));

        // Audible row with a lane: base + sample. Row without a
        // lane entry: clamped base alone. Muted row: silence.
        approx(mixer.effective_gain_db_at(0, 0.0).expect("in bounds"), -9.0);
        assert_eq!(mixer.effective_gain_db_at(1, 0.0), Some(-3.0));
        assert_eq!(mixer.effective_gain_db_at(2, 0.0), Some(SILENCE_DB));
        assert_eq!(mixer.effective_gain_db_at(99, 0.0), None);

        // Soloing row 0 silences row 1 (automation cannot unsilence
        // it) while row 0 keeps base + sample.
        mixer.tracks[0].soloed = true;
        assert_eq!(mixer.effective_gain_db_at(1, 0.0), Some(SILENCE_DB));
        approx(mixer.effective_gain_db_at(0, 0.0).expect("in bounds"), -9.0);
    }

    #[test]
    fn track_gain_db_at_delegates_to_mixer_state_method() {
        let mut mixer = MixerState::new(vec![
            track(-3.0, false, false),
            track(-3.0, false, false),
            track(-3.0, true, false),
        ]);
        mixer.automation_for_mut(0).push(auto_point(0.0, -6.0));
        mixer.automation_for_mut(0).push(auto_point(2.0, 6.0));

        // Exact delegation to `MixerState::effective_gain_db_at`
        // for every row kind (lane / no lane / muted) and bounds.
        for (index, time_sec) in [(0, 0.0), (0, 2.0), (1, 0.0), (2, 0.0), (99, 0.0)] {
            assert_eq!(
                track_gain_db_at(&mixer, index, time_sec),
                mixer.effective_gain_db_at(index, time_sec),
                "index {index} at {time_sec}s"
            );
        }

        // The method's semantics, inherited verbatim: base +
        // sampled lane offset, clamped base alone without a lane,
        // `SILENCE_DB` when muted, and `None` out of bounds
        // (including an empty mixer, via delegation).
        approx(track_gain_db_at(&mixer, 0, 0.0).expect("in bounds"), -9.0);
        assert_eq!(track_gain_db_at(&mixer, 1, 0.0), Some(-3.0));
        assert_eq!(track_gain_db_at(&mixer, 2, 0.0), Some(SILENCE_DB));
        assert_eq!(track_gain_db_at(&mixer, 99, 0.0), None);
        assert_eq!(track_gain_db_at(&MixerState::default(), 0, 0.0), None);

        // Solo suppression is likewise inherited: row 1 silences
        // while soloed row 0 keeps base + sample.
        mixer.tracks[0].soloed = true;
        assert_eq!(track_gain_db_at(&mixer, 1, 0.0), Some(SILENCE_DB));
        assert_eq!(
            track_gain_db_at(&mixer, 1, 0.0),
            mixer.effective_gain_db_at(1, 0.0)
        );
        approx(track_gain_db_at(&mixer, 0, 0.0).expect("in bounds"), -9.0);
    }

    // --- panel playhead + automation toggle (T1735) ----------------------
    //
    // The ensure/toggle helpers are exercised here without egui so
    // the panel wiring rule (create a lane only on first open) can
    // be checked purely; the headless smoke below then proves the
    // panel calls them in that order.

    #[test]
    fn mixer_state_playhead_defaults_setter_sanitize_and_reset() {
        // Every constructor starts at the timeline start, no lanes.
        assert_eq!(MixerState::default().playhead_sec, 0.0);
        assert!(MixerState::default().playhead_sec.is_sign_positive());
        assert_eq!(MixerState::new(Vec::new()).playhead_sec, 0.0);
        assert_eq!(
            MixerState::new(vec![track(0.0, false, false)]).playhead_sec,
            0.0
        );
        assert_eq!(mixer_state_from_tracks(&[]).playhead_sec, 0.0);
        assert!(MixerState::default().automation.is_empty());
        assert!(MixerState::default().automation_expanded.is_empty());

        let mut mixer = MixerState::default();
        mixer.set_playhead_sec(2.5);
        assert_eq!(mixer.playhead_sec, 2.5);
        // Finite positive is kept; everything else reads as start.
        for bad in [-1.0, -0.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            mixer.set_playhead_sec(bad);
            assert_eq!(mixer.playhead_sec, 0.0, "playhead {bad}");
            assert!(
                mixer.playhead_sec.is_sign_positive(),
                "playhead {bad} normalizes -0.0"
            );
        }

        // Direct dirty writes are normalized by sanitize; an
        // in-range playhead survives it.
        mixer.playhead_sec = f64::NAN;
        mixer.sanitize();
        assert_eq!(mixer.playhead_sec, 0.0);
        mixer.playhead_sec = -3.0;
        mixer.sanitize();
        assert_eq!(mixer.playhead_sec, 0.0);
        mixer.playhead_sec = 1.25;
        mixer.sanitize();
        assert_eq!(mixer.playhead_sec, 1.25);

        mixer.reset();
        assert_eq!(mixer, MixerState::default());
    }

    #[test]
    fn ensure_automation_for_creates_default_lane_once_and_reuses_it() {
        let mut mixer = MixerState::new(vec![
            track(0.0, false, false),
            track(0.0, false, false),
            track(0.0, false, false),
        ]);
        // Reading a missing lane creates nothing.
        assert!(mixer.automation_for(1).is_empty());
        assert!(mixer.automation.is_empty());

        // First ensure pushes a default empty lane for that row only.
        assert!(mixer.ensure_automation_for(1).is_empty());
        assert_eq!(mixer.automation.len(), 1);
        assert_eq!(mixer.automation[0].track_index, 1);
        assert!(mixer.automation[0].points.is_empty());

        // Repeated ensures reuse the same entry (points kept).
        mixer.ensure_automation_for(1).push(auto_point(1.0, -3.0));
        mixer.ensure_automation_for(1).push(auto_point(2.0, 3.0));
        assert_eq!(mixer.automation.len(), 1, "same row reuses its entry");
        assert_eq!(
            mixer.automation_for(1),
            vec![auto_point(1.0, -3.0), auto_point(2.0, 3.0)].as_slice()
        );

        mixer.ensure_automation_for(0);
        assert_eq!(mixer.automation.len(), 2);
        assert_eq!(mixer.automation[1].track_index, 0, "new lanes append");
        assert!(mixer.automation_for(2).is_empty());
        assert_eq!(mixer.automation.len(), 2, "reading creates nothing");

        // Hand-built duplicates: the first entry wins and no third
        // entry is created (same rule as automation_for_mut).
        let mut dup = MixerState {
            automation: vec![
                TrackAutomation::with_points(0, vec![auto_point(0.0, 1.0)]),
                TrackAutomation::new(0),
            ],
            ..Default::default()
        };
        dup.ensure_automation_for(0).push(auto_point(5.0, 2.0));
        assert_eq!(dup.automation.len(), 2);
        assert_eq!(
            dup.automation[0].points,
            vec![auto_point(0.0, 1.0), auto_point(5.0, 2.0)]
        );
        assert!(dup.automation[1].points.is_empty());
    }

    #[test]
    fn automation_expanded_helpers_default_collapsed_grow_and_toggle() {
        let mut mixer = MixerState::default();
        // Missing/short entries read collapsed; reading grows nothing.
        assert!(!mixer.automation_expanded_for(0));
        assert!(!mixer.automation_expanded_for(99));
        assert!(mixer.automation_expanded.is_empty());

        mixer.set_automation_expanded(2, true);
        assert_eq!(mixer.automation_expanded, vec![false, false, true]);
        assert!(!mixer.automation_expanded_for(1));
        assert!(mixer.automation_expanded_for(2));

        assert!(!mixer.toggle_automation_expanded(2));
        assert_eq!(mixer.automation_expanded, vec![false, false, false]);
        assert!(mixer.toggle_automation_expanded(0));
        assert!(mixer.toggle_automation_expanded(5));
        assert_eq!(
            mixer.automation_expanded,
            vec![true, false, false, false, false, true]
        );

        // Setting false past the end still grows (with padding).
        mixer.set_automation_expanded(7, false);
        assert_eq!(mixer.automation_expanded.len(), 8);
        assert!(!mixer.automation_expanded_for(6));
        assert!(!mixer.automation_expanded_for(7));
        assert!(mixer.automation_expanded_for(0));

        // Sanitize preserves the expanded vec verbatim (length
        // included) while normalizing the playhead; reset clears both.
        mixer.playhead_sec = f64::INFINITY;
        mixer.sanitize();
        assert_eq!(mixer.playhead_sec, 0.0);
        assert_eq!(mixer.automation_expanded.len(), 8);
        assert!(mixer.automation_expanded_for(5));

        mixer.reset();
        assert!(mixer.automation_expanded.is_empty());
        assert!(!mixer.automation_expanded_for(0));
    }

    #[test]
    fn render_panel_automation_toggle_smoke_expanded_creates_lane_collapsed_does_not() {
        use egui::{Context, RawInput};

        let ctx = Context::default();
        let mut loudness_reset_requested = false;

        // Collapsed (default): rendering creates no lane entries.
        let mut collapsed = MixerState::new(vec![track(0.0, false, false)]);
        let _ = ctx.run(RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_mixer_panel(
                    ui,
                    &mut collapsed,
                    None,
                    &mut loudness_reset_requested,
                );
            });
        });
        assert!(
            collapsed.automation.is_empty(),
            "collapsed row ensures no lane"
        );
        assert!(!collapsed.automation_expanded_for(0));

        // Expanded row 0 with no lane yet: the first render ensures
        // a default empty lane for row 0 only; row 1 stays lane-free.
        let mut mixer = MixerState::new(vec![
            track(0.0, false, false),
            track(-3.0, false, false),
        ]);
        mixer.set_playhead_sec(1.5);
        mixer.set_automation_expanded(0, true);
        let _ = ctx.run(RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_mixer_panel(ui, &mut mixer, None, &mut loudness_reset_requested);
            });
        });
        assert_eq!(mixer.automation.len(), 1, "only the expanded row got a lane");
        assert_eq!(mixer.automation[0].track_index, 0);
        assert!(mixer.automation[0].points.is_empty());
        assert!(mixer.automation_for(1).is_empty());
        assert!(mixer.automation_expanded_for(0));
        assert!(!mixer.automation_expanded_for(1));
        assert_eq!(mixer.playhead_sec, 1.5);

        // Re-rendering reuses the ensured lane (no duplicates).
        let _ = ctx.run(RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_mixer_panel(ui, &mut mixer, None, &mut loudness_reset_requested);
            });
        });
        assert_eq!(mixer.automation.len(), 1);

        // An expanded row with a dirty pre-seeded lane renders it
        // through render_automation_lane, which sanitizes in place.
        let mut seeded = MixerState::new(vec![track(0.0, false, false)]);
        seeded.set_automation_expanded(0, true);
        seeded.automation_for_mut(0).extend([
            auto_point(2.0, 999.0),
            auto_point(f64::NAN, 0.0),
            auto_point(0.0, -999.0),
        ]);
        let _ = ctx.run(RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_mixer_panel(ui, &mut seeded, None, &mut loudness_reset_requested);
            });
        });
        assert_eq!(seeded.automation.len(), 1);
        assert_eq!(
            seeded.automation_for(0),
            vec![auto_point(0.0, MIN_GAIN_DB), auto_point(2.0, MAX_GAIN_DB)].as_slice()
        );
    }

    #[test]
    fn render_automation_lane_smoke_sanitizes_dirty_points() {
        use egui::{Context, RawInput};

        let ctx = Context::default();
        // Dirty lane: unsorted, hot values, invalid points. A
        // headless render (no input events) must sanitize it in
        // place without panicking.
        let mut points = vec![
            auto_point(2.0, 999.0),
            auto_point(f64::NAN, 0.0),
            auto_point(0.0, -999.0),
            auto_point(-1.0, 0.0),
        ];
        let _ = ctx.run(RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_automation_lane(ui, &mut points, 1.0);
            });
        });
        assert_eq!(
            points,
            vec![auto_point(0.0, MIN_GAIN_DB), auto_point(2.0, MAX_GAIN_DB)]
        );

        // An empty lane with an invalid playhead renders fine and
        // stays empty (the add button is disabled, nothing added).
        let mut empty: Vec<AutomationPoint> = Vec::new();
        let _ = ctx.run(RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_automation_lane(ui, &mut empty, f64::NAN);
            });
        });
        assert!(empty.is_empty());
    }

    // --- panel smoke (headless egui) -------------------------------------
    //
    // No input events are fed, so the sliders must not move values on
    // their own; what the render proves is that the widgets run
    // without panicking and that the sanitize-before/after the panel
    // performs clamps dirty gain/pan/master values.

    #[test]
    fn render_panel_smoke_sanitizes_dirty_gain_and_pan() {
        use egui::{Context, RawInput};

        let mut mixer = MixerState {
            tracks: vec![
                track_with_pan(999.0, false, false, 999.0),
                track_with_pan(-3.0, true, true, -0.25),
                track_with_pan(f32::NAN, false, false, f32::NAN),
            ],
            // Shorter than `tracks` on purpose: row 0 trims, row 1 is
            // whitespace-only, row 2 has no stored name at all.
            track_names: vec!["  Vox  ".to_string(), "   ".to_string()],
            master_gain_db: 999.0,
            master_meter_override: None,
            master_limiter_enabled: false,
            automation: Vec::new(),
            playhead_sec: 0.0,
            automation_expanded: Vec::new(),
        };
        // Logical (non-egui-text) label checks for the rows below.
        assert_eq!(mixer.track_display_name(0), "Vox");
        assert_eq!(mixer.track_display_name(1), "Track 2");
        assert_eq!(mixer.track_display_name(2), "Track 3");
        let ctx = Context::default();
        let mut loudness_reset_requested = false;
        let _ = ctx.run(RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_mixer_panel(ui, &mut mixer, None, &mut loudness_reset_requested);
            });
        });
        assert_eq!(mixer.tracks[0].gain_db, MAX_GAIN_DB);
        assert_eq!(mixer.tracks[0].pan, MAX_PAN);
        assert_eq!(
            mixer.tracks[1],
            track_with_pan(-3.0, true, true, -0.25),
            "in-range row (incl. pan) untouched without input"
        );
        assert_eq!(mixer.tracks[2].gain_db, 0.0);
        assert_eq!(mixer.tracks[2].pan, 0.0);
        assert_eq!(mixer.master_gain_db, MAX_GAIN_DB);
        assert_eq!(
            mixer.track_names,
            vec!["  Vox  ".to_string(), "   ".to_string()],
            "rendering sanitizes gains/pans, never the stored names"
        );
        assert!(
            !mixer.master_limiter_enabled,
            "limiter checkbox value preserved without input"
        );

        // An empty mixer still renders (placeholder + master slider)
        // and sanitizes the master.
        let mut empty = MixerState {
            tracks: Vec::new(),
            track_names: Vec::new(),
            master_gain_db: f32::INFINITY,
            master_meter_override: None,
            master_limiter_enabled: true,
            automation: Vec::new(),
            playhead_sec: 0.0,
            automation_expanded: Vec::new(),
        };
        let _ = ctx.run(RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_mixer_panel(ui, &mut empty, None, &mut loudness_reset_requested);
            });
        });
        assert_eq!(empty.master_gain_db, 0.0);
        assert!(empty.master_limiter_enabled, "enabled limiter preserved");

        // The named row renderer alone sanitizes pan the same way.
        let mut row = track_with_pan(0.0, false, false, -999.0);
        let _ = ctx.run(RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_track_mixer_row(ui, "Vocals", &mut row);
            });
        });
        assert_eq!(row.pan, MIN_PAN);
    }

    // --- meter paint (T2277) -------------------------------------------

    #[test]
    fn meter_fill_fraction_clamps_level_and_peak_independently() {
        // (level, peak, want_level, want_peak): interior values pass
        // through (including a peak below the level — no ordering is
        // imposed), out-of-range saturates, NaN/-inf read as silence,
        // +inf as full scale.
        let cases: &[(f32, f32, f32, f32)] = &[
            (0.0, 0.0, 0.0, 0.0),
            (0.5, 0.8, 0.5, 0.8),
            (1.0, 1.0, 1.0, 1.0),
            (0.25, 0.1, 0.25, 0.1),
            (-0.5, -1.0, 0.0, 0.0),
            (2.5, 99.0, 1.0, 1.0),
            (f32::NAN, f32::NAN, 0.0, 0.0),
            (f32::INFINITY, f32::NEG_INFINITY, 1.0, 0.0),
            (f32::NEG_INFINITY, f32::INFINITY, 0.0, 1.0),
            (-0.0, 0.75, 0.0, 0.75),
        ];
        for &(level, peak, want_level, want_peak) in cases {
            assert_eq!(
                meter_fill_fraction(level, peak),
                (want_level, want_peak),
                "level {level}, peak {peak}"
            );
        }
    }

    #[test]
    fn render_meter_bar_and_hot_row_smoke_paint_is_pure() {
        use egui::{Context, RawInput};

        let ctx = Context::default();
        // A hot held level paints without mutating the track beyond
        // the row's existing sanitize (in-range level preserved).
        let mut row = track_with_meter(0.85);
        let _ = ctx.run(RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_track_mixer_row(ui, "Vocals", &mut row);
            });
        });
        assert_eq!(row.meter_level, 0.85);

        // The bar alone: distinct-peak tick path and fully dirty
        // inputs (NaN level, infinite peak) render without panicking.
        let _ = ctx.run(RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.horizontal(|ui| {
                    render_meter_bar(ui, 0.5, 0.9);
                    render_meter_bar(ui, f32::NAN, f32::INFINITY);
                    render_meter_bar(ui, 0.0, 0.0);
                });
            });
        });
    }

    // --- loudness labels + panel line (T2857) ---------------------------

    #[test]
    fn loudness_labels_format_finite_and_dash_nonfinite_or_missing() {
        // Finite readouts paint numbers; each readout is judged
        // independently (integrated can lag momentary).
        assert_eq!(
            loudness_labels(Some(crate::loudness_meter::LoudnessSnapshot {
                momentary: -14.0,
                short_term: -23.5,
                integrated: Some(-16.0),
            })),
            [
                "M -14.0 LUFS".to_string(),
                "S -23.5 LUFS".to_string(),
                "I -16.0 LUFS".to_string(),
            ]
        );
        // No snapshot yet: every readout dashes.
        assert_eq!(
            loudness_labels(None),
            ["M —".to_string(), "S —".to_string(), "I —".to_string()]
        );
        // A fresh/silent meter (-inf + integrated None) dashes all.
        assert_eq!(
            loudness_labels(Some(crate::loudness_meter::LoudnessSnapshot {
                momentary: f64::NEG_INFINITY,
                short_term: f64::NEG_INFINITY,
                integrated: None,
            })),
            ["M —".to_string(), "S —".to_string(), "I —".to_string()]
        );
        // Dirty non-finite values dash per readout; finite ones paint.
        assert_eq!(
            loudness_labels(Some(crate::loudness_meter::LoudnessSnapshot {
                momentary: f64::NAN,
                short_term: -20.0,
                integrated: Some(f64::INFINITY),
            })),
            [
                "M —".to_string(),
                "S -20.0 LUFS".to_string(),
                "I —".to_string(),
            ]
        );
        // Integrated still gated out while momentary is live.
        assert_eq!(
            loudness_labels(Some(crate::loudness_meter::LoudnessSnapshot {
                momentary: -14.0,
                short_term: f64::NEG_INFINITY,
                integrated: None,
            })),
            [
                "M -14.0 LUFS".to_string(),
                "S —".to_string(),
                "I —".to_string(),
            ]
        );
    }

    #[test]
    fn render_panel_loudness_smoke_some_none_and_nonfinite_never_requests_reset() {
        use egui::{Context, RawInput};

        let ctx = Context::default();
        let mut loudness_reset_requested = false;
        // Finite snapshot, no snapshot, and a dirty non-finite one
        // all paint the loudness line (incl. the Reset button)
        // without panicking; with no input events fed the button
        // is never clicked, so the flag stays clear for the app to
        // consume after the render.
        let snapshots = [
            Some(crate::loudness_meter::LoudnessSnapshot {
                momentary: -14.0,
                short_term: -23.5,
                integrated: Some(-16.0),
            }),
            None,
            Some(crate::loudness_meter::LoudnessSnapshot {
                momentary: f64::NAN,
                short_term: f64::INFINITY,
                integrated: Some(f64::NEG_INFINITY),
            }),
        ];
        for loudness in snapshots {
            let mut mixer = MixerState::new(vec![track(0.0, false, false)]);
            let _ = ctx.run(RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render_mixer_panel(
                        ui,
                        &mut mixer,
                        loudness,
                        &mut loudness_reset_requested,
                    );
                });
            });
            assert!(
                !loudness_reset_requested,
                "no click fed headlessly -> no reset request"
            );
            assert_eq!(mixer.tracks[0].gain_db, 0.0, "paint stays pure");
        }
    }
}
