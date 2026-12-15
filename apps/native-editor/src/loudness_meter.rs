//! Live ITU-R BS.1770 loudness core (T2851; audit T2816 slice A2,
//! pure tier): K-weighting, momentary / short-term / gated-integrated
//! LUFS over a stereo stream, with no ffmpeg and no app wiring.
//!
//! This module is deliberately only the streaming accumulator the
//! future 10 Hz app poll will read beside the master meter. Nothing
//! in `app.rs` / `audio_preview.rs` calls it yet (STOP-report in the
//! T2851 delivery note lists those anchors).
//!
//! # K-weighting provenance
//!
//! Two cascaded biquads per channel: a high shelf ("pre-filter",
//! +4 dB above ~1.7 kHz) then the RLB high-pass (~38 Hz). The
//! coefficients are *computed* from the analog prototypes for the
//! meter's sample rate via the pre-warped bilinear transform
//! `k = tan(pi * f_c / fs)`, following the same formulas as the web
//! core (`packages/core/src/audio/loudness/k-weighting.ts`, itself
//! the libebur128 / EBU Tech 3341 reference form):
//!
//! - shelf prototype: `f_c = 1681.974450955533 Hz`,
//!   `G = +3.999843853973347 dB`, `Q = 0.7071752369554196`;
//!   `vh = 10^(G/20)`, `vb = vh^0.4996667741545416`,
//!   `a0 = 1 + k/Q + k^2` (then `b0..b2`, `a1..a2` normalised by `a0`).
//! - high-pass prototype: `f_c = 38.13547087602444 Hz`,
//!   `Q = 0.5003270373238773`; `b = [1, -2, 1]`, `a0` as above.
//!
//! At 48 kHz this reproduces the BS.1770-4 Annex 1 table (pinned in
//! the coefficient test): shelf
//! `b = [1.53512485958697, -2.69169618940638, 1.19839281085285]`,
//! `a = [1, -1.69065929318241, 0.73248077421585]`; RLB
//! `b = [1, -2, 1]`, `a = [1, -1.99004745483398, 0.99007225036621]`.
//! A Python replica of the web formulas cross-checks the 44.1 kHz
//! values pinned in the tests (shelf
//! `b0 = 1.5308412300503478`, `a1 = -1.6636551132560204`, ...).
//!
//! # Measurement shape (BS.1770-4, as the web meter)
//!
//! - 100 ms sub-blocks hold the channel-weighted mean square of the
//!   K-filtered signal (weights [`WEIGHT_LEFT`] / [`WEIGHT_RIGHT`]).
//! - Momentary loudness is the mean of the last 4 sub-blocks
//!   (400 ms); a new 400 ms block energy is stored every 100 ms hop
//!   (75 % overlap) from then on.
//! - Short-term loudness is the mean of the last 30 sub-blocks
//!   (3 s), available once 3 s have been pushed.
//! - Integrated loudness is the two-stage gated loudness of
//!   [`gated_loudness`] over every stored 400 ms block energy:
//!   absolute gate -70 LUFS, then relative gate at the absolute-
//!   gated mean - 10 LU. Blocks are kept until [`LoudnessMeter::reset`]
//!   (10 blocks/s; ~0.3 MB/hour of `f64`s) — callers reset on
//!   load/seek/stop like the other meter taps.
//! - Loudness of an energy `z` is `-0.691 + 10*log10(z)` LUFS
//!   ([`LOUDNESS_OFFSET_DB`]).
//!
//! # Deviations / decisions (explicit)
//!
//! 1. **Short-term absolute gate (per task spec, deviates from web):**
//!    a 3 s energy at or below the -70 LUFS absolute gate reads
//!    `-inf` instead of the web meter's finite value below -70.
//!    Above the gate the readout is identical. Momentary stays
//!    ungated as on the web.
//! 2. **Integrated is `Option` (per task spec):** `None` until at
//!    least one stored block passes both gates (silence included) —
//!    the same condition under which the web meter reports `-inf`.
//! 3. **Non-finite samples become silence.** The web meter would
//!    propagate a NaN through its filters forever; here NaN/+/-inf
//!    samples sanitize to `0.0` (house sanitize-to-0 convention) so
//!    one bad sample cannot poison a session. Finite samples are
//!    *not* clamped to [-1, 1]: post-gain programme may exceed
//!    full scale and the meter measures what it is given.
//! 4. **Stereo only.** [`LoudnessMeter::push_block`] takes
//!    interleaved stereo at the device rate fixed at construction.
//!    No resampling is done (resample-naive): if the device rate
//!    differs from the preview WAV rate, build the meter at the
//!    *push* rate. Surround/centre/LFE weights are exposed as
//!    consts for a future multichannel tier but unused here; there
//!    is no dual-mono option, dialogue gate, LRA, or true-peak
//!    (all out of this slice — see audit A2).
//! 5. **Readouts update at 100 ms boundaries only** (web parity):
//!    between sub-block closes, momentary/short-term/integrated
//!    snapshot values are frozen even though samples keep arriving.

