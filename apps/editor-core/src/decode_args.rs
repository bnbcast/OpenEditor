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
}
