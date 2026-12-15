//! Clip speed panel state (T553): playback rate, reverse and
//! pitch-correction toggles, an egui panel for editing them, and pure
//! effective-duration math.
//!
//! State only: editing mutates [`SpeedState`] in place — there are
//! deliberately **no converters** to the project model yet (this is
//! editor-panel state, like `effects::EffectState`). When the
//! preview/export wiring lands, the integrator can map the fields onto
//! `crate::model::Clip`'s `speed` / `reversed` / `pitch_correctionion` and
//! use [`SpeedState::effective_duration`] to resize the clip:
//! `effective = source_duration / rate` (so `rate > 1` shortens the
//! clip, `rate < 1` lengthens it). Reversing changes only playback
//! direction and pitch correction only audio handling, so neither
//! affects the effective duration's magnitude.
//!
//! Speed-ramp math (T789) adds the pure helpers [`SpeedKey`],
//! [`sanitize_speed_keys`], [`rate_at_time`], [`integrate_rate`],
//! [`source_time_at_timeline_time`] and
//! [`timeline_duration_for_source_span`]. A ramp is a piecewise-linear
//! playback rate over clip-relative timeline time: keys are constant
//! before the first key and after the last, and linearly interpolated
//! between keys (easing variants — such as the model
//! `SpeedKeyframe.easing` string, which this module deliberately does
//! not interpret — are out of scope). Because every sanitized rate is
//! clamped to `0.1..=4.0`, the integral of the rate is strictly
//! increasing, so the source-span -> timeline-duration inverse exists
//! and is unique for every finite span.
//!
//! Labelled rate presets (T890) add [`SpeedPreset`], [`SPEED_PRESETS`]
//! and the [`preset_for_rate`] / [`nearest_preset`] lookups. Negative
//! rates are unsupported by design (see [`SPEED_PRESETS`]), so there is
//! deliberately no reverse-rate helper.
//!
//! Speed-curve drawing (T1065) adds [`curve_points`] (pure sampled
//! polyline data over a clip's duration) and [`paint_speed_curve`]
//! (the egui painter for it, with a solid `1×` baseline). The speed
//! panel previews the state's ramp keys under the preset row when it
//! has any, and its constant rate otherwise; callers holding a real
//! ramp pass their keys and clip duration to [`paint_speed_curve`]
//! directly.
//!
//! Export-side helpers (T1217) add [`atempo_decompose`] /
//! [`atempo_filter_chain`] (splitting a requested rate into ffmpeg
//! `atempo` factors within `0.5..=2.0`, rejecting rather than
//! clamping invalid rates) and [`segment_boundaries`] (the sorted
//! interior ramp-key times at which an export splits a clip).
//!
//! Pitch-correction toggle (T1666, migration 3.4.10 partial) adds
//! [`pitch_correction_filter`] — the canonical (only) name for the
//! pitch-aware chain builder: preserving pitch delegates to
//! [`atempo_filter_chain`], while not preserving it emits an
//! `asetrate`/`aresample` varispeed chain so pitch follows the rate.
//! The toggle state is [`SpeedState::pitch_correction`] (default
//! `true`), named for the model field `crate::model::Clip`'s
//! `pitch_correction` (`Option<bool>`, beside `Clip::speed`).
//! Reading that model field in the mixdown/export extractor is an
//! `audio_mixdown` follow-up outside this module; until it lands,
//! this helper only builds the chain, and the panel state only
//! records the choice.
//!
//! Export-readiness helpers (T1775) add [`ramp_export_blockers`] and
//! [`constant_rate_exportable`]: until speed-ramp export lands, the
//! mixdown/export extractor rejects clips whose speed is not `1.0`
//! (T1411), so any in-range ramp key whose sanitized rate is not
//! `1.0` (within `1e-9`, via [`constant_rate_exportable`]) blocks
//! export and is reported as
//! `"speed ramp not exportable yet: key at {t}s rate {r}"`. An empty
//! ramp — or one whose sanitized keys are all `1.0` — has no
//! blockers and takes the constant-rate path.
//!
//! Ramp output duration (T1885) adds [`ramp_effective_duration_sec`]
//! — `∫[0..source] dt / rate(t)` over the piecewise-linear ramp,
//! evaluated with the analytic log formula per linear segment (see
//! its docs for how this source-timeline reading differs from
//! [`timeline_duration_for_source_span`]) — and
//! [`ramp_output_duration_label`], its `"{:.2}s"` label with
//! trailing zeros trimmed.
//!
//! Active-key lookup (T1933) adds [`active_speed_key_index`] /
//! [`active_speed_key_index_sanitized`] — the index of the ramp key
//! whose segment governs a time, counted in [`sanitize_speed_keys`]
//! output order — and [`active_speed_key_in_original`], the same
//! lookup returning a position in the caller's original slice.
//!
//! Ramp-key editing (T2429, migration 3.4.10 remainder) adds the
//! [`SpeedState::keyframes`] field (empty by default, so an empty ramp
//! is exactly the previous constant-rate state), the pure helpers
//! [`add_speed_key`] / [`delete_speed_key`] / [`next_speed_key_time`],
//! and a "Speed ramp" section in [`render_speed_panel`] listing the
//! keys (time + rate `DragValue`s, per-row Delete) with a manual
//! new-key time/rate draft and Add button. The panel signature has no
//! playhead or clip-duration parameter, so there is deliberately no
//! "add at playhead" (its draft defaults to one second past the last
//! key instead) and the curve preview keeps its arbitrary `1s`
//! normalization. Seeding `keyframes` from a model clip's
//! `speed_keyframes` and writing edits back is the app/integrator's
//! job via `crate::inspector::speed_keyframes_from_model` /
//! `apply_speed_keyframes_to_model` (T1665), which map the model
//! `SpeedKeyframe { time, speed }` onto this module's [`SpeedKey`]
//! `{ time_sec, rate }` — this module still holds no model converters.
//!
//! Wire-up in the app crate: hold a [`SpeedState`] field and, inside any
//! panel/window, call [`render_speed_panel`]:
//!
//! ```ignore
//! egui::SidePanel::right("speed_panel").show(ctx, |ui| {
//!     speed::render_speed_panel(ui, &mut self.speed);
//! });
//! ```

use egui::{DragValue, Slider, Ui};
use std::cmp::Ordering;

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

/// One labelled playback-rate preset for the speed panel (T890): a
/// display `label` such as `"0.5×"` — using the `×` multiplication
/// sign, as in the panel's slider formatter (`"{v:.2}×"`) and the
/// timeline speed badge — paired with the exact playback `rate`
/// that applying the preset sets.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpeedPreset {
    /// Display label, e.g. `"0.25×"`, `"1×"`, `"4×"`.
    pub label: &'static str,
    /// Playback rate applied on click, within `0.1..=4.0`.
    pub rate: f64,
}

/// Labelled playback-rate presets offered by the speed panel, in
/// ascending `rate` order.
///
/// This is the panel-facing catalogue used by [`render_speed_panel`];
/// it extends the older bare [`PRESETS`] list (kept unchanged for the
/// existing [`SpeedState::selected_preset`] API) with `0.75×` and
/// `3×`. Every rate is inside `0.1..=4.0` and positive: negative
/// ("reverse") rates are deliberately not represented — [`clamp_rate`]
/// maps them onto the range (or the default for non-finite input) and
/// reversing playback is the separate [`SpeedState::reverse`] toggle,
/// so there is intentionally no `is_reverse_rate` helper; call sites
/// that need direction should read `SpeedState::reverse`.
///
/// This is a `static`, not a `const`: every use of a `const` slice is
/// inlined and may be materialized as a distinct promoted static, so
/// pointers returned by [`preset_for_rate`] / [`nearest_preset`]
/// need not be `std::ptr::eq` to pointers taken from a separately
/// iterated `const` copy (holds on some toolchains but not, e.g.,
/// in Linux CI). A `static` has one canonical address, so all
/// lookups return pointers into the same table.
pub static SPEED_PRESETS: &'static [SpeedPreset] = &[
    SpeedPreset { label: "0.25×", rate: 0.25 },
    SpeedPreset { label: "0.5×", rate: 0.5 },
    SpeedPreset { label: "0.75×", rate: 0.75 },
    SpeedPreset { label: "1×", rate: 1.0 },
    SpeedPreset { label: "1.5×", rate: 1.5 },
    SpeedPreset { label: "2×", rate: 2.0 },
    SpeedPreset { label: "3×", rate: 3.0 },
    SpeedPreset { label: "4×", rate: 4.0 },
];

/// Exact preset for `rate`, if any: both `rate` and each preset's
/// rate are passed through [`clamp_rate`] first, then compared with
/// an epsilon of `1e-9` (`abs(diff) < 1e-9`, matching
/// [`SpeedState::is_preset`]).
///
/// Because the input is clamped first, an out-of-range rate can
/// still match at the bounds (`99.0` clamps to `4.0`, an exact
/// preset; non-finite input falls back to `1.0×`), while a clamped
/// value that is not itself a preset matches nothing (`0.05` clamps
/// to `0.1`, which is not in [`SPEED_PRESETS`], so the result is
/// `None`) — as does any in-range rate between presets (`1.25`).
pub fn preset_for_rate(rate: f64) -> Option<&'static SpeedPreset> {
    let clamped = clamp_rate(rate);
    SPEED_PRESETS
        .iter()
        .find(|preset| (clamp_rate(preset.rate) - clamped).abs() < 1e-9)
}

/// Closest preset to `rate`, by absolute rate difference after
/// [`clamp_rate`] (so out-of-range rates resolve to the nearest end
/// preset, and non-finite rates — clamped to `1.0×` — resolve to the
/// `1×` preset).
///
/// Ties choose the **lower** rate: the presets are scanned in
/// ascending order and a later preset replaces the incumbent only on
/// a strictly smaller difference, so an exact midpoint (e.g. `1.25`,
/// equidistant from `1×` and `1.5×`) resolves to the lower preset
/// (`1×`).
pub fn nearest_preset(rate: f64) -> &'static SpeedPreset {
    let clamped = clamp_rate(rate);
    let mut presets = SPEED_PRESETS.iter();
    // SPEED_PRESETS is a non-empty static (8 entries); the expect is
    // unreachable unless that static is edited to be empty.
    let mut best = presets.next().expect("SPEED_PRESETS is non-empty");
    let mut best_diff = (clamp_rate(best.rate) - clamped).abs();
    for preset in presets {
        let diff = (clamp_rate(preset.rate) - clamped).abs();
        if diff < best_diff {
            best = preset;
            best_diff = diff;
        }
    }
    best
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

/// One keyframe of a piecewise-linear speed ramp (pure math, T789).
///
/// `time_sec` is clip-relative timeline time in seconds (`0` at the
/// clip's start offset — callers subtract the clip's timeline start
/// before using it, and map model `SpeedKeyframe`s onto this shape as
/// `{ time_sec: kf.time, rate: kf.speed }`; the model's `easing`
/// string is not represented here because interpolation is defined as
/// linear, see [`rate_at_time`]). `rate` is source seconds per
/// timeline second.
///
/// A raw `SpeedKey` built with a struct literal may be unsanitized
/// (negative/non-finite time, out-of-range rate). [`Self::new`] and
/// [`Self::sanitize`] produce the sanitized form — finite
/// `time_sec >= 0`, `rate` clamped via [`clamp_rate`] — and every
/// public ramp function in this module sanitizes its input slice on
/// the fly, exactly like [`SpeedState::effective_duration`] clamps on
/// the fly without mutating.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpeedKey {
    /// Clip-relative timeline time in seconds; finite and `>= 0` after
    /// sanitizing (`-0.0` is normalized to `0.0`).
    pub time_sec: f64,
    /// Playback rate (source sec per timeline sec); `0.1..=4.0` after
    /// sanitizing.
    pub rate: f64,
}

impl Default for SpeedKey {
    // `time_sec = 0`, `rate = 1.0` (normal speed at the clip start).
    fn default() -> Self {
        Self {
            time_sec: 0.0,
            rate: DEFAULT_RATE,
        }
    }
}

impl SpeedKey {
    /// Create a sanitized key: `rate` clamped via [`clamp_rate`]
    /// (non-finite -> `1.0`, out-of-range -> `0.1..=4.0`); `-0.0` time
    /// normalized to `0.0`.
    ///
    /// Returns `None` iff `time_sec` is negative or non-finite — the
    /// only invalidity a `SpeedKey` can have, since the rate is always
    /// sanitizable by clamping.
    pub fn new(time_sec: f64, rate: f64) -> Option<Self> {
        if time_sec.is_finite() && time_sec >= 0.0 {
            Some(Self {
                time_sec: if time_sec == 0.0 { 0.0 } else { time_sec },
                rate: clamp_rate(rate),
            })
        } else {
            None
        }
    }

    /// Sanitized copy of this key, or `None` if its time is negative
    /// or non-finite (see [`Self::new`]).
    pub fn sanitize(&self) -> Option<Self> {
        Self::new(self.time_sec, self.rate)
    }

    /// Whether this (possibly raw) key survives sanitizing: finite
    /// `time_sec >= 0`. The rate never affects validity (see
    /// [`Self::new`]).
    pub fn is_valid(&self) -> bool {
        self.time_sec.is_finite() && self.time_sec >= 0.0
    }
}

/// Sanitize a slice of ramp keys into a clean ramp: drop keys whose
/// time is negative or non-finite, clamp each remaining rate via
/// [`clamp_rate`], sort ascending by `time_sec`, and dedupe equal
/// times.
///
/// Dedupe semantics (deterministic): when several valid keys share
/// the exact same `time_sec`, the **first** such key in the input
/// slice wins and later duplicates are dropped. This falls out of a
/// stable sort (input order is preserved among equal times) followed
/// by a keep-first dedupe. Times that are merely close but not
/// exactly equal are distinct keys and are both kept.
///
/// Pure: the input slice is not mutated. Empty input (or all-invalid
/// input) yields an empty `Vec`, which the ramp functions treat as
/// the identity ramp (constant `1.0×`).
pub fn sanitize_speed_keys(keys: &[SpeedKey]) -> Vec<SpeedKey> {
    let mut sanitized: Vec<SpeedKey> = keys.iter().filter_map(SpeedKey::sanitize).collect();
    // Times are finite here, so the partial ordering is total; the
    // fallback is unreachable and only keeps the comparator honest.
    sanitized.sort_by(|a, b| {
        a.time_sec.partial_cmp(&b.time_sec).unwrap_or(Ordering::Equal)
    });
    let mut out: Vec<SpeedKey> = Vec::with_capacity(sanitized.len());
    for key in sanitized {
        if matches!(out.last(), Some(prev) if prev.time_sec == key.time_sec) {
            continue; // keep first at this exact time
        }
        out.push(key);
    }
    out
}

/// Playback rate at clip-relative timeline time `t` for a ramp.
///
/// Semantics, on the sanitized ramp (consecutive keys
/// `(t0, r0)`, `(t1, r1)`):
///
/// * empty ramp -> [`DEFAULT_RATE`] (`1.0`) for every `t`;
/// * `t` at or before the first key -> first rate (constant
///   extrapolation, including negative `t` and `-inf`);
/// * `t` at or after the last key -> last rate (constant
///   extrapolation, including `+inf`);
/// * between keys -> **linear** interpolation of the rate. Easing
///   variants are out of scope by definition here; the model
///   `SpeedKeyframe.easing` field is not consulted;
/// * `t = NaN` -> [`DEFAULT_RATE`] (no ordering exists, so fall back
///   to normal speed rather than leaking `NaN` downstream).
///
/// The single-key ramp is therefore constant everywhere (except the
/// `NaN` fallback). The result is always within `0.1..=4.0`.
pub fn rate_at_time(keys: &[SpeedKey], t: f64) -> f64 {
    let sanitized = sanitize_speed_keys(keys);
    rate_at_sorted(&sanitized, t)
}

/// [`rate_at_time`] on an already-sanitized (sorted, deduped,
/// clamped) ramp.
fn rate_at_sorted(keys: &[SpeedKey], t: f64) -> f64 {
    if keys.is_empty() || t.is_nan() {
        return DEFAULT_RATE;
    }
    if t <= keys[0].time_sec {
        return keys[0].rate;
    }
    let last = &keys[keys.len() - 1];
    if t >= last.time_sec {
        return last.rate;
    }
    // First key strictly after t; the segment is `idx - 1 ..= idx`.
    let idx = keys.partition_point(|k| k.time_sec <= t);
    let a = &keys[idx - 1];
    let b = &keys[idx];
    if b.time_sec == a.time_sec {
        // Unreachable on a deduped ramp; defensive only.
        return b.rate;
    }
    let frac = (t - a.time_sec) / (b.time_sec - a.time_sec);
    clamp_rate(a.rate + (b.rate - a.rate) * frac)
}

/// [`sanitize_speed_keys`] with provenance: each surviving key paired
/// with its index in the input slice. Mirrors `sanitize_speed_keys`
/// exactly (drop invalid times, clamp rates, stable-sort by time,
/// keep-first dedupe of exact times), so the key sequence matches
/// that function's output element for element.
fn sanitize_speed_keys_with_original_indices(keys: &[SpeedKey]) -> Vec<(usize, SpeedKey)> {
    let mut sanitized: Vec<(usize, SpeedKey)> = keys
        .iter()
        .enumerate()
        .filter_map(|(index, key)| key.sanitize().map(|sanitized| (index, sanitized)))
        .collect();
    sanitized.sort_by(|a, b| {
        a.1.time_sec
            .partial_cmp(&b.1.time_sec)
            .unwrap_or(Ordering::Equal)
    });
    let mut out: Vec<(usize, SpeedKey)> = Vec::with_capacity(sanitized.len());
    for pair in sanitized {
        if matches!(out.last(), Some(prev) if prev.1.time_sec == pair.1.time_sec) {
            continue; // keep first at this exact time, as sanitize_speed_keys does
        }
        out.push(pair);
    }
    out
}

/// Active-key index in an already-sanitized ramp: the last key with
/// `time_sec <= t`, clamped below to `0` (the extrapolation head
/// before the first key). Empty ramp or `NaN` time -> `None`.
fn active_key_index_in_sanitized(keys: &[SpeedKey], t: f64) -> Option<usize> {
    if keys.is_empty() || t.is_nan() {
        return None;
    }
    Some(keys.partition_point(|key| key.time_sec <= t).saturating_sub(1))
}

