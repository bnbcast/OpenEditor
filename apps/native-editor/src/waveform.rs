//! Audio waveform peaks: decode, bucketize, and paint.
//!
//! [`compute_peaks`] is the pure core (max absolute sample per bucket).
//! [`peaks_from_samples`] / [`peaks_from_stereo`] are pure slice-to-peaks
//! helpers with clamped, finite-sanitized magnitudes for callers that
//! already hold decoded samples (see their docs for how empty floor
//! ranges differ from [`compute_peaks`]). [`overview_columns`] /
//! [`overview_columns_for_width`] downsample peaks to one min/max
//! [`OverviewColumn`] per minimap pixel column (see their docs).
//! [`downsample_peaks`] reduces peaks to a shorter signed slice,
//! keeping each bucket's largest-magnitude element with its sign
//! (see its docs).
//! [`decode_peaks_for_media`] runs ffmpeg (resolved via
//! [`crate::export::ffmpeg_program`]; see `decode_program`) on a
//! background thread and sends the result over an
//! [`std::sync::mpsc`] channel; any failure
//! (spawn, read, non-zero exit, or the per-pass decode timeout —
//! [`DECODE_TIMEOUT_PER_PASS`] for each ffmpeg pass) yields an empty
//! `Vec` instead of an error so callers can simply render nothing until
//! peaks arrive. The decode
//! streams ffmpeg's stdout in bounded chunks through an incremental
//! bucketizer (see `decode_peaks_blocking`): retained memory is
//! O(buckets + chunk), never the whole decoded file.
//! [`spawn_mono_decode`] exposes the same mono 8 kHz `f32le` stream
//! as one collected `Vec<f32>` (capped at
//! [`MONO_DECODE_MAX_SAMPLES`]; empty on any failure, like the
//! peaks path) for callers that need the samples themselves —
//! beat detection (T2732) runs `markers::detect_beats` over them.
//! [`peaks_from_audio_file`] is the synchronous counterpart for callers
//! holding an explicit ffmpeg path: it decodes to a temporary stereo
//! 48 kHz WAV (see [`build_peaks_decode_args`]), reads it back with
//! `hound` through [`peaks_from_stereo`], and returns a `Result` instead
//! of empty-on-error; the temp WAV is deleted on every path after the
//! decode step. [`peaks_from_audio_file_with_timeout`] is its timed
//! counterpart (RUNNER-TIMEOUT-POLICY §8 P1-2): same exists-check,
//! argv, temp-WAV cleanup, and read-back, but only the decode spawn
//! is bounded by the caller's `timeout`.
//! [`render_waveform`] paints one centered bar per bucket, coloring bars
//! before the playhead (`progress01`) differently from those after it.
//! [`level_at_time`] is the pure bucket lookup behind the live level
//! meter: the peak magnitude at the playhead's bucket. [`render_meter`]
//! paints that level as a horizontal bar with green/yellow/red zones
//! (zone rects computed purely by [`meter_rects`]).
//! [`paint_waveform_overview`] paints [`overview_columns`] as a mirrored
//! minimap with a stroked viewport overlay (see its docs for geometry),
//! and [`paint_waveform_overview_in_rect`] paints the same into a
//! caller-supplied rect. [`overview_peaks_from_spans`] merges per-span
//! peaks into overview buckets over a total duration (see its docs).
//! [`waveform_scope_from_rgba`] builds the video waveform scope
//! ([`WaveformScopeData`]: per-channel counts binned by horizontal
//! position and Rec.709 luma, MIGRATION 3.3.8) and
//! [`paint_waveform_scope`] paints it as a log-scaled RGB overlay
//! (see their docs for geometry and normalization).
//!
//! Computed peaks can be cached in a JSON sidecar next to the media
//! file ([`peaks_cache_path`], [`PeaksCache`]) so a later session can
//! skip the decode entirely: [`save_peaks_cache`] writes the sidecar
//! with an atomic temp-sibling-plus-rename save, and
//! [`load_peaks_cache`] / [`cached_peaks_for_media`] read it back only
//! when it validates (current version, `peaks.len() == buckets`,
//! finite values, a still-current media fingerprint for v2
//! sidecars, and — for keyless v1 sidecars under
//! [`cached_peaks_for_media`] — no media file present to contradict
//! them). [`decode_peaks_for_media`] wires the sidecar into
//! the decode path on its worker thread (see that function for the
//! flow).
//!
//! Sidecar format v2 ([`PEAKS_CACHE_VERSION`]): a one-line header
//! carrying the version magic and the [`PeaksCacheKey`] fields the
//! peaks were computed from (path, modification time, length,
//! duration bits), followed by the JSON [`PeaksCache`] payload.
//! Legacy v1 sidecars (headerless JSON, `version == 1`) are still
//! readable via [`load_peaks_cache`] — they carry no fingerprint,
//! so no staleness check is possible for them there — while
//! [`cached_peaks_for_media`] trusts a keyless sidecar only when
//! the media file is absent (see its docs).
//!
//! A [`PeaksCacheKey`] (from [`cache_key_for`] /
//! [`cache_key_for_with_duration`]) fingerprints a media file by path,
//! modification time, length, and optional duration bits, so
//! `media_pool`/app-level caches can decide with
//! [`peaks_cache_stale`] / [`cache_key_matches`] whether peaks
//! computed earlier are still current without decoding. Since v2 the
//! sidecar header stores that key and the sidecar readers recompute
//! it. The decode worker stamps its sidecars with the *decoded*
//! duration (the probe-pass sample count at the mono 8 kHz decode
//! rate — see `decoded_duration_sec`); [`save_peaks_cache`] (whose
//! API carries no duration) still stamps bits `0`, and a caller
//! holding a probed duration can stamp it via
//! [`save_peaks_cache_with_duration`]. Duration bits `0` mean "no
//! duration known": [`cache_key_matches`] treats `0` as a wildcard
//! on either side, so legacy v2 sidecars stamped with `0` still
//! match duration-less readers (path/mtime/length decide), while
//! two different non-zero durations miss. Readers that know a
//! probed duration pass it via the `*_with_duration` variants
//! ([`cached_peaks_for_media_with_duration`],
//! [`load_peaks_cache_with_duration`],
//! [`peaks_cache_stale_with_duration`]).

use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, sync_channel, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use eframe::egui;
use serde::{Deserialize, Serialize};

/// Bar color for the already-played portion (`progress01`).
pub const PLAYED_COLOR: egui::Color32 = egui::Color32::from_rgb(0x34, 0xd3, 0x99);
/// Bar color for the not-yet-played portion.
pub const UNPLAYED_COLOR: egui::Color32 = egui::Color32::from_rgb(0x8a, 0x94, 0xa6);

/// Meter fill color in the green zone (`0.0..METER_YELLOW_START`).
pub const METER_GREEN_COLOR: egui::Color32 = egui::Color32::from_rgb(0x22, 0xc5, 0x5e);
/// Meter fill color in the yellow zone (`METER_YELLOW_START..METER_RED_START`).
pub const METER_YELLOW_COLOR: egui::Color32 = egui::Color32::from_rgb(0xfa, 0xcc, 0x15);
/// Meter fill color in the red (hot/clipping) zone (`METER_RED_START..=1.0`).
pub const METER_RED_COLOR: egui::Color32 = egui::Color32::from_rgb(0xef, 0x44, 0x44);
/// Meter track color behind the filled portion (legacy dark value;
/// paint actually uses [`WaveformSlabColors::meter_background`] from
/// [`waveform_slab_colors`], which equals this in the dark branch).
pub const METER_BACKGROUND_COLOR: egui::Color32 = egui::Color32::from_rgb(0x33, 0x3a, 0x45);
/// Level fraction at which the yellow zone starts.
pub const METER_YELLOW_START: f32 = 0.7;
/// Level fraction at which the red zone starts.
pub const METER_RED_START: f32 = 0.9;
/// Height (points) allocated by [`render_meter`].
pub const METER_HEIGHT: f32 = 12.0;

/// Theme-aware slab (track/background) colours for waveform paint
/// (T2257, theme audit finding 3): the meter track and the waveform
/// scope background — the two full-rect fills that used to hardcode
/// the dark slate [`METER_BACKGROUND_COLOR`] /
/// [`WAVEFORM_SCOPE_BACKGROUND_COLOR`] in both themes. T2355 adds
/// the overview minimap's min/max spans (and its center axis, which
/// shares the min colour): [`OVERVIEW_MIN_COLOR`] likewise stayed a
/// dark slate in the light theme.
/// Semantic/data colours are deliberately NOT in here: the played /
/// unplayed bars, the meter green/yellow/red zones, the overview
/// viewport stroke, and the scope's pure RGB channel paints keep
/// their hues in both themes (see [`waveform_slab_colors`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WaveformSlabColors {
    /// Meter track behind the filled portion ([`render_meter`]).
    pub(crate) meter_background: egui::Color32,
    /// Background slab behind the waveform-scope bins
    /// ([`paint_waveform_scope`]).
    pub(crate) scope_background: egui::Color32,
    /// Overview minimap inner `min` span and center axis (dark
    /// branch: the legacy [`OVERVIEW_MIN_COLOR`]; see
    /// [`paint_waveform_overview`]).
    pub(crate) overview_min: egui::Color32,
    /// Overview minimap full `max` span (dark branch:
    /// [`OVERVIEW_MAX_COLOR`], i.e. [`UNPLAYED_COLOR`]; see
    /// [`paint_waveform_overview`]).
    pub(crate) overview_max: egui::Color32,
}

/// Blend `color` toward black by `amount` (0 = unchanged, 1 = black);
/// the light-branch shading helper mirroring `timeline.rs`'s private
/// `darken` (T2235). Pure.
fn slab_darken(color: egui::Color32, amount: f32) -> egui::Color32 {
    let amount = amount.clamp(0.0, 1.0);
    let blend = |channel: u8| (channel as f32 * (1.0 - amount)).round().clamp(0.0, 255.0) as u8;
    egui::Color32::from_rgb(blend(color.r()), blend(color.g()), blend(color.b()))
}

/// Slab colours for the theme selected by `dark` (T2257): the dark
/// branch returns the EXACT legacy hardcoded colours (pixel-identical
/// dark rendering, pinned by
/// `waveform_slab_colors_dark_branch_equals_legacy_constants`); the
/// light branch seeds from [`egui::Visuals::light`] fields the way
/// `timeline_palette` (T2235) seeds its light surfaces —
/// `code_bg_color` darkened for the inset meter track,
/// `panel_fill` darkened for the large scope slab. T2355: the
/// overview fields follow the same pattern — dark branch the legacy
/// [`OVERVIEW_MIN_COLOR`] / [`OVERVIEW_MAX_COLOR`] (the latter being
/// [`UNPLAYED_COLOR`]), light branch `code_bg_color` darkened more
/// strongly (`0.30` for the lighter `max` reach, `0.50` for the
/// darker `min` core, so the min/max hierarchy is preserved) because
/// those 1px spans paint on the light ruler background. Callers
/// thread `ui.visuals().dark_mode` at paint entry. Pure.
pub(crate) fn waveform_slab_colors(dark: bool) -> WaveformSlabColors {
    if dark {
        WaveformSlabColors {
            meter_background: METER_BACKGROUND_COLOR,
            scope_background: WAVEFORM_SCOPE_BACKGROUND_COLOR,
            overview_min: OVERVIEW_MIN_COLOR,
            overview_max: OVERVIEW_MAX_COLOR,
        }
    } else {
        let visuals = egui::Visuals::light();
        WaveformSlabColors {
            meter_background: slab_darken(visuals.code_bg_color, 0.10),
            scope_background: slab_darken(visuals.panel_fill, 0.07),
            overview_min: slab_darken(visuals.code_bg_color, 0.50),
            overview_max: slab_darken(visuals.code_bg_color, 0.30),
        }
    }
}

/// Exclusive end of bucket `bucket` in the floor partition of
/// `total_samples` samples into `buckets` contiguous ranges:
/// `floor((bucket + 1) * total_samples / buckets)`. This is the `end`
/// half of [`compute_peaks`]'s original `start`/`end` slicing (the next
/// bucket's `start` is this bucket's `end`), so streaming through
/// [`PeakAccumulator`] lands every sample in exactly the bucket the
/// slice-based partition assigned it — including empty buckets when
/// `buckets > total_samples`, which the accumulator skips as it
/// advances.
///
/// Total (defensive hardening, T1042/T958 item 4): `buckets == 0`
/// returns `total_samples` — the boundary past the end, since no
/// bucket exists — instead of dividing by zero, and `total_samples
/// == 0` returns `0`. Callers still guard `buckets == 0` (those guards
/// remain harmless); for `buckets > 0` the formula is unchanged.
///
/// u128 intermediates keep `(bucket + 1) * total_samples` from
/// overflowing on any target.
fn bucket_boundary(bucket: usize, total_samples: u64, buckets: usize) -> u64 {
    if buckets == 0 {
        return total_samples;
    }
    if total_samples == 0 {
        return 0;
    }
    ((bucket as u128 + 1) * total_samples as u128 / buckets as u128) as u64
}

/// Incremental, streaming form of [`compute_peaks`]: fold samples in as
/// they arrive and read the peaks out at the end, retaining only one
/// running maximum per bucket — O(`buckets`) memory, no samples kept.
///
/// The accumulator is constructed with the *exact* total sample count
/// the stream will deliver, because the floor partition
/// (`start = i * n / buckets`) depends on `n`: bucket boundaries cannot
/// be assigned to early samples until `n` is known. (The decode path
/// obtains that count from a first streaming probe pass; see
/// `decode_peaks_blocking`.) Given the correct total,
/// [`PeakAccumulator::finish`] returns exactly what `compute_peaks`
/// returns for the concatenation of every chunk pushed, for any chunk
/// split (see the tests). Samples pushed beyond the promised total
/// fold into the last bucket; `buckets == 0` retains nothing and
/// always finishes empty.
pub(crate) struct PeakAccumulator {
    peaks: Vec<f32>,
    total_samples: u64,
    buckets: usize,
    /// Bucket the next sample belongs to.
    bucket: usize,
    /// Exclusive end index of `bucket` (start of the next bucket).
    bucket_end: u64,
    /// Samples seen so far.
    seen: u64,
}

impl PeakAccumulator {
    pub(crate) fn new(total_samples: u64, buckets: usize) -> Self {
        let bucket_end = if buckets == 0 {
            0
        } else {
            bucket_boundary(0, total_samples, buckets)
        };
        Self {
            peaks: vec![0.0_f32; buckets],
            total_samples,
            buckets,
            bucket: 0,
            bucket_end,
            seen: 0,
        }
    }

    /// Advances past every bucket that ends at or before `index`
    /// (skipping empty buckets, whose start equals their end).
    fn advance_to(&mut self, index: u64) {
        while self.bucket + 1 < self.buckets && index >= self.bucket_end {
            self.bucket += 1;
            self.bucket_end = bucket_boundary(self.bucket, self.total_samples, self.buckets);
        }
    }

    pub(crate) fn push_samples(&mut self, samples: &[f32]) {
        if self.buckets == 0 {
            self.seen += samples.len() as u64;
            return;
        }
        for &sample in samples {
            let index = self.seen;
            self.seen += 1;
            self.advance_to(index);
            // `f32::max` against the 0.0 seed drops NaN samples, exactly
            // as the slice-based partition did.
            let peak = &mut self.peaks[self.bucket];
            *peak = peak.max(sample.abs());
        }
    }

    pub(crate) fn finish(self) -> Vec<f32> {
        self.peaks
    }
}

/// Splits `samples` into `buckets` contiguous ranges and returns the
/// maximum absolute value in each range.
///
/// The result always has exactly `buckets` entries (`buckets == 0` yields
/// an empty vec). Empty input yields `buckets` zeros. When
/// `buckets > samples.len()`, ranges are floor-partitioned
/// (`start = i * len / buckets`), so some buckets are empty (0.0) and
/// every sample still lands in exactly one bucket. `NaN` samples never
/// raise a peak (`f32::max` against the 0.0 seed drops them).
///
/// Implemented by feeding the slice through `PeakAccumulator` in one
/// push, so the pure and streaming paths share a single implementation
/// of the bucket math and cannot drift apart.
pub fn compute_peaks(samples: &[f32], buckets: usize) -> Vec<f32> {
    if buckets == 0 {
        return Vec::new();
    }
    let mut accumulator = PeakAccumulator::new(samples.len() as u64, buckets);
    accumulator.push_samples(samples);
    accumulator.finish()
}

/// Absolute value of a finite sample; non-finite samples (`NaN`, `±inf`)
/// count as `0.0`, so they can never raise a peak.
fn finite_sample_abs(sample: f32) -> f32 {
    if sample.is_finite() {
        sample.abs()
    } else {
        0.0
    }
}

/// Sanitized peak of one channel in one bucket: the maximum finite
/// absolute sample in the bucket's floor-partition range
/// `[bucket * n / buckets, (bucket + 1) * n / buckets)`, clamped to
/// `0.0..=1.0` via `clamp01`. An empty range (possible when
/// `buckets > n`) falls back to the single sample at
/// `min(start, n - 1)`, sanitized the same way. An empty channel, or
/// `buckets == 0`, yields `0.0`. u128 intermediates keep the products
/// from overflowing on any target (as in `bucket_boundary`).
fn channel_bucket_peak(samples: &[f32], bucket: usize, buckets: usize) -> f32 {
    if samples.is_empty() || buckets == 0 {
        return 0.0;
    }
    let total = samples.len() as u128;
    let buckets = buckets as u128;
    let start = (bucket as u128 * total / buckets) as usize;
    let end = ((bucket as u128 + 1) * total / buckets) as usize;
    if start >= end {
        let index = start.min(samples.len() - 1);
        return clamp01(finite_sample_abs(samples[index]));
    }
    let mut peak = 0.0_f32;
    for &sample in &samples[start..end] {
        peak = peak.max(finite_sample_abs(sample));
    }
    clamp01(peak)
}

/// Pure peaks from mono samples: splits `samples` into `buckets`
/// contiguous floor-partition ranges — bucket `i` covers
/// `[i * n / buckets, (i + 1) * n / buckets)` in integer math, where
/// `n = samples.len()` — and returns one peak per bucket.
///
/// The result always has exactly `buckets` entries: `buckets == 0`
/// yields an empty vec, and empty input yields `vec![0.0; buckets]`.
/// A bucket's peak is the maximum absolute *finite* sample in its
/// range (non-finite samples count as `0.0`, including `±inf`),
/// clamped to `0.0..=1.0` via `clamp01`.
///
/// When `buckets > samples.len()`, some floor ranges are empty; an
/// empty range yields the sanitized, clamped absolute value of the
/// single sample at `min(start, n - 1)` rather than `0.0`. This is the
/// one deliberate divergence from [`compute_peaks`], whose empty
/// buckets are `0.0` and whose peaks are not clamped or
/// finite-sanitized (`+inf` propagates there): this helper is for
/// callers holding decoded samples who want render-ready peaks.
pub fn peaks_from_samples(samples: &[f32], buckets: usize) -> Vec<f32> {
    if buckets == 0 {
        return Vec::new();
    }
    if samples.is_empty() {
        return vec![0.0; buckets];
    }
    (0..buckets)
        .map(|bucket| channel_bucket_peak(samples, bucket, buckets))
        .collect()
}

/// Pure peaks from stereo samples: per bucket, the maximum of the two
/// channels' peaks (see [`peaks_from_samples`] for the range, empty
/// range, sanitizing, and clamping rules).
///
/// The channels are partitioned independently, each by its *own*
/// length, so `left.len()` may differ from `right.len()`; an empty
/// channel contributes `0.0` to every bucket. `buckets == 0` yields an
/// empty vec, and two empty channels yield `vec![0.0; buckets]`.
pub fn peaks_from_stereo(left: &[f32], right: &[f32], buckets: usize) -> Vec<f32> {
    if buckets == 0 {
        return Vec::new();
    }
    (0..buckets)
        .map(|bucket| {
            channel_bucket_peak(left, bucket, buckets)
                .max(channel_bucket_peak(right, bucket, buckets))
        })
        .collect()
}

/// Maximum number of columns [`overview_columns_for_width`] will
/// produce (4096): a width-derived column count is capped here so a
/// huge (but finite) pixel width cannot force an unbounded allocation
/// for the minimap. [`overview_columns`] itself takes an explicit
/// column count and is not capped.
pub const MAX_OVERVIEW_COLUMNS: usize = 4096;

/// One minimap/overview column: the smallest and largest sanitized
/// peak magnitudes in that column's range of the peaks slice (see
/// [`overview_columns`] for the partition and sanitizing rules).
/// Columns produced by those functions always satisfy
/// `0.0 <= min <= max <= 1.0`; this is a plain data struct, so a
/// hand-constructed value is not validated.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OverviewColumn {
    /// Smallest sanitized peak magnitude in the column's range.
    pub min: f32,
    /// Largest sanitized peak magnitude in the column's range.
    pub max: f32,
}

/// Sanitized overview value of one peak: the file's
/// `finite_sample_abs` convention (non-finite peaks — `NaN`, `±inf`
/// — count as `0.0`, never saturating to `1.0`) clamped to
/// `0.0..=1.0` via `clamp01`, exactly as in `channel_bucket_peak`.
/// Peaks are unsigned magnitudes in `0.0..=1.0`, so the absolute value
/// is the identity on well-formed input and only defensively folds
/// any stray signed entry to its magnitude.
fn overview_value(peak: f32) -> f32 {
    clamp01(finite_sample_abs(peak))
}

/// Overview column for one column of the same floor partition
/// [`peaks_from_samples`] uses: column `column` covers
/// `[column * n / columns, (column + 1) * n / columns)` in integer
/// math, where `n = peaks.len()` (u128 intermediates, as in
/// `channel_bucket_peak`). An empty range (possible when
/// `columns > n`) falls back to the single peak at
/// `min(start, n - 1)`, so `min == max` is that peak's sanitized
/// value. An empty `peaks`, or `columns == 0`, yields a zero column.
fn overview_column_at(peaks: &[f32], column: usize, columns: usize) -> OverviewColumn {
    if peaks.is_empty() || columns == 0 {
        return OverviewColumn {
            min: 0.0,
            max: 0.0,
        };
    }
    let total = peaks.len() as u128;
    let columns = columns as u128;
    let start = (column as u128 * total / columns) as usize;
    let end = ((column as u128 + 1) * total / columns) as usize;
    if start >= end {
        let value = overview_value(peaks[start.min(peaks.len() - 1)]);
        return OverviewColumn {
            min: value,
            max: value,
        };
    }
    let mut min = overview_value(peaks[start]);
    let mut max = min;
    for &peak in &peaks[start + 1..end] {
        let value = overview_value(peak);
        min = min.min(value);
        max = max.max(value);
    }
    OverviewColumn { min, max }
}

/// Pure minimap/overview data: splits `peaks` into `columns`
/// contiguous floor-partition ranges — column `i` covers
/// `[i * n / columns, (i + 1) * n / columns)` in integer math, where
/// `n = peaks.len()`, the same partitioning as [`peaks_from_samples`]
/// — and returns one [`OverviewColumn`] per column carrying the
/// minimum and maximum sanitized peak in its range, so a renderer can
/// draw each pixel column as a vertical span from `min` to `max`
/// (a spike inside a column shows up as `min < max` even when it
/// would be lost averaging or sampling a single peak).
///
/// The result always has exactly `columns` entries: `columns == 0`
/// yields an empty vec, and empty `peaks` yields `vec!` of
/// `columns` zero columns (`min == max == 0.0`). Each peak is
/// sanitized as in `channel_bucket_peak` (see `overview_value`):
/// non-finite peaks count as `0.0` — so a non-finite entry in a range
/// pulls that column's `min` to `0.0` rather than being skipped —
/// and finite magnitudes are clamped to `0.0..=1.0`, so every
/// returned column satisfies `0.0 <= min <= max <= 1.0`.
///
/// When `columns > peaks.len()`, some floor ranges are empty; an
/// empty range yields `min == max ==` the sanitized value of the
/// single peak at `min(start, n - 1)`, the same fallback sample
/// [`peaks_from_samples`] uses (rather than `0.0`).
pub fn overview_columns(peaks: &[f32], columns: usize) -> Vec<OverviewColumn> {
    if columns == 0 {
        return Vec::new();
    }
    if peaks.is_empty() {
        return vec![
            OverviewColumn {
                min: 0.0,
                max: 0.0
            };
            columns
        ];
    }
    (0..columns)
        .map(|column| overview_column_at(peaks, column, columns))
        .collect()
}

/// [`overview_columns`] sized to a pixel width: the column count is
/// `ceil(width_px.max(0.0)) as usize`, capped at
/// [`MAX_OVERVIEW_COLUMNS`] (4096), so fractional widths round up to
/// a whole pixel column and any finite width — however large —
/// yields at most 4096 columns. A non-finite width (`NaN`, `±inf`)
/// yields an empty vec (never the cap), and a finite negative or
/// zero width yields zero columns, hence also an empty vec; every
/// finite width otherwise delegates to [`overview_columns`] with the
/// computed count (including empty `peaks` -> zero columns).
pub fn overview_columns_for_width(peaks: &[f32], width_px: f32) -> Vec<OverviewColumn> {
    if !width_px.is_finite() {
        return Vec::new();
    }
    // Float-to-int conversion saturates, so a huge finite width
    // becomes `usize::MAX` here and is then brought down by the cap.
    let columns = width_px.max(0.0).ceil() as usize;
    let columns = columns.min(MAX_OVERVIEW_COLUMNS);
    overview_columns(peaks, columns)
}

/// Reduces `peaks` to `target_len` signed peaks, peak-preserving: a
/// spike inside a reduced bucket survives as that bucket's value
/// instead of being averaged or sampled away.
///
/// Partition: when `target_len < peaks.len()`, the slice is split
/// into `target_len` contiguous floor-partition ranges — bucket `i`
/// covers `[floor(i * n / target_len), floor((i + 1) * n /
/// target_len))` where `n = peaks.len()`, with the boundaries taken
/// from `bucket_boundary` (the same floor math as
/// [`compute_peaks`] and the waveform-scope x-bucket), so every peak
/// lands in exactly one bucket. Each bucket's value is the element
/// with the largest absolute value in its range, returned verbatim
/// so its sign is preserved. Buckets are scanned left to right and
/// a later element must be *strictly* larger in magnitude to win,
/// so ties in absolute value resolve to the first element that
/// achieves the maximum (first-wins).
///
/// Sanitizing: non-finite peaks (`NaN`, `±inf`) count as `0.0` and
/// can never win a bucket — `±inf` does not saturate to a peak — so
/// an all-non-finite bucket yields `0.0`. Finite values are not
/// clamped: a magnitude above `1.0` is preserved verbatim (unlike
/// the unsigned-magnitude helpers [`overview_columns`] /
/// [`peaks_from_samples`]).
///
/// Length edges: `target_len == 0` yields an empty vec.
/// `target_len >= peaks.len()` yields a sanitized clone of the
/// input element for element (non-finite entries become `0.0`),
/// with length `peaks.len()` — the result is never padded up to
/// `target_len`, so empty input yields an empty vec for any
/// `target_len`. Otherwise the result has exactly `target_len`
/// entries.
pub fn downsample_peaks(peaks: &[f32], target_len: usize) -> Vec<f32> {
    if target_len == 0 {
        return Vec::new();
    }
    if target_len >= peaks.len() {
        return peaks
            .iter()
            .map(|&peak| if peak.is_finite() { peak } else { 0.0 })
            .collect();
    }
    // Here `target_len < peaks.len()`, so every floor range is
    // non-empty. `bucket_boundary(bucket, ..)` is the exclusive end
    // of `bucket`; the previous bucket's end is this bucket's start.
    let total = peaks.len() as u64;
    let mut result = Vec::with_capacity(target_len);
    for bucket in 0..target_len {
        let start = if bucket == 0 {
            0
        } else {
            bucket_boundary(bucket - 1, total, target_len) as usize
        };
        let end = bucket_boundary(bucket, total, target_len) as usize;
        let mut best = 0.0_f32;
        let mut best_abs = 0.0_f32;
        for &peak in &peaks[start..end] {
            let sanitized = if peak.is_finite() { peak } else { 0.0 };
            let magnitude = sanitized.abs();
            // Strict `>` keeps the first element achieving the
            // maximum magnitude — ties are first-wins (see docs).
            if magnitude > best_abs {
                best_abs = magnitude;
                best = sanitized;
            }
        }
        result.push(best);
    }
    result
}

/// Sanitizes a span's start time for [`overview_peaks_from_spans`]:
/// `NaN`, `-inf`, and any negative start (including `-0.0`) collapse
/// to `0.0`. A finite positive start is kept verbatim, and `+inf` is
/// preserved (a span starting at `+inf` never covers a finite bucket
/// center, so it contributes nothing). This is a clamp of the start
/// to `>= 0.0`, not a clip of the span window: the sanitized span
/// occupies `[0.0, duration)` rather than the portion of the original
/// window that lay at or after `0.0`, so its peak slices are
/// re-anchored at the origin.
fn sanitize_span_start(start_sec: f32) -> f32 {
    if start_sec.is_nan() || start_sec <= 0.0 {
        0.0
    } else {
        start_sec
    }
}

/// One span fed to [`overview_peaks_from_spans`]: a `(start_sec,
/// duration_sec, peaks)` tuple, where `peaks[i]` covers span slice
/// `[i / peaks.len(), (i + 1) / peaks.len())` of the span's duration
/// (see that function for the sampling and sanitizing rules).
pub type OverviewPeakSpan<'a> = (f32, f32, &'a [f32]);

/// Pure overview peaks merged from per-span peaks over a total
/// duration: `spans` holds one `(start_sec, duration_sec, peaks)`
/// entry per span, where `peaks[i]` covers span slice
/// `[i / peaks.len(), (i + 1) / peaks.len())` of the span's duration
/// (so `peaks.len()` is the span's peak resolution, independent of
/// `buckets`). The result has exactly `buckets` entries, one per
/// bucket across `[0.0, total_duration_sec]`, for feeding straight
/// into [`overview_columns`] / [`paint_waveform_overview`] (e.g. one
/// span per timeline clip, merged into a single minimap).
///
/// Bucket sampling is by bucket *center*, not by bucket range (this
/// is the one deliberate divergence from [`peaks_from_samples`],
/// whose buckets take the maximum over their whole range): bucket
/// `b` samples time `t = (b + 0.5) / buckets * total_duration_sec`.
/// For each span covering `t` — the half-open window
/// `[start, start + duration)` after start sanitizing (see
/// `sanitize_span_start`), so a center exactly at a span's end
/// belongs to the next span or is uncovered — the local fraction
/// `(t - start) / duration` is clamped to `0.0..=1.0` via `clamp01`,
/// the index is `floor(fraction * peaks.len())` clamped to the last
/// peak, and that peak is sanitized as in `overview_value`
/// (`clamp01(finite_sample_abs(..))`: non-finite counts as `0.0`,
/// signs fold to magnitudes, finite values above `1.0` clamp to
/// `1.0`). The bucket is the maximum across covering spans, or
/// `0.0` when no usable span covers its center — gaps between spans
/// read as silence, and overlapping spans show whichever is louder
/// at that center.
///
/// Sanitizing: `buckets == 0` yields an empty vec; a non-finite or
/// non-positive `total_duration_sec` yields `vec![0.0; buckets]`.
/// A span is skipped entirely when its duration is non-finite or
/// `<= 0.0`, or when its peaks slice is empty. A span extending past
/// `total_duration_sec` still maps by its *original* duration (the
/// fraction is not re-based on the clipped window), so only the
/// slices that fall inside the total are ever sampled and the index
/// clamp covers any rounding at the last slice. Starts sanitize via
/// `sanitize_span_start` (negative/`NaN`/`-inf` -> `0.0`, `+inf`
/// preserved and therefore never covering).
pub fn overview_peaks_from_spans(
    spans: &[OverviewPeakSpan<'_>],
    total_duration_sec: f32,
    buckets: usize,
) -> Vec<f32> {
    if buckets == 0 {
        return Vec::new();
    }
    if !total_duration_sec.is_finite() || total_duration_sec <= 0.0 {
        return vec![0.0; buckets];
    }
    // Usable spans only: positive finite duration and at least one
    // peak to sample, with the start sanitized to `>= 0.0`.
    let usable: Vec<OverviewPeakSpan<'_>> = spans
        .iter()
        .filter_map(|&(start_sec, duration_sec, peaks)| {
            if !duration_sec.is_finite() || duration_sec <= 0.0 || peaks.is_empty() {
                None
            } else {
                Some((sanitize_span_start(start_sec), duration_sec, peaks))
            }
        })
        .collect();

    let mut result = Vec::with_capacity(buckets);
    for bucket in 0..buckets {
        let t = (bucket as f32 + 0.5) / buckets as f32 * total_duration_sec;
        let mut peak = 0.0_f32;
        for &(start_sec, duration_sec, span_peaks) in &usable {
            if t >= start_sec && t < start_sec + duration_sec {
                let fraction = clamp01((t - start_sec) / duration_sec);
                // `fraction` is in `0.0..=1.0`; `fraction == 1.0`
                // (the clamped end) floors to `len`, hence the clamp.
                let index =
                    ((fraction * span_peaks.len() as f32) as usize).min(span_peaks.len() - 1);
                peak = peak.max(clamp01(finite_sample_abs(span_peaks[index])));
            }
        }
        result.push(peak);
    }
    result
}

/// Minimap column color for the full mirrored `max` span of a column
/// (see [`paint_waveform_overview`]): reuses [`UNPLAYED_COLOR`], the
/// not-yet-played bar color, so the overview matches the main waveform
/// palette. Legacy dark value (T2355); paint actually uses
/// [`WaveformSlabColors::overview_max`] from [`waveform_slab_colors`],
/// which equals this in the dark branch.
pub const OVERVIEW_MAX_COLOR: egui::Color32 = UNPLAYED_COLOR;

/// Minimap column color for the inner mirrored `min` span of a column
/// (and the center axis; see [`paint_waveform_overview`]): a darker
/// slate than [`OVERVIEW_MAX_COLOR`], so the guaranteed minimum
/// magnitude reads as a darker core inside the lighter peak reach.
/// Legacy dark value (T2355); paint actually uses
/// [`WaveformSlabColors::overview_min`] from [`waveform_slab_colors`],
/// which equals this in the dark branch.
pub const OVERVIEW_MIN_COLOR: egui::Color32 = egui::Color32::from_rgb(0x4b, 0x55, 0x63);

/// Minimap viewport overlay color (see [`paint_waveform_overview`]):
/// reuses [`PLAYED_COLOR`], the already-played bar color, so the
/// visible-range outline stands out from the grey/dark column spans.
pub const OVERVIEW_VIEWPORT_COLOR: egui::Color32 = PLAYED_COLOR;

/// Stroke width (points) of the minimap viewport overlay drawn by
/// [`paint_waveform_overview`].
pub const OVERVIEW_VIEWPORT_STROKE_WIDTH: f32 = 1.0;

/// Pure viewport geometry behind [`paint_waveform_overview`]: the
/// `(x0, x1)` horizontal offsets of the visible-range overlay,
/// measured from the left edge of a box `size.x` wide (`size.y` is
/// ignored), as fractions of that width scaled back to points:
/// `x0 = size.x * lo`, `x1 = size.x * hi`.
///
/// Sanitizing: a non-finite or non-positive `size.x` yields `(0.0,
/// 0.0)`. Each of `view_start01` / `view_end01` is clamped to
/// `0.0..=1.0` via `clamp01` (`NaN` counts as `0.0`, `+inf` as `1.0`,
/// `-inf` as `0.0`), and the clamped pair is swapped when reversed, so
/// the result always satisfies `0.0 <= x0 <= x1 <= size.x` for a valid
/// width — including a degenerate `(x, x)` when the clamped range is
/// empty, which the painter then skips.
pub(crate) fn overview_viewport_rect(
    size: egui::Vec2,
    view_start01: f32,
    view_end01: f32,
) -> (f32, f32) {
    let width = if size.x.is_finite() && size.x > 0.0 {
        size.x
    } else {
        0.0
    };
    if width <= 0.0 {
        return (0.0, 0.0);
    }
    let start = clamp01(view_start01);
    let end = clamp01(view_end01);
    let (lo, hi) = if start <= end {
        (start, end)
    } else {
        (end, start)
    };
    (width * lo, width * hi)
}

/// Shared column-mirroring painter behind [`paint_waveform_overview`]
/// and [`paint_waveform_overview_in_rect`]: draws the center axis, one
/// mirrored min/max column per pixel (column count `ceil(width)`
/// capped at [`MAX_OVERVIEW_COLUMNS`], via [`overview_columns`]), and
/// the stroked viewport overlay into `rect` through `painter` (callers
/// pass `ui.painter().with_clip_rect(rect)`, so all drawing is clipped
/// to `rect`). The viewport offsets come from
/// `overview_viewport_rect(rect.size(), ..)`, i.e. adapted to the
/// rect's own width. A degenerate rect (non-finite or non-positive
/// width/height) paints nothing. The axis/`min`/`max` spans use
/// `colors.overview_min` / `colors.overview_max` (T2355; entry points
/// thread `waveform_slab_colors(ui.visuals().dark_mode)`); the
/// viewport stroke keeps [`OVERVIEW_VIEWPORT_COLOR`] in both themes.
fn paint_waveform_overview_painter(
    painter: &egui::Painter,
    rect: egui::Rect,
    peaks: &[f32],
    view_start01: f32,
    view_end01: f32,
    colors: WaveformSlabColors,
) {
    if !rect.width().is_finite()
        || !rect.height().is_finite()
        || rect.width() <= 0.0
        || rect.height() <= 0.0
    {
        return;
    }

    let center_y = rect.center().y;
    let half_height = rect.height() * 0.5;

    // Horizontal center axis the mirrored columns hang from.
    painter.line_segment(
        [
            egui::pos2(rect.left(), center_y),
            egui::pos2(rect.right(), center_y),
        ],
        egui::Stroke::new(1.0_f32, colors.overview_min),
    );

    // One overview column per pixel across the width, capped exactly
    // as in `overview_columns_for_width`.
    let column_count = (rect.width().ceil() as usize).min(MAX_OVERVIEW_COLUMNS);
    if column_count > 0 {
        let columns = overview_columns(peaks, column_count);
        let slot_width = rect.width() / column_count as f32;
        for (i, column) in columns.iter().enumerate() {
            let x = rect.left() + (i as f32 + 0.5) * slot_width;
            // `overview_columns` already guarantees
            // `0.0 <= min <= max <= 1.0`; clamp01/min/max keep the
            // spans ordered even so.
            let lo = clamp01(column.min).min(clamp01(column.max));
            let hi = clamp01(column.min).max(clamp01(column.max));
            painter.line_segment(
                [
                    egui::pos2(x, center_y - hi * half_height),
                    egui::pos2(x, center_y + hi * half_height),
                ],
                egui::Stroke::new(1.0_f32, colors.overview_max),
            );
            if lo > 0.0 {
                painter.line_segment(
                    [
                        egui::pos2(x, center_y - lo * half_height),
                        egui::pos2(x, center_y + lo * half_height),
                    ],
                    egui::Stroke::new(1.0_f32, colors.overview_min),
                );
            }
        }
    }

    // Visible-range overlay, painted last so it stays on top.
    let (view_x0, view_x1) = overview_viewport_rect(rect.size(), view_start01, view_end01);
    if view_x1 > view_x0 {
        let viewport_rect = egui::Rect::from_min_max(
            egui::pos2(rect.left() + view_x0, rect.top()),
            egui::pos2(rect.left() + view_x1, rect.bottom()),
        );
        painter.rect_stroke(
            viewport_rect,
            egui::Rounding::ZERO,
            egui::Stroke::new(OVERVIEW_VIEWPORT_STROKE_WIDTH, OVERVIEW_VIEWPORT_COLOR),
        );
    }
}

/// Paints a waveform minimap/overview of `peaks` into exactly `size`
/// points of `ui`, with the visible-range overlay
/// `[view_start01, view_end01]` stroked on top.
///
/// Layout follows [`render_waveform`]: the exact (sanitized) `size` is
/// allocated up front with
/// `ui.allocate_exact_size(size, egui::Sense::hover())`. A
/// non-finite or non-positive component of `size` sanitizes to `0`:
/// the zero size is still allocated and nothing is painted, so the
/// surrounding layout does not collapse or panic.
///
/// Columns: one column per pixel across the width — the column count
/// is `ceil(rect.width())` capped at [`MAX_OVERVIEW_COLUMNS`],
/// computed with [`overview_columns`] over `peaks`, so empty `peaks`
/// still yields a full row of zero columns. Internally this allocates
/// and then delegates to the shared painter behind
/// [`paint_waveform_overview_in_rect`] with the allocated rect, so
/// both entry points paint identically.
///
/// Geometry (mirrored magnitudes): peaks are unsigned magnitudes in
/// `0.0..=1.0` (sanitized by `overview_columns`), with no sign to
/// preserve, so each column is drawn symmetrically about the
/// horizontal center line (`center_y = rect.center().y`, spanning the
/// full width, painted first in the theme-aware
/// [`WaveformSlabColors::overview_min`] (dark branch:
/// [`OVERVIEW_MIN_COLOR`]) so silent columns still sit on the axis).
/// For column `i` at `x = rect.left() + (i + 0.5) * rect.width() /
/// columns`, with `half = rect.height() / 2`:
///
/// - the `max` span is a vertical `line_segment` from
///   `(x, center_y - max * half)` to `(x, center_y + max * half)` in
///   [`WaveformSlabColors::overview_max`] (dark branch:
///   [`OVERVIEW_MAX_COLOR`]) — the mirrored peak reach;
/// - the `min` span is then drawn on top as a vertical
///   `line_segment` from `(x, center_y - min * half)` to
///   `(x, center_y + min * half)` in the darker
///   [`WaveformSlabColors::overview_min`] (dark branch:
///   [`OVERVIEW_MIN_COLOR`]). Since `min <= max`, this inner segment
///   is a subset of the `max` span: a darker core of guaranteed
///   magnitude inside the lighter reach (when `min == max` it
///   coincides with the `max` span; when `min == 0` it is a point on
///   the center line and is skipped).
///
/// Viewport overlay: `overview_viewport_rect` (adapted to the
/// allocated rect's size) maps the clamped, order-swapped view range
/// to `(x0, x1)` offsets, and the rect from `(rect.left() + x0,
/// rect.top())` to `(rect.left() + x1, rect.bottom())` is stroked
/// last with [`OVERVIEW_VIEWPORT_COLOR`] via `rect_stroke` (skipped
/// when the clamped range is empty).
pub fn paint_waveform_overview(
    ui: &mut egui::Ui,
    peaks: &[f32],
    size: egui::Vec2,
    view_start01: f32,
    view_end01: f32,
) -> egui::Response {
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
    let sanitized_size = egui::vec2(width, height);
    let (rect, response) =
        ui.allocate_exact_size(sanitized_size, egui::Sense::hover());
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return response;
    }

    // Delegate to the shared painter (also behind
    // `paint_waveform_overview_in_rect`) with the allocated rect.
    let painter = ui.painter().with_clip_rect(rect);
    let slab_colors = waveform_slab_colors(ui.visuals().dark_mode);
    paint_waveform_overview_painter(
        &painter,
        rect,
        peaks,
        view_start01,
        view_end01,
        slab_colors,
    );
    response
}

