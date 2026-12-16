//! Timeline audio mixdown builder (P0, pure): turn a slice of
//! [`MixdownClip`]s placed on a timeline into the exact ffmpeg argv that
//! renders them into one stereo WAV at 48 kHz.
//!
//! Each clip becomes one `-filter_complex` segment
//! `[i:a]atrim=...,asetpts=PTS-STARTPTS[,atempo-chain],volume=G,pan=stereo|...[,afade...][,track-fx-chain],adelay=ms|ms[a{i}]`;
//! (a clip carrying a track or clip pan-automation lane is instead
//! split at the union of its lane boundaries via `asplit` into one
//! such segment per sub-segment, each with its own constant pan —
//! see [`MixdownClip::automation_pan`] /
//! [`MixdownClip::clip_automation_pan`]; a clip carrying a track
//! and/or clip volume-automation lane swaps the flat `volume=G` for
//! a smooth `volume='...':eval=frame` piecewise-linear expression
//! — see [`MixdownClip::automation_volume`] /
//! [`MixdownClip::clip_automation_volume`]);
//! the segments are mixed with
//! `amix=inputs=N:duration=longest:normalize=0` (no automatic level
//! normalisation), followed by the plan-level master rack FX chain
//! when present (see [`MixdownClip::master_fx_chain`]), brick-wall
//! limited with `alimiter=limit=0.99`, padded
//! and trimmed to the furthest timeline end (`apad,atrim=end=<max>`) and
//! resampled to 48000 Hz into the `[aout]` label, which is mapped to a
//! `pcm_s16le` WAV (`-f wav`).
//!
//! Integrator note: the builder and extractor in this module are pure
//! (no filesystem, process, or environment access);
//! [`run_mixdown_stage`] is the spawning counterpart for callers that
//! already hold an explicit ffmpeg path; its additive observed sibling
//! [`run_mixdown_stage_observed`] adds per-stage progress + cancellation
//! (EXPORT-RUNNER-INTEGRATION-SPEC §6/§7) via the shared
//! `crate::export::spawn_with_progress` mechanics. Wiring that goes through the
//! export queue can instead spawn the argv via
//! [`crate::export::ffmpeg_program`] + [`crate::export::assembled_command`],
//! verify the result with [`crate::export::check_output_file`], then feed
//! the mixdown WAV to the export as its `wav_path`
//! ([`crate::export::build_ffmpeg_args`]).
//!
//! Typed-model extraction (Phase 1b): [`mixdown_clips_from_project`] /
//! [`mixdown_clips_from_project_with_skipped`] snapshot a
//! [`model::Project`] into [`MixdownClip`]s with the web export's
//! audibility and gain rules (see their docs), ready for
//! [`build_timeline_mixdown_args`]. The preview counterpart
//! [`mixdown_clips_from_project_with_master_override`] substitutes a
//! caller-supplied master gain (preview: unity, applied live instead),
//! and [`mixdown_plan_hash`] fingerprints an extracted plan for
//! preview render dedupe. Per-track stem extraction
//! ([`mixdown_clips_for_track`] / [`stem_clips_by_track`], Migration
//! 3.10.6 PARTIAL) isolates one timeline track at a time,
//! [`stem_export_plan`] pairs each stem with its track-name-derived
//! file name, and the Broadcast Wave helpers ([`bwf_bext_chunk`] /
//! [`insert_bext_into_wav`]) build and splice the EBU `bext` chunk
//! into a finished WAV.
//!
//! Track and clip automation (Phase 2): the extractor reads
//! `Track.automation` volume/pan lanes (unless `automation_mode`
//! is `"off"`) onto [`MixdownClip::automation_volume`] /
//! [`MixdownClip::automation_pan`] and `Clip.automation`
//! volume/pan lanes onto [`MixdownClip::clip_automation_volume`] /
//! [`MixdownClip::clip_automation_pan`], and the builder renders
//! all four (smooth volume expressions; pan as a documented
//! constant-per-sub-segment step). A clip carrying a parseable
//! `metadata.liveDucking` config additionally gets the web
//! live-ducking overlay synthesized read-time onto its volume
//! lane (stored lane × dialogue-extent envelope from the
//! full/original tracks, T3085 L2 — see the extractor docs).
//! Web composition, mirrored
//! here: a clip lane is an *absolute* value on the clip's own
//! gain/pan node — it replaces the clip-volume / clip-pan base
//! there and then multiplies through the track node's lane
//! (see the field docs). Track lanes are in absolute timeline
//! seconds, so callers that rebase a clip's `timeline_start_sec`
//! (e.g. range trimming) must shift track lane point times by
//! the same delta; clip lanes are clip-local (see the
//! `clip_automation_*` field docs), so a pure rebase leaves them
//! unchanged, while a left-trim or retime of the clip must
//! rebase/scale the local times (neither transform lives in
//! this module).
//!
//! Rack FX chains (S1, T2887 audit): the extractor snapshots each
//! track rack's effects through the existing pure builder
//! (`crate::audio_rack::audio_fx_filter_chain` over
//! `crate::audio_rack::rack_view_from_model`) onto
//! [`MixdownClip::track_fx_chain`], spliced into that clip's segment
//! after trim/`atempo`/volume/pan/fades and before `adelay`; the
//! master rack's chain is duplicated onto every clip's
//! [`MixdownClip::master_fx_chain`] and spliced once after `amix`,
//! before the final brick-wall `alimiter`. Only the builder's six
//! mapped kinds (gain/EQ/compressor/limiter/gate/lowPass) sound;
//! the other sixteen kinds (and unknown kinds) contribute nothing,
//! exactly as documented on `audio_fx_filter_chain` — never faked.
//! Absent chains render byte-identically to the pre-rack builder.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::ducking;
use crate::model;

/// Sample rate of the mixdown WAV, in Hz.
pub const OUTPUT_SAMPLE_RATE_HZ: u32 = 48_000;

/// Minimum overall clip speed [`atempo_chain`] accepts (`0.25x`).
pub const MIN_SPEED: f64 = 0.25;
/// Maximum overall clip speed [`atempo_chain`] accepts (`4x`).
pub const MAX_SPEED: f64 = 4.0;

/// One automation-lane point: `(time_sec, value)` (see the
/// [`MixdownClip::automation_volume`] field docs for the domains).
pub type AutomationLanePoint = (f64, f64);

/// One automation lane snapshot: [`AutomationLanePoint`]s (see the
/// [`MixdownClip::automation_volume`] field docs for the domains).
pub type AutomationLane = Vec<AutomationLanePoint>;

/// One audio clip placed on the timeline, for [`build_timeline_mixdown_args`].
///
/// All times are seconds. `source_in_sec..source_out_sec` is the span of
/// source media to use; at `speed` it occupies
/// `(source_out_sec - source_in_sec) / speed` seconds of timeline,
/// starting at `timeline_start_sec`. `fade_in_sec` / `fade_out_sec` are
/// timeline-domain (post-speed) fade lengths. Invalid combinations are
/// rejected by [`build_timeline_mixdown_args`] with a named error (see
/// its docs); building one with a struct literal does not validate.
#[derive(Clone, Debug, PartialEq)]
pub struct MixdownClip {
    /// Source media path, passed to ffmpeg verbatim as one `-i` argv
    /// element (must be non-empty).
    pub source: PathBuf,
    /// First source second to use; finite and `>= 0`.
    pub source_in_sec: f64,
    /// End of the source span (exclusive); finite and strictly greater
    /// than `source_in_sec`.
    pub source_out_sec: f64,
    /// Timeline position of this clip's first sample, in seconds;
    /// finite and `>= 0`. Rendered as a per-clip `adelay`.
    pub timeline_start_sec: f64,
    /// Linear volume gain (`1.0` = unity); finite and `>= 0`.
    pub gain: f32,
    /// Stereo balance in `-1.0..=1.0`: `-1` hard left, `0` centre,
    /// `1` hard right. Out-of-range values are rejected, not clamped.
    pub pan: f32,
    /// Timeline-domain fade-in length in seconds; `0` = no fade.
    pub fade_in_sec: f64,
    /// Timeline-domain fade-out length in seconds; `0` = no fade.
    pub fade_out_sec: f64,
    /// Playback speed (`1.0` = realtime); finite, within
    /// [`MIN_SPEED`]..=[`MAX_SPEED`]. Rendered with an `atempo` chain
    /// (see [`atempo_chain`]) and shrinks the effective duration to
    /// `(source_out_sec - source_in_sec) / speed`.
    pub speed: f64,
    /// Optional track volume-automation lane snapshot (Phase 2):
    /// `(timeline_sec, absolute_linear_gain)` points in this
    /// clip's current timeline domain, values nominally
    /// `0.0..=4.0`. `None` (or `Some` of an empty/all-invalid lane
    /// after sanitization) renders exactly like a clip with no
    /// lane: the flat `gain` above, byte-identical. When present,
    /// `gain` is multiplied by the lane envelope sampled at each
    /// frame's timeline second (smooth piecewise-linear
    /// `volume='...':eval=frame`, ends held) instead of standing
    /// alone — so a caller folding the track fader into `gain`
    /// must *not* also carry it here, and the extractor (which
    /// carries the lane) correspondingly excludes the track rack
    /// fader from `gain`, storing the fader instead as a synthetic
    /// `(0.0, track_gain)` anchor point when the first real point
    /// is over 1ms in (the web realtime/offline schedule ramps
    /// from the rack value at timeline 0 to the first point;
    /// see the extractor docs). Hand-built lanes get the raw
    /// ends-held rule: before the first point the first value
    /// holds (supply your own `(0.0, base)` point for the web
    /// pre-first-point ramp). The builder sanitizes a copy
    /// (non-finite/negative times and non-finite values dropped,
    /// values clamped `0.0..=4.0`, sorted, points within 1ms
    /// collapsed keeping the last) rather than rejecting dirty
    /// points. Lane times must be shifted whenever
    /// `timeline_start_sec` is rebased by a caller.
    pub automation_volume: Option<AutomationLane>,
    /// Optional track pan-automation lane snapshot (Phase 2):
    /// `(timeline_sec, pan)` points, values nominally
    /// `-1.0..=1.0`, same timeline domain and sanitization as
    /// [`MixdownClip::automation_volume`] (clamped `-1.0..=1.0`).
    /// `None`/empty renders the flat `pan` above, byte-identical.
    /// When present the lane *replaces* `pan` (the builder ignores
    /// `pan` for the clip): the clip is split at every lane point
    /// strictly inside its timeline span (`asplit` + per-segment
    /// `atrim`), and each sub-segment renders a constant stereo
    /// balance sampled at the sub-segment midpoint — a documented
    /// step approximation of the web's smooth per-sample pan ramp
    /// (the ffmpeg `pan` filter's per-frame expression evaluation
    /// is not relied on). A lane with no interior point still
    /// replaces `pan` with a single constant (midpoint) segment.
    /// Fades on a split clip apply only to the first/last
    /// sub-segment, clamped to its length (see the builder docs).
    pub automation_pan: Option<AutomationLane>,
    /// Optional clip volume-automation lane snapshot:
    /// `(clip_local_sec, absolute_linear_gain)` points in
    /// *clip-local timeline-domain* seconds — `0.0` is the
    /// clip's first timeline second (`timeline_start_sec`),
    /// post-speed, the same domain the fades use; this is the
    /// web `Clip.automation.volume` domain (`clipOffset` in
    /// `audio-engine.ts` / `clip-volume-automation.ts`: points
    /// are compared against the seconds elapsed *inside* the
    /// clip, independent of `speed`, which only moves the
    /// source window). Values nominally `0.0..=4.0`.
    /// `None` (or `Some` of an empty/all-invalid lane after
    /// sanitization, exactly as for `automation_volume`)
    /// renders byte-identically to no lane. When present the
    /// lane *replaces the clip-volume factor* — in web it is
    /// scheduled as the absolute value of the clip's own gain
    /// node (`scheduleVolumeAutomationOnGain` with
    /// `baseVolume = clip.volume` seeding the pre-first-point
    /// ramp), so a caller folding `Clip.volume` into `gain`
    /// must *not* also carry it here, and the extractor (which
    /// carries the lane, anchored at `(0.0, clip_volume)` when
    /// the first point is over 1ms in) correspondingly excludes
    /// the clip factor from `gain`. The builder maps each point
    /// to absolute timeline seconds as
    /// `timeline_start_sec + local_sec` and multiplies the
    /// result through the track lane: the heard envelope is
    /// `gain * clip_lane(local) * track_lane(absolute)` (two
    /// gain nodes in series in web), rendered as the product of
    /// the two piecewise-linear expressions when both lanes
    /// vary (see the builder docs). Because the domain is
    /// local, a pure `timeline_start_sec` rebase needs no lane
    /// shift; a left-trim must subtract the trim from the local
    /// times (dropping points before the new start) and a
    /// retime must scale them — neither transform lives here.
    /// The extractor may fill this lane with a read-time
    /// synthesized live-ducking lane (see
    /// [`mixdown_clips_from_project_with_skipped`]) for clips
    /// carrying `metadata.liveDucking`; it obeys exactly these
    /// domain/replacement rules.
    pub clip_automation_volume: Option<AutomationLane>,
    /// Optional clip pan-automation lane snapshot:
    /// `(clip_local_sec, pan)` points, values nominally
    /// `-1.0..=1.0`, clip-local timeline domain and
    /// sanitization as `clip_automation_volume`. `None`/empty
    /// renders exactly like the track-lane/`pan` rules above,
    /// byte-identical. When present the lane *replaces the
    /// clip pan stage* — in web it is scheduled on the clip's
    /// own panner with the clip pan effect as the
    /// pre-first-point base (`schedulePanAutomationOnParam`
    /// with `basePan`), a node *before* the track panner, so
    /// the builder ignores the flat `pan` (which folds the
    /// track rack stage) for this stage, splits the clip at
    /// the union of clip-lane points (mapped to absolute as
    /// `timeline_start_sec + local_sec`) and track-lane
    /// interior points, and multiplies the two stages'
    /// per-channel gains per sub-segment when both lanes are
    /// present (constant per sub-segment, sampled at its
    /// midpoint, as for the track lane).
    pub clip_automation_pan: Option<AutomationLane>,
    /// Optional per-track rack FX filter-chain segment (S1, T2887
    /// audit): a pre-built ffmpeg chain fragment such as
    /// `"lowshelf=frequency=120:gain=3,equalizer=..."`, produced by
    /// `crate::audio_rack::audio_fx_filter_chain` from the track's
    /// `audio_rack` effects via
    /// `crate::audio_rack::rack_view_from_model` (the extractor
    /// fills it from `Track.audio_rack`; see
    /// [`mixdown_clips_from_project_with_skipped`]). Only the six
    /// kinds that builder maps (gain/EQ/compressor/limiter/gate/
    /// lowPass) ever appear; unmappable and bypassed slots are
    /// already absent from the string. `None` (or `Some` of an
    /// empty/whitespace-only string, which the builder treats as
    /// absent) renders byte-identically to a clip with no rack.
    /// When present the builder splices it into the clip's segment
    /// after `volume`/`pan`/fades and before `adelay` — the
    /// track-rack stage at the end of the clip processing chain —
    /// on *every* pan-split sub-segment (dynamics stages such as
    /// `acompressor`/`agate` therefore restart per sub-segment, the
    /// same documented step behaviour as the pan split itself).
    /// Hand-built values must stay inside the segment charset
    /// (ASCII alphanumerics plus `_ = : , . - +`); anything else
    /// (whitespace inside the chain, `;`, brackets, quotes — graph
    /// injection characters) is rejected by name rather than
    /// spliced into the graph.
    pub track_fx_chain: Option<String>,
    /// Optional plan-level master rack FX filter-chain segment
    /// (S1, T2887 audit): same builder/charset rules as
    /// [`MixdownClip::track_fx_chain`], but for the master rack
    /// (`Timeline.master_audio_rack`). The master stage is a
    /// single post-`amix` insert, so the extractor duplicates the
    /// *same* string onto every extracted clip and the builder
    /// requires that uniformity: it splices the chain once, after
    /// `amix` and before the final brick-wall
    /// `alimiter=limit=0.99`, and rejects a plan whose clips
    /// disagree (`clip {i}: master_fx_chain must match clip 0`).
    /// Hand-built plans must therefore set the same value (or
    /// `None`) on every clip. `None`/empty renders byte-identically
    /// to no master rack. The preview extractor
    /// ([`mixdown_clips_from_project_with_master_override`])
    /// replaces only the master *gain* factor: this chain is still
    /// carried and baked into the preview render (the live
    /// callback applies only the scalar master gain), so master
    /// FX changes force a re-render via [`mixdown_plan_hash`]
    /// while master fader moves still do not.
    pub master_fx_chain: Option<String>,
}

impl Default for MixdownClip {
    /// Empty source, zero-length span at timeline 0, unity gain,
    /// centred, no fades, realtime speed. A neutral base for
    /// `..Default::default()` struct literals; still not a valid clip
    /// until `source`/`source_out_sec` are set (validation happens in
    /// [`build_timeline_mixdown_args`]).
    fn default() -> Self {
        Self {
            source: PathBuf::new(),
            source_in_sec: 0.0,
            source_out_sec: 0.0,
            timeline_start_sec: 0.0,
            gain: 1.0,
            pan: 0.0,
            fade_in_sec: 0.0,
            fade_out_sec: 0.0,
            speed: 1.0,
            automation_volume: None,
            automation_pan: None,
            clip_automation_volume: None,
            clip_automation_pan: None,
            track_fx_chain: None,
            master_fx_chain: None,
        }
    }
}

impl MixdownClip {
    /// A clip at unity gain, centred, no fades, realtime speed —
    /// tweak the public fields afterwards for gain/pan/fades/speed.
    pub fn new(
        source: PathBuf,
        source_in_sec: f64,
        source_out_sec: f64,
        timeline_start_sec: f64,
    ) -> Self {
        Self {
            source,
            source_in_sec,
            source_out_sec,
            timeline_start_sec,
            ..Self::default()
        }
    }

    /// Timeline seconds this clip occupies:
    /// `(source_out_sec - source_in_sec) / speed`. Returns `0.0` for a
    /// clip whose span or speed is not a finite positive quantity
    /// (such clips are rejected by [`build_timeline_mixdown_args`]).
    pub fn effective_duration_sec(&self) -> f64 {
        let span = self.source_out_sec - self.source_in_sec;
        if span.is_finite() && span > 0.0 && self.speed.is_finite() && self.speed > 0.0 {
            span / self.speed
        } else {
            0.0
        }
    }

    /// Timeline second at which this clip ends:
    /// `timeline_start_sec + effective_duration_sec()`.
    pub fn timeline_end_sec(&self) -> f64 {
        self.timeline_start_sec + self.effective_duration_sec()
    }
}

/// Sanitized `(start, end)` timeline span for one clip, or `None`
/// when the clip cannot contribute to a duration/span calculation:
/// `timeline_start_sec` must be finite and `>= 0`, the
/// speed-adjusted [`MixdownClip::effective_duration_sec`] must be
/// finite and `> 0` (that method already returns `0.0` for a
/// non-positive source span or a non-finite/non-positive speed), and
/// the resulting end (`start + effective_duration_sec()`) must be
/// finite and `>= 0` (guarding overflow to an infinite end).
/// `-0.0` is normalised to `0.0`, matching `fmt_sec`.
fn mixdown_clip_sanitized_span(clip: &MixdownClip) -> Option<(f64, f64)> {
    let start = clip.timeline_start_sec;
    if !start.is_finite() || start < 0.0 {
        return None;
    }
    let effective_duration_sec = clip.effective_duration_sec();
    if !effective_duration_sec.is_finite() || effective_duration_sec <= 0.0 {
        return None;
    }
    let end = start + effective_duration_sec;
    if !end.is_finite() || end < 0.0 {
        return None;
    }
    Some((
        if start == 0.0 { 0.0 } else { start },
        if end == 0.0 { 0.0 } else { end },
    ))
}

/// Furthest timeline end across `clips`, in seconds: the maximum of
/// `timeline_start_sec + effective_duration_sec()` over the clips
/// that pass the sanitization in `mixdown_clip_sanitized_span`
/// (finite, non-negative start; finite, positive speed-adjusted
/// duration; finite, non-negative end). Clips failing any of those
/// checks are skipped rather than clamped or propagated. This is
/// the furthest end itself, not the span length: a single clip
/// starting at 2s and occupying 2s reports `4.0`.
///
/// An empty slice, or one in which every clip is skipped, yields
/// `0.0`. Pure: reads the clips, touches no I/O.
pub fn mixdown_clips_duration_sec(clips: &[MixdownClip]) -> f64 {
    clips
        .iter()
        .filter_map(mixdown_clip_sanitized_span)
        .map(|(_start, end)| end)
        .fold(0.0, f64::max)
}

/// Overall timeline span of `clips` as `(min_start, max_end)`, in
/// seconds, over the clips that pass the sanitization in
/// `mixdown_clip_sanitized_span` (see
/// [`mixdown_clips_duration_sec`] for the skipped-clip rules; the
/// second element is exactly that function's result).
///
/// An empty slice, or one in which every clip is skipped, yields
/// `(0.0, 0.0)`. Pure: reads the clips, touches no I/O.
pub fn mixdown_clips_span(clips: &[MixdownClip]) -> (f64, f64) {
    let mut span: Option<(f64, f64)> = None;
    for clip in clips {
        let Some((start, end)) = mixdown_clip_sanitized_span(clip) else {
            continue;
        };
        span = Some(match span {
            None => (start, end),
            Some((min_start, max_end)) => (min_start.min(start), max_end.max(end)),
        });
    }
    span.unwrap_or((0.0, 0.0))
}

/// Total source-media duration across `clips`, in seconds: the sum
/// over the clips that pass the sanitization in
/// `mixdown_clip_sanitized_span` of each clip's raw source span
/// `source_out_sec - source_in_sec`. Clips failing that sanitization
/// (non-finite/negative `timeline_start_sec`, a source span or speed
/// whose speed-adjusted duration is not finite and positive, or a
/// non-finite timeline end) contribute `0` -- they are skipped,
/// rather than clamped or propagated.
///
/// This is distinct from the timeline duration in
/// [`mixdown_clips_duration_sec`]: that reports the furthest
/// speed-adjusted timeline end (`start + (out - in) / speed`), so
/// placement, overlap, gaps, and `speed` all move it, while this sum
/// counts every clip's source span in full regardless of overlaps
/// or gaps and is not scaled by `speed` -- a `2x` clip and a `0.5x`
/// clip over the same source span each contribute that span here,
/// even though they occupy different timeline lengths. (`speed`
/// still has to pass the shared sanitization above; only its
/// magnitude does not scale the contribution.) Two `0..4` clips at
/// `2x` therefore total `8.0` here but a timeline duration of `2.0`.
///
/// An empty slice, or one in which every clip is skipped, yields
/// `0.0`. Pure: reads the clips, touches no I/O.
pub fn mixdown_total_source_duration_sec(clips: &[MixdownClip]) -> f64 {
    let mut total = 0.0;
    for clip in clips {
        if mixdown_clip_sanitized_span(clip).is_none() {
            continue;
        }
        let source_span_sec = clip.source_out_sec - clip.source_in_sec;
        if source_span_sec.is_finite() && source_span_sec > 0.0 {
            total += source_span_sec;
        }
    }
    total
}

/// Index (into `clips`) of the first clip whose sanitized timeline
/// span contains `time_sec`, in slice order, or `None` when no clip
/// does. Containment is half-open `[start, end)`: a clip contains
/// its start second but not its end second, so adjacent clips
/// sharing a boundary second never both claim it. Each clip's span
/// is the sanitized, speed-adjusted one from
/// `mixdown_clip_sanitized_span` (the same span
/// [`mixdown_clips_duration_sec`] and [`mixdown_clips_span`] use):
/// clips failing that sanitization are skipped rather than matched.
/// A non-finite `time_sec` (`NaN` or either infinity) yields `None`.
/// Pure: reads the clips, touches no I/O.
pub fn mixdown_clip_at_time(clips: &[MixdownClip], time_sec: f64) -> Option<usize> {
    if !time_sec.is_finite() {
        return None;
    }
    clips.iter().position(|clip| {
        mixdown_clip_sanitized_span(clip)
            .is_some_and(|(start, end)| start <= time_sec && time_sec < end)
    })
}

/// Indices (into `clips`) of all clips whose sanitized timeline
/// spans contain `time_sec`, in slice order, or an empty vector when
/// no clip does -- the overlapping generalisation of
/// [`mixdown_clip_at_time`], whose result is this function's first
/// element when non-empty. Containment is half-open `[start, end)`
/// over the sanitized, speed-adjusted span from
/// `mixdown_clip_sanitized_span`, with clips failing that
/// sanitization skipped (see [`mixdown_clip_at_time`] for the rules).
/// A non-finite `time_sec` (`NaN` or either infinity) yields an
/// empty vector. Pure: reads the clips, touches no I/O.
pub fn mixdown_clips_at_time(clips: &[MixdownClip], time_sec: f64) -> Vec<usize> {
    if !time_sec.is_finite() {
        return Vec::new();
    }
    clips
        .iter()
        .enumerate()
        .filter_map(|(index, clip)| {
            mixdown_clip_sanitized_span(clip).and_then(|(start, end)| {
                if start <= time_sec && time_sec < end {
                    Some(index)
                } else {
                    None
                }
            })
        })
        .collect()
}

/// Decompose an overall playback `speed` into an ffmpeg `atempo` filter
/// chain: a comma-joined list of `atempo=<factor>` stages, each factor
/// within ffmpeg's per-instance `0.5..=2.0` range.
///
/// Decomposition is greedy at the range boundaries: while the remaining
/// factor exceeds `2.0`, emit `atempo=2` and halve it; while it is below
/// `0.5`, emit `atempo=0.5` and double it; then emit the remainder. So
/// `4.0 -> "atempo=2,atempo=2"`, `3.0 -> "atempo=2,atempo=1.5"`,
/// `0.25 -> "atempo=0.5,atempo=0.5"`, `0.3 -> "atempo=0.5,atempo=0.6"`,
/// and any in-range speed (`0.5..=2.0`, e.g. `0.5`, `1.5`, `2.0`) is a
/// single stage. The product of the emitted factors equals `speed`
/// (up to the remainder's own float representation).
///
/// `speed == 1.0` yields the empty string (no filter), so callers can
/// splice the result into a chain unconditionally.
///
/// Returns `Err` for a non-finite speed or one outside
/// [`MIN_SPEED`]..=[`MAX_SPEED`] (`0.25..=4.0`) — wider speeds cannot be
/// expressed as a two-stage `0.5..=2.0` decomposition, and silently
/// clamping would mis-place the clip on the timeline.
pub fn atempo_chain(speed: f64) -> Result<String, String> {
    if !speed.is_finite() || !(MIN_SPEED..=MAX_SPEED).contains(&speed) {
        return Err(format!(
            "speed {speed} is outside the supported range {MIN_SPEED}..={MAX_SPEED}"
        ));
    }
    if speed == 1.0 {
        return Ok(String::new());
    }
    let mut factors: Vec<f64> = Vec::new();
    let mut remaining = speed;
    while remaining > 2.0 {
        factors.push(2.0);
        remaining /= 2.0;
    }
    while remaining < 0.5 {
        factors.push(0.5);
        remaining /= 0.5;
    }
    // `remaining` is now within 0.5..=2.0; it cannot be 1.0 here unless
    // the loop folded exactly onto it, which the initial check plus the
    // boundary loops exclude, but guard anyway so no `atempo=1` stage
    // is ever emitted.
    if remaining != 1.0 {
        factors.push(remaining);
    }
    Ok(factors
        .iter()
        .map(|factor| format!("atempo={factor}"))
        .collect::<Vec<_>>()
        .join(","))
}

/// Seconds formatting for filter arguments, matching the crate's other
/// argv builders (`{:.6}`): fixed, locale-independent, and aligned to
/// the microsecond. `-0.0` is normalised to `0`.
fn fmt_sec(value: f64) -> String {
    let value = if value == 0.0 { 0.0 } else { value };
    format!("{value:.6}")
}

/// `f32` formatting for gain/pan coefficients via `Display` (`1` and
/// `0.5`, not `1.000000`): these are unitless multipliers, and `-0`
/// renders as `0`.
fn fmt_coeff(value: f32) -> String {
    if value == 0.0 {
        "0".to_string()
    } else {
        format!("{value}")
    }
}

/// `f64` formatting for numbers inside a `volume` automation
/// expression via `Display` (never scientific notation, `-0`
/// renders as `0`): unitless multipliers and slopes, like
/// [`fmt_coeff`] but for the `f64` products the expression builder
/// derives.
fn fmt_expr_coeff(value: f64) -> String {
    if value == 0.0 {
        "0".to_string()
    } else {
        format!("{value}")
    }
}

/// Smallest time gap kept between neighbouring automation lane
/// points, in seconds (Phase 2): sanitizing collapses points this
/// close together keeping the last, mirroring the timeline lanes'
/// `AUTOMATION_POINT_EPS_SEC` and web `LANE_POINT_GAP` (`0.001`).
const AUTOMATION_LANE_EPS_SEC: f64 = 0.001;

/// Volume/pan lane value ranges (Phase 2, the model semantics):
/// volume is an absolute linear gain `0.0..=4.0` (rest `1.0`),
/// pan is `-1.0..=1.0` (rest `0.0`).
const AUTOMATION_VOLUME_MIN: f64 = 0.0;
const AUTOMATION_VOLUME_MAX: f64 = 4.0;
const AUTOMATION_PAN_MIN: f64 = -1.0;
const AUTOMATION_PAN_MAX: f64 = 1.0;

/// Whether `chain` stays inside the rack FX segment charset (S1):
/// ASCII alphanumerics plus `_ = : , . - +` — exactly the characters
/// `crate::audio_rack::audio_fx_filter_chain` can emit (filter
/// names, `key=value` args, comma-joined stages, fixed-point
/// numbers). Whitespace, `;`, brackets and quotes are excluded so a
/// hand-built chain can never inject extra graph segments or labels
/// into the single-argv `-filter_complex` graph. Pure.
fn fx_chain_is_valid_segment(chain: &str) -> bool {
    !chain.is_empty()
        && chain.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(byte, b'_' | b'=' | b':' | b',' | b'.' | b'-' | b'+')
        })
}

/// A rack FX chain field sanitized the lane way (S1): `None` and
/// empty/whitespace-only strings are absent (`None`, rendering and
/// hashing exactly like no chain); anything else is kept verbatim
/// for the charset check in [`validate_clip`] / the preflight
/// warnings in [`validate_mixdown_clips`]. Pure.
fn sanitized_fx_chain(chain: Option<&str>) -> Option<String> {
    match chain {
        Some(chain) if !chain.trim().is_empty() => Some(chain.to_string()),
        _ => None,
    }
}

/// A sanitized copy of one automation lane (Phase 2): points with
/// a non-finite or negative time or a non-finite value are
/// dropped, finite values are clamped to `min..=max`, `-0.0`
/// times/values are normalised to `0.0`, the rest are sorted
/// ascending by time, and points within
/// [`AUTOMATION_LANE_EPS_SEC`] of the previous kept point are
/// collapsed keeping the *last* — the `f64` mirror of the
/// timeline/mixer lane sanitize rules (and web's
/// `sanitizeVolumeAutomationPoints` / `sanitizePanAutomationPoints`,
/// which likewise drop/clamp/sort and keep the last point at
/// coincident times). `None` and all-invalid lanes sanitize to
/// empty (= lane absent). Pure and non-mutating.
fn sanitize_automation_lane(
    points: Option<&[AutomationLanePoint]>,
    min: f64,
    max: f64,
) -> AutomationLane {
    let Some(points) = points else {
        return Vec::new();
    };
    let mut kept: AutomationLane = points
        .iter()
        .filter(|(time, value)| time.is_finite() && *time >= 0.0 && value.is_finite())
        .map(|(time, value)| {
            let clamped = value.clamp(min, max);
            (
                if *time == 0.0 { 0.0 } else { *time },
                if clamped == 0.0 { 0.0 } else { clamped },
            )
        })
        .collect();
    kept.sort_by(|left, right| left.0.total_cmp(&right.0));
    let mut out: AutomationLane = Vec::with_capacity(kept.len());
    for point in kept {
        match out.last_mut() {
            Some(last) if point.0 - last.0 <= AUTOMATION_LANE_EPS_SEC => {
                *last = point;
            }
            _ => out.push(point),
        }
    }
    out
}

/// Sample a sanitized, non-empty automation lane at timeline
/// second `time_sec` (Phase 2): linear interpolation between
/// neighbouring points, the first/last point's value held outside
/// the lane's time range (the native ends-held rule of the
/// timeline lane paint and `mixer::sample_automation`). An empty
/// lane reads `0.0` (never reached from the builder, which checks
/// emptiness first); a non-finite query reads the last held value
/// (builder segment times are always finite). Pure.
fn sample_automation_lane(points: &[AutomationLanePoint], time_sec: f64) -> f64 {
    let Some(first) = points.first() else {
        return 0.0;
    };
    let last = points.last().expect("non-empty checked above");
    if !time_sec.is_finite() {
        return last.1;
    }
    if time_sec <= first.0 {
        return first.1;
    }
    if time_sec >= last.0 {
        return last.1;
    }
    // First point at or after the query; the guards above put it
    // in `1..points.len()`, so `upper - 1` is the previous point.
    let upper = points.partition_point(|point| point.0 < time_sec);
    let after = points[upper];
    let before = points[upper - 1];
    if time_sec == after.0 {
        return after.1;
    }
    let span = after.0 - before.0;
    if span <= 0.0 {
        // Unreachable for sanitized points (strictly increasing
        // beyond the collapse epsilon), kept total.
        return after.1;
    }
    before.1 + (after.1 - before.1) * (time_sec - before.0) / span
}

/// The `volume` filter text for one clip segment (Phase 2): a
/// flat `volume={gain}` when `lane` is empty (byte-identical to
/// the pre-automation builder) or when the enveloped gain is
/// constant across the segment; otherwise a smooth
/// `volume='{expr}':eval=frame` whose expression is the nested-`if`
/// piecewise-linear interpolation, over the clip/segment-relative
/// frame timestamp `t` (post-`atrim`/`asetpts`/`atempo`, so `t=0`
/// is the segment's first timeline second — the same domain the
/// `afade` starts use), of `gain * lane(timeline)` through the
/// breakpoints `(0, gain*lane(seg_start))`, one per lane point
/// strictly inside the segment, and `(seg_duration,
/// gain*lane(seg_end))`. Slopes are precomputed per interval in
/// `f64`; breakpoint times render via [`fmt_sec`] (6dp, the
/// crate's filter-time convention) and coefficients via
/// [`fmt_expr_coeff`]. The single-quoted expression protects its
/// commas from the filtergraph parser (the graph is one argv
/// element, so no shell quoting is involved). Pure string
/// building; `lane` is expected sanitized (see
/// [`sanitize_automation_lane`]) and `gain` finite and `>= 0`
/// (validated by the caller).
fn automation_volume_filter(
    gain: f64,
    lane: &[AutomationLanePoint],
    seg_start_sec: f64,
    seg_duration_sec: f64,
) -> String {
    if lane.is_empty() || !seg_duration_sec.is_finite() || seg_duration_sec <= 0.0 {
        return format!("volume={}", fmt_expr_coeff(gain));
    }
    let breakpoints = automation_lane_breakpoints(gain, lane, seg_start_sec, seg_duration_sec);
    let first_gain = breakpoints[0].1;
    if breakpoints.iter().all(|&(_, value)| value == first_gain) {
        return format!("volume={}", fmt_expr_coeff(first_gain));
    }
    let expr = automation_breakpoints_expression(&breakpoints);
    format!("volume='{expr}':eval=frame")
}

/// Segment-relative `(t, gain * lane(absolute))` breakpoints for
/// one lane over `[seg_start, seg_start + seg_duration]`: the
/// sampled start, one per lane point strictly inside the segment
/// (times rebased to the segment), and the sampled end. Assumes
/// a non-empty sanitized lane and a finite positive duration
/// (callers check). Pure.
fn automation_lane_breakpoints(
    gain: f64,
    lane: &[AutomationLanePoint],
    seg_start_sec: f64,
    seg_duration_sec: f64,
) -> Vec<AutomationLanePoint> {
    let seg_end_sec = seg_start_sec + seg_duration_sec;
    let mut breakpoints: Vec<AutomationLanePoint> = Vec::with_capacity(lane.len() + 2);
    breakpoints.push((0.0, gain * sample_automation_lane(lane, seg_start_sec)));
    for &(time, value) in lane {
        if time > seg_start_sec && time < seg_end_sec {
            breakpoints.push((time - seg_start_sec, gain * value));
        }
    }
    breakpoints.push((
        seg_duration_sec,
        gain * sample_automation_lane(lane, seg_end_sec),
    ));
    breakpoints
}