/// Index of the active speed-ramp key at clip-relative time `t`
/// (T1933), counted in the **sanitized** key order.
///
/// The returned index refers to the `Vec` produced by
/// [`sanitize_speed_keys`] for the same input slice — *not* to the
/// position in `keys` as passed, unless `keys` is already sanitized
/// (sorted, deduped, valid times). Callers use it as
/// `sanitize_speed_keys(keys)[index]`; because sanitizing is
/// deterministic, sanitizing the identical slice the identical way
/// reproduces the same order. For a position in the original slice
/// use [`active_speed_key_in_original`] instead.
///
/// Segments (matching [`rate_at_time`]'s piecewise-linear reading):
/// sanitized key `i` is active for `t` in `[key_i.time, key_{i+1}.time)`
/// — the linear-interpolation zone starting at key `i` — and the last
/// key is active for `[key_last.time, +inf)`. The index is therefore
/// the last key with `time_sec <= t`, with these documented edges:
///
/// * `t` before the first key (including `-inf`) -> `Some(0)`: the
///   constant-extrapolation head, where `rate_at_time` returns the
///   first key's rate;
/// * empty sanitized ramp (empty input, or every key dropped as
///   invalid) -> `None`;
/// * `t = NaN` -> `None` (no ordering exists, so no key is active —
///   unlike `rate_at_time`, which falls back to the default rate);
/// * `t = +inf` -> `Some(last index)`, the constant tail.
///
/// The keys are sanitized on the fly, exactly like every other ramp
/// helper in this module. Pure: the input slice is not mutated.
pub fn active_speed_key_index_sanitized(keys: &[SpeedKey], time_sec: f64) -> Option<usize> {
    let sanitized = sanitize_speed_keys(keys);
    active_key_index_in_sanitized(&sanitized, time_sec)
}

/// Index of the active speed-ramp key at clip-relative time `t`
/// (T1933): the shorter name for [`active_speed_key_index_sanitized`],
/// with identical semantics — the index counts in
/// [`sanitize_speed_keys`] output order, not in the input slice
/// (unless the input was already sanitized). See that function for
/// the segment definition (`[key_i.time, key_{i+1}.time)`, last key
/// with `time_sec <= t`, `t` before the first key -> `Some(0)`,
/// empty sanitized ramp or `NaN` time -> `None`) and for
/// [`active_speed_key_in_original`] when a position in the caller's
/// own slice is needed.
pub fn active_speed_key_index(keys: &[SpeedKey], time_sec: f64) -> Option<usize> {
    active_speed_key_index_sanitized(keys, time_sec)
}

/// Index of the active speed-ramp key at clip-relative time `time_sec`
/// (T1933) as a position in the **original** `keys` slice.
///
/// Unlike [`active_speed_key_index`], this needs no precondition: the
/// input need not be sanitized or sorted. Provenance is tracked
/// through the same sanitizing [`sanitize_speed_keys`] performs
/// (invalid times dropped, rates clamped, stable sort by time,
/// exact-duplicate times keep-first), and the active sanitized key
/// is mapped back to the original element that produced it. This is
/// deliberately *not* a search for a raw key equal to the sanitized
/// `(time_sec, rate)`: clamping can make a sanitized rate coincidentally
/// equal a different raw key's rate (e.g. raw `99.0` sanitizes to
/// `4.0`, matching a later raw `4.0` duplicate at the same time),
/// where the keep-first winner is the earlier element.
///
/// Segment and edge semantics match [`active_speed_key_index`]:
/// key `i` (in sanitized order) is active for `t` in
/// `[key_i.time, key_{i+1}.time)`; `t` before the first sanitized key
/// -> the original index of that first key (the extrapolation head);
/// an empty sanitized ramp (empty or all-invalid input) -> `None`;
/// `t = NaN` -> `None`. Keys dropped by sanitizing (invalid times,
/// later exact-duplicate times) are never returned. When `keys` is
/// already sanitized, the result agrees with
/// [`active_speed_key_index`].
pub fn active_speed_key_in_original(keys: &[SpeedKey], time_sec: f64) -> Option<usize> {
    if time_sec.is_nan() {
        return None;
    }
    let indexed = sanitize_speed_keys_with_original_indices(keys);
    if indexed.is_empty() {
        return None;
    }
    let active = indexed
        .partition_point(|(_, key)| key.time_sec <= time_sec)
        .saturating_sub(1);
    Some(indexed[active].0)
}

/// One elementary segment of a ramp: the rate is constant on the outer
/// tails (`r_start == r_end`) and linear between `r_start` and
/// `r_end` on interior segments.
#[derive(Clone, Copy, Debug)]
struct RateSegment {
    start: f64,
    end: f64,
    r_start: f64,
    r_end: f64,
}

/// Elementary segments of a sanitized ramp partitioning either the
/// whole real line (`all_reals = true`, used for integration, whose
/// tails extend the end rates to `-inf` / `+inf`) or `[0, +inf)`
/// (`all_reals = false`, used for the inverse, whose duration is
/// measured from the clip start at `0`).
fn rate_segments(keys: &[SpeedKey], all_reals: bool) -> Vec<RateSegment> {
    if keys.is_empty() {
        return vec![RateSegment {
            start: if all_reals { f64::NEG_INFINITY } else { 0.0 },
            end: f64::INFINITY,
            r_start: DEFAULT_RATE,
            r_end: DEFAULT_RATE,
        }];
    }
    let mut segments = Vec::with_capacity(keys.len() + 1);
    let first = &keys[0];
    if all_reals {
        segments.push(RateSegment {
            start: f64::NEG_INFINITY,
            end: first.time_sec,
            r_start: first.rate,
            r_end: first.rate,
        });
    } else if first.time_sec > 0.0 {
        // Constant-rate lead-in: the first key's rate applies from
        // the clip start (`0`) up to the first key.
        segments.push(RateSegment {
            start: 0.0,
            end: first.time_sec,
            r_start: first.rate,
            r_end: first.rate,
        });
    }
    for pair in keys.windows(2) {
        segments.push(RateSegment {
            start: pair[0].time_sec,
            end: pair[1].time_sec,
            r_start: pair[0].rate,
            r_end: pair[1].rate,
        });
    }
    let last = &keys[keys.len() - 1];
    segments.push(RateSegment {
        start: last.time_sec,
        end: f64::INFINITY,
        r_start: last.rate,
        r_end: last.rate,
    });
    segments
}

/// Signed/unsigned integral of the rate over `[lo, hi]` on a
/// sanitized ramp; caller guarantees `lo < hi` and neither bound is
/// `NaN`. Each elementary segment contributes a trapezoid
/// `(r(a) + r(b)) / 2 * (b - a)` over its overlap with `[lo, hi]`
/// (exact for constant and linear pieces). Infinite bounds flow
/// through the constant tails and yield `+/-inf` as the math dictates.
fn integrate_sorted(keys: &[SpeedKey], lo: f64, hi: f64) -> f64 {
    let mut total = 0.0;
    for segment in rate_segments(keys, true) {
        let a = lo.max(segment.start);
        let b = hi.min(segment.end);
        if b <= a {
            continue;
        }
        let ra = rate_at_sorted(keys, a);
        let rb = rate_at_sorted(keys, b);
        total += (ra + rb) * 0.5 * (b - a);
    }
    total
}

/// Source seconds elapsed while timeline time advances from `from`
/// to `to` under a ramp: the **signed** integral
/// `∫[from..to] rate(u) du` of the piecewise-linear rate (see
/// [`rate_at_time`] for the rate's extension outside the keys).
///
/// * `from < to` -> positive elapsed source time; each constant or
///   linear piece contributes its exact trapezoid area, e.g. a
///   constant `2.0×` over 3s of timeline is `6.0` source seconds,
///   and a `1.0 -> 3.0` ramp over 2s is `(1 + 3) / 2 * 2 = 4.0`;
/// * `from > to` -> the negated integral over `[to, from]` (signed
///   integral convention, so swapping the bounds negates the
///   result);
/// * `from == to` -> `0.0`;
/// * either bound `NaN` -> `0.0` (no interval exists);
/// * infinite bounds follow the constant tails: integrating to
///   `+inf` (from a finite start) yields `+inf`, from `-inf` yields
///   `-inf` net, etc.
///
/// An empty ramp integrates as the identity (`rate = 1.0`): the
/// result is simply `to - from` (with the sign/`NaN` rules above).
/// The input keys are sanitized on the fly (see
/// [`sanitize_speed_keys`]).
pub fn integrate_rate(keys: &[SpeedKey], from: f64, to: f64) -> f64 {
    if from.is_nan() || to.is_nan() || from == to {
        return 0.0;
    }
    let sanitized = sanitize_speed_keys(keys);
    if from < to {
        integrate_sorted(&sanitized, from, to)
    } else {
        -integrate_sorted(&sanitized, to, from)
    }
}

/// Offset `u >= 0` within `segment` at which the source time consumed
/// from the segment start reaches `source_span` (assumed finite and
/// `>= 0`, and no more than the segment's total source span).
///
/// Within a segment the rate is `r(u) = r0 + k*u` with
/// `k = (r_end - r_start) / len`, so the consumed source is the
/// quadratic `r0*u + k*u²/2`. Solving `k*u²/2 + r0*u - S = 0` gives
/// `u = (-r0 + sqrt(r0² + 2kS)) / k`; the algebraically equivalent
/// conjugate form `u = 2S / (r0 + sqrt(r0² + 2kS))` is used instead
/// because it has no cancellation for small `k`/`S` and reduces to
/// the linear solution `S / r0` when `k = 0`, so one formula covers
/// constant, ramp-up and ramp-down segments. The discriminant equals
/// the squared rate at `u`, hence is positive for `S` inside the
/// segment (rates are clamped `>= 0.1`); it is still clamped at `0`
/// against rounding, and non-finite slopes (pathologically close
/// keys) or a non-positive denominator fall back to the linear
/// estimate `S / r0`.
fn solve_offset_in_segment(segment: &RateSegment, source_span: f64) -> f64 {
    if source_span.partial_cmp(&0.0) != Some(Ordering::Greater) {
        return 0.0;
    }
    let len = segment.end - segment.start;
    let slope = if len.is_finite() && len > 0.0 {
        (segment.r_end - segment.r_start) / len
    } else {
        0.0
    };
    let r0 = segment.r_start;
    if !slope.is_finite() || !r0.is_finite() {
        return if r0 > 0.0 { source_span / r0 } else { 0.0 };
    }
    let discriminant = r0 * r0 + 2.0 * slope * source_span;
    let denominator = r0 + discriminant.max(0.0).sqrt();
    if denominator > 0.0 && denominator.is_finite() {
        2.0 * source_span / denominator
    } else if r0 > 0.0 {
        source_span / r0
    } else {
        0.0
    }
}

/// Inverse of [`integrate_rate`] from the clip start: the timeline
/// duration `T >= 0` whose ramp consumes exactly `source_span`
/// source seconds, i.e. `integrate_rate(keys, 0, T) == source_span`.
///
/// Method: walk the elementary segments over `[0, +inf)` (constant
/// lead-in at the first key's rate, linear interior pieces, constant
/// tail at the last key's rate), subtracting each full segment's
/// trapezoid source span until the remaining span falls inside a
/// segment, then solve that segment's quadratic analytically (see
/// the conjugate-form solver; no numeric stepping/bisection, so the
/// round trip against [`integrate_rate`] holds to ~1e-12 for
/// ordinary magnitudes, well within the tested `1e-6` tolerance).
/// Existence and uniqueness: sanitized rates are `>= 0.1`, so the
/// integral from `0` is continuous and strictly increasing from `0`
/// to `+inf`.
///
/// Edge cases: `source_span <= 0` or `NaN` -> `0.0`; `+inf` ->
/// `+inf`; empty ramp -> identity (`T = source_span`, rate `1.0`).
/// The input keys are sanitized on the fly.
pub fn timeline_duration_for_source_span(keys: &[SpeedKey], source_span: f64) -> f64 {
    if source_span.is_nan() || source_span <= 0.0 {
        return 0.0;
    }
    if source_span == f64::INFINITY {
        return f64::INFINITY;
    }
    let sanitized = sanitize_speed_keys(keys);
    let mut remaining = source_span;
    let mut last_segment = RateSegment {
        start: 0.0,
        end: f64::INFINITY,
        r_start: DEFAULT_RATE,
        r_end: DEFAULT_RATE,
    };
    for segment in rate_segments(&sanitized, false) {
        last_segment = segment;
        let len = segment.end - segment.start;
        // Trapezoid source span of the whole segment (`+inf` for the
        // constant tail, which therefore always absorbs the rest).
        let segment_span = (segment.r_start + segment.r_end) * 0.5 * len;
        if remaining > segment_span {
            remaining -= segment_span;
            continue;
        }
        let offset = solve_offset_in_segment(&segment, remaining);
        // Guard against rounding nudging the solution just outside
        // the segment at a boundary.
        let offset = offset.clamp(0.0, len);
        return segment.start + offset;
    }
    // Unreachable: the final segment is an infinite constant tail
    // whose span is `+inf > remaining`. Kept as a defensive fallback
    // (extend the last rate) rather than a panic.
    let rate = if last_segment.r_start > 0.0 {
        last_segment.r_start
    } else {
        DEFAULT_RATE
    };
    last_segment.start + remaining / rate
}

/// Source-media time at clip-relative timeline offset `timeline_t`
/// under a ramp, given the source time at the clip start
/// (`clip_start_source`, typically the clip's in-point):
/// `clip_start_source + ∫[0..timeline_t] rate(u) du`.
///
/// `timeline_t` is measured from the clip start (seconds along the
/// clip's timeline occupancy), **not** absolute project time — the
/// caller subtracts the clip's timeline start. Domain handling suits
/// that clip-relative meaning: a negative, `-inf` or `NaN`
/// `timeline_t` is treated as `0` (the clip start), unlike the raw
/// signed [`integrate_rate`]; `+inf` maps to `+inf`. A negative or
/// non-finite `clip_start_source` is treated as `0.0`. An empty ramp
/// is the identity: `clip_start_source + timeline_t`.
pub fn source_time_at_timeline_time(
    keys: &[SpeedKey],
    timeline_t: f64,
    clip_start_source: f64,
) -> f64 {
    let start = if clip_start_source.is_finite() && clip_start_source > 0.0 {
        clip_start_source
    } else {
        0.0
    };
    let t = if timeline_t.is_nan() || timeline_t < 0.0 {
        0.0
    } else {
        timeline_t
    };
    start + integrate_rate(keys, 0.0, t)
}

/// Exact integral of `1 / rate` over a stretch of length `dt` on
/// which the (piecewise-linear) rate runs linearly from `r_lo` to
/// `r_hi`: `dt / r_lo` when the endpoint rates are equal, otherwise
/// `dt * (ln(r_hi) - ln(r_lo)) / (r_hi - r_lo)`. The unequal case is
/// computed in the algebraically equivalent form
/// `dt / r_lo * ln_1p(x) / x` with `x = (r_hi - r_lo) / r_lo`, which
/// keeps full precision for near-equal rates (tiny `x`) where the
/// direct difference of logarithms would cancel. Rates reaching
/// here are sanitized (`0.1..=4.0`), hence positive and finite.
fn reciprocal_rate_integral(r_lo: f64, r_hi: f64, dt: f64) -> f64 {
    if dt.partial_cmp(&0.0) != Some(Ordering::Greater) {
        return 0.0;
    }
    if r_lo == r_hi {
        dt / r_lo
    } else {
        let x = (r_hi - r_lo) / r_lo;
        dt / r_lo * x.ln_1p() / x
    }
}

/// Output (timeline) duration in seconds of `source_duration_sec`
/// seconds of source media played through the speed ramp `keys`
/// (T1885): the integral over the source timeline
/// `∫[0..source] dt / rate(t)`, where `rate(t)` is [`rate_at_time`]
/// on the sanitized ramp (see [`sanitize_speed_keys`]: invalid-time
/// keys dropped, rates clamped to `0.1..=4.0`, sorted, exact
/// duplicate times keep-first).
///
/// Method: the elementary segments of the sanitized ramp over
/// `[0, +inf)` (see `rate_segments(keys, false)` — constant lead-in
/// at the first key's rate, linear interior pieces between keys,
/// constant tail at the last key's rate) are clipped to
/// `[0, source_duration_sec]` and each piece contributes the exact
/// integral of `1 / rate` over it (see
/// `reciprocal_rate_integral`): for a linear rate running
/// `a -> b` over a stretch `dt`, that is
/// `dt * (ln(b) - ln(a)) / (b - a)` when `a != b`, and `dt / a`
/// when `a == b`. No sampling approximation is involved: `1 / rate`
/// is integrated analytically on every linear piece.
/// Corollaries: an empty ramp is the identity (output ==
/// `source_duration_sec`); an all-`1.0` ramp likewise; a constant
/// `2.0×` ramp exactly halves the source duration
/// (`source / 2`), agreeing with [`effective_duration`] at that
/// constant rate.
///
/// Coordinate reading (read before mixing with the other ramp
/// helpers): the integration variable `t` runs over *source*
/// seconds and is plugged straight into [`rate_at_time`], so key
/// times are read here as source-timeline positions. That differs
/// from [`timeline_duration_for_source_span`], which reads the
/// same keys' times as *timeline* positions (the [`SpeedKey`]
/// documentation) and inverts [`integrate_rate`]; the two agree
/// for constant ramps (including empty and identity ramps) but
/// give different values for varying rates. Use this function for
/// the `∫ dt / rate(t)` source-timeline integral as specified
/// here, and `timeline_duration_for_source_span` when the keys
/// are timeline-indexed.
///
/// Degenerate input: a non-positive or non-finite
/// `source_duration_sec` yields `0.0` (mirroring
/// [`effective_duration`]).
pub fn ramp_effective_duration_sec(keys: &[SpeedKey], source_duration_sec: f64) -> f64 {
    if !source_duration_sec.is_finite() || source_duration_sec <= 0.0 {
        return 0.0;
    }
    let sanitized = sanitize_speed_keys(keys);
    let mut total = 0.0;
    for segment in rate_segments(&sanitized, false) {
        let lo = segment.start.max(0.0);
        let hi = segment.end.min(source_duration_sec);
        if hi <= lo {
            continue;
        }
        let r_lo = rate_at_sorted(&sanitized, lo);
        let r_hi = rate_at_sorted(&sanitized, hi);
        total += reciprocal_rate_integral(r_lo, r_hi, hi - lo);
    }
    total
}

/// [`ramp_effective_duration_sec`] formatted as a seconds label
/// (T1885): the value formatted `"{:.2}s"` (two decimals, per the
/// usual rounding), with trailing zeros — and then a trailing
/// decimal point, if one remains — trimmed: `5.0 -> "5s"`,
/// `7.5 -> "7.5s"`, `3.75 -> "3.75s"`, `0.0 -> "0s"`. A degenerate
/// `source_duration_sec` (non-positive or non-finite) therefore
/// labels as `"0s"`.
pub fn ramp_output_duration_label(keys: &[SpeedKey], source_duration_sec: f64) -> String {
    let formatted = format!("{:.2}", ramp_effective_duration_sec(keys, source_duration_sec));
    let trimmed = formatted.trim_end_matches('0').trim_end_matches('.');
    format!("{trimmed}s")
}