/// Painter-based variant of [`paint_waveform_overview`]: paints the
/// same mirrored minimap of `peaks` with the visible-range overlay
/// `[view_start01, view_end01]` stroked on top, but into the
/// caller-supplied `rect` instead of allocating layout space. For
/// callers (e.g. a timeline minimap) that already own the rect — no
/// `allocate_exact_size` happens here, so reserve the space yourself
/// if the surrounding layout needs it.
///
/// Geometry, colors, and clipping mirror `paint_waveform_overview`
/// exactly (shared `paint_waveform_overview_painter`, with the
/// theme-aware overview colours threaded from
/// `ui.visuals().dark_mode` at this entry): drawing goes
/// through `ui.painter().with_clip_rect(rect)` — the center axis,
/// one mirrored min/max `line_segment` column per pixel across the
/// width (column count `ceil(rect.width())` capped at
/// [`MAX_OVERVIEW_COLUMNS`], via [`overview_columns`]), then the
/// viewport `rect_stroke` last, its offsets from
/// `overview_viewport_rect` adapted to `rect`'s own width
/// (`rect.size()`).
///
/// A degenerate `rect` — non-finite or non-positive width or height
/// — paints nothing.
pub fn paint_waveform_overview_in_rect(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    peaks: &[f32],
    view_start01: f32,
    view_end01: f32,
) {
    let painter = ui.painter().with_clip_rect(rect);
    let slab_colors = waveform_slab_colors(ui.visuals().dark_mode);
    paint_waveform_overview_painter(
        &painter,
        rect,
        peaks,
        view_start01,
        view_end01,
        slab_colors,
    );
}

// --- video waveform scope (MIGRATION 3.3.8) --------------------------------

/// Largest scope width or height (in bins, per axis) accepted by
/// [`waveform_scope_from_rgba`]: larger nonzero scope dimensions are
/// clamped down to this cap, bounding the bin grid at
/// `WAVEFORM_SCOPE_MAX_DIM * WAVEFORM_SCOPE_MAX_DIM` cells.
pub const WAVEFORM_SCOPE_MAX_DIM: u32 = 512;

/// Background painted behind the waveform-scope bins in
/// [`paint_waveform_scope`] (the same dark track as the histogram and
/// vectorscope scopes in `crate::color`; legacy dark value — paint
/// actually uses [`WaveformSlabColors::scope_background`] from
/// [`waveform_slab_colors`], which equals this in the dark branch).
pub const WAVEFORM_SCOPE_BACKGROUND_COLOR: egui::Color32 =
    egui::Color32::from_rgb(0x33, 0x3a, 0x45);
/// Paint color of the red channel counts in [`paint_waveform_scope`]
/// (the same pure red as the histogram's red curve; the per-bin alpha
/// carries the intensity, so overlapping channels blend additively-ish).
pub const WAVEFORM_SCOPE_RED_COLOR: egui::Color32 = egui::Color32::from_rgb(0xff, 0x00, 0x00);
/// Paint color of the green channel counts in [`paint_waveform_scope`]
/// (see [`WAVEFORM_SCOPE_RED_COLOR`]).
pub const WAVEFORM_SCOPE_GREEN_COLOR: egui::Color32 = egui::Color32::from_rgb(0x00, 0xff, 0x00);
/// Paint color of the blue channel counts in [`paint_waveform_scope`]
/// (see [`WAVEFORM_SCOPE_RED_COLOR`]).
pub const WAVEFORM_SCOPE_BLUE_COLOR: egui::Color32 = egui::Color32::from_rgb(0x00, 0x00, 0xff);

/// Video waveform-scope data (MIGRATION 3.3.8): per-channel pixel counts
/// binned by horizontal position and Rec.709 luma, as produced by
/// [`waveform_scope_from_rgba`] and painted by [`paint_waveform_scope`].
///
/// Layout: `width` is the number of horizontal (x) buckets and `height`
/// the number of vertical luma buckets, so a well-formed value has
/// `bins.len() == width * height` with the bin for x bucket `x` and
/// luma row `row` at `bin_index` — `row * width + x` — where luma row
/// `0` is black (the bottom of the scope when painted) and row
/// `height - 1` is white (the top). Each bin's `[u32; 3]` holds the
/// red, green, and blue counts of the pixels that landed in it: every
/// counted pixel contributes one count to each channel at its
/// `(x bucket, luma bucket)` position, so the three channels of a bin
/// built by [`waveform_scope_from_rgba`] are equal — the channels are
/// distinguished at paint time by their colors and by the per-channel
/// normalization (see [`paint_waveform_scope`]), and a hand-built value
/// may carry differing per-channel counts. This is a plain data
/// struct: a hand-constructed value is not validated until painted.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WaveformScopeData {
    /// Per-bin RGB pixel counts (`width * height` entries for
    /// [`waveform_scope_from_rgba`] results, indexed by `bin_index`;
    /// see the struct docs).
    pub bins: Vec<[u32; 3]>,
    /// Number of horizontal (x) buckets (the clamped scope width of
    /// [`waveform_scope_from_rgba`]; `0` for a default/empty value).
    pub width: u32,
    /// Number of vertical luma buckets (the clamped scope height of
    /// [`waveform_scope_from_rgba`]; `0` for a default/empty value).
    pub height: u32,
}

/// Rec.709 luma of one pixel as a float in `0.0..=255.0`:
/// `0.2126*R + 0.7152*G + 0.0722*B` with `R`/`G`/`B` the byte values as
/// floats (the same coefficients as `crate::color`'s histogram luma).
/// The coefficients sum to `1.0`, so black yields `0.0`, white yields
/// `255.0` (up to floating-point rounding), and any grey (`R == G ==
/// B`) yields that grey value. Unrounded — callers bucketize the float
/// directly (see [`waveform_scope_from_rgba`]).
pub(crate) fn luma709(r: u8, g: u8, b: u8) -> f32 {
    0.2126 * f32::from(r) + 0.7152 * f32::from(g) + 0.0722 * f32::from(b)
}

/// Index into [`WaveformScopeData::bins`] of x bucket `x_bucket` at
/// luma row `luma_row`: `luma_row * scope_width + x_bucket` (row-major
/// over the scope grid, luma row `0` = black/bottom first — see
/// [`WaveformScopeData`]). Assumes the in-range precondition
/// `x_bucket < scope_width` (and `luma_row` below the scope height);
/// the saturating arithmetic only guards against absurd out-of-range
/// inputs overflowing, never triggered for in-range buckets.
pub(crate) fn bin_index(x_bucket: u32, luma_row: u32, scope_width: u32) -> usize {
    (luma_row as usize)
        .saturating_mul(scope_width as usize)
        .saturating_add(x_bucket as usize)
}

/// X bucket (`0..scope_width`) of image column `x` of a `width`-column
/// frame: the floor partition `x * scope_width / width` (u64
/// intermediates), clamped to the last bucket. Assumes `width > 0` and
/// `scope_width > 0`, as checked by [`waveform_scope_from_rgba`].
fn waveform_scope_x_bucket(x: u32, width: u32, scope_width: u32) -> u32 {
    let bucket = (u64::from(x) * u64::from(scope_width) / u64::from(width)) as u32;
    bucket.min(scope_width - 1)
}

/// Luma row (`0..scope_height`, `0` = black/bottom) of a Rec.709 luma
/// value in `0.0..=255.0`: the value is scaled linearly onto
/// `0..=scope_height - 1` (`0 -> 0`, `255 -> scope_height - 1`, so the
/// endpoints are exact at every scope height), rounded to the nearest
/// row, and clamped into range (`NaN` counts as `0.0` via `clamp01`).
/// Assumes `scope_height > 0`, as checked by
/// [`waveform_scope_from_rgba`].
fn waveform_scope_luma_row(luma: f32, scope_height: u32) -> u32 {
    if scope_height <= 1 {
        return 0;
    }
    let scaled = clamp01(luma / 255.0) * (scope_height - 1) as f32;
    (scaled.round() as u32).min(scope_height - 1)
}

/// Log-scaled intensity (`0.0..=1.0`) of a bin count behind
/// [`paint_waveform_scope`]: `ln(1 + count) / ln(1 + max)`, so the
/// densest bin is `1.0` and sparse bins stay visible next to it (a
/// single count against a max of 100 still reads at ~0.15 rather than
/// the linear 0.01). `count == 0` or `max == 0` yields `0.0`; counts
/// above `max` saturate at `1.0`.
pub(crate) fn waveform_scope_intensity(count: u32, max: u32) -> f32 {
    if count == 0 || max == 0 {
        return 0.0;
    }
    let intensity = (1.0 + count as f32).ln() / (1.0 + max as f32).ln();
    clamp01(intensity)
}

/// Builds the [`WaveformScopeData`] of the `width` x `height` packed
/// RGBA frame in `rgba` (stride 4, byte order R, G, B, A; alpha
/// ignored), binned into a `scope_width` x `scope_height` scope grid:
///
/// - the horizontal bucket of a pixel is its image column floor-scaled
///   into `scope_width` buckets (`x * scope_width / width`, clamped to
///   the last bucket — see `waveform_scope_x_bucket`), so a frame wider
///   than the scope folds several columns per bucket;
/// - the vertical bucket is the pixel's Rec.709 luma row (`0` = black
///   at the bottom, `scope_height - 1` = white at the top — see
///   `waveform_scope_luma_row`), from `luma709`'s
///   `0.2126*R + 0.7152*G + 0.0722*B` (unrounded float, `0.0..=255.0`);
/// - each pixel adds one count to each of the bin's three channel
///   slots (`[red, green, blue]`, see [`WaveformScopeData`]) at
///   `bin_index(x_bucket, luma_row, scope_width)`, so every
///   channel's bins sum to `width * height`.
///
/// Sanitizing: returns `None` when `width`, `height`, `scope_width`,
/// or `scope_height` is `0`, when `width * height * 4` overflows
/// (checked arithmetic), or when `rgba` holds fewer than
/// `width * height * 4` bytes — the same buffer checks as
/// `crate::color`'s histogram/vectorscope builders. Nonzero scope
/// dimensions above [`WAVEFORM_SCOPE_MAX_DIM`] (512) are clamped down
/// to the cap and the clamped values are stored in the result (a
/// `1000`-wide scope request yields `width == 512`). Bytes beyond the
/// first `width * height` pixels — including a trailing incomplete
/// pixel — are ignored.
pub fn waveform_scope_from_rgba(
    rgba: &[u8],
    width: u32,
    height: u32,
    scope_width: u32,
    scope_height: u32,
) -> Option<WaveformScopeData> {
    if width == 0 || height == 0 || scope_width == 0 || scope_height == 0 {
        return None;
    }
    let pixel_count = (width as usize).checked_mul(height as usize)?;
    let byte_len = pixel_count.checked_mul(4)?;
    if rgba.len() < byte_len {
        return None;
    }
    let scope_width = scope_width.min(WAVEFORM_SCOPE_MAX_DIM);
    let scope_height = scope_height.min(WAVEFORM_SCOPE_MAX_DIM);
    // Both scope dimensions are `<= 512` here, so the product cannot
    // overflow.
    let bin_count = scope_width as usize * scope_height as usize;
    let mut data = WaveformScopeData {
        bins: vec![[0; 3]; bin_count],
        width: scope_width,
        height: scope_height,
    };
    for y in 0..height {
        for x in 0..width {
            let offset = (y as usize * width as usize + x as usize) * 4;
            let pixel = &rgba[offset..offset + 4];
            let (red, green, blue) = (pixel[0], pixel[1], pixel[2]);
            let x_bucket = waveform_scope_x_bucket(x, width, scope_width);
            let luma_row = waveform_scope_luma_row(luma709(red, green, blue), scope_height);
            let bin = &mut data.bins[bin_index(x_bucket, luma_row, scope_width)];
            bin[0] += 1;
            bin[1] += 1;
            bin[2] += 1;
        }
    }
    Some(data)
}

/// Paints the bins of `data` as filled cells over the
/// [`WaveformSlabColors::scope_background`] slab (dark branch: the
/// legacy [`WAVEFORM_SCOPE_BACKGROUND_COLOR`]) in an exact-size `size`
/// rect allocated with `ui.allocate_exact_size(size, egui::Sense::hover())`.
///
/// Geometry: the scope grid maps onto the rect column-by-column (x
/// bucket `0` at the left) and row-by-row with luma flipped to screen
/// space — luma row `0` (black) at the bottom, row `height - 1`
/// (white) at the top (the data's ascending luma axis, cf.
/// `crate::color::paint_vectorscope`'s Cr flip). Each bin is one cell
/// of `rect.width() / width` by `rect.height() / height` points.
///
/// Intensity: each channel's count is normalized by that channel's own
/// largest bin count — independently per channel, so a quiet channel's
/// trace stretches to full intensity even beside a dominant channel —
/// and mapped through a log scale (`waveform_scope_intensity`,
/// `ln(1 + count) / ln(1 + channel_max)`) to an alpha of `1..=255`
/// over the pure [`WAVEFORM_SCOPE_RED_COLOR`] /
/// [`WAVEFORM_SCOPE_GREEN_COLOR`] / [`WAVEFORM_SCOPE_BLUE_COLOR`]
/// bases. The three channel rects of a bin are drawn in R, G, B order
/// into the same cell, so egui's alpha blending layers them
/// additively-ish (mixed hues where several channels are dense).
/// Zero counts draw nothing.
///
/// A non-finite or non-positive `size` paints nothing and allocates
/// nothing. An inconsistent `data` (zero width/height, or
/// `bins.len() != width * height`) and an all-zero grid paint only the
/// background track.
pub fn paint_waveform_scope(ui: &mut egui::Ui, data: &WaveformScopeData, size: egui::Vec2) {
    if !size.x.is_finite() || !size.y.is_finite() || size.x <= 0.0 || size.y <= 0.0 {
        return;
    }
    let (rect, _response) = ui.allocate_exact_size(size, egui::Sense::hover());
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }
    let painter = ui.painter().with_clip_rect(rect);
    let slab_colors = waveform_slab_colors(ui.visuals().dark_mode);
    painter.rect_filled(rect, egui::Rounding::ZERO, slab_colors.scope_background);
    let expected_bins = (data.width as usize).checked_mul(data.height as usize);
    if data.width == 0 || data.height == 0 || expected_bins != Some(data.bins.len()) {
        return;
    }
    // Per-channel normalisers, computed independently (see doc).
    let mut channel_max = [0_u32; 3];
    for bin in &data.bins {
        for channel in 0..3 {
            channel_max[channel] = channel_max[channel].max(bin[channel]);
        }
    }
    if channel_max == [0; 3] {
        return;
    }
    let channel_colors = [
        WAVEFORM_SCOPE_RED_COLOR,
        WAVEFORM_SCOPE_GREEN_COLOR,
        WAVEFORM_SCOPE_BLUE_COLOR,
    ];
    let cell_width = rect.width() / data.width as f32;
    let cell_height = rect.height() / data.height as f32;
    for luma_row in 0..data.height {
        // Screen rows run top-to-bottom; data luma rows run
        // black-first, so the top edge is below the bottom by
        // `luma_row + 1` cells.
        let top = rect.bottom() - (luma_row + 1) as f32 * cell_height;
        for x_bucket in 0..data.width {
            let bin = data.bins[bin_index(x_bucket, luma_row, data.width)];
            let left = rect.left() + x_bucket as f32 * cell_width;
            let cell_rect = egui::Rect::from_min_size(
                egui::pos2(left, top),
                egui::vec2(cell_width, cell_height),
            );
            for channel in 0..3 {
                let intensity = waveform_scope_intensity(bin[channel], channel_max[channel]);
                if intensity <= 0.0 {
                    continue;
                }
                let alpha = ((intensity * 255.0).round() as i32).clamp(1, 255) as u8;
                let base = channel_colors[channel];
                let color =
                    egui::Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), alpha);
                painter.rect_filled(cell_rect, egui::Rounding::ZERO, color);
            }
        }
    }
}

/// Current on-disk version of a [`PeaksCache`] sidecar: format v2,
/// a magic header line storing the media fingerprint (see
/// [`PeaksCacheKey`]) followed by the JSON payload whose `version`
/// field is this value. Bump when the shape changes incompatibly.
/// [`load_peaks_cache`] accepts this version (with a valid,
/// still-current header) and the legacy headerless v1 payload
/// ([`PEAKS_CACHE_V1_VERSION`]); a headerless payload claiming this
/// version, like any other unknown version, is a miss.
pub const PEAKS_CACHE_VERSION: u32 = 2;

/// Legacy (v1) sidecar payload version: headerless
/// `{"version":1,"buckets":…,"peaks":[…]}` JSON, as written before
/// the v2 fingerprint header existed. Still readable via
/// [`load_peaks_cache`] without any staleness check (v1 stored no
/// fingerprint); [`cached_peaks_for_media`] trusts such a keyless
/// sidecar only when the media file is absent. New saves write it
/// only as a fallback when no current key can be computed (see
/// [`save_peaks_cache`]).
const PEAKS_CACHE_V1_VERSION: u32 = 1;

/// Magic prefix of the v2 sidecar header line: the first line of a
/// v2 file is `<magic> <header-json>` and every line after it is the
/// JSON [`PeaksCache`] payload. A file starting with this prefix is
/// parsed as v2 — a malformed header after the magic is a corrupt
/// header and a miss, never a fall-back to the legacy parse.
const PEAKS_CACHE_V2_MAGIC: &str = "openreel-peaks-cache-v2";

/// Maximum peaks sidecar size [`load_peaks_cache`] will read
/// (8 MiB, R1/R8 of `JSON-LIMITS-AUDIT.md`). A sidecar larger than
/// this (by `metadata` length, checked before any read) is a miss,
/// exactly like a missing/corrupt one. Real caches are one float per
/// bucket, so well under this bound.
pub const MAX_PEAKS_CACHE_BYTES: u64 = 8 * 1024 * 1024;

/// On-disk peaks sidecar for one media file: the bucketized peaks from
/// [`compute_peaks`] / [`decode_peaks_for_media`], so reopening a
/// project can render its waveform without decoding the media again.
///
/// Invariants of a *loadable* cache (enforced by [`load_peaks_cache`],
/// not by construction): `version == PEAKS_CACHE_VERSION` (v2, with a
/// valid header whose fingerprint still matches the media file) or
/// `version == PEAKS_CACHE_V1_VERSION` (legacy headerless v1),
/// `buckets > 0`, `peaks.len() == buckets`, and every peak finite.
/// [`save_peaks_cache`] stamps the current format version (keeping
/// `buckets`/`peaks` as given); a cache violating the invariants
/// simply will not load back.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PeaksCache {
    /// Sidecar payload version: [`PEAKS_CACHE_VERSION`] for v2
    /// (headered) sidecars, `1` for legacy headerless ones.
    pub version: u32,
    /// Number of buckets the peaks were computed at.
    pub buckets: usize,
    /// One peak magnitude per bucket (`peaks.len() == buckets`).
    pub peaks: Vec<f32>,
}

/// Sidecar cache path for `media_path`: `".peaks.json"` appended to the
/// *full* file name, in the same directory — `clip.wav` ->
/// `clip.wav.peaks.json`, `archive.tar.gz` ->
/// `archive.tar.gz.peaks.json`, extensionless `clip` ->
/// `clip.peaks.json`.
///
/// This deliberately does NOT use `Path::with_extension`, which would
/// replace the final extension wholesale (`clip.wav` ->
/// `clip.peaks.json`, `archive.tar.gz` -> `archive.tar.peaks.json`)
/// and could collide with the sidecar of a different media file. The
/// append-to-full-name style matches `crate::project_io`'s
/// `backup_path_for` (`<path>.bak`).
pub fn peaks_cache_path(media_path: &Path) -> PathBuf {
    let mut os_path = media_path.as_os_str().to_owned();
    os_path.push(".peaks.json");
    PathBuf::from(os_path)
}

/// v2 header payload (the JSON after [`PEAKS_CACHE_V2_MAGIC`] on the
/// first line): the [`PeaksCacheKey`] fields the peaks were computed
/// from. `modified_unix_nanos` is a decimal *string* because it is a
/// `u128`, which `serde_json::Value` numbers cannot hold; the other
/// fields fit `u64`/`u32`. `path` is the key's path as supplied,
/// lossily decoded (`to_string_lossy`) — the same conversion the
/// read-side recompute applies before comparing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct PeaksCacheV2Header {
    magic: String,
    version: u32,
    path: String,
    modified_unix_nanos: String,
    len_bytes: u64,
    duration_sec_bits: u64,
}

/// Header line (without the trailing newline) stamping `key`:
/// `<magic> <header-json>`.
fn peaks_cache_v2_header_line(key: &PeaksCacheKey) -> Result<String, String> {
    let header = PeaksCacheV2Header {
        magic: PEAKS_CACHE_V2_MAGIC.to_string(),
        version: PEAKS_CACHE_VERSION,
        path: key.path.to_string_lossy().into_owned(),
        modified_unix_nanos: key.modified_unix_nanos.to_string(),
        len_bytes: key.len_bytes,
        duration_sec_bits: key.duration_sec_bits,
    };
    let json = serde_json::to_string(&header).map_err(|err| err.to_string())?;
    Ok(format!("{PEAKS_CACHE_V2_MAGIC} {json}"))
}

/// The [`PeaksCacheKey`] stored in a parsed v2 `header`, or `None`
/// when the magic/version is wrong or a field does not parse (a
/// corrupt header is a cache miss, never an error).
fn peaks_cache_key_from_header(header: &PeaksCacheV2Header) -> Option<PeaksCacheKey> {
    if header.magic != PEAKS_CACHE_V2_MAGIC || header.version != PEAKS_CACHE_VERSION {
        return None;
    }
    Some(PeaksCacheKey {
        path: PathBuf::from(&header.path),
        modified_unix_nanos: header.modified_unix_nanos.parse().ok()?,
        len_bytes: header.len_bytes,
        duration_sec_bits: header.duration_sec_bits,
    })
}

/// Media path a sidecar at `path` belongs to, by stripping the
/// [`.peaks.json` suffix](peaks_cache_path) [`save_peaks_cache`]
/// documents: `clip.wav.peaks.json` -> `clip.wav`. `None` when `path`
/// is not UTF-8 or does not carry the suffix, so no key can be
/// derived for it.
fn media_path_from_peaks_cache_path(path: &Path) -> Option<PathBuf> {
    let text = path.to_str()?;
    let media = text.strip_suffix(".peaks.json")?;
    if media.is_empty() {
        return None;
    }
    Some(PathBuf::from(media))
}

/// Saves `cache` to `path` (see [`peaks_cache_path`] for the
/// conventional sidecar location), stamping the current media
/// fingerprint when one can be computed.
///
/// Format: when the media file this sidecar belongs to can be derived
/// from `path` (the [`.peaks.json` suffix](peaks_cache_path) is
/// stripped) and [`cache_key_for`] succeeds for it, the file is
/// written as v2 — a [`PEAKS_CACHE_V2_MAGIC`] header line storing
/// that key, followed by the JSON payload at
/// [`PEAKS_CACHE_VERSION`] — through a local atomic
/// temp-sibling-plus-rename write (a local writer is needed because
/// the header line precedes the JSON; overwriting a non-empty
/// sidecar first moves it to a rolling `<path>.bak`, as project
/// saves do). When no key can be computed (media missing, or `path`
/// is not a conventional sidecar name) the file falls back to the
/// legacy v1 layout — headerless JSON at version 1 through
/// `crate::project_io::save_project`'s atomic save — which readers
/// still accept (without a staleness check; see
/// [`load_peaks_cache`]). This fallback also keeps a save for a
/// not-yet-existing media path loadable, as v1 saves were. The
/// stamped key is duration-less (duration bits `0`, "unknown") —
/// this API carries no duration; see
/// [`save_peaks_cache_with_duration`] for stamping a caller-known
/// duration.
///
/// `buckets`/`peaks` are written as given (no validation here; the
/// payload `version` is stamped by the format written, not copied
/// from `cache`); see [`PeaksCache`] for the invariants
/// [`load_peaks_cache`] requires. Peaks produced by
/// [`compute_peaks`] are always finite magnitudes, which is the
/// input this is meant for — a non-finite peak would be serialized
/// by `serde_json` as `null` and the result would not load back.
///
/// # Errors
///
/// Returns `Err(String)` (the mapped `Display` of the underlying
/// serialization / filesystem failure) on any serialization or
/// filesystem failure; a failed save leaves any previous file at
/// `path` intact.
pub fn save_peaks_cache(path: &Path, cache: &PeaksCache) -> Result<(), String> {
    let key = media_path_from_peaks_cache_path(path)
        .and_then(|media_path| cache_key_for(&media_path));
    save_peaks_cache_with_key(path, cache, key.as_ref())
}

/// [`save_peaks_cache`] with a caller-known media duration stamped
/// into the v2 header: the key is derived from the media file this
/// sidecar belongs to (see [`save_peaks_cache`]) plus
/// `duration_sec` via [`cache_key_for_with_duration`], so a later
/// duration-aware reader ([`cached_peaks_for_media_with_duration`] /
/// [`load_peaks_cache_with_duration`]) misses when its probed
/// duration differs from this stamp, and hits on the same duration.
/// A duration of `0.0` or non-finite stamps bits `0` ("unknown") —
/// the legacy [`save_peaks_cache`] stamp — which matches any
/// duration-less reader (see [`cache_key_matches`]). Falls back to
/// the legacy v1 layout exactly when [`save_peaks_cache`] would (no
/// key derivable).
///
/// Callers holding a probed duration (e.g. `media_pool`'s
/// `MediaItem::duration_sec`, or a `MediaMetadata` duration) use
/// this entry point; the decode worker in
/// [`decode_peaks_for_media`] stamps the duration it decoded
/// instead (see `decoded_duration_sec`).
///
/// # Errors
///
/// Same contract as [`save_peaks_cache`].
pub fn save_peaks_cache_with_duration(
    path: &Path,
    cache: &PeaksCache,
    duration_sec: f64,
) -> Result<(), String> {
    let key = media_path_from_peaks_cache_path(path)
        .and_then(|media_path| cache_key_for_with_duration(&media_path, duration_sec));
    save_peaks_cache_with_key(path, cache, key.as_ref())
}

/// [`save_peaks_cache`] with an explicit fingerprint `key`: `Some`
/// stamps a v2 header from `key` (a caller holding a duration passes
/// [`cache_key_for_with_duration`] here; [`decode_peaks_for_media`]
/// passes its pre-decode key re-stamped with the decoded duration
/// by `peaks_cache_key_for_decoded`), `None` writes the legacy v1
/// layout. Internal: the public entry points derive their key from
/// the sidecar path.
fn save_peaks_cache_with_key(
    path: &Path,
    cache: &PeaksCache,
    key: Option<&PeaksCacheKey>,
) -> Result<(), String> {
    match key {
        Some(key) => {
            let header_line = peaks_cache_v2_header_line(key)?;
            let payload = PeaksCache {
                version: PEAKS_CACHE_VERSION,
                buckets: cache.buckets,
                peaks: cache.peaks.clone(),
            };
            let payload_text =
                serde_json::to_string(&payload).map_err(|err| err.to_string())?;
            let text = format!("{header_line}\n{payload_text}\n");
            write_peaks_cache_text_atomically(path, &text)
        }
        None => {
            let legacy = PeaksCache {
                version: PEAKS_CACHE_V1_VERSION,
                buckets: cache.buckets,
                peaks: cache.peaks.clone(),
            };
            let value = serde_json::to_value(&legacy).map_err(|err| err.to_string())?;
            crate::project_io::save_project(path, &value).map_err(|err| err.to_string())
        }
    }
}

/// Per-process counter making [`write_peaks_cache_text_atomically`]'s
/// temp siblings unique within a run (combined with the pid, as in
/// [`peaks_temp_wav_path`]).
static PEAKS_CACHE_WRITE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// `<path>.bak` for `path` (the rolling-backup style of
/// `crate::project_io::backup_path_for`).
fn peaks_cache_backup_path(path: &Path) -> PathBuf {
    let mut os_path = path.as_os_str().to_owned();
    os_path.push(".bak");
    PathBuf::from(os_path)
}

/// Renames `from` to `to`, retrying briefly on failure (the
/// transient access-denied class `crate::project_io`'s rename retry
/// covers on Windows).
fn rename_peaks_cache_with_retry(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut last_err = None;
    for attempt in 0..5 {
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(err) => {
                last_err = Some(err);
                if attempt < 4 {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
            }
        }
    }
    Err(last_err.expect("retry loop runs at least once"))
}

/// Atomically writes `text` to `path`: serialize-free (the caller
/// already built the string), write + sync a uniquely named temp
/// sibling in the destination directory (creating missing parents),
/// then rename over `path`. Overwriting an existing non-empty file
/// first moves it to `<path>.bak` (which also clears the target for
/// Windows, whose rename will not replace it); a failed final rename
/// restores the backup, so a failed save leaves any previous file
/// intact — the same contract [`save_peaks_cache`]'s legacy path
/// gets from `crate::project_io::save_project`.
fn write_peaks_cache_text_atomically(path: &Path, text: &str) -> Result<(), String> {
    use std::io::Write;

    let parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    };
    std::fs::create_dir_all(&parent).map_err(|err| err.to_string())?;

    let counter = PEAKS_CACHE_WRITE_COUNTER.fetch_add(1, Ordering::SeqCst);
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
        return Err(err.to_string());
    }

    let target_has_content = match std::fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => metadata.len() > 0,
        Ok(_) => {
            let _ = std::fs::remove_file(&temp_path);
            return Err(format!(
                "peaks cache save target is not a regular file: {}",
                path.display()
            ));
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
        Err(err) => {
            let _ = std::fs::remove_file(&temp_path);
            return Err(err.to_string());
        }
    };

    if target_has_content {
        let backup_path = peaks_cache_backup_path(path);
        if let Err(err) = rename_peaks_cache_with_retry(path, &backup_path) {
            let _ = std::fs::remove_file(&temp_path);
            return Err(err.to_string());
        }
        match rename_peaks_cache_with_retry(&temp_path, path) {
            Ok(()) => Ok(()),
            Err(err) => {
                // Restore the previous sidecar from the backup so the
                // failed save leaves it intact, as documented.
                if rename_peaks_cache_with_retry(&backup_path, path).is_err() {
                    let _ = std::fs::copy(&backup_path, path);
                }
                let _ = std::fs::remove_file(&temp_path);
                Err(err.to_string())
            }
        }
    } else {
        // No target, or an existing empty one (a Windows rename will
        // not replace even an empty destination): clear an empty
        // target first, then rename the temp sibling into place.
        if path.exists() {
            let _ = std::fs::remove_file(path);
        }
        match rename_peaks_cache_with_retry(&temp_path, path) {
            Ok(()) => Ok(()),
            Err(err) => {
                let _ = std::fs::remove_file(&temp_path);
                Err(err.to_string())
            }
        }
    }
}

/// Whether `cache` satisfies the shared payload invariants at
/// `expected_version`: `buckets > 0`, `peaks.len() == buckets`, and
/// every peak finite.
fn peaks_cache_payload_valid(cache: &PeaksCache, expected_version: u32) -> bool {
    cache.version == expected_version
        && cache.buckets > 0
        && cache.peaks.len() == cache.buckets
        && cache.peaks.iter().all(|peak| peak.is_finite())
}

/// Parsed sidecar payload plus its stamped v2 fingerprint key
/// (`None` for legacy v1), as returned by the sidecar text parser
/// and its capped loader below.
type ParsedPeaksCache = (PeaksCache, Option<PeaksCacheKey>);

