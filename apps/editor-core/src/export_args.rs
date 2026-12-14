//! Default-path ffmpeg argv builder (T43; Wave 0 `editor-core` extraction):
//! the Rust replacement for Electron main's `resolveExportArgs`
//! (`apps/desktop/src/main/ipc/export.ts`) + `buildFfmpegArgs`
//! (`apps/desktop/src/main/sidecar/export-job.ts`) + `videoEncodeArgs`
//! (`apps/desktop/src/main/sidecar/encode-args.ts`), ported for the ONE path
//! those produce by default and that the Tauri frame pipe (`export_pipe.rs`)
//! can run today. `TauriFFmpegBackend`
//! (`apps/web/src/services/tauri-export-backend.ts`) calls it by default (when
//! no argv builder was injected in its constructor) and passes the result
//! verbatim to `export_start_pipe`.
//!
//! This module is the pure core in the Tauri-free `editor-core` crate:
//! serde_json only, no Tauri types and no tauri-command attribute. The desktop
//! shell keeps a thin tauri-command wrapper of the same name/signature
//! in `apps/desktop-tauri/src-tauri/src/commands/export_args.rs` delegating
//! here, so the frozen `generate_handler!` entry
//! `commands::export_args::export_build_args` is unchanged. No `.manage()`
//! state: this builder is a pure function of its input.
//!
//! Entry points: `build_args(ctx: &Value)` (pure core) and
//! `export_build_args(ctx: Value)` (owned-value convenience below).
//! `ctx` is T21's `TauriFfmpegArgsContext` as sent by the frontend:
//! `{ settings, project, outputPath, jobId, width, height, frameRate,
//!    totalFrames, audioWavPath?, captionSidecarPath?, captionLanguage? }`.
//! `project`/`jobId`/`totalFrames` are
//! accepted and unused (the pipe keys jobs by id, ffmpeg counts frames, and
//! `TauriFFmpegBackend::start` rejects colour-managed/HDR before spawn;
//! `settings.hdr`/`colorDepth` are re-checked here regardless).
//!
//! SUPPORTED (the default path only): SDR 8-bit, `settings.format == "mp4"`,
//! `settings.codec` `"h264"` (libx264) or `"h265"`/`"hevc"` (libx265),
//! constant-quality (CRF) rate control, software encoders. Absent
//! `codec`/`format`/`quality`/`encodeMode` fall back to the Electron/
//! `DEFAULT_VIDEO_SETTINGS` defaults (h264/mp4/80/balanced). Anything else is
//! an honest `Err("unsupported ... yet: ...")` -- never a guessed argv: other
//! codecs (av1/vp9/prores/dnxhr/broadcast), other containers
//! (mov/webm/mkv/mxf), HDR (`settings.hdr` pq/hlg) or `colorDepth` != 8,
//! one/two-pass VBR (`rateControl`, else `bitrateMode`, vbr1/vbr2), hardware
//! or vendor `encoderChoice`, Dolby `audioSettings.format` ac3/eac3, and
//! parallel-segment windows sent WITHOUT a segment ctx (below). By
//! construction this subset also has no hardware encoders, two-pass, smart
//! render, raw-YUV420/HDR planar pipe input, chapters, spherical metadata,
//! or broadcast fields.
//!
//! EMBEDDED CAPTIONS (B4): when `ctx.captionSidecarPath` is present -- a
//! temp `.srt` the frontend wrote for ONE embedded `subtitle` track in MP4
//! (`TauriFFmpegBackend::prepareEmbeddedCaptions` rejects CEA-608, non-MP4
//! and multi-track requests at `start`, so they never reach this builder) --
//! the sidecar joins the inputs AFTER `pipe:0` and the optional mixdown WAV,
//! and the output maps are pinned Electron-style (`captionMuxArgs`):
//! `-map 0:v:0`, `-map <wav>:a:0` when there is a WAV, `-map <sidecar>:0`,
//! `-c:s:0 mov_text` and `-metadata:s:s:0 language=<captionLanguage|und>`.
//! Input indices are computed, not assumed: the sidecar is input 2 with
//! audio and input 1 without. A sidecar in segment mode is rejected (a
//! segment is a video-only MPEG-TS piece; embedding there would drop or
//! duplicate the track) rather than ignored.
//!
//! SEGMENT MODE (T81): when `ctx.segment` is present --
//! `{ sessionId?, index, startFrame, endFrame? }`, sent by
//! `TauriSegmentBackend` (`services/tauri-segment-backend.ts`) -- the argv
//! is the Electron `buildSegmentArgs` shape for the same subset instead of
//! a whole file: video-only (`-an`, no audio input even when
//! `ctx.audioWavPath` is set, the mixdown WAV is muxed at join), closed
//! GOP (`-flags +cgop` for libx264, `-x265-params open-gop=0:...` for
//! libx265), and `-f mpegts -muxdelay 0 -muxpreload 0 -output_ts_offset
//! <2s + startFrame/fps>` with `ctx.outputPath` (the caller's
//! `segment-####.ts` path) last. No `-movflags +faststart`; the final
//! container may be mp4 or mov (the segment muxer overrides it), and
//! `settings.segmentWindow` is accepted when it agrees with `ctx.segment`
//! (the engine sets it) but still rejected without `ctx.segment`, so a
//! whole-file caller cannot silently encode one window. ProRes segments
//! (`.mov`) stay unsupported here: the codec subset above rejects
//! `prores` in both modes, exactly as the whole-file builder does.
//!
//! Electron -> Rust mapping (single-pass SDR software path):
//!
//! | Electron | here |
//! | --- | --- |
//! | `width/height/frameRate` (`nativeStartFields` from settings) | `ctx.width/height/frameRate`, falling back to `settings.*` |
//! | `codec` (`resolveExportArgs` maps h265 -> hevc) | settings.codec h264 -> libx264; h265/hevc -> libx265 |
//! | `encoder` (`selectEncoder`/`pickChosenEncoder`) | fixed software encoder; explicit hardware/vendor choice rejected |
//! | `mode` (default balanced) | `-preset` veryfast/fast/slow for fast/balanced/smallest |
//! | `quality` (default 80) | `-crf` (`qualityToCrf`: x264 30..16, x265 30..18 over quality 50..100) plus `-threads 0` |
//! | `keyframeInterval` | `-g` clamped 1..600 when present |
//! | SDR `COLOR_PIPELINE_ARGS` | verbatim `-vf scale=out_color_matrix=bt709:out_range=tv` + bt709/tv tags |
//! | `pixelFormatForPlan` (h264/h265) | `-pix_fmt yuv420p`; hevc/h265 adds `-tag:v hvc1` |
//! | `threadQueueSize(w, h)` | same 512 MiB-budget clamp, 4..64 |
//! | `-y` + rawvideo rgba pipe input | verbatim `-y -f rawvideo -pix_fmt rgba -s WxH -r FPS -thread_queue_size N -i pipe:0` |
//! | `audioWavPath` (temp WAV, always present on Electron) | `-i ctx.audioWavPath` only when present/non-empty (video-only export otherwise) |
//! | `captionInputs` (SRT -> mov_text, Electron `captionMuxArgs`) | `-i ctx.captionSidecarPath` when present/non-empty (whole-file MP4 only), then `-map 0:v:0` (+ `-map <wav>:a:0` with audio) `-map <sidecar>:0 -c:s:0 mov_text -metadata:s:s:0 language=<ctx.captionLanguage if 3 lowercase letters, else und>` |
//! | `audioCodecFor` mp4 -> aac; `audioBitrateKbps` clamped 32..512 | `-c:a aac` (+ `-b:a Nk` when `audioSettings.bitrate` set), with an audio input only |
//! | mp4 -> `-movflags +faststart`, no `-f` (`explicitMuxerArgs`) | verbatim (muxer inferred from the .mp4 output path) |
//! | `-progress pipe:2` (`ExportJob` parses stderr) | `-progress pipe:2 -nostats` (`-nostats` is the Tauri addition: keeps stats chatter out of the progress stream) |
//! | `outputPath` last | verbatim, last |
//!
//! Example (h264, 1920x1080@30, quality 80, balanced, keyframe 60, audio):
//! `-y -f rawvideo -pix_fmt rgba -s 1920x1080 -r 30 -thread_queue_size 64
//!  -i pipe:0 -i <wav> -vf scale=out_color_matrix=bt709:out_range=tv
//!  -colorspace bt709 -color_primaries bt709 -color_trc bt709 -color_range tv
//!  -c:v libx264 -threads 0 -crf 22 -preset fast -g 60 -pix_fmt yuv420p
//!  -c:a aac -b:a 192k -movflags +faststart -progress pipe:2 -nostats <out.mp4>`