/// The nested-`if` piecewise-linear expression through
/// segment-relative `breakpoints` (at least two): `if(lt(t,b1),
/// y0+slope*(t-b0), if(lt(t,b2), ..., yn))` built from the last
/// interval backwards, slopes precomputed in `f64` (see
/// [`automation_volume_filter`] for the rendering conventions).
/// Pure string building.
fn automation_breakpoints_expression(breakpoints: &[AutomationLanePoint]) -> String {
    let mut expr = fmt_expr_coeff(breakpoints[breakpoints.len() - 1].1);
    for index in (0..breakpoints.len() - 1).rev() {
        let (t0, y0) = breakpoints[index];
        let (t1, y1) = breakpoints[index + 1];
        let slope = (y1 - y0) / (t1 - t0);
        let term = if slope >= 0.0 {
            format!(
                "{}+{}*(t-{})",
                fmt_expr_coeff(y0),
                fmt_expr_coeff(slope),
                fmt_sec(t0)
            )
        } else {
            format!(
                "{}-{}*(t-{})",
                fmt_expr_coeff(y0),
                fmt_expr_coeff(-slope),
                fmt_sec(t0)
            )
        };
        expr = format!("if(lt(t,{}),{term},{expr})", fmt_sec(t1));
    }
    expr
}

/// Whether every breakpoint value equals the first (the envelope
/// is constant across the segment). Pure.
fn automation_breakpoints_all_equal(breakpoints: &[AutomationLanePoint]) -> bool {
    breakpoints.iter().all(|&(_, value)| value == breakpoints[0].1)
}

/// The `volume` filter text for one clip segment carrying both a
/// track lane (absolute timeline seconds) and a clip lane
/// (already mapped to absolute seconds by the caller, see
/// [`clip_lane_absolute`]): the heard envelope is
/// `gain * track_lane(timeline) * clip_lane(timeline)`, the two
/// lane nodes in series in web (`clip_gain -> track fader`).
/// With only one lane present this is exactly
/// [`automation_volume_filter`] on that lane (byte-identical to
/// the track-only builder, and the clip-only form is the same
/// machinery on the mapped lane). With both present and both
/// varying, the expression is the *product* of the two
/// piecewise-linear nested-`if` factors —
/// `volume='(track_expr)*(clip_expr)':eval=frame` — because the
/// product of two linear ramps is quadratic between union
/// breakpoints, so a single linear interpolation through the
/// union breakpoints would mis-state the mid-interval gain; the
/// product of the two factors is exact. A constant factor folds
/// into the other lane's gain and collapses through
/// [`automation_volume_filter`] as usual. Pure string building;
/// both lanes are expected sanitized.
fn automation_volume_filter_with_clip_lane(
    gain: f64,
    track_lane: &[AutomationLanePoint],
    clip_lane_abs: &[AutomationLanePoint],
    seg_start_sec: f64,
    seg_duration_sec: f64,
) -> String {
    if clip_lane_abs.is_empty() {
        return automation_volume_filter(gain, track_lane, seg_start_sec, seg_duration_sec);
    }
    if track_lane.is_empty() {
        return automation_volume_filter(gain, clip_lane_abs, seg_start_sec, seg_duration_sec);
    }
    if !seg_duration_sec.is_finite() || seg_duration_sec <= 0.0 {
        return format!("volume={}", fmt_expr_coeff(gain));
    }
    let track_breakpoints =
        automation_lane_breakpoints(gain, track_lane, seg_start_sec, seg_duration_sec);
    if automation_breakpoints_all_equal(&track_breakpoints) {
        // `gain * track` is the constant C here; fold it in.
        return automation_volume_filter(
            track_breakpoints[0].1,
            clip_lane_abs,
            seg_start_sec,
            seg_duration_sec,
        );
    }
    let clip_breakpoints =
        automation_lane_breakpoints(1.0, clip_lane_abs, seg_start_sec, seg_duration_sec);
    if automation_breakpoints_all_equal(&clip_breakpoints) {
        return automation_volume_filter(
            gain * clip_breakpoints[0].1,
            track_lane,
            seg_start_sec,
            seg_duration_sec,
        );
    }
    let track_expr = automation_breakpoints_expression(&track_breakpoints);
    let clip_expr = automation_breakpoints_expression(&clip_breakpoints);
    format!("volume='({track_expr})*({clip_expr})':eval=frame")
}

/// A sanitized clip-local lane mapped into absolute timeline
/// seconds (`clip_start + local`), the domain the builder's
/// segment sampling uses. A pure `timeline_start_sec` rebase
/// therefore needs no lane edit (the mapping is recomputed
/// here); local times are finite and `>= 0` after sanitization
/// and `clip_start` is validated finite, so an overflowing sum
/// can only land past the clip's (finite) end, where the
/// interior-point checks simply never select it. Pure.
fn clip_lane_absolute(lane: &[AutomationLanePoint], clip_start_sec: f64) -> AutomationLane {
    lane.iter()
        .map(|&(time, value)| (clip_start_sec + time, value))
        .collect()
}

/// Timeline spans of one clip split at its pan-lane boundaries
/// (Phase 2): `[clip_start, clip_end]` cut at every (sanitized)
/// lane point time strictly inside the span. An empty lane (or a
/// lane whose points all lie outside/on the span edges) yields
/// the single whole-clip span — no split. Pure.
fn automation_pan_segments(
    lane: &[AutomationLanePoint],
    clip_start_sec: f64,
    clip_end_sec: f64,
) -> Vec<AutomationLanePoint> {
    automation_pan_segments_with_clip_lane(lane, &[], clip_start_sec, clip_end_sec)
}

/// [`automation_pan_segments`] over the *union* of a track lane's
/// interior points (absolute seconds) and a clip lane's interior
/// points (already mapped to absolute seconds): the constant-pan
/// step approximation must not step over either lane's point.
/// Coincident track/clip points dedupe to one bound (no
/// zero-width segment). Both lanes empty (or no interior point)
/// yields the single whole-clip span. Each lane is expected
/// sanitized (strictly increasing); the merged bounds are
/// sorted regardless. Pure.
fn automation_pan_segments_with_clip_lane(
    track_lane: &[AutomationLanePoint],
    clip_lane_abs: &[AutomationLanePoint],
    clip_start_sec: f64,
    clip_end_sec: f64,
) -> Vec<AutomationLanePoint> {
    let mut bounds: Vec<f64> = vec![clip_start_sec];
    for &(time, _value) in track_lane.iter().chain(clip_lane_abs.iter()) {
        if time > clip_start_sec && time < clip_end_sec {
            bounds.push(time);
        }
    }
    bounds.push(clip_end_sec);
    bounds.sort_by(|left, right| left.total_cmp(right));
    bounds.dedup();
    bounds.windows(2).map(|pair| (pair[0], pair[1])).collect()
}

/// Stereo `(left, right)` gains for one constant pan value: the
/// validated clip's linear balance (favoured side at unity, the
/// other falling to `0` at the hard-pan extreme), in `f64` for
/// lane samples. Mirrors the `pan` computation in
/// [`validate_clip`].
fn pan_segment_gains(pan: f64) -> (f64, f64) {
    let left = if pan <= 0.0 { 1.0 } else { 1.0 - pan };
    let right = if pan >= 0.0 { 1.0 } else { 1.0 + pan };
    (left, right)
}

/// The per-clip facts the filter graph needs, computed once validation
/// has passed.
struct ValidatedClip {
    tempo_chain: String,
    delay_ms: i64,
    effective_duration_sec: f64,
    timeline_end_sec: f64,
    left_gain: f32,
    right_gain: f32,
    /// Sanitized track volume lane copy (empty = lane absent).
    volume_lane: AutomationLane,
    /// Sanitized track pan lane copy (empty = lane absent).
    pan_lane: AutomationLane,
    /// Sanitized clip volume lane copy, clip-local seconds
    /// (empty = lane absent); mapped to absolute timeline
    /// seconds by the builder via [`clip_lane_absolute`].
    clip_volume_lane: AutomationLane,
    /// Sanitized clip pan lane copy, clip-local seconds
    /// (empty = lane absent).
    clip_pan_lane: AutomationLane,
    /// Sanitized track rack FX segment (`None` = absent).
    track_fx_chain: Option<String>,
    /// Sanitized master rack FX segment (`None` = absent);
    /// plan-level, uniform across clips (checked by the builder).
    master_fx_chain: Option<String>,
}

/// Validate one clip, returning its derived filter facts. `index` is
/// the clip's 0-based position, used in error messages.
fn validate_clip(index: usize, clip: &MixdownClip) -> Result<ValidatedClip, String> {
    let reject = |message: String| format!("clip {index}: {message}");

    if clip.source.as_os_str().is_empty() {
        return Err(reject("source path must not be empty".to_string()));
    }
    if !clip.source_in_sec.is_finite() || clip.source_in_sec < 0.0 {
        return Err(reject(format!(
            "source_in_sec must be finite and >= 0 (got {})",
            clip.source_in_sec
        )));
    }
    if !clip.source_out_sec.is_finite() || clip.source_out_sec <= clip.source_in_sec {
        return Err(reject(format!(
            "source_out_sec must be finite and greater than source_in_sec (got {} <= {})",
            clip.source_out_sec, clip.source_in_sec
        )));
    }
    if !clip.timeline_start_sec.is_finite() || clip.timeline_start_sec < 0.0 {
        return Err(reject(format!(
            "timeline_start_sec must be finite and >= 0 (got {})",
            clip.timeline_start_sec
        )));
    }
    let delay_ms = (clip.timeline_start_sec * 1000.0).round();
    if !delay_ms.is_finite() || delay_ms > i64::MAX as f64 {
        return Err(reject(format!(
            "timeline_start_sec {} is too large to express as a millisecond delay",
            clip.timeline_start_sec
        )));
    }
    if !clip.gain.is_finite() || clip.gain < 0.0 {
        return Err(reject(format!(
            "gain must be finite and >= 0 (got {})",
            clip.gain
        )));
    }
    if !clip.pan.is_finite() || !(-1.0..=1.0).contains(&clip.pan) {
        return Err(reject(format!(
            "pan must be within -1.0..=1.0 (got {}); out-of-range pan is rejected, not clamped",
            clip.pan
        )));
    }
    let tempo_chain = atempo_chain(clip.speed).map_err(|e| reject(e))?;
    for (name, fade) in [
        ("fade_in_sec", clip.fade_in_sec),
        ("fade_out_sec", clip.fade_out_sec),
    ] {
        if !fade.is_finite() || fade < 0.0 {
            return Err(reject(format!(
                "{name} must be finite and >= 0 (got {fade})"
            )));
        }
    }
    let effective_duration_sec = clip.effective_duration_sec();
    // Fades are timeline-domain (post-speed), so they are measured
    // against the effective duration, not the raw source span. The
    // 1e-9 tolerance absorbs float dust on an exactly-fitting pair.
    if clip.fade_in_sec + clip.fade_out_sec > effective_duration_sec + 1e-9 {
        return Err(reject(format!(
            "fade_in_sec + fade_out_sec ({} + {}) exceeds the clip's effective duration {}s",
            clip.fade_in_sec, clip.fade_out_sec, effective_duration_sec
        )));
    }
    let timeline_end_sec = clip.timeline_start_sec + effective_duration_sec;
    if !timeline_end_sec.is_finite() {
        return Err(reject(format!(
            "timeline end (start {} + duration {}) is not finite",
            clip.timeline_start_sec, effective_duration_sec
        )));
    }
    // Rack FX segments (S1): empty/whitespace-only sanitizes to
    // absent (the lane rule); a present chain must stay inside the
    // segment charset, since it is spliced verbatim into the graph.
    let track_fx_chain = sanitized_fx_chain(clip.track_fx_chain.as_deref());
    if let Some(chain) = &track_fx_chain {
        if !fx_chain_is_valid_segment(chain) {
            return Err(reject(
                "track_fx_chain contains characters outside the supported filter-chain segment charset (ASCII alphanumerics plus '_=:,.-+')"
                    .to_string(),
            ));
        }
    }
    let master_fx_chain = sanitized_fx_chain(clip.master_fx_chain.as_deref());
    if let Some(chain) = &master_fx_chain {
        if !fx_chain_is_valid_segment(chain) {
            return Err(reject(
                "master_fx_chain contains characters outside the supported filter-chain segment charset (ASCII alphanumerics plus '_=:,.-+')"
                    .to_string(),
            ));
        }
    }
    // Linear balance: the favoured side stays at unity and the other
    // side falls to 0 at the hard-pan extreme.
    let left_gain = if clip.pan <= 0.0 { 1.0 } else { 1.0 - clip.pan };
    let right_gain = if clip.pan >= 0.0 { 1.0 } else { 1.0 + clip.pan };
    Ok(ValidatedClip {
        tempo_chain,
        delay_ms: delay_ms as i64,
        effective_duration_sec,
        timeline_end_sec,
        left_gain,
        right_gain,
        // Lane copies are sanitized (dropped/clamped/sorted/
        // collapsed), never rejected: see `sanitize_automation_lane`.
        // An empty result is the lane-absent fast path, byte-
        // identical to the pre-automation builder.
        volume_lane: sanitize_automation_lane(
            clip.automation_volume.as_deref(),
            AUTOMATION_VOLUME_MIN,
            AUTOMATION_VOLUME_MAX,
        ),
        pan_lane: sanitize_automation_lane(
            clip.automation_pan.as_deref(),
            AUTOMATION_PAN_MIN,
            AUTOMATION_PAN_MAX,
        ),
        clip_volume_lane: sanitize_automation_lane(
            clip.clip_automation_volume.as_deref(),
            AUTOMATION_VOLUME_MIN,
            AUTOMATION_VOLUME_MAX,
        ),
        clip_pan_lane: sanitize_automation_lane(
            clip.clip_automation_pan.as_deref(),
            AUTOMATION_PAN_MIN,
            AUTOMATION_PAN_MAX,
        ),
        track_fx_chain,
        master_fx_chain,
    })
}

/// Preflight-validate `clips` for [`build_timeline_mixdown_args`],
/// collecting one warning per defect instead of aborting at the
/// first invalid clip like the builder. This is the one canonical
/// preflight validator (there is deliberately no
/// `mixdown_plan_warnings` alias); [`first_validation_error`] is the
/// `Option` convenience over it. The builder remains authoritative:
/// it re-validates and rejects with a single named error.
///
/// Warnings are emitted in clip order, then in the check order
/// below, each formatted `clip {i}: ...` (`i` is 0-based), with
/// these exact patterns (`{v}`/`{d}` rendered via `Display`):
///
/// - `source path must not be empty`
/// - `source_in_sec must be finite (got {v})`, else
///   `source_in_sec must be >= 0 (got {v})`
/// - `source_out_sec must be finite (got {v})`, else
///   `source_out_sec must be greater than source_in_sec (got {v} <= {v})`
///   -- this is also the non-positive-duration check: [`MixdownClip`]
///   has no duration field, so the source duration is
///   `source_out_sec - source_in_sec`.
/// - `timeline_start_sec must be finite (got {v})`, else
///   `timeline_start_sec must be >= 0 (got {v})`
/// - `timeline_start_sec {v} is too large to express as a millisecond delay`
/// - `gain must be finite (got {v})`, else `gain must be >= 0 (got {v})`
/// - `pan must be finite (got {v})`, else
///   `pan must be within -1.0..=1.0 (got {v}); out-of-range pan is rejected, not clamped`
/// - `speed must be finite (got {v})`, else
///   `speed {v} is outside the supported range {MIN_SPEED}..={MAX_SPEED}`
///   (the [`atempo_chain`] wording)
/// - `fade_in_sec must be finite (got {v})`, else
///   `fade_in_sec must be >= 0 (got {v})`, and likewise `fade_out_sec`
/// - `effective duration must be > 0 (got {d}s)` -- reached only when
///   the source span and speed pass their own checks but
///   [`MixdownClip::effective_duration_sec`] is still `<= 0` (e.g.
///   underflow), so a non-positive span reports only above.
/// - `fade_in_sec + fade_out_sec ({a} + {b}) exceeds the clip's effective duration {d}s`
/// - `timeline end (start {v} + duration {d}) is not finite`
/// - `track_fx_chain contains characters outside the supported filter-chain segment charset`
///   (and likewise `master_fx_chain ...`), for a present rack FX
///   segment outside the charset [`fx_chain_is_valid_segment`]
///   accepts; empty/whitespace-only chains sanitize to absent and
///   never warn
/// - `master_fx_chain must match clip 0 (master chain is plan-level and must be uniform)`
///   for clip `i > 0` whose sanitized master chain differs from
///   clip 0's (the builder rejects the plan)
///
/// Dependent checks (effective duration, fade sum, timeline end)
/// are skipped when a field they derive from already warned, so
/// one root defect yields one warning per clip/field; a non-finite
/// and a range failure of the same field likewise yield a single
/// warning (the finite pattern).
///
/// Only fields that exist on [`MixdownClip`] are checked: there is
/// no `sample_rate` field (the mixdown output rate is the fixed
/// [`OUTPUT_SAMPLE_RATE_HZ`]), hence no `sample_rate == 0` warning.
/// The automation lanes are likewise unchecked here: the builder
/// sanitizes them (drop/clamp/sort/collapse), never rejects, so
/// they produce no warnings. Rack FX chains (S1) are checked only
/// for the segment charset and master uniformity above; an
/// empty/whitespace-only chain sanitizes to absent in both the
/// builder and the hash and never warns.
/// An empty `clips` slice yields no warnings -- there is no clip to
/// index -- while [`build_timeline_mixdown_args`] still rejects an
/// empty plan. Pure: reads the clips, touches no I/O.
pub fn validate_mixdown_clips(clips: &[MixdownClip]) -> Vec<String> {
    // Master uniformity is judged against clip 0's sanitized
    // chain (the builder's plan-level rule); `None` for an empty
    // slice / absent clip-0 chain.
    let clip0_master_fx_chain =
        clips.first().and_then(|clip| sanitized_fx_chain(clip.master_fx_chain.as_deref()));
    let mut warnings: Vec<String> = Vec::new();
    for (index, clip) in clips.iter().enumerate() {
        let reject = |message: String| format!("clip {index}: {message}");

        if clip.source.as_os_str().is_empty() {
            warnings.push(reject("source path must not be empty".to_string()));
        }

        let source_in_finite = clip.source_in_sec.is_finite();
        if !source_in_finite {
            warnings.push(reject(format!(
                "source_in_sec must be finite (got {})",
                clip.source_in_sec
            )));
        } else if clip.source_in_sec < 0.0 {
            warnings.push(reject(format!(
                "source_in_sec must be >= 0 (got {})",
                clip.source_in_sec
            )));
        }

        let source_out_finite = clip.source_out_sec.is_finite();
        let span_positive = source_in_finite
            && source_out_finite
            && clip.source_out_sec > clip.source_in_sec;
        if !source_out_finite {
            warnings.push(reject(format!(
                "source_out_sec must be finite (got {})",
                clip.source_out_sec
            )));
        } else if source_in_finite && clip.source_out_sec <= clip.source_in_sec {
            warnings.push(reject(format!(
                "source_out_sec must be greater than source_in_sec (got {} <= {})",
                clip.source_out_sec, clip.source_in_sec
            )));
        }

        let timeline_start_finite = clip.timeline_start_sec.is_finite();
        if !timeline_start_finite {
            warnings.push(reject(format!(
                "timeline_start_sec must be finite (got {})",
                clip.timeline_start_sec
            )));
        } else if clip.timeline_start_sec < 0.0 {
            warnings.push(reject(format!(
                "timeline_start_sec must be >= 0 (got {})",
                clip.timeline_start_sec
            )));
        }

        // Delay expressibility (builder rule): only meaningful for a
        // finite, non-negative start.
        let delay_ok = if timeline_start_finite && clip.timeline_start_sec >= 0.0 {
            let delay_ms = (clip.timeline_start_sec * 1000.0).round();
            let ok = delay_ms.is_finite() && delay_ms <= i64::MAX as f64;
            if !ok {
                warnings.push(reject(format!(
                    "timeline_start_sec {} is too large to express as a millisecond delay",
                    clip.timeline_start_sec
                )));
            }
            ok
        } else {
            false
        };

        if !clip.gain.is_finite() {
            warnings.push(reject(format!(
                "gain must be finite (got {})",
                clip.gain
            )));
        } else if clip.gain < 0.0 {
            warnings.push(reject(format!(
                "gain must be >= 0 (got {})",
                clip.gain
            )));
        }

        if !clip.pan.is_finite() {
            warnings.push(reject(format!(
                "pan must be finite (got {})",
                clip.pan
            )));
        } else if !(-1.0..=1.0).contains(&clip.pan) {
            warnings.push(reject(format!(
                "pan must be within -1.0..=1.0 (got {}); out-of-range pan is rejected, not clamped",
                clip.pan
            )));
        }

        let speed_finite = clip.speed.is_finite();
        let speed_in_range = speed_finite && (MIN_SPEED..=MAX_SPEED).contains(&clip.speed);
        if !speed_finite {
            warnings.push(reject(format!(
                "speed must be finite (got {})",
                clip.speed
            )));
        } else if !speed_in_range {
            warnings.push(reject(format!(
                "speed {} is outside the supported range {MIN_SPEED}..={MAX_SPEED}",
                clip.speed
            )));
        }

        let mut fades_ok = true;
        for (name, fade) in [
            ("fade_in_sec", clip.fade_in_sec),
            ("fade_out_sec", clip.fade_out_sec),
        ] {
            if !fade.is_finite() {
                warnings.push(reject(format!("{name} must be finite (got {fade})")));
                fades_ok = false;
            } else if fade < 0.0 {
                warnings.push(reject(format!("{name} must be >= 0 (got {fade})")));
                fades_ok = false;
            }
        }

        // Rack FX segments (S1): charset per clip, then master
        // uniformity against clip 0. Empty chains sanitize to
        // absent and never warn (see `sanitized_fx_chain`).
        if let Some(chain) = sanitized_fx_chain(clip.track_fx_chain.as_deref()) {
            if !fx_chain_is_valid_segment(&chain) {
                warnings.push(reject(
                    "track_fx_chain contains characters outside the supported filter-chain segment charset"
                        .to_string(),
                ));
            }
        }
        let master_fx_chain = sanitized_fx_chain(clip.master_fx_chain.as_deref());
        if let Some(chain) = &master_fx_chain {
            if !fx_chain_is_valid_segment(chain) {
                warnings.push(reject(
                    "master_fx_chain contains characters outside the supported filter-chain segment charset"
                        .to_string(),
                ));
            }
        }
        if index > 0 && master_fx_chain != clip0_master_fx_chain {
            warnings.push(reject(
                "master_fx_chain must match clip 0 (master chain is plan-level and must be uniform)"
                    .to_string(),
            ));
        }

        let effective_duration_sec = clip.effective_duration_sec();
        if span_positive && speed_in_range && effective_duration_sec <= 0.0 {
            warnings.push(reject(format!(
                "effective duration must be > 0 (got {effective_duration_sec}s)"
            )));
        }

        if fades_ok
            && effective_duration_sec > 0.0
            && clip.fade_in_sec + clip.fade_out_sec > effective_duration_sec + 1e-9
        {
            warnings.push(reject(format!(
                "fade_in_sec + fade_out_sec ({} + {}) exceeds the clip's effective duration {}s",
                clip.fade_in_sec, clip.fade_out_sec, effective_duration_sec
            )));
        }

        if timeline_start_finite
            && delay_ok
            && span_positive
            && speed_finite
            && !clip.timeline_end_sec().is_finite()
        {
            warnings.push(reject(format!(
                "timeline end (start {} + duration {}) is not finite",
                clip.timeline_start_sec, effective_duration_sec
            )));
        }
    }
    warnings
}

/// First preflight warning for `clips`:
/// `validate_mixdown_clips(clips).into_iter().next()`, i.e.
/// `Some("clip {i}: ...")` for the first defect in emission order,
/// or `None` when the clips are clean (including an empty slice).
pub fn first_validation_error(clips: &[MixdownClip]) -> Option<String> {
    validate_mixdown_clips(clips).into_iter().next()
}

/// Build the ffmpeg argv (without the program name) that renders
/// `clips` onto one timeline and mixes them down to the WAV at
/// `output_wav`.
///
/// Exact shape for two clips — `a.wav` (source 0..4s at timeline 0,
/// unity/centre) and `b.wav` (source 1..5s at timeline 2s, gain 0.25,
/// hard right, 0.5s fades, 2x speed):
///
/// ```text
/// -y -protocol_whitelist file -i a.wav
///    -protocol_whitelist file -i b.wav
///    -filter_complex <graph> -map [aout] -c:a pcm_s16le -f wav out.wav
/// ```
///
/// where `<graph>` is one segment per clip joined by `;`, then the mix:
///
///
/// ```text
/// [0:a]atrim=start=0.000000:end=4.000000,asetpts=PTS-STARTPTS,volume=1,pan=stereo|FL=1*FL|FR=1*FR,adelay=0|0[a0];
/// [1:a]atrim=start=1.000000:end=5.000000,asetpts=PTS-STARTPTS,atempo=2,volume=0.25,pan=stereo|FL=0*FL|FR=1*FR,afade=t=in:st=0:d=0.500000,afade=t=out:st=1.500000:d=0.500000,adelay=2000|2000[a1];
/// [a0][a1]amix=inputs=2:duration=longest:normalize=0,alimiter=limit=0.99,apad,atrim=end=4.000000,aresample=48000[aout]
/// ```
///
/// Per clip, in order: `atrim` to the source span, `asetpts` to rebase
/// timestamps, the [`atempo_chain`] for `speed` (omitted at `1.0x`),
/// `volume` for `gain`, a stereo `pan` balance (`pan <= 0` keeps the
/// left side at unity and scales the right by `1 + pan`; mirrored for
/// `pan >= 0`), an `afade` in at `st=0` and/or out at
/// `effective_duration - fade_out` when the corresponding fade is
/// positive, the track rack FX segment
/// ([`MixdownClip::track_fx_chain`]) when present (S1: post
/// trim/`atempo`/volume/pan/fades, on every pan-split
/// sub-segment), and `adelay=<timeline_start_ms>|<same>` (always
/// emitted, `0|0` included, so every segment has the same shape)
/// into `[a{i}]`.
/// The mix then runs `amix` with `normalize=0`, the plan-level
/// master rack FX segment ([`MixdownClip::master_fx_chain`]) when
/// present, `alimiter` at `0.99`,
/// pads with silence and trims to the furthest timeline end across all
/// clips (`apad,atrim=end=<max>`), and resamples to 48000 Hz.
///
/// Track and clip automation (Phase 2, only when the sanitized
/// lanes are non-empty — absent/empty lanes keep the exact shape
/// above, byte-identical): a volume lane replaces the flat
/// `volume=` with the smooth `volume='...':eval=frame`
/// piecewise-linear expression of [`automation_volume_filter`]
/// (`gain` × lane over the clip's timeline span, ends held; a
/// constant envelope collapses back to a flat `volume=`). A pan
/// lane replaces `pan` and splits the clip at its interior lane
/// points: the input is `asplit` into one branch per
/// sub-segment, each branch `atrim`s its source sub-span
/// (`source_in + offset × speed`), renders the constant balance
/// sampled at the sub-segment midpoint (a documented step
/// approximation of web's smooth pan ramp), and `adelay`s to the
/// sub-segment's timeline start; output labels are then
/// sequential over *all* emitted segments and `amix=inputs=`
/// counts segments, not clips. On a split clip the fade-in
/// lands only on the first sub-segment and the fade-out only on
/// the last, each clamped to that sub-segment's length (a lane
/// point inside a fade therefore truncates that fade's curve at
/// the split — documented lossy edge). Volume expressions on
/// split clips are built per sub-segment with breakpoints
/// shifted into segment-relative `t`, so the heard volume
/// envelope is unchanged by the pan split.
///
/// Clip lanes compose with track lanes as the two series nodes
/// they are in web (see [`automation_volume_filter_with_clip_lane`]):
/// the clip lane (clip-local seconds, mapped to absolute as
/// `timeline_start_sec + local`) replaces the clip-volume /
/// clip-pan base, then multiplies through the track lane — the
/// volume expression is the product of the two piecewise-linear
/// factors when both vary, and the pan split points are the
/// union of both lanes' interior points with the two stages'
/// per-channel gains multiplied per sub-segment. A clip lane
/// alone renders through the same single-lane machinery on its
/// mapped lane, so absent track lanes stay byte-identical.
///
/// Rack FX chains (S1, only when the sanitized chains are present
/// — absent/empty chains keep the exact shape above,
/// byte-identical): a clip's `track_fx_chain` is spliced after
/// its fades and before `adelay`, on every pan-split sub-segment
/// identically (the track-rack stage; dynamics stages restart
/// per sub-segment). The `master_fx_chain` must be uniform across
/// the whole plan (the extractor duplicates the one master
/// string onto every clip); it is spliced once after `amix` and
/// before the final `alimiter=limit=0.99`, so the brick wall
/// stays last. Chains are taken verbatim — the caller supplies
/// `crate::audio_rack::audio_fx_filter_chain` output (six mapped
/// kinds; the other sixteen and unknown kinds are absent from
/// the string, never faked here).
///
/// Notes:
/// - `-protocol_whitelist file` (T850 pattern, as in
///   [`crate::export::build_mixdown_args`]) precedes *every* `-i`:
///   input options are per-input in ffmpeg. The value is `file` only —
///   these inputs are regular files and no stdin pipe carries media.
/// - `-f wav` is explicit before the output, so the muxer is `wav`
///   regardless of the output path's extension; `-c:a pcm_s16le` is
///   uncompressed 16-bit PCM. Paths are copied verbatim as single
///   `OsString` argv elements (no shell, no quoting).
/// - Pure builder: nothing here spawns ffmpeg or touches the
///   filesystem. See the module docs for the integrator wiring.
///
/// Errors (named, no partial argv): empty `clips`; empty `output_wav`
/// or a clip with an empty `source`; negative/non-finite
/// `source_in_sec`, `timeline_start_sec`, fades, or `gain`;
/// `source_out_sec <= source_in_sec`; `pan` non-finite or outside
/// `-1.0..=1.0` (rejected, not clamped — a wild pan is a caller bug,
/// and clamping would silently move the image); `speed` outside
/// `0.25..=4.0` (see [`atempo_chain`]); or fades whose sum exceeds the
/// clip's post-speed effective duration; a present rack FX chain
/// outside the segment charset (see [`MixdownClip::track_fx_chain`]);
/// or a non-uniform `master_fx_chain` across clips. Automation
/// lane points are the exception: they are sanitized
/// (dropped/clamped/sorted/collapsed, see
/// [`sanitize_automation_lane`]), never rejected (empty FX chains
/// likewise sanitize to absent).
pub fn build_timeline_mixdown_args(
    clips: &[MixdownClip],
    output_wav: &Path,
) -> Result<Vec<OsString>, String> {
    if clips.is_empty() {
        return Err("clips must contain at least one clip".to_string());
    }
    if output_wav.as_os_str().is_empty() {
        return Err("output_wav must not be empty".to_string());
    }
    let validated: Vec<ValidatedClip> = clips
        .iter()
        .enumerate()
        .map(|(index, clip)| validate_clip(index, clip))
        .collect::<Result<_, _>>()?;
    // Master FX is plan-level (S1): the extractor duplicates one
    // string onto every clip, so any disagreement is a caller bug
    // — reject by name instead of silently picking a winner.
    let master_fx_chain = validated[0].master_fx_chain.clone();
    for (index, v) in validated.iter().enumerate().skip(1) {
        if v.master_fx_chain != master_fx_chain {
            return Err(format!(
                "clip {index}: master_fx_chain must match clip 0 (master chain is plan-level; set the same value on every clip)"
            ));
        }
    }
    let max_timeline_end = validated
        .iter()
        .map(|v| v.timeline_end_sec)
        .fold(0.0f64, f64::max);

    let mut segments: Vec<String> = Vec::with_capacity(clips.len());
    // Output labels are sequential over emitted segments; with no
    // pan splits that is exactly the clip index (byte-identical
    // legacy graph), and with splits `amix` counts segments.
    let mut next_label: usize = 0;
    for (index, (clip, v)) in clips.iter().zip(&validated).enumerate() {
        let gain = if clip.gain == 0.0 { 0.0 } else { clip.gain };
        // Clip lanes are stored clip-local; the builder samples
        // in absolute timeline seconds, so map them once here
        // (`timeline_start_sec + local`, see `clip_lane_absolute`).
        let clip_volume_lane_abs =
            clip_lane_absolute(&v.clip_volume_lane, clip.timeline_start_sec);
        let clip_pan_lane_abs = clip_lane_absolute(&v.clip_pan_lane, clip.timeline_start_sec);
        let spans = if clip_pan_lane_abs.is_empty() {
            automation_pan_segments(
                &v.pan_lane,
                clip.timeline_start_sec,
                v.timeline_end_sec,
            )
        } else {
            automation_pan_segments_with_clip_lane(
                &v.pan_lane,
                &clip_pan_lane_abs,
                clip.timeline_start_sec,
                v.timeline_end_sec,
            )
        };
        let split = spans.len() > 1;
        if split {
            let mut split_segment = format!("[{index}:a]asplit={}", spans.len());
            for seg_index in 0..spans.len() {
                split_segment.push_str(&format!("[sp{index}s{seg_index}]"));
            }
            segments.push(split_segment);
        }
        let last_seg_index = spans.len() - 1;
        for (seg_index, &(seg_start, seg_end)) in spans.iter().enumerate() {
            let seg_duration = seg_end - seg_start;
            // A single whole-clip segment keeps the verbatim
            // source span (byte-identical); split segments derive
            // their source sub-span from the timeline offset
            // (`source delta = timeline delta * speed`).
            let (seg_source_in, seg_source_out) = if split {
                (
                    clip.source_in_sec
                        + (seg_start - clip.timeline_start_sec) * clip.speed,
                    clip.source_in_sec
                        + (seg_end - clip.timeline_start_sec) * clip.speed,
                )
            } else {
                (clip.source_in_sec, clip.source_out_sec)
            };
            let input_label = if split {
                format!("[sp{index}s{seg_index}]")
            } else {
                format!("[{index}:a]")
            };
            let mut segment = format!(
                "{input_label}atrim=start={}:end={},asetpts=PTS-STARTPTS",
                fmt_sec(seg_source_in),
                fmt_sec(seg_source_out)
            );
            if !v.tempo_chain.is_empty() {
                segment.push(',');
                segment.push_str(&v.tempo_chain);
            }
            if v.volume_lane.is_empty() && clip_volume_lane_abs.is_empty() {
                segment.push_str(&format!(",volume={}", fmt_coeff(gain)));
            } else {
                segment.push(',');
                segment.push_str(&automation_volume_filter_with_clip_lane(
                    f64::from(gain),
                    &v.volume_lane,
                    &clip_volume_lane_abs,
                    seg_start,
                    seg_duration,
                ));
            }
            if v.pan_lane.is_empty() && clip_pan_lane_abs.is_empty() {
                segment.push_str(&format!(
                    ",pan=stereo|FL={}*FL|FR={}*FR",
                    fmt_coeff(v.left_gain),
                    fmt_coeff(v.right_gain)
                ));
            } else {
                // Constant per sub-segment, sampled at its
                // midpoint (documented step approximation). Both
                // pan lanes present: the clip and track panners
                // are series stages in web, so their per-channel
                // gains multiply; a single lane replaces `pan`.
                let midpoint = seg_start + seg_duration / 2.0;
                let (left_gain, right_gain) = match (
                    v.pan_lane.is_empty(),
                    clip_pan_lane_abs.is_empty(),
                ) {
                    (false, false) => {
                        let (track_left, track_right) =
                            pan_segment_gains(sample_automation_lane(&v.pan_lane, midpoint));
                        let (clip_left, clip_right) = pan_segment_gains(
                            sample_automation_lane(&clip_pan_lane_abs, midpoint),
                        );
                        (track_left * clip_left, track_right * clip_right)
                    }
                    (false, true) => {
                        pan_segment_gains(sample_automation_lane(&v.pan_lane, midpoint))
                    }
                    _ => pan_segment_gains(sample_automation_lane(
                        &clip_pan_lane_abs,
                        midpoint,
                    )),
                };
                segment.push_str(&format!(
                    ",pan=stereo|FL={}*FL|FR={}*FR",
                    fmt_coeff(left_gain as f32),
                    fmt_coeff(right_gain as f32)
                ));
            }
            // Fades land on the first/last sub-segment only,
            // clamped to its length (whole-clip: the legacy
            // strings verbatim, fade <= effective duration).
            if clip.fade_in_sec > 0.0 && seg_index == 0 {
                let fade_duration = clip.fade_in_sec.min(seg_duration);
                if fade_duration > 0.0 {
                    segment.push_str(&format!(
                        ",afade=t=in:st=0:d={}",
                        fmt_sec(fade_duration)
                    ));
                }
            }
            if clip.fade_out_sec > 0.0 && seg_index == last_seg_index {
                let fade_duration = clip.fade_out_sec.min(seg_duration);
                if fade_duration > 0.0 {
                    let fade_out_start = (seg_duration - fade_duration).max(0.0);
                    segment.push_str(&format!(
                        ",afade=t=out:st={}:d={}",
                        fmt_sec(fade_out_start),
                        fmt_sec(fade_duration)
                    ));
                }
            }
            // Track rack FX (S1): after volume/pan/fades, before
            // placement — on every pan-split sub-segment alike.
            if let Some(chain) = &v.track_fx_chain {
                segment.push(',');
                segment.push_str(chain);
            }
            let delay_ms = if seg_index == 0 {
                v.delay_ms
            } else {
                (seg_start * 1000.0).round() as i64
            };
            let label = next_label;
            next_label += 1;
            segment.push_str(&format!(
                ",adelay={}|{}[a{label}]",
                delay_ms, delay_ms
            ));
            segments.push(segment);
        }
    }

    let mut graph = segments.join(";");
    graph.push(';');
    for label in 0..next_label {
        graph.push_str(&format!("[a{label}]"));
    }
    graph.push_str(&format!("amix=inputs={next_label}:duration=longest:normalize=0"));
    // Master rack FX (S1): once, after the mix and before the
    // final brick-wall limiter.
    if let Some(chain) = &master_fx_chain {
        graph.push(',');
        graph.push_str(chain);
    }
    graph.push_str(&format!(
        ",alimiter=limit=0.99,apad,atrim=end={},aresample={OUTPUT_SAMPLE_RATE_HZ}[aout]",
        fmt_sec(max_timeline_end)
    ));

    let mut args: Vec<OsString> = Vec::new();
    // Overwrite prompt safety, mirroring `export::build_ffmpeg_args`.
    args.push(OsString::from("-y"));
    for clip in clips {
        // T850/F1: repeated before each `-i` (per-input options), file
        // inputs only.
        args.push(OsString::from("-protocol_whitelist"));
        args.push(OsString::from("file"));
        args.push(OsString::from("-i"));
        args.push(clip.source.as_os_str().to_os_string());
    }
    args.push(OsString::from("-filter_complex"));
    args.push(OsString::from(graph));
    args.push(OsString::from("-map"));
    args.push(OsString::from("[aout]"));
    args.push(OsString::from("-c:a"));
    args.push(OsString::from("pcm_s16le"));
    args.push(OsString::from("-f"));
    args.push(OsString::from("wav"));
    args.push(output_wav.as_os_str().to_os_string());
    Ok(args)
}