/// BS.1770 loudness offset, in LU (web `LOUDNESS_OFFSET_DB`).
pub const LOUDNESS_OFFSET_DB: f64 = -0.691;
/// Absolute gate for the integrated loudness, in LUFS.
pub const ABSOLUTE_GATE_LUFS: f64 = -70.0;
/// Relative gate offset below the absolute-gated mean, in LU.
pub const RELATIVE_GATE_LU: f64 = -10.0;

/// BS.1770 channel weight: left.
pub const WEIGHT_LEFT: f64 = 1.0;
/// BS.1770 channel weight: right.
pub const WEIGHT_RIGHT: f64 = 1.0;
/// BS.1770 channel weight: centre.
pub const WEIGHT_CENTRE: f64 = 1.0;
/// BS.1770 channel weight: each surround channel.
pub const WEIGHT_SURROUND: f64 = 1.41;
/// BS.1770 channel weight: LFE (excluded from loudness).
pub const WEIGHT_LFE: f64 = 0.0;
/// Weights applied by [`LoudnessMeter`] (stereo L/R).
pub const STEREO_WEIGHTS: [f64; 2] = [WEIGHT_LEFT, WEIGHT_RIGHT];
/// BS.1770 5.1 weights `[L, R, C, LFE, Ls, Rs]` (future tier).
pub const CHANNEL_WEIGHTS_5_1: [f64; 6] = [
    WEIGHT_LEFT,
    WEIGHT_RIGHT,
    WEIGHT_CENTRE,
    WEIGHT_LFE,
    WEIGHT_SURROUND,
    WEIGHT_SURROUND,
];

/// Sub-block (hop) duration, seconds.
pub const SUBBLOCK_SEC: f64 = 0.1;
/// Momentary window, seconds (4 sub-blocks).
pub const MOMENTARY_SEC: f64 = 0.4;
/// Short-term window, seconds (30 sub-blocks).
pub const SHORT_TERM_SEC: f64 = 3.0;
/// Fallback rate for a zero sample-rate argument.
pub const DEFAULT_SAMPLE_RATE_HZ: u32 = 48_000;

const SUBBLOCKS_PER_MOMENTARY: usize = 4;
const SUBBLOCKS_PER_SHORT_TERM: usize = 30;

/// Analog-prototype parameters of the shelf (pre-filter) stage; see
/// the module docs for provenance.
const SHELF_FREQUENCY_HZ: f64 = 1681.974450955533;
const SHELF_GAIN_DB: f64 = 3.999843853973347;
const SHELF_Q: f64 = 0.7071752369554196;
const SHELF_VB_EXPONENT: f64 = 0.4996667741545416;
/// Analog-prototype parameters of the RLB high-pass stage.
const HIGHPASS_FREQUENCY_HZ: f64 = 38.13547087602444;
const HIGHPASS_Q: f64 = 0.5003270373238773;

/// One biquad's coefficients with `a0` normalised to 1 (web shape).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BiquadCoefficients {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    pub a1: f64,
    pub a2: f64,
}

/// The cascaded K-weighting pair (shelf first, then RLB high-pass).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct KWeightingCoefficients {
    pub shelf: BiquadCoefficients,
    pub high_pass: BiquadCoefficients,
}

fn sanitize_sample_rate(sample_rate_hz: u32) -> u32 {
    if sample_rate_hz == 0 {
        DEFAULT_SAMPLE_RATE_HZ
    } else {
        sample_rate_hz
    }
}

/// Shelf (pre-filter) coefficients at `sample_rate_hz`; derived per
/// rate from the prototype in the module docs, never tabled. A zero
/// rate falls back to [`DEFAULT_SAMPLE_RATE_HZ`].
pub fn k_shelf_coefficients(sample_rate_hz: u32) -> BiquadCoefficients {
    let fs = sanitize_sample_rate(sample_rate_hz) as f64;
    let k = (std::f64::consts::PI * SHELF_FREQUENCY_HZ / fs).tan();
    let vh = 10f64.powf(SHELF_GAIN_DB / 20.0);
    let vb = vh.powf(SHELF_VB_EXPONENT);
    let a0 = 1.0 + k / SHELF_Q + k * k;
    BiquadCoefficients {
        b0: (vh + (vb * k) / SHELF_Q + k * k) / a0,
        b1: (2.0 * (k * k - vh)) / a0,
        b2: (vh - (vb * k) / SHELF_Q + k * k) / a0,
        a1: (2.0 * (k * k - 1.0)) / a0,
        a2: (1.0 - k / SHELF_Q + k * k) / a0,
    }
}

/// RLB high-pass coefficients at `sample_rate_hz` (same rules as
/// [`k_shelf_coefficients`]).
pub fn k_high_pass_coefficients(sample_rate_hz: u32) -> BiquadCoefficients {
    let fs = sanitize_sample_rate(sample_rate_hz) as f64;
    let k = (std::f64::consts::PI * HIGHPASS_FREQUENCY_HZ / fs).tan();
    let a0 = 1.0 + k / HIGHPASS_Q + k * k;
    BiquadCoefficients {
        b0: 1.0,
        b1: -2.0,
        b2: 1.0,
        a1: (2.0 * (k * k - 1.0)) / a0,
        a2: (1.0 - k / HIGHPASS_Q + k * k) / a0,
    }
}

