//! Baked extent-based ducking core (T2830, T2816 slice B1).
//!
//! Web mechanism B (audit `ci-logs/T2816-meters-audit.md` §1.4B) is
//! *live* extent ducking: `clip.metadata.liveDucking`
//! (`LiveDuckingConfig`, `packages/core/src/types/timeline.ts:324-334`)
//! is resolved at every render from where the dialogue clips are —
//! never baked to keyframes (`packages/core/src/audio/live-ducking.ts:6-10`,
//! applied in `clip-audio-resolution.ts:121-125`). This module is
//! slice B1: the same pure math, *baked* once into the typed clip
//! volume-automation lane (`model::Clip.automation.volume`), which
//! the native mixdown extractor already reads, so the duck is
//! audible in preview/export with no decode and no extractor change.
//! The baked snapshot goes stale when dialogue clips move — web B
//! does not — and re-applying regenerates it (slice B2, live
//! resolution in the extractor, removes the staleness).
//!
//! Web math ported here, faithfully:
//!
//! * Config defaults/clamps (`live-ducking.ts:17-38`): amount 12 dB
//!   (magnitude clamped `1..=40`, non-finite falls back to 12),
//!   attack 300 ms (`10..=3000`), release 300 ms (`10..=3000`),
//!   hold 200 ms (`0..=3000`). Seconds here, `amount_db` signed
//!   negative (see [`DuckingSettings`]).
//! * Dialogue activity is *extent*-based, not level-based: a
//!   dialogue clip ducks for its whole span, gaps between words
//!   inside it included (`live-ducking.ts:12-14`). Gaps between
//!   dialogue spans merge while `gap <= max(hold, attack+release)`
//!   (`dialogueActivityFor`, `live-ducking.ts:84-88`) — hold is the
//!   "padding" that keeps the duck down across short gaps.
//! * Envelope (`duckingEnvelope`, `live-ducking.ts:95-107`):
//!   piecewise-linear, rest `1.0` except per merged interval
//!   `(start-attack, 1) -> (start, ducked) -> (end, ducked) ->
//!   (end+release, 1)` with `ducked = 10^(-amountDb/20)`.
//!   Attack ends *where dialogue starts*; release starts *where
//!   dialogue ends* (`timeline.ts:328-333`).
//! * Lane application (`applyLiveDuckingToLane`,
//!   `live-ducking.ts:130-155`): intervals are filtered to those
//!   whose plateau overlaps the clip (`end > 0 && start < duration`
//!   clip-locally, `:137-139`), then the envelope multiplies the
//!   base lane / clip volume at the union of times, clamped to
//!   `0..=4` (`clampVolume`, `volume-automation.ts:41-46`).
//!
//! Documented divergences from web B:
//!
//! * Ramp-only overlap: because of the plateau filter above, a
//!   release tail that reaches into a clip whose dialogue plateau
//!   ended before the clip started contributes *nothing* (flat
//!   rest), and symmetrically for an attack ramp into a clip that
//!   ends before dialogue starts. Plateau-overlapping extents —
//!   including ramps crossing a clip boundary — interpolate at the
//!   boundary anchors exactly as web's `valueAt` sampling does.
//! * [`apply_ducking_to_lane`] always materializes boundary
//!   anchors; web returns the base lane untouched when nothing
//!   overlaps. Callers gate the write on non-empty extents. Its
//!   base-lane anchor at local `0` also keeps a stored point at
//!   `0` (the extractor's anchor rule, `audio_mixdown.rs:1800-1815`)
//!   where web forces `(0, clipVolume)` (`live-ducking.ts:144`).
//! * Live resolution (T3085 L1/L2; audit
//!   `ci-logs/T3078-ducking-live-audit.md`): [`live_ducking_settings`]
//!   parses web's persisted `metadata.liveDucking` read-time (web
//!   `enabled !== false` rule, per-field defaults/clamps,
//!   `live-ducking.ts:29-45`) and the mixdown extractor synthesizes
//!   stored-lane × envelope at render time. Baked writers here stay
//!   explicit actions and never write `liveDucking` (authoring is
//!   the deferred L4).
//!
//! Lane domain: clip-local timeline-domain seconds, `0` = the
//! clip's first timeline second, post-speed (the caller passes the
//! clip's timeline `start_time`/`duration`) — the
//! `Clip.automation.volume` domain the extractor reads
//! (`audio_mixdown.rs:173-206,1893-1953`).

use crate::model;
use serde_json::Value;

/// Default duck amount in dB, signed negative gain: `-12` dB is a
/// 12 dB reduction. Web default magnitude 12 (`live-ducking.ts:19`).
pub const DEFAULT_AMOUNT_DB: f64 = -12.0;
/// Most negative sanitized amount (web magnitude ceiling 40,
/// `live-ducking.ts:33`).
pub const MIN_AMOUNT_DB: f64 = -40.0;
/// Least negative sanitized amount (web magnitude floor 1,
/// `live-ducking.ts:33` — a web `amountDb` of `0` clamps to a
/// 1 dB duck, it does not fall back).
pub const MAX_AMOUNT_DB: f64 = -1.0;
/// Default attack (ramp-down ending at dialogue start), seconds:
/// web 300 ms (`live-ducking.ts:20`).
pub const DEFAULT_ATTACK_SEC: f64 = 0.3;
/// Minimum attack, seconds: web 10 ms (`live-ducking.ts:34`).
pub const MIN_ATTACK_SEC: f64 = 0.01;
/// Maximum attack, seconds: web 3000 ms (`live-ducking.ts:34`).
pub const MAX_ATTACK_SEC: f64 = 3.0;
/// Default release (ramp-up starting at dialogue end), seconds:
/// web 300 ms (`live-ducking.ts:21`).
pub const DEFAULT_RELEASE_SEC: f64 = 0.3;
/// Minimum release, seconds: web 10 ms (`live-ducking.ts:35`).
pub const MIN_RELEASE_SEC: f64 = 0.01;
/// Maximum release, seconds: web 3000 ms (`live-ducking.ts:35`).
pub const MAX_RELEASE_SEC: f64 = 3.0;
/// Default hold (merge padding across short dialogue gaps),
/// seconds: web 200 ms (`live-ducking.ts:22`).
pub const DEFAULT_HOLD_SEC: f64 = 0.2;
/// Minimum hold, seconds: web 0 ms (`live-ducking.ts:36`).
pub const MIN_HOLD_SEC: f64 = 0.0;
/// Maximum hold, seconds: web 3000 ms (`live-ducking.ts:36`).
pub const MAX_HOLD_SEC: f64 = 3.0;
/// Rest (unducked) envelope gain.
pub const REST_GAIN: f64 = 1.0;
/// Maximum lane value, mirroring web `clampVolume`
/// (`volume-automation.ts:42`) and the extractor volume range
/// (`audio_mixdown.rs:541-542`).
pub const MAX_LINEAR_GAIN: f64 = 4.0;

/// One merged ducking extent in timeline-domain seconds with its
/// plateau (ducked) linear gain: `(start, end, gain_linear)`.
/// `start`/`end` are the merged *dialogue plateau* bounds (web
/// `DuckingInterval`, `live-ducking.ts:47-50`); attack/release
/// ramps are not baked into the bounds — they become lane points
/// in [`lane_points_for_clip`] (web `duckingEnvelope`).
pub type DuckingExtent = (f64, f64, f64);