/// Parses sidecar `text` into its payload and, for v2, its stamped
/// fingerprint. `None` — a miss, never an error — when the text is
/// neither format or fails validation:
///
/// - v2 (starts with [`PEAKS_CACHE_V2_MAGIC`]): the first line must
///   be `<magic> <header-json>` ([`peaks_cache_key_from_header`]) and
///   the remainder a [`PeaksCache`] payload at
///   [`PEAKS_CACHE_VERSION`]. A corrupt header (unparseable, wrong
///   magic/version, missing or ill-typed fields, no payload line) is
///   a miss, exactly like a payload failure. The returned key is
///   *not* yet checked against the media file — that is the
///   caller's recompute step (see [`load_peaks_cache`] /
///   [`cached_peaks_for_media`]).
/// - v1 legacy (anything else): the whole text must be a headerless
///   [`PeaksCache`] payload at version 1, returned with no key —
///   at this layer accepted as-is, since v1 stored no fingerprint
///   to check; callers may still gate a keyless payload (see
///   [`cached_peaks_for_media`]). A headerless payload claiming
///   version 2 (or any other version) is a miss.
fn parse_peaks_cache_text(text: &str) -> Option<ParsedPeaksCache> {
    if text.starts_with(PEAKS_CACHE_V2_MAGIC) {
        let (header_line, payload_text) = text.split_once('\n')?;
        let header_json = header_line
            .strip_prefix(PEAKS_CACHE_V2_MAGIC)
            .unwrap_or_default()
            .trim();
        let header: PeaksCacheV2Header = serde_json::from_str(header_json).ok()?;
        let key = peaks_cache_key_from_header(&header)?;
        let cache: PeaksCache = serde_json::from_str(payload_text).ok()?;
        if !peaks_cache_payload_valid(&cache, PEAKS_CACHE_VERSION) {
            return None;
        }
        Some((cache, Some(key)))
    } else {
        let cache: PeaksCache = serde_json::from_str(text).ok()?;
        if !peaks_cache_payload_valid(&cache, PEAKS_CACHE_V1_VERSION) {
            return None;
        }
        Some((cache, None))
    }
}

/// Loads and validates the peaks cache at `path`.
///
/// Returns `None` — never panics, never a partial result — when the
/// file is missing/unreadable, is larger than
/// [`MAX_PEAKS_CACHE_BYTES`] (checked via `metadata` before any
/// read, so an oversize planted sidecar is never materialized),
/// is not a [`PeaksCache`] document of a known format, or fails
/// validation (`buckets == 0`, `peaks.len() != buckets`, or any
/// non-finite peak). A corrupt, oversize, or stale sidecar is
/// indistinguishable from no sidecar, so callers can simply fall
/// back to decoding.
///
/// Format handling: a v2 sidecar's payload is trusted only when the
/// fingerprint in its header still matches the media file it names
/// — the key is recomputed with [`cache_key_for`] from the header's
/// path and compared with [`cache_key_matches`]; a mismatch (media
/// edited, replaced, or gone) or an unreadable recompute is a miss,
/// not an error, as is a corrupt header. The recompute is
/// duration-less (duration bits `0` = "unknown"), and
/// [`cache_key_matches`] treats `0` as a wildcard on either side,
/// so this reader accepts both legacy v2 headers stamped with `0`
/// and decode-stamped headers carrying a real duration — path,
/// mtime, and length decide. A caller holding a probed duration
/// can additionally enforce it via
/// [`load_peaks_cache_with_duration`]. A legacy v1 sidecar
/// (headerless, `version == 1`) is accepted with no fingerprint
/// check: its values are taken at face value, the documented
/// legacy behaviour until it is overwritten by a v2 save.
pub fn load_peaks_cache(path: &Path) -> Option<PeaksCache> {
    load_peaks_cache_with_cap(path, MAX_PEAKS_CACHE_BYTES)
}

/// [`load_peaks_cache`] with a caller-known (probed) media
/// duration: the header fingerprint is recomputed with
/// [`cache_key_for_with_duration`] from the header's path, so a
/// sidecar stamped with a different non-zero duration misses
/// (desired — the peaks were computed from a different-length
/// decode), while a sidecar stamped with bits `0` (legacy v2, or
/// [`save_peaks_cache`]) or a `0.0`/non-finite `duration_sec` here
/// (bits `0`, "unknown") matches on path/mtime/length alone (see
/// [`cache_key_matches`]). Note the comparison is bit-exact: a
/// container-probed duration that differs from the decode worker's
/// stamped sample-count duration by even a few samples misses
/// here (a safe false miss — the caller falls back to decoding),
/// so callers should pass a duration obtained the same way the
/// sidecar was stamped when they need hits, not just vetoes.
///
/// # Errors
///
/// Same contract as [`load_peaks_cache`] (`None`, never a panic).
pub fn load_peaks_cache_with_duration(
    path: &Path,
    duration_sec: f64,
) -> Option<PeaksCache> {
    load_peaks_cache_with_cap_and_bits(
        path,
        MAX_PEAKS_CACHE_BYTES,
        peaks_duration_sec_bits(duration_sec),
    )
}

/// [`load_peaks_cache`] with an explicit byte cap, factored out so
/// tests can exercise the oversize rejection with a small cap
/// instead of writing >8 MiB.
fn load_peaks_cache_with_cap(path: &Path, cap: u64) -> Option<PeaksCache> {
    load_peaks_cache_with_cap_and_bits(path, cap, 0)
}

/// [`load_peaks_cache_with_cap`] recomputing the header fingerprint
/// with `duration_sec_bits` instead of the duration-less `0`.
fn load_peaks_cache_with_cap_and_bits(
    path: &Path,
    cap: u64,
    duration_sec_bits: u64,
) -> Option<PeaksCache> {
    let (cache, key) = load_peaks_cache_parsed_with_cap(path, cap)?;
    if let Some(header_key) = key {
        let current = peaks_cache_key_with_bits(&header_key.path, duration_sec_bits)?;
        if !cache_key_matches(&header_key, &current) {
            return None;
        }
    }
    Some(cache)
}

/// [`load_peaks_cache_with_cap`] without the v2 fingerprint check:
/// the parsed payload plus its stamped key (`None` for legacy v1),
/// shared with [`cached_peaks_for_media`], which recomputes the key
/// from its own media-path argument instead of the header's.
fn load_peaks_cache_parsed_with_cap(
    path: &Path,
    cap: u64,
) -> Option<ParsedPeaksCache> {
    if std::fs::metadata(path).ok()?.len() > cap {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    parse_peaks_cache_text(&text)
}

/// The cached peaks for `media_path` at exactly `buckets` buckets, if a
/// valid sidecar exists at [`peaks_cache_path`]: loads the cache and
/// requires its bucket count to match `buckets` (peaks computed at a
/// different resolution cannot be resampled without redoing the
/// bucketization, so a mismatch is a miss, not a conversion).
///
/// For a v2 sidecar the header fingerprint is also recomputed from
/// `media_path` itself ([`cache_key_for`]) and must match — path,
/// modification time, and length exactly, duration bits per
/// [`cache_key_matches`] (this recompute is duration-less, bits
/// `0` = "unknown", a wildcard, so both legacy `0`-bit headers and
/// decode-stamped real-duration headers can hit here) — so peaks
/// computed from an earlier state of the file, a copied sidecar, or
/// a missing/unreadable recompute are all a miss, indistinguishable
/// from no sidecar. A legacy v1 sidecar carries no
/// fingerprint and is accepted on bucket count alone only when
/// `media_path` does not exist — with no current file to contradict
/// it (offline, cache-only rendering, as [`load_peaks_cache`] still
/// reads v1 at face value). When the media file is present a
/// keyless sidecar always misses: it may have been computed from an
/// earlier file replaced at this path, and a miss makes the decode
/// worker re-decode and re-stamp a v2 sidecar (see
/// [`decode_peaks_for_media`]).
///
/// `buckets == 0` is always a miss.
pub fn cached_peaks_for_media(media_path: &Path, buckets: usize) -> Option<Vec<f32>> {
    cached_peaks_for_media_with_bits(media_path, buckets, 0)
}

/// [`cached_peaks_for_media`] with a caller-known (probed) media
/// duration: the header fingerprint is recomputed with
/// [`cache_key_for_with_duration`], so a sidecar stamped with a
/// different non-zero duration misses (desired), while a `0`-bit
/// stamp on either side (legacy v2 / [`save_peaks_cache`], or a
/// `0.0`/non-finite `duration_sec` here) matches on
/// path/mtime/length alone — see [`cache_key_matches`] and the
/// bit-exactness note on [`load_peaks_cache_with_duration`].
pub fn cached_peaks_for_media_with_duration(
    media_path: &Path,
    buckets: usize,
    duration_sec: f64,
) -> Option<Vec<f32>> {
    cached_peaks_for_media_with_bits(
        media_path,
        buckets,
        peaks_duration_sec_bits(duration_sec),
    )
}

/// [`cached_peaks_for_media`] recomputing the header fingerprint
/// with `duration_sec_bits` instead of the duration-less `0`.
fn cached_peaks_for_media_with_bits(
    media_path: &Path,
    buckets: usize,
    duration_sec_bits: u64,
) -> Option<Vec<f32>> {
    if buckets == 0 {
        return None;
    }
    let (cache, key) = load_peaks_cache_parsed_with_cap(
        &peaks_cache_path(media_path),
        MAX_PEAKS_CACHE_BYTES,
    )?;
    match key {
        Some(header_key) => {
            let current = peaks_cache_key_with_bits(media_path, duration_sec_bits)?;
            if !cache_key_matches(&header_key, &current) {
                return None;
            }
        }
        None => {
            // Keyless v1 sidecar: no fingerprint to compare, so it
            // is trusted only when there is no media file to
            // contradict it. With the media present it must miss —
            // it could predate a replacement at this path — and the
            // decode worker's re-decode re-stamps it as v2.
            if media_path.exists() {
                return None;
            }
        }
    }
    if cache.buckets != buckets {
        return None;
    }
    Some(cache.peaks)
}

/// Fingerprint of a media file for peaks-caching callers
/// (`media_pool`/app-level caches): a key says *which file state* a
/// set of peaks was computed from, so a caller holding peaks in
/// memory (or elsewhere) can tell whether they are still current
/// via [`cache_key_matches`] / [`peaks_cache_stale`] without
/// decoding anything. Since v2 the on-disk sidecar header also
/// stores this key (see [`load_peaks_cache`]); legacy v1 sidecars
/// store only peaks/buckets and carry no key.
///
/// Equality is the derived `PartialEq`: every field must match for
/// two keys to be the same cache entry — keys carrying different
/// durations are different *values* (`one != two` for 1.5 s vs
/// 2.5 s). Cache *matching* ([`cache_key_matches`]) is deliberately
/// looser on the duration field only (see its docs). `path` is
/// stored exactly as supplied to the constructor (not
/// canonicalized), so the same file reached through a different
/// path spelling yields a different key. `duration_sec_bits == 0`
/// means "no duration known" — it is also the bits of `0.0` and the
/// mapped value for a non-finite duration (see
/// [`cache_key_for_with_duration`]), so those cases are
/// indistinguishable by design.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PeaksCacheKey {
    /// Media path as supplied by the caller (see the type doc on
    /// path-spelling sensitivity).
    pub path: PathBuf,
    /// Last-modification time as nanoseconds since the Unix epoch
    /// (`metadata.modified()` duration since epoch, via
    /// `Duration::as_nanos`).
    pub modified_unix_nanos: u128,
    /// File length in bytes (`metadata.len()`).
    pub len_bytes: u64,
    /// Duration in seconds as `f64::to_bits` (see
    /// [`cache_key_for_with_duration`]; the decode worker stamps
    /// its decoded sample-count duration); `0` when no duration is
    /// known ([`cache_key_for`], the legacy v2 stamp) or the
    /// supplied duration was non-finite. In [`cache_key_matches`]
    /// `0` is a wildcard — "unknown" makes no duration claim — so a
    /// `0`-bit key matches a real-duration key on the other fields.
    pub duration_sec_bits: u64,
}

/// Shared constructor behind [`cache_key_for`] and
/// [`cache_key_for_with_duration`]: `fs::metadata` (follows
/// symlinks), mtime as nanos since the Unix epoch, and length.
/// `None` on any failure — metadata error, an unavailable mtime, or
/// an mtime before the Unix epoch — never a panic.
fn peaks_cache_key_with_bits(path: &Path, duration_sec_bits: u64) -> Option<PeaksCacheKey> {
    let metadata = std::fs::metadata(path).ok()?;
    let modified_unix_nanos = metadata
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    Some(PeaksCacheKey {
        path: path.to_path_buf(),
        modified_unix_nanos,
        len_bytes: metadata.len(),
        duration_sec_bits,
    })
}

/// Cache key for the media file at `path`, with no duration known
/// (`duration_sec_bits == 0`; see [`PeaksCacheKey`]).
///
/// Built from `fs::metadata` alone — path, mtime as nanoseconds
/// since the Unix epoch, and length — and returns `None` on any
/// error (missing/unreadable file, unavailable mtime, or an mtime
/// before the Unix epoch), never panicking. While the file is
/// unchanged, repeated calls with the same path spelling return
/// equal keys; appending/replacing the file changes the length
/// and/or mtime, hence the key.
pub fn cache_key_for(path: &Path) -> Option<PeaksCacheKey> {
    peaks_cache_key_with_bits(path, 0)
}

/// [`cache_key_for`] with a caller-provided media duration: the
/// duration is known to the caller (e.g. from `media_pool`'s probe)
/// but not derivable from `fs::metadata`, so it is supplied here and
/// stored as `duration_sec.to_bits()` — bit-exact, including the
/// sign of `-0.0` — whenever it is finite.
///
/// A non-finite duration (`NaN`, `±inf`) maps to `0` bits, the same
/// value as an unknown duration ([`cache_key_for`]) and as `0.0`:
/// a non-finite/unknown duration is not a usable fingerprint
/// component, and colliding at `0` keeps such keys comparable
/// rather than poisoning the cache with per-value NaN bit patterns.
/// Returns `None` exactly when [`cache_key_for`] would.
pub fn cache_key_for_with_duration(path: &Path, duration_sec: f64) -> Option<PeaksCacheKey> {
    peaks_cache_key_with_bits(path, peaks_duration_sec_bits(duration_sec))
}

/// Duration fingerprint bits for `duration_sec`: `to_bits()` when
/// finite (bit-exact, including the sign of `-0.0`), else `0` —
/// the "no duration known" value shared with [`cache_key_for`]
/// and `0.0`. The single mapping behind
/// [`cache_key_for_with_duration`], the duration-aware readers,
/// and the decode worker's stamp (see `decoded_duration_sec`),
/// so writers and readers can never disagree on the encoding.
/// Pure; unit-tested via [`cache_key_for_with_duration`].
fn peaks_duration_sec_bits(duration_sec: f64) -> u64 {
    if duration_sec.is_finite() {
        duration_sec.to_bits()
    } else {
        0
    }
}

/// Whether two [`PeaksCacheKey`]s identify the same cached peaks.
///
/// Path, mtime, and length must match exactly. Duration bits are
/// the one deliberate loosening vs the derived `PartialEq` (keys
/// as *values* still differ by duration — `a != b` — and `Hash`
/// is unchanged): bits `0` mean "no duration known"
/// ([`cache_key_for`], a legacy v2 header, `0.0`, or a non-finite
/// duration), so `0` on *either* side is a wildcard that makes no
/// duration claim and cannot veto the match. That is the
/// back-compat rule that lets a legacy `0`-bit sidecar match an
/// unknown-duration reader, a decode-stamped real-duration
/// sidecar match a duration-less reader, and a legacy sidecar
/// match a duration-aware reader — in each case
/// path/mtime/length decide. Two different *non-zero* durations
/// are real, contradictory claims and never match (desired: the
/// peaks came from a differently-long decode).
///
/// Note matching is therefore not transitive: a `0`-bit key
/// matches both a 1.5 s and a 2.5 s key, which do not match each
/// other. It is symmetric and reflexive, which is all the cache
/// call sites (header key vs recomputed key) rely on. Call sites
/// read as a cache check rather than a bare equality, and the
/// comparison has one documented home here.
pub fn cache_key_matches(a: &PeaksCacheKey, b: &PeaksCacheKey) -> bool {
    a.path == b.path
        && a.modified_unix_nanos == b.modified_unix_nanos
        && a.len_bytes == b.len_bytes
        && (a.duration_sec_bits == 0
            || b.duration_sec_bits == 0
            || a.duration_sec_bits == b.duration_sec_bits)
}

/// Whether the peaks fingerprinted by `cached` are stale for the
/// media file at `path`: `true` unless recomputing the key for
/// `path` ([`cache_key_for`]) succeeds and matches `cached` per
/// [`cache_key_matches`] — so a missing/unreadable file (recompute
/// yields `None`) is stale, as is any mtime/length/path change.
///
/// The recompute is duration-less (bits `0`), which under
/// [`cache_key_matches`] is a wildcard: a `cached` key carrying a
/// real duration (e.g. a decode-stamped sidecar header) is *not*
/// false-stale here — duration alone never makes it stale, and
/// mtime/length decide. Callers who know the probed duration and
/// want it to veto use [`peaks_cache_stale_with_duration`].
pub fn peaks_cache_stale(cached: &PeaksCacheKey, path: &Path) -> bool {
    cache_key_for(path).is_none_or(|current| !cache_key_matches(cached, &current))
}

/// [`peaks_cache_stale`] with a caller-known (probed) duration:
/// the recompute is [`cache_key_for_with_duration`], so a `cached`
/// key stamped with a different non-zero duration is stale even
/// when path/mtime/length still match (desired), while a `0`-bit
/// stamp on either side (or a `0.0`/non-finite `duration_sec`
/// here) falls back to the path/mtime/length decision — see
/// [`cache_key_matches`].
pub fn peaks_cache_stale_with_duration(
    cached: &PeaksCacheKey,
    path: &Path,
    duration_sec: f64,
) -> bool {
    cache_key_for_with_duration(path, duration_sec)
        .is_none_or(|current| !cache_key_matches(cached, &current))
}

/// One peaks-cache file considered by [`plan_peaks_eviction`] and
/// [`cache_total_bytes`], as `(path, bytes, mtime)`:
///
/// - `path`: the cache (sidecar) file a deletion plan can name;
/// - `bytes`: the file's size in bytes (e.g. `metadata.len()`);
/// - `mtime`: the file's modification time as a signed count that is
///   consistent across entries (e.g. Unix seconds or nanoseconds;
///   only the ordering is used here, and negative/pre-epoch values
///   sort before positive ones).
///
/// A plain tuple alias (rather than a new struct) so a directory scan
/// can hand its `(path, len, mtime)` triples straight to the planner:
/// there is no existing cache-entry type or peaks-directory scan
/// helper in this module to reuse. Callers supply one entry per cache
/// file; paths are not de-duplicated, so a repeated path would appear
/// repeatedly in a plan.
pub type PeaksCacheEntryInfo = (PathBuf, u64, i64);

/// Total size in bytes of `entries`, summed with saturating addition:
/// an empty slice totals `0`, and a sum past `u64::MAX` saturates at
/// `u64::MAX` instead of wrapping. Pure; mtimes are ignored.
pub fn cache_total_bytes(entries: &[PeaksCacheEntryInfo]) -> u64 {
    entries
        .iter()
        .fold(0_u64, |total, (_, bytes, _)| total.saturating_add(*bytes))
}

/// Pure peaks-cache eviction plan: the paths to delete, oldest first,
/// so that the bytes remaining in `entries` (see
/// [`cache_total_bytes`]) fit within `max_bytes`. Deletes nothing
/// itself; callers apply the returned paths (in the given order) to
/// the filesystem.
///
/// Order: entries are sorted by mtime ascending (oldest first) and
/// evicted in that order until the remaining total is `<= max_bytes`.
/// The newest entry is therefore last in line, but it is *not*
/// exempt: if it alone exceeds `max_bytes`, it is evicted too (last).
/// The check runs before each eviction, so reaching exactly
/// `max_bytes` stops the plan — and a zero-byte entry inside the
/// evicted oldest prefix is included even though it frees nothing.
///
/// Ties: the sort is stable, so entries with equal mtimes keep their
/// input relative order in eviction order — an earlier-listed tied
/// entry is evicted before a later-listed one, i.e. the later-listed
/// ("newest" in listing order) tied entry is kept preferentially when
/// the budget cuts through a tie group. The tie-break is input order,
/// not path spelling; a caller whose scan order is arbitrary controls
/// tied preference only through that order.
///
/// `max_bytes == 0` is a documented special case: a zero budget
/// evicts *every* entry, oldest first — including zero-byte entries
/// and the newest entry — rather than stopping at the (already
/// fitting) total `0` a zero-byte-only cache would have. For
/// `max_bytes > 0`, zero total always fits, so nothing is evicted.
/// Empty `entries` always yields an empty plan, at any budget.
pub fn plan_peaks_eviction(
    entries: &[PeaksCacheEntryInfo],
    max_bytes: u64,
) -> Vec<PathBuf> {
    if entries.is_empty() {
        return Vec::new();
    }
    // Stable sort by mtime ascending: equal mtimes keep input order
    // in eviction order (see the tie documentation above).
    let mut order: Vec<usize> = (0..entries.len()).collect();
    order.sort_by_key(|&index| entries[index].2);
    if max_bytes == 0 {
        // Zero budget clears the whole cache, oldest first (see doc).
        return order
            .iter()
            .map(|&index| entries[index].0.clone())
            .collect();
    }
    let mut remaining = cache_total_bytes(entries);
    let mut plan = Vec::new();
    for &index in &order {
        if remaining <= max_bytes {
            break;
        }
        let (path, bytes, _) = &entries[index];
        remaining = remaining.saturating_sub(*bytes);
        plan.push(path.clone());
    }
    plan
}

/// Clamps `value` to `0.0..=1.0`; `NaN` counts as `0.0`, `+inf` saturates
/// to `1.0` and `-inf` to `0.0` (via `f32::clamp`).
fn clamp01(value: f32) -> f32 {
    if value.is_nan() {
        0.0
    } else {
        value.clamp(0.0, 1.0)
    }
}

/// Pure live-level lookup: the peak magnitude in the bucket at
/// `playhead01`.
///
/// The bucket index is `floor(playhead01 * peaks.len())`, clamped so
/// `playhead01 >= 1.0` yields the last bucket (and `<= 0.0` the first);
/// a `NaN` playhead counts as `0.0`, matching [`render_waveform`]'s
/// progress handling. The returned peak is a magnitude clamped to
/// `0.0..=1.0` (`NaN` counts as `0.0`). No smoothing or state: the same
/// inputs always give the same level, so callers wanting a decaying
/// meter should smooth the result themselves. Empty `peaks` yields `0.0`.
pub fn level_at_time(peaks: &[f32], playhead01: f32) -> f32 {
    if peaks.is_empty() {
        return 0.0;
    }
    let index = (clamp01(playhead01) * peaks.len() as f32) as usize;
    let index = index.min(peaks.len() - 1);
    clamp01(peaks[index].abs())
}

/// Maximum absolute value among the finite entries of `peaks`, or
/// `0.0` when `peaks` is empty or has no finite entries.
///
/// Non-finite entries (`NaN`, `±inf`) are ignored entirely: they
/// neither raise the maximum nor make the result non-finite, so the
/// result is always finite and `>= 0.0`. It is *not* clamped to
/// `1.0` — a peak above full scale yields a maximum above `1.0`
/// (see [`normalize_peaks`], which divides by this value).
pub fn peak_max(peaks: &[f32]) -> f32 {
    peaks
        .iter()
        .filter(|peak| peak.is_finite())
        .map(|peak| peak.abs())
        .fold(0.0, f32::max)
}

/// Signed `(min, max)` of the finite entries of `peaks`, or
/// `(0.0, 0.0)` when `peaks` is empty or has no finite entries.
///
/// Unlike [`peak_max`] (the maximum *absolute* value, always
/// `>= 0.0`), both bounds here are signed: `[-0.75, 0.5]` yields
/// `(-0.75, 0.5)`, and an all-negative slice's maximum is its least
/// negative entry. The result is not clamped to `[-1.0, 1.0]`.
///
/// Non-finite entries (`NaN`, `±inf`) are ignored entirely: they
/// neither raise the maximum nor lower the minimum, so the returned
/// bounds are always finite. The degenerate `(0.0, 0.0)` for empty or
/// all-non-finite input is therefore indistinguishable from silence
/// (all finite entries `0.0`) or a single `0.0`; a single finite entry
/// `v` (possibly beside non-finite ones) yields `(v, v)`.
pub fn peaks_min_max(peaks: &[f32]) -> (f32, f32) {
    let mut finite = peaks.iter().copied().filter(|peak| peak.is_finite());
    match finite.next() {
        None => (0.0, 0.0),
        Some(first) => finite.fold((first, first), |(min, max), peak| {
            (min.min(peak), max.max(peak))
        }),
    }
}

/// Range `max - min` of the finite entries of `peaks`, computed via
/// [`peaks_min_max`]: `[-0.25, 0.5]` yields `0.75`.
///
/// The degenerate cases inherit [`peaks_min_max`]'s `(0.0, 0.0)`
/// sentinel, so empty or all-non-finite input yields `0.0`, as does a
/// single finite entry (where `min == max`). Like [`peaks_min_max`],
/// non-finite entries are ignored entirely and the result is not
/// clamped; for ordinary peak magnitudes it is always `>= 0.0`.
pub fn peaks_range(peaks: &[f32]) -> f32 {
    let (min, max) = peaks_min_max(peaks);
    max - min
}

/// Duration in seconds spanned by `peak_count` peaks at
/// `peaks_per_second` peaks per second:
/// `peak_count / peaks_per_second`.
///
/// `peaks_per_second` is sanitized defensively: a non-finite
/// (`NaN`, `±inf`) or non-positive (`<= 0.0`) rate yields `0.0`
/// rather than a non-finite or negative duration. A `peak_count`
/// of `0` with a valid rate also yields `0.0`. The inverse
/// conversion is [`peaks_per_second_for_duration`].
pub fn peaks_duration_sec(peak_count: usize, peaks_per_second: f64) -> f64 {
    if !peaks_per_second.is_finite() || peaks_per_second <= 0.0 {
        return 0.0;
    }
    peak_count as f64 / peaks_per_second
}

/// Peaks per second needed for `peak_count` peaks to span
/// `duration_sec` seconds: `peak_count / duration_sec`. This is
/// the inverse of [`peaks_duration_sec`]: for a non-zero
/// `peak_count` and valid inputs, each function undoes the other.
///
/// `duration_sec` is sanitized defensively, mirroring
/// [`peaks_duration_sec`]'s handling of its rate: an invalid
/// duration — non-finite (`NaN`, `±inf`) or non-positive
/// (`<= 0.0`) — yields `0.0` (the documented sentinel for "no
/// usable duration"), rather than a non-finite or negative rate.
/// A `peak_count` of `0` with a valid duration likewise yields
/// `0.0`, so the round trip degenerates at zero peaks:
/// `peaks_duration_sec(0, peaks_per_second_for_duration(0, d))`
/// is `0.0`, not `d`.
pub fn peaks_per_second_for_duration(peak_count: usize, duration_sec: f64) -> f64 {
    if !duration_sec.is_finite() || duration_sec <= 0.0 {
        return 0.0;
    }
    peak_count as f64 / duration_sec
}

/// Peak magnitude at or above which a peak counts as clipped
/// (see [`peaks_are_clipped`] / [`clipped_peak_count`]): just below
/// full scale, so a peak at exactly `1.0` (or above) is clipped while
/// `0.998` is not.
pub const PEAKS_CLIP_THRESHOLD: f32 = 0.999;

/// Whether any entry of `peaks` is clipped: some finite entry has
/// magnitude `|v| >= [`PEAKS_CLIP_THRESHOLD`]` (`0.999`).
///
/// Delegates to [`peak_max`]: `peak_max(peaks) >= PEAKS_CLIP_THRESHOLD`.
/// That is equivalent to the per-entry test because [`peak_max`]
/// ignores non-finite entries entirely (`NaN`, `±inf` neither raise
/// the maximum nor make it non-finite) and returns `0.0` for empty or
/// all-non-finite input — so non-finite entries never count as
/// clipped, and empty `peaks` yields `false`. Sign is irrelevant:
/// `-0.999` clips just as `0.999` does.
pub fn peaks_are_clipped(peaks: &[f32]) -> bool {
    peak_max(peaks) >= PEAKS_CLIP_THRESHOLD
}

/// Number of entries of `peaks` that are clipped: finite entries
/// with magnitude `|v| >= [`PEAKS_CLIP_THRESHOLD`]` (`0.999`).
///
/// Non-finite entries (`NaN`, `±inf`) are ignored and never counted
/// — including `±inf`, whose magnitude would otherwise exceed the
/// threshold — so `clipped_peak_count(peaks) > 0` exactly when
/// [`peaks_are_clipped`] holds. Empty `peaks` yields `0`.
pub fn clipped_peak_count(peaks: &[f32]) -> usize {
    peaks
        .iter()
        .filter(|peak| peak.is_finite() && peak.abs() >= PEAKS_CLIP_THRESHOLD)
        .count()
}

/// Returns a copy of `peaks` scaled so the largest absolute finite
/// entry has magnitude exactly `1.0`, for feeding meter normalization
/// ([`level_at_time`] / [`meter_rects`]) with quiet material.
///
/// Scaling divides every finite entry by [`peak_max`], so signs are
/// preserved and the peak entry itself becomes exactly `1.0` or
/// `-1.0`; the length and order are unchanged, and an
/// already-normalized input's values are unchanged (division by
/// `1.0`).
///
/// Edge cases:
///
/// - Empty input yields an empty vec, and silence (every finite entry
///   `0.0`, so [`peak_max`] is `0.0`) is returned unchanged: finite
///   entries are copied verbatim instead of dividing by zero.
/// - Non-finite entries (`NaN`, `±inf`) are treated as `0.0` for this
///   function: they are ignored when computing the maximum and are
///   emitted as `0.0` in their own slot. This is the one refinement
///   of the bullets above — a silent (or all-non-finite) input
///   containing non-finite slots returns the same length with those
///   slots zeroed rather than copied verbatim (`[0.0, NaN]` ->
///   `[0.0, 0.0]`, `[NaN, inf]` -> `[0.0, 0.0]`).
pub fn normalize_peaks(peaks: &[f32]) -> Vec<f32> {
    let maximum = peak_max(peaks);
    if maximum == 0.0 {
        // Empty or silent (no finite non-zero entry): copy finite
        // entries verbatim, zero the non-finite slots (see doc).
        return peaks
            .iter()
            .map(|peak| if peak.is_finite() { *peak } else { 0.0 })
            .collect();
    }
    peaks
        .iter()
        .map(|peak| if peak.is_finite() { *peak / maximum } else { 0.0 })
        .collect()
}

/// Root-mean-square level of `peaks`: `sqrt(mean(p^2))`.
/// A constant signal's RMS is its magnitude (constant `0.5` -> `0.5`).
/// Empty `peaks` yields `0.0`.
///
/// Non-finite entries contribute a zero square but still count
/// toward the mean's denominator, `peaks.len()`: the mean is over
/// slots (buckets), so a non-finite entry behaves exactly as the
/// `0.0` slot [`normalize_peaks`] emits for it (at the same scale) —
/// e.g. `rms_level(&[0.5, NaN])` is `sqrt(0.25 / 2)`, not `0.5`.
/// Squares are accumulated in `f64` so large finite entries cannot
/// overflow an `f32` intermediate. The result is not clamped to
/// `1.0`; callers feeding [`meter_rects`] get clamping there.
pub fn rms_level(peaks: &[f32]) -> f32 {
    if peaks.is_empty() {
        return 0.0;
    }
    let mut sum_squares = 0.0_f64;
    for peak in peaks.iter().filter(|peak| peak.is_finite()) {
        let value = f64::from(*peak);
        sum_squares += value * value;
    }
    (sum_squares / peaks.len() as f64).sqrt() as f32
}

/// Center of mass of `peaks`: the magnitude-weighted average index
/// `sum(i * |v_i|) / sum(|v_i|)` over the finite entries, where `i` is
/// an entry's index in `peaks` — e.g. the balance point of the peaks
/// along the slice (a single spike sits exactly at its own index, and
/// two equal spikes sit at their midpoint).
///
/// Sign is irrelevant: entries contribute their magnitude `|v|` as
/// their weight, and finite magnitudes are not clamped, so a value
/// above `1.0` weighs proportionally more. Non-finite entries
/// (`NaN`, `±inf`) are skipped entirely — they contribute no weight —
/// but they still occupy their index, so the indices of the entries
/// after them are unchanged. Accumulation is in `f64`, as in
/// [`rms_level`], so large finite entries cannot overflow an `f32`
/// intermediate.
///
/// Returns `None` when there is no weight to balance: empty `peaks`,
/// silence (every finite entry `0.0`), or all-non-finite `peaks`.
pub fn peaks_center_of_mass(peaks: &[f32]) -> Option<f32> {
    let mut weighted_sum = 0.0_f64;
    let mut weight_sum = 0.0_f64;
    for (index, peak) in peaks.iter().enumerate() {
        if peak.is_finite() {
            let weight = f64::from(peak.abs());
            weighted_sum += index as f64 * weight;
            weight_sum += weight;
        }
    }
    if weight_sum == 0.0 {
        None
    } else {
        Some((weighted_sum / weight_sum) as f32)
    }
}

/// [`peaks_center_of_mass`] normalized to a fraction of the slice:
/// the center-of-mass index divided by `peaks.len() - 1`, so the
/// first index maps to `0.0` and the last index to `1.0` (and a
/// symmetric pair of equal spikes maps to `0.5`).
///
/// Returns `None` when `peaks.len() < 2` — a single (or empty) slice
/// has no span to normalize against, even when the single entry is a
/// spike with a well-defined [`peaks_center_of_mass`] — and otherwise
/// propagates [`peaks_center_of_mass`]'s `None` for empty-weight
/// input (silence or all-non-finite entries). The denominator is the
/// full slice length, non-finite slots included (they are skipped as
/// weights but still occupy their index; see [`peaks_center_of_mass`]).
pub fn peaks_center_of_mass_fraction(peaks: &[f32]) -> Option<f32> {
    if peaks.len() < 2 {
        return None;
    }
    peaks_center_of_mass(peaks).map(|index| index / (peaks.len() - 1) as f32)
}

/// Decodes `path` to mono 8 kHz `f32le` samples with the resolved
/// ffmpeg program ([`decode_program`], i.e.
/// [`crate::export::ffmpeg_program`]'s `OPENREEL_FFMPEG` env chain with
/// its bare `"ffmpeg"` fallback):
/// `ffmpeg -v error -protocol_whitelist file,pipe -i <path> -ac 1
/// -ar 8000 -f f32le -`, streaming
/// stdout through the bucketizer in bounded chunks (never retaining
/// the whole decoded stream), and sends the peaks on a channel.
///
/// Runs on a spawned thread; the returned receiver yields exactly one
/// `Vec` (or disconnects if the send itself fails because the caller
/// dropped it). Every error — ffmpeg missing/failing to spawn, a decode
/// failure (non-zero exit), a read error, or a decode pass exceeding
/// [`DECODE_TIMEOUT_PER_PASS`] — sends an empty `Vec`. A timeout is an
/// ordinary failed decode: it sends no partial peaks, and the
/// success-only sidecar save below does not run for it.
///
/// Sidecar cache (T977, wiring the T904 cache): the cache check runs
/// *inside* the worker thread, before any decode — not synchronously
/// on the caller (typically UI) thread before spawning. A hit
/// ([`cached_peaks_for_media`] at exactly `buckets`) is sent and the
/// worker never spawns ffmpeg; a miss decodes exactly as before and,
/// on success only (a non-empty result of `buckets` peaks), saves the
/// peaks to [`peaks_cache_path`] as a [`PEAKS_CACHE_VERSION`] best
/// effort before sending them — save errors (e.g. a read-only media
/// directory) are ignored and never change the result, and a failed
/// decode (empty result) writes nothing. The fingerprint stamped
/// on a successful decode is captured before decoding and
/// re-checked afterwards; if the media changed while decoding, the
/// save is skipped (the peaks are still sent) rather than stamping
/// the new file's fingerprint onto peaks decoded from the old one.
/// Keeping the check inside the worker keeps both the sidecar read (capped at
/// [`MAX_PEAKS_CACHE_BYTES`]) and the save's filesystem IO off the
/// caller thread; the only cost on a hit is the thread spawn itself,
/// and the return type/flow is unchanged.
///
/// Staleness (v2): a successful decode stamps the sidecar header
/// with the pre-decode [`cache_key_for`] fingerprint re-stamped
/// with the *decoded* duration bits (probe-pass sample count /
/// [`MONO_DECODE_SAMPLE_RATE`] — see `decoded_duration_sec` and
/// `peaks_cache_key_for_decoded`), so mtime+length are no longer
/// the only fingerprint components a fresh decode records. The
/// worker's own cache check ([`cached_peaks_for_media`]) recomputes
/// duration-less, but bits `0` are a wildcard in
/// [`cache_key_matches`], so duration-stamped sidecars still hit
/// there (and legacy `0`-bit sidecars still hit too) — if the media
/// file was replaced or edited in place since the cache was
/// written, the stale sidecar misses and the file is re-decoded
/// (and the sidecar re-stamped). A legacy
/// v1 sidecar carries no fingerprint: with the media file present
/// it misses like any stale sidecar (above), so the successful
/// decode overwrites it with a v2 one; only with no media file
/// present is it still accepted as-is (see
/// [`cached_peaks_for_media`] / [`load_peaks_cache`]).
pub fn decode_peaks_for_media(
    path: impl AsRef<Path> + Send + 'static,
    buckets: usize,
) -> Receiver<Vec<f32>> {
    let (tx, rx) = channel::<Vec<f32>>();
    let path = path.as_ref().to_path_buf();
    // Clone the sender so a spawn failure can still report `Vec::new()`
    // through the original handle instead of leaving `rx` disconnected.
    let thread_tx = tx.clone();
    let spawned = std::thread::Builder::new()
        .name("waveform-decode".to_string())
        .spawn(move || {
            // Cache first, inside the worker (see doc): a hit sends
            // without spawning ffmpeg; a miss decodes, then saves
            // best-effort on success before sending.
            let peaks = match cached_peaks_for_media(&path, buckets) {
                Some(cached) => cached,
                None => {
                    // Capture the fingerprint before decoding, so
                    // the stamped header describes the file the
                    // peaks are decoded from; the re-check after the
                    // decode catches a replacement during it (the
                    // decode is multi-pass, so peaks from a mid-decode
                    // swap may span two file states either way).
                    let key_before = cache_key_for(&path);
                    let decoded = decode_peaks_blocking(&path, buckets);
                    if !decoded.peaks.is_empty() && decoded.peaks.len() == buckets {
                        // Stamp the v2 header with the pre-decode key
                        // carrying the decoded duration bits (the
                        // sample count the decode actually delivered)
                        // — only when the file is unchanged since
                        // before the decode (the duration-less
                        // `key_before` baseline: path/mtime/length).
                        // If the key cannot be computed at either
                        // point (`None == None`), the legacy v1
                        // layout is written instead, as before.
                        // Best-effort: save errors never change the
                        // result.
                        if cache_key_for(&path) == key_before {
                            let stamp_key =
                                peaks_cache_key_for_decoded(key_before.as_ref(), &decoded);
                            let _ = save_peaks_cache_with_key(
                                &peaks_cache_path(&path),
                                &PeaksCache {
                                    version: PEAKS_CACHE_VERSION,
                                    buckets,
                                    peaks: decoded.peaks.clone(),
                                },
                                stamp_key.as_ref(),
                            );
                        }
                    }
                    decoded.peaks
                }
            };
            let _ = thread_tx.send(peaks);
        });
    if spawned.is_err() {
        let _ = tx.send(Vec::new());
    }
    rx
}

