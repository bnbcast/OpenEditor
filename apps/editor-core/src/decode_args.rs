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
}
