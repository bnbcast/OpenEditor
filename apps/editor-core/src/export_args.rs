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
//!    totalFrames, audioWavPath?, captionSidecarPath?, captionLanguage?,
//!    captionBurnIn?, videoFilter?, loudnorm?, loudnormMeasured?,
//!    colorPrimaries?, colorTransfer?, colorSpace? }`.
//! `project`/`jobId`/`totalFrames` are
//! accepted and unused (the pipe keys jobs by id, ffmpeg counts frames, and
//! `TauriFFmpegBackend::start` rejects colour-managed/HDR before spawn;
//! `settings.hdr`/`colorDepth` are re-checked here regardless).
//!
//! SUPPORTED (the default path only): SDR 8-bit, `settings.format == "mp4"`
//! (whole-file and segment finals) or `"mkv"` (whole-file only; the format
//! string is trimmed/lowercased first, so `" MKV "` also matches),
//! `settings.codec` `"h264"` (libx264) or `"h265"`/`"hevc"` (libx265),
//! constant-quality (CRF) rate control, software encoders. Absent
//! `codec`/`format`/`quality`/`encodeMode` fall back to the Electron/
//! `DEFAULT_VIDEO_SETTINGS` defaults (h264/mp4/80/balanced). Anything else is
//! an honest `Err("unsupported ... yet: ...")` -- never a guessed argv: other
//! codecs (av1/vp9/prores/dnxhr/broadcast), other containers
//! (whole-file mov/webm/mxf, or mkv in segment mode), HDR
//! (`settings.hdr` pq/hlg) or `colorDepth` != 8,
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
//! duplicate the track) rather than ignored. A sidecar with an mkv
//! whole-file export is likewise rejected (named error: caption sidecar
//! requires mp4) -- `mov_text` is never silently muxed into Matroska.
//!
//! CAPTION BURN-IN: opt-in strict-bool `ctx.captionBurnIn` (absent/null/
//! `false` = off, byte-identical baseline argv; any other type is an
//! `Err` naming the key). When `true`, `ctx.captionSidecarPath` (ASS from
//! the native editor, or SRT) is NOT added as an `-i` input and NOT muxed:
//! no sidecar whitelist pair, no pinned `-map`/`mov_text`, no language
//! metadata (`captionLanguage` is still type-validated, just not emitted).
//! Instead `,subtitles='<escaped>'` is appended LAST to the single pinned
//! `-vf` value (after `scale=...` and any valid `videoFilter`), so libass
//! draws the cues over the scaled/graded picture. `force_style` is never
//! emitted: for ASS input the file's `[V4+ Styles]` line is authoritative,
//! and a builder-level override would be a second source of truth.
//! `captionBurnIn=true` without a present/non-blank sidecar is an `Err`
//! naming both keys; in segment mode it is likewise rejected (segments are
//! video-only MPEG-TS pieces whose frames start at 0 while cue times are
//! timeline-absolute). The design scopes burn-in to whole-file MP4 and
//! does not define an mkv shape, so mkv + burn-in is rejected here
//! (`caption burn-in requires mp4`) rather than guessed -- mirroring the
//! sidecar's mkv rejection above. Path escaping follows the empirically
//! verified rule (design §5.2): `\` -> `/`, then `:` -> `\:`, wrapped in
//! single quotes (see `subtitles_filter_arg`); a path containing `'`, a
//! control character or `://` is rejected with an `Err` naming
//! `ctx.captionSidecarPath` (an apostrophe cannot be represented safely
//! in the filter argument).
//!
//! LOUDNORM (T1374; measured Phase 2): opt-in strict-bool `ctx.loudnorm`
//! (absent/null/`false` = off, byte-identical baseline argv; any other
//! type is an `Err` naming the key, like `captionBurnIn`). When `true`
//! in a whole-file export with a mixdown WAV, the builder emits its
//! only `-af` argument -- `-af loudnorm=I=-16:TP=-1.5:LRA=11:linear=true`
//! -- in the whole-file audio block immediately before `-c:a aac`
//! (after the video encode args, before the container tail and
//! `outputPath`), so the decoded WAV audio is filtered before the AAC
//! encode. There was no pre-existing audio filter chain to compose
//! with (the WAV was re-encoded with `-c:a aac` (+ `-b:a`) and no
//! `-af`), so the emitted chain is exactly that one filter. This is a
//! dynamic SINGLE-PASS approximation: `ctx.loudnorm` never claims
//! measured results (measuring remains runner-level work, T1230).
//! Whole-file only: in segment mode it is rejected (`unsupported
//! loudnorm in segment mode yet`), mirroring caption burn-in --
//! segments are video-only (`-an`, no audio input even when
//! `audioWavPath` is set; the session WAV is muxed at join), and
//! normalizing per chunk would measure loudness piece by piece.
//! `loudnorm=true` without a present/non-blank `audioWavPath` is
//! likewise an `Err` naming both keys (there is no audio stream to
//! filter; a dangling `-af` must not be emitted or silently dropped).
//! Unlike burn-in/sidecar captions, mkv is allowed: `-af` is a
//! container-agnostic output option and the audio is still AAC, so
//! the matroska tail (`-f matroska`) is unaffected.
//!
//! MEASURED LOUDNORM (Phase 2, `ctx.loudnormMeasured`): an opt-in
//! nested object `{ inputI, inputTp, inputLra, inputThresh,
//! targetOffset }` -- the five finite numbers a runner measured on
//! the mixdown WAV (field-for-field `audio_probe::LoudnormStats`),
//! applied inside this single encode instead of a separate WAV-apply
//! pass. Absent/null = measured mode off (with `loudnorm` also
//! absent/null/`false`, the byte-identical baseline argv). Present it
//! must be an object with all five fields as finite numbers: a
//! missing, non-numeric (string numbers rejected) or non-finite
//! field, or `inputLra < 0` (a loudness range cannot be negative;
//! other range policy stays ffmpeg's), is an `Err` naming
//! `ctx.loudnormMeasured.<field>`; a non-object is an `Err` naming
//! `ctx.loudnormMeasured`. Unknown extra keys inside the object are
//! IGNORED -- the policy of this file's other strict extractors
//! (`validate_segment_ctx` reads only `index`/`startFrame`/
//! `endFrame`, ignoring `sessionId` et al.; `validate_export_ctx`
//! reads only its named keys), so unread keys never change argv.
//! `loudnormMeasured` and `loudnorm=true` are MUTUALLY EXCLUSIVE
//! (both supplied is an `Err` naming both keys): the bool selects
//! the single-pass chain above, the object selects the measured
//! chain below, and measured alone (`loudnorm` absent/null/`false`)
//! is the measured request -- neither mode is combined or guessed.
//! Measured mode is whole-file only exactly like the bool (segment
//! mode is an `Err`, `unsupported loudnormMeasured in segment mode
//! yet`, even though the segment fixture WAV is present), requires a
//! present/non-blank `audioWavPath` (an `Err` naming both keys), and
//! allows mkv. When valid, the builder's only `-af` (same site as
//! above) is
//! `-af loudnorm=I=-16:TP=-1.5:LRA=11:measured_I=<inputI>:measured_TP=<inputTp>:measured_LRA=<inputLra>:measured_thresh=<inputThresh>:offset=<targetOffset>:linear=true`
//! immediately before `-c:a aac`, each number rendered by
//! `audio_probe::fmt_f64` -- the same template and rendering as
//! `audio_probe::build_loudnorm_apply_args`, so the filter string is
//! byte-identical to that builder's for the same measured stats.
//!
//! PARTIAL HDR COLOUR METADATA (MIGRATION 3.10.7): opt-in strict
//! `ctx.colorPrimaries` / `ctx.colorTransfer` / `ctx.colorSpace`
//! (absent/null per key = that key off; all three absent/null is the
//! byte-identical baseline argv). Present, a key must be a string in
//! the allowed ffmpeg enum subset below (trimmed and lowercased
//! first, mirroring the `settings.format` normalization; any other
//! value or type is an `Err` naming `ctx.<key>` and the supplied
//! value): primaries (`-color_primaries`): `bt709`/`bt2020`/
//! `smpte170m`; transfer (`-color_trc`): `bt709`/`bt2020_10`/
//! `bt2020_12`/`arib-std-b67`/`smpte2084`/`linear`; space
//! (`-colorspace`): `bt709`/`bt2020nc`/`bt2020c`/`smpte170m`.
//! Emission is whole-file only (mp4 or mkv): in the whole-file
//! branch, after the shared video codec args (`-c:v` ...
//! `-pix_fmt yuv420p`, plus `-tag:v hvc1` when present) and before
//! the audio args / container tail, the builder emits
//! `-color_primaries <v>` / `-color_trc <v>` / `-colorspace <v>` for
//! each supplied key (in that order). The baseline `bt709` pair for
//! a supplied key is suppressed at the early SDR tag site (after
//! `-vf`), so each flag appears exactly once and ffmpeg sees the
//! supplied value rather than a duplicate. This is metadata tagging
//! only: it does not lift the SDR 8-bit gates above (`settings.hdr`
//! pq/hlg and `colorDepth` != 8 are still rejected, and the encode
//! stays `yuv420p`). Segment mode rejects any supplied key
//! (`unsupported ctx.<key> in segment mode yet`, whole-file only),
//! mirroring loudnorm: segments are video-only MPEG-TS pieces whose
//! mp4/mov final is a stream-copy join performed outside this
//! builder (with no join argv here to reassert the metadata), so
//! per-segment tagging could be lost silently at join.
//!
//! VIDEO FILTER (T763): opt-in `ctx.videoFilter` (camelCase, like
//! `audioWavPath`/`captionSidecarPath` here and the
//! `editor_core_ctx_for_settings` keys `outputPath`/`totalFrames` in
//! the native export queue; the alias `extraFilters` is deliberately
//! NOT read, so there is exactly one spelling) -- a trimmed, non-empty
//! ffmpeg filter-chain fragment such as the native effects chain
//! `eq=brightness=0.25:contrast=1.2,gblur=sigma=4`. When valid it is
//! appended to the pinned SDR scale as ONE `-vf` argument,
//! `scale=out_color_matrix=bt709:out_range=tv,<videoFilter>`, in both
//! whole-file and segment mode (segments must carry the same effects
//! to join cleanly). Validation is charset-only, not filter
//! semantics: ASCII letters/digits and `_ = . , : ( ) -` plus space.
//! Control characters (newline, tab, NUL, ...) and any other character
//! (e.g. `;`, `'`, `/`, `[`), or a leading `-`, make the value invalid.
//! Invalid, blank, null or non-string values are IGNORED (never an
//! error): the `-vf` argument stays byte-identical to the no-filter
//! default, unlike `audioWavPath`/`captionSidecarPath` which reject
//! non-string values. The value travels as a single argv entry (no
//! shell), so this is a sanity filter, not shell quoting; a
//! charset-valid but unknown ffmpeg filter still fails at spawn.
//!
//! PROTOCOL WHITELIST (T858; T850 residual for the queued path): every
//! `-i` this builder emits is immediately preceded by
//! `-protocol_whitelist file,pipe`. The native builder got that pair in
//! T850, but queued exports spawn THIS builder's argv, so it needs the
//! same hardening. The pair is repeated before EACH `-i` (input options
//! are per-input in ffmpeg: the first input's whitelist alone would not
//! necessarily cover the next input). The `-i` sites are: the rawvideo
//! `pipe:0` input (always -- there is no mode without an `-i`, and no
//! pure-pipe mode without one either: `pipe:0` itself carries the pair,
//! which its `pipe` entry permits), the optional whole-file mixdown WAV
//! (`ctx.audioWavPath`), and the optional whole-file caption sidecar
//! (`ctx.captionSidecarPath`, mux case only -- burn-in adds no `-i`, see
//! CAPTION BURN-IN above). Segment mode therefore carries exactly
//! one pair (pipe only: the WAV is ignored and a sidecar is rejected
//! there). Byte-compat: the argv changes for ALL consumers -- notably
//! `desktop-tauri`, whose thin wrapper delegates here and whose spawn
//! (`export_start_pipe` / `segment_spawn`) passes the argv verbatim
//! (it only requires a `pipe:0` element, which is unchanged). That is
//! strictly safer and compatible for desktop's inputs, which are only
//! `pipe:0` plus local temp files (mixdown WAV, caption `.srt`): the
//! `file`/`pipe` entries permit exactly those, and a caller-supplied
//! URL or other non-file protocol is now refused by ffmpeg instead of
//! fetched -- intended, and no in-tree caller emits such an input.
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
//! container may be mp4 or mov (the segment muxer overrides it). mkv
//! finals are deliberately single-encode-only here: segment mode with
//! format mkv is rejected (future parallel-MKV would need the segment
//! plan, the join, and this builder changed together), and
//! `settings.segmentWindow` is accepted when it agrees with `ctx.segment`
//! (the engine sets it) but still rejected without `ctx.segment`, so a
//! whole-file caller cannot silently encode one window. ProRes segments
//! (`.mov`) stay unsupported here: the codec subset above rejects
//! `prores` in both modes, exactly as the whole-file builder does.
//!
//! SEGMENT CTX VALIDATION (T899): `validate_segment_ctx` is the single
//! strict extractor for `ctx.segment` (`index`/`startFrame` required,
//! `endFrame` optional -- the only keys this builder reads; see its doc
//! for the validation table). It rejects, naming the field, strings,
//! booleans, fractional/negative numbers and values > u64::MAX for any
//! of the three keys. Behaviour change: a malformed optional `endFrame`
//! (e.g. `"540"`) and overflowing frames previously built garbage argv
//! (dropped end / saturated `u64`); they now return `Err`.
//!
//! EXPORT CTX VALIDATION (T1015): `validate_export_ctx` is the single
//! strict extractor for the whole-export geometry/timing/output keys
//! (`width`/`height`/`frameRate` from ctx first, falling back to
//! `settings.*`; `outputPath` from ctx only; `totalFrames` optional --
//! see its doc for the validation table). `build_args` delegates to it
//! at its single geometry extraction point, so the builder's errors for
//! those fields are unchanged (same field-naming strings) and valid
//! argv is byte-identical. Behaviour changes inherited from the
//! validator: a malformed `ctx.totalFrames` (previously never read, so
//! silently ignored) now returns `Err`, and a width/height above
//! `u32::MAX` (previously formatted into argv) now returns `Err`.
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
//! | SDR `COLOR_PIPELINE_ARGS` | verbatim `-vf scale=out_color_matrix=bt709:out_range=tv` + bt709/tv tags (+`,<ctx.videoFilter>` in the same single arg when valid; see VIDEO FILTER above) |
//! | `pixelFormatForPlan` (h264/h265) | `-pix_fmt yuv420p`; hevc/h265 adds `-tag:v hvc1` for mp4/mov only (suppressed for mkv) |
//! | `threadQueueSize(w, h)` | same 512 MiB-budget clamp, 4..64 |
//! | `-y` + rawvideo rgba pipe input | verbatim `-y -f rawvideo -pix_fmt rgba -s WxH -r FPS -thread_queue_size N -protocol_whitelist file,pipe -i pipe:0` |
//! | `audioWavPath` (temp WAV, always present on Electron) | `-protocol_whitelist file,pipe -i ctx.audioWavPath` only when present/non-empty (video-only export otherwise) |
//! | `captionInputs` (SRT -> mov_text, Electron `captionMuxArgs`) | `-protocol_whitelist file,pipe -i ctx.captionSidecarPath` when present/non-empty (whole-file MP4 only), then `-map 0:v:0` (+ `-map <wav>:a:0` with audio) `-map <sidecar>:0 -c:s:0 mov_text -metadata:s:s:0 language=<ctx.captionLanguage if 3 lowercase letters, else und>` |
//! | `captionBurnIn` (opt-in strict bool; no Electron equivalent) | when `true` (whole-file MP4 only): sidecar NOT muxed (no `-i`/`-map`/`mov_text`/language metadata); the single `-vf` gains `,subtitles='<escaped sidecar path>'` LAST (after any `videoFilter`; no `force_style`) |
//! | `audioCodecFor` mp4/mkv -> aac; `audioBitrateKbps` clamped 32..512 | `-c:a aac` (+ `-b:a Nk` when `audioSettings.bitrate` set), with an audio input only |
//! | `loudnorm` (opt-in strict bool; no Electron equivalent) | when `true` and no `loudnormMeasured` (whole-file mp4 or mkv, WAV required; segment mode rejected): `-af loudnorm=I=-16:TP=-1.5:LRA=11:linear=true` immediately before `-c:a aac` -- single-pass dynamic approximation; measuring remains runner-level (T1230) |
//! | `loudnormMeasured` (opt-in measured object `{inputI,inputTp,inputLra,inputThresh,targetOffset}`; mutually exclusive with `loudnorm=true`) | when present with all five finite numbers (whole-file mp4 or mkv, WAV required; segment mode rejected): `-af loudnorm=I=-16:TP=-1.5:LRA=11:measured_I=<inputI>:measured_TP=<inputTp>:measured_LRA=<inputLra>:measured_thresh=<inputThresh>:offset=<targetOffset>:linear=true` immediately before `-c:a aac`, numbers via `audio_probe::fmt_f64` |
//! | `colorPrimaries`/`colorTransfer`/`colorSpace` (opt-in strict strings, each absent/null = baseline `bt709` tag; MIGRATION 3.10.7 partial HDR) | when present (whole-file mp4 or mkv only; segment mode rejected): `-color_primaries X` / `-color_trc Y` / `-colorspace Z` after the video codec args and before the audio args / container tail, replacing the baseline `bt709` pair for that key (see PARTIAL HDR COLOUR METADATA above) |
//! | mp4 -> `-movflags +faststart`, no `-f` (`explicitMuxerArgs`); mkv -> `-f matroska`, no `-movflags` | mp4 verbatim (muxer inferred from the .mp4 output path); mkv explicit muxer before `outputPath` (mirrors native `export.rs`), output extension not consulted |
//! | `-progress pipe:2` (`ExportJob` parses stderr) | `-progress pipe:2 -nostats` (`-nostats` is the Tauri addition: keeps stats chatter out of the progress stream) |
//! | `outputPath` last | verbatim, last |
//!
//! Example (h264, 1920x1080@30, quality 80, balanced, keyframe 60, audio):
//! `-y -f rawvideo -pix_fmt rgba -s 1920x1080 -r 30 -thread_queue_size 64
//!  -protocol_whitelist file,pipe -i pipe:0
//!  -protocol_whitelist file,pipe -i <wav>
//!  -vf scale=out_color_matrix=bt709:out_range=tv
//!  -colorspace bt709 -color_primaries bt709 -color_trc bt709 -color_range tv
//!  -c:v libx264 -threads 0 -crf 22 -preset fast -g 60 -pix_fmt yuv420p
//!  -c:a aac -b:a 192k -movflags +faststart -progress pipe:2 -nostats <out.mp4>`
//!
//! The mkv whole-file variant of that example differs only in the tail:
//! `-f matroska` in place of `-movflags +faststart` (and no `-tag:v hvc1`
//! for x265), with `<out.mkv>` still last.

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
///
/// T1502: the NTSC pairs come from the canonical
/// `crate::join_args::NTSC_RATES` table (converted to `f64` -- exact for
/// these small ints), in the same order and with the same tolerance; the
/// fallback below is intentionally NOT shared with `join_args`' version
/// (this one keeps `fps * 1000.0` unrounded, with no positivity gate).
fn exact_frame_rate(fps: f64) -> (f64, f64) {
    for &(num, den) in &crate::join_args::NTSC_RATES {
        let (num, den) = (num as f64, den as f64);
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

/// Validated `ctx.segment` (T81; strict extraction T899): one video-only
/// piece of a parallel export, as extracted by [`validate_segment_ctx`].
///
/// Field mapping -- adapted to the keys the builder actually reads, which
/// are the only keys any producer sends (`TauriSegmentBackend` sends
/// `{ sessionId, index, startFrame, endFrame }` and rewrites
/// `ctx.totalFrames` to this segment's frame count; this builder reads
/// neither `sessionId` nor `totalFrames`). In particular there is NO
/// segment-count/"total" key in the ctx, so this spec carries no `total`
/// field and there is no `index < total` check to make -- inventing a
/// required count would reject every real segment ctx (and the test
/// fixture, which is valid). `frame_count` is the count the builder can
/// derive: `end_frame - start_frame` when `end_frame` is present.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SegmentSpec {
    /// `ctx.segment.index` (required): the segment's index in its session.
    pub index: u64,
    /// `ctx.segment.startFrame` (required): first frame of this segment;
    /// drives the segment `-output_ts_offset`.
    pub start_frame: u64,
    /// `ctx.segment.endFrame` (optional, as the builder has always
    /// allowed): one past the last frame of this segment.
    pub end_frame: Option<u64>,
    /// `end_frame - start_frame` when `end_frame` is present, else `None`.
    /// `Some` values are always > 0 (validated).
    pub frame_count: Option<u64>,
}

/// One `ctx.segment.<key>` as a non-negative integer, or a field-naming
/// error. Absent/null yields `None` (the caller decides requiredness).
/// JSON unsigned integers pass exactly; integral floats (`360.0`) keep
/// the pre-T899 `as_f64` acceptance; strings, booleans, fractional or
/// negative numbers, and values that would saturate `u64` (> u64::MAX)
/// are rejected -- previously a string `endFrame` read as `None` via
/// `as_f64` and was silently dropped, and a huge frame saturated.
fn segment_int_value(segment: &Value, key: &str) -> Result<Option<u64>, String> {
    let Some(value) = field(segment, key) else {
        return Ok(None);
    };
    let err = || format!("ctx.segment.{key} must be a non-negative integer, got {value}");
    match value {
        Value::Number(n) => {
            if let Some(u) = n.as_u64() {
                return Ok(Some(u));
            }
            if let Some(f) = n.as_f64() {
                // 18446744073709551616.0 == 2^64 (one past u64::MAX): the
                // strict `<` keeps `f as u64` from saturating.
                if f.is_finite() && f >= 0.0 && f.fract() == 0.0 && f < 18446744073709551616.0 {
                    return Ok(Some(f as u64));
                }
            }
            Err(err())
        }
        _ => Err(err()),
    }
}

/// Strictly validate and extract `ctx.segment` (T899), the segment-mode
/// gate `build_args` runs before building any segment argv. Requires
/// `ctx.segment` to be present (whole-file callers simply do not call
/// this -- `build_args` branches on presence first, so absent/null
/// `segment` still means a whole-file export there).
///
/// Validation, every error naming the offending field:
///
/// | ctx key | required | rule |
/// | --- | --- | --- |
/// | `segment` | yes | an object (absent/null/non-object rejected) |
/// | `segment.index` | yes | non-negative integer (see `segment_int_value`) |
/// | `segment.startFrame` | yes | non-negative integer |
/// | `segment.endFrame` | no | non-negative integer when present (absent/null = `None`) |
/// | derived `frame_count` | -- | `endFrame > startFrame`, i.e. `frame_count > 0`, when `endFrame` present |
///
/// Behaviour change vs the pre-T899 inline parser: malformed values that
/// used to build garbage argv -- a string/fractional/negative `endFrame`
/// silently dropped, an overflowing frame saturated to `u64::MAX` -- now
/// return `Err`. Valid segment ctxs (including integral floats and a
/// missing `endFrame`) behave exactly as before.
pub fn validate_segment_ctx(ctx: &Value) -> Result<SegmentSpec, String> {
    let segment = field(ctx, "segment").ok_or_else(|| {
        "ctx.segment is required (object with index/startFrame)".to_string()
    })?;
    if !segment.is_object() {
        return Err("ctx.segment must be an object when present".to_string());
    }
    let index = segment_int_value(segment, "index")?
        .ok_or_else(|| "ctx.segment.index is required (non-negative integer)".to_string())?;
    let start_frame = segment_int_value(segment, "startFrame")?
        .ok_or_else(|| "ctx.segment.startFrame is required (non-negative integer)".to_string())?;
    let end_frame = segment_int_value(segment, "endFrame")?;
    let frame_count = match end_frame {
        Some(end) => {
            if end <= start_frame {
                return Err(format!(
                    "ctx.segment.endFrame ({end}) must be greater than startFrame ({start_frame})"
                ));
            }
            Some(end - start_frame)
        }
        None => None,
    };
    Ok(SegmentSpec {
        index,
        start_frame,
        end_frame,
        frame_count,
    })
}

/// Validated whole-export geometry/timing/output (T1015): the fields
/// `build_args` needs for the rawvideo pipe input and the output path,
/// as extracted by [`validate_export_ctx`].
///
/// Field mapping -- adapted to the keys the builder actually reads:
/// `ctx.width`/`ctx.height`/`ctx.frameRate` first (the T21
/// `TauriFfmpegArgsContext` copies, which are the snapped/resolved
/// ones), falling back to `settings.width`/`settings.height`/
/// `settings.frameRate` exactly as the builder's inline extraction did;
/// `ctx.outputPath` (no settings fallback); and `ctx.totalFrames`,
/// which the builder has never read for argv construction. The spec
/// carries the declared frame count for callers that need it, validated
/// when present; the argv remains independent of it, as before.
#[derive(Debug, Clone, PartialEq)]
pub struct ExportSpec {
    /// `ctx.width`, else `settings.width`: positive integer fitting `u32`.
    pub width: u32,
    /// `ctx.height`, else `settings.height`: positive integer fitting `u32`.
    pub height: u32,
    /// `ctx.frameRate`, else `settings.frameRate`: finite and > 0
    /// (fractional NTSC rates such as 29.97 are kept verbatim).
    pub frame_rate: f64,
    /// `ctx.totalFrames` when present and non-null, else `None`.
    /// Validated (non-negative integer) but unused by `build_args`.
    pub total_frames: Option<u64>,
    /// `ctx.outputPath`: non-empty after trimming, preserved verbatim
    /// (the builder pushes it as the last argv element unchanged).
    pub output_path: String,
}

/// One present `ctx.totalFrames` as a non-negative integer, or a
/// field-naming error. Absent/null yields `None`. Mirrors
/// `segment_int_value`'s acceptance: JSON unsigned integers exactly,
/// integral floats (`900.0`) kept, strings, booleans, fractional or
/// negative numbers, and values > u64::MAX rejected. The builder never
/// read this key before T1015, so malformed values previously built
/// argv with the key silently ignored; they now return `Err`
/// (validated, still unused for argv construction).
fn export_total_frames_value(ctx: &Value) -> Result<Option<u64>, String> {
    let Some(value) = field(ctx, "totalFrames") else {
        return Ok(None);
    };
    let err = || format!("ctx.totalFrames must be a non-negative integer, got {value}");
    match value {
        Value::Number(n) => {
            if let Some(u) = n.as_u64() {
                return Ok(Some(u));
            }
            if let Some(f) = n.as_f64() {
                // 18446744073709551616.0 == 2^64 (one past u64::MAX): the
                // strict `<` keeps `f as u64` from saturating.
                if f.is_finite() && f >= 0.0 && f.fract() == 0.0 && f < 18446744073709551616.0 {
                    return Ok(Some(f as u64));
                }
            }
            Err(err())
        }
        _ => Err(err()),
    }
}

/// Strictly validate and extract the whole-export ctx (T1015), the
/// single extraction point `build_args` delegates to for its geometry,
/// timing and output values. Every error names the offending field.
///
/// | ctx key | required | rule |
/// | --- | --- | --- |
/// | `settings` | no (see below) | an object when present and non-null (the builder's own rule) |
/// | `width` | yes | positive integer, `ctx` first then `settings.width`, fitting `u32` |
/// | `height` | yes | positive integer, `ctx` first then `settings.height`, fitting `u32` |
/// | `frameRate` | yes | finite number > 0, `ctx` first then `settings.frameRate` |
/// | `outputPath` | yes | non-empty (after trim) string, `ctx` only, kept verbatim |
/// | `totalFrames` | no | non-negative integer when present (absent/null = `None`), `ctx` only |
///
/// Fallback/shadowing mirrors the builder's pre-T1015 inline extraction
/// exactly: a present-but-invalid ctx value does NOT fall back to a
/// valid settings value (e.g. `width: "1920"` with `settings.width:
/// 1920` is rejected), and the width/height/frameRate/outputPath error
/// strings are byte-identical to the builder's former inline messages,
/// in the same order (width, height, frameRate, outputPath). The
/// `settings` key itself is not required here: when `ctx` supplies
/// every fallback-capable field a settings-less ctx extracts fine for
/// standalone callers, while `build_args` keeps its own stricter gate
/// (`ctx.settings` present and an object) before delegating.
///
/// Behaviour changes vs the pre-T1015 inline extraction: a malformed
/// `ctx.totalFrames` (previously never read) now returns `Err` instead
/// of being silently ignored, and a width/height above `u32::MAX`
/// (previously formatted into the `-s` argv element) now returns
/// `Err` naming the field, because the spec carries `u32` dims. Valid
/// ctxs extract exactly the values the builder used, so its argv is
/// unchanged.
pub fn validate_export_ctx(ctx: &Value) -> Result<ExportSpec, String> {
    // Fallback container for width/height/frameRate: a present, non-null
    // `settings` must be an object (the builder's rule); an absent/null
    // one leaves only the ctx copies (see the doc above).
    let null_settings = Value::Null;
    let settings = match field(ctx, "settings") {
        Some(s) if s.is_object() => s,
        Some(_) => return Err("ctx.settings must be an object".to_string()),
        None => &null_settings,
    };
    // `positive_int` and the frameRate expression are the builder's
    // former inline extraction verbatim, error strings included.
    let width = positive_int(ctx, settings, "width")?;
    let width = u32::try_from(width).map_err(|_| {
        "ctx.width (or settings.width) must be a positive integer that fits in u32".to_string()
    })?;
    let height = positive_int(ctx, settings, "height")?;
    let height = u32::try_from(height).map_err(|_| {
        "ctx.height (or settings.height) must be a positive integer that fits in u32".to_string()
    })?;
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
    // Checked last so the builder-mirrored fields above keep their
    // pre-T1015 precedence; totalFrames validation is new (T1015).
    let total_frames = export_total_frames_value(ctx)?;
    Ok(ExportSpec {
        width,
        height,
        frame_rate,
        total_frames,
        output_path,
    })
}

/// `export-job.ts::threadQueueSize`: raw RGBA packets buffered for the pipe
/// input, bounded by a 512 MiB budget, clamped to 4..=64 packets.
fn thread_queue_size(width: u64, height: u64) -> u64 {
    let frame_bytes = ((width as u128) * (height as u128) * 4).max(1);
    let by_budget = (512u128 * 1024 * 1024) / frame_bytes;
    by_budget.clamp(4, 64) as u64
}

/// Validated opt-in `ctx.videoFilter` fragment (T763; see the module
/// header): the trimmed string when present, non-empty, not starting
/// with `-`, and using only `[A-Za-z0-9_=.,:()\- ]` -- which also
/// excludes every control character (newline, tab, NUL, ...). Absent,
/// null, blank, non-string or invalid values yield `None`, i.e. the
/// caller keeps the default `-vf` argv byte-identically (ignore,
/// never an error).
fn validated_video_filter(ctx: &Value) -> Option<String> {
    let trimmed = ctx.get("videoFilter")?.as_str()?.trim();
    if trimmed.is_empty() || trimmed.starts_with('-') {
        return None;
    }
    let charset_ok = trimmed.chars().all(|c| {
        c.is_ascii_alphanumeric()
            || matches!(c, '_' | '=' | '.' | ',' | ':' | '(' | ')' | '-' | ' ')
    });
    if charset_ok {
        Some(trimmed.to_string())
    } else {
        None
    }
}

/// Single-pass dynamic loudnorm chain for opt-in `ctx.loudnorm`
/// (T1374; see the module header's LOUDNORM section): the `-af` value
/// for the bool mode, applied to the decoded mixdown WAV before the
/// AAC encode. Measuring stays runner-level (T1230); this is the
/// one-invocation approximation. The measured mode's chain is built
/// by `crate::audio_probe::loudnorm_apply_filter` from the parsed stats.
const LOUDNORM_FILTER: &str = "loudnorm=I=-16:TP=-1.5:LRA=11:linear=true";

/// Validated measured loudnorm stats from `ctx.loudnormMeasured`
/// (Phase 2; see [`parse_loudnorm_measured`]): field-for-field the
/// `audio_probe::LoudnormStats` a runner measured on the mixdown WAV.
#[derive(Debug, Clone, Copy, PartialEq)]
struct LoudnormMeasured {
    /// `ctx.loudnormMeasured.inputI` (integrated loudness, LUFS).
    input_i: f64,
    /// `ctx.loudnormMeasured.inputTp` (true peak, dBTP).
    input_tp: f64,
    /// `ctx.loudnormMeasured.inputLra` (loudness range, LU; >= 0).
    input_lra: f64,
    /// `ctx.loudnormMeasured.inputThresh` (absolute gate threshold).
    input_thresh: f64,
    /// `ctx.loudnormMeasured.targetOffset` (gain offset to replay).
    target_offset: f64,
}

/// One required finite-number field of `ctx.loudnormMeasured`, or an
/// error naming `ctx.loudnormMeasured.<key>`. Absent/null counts as
/// missing (the builder's `field()` rule); strings (including string
/// numbers), booleans, arrays/objects and non-finite numbers are
/// rejected. Only `inputLra` carries an extra bound (checked by the
/// caller: `>= 0`); all other range policy stays ffmpeg's.
fn loudnorm_measured_number(measured: &Value, key: &str) -> Result<f64, String> {
    match field(measured, key) {
        Some(value) => value
            .as_f64()
            .filter(|n| n.is_finite())
            .ok_or_else(|| {
                format!(
                    "ctx.loudnormMeasured.{key} must be a finite number when present, got {value}"
                )
            }),
        None => Err(format!(
            "ctx.loudnormMeasured.{key} is required (finite number)"
        )),
    }
}

/// Strictly validate and extract opt-in `ctx.loudnormMeasured`
/// (Phase 2; see the module header's MEASURED LOUDNORM section).
/// Absent/null yields `None` (measured mode off, baseline argv);
/// present it must be an object carrying all five finite-number
/// fields, each error naming `ctx.loudnormMeasured.<field>`.
/// Unknown extra keys are IGNORED, following this file's other
/// strict extractors (`validate_segment_ctx` reads only
/// `index`/`startFrame`/`endFrame` and ignores `sessionId` et al.;
/// `validate_export_ctx` reads only its named keys) -- unread keys
/// never change argv. The caller checks the interaction with
/// `ctx.loudnorm` (mutually exclusive), segment mode, and the WAV.
fn parse_loudnorm_measured(ctx: &Value) -> Result<Option<LoudnormMeasured>, String> {
    let Some(measured) = field(ctx, "loudnormMeasured") else {
        return Ok(None);
    };
    if !measured.is_object() {
        return Err("ctx.loudnormMeasured must be an object when present".to_string());
    }
    let input_i = loudnorm_measured_number(measured, "inputI")?;
    let input_tp = loudnorm_measured_number(measured, "inputTp")?;
    let input_lra = loudnorm_measured_number(measured, "inputLra")?;
    if input_lra < 0.0 {
        return Err(format!(
            "ctx.loudnormMeasured.inputLra must be >= 0, got {input_lra}"
        ));
    }
    let input_thresh = loudnorm_measured_number(measured, "inputThresh")?;
    let target_offset = loudnorm_measured_number(measured, "targetOffset")?;
    Ok(Some(LoudnormMeasured {
        input_i,
        input_tp,
        input_lra,
        input_thresh,
        target_offset,
    }))
}

/// Partial HDR colour metadata choices (MIGRATION 3.10.7; see the
/// module header's PARTIAL HDR COLOUR METADATA section): the three
/// validated `ctx.color*` values, each `None` when absent/null (the
/// baseline `bt709` tag for that key is then kept).
#[derive(Debug, Clone, PartialEq, Eq)]
struct HdrColorMetadata {
    /// `ctx.colorPrimaries`, normalized to lowercase.
    primaries: Option<String>,
    /// `ctx.colorTransfer`, normalized to lowercase.
    transfer: Option<String>,
    /// `ctx.colorSpace`, normalized to lowercase.
    space: Option<String>,
}

/// Allowed `ctx.colorPrimaries` values (`-color_primaries`).
const COLOR_PRIMARIES_ALLOWED: &[&str] = &["bt709", "bt2020", "smpte170m"];
/// Allowed `ctx.colorTransfer` values (`-color_trc`).
const COLOR_TRANSFER_ALLOWED: &[&str] = &[
    "bt709",
    "bt2020_10",
    "bt2020_12",
    "arib-std-b67",
    "smpte2084",
    "linear",
];
/// Allowed `ctx.colorSpace` values (`-colorspace`).
const COLOR_SPACE_ALLOWED: &[&str] = &["bt709", "bt2020nc", "bt2020c", "smpte170m"];

/// One strict `ctx.color*` choice: absent/null yields `None`
/// (baseline); present it must be a string in `allowed` after
/// trimming and lowercasing (mirroring the `settings.format`
/// normalization), otherwise an `Err` naming `ctx.<key>` and the
/// supplied value.
fn parse_hdr_color_choice(
    ctx: &Value,
    key: &str,
    allowed: &[&str],
) -> Result<Option<String>, String> {
    match field(ctx, key) {
        None => Ok(None),
        Some(Value::String(s)) => {
            let normalized = s.trim().to_ascii_lowercase();
            if allowed.contains(&normalized.as_str()) {
                Ok(Some(normalized))
            } else {
                Err(format!(
                    "ctx.{key} {s:?} is unsupported: expected one of {}",
                    allowed.join(", ")
                ))
            }
        }
        Some(other) => Err(format!(
            "ctx.{key} {other} is unsupported: expected a string one of {}",
            allowed.join(", ")
        )),
    }
}

/// Strictly validate and extract the three opt-in partial-HDR keys
/// (MIGRATION 3.10.7). The caller checks the interaction with
/// segment mode (rejected there; see the module header).
fn parse_hdr_color_metadata(ctx: &Value) -> Result<HdrColorMetadata, String> {
    Ok(HdrColorMetadata {
        primaries: parse_hdr_color_choice(ctx, "colorPrimaries", COLOR_PRIMARIES_ALLOWED)?,
        transfer: parse_hdr_color_choice(ctx, "colorTransfer", COLOR_TRANSFER_ALLOWED)?,
        space: parse_hdr_color_choice(ctx, "colorSpace", COLOR_SPACE_ALLOWED)?,
    })
}

/// `subtitles='<escaped-path>'` filter fragment for caption burn-in
/// (design §5.2): the sidecar path with `\` -> `/`, then `:` -> `\:`,
/// wrapped in single quotes -- the shape probed against the bundled
/// ffmpeg, where a bare drive colon splits filter options and quoted
/// backslash separators are mangled by the filtergraph parser. Paths
/// containing `'`, a control character or `://` cannot be represented
/// safely (an apostrophe has no working escape inside the quotes, and
/// `://` would let the filter open a remote protocol) and are rejected
/// with an error naming `ctx.captionSidecarPath`. Pure string transform:
/// no I/O, so the native direct builder can reuse it (design §5.1.6).
pub fn subtitles_filter_arg(path: &str) -> Result<String, String> {
    if path.contains('\'')
        || path.contains("://")
        || path.chars().any(|c| c.is_control())
    {
        return Err(format!(
            "ctx.captionSidecarPath {path:?} cannot be used for caption burn-in: \
             paths containing a single quote, a control character or '://' cannot \
             be represented safely in the subtitles filter argument"
        ));
    }
    let escaped = path.replace('\\', "/").replace(':', "\\:");
    Ok(format!("subtitles='{escaped}'"))
}

// ---------------------------------------------------------------------------
// Entry points
// ---------------------------------------------------------------------------

/// Build the ffmpeg argv for `export_start_pipe` from T21's
/// `TauriFfmpegArgsContext` (the Electron default path only; see the module
/// header for the mapping table and the unsupported cases). Tauri-free
/// owned-value convenience over [`build_args`]; the desktop
/// tauri-command wrapper has this same signature and delegates here
/// via `build_args`. As there: `-protocol_whitelist file,pipe` precedes
/// every `-i` (T858; see the module header's PROTOCOL WHITELIST section),
/// so the returned argv differs from the pre-T858 argv for every consumer
/// by those pairs only -- desktop-tauri spawns it verbatim and its inputs
/// are `pipe:0` plus local files only, so it stays compatible.
pub fn export_build_args(ctx: Value) -> Result<Vec<String>, String> {
    build_args(&ctx)
}

/// Pure core of `export_build_args`: a pure function of the ctx `Value`
/// (no Tauri, no state, no I/O), so tests and non-Tauri shells call it
/// directly.
///
/// PROTOCOL WHITELIST (T858): `-protocol_whitelist file,pipe` immediately
/// precedes EVERY `-i` emitted below (the unconditional `pipe:0` input,
/// the optional whole-file WAV input, and the optional whole-file caption
/// sidecar input, mux case only -- `captionBurnIn` adds no input; segment
/// mode has only the pipe input). Input options
/// are per-input, so the pair repeats rather than appearing once.
/// Byte-compat: this changes the argv for all consumers (including
/// desktop-tauri, which delegates here and spawns the result verbatim);
/// `file,pipe` covers exactly the local-file/`pipe:0` inputs those
/// consumers use, so it is strictly safer with no behaviour change for
/// them. See the module header for the full note.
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

    // --- Segment ctx (T81), validated before the container/audio checks
    // it relaxes: a segment's muxer is MPEG-TS regardless of the final
    // container, and it carries no audio to validate. Absent/null means
    // a whole-file export; a present segment must pass
    // `validate_segment_ctx` (T899) or the build errors instead of
    // emitting garbage argv.
    let segment = if field(ctx, "segment").is_some() {
        Some(validate_segment_ctx(ctx)?)
    } else {
        None
    };

    // --- Container (settings default mp4; normalized trim+lowercase, like
    // the other format parsers, so " MKV " matches "mkv"). Whole-file
    // accepts mp4 or mkv; a segment joins into an mp4 or mov final, so
    // those pass here and `-f mpegts` (below) decides the segment's own
    // muxer. mkv finals are single-encode-only (G4): segment + mkv is
    // rejected with its own message rather than the whole-file one.
    let format = str_field(settings, "format")
        .unwrap_or("mp4")
        .trim()
        .to_ascii_lowercase();
    let is_mkv = format == "mkv";
    if segment.is_some() {
        if format != "mp4" && format != "mov" {
            return Err(format!(
                "unsupported container '{format}' yet: export_build_args segment mode \
                 supports only mp4 (and mov) finals; mkv is whole-file only"
            ));
        }
    } else if format != "mp4" && !is_mkv {
        return Err(format!(
            "unsupported container '{format}' yet: export_build_args supports only mp4 and mkv"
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

    // --- Geometry / timing / output (ctx first, settings as fallback),
    // extracted by the single validator (T1015) so `build_args` and
    // `validate_export_ctx` share one set of field-naming errors. Called
    // here, at the extraction point it replaces -- not at the top of
    // `build_args` -- so the codec/container/HDR/rate/encoder/segment
    // checks above keep their existing precedence and messages, and
    // valid argv is byte-identical. `total_frames` is validated by the
    // delegation but unused here: argv construction has never read
    // `ctx.totalFrames`.
    let ExportSpec {
        width: spec_width,
        height: spec_height,
        frame_rate,
        total_frames: _,
        output_path,
    } = validate_export_ctx(ctx)?;
    let width = u64::from(spec_width);
    let height = u64::from(spec_height);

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
    // Optional caption burn-in (`ctx.captionBurnIn`, strict bool; see the
    // module header's CAPTION BURN-IN section): absent/null/false keep the
    // byte-identical baseline (the sidecar muxes as a stream, as below).
    // When true the sidecar is burned in by the `subtitles` filter instead
    // of being muxed, so it needs a path -- and whole-file MP4 only. These
    // checks precede the mux sidecar's own segment/mkv rejections so a
    // burn-in request gets the burn-in-named error.
    let caption_burn_in: bool = match ctx.get("captionBurnIn") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => {
            return Err("ctx.captionBurnIn must be a boolean when present".to_string())
        }
    };
    let caption_burn_in_filter: Option<String> = if caption_burn_in {
        let sidecar = caption_sidecar_path.as_ref().ok_or_else(|| {
            "ctx.captionBurnIn requires ctx.captionSidecarPath (a non-blank \
             sidecar path string): set captionBurnIn=false or pass the sidecar \
             to burn in"
                .to_string()
        })?;
        if segment.is_some() {
            return Err(
                "unsupported captionBurnIn in segment mode yet: export_build_args \
                 builds video-only MPEG-TS segments; caption burn-in is \
                 whole-file MP4 only (cue timestamps are timeline-absolute \
                 while a segment run's frames start at 0)"
                    .to_string(),
            );
        }
        if is_mkv {
            return Err(
                "unsupported captionBurnIn for mkv yet: caption burn-in requires mp4 \
                 (whole-file MP4 only in this builder; export as mp4 or without \
                 caption burn-in)"
                    .to_string(),
            );
        }
        Some(subtitles_filter_arg(sidecar)?)
    } else {
        None
    };
    // Optional loudnorm (`ctx.loudnorm`, strict bool; see the module
    // header's LOUDNORM section): absent/null/false keep the
    // byte-identical baseline. When true it needs a whole-file audio
    // stream to filter: segment mode carries no audio (the session
    // WAV is muxed at join, and per-chunk normalization would measure
    // each piece separately), so reject it there like burn-in; and a
    // video-only export has no stream for `-af` to act on, so require
    // the mixdown WAV instead of emitting a dangling filter. mkv is
    // allowed (`-af` is container-agnostic; audio stays AAC).
    // Optional measured loudnorm (`ctx.loudnormMeasured`, Phase 2):
    // strictly parsed by `parse_loudnorm_measured`, and MUTUALLY
    // EXCLUSIVE with `loudnorm=true` (the bool selects the single-pass
    // chain, the object the measured chain -- supplying both is
    // contradictory input, named rather than guessed). Measured alone
    // inherits the bool's whole-file/WAV requirements under its own
    // key names; mkv is likewise allowed.
    let loudnorm: bool = match ctx.get("loudnorm") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err("ctx.loudnorm must be a boolean when present".to_string()),
    };
    let loudnorm_measured = parse_loudnorm_measured(ctx)?;
    if loudnorm && loudnorm_measured.is_some() {
        return Err(
            "ctx.loudnorm and ctx.loudnormMeasured are mutually exclusive: \
             loudnorm=true selects the single-pass chain, loudnormMeasured \
             selects the measured chain; set only one"
                .to_string(),
        );
    }
    if loudnorm {
        if segment.is_some() {
            return Err(
                "unsupported loudnorm in segment mode yet: export_build_args \
                 builds video-only MPEG-TS segments (the mixdown WAV is muxed \
                 at join, and per-chunk loudness normalization would measure \
                 each piece separately); loudnorm is whole-file only"
                    .to_string(),
            );
        }
        if audio_wav_path.is_none() {
            return Err(
                "ctx.loudnorm requires ctx.audioWavPath (a non-blank mixdown \
                 WAV): set loudnorm=false or pass the WAV to normalize"
                    .to_string(),
            );
        }
    }
    if loudnorm_measured.is_some() {
        if segment.is_some() {
            return Err(
                "unsupported loudnormMeasured in segment mode yet: \
                 export_build_args builds video-only MPEG-TS segments (the \
                 mixdown WAV is muxed at join, and per-chunk loudness \
                 normalization would measure each piece separately); \
                 loudnormMeasured is whole-file only"
                    .to_string(),
            );
        }
        if audio_wav_path.is_none() {
            return Err(
                "ctx.loudnormMeasured requires ctx.audioWavPath (a non-blank \
                 mixdown WAV): set loudnormMeasured=null or pass the WAV to \
                 normalize"
                    .to_string(),
            );
        }
    }
    // The builder's only `-af` value, selected by exactly one of the
    // two mutually exclusive opt-ins above (`None` = baseline, no `-af`).
    let loudnorm_af: Option<String> = if let Some(measured) = &loudnorm_measured {
        let stats = crate::audio_probe::LoudnormStats {
            input_i: measured.input_i,
            input_tp: measured.input_tp,
            input_lra: measured.input_lra,
            input_thresh: measured.input_thresh,
            target_offset: measured.target_offset,
        };
        Some(crate::audio_probe::loudnorm_apply_filter(&stats))
    } else if loudnorm {
        Some(LOUDNORM_FILTER.to_string())
    } else {
        None
    };
    // Partial HDR colour metadata (`ctx.colorPrimaries` /
    // `ctx.colorTransfer` / `ctx.colorSpace`, MIGRATION 3.10.7; see the
    // module header): strictly parsed per key (absent/null = baseline
    // `bt709` tag), then rejected in segment mode like loudnorm --
    // segments are video-only MPEG-TS pieces stream-copy joined into
    // mp4/mov finals outside this builder, and no join argv here
    // reasserts the metadata, so per-segment tagging could be lost
    // silently at join rather than reaching the final file.
    let hdr_color = parse_hdr_color_metadata(ctx)?;
    if segment.is_some() {
        let mut present_keys: Vec<String> = Vec::new();
        if hdr_color.primaries.is_some() {
            present_keys.push("ctx.colorPrimaries".to_string());
        }
        if hdr_color.transfer.is_some() {
            present_keys.push("ctx.colorTransfer".to_string());
        }
        if hdr_color.space.is_some() {
            present_keys.push("ctx.colorSpace".to_string());
        }
        if !present_keys.is_empty() {
            return Err(format!(
                "unsupported {} in segment mode yet: export_build_args builds \
                 video-only MPEG-TS segments that are stream-copy joined into \
                 mp4/mov finals outside this builder (no join argv here \
                 reasserts the colour metadata, so per-segment tagging \
                 could be lost silently); HDR colour metadata is \
                 whole-file only",
                present_keys.join(", ")
            ));
        }
    }
    if segment.is_some() && caption_sidecar_path.is_some() {
        return Err(
            "unsupported captionSidecarPath in segment mode yet: export_build_args builds \
             video-only MPEG-TS segments; embedded captions belong to the whole-file MP4 export"
                .to_string(),
        );
    }
    if is_mkv && caption_sidecar_path.is_some() {
        return Err(
            "unsupported captionSidecarPath for mkv yet: caption sidecar requires mp4 \
             (embedded mov_text captions are MP4-only in this builder; export as mp4 \
             or without embedded captions)"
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

    // Optional opt-in video filter chain (T763): invalid values are
    // ignored with the default `-vf` (see `validated_video_filter`).
    let video_filter = validated_video_filter(ctx);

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
    // T858/T850 residual: local pipe input only (`pipe` keeps `pipe:0`
    // working), immediately before this `-i`.
    args.push("-protocol_whitelist".to_string());
    args.push("file,pipe".to_string());
    args.push("-i".to_string());
    args.push("pipe:0".to_string());
    // Finished mixdown WAV as the second input (when there is one). A
    // segment never takes it: the session WAV is muxed at join, so
    // `ctx.audioWavPath` is ignored in segment mode (Electron
    // `buildSegmentArgs` likewise has a single pipe input).
    if segment.is_none() {
        if let Some(wav) = &audio_wav_path {
            // T858: repeated before this second `-i` -- input options
            // are per-input, so the pipe input's pair does not cover it.
            args.push("-protocol_whitelist".to_string());
            args.push("file,pipe".to_string());
            args.push("-i".to_string());
            args.push(wav.clone());
        }
    }
    // Embedded-caption sidecar as the next input (`pipe:0` is 0, the mixdown
    // WAV is 1 when present, so the sidecar is 2 with audio and 1 without).
    // Segment + sidecar was rejected above, so this is whole-file only. When
    // burning in, the sidecar is NOT an input at all (the `subtitles` filter
    // opens it; see the `-vf` construction below), so there is no index and
    // no pinned subtitle map.
    let audio_input_index: Option<usize> =
        if segment.is_none() && audio_wav_path.is_some() {
            Some(1)
        } else {
            None
        };
    let mux_sidecar_path: Option<&str> = if caption_burn_in {
        None
    } else {
        caption_sidecar_path.as_deref()
    };
    let caption_input_index: Option<usize> = mux_sidecar_path.map(|_| {
        if audio_input_index.is_some() {
            2
        } else {
            1
        }
    });
    if let Some(sidecar) = mux_sidecar_path {
        // T858: repeated before this `-i` too (per-input, as above) --
        // the sidecar is a local temp file, covered by `file`.
        args.push("-protocol_whitelist".to_string());
        args.push("file,pipe".to_string());
        args.push("-i".to_string());
        args.push(sidecar.to_string());
    }
    // Pinned stream selection with captions, mux case only (Electron
    // `captionMuxArgs`; burn-in has no subtitle stream to pin -- its index
    // is `None` above, so this block is skipped entirely when burning):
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
    // A valid `ctx.videoFilter` appends to the same single `-vf` arg, and
    // caption burn-in's `subtitles=...` appends LAST (after the filter),
    // still in this one arg: captions draw over the scaled/graded picture.
    // This is the builder's only `-vf` site (whole-file and segment alike;
    // segment + burn-in was rejected above), so no separate burn-in-only
    // `-vf` element is ever added.
    args.push("-vf".to_string());
    let mut vf_value = match &video_filter {
        Some(filter) => format!("scale=out_color_matrix=bt709:out_range=tv,{filter}"),
        None => "scale=out_color_matrix=bt709:out_range=tv".to_string(),
    };
    if let Some(subtitles) = &caption_burn_in_filter {
        vf_value.push(',');
        vf_value.push_str(subtitles);
    }
    args.push(vf_value);
    // Baseline SDR tags, in the golden order (colorspace, primaries,
    // trc, range). A supplied partial-HDR key suppresses its baseline
    // `bt709` pair here; the whole-file branch below emits the
    // supplied value after the codec args instead, so each flag
    // appears exactly once (segment mode was rejected above when any
    // key is supplied, so segment argv keeps every baseline pair).
    if hdr_color.space.is_none() {
        args.push("-colorspace".to_string());
        args.push("bt709".to_string());
    }
    if hdr_color.primaries.is_none() {
        args.push("-color_primaries".to_string());
        args.push("bt709".to_string());
    }
    if hdr_color.transfer.is_none() {
        args.push("-color_trc".to_string());
        args.push("bt709".to_string());
    }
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
    if is_x265 && !is_mkv {
        // Apple players require the hvc1 tag in MP4 (Electron does the same);
        // segments join into mp4/mov finals, so they keep it too. hvc1 is an
        // MP4 track tag -- suppress it for mkv (Matroska has no such tag).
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
        // Partial HDR colour metadata (MIGRATION 3.10.7): whole-file
        // only (segment mode was rejected above when any key is
        // supplied). Emitted here -- after the shared video codec
        // args (`-c:v` ... `-pix_fmt yuv420p`, `-tag:v hvc1` when
        // present) and before the audio args / container tail -- for
        // each supplied key in primaries/transfer/space order; the
        // matching baseline pair was suppressed at the early tag site
        // above, so no flag is duplicated.
        if let Some(primaries) = &hdr_color.primaries {
            args.push("-color_primaries".to_string());
            args.push(primaries.clone());
        }
        if let Some(transfer) = &hdr_color.transfer {
            args.push("-color_trc".to_string());
            args.push(transfer.clone());
        }
        if let Some(space) = &hdr_color.space {
            args.push("-colorspace".to_string());
            args.push(space.clone());
        }
        // Audio (only with an audio input; `-c:a` with no audio stream would
        // be a no-op for ffmpeg, but emitting it only here keeps video-only
        // argv honest).
        if audio_wav_path.is_some() {
            // T1374/Phase 2: the builder's only `-af` site. No
            // pre-existing audio filter chain exists to comma-append
            // to (the WAV was re-encoded bare), so the chain is exactly
            // `loudnorm_af` -- the single-pass `LOUDNORM_FILTER` for
            // `loudnorm=true`, or the measured chain for
            // `loudnormMeasured` (mutually exclusive, selected above);
            // loudnorm-without-WAV and segment mode were rejected
            // above, so no other case reaches here.
            if let Some(filter) = &loudnorm_af {
                args.push("-af".to_string());
                args.push(filter.clone());
            }
            args.push("-c:a".to_string());
            args.push("aac".to_string());
            if let Some(kbps) = audio_bitrate_kbps {
                args.push("-b:a".to_string());
                args.push(format!("{kbps}k"));
            }
        }
        // Container tail (mirrors native `export.rs`): mp4 infers its muxer
        // from the output extension and takes faststart; mkv forces the
        // matroska muxer explicitly (robust even if `outputPath` lacks a
        // `.mkv` extension) and takes no `-movflags` (MP4-only).
        if is_mkv {
            args.push("-f".to_string());
            args.push("matroska".to_string());
        } else {
            args.push("-movflags".to_string());
            args.push("+faststart".to_string());
        }
    }
    args.push("-progress".to_string());
    args.push("pipe:2".to_string());
    args.push("-nostats".to_string());
    args.push(output_path);

    Ok(args)
}

// ---------------------------------------------------------------------------
// Whole-file stream copy (T1806): the smart-render copy path,
// deliberately separate from the encode-only `build_args` above. This
// builder performs no re-encode; the caller gates on
// `stream_copy_eligible` (probe match) before using it.
// ---------------------------------------------------------------------------

/// Build the whole-file ffmpeg stream-copy argv:
///
/// ```text
/// -hide_banner -protocol_whitelist file -i <input> -map 0 -c copy <output>
/// ```
///
/// Whole-file copy: `-map 0` copies every stream of the single input
/// without decoding or re-encoding, so the output retains the source's
/// codecs, dimensions and other properties verbatim. This builder
/// performs no probe or dimension check itself -- the caller gates on
/// [`stream_copy_eligible`] (requested dims equal to the probed source
/// dims) and must not use this argv when they differ, since nothing
/// here would scale, filter or otherwise conform the picture to the
/// requested export. The `file` protocol whitelist mirrors the
/// per-input hardening of `build_args` (T858), narrowed to `file`
/// because the only input is a local file. `input`/`output` are pushed
/// verbatim as single argv elements (no shell quoting needed).
pub fn build_stream_copy_args(input: &str, output: &str) -> Vec<String> {
    vec![
        "-hide_banner".to_string(),
        "-protocol_whitelist".to_string(),
        "file".to_string(),
        "-i".to_string(),
        input.to_string(),
        "-map".to_string(),
        "0".to_string(),
        "-c".to_string(),
        "copy".to_string(),
        output.to_string(),
    ]
}

/// One requested dimension for [`stream_copy_eligible`]: `ctx.<key>`
/// first, then `settings.<key>` (the same precedence and shadowing as
/// `validate_export_ctx`: a present-but-malformed ctx value does not
/// fall back to a valid settings value). Absent/null in both places
/// yields `None`; a present value must be a positive integer fitting
/// `u32`, with the same field-naming errors as `validate_export_ctx`.
fn stream_copy_ctx_dim(
    ctx: &Value,
    settings: &Value,
    key: &str,
) -> Result<Option<u32>, String> {
    if field(ctx, key).is_none() && field(settings, key).is_none() {
        return Ok(None);
    }
    let value = positive_int(ctx, settings, key)?;
    u32::try_from(value).map(Some).map_err(|_| {
        format!("ctx.{key} (or settings.{key}) must be a positive integer that fits in u32")
    })
}

/// Whether a whole-file stream copy ([`build_stream_copy_args`]) is
/// eligible for `ctx` given the probed source dimensions: the
/// requested width/height read from `ctx` equal `probe_w`/`probe_h`.
///
/// Dimension keys and precedence mirror `validate_export_ctx`:
/// `ctx.width`/`ctx.height` first, falling back to
/// `settings.width`/`settings.height`. The outcomes differ from that
/// validator in one deliberate way -- absence is not an error here:
///
/// | requested dims | result |
/// | --- | --- |
/// | both present, equal to the probe | `Ok(true)` |
/// | both present, either differs from the probe | `Ok(false)` |
/// | either dim absent/null in both `ctx` and `settings` | `Ok(false)` (documented: no requested size to match, so no copy) |
/// | a present dim malformed (non-number, string number, fractional, `<= 0`, or `> u32::MAX`) | `Err` naming `ctx.<key>` (or `settings.<key>`), mirroring `positive_int` / `validate_export_ctx` |
/// | `ctx.settings` present and non-null but not an object | `Err` naming `ctx.settings`, mirroring `validate_export_ctx` |
///
/// A malformed present dim is an `Err` even when the other dim is
/// absent: silently answering `Ok(false)` would hide a broken ctx
/// behind the absent case. Integral floats (`1920.0`) are accepted,
/// exactly as in `positive_int`.
pub fn stream_copy_eligible(ctx: &Value, probe_w: u32, probe_h: u32) -> Result<bool, String> {
    // Fallback container for width/height: a present, non-null
    // `settings` must be an object (the builder's rule); an absent/null
    // one leaves only the ctx copies (see `validate_export_ctx`).
    let null_settings = Value::Null;
    let settings = match field(ctx, "settings") {
        Some(s) if s.is_object() => s,
        Some(_) => return Err("ctx.settings must be an object".to_string()),
        None => &null_settings,
    };
    let width = stream_copy_ctx_dim(ctx, settings, "width")?;
    let height = stream_copy_ctx_dim(ctx, settings, "height")?;
    Ok(match (width, height) {
        (Some(w), Some(h)) => w == probe_w && h == probe_h,
        _ => false,
    })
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

    fn mkv_ctx() -> Value {
        let mut ctx = base_ctx();
        ctx["settings"]["format"] = json!("mkv");
        ctx["outputPath"] = json!("/tmp/out.mkv");
        ctx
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
        // T858 (golden update): `-protocol_whitelist file,pipe` pair inserted
        // before each `-i` above (per-input; see dedicated scan test below).
        assert!(pair(&args, "-protocol_whitelist", "file,pipe"));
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
        // T858 (golden update): sole pipe input still gets the whitelist pair.
        assert!(pair(&args, "-protocol_whitelist", "file,pipe"));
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
    fn mkv_whole_file_argv_exact_matroska_no_faststart() {
        // G1 exact golden: identical to the mp4 whole-file golden except
        // the container tail (`-f matroska` for `-movflags +faststart`)
        // and the output path, which stays last.
        let args = build_args(&mkv_ctx()).expect("mkv ctx builds");
        let expected: Vec<String> = [
            "-y",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "-s",
            "1920x1080",
            "-r",
            "30",
            "-thread_queue_size",
            "64",
            "-protocol_whitelist",
            "file,pipe",
            "-i",
            "pipe:0",
            "-protocol_whitelist",
            "file,pipe",
            "-i",
            "/tmp/audio.wav",
            "-vf",
            "scale=out_color_matrix=bt709:out_range=tv",
            "-colorspace",
            "bt709",
            "-color_primaries",
            "bt709",
            "-color_trc",
            "bt709",
            "-color_range",
            "tv",
            "-c:v",
            "libx264",
            "-threads",
            "0",
            "-crf",
            "22",
            "-preset",
            "fast",
            "-g",
            "60",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-b:a",
            "192k",
            "-f",
            "matroska",
            "-progress",
            "pipe:2",
            "-nostats",
            "/tmp/out.mkv",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(args, expected);
        assert!(pair(&args, "-f", "matroska"), "{}", args.join(" "));
        assert!(!args.iter().any(|a| a == "-movflags"), "{}", args.join(" "));
        assert!(!args.iter().any(|a| a == "+faststart"), "{}", args.join(" "));
        assert!(!args.iter().any(|a| a == "-tag:v"), "{}", args.join(" "));
        let matroska_at = args
            .iter()
            .position(|a| a == "matroska")
            .expect("matroska muxer present");
        assert!(
            matroska_at + 1 < args.len() - 1,
            "matroska pair must precede output: {}",
            args.join(" ")
        );
        assert_eq!(args.last().map(String::as_str), Some("/tmp/out.mkv"));
    }

    #[test]
    fn mkv_h265_omits_hvc1_tag() {
        // G1: hvc1 is an MP4 track tag; mkv x265 must not emit it (the
        // mp4 and segment-mov/mp4 h265 cases keep it, pinned elsewhere).
        let mut ctx = mkv_ctx();
        ctx["settings"]["codec"] = json!("h265");
        let args = build_args(&ctx).expect("mkv h265 ctx builds");
        assert!(pair(&args, "-c:v", "libx265"), "{}", args.join(" "));
        assert!(pair(&args, "-crf", "23"), "{}", args.join(" "));
        assert!(pair(&args, "-f", "matroska"), "{}", args.join(" "));
        assert!(!args.iter().any(|a| a == "-tag:v"), "{}", args.join(" "));
        assert!(!args.iter().any(|a| a == "hvc1"), "{}", args.join(" "));
        assert!(!args.iter().any(|a| a == "-movflags"), "{}", args.join(" "));
    }

    #[test]
    fn mkv_caption_sidecar_is_rejected_not_muxed_as_mov_text() {
        // G1: embedded captions are MP4-only here; never mux mov_text
        // into Matroska silently.
        let mut ctx = mkv_ctx();
        ctx["captionSidecarPath"] = json!("/tmp/captions.srt");
        let err = build_args(&ctx).expect_err("mkv + sidecar must be rejected");
        assert!(
            err.contains("unsupported captionSidecarPath for mkv yet"),
            "{err}"
        );
        assert!(err.contains("caption sidecar requires mp4"), "{err}");
        assert!(err.contains("mov_text"), "{err}");
    }

    #[test]
    fn segment_mode_rejects_mkv_with_segment_specific_error() {
        // G4: mkv finals are single-encode-only in this builder.
        let mut ctx = segment_ctx();
        ctx["settings"]["format"] = json!("mkv");
        let err = build_args(&ctx).expect_err("segment + mkv must be rejected");
        assert!(err.contains("unsupported container 'mkv' yet"), "{err}");
        assert!(err.contains("segment mode supports only mp4"), "{err}");
        assert!(err.contains("whole-file only"), "{err}");

        // The split: segment mp4/mov finals still build as MPEG-TS pieces.
        for format in ["mp4", "mov"] {
            let mut ctx = segment_ctx();
            ctx["settings"]["format"] = json!(format);
            let args = build_args(&ctx).expect("segment mp4/mov ctx builds");
            assert!(pair(&args, "-f", "mpegts"), "{format}: {}", args.join(" "));
        }
    }

    #[test]
    fn format_is_trimmed_and_lowercased_before_matching() {
        // Audit G1 (Low): normalize like the other format parsers.
        let mut ctx = mkv_ctx();
        ctx["settings"]["format"] = json!(" MKV ");
        assert_eq!(
            build_args(&ctx).expect("padded MKV builds"),
            build_args(&mkv_ctx()).expect("mkv builds")
        );

        let baseline = build_args(&base_ctx()).expect("mp4 builds");
        let mut ctx = base_ctx();
        ctx["settings"]["format"] = json!(" Mp4 ");
        assert_eq!(
            build_args(&ctx).expect("mixed-case Mp4 builds"),
            baseline,
            "normalized mp4 must keep the mp4 argv byte-identical"
        );

        // Normalization feeds the segment gate too (error names 'mkv').
        let mut ctx = segment_ctx();
        ctx["settings"]["format"] = json!(" MKV ");
        let err = build_args(&ctx).expect_err("segment padded MKV rejected");
        assert!(err.contains("unsupported container 'mkv' yet"), "{err}");
        assert!(err.contains("segment mode supports only mp4"), "{err}");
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
        // T858 (golden update): segment pipe-only argv gets one whitelist pair.
        assert!(pair(&args, "-protocol_whitelist", "file,pipe"));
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
    fn validate_segment_ctx_extracts_valid_spec() {
        // Fixture segment: index 2, frames 360..540 -> 180 frames.
        assert_eq!(
            validate_segment_ctx(&segment_ctx()).expect("valid segment ctx"),
            SegmentSpec {
                index: 2,
                start_frame: 360,
                end_frame: Some(540),
                frame_count: Some(180),
            }
        );
        // Minimal segment: `endFrame` is optional for the builder, so a
        // segment without it extracts with no derived frame_count.
        let minimal = json!({ "segment": { "sessionId": "s", "index": 0, "startFrame": 0 } });
        assert_eq!(
            validate_segment_ctx(&minimal).expect("minimal segment ctx"),
            SegmentSpec {
                index: 0,
                start_frame: 0,
                end_frame: None,
                frame_count: None,
            }
        );
        // `endFrame: null` counts as absent (the builder's `field()` rule).
        let null_end = json!({ "segment": { "index": 1, "startFrame": 60, "endFrame": null } });
        assert_eq!(
            validate_segment_ctx(&null_end).expect("null endFrame ctx").end_frame,
            None
        );
        // Integral floats keep the pre-T899 builder acceptance (360.0 == 360).
        let floaty = json!({ "segment": { "index": 2.0, "startFrame": 360.0, "endFrame": 540.0 } });
        let spec = validate_segment_ctx(&floaty).expect("integral-float segment ctx");
        assert_eq!(spec.frame_count, Some(180));
    }

    #[test]
    fn validate_segment_ctx_rejects_malformed_fields() {
        // Absent segment (a whole-file ctx) is an error for the validator
        // itself; `build_args` branches on presence before calling it.
        let err = validate_segment_ctx(&base_ctx()).expect_err("absent segment rejected");
        assert!(err.contains("ctx.segment is required"), "{err}");

        // Non-object segment.
        for bad in [json!("seg"), json!([2, 360]), json!(42)] {
            let mut ctx = segment_ctx();
            ctx["segment"] = bad;
            let err = validate_segment_ctx(&ctx).expect_err("non-object segment rejected");
            assert!(err.contains("ctx.segment must be an object"), "{err}");
        }

        // Missing required fields name the field.
        for key in ["index", "startFrame"] {
            let mut ctx = segment_ctx();
            ctx["segment"]
                .as_object_mut()
                .expect("segment object")
                .remove(key);
            let err = validate_segment_ctx(&ctx).expect_err("missing required field");
            assert!(
                err.contains(&format!("ctx.segment.{key} is required")),
                "{err}"
            );
        }

        // Wrong-typed, fractional, negative and overflowing numbers are
        // rejected naming the field. (`endFrame` as a string is the T899
        // regression pin: it previously read as `None` via `as_f64` and
        // silently built a segment argv with the end dropped; `1e30`
        // previously saturated to `u64::MAX` via `as u64`.)
        for (key, value) in [
            ("index", json!("2")),
            ("index", json!(2.5)),
            ("index", json!(-1)),
            ("index", json!(true)),
            ("index", json!(1e30)),
            ("startFrame", json!("360")),
            ("startFrame", json!(360.5)),
            ("startFrame", json!(-360)),
            ("endFrame", json!("540")),
            ("endFrame", json!(540.5)),
            ("endFrame", json!(-1)),
            ("endFrame", json!(false)),
            ("endFrame", json!(1e30)),
        ] {
            let mut ctx = segment_ctx();
            ctx["segment"][key] = value.clone();
            let err = validate_segment_ctx(&ctx).expect_err("malformed segment field");
            assert!(
                err.contains(&format!("ctx.segment.{key} must be a non-negative integer")),
                "{key}={value}: {err}"
            );
        }

        // frame_count must be > 0: `endFrame <= startFrame` is rejected.
        for end in [360, 300] {
            let mut ctx = segment_ctx();
            ctx["segment"]["endFrame"] = json!(end);
            let err = validate_segment_ctx(&ctx).expect_err("end <= start rejected");
            assert!(err.contains("ctx.segment.endFrame"), "{err}");
            assert!(err.contains("must be greater than startFrame"), "{err}");
        }
    }

    #[test]
    fn builder_rejects_invalid_segment_ctx_instead_of_building_garbage() {
        // String `endFrame`: pre-T899 this silently built (end dropped).
        let mut ctx = segment_ctx();
        ctx["segment"]["endFrame"] = json!("540");
        let err = build_args(&ctx).expect_err("string endFrame must be rejected");
        assert!(err.contains("ctx.segment.endFrame"), "{err}");

        // Fractional `index`.
        let mut ctx = segment_ctx();
        ctx["segment"]["index"] = json!(2.5);
        let err = build_args(&ctx).expect_err("fractional index must be rejected");
        assert!(err.contains("ctx.segment.index"), "{err}");

        // Negative `startFrame`.
        let mut ctx = segment_ctx();
        ctx["segment"]["startFrame"] = json!(-360);
        let err = build_args(&ctx).expect_err("negative startFrame must be rejected");
        assert!(err.contains("ctx.segment.startFrame"), "{err}");

        // Empty segment range (frame_count would be 0).
        let mut ctx = segment_ctx();
        ctx["segment"]["endFrame"] = json!(360);
        let err = build_args(&ctx).expect_err("empty segment range must be rejected");
        assert!(err.contains("ctx.segment.endFrame"), "{err}");
    }

    #[test]
    fn valid_segment_argv_is_unchanged_golden() {
        // Full-argv golden for the valid fixture (T899 must not change
        // the segment argv; the pair-wise asserts in
        // `segment_ctx_builds_mpegts_video_only_argv` pin the same
        // elements). 1920x1080@30, quality 80 balanced -> crf 22/fast,
        // keyframe 60; audioWavPath present but ignored in segment mode;
        // ts offset 2 + 360/30 = 14s.
        let args = build_args(&segment_ctx()).expect("segment ctx builds");
        let expected: Vec<String> = [
            "-y",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "-s",
            "1920x1080",
            "-r",
            "30",
            "-thread_queue_size",
            "64",
            "-protocol_whitelist",
            "file,pipe",
            "-i",
            "pipe:0",
            "-vf",
            "scale=out_color_matrix=bt709:out_range=tv",
            "-colorspace",
            "bt709",
            "-color_primaries",
            "bt709",
            "-color_trc",
            "bt709",
            "-color_range",
            "tv",
            "-c:v",
            "libx264",
            "-threads",
            "0",
            "-crf",
            "22",
            "-preset",
            "fast",
            "-g",
            "60",
            "-pix_fmt",
            "yuv420p",
            "-flags",
            "+cgop",
            "-an",
            "-f",
            "mpegts",
            "-muxdelay",
            "0",
            "-muxpreload",
            "0",
            "-output_ts_offset",
            "14.000000",
            "-progress",
            "pipe:2",
            "-nostats",
            "/sess/segment-0002.ts",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(args, expected);
    }

    #[test]
    fn segment_ts_offset_matches_electron_grid() {
        // TS_BASE_SECONDS + frameTime: 2s at segment 0, exact NTSC rational.
        assert_eq!(segment_ts_offset(0, 30.0), "2.000000");
        assert_eq!(segment_ts_offset(180, 30.0), "8.000000");
        assert_eq!(segment_ts_offset(30000, 30000.0 / 1001.0), "1003.000000");
    }

    #[test]
    fn segment_ts_offset_preserves_unrounded_fallback_t1502() {
        // T1502 counterexample: 29.1234 is neither NTSC nor an integer, so
        // `exact_frame_rate` hits export_args' own fallback -- unrounded
        // thousandths `(fps * 1000.0, 1000.0)`, not join_args' rounded
        // integer thousandths (which would give a different offset).
        assert_eq!(segment_ts_offset(100, 29.1234), "5.433665");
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
        // T858 (golden update): whitelist pair before each of the three `-i`s
        // (count pinned by the dedicated scan test below).
        assert!(pair(&args, "-protocol_whitelist", "file,pipe"));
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
    fn caption_burn_in_with_audio_burns_instead_of_muxing() {
        // Exact golden (design §6.5 worked shape): mp4 x264, mixdown WAV,
        // burn-in on. The sidecar is NOT an input (no third `-i`, no
        // whitelist pair for it, no pinned maps / `mov_text`); instead
        // `,subtitles='...'` rides last in the single `-vf` arg.
        let mut ctx = base_ctx();
        ctx["captionSidecarPath"] = json!("/tmp/captions.ass");
        ctx["captionBurnIn"] = json!(true);
        let args = build_args(&ctx).expect("burn-in ctx builds");
        let expected: Vec<String> = [
            "-y",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "-s",
            "1920x1080",
            "-r",
            "30",
            "-thread_queue_size",
            "64",
            "-protocol_whitelist",
            "file,pipe",
            "-i",
            "pipe:0",
            "-protocol_whitelist",
            "file,pipe",
            "-i",
            "/tmp/audio.wav",
            "-vf",
            "scale=out_color_matrix=bt709:out_range=tv,subtitles='/tmp/captions.ass'",
            "-colorspace",
            "bt709",
            "-color_primaries",
            "bt709",
            "-color_trc",
            "bt709",
            "-color_range",
            "tv",
            "-c:v",
            "libx264",
            "-threads",
            "0",
            "-crf",
            "22",
            "-preset",
            "fast",
            "-g",
            "60",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-b:a",
            "192k",
            "-movflags",
            "+faststart",
            "-progress",
            "pipe:2",
            "-nostats",
            "/tmp/out.mp4",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(args, expected);
        assert!(!args.iter().any(|a| a == "-map"), "{}", args.join(" "));
        assert!(!args.iter().any(|a| a == "mov_text"), "{}", args.join(" "));
        assert!(
            !args.iter().any(|a| a == "/tmp/captions.ass"),
            "{}",
            args.join(" ")
        );
    }

    #[test]
    fn caption_burn_in_without_audio() {
        let mut ctx = base_ctx();
        ctx["audioWavPath"] = Value::Null;
        ctx["captionSidecarPath"] = json!("/tmp/captions.ass");
        ctx["captionBurnIn"] = json!(true);
        let args = build_args(&ctx).expect("video-only burn-in ctx builds");
        assert!(
            pair(
                &args,
                "-vf",
                "scale=out_color_matrix=bt709:out_range=tv,subtitles='/tmp/captions.ass'"
            ),
            "{}",
            args.join(" ")
        );
        // Sole input is the pipe; no sidecar input and no audio codec.
        assert_eq!(args.iter().filter(|a| *a == "-i").count(), 1, "{}", args.join(" "));
        assert!(!args.iter().any(|a| a == "/tmp/captions.ass"), "{}", args.join(" "));
        assert!(!args.iter().any(|a| a == "-c:a"), "{}", args.join(" "));
    }

    #[test]
    fn caption_burn_in_appends_after_video_filter() {
        let mut ctx = base_ctx();
        ctx["videoFilter"] = json!("eq=brightness=0.25:contrast=1.2");
        ctx["captionSidecarPath"] = json!("/tmp/captions.ass");
        ctx["captionBurnIn"] = json!(true);
        let args = build_args(&ctx).expect("burn-in + videoFilter builds");
        // Subtitles is LAST in the chain, after the videoFilter, and the
        // whole chain stays in one `-vf` element.
        assert!(
            pair(
                &args,
                "-vf",
                "scale=out_color_matrix=bt709:out_range=tv,\
                 eq=brightness=0.25:contrast=1.2,subtitles='/tmp/captions.ass'"
            ),
            "{}",
            args.join(" ")
        );
        assert_eq!(args.iter().filter(|a| *a == "-vf").count(), 1);
    }

    #[test]
    fn caption_burn_in_windows_path_escaping() {
        // Design §5.2 verified rule, table-driven through the shared helper:
        // `\` -> `/`, then `:` -> `\:`, single-quoted; spaces/commas/
        // brackets/semicolons inside the quotes are safe (probed PASS).
        for (path, fragment) in [
            ("/tmp/captions.ass", "subtitles='/tmp/captions.ass'"),
            (
                "C:\\Users\\A B\\cap,test\\captions.ass",
                "subtitles='C\\:/Users/A B/cap,test/captions.ass'",
            ),
            (
                "/tmp/cap test/captions.ass",
                "subtitles='/tmp/cap test/captions.ass'",
            ),
            (
                "/tmp/cap[test]/captions.ass",
                "subtitles='/tmp/cap[test]/captions.ass'",
            ),
            (
                "/tmp/cap;test/captions.ass",
                "subtitles='/tmp/cap;test/captions.ass'",
            ),
        ] {
            assert_eq!(
                subtitles_filter_arg(path).expect("path escapes"),
                fragment,
                "{path}"
            );
        }

        let mut ctx = base_ctx();
        ctx["captionSidecarPath"] = json!("C:\\Users\\A B\\cap,test\\captions.ass");
        ctx["captionBurnIn"] = json!(true);
        let args = build_args(&ctx).expect("windows burn-in ctx builds");
        assert!(
            pair(
                &args,
                "-vf",
                "scale=out_color_matrix=bt709:out_range=tv,\
                 subtitles='C\\:/Users/A B/cap,test/captions.ass'"
            ),
            "{}",
            args.join(" ")
        );
    }

    #[test]
    fn caption_burn_in_absent_false_and_null_are_byte_identical_to_baseline() {
        // Baseline = today's mux shape (sidecar present, no burn-in key);
        // `false`/null must reproduce it exactly (existing goldens pin the
        // same argv from the other side).
        let mut mux_ctx = base_ctx();
        mux_ctx["captionSidecarPath"] = json!("/tmp/captions.srt");
        let baseline = build_args(&mux_ctx).expect("mux baseline builds");
        for value in [json!(false), Value::Null] {
            let mut ctx = mux_ctx.clone();
            ctx["captionBurnIn"] = value.clone();
            assert_eq!(
                build_args(&ctx).expect("burn-in off builds"),
                baseline,
                "captionBurnIn {value} must keep the baseline argv"
            );
        }
        // `false` without a sidecar is the plain default argv.
        let mut ctx = base_ctx();
        ctx["captionBurnIn"] = json!(false);
        assert_eq!(
            build_args(&ctx).expect("false no-sidecar builds"),
            build_args(&base_ctx()).expect("default builds")
        );
    }

    #[test]
    fn caption_burn_in_bad_type_is_rejected() {
        for value in [json!("yes"), json!(1), json!({}), json!([])] {
            let mut ctx = base_ctx();
            ctx["captionSidecarPath"] = json!("/tmp/captions.ass");
            ctx["captionBurnIn"] = value.clone();
            let err = build_args(&ctx).expect_err("non-bool captionBurnIn must be rejected");
            assert!(
                err.contains("ctx.captionBurnIn must be a boolean"),
                "captionBurnIn={value}: {err}"
            );
        }
    }

    #[test]
    fn caption_burn_in_requires_sidecar() {
        // Absent sidecar.
        let mut ctx = base_ctx();
        ctx["captionBurnIn"] = json!(true);
        let err = build_args(&ctx).expect_err("burn-in without sidecar must be rejected");
        assert!(err.contains("ctx.captionBurnIn"), "{err}");
        assert!(err.contains("ctx.captionSidecarPath"), "{err}");

        // Null / blank sidecar counts as absent (the parser's rule).
        for sidecar in [Value::Null, json!(""), json!("   ")] {
            let mut ctx = base_ctx();
            ctx["captionSidecarPath"] = sidecar.clone();
            ctx["captionBurnIn"] = json!(true);
            let err = build_args(&ctx).expect_err("burn-in with blank sidecar must be rejected");
            assert!(err.contains("ctx.captionBurnIn"), "sidecar={sidecar}: {err}");
            assert!(err.contains("ctx.captionSidecarPath"), "sidecar={sidecar}: {err}");
        }
    }

    #[test]
    fn caption_burn_in_in_segment_mode_is_rejected_not_dropped() {
        let mut ctx = segment_ctx();
        ctx["captionSidecarPath"] = json!("/tmp/captions.ass");
        ctx["captionBurnIn"] = json!(true);
        let err = build_args(&ctx).expect_err("segment + burn-in must be rejected");
        assert!(
            err.contains("unsupported captionBurnIn in segment mode yet"),
            "{err}"
        );
    }

    #[test]
    fn caption_burn_in_mkv_is_rejected_requiring_mp4() {
        // The design scopes burn-in to whole-file MP4 and defines no mkv
        // shape, so this is a named Err (not a guessed argv) -- and it must
        // be the burn-in error, not the mux sidecar's mkv error.
        let mut ctx = mkv_ctx();
        ctx["captionSidecarPath"] = json!("/tmp/captions.ass");
        ctx["captionBurnIn"] = json!(true);
        let err = build_args(&ctx).expect_err("mkv + burn-in must be rejected");
        assert!(err.contains("captionBurnIn"), "{err}");
        assert!(err.contains("caption burn-in requires mp4"), "{err}");
    }

    #[test]
    fn caption_burn_in_rejects_apostrophe_control_and_url_paths() {
        for path in [
            "/tmp/cap'test/captions.ass",
            "/tmp/captions\n.ass",
            "/tmp/captions\t.ass",
            "https://example.com/captions.ass",
        ] {
            let mut ctx = base_ctx();
            ctx["captionSidecarPath"] = json!(path);
            ctx["captionBurnIn"] = json!(true);
            let err = build_args(&ctx).expect_err("unrepresentable burn-in path must be rejected");
            assert!(
                err.contains("ctx.captionSidecarPath"),
                "path={path:?}: {err}"
            );
        }
        // The rejection is burn-in-only: the same apostrophe path muxes
        // fine as a plain `-i` argv element when burn-in is off.
        let mut ctx = base_ctx();
        ctx["captionSidecarPath"] = json!("/tmp/cap'test/captions.srt");
        let args = build_args(&ctx).expect("muxed apostrophe sidecar builds");
        assert!(pair(&args, "-i", "/tmp/cap'test/captions.srt"), "{}", args.join(" "));
    }

    #[test]
    fn caption_burn_in_ignores_language_but_validates_type() {
        // There is no subtitle stream to tag when burning: a valid language
        // emits no metadata, but a non-string language is still an Err.
        let mut ctx = base_ctx();
        ctx["captionSidecarPath"] = json!("/tmp/captions.ass");
        ctx["captionBurnIn"] = json!(true);
        ctx["captionLanguage"] = json!("eng");
        let args = build_args(&ctx).expect("burn-in + language builds");
        assert!(!args.iter().any(|a| a == "-metadata:s:s:0"), "{}", args.join(" "));
        assert!(!args.join(" ").contains("language=eng"), "{}", args.join(" "));

        let mut ctx = base_ctx();
        ctx["captionSidecarPath"] = json!("/tmp/captions.ass");
        ctx["captionBurnIn"] = json!(true);
        ctx["captionLanguage"] = json!(42);
        let err = build_args(&ctx).expect_err("non-string language must be rejected");
        assert!(err.contains("ctx.captionLanguage must be a string"), "{err}");
    }

    #[test]
    fn loudnorm_absent_false_and_null_are_byte_identical_to_baseline() {
        // Baseline = the default fixture argv with no `loudnorm` key
        // (pinned by `valid_whole_file_argv_is_unchanged_golden`);
        // `false`/null must reproduce it exactly -- no `-af` element.
        let baseline = build_args(&base_ctx()).expect("default ctx builds");
        assert!(!baseline.iter().any(|a| a == "-af"), "{}", baseline.join(" "));
        for value in [json!(false), Value::Null] {
            let mut ctx = base_ctx();
            ctx["loudnorm"] = value.clone();
            assert_eq!(
                build_args(&ctx).expect("loudnorm off builds"),
                baseline,
                "loudnorm {value} must keep the baseline argv"
            );
        }
    }

    #[test]
    fn loudnorm_true_whole_file_exact_argv_with_af_before_audio_codec() {
        // Exact golden: the whole-file baseline argv with the single
        // `-af loudnorm=...` pair inserted immediately before `-c:a`
        // (the builder's only `-af` site; there was no prior audio
        // filter chain to compose with).
        let mut ctx = base_ctx();
        ctx["loudnorm"] = json!(true);
        let args = build_args(&ctx).expect("loudnorm ctx builds");
        let expected: Vec<String> = [
            "-y",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "-s",
            "1920x1080",
            "-r",
            "30",
            "-thread_queue_size",
            "64",
            "-protocol_whitelist",
            "file,pipe",
            "-i",
            "pipe:0",
            "-protocol_whitelist",
            "file,pipe",
            "-i",
            "/tmp/audio.wav",
            "-vf",
            "scale=out_color_matrix=bt709:out_range=tv",
            "-colorspace",
            "bt709",
            "-color_primaries",
            "bt709",
            "-color_trc",
            "bt709",
            "-color_range",
            "tv",
            "-c:v",
            "libx264",
            "-threads",
            "0",
            "-crf",
            "22",
            "-preset",
            "fast",
            "-g",
            "60",
            "-pix_fmt",
            "yuv420p",
            "-af",
            "loudnorm=I=-16:TP=-1.5:LRA=11:linear=true",
            "-c:a",
            "aac",
            "-b:a",
            "192k",
            "-movflags",
            "+faststart",
            "-progress",
            "pipe:2",
            "-nostats",
            "/tmp/out.mp4",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(args, expected);
        assert_eq!(args.iter().filter(|a| *a == "-af").count(), 1);
    }

    #[test]
    fn loudnorm_mkv_whole_file_is_allowed() {
        // `-af` is container-agnostic and the audio stays AAC, so mkv
        // takes loudnorm (unlike the MP4-only caption shapes): the
        // only tail difference is `-f matroska` for faststart.
        let mut ctx = mkv_ctx();
        ctx["loudnorm"] = json!(true);
        let args = build_args(&ctx).expect("mkv + loudnorm builds");
        assert!(
            pair(&args, "-af", "loudnorm=I=-16:TP=-1.5:LRA=11:linear=true"),
            "{}",
            args.join(" ")
        );
        assert!(pair(&args, "-f", "matroska"), "{}", args.join(" "));
        assert!(pair(&args, "-c:a", "aac"), "{}", args.join(" "));
        assert!(!args.iter().any(|a| a == "-movflags"), "{}", args.join(" "));
        let af_at = args.iter().position(|a| a == "-af").expect("-af present");
        assert_eq!(args[af_at + 2], "-c:a", "{}", args.join(" "));
        assert_eq!(args.last().map(String::as_str), Some("/tmp/out.mkv"));
    }

    #[test]
    fn loudnorm_true_with_caption_mux_keeps_pinned_maps() {
        // With pinned `-map` caption muxing the plain `-af` still
        // applies to the single mapped output audio stream.
        let mut ctx = base_ctx();
        ctx["captionSidecarPath"] = json!("/tmp/captions.srt");
        ctx["captionLanguage"] = json!("eng");
        ctx["loudnorm"] = json!(true);
        let args = build_args(&ctx).expect("loudnorm + sidecar mux builds");
        assert!(
            pair(&args, "-af", "loudnorm=I=-16:TP=-1.5:LRA=11:linear=true"),
            "{}",
            args.join(" ")
        );
        let joined = args.join(" ");
        assert!(
            joined.contains(
                "-map 0:v:0 -map 1:a:0 -map 2:0 -c:s:0 mov_text -metadata:s:s:0 language=eng"
            ),
            "{joined}"
        );
    }

    #[test]
    fn loudnorm_in_segment_mode_is_rejected_not_dropped() {
        // Segments are video-only MPEG-TS pieces (the WAV is muxed at
        // join), so per-segment normalization would measure loudness
        // per chunk: reject rather than silently drop -- even though
        // the fixture WAV is present (and ignored in segment mode).
        let mut ctx = segment_ctx();
        ctx["loudnorm"] = json!(true);
        let err = build_args(&ctx).expect_err("segment + loudnorm must be rejected");
        assert!(
            err.contains("unsupported loudnorm in segment mode yet"),
            "{err}"
        );
        assert!(err.contains("whole-file only"), "{err}");
    }

    #[test]
    fn loudnorm_bad_type_is_rejected() {
        for value in [json!("yes"), json!(1), json!({}), json!([])] {
            let mut ctx = base_ctx();
            ctx["loudnorm"] = value.clone();
            let err = build_args(&ctx).expect_err("non-bool loudnorm must be rejected");
            assert!(
                err.contains("ctx.loudnorm must be a boolean"),
                "loudnorm={value}: {err}"
            );
        }
    }

    #[test]
    fn loudnorm_true_without_audio_wav_is_rejected() {
        // No audio stream to filter: a dangling `-af` (or a silently
        // dropped request) would be dishonest, so name both keys.
        for wav in [Value::Null, json!(""), json!("   ")] {
            let mut ctx = base_ctx();
            ctx["audioWavPath"] = wav.clone();
            ctx["loudnorm"] = json!(true);
            let err = build_args(&ctx).expect_err("loudnorm without WAV must be rejected");
            assert!(err.contains("ctx.loudnorm"), "wav={wav}: {err}");
            assert!(err.contains("ctx.audioWavPath"), "wav={wav}: {err}");
        }
    }

    fn loudnorm_measured_ctx() -> Value {
        let mut ctx = base_ctx();
        ctx["loudnormMeasured"] = json!({
            "inputI": -21.25,
            "inputTp": -4.5,
            "inputLra": 8.75,
            "inputThresh": -31.5,
            "targetOffset": 5.25
        });
        ctx
    }

    // Distinct rendering per measured field, so any field swap in the
    // filter template changes the expected string (swap-detection):
    // inputI=-21.25, inputTp=-4.5, inputLra=8.75, inputThresh=-31.5,
    // targetOffset=5.25.
    const LOUDNORM_MEASURED_FILTER: &str = "loudnorm=I=-16:TP=-1.5:LRA=11:\
        measured_I=-21.25:measured_TP=-4.5:measured_LRA=8.75:\
        measured_thresh=-31.5:offset=5.25:linear=true";

    #[test]
    fn loudnorm_measured_absent_and_null_are_byte_identical_to_baseline() {
        // Absent is the baseline itself (`base_ctx` carries no
        // `loudnormMeasured` key, pinned by the whole-file golden);
        // `null` (with `loudnorm` off/absent) must reproduce it
        // exactly -- no `-af` element.
        let baseline = build_args(&base_ctx()).expect("default ctx builds");
        assert!(!baseline.iter().any(|a| a == "-af"), "{}", baseline.join(" "));
        for loudnorm_value in [None, Some(json!(false)), Some(Value::Null)] {
            let mut ctx = base_ctx();
            ctx["loudnormMeasured"] = Value::Null;
            if let Some(value) = loudnorm_value.clone() {
                ctx["loudnorm"] = value;
            }
            assert_eq!(
                build_args(&ctx).expect("measured off builds"),
                baseline,
                "loudnormMeasured null (loudnorm={loudnorm_value:?}) must keep the baseline argv"
            );
        }
    }

    #[test]
    fn loudnorm_measured_alone_exact_argv_with_af_before_audio_codec() {
        // Exact golden: measured alone (no `loudnorm` key) selects the
        // measured chain at the builder's only `-af` site, immediately
        // before `-c:a` -- the whole-file baseline argv plus that pair.
        let args = build_args(&loudnorm_measured_ctx()).expect("measured ctx builds");
        let expected: Vec<String> = [
            "-y",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "-s",
            "1920x1080",
            "-r",
            "30",
            "-thread_queue_size",
            "64",
            "-protocol_whitelist",
            "file,pipe",
            "-i",
            "pipe:0",
            "-protocol_whitelist",
            "file,pipe",
            "-i",
            "/tmp/audio.wav",
            "-vf",
            "scale=out_color_matrix=bt709:out_range=tv",
            "-colorspace",
            "bt709",
            "-color_primaries",
            "bt709",
            "-color_trc",
            "bt709",
            "-color_range",
            "tv",
            "-c:v",
            "libx264",
            "-threads",
            "0",
            "-crf",
            "22",
            "-preset",
            "fast",
            "-g",
            "60",
            "-pix_fmt",
            "yuv420p",
            "-af",
            LOUDNORM_MEASURED_FILTER,
            "-c:a",
            "aac",
            "-b:a",
            "192k",
            "-movflags",
            "+faststart",
            "-progress",
            "pipe:2",
            "-nostats",
            "/tmp/out.mp4",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(args, expected);
        assert_eq!(args.iter().filter(|a| *a == "-af").count(), 1);
    }

    #[test]
    fn loudnorm_measured_mkv_whole_file_is_allowed_with_loudnorm_false() {
        // mkv takes the measured chain exactly like the single-pass
        // bool (`-af` is container-agnostic); `loudnorm=false` +
        // measured is measured-alone, not the mutually exclusive pair.
        let mut ctx = loudnorm_measured_ctx();
        ctx["settings"]["format"] = json!("mkv");
        ctx["outputPath"] = json!("/tmp/out.mkv");
        ctx["loudnorm"] = json!(false);
        let args = build_args(&ctx).expect("mkv + measured builds");
        assert!(
            pair(&args, "-af", LOUDNORM_MEASURED_FILTER),
            "{}",
            args.join(" ")
        );
        assert!(pair(&args, "-f", "matroska"), "{}", args.join(" "));
        assert!(pair(&args, "-c:a", "aac"), "{}", args.join(" "));
        assert!(!args.iter().any(|a| a == "-movflags"), "{}", args.join(" "));
        let af_at = args.iter().position(|a| a == "-af").expect("-af present");
        assert_eq!(args[af_at + 2], "-c:a", "{}", args.join(" "));
        assert_eq!(args.last().map(String::as_str), Some("/tmp/out.mkv"));
    }

    #[test]
    fn loudnorm_measured_unknown_extra_keys_are_ignored() {
        // Pinned policy (see the module header): unknown keys inside
        // the measured object are ignored, like `sessionId` in
        // `validate_segment_ctx` -- the argv is unchanged.
        let mut ctx = loudnorm_measured_ctx();
        ctx["loudnormMeasured"]["unknownExtra"] = json!(123);
        ctx["loudnormMeasured"]["inputI2"] = json!("typo");
        assert_eq!(
            build_args(&ctx).expect("measured + unknown keys builds"),
            build_args(&loudnorm_measured_ctx()).expect("measured builds")
        );
    }

    #[test]
    fn loudnorm_measured_malformed_fields_are_rejected_naming_field() {
        // Missing (removed or null), string-number and bool values are
        // rejected for every field, each error naming the field.
        for key in ["inputI", "inputTp", "inputLra", "inputThresh", "targetOffset"] {
            let mut ctx = loudnorm_measured_ctx();
            ctx["loudnormMeasured"]
                .as_object_mut()
                .expect("measured object")
                .remove(key);
            let err = build_args(&ctx).expect_err("missing measured field rejected");
            assert!(
                err.contains(&format!("ctx.loudnormMeasured.{key}")),
                "{key} missing: {err}"
            );

            for value in [Value::Null, json!("-21.25"), json!(true), json!([1])] {
                let mut ctx = loudnorm_measured_ctx();
                ctx["loudnormMeasured"][key] = value.clone();
                let err = build_args(&ctx).expect_err("malformed measured field rejected");
                assert!(
                    err.contains(&format!("ctx.loudnormMeasured.{key}")),
                    "{key}={value}: {err}"
                );
            }
        }

        // A negative loudness range is rejected naming its field.
        let mut ctx = loudnorm_measured_ctx();
        ctx["loudnormMeasured"]["inputLra"] = json!(-1.5);
        let err = build_args(&ctx).expect_err("negative inputLra rejected");
        assert!(err.contains("ctx.loudnormMeasured.inputLra"), "{err}");

        // A non-object measured value is rejected naming the key.
        for bad in [json!("measured"), json!([1, 2]), json!(42), json!(true)] {
            let mut ctx = base_ctx();
            ctx["loudnormMeasured"] = bad.clone();
            let err = build_args(&ctx).expect_err("non-object measured rejected");
            assert!(
                err.contains("ctx.loudnormMeasured must be an object"),
                "loudnormMeasured={bad}: {err}"
            );
        }
    }

    #[test]
    fn loudnorm_true_and_measured_are_mutually_exclusive() {
        // Both opt-ins together are contradictory input: the bool
        // selects single-pass, the object measured -- named Err on
        // both keys, never a guessed combination.
        let mut ctx = loudnorm_measured_ctx();
        ctx["loudnorm"] = json!(true);
        let err = build_args(&ctx).expect_err("loudnorm + measured must be rejected");
        assert!(err.contains("mutually exclusive"), "{err}");
        assert!(err.contains("ctx.loudnorm"), "{err}");
        assert!(err.contains("ctx.loudnormMeasured"), "{err}");
    }

    #[test]
    fn loudnorm_measured_in_segment_mode_is_rejected_not_dropped() {
        // Segments are video-only MPEG-TS pieces (the WAV is muxed at
        // join), so measured mode is rejected there like the bool --
        // checked for measured alone, even though the segment fixture
        // WAV is present (and ignored in segment mode).
        let mut ctx = segment_ctx();
        ctx["loudnormMeasured"] = json!({
            "inputI": -21.25,
            "inputTp": -4.5,
            "inputLra": 8.75,
            "inputThresh": -31.5,
            "targetOffset": 5.25
        });
        let err = build_args(&ctx).expect_err("segment + measured must be rejected");
        assert!(
            err.contains("unsupported loudnormMeasured in segment mode yet"),
            "{err}"
        );
        assert!(err.contains("whole-file only"), "{err}");
    }

    #[test]
    fn loudnorm_measured_without_audio_wav_is_rejected() {
        // No audio stream to filter: name both keys, like the
        // `loudnorm=true` precedent. Null/blank/absent WAV all count.
        for wav in [Value::Null, json!(""), json!("   ")] {
            let mut ctx = loudnorm_measured_ctx();
            ctx["audioWavPath"] = wav.clone();
            let err = build_args(&ctx).expect_err("measured without WAV must be rejected");
            assert!(err.contains("ctx.loudnormMeasured"), "wav={wav}: {err}");
            assert!(err.contains("ctx.audioWavPath"), "wav={wav}: {err}");
        }
        let mut ctx = loudnorm_measured_ctx();
        ctx.as_object_mut()
            .expect("ctx object")
            .remove("audioWavPath");
        let err = build_args(&ctx).expect_err("measured without WAV key must be rejected");
        assert!(err.contains("ctx.loudnormMeasured"), "{err}");
        assert!(err.contains("ctx.audioWavPath"), "{err}");
    }

    #[test]
    fn hdr_color_absent_and_null_are_byte_identical_to_baseline() {
        // Absent is the baseline itself (`base_ctx` carries none of the
        // three keys, pinned by `valid_whole_file_argv_is_unchanged_golden`);
        // null per key (alone or all together) must reproduce it exactly.
        let baseline = build_args(&base_ctx()).expect("default ctx builds");
        for key in ["colorPrimaries", "colorTransfer", "colorSpace"] {
            let mut ctx = base_ctx();
            ctx[key] = Value::Null;
            assert_eq!(
                build_args(&ctx).expect("null hdr colour builds"),
                baseline,
                "{key} null must keep the baseline argv"
            );
        }
        let mut ctx = base_ctx();
        ctx["colorPrimaries"] = Value::Null;
        ctx["colorTransfer"] = Value::Null;
        ctx["colorSpace"] = Value::Null;
        assert_eq!(
            build_args(&ctx).expect("all-null hdr colour builds"),
            baseline
        );
    }

    #[test]
    fn hdr_color_all_three_exact_argv_after_codec_before_container() {
        // Exact golden: the whole-file baseline argv with the three
        // baseline bt709 tag pairs (after `-vf`) suppressed and the
        // supplied pairs emitted after the codec args (`-pix_fmt
        // yuv420p`) and before `-c:a` / the container tail, in
        // primaries/transfer/space order. Distinct values per key
        // (bt2020 / smpte2084 / bt2020nc) pin the flag mapping.
        let mut ctx = base_ctx();
        ctx["colorPrimaries"] = json!("bt2020");
        ctx["colorTransfer"] = json!("smpte2084");
        ctx["colorSpace"] = json!("bt2020nc");
        let args = build_args(&ctx).expect("hdr colour ctx builds");
        let expected: Vec<String> = [
            "-y",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "-s",
            "1920x1080",
            "-r",
            "30",
            "-thread_queue_size",
            "64",
            "-protocol_whitelist",
            "file,pipe",
            "-i",
            "pipe:0",
            "-protocol_whitelist",
            "file,pipe",
            "-i",
            "/tmp/audio.wav",
            "-vf",
            "scale=out_color_matrix=bt709:out_range=tv",
            "-color_range",
            "tv",
            "-c:v",
            "libx264",
            "-threads",
            "0",
            "-crf",
            "22",
            "-preset",
            "fast",
            "-g",
            "60",
            "-pix_fmt",
            "yuv420p",
            "-color_primaries",
            "bt2020",
            "-color_trc",
            "smpte2084",
            "-colorspace",
            "bt2020nc",
            "-c:a",
            "aac",
            "-b:a",
            "192k",
            "-movflags",
            "+faststart",
            "-progress",
            "pipe:2",
            "-nostats",
            "/tmp/out.mp4",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(args, expected);
        for flag in ["-color_primaries", "-color_trc", "-colorspace"] {
            assert_eq!(
                args.iter().filter(|a| *a == flag).count(),
                1,
                "{flag}: {}",
                args.join(" ")
            );
        }
    }

    #[test]
    fn hdr_color_each_key_alone_emits_once_after_codec() {
        // Per key: the supplied pair lands immediately after the codec
        // args (before `-c:a` here), exactly once, while the other two
        // baseline bt709 pairs stay at the early tag site.
        let mut ctx = base_ctx();
        ctx["colorPrimaries"] = json!("bt2020");
        let args = build_args(&ctx).expect("primaries-only ctx builds");
        assert!(pair(&args, "-color_primaries", "bt2020"), "{}", args.join(" "));
        assert_eq!(
            args.iter().filter(|a| *a == "-color_primaries").count(),
            1,
            "{}",
            args.join(" ")
        );
        assert!(
            args.join(" ")
                .contains("-pix_fmt yuv420p -color_primaries bt2020 -c:a aac"),
            "{}",
            args.join(" ")
        );
        assert!(pair(&args, "-colorspace", "bt709"), "{}", args.join(" "));
        assert!(pair(&args, "-color_trc", "bt709"), "{}", args.join(" "));
        assert_eq!(args.last().map(String::as_str), Some("/tmp/out.mp4"));

        let mut ctx = base_ctx();
        ctx["colorTransfer"] = json!("smpte2084");
        let args = build_args(&ctx).expect("transfer-only ctx builds");
        assert!(pair(&args, "-color_trc", "smpte2084"), "{}", args.join(" "));
        assert_eq!(
            args.iter().filter(|a| *a == "-color_trc").count(),
            1,
            "{}",
            args.join(" ")
        );
        assert!(
            args.join(" ")
                .contains("-pix_fmt yuv420p -color_trc smpte2084 -c:a aac"),
            "{}",
            args.join(" ")
        );
        assert!(pair(&args, "-colorspace", "bt709"), "{}", args.join(" "));
        assert!(pair(&args, "-color_primaries", "bt709"), "{}", args.join(" "));

        let mut ctx = base_ctx();
        ctx["colorSpace"] = json!("bt2020nc");
        let args = build_args(&ctx).expect("space-only ctx builds");
        assert!(pair(&args, "-colorspace", "bt2020nc"), "{}", args.join(" "));
        assert_eq!(
            args.iter().filter(|a| *a == "-colorspace").count(),
            1,
            "{}",
            args.join(" ")
        );
        assert!(
            args.join(" ")
                .contains("-pix_fmt yuv420p -colorspace bt2020nc -c:a aac"),
            "{}",
            args.join(" ")
        );
        assert!(pair(&args, "-color_primaries", "bt709"), "{}", args.join(" "));
        assert!(pair(&args, "-color_trc", "bt709"), "{}", args.join(" "));
    }

    #[test]
    fn hdr_color_all_allowed_values_are_accepted() {
        // The full allowed subset per key (MIGRATION 3.10.7 enums):
        // every value builds and emits its pair exactly once.
        for value in ["bt709", "bt2020", "smpte170m"] {
            let mut ctx = base_ctx();
            ctx["colorPrimaries"] = json!(value);
            let args = build_args(&ctx).expect("allowed primaries builds");
            assert!(pair(&args, "-color_primaries", value), "{value}: {}", args.join(" "));
            assert_eq!(args.iter().filter(|a| *a == "-color_primaries").count(), 1);
        }
        for value in ["bt709", "bt2020_10", "bt2020_12", "arib-std-b67", "smpte2084", "linear"] {
            let mut ctx = base_ctx();
            ctx["colorTransfer"] = json!(value);
            let args = build_args(&ctx).expect("allowed transfer builds");
            assert!(pair(&args, "-color_trc", value), "{value}: {}", args.join(" "));
            assert_eq!(args.iter().filter(|a| *a == "-color_trc").count(), 1);
        }
        for value in ["bt709", "bt2020nc", "bt2020c", "smpte170m"] {
            let mut ctx = base_ctx();
            ctx["colorSpace"] = json!(value);
            let args = build_args(&ctx).expect("allowed space builds");
            assert!(pair(&args, "-colorspace", value), "{value}: {}", args.join(" "));
            assert_eq!(args.iter().filter(|a| *a == "-colorspace").count(), 1);
        }
    }

    #[test]
    fn hdr_color_values_normalize_case_insensitively_to_lowercase() {
        let mut ctx = base_ctx();
        ctx["colorPrimaries"] = json!("BT2020");
        ctx["colorTransfer"] = json!("SMPTE2084");
        ctx["colorSpace"] = json!("Bt2020NC");
        let args = build_args(&ctx).expect("mixed-case hdr colour builds");
        assert!(pair(&args, "-color_primaries", "bt2020"), "{}", args.join(" "));
        assert!(pair(&args, "-color_trc", "smpte2084"), "{}", args.join(" "));
        assert!(pair(&args, "-colorspace", "bt2020nc"), "{}", args.join(" "));
        for supplied in ["BT2020", "SMPTE2084", "Bt2020NC"] {
            assert!(!args.iter().any(|a| a == supplied), "{}", args.join(" "));
        }
    }

    #[test]
    fn hdr_color_invalid_values_are_rejected_naming_key_and_value() {
        // Outside the allowed subset (even values ffmpeg itself knows,
        // e.g. `rgb` / `bt601`), blank, and wrong-typed values are Errs
        // naming both `ctx.<key>` and the supplied value.
        for (key, value) in [
            ("colorPrimaries", json!("bt601")),
            ("colorPrimaries", json!("BT601")),
            ("colorPrimaries", json!("")),
            ("colorPrimaries", json!(42)),
            ("colorTransfer", json!("iec61966-2-1")),
            ("colorTransfer", json!("   ")),
            ("colorTransfer", json!(true)),
            ("colorSpace", json!("rgb")),
            ("colorSpace", json!("bt601")),
            ("colorSpace", json!([])),
        ] {
            let mut ctx = base_ctx();
            ctx[key] = value.clone();
            let err = build_args(&ctx).expect_err("invalid hdr colour must be rejected");
            assert!(
                err.contains(&format!("ctx.{key}")),
                "{key}={value}: {err}"
            );
            assert!(
                err.contains(&value.to_string()),
                "{key}={value}: {err}"
            );
        }
        // Validation precedes the segment gate: an invalid value in a
        // segment ctx still gets the key+value error.
        let mut ctx = segment_ctx();
        ctx["colorPrimaries"] = json!("bt601");
        let err = build_args(&ctx).expect_err("invalid segment hdr colour rejected");
        assert!(err.contains("ctx.colorPrimaries"), "{err}");
        assert!(err.contains("bt601"), "{err}");
    }

    #[test]
    fn hdr_color_in_segment_mode_is_rejected_not_dropped() {
        // Pinned decision (see the module header): segment pieces are
        // stream-copy joined into mp4/mov finals outside this builder
        // with no join argv reasserting the metadata, so any supplied
        // key is rejected in segment mode like loudnorm rather than
        // silently dropped -- per key, and naming all keys together.
        for (key, value) in [
            ("colorPrimaries", "bt2020"),
            ("colorTransfer", "smpte2084"),
            ("colorSpace", "bt2020nc"),
        ] {
            let mut ctx = segment_ctx();
            ctx[key] = json!(value);
            let err = build_args(&ctx).expect_err("segment + hdr colour must be rejected");
            assert!(err.contains(&format!("ctx.{key}")), "{key}: {err}");
            assert!(err.contains("segment mode yet"), "{key}: {err}");
            assert!(err.contains("whole-file only"), "{key}: {err}");
        }
        let mut ctx = segment_ctx();
        ctx["colorPrimaries"] = json!("bt2020");
        ctx["colorTransfer"] = json!("smpte2084");
        ctx["colorSpace"] = json!("bt2020nc");
        let err = build_args(&ctx).expect_err("segment + all hdr colour rejected");
        assert!(err.contains("ctx.colorPrimaries"), "{err}");
        assert!(err.contains("ctx.colorTransfer"), "{err}");
        assert!(err.contains("ctx.colorSpace"), "{err}");
        assert!(err.contains("whole-file only"), "{err}");
    }

    #[test]
    fn hdr_color_mkv_whole_file_is_allowed_before_container_tail() {
        // Colour tags are container-agnostic (like loudnorm's `-af`):
        // mkv emission lands after the codec args, before `-f matroska`.
        let mut ctx = mkv_ctx();
        ctx["colorPrimaries"] = json!("bt2020");
        let args = build_args(&ctx).expect("mkv + hdr colour builds");
        assert!(pair(&args, "-color_primaries", "bt2020"), "{}", args.join(" "));
        assert_eq!(
            args.iter().filter(|a| *a == "-color_primaries").count(),
            1,
            "{}",
            args.join(" ")
        );
        assert!(pair(&args, "-f", "matroska"), "{}", args.join(" "));
        assert!(
            args.join(" ").contains("-pix_fmt yuv420p -color_primaries bt2020 -c:a aac"),
            "{}",
            args.join(" ")
        );
        assert_eq!(args.last().map(String::as_str), Some("/tmp/out.mkv"));
    }

    #[test]
    fn video_filter_appends_after_pinned_scale_as_single_arg() {
        let baseline = build_args(&base_ctx()).expect("default ctx builds");

        let mut ctx = base_ctx();
        ctx["videoFilter"] =
            json!("eq=brightness=0.25:contrast=1.2:saturation=0.7,gblur=sigma=4");
        let args = build_args(&ctx).expect("videoFilter ctx builds");
        assert!(pair(
            &args,
            "-vf",
            "scale=out_color_matrix=bt709:out_range=tv,\
             eq=brightness=0.25:contrast=1.2:saturation=0.7,gblur=sigma=4"
        ));
        assert!(!pair(
            &args,
            "-vf",
            "scale=out_color_matrix=bt709:out_range=tv"
        ));
        assert_eq!(args.iter().filter(|a| *a == "-vf").count(), 1);
        // Only the `-vf` value differs from the no-filter argv.
        assert_eq!(args.len(), baseline.len());
        let vf_at = args.iter().position(|a| a == "-vf").expect("-vf present");
        let mut unfiltered = args.clone();
        unfiltered[vf_at + 1] = "scale=out_color_matrix=bt709:out_range=tv".to_string();
        assert_eq!(unfiltered, baseline);

        // Surrounding whitespace is trimmed before appending.
        let mut ctx = base_ctx();
        ctx["videoFilter"] = json!("  eq=brightness=0.1  ");
        let args = build_args(&ctx).expect("padded videoFilter builds");
        assert!(pair(
            &args,
            "-vf",
            "scale=out_color_matrix=bt709:out_range=tv,eq=brightness=0.1"
        ));

        // Segment mode carries the same filter so pieces join consistently.
        let mut ctx = segment_ctx();
        ctx["videoFilter"] = json!("eq=brightness=0.1");
        let args = build_args(&ctx).expect("segment videoFilter builds");
        assert!(pair(
            &args,
            "-vf",
            "scale=out_color_matrix=bt709:out_range=tv,eq=brightness=0.1"
        ));
    }

    #[test]
    fn video_filter_absent_blank_null_and_non_string_are_ignored() {
        let baseline = build_args(&base_ctx()).expect("default ctx builds");
        // Absent is the baseline itself (pinned by the golden tests above);
        // every value below must keep the argv byte-identical to it.
        for value in [
            json!(""),
            json!("   "),
            json!("\t\n "),
            Value::Null,
            json!(42),
            json!(true),
            json!(["eq=brightness=0.1"]),
            json!({ "chain": "eq=brightness=0.1" }),
        ] {
            let mut ctx = base_ctx();
            ctx["videoFilter"] = value.clone();
            assert_eq!(
                build_args(&ctx).expect("ignored videoFilter builds"),
                baseline,
                "videoFilter {value} must keep the default argv"
            );
        }
        // `extraFilters` is deliberately not an alias: it changes nothing.
        let mut ctx = base_ctx();
        ctx["extraFilters"] = json!("eq=brightness=0.1");
        assert_eq!(
            build_args(&ctx).expect("extraFilters ctx builds"),
            baseline
        );
    }

    #[test]
    fn video_filter_control_or_unsafe_chars_and_leading_dash_are_ignored() {
        let baseline = build_args(&base_ctx()).expect("default ctx builds");
        for value in [
            "eq=brightness=0.1\n,gblur=sigma=4",
            "eq=brightness=0.1\u{0}",
            "eq=brightness=0.1\rgblur=sigma=4",
            "eq=brightness=0.1\tcontrast=1.2",
            "-eq=brightness=0.1",
            "eq=brightness=0.1;eq=contrast=1.2",
            "eq=brightness='0.1'",
            "crop=iw/2:ih/2",
            "[v]eq=brightness=0.1",
        ] {
            let mut ctx = base_ctx();
            ctx["videoFilter"] = json!(value);
            assert_eq!(
                build_args(&ctx).expect("invalid videoFilter builds"),
                baseline,
                "videoFilter {value:?} must keep the default argv"
            );
        }
    }

    #[test]
    fn protocol_whitelist_precedes_every_input() {
        // T858 (T850 residual, queued/editor-core path): for each `-i`
        // index, the previous two elements are exactly
        // `-protocol_whitelist`, `file,pipe`. Input options are per-input
        // in ffmpeg, so the pair must repeat before every `-i`, not appear
        // once. Modes covered: whole-file pipe+wav, whole-file pipe-only
        // (video-only), whole-file pipe+wav+sidecar, whole-file
        // pipe+sidecar (the file inputs here are the WAV/sidecar -- this
        // builder has no file *video* input; video is always `pipe:0`),
        // and segment pipe-only. No mode has zero `-i`: `pipe:0` is
        // unconditional, so every successful argv carries >= 1 pair.
        fn scan(args: &[String], expected_inputs: usize) {
            let mut inputs = 0usize;
            for (idx, arg) in args.iter().enumerate() {
                if arg == "-i" {
                    inputs += 1;
                    assert!(
                        idx >= 2
                            && args[idx - 2].as_str() == "-protocol_whitelist"
                            && args[idx - 1].as_str() == "file,pipe",
                        "input #{inputs} at {idx} lacks preceding whitelist pair: {}",
                        args.join(" ")
                    );
                }
            }
            assert_eq!(inputs, expected_inputs, "{}", args.join(" "));
            assert_eq!(
                args.iter()
                    .filter(|a| *a == "-protocol_whitelist")
                    .count(),
                expected_inputs,
                "{}",
                args.join(" ")
            );
        }

        // Whole-file pipe + WAV (base_ctx): 2 inputs.
        scan(&build_args(&base_ctx()).expect("pipe+wav builds"), 2);

        // Whole-file pipe only (no WAV): 1 input.
        let mut ctx = base_ctx();
        ctx["audioWavPath"] = Value::Null;
        scan(&build_args(&ctx).expect("pipe-only builds"), 1);

        // Whole-file pipe + WAV + caption sidecar (file input): 3 inputs.
        let mut ctx = base_ctx();
        ctx["captionSidecarPath"] = json!("/tmp/captions.srt");
        scan(&build_args(&ctx).expect("pipe+wav+sidecar builds"), 3);

        // Whole-file pipe + sidecar, no WAV: 2 inputs.
        let mut ctx = base_ctx();
        ctx["audioWavPath"] = Value::Null;
        ctx["captionSidecarPath"] = json!("/tmp/captions.srt");
        scan(&build_args(&ctx).expect("pipe+sidecar builds"), 2);

        // Caption burn-in adds no `-i` (the `subtitles` filter opens the
        // sidecar itself, it is not a demuxer input): pipe+WAV+burn-in is
        // 2 inputs, pipe-only+burn-in is 1.
        let mut ctx = base_ctx();
        ctx["captionSidecarPath"] = json!("/tmp/captions.ass");
        ctx["captionBurnIn"] = json!(true);
        scan(&build_args(&ctx).expect("pipe+wav+burn-in builds"), 2);

        let mut ctx = base_ctx();
        ctx["audioWavPath"] = Value::Null;
        ctx["captionSidecarPath"] = json!("/tmp/captions.ass");
        ctx["captionBurnIn"] = json!(true);
        scan(&build_args(&ctx).expect("pipe-only+burn-in builds"), 1);

        // Segment mode: pipe only (WAV ignored there): 1 input.
        scan(&build_args(&segment_ctx()).expect("segment builds"), 1);
    }

    #[test]
    fn validate_export_ctx_extracts_valid_spec() {
        assert_eq!(
            validate_export_ctx(&base_ctx()).expect("valid ctx"),
            ExportSpec {
                width: 1920,
                height: 1080,
                frame_rate: 30.0,
                total_frames: Some(900),
                output_path: "/tmp/out.mp4".to_string(),
            }
        );
        assert_eq!(
            validate_export_ctx(&segment_ctx()).expect("valid segment ctx"),
            ExportSpec {
                width: 1920,
                height: 1080,
                frame_rate: 30.0,
                total_frames: Some(180),
                output_path: "/sess/segment-0002.ts".to_string(),
            }
        );
        // Minimal ctx-only shape: `settings` is not required by the
        // validator when ctx supplies every fallback-capable field, and
        // a fractional frame rate is kept verbatim (the builder's rule).
        let minimal = json!({
            "width": 1280, "height": 720, "frameRate": 29.97,
            "totalFrames": 300, "outputPath": "/tmp/min.mp4"
        });
        assert_eq!(
            validate_export_ctx(&minimal).expect("minimal ctx"),
            ExportSpec {
                width: 1280,
                height: 720,
                frame_rate: 29.97,
                total_frames: Some(300),
                output_path: "/tmp/min.mp4".to_string(),
            }
        );
        // Absent/null `totalFrames` extracts as `None`; an integral
        // float keeps the builder's former `as_f64` acceptance.
        let mut ctx = base_ctx();
        ctx.as_object_mut()
            .expect("ctx object")
            .remove("totalFrames");
        assert_eq!(
            validate_export_ctx(&ctx).expect("no totalFrames").total_frames,
            None
        );
        let mut ctx = base_ctx();
        ctx["totalFrames"] = Value::Null;
        assert_eq!(
            validate_export_ctx(&ctx).expect("null totalFrames").total_frames,
            None
        );
        let mut ctx = base_ctx();
        ctx["totalFrames"] = json!(900.0);
        assert_eq!(
            validate_export_ctx(&ctx).expect("float totalFrames").total_frames,
            Some(900)
        );
        // Settings fallback (the builder's rule): with the ctx copies
        // removed, dims/rate come from `settings.*`...
        let mut ctx = base_ctx();
        for key in ["width", "height", "frameRate"] {
            ctx.as_object_mut().expect("ctx object").remove(key);
        }
        ctx["settings"]["width"] = json!(1280);
        ctx["settings"]["height"] = json!(720);
        ctx["settings"]["frameRate"] = json!(24);
        assert_eq!(
            validate_export_ctx(&ctx).expect("settings fallback ctx"),
            ExportSpec {
                width: 1280,
                height: 720,
                frame_rate: 24.0,
                total_frames: Some(900),
                output_path: "/tmp/out.mp4".to_string(),
            }
        );
        // ...and a present ctx value still wins over the settings copy.
        let mut ctx = base_ctx();
        ctx["settings"]["width"] = json!(640);
        assert_eq!(
            validate_export_ctx(&ctx).expect("ctx precedence ctx").width,
            1920
        );
        // `outputPath` is preserved verbatim (trimming is only the
        // builder's emptiness check), exactly as the argv push did.
        let mut ctx = base_ctx();
        ctx["outputPath"] = json!("  /tmp/out.mp4  ");
        assert_eq!(
            validate_export_ctx(&ctx).expect("padded outputPath ctx").output_path,
            "  /tmp/out.mp4  "
        );
    }

    #[test]
    fn validate_export_ctx_rejects_invalid_fields_naming_field() {
        // width: missing in both places (base settings carry no width),
        // zero/negative/fractional/wrong-typed, and above u32::MAX.
        let mut ctx = base_ctx();
        ctx.as_object_mut().expect("ctx object").remove("width");
        let err = validate_export_ctx(&ctx).expect_err("missing width rejected");
        assert!(err.contains("ctx.width"), "{err}");
        for value in [
            json!(0),
            json!(-1920),
            json!(1920.5),
            json!("1920"),
            json!(true),
            json!(5_000_000_000u64),
        ] {
            let mut ctx = base_ctx();
            ctx["width"] = value.clone();
            let err = validate_export_ctx(&ctx).expect_err("invalid width rejected");
            assert!(err.contains("ctx.width"), "width={value}: {err}");
        }
        // Shadowing (the builder's rule): an invalid ctx width does not
        // fall back to a valid settings width.
        let mut ctx = base_ctx();
        ctx["width"] = json!("1920");
        ctx["settings"]["width"] = json!(1920);
        let err = validate_export_ctx(&ctx).expect_err("shadowed width rejected");
        assert!(err.contains("ctx.width"), "{err}");

        // height: same rule set as width.
        let mut ctx = base_ctx();
        ctx.as_object_mut().expect("ctx object").remove("height");
        let err = validate_export_ctx(&ctx).expect_err("missing height rejected");
        assert!(err.contains("ctx.height"), "{err}");
        for value in [
            json!(0),
            json!(-1080),
            json!(1080.5),
            json!("1080"),
            json!(true),
            json!(5_000_000_000u64),
        ] {
            let mut ctx = base_ctx();
            ctx["height"] = value.clone();
            let err = validate_export_ctx(&ctx).expect_err("invalid height rejected");
            assert!(err.contains("ctx.height"), "height={value}: {err}");
        }

        // frameRate: missing in both places, zero/negative (fps <= 0),
        // wrong-typed, and shadowed by an invalid ctx value.
        let mut ctx = base_ctx();
        ctx.as_object_mut()
            .expect("ctx object")
            .remove("frameRate");
        let err = validate_export_ctx(&ctx).expect_err("missing frameRate rejected");
        assert!(err.contains("ctx.frameRate"), "{err}");
        for value in [json!(0), json!(-30), json!("30"), json!(true)] {
            let mut ctx = base_ctx();
            ctx["frameRate"] = value.clone();
            let err = validate_export_ctx(&ctx).expect_err("invalid frameRate rejected");
            assert!(err.contains("ctx.frameRate"), "frameRate={value}: {err}");
        }
        let mut ctx = base_ctx();
        ctx["frameRate"] = json!(0);
        ctx["settings"]["frameRate"] = json!(30);
        let err = validate_export_ctx(&ctx).expect_err("shadowed frameRate rejected");
        assert!(err.contains("ctx.frameRate"), "{err}");

        // outputPath: missing, blank, or non-string (ctx only, no
        // settings fallback in the builder).
        let mut ctx = base_ctx();
        ctx.as_object_mut()
            .expect("ctx object")
            .remove("outputPath");
        let err = validate_export_ctx(&ctx).expect_err("missing outputPath rejected");
        assert!(err.contains("ctx.outputPath"), "{err}");
        for value in [json!(""), json!("   "), json!(42), Value::Null, json!(true)] {
            let mut ctx = base_ctx();
            ctx["outputPath"] = value.clone();
            let err = validate_export_ctx(&ctx).expect_err("invalid outputPath rejected");
            assert!(err.contains("ctx.outputPath"), "outputPath={value}: {err}");
        }

        // totalFrames: malformed values are rejected naming the field
        // (new in T1015; the builder previously never read the key).
        for value in [
            json!("900"),
            json!(900.5),
            json!(-1),
            json!(true),
            json!(1e30),
        ] {
            let mut ctx = base_ctx();
            ctx["totalFrames"] = value.clone();
            let err = validate_export_ctx(&ctx).expect_err("invalid totalFrames rejected");
            assert!(
                err.contains("ctx.totalFrames"),
                "totalFrames={value}: {err}"
            );
        }

        // A present, non-null `settings` must be an object (the
        // builder's rule), even when ctx supplies every other field.
        let mut ctx = base_ctx();
        ctx["settings"] = json!("not-an-object");
        let err = validate_export_ctx(&ctx).expect_err("non-object settings rejected");
        assert!(err.contains("ctx.settings"), "{err}");
        assert!(err.contains("must be an object"), "{err}");
    }

    #[test]
    fn valid_whole_file_argv_is_unchanged_golden() {
        // Full-argv golden for the valid fixture (T1015 delegation must
        // not change the argv; the pair-wise asserts in
        // `default_h264_argv_matches_electron_shape` pin the same
        // elements). 1920x1080@30, quality 80 balanced -> crf 22/fast,
        // keyframe 60, mixdown WAV at 192k.
        let args = build_args(&base_ctx()).expect("default ctx builds");
        let expected: Vec<String> = [
            "-y",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "-s",
            "1920x1080",
            "-r",
            "30",
            "-thread_queue_size",
            "64",
            "-protocol_whitelist",
            "file,pipe",
            "-i",
            "pipe:0",
            "-protocol_whitelist",
            "file,pipe",
            "-i",
            "/tmp/audio.wav",
            "-vf",
            "scale=out_color_matrix=bt709:out_range=tv",
            "-colorspace",
            "bt709",
            "-color_primaries",
            "bt709",
            "-color_trc",
            "bt709",
            "-color_range",
            "tv",
            "-c:v",
            "libx264",
            "-threads",
            "0",
            "-crf",
            "22",
            "-preset",
            "fast",
            "-g",
            "60",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-b:a",
            "192k",
            "-movflags",
            "+faststart",
            "-progress",
            "pipe:2",
            "-nostats",
            "/tmp/out.mp4",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(args, expected);
    }

    #[test]
    fn builder_rejects_invalid_export_ctx_naming_field() {
        // T1015: `build_args` delegates to `validate_export_ctx` at its
        // geometry extraction point, so an invalid geometry/timing/
        // output ctx now fails there with the same field-naming message
        // class the inline builder produced (totalFrames excepted: it
        // is newly validated). Every case keeps the earlier builder
        // gates (codec/container/HDR/rate/encoder) valid.
        let mut ctx = base_ctx();
        ctx["width"] = json!(0);
        let err = build_args(&ctx).expect_err("invalid width must be rejected");
        assert!(err.contains("ctx.width"), "{err}");

        let mut ctx = base_ctx();
        ctx.as_object_mut().expect("ctx object").remove("height");
        let err = build_args(&ctx).expect_err("missing height must be rejected");
        assert!(err.contains("ctx.height"), "{err}");

        let mut ctx = base_ctx();
        ctx["frameRate"] = json!(0);
        let err = build_args(&ctx).expect_err("invalid frameRate must be rejected");
        assert!(err.contains("ctx.frameRate"), "{err}");

        let mut ctx = base_ctx();
        ctx["outputPath"] = json!("   ");
        let err = build_args(&ctx).expect_err("blank outputPath must be rejected");
        assert!(err.contains("ctx.outputPath"), "{err}");

        let mut ctx = base_ctx();
        ctx["totalFrames"] = json!("900");
        let err = build_args(&ctx).expect_err("invalid totalFrames must be rejected");
        assert!(err.contains("ctx.totalFrames"), "{err}");
    }

    #[test]
    fn thread_queue_size_matches_electron() {
        // apps/desktop/test/build-args.test.ts: 64 @1080p, 16 @4K, 4 @8K.
        assert_eq!(thread_queue_size(1920, 1080), 64);
        assert_eq!(thread_queue_size(3840, 2160), 16);
        assert_eq!(thread_queue_size(7680, 4320), 4);
    }

    #[test]
    fn stream_copy_args_exact_golden() {
        // T1806: whole-file stream copy, exact argv (no encode args, no
        // `-y`, `file`-only whitelist, output last).
        let args = build_stream_copy_args("/tmp/in.mp4", "/tmp/out.mp4");
        let expected: Vec<String> = [
            "-hide_banner",
            "-protocol_whitelist",
            "file",
            "-i",
            "/tmp/in.mp4",
            "-map",
            "0",
            "-c",
            "copy",
            "/tmp/out.mp4",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(args, expected);
    }

    #[test]
    fn stream_copy_eligible_matrix() {
        // Match: ctx dims.
        assert_eq!(
            stream_copy_eligible(&json!({ "width": 1920, "height": 1080 }), 1920, 1080),
            Ok(true)
        );
        // Match via the settings fallback (the `validate_export_ctx` keys).
        assert_eq!(
            stream_copy_eligible(
                &json!({ "settings": { "width": 1920, "height": 1080 } }),
                1920,
                1080
            ),
            Ok(true)
        );
        // Ctx wins over settings (same precedence as the builder).
        let ctx = json!({
            "width": 1280, "height": 720,
            "settings": { "width": 1920, "height": 1080 }
        });
        assert_eq!(stream_copy_eligible(&ctx, 1280, 720), Ok(true));
        assert_eq!(stream_copy_eligible(&ctx, 1920, 1080), Ok(false));
        // Integral floats are accepted, mirroring `positive_int`.
        assert_eq!(
            stream_copy_eligible(&json!({ "width": 1920.0, "height": 1080.0 }), 1920, 1080),
            Ok(true)
        );

        // Mismatch on either dim.
        let ctx = json!({ "width": 1920, "height": 1080 });
        assert_eq!(stream_copy_eligible(&ctx, 1280, 1080), Ok(false));
        assert_eq!(stream_copy_eligible(&ctx, 1920, 720), Ok(false));
        assert_eq!(stream_copy_eligible(&ctx, 0, 0), Ok(false));

        // Absent (either dim, in both places) is Ok(false), not an Err.
        assert_eq!(stream_copy_eligible(&json!({}), 1920, 1080), Ok(false));
        assert_eq!(
            stream_copy_eligible(&json!({ "width": null, "height": null }), 1920, 1080),
            Ok(false)
        );
        assert_eq!(
            stream_copy_eligible(&json!({ "width": 1920 }), 1920, 1080),
            Ok(false)
        );
        assert_eq!(
            stream_copy_eligible(&json!({ "settings": { "height": 1080 } }), 1920, 1080),
            Ok(false)
        );

        // Malformed dims: Err naming the offending key.
        for (ctx, key) in [
            (json!({ "width": "1920", "height": 1080 }), "ctx.width"),
            (json!({ "width": 1920.5, "height": 1080 }), "ctx.width"),
            (json!({ "width": 1920, "height": 0 }), "ctx.height"),
            (json!({ "width": 1920, "height": -1080 }), "ctx.height"),
            (json!({ "width": 1920, "height": true }), "ctx.height"),
            (json!({ "settings": { "width": 1920, "height": "1080" } }), "ctx.height"),
        ] {
            let err = stream_copy_eligible(&ctx, 1920, 1080)
                .expect_err("malformed dim must be rejected");
            assert!(err.contains(key), "{key}: {err}");
        }
        // Beyond u32: Err naming the key and the u32 bound.
        let err = stream_copy_eligible(
            &json!({ "width": 4294967296u64, "height": 1080 }),
            1920,
            1080,
        )
        .expect_err("oversized width must be rejected");
        assert!(err.contains("ctx.width"), "{err}");
        assert!(err.contains("u32"), "{err}");
        // A present-but-malformed ctx dim shadows a valid settings dim
        // (no fallback), mirroring `validate_export_ctx`.
        let ctx = json!({
            "width": "1920", "height": 1080,
            "settings": { "width": 1920 }
        });
        let err = stream_copy_eligible(&ctx, 1920, 1080)
            .expect_err("shadowed malformed width must be rejected");
        assert!(err.contains("ctx.width"), "{err}");
    }
}