/// Sample rate of the mono decode stream ([`spawn_mono_decode`],
/// [`decode_peaks_for_media`]): 8 kHz, matching the `-ar 8000` argv
/// token in `decode_args`.
pub(crate) const MONO_DECODE_SAMPLE_RATE: u32 = 8000;

/// Retention cap for [`spawn_mono_decode`]: two hours of mono
/// samples at [`MONO_DECODE_SAMPLE_RATE`] (57,600,000 samples,
/// ~230 MB as `f32` — large, but bounded, and only reached by a
/// genuinely two-hour-plus source). Samples past the cap are
/// drained and discarded, so the delivered `Vec` is the file's
/// prefix; callers needing whole-file samples (beat detection,
/// T2732) therefore analyse the first two hours of longer media.
pub(crate) const MONO_DECODE_MAX_SAMPLES: usize = 2 * 60 * 60 * 8000;

/// Appends `chunk` to `buf`, truncated to at most `cap` samples in
/// total: once `buf` holds `cap` samples nothing more is retained
/// (the stream keeps draining upstream — see
/// `decode_mono_blocking`). Pure; unit-tested directly.
fn append_mono_samples_capped(buf: &mut Vec<f32>, chunk: &[f32], cap: usize) {
    if buf.len() >= cap {
        return;
    }
    let take = (cap - buf.len()).min(chunk.len());
    buf.extend_from_slice(&chunk[..take]);
}

/// Synchronous mono decode behind [`spawn_mono_decode`]: collects
/// the whole [`stream_decoded_samples`] stream (the private
/// chunk-decoder feed, `-ac 1 -ar 8000 -f f32le` per [`decode_args`])
/// into one `Vec`, capped at `cap` samples via
/// [`append_mono_samples_capped`], and empty on any failure
/// (spawn, read, non-zero exit, or the inherited
/// [`DECODE_TIMEOUT_PER_PASS`] deadline — a hung or very slow
/// decode therefore yields no partial samples, like the peaks
/// path). No sidecar cache: unlike peaks, the samples themselves
/// are the product here.
fn decode_mono_blocking(path: &Path, cap: usize) -> Vec<f32> {
    let mut samples: Vec<f32> = Vec::new();
    let decoded = stream_decoded_samples(path, &mut |chunk| {
        append_mono_samples_capped(&mut samples, chunk, cap);
    });
    match decoded {
        Some(_) => samples,
        None => Vec::new(),
    }
}

/// Decodes `path` to mono 8 kHz `f32` samples on a background
/// thread and sends the collected `Vec<f32>` over a channel (the
/// [`decode_peaks_for_media`] spawn pattern: named thread, a
/// cloned sender so a spawn failure still reports `Vec::new()`
/// instead of disconnecting, and the receiver yields exactly one
/// `Vec` — or disconnects if the send fails because the caller
/// dropped it).
///
/// Every failure — ffmpeg missing/failing to spawn, a decode
/// failure, a read error, or the per-pass decode timeout
/// ([`DECODE_TIMEOUT_PER_PASS`], inherited from the underlying
/// stream) — sends an empty `Vec`, so callers can treat empty as
/// "no samples" exactly like the peaks path. Successful decodes
/// are capped at [`MONO_DECODE_MAX_SAMPLES`] (2 h at
/// [`MONO_DECODE_SAMPLE_RATE`]; the retained prefix is delivered).
/// Runs off the caller's thread; the standard consumer is a
/// worker that blocks on `recv()` (app beat detection, T2732).
pub(crate) fn spawn_mono_decode(
    path: impl AsRef<Path> + Send + 'static,
) -> Receiver<Vec<f32>> {
    let (tx, rx) = channel::<Vec<f32>>();
    let path = path.as_ref().to_path_buf();
    // Clone the sender so a spawn failure can still report
    // `Vec::new()` through the original handle instead of leaving
    // `rx` disconnected (the `decode_peaks_for_media` pattern).
    let thread_tx = tx.clone();
    let spawned = std::thread::Builder::new()
        .name("mono-decode".to_string())
        .spawn(move || {
            let samples = decode_mono_blocking(&path, MONO_DECODE_MAX_SAMPLES);
            let _ = thread_tx.send(samples);
        });
    if spawned.is_err() {
        let _ = tx.send(Vec::new());
    }
    rx
}

/// Result of [`decode_peaks_blocking`]: the peaks plus the exact
/// decoded sample count they were computed from. The count is the
/// probe pass's total (on success the peak pass delivered the same
/// count — a mismatch is a failed decode with `total_samples == 0`
/// and empty peaks), at the mono [`MONO_DECODE_SAMPLE_RATE`] rate,
/// so the decoded duration is
/// `total_samples / MONO_DECODE_SAMPLE_RATE` (see
/// `decoded_duration_sec`) — the duration the decode worker stamps
/// into the sidecar header, with no extra probe. A successful
/// decode of an empty stream yields `buckets` zero peaks with
/// `total_samples == 0` (duration `0.0`, i.e. bits `0` = unknown).
struct DecodedPeaks {
    peaks: Vec<f32>,
    total_samples: u64,
}

/// Duration in seconds of a mono decode stream of `total_samples`
/// complete samples at [`MONO_DECODE_SAMPLE_RATE`]:
/// `total_samples / 8000`. `0` samples yield `0.0` (bits `0` =
/// "unknown" via `peaks_duration_sec_bits`). This is the exact
/// decoded-stream duration — deliberately not a container/probe
/// estimate, whose rounding/priming skew the probe pass exists to
/// avoid (see `decode_peaks_blocking`). Pure; unit-tested directly.
fn decoded_duration_sec(total_samples: u64) -> f64 {
    total_samples as f64 / MONO_DECODE_SAMPLE_RATE as f64
}

/// The sidecar stamp key for a successful decode: `key_before` (the
/// duration-less pre-decode fingerprint) with its duration bits
/// replaced by the decoded duration's bits
/// (`peaks_duration_sec_bits(decoded_duration_sec(..))`), all other
/// fields unchanged. `None` stays `None` (the worker then writes
/// the legacy v1 layout, as before); a `0`-sample decode stamps
/// bits `0`, indistinguishable from the legacy stamp. Pure given
/// its inputs; unit-tested with a mock `DecodedPeaks`.
fn peaks_cache_key_for_decoded(
    key_before: Option<&PeaksCacheKey>,
    decoded: &DecodedPeaks,
) -> Option<PeaksCacheKey> {
    key_before.map(|key| PeaksCacheKey {
        duration_sec_bits: peaks_duration_sec_bits(decoded_duration_sec(
            decoded.total_samples,
        )),
        ..key.clone()
    })
}

/// Synchronous decode behind [`decode_peaks_for_media`]; empty peaks on error.
///
/// Streaming, in two passes over the ffmpeg pipe. The floor partition
/// behind [`compute_peaks`] depends on the total sample count `n`
/// (`start = i * n / buckets`), which a single streaming pass cannot
/// know until EOF — samples arriving early cannot be assigned to
/// buckets yet. So:
///
/// 1. Probe pass: stream-decode once, counting complete samples and
///    retaining nothing. This is an *exact* count of what the same
///    decode delivers (unlike a container-duration estimate, which
///    sample-rate conversion / priming can skew by a few samples and
///    would move bucket boundaries).
/// 2. Peak pass: stream-decode again, folding samples into a
///    [`PeakAccumulator`] built with the probed count, which yields
///    exactly [`compute_peaks`]'s peaks for the decoded samples.
///
/// Memory is O(`buckets` + chunk): a 64 KiB read buffer, a reusable
/// ≤64 KiB decoded-sample scratch, a <4-byte carry, and the `buckets`
/// running maxima. The previous implementation buffered all of stdout
/// (`Vec<u8>`) and then transcoded it into a second full `Vec<f32>` —
/// at mono 8 kHz `f32le` (32 KB/s) a 1 h file held ~115 MB twice over
/// (~230 MB total, plus the ffmpeg child). The cost of streaming is a
/// second decode of the (audio-only, downmixed) input on this
/// background thread; the result is deterministic for an unchanged
/// file, and if the peak pass delivers a different sample count than
/// the probe (file changed between passes), the partition can no
/// longer be trusted and empty peaks are returned, like any other
/// decode error. A successful decode of an empty/short stream still
/// yields `buckets` zeros, as before. The returned
/// `DecodedPeaks.total_samples` is the probe-pass count on
/// success (the peak pass's count is verified equal), so the caller
/// can stamp the decoded duration without re-probing.
///
/// Each pass runs under its own [`DECODE_TIMEOUT_PER_PASS`] deadline
/// (see `stream_decoded_samples_timed`): a hung ffmpeg is killed and
/// reaped and the whole decode returns empty peaks, exactly like any
/// other failure — no partial peaks, no sidecar save. Worst case
/// end-to-end is therefore about two deadlines (~60 s: a pass-1 hang
/// ends at ~30 s with no second pass; a pass-2 hang after a slow
/// pass 1 ends at ~59 s) of the caller's poll loop.
fn decode_peaks_blocking(path: &Path, buckets: usize) -> DecodedPeaks {
    let failed = || DecodedPeaks {
        peaks: Vec::new(),
        total_samples: 0,
    };
    if buckets == 0 {
        return failed();
    }
    let total_samples = match stream_decoded_samples(path, &mut |_| {}) {
        Some(total) => total,
        None => return failed(),
    };
    if total_samples == 0 {
        return DecodedPeaks {
            peaks: vec![0.0_f32; buckets],
            total_samples: 0,
        };
    }
    let mut accumulator = PeakAccumulator::new(total_samples, buckets);
    let seen = stream_decoded_samples(path, &mut |samples| {
        accumulator.push_samples(samples);
    });
    match seen {
        Some(seen) if seen == total_samples => DecodedPeaks {
            peaks: accumulator.finish(),
            total_samples,
        },
        _ => failed(),
    }
}

/// Size of each stdout read from the ffmpeg pipe.
const DECODE_CHUNK_BYTES: usize = 64 * 1024;

/// Per-pass deadline for one ffmpeg decode spawn: the probe pass and
/// the peak pass each get their own (two passes can therefore take up
/// to ~60 s end-to-end — see `decode_peaks_blocking`). 30 s, following
/// `preview.rs`'s reader-thread + `try_wait`-poll grab (10 s there,
/// but a grab decodes one input-seeked frame while a waveform pass
/// decodes the whole file) and the T1514 timed-runner conventions in
/// `editor-core::probe` (zero-timeout check before spawn, `checked_add`
/// deadline, kill + reap on expiry). This is the name the audit (§9.2)
/// spec'd.
const WAVEFORM_DECODE_TIMEOUT: Duration = Duration::from_secs(30);

/// Public name for [`WAVEFORM_DECODE_TIMEOUT`]: the per-pass deadline
/// applied to every ffmpeg spawn on the [`decode_peaks_for_media`]
/// path. Kept in sync by construction (it aliases the audit name).
pub const DECODE_TIMEOUT_PER_PASS: Duration = WAVEFORM_DECODE_TIMEOUT;

/// Poll cadence for `try_wait`/deadline checks in the timed decode
/// core (mirrors preview's `FFMPEG_POLL_INTERVAL` / T1514's pole).
const WAVEFORM_POLL_INTERVAL: Duration = Duration::from_millis(10);

/// Absolute deadline `timeout` after `start`, via
/// [`Instant::checked_add`]: `Some(start + timeout)` normally, or
/// `None` when the addition would overflow — callers treat `None` as
/// "no deadline" and poll forever instead of panicking (T1514
/// convention). The production const ([`DECODE_TIMEOUT_PER_PASS`]) is
/// finite, so the `None` arm is reachable only with a test-injected
/// absurd timeout. Pure: unit-tested directly.
pub(crate) fn decode_deadline(start: Instant, timeout: Duration) -> Option<Instant> {
    start.checked_add(timeout)
}

/// Internal failure of one timed decode pass
/// (`stream_decoded_samples_timed`), mapped to `None` by the
/// `stream_decoded_samples` wrapper so the public empty-on-error
/// contract is unchanged. Distinct variants let tests prove
/// zero-timeout-before-spawn and timeout-vs-spawn-error discrimination
/// (audit §9.2/§11.2), which a bare `Option` cannot express.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StreamError {
    /// The per-pass deadline expired; the child was killed and reaped.
    Timeout,
    /// The program could not be spawned (or the reader thread could
    /// not be started, in which case the just-spawned child was
    /// killed and reaped first).
    SpawnFailed,
    /// Reading the child's stdout failed.
    ReadFailed,
    /// The child exited non-zero, or `try_wait` itself failed (after
    /// kill + reap).
    ExitFailed,
}

/// argv for the waveform decode of `path`: mono 8 kHz `f32le` on
/// stdout. `-protocol_whitelist file,pipe` precedes `-i` (T850/F1) so
/// a crafted project path cannot make ffmpeg fetch a network URL.
fn decode_args(path: &Path) -> Vec<OsString> {
    vec![
        OsString::from("-v"),
        OsString::from("error"),
        OsString::from("-protocol_whitelist"),
        OsString::from("file,pipe"),
        OsString::from("-i"),
        path.as_os_str().to_os_string(),
        OsString::from("-ac"),
        OsString::from("1"),
        OsString::from("-ar"),
        OsString::from("8000"),
        OsString::from("-f"),
        OsString::from("f32le"),
        OsString::from("-"),
    ]
}

/// Spawns `program` decoding `path` to mono 8 kHz `f32le` on stdout
/// (see [`decode_args`]), or `None` if it cannot be spawned. The
/// explicit program is the test seam for the timed decode core
/// (audit §11.1 — production passes [`decode_program`], i.e.
/// [`crate::export::ffmpeg_program`]'s resolved program with its bare
/// `"ffmpeg"` fallback; tests pass fake programs). argv,
/// null stdin/stderr, piped stdout, and the Windows
/// `CREATE_NO_WINDOW` flag are identical for every program.
fn spawn_ffmpeg_f32le_with_program(program: &Path, path: &Path) -> Option<Child> {
    let mut command = Command::new(program);
    command
        .args(decode_args(path))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW, like the rest of the desktop shell's spawns:
        // a console-less GUI process must not flash a terminal.
        command.creation_flags(0x0800_0000);
    }
    command.spawn().ok()
}

/// Incremental little-endian `f32` decoder for a byte stream delivered
/// in arbitrary chunks: pipe reads need not align to sample boundaries,
/// so a trailing partial sample (<4 bytes) is carried into the next
/// chunk. Complete samples are passed to `sink` (in a reusable scratch
/// buffer, drained by the next call). [`F32LeChunkDecoder::finish`]
/// drops a trailing partial sample at end-of-stream, matching the old
/// whole-buffer `chunks_exact(4)` conversion. Retained state is the
/// <4-byte carry plus the scratch chunk.
struct F32LeChunkDecoder {
    carry: [u8; 4],
    carry_len: usize,
    scratch: Vec<f32>,
}

impl F32LeChunkDecoder {
    fn new() -> Self {
        Self {
            carry: [0; 4],
            carry_len: 0,
            scratch: Vec::new(),
        }
    }

    /// Decodes `bytes`, handing every complete sample to `sink`.
    /// Returns how many complete samples were handed over.
    fn push(&mut self, mut bytes: &[u8], sink: &mut dyn FnMut(&[f32])) -> usize {
        self.scratch.clear();
        if self.carry_len > 0 {
            // Top up the partial sample carried over from the last chunk.
            let take = (4 - self.carry_len).min(bytes.len());
            self.carry[self.carry_len..self.carry_len + take].copy_from_slice(&bytes[..take]);
            self.carry_len += take;
            bytes = &bytes[take..];
            if self.carry_len == 4 {
                self.scratch.push(f32::from_le_bytes(self.carry));
                self.carry_len = 0;
            } else {
                // `bytes` ran out mid-sample; still partial, nothing decoded.
                return 0;
            }
        }
        let complete = bytes.len() / 4 * 4;
        let (body, rest) = bytes.split_at(complete);
        for chunk in body.chunks_exact(4) {
            self.scratch
                .push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
        }
        self.carry[..rest.len()].copy_from_slice(rest);
        self.carry_len = rest.len();
        let count = self.scratch.len();
        if count > 0 {
            sink(&self.scratch);
        }
        count
    }

    /// End-of-stream: drop any trailing partial sample.
    fn finish(&mut self) {
        self.carry_len = 0;
    }
}

/// Kills `child` (ignoring a child that already exited) and reaps it.
/// Mandatory on every abnormal path of the timed core — a spawned
/// child whose stdout nobody drains would otherwise linger.
fn kill_and_reap(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// Production ffmpeg program for the waveform decode path:
/// [`crate::export::ffmpeg_program`] converted from its `OsString` to
/// a [`PathBuf`]. That resolver walks the `OPENREEL_FFMPEG` env chain
/// delegating to editor-core (`resolve_ffmpeg_program`) and degrades
/// to bare `"ffmpeg"` when resolution fails — a bare name still
/// spawns via the OS `PATH` lookup.
pub(crate) fn decode_program() -> PathBuf {
    PathBuf::from(crate::export::ffmpeg_program())
}

/// Streams one full ffmpeg decode of `path`, feeding every complete
/// `f32le` sample to `sink` in ≤[`DECODE_CHUNK_BYTES`] reads, and
/// returns the total number of complete samples seen. Returns `None`
/// on any failure — spawn failure, read error, non-zero exit, or the
/// [`DECODE_TIMEOUT_PER_PASS`] per-pass deadline expiring (the child
/// is killed and reaped) — discarding whatever was already fed to
/// `sink` (callers treat the whole decode as failed, as the old
/// `command.output()` path did, so a timeout yields no partial peaks
/// and no sidecar save upstream).
///
/// Thin wrapper over `stream_decoded_samples_timed` with the
/// production program ([`decode_program`]:
/// [`crate::export::ffmpeg_program`], falling back to bare `"ffmpeg"`
/// for the OS `PATH` lookup) and timeout
/// ([`DECODE_TIMEOUT_PER_PASS`]); signatures and behaviour for
/// `decode_peaks_blocking`'s two passes are unchanged.
///
/// A single `read` may return fewer bytes than the buffer (a short
/// read); that is not EOF, so the reader runs until `read` returns
/// `Ok(0)`, and the chunk decoder carries partial samples across
/// reads of any size. stderr is `Stdio::null()`, so reading stdout to
/// EOF before `wait` cannot deadlock on a filled stderr pipe.
fn stream_decoded_samples(path: &Path, sink: &mut dyn FnMut(&[f32])) -> Option<u64> {
    let program = decode_program();
    stream_decoded_samples_timed(&program, path, sink, DECODE_TIMEOUT_PER_PASS).ok()
}

/// Timed core behind [`stream_decoded_samples`]: spawns `program`
/// decoding `path` (see [`decode_args`]; production passes
/// [`decode_program`], tests pass a fake program), streams its
/// stdout, and bounds the whole pass by `timeout`.
///
/// Structure (audit Option 1, adapted from `preview.rs`'s grab):
/// a reader thread owns the stdout pipe and the
/// [`F32LeChunkDecoder`], forwarding decoded `Vec<f32>` chunks
/// (ownership transferred via `mem::take` of the decoder scratch)
/// over a bounded channel (`sync_channel(2)` — backpressure keeps
/// in-flight audio at O(chunk)); the calling (worker) thread stays
/// the owner of `sink`, folding each chunk as it arrives and polling
/// `child.try_wait()` plus the deadline at least every
/// [`WAVEFORM_POLL_INTERVAL`] (10 ms, hence ≤ every chunk when
/// streaming) between `recv_timeout`s. The deadline is
/// `decode_deadline(start, timeout)` (`checked_add`; overflow means
/// no deadline), created after the spawn.
///
/// Zero `timeout` returns [`StreamError::Timeout`] before any spawn,
/// so tests can distinguish it from [`StreamError::SpawnFailed`]
/// with an unspawnable program. On deadline expiry or a `try_wait`
/// error the child is killed + reaped and the error is returned at
/// once, dropping `chunk_rx` and the reader handle: the detached
/// reader then unblocks (pipe EOF once the killed child's ends
/// close, or a failed send on the dropped receiver) and exits on
/// its own. The reader is deliberately NOT joined on kill paths —
/// a pathological descendant inheriting stdout could delay EOF
/// indefinitely, which would defeat the deadline (preview's grab
/// makes the same choice). Drain-before-join therefore applies
/// only on the natural-exit path below. EOF is not exit: after the
/// channel disconnects the worker still polls `try_wait` until the
/// child exits or the deadline expires. A read failure in the
/// reader is reported (after joining it, its channel already
/// drained) and kills the child promptly, as the pre-timeout loop
/// did.
fn stream_decoded_samples_timed(
    program: &Path,
    path: &Path,
    sink: &mut dyn FnMut(&[f32]),
    timeout: Duration,
) -> Result<u64, StreamError> {
    if timeout.is_zero() {
        return Err(StreamError::Timeout);
    }

    let spawned = spawn_ffmpeg_f32le_with_program(program, path);
    let mut child = spawned.ok_or(StreamError::SpawnFailed)?;
    let mut stdout = match child.stdout.take() {
        Some(stdout) => stdout,
        None => {
            // Unreachable with piped stdout; defence only. Kill
            // rather than bare-wait (the pre-timeout branch blocked
            // here forever).
            kill_and_reap(&mut child);
            return Err(StreamError::ReadFailed);
        }
    };

    // Reader thread: owns stdout + decoder, forwards decoded chunks.
    // The sink deliberately stays on this (worker) thread — the
    // caller's closure captures non-`Send` state — so samples cross
    // the bounded channel instead.
    let (chunk_tx, chunk_rx) = sync_channel::<Vec<f32>>(2);
    let reader = std::thread::Builder::new()
        .name("waveform-decode-reader".to_string())
        .spawn(move || {
            let mut decoder = F32LeChunkDecoder::new();
            let mut buffer = vec![0_u8; DECODE_CHUNK_BYTES];
            let mut read_failed = false;
            loop {
                match stdout.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(n) => {
                        let count = decoder.push(&buffer[..n], &mut |_| {});
                        if count > 0 {
                            let samples = std::mem::take(&mut decoder.scratch);
                            if chunk_tx.send(samples).is_err() {
                                read_failed = true;
                                break;
                            }
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => {
                        read_failed = true;
                        break;
                    }
                }
            }
            decoder.finish();
            read_failed
        });
    let mut reader_handle = Some(match reader {
        Ok(handle) => handle,
        Err(_) => {
            // Nobody would drain the pipe: kill + reap the
            // just-spawned child rather than leaking it.
            kill_and_reap(&mut child);
            return Err(StreamError::SpawnFailed);
        }
    });

    let start = Instant::now();
    let deadline = decode_deadline(start, timeout);

    let mut total: u64 = 0;
    let mut read_failed = false;
    let mut reader_done = false;
    let exited_status: ExitStatus = loop {
        if reader_done {
            // EOF != exit: the reader finished cleanly (a read
            // failure returned in the disconnect branch below), but
            // the child may still be running. Keep polling
            // `try_wait` until it exits or the deadline expires.
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {
                    if deadline.is_some_and(|d| Instant::now() >= d) {
                        // Kill path: return at once (reader already
                        // joined at disconnect; nothing to drain).
                        kill_and_reap(&mut child);
                        return Err(StreamError::Timeout);
                    }
                    let sleep_for = match deadline {
                        Some(d) => WAVEFORM_POLL_INTERVAL
                            .min(d.saturating_duration_since(Instant::now())),
                        None => WAVEFORM_POLL_INTERVAL,
                    };
                    if !sleep_for.is_zero() {
                        std::thread::sleep(sleep_for);
                    }
                }
                Err(_) => {
                    // Kill path: return at once (reader already
                    // joined at disconnect; nothing to drain).
                    kill_and_reap(&mut child);
                    return Err(StreamError::ExitFailed);
                }
            }
            continue;
        }

        match chunk_rx.recv_timeout(WAVEFORM_POLL_INTERVAL) {
            Ok(samples) => {
                total += samples.len() as u64;
                sink(&samples);
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                // The channel drained to disconnection (every queued
                // chunk was already folded above on earlier `Ok`s);
                // only now join the reader for its read-failure flag.
                if let Some(handle) = reader_handle.take() {
                    read_failed = handle.join().unwrap_or(true);
                }
                reader_done = true;
                if read_failed {
                    kill_and_reap(&mut child);
                    return Err(StreamError::ReadFailed);
                }
                continue;
            }
        }

        // Poll the child + deadline every iteration: at most every
        // `WAVEFORM_POLL_INTERVAL` when idle, once per chunk when
        // streaming (so a continuous decode cannot starve the
        // deadline).
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if deadline.is_some_and(|d| Instant::now() >= d) {
                    // Kill path: reap, then return at once. Dropping
                    // `chunk_rx`/`reader_handle` on return detaches
                    // the reader, which unblocks via EOF/send-failure
                    // and exits on its own — never join here, or a
                    // stdout-inheriting descendant could delay EOF
                    // past the deadline (audit §9.2).
                    kill_and_reap(&mut child);
                    return Err(StreamError::Timeout);
                }
            }
            Err(_) => {
                // Kill path: same detached-reader rule as above.
                kill_and_reap(&mut child);
                return Err(StreamError::ExitFailed);
            }
        }
    };

    // Natural exit only: drain before join. The reader may be
    // blocked sending on the full bounded channel (or still reading
    // buffered pipe data); fold the tail into `sink` until it
    // disconnects, then join for the read-failure flag.
    while let Ok(samples) = chunk_rx.recv() {
        total += samples.len() as u64;
        sink(&samples);
    }
    if !reader_done {
        if let Some(handle) = reader_handle.take() {
            read_failed = handle.join().unwrap_or(true);
        }
    }
    if read_failed {
        Err(StreamError::ReadFailed)
    } else if exited_status.success() {
        Ok(total)
    } else {
        Err(StreamError::ExitFailed)
    }
}

/// Per-process counter making [`peaks_from_audio_file`]'s temp WAV names
/// unique within a run (combined with the pid, mirroring the whisper
/// sidecar's `TEMP_OUTPUT_COUNTER` pattern in `whisper_sidecar.rs`).
static WAVEFORM_TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Unique temp WAV path for one [`peaks_from_audio_file`] decode:
/// `openreel-waveform-<pid>-<counter>.wav` under `std::env::temp_dir()`.
fn peaks_temp_wav_path() -> PathBuf {
    let counter = WAVEFORM_TEMP_COUNTER.fetch_add(1, Ordering::SeqCst);
    std::env::temp_dir().join(format!(
        "openreel-waveform-{}-{counter}.wav",
        std::process::id()
    ))
}

/// ffmpeg argv decoding `input` to the stereo 48 kHz 16-bit PCM WAV at
/// `output`:
///
/// `-hide_banner -protocol_whitelist file -i <input> -vn -ac 2 -ar
/// 48000 -c:a pcm_s16le -f wav <output>`
///
/// Delegates to `editor_core::decode_args::build_audio_wav_args` with
/// `(channels, sample_rate) == (2, 48000)`: `-hide_banner` heads the
/// argv, `-protocol_whitelist file` immediately precedes `-i` (narrowed
/// to `file` so a crafted path cannot make ffmpeg fetch a network URL),
/// `-vn` drops video, `-ac 2` keeps/widens to two channels, `-ar 48000`
/// resamples to 48 kHz, and `-c:a pcm_s16le -f wav` emits the 16-bit
/// PCM WAV [`peaks_from_audio_file`] reads back. `output` is the final
/// argv element and there is no `-y`: the temp output path is unique
/// per call (see `peaks_temp_wav_path`), and the spawn sets stdin to
/// null, so ffmpeg can never block on an overwrite prompt. Pure argv
/// construction: no spawn. Input/output are converted via
/// `to_string_lossy` for the builder's `&str` parameters, then mapped
/// to `OsString`s; the infallible return type is kept because the
/// builder's `Err` arm is unreachable here (see the fallback below).
pub fn build_peaks_decode_args(input: &Path, output: &Path) -> Vec<OsString> {
    let input_str = input.to_string_lossy();
    let output_str = output.to_string_lossy();
    match editor_core::decode_args::build_audio_wav_args(
        &input_str,
        &output_str,
        2,
        48000,
    ) {
        Ok(args) => args.into_iter().map(OsString::from).collect(),
        Err(_) => build_peaks_decode_args_fallback(input, output),
    }
}

/// Fallback argv for [`build_peaks_decode_args`] if the delegated
/// `editor_core::decode_args::build_audio_wav_args` call ever returned
/// `Err`: the previous local 14-token form (no leading `-hide_banner`),
/// with paths passed as `OsString`s verbatim.
///
/// Documented unreachable-but-safe: the builder only errs on
/// `channels` outside `1..=8` or `sample_rate` outside
/// `8000..=192000`, and `(2, 48000)` is const-valid, while the `&str`
/// inputs (from `to_string_lossy`) cannot fail validation — so the
/// `Err` arm of the delegating match can never be taken. It is kept so
/// this fallback construction stays available without panicking if
/// that invariant ever changes.
fn build_peaks_decode_args_fallback(input: &Path, output: &Path) -> Vec<OsString> {
    vec![
        OsString::from("-protocol_whitelist"),
        OsString::from("file"),
        OsString::from("-i"),
        input.as_os_str().to_os_string(),
        OsString::from("-vn"),
        OsString::from("-ac"),
        OsString::from("2"),
        OsString::from("-ar"),
        OsString::from("48000"),
        OsString::from("-c:a"),
        OsString::from("pcm_s16le"),
        OsString::from("-f"),
        OsString::from("wav"),
        output.as_os_str().to_os_string(),
    ]
}

/// Last ~500 bytes of an ffmpeg stderr capture, lossy-decoded and
/// single-lined for inclusion in an error string: trim, advance past
/// any multi-byte char the cut lands inside (never panics on a
/// mid-char cut), then collapse whitespace runs to single spaces.
fn peaks_stderr_tail(stderr: &[u8]) -> String {
    const MAX_TAIL_BYTES: usize = 500;
    let text = String::from_utf8_lossy(stderr);
    let text = text.trim();
    let mut start = text.len().saturating_sub(MAX_TAIL_BYTES);
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..]
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Peaks from a decoded 16-bit PCM WAV at `path`: deinterleave the
/// `i16` samples to `f32` (`/ 32768.0`) channel slices and fold them
/// through [`peaks_from_stereo`]. Channel 0 becomes `left`, channel 1
/// `right` (a mono file leaves `right` empty, contributing `0.0` per
/// bucket); any further channels are stepped over and ignored. This
/// is the read-back half of [`peaks_from_audio_file`], factored out so
/// it can be exercised on a hand-written WAV with no ffmpeg present.
///
/// # Errors
///
/// `Err(String)` — never a panic — when the file cannot be opened or
/// read as a WAV, has zero channels (which would make the deinterleave
/// step a division by zero), or is not 16-bit integer PCM (the only
/// shape [`build_peaks_decode_args`] produces).
fn peaks_from_decoded_wav(path: &Path, buckets: usize) -> Result<Vec<f32>, String> {
    let mut reader = hound::WavReader::open(path)
        .map_err(|err| format!("failed to open decoded wav {}: {err}", path.display()))?;
    let spec = reader.spec();
    if spec.channels == 0 {
        return Err(format!("decoded wav has no channels: {}", path.display()));
    }
    if !matches!(spec.sample_format, hound::SampleFormat::Int) || spec.bits_per_sample != 16 {
        return Err(format!(
            "decoded wav is not 16-bit int PCM (format={:?} bits_per_sample={}): {}",
            spec.sample_format,
            spec.bits_per_sample,
            path.display()
        ));
    }
    let channels = spec.channels as usize;
    let mut left: Vec<f32> = Vec::new();
    let mut right: Vec<f32> = Vec::new();
    for (index, sample) in reader.samples::<i16>().enumerate() {
        let sample = sample
            .map_err(|err| format!("failed to read decoded wav {}: {err}", path.display()))?;
        let value = f32::from(sample) / 32768.0;
        match index % channels {
            0 => left.push(value),
            1 => right.push(value),
            _ => {}
        }
    }
    Ok(peaks_from_stereo(&left, &right, buckets))
}

/// Synchronous peaks from the audio file at `input`: decode it with the
/// explicit `ffmpeg` binary to a temporary stereo 48 kHz WAV (see
/// [`build_peaks_decode_args`]), read that WAV back, and return
/// [`peaks_from_stereo`] over its channels.
///
/// This is the `Result`-returning, explicit-path counterpart of the
/// streaming [`decode_peaks_for_media`] (which resolves ffmpeg via
/// [`crate::export::ffmpeg_program`] — the `OPENREEL_FFMPEG` env
/// chain, degrading to bare `"ffmpeg"` resolved on the OS `PATH` —
/// decodes mono 8 kHz `f32le` on a worker thread, and sends an empty
/// vec on any failure): callers that hold a bundled ffmpeg
/// path and want the failure reason — or full-rate stereo peaks —
/// use this one instead. It blocks the calling thread for the whole
/// decode, so call it off the UI thread.
///
/// Flow: `ffmpeg.exists()` is pre-checked first (a bare `"ffmpeg"`
/// resolved only via `PATH` fails it, exactly as in
/// `editor_core::decode_args::decode_whisper_wav`); the decode runs
/// with `Command::output` capture (stdin null, no window on Windows)
/// into a unique temp WAV (`openreel-waveform-<pid>-<counter>.wav`
/// under `std::env::temp_dir()`, see `peaks_temp_wav_path`). The temp
/// WAV is removed best-effort on *every* path after the decode step —
/// success, spawn failure, non-zero exit, and read-back failure alike —
/// before this function returns.
///
/// # Errors
///
/// Returns `Err(String)` — and never panics — when `ffmpeg` does not
/// exist (`"ffmpeg not found: …"`), fails to spawn, exits non-zero
/// (the error carries the last ~500 bytes of its stderr, via
/// `peaks_stderr_tail`), or produces output that is not a readable
/// 16-bit PCM WAV (see `peaks_from_decoded_wav`). `buckets == 0`
/// yields `Ok(vec![])` via [`peaks_from_stereo`] once the decode and
/// read-back succeed; an empty-but-valid decode yields `buckets`
/// zero peaks.
pub fn peaks_from_audio_file(
    ffmpeg: &Path,
    input: &Path,
    buckets: usize,
) -> Result<Vec<f32>, String> {
    if !ffmpeg.exists() {
        return Err(format!("ffmpeg not found: {}", ffmpeg.display()));
    }
    let temp_wav = peaks_temp_wav_path();
    let result = peaks_from_audio_file_with_temp(ffmpeg, input, &temp_wav, buckets);
    // Deleted on ALL paths after the decode step (success and every
    // error above alike); a missing file (spawn failure, or ffmpeg
    // exiting before creating output) is not an error here.
    let _ = std::fs::remove_file(&temp_wav);
    result
}

/// Decode-then-read core of [`peaks_from_audio_file`] against an
/// already-chosen temp `output` path (the caller owns that path's
/// deletion — see the wrapper). Spawn/non-zero handling mirrors
/// `editor_core::decode_args::decode_whisper_wav`'s runner.
fn peaks_from_audio_file_with_temp(
    ffmpeg: &Path,
    input: &Path,
    output: &Path,
    buckets: usize,
) -> Result<Vec<f32>, String> {
    let argv = build_peaks_decode_args(input, output);
    let mut command = Command::new(ffmpeg);
    command
        .args(argv.iter().map(|arg| arg.as_os_str()))
        .stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW, like the rest of the desktop shell's spawns:
        // a console-less GUI process must not flash a terminal.
        command.creation_flags(0x0800_0000);
    }
    let spawned = command
        .output()
        .map_err(|err| format!("failed to run ffmpeg at {}: {err}", ffmpeg.display()))?;
    if !spawned.status.success() {
        let tail = peaks_stderr_tail(&spawned.stderr);
        return Err(if tail.is_empty() {
            format!("ffmpeg peaks decode failed with {}", spawned.status)
        } else {
            format!(
                "ffmpeg peaks decode failed with {}: {tail}",
                spawned.status
            )
        });
    }
    peaks_from_decoded_wav(output, buckets)
}