/// Last ~500 bytes of an ffmpeg stderr capture, lossy-decoded and
/// single-lined for inclusion in an error string: trim, advance past
/// any multi-byte char the cut lands inside (never panics on a
/// mid-char cut), then collapse whitespace runs to single spaces.
/// Mirrors editor-core's `ffmpeg::stderr_tail` at a 500-byte budget.
fn mixdown_stderr_tail(stderr: &[u8]) -> String {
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

/// Run the timeline mixdown as a subprocess: render `clips` with the
/// explicit `ffmpeg` binary into the WAV at `output_wav` (see
/// [`build_timeline_mixdown_args`] for the argv shape).
///
/// The argv comes verbatim from [`build_timeline_mixdown_args`] and
/// its `Err` propagates first, so invalid clips (or an empty
/// `output_wav`) fail before any filesystem existence check or spawn.
/// `ffmpeg` is then checked with `ffmpeg.exists()` before spawning,
/// mirroring the editor-core loudnorm runner convention, so a missing
/// binary deterministically yields `Err("ffmpeg not found: {path}")`
/// instead of a platform spawn-error string; callers must therefore
/// pass a path that exists (a bare `"ffmpeg"` resolved only via
/// `PATH` fails this check). The child is spawned with stdin and
/// stdout nulled (so an overwrite prompt from ffmpeg gets EOF instead
/// of hanging on a terminal) and stderr piped, then waited on via
/// `wait_with_output` (with `CREATE_NO_WINDOW` on Windows, like the
/// rest of the desktop shell's spawns); a spawn failure maps to
/// `Err("failed to run ffmpeg at {path}: {e}")`, a wait failure to
/// `Err("failed to wait for ffmpeg at {path}: {e}")`, and a nonzero
/// exit to an error carrying the last 500 bytes of stderr via
/// [`mixdown_stderr_tail`] (empty stderr keeps the exit status in the
/// message). A zero exit is only `Ok(())` when `output_wav` now exists
/// as a non-empty regular file: a missing, empty, or non-file output
/// is an `Err` naming the path. Paths travel as `OsString` argv
/// elements from the builder, so there is no UTF-8 constraint on them
/// (unlike the loudnorm runners, whose builders take `&str`). No path
/// through this function panics.
pub fn run_mixdown_stage(
    ffmpeg: &Path,
    clips: &[MixdownClip],
    output_wav: &Path,
) -> Result<(), String> {
    let args = build_timeline_mixdown_args(clips, output_wav)?;
    if !ffmpeg.exists() {
        return Err(format!("ffmpeg not found: {}", ffmpeg.display()));
    }
    let mut command = Command::new(ffmpeg);
    command
        .args(args.iter().map(|arg| arg.as_os_str()))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW, like the rest of the desktop shell's
        // spawns: a console-less GUI process must not flash a
        // terminal.
        command.creation_flags(0x0800_0000);
    }
    let mut child = command
        .spawn()
        .map_err(|e| format!("failed to run ffmpeg at {}: {e}", ffmpeg.display()))?;
    let waited = child
        .wait_with_output()
        .map_err(|e| format!("failed to wait for ffmpeg at {}: {e}", ffmpeg.display()))?;
    if !waited.status.success() {
        let tail = mixdown_stderr_tail(&waited.stderr);
        return Err(if tail.is_empty() {
            format!("ffmpeg mixdown failed with {}", waited.status)
        } else {
            format!("ffmpeg mixdown failed with {}: {tail}", waited.status)
        });
    }
    match std::fs::metadata(output_wav) {
        Ok(meta) if meta.is_file() && meta.len() > 0 => Ok(()),
        Ok(meta) if meta.is_file() => Err(format!(
            "ffmpeg mixdown produced empty output: {}",
            output_wav.display()
        )),
        Ok(_) => Err(format!(
            "ffmpeg mixdown output is not a file: {}",
            output_wav.display()
        )),
        Err(e) => Err(format!(
            "ffmpeg mixdown did not produce output {}: {e}",
            output_wav.display()
        )),
    }
}

/// Observed variant of [`run_mixdown_stage`] (stage `'mixdown'`,
/// EXPORT-RUNNER-INTEGRATION-SPEC §6/§7): same builder-first, then
/// exists-check order as the plain runner, but the spawn goes through
/// the shared `crate::export::spawn_with_progress` mechanics, so
/// `observer` receives stage-local progress fractions and setting
/// `observer.cancelled` kills and reaps the child at the next poll.
/// The progress denominator is computed here from `clips` -- the
/// furthest timeline end ([`MixdownClip::timeline_end_sec`]) -- since
/// this signature takes no `duration_sec`.
///
/// Error naming differs from the plain runner's deliberately: every
/// failure here is `stage 'mixdown': `-prefixed exactly once (§8),
/// including the not-found, spawn, nonzero-exit (500-byte stderr tail),
/// and output-verify errors -- the verify step is the shared
/// [`crate::export::check_output_file`] wording, not
/// [`run_mixdown_stage`]'s mixdown-specific empty/non-file messages.
/// Cancellation is the one exception: a pre-set `observer.cancelled`
/// (checked before the builder, so also before any spawn) or a flag
/// raised mid-run yields the bare `export cancelled`
/// (`crate::export::STAGE_CANCELLED_ERROR`, §8 "[no prefix; §7]") and,
/// for a pre-set flag, no output file. The plain runner is unchanged
/// (golden-pinned errors), so this variant duplicates its
/// builder/exists prefix rather than delegating through a noop
/// observer (accepted tradeoff).
pub fn run_mixdown_stage_observed(
    ffmpeg: &Path,
    clips: &[MixdownClip],
    output_wav: &Path,
    observer: &crate::export::StageObserver,
) -> Result<(), String> {
    if observer.is_cancelled() {
        return Err(crate::export::STAGE_CANCELLED_ERROR.to_string());
    }
    let args = build_timeline_mixdown_args(clips, output_wav)
        .map_err(|e| format!("stage 'mixdown': {e}"))?;
    if !ffmpeg.exists() {
        return Err(format!(
            "stage 'mixdown': ffmpeg not found: {}",
            ffmpeg.display()
        ));
    }
    let duration_sec = clips
        .iter()
        .map(|clip| clip.timeline_end_sec())
        .fold(0.0f64, f64::max);
    crate::export::spawn_with_progress(
        ffmpeg,
        &args,
        output_wav,
        observer,
        duration_sec,
        "mixdown",
    )
}

// --- Typed-model extraction (Phase 1b extractor) -----------------------------
//
// The functions below snapshot a `model::Project` into the flat
// `MixdownClip` list the builder above consumes. They read the typed
// model directly — never the mixer panel mirror
// (`mixer::effective_linear_gain` encodes a rule that omits solo-safe
// and lists audio tracks only, design discrepancy #2).

/// Clamp one linear gain source into `0.0..=4.0` (the model's rack /
/// editor volume range): finite values clamp, non-finite values fall
/// back to unity (`1.0`, the `Clip.volume` / `0` dB default, mirroring
/// the model load-repair gain sanitizer).
fn extractor_clamped_gain(value: f64) -> f64 {
    if value.is_finite() {
        value.clamp(0.0, 4.0)
    } else {
        1.0
    }
}

/// One rack's linear volume gain: `AudioRack.volume` clamped via
/// [`extractor_clamped_gain`], with an absent rack or absent `volume`
/// reading as unity (`None` = unity, per the model field).
fn extractor_rack_gain(rack: Option<&model::AudioRack>) -> f64 {
    rack.and_then(|rack| rack.volume)
        .map_or(1.0, extractor_clamped_gain)
}

/// One rack's FX filter-chain segment (S1, T2887 audit): the
/// existing pure builder
/// `crate::audio_rack::audio_fx_filter_chain` over the model rack
/// converted with `crate::audio_rack::rack_view_from_model`
/// (enabled slots in rack order; bypassed slots, the sixteen
/// unmappable kinds and unknown kinds contribute nothing — see
/// that builder's docs for the per-kind mapping and its limits).
/// `None` for an absent rack or a rack with no contributing
/// effect, which renders byte-identically to no rack FX. The
/// extractor holds `&Track`/`&Timeline` directly (a
/// `model::Project`, not a `ProjectFile`), so it converts the
/// rack it already has instead of the id-lookup helpers
/// `rack_view_for_track` / `rack_view_for_master`.
fn extractor_rack_fx_chain(rack: Option<&model::AudioRack>) -> Option<String> {
    rack.and_then(|rack| {
        crate::audio_rack::audio_fx_filter_chain(&crate::audio_rack::rack_view_from_model(rack))
    })
}

/// Sanitize a model time/length into a non-negative one: finite
/// positive values are kept verbatim, everything else (`0`, negative,
/// `-0.0`, non-finite) becomes `0.0`. Same rule as
/// the model load-repair time sanitizer.
fn extractor_non_negative_time(value: f64) -> f64 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        0.0
    }
}

/// Sanitized clip playback speed. Source: `Clip.speed`
/// (`Option<f64>`; `None` = `1.0`). Web takes `|speed|` with
/// non-finite/`0` falling back to `1`
/// (`audio-engine.ts:538`), so the magnitude is used here too — the
/// flat [`MixdownClip`] has no reverse field, so a negative speed or
/// `Clip.reversed` direction is *not* represented (documented Phase-1b
/// limitation). The magnitude is then clamped into this module's
/// builder range [`MIN_SPEED`]..=[`MAX_SPEED`] (`0.25..=4.0`, the
/// [`atempo_chain`] range) so extracted clips validate downstream;
/// this deliberately differs from `speed::clamp_rate`'s `0.1` floor.
/// `Clip.speed_keyframes`, when present, are ignored: only this base
/// speed is used (ramp integration is deferred; see the extractor
/// docs).
fn extractor_speed(clip: &model::Clip) -> f64 {
    let magnitude = match clip.speed {
        Some(speed) if speed.is_finite() && speed != 0.0 => speed.abs(),
        _ => 1.0,
    };
    magnitude.clamp(MIN_SPEED, MAX_SPEED)
}

/// The clip's own pan from its effects, porting web
/// `getPanFromAudioEffects` (`audio-effect-routing.ts:50-65`): the
/// first *enabled* effect of type `"pan"` whose `params.value` is a
/// number, clamped to `-1.0..=1.0`; non-finite reads as `0.0` and no
/// such effect reads as `0.0`. The searched list mirrors web
/// `createClipRenderInfo` (`audio-engine.ts:543-546`): `audioEffects`
/// when non-empty, else the legacy `effects` list. The native `Clip`
/// has no scalar pan field, so this effect is the only per-clip pan
/// source.
fn extractor_clip_pan(clip: &model::Clip) -> f32 {
    let effects: &[model::Effect] = if clip.audio_effects.is_empty() {
        &clip.effects
    } else {
        &clip.audio_effects
    };
    for effect in effects {
        if !effect.enabled || effect.effect_type != "pan" {
            continue;
        }
        if let Some(serde_json::Value::Number(number)) = effect.params.get("value") {
            if let Some(value) = number.as_f64() {
                return if value.is_finite() {
                    value.clamp(-1.0, 1.0) as f32
                } else {
                    0.0
                };
            }
        }
    }
    0.0
}

/// The single pan for one extracted clip. Source precedence (Phase-1b
/// adaptation): the track rack's `AudioRack.pan` (`Option<f64>`,
/// clamped `-1.0..=1.0`) when present and finite, else the clip pan
/// effect ([`extractor_clip_pan`]), else `0.0`. Web keeps clip pan
/// and track-rack pan as two sequential stereo panners; the flat
/// T1207 [`MixdownClip`] carries one pan, so the track value winning
/// is a documented lossy fold, not web parity.
fn extractor_track_pan(track: &model::Track, clip: &model::Clip) -> f32 {
    if let Some(pan) = track.audio_rack.as_ref().and_then(|rack| rack.pan) {
        if pan.is_finite() {
            return pan.clamp(-1.0, 1.0) as f32;
        }
    }
    extractor_clip_pan(clip)
}

/// The rack pan alone (no clip-effect fallback), clamped
/// `-1.0..=1.0`: the base web's track pan schedule anchors its
/// pre-first-point ramp to (`rackPan(rack)`, default `0.0`).
/// Non-finite/absent reads as `0.0` (centre).
fn extractor_rack_pan_base(track: &model::Track) -> f64 {
    match track.audio_rack.as_ref().and_then(|rack| rack.pan) {
        Some(pan) if pan.is_finite() => {
            let clamped = pan.clamp(AUTOMATION_PAN_MIN, AUTOMATION_PAN_MAX);
            if clamped == 0.0 {
                0.0
            } else {
                clamped
            }
        }
        _ => 0.0,
    }
}

/// Prepend the web schedule's `(0, anchor)` base point to a
/// sanitized lane (Phase 2), unless the first point is already
/// within [`AUTOMATION_LANE_EPS_SEC`] of `0` (then it wins at
/// `0`, as the web exact-point hit does). With the anchor, the
/// builder's ends-held sampling of the stored lane reproduces
/// the web envelope exactly: `scheduleVolumeAutomationOnGain` /
/// `schedulePanAutomationOnParam` evaluate the lane with the
/// rack value as the value at time `0` and linearly interpolate
/// from there to the first point (`getAutomationValueAtTime` /
/// `getPanAutomationValueAtTime` seed `previous = {0, base}`),
/// linear between points, holding the last value after it.
/// `anchor` is clamped into `min..=max` defensively.
fn anchor_automation_lane(
    mut points: AutomationLane,
    anchor: f64,
    min: f64,
    max: f64,
) -> AutomationLane {
    let anchor = anchor.clamp(min, max);
    let anchor = if anchor == 0.0 { 0.0 } else { anchor };
    if points
        .first()
        .is_some_and(|first| first.0 > AUTOMATION_LANE_EPS_SEC)
    {
        points.insert(0, (0.0, anchor));
    }
    points
}

/// One stored lane's points as `(time, value)` tuples (the
/// pre-sanitization snapshot shared by the track and clip lane
/// extractors); `None` stays `None`.
fn extractor_lane_tuples(
    points: &Option<Vec<model::AutomationPoint>>,
) -> Option<AutomationLane> {
    points.as_ref().map(|points| {
        points
            .iter()
            .map(|point| (point.time, point.value))
            .collect::<AutomationLane>()
    })
}

/// Extractor lane pair: `(volume, pan)` lanes (`None` = absent).
type AutomationLanePair = (Option<AutomationLane>, Option<AutomationLane>);

/// One track's effective automation lanes for extraction
/// (Phase 2): `track.automation` volume/pan lanes, sanitized
/// (`f64` mirror of the timeline/web lane rules), with the web
/// `(0, rack)` anchor prepended (see [`anchor_automation_lane`]:
/// `volume_anchor` is the track rack gain, `pan_anchor` the
/// rack pan). `automation_mode == Some("off")` disables both
/// lanes entirely (web `effectiveTrackAutomation`: absent mode
/// defaults to `"read"` and every other stored mode plays the
/// lanes — the model field is an open `Option<String>` with
/// values `"off" | "read" | "write" | "touch" | "latch"`, and
/// only the exact `"off"` stops playback). Absent lanes and
/// lanes that sanitize to empty yield `None` (lane absent).
/// Returns `(volume, pan)`.
fn extractor_track_automation_lanes(
    track: &model::Track,
    volume_anchor: f64,
    pan_anchor: f64,
) -> AutomationLanePair {
    if track.automation_mode.as_deref() == Some("off") {
        return (None, None);
    }
    let Some(automation) = &track.automation else {
        return (None, None);
    };
    let volume_points = extractor_lane_tuples(&automation.volume);
    let volume_lane = sanitize_automation_lane(
        volume_points.as_deref(),
        AUTOMATION_VOLUME_MIN,
        AUTOMATION_VOLUME_MAX,
    );
    let volume = if volume_lane.is_empty() {
        None
    } else {
        Some(anchor_automation_lane(
            volume_lane,
            volume_anchor,
            AUTOMATION_VOLUME_MIN,
            AUTOMATION_VOLUME_MAX,
        ))
    };
    let pan_points = extractor_lane_tuples(&automation.pan);
    let pan_lane = sanitize_automation_lane(
        pan_points.as_deref(),
        AUTOMATION_PAN_MIN,
        AUTOMATION_PAN_MAX,
    );
    let pan = if pan_lane.is_empty() {
        None
    } else {
        Some(anchor_automation_lane(
            pan_lane,
            pan_anchor,
            AUTOMATION_PAN_MIN,
            AUTOMATION_PAN_MAX,
        ))
    };
    (volume, pan)
}

/// One clip's own automation lanes for extraction:
/// `clip.automation` volume/pan lanes, sanitized like the track
/// lanes and kept in their stored *clip-local* timeline domain
/// (`0` = the clip's first timeline second — the web
/// `clipOffset` domain `scheduleVolumeAutomationOnGain` /
/// `schedulePanAutomationOnParam` are called with, so no
/// `start_time` offset is applied here; the builder maps them
/// to absolute seconds). Each lane carries the web schedule's
/// `(0, base)` anchor (see [`anchor_automation_lane`]):
/// `volume_anchor` is the sanitized clip volume
/// ([`extractor_clamped_gain`] of `Clip.volume`, the
/// `baseVolume` the web gain node is seeded with) and the pan
/// anchor is the clip pan effect value ([`extractor_clip_pan`],
/// the web `basePan`). Absent lanes and lanes that sanitize to
/// empty yield `None` (lane absent, legacy gain/pan). This fn
/// returns the direct lanes only: web's linked-clip fallback
/// (`resolveClipVolumeAutomation` /
/// `resolveClipPanAutomation` in `clip-audio-resolution.ts`) is
/// not read, mirroring this extractor's direct-only clip
/// pan/gain sourcing — but the volume lane's live-ducking
/// overlay IS read, synthesized read-time onto this lane by
/// [`extractor_clip_volume_with_live_ducking`] in the extractor
/// impl (T3085 L2). Returns `(volume, pan)`.
fn extractor_clip_automation_lanes(
    clip: &model::Clip,
    volume_anchor: f64,
) -> AutomationLanePair {
    let Some(automation) = &clip.automation else {
        return (None, None);
    };
    let volume_points = extractor_lane_tuples(&automation.volume);
    let volume_lane = sanitize_automation_lane(
        volume_points.as_deref(),
        AUTOMATION_VOLUME_MIN,
        AUTOMATION_VOLUME_MAX,
    );
    let volume = if volume_lane.is_empty() {
        None
    } else {
        Some(anchor_automation_lane(
            volume_lane,
            volume_anchor,
            AUTOMATION_VOLUME_MIN,
            AUTOMATION_VOLUME_MAX,
        ))
    };
    let pan_points = extractor_lane_tuples(&automation.pan);
    let pan_lane = sanitize_automation_lane(
        pan_points.as_deref(),
        AUTOMATION_PAN_MIN,
        AUTOMATION_PAN_MAX,
    );
    let pan = if pan_lane.is_empty() {
        None
    } else {
        Some(anchor_automation_lane(
            pan_lane,
            f64::from(extractor_clip_pan(clip)),
            AUTOMATION_PAN_MIN,
            AUTOMATION_PAN_MAX,
        ))
    };
    (volume, pan)
}

/// One clip's volume lane with read-time live ducking applied
/// (T3085 L2; audit §4) — web `resolveClipVolumeAutomation`'s
/// `applyLiveDuckingToLane(clip, timeline, baseLane)`
/// (`clip-audio-resolution.ts:121-125`, `live-ducking.ts:130-155`)
/// over the direct lane from [`extractor_clip_automation_lanes`]:
/// when `clip.metadata.liveDucking` parses
/// ([`ducking::live_ducking_settings`]), the ducking envelope
/// from the dialogue spans in `dialogue_sources` (computed once
/// per extraction over the full/original tracks, the clip
/// itself excluded by id) is *multiplied* into the stored lane
/// — or into the scalar `clip_gain` when the clip has no stored
/// lane — via [`ducking::apply_ducking_to_lane`], then
/// extractor-sanitized/anchored like a direct lane. Precedence
/// is the literal web multiply (audit decision D1(i)): a baked
/// lane and a live config stack exactly as web resolves them;
/// synthesis is read-time only and never mutates the stored
/// lane or any ducking record. The clip window is the emitted
/// one (`extractor_non_negative_time(clip.start_time)`,
/// validated `clip.duration`), so synthesized local times align
/// with the builder's `timeline_start_sec + local` mapping.
/// Absent/disabled/malformed config, no dialogue spans, or no
/// plateau overlap ([`ducking::has_plateau_overlap`]) returns
/// `direct_volume` untouched — byte-identical argv/hash to the
/// pre-L2 extractor. The pan lane is never touched here; web's
/// linked-clip fallback remains unimplemented (documented
/// divergence, unchanged).
fn extractor_clip_volume_with_live_ducking(
    clip: &model::Clip,
    clip_gain: f64,
    direct_volume: Option<AutomationLane>,
    dialogue_sources: &[(f64, f64, String)],
) -> Option<AutomationLane> {
    let Some(settings) = ducking::live_ducking_settings(clip.metadata.as_ref()) else {
        return direct_volume;
    };
    let spans: Vec<(f64, f64)> = dialogue_sources
        .iter()
        .filter(|(_, _, source_id)| source_id.as_str() != clip.id.as_str())
        .map(|(start, end, _)| (*start, *end))
        .collect();
    if spans.is_empty() {
        return direct_volume;
    }
    let clip_start_sec = extractor_non_negative_time(clip.start_time);
    let extents = ducking::compute_ducking_extents(&spans, &settings);
    if !ducking::has_plateau_overlap(&extents, clip_start_sec, clip.duration) {
        return direct_volume;
    }
    let stored = clip
        .automation
        .as_ref()
        .and_then(|automation| extractor_lane_tuples(&automation.volume))
        .unwrap_or_default();
    let synthesized = sanitize_automation_lane(
        Some(&ducking::apply_ducking_to_lane(
            &stored,
            clip_gain,
            &extents,
            clip_start_sec,
            clip.duration,
            &settings,
        )),
        AUTOMATION_VOLUME_MIN,
        AUTOMATION_VOLUME_MAX,
    );
    if synthesized.is_empty() {
        return direct_volume;
    }
    Some(anchor_automation_lane(
        synthesized,
        clip_gain,
        AUTOMATION_VOLUME_MIN,
        AUTOMATION_VOLUME_MAX,
    ))
}

/// Whether a media item can contribute audio, porting web
/// `mediaHasAudio` (`timeline-items.ts:92-100`) over the native
/// `MediaItem.metadata`: an explicit `has_audio` wins; an `Audio`
/// item is capable; a `Video` item is capable iff
/// `channels > 0 || sample_rate > 0`; anything else (image) is not.
fn extractor_media_has_audio(item: &model::MediaItem) -> bool {
    if let Some(has_audio) = item.metadata.has_audio {
        return has_audio;
    }
    match item.media_type {
        model::MediaType::Audio => true,
        model::MediaType::Video => item.metadata.channels > 0 || item.metadata.sample_rate > 0,
        model::MediaType::Image => false,
    }
}

/// Whether one clip is audio-capable for audibility purposes. When
/// the clip's media item is present in `project.media_library` the
/// web capability rule ([`extractor_media_has_audio`]) decides,
/// regardless of track type (a video track carrying audio-capable
/// media contributes). When the item is absent there is no library
/// metadata to decide with, so the track type decides instead
/// (spec §4.3 / §13.5, T1555): only an audio track
/// (`TrackType::Audio`) is capable, with the caller's `media_paths`
/// resolver as gatekeeper there; a clip absent from the library on
/// any other track type is NOT capable. `model::TrackType` is a
/// non-optional enum (`Video`/`Audio`/`Image`/`Text`/`Graphics`)
/// with no missing/unknown variant, so every non-`Audio` variant
/// takes the not-capable branch. This mirrors the T1555 defense
/// filter in `crate::export`, which is left in place unchanged.
fn extractor_clip_is_audio_capable(
    project: &model::Project,
    track_type: model::TrackType,
    clip: &model::Clip,
) -> bool {
    match project
        .media_library
        .items
        .iter()
        .find(|item| item.id == clip.media_id)
    {
        Some(item) => extractor_media_has_audio(item),
        None => track_type == model::TrackType::Audio,
    }
}

/// Result of the counting extractors: `(clips, skipped)`, where
/// `skipped` counts the candidates not emitted (see
/// [`mixdown_clips_from_project_with_skipped`] for the exact rules).
pub type MixdownClipsWithSkipped = (Vec<MixdownClip>, usize);

/// Extract [`MixdownClip`]s from a typed project, also counting the
/// candidate clips that were skipped (see below). Tracks are iterated
/// in timeline order and clips in their stored track order (no
/// re-sorting by start time); the result feeds
/// [`build_timeline_mixdown_args`] directly.
///
/// Audibility (web rule, design §4.2.2 — *not* the native mixer
/// mirror, which omits solo-safe and considers audio tracks only):
/// hidden tracks never contribute and never count toward solo;
/// `any_solo` is any non-hidden track with `solo` set *and* at least
/// one audio-capable clip (`audio-engine.ts:375-377` — a soloed track
/// with no audio silences nothing; a *muted* solo track still counts,
/// matching web); a track is then audible iff
/// `!muted && (!any_solo || solo || solo_safe == Some(true))`
/// (`track-audibility.ts:27-31`). All track types are considered
/// for library-present media — capability decides what contributes,
/// not `TrackType`. For library-absent media the track type does
/// decide: only `TrackType::Audio` is capable (see
/// [`extractor_clip_is_audio_capable`]).
///
/// Per-field sources, each adapted to the flat [`MixdownClip`]:
///
/// - `gain`: the linear product `clip.volume × track rack volume ×
///   master rack volume`, cast to `f32` — except when a track
///   volume-automation lane is present (Phase 2, see below), where
///   the track factor drops out (`clip.volume × master` only) and
///   the lane envelope carries the track stage, and except when a
///   clip volume-automation lane is present (direct or
///   live-ducking-synthesized, T3085 L2), where the clip
///   factor likewise drops out (both lanes present: master only;
///   the two lane envelopes multiply through in the builder).
///   `Clip.volume` is a
///   linear `f64` (serde default `1.0`); track gain is
///   `Track.audio_rack.volume` and master gain is
///   `Timeline.master_audio_rack.volume` (both `Option<f64>` linear
///   `0..4`, `None`/absent rack = unity). Every factor is clamped to
///   `0.0..=4.0` with non-finite → `1.0`
///   ([`extractor_clamped_gain`]). Web keeps these as separate nodes;
///   the flat clip folds them into one product.
///   [`mixdown_clips_from_project_with_master_override`] replaces
///   only the master factor (sanitized the same way); this function
///   and [`mixdown_clips_from_project`] delegate with `None`, i.e.
///   the baked master behaviour above, byte-identical.
/// - `pan`: track rack `pan` when present and finite, else the clip's
///   `"pan"` effect value, else `0.0` ([`extractor_track_pan`]) —
///   still carried verbatim when a pan lane is present, but the
///   builder then ignores it in favour of the lane(s) (Phase 2:
///   a track pan lane replaces this track-rack stage, a clip pan
///   lane replaces the clip stage, both multiply per segment).
/// - `track_fx_chain` / `master_fx_chain` (S1, T2887 audit): the
///   rack FX segment from [`extractor_rack_fx_chain`] — the track
///   rack's chain for `track_fx_chain`, the master rack's chain
///   duplicated onto every clip for `master_fx_chain` (the builder
///   splices it once post-`amix`). `None` when the rack is absent
///   or no enabled effect maps (bypassed/unmappable/unknown slots
///   and neutral gain/EQ stages are already omitted by the
///   builder), rendering byte-identically to the pre-rack
///   extractor.
/// - `automation_volume` / `automation_pan` (Phase 2):
///   `Track.automation` lanes (absolute linear volume `0..=4`,
///   rest `1.0`; pan `-1..=1`, rest `0.0`), sanitized and — per
///   web's schedule, which ramps from the rack value at timeline
///   `0` to the first point — anchored with a synthetic
///   `(0.0, rack)` point when the first point is over 1ms in
///   (rack volume for volume, rack pan for pan; see
///   [`extractor_track_automation_lanes`]). `automation_mode`
///   exactly `"off"` disables both lanes (absent mode = `"read"`,
///   plays). A present volume lane excludes the track factor
///   from `gain` above (the lane *replaces* the rack fader);
///   a present pan lane replaces the rack pan stage in the
///   builder (constant per sub-segment — the documented step).
///   Absent/empty lanes yield `None` and the legacy gain/pan.
/// - `clip_automation_volume` / `clip_automation_pan`:
///   `Clip.automation` lanes (absolute linear volume `0..=4`,
///   rest `1.0`; pan `-1..=1`, rest `0.0`), sanitized and kept in
///   clip-local timeline seconds (`0` = the clip's first
///   timeline second, post-speed; no `Clip.start_time` offset —
///   see [`extractor_clip_automation_lanes`] and the field
///   docs), anchored with a synthetic `(0.0, base)` point when
///   the first point is over 1ms in (sanitized `Clip.volume` for
///   volume, the clip pan effect for pan — the web clip-node
///   bases). A present clip volume lane excludes the clip
///   factor from `gain` above (it *replaces* `Clip.volume` on
///   the clip node, then multiplies through the track lane in
///   the builder); a present clip pan lane replaces the clip
///   pan stage in the builder (multiplying through the track
///   pan lane when both are present). Absent/empty lanes yield
///   `None` and the legacy gain/pan. Web's linked-clip fallback
///   is not read. Live ducking IS read (T3085 L2): a clip whose
///   `metadata.liveDucking` parses to enabled settings (web
///   `enabled !== false`, per-field defaults/clamps — see
///   [`ducking::live_ducking_settings`]) gets a synthesized
///   volume lane: the stored lane (or scalar `Clip.volume` when
///   it has none) multiplied by the ducking envelope of the
///   dialogue spans over the full timeline tracks — for stems,
///   the ORIGINAL project's tracks, so a stem keeps its duck
///   (web `bakeLiveDucking` precedent) — with the clip itself
///   excluded as a source and a plateau-overlap gate. This is
///   the literal web multiply (decision D1(i)): a baked lane
///   and a live config stack exactly as web resolves them;
///   synthesis is read-time only. Absent/disabled/malformed
///   config or no plateau overlap returns the direct lane
///   byte-identically, and a synthesized lane excludes the
///   clip factor from `gain` exactly like a direct lane.
/// - `fade_in_sec` / `fade_out_sec`: `Clip.fade.fade_in` /
///   `fade_out` (seconds, timeline domain), sanitized to finite
///   positive-or-zero via [`extractor_non_negative_time`]; an absent
///   `Clip.fade` reads as `0` (no fade). `ClipFade.origin` offsets
///   and track-transition fades are *not* modelled — the builder's
///   edge `afade`s cannot express them — and over-long fades are left
///   for the builder to reject by name rather than silently shortened
///   here.
/// - `speed`: `Clip.speed` via [`extractor_speed`] (`None` → `1.0`,
///   magnitude, clamped to `0.25..=4.0`). When `speed_keyframes` are
///   present only this base speed is used; the ramp is ignored.
/// - `source_in_sec` / `source_out_sec`: `Clip.in_point` /
///   `out_point`, with `in_point` sanitized to finite non-negative
///   (negative/non-finite → `0`, mirroring `model` load repair). A
///   finite `out_point > in` is used verbatim. Otherwise (`0`,
///   `<= in`, negative, non-finite) the fallback is
///   `in + duration * speed`: model `duration` is *timeline*
///   (post-speed) seconds, so the source span is `duration × speed`
///   (web `sourceDuration = duration * speed`,
///   `audio-engine.ts:778`; `compound-audio.test.ts` in/out span =
///   `duration × speed`) — *not* `duration / speed`, which would be
///   the timeline span of a source. The fallback uses the sanitized
///   clamped speed so `(out - in) / speed == duration` holds.
/// - `timeline_start_sec`: `Clip.start_time`, sanitized to finite
///   non-negative (negative/non-finite → `0`; the source offset a
///   negative start would imply in web windowing is not applied, and
///   no render-window clamp is performed — there is no window in
///   this signature).
/// - `source`: `media_paths(clip.media_id)`.
///
/// Capability: a clip whose library media item is present and not
/// audio-capable ([`extractor_media_has_audio`]) contributes nothing,
/// whatever its track type. A clip whose media item is absent from
/// the library contributes only on an audio track
/// (`TrackType::Audio`, resolver-gated there); on any other track
/// type it is not capable and contributes nothing.
///
/// Skipped count: clips on *audible* tracks that were audio-capable
/// candidates but not emitted — `media_paths` returned `None` or an
/// empty path, the clip `duration` is non-finite/`<= 0`, or the
/// derived source span is non-finite/non-positive (overflow). Clips
/// excluded by audibility (hidden/muted/solo-suppressed) or by
/// capability are *not* counted as skipped: they were never
/// candidates.
///
/// Not read: linked-clip automation fallback
/// (see the `clip_automation_*` bullet above; live ducking IS
/// read read-time there, T3085 L2), rack effects other
/// than the six kinds `audio_fx_filter_chain` maps (S1: those six
/// *are* read, via `track_fx_chain`/`master_fx_chain`; the other
/// sixteen kinds, unknown kinds and per-effect automation are
/// skipped by that builder, never faked), clip audio effects
/// other than the pan effect, buses/sends/routing, reversed
/// playback direction, and fade origins/transitions (see above).
/// Pure:
/// reads the project and calls the resolver, mutates nothing,
/// touches no I/O.
pub fn mixdown_clips_from_project_with_skipped(
    project: &model::Project,
    media_paths: &dyn Fn(&str) -> Option<PathBuf>,
) -> MixdownClipsWithSkipped {
    mixdown_clips_from_project_with_skipped_impl(
        project,
        media_paths,
        None,
        &project.timeline.tracks,
    )
}

/// Extract [`MixdownClip`]s like
/// [`mixdown_clips_from_project_with_skipped`], but with the master
/// gain factor taken from `master_override` instead of the project's
/// baked `Timeline.master_audio_rack.volume` (PREVIEW-AUDIO-P1-SPEC
/// D2). `None` is exactly the baked behaviour above. `Some(value)`
/// goes through the same [`extractor_clamped_gain`] sanitizer as the
/// baked factor (the `f32` is widened to `f64`, which is exact):
/// finite values clamp to `0.0..=4.0`, non-finite values fall back
/// to unity (`1.0`). Preview passes `Some(1.0)` so the baked gains
/// exclude master and the live master gain can be applied once by
/// the playback callback instead of being folded in twice; master
/// fader moves then change neither these gains nor
/// [`mixdown_plan_hash`], so they never force a preview re-render.
/// The override replaces *only* the master gain factor: the
/// master rack FX chain is still carried onto every clip (and
/// hashed, and baked into the preview render by the builder) —
/// the live callback applies only the scalar gain, so nothing is
/// applied twice.
pub fn mixdown_clips_from_project_with_master_override(
    project: &model::Project,
    media_paths: &dyn Fn(&str) -> Option<PathBuf>,
    master_override: Option<f32>,
) -> MixdownClipsWithSkipped {
    mixdown_clips_from_project_with_skipped_impl(
        project,
        media_paths,
        master_override.map(f64::from),
        &project.timeline.tracks,
    )
}