/// Baked-ducking settings, in seconds (the web config stores
/// milliseconds, `timeline.ts:324-334`).
///
/// `amount_db` is a *signed negative gain*: `-12.0` ducks by
/// 12 dB, linear plateau `10^(amount_db/20)`. Web's
/// `LiveDuckingConfig.amountDb` is the positive magnitude
/// (`timeline.ts:326-327`); [`DuckingSettings::sanitize`] reads
/// the magnitude as `abs(amount_db)` clamped to `1..=40` and
/// negates it, so both `-12.0` and web-style `12.0` sanitize to
/// `-12.0`, `0.0` to `-1.0` (web clamps magnitude 0 up to 1), and
/// non-finite input to [`DEFAULT_AMOUNT_DB`] — exactly web's
/// `normalizeLiveDucking` clamp/fallback (`live-ducking.ts:33`).
///
/// `hold_sec` is web `holdMs`: dialogue gaps up to
/// `max(hold, attack+release)` keep the duck down
/// (`live-ducking.ts:84`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DuckingSettings {
    /// Signed negative duck gain in dB (`-40..=-1` sanitized).
    pub amount_db: f64,
    /// Ramp-down duration ending where dialogue starts, seconds.
    pub attack_sec: f64,
    /// Ramp-up duration starting where dialogue ends, seconds.
    pub release_sec: f64,
    /// Gap-merge padding between dialogue spans, seconds.
    pub hold_sec: f64,
}

impl Default for DuckingSettings {
    /// Web defaults (`live-ducking.ts:17-23`): `-12` dB, attack
    /// 0.3 s, release 0.3 s, hold 0.2 s.
    fn default() -> Self {
        Self {
            amount_db: DEFAULT_AMOUNT_DB,
            attack_sec: DEFAULT_ATTACK_SEC,
            release_sec: DEFAULT_RELEASE_SEC,
            hold_sec: DEFAULT_HOLD_SEC,
        }
    }
}

/// Clamp `value` into `min..=max`; non-finite input returns
/// `fallback` (web's `clamp` helper, `live-ducking.ts:25-26`).
fn clamp_with_fallback(value: f64, min: f64, max: f64, fallback: f64) -> f64 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        fallback
    }
}

/// Sanitize a signed-duck amount: magnitude clamped per web
/// (`live-ducking.ts:33`), stored negative; non-finite falls back
/// to [`DEFAULT_AMOUNT_DB`].
fn sanitize_amount_db(value: f64) -> f64 {
    if !value.is_finite() {
        return DEFAULT_AMOUNT_DB;
    }
    let signed = -value.abs().clamp(1.0, 40.0);
    if signed == 0.0 { 0.0 } else { signed }
}

/// Normalize `-0.0` to `0.0` (the extractor sanitize rule).
fn nz(value: f64) -> f64 {
    if value == 0.0 { 0.0 } else { value }
}

/// Clamp a linear gain into `0..=4`; non-finite falls back to
/// unity — the extractor's `extractor_clamped_gain`
/// (`audio_mixdown.rs:1673-1679`).
fn clamp_linear_gain(value: f64) -> f64 {
    if value.is_finite() {
        nz(value.clamp(0.0, MAX_LINEAR_GAIN))
    } else {
        REST_GAIN
    }
}

impl DuckingSettings {
    /// A sanitized settings value (see [`Self::sanitize`]).
    pub fn new(amount_db: f64, attack_sec: f64, release_sec: f64, hold_sec: f64) -> Self {
        Self {
            amount_db,
            attack_sec,
            release_sec,
            hold_sec,
        }
        .sanitize()
    }

    /// Sanitized copy: every field clamped/fallen back per web
    /// `normalizeLiveDucking` (`live-ducking.ts:29-38`), with
    /// `amount_db` additionally sign-normalized (see the struct
    /// docs). Idempotent; every public function here sanitizes
    /// its settings input on the fly.
    pub fn sanitize(&self) -> Self {
        Self {
            amount_db: sanitize_amount_db(self.amount_db),
            attack_sec: clamp_with_fallback(
                self.attack_sec,
                MIN_ATTACK_SEC,
                MAX_ATTACK_SEC,
                DEFAULT_ATTACK_SEC,
            ),
            release_sec: clamp_with_fallback(
                self.release_sec,
                MIN_RELEASE_SEC,
                MAX_RELEASE_SEC,
                DEFAULT_RELEASE_SEC,
            ),
            hold_sec: clamp_with_fallback(
                self.hold_sec,
                MIN_HOLD_SEC,
                MAX_HOLD_SEC,
                DEFAULT_HOLD_SEC,
            ),
        }
    }

    /// Plateau (ducked) linear gain, `10^(amount_db/20)` on the
    /// sanitized amount — web `Math.pow(10, -amountDb/20)`
    /// (`live-ducking.ts:96`) for the positive-magnitude spelling.
    pub fn ducked_gain_linear(&self) -> f64 {
        10f64.powf(self.sanitize().amount_db / 20.0)
    }

    /// Gap-merge threshold in seconds: `max(hold, attack+release)`
    /// on sanitized fields (web `mergeGap`, `live-ducking.ts:84`).
    /// Dialogue spans separated by at most this merge into one
    /// extent, so the duck never releases and re-attacks between
    /// close triggers.
    pub fn merge_gap_sec(&self) -> f64 {
        let s = self.sanitize();
        nz(s.hold_sec.max(s.attack_sec + s.release_sec))
    }
}

/// Tolerant read of a clip's persisted web live-ducking config
/// (`clip.metadata.liveDucking`, T3085 L1; audit §2.3(1)/§4) —
/// the `getLiveDucking` + `normalizeLiveDucking` mirror
/// (`live-ducking.ts:29-45`): `None` when metadata is absent or
/// not a JSON object, when `liveDucking` is missing or not a JSON
/// object (null/string/number/array), or when `enabled` is the
/// JSON boolean `false` (web `enabled !== false`: a missing or
/// non-boolean `enabled` — e.g. the string `"false"` — is
/// *enabled*). Each numeric field falls back to its web default
/// when missing or not a JSON number, then clamps in stored
/// units (amount `1..=40` dB default 12, attack/release
/// `10..=3000` ms default 300, hold `0..=3000` ms default 200)
/// before converting to [`DuckingSettings`] seconds/signed dB.
/// Never fails: any malformed blob reads as the legacy no-live-duck
/// (`None`) path for the caller, never a duck.
pub fn live_ducking_settings(metadata: Option<&Value>) -> Option<DuckingSettings> {
    let metadata = metadata?.as_object()?;
    let live = metadata.get("liveDucking")?.as_object()?;
    if matches!(live.get("enabled"), Some(Value::Bool(false))) {
        return None;
    }
    let field = |key: &str| live.get(key).and_then(Value::as_f64);
    let amount_db = clamp_with_fallback(field("amountDb").unwrap_or(12.0), 1.0, 40.0, 12.0);
    let attack_ms =
        clamp_with_fallback(field("attackMs").unwrap_or(300.0), 10.0, 3000.0, 300.0);
    let release_ms =
        clamp_with_fallback(field("releaseMs").unwrap_or(300.0), 10.0, 3000.0, 300.0);
    let hold_ms = clamp_with_fallback(field("holdMs").unwrap_or(200.0), 0.0, 3000.0, 200.0);
    Some(DuckingSettings::new(
        -amount_db,
        attack_ms / 1000.0,
        release_ms / 1000.0,
        hold_ms / 1000.0,
    ))
}

/// Drop spans with a non-finite bound or `end <= start` (web
/// sources require `duration > 0`, `live-ducking.ts:62`), sort
/// ascending by `(start, end)`.
fn sanitize_spans(spans: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let mut clean: Vec<(f64, f64)> = spans
        .iter()
        .filter(|(start, end)| start.is_finite() && end.is_finite() && end > start)
        .map(|(start, end)| (nz(*start), nz(*end)))
        .collect();
    clean.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
    clean
}