/// Timed counterpart of [`peaks_from_audio_file`]
/// (RUNNER-TIMEOUT-POLICY §8 P1-2): identical exists-check, argv (see
/// [`build_peaks_decode_args`]), temp-WAV cleanup, spawn/non-zero
/// error shapes, and `hound` read-back (through
/// `peaks_from_decoded_wav`), but the decode spawn runs on
/// `editor_core::ffmpeg::run_command_timed` and is killed at
/// `timeout`. Only the decode is bounded — the read-back after a
/// successful decode is not timed. Sinks follow the §4.4 row for
/// this runner: stdout `Null` (the decoded WAV is the argv output
/// file) and stderr `Capture` (the trailing tail feeding
/// `peaks_stderr_tail`), with Windows `CREATE_NO_WINDOW` set as in
/// the untimed spawn. Production callers compute `timeout`
/// themselves (§5 decode budget: 30 s + 2 s per media-minute,
/// capped at 1800 s, with the §3.4 env override consulted at the
/// call site); this function takes the budget as given.
///
/// Order: `ffmpeg.exists()` first (`"ffmpeg not found: …"` verbatim,
/// even for a zero timeout), then the helper's pre-spawn zero-timeout
/// check — a zero `timeout` therefore yields the timeout error
/// below before any spawn (a directory program proves it in the
/// tests: it exists but could not spawn, yet reports timeout, not
/// spawn failure).
///
/// # Errors
///
/// Same shapes as [`peaks_from_audio_file`], plus timeout: `Err` —
/// never a panic — when `ffmpeg` does not exist, fails to spawn (or
/// the timed wait fails), exits non-zero (the error carries the
/// last ~500 bytes of its stderr, via `peaks_stderr_tail`), or
/// produces output that is not a readable 16-bit PCM WAV (see
/// `peaks_from_decoded_wav`). A timeout (expiry, or zero before
/// spawn) yields
/// `Err("ffmpeg peaks decode timed out after {timeout:?}: {input}")`
/// (§6 normative string); the child is killed and reaped by the
/// helper and no partial WAV is read back. The temp WAV is deleted
/// on every path after the decode step, exactly as untimed.
pub fn peaks_from_audio_file_with_timeout(
    ffmpeg: &Path,
    input: &Path,
    buckets: usize,
    timeout: Duration,
) -> Result<Vec<f32>, String> {
    if !ffmpeg.exists() {
        return Err(format!("ffmpeg not found: {}", ffmpeg.display()));
    }
    let temp_wav = peaks_temp_wav_path();
    let result =
        peaks_from_audio_file_with_temp_timed(ffmpeg, input, &temp_wav, buckets, timeout);
    // Deleted on ALL paths after the decode step (success and every
    // error above alike); a missing file (spawn failure, timeout
    // before spawn, or ffmpeg exiting before creating output) is
    // not an error here.
    let _ = std::fs::remove_file(&temp_wav);
    result
}

/// Decode-then-read core of [`peaks_from_audio_file_with_timeout`]
/// against an already-chosen temp `output` path (the caller owns
/// that path's deletion — see the wrapper). The spawn/non-zero
/// handling mirrors [`peaks_from_audio_file_with_temp`]'s shapes,
/// with the decode bounded by `timeout` via
/// `editor_core::ffmpeg::run_command_timed`; the read-back tail is
/// the shared `peaks_from_decoded_wav`.
fn peaks_from_audio_file_with_temp_timed(
    ffmpeg: &Path,
    input: &Path,
    output: &Path,
    buckets: usize,
    timeout: Duration,
) -> Result<Vec<f32>, String> {
    let argv = build_peaks_decode_args(input, output);
    // §4.4 sink row for this runner: stdout discarded (the WAV goes
    // to the argv output file), stderr captured to its trailing
    // 64 KiB tail for `peaks_stderr_tail`; `no_window` preserves
    // the untimed spawn's Windows CREATE_NO_WINDOW (§4.1).
    let opts = editor_core::ffmpeg::TimedRunOpts::new(timeout)
        .with_sinks(
            editor_core::ffmpeg::CaptureSink::Null,
            editor_core::ffmpeg::CaptureSink::Capture,
        )
        .with_no_window(true);
    let waited =
        editor_core::ffmpeg::run_command_timed(ffmpeg.as_os_str(), &argv, &opts).map_err(
            |failure| match failure {
                editor_core::ffmpeg::TimedRunError::Timeout(_) => format!(
                    "ffmpeg peaks decode timed out after {timeout:?}: {}",
                    input.display()
                ),
                editor_core::ffmpeg::TimedRunError::SpawnFailed(msg)
                | editor_core::ffmpeg::TimedRunError::WaitFailed(msg) => {
                    format!("failed to run ffmpeg at {}: {msg}", ffmpeg.display())
                }
                // Unreachable: no cancel flag is ever passed here.
                editor_core::ffmpeg::TimedRunError::Cancelled => {
                    "ffmpeg peaks decode cancelled".to_string()
                }
            },
        )?;
    if !waited.status.success() {
        let tail = peaks_stderr_tail(&waited.stderr_tail);
        return Err(if tail.is_empty() {
            format!("ffmpeg peaks decode failed with {}", waited.status)
        } else {
            format!(
                "ffmpeg peaks decode failed with {}: {tail}",
                waited.status
            )
        });
    }
    peaks_from_decoded_wav(output, buckets)
}