/// Shared extractor body. `master_override: None` = baked master
/// rack gain (the existing wrappers' behaviour, byte-identical);
/// `Some(value)` = sanitized caller-supplied master factor.
/// `ducking_tracks` is the live-ducking dialogue context
/// (T3085 L2): the full/preview paths pass the project's own
/// tracks; the stem callers pass the ORIGINAL project's tracks
/// so filtering to one track cannot silently un-duck a stem.
fn mixdown_clips_from_project_with_skipped_impl(
    project: &model::Project,
    media_paths: &dyn Fn(&str) -> Option<PathBuf>,
    master_override: Option<f64>,
    ducking_tracks: &[model::Track],
) -> MixdownClipsWithSkipped {
    let timeline = &project.timeline;
    let master_gain = match master_override {
        Some(value) => extractor_clamped_gain(value),
        None => extractor_rack_gain(timeline.master_audio_rack.as_ref()),
    };
    // Master FX (S1): carried regardless of `master_override`
    // (which replaces only the gain factor above) and duplicated
    // onto every clip; the builder splices it once post-`amix`.
    let master_fx_chain = extractor_rack_fx_chain(timeline.master_audio_rack.as_ref());
    let any_solo = timeline.tracks.iter().any(|track| {
        !track.hidden
            && track.solo
            && track
                .clips
                .iter()
                .any(|clip| extractor_clip_is_audio_capable(project, track.track_type, clip))
    });
    // Live-ducking context (T3085 L2): dialogue spans computed
    // once from `ducking_tracks` (see the impl docs) and shared
    // by every clip's overlay, each target excluding itself by
    // source id.
    let dialogue_sources = ducking::dialogue_span_sources(ducking_tracks);

    let mut clips: Vec<MixdownClip> = Vec::new();
    let mut skipped: usize = 0;
    for track in &timeline.tracks {
        // Web audibility: !muted && (!any_solo || solo || solo_safe),
        // with hidden tracks excluded outright.
        if track.hidden
            || track.muted
            || (any_solo && !track.solo && track.solo_safe != Some(true))
        {
            continue;
        }
        let track_gain = extractor_rack_gain(track.audio_rack.as_ref());
        let track_fx_chain = extractor_rack_fx_chain(track.audio_rack.as_ref());
        let (automation_volume, automation_pan) = extractor_track_automation_lanes(
            track,
            track_gain,
            extractor_rack_pan_base(track),
        );
        for clip in &track.clips {
            if !extractor_clip_is_audio_capable(project, track.track_type, clip) {
                continue;
            }
            if !clip.duration.is_finite() || clip.duration <= 0.0 {
                skipped += 1;
                continue;
            }
            let speed = extractor_speed(clip);
            let source_in_sec = extractor_non_negative_time(clip.in_point);
            let source_out_sec = if clip.out_point.is_finite() && clip.out_point > source_in_sec {
                clip.out_point
            } else {
                source_in_sec + clip.duration * speed
            };
            if !source_out_sec.is_finite() || source_out_sec <= source_in_sec {
                skipped += 1;
                continue;
            }
            let Some(source) = media_paths(&clip.media_id) else {
                skipped += 1;
                continue;
            };
            if source.as_os_str().is_empty() {
                skipped += 1;
                continue;
            }
            // Fader interaction (Phase 2): a present track volume
            // lane *replaces* the track rack fader — the track
            // factor drops out of the folded `gain` and the lane
            // envelope (anchored at `(0, track_gain)`, see
            // `extractor_track_automation_lanes`) carries it; a
            // present clip volume lane likewise *replaces* the
            // clip volume on the clip node (anchored at
            // `(0, clip_gain)`, clip-local times), then
            // multiplies through the track envelope in the
            // builder. Master still folds in (its own downstream
            // node). Each absent lane is the legacy fold for that
            // factor, so both-absent is byte-identical.
            let clip_gain = extractor_clamped_gain(clip.volume);
            let (direct_clip_automation_volume, clip_automation_pan) =
                extractor_clip_automation_lanes(clip, clip_gain);
            // Live-ducking overlay (T3085 L2): a parseable
            // `metadata.liveDucking` synthesizes stored-lane ×
            // envelope onto the volume lane at this same splice
            // (the synthesized lane then excludes the clip factor
            // from `gain` below exactly like a direct lane);
            // every other clip keeps its direct lane untouched.
            // The pan lane is passed through unchanged.
            let clip_automation_volume = extractor_clip_volume_with_live_ducking(
                clip,
                clip_gain,
                direct_clip_automation_volume,
                &dialogue_sources,
            );
            let gain = if automation_volume.is_some() {
                if clip_automation_volume.is_some() {
                    master_gain as f32
                } else {
                    (clip_gain * master_gain) as f32
                }
            } else if clip_automation_volume.is_some() {
                (track_gain * master_gain) as f32
            } else {
                (clip_gain * track_gain * master_gain) as f32
            };
            let (fade_in_sec, fade_out_sec) = match &clip.fade {
                Some(fade) => (
                    extractor_non_negative_time(fade.fade_in),
                    extractor_non_negative_time(fade.fade_out),
                ),
                None => (0.0, 0.0),
            };
            clips.push(MixdownClip {
                source,
                source_in_sec,
                source_out_sec,
                timeline_start_sec: extractor_non_negative_time(clip.start_time),
                gain,
                pan: extractor_track_pan(track, clip),
                fade_in_sec,
                fade_out_sec,
                speed,
                automation_volume: automation_volume.clone(),
                automation_pan: automation_pan.clone(),
                clip_automation_volume,
                clip_automation_pan,
                track_fx_chain: track_fx_chain.clone(),
                master_fx_chain: master_fx_chain.clone(),
            });
        }
    }
    (clips, skipped)
}

/// Extract [`MixdownClip`]s from a typed project; see
/// [`mixdown_clips_from_project_with_skipped`] for the resolution
/// rules and the skipped-clip semantics this wrapper discards.
pub fn mixdown_clips_from_project(
    project: &model::Project,
    media_paths: &dyn Fn(&str) -> Option<PathBuf>,
) -> Vec<MixdownClip> {
    mixdown_clips_from_project_with_skipped(project, media_paths).0
}

// --- Per-track stem extraction (Migration 3.10.6, PARTIAL) -------------------
//
// `mixdown_clips_from_project_with_skipped` flattens every audible
// track into one clip list, losing which track each clip came from.
// A stem is one track's own mixdown, so the helpers below recover the
// track identity by re-running the same extractor on a project clone
// filtered to a single track. Both delegate to the shared extractor
// impl with master override `None` (the baked master gain), exactly
// like `mixdown_clips_from_project_with_skipped`.

/// Extract [`MixdownClip`]s for the single timeline track at
/// `track_index`, returning the clips and the skipped count with the
/// same semantics as [`mixdown_clips_from_project_with_skipped`]
/// (resolver misses / unusable durations on that track).
///
/// The extraction runs on a clone of `project` whose timeline holds
/// only that track, delegated to the shared extractor impl with
/// master override `None`. Consequences of the single-track clone,
/// deliberate for stem isolation (cf. web `isolateTrackStem`):
///
/// - Hidden/muted tracks still yield no clips (and no skips): a
///   single hidden/muted track is still hidden/muted.
/// - Another track's `solo` no longer suppresses this track: with
///   only this track present, `any_solo` cannot suppress it. A stem
///   therefore renders the track's own audible clips even where the
///   full mix would solo it out.
/// - Gain/pan/fade/speed/source mapping, capability, and the
///   skipped-count rules are otherwise identical to the flat
///   extractor, baked master gain included (`None` override).
///   Rack FX chains follow the same rule (S1): the filtered
///   clone keeps the master rack, so stem clips carry the track
///   chain and the (uniform) master chain like the full mix.
/// - Live ducking (T3085 L2): the dialogue context comes from
///   the ORIGINAL project's tracks, so a music stem keeps its
///   duck under dialogue on another track (web
///   `bakeLiveDucking`-before-isolating precedent, audit D2);
///   only the trigger context changes — the solo-isolation
///   semantics above are unchanged.
///
/// An out-of-range `track_index` yields `(vec![], 0)`. Pure: clones
/// the project in memory, calls the resolver, touches no I/O.
pub fn mixdown_clips_for_track(
    project: &model::Project,
    track_index: usize,
    media_paths: &dyn Fn(&str) -> Option<PathBuf>,
) -> MixdownClipsWithSkipped {
    let Some(track) = project.timeline.tracks.get(track_index) else {
        return (Vec::new(), 0);
    };
    let mut filtered = project.clone();
    filtered.timeline.tracks = vec![track.clone()];
    // Ducking context is the ORIGINAL tracks (T3085 L2/D2), not
    // the single-track clone — see the docs above.
    mixdown_clips_from_project_with_skipped_impl(
        &filtered,
        media_paths,
        None,
        &project.timeline.tracks,
    )
}

/// Extract [`MixdownClip`]s for the first timeline track whose
/// *name* is `name`, returning the clips and the skipped count with
/// the same semantics as [`mixdown_clips_for_track`] (which this
/// delegates to by the matched track's index, baked master gain
/// included).
///
/// Matching is by track `name` only (never by track `id`): both the
/// stored track name and `name` are trimmed ([`str::trim`], Unicode
/// whitespace at either edge), and the trimmed strings must then be
/// exactly equal. The comparison is case-sensitive — no case folding
/// is applied, so `"lead vocal"` does not match `"Lead Vocal"` — and
/// interior whitespace is significant (`"Lead  Vocal"` with two
/// spaces does not match `"Lead Vocal"`). An empty or whitespace-only
/// `name` therefore matches the first track whose name also trims to
/// empty, if any.
///
/// The *first* matching track in timeline order wins and is delegated
/// as-is: a later track with the same name is never consulted, even
/// when the first match yields no clips (hidden/muted, empty, or all
/// candidates skipped — see [`mixdown_clips_for_track`] for the
/// single-track consequences that apply unchanged).
///
/// No match yields `(vec![], 0)` — no clips and no skips, the same
/// shape as an out-of-range index in [`mixdown_clips_for_track`].
/// Pure: clones the project in memory (inside the delegation), calls
/// the resolver, touches no I/O.
pub fn mixdown_clips_for_track_name(
    project: &model::Project,
    name: &str,
    media_paths: &dyn Fn(&str) -> Option<PathBuf>,
) -> MixdownClipsWithSkipped {
    let trimmed_name = name.trim();
    let Some(track_index) = project
        .timeline
        .tracks
        .iter()
        .position(|track| track.name.trim() == trimmed_name)
    else {
        return (Vec::new(), 0);
    };
    mixdown_clips_for_track(project, track_index, media_paths)
}

/// One track stem: `(name, clips)`, where `name` is the track id
/// in [`stem_clips_by_track`] and the stem file name in
/// [`stem_export_plan`].
pub type MixdownStem = (String, Vec<MixdownClip>);

/// Group extracted clips by track for stem mixdowns: one
/// `(track_id, clips)` entry per timeline track that yields at
/// least one clip, in timeline order, where `track_id` is the
/// track's `id` verbatim and `clips` is that track's stem (see
/// [`mixdown_clips_for_track`] for the single-track semantics,
/// including solo isolation). Feed each entry's clips to
/// [`build_timeline_mixdown_args`] to render that stem.
///
/// Tracks yielding no clips are omitted: empty tracks, hidden or
/// muted tracks, tracks whose clips are all incapable, and tracks
/// whose candidate clips were all skipped (resolver miss / unusable
/// duration). Every returned stem therefore has at least one clip
/// (the builder still validates the clip fields). The skipped count
/// is not reported here; use [`mixdown_clips_for_track`] per track
/// index when it is needed. Pure: clones the project in memory,
/// calls the resolver, touches no I/O.
pub fn stem_clips_by_track(
    project: &model::Project,
    media_paths: &dyn Fn(&str) -> Option<PathBuf>,
) -> Vec<MixdownStem> {
    // Same single-track filtered-clone delegation as
    // `mixdown_clips_for_track`, reusing one clone buffer instead of
    // cloning the whole project per track.
    let mut filtered = project.clone();
    let mut stems: Vec<MixdownStem> = Vec::new();
    for track in &project.timeline.tracks {
        filtered.timeline.tracks = vec![track.clone()];
        // Original tracks as ducking context (T3085 L2/D2):
        // `filtered` holds only this track, which would lose
        // every dialogue trigger on other tracks.
        let (clips, _skipped) = mixdown_clips_from_project_with_skipped_impl(
            &filtered,
            media_paths,
            None,
            &project.timeline.tracks,
        );
        if !clips.is_empty() {
            stems.push((track.id.clone(), clips));
        }
    }
    stems
}

/// Build the on-disk file name for one track's stem from its track
/// name: `"{sanitized}" + "." + "{sanitized extension}"` (a bare file
/// name, no directory component — the sanitizer removes path
/// separators, so joining the result under a stem directory cannot
/// escape it). Pure: string manipulation only.
///
/// Track-name sanitization:
///
/// - The name is trimmed, then every maximal run of separator
///   characters collapses to a single `-`. Separators are whitespace
///   (so a whitespace run, including tabs/newlines, becomes one `-`),
///   control characters, and the illegal path characters
///   `/ \ : * ? " < > |`.
/// - Separator runs at either edge are dropped (no leading or
///   trailing `-` from sanitization); an interior `-` typed by the
///   user is kept verbatim, and the case of surviving characters is
///   preserved.
/// - If nothing survives sanitization (empty, whitespace-only, or
///   separators-only name) the base is `track-{track_index + 1}`
///   (1-based; the addition saturates at `usize::MAX`).
///
/// Extension sanitization: all leading `.`s are stripped, then the
/// remainder must be non-empty and all alphanumeric (Unicode) to be
/// kept, lowercased; anything else (empty, a bare `.`, or any
/// non-alphanumeric character such as the second dot in `tar.gz` or
/// `@` in `w@v`) falls back to `wav`. The output therefore always
/// carries exactly one leading dot.
pub fn stem_filename(track_name: &str, track_index: usize, extension: &str) -> String {
    let name = sanitize_track_stem(track_name, track_index);
    format!("{name}.{}", stem_extension(extension))
}

/// [`stem_filename`]'s track-name sanitizer (see its docs for the
/// documented rules).
fn sanitize_track_stem(track_name: &str, track_index: usize) -> String {
    const ILLEGAL_PATH_CHARS: [char; 9] = ['/', '\\', ':', '*', '?', '"', '<', '>', '|'];
    let mut sanitized = String::new();
    let mut in_separator_run = false;
    for ch in track_name.trim().chars() {
        if ch.is_whitespace() || ch.is_control() || ILLEGAL_PATH_CHARS.contains(&ch) {
            // Collapse the run to one `-`; a run at the start (empty
            // output so far) emits nothing.
            if !sanitized.is_empty() && !in_separator_run {
                sanitized.push('-');
            }
            in_separator_run = true;
        } else {
            sanitized.push(ch);
            in_separator_run = false;
        }
    }
    // Drop the single `-` a trailing separator run emitted. Popping
    // an empty string (separators-only name) is a no-op.
    if in_separator_run {
        sanitized.pop();
    }
    if sanitized.is_empty() {
        format!("track-{}", track_index.saturating_add(1))
    } else {
        sanitized
    }
}

/// [`stem_filename`]'s extension sanitizer, without the dot (see its
/// docs for the documented rules).
fn stem_extension(extension: &str) -> String {
    let stripped = extension.trim_start_matches('.');
    if !stripped.is_empty() && stripped.chars().all(|ch| ch.is_alphanumeric()) {
        stripped.to_lowercase()
    } else {
        "wav".to_string()
    }
}

/// Stem file names for a slice of track names, in input order: one
/// [`stem_filename`] per name (with its slice index as
/// `track_index`, so empty names fall back to `track-{i + 1}`),
/// deduplicated against every name already emitted.
///
/// The first occurrence of a file name is kept verbatim; each later
/// collision inserts ` (2)`, ` (3)`, ... before the extension
/// (`A.wav`, `A (2).wav`, `A (3).wav`), skipping any suffixed
/// candidate that was already emitted. The suffix is added after
/// sanitization and is not itself sanitized (its space would not
/// survive [`stem_filename`]). Collisions are exact string matches
/// on the final file name, so collisions created by sanitization
/// itself (`"A/B"` vs `"A-B"`) dedupe too. Pure: string
/// manipulation only.
pub fn stem_filenames(names: &[&str], extension: &str) -> Vec<String> {
    use std::collections::HashSet;
    let ext = stem_extension(extension);
    let ext_suffix = format!(".{ext}");
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<String> = Vec::with_capacity(names.len());
    for (index, name) in names.iter().enumerate() {
        let candidate = stem_filename(name, index, extension);
        if seen.insert(candidate.clone()) {
            out.push(candidate);
            continue;
        }
        // `stem_filename` guarantees the `.{ext}` suffix, so stripping
        // it cannot fail; fall back to the whole name defensively.
        let base = candidate.strip_suffix(&ext_suffix).unwrap_or(&candidate);
        let mut n = 2usize;
        loop {
            let retry = format!("{base} ({n}).{ext}");
            if seen.insert(retry.clone()) {
                out.push(retry);
                break;
            }
            n += 1;
        }
    }
    out
}

/// Stem export plan: one `(file_name, clips)` pair per stem track,
/// ready to render track-by-track (feed each `clips` to
/// [`build_timeline_mixdown_args`] with its `file_name` as the output
/// path). This composes [`stem_clips_by_track`] (the clips, keyed by
/// track `id`) with [`stem_filenames`] (the file names, derived from
/// track *names*): the stems are extracted first, each stem's track
/// `id` is looked up in `project.timeline.tracks` (first match wins)
/// to recover that track's `name`, and the resulting names are passed
/// to [`stem_filenames`] with `extension`, whose sanitization,
/// extension handling, and collision deduping (`A.wav`,
/// `A (2).wav`, ...) are inherited unchanged. The file names are then
/// zipped against the stems' clips in stem order, so a file name
/// never drifts from its track's clips.
///
/// Name lookup fallback: if no track in `project.timeline.tracks`
/// matches a stem's `id`, the `id` itself is used as the name (and
/// hence as the file-name base, after [`stem_filenames`]
/// sanitization). For stems just produced by [`stem_clips_by_track`]
/// from this same `project` the lookup always succeeds -- the ids
/// are cloned from those very tracks -- so the fallback is a
/// defensive, documented guarantee that the lookup stays total
/// rather than panicking or dropping the stem. Note this is distinct
/// from an empty matched name: a track whose `name` sanitizes away
/// falls through to [`stem_filenames`]' own `track-{i + 1}` fallback,
/// where `i` is the stem's index within this plan (not its timeline
/// track index).
///
/// Order and omission follow [`stem_clips_by_track`]: timeline order,
/// one entry per track yielding at least one clip. An empty result
/// (no tracks, or no track yields a clip) yields an empty `Vec`.
/// Pure: clones the project in memory (inside
/// [`stem_clips_by_track`]), calls the resolver, touches no I/O; the
/// caller owns turning each file name into an output path.
pub fn stem_export_plan(
    project: &model::Project,
    media_paths: &dyn Fn(&str) -> Option<PathBuf>,
    extension: &str,
) -> Vec<MixdownStem> {
    let stems = stem_clips_by_track(project, media_paths);
    if stems.is_empty() {
        return Vec::new();
    }
    let names: Vec<String> = stems
        .iter()
        .map(|(track_id, _clips)| {
            project
                .timeline
                .tracks
                .iter()
                .find(|track| track.id == *track_id)
                .map_or_else(|| track_id.clone(), |track| track.name.clone())
        })
        .collect();
    let name_refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let filenames = stem_filenames(&name_refs, extension);
    // `stem_filenames` yields exactly one file name per input name,
    // so the zip pairs every stem with its own file name.
    filenames
        .into_iter()
        .zip(stems.into_iter().map(|(_track_id, clips)| clips))
        .collect()
}

/// FNV-1a 64 offset basis (fixed forever, so hashes are stable).
const FNV1A64_OFFSET_BASIS: u64 = 0xcbf29ce484222325;
/// FNV-1a 64 prime (fixed forever, so hashes are stable).
const FNV1A64_PRIME: u64 = 0x100000001b3;

/// Feed `bytes` into a running FNV-1a 64 hash starting at `hash`:
/// per byte, xor then multiply by [`FNV1A64_PRIME`] (wrapping).
/// Local duplicate of the `effects.rs` helper (PREVIEW-AUDIO-P1-SPEC
/// D3): modules keep pure local helpers, zero coupling.
fn fnv1a64_update(mut hash: u64, bytes: &[u8]) -> u64 {
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(FNV1A64_PRIME);
    }
    hash
}

/// Deterministic FNV-1a 64 fingerprint of an extracted mixdown
/// plan: everything that would change the rendered WAV bytes, in
/// slice order (PREVIEW-AUDIO-P1-SPEC D3). Pure and total over
/// every [`MixdownClip`] — builder-invalid values (e.g. a NaN gain)
/// still hash deterministically via `to_bits`; validation remains
/// [`build_timeline_mixdown_args`]' job. This is an in-process
/// dedupe key, not a security hash; `std`'s `DefaultHasher` is
/// deliberately not used (no cross-release stability guarantee).
///
/// Byte layout (pinned by golden-vector tests; fields in this
/// exact order, joined by a single `0xFF` separator byte between
/// consecutive fields — no leading or trailing separator — the
/// `effects::preview_request_key` pattern):
///
/// 1. `clips.len() as u64`, little-endian;
/// 2. [`OUTPUT_SAMPLE_RATE_HZ`] `as u64`, little-endian;
/// 3. per clip, in slice order, each as its own field:
///    `source.as_os_str().as_encoded_bytes()` length-prefixed
///    (`u64` little-endian length + the bytes themselves, one
///    field), then `source_in_sec.to_bits()`,
///    `source_out_sec.to_bits()`, `timeline_start_sec.to_bits()`
///    and `speed.to_bits()` (each `u64` little-endian),
///    `gain.to_bits()` and `pan.to_bits()` (each `u32`
///    little-endian), `fade_in_sec.to_bits()` /
///    `fade_out_sec.to_bits()` (each `u64` little-endian), then
///    the four automation lanes (Phase 2): track volume, track
///    pan, clip volume, clip pan — for each, the lane point
///    count as `u64` little-endian (`0` for `None`/empty —
///    indistinguishable, as both render absent), followed per
///    point by `time.to_bits()` and `value.to_bits()` (each
///    `u64` little-endian, separator-joined like every other
///    field; clip-lane times hash as stored, clip-local).
///    Then the two rack FX segments (S1), track then master: each
///    as one length-prefixed field (`u64` little-endian byte
///    length + the string bytes; `None`/empty encode length `0`,
///    indistinguishable, as both render absent — the master
///    string is hashed per clip as stored, i.e. duplicated, like
///    every other per-clip field). Adding the lanes was a
///    deliberate layout change each time: the track lanes changed
///    every non-empty plan's hash (the pinned two-clip golden was
///    recomputed), appending the clip lanes did so again (golden
///    recomputed), and appending the two FX fields did so again
///    (golden recomputed), while the empty-plan hash below is
///    unchanged (the prefix is untouched).
///
/// The empty plan hashes the two prefix fields only, so
/// `mixdown_plan_hash(&[])` is the defined constant the FNV-1a of
/// `0u64` LE + `0xFF` + `48_000u64` LE from the offset basis (not
/// the bare offset basis); callers must still check emptiness
/// before treating a hash as "already rendered" (the builder
/// rejects an empty plan). Deliberately excluded: the skipped
/// count (a clip flipping to skipped shrinks the slice, flipping
/// the hash anyway), media/project ids, transport state, the live
/// master gain (excluded from the bake by
/// [`mixdown_clips_from_project_with_master_override`]), the
/// ffmpeg path, and source file contents/mtime.
pub fn mixdown_plan_hash(clips: &[MixdownClip]) -> u64 {
    const SEPARATOR: u8 = 0xFF;
    let mut hash = FNV1A64_OFFSET_BASIS;
    hash = fnv1a64_update(hash, &(clips.len() as u64).to_le_bytes());
    hash = fnv1a64_update(hash, &[SEPARATOR]);
    hash = fnv1a64_update(hash, &u64::from(OUTPUT_SAMPLE_RATE_HZ).to_le_bytes());
    for clip in clips {
        let source_bytes = clip.source.as_os_str().as_encoded_bytes();
        hash = fnv1a64_update(hash, &[SEPARATOR]);
        hash = fnv1a64_update(hash, &(source_bytes.len() as u64).to_le_bytes());
        hash = fnv1a64_update(hash, source_bytes);
        hash = fnv1a64_update(hash, &[SEPARATOR]);
        hash = fnv1a64_update(hash, &clip.source_in_sec.to_bits().to_le_bytes());
        hash = fnv1a64_update(hash, &[SEPARATOR]);
        hash = fnv1a64_update(hash, &clip.source_out_sec.to_bits().to_le_bytes());
        hash = fnv1a64_update(hash, &[SEPARATOR]);
        hash = fnv1a64_update(hash, &clip.timeline_start_sec.to_bits().to_le_bytes());
        hash = fnv1a64_update(hash, &[SEPARATOR]);
        hash = fnv1a64_update(hash, &clip.speed.to_bits().to_le_bytes());
        hash = fnv1a64_update(hash, &[SEPARATOR]);
        hash = fnv1a64_update(hash, &clip.gain.to_bits().to_le_bytes());
        hash = fnv1a64_update(hash, &[SEPARATOR]);
        hash = fnv1a64_update(hash, &clip.pan.to_bits().to_le_bytes());
        hash = fnv1a64_update(hash, &[SEPARATOR]);
        hash = fnv1a64_update(hash, &clip.fade_in_sec.to_bits().to_le_bytes());
        hash = fnv1a64_update(hash, &[SEPARATOR]);
        hash = fnv1a64_update(hash, &clip.fade_out_sec.to_bits().to_le_bytes());
        // Automation lanes (Phase 2): track volume, track pan,
        // clip volume, clip pan; count then per-point (time,
        // value) bits, separator-joined like every other field.
        // `None` and `Some(empty)` both encode count 0 — they
        // render identically (lane absent).
        for lane in [
            &clip.automation_volume,
            &clip.automation_pan,
            &clip.clip_automation_volume,
            &clip.clip_automation_pan,
        ] {
            let points: &[AutomationLanePoint] = lane.as_deref().unwrap_or(&[]);
            hash = fnv1a64_update(hash, &[SEPARATOR]);
            hash = fnv1a64_update(hash, &(points.len() as u64).to_le_bytes());
            for &(time, value) in points {
                hash = fnv1a64_update(hash, &[SEPARATOR]);
                hash = fnv1a64_update(hash, &time.to_bits().to_le_bytes());
                hash = fnv1a64_update(hash, &[SEPARATOR]);
                hash = fnv1a64_update(hash, &value.to_bits().to_le_bytes());
            }
        }
        // Rack FX segments (S1): track then master, each
        // length-prefixed like `source` above (sanitized first,
        // so empty/whitespace-only chains encode length 0 exactly
        // like `None` — they render identically, chain absent).
        for chain in [&clip.track_fx_chain, &clip.master_fx_chain] {
            let sanitized = sanitized_fx_chain(chain.as_deref());
            let bytes = sanitized.as_deref().unwrap_or("").as_bytes();
            hash = fnv1a64_update(hash, &[SEPARATOR]);
            hash = fnv1a64_update(hash, &(bytes.len() as u64).to_le_bytes());
            hash = fnv1a64_update(hash, bytes);
        }
    }
    hash
}

// --- Broadcast Wave (BWF) `bext` chunk (Migration 3.10.6, PARTIAL) -----------
//
// EBU Tech 3285 `bext` payload layout (the fixed Broadcast Extension
// chunk; the RIFF chunk header `bext` + u32 size + pad byte is added
// by [`insert_bext_into_wav`], not by [`bwf_bext_chunk`]):
//
// | offset | size | field |
// |-------:|-----:|-------|
// |      0 |  256 | Description (text) |
// |    256 |   32 | Originator (text) |
// |    288 |   32 | OriginatorReference (text; zero here, no parameter) |
// |    320 |   10 | OriginationDate (text, `yyyy-mm-dd`) |
// |    330 |    8 | OriginationTime (text; zero here, no parameter) |
// |    338 |    8 | TimeReference (u64 little-endian) |
// |    346 |    2 | Version (u16 little-endian, `2`) |
// |    348 |   64 | UMID (zero) |
// |    412 |   10 | EBU R128 loudness area (zero; begins with the |
// |            |    | i32 LoudnessValue at 412) |
// |    422 |  180 | Reserved (zero) |
// |    602 |    * | CodingHistory (empty here: no trailing bytes) |
//
// Total fixed size is therefore 602 bytes. Version `2` marks the
// R128 loudness fields that follow the UMID. Text fields are
// NUL-padded to their width; see [`bwf_bext_chunk`].

/// Fixed payload size of a `bext` chunk with empty CodingHistory.
const BWF_BEXT_FIXED_SIZE: usize = 602;
/// Byte offset of the `bext` Description field.
const BEXT_DESCRIPTION_OFFSET: usize = 0;
/// Byte offset of the `bext` Originator field.
const BEXT_ORIGINATOR_OFFSET: usize = 256;
/// Byte offset of the `bext` OriginationDate field.
const BEXT_ORIGINATION_DATE_OFFSET: usize = 320;
/// Byte offset of the `bext` TimeReference field.
const BEXT_TIME_REFERENCE_OFFSET: usize = 338;
/// Byte offset of the `bext` Version field.
const BEXT_VERSION_OFFSET: usize = 346;

/// Copy `text` into the fixed-width `bext` field at `offset`,
/// NUL-padded to `width`: the field in `chunk` is already zeroed, so
/// only the text bytes are written. Copying stops at the first NUL
/// character (an embedded NUL would terminate the field for
/// readers) and at the last whole character that fits `width`
/// (a multi-byte UTF-8 character is never split).
fn bwf_copy_text_field(chunk: &mut [u8], offset: usize, width: usize, text: &str) {
    let field = &mut chunk[offset..offset + width];
    let mut written = 0usize;
    for ch in text.chars() {
        if ch == '\0' {
            break;
        }
        let mut encoded = [0u8; 4];
        let bytes = ch.encode_utf8(&mut encoded).as_bytes();
        if written + bytes.len() > width {
            break;
        }
        field[written..written + bytes.len()].copy_from_slice(bytes);
        written += bytes.len();
    }
}

/// Build a Broadcast Wave `bext` chunk *payload* (602 bytes, no RIFF
/// chunk header or pad byte; [`insert_bext_into_wav`] adds those)
/// per the EBU Tech 3285 layout table at the top of this section,
/// with an empty CodingHistory.
///
/// - `description` → Description at offset 0 (256 bytes),
///   `originator` → Originator at 256 (32 bytes), and
///   `origination_date` → OriginationDate at 320 (10 bytes; the
///   caller supplies `yyyy-mm-dd` — the format is not validated).
///   There is no OriginationTime or OriginatorReference parameter:
///   those fields (330..338 and 288..320) stay NUL-filled.
/// - `time_reference` → TimeReference at 338 as `u64` little-endian
///   (the sample count since midnight, as a single 64-bit value —
///   byte-identical to the low/high `u32` pair readers split it into).
/// - Version at 346 is the `u16` little-endian value `2`; the UMID
///   (348..412), the R128 loudness area (412..422, beginning with the
///   i32 LoudnessValue) and the Reserved field (422..602) are zero.
///
/// Text is sanitized per [`bwf_copy_text_field`]: truncated to the
/// field width on a character boundary, stopped at an embedded NUL,
/// and NUL-padded. Pure and total: never fails and always returns
/// exactly 602 bytes.
pub fn bwf_bext_chunk(
    description: &str,
    originator: &str,
    origination_date: &str,
    time_reference: u64,
) -> Vec<u8> {
    let mut chunk = vec![0u8; BWF_BEXT_FIXED_SIZE];
    bwf_copy_text_field(&mut chunk, BEXT_DESCRIPTION_OFFSET, 256, description);
    bwf_copy_text_field(&mut chunk, BEXT_ORIGINATOR_OFFSET, 32, originator);
    // OriginatorReference (288..320) and OriginationTime (330..338)
    // have no parameters in this PARTIAL shape and stay zero.
    bwf_copy_text_field(&mut chunk, BEXT_ORIGINATION_DATE_OFFSET, 10, origination_date);
    chunk[BEXT_TIME_REFERENCE_OFFSET..BEXT_TIME_REFERENCE_OFFSET + 8]
        .copy_from_slice(&time_reference.to_le_bytes());
    chunk[BEXT_VERSION_OFFSET..BEXT_VERSION_OFFSET + 2].copy_from_slice(&2u16.to_le_bytes());
    // UMID (348..412), R128 loudness area (412..422) and Reserved
    // (422..602) stay zero; CodingHistory is empty, so nothing
    // follows the fixed 602 bytes.
    chunk
}