/// Drop extents with a non-finite bound/gain or `end <= start`,
/// clamp gains into `0..=4`, sort ascending by `(start, end)`.
/// Extents are *not* merged here — merging is
/// [`compute_ducking_extents`]' job; overlapping plateaus passed
/// straight to the lane builders combine by minimum gain (the
/// deepest duck wins, cf. web `mergeDuckingLanes`,
/// `essential-sound.ts:406-412`).
fn sanitize_extents(extents: &[DuckingExtent]) -> Vec<DuckingExtent> {
    let mut clean: Vec<DuckingExtent> = extents
        .iter()
        .filter(|(start, end, gain)| {
            start.is_finite() && end.is_finite() && gain.is_finite() && end > start
        })
        .map(|(start, end, gain)| {
            (nz(*start), nz(*end), nz(gain.clamp(0.0, MAX_LINEAR_GAIN)))
        })
        .collect();
    clean.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
    clean
}

/// Merge dialogue trigger spans (timeline-domain seconds) into
/// ducking extents `(plateau_start, plateau_end, gain_linear)` —
/// web `dialogueActivityFor` merging (`live-ducking.ts:75-92`)
/// without the clip-local clipping (that is
/// [`lane_points_for_clip`]'s job).
///
/// Spans are sanitized (see `sanitize_spans`), sorted, and merged
/// while `next.start - last.end <= max(hold, attack+release)`
/// (sanitized settings): overlapping spans therefore always
/// merge, and with one settings gain the merged plateau carries
/// that single ducked gain — the deepest (only) duck. Empty or
/// all-invalid input yields no extents.
pub fn compute_ducking_extents(
    trigger_spans: &[(f64, f64)],
    settings: &DuckingSettings,
) -> Vec<DuckingExtent> {
    let sanitized = settings.sanitize();
    let gain = sanitized.ducked_gain_linear();
    let merge_gap = sanitized.merge_gap_sec();
    let spans = sanitize_spans(trigger_spans);
    let mut out: Vec<DuckingExtent> = Vec::with_capacity(spans.len());
    for (start, end) in spans {
        if let Some(last) = out.last_mut() {
            if start - last.1 <= merge_gap {
                if end > last.1 {
                    last.1 = end;
                }
                continue;
            }
        }
        out.push((start, end, gain));
    }
    out
}

/// The piecewise-linear ducking envelope (rest `1.0`) at a
/// timeline-domain time, for already-merged or raw extents —
/// web `duckingEnvelope` sampled (`live-ducking.ts:95-107`):
/// per extent, ramp `1 -> gain` over `[start-attack, start]`,
/// plateau `gain` over `[start, end]`, ramp `gain -> 1` over
/// `[end, end+release]`, rest `1.0` elsewhere. Overlapping
/// extents combine by minimum (deepest duck). A non-finite query
/// time or settings sanitize to rest/defaults. This raw envelope
/// has no clip context; the lane builders apply web's
/// plateau-overlap filter before sampling it (see module docs).
pub fn ducking_envelope_value_at(
    extents: &[DuckingExtent],
    settings: &DuckingSettings,
    timeline_time: f64,
) -> f64 {
    if !timeline_time.is_finite() {
        return REST_GAIN;
    }
    let sanitized = settings.sanitize();
    let clean = sanitize_extents(extents);
    let mut value = REST_GAIN;
    for (start, end, gain) in clean {
        let ev = if timeline_time <= start - sanitized.attack_sec {
            REST_GAIN
        } else if timeline_time < start {
            let frac =
                (timeline_time - (start - sanitized.attack_sec)) / sanitized.attack_sec;
            REST_GAIN + (gain - REST_GAIN) * frac
        } else if timeline_time <= end {
            gain
        } else if timeline_time < end + sanitized.release_sec {
            let frac = (timeline_time - end) / sanitized.release_sec;
            gain + (REST_GAIN - gain) * frac
        } else {
            REST_GAIN
        };
        if ev < value {
            value = ev;
        }
    }
    nz(value.clamp(0.0, MAX_LINEAR_GAIN))
}

/// Sanitized clip window: non-finite `clip_start` reads as `0`,
/// non-finite/non-positive `clip_duration` as `0` (degenerate —
/// lanes collapse to the single local-`0` anchor).
fn sanitized_clip_window(clip_start: f64, clip_duration: f64) -> (f64, f64) {
    let start = if clip_start.is_finite() {
        nz(clip_start)
    } else {
        0.0
    };
    let duration = if clip_duration.is_finite() && clip_duration > 0.0 {
        nz(clip_duration)
    } else {
        0.0
    };
    (start, duration)
}

/// Whether one extent's *plateau* overlaps the clip window
/// `[clip_start, clip_start + clip_duration)`: strict at both
/// edges, so a plateau merely touching a clip edge
/// (`end == clip_start` or `start == clip_end`) does not overlap
/// (web's filter, `live-ducking.ts:137-139`).
fn plateau_overlaps_window(start: f64, end: f64, clip_start: f64, clip_end: f64) -> bool {
    end > clip_start && start < clip_end
}

/// Extents whose *plateau* overlaps `[clip_start, clip_start +
/// clip_duration]` — web's filter in `applyLiveDuckingToLane`
/// (`live-ducking.ts:137-139`). A degenerate (zero) duration
/// overlaps nothing.
fn overlapping_extents(
    clean: &[DuckingExtent],
    clip_start: f64,
    clip_duration: f64,
) -> Vec<DuckingExtent> {
    if clip_duration <= 0.0 {
        return Vec::new();
    }
    let clip_end = clip_start + clip_duration;
    clean
        .iter()
        .copied()
        .filter(|(start, end, _)| plateau_overlaps_window(*start, *end, clip_start, clip_end))
        .collect()
}

/// Whether any extent's *plateau* overlaps the clip window
/// `[clip_start, clip_start + clip_duration)` (T3085 L1 gate;
/// audit §2.3(3)/§4) — the read-time synthesis gate: no plateau
/// overlap (including ramp-only reach, or a plateau touching a
/// clip edge exactly) means the stored lane is returned
/// untouched, byte-identical to the no-live-ducking path. Input
/// extents are sanitized (invalid extents dropped); a
/// non-finite/non-positive window overlaps nothing.
pub fn has_plateau_overlap(
    extents: &[DuckingExtent],
    clip_start: f64,
    clip_duration: f64,
) -> bool {
    if !clip_start.is_finite() || !clip_duration.is_finite() || clip_duration <= 0.0 {
        return false;
    }
    let clip_end = clip_start + clip_duration;
    sanitize_extents(extents)
        .iter()
        .any(|(start, end, _)| plateau_overlaps_window(*start, *end, clip_start, clip_end))
}

/// Envelope breakpoint times (timeline domain) for extents:
/// `start-attack`, `start`, `end`, `end+release` per extent
/// (web `duckingEnvelope` point times, `live-ducking.ts:101-104`).
fn envelope_breakpoint_times(
    extents: &[DuckingExtent],
    settings: &DuckingSettings,
) -> Vec<f64> {
    let sanitized = settings.sanitize();
    let mut times = Vec::with_capacity(extents.len() * 4);
    for (start, end, _) in extents {
        times.push(start - sanitized.attack_sec);
        times.push(*start);
        times.push(*end);
        times.push(end + sanitized.release_sec);
    }
    times
}

/// Sort ascending and drop exact duplicate times (`-0.0` already
/// normalized by callers).
fn sorted_unique_times(mut times: Vec<f64>) -> Vec<f64> {
    times.sort_by(|a, b| a.total_cmp(b));
    times.dedup();
    times
}