/// Paints one vertically centered bar per peak across the available
/// width, in a rect `height` points tall spanning the remaining width.
///
/// A bar's played/unplayed color is chosen by comparing the bucket's
/// center fraction against `progress01` (clamped to `0.0..=1.0`; NaN
/// counts as 0.0). Peak magnitudes are clamped to `0.0..=1.0` for bar
/// height, with any non-zero peak getting at least a 1pt bar so quiet
/// audio stays visible. An empty `peaks` slice still allocates the
/// height so the surrounding layout does not collapse.
pub fn render_waveform(
    ui: &mut egui::Ui,
    peaks: &[f32],
    progress01: f32,
    height: f32,
) -> egui::Response {
    let height = if height.is_finite() {
        height.max(0.0)
    } else {
        0.0
    };
    let width = ui.available_width();
    let width = if width.is_finite() { width.max(0.0) } else { 0.0 };
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    if peaks.is_empty() || rect.width() <= 0.0 || rect.height() <= 0.0 {
        return response;
    }

    let progress = if progress01.is_finite() {
        progress01.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let painter = ui.painter();
    let slot_width = rect.width() / peaks.len() as f32;
    // Bars take 75% of their slot, leaving a 25% gutter between buckets.
    let bar_width = (slot_width * 0.75).min(slot_width);
    let center_y = rect.center().y;
    for (i, &peak) in peaks.iter().enumerate() {
        let amplitude = if peak.is_nan() {
            0.0
        } else {
            peak.abs().clamp(0.0, 1.0)
        };
        let mut bar_height = amplitude * rect.height();
        if amplitude > 0.0 && bar_height < 1.0 {
            bar_height = 1.0f32.min(rect.height());
        }
        if bar_height <= 0.0 || bar_width <= 0.0 {
            continue;
        }
        let center_fraction = (i as f32 + 0.5) / peaks.len() as f32;
        let color = if center_fraction <= progress {
            PLAYED_COLOR
        } else {
            UNPLAYED_COLOR
        };
        let x = rect.left() + i as f32 * slot_width + (slot_width - bar_width) / 2.0;
        let bar_rect = egui::Rect::from_min_size(
            egui::pos2(x, center_y - bar_height / 2.0),
            egui::vec2(bar_width, bar_height),
        );
        painter.rect_filled(bar_rect, egui::Rounding::ZERO, color);
    }
    response
}

/// One filled meter segment from [`meter_rects`]: the segment rect
/// paired with its zone colour (green, then yellow, then red).
pub type MeterSegment = (egui::Rect, egui::Color32);

/// Pure zone geometry behind [`render_meter`]: the filled segments of a
/// horizontal meter bar over `rect` at `level01`, left to right, each
/// paired with its zone color (green, then yellow, then red).
///
/// `level01` is clamped to `0.0..=1.0` (`NaN` counts as `0.0`). Segments
/// are contiguous: green covers `0.0..min(level, METER_YELLOW_START)`,
/// yellow `METER_YELLOW_START..min(level, METER_RED_START)`, and red
/// `METER_RED_START..level`. A level exactly on a zone boundary ends the
/// previous zone there and produces no zero-width segment for the next.
/// Only the filled portion is returned (the caller paints the track);
/// a non-positive level or a degenerate (non-finite or empty) `rect`
/// yields no segments.
pub fn meter_rects(rect: egui::Rect, level01: f32) -> Vec<MeterSegment> {
    if !rect.width().is_finite()
        || !rect.height().is_finite()
        || rect.width() <= 0.0
        || rect.height() <= 0.0
    {
        return Vec::new();
    }
    let level = clamp01(level01);
    if level <= 0.0 {
        return Vec::new();
    }
    let zones = [
        (0.0, METER_YELLOW_START, METER_GREEN_COLOR),
        (METER_YELLOW_START, METER_RED_START, METER_YELLOW_COLOR),
        (METER_RED_START, 1.0, METER_RED_COLOR),
    ];
    let mut segments = Vec::new();
    for &(start, end, color) in &zones {
        let filled_end = level.min(end);
        if filled_end <= start {
            continue;
        }
        let segment = egui::Rect::from_min_max(
            egui::pos2(rect.left() + rect.width() * start, rect.top()),
            egui::pos2(rect.left() + rect.width() * filled_end, rect.bottom()),
        );
        segments.push((segment, color));
    }
    segments
}

/// Paints a horizontal live level meter [`METER_HEIGHT`] points tall
/// spanning the available width, filled to `level01` (clamped to
/// `0.0..=1.0`; `NaN` counts as `0.0`) over the theme slab track
/// ([`WaveformSlabColors::meter_background`]; dark branch: the legacy
/// [`METER_BACKGROUND_COLOR`]).
///
/// The fill is split into green/yellow/red zones by [`meter_rects`]
/// (see [`METER_YELLOW_START`] / [`METER_RED_START`]); a zero or
/// degenerate width still allocates the height so layout does not
/// collapse. Feed `level_at_time(peaks, playhead01)` for a meter that
/// follows the waveform playhead.
pub fn render_meter(ui: &mut egui::Ui, level01: f32) -> egui::Response {
    let width = ui.available_width();
    let width = if width.is_finite() { width.max(0.0) } else { 0.0 };
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(width, METER_HEIGHT), egui::Sense::hover());
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return response;
    }
    let painter = ui.painter();
    let slab_colors = waveform_slab_colors(ui.visuals().dark_mode);
    painter.rect_filled(rect, egui::Rounding::ZERO, slab_colors.meter_background);
    for (segment, color) in meter_rects(rect, level01) {
        painter.rect_filled(segment, egui::Rounding::ZERO, color);
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::Duration;

    #[test]
    fn silence_is_all_zero_peaks() {
        let peaks = compute_peaks(&[0.0; 999], 7);
        assert_eq!(peaks, vec![0.0; 7]);
    }

    #[test]
    fn impulse_lands_in_exactly_one_bucket() {
        let mut samples = vec![0.0_f32; 100];
        samples[37] = -1.0; // negative: peak must use the absolute value
        let peaks = compute_peaks(&samples, 10);
        let mut expected = vec![0.0_f32; 10];
        expected[3] = 1.0;
        assert_eq!(peaks, expected);
    }

    #[test]
    fn peak_is_max_abs_within_each_bucket() {
        let samples = [0.1, -0.5, 0.2, -0.25, 0.75, -0.1, 0.0, 0.3];
        assert_eq!(compute_peaks(&samples, 4), vec![0.5, 0.25, 0.75, 0.3]);
    }

    #[test]
    fn length_edges() {
        // No buckets requested.
        assert!(compute_peaks(&[1.0, -1.0], 0).is_empty());
        // No samples: still one (zero) entry per bucket.
        assert_eq!(compute_peaks(&[], 4), vec![0.0; 4]);
        // Both empty.
        assert!(compute_peaks(&[], 0).is_empty());
        // Single sample, single bucket.
        assert_eq!(compute_peaks(&[-0.25], 1), vec![0.25]);
        // More buckets than samples: floor partition, empty buckets are 0.
        assert_eq!(
            compute_peaks(&[0.5, -0.25], 4),
            vec![0.0, 0.5, 0.0, 0.25]
        );
        // NaN never raises a peak above a real sample.
        assert_eq!(compute_peaks(&[f32::NAN, 0.5], 1), vec![0.5]);
    }

    #[test]
    fn peaks_from_samples_exact_hand_values() {
        // Constant signal: every bucket is the constant's magnitude,
        // sign irrelevant.
        assert_eq!(peaks_from_samples(&[0.5; 8], 4), vec![0.5; 4]);
        assert_eq!(peaks_from_samples(&[-0.25; 4], 2), vec![0.25; 2]);
        // Alternating signs: the absolute value wins within a bucket,
        // and each single-sample bucket keeps its own magnitude.
        let alternating = [0.5, -0.5, 0.25, -0.25];
        assert_eq!(peaks_from_samples(&alternating, 2), vec![0.5, 0.25]);
        assert_eq!(
            peaks_from_samples(&alternating, 4),
            vec![0.5, 0.5, 0.25, 0.25]
        );
        // Uneven magnitudes, one max-abs per bucket (same hand values
        // as the `compute_peaks` partition test, all within 0..=1).
        let samples = [0.1, -0.5, 0.2, -0.25, 0.75, -0.1, 0.0, 0.3];
        assert_eq!(peaks_from_samples(&samples, 4), vec![0.5, 0.25, 0.75, 0.3]);
        // Single bucket over everything.
        assert_eq!(peaks_from_samples(&samples, 1), vec![0.75]);
    }

    #[test]
    fn peaks_from_samples_single_spike_lands_in_its_bucket() {
        // 100 samples into 10 buckets of 10: index 29 is the last
        // sample of bucket 2, index 30 the first of bucket 3.
        for (index, bucket) in [(29_usize, 2_usize), (30, 3), (37, 3), (99, 9)] {
            let mut samples = vec![0.0_f32; 100];
            samples[index] = -1.0; // negative: peak uses the absolute value
            let mut expected = vec![0.0_f32; 10];
            expected[bucket] = 1.0;
            assert_eq!(
                peaks_from_samples(&samples, 10),
                expected,
                "spike at index {index}"
            );
        }
    }

    #[test]
    fn peaks_from_samples_empty_and_zero_buckets() {
        assert!(peaks_from_samples(&[1.0, -1.0], 0).is_empty());
        assert!(peaks_from_samples(&[], 0).is_empty());
        assert_eq!(peaks_from_samples(&[], 4), vec![0.0; 4]);
        assert_eq!(peaks_from_samples(&[-0.5], 1), vec![0.5]);
        // Stereo edges: no buckets, and both channels empty.
        assert!(peaks_from_stereo(&[1.0], &[-1.0], 0).is_empty());
        assert_eq!(peaks_from_stereo(&[], &[], 3), vec![0.0; 3]);
    }

    #[test]
    fn peaks_from_samples_more_buckets_than_samples_uses_fallback_sample() {
        // n=2, b=4: ranges are [0,0) [0,1) [1,1) [1,2); the empty
        // ranges fall back to the sample at min(start, n - 1), unlike
        // `compute_peaks` whose empty buckets are 0.0.
        assert_eq!(
            peaks_from_samples(&[0.5, -0.25], 4),
            vec![0.5, 0.5, 0.25, 0.25]
        );
        // n=1, b=3: every bucket resolves to the only sample.
        assert_eq!(peaks_from_samples(&[-0.5], 3), vec![0.5; 3]);
        // n=3, b=5: ranges [0,0) [0,1) [1,1) [1,2) [2,3).
        assert_eq!(
            peaks_from_samples(&[0.5, -0.25, 0.75], 5),
            vec![0.5, 0.5, 0.25, 0.25, 0.75]
        );
    }

    #[test]
    fn peaks_from_samples_non_finite_treated_as_zero_and_clamps_to_one() {
        // Non-finite samples count as 0.0 — including `+inf`, which
        // `clamp01` alone would saturate to 1.0.
        assert_eq!(
            peaks_from_samples(&[f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.5], 1),
            vec![0.5]
        );
        assert_eq!(
            peaks_from_samples(&[f32::NAN, f32::INFINITY, f32::NEG_INFINITY], 3),
            vec![0.0; 3]
        );
        // The empty-range fallback sample is sanitized the same way:
        // n=2, b=4 over [inf, 0.5] -> [fallback inf, range inf, fallback, range].
        assert_eq!(
            peaks_from_samples(&[f32::INFINITY, 0.5], 4),
            vec![0.0, 0.0, 0.5, 0.5]
        );
        // Finite peaks above full scale clamp to 1.0.
        assert_eq!(
            peaks_from_samples(&[2.0, -1.5, 0.25], 3),
            vec![1.0, 1.0, 0.25]
        );
        assert_eq!(peaks_from_samples(&[2.0, -1.5, 0.25], 1), vec![1.0]);
    }

    #[test]
    fn peaks_from_stereo_takes_per_bucket_max_of_both_channels() {
        let left = [0.5, 0.0, 0.25, 0.0];
        let right = [0.0, 0.75, 0.0, 0.125];
        assert_eq!(
            peaks_from_stereo(&left, &right, 4),
            vec![0.5, 0.75, 0.25, 0.125]
        );
        // 2 buckets: left [0.5, 0.25], right [0.75, 0.125].
        assert_eq!(peaks_from_stereo(&left, &right, 2), vec![0.75, 0.25]);
        // Sanitizing and clamping apply per channel before the max:
        // left [inf -> 0, 2.0 -> 1.0], right [NaN -> 0, -0.5].
        assert_eq!(
            peaks_from_stereo(&[f32::INFINITY, 2.0], &[f32::NAN, -0.5], 2),
            vec![0.0, 1.0]
        );
    }

    #[test]
    fn peaks_from_stereo_mismatched_lengths_use_each_channels_own_partition() {
        // Left (n=4) into 4 buckets: [0.5, 0.25, 0.75, 0.0]. Right
        // (n=2) into its own 4-bucket partition [0,0) [0,1) [1,1) [1,2):
        // fallback/sample peaks [0.125, 0.125, 0.875, 0.875].
        let left = [0.5, -0.25, 0.75, 0.0];
        let right = [0.125, -0.875];
        assert_eq!(
            peaks_from_stereo(&left, &right, 4),
            vec![0.5, 0.25, 0.875, 0.875]
        );
        // Swapping the channels changes nothing (each still maps by
        // its own length).
        assert_eq!(
            peaks_from_stereo(&right, &left, 4),
            vec![0.5, 0.25, 0.875, 0.875]
        );
        // A missing channel contributes 0.0 to every bucket.
        assert_eq!(peaks_from_stereo(&left, &[], 2), vec![0.5, 0.75]);
        assert_eq!(peaks_from_stereo(&[], &right, 2), vec![0.125, 0.875]);
    }

    fn overview_col(min: f32, max: f32) -> OverviewColumn {
        OverviewColumn { min, max }
    }

    #[test]
    fn overview_columns_partitions_ranges_and_spike_column_has_min_lt_max() {
        // 8 peaks into 4 columns of 2: min/max are per-range extremes.
        assert_eq!(
            overview_columns(&[0.1, 0.5, 0.2, 0.25, 0.75, 0.1, 0.0, 0.3], 4),
            vec![
                overview_col(0.1, 0.5),
                overview_col(0.2, 0.25),
                overview_col(0.1, 0.75),
                overview_col(0.0, 0.3),
            ]
        );
        // Uneven floor partition: n=10 into 4 columns gives ranges
        // [0,2) [2,5) [5,7) [7,10).
        let peaks = [0.0, 0.125, 0.25, 0.375, 0.5, 0.0625, 0.75, 0.875, 0.1875, 0.625];
        assert_eq!(
            overview_columns(&peaks, 4),
            vec![
                overview_col(0.0, 0.125),
                overview_col(0.25, 0.5),
                overview_col(0.0625, 0.75),
                overview_col(0.1875, 0.875),
            ]
        );
        // A lone spike in otherwise silent peaks: its column spans
        // min < max and every other column stays at zero.
        let spike = overview_columns(&[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0], 4);
        assert_eq!(
            spike,
            vec![
                overview_col(0.0, 0.0),
                overview_col(0.0, 1.0),
                overview_col(0.0, 0.0),
                overview_col(0.0, 0.0),
            ]
        );
        assert!(spike[1].min < spike[1].max);
    }

    #[test]
    fn overview_columns_constant_single_column_and_empty_peaks() {
        // Constant peaks: every column is min == max == the constant.
        assert_eq!(
            overview_columns(&[0.5; 8], 4),
            vec![overview_col(0.5, 0.5); 4]
        );
        // One column over everything is the global min/max.
        assert_eq!(
            overview_columns(&[0.125, 0.875, 0.5], 1),
            vec![overview_col(0.125, 0.875)]
        );
        // Zero columns is always empty, even for empty peaks.
        assert!(overview_columns(&[0.5, 0.25], 0).is_empty());
        assert!(overview_columns(&[], 0).is_empty());
        // Empty peaks: one zero column per requested column.
        assert_eq!(
            overview_columns(&[], 4),
            vec![overview_col(0.0, 0.0); 4]
        );
    }

    #[test]
    fn overview_columns_empty_ranges_fall_back_to_single_sample() {
        // n=2, c=4: ranges [0,0) [0,1) [1,1) [1,2); the empty ranges
        // fall back to the peak at min(start, n - 1), so min == max.
        assert_eq!(
            overview_columns(&[0.5, 0.25], 4),
            vec![
                overview_col(0.5, 0.5),
                overview_col(0.5, 0.5),
                overview_col(0.25, 0.25),
                overview_col(0.25, 0.25),
            ]
        );
        // n=3, c=5: ranges [0,0) [0,1) [1,1) [1,2) [2,3).
        assert_eq!(
            overview_columns(&[0.5, 0.25, 0.75], 5),
            vec![
                overview_col(0.5, 0.5),
                overview_col(0.5, 0.5),
                overview_col(0.25, 0.25),
                overview_col(0.25, 0.25),
                overview_col(0.75, 0.75),
            ]
        );
        // n=1: every column resolves to the only peak.
        assert_eq!(
            overview_columns(&[0.375], 3),
            vec![overview_col(0.375, 0.375); 3]
        );
    }

    #[test]
    fn overview_columns_sanitizes_values_and_clamps_magnitudes() {
        // One peak per column: non-finite counts as 0.0 (including
        // +inf, which clamp01 alone would saturate to 1.0), finite
        // magnitudes clamp to 1.0, and a stray signed peak folds to
        // its magnitude via finite_sample_abs.
        assert_eq!(
            overview_columns(
                &[f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 2.0, -0.5, 0.25],
                6
            ),
            vec![
                overview_col(0.0, 0.0),
                overview_col(0.0, 0.0),
                overview_col(0.0, 0.0),
                overview_col(1.0, 1.0),
                overview_col(0.5, 0.5),
                overview_col(0.25, 0.25),
            ]
        );
        // A non-finite entry inside a multi-peak range counts as 0.0,
        // so it pulls the column's min to 0.0 rather than being
        // skipped; the max still sees the real peaks.
        assert_eq!(
            overview_columns(&[f32::NAN, 0.5, f32::INFINITY, 0.25], 1),
            vec![overview_col(0.0, 0.5)]
        );
        // The empty-range fallback sample is sanitized the same way:
        // n=2, c=4 over [inf, 0.5] -> fallback-inf, range-inf,
        // fallback, range.
        assert_eq!(
            overview_columns(&[f32::INFINITY, 0.5], 4),
            vec![
                overview_col(0.0, 0.0),
                overview_col(0.0, 0.0),
                overview_col(0.5, 0.5),
                overview_col(0.5, 0.5),
            ]
        );
        // Invariant over mixed unsorted input: 0.0 <= min <= max <= 1.0.
        for column in overview_columns(&[f32::NAN, 2.0, -0.25, 0.75], 3) {
            assert!(
                column.min >= 0.0 && column.min <= column.max && column.max <= 1.0,
                "column out of invariant range: {column:?}"
            );
        }
    }

    #[test]
    fn overview_columns_for_width_ceils_width_and_rejects_non_finite() {
        let peaks = [0.125, 0.875, 0.5, 0.25];
        // Zero and negative finite widths ask for zero columns.
        assert!(overview_columns_for_width(&peaks, 0.0).is_empty());
        assert!(overview_columns_for_width(&peaks, -3.5).is_empty());
        // Fractional widths ceil up to a whole pixel column.
        assert_eq!(
            overview_columns_for_width(&peaks, 0.01),
            overview_columns(&peaks, 1)
        );
        assert_eq!(
            overview_columns_for_width(&peaks, 1.5),
            overview_columns(&peaks, 2)
        );
        assert_eq!(
            overview_columns_for_width(&peaks, 4.0),
            overview_columns(&peaks, 4)
        );
        assert_eq!(
            overview_columns_for_width(&peaks, 4.01),
            vec![
                overview_col(0.125, 0.125),
                overview_col(0.125, 0.125),
                overview_col(0.875, 0.875),
                overview_col(0.5, 0.5),
                overview_col(0.25, 0.25),
            ]
        );
        // Non-finite widths are empty, never the 4096 cap.
        for width in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert!(
                overview_columns_for_width(&peaks, width).is_empty(),
                "width={width} must yield no columns"
            );
        }
        // Finite widths delegate for empty peaks too: zero columns.
        assert_eq!(
            overview_columns_for_width(&[], 3.0),
            vec![overview_col(0.0, 0.0); 3]
        );
        assert!(overview_columns_for_width(&[], f32::NAN).is_empty());
    }

    #[test]
    fn overview_columns_for_width_caps_columns_at_4096() {
        assert_eq!(MAX_OVERVIEW_COLUMNS, 4096);
        let peaks = [0.25, 0.75];
        assert_eq!(overview_columns_for_width(&peaks, 4096.0).len(), 4096);
        // 4095.1 ceils to exactly the cap.
        assert_eq!(overview_columns_for_width(&peaks, 4095.1).len(), 4096);
        // Anything wider is capped, not rounded up past it.
        assert_eq!(overview_columns_for_width(&peaks, 4096.1).len(), 4096);
        assert_eq!(overview_columns_for_width(&peaks, 100_000.0).len(), 4096);
        // The largest finite width saturates the cast, then caps.
        assert_eq!(overview_columns_for_width(&peaks, f32::MAX).len(), 4096);
        // ...while just under the cap is not truncated.
        assert_eq!(overview_columns_for_width(&peaks, 4000.0).len(), 4000);
    }

    #[test]
    fn downsample_peaks_length_edges_clone_sanitized_without_padding() {
        // Zero target always yields empty, input or not.
        assert!(downsample_peaks(&[1.0, -1.0], 0).is_empty());
        assert!(downsample_peaks(&[], 0).is_empty());
        // Empty input clones to empty for any target (never padded
        // up to `target_len` zero entries).
        assert!(downsample_peaks(&[], 1).is_empty());
        assert!(downsample_peaks(&[], 4).is_empty());
        // Target == len and target > len both clone element for
        // element, signs and magnitudes (no clamping) preserved.
        let peaks = [0.5, -0.25, 2.0];
        assert_eq!(downsample_peaks(&peaks, 3), vec![0.5, -0.25, 2.0]);
        assert_eq!(downsample_peaks(&peaks, 5), vec![0.5, -0.25, 2.0]);
        assert_eq!(downsample_peaks(&[-0.5], 1), vec![-0.5]);
        // The clone path sanitizes non-finite entries to 0.0.
        assert_eq!(
            downsample_peaks(&[f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -0.5], 4),
            vec![0.0, 0.0, 0.0, -0.5]
        );
        assert_eq!(
            downsample_peaks(&[f32::INFINITY, 0.5], 8),
            vec![0.0, 0.5]
        );
    }

    #[test]
    fn downsample_peaks_preserves_signed_peak_over_floor_partition() {
        // Pairs: [0.1, -0.5] -> -0.5, [0.2, -0.25] -> -0.25,
        // [0.75, -0.1] -> 0.75, [0.0, 0.3] -> 0.3. The sign of the
        // largest-magnitude element is kept, not folded away.
        let peaks = [0.1, -0.5, 0.2, -0.25, 0.75, -0.1, 0.0, 0.3];
        assert_eq!(
            downsample_peaks(&peaks, 4),
            vec![-0.5, -0.25, 0.75, 0.3]
        );
        // Single bucket over everything.
        assert_eq!(downsample_peaks(&[0.1, -0.9, 0.5], 1), vec![-0.9]);
        // Uneven floor partition, n=5 into 2: [0, 2) and [2, 5).
        assert_eq!(
            downsample_peaks(&[0.5, -0.25, 0.125, -0.75, 0.25], 2),
            vec![0.5, -0.75]
        );
        // Uneven floor partition, n=5 into 3: [0, 1), [1, 3), [3, 5).
        assert_eq!(
            downsample_peaks(&[-0.5, 0.25, -0.75, 0.125, 0.5], 3),
            vec![-0.5, -0.75, 0.5]
        );
        // Finite magnitudes above 1.0 are preserved, not clamped.
        assert_eq!(downsample_peaks(&[2.0, -1.5, 0.25], 1), vec![2.0]);
        assert_eq!(downsample_peaks(&[-2.0, 1.5], 1), vec![-2.0]);
    }

    #[test]
    fn downsample_peaks_ties_first_wins_and_non_finite_never_win() {
        // Equal magnitudes: the first element achieving the maximum
        // wins, so its sign is the surviving one.
        assert_eq!(downsample_peaks(&[-0.5, 0.5], 1), vec![-0.5]);
        assert_eq!(downsample_peaks(&[0.5, -0.5], 1), vec![0.5]);
        assert_eq!(downsample_peaks(&[0.25, -0.5, 0.5], 1), vec![-0.5]);
        // A strictly larger later element still wins; a later tie
        // for that new maximum does not replace it.
        assert_eq!(downsample_peaks(&[0.5, -0.75, 0.75], 1), vec![-0.75]);
        // Non-finite entries count as 0.0 inside a bucket: `±inf`
        // never beats a real finite peak and never saturates one.
        assert_eq!(
            downsample_peaks(&[f32::NAN, f32::NEG_INFINITY, 0.25], 1),
            vec![0.25]
        );
        assert_eq!(
            downsample_peaks(&[f32::INFINITY, -0.5], 1),
            vec![-0.5]
        );
        // An all-non-finite bucket yields 0.0.
        assert_eq!(
            downsample_peaks(&[f32::NAN, f32::INFINITY, f32::NEG_INFINITY], 1),
            vec![0.0]
        );
        // n=3 into 2: [0, 1) and [1, 3), both buckets all-non-finite.
        assert_eq!(
            downsample_peaks(&[f32::NAN, f32::INFINITY, f32::NEG_INFINITY], 2),
            vec![0.0, 0.0]
        );
    }

    #[test]
    fn overview_viewport_rect_clamps_swaps_and_sanitizes() {
        // (size, view_start01, view_end01, expected (x0, x1) offsets).
        let cases: &[(egui::Vec2, f32, f32, (f32, f32))] = &[
            // Full range and a plain sub-range of a 200-wide box.
            (egui::vec2(200.0, 40.0), 0.0, 1.0, (0.0, 200.0)),
            (egui::vec2(200.0, 40.0), 0.25, 0.75, (50.0, 150.0)),
            // Reversed range swaps.
            (egui::vec2(200.0, 40.0), 0.75, 0.25, (50.0, 150.0)),
            // Out-of-range ends clamp to the box edges.
            (egui::vec2(200.0, 40.0), -0.5, 2.0, (0.0, 200.0)),
            (egui::vec2(200.0, 40.0), 1.5, -1.0, (0.0, 200.0)),
            (egui::vec2(200.0, 40.0), 1.5, 0.5, (100.0, 200.0)),
            (egui::vec2(200.0, 40.0), 0.5, -0.25, (0.0, 100.0)),
            // Non-finite ends follow clamp01: NaN -> 0.0, +inf -> 1.0,
            // -inf -> 0.0, then swap if that reverses the range.
            (egui::vec2(200.0, 40.0), f32::NAN, 0.5, (0.0, 100.0)),
            (egui::vec2(200.0, 40.0), f32::INFINITY, 0.25, (50.0, 200.0)),
            (egui::vec2(200.0, 40.0), 0.5, f32::NEG_INFINITY, (0.0, 100.0)),
            (egui::vec2(200.0, 40.0), f32::NAN, f32::NAN, (0.0, 0.0)),
            // An empty (point) range stays a point; the painter skips it.
            (egui::vec2(200.0, 40.0), 0.5, 0.5, (100.0, 100.0)),
            (egui::vec2(200.0, 40.0), 0.0, 0.0, (0.0, 0.0)),
            (egui::vec2(200.0, 40.0), 1.0, 1.0, (200.0, 200.0)),
            // Fractional widths scale exactly; size.y is irrelevant.
            (egui::vec2(101.0, 7.0), 0.5, 1.0, (50.5, 101.0)),
            (egui::vec2(200.0, 0.0), 0.25, 0.75, (50.0, 150.0)),
            // Degenerate widths collapse to (0.0, 0.0) for any range.
            (egui::vec2(0.0, 40.0), 0.0, 1.0, (0.0, 0.0)),
            (egui::vec2(-10.0, 40.0), 0.25, 0.75, (0.0, 0.0)),
            (egui::vec2(f32::NAN, 40.0), 0.0, 1.0, (0.0, 0.0)),
            (egui::vec2(f32::INFINITY, 40.0), 0.0, 1.0, (0.0, 0.0)),
            (egui::vec2(f32::NEG_INFINITY, 40.0), 0.25, 0.75, (0.0, 0.0)),
        ];
        for &(size, start, end, expected) in cases {
            let got = overview_viewport_rect(size, start, end);
            assert_close(got.0, expected.0);
            assert_close(got.1, expected.1);
            assert!(
                got.0 <= got.1,
                "size={size:?} view=({start}, {end}) must not reverse: {got:?}"
            );
            if size.x.is_finite() && size.x > 0.0 {
                assert!(
                    got.0 >= 0.0 && got.1 <= size.x,
                    "size={size:?} view=({start}, {end}) must stay in box: {got:?}"
                );
            }
        }
        // Palette reuse: the viewport color is the distinct played
        // teal, the max span is the unplayed grey, the min core darker.
        assert_eq!(OVERVIEW_VIEWPORT_COLOR, PLAYED_COLOR);
        assert_eq!(OVERVIEW_MAX_COLOR, UNPLAYED_COLOR);
        assert_ne!(OVERVIEW_VIEWPORT_COLOR, OVERVIEW_MAX_COLOR);
        assert_ne!(OVERVIEW_MIN_COLOR, OVERVIEW_MAX_COLOR);
        assert_eq!(OVERVIEW_VIEWPORT_STROKE_WIDTH, 1.0);
    }

    #[test]
    fn overview_peaks_from_spans_single_span_mapping() {
        // Span == total with buckets == peaks.len(): bucket centers
        // 1.25/3.75/6.25/8.75 land in slices 0/1/2/3 (fractions
        // 0.125/0.375/0.625/0.875), so the peaks pass through exactly.
        let peaks = [0.125, 0.25, 0.5, 1.0];
        let spans = [(0.0, 10.0, &peaks[..])];
        assert_eq!(
            overview_peaks_from_spans(&spans, 10.0, 4),
            vec![0.125, 0.25, 0.5, 1.0]
        );

        // Offset span [2, 6) over total 8, buckets at centers
        // 1/3/5/7: only 3 and 5 are covered (fractions 0.25 -> slice
        // 0, 0.75 -> slice 1); the ends outside the span are 0.0.
        let peaks = [0.75, 0.25];
        let spans = [(2.0, 4.0, &peaks[..])];
        assert_eq!(
            overview_peaks_from_spans(&spans, 8.0, 4),
            vec![0.0, 0.75, 0.25, 0.0]
        );

        // Fewer buckets than peaks samples the bucket *center* only:
        // centers 2 and 6 of 8 peaks land in slices 2 and 6. A range
        // maximum over each half would give 1.0 for the first bucket.
        let peaks = [0.125, 0.25, 0.5, 1.0, 0.75, 0.625, 0.375, 0.875];
        let spans = [(0.0, 8.0, &peaks[..])];
        assert_eq!(overview_peaks_from_spans(&spans, 8.0, 2), vec![0.5, 0.375]);
    }

    #[test]
    fn overview_peaks_from_spans_overlapping_spans_take_max_and_gaps_are_zero() {
        // A covers [0, 6), B covers [2, 8); centers 1/3/5/7:
        // A gives 0.25/0.5/0.75/-, B gives -/1.0/0.125/0.375, and
        // each bucket is the max across the covering spans.
        let a = [0.25, 0.5, 0.75];
        let b = [1.0, 0.125, 0.375];
        let spans = [(0.0, 6.0, &a[..]), (2.0, 6.0, &b[..])];
        assert_eq!(
            overview_peaks_from_spans(&spans, 8.0, 4),
            vec![0.25, 1.0, 0.75, 0.375]
        );

        // A gap between spans reads as silence at uncovered centers.
        let first = [0.5];
        let second = [0.75];
        let spans = [(0.0, 2.0, &first[..]), (6.0, 2.0, &second[..])];
        assert_eq!(
            overview_peaks_from_spans(&spans, 8.0, 4),
            vec![0.5, 0.0, 0.0, 0.75]
        );

        // Half-open windows: a center exactly at a span's end belongs
        // to the next span (fraction 0), or is uncovered without one.
        let spans = [(0.0, 2.0, &first[..]), (2.0, 2.0, &second[..])];
        assert_eq!(overview_peaks_from_spans(&spans, 4.0, 1), vec![0.75]);
        let spans = [(0.0, 2.0, &first[..])];
        assert_eq!(overview_peaks_from_spans(&spans, 4.0, 1), vec![0.0]);
    }

    #[test]
    fn overview_peaks_from_spans_past_end_and_more_buckets_than_peaks() {
        // Span [6, 16) runs past the total 8: its fractions still use
        // the original duration 10, so the only covered center (7)
        // lands in slice 0 (fraction 0.1), never re-based to the
        // clipped tail window.
        let peaks = [0.25, 0.5, 0.75, 1.0];
        let spans = [(6.0, 10.0, &peaks[..])];
        assert_eq!(
            overview_peaks_from_spans(&spans, 8.0, 4),
            vec![0.0, 0.0, 0.0, 0.25]
        );

        // Span [0, 20) over total 10: both centers (2.5/7.5) fall in
        // slice 0 of 2; the second slice lies past the total and is
        // never sampled.
        let peaks = [0.125, 0.875];
        let spans = [(0.0, 20.0, &peaks[..])];
        assert_eq!(overview_peaks_from_spans(&spans, 10.0, 2), vec![0.125, 0.125]);

        // More buckets than peaks: centers step through the two
        // slices in halves (fractions 1/16 .. 15/16), so each peak
        // repeats across the four buckets of its half.
        let peaks = [0.5, 1.0];
        let spans = [(0.0, 4.0, &peaks[..])];
        assert_eq!(
            overview_peaks_from_spans(&spans, 4.0, 8),
            vec![0.5, 0.5, 0.5, 0.5, 1.0, 1.0, 1.0, 1.0]
        );

        // The final slice is reached by the last bucket's center
        // (fraction 0.875 -> index 1): no out-of-range index.
        let peaks = [0.25, 0.75];
        let spans = [(0.0, 4.0, &peaks[..])];
        assert_eq!(
            overview_peaks_from_spans(&spans, 4.0, 4),
            vec![0.25, 0.25, 0.75, 0.75]
        );
    }

    #[test]
    fn overview_peaks_from_spans_sanitizes_inputs_and_empty_spans() {
        let peaks = [1.0];
        let spans = [(0.0, 4.0, &peaks[..])];

        // Empty spans: silence at every resolution, and zero buckets
        // is always an empty vec (even for an invalid total).
        assert_eq!(overview_peaks_from_spans(&[], 8.0, 4), vec![0.0; 4]);
        assert!(overview_peaks_from_spans(&[], 8.0, 0).is_empty());
        assert!(overview_peaks_from_spans(&spans, 0.0, 0).is_empty());

        // Invalid totals are silence, never a panic.
        for total in [0.0, -3.5, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(
                overview_peaks_from_spans(&spans, total, 3),
                vec![0.0; 3],
                "total={total} must be all-zero"
            );
        }

        // Spans with a non-finite or non-positive duration, or with
        // no peaks, are skipped entirely.
        for duration in [0.0, -1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let spans = [(0.0, duration, &peaks[..])];
            assert_eq!(
                overview_peaks_from_spans(&spans, 4.0, 2),
                vec![0.0; 2],
                "duration={duration} must contribute nothing"
            );
        }
        let empty: [f32; 0] = [];
        let spans = [(0.0, 8.0, &empty[..])];
        assert_eq!(overview_peaks_from_spans(&spans, 8.0, 4), vec![0.0; 4]);
        // ...while a usable sibling span still contributes.
        let spans = [(0.0, 4.0, &empty[..]), (0.0, 4.0, &peaks[..])];
        assert_eq!(overview_peaks_from_spans(&spans, 4.0, 1), vec![1.0]);

        // Peak sanitizing matches `overview_value`: non-finite counts
        // as 0.0 (including +inf, not saturated to 1.0), signs fold
        // to magnitudes, finite over-scale clamps to 1.0.
        let peaks = [f32::NAN, f32::INFINITY, -0.5, 2.0];
        let spans = [(0.0, 4.0, &peaks[..])];
        assert_eq!(
            overview_peaks_from_spans(&spans, 4.0, 4),
            vec![0.0, 0.0, 0.5, 1.0]
        );

        // Negative/NaN/-inf starts sanitize to 0.0 (the window
        // re-anchors to [0, duration)): centers 0.5/1.5/2.5/3.5 land
        // in slices 0/0/1/1 of the re-anchored span.
        let peaks = [0.75, 0.25];
        for start in [-2.0, f32::NAN, f32::NEG_INFINITY] {
            let spans = [(start, 4.0, &peaks[..])];
            assert_eq!(
                overview_peaks_from_spans(&spans, 4.0, 4),
                vec![0.75, 0.75, 0.25, 0.25],
                "start={start} must sanitize to 0.0"
            );
        }
        // `+inf` start is preserved and never covers a finite center;
        // a start past the total is likewise uncovered.
        let loud = [1.0];
        let spans = [(f32::INFINITY, 4.0, &loud[..])];
        assert_eq!(overview_peaks_from_spans(&spans, 4.0, 2), vec![0.0; 2]);
        let spans = [(100.0, 4.0, &loud[..])];
        assert_eq!(overview_peaks_from_spans(&spans, 4.0, 2), vec![0.0; 2]);
    }

    #[test]
    fn paint_waveform_overview_smoke_headless() {
        // Headless egui harness (same pattern as the speed-curve smoke
        // test): painting must not panic for any degenerate input, a
        // valid call allocates exactly the requested size, and a
        // degenerate size allocates zero.
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                paint_waveform_overview(
                    ui,
                    &[0.0, 0.5, 1.0, 0.25],
                    egui::vec2(200.0, 48.0),
                    0.25,
                    0.75,
                );
                // Empty peaks: zero columns, center line + viewport only.
                paint_waveform_overview(ui, &[], egui::vec2(200.0, 48.0), 0.0, 1.0);
                // Sanitized peaks and a non-finite view range.
                paint_waveform_overview(
                    ui,
                    &[f32::NAN, f32::INFINITY, 2.0, -0.5],
                    egui::vec2(120.0, 32.0),
                    f32::NAN,
                    f32::INFINITY,
                );
                // Reversed and empty view ranges.
                paint_waveform_overview(ui, &[0.5], egui::vec2(200.0, 48.0), 0.75, 0.25);
                paint_waveform_overview(ui, &[0.5], egui::vec2(200.0, 48.0), 0.5, 0.5);
                // Degenerate sizes allocate zero and paint nothing.
                let degenerate =
                    paint_waveform_overview(ui, &[0.5], egui::vec2(0.0, 0.0), 0.0, 1.0);
                assert_close(degenerate.rect.width(), 0.0);
                assert_close(degenerate.rect.height(), 0.0);
                paint_waveform_overview(ui, &[0.5], egui::vec2(-10.0, 48.0), 0.0, 1.0);
                paint_waveform_overview(
                    ui,
                    &[0.5],
                    egui::vec2(f32::NAN, f32::INFINITY),
                    0.0,
                    1.0,
                );
                paint_waveform_overview(
                    ui,
                    &[0.5],
                    egui::vec2(200.0, f32::NEG_INFINITY),
                    0.0,
                    1.0,
                );
                // A valid call allocates exactly the requested size.
                let response = paint_waveform_overview(
                    ui,
                    &[0.25, 0.75],
                    egui::vec2(160.0, 40.0),
                    0.0,
                    1.0,
                );
                assert_close(response.rect.width(), 160.0);
                assert_close(response.rect.height(), 40.0);
            });
        });
    }

    #[test]
    fn paint_waveform_overview_in_rect_smoke_headless() {
        // Headless egui harness (same pattern as
        // `paint_waveform_overview_smoke_headless`): the in-rect
        // variant must not panic for any peaks/view/rect input,
        // degenerate rects paint nothing, and the allocating
        // delegate still allocates exactly the requested size.
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let rect = egui::Rect::from_min_size(
                    egui::pos2(10.0, 20.0),
                    egui::vec2(200.0, 48.0),
                );
                paint_waveform_overview_in_rect(
                    ui,
                    rect,
                    &[0.0, 0.5, 1.0, 0.25],
                    0.25,
                    0.75,
                );
                // Empty peaks: zero columns, center line + viewport only.
                paint_waveform_overview_in_rect(ui, rect, &[], 0.0, 1.0);
                // Sanitized peaks and a non-finite view range.
                paint_waveform_overview_in_rect(
                    ui,
                    rect,
                    &[f32::NAN, f32::INFINITY, 2.0, -0.5],
                    f32::NAN,
                    f32::INFINITY,
                );
                // Reversed and empty view ranges.
                paint_waveform_overview_in_rect(ui, rect, &[0.5], 0.75, 0.25);
                paint_waveform_overview_in_rect(ui, rect, &[0.5], 0.5, 0.5);
                // The intended composition: per-span peaks merged by
                // `overview_peaks_from_spans`, painted into the rect.
                let first = [0.9, 0.25];
                let second = [0.5, 0.75];
                let merged = overview_peaks_from_spans(
                    &[(0.0, 2.0, &first[..]), (3.0, 2.0, &second[..])],
                    5.0,
                    5,
                );
                paint_waveform_overview_in_rect(ui, rect, &merged, 0.0, 1.0);

                // Degenerate rects paint nothing and never panic:
                // zero width/height, reversed (negative width), and
                // non-finite width/height.
                let zero_width = egui::Rect::from_min_size(
                    egui::pos2(10.0, 20.0),
                    egui::vec2(0.0, 48.0),
                );
                paint_waveform_overview_in_rect(ui, zero_width, &[0.5], 0.0, 1.0);
                let zero_height = egui::Rect::from_min_size(
                    egui::pos2(10.0, 20.0),
                    egui::vec2(200.0, 0.0),
                );
                paint_waveform_overview_in_rect(ui, zero_height, &[0.5], 0.0, 1.0);
                let negative_width = egui::Rect {
                    min: egui::pos2(100.0, 20.0),
                    max: egui::pos2(50.0, 68.0),
                };
                paint_waveform_overview_in_rect(ui, negative_width, &[0.5], 0.0, 1.0);
                let infinite_width = egui::Rect {
                    min: egui::pos2(10.0, 20.0),
                    max: egui::pos2(f32::INFINITY, 68.0),
                };
                paint_waveform_overview_in_rect(ui, infinite_width, &[0.5], 0.0, 1.0);
                let nan_height = egui::Rect {
                    min: egui::pos2(10.0, 20.0),
                    max: egui::pos2(210.0, f32::NAN),
                };
                paint_waveform_overview_in_rect(ui, nan_height, &[0.5], 0.0, 1.0);

                // Delegate equivalence: the allocating variant still
                // allocates exactly the requested size (its existing
                // smoke test asserts the same), and its allocated
                // rect can be repainted through the in-rect variant.
                let response = paint_waveform_overview(
                    ui,
                    &[0.25, 0.75],
                    egui::vec2(160.0, 40.0),
                    0.0,
                    1.0,
                );
                assert_close(response.rect.width(), 160.0);
                assert_close(response.rect.height(), 40.0);
                paint_waveform_overview_in_rect(
                    ui,
                    response.rect,
                    &[0.25, 0.75],
                    0.0,
                    1.0,
                );
            });
        });
    }

    // --- video waveform scope (MIGRATION 3.3.8) ----------------------------

    #[test]
    fn luma709_rec709_coefficients() {
        // 0.2126*R + 0.7152*G + 0.0722*B (coefficients sum to 1.0):
        // black and white are the endpoints, grey passes through, and
        // each pure channel lands on its coefficient times 255.
        let cases: [((u8, u8, u8), f32); 6] = [
            ((0, 0, 0), 0.0),
            ((255, 255, 255), 255.0),
            ((128, 128, 128), 128.0),
            ((255, 0, 0), 54.213),
            ((0, 255, 0), 182.376),
            ((0, 0, 255), 18.411),
        ];
        for ((r, g, b), expected) in cases {
            let actual = luma709(r, g, b);
            assert!(
                (actual - expected).abs() < 0.01,
                "luma709({r}, {g}, {b}) = {actual}, expected {expected}"
            );
        }
    }

    #[test]
    fn waveform_scope_bin_index_row_major() {
        // Row-major over the scope grid: luma row 0 (black) first,
        // x advancing within a row.
        assert_eq!(bin_index(0, 0, 4), 0);
        assert_eq!(bin_index(3, 0, 4), 3);
        assert_eq!(bin_index(0, 1, 4), 4);
        assert_eq!(bin_index(3, 3, 4), 15);
        assert_eq!(bin_index(1, 2, 7), 15);
        assert_eq!(bin_index(0, 511, 512), 511 * 512);
    }

    #[test]
    fn waveform_scope_intensity_is_log_scaled() {
        assert_eq!(waveform_scope_intensity(0, 100), 0.0);
        assert_eq!(waveform_scope_intensity(0, 0), 0.0);
        assert_eq!(waveform_scope_intensity(5, 0), 0.0);
        assert_close(waveform_scope_intensity(100, 100), 1.0);
        // Saturation above the max, never above 1.0.
        assert_close(waveform_scope_intensity(1000, 100), 1.0);
        // Log scale: one count against a max of 100 reads well above
        // the linear 0.01 (ln(2)/ln(101) ~= 0.15) and rises monotonically.
        let faint = waveform_scope_intensity(1, 100);
        assert!(faint > 0.1 && faint < 0.2, "faint={faint}");
        let mut previous = 0.0_f32;
        for count in [1_u32, 2, 5, 10, 50, 99, 100] {
            let intensity = waveform_scope_intensity(count, 100);
            assert!(intensity > previous, "count={count} must rise");
            previous = intensity;
        }
    }

    #[test]
    fn waveform_scope_white_pixel_top_black_pixel_bottom() {
        // White: luma 255 -> the top luma row, every channel counted.
        let white = waveform_scope_from_rgba(&[255, 255, 255, 255], 1, 1, 4, 4)
            .expect("1x1 white frame");
        assert_eq!(white.width, 4);
        assert_eq!(white.height, 4);
        assert_eq!(white.bins.len(), 16);
        assert_eq!(white.bins[bin_index(0, 3, 4)], [1, 1, 1]);
        // ...and nowhere else: all channels sum to the one pixel.
        let totals = white.bins.iter().fold([0_u32; 3], |acc, bin| {
            [acc[0] + bin[0], acc[1] + bin[1], acc[2] + bin[2]]
        });
        assert_eq!(totals, [1, 1, 1]);

        // Black: luma 0 -> the bottom luma row, every channel counted.
        let black = waveform_scope_from_rgba(&[0, 0, 0, 255], 1, 1, 4, 4)
            .expect("1x1 black frame");
        assert_eq!(black.bins[bin_index(0, 0, 4)], [1, 1, 1]);

        // Alpha is ignored: a fully transparent white pixel still counts.
        let transparent_white = waveform_scope_from_rgba(&[255, 255, 255, 0], 1, 1, 4, 4)
            .expect("1x1 transparent white frame");
        assert_eq!(transparent_white, white);
    }

    #[test]
    fn waveform_scope_bins_by_x_bucket_and_luma() {
        // 2x1 frame [black, white] into a 2x4 scope: the black pixel
        // owns the bottom-left bin, the white pixel the top-right.
        let rgba = [0, 0, 0, 255, 255, 255, 255, 255];
        let scope = waveform_scope_from_rgba(&rgba, 2, 1, 2, 4).expect("2x1 frame");
        assert_eq!(scope.bins[bin_index(0, 0, 2)], [1, 1, 1]);
        assert_eq!(scope.bins[bin_index(1, 3, 2)], [1, 1, 1]);

        // 4x1 all-white into a 2-wide scope folds columns pairwise:
        // two pixels per x bucket at the top row.
        let rgba = [255_u8; 16];
        let scope = waveform_scope_from_rgba(&rgba, 4, 1, 2, 4).expect("4x1 white frame");
        assert_eq!(scope.bins[bin_index(0, 3, 2)], [2, 2, 2]);
        assert_eq!(scope.bins[bin_index(1, 3, 2)], [2, 2, 2]);

        // Pure red has Rec.709 luma 54.213, so at scope height 256 it
        // lands on luma row 54 (in every channel at once — the y axis
        // is the shared luma, not the per-channel value).
        let scope = waveform_scope_from_rgba(&[255, 0, 0, 255], 1, 1, 1, 256)
            .expect("1x1 red frame");
        assert_eq!(scope.bins[bin_index(0, 54, 1)], [1, 1, 1]);

        // Mid grey (128): luma 128 scales to row 2 of 4
        // (round(128/255 * 3) = round(1.505) = 2).
        let scope = waveform_scope_from_rgba(&[128, 128, 128, 255], 1, 1, 1, 4)
            .expect("1x1 grey frame");
        assert_eq!(scope.bins[bin_index(0, 2, 1)], [1, 1, 1]);

        // Bytes beyond the first width*height pixels (including a
        // trailing incomplete pixel) are ignored.
        let mut padded = vec![255_u8; 16];
        padded.extend_from_slice(&[1, 2, 3]);
        let scope = waveform_scope_from_rgba(&padded, 4, 1, 2, 4).expect("padded frame");
        assert_eq!(scope.bins[bin_index(0, 3, 2)], [2, 2, 2]);
        assert_eq!(scope.bins[bin_index(1, 3, 2)], [2, 2, 2]);
    }

    #[test]
    fn waveform_scope_dims_sanitize_and_cap() {
        let pixel = [255_u8, 255, 255, 255];
        // Any zero dimension — frame or scope — is None.
        assert_eq!(waveform_scope_from_rgba(&pixel, 0, 1, 4, 4), None);
        assert_eq!(waveform_scope_from_rgba(&pixel, 1, 0, 4, 4), None);
        assert_eq!(waveform_scope_from_rgba(&pixel, 1, 1, 0, 4), None);
        assert_eq!(waveform_scope_from_rgba(&pixel, 1, 1, 4, 0), None);
        assert_eq!(waveform_scope_from_rgba(&[], 0, 0, 0, 0), None);

        // Short buffers are None (a 2x2 frame needs 16 bytes), as is
        // an overflowing frame size.
        assert_eq!(waveform_scope_from_rgba(&pixel, 2, 2, 4, 4), None);
        assert_eq!(waveform_scope_from_rgba(&[0_u8; 15], 2, 2, 4, 4), None);
        assert_eq!(waveform_scope_from_rgba(&[], 1, 1, 4, 4), None);
        assert_eq!(waveform_scope_from_rgba(&pixel, u32::MAX, u32::MAX, 4, 4), None);

        // Scope dimensions cap at 512 per axis (stored clamped), and
        // exactly 512 is kept as-is.
        let capped = waveform_scope_from_rgba(&pixel, 1, 1, 1000, 999).expect("capped scope");
        assert_eq!(capped.width, WAVEFORM_SCOPE_MAX_DIM);
        assert_eq!(capped.height, WAVEFORM_SCOPE_MAX_DIM);
        assert_eq!(capped.bins.len(), 512 * 512);
        // The white pixel still lands in the very top-left bin.
        assert_eq!(capped.bins[bin_index(0, 511, 512)], [1, 1, 1]);
        let exact = waveform_scope_from_rgba(&pixel, 1, 1, 512, 513).expect("513 clamps");
        assert_eq!(exact.width, 512);
        assert_eq!(exact.height, 512);
    }

    #[test]
    fn paint_waveform_scope_smoke_headless() {
        // Headless egui harness (same pattern as the overview smoke
        // tests): painting must not panic for any data or size input.
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                // Built data: one white and one black pixel.
                let built = waveform_scope_from_rgba(
                    &[0, 0, 0, 255, 255, 255, 255, 255],
                    2,
                    1,
                    2,
                    4,
                )
                .expect("2x1 frame");
                paint_waveform_scope(ui, &built, egui::vec2(200.0, 120.0));
                // Hand-built data with differing per-channel counts
                // (per-channel normalization) and zero channels.
                let hand_built = WaveformScopeData {
                    bins: vec![[100, 1, 0], [3, 50, 25], [0, 0, 0], [7, 7, 7]],
                    width: 2,
                    height: 2,
                };
                paint_waveform_scope(ui, &hand_built, egui::vec2(200.0, 120.0));
                // Default/empty data and an all-zero grid: background only.
                paint_waveform_scope(ui, &WaveformScopeData::default(), egui::vec2(200.0, 120.0));
                let zeroed = WaveformScopeData {
                    bins: vec![[0; 3]; 16],
                    width: 4,
                    height: 4,
                };
                paint_waveform_scope(ui, &zeroed, egui::vec2(200.0, 120.0));
                // Inconsistent data (bins do not cover width*height):
                // background only, never a panic or out-of-bounds read.
                let inconsistent = WaveformScopeData {
                    bins: vec![[1, 1, 1]],
                    width: 4,
                    height: 4,
                };
                paint_waveform_scope(ui, &inconsistent, egui::vec2(200.0, 120.0));
                let surplus = WaveformScopeData {
                    bins: vec![[1, 1, 1]; 4],
                    width: 1,
                    height: 1,
                };
                paint_waveform_scope(ui, &surplus, egui::vec2(200.0, 120.0));
                // Degenerate sizes paint nothing and never panic.
                paint_waveform_scope(ui, &built, egui::vec2(0.0, 0.0));
                paint_waveform_scope(ui, &built, egui::vec2(-10.0, 120.0));
                paint_waveform_scope(ui, &built, egui::vec2(200.0, -1.0));
                paint_waveform_scope(
                    ui,
                    &built,
                    egui::vec2(f32::NAN, f32::INFINITY),
                );
                paint_waveform_scope(
                    ui,
                    &built,
                    egui::vec2(200.0, f32::NEG_INFINITY),
                );
            });
        });
    }

    #[test]
    fn f32le_conversion_drops_trailing_partial_sample() {
        let mut bytes = 0.5_f32.to_le_bytes().to_vec();
        bytes.extend_from_slice(&(-0.25_f32).to_le_bytes());
        bytes.extend_from_slice(&[0xAA, 0xBB]); // partial third sample
        let mut decoder = F32LeChunkDecoder::new();
        let mut samples = Vec::new();
        decoder.push(&bytes, &mut |chunk| samples.extend_from_slice(chunk));
        decoder.finish();
        assert_eq!(samples, vec![0.5, -0.25]);

        let mut decoder = F32LeChunkDecoder::new();
        let mut samples = Vec::new();
        decoder.push(&[], &mut |chunk| samples.extend_from_slice(chunk));
        decoder.finish();
        assert!(samples.is_empty());
    }

    #[test]
    fn peak_accumulator_matches_compute_peaks_for_odd_splits() {
        // Deterministic non-trivial samples: varying magnitudes, signs,
        // and exact zeros, none of them aligned to any bucket boundary.
        let samples: Vec<f32> = (0..257)
            .map(|i| (((i * 37 + 11) % 101) as f32 - 50.0) / 50.0)
            .collect();
        // 300 > 257 also exercises empty buckets (buckets > samples).
        for buckets in [1usize, 2, 3, 4, 7, 10, 128, 300] {
            let expected = compute_peaks(&samples, buckets);

            // One sample at a time.
            let mut accumulator = PeakAccumulator::new(samples.len() as u64, buckets);
            for sample in &samples {
                accumulator.push_samples(std::slice::from_ref(sample));
            }
            assert_eq!(
                accumulator.finish(),
                expected,
                "1-sample chunks, buckets={buckets}"
            );

            // Rotating odd chunk sizes.
            let mut accumulator = PeakAccumulator::new(samples.len() as u64, buckets);
            let sizes = [1usize, 3, 2, 5, 7, 11, 1, 4];
            let mut start = 0;
            let mut step = 0;
            while start < samples.len() {
                let end = (start + sizes[step % sizes.len()]).min(samples.len());
                accumulator.push_samples(&samples[start..end]);
                start = end;
                step += 1;
            }
            assert_eq!(
                accumulator.finish(),
                expected,
                "odd chunks, buckets={buckets}"
            );
        }
    }

    #[test]
    fn peak_accumulator_edges() {
        // No buckets: nothing retained, finishes empty.
        let mut accumulator = PeakAccumulator::new(2, 0);
        accumulator.push_samples(&[1.0, -1.0]);
        assert!(accumulator.finish().is_empty());

        // No samples promised or pushed: one zero per bucket.
        assert_eq!(PeakAccumulator::new(0, 4).finish(), vec![0.0; 4]);

        // More buckets than samples, fed one at a time: empty buckets
        // stay zero and each sample lands in its floor-partition bucket.
        let mut accumulator = PeakAccumulator::new(2, 4);
        accumulator.push_samples(&[0.5]);
        accumulator.push_samples(&[-0.25]);
        assert_eq!(accumulator.finish(), vec![0.0, 0.5, 0.0, 0.25]);

        // NaN never raises a peak, even split across pushes.
        let mut accumulator = PeakAccumulator::new(2, 1);
        accumulator.push_samples(&[f32::NAN]);
        accumulator.push_samples(&[0.5]);
        assert_eq!(accumulator.finish(), vec![0.5]);
    }

    #[test]
    fn bucket_boundary_zero_buckets_returns_total_samples() {
        // T1042 (T958 item 4): `bucket_boundary` is total — with
        // `buckets == 0` it returns `total_samples` (the boundary past
        // the end) for every index instead of dividing by zero.
        for total_samples in [0_u64, 1, 2, 100, 257] {
            for i in 0..=3 {
                assert_eq!(
                    bucket_boundary(i, total_samples, 0),
                    total_samples,
                    "i={i} total_samples={total_samples} buckets=0"
                );
            }
        }
    }

    #[test]
    fn bucket_boundary_zero_total_returns_zero() {
        for buckets in [0_usize, 1, 2, 4, 17] {
            for i in 0..=3 {
                assert_eq!(
                    bucket_boundary(i, 0, buckets),
                    0,
                    "i={i} total_samples=0 buckets={buckets}"
                );
            }
        }
    }

    #[test]
    fn bucket_boundary_unchanged_and_monotonic_for_positive_buckets() {
        // Exact spot checks locking the pre-hardening floor formula
        // `floor((i + 1) * total / buckets)` for `buckets > 0`, plus
        // monotonicity / last-boundary-is-total over the same cases.
        let cases: &[(u64, usize, &[u64])] = &[
            (100, 10, &[10, 20, 30, 40, 50, 60, 70, 80, 90, 100]),
            (10, 4, &[2, 5, 7, 10]),
            (2, 4, &[0, 1, 1, 2]),
            (1, 3, &[0, 0, 1]),
            (257, 7, &[36, 73, 110, 146, 183, 220, 257]),
        ];
        for &(total_samples, buckets, expected) in cases {
            assert_eq!(expected.len(), buckets);
            let mut previous = 0_u64;
            for (i, &want) in expected.iter().enumerate() {
                let got = bucket_boundary(i, total_samples, buckets);
                assert_eq!(
                    got, want,
                    "i={i} total_samples={total_samples} buckets={buckets}"
                );
                assert!(
                    got >= previous,
                    "non-monotonic at i={i} total_samples={total_samples} buckets={buckets}"
                );
                assert!(got <= total_samples);
                previous = got;
            }
            assert_eq!(
                bucket_boundary(buckets - 1, total_samples, buckets),
                total_samples,
                "last boundary total_samples={total_samples} buckets={buckets}"
            );
        }
        // u128 intermediates: the largest total still partitions exactly.
        assert_eq!(bucket_boundary(0, u64::MAX, 2), u64::MAX / 2);
        assert_eq!(bucket_boundary(1, u64::MAX, 2), u64::MAX);
    }

    #[test]
    fn f32le_chunk_decoder_handles_odd_byte_splits() {
        let values = [0.5_f32, -0.25, 0.0, 1.0, -1.0, 0.125];
        let mut bytes = Vec::new();
        for value in values {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        bytes.extend_from_slice(&[0xAA, 0xBB, 0xCC]); // trailing partial sample

        // Every chunk size from whole-buffer down to 1 byte at a time
        // (1-byte chunks force the <4-byte carry across every sample).
        for chunk_size in 1..=bytes.len() {
            let mut decoder = F32LeChunkDecoder::new();
            let mut decoded = Vec::new();
            for chunk in bytes.chunks(chunk_size) {
                decoder.push(chunk, &mut |samples| decoded.extend_from_slice(samples));
            }
            decoder.finish();
            assert_eq!(decoded, values.to_vec(), "chunk_size={chunk_size}");
        }
    }

    #[test]
    fn decode_args_put_protocol_whitelist_before_input() {
        // T850/F1: exact argv, with the whitelist pair before `-i`.
        let args = decode_args(Path::new("clip.wav"));
        let expected: Vec<OsString> = [
            "-v",
            "error",
            "-protocol_whitelist",
            "file,pipe",
            "-i",
            "clip.wav",
            "-ac",
            "1",
            "-ar",
            "8000",
            "-f",
            "f32le",
            "-",
        ]
        .iter()
        .map(|s| OsString::from(*s))
        .collect();
        assert_eq!(args, expected);
        let wl = args
            .iter()
            .position(|a| a == "-protocol_whitelist")
            .expect("protocol whitelist present");
        let i = args.iter().position(|a| a == "-i").expect("-i present");
        assert!(wl < i);
    }

    #[test]
    fn mono_decode_constants_match_decode_args() {
        // T2732: `spawn_mono_decode` consumers pass
        // `MONO_DECODE_SAMPLE_RATE` to `markers::detect_beats`, so
        // the const must stay the `-ar` token of the shared argv
        // (and `-ac 1` / `-f f32le` is what makes it mono f32);
        // the cap is exactly two hours at that rate.
        let args = decode_args(Path::new("clip.wav"));
        let token_after = |flag: &str| {
            let pos = args
                .iter()
                .position(|a| a == flag)
                .unwrap_or_else(|| panic!("{flag} present in argv"));
            args[pos + 1].to_string_lossy().into_owned()
        };
        assert_eq!(token_after("-ac"), "1");
        assert_eq!(token_after("-ar"), MONO_DECODE_SAMPLE_RATE.to_string());
        assert_eq!(token_after("-f"), "f32le");
        assert_eq!(
            MONO_DECODE_MAX_SAMPLES,
            2 * 60 * 60 * MONO_DECODE_SAMPLE_RATE as usize
        );
    }

    #[test]
    fn append_mono_samples_capped_truncates_at_cap() {
        // T2732 pure cap table: under-cap appends whole, the
        // crossing chunk truncates, at/over cap and cap 0 retain
        // nothing further.
        let mut buf: Vec<f32> = Vec::new();
        append_mono_samples_capped(&mut buf, &[1.0, 2.0], 5);
        assert_eq!(buf, vec![1.0, 2.0]);
        append_mono_samples_capped(&mut buf, &[3.0, 4.0, 5.0, 6.0], 5);
        assert_eq!(buf, vec![1.0, 2.0, 3.0, 4.0, 5.0], "crossing chunk truncates");
        append_mono_samples_capped(&mut buf, &[7.0], 5);
        assert_eq!(buf.len(), 5, "at cap retains nothing more");
        let mut empty: Vec<f32> = Vec::new();
        append_mono_samples_capped(&mut empty, &[1.0], 0);
        assert!(empty.is_empty(), "cap 0 retains nothing");
    }

    #[test]
    fn build_peaks_decode_args_exact_stereo_argv() {
        // Delegated to `editor_core::decode_args::build_audio_wav_args`
        // at (2, 48000): `-hide_banner` heads the exact 15-token argv.
        let args = build_peaks_decode_args(Path::new("in.mov"), Path::new("peaks.wav"));
        let expected: Vec<OsString> = [
            "-hide_banner",
            "-protocol_whitelist",
            "file",
            "-i",
            "in.mov",
            "-vn",
            "-ac",
            "2",
            "-ar",
            "48000",
            "-c:a",
            "pcm_s16le",
            "-f",
            "wav",
            "peaks.wav",
        ]
        .iter()
        .map(|s| OsString::from(*s))
        .collect();
        assert_eq!(args, expected);
        // Whitelist immediately precedes `-i`; output is last.
        let i = args.iter().position(|a| a == "-i").expect("-i present");
        assert_eq!(args[i - 2], OsString::from("-protocol_whitelist"));
        assert_eq!(args[i - 1], OsString::from("file"));
        assert_eq!(args.last().expect("output last"), &OsString::from("peaks.wav"));
    }

    #[test]
    fn peaks_from_audio_file_missing_ffmpeg_is_err() {
        // Deterministic offline error path: the exists() pre-check
        // fires before any spawn, temp file, or decode.
        let missing = Path::new("definitely-missing-ffmpeg-t1413");
        let err = peaks_from_audio_file(missing, Path::new("in.mov"), 8)
            .expect_err("missing ffmpeg must fail");
        assert!(err.contains("not found"), "error was: {err}");
        assert!(
            err.contains("definitely-missing-ffmpeg-t1413"),
            "error was: {err}"
        );
    }

    #[test]
    fn peaks_from_audio_file_unspawnable_ffmpeg_is_err_for_missing_input() {
        // "." exists, so it passes the exists() pre-check, but a
        // directory cannot be spawned as a program on any platform
        // (the same deterministic stand-in `editor_core`'s whisper
        // runner tests use): the call must Err — spawn error, temp
        // WAV cleaned up — never panic, with no real ffmpeg/binary or
        // media file needed. No success-path ffmpeg test is kept:
        // runners do not guarantee an ffmpeg binary.
        let err = peaks_from_audio_file(
            Path::new("."),
            Path::new("definitely-missing-input-t1413.wav"),
            8,
        )
        .expect_err("unspawnable ffmpeg must fail");
        assert!(
            err.contains("failed to run ffmpeg"),
            "error was: {err}"
        );
    }

    #[test]
    fn peaks_from_audio_file_with_timeout_zero_timeout_is_err_before_spawn() {
        // Discrimination: "." exists, so it passes the exists()
        // pre-check, but a directory cannot be spawned as a program
        // on any platform. A zero timeout must therefore report the
        // §6 timeout shape — never the spawn shape — proving the
        // zero check fires before spawn (the helper's pre-spawn
        // check), with no real ffmpeg or media file needed.
        let input = Path::new("definitely-missing-input-t1649.wav");
        let err = peaks_from_audio_file_with_timeout(Path::new("."), input, 8, Duration::ZERO)
            .expect_err("zero timeout must fail before spawn");
        assert_eq!(
            err,
            format!(
                "ffmpeg peaks decode timed out after {:?}: {}",
                Duration::ZERO,
                input.display()
            )
        );
    }

    #[test]
    fn peaks_from_audio_file_with_timeout_missing_ffmpeg_is_err() {
        // Parity with the untimed runner: the exists() pre-check is
        // first and its string is verbatim — even with a zero
        // timeout, a missing binary reports not-found, not timeout.
        let missing = Path::new("definitely-missing-ffmpeg-t1649");
        let err = peaks_from_audio_file_with_timeout(
            missing,
            Path::new("in.mov"),
            8,
            Duration::from_secs(30),
        )
        .expect_err("missing ffmpeg must fail");
        assert_eq!(err, format!("ffmpeg not found: {}", missing.display()));
        let err_zero =
            peaks_from_audio_file_with_timeout(missing, Path::new("in.mov"), 8, Duration::ZERO)
                .expect_err("missing ffmpeg must fail even with a zero timeout");
        assert_eq!(err_zero, err);
    }

    #[test]
    fn peaks_from_audio_file_with_timeout_unspawnable_ffmpeg_is_err() {
        // "." exists and the budget is generous, so the timed spawn
        // itself is reached and fails: spawn shape (as untimed),
        // never the timeout or not-found shapes, and never a panic.
        let err = peaks_from_audio_file_with_timeout(
            Path::new("."),
            Path::new("definitely-missing-input-t1649.wav"),
            8,
            Duration::from_secs(30),
        )
        .expect_err("unspawnable ffmpeg must fail");
        assert!(
            err.contains("failed to run ffmpeg"),
            "error was: {err}"
        );
        assert!(!err.contains("timed out"), "error was: {err}");
        assert!(!err.contains("not found"), "error was: {err}");
    }

    #[test]
    fn peaks_from_decoded_wav_reads_handwritten_stereo_and_mono_wavs() {
        // The read-back half needs no ffmpeg: hand-write the exact
        // 16-bit PCM shape `build_peaks_decode_args` produces and
        // check the `/32768` conversion + stereo deinterleave through
        // `peaks_from_stereo`.
        let dir = peaks_cache_temp_dir("decoded-wav");
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: 48000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let stereo_path = dir.join("stereo.wav");
        {
            let mut writer = hound::WavWriter::create(&stereo_path, spec).unwrap();
            // Frames (L, R): (0.5, 0.0), (-1.0, 0.25) in i16 units.
            writer.write_sample(16384_i16).unwrap();
            writer.write_sample(0_i16).unwrap();
            writer.write_sample(-32768_i16).unwrap();
            writer.write_sample(8192_i16).unwrap();
            writer.finalize().unwrap();
        }
        assert_eq!(
            peaks_from_decoded_wav(&stereo_path, 2).unwrap(),
            vec![0.5, 1.0]
        );

        // Mono: channel 0 only, `right` stays empty (0.0 per bucket).
        let mono_path = dir.join("mono.wav");
        {
            let mut writer = hound::WavWriter::create(
                &mono_path,
                hound::WavSpec {
                    channels: 1,
                    sample_rate: 48000,
                    bits_per_sample: 16,
                    sample_format: hound::SampleFormat::Int,
                },
            )
            .unwrap();
            writer.write_sample(-16384_i16).unwrap();
            writer.finalize().unwrap();
        }
        assert_eq!(peaks_from_decoded_wav(&mono_path, 1).unwrap(), vec![0.5]);

        // Missing file: Err, never a panic.
        assert!(peaks_from_decoded_wav(&dir.join("missing.wav"), 4).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn peaks_stderr_tail_truncates_to_500_bytes_without_splitting_chars() {
        let long = "x".repeat(600);
        let tail = peaks_stderr_tail(long.as_bytes());
        assert_eq!(tail.len(), 500);
        assert!(tail.ends_with('x'));

        // Multi-byte chars: the cut must land on a char boundary.
        let wide = "\u{00e9}".repeat(400);
        let tail = peaks_stderr_tail(wide.as_bytes());
        assert!(tail.len() <= 500, "tail was {} bytes", tail.len());
        assert!(tail.ends_with('\u{00e9}'));

        assert_eq!(peaks_stderr_tail(b""), "");
        assert_eq!(peaks_stderr_tail(b"  short\nerror  "), "short error");
    }

    #[test]
    fn decode_of_missing_file_sends_empty_vec() {
        // ffmpeg absent, or present-but-unable-to-open the path: either
        // way the channel must deliver an empty vec, never an error.
        // No sidecar exists for this path either, so this is the cache
        // miss -> decode -> fail path; the empty result must not be
        // saved as a cache (the success-only guard in the worker).
        let missing = PathBuf::from("waveform-definitely-missing-media.xyz");
        let rx = decode_peaks_for_media(missing, 8);
        let peaks = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("decode thread must send a result");
        assert!(peaks.is_empty());
    }

    #[test]
    fn spawn_mono_decode_of_missing_file_sends_empty_vec() {
        // T2732: same contract as the peaks decode above — ffmpeg
        // absent, or present-but-unable-to-open the path: either
        // way the channel delivers one empty vec (the beat worker
        // maps that to its decode-failed outcome, fields untouched).
        let missing = PathBuf::from("waveform-definitely-missing-media.xyz");
        let rx = spawn_mono_decode(missing);
        let samples = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("mono decode thread must send a result");
        assert!(samples.is_empty());
    }

    #[test]
    fn decode_peaks_for_media_returns_cached_peaks_without_media_file() {
        // T977 hit path: a pre-seeded valid sidecar beside a media path
        // that does not exist on disk. If the worker attempted an
        // ffmpeg decode it could only fail (empty vec, as in
        // `decode_of_missing_file_sends_empty_vec`), so receiving the
        // cached peaks exactly proves the cache short-circuits before
        // any ffmpeg spawn (the worker thread itself still spawns).
        let dir = peaks_cache_temp_dir("decode-cache-hit");
        let media_path = dir.join("clip.wav");
        assert!(!media_path.exists(), "media file must not exist");
        let cached_peaks = vec![0.125_f32, 0.5, 0.25, 1.0];
        save_peaks_cache(
            &peaks_cache_path(&media_path),
            &PeaksCache {
                version: PEAKS_CACHE_VERSION,
                buckets: cached_peaks.len(),
                peaks: cached_peaks.clone(),
            },
        )
        .unwrap();

        let rx = decode_peaks_for_media(media_path, cached_peaks.len());
        let peaks = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("decode thread must send a result");
        assert_eq!(peaks, cached_peaks);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn decode_peaks_for_media_cache_miss_at_other_resolution_falls_through() {
        // A sidecar at a different bucket count is a miss, not a hit:
        // the worker falls through to a decode, which fails for this
        // nonexistent media file and yields the usual empty vec. The
        // failed decode must leave the existing sidecar untouched (no
        // save on failure).
        let dir = peaks_cache_temp_dir("decode-cache-miss");
        let media_path = dir.join("clip.wav");
        assert!(!media_path.exists(), "media file must not exist");
        let cache = PeaksCache {
            version: PEAKS_CACHE_VERSION,
            buckets: 2,
            peaks: vec![0.5, 0.25],
        };
        save_peaks_cache(&peaks_cache_path(&media_path), &cache).unwrap();

        let rx = decode_peaks_for_media(media_path.clone(), 4);
        let peaks = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("decode thread must send a result");
        assert!(peaks.is_empty());
        // The media file does not exist, so the seeding save could
        // stamp no fingerprint and wrote the legacy v1 layout
        // (payload version 1); the sidecar content besides that
        // version stamp is the seeded cache, untouched.
        let expected = PeaksCache {
            version: PEAKS_CACHE_V1_VERSION,
            ..cache
        };
        assert_eq!(
            load_peaks_cache(&peaks_cache_path(&media_path)),
            Some(expected),
            "failed decode must not overwrite the existing sidecar"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stream_decoded_samples_timed_zero_timeout_errors_before_spawn() {
        // Layer 1 (audit §11.2.1): "." exists but cannot be spawned,
        // so a spawn attempt would report SpawnFailed. Getting
        // Timeout proves the zero-timeout check ran before any spawn.
        let result = stream_decoded_samples_timed(
            Path::new("."),
            Path::new("missing.wav"),
            &mut |_| {},
            Duration::ZERO,
        );
        assert_eq!(result, Err(StreamError::Timeout));
    }

    #[test]
    fn stream_decoded_samples_timed_directory_program_is_spawn_error_not_timeout() {
        // Layer 1 (audit §11.2.2): a nonzero (1 ms) timeout against
        // the unspawnable directory program fails at spawn,
        // deterministically before any polling/deadline handling.
        let result = stream_decoded_samples_timed(
            Path::new("."),
            Path::new("missing.wav"),
            &mut |_| {},
            Duration::from_millis(1),
        );
        assert_eq!(result, Err(StreamError::SpawnFailed));
    }

    #[test]
    fn stream_decoded_samples_timed_missing_program_is_spawn_error() {
        // Layer 1 (audit §11.2.3): a program that does not exist is a
        // fast spawn failure, never a timeout.
        let result = stream_decoded_samples_timed(
            Path::new("definitely-missing-ffmpeg-t1519"),
            Path::new("missing.wav"),
            &mut |_| {},
            Duration::from_secs(5),
        );
        assert_eq!(result, Err(StreamError::SpawnFailed));
    }

    #[test]
    fn stream_decoded_samples_timed_huge_timeout_missing_program_does_not_panic() {
        // Layer 1 (audit §11.2.4): an absurd timeout must not panic
        // in deadline arithmetic; with a missing program the spawn
        // failure is reported. (The `checked_add` overflow arm
        // itself is pinned directly by
        // `decode_deadline_adds_timeout_and_overflows_to_none`.)
        let result = stream_decoded_samples_timed(
            Path::new("definitely-missing-ffmpeg-t1519"),
            Path::new("missing.wav"),
            &mut |_| {},
            Duration::MAX,
        );
        assert_eq!(result, Err(StreamError::SpawnFailed));
    }

    #[test]
    fn decode_deadline_adds_timeout_and_overflows_to_none() {
        // Pure-helper pin for the T1514 `checked_add` convention: a
        // normal timeout lands `timeout` after the start, zero lands
        // on the start, and an overflowing timeout never panics
        // (see the `Duration::MAX` case below).
        assert_eq!(DECODE_TIMEOUT_PER_PASS, Duration::from_secs(30));
        assert_eq!(WAVEFORM_DECODE_TIMEOUT, DECODE_TIMEOUT_PER_PASS);
        let start = Instant::now();
        let deadline = decode_deadline(start, Duration::from_secs(30)).expect("30 s must fit");
        let delta = deadline - start;
        assert!(
            delta >= Duration::from_secs(29) && delta <= Duration::from_secs(31),
            "deadline delta {delta:?} is not ~30 s"
        );
        assert_eq!(decode_deadline(start, Duration::ZERO), Some(start));
        // `Duration::MAX` must not panic. On Unix `checked_add`
        // overflows to `None` (no deadline); on Windows the tick
        // arithmetic is wide enough that it may instead yield a
        // deadline effectively forever away. Either outcome can
        // never fire spuriously, which is the contract the poll
        // loop relies on — so pin exactly that, portably.
        match decode_deadline(start, Duration::MAX) {
            None => {}
            Some(far) => assert!(
                far.saturating_duration_since(start) > Duration::from_secs(31_536_000),
                "Duration::MAX deadline is implausibly soon: {far:?}"
            ),
        }
    }

    #[cfg(unix)]
    fn write_fake_ffmpeg(tag: &str, script: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;

        let dir = peaks_cache_temp_dir(tag);
        let program = dir.join("fake-ffmpeg");
        std::fs::write(&program, script).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        program
    }

    #[cfg(unix)]
    fn remove_fake_ffmpeg(program: &Path) {
        if let Some(dir) = program.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[cfg(unix)]
    #[test]
    fn stream_decoded_samples_timed_unix_sleeper_times_out_and_is_reaped() {
        // Layer 2 (audit §11.3): pure sleeper, never writes — the
        // hang-in-read case. `exec` makes kill() hit the sleeper
        // itself. Slack bounds only: >= ~100 ms (deadline honoured),
        // < 5 s (function returning at all proves kill+reap
        // completed; the reader handle is dropped detached on the
        // kill path per audit §9.2, not joined).
        let program = write_fake_ffmpeg("timed-sleeper", "#!/bin/sh\nexec sleep 30\n");
        let started = Instant::now();
        let result = stream_decoded_samples_timed(
            &program,
            Path::new("missing.wav"),
            &mut |_| {},
            Duration::from_millis(150),
        );
        let elapsed = started.elapsed();
        remove_fake_ffmpeg(&program);
        assert_eq!(result, Err(StreamError::Timeout));
        assert!(
            elapsed >= Duration::from_millis(100),
            "returned after {elapsed:?}, before the 150 ms deadline"
        );
        assert!(
            elapsed < Duration::from_secs(5),
            "took {elapsed:?} to time out a 150 ms deadline"
        );
    }

    #[cfg(unix)]
    #[test]
    fn stream_decoded_samples_timed_unix_partial_output_then_hang_times_out() {
        // Layer 2 (audit §11.3): emits two valid f32le zero samples,
        // then hangs. The outcome must be Timeout (which the wrapper
        // maps to None -> empty peaks upstream), never partial
        // results — whatever was transiently fed to `sink` is
        // discarded by the caller on failure. (`printf` octals:
        // eight NUL bytes = two 0.0 f32s.)
        let program = write_fake_ffmpeg(
            "timed-partial-sleeper",
            "#!/bin/sh\nprintf '\\000\\000\\000\\000\\000\\000\\000\\000'\nexec sleep 30\n",
        );
        let mut collected: Vec<f32> = Vec::new();
        let result = stream_decoded_samples_timed(
            &program,
            Path::new("missing.wav"),
            &mut |samples| collected.extend_from_slice(samples),
            Duration::from_millis(150),
        );
        remove_fake_ffmpeg(&program);
        assert_eq!(result, Err(StreamError::Timeout));
        assert_eq!(result.ok(), None);
        // Anything transiently fed to the sink was the emitted zero
        // samples (or nothing, if the deadline beat the chunk) —
        // valid f32le either way, and discarded upstream on Err.
        assert!(
            collected.len() <= 2 && collected.iter().all(|sample| *sample == 0.0_f32),
            "unexpected transient samples {collected:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn stream_decoded_samples_timed_unix_fast_emitter_counts_samples() {
        // Layer 2 optional variant (audit §11.3): a fast emitter
        // (two 0.0 f32s, immediate exit 0) proves the reader-thread
        // refactor preserves streaming semantics: success with the
        // exact sample count, no real ffmpeg needed.
        let program = write_fake_ffmpeg(
            "timed-fast-emitter",
            "#!/bin/sh\nprintf '\\000\\000\\000\\000\\000\\000\\000\\000'\n",
        );
        let mut collected: Vec<f32> = Vec::new();
        let result = stream_decoded_samples_timed(
            &program,
            Path::new("missing.wav"),
            &mut |samples| collected.extend_from_slice(samples),
            Duration::from_secs(5),
        );
        remove_fake_ffmpeg(&program);
        assert_eq!(result, Ok(2));
        assert_eq!(collected, vec![0.0_f32, 0.0]);
    }

    fn meter_test_rect() -> egui::Rect {
        egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(200.0, 12.0))
    }

    fn assert_close(actual: f32, expected: f32) {
        assert!((actual - expected).abs() < 0.001, "{actual} != {expected}");
    }

    #[test]
    fn level_at_time_uses_the_playhead_bucket() {
        let peaks = [0.1, 0.5, 0.9, 0.2];
        assert_eq!(level_at_time(&peaks, 0.0), 0.1);
        assert_eq!(level_at_time(&peaks, 0.24), 0.1);
        assert_eq!(level_at_time(&peaks, 0.25), 0.5);
        assert_eq!(level_at_time(&peaks, 0.5), 0.9);
        assert_eq!(level_at_time(&peaks, 0.99), 0.2);
        // The end of the media is the last bucket, never past it.
        assert_eq!(level_at_time(&peaks, 1.0), 0.2);
        // Pure lookup: no interpolation between neighbouring buckets.
        assert_eq!(level_at_time(&[0.0, 1.0, 0.0], 0.4), 1.0);
        assert_eq!(level_at_time(&[0.0, 1.0, 0.0], 0.1), 0.0);
    }

    #[test]
    fn level_at_time_clamps_playhead_and_sanitizes_peak() {
        let peaks = [0.25, 0.75];
        assert_eq!(level_at_time(&peaks, -1.0), 0.25);
        assert_eq!(level_at_time(&peaks, 2.0), 0.75);
        assert_eq!(level_at_time(&peaks, f32::NAN), 0.25);
        assert_eq!(level_at_time(&peaks, f32::INFINITY), 0.75);
        assert_eq!(level_at_time(&peaks, f32::NEG_INFINITY), 0.25);

        // Magnitudes are clamped to a usable level.
        assert_eq!(level_at_time(&[-0.5], 0.0), 0.5);
        assert_eq!(level_at_time(&[1.7], 0.0), 1.0);
        assert_eq!(level_at_time(&[f32::INFINITY], 0.0), 1.0);
        assert_eq!(level_at_time(&[f32::NAN], 0.0), 0.0);
        assert_eq!(level_at_time(&[0.0], 0.0), 0.0);
    }

    #[test]
    fn level_at_time_empty_and_single_bucket() {
        assert_eq!(level_at_time(&[], 0.0), 0.0);
        assert_eq!(level_at_time(&[], 0.5), 0.0);
        assert_eq!(level_at_time(&[], 1.0), 0.0);
        // One bucket is the answer at every playhead position.
        for playhead in [0.0, 0.3, 0.9, 1.0] {
            assert_eq!(level_at_time(&[0.42], playhead), 0.42);
        }
    }

    // -- theme slab colours (T2257, overview T2355) -----------------------
    // Dark branch = the exact legacy hardcoded slab fills, so dark
    // rendering is pixel-identical; light branch is seeded from
    // `Visuals::light()` fields like `timeline_palette` (T2235).

    #[test]
    fn waveform_slab_colors_dark_branch_equals_legacy_constants() {
        let colors = waveform_slab_colors(true);
        assert_eq!(colors.meter_background, METER_BACKGROUND_COLOR);
        assert_eq!(
            colors.meter_background,
            egui::Color32::from_rgb(0x33, 0x3a, 0x45)
        );
        assert_eq!(colors.scope_background, WAVEFORM_SCOPE_BACKGROUND_COLOR);
        assert_eq!(
            colors.scope_background,
            egui::Color32::from_rgb(0x33, 0x3a, 0x45)
        );
        // T2355 overview fields: dark branch is the exact legacy
        // constants (`max` reuses the unplayed bar colour).
        assert_eq!(colors.overview_min, OVERVIEW_MIN_COLOR);
        assert_eq!(
            colors.overview_min,
            egui::Color32::from_rgb(0x4b, 0x55, 0x63)
        );
        assert_eq!(colors.overview_max, OVERVIEW_MAX_COLOR);
        assert_eq!(colors.overview_max, UNPLAYED_COLOR);
        assert_eq!(
            colors.overview_max,
            egui::Color32::from_rgb(0x8a, 0x94, 0xa6)
        );
        assert_ne!(colors.overview_min, colors.overview_max);
    }

    #[test]
    fn waveform_slab_colors_light_branch_differs_and_is_visuals_seeded() {
        let light = waveform_slab_colors(false);
        let dark = waveform_slab_colors(true);
        assert_ne!(light, dark);
        assert_ne!(light.meter_background, dark.meter_background);
        assert_ne!(light.scope_background, dark.scope_background);
        assert_ne!(light.overview_min, dark.overview_min);
        assert_ne!(light.overview_max, dark.overview_max);
        // Seeded from the stock light visuals (timeline_palette-style
        // panel/code_bg darkening), not fixed constants.
        let visuals = egui::Visuals::light();
        assert_eq!(
            light.meter_background,
            slab_darken(visuals.code_bg_color, 0.10)
        );
        assert_eq!(
            light.scope_background,
            slab_darken(visuals.panel_fill, 0.07)
        );
        // T2355 overview fields: `code_bg_color` darkened for the
        // light ruler background — stronger than the slab amounts
        // above, since these are 1px spans, not slab fills.
        assert_eq!(
            light.overview_max,
            slab_darken(visuals.code_bg_color, 0.30)
        );
        assert_eq!(
            light.overview_min,
            slab_darken(visuals.code_bg_color, 0.50)
        );
        // Light slabs stay light: every channel sits above the legacy
        // dark slate instead of staying a dark island in the light theme.
        assert!(light.meter_background.r() > dark.meter_background.r());
        assert!(light.meter_background.g() > dark.meter_background.g());
        assert!(light.meter_background.b() > dark.meter_background.b());
        assert!(light.scope_background.r() > dark.scope_background.r());
        assert!(light.scope_background.g() > dark.scope_background.g());
        assert!(light.scope_background.b() > dark.scope_background.b());
        // T2355: the light min core no longer stays the legacy dark
        // slate (every channel above it), yet the min/max hierarchy
        // is preserved — min stays the darker core inside max.
        assert!(light.overview_min.r() > dark.overview_min.r());
        assert!(light.overview_min.g() > dark.overview_min.g());
        assert!(light.overview_min.b() > dark.overview_min.b());
        assert_ne!(light.overview_min, light.overview_max);
        assert!(light.overview_min.r() < light.overview_max.r());
        assert!(light.overview_min.g() < light.overview_max.g());
        assert!(light.overview_min.b() < light.overview_max.b());
    }

    #[test]
    fn meter_rects_green_zone_only() {
        let rect = meter_test_rect();
        let segments = meter_rects(rect, 0.5);
        assert_eq!(segments.len(), 1);
        let (segment, color) = segments[0];
        assert_eq!(color, METER_GREEN_COLOR);
        assert_close(segment.min.x, rect.min.x);
        assert_close(segment.max.x, rect.min.x + rect.width() * 0.5);
        assert_close(segment.min.y, rect.min.y);
        assert_close(segment.max.y, rect.max.y);
    }

    #[test]
    fn meter_rects_cross_into_yellow_and_red_zones() {
        let rect = meter_test_rect();

        let segments = meter_rects(rect, 0.8);
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[0].1, METER_GREEN_COLOR);
        assert_eq!(segments[1].1, METER_YELLOW_COLOR);
        assert_close(segments[0].0.max.x, rect.min.x + rect.width() * METER_YELLOW_START);
        assert_close(segments[1].0.min.x, rect.min.x + rect.width() * METER_YELLOW_START);
        assert_close(segments[1].0.max.x, rect.min.x + rect.width() * 0.8);

        // Full level: three contiguous segments covering the whole rect.
        let segments = meter_rects(rect, 1.0);
        assert_eq!(segments.len(), 3);
        assert_eq!(segments[0].1, METER_GREEN_COLOR);
        assert_eq!(segments[1].1, METER_YELLOW_COLOR);
        assert_eq!(segments[2].1, METER_RED_COLOR);
        assert_close(segments[0].0.min.x, rect.min.x);
        assert_close(segments[0].0.max.x, segments[1].0.min.x);
        assert_close(segments[1].0.max.x, segments[2].0.min.x);
        assert_close(segments[2].0.min.x, rect.min.x + rect.width() * METER_RED_START);
        assert_close(segments[2].0.max.x, rect.max.x);
        for (segment, _) in &segments {
            assert_close(segment.min.y, rect.min.y);
            assert_close(segment.max.y, rect.max.y);
        }
    }

    #[test]
    fn meter_rects_zone_boundaries_have_no_empty_segments() {
        let rect = meter_test_rect();
        // Exactly on a boundary the previous zone ends there; the next
        // zone does not appear as a zero-width segment.
        let segments = meter_rects(rect, METER_YELLOW_START);
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].1, METER_GREEN_COLOR);
        assert_close(
            segments[0].0.max.x,
            rect.min.x + rect.width() * METER_YELLOW_START,
        );

        let segments = meter_rects(rect, METER_RED_START);
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[1].1, METER_YELLOW_COLOR);
        assert_close(segments[1].0.max.x, rect.min.x + rect.width() * METER_RED_START);
    }

    #[test]
    fn meter_rects_clamps_level_and_rejects_degenerate_rects() {
        let rect = meter_test_rect();
        assert!(meter_rects(rect, 0.0).is_empty());
        assert!(meter_rects(rect, -0.5).is_empty());
        assert!(meter_rects(rect, f32::NAN).is_empty());
        assert_eq!(meter_rects(rect, 1.5).len(), 3);
        assert_eq!(meter_rects(rect, f32::INFINITY).len(), 3);

        let zero_width =
            egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(0.0, 12.0));
        let zero_height =
            egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(200.0, 0.0));
        assert!(meter_rects(zero_width, 1.0).is_empty());
        assert!(meter_rects(zero_height, 1.0).is_empty());
    }

    #[test]
    fn meter_follows_level_at_time() {
        // End to end: playhead in bucket 2 -> its peak -> into the yellow.
        let peaks = [0.25, 0.5, 0.85, 0.1];
        let level = level_at_time(&peaks, 0.6);
        assert_eq!(level, 0.85);
        let rect = meter_test_rect();
        let segments = meter_rects(rect, level);
        assert_eq!(segments.len(), 2);
        assert_eq!(segments[1].1, METER_YELLOW_COLOR);
        assert_close(segments[1].0.max.x, rect.min.x + rect.width() * 0.85);
    }

    #[test]
    fn peak_max_is_max_finite_abs_or_zero() {
        assert_eq!(peak_max(&[]), 0.0);
        assert_eq!(peak_max(&[0.0, 0.0]), 0.0);
        // Non-finite entries are ignored, never the maximum.
        assert_eq!(peak_max(&[f32::NAN, f32::INFINITY, f32::NEG_INFINITY]), 0.0);
        assert_eq!(peak_max(&[-0.25, 0.5, -0.125]), 0.5);
        assert_eq!(peak_max(&[f32::NAN, -0.75, f32::INFINITY]), 0.75);
        // No clamping to 1.0: above full scale stays above.
        assert_eq!(peak_max(&[2.0, -1.0]), 2.0);
    }

    #[test]
    fn peaks_min_max_is_signed_min_max_of_finite_or_zero() {
        // Documented degenerate sentinel for empty input.
        assert_eq!(peaks_min_max(&[]), (0.0, 0.0));
        assert_eq!(peaks_min_max(&[0.0, 0.0]), (0.0, 0.0));
        // Non-finite entries are ignored, never a bound.
        assert_eq!(
            peaks_min_max(&[f32::NAN, f32::INFINITY, f32::NEG_INFINITY]),
            (0.0, 0.0)
        );
        // Signed bounds: negatives lower the min, and an
        // all-negative slice's max is its least negative entry
        // (contrast `peak_max`, which is the max absolute value).
        assert_eq!(peaks_min_max(&[-0.25, 0.5, -0.125]), (-0.25, 0.5));
        assert_eq!(peaks_min_max(&[-0.5, -0.25]), (-0.5, -0.25));
        // NaN / +-inf mixed among finite entries change nothing.
        assert_eq!(
            peaks_min_max(&[f32::NAN, -0.75, f32::INFINITY, 0.25, f32::NEG_INFINITY]),
            (-0.75, 0.25)
        );
        // No clamping to [-1.0, 1.0]: above full scale stays above.
        assert_eq!(peaks_min_max(&[2.0, -1.0]), (-1.0, 2.0));
    }

    #[test]
    fn peaks_min_max_single_finite_is_degenerate() {
        assert_eq!(peaks_min_max(&[0.375]), (0.375, 0.375));
        assert_eq!(peaks_min_max(&[-0.375]), (-0.375, -0.375));
        // A single finite entry beside non-finite ones is still
        // the sole bound on both sides.
        assert_eq!(
            peaks_min_max(&[f32::NAN, -0.25, f32::INFINITY]),
            (-0.25, -0.25)
        );
    }

    #[test]
    fn peaks_range_is_max_minus_min_or_zero() {
        // Degenerate: empty, all-non-finite, and single-entry
        // inputs all have range 0.0.
        assert_eq!(peaks_range(&[]), 0.0);
        assert_eq!(peaks_range(&[f32::NAN, f32::INFINITY, f32::NEG_INFINITY]), 0.0);
        assert_eq!(peaks_range(&[0.375]), 0.0);
        assert_eq!(peaks_range(&[-0.375]), 0.0);
        // max - min over the signed finite entries.
        assert_eq!(peaks_range(&[-0.25, 0.5, -0.125]), 0.75);
        assert_eq!(peaks_range(&[-0.5, -0.25]), 0.25);
        // Non-finite entries are ignored via `peaks_min_max`.
        assert_eq!(peaks_range(&[f32::NAN, -0.5, f32::INFINITY, 0.25]), 0.75);
        // Agrees with `peaks_min_max` by construction.
        let peaks = [-0.75, 0.125, 0.5];
        let (min, max) = peaks_min_max(&peaks);
        assert_eq!(peaks_range(&peaks), max - min);
    }

    #[test]
    fn peaks_duration_sec_is_count_over_peaks_per_second() {
        const EPS: f64 = 1e-12;
        // Exact fractions (exactly representable in binary).
        assert_eq!(peaks_duration_sec(0, 50.0), 0.0);
        assert_eq!(peaks_duration_sec(100, 50.0), 2.0);
        assert_eq!(peaks_duration_sec(3, 2.0), 1.5);
        assert_eq!(peaks_duration_sec(7, 2.0), 3.5);
        assert_eq!(peaks_duration_sec(1, 8.0), 0.125);
        // Non-terminating fractions agree within EPS.
        assert!((peaks_duration_sec(1, 3.0) - 1.0 / 3.0).abs() <= EPS);
        assert!((peaks_duration_sec(2, 3.0) - 2.0 / 3.0).abs() <= EPS);
        // Sanitized rate: non-positive or non-finite yields 0.0,
        // for any peak count.
        for pps in [0.0, -0.0, -50.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(peaks_duration_sec(100, pps), 0.0, "pps={pps}");
            assert_eq!(peaks_duration_sec(0, pps), 0.0, "pps={pps}");
        }
    }

    #[test]
    fn peaks_per_second_for_duration_is_count_over_duration() {
        const EPS: f64 = 1e-12;
        // Exact fractions (exactly representable in binary).
        assert_eq!(peaks_per_second_for_duration(0, 2.0), 0.0);
        assert_eq!(peaks_per_second_for_duration(100, 2.0), 50.0);
        assert_eq!(peaks_per_second_for_duration(3, 1.5), 2.0);
        assert_eq!(peaks_per_second_for_duration(7, 3.5), 2.0);
        assert_eq!(peaks_per_second_for_duration(1, 0.125), 8.0);
        // Non-terminating fractions agree within EPS.
        assert!((peaks_per_second_for_duration(1, 3.0) - 1.0 / 3.0).abs() <= EPS);
        assert!((peaks_per_second_for_duration(2, 3.0) - 2.0 / 3.0).abs() <= EPS);
        // Invalid duration (non-positive or non-finite) yields the
        // documented 0.0 sentinel, for any peak count.
        for duration in [0.0, -0.0, -2.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                peaks_per_second_for_duration(100, duration),
                0.0,
                "duration={duration}"
            );
            assert_eq!(
                peaks_per_second_for_duration(0, duration),
                0.0,
                "duration={duration}"
            );
        }
    }

    #[test]
    fn peaks_duration_and_peaks_per_second_are_inverses() {
        const EPS: f64 = 1e-12;
        // Rate -> duration -> rate round-trips (non-zero counts).
        for (count, pps) in [(100, 50.0), (3, 2.0), (7, 13.5), (1, 3.0)] {
            let recovered =
                peaks_per_second_for_duration(count, peaks_duration_sec(count, pps));
            assert!((recovered - pps).abs() <= EPS, "count={count} pps={pps}");
        }
        // Duration -> rate -> duration round-trips (non-zero counts).
        for (count, duration) in [(100, 2.0), (3, 1.5), (10, 0.3), (1, 3.0)] {
            let recovered =
                peaks_duration_sec(count, peaks_per_second_for_duration(count, duration));
            assert!(
                (recovered - duration).abs() <= EPS,
                "count={count} duration={duration}"
            );
        }
        // Exact round trips where every step is binary-exact.
        assert_eq!(
            peaks_per_second_for_duration(100, peaks_duration_sec(100, 50.0)),
            50.0
        );
        assert_eq!(
            peaks_duration_sec(100, peaks_per_second_for_duration(100, 2.0)),
            2.0
        );
    }

    #[test]
    fn peaks_are_clipped_boundary_signs_and_empty() {
        assert_eq!(PEAKS_CLIP_THRESHOLD, 0.999);
        // Empty and all-non-finite input never clip.
        assert!(!peaks_are_clipped(&[]));
        assert!(!peaks_are_clipped(&[0.0, 0.5]));
        // Boundary is inclusive: exactly the threshold clips,
        // just below it does not.
        assert!(peaks_are_clipped(&[0.999]));
        assert!(!peaks_are_clipped(&[0.998]));
        assert!(peaks_are_clipped(&[0.5, 1.0]));
        assert!(peaks_are_clipped(&[2.0]));
        // Sign is irrelevant: magnitude decides.
        assert!(peaks_are_clipped(&[-0.999]));
        assert!(peaks_are_clipped(&[-1.0]));
        assert!(!peaks_are_clipped(&[-0.998]));
    }

    #[test]
    fn peaks_are_clipped_ignores_non_finite() {
        // `peak_max` filters non-finite entries out, so `NaN` and
        // even `±inf` never count as clipped.
        assert!(!peaks_are_clipped(&[f32::NAN]));
        assert!(!peaks_are_clipped(&[f32::INFINITY, f32::NEG_INFINITY]));
        assert!(!peaks_are_clipped(&[f32::NAN, 0.5, f32::INFINITY]));
        // A finite clipped entry beside non-finite ones still clips.
        assert!(peaks_are_clipped(&[f32::NAN, 0.999]));
    }

    #[test]
    fn clipped_peak_count_counts_finite_at_or_above_threshold() {
        assert_eq!(clipped_peak_count(&[]), 0);
        assert_eq!(clipped_peak_count(&[0.0, 0.5, 0.998]), 0);
        // Boundary is inclusive on both signs.
        assert_eq!(clipped_peak_count(&[0.999]), 1);
        assert_eq!(clipped_peak_count(&[-0.999]), 1);
        assert_eq!(clipped_peak_count(&[0.999, -1.0, 0.5, 2.0]), 3);
        // Non-finite entries are ignored, `±inf` included; the count
        // agrees with `peaks_are_clipped` (`> 0` iff clipped).
        let peaks = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -0.998];
        assert_eq!(clipped_peak_count(&peaks), 0);
        assert_eq!(peaks_are_clipped(&peaks), clipped_peak_count(&peaks) > 0);
        let peaks = [f32::NAN, 0.999, f32::INFINITY, -0.999];
        assert_eq!(clipped_peak_count(&peaks), 2);
        assert_eq!(peaks_are_clipped(&peaks), clipped_peak_count(&peaks) > 0);
    }

    #[test]
    fn normalize_peaks_scales_max_abs_to_one_exactly() {
        // Max abs 0.5 -> scale x2, exact in binary floating point.
        assert_eq!(
            normalize_peaks(&[0.25, 0.5, 0.125]),
            vec![0.5, 1.0, 0.25]
        );
        // Signs are preserved; over-full-scale material scales down.
        assert_eq!(normalize_peaks(&[-2.0, 1.0]), vec![-1.0, 0.5]);
        // The peak entry is exactly +-1.0 (x / x), and the result's
        // own maximum is exactly 1.0.
        let normalized = normalize_peaks(&[0.3, -0.1, 0.2]);
        assert_eq!(normalized[0], 1.0);
        assert_eq!(peak_max(&normalized), 1.0);
        // Already normalized: values unchanged.
        assert_eq!(normalize_peaks(&[0.5, 1.0]), vec![0.5, 1.0]);
    }

    #[test]
    fn normalize_peaks_silence_and_empty_unchanged() {
        assert_eq!(normalize_peaks(&[]), Vec::<f32>::new());
        assert_eq!(normalize_peaks(&[0.0, 0.0, 0.0]), vec![0.0; 3]);
        assert_eq!(peak_max(&normalize_peaks(&[0.0, 0.0])), 0.0);
        // Finite entries are copied verbatim, sign bit included.
        let normalized = normalize_peaks(&[-0.0, 0.0]);
        assert_eq!(normalized[0].to_bits(), (-0.0_f32).to_bits());
        assert_eq!(normalized[1].to_bits(), 0.0_f32.to_bits());
    }

    #[test]
    fn normalize_peaks_zeroes_non_finite_slots() {
        // Ignored for the maximum (0.5, from -0.5) and emitted as 0.0.
        assert_eq!(
            normalize_peaks(&[0.25, f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -0.5]),
            vec![0.5, 0.0, 0.0, 0.0, -1.0]
        );
        // All-non-finite input: same length, all zeros, no NaN leakage.
        assert_eq!(
            normalize_peaks(&[f32::NAN, f32::INFINITY]),
            vec![0.0, 0.0]
        );
        // Silent finite entries plus a non-finite slot: the slot is
        // zeroed instead of copied verbatim.
        assert_eq!(normalize_peaks(&[0.0, f32::NAN]), vec![0.0, 0.0]);
    }

    #[test]
    fn rms_level_known_values() {
        assert_eq!(rms_level(&[]), 0.0);
        assert_eq!(rms_level(&[0.0, 0.0]), 0.0);
        // Constant signal: RMS is its magnitude, sign irrelevant.
        assert_eq!(rms_level(&[0.5, 0.5, 0.5]), 0.5);
        assert_eq!(rms_level(&[0.5, -0.5]), 0.5);
        assert_eq!(rms_level(&[1.0, 1.0]), 1.0);
        // sqrt((1 + 0) / 2).
        assert_close(rms_level(&[1.0, 0.0]), std::f32::consts::FRAC_1_SQRT_2);
        // f64 accumulation: squares of huge finite entries do not
        // overflow to inf (an f32 sum of squares would).
        assert_eq!(rms_level(&[1.0e20, -1.0e20]), 1.0e20);
        // Not clamped to 1.0.
        assert_eq!(rms_level(&[2.0, 2.0]), 2.0);
    }

    #[test]
    fn rms_level_non_finite_slots_count_as_zero_squares() {
        assert_eq!(rms_level(&[f32::NAN]), 0.0);
        assert_eq!(rms_level(&[f32::INFINITY, f32::NEG_INFINITY]), 0.0);
        // Denominator is peaks.len(): sqrt(0.25 / 3), not 0.5 — a
        // non-finite slot is a silent slot, so zeroing it (as
        // normalize_peaks does) cannot change the RMS.
        let expected = (0.25_f32 / 3.0).sqrt();
        assert_close(rms_level(&[0.5, f32::NAN, f32::INFINITY]), expected);
        assert_eq!(
            rms_level(&[0.5, f32::NAN, f32::INFINITY]),
            rms_level(&[0.5, 0.0, 0.0])
        );
    }

    #[test]
    fn normalized_constant_peaks_drive_meter_to_full_scale() {
        // End to end: quiet constant peaks normalize to full scale,
        // whose RMS fills every meter zone.
        let normalized = normalize_peaks(&[0.25, 0.25]);
        assert_eq!(normalized, vec![1.0, 1.0]);
        assert_eq!(rms_level(&normalized), 1.0);
        assert_eq!(level_at_time(&normalized, 0.9), 1.0);
        assert_eq!(meter_rects(meter_test_rect(), rms_level(&normalized)).len(), 3);
    }

    #[test]
    fn peaks_center_of_mass_single_spike_at_its_index() {
        assert_eq!(peaks_center_of_mass(&[0.0, 0.0, 1.0, 0.0]), Some(2.0));
        // Sign is irrelevant: the weight is the magnitude.
        assert_eq!(peaks_center_of_mass(&[0.0, -2.0, 0.0]), Some(1.0));
        // A lone entry balances at index 0.
        assert_eq!(peaks_center_of_mass(&[3.0]), Some(0.0));
        assert_eq!(
            peaks_center_of_mass_fraction(&[0.0, 0.0, 1.0, 0.0]),
            Some(2.0 / 3.0)
        );
        // Endpoints map to the fraction extremes.
        assert_eq!(peaks_center_of_mass_fraction(&[1.0, 0.0, 0.0]), Some(0.0));
        assert_eq!(peaks_center_of_mass_fraction(&[0.0, 0.0, -1.0]), Some(1.0));
    }

    #[test]
    fn peaks_center_of_mass_symmetric_pair_at_midpoint() {
        assert_eq!(peaks_center_of_mass(&[1.0, 0.0, 0.0, 1.0]), Some(1.5));
        assert_eq!(
            peaks_center_of_mass_fraction(&[1.0, 0.0, 0.0, 1.0]),
            Some(0.5)
        );
        // Equal magnitudes of opposite sign still balance midway.
        assert_eq!(peaks_center_of_mass(&[1.0, 0.0, -1.0]), Some(1.0));
        assert_eq!(peaks_center_of_mass_fraction(&[1.0, 0.0, -1.0]), Some(0.5));
        // Unequal weights pull the balance toward the heavier spike:
        // (0 * 2 + 2 * 1) / (2 + 1).
        assert_close(peaks_center_of_mass(&[2.0, 0.0, 1.0]).unwrap(), 2.0 / 3.0);
    }

    #[test]
    fn peaks_center_of_mass_silence_and_non_finite_are_none() {
        assert_eq!(peaks_center_of_mass(&[]), None);
        assert_eq!(peaks_center_of_mass(&[0.0, 0.0, 0.0]), None);
        assert_eq!(
            peaks_center_of_mass(&[f32::NAN, f32::INFINITY, f32::NEG_INFINITY]),
            None
        );
        assert_eq!(peaks_center_of_mass_fraction(&[0.0, 0.0]), None);
        assert_eq!(
            peaks_center_of_mass_fraction(&[f32::NAN, f32::INFINITY]),
            None
        );
        // The fraction needs a span: fewer than two entries is None
        // even for a spike.
        assert_eq!(peaks_center_of_mass_fraction(&[]), None);
        assert_eq!(peaks_center_of_mass_fraction(&[1.0]), None);
        // Non-finite entries are skipped but keep occupying indices:
        // the spike stays at index 2 wherever the NaN sits.
        assert_eq!(peaks_center_of_mass(&[f32::NAN, 0.0, 1.0]), Some(2.0));
        assert_eq!(peaks_center_of_mass(&[f32::INFINITY, 1.0, 0.0]), Some(1.0));
    }

    /// Unique empty directory under the OS temp dir for one test (the
    /// crate has no `tempdir`-style dev-dependency; same pattern as
    /// `project_io`'s tests).
    fn peaks_cache_temp_dir(tag: &str) -> PathBuf {
        let unique = format!(
            "openreel-native-editor-{tag}-peaks-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        );
        let dir = std::env::temp_dir().join(unique);
        if dir.exists() {
            std::fs::remove_dir_all(&dir).unwrap();
        }
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn peaks_cache_path_appends_peaks_json_to_full_file_name() {
        // ".peaks.json" is appended to the whole file name (the
        // project_io `<path>.bak` style), never substituted for the
        // final extension.
        let cases: Vec<(PathBuf, PathBuf)> = vec![
            (
                PathBuf::from("clip.wav"),
                PathBuf::from("clip.wav.peaks.json"),
            ),
            (
                PathBuf::from("archive.tar.gz"),
                PathBuf::from("archive.tar.gz.peaks.json"),
            ),
            (PathBuf::from("noext"), PathBuf::from("noext.peaks.json")),
            (PathBuf::from(".hidden"), PathBuf::from(".hidden.peaks.json")),
            (
                PathBuf::from("media").join("clip.mp3"),
                PathBuf::from("media").join("clip.mp3.peaks.json"),
            ),
            (
                PathBuf::from("media").join("sub").join("clip.WAV"),
                PathBuf::from("media").join("sub").join("clip.WAV.peaks.json"),
            ),
        ];
        for (media_path, expected) in &cases {
            assert_eq!(
                peaks_cache_path(media_path),
                *expected,
                "media_path={media_path:?}"
            );
            // Sibling: same parent directory as the media file.
            assert_eq!(
                peaks_cache_path(media_path).parent(),
                media_path.parent(),
                "media_path={media_path:?}"
            );
        }
    }

    #[test]
    fn peaks_cache_save_load_round_trip_exact_floats() {
        // v2 round-trip hit: the media file exists, so the save stamps
        // a fingerprint header and both readers validate against it.
        let dir = peaks_cache_temp_dir("roundtrip");
        let media_path = dir.join("clip.wav");
        std::fs::write(&media_path, b"fake wav bytes for the v2 key").unwrap();
        let cache_path = peaks_cache_path(&media_path);
        assert_eq!(cache_path, dir.join("clip.wav.peaks.json"));

        // 0.1 and 1/3 are not exact binary fractions, but the JSON
        // round-trip (f32 -> f64 Value -> ryu text -> f64 -> f32) is:
        // every value must come back bit-for-bit.
        let peaks = vec![0.0_f32, 0.1, 0.25, 1.0_f32 / 3.0, 0.999, 1.0];
        let cache = PeaksCache {
            version: PEAKS_CACHE_VERSION,
            buckets: peaks.len(),
            peaks: peaks.clone(),
        };
        assert_eq!(cache.version, 2);
        assert_eq!(PEAKS_CACHE_VERSION, 2);

        save_peaks_cache(&cache_path, &cache).unwrap();
        assert!(cache_path.exists());
        // The atomic save leaves no temp litter (and no `.bak` for a
        // brand-new file): just the media file and the sidecar.
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);

        // The file is v2: a magic header line carrying exactly the
        // current key (no caller duration, so duration bits 0),
        // then the JSON payload.
        let text = std::fs::read_to_string(&cache_path).unwrap();
        let (header_line, payload_text) = text.split_once('\n').expect("v2 header line");
        let key = cache_key_for(&media_path).expect("existing media has a key");
        assert_eq!(
            header_line,
            peaks_cache_v2_header_line(&key).unwrap(),
            "header must stamp the current key"
        );
        let header_json = header_line
            .strip_prefix(PEAKS_CACHE_V2_MAGIC)
            .expect("v2 magic prefix")
            .trim();
        let header: PeaksCacheV2Header = serde_json::from_str(header_json).unwrap();
        assert_eq!(header.magic, PEAKS_CACHE_V2_MAGIC);
        assert_eq!(header.version, PEAKS_CACHE_VERSION);
        assert_eq!(header.path, key.path.to_string_lossy().into_owned());
        assert_eq!(header.modified_unix_nanos, key.modified_unix_nanos.to_string());
        assert_eq!(header.len_bytes, key.len_bytes);
        assert_eq!(header.duration_sec_bits, 0);
        let payload: PeaksCache = serde_json::from_str(payload_text).unwrap();
        assert_eq!(payload, cache);

        let loaded = load_peaks_cache(&cache_path).expect("saved v2 cache must load");
        assert_eq!(loaded, cache);
        assert_eq!(loaded.peaks, peaks);
        for (actual, expected) in loaded.peaks.iter().zip(&peaks) {
            assert_eq!(
                actual.to_bits(),
                expected.to_bits(),
                "{actual} != {expected} bit-for-bit"
            );
        }

        // The media-level lookup finds it at the saved resolution.
        assert_eq!(cached_peaks_for_media(&media_path, 6), Some(peaks));

        // Overwriting through the same save replaces the content
        // (the previous file moves to `.bak`; the Windows
        // rename-replace path included).
        let updated = PeaksCache {
            version: PEAKS_CACHE_VERSION,
            buckets: 6,
            peaks: vec![0.5; 6],
        };
        save_peaks_cache(&cache_path, &updated).unwrap();
        assert_eq!(load_peaks_cache(&cache_path), Some(updated.clone()));
        assert_eq!(cached_peaks_for_media(&media_path, 6), Some(updated.peaks));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn peaks_cache_v2_stale_after_media_len_or_header_mtime_tamper_is_miss() {
        use std::io::Write as _;

        let dir = peaks_cache_temp_dir("v2-stale");
        let media_path = dir.join("clip.wav");
        std::fs::write(&media_path, b"original media bytes").unwrap();
        let cache_path = peaks_cache_path(&media_path);
        let peaks = vec![0.5_f32, 0.25];
        let cache = PeaksCache {
            version: PEAKS_CACHE_VERSION,
            buckets: peaks.len(),
            peaks: peaks.clone(),
        };
        save_peaks_cache(&cache_path, &cache).unwrap();

        // Control: the freshly stamped v2 cache hits.
        assert_eq!(cached_peaks_for_media(&media_path, 2), Some(peaks.clone()));
        assert_eq!(load_peaks_cache(&cache_path), Some(cache.clone()));

        // Tamper with the media length: the recomputed fingerprint
        // no longer matches the header, so both readers miss (a
        // stale sidecar is indistinguishable from no sidecar).
        let extra = b"-appended";
        std::fs::OpenOptions::new()
            .append(true)
            .open(&media_path)
            .unwrap()
            .write_all(extra)
            .unwrap();
        assert!(
            cached_peaks_for_media(&media_path, 2).is_none(),
            "len-changed media must miss the v2 cache"
        );
        assert!(
            load_peaks_cache(&cache_path).is_none(),
            "len-changed media must miss the v2 cache on load too"
        );

        // Re-stamp against the tampered file, confirm the hit, then
        // tamper with the header's mtime field alone (+1ns): again a
        // miss on both readers, not a corrupt-file error path.
        save_peaks_cache(&cache_path, &cache).unwrap();
        assert_eq!(cached_peaks_for_media(&media_path, 2), Some(peaks));
        let key = cache_key_for(&media_path).unwrap();
        let text = std::fs::read_to_string(&cache_path).unwrap();
        let stamped = format!("\"modified_unix_nanos\":\"{}\"", key.modified_unix_nanos);
        let tampered = format!(
            "\"modified_unix_nanos\":\"{}\"",
            key.modified_unix_nanos + 1
        );
        assert!(text.contains(&stamped), "header must carry the stamped mtime");
        std::fs::write(&cache_path, text.replace(stamped.as_str(), tampered.as_str())).unwrap();
        assert!(
            cached_peaks_for_media(&media_path, 2).is_none(),
            "mtime-tampered header must miss"
        );
        assert!(
            load_peaks_cache(&cache_path).is_none(),
            "mtime-tampered header must miss on load too"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn peaks_cache_v1_legacy_sidecar_still_loads_without_header() {
        // Hand-written in the exact pre-v2 layout: headerless,
        // pretty-printed `PeaksCache` JSON at version 1 (the shape
        // the old `save_project`-delegating save produced). With no
        // media file present, legacy values are accepted as-is —
        // v1 stored no fingerprint, so there is nothing to
        // recompute (for the media-present gate, see
        // `cached_peaks_for_media_keyless_v1_misses_when_media_present`).
        let dir = peaks_cache_temp_dir("v1-legacy");
        let media_path = dir.join("clip.wav");
        assert!(!media_path.exists(), "legacy reads need no media file");
        let cache_path = peaks_cache_path(&media_path);
        let legacy = "{\n  \"version\": 1,\n  \"buckets\": 2,\n  \"peaks\": [\n    0.5,\n    0.25\n  ]\n}\n";
        std::fs::write(&cache_path, legacy).unwrap();

        assert_eq!(
            load_peaks_cache(&cache_path),
            Some(PeaksCache {
                version: 1,
                buckets: 2,
                peaks: vec![0.5, 0.25],
            })
        );
        assert_eq!(
            cached_peaks_for_media(&media_path, 2),
            Some(vec![0.5, 0.25])
        );
        // Bucket-count matching still applies to legacy sidecars.
        assert!(cached_peaks_for_media(&media_path, 3).is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cached_peaks_for_media_keyless_v1_misses_when_media_present() {
        // A v1 sidecar carries no fingerprint, so bucket count alone
        // cannot distinguish peaks computed from the current media
        // file from peaks computed from an earlier file replaced at
        // the same path. With the media present, the media-level
        // lookup must therefore miss (the decode worker then
        // re-decodes and re-stamps v2); the keyless sidecar is
        // trusted only with no media file to contradict it. The
        // generic loader keeps its documented face-value v1 read.
        let dir = peaks_cache_temp_dir("v1-replaced-media");
        let media_path = dir.join("clip.wav");
        let cache_path = peaks_cache_path(&media_path);
        std::fs::write(
            &cache_path,
            r#"{"version":1,"buckets":2,"peaks":[0.5,0.25]}"#,
        )
        .unwrap();

        // No media file: the keyless sidecar is still trusted
        // (back-compat / offline rendering).
        assert!(!media_path.exists());
        assert_eq!(
            cached_peaks_for_media(&media_path, 2),
            Some(vec![0.5_f32, 0.25])
        );

        // Media present (even before any replacement): a keyless
        // sidecar cannot be validated against it, so it misses —
        // while the generic loader still returns the v1 payload.
        std::fs::write(&media_path, b"original media bytes").unwrap();
        assert!(cached_peaks_for_media(&media_path, 2).is_none());
        assert_eq!(
            load_peaks_cache(&cache_path),
            Some(PeaksCache {
                version: 1,
                buckets: 2,
                peaks: vec![0.5, 0.25],
            })
        );

        // Replaced at the same path with different content/length:
        // still a miss, never the stale peaks. (Deterministic: the
        // guard is media presence, not an mtime comparison.)
        std::fs::write(&media_path, b"replaced media, longer").unwrap();
        assert!(cached_peaks_for_media(&media_path, 2).is_none());

        // The refresh the decode worker performs on a miss: saving
        // again now that the media exists stamps a v2 fingerprint,
        // and the same lookup hits with the new peaks.
        let refreshed = PeaksCache {
            version: PEAKS_CACHE_VERSION,
            buckets: 2,
            peaks: vec![0.75, 0.125],
        };
        save_peaks_cache(&cache_path, &refreshed).unwrap();
        assert_eq!(
            cached_peaks_for_media(&media_path, 2),
            Some(refreshed.peaks.clone())
        );
        assert_eq!(load_peaks_cache(&cache_path), Some(refreshed));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn peaks_cache_v2_corrupt_header_is_miss() {
        // The media file and payload are fine; only the header line
        // is damaged. Every case must miss on both readers.
        let dir = peaks_cache_temp_dir("v2-corrupt-header");
        let media_path = dir.join("clip.wav");
        std::fs::write(&media_path, b"media bytes").unwrap();
        let cache_path = peaks_cache_path(&media_path);
        let key = cache_key_for(&media_path).unwrap();
        let valid_header = peaks_cache_v2_header_line(&key).unwrap();
        let payload = r#"{"version":2,"buckets":2,"peaks":[0.5,0.25]}"#;

        let bad_mtime_header = valid_header.replace(
            format!("\"modified_unix_nanos\":\"{}\"", key.modified_unix_nanos).as_str(),
            "\"modified_unix_nanos\":\"soon\"",
        );
        assert_ne!(bad_mtime_header, valid_header);
        let wrong_version_header = valid_header.replace(
            format!("\"version\":{}", PEAKS_CACHE_VERSION).as_str(),
            "\"version\":99",
        );
        assert_ne!(wrong_version_header, valid_header);

        let cases: Vec<(&str, String)> = vec![
            ("not_json", format!("{PEAKS_CACHE_V2_MAGIC} {{not json}}\n{payload}\n")),
            ("magic_only", format!("{PEAKS_CACHE_V2_MAGIC}\n{payload}\n")),
            (
                "missing_fields",
                format!("{PEAKS_CACHE_V2_MAGIC} {{\"magic\":\"{PEAKS_CACHE_V2_MAGIC}\",\"version\":2}}\n{payload}\n"),
            ),
            ("bad_mtime", format!("{bad_mtime_header}\n{payload}\n")),
            ("wrong_version", format!("{wrong_version_header}\n{payload}\n")),
            ("no_payload", format!("{valid_header}\n")),
            ("garbage_payload", format!("{valid_header}\nnot json\n")),
        ];
        for (name, contents) in &cases {
            std::fs::write(&cache_path, contents).unwrap();
            assert!(
                load_peaks_cache(&cache_path).is_none(),
                "case {name} must miss on load: {contents:?}"
            );
            assert!(
                cached_peaks_for_media(&media_path, 2).is_none(),
                "case {name} must miss for media: {contents:?}"
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_peaks_cache_rejects_corrupt_and_invalid_files() {
        let dir = peaks_cache_temp_dir("corrupt");

        // Control: a hand-written valid document loads.
        let good_path = dir.join("good.peaks.json");
        std::fs::write(
            &good_path,
            r#"{"version":1,"buckets":2,"peaks":[0.5,0.25]}"#,
        )
        .unwrap();
        assert_eq!(
            load_peaks_cache(&good_path),
            Some(PeaksCache {
                version: 1,
                buckets: 2,
                peaks: vec![0.5, 0.25],
            })
        );

        // Missing file.
        assert!(load_peaks_cache(&dir.join("missing.peaks.json")).is_none());

        let cases: &[(&str, &str)] = &[
            ("garbage", "not json {"),
            ("empty", ""),
            ("empty_object", "{}"),
            ("missing_peaks", r#"{"version":1,"buckets":1}"#),
            ("wrong_version", r#"{"version":2,"buckets":2,"peaks":[0.5,0.25]}"#),
            ("version_zero", r#"{"version":0,"buckets":1,"peaks":[0.5]}"#),
            ("buckets_zero", r#"{"version":1,"buckets":0,"peaks":[]}"#),
            ("short_peaks", r#"{"version":1,"buckets":3,"peaks":[0.5,0.25]}"#),
            ("long_peaks", r#"{"version":1,"buckets":1,"peaks":[0.5,0.25]}"#),
            ("overflow_peak", r#"{"version":1,"buckets":2,"peaks":[0.5,1e999]}"#),
            ("null_peak", r#"{"version":1,"buckets":2,"peaks":[0.5,null]}"#),
            ("string_peak", r#"{"version":1,"buckets":2,"peaks":[0.5,"loud"]}"#),
            ("nan_literal", r#"{"version":1,"buckets":1,"peaks":[NaN]}"#),
        ];
        for (name, contents) in cases {
            let path = dir.join(format!("{name}.peaks.json"));
            std::fs::write(&path, contents).unwrap();
            assert!(
                load_peaks_cache(&path).is_none(),
                "case {name} must not load: {contents}"
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_peaks_cache_rejects_file_over_cap() {
        // T963/R1+R8: oversize sidecars are a miss, checked by
        // `metadata` before any read. Exercised via the internal
        // small-cap helper (writing >8 MiB here would also work but
        // is needless weight for the same code path).
        assert_eq!(MAX_PEAKS_CACHE_BYTES, 8 * 1024 * 1024);
        let dir = peaks_cache_temp_dir("cap");
        let path = dir.join("capped.peaks.json");
        let contents = r#"{"version":1,"buckets":2,"peaks":[0.5,0.25]}"#;
        std::fs::write(&path, contents).unwrap();

        // Valid document, exact-size and roomy caps: loads.
        let expected = PeaksCache {
            version: 1,
            buckets: 2,
            peaks: vec![0.5, 0.25],
        };
        assert_eq!(
            load_peaks_cache_with_cap(&path, contents.len() as u64),
            Some(expected.clone())
        );
        assert_eq!(load_peaks_cache_with_cap(&path, u64::MAX), Some(expected));

        // Same valid document over a smaller cap: None (oversize
        // rejection happens before parsing, by length alone).
        assert_eq!(load_peaks_cache_with_cap(&path, 8), None);
        // ...and through the public entry point at the real cap the
        // small file still loads (control for the wiring).
        assert!(load_peaks_cache(&path).is_some());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cached_peaks_for_media_requires_matching_buckets() {
        let dir = peaks_cache_temp_dir("buckets");
        let media_path = dir.join("clip.wav");
        let peaks = vec![0.0_f32, 0.5, 0.25, 1.0];
        let cache = PeaksCache {
            version: PEAKS_CACHE_VERSION,
            buckets: peaks.len(),
            peaks: peaks.clone(),
        };
        save_peaks_cache(&peaks_cache_path(&media_path), &cache).unwrap();

        assert_eq!(cached_peaks_for_media(&media_path, 4), Some(peaks));
        // Any other resolution is a miss, including zero.
        for buckets in [0_usize, 1, 3, 5, 8] {
            assert!(
                cached_peaks_for_media(&media_path, buckets).is_none(),
                "buckets={buckets} must miss a 4-bucket cache"
            );
        }
        // No sidecar next to this media file.
        assert!(cached_peaks_for_media(&dir.join("other.wav"), 4).is_none());

        // A corrupted sidecar is a miss at every resolution.
        std::fs::write(peaks_cache_path(&media_path), b"garbage").unwrap();
        assert!(cached_peaks_for_media(&media_path, 4).is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn peaks_cache_key_is_stable_for_unchanged_file() {
        let dir = peaks_cache_temp_dir("key-stable");
        let media_path = dir.join("clip.wav");
        let contents = b"not really wav, just key-test bytes";
        std::fs::write(&media_path, contents).unwrap();

        let first = cache_key_for(&media_path).expect("existing file has a key");
        let second = cache_key_for(&media_path).expect("existing file has a key");
        assert_eq!(first, second);
        assert!(cache_key_matches(&first, &second));
        assert!(cache_key_matches(&second, &first));

        // Fields come straight from `fs::metadata`; no duration known.
        assert_eq!(first.path, media_path);
        assert_eq!(first.len_bytes, contents.len() as u64);
        assert_eq!(first.duration_sec_bits, 0);
        assert!(first.modified_unix_nanos > 0);
        let metadata = std::fs::metadata(&media_path).unwrap();
        assert_eq!(first.len_bytes, metadata.len());
        assert_eq!(
            first.modified_unix_nanos,
            metadata
                .modified()
                .unwrap()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );

        // An unchanged file is not stale.
        assert!(!peaks_cache_stale(&first, &media_path));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn peaks_cache_key_changes_after_append_and_reports_stale() {
        use std::io::Write as _;

        let dir = peaks_cache_temp_dir("key-append");
        let media_path = dir.join("clip.wav");
        std::fs::write(&media_path, b"original").unwrap();
        let before = cache_key_for(&media_path).expect("existing file has a key");
        assert!(!peaks_cache_stale(&before, &media_path));

        // Append bytes: the length change alone (independent of any
        // mtime granularity) must change the key.
        let extra = b"-appended";
        std::fs::OpenOptions::new()
            .append(true)
            .open(&media_path)
            .unwrap()
            .write_all(extra)
            .unwrap();

        let after = cache_key_for(&media_path).expect("existing file has a key");
        assert_eq!(after.len_bytes, before.len_bytes + extra.len() as u64);
        assert_eq!(after.path, before.path);
        assert_ne!(before, after);
        assert!(!cache_key_matches(&before, &after));
        assert!(cache_key_matches(&after, &after));

        // The pre-append key is stale; the new key is current.
        assert!(peaks_cache_stale(&before, &media_path));
        assert!(!peaks_cache_stale(&after, &media_path));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn peaks_cache_key_missing_file_is_none_and_stale() {
        let dir = peaks_cache_temp_dir("key-missing");
        let missing = dir.join("definitely-missing.wav");
        assert!(!missing.exists());

        // Missing file: no key from either constructor, never a panic.
        assert!(cache_key_for(&missing).is_none());
        assert!(cache_key_for_with_duration(&missing, 1.5).is_none());

        // A key taken while the file existed goes stale once the
        // file is gone (recompute yields `None`).
        let media_path = dir.join("clip.wav");
        std::fs::write(&media_path, b"data").unwrap();
        let cached = cache_key_for(&media_path).expect("existing file has a key");
        assert!(!peaks_cache_stale(&cached, &media_path));
        std::fs::remove_file(&media_path).unwrap();
        assert!(cache_key_for(&media_path).is_none());
        assert!(peaks_cache_stale(&cached, &media_path));
        // ...and against a path that never existed.
        assert!(peaks_cache_stale(&cached, &missing));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn peaks_cache_key_duration_bits_differ() {
        let dir = peaks_cache_temp_dir("key-duration");
        let media_path = dir.join("clip.wav");
        std::fs::write(&media_path, b"data").unwrap();

        let no_duration = cache_key_for(&media_path).unwrap();
        let one = cache_key_for_with_duration(&media_path, 1.5).unwrap();
        let two = cache_key_for_with_duration(&media_path, 2.5).unwrap();

        // Finite durations are stored bit-exact via `to_bits`, and
        // every other field matches the duration-less key.
        assert_eq!(one.duration_sec_bits, 1.5_f64.to_bits());
        assert_eq!(two.duration_sec_bits, 2.5_f64.to_bits());
        assert_eq!(one.path, no_duration.path);
        assert_eq!(one.modified_unix_nanos, no_duration.modified_unix_nanos);
        assert_eq!(one.len_bytes, no_duration.len_bytes);

        // Different durations are different cache entries.
        assert_ne!(one, two);
        assert_ne!(one, no_duration);
        assert!(!cache_key_matches(&one, &two));
        assert!(cache_key_matches(&one, &one));

        // Non-finite durations map to 0 bits (documented collision
        // with unknown/`0.0`): all of them equal the duration-less key.
        for duration in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let key = cache_key_for_with_duration(&media_path, duration).unwrap();
            assert_eq!(key.duration_sec_bits, 0, "duration={duration}");
            assert_eq!(key, no_duration, "duration={duration}");
        }
        let zero = cache_key_for_with_duration(&media_path, 0.0).unwrap();
        assert_eq!(zero.duration_sec_bits, 0.0_f64.to_bits());
        assert_eq!(zero, no_duration);

        // Zero-bits back-compat (T2990): as *values* the keys differ
        // (`assert_ne!` above), but `cache_key_matches` treats 0 bits
        // ("no duration known") as a wildcard on either side — so a
        // legacy/unknown-duration key matches a real-duration key,
        // and vice versa, on path/mtime/length alone. Matching is
        // therefore not transitive (documented): `no_duration`
        // matches both `one` and `two`, which do not match.
        assert!(cache_key_matches(&no_duration, &one));
        assert!(cache_key_matches(&one, &no_duration));
        assert!(cache_key_matches(&no_duration, &two));
        assert!(!cache_key_matches(&one, &two));

        // `peaks_cache_stale` recomputes duration-less (`cache_key_for`,
        // 0 bits = wildcard), so a non-zero-duration key is no longer
        // false-stale for the unchanged file; the same-duration
        // recompute still matches exactly.
        assert!(!peaks_cache_stale(&one, &media_path));
        assert!(!peaks_cache_stale(&no_duration, &media_path));
        let recomputed = cache_key_for_with_duration(&media_path, 1.5).unwrap();
        assert!(cache_key_matches(&one, &recomputed));

        // The duration-aware stale check enforces a real probed
        // duration: mismatched real durations are stale (desired),
        // matching is current, and a legacy 0-bit cached key is not
        // made stale by a real-duration reader alone.
        assert!(!peaks_cache_stale_with_duration(&one, &media_path, 1.5));
        assert!(peaks_cache_stale_with_duration(&one, &media_path, 2.5));
        assert!(!peaks_cache_stale_with_duration(&no_duration, &media_path, 1.5));
        assert!(!peaks_cache_stale_with_duration(
            &one,
            &media_path,
            f64::NAN
        ));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn decoded_peaks_stamp_writes_duration_bits_to_sidecar_header() {
        // T2990: the decode worker's result carries the exact sample
        // count, so the stamped duration is samples / 8000 — no
        // container probe involved.
        assert_eq!(decoded_duration_sec(0), 0.0);
        assert_eq!(decoded_duration_sec(8000), 1.0);
        assert_eq!(decoded_duration_sec(12_000), 1.5);

        let dir = peaks_cache_temp_dir("duration-stamp");
        let media_path = dir.join("clip.wav");
        std::fs::write(&media_path, b"fake wav bytes for the duration stamp").unwrap();
        let cache_path = peaks_cache_path(&media_path);
        let key_before = cache_key_for(&media_path).unwrap();

        // Mock decode result (pattern: hand-built `DecodedPeaks`, as
        // `decode_peaks_blocking` would return for a 1.5 s stream)
        // run through the exact helper the worker stamps with.
        let decoded = DecodedPeaks {
            peaks: vec![0.5_f32, 0.25],
            total_samples: 12_000,
        };
        let stamp = peaks_cache_key_for_decoded(Some(&key_before), &decoded)
            .expect("a pre-decode key stamps a duration key");
        assert_eq!(stamp.duration_sec_bits, 1.5_f64.to_bits());
        assert_eq!(stamp.path, key_before.path);
        assert_eq!(stamp.modified_unix_nanos, key_before.modified_unix_nanos);
        assert_eq!(stamp.len_bytes, key_before.len_bytes);
        assert_ne!(stamp, key_before);
        // No pre-decode key -> no stamp (legacy v1 fallback, as
        // before); a 0-sample decode stamps legacy bits 0.
        assert!(peaks_cache_key_for_decoded(None, &decoded).is_none());
        let empty = DecodedPeaks {
            peaks: vec![0.0_f32; 2],
            total_samples: 0,
        };
        assert_eq!(
            peaks_cache_key_for_decoded(Some(&key_before), &empty)
                .unwrap()
                .duration_sec_bits,
            0
        );

        // Writer path the worker uses: the header carries 1.5 s bits.
        save_peaks_cache_with_key(
            &cache_path,
            &PeaksCache {
                version: PEAKS_CACHE_VERSION,
                buckets: 2,
                peaks: decoded.peaks.clone(),
            },
            Some(&stamp),
        )
        .unwrap();
        let text = std::fs::read_to_string(&cache_path).unwrap();
        let (header_line, _) = text.split_once('\n').expect("v2 header line");
        let header_json = header_line
            .strip_prefix(PEAKS_CACHE_V2_MAGIC)
            .expect("v2 magic prefix")
            .trim();
        let header: PeaksCacheV2Header = serde_json::from_str(header_json).unwrap();
        assert_eq!(header.duration_sec_bits, 1.5_f64.to_bits());

        // Unknown-duration (existing) readers still hit the
        // duration-stamped sidecar (0 bits = wildcard on their side).
        assert_eq!(
            cached_peaks_for_media(&media_path, 2),
            Some(decoded.peaks.clone())
        );
        assert!(load_peaks_cache(&cache_path).is_some());

        // Duration-aware readers: the stamped duration hits, a
        // different real duration misses (desired).
        assert_eq!(
            cached_peaks_for_media_with_duration(&media_path, 2, 1.5),
            Some(decoded.peaks)
        );
        assert!(cached_peaks_for_media_with_duration(&media_path, 2, 2.5).is_none());
        assert!(load_peaks_cache_with_duration(&cache_path, 1.5).is_some());
        assert!(load_peaks_cache_with_duration(&cache_path, 2.5).is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn peaks_cache_zero_bit_sidecar_matches_unknown_duration_readers() {
        // T2990 back-compat: a legacy v2 sidecar stamped with 0 bits
        // (the `save_peaks_cache` stamp) still matches when the
        // reader's duration is unknown (0).
        let dir = peaks_cache_temp_dir("duration-legacy-zero");
        let media_path = dir.join("clip.wav");
        std::fs::write(&media_path, b"fake wav bytes for the legacy stamp").unwrap();
        let cache_path = peaks_cache_path(&media_path);
        let peaks = vec![0.5_f32, 0.25];
        let cache = PeaksCache {
            version: PEAKS_CACHE_VERSION,
            buckets: peaks.len(),
            peaks: peaks.clone(),
        };
        save_peaks_cache(&cache_path, &cache).unwrap();
        let text = std::fs::read_to_string(&cache_path).unwrap();
        let (header_line, _) = text.split_once('\n').expect("v2 header line");
        let header_json = header_line
            .strip_prefix(PEAKS_CACHE_V2_MAGIC)
            .expect("v2 magic prefix")
            .trim();
        let header: PeaksCacheV2Header = serde_json::from_str(header_json).unwrap();
        assert_eq!(header.duration_sec_bits, 0);

        // Unknown-duration readers (bits 0 on the reader side, via
        // the legacy APIs or an explicit 0.0/NaN duration) hit.
        assert_eq!(cached_peaks_for_media(&media_path, 2), Some(peaks.clone()));
        assert_eq!(
            cached_peaks_for_media_with_duration(&media_path, 2, 0.0),
            Some(peaks.clone())
        );
        assert_eq!(
            cached_peaks_for_media_with_duration(&media_path, 2, f64::NAN),
            Some(peaks.clone())
        );
        assert_eq!(load_peaks_cache(&cache_path), Some(cache.clone()));
        assert_eq!(
            load_peaks_cache_with_duration(&cache_path, 0.0),
            Some(cache.clone())
        );

        // The public duration writer stamps real bits instead, and
        // duration-aware readers then agree/veto on the duration,
        // while a duration-less reader still hits (wildcard).
        save_peaks_cache_with_duration(&cache_path, &cache, 2.5).unwrap();
        let text = std::fs::read_to_string(&cache_path).unwrap();
        let (header_line, _) = text.split_once('\n').expect("v2 header line");
        let header_json = header_line
            .strip_prefix(PEAKS_CACHE_V2_MAGIC)
            .expect("v2 magic prefix")
            .trim();
        let header: PeaksCacheV2Header = serde_json::from_str(header_json).unwrap();
        assert_eq!(header.duration_sec_bits, 2.5_f64.to_bits());
        assert_eq!(
            cached_peaks_for_media_with_duration(&media_path, 2, 2.5),
            Some(peaks.clone())
        );
        assert!(cached_peaks_for_media_with_duration(&media_path, 2, 1.5).is_none());
        assert_eq!(cached_peaks_for_media(&media_path, 2), Some(peaks));

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn peaks_entry(name: &str, bytes: u64, mtime: i64) -> PeaksCacheEntryInfo {
        (PathBuf::from(name), bytes, mtime)
    }

    #[test]
    fn cache_total_bytes_sums_and_saturates_at_u64_max() {
        assert_eq!(cache_total_bytes(&[]), 0);
        assert_eq!(cache_total_bytes(&[peaks_entry("zero", 0, 1)]), 0);
        assert_eq!(
            cache_total_bytes(&[
                peaks_entry("a", 100, 3),
                peaks_entry("b", 250, 1),
                peaks_entry("c", 0, 2),
            ]),
            350
        );
        // Saturating: an overflowing sum pins at u64::MAX, never wraps.
        for entries in [
            vec![peaks_entry("max", u64::MAX, 1), peaks_entry("one", 1, 2)],
            vec![
                peaks_entry("max", u64::MAX, 1),
                peaks_entry("max-again", u64::MAX, 2),
            ],
        ] {
            assert_eq!(cache_total_bytes(&entries), u64::MAX);
        }
    }

    #[test]
    fn plan_peaks_eviction_empty_and_under_budget_evict_nothing() {
        // Empty entries: an empty plan at any budget, including zero.
        assert!(plan_peaks_eviction(&[], 0).is_empty());
        assert!(plan_peaks_eviction(&[], 1_000).is_empty());

        let entries = vec![peaks_entry("old", 100, 1), peaks_entry("new", 200, 2)];
        // Under budget and exact-fit budget (total == max) both keep all.
        for max_bytes in [300, 301, u64::MAX] {
            assert!(
                plan_peaks_eviction(&entries, max_bytes).is_empty(),
                "max_bytes={max_bytes} must evict nothing"
            );
        }
        // Zero-byte entries total 0, which fits even a 1-byte budget.
        let zeroes = vec![peaks_entry("z1", 0, 1), peaks_entry("z2", 0, 2)];
        assert!(plan_peaks_eviction(&zeroes, 1).is_empty());
    }

    #[test]
    fn plan_peaks_eviction_over_budget_evicts_oldest_first_until_it_fits() {
        // Input order is deliberately not mtime order: the mtime sort,
        // not the listing, decides eviction order (total is 300).
        let entries = vec![
            peaks_entry("new", 100, 300),
            peaks_entry("old", 100, 100),
            peaks_entry("mid", 100, 200),
        ];
        let cases: &[(u64, &[&str])] = &[
            (250, &["old"]),
            (200, &["old"]),
            (199, &["old", "mid"]),
            (100, &["old", "mid"]),
            // Below the newest entry's own size: the newest is evicted
            // last, not exempted, so the plan can reach the budget.
            (99, &["old", "mid", "new"]),
            (1, &["old", "mid", "new"]),
        ];
        for &(max_bytes, expected_names) in cases {
            let expected: Vec<PathBuf> = expected_names
                .iter()
                .map(|&name| PathBuf::from(name))
                .collect();
            assert_eq!(
                plan_peaks_eviction(&entries, max_bytes),
                expected,
                "max_bytes={max_bytes}"
            );
        }

        // A single entry larger than the budget is evicted.
        assert_eq!(
            plan_peaks_eviction(&[peaks_entry("only", 500, 7)], 100),
            vec![PathBuf::from("only")]
        );
        // A zero-byte entry in the evicted oldest prefix is included
        // even though it frees nothing (total 100, budget 50).
        let with_zero_oldest = vec![peaks_entry("zero", 0, 1), peaks_entry("big", 100, 2)];
        assert_eq!(
            plan_peaks_eviction(&with_zero_oldest, 50),
            vec![PathBuf::from("zero"), PathBuf::from("big")]
        );
    }

    #[test]
    fn plan_peaks_eviction_ties_keep_later_listed_entry() {
        // Equal mtimes keep input order in eviction order: when the
        // budget cuts through the a/b tie group, the earlier-listed
        // tied entry goes and the later-listed one is kept.
        let entries = vec![
            peaks_entry("a", 100, 10),
            peaks_entry("b", 100, 10),
            peaks_entry("c", 100, 20),
        ];
        assert_eq!(
            plan_peaks_eviction(&entries, 200),
            vec![PathBuf::from("a")]
        );
        assert_eq!(
            plan_peaks_eviction(&entries, 100),
            vec![PathBuf::from("a"), PathBuf::from("b")]
        );
        // Reversing the tied listing order reverses which tied entry
        // is kept: the tie-break is listing order, not path spelling.
        let reversed = vec![
            peaks_entry("b", 100, 10),
            peaks_entry("a", 100, 10),
            peaks_entry("c", 100, 20),
        ];
        assert_eq!(
            plan_peaks_eviction(&reversed, 200),
            vec![PathBuf::from("b")]
        );
        // All entries tied: only the last-listed survives a 1-entry budget.
        let all_tied = vec![
            peaks_entry("first", 100, 5),
            peaks_entry("second", 100, 5),
            peaks_entry("third", 100, 5),
        ];
        assert_eq!(
            plan_peaks_eviction(&all_tied, 100),
            vec![PathBuf::from("first"), PathBuf::from("second")]
        );
    }

    #[test]
    fn plan_peaks_eviction_max_zero_evicts_everything_oldest_first() {
        // Documented special case: max_bytes == 0 evicts EVERY entry,
        // oldest first — including the zero-byte entry and the newest.
        let entries = vec![
            peaks_entry("new", 100, 300),
            peaks_entry("old", 100, 100),
            peaks_entry("mid", 100, 200),
            peaks_entry("zero", 0, 150),
        ];
        assert_eq!(
            plan_peaks_eviction(&entries, 0),
            vec![
                PathBuf::from("old"),
                PathBuf::from("zero"),
                PathBuf::from("mid"),
                PathBuf::from("new"),
            ]
        );
        // Zero-byte-only cache: still evicted at max 0 (unlike any
        // positive budget, where total 0 fits and nothing is evicted).
        let zeroes = vec![peaks_entry("z1", 0, 1), peaks_entry("z2", 0, 2)];
        assert_eq!(
            plan_peaks_eviction(&zeroes, 0),
            vec![PathBuf::from("z1"), PathBuf::from("z2")]
        );
        assert!(plan_peaks_eviction(&zeroes, 1).is_empty());
    }
}