use serde_json::Value;

// ---------------------------------------------------------------------------
// Small JSON field helpers (ctx arrives as one `Value`: the frontend sends
// T21's `TauriFfmpegArgsContext` object keys verbatim, camelCase included).
// ---------------------------------------------------------------------------

fn str_field<'a>(obj: &'a Value, key: &str) -> Option<&'a str> {
    obj.get(key).and_then(Value::as_str)
}

fn f64_field(obj: &Value, key: &str) -> Option<f64> {
    obj.get(key).and_then(Value::as_f64)
}

/// Present-and-non-null field lookup (JSON `undefined` may arrive as absent
/// or null depending on the serializer).
fn field<'a>(obj: &'a Value, key: &str) -> Option<&'a Value> {
    obj.get(key).filter(|v| !v.is_null())
}

/// Positive-integer dimension: `ctx.<key>` first, then `settings.<key>`
/// (T21 carries both; the ctx copy is the snapped/resolved one).
fn positive_int(ctx: &Value, settings: &Value, key: &str) -> Result<u64, String> {
    let value = field(ctx, key)
        .or_else(|| field(settings, key))
        .and_then(Value::as_f64);
    match value {
        Some(n) if n.is_finite() && n > 0.0 && n.fract() == 0.0 && n <= u64::MAX as f64 => {
            Ok(n as u64)
        }
        _ => Err(format!(
            "ctx.{key} (or settings.{key}) must be a positive integer"
        )),
    }
}

/// `String(frameRate)` the Electron way: integers without a decimal point,
/// other rates in shortest round-trip form (30, 29.97, 23.976).
fn format_frame_rate(rate: f64) -> String {
    if rate.fract() == 0.0 && rate.abs() <= 9_007_199_254_740_992.0 {
        format!("{}", rate as i64)
    } else {
        format!("{}", rate)
    }
}

/// `encode-args.ts::qualityToCrf` for the software families: quality is
/// clamped to 50..100, then mapped over CRF bounds x264 [30, 16] /
/// x265 [30, 18] (index 0 at quality 50, index 1 at quality 100).
fn quality_to_crf(is_x265: bool, quality: f64) -> i64 {
    let (lo, hi) = if is_x265 { (30.0, 18.0) } else { (30.0, 16.0) };
    let q = quality.clamp(50.0, 100.0);
    (lo + (hi - lo) * ((q - 50.0) / 50.0)).round() as i64
}

