//! Pure one-shot decode argv builder (Wave 3 `editor-core` extraction, T627):
//! copied from `apps/desktop-tauri/src-tauri/src/commands/media_ops.rs`
//! (`DecodeSpec`, `build_decode_args`, and its pure helper
//! `rotation_filters`).
//!
//! Pure argv construction, plus the two whisper-WAV spawn runners
//! ([`decode_whisper_wav`] / [`decode_whisper_wav_range`]) after the
//! builder section: the runners are the only process-spawn code here.
//! No `AppHandle`, no cache/stats state and no `SourceInfo` coupling.
//! The parameters are the plain [`DecodeSpec`] scalars (source path,
//! start frame, frame rate,
//! output size, rotation, quality, bit depth, colour matrix); a shell
//! that holds richer source info extracts those scalars itself -- exactly
//! what desktop-tauri's `decode_one_frame` does at its `build_decode_args`
//! call site today (`source.probe.frame_rate`, `source.rotation`,
//! `&source.matrix`). `frame_rate` must be > 0 when `start_frame > 0`
//! (the `-ss` seek divides by it), as on the desktop path where it comes
//! from a probed video stream.
//!
//! The desktop-tauri copy in `media_ops.rs` is intentionally untouched
//! this wave (wiring deferred); this duplication is tracked and should be
//! collapsed when desktop-tauri delegates to this crate.
//!
//! Visibility exception to the verbatim copy: `DecodeSpec` (and its
//! fields), `build_decode_args` and `rotation_filters` are `pub` here
//! (private `struct`/`fn` in media_ops.rs) so shells and tests can call
//! the builder directly; bodies are identical to the desktop originals.
//!
//! Shape (Electron `buildDecodeArgs`, one-shot variant): the fixed
//! `-hide_banner -loglevel error -nostdin -noautorotate` head, an
//! optional `-ss <(start_frame - 0.25) / frame_rate>` fast-seek before
//! `-i` when `start_frame > 0`, `-map 0:v:0 -an -sn -dn`, then `-vf`
//! joining any `rotation_filters` ahead of
//! `scale=<width>:<height>:flags=<flags>:in_color_matrix=<matrix>`
//! (`bicubic+accurate_rnd+full_chroma_int` for `quality == "full"`, else
//! `fast_bilinear`), `-pix_fmt rgba64le` iff `bit_depth == 16` (else
//! `rgba`), and the `-fps_mode passthrough -frames:v 1 -f rawvideo -`
//! tail that writes exactly one raw frame to stdout.

use std::ffi::OsString;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

/// Parameters of [`build_decode_args`], grouped so the adjacent `u64`s
/// (`width`/`height`) and scalar tail cannot be swapped positionally.
/// Plain params only -- no `SourceInfo`/`NativeProbe` coupling.
pub struct DecodeSpec<'a> {
    pub src_path: &'a str,
    pub start_frame: u64,
    pub frame_rate: f64,
    pub width: u64,
    pub height: u64,
    pub rotation: i64,
    pub quality: &'a str,
    pub bit_depth: u32,
    pub matrix: &'a str,
}

/// ffmpeg filters that turn a stored frame upright (Electron `rotationFilters`).
pub fn rotation_filters(rotation: i64) -> Vec<&'static str> {
    match (((rotation / 90).rem_euclid(4)) + 4) % 4 {
        1 => vec!["transpose=1"],
        2 => vec!["hflip", "vflip"],
        3 => vec!["transpose=2"],
        _ => Vec::new(),
    }
}

