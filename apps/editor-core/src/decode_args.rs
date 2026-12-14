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
