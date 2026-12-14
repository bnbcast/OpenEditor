//! Timeline audio mixdown builder (P0, pure): turn a slice of
//! [`MixdownClip`]s placed on a timeline into the exact ffmpeg argv that
//! renders them into one stereo WAV at 48 kHz.
//!
//! Each clip becomes one `-filter_complex` segment
//! `[i:a]atrim=...,asetpts=PTS-STARTPTS[,atempo-chain],volume=G,pan=stereo|...[,afade...],adelay=ms|ms[a{i}]`;
//! the segments are mixed with
//! `amix=inputs=N:duration=longest:normalize=0` (no automatic level
//! normalisation), brick-wall limited with `alimiter=limit=0.99`, padded
//! and trimmed to the furthest timeline end (`apad,atrim=end=<max>`) and
//! resampled to 48000 Hz into the `[aout]` label, which is mapped to a
//! `pcm_s16le` WAV (`-f wav`).
//!
//! Integrator note: this module is pure (no filesystem, process, or
//! environment access) and spawns nothing. Spawn the argv via
//! [`crate::export::ffmpeg_program`] + [`crate::export::assembled_command`],
//! verify the result with [`crate::export::check_output_file`], then feed
//! the mixdown WAV to the export as its `wav_path`
//! ([`crate::export::build_ffmpeg_args`]).
//!
//! Typed-model extraction (Phase 1b): [`mixdown_clips_from_project`] /
//! [`mixdown_clips_from_project_with_skipped`] snapshot a
//! [`model::Project`] into [`MixdownClip`]s with the web export's
//! audibility and gain rules (see their docs), ready for
//! [`build_timeline_mixdown_args`].

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::model;

/// Sample rate of the mixdown WAV, in Hz.
pub const OUTPUT_SAMPLE_RATE_HZ: u32 = 48_000;

/// Minimum overall clip speed [`atempo_chain`] accepts (`0.25x`).
pub const MIN_SPEED: f64 = 0.25;
/// Maximum overall clip speed [`atempo_chain`] accepts (`4x`).
pub const MAX_SPEED: f64 = 4.0;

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

/// The per-clip facts the filter graph needs, computed once validation
/// has passed.
struct ValidatedClip {
    tempo_chain: String,
    delay_ms: i64,
    effective_duration_sec: f64,
    timeline_end_sec: f64,
    left_gain: f32,
    right_gain: f32,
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
    })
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
/// positive, and `adelay=<timeline_start_ms>|<same>` (always emitted,
/// `0|0` included, so every segment has the same shape) into `[a{i}]`.
/// The mix then runs `amix` with `normalize=0`, `alimiter` at `0.99`,
/// pads with silence and trims to the furthest timeline end across all
/// clips (`apad,atrim=end=<max>`), and resamples to 48000 Hz.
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
/// clip's post-speed effective duration.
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
    let max_timeline_end = validated
        .iter()
        .map(|v| v.timeline_end_sec)
        .fold(0.0f64, f64::max);

    let mut segments: Vec<String> = Vec::with_capacity(clips.len());
    for (index, (clip, v)) in clips.iter().zip(&validated).enumerate() {
        let mut segment = format!(
            "[{index}:a]atrim=start={}:end={},asetpts=PTS-STARTPTS",
            fmt_sec(clip.source_in_sec),
            fmt_sec(clip.source_out_sec)
        );
        if !v.tempo_chain.is_empty() {
            segment.push(',');
            segment.push_str(&v.tempo_chain);
        }
        let gain = if clip.gain == 0.0 { 0.0 } else { clip.gain };
        segment.push_str(&format!(",volume={}", fmt_coeff(gain)));
        segment.push_str(&format!(
            ",pan=stereo|FL={}*FL|FR={}*FR",
            fmt_coeff(v.left_gain),
            fmt_coeff(v.right_gain)
        ));
        if clip.fade_in_sec > 0.0 {
            segment.push_str(&format!(
                ",afade=t=in:st=0:d={}",
                fmt_sec(clip.fade_in_sec)
            ));
        }
        if clip.fade_out_sec > 0.0 {
            let fade_out_start = (v.effective_duration_sec - clip.fade_out_sec).max(0.0);
            segment.push_str(&format!(
                ",afade=t=out:st={}:d={}",
                fmt_sec(fade_out_start),
                fmt_sec(clip.fade_out_sec)
            ));
        }
        segment.push_str(&format!(
            ",adelay={}|{}[a{index}]",
            v.delay_ms, v.delay_ms
        ));
        segments.push(segment);
    }

    let mut graph = segments.join(";");
    graph.push(';');
    for index in 0..clips.len() {
        graph.push_str(&format!("[a{index}]"));
    }
    graph.push_str(&format!(
        "amix=inputs={}:duration=longest:normalize=0,alimiter=limit=0.99,apad,atrim=end={},aresample={OUTPUT_SAMPLE_RATE_HZ}[aout]",
        clips.len(),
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
}
