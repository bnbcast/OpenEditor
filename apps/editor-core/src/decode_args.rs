//! Pure one-shot decode argv builder (Wave 3 `editor-core` extraction, T627):
//! copied from `apps/desktop-tauri/src-tauri/src/commands/media_ops.rs`
//! (`DecodeSpec`, `build_decode_args`, and its pure helper
//! `rotation_filters`).
//!
//! ONLY pure argv construction here: no process spawn, no `AppHandle`, no
//! cache/stats state and no `SourceInfo` coupling. The parameters are the
//! plain [`DecodeSpec`] scalars (source path, start frame, frame rate,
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
pub fn build_whisper_wav_args(input: &str, output: &str) -> Vec<String> {
    build_whisper_wav_args_inner(input, output, None)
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

/// Shared body of [`build_whisper_wav_args`] /
/// [`build_whisper_wav_args_for_range`]; `range` is pre-validated by the
/// ranged builder (`None` = whole input).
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

// ---------------------------------------------------------------------------
// Tests (pure builder/helpers; ffmpeg itself is not spawned here). Ported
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
}