/// Automation-lane points `(clip_local_sec, gain)` for the duck
/// envelope over one clip — rest `1.0`, ducked plateau at the
/// extents' gain, linear ramps at the boundaries (web
/// `duckingEnvelope` + the boundary sampling of
/// `applyLiveDuckingToLane`, `live-ducking.ts:95-107,145-154`).
///
/// `extents` are timeline-domain plateau extents (from
/// [`compute_ducking_extents`]); `clip_start`/`clip_duration` are
/// the target clip's timeline window, so output times are
/// clip-local post-speed seconds (see the module docs). Points
/// include the boundary anchors at local `0` and `duration`
/// sampled through the envelope — a clip starting mid-plateau
/// anchors at the ducked gain, one starting mid-ramp anchors at
/// the interpolated gain — plus every envelope breakpoint
/// strictly inside the clip. Extents whose plateau does not
/// overlap the clip contribute nothing (web filter, see module
/// docs). No overlapping extents yields the flat rest lane
/// `[(0, 1.0), (duration, 1.0)]`.
///
/// These points are the duck *envelope* (rest 1.0). Written
/// directly to `Clip.automation.volume` they would *replace* the
/// clip volume factor in the extractor, so the app must multiply
/// them into the base lane/volume first — see
/// [`apply_ducking_to_lane`].
pub fn lane_points_for_clip(
    extents: &[DuckingExtent],
    clip_start: f64,
    clip_duration: f64,
    settings: &DuckingSettings,
) -> Vec<(f64, f64)> {
    let (start, duration) = sanitized_clip_window(clip_start, clip_duration);
    let clean = sanitize_extents(extents);
    let overlapping = overlapping_extents(&clean, start, duration);
    let mut times = vec![0.0, nz(duration)];
    for t in envelope_breakpoint_times(&overlapping, settings) {
        let local = t - start;
        if local > 0.0 && local < duration {
            times.push(nz(local));
        }
    }
    let times = sorted_unique_times(times);
    times
        .iter()
        .map(|local| {
            (
                nz(*local),
                ducking_envelope_value_at(&overlapping, settings, start + local),
            )
        })
        .collect()
}

/// Convenience composition: trigger spans -> [`compute_ducking_extents`]
/// -> [`lane_points_for_clip`]. The first step's extents are the
/// natural gate for the caller: no extents means no dialogue
/// under the clip and no lane should be written.
pub fn ducking_lane_for_clip(
    trigger_spans: &[(f64, f64)],
    clip_start: f64,
    clip_duration: f64,
    settings: &DuckingSettings,
) -> Vec<(f64, f64)> {
    let extents = compute_ducking_extents(trigger_spans, settings);
    lane_points_for_clip(&extents, clip_start, clip_duration, settings)
}

/// Extractor anchor epsilon: a stored lane whose first point is
/// more than this past local `0` gets a synthetic `(0, base)`
/// anchor (`audio_mixdown.rs:536,1800-1815`).
const BASE_ANCHOR_EPS_SEC: f64 = 0.001;

/// Sanitized effective base lane for [`apply_ducking_to_lane`]:
/// finite points with `time >= 0`, values clamped `0..=4`, sorted,
/// exact-duplicate times keep the last (the extractor sanitize
/// rule, `audio_mixdown.rs:558-588`), with the `(0, base_volume)`
/// anchor prepended when the first point is over
/// [`BASE_ANCHOR_EPS_SEC`] in (or the lane is empty). Mirrors web's
/// implicit `(0, clipVolume)` lane start (`live-ducking.ts:143-144`)
/// modulo the documented `0`-point divergence.
fn effective_base_lane(points: &[(f64, f64)], base_volume: f64) -> Vec<(f64, f64)> {
    let base = clamp_linear_gain(base_volume);
    let mut clean: Vec<(f64, f64)> = points
        .iter()
        .filter(|(time, value)| time.is_finite() && *time >= 0.0 && value.is_finite())
        .map(|(time, value)| (nz(*time), nz(value.clamp(0.0, MAX_LINEAR_GAIN))))
        .collect();
    clean.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
    let mut out: Vec<(f64, f64)> = Vec::with_capacity(clean.len() + 1);
    for point in clean {
        if let Some(last) = out.last_mut() {
            if last.0 == point.0 {
                *last = point;
                continue;
            }
        }
        out.push(point);
    }
    if out.is_empty() {
        out.push((0.0, base));
    } else if out[0].0 > BASE_ANCHOR_EPS_SEC {
        out.insert(0, (0.0, base));
    }
    out
}

/// Sample a sanitized effective lane (non-empty, ascending):
/// linear between points, first/last value held outside.
fn sample_lane(points: &[(f64, f64)], time: f64) -> f64 {
    let Some(first) = points.first() else {
        return REST_GAIN;
    };
    let last = points[points.len() - 1];
    if time <= first.0 {
        return first.1;
    }
    if time >= last.0 {
        return last.1;
    }
    let upper = points.partition_point(|point| point.0 < time);
    let after = points[upper];
    let before = points[upper - 1];
    if time == after.0 {
        return after.1;
    }
    let span = after.0 - before.0;
    if span <= 0.0 {
        return after.1;
    }
    before.1 + (after.1 - before.1) * (time - before.0) / span
}

/// The clip volume lane with baked ducking multiplied in — the
/// points to write to `Clip.automation.volume`: web
/// `applyLiveDuckingToLane` (`live-ducking.ts:130-155`) over
/// precomputed extents. `base_lane` is the clip's existing
/// clip-local volume lane (empty when it has none); `base_volume`
/// is the scalar clip volume seeding local `0` when the base lane
/// starts late. Output times are the union of `0`, `duration`,
/// base-lane times and envelope breakpoints inside the clip;
/// values are `clamp(base * envelope, 0, 4)` sampled piecewise
/// linearly. Extents whose plateau does not overlap the clip
/// contribute nothing (web filter).
///
/// Unlike web, an empty result is never returned: with no
/// overlapping extent the output is the materialized base lane
/// (anchors included). Callers that only want to *add* a duck
/// gate on [`compute_ducking_extents`] being non-empty first.
pub fn apply_ducking_to_lane(
    base_lane: &[(f64, f64)],
    base_volume: f64,
    extents: &[DuckingExtent],
    clip_start: f64,
    clip_duration: f64,
    settings: &DuckingSettings,
) -> Vec<(f64, f64)> {
    let (start, duration) = sanitized_clip_window(clip_start, clip_duration);
    let base = effective_base_lane(base_lane, base_volume);
    let clean = sanitize_extents(extents);
    let overlapping = overlapping_extents(&clean, start, duration);
    let mut times = vec![0.0, nz(duration)];
    for (time, _) in &base {
        if *time >= 0.0 && *time <= duration {
            times.push(nz(*time));
        }
    }
    for t in envelope_breakpoint_times(&overlapping, settings) {
        let local = t - start;
        if local > 0.0 && local < duration {
            times.push(nz(local));
        }
    }
    let times = sorted_unique_times(times);
    times
        .iter()
        .map(|local| {
            let value = sample_lane(&base, *local)
                * ducking_envelope_value_at(&overlapping, settings, start + local);
            (nz(*local), clamp_linear_gain(value))
        })
        .collect()
}