/// Both K-weighting stages at `sample_rate_hz`.
pub fn k_weighting_coefficients(sample_rate_hz: u32) -> KWeightingCoefficients {
    KWeightingCoefficients {
        shelf: k_shelf_coefficients(sample_rate_hz),
        high_pass: k_high_pass_coefficients(sample_rate_hz),
    }
}

fn biquad_magnitude(coeffs: &BiquadCoefficients, w: f64) -> f64 {
    let (sin1, cos1) = w.sin_cos();
    let (sin2, cos2) = (2.0 * w).sin_cos();
    let nr = coeffs.b0 + coeffs.b1 * cos1 + coeffs.b2 * cos2;
    let ni = -(coeffs.b1 * sin1 + coeffs.b2 * sin2);
    let dr = 1.0 + coeffs.a1 * cos1 + coeffs.a2 * cos2;
    let di = -(coeffs.a1 * sin1 + coeffs.a2 * sin2);
    ((nr * nr + ni * ni) / (dr * dr + di * di)).sqrt()
}

/// Magnitude response of the cascaded K-weighting filter, in dB, at
/// `frequency_hz` for a meter running at `sample_rate_hz` (web
/// `kWeightingMagnitudeDb`). DC is exactly rejected by the RLB
/// stage, so `0 Hz` returns `-inf`.
pub fn k_weighting_magnitude_db(frequency_hz: f64, sample_rate_hz: u32) -> f64 {
    if frequency_hz == 0.0 {
        return f64::NEG_INFINITY;
    }
    let fs = sanitize_sample_rate(sample_rate_hz) as f64;
    let w = 2.0 * std::f64::consts::PI * frequency_hz / fs;
    let coeffs = k_weighting_coefficients(sample_rate_hz);
    let mag = biquad_magnitude(&coeffs.shelf, w) * biquad_magnitude(&coeffs.high_pass, w);
    20.0 * mag.log10()
}

/// Loudness (LUFS) of a channel-weighted mean-square energy:
/// `-0.691 + 10*log10(energy)`. Non-positive (or NaN) energy is
/// silence and returns `-inf`.
pub fn energy_to_lufs(energy: f64) -> f64 {
    if energy > 0.0 {
        LOUDNESS_OFFSET_DB + 10.0 * energy.log10()
    } else {
        f64::NEG_INFINITY
    }
}

/// Inverse of [`energy_to_lufs`]: the energy at a loudness in LUFS.
pub fn lufs_to_energy(lufs: f64) -> f64 {
    10f64.powf((lufs - LOUDNESS_OFFSET_DB) / 10.0)
}

fn absolute_gate_energy() -> f64 {
    lufs_to_energy(ABSOLUTE_GATE_LUFS)
}

/// BS.1770-4 gated loudness over stored 400 ms block energies:
/// pass 1 keeps blocks above the -70 LUFS absolute gate and means
/// them; pass 2 keeps blocks above both gates (relative gate =
/// pass-1 mean - 10 LU) and means those. Returns `None` when no
/// block passes the absolute gate (empty input, silence, or every
/// block at/below -70 LUFS).
pub fn gated_loudness(block_energies: &[f64]) -> Option<f64> {
    let abs_gate = absolute_gate_energy();
    let mut sum = 0.0;
    let mut n = 0usize;
    for &energy in block_energies {
        if energy > abs_gate {
            sum += energy;
            n += 1;
        }
    }
    if n == 0 {
        return None;
    }
    let rel_gate = (sum / n as f64) * 10f64.powf(RELATIVE_GATE_LU / 10.0);
    let mut sum2 = 0.0;
    let mut n2 = 0usize;
    for &energy in block_energies {
        if energy > abs_gate && energy > rel_gate {
            sum2 += energy;
            n2 += 1;
        }
    }
    if n2 == 0 {
        None
    } else {
        Some(energy_to_lufs(sum2 / n2 as f64))
    }
}

/// Direct-form-I biquad with double-precision state (web `Biquad`).
#[derive(Debug, Clone, Copy)]
struct Biquad {
    coeffs: BiquadCoefficients,
    x1: f64,
    x2: f64,
    y1: f64,
    y2: f64,
}

impl Biquad {
    fn new(coeffs: BiquadCoefficients) -> Self {
        Self {
            coeffs,
            x1: 0.0,
            x2: 0.0,
            y1: 0.0,
            y2: 0.0,
        }
    }

    fn process(&mut self, x: f64) -> f64 {
        let c = &self.coeffs;
        let y = c.b0 * x + c.b1 * self.x1 + c.b2 * self.x2 - c.a1 * self.y1 - c.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }

    fn reset(&mut self) {
        self.x1 = 0.0;
        self.x2 = 0.0;
        self.y1 = 0.0;
        self.y2 = 0.0;
    }
}

/// The two cascaded K-weighting stages for one channel.
#[derive(Debug, Clone, Copy)]
struct KWeightingFilter {
    shelf: Biquad,
    high_pass: Biquad,
}

impl KWeightingFilter {
    fn new(sample_rate_hz: u32) -> Self {
        let coeffs = k_weighting_coefficients(sample_rate_hz);
        Self {
            shelf: Biquad::new(coeffs.shelf),
            high_pass: Biquad::new(coeffs.high_pass),
        }
    }