/// `smart-export.ts::exactFrameRate`: the NTSC rates as exact rationals, so
/// a frame's output time lands on the frame grid instead of accumulating
/// decimal drift. Only the segment `-output_ts_offset` uses it; the `-r`
/// input rate keeps `format_frame_rate`'s shortest-decimal form (matching
/// Electron's `String(frameRate)` in `buildSegmentArgs`).
fn exact_frame_rate(fps: f64) -> (f64, f64) {
    for (num, den) in [
        (24000.0, 1001.0),
        (30000.0, 1001.0),
        (60000.0, 1001.0),
        (120000.0, 1001.0),
        (48000.0, 1001.0),
    ] {
        if (num / den - fps).abs() < 0.005 {
            return (num, den);
        }
    }
    if fps.fract() == 0.0 {
        (fps, 1.0)
    } else {
        (fps * 1000.0, 1000.0)
    }
}

/// `smart-export.ts::TS_BASE_SECONDS` (2) + `frameTime(startFrame, fps)`,
/// formatted the `seconds()` way (6-decimal microseconds). The base keeps
/// B-frame DTS delay from reaching the TS muxer as a negative timestamp.
fn segment_ts_offset(start_frame: u64, fps: f64) -> String {
    let (num, den) = exact_frame_rate(fps);
    let seconds = 2.0 + (start_frame as f64 * den) / num;
    format!("{seconds:.6}")
}

/// Parsed `ctx.segment` (T81): one video-only piece of a parallel export.
struct SegmentCtx {
    index: u64,
    start_frame: u64,
    end_frame: Option<u64>,
}

/// Parse the optional `ctx.segment` object. Absent/null means a whole-file
/// export; anything malformed is a named error, never a guessed segment.
fn parse_segment_ctx(ctx: &Value) -> Result<Option<SegmentCtx>, String> {
    let Some(segment) = field(ctx, "segment") else {
        return Ok(None);
    };
    if !segment.is_object() {
        return Err("ctx.segment must be an object when present".to_string());
    }
    let non_negative_int = |key: &str| -> Result<Option<u64>, String> {
        match field(segment, key).and_then(Value::as_f64) {
            None => Ok(None),
            Some(n) if n.is_finite() && n >= 0.0 && n.fract() == 0.0 => Ok(Some(n as u64)),
            Some(_) => Err(format!(
                "ctx.segment.{key} must be a non-negative integer"
            )),
        }
    };
    let index = non_negative_int("index")?
        .ok_or_else(|| "ctx.segment.index is required (non-negative integer)".to_string())?;
    let start_frame = non_negative_int("startFrame")?.ok_or_else(|| {
        "ctx.segment.startFrame is required (non-negative integer)".to_string()
    })?;
    let end_frame = non_negative_int("endFrame")?;
    if let Some(end) = end_frame {
        if end <= start_frame {
            return Err(format!(
                "ctx.segment.endFrame ({end}) must be greater than startFrame ({start_frame})"
            ));
        }
    }
    Ok(Some(SegmentCtx {
        index,
        start_frame,
        end_frame,
    }))
}

/// `export-job.ts::threadQueueSize`: raw RGBA packets buffered for the pipe
/// input, bounded by a 512 MiB budget, clamped to 4..=64 packets.
fn thread_queue_size(width: u64, height: u64) -> u64 {
    let frame_bytes = ((width as u128) * (height as u128) * 4).max(1);
    let by_budget = (512u128 * 1024 * 1024) / frame_bytes;
    by_budget.clamp(4, 64) as u64
}

// ---------------------------------------------------------------------------
// Entry points
// ---------------------------------------------------------------------------

/// Build the ffmpeg argv for `export_start_pipe` from T21's
/// `TauriFfmpegArgsContext` (the Electron default path only; see the module
/// header for the mapping table and the unsupported cases). Tauri-free
/// owned-value convenience over [`build_args`]; the desktop
/// tauri-command wrapper has this same signature and delegates here
/// via `build_args`.
pub fn export_build_args(ctx: Value) -> Result<Vec<String>, String> {
    build_args(&ctx)
}