/// Splice `bext` (a chunk payload, e.g. from [`bwf_bext_chunk`]) into
/// a complete WAV held in memory, returning the new file bytes: the
/// `bext` chunk (id + u32 length + payload + pad byte if the payload
/// length is odd) is inserted immediately before the `data` chunk,
/// every other byte is preserved verbatim, and the RIFF size field
/// is increased by the inserted chunk's total length.
///
/// Parsing is a bounds-checked RIFF chunk walk over the standard
/// layout this PARTIAL migration targets:
///
/// - The header must be `RIFF`/`WAVE` (RF64 is rejected) and the
///   RIFF size must equal the file length minus 8, i.e. `wav_bytes`
///   must be one complete file, not a prefix or a stream placeholder.
/// - Every chunk header and declared payload must fit inside the
///   file; a truncated final chunk is malformed. Chunk payloads are
///   walked with their even-alignment pad byte.
/// - Exactly one `fmt ` chunk (payload at least 16 bytes) must
///   precede exactly one `data` chunk, and no `bext` chunk may
///   already be present (inserting a second one would leave readers
///   with an ambiguous first match). Other well-formed chunks are
///   preserved in place; `bext` still lands immediately before
///   `data`, after `fmt ` in the standard layout.
/// - If the grown RIFF size would exceed `u32::MAX` the result is
///   rejected (that file needs RF64, out of scope here).
///
/// On any violation returns `Err("malformed WAV: …")` naming the
/// problem; no partial output is produced. Pure: copies bytes only.
pub fn insert_bext_into_wav(wav_bytes: &[u8], bext: &[u8]) -> Result<Vec<u8>, String> {
    if wav_bytes.len() < 12 {
        return Err("malformed WAV: shorter than the 12 byte RIFF header".to_string());
    }
    if &wav_bytes[0..4] != b"RIFF" {
        return Err("malformed WAV: missing RIFF magic (RF64 is unsupported)".to_string());
    }
    if &wav_bytes[8..12] != b"WAVE" {
        return Err("malformed WAV: missing WAVE magic".to_string());
    }
    let riff_size = u32::from_le_bytes([wav_bytes[4], wav_bytes[5], wav_bytes[6], wav_bytes[7]]);
    let riff_size_usize = usize::try_from(riff_size)
        .map_err(|_| "malformed WAV: RIFF size overflows usize".to_string())?;
    if riff_size_usize.checked_add(8) != Some(wav_bytes.len()) {
        return Err(format!(
            "malformed WAV: RIFF size {riff_size} does not match {} byte file",
            wav_bytes.len()
        ));
    }
    if bext.len() > u32::MAX as usize {
        return Err("malformed WAV: bext payload exceeds the u32 chunk size limit".to_string());
    }
    let inserted_len = bext
        .len()
        .checked_add(8)
        .and_then(|len| len.checked_add(bext.len() % 2))
        .ok_or_else(|| "malformed WAV: bext chunk length overflows usize".to_string())?;
    let new_riff_size = u64::from(riff_size) + inserted_len as u64;
    if new_riff_size > u64::from(u32::MAX) {
        return Err(
            "malformed WAV: inserting bext would exceed the 32 bit RIFF size (RF64 required)"
                .to_string(),
        );
    }

    let mut fmt_seen = false;
    let mut data_offset: Option<usize> = None;
    let mut offset = 12usize;
    while offset < wav_bytes.len() {
        if offset + 8 > wav_bytes.len() {
            return Err(format!(
                "malformed WAV: truncated chunk header at byte {offset}"
            ));
        }
        let mut chunk_id = [0u8; 4];
        chunk_id.copy_from_slice(&wav_bytes[offset..offset + 4]);
        let chunk_size = u32::from_le_bytes([
            wav_bytes[offset + 4],
            wav_bytes[offset + 5],
            wav_bytes[offset + 6],
            wav_bytes[offset + 7],
        ]);
        let chunk_size_usize = usize::try_from(chunk_size)
            .map_err(|_| "malformed WAV: chunk size overflows usize".to_string())?;
        let payload_end = (offset + 8)
            .checked_add(chunk_size_usize)
            .ok_or_else(|| "malformed WAV: chunk size overflows usize".to_string())?;
        if payload_end > wav_bytes.len() {
            return Err(format!(
                "malformed WAV: chunk '{}' at byte {offset} declares {chunk_size} payload \
                 bytes beyond the {} byte file",
                String::from_utf8_lossy(&chunk_id),
                wav_bytes.len()
            ));
        }
        if chunk_id == *b"fmt " {
            if fmt_seen {
                return Err("malformed WAV: duplicate fmt chunk".to_string());
            }
            if chunk_size_usize < 16 {
                return Err(format!(
                    "malformed WAV: fmt chunk payload is {chunk_size} bytes, expected at least 16"
                ));
            }
            fmt_seen = true;
        } else if chunk_id == *b"data" {
            if data_offset.is_some() {
                return Err("malformed WAV: duplicate data chunk".to_string());
            }
            if !fmt_seen {
                return Err("malformed WAV: data chunk before fmt chunk".to_string());
            }
            data_offset = Some(offset);
        } else if chunk_id == *b"bext" {
            return Err("malformed WAV: already contains a bext chunk".to_string());
        }
        // Advance past the payload and its pad byte. For a final
        // odd-sized chunk `offset` may land one past the end (pad
        // byte omitted at EOF) and the loop simply ends.
        offset = payload_end + (chunk_size_usize % 2);
    }
    if !fmt_seen {
        return Err("malformed WAV: missing fmt chunk".to_string());
    }
    let data_offset = data_offset.ok_or_else(|| "malformed WAV: missing data chunk".to_string())?;

    let mut out = Vec::with_capacity(wav_bytes.len() + inserted_len);
    out.extend_from_slice(&wav_bytes[..data_offset]);
    out.extend_from_slice(b"bext");
    out.extend_from_slice(&(bext.len() as u32).to_le_bytes());
    out.extend_from_slice(bext);
    if bext.len() % 2 == 1 {
        out.push(0);
    }
    out.extend_from_slice(&wav_bytes[data_offset..]);
    out[4..8].copy_from_slice(&(new_riff_size as u32).to_le_bytes());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A valid baseline clip: `a.wav`, source 0..4s at timeline 0,
    /// unity gain, centred, no fades, realtime.
    fn base_clip() -> MixdownClip {
        MixdownClip {
            source: PathBuf::from("a.wav"),
            source_in_sec: 0.0,
            source_out_sec: 4.0,
            timeline_start_sec: 0.0,
            gain: 1.0,
            pan: 0.0,
            fade_in_sec: 0.0,
            fade_out_sec: 0.0,
            speed: 1.0,
            automation_volume: None,
            automation_pan: None,
            clip_automation_volume: None,
            clip_automation_pan: None,
            track_fx_chain: None,
            master_fx_chain: None,
        }
    }

    fn str_args(args: &[OsString]) -> Vec<String> {
        args.iter().map(|a| a.to_string_lossy().into_owned()).collect()
    }

    fn filter_of(args: &[OsString]) -> String {
        let a = str_args(args);
        let pos = a.iter().position(|x| x == "-filter_complex").expect("-filter_complex present");
        a[pos + 1].clone()
    }

    fn build_ok(clips: &[MixdownClip]) -> Vec<OsString> {
        build_timeline_mixdown_args(clips, Path::new("out.wav")).expect("valid clips build")
    }

    // --- atempo_chain -------------------------------------------------------

    #[test]
    fn atempo_chain_realtime_is_empty() {
        assert_eq!(atempo_chain(1.0), Ok(String::new()));
    }

    #[test]
    fn atempo_chain_single_stage_within_range() {
        assert_eq!(atempo_chain(0.5).unwrap(), "atempo=0.5");
        assert_eq!(atempo_chain(1.5).unwrap(), "atempo=1.5");
        assert_eq!(atempo_chain(2.0).unwrap(), "atempo=2");
        assert_eq!(atempo_chain(0.75).unwrap(), "atempo=0.75");
    }

    #[test]
    fn atempo_chain_decomposes_out_of_range_speeds() {
        // The named boundary cases: 4.0 needs two stages of 2, 0.25
        // needs two stages of 0.5.
        assert_eq!(atempo_chain(4.0).unwrap(), "atempo=2,atempo=2");
        assert_eq!(atempo_chain(0.25).unwrap(), "atempo=0.5,atempo=0.5");
        // Greedy boundary decomposition of interior out-of-range speeds.
        assert_eq!(atempo_chain(3.0).unwrap(), "atempo=2,atempo=1.5");
        assert_eq!(atempo_chain(0.3).unwrap(), "atempo=0.5,atempo=0.6");
    }

    #[test]
    fn atempo_chain_factors_are_in_range_and_multiply_to_speed() {
        for speed in [0.25, 0.3, 0.5, 0.75, 1.25, 1.5, 2.0, 2.5, 3.0, 3.7, 4.0] {
            let chain = atempo_chain(speed).expect("in-range speed");
            let mut product = 1.0f64;
            for stage in chain.split(',') {
                let factor: f64 = stage
                    .strip_prefix("atempo=")
                    .expect("stage prefix")
                    .parse()
                    .expect("stage factor parses");
                assert!(
                    (0.5..=2.0).contains(&factor),
                    "stage {factor} of {chain} within 0.5..=2.0 (speed {speed})"
                );
                product *= factor;
            }
            assert!(
                (product - speed).abs() < 1e-9,
                "chain {chain} multiplies to {product}, expected {speed}"
            );
        }
    }

    #[test]
    fn atempo_chain_rejects_out_of_range_and_non_finite() {
        for bad in [0.0, -1.0, 0.24, 0.1, 4.01, 8.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let err = atempo_chain(bad).expect_err(&format!("speed {bad} rejected"));
            assert!(err.contains("outside the supported range"), "{err}");
        }
        // Bounds are inclusive.
        assert!(atempo_chain(MIN_SPEED).is_ok());
        assert!(atempo_chain(MAX_SPEED).is_ok());
    }

    // --- golden argv ---------------------------------------------------------

    #[test]
    fn golden_single_clip_with_fades_and_left_pan() {
        let clip = MixdownClip {
            source: PathBuf::from("a.wav"),
            source_in_sec: 0.5,
            source_out_sec: 3.5,
            timeline_start_sec: 0.0,
            gain: 0.5,
            pan: -0.5,
            fade_in_sec: 0.25,
            fade_out_sec: 0.5,
            speed: 1.0,
            automation_volume: None,
            automation_pan: None,
            clip_automation_volume: None,
            clip_automation_pan: None,
            track_fx_chain: None,
            master_fx_chain: None,
        };
        let args = build_ok(&[clip]);
        // Effective duration 3.0s: fade-out starts at 3.0 - 0.5 = 2.5;
        // pan -0.5 keeps left at unity and halves the right.
        let expected: Vec<String> = [
            "-y",
            "-protocol_whitelist",
            "file",
            "-i",
            "a.wav",
            "-filter_complex",
            "[0:a]atrim=start=0.500000:end=3.500000,asetpts=PTS-STARTPTS,volume=0.5,pan=stereo|FL=1*FL|FR=0.5*FR,afade=t=in:st=0:d=0.250000,afade=t=out:st=2.500000:d=0.500000,adelay=0|0[a0];[a0]amix=inputs=1:duration=longest:normalize=0,alimiter=limit=0.99,apad,atrim=end=3.000000,aresample=48000[aout]",
            "-map",
            "[aout]",
            "-c:a",
            "pcm_s16le",
            "-f",
            "wav",
            "out.wav",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(str_args(&args), expected);
    }

    #[test]
    fn golden_two_clips_with_speed_delay_and_right_pan() {
        let first = base_clip();
        let second = MixdownClip {
            source: PathBuf::from("b.wav"),
            source_in_sec: 1.0,
            source_out_sec: 5.0,
            timeline_start_sec: 2.0,
            gain: 0.25,
            pan: 1.0,
            fade_in_sec: 0.5,
            fade_out_sec: 0.5,
            speed: 2.0,
            automation_volume: None,
            automation_pan: None,
            clip_automation_volume: None,
            clip_automation_pan: None,
            track_fx_chain: None,
            master_fx_chain: None,
        };
        let args = build_ok(&[first, second]);
        // Second clip: 4s of source at 2x = 2s effective, so its
        // fade-out starts at 2.0 - 0.5 = 1.5 (post-speed), it is
        // delayed by 2000ms, and both clips end at timeline 4.0.
        let expected: Vec<String> = [
            "-y",
            "-protocol_whitelist",
            "file",
            "-i",
            "a.wav",
            "-protocol_whitelist",
            "file",
            "-i",
            "b.wav",
            "-filter_complex",
            "[0:a]atrim=start=0.000000:end=4.000000,asetpts=PTS-STARTPTS,volume=1,pan=stereo|FL=1*FL|FR=1*FR,adelay=0|0[a0];[1:a]atrim=start=1.000000:end=5.000000,asetpts=PTS-STARTPTS,atempo=2,volume=0.25,pan=stereo|FL=0*FL|FR=1*FR,afade=t=in:st=0:d=0.500000,afade=t=out:st=1.500000:d=0.500000,adelay=2000|2000[a1];[a0][a1]amix=inputs=2:duration=longest:normalize=0,alimiter=limit=0.99,apad,atrim=end=4.000000,aresample=48000[aout]",
            "-map",
            "[aout]",
            "-c:a",
            "pcm_s16le",
            "-f",
            "wav",
            "out.wav",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(str_args(&args), expected);
    }

    // --- rack FX chains (S1, T2887 audit) --------------------------------------

    #[test]
    fn rack_fx_track_chain_spliced_after_pan_and_fades_before_adelay() {
        // The golden_single_clip shape plus a track rack EQ chain:
        // the chain lands after fades and before adelay, and the
        // absent master chain leaves the mix stage untouched.
        let mut clip = base_clip();
        clip.source_in_sec = 0.5;
        clip.source_out_sec = 3.5;
        clip.gain = 0.5;
        clip.pan = -0.5;
        clip.fade_in_sec = 0.25;
        clip.fade_out_sec = 0.5;
        clip.track_fx_chain = Some(
            "lowshelf=frequency=120:gain=3,equalizer=frequency=800:width_type=q:width=2:gain=-2,highshelf=frequency=6000:gain=4"
                .to_string(),
        );
        assert_eq!(
            filter_of(&build_ok(&[clip])),
            "[0:a]atrim=start=0.500000:end=3.500000,asetpts=PTS-STARTPTS,volume=0.5,pan=stereo|FL=1*FL|FR=0.5*FR,afade=t=in:st=0:d=0.250000,afade=t=out:st=2.500000:d=0.500000,lowshelf=frequency=120:gain=3,equalizer=frequency=800:width_type=q:width=2:gain=-2,highshelf=frequency=6000:gain=4,adelay=0|0[a0];[a0]amix=inputs=1:duration=longest:normalize=0,alimiter=limit=0.99,apad,atrim=end=3.000000,aresample=48000[aout]"
        );
    }

    #[test]
    fn rack_fx_master_chain_spliced_after_amix_before_final_limiter() {
        // The golden_two_clips shape plus a uniform master rack
        // limiter chain: spliced once after amix, before the
        // final brick-wall alimiter.
        let mut first = base_clip();
        first.master_fx_chain = Some("alimiter=limit=0.7943:release=150".to_string());
        let mut second = base_clip();
        second.source = PathBuf::from("b.wav");
        second.source_in_sec = 1.0;
        second.source_out_sec = 5.0;
        second.timeline_start_sec = 2.0;
        second.gain = 0.25;
        second.pan = 1.0;
        second.fade_in_sec = 0.5;
        second.fade_out_sec = 0.5;
        second.speed = 2.0;
        second.master_fx_chain = Some("alimiter=limit=0.7943:release=150".to_string());
        assert_eq!(
            filter_of(&build_ok(&[first, second])),
            "[0:a]atrim=start=0.000000:end=4.000000,asetpts=PTS-STARTPTS,volume=1,pan=stereo|FL=1*FL|FR=1*FR,adelay=0|0[a0];[1:a]atrim=start=1.000000:end=5.000000,asetpts=PTS-STARTPTS,atempo=2,volume=0.25,pan=stereo|FL=0*FL|FR=1*FR,afade=t=in:st=0:d=0.500000,afade=t=out:st=1.500000:d=0.500000,adelay=2000|2000[a1];[a0][a1]amix=inputs=2:duration=longest:normalize=0,alimiter=limit=0.7943:release=150,alimiter=limit=0.99,apad,atrim=end=4.000000,aresample=48000[aout]"
        );
    }

    #[test]
    fn rack_fx_absent_and_empty_chains_are_byte_identical() {
        // None, Some("") and whitespace-only chains all render
        // the legacy graph (also pinned by the golden argv tests
        // above, which carry no chains at all).
        let legacy = build_ok(&[base_clip()]);
        let mut empty = base_clip();
        empty.track_fx_chain = Some(String::new());
        empty.master_fx_chain = Some("   ".to_string());
        assert_eq!(build_ok(&[empty]), legacy);
    }

    #[test]
    fn rack_fx_track_chain_repeats_on_every_pan_split_segment() {
        let mut clip = base_clip();
        clip.automation_pan = Some(vec![(0.0, -1.0), (2.0, 1.0), (4.0, 0.0)]);
        clip.track_fx_chain = Some("lowpass=frequency=12000".to_string());
        let graph = filter_of(&build_ok(&[clip]));
        assert_eq!(graph.matches(",lowpass=frequency=12000,adelay=").count(), 2, "{graph}");
    }

    #[test]
    fn rack_fx_chains_reject_bad_charset_and_nonuniform_master() {
        // Graph-injection characters in a hand-built chain are a
        // named caller error, never spliced verbatim.
        let mut bad_track = base_clip();
        bad_track.track_fx_chain = Some("volume=1;evil".to_string());
        let err = build_timeline_mixdown_args(&[bad_track], Path::new("out.wav")).unwrap_err();
        assert!(
            err.contains("clip 0: track_fx_chain contains characters outside"),
            "{err}"
        );

        let mut bad_master = base_clip();
        bad_master.master_fx_chain = Some("volume=1[evil]".to_string());
        let err = build_timeline_mixdown_args(&[bad_master], Path::new("out.wav")).unwrap_err();
        assert!(
            err.contains("clip 0: master_fx_chain contains characters outside"),
            "{err}"
        );

        // The master chain is plan-level: clips must agree.
        let mut first = base_clip();
        first.master_fx_chain = Some("volume=2".to_string());
        let second = base_clip();
        let err =
            build_timeline_mixdown_args(&[first, second], Path::new("out.wav")).unwrap_err();
        assert!(err.contains("clip 1: master_fx_chain must match clip 0"), "{err}");
    }

    #[test]
    fn validate_mixdown_clips_warns_on_fx_charset_and_master_mismatch() {
        let mut first = base_clip();
        first.master_fx_chain = Some("volume=2".to_string());
        let mut second = base_clip();
        second.track_fx_chain = Some("x;y".to_string());
        second.master_fx_chain = Some("volume=3".to_string());
        assert_eq!(
            validate_mixdown_clips(&[first, second]),
            vec![
                "clip 1: track_fx_chain contains characters outside the supported filter-chain segment charset"
                    .to_string(),
                "clip 1: master_fx_chain must match clip 0 (master chain is plan-level and must be uniform)"
                    .to_string(),
            ]
        );
    }

    #[test]
    fn mix_trims_to_furthest_timeline_end_across_speeds() {
        // Clip 0 ends at 5.0; clip 1 starts at 10 with 4s of source at
        // 4x (1s effective) ending at 11.0 — the pad/trim ceiling.
        let mut delayed = base_clip();
        delayed.source = PathBuf::from("b.wav");
        delayed.timeline_start_sec = 10.0;
        delayed.speed = 4.0;
        let mut early = base_clip();
        early.source_out_sec = 5.0;
        let graph = filter_of(&build_ok(&[early, delayed]));
        assert!(graph.contains("atempo=2,atempo=2"), "{graph}");
        assert!(graph.contains("adelay=10000|10000[a1]"), "{graph}");
        assert!(graph.contains("atrim=end=11.000000"), "{graph}");
        assert!(graph.contains("aresample=48000[aout]"), "{graph}");
    }

    // --- protocol whitelist --------------------------------------------------

    #[test]
    fn protocol_whitelist_precedes_every_input() {
        // T850/F1 scan (mirrors export::build_mixdown_args tests):
        // every `-i` must be covered by a preceding
        // `-protocol_whitelist file` pair since the previous `-i`.
        let assert_covers_all_inputs = |a: &[String], input_count: usize| {
            let mut covered = false;
            let mut input_seen = 0usize;
            for (idx, arg) in a.iter().enumerate() {
                if arg == "-protocol_whitelist" {
                    assert_eq!(a[idx + 1], "file", "{}", a.join(" "));
                    covered = true;
                } else if arg == "-i" {
                    assert!(covered, "uncovered -i in: {}", a.join(" "));
                    covered = false;
                    input_seen += 1;
                }
            }
            assert_eq!(input_seen, input_count, "{}", a.join(" "));
            assert_eq!(
                a.iter().filter(|arg| arg.as_str() == "-protocol_whitelist").count(),
                input_count,
                "{}",
                a.join(" ")
            );
        };

        let mut second = base_clip();
        second.source = PathBuf::from("in two.wav"); // space: one argv element
        let mut third = base_clip();
        third.source = PathBuf::from("c.wav");
        for clips in [
            vec![base_clip()],
            vec![base_clip(), second.clone()],
            vec![base_clip(), second, third],
        ] {
            let args = str_args(&build_ok(&clips));
            assert_covers_all_inputs(&args, clips.len());
        }
        // The spaced path survived as a single element.
        let args = build_ok(&[base_clip(), {
            let mut c = base_clip();
            c.source = PathBuf::from("in two.wav");
            c
        }]);
        assert!(args.iter().any(|arg| arg == &OsString::from("in two.wav")));
    }

    // --- derived clip facts ----------------------------------------------------

    #[test]
    fn clip_duration_helpers_account_for_speed() {
        let mut clip = base_clip();
        clip.source_in_sec = 1.0;
        clip.source_out_sec = 5.0;
        clip.timeline_start_sec = 2.0;
        clip.speed = 2.0;
        assert_eq!(clip.effective_duration_sec(), 2.0);
        assert_eq!(clip.timeline_end_sec(), 4.0);
        clip.speed = 0.5;
        assert_eq!(clip.effective_duration_sec(), 8.0);
        assert_eq!(clip.timeline_end_sec(), 10.0);
    }

    #[test]
    fn mixdown_clips_duration_and_span_empty_and_single() {
        assert_eq!(mixdown_clips_duration_sec(&[]), 0.0);
        assert_eq!(mixdown_clips_span(&[]), (0.0, 0.0));
        // base_clip: source 0..4s at timeline 0, realtime.
        assert_eq!(mixdown_clips_duration_sec(&[base_clip()]), 4.0);
        assert_eq!(mixdown_clips_span(&[base_clip()]), (0.0, 4.0));
    }

    #[test]
    fn mixdown_clips_duration_and_span_use_speed_adjusted_ends() {
        // First clip is neither the earliest start nor the furthest
        // end, so both scans must cover the whole slice.
        let mut late_fast = base_clip();
        late_fast.timeline_start_sec = 2.0;
        late_fast.speed = 2.0; // occupies 2s of timeline, ends at 4s
        let mut early_slow = base_clip();
        early_slow.source_in_sec = 1.0;
        early_slow.source_out_sec = 5.0;
        early_slow.timeline_start_sec = 1.0;
        early_slow.speed = 0.5; // occupies 8s of timeline, ends at 9s
        let mut middle = base_clip();
        middle.timeline_start_sec = 3.0; // ends at 7s
        let clips = [late_fast, early_slow, middle];
        // Duration is the furthest end itself, not the span length.
        assert_eq!(mixdown_clips_duration_sec(&clips), 9.0);
        assert_eq!(mixdown_clips_span(&clips), (1.0, 9.0));
    }

    #[test]
    fn mixdown_clips_duration_and_span_skip_invalid_clips() {
        // Each mutator breaks exactly one timeline fact of an
        // otherwise valid base_clip parked at start 10s, so a clip
        // that wrongly contributed would move the single-clip (and
        // mixed-slice) results below.
        let cases: Vec<(&str, Box<dyn Fn(&mut MixdownClip)>)> = vec![
            (
                "NaN start",
                Box::new(|c: &mut MixdownClip| c.timeline_start_sec = f64::NAN),
            ),
            (
                "infinite start",
                Box::new(|c: &mut MixdownClip| c.timeline_start_sec = f64::INFINITY),
            ),
            (
                "negative start",
                Box::new(|c: &mut MixdownClip| c.timeline_start_sec = -1.0),
            ),
            (
                "zero-length source span",
                Box::new(|c: &mut MixdownClip| c.source_out_sec = c.source_in_sec),
            ),
            (
                "reversed source span",
                Box::new(|c: &mut MixdownClip| c.source_out_sec = -1.0),
            ),
            ("NaN speed", Box::new(|c: &mut MixdownClip| c.speed = f64::NAN)),
            ("zero speed", Box::new(|c: &mut MixdownClip| c.speed = 0.0)),
            ("negative speed", Box::new(|c: &mut MixdownClip| c.speed = -2.0)),
            (
                "overflowing end",
                Box::new(|c: &mut MixdownClip| {
                    c.timeline_start_sec = f64::MAX;
                    c.source_out_sec = 1e293;
                }),
            ),
        ];
        let mut invalid: Vec<MixdownClip> = Vec::new();
        for (name, mutate) in &cases {
            let mut clip = base_clip();
            clip.timeline_start_sec = 10.0;
            mutate(&mut clip);
            assert_eq!(mixdown_clips_duration_sec(&[clip.clone()]), 0.0, "case {name}");
            assert_eq!(mixdown_clips_span(&[clip.clone()]), (0.0, 0.0), "case {name}");
            invalid.push(clip);
        }
        // All-invalid slice is the empty case.
        assert_eq!(mixdown_clips_duration_sec(&invalid), 0.0);
        assert_eq!(mixdown_clips_span(&invalid), (0.0, 0.0));
        // Invalid clips alongside a valid one are skipped, not fused
        // into the span (their starts would otherwise widen it).
        let mut mixed = vec![base_clip()];
        mixed.extend(invalid);
        assert_eq!(mixdown_clips_duration_sec(&mixed), 4.0);
        assert_eq!(mixdown_clips_span(&mixed), (0.0, 4.0));
    }

    #[test]
    fn mixdown_total_source_duration_empty_is_zero() {
        assert_eq!(mixdown_total_source_duration_sec(&[]), 0.0);
    }

    #[test]
    fn mixdown_total_source_duration_sums_raw_spans_ignoring_speed() {
        // Speed does not scale the contribution: every speed over
        // the base 0..4s span totals the raw 4s source span.
        for speed in [MIN_SPEED, 0.5, 1.0, 2.0, MAX_SPEED] {
            let mut clip = base_clip();
            clip.speed = speed;
            assert_eq!(
                mixdown_total_source_duration_sec(&[clip]),
                4.0,
                "speed {speed}"
            );
        }
        // Spans sum in full across clips, regardless of timeline
        // placement or overlap -- unlike the furthest timeline end.
        let mut fast = base_clip();
        fast.speed = 2.0; // timeline 0..2, source span 4
        let mut slow = base_clip();
        slow.source_in_sec = 1.0;
        slow.source_out_sec = 5.0;
        slow.speed = 0.5; // timeline 0..8, source span 4
        let mut offset = base_clip();
        offset.source_in_sec = 2.0;
        offset.source_out_sec = 5.0;
        offset.timeline_start_sec = 100.0; // timeline 100..103, source span 3
        let clips = [fast, slow, offset];
        assert_eq!(mixdown_total_source_duration_sec(&clips), 11.0);
        assert_eq!(mixdown_clips_duration_sec(&clips), 103.0);
    }

    #[test]
    fn mixdown_total_source_duration_skips_invalid_clips() {
        // Invalid clips contribute 0 under the shared
        // mixdown_clip_sanitized_span sanitization; a clip parked
        // at start 10s would otherwise add its 4s raw span.
        let cases: Vec<(&str, Box<dyn Fn(&mut MixdownClip)>)> = vec![
            (
                "NaN start",
                Box::new(|c: &mut MixdownClip| c.timeline_start_sec = f64::NAN),
            ),
            (
                "negative start",
                Box::new(|c: &mut MixdownClip| c.timeline_start_sec = -1.0),
            ),
            (
                "zero-length source span",
                Box::new(|c: &mut MixdownClip| c.source_out_sec = c.source_in_sec),
            ),
            (
                "reversed source span",
                Box::new(|c: &mut MixdownClip| c.source_out_sec = -1.0),
            ),
            ("NaN speed", Box::new(|c: &mut MixdownClip| c.speed = f64::NAN)),
            ("zero speed", Box::new(|c: &mut MixdownClip| c.speed = 0.0)),
            (
                "overflowing end",
                Box::new(|c: &mut MixdownClip| {
                    c.timeline_start_sec = f64::MAX;
                    c.source_out_sec = 1e293;
                }),
            ),
        ];
        let mut invalid: Vec<MixdownClip> = Vec::new();
        for (name, mutate) in &cases {
            let mut clip = base_clip();
            clip.timeline_start_sec = 10.0;
            mutate(&mut clip);
            assert_eq!(
                mixdown_total_source_duration_sec(&[clip.clone()]),
                0.0,
                "case {name}"
            );
            invalid.push(clip);
        }
        assert_eq!(mixdown_total_source_duration_sec(&invalid), 0.0);
        let mut mixed = vec![base_clip()];
        mixed.extend(invalid);
        assert_eq!(mixdown_total_source_duration_sec(&mixed), 4.0);
    }

    #[test]
    fn mixdown_clip_at_time_first_and_all_overlapping_clips() {
        // base_clip occupies timeline 0..4.
        let mut fast_overlap = base_clip();
        fast_overlap.source_in_sec = 1.0;
        fast_overlap.source_out_sec = 5.0;
        fast_overlap.timeline_start_sec = 2.0;
        fast_overlap.speed = 2.0; // occupies timeline 2..4
        let mut late = base_clip();
        late.timeline_start_sec = 3.0; // occupies timeline 3..7
        let mut far = base_clip();
        far.timeline_start_sec = 10.0; // occupies timeline 10..14
        let clips = [base_clip(), fast_overlap, late, far];
        assert_eq!(mixdown_clip_at_time(&clips, 0.0), Some(0));
        assert_eq!(mixdown_clips_at_time(&clips, 0.0), vec![0]);
        // Start is inclusive: at 2s the fast clip joins the first.
        assert_eq!(mixdown_clip_at_time(&clips, 2.0), Some(0));
        assert_eq!(mixdown_clips_at_time(&clips, 2.0), vec![0, 1]);
        // In the three-way overlap the first hit is slice-first.
        assert_eq!(mixdown_clip_at_time(&clips, 3.5), Some(0));
        assert_eq!(mixdown_clips_at_time(&clips, 3.5), vec![0, 1, 2]);
        // End is exclusive: at 4s both 0..4 clips have ended.
        assert_eq!(mixdown_clip_at_time(&clips, 4.0), Some(2));
        assert_eq!(mixdown_clips_at_time(&clips, 4.0), vec![2]);
        assert_eq!(mixdown_clip_at_time(&clips, 7.0), None);
        assert_eq!(mixdown_clips_at_time(&clips, 7.0), Vec::<usize>::new());
        assert_eq!(mixdown_clip_at_time(&clips, 10.0), Some(3));
        assert_eq!(mixdown_clips_at_time(&clips, 10.0), vec![3]);
        // Slice order, not timeline order: the later-starting clip
        // placed first wins (and is listed first).
        let reordered = [clips[2].clone(), clips[0].clone()];
        assert_eq!(mixdown_clip_at_time(&reordered, 3.5), Some(0));
        assert_eq!(mixdown_clips_at_time(&reordered, 3.5), vec![0, 1]);
    }

    #[test]
    fn mixdown_at_time_non_finite_empty_and_invalid_clips() {
        let clips = [base_clip()];
        assert_eq!(mixdown_clip_at_time(&clips, -1.0), None);
        assert_eq!(mixdown_clips_at_time(&clips, -1.0), Vec::<usize>::new());
        for time_sec in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(mixdown_clip_at_time(&clips, time_sec), None, "time {time_sec}");
            assert_eq!(
                mixdown_clips_at_time(&clips, time_sec),
                Vec::<usize>::new(),
                "time {time_sec}"
            );
        }
        assert_eq!(mixdown_clip_at_time(&[], 0.0), None);
        assert_eq!(mixdown_clips_at_time(&[], 0.0), Vec::<usize>::new());
        // Clips failing the shared sanitization are skipped even
        // when their nominal span would contain the time.
        let mut bad_speed = base_clip();
        bad_speed.speed = 0.0;
        let mut bad_start = base_clip();
        bad_start.timeline_start_sec = f64::NAN;
        let mixed = [bad_speed, bad_start, base_clip()];
        assert_eq!(mixdown_clip_at_time(&mixed, 1.0), Some(2));
        assert_eq!(mixdown_clips_at_time(&mixed, 1.0), vec![2]);
    }

    #[test]
    fn boundary_values_are_accepted() {
        // Hard pans, zero gain, fades exactly filling the clip, and
        // the speed bounds all build.
        for pan in [-1.0f32, 1.0] {
            let mut clip = base_clip();
            clip.pan = pan;
            assert!(build_timeline_mixdown_args(&[clip], Path::new("o.wav")).is_ok(), "pan {pan}");
        }
        let mut clip = base_clip();
        clip.gain = 0.0;
        clip.fade_in_sec = 1.5;
        clip.fade_out_sec = 2.5; // sums to exactly the 4s span
        let graph = filter_of(&build_ok(&[clip]));
        assert!(graph.contains("volume=0,"), "{graph}");
        assert!(graph.contains("afade=t=out:st=1.500000:d=2.500000"), "{graph}");

        for speed in [MIN_SPEED, MAX_SPEED] {
            let mut clip = base_clip();
            clip.speed = speed;
            assert!(build_timeline_mixdown_args(&[clip], Path::new("o.wav")).is_ok(), "speed {speed}");
        }
    }

    // --- validation -----------------------------------------------------------

    #[test]
    fn rejects_empty_clip_list_and_empty_paths() {
        let err = build_timeline_mixdown_args(&[], Path::new("out.wav")).unwrap_err();
        assert!(err.contains("at least one clip"), "{err}");
        let err = build_timeline_mixdown_args(&[base_clip()], Path::new("")).unwrap_err();
        assert!(err.contains("output_wav"), "{err}");
        let mut clip = base_clip();
        clip.source = PathBuf::new();
        let err = build_timeline_mixdown_args(&[clip], Path::new("out.wav")).unwrap_err();
        assert!(err.contains("clip 0") && err.contains("source path"), "{err}");
    }

    #[test]
    fn rejects_invalid_clip_fields() {
        // Each mutator breaks exactly one field of an otherwise valid
        // clip; the error must name the clip and the field.
        let cases: Vec<(&str, Box<dyn Fn(&mut MixdownClip)>)> = vec![
            ("source_out equal to in", Box::new(|c: &mut MixdownClip| c.source_out_sec = c.source_in_sec)),
            ("source_out before in", Box::new(|c: &mut MixdownClip| c.source_out_sec = -1.0)),
            ("negative source_in", Box::new(|c: &mut MixdownClip| c.source_in_sec = -0.5)),
            ("NaN source_in", Box::new(|c: &mut MixdownClip| c.source_in_sec = f64::NAN)),
            ("infinite source_out", Box::new(|c: &mut MixdownClip| c.source_out_sec = f64::INFINITY)),
            ("negative timeline start", Box::new(|c: &mut MixdownClip| c.timeline_start_sec = -1.0)),
            ("NaN timeline start", Box::new(|c: &mut MixdownClip| c.timeline_start_sec = f64::NAN)),
            ("NaN gain", Box::new(|c: &mut MixdownClip| c.gain = f32::NAN)),
            ("infinite gain", Box::new(|c: &mut MixdownClip| c.gain = f32::INFINITY)),
            ("negative gain", Box::new(|c: &mut MixdownClip| c.gain = -0.5)),
            ("pan above 1", Box::new(|c: &mut MixdownClip| c.pan = 1.5)),
            ("pan below -1", Box::new(|c: &mut MixdownClip| c.pan = -1.01)),
            ("NaN pan", Box::new(|c: &mut MixdownClip| c.pan = f32::NAN)),
            ("negative fade_in", Box::new(|c: &mut MixdownClip| c.fade_in_sec = -0.5)),
            ("NaN fade_out", Box::new(|c: &mut MixdownClip| c.fade_out_sec = f64::NAN)),
            ("fade longer than clip", Box::new(|c: &mut MixdownClip| c.fade_in_sec = 4.5)),
            ("fades sum past clip end", Box::new(|c: &mut MixdownClip| { c.fade_in_sec = 3.0; c.fade_out_sec = 2.0; })),
            ("speed too low", Box::new(|c: &mut MixdownClip| c.speed = 0.24)),
            ("speed too high", Box::new(|c: &mut MixdownClip| c.speed = 4.5)),
            ("NaN speed", Box::new(|c: &mut MixdownClip| c.speed = f64::NAN)),
        ];
        for (name, mutate) in cases {
            let mut clip = base_clip();
            mutate(&mut clip);
            let err = build_timeline_mixdown_args(&[clip], Path::new("out.wav"))
                .expect_err(&format!("case {name} must be rejected"));
            assert!(err.starts_with("clip 0: "), "case {name}: {err}");
        }
    }

    #[test]
    fn fades_are_measured_against_post_speed_duration() {
        // 4s of source at 2x occupies 2s of timeline: 1.5s + 1.0s of
        // fades fit the source span but not the effective duration.
        let mut clip = base_clip();
        clip.speed = 2.0;
        clip.fade_in_sec = 1.5;
        clip.fade_out_sec = 1.0;
        let err = build_timeline_mixdown_args(&[clip], Path::new("out.wav")).unwrap_err();
        assert!(err.contains("effective duration"), "{err}");
    }

    #[test]
    fn second_clip_error_names_its_index() {
        let mut bad = base_clip();
        bad.pan = 2.0;
        let err = build_timeline_mixdown_args(&[base_clip(), bad], Path::new("out.wav")).unwrap_err();
        assert!(err.starts_with("clip 1: "), "{err}");
        assert!(err.contains("pan"), "{err}");
    }

    // --- preflight validator: validate_mixdown_clips / first_validation_error
    //
    // Fixtures mirror `base_clip` above (the canonical clean clip);
    // each defect mutates exactly one field of it and must produce
    // exactly one warning with the exact documented pattern.

    #[test]
    fn validate_mixdown_clips_clean_fixture_has_no_warnings() {
        assert_eq!(validate_mixdown_clips(&[base_clip()]), Vec::<String>::new());
        assert_eq!(
            validate_mixdown_clips(&[base_clip(), base_clip()]),
            Vec::<String>::new()
        );
        // No clips -> no per-clip warnings (the builder still
        // rejects an empty plan; see the validator docs). There is
        // no sample_rate field to check on MixdownClip.
        assert_eq!(validate_mixdown_clips(&[]), Vec::<String>::new());
        assert_eq!(first_validation_error(&[base_clip()]), None);
        assert_eq!(first_validation_error(&[]), None);
    }

    #[test]
    fn validate_mixdown_clips_each_defect_warns_exactly_once() {
        let cases: Vec<(&str, Box<dyn Fn(&mut MixdownClip)>, &str)> = vec![
            (
                "empty source",
                Box::new(|c: &mut MixdownClip| c.source = PathBuf::new()),
                "clip 0: source path must not be empty",
            ),
            (
                "negative source_in",
                Box::new(|c: &mut MixdownClip| c.source_in_sec = -0.5),
                "clip 0: source_in_sec must be >= 0 (got -0.5)",
            ),
            (
                "zero source duration",
                Box::new(|c: &mut MixdownClip| c.source_out_sec = c.source_in_sec),
                "clip 0: source_out_sec must be greater than source_in_sec (got 0 <= 0)",
            ),
            (
                "negative source duration",
                Box::new(|c: &mut MixdownClip| c.source_out_sec = -1.0),
                "clip 0: source_out_sec must be greater than source_in_sec (got -1 <= 0)",
            ),
            (
                "negative timeline start",
                Box::new(|c: &mut MixdownClip| c.timeline_start_sec = -1.0),
                "clip 0: timeline_start_sec must be >= 0 (got -1)",
            ),
            (
                "negative gain",
                Box::new(|c: &mut MixdownClip| c.gain = -0.5),
                "clip 0: gain must be >= 0 (got -0.5)",
            ),
            (
                "pan out of range",
                Box::new(|c: &mut MixdownClip| c.pan = 1.5),
                "clip 0: pan must be within -1.0..=1.0 (got 1.5); out-of-range pan is rejected, not clamped",
            ),
            (
                "speed out of range",
                Box::new(|c: &mut MixdownClip| c.speed = 4.5),
                "clip 0: speed 4.5 is outside the supported range 0.25..=4",
            ),
            (
                "negative fade_in",
                Box::new(|c: &mut MixdownClip| c.fade_in_sec = -0.5),
                "clip 0: fade_in_sec must be >= 0 (got -0.5)",
            ),
            (
                "fades exceed duration",
                Box::new(|c: &mut MixdownClip| {
                    c.fade_in_sec = 3.0;
                    c.fade_out_sec = 2.0;
                }),
                "clip 0: fade_in_sec + fade_out_sec (3 + 2) exceeds the clip's effective duration 4s",
            ),
        ];
        for (name, mutate, expected) in cases {
            let mut clip = base_clip();
            mutate(&mut clip);
            assert_eq!(
                validate_mixdown_clips(&[clip]),
                vec![expected.to_string()],
                "case {name}"
            );
        }
    }

    #[test]
    fn validate_mixdown_clips_zero_effective_duration_warns_once() {
        // No duration field exists: the smallest positive subnormal
        // span at max speed underflows the effective duration to 0
        // even though span and speed pass their own checks.
        let mut clip = base_clip();
        clip.source_out_sec = f64::from_bits(1);
        clip.speed = MAX_SPEED;
        assert_eq!(
            validate_mixdown_clips(&[clip]),
            vec!["clip 0: effective duration must be > 0 (got 0s)".to_string()]
        );
    }

    #[test]
    fn validate_mixdown_clips_non_finite_fields_each_warn_once() {
        let cases: Vec<(&str, Box<dyn Fn(&mut MixdownClip)>, &str)> = vec![
            (
                "NaN source_in",
                Box::new(|c: &mut MixdownClip| c.source_in_sec = f64::NAN),
                "clip 0: source_in_sec must be finite (got NaN)",
            ),
            (
                "infinite source_out",
                Box::new(|c: &mut MixdownClip| c.source_out_sec = f64::INFINITY),
                "clip 0: source_out_sec must be finite (got inf)",
            ),
            (
                "NaN timeline start",
                Box::new(|c: &mut MixdownClip| c.timeline_start_sec = f64::NAN),
                "clip 0: timeline_start_sec must be finite (got NaN)",
            ),
            (
                "NaN gain",
                Box::new(|c: &mut MixdownClip| c.gain = f32::NAN),
                "clip 0: gain must be finite (got NaN)",
            ),
            (
                "infinite pan",
                Box::new(|c: &mut MixdownClip| c.pan = f32::INFINITY),
                "clip 0: pan must be finite (got inf)",
            ),
            (
                "NaN fade_in",
                Box::new(|c: &mut MixdownClip| c.fade_in_sec = f64::NAN),
                "clip 0: fade_in_sec must be finite (got NaN)",
            ),
            (
                "negative infinite fade_out",
                Box::new(|c: &mut MixdownClip| c.fade_out_sec = f64::NEG_INFINITY),
                "clip 0: fade_out_sec must be finite (got -inf)",
            ),
            (
                "NaN speed",
                Box::new(|c: &mut MixdownClip| c.speed = f64::NAN),
                "clip 0: speed must be finite (got NaN)",
            ),
        ];
        for (name, mutate, expected) in cases {
            let mut clip = base_clip();
            mutate(&mut clip);
            assert_eq!(
                validate_mixdown_clips(&[clip]),
                vec![expected.to_string()],
                "case {name}"
            );
        }
    }

    #[test]
    fn validate_mixdown_clips_collects_in_order_and_first_error_matches() {
        let mut bad_timeline = base_clip();
        bad_timeline.timeline_start_sec = -1.0;
        let mut bad_gain_pan = base_clip();
        bad_gain_pan.gain = -0.5;
        bad_gain_pan.pan = 1.5;
        let clips = vec![base_clip(), bad_timeline, bad_gain_pan];
        let warnings = validate_mixdown_clips(&clips);
        assert_eq!(
            warnings,
            vec![
                "clip 1: timeline_start_sec must be >= 0 (got -1)".to_string(),
                "clip 2: gain must be >= 0 (got -0.5)".to_string(),
                "clip 2: pan must be within -1.0..=1.0 (got 1.5); out-of-range pan is rejected, not clamped"
                    .to_string(),
            ]
        );
        assert_eq!(first_validation_error(&clips), warnings.first().cloned());
        assert_eq!(
            first_validation_error(&clips),
            Some("clip 1: timeline_start_sec must be >= 0 (got -1)".to_string())
        );
    }

    // --- extractor: mixdown_clips_from_project[_with_skipped] ----------------
    //
    // Fixtures follow the minimal-Project serde pattern in
    // `shapes.rs::test_project` / `model.rs::test_project`: a full
    // `model::Project` parsed from JSON, then fields mutated where
    // JSON cannot spell a value (NaN pan/volume, ...).

    fn fx_clip(id: &str, media_id: &str, track_id: &str) -> serde_json::Value {
        serde_json::json!({
            "id": id,
            "mediaId": media_id,
            "trackId": track_id,
            "startTime": 0.0,
            "duration": 4.0,
            "inPoint": 0.0,
            "outPoint": 4.0,
            "effects": [],
            "audioEffects": [],
            "transform": {"position": {"x": 0.5, "y": 0.5},
                          "scale": {"x": 1, "y": 1}, "rotation": 0,
                          "anchor": {"x": 0.5, "y": 0.5}, "opacity": 1},
            "volume": 1.0,
            "keyframes": []
        })
    }

    fn fx_track(id: &str, clips: Vec<serde_json::Value>) -> serde_json::Value {
        serde_json::json!({
            "id": id,
            "name": id,
            "type": "audio",
            "clips": clips,
            "transitions": [],
            "locked": false,
            "hidden": false,
            "muted": false,
            "solo": false
        })
    }

    /// One-clip track whose clip id/media id derive from the track id.
    fn fx_one_clip_track(track_id: &str) -> serde_json::Value {
        fx_track(
            track_id,
            vec![fx_clip(
                &format!("{track_id}-clip"),
                &format!("m-{track_id}"),
                track_id,
            )],
        )
    }

    fn fx_media(id: &str, media_type: &str, metadata: serde_json::Value) -> serde_json::Value {
        serde_json::json!({"id": id, "name": id, "type": media_type, "metadata": metadata})
    }

    fn fx_project(
        tracks: Vec<serde_json::Value>,
        media: Vec<serde_json::Value>,
        master_volume: Option<f64>,
    ) -> model::Project {
        let mut timeline = serde_json::json!({"tracks": tracks});
        if let Some(volume) = master_volume {
            timeline["masterAudioRack"] =
                serde_json::json!({"effects": [], "volume": volume, "pan": 0});
        }
        serde_json::from_value(serde_json::json!({
            "id": "p-mixdown",
            "name": "Mixdown Project",
            "createdAt": 0,
            "modifiedAt": 0,
            "settings": {"width": 1920, "height": 1080, "frameRate": 30.0,
                         "sampleRate": 48000, "channels": 2},
            "mediaLibrary": {"items": media},
            "timeline": timeline,
        }))
        .expect("minimal project JSON must parse")
    }

    fn fx_extract(project: &model::Project) -> MixdownClipsWithSkipped {
        mixdown_clips_from_project_with_skipped(project, &|media_id: &str| {
            if media_id == "missing" {
                None
            } else {
                Some(PathBuf::from(format!("media/{media_id}.wav")))
            }
        })
    }

    fn fx_sources(clips: &[MixdownClip]) -> Vec<PathBuf> {
        clips.iter().map(|clip| clip.source.clone()).collect()
    }

    fn fx_pan_effect(id: &str, value: f64, enabled: bool) -> serde_json::Value {
        serde_json::json!({"id": id, "type": "pan",
                           "params": {"value": value}, "enabled": enabled})
    }

    #[test]
    fn extractor_empty_project_yields_no_clips_and_no_skips() {
        assert_eq!(fx_extract(&fx_project(vec![], vec![], None)), (Vec::new(), 0));
        // A track with no clips is likewise empty, not a skip.
        let project = fx_project(vec![fx_track("t-empty", vec![])], vec![], None);
        assert_eq!(fx_extract(&project), (Vec::new(), 0));
        assert!(mixdown_clips_from_project(&project, &|_: &str| {
            Some(PathBuf::from("x.wav"))
        })
        .is_empty());
    }

    #[test]
    fn extractor_gain_product_track_master_clip_and_builder_valid() {
        // Track 0.5 * master 0.5 * clip 0.8 = 0.2 (linear product).
        let mut clip = fx_clip("c1", "m1", "t1");
        clip["volume"] = serde_json::json!(0.8);
        clip["startTime"] = serde_json::json!(2.5);
        let mut track = fx_track("t1", vec![clip]);
        track["audioRack"] =
            serde_json::json!({"effects": [], "volume": 0.5, "pan": 0.0});
        let project = fx_project(vec![track], vec![], Some(0.5));
        let (clips, skipped) = fx_extract(&project);
        assert_eq!(skipped, 0);
        assert_eq!(clips.len(), 1);
        assert!((clips[0].gain - 0.2).abs() < 1e-6, "gain {}", clips[0].gain);
        assert_eq!(clips[0].timeline_start_sec, 2.5);
        assert_eq!(clips[0].source, PathBuf::from("media/m1.wav"));
        // Extracted clips validate against the T1207 builder as-is.
        assert!(build_timeline_mixdown_args(&clips, Path::new("out.wav")).is_ok());
    }

    #[test]
    fn extractor_rack_fx_chains_from_track_and_master_racks() {
        // S1: enabled mappable slots become chains through
        // audio_fx_filter_chain; a bypassed gain and an enabled
        // reverb (unmappable) contribute nothing.
        let mut track = fx_track("t1", vec![fx_clip("c1", "m1", "t1")]);
        track["audioRack"] = serde_json::json!({
            "effects": [
                {"id": "eq1", "type": "eq", "bypassed": false,
                 "params": {"lowGain": 3, "midGain": -2, "midFreq": 800,
                            "midQ": 2, "highGain": 4}},
                {"id": "g1", "type": "gain", "bypassed": true,
                 "params": {"gainDb": 6}},
                {"id": "r1", "type": "reverb", "bypassed": false,
                 "params": {"wetLevel": 0.5}}
            ],
            "volume": 0.5, "pan": 0
        });
        let mut project = fx_project(vec![track], vec![], None);
        project.timeline.master_audio_rack = Some(
            serde_json::from_value(serde_json::json!({
                "effects": [
                    {"id": "lim1", "type": "limiter", "bypassed": false,
                     "params": {"ceiling": -2, "release": 0.15}}
                ],
                "volume": 0.5, "pan": 0
            }))
            .expect("master rack JSON must parse"),
        );
        let (clips, skipped) = fx_extract(&project);
        assert_eq!((clips.len(), skipped), (1, 0));
        assert_eq!(
            clips[0].track_fx_chain.as_deref(),
            Some("lowshelf=frequency=120:gain=3,equalizer=frequency=800:width_type=q:width=2:gain=-2,highshelf=frequency=6000:gain=4")
        );
        assert_eq!(
            clips[0].master_fx_chain.as_deref(),
            Some("alimiter=limit=0.7943:release=150")
        );
        // Both chains land in the graph: track after pan/fades,
        // master once after amix.
        let graph = filter_of(&build_ok(&clips));
        assert!(
            graph.contains(
                ",lowshelf=frequency=120:gain=3,equalizer=frequency=800:width_type=q:width=2:gain=-2,highshelf=frequency=6000:gain=4,adelay="
            ),
            "{graph}"
        );
        assert!(
            graph.contains("normalize=0,alimiter=limit=0.7943:release=150,alimiter=limit=0.99"),
            "{graph}"
        );
        // The preview override replaces only the master gain
        // factor (0.5 track * 1.0 override = 0.5, vs baked 0.25);
        // the master FX chain is still carried.
        let (preview, _) = mixdown_clips_from_project_with_master_override(
            &project,
            &|media_id: &str| Some(PathBuf::from(format!("media/{media_id}.wav"))),
            Some(1.0),
        );
        assert_eq!(preview[0].master_fx_chain, clips[0].master_fx_chain);
        assert!((preview[0].gain - 0.5).abs() < 1e-6, "gain {}", preview[0].gain);

        // No racks anywhere: both chains absent (legacy plan).
        let project = fx_project(vec![fx_one_clip_track("t1")], vec![], None);
        let (clips, _) = fx_extract(&project);
        assert_eq!(clips[0].track_fx_chain, None);
        assert_eq!(clips[0].master_fx_chain, None);
    }

    #[test]
    fn extractor_gain_defaults_unity_and_sanitizes_factors() {
        // No racks anywhere, no clip volume key (serde default 1.0):
        // every factor is unity.
        let mut clip = fx_clip("c1", "m1", "t1");
        clip.as_object_mut().expect("clip object").remove("volume");
        let project = fx_project(vec![fx_track("t1", vec![clip])], vec![], None);
        let (clips, skipped) = fx_extract(&project);
        assert_eq!((clips.len(), skipped), (1, 0));
        assert_eq!(clips[0].gain, 1.0);

        // Builders for the sanitization cases below.
        let base = |clip_volume: f64, rack: Option<f64>, master: Option<f64>| {
            let mut clip = fx_clip("c1", "m1", "t1");
            clip["volume"] = serde_json::json!(clip_volume);
            let mut track = fx_track("t1", vec![clip]);
            if let Some(volume) = rack {
                track["audioRack"] =
                    serde_json::json!({"effects": [], "volume": volume, "pan": 0});
            }
            fx_project(vec![track], vec![], master)
        };
        // Non-finite clip volume -> unity factor (0.5 * 0.5 * 1 = 0.25).
        let mut project = base(0.8, Some(0.5), Some(0.5));
        project.timeline.tracks[0].clips[0].volume = f64::NAN;
        let (clips, _) = fx_extract(&project);
        assert!((clips[0].gain - 0.25).abs() < 1e-6, "gain {}", clips[0].gain);
        // Negative rack volume clamps to 0 -> silence product.
        let (clips, _) = fx_extract(&base(0.8, Some(-2.0), Some(0.5)));
        assert_eq!(clips[0].gain, 0.0);
        // Finite factors above the 0..4 range clamp: 4 * 4 * 4 = 64.
        let (clips, _) = fx_extract(&base(99.0, Some(99.0), Some(99.0)));
        assert_eq!(clips[0].gain, 64.0);
        // Non-finite rack volume -> unity (1 * 1 * 0.5 = 0.5).
        let mut project = base(1.0, Some(0.5), Some(0.5));
        project.timeline.tracks[0].audio_rack.as_mut().expect("rack").volume =
            Some(f64::INFINITY);
        let (clips, _) = fx_extract(&project);
        assert!((clips[0].gain - 0.5).abs() < 1e-6, "gain {}", clips[0].gain);
    }

    #[test]
    fn extractor_mute_solo_web_rule_cases() {
        // No solo anywhere: muted excluded, plain included.
        let mut muted = fx_one_clip_track("muted");
        muted["muted"] = serde_json::json!(true);
        let project = fx_project(vec![muted, fx_one_clip_track("plain")], vec![], None);
        let (clips, skipped) = fx_extract(&project);
        assert_eq!(skipped, 0, "inaudible clips are excluded, not skipped");
        assert_eq!(fx_sources(&clips), [PathBuf::from("media/m-plain.wav")]);

        // Solo suppresses non-solo tracks except solo-safe (Some(true));
        // solo_safe=false does not save a track; mute beats solo-safe.
        let mut soloed = fx_one_clip_track("soloed");
        soloed["solo"] = serde_json::json!(true);
        let mut safe = fx_one_clip_track("safe");
        safe["soloSafe"] = serde_json::json!(true);
        let mut not_safe = fx_one_clip_track("not-safe");
        not_safe["soloSafe"] = serde_json::json!(false);
        let mut muted_safe = fx_one_clip_track("muted-safe");
        muted_safe["muted"] = serde_json::json!(true);
        muted_safe["soloSafe"] = serde_json::json!(true);
        let project = fx_project(
            vec![
                fx_one_clip_track("plain"),
                soloed,
                safe,
                not_safe,
                muted_safe,
            ],
            vec![],
            None,
        );
        let (clips, _) = fx_extract(&project);
        assert_eq!(
            fx_sources(&clips),
            [
                PathBuf::from("media/m-soloed.wav"),
                PathBuf::from("media/m-safe.wav"),
            ]
        );

        // A muted solo track still counts as any_solo (web subtlety):
        // it is silent itself and suppresses the plain track.
        let mut muted_solo = fx_one_clip_track("muted-solo");
        muted_solo["muted"] = serde_json::json!(true);
        muted_solo["solo"] = serde_json::json!(true);
        let project = fx_project(vec![muted_solo, fx_one_clip_track("plain")], vec![], None);
        let (clips, _) = fx_extract(&project);
        assert!(clips.is_empty(), "muted solo suppresses others: {clips:?}");

        // A hidden solo track neither plays nor suppresses others.
        let mut hidden_solo = fx_one_clip_track("hidden-solo");
        hidden_solo["hidden"] = serde_json::json!(true);
        hidden_solo["solo"] = serde_json::json!(true);
        let project = fx_project(vec![hidden_solo, fx_one_clip_track("plain")], vec![], None);
        let (clips, _) = fx_extract(&project);
        assert_eq!(fx_sources(&clips), [PathBuf::from("media/m-plain.wav")]);
    }

    #[test]
    fn extractor_solo_without_audio_clips_suppresses_nothing() {
        // Web subtlety (audio-engine.ts:375-377): a soloed track whose
        // only clip is not audio-capable (here an image) does not
        // silence other tracks.
        let mut solo_image = fx_one_clip_track("solo-image");
        solo_image["solo"] = serde_json::json!(true);
        let media = vec![fx_media("m-solo-image", "image", serde_json::json!({}))];
        let project = fx_project(
            vec![solo_image, fx_one_clip_track("plain")],
            media,
            None,
        );
        let (clips, _) = fx_extract(&project);
        assert_eq!(fx_sources(&clips), [PathBuf::from("media/m-plain.wav")]);
    }

    #[test]
    fn extractor_capability_rules_and_all_track_types() {
        // One track per case, in order; for library-present media
        // capability decides inclusion, not the track's `type` (a
        // video track with audio contributes). Library-absent media
        // is capable only on an audio track (last two cases).
        let mut cases: Vec<(serde_json::Value, Option<serde_json::Value>)> = Vec::new();
        let mut add = |track_id: &str, track_type: &str, media: Option<serde_json::Value>| {
            let mut track = fx_one_clip_track(track_id);
            track["type"] = serde_json::json!(track_type);
            cases.push((track, media));
        };
        add(
            "exp-false",
            "video",
            Some(fx_media(
                "m-exp-false",
                "video",
                serde_json::json!({"hasAudio": false, "channels": 2, "sampleRate": 48000}),
            )),
        );
        add(
            "exp-true",
            "video",
            Some(fx_media(
                "m-exp-true",
                "video",
                serde_json::json!({"hasAudio": true, "channels": 0, "sampleRate": 0}),
            )),
        );
        add(
            "audio-type",
            "audio",
            Some(fx_media("m-audio-type", "audio", serde_json::json!({}))),
        );
        add(
            "video-channels",
            "video",
            Some(fx_media(
                "m-video-channels",
                "video",
                serde_json::json!({"channels": 2, "sampleRate": 0}),
            )),
        );
        add(
            "video-rate",
            "video",
            Some(fx_media(
                "m-video-rate",
                "video",
                serde_json::json!({"channels": 0, "sampleRate": 48000}),
            )),
        );
        add(
            "video-silent",
            "video",
            Some(fx_media(
                "m-video-silent",
                "video",
                serde_json::json!({"channels": 0, "sampleRate": 0}),
            )),
        );
        add(
            "image",
            "video",
            Some(fx_media("m-image", "image", serde_json::json!({}))),
        );
        // No library item at all on an audio track: capable, the
        // resolver gates (spec §4.3/§13.5, T1555).
        add("no-library-item", "audio", None);
        // No library item on a video track: NOT capable — absent
        // media is capable only on audio tracks.
        add("no-library-item-video", "video", None);
        drop(add);

        let tracks: Vec<serde_json::Value> =
            cases.iter().map(|(track, _)| track.clone()).collect();
        let media: Vec<serde_json::Value> = cases
            .iter()
            .filter_map(|(_, media)| media.clone())
            .collect();
        let project = fx_project(tracks, media, None);
        let (clips, skipped) = fx_extract(&project);
        assert_eq!(skipped, 0, "incapable clips are excluded, not skipped");
        assert_eq!(
            fx_sources(&clips),
            [
                PathBuf::from("media/m-exp-true.wav"),
                PathBuf::from("media/m-audio-type.wav"),
                PathBuf::from("media/m-video-channels.wav"),
                PathBuf::from("media/m-video-rate.wav"),
                PathBuf::from("media/m-no-library-item.wav"),
            ]
        );
    }

    #[test]
    fn extractor_missing_or_empty_path_skips_and_counts() {
        let missing_clip = fx_clip("c-missing", "missing", "t1");
        let mut muted_missing_track =
            fx_track("t-muted", vec![fx_clip("c-mm", "missing", "t-muted")]);
        muted_missing_track["muted"] = serde_json::json!(true);
        let project = fx_project(
            vec![
                fx_track(
                    "t1",
                    vec![missing_clip, fx_clip("c-good", "m-good", "t1")],
                ),
                muted_missing_track,
            ],
            vec![],
            None,
        );
        let (clips, skipped) = fx_extract(&project);
        // Only the audible missing-path clip counts; the muted one is
        // excluded by audibility before the resolver is consulted.
        assert_eq!(skipped, 1);
        assert_eq!(fx_sources(&clips), [PathBuf::from("media/m-good.wav")]);
        // The Vec-only wrapper returns the same clips.
        let wrapped = mixdown_clips_from_project(&project, &|media_id: &str| {
            if media_id == "missing" {
                None
            } else {
                Some(PathBuf::from(format!("media/{media_id}.wav")))
            }
        });
        assert_eq!(wrapped, clips);

        // An empty resolved path is treated as missing.
        let project = fx_project(
            vec![fx_track("t1", vec![fx_clip("c1", "empty", "t1")])],
            vec![],
            None,
        );
        let (clips, skipped) = mixdown_clips_from_project_with_skipped(
            &project,
            &|media_id: &str| {
                if media_id == "empty" {
                    Some(PathBuf::new())
                } else {
                    Some(PathBuf::from(format!("media/{media_id}.wav")))
                }
            },
        );
        assert_eq!((clips.len(), skipped), (0, 1));
    }

    #[test]
    fn extractor_pan_track_rack_wins_else_clip_effect() {
        // (a) Track rack pan present -> wins over the clip pan effect.
        let mut clip_a = fx_clip("ca", "ma", "ta");
        clip_a["audioEffects"] = serde_json::json!([fx_pan_effect("ea", -0.5, true)]);
        let mut track_a = fx_track("ta", vec![clip_a]);
        track_a["audioRack"] =
            serde_json::json!({"effects": [], "volume": 1, "pan": 0.5});
        // (b) No rack -> clip pan effect (audioEffects).
        let mut clip_b = fx_clip("cb", "mb", "tb");
        clip_b["audioEffects"] = serde_json::json!([fx_pan_effect("eb", -0.25, true)]);
        // (c) audioEffects empty -> legacy effects list is searched.
        let mut clip_c = fx_clip("cc", "mc", "tc");
        clip_c["effects"] = serde_json::json!([fx_pan_effect("ec", 0.75, true)]);
        // (d) audioEffects non-empty with only a disabled pan -> the
        // effects list is NOT searched (web list precedence) -> 0.
        let mut clip_d = fx_clip("cd", "md", "td");
        clip_d["audioEffects"] = serde_json::json!([fx_pan_effect("ed", 0.9, false)]);
        clip_d["effects"] = serde_json::json!([fx_pan_effect("ed2", 0.9, true)]);
        // (e) Neither source -> centre.
        // (f) Rack pan out of range -> clamped to 1.
        let mut track_f = fx_track("tf", vec![fx_clip("cf", "mf", "tf")]);
        track_f["audioRack"] =
            serde_json::json!({"effects": [], "volume": 1, "pan": 2.0});

        let project = fx_project(
            vec![
                track_a,
                fx_track("tb", vec![clip_b]),
                fx_track("tc", vec![clip_c]),
                fx_track("td", vec![clip_d]),
                fx_track("te", vec![fx_clip("ce", "me", "te")]),
                track_f,
            ],
            vec![],
            None,
        );
        let (clips, _) = fx_extract(&project);
        let pans: Vec<f32> = clips.iter().map(|clip| clip.pan).collect();
        assert_eq!(pans, [0.5, -0.25, 0.75, 0.0, 0.0, 1.0]);

        // Non-finite rack pan falls back to the clip pan effect.
        let mut project = fx_project(vec![fx_track("tb", vec![{
            let mut clip = fx_clip("cb", "mb", "tb");
            clip["audioEffects"] = serde_json::json!([fx_pan_effect("eb", -0.25, true)]);
            clip
        }])], vec![], None);
        project.timeline.tracks[0].audio_rack = Some(model::AudioRack {
            effects: Vec::new(),
            volume: None,
            pan: Some(f64::NAN),
            extra: std::collections::BTreeMap::new(),
        });
        let (clips, _) = fx_extract(&project);
        assert_eq!(clips[0].pan, -0.25);
    }

    #[test]
    fn extractor_fade_and_speed_mapping() {
        // 1: fades verbatim, speed 2, explicit in/out verbatim.
        let mut c1 = fx_clip("c1", "m1", "t1");
        c1["fade"] = serde_json::json!({"fadeIn": 0.25, "fadeOut": 0.5});
        c1["speed"] = serde_json::json!(2.0);
        c1["inPoint"] = serde_json::json!(1.0);
        c1["outPoint"] = serde_json::json!(5.0);
        c1["duration"] = serde_json::json!(2.0);
        // 2: no fade key, no speed key -> 0, 0, 1.0.
        let c2 = fx_clip("c2", "m2", "t1");
        // 3: negative speed -> magnitude 2 (direction not represented).
        let mut c3 = fx_clip("c3", "m3", "t1");
        c3["speed"] = serde_json::json!(-2.0);
        // 4: speed keyframes present -> base speed only (2, not the ramp).
        let mut c4 = fx_clip("c4", "m4", "t1");
        c4["speed"] = serde_json::json!(2.0);
        c4["speedKeyframes"] = serde_json::json!([
            {"id": "k1", "time": 0.0, "speed": 3.0, "easing": "linear"}
        ]);
        // 5: speed 0 -> 1.0 (web non-finite/0 fallback).
        let mut c5 = fx_clip("c5", "m5", "t1");
        c5["speed"] = serde_json::json!(0.0);
        // 6/7: builder-range clamps 0.1 -> 0.25 and 99 -> 4.
        let mut c6 = fx_clip("c6", "m6", "t1");
        c6["speed"] = serde_json::json!(0.1);
        let mut c7 = fx_clip("c7", "m7", "t1");
        c7["speed"] = serde_json::json!(99.0);

        let project = fx_project(
            vec![fx_track("t1", vec![c1, c2, c3, c4, c5, c6, c7])],
            vec![],
            None,
        );
        let (clips, skipped) = fx_extract(&project);
        assert_eq!(skipped, 0);
        assert_eq!(clips.len(), 7);
        assert_eq!((clips[0].fade_in_sec, clips[0].fade_out_sec), (0.25, 0.5));
        assert_eq!((clips[0].source_in_sec, clips[0].source_out_sec), (1.0, 5.0));
        assert_eq!((clips[1].fade_in_sec, clips[1].fade_out_sec), (0.0, 0.0));
        let speeds: Vec<f64> = clips.iter().map(|clip| clip.speed).collect();
        assert_eq!(speeds, [2.0, 1.0, 2.0, 2.0, 1.0, MIN_SPEED, MAX_SPEED]);
        // Every extracted clip validates against the builder.
        assert!(build_timeline_mixdown_args(&clips, Path::new("out.wav")).is_ok());
    }

    #[test]
    fn extractor_source_out_fallback_is_in_plus_duration_times_speed() {
        // Model `duration` is timeline (post-speed) seconds, so the
        // derived source span is duration * speed, not duration / speed.
        let mut a = fx_clip("ca", "ma", "t1");
        a["inPoint"] = serde_json::json!(1.5);
        a["outPoint"] = serde_json::json!(0.0); // absent-equivalent -> fallback
        a["duration"] = serde_json::json!(2.0);
        a["speed"] = serde_json::json!(2.0);
        // Explicit finite out > in wins verbatim over the derived span
        // (derived would be 1 + 3*2 = 7).
        let mut b = fx_clip("cb", "mb", "t1");
        b["inPoint"] = serde_json::json!(1.0);
        b["outPoint"] = serde_json::json!(5.0);
        b["duration"] = serde_json::json!(3.0);
        b["speed"] = serde_json::json!(2.0);
        // out == in (freeze-shaped) also falls back.
        let mut c = fx_clip("cc", "mc", "t1");
        c["inPoint"] = serde_json::json!(2.0);
        c["outPoint"] = serde_json::json!(2.0);
        c["duration"] = serde_json::json!(1.0);
        // Slow speed: fallback shrinks the source span.
        let mut d = fx_clip("cd", "md", "t1");
        d["inPoint"] = serde_json::json!(0.0);
        d["outPoint"] = serde_json::json!(-1.0);
        d["duration"] = serde_json::json!(4.0);
        d["speed"] = serde_json::json!(0.5);

        let project = fx_project(vec![fx_track("t1", vec![a, b, c, d])], vec![], None);
        let (clips, skipped) = fx_extract(&project);
        assert_eq!(skipped, 0);
        assert_eq!((clips[0].source_in_sec, clips[0].source_out_sec), (1.5, 5.5));
        assert_eq!(clips[0].effective_duration_sec(), 2.0);
        assert_eq!((clips[1].source_in_sec, clips[1].source_out_sec), (1.0, 5.0));
        assert_eq!((clips[2].source_in_sec, clips[2].source_out_sec), (2.0, 3.0));
        assert_eq!((clips[3].source_in_sec, clips[3].source_out_sec), (0.0, 2.0));
    }

    #[test]
    fn extractor_sanitizes_times_and_skips_unusable_duration() {
        let mut good = fx_clip("c-good", "m-good", "t1");
        good["fade"] = serde_json::json!({"fadeIn": 0.25, "fadeOut": 0.5});
        let mut bad_duration = fx_clip("c-bad", "m-bad", "t1");
        bad_duration["duration"] = serde_json::json!(4.0);
        let mut project = fx_project(
            vec![fx_track("t1", vec![good, bad_duration])],
            vec![],
            None,
        );
        let clip = &mut project.timeline.tracks[0].clips[0];
        clip.start_time = f64::NAN; // -> 0.0
        clip.in_point = -3.0; // -> 0.0 (out 4.0 still usable)
        clip.fade = Some(model::ClipFade {
            fade_in: -0.5, // -> 0.0
            fade_out: f64::NAN, // -> 0.0
            origin: None,
            extra: std::collections::BTreeMap::new(),
        });
        project.timeline.tracks[0].clips[1].duration = 0.0; // unusable -> skipped
        let (clips, skipped) = fx_extract(&project);
        assert_eq!(skipped, 1);
        assert_eq!(clips.len(), 1);
        assert_eq!(clips[0].timeline_start_sec, 0.0);
        assert_eq!(clips[0].source_in_sec, 0.0);
        assert_eq!(clips[0].source_out_sec, 4.0);
        assert_eq!((clips[0].fade_in_sec, clips[0].fade_out_sec), (0.0, 0.0));
    }

    #[test]
    fn extractor_preserves_track_then_clip_order() {
        // Stored order wins over start times (no re-sorting).
        let mut late = fx_clip("c-late", "m-late", "t2");
        late["startTime"] = serde_json::json!(9.0);
        let mut early = fx_clip("c-early", "m-early", "t2");
        early["startTime"] = serde_json::json!(1.0);
        let project = fx_project(
            vec![
                fx_track("t1", vec![fx_clip("c1", "m-first", "t1")]),
                fx_track("t2", vec![late, early]),
            ],
            vec![],
            None,
        );
        let (clips, _) = fx_extract(&project);
        assert_eq!(
            fx_sources(&clips),
            [
                PathBuf::from("media/m-first.wav"),
                PathBuf::from("media/m-late.wav"),
                PathBuf::from("media/m-early.wav"),
            ]
        );
        let starts: Vec<f64> = clips.iter().map(|clip| clip.timeline_start_sec).collect();
        assert_eq!(starts, [0.0, 9.0, 1.0]);
    }

    // --- extractor master override (PREVIEW-AUDIO-P1-SPEC D2) ----------------

    #[test]
    fn extractor_master_override_none_matches_baked_wrappers() {
        // Clip 0.8 * track rack 0.5 * baked master 0.25 = 0.1.
        let mut clip = fx_clip("c1", "m1", "t1");
        clip["volume"] = serde_json::json!(0.8);
        let mut track = fx_track("t1", vec![clip]);
        track["audioRack"] =
            serde_json::json!({"effects": [], "volume": 0.5, "pan": 0.0});
        let project = fx_project(vec![track], vec![], Some(0.25));
        let resolver = |media_id: &str| Some(PathBuf::from(format!("media/{media_id}.wav")));

        let baked = mixdown_clips_from_project_with_skipped(&project, &resolver);
        assert_eq!(baked.1, 0);
        assert_eq!(baked.0.len(), 1);
        assert!((baked.0[0].gain - 0.1).abs() < 1e-6, "gain {}", baked.0[0].gain);

        // None delegates to the baked behaviour: clone-equal to both
        // existing wrappers on the same fixture.
        let none = mixdown_clips_from_project_with_master_override(&project, &resolver, None);
        assert_eq!(none, baked);
        assert_eq!(none.0, mixdown_clips_from_project(&project, &resolver));
    }

    #[test]
    fn extractor_master_override_replaces_baked_master_factor() {
        let build = |master_volume: Option<f64>| {
            let mut clip = fx_clip("c1", "m1", "t1");
            clip["volume"] = serde_json::json!(0.8);
            let mut track = fx_track("t1", vec![clip]);
            track["audioRack"] =
                serde_json::json!({"effects": [], "volume": 0.5, "pan": 0.0});
            fx_project(vec![track], vec![], master_volume)
        };
        let resolver = |media_id: &str| Some(PathBuf::from(format!("media/{media_id}.wav")));
        let project = build(Some(0.25));
        let (baked, _) = mixdown_clips_from_project_with_skipped(&project, &resolver);

        // Some(1.0): 0.8 * 0.5 * 1.0 = 0.4 (baked master 0.25 dropped);
        // every other field is identical to the baked clip.
        let (unity, skipped) =
            mixdown_clips_from_project_with_master_override(&project, &resolver, Some(1.0));
        assert_eq!(skipped, 0);
        assert_eq!(unity.len(), 1);
        assert!((unity[0].gain - 0.4).abs() < 1e-6, "gain {}", unity[0].gain);
        assert!((unity[0].gain - baked[0].gain * 4.0).abs() < 1e-6);
        let mut expected = baked.clone();
        expected[0].gain = unity[0].gain;
        assert_eq!(unity, expected);

        // Some(1.0) on a mastered project == baked extraction of the
        // identical project with the master rack absent.
        let (absent, _) =
            mixdown_clips_from_project_with_skipped(&build(None), &resolver);
        assert_eq!(unity, absent);
    }

    #[test]
    fn extractor_master_override_sanitizes_like_other_gains() {
        // Same fixture as above: clip 0.8 * track rack 0.5, master
        // factor supplied by the override.
        let mut clip = fx_clip("c1", "m1", "t1");
        clip["volume"] = serde_json::json!(0.8);
        let mut track = fx_track("t1", vec![clip]);
        track["audioRack"] =
            serde_json::json!({"effects": [], "volume": 0.5, "pan": 0.0});
        let project = fx_project(vec![track], vec![], Some(0.25));
        let resolver = |media_id: &str| Some(PathBuf::from(format!("media/{media_id}.wav")));

        // (override, hand-computed gain): non-finite -> unity (0.4),
        // finite above 4 clamps to 4 (0.8 * 0.5 * 4 = 1.6), negative
        // clamps to 0, and 0.25 reproduces the baked product (0.1).
        let cases: [(f32, f32); 5] = [
            (f32::NAN, 0.4),
            (f32::INFINITY, 0.4),
            (99.0, 1.6),
            (-1.0, 0.0),
            (0.25, 0.1),
        ];
        for (master_override, expected_gain) in cases {
            let (clips, skipped) = mixdown_clips_from_project_with_master_override(
                &project,
                &resolver,
                Some(master_override),
            );
            assert_eq!(skipped, 0, "override {master_override}");
            assert_eq!(clips.len(), 1, "override {master_override}");
            assert!(
                (clips[0].gain - expected_gain).abs() < 1e-6,
                "override {master_override}: gain {}, expected {expected_gain}",
                clips[0].gain
            );
        }
    }

    // --- mixdown_plan_hash (PREVIEW-AUDIO-P1-SPEC D3) -------------------------

    /// A fully populated clip: every hashed field carries a
    /// distinctive non-default value.
    fn populated_clip() -> MixdownClip {
        MixdownClip {
            source: PathBuf::from("b.wav"),
            source_in_sec: 1.0,
            source_out_sec: 5.0,
            timeline_start_sec: 2.0,
            gain: 0.25,
            pan: -0.5,
            fade_in_sec: 0.5,
            fade_out_sec: 0.25,
            speed: 2.0,
            automation_volume: None,
            automation_pan: None,
            clip_automation_volume: None,
            clip_automation_pan: None,
            track_fx_chain: None,
            master_fx_chain: None,
        }
    }

    #[test]
    fn mixdown_plan_hash_empty_plan_is_pinned() {
        // FNV-1a over the prefix fields only (0u64 LE, 0xFF,
        // 48000u64 LE) -- a defined constant, not the bare offset
        // basis (D3 seed/step-0 rows).
        let empty = mixdown_plan_hash(&[]);
        assert_eq!(empty, 3_183_336_388_138_015_915_u64);
        assert_eq!(mixdown_plan_hash(&[]), empty, "stable across calls");
        assert_ne!(empty, mixdown_plan_hash(&[base_clip()]));
    }

    #[test]
    fn mixdown_plan_hash_stable_and_clone_equal() {
        let clip = populated_clip();
        let first = mixdown_plan_hash(&[clip.clone()]);
        assert_eq!(mixdown_plan_hash(&[clip]), first);
        assert_eq!(mixdown_plan_hash(&[populated_clip()]), first);
    }

    #[test]
    fn mixdown_plan_hash_flips_on_each_field() {
        // Each mutator changes exactly one hashed field of an
        // otherwise populated clip; the hash must flip (15 cases).
        let base_hash = mixdown_plan_hash(&[populated_clip()]);
        let cases: Vec<(&str, Box<dyn Fn(&mut MixdownClip)>)> = vec![
            ("source", Box::new(|c: &mut MixdownClip| c.source = PathBuf::from("other.wav"))),
            ("source_in_sec", Box::new(|c: &mut MixdownClip| c.source_in_sec = 1.5)),
            ("source_out_sec", Box::new(|c: &mut MixdownClip| c.source_out_sec = 6.0)),
            ("timeline_start_sec", Box::new(|c: &mut MixdownClip| c.timeline_start_sec = 3.0)),
            ("gain", Box::new(|c: &mut MixdownClip| c.gain = 0.5)),
            ("pan", Box::new(|c: &mut MixdownClip| c.pan = 0.5)),
            ("fade_in_sec", Box::new(|c: &mut MixdownClip| c.fade_in_sec = 0.75)),
            ("fade_out_sec", Box::new(|c: &mut MixdownClip| c.fade_out_sec = 0.75)),
            ("speed", Box::new(|c: &mut MixdownClip| c.speed = 1.5)),
            (
                "automation_volume",
                Box::new(|c: &mut MixdownClip| {
                    c.automation_volume = Some(vec![(1.0, 0.5)]);
                }),
            ),
            (
                "automation_pan",
                Box::new(|c: &mut MixdownClip| {
                    c.automation_pan = Some(vec![(1.0, -0.5)]);
                }),
            ),
            (
                "clip_automation_volume",
                Box::new(|c: &mut MixdownClip| {
                    c.clip_automation_volume = Some(vec![(1.0, 0.5)]);
                }),
            ),
            (
                "clip_automation_pan",
                Box::new(|c: &mut MixdownClip| {
                    c.clip_automation_pan = Some(vec![(1.0, -0.5)]);
                }),
            ),
            (
                "track_fx_chain",
                Box::new(|c: &mut MixdownClip| {
                    c.track_fx_chain = Some("volume=1.9953".to_string());
                }),
            ),
            (
                "master_fx_chain",
                Box::new(|c: &mut MixdownClip| {
                    c.master_fx_chain = Some("volume=1.9953".to_string());
                }),
            ),
        ];
        for (name, mutate) in cases {
            let mut clip = populated_clip();
            mutate(&mut clip);
            assert_ne!(
                mixdown_plan_hash(&[clip]),
                base_hash,
                "case {name} must flip the hash"
            );
        }
    }

    #[test]
    fn mixdown_plan_hash_order_and_field_boundary_matter() {
        // Slice order is significant: the builder's amix inputs
        // follow it, so a reordered plan renders differently.
        let a = base_clip();
        let b = populated_clip();
        assert_ne!(
            mixdown_plan_hash(&[a.clone(), b.clone()]),
            mixdown_plan_hash(&[b, a])
        );

        // Separator/boundary pair: concatenated path bytes coincide
        // ("ab" + "c" == "a" + "bc") but the field boundaries
        // differ, so the hashes must differ.
        let clip_with_source = |source: &str| {
            let mut clip = base_clip();
            clip.source = PathBuf::from(source);
            clip
        };
        assert_ne!(
            mixdown_plan_hash(&[clip_with_source("ab"), clip_with_source("c")]),
            mixdown_plan_hash(&[clip_with_source("a"), clip_with_source("bc")])
        );
    }

    #[test]
    fn mixdown_plan_hash_is_total_over_nan() {
        // Builder validity is not the hash's concern: NaN bits hash
        // deterministically and differ from the finite twin.
        let mut nan_clip = populated_clip();
        nan_clip.gain = f32::NAN;
        let hash = mixdown_plan_hash(&[nan_clip.clone()]);
        assert_eq!(mixdown_plan_hash(&[nan_clip]), hash);
        assert_ne!(hash, mixdown_plan_hash(&[populated_clip()]));
    }

    #[test]
    fn mixdown_plan_hash_golden_two_clips() {
        // Golden vector pinning the D3 byte layout (see the
        // mixdown_plan_hash docs): prefix fields, then for a.wav
        // (base_clip) and b.wav (source 1..5 at timeline 2, gain
        // 0.25, pan 1, 0.5s fades, 2x) the length-prefixed source,
        // f64 bits, f32 bits and fade bits, then the Phase-2 lane
        // point counts (0/0/0/0: all four lanes absent), then the
        // S1 FX segment lengths (0/0 per clip: both chains absent),
        // 0xFF between fields. Deliberate layout changes:
        // 5925636384577853980 (pre-lane) -> 10553491606981374520
        // (track lanes) -> 8757711520005414108 (clip lanes
        // appended, still 0 counts here) -> 9960016139285549240
        // (rack FX fields appended, still 0 lengths here; verified
        // by a Python mirror of the layout, which first reproduced
        // the 8757711520005414108 golden). A deliberate layout
        // change must update this consciously.
        let second = MixdownClip {
            source: PathBuf::from("b.wav"),
            source_in_sec: 1.0,
            source_out_sec: 5.0,
            timeline_start_sec: 2.0,
            gain: 0.25,
            pan: 1.0,
            fade_in_sec: 0.5,
            fade_out_sec: 0.5,
            speed: 2.0,
            automation_volume: None,
            automation_pan: None,
            clip_automation_volume: None,
            clip_automation_pan: None,
            track_fx_chain: None,
            master_fx_chain: None,
        };
        assert_eq!(
            mixdown_plan_hash(&[base_clip(), second]),
            9_960_016_139_285_549_240_u64
        );
    }

    // --- track automation (Phase 2) ------------------------------------------

    #[test]
    fn automation_lane_sanitize_and_sample_ends_held() {
        // Dirty lane: unsorted, a negative time and a NaN value
        // (dropped), two points 0.5ms apart (collapsed keeping
        // the last), an out-of-range value (clamped to 4).
        let dirty = vec![
            (2.0, 0.5),
            (0.0, 1.0),
            (2.0005, 0.25),
            (-1.0, 3.0),
            (1.0, f64::NAN),
            (3.0, 99.0),
        ];
        let clean = sanitize_automation_lane(Some(&dirty), 0.0, 4.0);
        assert_eq!(clean, vec![(0.0, 1.0), (2.0005, 0.25), (3.0, 4.0)]);
        // Ends held, linear between points.
        assert_eq!(sample_automation_lane(&clean, -5.0), 1.0);
        assert_eq!(sample_automation_lane(&clean, 0.0), 1.0);
        let mid = sample_automation_lane(&clean, 1.00025);
        assert!((mid - 0.625).abs() < 1e-12, "mid {mid}");
        assert_eq!(sample_automation_lane(&clean, 2.0005), 0.25);
        assert_eq!(sample_automation_lane(&clean, 99.0), 4.0);
        assert_eq!(sample_automation_lane(&[], 1.0), 0.0);
        // Pan range clamps to -1..=1; empty/None sanitize to absent.
        assert_eq!(
            sanitize_automation_lane(Some(&[(0.0, -2.0), (1.0, 2.0)]), -1.0, 1.0),
            vec![(0.0, -1.0), (1.0, 1.0)]
        );
        assert!(sanitize_automation_lane(None, 0.0, 4.0).is_empty());
        // Pan split boundaries are the interior lane times only.
        let lane = vec![(0.0, -1.0), (2.0, 1.0), (4.0, 0.0)];
        assert_eq!(
            automation_pan_segments(&lane, 0.0, 4.0),
            vec![(0.0, 2.0), (2.0, 4.0)]
        );
        assert_eq!(automation_pan_segments(&[], 0.0, 4.0), vec![(0.0, 4.0)]);
    }

    #[test]
    fn automation_volume_expression_golden() {
        // Clip 0..4 at timeline 0, unity gain; lane 1.0 -> 0.5 at
        // 2s -> 1.0 at 4s. Breakpoints (t, gain*lane):
        // (0,1), (2,0.5), (4,1) — nested-if piecewise linear.
        let mut clip = base_clip();
        clip.automation_volume = Some(vec![(0.0, 1.0), (2.0, 0.5), (4.0, 1.0)]);
        let graph = filter_of(&build_ok(&[clip]));
        assert_eq!(
            graph,
            "[0:a]atrim=start=0.000000:end=4.000000,asetpts=PTS-STARTPTS,volume='if(lt(t,2.000000),1-0.25*(t-0.000000),if(lt(t,4.000000),0.5+0.25*(t-2.000000),1))':eval=frame,pan=stereo|FL=1*FL|FR=1*FR,adelay=0|0[a0];[a0]amix=inputs=1:duration=longest:normalize=0,alimiter=limit=0.99,apad,atrim=end=4.000000,aresample=48000[aout]"
        );
    }

    #[test]
    fn automation_volume_constant_envelope_collapses_to_flat() {
        // Single-point lane: envelope 0.5 everywhere, gain 2 ->
        // flat volume=1, no eval=frame expression.
        let mut clip = base_clip();
        clip.gain = 2.0;
        clip.automation_volume = Some(vec![(0.0, 0.5)]);
        let graph = filter_of(&build_ok(&[clip]));
        assert!(graph.contains(",volume=1,pan="), "{graph}");
        assert!(!graph.contains("eval=frame"), "{graph}");
        // The empty-lane direct form is the legacy flat filter.
        assert_eq!(automation_volume_filter(0.5, &[], 0.0, 4.0), "volume=0.5");
    }

    #[test]
    fn automation_lane_absent_or_empty_is_byte_identical() {
        let none_graph = filter_of(&build_ok(&[base_clip()]));
        let mut empty = base_clip();
        empty.automation_volume = Some(Vec::new());
        empty.automation_pan = Some(Vec::new());
        empty.clip_automation_volume = Some(Vec::new());
        empty.clip_automation_pan = Some(Vec::new());
        assert_eq!(filter_of(&build_ok(&[empty])), none_graph);
        // All-invalid points sanitize to absent, same graph.
        let mut invalid = base_clip();
        invalid.automation_volume = Some(vec![(f64::NAN, 1.0), (-1.0, 2.0)]);
        invalid.automation_pan = Some(vec![(1.0, f64::INFINITY)]);
        invalid.clip_automation_volume = Some(vec![(f64::NAN, 1.0), (-1.0, 2.0)]);
        invalid.clip_automation_pan = Some(vec![(1.0, f64::INFINITY)]);
        assert_eq!(filter_of(&build_ok(&[invalid])), none_graph);
    }

    #[test]
    fn automation_volume_lane_at_offset_clip_and_speed() {
        // Offset clip (timeline 2..6): the lane is sampled in
        // timeline seconds, breakpoints are clip-relative (`t`).
        let mut offset = base_clip();
        offset.timeline_start_sec = 2.0;
        offset.automation_volume = Some(vec![(0.0, 0.0), (4.0, 1.0)]);
        let graph = filter_of(&build_ok(&[offset]));
        assert!(
            graph.contains(
                "volume='if(lt(t,2.000000),0.5+0.25*(t-0.000000),if(lt(t,4.000000),1+0*(t-2.000000),1))':eval=frame"
            ),
            "{graph}"
        );
        assert!(graph.contains("adelay=2000|2000[a0]"), "{graph}");

        // Speed 2x: source 0..4 occupies timeline 0..2; the lane
        // point at timeline 1s lands at clip-relative t=1 (the
        // post-atempo domain the afades already use).
        let mut fast = base_clip();
        fast.speed = 2.0;
        fast.automation_volume = Some(vec![(0.0, 1.0), (1.0, 0.0)]);
        let graph = filter_of(&build_ok(&[fast]));
        assert!(
            graph.contains(
                "atempo=2,volume='if(lt(t,1.000000),1-1*(t-0.000000),if(lt(t,2.000000),0+0*(t-1.000000),0))':eval=frame"
            ),
            "{graph}"
        );
    }

    #[test]
    fn automation_pan_lane_splits_at_interior_points_golden() {
        // Pan lane (0,-1) -> (2,1): split at t=2; constants are
        // midpoint samples (t=1 -> 0 centre, t=3 -> 1 hard right).
        let mut clip = base_clip();
        clip.automation_pan = Some(vec![(0.0, -1.0), (2.0, 1.0)]);
        let graph = filter_of(&build_ok(&[clip]));
        assert_eq!(
            graph,
            "[0:a]asplit=2[sp0s0][sp0s1];[sp0s0]atrim=start=0.000000:end=2.000000,asetpts=PTS-STARTPTS,volume=1,pan=stereo|FL=1*FL|FR=1*FR,adelay=0|0[a0];[sp0s1]atrim=start=2.000000:end=4.000000,asetpts=PTS-STARTPTS,volume=1,pan=stereo|FL=0*FL|FR=1*FR,adelay=2000|2000[a1];[a0][a1]amix=inputs=2:duration=longest:normalize=0,alimiter=limit=0.99,apad,atrim=end=4.000000,aresample=48000[aout]"
        );
    }

    #[test]
    fn automation_pan_lane_without_interior_points_still_replaces_pan() {
        // All points past the clip: no split, one constant pan
        // (midpoint holds the first value), clip.pan ignored.
        let mut clip = base_clip();
        clip.pan = 0.5;
        clip.automation_pan = Some(vec![(10.0, -1.0)]);
        let graph = filter_of(&build_ok(&[clip]));
        assert!(graph.contains("pan=stereo|FL=1*FL|FR=0*FR"), "{graph}");
        assert!(!graph.contains("asplit"), "{graph}");

        // Points exactly on the span edges do not split either;
        // the midpoint (t=2) of (0,-1)->(4,1) is centre.
        let mut edges = base_clip();
        edges.automation_pan = Some(vec![(0.0, -1.0), (4.0, 1.0)]);
        let graph = filter_of(&build_ok(&[edges]));
        assert!(!graph.contains("asplit"), "{graph}");
        assert!(graph.contains("pan=stereo|FL=1*FL|FR=1*FR"), "{graph}");
    }

    #[test]
    fn automation_volume_expression_shifts_per_pan_subsegment() {
        // Volume lane 1 -> 0 over 0..4, pan split at t=2: each
        // sub-segment's expression rebases to its own t=0.
        let mut clip = base_clip();
        clip.automation_volume = Some(vec![(0.0, 1.0), (4.0, 0.0)]);
        clip.automation_pan = Some(vec![(2.0, 1.0)]);
        let graph = filter_of(&build_ok(&[clip]));
        assert!(graph.contains("asplit=2"), "{graph}");
        assert!(
            graph.contains("volume='if(lt(t,2.000000),1-0.25*(t-0.000000),0.5)':eval=frame"),
            "{graph}"
        );
        assert!(
            graph.contains("volume='if(lt(t,2.000000),0.5-0.25*(t-0.000000),0)':eval=frame"),
            "{graph}"
        );
        assert!(graph.contains("amix=inputs=2:"), "{graph}");
    }

    // --- clip automation (Phase 2) -------------------------------------------
    //
    // Web semantics pinned by these goldens: a clip lane is an
    // absolute value on the clip's own gain/pan node (replacing
    // the clip-volume / clip-pan base, whose values seed the
    // pre-first-point ramp in the extractor), in clip-local
    // timeline seconds; the track lane then multiplies through
    // on its downstream node.

    #[test]
    fn clip_automation_volume_expression_golden_with_offset_mapping() {
        // Clip at timeline 2..6; lane points are clip-local
        // (0,1),(2,0.5),(4,1), mapped to absolute (2,1),(4,0.5),
        // (6,1) before segment sampling, so the segment-relative
        // breakpoints are (0,1),(2,0.5),(4,1) — treating the
        // local times as absolute would start the envelope at
        // lane(2)=0.5 instead.
        let mut clip = base_clip();
        clip.timeline_start_sec = 2.0;
        clip.clip_automation_volume = Some(vec![(0.0, 1.0), (2.0, 0.5), (4.0, 1.0)]);
        let graph = filter_of(&build_ok(&[clip]));
        assert_eq!(
            graph,
            "[0:a]atrim=start=0.000000:end=4.000000,asetpts=PTS-STARTPTS,volume='if(lt(t,2.000000),1-0.25*(t-0.000000),if(lt(t,4.000000),0.5+0.25*(t-2.000000),1))':eval=frame,pan=stereo|FL=1*FL|FR=1*FR,adelay=2000|2000[a0];[a0]amix=inputs=1:duration=longest:normalize=0,alimiter=limit=0.99,apad,atrim=end=6.000000,aresample=48000[aout]"
        );

        // Speed 2x: source 0..4 occupies timeline 0..2 and the
        // lane is post-speed clip-local, so the local point at
        // 1s lands at segment-relative t=1 (the post-atempo
        // domain, as for the track lane).
        let mut fast = base_clip();
        fast.speed = 2.0;
        fast.clip_automation_volume = Some(vec![(0.0, 1.0), (1.0, 0.0)]);
        let graph = filter_of(&build_ok(&[fast]));
        assert!(
            graph.contains(
                "atempo=2,volume='if(lt(t,1.000000),1-1*(t-0.000000),if(lt(t,2.000000),0+0*(t-1.000000),0))':eval=frame"
            ),
            "{graph}"
        );
    }

    #[test]
    fn clip_automation_pan_lane_splits_at_mapped_points_golden() {
        // Clip at timeline 2..6, flat pan hard-left (ignored: the
        // clip lane replaces the clip pan stage). Local points
        // (0,-1),(2,1) map to absolute (2,-1),(4,1): split at 4.
        // Midpoint samples: local 1 -> 0 (centre), local 3 -> 1
        // held (hard right).
        let mut clip = base_clip();
        clip.timeline_start_sec = 2.0;
        clip.pan = -1.0;
        clip.clip_automation_pan = Some(vec![(0.0, -1.0), (2.0, 1.0)]);
        let graph = filter_of(&build_ok(&[clip]));
        assert_eq!(
            graph,
            "[0:a]asplit=2[sp0s0][sp0s1];[sp0s0]atrim=start=0.000000:end=2.000000,asetpts=PTS-STARTPTS,volume=1,pan=stereo|FL=1*FL|FR=1*FR,adelay=2000|2000[a0];[sp0s1]atrim=start=2.000000:end=4.000000,asetpts=PTS-STARTPTS,volume=1,pan=stereo|FL=0*FL|FR=1*FR,adelay=4000|4000[a1];[a0][a1]amix=inputs=2:duration=longest:normalize=0,alimiter=limit=0.99,apad,atrim=end=6.000000,aresample=48000[aout]"
        );
    }

    #[test]
    fn clip_and_track_volume_lanes_compose_as_product_golden() {
        // Track lane 1 -> 0 and clip lane 1 -> 0.5 over 0..4,
        // unity gain. The heard envelope is the product of the
        // two series ramps (at t=2: 0.5 * 0.75 = 0.375), rendered
        // as the product of the two nested-if factors — a single
        // linear interpolation through the union breakpoints
        // (0,1),(4,0) would read 0.5 at t=2.
        let mut clip = base_clip();
        clip.automation_volume = Some(vec![(0.0, 1.0), (4.0, 0.0)]);
        clip.clip_automation_volume = Some(vec![(0.0, 1.0), (4.0, 0.5)]);
        let graph = filter_of(&build_ok(&[clip]));
        assert_eq!(
            graph,
            "[0:a]atrim=start=0.000000:end=4.000000,asetpts=PTS-STARTPTS,volume='(if(lt(t,4.000000),1-0.25*(t-0.000000),0))*(if(lt(t,4.000000),1-0.125*(t-0.000000),0.5))':eval=frame,pan=stereo|FL=1*FL|FR=1*FR,adelay=0|0[a0];[a0]amix=inputs=1:duration=longest:normalize=0,alimiter=limit=0.99,apad,atrim=end=4.000000,aresample=48000[aout]"
        );
    }

    #[test]
    fn clip_and_track_pan_lanes_compose_as_channel_product() {
        // Constant stages: track hard-right (0,1) after clip
        // pan -0.5 (1,0.5) -> product (0,0.5); neither lane alone
        // (nor the flat pan) gives that. No interior points, so
        // no split.
        let mut clip = base_clip();
        clip.automation_pan = Some(vec![(0.0, 1.0)]);
        clip.clip_automation_pan = Some(vec![(0.0, -0.5)]);
        let graph = filter_of(&build_ok(&[clip]));
        assert!(graph.contains("pan=stereo|FL=0*FL|FR=0.5*FR"), "{graph}");
        assert!(!graph.contains("asplit"), "{graph}");

        // Union split: track interior point at absolute 2 and
        // clip interior point at local 1 split the clip into
        // three sub-segments; every midpoint samples track
        // hard-right and clip hard-left, whose channel gains
        // multiply to silence on both sides.
        let mut clip = base_clip();
        clip.automation_pan = Some(vec![(2.0, 1.0)]);
        clip.clip_automation_pan = Some(vec![(1.0, -1.0)]);
        let graph = filter_of(&build_ok(&[clip]));
        assert!(graph.contains("asplit=3"), "{graph}");
        assert!(graph.contains("adelay=1000|1000[a1]"), "{graph}");
        assert!(graph.contains("adelay=2000|2000[a2]"), "{graph}");
        assert!(graph.contains("amix=inputs=3:"), "{graph}");
        assert_eq!(
            graph.matches("pan=stereo|FL=0*FL|FR=0*FR").count(),
            3,
            "{graph}"
        );
    }

    #[test]
    fn extractor_clip_automation_lanes_anchor_and_exclude_clip_factor() {
        // Clip volume 0.8 (the lane's (0, base) anchor), clip pan
        // effect 0.25 (the pan lane's anchor); track rack 0.5 /
        // pan -0.25 (flat pan still folds the rack, ignored by
        // the builder for the clip stage), master 0.5.
        let mut clip = fx_clip("c1", "m1", "t1");
        clip["volume"] = serde_json::json!(0.8);
        clip["audioEffects"] = serde_json::json!([fx_pan_effect("p1", 0.25, true)]);
        clip["automation"] = serde_json::json!({
            "volume": [{"time": 2.0, "value": 0.25}],
            "pan": [{"time": 3.0, "value": -0.5}]
        });
        let mut track = fx_track("t1", vec![clip]);
        track["audioRack"] =
            serde_json::json!({"effects": [], "volume": 0.5, "pan": -0.25});
        let project = fx_project(vec![track], vec![], Some(0.5));
        let (clips, skipped) = fx_extract(&project);
        assert_eq!((clips.len(), skipped), (1, 0));
        // Clip factor excluded: track 0.5 * master 0.5 = 0.25.
        assert!((clips[0].gain - 0.25).abs() < 1e-6, "gain {}", clips[0].gain);
        assert_eq!(clips[0].automation_volume, None);
        assert_eq!(clips[0].automation_pan, None);
        // Stored clip-local, anchored at the clip-node bases.
        assert_eq!(
            clips[0].clip_automation_volume,
            Some(vec![(0.0, 0.8), (2.0, 0.25)])
        );
        assert_eq!(
            clips[0].clip_automation_pan,
            Some(vec![(0.0, 0.25), (3.0, -0.5)])
        );
        assert_eq!(clips[0].pan, -0.25);
        // The extracted clip builds: volume expression over the
        // clip lane, pan split at local 3 (absolute 3, start 0)
        // with midpoint samples 1.5 -> -0.125 and 3.5 -> -0.5.
        let graph = filter_of(&build_ok(&clips));
        assert!(graph.contains("eval=frame"), "{graph}");
        assert!(graph.contains("asplit=2"), "{graph}");
        assert!(graph.contains("pan=stereo|FL=1*FL|FR=0.875*FR"), "{graph}");
        assert!(graph.contains("pan=stereo|FL=1*FL|FR=0.5*FR"), "{graph}");
    }

    #[test]
    fn extractor_clip_and_track_lanes_exclude_both_factors() {
        // Both volume lanes present: neither the clip factor
        // (0.8) nor the track factor (0.5) folds into `gain` —
        // master 0.5 only, the lane envelopes multiply through.
        let mut clip = fx_clip("c1", "m1", "t1");
        clip["volume"] = serde_json::json!(0.8);
        clip["automation"] = serde_json::json!({
            "volume": [{"time": 0.0, "value": 0.5}],
            "pan": [{"time": 1.0, "value": 0.5}]
        });
        let mut track = fx_track("t1", vec![clip]);
        track["audioRack"] =
            serde_json::json!({"effects": [], "volume": 0.5, "pan": 0.25});
        track["automation"] = serde_json::json!({
            "volume": [{"time": 2.0, "value": 0.25}],
            "pan": [{"time": 3.0, "value": -0.5}]
        });
        let project = fx_project(vec![track], vec![], Some(0.5));
        let (clips, skipped) = fx_extract(&project);
        assert_eq!((clips.len(), skipped), (1, 0));
        assert!((clips[0].gain - 0.5).abs() < 1e-6, "gain {}", clips[0].gain);
        // Track lanes absolute + rack-anchored; clip lanes local
        // (volume point at 0 wins over the anchor; pan anchored
        // at the absent clip effect = centre 0.0).
        assert_eq!(
            clips[0].automation_volume,
            Some(vec![(0.0, 0.5), (2.0, 0.25)])
        );
        assert_eq!(clips[0].clip_automation_volume, Some(vec![(0.0, 0.5)]));
        assert_eq!(
            clips[0].automation_pan,
            Some(vec![(0.0, 0.25), (3.0, -0.5)])
        );
        assert_eq!(
            clips[0].clip_automation_pan,
            Some(vec![(0.0, 0.0), (1.0, 0.5)])
        );
        // Builds: pan union split at 1 and 3 (three segments);
        // the constant clip factor 0.5 folds into the track
        // expression's gain (0.5 * 0.5 = 0.25), whose first
        // segment (0..1) ramps 0.125 -> 0.09375.
        let graph = filter_of(&build_ok(&clips));
        assert!(graph.contains("asplit=3"), "{graph}");
        assert!(
            graph.contains(
                "volume='if(lt(t,1.000000),0.125-0.03125*(t-0.000000),0.09375)':eval=frame"
            ),
            "{graph}"
        );

        // Dirty clip lane sanitizes like the track lanes: dropped
        // negative time, clamped value, unity anchor (default
        // clip volume 1.0, no racks anywhere).
        let mut clip = fx_clip("c1", "m1", "t1");
        clip["automation"] = serde_json::json!({
            "volume": [
                {"time": 3.0, "value": 99.0},
                {"time": -1.0, "value": 0.0},
                {"time": 1.0, "value": 0.5}
            ]
        });
        let project = fx_project(vec![fx_track("t1", vec![clip])], vec![], None);
        let (clips, _) = fx_extract(&project);
        assert_eq!(
            clips[0].clip_automation_volume,
            Some(vec![(0.0, 1.0), (1.0, 0.5), (3.0, 4.0)])
        );
        assert_eq!(clips[0].clip_automation_pan, None);
    }

    #[test]
    fn extractor_automation_lane_replaces_track_fader() {
        // clip 0.8 * master 0.5 = 0.4 (track rack 0.5 excluded);
        // the stored lanes carry the web (0, rack) anchor.
        let mut clip = fx_clip("c1", "m1", "t1");
        clip["volume"] = serde_json::json!(0.8);
        let mut track = fx_track("t1", vec![clip]);
        track["audioRack"] =
            serde_json::json!({"effects": [], "volume": 0.5, "pan": 0.25});
        track["automation"] = serde_json::json!({
            "volume": [{"time": 2.0, "value": 0.25}],
            "pan": [{"time": 3.0, "value": -0.5}]
        });
        let project = fx_project(vec![track], vec![], Some(0.5));
        let (clips, skipped) = fx_extract(&project);
        assert_eq!((clips.len(), skipped), (1, 0));
        assert!((clips[0].gain - 0.4).abs() < 1e-6, "gain {}", clips[0].gain);
        assert_eq!(
            clips[0].automation_volume,
            Some(vec![(0.0, 0.5), (2.0, 0.25)])
        );
        assert_eq!(
            clips[0].automation_pan,
            Some(vec![(0.0, 0.25), (3.0, -0.5)])
        );
        assert_eq!(clips[0].pan, 0.25);
        // Web pre-first-point ramp: anchor -> first point.
        let volume_lane = clips[0].automation_volume.clone().expect("lane");
        assert_eq!(sample_automation_lane(&volume_lane, 1.0), 0.375);
        let pan_lane = clips[0].automation_pan.clone().expect("lane");
        assert_eq!(sample_automation_lane(&pan_lane, 1.5), -0.125);
        // The extracted clip builds (expression + split graph).
        let graph = filter_of(&build_ok(&clips));
        assert!(graph.contains("eval=frame"), "{graph}");
        assert!(graph.contains("asplit=2"), "{graph}");
    }

    #[test]
    fn extractor_no_lane_and_off_mode_keep_legacy_fader_product() {
        let build = |with_lane: bool, off: bool| {
            let mut clip = fx_clip("c1", "m1", "t1");
            clip["volume"] = serde_json::json!(0.8);
            let mut track = fx_track("t1", vec![clip]);
            track["audioRack"] =
                serde_json::json!({"effects": [], "volume": 0.5, "pan": 0.25});
            if with_lane {
                track["automation"] = serde_json::json!({
                    "volume": [{"time": 2.0, "value": 0.25}],
                    "pan": [{"time": 3.0, "value": -0.5}]
                });
            }
            if off {
                track["automationMode"] = serde_json::json!("off");
            }
            fx_project(vec![track], vec![], Some(0.5))
        };
        // Lane absent: 0.8 * 0.5 track * 0.5 master = 0.2, no lanes.
        let (clips, _) = fx_extract(&build(false, false));
        assert!((clips[0].gain - 0.2).abs() < 1e-6, "gain {}", clips[0].gain);
        assert_eq!(clips[0].automation_volume, None);
        assert_eq!(clips[0].automation_pan, None);
        assert_eq!(clips[0].clip_automation_volume, None);
        assert_eq!(clips[0].clip_automation_pan, None);
        // automation_mode "off": lanes ignored, legacy product.
        let (clips, _) = fx_extract(&build(true, true));
        assert!((clips[0].gain - 0.2).abs() < 1e-6, "gain {}", clips[0].gain);
        assert_eq!(clips[0].automation_volume, None);
        assert_eq!(clips[0].automation_pan, None);
        assert_eq!(clips[0].clip_automation_volume, None);
        assert_eq!(clips[0].clip_automation_pan, None);
        assert_eq!(clips[0].pan, 0.25);
    }

    // --- live ducking read-time synthesis (T3085 L2) --------------------------

    fn assert_live_duck_lane(actual: &Option<AutomationLane>, expected: &[(f64, f64)]) {
        let actual = actual.as_ref().expect("synthesized live-duck lane present");
        assert_eq!(actual.len(), expected.len(), "lane {actual:?}");
        for ((a_time, a_value), (e_time, e_value)) in actual.iter().zip(expected.iter()) {
            assert!((a_time - e_time).abs() < 1e-9, "time {a_time} != {e_time}");
            assert!((a_value - e_value).abs() < 1e-9, "value {a_value} != {e_value}");
        }
    }

    fn live_duck_music_clip(volume: f64, metadata: Option<serde_json::Value>) -> serde_json::Value {
        let mut clip = fx_clip("music", "m-music", "t-music");
        clip["duration"] = serde_json::json!(20.0);
        clip["outPoint"] = serde_json::json!(20.0);
        clip["volume"] = serde_json::json!(volume);
        if let Some(metadata) = metadata {
            clip["metadata"] = metadata;
        }
        clip
    }

    fn live_duck_metadata() -> serde_json::Value {
        serde_json::json!({"liveDucking": {
            "enabled": true, "amountDb": 12, "attackMs": 300,
            "releaseMs": 300, "holdMs": 200
        }})
    }

    /// Music track (the given clip) plus a dialogue-role track
    /// holding one clip at `dialogue_start` for `dialogue_duration`.
    fn live_duck_project(
        music: serde_json::Value,
        dialogue_start: f64,
        dialogue_duration: f64,
    ) -> model::Project {
        let mut dialogue = fx_clip("d1", "m-dlg", "t-dlg");
        dialogue["startTime"] = serde_json::json!(dialogue_start);
        dialogue["duration"] = serde_json::json!(dialogue_duration);
        dialogue["outPoint"] = serde_json::json!(dialogue_duration);
        let mut dialogue_track = fx_track("t-dlg", vec![dialogue]);
        dialogue_track["role"] = serde_json::json!("dialogue");
        fx_project(
            vec![fx_track("t-music", vec![music]), dialogue_track],
            vec![],
            None,
        )
    }

    #[test]
    fn extractor_live_ducking_synthesizes_lane_without_stored_lane() {
        // Live-only project (no baked lane at all): the canonical
        // fixture — music 0..20 at scalar volume 0.5, dialogue
        // 5..9, web defaults — synthesizes scalar × envelope with
        // the 0.3 s ramps (mirrors ducking.rs's
        // `apply_multiplies_existing_lane_and_scalar_volume`).
        let g = 10f64.powf(-12.0 / 20.0);
        let project = live_duck_project(
            live_duck_music_clip(0.5, Some(live_duck_metadata())),
            5.0,
            4.0,
        );
        let (clips, skipped) = fx_extract(&project);
        assert_eq!((clips.len(), skipped), (2, 0));
        assert_live_duck_lane(
            &clips[0].clip_automation_volume,
            &[
                (0.0, 0.5),
                (4.7, 0.5),
                (5.0, 0.5 * g),
                (9.0, 0.5 * g),
                (9.3, 0.5),
                (20.0, 0.5),
            ],
        );
        // The synthesized lane replaces the clip factor in the
        // folded gain, exactly like a direct lane (no racks:
        // track 1 * master 1, not * clip 0.5).
        assert_eq!(clips[0].gain, 1.0);
        // The dialogue clip itself carries no duck.
        assert_eq!(clips[1].clip_automation_volume, None);
        // The plan builds with a smooth volume expression.
        let graph = filter_of(&build_ok(&clips));
        assert!(graph.contains("eval=frame"), "{graph}");
    }

    #[test]
    fn extractor_baked_plus_live_is_literal_multiply() {
        // Decision D1(i) pin: a stored (baked) lane and a live
        // config MULTIPLY, exactly as web resolves both-present
        // projects — even with a baked-duck record marker present
        // in metadata (no baked-suppresses-live). Stored lane
        // (0,1)->(20,2) × defaults envelope over dialogue 5..9:
        // plateau at local 5 reads 1.25*g (neither the baked 1.25
        // nor the envelope-alone g).
        let g = 10f64.powf(-12.0 / 20.0);
        let mut music = live_duck_music_clip(
            0.8,
            Some(serde_json::json!({
                "liveDucking": {"enabled": true, "amountDb": 12,
                                "attackMs": 300, "releaseMs": 300, "holdMs": 200},
                "essentialSound": {"ducking": {"appliedVolumeLane": [
                    {"time": 0.0, "value": 1.0}, {"time": 20.0, "value": 2.0}
                ]}}
            })),
        );
        music["automation"] = serde_json::json!({
            "volume": [{"time": 0.0, "value": 1.0}, {"time": 20.0, "value": 2.0}]
        });
        let project = live_duck_project(music, 5.0, 4.0);
        let (clips, skipped) = fx_extract(&project);
        assert_eq!((clips.len(), skipped), (2, 0));
        assert_live_duck_lane(
            &clips[0].clip_automation_volume,
            &[
                (0.0, 1.0),
                (4.7, 1.235),
                (5.0, 1.25 * g),
                (9.0, 1.45 * g),
                (9.3, 1.465),
                (20.0, 2.0),
            ],
        );
        // Lane present (synthesized): clip factor 0.8 excluded.
        assert_eq!(clips[0].gain, 1.0);
    }

    #[test]
    fn extractor_stem_keeps_live_duck_from_original_tracks() {
        // Decision D2 pin: stem extraction filters to one track,
        // but the ducking context is the ORIGINAL tracks, so the
        // music stem keeps the duck the dialogue track triggers
        // in the full mix (web bakeLiveDucking precedent).
        let g = 10f64.powf(-12.0 / 20.0);
        let project = live_duck_project(
            live_duck_music_clip(0.5, Some(live_duck_metadata())),
            5.0,
            4.0,
        );
        let resolver = |media_id: &str| Some(PathBuf::from(format!("media/{media_id}.wav")));
        let (full, _) = mixdown_clips_from_project_with_skipped(&project, &resolver);
        let full_music_lane = full[0].clip_automation_volume.clone();

        let (stem, skipped) = mixdown_clips_for_track(&project, 0, &resolver);
        assert_eq!((stem.len(), skipped), (1, 0));
        assert_eq!(stem[0].clip_automation_volume, full_music_lane);
        assert_live_duck_lane(
            &stem[0].clip_automation_volume,
            &[
                (0.0, 0.5),
                (4.7, 0.5),
                (5.0, 0.5 * g),
                (9.0, 0.5 * g),
                (9.3, 0.5),
                (20.0, 0.5),
            ],
        );

        let stems = stem_clips_by_track(&project, &resolver);
        let music_stem = stems
            .iter()
            .find(|(track_id, _)| track_id.as_str() == "t-music")
            .expect("music stem present");
        assert_eq!(music_stem.1[0].clip_automation_volume, full_music_lane);
    }

    #[test]
    fn extractor_live_ducking_inactive_keeps_direct_lane_and_hash() {
        // Disabled config: direct lane returned untouched.
        let mut music = live_duck_music_clip(
            0.8,
            Some(serde_json::json!({"liveDucking": {"enabled": false}})),
        );
        music["automation"] = serde_json::json!({
            "volume": [{"time": 0.0, "value": 0.5}]
        });
        let (clips, _) = fx_extract(&live_duck_project(music, 5.0, 4.0));
        assert_eq!(clips[0].clip_automation_volume, Some(vec![(0.0, 0.5)]));

        // Malformed config blob: legacy path, no lane, clip
        // factor folded into gain as before.
        let music = live_duck_music_clip(
            0.5,
            Some(serde_json::json!({"liveDucking": "nope"})),
        );
        let (clips, _) = fx_extract(&live_duck_project(music, 5.0, 4.0));
        assert_eq!(clips[0].clip_automation_volume, None);
        assert_eq!(clips[0].gain, 0.5);

        // No plateau overlap (dialogue wholly after the music
        // clip, ramps included): the plan is byte-identical to
        // the same project with no live config at all, hash
        // included; moving the dialogue under the clip flips the
        // hash (the synthesized lane is hashed).
        let (no_config, _) = fx_extract(&live_duck_project(
            live_duck_music_clip(0.5, None),
            25.0,
            4.0,
        ));
        let (no_overlap, _) = fx_extract(&live_duck_project(
            live_duck_music_clip(0.5, Some(live_duck_metadata())),
            25.0,
            4.0,
        ));
        assert_eq!(no_overlap[0].clip_automation_volume, None);
        assert_eq!(mixdown_plan_hash(&no_overlap), mixdown_plan_hash(&no_config));
        let (ducked, _) = fx_extract(&live_duck_project(
            live_duck_music_clip(0.5, Some(live_duck_metadata())),
            5.0,
            4.0,
        ));
        // Same dialogue position without the live config: only
        // the synthesized lane differs, and it flips the hash.
        let (baseline_overlap, _) = fx_extract(&live_duck_project(
            live_duck_music_clip(0.5, None),
            5.0,
            4.0,
        ));
        assert_ne!(
            mixdown_plan_hash(&ducked),
            mixdown_plan_hash(&baseline_overlap)
        );

        // Self-exclusion: a dialogue clip carrying a live config
        // never triggers its own duck.
        let mut self_clip = live_duck_music_clip(1.0, Some(live_duck_metadata()));
        self_clip["audioType"] = serde_json::json!("dialogue");
        let project = fx_project(vec![fx_track("t-music", vec![self_clip])], vec![], None);
        let (clips, _) = fx_extract(&project);
        assert_eq!(clips[0].clip_automation_volume, None);
    }

    #[test]
    fn extractor_automation_lane_sanitizes_like_the_lanes() {
        // Unsorted points, a negative time (dropped), a value
        // above 4 (clamped); no rack -> anchor is unity (1.0).
        let mut track = fx_track("t1", vec![fx_clip("c1", "m1", "t1")]);
        track["automation"] = serde_json::json!({
            "volume": [
                {"time": 3.0, "value": 99.0},
                {"time": -1.0, "value": 0.0},
                {"time": 1.0, "value": 0.5}
            ]
        });
        let project = fx_project(vec![track], vec![], None);
        let (clips, _) = fx_extract(&project);
        assert_eq!(
            clips[0].automation_volume,
            Some(vec![(0.0, 1.0), (1.0, 0.5), (3.0, 4.0)])
        );
        // An explicitly empty lane is lane-absent (None), and the
        // legacy gain product is untouched.
        let mut track = fx_track("t1", vec![fx_clip("c1", "m1", "t1")]);
        track["audioRack"] = serde_json::json!({"effects": [], "volume": 0.5, "pan": 0});
        track["automation"] = serde_json::json!({"volume": []});
        let project = fx_project(vec![track], vec![], None);
        let (clips, _) = fx_extract(&project);
        assert_eq!(clips[0].automation_volume, None);
        assert_eq!(clips[0].gain, 0.5);
    }

    #[test]
    fn mixdown_plan_hash_treats_none_and_empty_lanes_alike() {
        // Both render lane-absent, so both hash identically;
        // a present lane flips the hash (see also the field flips).
        let mut empty = base_clip();
        empty.automation_volume = Some(Vec::new());
        empty.automation_pan = Some(Vec::new());
        empty.clip_automation_volume = Some(Vec::new());
        empty.clip_automation_pan = Some(Vec::new());
        assert_eq!(
            mixdown_plan_hash(&[empty]),
            mixdown_plan_hash(&[base_clip()])
        );
    }

    #[test]
    fn mixdown_plan_hash_treats_none_and_empty_fx_chains_alike() {
        // Both render chain-absent, so both hash identically;
        // a present chain flips the hash (see the field flips).
        let mut empty = base_clip();
        empty.track_fx_chain = Some(String::new());
        empty.master_fx_chain = Some(String::new());
        assert_eq!(
            mixdown_plan_hash(&[empty]),
            mixdown_plan_hash(&[base_clip()])
        );
        // Whitespace-only sanitizes to absent too (builder and hash).
        let mut blank = base_clip();
        blank.track_fx_chain = Some("   ".to_string());
        blank.master_fx_chain = Some("\t".to_string());
        assert_eq!(
            mixdown_plan_hash(&[blank]),
            mixdown_plan_hash(&[base_clip()])
        );
    }

    // --- stage runner: run_mixdown_stage -------------------------------------
    //
    // No real ffmpeg is spawned in these tests: the missing-binary and
    // directory-as-binary paths fail before/at spawn, and the
    // invalid-clips path fails in the builder before either.

    /// A path under the temp dir that does not exist, unique per
    /// process so parallel test runs cannot collide with a real file.
    fn missing_ffmpeg_path() -> PathBuf {
        std::env::temp_dir().join(format!(
            "openreel-t1432-missing-ffmpeg-{}",
            std::process::id()
        ))
    }

    #[test]
    fn run_mixdown_stage_missing_ffmpeg_is_named_err() {
        let ffmpeg = missing_ffmpeg_path();
        let err = run_mixdown_stage(&ffmpeg, &[base_clip()], Path::new("out.wav"))
            .expect_err("missing ffmpeg must be rejected");
        assert_eq!(err, format!("ffmpeg not found: {}", ffmpeg.display()));
    }

    #[test]
    fn run_mixdown_stage_directory_as_ffmpeg_is_spawn_err() {
        // The temp dir exists, so the exists-check passes and the
        // failure must come from the spawn itself.
        let dir = std::env::temp_dir();
        let err = run_mixdown_stage(&dir, &[base_clip()], Path::new("out.wav"))
            .expect_err("a directory cannot be spawned as ffmpeg");
        assert!(
            err.contains(&format!("failed to run ffmpeg at {}", dir.display())),
            "{err}"
        );
    }

    #[test]
    fn run_mixdown_stage_invalid_clips_fail_before_spawn() {
        // Empty clips: the builder's Err propagates first — even
        // though this ffmpeg path does not exist (and would fail the
        // exists-check) and would fail to spawn if reached.
        let ffmpeg = missing_ffmpeg_path();
        let err = run_mixdown_stage(&ffmpeg, &[], Path::new("out.wav"))
            .expect_err("empty clips must be rejected by the builder");
        assert!(err.contains("at least one clip"), "{err}");
        assert!(!err.contains("ffmpeg not found"), "{err}");
    }

    // --- observed stage runner: run_mixdown_stage_observed ----------------
    //
    // §6/§7 observed variant: stage-named errors (unlike the plain
    // runner's unprefixed wording) and a pre-spawn cancel check. No real
    // ffmpeg is spawned in these tests, mirroring the plain-runner cases.

    fn cancelled_observer() -> crate::export::StageObserver {
        let progress: std::sync::Arc<dyn Fn(f32) + Send + Sync> =
            std::sync::Arc::new(|_fraction: f32| {});
        crate::export::StageObserver::new(
            progress,
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)),
        )
    }

    #[test]
    fn run_mixdown_stage_observed_missing_ffmpeg_is_stage_named_err() {
        let ffmpeg = missing_ffmpeg_path();
        let err = run_mixdown_stage_observed(
            &ffmpeg,
            &[base_clip()],
            Path::new("out.wav"),
            &crate::export::StageObserver::noop(),
        )
        .expect_err("missing ffmpeg must be rejected");
        assert_eq!(
            err,
            format!("stage 'mixdown': ffmpeg not found: {}", ffmpeg.display())
        );
    }

    #[test]
    fn run_mixdown_stage_observed_directory_as_ffmpeg_is_spawn_err() {
        // The temp dir exists, so the exists-check passes and the
        // failure must come from the observed spawn itself.
        let dir = std::env::temp_dir();
        let err = run_mixdown_stage_observed(
            &dir,
            &[base_clip()],
            Path::new("out.wav"),
            &crate::export::StageObserver::noop(),
        )
        .expect_err("a directory cannot be spawned as ffmpeg");
        assert!(err.contains("stage 'mixdown'"), "{err}");
        assert!(
            err.contains("failed to spawn ffmpeg program"),
            "{err}"
        );
        assert!(err.contains(&dir.display().to_string()), "{err}");
    }

    #[test]
    fn run_mixdown_stage_observed_cancel_before_start_spawns_nothing() {
        // Pre-set flag: bare cancelled error (spec §8, no stage prefix)
        // before the builder/exists checks, and no output file.
        let output_wav = std::env::temp_dir().join(format!(
            "openreel-t1548-cancelled-mixdown-{}.wav",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&output_wav);
        let err = run_mixdown_stage_observed(
            &missing_ffmpeg_path(),
            &[base_clip()],
            &output_wav,
            &cancelled_observer(),
        )
        .expect_err("pre-set cancellation must be rejected before spawn");
        assert_eq!(err, crate::export::STAGE_CANCELLED_ERROR);
        assert!(!output_wav.exists(), "cancelled stage must not create output");
    }

    // --- per-track stems (Migration 3.10.6, PARTIAL) -------------------------

    #[test]
    fn stem_clips_by_track_groups_counts_and_omits_empty_tracks() {
        // t1: two resolvable clips; t-missing: one resolver miss;
        // t-empty: no clips; t-muted: muted; t5: one clip.
        let mut muted = fx_one_clip_track("t-muted");
        muted["muted"] = serde_json::json!(true);
        let project = fx_project(
            vec![
                fx_track(
                    "t1",
                    vec![fx_clip("c1", "m-a", "t1"), fx_clip("c2", "m-b", "t1")],
                ),
                fx_track("t-missing", vec![fx_clip("cm", "missing", "t-missing")]),
                fx_track("t-empty", vec![]),
                muted,
                fx_one_clip_track("t5"),
            ],
            vec![],
            None,
        );
        let resolver = |media_id: &str| {
            if media_id == "missing" {
                None
            } else {
                Some(PathBuf::from(format!("media/{media_id}.wav")))
            }
        };

        // Per-track extraction: clips and skipped counts per index.
        let (clips, skipped) = mixdown_clips_for_track(&project, 0, &resolver);
        assert_eq!(skipped, 0);
        assert_eq!(
            fx_sources(&clips),
            [PathBuf::from("media/m-a.wav"), PathBuf::from("media/m-b.wav")]
        );
        let (clips, skipped) = mixdown_clips_for_track(&project, 1, &resolver);
        assert!(clips.is_empty());
        assert_eq!(skipped, 1, "resolver miss on an audible track is skipped");
        for index in [2usize, 3] {
            let (clips, skipped) = mixdown_clips_for_track(&project, index, &resolver);
            assert!(clips.is_empty(), "track index {index}");
            assert_eq!(skipped, 0, "track index {index}: excluded, not skipped");
        }
        let (clips, skipped) = mixdown_clips_for_track(&project, 4, &resolver);
        assert_eq!((clips.len(), skipped), (1, 0));
        assert_eq!(
            mixdown_clips_for_track(&project, 99, &resolver),
            (Vec::new(), 0),
            "out-of-range track index"
        );

        // Stem grouping: only tracks with clips, in timeline order,
        // keyed by track id; every stem builds as a mixdown.
        let stems = stem_clips_by_track(&project, &resolver);
        let ids: Vec<&str> = stems.iter().map(|(id, _clips)| id.as_str()).collect();
        assert_eq!(ids, ["t1", "t5"]);
        let counts: Vec<usize> = stems.iter().map(|(_id, clips)| clips.len()).collect();
        assert_eq!(counts, [2, 1]);
        assert_eq!(
            fx_sources(&stems[0].1),
            [PathBuf::from("media/m-a.wav"), PathBuf::from("media/m-b.wav")]
        );
        assert_eq!(fx_sources(&stems[1].1), [PathBuf::from("media/m-t5.wav")]);
        for (id, clips) in &stems {
            assert!(
                build_timeline_mixdown_args(clips, Path::new("stem.wav")).is_ok(),
                "stem {id} must build"
            );
        }

        // No tracks at all: no stems.
        let empty = fx_project(vec![], vec![], None);
        assert!(stem_clips_by_track(&empty, &resolver).is_empty());
        assert_eq!(mixdown_clips_for_track(&empty, 0, &resolver), (Vec::new(), 0));
    }

    #[test]
    fn stem_extraction_isolates_track_from_other_tracks_solo() {
        let mut soloed = fx_one_clip_track("t-solo");
        soloed["solo"] = serde_json::json!(true);
        let project = fx_project(vec![soloed, fx_one_clip_track("t-plain")], vec![], None);
        let resolver = |media_id: &str| Some(PathBuf::from(format!("media/{media_id}.wav")));

        // The full mix solos the plain track out...
        let (full, _) = mixdown_clips_from_project_with_skipped(&project, &resolver);
        assert_eq!(fx_sources(&full), [PathBuf::from("media/m-t-solo.wav")]);
        // ...but stem isolation renders each track on its own.
        let stems = stem_clips_by_track(&project, &resolver);
        let ids: Vec<&str> = stems.iter().map(|(id, _clips)| id.as_str()).collect();
        assert_eq!(ids, ["t-solo", "t-plain"]);
        assert!(stems.iter().all(|(_id, clips)| clips.len() == 1));
        assert_eq!(mixdown_clips_for_track(&project, 1, &resolver).0.len(), 1);
    }

    #[test]
    fn mixdown_clips_for_track_name_matches_trimmed_case_sensitive_and_delegates() {
        // Mirrors `stem_clips_by_track_groups_counts_and_omits_empty_tracks`:
        // t1 ("Lead Vocal") has two resolvable clips, t-missing (its id is
        // its default name) misses the resolver, and t5's name carries
        // surrounding whitespace to prove track-side trimming.
        let mut lead = fx_track(
            "t1",
            vec![fx_clip("c1", "m-a", "t1"), fx_clip("c2", "m-b", "t1")],
        );
        lead["name"] = serde_json::json!("Lead Vocal");
        let mut backing = fx_one_clip_track("t5");
        backing["name"] = serde_json::json!("  Backing  ");
        let project = fx_project(
            vec![
                lead,
                fx_track("t-missing", vec![fx_clip("cm", "missing", "t-missing")]),
                backing,
            ],
            vec![],
            None,
        );
        let resolver = |media_id: &str| {
            if media_id == "missing" {
                None
            } else {
                Some(PathBuf::from(format!("media/{media_id}.wav")))
            }
        };

        // Exact and query-trimmed matches delegate to the by-index extractor.
        for query in ["Lead Vocal", "  Lead Vocal\t"] {
            let (clips, skipped) = mixdown_clips_for_track_name(&project, query, &resolver);
            assert_eq!(skipped, 0, "query {query:?}");
            assert_eq!(
                fx_sources(&clips),
                [PathBuf::from("media/m-a.wav"), PathBuf::from("media/m-b.wav")],
                "query {query:?}"
            );
            assert_eq!(
                (clips, skipped),
                mixdown_clips_for_track(&project, 0, &resolver),
                "query {query:?} must delegate to track index 0"
            );
        }
        // Track-side trimming: "  Backing  " is found by the bare name.
        let (clips, skipped) = mixdown_clips_for_track_name(&project, "Backing", &resolver);
        assert_eq!((clips.len(), skipped), (1, 0));
        assert_eq!(fx_sources(&clips), [PathBuf::from("media/m-t5.wav")]);

        // Matching is case-sensitive: no case folding is applied. It is
        // also by name only, never by id ("t1" is the lead track's id,
        // not its name).
        for query in ["lead vocal", "LEAD VOCAL", "backing", "t1"] {
            assert_eq!(
                mixdown_clips_for_track_name(&project, query, &resolver),
                (Vec::new(), 0),
                "query {query:?}"
            );
        }
        // No match (including an empty query when no track name trims to
        // empty) yields no clips and no skips.
        for query in ["Nope", ""] {
            assert_eq!(
                mixdown_clips_for_track_name(&project, query, &resolver),
                (Vec::new(), 0),
                "query {query:?}"
            );
        }
        let empty_project = fx_project(vec![], vec![], None);
        assert_eq!(
            mixdown_clips_for_track_name(&empty_project, "Lead Vocal", &resolver),
            (Vec::new(), 0),
            "empty project"
        );

        // The skipped count is the delegated by-index one.
        let (clips, skipped) = mixdown_clips_for_track_name(&project, "t-missing", &resolver);
        assert!(clips.is_empty());
        assert_eq!(skipped, 1, "resolver miss on the named track is skipped");
    }

    #[test]
    fn mixdown_clips_for_track_name_first_match_wins_without_fallthrough() {
        let resolver = |media_id: &str| Some(PathBuf::from(format!("media/{media_id}.wav")));

        // Duplicate names on audible tracks: only the first track's clips
        // are returned.
        let mut first = fx_one_clip_track("t-a");
        first["name"] = serde_json::json!("Lead");
        let mut second = fx_one_clip_track("t-b");
        second["name"] = serde_json::json!("Lead");
        let project = fx_project(vec![first, second], vec![], None);
        let (clips, skipped) = mixdown_clips_for_track_name(&project, "Lead", &resolver);
        assert_eq!(skipped, 0);
        assert_eq!(fx_sources(&clips), [PathBuf::from("media/m-t-a.wav")]);

        // A muted first match is delegated as-is: no fallthrough to a later
        // audible track with the same name.
        let mut muted_first = fx_one_clip_track("t-muted");
        muted_first["name"] = serde_json::json!("Lead");
        muted_first["muted"] = serde_json::json!(true);
        let mut audible_second = fx_one_clip_track("t-b");
        audible_second["name"] = serde_json::json!("Lead");
        let project = fx_project(vec![muted_first, audible_second], vec![], None);
        assert_eq!(
            mixdown_clips_for_track_name(&project, "Lead", &resolver),
            (Vec::new(), 0),
            "first match (muted) wins; no fallthrough to the second Lead"
        );

        // A whitespace-only query matches the first track whose name also
        // trims to empty.
        let mut unnamed = fx_one_clip_track("t-unnamed");
        unnamed["name"] = serde_json::json!("  ");
        let project = fx_project(vec![fx_one_clip_track("t-first"), unnamed], vec![], None);
        for query in ["", "   "] {
            let (clips, skipped) = mixdown_clips_for_track_name(&project, query, &resolver);
            assert_eq!(skipped, 0, "query {query:?}");
            assert_eq!(
                fx_sources(&clips),
                [PathBuf::from("media/m-t-unnamed.wav")],
                "query {query:?}"
            );
        }
    }

    // --- stem filenames -------------------------------------------------------

    #[test]
    fn stem_filename_sanitizes_name_and_extension_table() {
        // (track name, track index, extension, expected file name)
        let cases: Vec<(&str, usize, &str, &str)> = vec![
            ("Lead Vocal", 0, "wav", "Lead-Vocal.wav"),
            // Trim + whitespace-run collapse; extension dot stripped
            // and lowercased.
            ("  Lead   Vocal  ", 0, ".WAV", "Lead-Vocal.wav"),
            ("Lead\t\n Vocal", 0, "wav", "Lead-Vocal.wav"),
            // Every illegal path char becomes a separator.
            ("a/b\\c:d*e?f\"g<h>i|j", 0, "wav", "a-b-c-d-e-f-g-h-i-j.wav"),
            ("a\u{1}b", 0, "wav", "a-b.wav"),
            // A mixed whitespace/illegal run is one separator run.
            ("a / b", 0, "wav", "a-b.wav"),
            // Edge separator runs are dropped.
            ("/Lead/", 0, "wav", "Lead.wav"),
            // Empty after sanitization -> 1-based track fallback.
            ("", 0, "wav", "track-1.wav"),
            ("   ", 2, "wav", "track-3.wav"),
            ("***", 3, "wav", "track-4.wav"),
            // Extension table: kept (lowercased) vs `wav` fallback.
            ("Lead", 0, "FLAC", "Lead.flac"),
            ("Lead", 0, "..FlAc", "Lead.flac"),
            ("Lead", 0, "", "Lead.wav"),
            ("Lead", 0, ".", "Lead.wav"),
            ("Lead", 0, "tar.gz", "Lead.wav"),
            ("Lead", 0, "w@v", "Lead.wav"),
        ];
        for (name, index, extension, expected) in cases {
            assert_eq!(
                stem_filename(name, index, extension),
                expected,
                "name={name:?} index={index} extension={extension:?}"
            );
        }
    }

    #[test]
    fn stem_filenames_dedupes_collisions_table() {
        // (track names, extension, expected file names)
        let cases: Vec<(Vec<&str>, &str, Vec<&str>)> = vec![
            (vec![], "wav", vec![]),
            (vec!["Lead Vocal"], "wav", vec!["Lead-Vocal.wav"]),
            (
                vec!["A", "A", "A"],
                "wav",
                vec!["A.wav", "A (2).wav", "A (3).wav"],
            ),
            // "A (2)" sanitizes to "A-(2)" (its space is a separator),
            // so the dedupe suffix lands on the third entry instead.
            (
                vec!["A", "A (2)", "A"],
                "wav",
                vec!["A.wav", "A-(2).wav", "A (2).wav"],
            ),
            (
                vec!["B", "B (2)", "B (2)"],
                "wav",
                vec!["B.wav", "B-(2).wav", "B-(2) (2).wav"],
            ),
            // Collision created by sanitization itself dedupes too.
            (
                vec![" A/B ", "A-B"],
                ".FLAC",
                vec!["A-B.flac", "A-B (2).flac"],
            ),
            // Empty names fall back per-index, so they never collide.
            (vec!["", ""], "wav", vec!["track-1.wav", "track-2.wav"]),
        ];
        for (names, extension, expected) in cases {
            let expected: Vec<String> =
                expected.iter().map(|name| name.to_string()).collect();
            assert_eq!(
                stem_filenames(&names, extension),
                expected,
                "names={names:?} extension={extension:?}"
            );
        }
    }

    // --- stem export plan (stem_clips_by_track + stem_filenames) -----------

    #[test]
    fn stem_export_plan_pairs_track_name_filenames_with_clips() {
        // Mirrors `stem_clips_by_track_groups_counts_and_omits_empty_tracks`:
        // t1 has two resolvable clips, t-missing misses the resolver,
        // t-empty has no clips, t-muted is muted, and t5 has one clip.
        // `fx_track` names a track after its id, so the names are
        // overridden here to prove the file names come from the track
        // `name` lookup by id -- not from the id itself.
        let mut lead = fx_track(
            "t1",
            vec![fx_clip("c1", "m-a", "t1"), fx_clip("c2", "m-b", "t1")],
        );
        lead["name"] = serde_json::json!("Lead Vocal");
        let mut muted = fx_one_clip_track("t-muted");
        muted["name"] = serde_json::json!("Muted Guitar");
        muted["muted"] = serde_json::json!(true);
        let mut backing = fx_one_clip_track("t5");
        backing["name"] = serde_json::json!("Backing/BV");
        let project = fx_project(
            vec![
                lead,
                fx_track("t-missing", vec![fx_clip("cm", "missing", "t-missing")]),
                fx_track("t-empty", vec![]),
                muted,
                backing,
            ],
            vec![],
            None,
        );
        let resolver = |media_id: &str| {
            if media_id == "missing" {
                None
            } else {
                Some(PathBuf::from(format!("media/{media_id}.wav")))
            }
        };

        // ".WAV" also exercises `stem_filenames`' extension handling.
        let plan = stem_export_plan(&project, &resolver, ".WAV");
        let filenames: Vec<&str> = plan
            .iter()
            .map(|(filename, _clips)| filename.as_str())
            .collect();
        assert_eq!(filenames, ["Lead-Vocal.wav", "Backing-BV.wav"]);
        // Clips stay paired with their own track, in timeline order.
        assert_eq!(
            fx_sources(&plan[0].1),
            [PathBuf::from("media/m-a.wav"), PathBuf::from("media/m-b.wav")]
        );
        assert_eq!(fx_sources(&plan[1].1), [PathBuf::from("media/m-t5.wav")]);
        for (filename, clips) in &plan {
            assert!(
                build_timeline_mixdown_args(clips, Path::new(filename.as_str())).is_ok(),
                "stem {filename} must build"
            );
        }
    }

    #[test]
    fn stem_export_plan_dedupes_duplicate_track_names() {
        let mut first = fx_one_clip_track("t-a");
        first["name"] = serde_json::json!("Lead");
        let mut second = fx_one_clip_track("t-b");
        second["name"] = serde_json::json!("Lead");
        // The third track keeps `fx_track`'s default name (its id).
        let project = fx_project(
            vec![first, second, fx_one_clip_track("t-c")],
            vec![],
            None,
        );
        let resolver = |media_id: &str| Some(PathBuf::from(format!("media/{media_id}.wav")));

        let plan = stem_export_plan(&project, &resolver, "wav");
        let filenames: Vec<&str> = plan
            .iter()
            .map(|(filename, _clips)| filename.as_str())
            .collect();
        assert_eq!(filenames, ["Lead.wav", "Lead (2).wav", "t-c.wav"]);
        // Deduping renames a stem, never re-pairs its clips.
        assert_eq!(fx_sources(&plan[0].1), [PathBuf::from("media/m-t-a.wav")]);
        assert_eq!(fx_sources(&plan[1].1), [PathBuf::from("media/m-t-b.wav")]);
        assert_eq!(fx_sources(&plan[2].1), [PathBuf::from("media/m-t-c.wav")]);
    }

    #[test]
    fn stem_export_plan_empty_and_empty_name_fallback() {
        let resolver = |media_id: &str| Some(PathBuf::from(format!("media/{media_id}.wav")));

        // No tracks at all, and no track yielding a clip: empty plan.
        let empty = fx_project(vec![], vec![], None);
        assert!(stem_export_plan(&empty, &resolver, "wav").is_empty());
        let mut muted = fx_one_clip_track("t-muted");
        muted["muted"] = serde_json::json!(true);
        let inaudible = fx_project(
            vec![
                muted,
                fx_track("t-missing", vec![fx_clip("cm", "missing", "t-missing")]),
            ],
            vec![],
            None,
        );
        let missing_resolver = |media_id: &str| {
            if media_id == "missing" {
                None
            } else {
                Some(PathBuf::from(format!("media/{media_id}.wav")))
            }
        };
        assert!(stem_export_plan(&inaudible, &missing_resolver, "wav").is_empty());

        // An empty track name takes `stem_filenames`' fallback at the
        // stem's plan index (second stem -> `track-2`), not the id.
        let mut unnamed = fx_one_clip_track("t-unnamed");
        unnamed["name"] = serde_json::json!("");
        let project = fx_project(vec![fx_one_clip_track("t-first"), unnamed], vec![], None);
        let plan = stem_export_plan(&project, &resolver, "wav");
        let filenames: Vec<&str> = plan
            .iter()
            .map(|(filename, _clips)| filename.as_str())
            .collect();
        assert_eq!(filenames, ["t-first.wav", "track-2.wav"]);
    }

    // --- BWF bext chunk + insertion (Migration 3.10.6, PARTIAL)--------------

    #[test]
    fn bwf_bext_chunk_exact_layout_golden() {
        let bext = bwf_bext_chunk("Test desc", "OpenReel", "2026-12-14", 0x0102_0304_0506_0708);
        assert_eq!(bext.len(), 602);
        // Independently built expected bytes at the EBU offsets:
        // every byte outside the copied fields must be zero.
        let mut expected = vec![0u8; 602];
        expected[0..9].copy_from_slice(b"Test desc");
        expected[256..264].copy_from_slice(b"OpenReel");
        expected[320..330].copy_from_slice(b"2026-12-14");
        expected[338..346].copy_from_slice(&0x0102_0304_0506_0708u64.to_le_bytes());
        expected[346..348].copy_from_slice(&2u16.to_le_bytes());
        assert_eq!(bext, expected);
        // Named zero regions (already covered by the equality):
        // OriginatorReference, OriginationTime, UMID, R128 loudness
        // area and Reserved.
        for (start, end) in [(288, 320), (330, 338), (348, 412), (412, 422), (422, 602)] {
            assert!(
                bext[start..end].iter().all(|byte| *byte == 0),
                "bytes {start}..{end} must be zero"
            );
        }
        assert_eq!(
            bext[338..346].to_vec(),
            0x0102_0304_0506_0708u64.to_le_bytes().to_vec()
        );
        assert_eq!(bext[346..348].to_vec(), 2u16.to_le_bytes().to_vec());
    }

    #[test]
    fn bwf_bext_chunk_truncates_pads_and_stops_at_nul() {
        let bext = bwf_bext_chunk(&"d".repeat(300), &"o".repeat(40), "2026-12-14T99:99", 7);
        assert_eq!(bext.len(), 602);
        assert_eq!(bext[0..256].to_vec(), vec![b'd'; 256]);
        assert_eq!(bext[256..288].to_vec(), vec![b'o'; 32]);
        assert_eq!(&bext[320..330], &b"2026-12-14"[..]);
        assert_eq!(bext[338..346].to_vec(), 7u64.to_le_bytes().to_vec());

        // Short strings are NUL-padded to the field width.
        let short = bwf_bext_chunk("hi", "me", "2026-01-02", 0);
        assert_eq!(short[2], 0);
        assert_eq!(short[256 + 2], 0);
        assert_eq!(short[320 + 10], 0);

        // An embedded NUL terminates the copied text.
        let with_nul = format!("ab{}cd", (0u8 as char));
        let bext = bwf_bext_chunk(&with_nul, "", "", 0);
        assert_eq!(&bext[0..2], b"ab");
        assert_eq!(bext[2], 0);
        assert_eq!(bext[3], 0, "text after the NUL must not be copied");
    }

    fn fx_riff_chunk(id: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut chunk: Vec<u8> = Vec::new();
        chunk.extend_from_slice(id);
        chunk.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        chunk.extend_from_slice(payload);
        if payload.len() % 2 == 1 {
            chunk.push(0);
        }
        chunk
    }

    fn fx_wav(chunks: &[Vec<u8>]) -> Vec<u8> {
        let body_len: usize = chunks.iter().map(|chunk| chunk.len()).sum();
        let mut wav: Vec<u8> = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&((body_len + 4) as u32).to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        for chunk in chunks {
            wav.extend_from_slice(chunk);
        }
        wav
    }

    fn fx_fmt_payload() -> Vec<u8> {
        let mut payload = vec![0u8; 16];
        payload[0..2].copy_from_slice(&1u16.to_le_bytes());
        payload[2..4].copy_from_slice(&2u16.to_le_bytes());
        payload[4..8].copy_from_slice(&48_000u32.to_le_bytes());
        payload[8..12].copy_from_slice(&(48_000u32 * 4).to_le_bytes());
        payload[12..14].copy_from_slice(&4u16.to_le_bytes());
        payload[14..16].copy_from_slice(&16u16.to_le_bytes());
        payload
    }

    /// `(id, chunk offset, declared payload size)` per top-level chunk.
    fn fx_wav_chunks(wav: &[u8]) -> Vec<([u8; 4], usize, usize)> {
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        let mut chunks = Vec::new();
        let mut offset = 12usize;
        while offset + 8 <= wav.len() {
            let mut id = [0u8; 4];
            id.copy_from_slice(&wav[offset..offset + 4]);
            let size = u32::from_le_bytes([
                wav[offset + 4],
                wav[offset + 5],
                wav[offset + 6],
                wav[offset + 7],
            ]) as usize;
            chunks.push((id, offset, size));
            offset += 8 + size + (size % 2);
        }
        chunks
    }

    fn fx_riff_size(wav: &[u8]) -> u32 {
        u32::from_le_bytes([wav[4], wav[5], wav[6], wav[7]])
    }

    #[test]
    fn insert_bext_into_wav_roundtrip_places_bext_before_data() {
        let fmt_payload = fx_fmt_payload();
        let data_payload = vec![1u8, 2, 3, 4];
        let wav = fx_wav(&[
            fx_riff_chunk(b"fmt ", &fmt_payload),
            fx_riff_chunk(b"data", &data_payload),
        ]);
        assert_eq!(
            fx_wav_chunks(&wav),
            vec![(*b"fmt ", 12, 16), (*b"data", 36, 4)]
        );
        let original_riff_size = fx_riff_size(&wav);

        // The real 602 byte bext payload lands right before data;
        // fmt/data payloads and the RIFF size stay consistent.
        let bext = bwf_bext_chunk("Test desc", "OpenReel", "2026-12-14", 12_345);
        let out = insert_bext_into_wav(&wav, &bext).expect("insert bext");
        assert_eq!(
            fx_wav_chunks(&out),
            vec![(*b"fmt ", 12, 16), (*b"bext", 36, 602), (*b"data", 646, 4)]
        );
        assert_eq!(fx_riff_size(&out), original_riff_size + 610);
        assert_eq!(fx_riff_size(&out) as usize + 8, out.len());
        assert_eq!(out[20..36].to_vec(), fmt_payload);
        assert_eq!(out[44..44 + 602].to_vec(), bext);
        assert_eq!(out[654..658].to_vec(), data_payload);

        // An odd-length payload gets a pad byte and the following
        // data chunk shifts by header + payload + pad.
        let out = insert_bext_into_wav(&wav, b"abc").expect("insert odd bext");
        assert_eq!(
            fx_wav_chunks(&out),
            vec![(*b"fmt ", 12, 16), (*b"bext", 36, 3), (*b"data", 48, 4)]
        );
        assert_eq!(fx_riff_size(&out), original_riff_size + 12);
        assert_eq!(out.len(), wav.len() + 12);
        assert_eq!(out[47], 0, "pad byte after odd bext payload");
        assert_eq!(out[56..60].to_vec(), data_payload);
    }

    #[test]
    fn insert_bext_into_wav_rejects_malformed_wavs() {
        let fmt = fx_riff_chunk(b"fmt ", &fx_fmt_payload());
        let data = fx_riff_chunk(b"data", &[1u8, 2, 3, 4]);
        let valid = fx_wav(&[fmt.clone(), data.clone()]);
        let bext = bwf_bext_chunk("d", "o", "2026-01-01", 0);

        let mut bad_riff = valid.clone();
        bad_riff[0] = b'X';
        let mut bad_wave = valid.clone();
        bad_wave[8] = b'X';
        let mut bad_riff_size = valid.clone();
        let mut riff_size = fx_riff_size(&bad_riff_size);
        riff_size += 2;
        bad_riff_size[4..8].copy_from_slice(&riff_size.to_le_bytes());
        let mut truncated_data = data.clone();
        truncated_data.truncate(truncated_data.len() - 2);
        let with_bext = insert_bext_into_wav(&valid, &bext).expect("valid insert");

        let cases: Vec<(&str, Vec<u8>, &str)> = vec![
            ("empty", Vec::new(), "shorter"),
            ("short header", b"RIFF".to_vec(), "shorter"),
            ("bad RIFF magic", bad_riff, "RIFF"),
            ("bad WAVE magic", bad_wave, "WAVE"),
            ("riff size mismatch", bad_riff_size, "RIFF size"),
            ("missing data", fx_wav(&[fmt.clone()]), "missing data"),
            (
                "data before fmt",
                fx_wav(&[data.clone(), fmt.clone()]),
                "before fmt",
            ),
            (
                "short fmt",
                fx_wav(&[fx_riff_chunk(b"fmt ", &[1u8, 0, 2, 0]), data.clone()]),
                "fmt",
            ),
            (
                "truncated data",
                fx_wav(&[fmt.clone(), truncated_data]),
                "beyond",
            ),
            ("existing bext", with_bext, "bext"),
        ];
        for (name, wav, needle) in cases {
            let err = insert_bext_into_wav(&wav, &bext)
                .expect_err(&format!("case {name} must be rejected"));
            assert!(err.starts_with("malformed WAV:"), "case {name}: {err}");
            assert!(err.contains(needle), "case {name}: {err}");
        }
    }

    #[test]
    fn mixdown_stderr_tail_truncates_to_500_bytes_without_splitting_chars() {
        let long = "x".repeat(600);
        let tail = mixdown_stderr_tail(long.as_bytes());
        assert_eq!(tail.len(), 500);
        assert!(tail.ends_with('x'));

        // Multi-byte chars: the cut must land on a char boundary.
        let wide = "\u{00e9}".repeat(400);
        let tail = mixdown_stderr_tail(wide.as_bytes());
        assert!(tail.len() <= 500, "tail was {} bytes", tail.len());
        assert!(tail.ends_with('\u{00e9}'));

        assert_eq!(mixdown_stderr_tail(b""), "");
        assert_eq!(mixdown_stderr_tail(b"  short\nerror  "), "short error");
    }
}