    fn process(&mut self, x: f64) -> f64 {
        let shelved = self.shelf.process(x);
        self.high_pass.process(shelved)
    }

    fn reset(&mut self) {
        self.shelf.reset();
        self.high_pass.reset();
    }
}

/// One readout of [`LoudnessMeter::snapshot`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LoudnessSnapshot {
    /// 400 ms loudness; `-inf` until the first 400 ms block closes
    /// (and for silent blocks).
    pub momentary: f64,
    /// 3 s loudness; `-inf` until 3 s have been pushed, for silent
    /// windows, and (deviation 1) at/below the -70 LUFS gate.
    pub short_term: f64,
    /// Gated integrated loudness over every block since
    /// construction/reset; `None` until a block passes both gates.
    pub integrated: Option<f64>,
}

/// Streaming stereo BS.1770 accumulator. Feed interleaved stereo
/// with [`Self::push_block`] (any chunking; results are chunk-split
/// invariant because accumulation is strictly per-frame sequential)
/// and poll [`Self::snapshot`] — the intended app poll is 10 Hz
/// while playing (web `LoudnessPanel` parity). The sample rate is
/// fixed at construction and must match the pushed samples' rate;
/// no resampling happens inside (module deviation 4).
#[derive(Debug, Clone)]
pub struct LoudnessMeter {
    sample_rate_hz: u32,
    filters: [KWeightingFilter; 2],
    subblock_len_frames: usize,
    subblock_fill: usize,
    /// Channel-weighted sum of squares over the open sub-block.
    subblock_sum: f64,
    /// Ring of closed sub-block mean-square energies.
    recent: [f64; SUBBLOCKS_PER_SHORT_TERM],
    subblock_count: u64,
    /// Every 400 ms block energy since construction/reset.
    block_energies: Vec<f64>,
    momentary_energy: f64,
    short_term_energy: f64,
    total_frames: u64,
}

impl LoudnessMeter {
    /// A silent meter whose K-weighting and 100 ms sub-blocks are
    /// derived for `sample_rate_hz` (the rate of the samples that
    /// will be pushed). `0` falls back to [`DEFAULT_SAMPLE_RATE_HZ`].
    pub fn new(sample_rate_hz: u32) -> Self {
        let sample_rate_hz = sanitize_sample_rate(sample_rate_hz);
        let subblock_len_frames =
            ((sample_rate_hz as f64 * SUBBLOCK_SEC).round() as usize).max(1);
        Self {
            sample_rate_hz,
            filters: [
                KWeightingFilter::new(sample_rate_hz),
                KWeightingFilter::new(sample_rate_hz),
            ],
            subblock_len_frames,
            subblock_fill: 0,
            subblock_sum: 0.0,
            recent: [0.0; SUBBLOCKS_PER_SHORT_TERM],
            subblock_count: 0,
            block_energies: Vec::new(),
            momentary_energy: 0.0,
            short_term_energy: 0.0,
            total_frames: 0,
        }
    }

    /// The (sanitized) rate the coefficients/sub-blocks assume.
    pub fn sample_rate_hz(&self) -> u32 {
        self.sample_rate_hz
    }

    /// Seconds of audio pushed since construction/reset.
    pub fn duration_sec(&self) -> f64 {
        self.total_frames as f64 / self.sample_rate_hz as f64
    }

    /// Clear filter state, the open sub-block, and every stored
    /// block (integrated starts over). Call on load/seek/stop.
    pub fn reset(&mut self) {
        for filter in &mut self.filters {
            filter.reset();
        }
        self.subblock_fill = 0;
        self.subblock_sum = 0.0;
        self.recent = [0.0; SUBBLOCKS_PER_SHORT_TERM];
        self.subblock_count = 0;
        self.block_energies.clear();
        self.momentary_energy = 0.0;
        self.short_term_energy = 0.0;
        self.total_frames = 0;
    }

    /// Fold one interleaved-stereo block (`[L0, R0, L1, R1, ...]`)
    /// into the meter at the construction rate. A trailing unpaired
    /// sample is ignored; non-finite samples count as silence
    /// (module deviation 3). Readouts only move when a 100 ms
    /// sub-block closes inside the block.
    pub fn push_block(&mut self, interleaved_stereo: &[f32]) {
        for pair in interleaved_stereo.chunks_exact(2) {
            let left = sanitize_sample(pair[0]);
            let right = sanitize_sample(pair[1]);
            let y_left = self.filters[0].process(left);
            let y_right = self.filters[1].process(right);
            self.subblock_sum +=
                STEREO_WEIGHTS[0] * y_left * y_left + STEREO_WEIGHTS[1] * y_right * y_right;
            self.subblock_fill += 1;
            self.total_frames += 1;
            if self.subblock_fill == self.subblock_len_frames {
                self.close_subblock();
            }
        }
    }