/// Number of samples in a speed curve drawn by [`curve_points`]:
/// the polyline has exactly this many points, endpoints included
/// (sample `i` sits at fraction `i / (SPEED_CURVE_SAMPLES - 1)` of
/// the duration).
pub const SPEED_CURVE_SAMPLES: usize = 64;

/// Height (points) of the speed-curve preview allocated by
/// [`render_speed_panel`] under the preset row.
pub const SPEED_CURVE_PREVIEW_HEIGHT: f32 = 56.0;

/// Stroke color of the curve drawn by [`paint_speed_curve`].
pub const SPEED_CURVE_COLOR: egui::Color32 = egui::Color32::from_rgb(0x38, 0xbd, 0xf8);

/// Color of the solid `1×` baseline drawn by [`paint_speed_curve`].
pub const SPEED_CURVE_BASELINE_COLOR: egui::Color32 =
    egui::Color32::from_rgb(0x8a, 0x94, 0xa6);

/// Effective vertical scale maximum for [`curve_points`]: a finite
/// positive `max_rate` is clamped via [`clamp_rate`] (`0.1..=4.0`);
/// a non-finite or non-positive `max_rate` falls back to
/// [`MAX_RATE`] (`4.0`) instead of [`clamp_rate`]'s `1.0` default,
/// which would push every rate above `1×` off the top of the curve.
fn sanitized_curve_max_rate(max_rate: f64) -> f64 {
    if max_rate.is_finite() && max_rate > 0.0 {
        clamp_rate(max_rate)
    } else {
        MAX_RATE
    }
}

/// Sampled speed-curve polyline for drawing (pure, T1065): `rate_at_time`
/// sampled at [`SPEED_CURVE_SAMPLES`] points evenly across
/// `[0, duration_sec]`, endpoints included, mapped into a
/// `width_px` × `height_px` box.
///
/// Mapping (screen coordinates, y down): sample `i` is taken at
/// clip-relative time `t = duration_sec * i / (N - 1)` with
/// `N = ` [`SPEED_CURVE_SAMPLES`], giving
/// `x = t / duration_sec * width_px` (linear in `i`, so the x values
/// are monotonic non-decreasing — strictly increasing for any
/// positive width at ordinary magnitudes) and
/// `y = height_px - (rate_at_time(keys, t) / max) * height_px`,
/// where `max` is `max_rate` sanitized by
/// [`sanitized_curve_max_rate`] (finite positive values clamped via
/// [`clamp_rate`], anything else `4.0`). The first point therefore
/// carries the rate at time `0` — the first (sanitized) key's rate,
/// or `1.0` for an empty ramp — and the last point the rate at
/// `duration_sec`. Rates are clamped to `0.1..=4.0` by
/// [`rate_at_time`], but the y ratio is **not** clamped: passing a
/// `max_rate` below a rate in the ramp legitimately yields negative
/// y values (above the box), which painters should clip.
///
/// Degenerate geometry yields no points: a non-finite or
/// non-positive `duration_sec`, or a non-finite or non-positive
/// `width_px` / `height_px`, returns an empty `Vec`. The keys are
/// sanitized on the fly by [`rate_at_time`], exactly like the other
/// ramp helpers.
pub fn curve_points(
    keys: &[SpeedKey],
    duration_sec: f64,
    width_px: f32,
    height_px: f32,
    max_rate: f64,
) -> Vec<(f32, f32)> {
    if !duration_sec.is_finite()
        || duration_sec <= 0.0
        || !width_px.is_finite()
        || width_px <= 0.0
        || !height_px.is_finite()
        || height_px <= 0.0
    {
        return Vec::new();
    }
    let max_rate = sanitized_curve_max_rate(max_rate);
    let last_index = (SPEED_CURVE_SAMPLES - 1) as f64;
    let mut points = Vec::with_capacity(SPEED_CURVE_SAMPLES);
    for i in 0..SPEED_CURVE_SAMPLES {
        let t = duration_sec * i as f64 / last_index;
        let rate = rate_at_time(keys, t);
        let x = (t / duration_sec * f64::from(width_px)) as f32;
        let y = (f64::from(height_px) - (rate / max_rate) * f64::from(height_px)) as f32;
        points.push((x, y));
    }
    points
}

/// Paint a speed curve (T1065) into the next `size` points of `ui`:
/// the [`curve_points`] polyline for `keys` over `[0, duration_sec]`
/// (scaled to `size`, against a `4×` vertical maximum), on top of a
/// solid thin baseline at the `1×` rate (`y = size.y - size.y / 4`).
///
/// Layout follows the waveform painter in `waveform::render_waveform`:
/// the exact `size` is allocated up front with
/// `ui.allocate_exact_size(size, egui::Sense::hover())` — degenerate
/// sizes (non-finite or non-positive components sanitized to `0`)
/// still allocate (at zero size) and then paint nothing, so the
/// surrounding layout does not collapse or panic. Painting is
/// clipped to the allocated rect, so a key rate above the `4×`
/// maximum (impossible for sanitized keys, but harmless) or a
/// caller-visible curve point outside the box cannot spill.
///
/// Call-site with a real ramp:
///
/// ```ignore
/// speed::paint_speed_curve(
///     ui,
///     &keys,
///     clip_duration_sec,
///     egui::vec2(ui.available_width(), 64.0),
/// );
/// ```
pub fn paint_speed_curve(ui: &mut Ui, keys: &[SpeedKey], duration_sec: f64, size: egui::Vec2) {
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
    // Solid thin baseline at the 1x rate, in the same mapping as
    // `curve_points` (y measured down from the top of the box).
    let baseline_y = rect.bottom()
        - (DEFAULT_RATE / MAX_RATE) as f32 * rect.height();
    painter.line_segment(
        [
            egui::pos2(rect.left(), baseline_y),
            egui::pos2(rect.right(), baseline_y),
        ],
        egui::Stroke::new(1.0, SPEED_CURVE_BASELINE_COLOR),
    );

    let points = curve_points(keys, duration_sec, rect.width(), rect.height(), MAX_RATE);
    for pair in points.windows(2) {
        painter.line_segment(
            [
                rect.min + egui::vec2(pair[0].0, pair[0].1),
                rect.min + egui::vec2(pair[1].0, pair[1].1),
            ],
            egui::Stroke::new(2.0, SPEED_CURVE_COLOR),
        );
    }
}

/// Smallest factor targeted for a single ffmpeg `atempo` instance
/// by the export helpers below.
pub const ATEMPO_MIN_FACTOR: f64 = 0.5;
/// Largest factor targeted for a single ffmpeg `atempo` instance
/// by the export helpers below.
pub const ATEMPO_MAX_FACTOR: f64 = 2.0;

/// Decompose a requested playback `rate` into ffmpeg `atempo`
/// factors, each within `0.5..=2.0` ([`ATEMPO_MIN_FACTOR`] ..=
/// [`ATEMPO_MAX_FACTOR`]), whose product is exactly `rate`
/// (export side, T1217).
///
/// Modern ffmpeg accepts `0.5..100.0` per `atempo` instance, but
/// older builds accept only `0.5..2.0`; decomposing into the
/// conservative range keeps the resulting filter chain valid on
/// both. The decomposition is greedy, in this order:
///
/// * while the remainder is `> 2.0`, push `2.0` and divide the
///   remainder by `2.0`;
/// * while the remainder is `< 0.5`, push `0.5` and divide the
///   remainder by `0.5`;
/// * push the remainder, unless it is exactly `1.0`.
///
/// Omitting a `1.0` remainder changes no product, so the only
/// empty result is for `rate == 1.0`: the empty product is `1.0`,
/// and [`atempo_filter_chain`] maps that case to `anull`. The
/// chunks commute, so their order cannot affect the audio tempo;
/// it is fixed only for determinism (extracted `2.0`/`0.5` factors
/// first, remainder last). E.g. `0.25 -> [0.5, 0.5]`,
/// `4.0 -> [2.0, 2.0]`, `3.0 -> [2.0, 1.5]`, and
/// `100.0 -> [2.0, 2.0, 2.0, 2.0, 2.0, 2.0, 1.5625]`.
///
/// Invalid rates are an `Err`, **never silently clamped**: a
/// non-finite (`NaN`, `±inf`) or non-positive (`<= 0.0`, including
/// `-0.0`) rate is rejected. This deliberately differs from the
/// panel-facing [`clamp_rate`] (`0.1..=4.0`, non-finite -> `1.0`):
/// export must reproduce the requested rate exactly or fail, so
/// e.g. `100.0` (above the UI maximum) decomposes as-is and
/// `0.05` (below the UI minimum) decomposes as-is, while `0.0` or
/// `NaN` do not fall back. Callers who *want* the UI semantics —
/// a sanitized [`SpeedState`] rate already has them — can pass
/// `clamp_rate(rate)` explicitly.
pub fn atempo_decompose(rate: f64) -> Result<Vec<f64>, String> {
    if !rate.is_finite() || rate <= 0.0 {
        return Err(format!("atempo rate must be finite and positive, got {rate}"));
    }
    let mut factors = Vec::new();
    let mut remaining = rate;
    while remaining > ATEMPO_MAX_FACTOR {
        factors.push(ATEMPO_MAX_FACTOR);
        remaining /= ATEMPO_MAX_FACTOR;
    }
    while remaining < ATEMPO_MIN_FACTOR {
        factors.push(ATEMPO_MIN_FACTOR);
        remaining /= ATEMPO_MIN_FACTOR;
    }
    // The remainder is now within `0.5..=2.0` (the loops stop only
    // there; at most one of them can run). A remainder of exactly
    // `1.0` — reached only from `rate == 1.0`, since a divided
    // remainder lands in `(1.0, 2.0]` or `[0.5, 1.0)` — is omitted,
    // giving the empty decomposition of `1.0`.
    if remaining != DEFAULT_RATE {
        factors.push(remaining);
    }
    Ok(factors)
}

/// ffmpeg filter chain applying `rate` as audio tempo, via
/// [`atempo_decompose`] (T1217): the decomposed factors joined as
/// `"atempo=<factor>"` entries separated by commas, e.g.
/// `"atempo=2.0,atempo=1.5"` for `3.0` and
/// `"atempo=0.5,atempo=0.5"` for `0.25`. Factors are formatted
/// with `{:?}` so integer-valued ones keep their decimal
/// (`"2.0"`, not `"2"`). For `rate == 1.0` exactly — the empty
/// decomposition — the bare passthrough `"anull"` is returned
/// instead (callers embedding it in a labelled filtergraph add
/// the `[0:a]…[a]` labels themselves).
///
/// Propagates [`atempo_decompose`]'s `Err` unchanged for a
/// non-finite or non-positive rate; like the decomposition, the
/// chain is never silently clamped to the UI range.
pub fn atempo_filter_chain(rate: f64) -> Result<String, String> {
    let factors = atempo_decompose(rate)?;
    if factors.is_empty() {
        return Ok("anull".to_string());
    }
    Ok(factors
        .iter()
        .map(|factor| format!("atempo={factor:?}"))
        .collect::<Vec<_>>()
        .join(","))
}

/// ffmpeg filter chain applying `rate` with the pitch-correction
/// toggle honoured (T1666, migration 3.4.10 partial).
///
/// `pitch_correction_filter` is the canonical name — deliberately
/// the only one exported (no `pitch_shift_filter_chain` alias), so
/// callers have a single spelling to use:
///
/// * `preserve_pitch == true`: delegates verbatim to
///   [`atempo_filter_chain`] — pitch is preserved by time-stretch,
///   including its decomposition into `0.5..=2.0` factors and the
///   `1.0 -> "anull"` passthrough.
/// * `preserve_pitch == false`: a varispeed resample chain
///   `"asetrate=<48000 * rate>,aresample=48000"`, the shifted rate
///   formatted with `{:?}` exactly like the `atempo` factors (so
///   `2.0 -> "asetrate=96000.0,aresample=48000"`). Interpreting the
///   samples at `48000 * rate` Hz and resampling back to 48000 Hz
///   plays the audio `rate` times faster and shifts pitch by the
///   same factor (`2.0` is an octave up, `0.5` an octave down) —
///   the direction is multiplication by `rate`, *not* `sr / rate`,
///   which would invert the speed change. At `rate == 1.0` this
///   branch still emits the uniform chain
///   `"asetrate=48000.0,aresample=48000"` (a no-op resample) rather
///   than the preserved branch's `"anull"`. The fixed 48000 Hz
///   base/output rate matches the sample rate the mixdown builder
///   pins.
///
/// Invalid rates are an `Err`, never silently clamped — the same
/// rejection as [`atempo_decompose`], with the error naming this
/// function: a non-finite (`NaN`, `±inf`) or non-positive (`<= 0.0`,
/// including `-0.0`) `rate` yields
/// `"pitch_correction rate must be finite and positive, got …"` on
/// either branch, as does a (finite, positive) rate so large that
/// `48000.0 * rate` overflows to a non-finite sample rate. Callers
/// wanting the panel semantics pass a sanitized/clamped rate
/// themselves (see [`clamp_rate`], [`SpeedState::sanitize`]).
///
/// Integration note: callers pass `preserve_pitch` from
/// [`SpeedState::pitch_correction`] (or the model `Clip`'s
/// `pitch_correction` field). The mixdown/export extractor does
/// not yet read `pitch_correction == Some(false)` — wiring this
/// chain into that extraction is an `audio_mixdown` follow-up
/// outside this module.
pub fn pitch_correction_filter(rate: f64, preserve_pitch: bool) -> Result<String, String> {
    if !rate.is_finite() || rate <= 0.0 {
        return Err(format!(
            "pitch_correction rate must be finite and positive, got {rate}"
        ));
    }
    if preserve_pitch {
        return atempo_filter_chain(rate);
    }
    let shifted_sample_rate = 48000.0 * rate;
    if !shifted_sample_rate.is_finite() {
        return Err(format!(
            "pitch_correction rate must be finite and positive, got {rate}"
        ));
    }
    Ok(format!("asetrate={shifted_sample_rate:?},aresample=48000"))
}

/// Sorted, unique interior ramp-key times at which an export
/// splits a clip (T1217): the `time_sec`s of the sanitized keys
/// (see [`sanitize_speed_keys`]) that lie strictly inside
/// `(0, duration_sec)`.
///
/// Sanitizing drops keys with negative/non-finite times, sorts
/// ascending, and dedupes exact duplicate times, so the result is
/// sorted with no repeats; `-0.0` normalizes to `0.0` and is then
/// excluded as the clip start. Keys at exactly `0.0` or
/// `duration_sec`, and keys beyond the clip, are not boundaries —
/// segments already start/end there. Together with the endpoints
/// `0` and `duration_sec` (which this function does not return),
/// the boundaries partition `[0, duration_sec]` into the spans an
/// export renders separately. Rates do not affect the result
/// beyond sanitizing (a key's time counts even if its rate needed
/// clamping or fell back to `1.0`).
///
/// A non-finite or non-positive `duration_sec` yields an empty
/// `Vec`: no finite interior exists to split at.
pub fn segment_boundaries(keys: &[SpeedKey], duration_sec: f64) -> Vec<f64> {
    if !duration_sec.is_finite() || duration_sec <= 0.0 {
        return Vec::new();
    }
    sanitize_speed_keys(keys)
        .into_iter()
        .map(|key| key.time_sec)
        .filter(|t| *t > 0.0 && *t < duration_sec)
        .collect()
}

/// Whether a constant playback `rate` is exportable as-is, with no
/// speed handling (T1775): `rate` is finite and within `1e-9` of
/// normal speed (`1.0`), i.e.
/// `rate.is_finite() && (rate - 1.0).abs() < 1e-9` (the same epsilon
/// as [`preset_for_rate`] / [`SpeedState::is_preset`]).
///
/// Unlike the panel-facing [`clamp_rate`], the rate is **not**
/// clamped or defaulted first: non-finite rates (`NaN`, `±inf`),
/// which `clamp_rate` maps to `1.0`, are `false` here, as is every
/// finite rate `1e-9` or more away from `1.0` (`2.0`, `0.5`, `0.0`,
/// `99.0`, …). Callers holding a sanitized rate pass it as-is.
pub fn constant_rate_exportable(rate: f64) -> bool {
    rate.is_finite() && (rate - 1.0).abs() < 1e-9
}

/// Why a speed ramp cannot be exported yet (T1775): one message per
/// blocking ramp key, in ascending key-time order.
///
/// The keys are sanitized first via [`sanitize_speed_keys`] —
/// keys with negative/non-finite times are dropped, rates are
/// clamped via [`clamp_rate`] (so a `NaN` rate becomes `1.0` and
/// never blocks, while `99.0` becomes `4.0` and blocks as rate
/// `4`), times are sorted, and exact duplicate times keep the
/// first key. A sanitized key is a blocker iff its time lies
/// within `[0, duration_sec]` (sanitized times are already
/// `>= 0`, so the range test is `time_sec <= duration_sec`) and
/// its sanitized rate is not exportable as constant normal speed
/// ([`constant_rate_exportable`] is false; a rate within `1e-9`
/// of `1.0` does not block). Each blocker is formatted exactly as
/// `"speed ramp not exportable yet: key at {t}s rate {r}"` with
/// `{t}` / `{r}` the sanitized time/rate in `Display` form (e.g.
/// `"speed ramp not exportable yet: key at 2.5s rate 0.5"`).
///
/// This pairs with the extractor's cuts-only rejection of
/// speed-`!= 1` clips (T1411): until ramped-speed export lands,
/// any in-range non-`1.0` key would change the clip's timing in a
/// way export cannot yet render. An empty ramp (including one
/// whose keys are all dropped by sanitizing), or one whose
/// in-range sanitized keys are all `1.0`, yields an empty `Vec`:
/// the constant-rate (`1.0`) path exports it unchanged.
///
/// Duration is the inclusive interval endpoint here — unlike
/// [`segment_boundaries`], whose endpoints are existing segment
/// edges, a key at exactly `duration_sec` blocks and a key beyond
/// it is ignored. Degenerate durations follow plain interval
/// semantics: `0.0` contains only a key at `0.0`, `+inf` contains
/// every sanitized key, and `NaN` or a negative duration contains
/// no key time, so it yields an empty `Vec`.
pub fn ramp_export_blockers(keys: &[SpeedKey], duration_sec: f64) -> Vec<String> {
    sanitize_speed_keys(keys)
        .into_iter()
        .filter(|key| key.time_sec <= duration_sec && !constant_rate_exportable(key.rate))
        .map(|key| {
            let t = key.time_sec;
            let r = key.rate;
            format!("speed ramp not exportable yet: key at {t}s rate {r}")
        })
        .collect()
}