/// Timeline-domain trigger spans `(start_time, start_time +
/// duration)` of the clips tagged dialogue on the Essential
/// Sound tag alone: `audio_type` exactly `"dialogue"` (web
/// `isAudioType` exact membership, `essential-sound.ts:61-62`;
/// the model spelling written by the inspector tag,
/// `inspector.rs:2349-2368`). Clips with a non-finite start or a
/// non-finite/non-positive duration are dropped. Sorted by
/// start. Read-only; track context (mute/hide/role/self/volume)
/// is [`dialogue_spans_from_tracks`]' job — this clip-only helper
/// deliberately applies no volume gate.
pub fn dialogue_spans(clips: &[model::Clip]) -> Vec<(f64, f64)> {
    let mut spans: Vec<(f64, f64)> = clips
        .iter()
        .filter(|clip| clip.audio_type.as_deref() == Some("dialogue"))
        .filter(|clip| {
            clip.start_time.is_finite()
                && clip.duration.is_finite()
                && clip.duration > 0.0
        })
        .filter_map(|clip| {
            let end = clip.start_time + clip.duration;
            if end.is_finite() && end > clip.start_time {
                Some((nz(clip.start_time), nz(end)))
            } else {
                None
            }
        })
        .collect();
    spans.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
    spans
}

/// Whether a clip *resolves* to dialogue: its own valid
/// Essential Sound tag wins, otherwise the parent track's role
/// (web `resolveAudioType` + `ROLE_TO_TYPE`,
/// `essential-sound.ts:54-73`). An invalid stored tag falls
/// through to the role, as web's `isAudioType` check does.
fn clip_resolves_to_dialogue(clip: &model::Clip, track: &model::Track) -> bool {
    if let Some(tag) = clip.audio_type.as_deref() {
        if matches!(tag, "dialogue" | "music" | "sfx" | "ambience") {
            return tag == "dialogue";
        }
    }
    track.role.as_deref() == Some("dialogue")
}