    /// Fold completed sub-block energies from the callback tap
    /// (T2854): each `(sum_l, sum_r, frames)` triple is one
    /// closed 100 ms sub-block whose sums are ALREADY
    /// K-filtered and `STEREO_WEIGHTS`-weighted (the accumulator
    /// replicated the filter chain callback-locally), so this
    /// entry sums without re-weighting and applies the same
    /// bookkeeping as [`Self::close_subblock`]. Sums sanitize
    /// fail-closed (non-finite/non-positive → 0.0) and
    /// `frames == 0` triples are skipped. Never mix `push_block`
    /// and `push_energies` on one instance.
    pub fn push_energies(&mut self, subblocks: &[(f64, f64, u32)]) {
        for &(sum_l, sum_r, frames) in subblocks {
            if frames == 0 {
                continue;
            }
            let clean = |v: f64| if v.is_finite() && v > 0.0 { v } else { 0.0 };
            let energy = (clean(sum_l) + clean(sum_r)) / f64::from(frames);
            self.recent[(self.subblock_count as usize) % SUBBLOCKS_PER_SHORT_TERM] = energy;
            self.subblock_count += 1;
            self.total_frames += u64::from(frames);
            if self.subblock_count >= SUBBLOCKS_PER_MOMENTARY as u64 {
                self.momentary_energy = self.mean_of_last(SUBBLOCKS_PER_MOMENTARY);
                self.block_energies.push(self.momentary_energy);
            }
            if self.subblock_count >= SUBBLOCKS_PER_SHORT_TERM as u64 {
                self.short_term_energy = self.mean_of_last(SUBBLOCKS_PER_SHORT_TERM);
            }
        }
    }

    fn close_subblock(&mut self) {
        let energy = self.subblock_sum / self.subblock_len_frames as f64;
        self.subblock_sum = 0.0;
        self.subblock_fill = 0;
        self.recent[(self.subblock_count as usize) % SUBBLOCKS_PER_SHORT_TERM] = energy;
        self.subblock_count += 1;
        if self.subblock_count >= SUBBLOCKS_PER_MOMENTARY as u64 {
            self.momentary_energy = self.mean_of_last(SUBBLOCKS_PER_MOMENTARY);
            self.block_energies.push(self.momentary_energy);
        }
        if self.subblock_count >= SUBBLOCKS_PER_SHORT_TERM as u64 {
            self.short_term_energy = self.mean_of_last(SUBBLOCKS_PER_SHORT_TERM);
        }
    }

    fn mean_of_last(&self, n: usize) -> f64 {
        let mut sum = 0.0;
        for k in 1..=n {
            let index = ((self.subblock_count - k as u64) as usize) % SUBBLOCKS_PER_SHORT_TERM;
            sum += self.recent[index];
        }
        sum / n as f64
    }

    /// 400 ms momentary loudness (`-inf` before the first block).
    pub fn momentary(&self) -> f64 {
        energy_to_lufs(self.momentary_energy)
    }

    /// 3 s short-term loudness (`-inf` before 3 s, on silence, and
    /// at/below the -70 LUFS absolute gate — deviation 1).
    pub fn short_term(&self) -> f64 {
        if self.short_term_energy > absolute_gate_energy() {
            energy_to_lufs(self.short_term_energy)
        } else {
            f64::NEG_INFINITY
        }
    }

    /// Gated integrated loudness over all stored blocks (`None`
    /// until a block passes both gates).
    pub fn integrated(&self) -> Option<f64> {
        gated_loudness(&self.block_energies)
    }

    /// The current readout trio (non-consuming; integrated is
    /// recomputed from the stored blocks on every call).
    pub fn snapshot(&self) -> LoudnessSnapshot {
        LoudnessSnapshot {
            momentary: self.momentary(),
            short_term: self.short_term(),
            integrated: self.integrated(),
        }
    }
}