/// Playback speed settings for one clip.
///
/// `rate` is expected to stay within `0.1..=4.0`; call [`Self::sanitize`]
/// after any untrusted edit (the panel does this before and after its
/// widgets run, and [`Self::effective_duration`] clamps on the fly
/// without mutating). [`Self::default`] is normal forward playback:
/// `1.0×`, not reversed, pitch-corrected, with no ramp keys.
///
/// The state is `Clone` but no longer `Copy` (T2429): [`Self::keyframes`]
/// is a `Vec`, so a plain assignment of a `SpeedState` moves it —
/// holders that previously copied the state (the app's speed
/// write-back snapshot) must `.clone()` it instead.
#[derive(Clone, Debug, PartialEq)]
pub struct SpeedState {
    /// Playback rate multiplier, `0.1..=4.0` after sanitising
    /// (`1.0` = normal speed; above `1.0` is faster/shorter). With a
    /// non-empty [`Self::keyframes`] ramp this is the clip's base
    /// (constant-rate) speed; the ramp keys govern playback-rate
    /// variation over time (see [`rate_at_time`]).
    pub rate: f64,
    /// Play backwards. Direction only — does not change the effective
    /// duration produced by [`Self::effective_duration`].
    pub reverse: bool,
    /// Keep audio pitch natural when the rate differs from `1.0×`
    /// (time-stretch instead of resample). Defaults to `true`.
    /// Named for the model `Clip.pitch_correction` field: `true`
    /// selects the pitch-preserving `atempo` chain and `false` the
    /// pitch-shifting `asetrate`/`aresample` chain in
    /// [`pitch_correction_filter`].
    pub pitch_correction: bool,
    /// Speed-ramp keys (T2429): clip-relative piecewise-linear rate
    /// keys ([`SpeedKey`], this module's spelling of the model
    /// `SpeedKeyframe`'s `time`/`speed` pair — the model's `id` /
    /// `easing` / `extra` are mapped positionally by the inspector
    /// seed/write-back helpers, not held here). Empty (the default)
    /// means no ramp: the constant [`Self::rate`] applies. After
    /// [`Self::sanitize`] the keys are sanitized via
    /// [`sanitize_speed_keys`] (invalid times dropped, rates clamped
    /// to `0.1..=4.0`, sorted ascending, exact duplicate times
    /// keep-first); edit them via [`add_speed_key`] /
    /// [`delete_speed_key`] or the panel's "Speed ramp" section.
    pub keyframes: Vec<SpeedKey>,
}

impl Default for SpeedState {
    fn default() -> Self {
        Self {
            rate: DEFAULT_RATE,
            reverse: false,
            pitch_correction: true,
            keyframes: Vec::new(),
        }
    }
}

impl SpeedState {
    /// Create a state, clamping `rate` into `0.1..=4.0` (non-finite
    /// falls back to [`DEFAULT_RATE`]); the toggles are taken as given
    /// and the ramp starts empty (assign [`Self::keyframes`] after
    /// construction to seed a ramp — the signature is unchanged from
    /// before ramp keys existed, so existing `::new` call sites keep
    /// compiling). For the neutral state use [`Self::default`].
    pub fn new(rate: f64, reverse: bool, pitch_correction: bool) -> Self {
        Self {
            rate: clamp_rate(rate),
            reverse,
            pitch_correction,
            keyframes: Vec::new(),
        }
    }

    /// Create a forward, pitch-corrected state at `rate` (clamped via
    /// [`Self::new`]), with no ramp keys.
    pub fn with_rate(rate: f64) -> Self {
        Self::new(rate, false, true)
    }

    /// Clamp `rate` into `0.1..=4.0` in place (non-finite -> `1.0`)
    /// and sanitize the ramp keys in place via [`sanitize_speed_keys`]
    /// (invalid times dropped, rates clamped, sorted ascending,
    /// exact duplicate times keep-first);
    /// `reverse`/`pitch_correction` are left untouched.
    pub fn sanitize(&mut self) {
        self.rate = clamp_rate(self.rate);
        self.keyframes = sanitize_speed_keys(&self.keyframes);
    }

    /// Restore the defaults: `1.0×`, forward, pitch-corrected, and
    /// no ramp keys.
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
    /// `reverse`, `pitch_correction` and any ramp [`Self::keyframes`]
    /// do not affect the result — this stays the constant-rate
    /// duration; ramped durations use
    /// [`ramp_effective_duration_sec`] over the keys.
    pub fn effective_duration(&self, source_duration_sec: f64) -> f64 {
        effective_duration(source_duration_sec, self.rate)
    }
}

/// Suggested time for a newly added ramp key (T2429): one second past
/// the last sanitized key's time — so repeated adds step forward one
/// key per second — or `0.0` (the clip start) when the ramp is empty
/// or every stored key is invalid.
///
/// The keys are sanitized first (see [`sanitize_speed_keys`]), so an
/// unsorted or partly-invalid stored ramp still suggests past its
/// last *valid* key. Pure: neither the slice nor any state is mutated.
pub fn next_speed_key_time(keys: &[SpeedKey]) -> f64 {
    match sanitize_speed_keys(keys).last() {
        Some(last) => last.time_sec + 1.0,
        None => 0.0,
    }
}

/// Add a ramp key at (`time_sec`, `rate`) to `state` (T2429; pure
/// state edit, no egui): the key is built with [`SpeedKey::new`] —
/// `rate` clamped via [`clamp_rate`] (non-finite -> `1.0×`,
/// out-of-range -> `0.1..=4.0`) — appended, and the whole ramp is
/// then sanitized in place via [`sanitize_speed_keys`] (sorted
/// ascending, invalid times dropped, exact duplicate times
/// keep-first), which also normalizes any previously stored raw keys.
///
/// Returns `true` iff the key was accepted and inserted before
/// sanitizing. Two consequences are pinned by tests:
///
/// * an invalid time (negative or non-finite) returns `false` and
///   leaves `state` completely untouched — not even sanitized;
/// * adding a key at a time that already has one returns `true`,
///   but the newcomer is appended last, so the stable sort +
///   keep-first dedupe keeps the *existing* key and drops the new
///   one at that exact time. Edit the existing row's rate instead
///   of re-adding.
///
/// `rate`/`reverse`/`pitch_correction` are never touched.
pub fn add_speed_key(state: &mut SpeedState, time_sec: f64, rate: f64) -> bool {
    let Some(key) = SpeedKey::new(time_sec, rate) else {
        return false;
    };
    state.keyframes.push(key);
    state.keyframes = sanitize_speed_keys(&state.keyframes);
    true
}

/// Delete the ramp key at `index` from `state` (T2429; pure state
/// edit, no egui): the key is removed and the remainder sanitized in
/// place via [`sanitize_speed_keys`], so the stored ramp stays sorted
/// and clamped afterwards.
///
/// `index` is a position in the **stored** `state.keyframes` vec as
/// passed. The panel sanitizes the state before rendering its rows,
/// so during a panel render the row index and the stored index
/// coincide; a caller holding a raw, unsanitized vec gets raw-index
/// deletion followed by sanitizing of whatever remains.
///
/// Returns `true` iff a key was removed. An out-of-range `index`
/// (`index >= state.keyframes.len()`, including any index into an
/// empty ramp) returns `false` and leaves `state` completely
/// untouched. `rate`/`reverse`/`pitch_correction` are never touched.
pub fn delete_speed_key(state: &mut SpeedState, index: usize) -> bool {
    if index >= state.keyframes.len() {
        return false;
    }
    state.keyframes.remove(index);
    state.keyframes = sanitize_speed_keys(&state.keyframes);
    true
}

/// egui temp-data id of the speed-ramp panel's new-key draft time
/// (T2429): the stateless panel signature `(ui, state)` has nowhere
/// else to keep a half-typed draft across frames, so the draft lives
/// in session-only temp data (the `settings.rs` tab pattern). It is
/// *not* part of [`SpeedState`], so drafting never dirties the clip —
/// only the Add button's [`add_speed_key`] does.
const SPEED_RAMP_NEW_TIME_TEMP_ID: &str = "openeditor.speed_ramp.new_key_time";

/// egui temp-data id of the speed-ramp panel's new-key draft rate
/// (T2429); see [`SPEED_RAMP_NEW_TIME_TEMP_ID`].
const SPEED_RAMP_NEW_RATE_TEMP_ID: &str = "openeditor.speed_ramp.new_key_rate";