/// Timeline-domain dialogue trigger spans over whole tracks,
/// each with its source clip id — web `findDialogueSources`
/// (`live-ducking.ts:56-68`) with the source identity kept
/// (T3085 L1; audit §4): tracks that are muted, hidden, or
/// neither audio nor video are skipped, as are clips with
/// `volume <= 0` (or non-positive/non-finite duration/start).
/// Resolved type is the clip tag else track role (see
/// `clip_resolves_to_dialogue`). Sorted by `(start, end, id)`.
/// Read-only. Callers computing spans once per extraction filter
/// out their own target by source id (a live-ducked clip never
/// triggers itself; web excludes `other.id === clip.id`).
pub fn dialogue_span_sources(tracks: &[model::Track]) -> Vec<(f64, f64, String)> {
    let mut spans: Vec<(f64, f64, String)> = Vec::new();
    for track in tracks {
        if track.muted
            || track.hidden
            || !matches!(track.track_type, model::TrackType::Audio | model::TrackType::Video)
        {
            continue;
        }
        for clip in &track.clips {
            if clip.volume.is_nan() || clip.volume <= 0.0
                || !clip.duration.is_finite()
                || clip.duration <= 0.0
                || !clip.start_time.is_finite()
            {
                continue;
            }
            if !clip_resolves_to_dialogue(clip, track) {
                continue;
            }
            let end = clip.start_time + clip.duration;
            if end.is_finite() && end > clip.start_time {
                spans.push((nz(clip.start_time), nz(end), clip.id.clone()));
            }
        }
    }
    spans.sort_by(|a, b| {
        a.0.total_cmp(&b.0)
            .then_with(|| a.1.total_cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
    });
    spans
}

/// Timeline-domain dialogue trigger spans over whole tracks —
/// web `findDialogueSources` (`live-ducking.ts:56-68`): tracks
/// that are muted, hidden, or neither audio nor video are
/// skipped, as are clips with `volume <= 0` (or non-positive/
/// non-finite duration/start) and the clip whose id is
/// `exclude_clip_id` (the duck target never triggers itself).
/// Resolved type is the clip tag else track role (see
/// `clip_resolves_to_dialogue`). Sorted by start. Read-only.
/// Reimplemented on [`dialogue_span_sources`] (T3085 L1) so
/// once-per-extraction callers can filter by source id instead.
pub fn dialogue_spans_from_tracks(
    tracks: &[model::Track],
    exclude_clip_id: Option<&str>,
) -> Vec<(f64, f64)> {
    dialogue_span_sources(tracks)
        .into_iter()
        .filter(|(_, _, id)| exclude_clip_id != Some(id.as_str()))
        .map(|(start, end, _)| (start, end))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model;
    use serde_json::Value;
    use std::collections::BTreeMap;

    /// 12 dB ducked gain: `10^(-12/20)` (web test constant,
    /// `live-ducking.test.ts:29`).
    fn db12() -> f64 {
        10f64.powf(-12.0 / 20.0)
    }

    fn assert_close(actual: f64, expected: f64, what: &str) {
        assert!(
            (actual - expected).abs() < 1e-9,
            "{what}: actual {actual}, expected {expected}"
        );
    }

    fn assert_lane_eq(actual: &[(f64, f64)], expected: &[(f64, f64)]) {
        assert_eq!(
            actual.len(),
            expected.len(),
            "lane length: actual {actual:?}, expected {expected:?}"
        );
        for (a, e) in actual.iter().zip(expected.iter()) {
            assert_close(a.0, e.0, "lane time");
            assert_close(a.1, e.1, "lane value");
        }
    }

    fn assert_extents_eq(actual: &[DuckingExtent], expected: &[DuckingExtent]) {
        assert_eq!(
            actual.len(),
            expected.len(),
            "extents length: actual {actual:?}, expected {expected:?}"
        );
        for (a, e) in actual.iter().zip(expected.iter()) {
            assert_close(a.0, e.0, "extent start");
            assert_close(a.1, e.1, "extent end");
            assert_close(a.2, e.2, "extent gain");
        }
    }

    /// Piecewise-linear lane sampling (the web test's `gainAt`,
    /// `live-ducking.test.ts:48-57`).
    fn lane_value_at(lane: &[(f64, f64)], t: f64) -> f64 {
        for pair in lane.windows(2) {
            let (a_time, a_value) = pair[0];
            let (b_time, b_value) = pair[1];
            if t <= b_time {
                if b_time == a_time {
                    return b_value;
                }
                return a_value + (b_value - a_value) * (t - a_time) / (b_time - a_time);
            }
        }
        lane.last().map(|last| last.1).unwrap_or(REST_GAIN)
    }

    fn test_clip(
        id: &str,
        start_time: f64,
        duration: f64,
        audio_type: Option<&str>,
        volume: f64,
    ) -> model::Clip {
        model::Clip {
            id: id.to_string(),
            media_id: "media-1".to_string(),
            track_id: "track-1".to_string(),
            start_time,
            duration,
            in_point: 0.0,
            out_point: duration,
            effects: Vec::new(),
            audio_effects: Vec::new(),
            transform: model::Transform::default(),
            blend_mode: None,
            blend_opacity: None,
            color_grading: None,
            volume,
            surround_pan: None,
            channel_map: None,
            fade: None,
            automation: None,
            keyframes: Vec::new(),
            speed: None,
            reversed: None,
            smooth_slow_mo: None,
            time_interpolation: None,
            interpolation_quality: None,
            stabilization: None,
            emphasis_animation: None,
            chroma_key: None,
            object_removal: None,
            speed_keyframes: None,
            freeze_frames: None,
            pitch_correction: None,
            color_interpretation: None,
            ocio_input_space: None,
            audio_type: audio_type.map(str::to_string),
            audio_track_index: None,
            label: None,
            markers: None,
            metadata: None,
            group_id: None,
            extra: BTreeMap::default(),
        }
    }

    fn test_track(
        id: &str,
        track_type: model::TrackType,
        role: Option<&str>,
        clips: Vec<model::Clip>,
    ) -> model::Track {
        model::Track {
            id: id.to_string(),
            track_type,
            mode: None,
            role: role.map(str::to_string),
            name: id.to_string(),
            clips,
            transitions: Vec::new(),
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
            extra: BTreeMap::default(),
        }
    }

    #[test]
    fn single_extent_plateau_and_ramp_points() {
        // Web envelope for one interval (live-ducking.ts:95-107):
        // (start-attack, 1) -> (start, ducked) -> (end, ducked)
        // -> (end+release, 1); audit B1's exact-points case.
        let settings = DuckingSettings {
            amount_db: -12.0,
            attack_sec: 1.0,
            release_sec: 2.0,
            hold_sec: 0.2,
        };
        let g = db12();
        let extents = compute_ducking_extents(&[(5.0, 9.0)], &settings);
        assert_extents_eq(&extents, &[(5.0, 9.0, g)]);

        let lane = lane_points_for_clip(&extents, 0.0, 20.0, &settings);
        assert_lane_eq(
            &lane,
            &[
                (0.0, 1.0),
                (4.0, 1.0),
                (5.0, g),
                (9.0, g),
                (11.0, 1.0),
                (20.0, 1.0),
            ],
        );
        // Mid-ramp values interpolate linearly (the extractor
        // interpolates between lane points the same way).
        assert_close(lane_value_at(&lane, 4.5), (1.0 + g) / 2.0, "attack midpoint");
        assert_close(lane_value_at(&lane, 7.0), g, "plateau");
        assert_close(lane_value_at(&lane, 10.0), (g + 1.0) / 2.0, "release midpoint");
        assert_close(
            ducking_envelope_value_at(&extents, &settings, 4.5),
            (1.0 + g) / 2.0,
            "envelope attack midpoint",
        );
    }

    #[test]
    fn overlapping_and_close_triggers_merge_at_max_duck() {
        let settings = DuckingSettings {
            amount_db: -12.0,
            attack_sec: 0.1,
            release_sec: 0.2,
            hold_sec: 0.1,
        };
        let g = db12();
        // Overlapping triggers merge into one plateau at the
        // (single-settings) deepest duck; unsorted input sorts.
        let extents =
            compute_ducking_extents(&[(11.0, 13.0), (5.0, 9.0), (8.0, 12.0)], &settings);
        assert_extents_eq(&extents, &[(5.0, 13.0, g)]);
        // Gap 0.2 <= max(hold 0.1, attack+release 0.3): merged,
        // the duck never releases between the triggers.
        let extents = compute_ducking_extents(&[(5.0, 7.0), (7.2, 9.0)], &settings);
        assert_extents_eq(&extents, &[(5.0, 9.0, g)]);
        // Gap 3.0 > merge gap: two extents, full release between.
        let extents = compute_ducking_extents(&[(5.0, 7.0), (10.0, 12.0)], &settings);
        assert_extents_eq(&extents, &[(5.0, 7.0, g), (10.0, 12.0, g)]);
        // Raw overlapping extents handed to the envelope combine
        // by minimum gain (deepest duck wins).
        let raw = [(5.0, 9.0, 0.5), (8.0, 12.0, 0.25)];
        assert_close(
            ducking_envelope_value_at(&raw, &settings, 8.5),
            0.25,
            "overlap min gain",
        );
    }

    #[test]
    fn no_triggers_flat_rest_lane() {
        let settings = DuckingSettings::default();
        assert!(compute_ducking_extents(&[], &settings).is_empty());
        // Invalid spans (zero/negative length, non-finite) drop.
        assert!(compute_ducking_extents(
            &[(5.0, 5.0), (9.0, 4.0), (f64::NAN, 7.0), (1.0, f64::INFINITY)],
            &settings,
        )
        .is_empty());
        assert_lane_eq(
            &lane_points_for_clip(&[], 0.0, 20.0, &settings),
            &[(0.0, 1.0), (20.0, 1.0)],
        );
        assert_lane_eq(
            &ducking_lane_for_clip(&[], 3.0, 7.5, &settings),
            &[(0.0, 1.0), (7.5, 1.0)],
        );
    }

    #[test]
    fn partially_covered_clip_anchors_through_envelope() {
        let settings = DuckingSettings {
            amount_db: -12.0,
            attack_sec: 1.0,
            release_sec: 1.0,
            hold_sec: 0.2,
        };
        let g = db12();
        // Clip starts mid-plateau (dialogue 5..15, clip 10..30):
        // local-0 anchor is the ducked gain, release ramp lands
        // at local 5..6.
        let extents = compute_ducking_extents(&[(5.0, 15.0)], &settings);
        assert_lane_eq(
            &lane_points_for_clip(&extents, 10.0, 20.0, &settings),
            &[(0.0, g), (5.0, g), (6.0, 1.0), (20.0, 1.0)],
        );
        // Clip starts mid-attack-ramp (ramp 8..10, clip at 9):
        // local-0 anchor is the interpolated midpoint.
        let extents = compute_ducking_extents(&[(10.0, 20.0)], &settings);
        let settings2 = DuckingSettings { attack_sec: 2.0, ..settings };
        let lane = lane_points_for_clip(&extents, 9.0, 20.0, &settings2);
        assert_lane_eq(
            &lane,
            &[
                (0.0, (1.0 + g) / 2.0),
                (1.0, g),
                (11.0, g),
                (12.0, 1.0),
                (20.0, 1.0),
            ],
        );
        // Clip ends mid-plateau (dialogue 5..25, clip 0..10):
        // duration anchor stays ducked; no release point inside.
        let extents = compute_ducking_extents(&[(5.0, 25.0)], &settings);
        assert_lane_eq(
            &lane_points_for_clip(&extents, 0.0, 10.0, &settings),
            &[(0.0, 1.0), (4.0, 1.0), (5.0, g), (10.0, g)],
        );
    }

    #[test]
    fn ramp_only_overlap_outside_plateau_is_flat_web_filter() {
        // Web applyLiveDuckingToLane filters to plateau-overlapping
        // intervals (live-ducking.ts:137-139): dialogue 2..4 with a
        // 2 s release tail reaching into a clip starting at 5
        // (tail covers local 0..1) contributes nothing.
        let settings = DuckingSettings {
            amount_db: -12.0,
            attack_sec: 1.0,
            release_sec: 2.0,
            hold_sec: 0.2,
        };
        let extents = compute_ducking_extents(&[(2.0, 4.0)], &settings);
        assert_lane_eq(
            &lane_points_for_clip(&extents, 5.0, 10.0, &settings),
            &[(0.0, 1.0), (10.0, 1.0)],
        );
        // Symmetric attack side: dialogue starts at 16, clip ends
        // at 15 (attack ramp 15..16 only touches the end anchor).
        let extents = compute_ducking_extents(&[(16.0, 20.0)], &settings);
        assert_lane_eq(
            &lane_points_for_clip(&extents, 5.0, 10.0, &settings),
            &[(0.0, 1.0), (10.0, 1.0)],
        );
    }

    #[test]
    fn settings_sanitize_web_clamps_and_fallbacks() {
        let default = DuckingSettings::default();
        assert_close(default.amount_db, -12.0, "default amount");
        assert_close(default.attack_sec, 0.3, "default attack");
        assert_close(default.release_sec, 0.3, "default release");
        assert_close(default.hold_sec, 0.2, "default hold");
        assert_close(default.ducked_gain_linear(), db12(), "default gain");

        let s = DuckingSettings {
            amount_db: -999.0,
            attack_sec: -4.0,
            release_sec: 999.0,
            hold_sec: -1.0,
        }
        .sanitize();
        assert_close(s.amount_db, -40.0, "amount floor");
        assert_close(s.attack_sec, 0.01, "attack floor");
        assert_close(s.release_sec, 3.0, "release ceiling");
        assert_close(s.hold_sec, 0.0, "hold floor keeps 0");

        // Web positive-magnitude spelling negates; magnitude 0
        // clamps to 1 dB (live-ducking.ts:33), never to fallback.
        let s = DuckingSettings::new(12.0, 0.3, 0.3, 0.2);
        assert_close(s.amount_db, -12.0, "positive magnitude negates");
        let s = DuckingSettings::new(0.0, 0.3, 0.3, 0.2);
        assert_close(s.amount_db, -1.0, "zero magnitude clamps to -1 dB");
        assert_close(s.ducked_gain_linear(), 10f64.powf(-1.0 / 20.0), "1 dB gain");

        // Non-finite falls back per-field to the web defaults.
        let s = DuckingSettings {
            amount_db: f64::NAN,
            attack_sec: f64::INFINITY,
            release_sec: f64::NEG_INFINITY,
            hold_sec: f64::NAN,
        }
        .sanitize();
        assert_eq!(s, DuckingSettings::default());

        // Merge gap: max(hold, attack+release) on sanitized fields.
        let s = DuckingSettings {
            amount_db: -12.0,
            attack_sec: 0.1,
            release_sec: 0.2,
            hold_sec: 0.5,
        };
        assert_close(s.merge_gap_sec(), 0.5, "hold dominates merge gap");
        let s = DuckingSettings { hold_sec: 0.05, ..s };
        assert_close(s.merge_gap_sec(), 0.3, "attack+release dominates");
    }

    #[test]
    fn lane_local_domain_mapping() {
        // Timeline extent 103..105 over a clip at timeline 100
        // with duration 10 maps to local plateau 3..5 — clip-local
        // post-speed seconds, no `start_time` offset in values.
        let settings = DuckingSettings {
            amount_db: -12.0,
            attack_sec: 1.0,
            release_sec: 1.0,
            hold_sec: 0.2,
        };
        let g = db12();
        let lane = ducking_lane_for_clip(&[(103.0, 105.0)], 100.0, 10.0, &settings);
        assert_lane_eq(
            &lane,
            &[
                (0.0, 1.0),
                (2.0, 1.0),
                (3.0, g),
                (5.0, g),
                (6.0, 1.0),
                (10.0, 1.0),
            ],
        );
    }

    #[test]
    fn dialogue_spans_tag_filter() {
        let clips = vec![
            test_clip("d2", 8.0, 2.0, Some("dialogue"), 1.0),
            test_clip("m1", 5.0, 2.0, Some("music"), 1.0),
            test_clip("d1", 2.0, 3.0, Some("dialogue"), 1.0),
            test_clip("u1", 1.0, 1.0, None, 1.0),
            // Exact spelling only (web isAudioType): no case folding.
            test_clip("c1", 20.0, 1.0, Some("Dialogue"), 1.0),
            // Zero-duration and non-finite spans drop.
            test_clip("d0", 30.0, 0.0, Some("dialogue"), 1.0),
            test_clip("dn", f64::NAN, 1.0, Some("dialogue"), 1.0),
        ];
        assert_eq!(dialogue_spans(&clips), vec![(2.0, 5.0), (8.0, 10.0)]);
        assert!(dialogue_spans(&[]).is_empty());
    }

    #[test]
    fn dialogue_spans_from_tracks_web_source_rules() {
        let mut muted = test_track(
            "muted",
            model::TrackType::Audio,
            Some("dialogue"),
            vec![test_clip("dm", 100.0, 5.0, None, 1.0)],
        );
        muted.muted = true;
        let mut hidden = test_track(
            "hidden",
            model::TrackType::Video,
            Some("dialogue"),
            vec![test_clip("dh", 100.0, 5.0, None, 1.0)],
        );
        hidden.hidden = true;
        let tracks = vec![
            // Role-inferred dialogue (untagged on a dialogue-role
            // audio track) triggers.
            test_track(
                "dlg-role",
                model::TrackType::Audio,
                Some("dialogue"),
                vec![
                    test_clip("d-role", 2.0, 3.0, None, 1.0),
                    // Tag wins over role: music-tagged on a dialogue
                    // track does not trigger.
                    test_clip("d-music-tag", 30.0, 2.0, Some("music"), 1.0),
                    // Volume-0 clip does not trigger (web gate).
                    test_clip("d-silent", 40.0, 2.0, None, 0.0),
                ],
            ),
            // Tag-inferred dialogue on a general video track triggers.
            test_track(
                "general",
                model::TrackType::Video,
                Some("general"),
                vec![test_clip("d-tag", 8.0, 2.0, Some("dialogue"), 1.0)],
            ),
            muted,
            hidden,
            // Neither audio nor video track type never triggers.
            test_track(
                "text",
                model::TrackType::Text,
                Some("dialogue"),
                vec![test_clip("d-text", 100.0, 5.0, Some("dialogue"), 1.0)],
            ),
        ];
        assert_eq!(
            dialogue_spans_from_tracks(&tracks, None),
            vec![(2.0, 5.0), (8.0, 10.0)]
        );
        // The duck target itself never triggers its own duck.
        assert_eq!(
            dialogue_spans_from_tracks(&tracks, Some("d-role")),
            vec![(8.0, 10.0)]
        );
    }

    #[test]
    fn apply_multiplies_existing_lane_and_scalar_volume() {
        // Mirrors the web multiply test (live-ducking.ts:130-155,
        // live-ducking.test.ts:124-133): base lane (0,1)->(20,2),
        // dialogue 10..12, 12 dB, attack 0.1, release 0.2.
        let settings = DuckingSettings {
            amount_db: -12.0,
            attack_sec: 0.1,
            release_sec: 0.2,
            hold_sec: 0.1,
        };
        let g = db12();
        let extents = compute_ducking_extents(&[(10.0, 12.0)], &settings);
        let lane = apply_ducking_to_lane(
            &[(0.0, 1.0), (20.0, 2.0)],
            1.0,
            &extents,
            0.0,
            20.0,
            &settings,
        );
        assert_close(lane_value_at(&lane, 5.0), 1.25, "base lane untouched");
        assert_close(lane_value_at(&lane, 9.9), 1.495, "attack start holds base");
        assert_close(lane_value_at(&lane, 10.0), 1.5 * g, "plateau start");
        assert_close(lane_value_at(&lane, 11.0), 1.55 * g, "plateau mid");
        assert_close(lane_value_at(&lane, 12.2), 1.61, "release end restores base");
        assert_close(lane_value_at(&lane, 20.0), 2.0, "lane end");
        assert_close(lane.first().map(|p| p.0).unwrap_or(-1.0), 0.0, "anchor 0");
        assert_close(lane.last().map(|p| p.0).unwrap_or(-1.0), 20.0, "anchor end");

        // No stored lane: clip volume seeds the lane (0.5 rest,
        // 0.5*g plateau) — the scalar the app writes back.
        let lane = apply_ducking_to_lane(&[], 0.5, &extents, 0.0, 20.0, &settings);
        assert_lane_eq(
            &lane,
            &[
                (0.0, 0.5),
                (9.9, 0.5),
                (10.0, 0.5 * g),
                (12.0, 0.5 * g),
                (12.2, 0.5),
                (20.0, 0.5),
            ],
        );
    }

    #[test]
    fn live_ducking_settings_parser_table() {
        // Absent/non-object metadata and missing/non-object
        // `liveDucking` are disabled (None) — never a duck and
        // never an error (audit §2.3(1)).
        assert_eq!(live_ducking_settings(None), None);
        let defaults = DuckingSettings::new(-12.0, 0.3, 0.3, 0.2);
        let cases: Vec<(Value, Option<DuckingSettings>)> = vec![
            (serde_json::json!("plain"), None),
            (serde_json::json!(42), None),
            (serde_json::json!([]), None),
            (serde_json::json!(null), None),
            (serde_json::json!({}), None),
            (serde_json::json!({"liveDucking": null}), None),
            (serde_json::json!({"liveDucking": "x"}), None),
            (serde_json::json!({"liveDucking": 42}), None),
            (serde_json::json!({"liveDucking": []}), None),
            (
                serde_json::json!({"liveDucking": {"enabled": false}}),
                None,
            ),
            // Web `enabled !== false`: missing or non-boolean
            // `enabled` (even the string "false") is enabled.
            (
                serde_json::json!({"liveDucking": {}}),
                Some(defaults),
            ),
            (
                serde_json::json!({"liveDucking": {"enabled": "false"}}),
                Some(defaults),
            ),
            (
                serde_json::json!({"liveDucking": {"enabled": 0}}),
                Some(defaults),
            ),
            // Per-field missing/non-number falls back to the web
            // default for that field only.
            (
                serde_json::json!({"liveDucking": {"amountDb": 6}}),
                Some(DuckingSettings::new(-6.0, 0.3, 0.3, 0.2)),
            ),
            (
                serde_json::json!({"liveDucking": {
                    "amountDb": "20", "attackMs": null,
                    "releaseMs": true, "holdMs": "200"
                }}),
                Some(defaults),
            ),
            // Full config: ms convert to seconds, extra keys ignored.
            (
                serde_json::json!({"liveDucking": {
                    "enabled": true, "amountDb": 20, "attackMs": 100,
                    "releaseMs": 500, "holdMs": 0, "extra": 123
                }}),
                Some(DuckingSettings::new(-20.0, 0.1, 0.5, 0.0)),
            ),
        ];
        for (metadata, expected) in &cases {
            assert_eq!(
                live_ducking_settings(Some(metadata)),
                *expected,
                "metadata {metadata}"
            );
        }
        // Stored-unit clamps (web normalizeLiveDucking): amount
        // 0 clamps up to a 1 dB duck, 999 clamps to 40 dB, and a
        // negative magnitude clamps to the 1 dB floor — it is not
        // abs-read. Attack/release floor at 10 ms, ceiling 3000 ms;
        // hold floors at 0 ms.
        let parse = |value: Value| live_ducking_settings(Some(&value));
        assert_eq!(
            parse(serde_json::json!({"liveDucking": {"amountDb": 0}})),
            Some(DuckingSettings::new(-1.0, 0.3, 0.3, 0.2))
        );
        assert_eq!(
            parse(serde_json::json!({"liveDucking": {"amountDb": 999}})),
            Some(DuckingSettings::new(-40.0, 0.3, 0.3, 0.2))
        );
        assert_eq!(
            parse(serde_json::json!({"liveDucking": {"amountDb": -12}})),
            Some(DuckingSettings::new(-1.0, 0.3, 0.3, 0.2))
        );
        assert_eq!(
            parse(serde_json::json!({"liveDucking": {"attackMs": 1, "releaseMs": 0}})),
            Some(DuckingSettings::new(-12.0, 0.01, 0.01, 0.2))
        );
        assert_eq!(
            parse(serde_json::json!({"liveDucking": {
                "attackMs": 99999, "releaseMs": 99999, "holdMs": 99999
            }})),
            Some(DuckingSettings::new(-12.0, 3.0, 3.0, 3.0))
        );
        assert_eq!(
            parse(serde_json::json!({"liveDucking": {"holdMs": -5}})),
            Some(DuckingSettings::new(-12.0, 0.3, 0.3, 0.0))
        );
    }

    #[test]
    fn has_plateau_overlap_gate_edges_and_ramps() {
        let extents = [(5.0, 9.0, db12())];
        assert!(has_plateau_overlap(&extents, 0.0, 20.0));
        // Clip starting mid-plateau overlaps.
        assert!(has_plateau_overlap(&extents, 8.0, 20.0));
        // Plateau touching a clip edge exactly does not overlap.
        assert!(!has_plateau_overlap(&extents, 9.0, 10.0));
        assert!(!has_plateau_overlap(&extents, 0.0, 5.0));
        // Ramp-only reach (release tail into the clip) is not a
        // plateau overlap.
        assert!(!has_plateau_overlap(&[(2.0, 4.0, db12())], 5.0, 10.0));
        // Degenerate/non-finite windows and empty extents never gate on.
        assert!(!has_plateau_overlap(&extents, 0.0, 0.0));
        assert!(!has_plateau_overlap(&[], 0.0, 20.0));
        assert!(!has_plateau_overlap(&extents, f64::NAN, 20.0));
    }

    #[test]
    fn dialogue_span_sources_carry_ids_and_exclude_self() {
        let tracks = vec![
            test_track(
                "dlg-role",
                model::TrackType::Audio,
                Some("dialogue"),
                vec![
                    test_clip("d-role", 2.0, 3.0, None, 1.0),
                    // Tag wins over role: music-tagged does not trigger.
                    test_clip("d-music-tag", 30.0, 2.0, Some("music"), 1.0),
                    // Volume-0 clip does not trigger (web gate).
                    test_clip("d-silent", 40.0, 2.0, None, 0.0),
                ],
            ),
            test_track(
                "general",
                model::TrackType::Video,
                Some("general"),
                vec![test_clip("d-tag", 8.0, 2.0, Some("dialogue"), 1.0)],
            ),
        ];
        assert_eq!(
            dialogue_span_sources(&tracks),
            vec![
                (2.0, 5.0, "d-role".to_string()),
                (8.0, 10.0, "d-tag".to_string()),
            ]
        );
        // Filtering sources by target id (the once-per-extraction
        // path) reproduces dialogue_spans_from_tracks exactly,
        // including self-exclusion.
        for excluded in [None, Some("d-role"), Some("d-tag"), Some("absent")] {
            let filtered: Vec<(f64, f64)> = dialogue_span_sources(&tracks)
                .into_iter()
                .filter(|(_, _, id)| excluded != Some(id.as_str()))
                .map(|(start, end, _)| (start, end))
                .collect();
            assert_eq!(filtered, dialogue_spans_from_tracks(&tracks, excluded));
        }
    }

    #[test]
    fn live_ducking_parser_drives_multiply_golden() {
        // Parser -> extents -> gate -> stored-lane multiply, the
        // T2836 fixture shape (stored lane (0,1)->(20,2)) under
        // the canonical defaults dialogue span 5..9.
        let metadata = serde_json::json!({"liveDucking": {
            "enabled": true, "amountDb": 12, "attackMs": 300,
            "releaseMs": 300, "holdMs": 200
        }});
        let settings =
            live_ducking_settings(Some(&metadata)).expect("live config parses");
        let g = db12();
        let extents = compute_ducking_extents(&[(5.0, 9.0)], &settings);
        assert!(has_plateau_overlap(&extents, 0.0, 20.0));
        let lane = apply_ducking_to_lane(
            &[(0.0, 1.0), (20.0, 2.0)],
            1.0,
            &extents,
            0.0,
            20.0,
            &settings,
        );
        assert_lane_eq(
            &lane,
            &[
                (0.0, 1.0),
                (4.7, 1.235),
                (5.0, 1.25 * g),
                (9.0, 1.45 * g),
                (9.3, 1.465),
                (20.0, 2.0),
            ],
        );
    }
}