/// argv for Electron `buildDecodeArgs`, one-shot variant (`-frames:v 1`).
pub fn build_decode_args(spec: &DecodeSpec<'_>) -> Vec<String> {
    let &DecodeSpec {
        src_path,
        start_frame,
        frame_rate,
        width,
        height,
        rotation,
        quality,
        bit_depth,
        matrix,
    } = spec;
    let mut args: Vec<String> = [
        "-hide_banner", "-loglevel", "error", "-nostdin", "-noautorotate",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    if start_frame > 0 {
        args.push("-ss".to_string());
        args.push(format!("{:.6}", (start_frame as f64 - 0.25) / frame_rate));
    }
    args.extend([
        "-i".to_string(),
        src_path.to_string(),
        "-map".to_string(),
        "0:v:0".to_string(),
        "-an".to_string(),
        "-sn".to_string(),
        "-dn".to_string(),
    ]);
    let mut filters: Vec<String> = rotation_filters(rotation).iter().map(|s| s.to_string()).collect();
    let scale_flags = if quality == "full" {
        "bicubic+accurate_rnd+full_chroma_int"
    } else {
        "fast_bilinear"
    };
    filters.push(format!("scale={width}:{height}:flags={scale_flags}:in_color_matrix={matrix}"));
    args.push("-vf".to_string());
    args.push(filters.join(","));
    args.push("-pix_fmt".to_string());
    args.push(if bit_depth == 16 { "rgba64le".to_string() } else { "rgba".to_string() });
    args.extend([
        "-fps_mode".to_string(),
        "passthrough".to_string(),
        "-frames:v".to_string(),
        "1".to_string(),
        "-f".to_string(),
        "rawvideo".to_string(),
        "-".to_string(),
    ]);
    args
}

/// ffmpeg argv extracting audio from `input` as 16-bit PCM WAV at
/// `output`, downmixed/upmixed to `channels` and resampled to
/// `sample_rate`:
///
/// `-hide_banner -protocol_whitelist file -i <input> -vn -ac <channels>
/// -ar <sample_rate> -c:a pcm_s16le -f wav <output>`
///
/// Exact order, mirroring [`build_whisper_wav_args`] (which is this
/// builder fixed at `channels == 1`, `sample_rate == 16000`, with
/// byte-identical argv): only `-hide_banner` heads the argv (the
/// decode head's `-loglevel error -nostdin -noautorotate` are not
/// repeated here), and `-protocol_whitelist file` immediately
/// precedes `-i`, narrowed to local files. `-vn` drops video,
/// `-ac <channels>` sets the channel count, `-ar <sample_rate>`
/// resamples to `sample_rate`, and `-c:a pcm_s16le -f wav` emits
/// 16-bit PCM WAV. `output` is the final argv element. Pure argv
/// construction: no spawn and no `-y` (the caller owns any
/// existing-file handling).
///
/// # Errors
/// `Err` naming the offending parameter when `channels` is outside
/// `1..=8` or `sample_rate` is outside `8000..=192000`; `channels`
/// is checked first. No argv is produced in that case.
pub fn build_audio_wav_args(
    input: &str,
    output: &str,
    channels: u32,
    sample_rate: u32,
) -> Result<Vec<String>, String> {
    if !(1..=8).contains(&channels) {
        return Err(format!("channels must be in 1..=8, got {channels}"));
    }
    if !(8000..=192000).contains(&sample_rate) {
        return Err(format!(
            "sample_rate must be in 8000..=192000, got {sample_rate}"
        ));
    }
    let mut args: Vec<String> = ["-hide_banner", "-protocol_whitelist", "file"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    args.extend([
        "-i".to_string(),
        input.to_string(),
        "-vn".to_string(),
        "-ac".to_string(),
        channels.to_string(),
        "-ar".to_string(),
        sample_rate.to_string(),
        "-c:a".to_string(),
        "pcm_s16le".to_string(),
        "-f".to_string(),
        "wav".to_string(),
        output.to_string(),
    ]);
    Ok(args)
}

/// ffmpeg argv extracting the 16 kHz mono WAV Whisper consumes from
/// `input`, writing `output` last:
///
/// `-hide_banner -protocol_whitelist file -i <input> -vn -ac 1 -ar 16000
/// -c:a pcm_s16le -f wav <output>`
///
/// Exact order, mirroring this crate's one-shot local-file builders
/// (`audio_probe::build_loudnorm_measure_args`): only `-hide_banner`
/// heads the argv (the decode head's `-loglevel error -nostdin
/// -noautorotate` are not repeated here), and `-protocol_whitelist
/// file` immediately precedes `-i`, narrowed to local files. `-vn`
/// drops video, `-ac 1` downmixes to mono, `-ar 16000` resamples to
/// Whisper's 16 kHz, and `-c:a pcm_s16le -f wav` emits 16-bit PCM WAV.
/// `output` is the final argv element. Pure argv construction: no
/// spawn and no `-y` (the caller owns any existing-file handling).
///
/// Delegates to [`build_audio_wav_args`] with `(channels,
/// sample_rate) == (1, 16000)`, which always passes that builder's
/// validation, so the argv is byte-identical to this builder's
/// previous direct construction.
pub fn build_whisper_wav_args(input: &str, output: &str) -> Vec<String> {
    build_audio_wav_args(input, output, 1, 16000)
        .expect("1 channel / 16000 Hz always valid for build_audio_wav_args")
}

/// [`build_whisper_wav_args`] restricted to
/// `[start_sec, start_sec + duration_sec)`:
///
/// `-hide_banner -protocol_whitelist file -ss <start_sec>
/// [-t <duration_sec>] -i <input> -vn -ac 1 -ar 16000 -c:a pcm_s16le
/// -f wav <output>`
///
/// `-ss` is an input option before `-i` (fast input seeking, as in
/// `build_decode_args`); `-t` follows it, also before `-i`, when
/// `duration_sec > 0`. `duration_sec == 0` means "to end of input":
/// no `-t` is emitted. `-ss` is emitted even when `start_sec == 0`, so
/// the seek position is explicit. Numbers are rendered by
/// `crate::audio_probe::fmt_f64` (`{:.4}` with trailing zeros trimmed).
///
/// # Errors
/// `Err` when `start_sec` or `duration_sec` is negative or non-finite
/// (`NaN`, `±inf`); no argv is produced in that case.
pub fn build_whisper_wav_args_for_range(
    input: &str,
    output: &str,
    start_sec: f64,
    duration_sec: f64,
) -> Result<Vec<String>, String> {
    if !start_sec.is_finite() || start_sec < 0.0 {
        return Err(format!(
            "start_sec must be finite and >= 0, got {start_sec}"
        ));
    }
    if !duration_sec.is_finite() || duration_sec < 0.0 {
        return Err(format!(
            "duration_sec must be finite and >= 0, got {duration_sec}"
        ));
    }
    Ok(build_whisper_wav_args_inner(
        input,
        output,
        Some((start_sec, duration_sec)),
    ))
}

/// Body of [`build_whisper_wav_args_for_range`]; `range` is
/// pre-validated by the ranged builder (`None` = whole input). The
/// ranged builder stays on this separate path (it adds `-ss`/`-t`
/// input options the generic builder does not emit) rather than
/// delegating to [`build_audio_wav_args`]; [`build_whisper_wav_args`]
/// instead delegates to that generic builder at `(1, 16000)`, which
/// produces the same argv as this body with `None`.
fn build_whisper_wav_args_inner(
    input: &str,
    output: &str,
    range: Option<(f64, f64)>,
) -> Vec<String> {
    let mut args: Vec<String> = ["-hide_banner", "-protocol_whitelist", "file"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    if let Some((start_sec, duration_sec)) = range {
        args.push("-ss".to_string());
        args.push(crate::audio_probe::fmt_f64(start_sec));
        if duration_sec > 0.0 {
            args.push("-t".to_string());
            args.push(crate::audio_probe::fmt_f64(duration_sec));
        }
    }
    args.extend([
        "-i".to_string(),
        input.to_string(),
        "-vn".to_string(),
        "-ac".to_string(),
        "1".to_string(),
        "-ar".to_string(),
        "16000".to_string(),
        "-c:a".to_string(),
        "pcm_s16le".to_string(),
        "-f".to_string(),
        "wav".to_string(),
        output.to_string(),
    ]);
    args
}

// --- Thumbnail / frame extract builder (T1750) ------------------------
// One-shot still extraction feeding media_pool thumbnails (T1741
// follow-up). This is the sole canonical spelling: there is
// deliberately no `build_frame_extract_args` alias, so callers get
// exactly one documented argv shape to depend on.

/// ffmpeg argv extracting a single thumbnail frame from `input` at
/// `at_sec` seconds, scaled to `width` pixels wide, written to
/// `output`:
///
/// `-hide_banner -protocol_whitelist file -ss <at_sec> -i <input>
/// -frames:v 1 -vf scale=<width>:-2 <output>`
///
/// Exact order, mirroring the one-shot local-file builders
/// ([`build_audio_wav_args`], [`build_whisper_wav_args_for_range`]):
/// only `-hide_banner` heads the argv, and `-protocol_whitelist file`
/// immediately precedes the input options, narrowed to local files.
/// `-ss <at_sec>` is an input option *before* `-i` (fast seeking, as
/// in [`build_decode_args`]): ffmpeg jumps straight to the seek
/// position instead of decoding from the start. That is the
/// documented tradeoff for thumbnails -- speed in exchange for the
/// frame-exact guarantee an output-side seek would give: the output
/// is the first frame decoded from where the seek lands, so it may
/// differ from the frame at exactly `at_sec` by a small number of
/// frames. `-frames:v 1` keeps that to a single frame, and
/// `-vf scale=<width>:-2` preserves the aspect ratio with the height
/// rounded to an even value (`-2`), avoiding odd heights that
/// encoders using 4:2:0 chroma subsampling can reject. No `-f`,
/// `-c:v` or `-q:v` is emitted: the `output` suffix (`.png`, `.jpg`
/// or `.jpeg`, matched ASCII case-insensitively, as ffmpeg matches
/// extensions) makes ffmpeg infer the `image2` muxer and the
/// png/mjpeg encoder, with their default settings. `output` is the
/// final argv element. Pure argv construction: no spawn and no `-y`
/// (the caller owns any existing-file handling).
///
/// `at_sec` is rendered at millisecond precision: `{:.3}` with
/// trailing zeros (and a bare trailing `.`) trimmed, so `1.5` stays
/// `1.5`, `0.0` and `-0.0` render as `0`, and a value between
/// milliseconds rounds to the nearest millisecond. This file has no
/// `format_sec` helper; the seconds helper used by
/// [`build_whisper_wav_args_for_range`] is
/// `crate::audio_probe::fmt_f64` (`{:.4}` trimmed), but thumbnail
/// seek positions are specified here at millisecond precision.
///
/// # Errors
/// Checked in this order, first failure wins, no argv produced:
/// 1. `at_sec` negative or non-finite (`NaN`, `±inf`):
///    `Err("at_sec must be finite and >= 0, got {at_sec}")`.
/// 2. `width` outside `16..=1920`:
///    `Err("width must be in 16..=1920, got {width}")`. Out-of-range
///    widths are rejected rather than clamped (following
///    [`build_audio_wav_args`]'s range validation): clamping would
///    silently produce a thumbnail at a size the caller never asked
///    for, masking a caller bug.
/// 3. `output` extension not `.png` / `.jpg` / `.jpeg`:
///    `Err("output extension must be .png, .jpg, or .jpeg, got {output}")`.
pub fn build_thumbnail_extract_args(
    input: &str,
    output: &str,
    at_sec: f64,
    width: u32,
) -> Result<Vec<String>, String> {
    if !at_sec.is_finite() || at_sec < 0.0 {
        return Err(format!("at_sec must be finite and >= 0, got {at_sec}"));
    }
    if !(16..=1920).contains(&width) {
        return Err(format!("width must be in 16..=1920, got {width}"));
    }
    let extension = Path::new(output)
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase());
    if !matches!(extension.as_deref(), Some("png" | "jpg" | "jpeg")) {
        return Err(format!(
            "output extension must be .png, .jpg, or .jpeg, got {output}"
        ));
    }
    let mut args: Vec<String> = ["-hide_banner", "-protocol_whitelist", "file"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    args.extend([
        "-ss".to_string(),
        fmt_thumbnail_at_sec(at_sec),
        "-i".to_string(),
        input.to_string(),
        "-frames:v".to_string(),
        "1".to_string(),
        "-vf".to_string(),
        format!("scale={width}:-2"),
        output.to_string(),
    ]);
    Ok(args)
}

/// Format a pre-validated (finite, `>= 0`) thumbnail seek position at
/// millisecond precision: `{:.3}` with trailing zeros -- and a bare
/// trailing `.` left behind by trimming them -- removed, so `1.5`
/// stays `1.5` and `0.0` renders as `0`. A value that rounds to zero
/// loses any sign (`-0.0` -> `"0"`, not `"-0"`), mirroring the
/// trimming of `crate::audio_probe::fmt_f64` at this builder's
/// millisecond precision.
fn fmt_thumbnail_at_sec(at_sec: f64) -> String {
    let raw = format!("{at_sec:.3}");
    if !raw.contains('.') {
        return raw;
    }
    let trimmed = raw.trim_end_matches('0').trim_end_matches('.');
    if trimmed == "-0" {
        "0".to_string()
    } else {
        trimmed.to_string()
    }
}

// --- Channel remix / downmix builders (MIGRATION 3.5.11 channels) ----
// The remix is expressed with the `-ac <n> -channel_layout <layout>`
// output options rather than `-af channelmap=...`: `channelmap` needs
// an explicit per-channel mapping, which depends on the source channel
// order, whereas `-ac`/`-channel_layout` let ffmpeg's auto-inserted
// resampler remix the probed source layout to the target layout with
// its default downmix/upmix coefficients. `from_layout` is therefore
// validated (and drives the identical-layout rejection) but never
// emitted: ffmpeg acts on the layout it probes from `input`, not on
// this asserted expectation.

/// Channel count for an allowed channel-remix layout name, or `None`
/// for any other string:
///
/// | layout | channels |
/// |--------|----------|
/// | `"mono"` | 1 |
/// | `"stereo"` | 2 |
/// | `"3.0"` | 3 |
/// | `"4.0"` | 4 |
/// | `"5.0"` | 5 |
/// | `"5.1"` | 6 |
/// | `"7.1"` | 8 |
///
/// Names are ffmpeg's standard channel-layout names, matched exactly
/// (case-sensitive, no trimming): `"5.1(side)"`, `"2.1"`, `"quad"`,
/// `"3 channels"` and `"Stereo"` are all `None` here, even though
/// `crate::audio_probe::channel_count` (the ffprobe-text heuristic)
/// maps some of them to a count. This helper is the exact allowed
/// table for [`build_channel_remix_args`], nothing more.
pub fn channel_count(layout: &str) -> Option<u32> {
    match layout {
        "mono" => Some(1),
        "stereo" => Some(2),
        "3.0" => Some(3),
        "4.0" => Some(4),
        "5.0" => Some(5),
        "5.1" => Some(6),
        "7.1" => Some(8),
        _ => None,
    }
}

/// ffmpeg argv remixing `input`'s audio from `from_layout` to
/// `to_layout`, writing 16-bit PCM WAV to `output`:
///
/// `-hide_banner -protocol_whitelist file -i <input> -vn
/// -ac <channels of to_layout> -channel_layout <to_layout>
/// -c:a pcm_s16le -f wav <output>`
///
/// Exact order, mirroring [`build_audio_wav_args`]: only
/// `-hide_banner` heads the argv, and `-protocol_whitelist file`
/// immediately precedes `-i`, narrowed to local files. `-vn` drops
/// video, `-ac <n> -channel_layout <to_layout>` (output options) sets
/// the target channel count/layout and lets ffmpeg auto
/// downmix/upmix to it (see the section note on why not
/// `channelmap`), and `-c:a pcm_s16le -f wav` emits 16-bit PCM WAV.
/// No `-ar`: the source sample rate is preserved. `output` is the
/// final argv element. Pure argv construction: no spawn and no `-y`
/// (the caller owns any existing-file handling).
///
/// Allowed layouts are exactly [`channel_count`]'s table: `"mono"`,
/// `"stereo"`, `"3.0"`, `"4.0"`, `"5.0"`, `"5.1"`, `"7.1"`, matched
/// exactly. `from_layout` is validated but not emitted (see the
/// section note).
///
/// # Errors
/// Checked in this order, first failure wins, no argv produced:
/// 1. `from_layout` unknown:
///    `Err("unknown channel layout: {from_layout}")`.
/// 2. `to_layout` unknown:
///    `Err("unknown channel layout: {to_layout}")`.
/// 3. `from_layout == to_layout`:
///    `Err("source and target layouts identical")`.
///
/// Identical layouts are an error rather than a passthrough copy:
/// remixing a stream to its own layout is a no-op decode+encode, so
/// reaching this case means the caller mislabelled the source or
/// target layout, and failing loudly beats silently re-encoding.
pub fn build_channel_remix_args(
    input: &str,
    output: &str,
    from_layout: &str,
    to_layout: &str,
) -> Result<Vec<String>, String> {
    build_channel_remix_args_inner(input, output, Some(from_layout), to_layout)
}

/// Stereo downmix shorthand: remix `input`'s audio from any source
/// layout to stereo, writing 16-bit PCM WAV to `output`:
///
/// `-hide_banner -protocol_whitelist file -i <input> -vn
/// -ac 2 -channel_layout stereo -c:a pcm_s16le -f wav <output>`
///
/// Defined as the remix builder's `from_layout == "any"` case
/// (`build_channel_remix_args(input, output, "any", "stereo")`), with
/// `"any"` realised as the shared core's `None` sentinel: the public
/// remix builder rejects `"any"` as an unknown layout, so the
/// special case is reachable only through this function. No source
/// layout is assumed (in particular not `"5.1"`): ffmpeg remixes
/// whatever layout it probes from `input` down to stereo. Argv
/// order, the whitelist placement and the no-spawn/no-`-y` contract
/// are [`build_channel_remix_args`]'s.
///
/// Returns `Result` like [`build_channel_remix_args`] for symmetry;
/// with the target fixed at `"stereo"` no validation can currently
/// fail.
pub fn build_downmix_args(input: &str, output: &str) -> Result<Vec<String>, String> {
    build_channel_remix_args_inner(input, output, None, "stereo")
}

/// Shared core of [`build_channel_remix_args`] (with `Some(from)`)
/// and [`build_downmix_args`] (with `None`, the `"any"` sentinel,
/// which skips source validation and the identical-layout check).
/// Validation order: source (when present), then target, then
/// identical source/target.
fn build_channel_remix_args_inner(
    input: &str,
    output: &str,
    from_layout: Option<&str>,
    to_layout: &str,
) -> Result<Vec<String>, String> {
    if let Some(from_layout) = from_layout {
        if channel_count(from_layout).is_none() {
            return Err(format!("unknown channel layout: {from_layout}"));
        }
    }
    let to_channels = match channel_count(to_layout) {
        Some(count) => count,
        None => return Err(format!("unknown channel layout: {to_layout}")),
    };
    if from_layout == Some(to_layout) {
        return Err("source and target layouts identical".to_string());
    }
    let mut args: Vec<String> = ["-hide_banner", "-protocol_whitelist", "file"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    args.extend([
        "-i".to_string(),
        input.to_string(),
        "-vn".to_string(),
        "-ac".to_string(),
        to_channels.to_string(),
        "-channel_layout".to_string(),
        to_layout.to_string(),
        "-c:a".to_string(),
        "pcm_s16le".to_string(),
        "-f".to_string(),
        "wav".to_string(),
        output.to_string(),
    ]);
    Ok(args)
}

// --- Silence detection analysis builder/parser -------------------------
// The builder is pure argv construction only: ffmpeg runs the
// `silencedetect` audio filter and writes its `silence_start` /
// `silence_end` reports to stderr, with decoded audio discarded by
// the null muxer purely so the filter runs to completion; capturing
// stderr and feeding it to [`parse_silence_detect_stderr`] is the
// caller's job (there is no spawn here, mirroring the measure-style
// builders in `crate::audio_probe`).

/// ffmpeg argv analysing `input` for silence at or below
/// `threshold_db` lasting at least `min_duration_sec` seconds:
///
/// `-hide_banner -protocol_whitelist file -i <input>
/// -af silencedetect=noise=<threshold_db>dB:d=<min_duration_sec>
/// -f null -`
///
/// Exact order, mirroring [`build_audio_wav_args`]: only
/// `-hide_banner` heads the argv, and `-protocol_whitelist file`
/// immediately precedes `-i`, narrowed to local files. `-af
/// silencedetect=...` runs the analysis filter (`noise=` is the
/// silence threshold in dB, `d=` the minimum silence duration), and
/// `-f null -` sends the decoded output to the null muxer at stdout,
/// discarding it purely so ffmpeg runs the filter to completion;
/// the reports themselves go to stderr, which the caller captures
/// and parses with [`parse_silence_detect_stderr`] (no spawn and no
/// output file here). Numbers are rendered by
/// `crate::audio_probe::fmt_f64` (`{:.4}` with trailing zeros
/// trimmed, the helper [`build_whisper_wav_args_for_range`] uses for
/// its seconds), so `-50.0` renders as `-50` and `0.5` as `0.5`.
///
/// # Errors
/// Checked in this order, first failure wins, no argv produced:
/// 1. `threshold_db` non-finite (`NaN`, `±inf`) or outside
///    `-90..=0`:
///    `Err("threshold_db must be finite and in -90..=0, got {threshold_db}")`.
/// 2. `min_duration_sec` non-finite or `<= 0`:
///    `Err("min_duration_sec must be finite and > 0, got {min_duration_sec}")`.
pub fn build_silence_detect_args(
    input: &str,
    threshold_db: f64,
    min_duration_sec: f64,
) -> Result<Vec<String>, String> {
    if !threshold_db.is_finite() || !(-90.0..=0.0).contains(&threshold_db) {
        return Err(format!(
            "threshold_db must be finite and in -90..=0, got {threshold_db}"
        ));
    }
    if !min_duration_sec.is_finite() || min_duration_sec <= 0.0 {
        return Err(format!(
            "min_duration_sec must be finite and > 0, got {min_duration_sec}"
        ));
    }
    let mut args: Vec<String> = ["-hide_banner", "-protocol_whitelist", "file"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    args.extend([
        "-i".to_string(),
        input.to_string(),
        "-af".to_string(),
        format!(
            "silencedetect=noise={}dB:d={}",
            crate::audio_probe::fmt_f64(threshold_db),
            crate::audio_probe::fmt_f64(min_duration_sec)
        ),
        "-f".to_string(),
        "null".to_string(),
        "-".to_string(),
    ]);
    Ok(args)
}

/// Parse ffmpeg `silencedetect` reports out of captured stderr text
/// into `(silence_start, silence_end)` pairs in seconds, in order.
///
/// Each report line carries a `silence_start: <secs>` or
/// `silence_end: <secs>` marker (real ffmpeg prefixes it, e.g.
/// `[silencedetect @ 0x...] silence_start: 1.250000`, and end lines
/// append `| silence_duration: <secs>`). Lines without either marker
/// are ignored, as are markers whose number does not parse as a
/// finite `f64` (malformed numbers are skipped, never paired, and
/// do not consume a pending start/end). A valid end pairs with the
/// pending valid start; a valid end with no pending start is
/// ignored, a second valid start replaces an unpaired pending
/// start, and an incomplete trailing start at end of text is
/// dropped. Pure text parsing: no spawn.
pub fn parse_silence_detect_stderr(text: &str) -> Vec<(f64, f64)> {
    fn marked_value(line: &str, marker: &str) -> Option<f64> {
        let rest = line.split_once(marker)?.1;
        let token = rest.split_whitespace().next()?;
        let value: f64 = token.parse().ok()?;
        value.is_finite().then_some(value)
    }
    let mut pairs = Vec::new();
    let mut pending_start: Option<f64> = None;
    for line in text.lines() {
        if let Some(start) = marked_value(line, "silence_start:") {
            pending_start = Some(start);
        } else if let Some(end) = marked_value(line, "silence_end:") {
            if let Some(start) = pending_start.take() {
                pairs.push((start, end));
            }
        }
    }
    pairs
}

// --- Peaks decode builder (T1893) ----------------------------------------
// Pure argv construction feeding waveform-peaks extraction: mono raw
// s16le on stdout, which a caller captures and decodes as 2-byte
// little-endian samples. No spawn here (the timed waveform decode
// spawn lives in native `waveform.rs`, T1529, whose same-named builder
// produces a stereo WAV *file* instead -- a different shape in a
// different crate). [`peaks_sample_count`] is the companion estimate
// of how many samples that decode yields for a known duration.

/// ffmpeg argv decoding `input` to mono raw little-endian s16 PCM on
/// stdout at `sample_rate`:
///
/// `-hide_banner -protocol_whitelist file -i <input> -vn -ac 1
/// -ar <sample_rate> -f s16le -`
///
/// Exact order, mirroring [`build_audio_wav_args`]: only
/// `-hide_banner` heads the argv (the decode head's `-loglevel error
/// -nostdin -noautorotate` are not repeated here), and
/// `-protocol_whitelist file` immediately precedes `-i`, narrowed to
/// local files. `-vn` drops video, `-ac 1` downmixes to mono,
/// `-ar <sample_rate>` resamples to `sample_rate`, and `-f s16le -`
/// emits headerless raw s16le to stdout (`-` is the final argv
/// element): 2 bytes per mono sample, little-endian. No `-c:a` is
/// emitted -- the `s16le` muxer itself selects the `pcm_s16le`
/// encoder. Pure argv construction: no spawn and no output file.
///
/// Bounds chosen: `8000..=192000` is deliberately the same range
/// [`build_audio_wav_args`] already enforces in this file, rather than
/// a new peaks-specific range, so a rate accepted here is accepted by
/// the WAV builders and vice versa. It spans the standard rates
/// waveform peaks are ever decoded at (8 kHz telephony speech up to
/// 192 kHz hi-res audio) while rejecting `0` and implausible rates
/// that almost always mean a caller bug. Out-of-range rates are
/// rejected rather than clamped (following [`build_audio_wav_args`]):
/// clamping would silently decode at a rate the caller never asked
/// for and desynchronise [`peaks_sample_count`].
///
/// # Errors
/// `Err` naming the offending parameter when `sample_rate` is outside
/// `8000..=192000`:
/// `Err("sample_rate must be in 8000..=192000, got {sample_rate}")`.
/// No argv is produced in that case.
pub fn build_peaks_decode_args(input: &str, sample_rate: u32) -> Result<Vec<String>, String> {
    if !(8000..=192000).contains(&sample_rate) {
        return Err(format!(
            "sample_rate must be in 8000..=192000, got {sample_rate}"
        ));
    }
    let mut args: Vec<String> = ["-hide_banner", "-protocol_whitelist", "file"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    args.extend([
        "-i".to_string(),
        input.to_string(),
        "-vn".to_string(),
        "-ac".to_string(),
        "1".to_string(),
        "-ar".to_string(),
        sample_rate.to_string(),
        "-f".to_string(),
        "s16le".to_string(),
        "-".to_string(),
    ]);
    Ok(args)
}

/// Expected mono sample count of a [`build_peaks_decode_args`] decode
/// of `duration_sec` seconds at `sample_rate`:
/// `round(duration_sec * sample_rate)`, rounding to the nearest
/// integer with ties away from zero (Rust `f64::round`; valid inputs
/// are non-negative, so a `.5` product rounds up). This is an
/// estimate only: probed container durations are themselves rounded,
/// so a real decode may yield a few samples more or fewer. Callers
/// sizing a capture buffer from it should not treat it as exact.
///
/// Checked: returns `0` for every invalid input -- `duration_sec`
/// negative or non-finite (`NaN`, `±inf`), `sample_rate` outside the
/// same `8000..=192000` range [`build_peaks_decode_args`] accepts (a
/// decode that builder would refuse has no sample count), a
/// non-finite product, or a rounded product that would not fit in
/// `u64` (`>= 2^64`). Overflow yields `0` rather than saturating,
/// wrapping, or panicking, so `0` reads uniformly as
/// "unknown / no samples"; note a valid but tiny duration can also
/// round to `0`, and callers that must distinguish the two cases
/// have to validate the inputs themselves.
pub fn peaks_sample_count(duration_sec: f64, sample_rate: u32) -> u64 {
    if !duration_sec.is_finite()
        || duration_sec < 0.0
        || !(8000..=192000).contains(&sample_rate)
    {
        return 0;
    }
    let product = duration_sec * f64::from(sample_rate);
    if !product.is_finite() {
        return 0;
    }
    let rounded = product.round();
    // 2^64: the first f64 value that does not fit in a u64. (`as u64`
    // would saturate there instead of failing, hence the checked
    // comparison before the cast.)
    if rounded < 0.0 || rounded >= 18446744073709551616.0 {
        0
    } else {
        rounded as u64
    }
}

// --- Loudnorm first-pass measure builder (T2010) -----------------------
// Pure delegation wrapper for the first pass of the two-pass loudnorm
// flow: the argv is built solely by
// `crate::audio_probe::build_loudnorm_measure_args` (the single source
// for the measure shape, alongside that module's measure/apply
// runners), so this spelling cannot drift from it. No spawn here.

/// ffmpeg argv for the first pass of the two-pass loudnorm flow:
/// measure `input` and print the JSON loudnorm summary (parsed by
/// `crate::audio_probe::parse_loudnorm_json` from captured stderr)
/// without writing any real output:
///
/// `-hide_banner -protocol_whitelist file -i <input>
/// -af loudnorm=print_format=json -f null -`
///
/// Exact order mirrors
/// `crate::audio_probe::build_loudnorm_measure_args` verbatim: only
/// `-hide_banner` heads the argv, and `-protocol_whitelist file`
/// immediately precedes `-i`, narrowed to local files. `-af
/// loudnorm=print_format=json` runs the measurement filter, and
/// `-f null -` sends the decoded output to the null muxer at stdout
/// purely so ffmpeg runs the filter to completion. Pure argv
/// construction: no spawn and no output file.
///
/// This is a pure delegation wrapper: it calls
/// `crate::audio_probe::build_loudnorm_measure_args(input)` and
/// returns that argv unchanged, so the single source for the measure
/// argv stays `audio_probe` and any change there is reflected here
/// automatically.
pub fn build_loudnorm_measure_args(input: &str) -> Vec<String> {
    crate::audio_probe::build_loudnorm_measure_args(input)
}

// --- Loudnorm second-pass builder (T1940) ------------------------------
// Pure argv construction for the second pass of the two-pass loudnorm
// flow, mirroring the apply pass in `crate::audio_probe` (whose measure
// and apply *runners* live there): this crate's scalar-parameter
// spelling of `audio_probe::build_loudnorm_apply_args`, with the
// integrated-loudness target taken from the caller instead of
// hard-coded. No spawn here: running ffmpeg (measured or timed) stays
// with the `audio_probe` runners.

/// ffmpeg argv applying a measured loudnorm normalization to `input`,
/// writing `output`:
/// `-hide_banner -protocol_whitelist file -i <input>
/// -af loudnorm=I=<target_i>:TP=-1.5:LRA=11:measured_I=<measured_i>
/// :measured_TP=<measured_tp>:measured_LRA=<measured_lra>
/// :measured_thresh=<measured_thresh>:offset=<target_i - measured_i>
/// :linear=true <output>`
///
/// Exact order and filter shape mirror
/// `crate::audio_probe::build_loudnorm_apply_args` /
/// `crate::audio_probe::loudnorm_apply_filter` verbatim -- only
/// `-hide_banner` heads the argv, `-protocol_whitelist file`
/// immediately precedes `-i` (the T858 local-file pattern), there is
/// no `-y` and no output mux/format flag, so the caller picks the
/// container by the `output` suffix, and `output` is the final argv
/// element -- with two adaptations forced by this builder's scalar
/// signature: `I=` is `target_i` where the `audio_probe` builder
/// hard-codes its `I=-16` (the `TP=-1.5:LRA=11` targets and
/// `linear=true` are copied unchanged), and `offset=` is derived as
/// `target_i - measured_i` where the `audio_probe` builder replays
/// the first pass's measured `target_offset` -- this signature carries
/// no separately measured offset, so the gain that takes `measured_i`
/// to `target_i` is computed here. At `target_i == -16` with a
/// `target_offset` equal to that derived value the argv is
/// byte-identical to `crate::audio_probe::build_loudnorm_apply_args`.
/// Every number (including the derived offset) is rendered by
/// `crate::audio_probe::fmt_f64` (`{:.4}` with trailing zeros
/// trimmed), exactly as the `audio_probe` filter renders its numbers.
/// Pure argv construction: no spawn and no `-y` (the caller owns any
/// existing-file handling).
///
/// # Errors
/// Checked in signature order, first failure wins, no argv produced:
/// each of `measured_i`, `measured_tp`, `measured_lra`,
/// `measured_thresh` and `target_i` non-finite (`NaN`, `±inf`) yields
/// `Err("{field} must be finite, got {value}")` naming that field. A
/// derived `offset` that is non-finite (finite extremes of opposite
/// signs) likewise yields `Err("offset must be finite, got {offset}")`
/// rather than an unrenderable filter string. No range policy beyond
/// finiteness is imposed: beyond the measured values themselves, any
/// loudness-range judgment stays ffmpeg's, as in the `audio_probe`
/// builder.
pub fn build_loudnorm_apply_args(
    input: &str,
    output: &str,
    measured_i: f64,
    measured_tp: f64,
    measured_lra: f64,
    measured_thresh: f64,
    target_i: f64,
) -> Result<Vec<String>, String> {
    if !measured_i.is_finite() {
        return Err(format!("measured_i must be finite, got {measured_i}"));
    }
    if !measured_tp.is_finite() {
        return Err(format!("measured_tp must be finite, got {measured_tp}"));
    }
    if !measured_lra.is_finite() {
        return Err(format!("measured_lra must be finite, got {measured_lra}"));
    }
    if !measured_thresh.is_finite() {
        return Err(format!(
            "measured_thresh must be finite, got {measured_thresh}"
        ));
    }
    if !target_i.is_finite() {
        return Err(format!("target_i must be finite, got {target_i}"));
    }
    let offset = target_i - measured_i;
    if !offset.is_finite() {
        return Err(format!("offset must be finite, got {offset}"));
    }
    let filter = format!(
        "loudnorm=I={}:TP=-1.5:LRA=11:measured_I={}:measured_TP={}:measured_LRA={}:measured_thresh={}:offset={}:linear=true",
        crate::audio_probe::fmt_f64(target_i),
        crate::audio_probe::fmt_f64(measured_i),
        crate::audio_probe::fmt_f64(measured_tp),
        crate::audio_probe::fmt_f64(measured_lra),
        crate::audio_probe::fmt_f64(measured_thresh),
        crate::audio_probe::fmt_f64(offset),
    );
    Ok(vec![
        "-hide_banner".to_string(),
        "-protocol_whitelist".to_string(),
        "file".to_string(),
        "-i".to_string(),
        input.to_string(),
        "-af".to_string(),
        filter,
        output.to_string(),
    ])
}

/// Whole-input whisper WAV extraction, run as a subprocess: decode
/// `input` to the 16 kHz mono WAV at `output` using `ffmpeg`.
///
/// The argv comes verbatim from [`build_whisper_wav_args`] (its exact
/// shape is pinned by the builder tests), converted from `Vec<String>`
/// to `OsString` / `OsStr` arguments and passed to
/// `Command::new(ffmpeg)`, so paths with spaces need no quoting here.
/// `ffmpeg` is checked with `ffmpeg.exists()` before anything else, so
/// a missing binary deterministically yields
/// `Err("ffmpeg not found: {path}")` instead of a platform spawn-error
/// string; callers must therefore pass a path that exists (a bare
/// `"ffmpeg"` resolved only via `PATH` fails this check). The builders
/// take `&str`, so a non-UTF-8 `input` / `output` path is an `Err`
/// before any spawn rather than a lossy conversion. Output is captured
/// via `Command::output`; a spawn failure maps to
/// `Err("failed to run ffmpeg at ...")` and a nonzero exit to an error
/// carrying the last 500 bytes of stderr via
/// [`crate::ffmpeg::stderr_tail`] (empty stderr keeps the exit status
/// in the message). A zero exit is only `Ok(())` when `output` now
/// exists as a non-empty file: a missing, empty, or non-file output is
/// an `Err` naming the path. No path through this function panics.
/// Unbounded; prefer the timed variant
/// [`decode_whisper_wav_with_timeout`] (RUNNER-TIMEOUT-POLICY T1612
/// §8 P0-2).
pub fn decode_whisper_wav(ffmpeg: &Path, input: &Path, output: &Path) -> Result<(), String> {
    if !ffmpeg.exists() {
        return Err(format!("ffmpeg not found: {}", ffmpeg.display()));
    }
    let input_str = input
        .to_str()
        .ok_or_else(|| format!("input path is not valid UTF-8: {}", input.display()))?;
    let output_str = output
        .to_str()
        .ok_or_else(|| format!("output path is not valid UTF-8: {}", output.display()))?;
    let args = build_whisper_wav_args(input_str, output_str);
    run_decode_whisper_wav(ffmpeg, output, args)
}

/// Ranged whisper WAV extraction, run as a subprocess: decode
/// `[start_sec, start_sec + duration_sec)` of `input` (to end of input
/// when `duration_sec == 0`) to `output`, as in [`decode_whisper_wav`]
/// but with the argv from [`build_whisper_wav_args_for_range`].
///
/// Builder errors are propagated first: when both paths are UTF-8 (the
/// only case the builder can be consulted) an invalid range yields the
/// builder's `Err` before the ffmpeg exists-check or any spawn. A
/// non-UTF-8 path cannot reach the builder, so those cases mirror
/// [`decode_whisper_wav`]'s ordering instead (exists-check, then the
/// UTF-8 rejection naming the first offending path). Spawn, nonzero
/// exit, and missing/empty output handling are [`decode_whisper_wav`]'s.
/// Unbounded; prefer [`decode_whisper_wav_range_with_timeout`]
/// (RUNNER-TIMEOUT-POLICY T1612 §8 P0-2).
pub fn decode_whisper_wav_range(
    ffmpeg: &Path,
    input: &Path,
    output: &Path,
    start_sec: f64,
    duration_sec: f64,
) -> Result<(), String> {
    if let (Some(input_str), Some(output_str)) = (input.to_str(), output.to_str()) {
        let args =
            build_whisper_wav_args_for_range(input_str, output_str, start_sec, duration_sec)?;
        return run_decode_whisper_wav(ffmpeg, output, args);
    }
    if !ffmpeg.exists() {
        return Err(format!("ffmpeg not found: {}", ffmpeg.display()));
    }
    if input.to_str().is_none() {
        return Err(format!(
            "input path is not valid UTF-8: {}",
            input.display()
        ));
    }
    Err(format!(
        "output path is not valid UTF-8: {}",
        output.display()
    ))
}

/// Shared spawn/output-check core of [`decode_whisper_wav`] and
/// [`decode_whisper_wav_range`], given the builder argv: exists-check,
/// capture `Command::output`, map spawn/nonzero failures as documented
/// on [`decode_whisper_wav`], and require `output` to exist as a
/// non-empty file on a zero exit.
fn run_decode_whisper_wav(ffmpeg: &Path, output: &Path, args: Vec<String>) -> Result<(), String> {
    if !ffmpeg.exists() {
        return Err(format!("ffmpeg not found: {}", ffmpeg.display()));
    }
    let os_args: Vec<OsString> = args.into_iter().map(OsString::from).collect();
    let spawned = Command::new(ffmpeg)
        .args(os_args.iter().map(|a| a.as_os_str()))
        .output()
        .map_err(|e| format!("failed to run ffmpeg at {}: {e}", ffmpeg.display()))?;
    let stderr = String::from_utf8_lossy(&spawned.stderr).into_owned();
    if !spawned.status.success() {
        let tail = crate::ffmpeg::stderr_tail(&stderr, 500);
        return Err(if tail.is_empty() {
            format!("ffmpeg whisper wav decode failed with {}", spawned.status)
        } else {
            format!(
                "ffmpeg whisper wav decode failed with {}: {tail}",
                spawned.status
            )
        });
    }
    match std::fs::metadata(output) {
        Ok(meta) if meta.is_file() && meta.len() > 0 => Ok(()),
        Ok(meta) if meta.is_file() => Err(format!(
            "ffmpeg whisper wav decode produced empty output: {}",
            output.display()
        )),
        Ok(_) => Err(format!(
            "ffmpeg whisper wav decode output is not a file: {}",
            output.display()
        )),
        Err(e) => Err(format!(
            "ffmpeg whisper wav decode did not produce output {}: {e}",
            output.display()
        )),
    }
}

// --- Timed whisper-WAV decode runners (RUNNER-TIMEOUT-POLICY T1612
// §5/§6/§8 P0-2) -------------------------------------------------------
// Additive counterparts of the two unbounded runners above (T1514
// precedent in `crate::probe::run_ffprobe_json_with_timeout`): same
// argv builders, validation order, spawn/nonzero/output-check error
// shapes. For the whole-input runner the order is exists-check, then
// UTF-8 (input, then output), then the zero-timeout check, all before
// any spawn; the range runner keeps its existing order (builder
// error first when both paths are UTF-8, otherwise exists-check then
// UTF-8) with the zero check in the shared core after its
// exists-check. A missing binary therefore reports not-found even
// with a zero timeout, and a zero timeout reports the §6 timeout
// string even when the program (a directory in tests) could not be
// spawned. The WAV is written to the argv output file, so stdout is
// nulled; stderr is captured to its trailing 64 KiB tail (§4.4) and
// drained by the shared helper, so a polling parent can never
// deadlock on an undrained pipe. The deadline, kill+reap and
// before-spawn zero check all live in
// `crate::ffmpeg::run_command_timed`. On timeout the child is
// killed and reaped and the call returns before the output-file
// check, so a killed decode's partial WAV never passes (§3.5.3).
// These runners are tokenless in v1 (§7): no cancel variant.
// Production callers compute the budget with
// [`whisper_decode_timeout`], widened only by
// `crate::ffmpeg::effective_timeout` /
// `crate::ffmpeg::runner_timeout_override` (§3.4).

/// Whisper-decode budget base (§5): `30 s + 2 s per media-minute`.
/// Canonical value: `crate::ffmpeg::DECODE_BASE_TIMEOUT` (§4.3).
pub const DECODE_BASE_TIMEOUT: Duration = crate::ffmpeg::DECODE_BASE_TIMEOUT;

/// Whisper-decode budget rate (§5): 2 s per media-minute
/// (30× realtime floor; see [`whisper_decode_timeout`]).
pub const DECODE_PER_MEDIA_MINUTE: Duration = crate::ffmpeg::DECODE_PER_MEDIA_MINUTE;

/// Whisper-decode budget cap (§5): unknown duration or very long media.
pub const DECODE_TIMEOUT_CAP: Duration = crate::ffmpeg::DECODE_TIMEOUT_CAP;

/// §5 whisper-decode budget for a known media duration: `30 s +
/// 2 s/min` clamped to `[30 s, 1800 s]` via the §3.2 scaled formula
/// (`crate::ffmpeg::scaled_timeout`); `None` / non-finite /
/// `<= 0` yields the 1800 s cap. Worked example (§5): a 3 h podcast
/// budgets 390 s. For the range runner the caller passes its
/// `duration_sec` when `> 0` (exact, intrinsic) and `None` when it is
/// `0` ("to end of input", §3.3).
pub fn whisper_decode_timeout(media_duration_secs: Option<f64>) -> Duration {
    crate::ffmpeg::scaled_timeout(
        DECODE_BASE_TIMEOUT,
        DECODE_PER_MEDIA_MINUTE,
        media_duration_secs,
        DECODE_TIMEOUT_CAP,
    )
}

/// Format a [`crate::ffmpeg::TimedRunError`] into this runner's
/// existing string shapes (§6): spawn and wait both map to
/// `failed to run ffmpeg at ...` (the untimed runner's single
/// `.output()` error string), timeout to the caller's normative §6
/// message. Cancel is unreachable (these runners take no token in
/// v1, §7) and maps to a plain cancelled string defensively.
fn decode_timed_failure_string(
    failure: crate::ffmpeg::TimedRunError,
    ffmpeg: &Path,
    timeout_message: String,
) -> String {
    use crate::ffmpeg::TimedRunError;
    match failure {
        TimedRunError::SpawnFailed(msg) | TimedRunError::WaitFailed(msg) => {
            format!("failed to run ffmpeg at {}: {msg}", ffmpeg.display())
        }
        TimedRunError::Timeout(_) => timeout_message,
        TimedRunError::Cancelled => "ffmpeg whisper wav decode cancelled".to_string(),
    }
}

/// Timed counterpart of [`decode_whisper_wav`] (§8 P0-2): identical
/// validation order (exists, then UTF-8), argv, nonzero-exit shapes
/// and non-empty-output requirement, but the child is killed at
/// `timeout`. A timeout (including a zero timeout, which fails
/// before spawn) yields
/// `Err("ffmpeg whisper wav decode timed out after {timeout:?}: {input}")`
/// (§6 normative string).
pub fn decode_whisper_wav_with_timeout(
    ffmpeg: &Path,
    input: &Path,
    output: &Path,
    timeout: Duration,
) -> Result<(), String> {
    if !ffmpeg.exists() {
        return Err(format!("ffmpeg not found: {}", ffmpeg.display()));
    }
    let input_str = input
        .to_str()
        .ok_or_else(|| format!("input path is not valid UTF-8: {}", input.display()))?;
    let output_str = output
        .to_str()
        .ok_or_else(|| format!("output path is not valid UTF-8: {}", output.display()))?;
    let args = build_whisper_wav_args(input_str, output_str);
    run_decode_whisper_wav_with_timeout(ffmpeg, input, output, args, timeout)
}

/// Alias of [`decode_whisper_wav_with_timeout`] under the `_timed` name.
pub fn decode_whisper_wav_timed(
    ffmpeg: &Path,
    input: &Path,
    output: &Path,
    timeout: Duration,
) -> Result<(), String> {
    decode_whisper_wav_with_timeout(ffmpeg, input, output, timeout)
}

/// Timed counterpart of [`decode_whisper_wav_range`] (§8 P0-2):
/// identical ordering to the untimed runner (builder errors first
/// when both paths are UTF-8, otherwise exists-check then UTF-8
/// rejection) and identical spawn/nonzero/output handling apart from
/// the deadline. The §6 timeout string is the same as the
/// whole-input runner's:
/// `Err("ffmpeg whisper wav decode timed out after {timeout:?}: {input}")`.
pub fn decode_whisper_wav_range_with_timeout(
    ffmpeg: &Path,
    input: &Path,
    output: &Path,
    start_sec: f64,
    duration_sec: f64,
    timeout: Duration,
) -> Result<(), String> {
    if let (Some(input_str), Some(output_str)) = (input.to_str(), output.to_str()) {
        let args =
            build_whisper_wav_args_for_range(input_str, output_str, start_sec, duration_sec)?;
        return run_decode_whisper_wav_with_timeout(ffmpeg, input, output, args, timeout);
    }
    if !ffmpeg.exists() {
        return Err(format!("ffmpeg not found: {}", ffmpeg.display()));
    }
    if input.to_str().is_none() {
        return Err(format!(
            "input path is not valid UTF-8: {}",
            input.display()
        ));
    }
    Err(format!(
        "output path is not valid UTF-8: {}",
        output.display()
    ))
}

/// Alias of [`decode_whisper_wav_range_with_timeout`] under `_timed`.
pub fn decode_whisper_wav_range_timed(
    ffmpeg: &Path,
    input: &Path,
    output: &Path,
    start_sec: f64,
    duration_sec: f64,
    timeout: Duration,
) -> Result<(), String> {
    decode_whisper_wav_range_with_timeout(
        ffmpeg,
        input,
        output,
        start_sec,
        duration_sec,
        timeout,
    )
}

/// Shared timed spawn/output-check core of
/// [`decode_whisper_wav_with_timeout`] and
/// [`decode_whisper_wav_range_with_timeout`], given the builder argv:
/// exists-check, then the helper's zero-timeout check and captured
/// spawn with deadline (§4.4: stdout null, stderr capture tail),
/// then the untimed runner's nonzero-exit and non-empty-output
/// handling. `input` is named only in the §6 timeout string.
fn run_decode_whisper_wav_with_timeout(
    ffmpeg: &Path,
    input: &Path,
    output: &Path,
    args: Vec<String>,
    timeout: Duration,
) -> Result<(), String> {
    if !ffmpeg.exists() {
        return Err(format!("ffmpeg not found: {}", ffmpeg.display()));
    }
    let os_args: Vec<OsString> = args.into_iter().map(OsString::from).collect();
    let opts = crate::ffmpeg::TimedRunOpts::new(timeout).with_sinks(
        crate::ffmpeg::CaptureSink::Null,
        crate::ffmpeg::CaptureSink::Capture,
    );
    let waited = crate::ffmpeg::run_command_timed(ffmpeg.as_os_str(), &os_args, &opts).map_err(
        |failure| {
            decode_timed_failure_string(
                failure,
                ffmpeg,
                format!(
                    "ffmpeg whisper wav decode timed out after {timeout:?}: {}",
                    input.display()
                ),
            )
        },
    )?;
    let stderr = String::from_utf8_lossy(&waited.stderr_tail).into_owned();
    if !waited.status.success() {
        let tail = crate::ffmpeg::stderr_tail(&stderr, 500);
        return Err(if tail.is_empty() {
            format!("ffmpeg whisper wav decode failed with {}", waited.status)
        } else {
            format!(
                "ffmpeg whisper wav decode failed with {}: {tail}",
                waited.status
            )
        });
    }
    match std::fs::metadata(output) {
        Ok(meta) if meta.is_file() && meta.len() > 0 => Ok(()),
        Ok(meta) if meta.is_file() => Err(format!(
            "ffmpeg whisper wav decode produced empty output: {}",
            output.display()
        )),
        Ok(_) => Err(format!(
            "ffmpeg whisper wav decode output is not a file: {}",
            output.display()
        )),
        Err(e) => Err(format!(
            "ffmpeg whisper wav decode did not produce output {}: {e}",
            output.display()
        )),
    }
}

// ---------------------------------------------------------------------------
// Tests (pure builders/helpers plus the runners' deterministic offline
// error paths; no real ffmpeg binary or media file is needed). Ported
// from media_ops.rs: `decode_args_mirror_build_decode_args_one_shot` and
// the `rotation_filters` assertions of `frame_index_and_sizing_helpers`
// (the frame-index/sizing helpers themselves are caller-side derivations,
// not part of this builder, so they stay desktop-side this wave).
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn joined(args: &[String]) -> String {
        args.join(" ")
    }

    #[test]
    fn rotation_filters_turn_stored_frame_upright() {
        assert_eq!(rotation_filters(90), vec!["transpose=1"]);
        assert_eq!(rotation_filters(180), vec!["hflip", "vflip"]);
        assert_eq!(rotation_filters(270), vec!["transpose=2"]);
        assert!(rotation_filters(0).is_empty());
        assert!(rotation_filters(-90) == vec!["transpose=2"]);
        // Quarter-turn normalisation wraps past a full turn.
        assert!(rotation_filters(360).is_empty());
        assert_eq!(rotation_filters(450), vec!["transpose=1"]);
        assert_eq!(rotation_filters(-180), vec!["hflip", "vflip"]);
    }

    #[test]
    fn decode_args_mirror_build_decode_args_one_shot() {
        let args = build_decode_args(&DecodeSpec {
            src_path: "in.mov",
            start_frame: 48,
            frame_rate: 24.0,
            width: 1280,
            height: 720,
            rotation: 90,
            quality: "full",
            bit_depth: 8,
            matrix: "bt709",
        });
        let j = joined(&args);
        assert!(j.starts_with("-hide_banner -loglevel error -nostdin -noautorotate"), "{j}");
        assert!(j.contains("-ss 1.989583 -i in.mov -map 0:v:0 -an -sn -dn"), "{j}");
        assert!(j.contains("-vf transpose=1,scale=1280:720:flags=bicubic+accurate_rnd+full_chroma_int:in_color_matrix=bt709"), "{j}");
        assert!(j.contains("-pix_fmt rgba -fps_mode passthrough -frames:v 1 -f rawvideo -"), "{j}");

        let first = build_decode_args(&DecodeSpec {
            src_path: "in.mov",
            start_frame: 0,
            frame_rate: 24.0,
            width: 640,
            height: 360,
            rotation: 0,
            quality: "preview",
            bit_depth: 16,
            matrix: "bt601",
        });
        let j = joined(&first);
        assert!(!j.contains("-ss"), "{j}");
        assert!(j.contains("scale=640:360:flags=fast_bilinear:in_color_matrix=bt601"), "{j}");
        assert!(j.contains("-pix_fmt rgba64le"), "{j}");
    }

    #[test]
    fn whisper_wav_args_exact_argv() {
        let args = build_whisper_wav_args("in.mov", "whisper.wav");
        let expected: Vec<String> = [
            "-hide_banner",
            "-protocol_whitelist",
            "file",
            "-i",
            "in.mov",
            "-vn",
            "-ac",
            "1",
            "-ar",
            "16000",
            "-c:a",
            "pcm_s16le",
            "-f",
            "wav",
            "whisper.wav",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(args, expected);
        // Whitelist immediately precedes `-i`; output is last.
        let i = args.iter().position(|a| a == "-i").unwrap();
        assert_eq!(args[i - 2].as_str(), "-protocol_whitelist");
        assert_eq!(args[i - 1].as_str(), "file");
        assert_eq!(args.last().unwrap().as_str(), "whisper.wav");
    }

    #[test]
    fn audio_wav_args_exact_argv_stereo_48k() {
        let args = build_audio_wav_args("in.mov", "audio.wav", 2, 48000).unwrap();
        let expected: Vec<String> = [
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
            "audio.wav",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(args, expected);
        // Whitelist immediately precedes `-i`; output is last.
        let i = args.iter().position(|a| a == "-i").unwrap();
        assert_eq!(args[i - 2].as_str(), "-protocol_whitelist");
        assert_eq!(args[i - 1].as_str(), "file");
        assert_eq!(args.last().unwrap().as_str(), "audio.wav");
    }

    #[test]
    fn audio_wav_args_mono_16k_matches_whisper_builder() {
        // Delegate equivalence: (1, 16000) reproduces the whisper
        // builder's argv byte-for-byte, for any paths.
        assert_eq!(
            build_audio_wav_args("in.mov", "whisper.wav", 1, 16000).unwrap(),
            build_whisper_wav_args("in.mov", "whisper.wav")
        );
        assert_eq!(
            build_audio_wav_args("a b.mov", "c d.wav", 1, 16000).unwrap(),
            build_whisper_wav_args("a b.mov", "c d.wav")
        );
    }

    #[test]
    fn audio_wav_args_rejects_out_of_range_channels_and_sample_rate() {
        for (channels, sample_rate, expected_err) in [
            (0, 48000, "channels must be in 1..=8, got 0"),
            (9, 48000, "channels must be in 1..=8, got 9"),
            (
                u32::MAX,
                48000,
                "channels must be in 1..=8, got 4294967295",
            ),
            (2, 0, "sample_rate must be in 8000..=192000, got 0"),
            (2, 7999, "sample_rate must be in 8000..=192000, got 7999"),
            (
                2,
                192001,
                "sample_rate must be in 8000..=192000, got 192001",
            ),
            (
                2,
                u32::MAX,
                "sample_rate must be in 8000..=192000, got 4294967295",
            ),
            // Both invalid: `channels` is reported first.
            (0, 0, "channels must be in 1..=8, got 0"),
        ] {
            assert_eq!(
                build_audio_wav_args("in.mov", "audio.wav", channels, sample_rate),
                Err(expected_err.to_string()),
                "channels={channels} sample_rate={sample_rate}"
            );
        }
        // Inclusive boundaries are accepted.
        for (channels, sample_rate) in [(1, 8000), (1, 192000), (8, 8000), (8, 192000)] {
            let args =
                build_audio_wav_args("in.mov", "audio.wav", channels, sample_rate).unwrap();
            let j = joined(&args);
            assert!(
                j.contains(&format!("-ac {channels} -ar {sample_rate}")),
                "channels={channels} sample_rate={sample_rate}: {j}"
            );
            assert_eq!(args.last().unwrap().as_str(), "audio.wav");
        }
    }

    #[test]
    fn channel_count_table_exact() {
        for (layout, expected) in [
            ("mono", 1),
            ("stereo", 2),
            ("3.0", 3),
            ("4.0", 4),
            ("5.0", 5),
            ("5.1", 6),
            ("7.1", 8),
        ] {
            assert_eq!(channel_count(layout), Some(expected), "layout={layout}");
        }
        // Exact match only: no trimming, no case folding, and names
        // other crate parsers accept (`2.1`, `quad`, `5.1(side)`) or
        // the downmix-only `"any"` sentinel are all outside this table.
        for layout in [
            "",
            "any",
            "Stereo",
            "MONO",
            "2.1",
            "quad",
            "5.1(side)",
            "6.1",
            "7.0",
            "3 channels",
            "surround",
            " stereo",
            "stereo ",
        ] {
            assert_eq!(channel_count(layout), None, "layout={layout:?}");
        }
    }

    #[test]
    fn channel_remix_args_exact_argv_mono_and_51_to_stereo() {
        let args = build_channel_remix_args("in.mov", "out.wav", "mono", "stereo").unwrap();
        let expected: Vec<String> = [
            "-hide_banner",
            "-protocol_whitelist",
            "file",
            "-i",
            "in.mov",
            "-vn",
            "-ac",
            "2",
            "-channel_layout",
            "stereo",
            "-c:a",
            "pcm_s16le",
            "-f",
            "wav",
            "out.wav",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(args, expected);
        // No `channelmap` filter and no resampling: the remix is
        // `-ac`/`-channel_layout` only, sample rate preserved.
        assert!(!args.iter().any(|a| a == "-af"), "{args:?}");
        assert!(!args.iter().any(|a| a == "-ar"), "{args:?}");
        // Whitelist immediately precedes `-i`; output is last.
        let i = args.iter().position(|a| a == "-i").unwrap();
        assert_eq!(args[i - 2].as_str(), "-protocol_whitelist");
        assert_eq!(args[i - 1].as_str(), "file");
        assert_eq!(args.last().unwrap().as_str(), "out.wav");

        let args = build_channel_remix_args("movie51.mkv", "out.wav", "5.1", "stereo").unwrap();
        let expected: Vec<String> = [
            "-hide_banner",
            "-protocol_whitelist",
            "file",
            "-i",
            "movie51.mkv",
            "-vn",
            "-ac",
            "2",
            "-channel_layout",
            "stereo",
            "-c:a",
            "pcm_s16le",
            "-f",
            "wav",
            "out.wav",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(args, expected);
    }

    #[test]
    fn channel_remix_args_target_table_drives_ac_and_layout() {
        for (to_layout, channels) in [
            ("mono", 1),
            ("stereo", 2),
            ("3.0", 3),
            ("4.0", 4),
            ("5.0", 5),
            ("5.1", 6),
            ("7.1", 8),
        ] {
            // Pick a source distinct from the target so the
            // identical-layout rejection never fires.
            let from_layout = if to_layout == "stereo" { "mono" } else { "stereo" };
            let args =
                build_channel_remix_args("in.mov", "out.wav", from_layout, to_layout).unwrap();
            let j = joined(&args);
            assert!(
                j.contains(&format!("-ac {channels} -channel_layout {to_layout}")),
                "from={from_layout} to={to_layout}: {j}"
            );
            assert_eq!(args.last().unwrap().as_str(), "out.wav");
        }
    }

    #[test]
    fn channel_remix_args_rejects_unknown_layouts_naming_value() {
        // Unknown source is reported first ...
        assert_eq!(
            build_channel_remix_args("in.mov", "out.wav", "surround", "stereo"),
            Err("unknown channel layout: surround".to_string())
        );
        // ... then unknown target ...
        assert_eq!(
            build_channel_remix_args("in.mov", "out.wav", "mono", "bogus"),
            Err("unknown channel layout: bogus".to_string())
        );
        // ... so when both are unknown the source is named, even if
        // the two strings are identical (validation precedes the
        // identical-layout check).
        assert_eq!(
            build_channel_remix_args("in.mov", "out.wav", "bogus", "also-bogus"),
            Err("unknown channel layout: bogus".to_string())
        );
        assert_eq!(
            build_channel_remix_args("in.mov", "out.wav", "bogus", "bogus"),
            Err("unknown channel layout: bogus".to_string())
        );
        // `"any"` is the downmix-only sentinel: rejected here.
        assert_eq!(
            build_channel_remix_args("in.mov", "out.wav", "any", "stereo"),
            Err("unknown channel layout: any".to_string())
        );
        assert_eq!(
            build_channel_remix_args("in.mov", "out.wav", "", "stereo"),
            Err("unknown channel layout: ".to_string())
        );
        // Exact match: case, whitespace and `5.1(side)` variants fail.
        for (from_layout, to_layout, bad) in [
            ("Stereo", "stereo", "Stereo"),
            ("mono", "5.1(side)", "5.1(side)"),
            ("mono", " stereo", " stereo"),
            ("mono", "7.0", "7.0"),
        ] {
            assert_eq!(
                build_channel_remix_args("in.mov", "out.wav", from_layout, to_layout),
                Err(format!("unknown channel layout: {bad}")),
                "from={from_layout:?} to={to_layout:?}"
            );
        }
    }

    #[test]
    fn channel_remix_args_rejects_identical_layouts() {
        for layout in ["mono", "stereo", "3.0", "4.0", "5.0", "5.1", "7.1"] {
            assert_eq!(
                build_channel_remix_args("in.mov", "out.wav", layout, layout),
                Err("source and target layouts identical".to_string()),
                "layout={layout}"
            );
        }
    }

    #[test]
    fn downmix_args_exact_argv_matches_any_to_stereo_remix() {
        let args = build_downmix_args("movie51.mkv", "out.wav").unwrap();
        let expected: Vec<String> = [
            "-hide_banner",
            "-protocol_whitelist",
            "file",
            "-i",
            "movie51.mkv",
            "-vn",
            "-ac",
            "2",
            "-channel_layout",
            "stereo",
            "-c:a",
            "pcm_s16le",
            "-f",
            "wav",
            "out.wav",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(args, expected);
        // No source layout is assumed: the `"any"` -> stereo remix is
        // byte-identical to a known-source (`5.1`) -> stereo remix,
        // because ffmpeg remixes the layout it probes from the input.
        assert_eq!(
            args,
            build_channel_remix_args("movie51.mkv", "out.wav", "5.1", "stereo").unwrap()
        );
    }

    #[test]
    fn whisper_wav_args_for_range_exact_argv() {
        let args = build_whisper_wav_args_for_range("in.mov", "whisper.wav", 1.5, 2.5).unwrap();
        let expected: Vec<String> = [
            "-hide_banner",
            "-protocol_whitelist",
            "file",
            "-ss",
            "1.5",
            "-t",
            "2.5",
            "-i",
            "in.mov",
            "-vn",
            "-ac",
            "1",
            "-ar",
            "16000",
            "-c:a",
            "pcm_s16le",
            "-f",
            "wav",
            "whisper.wav",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(args, expected);
        // Whitelist precedes the `-ss`/`-t` input options, which precede `-i`.
        assert_eq!(args[1].as_str(), "-protocol_whitelist");
        assert_eq!(args[2].as_str(), "file");
        let ss = args.iter().position(|a| a == "-ss").unwrap();
        let i = args.iter().position(|a| a == "-i").unwrap();
        assert!(ss < i, "{args:?}");
        assert_eq!(args.last().unwrap().as_str(), "whisper.wav");
    }

    #[test]
    fn whisper_wav_args_for_range_zero_duration_omits_t() {
        // duration 0 = to end of input: `-ss` stays, `-t` is omitted.
        let args = build_whisper_wav_args_for_range("in.mov", "whisper.wav", 1.5, 0.0).unwrap();
        let j = joined(&args);
        assert!(j.contains("-protocol_whitelist file -ss 1.5 -i in.mov"), "{j}");
        assert!(!args.iter().any(|a| a == "-t"), "{j}");
        assert_eq!(args.last().unwrap().as_str(), "whisper.wav");

        // `-ss` is explicit even at 0, so range(0, 0) differs from the
        // plain builder only by that pair.
        let zero = build_whisper_wav_args_for_range("in.mov", "whisper.wav", 0.0, 0.0).unwrap();
        let j = joined(&zero);
        assert!(j.contains("-ss 0 -i in.mov"), "{j}");
        assert!(!zero.iter().any(|a| a == "-t"), "{j}");
    }

    #[test]
    fn whisper_wav_args_for_range_rejects_negative_and_nonfinite() {
        for (start, duration) in [
            (-1.0, 1.0),
            (f64::NAN, 1.0),
            (f64::INFINITY, 1.0),
            (f64::NEG_INFINITY, 1.0),
            (0.0, -0.5),
            (0.0, f64::NAN),
            (0.0, f64::INFINITY),
            (0.0, f64::NEG_INFINITY),
        ] {
            assert!(
                build_whisper_wav_args_for_range("in.mov", "whisper.wav", start, duration)
                    .is_err(),
                "start={start} duration={duration}"
            );
        }
        assert_eq!(
            build_whisper_wav_args_for_range("in.mov", "whisper.wav", -1.0, 1.0),
            Err("start_sec must be finite and >= 0, got -1".to_string())
        );
        assert_eq!(
            build_whisper_wav_args_for_range("in.mov", "whisper.wav", 0.0, f64::INFINITY),
            Err("duration_sec must be finite and >= 0, got inf".to_string())
        );
        // -0.0 is neither negative nor > 0: accepted, renders as `0`, no `-t`.
        let neg_zero =
            build_whisper_wav_args_for_range("in.mov", "whisper.wav", -0.0, -0.0).unwrap();
        assert!(joined(&neg_zero).contains("-ss 0 -i in.mov"), "{neg_zero:?}");
    }

    #[test]
    fn thumbnail_extract_args_exact_argv_png_fast_seek() {
        let args = build_thumbnail_extract_args("in.mov", "thumb.png", 1.5, 320).unwrap();
        let expected: Vec<String> = [
            "-hide_banner",
            "-protocol_whitelist",
            "file",
            "-ss",
            "1.5",
            "-i",
            "in.mov",
            "-frames:v",
            "1",
            "-vf",
            "scale=320:-2",
            "thumb.png",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(args, expected);
        // Fast seek: the whitelist precedes `-ss`, and `-ss` precedes
        // `-i`; `-f`/`-q:v` are omitted (the `.png` suffix makes
        // ffmpeg infer the image2 muxer and png encoder); output last.
        let ss = args.iter().position(|a| a == "-ss").unwrap();
        let i = args.iter().position(|a| a == "-i").unwrap();
        assert!(ss < i, "{args:?}");
        assert_eq!(args[1].as_str(), "-protocol_whitelist");
        assert_eq!(args[2].as_str(), "file");
        assert!(!args.iter().any(|a| a == "-f"), "{args:?}");
        assert!(!args.iter().any(|a| a == "-q:v"), "{args:?}");
        assert_eq!(args.last().unwrap().as_str(), "thumb.png");
    }

    #[test]
    fn thumbnail_extract_args_exact_argv_jpg_and_jpeg() {
        let args = build_thumbnail_extract_args("in.mov", "thumb.jpg", 2.5, 640).unwrap();
        let expected: Vec<String> = [
            "-hide_banner",
            "-protocol_whitelist",
            "file",
            "-ss",
            "2.5",
            "-i",
            "in.mov",
            "-frames:v",
            "1",
            "-vf",
            "scale=640:-2",
            "thumb.jpg",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(args, expected);
        // `.jpeg` takes the same argv shape (once more, the suffix
        // alone selects the mjpeg encoder), as do upper-case suffixes,
        // which ffmpeg's extension matching accepts. `0.0` renders as
        // `0` under the millisecond-trimmed formatting.
        for output in ["thumb.jpeg", "thumb.JPG", "thumb.PNG"] {
            let args = build_thumbnail_extract_args("in.mov", output, 0.0, 16).unwrap();
            let j = joined(&args);
            assert!(j.contains("-ss 0 -i in.mov"), "output={output}: {j}");
            assert!(j.contains("-vf scale=16:-2"), "output={output}: {j}");
            assert!(!args.iter().any(|a| a == "-f"), "output={output}: {args:?}");
            assert_eq!(args.last().unwrap().as_str(), output);
        }
    }

    #[test]
    fn thumbnail_extract_args_rejects_invalid_at_sec() {
        for (at_sec, expected_err) in [
            (-1.0, "at_sec must be finite and >= 0, got -1"),
            (f64::NAN, "at_sec must be finite and >= 0, got NaN"),
            (f64::INFINITY, "at_sec must be finite and >= 0, got inf"),
            (
                f64::NEG_INFINITY,
                "at_sec must be finite and >= 0, got -inf",
            ),
        ] {
            assert_eq!(
                build_thumbnail_extract_args("in.mov", "thumb.png", at_sec, 320),
                Err(expected_err.to_string()),
                "at_sec={at_sec}"
            );
        }
        // -0.0 is neither negative nor > 0: accepted, renders as `0`.
        let neg_zero = build_thumbnail_extract_args("in.mov", "thumb.png", -0.0, 320).unwrap();
        assert!(joined(&neg_zero).contains("-ss 0 -i in.mov"), "{neg_zero:?}");
    }

    #[test]
    fn thumbnail_extract_args_rejects_out_of_range_width() {
        // Rejected, not clamped: see the builder docs.
        for (width, expected_err) in [
            (0, "width must be in 16..=1920, got 0"),
            (15, "width must be in 16..=1920, got 15"),
            (1921, "width must be in 16..=1920, got 1921"),
            (u32::MAX, "width must be in 16..=1920, got 4294967295"),
        ] {
            assert_eq!(
                build_thumbnail_extract_args("in.mov", "thumb.png", 1.5, width),
                Err(expected_err.to_string()),
                "width={width}"
            );
        }
        // Inclusive boundaries are accepted.
        for width in [16, 1920] {
            let args = build_thumbnail_extract_args("in.mov", "thumb.png", 1.5, width).unwrap();
            let j = joined(&args);
            assert!(j.contains(&format!("-vf scale={width}:-2")), "width={width}: {j}");
            assert_eq!(args.last().unwrap().as_str(), "thumb.png");
        }
    }

    #[test]
    fn thumbnail_extract_args_rejects_bad_output_extension() {
        for output in ["thumb.gif", "thumb", "thumb.png.bak", "thumb.webp"] {
            assert_eq!(
                build_thumbnail_extract_args("in.mov", output, 1.5, 320),
                Err(format!(
                    "output extension must be .png, .jpg, or .jpeg, got {output}"
                )),
                "output={output}"
            );
        }
        // Validation order is at_sec, then width, then extension:
        // the first failure wins when several parameters are invalid.
        assert_eq!(
            build_thumbnail_extract_args("in.mov", "thumb.gif", -1.0, 0),
            Err("at_sec must be finite and >= 0, got -1".to_string())
        );
        assert_eq!(
            build_thumbnail_extract_args("in.mov", "thumb.gif", 1.5, 0),
            Err("width must be in 16..=1920, got 0".to_string())
        );
    }

    #[test]
    fn silence_detect_args_exact_argv() {
        let args = build_silence_detect_args("in.mov", -50.0, 0.5).unwrap();
        let expected: Vec<String> = [
            "-hide_banner",
            "-protocol_whitelist",
            "file",
            "-i",
            "in.mov",
            "-af",
            "silencedetect=noise=-50dB:d=0.5",
            "-f",
            "null",
            "-",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(args, expected);
        // Whitelist immediately precedes `-i`; the null destination
        // is last (analysis output goes to stderr, parsed caller-side).
        let i = args.iter().position(|a| a == "-i").unwrap();
        assert_eq!(args[i - 2].as_str(), "-protocol_whitelist");
        assert_eq!(args[i - 1].as_str(), "file");
        assert_eq!(args.last().unwrap().as_str(), "-");
    }

    #[test]
    fn silence_detect_args_boundaries_and_number_formatting() {
        // Inclusive threshold boundaries and `fmt_f64`-trimmed
        // rendering (`-50.0` -> `-50`, `1.0` -> `1`).
        for (threshold, duration, filter) in [
            (-90.0, 1.0, "silencedetect=noise=-90dB:d=1"),
            (0.0, 2.5, "silencedetect=noise=0dB:d=2.5"),
            (-45.25, 0.25, "silencedetect=noise=-45.25dB:d=0.25"),
            (-0.0, 0.5, "silencedetect=noise=0dB:d=0.5"),
        ] {
            let args =
                build_silence_detect_args("in.mov", threshold, duration).unwrap();
            assert!(
                args.iter().any(|a| a == filter),
                "threshold={threshold} duration={duration}: {args:?}"
            );
            assert_eq!(args.last().unwrap().as_str(), "-");
        }
    }

    #[test]
    fn silence_detect_args_rejects_invalid_threshold_and_duration() {
        for (threshold, expected_err) in [
            (
                -91.0,
                "threshold_db must be finite and in -90..=0, got -91",
            ),
            (
                -90.5,
                "threshold_db must be finite and in -90..=0, got -90.5",
            ),
            (0.5, "threshold_db must be finite and in -90..=0, got 0.5"),
            (1.0, "threshold_db must be finite and in -90..=0, got 1"),
            (
                f64::NAN,
                "threshold_db must be finite and in -90..=0, got NaN",
            ),
            (
                f64::INFINITY,
                "threshold_db must be finite and in -90..=0, got inf",
            ),
            (
                f64::NEG_INFINITY,
                "threshold_db must be finite and in -90..=0, got -inf",
            ),
        ] {
            assert_eq!(
                build_silence_detect_args("in.mov", threshold, 0.5),
                Err(expected_err.to_string()),
                "threshold_db={threshold}"
            );
        }
        for (duration, expected_err) in [
            (0.0, "min_duration_sec must be finite and > 0, got 0"),
            (-0.0, "min_duration_sec must be finite and > 0, got -0"),
            (-1.5, "min_duration_sec must be finite and > 0, got -1.5"),
            (
                f64::NAN,
                "min_duration_sec must be finite and > 0, got NaN",
            ),
            (
                f64::INFINITY,
                "min_duration_sec must be finite and > 0, got inf",
            ),
            (
                f64::NEG_INFINITY,
                "min_duration_sec must be finite and > 0, got -inf",
            ),
        ] {
            assert_eq!(
                build_silence_detect_args("in.mov", -50.0, duration),
                Err(expected_err.to_string()),
                "min_duration_sec={duration}"
            );
        }
        // Both invalid: `threshold_db` is reported first.
        assert_eq!(
            build_silence_detect_args("in.mov", 1.0, 0.0),
            Err("threshold_db must be finite and in -90..=0, got 1".to_string())
        );
    }

    #[test]
    fn parse_silence_detect_stderr_pairs_ffmpeg_reports_in_order() {
        let text = r#"Input #0, mov,mp4, from 'in.mov':
[silencedetect @ 000001f2a3b0] silence_start: 1.250000
[silencedetect @ 000001f2a3b0] silence_end: 3.500000 | silence_duration: 2.250000
[silencedetect @ 000001f2a3b0] silence_start: 10.000000
[silencedetect @ 000001f2a3b0] silence_end: 11.500000 | silence_duration: 1.500000
"#;
        assert_eq!(
            parse_silence_detect_stderr(text),
            vec![(1.25, 3.5), (10.0, 11.5)]
        );
        // Bare marker lines (no log prefix) parse the same.
        assert_eq!(
            parse_silence_detect_stderr("silence_start: 0.5\nsilence_end: 2\n"),
            vec![(0.5, 2.0)]
        );
    }

    #[test]
    fn parse_silence_detect_stderr_skips_malformed_and_drops_trailing_start() {
        // The malformed start is skipped (so its following end is a
        // stray with no pending start and is ignored), unrelated
        // lines are ignored, and the trailing unpaired start is
        // dropped.
        let text = r#"random ffmpeg banner line
[silencedetect @ 0x1] silence_start: 1.250000
[silencedetect @ 0x1] silence_end: 3.500000 | silence_duration: 2.250000
[silencedetect @ 0x1] silence_start: notanumber
[silencedetect @ 0x1] silence_end: 9.000000
[silencedetect @ 0x1] silence_start: 10.000000
[silencedetect @ 0x1] silence_end: 11.500000 | silence_duration: 1.500000
[silencedetect @ 0x1] silence_start: 12.750000
"#;
        assert_eq!(
            parse_silence_detect_stderr(text),
            vec![(1.25, 3.5), (10.0, 11.5)]
        );
        // A malformed end does not consume the pending start.
        assert_eq!(
            parse_silence_detect_stderr(
                "silence_start: 1\nsilence_end: bogus\nsilence_end: 4\n"
            ),
            vec![(1.0, 4.0)]
        );
        assert!(parse_silence_detect_stderr("").is_empty());
        assert!(parse_silence_detect_stderr("no reports here\n").is_empty());
        // A lone end and a lone trailing start each yield no pair.
        assert!(parse_silence_detect_stderr("silence_end: 5\n").is_empty());
        assert!(parse_silence_detect_stderr("silence_start: 5\n").is_empty());
    }

    #[test]
    fn peaks_decode_args_exact_argv_mono_s16le_stdout() {
        let args = build_peaks_decode_args("in.mov", 48000).unwrap();
        let expected: Vec<String> = [
            "-hide_banner",
            "-protocol_whitelist",
            "file",
            "-i",
            "in.mov",
            "-vn",
            "-ac",
            "1",
            "-ar",
            "48000",
            "-f",
            "s16le",
            "-",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(args, expected);
        // Whitelist immediately precedes `-i`; stdout `-` is last.
        // No `-c:a`: the `s16le` muxer selects `pcm_s16le` itself.
        let i = args.iter().position(|a| a == "-i").unwrap();
        assert_eq!(args[i - 2].as_str(), "-protocol_whitelist");
        assert_eq!(args[i - 1].as_str(), "file");
        assert!(!args.iter().any(|a| a == "-c:a"), "{args:?}");
        assert_eq!(args.last().unwrap().as_str(), "-");
    }

    #[test]
    fn peaks_decode_args_rejects_out_of_range_sample_rate() {
        for (sample_rate, expected_err) in [
            (0, "sample_rate must be in 8000..=192000, got 0"),
            (7999, "sample_rate must be in 8000..=192000, got 7999"),
            (
                192001,
                "sample_rate must be in 8000..=192000, got 192001",
            ),
            (
                u32::MAX,
                "sample_rate must be in 8000..=192000, got 4294967295",
            ),
        ] {
            assert_eq!(
                build_peaks_decode_args("in.mov", sample_rate),
                Err(expected_err.to_string()),
                "sample_rate={sample_rate}"
            );
        }
        // Inclusive boundaries are accepted (the same range
        // `build_audio_wav_args` enforces).
        for sample_rate in [8000, 192000] {
            let args = build_peaks_decode_args("in.mov", sample_rate).unwrap();
            let j = joined(&args);
            assert!(
                j.contains(&format!("-ac 1 -ar {sample_rate} -f s16le -")),
                "sample_rate={sample_rate}: {j}"
            );
            assert_eq!(args.last().unwrap().as_str(), "-");
        }
    }

    #[test]
    fn peaks_sample_count_rounds_to_nearest() {
        // Exact products at realistic rates.
        assert_eq!(peaks_sample_count(1.0, 48000), 48000);
        assert_eq!(peaks_sample_count(2.5, 16000), 40000);
        assert_eq!(peaks_sample_count(1.5, 48000), 72000);
        assert_eq!(peaks_sample_count(3600.0, 48000), 172_800_000);
        assert_eq!(peaks_sample_count(0.0, 48000), 0);
        assert_eq!(peaks_sample_count(-0.0, 48000), 0);
        // Inclusive rate boundaries.
        assert_eq!(peaks_sample_count(1.0, 8000), 8000);
        assert_eq!(peaks_sample_count(1.0, 192000), 192000);
        // Rounding, via binary-exact fractions at 8192 Hz so the
        // products are exact: 0.25 -> 0, 2.25 -> 2 (nearest, down),
        // 0.5 -> 1 and 1.5 -> 2 (ties away from zero), 2.75 -> 3 (up).
        assert_eq!(peaks_sample_count(0.000030517578125, 8192), 0);
        assert_eq!(peaks_sample_count(0.000274658203125, 8192), 2);
        assert_eq!(peaks_sample_count(0.00006103515625, 8192), 1);
        assert_eq!(peaks_sample_count(0.00018310546875, 8192), 2);
        assert_eq!(peaks_sample_count(0.000335693359375, 8192), 3);
    }

    #[test]
    fn peaks_sample_count_invalid_inputs_return_zero() {
        // Negative or non-finite durations.
        for duration_sec in [-1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                peaks_sample_count(duration_sec, 48000),
                0,
                "duration_sec={duration_sec}"
            );
        }
        // Rates `build_peaks_decode_args` would refuse.
        for sample_rate in [0, 7999, 192001, u32::MAX] {
            assert_eq!(
                peaks_sample_count(1.0, sample_rate),
                0,
                "sample_rate={sample_rate}"
            );
        }
    }

    #[test]
    fn peaks_sample_count_checked_overflow_returns_zero() {
        // Finite inputs whose rounded product does not fit in u64
        // (1e18 s at 192 kHz is ~1.9e23 samples): `0`, never a
        // saturating/wrapping cast and never a panic.
        assert_eq!(peaks_sample_count(1.0e18, 192000), 0);
        // A finite duration whose product overflows f64 itself.
        assert_eq!(peaks_sample_count(f64::MAX, 8000), 0);
    }

    #[test]
    fn loudnorm_measure_args_delegates_to_audio_probe() {
        // T2010: pure delegation -- on a sample input the result is
        // exactly `crate::audio_probe::build_loudnorm_measure_args`'s
        // argv (the single source), which is the golden first-pass
        // shape pinned by `audio_probe`'s own test.
        let args = build_loudnorm_measure_args("input.wav");
        assert_eq!(
            args,
            crate::audio_probe::build_loudnorm_measure_args("input.wav")
        );
        let expected: Vec<String> = [
            "-hide_banner",
            "-protocol_whitelist",
            "file",
            "-i",
            "input.wav",
            "-af",
            "loudnorm=print_format=json",
            "-f",
            "null",
            "-",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(args, expected);
    }

    #[test]
    fn loudnorm_apply_args_exact_argv() {
        // Golden computed from `audio_probe::loudnorm_apply_filter`'s
        // format string with its sample measured values, `I` taken
        // from `target_i` (-16, `audio_probe`'s hard-coded target, so
        // it renders trimmed as `-16`) and `offset` derived as
        // `target_i - measured_i` = -16 - (-23.5) = 7.5, this builder
        // carrying no replayed `target_offset`.
        let args =
            build_loudnorm_apply_args("input.wav", "output.wav", -23.5, -3.25, 7.5, -33.75, -16.0)
                .unwrap();
        let expected: Vec<String> = [
            "-hide_banner",
            "-protocol_whitelist",
            "file",
            "-i",
            "input.wav",
            "-af",
            "loudnorm=I=-16:TP=-1.5:LRA=11:measured_I=-23.5:measured_TP=-3.25:\
             measured_LRA=7.5:measured_thresh=-33.75:offset=7.5:linear=true",
            "output.wav",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(args, expected);
        // Whitelist immediately precedes `-i`; output is last, with no
        // `-y` or mux/format flags (the `audio_probe` apply shape).
        let i = args.iter().position(|a| a == "-i").unwrap();
        assert_eq!(args[i - 2].as_str(), "-protocol_whitelist");
        assert_eq!(args[i - 1].as_str(), "file");
        assert!(!args.iter().any(|a| a == "-y"), "{args:?}");
        assert_eq!(args.last().unwrap().as_str(), "output.wav");
    }

    #[test]
    fn loudnorm_apply_args_target_and_derived_offset_map_to_filter_slots() {
        // Distinct values per slot, so a swapped mapping cannot pass:
        // `target_i` lands only in `I=`, and `offset` is the derived
        // `target_i - measured_i` = -14 - (-20.25) = 6.25.
        let args = build_loudnorm_apply_args("a.wav", "b.wav", -20.25, -2.75, 9.5, -31.25, -14.0)
            .unwrap();
        let af = args.iter().position(|a| a == "-af").unwrap();
        assert_eq!(
            args[af + 1],
            "loudnorm=I=-14:TP=-1.5:LRA=11:measured_I=-20.25:measured_TP=-2.75:\
             measured_LRA=9.5:measured_thresh=-31.25:offset=6.25:linear=true"
        );
        // Mirror check: at `audio_probe`'s hard-coded target `I=-16`,
        // with its `target_offset` set to the same derived value this
        // builder computes (7.5), the argv is byte-identical to
        // `crate::audio_probe::build_loudnorm_apply_args`.
        let stats = crate::audio_probe::LoudnormStats {
            input_i: -23.5,
            input_tp: -3.25,
            input_lra: 7.5,
            input_thresh: -33.75,
            target_offset: 7.5,
        };
        assert_eq!(
            build_loudnorm_apply_args("input.wav", "output.wav", -23.5, -3.25, 7.5, -33.75, -16.0)
                .unwrap(),
            crate::audio_probe::build_loudnorm_apply_args("input.wav", "output.wav", &stats)
        );
    }

    #[test]
    fn loudnorm_apply_args_rejects_nonfinite_naming_field() {
        // Each finite check names its own field, in signature order.
        for (args, expected_err) in [
            (
                (f64::NAN, -3.25, 7.5, -33.75, -16.0),
                "measured_i must be finite, got NaN",
            ),
            (
                (-23.5, f64::INFINITY, 7.5, -33.75, -16.0),
                "measured_tp must be finite, got inf",
            ),
            (
                (-23.5, -3.25, f64::NEG_INFINITY, -33.75, -16.0),
                "measured_lra must be finite, got -inf",
            ),
            (
                (-23.5, -3.25, 7.5, f64::NAN, -16.0),
                "measured_thresh must be finite, got NaN",
            ),
            (
                (-23.5, -3.25, 7.5, -33.75, f64::INFINITY),
                "target_i must be finite, got inf",
            ),
        ] {
            let (measured_i, measured_tp, measured_lra, measured_thresh, target_i) = args;
            assert_eq!(
                build_loudnorm_apply_args(
                    "in.wav",
                    "out.wav",
                    measured_i,
                    measured_tp,
                    measured_lra,
                    measured_thresh,
                    target_i
                ),
                Err(expected_err.to_string()),
                "measured_i={measured_i} measured_tp={measured_tp} \
                 measured_lra={measured_lra} measured_thresh={measured_thresh} \
                 target_i={target_i}"
            );
        }
        // Several fields invalid: the first in signature order wins.
        assert_eq!(
            build_loudnorm_apply_args(
                "in.wav",
                "out.wav",
                f64::NAN,
                f64::INFINITY,
                f64::NAN,
                f64::INFINITY,
                f64::NAN
            ),
            Err("measured_i must be finite, got NaN".to_string())
        );
        // Finite extremes whose derived offset overflows are rejected
        // by name rather than rendered as `inf` into the filter.
        assert_eq!(
            build_loudnorm_apply_args("in.wav", "out.wav", -f64::MAX, -3.25, 7.5, -33.75, f64::MAX),
            Err("offset must be finite, got inf".to_string())
        );
    }

    // Runner tests cover only deterministic offline error paths: the
    // argv each runner spawns with is pinned by the builder tests
    // above (`whisper_wav_args_exact_argv` /
    // `whisper_wav_args_for_range_exact_argv`), and no test here needs
    // a real ffmpeg binary or media file.

    #[test]
    fn decode_whisper_wav_missing_ffmpeg_is_not_found_error() {
        let missing = std::path::Path::new("definitely-missing-ffmpeg-t1341");
        let err = decode_whisper_wav(
            missing,
            std::path::Path::new("in.mov"),
            std::path::Path::new("whisper.wav"),
        )
        .expect_err("missing ffmpeg must fail");
        assert!(err.contains("not found"), "error was: {err}");
        assert!(
            err.contains("definitely-missing-ffmpeg-t1341"),
            "error was: {err}"
        );
        // The ranged runner with a valid range reports the same.
        let err = decode_whisper_wav_range(
            missing,
            std::path::Path::new("in.mov"),
            std::path::Path::new("whisper.wav"),
            1.5,
            2.5,
        )
        .expect_err("missing ffmpeg must fail");
        assert!(err.contains("not found"), "error was: {err}");
        assert!(
            err.contains("definitely-missing-ffmpeg-t1341"),
            "error was: {err}"
        );
    }

    #[test]
    fn decode_whisper_wav_range_builder_error_precedes_missing_ffmpeg() {
        // Builder errors propagate first: an invalid range yields the
        // builder's error even though ffmpeg is also missing.
        let missing = std::path::Path::new("definitely-missing-ffmpeg-t1341");
        let err = decode_whisper_wav_range(
            missing,
            std::path::Path::new("in.mov"),
            std::path::Path::new("whisper.wav"),
            -1.0,
            1.0,
        )
        .expect_err("invalid range must fail");
        assert_eq!(err, "start_sec must be finite and >= 0, got -1".to_string());
    }

    #[test]
    fn whisper_wav_runners_directory_as_ffmpeg_is_spawn_error() {
        // "." exists, so it passes the `exists()` pre-check, but a
        // directory cannot be spawned as a program on any platform:
        // both runners must map that to a spawn error, not panic.
        let not_a_binary = std::path::Path::new(".");
        let plain_err = decode_whisper_wav(
            not_a_binary,
            std::path::Path::new("in.mov"),
            std::path::Path::new("whisper.wav"),
        )
        .expect_err("directory ffmpeg must fail to spawn");
        assert!(
            plain_err.contains("failed to run ffmpeg"),
            "error was: {plain_err}"
        );
        let range_err = decode_whisper_wav_range(
            not_a_binary,
            std::path::Path::new("in.mov"),
            std::path::Path::new("whisper.wav"),
            1.5,
            2.5,
        )
        .expect_err("directory ffmpeg must fail to spawn");
        assert!(
            range_err.contains("failed to run ffmpeg"),
            "error was: {range_err}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn whisper_wav_runners_non_utf8_paths_are_errors_not_panics() {
        use std::os::unix::ffi::OsStringExt;
        let bad = std::path::PathBuf::from(std::ffi::OsString::from_vec(vec![0xff, b'x']));
        // "." exists, so the runners get past the ffmpeg pre-check
        // and must reject the non-UTF-8 path before spawning (the
        // builders take `&str`).
        let ffmpeg = std::path::Path::new(".");
        let plain_input_err = decode_whisper_wav(
            ffmpeg,
            &bad,
            std::path::Path::new("whisper.wav"),
        )
        .expect_err("non-UTF-8 input must fail");
        assert!(
            plain_input_err.contains("input path is not valid UTF-8"),
            "error was: {plain_input_err}"
        );
        let plain_output_err = decode_whisper_wav(
            ffmpeg,
            std::path::Path::new("in.mov"),
            &bad,
        )
        .expect_err("non-UTF-8 output must fail");
        assert!(
            plain_output_err.contains("output path is not valid UTF-8"),
            "error was: {plain_output_err}"
        );
        let range_input_err = decode_whisper_wav_range(
            ffmpeg,
            &bad,
            std::path::Path::new("whisper.wav"),
            1.5,
            2.5,
        )
        .expect_err("non-UTF-8 input must fail");
        assert!(
            range_input_err.contains("input path is not valid UTF-8"),
            "error was: {range_input_err}"
        );
        let range_output_err = decode_whisper_wav_range(
            ffmpeg,
            std::path::Path::new("in.mov"),
            &bad,
            1.5,
            2.5,
        )
        .expect_err("non-UTF-8 output must fail");
        assert!(
            range_output_err.contains("output path is not valid UTF-8"),
            "error was: {range_output_err}"
        );
    }

    // --- Timed whisper-WAV decode runners (T1612 §8 P0-2) ---------------
    // Deterministic offline paths only, mirroring the T1514 ffprobe
    // timed tests: "." exists but cannot be spawned, so a timeout
    // error (not a spawn error) proves the zero check fired before
    // any spawn, and a missing binary proves exists-check precedence.

    #[test]
    fn whisper_decode_timeout_scaled_formula_matrix() {
        // §5 worked example: 3 h podcast -> 30 + 360 = 390 s;
        // 1 h -> 30 + 120 = 150 s; 7.5 s clip -> 30.25 s (binary-exact
        // fractions keep the short-clip assertion exact).
        assert_eq!(whisper_decode_timeout(Some(10800.0)), Duration::from_secs(390));
        assert_eq!(whisper_decode_timeout(Some(3600.0)), Duration::from_secs(150));
        assert_eq!(
            whisper_decode_timeout(Some(7.5)),
            Duration::from_secs(30) + Duration::from_millis(250)
        );
        // Unknown / non-finite / non-positive durations yield the cap
        // (§3.2) -- including the range runner's duration_sec == 0
        // ("to end of input") case, whose caller passes `None`.
        for unknown in [
            None,
            Some(0.0),
            Some(-1.0),
            Some(f64::NAN),
            Some(f64::INFINITY),
            Some(1.0e18),
        ] {
            assert_eq!(
                whisper_decode_timeout(unknown),
                DECODE_TIMEOUT_CAP,
                "media={unknown:?}"
            );
        }
        assert_eq!(DECODE_BASE_TIMEOUT, Duration::from_secs(30));
        assert_eq!(DECODE_PER_MEDIA_MINUTE, Duration::from_secs(2));
        assert_eq!(DECODE_TIMEOUT_CAP, Duration::from_secs(1800));
    }

    #[test]
    fn decode_whisper_wav_timed_missing_precedes_zero_timeout() {
        let missing = std::path::Path::new("definitely-missing-ffmpeg-t1620");
        let input = std::path::Path::new("in.mov");
        let output = std::path::Path::new("whisper.wav");
        let err = decode_whisper_wav_with_timeout(missing, input, output, Duration::ZERO)
            .expect_err("missing ffmpeg must fail before zero-timeout check");
        assert_eq!(err, format!("ffmpeg not found: {}", missing.display()));
        // The ranged runner with a valid range reports the same.
        let err = decode_whisper_wav_range_with_timeout(
            missing,
            input,
            output,
            1.5,
            2.5,
            Duration::ZERO,
        )
        .expect_err("missing ffmpeg must fail before zero-timeout check");
        assert_eq!(err, format!("ffmpeg not found: {}", missing.display()));
    }

    #[test]
    fn decode_whisper_wav_timed_zero_timeout_discrimination() {
        let not_a_binary = std::path::Path::new(".");
        let input = std::path::Path::new("in.mov");
        let output = std::path::Path::new("whisper.wav");
        let expected = format!(
            "ffmpeg whisper wav decode timed out after {:?}: {}",
            Duration::ZERO,
            input.display()
        );
        // Whole-input: timeout error before spawn ("." cannot spawn).
        let err = decode_whisper_wav_with_timeout(not_a_binary, input, output, Duration::ZERO)
            .expect_err("zero timeout must fail");
        assert_eq!(err, expected);
        // The `_timed` alias produces the identical string.
        assert_eq!(
            decode_whisper_wav_timed(not_a_binary, input, output, Duration::ZERO),
            Err(expected.clone())
        );
        // Range runner: same §6 string, same pre-spawn discrimination.
        let err = decode_whisper_wav_range_with_timeout(
            not_a_binary,
            input,
            output,
            1.5,
            2.5,
            Duration::ZERO,
        )
        .expect_err("zero timeout must fail");
        assert_eq!(err, expected);
        assert_eq!(
            decode_whisper_wav_range_timed(
                not_a_binary,
                input,
                output,
                1.5,
                2.5,
                Duration::ZERO
            ),
            Err(expected)
        );
    }

    #[test]
    fn decode_whisper_wav_range_timed_builder_error_precedes_missing_and_zero() {
        // Builder errors propagate first (existing runner ordering):
        // an invalid range beats both a missing ffmpeg and a zero
        // timeout.
        let missing = std::path::Path::new("definitely-missing-ffmpeg-t1620");
        let err = decode_whisper_wav_range_with_timeout(
            missing,
            std::path::Path::new("in.mov"),
            std::path::Path::new("whisper.wav"),
            -1.0,
            1.0,
            Duration::ZERO,
        )
        .expect_err("invalid range must fail");
        assert_eq!(err, "start_sec must be finite and >= 0, got -1".to_string());
    }

    #[test]
    fn whisper_wav_timed_runners_directory_as_ffmpeg_is_spawn_error() {
        // Non-zero timeouts reach spawn: a directory program maps to
        // the untimed runners' spawn-error shape, never a timeout --
        // including with a 1 ms timeout, which cannot pre-empt the
        // deterministic spawn failure.
        let not_a_binary = std::path::Path::new(".");
        for timeout in [Duration::from_secs(5), Duration::from_millis(1)] {
            let err = decode_whisper_wav_with_timeout(
                not_a_binary,
                std::path::Path::new("in.mov"),
                std::path::Path::new("whisper.wav"),
                timeout,
            )
            .expect_err("directory ffmpeg must fail to spawn");
            assert!(
                err.contains("failed to run ffmpeg"),
                "error was: {err}"
            );
            assert!(!err.contains("timed out"), "error was: {err}");
            let err = decode_whisper_wav_range_with_timeout(
                not_a_binary,
                std::path::Path::new("in.mov"),
                std::path::Path::new("whisper.wav"),
                1.5,
                2.5,
                timeout,
            )
            .expect_err("directory ffmpeg must fail to spawn");
            assert!(
                err.contains("failed to run ffmpeg"),
                "error was: {err}"
            );
            assert!(!err.contains("timed out"), "error was: {err}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn whisper_wav_timed_runners_non_utf8_precedes_zero_timeout() {
        use std::os::unix::ffi::OsStringExt;
        let bad = std::path::PathBuf::from(std::ffi::OsString::from_vec(vec![0xff, b'x']));
        // "." exists, so the runners get past the ffmpeg pre-check
        // and must reject the non-UTF-8 path before the zero-timeout
        // check (and before spawning).
        let ffmpeg = std::path::Path::new(".");
        let plain_err = decode_whisper_wav_with_timeout(
            ffmpeg,
            &bad,
            std::path::Path::new("whisper.wav"),
            Duration::ZERO,
        )
        .expect_err("non-UTF-8 input must fail");
        assert!(
            plain_err.contains("input path is not valid UTF-8"),
            "error was: {plain_err}"
        );
        assert!(!plain_err.contains("timed out"), "error was: {plain_err}");
        let range_err = decode_whisper_wav_range_with_timeout(
            ffmpeg,
            std::path::Path::new("in.mov"),
            &bad,
            1.5,
            2.5,
            Duration::ZERO,
        )
        .expect_err("non-UTF-8 output must fail");
        assert!(
            range_err.contains("output path is not valid UTF-8"),
            "error was: {range_err}"
        );
        assert!(!range_err.contains("timed out"), "error was: {range_err}");
    }
}