/// Non-finite samples are silence; finite samples pass through
/// unclamped (module deviation 3).
fn sanitize_sample(sample: f32) -> f64 {
    if sample.is_finite() {
        sample as f64
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_close(actual: f64, expected: f64, tol: f64, what: &str) {
        assert!(
            (actual - expected).abs() <= tol,
            "{what}: actual {actual} expected {expected} (tol {tol})"
        );
    }

    /// Interleaved stereo sine at `peak` amplitude on both channels,
    /// phase starting at 0, at 1 kHz unless overridden.
    fn stereo_sine(peak: f64, seconds: f64, sample_rate_hz: u32, freq_hz: f64) -> Vec<f32> {
        let frames = (seconds * sample_rate_hz as f64).round() as usize;
        let mut out = Vec::with_capacity(frames * 2);
        for n in 0..frames {
            let v = (peak * (2.0 * std::f64::consts::PI * freq_hz * n as f64
                / sample_rate_hz as f64)
                .sin()) as f32;
            out.push(v);
            out.push(v);
        }
        out
    }

    fn push_in_chunks(meter: &mut LoudnessMeter, samples: &[f32], frames_per_push: usize) {
        for chunk in samples.chunks(frames_per_push * 2) {
            meter.push_block(chunk);
        }
    }

    #[test]
    fn coefficients_match_bs1770_4_annex1_at_48khz() {
        // Tabulated BS.1770-4 Annex 1 values (also pinned by the web
        // core test loudness-meter.test.ts:43-50).
        let shelf = k_shelf_coefficients(48_000);
        assert_close(shelf.b0, 1.53512485958697, 1e-9, "shelf b0");
        assert_close(shelf.b1, -2.69169618940638, 1e-9, "shelf b1");
        assert_close(shelf.b2, 1.19839281085285, 1e-9, "shelf b2");
        assert_close(shelf.a1, -1.69065929318241, 1e-9, "shelf a1");
        assert_close(shelf.a2, 0.73248077421585, 1e-9, "shelf a2");
        let hp = k_high_pass_coefficients(48_000);
        assert_eq!((hp.b0, hp.b1, hp.b2), (1.0, -2.0, 1.0));
        assert_close(hp.a1, -1.99004745483398, 1e-9, "hp a1");
        assert_close(hp.a2, 0.99007225036621, 1e-9, "hp a2");
    }

    #[test]
    fn coefficients_at_44k1_match_python_replica() {
        // Golden values from the Python replica of the web formulas
        // (double-precision arithmetic; see module provenance).
        let shelf = k_shelf_coefficients(44_100);
        assert_close(shelf.b0, 1.5308412300503478, 1e-9, "44k shelf b0");
        assert_close(shelf.b1, -2.6509799951547297, 1e-9, "44k shelf b1");
        assert_close(shelf.b2, 1.169079079921587, 1e-9, "44k shelf b2");
        assert_close(shelf.a1, -1.6636551132560204, 1e-9, "44k shelf a1");
        assert_close(shelf.a2, 0.7125954280732254, 1e-9, "44k shelf a2");
        let hp = k_high_pass_coefficients(44_100);
        assert_close(hp.a1, -1.989169673629796, 1e-9, "44k hp a1");
        assert_close(hp.a2, 0.9891990357870393, 1e-9, "44k hp a2");
    }

    #[test]
    fn k_weighting_rejects_dc_and_is_near_unity_at_1khz() {
        // DC: the RLB numerator sums to exactly zero, so the
        // cascaded response at 0 Hz is -inf...
        let hp = k_high_pass_coefficients(48_000);
        assert_eq!(hp.b0 + hp.b1 + hp.b2, 0.0);
        assert_eq!(k_weighting_magnitude_db(0.0, 48_000), f64::NEG_INFINITY);
        // ...and a pushed DC signal decays away through the filter.
        let mut meter = LoudnessMeter::new(48_000);
        push_in_chunks(&mut meter, &vec![0.5f32; 48_000 * 2], 1024);
        assert!(
            meter.snapshot().momentary < -60.0,
            "1 s of DC 0.5 must be rejected, got {}",
            meter.snapshot().momentary
        );
        // 1 kHz: the cascade sits at +0.691 dB (the offset the
        // -0.691 LUFS constant compensates; web test pins 997 Hz).
        let mag_997 = k_weighting_magnitude_db(997.0, 48_000);
        assert_close(mag_997, 0.691, 0.05, "K magnitude at 997 Hz");
        assert!(k_weighting_magnitude_db(20.0, 48_000) < -5.0);
        assert!(k_weighting_magnitude_db(10_000.0, 48_000) > 3.5);
    }

    #[test]
    fn weights_match_bs1770() {
        assert_eq!(STEREO_WEIGHTS, [1.0, 1.0]);
        assert_eq!(
            CHANNEL_WEIGHTS_5_1,
            [1.0, 1.0, WEIGHT_CENTRE, WEIGHT_LFE, 1.41, 1.41]
        );
        assert_eq!(WEIGHT_CENTRE, 1.0);
        assert_eq!(WEIGHT_SURROUND, 1.41);
        assert_eq!(WEIGHT_LFE, 0.0);
    }

    #[test]
    fn silence_reads_minus_inf_and_no_integrated() {
        let mut meter = LoudnessMeter::new(48_000);
        push_in_chunks(&mut meter, &vec![0.0f32; 48_000 * 5 * 2], 1024);
        let snap = meter.snapshot();
        assert_eq!(snap.momentary, f64::NEG_INFINITY);
        assert_eq!(snap.short_term, f64::NEG_INFINITY);
        assert_eq!(snap.integrated, None);
    }

    #[test]
    fn stereo_1khz_sine_golden_lufs() {
        // Golden derivation (Python replica of the web formulas,
        // cross-checked analytically):
        //
        // At 1 kHz the K cascade gain is +0.6977 dB, which the
        // -0.691 offset almost exactly cancels. A stereo sine with
        // PEAK amplitude -23 dBFS per channel (RMS -26.01 dBFS)
        // therefore reads -23.0 LUFS (EBU Tech 3341 case 1; replica
        // -22.99). This is the correct reading of the often-quoted
        // "-23 LUFS sine": it is -23 dBFS *peak* stereo. The task
        // brief's "-20 dBFS RMS" signal is different (see below).
        let peak_minus_23 = 10f64.powf(-23.0 / 20.0);
        let signal = stereo_sine(peak_minus_23, 4.0, 48_000, 1000.0);
        let mut meter = LoudnessMeter::new(48_000);
        push_in_chunks(&mut meter, &signal, 1024);
        let snap = meter.snapshot();
        assert_close(snap.momentary, -23.0, 0.5, "momentary -23 dBFS peak");
        assert_close(snap.short_term, -23.0, 0.5, "short-term -23 dBFS peak");
        assert_close(
            snap.integrated.expect("integrated after 4 s"),
            -23.0,
            0.5,
            "integrated -23 dBFS peak",
        );

        // Stereo sine at -20 dBFS *RMS* per channel (peak
        // sqrt(2)*0.1): z = 2 * 0.01 * 10^(0.6977/10) ~= 0.02348,
        // LUFS = -0.691 + 10*log10(z) = -16.98 (replica -16.983) —
        // NOT -23: stereo summation adds +3.01 LU over mono.
        let peak_rms_minus_20 = std::f64::consts::SQRT_2 * 0.1;
        let signal = stereo_sine(peak_rms_minus_20, 4.0, 48_000, 1000.0);
        let mut meter = LoudnessMeter::new(48_000);
        push_in_chunks(&mut meter, &signal, 1024);
        let snap = meter.snapshot();
        assert_close(snap.momentary, -16.98, 0.5, "momentary -20 dBFS RMS");
        assert_close(snap.short_term, -16.98, 0.5, "short-term -20 dBFS RMS");
        assert_close(
            snap.integrated.expect("integrated after 4 s"),
            -16.98,
            0.5,
            "integrated -20 dBFS RMS",
        );
    }

    #[test]
    fn push_energies_matches_push_block_snapshot() {
        // T2854 tap parity: energies accumulated through the same
        // K filters (replicated callback-side) fed via
        // push_energies must reproduce the push_block snapshot.
        let signal = stereo_sine(10f64.powf(-23.0 / 20.0), 4.0, 48_000, 1000.0);
        let mut direct = LoudnessMeter::new(48_000);
        push_in_chunks(&mut direct, &signal, 1024);
        let (mut fl, mut fr) = (KWeightingFilter::new(48_000), KWeightingFilter::new(48_000));
        let sub_len = (48_000.0 * SUBBLOCK_SEC) as usize;
        let mut triples = Vec::new();
        for chunk in signal.chunks_exact(sub_len * 2) {
            let (mut sl, mut sr) = (0.0f64, 0.0f64);
            for pair in chunk.chunks_exact(2) {
                let yl = fl.process(sanitize_sample(pair[0]));
                let yr = fr.process(sanitize_sample(pair[1]));
                sl += STEREO_WEIGHTS[0] * yl * yl;
                sr += STEREO_WEIGHTS[1] * yr * yr;
            }
            triples.push((sl, sr, sub_len as u32));
        }
        let mut via_energies = LoudnessMeter::new(48_000);
        via_energies.push_energies(&triples);
        via_energies.push_energies(&[(f64::NAN, -1.0, 0)]); // frames==0 skipped
        let want = direct.snapshot();
        let got = via_energies.snapshot();
        assert_close(got.momentary, want.momentary, 1e-9, "momentary parity");
        assert_close(got.short_term, want.short_term, 1e-9, "short-term parity");
        assert_close(
            got.integrated.expect("integrated"),
            want.integrated.expect("integrated"),
            1e-9,
            "integrated parity",
        );
    }

    #[test]
    fn readouts_appear_at_window_lengths() {
        let peak = 10f64.powf(-23.0 / 20.0);
        let signal = stereo_sine(peak, 3.1, 48_000, 1000.0);
        let mut meter = LoudnessMeter::new(48_000);
        // 0.3 s (3 sub-blocks): nothing complete yet.
        meter.push_block(&signal[..48_000 * 3 / 10 * 2]);
        let snap = meter.snapshot();
        assert_eq!(snap.momentary, f64::NEG_INFINITY);
        assert_eq!(snap.short_term, f64::NEG_INFINITY);
        assert_eq!(snap.integrated, None);
        // +0.1 s completes the first 400 ms block.
        meter.push_block(&signal[48_000 * 3 / 10 * 2..48_000 * 4 / 10 * 2]);
        let snap = meter.snapshot();
        assert_close(snap.momentary, -23.0, 0.5, "momentary at 0.4 s");
        assert!(snap.integrated.is_some());
        assert_eq!(snap.short_term, f64::NEG_INFINITY);
        // Remainder passes 3 s: short-term appears.
        meter.push_block(&signal[48_000 * 4 / 10 * 2..]);
        let snap = meter.snapshot();
        assert_close(snap.short_term, -23.0, 0.5, "short-term at 3.1 s");
    }

    #[test]
    fn short_term_absolute_gate_below_minus70() {
        // Stereo sine peaking at -75 dBFS reads ~-75 LUFS
        // momentary (ungated), but its 3 s short-term is gated to
        // -inf and no block passes the integrated absolute gate
        // (module deviation 1).
        let peak = 10f64.powf(-75.0 / 20.0);
        let signal = stereo_sine(peak, 3.2, 48_000, 1000.0);
        let mut meter = LoudnessMeter::new(48_000);
        push_in_chunks(&mut meter, &signal, 1024);
        let snap = meter.snapshot();
        assert_close(snap.momentary, -75.0, 0.5, "momentary -75 LUFS");
        assert_eq!(snap.short_term, f64::NEG_INFINITY);
        assert_eq!(snap.integrated, None);
    }

    #[test]
    fn gated_loudness_relative_and_absolute_gates() {
        let energy_of = |lufs: f64| lufs_to_energy(lufs);
        // Relative gate excludes the quiet tail: 9 blocks at
        // -20 LUFS + 1 at -40. Absolute-gated mean is -20.45 LUFS
        // (Python replica), so the relative gate sits at -30.45 LUFS
        // and the -40 block falls out; integrated is exactly -20.
        let mut levels = vec![energy_of(-20.0); 9];
        levels.push(energy_of(-40.0));
        assert_close(gated_loudness(&levels).unwrap(), -20.0, 1e-9, "rel gate excludes");
        // Both levels survive when the quiet ones are inside the
        // gate: 5x -20 + 5x -31 -> mean energy at -22.68 LUFS
        // (replica), relative gate -32.68 keeps the -31 blocks.
        let mut levels = vec![energy_of(-20.0); 5];
        levels.extend([energy_of(-31.0); 5]);
        assert_close(gated_loudness(&levels).unwrap(), -22.68, 0.01, "rel gate includes");
        // Absolute gate: -80 LUFS blocks never enter either pass.
        let levels = [energy_of(-80.0), energy_of(-80.0), energy_of(-20.0)];
        assert_close(gated_loudness(&levels).unwrap(), -20.0, 1e-9, "abs gate");
        // Nothing above the absolute gate -> None (web: -inf).
        assert_eq!(gated_loudness(&[]), None);
        assert_eq!(gated_loudness(&[0.0, 0.0]), None);
        assert_eq!(gated_loudness(&[energy_of(-75.0)]), None);
    }

    #[test]
    fn chunk_split_invariance() {
        let peak = 10f64.powf(-23.0 / 20.0);
        let signal = stereo_sine(peak, 1.3, 48_000, 1000.0);
        let mut whole = LoudnessMeter::new(48_000);
        whole.push_block(&signal);
        let mut chunked = LoudnessMeter::new(48_000);
        // Odd frame counts on purpose (trailing-sample rule is per
        // push, so pushes must stay frame-aligned): 1, 7, 1024, ...
        let mut at_frames = 0usize;
        let frame_sizes = [1usize, 7, 1024, 4800, 12345, 3, 999];
        let mut k = 0usize;
        while at_frames * 2 < signal.len() {
            let frames = frame_sizes[k % frame_sizes.len()];
            k += 1;
            let start = at_frames * 2;
            let end = ((at_frames + frames) * 2).min(signal.len());
            chunked.push_block(&signal[start..end]);
            at_frames = end / 2;
        }
        assert_eq!(chunked.snapshot(), whole.snapshot());
        assert_eq!(chunked.duration_sec(), whole.duration_sec());
    }

    #[test]
    fn reset_clears_everything() {
        let peak = 10f64.powf(-23.0 / 20.0);
        let mut meter = LoudnessMeter::new(48_000);
        push_in_chunks(&mut meter, &stereo_sine(peak, 1.0, 48_000, 1000.0), 1024);
        assert!(meter.snapshot().integrated.is_some());
        meter.reset();
        let snap = meter.snapshot();
        assert_eq!(snap.momentary, f64::NEG_INFINITY);
        assert_eq!(snap.short_term, f64::NEG_INFINITY);
        assert_eq!(snap.integrated, None);
        assert_eq!(meter.duration_sec(), 0.0);
    }

    #[test]
    fn sample_rate_zero_fallback_and_44k1_reads_same_sine() {
        assert_eq!(LoudnessMeter::new(0).sample_rate_hz(), DEFAULT_SAMPLE_RATE_HZ);
        // Rate independence (replica: 44.1 kHz reads within ~0.01 LU
        // of 48 kHz for the same signal).
        let peak = 10f64.powf(-23.0 / 20.0);
        let mut meter = LoudnessMeter::new(44_100);
        assert_eq!(meter.sample_rate_hz(), 44_100);
        push_in_chunks(&mut meter, &stereo_sine(peak, 1.5, 44_100, 1000.0), 1024);
        let snap = meter.snapshot();
        assert_close(snap.momentary, -23.0, 0.5, "44.1k momentary");
        assert_close(snap.integrated.unwrap(), -23.0, 0.5, "44.1k integrated");
    }

    #[test]
    fn non_finite_samples_are_silence_not_poison() {
        let mut meter = LoudnessMeter::new(48_000);
        let mut block = Vec::with_capacity(48_000);
        for _ in 0..24_000 {
            block.push(f32::NAN);
            block.push(f32::INFINITY);
        }
        meter.push_block(&block);
        let snap = meter.snapshot();
        assert_eq!(snap.momentary, f64::NEG_INFINITY);
        assert_eq!(snap.integrated, None);
        // And the meter still measures good audio afterwards.
        let peak = 10f64.powf(-23.0 / 20.0);
        push_in_chunks(&mut meter, &stereo_sine(peak, 1.0, 48_000, 1000.0), 1024);
        assert_close(meter.snapshot().momentary, -23.0, 0.5, "recovers after NaN");
    }
}