/// Pure core of `export_build_args`: a pure function of the ctx `Value`
/// (no Tauri, no state, no I/O), so tests and non-Tauri shells call it
/// directly.
pub fn build_args(ctx: &Value) -> Result<Vec<String>, String> {
    let settings = field(ctx, "settings")
        .ok_or_else(|| "ctx.settings is required (TauriFfmpegArgsContext)".to_string())?;
    if !settings.is_object() {
        return Err("ctx.settings must be an object".to_string());
    }

    // --- Codec: h264 -> libx264, h265/hevc -> libx265 (settings default h264).
    let codec = str_field(settings, "codec").unwrap_or("h264");
    let (encoder, is_x265) = match codec {
        "h264" => ("libx264", false),
        // Electron's ExportCodec spells this "hevc" (resolveExportArgs maps
        // the settings value "h265"); accept both spellings.
        "h265" | "hevc" => ("libx265", true),
        other => {
            return Err(format!(
                "unsupported codec '{other}' yet: export_build_args supports only h264 (libx264) and h265 (libx265)"
            ))
        }
    };

    // --- Segment ctx (T81), parsed before the container/audio checks it
    // relaxes: a segment's muxer is MPEG-TS regardless of the final
    // container, and it carries no audio to validate.
    let segment = parse_segment_ctx(ctx)?;

    // --- Container: mp4 only for a whole file (settings default mp4). A
    // segment joins into an mp4 or mov final container, so both pass here
    // and `-f mpegts` (below) decides the segment's own muxer.
    let format = str_field(settings, "format").unwrap_or("mp4");
    let container_ok = if segment.is_some() {
        format == "mp4" || format == "mov"
    } else {
        format == "mp4"
    };
    if !container_ok {
        return Err(format!(
            "unsupported container '{format}' yet: export_build_args supports only mp4"
        ));
    }

    // --- SDR 8-bit only. The frontend already rejects colour-managed/HDR
    // exports before spawn; these are the settings-level re-checks.
    match str_field(settings, "hdr") {
        None | Some("none") => {}
        Some(other) => {
            return Err(format!(
                "unsupported HDR '{other}' yet: export_build_args supports SDR 8-bit only"
            ))
        }
    }
    if let Some(depth) = field(settings, "colorDepth") {
        let is_8bit = match depth {
            Value::Number(n) => n.as_f64() == Some(8.0),
            Value::String(s) => s == "8",
            _ => false,
        };
        if !is_8bit {
            return Err(format!(
                "unsupported colorDepth {depth} yet: export_build_args supports SDR 8-bit only"
            ));
        }
    }

    // --- Rate control: constant quality (CRF) only. Mirrors
    // `effectiveRateControl` (packages/core export types): an explicit
    // `rateControl` wins; else bitrateMode vbr2 -> vbr2, vbr1 -> vbr.
    let rate_control = match str_field(settings, "rateControl") {
        Some(rc) => rc.to_string(),
        None => match str_field(settings, "bitrateMode") {
            Some("vbr2") => "vbr2".to_string(),
            Some("vbr1") => "vbr".to_string(),
            _ => "quality".to_string(),
        },
    };
    if rate_control == "vbr" || rate_control == "vbr2" {
        return Err(format!(
            "unsupported rate control '{rate_control}' yet: export_build_args supports only the constant-quality (CRF) default path"
        ));
    }

    // --- Encoder choice: software only (auto/absent/software). An explicit
    // hardware or vendor choice would change the argv Electron builds, so
    // refuse it instead of silently encoding in software.
    match str_field(settings, "encoderChoice") {
        None | Some("auto") | Some("software") => {}
        Some(other) => {
            return Err(format!(
                "unsupported encoderChoice '{other}' yet: export_build_args uses the software encoders libx264/libx265 only"
            ))
        }
    }

    // --- Parallel segments are a different container/pipe shape (MPEG-TS
    // segments joined by the session). Without a `ctx.segment` (T81) refuse
    // rather than emit a whole-file mp4 argv for a segment window; with one,
    // the window the engine set must agree with it (and be the video role --
    // the audio role has no ffmpeg argv at all).
    if let Some(window) = field(settings, "segmentWindow") {
        match &segment {
            None => {
                return Err(
                    "unsupported segmentWindow yet: export_build_args builds whole-file exports only"
                        .to_string(),
                )
            }
            Some(seg) => {
                if str_field(window, "role") == Some("audio") {
                    return Err(format!(
                        "unsupported segmentWindow role 'audio' for segment {} yet: \
                         the audio role renders the session WAV, it has no ffmpeg argv",
                        seg.index
                    ));
                }
                if let Some(start) = field(window, "startFrame").and_then(Value::as_f64) {
                    if start.round() as u64 != seg.start_frame {
                        return Err(format!(
                            "ctx.segment.startFrame ({}) disagrees with settings.segmentWindow.startFrame ({start}) for segment {}",
                            seg.start_frame, seg.index
                        ));
                    }
                }
                if let (Some(end), Some(window_end)) = (
                    seg.end_frame,
                    field(window, "endFrame").and_then(Value::as_f64),
                ) {
                    if window_end.round() as u64 != end {
                        return Err(format!(
                            "ctx.segment.endFrame ({end}) disagrees with settings.segmentWindow.endFrame ({window_end}) for segment {}",
                            seg.index
                        ));
                    }
                }
            }
        }
    }

    // --- Audio settings: AAC only (Dolby ac3/eac3 is a different codec).
    // A segment encodes no audio (`-an` below; the session WAV is muxed at
    // join), so its audio settings are not this builder's to reject.
    let audio_settings = field(settings, "audioSettings");
    if segment.is_none() {
        if let Some(audio_format) = audio_settings.and_then(|a| str_field(a, "format")) {
            if audio_format == "ac3" || audio_format == "eac3" {
                return Err(format!(
                    "unsupported audio codec '{audio_format}' yet: export_build_args encodes the mixdown WAV to AAC only"
                ));
            }
        }
    }

    // --- Geometry / timing / output (ctx first, settings as fallback).
    let width = positive_int(ctx, settings, "width")?;
    let height = positive_int(ctx, settings, "height")?;
    let frame_rate = field(ctx, "frameRate")
        .or_else(|| field(settings, "frameRate"))
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite() && *n > 0.0)
        .ok_or_else(|| {
            "ctx.frameRate (or settings.frameRate) must be a positive number".to_string()
        })?;

    let output_path = match str_field(ctx, "outputPath") {
        Some(p) if !p.trim().is_empty() => p.to_string(),
        _ => return Err("ctx.outputPath is required (non-empty string)".to_string()),
    };

    // Optional mixdown WAV: present (and non-blank) on the normal
    // audio-before-video Tauri flow; absent means a video-only export. A
    // non-string value is a caller bug worth naming, not silently dropping.
    let audio_wav_path: Option<String> = match ctx.get("audioWavPath") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if !s.trim().is_empty() => Some(s.clone()),
        Some(Value::String(_)) => None,
        Some(_) => return Err("ctx.audioWavPath must be a string when present".to_string()),
    };

    // Optional embedded-caption sidecar (temp `.srt` for one `subtitle`
    // track in MP4; see the module header). Parsed like the WAV above.
    // A segment carrying one would silently drop it (segments are
    // video-only MPEG-TS pieces), so refuse instead.
    let caption_sidecar_path: Option<String> = match ctx.get("captionSidecarPath") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if !s.trim().is_empty() => Some(s.clone()),
        Some(Value::String(_)) => None,
        Some(_) => {
            return Err("ctx.captionSidecarPath must be a string when present".to_string())
        }
    };
    if segment.is_some() && caption_sidecar_path.is_some() {
        return Err(
            "unsupported captionSidecarPath in segment mode yet: export_build_args builds \
             video-only MPEG-TS segments; embedded captions belong to the whole-file MP4 export"
                .to_string(),
        );
    }
    // Sidecar language (Electron keeps a 3-letter code, else `und`).
    let caption_language: String = match ctx.get("captionLanguage") {
        None | Some(Value::Null) => "und".to_string(),
        Some(Value::String(s))
            if s.len() == 3 && s.bytes().all(|b| b.is_ascii_lowercase()) =>
        {
            s.clone()
        }
        Some(Value::String(_)) => "und".to_string(),
        Some(_) => return Err("ctx.captionLanguage must be a string when present".to_string()),
    };

    // --- Quality-mode tuning (Electron defaults: quality 80, mode balanced).
    let quality = f64_field(settings, "quality").unwrap_or(80.0);
    let crf = quality_to_crf(is_x265, quality);
    let preset = match str_field(settings, "encodeMode") {
        Some("fast") => "veryfast",
        Some("smallest") => "slow",
        None | Some("balanced") => "fast",
        Some(other) => {
            return Err(format!(
                "unsupported encodeMode '{other}' yet: expected fast, balanced or smallest"
            ))
        }
    };
    // Electron `clampKeyframeInterval`: 1..=600 when the interval is set.
    let keyframe_interval: Option<u64> = field(settings, "keyframeInterval")
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite())
        .map(|n| n.round().clamp(1.0, 600.0) as u64);
    // Electron `clampAudioBitrateKbps` (native flow always forwards
    // `audioSettings.bitrate`); emitted only when a positive bitrate is set.
    let audio_bitrate_kbps: Option<u64> = audio_settings
        .and_then(|a| f64_field(a, "bitrate"))
        .filter(|n| n.is_finite() && *n > 0.0)
        .map(|n| n.round().clamp(32.0, 512.0) as u64);

    // --- Argv, in Electron's `buildFfmpegArgs` order for this subset.
    let mut args: Vec<String> = Vec::new();
    // Overwrite prompt safety: stdin is raw frames, never a TTY answer.
    args.push("-y".to_string());
    // Raw RGBA pipe input (`pipe:0` is a hard requirement of export_pipe).
    args.push("-f".to_string());
    args.push("rawvideo".to_string());
    args.push("-pix_fmt".to_string());
    args.push("rgba".to_string());
    args.push("-s".to_string());
    args.push(format!("{width}x{height}"));
    args.push("-r".to_string());
    args.push(format_frame_rate(frame_rate));
    args.push("-thread_queue_size".to_string());
    args.push(thread_queue_size(width, height).to_string());
    args.push("-i".to_string());
    args.push("pipe:0".to_string());
    // Finished mixdown WAV as the second input (when there is one). A
    // segment never takes it: the session WAV is muxed at join, so
    // `ctx.audioWavPath` is ignored in segment mode (Electron
    // `buildSegmentArgs` likewise has a single pipe input).
    if segment.is_none() {
        if let Some(wav) = &audio_wav_path {
            args.push("-i".to_string());
            args.push(wav.clone());
        }
    }
    // Embedded-caption sidecar as the next input (`pipe:0` is 0, the mixdown
    // WAV is 1 when present, so the sidecar is 2 with audio and 1 without).
    // Segment + sidecar was rejected above, so this is whole-file only.
    let audio_input_index: Option<usize> =
        if segment.is_none() && audio_wav_path.is_some() {
            Some(1)
        } else {
            None
        };
    let caption_input_index: Option<usize> = caption_sidecar_path.as_ref().map(|_| {
        if audio_input_index.is_some() {
            2
        } else {
            1
        }
    });
    if let Some(sidecar) = &caption_sidecar_path {
        args.push("-i".to_string());
        args.push(sidecar.clone());
    }
    // Pinned stream selection with captions (Electron `captionMuxArgs`):
    // without it ffmpeg's default selection could skip the subtitle (or
    // pick the wrong inputs once the sidecar shifted the numbering), which
    // is exactly the silently-dropped-caption failure this fixes.
    if let Some(sidecar_index) = caption_input_index {
        args.push("-map".to_string());
        args.push("0:v:0".to_string());
        if let Some(audio_index) = audio_input_index {
            args.push("-map".to_string());
            args.push(format!("{audio_index}:a:0"));
        }
        args.push("-map".to_string());
        args.push(format!("{sidecar_index}:0"));
        args.push("-c:s:0".to_string());
        args.push("mov_text".to_string());
        args.push("-metadata:s:s:0".to_string());
        args.push(format!("language={caption_language}"));
    }
    // SDR colour pipeline, verbatim: the canvas is sRGB, players read
    // untagged HD as BT.709, and ffmpeg's RGB->YUV default is BT.601.
    args.push("-vf".to_string());
    args.push("scale=out_color_matrix=bt709:out_range=tv".to_string());
    args.push("-colorspace".to_string());
    args.push("bt709".to_string());
    args.push("-color_primaries".to_string());
    args.push("bt709".to_string());
    args.push("-color_trc".to_string());
    args.push("bt709".to_string());
    args.push("-color_range".to_string());
    args.push("tv".to_string());
    // Software constant-quality encode (`videoEncodeArgs`).
    args.push("-c:v".to_string());
    args.push(encoder.to_string());
    args.push("-threads".to_string());
    args.push("0".to_string());
    args.push("-crf".to_string());
    args.push(crf.to_string());
    args.push("-preset".to_string());
    args.push(preset.to_string());
    if let Some(gop) = keyframe_interval {
        args.push("-g".to_string());
        args.push(gop.to_string());
    }
    args.push("-pix_fmt".to_string());
    args.push("yuv420p".to_string());
    if is_x265 {
        // Apple players require the hvc1 tag in MP4 (Electron does the same).
        args.push("-tag:v".to_string());
        args.push("hvc1".to_string());
    }
    if let Some(seg) = &segment {
        // Segment tail (`segment-args.ts::buildSegmentArgs`): closed GOP so
        // the piece starts on a key frame and ends cleanly, no audio, and
        // MPEG-TS with timestamps pinned to the segment's place on the
        // output frame grid (2 s base + startFrame/fps) so the join is a
        // plain append of in-band-parameter-set streams. No faststart:
        // that is an MP4-only final-container flag.
        if !is_x265 {
            args.push("-flags".to_string());
            args.push("+cgop".to_string());
        } else {
            args.push("-x265-params".to_string());
            args.push("open-gop=0:log-level=error".to_string());
        }
        args.push("-an".to_string());
        args.push("-f".to_string());
        args.push("mpegts".to_string());
        args.push("-muxdelay".to_string());
        args.push("0".to_string());
        args.push("-muxpreload".to_string());
        args.push("0".to_string());
        args.push("-output_ts_offset".to_string());
        args.push(segment_ts_offset(seg.start_frame, frame_rate));
    } else {
        // Audio (only with an audio input; `-c:a` with no audio stream would
        // be a no-op for ffmpeg, but emitting it only here keeps video-only
        // argv honest).
        if audio_wav_path.is_some() {
            args.push("-c:a".to_string());
            args.push("aac".to_string());
            if let Some(kbps) = audio_bitrate_kbps {
                args.push("-b:a".to_string());
                args.push(format!("{kbps}k"));
            }
        }
        args.push("-movflags".to_string());
        args.push("+faststart".to_string());
    }
    args.push("-progress".to_string());
    args.push("pipe:2".to_string());
    args.push("-nostats".to_string());
    args.push(output_path);

    Ok(args)
}