/// Render the speed controls into an existing `ui`: a rate slider
/// (`0.1..=4.0`, value shown), one button per entry of
/// [`SPEED_PRESETS`] (its `label` shown, highlighted while its rate
/// is active, applied after the preset row on click), a speed-curve
/// preview (the ramp keys when the ramp is non-empty, otherwise the
/// current constant rate as a one-key ramp), a "Speed ramp" section
/// (T2429: one row per key — time and rate `DragValue`s plus a Delete
/// button — and a manual new-key time/rate draft with an Add key
/// button), Reverse and Pitch correction checkboxes, and a Reset
/// button restoring the defaults (which also clears the ramp).
///
/// Mutates `state` in place (state only, no side effects); the rate
/// and ramp keys are sanitized before and after the widgets run, so
/// time edits re-sort the rows for the next frame and out-of-range
/// rates cannot survive a render.
///
/// Honest scope: this signature carries no playhead and no clip
/// duration, so there is no "add key at playhead" and the preview
/// keeps its arbitrary `1s` normalization (keys past `1s` sit in the
/// constant tail of the preview). The new-key draft defaults to
/// [`next_speed_key_time`] at the state's clamped rate and, after
/// a successful add, advances to the next suggested time; it is kept
/// in egui temp data (see [`SPEED_RAMP_NEW_TIME_TEMP_ID`]), is clamped
/// defensively on every read, and resets when temp data is dropped.
/// Persisting `state.keyframes` to/from a model clip is the caller's
/// seed/write-back job (see the module docs), not done here.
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
    // The active preset (for highlighting), resolved before the row
    // so no borrow of `state` is held across it; the click is
    // likewise deferred until after the row (the same pattern as
    // `effects::render_effects_panel`).
    let active_label: Option<&'static str> =
        preset_for_rate(state.rate).map(|preset| preset.label);
    let mut clicked: Option<&'static SpeedPreset> = None;
    ui.horizontal_wrapped(|ui| {
        for preset in SPEED_PRESETS {
            if ui
                .selectable_label(active_label == Some(preset.label), preset.label)
                .clicked()
                && clicked.is_none()
            {
                clicked = Some(preset);
            }
        }
    });
    if let Some(preset) = clicked {
        state.set_rate(preset.rate);
    }

    // Speed-curve preview (T1065, ramp-aware T2429): a non-empty
    // ramp previews its own keys; an empty ramp previews the single
    // constant rate as a one-key ramp. Either way the arbitrary 1s
    // duration normalizes away (a flat line at the current rate for
    // the constant case) and keys past 1s sit in the preview's
    // constant tail — the panel has no clip duration of its own.
    // Callers holding a clip duration call `paint_speed_curve` with
    // their keys and duration directly (see its docs).
    ui.label("Speed curve");
    let preview_keys: Vec<SpeedKey> = if state.keyframes.is_empty() {
        vec![SpeedKey {
            time_sec: 0.0,
            rate: state.rate,
        }]
    } else {
        state.keyframes.clone()
    };
    paint_speed_curve(
        ui,
        &preview_keys,
        1.0,
        egui::vec2(ui.available_width(), SPEED_CURVE_PREVIEW_HEIGHT),
    );

    // Speed-ramp editing (T2429): one row per key (time + rate
    // DragValues, Delete deferred until after the rows render so
    // remaining rows do not shift mid-frame — the mixer automation
    // lane pattern), then a manual new-key draft (time + rate
    // DragValues + Add key). Row rates clamp in-widget via the
    // DragValue range and again in the sanitize after the widgets.
    ui.label("Speed ramp");
    if state.keyframes.is_empty() {
        ui.label("No ramp keys — constant rate applies.");
    }
    let mut delete_index: Option<usize> = None;
    for index in 0..state.keyframes.len() {
        ui.horizontal(|ui| {
            ui.label(format!("#{}", index + 1));
            ui.add(
                DragValue::new(&mut state.keyframes[index].time_sec)
                    .speed(0.1)
                    .suffix("s")
                    .range(0.0..=f64::MAX),
            );
            ui.add(
                DragValue::new(&mut state.keyframes[index].rate)
                    .speed(0.05)
                    .suffix("×")
                    .range(MIN_RATE..=MAX_RATE),
            );
            if ui.button("Delete").clicked() {
                delete_index = Some(index);
            }
        });
    }
    if let Some(index) = delete_index {
        delete_speed_key(state, index);
    }

    // New-key draft from egui temp data, clamped defensively on read
    // (a raw temp written by other code cannot seed an invalid key:
    // a negative/non-finite time falls back to the suggested time,
    // the rate goes through `clamp_rate`). The temps are written
    // back every frame so drags/edits survive across frames.
    let mut new_time = ui
        .ctx()
        .data(|data| {
            data.get_temp::<f64>(egui::Id::new(SPEED_RAMP_NEW_TIME_TEMP_ID))
        })
        .filter(|time| time.is_finite() && *time >= 0.0)
        .unwrap_or_else(|| next_speed_key_time(&state.keyframes));
    let mut new_rate = clamp_rate(
        ui.ctx()
            .data(|data| data.get_temp::<f64>(egui::Id::new(SPEED_RAMP_NEW_RATE_TEMP_ID)))
            .unwrap_or(state.rate),
    );
    let mut add_clicked = false;
    ui.horizontal(|ui| {
        ui.label("New key");
        ui.add(
            DragValue::new(&mut new_time)
                .speed(0.1)
                .suffix("s")
                .range(0.0..=f64::MAX),
        );
        ui.add(
            DragValue::new(&mut new_rate)
                .speed(0.05)
                .suffix("×")
                .range(MIN_RATE..=MAX_RATE),
        );
        if ui.button("Add key").clicked() {
            add_clicked = true;
        }
    });
    if add_clicked && add_speed_key(state, new_time, new_rate) {
        // Advance the draft to the next suggested slot so repeated
        // adds step forward without re-dragging the time.
        new_time = next_speed_key_time(&state.keyframes);
    }
    ui.ctx().data_mut(|data| {
        data.insert_temp(egui::Id::new(SPEED_RAMP_NEW_TIME_TEMP_ID), new_time);
        data.insert_temp(egui::Id::new(SPEED_RAMP_NEW_RATE_TEMP_ID), new_rate);
    });

    ui.checkbox(&mut state.reverse, "Reverse");
    ui.checkbox(&mut state.pitch_correction, "Pitch correction");

    ui.add_space(4.0);
    if ui.button("Reset").clicked() {
        state.reset();
    }

    state.sanitize();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(rate: f64, reverse: bool, pitch_correction: bool) -> SpeedState {
        SpeedState {
            rate,
            reverse,
            pitch_correction,
            keyframes: Vec::new(),
        }
    }

    /// State with the given (raw, possibly unsanitized) ramp keys.
    fn state_with_keys(
        rate: f64,
        reverse: bool,
        pitch_correction: bool,
        keyframes: Vec<SpeedKey>,
    ) -> SpeedState {
        SpeedState {
            rate,
            reverse,
            pitch_correction,
            keyframes,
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
    fn defaults_are_normal_speed_forward_and_pitch_correction() {
        let s = SpeedState::default();
        assert_eq!(s.rate, 1.0);
        assert_eq!(s.rate, DEFAULT_RATE);
        assert!(!s.reverse);
        assert!(s.pitch_correction);
        assert!(s.keyframes.is_empty(), "default has no ramp keys (T2429)");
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
            assert!(!s.pitch_correction, "pitch_correction {bad}");
            assert_eq!(clamp_rate(bad), DEFAULT_RATE, "clamp {bad}");
        }
    }

    // --- state ramp keys (T2429) -------------------------------------------

    #[test]
    fn keyframes_default_empty_new_with_rate_empty_and_reset_clears() {
        assert!(SpeedState::default().keyframes.is_empty());
        assert!(SpeedState::new(2.0, true, false).keyframes.is_empty());
        assert!(SpeedState::with_rate(0.5).keyframes.is_empty());
        // `new` still equals the literal-built test state (empty ramp).
        assert_eq!(SpeedState::new(2.0, true, false), state(2.0, true, false));

        let mut s = state_with_keys(0.25, true, false, vec![sk(0.0, 1.0), sk(2.0, 3.0)]);
        s.reset();
        assert_eq!(s, SpeedState::default(), "reset clears ramp keys too");
        assert!(s.keyframes.is_empty());
    }

    #[test]
    fn sanitize_also_sanitizes_keyframes_and_keeps_other_fields() {
        let mut s = state_with_keys(
            99.0,
            true,
            false,
            vec![
                sk(2.0, 2.0),
                sk(0.0, 1.0),
                sk(1.0, 0.5),
                sk(1.0, 3.0), // duplicate time: first (0.5) wins
                sk(f64::NAN, 2.0),
                sk(-1.0, 2.0),
                sk(3.0, 99.0),     // rate clamps to MAX_RATE
                sk(4.0, f64::NAN), // rate falls back to DEFAULT_RATE
            ],
        );
        s.sanitize();
        assert_eq!(s.rate, MAX_RATE);
        assert!(s.reverse && !s.pitch_correction, "toggles untouched");
        assert_eq!(
            s.keyframes,
            vec![
                sk(0.0, 1.0),
                sk(1.0, 0.5),
                sk(2.0, 2.0),
                sk(3.0, MAX_RATE),
                sk(4.0, DEFAULT_RATE),
            ]
        );
        // Sanitizing an already-clean state is a fixed point.
        let clean = s.clone();
        s.sanitize();
        assert_eq!(s, clean);
    }

    #[test]
    fn add_speed_key_table_inserts_sorts_clamps_and_dedupes() {
        // (initial keys, time, rate, expected return, expected keys)
        let cases: Vec<(Vec<SpeedKey>, f64, f64, bool, Vec<SpeedKey>)> = vec![
            // Into an empty ramp.
            (vec![], 0.0, 1.0, true, vec![sk(0.0, 1.0)]),
            (vec![], 1.5, 2.0, true, vec![sk(1.5, 2.0)]),
            // Rate clamped via clamp_rate (SpeedKey::new).
            (vec![], 2.0, 99.0, true, vec![sk(2.0, MAX_RATE)]),
            (vec![], 2.0, 0.0, true, vec![sk(2.0, MIN_RATE)]),
            (vec![], 2.0, f64::NAN, true, vec![sk(2.0, DEFAULT_RATE)]),
            // Inserted out of order -> stored sorted ascending.
            (
                vec![sk(2.0, 2.0)],
                0.0,
                0.5,
                true,
                vec![sk(0.0, 0.5), sk(2.0, 2.0)],
            ),
            (
                vec![sk(0.0, 1.0), sk(4.0, 0.5)],
                2.0,
                3.0,
                true,
                vec![sk(0.0, 1.0), sk(2.0, 3.0), sk(4.0, 0.5)],
            ),
            // -0.0 time normalizes to +0.0.
            (vec![], -0.0, 2.0, true, vec![sk(0.0, 2.0)]),
            // Duplicate time: accepted (true) but the existing
            // keep-first key wins; the newcomer is dropped.
            (
                vec![sk(1.0, 0.5)],
                1.0,
                3.0,
                true,
                vec![sk(1.0, 0.5)],
            ),
            // A successful add also sanitizes previously raw keys
            // (invalid dropped, rates clamped, sorted).
            (
                vec![sk(2.0, 99.0), sk(-1.0, 2.0), sk(f64::NAN, 1.0)],
                0.0,
                1.0,
                true,
                vec![sk(0.0, 1.0), sk(2.0, MAX_RATE)],
            ),
            // Invalid times: rejected, state untouched.
            (vec![sk(1.0, 2.0)], -1.0, 3.0, false, vec![sk(1.0, 2.0)]),
            (vec![sk(1.0, 2.0)], f64::NAN, 3.0, false, vec![sk(1.0, 2.0)]),
            (
                vec![sk(1.0, 2.0)],
                f64::INFINITY,
                3.0,
                false,
                vec![sk(1.0, 2.0)],
            ),
            (
                vec![sk(1.0, 2.0)],
                f64::NEG_INFINITY,
                3.0,
                false,
                vec![sk(1.0, 2.0)],
            ),
            (vec![], -0.5, 1.0, false, vec![]),
        ];
        for (initial, time, rate, expected_ok, expected_keys) in cases {
            let mut s = state_with_keys(1.75, true, false, initial);
            assert_eq!(
                add_speed_key(&mut s, time, rate),
                expected_ok,
                "add ({time}, {rate})"
            );
            assert_eq!(s.keyframes, expected_keys, "add ({time}, {rate})");
            // Base fields are never touched by ramp edits.
            assert_eq!(s.rate, 1.75);
            assert!(s.reverse && !s.pitch_correction);
        }
        // Rejected add leaves even a raw stored ramp unsanitized.
        let mut s = state_with_keys(1.0, false, true, vec![sk(2.0, 99.0), sk(-1.0, 1.0)]);
        assert!(!add_speed_key(&mut s, f64::NAN, 1.0));
        assert_eq!(s.keyframes, vec![sk(2.0, 99.0), sk(-1.0, 1.0)]);
    }

    #[test]
    fn delete_speed_key_table_removes_and_rejects_out_of_range() {
        // (initial keys, index, expected return, expected keys)
        let cases: Vec<(Vec<SpeedKey>, usize, bool, Vec<SpeedKey>)> = vec![
            // Only key -> empty ramp (constant rate applies again).
            (vec![sk(1.0, 2.0)], 0, true, vec![]),
            // First / middle / last of three.
            (
                vec![sk(0.0, 1.0), sk(2.0, 2.0), sk(4.0, 0.5)],
                0,
                true,
                vec![sk(2.0, 2.0), sk(4.0, 0.5)],
            ),
            (
                vec![sk(0.0, 1.0), sk(2.0, 2.0), sk(4.0, 0.5)],
                1,
                true,
                vec![sk(0.0, 1.0), sk(4.0, 0.5)],
            ),
            (
                vec![sk(0.0, 1.0), sk(2.0, 2.0), sk(4.0, 0.5)],
                2,
                true,
                vec![sk(0.0, 1.0), sk(2.0, 2.0)],
            ),
            // Index is into the stored vec; the remainder is
            // sanitized after removal (raw (2, 99) removed here,
            // the invalid (-1, 5) then drops and (0, 1) remains).
            (
                vec![sk(2.0, 99.0), sk(0.0, 1.0), sk(-1.0, 5.0)],
                0,
                true,
                vec![sk(0.0, 1.0)],
            ),
            // Out of range (== len, far beyond, empty ramp): no-op.
            (vec![sk(0.0, 1.0)], 1, false, vec![sk(0.0, 1.0)]),
            (vec![sk(0.0, 1.0)], 99, false, vec![sk(0.0, 1.0)]),
            (vec![], 0, false, vec![]),
            (vec![], 3, false, vec![]),
        ];
        for (initial, index, expected_ok, expected_keys) in cases {
            let mut s = state_with_keys(0.5, false, true, initial);
            assert_eq!(delete_speed_key(&mut s, index), expected_ok, "delete {index}");
            assert_eq!(s.keyframes, expected_keys, "delete {index}");
            assert_eq!(s.rate, 0.5, "base fields untouched by delete {index}");
            assert!(!s.reverse && s.pitch_correction);
        }
        // Sequential deletes walk the ramp down to empty.
        let mut s = state_with_keys(
            1.0,
            false,
            true,
            vec![sk(0.0, 1.0), sk(1.0, 2.0), sk(2.0, 3.0)],
        );
        assert!(delete_speed_key(&mut s, 1));
        assert_eq!(s.keyframes, vec![sk(0.0, 1.0), sk(2.0, 3.0)]);
        assert!(delete_speed_key(&mut s, 0));
        assert!(delete_speed_key(&mut s, 0));
        assert!(s.keyframes.is_empty());
        assert!(!delete_speed_key(&mut s, 0), "empty ramp: nothing to delete");
    }

    #[test]
    fn next_speed_key_time_is_last_valid_key_plus_one_or_zero() {
        assert_eq!(next_speed_key_time(&[]), 0.0);
        assert_eq!(next_speed_key_time(&[sk(0.0, 1.0)]), 1.0);
        assert_eq!(next_speed_key_time(&[sk(2.5, 2.0)]), 3.5);
        // Unsorted input suggests past the last *sanitized* key.
        assert_eq!(next_speed_key_time(&[sk(5.0, 1.0), sk(1.0, 2.0)]), 6.0);
        // All-invalid input sanitizes to empty -> clip start.
        assert_eq!(
            next_speed_key_time(&[sk(-1.0, 1.0), sk(f64::NAN, 2.0)]),
            0.0
        );
        // Rates (valid or clamped) do not affect the suggestion.
        assert_eq!(next_speed_key_time(&[sk(1.0, 99.0), sk(3.0, f64::NAN)]), 4.0);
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
        assert!(!s.reverse && s.pitch_correction, "toggles untouched");
    }

    #[test]
    fn reset_restores_defaults_including_pitch_correction() {
        let mut s = state(0.25, true, false);
        s.reset();
        assert_eq!(s, SpeedState::default());
        assert!(s.pitch_correction);
    }

    #[test]
    fn pitch_correction_defaults_true_and_toggles_survive_sanitize() {
        // Default constructors are pitch-corrected; `new` keeps an
        // explicit opt-out.
        assert!(SpeedState::default().pitch_correction);
        assert!(SpeedState::with_rate(2.0).pitch_correction);
        assert!(!SpeedState::new(2.0, false, false).pitch_correction);

        // The panel checkbox writes the field directly; sanitize
        // (before/after the widgets) must preserve either value.
        let mut s = SpeedState::with_rate(2.0);
        s.pitch_correction = false;
        s.sanitize();
        assert!(!s.pitch_correction);
        s.pitch_correction = true;
        s.sanitize();
        assert!(s.pitch_correction);
        assert_eq!(s.rate, 2.0);

        // The field selects the chain branch for the state's rate.
        s.pitch_correction = false;
        assert_eq!(
            pitch_correction_filter(s.rate, s.pitch_correction),
            Ok("asetrate=96000.0,aresample=48000".to_string())
        );
        s.pitch_correction = true;
        assert_eq!(
            pitch_correction_filter(s.rate, s.pitch_correction),
            Ok("atempo=2.0".to_string())
        );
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

    // --- labelled presets (T890) -----------------------------------------

    #[test]
    fn speed_presets_are_labelled_rates_within_bounds_ascending() {
        let expected = [
            ("0.25×", 0.25),
            ("0.5×", 0.5),
            ("0.75×", 0.75),
            ("1×", 1.0),
            ("1.5×", 1.5),
            ("2×", 2.0),
            ("3×", 3.0),
            ("4×", 4.0),
        ];
        assert_eq!(SPEED_PRESETS.len(), expected.len());
        assert_eq!(SPEED_PRESETS.len(), 8);
        for (preset, &(label, rate)) in SPEED_PRESETS.iter().zip(&expected) {
            assert_eq!(preset.label, label);
            assert_eq!(preset.rate, rate);
            // Labels carry the `×` multiplication sign (U+00D7) used
            // by the slider formatter and the timeline speed badge.
            assert!(preset.label.ends_with('\u{00d7}'), "label {}", preset.label);
            assert!(
                (MIN_RATE..=MAX_RATE).contains(&preset.rate),
                "preset {} within clamp bounds",
                preset.rate
            );
            assert_eq!(clamp_rate(preset.rate), preset.rate, "preset {preset:?}");
        }
        for pair in SPEED_PRESETS.windows(2) {
            assert!(pair[0].rate < pair[1].rate, "presets ascending: {SPEED_PRESETS:?}");
        }
        assert!(SPEED_PRESETS.iter().any(|preset| preset.rate == DEFAULT_RATE));
        // The legacy bare PRESETS list is preserved unchanged and is
        // fully covered by the labelled catalogue.
        assert_eq!(PRESETS, [0.25, 0.5, 1.0, 1.5, 2.0, 4.0]);
        for rate in PRESETS {
            assert!(
                SPEED_PRESETS.iter().any(|preset| preset.rate == rate),
                "legacy preset {rate} covered by SPEED_PRESETS"
            );
        }
    }

    #[test]
    fn preset_for_rate_exact_match_after_clamping() {
        for preset in SPEED_PRESETS {
            assert_eq!(preset_for_rate(preset.rate), Some(preset), "{preset:?}");
        }
        // Within the 1e-9 epsilon (on the clamped value) still matches.
        assert_eq!(preset_for_rate(1.0 + 5e-10).map(|preset| preset.label), Some("1×"));
        assert_eq!(preset_for_rate(0.75 - 5e-10).map(|preset| preset.rate), Some(0.75));
        // Between presets (including the 1.25 midpoint): no exact match.
        assert_eq!(preset_for_rate(1.25), None);
        assert_eq!(preset_for_rate(1.3), None);
        // Clamp edge: 0.05 clamps to 0.1, which is not a preset.
        assert_eq!(clamp_rate(0.05), MIN_RATE);
        assert_eq!(preset_for_rate(0.05), None);
        assert_eq!(preset_for_rate(0.0), None);
        assert_eq!(preset_for_rate(-2.0), None);
        assert_eq!(preset_for_rate(MIN_RATE), None);
        // Over-max clamps to the 4x preset; non-finite falls back to 1x.
        assert_eq!(preset_for_rate(99.0).map(|preset| preset.label), Some("4×"));
        assert_eq!(preset_for_rate(MAX_RATE), preset_for_rate(99.0));
        assert_eq!(preset_for_rate(f64::NAN).map(|preset| preset.label), Some("1×"));
        assert_eq!(
            preset_for_rate(f64::INFINITY).map(|preset| preset.label),
            Some("1×")
        );
    }

    #[test]
    fn nearest_preset_picks_closest_after_clamping() {
        let cases = [
            (0.05, 0.25), // clamps to 0.1 -> nearest is the lowest preset
            (0.1, 0.25),
            (0.3, 0.25),
            (0.4, 0.5),
            (0.75, 0.75),
            (1.3, 1.5),
            (2.6, 3.0),
            (3.9, 4.0),
            (99.0, 4.0),  // clamps to 4.0
            (-5.0, 0.25), // clamps to 0.1
            (f64::NAN, 1.0),
        ];
        for (rate, expected) in cases {
            assert_eq!(nearest_preset(rate).rate, expected, "rate {rate}");
        }
        // At an exact preset rate, nearest and exact lookup agree.
        for preset in SPEED_PRESETS {
            assert_eq!(nearest_preset(preset.rate), preset, "{preset:?}");
            assert_eq!(preset_for_rate(preset.rate), Some(nearest_preset(preset.rate)));
        }
    }

    #[test]
    fn nearest_preset_tie_chooses_lower_rate() {
        // Exact midpoints (binary-exact differences): the lower
        // preset wins by definition (see `nearest_preset`).
        let ties = [
            (0.375, 0.25), // 0.25 / 0.5
            (0.625, 0.5),  // 0.5 / 0.75
            (1.25, 1.0),   // 1.0 / 1.5
            (1.75, 1.5),   // 1.5 / 2.0
            (2.5, 2.0),    // 2.0 / 3.0
            (3.5, 3.0),    // 3.0 / 4.0
        ];
        for (rate, expected) in ties {
            assert_eq!(nearest_preset(rate).rate, expected, "tie at {rate}");
        }
        assert_eq!(nearest_preset(1.25).label, "1×");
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
    fn effective_duration_ignores_reverse_and_pitch_correction() {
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

    // --- speed ramp keys (T789) -------------------------------------------

    /// Raw (possibly unsanitized) ramp key for tests.
    fn sk(time_sec: f64, rate: f64) -> SpeedKey {
        SpeedKey { time_sec, rate }
    }

    fn approx_tol(actual: f64, expected: f64, tol: f64) {
        assert!(
            (actual - expected).abs() < tol,
            "expected {expected} +/- {tol}, got {actual}"
        );
    }

    #[test]
    fn speed_key_new_sanitizes_rate_and_rejects_bad_times() {
        assert_eq!(SpeedKey::new(1.5, 99.0), Some(sk(1.5, MAX_RATE)));
        assert_eq!(SpeedKey::new(1.5, 0.0), Some(sk(1.5, MIN_RATE)));
        assert_eq!(SpeedKey::new(1.5, f64::NAN), Some(sk(1.5, DEFAULT_RATE)));
        assert_eq!(SpeedKey::new(1.5, 2.0), Some(sk(1.5, 2.0)));
        // -0.0 is a valid zero time, normalized to +0.0.
        let neg_zero = SpeedKey::new(-0.0, 2.0).expect("-0.0 time is valid");
        assert_eq!(neg_zero, sk(0.0, 2.0));
        assert!(neg_zero.time_sec.is_sign_positive());
        for bad in [-1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(SpeedKey::new(bad, 1.0), None, "time {bad}");
            assert_eq!(sk(bad, 1.0).sanitize(), None, "time {bad}");
            assert!(!sk(bad, 1.0).is_valid(), "time {bad}");
        }
        // Validity concerns the time only: any rate is sanitizable.
        assert!(sk(0.0, f64::NAN).is_valid());
        assert_eq!(sk(0.0, f64::NAN).sanitize(), Some(sk(0.0, DEFAULT_RATE)));
        assert_eq!(SpeedKey::default(), sk(0.0, DEFAULT_RATE));
    }

    #[test]
    fn sanitize_speed_keys_sorts_clamps_drops_invalid_and_dedupes_keep_first() {
        let raw = [
            sk(2.0, 2.0),
            sk(0.0, 1.0),
            sk(1.0, 0.5),
            sk(1.0, 3.0), // duplicate time: FIRST key (0.5) must win
            sk(f64::NAN, 2.0),
            sk(-1.0, 2.0),
            sk(f64::INFINITY, 2.0),
            sk(f64::NEG_INFINITY, 2.0),
            sk(3.0, 99.0),     // rate clamped to MAX_RATE
            sk(4.0, f64::NAN), // rate falls back to DEFAULT_RATE
            sk(5.0, 0.0),      // rate clamped to MIN_RATE
        ];
        let got = sanitize_speed_keys(&raw);
        assert_eq!(
            got,
            vec![
                sk(0.0, 1.0),
                sk(1.0, 0.5),
                sk(2.0, 2.0),
                sk(3.0, MAX_RATE),
                sk(4.0, DEFAULT_RATE),
                sk(5.0, MIN_RATE),
            ]
        );
        // Pure: the raw input slice is untouched.
        assert_eq!(raw[2], sk(1.0, 0.5));
        assert_eq!(raw[3], sk(1.0, 3.0));

        // Keep-first also holds when the first duplicate's rate needed
        // sanitizing: NaN -> 1.0 wins over the later 2.0 at same time.
        assert_eq!(
            sanitize_speed_keys(&[sk(1.0, f64::NAN), sk(1.0, 2.0)]),
            vec![sk(1.0, DEFAULT_RATE)]
        );
        // -0.0 and 0.0 are the same time; first (normalized +0.0) wins.
        let got = sanitize_speed_keys(&[sk(-0.0, 2.0), sk(0.0, 3.0)]);
        assert_eq!(got, vec![sk(0.0, 2.0)]);
        assert!(got[0].time_sec.is_sign_positive());

        // Close-but-not-equal times are distinct keys, both kept.
        assert_eq!(
            sanitize_speed_keys(&[sk(1.0, 1.0), sk(1.0 + 1e-12, 2.0)]).len(),
            2
        );
        // Empty and all-invalid inputs sanitize to an empty ramp.
        assert!(sanitize_speed_keys(&[]).is_empty());
        assert!(sanitize_speed_keys(&[sk(-1.0, 1.0), sk(f64::NAN, 1.0)]).is_empty());
    }

    #[test]
    fn rate_at_time_boundaries_and_linear_interpolation() {
        // Empty ramp: identity rate everywhere, including extremes.
        for t in [-100.0, -1.0, 0.0, 2.5, 100.0, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(rate_at_time(&[], t), DEFAULT_RATE, "t {t}");
        }
        assert_eq!(rate_at_time(&[], f64::NAN), DEFAULT_RATE);

        let keys = [sk(1.0, 0.5), sk(3.0, 2.0), sk(5.0, 1.0)];
        let cases = [
            (-100.0, 0.5),      // before first: constant extrapolation
            (-1.0, 0.5),
            (0.0, 0.5),
            (1.0, 0.5),         // exactly at first key
            (2.0, 1.25),        // midpoint of 0.5 -> 2.0 (linear)
            (2.5, 1.625),       // 0.5 + 1.5 * 0.75
            (3.0, 2.0),         // exactly at middle key
            (4.0, 1.5),         // midpoint of 2.0 -> 1.0
            (5.0, 1.0),         // exactly at last key
            (100.0, 1.0),       // after last: constant extrapolation
            (f64::INFINITY, 1.0),
            (f64::NEG_INFINITY, 0.5),
        ];
        for (t, expected) in cases {
            approx(rate_at_time(&keys, t), expected);
        }
        // NaN time: documented fallback to normal speed.
        assert_eq!(rate_at_time(&keys, f64::NAN), DEFAULT_RATE);

        // Single key: constant everywhere (except the NaN fallback).
        let single = [sk(2.0, 3.0)];
        for t in [-5.0, 0.0, 2.0, 999.0] {
            assert_eq!(rate_at_time(&single, t), 3.0, "t {t}");
        }
        assert_eq!(rate_at_time(&single, f64::NAN), DEFAULT_RATE);

        // Unsanitized input is sanitized on the fly: 99 -> 4, 0 -> 0.1,
        // invalid-time key dropped.
        let raw = [sk(f64::NAN, 0.25), sk(0.0, 99.0), sk(2.0, 0.0)];
        assert_eq!(rate_at_time(&raw, 0.0), MAX_RATE);
        approx(rate_at_time(&raw, 1.0), 2.05); // midpoint of 4.0 and 0.1
        assert_eq!(rate_at_time(&raw, 2.0), MIN_RATE);
    }

    // --- active speed key index (T1933) -----------------------------------

    #[test]
    fn active_speed_key_index_segments_boundaries_and_extrapolation_head() {
        // Sorted keys at 1s / 3s / 5s: key i is active on
        // [time_i, time_{i+1}), the last key on [5, +inf).
        let keys = [sk(1.0, 0.5), sk(3.0, 2.0), sk(5.0, 1.0)];
        let cases = [
            (f64::NEG_INFINITY, 0usize), // extrapolation head
            (-100.0, 0),
            (0.0, 0),
            (0.999, 0),
            (1.0, 0), // exactly at key 0
            (2.0, 0), // interior of segment 0 (linear zone 0 -> 1)
            (2.999, 0),
            (3.0, 1), // exactly at key 1: segment 1 starts here
            (4.0, 1),
            (4.999, 1),
            (5.0, 2), // exactly at the last key
            (100.0, 2),
            (f64::INFINITY, 2),
        ];
        for (t, expected) in cases {
            assert_eq!(active_speed_key_index(&keys, t), Some(expected), "t {t}");
            assert_eq!(
                active_speed_key_index_sanitized(&keys, t),
                Some(expected),
                "t {t} (sanitized-named variant agrees)"
            );
        }
        // Invariant against an independently sanitized copy: the
        // active key is the last with time <= t (or key 0 in the
        // extrapolation head), and the next key is strictly after t.
        let sanitized = sanitize_speed_keys(&keys);
        for t in [-1.0, 0.0, 1.0, 1.5, 3.0, 4.25, 5.0, 9.0] {
            let idx = active_speed_key_index(&keys, t).expect("non-empty finite t");
            assert!(idx == 0 || sanitized[idx].time_sec <= t, "t {t} idx {idx}");
            assert!(
                idx + 1 >= sanitized.len() || sanitized[idx + 1].time_sec > t,
                "t {t} idx {idx}"
            );
        }
        // Single key: active everywhere (except NaN, tested below).
        let single = [sk(2.0, 3.0)];
        for t in [f64::NEG_INFINITY, -5.0, 0.0, 2.0, 999.0, f64::INFINITY] {
            assert_eq!(active_speed_key_index(&single, t), Some(0), "t {t}");
            assert_eq!(active_speed_key_in_original(&single, t), Some(0), "t {t}");
        }
    }

    #[test]
    fn active_speed_key_index_empty_sanitized_and_nan_time_are_none() {
        // Empty input, and inputs that sanitize to empty (every key
        // has a negative / non-finite time): no active key at any t.
        let invalid = [sk(-1.0, 2.0), sk(f64::NAN, 2.0), sk(f64::INFINITY, 2.0)];
        let empty: [SpeedKey; 0] = [];
        for keys in [&empty[..], &invalid[..]] {
            assert!(sanitize_speed_keys(keys).is_empty());
            for t in [f64::NEG_INFINITY, -1.0, 0.0, 1.0, f64::INFINITY, f64::NAN] {
                assert_eq!(active_speed_key_index(keys, t), None, "t {t}");
                assert_eq!(active_speed_key_index_sanitized(keys, t), None, "t {t}");
                assert_eq!(active_speed_key_in_original(keys, t), None, "t {t}");
            }
        }
        // NaN time on a non-empty ramp: None from every variant
        // (no ordering exists), even though rate_at_time falls back
        // to the default rate there.
        let keys = [sk(0.0, 1.0), sk(2.0, 3.0)];
        assert_eq!(active_speed_key_index(&keys, f64::NAN), None);
        assert_eq!(active_speed_key_index_sanitized(&keys, f64::NAN), None);
        assert_eq!(active_speed_key_in_original(&keys, f64::NAN), None);
        assert_eq!(rate_at_time(&keys, f64::NAN), DEFAULT_RATE);
    }

    #[test]
    fn active_speed_key_index_counts_in_sanitized_order_for_raw_input() {
        // Unsorted raw input with an exact-duplicate time and
        // invalid keys: the index counts in sanitize_speed_keys
        // output order [1s, 3s, 5s], ignoring the dropped keys.
        let raw = [
            sk(5.0, 1.0),
            sk(f64::NAN, 9.0), // dropped
            sk(1.0, 0.5),
            sk(3.0, 2.0),
            sk(3.0, 4.0), // duplicate time: dropped (keep-first)
            sk(-2.0, 1.0), // dropped
        ];
        assert_eq!(sanitize_speed_keys(&raw).len(), 3);
        let cases = [
            (0.0, 0usize),
            (1.0, 0),
            (2.5, 0),
            (3.0, 1),
            (4.9, 1),
            (5.0, 2),
            (50.0, 2),
        ];
        for (t, expected) in cases {
            assert_eq!(active_speed_key_index(&raw, t), Some(expected), "t {t}");
            assert_eq!(active_speed_key_index_sanitized(&raw, t), Some(expected), "t {t}");
        }
    }

    #[test]
    fn active_speed_key_in_original_maps_sanitized_winner_back_to_input() {
        // Sanitized order is [1s (orig 1), 2s (orig 3), 3s (orig 0)];
        // the duplicate 3s key at orig 2 never wins and never shows.
        let raw = [sk(3.0, 3.0), sk(1.0, 1.0), sk(3.0, 0.5), sk(2.0, 2.0)];
        let cases = [
            (f64::NEG_INFINITY, 1usize), // head: original index of first sanitized key
            (0.0, 1),
            (1.0, 1),
            (1.5, 1),
            (2.0, 3),
            (2.5, 3),
            (3.0, 0),
            (100.0, 0),
            (f64::INFINITY, 0),
        ];
        for (t, expected) in cases {
            assert_eq!(active_speed_key_in_original(&raw, t), Some(expected), "t {t}");
        }
        assert_eq!(active_speed_key_in_original(&raw, f64::NAN), None);

        // -0.0 and 0.0 are the same sanitized time; the first raw
        // key (orig 0) is the keep-first winner.
        let neg_zero = [sk(-0.0, 2.0), sk(0.0, 3.0), sk(1.0, 1.0)];
        assert_eq!(active_speed_key_in_original(&neg_zero, 0.0), Some(0));
        assert_eq!(active_speed_key_in_original(&neg_zero, 0.5), Some(0));
        assert_eq!(active_speed_key_in_original(&neg_zero, 1.0), Some(2));
        assert_eq!(active_speed_key_index(&neg_zero, 0.5), Some(0));

        // Already-sanitized input: original and sanitized indexes agree.
        let clean = [sk(0.0, 1.0), sk(2.0, 2.0), sk(4.0, 0.5)];
        for t in [-1.0, 0.0, 1.0, 2.0, 3.5, 4.0, 10.0] {
            assert_eq!(
                active_speed_key_in_original(&clean, t),
                active_speed_key_index(&clean, t),
                "t {t}"
            );
        }
    }

    #[test]
    fn active_speed_key_in_original_uses_provenance_not_time_rate_matching() {
        // The keep-first winner at 1s is orig 0, whose rate 99.0
        // sanitizes to 4.0 — coincidentally exactly orig 1's raw
        // (1.0, 4.0). A (time, rate) identity search on the raw
        // slice would wrongly return 1; provenance returns 0.
        let raw = [sk(1.0, 99.0), sk(1.0, 4.0), sk(2.0, 1.0)];
        assert_eq!(sanitize_speed_keys(&raw), vec![sk(1.0, MAX_RATE), sk(2.0, 1.0)]);
        assert_eq!(active_speed_key_in_original(&raw, 1.0), Some(0));
        assert_eq!(active_speed_key_in_original(&raw, 1.5), Some(0));
        assert_eq!(active_speed_key_in_original(&raw, 2.0), Some(2));
        // The sanitized-index variants agree on the position (0),
        // which is only coincidentally also the original index here.
        assert_eq!(active_speed_key_index(&raw, 1.5), Some(0));
    }

    #[test]
    fn integrate_rate_constant_and_identity_ramps() {
        // Empty ramp is the identity: integral = signed length.
        approx(integrate_rate(&[], 0.0, 3.0), 3.0);
        approx(integrate_rate(&[], 2.0, 5.0), 3.0);
        approx(integrate_rate(&[], 5.0, 2.0), -3.0);
        approx(integrate_rate(&[], -2.0, 2.0), 4.0);

        // Constant 2x for 3s of timeline consumes 6s of source.
        let constant = [sk(0.0, 2.0)];
        approx(integrate_rate(&constant, 0.0, 3.0), 6.0);
        approx(integrate_rate(&constant, 1.0, 4.0), 6.0);
        approx(integrate_rate(&constant, 3.0, 0.0), -6.0); // signed
        approx(integrate_rate(&constant, 2.0, 2.0), 0.0); // empty interval

        // A lone key at t=5 still governs before it (constant
        // extrapolation of the pre-first rate).
        let late = [sk(5.0, 2.0)];
        approx(integrate_rate(&late, 0.0, 3.0), 6.0);
        approx(integrate_rate(&late, -2.0, 1.0), 6.0);

        // Constant between equal-rate keys behaves as a constant ramp.
        let flat = [sk(1.0, 0.5), sk(4.0, 0.5)];
        approx(integrate_rate(&flat, 0.0, 6.0), 3.0);

        // NaN bounds: no interval, zero elapsed.
        assert_eq!(integrate_rate(&constant, f64::NAN, 3.0), 0.0);
        assert_eq!(integrate_rate(&constant, 0.0, f64::NAN), 0.0);
        assert_eq!(integrate_rate(&[], f64::NAN, f64::NAN), 0.0);
    }

    #[test]
    fn integrate_rate_ramp_trapezoids_hand_values() {
        // Ramp up 1.0 -> 3.0 over [0, 2], then constant 3.0.
        let up = [sk(0.0, 1.0), sk(2.0, 3.0)];
        approx(integrate_rate(&up, 0.0, 1.0), 1.5); // trapezoid (1+2)/2
        approx(integrate_rate(&up, 1.0, 2.0), 2.5); // trapezoid (2+3)/2
        approx(integrate_rate(&up, 0.0, 2.0), 4.0); // (1+3)/2 * 2
        approx(integrate_rate(&up, 0.0, 3.0), 7.0); // 4 + 3*1 tail
        approx(integrate_rate(&up, 2.0, 3.0), 3.0); // tail only
        approx(integrate_rate(&up, -1.0, 0.0), 1.0); // pre-first rate 1
        approx(integrate_rate(&up, 2.0, 0.0), -4.0); // signed reversal
        approx(integrate_rate(&up, 0.5, 0.5), 0.0);

        // Two interior pieces: [0,1] 1->3 contributes 2, [1,3] 3->1
        // contributes 4, tail at 1.0 thereafter.
        let peak = [sk(0.0, 1.0), sk(1.0, 3.0), sk(3.0, 1.0)];
        approx(integrate_rate(&peak, 0.0, 3.0), 6.0);
        approx(integrate_rate(&peak, 0.0, 4.0), 7.0);
        approx(integrate_rate(&peak, 1.0, 3.0), 4.0);
        approx(integrate_rate(&peak, 0.0, 0.5), 0.75); // (1+2)/2 * 0.5
        approx(integrate_rate(&peak, 3.0, 0.0), -6.0);

        // Constant lead-in before the first key, then a ramp:
        // [0,2] at 2.0 = 4, [2,4] 2->4 trapezoid = 6, tail 4.0.
        let lead = [sk(2.0, 2.0), sk(4.0, 4.0)];
        approx(integrate_rate(&lead, 0.0, 2.0), 4.0);
        approx(integrate_rate(&lead, 0.0, 4.0), 10.0);
        approx(integrate_rate(&lead, 0.0, 6.0), 18.0);
        approx(integrate_rate(&lead, 4.0, 0.0), -10.0);

        // Additivity across a split point inside a ramp segment.
        let whole = integrate_rate(&up, 0.0, 2.0);
        approx(integrate_rate(&up, 0.0, 0.7) + integrate_rate(&up, 0.7, 2.0), whole);
    }

    #[test]
    fn source_time_at_timeline_time_matches_integral_plus_start() {
        // Empty ramp: identity offset from the clip start source time.
        approx(source_time_at_timeline_time(&[], 2.5, 5.0), 7.5);
        // Constant 2x: 3s of timeline advances source by 6s.
        let constant = [sk(0.0, 2.0)];
        approx(source_time_at_timeline_time(&constant, 3.0, 10.0), 16.0);
        // Ramp 1 -> 3 over [0,2], then 3x: integrals 1.5, 4, 7.
        let up = [sk(0.0, 1.0), sk(2.0, 3.0)];
        approx(source_time_at_timeline_time(&up, 1.0, 10.0), 11.5);
        approx(source_time_at_timeline_time(&up, 2.0, 10.0), 14.0);
        approx(source_time_at_timeline_time(&up, 3.0, 10.0), 17.0);
        for t in [0.0, 0.25, 1.3, 2.0, 5.5] {
            approx(
                source_time_at_timeline_time(&up, t, 10.0) - 10.0,
                integrate_rate(&up, 0.0, t),
            );
        }
        // Clip-relative domain: negative / NaN timeline offsets clamp
        // to the clip start (unlike raw signed integrate_rate).
        assert_eq!(source_time_at_timeline_time(&up, -3.0, 10.0), 10.0);
        assert_eq!(source_time_at_timeline_time(&up, f64::NAN, 10.0), 10.0);
        assert_eq!(
            source_time_at_timeline_time(&up, f64::NEG_INFINITY, 10.0),
            10.0
        );
        // Bad clip-start source times fall back to 0.
        approx(source_time_at_timeline_time(&[], 2.0, f64::NAN), 2.0);
        approx(source_time_at_timeline_time(&[], 2.0, f64::INFINITY), 2.0);
        approx(source_time_at_timeline_time(&[], 2.0, -5.0), 2.0);
        // Unsanitized keys are sanitized on the fly (99 clamps to 4).
        approx(source_time_at_timeline_time(&[sk(0.0, 99.0)], 1.0, 0.0), 4.0);
    }

    #[test]
    fn timeline_duration_for_source_span_hand_values() {
        // Empty ramp: identity.
        assert_eq!(timeline_duration_for_source_span(&[], 0.0), 0.0);
        approx_tol(timeline_duration_for_source_span(&[], 2.5), 2.5, 1e-9);
        // Constant 2x: 6 source seconds take 3 timeline seconds.
        let constant = [sk(0.0, 2.0)];
        approx_tol(timeline_duration_for_source_span(&constant, 6.0), 3.0, 1e-9);
        approx_tol(timeline_duration_for_source_span(&constant, 1.0), 0.5, 1e-9);

        // Ramp up 1 -> 3 over [0,2] (total 4), then tail at 3.
        let up = [sk(0.0, 1.0), sk(2.0, 3.0)];
        approx_tol(timeline_duration_for_source_span(&up, 1.5), 1.0, 1e-9);
        approx_tol(timeline_duration_for_source_span(&up, 4.0), 2.0, 1e-9);
        approx_tol(timeline_duration_for_source_span(&up, 5.5), 2.5, 1e-9);
        approx_tol(timeline_duration_for_source_span(&up, 7.0), 3.0, 1e-9);

        // Ramp down 3 -> 1 over [0,2] (total 4), then tail at 1.
        let down = [sk(0.0, 3.0), sk(2.0, 1.0)];
        approx_tol(timeline_duration_for_source_span(&down, 2.5), 1.0, 1e-9);
        approx_tol(timeline_duration_for_source_span(&down, 4.0), 2.0, 1e-9);
        approx_tol(timeline_duration_for_source_span(&down, 6.0), 4.0, 1e-9);

        // Flat segment (equal endpoint rates): linear solve path.
        let flat = [sk(0.0, 2.0), sk(2.0, 2.0)];
        approx_tol(timeline_duration_for_source_span(&flat, 3.0), 1.5, 1e-9);
        approx_tol(timeline_duration_for_source_span(&flat, 6.0), 3.0, 1e-9);

        // Constant lead-in at the first key's rate before its time:
        // [0,2] at 4 = 8, [2,4] 4->1 adds 5 (total 13), tail at 1.
        let lead = [sk(2.0, 4.0), sk(4.0, 1.0)];
        approx_tol(timeline_duration_for_source_span(&lead, 4.0), 1.0, 1e-9);
        approx_tol(timeline_duration_for_source_span(&lead, 8.0), 2.0, 1e-9);
        approx_tol(timeline_duration_for_source_span(&lead, 13.0), 4.0, 1e-9);
        approx_tol(timeline_duration_for_source_span(&lead, 14.0), 5.0, 1e-9);

        // Steep ramp down to the minimum rate: segment total
        // (4 + 0.1)/2 * 1 = 2.05 source seconds lands exactly at t=1.
        let steep = [sk(0.0, 4.0), sk(1.0, 0.1)];
        approx_tol(timeline_duration_for_source_span(&steep, 2.05), 1.0, 1e-6);

        // Multi-segment: [0,1] 1->3 = 2, [1,3] 3->0.5 = 3.5
        // (cumulative 5.5 at t=3), tail at 0.5.
        let multi = [sk(0.0, 1.0), sk(1.0, 3.0), sk(3.0, 0.5)];
        approx_tol(timeline_duration_for_source_span(&multi, 2.0), 1.0, 1e-9);
        approx_tol(timeline_duration_for_source_span(&multi, 4.375), 2.0, 1e-9);
        approx_tol(timeline_duration_for_source_span(&multi, 5.5), 3.0, 1e-9);
        approx_tol(timeline_duration_for_source_span(&multi, 8.0), 8.0, 1e-9);
    }

    /// Both directions of the integrate <-> inverse round trip must
    /// hold to 1e-6 for every finite span.
    fn assert_inverse_roundtrip(keys: &[SpeedKey], source_spans: &[f64]) {
        for &span in source_spans {
            let t = timeline_duration_for_source_span(keys, span);
            let back = integrate_rate(keys, 0.0, t);
            approx_tol(back, span, 1e-6);
            approx_tol(timeline_duration_for_source_span(keys, back), t, 1e-6);
        }
    }

    #[test]
    fn timeline_duration_inverse_roundtrips_within_1e_6() {
        assert_inverse_roundtrip(&[], &[0.0, 1.5, 42.0]);
        assert_inverse_roundtrip(&[sk(0.0, 2.0)], &[0.0, 0.25, 3.0, 6.0, 100.0]);
        // Ramp up crosses its segment and tail.
        assert_inverse_roundtrip(
            &[sk(0.0, 1.0), sk(2.0, 3.0)],
            &[0.001, 0.5, 1.5, 4.0, 5.5, 10.0, 100.0],
        );
        // Ramp down (negative slope, quadratic solver's other branch).
        assert_inverse_roundtrip(
            &[sk(0.0, 3.0), sk(2.0, 1.0)],
            &[0.001, 1.0, 2.5, 4.0, 9.0],
        );
        // Steep multi-segment up/down/up/down, plus tail spans.
        assert_inverse_roundtrip(
            &[sk(0.0, 4.0), sk(1.0, 0.1), sk(4.0, 4.0), sk(6.0, 0.25)],
            &[0.1, 1.0, 2.05, 3.0, 10.0, 20.0],
        );
        // Constant lead-in before the first key.
        assert_inverse_roundtrip(&[sk(2.0, 4.0), sk(4.0, 1.0)], &[1.0, 4.0, 8.0, 13.0, 30.0]);
        // Near-flat segment (tiny slope) and very close keys.
        assert_inverse_roundtrip(&[sk(0.0, 1.0), sk(10.0, 1.001)], &[0.01, 5.0, 10.005, 40.0]);
        assert_inverse_roundtrip(&[sk(0.0, 0.5), sk(0.01, 3.5)], &[0.01, 0.02, 1.0]);
        // Gentle ramp starting at the minimum rate.
        assert_inverse_roundtrip(&[sk(0.0, MIN_RATE), sk(8.0, MAX_RATE)], &[0.04, 2.0, 16.4, 50.0]);
        // Circular check in the other direction: starting from
        // timeline times, integrate then invert.
        let keys = [sk(0.5, 0.75), sk(2.5, 3.25), sk(5.0, 0.5)];
        for t in [0.0, 0.25, 0.5, 1.7, 2.5, 4.9, 5.0, 12.0] {
            let span = integrate_rate(&keys, 0.0, t);
            approx_tol(timeline_duration_for_source_span(&keys, span), t, 1e-6);
        }
    }

    #[test]
    fn timeline_duration_for_source_span_bad_spans() {
        let keys = [sk(0.0, 2.0)];
        assert_eq!(timeline_duration_for_source_span(&keys, 0.0), 0.0);
        assert_eq!(timeline_duration_for_source_span(&keys, -5.0), 0.0);
        assert_eq!(timeline_duration_for_source_span(&keys, f64::NAN), 0.0);
        assert_eq!(
            timeline_duration_for_source_span(&keys, f64::INFINITY),
            f64::INFINITY
        );
        assert_eq!(
            timeline_duration_for_source_span(&[], f64::INFINITY),
            f64::INFINITY
        );
    }

    // --- ramp effective duration / output label (T1885) --------------------

    #[test]
    fn ramp_effective_duration_constant_rate_halves_and_doubles() {
        // Constant 2x halves the source duration exactly (analytic
        // `dt / a` piece), wherever the lone key sits.
        let two = [sk(0.0, 2.0)];
        assert_eq!(ramp_effective_duration_sec(&two, 10.0), 5.0);
        assert_eq!(ramp_effective_duration_sec(&two, 7.5), 3.75);
        assert_eq!(ramp_effective_duration_sec(&[sk(2.0, 2.0)], 10.0), 5.0);
        // Constant 0.5x doubles it; constant rates agree with the
        // constant-rate `effective_duration` helper.
        assert_eq!(ramp_effective_duration_sec(&[sk(0.0, 0.5)], 10.0), 20.0);
        for rate in [0.25, 0.5, 1.0, 1.5, 2.0, 4.0] {
            approx_tol(
                ramp_effective_duration_sec(&[sk(0.0, rate)], 10.0),
                effective_duration(10.0, rate),
                1e-9,
            );
        }
        // Unsanitized rates clamp on the fly (99 -> 4x): 8s source
        // at a clamped 4x takes 2s.
        assert_eq!(ramp_effective_duration_sec(&[sk(0.0, 99.0)], 8.0), 2.0);
    }

    #[test]
    fn ramp_effective_duration_identity_and_empty_ramps_are_source() {
        // Empty ramp (and all-invalid keys, which sanitize to
        // empty): the identity, output == source.
        assert_eq!(ramp_effective_duration_sec(&[], 7.5), 7.5);
        assert_eq!(ramp_effective_duration_sec(&[], 10.0), 10.0);
        let invalid = [sk(-1.0, 4.0), sk(f64::NAN, 4.0)];
        assert_eq!(ramp_effective_duration_sec(&invalid, 7.5), 7.5);
        // Identity ramp: every key at 1.0x, output == source.
        let identity = [sk(0.0, 1.0), sk(2.0, 1.0), sk(5.0, 1.0)];
        assert_eq!(ramp_effective_duration_sec(&identity, 7.5), 7.5);
        assert_eq!(ramp_effective_duration_sec(&identity, 10.0), 10.0);
        assert_eq!(ramp_effective_duration_sec(&[sk(3.0, 1.0)], 4.25), 4.25);
    }

    #[test]
    fn ramp_effective_duration_linear_ramp_uses_analytic_log_formula() {
        // 1 -> 3 over [0, 2]: rate(t) = 1 + t, so over [0, 1] the
        // integral of 1/rate is ln(2), over [0, 2] it is ln(3), and
        // over [0, 4] it is ln(3) plus the 3x tail's 2/3.
        let up = [sk(0.0, 1.0), sk(2.0, 3.0)];
        approx_tol(
            ramp_effective_duration_sec(&up, 1.0),
            std::f64::consts::LN_2,
            1e-9,
        );
        approx_tol(
            ramp_effective_duration_sec(&up, 2.0),
            1.0986122886681098, // ln(3)
            1e-9,
        );
        approx_tol(
            ramp_effective_duration_sec(&up, 4.0),
            1.7652789553347765, // ln(3) + 2/3
            1e-9,
        );
        // Ramp down 3 -> 1 over [0, 2]: rate(t) = 3 - t, integral
        // over [0, 2] is likewise ln(3).
        let down = [sk(0.0, 3.0), sk(2.0, 1.0)];
        approx_tol(
            ramp_effective_duration_sec(&down, 2.0),
            1.0986122886681098, // ln(3)
            1e-9,
        );
        // Constant lead-in before the first key, then a ramp, then
        // the constant tail: [0,2] at 2x = 1, [2,4] 2->4 contributes
        // 2 * ln(4/2) / (4-2) = ln(2), [4,6] at 4x = 0.5.
        let lead = [sk(2.0, 2.0), sk(4.0, 4.0)];
        approx_tol(
            ramp_effective_duration_sec(&lead, 6.0),
            2.1931471805599454, // 1 + ln(2) + 0.5
            1e-9,
        );
    }

    #[test]
    fn ramp_effective_duration_bad_source_is_zero() {
        let keys = [sk(0.0, 2.0)];
        for bad in [0.0, -0.0, -5.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(ramp_effective_duration_sec(&keys, bad), 0.0, "source {bad}");
            assert_eq!(ramp_effective_duration_sec(&[], bad), 0.0, "source {bad}");
        }
    }

    #[test]
    fn ramp_output_duration_label_trims_trailing_zeros() {
        // "{:.2}s" with trailing zeros (and a then-trailing '.')
        // trimmed: integers read bare, fractions keep their digits.
        assert_eq!(ramp_output_duration_label(&[sk(0.0, 2.0)], 10.0), "5s");
        assert_eq!(ramp_output_duration_label(&[sk(0.0, 2.0)], 7.5), "3.75s");
        assert_eq!(ramp_output_duration_label(&[], 7.5), "7.5s");
        assert_eq!(ramp_output_duration_label(&[], 10.0), "10s");
        let identity = [sk(0.0, 1.0), sk(2.0, 1.0)];
        assert_eq!(ramp_output_duration_label(&identity, 10.0), "10s");
        assert_eq!(ramp_output_duration_label(&[sk(0.0, 0.5)], 10.0), "20s");
        // Rounding to two decimals happens before trimming:
        // ln(2) = 0.6931... labels as "0.69s".
        let up = [sk(0.0, 1.0), sk(2.0, 3.0)];
        assert_eq!(ramp_output_duration_label(&up, 1.0), "0.69s");
        // Degenerate sources: the effective duration is 0 -> "0s".
        for bad in [0.0, -5.0, f64::NAN, f64::INFINITY] {
            assert_eq!(
                ramp_output_duration_label(&[sk(0.0, 2.0)], bad),
                "0s",
                "source {bad}"
            );
        }
    }

    // --- speed curve drawing (T1065) ---------------------------------------

    #[test]
    fn curve_points_count_monotonic_x_and_endpoints() {
        // Ramp 1x -> 3x over [0, 2], then a 3x tail to the 4s duration.
        let keys = [sk(0.0, 1.0), sk(2.0, 3.0)];
        let points = curve_points(&keys, 4.0, 200.0, 100.0, MAX_RATE);
        assert_eq!(points.len(), 64);
        assert_eq!(points.len(), SPEED_CURVE_SAMPLES);
        assert_eq!(SPEED_CURVE_SAMPLES, 64);
        for pair in points.windows(2) {
            assert!(pair[0].0 < pair[1].0, "x strictly increasing: {points:?}");
            assert!(pair[0].0.is_finite() && pair[1].0.is_finite());
            assert!(pair[0].1.is_finite() && pair[1].1.is_finite());
        }
        // Endpoints: x spans the full width; y carries the rates at
        // t=0 (first key, 1x -> y = 75) and t=duration (3x tail -> 25).
        assert_eq!(points[0].0, 0.0);
        assert!((points[0].1 - 75.0).abs() < 1e-3, "first {:?}", points[0]);
        assert!((points[63].0 - 200.0).abs() < 1e-3, "last {:?}", points[63]);
        assert!((points[63].1 - 25.0).abs() < 1e-3, "last {:?}", points[63]);
        // Every rate lies between 1x and 3x, so every y lies in [25, 75].
        assert!(
            points.iter().all(|&(_, y)| (25.0..=75.0).contains(&y)),
            "{points:?}"
        );
    }

    #[test]
    fn curve_points_hand_mapped_samples_and_rate_at_time_mapping() {
        // Duration 63s puts sample i at t=i seconds (63 gaps), so the
        // 1x -> 4x ramp hits exact hand-computable rates per sample.
        let keys = [sk(0.0, 1.0), sk(63.0, 4.0)];
        let points = curve_points(&keys, 63.0, 630.0, 100.0, MAX_RATE);
        let hand = [(0, 0.0, 75.0), (21, 210.0, 50.0), (42, 420.0, 25.0), (63, 630.0, 0.0)];
        for (i, expected_x, expected_y) in hand {
            let (x, y) = points[i];
            assert!((x - expected_x).abs() < 1e-3, "sample {i} x: {x} vs {expected_x}");
            assert!((y - expected_y).abs() < 1e-3, "sample {i} y: {y} vs {expected_y}");
        }

        // General mapping: every point equals (t/duration*w,
        // h - rate_at_time(t)/max*h) at its evenly spaced t, for a
        // non-default max_rate and an unsanitised ramp (99 -> 4x).
        let mixed = [sk(1.0, 0.5), sk(3.0, 2.0), sk(5.0, 99.0)];
        let (duration, width, height, max_rate) = (5.0, 320.0f32, 80.0f32, 2.5f64);
        let points = curve_points(&mixed, duration, width, height, max_rate);
        assert_eq!(points.len(), SPEED_CURVE_SAMPLES);
        for (i, &(x, y)) in points.iter().enumerate() {
            let t = duration * i as f64 / (SPEED_CURVE_SAMPLES - 1) as f64;
            let expected_x = (t / duration * f64::from(width)) as f32;
            let expected_y =
                (f64::from(height) - (rate_at_time(&mixed, t) / max_rate) * f64::from(height))
                    as f32;
            assert!((x - expected_x).abs() < 1e-3, "sample {i} x {x} vs {expected_x}");
            assert!((y - expected_y).abs() < 1e-3, "sample {i} y {y} vs {expected_y}");
        }
    }

    #[test]
    fn curve_points_constant_empty_and_unsanitised_ramps() {
        // Empty ramp: identity rate 1x everywhere -> flat at y(1) = 75.
        let points = curve_points(&[], 4.0, 200.0, 100.0, MAX_RATE);
        assert_eq!(points.len(), SPEED_CURVE_SAMPLES);
        assert!(
            points.iter().all(|&(_, y)| (y - 75.0).abs() < 1e-3),
            "empty ramp flat at 1x: {points:?}"
        );
        // All-invalid keys sanitize to the empty ramp inside rate_at_time.
        let invalid = [sk(f64::NAN, MAX_RATE), sk(-1.0, MAX_RATE)];
        assert_eq!(curve_points(&invalid, 4.0, 200.0, 100.0, MAX_RATE), points);

        // Single key at a constant 2x (even though the key sits at
        // t=2): rate at 0 is the first/only key's rate, so the curve
        // is flat at y(2) = 50 from the first sample on.
        let single = [sk(2.0, 2.0)];
        let points = curve_points(&single, 4.0, 200.0, 100.0, MAX_RATE);
        assert!(
            points.iter().all(|&(_, y)| (y - 50.0).abs() < 1e-3),
            "single key flat at 2x: {points:?}"
        );
        assert!((points[0].1 - 50.0).abs() < 1e-3, "first {:?}", points[0]);
    }

    #[test]
    fn curve_points_degenerate_inputs_are_empty_and_max_rate_sanitized() {
        let keys = [sk(0.0, 1.0), sk(2.0, 3.0)];
        for duration in [0.0, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(
                curve_points(&keys, duration, 200.0, 100.0, MAX_RATE).is_empty(),
                "duration {duration}"
            );
        }
        for bad in [0.0, -5.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(
                curve_points(&keys, 4.0, bad as f32, 100.0, MAX_RATE).is_empty(),
                "width {bad}"
            );
            assert!(
                curve_points(&keys, 4.0, 200.0, bad as f32, MAX_RATE).is_empty(),
                "height {bad}"
            );
        }

        // max_rate: non-finite or non-positive falls back to 4.0 (not
        // clamp_rate's 1.0), over-max clamps to 4.0, and a finite
        // in-range value is used as-is.
        let reference = curve_points(&keys, 4.0, 200.0, 100.0, MAX_RATE);
        for bad_max in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, 0.0, -2.0, 99.0] {
            assert_eq!(
                curve_points(&keys, 4.0, 200.0, 100.0, bad_max),
                reference,
                "max_rate {bad_max} behaves as {MAX_RATE}"
            );
        }
        assert_eq!(sanitized_curve_max_rate(2.5), 2.5);
        assert_eq!(sanitized_curve_max_rate(0.05), MIN_RATE); // via clamp_rate
        assert_eq!(sanitized_curve_max_rate(f64::NAN), MAX_RATE);
        // With max 2x, a constant 2x ramp sits at the very top (y=0)
        // and a constant 1x ramp halfway down (y=50 for h=100).
        let top = curve_points(&[sk(0.0, 2.0)], 4.0, 200.0, 100.0, 2.0);
        assert!(top.iter().all(|&(_, y)| y.abs() < 1e-3), "2x at max: {top:?}");
        let mid = curve_points(&[sk(0.0, 1.0)], 4.0, 200.0, 100.0, 2.0);
        assert!(
            mid.iter().all(|&(_, y)| (y - 50.0).abs() < 1e-3),
            "1x at max 2x: {mid:?}"
        );
    }

    #[test]
    fn paint_speed_curve_and_panel_preview_smoke_headless() {
        // Headless egui harness (same pattern as the shapes overlay
        // smoke test): painting must not panic for any degenerate
        // input, and the panel preview path paints too.
        let keys = [sk(0.0, 1.0), sk(2.0, 3.0)];
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                paint_speed_curve(ui, &keys, 4.0, egui::vec2(200.0, 64.0));
                paint_speed_curve(ui, &[], 4.0, egui::vec2(200.0, 64.0));
                paint_speed_curve(ui, &keys, 0.0, egui::vec2(200.0, 64.0));
                paint_speed_curve(ui, &keys, f64::NAN, egui::vec2(200.0, 64.0));
                paint_speed_curve(ui, &keys, 4.0, egui::vec2(0.0, 0.0));
                paint_speed_curve(ui, &keys, 4.0, egui::vec2(-10.0, 64.0));
                paint_speed_curve(ui, &keys, 4.0, egui::vec2(f32::NAN, f32::INFINITY));
                let mut panel_state = SpeedState::default();
                render_speed_panel(ui, &mut panel_state);
                let mut raw_state = state(99.0, true, false);
                render_speed_panel(ui, &mut raw_state);
                assert_eq!(raw_state.rate, MAX_RATE, "panel sanitizes its state");
                // Ramp panel (T2429): rows + new-key draft render
                // without clicks; raw keys are sanitized in place by
                // the render and none are added/removed without input.
                let mut ramp_state = state_with_keys(
                    1.5,
                    false,
                    true,
                    vec![sk(2.0, 99.0), sk(0.0, 0.5), sk(1.0, f64::NAN), sk(-1.0, 2.0)],
                );
                render_speed_panel(ui, &mut ramp_state);
                assert_eq!(
                    ramp_state.keyframes,
                    vec![sk(0.0, 0.5), sk(1.0, DEFAULT_RATE), sk(2.0, MAX_RATE)],
                    "panel sanitizes ramp keys on render"
                );
            });
        });
        // Second frame on the same Context: the egui temp-data draft
        // round-trips (read + write-back) without panicking and
        // still adds nothing without a click.
        let ctx = egui::Context::default();
        let mut ramp_state = state_with_keys(1.0, false, true, vec![sk(0.0, 1.0)]);
        for _ in 0..2 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    render_speed_panel(ui, &mut ramp_state);
                });
            });
        }
        assert_eq!(ramp_state.keyframes, vec![sk(0.0, 1.0)]);
    }

    // --- export helpers: atempo decomposition / chain (T1217) ------------

    #[test]
    fn atempo_decompose_greedy_factors_have_exact_products() {
        // Expected factor lists written out independently of the
        // greedy loop (halve/double the remainder by hand).
        let cases: &[(f64, &[f64])] = &[
            (1.0, &[]),
            (0.5, &[0.5]),
            (2.0, &[2.0]),
            (0.25, &[0.5, 0.5]),
            (4.0, &[2.0, 2.0]),
            (3.0, &[2.0, 1.5]),
            (1.5, &[1.5]),
            (0.75, &[0.75]),
            (8.0, &[2.0, 2.0, 2.0]),
            (0.125, &[0.5, 0.5, 0.5]),
            (5.0, &[2.0, 2.0, 1.25]),
            (0.4, &[0.5, 0.8]),
            (0.1, &[0.5, 0.5, 0.5, 0.8]),
            // 100 = 2^6 * 1.5625 and 99 = 2^6 * 1.546875.
            (100.0, &[2.0, 2.0, 2.0, 2.0, 2.0, 2.0, 1.5625]),
            (99.0, &[2.0, 2.0, 2.0, 2.0, 2.0, 2.0, 1.546875]),
        ];
        for &(rate, expected) in cases {
            let factors = atempo_decompose(rate)
                .unwrap_or_else(|err| panic!("rate {rate} must decompose: {err}"));
            assert_eq!(factors, expected, "rate {rate}");
            for factor in &factors {
                assert!(
                    (ATEMPO_MIN_FACTOR..=ATEMPO_MAX_FACTOR).contains(factor),
                    "factor {factor} of rate {rate} within 0.5..=2.0"
                );
            }
            // Exact product: the empty product is 1.0, and every
            // case above is a binary-exact scaling of the rate.
            let product = factors.iter().product::<f64>();
            assert_eq!(product, rate, "exact product for rate {rate}");
        }
        // The empty decomposition is exactly the `1.0` case.
        assert!(atempo_decompose(1.0).expect("1.0 decomposes").is_empty());
        assert!(!atempo_decompose(2.0).expect("2.0 decomposes").is_empty());
        assert!(!atempo_decompose(0.5).expect("0.5 decomposes").is_empty());
    }

    #[test]
    fn atempo_decompose_arbitrary_rates_stay_in_range_and_multiply_back() {
        for rate in [1e6, 1e-6, 123.456, 3.3, 0.3, 0.05, 7.77, 0.99, 2.5] {
            let factors = atempo_decompose(rate).expect("positive finite rate decomposes");
            assert!(
                factors
                    .iter()
                    .all(|f| (ATEMPO_MIN_FACTOR..=ATEMPO_MAX_FACTOR).contains(f)),
                "rate {rate}: {factors:?}"
            );
            let product = factors.iter().product::<f64>();
            // Scaling by 2.0/0.5 is exact, so this is in fact
            // exact; a tight relative tolerance keeps the intent
            // (multiply back to the requested rate) without
            // depending on repr specifics.
            assert!(
                (product - rate).abs() <= rate.abs() * 1e-12,
                "rate {rate}: product {product} from {factors:?}"
            );
        }
        // Bounds constants are the conservative per-instance range.
        assert_eq!(ATEMPO_MIN_FACTOR, 0.5);
        assert_eq!(ATEMPO_MAX_FACTOR, 2.0);
    }

    #[test]
    fn atempo_decompose_rejects_non_finite_and_non_positive_without_clamping() {
        for bad in [0.0, -0.0, -1.0, -100.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let err = atempo_decompose(bad).expect_err("invalid rate must be rejected");
            assert!(
                err.contains("finite") && err.contains("positive"),
                "rate {bad}: error {err:?} documents the requirement"
            );
            assert!(
                atempo_filter_chain(bad).is_err(),
                "filter chain rejects rate {bad} too"
            );
        }
        // No silent clamping to the UI range (clamp_rate would map
        // 100 -> 4, 0.05 -> 0.1, NaN -> 1): export reproduces the
        // requested rate exactly or fails above.
        let big = atempo_decompose(100.0).expect("100 decomposes");
        assert_eq!(big.iter().product::<f64>(), 100.0);
        assert_ne!(big.iter().product::<f64>(), clamp_rate(100.0));
        let small = atempo_decompose(0.05).expect("0.05 decomposes");
        assert_eq!(small, vec![0.5, 0.5, 0.5, 0.5, 0.8]);
        assert_eq!(small.iter().product::<f64>(), 0.05);
        assert_ne!(small.iter().product::<f64>(), clamp_rate(0.05));
    }

    #[test]
    fn atempo_filter_chain_formats_factors_and_anull_for_unity() {
        assert_eq!(atempo_filter_chain(1.0), Ok("anull".to_string()));
        assert_eq!(atempo_filter_chain(1.5), Ok("atempo=1.5".to_string()));
        assert_eq!(atempo_filter_chain(2.0), Ok("atempo=2.0".to_string()));
        assert_eq!(atempo_filter_chain(0.5), Ok("atempo=0.5".to_string()));
        assert_eq!(
            atempo_filter_chain(3.0),
            Ok("atempo=2.0,atempo=1.5".to_string())
        );
        assert_eq!(
            atempo_filter_chain(0.25),
            Ok("atempo=0.5,atempo=0.5".to_string())
        );
        assert_eq!(
            atempo_filter_chain(4.0),
            Ok("atempo=2.0,atempo=2.0".to_string())
        );
        assert_eq!(
            atempo_filter_chain(100.0),
            Ok("atempo=2.0,atempo=2.0,atempo=2.0,atempo=2.0,atempo=2.0,atempo=2.0,atempo=1.5625".to_string())
        );

        // Round-trip: parsing each factor back multiplies to the
        // requested rate; `anull` is the factor-free unity case.
        for rate in [0.25, 0.75, 1.0, 1.5, 3.0, 4.0, 100.0] {
            let chain = atempo_filter_chain(rate).expect("positive finite rate");
            if rate == 1.0 {
                assert_eq!(chain, "anull");
                continue;
            }
            let mut product = 1.0;
            for part in chain.split(',') {
                let value: f64 = part
                    .strip_prefix("atempo=")
                    .expect("each entry is an atempo factor")
                    .parse()
                    .expect("factor parses as f64");
                assert!(
                    (ATEMPO_MIN_FACTOR..=ATEMPO_MAX_FACTOR).contains(&value),
                    "rate {rate}: factor {value} in range"
                );
                product *= value;
            }
            assert_eq!(product, rate, "chain {chain:?} reproduces rate {rate}");
        }
    }

    // --- export helpers: pitch-correction chain (T1666) -------------------

    #[test]
    fn pitch_correction_filter_preserve_true_delegates_to_atempo_chain() {
        // Exact chains, including the unity passthrough.
        assert_eq!(pitch_correction_filter(0.5, true), Ok("atempo=0.5".to_string()));
        assert_eq!(pitch_correction_filter(1.0, true), Ok("anull".to_string()));
        assert_eq!(pitch_correction_filter(2.0, true), Ok("atempo=2.0".to_string()));
        assert_eq!(
            pitch_correction_filter(3.0, true),
            Ok("atempo=2.0,atempo=1.5".to_string())
        );
        assert_eq!(
            pitch_correction_filter(0.25, true),
            Ok("atempo=0.5,atempo=0.5".to_string())
        );
        // Verbatim delegation for arbitrary rates too.
        for rate in [0.75, 1.5, 4.0, 100.0] {
            assert_eq!(
                pitch_correction_filter(rate, true),
                atempo_filter_chain(rate),
                "rate {rate}"
            );
        }
    }

    #[test]
    fn pitch_correction_filter_no_preserve_is_asetrate_varispeed_chain() {
        // Shifted rate is 48000 * rate (multiplication, so pitch
        // follows speed): 0.5x halves pitch, 2x doubles it.
        assert_eq!(
            pitch_correction_filter(0.5, false),
            Ok("asetrate=24000.0,aresample=48000".to_string())
        );
        assert_eq!(
            pitch_correction_filter(1.0, false),
            Ok("asetrate=48000.0,aresample=48000".to_string())
        );
        assert_eq!(
            pitch_correction_filter(2.0, false),
            Ok("asetrate=96000.0,aresample=48000".to_string())
        );
        assert_eq!(
            pitch_correction_filter(1.5, false),
            Ok("asetrate=72000.0,aresample=48000".to_string())
        );
        assert_eq!(
            pitch_correction_filter(0.25, false),
            Ok("asetrate=12000.0,aresample=48000".to_string())
        );
        // Round-trip: shifted / 48000 reproduces the requested rate.
        for rate in [0.25, 0.5, 1.0, 1.5, 2.0, 4.0] {
            let chain = pitch_correction_filter(rate, false).expect("positive finite rate");
            let (asetrate, aresample) = chain.split_once(',').expect("two-entry chain");
            assert_eq!(aresample, "aresample=48000", "rate {rate}");
            let shifted: f64 = asetrate
                .strip_prefix("asetrate=")
                .expect("asetrate entry")
                .parse()
                .expect("shifted rate parses as f64");
            assert_eq!(shifted / 48000.0, rate, "rate {rate}: chain {chain:?}");
        }
    }

    #[test]
    fn pitch_correction_filter_rejects_non_finite_and_non_positive_on_both_branches() {
        for bad in [0.0, -0.0, -1.0, -100.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            for preserve_pitch in [true, false] {
                let err = pitch_correction_filter(bad, preserve_pitch)
                    .expect_err("invalid rate must be rejected, never clamped");
                assert!(
                    err.contains("finite") && err.contains("positive"),
                    "rate {bad} preserve {preserve_pitch}: error {err:?}"
                );
            }
        }
        // Exact error naming (following `atempo_decompose`'s wording).
        assert_eq!(
            pitch_correction_filter(0.0, false),
            Err("pitch_correction rate must be finite and positive, got 0".to_string())
        );
        assert_eq!(
            pitch_correction_filter(f64::NAN, true),
            Err("pitch_correction rate must be finite and positive, got NaN".to_string())
        );
        // A finite rate whose shifted sample rate would overflow is
        // rejected on the pitch-shift branch rather than emitting
        // an `inf` sample rate.
        assert!(pitch_correction_filter(1e308, false).is_err());
    }

    // --- export helpers: segment boundaries (T1217) -----------------------

    #[test]
    fn segment_boundaries_are_sorted_unique_and_strictly_interior() {
        // Unsorted, duplicated, endpoint, out-of-clip and invalid
        // keys all collapse to the strictly interior times.
        let raw = [
            sk(5.0, 2.0),
            sk(0.0, 1.0),          // clip start: not a boundary
            sk(10.0, 1.0),         // clip end: not a boundary
            sk(2.5, 0.5),
            sk(5.0, 3.0),          // duplicate time: kept once
            sk(-1.0, 2.0),         // invalid time: dropped
            sk(f64::NAN, 2.0),     // invalid time: dropped
            sk(f64::INFINITY, 2.0),
            sk(f64::NEG_INFINITY, 2.0),
            sk(12.0, 2.0),         // beyond the clip: dropped
            sk(-0.0, 4.0),         // normalizes to 0.0: not interior
            sk(1.0, f64::NAN),     // rate falls back; time still counts
            sk(7.5, 99.0),         // rate clamped on sanitize; time counts
        ];
        let got = segment_boundaries(&raw, 10.0);
        assert_eq!(got, vec![1.0, 2.5, 5.0, 7.5]);
        for pair in got.windows(2) {
            assert!(pair[0] < pair[1], "strictly ascending and unique: {got:?}");
        }
        assert!(got.iter().all(|t| *t > 0.0 && *t < 10.0));

        // Close-but-not-equal times are distinct boundaries.
        assert_eq!(
            segment_boundaries(&[sk(1.0, 1.0), sk(1.0 + 1e-12, 2.0)], 10.0),
            vec![1.0, 1.0 + 1e-12]
        );
        // A key exactly at the duration is excluded; just inside counts.
        assert_eq!(
            segment_boundaries(&[sk(0.25, 1.0), sk(0.5, 1.0)], 0.5),
            vec![0.25]
        );
    }

    #[test]
    fn segment_boundaries_empty_ramps_and_degenerate_durations() {
        assert!(segment_boundaries(&[], 10.0).is_empty());
        // Only endpoint keys: nothing to split at.
        assert!(segment_boundaries(&[sk(0.0, 2.0), sk(10.0, 0.5)], 10.0).is_empty());
        // All-invalid keys sanitize away.
        assert!(segment_boundaries(&[sk(-1.0, 1.0), sk(f64::NAN, 1.0)], 10.0).is_empty());
        // Non-finite or non-positive durations have no interior.
        let keys = [sk(1.0, 1.0), sk(5.0, 2.0)];
        for duration in [0.0, -0.0, -5.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(
                segment_boundaries(&keys, duration).is_empty(),
                "duration {duration}"
            );
        }
        // Boundaries plus the implicit endpoints partition the clip.
        let bounds = segment_boundaries(&[sk(3.0, 1.0), sk(1.0, 2.0)], 4.0);
        assert_eq!(bounds, vec![1.0, 3.0]);
        let mut spans = vec![0.0];
        spans.extend(bounds.iter().copied());
        spans.push(4.0);
        assert_eq!(spans, vec![0.0, 1.0, 3.0, 4.0]);
    }

    // --- export readiness: ramp blockers / constant rate (T1775) -----------

    #[test]
    fn constant_rate_exportable_is_finite_and_within_1e_9_of_unity() {
        for rate in [1.0, DEFAULT_RATE, 1.0 + 5e-10, 1.0 - 5e-10] {
            assert!(constant_rate_exportable(rate), "rate {rate}");
        }
        for rate in [1.0 + 2e-9, 1.0 - 2e-9, 2.0, 0.5, 0.0, -1.0, 99.0] {
            assert!(!constant_rate_exportable(rate), "rate {rate}");
        }
        // No clamping/defaulting first (unlike `clamp_rate`, which
        // maps these to 1.0): non-finite rates are not exportable.
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(clamp_rate(bad), DEFAULT_RATE, "clamp {bad}");
            assert!(!constant_rate_exportable(bad), "rate {bad}");
        }
    }

    #[test]
    fn ramp_export_blockers_empty_and_all_unity_ramps_are_empty() {
        // Empty ramp: the constant-rate path, no blockers (for any
        // duration, including degenerate ones).
        assert_eq!(ramp_export_blockers(&[], 10.0), Vec::<String>::new());
        assert!(ramp_export_blockers(&[], 0.0).is_empty());
        assert!(ramp_export_blockers(&[], f64::NAN).is_empty());
        // All-1.0 keys (start, interior and end inclusive): no blockers.
        let unity = [sk(0.0, 1.0), sk(2.5, 1.0), sk(10.0, 1.0)];
        assert_eq!(ramp_export_blockers(&unity, 10.0), Vec::<String>::new());
        // Within the 1e-9 unity tolerance of `constant_rate_exportable`:
        // also not a blocker.
        assert!(ramp_export_blockers(&[sk(1.0, 1.0 + 5e-10)], 10.0).is_empty());
        // Keys dropped by sanitizing (non-finite/negative times) never
        // block, whatever rate they carry.
        let invalid = [sk(f64::NAN, 2.0), sk(-1.0, 2.0), sk(f64::INFINITY, 2.0)];
        assert!(ramp_export_blockers(&invalid, 10.0).is_empty());
    }

    #[test]
    fn ramp_export_blockers_mixed_keys_exact_strings_in_time_order() {
        // Scrambled input: sanitizing sorts ascending, so the
        // messages come out in time order; the 1.0 key at 1.5s does
        // not block, and rate 99.0 is reported at its clamped 4.0.
        let raw = [
            sk(2.5, 0.5),
            sk(0.0, 0.25),
            sk(1.0, 2.0),
            sk(1.5, 1.0),
            sk(4.0, 99.0),
        ];
        assert_eq!(
            ramp_export_blockers(&raw, 10.0),
            vec![
                "speed ramp not exportable yet: key at 0s rate 0.25".to_string(),
                "speed ramp not exportable yet: key at 1s rate 2".to_string(),
                "speed ramp not exportable yet: key at 2.5s rate 0.5".to_string(),
                "speed ramp not exportable yet: key at 4s rate 4".to_string(),
            ]
        );
        // Sanitizing dedupes exact times keep-first, before blocking:
        // a leading 1.0 wins over a later duplicate, and vice versa.
        assert!(ramp_export_blockers(&[sk(1.0, 1.0), sk(1.0, 2.0)], 10.0).is_empty());
        assert_eq!(
            ramp_export_blockers(&[sk(1.0, 2.0), sk(1.0, 1.0)], 10.0),
            vec!["speed ramp not exportable yet: key at 1s rate 2".to_string()]
        );
    }

    #[test]
    fn ramp_export_blockers_beyond_duration_ignored_but_end_included() {
        let keys = [
            sk(0.0, 1.0),
            sk(5.0, 2.0),
            sk(10.0, 0.5), // exactly at the duration: still in [0, 10]
            sk(10.5, 2.0), // beyond the clip: ignored
            sk(100.0, 4.0), // beyond the clip: ignored
        ];
        assert_eq!(
            ramp_export_blockers(&keys, 10.0),
            vec![
                "speed ramp not exportable yet: key at 5s rate 2".to_string(),
                "speed ramp not exportable yet: key at 10s rate 0.5".to_string(),
            ]
        );
        // Duration 0: the interval is the single point 0.
        assert_eq!(
            ramp_export_blockers(&[sk(0.0, 2.0), sk(1.0, 2.0)], 0.0),
            vec!["speed ramp not exportable yet: key at 0s rate 2".to_string()]
        );
        // +inf contains every sanitized key; NaN / negative contain none.
        let spread = [sk(0.0, 2.0), sk(1.0, 2.0), sk(100.0, 2.0)];
        assert_eq!(
            ramp_export_blockers(&spread, f64::INFINITY),
            vec![
                "speed ramp not exportable yet: key at 0s rate 2".to_string(),
                "speed ramp not exportable yet: key at 1s rate 2".to_string(),
                "speed ramp not exportable yet: key at 100s rate 2".to_string(),
            ]
        );
        assert!(ramp_export_blockers(&spread, f64::NAN).is_empty());
        assert!(ramp_export_blockers(&spread, -1.0).is_empty());
    }

    #[test]
    fn ramp_export_blockers_nan_rates_sanitize_to_unity_and_never_block() {
        // Pinned sanitize behaviour: non-finite rates fall back to
        // 1.0 via `clamp_rate`, so those keys block nothing...
        assert_eq!(
            sanitize_speed_keys(&[sk(1.0, f64::NAN)]),
            vec![sk(1.0, DEFAULT_RATE)]
        );
        let non_finite_rates = [
            sk(0.0, f64::NAN),
            sk(1.0, f64::INFINITY),
            sk(2.0, f64::NEG_INFINITY),
        ];
        assert!(ramp_export_blockers(&non_finite_rates, 10.0).is_empty());
        // ...while finite out-of-range rates clamp to the range ends
        // and block at those sanitized values (99 -> 4, 0 -> 0.1).
        assert_eq!(
            ramp_export_blockers(&[sk(3.0, 99.0), sk(4.0, 0.0)], 10.0),
            vec![
                "speed ramp not exportable yet: key at 3s rate 4".to_string(),
                "speed ramp not exportable yet: key at 4s rate 0.1".to_string(),
            ]
        );
    }
}