// ---------------------------------------------------------------------------
// Tests (the pure core; the Electron expectations they pin are in
// apps/desktop/test/build-args.test.ts).
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn base_ctx() -> Value {
        json!({
            "settings": {
                "codec": "h264",
                "format": "mp4",
                "hdr": "none",
                "colorDepth": 8,
                "quality": 80,
                "encodeMode": "balanced",
                "keyframeInterval": 60,
                "bitrateMode": "cbr",
                "audioSettings": { "format": "aac", "bitrate": 192, "sampleRate": 48000, "channels": 2 }
            },
            "project": {},
            "outputPath": "/tmp/out.mp4",
            "jobId": "job-1",
            "width": 1920,
            "height": 1080,
            "frameRate": 30,
            "totalFrames": 900,
            "audioWavPath": "/tmp/audio.wav"
        })
    }

    fn pair(args: &[String], flag: &str, value: &str) -> bool {
        args.windows(2).any(|w| w[0] == flag && w[1] == value)
    }

    #[test]
    fn default_h264_argv_matches_electron_shape() {
        let args = build_args(&base_ctx()).expect("default ctx builds");
        // Pipe input first (rawvideo rgba at ctx geometry/rate).
        assert_eq!(args.first().map(String::as_str), Some("-y"));
        assert!(pair(&args, "-f", "rawvideo"));
        assert!(pair(&args, "-pix_fmt", "rgba"));
        assert!(pair(&args, "-s", "1920x1080"));
        assert!(pair(&args, "-r", "30"));
        assert!(pair(&args, "-thread_queue_size", "64"));
        assert!(pair(&args, "-i", "pipe:0"));
        assert!(pair(&args, "-i", "/tmp/audio.wav"));
        // SDR colour pipeline (Electron COLOR_PIPELINE_ARGS, verbatim).
        assert!(pair(&args, "-vf", "scale=out_color_matrix=bt709:out_range=tv"));
        assert!(pair(&args, "-colorspace", "bt709"));
        assert!(pair(&args, "-color_range", "tv"));
        // Software CRF encode: quality 80 balanced -> crf 22, preset fast.
        assert!(pair(&args, "-c:v", "libx264"));
        assert!(pair(&args, "-threads", "0"));
        assert!(pair(&args, "-crf", "22"));
        assert!(pair(&args, "-preset", "fast"));
        assert!(pair(&args, "-g", "60"));
        assert!(pair(&args, "-pix_fmt", "yuv420p"));
        assert!(!args.iter().any(|a| a == "-tag:v"));
        // Audio, faststart, progress, output last.
        assert!(pair(&args, "-c:a", "aac"));
        assert!(pair(&args, "-b:a", "192k"));
        assert!(pair(&args, "-movflags", "+faststart"));
        assert!(pair(&args, "-progress", "pipe:2"));
        assert!(args.iter().any(|a| a == "-nostats"));
        assert_eq!(args.last().map(String::as_str), Some("/tmp/out.mp4"));
    }

    #[test]
    fn h265_uses_libx265_crf_and_hvc1_tag() {
        let mut ctx = base_ctx();
        ctx["settings"]["codec"] = json!("h265");
        let args = build_args(&ctx).expect("h265 ctx builds");
        assert!(pair(&args, "-c:v", "libx265"));
        // qualityToCrf x265 bounds [30, 18] at quality 80 -> round(22.8) = 23.
        assert!(pair(&args, "-crf", "23"));
        assert!(pair(&args, "-tag:v", "hvc1"));
    }

    #[test]
    fn no_audio_wav_means_video_only_argv() {
        let mut ctx = base_ctx();
        ctx["audioWavPath"] = Value::Null;
        let args = build_args(&ctx).expect("video-only ctx builds");
        assert!(pair(&args, "-i", "pipe:0"));
        assert!(!args.iter().any(|a| a == "-c:a"));
        assert!(!args.iter().any(|a| a == "aac"));
    }

    #[test]
    fn unsupported_codec_container_and_hdr_are_rejected() {
        let mut ctx = base_ctx();
        ctx["settings"]["codec"] = json!("vp9");
        let err = build_args(&ctx).expect_err("vp9 must be rejected");
        assert!(err.contains("unsupported codec 'vp9' yet"), "{err}");

        let mut ctx = base_ctx();
        ctx["settings"]["format"] = json!("mov");
        let err = build_args(&ctx).expect_err("mov must be rejected");
        assert!(err.contains("unsupported container 'mov' yet"), "{err}");

        let mut ctx = base_ctx();
        ctx["settings"]["hdr"] = json!("pq");
        let err = build_args(&ctx).expect_err("HDR must be rejected");
        assert!(err.contains("unsupported HDR 'pq' yet"), "{err}");

        let mut ctx = base_ctx();
        ctx["settings"]["colorDepth"] = json!(10);
        let err = build_args(&ctx).expect_err("10-bit must be rejected");
        assert!(err.contains("unsupported colorDepth 10 yet"), "{err}");
    }

    #[test]
    fn unsupported_rate_control_and_missing_output_are_rejected() {
        let mut ctx = base_ctx();
        ctx["settings"]["rateControl"] = json!("vbr");
        let err = build_args(&ctx).expect_err("vbr must be rejected");
        assert!(err.contains("unsupported rate control 'vbr' yet"), "{err}");

        let mut ctx = base_ctx();
        ctx.as_object_mut()
            .expect("ctx is an object")
            .remove("outputPath");
        let err = build_args(&ctx).expect_err("missing outputPath must be rejected");
        assert!(err.contains("ctx.outputPath"), "{err}");
    }

    fn segment_ctx() -> Value {
        let mut ctx = base_ctx();
        ctx["settings"]["segmentWindow"] = json!({
            "startFrame": 360, "endFrame": 540, "role": "video"
        });
        ctx["segment"] = json!({
            "sessionId": "sess-1", "index": 2, "startFrame": 360, "endFrame": 540
        });
        ctx["outputPath"] = json!("/sess/segment-0002.ts");
        ctx["totalFrames"] = json!(180);
        ctx
    }

    #[test]
    fn segment_ctx_builds_mpegts_video_only_argv() {
        // audioWavPath is present in base_ctx and must be ignored.
        let args = build_args(&segment_ctx()).expect("segment ctx builds");
        assert!(pair(&args, "-i", "pipe:0"));
        assert!(!args.iter().any(|a| a == "/tmp/audio.wav"));
        assert!(!args.iter().any(|a| a == "-c:a"));
        assert!(!args.iter().any(|a| a == "-movflags"));
        // Closed GOP + MPEG-TS pinned to the frame grid (2 + 360/30 = 14s).
        assert!(pair(&args, "-flags", "+cgop"));
        assert!(pair(&args, "-an", "-f"));
        assert!(pair(&args, "-f", "mpegts"));
        assert!(pair(&args, "-muxdelay", "0"));
        assert!(pair(&args, "-muxpreload", "0"));
        assert!(pair(&args, "-output_ts_offset", "14.000000"));
        assert!(pair(&args, "-progress", "pipe:2"));
        assert_eq!(args.last().map(String::as_str), Some("/sess/segment-0002.ts"));
    }

    #[test]
    fn segment_ctx_h265_uses_closed_gop_x265_params() {
        let mut ctx = segment_ctx();
        ctx["settings"]["codec"] = json!("h265");
        let args = build_args(&ctx).expect("h265 segment ctx builds");
        assert!(pair(&args, "-c:v", "libx265"));
        assert!(pair(&args, "-x265-params", "open-gop=0:log-level=error"));
        assert!(pair(&args, "-tag:v", "hvc1"));
        assert!(!args.iter().any(|a| a == "+cgop"));
    }

    #[test]
    fn segment_window_without_segment_ctx_is_still_rejected() {
        let mut ctx = base_ctx();
        ctx["settings"]["segmentWindow"] = json!({
            "startFrame": 0, "endFrame": 180, "role": "video"
        });
        let err = build_args(&ctx).expect_err("segmentWindow alone must be rejected");
        assert!(err.contains("unsupported segmentWindow yet"), "{err}");
    }

    #[test]
    fn segment_ctx_mismatch_and_malformed_are_rejected() {
        let mut ctx = segment_ctx();
        ctx["settings"]["segmentWindow"]["startFrame"] = json!(300);
        let err = build_args(&ctx).expect_err("disagreeing window must be rejected");
        assert!(err.contains("disagrees with settings.segmentWindow.startFrame"), "{err}");

        let mut ctx = segment_ctx();
        ctx["settings"]["segmentWindow"]["role"] = json!("audio");
        let err = build_args(&ctx).expect_err("audio role must be rejected");
        assert!(err.contains("role 'audio'"), "{err}");

        let mut ctx = segment_ctx();
        ctx["segment"].as_object_mut().expect("segment object").remove("startFrame");
        let err = build_args(&ctx).expect_err("missing startFrame must be rejected");
        assert!(err.contains("ctx.segment.startFrame is required"), "{err}");

        let mut ctx = segment_ctx();
        ctx["settings"]["codec"] = json!("prores");
        let err = build_args(&ctx).expect_err("prores segment must be rejected");
        assert!(err.contains("unsupported codec 'prores' yet"), "{err}");
    }

    #[test]
    fn segment_ts_offset_matches_electron_grid() {
        // TS_BASE_SECONDS + frameTime: 2s at segment 0, exact NTSC rational.
        assert_eq!(segment_ts_offset(0, 30.0), "2.000000");
        assert_eq!(segment_ts_offset(180, 30.0), "8.000000");
        assert_eq!(segment_ts_offset(30000, 30000.0 / 1001.0), "1003.000000");
    }

    #[test]
    fn caption_sidecar_with_audio_maps_input_2_as_mov_text() {
        let mut ctx = base_ctx();
        ctx["settings"]["captions"] = json!({
            "tracks": [{ "captionTrackId": "", "burnIn": true, "sidecar": "none", "embedded": "subtitle" }]
        });
        ctx["captionSidecarPath"] = json!("/tmp/captions.srt");
        ctx["captionLanguage"] = json!("eng");
        let args = build_args(&ctx).expect("caption sidecar ctx builds");
        // Inputs: pipe:0 (0), mixdown WAV (1), sidecar (2); maps pin all three.
        assert!(pair(&args, "-i", "/tmp/captions.srt"));
        let joined = args.join(" ");
        assert!(
            joined.contains(
                "-map 0:v:0 -map 1:a:0 -map 2:0 -c:s:0 mov_text -metadata:s:s:0 language=eng"
            ),
            "{joined}"
        );
        // The sidecar input precedes the output options; output path stays last.
        let sidecar_at = args
            .iter()
            .position(|a| a == "/tmp/captions.srt")
            .expect("sidecar input present");
        let encode_at = args
            .iter()
            .position(|a| a == "-c:v")
            .expect("-c:v present");
        assert!(sidecar_at < encode_at, "{joined}");
        assert_eq!(args.last().map(String::as_str), Some("/tmp/out.mp4"));
    }

    #[test]
    fn caption_sidecar_without_audio_maps_input_1_and_defaults_language_und() {
        let mut ctx = base_ctx();
        ctx["audioWavPath"] = Value::Null;
        ctx["captionSidecarPath"] = json!("/tmp/captions.srt");
        let args = build_args(&ctx).expect("video-only caption ctx builds");
        let joined = args.join(" ");
        // No WAV: the sidecar is input 1, and no audio map/codec is emitted.
        assert!(
            joined.contains("-map 0:v:0 -map 1:0 -c:s:0 mov_text -metadata:s:s:0 language=und"),
            "{joined}"
        );
        assert!(!pair(&args, "-map", "2:0"), "{joined}");
        assert!(!args.iter().any(|a| a == "-c:a"), "{joined}");
    }

    #[test]
    fn caption_sidecar_bad_language_falls_back_to_und_and_bad_type_is_rejected() {
        let mut ctx = base_ctx();
        ctx["captionSidecarPath"] = json!("/tmp/captions.srt");
        ctx["captionLanguage"] = json!("english");
        let args = build_args(&ctx).expect("long language still builds");
        assert!(pair(&args, "-metadata:s:s:0", "language=und"));

        let mut ctx = base_ctx();
        ctx["captionSidecarPath"] = json!(42);
        let err = build_args(&ctx).expect_err("non-string sidecar must be rejected");
        assert!(err.contains("ctx.captionSidecarPath must be a string"), "{err}");

        let mut ctx = base_ctx();
        ctx["captionSidecarPath"] = json!("/tmp/captions.srt");
        ctx["captionLanguage"] = json!(42);
        let err = build_args(&ctx).expect_err("non-string language must be rejected");
        assert!(err.contains("ctx.captionLanguage must be a string"), "{err}");
    }

    #[test]
    fn caption_sidecar_in_segment_mode_is_rejected_not_dropped() {
        let mut ctx = segment_ctx();
        ctx["captionSidecarPath"] = json!("/tmp/captions.srt");
        let err = build_args(&ctx).expect_err("segment + sidecar must be rejected");
        assert!(
            err.contains("unsupported captionSidecarPath in segment mode yet"),
            "{err}"
        );
    }

    #[test]
    fn no_caption_sidecar_keeps_argv_without_maps() {
        let args = build_args(&base_ctx()).expect("default ctx builds");
        assert!(!args.iter().any(|a| a == "-map"), "{}", args.join(" "));
        assert!(!args.iter().any(|a| a == "mov_text"), "{}", args.join(" "));
    }

    #[test]
    fn thread_queue_size_matches_electron() {
        // apps/desktop/test/build-args.test.ts: 64 @1080p, 16 @4K, 4 @8K.
        assert_eq!(thread_queue_size(1920, 1080), 64);
        assert_eq!(thread_queue_size(3840, 2160), 16);
        assert_eq!(thread_queue_size(7680, 4320), 4);
    }
}
