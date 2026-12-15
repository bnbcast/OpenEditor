//! Serial ffmpeg export engine (native, T513): build the ffmpeg argv for a
//! whole-file export (MP4 by default), spawn ffmpeg with it, and surface
//! progress parsed from ffmpeg's stderr.
//!
//! The argv conventions mirror the Tauri export path
//! (`apps/desktop-tauri/src-tauri/src/commands/export_args.rs`): `-y` first,
//! SDR BT.709 colour pipeline, `-c:v libx264`, `-pix_fmt yuv420p`,
//! `-preset fast` (the `balanced` default), `-c:a aac` with the audio
//! bitrate clamped to 32..=512 kbps, `-movflags +faststart` for MP4
//! (muxer inferred from the `.mp4` output path, so no `-f` is emitted;
//! [`ExportFormat::Mkv`] instead emits an explicit `-f matroska` before
//! the output), and
//! `-progress pipe:2 -nostats` last-but-one. Two deliberate differences from
//! `export_args.rs`: rate control is the explicit `-b:v <kbps>k` bitrate from
//! [`ExportSettings`] instead of constant-quality CRF, and arguments are
//! `OsString`s passed straight to `Command::args` -- there is no shell
//! anywhere in this path, so paths containing spaces or shell metacharacters
//! stay single argv elements exactly as given. One deliberate addition
//! over `export_args.rs` (T850/F1): `-protocol_whitelist file,pipe`
//! before every `-i`, so no input (pipe frames, PNG pattern, or WAV)
//! can be opened over a network protocol by a crafted path.
//!
//! Inputs: [`VideoInputSpec::Pipe`] reproduces the Tauri rawvideo pipe input
//! (`-f rawvideo -pix_fmt rgba -s WxH -r FPS -thread_queue_size N
//! -i pipe:0`) and [`VideoInputSpec::PngSequence`] encodes a rendered PNG
//! image sequence (`-framerate FPS -i <pattern>`, e.g. `frame-%06d.png`).
//! An optional mixdown WAV ([`build_ffmpeg_args`] `wav_path`) joins as the
//! second input and is encoded to AAC; without it the export is video-only.
//!
//! [`build_ffmpeg_args_with_effects`] is the effects-aware variant of
//! [`build_ffmpeg_args`]: when [`crate::effects::ffmpeg_filter_chain`]
//! yields a chain for the supplied [`EffectState`] slice, it is appended
//! after the `scale=` segment inside the single `-vf` argv element
//! (`scale=...,<chain>`); disabled/neutral/empty effects yield exactly
//! the [`build_ffmpeg_args`] argv. [`ExportSettings`] deliberately gains
//! no effects field (existing struct literals stay valid) -- callers
//! thread the slice through the `*_with_effects` entry points instead.
//! This covers only this direct builder/runners: the export-queue
//! runner spawns editor-core-built argv, not this builder, so effects
//! do not reach queued exports through here.
//!
//! [`build_ffmpeg_args_with_caption_burnin`] is the caption-burn-in
//! variant of the effects builder: with `burn_in_ass` present it
//! appends `,subtitles=<escaped-path>` LAST inside the same single
//! `-vf` element (after `scale=` and any effects chain), using
//! [`escape_subtitles_filter_path`] for the filter-argument path
//! (CAPTION-BURNIN-DESIGN §5.2 rule); `None`/empty leaves the argv
//! identical to [`build_ffmpeg_args_with_effects`].
//! [`ffmpeg_has_subtitles_filter`] is the pure `-filters` probe
//! predicate (delegating to editor-core's parser, T1277) a spawn-layer
//! caller uses to decide whether burn-in is available before building
//! with it. [`write_captions_ass_sidecar`] renders `cues` with the
//! captions module's default-style ASS builder and writes the sidecar
//! file a caller then passes to the burn-in builder/runner (empty cue
//! slices are rejected there -- see its docs);
//! [`write_captions_ass_sidecar_styled`] is the same writer with an
//! optional persisted [`model::SubtitleStyle`] mapped through
//! [`ass_style_from_subtitle`] (`None` is byte-identical to the
//! existing default-style writer).
//! [`ass_style_from_subtitle`] maps a [`model::SubtitleStyle`] onto
//! the captions builder's style struct and
//! [`subtitle_style_to_ass_style`] renders that mapping as the
//! builder's exact `Style:` line, for callers that carry a persisted
//! subtitle style instead of the default; [`ass_color_from_hex`] is
//! the shared `#hex` -> ASS `&HAABBGGRR` colour conversion (see
//! their docs for the fields ASS cannot represent). Integrator note: no
//! queue/app wiring lives here -- the
//! export-queue ctx should set `captionBurnIn=true` plus the sidecar
//! path only when the probe passes (editor-core T1264), degrading to
//! the existing mux/omission behaviour otherwise.
//!
//! Phase-1 stabilization two-pass builders and runner
//! (STABILIZATION-AUDIT §6 option A seam (a), MIGRATION 3.5.5):
//! [`VidstabSettings`] carries the inspector `smoothness` (`0..=1`)
//! and derives the vidstabdetect/transform parameters by the audit
//! §5 web-gen-2 mapping; [`build_vidstabdetect_args`] builds pass 1
//! (detect into a `.trf` file), [`vidstabtransform_filter`] is the
//! reusable pass-2 filter fragment, [`build_vidstabtransform_args`]
//! builds the standalone transform pre-pass encode to an
//! intermediate file, and [`filters_offer_vidstab`] is the pure
//! `-filters` probe. The runner half is stage `'stabilize'`:
//! [`run_stabilization_prepare_stage`] (and its observed sibling)
//! probe-gates both filters, then per clip whose
//! [`ExportClipSpec::stabilization`] is `Some` runs detect +
//! transform over the whole source into temp intermediates and
//! rewrites that spec's `source` at the intermediate, so the
//! unchanged stage `'video'` concat trims/encodes stabilized
//! pictures. [`run_native_export_stages`] runs it before stage
//! `'mixdown'` (the queue's observed native runner mirrors it as
//! `NativeExportStage::Stabilize`); clips with stabilization
//! disabled/absent take no stage and spawn no probe.
//!
//! In-stream CEA-608 caption embed (T2330 M2+M3, stage `'sei'`):
//! [`embed_sei_into_mp4_file`] is the file-level port of web
//! `caption-sei-embed.ts` -- it grows the captioned samples of a
//! finished MP4 with A/53 SEI NALs (built by
//! `crate::captions::build_cea608_sei_nal` /
//! `insert_sei_into_avcc_sample_with_length_size`) and patches the
//! sample tables in place, re-encoding nothing.
//! [`run_native_export_stages`] runs it between `'mux'` and
//! `'finish'` when [`NativeExportStages::sei_schedule`] is
//! non-empty (from [`ExportSettings::sei_embed`] via
//! `crate::captions::caption_frame_schedule` in
//! [`run_native_export_with_options`]); the queue runner mirrors it
//! as `NativeExportStage::Sei` off
//! `crate::export_queue::NativeExportPlan::sei_schedule`.
//!
//! Future-compositing pure builders (no wiring in this change):
//! [`concat_filter_complex`] and [`audio_mixdown_filter_complex`] build
//! exact `-filter_complex` strings, and [`build_mixdown_args`] builds the
//! standalone WAV-mixdown argv on top of the latter. [`XfadeJoin`] /
//! [`xfade_join_filter`] (T2024) build the single two-stream `xfade`
//! join fragment, validating the transition name against the
//! `crate::transitions` allowlist plus the directional
//! `wipe`/`slide` names an edited `params.direction` resolves to
//! at extract (T2557; see [`XfadeJoin`]). [`ExportClipSpec`],
//! [`concat_video_filter_complex`] and [`build_concat_export_args`] add
//! the P0 cuts-only video-only concat shape on top of those.
//! [`export_specs_from_project`] (Phase 0) snapshots a typed
//! [`model::Project`] into those specs plus the audio mixdown's
//! [`crate::audio_mixdown::MixdownClip`]s;
//! [`export_specs_from_project_ranged`] (T1723) is its range-aware
//! variant: `None` is byte-identical to the base extractor, and
//! `Some((start, end))` trims/rebases the video and audio specs to
//! the clamped range. [`run_concat_stage`]
//! (EXPORT-RUNNER-INTEGRATION-SPEC Phase 1, stage `'video'`) is the
//! spawning runner for [`build_concat_export_args`],
//! [`run_final_mux_stage`] (stage `'mux'`) is the spawning runner for
//! [`build_final_mux_args`] (which stream-copies the stage-`'video'`
//! intermediate and encodes the mixdown WAV to AAC into the output),
//! and [`run_loudnorm_two_pass_stage`] (stage `'loudness'`,
//! LOUDNORM-RUNNER-SPEC Phase 1) is the measure+apply runner that
//! writes the normalized WAV the mux consumes. [`TempExportDir`]
//! (EXPORT-RUNNER-INTEGRATION-SPEC §5) owns the job-unique temp
//! directory the stage runners write scratch into (`mixdown.wav`,
//! `loudnorm.wav`, `video.mp4|mkv`, `final.partial`); its `Drop`
//! removes the tree on every terminal path and
//! [`TempExportDir::finish`] promotes `final.partial` to the user's
//! output path. [`run_native_export_stages`] is the orchestrator that
//! runs those stages in spec order into a caller-supplied
//! [`TempExportDir`] (mixdown, optional loudness, video, mux, finish).
//! [`run_native_export`] is the top-level entry point over it: it
//! extracts the specs from a [`model::Project`], owns the temp dir,
//! and delegates to [`run_native_export_stages`].
//! [`build_concat_export_args_with_burnin`] is the caption-burn-in
//! variant of the concat builder (CAPTION-BURNIN-DESIGN native path,
//! EXPORT-RUNNER-INTEGRATION-SPEC §10): because the concat stage
//! encodes (it does not stream-copy), burn-in belongs in its
//! `-filter_complex` chain as a post-concat `subtitles` segment --
//! `<base>;[v]subtitles='<esc>'[vout]` with `-map [vout]`, subtitles
//! LAST after the concat node (or after the single clip's scale
//! chain) -- while `None` delegates byte-identically. Its runners
//! [`run_concat_stage_with_burnin`] /
//! [`run_concat_stage_observed_with_burnin`] and the
//! [`NativeExportStages::burn_in_ass`] toggle thread a sidecar path
//! into stage `'video'`; [`run_native_export_with_options`] is the
//! one-call wrapper that probe-gates burn-in (`ffmpeg -filters` via
//! editor-core) before delegating, while [`run_native_export`]
//! delegates with `None` (no probe spawn). The additive
//! `*_observed` stage variants ([`run_concat_stage_observed`],
//! [`run_concat_stage_observed_with_burnin`],
//! [`run_final_mux_stage_observed`],
//! [`run_loudnorm_two_pass_stage_observed`], and
//! `crate::audio_mixdown::run_mixdown_stage_observed`) add per-stage
//! progress + cancellation (EXPORT-RUNNER-INTEGRATION-SPEC §6/§7) on
//! top of the same builders; the plain `run_*_stage` functions are
//! unchanged (their error strings are golden-pinned), so the spawn
//! logic is deliberately duplicated rather than refactored through
//! the observed path.
//!
//! LUT grading (T2551) rides the same stage-`'video'` surgery: a
//! generalized segment-append helper splices a pre-escaped
//! `lut3d=...` segment (resolved by queue validation through
//! `crate::color::lut_export_filter_chain_for_path`; `None` there
//! is the identity no-segment case) onto the concat/xfade
//! terminal `[v]` BEFORE the burn-in `subtitles` segment --
//! `[v]<lut>[vlut]` then `[vlut]subtitles=...[vout]`, or
//! `[v]<lut>[vout]` without burn-in -- in
//! [`build_concat_export_args_with_lut_burnin`] /
//! [`build_xfade_export_args_with_lut_burnin`] and their sync and
//! observed `run_*_with_lut_burnin` runners. The segment is
//! spliced verbatim (never re-escaped here). This is deliberately
//! NOT threaded through [`NativeExportStages`] or
//! [`run_native_export_with_options`] (their `burn_in_ass` plain
//! path is unchanged); the export-queue path resolves the segment
//! itself and selects these runners directly. With overlay specs
//! present the same composition splices onto the overlay graph's
//! terminal `[vout]` instead, producing `[vfinal]` (T2587; see
//! the multi-track overlay paragraph below), while all-base argv
//! stays byte-identical.
//!
//! Per-clip colour grading (T2565, MIGRATION 3.5.4 remainder): the
//! project extractor carries each clip's persisted
//! `model::ClipColorGrading` verbatim on its
//! [`ExportClipSpec::color_grading`], and the shared per-input chain
//! in the concat/xfade builders renders white balance then the
//! colour grade (`crate::color::color_grade_filter_chain` over
//! `color_grade_state_from_color_grading`) after `scale=` (and after
//! the xfade `fps=`/`format=` normalisation) -- i.e. WB -> grade per
//! input, BEFORE the terminal queue-level LUT and burn-in segments
//! above, matching the preview composition (WB, grade, LUT,
//! subtitles). Identity grading (`None`, or a present grading whose
//! white balance and grade are both neutral) emits no segment, so
//! ungraded argv stays byte-identical. Grading sub-shapes with no
//! filter-chain mapping (clip LUT tables, tone, vignette, non-flat
//! hue curves) still reject by name at extract (and in the builders,
//! for hand-built specs) -- see `color_grading_unsupported_reason`.
//!
//! Per-clip crop (T2593, MIGRATION 3.3.3 remainder): the project
//! extractor carries each clip's persisted `transform.crop` verbatim
//! on its [`ExportClipSpec::crop`] (every speed segment /
//! range-trimmed / overlay spec of the clip carries the same value),
//! and the shared per-input chains in the concat/xfade and overlay
//! builders splice the preview crop segment
//! (`crate::preview::crop_filter_string` over
//! `crate::crop::CropRect::from_model_crop`) BEFORE `scale=` --
//! trim -> setpts -> speed -> crop -> scale -> fps/format ->
//! grading -- so the cropped region is then scaled to the canvas
//! (the builder's scale target, the first spec's dimensions),
//! mirroring the web renderer (crop the source rect, then fit it to
//! the canvas; the builder's stretch-to-target behaviour applies
//! regardless of `fit_mode`, as it always has) and the preview grab
//! order (crop before scale; the preview scales to the cropped
//! dims for its texture instead). Absent/identity crops emit no
//! segment, so uncropped argv stays byte-identical. Malformed
//! stored crops (non-finite or out-of-frame fractions) reject by
//! name at extract and in the builders -- see
//! `crop_malformed_reason`.
//!
//! Per-clip chroma key (T2616, MIGRATION 3.5.6 remainder): the
//! project extractor resolves each clip's effective key -- the
//! first `"chromaKey"` effect's params when such an effect
//! is present (web seed precedence, effect over typed), else the
//! typed `Clip.chroma_key` settings -- onto
//! [`ExportClipSpec::chroma_key`] (disabled/absent resolves to
//! `None`), and the shared per-input chains in the concat/xfade
//! and overlay builders splice [`chroma_key_filter_segment`]
//! AFTER crop and BEFORE `scale=` -- trim -> setpts -> speed ->
//! crop -> chroma -> scale -> fps/format -> grading -- so the
//! matte is keyed at source (post-crop) resolution instead of
//! being resampled by the canvas scale. Absent/disabled keys emit
//! no segment, so unkeyed argv stays byte-identical. Malformed
//! enabled settings (non-finite or out-of-`0..=1` fields) reject
//! by name at extract and in the builders -- see
//! `chroma_key_malformed_reason`.
//!
//! Gap-filled single-track export (T2559, MIGRATION 3.10.3 first
//! slice): [`export_specs_from_project_gapfilled`] fills leading /
//! interior timeline gaps on the one video track with black gap
//! segments ([`black_gap_export_spec`] /
//! [`export_spec_is_black_gap`]: an empty-`source` sentinel spec),
//! which [`build_concat_export_args`] renders as ffmpeg
//! `color=c=black` filtergraph sources in concat position (no `-i`
//! input). [`run_native_export_with_options`] extracts through the
//! gap-filled entry, so gapped single-track projects export through
//! the native-direct path instead of failing at stage `'extract'`;
//! gapless projects are byte-identical, overlaps still reject by
//! name (multi-track compositing is the next paragraph's slice),
//! and gap-fill combined with xfade transitions rejects at
//! extract. The ranged entry
//! ([`export_specs_from_project_ranged`], T2591) gap-fills the same
//! way inside its clamped range -- interior gaps between
//! range-clipped segments and empty head/tail at the range edges
//! (sentinels in range-relative coordinates) -- and the app already
//! routes ranged extraction through that entry, so no app change
//! was needed there.
//!
//! Multi-track overlay compositing (T2576 two-track slice,
//! generalized to any count `>= 2` in T2596, MIGRATION 3.10.3
//! second slice, same gap-filled entry only): painter order
//! walks last-to-first (web `getVisibleTrackRenderOrder`,
//! `timeline-items.ts:57-69` -- the timeline stores the
//! front-most track at index 0), so the LAST stored visible
//! track is the base (bottom / first-rendered) and the tracks
//! above it fold upward in stored order `len-2, len-3, ...` --
//! the FIRST stored track composites last, i.e. on top. Base
//! specs keep the rules above (gap-fill included); overlay
//! specs follow them in the same video vec in FOLD order (base
//! specs first, then every overlay track's specs in the fold
//! order just named, each marked [`ClipRole::Overlay`]; gaps
//! allowed within an overlay track -- absent specs -- overlaps
//! within one overlay track rejected, naming that track). For
//! exactly two tracks the sole overlay is the first-stored
//! track and the emitted specs/argv are byte-identical to
//! T2576. The concat builder then ends the base concat at
//! `[vbase]` and composites each overlay spec sequentially in
//! vec order (`overlay=eof_action=pass` gated by
//! `enable='between(t,s,e)'`) into the final `[vout]` -- the
//! builder knows no track boundaries beyond the contiguous
//! `[base..., overlay...]` role partition, so fold order is
//! exactly the extractor's append order; all-base argv stays
//! byte-identical. Xfade joins combined with overlay specs,
//! and transitions on ANY track (base or any overlay track) of
//! a multi-track project, reject by name at extract (and in
//! [`build_xfade_export_args`]) -- that reject is unchanged, so
//! an active-join xfade builder never reaches the terminal
//! segments. Overlay specs combined with the LUT /
//! caption-burn-in terminal segments compose on the overlay
//! terminal (T2587): the segments splice onto `[vout]` (the
//! fold's output) producing `[vfinal]`
//! (`[vout]<lut>[vlut];[vlut]subtitles=...[vfinal]`, or the
//! single-segment shapes onto `[vfinal]`) with `-map [vfinal]`,
//! LUT before subtitles exactly as on the `[v]` path; the
//! xfade-delegated builders reach this through their
//! inactive-joins concat delegation. Any count of visible
//! visual tracks `>= 2` extracts through this entry; multi-
//! track projects through the base/ranged entries still reject
//! with the legacy multi-track error. Audio is unchanged: the
//! same delegated mixdown extraction as the single-track path
//! (no overlay-track audio rule is added here).
//!
//! Nested sequences (T2610): a nest clip on a selected visual
//! track -- `model::Clip::is_nested_sequence_clip`, i.e. a string
//! `metadata.compoundClipId` wins, else the `compound:` media-id
//! prefix (`model.rs:1608-1626`, web `buildNestClip`,
//! `sequences.ts:507-512`) -- no longer falls through to the
//! media-path lookup that rejected `compound:<id>` as having no
//! resolvable path. The extractor resolves the stored sequence
//! (`model::Project::sequence_for_nest_clip`, `model.rs:754-761`;
//! web `sequenceForNestClip`, `sequences.ts:712-715`; a `None`
//! there is a named missing-sequence reject) and recursively
//! extracts its timeline through the same core, so every
//! per-clip rule above (speed segmentation, capability, past-end
//! guard, grading/crop carriage) applies inside the nest
//! verbatim. V1 eligibility is the single-track slice of that
//! core: the referenced sequence must have exactly one visible
//! visual track with clips (a second one rejects as
//! `nested sequence <id>: multi-track compositing not supported
//! yet inside a nested sequence: ...`, the outer multi-track
//! message mirrored) and no track transitions (an xfade inside a
//! nest, or an xfade on the outer track touching the nest clip,
//! rejects by name rather than flattening silently). The
//! recursive specs are window-trimmed to the nest clip's
//! `[in_point, out_point]` source window (fallback
//! `in_point + duration * speed`, the ordinary-clip rule; the
//! window/speed integral must agree with the nest duration
//! within `1e-3` or it rejects like an ordinary speed clip),
//! then offset/scaled onto the outer timeline:
//! `timeline_start = nest.start_time + (local - window_start) /
//! speed`, each spec's `speed` multiplied by the nest clip's
//! constant speed, and black gap segments rescaled in place
//! (dropped on an overlay-role nest, where a gap is an absent
//! spec). Gap-fill inside the nest follows the outer entry
//! (`gap_fill` is threaded through the recursion), so a gapped
//! nest black-fills in the gap-filled/ranged entries and rejects
//! in the base entry, exactly like the outer track. Ranged
//! exports are v1 all-or-nothing per nest: a nest intersecting
//! the clamped range but extending past either edge rejects by
//! name (partial-nest slicing is not implemented); a nest wholly
//! outside the range still expands/validates and then drops in
//! the ordinary range trim. Nesting cycles reject by name
//! (`nested sequence cycle`, the path chain seeded with the
//! active sequence id, mirroring web's visited-set traversal in
//! `descendantSequenceIds`/`wouldCreateSequenceCycle`,
//! `sequences.ts:232-251` -- the web has no depth cap, so the
//! native 32-level cap is only a recursion safety bound on top
//! of the cycle check). Audio rides the recursion's own returned
//! mixdown clips (the delegated extractor on the nested
//! timeline -- its audio tracks and any audio-capable video
//! clips, with the nested timeline's track/master gains), which
//! are window-trimmed in nest-local time, then offset/scaled by
//! the same placement (timeline start offset, speed multiplied,
//! fades divided by the nest speed, gain folded with the nest
//! clip's sanitized volume and its track's rack gain (a muted or
//! solo-suppressed nest track contributes no nested audio), the
//! nest clip's own fades applied at the window edges) and
//! appended to the outer mixdown
//! before the ordinary range trim, so a nest whose sequence has
//! no audio is simply video-only. Nest clips on non-visual
//! tracks are not expanded in this slice (the delegated mixdown
//! extractor still skips their `compound:` media); a nest clip's
//! own speed ramp, colour grading, crop or enabled
//! stabilization rejects by name instead of being dropped.
//! The other builders/extractor spawn nothing themselves,
//! and a future integrator wires them into the compositing/export path
//! (see their docs).
//!
//! Scope / limitations (no full pipeline is claimed here): [`run_export`]
//! spawns ffmpeg, closes its stdin immediately, drains stderr to the
//! progress callback, and reports the exit status -- that stdin drop is a
//! placeholder, so a real ffmpeg run given [`VideoInputSpec::Pipe`]
//! through it gets immediate EOF and fails rather than producing a
//! video. [`run_export_pipe_frames`] is the frame-feeding variant: a
//! writer thread feeds one provider-supplied raw RGBA frame at a time to
//! the child's stdin (dropping stdin after the last frame signals EOF)
//! while a second thread drains stderr into the progress callback, so a
//! blocked stdin write cannot deadlock against a full stderr pipe (the
//! way `export_pipe.rs::spawn_line_reader` does in the Tauri crate). The
//! provider runs synchronously on the writer thread, in frame order, so
//! its latency directly throttles the pipe: there is no prefetching, no
//! parallel rendering, and encoding is a single serial ffmpeg process
//! (no parallel segments). [`VideoInputSpec::PngSequence`] is usable only
//! for PNG files a caller has already rendered; this module does not
//! render frames or write those files.

use std::collections::{BTreeMap, VecDeque};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::effects::EffectState;
use crate::model;

/// Container for a serial export. MP4 is the default (mirroring the
/// `export_args.rs` default path); MKV is selected explicitly via
/// [`ExportSettings::format`] and emitted as ffmpeg's `matroska` muxer
/// by [`build_ffmpeg_args`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExportFormat {
    #[default]
    Mp4,
    Mkv,
}

impl ExportFormat {
    /// Lowercase container name (`"mp4"` / `"mkv"`). This is the name
    /// settings/snapshot serialization carries, not necessarily ffmpeg's
    /// muxer name: MKV's muxer is `"matroska"` (see [`build_ffmpeg_args`]),
    /// so do not pass `as_str()` verbatim to `-f`.
    pub fn as_str(self) -> &'static str {
        match self {
            ExportFormat::Mp4 => "mp4",
            ExportFormat::Mkv => "mkv",
        }
    }

    /// File extension implied by the container (`"mp4"` / `"mkv"`). For
    /// MP4 ffmpeg infers the muxer from the output path, so `output_path`
    /// should carry it; for MKV the muxer is forced with `-f matroska`,
    /// so the `.mkv` extension is advisory.
    pub fn extension(self) -> &'static str {
        self.as_str()
    }
}

/// Parse an [`ExportFormat`] from a bare file extension.
///
/// Leading dots are trimmed and the remainder is lowercased (ASCII), so
/// `"mp4"`, `"MKV"` and `".Mp4"` all parse. Matching is explicit per
/// variant against the lowercase [`ExportFormat::as_str`] values --
/// `Mp4` -> `"mp4"`, `Mkv` -> `"mkv"` -- because `ExportFormat` has no
/// const variant list to iterate. Anything else (empty, no extension,
/// or an unsupported container such as `"avi"`) yields `None`.
pub fn export_format_from_extension(ext: &str) -> Option<ExportFormat> {
    let normalized = ext.trim_start_matches('.').to_ascii_lowercase();
    match normalized.as_str() {
        "mp4" => Some(ExportFormat::Mp4),
        "mkv" => Some(ExportFormat::Mkv),
        _ => None,
    }
}

/// Parse an [`ExportFormat`] from a path's extension.
///
/// Delegates to [`export_format_from_extension`] with the lossy
/// [`Path::extension`] of `path`; paths with no extension, and paths
/// whose extension is unsupported (such as `"avi"`), yield `None`.
pub fn export_format_for_path(path: &str) -> Option<ExportFormat> {
    let extension = Path::new(path).extension()?.to_string_lossy();
    export_format_from_extension(&extension)
}

/// `serde` skip predicate for the `false`-means-off intent flags on
/// [`ExportSettings`] (`sei_embed` / `burn_in_captions`): a snapshot
/// that never opted in carries no key for the flag, and a missing key
/// restores as the [`Default`] `false`.
fn bool_is_false(value: &bool) -> bool {
    !*value
}

/// Settings for one serial export.
///
/// Defaults ([`ExportSettings::default`] / [`ExportSettings::new`]) mirror
/// `DEFAULT_VIDEO_SETTINGS` in `packages/core/src/export/types.ts`:
/// 1920x1080, 30 fps, 5000 kbps video, 192 kbps audio, MP4.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExportSettings {
    /// Output path (`.mp4` for MP4, `.mkv` for MKV), passed to ffmpeg
    /// verbatim as the last argument.
    pub output_path: PathBuf,
    /// Frame width in pixels (must be positive and even: `yuv420p`).
    pub width: u32,
    /// Frame height in pixels (must be positive and even: `yuv420p`).
    pub height: u32,
    /// Frames per second (must be finite and > 0; fractions like 29.97 are
    /// passed through in shortest-decimal form, as in `export_args.rs`).
    pub fps: f64,
    /// Video bitrate in kbit/s, emitted as `-b:v <n>k` (must be > 0).
    pub video_bitrate_kbps: u32,
    /// Audio bitrate in kbit/s for the AAC track, emitted as `-b:a <n>k`
    /// clamped to 32..=512 when a WAV is present. `0` omits `-b:a` and lets
    /// ffmpeg pick the AAC default (mirroring `export_args.rs`).
    pub audio_bitrate_kbps: u32,
    /// Output container (MP4 by default; see [`ExportFormat`]).
    pub format: ExportFormat,
    /// Embed CEA-608 captions in-stream as A/53 SEI (T2330 M2+M3):
    /// the post-mux stage `'sei'` ([`embed_sei_into_mp4_file`]) writes
    /// one cc_data SEI NAL into every captioned video sample of the
    /// muxed MP4 without re-encoding. `false` (the [`Default`]) skips
    /// the stage entirely. When `true`, the one-call orchestrators
    /// ([`run_native_export_with_options`]) build the per-frame
    /// schedule from the project's subtitles at [`Self::fps`] via
    /// `crate::captions::caption_frame_schedule` (an empty schedule
    /// errors there -- nothing to embed -- rather than shipping
    /// silently uncaptioned); the queue path carries the schedule on
    /// `crate::export_queue::NativeExportPlan::sei_schedule` instead
    /// (app wiring is a follow-up, see that field). Only 29.97/30 fps
    /// and MP4 outputs can embed; anything else fails named at stage
    /// `'sei'`. The export dialog toggle is app-layer follow-up (the
    /// dialog is outside this module's change); the flag exists here
    /// so settings/snapshots carry the intent. No ffmpeg argv reads
    /// this field.
    #[serde(default, skip_serializing_if = "bool_is_false")]
    pub sei_embed: bool,
    /// Burn the project's captions into the picture (`subtitles`
    /// filter over the ASS sidecar, T2569): the intent flag is the
    /// settings-carried twin of the export dialog's
    /// `burn_in_captions` toggle (T2534), persisted exactly like
    /// [`Self::sei_embed`] so a queued job can rebuild its burn-in
    /// carrier on re-export/drain instead of the toggle staying
    /// dialog-state-only and dormant in the queue. `false` (the
    /// [`Default`]) skips burn-in entirely. When `true`, the
    /// app/queue layer builds the carrier from the project's
    /// subtitles plus the captions panel's ASS style
    /// (`crate::export_queue::BurnInPlan::from_enabled`); an empty
    /// cue list gates there rather than shipping with no captions.
    /// No ffmpeg argv reads this field directly: the builders take
    /// the sidecar path explicitly (see
    /// [`build_ffmpeg_args_with_caption_burnin`]). The dialog
    /// toggle is copied into these settings at enqueue by the
    /// app/dialog layer (outside this module's change).
    #[serde(default, skip_serializing_if = "bool_is_false")]
    pub burn_in_captions: bool,
}

impl Default for ExportSettings {
    fn default() -> Self {
        Self {
            output_path: PathBuf::from("output.mp4"),
            width: 1920,
            height: 1080,
            fps: 30.0,
            video_bitrate_kbps: 5000,
            audio_bitrate_kbps: 192,
            format: ExportFormat::Mp4,
            sei_embed: false,
            burn_in_captions: false,
        }
    }
}

impl ExportSettings {
    /// Settings with the defaults above and the given output path.
    pub fn new(output_path: impl Into<PathBuf>) -> Self {
        Self {
            output_path: output_path.into(),
            ..Self::default()
        }
    }
}

/// One-click export presets, smallest to largest.
///
/// The dimension / frame-rate / video-bitrate mapping is the
/// `VIDEO_QUALITY_PRESETS` table in `packages/core/src/export/types.ts`
/// (the quality tiers behind the web export dialog; its `"1080p"` entry
/// also matches the dialog's Custom-tab default bitrate of 15000 kbps):
/// `"720p"` -> [`ExportPreset::Smallest720p`],
/// `"1080p"` -> [`ExportPreset::Recommended1080p`], and
/// `"4k"` -> [`ExportPreset::Ultra4K`] (the 30 fps / 50000 kbps 4K tier,
/// not the `"4k-high"` or 60 fps variants). That table carries no audio
/// settings, so the presets inherit the 192 kbps AAC bitrate and MP4
/// format from [`ExportSettings`] defaults (the `DEFAULT_VIDEO_SETTINGS`
/// mirror documented there).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExportPreset {
    /// 1280x720, 30 fps, 8000 kbps video -- the smallest file of the three.
    Smallest720p,
    /// 1920x1080, 30 fps, 15000 kbps video. Also the [`Default`] preset.
    #[default]
    Recommended1080p,
    /// 3840x2160, 30 fps, 50000 kbps video.
    Ultra4K,
}

impl ExportPreset {
    /// Every preset, in [`export_presets`] order (smallest to largest).
    pub const ALL: [Self; 3] = [Self::Smallest720p, Self::Recommended1080p, Self::Ultra4K];

    /// Short UI label for the preset.
    pub fn label(self) -> &'static str {
        match self {
            ExportPreset::Smallest720p => "Smallest (720p)",
            ExportPreset::Recommended1080p => "Recommended (1080p)",
            ExportPreset::Ultra4K => "Ultra (4K)",
        }
    }

    /// [`ExportSettings`] for this preset with the given output path: the
    /// preset's width/height/fps/video bitrate over the defaults (see the
    /// enum docs for the source table), so the audio bitrate and format
    /// stay at the defaults for every preset.
    pub fn settings(self, output_path: impl Into<PathBuf>) -> ExportSettings {
        let mut settings = ExportSettings::new(output_path);
        let (width, height, fps, video_bitrate_kbps) = match self {
            ExportPreset::Smallest720p => (1280, 720, 30.0, 8000),
            ExportPreset::Recommended1080p => (1920, 1080, 30.0, 15000),
            ExportPreset::Ultra4K => (3840, 2160, 30.0, 50000),
        };
        settings.width = width;
        settings.height = height;
        settings.fps = fps;
        settings.video_bitrate_kbps = video_bitrate_kbps;
        settings
    }
}

impl From<ExportPreset> for ExportSettings {
    // `ExportPreset::settings` with the default output path
    // (`ExportSettings::default`'s `"output.mp4"`).
    fn from(preset: ExportPreset) -> Self {
        preset.settings(PathBuf::from("output.mp4"))
    }
}

/// All export presets, smallest to largest: the list a preset picker
/// offers (720p, then 1080p, then 4K), matching [`ExportPreset::ALL`].
pub fn export_presets() -> [ExportPreset; 3] {
    ExportPreset::ALL
}

/// A named output-resolution preset: a frame size only, with no frame
/// rate or bitrate attached. This is distinct from [`ExportPreset`],
/// which bundles a resolution with an fps and a video bitrate over
/// [`ExportSettings`] defaults; a resolution preset applied via
/// [`apply_resolution_preset`] changes only the dimensions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExportResolutionPreset {
    /// Lookup/UI name (`"720p"`, `"1080p"`, `"1440p"`, `"4K"`,
    /// `"Vertical"`, `"Square"`), matched trimmed and ASCII
    /// case-insensitively by [`preset_by_name`].
    pub name: &'static str,
    /// Frame width in pixels.
    pub width: u32,
    /// Frame height in pixels.
    pub height: u32,
}

/// All built-in resolution presets, in order: 720p, 1080p, 1440p, 4K,
/// Vertical (9:16), Square (1:1). Every built-in has positive, even
/// dimensions, so each passes the dimension rule in
/// [`build_ffmpeg_args`] (`yuv420p` requires even width/height).
///
/// This is a `static`, not a `const`: every use of a `const` slice is
/// inlined and may be materialized as a distinct promoted static, so
/// pointers taken from an iterated `const` copy need not be
/// `std::ptr::eq` to pointers returned by [`nearest_preset`] /
/// [`preset_by_name`] (which happens to hold on some toolchains but
/// not, e.g., in Linux CI). A `static` has one canonical address, so
/// all lookups return pointers into the same table.
pub static EXPORT_RESOLUTION_PRESETS: &'static [ExportResolutionPreset] = &[
    ExportResolutionPreset { name: "720p", width: 1280, height: 720 },
    ExportResolutionPreset { name: "1080p", width: 1920, height: 1080 },
    ExportResolutionPreset { name: "1440p", width: 2560, height: 1440 },
    ExportResolutionPreset { name: "4K", width: 3840, height: 2160 },
    ExportResolutionPreset { name: "Vertical", width: 1080, height: 1920 },
    ExportResolutionPreset { name: "Square", width: 1080, height: 1080 },
];

/// Look up a built-in resolution preset by name, from
/// [`EXPORT_RESOLUTION_PRESETS`].
///
/// The input is trimmed and matched ASCII-case-insensitively against
/// each preset's `name`, so `"1080p"`, `" 1080P "` and `"4k"` all match.
/// Matching is otherwise exact: partial names (`"720"`), decorated
/// names (`"4K UHD"`) and unknown or blank inputs return `None`.
pub fn preset_by_name(name: &str) -> Option<&ExportResolutionPreset> {
    let needle = name.trim();
    EXPORT_RESOLUTION_PRESETS
        .iter()
        .find(|preset| preset.name.eq_ignore_ascii_case(needle))
}

/// Apply a resolution preset to `settings`, setting only
/// [`ExportSettings::width`] and [`ExportSettings::height`].
///
/// `output_path`, `fps`, `video_bitrate_kbps`, `audio_bitrate_kbps` and
/// `format` are left untouched -- use [`ExportPreset::settings`] instead
/// when the preset should also select fps/bitrate. This does not
/// validate: every built-in preset in [`EXPORT_RESOLUTION_PRESETS`] has
/// positive, even dimensions, but a caller-constructed preset with
/// zero/odd dimensions is rejected later by [`build_ffmpeg_args`].
pub fn apply_resolution_preset(settings: &mut ExportSettings, preset: &ExportResolutionPreset) {
    settings.width = preset.width;
    settings.height = preset.height;
}

/// Return the built-in preset whose dimensions exactly equal
/// `width`x`height`, if any.
///
/// Despite the name, this is exact-match only by definition: there is
/// no distance computation and no closest-preset fallback. A size one
/// pixel off, a transposed landscape size (e.g. 720x1280), zero, or any
/// other non-preset size returns `None` rather than a nearby preset a
/// caller might silently adopt at the wrong resolution.
pub fn nearest_preset(
    width: u32,
    height: u32,
) -> Option<&'static ExportResolutionPreset> {
    EXPORT_RESOLUTION_PRESETS
        .iter()
        .find(|preset| preset.width == width && preset.height == height)
}

/// Build [`ExportSettings`] from a built-in resolution-preset label/name,
/// matched against [`EXPORT_RESOLUTION_PRESETS`] via [`preset_by_name`]
/// (trimmed, ASCII case-insensitive), so `"720p"`, `" 1080P "`, `"4k"`,
/// `"Vertical"` and `"Square"` all match.
///
/// On a match the result is [`ExportSettings::default()`] with only
/// `width`/`height` replaced by the preset's dimensions (via
/// [`apply_resolution_preset`]): `output_path`, `fps`,
/// `video_bitrate_kbps`, `audio_bitrate_kbps` and `format` stay at the
/// defaults. Unlike [`ExportPreset::settings`], this does not select a
/// frame rate or bitrate -- a resolution preset carries dimensions only.
///
/// Matching is exact-name only (no dimension parsing, no fallback): an
/// unknown, blank, partial or decorated label -- e.g. `"720"`,
/// `"4K UHD"` or `"1920x1080"` -- returns `None`.
pub fn settings_from_resolution_label(label: &str) -> Option<ExportSettings> {
    let preset = preset_by_name(label)?;
    let mut settings = ExportSettings::default();
    apply_resolution_preset(&mut settings, preset);
    Some(settings)
}

/// Values substituted into an output-filename template by
/// [`render_output_filename`].
#[derive(Debug, Clone, PartialEq)]
pub struct OutputNameVars {
    /// Project name, substituted for `{name}` after
    /// [`sanitize_output_stem`] (see [`render_output_filename`]).
    pub project_name: String,
    /// Frame width in pixels, substituted for `{width}` in decimal.
    pub width: u32,
    /// Frame height in pixels, substituted for `{height}` in decimal.
    pub height: u32,
    /// Frames per second, substituted for `{fps}` via
    /// `format_frame_rate`: whole rates bare (`30`), other rates in
    /// shortest round-trip form (`29.97`).
    pub fps: f64,
    /// Date stamp, substituted for `{date}` verbatim: the caller owns
    /// its format (e.g. `2026-12-14`) and it is neither reformatted nor
    /// sanitized.
    pub date_stamp: String,
}

/// Make `stem` safe to embed as (part of) an output filename: every
/// path separator / illegal filename character -- `\`, `/`, `:`, `*`,
/// `?`, `"`, `<`, `>` or `|` -- is replaced with `-` (each such
/// character individually; runs are not collapsed, so `a//b` becomes
/// `a--b`), then leading/trailing dots and whitespace (including
/// spaces) are trimmed. Internal dots and spaces are preserved, and
/// hyphens introduced by that replacement are kept even at the ends
/// (`"/name/"` becomes `"-name-"`).
///
/// If nothing remains after trimming -- an empty, all-whitespace or
/// all-dots stem -- the fallback `"export"` is returned.
pub fn sanitize_output_stem(stem: &str) -> String {
    let replaced: String = stem
        .chars()
        .map(|c| {
            if matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '-'
            } else {
                c
            }
        })
        .collect();
    let trimmed = replaced.trim_matches(|c: char| c == '.' || c.is_whitespace());
    if trimmed.is_empty() {
        "export".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Render an output filename from `template` by replacing the tokens
/// `{name}`, `{width}`, `{height}`, `{fps}` and `{date}` with the
/// corresponding [`OutputNameVars`] values:
///
/// - `{name}`: `project_name`, passed through [`sanitize_output_stem`]
///   first. Sanitizing applies to this substituted value *only*: the
///   template literal (including any `/`, `:` or `.` in it) and the
///   other substitutions are preserved verbatim, so a template such as
///   `exports/{name}_{width}x{height}` keeps its path separator while
///   an illegal character in the project name becomes `-`.
/// - `{width}` / `{height}`: decimal, verbatim.
/// - `{fps}`: via `format_frame_rate`, the number formatter shared
///   with the ffmpeg arguments -- whole rates bare (`30`), other
///   rates in shortest round-trip form (`29.97`).
/// - `{date}`: `date_stamp`, verbatim as supplied (not sanitized).
///
/// Any other `{...}` token (including `{}` and case variants such as
/// `{Name}`) and an unclosed `{` are left verbatim. Substitution is a
/// single pass: inserted values are never rescanned, so a project
/// name that literally contains `{width}` stays `{width}` in the
/// output.
pub fn render_output_filename(template: &str, vars: &OutputNameVars) -> String {
    let name = sanitize_output_stem(&vars.project_name);
    let width = vars.width.to_string();
    let height = vars.height.to_string();
    let fps = format_frame_rate(vars.fps);
    let mut out = String::with_capacity(template.len());
    let mut i = 0;
    while i < template.len() {
        let ch = template[i..]
            .chars()
            .next()
            .expect("i is always at a char boundary within template");
        if ch != '{' {
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        let Some(close_offset) = template[i + 1..].find('}') else {
            // Unclosed '{': copied verbatim, like the rest of the tail.
            out.push(ch);
            i += ch.len_utf8();
            continue;
        };
        let close = i + 1 + close_offset;
        let replacement = match &template[i + 1..close] {
            "name" => Some(name.as_str()),
            "width" => Some(width.as_str()),
            "height" => Some(height.as_str()),
            "fps" => Some(fps.as_str()),
            "date" => Some(vars.date_stamp.as_str()),
            _ => None,
        };
        match replacement {
            Some(value) => {
                out.push_str(value);
                i = close + 1;
            }
            // Unknown token: the whole `{...}` is left verbatim.
            None => {
                out.push_str(&template[i..close + 1]);
                i = close + 1;
            }
        }
    }
    out
}

/// Suggest an export resolution from source dimensions (MIGRATION
/// 3.10.1 PARTIAL source-match, pure helper for the export dialog):
/// the dominant (mode) dimensions among `sources`.
///
/// Only valid pairs -- both dimensions `> 0` -- are counted; pairs
/// with a zero width or height are ignored entirely. Returns `None`
/// when `sources` is empty or every pair is invalid. Tie-breaking,
/// in order:
///
/// 1. the pair with the highest frequency (count) wins;
/// 2. on an equal count, the pair with the largest area
///    (`width * height`, computed in `u64` so it cannot overflow)
///    wins;
/// 3. on an equal count and area, the pair whose first occurrence
///    in `sources` is earliest wins.
///
/// This only suggests: it never mutates [`ExportSettings`]. A caller
/// (the dialog, see [`resolution_hint_label`]) may offer/apply the
/// suggestion, and [`smart_render_eligible`] separately decides
/// whether the current settings need no scaling at all.
pub fn suggest_export_resolution(sources: &[(u32, u32)]) -> Option<(u32, u32)> {
    // Candidates in first-appearance order, so the final tie-break
    // (earliest first occurrence) falls out of only replacing the
    // incumbent on a strictly better (count, area).
    let mut candidates: Vec<((u32, u32), usize)> = Vec::new();
    for &(width, height) in sources {
        if width == 0 || height == 0 {
            continue;
        }
        if let Some(entry) = candidates
            .iter_mut()
            .find(|(dims, _count)| *dims == (width, height))
        {
            entry.1 += 1;
        } else {
            candidates.push(((width, height), 1));
        }
    }
    fn area(dims: (u32, u32)) -> u64 {
        dims.0 as u64 * dims.1 as u64
    }
    let mut best: Option<((u32, u32), usize)> = None;
    for candidate in candidates {
        let replace = match best {
            None => true,
            Some((best_dims, best_count)) if candidate.1 != best_count => {
                candidate.1 > best_count
            }
            Some((best_dims, _)) => area(candidate.0) > area(best_dims),
        };
        if replace {
            best = Some(candidate);
        }
    }
    best.map(|(dims, _count)| dims)
}

/// Label for the source-resolution hint in the export dialog
/// (MIGRATION 3.10.1 PARTIAL source-match, pure helper):
/// `"Source resolution: {w}x{h}"` when a (valid) suggestion exists,
/// else `None` -- the caller hides the hint row on `None`.
///
/// Defined rule: existence, not difference, decides. A `Some`
/// suggested pair with both dimensions `> 0` always yields the
/// label, even when it equals `current` (the label then confirms
/// the current size is the source size; a caller that wants to
/// suppress it in that case compares before calling). `current` is
/// therefore deliberately unused here; it is kept in the signature
/// so the dialog call site passes its current size explicitly and
/// the suppression rule can change without an API break. A
/// `Some` pair with a zero dimension is not a usable suggestion
/// and yields `None`, exactly like `suggested == None`.
///
/// Dialog wiring follow-up (not in this module): when rendering
/// the resolution row in `export_dialog.rs`, compute
/// `suggest_export_resolution(&source_dims)` and show this label
/// when it returns `Some` (see `smart_render_hint` for the
/// source-matched companion hint).
pub fn resolution_hint_label(
    current: (u32, u32),
    suggested: Option<(u32, u32)>,
) -> Option<String> {
    // Deliberately unused under the existence rule documented
    // above; referenced so the call-site contract is explicit.
    let _ = current;
    let (width, height) = suggested?;
    if width == 0 || height == 0 {
        return None;
    }
    Some(format!("Source resolution: {width}x{height}"))
}

/// Whether an export from `sources` at `settings` dimensions is
/// eligible for smart render under the narrow MIGRATION 3.10.1
/// PARTIAL rule (pure helper for the export dialog): smart render
/// = no scaling needed.
///
/// Eligible iff `settings` width/height are both `> 0`, `sources`
/// is non-empty, and *every* source pair equals
/// `(settings.width, settings.height)` exactly -- i.e. all sources
/// share the single dimension the settings already carry. This is
/// deliberately narrower than [`suggest_export_resolution`]'s mode:
/// a dominant source matching the settings is not enough when any
/// other source differs, because that source would still need
/// scaling. Zero settings dimensions are never eligible (even
/// against a zero source pair), and an empty `sources` is never
/// eligible (no vacuous `all()` match). Codec/GOP/effects-level
/// smart-render eligibility is separate, existing engine logic;
/// this predicate is only the dimension/no-scaling hint.
pub fn smart_render_eligible(settings: &ExportSettings, sources: &[(u32, u32)]) -> bool {
    if settings.width == 0 || settings.height == 0 || sources.is_empty() {
        return false;
    }
    sources
        .iter()
        .all(|&(width, height)| width == settings.width && height == settings.height)
}

/// Hint label paired with [`smart_render_eligible`] (MIGRATION
/// 3.10.1 PARTIAL, pure helper for the export dialog): exactly
/// `"Source-matched (no scaling)"` when
/// [`smart_render_eligible`] returns `true`, else `None` (the
/// caller hides the hint row).
///
/// Dialog wiring follow-up (not in this module): in the
/// resolution row of `export_dialog.rs`, show
/// `resolution_hint_label((settings.width, settings.height),
/// suggest_export_resolution(&source_dims))` and this hint
/// side by side when each returns `Some`.
pub fn smart_render_hint(settings: &ExportSettings, sources: &[(u32, u32)]) -> Option<String> {
    if smart_render_eligible(settings, sources) {
        Some("Source-matched (no scaling)".to_string())
    } else {
        None
    }
}

/// Whether a single probed source at (`probe_width`, `probe_height`)
/// can use stream copy (no re-encode) for an export at `settings`
/// dimensions (T1994, pure helper): `true` iff both settings
/// dimensions are `> 0` and the probe dimensions equal them exactly.
///
/// Delegates to [`smart_render_eligible`] with a single-element
/// slice `&[(probe_width, probe_height)]`, so the rule is exactly
/// the multi-source no-scaling rule reduced to one source: any
/// mismatch, any zero probe dimension against valid settings, and
/// any zero settings dimension (even against an equal zero probe)
/// yields `false`. This is a dimension-only precondition, not a
/// full copy-compatibility check (codec/GOP/container/audio
/// compatibility is the caller's concern).
///
/// Runner adoption follow-up (not in this change): the export_queue
/// native runner should consult this predicate with the single
/// input's probed dimensions before selecting stream-copy argv
/// over the re-encode builders in this module. Until that wiring
/// lands, this helper changes no builder/runner argv.
pub fn should_use_stream_copy(
    settings: &ExportSettings,
    probe_width: u32,
    probe_height: u32,
) -> bool {
    smart_render_eligible(settings, &[(probe_width, probe_height)])
}

/// Estimate the encoded media size, in bytes, for an export of
/// `duration_sec` seconds at the bitrates in `settings`:
///
/// `(video_bitrate_kbps * 1000 / 8 + audio_bitrate_kbps * 1000 / 8)
/// * duration_sec`, rounded up (ceil) to `u64`.
///
/// The raw settings bitrates are used as-is (no clamping or default
/// substitution), and the result saturates at `u64::MAX` for huge
/// finite durations. A non-finite (`NaN`/infinite) or `<= 0.0`
/// duration yields `0`. Container/header overhead is NOT included:
/// this is a media-payload estimate only, so the actual file will be
/// somewhat larger.
pub fn estimate_export_size_bytes(settings: &ExportSettings, duration_sec: f64) -> u64 {
    if !duration_sec.is_finite() || duration_sec <= 0.0 {
        return 0;
    }
    let bytes_per_sec = (settings.video_bitrate_kbps as u64 * 1000 / 8)
        + (settings.audio_bitrate_kbps as u64 * 1000 / 8);
    let total = (bytes_per_sec as f64 * duration_sec).ceil();
    if total >= u64::MAX as f64 {
        u64::MAX
    } else {
        total as u64
    }
}

/// Human-readable label for [`estimate_export_size_bytes`]: the byte
/// estimate formatted as `{:.1} MB` on a 1000-based scale (1 MB =
/// 1,000,000 bytes; this module has no existing size formatter to
/// reuse). Zero/invalid durations therefore label as `"0.0 MB"`.
pub fn estimate_export_size_label(settings: &ExportSettings, duration_sec: f64) -> String {
    let bytes = estimate_export_size_bytes(settings, duration_sec);
    format!("{:.1} MB", bytes as f64 / 1_000_000.0)
}

/// Where the video frames come from.
///
/// - [`VideoInputSpec::Pipe`]: raw RGBA frames on ffmpeg's stdin
///   (`pipe:0`), exactly like the Tauri frame pipe. Feed it with
///   [`run_export_pipe_frames`]; [`run_export`] closes stdin empty, so a
///   pipe run through it gets immediate EOF.
/// - [`VideoInputSpec::PngSequence`]: a printf-style image2 pattern such as
///   `frames/frame-%06d.png` naming PNGs the caller has already rendered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VideoInputSpec {
    /// Raw RGBA pipe input on stdin (`pipe:0`) at `settings.width` x
    /// `settings.height` and `settings.fps`.
    Pipe,
    /// PNG sequence pattern (image2 input), used verbatim as one argv
    /// element after `-i`.
    PngSequence(PathBuf),
}

/// One line of ffmpeg stderr, with whatever progress fields could be parsed
/// from it. Lines without `frame=`/`fps=`/`time=` carry `None`s and just the
/// raw text. [`run_export`] invokes its callback once per stderr line with
/// this struct, so callers that only care about progress can ignore lines
/// where every parsed field is `None`.
#[derive(Debug, Clone, PartialEq)]
pub struct ExportProgress {
    /// Value of `frame=` on this line, if present and parseable.
    pub frame: Option<u64>,
    /// Value of `fps=` on this line, if present and parseable.
    pub fps: Option<f64>,
    /// Media time processed on this line, in seconds: the parsed value of
    /// a boundary `time=HH:MM:SS.cc` token, falling back to `out_time=`
    /// (`-progress` blocks). ffmpeg's early negative timestamps
    /// (`time=-00:00:00.04`) clamp to `0.0`.
    pub processed_sec: Option<f64>,
    /// `processed_sec / duration`, clamped to `0.0..=1.0`, when a duration
    /// was supplied to the parser. `None` from [`parse_progress_line`]
    /// (which knows no duration) and from [`parse_ffmpeg_progress_line`]
    /// with a non-positive/non-finite duration.
    pub percent_opt: Option<f32>,
    /// The stderr line itself, without its trailing newline. For
    /// [`parse_ffmpeg_progress_line`] this is the last `\r`/`\n` segment of
    /// the input (the segment that actually carries the progress).
    pub raw_line: String,
}

/// Parse `frame=` / `fps=` / `time=` out of one ffmpeg stderr line.
///
/// Handles both ffmpeg shapes: `-progress` blocks (`frame=42`, `fps=29.97`)
/// and stats lines (`frame=  182 fps= 29 ...`), including the space ffmpeg
/// puts after `fps=` (and `frame=`) before the number in stats output. A
/// key only matches at the start of the line or after whitespace, so e.g.
/// `stream_0_0_q=` values are never mistaken for progress. No duration is
/// known here, so `percent_opt` is always `None`.
pub fn parse_progress_line(line: &str) -> ExportProgress {
    parse_line_with_duration(line, f64::NAN)
}

/// Parse one ffmpeg progress update for an export of known duration.
///
/// `line` may carry several `\r`-separated updates (ffmpeg's stats redraws
/// its status line with carriage returns instead of newlines) and/or a
/// trailing newline; only the last non-empty `\r`/`\n` segment is parsed,
/// since it is the newest update. The authoritative field is
/// `time=HH:MM:SS.cc` (falling back to the `-progress` spelling
/// `out_time=`): when it parses, `percent_opt` is
/// `processed_sec / duration_sec` clamped to `0.0..=1.0` (or `None` when
/// `duration_sec` is non-positive/non-finite). `frame=`/`fps=`-only segments
/// still yield `Some` progress (with `processed_sec`/`percent_opt` unset);
/// lines with no parseable `time=`/`out_time=`/`frame=`/`fps=` at all --
/// banners, `progress=end`, malformed times such as `time=abc` -- yield
/// `None`.
pub fn parse_ffmpeg_progress_line(line: &str, duration_sec: f64) -> Option<ExportProgress> {
    let segment = line
        .split(['\r', '\n'])
        .filter(|segment| !segment.trim().is_empty())
        .last()?;
    let progress = parse_line_with_duration(segment, duration_sec);
    if progress.frame.is_none()
        && progress.fps.is_none()
        && progress.processed_sec.is_none()
    {
        return None;
    }
    Some(progress)
}

fn parse_line_with_duration(line: &str, duration_sec: f64) -> ExportProgress {
    let processed_sec = extract_time_sec(line);
    let percent_opt = match processed_sec {
        Some(processed) if duration_sec.is_finite() && duration_sec > 0.0 => {
            Some((processed / duration_sec).clamp(0.0, 1.0) as f32)
        }
        _ => None,
    };
    ExportProgress {
        frame: extract_u64_after_key(line, "frame="),
        fps: extract_f64_after_key(line, "fps="),
        processed_sec,
        percent_opt,
        raw_line: line.to_string(),
    }
}

/// Parse an ffmpeg `HH:MM:SS.cc` time token into seconds.
///
/// Accepts an optional leading `-` (ffmpeg emits small negative timestamps
/// before the first frame; the result clamps to `0.0`), a fraction of any
/// length, and hours of any width. Minutes/seconds must be `< 60`. Anything
/// else (missing fields, non-numeric text) is `None`.
pub fn parse_ffmpeg_time_token(token: &str) -> Option<f64> {
    let (negative, rest) = match token.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, token),
    };
    let mut fields = rest.split(':');
    let hours: u64 = fields.next()?.parse().ok()?;
    let minutes: u32 = fields.next()?.parse().ok()?;
    let seconds: f64 = fields.next()?.parse().ok()?;
    if fields.next().is_some() || minutes >= 60 || !seconds.is_finite() || !(0.0..60.0).contains(&seconds) {
        return None;
    }
    let total = hours as f64 * 3600.0 + minutes as f64 * 60.0 + seconds;
    if negative {
        Some(0.0)
    } else {
        Some(total)
    }
}

/// The `time=` media time of a line, in seconds, falling back to the
/// `-progress` spelling `out_time=`. `out_time_ms=`/`out_time_us=` are
/// deliberately not matched: the `=` in those keys is not the `=` of
/// `out_time=`, and `time=` inside `out_time=` is not at a token boundary.
fn extract_time_sec(line: &str) -> Option<f64> {
    extract_token_after_key(line, "time=")
        .and_then(parse_ffmpeg_time_token)
        .or_else(|| {
            extract_token_after_key(line, "out_time=").and_then(parse_ffmpeg_time_token)
        })
}

/// Find `key` at a token boundary (start of line or after whitespace) and
/// return the run of time-token characters (`0-9`, `:`, `.`, `-`) that
/// follows it.
fn extract_token_after_key<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let bytes = line.as_bytes();
    let mut start = 0usize;
    while let Some(rel) = line[start..].find(key) {
        let at = start + rel;
        let boundary_ok = at == 0 || bytes[at - 1].is_ascii_whitespace();
        if boundary_ok {
            let rest = &line[at + key.len()..];
            let end = rest
                .find(|c: char| !(c.is_ascii_digit() || c == ':' || c == '.' || c == '-'))
                .unwrap_or(rest.len());
            let token = &rest[..end];
            if token.is_empty() {
                return None;
            }
            return Some(token);
        }
        start = at + key.len();
    }
    None
}

/// Find `key` at a token boundary (start of line or after whitespace) and
/// parse the numeric run (after optional whitespace) that follows it.
fn extract_number_after_key<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let bytes = line.as_bytes();
    let mut start = 0usize;
    while let Some(rel) = line[start..].find(key) {
        let at = start + rel;
        let boundary_ok = at == 0 || bytes[at - 1].is_ascii_whitespace();
        if boundary_ok {
            let rest = line[at + key.len()..].trim_start();
            let end = rest
                .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-'))
                .unwrap_or(rest.len());
            let number = &rest[..end];
            // `-`/`./alone is not a number; let the caller's parse fail.
            if number.is_empty() {
                return None;
            }
            return Some(number);
        }
        start = at + key.len();
    }
    None
}

fn extract_u64_after_key(line: &str, key: &str) -> Option<u64> {
    extract_number_after_key(line, key).and_then(|n| n.parse::<u64>().ok())
}

fn extract_f64_after_key(line: &str, key: &str) -> Option<f64> {
    extract_number_after_key(line, key).and_then(|n| n.parse::<f64>().ok())
}

/// `String(frameRate)` the Electron/`export_args.rs` way: integers without a
/// decimal point, other rates in shortest round-trip form (30, 29.97).
fn format_frame_rate(rate: f64) -> String {
    if rate.fract() == 0.0 && rate.abs() <= 9_007_199_254_740_992.0 {
        format!("{}", rate as i64)
    } else {
        format!("{}", rate)
    }
}

/// `export-job.ts::threadQueueSize` (via `export_args.rs`): raw RGBA packets
/// buffered for the pipe input, bounded by a 512 MiB budget, clamped 4..=64.
fn thread_queue_size(width: u32, height: u32) -> u64 {
    let frame_bytes = ((width as u128) * (height as u128) * 4).max(1);
    let by_budget = (512u128 * 1024 * 1024) / frame_bytes;
    by_budget.clamp(4, 64) as u64
}

/// `export_args.rs::clampAudioBitrateKbps`: AAC bitrate clamped to 32..=512.
fn clamp_audio_bitrate_kbps(kbps: u32) -> u32 {
    kbps.clamp(32, 512)
}

fn push(args: &mut Vec<OsString>, arg: impl Into<OsString>) {
    args.push(arg.into());
}

fn push_pair(args: &mut Vec<OsString>, flag: &str, value: impl Into<OsString>) {
    push(args, flag);
    push(args, value);
}

/// Validate `settings` on its own, without touching the filesystem,
/// spawning ffmpeg, or returning an argv.
///
/// Delegates to [`build_ffmpeg_args`] with the pipe/no-WAV variant
/// (`&VideoInputSpec::Pipe`, `None`) -- the same delegation
/// `export_dialog::settings_error` uses -- and discards the argv, so
/// the returned `Err` strings are exactly the builder's settings
/// errors verbatim: non-empty `output_path`, positive even
/// width/height, finite positive `fps`, positive
/// `video_bitrate_kbps`. The pipe/no-WAV variant contributes no
/// input-specific checks (unlike a PNG-sequence pattern or WAV path),
/// so nothing beyond `settings` is validated.
pub fn validate_export_settings(settings: &ExportSettings) -> Result<(), String> {
    build_ffmpeg_args(settings, &VideoInputSpec::Pipe, None).map(|_| ())
}

/// Build the ffmpeg argv (without the program name) for one serial export.
///
/// Pure: no filesystem, process, or environment access, and every path
/// (`output_path`, PNG pattern, `wav_path`) is copied into the argv as a
/// single `OsString` element -- there is no shell and no quoting/escaping
/// step to get wrong.
///
/// Example (1920x1080@30, 5000 kbps video, 192 kbps audio, PNG sequence):
/// `-y -protocol_whitelist file,pipe -framerate 30 -i frame-%06d.png
///  -protocol_whitelist file,pipe -i mixdown.wav
///  -vf scale=out_color_matrix=bt709:out_range=tv
///  -colorspace bt709 -color_primaries bt709 -color_trc bt709
///  -color_range tv -c:v libx264 -threads 0 -b:v 5000k -preset fast
///  -pix_fmt yuv420p -c:a aac -b:a 192k -movflags +faststart
///  -progress pipe:2 -nostats <output.mp4>`
pub fn build_ffmpeg_args(
    settings: &ExportSettings,
    input: &VideoInputSpec,
    wav_path: Option<&Path>,
) -> Result<Vec<OsString>, String> {
    // --- Validation: named errors up front instead of an ffmpeg failure
    // midway (or, worse, a guessed argv).
    if settings.output_path.as_os_str().is_empty() {
        return Err("settings.output_path must not be empty".to_string());
    }
    if settings.width == 0 {
        return Err("settings.width must be positive".to_string());
    }
    if settings.height == 0 {
        return Err("settings.height must be positive".to_string());
    }
    if settings.width % 2 != 0 || settings.height % 2 != 0 {
        return Err(format!(
            "settings.width/height must be even for yuv420p (got {}x{})",
            settings.width, settings.height
        ));
    }
    if !settings.fps.is_finite() || settings.fps <= 0.0 {
        return Err(format!(
            "settings.fps must be a positive finite number (got {})",
            settings.fps
        ));
    }
    if settings.video_bitrate_kbps == 0 {
        return Err("settings.video_bitrate_kbps must be positive".to_string());
    }
    // Every variant has argv support below; the match keeps that true by
    // construction if a variant is ever added without it.
    match settings.format {
        ExportFormat::Mp4 | ExportFormat::Mkv => {}
    }
    if let VideoInputSpec::PngSequence(pattern) = input {
        if pattern.as_os_str().is_empty() {
            return Err("png sequence pattern must not be empty".to_string());
        }
    }
    if let Some(wav) = wav_path {
        if wav.as_os_str().is_empty() {
            return Err("wav_path must not be empty when present".to_string());
        }
    }

    let fps = format_frame_rate(settings.fps);
    let mut args: Vec<OsString> = Vec::new();

    // Overwrite prompt safety: stdin is never a TTY answer (pipe input) and
    // output is replaced unconditionally, as in `export_args.rs`.
    push(&mut args, "-y");

    // --- Video input (input 0).
    match input {
        VideoInputSpec::Pipe => {
            // Raw RGBA pipe input, verbatim from `export_args.rs`.
            push_pair(&mut args, "-f", "rawvideo");
            push_pair(&mut args, "-pix_fmt", "rgba");
            push_pair(
                &mut args,
                "-s",
                format!("{}x{}", settings.width, settings.height),
            );
            push_pair(&mut args, "-r", fps.clone());
            push_pair(
                &mut args,
                "-thread_queue_size",
                thread_queue_size(settings.width, settings.height).to_string(),
            );
            // T850/F1: file/pipe inputs only, before this `-i`
            // (`pipe` is required for the `pipe:0` stdin frames).
            push_pair(&mut args, "-protocol_whitelist", "file,pipe");
            push_pair(&mut args, "-i", "pipe:0");
        }
        VideoInputSpec::PngSequence(pattern) => {
            // image2 input; numbering (`%06d`, start frame) is the caller's,
            // encoded in the pattern itself.
            push_pair(&mut args, "-framerate", fps.clone());
            // T850/F1: file/pipe inputs only, before this `-i`.
            push_pair(&mut args, "-protocol_whitelist", "file,pipe");
            push_pair(&mut args, "-i", pattern.clone().into_os_string());
        }
    }

    // --- Optional mixdown WAV (input 1 when present).
    if let Some(wav) = wav_path {
        // T850/F1: repeated before this second `-i` -- input options
        // apply per input, so the first input's whitelist alone would
        // not necessarily cover the WAV input.
        push_pair(&mut args, "-protocol_whitelist", "file,pipe");
        push_pair(&mut args, "-i", wav.as_os_str().to_os_string());
    }

    // SDR colour pipeline, verbatim from `export_args.rs`: the canvas is
    // sRGB, players read untagged HD as BT.709, and ffmpeg's RGB->YUV
    // default is BT.601.
    push_pair(
        &mut args,
        "-vf",
        "scale=out_color_matrix=bt709:out_range=tv",
    );
    push_pair(&mut args, "-colorspace", "bt709");
    push_pair(&mut args, "-color_primaries", "bt709");
    push_pair(&mut args, "-color_trc", "bt709");
    push_pair(&mut args, "-color_range", "tv");

    // Software encode: libx264 at the requested bitrate, balanced preset,
    // yuv420p -- the `export_args.rs` defaults, with `-b:v` in place of CRF.
    push_pair(&mut args, "-c:v", "libx264");
    push_pair(&mut args, "-threads", "0");
    push_pair(
        &mut args,
        "-b:v",
        format!("{}k", settings.video_bitrate_kbps),
    );
    push_pair(&mut args, "-preset", "fast");
    push_pair(&mut args, "-pix_fmt", "yuv420p");

    // Audio (only with a WAV input; emitting `-c:a` for a video-only export
    // would be a no-op for ffmpeg, so it is kept honest like `export_args.rs`).
    if wav_path.is_some() {
        push_pair(&mut args, "-c:a", "aac");
        if settings.audio_bitrate_kbps > 0 {
            push_pair(
                &mut args,
                "-b:a",
                format!("{}k", clamp_audio_bitrate_kbps(settings.audio_bitrate_kbps)),
            );
        }
    }

    // Container: MP4's muxer is inferred from the output extension and
    // faststart moves the moov atom to the front for web playback; MKV
    // forces ffmpeg's `matroska` muxer explicitly (robust even if
    // `output_path` lacks a `.mkv` extension) and takes no `-movflags`
    // (MP4-specific; Matroska has no moov atom to move). `-progress
    // pipe:2` sends machine-readable progress to stderr (parsed by
    // `run_export`).
    match settings.format {
        ExportFormat::Mp4 => push_pair(&mut args, "-movflags", "+faststart"),
        ExportFormat::Mkv => push_pair(&mut args, "-f", "matroska"),
    }
    push_pair(&mut args, "-progress", "pipe:2");
    push(&mut args, "-nostats");
    push(&mut args, settings.output_path.as_os_str().to_os_string());

    Ok(args)
}

/// Build the ffmpeg argv for one serial export, with an optional
/// effects filter chain appended to the video filter.
///
/// Effects-aware variant of [`build_ffmpeg_args`] with an identical
/// signature plus `effects`: when
/// [`crate::effects::ffmpeg_filter_chain`] returns `Some(chain)` for
/// `effects`, the chain is appended after the `scale=` segment inside
/// the *same single* `-vf` argv element --
/// `-vf scale=out_color_matrix=bt709:out_range=tv,<chain>` -- so commas
/// inside the chain stay within that one element (correct ffmpeg
/// filter-chain syntax; there is never a second `-vf`). When the chain
/// is `None` (empty slice, or every state disabled/neutral), this
/// delegates to [`build_ffmpeg_args`] and returns its argv unchanged.
/// Settings validation errors are exactly [`build_ffmpeg_args`]'s.
///
/// [`ExportSettings`] intentionally carries no effects field (adding
/// one would break struct literals elsewhere), so callers holding
/// app-side [`EffectState`]s must thread the slice through here (or
/// [`run_export_with_effects`] / [`run_export_pipe_frames_with_effects`]).
/// Integrator note: the export-queue runner does not spawn argv from
/// this builder, so queued exports are not covered by this threading.
pub fn build_ffmpeg_args_with_effects(
    settings: &ExportSettings,
    input: &VideoInputSpec,
    wav_path: Option<&Path>,
    effects: &[EffectState],
) -> Result<Vec<OsString>, String> {
    let Some(chain) = crate::effects::ffmpeg_filter_chain(effects) else {
        return build_ffmpeg_args(settings, input, wav_path);
    };
    let mut args = build_ffmpeg_args(settings, input, wav_path)?;
    let Some(vf_index) = args.iter().position(|arg| arg.to_str() == Some("-vf")) else {
        return Err(
            "internal error: ffmpeg args are missing the -vf scale filter".to_string(),
        );
    };
    let value_index = vf_index + 1;
    if value_index >= args.len() {
        return Err("internal error: ffmpeg -vf filter value is missing".to_string());
    }
    let existing = args[value_index].to_string_lossy().into_owned();
    args[value_index] = OsString::from(format!("{existing},{chain}"));
    Ok(args)
}

/// Shared core of [`escape_subtitles_filter_path`] and the vidstab
/// builders: validate `path` for embedding in an ffmpeg filter
/// argument and return the UNQUOTED escaped value -- `\` -> `/`
/// first, then every `:` -> `\:` (the drive colon in `C:/...` would
/// otherwise split filter options). `subject` prefixes every error
/// message (`"caption burn-in path"` / `"vidstab transforms path"`)
/// so each caller keeps its named-error wording.
///
/// Rejected with a named `Err`, never a guessed filtergraph: an
/// empty path, a non-UTF-8 path, and any path containing `'`, a
/// control character (incl. CR/LF/NUL/tab), or the substring `://`
/// (which would let the filter open a remote protocol instead of
/// the local file). Callers add their own wrapping: the subtitles
/// path wraps the result in single quotes, while vidstabdetect's
/// unquoted `result=` value uses it as-is.
fn escape_filter_path_value(path: &Path, subject: &str) -> Result<String, String> {
    let raw = path.to_str().ok_or_else(|| {
        format!(
            "{subject} {} cannot be represented in a filter argument: path must be \
             valid UTF-8 to be represented in the filter argument",
            path.display()
        )
    })?;
    if raw.is_empty() {
        return Err(format!("{subject} must not be empty"));
    }
    if raw.contains('\'') {
        return Err(format!(
            "{subject} {raw:?} cannot be represented in a filter argument: paths \
             containing a single quote (') cannot be represented safely in the \
             filter argument"
        ));
    }
    if raw.chars().any(|c| c.is_control()) {
        return Err(format!(
            "{subject} {raw:?} cannot be represented in a filter argument: paths \
             containing a control character cannot be represented safely in the \
             filter argument"
        ));
    }
    if raw.contains("://") {
        return Err(format!(
            "{subject} {raw:?} cannot be represented in a filter argument: paths \
             containing '://' cannot be represented safely in the filter \
             argument (a remote protocol must never be opened by the filter)"
        ));
    }
    // Order matters: forward slashes first, then escape the colon --
    // reversing them would turn the inserted `\:` backslash into `/`.
    Ok(raw.replace('\\', "/").replace(':', "\\:"))
}

/// Escape one caption sidecar `path` for embedding in an ffmpeg
/// `subtitles` filter argument (CAPTION-BURNIN-DESIGN §5.2, the rule
/// probed against the bundled win32-x64 ffmpeg):
///
/// 1. `\` -> `/` (forward slashes; quoted backslash separators are
///    mangled by the filtergraph parser), then
/// 2. every `:` -> `\:` (the drive colon in `C:/...` would otherwise
///    split filter options, yielding the `C\:/...` form), then
/// 3. wrap the result in single quotes.
///
/// The returned string is the quoted path only -- suitable directly
/// after `subtitles=` in a `-vf` element, e.g.
/// `subtitles='C\:/Users/A B/cap,test/captions.ass'`. Spaces, commas,
/// brackets and semicolons inside the quotes need no further escaping
/// (all probed PASS in the design).
///
/// Rejected with a named `Err` (never a guessed/mangled filtergraph):
/// an empty path, a non-UTF-8 path, and any path containing `'`
/// (no working `\'` escape exists inside the quotes), a control
/// character (incl. CR/LF/NUL/tab), or the substring `://` (which
/// would let the filter open a remote protocol instead of the local
/// sidecar file).
pub fn escape_subtitles_filter_path(path: &Path) -> Result<String, String> {
    // Shared validation/escaping with the vidstab builders
    // (`escape_filter_path_value`); subtitles additionally wraps the
    // value in single quotes (step 3 in the docs above).
    let escaped = escape_filter_path_value(path, "caption burn-in path")?;
    Ok(format!("'{escaped}'"))
}

/// Build the ffmpeg argv for one serial export, with an optional
/// effects chain plus optional caption burn-in appended to the video
/// filter.
///
/// Caption-burn-in variant of [`build_ffmpeg_args_with_effects`]: an
/// identical signature plus `burn_in_ass`. When `burn_in_ass` is
/// `Some` non-empty, its path is escaped by
/// [`escape_subtitles_filter_path`] (errors propagate verbatim, before
/// any argv is built) and `,subtitles=<escaped>` is appended LAST
/// inside the same single `-vf` element -- after the pinned
/// `scale=` segment and any effects chain
/// (`-vf scale=out_color_matrix=bt709:out_range=tv[,<effects>],subtitles='<path>'`),
/// so captions draw over the scaled/graded picture, there is never a
/// second `-vf`, and no `-i` input is added for the sidecar (the
/// filter opens the file itself). When `burn_in_ass` is `None` or an
/// empty path, this delegates to [`build_ffmpeg_args_with_effects`]
/// and returns its argv byte-identically. Settings validation errors
/// are exactly [`build_ffmpeg_args_with_effects`]'s.
///
/// [`ExportSettings`] intentionally carries no caption field (adding
/// one would break struct literals elsewhere), so callers holding a
/// sidecar path thread it through here. Integrator note: this builder
/// is pure and assumes the caller has already decided burn-in is
/// available (see [`ffmpeg_has_subtitles_filter`]); the export-queue
/// runner does not spawn argv from this builder, so queued exports
/// wire burn-in through the editor-core ctx instead.
pub fn build_ffmpeg_args_with_caption_burnin(
    settings: &ExportSettings,
    input: &VideoInputSpec,
    wav_path: Option<&Path>,
    effects: &[EffectState],
    burn_in_ass: Option<&Path>,
) -> Result<Vec<OsString>, String> {
    let burn_in_ass = match burn_in_ass {
        Some(path) if !path.as_os_str().is_empty() => path,
        _ => return build_ffmpeg_args_with_effects(settings, input, wav_path, effects),
    };
    // Escape before building any argv: an unrepresentable path is a
    // named Err here, never a corrupt filtergraph at spawn time.
    let escaped = escape_subtitles_filter_path(burn_in_ass)?;
    let mut args = build_ffmpeg_args_with_effects(settings, input, wav_path, effects)?;
    let Some(vf_index) = args.iter().position(|arg| arg.to_str() == Some("-vf")) else {
        return Err(
            "internal error: ffmpeg args are missing the -vf scale filter".to_string(),
        );
    };
    let value_index = vf_index + 1;
    if value_index >= args.len() {
        return Err("internal error: ffmpeg -vf filter value is missing".to_string());
    }
    let existing = args[value_index].to_string_lossy().into_owned();
    args[value_index] = OsString::from(format!("{existing},subtitles={escaped}"));
    Ok(args)
}

/// Whether an `ffmpeg -filters` listing (`filters_output`, the stdout
/// of `<program> -hide_banner -filters`) contains the `subtitles`
/// filter needed for caption burn-in.
///
/// Pure predicate for the spawn-layer probe (CAPTION-BURNIN-DESIGN
/// §6.2): a caller probes once, then builds with burn-in only when
/// this returns `true`, degrading to the sidecar-mux/omission
/// behaviour otherwise. Delegates to editor-core's parser
/// (`editor_core::ffmpeg::parse_filter_names` + `has_filter`, T1277)
/// -- exact, case-sensitive name matching, so an `ass`-only build, a
/// description merely mentioning "subtitles", and empty/garbage
/// output all return `false`.
pub fn ffmpeg_has_subtitles_filter(filters_output: &str) -> bool {
    let names = editor_core::ffmpeg::parse_filter_names(filters_output);
    editor_core::ffmpeg::has_filter(&names, "subtitles")
}

/// Write the caption burn-in ASS sidecar for `cues` to `path` and
/// return `path` (`path.to_path_buf()`), so callers can thread the
/// returned path straight into the burn-in builder/runner.
///
/// The document is rendered by
/// [`crate::captions::build_ass_with_style`] and written with
/// `fs::write` (an existing `path` is truncated/replaced). The
/// style it burns in is the mapped persisted style when `style` is
/// `Some(..)` -- `ass_style_from_subtitle(style)` (see that fn for
/// the field-for-field mapping and for the model fields ASS/the
/// builder cannot represent) -- and
/// [`crate::captions::AssStyle::default()`] when `style` is `None`,
/// exactly as [`write_captions_ass_sidecar`] renders. Writing that
/// builder's default is the captions panel's "Copy ASS" shape with
/// no chosen style; `None` here is byte-identical to
/// [`write_captions_ass_sidecar`]'s output.
///
/// Empty `cues` are rejected before any IO with
/// `Err("no captions to burn in")`: a sidecar with zero cues is
/// pointless (the builder alone would emit a header-only ASS document
/// that burns in nothing), so callers should skip burn-in entirely --
/// no sidecar, no probe-gated `subtitles` filter -- rather than write
/// and pass one. A non-empty slice whose cues are all blank/invalid is
/// *not* rejected here: the builder's own selection skips those cues
/// (mirroring SRT), so the written document may carry fewer
/// `Dialogue:` lines than `cues.len()`.
///
/// When `path` has a non-empty parent, the parent is created with
/// `fs::create_dir_all` first (idempotent when it already exists, as
/// it does by construction for [`TempExportDir::captions_ass_path`] --
/// the call is kept so arbitrary destinations work too); a bare
/// filename has an empty parent and skips that step. Both parent-
/// creation and write failures are named `Err`s carrying the relevant
/// path(s) and the io error, never a guessed/partial success.
///
/// Integrator note (app bundle 3B-2): write the sidecar into
/// `TempExportDir::captions_ass_path()` with this fn (or the
/// default-style [`write_captions_ass_sidecar`]), then pass the
/// returned path to `ExportRunner::with_burn_in_ass`
/// (`crate::export_queue`, T1518), behind the dialog probe gate
/// (T1509: [`ffmpeg_has_subtitles_filter`]) -- degrade to no burn-in
/// when the probe fails or this errs.
///
/// Caller follow-up (T2192, verified read-only against
/// `crate::export_queue`): no caller there passes cues or a style to
/// either sidecar writer today -- `ExportRunner` only stores the
/// finished sidecar `path` (`burn_in_ass`). Wiring the persisted
/// style in therefore belongs in the app layer that builds `cues`
/// from the project and hands the sidecar path to the runner, e.g.:
///
/// ```ignore
/// // NOTE (path, cues, style) argument order, as in
/// // `captions::write_ass_file`; the legacy writer keeps its
/// // historical (cues, out) order and delegates here with `None`.
/// let first_style = project
///     .timeline
///     .subtitles
///     .iter()
///     .find_map(|subtitle| subtitle.style.as_ref());
/// let sidecar = write_captions_ass_sidecar_styled(
///     &temp_dir.captions_ass_path(),
///     &cues,
///     first_style,
/// )?;
/// runner.set_burn_in_ass(Some(sidecar)); // or .with_burn_in_ass(..)
/// ```
///
/// `model::Subtitle.style` is per-cue while the ASS builder emits a
/// single `Default` style, so a caller passes the one style it wants
/// burned in (a uniform/panel style, e.g. the first styled cue's as
/// sketched) -- per-cue varying styles are not represented here.
pub fn write_captions_ass_sidecar_styled(
    path: &Path,
    cues: &[crate::captions::CaptionCueView],
    style: Option<&model::SubtitleStyle>,
) -> Result<PathBuf, String> {
    if cues.is_empty() {
        return Err("no captions to burn in".to_string());
    }
    if path.as_os_str().is_empty() {
        return Err("caption sidecar output path must not be empty".to_string());
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| {
                format!(
                    "failed to create parent directory '{}' for caption sidecar '{}': {e}",
                    parent.display(),
                    path.display()
                )
            })?;
        }
    }
    let ass_style = style.map(ass_style_from_subtitle).unwrap_or_default();
    let ass = crate::captions::build_ass_with_style(cues, &ass_style);
    fs::write(path, ass).map_err(|e| {
        format!("failed to write caption sidecar '{}': {e}", path.display())
    })?;
    Ok(path.to_path_buf())
}

/// Write the caption burn-in ASS sidecar for `cues` to `out` and return
/// `out` (`out.to_path_buf()`), so callers can thread the returned path
/// straight into the burn-in builder/runner.
///
/// Backwards-compatible default-style writer: delegates to
/// [`write_captions_ass_sidecar_styled`] with `style = None`, i.e.
/// [`crate::captions::build_ass_with_style`] with
/// [`crate::captions::AssStyle::default()`] -- byte-identical output
/// (and identical validation/errors) to the former standalone body
/// here. See the styled fn for the full contract (empty-cue
/// rejection, parent creation, named `Err`s, integrator note); pass a
/// persisted [`model::SubtitleStyle`] through that fn instead when
/// the burn-in should carry the project's subtitle style.
pub fn write_captions_ass_sidecar(
    cues: &[crate::captions::CaptionCueView],
    out: &Path,
) -> Result<PathBuf, String> {
    write_captions_ass_sidecar_styled(out, cues, None)
}

/// Parse a CSS-style hex colour into its `(red, green, blue)` bytes:
/// an optional leading `#`, then either 6 hex digits (`RRGGBB`, the
/// shape `model::SubtitleStyle` colours use) or the 3-digit shorthand
/// (`RGB`, each nibble duplicated: `F` -> `FF`). Case-insensitive,
/// surrounding whitespace ignored.
///
/// Anything else -- named colours, `rgb()`/`rgba()`, the keyword
/// `transparent`, an 8-digit `#RRGGBBAA`, a wrong digit count, or
/// non-hex digits -- returns `None`; callers substitute their own
/// documented fallback (this module falls back to opaque white, see
/// [`ass_color_from_hex`] / [`ass_style_from_subtitle`]). Pure.
fn parse_hex_rgb(hex: &str) -> Option<(u8, u8, u8)> {
    let trimmed = hex.trim();
    let digits = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    match digits.len() {
        3 => {
            let nibble = |index: usize| -> Option<u8> {
                let digit = u8::from_str_radix(&digits[index..index + 1], 16).ok()?;
                Some(digit * 17)
            };
            Some((nibble(0)?, nibble(1)?, nibble(2)?))
        }
        6 => {
            let value = u32::from_str_radix(digits, 16).ok()?;
            Some((
                ((value >> 16) & 0xFF) as u8,
                ((value >> 8) & 0xFF) as u8,
                (value & 0xFF) as u8,
            ))
        }
        _ => None,
    }
}

/// Convert a CSS-style hex colour (see `parse_hex_rgb` for the
/// accepted shapes) to an ASS `&HAABBGGRR` colour: the literal
/// prefix `&H`, then the alpha byte, then blue, green and red as
/// two-digit uppercase hex each -- **blue first**, the reverse of
/// the `#RRGGBB` input order. E.g. `"#FF0000"` at alpha `0x00` ->
/// `&H000000FF`, `"#123456"` at alpha `0x80` -> `&H80563412`,
/// `"#f5d547"` at alpha `0x00` -> `&H0047D5F5`.
///
/// `alpha` is emitted verbatim as the ASS `AA` byte. Note ASS alpha
/// is inverted relative to CSS opacity: `00` is fully opaque and
/// `FF` fully transparent, so a caller converting an opacity value
/// must invert it (`255 - opacity`) first. This helper deliberately
/// does not guess: `model::SubtitleStyle` carries no alpha field
/// (its colours are bare strings), so no alpha is ever derived from
/// e.g. `background_color` here.
///
/// Invalid hex (anything [`parse_hex_rgb`] rejects) falls back to
/// opaque white, `&H00FFFFFF`, **regardless of `alpha`** -- the
/// fallback is a fixed literal, identical to the builder's default
/// primary colour, so an unparseable persisted colour renders white
/// instead of corrupting the comma-separated `Style:` line. Pure.
pub fn ass_color_from_hex(hex: &str, alpha: u8) -> String {
    match parse_hex_rgb(hex) {
        Some((red, green, blue)) => format!("&H{alpha:02X}{blue:02X}{green:02X}{red:02X}"),
        None => "&H00FFFFFF".to_string(),
    }
}

/// Convert a model `font_size` (points, fractional) to the ASS
/// `Fontsize` integer: rounded to nearest (halves away from zero),
/// saturating the float-to-int cast. Non-finite input falls back to
/// `fallback` (the builder default); the caller sanitizes, which
/// clamps the result into the builder's valid `12..=200` range.
fn ass_font_size_from_model(font_size: f64, fallback: u32) -> u32 {
    if font_size.is_finite() {
        font_size.round() as u32
    } else {
        fallback
    }
}

/// Convert the optional model `stroke_width` to the ASS `Outline`
/// integer: `None` and non-finite values fall back to `fallback`
/// (the builder default); finite values are rounded, saturating the
/// float-to-int cast (negative -> `0`, i.e. no outline). The caller
/// sanitizes, which clamps the result to at most `16`.
fn ass_outline_width_from_model(stroke_width: Option<f64>, fallback: u8) -> u8 {
    match stroke_width {
        Some(width) if width.is_finite() => width.round() as u8,
        _ => fallback,
    }
}

/// Convert a model `position` (`"top" | "center" | "bottom"`, the
/// only values the persistence model documents) to the ASS
/// numpad `Alignment`: `8` = top-center, `5` = middle-center,
/// `2` = bottom-center. Matching trims whitespace and ignores case;
/// any other value (including empty) falls back to `fallback` (the
/// builder default, bottom-center). The model carries no horizontal
/// position, so every mapped alignment is horizontally centered.
fn ass_alignment_from_subtitle_position(position: &str, fallback: u8) -> u8 {
    match position.trim().to_ascii_lowercase().as_str() {
        "top" => 8,
        "center" => 5,
        "bottom" => 2,
        _ => fallback,
    }
}

/// Map a persisted [`model::SubtitleStyle`] onto the captions
/// module's ASS style struct ([`crate::captions::AssStyle`], the
/// parameter type of [`crate::captions::build_ass_with_style`]), so
/// a styled burn-in sidecar can be rendered with the caller's
/// `build_ass_with_style(cues, &ass_style_from_subtitle(&style))`
/// instead of the default style [`write_captions_ass_sidecar`] uses.
/// The returned style is already
/// [`crate::captions::AssStyle::sanitized`] (the builder would
/// sanitize again, idempotently). Pure; spawns nothing.
///
/// Field-for-field mapping -- only fields that exist on **both**
/// structs are mapped; every other model field is listed below with
/// the builder behaviour that replaces it:
///
/// * `font_family` -> `font_name` (verbatim clone; sanitizing trims
///   it, collapses whitespace runs and neutralizes `,`/CR/LF, and a
///   blank family falls back to `Arial`);
/// * `font_size` -> `font_size` (rounded to the nearest integer --
///   no points-to-PlayRes scaling, the model's size is taken at
///   face value like every other field; non-finite falls back to
///   the builder default `48`, then sanitizing clamps to `12..=200`);
/// * `color` -> `primary_color` (parsed as `#RRGGBB`/`#RGB` hex,
///   see [`ass_color_from_hex`]; an unparseable colour -- a colour
///   name, `rgba(...)`, `transparent`, ... -- falls back to the
///   builder default opaque white `(255, 255, 255)`. There is never
///   an alpha component: `AssStyle` stores a bare RGB triple and
///   `SubtitleStyle` has no alpha field, so the rendered primary is
///   always opaque (`&H00BBGGRR`), and no alpha is derived from
///   `background_color`);
/// * `stroke_width` -> `outline_width` (`None`/non-finite -> the
///   builder default `2`; finite values rounded, then sanitizing
///   clamps to at most `16`; `0` stays `0`, i.e. no outline);
/// * `position` -> `alignment` (`"top"` -> `8`, `"center"` -> `5`,
///   `"bottom"` -> `2`, anything else -> the builder default `2`;
///   case-insensitive, whitespace-trimmed);
/// * `play_res_x` / `play_res_y` have no model counterpart and keep
///   the builder defaults (`1920`x`1080`).
///
/// Model fields with **no** `AssStyle` counterpart are dropped,
/// leaving the builder's hard-coded values in
/// [`crate::captions::build_ass_with_style`]: `background_color`
/// (no `BackColour` field; the builder emits opaque black
/// `BackColour`/`OutlineColour` with `BorderStyle` 1, not a filled
/// box -- this includes any alpha inside an `rgba(...)` background,
/// which is not consulted at all), `highlight_color` /
/// `upcoming_color` (no `SecondaryColour` field; the builder emits
/// fixed yellow), `stroke_color` (no `OutlineColour` field; fixed
/// black -- only `stroke_width` above survives), `shadow_color` /
/// `shadow_blur` / `shadow_offset_x` / `shadow_offset_y` (the
/// builder emits `Shadow` 0), `box_padding_x` / `box_padding_y` /
/// `box_radius` / `safe_margin` (the builder emits fixed 10-unit
/// margins), and the opaque `extra` map.
pub fn ass_style_from_subtitle(style: &model::SubtitleStyle) -> crate::captions::AssStyle {
    let defaults = crate::captions::AssStyle::default();
    crate::captions::AssStyle {
        font_name: style.font_family.clone(),
        font_size: ass_font_size_from_model(style.font_size, defaults.font_size),
        primary_color: parse_hex_rgb(&style.color).unwrap_or(defaults.primary_color),
        outline_width: ass_outline_width_from_model(style.stroke_width, defaults.outline_width),
        alignment: ass_alignment_from_subtitle_position(&style.position, defaults.alignment),
        play_res_x: defaults.play_res_x,
        play_res_y: defaults.play_res_y,
    }
    .sanitized()
}

/// Render [`ass_style_from_subtitle`] as the single ASS `Style:`
/// line, byte-identical to the line
/// [`crate::captions::build_ass_with_style`] emits for the mapped
/// style extracted from its document between the `[V4+ Styles]`
/// `Format:` declaration and the `[Events]` section. Fields are in
/// that `Format:` order (23 fields): `Default`, the mapped font
/// name/size/primary colour (in ASS `&HAABBGGRR` form), the
/// builder's fixed yellow secondary and black outline/back
/// colours, no bold/italic/underline/strikeout, 100% scale, no
/// spacing/angle, border style 1, the mapped outline width, shadow
/// 0, the mapped alignment, 10-unit margins and encoding 1.
///
/// The returned line has **no trailing newline** (the builder
/// appends one when the line lands in a document); callers splicing
/// it into a hand-built document add their own. Pure; writes no
/// files. Mapping and fallback rules: [`ass_style_from_subtitle`].
pub fn subtitle_style_to_ass_style(style: &model::SubtitleStyle) -> String {
    let ass_style = ass_style_from_subtitle(style);
    format!(
        "Style: {},{},{},{},&H0000FFFF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,{},0,{},10,10,10,1",
        crate::captions::ASS_DEFAULT_STYLE_NAME,
        ass_style.font_name,
        ass_style.font_size,
        ass_style.primary_color_ass(),
        ass_style.outline_width,
        ass_style.alignment,
    )
}

/// Clamp one inspector `smoothness` value into `0.0..=1.0`, mirroring
/// the inspector's `clamp_smoothness`: non-finite input falls back to
/// the neutral `0.5` midpoint.
fn clamp_vidstab_smoothness(value: f64) -> f64 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.5
    }
}

/// Settings for the two-pass ffmpeg vidstab stabilization builders
/// ([`build_vidstabdetect_args`] / [`build_vidstabtransform_args`]).
///
/// `smoothness` carries the inspector semantics (`0.0..=1.0`, default
/// `0.5`): the derived vidstabdetect/transform parameters come from
/// the STABILIZATION-AUDIT §5 mapping, which mirrors the web gen-2
/// (`vidstab-engine.ts`) formulas with legacy `strength =
/// smoothness * 100`:
///
/// - `shakiness = clamp(round(strength / 10), 1, 10)`,
/// - `accuracy = clamp(round(strength / 100 * 15), 3, 15)`, then
///   `max(accuracy, shakiness)` (ffmpeg requires
///   `accuracy >= shakiness`),
/// - `smoothing = max(1, round(strength / 100 * 30))`.
///
/// This is the audit's DIRECT mapping, not its inverse: higher
/// smoothness yields a higher `shakiness` detection parameter (at
/// the `0.5` default: shakiness 5, accuracy 8, smoothing 15). The
/// derived values are computed by [`VidstabSettings::shakiness`] /
/// [`VidstabSettings::accuracy`] / [`VidstabSettings::smoothing`]
/// from a sanitized copy, so builders never emit out-of-range
/// options even when a caller built the struct by literal and never
/// called [`VidstabSettings::sanitize`].
///
/// The remaining fields are vidstabtransform options, defaulting to
/// the values the Phase-1 builders emit: `zoom` (ffmpeg
/// `-100..=100`, default `0`; the web auto-crop value is `-1`),
/// `crop_black` (`true` -> `crop=black`, `false` -> `crop=keep`;
/// the ffmpeg default is `keep`, the builders' pinned choice is
/// `black`), and `maxshift` (ffmpeg `-1..=500`, default `-1`, the
/// ffmpeg "unlimited" sentinel). Native has no `cropMode` field
/// today (STABILIZATION-AUDIT §5), so no zoom is derived from
/// smoothness.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VidstabSettings {
    /// Inspector smoothness in `0.0..=1.0` (sanitized by
    /// [`VidstabSettings::sanitize`]; non-finite falls back to `0.5`).
    pub smoothness: f64,
    /// vidstabtransform `zoom` percentage (sanitized to `-100..=100`;
    /// non-finite falls back to `0.0`).
    pub zoom: f32,
    /// vidstabtransform crop mode: `true` -> `crop=black`,
    /// `false` -> `crop=keep`.
    pub crop_black: bool,
    /// vidstabtransform `maxshift` in pixels (sanitized to
    /// `-1..=500`; `-1` is ffmpeg's unlimited sentinel and default).
    pub maxshift: i32,
}

impl Default for VidstabSettings {
    fn default() -> Self {
        Self {
            smoothness: 0.5,
            zoom: 0.0,
            crop_black: true,
            maxshift: -1,
        }
    }
}

impl VidstabSettings {
    /// Settings with the defaults above and the given `smoothness`,
    /// sanitized (see [`VidstabSettings::sanitize`]).
    pub fn new(smoothness: f64) -> Self {
        let mut settings = Self {
            smoothness,
            ..Self::default()
        };
        settings.sanitize();
        settings
    }

    /// Clamp every field into its ffmpeg/inspector range in place:
    /// `smoothness` to `0.0..=1.0` (non-finite -> `0.5`, mirroring
    /// the inspector clamp), `zoom` to `-100.0..=100.0` (non-finite
    /// -> `0.0`) and `maxshift` to `-1..=500`. `crop_black` is a
    /// bool and needs no clamp.
    pub fn sanitize(&mut self) {
        self.smoothness = clamp_vidstab_smoothness(self.smoothness);
        self.zoom = if self.zoom.is_finite() {
            self.zoom.clamp(-100.0, 100.0)
        } else {
            0.0
        };
        self.maxshift = self.maxshift.clamp(-1, 500);
    }

    /// vidstabdetect `shakiness` (`1..=10`) derived from a sanitized
    /// copy of `smoothness` by the audit §5 mapping (see the struct
    /// docs).
    pub fn shakiness(&self) -> u32 {
        (clamp_vidstab_smoothness(self.smoothness) * 10.0)
            .round()
            .clamp(1.0, 10.0) as u32
    }

    /// vidstabdetect `accuracy` (`3..=15`, and `>= shakiness` as
    /// ffmpeg requires) derived from a sanitized copy of
    /// `smoothness` by the audit §5 mapping.
    pub fn accuracy(&self) -> u32 {
        let accuracy = (clamp_vidstab_smoothness(self.smoothness) * 15.0)
            .round()
            .clamp(3.0, 15.0) as u32;
        accuracy.max(self.shakiness())
    }

    /// vidstabtransform `smoothing` (`>= 1`; the audit/web mapping
    /// yields `1..=30`) derived from a sanitized copy of
    /// `smoothness`.
    pub fn smoothing(&self) -> u32 {
        (clamp_vidstab_smoothness(self.smoothness) * 30.0)
            .round()
            .max(1.0) as u32
    }
}

/// Build the ffmpeg argv (without the program name) for vidstab
/// pass 1 (`vidstabdetect`): decode `input` through the detect
/// filter so it writes the transforms file `trf`, discarding the
/// decoded frames (`-f null -`). Pure builder for the Phase-1b
/// runner (STABILIZATION-AUDIT §6; no runner in this change --
/// nothing spawns it yet).
///
/// Exact shape (`smoothness = 0.5`):
///
/// ```text
/// -y -protocol_whitelist file -i <input> -an
///    -vf vidstabdetect=result=<trf>:shakiness=5:accuracy=8
///    -f null -
/// ```
///
/// Notes:
///
/// - `-protocol_whitelist file` (T850 pattern, as in
///   [`build_mixdown_args`]) precedes the single `-i`: `input` is a
///   regular file and no stdin pipe carries media here, so `file`
///   alone is the tighter correct whitelist. `input` is copied
///   verbatim as one `OsString` argv element.
/// - `-an` (web gen-2 pattern, STABILIZATION-AUDIT §5) drops audio:
///   detection is video-only and the null output discards frames.
/// - `shakiness`/`accuracy` derive from `settings.smoothness` by
///   the audit §5 mapping (see [`VidstabSettings`]), sanitized on a
///   copy, so out-of-range settings never reach the argv.
/// - `trf` is embedded in the filter argument UNQUOTED
///   (`result=<value>`), escaped by `escape_filter_path_value`
///   (forward slashes, every `:` -> `\:` so a Windows drive colon
///   cannot split filter options; e.g. `C\:/tmp/...`). The Phase-1b
///   runner should prefer the audit §5 arrangement (bare
///   `transforms.trf` name with `current_dir` set to its temp dir)
///   for the paths it actually runs.
///
/// Returns an **empty** `Vec` when `input` is empty or `trf` cannot
/// be represented in the filter argument (empty, non-UTF-8, `'`,
/// control character, or `://` -- see `escape_filter_path_value`):
/// this infallible signature has no error channel, so the empty
/// argv is the documented "nothing to run" sentinel (mirroring
/// [`build_mixdown_args`]) -- a future caller must check
/// `is_empty()` and must not spawn it. Pure: no filesystem, process,
/// or environment access.
pub fn build_vidstabdetect_args(
    input: &Path,
    trf: &Path,
    settings: &VidstabSettings,
) -> Vec<OsString> {
    if input.as_os_str().is_empty() {
        return Vec::new();
    }
    let Ok(result_value) = escape_filter_path_value(trf, "vidstab transforms path") else {
        return Vec::new();
    };
    let mut args: Vec<OsString> = Vec::new();
    // Overwrite prompt safety, mirroring `build_ffmpeg_args`.
    push(&mut args, "-y");
    // T850/F1: file inputs only, before this `-i`.
    push_pair(&mut args, "-protocol_whitelist", "file");
    push_pair(&mut args, "-i", input.as_os_str().to_os_string());
    push(&mut args, "-an");
    push_pair(
        &mut args,
        "-vf",
        format!(
            "vidstabdetect=result={result_value}:shakiness={}:accuracy={}",
            settings.shakiness(),
            settings.accuracy()
        ),
    );
    push_pair(&mut args, "-f", "null");
    push(&mut args, "-");
    args
}

/// Build the pass-2 `vidstabtransform` filter fragment for `-vf` /
/// grab chains (STABILIZATION-AUDIT §5-6): the reusable fragment a
/// caller appends once a `.trf` from [`build_vidstabdetect_args`]
/// exists.
///
/// Exact shape (`smoothness = 0.5`, default zoom/crop/maxshift):
/// `vidstabtransform=input='<trf>':interpol=bicubic:smoothing=15:zoom=0:crop=black:maxshift=-1`
///
/// `trf` is embedded single-quoted (the subtitles quoting rule):
/// `escape_filter_path_value` forward-slashes and colon-escapes it
/// (`C:` -> `C\:`), then it is wrapped in `'`, so spaces and commas
/// inside the quotes need no further escaping. `interpol=bicubic`
/// and the `smoothing` derivation follow the web gen-2 / audit §5
/// mapping; `zoom`/`crop`/`maxshift` come from a sanitized copy of
/// `settings` (see [`VidstabSettings`]).
///
/// Returns an **empty** `String` when `trf` cannot be represented
/// in the filter argument (empty, non-UTF-8, `'`, control
/// character, or `://`): this infallible signature has no error
/// channel, so the empty string is the documented "nothing to
/// insert" sentinel (mirroring [`build_mixdown_args`]) -- a caller
/// must check `is_empty()` and must not build a filtergraph from
/// it. Pure: no filesystem, process, or environment access.
pub fn vidstabtransform_filter(trf: &Path, settings: &VidstabSettings) -> String {
    let Ok(value) = escape_filter_path_value(trf, "vidstab transforms path") else {
        return String::new();
    };
    let mut sanitized = *settings;
    sanitized.sanitize();
    let crop = if sanitized.crop_black {
        "black"
    } else {
        "keep"
    };
    format!(
        "vidstabtransform=input='{value}':interpol=bicubic:smoothing={}:zoom={}:crop={crop}:maxshift={}",
        sanitized.smoothing(),
        format_frame_rate(f64::from(sanitized.zoom)),
        sanitized.maxshift
    )
}

/// Build the ffmpeg argv (without the program name) for the
/// standalone vidstab pass-2 pre-pass encode: decode `input`,
/// apply [`vidstabtransform_filter`] for `trf`, and encode the
/// stabilized intermediate file `output`. Pure builder for the
/// Phase-1b runner (STABILIZATION-AUDIT §6 option A seam (a); no
/// runner in this change -- nothing spawns it yet).
///
/// Exact shape (`smoothness = 0.5`, MP4 output):
///
/// ```text
/// -y -protocol_whitelist file -i <input>
///    -vf scale=out_color_matrix=bt709:out_range=tv,vidstabtransform=input='<trf>':interpol=bicubic:smoothing=15:zoom=0:crop=black:maxshift=-1
///    -map 0:v:0 -map 0:a?
///    -colorspace bt709 -color_primaries bt709 -color_trc bt709 -color_range tv
///    -c:v libx264 -threads 0 -b:v 5000k -preset fast -pix_fmt yuv420p
///    -c:a aac -b:a 192k -movflags +faststart <output>
/// ```
///
/// Notes:
///
/// - Codec/container defaults mirror [`build_ffmpeg_args`]'s
///   `ExportSettings::default()` values (there is no
///   [`ExportSettings`] parameter here): the SDR BT.709 colour
///   pipeline (`scale=` segment first, exactly as the effects
///   builder appends its chain), `libx264` / `-threads 0` /
///   `-b:v 5000k` / `-preset fast` / `yuv420p`, AAC audio at the
///   clamped default bitrate, and MP4 `+faststart`. No
///   `-progress`/`-nostats` pair is emitted, matching the sibling
///   pure builders ([`build_mixdown_args`] /
///   [`build_concat_export_args`]).
/// - `-map 0:v:0 -map 0:a?` pins the first video stream through
///   the `-vf` chain and carries source audio only when present
///   (the `?` makes a video-only source valid), so the
///   intermediate keeps its soundtrack without inventing one.
/// - Container mirrors [`build_concat_export_args`]'s
///   extension-keyed rule: a `.mkv` output (ASCII
///   case-insensitive) emits `-f matroska` and no `-movflags`;
///   any other output is the inferred-MP4 case.
/// - Paths are copied verbatim as single `OsString` argv elements
///   except `trf`, which is embedded (quoted) in the filter
///   argument by [`vidstabtransform_filter`]; `output` is last.
///
/// Returns an **empty** `Vec` when `input` or `output` is empty,
/// or `trf` cannot be represented in the filter argument (see
/// [`vidstabtransform_filter`]): the documented "nothing to run"
/// sentinel (mirroring [`build_mixdown_args`]) -- a future caller
/// must check `is_empty()` and must not spawn it. Pure: no
/// filesystem, process, or environment access.
pub fn build_vidstabtransform_args(
    input: &Path,
    trf: &Path,
    output: &Path,
    settings: &VidstabSettings,
) -> Vec<OsString> {
    if input.as_os_str().is_empty() || output.as_os_str().is_empty() {
        return Vec::new();
    }
    let filter = vidstabtransform_filter(trf, settings);
    if filter.is_empty() {
        return Vec::new();
    }
    // Codec defaults mirror `build_ffmpeg_args` over
    // `ExportSettings::default()` (5000 kbps video, 192 kbps
    // audio); there is no ExportSettings parameter on this builder.
    let defaults = ExportSettings::default();
    let mut args: Vec<OsString> = Vec::new();
    // Overwrite prompt safety, mirroring `build_ffmpeg_args`.
    push(&mut args, "-y");
    // T850/F1: file inputs only, before this `-i`.
    push_pair(&mut args, "-protocol_whitelist", "file");
    push_pair(&mut args, "-i", input.as_os_str().to_os_string());
    // Same pinned `scale=` segment `build_ffmpeg_args` starts its
    // `-vf` with; the transform chain appends after it inside the
    // single `-vf` element, exactly like the effects builder.
    push_pair(
        &mut args,
        "-vf",
        format!("scale=out_color_matrix=bt709:out_range=tv,{filter}"),
    );
    push_pair(&mut args, "-map", "0:v:0");
    push_pair(&mut args, "-map", "0:a?");
    // SDR colour pipeline, verbatim from `build_ffmpeg_args`.
    push_pair(&mut args, "-colorspace", "bt709");
    push_pair(&mut args, "-color_primaries", "bt709");
    push_pair(&mut args, "-color_trc", "bt709");
    push_pair(&mut args, "-color_range", "tv");
    // Software encode defaults, mirroring `build_ffmpeg_args`.
    push_pair(&mut args, "-c:v", "libx264");
    push_pair(&mut args, "-threads", "0");
    push_pair(
        &mut args,
        "-b:v",
        format!("{}k", defaults.video_bitrate_kbps),
    );
    push_pair(&mut args, "-preset", "fast");
    push_pair(&mut args, "-pix_fmt", "yuv420p");
    push_pair(&mut args, "-c:a", "aac");
    push_pair(
        &mut args,
        "-b:a",
        format!("{}k", clamp_audio_bitrate_kbps(defaults.audio_bitrate_kbps)),
    );
    // Container (T972 mirror, keyed on the output extension here,
    // as in `build_concat_export_args`): MKV forces the matroska
    // muxer and takes no MP4-only faststart; any other output is
    // the MP4 case (inferred muxer + faststart).
    let is_mkv = output
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("mkv"));
    if is_mkv {
        push_pair(&mut args, "-f", "matroska");
    } else {
        push_pair(&mut args, "-movflags", "+faststart");
    }
    push(&mut args, output.as_os_str().to_os_string());
    args
}

/// Whether an `ffmpeg -filters` listing (`filters_output`, the
/// stdout of `<program> -hide_banner -filters`) contains BOTH
/// filter names the two-pass vidstab feature needs
/// (`vidstabdetect` and `vidstabtransform`).
///
/// Pure predicate for the Phase-1b runner's capability probe
/// (STABILIZATION-AUDIT §5 constraint 5): a caller probes once and
/// runs neither pass unless this returns `true` -- a build listing
/// only one of the pair cannot run the two-pass feature, so either
/// alone returns `false`. Delegates to editor-core's parser
/// (`editor_core::ffmpeg::parse_filter_names` + `has_filter`,
/// T1277, including the T1343 all-dot (`...`) flags arm) -- exact,
/// case-sensitive name matching, so a description merely mentioning
/// "vidstabdetect", case variants, and empty/garbage output all
/// return `false`. No parsing logic lives here.
pub fn filters_offer_vidstab(filters_output: &str) -> bool {
    let names = editor_core::ffmpeg::parse_filter_names(filters_output);
    editor_core::ffmpeg::has_filter(&names, "vidstabdetect")
        && editor_core::ffmpeg::has_filter(&names, "vidstabtransform")
}

/// Build the exact `-filter_complex` graph that concatenates `inputs`
/// inputs, each contributing one video stream (`[i:v]`) and one audio
/// stream (`[i:a]`), into the labelled outputs `[v]` / `[a]`:
///
/// ```text
/// [0:v][0:a][1:v][1:a]...[n-1:v][n-1:a]concat=n=N:v=1:a=1[v][a]
/// ```
///
/// e.g. `inputs == 2` yields
/// `"[0:v][0:a][1:v][1:a]concat=n=2:v=1:a=1[v][a]"`. A future caller
/// passes it as a single `-filter_complex` argv element and maps the
/// labels with `-map "[v]" -map "[a]"`.
///
/// Returns `None` for `inputs < 2`: concatenating zero inputs is
/// meaningless and a single input needs no `concat` filter at all (the
/// caller should map that input's streams directly instead). This is a
/// pure string builder -- it does not check that the inputs actually
/// carry audio+video streams of matching dimensions/format/sample-rate,
/// which ffmpeg's `concat` filter requires; that validation belongs to
/// the future compositing caller that knows the inputs.
pub fn concat_filter_complex(inputs: usize) -> Option<String> {
    if inputs < 2 {
        return None;
    }
    let mut graph = String::new();
    for index in 0..inputs {
        graph.push_str(&format!("[{index}:v][{index}:a]"));
    }
    graph.push_str(&format!("concat=n={inputs}:v=1:a=1[v][a]"));
    Some(graph)
}

/// Build the exact `-filter_complex` graph that mixes `inputs` audio
/// inputs (`[0:a]`, `[1:a]`, ...) into the labelled output `[a]`:
///
/// - `inputs == 0` -> `None` (there is nothing to mix).
/// - `inputs == 1` -> `Some("[0:a]anull[a]")`: a passthrough `anull`
///   graph, so a caller can use one uniform
///   `-filter_complex <graph> -map "[a]"` shape for every non-empty
///   input list instead of special-casing the single-input map.
/// - `inputs >= 2` ->
///   `"[0:a][1:a]...[n-1:a]amix=inputs=N:duration=longest[a]"`, e.g.
///   `inputs == 2` yields
///   `"[0:a][1:a]amix=inputs=2:duration=longest[a]"` (`duration=longest`:
///   the mix runs until the longest input ends).
///
/// Pure string builder: stream/layout/sample-rate agreement between the
/// inputs is ffmpeg `amix`'s concern at run time, not checked here.
pub fn audio_mixdown_filter_complex(inputs: usize) -> Option<String> {
    match inputs {
        0 => None,
        1 => Some("[0:a]anull[a]".to_string()),
        _ => {
            let mut graph = String::new();
            for index in 0..inputs {
                graph.push_str(&format!("[{index}:a]"));
            }
            graph.push_str(&format!("amix=inputs={inputs}:duration=longest[a]"));
            Some(graph)
        }
    }
}

/// Build the ffmpeg argv (without the program name) that mixes every
/// path in `inputs` down to one WAV at `output` with
/// [`audio_mixdown_filter_complex`].
///
/// Exact shape for two inputs `a.wav` / `b.wav` and output `out.wav`:
///
/// ```text
/// -y -protocol_whitelist file -i a.wav
///    -protocol_whitelist file -i b.wav
///    -filter_complex [0:a][1:a]amix=inputs=2:duration=longest[a]
///    -map [a] -c:a pcm_s16le -f wav out.wav
/// ```
///
/// Notes:
/// - `-protocol_whitelist file` (T850 pattern) precedes *every* `-i`:
///   input options are per-input in ffmpeg, so one whitelist before the
///   first `-i` would not cover later inputs. The value is `file` only
///   (not `file,pipe` as in [`build_ffmpeg_args`]): these inputs are
///   regular files and no stdin pipe carries media here, so the tighter
///   whitelist is correct.
/// - `-f wav` is explicit before the output, so the muxer is `wav`
///   regardless of the output path's extension; `-c:a pcm_s16le` is the
///   uncompressed 16-bit PCM codec for the mixdown WAV.
/// - Paths are copied verbatim as single `OsString` argv elements (no
///   shell, no quoting), and `output` is the last element.
/// - `inputs.is_empty()` returns an **empty** `Vec`: the filter graph
///   is `None` for zero inputs (see [`audio_mixdown_filter_complex`]),
///   and this infallible signature has no error channel, so the empty
///   argv is the documented "nothing to run" sentinel -- a future
///   caller must check `is_empty()` and must not spawn it. A single
///   input is still a valid (passthrough) mixdown via `anull`.
///
/// Pure: no filesystem, process, or environment access, and nothing in
/// this change spawns it. Future wiring (integrator note): spawn via
/// [`ffmpeg_program`] + [`assembled_command`], verify the result with
/// [`check_output_file`], then feed the mixdown WAV to
/// [`build_ffmpeg_args`] as its `wav_path`; the editor-core context
/// equivalent of these builders is future work alongside that wiring.
pub fn build_mixdown_args(inputs: &[PathBuf], output: &Path) -> Vec<OsString> {
    let Some(filter) = audio_mixdown_filter_complex(inputs.len()) else {
        return Vec::new();
    };
    let mut args: Vec<OsString> = Vec::new();
    // Overwrite prompt safety, mirroring `build_ffmpeg_args`.
    push(&mut args, "-y");
    for input in inputs {
        // T850/F1: repeated before each `-i` (per-input options), file
        // inputs only.
        push_pair(&mut args, "-protocol_whitelist", "file");
        push_pair(&mut args, "-i", input.as_os_str().to_os_string());
    }
    push_pair(&mut args, "-filter_complex", filter);
    push_pair(&mut args, "-map", "[a]");
    push_pair(&mut args, "-c:a", "pcm_s16le");
    push_pair(&mut args, "-f", "wav");
    push(&mut args, output.as_os_str().to_os_string());
    args
}

/// Which timeline track an [`ExportClipSpec`] belongs to (T2576,
/// generalized to any overlay-track count in T2596):
/// a multi-track overlay export carries base specs first and
/// overlay specs after them in the one video vec, in fold order
/// (base, then the track stored just above the base, then the
/// next track up, ... first-stored last; see
/// [`export_specs_from_project_gapfilled`]). The extractor's
/// 4-tuple shape is unchanged. `serde`-less like
/// [`ExportClipSpec`] itself: specs are a pure in-memory builder
/// carrier, never deserialized, so the enum needs no wire form.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ClipRole {
    /// Bottom / first-rendered track: butt-joined (with black gap
    /// segments where the extractor filled gaps) into the base
    /// stream. The default -- every spec built before overlay
    /// compositing existed is a base spec.
    #[default]
    Base,
    /// An upper track composited over the finished base stream
    /// (and over every overlay folded before it): each overlay
    /// spec renders only inside its `enable='between(t,s,e)'`
    /// window (see [`build_concat_export_args`]); overlay gaps
    /// are absent specs, never black segments.
    Overlay,
}

/// One source clip for a cuts-only concat export (P0 pure-builder input).
///
/// Field mapping to `COMPOSITING-DESIGN.md` §7.1 `CompositeClipSpec`:
/// `in_sec` ~ `source_in_sec`, `out_sec` ~ `source_out_sec` (exclusive)
/// and `timeline_start` ~ `timeline_start_sec`. The design text names no
/// `ExportClipSpec` of its own; these field names are this native
/// builder's spec, the one [`build_concat_export_args`] takes.
///
/// `width`/`height` are this clip's dimensions. The first clip's
/// dimensions are the scale target for every input in
/// [`build_concat_export_args`]; later clips' dimensions are validated
/// but do not change the target. `timeline_start` is validated (finite,
/// non-negative) but does not place the clip: P0 concatenates in slice
/// order, back-to-back, so a caller modelling a gap must supply whatever
/// fills it as its own clip (the design's colour-run idea; the gap-fill
/// extractor [`export_specs_from_project_gapfilled`] supplies black
/// gap segments in exactly this shape -- see
/// [`export_spec_is_black_gap`]).
#[derive(Debug, Clone, PartialEq)]
pub struct ExportClipSpec {
    /// Source media path, copied verbatim as one `-i` argv element.
    pub source: PathBuf,
    /// Source trim start in seconds (finite, `>= 0`).
    pub in_sec: f64,
    /// Source trim end in seconds (exclusive; finite and `> in_sec`).
    pub out_sec: f64,
    /// Timeline placement in seconds (finite, `>= 0`); validated only --
    /// see the struct docs.
    pub timeline_start: f64,
    /// Clip frame width in pixels (must be positive).
    pub width: u32,
    /// Clip frame height in pixels (must be positive).
    pub height: u32,
    /// Playback rate for this segment (source seconds per timeline
    /// second; finite and `> 0`, default `1.0` at construction sites).
    /// `1.0` is byte-identical legacy behaviour in
    /// [`build_concat_export_args`] (no speed chain emitted); any
    /// other rate adds `setpts=PTS/<speed>,fps=<fps>` to the
    /// per-input chain. The project extractor populates this from
    /// the web SpeedEngine semantics (T2433): constant-rate clips
    /// carry their sanitized `Clip.speed`, and speed-ramped clips
    /// are pre-segmented into constant-rate specs here.
    pub speed: f64,
    /// Project frame rate in fps (threaded from
    /// `ProjectSettings.frame_rate` by the extractor). Emitted as
    /// the `fps=` normalisation target only when `speed != 1.0`;
    /// ignored (and unvalidated) at `1.0`, so legacy specs stay
    /// byte-identical whatever value they carry there.
    pub fps: f64,
    /// Two-pass vidstab settings when this clip requests
    /// stabilization, else `None` (the unstabilized majority; the
    /// concat builders ignore this field entirely). Populated by
    /// the extractor from the inspector bridge's enabled subset
    /// (see
    /// `crate::inspector::stabilization_state_from_model_clip`):
    /// a disabled or absent `Clip.stabilization` value maps to
    /// `None`, never a reject. The stage `'stabilize'` runner
    /// consumes it: whole-source detect + transform into a temp
    /// intermediate, with this spec's `source` rewritten at the
    /// intermediate and `in_sec`/`out_sec`/`timeline_start`
    /// unchanged (frame alignment preserved).
    pub stabilization: Option<VidstabSettings>,
    /// Persisted per-clip colour grading (T2565), cloned verbatim
    /// from `Clip.color_grading` by the project extractor (every
    /// speed segment / range-trimmed spec of the clip carries the
    /// same value); `None` is the ungraded majority and the legacy
    /// shape. The concat/xfade builders render it per input after
    /// `scale=` -- white balance ([`white_balance_filter_segment`])
    /// then the grade chain
    /// (`crate::color::color_grade_filter_chain` over
    /// `color_grade_state_from_color_grading`) -- before the
    /// terminal queue LUT / burn-in segments. A present-but-neutral
    /// grading emits no filter segment (byte-identical argv).
    /// Sub-shapes the chain cannot express reject by name at
    /// extract and in [`validate_concat_export_clips`] (see
    /// `color_grading_unsupported_reason`); black gap segments
    /// always carry `None`.
    pub color_grading: Option<model::ClipColorGrading>,
    /// Persisted per-clip crop (T2593), cloned verbatim from
    /// `Clip.transform.crop` by the project extractor (every speed
    /// segment / range-trimmed / overlay spec of the clip carries
    /// the same value); `None` is the uncropped majority and the
    /// legacy shape. The concat/xfade and overlay builders render
    /// it per input BEFORE `scale=` -- the preview segment
    /// (`crate::preview::crop_filter_string` over
    /// `crate::crop::CropRect::from_model_crop`) -- so the cropped
    /// region scales to the canvas scale target. An absent or
    /// identity/full-frame crop emits no filter segment
    /// (byte-identical argv). Malformed stored values (non-finite
    /// or out-of-frame fractions) reject by name at extract and in
    /// `validate_concat_export_clips` (see
    /// `crop_malformed_reason`); black gap segments always carry
    /// `None`.
    pub crop: Option<model::Crop>,
    /// Persisted per-clip chroma key (T2616), resolved by the
    /// project extractor onto every speed segment / range-trimmed /
    /// overlay spec of the clip: the first `"chromaKey"` effect's
    /// synthesised settings when the clip carries such an effect
    /// (any enabled state -- web seed precedence, effect over
    /// typed), else its typed `Clip.chroma_key` -- and only while
    /// enabled: a disabled or absent key resolves to `None` (the
    /// unkeyed majority and the legacy shape; the inspector's
    /// disabled spelling is likewise `None`). The concat/xfade and
    /// overlay builders render it per input AFTER crop and BEFORE
    /// `scale=` ([`chroma_key_filter_segment`]), so the matte is
    /// keyed before the canvas scale resamples it. Malformed
    /// enabled values (non-finite or out-of-`0..=1` fields) reject
    /// by name at extract and in `validate_concat_export_clips`
    /// (see `chroma_key_malformed_reason`); black gap segments
    /// always carry `None`.
    pub chroma_key: Option<model::ChromaKeySettings>,
    /// Track role (T2576/T2596): [`ClipRole::Base`] for the bottom
    /// / first-rendered track's specs, [`ClipRole::Overlay`] for an
    /// upper track's. In a mixed vec every base spec precedes every
    /// overlay spec, with overlay specs in fold order (see
    /// [`ClipRole`]) -- [`build_concat_export_args`] rejects any
    /// other order by name. Black gap segments are always `Base`.
    pub role: ClipRole,
}

/// Whether `spec` is a black gap-fill segment (T2559, MIGRATION
/// 3.10.3 first slice): the sentinel representation for a timeline gap
/// on a single video track, emitted by
/// [`export_specs_from_project_gapfilled`] in place of the gap rejects
/// the base extractor makes. A gap segment is an [`ExportClipSpec`]
/// whose `source` is empty, `in_sec` is `0`, `out_sec` is the gap
/// duration, `timeline_start` is the gap's timeline position,
/// `width`/`height` are the canvas dimensions, `speed` is `1.0`,
/// `fps` is the project frame rate, `stabilization` is `None`,
/// `color_grading` is `None`, `crop` is `None`, `chroma_key` is
/// `None`, and `role` is
/// [`ClipRole::Base`]
/// (see [`black_gap_export_spec`]). The sentinel needs no field of its own on
/// [`ExportClipSpec`]; the
/// concat builders key on it: [`build_concat_export_args`] renders
/// the segment from an ffmpeg `color=c=black` filtergraph source
/// (no `-i` input), while [`build_xfade_export_args`] rejects it by
/// name when xfade joins are active. An empty `source` was a named
/// builder error before this slice, so no previously-valid argv
/// changes meaning.
pub fn export_spec_is_black_gap(spec: &ExportClipSpec) -> bool {
    spec.source.as_os_str().is_empty()
}

/// Build a black gap-fill segment (T2559; see
/// [`export_spec_is_black_gap`] for the sentinel contract):
/// `in_sec` 0, `out_sec` = `duration_sec`, `timeline_start` as given,
/// `speed` 1.0, `stabilization`/`color_grading`/`crop`/`chroma_key` `None`.
/// Pure constructor: nothing is
/// validated here -- [`build_concat_export_args`] rejects a malformed
/// gap segment (non-finite/non-positive duration or `fps`, non-`1.0`
/// speed, stabilization, colour grading or a crop requested) by name
/// before building argv.
pub fn black_gap_export_spec(
    duration_sec: f64,
    timeline_start: f64,
    width: u32,
    height: u32,
    fps: f64,
) -> ExportClipSpec {
    ExportClipSpec {
        source: PathBuf::new(),
        in_sec: 0.0,
        out_sec: duration_sec,
        timeline_start,
        width,
        height,
        speed: 1.0,
        fps,
        stabilization: None,
        color_grading: None,
        crop: None,
        chroma_key: None,
        role: ClipRole::Base,
    }
}

/// Build the exact video-only `-filter_complex` graph that concatenates
/// `inputs` video inputs into the labelled output `[v]`:
///
/// ```text
/// [0:v][1:v]...[n-1:v]concat=n=N:v=1:a=0[v]
/// ```
///
/// e.g. `inputs == 2` yields `"[0:v][1:v]concat=n=2:v=1:a=0[v]"`. This is
/// the video-only sibling of [`concat_filter_complex`], which requires an
/// `[i:a]` label per input: image and muted sources carry no audio, so
/// they cannot feed that graph, and P0 is video-only in any case (see
/// [`build_concat_export_args`]). The `a=0` is explicit, mirroring the
/// `v=1:a=1` spelling of [`concat_filter_complex`].
///
/// Returns `None` for `inputs < 2`: concatenating zero inputs is
/// meaningless and a single input needs no `concat` filter at all. Pure
/// string builder: stream/format/resolution agreement between inputs is
/// ffmpeg `concat`'s concern at run time (callers producing these inputs
/// from per-input filter chains, as [`build_concat_export_args`] does,
/// normalise them before the `concat` node).
pub fn concat_video_filter_complex(inputs: usize) -> Option<String> {
    if inputs < 2 {
        return None;
    }
    let mut graph = String::new();
    for index in 0..inputs {
        graph.push_str(&format!("[{index}:v]"));
    }
    graph.push_str(&format!("concat=n={inputs}:v=1:a=0[v]"));
    Some(graph)
}

/// Shortest-decimal seconds for a `trim=start=...:end=...` value: integers
/// bare (`2`), other values in shortest round-trip form (`2.5`), reusing
/// [`format_frame_rate`]'s formatting rule.
fn format_concat_sec(sec: f64) -> String {
    format_frame_rate(sec)
}

/// One two-stream ffmpeg `xfade` join (T2024): the transition at the cut
/// between a left stream and a right stream, as consumed by
/// [`xfade_join_filter`].
///
/// Unlike `crate::transitions::XfadeStep` (whose `kind` is a
/// `TransitionKind` enum resolved to an ffmpeg name by
/// `crate::transitions::xfade_transition_name`), `transition` here is
/// the already-resolved ffmpeg `xfade` name; [`xfade_join_filter`]
/// validates it against the same allowlist (see
/// `XFADE_JOIN_TRANSITIONS`).
///
/// This spec deliberately carries NO per-kind `params` (T2557):
/// ffmpeg `xfade` takes only `transition` / `duration` / `offset`
/// (plus `expr` for `custom`), so a segmented param such as
/// `params.direction` can never be passed through. The project
/// extractor resolves it upstream instead -- `wipe`/`slide`
/// directions map to the directional ffmpeg names (`wipeleft` /
/// `wiperight` / `wipeup` / `wipedown`, `slideleft` / `slideright`
/// / `slideup` / `slidedown`), params at their web defaults keep
/// the kind-only name, and every other deviating segmented param
/// rejects by name at stage `'extract'` (see
/// `validate_track_xfade_transitions`). Direct callers holding an
/// already-resolved directional name may use it here verbatim.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct XfadeJoin {
    /// Cumulative timeline position, in seconds, of the cut this
    /// transition sits on within the joined stream (finite, `>= 0`;
    /// `-0.0` is a valid zero). This is the cut itself, NOT the
    /// `xfade` offset: the offset emitted by [`xfade_join_filter`] is
    /// the aligned window start derived from it (see
    /// [`Self::offset_sec`], T2413 follow-up) -- callers must not
    /// pre-shift it by half the duration, which is only the
    /// `Center` case.
    pub cut_sec: f64,
    /// Transition duration in seconds (finite, `> 0`). Emitted
    /// verbatim: there is no per-kind clamp here, because the ffmpeg
    /// name carries no [`crate::transitions::TransitionKind`] to clamp
    /// against -- an invalid duration is rejected instead.
    pub duration_sec: f64,
    /// Where the transition window sits on the cut (T2413): `Start`
    /// `[cut, cut + D]`, `Center` `[cut - D/2, cut + D/2]` (the
    /// default, [`crate::transitions::TransitionAlignment::Center`]),
    /// `End` `[cut - D, cut]`. Threaded from the cut's data type --
    /// [`crate::transitions::CutTransition::alignment`] or
    /// `model::Transition::alignment()` -- never re-derived from a
    /// caller-shifted offset. (The project extractor still rejects
    /// track transitions (T2462 Model B source-handle extension:
    /// pairs whose ffmpeg name resolves via
    /// `crate::transitions::xfade_transition_name`), and this field
    /// is what the extractor fills from `model::Transition::alignment()`.)
    pub alignment: crate::transitions::TransitionAlignment,
    /// ffmpeg `xfade` transition name (e.g. `"fade"`, `"wipeleft"`,
    /// `"wiperight"`); must be in `XFADE_JOIN_TRANSITIONS` or
    /// [`xfade_join_filter`] rejects it by name. For `wipe`/`slide`
    /// cuts this is where an edited `params.direction` lands (see
    /// the struct docs): the extractor stores the directional name
    /// here, never the raw kind or param value.
    pub transition: String,
}

impl XfadeJoin {
    /// A join at `cut_sec` with the aligned window start for
    /// `alignment` derived by [`Self::offset_sec`] -- the
    /// construction site for callers holding a cut time (e.g. from a
    /// [`crate::transitions::CutTransition`] or a
    /// `model::Transition` via its `alignment()` accessor) instead
    /// of a precomputed `xfade` offset. Nothing is validated or
    /// clamped here; [`xfade_join_filter`] rejects invalid values.
    pub fn at_cut(
        cut_sec: f64,
        duration_sec: f64,
        alignment: crate::transitions::TransitionAlignment,
        transition: impl Into<String>,
    ) -> Self {
        Self {
            cut_sec,
            duration_sec,
            alignment,
            transition: transition.into(),
        }
    }

    /// The `xfade` offset this join emits: the aligned window start
    /// for (`cut_sec`, `duration_sec`, `alignment`) -- Start:
    /// `cut`, Center: `cut - D/2`, End: `cut - D` -- via
    /// `crate::transitions::transition_window_at_cut(...).0`. Pure
    /// arithmetic with that helper's sanitising (a non-finite cut
    /// reads as `0`, a non-finite/non-positive duration as an empty
    /// window at the cut); [`xfade_join_filter`] validates `cut_sec`
    /// and `duration_sec` before deriving, so only a genuinely
    /// negative aligned start reaches its check.
    pub fn offset_sec(&self) -> f64 {
        crate::transitions::transition_window_at_cut(
            self.cut_sec,
            self.duration_sec,
            self.alignment,
        )
        .0
    }
}

/// ffmpeg `xfade` transition names accepted by [`xfade_join_filter`]:
/// the values of `crate::transitions::XFADE_TRANSITIONS` (the names
/// `crate::transitions::build_xfade_args` /
/// `crate::transitions::build_xfade_chain_filter` can emit), in the
/// same relative order, PLUS the six directional variants those
/// kind-only builders cannot emit (T2557): `wiperight`, `wipeup`,
/// `wipedown`, `slideright`, `slideup`, `slidedown`. The
/// `transitions.rs` table is kind-only (it never reads
/// `CutTransition::params`), so it maps `wipe`/`slide` at their web
/// default `direction: "left"` to `wipeleft`/`slideleft`; the
/// ffmpeg `xfade` documentation lists the remaining directional
/// names (`wiperight`/`wipeup`/`wipedown` and
/// `slideright`/`slideup`/`slidedown` alongside `wipeleft` /
/// `slideleft`) as `transition` values, which is what lets this
/// module resolve an edited `params.direction` instead of dropping
/// it. Model kind names that are not ffmpeg `xfade` names
/// (`"wipe"`, `"slide"`, `"crossfade"`, `"zoom"`, ...) and ffmpeg
/// names outside this list (`"glitch"`, ...) are deliberately NOT
/// accepted.
const XFADE_JOIN_TRANSITIONS: [&str; 16] = [
    "fade",
    "fadeblack",
    "fadewhite",
    "wipeleft",
    "wiperight",
    "wipeup",
    "wipedown",
    "slideleft",
    "slideright",
    "slideup",
    "slidedown",
    "zoomin",
    "circleopen",
    "radial",
    "pixelize",
    "dissolve",
];

/// The directional ffmpeg `xfade` name for a `wipe`/`slide`
/// `params.direction` value (T2557), or `None` when the
/// `(kind, key, value)` triple has no ffmpeg equivalent. Only
/// `direction` on `Wipe`/`Slide` maps: `left`/`right`/`up`/`down`
/// are the four wire values in
/// `crate::transitions::TRANSITION_DIRECTION_VALUES`, and ffmpeg
/// spells the suffixes `left`/`right`/`up`/`down` directly onto the
/// `wipe`/`slide` stems already present in
/// `crate::transitions::XFADE_TRANSITIONS` (`wipeleft`,
/// `slideleft`). Every other kind that takes a `direction`
/// (`push`, `whipPan`, `blinds`, ...) and every `orientation` /
/// `axis` / `corner` value returns `None` here -- `push` in
/// particular stays unmapped because no `xfade` name preserves the
/// web slide-vs-push distinction (see the `XFADE_TRANSITIONS`
/// docs), so its directions reject by name at extract rather than
/// silently rendering as a slide. Pure.
fn directional_xfade_transition_name(
    kind: crate::transitions::TransitionKind,
    key: &str,
    direction: &str,
) -> Option<&'static str> {
    if key != "direction" {
        return None;
    }
    match (kind, direction) {
        (crate::transitions::TransitionKind::Wipe, "left") => Some("wipeleft"),
        (crate::transitions::TransitionKind::Wipe, "right") => Some("wiperight"),
        (crate::transitions::TransitionKind::Wipe, "up") => Some("wipeup"),
        (crate::transitions::TransitionKind::Wipe, "down") => Some("wipedown"),
        (crate::transitions::TransitionKind::Slide, "left") => Some("slideleft"),
        (crate::transitions::TransitionKind::Slide, "right") => Some("slideright"),
        (crate::transitions::TransitionKind::Slide, "up") => Some("slideup"),
        (crate::transitions::TransitionKind::Slide, "down") => Some("slidedown"),
        _ => None,
    }
}

/// Normalise one stream label for [`xfade_join_filter`]: a single
/// surrounding `[...]` pair is stripped (so `"0:v"` and `"[0:v]"` are
/// equivalent), then the result must be non-empty and free of ffmpeg
/// filtergraph-structure characters.
fn xfade_join_label(name: &str, label: &str) -> Result<String, String> {
    let label = label
        .strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
        .unwrap_or(label);
    if label.is_empty()
        || label
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '[' | ']' | ';' | ','))
    {
        return Err(format!(
            "xfade_join_filter: {name} must be a non-empty label containing no \
             '[', ']', ';', ',' or whitespace, got {label:?}"
        ));
    }
    Ok(label.to_string())
}

/// Build the single-join ffmpeg `xfade` filter fragment (T2024) that
/// joins a left stream to a right stream, e.g. for
/// `left_label = "0:v"`, `right_label = "1:v"`, `out_label = "v"`:
///
/// `"[0:v][1:v]xfade=transition=fade:duration=1:offset=4.5[v]"`.
///
/// Labels may be passed bare (`"0:v"`) or bracketed (`"[0:v]"`); a
/// single surrounding `[...]` pair is stripped either way. Numbers go
/// through this module's existing seconds formatter
/// ([`format_concat_sec`], i.e. [`format_frame_rate`]: whole seconds
/// bare, other values in shortest round-trip form). This is the
/// two-stream sibling of
/// `crate::transitions::build_xfade_chain_filter` for a caller that
/// already holds an ffmpeg transition *name* rather than a
/// `TransitionKind`; chaining beyond two streams stays with the
/// caller (or that builder).
///
/// The emitted `offset=` is NOT caller-computed (T2413 follow-up):
/// it is the aligned window start for the cut,
/// `crate::transitions::transition_window_at_cut(join.cut_sec,
/// join.duration_sec, join.alignment).0` (see [`XfadeJoin::offset_sec`]) --
/// Start: `cut`, Center: `cut - D/2`, End: `cut - D`. A caller that
/// pre-centres the offset (`cut - D/2` for every alignment) would
/// misplace Start/End windows by half/whole durations; carrying
/// `cut_sec` + `alignment` on the spec makes that impossible here.
///
/// Pure: `join` is only read, and nothing is clamped. Validation
/// (every failure is an `Err` naming the offending field/value):
///
/// - `join.transition` not in `XFADE_JOIN_TRANSITIONS` -- the
///   `crate::transitions::XFADE_TRANSITIONS` values plus the six
///   directional `wipe`/`slide` variants, see that const's docs.
///   Rejected by name, never coerced to a substitute. Per-kind
///   `params` never reach this builder (see [`XfadeJoin`]): an
///   edited `wipe`/`slide` direction arrives already resolved to
///   its directional transition name, and unmappable params reject
///   earlier, at stage `'extract'`;
/// - `join.cut_sec` negative or non-finite (`-0.0` is a valid
///   zero);
/// - `join.duration_sec` non-finite or `<= 0.0`;
/// - the derived aligned offset negative or non-finite (a
///   Center/End window starting before the joined stream, e.g.
///   `cut_sec < duration_sec / 2` centred or `cut_sec <
///   duration_sec` end-aligned -- rejected by name, never clamped
///   to `0`);
/// - any label empty (after stripping one `[...]` pair) or
///   containing whitespace, `[`, `]`, `;` or `,`.
///
/// The caller owns the graph around the fragment: the two input
/// streams must already be padded/scaled to a common size/framerate
/// for `xfade`, and `out_label` is the label to consume downstream.
pub fn xfade_join_filter(
    join: &XfadeJoin,
    left_label: &str,
    right_label: &str,
    out_label: &str,
) -> Result<String, String> {
    if !XFADE_JOIN_TRANSITIONS.contains(&join.transition.as_str()) {
        return Err(format!(
            "xfade_join_filter: unsupported transition {:?}; allowed transitions are: {}",
            join.transition,
            XFADE_JOIN_TRANSITIONS.join(", ")
        ));
    }
    if !join.cut_sec.is_finite() || join.cut_sec < 0.0 {
        return Err(format!(
            "xfade_join_filter: cut_sec must be finite and >= 0, got {} \
             for transition {:?}",
            join.cut_sec, join.transition
        ));
    }
    if !join.duration_sec.is_finite() || join.duration_sec <= 0.0 {
        return Err(format!(
            "xfade_join_filter: duration_sec must be finite and > 0, got {} \
             for transition {:?}",
            join.duration_sec, join.transition
        ));
    }
    // Aligned window start (T2413): derived here from cut +
    // alignment, never a caller-precomputed (centred) offset.
    let offset_sec = join.offset_sec();
    if !offset_sec.is_finite() || offset_sec < 0.0 {
        return Err(format!(
            "xfade_join_filter: offset_sec (aligned window start for cut_sec {} \
             with alignment {:?}) must be finite and >= 0, got {} \
             for transition {:?}",
            join.cut_sec, join.alignment, offset_sec, join.transition
        ));
    }
    let left_label = xfade_join_label("left_label", left_label)?;
    let right_label = xfade_join_label("right_label", right_label)?;
    let out_label = xfade_join_label("out_label", out_label)?;
    Ok(format!(
        "[{left_label}][{right_label}]xfade=transition={}:duration={}:offset={}[{out_label}]",
        join.transition,
        format_concat_sec(join.duration_sec),
        format_concat_sec(offset_sec)
    ))
}

/// Whether any entry of `joins` is an `xfade` join (T2462): the pure
/// selection predicate the stage-'video' runners and the queue's
/// `execute_native` use to pick [`build_xfade_export_args`] over
/// [`build_concat_export_args`]. An empty slice and an all-`None`
/// slice are both inactive (byte-identical concat paths).
pub fn xfade_joins_active(joins: &[Option<XfadeJoin>]) -> bool {
    joins.iter().any(|join| join.is_some())
}

/// Format one white-balance `colorbalance` offset compactly (up to
/// 4 decimal places, trailing zeros and a bare dot trimmed, `-0`
/// normalised to `0`) -- the same rule as the grade builders' shared
/// formatter in `crate::color` (private there), duplicated here so
/// the white-balance and grade segments agree byte-for-byte on
/// shared values.
fn format_wb_gain_offset(value: f64) -> String {
    if value == 0.0 {
        return "0".to_string();
    }
    let mut text = format!("{value:.4}");
    while text.ends_with('0') {
        text.pop();
    }
    if text.ends_with('.') {
        text.pop();
    }
    if text == "-0" {
        text = "0".to_string();
    }
    text
}

/// Build the ffmpeg `colorbalance` segment for a persisted grading's
/// white balance (T2565), e.g.
/// `"colorbalance=rh=0.8631:gh=-0.25:bh=-0.8984"` for web offsets
/// `temperature = 100, tint = 100`. `None` at identity -- the panel
/// white balance sanitizes to exactly 6500 K / tint 0 (absent fields
/// and non-finite offsets read as neutral, per
/// [`crate::color::white_balance_from_color_grading`]).
///
/// Mapping: the kelvin/tint gains from
/// [`crate::color::kelvin_to_rgb_gains`] (green-normalised blackbody
/// gains) become the ffmpeg `colorbalance` HIGHLIGHTS offsets
/// `rh`/`gh`/`bh = gain - 1`, clamped to the filter's `-2..=2`
/// parameter range, formatted with [`format_wb_gain_offset`], and
/// omitted when the formatted offset is `0` -- the same gain mapping
/// `crate::color::wheels_filter_chain` uses for wheel gain. This is
/// an approximation, documented rather than hidden: `colorbalance`
/// parameters are additive tonal offsets, not multipliers, so the
/// segment moves full white by exactly `gain - 1` and other levels
/// only approximately (a multiplicative curve cannot express gains
/// above `1`). No other builder in this module carried white
/// balance before this slice.
pub fn white_balance_filter_segment(grading: &model::ClipColorGrading) -> Option<String> {
    let (kelvin, tint) = crate::color::white_balance_from_color_grading(grading);
    if kelvin == crate::color::WHITE_BALANCE_DEFAULT_KELVIN && tint == 0.0 {
        return None;
    }
    let (red_gain, green_gain, blue_gain) =
        crate::color::kelvin_to_rgb_gains(kelvin, tint as f32);
    let mut params: Vec<String> = Vec::new();
    for (name, gain) in [("rh", red_gain), ("gh", green_gain), ("bh", blue_gain)] {
        let offset = (f64::from(gain) - 1.0).clamp(-2.0, 2.0);
        let text = format_wb_gain_offset(offset);
        if text != "0" {
            params.push(format!("{name}={text}"));
        }
    }
    if params.is_empty() {
        None
    } else {
        Some(format!("colorbalance={}", params.join(":")))
    }
}

/// The per-input colour-grading filter segment for one spec (T2565):
/// white balance first, then the grade chain, joined with `,` -- the
/// preview composition order (WB -> grade; the queue-level LUT and
/// burn-in segments stay terminal, after the concat/xfade fold).
/// Empty when the grading is `None` or neutral on both halves, so
/// ungraded argv is byte-identical to before this slice. Pure.
fn color_grading_filter_segment(grading: &model::ClipColorGrading) -> Option<String> {
    let grade_state = crate::color::color_grade_state_from_color_grading(grading);
    let segments: Vec<String> = vec![
        white_balance_filter_segment(grading),
        crate::color::color_grade_filter_chain(&grade_state),
    ]
    .into_iter()
    .flatten()
    .collect();
    if segments.is_empty() {
        None
    } else {
        Some(segments.join(","))
    }
}

/// The first malformed field of a stored [`model::Crop`] (T2593), as
/// a short reason phrase, or `None` when the crop is well-formed.
///
/// A well-formed crop is a rect in normalised frame fractions:
/// `x`/`y` finite and within `0..=1`, `width`/`height` finite and
/// within `(0, 1]`, with `x + width` and `y + height` within `1`
/// (a `1e-6` tolerance absorbs the f32/f64 storage round-trip of a
/// rect written at the frame edge). Anything else is rejected by
/// name at extract and in `validate_concat_export_clips` rather
/// than silently sanitised away:
/// `CropRect::from_model_crop` maps non-finite `x`/`y` to `0.0` and
/// non-finite `width`/`height` to `1.0` (full frame) and clamps
/// out-of-range edges, so rendering an unvalidated crop through
/// it could drop or move the crop without a trace. Crops passing
/// this check still render through that same conversion (and
/// `crate::preview::crop_filter_string`'s sanitising), exactly as
/// the preview renders them. Pure.
fn crop_malformed_reason(crop: &model::Crop) -> Option<&'static str> {
    if !crop.x.is_finite() || !(0.0..=1.0).contains(&crop.x) {
        return Some("x must be finite and within 0..=1");
    }
    if !crop.y.is_finite() || !(0.0..=1.0).contains(&crop.y) {
        return Some("y must be finite and within 0..=1");
    }
    if !crop.width.is_finite() || crop.width <= 0.0 || crop.width > 1.0 {
        return Some("width must be finite and within (0, 1]");
    }
    if !crop.height.is_finite() || crop.height <= 0.0 || crop.height > 1.0 {
        return Some("height must be finite and within (0, 1]");
    }
    if crop.x + crop.width > 1.0 + 1e-6 {
        return Some("x + width must be <= 1");
    }
    if crop.y + crop.height > 1.0 + 1e-6 {
        return Some("y + height must be <= 1");
    }
    None
}

/// The per-input crop filter segment for one spec (T2593): the
/// preview's [`crate::preview::crop_filter_string`] over
/// `CropRect::from_model_crop`, spliced BEFORE `scale=` by the
/// per-input chain builders. In edge spelling the segment is
/// `crop=iw*(1-l-r):ih*(1-t-b):iw*l:ih*t` for the sanitised rect
/// edges -- algebraically `crop=iw*width:ih*height:iw*x:ih*y` of
/// the stored model crop -- exactly the segment the preview grab
/// and decode pump put before their `scale=`. `None` (absent crop,
/// or one sanitising to the identity/full frame) splices nothing,
/// so uncropped argv stays byte-identical. Assumes the crop
/// already passed [`crop_malformed_reason`] (via
/// `validate_concat_export_clips` or the extractor). Pure.
fn crop_filter_segment(crop: Option<&model::Crop>) -> Option<String> {
    let crop = crop?;
    let rect = crate::crop::CropRect::from_model_crop(crop);
    crate::preview::crop_filter_string(Some(&rect))
}

/// Format one chroma-key unit parameter compactly (up to 6 decimal
/// places, trailing zeros and a bare dot trimmed, `-0` normalised
/// to `0`): the `format_wb_gain_offset` rule at the precision the
/// `similarity` floor (`1e-05`) needs, and enough to absorb the
/// f32-storage / endpoint-subtraction artefacts of the mapped
/// values (`0.3000000119`, `0.3 - 0.1 = 0.19999999999999998`) into
/// their short decimals cleanly. Pure.
fn format_chroma_param(value: f64) -> String {
    if value == 0.0 {
        return "0".to_string();
    }
    let mut text = format!("{value:.6}");
    while text.ends_with('0') {
        text.pop();
    }
    if text.ends_with('.') {
        text.pop();
    }
    if text == "-0" {
        text = "0".to_string();
    }
    text
}

/// The first malformed field of a stored [`model::ChromaKeySettings`]
/// (T2616), as a short reason phrase, or `None` when the settings
/// are well-formed -- including whenever the key is disabled: a
/// disabled record (the web clip may carry one verbatim) emits no
/// segment and never rejects, whatever values it holds.
///
/// A well-formed enabled key has every renderable field finite and
/// within `0..=1` (key-colour channels `r`/`g`/`b`, `tolerance`,
/// `edge_softness`, `spill_suppression` -- the web slider/engine
/// domain, clamped by the web setters and the inspector sanitize).
/// Anything else rejects by name at extract and in
/// [`validate_concat_export_clips`] rather than being clamped away
/// (the `crop_malformed_reason` precedent: rendering a malformed
/// stored value through a sanitising conversion could drop or move
/// the key without a trace). Pure.
fn chroma_key_malformed_reason(
    settings: &model::ChromaKeySettings,
) -> Option<&'static str> {
    if !settings.enabled {
        return None;
    }
    let unit = |value: f64| value.is_finite() && (0.0..=1.0).contains(&value);
    if !unit(settings.key_color.r) {
        return Some("key_color.r must be finite and within 0..=1");
    }
    if !unit(settings.key_color.g) {
        return Some("key_color.g must be finite and within 0..=1");
    }
    if !unit(settings.key_color.b) {
        return Some("key_color.b must be finite and within 0..=1");
    }
    if !unit(settings.tolerance) {
        return Some("tolerance must be finite and within 0..=1");
    }
    if !unit(settings.edge_softness) {
        return Some("edge_softness must be finite and within 0..=1");
    }
    if !unit(settings.spill_suppression) {
        return Some("spill_suppression must be finite and within 0..=1");
    }
    None
}

/// The per-input chroma-key filter segment for one spec (T2616):
/// `colorkey=0xRRGGBB:similarity=<sim>:blend=<blend>` plus
/// `,despill=type=<green|blue>:mix=<spill>` when
/// `spill_suppression > 0`, spliced by the per-input chain builders
/// AFTER crop and BEFORE `scale=` (keying at post-crop source
/// resolution; the canvas scale must not resample the matte).
/// `None` when the settings are disabled or carry a non-finite
/// field (defensive: validated builder/extractor paths reject
/// malformed enabled settings by name first -- see
/// `chroma_key_malformed_reason` -- and finite fields are clamped
/// into `0..=1` here exactly as `crop_filter_segment`'s conversion
/// sanitises its input), so absent/disabled keys splice nothing
/// and argv stays byte-identical. `pub(crate)` so the preview
/// grab/pump can reuse this one spelling instead of carrying a
/// second copy (preview.rs T2617 carries a preliminary copy today;
/// migrating it onto this segment is the integrator's hunk).
///
/// Mapping math (web `video-effects-engine.ts` CPU chroma path,
/// `applyChromaKey`): with RGB distance in `0..=255` space,
/// `tolDist = tolerance * 441.67` and `softDist =
/// edgeSoftness * 441.67` (441.67 = the maximum RGB distance
/// `sqrt(3) * 255`), alpha is `smoothstep(tolDist - softDist,
/// tolDist + softDist, dist)` -- a ramp centred on the tolerance
/// with a half-width of the softness. Normalised by that maximum
/// distance the ramp endpoints are exactly
/// `tolerance - edge_softness` .. `tolerance + edge_softness` in
/// `0..=1` units. FFmpeg `colorkey` (bundled build, probed via
/// `-h filter=colorkey`: `similarity` `1e-05..=1`, `blend`
/// `0..=1`, both normalised the same way) is instead a ONE-SIDED
/// linear ramp: alpha 0 below `similarity`, rising linearly to 1
/// at `similarity + blend` (probed: a pixel at normalised distance
/// ~0.251 with `similarity=0.3:blend=0.1` keys to alpha 0, a pixel
/// at ~0.353 to alpha 135/255 ~= (0.353 - 0.3) / 0.1). Matching the
/// web ramp's endpoints therefore maps
/// `similarity = max(tolerance - edge_softness, 0)` (floored at
/// ffmpeg's `1e-05` minimum, since `similarity=0` is out of range
/// and rejected by ffmpeg) and `blend = min(tolerance +
/// edge_softness, 1) - similarity-start`, clamped to `0..=1`.
/// Residual divergence, documented: ffmpeg's ramp is linear where
/// the web CPU path is smoothstep, and the separate web
/// `chroma-key-engine.ts` scales softness by `0.5` absolute instead
/// of `441.67` -- this mapping follows the video-effects engine.
///
/// Spill: the web path subtracts `excess * amount * (1 - alpha)`
/// from the key's dominant channel on edge pixels only
/// (`0 < alpha < 1`). The bundled ffmpeg `despill` (probed via
/// `-h filter=despill`: `type` green/blue only, `mix` `0..=1`
/// default `0.5`, `expand` `0..=1` default `0`) has no red type
/// and no alpha gating, but its `mix` is the strength analogue of
/// the web amount, so `mix = spill_suppression` verbatim and
/// `expand` stays at its default; `type` is `blue` when the key's
/// blue channel dominates green, else `green` (a red-dominant key
/// falls back to `green`, as in the preview copy). Key-colour
/// channels map `0..=1` -> `0xRRGGBB` bytes by rounding
/// (`round(channel * 255)`, uppercase hex). Pure.
pub(crate) fn chroma_key_filter_segment(
    settings: &model::ChromaKeySettings,
) -> Option<String> {
    if !settings.enabled {
        return None;
    }
    let unit = |value: f64| -> Option<f64> {
        if !value.is_finite() {
            return None;
        }
        let clamped = value.clamp(0.0, 1.0);
        Some(if clamped == 0.0 { 0.0 } else { clamped })
    };
    let r = unit(settings.key_color.r)?;
    let g = unit(settings.key_color.g)?;
    let b = unit(settings.key_color.b)?;
    let tolerance = unit(settings.tolerance)?;
    let edge_softness = unit(settings.edge_softness)?;
    let spill = unit(settings.spill_suppression)?;
    let hex = format!(
        "0x{:02X}{:02X}{:02X}",
        (r * 255.0).round() as u32,
        (g * 255.0).round() as u32,
        (b * 255.0).round() as u32
    );
    let start = (tolerance - edge_softness).max(0.0);
    let end = (tolerance + edge_softness).min(1.0);
    let similarity = start.max(1e-5);
    let blend = (end - start).clamp(0.0, 1.0);
    let mut segment = format!(
        "colorkey={hex}:similarity={}:blend={}",
        format_chroma_param(similarity),
        format_chroma_param(blend)
    );
    if spill > 0.0 {
        let spill_type = if b > g { "blue" } else { "green" };
        segment.push_str(&format!(
            ",despill=type={spill_type}:mix={}",
            format_chroma_param(spill)
        ));
    }
    Some(segment)
}

/// The first colour-grading sub-shape the export filter chain cannot
/// express, by short field name (T2565), or `None` when the whole
/// grading renders through white balance + the grade chain.
/// Rejected (no builder/conversion path exists for them, so
/// accepting them would silently drop the look):
///
/// - `lut` / `input_lut`: persisted JSON LUT tables (the queue-level
///   `.cube` LUT segment is a separate, project-level input);
/// - `tone`: Lumetri basic-correction values;
/// - `vignette`: a vignette with non-zero `amount` (amount exactly
///   `0` is off regardless of shape);
/// - `hue_curves`: any hue-curve point off the flat neutral line
///   `y == 0.5`.
///
/// Everything else renders via the documented
/// `color_grade_state_from_color_grading` conversion (wheels, HSL
/// sector means, master curves) -- those panel-state approximations
/// are the conversion's defined semantics in `crate::color`, not
/// silent drops introduced here. Unknown `extra` keys and the
/// `pipeline_version` tag carry no renderable native semantics and
/// do not reject on their own (a non-flat hue curve rejects at any
/// pipeline version). Pure.
fn color_grading_unsupported_reason(grading: &model::ClipColorGrading) -> Option<&'static str> {
    if grading
        .lut
        .as_ref()
        .is_some_and(|lut| !lut.is_null())
    {
        return Some("lut");
    }
    if grading
        .input_lut
        .as_ref()
        .is_some_and(|lut| !lut.is_null())
    {
        return Some("input_lut");
    }
    if let Some(tone) = &grading.tone {
        if tone.exposure != 0.0
            || tone.contrast != 0.0
            || tone.highlights != 0.0
            || tone.shadows != 0.0
            || tone.whites != 0.0
            || tone.blacks != 0.0
        {
            return Some("tone");
        }
    }
    if grading
        .vignette
        .as_ref()
        .is_some_and(|vignette| vignette.amount != 0.0)
    {
        return Some("vignette");
    }
    if let Some(hue_curves) = &grading.hue_curves {
        let curves = [
            &hue_curves.hue_vs_sat,
            &hue_curves.hue_vs_hue,
            &hue_curves.hue_vs_luma,
            &hue_curves.luma_vs_sat,
        ];
        if curves
            .iter()
            .any(|curve| curve.iter().any(|point| point.y != 0.5))
        {
            return Some("hue_curves");
        }
    }
    None
}

/// Validate concat/xfade builder clip specs (shared by
/// [`build_concat_export_args`] and [`build_xfade_export_args`]):
/// every named rejection the concat builder has always made, with
/// `fps` additionally required when `require_fps` (the xfade
/// builder emits an `fps=` normalisation per input whenever any
/// join is present, at `speed == 1.0` too). The legacy error strings
/// are preserved verbatim on the `require_fps == false` path.
fn validate_concat_export_clips(
    clips: &[ExportClipSpec],
    require_fps: bool,
) -> Result<(), String> {
    for (index, clip) in clips.iter().enumerate() {
        if export_spec_is_black_gap(clip) {
            // Black gap segment (T2559): the empty source is the
            // sentinel, not a missing path -- but only in the exact
            // gap shape `black_gap_export_spec` builds. The xfade
            // builder pre-rejects gaps when joins are active; this
            // `require_fps` arm keeps the legacy named reject as a
            // belt-and-braces guard on that path.
            if require_fps {
                return Err(format!("clips[{index}].source must not be empty"));
            }
            // T2576: a black segment only makes sense inside the
            // base concat; an overlay gap is an absent spec (the
            // overlay chain's enable window shows the base through).
            if clip.role == ClipRole::Overlay {
                return Err(format!(
                    "clips[{index}] is a black gap segment (empty source) but its \
                     role is overlay: black gap segments only exist on the base \
                     track (overlay gaps are represented by absent specs)"
                ));
            }
            if clip.in_sec != 0.0 {
                return Err(format!(
                    "clips[{index}] is a black gap segment (empty source) but \
                     in_sec {} is not 0: gap segments must start at source 0",
                    clip.in_sec
                ));
            }
            if clip.speed != 1.0 {
                return Err(format!(
                    "clips[{index}] is a black gap segment (empty source) but \
                     speed {} is not 1: gap segments have no source to rescale",
                    clip.speed
                ));
            }
            if clip.stabilization.is_some() {
                return Err(format!(
                    "clips[{index}] is a black gap segment (empty source) but \
                     stabilization is requested: there is no source to stabilize"
                ));
            }
            if clip.color_grading.is_some() {
                return Err(format!(
                    "clips[{index}] is a black gap segment (empty source) but \
                     color_grading is requested: there is no source to grade"
                ));
            }
            if clip.crop.is_some() {
                return Err(format!(
                    "clips[{index}] is a black gap segment (empty source) but \
                     crop is requested: there is no source to crop"
                ));
            }
            if clip.chroma_key.is_some() {
                return Err(format!(
                    "clips[{index}] is a black gap segment (empty source) but \
                     chroma_key is requested: there is no source to key"
                ));
            }
            if !clip.fps.is_finite() || clip.fps <= 0.0 {
                return Err(format!(
                    "clips[{index}].fps must be finite and > 0 for a black gap \
                     segment (got {})",
                    clip.fps
                ));
            }
        }
        for (field, value) in [
            ("in_sec", clip.in_sec),
            ("out_sec", clip.out_sec),
            ("timeline_start", clip.timeline_start),
        ] {
            if !value.is_finite() || value < 0.0 {
                return Err(format!(
                    "clips[{index}].{field} must be finite and non-negative (got {value})"
                ));
            }
        }
        if clip.out_sec <= clip.in_sec {
            return Err(format!(
                "clips[{index}].out_sec ({}) must be greater than clips[{index}].in_sec ({})",
                format_concat_sec(clip.out_sec),
                format_concat_sec(clip.in_sec)
            ));
        }
        if clip.width == 0 {
            return Err(format!("clips[{index}].width must be positive"));
        }
        if clip.height == 0 {
            return Err(format!("clips[{index}].height must be positive"));
        }
        // Speed (T2433): finite and positive always (a zero/negative/
        // non-finite rate cannot be rendered); `fps` is validated
        // only when it will actually be emitted (`speed != 1.0`, or
        // xfade normalization), so a legacy `1.0` spec carrying any
        // fps value stays valid on the concat path.
        if !clip.speed.is_finite() || clip.speed <= 0.0 {
            return Err(format!(
                "clips[{index}].speed must be finite and > 0 (got {})",
                clip.speed
            ));
        }
        // Overlay inputs always emit `fps=` (the overlay chain
        // normalizes to the project rate at `speed == 1.0` too, like
        // the xfade path), so their `fps` validates unconditionally.
        if (require_fps || clip.speed != 1.0 || clip.role == ClipRole::Overlay)
            && (!clip.fps.is_finite() || clip.fps <= 0.0)
        {
            return Err(format!(
                "clips[{index}].fps must be finite and > 0 when {} (got {})",
                if require_fps {
                    "xfade fps/format normalization is required"
                } else if clip.role == ClipRole::Overlay {
                    "overlay fps/format normalization is required"
                } else {
                    "speed != 1"
                },
                clip.fps
            ));
        }
        // Colour grading (T2565): rendered per input by the shared
        // chain builder; only the sub-shapes with no filter-chain
        // mapping reject here (the extractor names the same shapes
        // at stage 'extract'). A neutral grading emits no segment.
        if let Some(grading) = &clip.color_grading {
            if let Some(field) = color_grading_unsupported_reason(grading) {
                return Err(format!(
                    "clips[{index}].color_grading.{field} is not supported yet \
                     (the export filter chain cannot express it)"
                ));
            }
        }
        // Crop (T2593): rendered per input before `scale=`; a
        // malformed stored crop rejects here (the extractor names
        // the same shapes at stage 'extract') rather than being
        // sanitised away by the preview conversion. An absent or
        // identity/full-frame crop emits no segment.
        if let Some(crop) = &clip.crop {
            if let Some(reason) = crop_malformed_reason(crop) {
                return Err(format!(
                    "clips[{index}].crop: {reason} \
                     (got x={}, y={}, width={}, height={})",
                    crop.x, crop.y, crop.width, crop.height
                ));
            }
        }
        // Chroma key (T2616): rendered per input after crop, before
        // `scale=`; a malformed enabled key rejects here (the
        // extractor names the same shapes at stage 'extract')
        // rather than being sanitised away by the segment builder.
        // A disabled key emits no segment and never rejects. An
        // absent key emits no segment.
        if let Some(settings) = &clip.chroma_key {
            if let Some(reason) = chroma_key_malformed_reason(settings) {
                return Err(format!(
                    "clips[{index}].chroma_key: {reason} \
                     (got key_color=({}, {}, {}), tolerance={}, \
                     edge_softness={}, spill_suppression={})",
                    settings.key_color.r,
                    settings.key_color.g,
                    settings.key_color.b,
                    settings.tolerance,
                    settings.edge_softness,
                    settings.spill_suppression
                ));
            }
        }
    }
    Ok(())
}

/// One per-input filter chain for the concat/xfade builders (T2462
/// extraction of the chain `build_concat_export_args` used to inline,
/// so both builders emit byte-identical per-input segments):
/// `[i:v]trim=start=<in>:end=<out>,setpts=PTS-STARTPTS[,setpts=PTS/<speed>,fps=<fps>][,<crop segment>][,<chroma segment>],scale=<W>:<H>:flags=lanczos[,<grading chain>][<label>]`,
/// where `i` is the ffmpeg input index (T2559: counted over file
/// inputs only, so black gap segments -- which have no `-i` -- do not
/// shift later inputs; with no gaps it equals the spec index).
/// When `xfade_normalize` is set (any join present in
/// [`build_xfade_export_args`]), `,fps=<fps>,format=yuv420p` is
/// appended after the `scale=` so every input handed to `xfade`
/// shares frame rate and pixel format (`xfade` requires both).
/// The spec's colour grading (T2565, see
/// [`ExportClipSpec::color_grading`]) is spliced after that
/// normalisation -- white balance then grade chain, via
/// `color_grading_filter_segment` -- so in the xfade builder the
/// graded per-input labels still feed the joins exactly as the
/// speed segments do; a `None`/neutral grading splices nothing.
/// The spec's crop (T2593, see [`ExportClipSpec::crop`]) splices
/// BEFORE `scale=` (after the speed segment, via
/// `crop_filter_segment`), so the cropped region is what scales
/// to the canvas target; absent/identity crops splice nothing.
/// The spec's chroma key (T2616, see [`ExportClipSpec::chroma_key`])
/// splices immediately after crop and still BEFORE `scale=` (via
/// `chroma_key_filter_segment`), so the matte is keyed at source
/// resolution instead of being resampled by the canvas scale;
/// absent/disabled keys splice nothing.
/// Assumes the clip already passed [`validate_concat_export_clips`].
fn concat_export_clip_chain(
    input_index: usize,
    clip: &ExportClipSpec,
    target_width: u32,
    target_height: u32,
    label: &str,
    xfade_normalize: bool,
) -> String {
    // Speed chain (T2433): only when `speed != 1.0`, so `1.0`
    // argv stays byte-identical to the legacy goldens. The rate
    // rescale (`setpts=PTS/<r>`: `r > 1` compresses timestamps,
    // playing faster) comes first, then `fps=` normalises the
    // segment to the project frame rate for `concat` (which
    // requires one rate/size for all segments). Numbers use the
    // module's shortest-decimal formatter (integers bare).
    let speed_chain = if clip.speed == 1.0 {
        String::new()
    } else {
        format!(
            ",setpts=PTS/{},fps={}",
            format_concat_sec(clip.speed),
            format_concat_sec(clip.fps)
        )
    };
    let normalize_chain = if xfade_normalize {
        format!(
            ",fps={},format=yuv420p",
            format_concat_sec(clip.fps)
        )
    } else {
        String::new()
    };
    // Colour grading (T2565): white balance then grade chain, after
    // `scale=` and any xfade normalisation, before the `[label]`
    // the concat/xfade fold consumes. `None` (and neutral) splices
    // nothing, keeping legacy argv byte-identical.
    let grading_chain = match &clip.color_grading {
        Some(grading) => match color_grading_filter_segment(grading) {
            Some(segment) => format!(",{segment}"),
            None => String::new(),
        },
        None => String::new(),
    };
    // Crop (T2593): after the speed segment and BEFORE `scale=` --
    // the preview grab order -- so the cropped region scales to
    // the canvas target. Absent/identity crops splice nothing,
    // keeping legacy argv byte-identical.
    let crop_chain = match crop_filter_segment(clip.crop.as_ref()) {
        Some(segment) => format!(",{segment}"),
        None => String::new(),
    };
    // Chroma key (T2616): after crop and BEFORE `scale=`, so the
    // key runs at post-crop source resolution and the canvas scale
    // never resamples the matte edges. Absent/disabled keys splice
    // nothing, keeping legacy argv byte-identical.
    let chroma_chain = match &clip.chroma_key {
        Some(settings) => match chroma_key_filter_segment(settings) {
            Some(segment) => format!(",{segment}"),
            None => String::new(),
        },
        None => String::new(),
    };
    format!(
        "[{input_index}:v]trim=start={}:end={},setpts=PTS-STARTPTS{speed_chain}{crop_chain}{chroma_chain},scale={target_width}:{target_height}:flags=lanczos{normalize_chain}{grading_chain}[{label}]",
        format_concat_sec(clip.in_sec),
        format_concat_sec(clip.out_sec)
    )
}

/// One black gap segment for the concat builder (T2559):
/// `color=c=black:s=<W>x<H>:r=<fps>:d=<duration>[<label>]`, where
/// `W`/`H` are the scale target (the first spec's dimensions, as for
/// file inputs), `fps` is the gap spec's project frame rate, and
/// `duration` is `out_sec - in_sec` (a validated gap segment has
/// `in_sec == 0`, so this is its `out_sec`). A filtergraph
/// `color` source needs no `-i` input; [`export_args_with_filter_graph`]
/// skips gap specs when emitting inputs so the `[i:v]` refs of file
/// inputs stay aligned. Assumes the clip already passed
/// [`validate_concat_export_clips`].
fn black_gap_chain(
    clip: &ExportClipSpec,
    target_width: u32,
    target_height: u32,
    label: &str,
) -> String {
    format!(
        "color=c=black:s={target_width}x{target_height}:r={}:d={}[{label}]",
        format_concat_sec(clip.fps),
        format_concat_sec(clip.out_sec - clip.in_sec)
    )
}

/// One overlay-input filter chain for the overlay concat builder
/// (T2576): `[i:v]trim=start=<in>:end=<out>,setpts=PTS-STARTPTS[,setpts=PTS/<speed>,fps=<fps>][,<crop segment>][,<chroma segment>],scale=<W>:<H>:flags=lanczos,fps=<fps>[,<grading chain>],format=yuva420p,setpts=PTS+<timeline_start>/TB[<label>]` (the crop segment is T2593's and the chroma segment T2616's, both spliced before `scale=` exactly as in [`concat_export_clip_chain`]; the trailing `format=yuva420p` is what lets a keyed overlay's matte composite over the base).
/// Deliberately a sibling of [`concat_export_clip_chain`] rather
/// than a flag on it, so the legacy per-input bytes cannot move:
/// the speed segment is the shared chain's (same emission rule),
/// while `fps=` normalizes unconditionally (like the xfade path --
/// `overlay` syncs the two streams by timestamp and needs one rate)
/// and `format=yuva420p` runs LAST so ffmpeg's `overlay` always
/// receives an alpha-carrying format (opaque sources convert with
/// full alpha and replace the base inside their window; alpha
/// sources composite). The trailing `setpts=PTS+<start>/TB` shift
/// places the trimmed stream at its timeline position: the
/// `enable='between(t,s,e)'` gate alone cannot do that, because
/// `overlay` consumes its second input in timestamp order -- an
/// unshifted stream starting at 0 is already exhausted by main
/// time `s`. Assumes the clip already passed
/// [`validate_concat_export_clips`] (non-gap, valid `fps`).
fn overlay_export_clip_chain(
    input_index: usize,
    clip: &ExportClipSpec,
    target_width: u32,
    target_height: u32,
    label: &str,
) -> String {
    let speed_chain = if clip.speed == 1.0 {
        String::new()
    } else {
        format!(
            ",setpts=PTS/{},fps={}",
            format_concat_sec(clip.speed),
            format_concat_sec(clip.fps)
        )
    };
    let grading_chain = match &clip.color_grading {
        Some(grading) => match color_grading_filter_segment(grading) {
            Some(segment) => format!(",{segment}"),
            None => String::new(),
        },
        None => String::new(),
    };
    // Crop (T2593): same splice as the base chain -- after the
    // speed segment, before `scale=` -- so an overlay's cropped
    // region scales to the canvas target before compositing.
    let crop_chain = match crop_filter_segment(clip.crop.as_ref()) {
        Some(segment) => format!(",{segment}"),
        None => String::new(),
    };
    // Chroma key (T2616): same splice as the base chain -- after
    // crop, before `scale=` -- so an overlay's matte is keyed at
    // source resolution and survives (via the trailing
    // `format=yuva420p`) into the overlay composite. Absent/
    // disabled keys splice nothing.
    let chroma_chain = match &clip.chroma_key {
        Some(settings) => match chroma_key_filter_segment(settings) {
            Some(segment) => format!(",{segment}"),
            None => String::new(),
        },
        None => String::new(),
    };
    format!(
        "[{input_index}:v]trim=start={}:end={},setpts=PTS-STARTPTS{speed_chain}{crop_chain}{chroma_chain},scale={target_width}:{target_height}:flags=lanczos,fps={}{grading_chain},format=yuva420p,setpts=PTS+{}/TB[{label}]",
        format_concat_sec(clip.in_sec),
        format_concat_sec(clip.out_sec),
        format_concat_sec(clip.fps),
        format_concat_sec(clip.timeline_start),
    )
}

/// Timeline duration a spec occupies in the joined stream:
/// `(out_sec - in_sec) / speed` (source seconds at the segment's
/// constant rate). Assumes a validated spec.
fn spec_timeline_duration(clip: &ExportClipSpec) -> f64 {
    (clip.out_sec - clip.in_sec) / clip.speed
}

/// Shared argv tail for the concat/xfade export builders (T2462):
/// `-y`, one `-protocol_whitelist file` + `-i` pair per clip, the
/// single `-filter_complex` graph, `-map <map_label>`, the libx264
/// encode tail, the container pair, and `output` last. Factored out
/// of `build_concat_export_args` so the xfade builder's tail is
/// byte-identical by construction.
fn export_args_with_filter_graph(
    clips: &[ExportClipSpec],
    output: &Path,
    graph: &str,
    map_label: &str,
) -> Vec<OsString> {
    let mut args: Vec<OsString> = Vec::new();
    // Overwrite prompt safety, mirroring `build_ffmpeg_args`.
    push(&mut args, "-y");
    for clip in clips {
        // T2559: black gap segments are filtergraph `color` sources,
        // not inputs -- skipping them keeps the `[i:v]` input refs in
        // the graph (counted over file inputs only) aligned. The
        // xfade builder pre-rejects gap specs, so its argv is
        // unchanged.
        if export_spec_is_black_gap(clip) {
            continue;
        }
        // T850/F1: repeated before each `-i` (per-input options), file
        // inputs only.
        push_pair(&mut args, "-protocol_whitelist", "file");
        push_pair(&mut args, "-i", clip.source.as_os_str().to_os_string());
    }
    push_pair(&mut args, "-filter_complex", graph);
    push_pair(&mut args, "-map", map_label);
    push_pair(&mut args, "-c:v", "libx264");
    push_pair(&mut args, "-crf", "18");
    push_pair(&mut args, "-preset", "medium");
    // Container (T972 mirror, keyed on the output extension here): MKV
    // forces the `matroska` muxer and takes no MP4-only faststart; any
    // other output is the MP4 case (inferred muxer + faststart).
    let is_mkv = output
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("mkv"));
    if is_mkv {
        push_pair(&mut args, "-f", "matroska");
    } else {
        push_pair(&mut args, "-movflags", "+faststart");
    }
    push(&mut args, output.as_os_str().to_os_string());
    args
}

/// Multi-track overlay variant of the concat graph (T2576,
/// generalized to any overlay count in T2596), called by
/// [`build_concat_export_args`] only when `clips[base_count..]` are
/// overlay specs: the base specs render through the existing concat
/// graph terminating at `[vbase]` (a single base spec's chain labels
/// `[vbase]` directly; several butt-join via `concat=n=..[vbase]`,
/// black gap segments included), each overlay spec renders through
/// [`overlay_export_clip_chain`] into `[ov{j}]`, and the overlays
/// fold sequentially in vec order (the fold loop below is already
/// per-spec, so any number of overlay specs -- from one or many
/// source tracks -- needs no track-boundary logic here; the
/// extractor appends overlay specs in fold order and each spec
/// carries its absolute `timeline_start`):
///
/// ```text
/// [vbase][ov0]overlay=eof_action=pass:enable='between(t,s0,e0)'[tmp0];
/// [tmp0][ov1]overlay=eof_action=pass:enable='between(t,s1,e1)'[vout]
/// ```
///
/// (each intermediate label is `[tmp{j}]`; the LAST overlay writes
/// `[vout]`, the `-map` target -- with one overlay the fold is the
/// single `[vbase][ov0]overlay=...[vout]` segment and there is no
/// `[tmp]` label at all, and with three overlay specs the fold is
/// `[tmp0]` then `[tmp1]` then `[vout]`). Windows are per spec:
/// `s = timeline_start`, `e = s + (out_sec - in_sec) / speed`.
/// `eof_action=pass` keeps the base flowing past the end of each
/// overlay stream. File-input indices count in slice order (base
/// files first, then overlay files; black gap segments consume
/// none), exactly as the single-track graph counts them. Assumes
/// `clips` already passed [`validate_concat_export_clips`] and the
/// `[base..., overlay...]` partition in
/// [`build_concat_export_args`].
fn build_overlay_concat_export_args(
    clips: &[ExportClipSpec],
    base_count: usize,
    output: &Path,
) -> Result<Vec<OsString>, String> {
    let (target_width, target_height) = (clips[0].width, clips[0].height);
    let base = &clips[..base_count];
    let overlays = &clips[base_count..];
    let mut graph = String::new();
    let mut input_index = 0usize;
    // Base: the existing concat graph, terminal label `[vbase]`.
    let single_base = base.len() == 1;
    for (index, clip) in base.iter().enumerate() {
        if index > 0 {
            graph.push(';');
        }
        let label = if single_base {
            "vbase".to_string()
        } else {
            format!("v{index}")
        };
        if export_spec_is_black_gap(clip) {
            graph.push_str(&black_gap_chain(clip, target_width, target_height, &label));
        } else {
            graph.push_str(&concat_export_clip_chain(
                input_index,
                clip,
                target_width,
                target_height,
                &label,
                false,
            ));
            input_index += 1;
        }
    }
    if !single_base {
        graph.push(';');
        for index in 0..base.len() {
            graph.push_str(&format!("[v{index}]"));
        }
        graph.push_str(&format!("concat=n={}:v=1:a=0[vbase]", base.len()));
    }
    // Overlay inputs, then the sequential overlay fold.
    for (index, clip) in overlays.iter().enumerate() {
        graph.push(';');
        graph.push_str(&overlay_export_clip_chain(
            input_index,
            clip,
            target_width,
            target_height,
            &format!("ov{index}"),
        ));
        input_index += 1;
    }
    let mut acc_label = "vbase".to_string();
    for (index, clip) in overlays.iter().enumerate() {
        let out_label = if index + 1 == overlays.len() {
            "vout".to_string()
        } else {
            format!("tmp{index}")
        };
        let start_sec = clip.timeline_start;
        let end_sec = start_sec + spec_timeline_duration(clip);
        graph.push_str(&format!(
            ";[{acc_label}][ov{index}]overlay=eof_action=pass:enable='between(t,{},{})'[{out_label}]",
            format_concat_sec(start_sec),
            format_concat_sec(end_sec),
        ));
        acc_label = out_label;
    }

    Ok(export_args_with_filter_graph(clips, output, &graph, "[vout]"))
}

/// Build the ffmpeg argv (without the program name) for a P0 cuts-only
/// concat export: every clip in `clips`, in slice order, trimmed to
/// `[in_sec, out_sec)`, scaled to the first clip's `width`x`height`, and
/// concatenated video-only into `output`.
///
/// Exact shape for two clips `a.mp4` (`in 0, out 2.5`, 1920x1080) and
/// `b.mp4` (`in 1, out 4`, 1280x720) and output `joined.mp4`:
///
/// ```text
/// -y -protocol_whitelist file -i a.mp4
///    -protocol_whitelist file -i b.mp4
///    -filter_complex [0:v]trim=start=0:end=2.5,setpts=PTS-STARTPTS,scale=1920:1080:flags=lanczos[v0];[1:v]trim=start=1:end=4,setpts=PTS-STARTPTS,scale=1920:1080:flags=lanczos[v1];[v0][v1]concat=n=2:v=1:a=0[v]
///    -map [v] -c:v libx264 -crf 18 -preset medium
///    -movflags +faststart joined.mp4
/// ```
///
/// Notes:
///
/// - `-protocol_whitelist file` (T850 pattern, as in
///   [`build_mixdown_args`]) precedes *every* `-i`: input options are
///   per-input in ffmpeg, so one whitelist before the first `-i` would
///   not cover later inputs. The value is `file` only: these inputs are
///   regular files and no stdin pipe carries media here.
/// - Per-input chain: `[i:v]trim=start=<in>:end=<out>,setpts=PTS-STARTPTS,
///   scale=<W>:<H>:flags=lanczos[v{i}]`, where `W`/`H` are the *first*
///   When a clip's `speed != 1.0` (T2433), the chain gains
///   `,setpts=PTS/<speed>,fps=<fps>` between the `setpts` normalise
///   and the `scale=`: the rate rescale plays the segment faster/
///   slower and `fps=` (the spec's project frame rate) normalises
///   it for `concat`. At `speed == 1.0` nothing is emitted and the
///   argv is byte-identical to the pre-speed shape above.
///   clip's dimensions (ffmpeg `concat` requires one size/format for all
///   segments), joined by `;` and finished with
///   `[v0]...[v{n-1}]concat=n=N:v=1:a=0[v]` -- the [`concat_video_filter_complex`]
///   shape with the trimmed intermediate labels in place of `[i:v]`.
///   The existing [`concat_filter_complex`] cannot be used here: it
///   requires `[i:a]` per input. A single clip gets no `concat` node:
///   its chain labels its output `[v]` directly.
/// - Video-only (P0): there is no audio map, codec, or bitrate in this
///   argv at all. Audio mixdown is a separate module (T1207; the existing
///   [`build_mixdown_args`] builds that standalone WAV) and wiring it into
///   a concat export is future integrator work, not this builder.
/// - Container mirrors the T972 logic in [`build_ffmpeg_args`] (there keyed
///   on `ExportFormat`, here on the output extension): a `.mkv` output
///   (ASCII case-insensitive) emits an explicit `-f matroska` before the
///   output and no `-movflags`; any other output is treated as MP4 --
///   muxer inferred from the `.mp4` path, `-movflags +faststart` emitted,
///   no `-f` pair.
/// - `timeline_start` is validated but not used to place clips (see
///   [`ExportClipSpec`]): trim/`setpts` re-bases each clip and `concat`
///   joins them back-to-back in slice order.
/// - Per-clip colour grading (T2565): a spec's `color_grading`
///   renders after its `scale=` as white balance then grade chain
///   (see [`white_balance_filter_segment`]); `None`/neutral emits
///   nothing, so ungraded argv is byte-identical to before. The
///   queue-level LUT/burn-in segments still append after the
///   concat, so the full order is WB -> grade -> LUT -> burn-in.
/// - Per-clip crop (T2593): a spec's `crop` renders BEFORE its
///   `scale=` (after trim/setpts and any speed segment) as the
///   preview crop segment (see `crop_filter_segment`), so the
///   cropped region scales to the canvas target (the first spec's
///   dimensions); absent/identity crops emit nothing, so uncropped
///   argv is byte-identical to before. Malformed crops and crops
///   on black gap segments are named `Err`s.
/// - Per-clip chroma key (T2616): a spec's `chroma_key` renders
///   AFTER its crop and BEFORE its `scale=` (see
///   `chroma_key_filter_segment`) as `colorkey=` plus an optional
///   `despill=`, so keyed mattes composite through the overlay
///   fold's `format=yuva420p`; absent/disabled keys emit nothing,
///   so unkeyed argv is byte-identical to before. Malformed
///   enabled keys and keys on black gap segments are named `Err`s.
/// - Black gap segments (T2559, see [`export_spec_is_black_gap`]):
///   a spec with an empty `source` contributes no `-i` input and
///   renders as `color=c=black:s=<W>x<H>:r=<fps>:d=<duration>[v{i}]`
///   in place of its trim/scale chain, so slice order places the
///   black run exactly where the timeline gap was. Later file inputs
///   renumber (`[i:v]` counts files only). Malformed gap segments
///   (non-zero `in_sec`, `speed != 1.0`, stabilization requested,
///   non-finite/non-positive `fps`) are named `Err`s. With no gap
///   segments the argv is byte-identical to before this slice.
/// - Paths are copied verbatim as single `OsString` argv elements (no
///   shell, no quoting), and `output` is the last element.
///
/// Errors (named, with the clip index where one applies): empty `clips`
/// or empty `output`; an empty `source`; a non-finite or negative
/// `in_sec`/`out_sec`/`timeline_start`; `out_sec <= in_sec`; a zero
/// `width`/`height`; a non-finite or non-positive `speed`; or a
/// non-finite/non-positive `fps` when `speed != 1.0`. Pure: no filesystem, process, or environment access
/// (spawn it via [`run_concat_stage`], which verifies the output with
/// [`check_output_file`]).
pub fn build_concat_export_args(
    clips: &[ExportClipSpec],
    output: &Path,
) -> Result<Vec<OsString>, String> {
    if clips.is_empty() {
        return Err(
            "clips must not be empty: at least one ExportClipSpec is required".to_string(),
        );
    }
    if output.as_os_str().is_empty() {
        return Err("output must not be empty".to_string());
    }
    validate_concat_export_clips(clips, false)?;

    // T2576 role partition: `[base..., overlay...]` or all-base.
    // The all-base shape falls through to the legacy graph below
    // byte-identically; any overlay spec routes to the overlay
    // builder (which reuses the same per-input chains).
    let base_count = clips
        .iter()
        .take_while(|clip| clip.role == ClipRole::Base)
        .count();
    if base_count == 0 {
        return Err(
            "clips[0] is an overlay spec: overlay specs must follow at least one \
             base spec (spec order must be [base..., overlay...])"
                .to_string(),
        );
    }
    if let Some((index, _)) = clips
        .iter()
        .enumerate()
        .skip(base_count)
        .find(|(_, clip)| clip.role == ClipRole::Base)
    {
        return Err(format!(
            "clips[{index}] is a base spec after overlay specs: spec order must \
             be [base..., overlay...] (every base spec precedes every overlay spec)"
        ));
    }
    if base_count < clips.len() {
        return build_overlay_concat_export_args(clips, base_count, output);
    }

    // Scale target: the first clip's dimensions, for every input.
    let (target_width, target_height) = (clips[0].width, clips[0].height);
    let single = clips.len() == 1;
    let mut graph = String::new();
    // T2559: ffmpeg input indices count file inputs only; segment
    // labels stay per spec index, so a black gap segment keeps its
    // concat position without consuming an `-i`.
    let mut input_index = 0usize;
    for (index, clip) in clips.iter().enumerate() {
        if index > 0 {
            graph.push(';');
        }
        let label = if single {
            "v".to_string()
        } else {
            format!("v{index}")
        };
        if export_spec_is_black_gap(clip) {
            graph.push_str(&black_gap_chain(clip, target_width, target_height, &label));
        } else {
            graph.push_str(&concat_export_clip_chain(
                input_index,
                clip,
                target_width,
                target_height,
                &label,
                false,
            ));
            input_index += 1;
        }
    }
    if !single {
        graph.push(';');
        for index in 0..clips.len() {
            graph.push_str(&format!("[v{index}]"));
        }
        graph.push_str(&format!("concat=n={}:v=1:a=0[v]", clips.len()));
    }

    Ok(export_args_with_filter_graph(clips, output, &graph, "[v]"))
}

/// Build the ffmpeg argv for a Model-B xfade export (T2462): like
/// [`build_concat_export_args`], but the cut between spec `i` and
/// spec `i + 1` is an ffmpeg `xfade` when `joins[i]` is `Some` and a
/// plain `concat=n=2` butt-join when it is `None`. `joins` is
/// parallel to the spec boundaries: `joins.len() == clips.len() - 1`
/// (an empty `joins` for a single clip), with joins only at clip
/// boundaries in extractor output (speed-segment cuts inside one
/// clip stay `None`).
///
/// Exact fold shape for two clips with a Center `fade` of 1s at cut
/// 5:
///
/// ```text
/// [0:v]trim=...,setpts=PTS-STARTPTS,scale=1920:1080:flags=lanczos,fps=30,format=yuv420p[v0];
/// [1:v]trim=...,setpts=PTS-STARTPTS,scale=1920:1080:flags=lanczos,fps=30,format=yuv420p[v1];
/// [v0][v1]xfade=transition=fade:duration=1:offset=4.5[v]
/// ```
///
/// Chaining folds left to right: the accumulated stream's label
/// starts at `[v0]`; join `i` emits `[acc][v{i+1}]xfade=...[<out>]`
/// (built by [`xfade_join_filter`], so the aligned offset is derived
/// from `cut_sec` + alignment, T2422) or
/// `[acc][v{i+1}]concat=n=2:v=1:a=0[<out>]` for `None`, where
/// `<out>` is `[x{i}]` for every non-final join and `[v]` for the
/// final one (the `crate::transitions::build_xfade_chain_filter`
/// label scheme). Per-input chains are [`concat_export_clip_chain`]'s
/// (byte-identical to the concat builder's), plus — whenever any
/// join is present — `,fps=<spec.fps>,format=yuv420p` after the
/// `scale=` on *every* input, because `xfade` requires one frame
/// rate and pixel format across both streams; `fps` is validated
/// finite and `> 0` on every clip in that case (named `Err`). A
/// spec's colour grading (T2565) splices after that normalisation,
/// per input, before the join fold -- the same point as the speed
/// segments -- so graded labels feed each join unchanged.
///
/// Duration accounting: each spec occupies
/// `(out_sec - in_sec) / speed` timeline seconds. The accumulated
/// length starts at spec 0's duration; a `None` join adds the next
/// spec's duration; a `Some` join sets it to
/// `window_start + next_spec_duration` (the transition window
/// starts at the aligned offset in the accumulated stream, and the
/// right stream then plays out from there — for extractor-produced
/// Model-B specs this reproduces the original timeline exactly,
/// because the head/tail source extensions cancel the `xfade`
/// overlap). Sanity: a join whose aligned window end
/// (`offset + duration`) exceeds the accumulated extended length
/// before it is a named `Err` — the transition would reach past
/// the left stream.
///
/// Per-kind params (T2557): `joins` carry the already-resolved
/// ffmpeg name only -- there is no `params` channel into this
/// builder, because ffmpeg `xfade` has no direction / orientation /
/// axis / corner option. The project extractor
/// (`validate_track_xfade_transitions`) is where params resolve:
/// `wipe`/`slide` `params.direction` values become the directional
/// names in `XFADE_JOIN_TRANSITIONS` (`wiperight`, `slideup`, ...),
/// params at their `crate::transitions::param_support` defaults
/// keep the kind-only name byte-identically, and every other
/// deviating segmented param is a named stage `'extract'` reject
/// there -- never a silent drop here.
///
/// Overlay specs (T2576/T2596): with joins inactive they delegate to
/// [`build_concat_export_args`] like every other spec (the padded
/// all-`None` joins the extractor emits for a multi-track project
/// keep this delegation honest); with any join active an overlay
/// spec is a named `Err` -- the fold joins one stream and cannot
/// composite a second track.
///
/// Delegation: an empty `clips`, a single clip, or an all-`None`
/// `joins` delegates to [`build_concat_export_args`] (after the
/// length check below for the non-empty cases), so cuts-only argv
/// stays byte-identical. Errors (named): `joins.len()` not equal
/// to `clips.len() - 1`; empty `output`; the concat builder's clip
/// validation (plus the fps requirement above); the
/// window-past-accumulated sanity check; and
/// [`xfade_join_filter`]'s per-join validation (unsupported
/// transition name, bad cut/duration, negative aligned offset).
/// Pure: no filesystem, process, or environment access (spawn via
/// [`run_xfade_stage`]).
pub fn build_xfade_export_args(
    clips: &[ExportClipSpec],
    joins: &[Option<XfadeJoin>],
    output: &Path,
) -> Result<Vec<OsString>, String> {
    if clips.is_empty() {
        return build_concat_export_args(clips, output);
    }
    if joins.len() + 1 != clips.len() {
        return Err(format!(
            "joins.len() must equal clips.len() - 1 ({}), got {} xfade join(s) \
             for {} clip(s)",
            clips.len() - 1,
            joins.len(),
            clips.len()
        ));
    }
    if output.as_os_str().is_empty() {
        return Err("output must not be empty".to_string());
    }
    if !xfade_joins_active(joins) {
        return build_concat_export_args(clips, output);
    }
    // T2576: an overlay spec has no slot in the join fold (the fold
    // butt-joins/xfades ONE stream; overlay compositing happens on
    // the finished base in the concat builder). With joins inactive
    // the delegation above already routed overlay specs to that
    // builder; with joins active this is a named reject, never a
    // silently flattened overlay.
    if let Some(index) = clips
        .iter()
        .position(|clip| clip.role == ClipRole::Overlay)
    {
        return Err(format!(
            "clips[{index}] is an overlay spec: overlay compositing cannot be \
             combined with xfade joins yet (remove the transition on the base \
             track or the overlay track)"
        ));
    }
    // T2559: with joins active the fold has no slot for a black gap
    // segment (every spec boundary is an xfade/concat join between
    // two file streams, and gap specs carry no input). Reject by
    // name here rather than misbuilding the graph; an all-`None`
    // joins slice delegates above and renders gaps via concat.
    if let Some(index) = clips
        .iter()
        .position(|clip| export_spec_is_black_gap(clip))
    {
        return Err(format!(
            "clips[{index}] is a black gap segment: gap-filled specs cannot be \
             combined with xfade joins yet (remove the transition or the gaps)"
        ));
    }
    validate_concat_export_clips(clips, true)?;

    // Scale target: the first clip's dimensions, for every input
    // (as in the concat builder).
    let (target_width, target_height) = (clips[0].width, clips[0].height);
    let mut graph = String::new();
    for (index, clip) in clips.iter().enumerate() {
        if index > 0 {
            graph.push(';');
        }
        graph.push_str(&concat_export_clip_chain(
            index,
            clip,
            target_width,
            target_height,
            &format!("v{index}"),
            true,
        ));
    }

    // Fold left to right over the joins, tracking the accumulated
    // stream's label and extended timeline length (see docs).
    let mut accumulated_sec = spec_timeline_duration(&clips[0]);
    let mut acc_label = "v0".to_string();
    for (index, join) in joins.iter().enumerate() {
        let out_label = if index + 1 == joins.len() {
            "v".to_string()
        } else {
            format!("x{index}")
        };
        match join {
            Some(join) => {
                let fragment =
                    xfade_join_filter(join, &acc_label, &format!("v{}", index + 1), &out_label)?;
                let (window_start_sec, window_end_sec) =
                    crate::transitions::transition_window_at_cut(
                        join.cut_sec,
                        join.duration_sec,
                        join.alignment,
                    );
                if window_end_sec > accumulated_sec + 1e-6 {
                    return Err(format!(
                        "joins[{index}] window end {window_end_sec} exceeds accumulated \
                         extended length {accumulated_sec} for transition {:?} at \
                         cut_sec {} (duration_sec {}, alignment {:?})",
                        join.transition, join.cut_sec, join.duration_sec, join.alignment
                    ));
                }
                graph.push(';');
                graph.push_str(&fragment);
                accumulated_sec = window_start_sec + spec_timeline_duration(&clips[index + 1]);
            }
            None => {
                graph.push_str(&format!(
                    ";[{acc_label}][v{}]concat=n=2:v=1:a=0[{out_label}]",
                    index + 1
                ));
                accumulated_sec += spec_timeline_duration(&clips[index + 1]);
            }
        }
        acc_label = out_label;
    }

    Ok(export_args_with_filter_graph(clips, output, &graph, "[v]"))
}

/// Build the ffmpeg argv for a P0 cuts-only concat export, with
/// optional caption burn-in appended after the concat (the
/// caption-burn-in variant of [`build_concat_export_args`],
/// CAPTION-BURNIN-DESIGN native section; EXPORT-RUNNER-INTEGRATION-
/// SPEC §10's post-concat segment prescription).
///
/// When `burn_in_ass` is `None`, this delegates to
/// [`build_concat_export_args`] and its argv is byte-identical.
/// When it is `Some`, the path is escaped first by
/// [`escape_subtitles_filter_path`] (its named `Err` -- empty,
/// non-UTF-8, `'`, control character, or `://` -- propagates
/// verbatim, before any argv is built) and a single
/// `;[v]subtitles=<escaped>[vout]` segment is appended LAST to the
/// one `-filter_complex` element, with the output map switched
/// from `[v]` to `[vout]`, e.g. for two clips. With overlay specs
/// present the graph instead terminates at the overlay fold's
/// `[vout]`, so the segment splices onto `[vout]` producing
/// `[vfinal]` (`;[vout]subtitles=<escaped>[vfinal]`, `-map
/// [vfinal]`; T2587) -- see [`terminal_segment_labels`].
///
/// ```text
/// ...;[v0][v1]concat=n=2:v=1:a=0[v];[v]subtitles='/tmp/captions.ass'[vout]
/// -map [vout]
/// ```
///
/// The concat stage encodes the picture (`-c:v libx264`, never a
/// stream copy), so this is where burn-in belongs; the downstream
/// stage `'mux'` then stream-copies the already-captioned video.
/// The intermediate label is `[v]` (the concat node's output,
/// per-input labels `[v0]...[v{n-1}]` are already taken) feeding
/// `[vout]`, so no label collides. A single clip has no concat
/// node -- its scale chain labels `[v]` directly -- and gains the
/// same trailing segment (`...scale=...[v];[v]subtitles=...[vout]`,
/// `-map [vout]`); the `-map` switch is the only other change.
/// No `-i` input is added for the sidecar (the filter opens the
/// file itself), so the `-protocol_whitelist file` per-input
/// invariant is untouched. Clip/output validation errors are
/// exactly [`build_concat_export_args`]'s.
///
/// Pure: this builder assumes the caller has already decided
/// burn-in is available (see [`run_native_export_with_options`]'s
/// probe gate and the dialog gate); spawning this argv against an
/// ffmpeg without the `subtitles` filter fails at filtergraph
/// initialisation, surfaced by the runners' stage-`'video'` spawn
/// errors.
pub fn build_concat_export_args_with_burnin(
    clips: &[ExportClipSpec],
    output: &Path,
    burn_in_ass: Option<&Path>,
) -> Result<Vec<OsString>, String> {
    let Some(burn_in_ass) = burn_in_ass else {
        return build_concat_export_args(clips, output);
    };
    // Escape before building any argv: an unrepresentable path is a
    // named Err here, never a corrupt filtergraph at spawn time.
    let escaped = escape_subtitles_filter_path(burn_in_ass)?;
    let (terminal_label, final_label) = terminal_segment_labels(clips);
    let mut args = build_concat_export_args(clips, output)?;
    apply_burnin_to_export_args(&mut args, &escaped, terminal_label, final_label)?;
    Ok(args)
}

/// Terminal `(input, output)` labels for the LUT/burn-in surgery
/// below, keyed on overlay presence (T2587): an all-base graph
/// ends at `[v]` -- the concat node, a single clip's scale chain,
/// or the xfade fold's final join -- and the legacy composition
/// produces `[vout]`, byte-identical to before. An overlay graph
/// never emits `[v]`: its base ends at `[vbase]` and the overlay
/// fold (`[vbase][ov0]overlay=...[tmp0];[tmp0][ov1]overlay=...`
/// with one overlay the fold is the single segment) ends at
/// `[vout]`, the plain builder's `-map` target. `[vout]` is
/// therefore already taken, so the terminal composition splices
/// onto `[vout]` and produces `[vfinal]` (`-map [vfinal]`), LUT
/// then subtitles in the same order as the legacy shapes. The
/// `[vlut]` intermediate of the both-present composition collides
/// with neither shape's labels (`v{index}`/`x{index}`/`vbase`/
/// `ov{index}`/`tmp{index}`). Invalid spec shapes (overlay-first,
/// interleaved roles, active-xfade overlay) never reach the
/// splice: the plain builders reject them first and callers
/// discard `args` on `Err`.
fn terminal_segment_labels(clips: &[ExportClipSpec]) -> (&'static str, &'static str) {
    if clips.iter().any(|clip| clip.role == ClipRole::Overlay) {
        ("vout", "vfinal")
    } else {
        ("v", "vout")
    }
}

/// Append one post-terminal filter segment to a built concat/xfade
/// argv (T2551 generalization of the T2462 burn-in surgery below;
/// shared by the burn-in and LUT builders): the
/// `-filter_complex` value gains
/// `;[{input_label}]{segment}[{out_label}]` LAST and the single
/// `-map` switches to `[{out_label}]`. `input_label`/`out_label`
/// are bare labels (no brackets, e.g. `v`, `vlut`, `vout`) and
/// `segment` is spliced verbatim -- callers pass an already-built,
/// already-escaped segment (for burn-in `subtitles=<escaped>`; for
/// LUT the `lut3d=<escaped>` string from
/// `crate::color::lut_export_filter_chain_for_path`), never a raw
/// path.
///
/// Mechanics and error order are exactly the former inline
/// burn-in surgery, preserved so burn-in argv stays
/// byte-identical: find `-filter_complex` (else the named
/// internal error), require its value, append the segment to that
/// one element, then find `-map` (else its named internal error),
/// require its value, and rewrite it to the output label. The
/// graph is mutated before the `-map` checks, as before; callers
/// discard `args` on `Err`, so no partially-spliced argv escapes.
fn apply_segment_to_export_args(
    args: &mut Vec<OsString>,
    input_label: &str,
    segment: &str,
    out_label: &str,
) -> Result<(), String> {
    let Some(graph_index) = args.iter().position(|arg| arg.to_str() == Some("-filter_complex"))
    else {
        return Err(
            "internal error: ffmpeg args are missing the -filter_complex graph".to_string(),
        );
    };
    let graph_value_index = graph_index + 1;
    if graph_value_index >= args.len() {
        return Err("internal error: ffmpeg -filter_complex value is missing".to_string());
    }
    let existing = args[graph_value_index].to_string_lossy().into_owned();
    args[graph_value_index] =
        OsString::from(format!("{existing};[{input_label}]{segment}[{out_label}]"));
    let Some(map_index) = args.iter().position(|arg| arg.to_str() == Some("-map")) else {
        return Err("internal error: ffmpeg args are missing the -map output".to_string());
    };
    if map_index + 1 >= args.len() {
        return Err("internal error: ffmpeg -map value is missing".to_string());
    }
    args[map_index + 1] = OsString::from(format!("[{out_label}]"));
    Ok(())
}

/// Append the post-terminal `subtitles` burn-in segment to a built
/// concat/xfade argv (T2462 extraction of the surgery
/// [`build_concat_export_args_with_burnin`] used to inline, shared
/// with [`build_xfade_export_args_with_burnin`]): the
/// `-filter_complex` value gains
/// `;[{terminal_label}]subtitles=<escaped>[{final_label}]` LAST
/// and the single `-map` switches to `[{final_label}]`.
/// `escaped` is the already-escaped sidecar path. Thin
/// specialization of [`apply_segment_to_export_args`], so with the
/// legacy labels (`v` -> `vout`, see [`terminal_segment_labels`])
/// its argv -- graph suffix and `-map` value alike -- is
/// byte-identical to the pre-T2551 inline surgery the golden
/// tests pin; with overlay specs the labels are `vout` ->
/// `vfinal` (T2587).
fn apply_burnin_to_export_args(
    args: &mut Vec<OsString>,
    escaped: &str,
    terminal_label: &str,
    final_label: &str,
) -> Result<(), String> {
    apply_segment_to_export_args(
        args,
        terminal_label,
        &format!("subtitles={escaped}"),
        final_label,
    )
}

/// Splice the optional LUT and burn-in segments onto a built
/// concat/xfade argv's terminal label, LUT first (T2551; shared
/// by [`build_concat_export_args_with_lut_burnin`] and
/// [`build_xfade_export_args_with_lut_burnin`]). The terminal
/// label is a parameter (T2587): `[v]` in every all-base shape --
/// concat node, single-clip scale chain, or the xfade fold's
/// final join -- producing `[vout]`; `[vout]` when overlay specs
/// are present -- the overlay fold's output, reached directly or
/// through the xfade builders' inactive-joins concat delegation
/// -- producing `[vfinal]` (see [`terminal_segment_labels`]).
/// `lut_segment` is the pre-escaped segment verbatim (`None` is
/// the identity case and splices nothing); `escaped_burn_in` is
/// the already-escaped sidecar path. Compositions (legacy labels
/// shown): neither -> untouched (builders delegate before
/// calling, so this arm is only a defensive no-op); LUT only ->
/// `;[v]<lut>[vout]`; burn-in only -> the exact
/// [`apply_burnin_to_export_args`] segment; both ->
/// `;[v]<lut>[vlut];[vlut]subtitles=<escaped>[vout]` (the
/// intermediate `[vlut]` label collides with nothing: per-input
/// labels are `[v{i}]`/`[x{i}]`, the fold terminal is `[v]`, and
/// `[vout]` is reserved for the map target; on the overlay shape
/// the same `[vlut]` intermediate sits between `[vout]` and
/// `[vfinal]`). Each splice also rewrites `-map`, so the
/// both-present case ends mapped to the final label with
/// `subtitles` LAST.
fn apply_lut_burnin_segments(
    args: &mut Vec<OsString>,
    lut_segment: Option<&str>,
    escaped_burn_in: Option<&str>,
    terminal_label: &str,
    final_label: &str,
) -> Result<(), String> {
    match (lut_segment, escaped_burn_in) {
        (None, None) => Ok(()),
        (Some(lut_segment), None) => {
            apply_segment_to_export_args(args, terminal_label, lut_segment, final_label)
        }
        (None, Some(escaped_burn_in)) => {
            apply_burnin_to_export_args(args, escaped_burn_in, terminal_label, final_label)
        }
        (Some(lut_segment), Some(escaped_burn_in)) => {
            apply_segment_to_export_args(args, terminal_label, lut_segment, "vlut")?;
            // Burn-in surgery retargeted at the LUT output: the
            // `subtitles` segment reads `[vlut]`, not the terminal.
            apply_segment_to_export_args(
                args,
                "vlut",
                &format!("subtitles={escaped_burn_in}"),
                final_label,
            )
        }
    }
}

/// Model-B xfade variant of [`build_concat_export_args_with_burnin`]
/// (T2462): with `burn_in_ass` `None` this delegates to
/// [`build_xfade_export_args`] byte-identically (including its
/// all-`None`/single-clip concat delegation); with `Some` the path
/// is escaped first (its named `Err` propagates before any argv is
/// built) and a single `;[v]subtitles=<escaped>[vout]` segment is
/// appended LAST to the xfade graph, with `-map [vout]` — the
/// `[v]` label is the fold's final join output, exactly as the
/// concat builder's `[v]` is its concat output. With overlay
/// specs present and joins inactive the plain builder delegates
/// to the overlay concat graph, so the segment splices onto its
/// `[vout]` producing `[vfinal]` (T2587); with joins active the
/// plain builder's overlay reject fires first (unchanged) and no
/// splice happens. Clip/join/output validation errors are exactly
/// [`build_xfade_export_args`]'s.
pub fn build_xfade_export_args_with_burnin(
    clips: &[ExportClipSpec],
    joins: &[Option<XfadeJoin>],
    output: &Path,
    burn_in_ass: Option<&Path>,
) -> Result<Vec<OsString>, String> {
    let Some(burn_in_ass) = burn_in_ass else {
        return build_xfade_export_args(clips, joins, output);
    };
    // Escape before building any argv, as in the concat variant.
    let escaped = escape_subtitles_filter_path(burn_in_ass)?;
    let (terminal_label, final_label) = terminal_segment_labels(clips);
    let mut args = build_xfade_export_args(clips, joins, output)?;
    apply_burnin_to_export_args(&mut args, &escaped, terminal_label, final_label)?;
    Ok(args)
}

/// Build the ffmpeg argv for a P0 cuts-only concat export, with an
/// optional LUT grade and optional caption burn-in appended after
/// the concat (T2551; the LUT+burn-in variant of
/// [`build_concat_export_args_with_burnin`]).
///
/// `lut_segment` is a complete, already-escaped filter segment
/// spliced VERBATIM onto the post-concat terminal label -- in
/// practice the `lut3d=<escaped>` string from
/// `crate::color::lut_export_filter_chain_for_path` at full
/// strength; this builder never re-escapes, probes, or validates
/// it. `None` is the identity case (that resolver's
/// sanitized-intensity-`0` result) and splices nothing; a caller
/// with no LUT segment passes `None`, not `Some("")`. The four
/// compositions, exactly:
///
/// - both `None`: delegates to [`build_concat_export_args`],
///   byte-identical;
/// - LUT only: `;[v]<lut_segment>[vout]` appended LAST to the
///   one `-filter_complex` element, `-map [vout]`;
/// - burn-in only: exactly [`build_concat_export_args_with_burnin`]
///   (`;[v]subtitles=<escaped>[vout]`, `-map [vout]`);
/// - both: `;[v]<lut_segment>[vlut];[vlut]subtitles=<escaped>[vout]`
///   -- LUT BEFORE burn-in (matching preview order and burn-in's
///   subtitles-LAST rule), the intermediate `[vlut]` label
///   colliding with nothing, `-map [vout]`.
///
/// With overlay specs present the graph terminates at the overlay
/// fold's `[vout]` instead (see [`terminal_segment_labels`]), and
/// the same compositions splice onto `[vout]` producing
/// `[vfinal]` (`-map [vfinal]`): LUT only
/// `;[vout]<lut_segment>[vfinal]`, burn-in only
/// `;[vout]subtitles=<escaped>[vfinal]`, both
/// `;[vout]<lut_segment>[vlut];[vlut]subtitles=<escaped>[vfinal]`
/// (T2587).
///
/// A single clip has no concat node (its scale chain labels `[v]`
/// directly, as in the burn-in builder) and gets the same trailing
/// composition. When `burn_in_ass` is `Some` the sidecar path is
/// escaped first by [`escape_subtitles_filter_path`] -- its named
/// `Err` propagates verbatim before any argv is built, winning
/// over clip validation exactly as in
/// [`build_concat_export_args_with_burnin`]; otherwise
/// clip/output validation errors are exactly
/// [`build_concat_export_args`]'s. No `-i` input is added for the
/// sidecar or the `.cube` file (the filters open them), so the
/// `-protocol_whitelist file` per-input invariant is untouched.
///
/// Pure: this builder assumes the caller has already decided the
/// `lut3d`/`subtitles` filters are available (the export queue
/// probe-gates both; see `execute_native`'s LUT validation) and
/// has resolved (or rejected) the LUT intensity -- spawning this
/// argv against an ffmpeg without `lut3d` fails at filtergraph
/// initialisation under the runners' `stage 'video': ` errors.
pub fn build_concat_export_args_with_lut_burnin(
    clips: &[ExportClipSpec],
    output: &Path,
    lut_segment: Option<&str>,
    burn_in_ass: Option<&Path>,
) -> Result<Vec<OsString>, String> {
    // Escape before building any argv, as in the burn-in variant:
    // an unrepresentable path is a named Err here, never a corrupt
    // filtergraph at spawn time.
    let escaped_burn_in = burn_in_ass.map(escape_subtitles_filter_path).transpose()?;
    if lut_segment.is_none() && escaped_burn_in.is_none() {
        return build_concat_export_args(clips, output);
    }
    let (terminal_label, final_label) = terminal_segment_labels(clips);
    let mut args = build_concat_export_args(clips, output)?;
    apply_lut_burnin_segments(
        &mut args,
        lut_segment,
        escaped_burn_in.as_deref(),
        terminal_label,
        final_label,
    )?;
    Ok(args)
}

/// Model-B xfade variant of
/// [`build_concat_export_args_with_lut_burnin`] (T2551): the same
/// four compositions spliced onto the xfade graph's terminal
/// label, which is `[v]` -- the fold's final join output, exactly
/// as the concat builder's `[v]` is its concat output (and the
/// label the plain/delegated graphs map and end at, so all-`None`/
/// single-clip delegation keeps the same terminal). With both
/// arguments `None` this delegates to [`build_xfade_export_args`]
/// byte-identically (including its all-`None`/single-clip concat
/// delegation); LUT only appends `;[v]<lut_segment>[vout]`;
/// burn-in only is exactly
/// [`build_xfade_export_args_with_burnin`]; both appends
/// `;[v]<lut_segment>[vlut];[vlut]subtitles=<escaped>[vout]`
/// (LUT before subtitles, `-map [vout]`). With overlay specs
/// present and joins inactive the plain builder delegates to the
/// overlay concat graph, so the compositions splice onto its
/// `[vout]` producing `[vfinal]` (`-map [vfinal]`, T2587) --
/// exactly the concat builder's overlay argv; with joins active
/// the plain builder's overlay reject fires first (unchanged) and
/// no splice happens. The segment contract,
/// escape-first `Err` precedence, and purity/probe assumptions
/// are [`build_concat_export_args_with_lut_burnin`]'s; otherwise
/// clip/join/output validation errors are exactly
/// [`build_xfade_export_args`]'s.
pub fn build_xfade_export_args_with_lut_burnin(
    clips: &[ExportClipSpec],
    joins: &[Option<XfadeJoin>],
    output: &Path,
    lut_segment: Option<&str>,
    burn_in_ass: Option<&Path>,
) -> Result<Vec<OsString>, String> {
    // Escape before building any argv, as in the concat variant.
    let escaped_burn_in = burn_in_ass.map(escape_subtitles_filter_path).transpose()?;
    if lut_segment.is_none() && escaped_burn_in.is_none() {
        return build_xfade_export_args(clips, joins, output);
    }
    let (terminal_label, final_label) = terminal_segment_labels(clips);
    let mut args = build_xfade_export_args(clips, joins, output)?;
    apply_lut_burnin_segments(
        &mut args,
        lut_segment,
        escaped_burn_in.as_deref(),
        terminal_label,
        final_label,
    )?;
    Ok(args)
}

/// Run stage `'video'` of the native export pipeline
/// (EXPORT-RUNNER-INTEGRATION-SPEC Phase 1, §3/§8): spawn `ffmpeg`
/// with the exact [`build_concat_export_args`] argv for `clips` into
/// `output`, and verify the result.
///
/// Error order and naming -- every `Err` from this function is
/// prefixed `stage 'video': ` exactly once (spec §8), wrapping the
/// underlying named error verbatim:
///
/// 1. `ffmpeg` is checked with `ffmpeg.exists()` **first** (mirroring
///    the editor-core loudnorm runners), so a missing binary
///    deterministically yields `stage 'video': ffmpeg not found:
///    {path}` instead of a platform spawn-error string. Callers must
///    therefore pass a path that exists (a bare `"ffmpeg"` resolved
///    only via `PATH` fails this check).
/// 2. The argv is built by [`build_concat_export_args`]; its `Err`
///    (empty/invalid clips or output) propagates wrapped, before any
///    spawn is attempted.
/// 3. ffmpeg is spawned via `Command::output` with stdin nulled (so
///    an overwrite prompt gets EOF instead of hanging on a terminal);
///    a spawn failure maps to `stage 'video': failed to spawn ffmpeg
///    program '{path}': {e}`.
/// 4. A nonzero exit maps to `stage 'video': ffmpeg exited with
///    {status}...` carrying the last 500 bytes of stderr via
///    `editor_core::ffmpeg::stderr_tail` (empty stderr keeps the exit
///    status alone, with `(no stderr output)`).
/// 5. A zero exit is only `Ok(())` when [`check_output_file`] passes:
///    `output` exists as a non-empty regular file, else that named
///    error (which names the path) propagates wrapped.
///
/// Paths travel as `OsString` argv elements from the builder, so
/// there is no UTF-8 constraint on them. This is a blocking spawn
/// waited to completion via `Command::output`; it carries no
/// cancellation token (the Phase-1 queue integration owns cancel
/// polling, spec §7). No path through this function panics.
pub fn run_concat_stage(
    ffmpeg: &Path,
    clips: &[ExportClipSpec],
    output: &Path,
) -> Result<(), String> {
    if !ffmpeg.exists() {
        return Err(format!(
            "stage 'video': ffmpeg not found: {}",
            ffmpeg.display()
        ));
    }
    let args =
        build_concat_export_args(clips, output).map_err(|e| format!("stage 'video': {e}"))?;
    let spawned = assembled_command(ffmpeg.as_os_str(), &args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| {
            format!(
                "stage 'video': failed to spawn ffmpeg program '{}': {e}",
                ffmpeg.display()
            )
        })?;
    if !spawned.status.success() {
        let stderr = String::from_utf8_lossy(&spawned.stderr).into_owned();
        let tail = editor_core::ffmpeg::stderr_tail(&stderr, 500);
        return Err(if tail.is_empty() {
            format!(
                "stage 'video': ffmpeg exited with {} (no stderr output)",
                spawned.status
            )
        } else {
            format!(
                "stage 'video': ffmpeg exited with {}: {tail}",
                spawned.status
            )
        });
    }
    check_output_file(output).map_err(|e| format!("stage 'video': {e}"))
}

/// Caption-burn-in variant of [`run_concat_stage`] (stage `'video'`):
/// identical exists-check-first order and `stage 'video': `-prefixed
/// errors, but the argv is built by
/// [`build_concat_export_args_with_burnin`] with `burn_in_ass`
/// threaded through, so `Some` draws the sidecar's cues into the
/// encoded picture (post-concat `subtitles` segment) while `None`
/// spawns exactly the plain runner's argv. `ffmpeg` is still
/// checked with `ffmpeg.exists()` before the builder runs, so a
/// missing binary wins over both clip and escape-path errors.
///
/// This runner deliberately does **not** probe for the `subtitles`
/// filter: probing is the one-call wrapper's job
/// ([`run_native_export_with_options`], plus the dialog gate), and
/// a caller that bypasses it against a libass-less ffmpeg gets the
/// usual spawn/filtergraph failure under the `stage 'video': `
/// prefix. The plain [`run_concat_stage`] is unchanged (its error
/// strings are golden-pinned), so this duplicates its spawn logic
/// rather than delegating through a `None` burn-in.
pub fn run_concat_stage_with_burnin(
    ffmpeg: &Path,
    clips: &[ExportClipSpec],
    output: &Path,
    burn_in_ass: Option<&Path>,
) -> Result<(), String> {
    if !ffmpeg.exists() {
        return Err(format!(
            "stage 'video': ffmpeg not found: {}",
            ffmpeg.display()
        ));
    }
    let args = build_concat_export_args_with_burnin(clips, output, burn_in_ass)
        .map_err(|e| format!("stage 'video': {e}"))?;
    let spawned = assembled_command(ffmpeg.as_os_str(), &args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| {
            format!(
                "stage 'video': failed to spawn ffmpeg program '{}': {e}",
                ffmpeg.display()
            )
        })?;
    if !spawned.status.success() {
        let stderr = String::from_utf8_lossy(&spawned.stderr).into_owned();
        let tail = editor_core::ffmpeg::stderr_tail(&stderr, 500);
        return Err(if tail.is_empty() {
            format!(
                "stage 'video': ffmpeg exited with {} (no stderr output)",
                spawned.status
            )
        } else {
            format!(
                "stage 'video': ffmpeg exited with {}: {tail}",
                spawned.status
            )
        });
    }
    check_output_file(output).map_err(|e| format!("stage 'video': {e}"))
}

/// LUT+burn-in variant of [`run_concat_stage_with_burnin`]
/// (stage `'video'`, T2551): identical exists-check-first order
/// and `stage 'video': `-prefixed errors, but the argv is built by
/// [`build_concat_export_args_with_lut_burnin`] with
/// `lut_segment` (spliced verbatim; `None` the identity case) and
/// `burn_in_ass` threaded through -- both `None`/`None` spawns
/// exactly [`run_concat_stage`]'s argv, LUT-only splices the LUT
/// segment post-concat, burn-in-only is
/// [`run_concat_stage_with_burnin`]'s argv, and both grades before
/// drawing captions. `ffmpeg` is still checked with
/// `ffmpeg.exists()` before the builder runs, so a missing binary
/// wins over clip, escape-path, and builder errors. The spawn
/// tail delegates to [`run_video_filter_stage_args`] (the T2462
/// shared tail carrying the same
/// spawn/exit/output-check errors) rather than duplicating
/// [`run_concat_stage_with_burnin`]'s inline copy. This runner
/// deliberately does **not** probe for the `lut3d` or `subtitles`
/// filters: probing and LUT-segment resolution are the caller's
/// job (the export queue gates them in pre-stage validation), and
/// a caller that bypasses them gets the usual spawn/filtergraph
/// failure under the `stage 'video': ` prefix. The plain and
/// burn-in runners are unchanged.
pub fn run_concat_stage_with_lut_burnin(
    ffmpeg: &Path,
    clips: &[ExportClipSpec],
    output: &Path,
    lut_segment: Option<&str>,
    burn_in_ass: Option<&Path>,
) -> Result<(), String> {
    if !ffmpeg.exists() {
        return Err(format!(
            "stage 'video': ffmpeg not found: {}",
            ffmpeg.display()
        ));
    }
    let args = build_concat_export_args_with_lut_burnin(clips, output, lut_segment, burn_in_ass)
        .map_err(|e| format!("stage 'video': {e}"))?;
    run_video_filter_stage_args(ffmpeg, &args, output)
}

/// Spawn a built stage-'video' argv and verify its output (T2462
/// shared tail of [`run_xfade_stage`] /
/// [`run_xfade_stage_with_burnin`] /
/// [`run_concat_stage_with_lut_burnin`] /
/// [`run_xfade_stage_with_lut_burnin`]): the same spawn/`Command::output`
/// + `stage 'video': `-prefixed error handling as
/// [`run_concat_stage`], minus its exists-check (the xfade runners
/// do that first, before building, so a missing binary wins over
/// builder errors exactly as on the concat path).
fn run_video_filter_stage_args(
    ffmpeg: &Path,
    args: &[OsString],
    output: &Path,
) -> Result<(), String> {
    let spawned = assembled_command(ffmpeg.as_os_str(), args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| {
            format!(
                "stage 'video': failed to spawn ffmpeg program '{}': {e}",
                ffmpeg.display()
            )
        })?;
    if !spawned.status.success() {
        let stderr = String::from_utf8_lossy(&spawned.stderr).into_owned();
        let tail = editor_core::ffmpeg::stderr_tail(&stderr, 500);
        return Err(if tail.is_empty() {
            format!(
                "stage 'video': ffmpeg exited with {} (no stderr output)",
                spawned.status
            )
        } else {
            format!(
                "stage 'video': ffmpeg exited with {}: {tail}",
                spawned.status
            )
        });
    }
    check_output_file(output).map_err(|e| format!("stage 'video': {e}"))
}

/// Run stage `'video'` with the Model-B xfade argv (T2462): the
/// [`run_concat_stage`] sibling whose argv comes from
/// [`build_xfade_export_args`] for `clips` + `joins`. Same
/// exists-check-first order and `stage 'video': `-prefixed errors;
/// an all-`None` (or single-clip) `joins` spawns exactly the plain
/// concat argv by the builder's delegation.
pub fn run_xfade_stage(
    ffmpeg: &Path,
    clips: &[ExportClipSpec],
    joins: &[Option<XfadeJoin>],
    output: &Path,
) -> Result<(), String> {
    if !ffmpeg.exists() {
        return Err(format!(
            "stage 'video': ffmpeg not found: {}",
            ffmpeg.display()
        ));
    }
    let args =
        build_xfade_export_args(clips, joins, output).map_err(|e| format!("stage 'video': {e}"))?;
    run_video_filter_stage_args(ffmpeg, &args, output)
}

/// Caption-burn-in variant of [`run_xfade_stage`] (stage `'video'`,
/// T2462): the argv is built by
/// [`build_xfade_export_args_with_burnin`] with `burn_in_ass`
/// threaded through (`None` spawns exactly [`run_xfade_stage`]'s
/// argv; `Some` appends the post-`[v]` `subtitles` segment after
/// the xfade fold). Same exists-check-first order and errors; like
/// the concat burn-in runners it does not probe for the `subtitles`
/// filter (the wrapper gates own that).
pub fn run_xfade_stage_with_burnin(
    ffmpeg: &Path,
    clips: &[ExportClipSpec],
    joins: &[Option<XfadeJoin>],
    output: &Path,
    burn_in_ass: Option<&Path>,
) -> Result<(), String> {
    if !ffmpeg.exists() {
        return Err(format!(
            "stage 'video': ffmpeg not found: {}",
            ffmpeg.display()
        ));
    }
    let args = build_xfade_export_args_with_burnin(clips, joins, output, burn_in_ass)
        .map_err(|e| format!("stage 'video': {e}"))?;
    run_video_filter_stage_args(ffmpeg, &args, output)
}

/// LUT+burn-in variant of [`run_xfade_stage_with_burnin`]
/// (stage `'video'`, T2551): the argv is built by
/// [`build_xfade_export_args_with_lut_burnin`] with `lut_segment`
/// (verbatim; `None` the identity case) and `burn_in_ass`
/// threaded through -- both `None` spawns exactly
/// [`run_xfade_stage`]'s argv, burn-in-only is
/// [`run_xfade_stage_with_burnin`]'s argv, and a LUT segment
/// grades the xfade fold's terminal `[v]` stream before any
/// burn-in. Same exists-check-first order and `stage 'video': `
/// errors; like its burn-in sibling it probes for neither the
/// `lut3d` nor the `subtitles` filter (the caller's validation
/// gates own those -- the export queue probe-gates `lut3d` and
/// resolves the segment before selecting a runner).
pub fn run_xfade_stage_with_lut_burnin(
    ffmpeg: &Path,
    clips: &[ExportClipSpec],
    joins: &[Option<XfadeJoin>],
    output: &Path,
    lut_segment: Option<&str>,
    burn_in_ass: Option<&Path>,
) -> Result<(), String> {
    if !ffmpeg.exists() {
        return Err(format!(
            "stage 'video': ffmpeg not found: {}",
            ffmpeg.display()
        ));
    }
    let args = build_xfade_export_args_with_lut_burnin(
        clips,
        joins,
        output,
        lut_segment,
        burn_in_ass,
    )
    .map_err(|e| format!("stage 'video': {e}"))?;
    run_video_filter_stage_args(ffmpeg, &args, output)
}

/// Build the ffmpeg argv (without the program name) for the final mux
/// stage of the native export pipeline
/// (EXPORT-RUNNER-INTEGRATION-SPEC Phase 1, §3/§13.8): stream-copy the
/// video from the stage `'video'` intermediate, optionally encode the
/// mixdown WAV to AAC, and write `output`.
///
/// Exact shape with a WAV and an `.mp4` output:
///
/// ```text
/// -y -protocol_whitelist file -i <video>
///    -protocol_whitelist file -i <wav>
///    -map 0:v:0 -map 1:a:0 -c:v copy -c:a aac -b:a 192k
///    -movflags +faststart <output>
/// ```
///
/// Without a WAV the second input and audio map disappear and `-an`
/// drops audio instead:
///
/// ```text
/// -y -protocol_whitelist file -i <video>
///    -map 0:v:0 -c:v copy -an -movflags +faststart <output>
/// ```
///
/// Notes:
///
/// - `-protocol_whitelist file` (T850 pattern, as in
///   [`build_concat_export_args`]) precedes *every* `-i`: input options
///   are per-input in ffmpeg, so one whitelist before the first `-i`
///   would not cover the WAV input. The value is `file` only: both
///   inputs are regular temp files and no stdin pipe carries media here.
/// - The maps pin the first video stream (`0:v:0`) and, with a WAV, the
///   first WAV audio stream (`1:a:0`); `-c:v copy` stream-copies the
///   already-encoded video, so this stage never re-encodes picture.
/// - Audio with a WAV is AAC (`-c:a aac`) at
///   `settings.audio_bitrate_kbps`, clamped to `32..=512` kbps by
///   `clamp_audio_bitrate_kbps` -- with one mux-specific default: a
///   `0` bitrate emits `192k` (the `ExportSettings` default) instead of
///   omitting `-b:a` as [`build_ffmpeg_args`] does at `0`. Without a
///   WAV there is no audio map/codec/bitrate at all, just `-an`.
/// - Container mirrors [`build_concat_export_args`]'s tail, keyed on
///   the `output` extension (ASCII case-insensitive):
///   a `.mkv` output emits an explicit `-f matroska` before the output
///   and no `-movflags`; any other output is treated as MP4 -- muxer
///   inferred from the path, `-movflags +faststart` emitted, no `-f`
///   pair. `settings.format` is deliberately not consulted (a
///   deviation from the spec's §12 "by `settings.format`" wording; the
///   extension is what the concat tail keys on, and a caller targeting
///   MKV must therefore name the output accordingly -- a `final.partial`
///   scratch name always takes the MP4 tail).
/// - No `-progress`/`-nostats` pair is emitted, matching the sibling
///   stage builders ([`build_concat_export_args`] / the mixdown
///   builders): [`run_final_mux_stage`] waits via `Command::output`
///   and reports no per-stage progress (a deviation from the spec's
///   §12 "`-progress` included from birth" wording).
/// - Paths are copied verbatim as single `OsString` argv elements (no
///   shell, no quoting), `output` is the last element, and only
///   `settings.audio_bitrate_kbps` is read from `settings`.
///
/// Returns an **empty** `Vec` when `video` or `output` is empty, or
/// `wav` is `Some` but empty: this infallible signature has no error
/// channel, so the empty argv is the documented "nothing to run"
/// sentinel (mirroring [`build_mixdown_args`]) -- a caller must check
/// `is_empty()` and must not spawn it ([`run_final_mux_stage`] turns
/// it into a named `Err`). Pure: no filesystem, process, or
/// environment access.
pub fn build_final_mux_args(
    video: &Path,
    wav: Option<&Path>,
    output: &Path,
    settings: &ExportSettings,
) -> Vec<OsString> {
    if video.as_os_str().is_empty()
        || output.as_os_str().is_empty()
        || wav.is_some_and(|wav| wav.as_os_str().is_empty())
    {
        return Vec::new();
    }
    let mut args: Vec<OsString> = Vec::new();
    // Overwrite prompt safety, mirroring `build_concat_export_args`.
    push(&mut args, "-y");
    // T850/F1: repeated before each `-i` (per-input options), file
    // inputs only.
    push_pair(&mut args, "-protocol_whitelist", "file");
    push_pair(&mut args, "-i", video.as_os_str().to_os_string());
    if let Some(wav) = wav {
        push_pair(&mut args, "-protocol_whitelist", "file");
        push_pair(&mut args, "-i", wav.as_os_str().to_os_string());
    }
    push_pair(&mut args, "-map", "0:v:0");
    if wav.is_some() {
        push_pair(&mut args, "-map", "1:a:0");
    }
    push_pair(&mut args, "-c:v", "copy");
    if wav.is_some() {
        push_pair(&mut args, "-c:a", "aac");
        // Mux-specific default: `0` reads as the 192 kbps
        // `ExportSettings` default here (unlike `build_ffmpeg_args`,
        // which omits `-b:a` at `0`); every other value takes the
        // shared 32..=512 clamp.
        let audio_bitrate_kbps = if settings.audio_bitrate_kbps == 0 {
            192
        } else {
            clamp_audio_bitrate_kbps(settings.audio_bitrate_kbps)
        };
        push_pair(&mut args, "-b:a", format!("{audio_bitrate_kbps}k"));
    } else {
        push(&mut args, "-an");
    }
    // Container (mirror of `build_concat_export_args`'s tail, keyed on
    // the output extension): MKV forces the `matroska` muxer and takes
    // no MP4-only faststart; any other output is the MP4 case
    // (inferred muxer + faststart).
    let is_mkv = output
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("mkv"));
    if is_mkv {
        push_pair(&mut args, "-f", "matroska");
    } else {
        push_pair(&mut args, "-movflags", "+faststart");
    }
    push(&mut args, output.as_os_str().to_os_string());
    args
}

/// Run stage `'mux'` of the native export pipeline
/// (EXPORT-RUNNER-INTEGRATION-SPEC Phase 1, §3/§8): spawn `ffmpeg`
/// with the exact [`build_final_mux_args`] argv (video intermediate
/// stream-copied, optional mixdown WAV encoded to AAC) into `output`,
/// and verify the result.
///
/// Error order and naming -- every `Err` from this function is
/// prefixed `stage 'mux': ` exactly once (spec §8), wrapping the
/// underlying named error verbatim:
///
/// 1. `ffmpeg` is checked with `ffmpeg.exists()` **first** (mirroring
///    [`run_concat_stage`]), so a missing binary deterministically
///    yields `stage 'mux': ffmpeg not found: {path}` instead of a
///    platform spawn-error string. Callers must therefore pass a path
///    that exists (a bare `"ffmpeg"` resolved only via `PATH` fails
///    this check).
/// 2. The argv is built by [`build_final_mux_args`]; its empty
///    "nothing to run" sentinel (empty `video`/`output`, or a present
///    but empty `wav`) becomes a named `Err` here, before any spawn
///    is attempted.
/// 3. ffmpeg is spawned via `Command::output` with stdin nulled (so
///    an overwrite prompt gets EOF instead of hanging on a terminal);
///    a spawn failure maps to `stage 'mux': failed to spawn ffmpeg
///    program '{path}': {e}`.
/// 4. A nonzero exit maps to `stage 'mux': ffmpeg exited with
///    {status}...` carrying the last 500 bytes of stderr via
///    `editor_core::ffmpeg::stderr_tail` (empty stderr keeps the exit
///    status alone, with `(no stderr output)`).
/// 5. A zero exit is only `Ok(())` when [`check_output_file`] passes:
///    `output` exists as a non-empty regular file, else that named
///    error (which names the path) propagates wrapped.
///
/// Paths travel as `OsString` argv elements from the builder, so
/// there is no UTF-8 constraint on them. This is a blocking spawn
/// waited to completion via `Command::output`; it carries no
/// cancellation token (the Phase-1 queue integration owns cancel
/// polling, spec §7). No path through this function panics.
pub fn run_final_mux_stage(
    ffmpeg: &Path,
    video: &Path,
    wav: Option<&Path>,
    output: &Path,
    settings: &ExportSettings,
) -> Result<(), String> {
    if !ffmpeg.exists() {
        return Err(format!(
            "stage 'mux': ffmpeg not found: {}",
            ffmpeg.display()
        ));
    }
    let args = build_final_mux_args(video, wav, output, settings);
    if args.is_empty() {
        return Err(
            "stage 'mux': video, wav (when present), and output must not be empty".to_string(),
        );
    }
    let spawned = assembled_command(ffmpeg.as_os_str(), &args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| {
            format!(
                "stage 'mux': failed to spawn ffmpeg program '{}': {e}",
                ffmpeg.display()
            )
        })?;
    if !spawned.status.success() {
        let stderr = String::from_utf8_lossy(&spawned.stderr).into_owned();
        let tail = editor_core::ffmpeg::stderr_tail(&stderr, 500);
        return Err(if tail.is_empty() {
            format!(
                "stage 'mux': ffmpeg exited with {} (no stderr output)",
                spawned.status
            )
        } else {
            format!(
                "stage 'mux': ffmpeg exited with {}: {tail}",
                spawned.status
            )
        });
    }
    check_output_file(output).map_err(|e| format!("stage 'mux': {e}"))
}

/// Run stage `'loudness'` of the native export pipeline
/// (LOUDNORM-RUNNER-SPEC Phase 1, §2.3/§6.4/§8): the direct
/// two-pass loudnorm stage between the mixdown and video/mux stages.
///
/// Pass 1 measures `wav_in` via
/// `editor_core::audio_probe::measure_loudnorm`; pass 2 applies the
/// measured values via
/// `editor_core::audio_probe::apply_loudnorm_to_wav`, writing the
/// pinned 48 kHz `pcm_s16le` WAV `wav_out` that the mux stage then
/// consumes in place of the raw mixdown. On success `wav_out` exists
/// as a non-empty file (the editor-core apply runner verifies that).
///
/// Error naming -- every `Err` is prefixed `stage 'loudness': `
/// exactly once (spec §6.4/§8), wrapping the editor-core runner's
/// already-named error verbatim:
///
/// - measure failure: `stage 'loudness': measure failed: {e}`
/// - apply failure: `stage 'loudness': apply failed: {e}`
///
/// There is deliberately **no** duplicate `ffmpeg.exists()` pre-check
/// here (unlike [`run_final_mux_stage`]): both editor-core runners
/// already perform that check with their named
/// `ffmpeg not found: {path}` error, which the wrapper above carries.
/// The caller must therefore pass a **resolved, existing** ffmpeg
/// path: a bare `"ffmpeg"` fails the runners' `exists()` check even
/// when it is on `PATH` (spec §6.3 gate) -- resolving the program to
/// a path is the calling app's job before invoking this stage.
/// Non-UTF-8 `wav_in`/`wav_out` are likewise rejected pre-spawn by
/// the editor-core runners and surface wrapped as above.
///
/// Both passes are blocking editor-core spawns with no cancellation
/// token or progress callback in this signature (spec §6.4: between-
/// pass cancel checks belong to the queue integration that owns a
/// cancel flag); a cancel landing mid-pass can only take effect
/// after that audio-only pass returns. No path through this function
/// panics.
pub fn run_loudnorm_two_pass_stage(
    ffmpeg: &Path,
    wav_in: &Path,
    wav_out: &Path,
) -> Result<(), String> {
    let measured = editor_core::audio_probe::measure_loudnorm(ffmpeg, wav_in)
        .map_err(|e| format!("stage 'loudness': measure failed: {e}"))?;
    editor_core::audio_probe::apply_loudnorm_to_wav(ffmpeg, wav_in, wav_out, &measured)
        .map_err(|e| format!("stage 'loudness': apply failed: {e}"))
}

/// Probe-failure error for stage `'stabilize'` when the ffmpeg
/// build lacks either vidstab filter (mirrors the stage-'extract'
/// burn-in gate wording in [`run_native_export_with_options`], but
/// stage-named for the stage that actually needs the filters):
/// a stabilization request is never silently dropped.
const STABILIZE_UNAVAILABLE_ERROR: &str = "stage 'stabilize': stabilization unavailable \
     (ffmpeg has no 'vidstabdetect'/'vidstabtransform' filter)";

/// Whether the ffmpeg at `ffmpeg` lists BOTH vidstab filters:
/// the runtime form of [`filters_offer_vidstab`] over
/// `editor_core::ffmpeg::probe_filter_names` + `has_filter` (the
/// same names-based shape as the `subtitles` gate in
/// [`run_native_export_with_options`]). Any probe failure (missing
/// or unspawnable program, nonzero `-filters` exit) reads as
/// unavailable -- the callers turn that into
/// [`STABILIZE_UNAVAILABLE_ERROR`], never a silent skip.
fn stabilization_filters_available(ffmpeg: &Path) -> bool {
    editor_core::ffmpeg::probe_filter_names(ffmpeg).is_ok_and(|names| {
        editor_core::ffmpeg::has_filter(&names, "vidstabdetect")
            && editor_core::ffmpeg::has_filter(&names, "vidstabtransform")
    })
}

/// Absolutize `path` against the process current directory (used
/// before a spawn changes `current_dir`): absolute paths pass
/// through verbatim, and when the current directory cannot be
/// read the relative path is returned unchanged (the spawn then
/// resolves it exactly as it would have without the absolutize).
fn absolutize_against_current_dir(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|dir| dir.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    }
}

/// Run vidstab pass 1 (stage `'stabilize'`, detect): spawn `ffmpeg`
/// with the exact [`build_vidstabdetect_args`] argv for `input`
/// into the transforms file `trf`, discarding decoded frames, and
/// verify `trf` exists as a non-empty file.
///
/// Error naming mirrors [`run_concat_stage`] under the stage
/// `'stabilize'` prefix: the `ffmpeg.exists()` check runs first
/// (`stage 'stabilize': ffmpeg not found: {path}` wins over the
/// builder), the builder's empty "nothing to run" sentinel
/// becomes a named `Err`, a spawn failure and a nonzero exit
/// (last 500 bytes of stderr) are wrapped, and a zero exit still
/// verifies [`check_output_file`] on `trf`.
///
/// Path arrangement (per [`build_vidstabdetect_args`]'s docs):
/// when `trf` has both a parent directory and a file name, the
/// spawn runs with `current_dir` set to that parent and only the
/// bare file name inside the unquoted `result=` filter argument,
/// so a temp path containing spaces can never corrupt the
/// filtergraph; `input` is absolutized first so a relative input
/// keeps resolving against the caller's directory. A `trf`
/// without a parent/file-name pair is passed through verbatim
/// with no directory change.
pub fn run_vidstab_detect_stage(
    ffmpeg: &Path,
    input: &Path,
    trf: &Path,
    settings: &VidstabSettings,
) -> Result<(), String> {
    if !ffmpeg.exists() {
        return Err(format!(
            "stage 'stabilize': ffmpeg not found: {}",
            ffmpeg.display()
        ));
    }
    let parent = trf.parent().filter(|parent| !parent.as_os_str().is_empty());
    let bare_name = trf.file_name().filter(|name| !name.is_empty());
    let (input_arg, trf_arg, work_dir) = match (parent, bare_name) {
        (Some(parent), Some(bare_name)) => (
            absolutize_against_current_dir(input),
            PathBuf::from(bare_name),
            Some(parent.to_path_buf()),
        ),
        _ => (input.to_path_buf(), trf.to_path_buf(), None),
    };
    let args = build_vidstabdetect_args(&input_arg, &trf_arg, settings);
    if args.is_empty() {
        return Err(
            "stage 'stabilize': vidstabdetect input and transforms paths must not be \
             empty and must be representable in a filter argument"
                .to_string(),
        );
    }
    let mut command = assembled_command(ffmpeg.as_os_str(), &args);
    command.stdin(Stdio::null());
    if let Some(work_dir) = &work_dir {
        command.current_dir(work_dir);
    }
    let spawned = command.output().map_err(|e| {
        format!(
            "stage 'stabilize': failed to spawn ffmpeg program '{}': {e}",
            ffmpeg.display()
        )
    })?;
    if !spawned.status.success() {
        let stderr = String::from_utf8_lossy(&spawned.stderr).into_owned();
        let tail = editor_core::ffmpeg::stderr_tail(&stderr, 500);
        return Err(if tail.is_empty() {
            format!(
                "stage 'stabilize': ffmpeg exited with {} (no stderr output)",
                spawned.status
            )
        } else {
            format!(
                "stage 'stabilize': ffmpeg exited with {}: {tail}",
                spawned.status
            )
        });
    }
    check_output_file(trf).map_err(|e| format!("stage 'stabilize': {e}"))
}

/// Run vidstab pass 2 as a standalone encode (stage `'stabilize'`,
/// transform): spawn `ffmpeg` with the exact
/// [`build_vidstabtransform_args`] argv -- decode `input`, apply
/// [`vidstabtransform_filter`] for the pass-1 `trf`, encode the
/// stabilized intermediate `output` -- and verify `output`.
///
/// Error naming and order mirror [`run_vidstab_detect_stage`]
/// under the same stage `'stabilize'` prefix (exists-check first,
/// then the builder's empty sentinel as a named `Err`, then spawn
/// / nonzero-exit wrapping, then [`check_output_file`]).
pub fn run_vidstab_transform_stage(
    ffmpeg: &Path,
    input: &Path,
    trf: &Path,
    output: &Path,
    settings: &VidstabSettings,
) -> Result<(), String> {
    if !ffmpeg.exists() {
        return Err(format!(
            "stage 'stabilize': ffmpeg not found: {}",
            ffmpeg.display()
        ));
    }
    let args = build_vidstabtransform_args(input, trf, output, settings);
    if args.is_empty() {
        return Err(
            "stage 'stabilize': vidstabtransform input, transforms, and output paths \
             must not be empty and must be representable in a filter argument"
                .to_string(),
        );
    }
    let spawned = assembled_command(ffmpeg.as_os_str(), &args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| {
            format!(
                "stage 'stabilize': failed to spawn ffmpeg program '{}': {e}",
                ffmpeg.display()
            )
        })?;
    if !spawned.status.success() {
        let stderr = String::from_utf8_lossy(&spawned.stderr).into_owned();
        let tail = editor_core::ffmpeg::stderr_tail(&stderr, 500);
        return Err(if tail.is_empty() {
            format!(
                "stage 'stabilize': ffmpeg exited with {} (no stderr output)",
                spawned.status
            )
        } else {
            format!(
                "stage 'stabilize': ffmpeg exited with {}: {tail}",
                spawned.status
            )
        });
    }
    check_output_file(output).map_err(|e| format!("stage 'stabilize': {e}"))
}

/// Shared core of [`run_stabilization_prepare_stage`] and its
/// observed sibling: probe-gate, then per effected clip
/// (stabilization `Some`) run detect + transform into the temp
/// intermediates named by `temp`, returning the specs with each
/// effected clip's `source` rewritten at its intermediate
/// (`stabilized-{index}.mp4`); every other field is unchanged, so
/// the concat stage's `trim=start=in:end=out` still selects the
/// same frames (the transform preserves frame count/order).
/// Both passes run over the WHOLE source file (the pinned
/// builders take no trim): alignment is exact, at the cost of
/// decoding/encoding frames outside the clip's trim -- the
/// documented P0 shape; a trimmed detect/transform is a builder
/// change, not a runner change. With no effected clips this is a
/// pure clone `Ok` -- no probe spawn, no ffmpeg spawn -- exactly
/// the unstabilized fast path. `observer` (observed sibling only)
/// receives coarse `0.0` / `0.5` (after the detect loop) / `1.0`
/// fractions and is cancel-polled before the probe, between
/// clips, between the loops, and before return; a cancel landing
/// inside a blocking pass takes effect only after it returns
/// (the loudness-observed precedent).
fn run_stabilization_prepare_core(
    ffmpeg: &Path,
    clips: &[ExportClipSpec],
    temp: &TempExportDir,
    observer: Option<&StageObserver>,
) -> Result<Vec<ExportClipSpec>, String> {
    let is_cancelled = |observer: &Option<&StageObserver>| {
        observer.is_some_and(|observer| observer.is_cancelled())
    };
    if is_cancelled(&observer) {
        return Err(STAGE_CANCELLED_ERROR.to_string());
    }
    if let Some(observer) = observer {
        (observer.progress)(0.0);
    }
    let effected: Vec<usize> = clips
        .iter()
        .enumerate()
        .filter(|(_, clip)| clip.stabilization.is_some())
        .map(|(index, _)| index)
        .collect();
    if effected.is_empty() {
        if let Some(observer) = observer {
            (observer.progress)(1.0);
        }
        return Ok(clips.to_vec());
    }
    if !stabilization_filters_available(ffmpeg) {
        return Err(STABILIZE_UNAVAILABLE_ERROR.to_string());
    }
    let mut prepared = clips.to_vec();
    // Pass 1 (detect) for every effected clip, then pass 2
    // (transform) for every effected clip: each `.trf` is complete
    // on disk before any transform reads it, and a failure stops
    // the job before any half-stabilized spec set reaches stage
    // 'video' (the temp tree is dropped by the caller).
    for &index in &effected {
        if is_cancelled(&observer) {
            return Err(STAGE_CANCELLED_ERROR.to_string());
        }
        let Some(settings) = prepared[index].stabilization else {
            continue;
        };
        run_vidstab_detect_stage(
            ffmpeg,
            &prepared[index].source,
            &temp.stabilization_trf_path(index),
            &settings,
        )?;
    }
    if let Some(observer) = observer {
        (observer.progress)(0.5);
    }
    for &index in &effected {
        if is_cancelled(&observer) {
            return Err(STAGE_CANCELLED_ERROR.to_string());
        }
        let Some(settings) = prepared[index].stabilization else {
            continue;
        };
        let intermediate = temp.stabilized_clip_path(index);
        run_vidstab_transform_stage(
            ffmpeg,
            &prepared[index].source,
            &temp.stabilization_trf_path(index),
            &intermediate,
            &settings,
        )?;
        prepared[index].source = intermediate;
    }
    if is_cancelled(&observer) {
        return Err(STAGE_CANCELLED_ERROR.to_string());
    }
    if let Some(observer) = observer {
        (observer.progress)(1.0);
    }
    Ok(prepared)
}

/// Run stage `'stabilize'` of the native export pipeline
/// (MIGRATION 3.5.5): prepare stabilized intermediates for every
/// clip whose [`ExportClipSpec::stabilization`] is `Some` and
/// return the spec slice stage `'video'` should consume (see the
/// shared core's docs for the probe gate, the whole-source shape,
/// and the no-effected-clips no-op). Every failure is already
/// stage `'stabilize'`-prefixed exactly once (probe failure is
/// the stabilization-unavailable error; the pass runners prefix
/// theirs).
pub fn run_stabilization_prepare_stage(
    ffmpeg: &Path,
    clips: &[ExportClipSpec],
    temp: &TempExportDir,
) -> Result<Vec<ExportClipSpec>, String> {
    run_stabilization_prepare_core(ffmpeg, clips, temp, None)
}

/// Cancellation error returned by every observed stage runner, bare and
/// deliberately *not* stage-prefixed: EXPORT-RUNNER-INTEGRATION-SPEC §8
/// lists `export cancelled` with "[no prefix; §7]", and §7 names
/// `Err(EXPORT_CANCELLED_ERROR)` -- the queue layer's constant
/// (`crate::export_queue::EXPORT_CANCELLED_ERROR`, the same string).
/// Every other observed-stage error carries the `stage '{name}': `
/// prefix exactly once (§8); cancellation is the one exception.
pub(crate) const STAGE_CANCELLED_ERROR: &str = "export cancelled";

/// Per-stage progress + cancellation observer for the observed stage
/// runners (EXPORT-RUNNER-INTEGRATION-SPEC §6/§7).
///
/// `progress` receives *stage-local* fractions in `0.0..=1.0`,
/// monotonically non-decreasing within one stage call: mapping a
/// stage-local fraction onto the whole-job percent (stage weighting /
/// renormalisation, spec §6) is the queue layer's job, not the stage
/// runner's. `cancelled` is the job's shared flag: a stage checks it
/// before spawning, between passes (loudness), and at every ≤50 ms
/// poll while ffmpeg runs; the dialog/queue sets it, the stage only
/// reads it.
#[derive(Clone)]
pub struct StageObserver {
    /// Stage-local progress callback (`0.0..=1.0`).
    pub progress: Arc<dyn Fn(f32) + Send + Sync>,
    /// Shared cancellation flag (`true` = cancel at the next check).
    pub cancelled: Arc<AtomicBool>,
}

impl StageObserver {
    /// Observer from an explicit progress callback and cancellation flag
    /// (typically the queue runner's shared `Arc<AtomicBool>`).
    pub fn new(
        progress: Arc<dyn Fn(f32) + Send + Sync>,
        cancelled: Arc<AtomicBool>,
    ) -> Self {
        Self {
            progress,
            cancelled,
        }
    }

    /// Observer that reports nothing and is never cancelled: the
    /// "no progress possible" stand-in for callers holding
    /// `&StageObserver` slots they do not want to drive.
    pub fn noop() -> Self {
        Self {
            progress: Arc::new(|_fraction: f32| {}),
            cancelled: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Whether cancellation has been requested on this observer.
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

/// Parse the media time out of one ffmpeg `-progress` `key=value` line,
/// in microseconds: `out_time_us=<N>` verbatim, or
/// `out_time=HH:MM:SS.ffffff` converted (fraction padded/truncated to
/// six digits -- ffmpeg emits six).
///
/// Pure. Keys must sit at a token boundary (start of line or after
/// whitespace), as in [`parse_progress_line`], so `xout_time_us=` and
/// the distinct `out_time_ms=` key never match. Junk (`out_time_us=N/A`,
/// non-numeric text), malformed times (missing fields, minutes/seconds
/// `>= 60`), overflow, and *negative* values (`out_time_us=-5`,
/// `out_time=-00:00:01.000000`) all yield `None` -- a negative media
/// time is not a progress sample, unlike the stats-line parser's
/// clamp-to-zero in [`parse_ffmpeg_time_token`].
pub fn parse_progress_time_us(line: &str) -> Option<u64> {
    if let Some(number) = extract_number_after_key(line, "out_time_us=") {
        if let Ok(value) = number.parse::<u64>() {
            return Some(value);
        }
        // Present but unparseable (negative, decimal, overflow): fall
        // through to the `out_time=` spelling, which cannot match an
        // `out_time_us=` line, so this still yields `None`.
    }
    let token = extract_token_after_key(line, "out_time=")?;
    parse_progress_hms_to_us(token)
}

/// `HH:MM:SS[.fraction]` -> microseconds for [`parse_progress_time_us`]:
/// checked arithmetic throughout, any `-`, missing field, non-digit, or
/// `>= 60` minutes/seconds is `None`.
fn parse_progress_hms_to_us(token: &str) -> Option<u64> {
    if token.starts_with('-') {
        return None;
    }
    let mut fields = token.split(':');
    let hours: u64 = fields.next()?.parse().ok()?;
    let minutes: u64 = fields.next()?.parse().ok()?;
    let sec_field = fields.next()?;
    if fields.next().is_some() || minutes >= 60 {
        return None;
    }
    let (sec_int, fraction) = match sec_field.split_once('.') {
        Some((int, frac)) => (int, frac),
        None => (sec_field, ""),
    };
    if sec_int.is_empty()
        || !sec_int.bytes().all(|b| b.is_ascii_digit())
        || !fraction.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let seconds: u64 = sec_int.parse().ok()?;
    if seconds >= 60 {
        return None;
    }
    let fraction_us: u64 = if fraction.is_empty() {
        0
    } else {
        let mut padded = fraction.to_string();
        while padded.len() < 6 {
            padded.push('0');
        }
        padded.truncate(6);
        padded.parse().ok()?
    };
    hours
        .checked_mul(3_600_000_000)?
        .checked_add(minutes.checked_mul(60_000_000)?)?
        .checked_add(seconds.checked_mul(1_000_000)?)?
        .checked_add(fraction_us)
}

/// Stage-local progress fraction for a media time (spec §6): clamped to
/// `0.0..=1.0`, and `0.0` when `duration_sec` is non-positive or
/// non-finite (no usable denominator -- notably, never a jump to 1).
pub(crate) fn progress_fraction(time_us: u64, duration_sec: f64) -> f32 {
    if !duration_sec.is_finite() || duration_sec <= 0.0 {
        return 0.0;
    }
    ((time_us as f64 / (duration_sec * 1_000_000.0)).clamp(0.0, 1.0)) as f32
}

/// Insert `-progress pipe:2 -nostats` immediately before the last argv
/// element (the output) unless a `-progress` element is already
/// present, in which case `args` is returned unchanged (spec §6/§13.9:
/// builders put the output last as a single element; their own goldens
/// stay untouched because this helper runs only on the spawn path).
/// Pure; `output` is the expected last element, used to give an empty
/// `args` a well-formed shape. A `-progress` sitting in the last slot
/// itself (an output literally named `-progress`) does not count as
/// already-present.
pub(crate) fn insert_progress_args(args: &[OsString], output: &OsStr) -> Vec<OsString> {
    let mut out = args.to_vec();
    let scan_len = out.len().saturating_sub(1);
    if out[..scan_len]
        .iter()
        .any(|arg| arg.as_os_str() == OsStr::new("-progress"))
    {
        return out;
    }
    let pair = [
        OsString::from("-progress"),
        OsString::from("pipe:2"),
        OsString::from("-nostats"),
    ];
    if out.is_empty() {
        out.extend(pair);
        out.push(output.to_os_string());
        return out;
    }
    // Precondition (documented on the builders and checked by
    // `spawn_with_progress`): the last element is the output, so the
    // pair goes immediately before it and the output stays last.
    let insert_at = out.len() - 1;
    for (offset, arg) in pair.into_iter().enumerate() {
        out.insert(insert_at + offset, arg);
    }
    out
}

/// Report `line`'s progress sample (if any) to `observer`, only when it
/// increases on the last fraction sent for this stage (spec §6
/// monotonic guard against out-of-order `out_time=` jitter).
fn emit_stage_progress(
    line: &str,
    observer: &StageObserver,
    duration_sec: f64,
    last_sent: &mut f32,
) {
    if let Some(time_us) = parse_progress_time_us(line) {
        let fraction = progress_fraction(time_us, duration_sec);
        if fraction > *last_sent {
            *last_sent = fraction;
            (observer.progress)(fraction);
        }
    }
}

/// Spawn `ffmpeg` with `args_without_progress` (plus the `-progress`
/// pair from [`insert_progress_args`]) and poll it to completion,
/// reporting stage-local progress and honouring cancellation
/// (EXPORT-RUNNER-INTEGRATION-SPEC §6/§7). Shared spawn mechanics for
/// the observed concat/mux/mixdown stages.
///
/// Contract (checked, never panics):
/// - cancellation is checked before the argv shape check and before
///   spawning, then at every ≤50 ms poll: kill + reap + join the
///   stderr reader, then [`STAGE_CANCELLED_ERROR`] (bare, §8). There
///   is no deadline/timeout -- cancellation is the only stop.
/// - `output_hint` must be the last argv element (every builder here
///   guarantees output-last); a mismatch is a stage-named internal
///   `Err`, not a guessed splice.
/// - stdin/stdout are nulled, stderr is piped to a reader thread that
///   forwards each line over a channel (progress) and retains the
///   lines for the error tail, so a full pipe cannot deadlock the
///   child. Polling drains the channel non-blockingly; a progress
///   sample is reported only when it increases (see
///   [`emit_stage_progress`]).
/// - spawn failure maps to the sibling runners' wording,
///   `stage '{stage_name}': failed to spawn ffmpeg program '{path}': {e}`;
///   a nonzero exit maps to `stage '{stage_name}': ffmpeg exited with
///   {status}...` carrying the last 500 bytes of stderr via
///   `editor_core::ffmpeg::stderr_tail` on the joined reader lines
///   (`(no stderr output)` when empty); a `try_wait` failure maps to a
///   stage-named failed-to-wait error after a best-effort kill/reap.
/// - success still verifies `output_hint` with [`check_output_file`],
///   wrapped in the stage prefix: a zero exit that wrote nothing is a
///   failure, not a completed stage.
pub(crate) fn spawn_with_progress(
    ffmpeg: &Path,
    args_without_progress: &[OsString],
    output_hint: &Path,
    observer: &StageObserver,
    duration_sec: f64,
    stage_name: &str,
) -> Result<(), String> {
    if observer.is_cancelled() {
        return Err(STAGE_CANCELLED_ERROR.to_string());
    }
    if !args_without_progress
        .last()
        .is_some_and(|last| last.as_os_str() == output_hint.as_os_str())
    {
        return Err(format!(
            "stage '{stage_name}': internal error: ffmpeg output '{}' is not the \
             last argv element (builders guarantee output last)",
            output_hint.display()
        ));
    }
    let args = insert_progress_args(args_without_progress, output_hint.as_os_str());
    let mut command = assembled_command(ffmpeg.as_os_str(), &args);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW, like `audio_mixdown::run_mixdown_stage`:
        // a console-less GUI process must not flash a terminal.
        command.creation_flags(0x0800_0000);
    }
    let mut child = command.spawn().map_err(|e| {
        format!(
            "stage '{stage_name}': failed to spawn ffmpeg program '{}': {e}",
            ffmpeg.display()
        )
    })?;
    let stderr: Box<dyn Read + Send> = match child.stderr.take() {
        Some(stderr) => Box::new(stderr),
        None => Box::new(std::io::empty()),
    };
    let (tx, rx) = mpsc::channel::<String>();
    let mut reader_handle = Some(std::thread::spawn(move || {
        let mut reader = BufReader::new(stderr);
        let mut lines: Vec<String> = Vec::new();
        loop {
            let mut raw = String::new();
            match reader.read_line(&mut raw) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let owned = raw.trim_end_matches(&['\n', '\r'][..]);
                    // Mirror `drain_stderr`: one `\n` line can carry
                    // several `\r`-separated updates.
                    for segment in owned.split('\r').filter(|segment| !segment.is_empty()) {
                        let segment = segment.to_string();
                        let _ = tx.send(segment.clone());
                        lines.push(segment);
                    }
                }
            }
        }
        lines
    }));
    let mut last_sent = -1.0f32;
    loop {
        if observer.is_cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            if let Some(handle) = reader_handle.take() {
                let _ = handle.join();
            }
            return Err(STAGE_CANCELLED_ERROR.to_string());
        }
        while let Ok(line) = rx.try_recv() {
            emit_stage_progress(&line, observer, duration_sec, &mut last_sent);
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                let lines = reader_handle
                    .take()
                    .and_then(|handle| handle.join().ok())
                    .unwrap_or_default();
                while let Ok(line) = rx.try_recv() {
                    emit_stage_progress(&line, observer, duration_sec, &mut last_sent);
                }
                if observer.is_cancelled() {
                    return Err(STAGE_CANCELLED_ERROR.to_string());
                }
                if status.success() {
                    return check_output_file(output_hint)
                        .map_err(|e| format!("stage '{stage_name}': {e}"));
                }
                let tail = editor_core::ffmpeg::stderr_tail(&lines.join("\n"), 500);
                return Err(if tail.is_empty() {
                    format!(
                        "stage '{stage_name}': ffmpeg exited with {status} (no stderr output)"
                    )
                } else {
                    format!("stage '{stage_name}': ffmpeg exited with {status}: {tail}")
                });
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                if let Some(handle) = reader_handle.take() {
                    let _ = handle.join();
                }
                return Err(format!(
                    "stage '{stage_name}': failed to wait for ffmpeg program '{}': {e}",
                    ffmpeg.display()
                ));
            }
        }
    }
}

/// Observed variant of [`run_concat_stage`] (stage `'video'`,
/// EXPORT-RUNNER-INTEGRATION-SPEC §6/§7): same exists-check-first order
/// and stage-named errors as the plain runner, but ffmpeg is spawned
/// through [`spawn_with_progress`], so `observer` receives stage-local
/// progress fractions (`out_time` over `duration_sec`) and setting
/// `observer.cancelled` kills and reaps the child at the next poll.
///
/// Cancellation is checked first: a pre-set flag yields the bare
/// [`STAGE_CANCELLED_ERROR`] with no spawn and no output file (spec §7:
/// before spawn / between stages). The plain [`run_concat_stage`] is
/// deliberately unchanged -- its error strings are golden-pinned -- so
/// this variant duplicates its exists/builder prefix rather than
/// delegating through a noop observer (accepted tradeoff).
pub fn run_concat_stage_observed(
    ffmpeg: &Path,
    clips: &[ExportClipSpec],
    output: &Path,
    observer: &StageObserver,
    duration_sec: f64,
) -> Result<(), String> {
    if observer.is_cancelled() {
        return Err(STAGE_CANCELLED_ERROR.to_string());
    }
    if !ffmpeg.exists() {
        return Err(format!(
            "stage 'video': ffmpeg not found: {}",
            ffmpeg.display()
        ));
    }
    let args =
        build_concat_export_args(clips, output).map_err(|e| format!("stage 'video': {e}"))?;
    spawn_with_progress(ffmpeg, &args, output, observer, duration_sec, "video")
}

/// Caption-burn-in variant of [`run_concat_stage_observed`]
/// (stage `'video'`): same cancellation-first, exists-check-next
/// order and stage-named errors as the observed plain runner, but
/// the argv is built by [`build_concat_export_args_with_burnin`]
/// with `burn_in_ass` threaded through (`None` spawns exactly the
/// observed plain runner's argv). A pre-set cancel flag yields the
/// bare [`STAGE_CANCELLED_ERROR`] before any spawn, exactly as in
/// [`run_concat_stage_observed`]; like its plain sibling
/// [`run_concat_stage_with_burnin`] it does not probe for the
/// `subtitles` filter (the wrapper/dialog gates own that).
pub fn run_concat_stage_observed_with_burnin(
    ffmpeg: &Path,
    clips: &[ExportClipSpec],
    output: &Path,
    burn_in_ass: Option<&Path>,
    observer: &StageObserver,
    duration_sec: f64,
) -> Result<(), String> {
    if observer.is_cancelled() {
        return Err(STAGE_CANCELLED_ERROR.to_string());
    }
    if !ffmpeg.exists() {
        return Err(format!(
            "stage 'video': ffmpeg not found: {}",
            ffmpeg.display()
        ));
    }
    let args = build_concat_export_args_with_burnin(clips, output, burn_in_ass)
        .map_err(|e| format!("stage 'video': {e}"))?;
    spawn_with_progress(ffmpeg, &args, output, observer, duration_sec, "video")
}

/// LUT+burn-in variant of [`run_concat_stage_observed_with_burnin`]
/// (stage `'video'`, T2551): same cancellation-first,
/// exists-check-next order and stage-named errors, but the argv
/// is built by [`build_concat_export_args_with_lut_burnin`] with
/// `lut_segment` (verbatim; `None` the identity case) and
/// `burn_in_ass` threaded through -- `None`/`None` spawns exactly
/// the observed plain runner's argv and burn-in-only is the
/// observed burn-in runner's argv. A pre-set cancel flag yields
/// the bare [`STAGE_CANCELLED_ERROR`] before the exists-check,
/// the builder, and any spawn, exactly as in
/// [`run_concat_stage_observed_with_burnin`]; the built argv is
/// spawned through [`spawn_with_progress`] under stage name
/// `"video"`. Like its burn-in sibling it probes for neither
/// filter: LUT-segment resolution (from
/// `crate::color::lut_export_filter_chain_for_path`) and the
/// `lut3d`/`subtitles` probe gates are the caller's (the export
/// queue's pre-stage validation), never this runner's.
pub fn run_concat_stage_observed_with_lut_burnin(
    ffmpeg: &Path,
    clips: &[ExportClipSpec],
    output: &Path,
    lut_segment: Option<&str>,
    burn_in_ass: Option<&Path>,
    observer: &StageObserver,
    duration_sec: f64,
) -> Result<(), String> {
    if observer.is_cancelled() {
        return Err(STAGE_CANCELLED_ERROR.to_string());
    }
    if !ffmpeg.exists() {
        return Err(format!(
            "stage 'video': ffmpeg not found: {}",
            ffmpeg.display()
        ));
    }
    let args = build_concat_export_args_with_lut_burnin(clips, output, lut_segment, burn_in_ass)
        .map_err(|e| format!("stage 'video': {e}"))?;
    spawn_with_progress(ffmpeg, &args, output, observer, duration_sec, "video")
}

/// Observed Model-B xfade variant of [`run_concat_stage_observed`]
/// (stage `'video'`, T2462): same cancellation-first,
/// exists-check-next order and stage-named errors, but the argv is
/// built by [`build_xfade_export_args`] for `clips` + `joins` (an
/// all-`None` `joins` spawns exactly the observed concat argv by
/// delegation). The queue's native runner selects this runner
/// when [`xfade_joins_active`] holds for the plan, and
/// [`run_concat_stage_observed`] otherwise, so cuts-only exports
/// keep their byte-identical observed path.
pub fn run_xfade_stage_observed(
    ffmpeg: &Path,
    clips: &[ExportClipSpec],
    joins: &[Option<XfadeJoin>],
    output: &Path,
    observer: &StageObserver,
    duration_sec: f64,
) -> Result<(), String> {
    if observer.is_cancelled() {
        return Err(STAGE_CANCELLED_ERROR.to_string());
    }
    if !ffmpeg.exists() {
        return Err(format!(
            "stage 'video': ffmpeg not found: {}",
            ffmpeg.display()
        ));
    }
    let args =
        build_xfade_export_args(clips, joins, output).map_err(|e| format!("stage 'video': {e}"))?;
    spawn_with_progress(ffmpeg, &args, output, observer, duration_sec, "video")
}

/// LUT+burn-in observed variant of [`run_xfade_stage_observed`]
/// (stage `'video'`, T2551; the observed xfade form did not exist
/// before this runner -- only the plain sync
/// [`run_xfade_stage_with_lut_burnin`] and the plain observed
/// [`run_xfade_stage_observed`]): same cancellation-first,
/// exists-check-next order and stage-named errors as the observed
/// plain runner, but the argv is built by
/// [`build_xfade_export_args_with_lut_burnin`] for `clips` +
/// `joins` with `lut_segment` (verbatim; `None` the identity
/// case) and `burn_in_ass` threaded through -- `None`/`None`
/// spawns exactly [`run_xfade_stage_observed`]'s argv (an
/// all-`None` `joins` keeps the observed concat argv by the
/// builder's delegation). A pre-set cancel flag yields the bare
/// [`STAGE_CANCELLED_ERROR`] before any spawn; the built argv is
/// spawned through [`spawn_with_progress`] under stage name
/// `"video"`. Like the other LUT runners it resolves and
/// probe-gates nothing itself (the export queue's pre-stage LUT
/// validation owns segment resolution and the `lut3d` probe).
pub fn run_xfade_stage_observed_with_lut_burnin(
    ffmpeg: &Path,
    clips: &[ExportClipSpec],
    joins: &[Option<XfadeJoin>],
    output: &Path,
    lut_segment: Option<&str>,
    burn_in_ass: Option<&Path>,
    observer: &StageObserver,
    duration_sec: f64,
) -> Result<(), String> {
    if observer.is_cancelled() {
        return Err(STAGE_CANCELLED_ERROR.to_string());
    }
    if !ffmpeg.exists() {
        return Err(format!(
            "stage 'video': ffmpeg not found: {}",
            ffmpeg.display()
        ));
    }
    let args = build_xfade_export_args_with_lut_burnin(
        clips,
        joins,
        output,
        lut_segment,
        burn_in_ass,
    )
    .map_err(|e| format!("stage 'video': {e}"))?;
    spawn_with_progress(ffmpeg, &args, output, observer, duration_sec, "video")
}

/// Observed variant of [`run_final_mux_stage`] (stage `'mux'`,
/// EXPORT-RUNNER-INTEGRATION-SPEC §6/§7): same exists-check-first order
/// and stage-named errors as the plain runner, but spawned through
/// [`spawn_with_progress`] for `observer` progress (stage-local
/// fraction of `duration_sec`) and cancellation. The mux stage
/// stream-copies video, so its parent process is near-instant and
/// mostly reports endpoints/cancellation (spec §6).
///
/// Cancellation is checked first (bare [`STAGE_CANCELLED_ERROR`], no
/// spawn, no output); the plain [`run_final_mux_stage`] is deliberately
/// unchanged (golden-pinned errors), so the prefix logic is duplicated
/// here rather than delegated through a noop observer.
pub fn run_final_mux_stage_observed(
    ffmpeg: &Path,
    video: &Path,
    wav: Option<&Path>,
    output: &Path,
    settings: &ExportSettings,
    observer: &StageObserver,
    duration_sec: f64,
) -> Result<(), String> {
    if observer.is_cancelled() {
        return Err(STAGE_CANCELLED_ERROR.to_string());
    }
    if !ffmpeg.exists() {
        return Err(format!(
            "stage 'mux': ffmpeg not found: {}",
            ffmpeg.display()
        ));
    }
    let args = build_final_mux_args(video, wav, output, settings);
    if args.is_empty() {
        return Err(
            "stage 'mux': video, wav (when present), and output must not be empty".to_string(),
        );
    }
    spawn_with_progress(ffmpeg, &args, output, observer, duration_sec, "mux")
}

/// Observed variant of [`run_loudnorm_two_pass_stage`] (stage
/// `'loudness'`, EXPORT-RUNNER-INTEGRATION-SPEC §6/§7): the editor-core
/// measure/apply runners take no observer, so both passes remain
/// blocking calls and cancellation can only land *between* them --
/// checked before measure, between passes, and after apply (a cancel
/// after apply still reports cancellation even though `wav_out` was
/// written; the caller's temp-dir cleanup owns the file). There is no
/// within-pass progress: this function reports coarse stage-local
/// fractions -- `0.0` on entry, `0.5` after measure, `1.0` after apply
/// -- and the queue layer maps that slice onto the whole-job percent
/// (spec §6). A pre-set cancel flag yields the bare
/// [`STAGE_CANCELLED_ERROR`] before any progress or spawn. Error
/// wrapping is otherwise exactly the plain runner's.
pub fn run_loudnorm_two_pass_stage_observed(
    ffmpeg: &Path,
    wav_in: &Path,
    wav_out: &Path,
    observer: &StageObserver,
) -> Result<(), String> {
    if observer.is_cancelled() {
        return Err(STAGE_CANCELLED_ERROR.to_string());
    }
    (observer.progress)(0.0);
    let measured = editor_core::audio_probe::measure_loudnorm(ffmpeg, wav_in)
        .map_err(|e| format!("stage 'loudness': measure failed: {e}"))?;
    if observer.is_cancelled() {
        return Err(STAGE_CANCELLED_ERROR.to_string());
    }
    (observer.progress)(0.5);
    editor_core::audio_probe::apply_loudnorm_to_wav(ffmpeg, wav_in, wav_out, &measured)
        .map_err(|e| format!("stage 'loudness': apply failed: {e}"))?;
    if observer.is_cancelled() {
        return Err(STAGE_CANCELLED_ERROR.to_string());
    }
    (observer.progress)(1.0);
    Ok(())
}

/// Observed variant of [`run_stabilization_prepare_stage`] (stage
/// `'stabilize'`, EXPORT-RUNNER-INTEGRATION-SPEC §6/§7 shape): the
/// detect/transform pass runners are blocking `Command::output`
/// spawns with no observer, so -- exactly like the loudness
/// observed runner -- cancellation lands only at the core's
/// checks (before the probe, between clips, between the detect
/// and transform loops; a cancel after the last transform still
/// reports cancellation even though intermediates were written;
/// the caller's temp-dir cleanup owns them). A pre-set cancel
/// flag yields the bare [`STAGE_CANCELLED_ERROR`] before any
/// probe or spawn. Progress is the core's coarse `0.0` / `0.5` /
/// `1.0`; with no effected clips the stage reports `0.0` then
/// `1.0` and spawns nothing (the queue only schedules this stage
/// when a clip is effected, but direct callers get the same
/// no-op).
pub fn run_stabilization_prepare_stage_observed(
    ffmpeg: &Path,
    clips: &[ExportClipSpec],
    temp: &TempExportDir,
    observer: &StageObserver,
) -> Result<Vec<ExportClipSpec>, String> {
    run_stabilization_prepare_core(ffmpeg, clips, temp, Some(observer))
}

/// Per-process counter making temp export directory names unique within
/// a run (combined with the pid and the sanitized job label; mirrors the
/// `TEMP_OUTPUT_COUNTER` pattern in `whisper_sidecar.rs`).
static TEMP_EXPORT_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Sanitize a job label for use as the single label component of a temp
/// export directory name: ASCII alphanumerics, `-` and `_` pass through,
/// every other character (path separators, `.`, `:`, whitespace, ...)
/// becomes `-`, so a label such as `../../etc` can never escape the temp
/// dir or split into nested components. An empty label maps to `"job"`.
fn sanitize_temp_label(label: &str) -> String {
    let sanitized: String = label
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '-'
            }
        })
        .collect();
    if sanitized.is_empty() {
        "job".to_string()
    } else {
        sanitized
    }
}

/// Job-unique temp directory guard for one native export
/// (EXPORT-RUNNER-INTEGRATION-SPEC Phase 1, §3/§5): owns
/// `std::env::temp_dir()/openreel-export-{label}-{pid}-{counter}` and
/// removes the whole tree when dropped.
///
/// The stage runners write only inside this directory:
///
/// ```text
/// mixdown.wav      stage 'mixdown' output (absent if video-only)
/// loudnorm.wav     stage 'loudness' output (when loudnorm runs)
/// video.mp4|mkv    stage 'video' output (extension from the format)
/// final.partial    stage 'mux' output, promoted by `finish`
/// captioned.partial stage 'sei' output (only when it runs)
/// captions.ass     Phase 3 only (§10)
/// ```
///
/// (spec §5 layout; `loudnorm.wav` is the LOUDNORM-RUNNER-SPEC stage
/// `'loudness'` intermediate in the same directory). Move the guard into
/// the export worker closure so every terminal path (success, stage
/// error, cancel, unwind) funnels through `Drop`; the caller must have
/// killed+waited the stage child and joined its stderr reader before the
/// drop, or Windows may briefly hold handles that block removal (§5).
/// There is deliberately no keep-on-drop/debug escape hatch: the spec's
/// `Drop` cleanup is unconditional.
#[derive(Debug)]
pub struct TempExportDir {
    path: PathBuf,
}

impl TempExportDir {
    /// Create a fresh job-unique temp export directory named
    /// `openreel-export-{sanitized_label}-{pid}-{counter}` under
    /// `std::env::temp_dir()`, where `{counter}` is a process-wide
    /// `AtomicU64` (pid + counter make collisions across concurrent
    /// jobs/processes impossible without a `tempfile` dependency, spec
    /// §5) and the label passes through the sanitizer documented on
    /// `sanitize_temp_label`.
    ///
    /// Creates the directory with `fs::create_dir_all`; an IO failure is
    /// a named `Err` carrying the directory path and the io error.
    pub fn create(job_label: &str) -> Result<Self, String> {
        let counter = TEMP_EXPORT_COUNTER.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "openreel-export-{}-{}-{}",
            sanitize_temp_label(job_label),
            std::process::id(),
            counter
        ));
        fs::create_dir_all(&path).map_err(|e| {
            format!("failed to create temp export dir '{}': {e}", path.display())
        })?;
        Ok(Self { path })
    }

    /// The owned temp directory path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Stage `'mixdown'` output (`mixdown.wav`, spec §3/§5); absent when
    /// the export is video-only. The guard only names the path -- the
    /// mixdown stage creates the file.
    pub fn wav_path(&self) -> PathBuf {
        self.path.join("mixdown.wav")
    }

    /// Stage `'loudness'` two-pass output (`loudnorm.wav`,
    /// LOUDNORM-RUNNER-SPEC §2.3/§6.4): the normalized WAV the mux stage
    /// consumes in place of [`Self::wav_path`]. Dies with the directory.
    pub fn loudnorm_wav_path(&self) -> PathBuf {
        self.path.join("loudnorm.wav")
    }

    /// Stage `'video'` output for the default MP4 container
    /// (`video.mp4`, spec §3/§5). For MKV use
    /// [`Self::video_path_for_format`] -- the spec layout is
    /// `video.mp4|mkv` with the extension from the export format.
    pub fn video_path(&self) -> PathBuf {
        self.path.join("video.mp4")
    }

    /// Stage `'video'` output for `format` (`video.mp4` or `video.mkv`,
    /// spec §5: "extension from settings.format").
    pub fn video_path_for_format(&self, format: ExportFormat) -> PathBuf {
        self.path.join(format!("video.{}", format.extension()))
    }

    /// Phase-3 caption sidecar scratch (`captions.ass`, spec §5/§10).
    /// The guard only names the path.
    pub fn captions_ass_path(&self) -> PathBuf {
        self.path.join("captions.ass")
    }

    /// Stage `'stabilize'` pass-1 scratch for clip `clip_index`
    /// (`stabilized-{index}.trf`, the vidstabdetect transforms
    /// file the pass-2 transform consumes). The index keeps
    /// clips sharing one source file from overwriting each
    /// other's transforms. Dies with the directory.
    pub fn stabilization_trf_path(&self, clip_index: usize) -> PathBuf {
        self.path.join(format!("stabilized-{clip_index}.trf"))
    }

    /// Stage `'stabilize'` pass-2 output for clip `clip_index`
    /// (`stabilized-{index}.mp4`, the whole-source stabilized
    /// intermediate stage `'video'` then trims/scales). Always
    /// `.mp4`: the transform builder's inferred-MP4 case, kept
    /// internal regardless of the export format. Dies with the
    /// directory.
    pub fn stabilized_clip_path(&self, clip_index: usize) -> PathBuf {
        self.path.join(format!("stabilized-{clip_index}.mp4"))
    }

    /// Stage `'sei'` output (T2330 M2+M3): the captioned copy of
    /// stage `'mux'`'s [`Self::partial_output_path`] after
    /// [`embed_sei_into_mp4_file`] grows the captioned samples
    /// (`captioned.partial`, always inside this temp dir). Only
    /// produced when the sei stage runs (a non-empty schedule); the
    /// `'finish'` promotion then consumes this path instead of the
    /// mux partial. Dies with the directory.
    pub fn captioned_partial_path(&self) -> PathBuf {
        self.path.join("captioned.partial")
    }

    /// Stage `'mux'` scratch output: always `final.partial` *inside*
    /// this temp dir (spec §3 `tmp/final.partial`, §5 layout), never a
    /// sibling of the user's output -- the user's pre-existing output
    /// stays untouched until [`Self::finish`] promotes the partial.
    ///
    /// `_output` (the eventual destination, kept for call-site symmetry
    /// with [`Self::finish`]) is deliberately ignored: the scratch name
    /// is the literal `final.partial` regardless of the destination's
    /// extension (a `final.partial` name always takes the MP4 tail in
    /// [`build_final_mux_args`]; see its container note).
    pub fn partial_output_path(&self, _output: &Path) -> PathBuf {
        self.path.join("final.partial")
    }

    /// Promote a finished scratch file (the stage `'mux'` output named
    /// by [`Self::partial_output_path`]) to the user's final `output`
    /// path (stage `'finish'`, spec §3/§5/§8).
    ///
    /// `fs::rename` runs first: on the same volume it atomically
    /// replaces any pre-existing output. On *any* rename failure --
    /// notably `CrossesDevices` (EXDEV) when `std::env::temp_dir()` and
    /// the output live on different volumes, which rename cannot cross
    /// -- fall back to `fs::copy(partial, output)` and then remove the
    /// partial source. The copy fallback is **not** atomic: a failure
    /// mid-copy can leave a truncated file at `output`, unlike the
    /// rename path (spec §5 atomicity holds only for the rename path).
    ///
    /// Errors are named `stage 'finish': ...` exactly once (§8). Empty
    /// `partial`/`output` are rejected before any IO. When the copy
    /// fallback also fails, the `Err` carries both the rename and the
    /// copy errors, the partial source is left intact for a retry (a
    /// [`TempExportDir`] `Drop` removes it with the whole tree), and a
    /// truncated destination created by the failed copy is removed --
    /// but only when `output` did not exist before the attempt, so a
    /// pre-existing output is never deleted here (spec §5: no
    /// half-written file left at the final path). When the copy
    /// succeeds but removing the partial fails, the `Err` notes the
    /// output is already in place. On `Ok(())` the partial is gone and
    /// `output` holds exactly its bytes.
    pub fn finish(partial: &Path, output: &Path) -> Result<(), String> {
        if partial.as_os_str().is_empty() {
            return Err("stage 'finish': partial path must not be empty".to_string());
        }
        if output.as_os_str().is_empty() {
            return Err("stage 'finish': output path must not be empty".to_string());
        }
        match fs::rename(partial, output) {
            Ok(()) => Ok(()),
            Err(rename_err) => {
                let output_existed = output.exists();
                match fs::copy(partial, output) {
                    Ok(_) => fs::remove_file(partial).map_err(|remove_err| {
                        format!(
                            "stage 'finish': copied '{}' to '{}' but failed to remove \
                             partial: {remove_err}",
                            partial.display(),
                            output.display()
                        )
                    }),
                    Err(copy_err) => {
                        if !output_existed {
                            // Remove only the truncated file this failed
                            // copy created; never a pre-existing output.
                            let _ = fs::remove_file(output);
                        }
                        Err(format!(
                            "stage 'finish': rename '{}' -> '{}' failed: {rename_err}; \
                             copy fallback failed: {copy_err}",
                            partial.display(),
                            output.display()
                        ))
                    }
                }
            }
        }
    }
}

impl Drop for TempExportDir {
    /// Best-effort `remove_dir_all` of the whole scratch tree: errors
    /// are ignored (with one retry after a short sleep, per spec §5's
    /// Windows un-reaped-child/open-handle race) and cleanup never
    /// panics, blocks the job result, or fails a good export -- it also
    /// runs unchanged during unwind. The stage child must already be
    /// killed+waited before the drop (see the struct docs).
    fn drop(&mut self) {
        if fs::remove_dir_all(&self.path).is_err() {
            std::thread::sleep(std::time::Duration::from_millis(10));
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

/// Toggles for [`run_native_export_stages`]: which optional stages of
/// the native export pipeline run beyond the always-on
/// `'video'`/`'mux'`/`'finish'` core. The specs name no such struct
/// (LOUDNORM-RUNNER-SPEC §5's `loudnorm: bool` lives on the
/// dialog/runner, not here); this is the orchestrator-level spelling.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NativeExportStages {
    /// Run stage `'loudness'` (measured two-pass loudnorm via
    /// [`run_loudnorm_two_pass_stage`]) between `'mixdown'` and
    /// `'video'` when a mixdown WAV was produced, so the mux consumes
    /// `loudnorm.wav` instead of `mixdown.wav`. `false` (the
    /// [`Default`]) skips the stage entirely, and it is likewise
    /// skipped whenever `mixdown` produced no WAV (video-only export)
    /// -- there is nothing to measure.
    pub loudness_two_pass: bool,
    /// Caption sidecar (ASS) to burn into the picture during stage
    /// `'video'`, threaded to [`run_concat_stage_with_burnin`] as
    /// its `burn_in_ass`. `None` (the [`Default`]) spawns the plain
    /// concat argv byte-identically. The path is caller-owned: it
    /// must outlive the orchestration call (this struct borrows no
    /// lifetime and deletes nothing) and must be representable in a
    /// `subtitles` filter argument (see
    /// [`escape_subtitles_filter_path`]; an unrepresentable path
    /// surfaces as a `stage 'video': ` builder error). Because the
    /// field is an owned `PathBuf`, this struct is `Clone` but no
    /// longer `Copy`. Probing for the `subtitles` filter does not
    /// happen here: [`run_native_export_with_options`] gates it, and
    /// the dialog gate remains the app-level double-gate.
    ///
    /// LUT grading is deliberately NOT threaded through this
    /// struct (T2551, out of scope there): there is no LUT segment
    /// field, and [`run_native_export_with_options`] /
    /// [`run_native_export_stages`] keep spawning the plain and
    /// burn-in runners above byte-identically. The export-queue
    /// path instead resolves its pre-escaped `lut3d=...` segment
    /// (`crate::color::lut_export_filter_chain_for_path`) during
    /// pre-stage validation and selects the
    /// `run_*_with_lut_burnin` runners directly.
    pub burn_in_ass: Option<PathBuf>,
    /// Per-spec-boundary xfade joins for stage `'video'` (T2462,
    /// Model B): parallel to the `specs` slice passed to
    /// [`run_native_export_stages`] — `joins[i]` joins spec `i` to
    /// spec `i + 1`, `Some` for an `xfade` clip-boundary transition
    /// and `None` for a plain/speed-segment cut (see
    /// [`build_xfade_export_args`]). The default (empty) and an
    /// all-`None` slice select the plain concat runner
    /// byte-identically ([`xfade_joins_active`]); any `Some` selects
    /// [`run_xfade_stage_with_burnin`] (stages that rewrite spec
    /// sources, like `'stabilize'`, preserve slice length/order, so
    /// the joins stay parallel). Populated from the extractor's
    /// fourth return element by [`run_native_export_with_options`].
    /// (No `Eq`: [`XfadeJoin`] carries `f64`s.)
    pub xfade_joins: Vec<Option<XfadeJoin>>,
    /// Per-frame CEA-608 schedule for stage `'sei'` (T2330 M2+M3,
    /// between `'mux'` and `'finish'`): `Some(schedule)` with a
    /// non-empty schedule runs [`embed_sei_into_mp4_file`] over the
    /// mux partial into [`TempExportDir::captioned_partial_path`],
    /// which `'finish'` then promotes. `None` (the [`Default`]) or
    /// `Some` of an empty map skips the stage entirely (byte-identical
    /// mux output -- the stage gate, not the embed fn, owns the
    /// empty-schedule no-op, because the embed fn itself errors on an
    /// empty schedule exactly like web). Build schedules with
    /// `crate::captions::caption_frame_schedule` (parity-applied
    /// pairs, frame index from time 0). The schedule is borrowed by
    /// value into this struct, so callers must not mutate it while
    /// the orchestration runs.
    pub sei_schedule: Option<BTreeMap<u64, crate::captions::Cc608Pair>>,
}

/// Run the native export pipeline end to end into a caller-owned
/// [`TempExportDir`] (EXPORT-RUNNER-INTEGRATION-SPEC §3 stage
/// sequence, with the LOUDNORM-RUNNER-SPEC §2.3 loudness stage
/// inserted between `'mixdown'` and `'video'`):
///
/// ```text
/// stage 'stabilize' (only when some spec requests stabilization)
///                   run_stabilization_prepare_stage(specs, temp)
///                     -> specs with effected sources rewritten at
///                        temp stabilized intermediates
/// stage 'mixdown'   (only when `mixdown` is non-empty)
///                   crate::audio_mixdown::run_mixdown_stage
///                     -> temp.wav_path()
/// stage 'loudness'  (only when `stages.loudness_two_pass` and a WAV
///                   was produced)
///                   run_loudnorm_two_pass_stage(wav, loudnorm_wav_path)
/// stage 'video'     run_concat_stage_with_burnin(prepared specs,
///                     temp.video_path_for_format(settings.format),
///                     stages.burn_in_ass)
/// stage 'mux'       run_final_mux_stage(video, wav_opt, partial)
///                   wav_opt = loudnorm WAV if the loudness stage ran,
///                   else the mixdown WAV if produced, else None
/// stage 'sei'       (only when `stages.sei_schedule` is a non-empty
///                   schedule) embed_sei_into_mp4_file(partial,
///                   temp.captioned_partial_path(), schedule,
///                   settings.fps) -- T2330 M2+M3, in-stream CEA-608
///                   SEI written into the muxed MP4 with no re-encode;
///                   its errors are already `stage 'sei': `-prefixed
///                   by the embed fn and propagate verbatim, and its
///                   report warnings have no channel at this layer
///                   (the queue integrator owns the job warning slot,
///                   like the loudness fallback)
/// stage 'finish'    TempExportDir::finish(partial or the captioned
///                   partial when stage 'sei' ran, output)
/// ```
///
/// Error naming (spec §8: every failure prefixed `stage '{name}': `
/// exactly once). The `'video'`/`'mux'`/`'loudness'`/`'finish'`
/// runners already emit their prefix, so their errors propagate
/// verbatim. [`crate::audio_mixdown::run_mixdown_stage`] does *not*
/// prefix (its builder/spawn errors are bare), so its `Err` is
/// wrapped here -- unless it ever arrives already prefixed, in which
/// case it passes through unchanged, never double-prefixed. An empty
/// `output` is rejected up front as `stage 'finish': output path must
/// not be empty` (the same wording [`TempExportDir::finish`] uses),
/// before any stage runs: spec §8 requires validation before spawn
/// wherever possible, and without the early check a bad destination
/// would only surface after the full encode. `output` is the
/// authoritative finish destination (callers pass
/// `settings.output_path`); `settings` itself supplies the video
/// intermediate's extension (`format`, spec §5) and the mux audio
/// bitrate. Scratch stays inside `temp` on every path and the user's
/// pre-existing output is untouched until `'finish'` -- the caller
/// owns the guard's drop lifecycle (spec §5).
///
/// Loudness failure is a **hard `Err`** (propagated verbatim,
/// already `stage 'loudness': `-prefixed) -- a documented deviation
/// from LOUDNORM-RUNNER-SPEC §8's fallback matrix. That fallback
/// (encode the original WAV single-pass plus a warning) presupposes
/// two things this signature does not have: a warning channel
/// (§8.2's queue-level slot) and a single-pass `-af` in the native
/// mux ([`build_final_mux_args`] emits none). Silently shipping the
/// plain mixdown for a requested normalization, with no way to say
/// so, would be worse than failing; an integrator that owns the
/// §8.2 warning slot can catch the `stage 'loudness'` error and
/// re-invoke with `loudness_two_pass: false` (re-running the earlier
/// stages into the same temp dir with `-y`) to implement the spec
/// fallback at its layer. A partial `loudnorm.wav` left by a failed
/// apply is never muxed -- the job stops before `'video'`.
///
/// Progress and cancellation are deliberately **not** threaded here:
/// the EXPORT spec §6 stage weights (mixdown 10% / video 80% / mux
/// 10%, renormalised over run stages; LOUDNORM §6.4 inserts
/// measure/apply) and the §7 cancel polling belong to the queue
/// integrator wrapping this call. The stage runners below are
/// blocking `Command::output` spawns with no callback or cancel
/// token (matching the sibling stage functions), so this
/// orchestrator exposes neither. No path through this function
/// panics.
pub fn run_native_export_stages(
    ffmpeg: &Path,
    specs: &[ExportClipSpec],
    mixdown: &[crate::audio_mixdown::MixdownClip],
    settings: &ExportSettings,
    output: &Path,
    temp: &TempExportDir,
    stages: &NativeExportStages,
) -> Result<(), String> {
    // Pre-validation (see docs): an empty destination would only be
    // rejected by `finish` after the whole encode, so reject it here
    // with finish's own named error, before any stage or spawn.
    if output.as_os_str().is_empty() {
        return Err("stage 'finish': output path must not be empty".to_string());
    }

    let mixdown_wav = temp.wav_path();
    let loudnorm_wav = temp.loudnorm_wav_path();

    // Stage 'stabilize' -- first, so a missing vidstab filter (or
    // a missing binary) fails before the mixdown encode is spent.
    // A no-op clone when no spec requests stabilization (no probe,
    // no spawn: see `run_stabilization_prepare_core`). Errors are
    // already stage-prefixed by the prepare/pass runners.
    let prepared_specs = run_stabilization_prepare_stage(ffmpeg, specs, temp)?;

    // Stage 'mixdown' -- skipped entirely for a video-only export
    // (empty `mixdown`, spec §3). `run_mixdown_stage`'s errors carry
    // no stage prefix upstream, so wrap them here exactly once.
    let mut mixdown_produced = false;
    if !mixdown.is_empty() {
        crate::audio_mixdown::run_mixdown_stage(ffmpeg, mixdown, &mixdown_wav).map_err(|e| {
            if e.starts_with("stage 'mixdown':") {
                e
            } else {
                format!("stage 'mixdown': {e}")
            }
        })?;
        mixdown_produced = true;
    }

    // Stage 'loudness' -- only when requested AND a WAV exists.
    // Hard Err on failure (see docs): the error is already
    // stage-prefixed by `run_loudnorm_two_pass_stage`.
    let mut loudnorm_produced = false;
    if stages.loudness_two_pass && mixdown_produced {
        run_loudnorm_two_pass_stage(ffmpeg, &mixdown_wav, &loudnorm_wav)?;
        loudnorm_produced = true;
    }

    // Stage 'video' -- format-aware intermediate (spec §5:
    // `video.mp4|mkv`, extension from `settings.format`). T2462:
    // any active xfade join selects the xfade builder/runner (the
    // prepared specs preserve slice length/order, so the joins stay
    // parallel to them); empty/all-`None` joins keep the plain
    // concat runner byte-identically.
    let video_path = temp.video_path_for_format(settings.format);
    if xfade_joins_active(&stages.xfade_joins) {
        run_xfade_stage_with_burnin(
            ffmpeg,
            &prepared_specs,
            &stages.xfade_joins,
            &video_path,
            stages.burn_in_ass.as_deref(),
        )?;
    } else {
        run_concat_stage_with_burnin(
            ffmpeg,
            &prepared_specs,
            &video_path,
            stages.burn_in_ass.as_deref(),
        )?;
    }

    // Stage 'mux' -- loudnorm WAV if the two-pass ran, else the raw
    // mixdown WAV if produced, else video-only.
    let wav_opt = if loudnorm_produced {
        Some(loudnorm_wav.as_path())
    } else if mixdown_produced {
        Some(mixdown_wav.as_path())
    } else {
        None
    };
    let partial = temp.partial_output_path(output);
    run_final_mux_stage(ffmpeg, &video_path, wav_opt, &partial, settings)?;

    // Stage 'sei' (T2330 M2+M3) -- only for a non-empty schedule;
    // `None`/empty is a byte-identical no-op clone of the mux
    // partial (the embed fn itself would error on an empty
    // schedule; the gate owns the no-op). Its errors are already
    // `stage 'sei': `-prefixed by the embed fn. Report warnings are
    // dropped at this layer (no warning channel here -- see docs).
    let mut finish_source = partial;
    if let Some(schedule) = &stages.sei_schedule {
        if !schedule.is_empty() {
            let captioned = temp.captioned_partial_path();
            embed_sei_into_mp4_file(&finish_source, &captioned, schedule, settings.fps)?;
            finish_source = captioned;
        }
    }

    // Stage 'finish' -- promote the partial over the user's output.
    TempExportDir::finish(&finish_source, output)
}

/// Run a native timeline export end to end for `project`
/// (EXPORT-RUNNER-INTEGRATION-SPEC §3/§5/§8): the top-level entry
/// point over [`run_native_export_stages`]. It extracts the P0 specs
/// with [`export_specs_from_project_gapfilled`] (T2559: timeline gaps
/// become black segments; gapless projects are byte-identical) --
/// `settings.width` /
/// `settings.height` (the `u32` [`ExportSettings`] fields) as the
/// dialog-authoritative output size for every video clip -- then
/// creates the job temp dir (`TempExportDir::create("native-export")`,
/// spec §5), delegates the stage pipeline to
/// [`run_native_export_stages`] with `loudness_two_pass` threaded into
/// [`NativeExportStages`] (via [`run_native_export_with_options`]
/// with `burn_in_ass: None` -- no probe spawn, no burn-in), and
/// returns. `settings` itself is passed
/// through for its `format` (video intermediate extension) and mux
/// audio bitrate; `output` is the authoritative finish destination
/// (callers pass `settings.output_path`, as documented on
/// [`run_native_export_stages`]). The extractor's timeline
/// `duration_sec` is deliberately unused: the stage runners take
/// only the spec slices and derive their own ends (progress weights
/// and cancellation remain the queue integrator's layer, per that
/// function's docs).
///
/// The `temp` guard is held across the delegated call's `?`, so its
/// `Drop` removes the whole scratch tree on *every* terminal path --
/// `Ok`, stage `Err`, and unwind alike (spec §5) -- with no
/// keep-on-drop escape. Extraction runs first and is pure, so an
/// ineligible project fails before any temp dir is created or any
/// process spawned (spec §3/§8 validation-before-spawn).
///
/// Error naming (spec §8: `stage '{name}': ` exactly once): every
/// failure here already carries its prefix upstream and propagates
/// verbatim. [`export_specs_from_project`]'s errors are stage-
/// `'extract'`-named by construction, so they are *not* re-wrapped
/// (re-wrapping would double-prefix); [`run_native_export_stages`]
/// likewise emits/prefixes its own stage errors exactly once --
/// including its up-front empty-`output` rejection as
/// `stage 'finish': output path must not be empty`, which therefore
/// surfaces from here before any stage spawns. A temp-create failure
/// is the one bare named `Err` (no spec stage names that step).
pub fn run_native_export(
    ffmpeg: &Path,
    project: &model::Project,
    media_paths: &dyn Fn(&str) -> Option<PathBuf>,
    settings: &ExportSettings,
    output: &Path,
    loudness_two_pass: bool,
) -> Result<(), String> {
    run_native_export_with_options(
        ffmpeg,
        project,
        media_paths,
        settings,
        output,
        None,
        loudness_two_pass,
    )
}

/// [`run_native_export`] with an optional caption sidecar to burn
/// into the picture: the superset one-call entry point, identical
/// to [`run_native_export`] plus `burn_in_ass` threaded into
/// [`NativeExportStages::burn_in_ass`] (stage `'video'`'s concat
/// builder, see [`build_concat_export_args_with_burnin`]) strictly
/// before the loudness flag.
///
/// When `burn_in_ass` is `Some`, burn-in is probe-gated here --
/// after the pure extraction step (§8 validation-before-spawn: an
/// ineligible project still fails at `'extract'` first) and before
/// the temp dir is created or any stage spawns: the resolved
/// `ffmpeg` program is run as `<ffmpeg> -hide_banner -filters`
/// via `editor_core::ffmpeg::probe_filter_names` (which
/// exists-checks the program itself) and burn-in proceeds only
/// when the parsed filter names contain `subtitles`
/// (`editor_core::ffmpeg::has_filter`). A probe `Err` (missing,
/// unspawnable -- e.g. a directory passed as the program -- or
/// nonzero `-filters` exit) and an `Ok` without the filter both
/// fail with exactly
/// `stage 'extract': caption burn-in unavailable (ffmpeg has no
/// 'subtitles' filter)` (EXPORT-RUNNER-INTEGRATION-SPEC §10.4,
/// stage-named per its §8): a burn-in request is never silently
/// dropped or substituted. When `burn_in_ass` is `None` no probe
/// spawns at all, so [`run_native_export`] keeps its exact prior
/// behaviour. This gate double-gates the app/dialog probe (T1509,
/// which keeps its own surface string): direct callers of this
/// wrapper get the same protection without a dialog. A passing
/// probe does not validate the sidecar path itself -- an
/// unrepresentable `burn_in_ass` still surfaces
/// later as a `stage 'video': ` escape error from the concat
/// builder. The sidecar file is caller-owned and must outlive
/// this call.
pub fn run_native_export_with_options(
    ffmpeg: &Path,
    project: &model::Project,
    media_paths: &dyn Fn(&str) -> Option<PathBuf>,
    settings: &ExportSettings,
    output: &Path,
    burn_in_ass: Option<&Path>,
    loudness_two_pass: bool,
) -> Result<(), String> {
    // T2559: gap-filled extraction, so a gapped single-track project
    // exports with black gap segments instead of failing at
    // 'extract'. Gapless projects return the base extractor's specs
    // byte-identically (see `export_specs_from_project_gapfilled`).
    let (specs, mixdown, _duration_sec, xfade_joins) =
        export_specs_from_project_gapfilled(project, media_paths, settings.width, settings.height)?;
    // Stage 'sei' schedule (T2330 M2+M3): computed purely from the
    // project's subtitles at `settings.fps` when the settings flag
    // is on, before any probe/spawn (validation-before-spawn). The
    // schedule builder's web-verbatim rate error and the
    // nothing-to-embed error are named `stage 'extract': ` here,
    // like the extraction failures above; a request that cannot
    // embed is never silently dropped. `CaptionCueView::from_model`
    // drops model-only fields (words/style/track) the SCC encoder
    // does not read.
    let sei_schedule = if settings.sei_embed {
        let cues: Vec<crate::captions::CaptionCueView> = project
            .timeline
            .subtitles
            .iter()
            .map(crate::captions::CaptionCueView::from_model)
            .collect();
        let schedule = crate::captions::caption_frame_schedule(&cues, settings.fps)
            .map_err(|error| format!("stage 'extract': {error}"))?;
        if schedule.is_empty() {
            return Err(
                "stage 'extract': The caption track has no CEA-608 data to embed.".to_string(),
            );
        }
        Some(schedule)
    } else {
        None
    };
    if burn_in_ass.is_some() {
        let subtitles_available = editor_core::ffmpeg::probe_filter_names(ffmpeg)
            .is_ok_and(|names| editor_core::ffmpeg::has_filter(&names, "subtitles"));
        if !subtitles_available {
            return Err(
                "stage 'extract': caption burn-in unavailable (ffmpeg has no 'subtitles' filter)"
                    .to_string(),
            );
        }
    }
    let temp = TempExportDir::create("native-export")?;
    run_native_export_stages(
        ffmpeg,
        &specs,
        &mixdown,
        settings,
        output,
        &temp,
        &NativeExportStages {
            loudness_two_pass,
            burn_in_ass: burn_in_ass.map(Path::to_path_buf),
            xfade_joins,
            sei_schedule,
        },
    )?;
    Ok(())
}

/// Outcome of [`embed_sei_into_mp4_file`] (stage `'sei'`, T2330
/// M2+M3): the native mirror of web `EmbedCea608Result`
/// (`caption-sei-embed.ts:34-40`).
#[derive(Debug, Clone, PartialEq)]
pub struct SeiEmbedReport {
    /// Video samples whose presentation frame carried a schedule
    /// pair (the pair lookup hit, before the sample-insert attempt;
    /// a sample the AVCC inserter declines -- already carrying an
    /// A/53 SEI, or no VCL NAL -- counts here but not in
    /// [`Self::inserted_frames`]).
    pub matched_frames: usize,
    /// Video samples that now carry the inserted cc_data SEI (web's
    /// `framesWithCaptions`): a matched sample whose insert
    /// succeeded. Zero is an error (web: no matched frame matches),
    /// never a successful empty embed.
    pub inserted_frames: usize,
    /// Total video samples in the input video track (web's
    /// `videoFrames`).
    pub video_frames: usize,
    /// Non-fatal notices (web's `warnings[]`): schedule pairs that
    /// fell outside the video. The queue integrator surfaces these
    /// on the job warning (the loudnorm-fallback precedent); this
    /// orchestrator layer has no warning channel (see
    /// [`run_native_export_stages`]).
    pub warnings: Vec<String>,
}

/// The AVCC NAL length-prefix size of an `avcC` decoder
/// configuration record, ported from web `avcLengthSize`
/// (`cea608-sei.ts:199-205`): `lengthSizeMinusOne + 1` when the
/// record is a version-1 record with a fifth byte, else the 4-byte
/// fallback. Pure.
fn sei_avc_length_size(description: &[u8]) -> usize {
    if description.len() > 4 && description[0] == 1 {
        (description[4] & 0x03) as usize + 1
    } else {
        4
    }
}

/// One parsed MP4 box (web `Box`, `caption-sei-embed.ts:49-54`):
/// byte ranges are absolute in the slice the box was read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SeiMp4Box {
    box_type: [u8; 4],
    start: usize,
    header_size: usize,
    end: usize,
}

impl SeiMp4Box {
    /// The box type as a string (web `ascii(...)` over the raw bytes;
    /// non-ASCII bytes map through latin-1 `char` conversion, exactly
    /// as `String.fromCharCode` does).
    fn type_string(&self) -> String {
        self.box_type.iter().map(|byte| *byte as char).collect()
    }
}

/// Big-endian readers mirroring web's `DataView` reads. `None` when
/// the range leaves the slice (web throws a `RangeError` there);
/// callers map `None` onto the named corrupt/truncated errors below
/// instead of panicking on hostile input.
fn sei_be_u32(bytes: &[u8], at: usize) -> Option<u32> {
    let slice = bytes.get(at..at.checked_add(4)?)?;
    Some(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn sei_be_u64(bytes: &[u8], at: usize) -> Option<u64> {
    let slice = bytes.get(at..at.checked_add(8)?)?;
    Some(u64::from_be_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

fn sei_be_i32(bytes: &[u8], at: usize) -> Option<i32> {
    sei_be_u32(bytes, at).map(|value| value as i32)
}

fn sei_be_i64(bytes: &[u8], at: usize) -> Option<i64> {
    sei_be_u64(bytes, at).map(|value| value as i64)
}

fn sei_set_u32(bytes: &mut [u8], at: usize, value: u32) {
    if let Some(slice) = bytes.get_mut(at..at.saturating_add(4)) {
        slice.copy_from_slice(&value.to_be_bytes());
    }
}

fn sei_set_u64(bytes: &mut [u8], at: usize, value: u64) {
    if let Some(slice) = bytes.get_mut(at..at.saturating_add(8)) {
        slice.copy_from_slice(&value.to_be_bytes());
    }
}

/// Parse the box sequence in `bytes[start..end]` (web `readBoxes`,
/// `caption-sei-embed.ts:58-76`), returning the bare (unprefixed)
/// web error messages; the public embed fn prefixes every error
/// with `stage 'sei': ` exactly once. A trailing run of fewer than
/// 8 bytes is left unparsed, exactly as web leaves it.
fn sei_read_boxes(
    bytes: &[u8],
    start: usize,
    end: usize,
) -> Result<Vec<SeiMp4Box>, String> {
    let mut boxes = Vec::new();
    let mut at = start;
    while at.saturating_add(8) <= end {
        let size32 = sei_be_u32(bytes, at)
            .ok_or_else(|| "The MP4 file is truncated.".to_string())?;
        let Some(type_bytes) = bytes.get(at + 4..at + 8) else {
            return Err("The MP4 file is truncated.".to_string());
        };
        let box_type = [type_bytes[0], type_bytes[1], type_bytes[2], type_bytes[3]];
        let mut header_size = 8usize;
        let size_u64: u64 = if size32 == 1 {
            if at.saturating_add(16) > end {
                return Err("The MP4 file is truncated.".to_string());
            }
            header_size = 16;
            sei_be_u64(bytes, at + 8)
                .ok_or_else(|| "The MP4 file is truncated.".to_string())?
        } else if size32 == 0 {
            (end - at) as u64
        } else {
            size32 as u64
        };
        if size_u64 < header_size as u64
            || (at as u64).saturating_add(size_u64) > end as u64
        {
            return Err("The MP4 file has an invalid box size.".to_string());
        }
        // `size_u64 <= end <= bytes.len()` here, so the cast is exact.
        let size = size_u64 as usize;
        boxes.push(SeiMp4Box {
            box_type,
            start: at,
            header_size,
            end: at + size,
        });
        at += size;
    }
    Ok(boxes)
}

/// First child box of `parent` with type `box_type` (web `child`,
/// `caption-sei-embed.ts:78-79`).
fn sei_child(
    bytes: &[u8],
    parent: &SeiMp4Box,
    box_type: &[u8; 4],
) -> Result<Option<SeiMp4Box>, String> {
    Ok(sei_read_boxes(bytes, parent.start + parent.header_size, parent.end)?
        .into_iter()
        .find(|child| &child.box_type == box_type))
}

/// Web `within` (`caption-sei-embed.ts:128-132`): a table's declared
/// count must fit inside its own box. Bare corrupt-tables error.
fn sei_within(
    mp4_box: &SeiMp4Box,
    header_bytes: usize,
    count: usize,
    entry_bytes: usize,
) -> Result<(), String> {
    let needed = (count as u128)
        .checked_mul(entry_bytes as u128)
        .and_then(|entries| entries.checked_add(header_bytes as u128));
    let fits = needed.is_some_and(|needed| {
        (mp4_box.start as u128)
            .saturating_add(mp4_box.header_size as u128)
            .saturating_add(needed)
            <= mp4_box.end as u128
    });
    if fits {
        Ok(())
    } else {
        Err("The MP4 sample tables are corrupt (a table is larger than its box).".to_string())
    }
}

/// Expand `stts` entries `(sample_count, sample_delta)` into decode
/// times in media-timescale units (web `caption-sei-embed.ts:190-199`),
/// clamped to `sample_count` samples exactly as web clamps.
fn sei_decode_times(entries: &[(u32, u32)], sample_count: usize) -> Vec<u64> {
    let mut dts = Vec::new();
    let mut t: u64 = 0;
    for &(count_entry, delta) in entries {
        let count = (count_entry as usize).min(sample_count.saturating_sub(dts.len()));
        for _ in 0..count {
            dts.push(t);
            t = t.saturating_add(delta as u64);
        }
    }
    dts
}

/// Expand `ctts` entries `(sample_count, composition_offset)` into
/// per-sample offsets (web `caption-sei-embed.ts:200-212`), zero
/// filled past the last entry. Offsets are signed (version-1 `ctts`
/// carries signed offsets; version-0 is widened from `u32`).
fn sei_composition_offsets(entries: &[(u32, i64)], sample_len: usize) -> Vec<i64> {
    let mut offsets = vec![0i64; sample_len];
    let mut at = 0usize;
    for &(count, offset) in entries {
        for _ in 0..count {
            if at >= offsets.len() {
                return offsets;
            }
            offsets[at] = offset;
            at += 1;
        }
    }
    offsets
}

/// Presentation seconds per sample (web
/// `caption-sei-embed.ts:234`): `(decode_time + composition_offset)
/// / media_timescale - media_start + delay`, where `media_start`
/// is the edit list's first media time and `delay` its leading
/// empty edits (both already resolved by the caller). Pure.
fn sei_presentation_seconds(
    decode_times: &[u64],
    composition_offsets: &[i64],
    media_timescale: u32,
    media_start_sec: f64,
    delay_sec: f64,
) -> Vec<f64> {
    decode_times
        .iter()
        .enumerate()
        .map(|(index, dts)| {
            let cto = composition_offsets.get(index).copied().unwrap_or(0);
            (*dts as f64 + cto as f64) / media_timescale as f64 - media_start_sec + delay_sec
        })
        .collect()
}

/// Schedule frame index per sample: `round(presentation_seconds *
/// fps)` (web `caption-sei-embed.ts:267`, `Math.round`). Negative
/// indexes (a sample presenting before the edit-list start) stay
/// negative and simply never match a schedule key, exactly as a
/// negative `Map` lookup misses in web. Pure.
fn sei_frame_indexes(presentation_sec: &[f64], fps: f64) -> Vec<i64> {
    presentation_sec
        .iter()
        .map(|seconds| {
            let frame = (seconds * fps).round();
            // `NaN` (a zero media timescale over a zero decode time)
            // must miss every schedule key, as web's `Map.get(NaN)`
            // does; Rust's float-to-int cast would otherwise yield 0.
            if frame.is_finite() {
                frame as i64
            } else {
                i64::MIN
            }
        })
        .collect()
}

/// Per-track sample tables parsed from one `trak` (web
/// `TrackTables`, `caption-sei-embed.ts:81-97`).
struct SeiTrackTables {
    handler: [u8; 4],
    stsz: SeiMp4Box,
    stco: Option<SeiMp4Box>,
    co64: Option<SeiMp4Box>,
    sample_count: usize,
    #[allow(dead_code)]
    sample_sizes: Vec<u32>,
    chunk_offsets: Vec<usize>,
    sample_offsets: Vec<usize>,
    presentation_sec: Vec<f64>,
    length_size: usize,
}

/// Parse one track's sample tables from the `moov` bytes (web
/// `parseTrack`, `caption-sei-embed.ts:99-237`). Bare web error
/// messages; bounds the web `DataView` reads would throw on become
/// the named corrupt/truncated errors instead of panics.
fn sei_parse_track(
    moov: &[u8],
    trak: &SeiMp4Box,
    movie_timescale: u32,
) -> Result<SeiTrackTables, String> {
    let corrupt = || "The MP4 sample tables are corrupt (a table is larger than its box).".to_string();
    let mdia = sei_child(moov, trak, b"mdia")?;
    let hdlr = mdia
        .as_ref()
        .map(|parent| sei_child(moov, parent, b"hdlr"))
        .transpose()?
        .flatten();
    let mdhd = mdia
        .as_ref()
        .map(|parent| sei_child(moov, parent, b"mdhd"))
        .transpose()?
        .flatten();
    let minf = mdia
        .as_ref()
        .map(|parent| sei_child(moov, parent, b"minf"))
        .transpose()?
        .flatten();
    let stbl = minf
        .as_ref()
        .map(|parent| sei_child(moov, parent, b"stbl"))
        .transpose()?
        .flatten();
    let (Some(_mdia), Some(hdlr), Some(mdhd), Some(stbl)) = (mdia, hdlr, mdhd, stbl) else {
        return Err("The MP4 file has an incomplete track.".to_string());
    };
    // Handler type at body + 8 (web `caption-sei-embed.ts:107`); a
    // short `hdlr` zero-pads, as web's clamping `subarray` shortens.
    let mut handler = [0u8; 4];
    let handler_at = hdlr.start + hdlr.header_size + 8;
    if let Some(available) = moov.get(handler_at..handler_at.saturating_add(4)) {
        handler.copy_from_slice(available);
    }
    let is_video = &handler == b"vide";
    let mdhd_body = mdhd.start + mdhd.header_size;
    let mdhd_version = *moov.get(mdhd_body).ok_or_else(corrupt)?;
    let media_timescale = sei_be_u32(moov, mdhd_body + if mdhd_version == 1 { 20 } else { 12 })
        .ok_or_else(corrupt)?;

    let stbl_children = sei_read_boxes(moov, stbl.start + stbl.header_size, stbl.end)?;
    let find = |box_type: &[u8; 4]| {
        stbl_children
            .iter()
            .find(|child| &child.box_type == box_type)
            .copied()
    };
    let stsz = find(b"stsz");
    let stco = find(b"stco");
    let co64 = find(b"co64");
    let stsc = find(b"stsc");
    let stts = find(b"stts");
    let ctts = find(b"ctts");
    let stsd = find(b"stsd");
    let (Some(stsz), Some(stsc), Some(stts)) = (stsz, stsc, stts) else {
        return Err(
            "The MP4 file has no sample tables (fragmented files are not supported)."
                .to_string(),
        );
    };
    if stco.is_none() && co64.is_none() {
        return Err(
            "The MP4 file has no sample tables (fragmented files are not supported)."
                .to_string(),
        );
    }

    // Sample sizes (web `:135-143`).
    let max_samples = moov.len().saturating_mul(64).saturating_add(1_000_000);
    let sz_body = stsz.start + stsz.header_size;
    let constant = sei_be_u32(moov, sz_body + 4).ok_or_else(corrupt)?;
    let sample_count = sei_be_u32(moov, sz_body + 8).ok_or_else(corrupt)? as usize;
    if constant == 0 {
        sei_within(&stsz, 12, sample_count, 4)?;
    } else if sample_count > max_samples {
        return Err(
            "The MP4 sample tables are corrupt (implausible sample count).".to_string(),
        );
    }
    if is_video && constant != 0 {
        return Err(
            "The video track uses a constant sample size and cannot hold captions."
                .to_string(),
        );
    }
    let mut sample_sizes = Vec::with_capacity(sample_count.min(max_samples));
    for index in 0..sample_count {
        let size = if constant != 0 {
            constant
        } else {
            sei_be_u32(moov, sz_body + 12 + index * 4).ok_or_else(corrupt)?
        };
        sample_sizes.push(size);
    }

    // Chunk offsets (web `:145-152`).
    let (chunk_box, chunk_is_stco) = match (stco, co64) {
        (Some(stco), _) => (stco, true),
        (None, Some(co64)) => (co64, false),
        (None, None) => unreachable!("rejected above"),
    };
    let c_body = chunk_box.start + chunk_box.header_size;
    let chunk_count =
        sei_be_u32(moov, c_body + 4).ok_or_else(corrupt)? as usize;
    sei_within(&chunk_box, 8, chunk_count, if chunk_is_stco { 4 } else { 8 })?;
    let mut chunk_offsets = Vec::with_capacity(chunk_count);
    for index in 0..chunk_count {
        let offset = if chunk_is_stco {
            sei_be_u32(moov, c_body + 8 + index * 4).ok_or_else(corrupt)? as usize
        } else {
            sei_be_u64(moov, c_body + 8 + index * 8).ok_or_else(corrupt)? as usize
        };
        chunk_offsets.push(offset);
    }

    // Samples per chunk (web `:154-172`).
    let sc_body = stsc.start + stsc.header_size;
    let runs = sei_be_u32(moov, sc_body + 4).ok_or_else(corrupt)? as usize;
    sei_within(&stsc, 8, runs, 12)?;
    let mut run_list: Vec<(u32, u32)> = Vec::with_capacity(runs);
    for index in 0..runs {
        let first = sei_be_u32(moov, sc_body + 8 + index * 12).ok_or_else(corrupt)?;
        let per = sei_be_u32(moov, sc_body + 12 + index * 12).ok_or_else(corrupt)?;
        run_list.push((first, per));
    }
    let mut samples_per_chunk: Vec<usize> = Vec::with_capacity(chunk_count);
    for chunk in 1..=chunk_count {
        let mut per = 0usize;
        for &(first, run_per) in &run_list {
            if (first as usize) <= chunk {
                per = run_per as usize;
            }
        }
        samples_per_chunk.push(per);
    }
    let mut sample_offsets: Vec<usize> = Vec::new();
    let mut sample = 0usize;
    for chunk in 0..chunk_count {
        let mut at = chunk_offsets[chunk];
        for _ in 0..samples_per_chunk[chunk] {
            if sample >= sample_count {
                break;
            }
            sample_offsets.push(at);
            at = at.saturating_add(sample_sizes[sample] as usize);
            sample += 1;
        }
    }
    if sample_offsets.len() != sample_count {
        return Err("The MP4 sample tables are inconsistent.".to_string());
    }

    // Presentation times are only needed for the video track (web
    // `:175-235`).
    let mut presentation_sec: Vec<f64> = Vec::new();
    let mut length_size = 4usize;
    if is_video {
        let Some(stsd) = stsd else {
            return Err("The video track has no sample description.".to_string());
        };
        let entry = sei_read_boxes(moov, stsd.start + stsd.header_size + 8, stsd.end)?
            .into_iter()
            .next();
        match entry {
            Some(entry) if &entry.box_type == b"avc1" || &entry.box_type == b"avc3" => {
                let avc_c = sei_read_boxes(moov, entry.start + entry.header_size + 78, entry.end)?
                    .into_iter()
                    .find(|child| &child.box_type == b"avcC");
                let Some(avc_c) = avc_c else {
                    return Err("The H.264 configuration (avcC) is missing.".to_string());
                };
                let avc_body = avc_c.start + avc_c.header_size;
                length_size = sei_avc_length_size(&moov[avc_body..avc_c.end]);
            }
            other => {
                let entry_type = other
                    .map(|entry| entry.type_string())
                    .unwrap_or_else(|| "unknown".to_string());
                return Err(format!(
                    "CEA-608 in the video stream needs H.264 (AVC) video; this file's video is \"{entry_type}\"."
                ));
            }
        }

        // Decode times (web `:186-199`).
        let stts_body = stts.start + stts.header_size;
        let stts_count =
            sei_be_u32(moov, stts_body + 4).ok_or_else(corrupt)? as usize;
        sei_within(&stts, 8, stts_count, 8)?;
        let mut stts_entries: Vec<(u32, u32)> = Vec::with_capacity(stts_count);
        for index in 0..stts_count {
            let count = sei_be_u32(moov, stts_body + 8 + index * 8).ok_or_else(corrupt)?;
            let delta = sei_be_u32(moov, stts_body + 12 + index * 8).ok_or_else(corrupt)?;
            stts_entries.push((count, delta));
        }
        let decode_times = sei_decode_times(&stts_entries, sample_count);

        // Composition offsets (web `:200-212`).
        let mut composition_offsets = vec![0i64; decode_times.len()];
        if let Some(ctts) = ctts {
            let body = ctts.start + ctts.header_size;
            let signed = moov.get(body).copied().unwrap_or(0) == 1;
            let count = sei_be_u32(moov, body + 4).ok_or_else(corrupt)? as usize;
            sei_within(&ctts, 8, count, 8)?;
            let mut ctts_entries: Vec<(u32, i64)> = Vec::with_capacity(count);
            for index in 0..count {
                let n = sei_be_u32(moov, body + 8 + index * 8).ok_or_else(corrupt)?;
                let offset = if signed {
                    sei_be_i32(moov, body + 12 + index * 8).ok_or_else(corrupt)? as i64
                } else {
                    sei_be_u32(moov, body + 12 + index * 8).ok_or_else(corrupt)? as i64
                };
                ctts_entries.push((n, offset));
            }
            composition_offsets = sei_composition_offsets(&ctts_entries, decode_times.len());
        }

        // Edit list (web `:213-234`): leading empty edits delay the
        // track; the first real edit starts the media at its media
        // time. Entry reads are clamped to the `elst` box (web's
        // `DataView` would throw past it; native stops the walk).
        let mut media_start_sec = 0.0f64;
        let mut delay_sec = 0.0f64;
        let edts = sei_child(moov, trak, b"edts")?;
        let elst = edts
            .as_ref()
            .map(|parent| sei_child(moov, parent, b"elst"))
            .transpose()?
            .flatten();
        if let Some(elst) = elst {
            let body = elst.start + elst.header_size;
            if body < elst.end {
                let version1 = moov.get(body).copied().unwrap_or(0) == 1;
                let entries = sei_be_u32(moov, body + 4).unwrap_or(0) as usize;
                let stride = if version1 { 20 } else { 12 };
                for index in 0..entries {
                    let base = body + 8 + index * stride;
                    let Some(entry_end) = base.checked_add(stride) else {
                        break;
                    };
                    if entry_end > elst.end {
                        break;
                    }
                    let (duration, media_time) = if version1 {
                        (
                            sei_be_u64(moov, base).unwrap_or(0) as f64,
                            sei_be_i64(moov, base + 8).unwrap_or(0) as f64,
                        )
                    } else {
                        (
                            sei_be_u32(moov, base).unwrap_or(0) as f64,
                            sei_be_i32(moov, base + 4).unwrap_or(0) as f64,
                        )
                    };
                    if media_time == -1.0 {
                        if movie_timescale != 0 {
                            delay_sec += duration / movie_timescale as f64;
                        }
                    } else {
                        if media_timescale != 0 {
                            media_start_sec = media_time / media_timescale as f64;
                        }
                        break;
                    }
                }
            }
        }
        presentation_sec = sei_presentation_seconds(
            &decode_times,
            &composition_offsets,
            media_timescale,
            media_start_sec,
            delay_sec,
        );
    }

    Ok(SeiTrackTables {
        handler,
        stsz,
        stco,
        co64,
        sample_count,
        sample_sizes,
        chunk_offsets,
        sample_offsets,
        presentation_sec,
        length_size,
    })
}

/// One grown sample: replacement bytes plus where growth happens.
struct SeiEdit {
    offset: usize,
    old_length: usize,
    bytes: Vec<u8>,
    sample: usize,
}

/// File-level CEA-608 SEI embed (stage `'sei'`, T2330 M2+M3): port of
/// web `embedCea608Sei` (`packages/core/src/export/caption-sei-embed.ts`)
/// from `Blob` to files. Reads the finished MP4 at `input`, inserts
/// one A/53 cc_data SEI NAL (via `crate::captions::build_cea608_sei_nal`
/// + `crate::captions::insert_sei_into_avcc_sample_with_length_size`)
/// into every video sample whose presentation frame (decode time +
/// composition offset - edit-list start, at the resolved rate) is in
/// `schedule`, patches the `stsz`/`stco`/`co64` tables and the `mdat`
/// size, and writes the result to `output`. Nothing is re-encoded or
/// re-muxed: audio, other tracks, metadata and the picture bytes are
/// copied verbatim; only captioned samples grow.
///
/// Hard errors (web `CaptionSeiError` messages verbatim, prefixed
/// `stage 'sei': ` exactly once): an unsupported resolved rate
/// (29.97/30 only -- revalidated here via
/// `crate::captions::resolve_caption_frame_rate` even though
/// `caption_frame_schedule` already validates, because `schedule`
/// may come from any caller), an empty schedule, a fragmented or
/// non-MP4 input, not exactly one video track, a non-avc1/avc3 video
/// track, corrupt sample tables, the 4 GB `stco`/`mdat` overflows,
/// a missing input read, an unwritable output, and zero inserted
/// frames. Sample ranges pointing outside the file (web clamps them
/// via `subarray`) are skipped instead; everything else follows web
/// step for step. The input is read fully before the output is
/// written (the two may even alias, though the stage runners always
/// pass distinct temp paths).
pub fn embed_sei_into_mp4_file(
    input: &Path,
    output: &Path,
    schedule: &BTreeMap<u64, crate::captions::Cc608Pair>,
    fps: f64,
) -> Result<SeiEmbedReport, String> {
    embed_sei_into_mp4_file_inner(input, output, schedule, fps)
        .map_err(|error| format!("stage 'sei': {error}"))
}

fn embed_sei_into_mp4_file_inner(
    input: &Path,
    output: &Path,
    schedule: &BTreeMap<u64, crate::captions::Cc608Pair>,
    fps: f64,
) -> Result<SeiEmbedReport, String> {
    // Rate first (web validates the schedule before touching the
    // file), resolved exactly as the schedule builder resolves it.
    let rate = crate::captions::resolve_caption_frame_rate(fps, None);
    if !crate::captions::is_supported_cea608_rate(rate.fps) {
        return Err(format!(
            "CEA-608 in the video stream supports 29.97 and 30 fps (SCC timing); this project is {} fps.",
            rate.fps
        ));
    }
    if schedule.is_empty() {
        return Err("The caption track has no CEA-608 data to embed.".to_string());
    }
    let file = fs::read(input).map_err(|error| {
        format!("failed to read input MP4 '{}': {error}", input.display())
    })?;

    let top = sei_read_boxes(&file, 0, file.len())?;
    if top.iter().any(|b| &b.box_type == b"moof") {
        return Err(
            "Fragmented MP4 files are not supported; export a regular MP4 or MOV.".to_string(),
        );
    }
    let moov_box = top.iter().find(|b| &b.box_type == b"moov").copied();
    if moov_box.is_none() || !top.iter().any(|b| &b.box_type == b"mdat") {
        return Err(
            "This is not an MP4 / MOV file with a movie header and media data.".to_string(),
        );
    }
    let moov_box = moov_box.expect("checked above");
    let mut moov = file[moov_box.start..moov_box.end].to_vec();
    let moov_root = SeiMp4Box {
        box_type: *b"moov",
        start: 0,
        header_size: moov_box.header_size,
        end: moov.len(),
    };
    let corrupt = || "The MP4 sample tables are corrupt (a table is larger than its box).".to_string();
    let Some(mvhd) = sei_child(&moov, &moov_root, b"mvhd")? else {
        return Err("The movie header (mvhd) is missing.".to_string());
    };
    let mvhd_body = mvhd.start + mvhd.header_size;
    let mvhd_version = *moov.get(mvhd_body).ok_or_else(corrupt)?;
    let movie_timescale =
        sei_be_u32(&moov, mvhd_body + if mvhd_version == 1 { 20 } else { 12 })
            .ok_or_else(corrupt)?;

    let traks: Vec<SeiMp4Box> = sei_read_boxes(&moov, moov_root.start + moov_root.header_size, moov_root.end)?
        .into_iter()
        .filter(|b| &b.box_type == b"trak")
        .collect();
    let mut tracks: Vec<SeiTrackTables> = Vec::with_capacity(traks.len());
    for trak in &traks {
        tracks.push(sei_parse_track(&moov, trak, movie_timescale)?);
    }
    let video_positions: Vec<usize> = tracks
        .iter()
        .enumerate()
        .filter(|(_, tables)| &tables.handler == b"vide")
        .map(|(index, _)| index)
        .collect();
    if video_positions.len() != 1 {
        return Err(format!(
            "Expected one video track, found {}.",
            video_positions.len()
        ));
    }
    let video_index = video_positions[0];
    let frame_indexes = sei_frame_indexes(&tracks[video_index].presentation_sec, rate.fps);

    // 1. New bytes for every captioned video sample (web step 1).
    let mut edits: Vec<SeiEdit> = Vec::new();
    let mut matched_frames = 0usize;
    {
        let video = &tracks[video_index];
        for index in 0..video.sample_count {
            let Some(&frame) = frame_indexes.get(index) else {
                continue;
            };
            if frame < 0 {
                continue;
            }
            let Some(pair) = schedule.get(&(frame as u64)) else {
                continue;
            };
            let offset = video.sample_offsets[index];
            let old_length = video.sample_sizes[index] as usize;
            let Some(old) = file.get(offset..offset.saturating_add(old_length)) else {
                continue;
            };
            matched_frames += 1;
            let nal = crate::captions::build_cea608_sei_nal(&[*pair]);
            let Some(next) = crate::captions::insert_sei_into_avcc_sample_with_length_size(
                old,
                video.length_size,
                &nal,
            ) else {
                continue;
            };
            edits.push(SeiEdit {
                offset,
                old_length: old.len(),
                bytes: next,
                sample: index,
            });
        }
    }
    if edits.is_empty() {
        return Err(
            "No video frame matched a caption byte pair; the captions start after the end of the video."
                .to_string(),
        );
    }
    let mut warnings: Vec<String> = Vec::new();
    if edits.len() < schedule.len() {
        warnings.push(format!(
            "{} caption byte pair(s) fall outside the video and were not embedded.",
            schedule.len() - edits.len()
        ));
    }
    edits.sort_by_key(|edit| edit.offset);

    // 2. Absolute offset mapping (web step 2): every byte after an
    // edit moves by the bytes added before it.
    let starts: Vec<usize> = edits.iter().map(|edit| edit.offset).collect();
    let mut cumulative: Vec<usize> = Vec::with_capacity(edits.len());
    let mut added = 0usize;
    for edit in &edits {
        added = added.saturating_add(edit.bytes.len().saturating_sub(edit.old_length));
        cumulative.push(added);
    }
    let map_offset = |offset: usize| -> usize {
        let before = starts.partition_point(|start| *start < offset);
        offset.saturating_add(if before == 0 { 0 } else { cumulative[before - 1] })
    };

    // 3. Patch the moov copy (web step 3): video sample sizes, then
    // every track's chunk offsets.
    {
        let video = &tracks[video_index];
        let size_body = video.stsz.start + video.stsz.header_size;
        for edit in &edits {
            let new_size = u32::try_from(edit.bytes.len()).map_err(|_| {
                "The captioned file would exceed 4 GB; use a 64-bit (co64) MP4.".to_string()
            })?;
            sei_set_u32(&mut moov, size_body + 12 + edit.sample * 4, new_size);
        }
    }
    for tables in &tracks {
        let (chunk_box, is_stco) = match (tables.stco, tables.co64) {
            (Some(stco), _) => (stco, true),
            (None, Some(co64)) => (co64, false),
            (None, None) => unreachable!("parse_track requires one"),
        };
        let body = chunk_box.start + chunk_box.header_size;
        for (index, &offset) in tables.chunk_offsets.iter().enumerate() {
            let mapped = map_offset(offset);
            if is_stco {
                if mapped > u32::MAX as usize {
                    return Err(
                        "The captioned file would exceed 4 GB; use a 64-bit (co64) MP4."
                            .to_string(),
                    );
                }
                sei_set_u32(&mut moov, body + 8 + index * 4, mapped as u32);
            } else {
                sei_set_u64(&mut moov, body + 8 + index * 8, mapped as u64);
            }
        }
    }

    // 4. Write the file (web step 4): boxes in order, mdat payloads
    // with the edits applied.
    let total = file.len().saturating_add(added);
    let mut out: Vec<u8> = Vec::with_capacity(total);
    let mut edit_index = 0usize;
    for b in &top {
        if &b.box_type == b"moov" {
            out.extend_from_slice(&moov);
            continue;
        }
        if &b.box_type != b"mdat" {
            out.extend_from_slice(&file[b.start..b.end]);
            continue;
        }
        let box_start = out.len();
        let mut source = b.start;
        while edit_index < edits.len() && edits[edit_index].offset < b.end {
            let edit = &edits[edit_index];
            edit_index += 1;
            // Overlapping hostile sample ranges (impossible from a
            // real muxer) clamp like web's `subarray`; the length
            // check below then rejects the result instead of
            // panicking on a reversed slice.
            if edit.offset >= source {
                out.extend_from_slice(&file[source..edit.offset]);
            }
            out.extend_from_slice(&edit.bytes);
            source = edit.offset.saturating_add(edit.old_length);
        }
        if source < b.end {
            out.extend_from_slice(&file[source..b.end]);
        }
        let size = out.len() - box_start;
        if b.header_size == 16 {
            sei_set_u64(&mut out, box_start + 8, size as u64);
        } else if size > u32::MAX as usize {
            return Err("The captioned media data would exceed 4 GB.".to_string());
        } else {
            sei_set_u32(&mut out, box_start, size as u32);
        }
    }
    if out.len() != total {
        return Err(
            "Internal error: the captioned file length does not add up.".to_string(),
        );
    }

    fs::write(output, &out).map_err(|error| {
        format!("failed to write output MP4 '{}': {error}", output.display())
    })?;
    Ok(SeiEmbedReport {
        matched_frames,
        inserted_frames: edits.len(),
        video_frames: tracks[video_index].sample_count,
        warnings,
    })
}

/// Whether a [`model::Transform`] is the identity (no-op) transform the
/// P0 concat builder can render faithfully. The spec left the exact
/// identity tuple to the Phase-0 tests; both in-tree web conventions are
/// accepted for the centre-relative fields -- `position`/`anchor` at
/// `(0, 0)` (per-clip identity fixtures) or `(0.5, 0.5)` (the centred
/// default transform) -- while `scale` must be `(1, 1)`, `rotation` 0 and
/// `opacity` 1. `crop` is deliberately not consulted here: it is
/// carried separately on the spec (T2593 -- malformed values reject
/// by name in the caller, an identity/full-frame crop emits no
/// filter segment); `fit_mode` is deliberately not consulted (the concat builder
/// always stretches to its scale target -- the documented P0 aspect
/// behaviour -- so no `fit_mode` value is rendered more faithfully than
/// another here). Non-finite components are non-identity.
fn extractor_transform_is_identity(transform: &model::Transform) -> bool {
    fn approx(value: f64, expected: f64) -> bool {
        (value - expected).abs() <= 1e-6
    }
    fn centre(value: f64) -> bool {
        approx(value, 0.0) || approx(value, 0.5)
    }
    centre(transform.position.x)
        && centre(transform.position.y)
        && centre(transform.anchor.x)
        && centre(transform.anchor.y)
        && approx(transform.scale.x, 1.0)
        && approx(transform.scale.y, 1.0)
        && approx(transform.rotation, 0.0)
        && approx(transform.opacity, 1.0)
        && transform
            .rotate_3d
            .as_ref()
            .is_none_or(|r| approx(r.x, 0.0) && approx(r.y, 0.0) && approx(r.z, 0.0))
        && transform.perspective.is_none_or(|p| approx(p, 0.0))
        && transform
            .transform_style
            .as_ref()
            .is_none_or(|style| style.as_str() == "flat")
        && transform.border_radius.is_none_or(|radius| approx(radius, 0.0))
}

/// Whether one clip may contribute audio to the P0 mixdown (spec
/// §4.3 capability rule, adapted to the resolver-authoritative
/// signature): a media-library item typing the media decides --
/// explicit `has_audio` wins, `Audio` is capable, `Video` is capable
/// iff `channels > 0 || sample_rate > 0`, `Image` is not. An item
/// absent from the library carries no metadata to decide with, so
/// the track kind decides instead: only an audio track's clip is
/// presumed capable (the resolver path is its gatekeeper). The
/// delegated mixdown extractor treats absent items as capable on
/// ANY track, which would leak the chosen video track's untyped
/// clips into the mixdown next to the separate audio track.
fn extractor_audio_clip_capable(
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
        Some(item) => {
            if let Some(has_audio) = item.metadata.has_audio {
                return has_audio;
            }
            match item.media_type {
                model::MediaType::Audio => true,
                model::MediaType::Video => {
                    item.metadata.channels > 0 || item.metadata.sample_rate > 0
                }
                model::MediaType::Image => false,
            }
        }
        None => track_type == model::TrackType::Audio,
    }
}

/// Whether one model effect's kind is rendered by the native export
/// runner's whole-export filter chain (T2270 alignment of the
/// extractor gate with renderer capability): the predicate is exactly
/// the bridge the runner threading uses --
/// [`crate::effects::effect_state_from_model`] (via
/// `effect_state_for_clip` / `effect_states_from_model` in the app's
/// `native_export_effects`) -- so it cannot drift from what
/// `ExportRunner::with_effects` later renders through
/// [`crate::effects::ffmpeg_filter_chain`]. In model-kind terms the
/// supported set is `"brightness"` / `"contrast"` / `"saturation"`
/// (-> `eq=` params) and `"blur"` (-> `gblur=sigma=`), plus
/// `"grayscale"` (-> the saturation approximation
/// `saturation = -100 * amount`, i.e. `eq` `saturation=0` at full
/// amount); every other kind (`"sepia"`, `"invert"`, `"hue"`,
/// `"hue-saturation"`, `"vignette"`, `"grain"`/`"film-grain"`,
/// `"sharpen"`, ...) converts to `None` and is unsupported. Matching
/// is the bridge's exact lowercase spelling. Params are deliberately
/// not gated here: for a known kind the bridge reads its documented
/// param key with a neutral fallback for missing/wrong-typed/
/// non-finite values and sanitizes (clamps) the result -- exactly
/// the values the runner will render -- so a known kind never
/// rejects on params, only on kind. The caller applies this only to
/// `enabled` effects; disabled effects never reject.
fn extractor_effect_is_supported(effect: &model::Effect) -> bool {
    crate::effects::effect_state_from_model(effect).is_some()
}

/// Synthesise enabled [`model::ChromaKeySettings`] from one
/// `"chromaKey"` effect's `params` (T2616): the web effect-param
/// spelling `keyColor{r,g,b}` / `tolerance` / `edgeSoftness` /
/// `spillSuppression` (web `video-effects-engine.ts` reads exactly
/// these keys, with fallbacks `0.3` / `0.1` / `0` and the pure-green
/// key colour). Effect params are loose `Value`s, so this mirrors
/// the inspector's seeding sanitize
/// (`crate::inspector::greenscreen_props_from_model_clip`, in f64):
/// a finite numeric channel/threshold clamps into `0..=1`, and a
/// missing/wrong-typed/non-finite one falls back per field to the
/// web defaults (`{0, 1, 0}` / `0.3` / `0.1` / `0.0` -- the effect
/// path's spill fallback, not `chroma-key-engine.ts`'s `0.5`
/// settings-object default). `extra` maps start empty (a
/// synthesised record has no stored unknown keys to preserve).
/// The caller has already checked `effect.enabled`. Pure.
fn extractor_chroma_key_from_effect(
    effect: &model::Effect,
) -> model::ChromaKeySettings {
    let clamp_unit = |value: f64| {
        let clamped = value.clamp(0.0, 1.0);
        if clamped == 0.0 { 0.0 } else { clamped }
    };
    let channel = |name: &str, fallback: f64| -> f64 {
        match effect
            .params
            .get("keyColor")
            .and_then(|color| color.get(name))
            .and_then(|value| value.as_f64())
        {
            Some(value) if value.is_finite() => clamp_unit(value),
            _ => fallback,
        }
    };
    let unit = |key: &str, fallback: f64| -> f64 {
        match effect.params.get(key).and_then(|value| value.as_f64()) {
            Some(value) if value.is_finite() => clamp_unit(value),
            _ => fallback,
        }
    };
    model::ChromaKeySettings {
        enabled: true,
        key_color: model::Rgb {
            r: channel("r", 0.0),
            g: channel("g", 1.0),
            b: channel("b", 0.0),
            extra: std::collections::BTreeMap::new(),
        },
        tolerance: unit("tolerance", 0.3),
        edge_softness: unit("edgeSoftness", 0.1),
        spill_suppression: unit("spillSuppression", 0.0),
        extra: std::collections::BTreeMap::new(),
    }
}

/// The effective chroma key one clip exports with (T2616), resolved
/// with the web seed precedence (`crate::inspector`'s
/// `greenscreen_props_from_model_clip`): the FIRST `"chromaKey"`
/// entry in `clip.effects` (exact spelling, any enabled state;
/// `audio_effects` are never searched) wins over the typed
/// `clip.chroma_key` -- synthesised from its params while enabled,
/// and shadowing the typed settings (resolving to `None`) while
/// disabled. With no such effect, the typed settings carry while
/// enabled and resolve to `None` while disabled/absent (the
/// inspector writes `None` on disable; a web clip may still carry
/// a disabled record, which likewise keys nothing and never
/// rejects). Later `"chromaKey"` effects are ignored (the seed's
/// first-match rule; the per-clip carrier holds one key). Pure.
fn extractor_chroma_key(clip: &model::Clip) -> Option<model::ChromaKeySettings> {
    if let Some(effect) = clip
        .effects
        .iter()
        .find(|effect| effect.effect_type == "chromaKey")
    {
        return if effect.enabled {
            Some(extractor_chroma_key_from_effect(effect))
        } else {
            None
        };
    }
    clip.chroma_key
        .as_ref()
        .filter(|settings| settings.enabled)
        .cloned()
}

/// Web SpeedEngine speed bounds (`speed-engine.ts` `SPEED_MIN` /
/// `SPEED_MAX`): sanitized rates clamp into `0.1..=20.0` after the
/// reject check below.
const EXPORT_SPEED_MIN: f64 = 0.1;
const EXPORT_SPEED_MAX: f64 = 20.0;

/// Duration-vs-integral agreement tolerance (seconds) for the
/// speed-span reject in [`export_speed_segments`] (T2433 binding
/// decision: reject when `|clip.duration - ∫ds/rate(s)| > 1e-3`,
/// never clamp -- the K7 reject-never-clamp precedent).
const EXPORT_SPEED_DURATION_TOL_SEC: f64 = 1e-3;

/// Sanitize one web-domain playback rate: `Some(clamped)` for a
/// finite positive rate clamped to the web `0.1..=20.0` range
/// (`SpeedEngine.clampSpeed`), `None` for a non-finite or
/// non-positive rate (the extractor rejects those by name rather
/// than clamping them into a silently different playback).
fn sanitize_web_export_rate(rate: f64) -> Option<f64> {
    if rate.is_finite() && rate > 0.0 {
        Some(rate.clamp(EXPORT_SPEED_MIN, EXPORT_SPEED_MAX))
    } else {
        None
    }
}

/// One sanitized speed-ramp key in SOURCE domain (T2433): `time` is
/// seconds relative to the clip's source-span start (`in_point`),
/// matching web `SpeedEngine` (`originalDuration = outPoint -
/// inPoint`, key times fed to `getSpeedAtSourceTime` in that
/// relative domain). Deliberately NOT `crate::speed`'s
/// timeline-domain model, whose `segment_boundaries` must not be
/// reused for export.
#[derive(Debug, Clone)]
struct ExportSpeedKey {
    time: f64,
    speed: f64,
    easing: String,
}

/// One constant-rate export segment of a (possibly ramped) clip:
/// absolute source `[in_sec, out_sec]` played at `speed`, occupying
/// `timeline_duration == (out_sec - in_sec) / speed` (up to the
/// numeric-integration rounding the rate was derived from).
#[derive(Debug, Clone)]
struct ExportSpeedSegment {
    in_sec: f64,
    out_sec: f64,
    speed: f64,
    timeline_duration: f64,
}

/// Cubic-bezier easing solver, ported from web
/// `easing-functions.ts` `cubicBezier` (Newton-Raphson with a
/// bisection fallback; the fallback loop is bounded at 64
/// iterations where the web loop is unbounded -- same `1e-6`
/// tolerance, so results agree).
fn export_speed_cubic_bezier(t: f64, x1: f64, y1: f64, x2: f64, y2: f64) -> f64 {
    let cx = 3.0 * x1;
    let bx = 3.0 * (x2 - x1) - cx;
    let ax = 1.0 - cx - bx;
    let cy = 3.0 * y1;
    let by = 3.0 * (y2 - y1) - cy;
    let ay = 1.0 - cy - by;
    let sample_x = |u: f64| ((ax * u + bx) * u + cx) * u;
    let sample_y = |u: f64| ((ay * u + by) * u + cy) * u;
    let deriv_x = |u: f64| (3.0 * ax * u + 2.0 * bx) * u + cx;
    let mut u = t;
    for _ in 0..8 {
        let err = sample_x(u) - t;
        if err.abs() < 1e-6 {
            return sample_y(u);
        }
        let slope = deriv_x(u);
        if slope.abs() < 1e-6 {
            break;
        }
        u -= err / slope;
    }
    let mut lo = 0.0;
    let mut hi = 1.0;
    u = t;
    for _ in 0..64 {
        let x = sample_x(u);
        if (x - t).abs() < 1e-6 {
            break;
        }
        if t > x {
            lo = u;
        } else {
            hi = u;
        }
        u = (lo + hi) * 0.5;
    }
    sample_y(u)
}

fn export_speed_bounce_out(t: f64) -> f64 {
    const N1: f64 = 7.5625;
    const D1: f64 = 2.75;
    if t < 1.0 / D1 {
        N1 * t * t
    } else if t < 2.0 / D1 {
        let u = t - 1.5 / D1;
        N1 * u * u + 0.75
    } else if t < 2.5 / D1 {
        let u = t - 2.25 / D1;
        N1 * u * u + 0.9375
    } else {
        let u = t - 2.625 / D1;
        N1 * u * u + 0.984375
    }
}

fn export_speed_elastic_in(t: f64) -> f64 {
    const C4: f64 = (2.0 * std::f64::consts::PI) / 3.0;
    if t == 0.0 {
        0.0
    } else if t == 1.0 {
        1.0
    } else {
        -(2f64.powf(10.0 * t - 10.0)) * ((t * 10.0 - 10.75) * C4).sin()
    }
}

fn export_speed_elastic_out(t: f64) -> f64 {
    const C4: f64 = (2.0 * std::f64::consts::PI) / 3.0;
    if t == 0.0 {
        0.0
    } else if t == 1.0 {
        1.0
    } else {
        (2f64.powf(-10.0 * t)) * ((t * 10.0 - 0.75) * C4).sin() + 1.0
    }
}

fn export_speed_elastic_in_out(t: f64) -> f64 {
    const C5: f64 = (2.0 * std::f64::consts::PI) / 4.5;
    if t == 0.0 {
        0.0
    } else if t == 1.0 {
        1.0
    } else if t < 0.5 {
        -((2f64.powf(20.0 * t - 10.0)) * ((20.0 * t - 11.125) * C5).sin()) / 2.0
    } else {
        ((2f64.powf(-20.0 * t + 10.0)) * ((20.0 * t - 11.125) * C5).sin()) / 2.0 + 1.0
    }
}

/// Easing application ported from web `AnimationEngine.applyEasing` and
/// `EASING_FUNCTIONS` (`animation-engine.ts` /
/// `animation/easing-functions.ts`), for every `EasingType` name the
/// model can carry. `SpeedEngine.getSpeedAtSourceTime` shapes each
/// key interval with its START key's easing, which is how the
/// caller uses this. `"bezier"` carries no handles on a
/// `SpeedKeyframe` (the model has none), so it takes the web
/// default curve `(0.25, 0.1, 0.25, 1.0)` -- the same curve the
/// `"ease"` table entry uses. An unknown easing name falls back to
/// linear, exactly like `AnimationEngine.applyEasing`'s default
/// branch (documented divergence-free: web renders it linear too).
fn export_speed_easing(t: f64, easing: &str) -> f64 {
    let t = t.clamp(0.0, 1.0);
    const C1: f64 = 1.70158;
    const C2: f64 = C1 * 1.525;
    const C3: f64 = C1 + 1.0;
    match easing {
        "linear" => t,
        "ease" | "bezier" => export_speed_cubic_bezier(t, 0.25, 0.1, 0.25, 1.0),
        "ease-in" | "easeInQuad" => t * t,
        "ease-out" | "easeOutQuad" => 1.0 - (1.0 - t) * (1.0 - t),
        "ease-in-out" | "easeInOutQuad" => {
            if t < 0.5 {
                2.0 * t * t
            } else {
                1.0 - ((-2.0 * t + 2.0).powi(2)) / 2.0
            }
        }
        "hold" => {
            if t >= 1.0 {
                1.0
            } else {
                0.0
            }
        }
        "smoothstep" => t * t * (3.0 - 2.0 * t),
        "smootherstep" => t * t * t * (t * (t * 6.0 - 15.0) + 10.0),
        "snappy" => export_speed_cubic_bezier(t, 0.19, 1.0, 0.22, 1.0),
        "smooth" => export_speed_cubic_bezier(t, 0.4, 0.0, 0.2, 1.0),
        "easeInCubic" => t * t * t,
        "easeOutCubic" => 1.0 - (1.0 - t).powi(3),
        "easeInOutCubic" => {
            if t < 0.5 {
                4.0 * t * t * t
            } else {
                1.0 - ((-2.0 * t + 2.0).powi(3)) / 2.0
            }
        }
        "easeInQuart" => t.powi(4),
        "easeOutQuart" => 1.0 - (1.0 - t).powi(4),
        "easeInOutQuart" => {
            if t < 0.5 {
                8.0 * t * t * t * t
            } else {
                1.0 - ((-2.0 * t + 2.0).powi(4)) / 2.0
            }
        }
        "easeInQuint" => t.powi(5),
        "easeOutQuint" => 1.0 - (1.0 - t).powi(5),
        "easeInOutQuint" => {
            if t < 0.5 {
                16.0 * t.powi(5)
            } else {
                1.0 - ((-2.0 * t + 2.0).powi(5)) / 2.0
            }
        }
        "easeInSine" => 1.0 - ((t * std::f64::consts::FRAC_PI_2).cos()),
        "easeOutSine" => (t * std::f64::consts::FRAC_PI_2).sin(),
        "easeInOutSine" => -((std::f64::consts::PI * t).cos() - 1.0) / 2.0,
        "easeInExpo" => {
            if t == 0.0 {
                0.0
            } else {
                2f64.powf(10.0 * t - 10.0)
            }
        }
        "easeOutExpo" => {
            if t == 1.0 {
                1.0
            } else {
                1.0 - 2f64.powf(-10.0 * t)
            }
        }
        "easeInOutExpo" => {
            if t == 0.0 {
                0.0
            } else if t == 1.0 {
                1.0
            } else if t < 0.5 {
                2f64.powf(20.0 * t - 10.0) / 2.0
            } else {
                (2.0 - 2f64.powf(-20.0 * t + 10.0)) / 2.0
            }
        }
        "easeInCirc" => 1.0 - (1.0 - t * t).sqrt(),
        "easeOutCirc" => (1.0 - (t - 1.0).powi(2)).sqrt(),
        "easeInOutCirc" => {
            if t < 0.5 {
                (1.0 - (1.0 - (2.0 * t).powi(2)).sqrt()) / 2.0
            } else {
                ((1.0 - (-2.0 * t + 2.0).powi(2)).sqrt() + 1.0) / 2.0
            }
        }
        "easeInBack" => C3 * t.powi(3) - C1 * t * t,
        "easeOutBack" => 1.0 + C3 * (t - 1.0).powi(3) + C1 * (t - 1.0).powi(2),
        "easeInOutBack" => {
            if t < 0.5 {
                ((2.0 * t).powi(2) * (((C2 + 1.0) * 2.0 * t) - C2)) / 2.0
            } else {
                (((2.0 * t - 2.0).powi(2)) * (((C2 + 1.0) * (2.0 * t - 2.0)) + C2) + 2.0) / 2.0
            }
        }
        "easeInBackStrong" => {
            const OVERSHOOT: f64 = 2.70158;
            (OVERSHOOT + 1.0) * t.powi(3) - OVERSHOOT * t * t
        }
        "easeOutBackStrong" => {
            const OVERSHOOT: f64 = 2.70158;
            1.0 + (OVERSHOOT + 1.0) * (t - 1.0).powi(3) + OVERSHOOT * (t - 1.0).powi(2)
        }
        "easeInOutBackStrong" => {
            const OVERSHOOT: f64 = 2.70158 * 1.525;
            if t < 0.5 {
                ((2.0 * t).powi(2) * (((OVERSHOOT + 1.0) * 2.0 * t) - OVERSHOOT)) / 2.0
            } else {
                (((2.0 * t - 2.0).powi(2)) * (((OVERSHOOT + 1.0) * (2.0 * t - 2.0)) + OVERSHOOT) + 2.0) / 2.0
            }
        }
        "easeInElastic" => export_speed_elastic_in(t),
        "easeOutElastic" => export_speed_elastic_out(t),
        "easeInOutElastic" => export_speed_elastic_in_out(t),
        "easeInElasticSoft" => t + (export_speed_elastic_in(t) - t) * 0.65,
        "easeOutElasticSoft" => t + (export_speed_elastic_out(t) - t) * 0.65,
        "easeInOutElasticSoft" => t + (export_speed_elastic_in_out(t) - t) * 0.65,
        "easeInBounce" => 1.0 - export_speed_bounce_out(1.0 - t),
        "easeOutBounce" => export_speed_bounce_out(t),
        "easeInOutBounce" => {
            if t < 0.5 {
                (1.0 - export_speed_bounce_out(1.0 - 2.0 * t)) / 2.0
            } else {
                (1.0 + export_speed_bounce_out(2.0 * t - 1.0)) / 2.0
            }
        }
        "easeInBounceSmall" => t + (1.0 - export_speed_bounce_out(1.0 - t) - t) * 0.82,
        "easeOutBounceSmall" => t + (export_speed_bounce_out(t) - t) * 0.82,
        "easeInOutBounceSmall" => {
            let bounced = if t < 0.5 {
                (1.0 - export_speed_bounce_out(1.0 - 2.0 * t)) / 2.0
            } else {
                (1.0 + export_speed_bounce_out(2.0 * t - 1.0)) / 2.0
            };
            t + (bounced - t) * 0.82
        }
        // Unknown easing name: linear (web `applyEasing` fallback).
        _ => t,
    }
}

/// Rate at relative source time `s` (seconds from the span start),
/// ported from `SpeedEngine.getSpeedAtSourceTime`: no keys -> the
/// constant base rate; before/at the first key -> the first key's
/// rate; at/after the last key -> the last key's rate; between keys
/// -> `r1 + (r2 - r1) * easing(progress)` shaped by the START key's
/// easing. `keys` must be sorted ascending and deduped (see
/// [`sanitize_export_speed_keys`]).
fn export_speed_rate_at(keys: &[ExportSpeedKey], base_rate: f64, s: f64) -> f64 {
    if keys.is_empty() {
        return base_rate;
    }
    if s <= keys[0].time {
        return keys[0].speed;
    }
    let last = &keys[keys.len() - 1];
    if s >= last.time {
        return last.speed;
    }
    for pair in keys.windows(2) {
        let (a, b) = (&pair[0], &pair[1]);
        if s >= a.time && s <= b.time {
            let span = b.time - a.time;
            let progress = if span > 0.0 { (s - a.time) / span } else { 0.0 };
            let eased = export_speed_easing(progress, &a.easing);
            return a.speed + (b.speed - a.speed) * eased;
        }
    }
    base_rate
}

/// Numeric `∫[a, b] ds / rate(s)` over relative source times by
/// Simpson's rule (8 panels) on [`export_speed_rate_at`] -- the
/// local port of web's numeric playback-time integration
/// (`SpeedEngine.integratePlaybackTime`). A non-positive or
/// non-finite sampled rate (only reachable through an easing
/// overshoot interpolating a key interval through zero) rejects by
/// name instead of integrating through a singularity.
fn export_speed_integral_inv_rate(
    clip_id: &str,
    keys: &[ExportSpeedKey],
    base_rate: f64,
    a: f64,
    b: f64,
) -> Result<f64, String> {
    if b <= a {
        return Ok(0.0);
    }
    const PANELS: usize = 8;
    let h = (b - a) / PANELS as f64;
    let mut sum = 0.0;
    for i in 0..=PANELS {
        let s = a + h * i as f64;
        let rate = export_speed_rate_at(keys, base_rate, s);
        if !rate.is_finite() || rate <= 0.0 {
            return Err(format!(
                "stage 'extract': clip {clip_id}: speed rate {rate} at source \
                 time {s}s must be finite and > 0 (speed ramp cannot be \
                 integrated)"
            ));
        }
        let weight = if i == 0 || i == PANELS {
            1.0
        } else if i % 2 == 1 {
            4.0
        } else {
            2.0
        };
        sum += weight / rate;
    }
    Ok(sum * h / 3.0)
}

/// Sanitize a clip's model `speed_keyframes` into sorted
/// source-domain keys: keys with a negative or non-finite `time`
/// are dropped; a surviving key whose `speed` is non-finite or
/// `<= 0` rejects by name; surviving rates clamp to the web
/// `0.1..=20.0` range. Sorting is stable with keep-first dedupe of
/// exact duplicate times (mirroring `crate::speed::sanitize_speed_keys`
/// ordering, on the model's own fields).
fn sanitize_export_speed_keys(clip: &model::Clip) -> Result<Vec<ExportSpeedKey>, String> {
    let Some(raw_keys) = &clip.speed_keyframes else {
        return Ok(Vec::new());
    };
    let mut keys: Vec<ExportSpeedKey> = Vec::with_capacity(raw_keys.len());
    for key in raw_keys {
        if !key.time.is_finite() || key.time < 0.0 {
            continue;
        }
        let Some(speed) = sanitize_web_export_rate(key.speed) else {
            return Err(format!(
                "stage 'extract': clip {}: speed_keyframe {} at {}s: speed {} \
                 must be finite and > 0 (web SpeedEngine range \
                 {EXPORT_SPEED_MIN}..={EXPORT_SPEED_MAX})",
                clip.id, key.id, key.time, key.speed
            ));
        };
        keys.push(ExportSpeedKey {
            time: key.time,
            speed,
            easing: key.easing.clone(),
        });
    }
    keys.sort_by(|a, b| a.time.total_cmp(&b.time));
    let mut deduped: Vec<ExportSpeedKey> = Vec::with_capacity(keys.len());
    for key in keys {
        if matches!(deduped.last(), Some(prev) if prev.time == key.time) {
            continue;
        }
        deduped.push(key);
    }
    Ok(deduped)
}

/// Segment one clip into constant-rate export segments under the
/// web SpeedEngine semantics (T2433). The source span is
/// `out_point - in_point` when `out_point` is finite and greater
/// than `in_point`; without a ramp an unusable `out_point` falls
/// back to `duration * base_rate` (the old `in + duration` shape at
/// rate 1), while a ramped clip without a usable `out_point`
/// rejects (its span cannot be recovered from the timeline
/// duration alone). The integral `∫ds/rate(s)` over the span must
/// agree with `clip.duration` within `1e-3`s or the clip rejects by
/// name -- never clamped (K7 precedent, binding decision b).
///
/// No keys: a single segment at the sanitized base rate. With keys:
/// boundaries are the span ends plus every key time clipped into
/// the span; each key interval is subdivided into pieces of at
/// most `0.1`s of source, and each piece's constant rate is
/// `Δs / ∫ds/rate(s)` over that piece (Simpson integration), so
/// `Σ (out - in) / speed == ∫ds/rate(s) == clip.duration` (within
/// the `1e-3` agreement tolerance) by construction.
fn export_speed_segments(
    clip: &model::Clip,
    base_rate: f64,
    keys: &[ExportSpeedKey],
) -> Result<Vec<ExportSpeedSegment>, String> {
    let clip_id = clip.id.as_str();
    let duration = clip.duration;
    let span = if clip.out_point.is_finite() && clip.out_point > clip.in_point {
        clip.out_point - clip.in_point
    } else if !keys.is_empty() {
        return Err(format!(
            "stage 'extract': clip {clip_id}: speed-ramped clip requires a \
             valid out_point > in_point to determine its source span \
             (got in_point {}, out_point {})",
            clip.in_point, clip.out_point
        ));
    } else {
        duration * base_rate
    };
    if !span.is_finite() || span <= 0.0 {
        return Err(format!(
            "stage 'extract': clip {clip_id}: source span (out_point - \
             in_point) must be finite and > 0 (got {span})"
        ));
    }
    let span_end = clip.in_point + span;
    if !span_end.is_finite() {
        return Err(format!(
            "stage 'extract': clip {clip_id}: source range (in_point + span) \
             must be finite (got {span_end})"
        ));
    }
    if keys.is_empty() {
        let integral = span / base_rate;
        if (integral - duration).abs() > EXPORT_SPEED_DURATION_TOL_SEC {
            return Err(format!(
                "stage 'extract': clip {clip_id}: duration {duration} diverges \
                 from the speed integral {integral} (source span {span}s at \
                 speed {base_rate}) by more than {EXPORT_SPEED_DURATION_TOL_SEC}s; \
                 trim the clip or fix its speed, then export again"
            ));
        }
        return Ok(vec![ExportSpeedSegment {
            in_sec: clip.in_point,
            out_sec: span_end,
            speed: base_rate,
            timeline_duration: integral,
        }]);
    }
    // Boundaries: span ends plus key times clipped into the span,
    // sorted and deduped; each interval subdivided to <= 0.1s.
    let mut bounds: Vec<f64> = vec![0.0, span];
    for key in keys {
        if key.time > 0.0 && key.time < span {
            bounds.push(key.time);
        }
    }
    bounds.sort_by(|a, b| a.total_cmp(b));
    bounds.dedup_by(|a, b| *a == *b);
    let mut segments: Vec<ExportSpeedSegment> = Vec::new();
    let mut total_integral = 0.0;
    for pair in bounds.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if b <= a {
            continue;
        }
        let pieces = ((b - a) / 0.1).ceil().max(1.0) as usize;
        for piece in 0..pieces {
            let s0 = a + (b - a) * (piece as f64 / pieces as f64);
            let s1 = if piece + 1 == pieces {
                b
            } else {
                a + (b - a) * ((piece + 1) as f64 / pieces as f64)
            };
            let integral =
                export_speed_integral_inv_rate(clip_id, keys, base_rate, s0, s1)?;
            if !integral.is_finite() || integral <= 0.0 {
                return Err(format!(
                    "stage 'extract': clip {clip_id}: speed integral over \
                     source [{s0}, {s1}]s must be finite and > 0 (got {integral})"
                ));
            }
            let rate = (s1 - s0) / integral;
            if !rate.is_finite() || rate <= 0.0 {
                return Err(format!(
                    "stage 'extract': clip {clip_id}: speed rate {rate} over \
                     source [{s0}, {s1}]s must be finite and > 0"
                ));
            }
            total_integral += integral;
            segments.push(ExportSpeedSegment {
                in_sec: clip.in_point + s0,
                out_sec: clip.in_point + s1,
                speed: rate,
                timeline_duration: integral,
            });
        }
    }
    if (total_integral - duration).abs() > EXPORT_SPEED_DURATION_TOL_SEC {
        return Err(format!(
            "stage 'extract': clip {clip_id}: duration {duration} diverges \
             from the speed integral {total_integral} (source span {span}s \
             under its speed ramp) by more than \
             {EXPORT_SPEED_DURATION_TOL_SEC}s; trim the clip or fix its \
             speed ramp, then export again"
        ));
    }
    Ok(segments)
}

/// Pre-split ramped clips in a cloned project into per-segment
/// constant-speed clips for the delegated audio extractor (T2433
/// §4): each segment becomes a clip with `speed = rate_i`,
/// `speed_keyframes = None`, its own source `in/out_point` and a
/// timeline `duration`/`start_time` advanced by the segment's
/// timeline length, so `crate::audio_mixdown` (which reads only the
/// base speed) renders exactly the ramped audio. Fades are
/// timeline-domain: only the first segment keeps `fade_in` and only
/// the last keeps `fade_out` (fade origin rides the first segment).
/// Clips with freeze frames, an unusable base rate, or a ramp
/// [`export_speed_segments`] rejects are left unsplit -- the
/// delegation has no error channel, so freeze/broken ramps on
/// non-video tracks keep the extractor's base-speed behaviour; the
/// chosen video track's ramps were already validated with a named
/// reject before this point.
fn presplit_ramped_clips_for_audio(project: &mut model::Project) {
    for track in &mut project.timeline.tracks {
        let clips = std::mem::take(&mut track.clips);
        let mut out: Vec<model::Clip> = Vec::with_capacity(clips.len());
        for clip in clips {
            let has_ramp = clip
                .speed_keyframes
                .as_ref()
                .is_some_and(|keys| !keys.is_empty());
            let has_freeze = clip
                .freeze_frames
                .as_ref()
                .is_some_and(|frames| !frames.is_empty());
            if !has_ramp || has_freeze {
                out.push(clip);
                continue;
            }
            let base_rate = match sanitize_web_export_rate(clip.speed.unwrap_or(1.0)) {
                Some(rate) => rate,
                None => {
                    out.push(clip);
                    continue;
                }
            };
            let keys = match sanitize_export_speed_keys(&clip) {
                Ok(keys) if !keys.is_empty() => keys,
                _ => {
                    out.push(clip);
                    continue;
                }
            };
            let segments = match export_speed_segments(&clip, base_rate, &keys) {
                Ok(segments) => segments,
                Err(_) => {
                    out.push(clip);
                    continue;
                }
            };
            let count = segments.len();
            let mut cursor = clip.start_time;
            for (index, segment) in segments.iter().enumerate() {
                let mut seg_clip = clip.clone();
                seg_clip.id = format!("{}-seg{index}", clip.id);
                seg_clip.start_time = cursor;
                seg_clip.duration = segment.timeline_duration;
                seg_clip.in_point = segment.in_sec;
                seg_clip.out_point = segment.out_sec;
                seg_clip.speed = Some(segment.speed);
                seg_clip.speed_keyframes = None;
                if let Some(fade) = &clip.fade {
                    let first = index == 0;
                    let last = index + 1 == count;
                    if (first && fade.fade_in > 0.0) || (last && fade.fade_out > 0.0) {
                        seg_clip.fade = Some(model::ClipFade {
                            fade_in: if first { fade.fade_in } else { 0.0 },
                            fade_out: if last { fade.fade_out } else { 0.0 },
                            origin: if first { fade.origin.clone() } else { None },
                            extra: fade.extra.clone(),
                        });
                    } else {
                        seg_clip.fade = None;
                    }
                }
                cursor += segment.timeline_duration;
                out.push(seg_clip);
            }
        }
        track.clips = out;
    }
}

/// Trim extracted [`crate::audio_mixdown::MixdownClip`]s to the
/// half-open timeline range `[range_start, range_end)` (range-aware
/// extraction, T1723): the post-extraction counterpart of the video
/// trimming in `export_specs_from_project_core`, applied only when a
/// range was requested -- with no range the delegated extractor's
/// output is returned untouched.
///
/// A clip's timeline span is
/// `[timeline_start_sec, timeline_start_sec + effective_duration_sec())`
/// (where the effective duration is `(source_out_sec -
/// source_in_sec) / speed`, per
/// [`crate::audio_mixdown::MixdownClip::effective_duration_sec`]).
/// Clips whose span does not overlap the range (including boundary
/// touches: the span ends exactly at `range_start`, or starts exactly
/// at `range_end`) and clips with a non-finite/non-positive effective
/// duration are dropped. Kept clips are trimmed with the speed-aware
/// math mirroring the video side -- the source offset is the timeline
/// offset times `speed` (`source delta = timeline delta * speed`) --
/// and rebased so the range start is timeline `0`:
/// `source_in_sec += (intersect_start - clip_start) * speed`,
/// `source_out_sec = source_in_sec + intersect_duration * speed`,
/// `timeline_start_sec = intersect_start - range_start`. Fades are
/// timeline-domain (post-speed), so each fade is clipped to its
/// overlap with the retained window: the fade-in interval
/// `[0, fade_in_sec]` and the fade-out interval
/// `[effective_duration - fade_out_sec, effective_duration]` are
/// intersected with `[left_trim, left_trim + intersect_duration]`
/// (relative clip offsets), keeping a trimmed clip's fades inside its
/// new effective duration instead of leaving an over-long fade the
/// mixdown builder would reject.
fn trim_mixdown_clips_to_range(
    clips: Vec<crate::audio_mixdown::MixdownClip>,
    range_start: f64,
    range_end: f64,
) -> Vec<crate::audio_mixdown::MixdownClip> {
    fn overlap_len(start: f64, end: f64, window_start: f64, window_end: f64) -> f64 {
        (end.min(window_end) - start.max(window_start)).max(0.0)
    }
    let mut trimmed = Vec::with_capacity(clips.len());
    for mut clip in clips {
        let effective_duration_sec = clip.effective_duration_sec();
        if !effective_duration_sec.is_finite() || effective_duration_sec <= 0.0 {
            continue;
        }
        let clip_start = clip.timeline_start_sec;
        let clip_end = clip_start + effective_duration_sec;
        let intersect_start = clip_start.max(range_start);
        let intersect_end = clip_end.min(range_end);
        if intersect_end <= intersect_start {
            continue;
        }
        // Source seconds advance at `speed` source seconds per
        // timeline second (the inverse of the effective-duration
        // division above), so a timeline trim of `left_trim_sec`
        // removes `left_trim_sec * speed` of source.
        let speed = clip.speed;
        let left_trim_sec = intersect_start - clip_start;
        let intersect_duration_sec = intersect_end - intersect_start;
        let source_in_sec = clip.source_in_sec + left_trim_sec * speed;
        clip.source_out_sec = source_in_sec + intersect_duration_sec * speed;
        clip.source_in_sec = source_in_sec;
        let window_start_sec = left_trim_sec;
        let window_end_sec = left_trim_sec + intersect_duration_sec;
        clip.fade_in_sec =
            overlap_len(0.0, clip.fade_in_sec, window_start_sec, window_end_sec);
        clip.fade_out_sec = overlap_len(
            effective_duration_sec - clip.fade_out_sec,
            effective_duration_sec,
            window_start_sec,
            window_end_sec,
        );
        clip.timeline_start_sec = intersect_start - range_start;
        trimmed.push(clip);
    }
    trimmed
}

/// One validated Model-B xfade cut on the chosen track (T2462): the
/// extractor-internal plan for a pair transition, after every
/// phase-1 check in [`validate_track_xfade_transitions`] passes.
/// `cut_sec` is the ORIGINAL timeline cut (`A.start + A`'s effective
/// duration); rebasing by the export range start happens when the
/// join is emitted onto the final specs.
#[derive(Debug, Clone)]
struct XfadeCutPlan {
    transition_id: String,
    clip_a_id: String,
    clip_b_id: String,
    cut_sec: f64,
    /// Per-kind clamped stored duration
    /// (`crate::transitions::clamp_duration_for`).
    duration_sec: f64,
    alignment: crate::transitions::TransitionAlignment,
    /// ffmpeg `xfade` name (`xfade_transition_name(kind)`, or the
    /// directional variant when a `wipe`/`slide`
    /// `params.direction` deviates from its `"left"` default,
    /// T2557; always resolved here — the other 36 kinds are named
    /// rejects).
    ffmpeg_name: &'static str,
    /// Aligned window (`transition_window_at_cut(cut, D, alignment)`).
    window_start_sec: f64,
    window_end_sec: f64,
    /// Edge-segment speeds from the segmentation specs: the last
    /// segment of A drives its tail extension, the first of B its
    /// head extension (source seconds = timeline seconds × rate).
    tail_rate: f64,
    head_rate: f64,
    /// `params.audioFade === true` (strict/search: only the JSON
    /// boolean `true`; absent/false/anything else does not fold).
    audio_fade: bool,
}

/// Validate every transition on the chosen track for Model-B xfade
/// export (T2462, replacing the blanket cuts-only reject) and
/// return the cut plans in track-transition order. `mapped` is the
/// extractor's sorted `(clip, segment spec)` list AFTER per-clip
/// validation/segmentation, so edge-segment rates and the
/// multi-segment (speed-ramped) edge check read the real specs.
///
/// Per transition, all failures are named `stage 'extract':` `Err`s:
/// unknown kind (not a `TransitionKind::from_wire_str`); a kind with
/// no ffmpeg `xfade` equivalent (`xfade_transition_name` is `None`
/// — 10 kinds map, the other 36 reject by name, `morphCut`/`glitch`
/// included); not pair-shaped (`edge` set, or `clip_b_id` absent);
/// a deviating segmented param (see below); unknown
/// `clip_a_id`/`clip_b_id`; a pair that is not ADJACENT in the
/// sorted clip order; a duplicate transition for an
/// already-claimed adjacency. `params.holdDuration` is accepted
/// and IGNORED (accept-and-ignore, documented: the xfade filter
/// has no hold concept — storage carries it, rendering does not
/// read it).
///
/// Segmented params (T2557): ffmpeg `xfade` has no
/// direction/orientation/axis/corner option (only `transition` /
/// `duration` / `offset`), so for each key in
/// `crate::transitions::TRANSITION_PARAM_KEYS` present on the
/// stored transition, a value that deviates from its
/// `crate::transitions::param_default_for` default must resolve to
/// a directional ffmpeg name or reject by name -- it must never
/// silently drop at export. The only resolvable deviations are
/// `wipe`/`slide` `params.direction` (`left`/`right`/`up`/`down`
/// -> `wipeleft`/`wiperight`/`wipeup`/`wipedown` /
/// `slideleft`/`slideright`/`slideup`/`slidedown`, via
/// `directional_xfade_transition_name`); the resolved name lands
/// on the plan's `ffmpeg_name` and hence the emitted
/// [`XfadeJoin`]. Absent params and params at their defaults keep
/// the kind-only `xfade_transition_name` byte-identically. Every
/// other deviating value -- a non-default `corner` on
/// `pagePeel`/`inset`, a non-default `direction` on `blinds` /
/// `push` / `pageTurn` / ..., a non-default `orientation`/`axis`,
/// a segmented param on a kind that takes none, a non-string or
/// unknown wire value -- rejects as `transition <kind> with
/// <key>=<value> is not supported by the native exporter yet`
/// before the unmapped-kind reject below.
///
/// Geometry per adjacent pair (cut = `A.start_time +
/// A.effective_duration()`, `D` = per-kind clamped stored duration,
/// window from `transition_window_at_cut(cut, D, alignment)`):
/// `handles_fit_aligned` over the two neighbour spans; the head
/// handle `B`'s first-segment `in_sec - (cut - window_start) ×
/// head_rate >= 0` (there must be unused source before B's trim);
/// and the tail handle — A's extended `out_sec` (last segment out
/// plus `(window_end - cut) × tail_rate`) must stay within A's
/// media `metadata.duration + 1e-3` when that bound is known
/// (finite `> 0`); an unknown bound proceeds unguarded, exactly as
/// the base past-end guard documents. Phase-1 restriction: if
/// either edge clip segmented into multiple specs (a speed-ramped
/// clip), the transition rejects by name — extending one constant
/// segment of a ramp is deferred; a single constant-speed segment
/// at any rate (including `!= 1`) is fine.
///
/// Audio fades (T2462 §6): for plans with `audioFade === true` the
/// folded fades (`max(old, D/2)` on A's out / B's in, applied by
/// [`apply_xfade_audio_fades`] to the delegation clone) are
/// pre-validated here: each affected clip's resulting
/// `fade_in + fade_out` must not exceed its effective duration, or
/// extraction rejects by name before any delegation/spawn.
fn validate_track_xfade_transitions(
    project: &model::Project,
    track: &model::Track,
    mapped: &[(&model::Clip, ExportClipSpec)],
) -> Result<Vec<XfadeCutPlan>, String> {
    if track.transitions.is_empty() {
        return Ok(Vec::new());
    }
    // Sorted unique clips, in mapped (timeline) order.
    let mut sorted: Vec<&model::Clip> = Vec::new();
    for (clip, _) in mapped {
        if !sorted.iter().any(|seen| seen.id == clip.id) {
            sorted.push(clip);
        }
    }

    let mut plans: Vec<XfadeCutPlan> = Vec::with_capacity(track.transitions.len());
    let mut claimed_adjacency: BTreeMap<usize, String> = BTreeMap::new();
    for transition in &track.transitions {
        let transition_id = transition.id.as_str();
        let Some(kind) =
            crate::transitions::TransitionKind::from_wire_str(&transition.transition_type)
        else {
            return Err(format!(
                "stage 'extract': track {}: transition {transition_id}: unknown \
                 transition kind {:?} (not a known TransitionKind)",
                track.id, transition.transition_type
            ));
        };
        if let Some(edge) = &transition.edge {
            return Err(format!(
                "stage 'extract': track {}: transition {transition_id}: edge \
                 transitions are not supported for export (edge {edge:?} on clip \
                 {}); only pair transitions between adjacent clips render",
                track.id, transition.clip_a_id
            ));
        }
        let Some(clip_b_id) = transition.clip_b_id.as_deref() else {
            return Err(format!(
                "stage 'extract': track {}: transition {transition_id}: pair \
                 transitions require clip_b_id (clip_a_id {} has none); edge \
                 transitions are not supported for export yet",
                track.id, transition.clip_a_id
            ));
        };
        // Segmented params (T2557): never silently drop an edited
        // `direction`/`orientation`/`axis`/`corner`. Absent or
        // at-default (`param_default_for`) values keep the kind-only
        // `xfade_transition_name` below byte-identically; a
        // deviating `wipe`/`slide` direction resolves to its
        // directional ffmpeg name; every other deviating value
        // rejects by name here -- before the unmapped-kind reject,
        // so e.g. a `pagePeel` `corner=bottomLeft` names the corner
        // rather than only the missing xfade equivalent, while a
        // default-valued param on an unmapped kind still falls
        // through to that unmapped reject unchanged.
        let mut ffmpeg_name = crate::transitions::xfade_transition_name(kind);
        for key in crate::transitions::TRANSITION_PARAM_KEYS {
            let Some(value) = transition.params.get(key) else {
                continue;
            };
            if let Some(default) = crate::transitions::param_default_for(kind, key) {
                if value.as_str() == Some(default) {
                    continue;
                }
            }
            let mapped = value
                .as_str()
                .and_then(|direction| directional_xfade_transition_name(kind, key, direction));
            if let Some(mapped) = mapped {
                ffmpeg_name = Some(mapped);
                continue;
            }
            let rendered = value
                .as_str()
                .map(|s| s.to_string())
                .unwrap_or_else(|| value.to_string());
            return Err(format!(
                "stage 'extract': track {}: transition {transition_id}: transition \
                 {} with {key}={rendered} is not supported by the native exporter \
                 yet (ffmpeg xfade has no {key} parameter and no equivalent \
                 transition name for kind {} with {key}={rendered}; params.{key} \
                 edits must not silently drop at export)",
                track.id, transition.transition_type, transition.transition_type
            ));
        }
        let Some(ffmpeg_name) = ffmpeg_name else {
            return Err(format!(
                "stage 'extract': track {}: transition {transition_id}: transition \
                 kind {:?} ({kind}) has no ffmpeg xfade equivalent and is not \
                 supported for export yet",
                track.id, transition.transition_type
            ));
        };
        // `params.holdDuration`: accepted and ignored (see docs).
        let audio_fade =
            transition.params.get("audioFade").and_then(|value| value.as_bool()) == Some(true);
        let Some(pos_a) = sorted.iter().position(|clip| clip.id == transition.clip_a_id) else {
            return Err(format!(
                "stage 'extract': track {}: transition {transition_id}: unknown \
                 clip_a_id {:?} (no such clip on the track)",
                track.id, transition.clip_a_id
            ));
        };
        let Some(pos_b) = sorted.iter().position(|clip| clip.id == clip_b_id) else {
            return Err(format!(
                "stage 'extract': track {}: transition {transition_id}: unknown \
                 clip_b_id {clip_b_id:?} (no such clip on the track)",
                track.id
            ));
        };
        if pos_b != pos_a + 1 {
            return Err(format!(
                "stage 'extract': track {}: transition {transition_id}: pair \
                 (clip {} at clips[{pos_a}], clip {clip_b_id} at clips[{pos_b}]) \
                 is not adjacent in timeline order; xfade export requires \
                 adjacent clips",
                track.id, transition.clip_a_id
            ));
        }
        if let Some(previous_id) = claimed_adjacency.get(&pos_a) {
            return Err(format!(
                "stage 'extract': track {}: transition {transition_id}: \
                 duplicate transition at the cut between clips[{}] (clip {}) \
                 and clips[{}] (clip {clip_b_id}); transition {previous_id} \
                 already claims this cut",
                track.id, pos_a, transition.clip_a_id, pos_b
            ));
        }
        claimed_adjacency.insert(pos_a, transition_id.to_string());

        let clip_a = sorted[pos_a];
        let duration_sec = crate::transitions::clamp_duration_for(kind, transition.duration);
        let alignment = transition.alignment();
        let cut_sec = clip_a.start_time + clip_a.effective_duration();
        let (window_start_sec, window_end_sec) =
            crate::transitions::transition_window_at_cut(cut_sec, duration_sec, alignment);
        plans.push(XfadeCutPlan {
            transition_id: transition_id.to_string(),
            clip_a_id: transition.clip_a_id.clone(),
            clip_b_id: clip_b_id.to_string(),
            cut_sec,
            duration_sec,
            alignment,
            ffmpeg_name,
            window_start_sec,
            window_end_sec,
            // Filled from the edge specs in the geometry pass below.
            tail_rate: 1.0,
            head_rate: 1.0,
            audio_fade,
        });
    }

    // Geometry pass (handles / head / tail / ramped-edge), per plan.
    for plan in &mut plans {
        let clip_a = sorted
            .iter()
            .find(|clip| clip.id == plan.clip_a_id)
            .expect("validated adjacency: clip A is in the sorted list");
        let clip_b = sorted
            .iter()
            .find(|clip| clip.id == plan.clip_b_id)
            .expect("validated adjacency: clip B is in the sorted list");
        let handles = crate::transitions::transition_handles_aligned(
            plan.cut_sec,
            plan.duration_sec,
            plan.alignment,
            Some((
                clip_a.start_time,
                clip_a.start_time + clip_a.effective_duration(),
            )),
            Some((
                clip_b.start_time,
                clip_b.start_time + clip_b.effective_duration(),
            )),
        );
        if !crate::transitions::handles_fit_aligned(&handles, plan.duration_sec, plan.alignment) {
            return Err(format!(
                "stage 'extract': track {}: transition {}: duration {} ({:?}) \
                 does not fit the neighbouring clips at the cut {} between \
                 clip {} and clip {} (handles before {}s / after {}s, \
                 alignment {:?}); shorten the transition or lengthen a clip",
                track.id,
                plan.transition_id,
                plan.duration_sec,
                plan.ffmpeg_name,
                plan.cut_sec,
                plan.clip_a_id,
                plan.clip_b_id,
                handles.before_sec,
                handles.after_sec,
                plan.alignment
            ));
        }
        let a_specs: Vec<&ExportClipSpec> = mapped
            .iter()
            .filter(|(clip, _)| clip.id == plan.clip_a_id)
            .map(|(_, spec)| spec)
            .collect();
        let b_specs: Vec<&ExportClipSpec> = mapped
            .iter()
            .filter(|(clip, _)| clip.id == plan.clip_b_id)
            .map(|(_, spec)| spec)
            .collect();
        // Phase-1 restriction (see docs): a speed-ramped (multi-
        // segment) edge clip rejects; one constant segment at any
        // rate is fine.
        if a_specs.len() > 1 || b_specs.len() > 1 {
            let (ramped_id, count) = if a_specs.len() > 1 {
                (plan.clip_a_id.as_str(), a_specs.len())
            } else {
                (plan.clip_b_id.as_str(), b_specs.len())
            };
            return Err(format!(
                "stage 'extract': track {}: transition {}: clip {ramped_id} is \
                 speed-ramped ({count} constant-rate segments) at an xfade \
                 boundary; multi-segment ramped edges are not supported yet \
                 (phase-1)",
                track.id, plan.transition_id
            ));
        }
        let tail_spec = a_specs
            .last()
            .expect("clip A produced at least one spec (it is in mapped)");
        let head_spec = b_specs
            .first()
            .expect("clip B produced at least one spec (it is in mapped)");
        plan.tail_rate = tail_spec.speed;
        plan.head_rate = head_spec.speed;

        // Head handle: B's source must reach back before its
        // in_point by the window's before-cut part, at B's rate.
        let head_ext_sec = plan.cut_sec - plan.window_start_sec;
        let extended_head_in = head_spec.in_sec - head_ext_sec * plan.head_rate;
        if extended_head_in < -1e-9 {
            return Err(format!(
                "stage 'extract': track {}: transition {}: clip {} has \
                 insufficient head handle for the transition window \
                 (in_sec {} - {}s x head rate {} = {} < 0); move the clip's \
                 in-point earlier or shorten the transition",
                track.id,
                plan.transition_id,
                plan.clip_b_id,
                head_spec.in_sec,
                head_ext_sec,
                plan.head_rate,
                extended_head_in
            ));
        }

        // Tail handle: A's extended out must stay inside A's known
        // media duration (+1e-3, mirroring the base past-end guard);
        // an unknown bound (absent item, or non-finite/non-positive
        // `metadata.duration`) proceeds unguarded, documented.
        let tail_ext_sec = plan.window_end_sec - plan.cut_sec;
        let extended_out = tail_spec.out_sec + tail_ext_sec * plan.tail_rate;
        let bound_sec = project
            .media_library
            .items
            .iter()
            .find(|item| item.id == clip_a.media_id)
            .map(|item| item.metadata.duration)
            .filter(|duration| duration.is_finite() && *duration > 0.0);
        if let Some(bound_sec) = bound_sec {
            if extended_out > bound_sec + 1e-3 {
                return Err(format!(
                    "stage 'extract': track {}: transition {}: clip {} tail \
                     handle exceeds the media duration (extended out_sec \
                     {extended_out}s exceeds media duration {bound_sec}s); \
                     trim the clip or shorten the transition, then export again",
                    track.id, plan.transition_id, plan.clip_a_id
                ));
            }
        }
    }

    // Audio-fade pre-validation: folds that would leave a clip's
    // fade_in + fade_out past its own duration reject here (the
    // mixdown builder would refuse them later, after the video
    // encode). Accumulate per clip across plans (a middle clip can
    // fold on both sides), longer existing fades win (`max`).
    let mut proposed_fades: BTreeMap<String, (f64, f64)> = BTreeMap::new();
    for plan in &plans {
        if !plan.audio_fade {
            continue;
        }
        let half_sec = plan.duration_sec / 2.0;
        for (clip_id, is_clip_a) in [
            (plan.clip_a_id.as_str(), true),
            (plan.clip_b_id.as_str(), false),
        ] {
            let clip = sorted
                .iter()
                .find(|clip| clip.id == clip_id)
                .expect("validated adjacency: clip is in the sorted list");
            let entry = proposed_fades.entry(clip_id.to_string()).or_insert_with(|| {
                clip.fade
                    .as_ref()
                    .map_or((0.0, 0.0), |fade| (fade.fade_in, fade.fade_out))
            });
            if is_clip_a {
                entry.1 = entry.1.max(half_sec);
            } else {
                entry.0 = entry.0.max(half_sec);
            }
        }
    }
    for (clip_id, (folded_in, folded_out)) in &proposed_fades {
        let clip = sorted
            .iter()
            .find(|clip| &clip.id == clip_id)
            .expect("validated adjacency: clip is in the sorted list");
        let duration_sec = clip.effective_duration();
        if folded_in + folded_out > duration_sec + 1e-9 {
            return Err(format!(
                "stage 'extract': track {}: clip {clip_id}: audioFade folds \
                 (fade_in {folded_in}s + fade_out {folded_out}s from transition \
                 audio fades) exceed the clip duration {duration_sec}s; \
                 shorten the existing fades or the transition, then export again",
                track.id
            ));
        }
    }

    Ok(plans)
}

/// Fold `audioFade === true` transition fades into a cloned
/// project's clips for the delegated audio extractor (T2462 §6,
/// the [`presplit_ramped_clips_for_audio`] delegation precedent):
/// at each such pair, clip A's `fade_out` becomes
/// `max(old, D/2)` and clip B's `fade_in` becomes `max(old, D/2)`
/// (per-kind clamped `D` from the plan), creating a bare
/// [`model::ClipFade`] when the clip has none. Absent/false pairs
/// are untouched, and there is NO `acrossfade` — the folds ride the
/// clips' existing timeline fades into the mixdown exactly like
/// authored fades. Clips the capability filter already dropped are
/// skipped silently (they contribute no audio either way). Runs
/// BEFORE the ramp presplit on the clone, so original clip ids
/// still resolve (phase-1 ramped multi-segment edges already
/// rejected, so a folded clip is never presplit into `-segN` ids).
fn apply_xfade_audio_fades(
    project: &mut model::Project,
    track_id: &str,
    plans: &[XfadeCutPlan],
) {
    let Some(track) = project
        .timeline
        .tracks
        .iter_mut()
        .find(|track| track.id == track_id)
    else {
        return;
    };
    for plan in plans.iter().filter(|plan| plan.audio_fade) {
        let half_sec = plan.duration_sec / 2.0;
        if let Some(clip) = track.clips.iter_mut().find(|clip| clip.id == plan.clip_a_id) {
            let fade = clip.fade.get_or_insert(model::ClipFade {
                fade_in: 0.0,
                fade_out: 0.0,
                origin: None,
                extra: BTreeMap::new(),
            });
            fade.fade_out = fade.fade_out.max(half_sec);
        }
        if let Some(clip) = track.clips.iter_mut().find(|clip| clip.id == plan.clip_b_id) {
            let fade = clip.fade.get_or_insert(model::ClipFade {
                fade_in: 0.0,
                fade_out: 0.0,
                origin: None,
                extra: BTreeMap::new(),
            });
            fade.fade_in = fade.fade_in.max(half_sec);
        }
    }
}

/// Maximum nest-expansion depth (T2610): the recursion safety
/// bound on top of the cycle check. Web imposes no depth cap --
/// `descendantSequenceIds` (`sequences.ts:232-246`) traverses with
/// a visited set and `wouldCreateSequenceCycle`
/// (`sequences.ts:249-251`) only asks reachability -- so this cap
/// is deliberately generous; anything past it is a named reject,
/// never a stack overflow.
const MAX_NESTED_SEQUENCE_DEPTH: usize = 32;

/// Resolve one nest clip against the stored sequences and compute
/// its nest-local source window (T2610): cycle/depth/missing
/// checks, the ranged all-or-nothing rule, and the ordinary-clip
/// window + speed-integral agreement. Returns
/// `(sequence_id, window_start, window_end)` in *nested-timeline*
/// seconds (the domain the recursive extraction emits).
/// `nest_chain` is the sequence-id path currently being expanded
/// (seeded with the active sequence id at the entry points, so a
/// nest pointing at the active sequence is a self-cycle even
/// though its stored copy may be stale -- see
/// `model::Project::active_timeline`); sibling branches each get
/// their own chain, so reusing one sequence twice in different
/// branches is a DAG reuse, not a cycle. Every failure is a
/// named `stage 'extract':` `Err`.
fn resolve_nested_sequence_window(
    project: &model::Project,
    clip: &model::Clip,
    outer_rate: f64,
    range: Option<(f64, f64)>,
    nest_chain: &[String],
) -> Result<(String, f64, f64), String> {
    let clip_id = clip.id.as_str();
    let seq_id = clip
        .nested_sequence_id()
        .expect("caller checked is_nested_sequence_clip")
        .to_string();
    if nest_chain.iter().any(|id| id == &seq_id) {
        return Err(format!(
            "stage 'extract': clip {clip_id}: nested sequence {seq_id}: nested \
             sequence cycle detected (nest chain {} -> {seq_id} repeats a sequence \
             already being expanded; a sequence cannot contain itself)",
            nest_chain.join(" -> ")
        ));
    }
    if nest_chain.len() >= MAX_NESTED_SEQUENCE_DEPTH {
        return Err(format!(
            "stage 'extract': clip {clip_id}: nested sequence {seq_id}: nested \
             sequence depth exceeds the maximum supported depth of \
             {MAX_NESTED_SEQUENCE_DEPTH} (nest chain {})",
            nest_chain.join(" -> ")
        ));
    }
    if project.sequence_for_nest_clip(clip).is_none() {
        return Err(format!(
            "stage 'extract': clip {clip_id}: nested sequence {seq_id} is missing: \
             no stored sequence with id {seq_id} (sequence_for_nest_clip resolved \
             to None); restore the sequence or remove the nest clip, then export \
             again"
        ));
    }
    let duration = clip.effective_duration();
    if let Some((range_start, range_end)) = range {
        let nest_start = clip.start_time;
        let nest_end = nest_start + duration;
        let intersects = nest_end > range_start && nest_start < range_end;
        if intersects
            && (nest_start < range_start - 1e-3 || nest_end > range_end + 1e-3)
        {
            return Err(format!(
                "stage 'extract': clip {clip_id}: nested sequence {seq_id} partially \
                 overlaps the export range [{range_start}, {range_end}]: nest span \
                 [{nest_start}, {nest_end}] is not fully inside the range; partial \
                 nested-sequence range exports are not supported yet (widen the \
                 range to cover the whole nest clip or exclude it entirely)"
            ));
        }
    }
    let window_start = clip.in_point;
    let window_end = if clip.out_point.is_finite() && clip.out_point > clip.in_point {
        clip.out_point
    } else {
        clip.in_point + duration * outer_rate
    };
    if !window_end.is_finite() || window_end <= window_start {
        return Err(format!(
            "stage 'extract': clip {clip_id}: nested sequence {seq_id}: nest source \
             window [{window_start}, {window_end}] must be finite with end > start \
             (in_point {}, out_point {}, duration {duration})",
            clip.in_point, clip.out_point
        ));
    }
    let integral = (window_end - window_start) / outer_rate;
    if (integral - duration).abs() > 1e-3 {
        return Err(format!(
            "stage 'extract': clip {clip_id}: nested sequence {seq_id}: duration \
             {duration} diverges from the speed integral {integral} (nested source \
             window {}s at speed {outer_rate}) by more than 1e-3s; trim the nest \
             clip or fix its speed, then export again",
            window_end - window_start
        ));
    }
    Ok((seq_id, window_start, window_end))
}

/// Window-trim recursive video specs to the nest source window
/// and offset/scale them onto the outer timeline (T2610):
/// `timeline_start = nest.start_time + (intersect_start -
/// window_start) / outer_rate`, source bounds trimmed like the
/// ranged pass (`in += (intersect_start - local_start) *
/// speed`), and each spec's `speed` multiplied by the nest
/// rate. Black gap segments keep the builder's exact gap shape
/// (`in_sec` 0, `speed` 1.0 -- see `validate_concat_export_clips`)
/// with `out_sec` rescaled to the trimmed duration divided by
/// the nest rate, and are dropped entirely when `role` is
/// [`ClipRole::Overlay`] (an overlay gap is an absent spec, never
/// a black segment). Boundary touches trim to nothing and drop,
/// as in the ranged pass.
fn transform_nested_video_specs(
    inner_specs: Vec<ExportClipSpec>,
    clip: &model::Clip,
    role: ClipRole,
    window_start: f64,
    window_end: f64,
    outer_rate: f64,
) -> Vec<ExportClipSpec> {
    let nest_start = clip.start_time.max(0.0);
    let mut out: Vec<ExportClipSpec> = Vec::new();
    for spec in inner_specs {
        let is_gap = export_spec_is_black_gap(&spec);
        if is_gap && role == ClipRole::Overlay {
            continue;
        }
        let inner_speed = spec.speed;
        let local_start = spec.timeline_start;
        let local_end = local_start + (spec.out_sec - spec.in_sec) / inner_speed;
        let intersect_start = local_start.max(window_start);
        let intersect_end = local_end.min(window_end);
        if intersect_end <= intersect_start {
            continue;
        }
        let timeline_start = nest_start + (intersect_start - window_start) / outer_rate;
        if is_gap {
            out.push(ExportClipSpec {
                source: PathBuf::new(),
                in_sec: 0.0,
                out_sec: (intersect_end - intersect_start) / outer_rate,
                timeline_start,
                width: spec.width,
                height: spec.height,
                speed: 1.0,
                fps: spec.fps,
                stabilization: None,
                color_grading: None,
                crop: None,
                chroma_key: None,
                role,
            });
        } else {
            let in_sec = spec.in_sec + (intersect_start - local_start) * inner_speed;
            let out_sec = in_sec + (intersect_end - intersect_start) * inner_speed;
            out.push(ExportClipSpec {
                source: spec.source,
                in_sec,
                out_sec,
                timeline_start,
                width: spec.width,
                height: spec.height,
                speed: inner_speed * outer_rate,
                fps: spec.fps,
                stabilization: spec.stabilization,
                color_grading: spec.color_grading,
                crop: spec.crop,
                chroma_key: spec.chroma_key,
                role,
            });
        }
    }
    out
}

/// Window-trim recursive mixdown clips (nest-local domain) and
/// offset/scale them onto the outer timeline (T2610): the trim
/// reuses [`trim_mixdown_clips_to_range`] verbatim (source
/// bounds/fades clipped to the retained window, rebased to the
/// window start), then each clip's timeline start is offset by
/// the nest placement and divided by the nest rate, its `speed`
/// is multiplied by the nest rate, its timeline-domain fades
/// are divided by the rate, and its gain is folded with the nest
/// clip's volume (sanitized like the mixdown extractor's gains:
/// clamped `0.0..=4.0`, non-finite reads as unity). The nest
/// clip's own fades apply at the window edges -- a clip starting
/// at the window start takes the nest fade-in (scaled, clipped
/// to its effective duration, longer existing inner fade wins),
/// likewise the fade-out at the window end -- mirroring the
/// ordinary per-clip fade carriage.
fn transform_nested_audio_clips(
    local_audio: Vec<crate::audio_mixdown::MixdownClip>,
    clip: &model::Clip,
    window_start: f64,
    window_end: f64,
    outer_rate: f64,
) -> Vec<crate::audio_mixdown::MixdownClip> {
    fn sanitized_fade(value: f64) -> f64 {
        if value.is_finite() && value > 0.0 {
            value
        } else {
            0.0
        }
    }
    let trimmed = trim_mixdown_clips_to_range(local_audio, window_start, window_end);
    let nest_start = clip.start_time.max(0.0);
    let volume_factor: f32 = if clip.volume.is_finite() {
        clip.volume.clamp(0.0, 4.0) as f32
    } else {
        1.0
    };
    let (nest_fade_in, nest_fade_out) = match &clip.fade {
        Some(fade) => (
            sanitized_fade(fade.fade_in),
            sanitized_fade(fade.fade_out),
        ),
        None => (0.0, 0.0),
    };
    let window_duration = window_end - window_start;
    let mut out: Vec<crate::audio_mixdown::MixdownClip> =
        Vec::with_capacity(trimmed.len());
    for mut audio_clip in trimmed {
        let local_start = audio_clip.timeline_start_sec;
        let local_end = local_start + audio_clip.effective_duration_sec();
        audio_clip.timeline_start_sec = nest_start + local_start / outer_rate;
        audio_clip.speed *= outer_rate;
        audio_clip.gain *= volume_factor;
        audio_clip.fade_in_sec /= outer_rate;
        audio_clip.fade_out_sec /= outer_rate;
        let effective_duration = audio_clip.effective_duration_sec();
        if local_start <= 1e-3 && nest_fade_in > 0.0 {
            let scaled = (nest_fade_in / outer_rate).min(effective_duration);
            audio_clip.fade_in_sec = audio_clip.fade_in_sec.max(scaled);
        }
        if (local_end - window_duration).abs() <= 1e-3 && nest_fade_out > 0.0 {
            let scaled = (nest_fade_out / outer_rate).min(effective_duration);
            audio_clip.fade_out_sec = audio_clip.fade_out_sec.max(scaled);
        }
        out.push(audio_clip);
    }
    out
}

/// Expand one nest clip (T2610): resolve it, require the
/// referenced sequence to be single-visual-track eligible under
/// the same core rules (exactly one visible visual track with
/// clips, no track transitions anywhere in the nested timeline),
/// recursively extract that timeline on a synthetic project
/// (the outer project clone with its timeline swapped for the
/// nested one -- media library, sequences, settings and frame
/// rate therefore stay the outer project's, so nested specs
/// render at the outer export's rate/dimensions; `gap_fill`
/// threads through so inner gaps follow the outer entry), then
/// window-trim/offset/scale the returned video specs and audio
/// mixdown clips onto the outer timeline. Inner failures are
/// re-named once per level
/// (`clip <nest>: nested sequence <id>: <inner reason>`, the
/// single `stage 'extract':` prefix preserved), mirroring the
/// outer messages. Returns `(video_specs, audio_clips)` in the
/// outer timeline's absolute domain; the caller appends the
/// specs under the nest clip and parks the audio for the
/// post-delegation append (range trimming then applies to both
/// uniformly).
#[allow(clippy::too_many_arguments)]
fn expand_nested_sequence_clip(
    project: &model::Project,
    clip: &model::Clip,
    role: ClipRole,
    width: u32,
    height: u32,
    gap_fill: bool,
    range: Option<(f64, f64)>,
    nest_chain: &[String],
    media_paths: &dyn Fn(&str) -> Option<PathBuf>,
    outer_rate: f64,
) -> Result<
    (
        Vec<ExportClipSpec>,
        Vec<crate::audio_mixdown::MixdownClip>,
    ),
    String,
> {
    let clip_id = clip.id.clone();
    let (seq_id, window_start, window_end) =
        resolve_nested_sequence_window(project, clip, outer_rate, range, nest_chain)?;
    let sequence = project
        .sequence_for_nest_clip(clip)
        .expect("resolve_nested_sequence_window checked presence");
    let inner_timeline = sequence.timeline.clone();
    let (inner_visual_count, inner_visual_ids) = {
        let visual: Vec<&model::Track> = inner_timeline
            .tracks
            .iter()
            .filter(|track| {
                !track.hidden
                    && track.track_type != model::TrackType::Audio
                    && !track.clips.is_empty()
            })
            .collect();
        let ids: Vec<&str> = visual.iter().map(|track| track.id.as_str()).collect();
        (visual.len(), ids.join(", "))
    };
    if inner_visual_count > 1 {
        return Err(format!(
            "stage 'extract': clip {clip_id}: nested sequence {seq_id}: multi-track \
             compositing not supported yet inside a nested sequence: \
             {inner_visual_count} visible visual tracks ({inner_visual_ids})"
        ));
    }
    if inner_visual_count == 0 {
        return Err(format!(
            "stage 'extract': clip {clip_id}: nested sequence {seq_id}: no eligible \
             video clips: no visible video track with clips inside the nested \
             sequence"
        ));
    }
    for track in &inner_timeline.tracks {
        if !track.transitions.is_empty() {
            return Err(format!(
                "stage 'extract': clip {clip_id}: nested sequence {seq_id}: xfade \
                 track transitions inside a nested sequence are not supported yet \
                 ({} transition(s) on track {}); remove the transition inside the \
                 nested sequence, then export again",
                track.transitions.len(),
                track.id
            ));
        }
    }
    let mut inner_project = project.clone();
    inner_project.timeline = inner_timeline;
    let mut child_chain: Vec<String> = nest_chain.to_vec();
    child_chain.push(seq_id.clone());
    let (inner_specs, inner_audio, _inner_duration, inner_joins) =
        export_specs_from_project_core(
            &inner_project,
            media_paths,
            width,
            height,
            None,
            gap_fill,
            &child_chain,
        )
        .map_err(|err| {
            let inner = err.strip_prefix("stage 'extract': ").unwrap_or(&err);
            format!("stage 'extract': clip {clip_id}: nested sequence {seq_id}: {inner}")
        })?;
    if inner_joins.iter().any(|join| join.is_some()) {
        return Err(format!(
            "stage 'extract': clip {clip_id}: nested sequence {seq_id}: xfade track \
             transitions inside a nested sequence are not supported yet"
        ));
    }
    let video_specs = transform_nested_video_specs(
        inner_specs,
        clip,
        role,
        window_start,
        window_end,
        outer_rate,
    );
    if role == ClipRole::Base && video_specs.is_empty() {
        return Err(format!(
            "stage 'extract': clip {clip_id}: nested sequence {seq_id}: nest source \
             window [{window_start}, {window_end}] contains no video from the \
             nested sequence"
        ));
    }
    let audio_clips = transform_nested_audio_clips(
        inner_audio,
        clip,
        window_start,
        window_end,
        outer_rate,
    );
    Ok((video_specs, audio_clips))
}

/// Range-aware snapshot of a typed project into the two P0 builder
/// specs plus duration, completing the export-dialog range preference
/// (T1723): identical to [`export_specs_from_project`] when `range`
/// is `None`, and a trimmed slice of that snapshot when it is
/// `Some((start, end))`. Pure, like the base extractor: no I/O, no
/// spawn, never a partial spec; failures are `stage 'extract': ...`
/// named `Err`s exactly once.
///
/// `range: None` delegates to the shared core with no range and is
/// byte-identical to [`export_specs_from_project`]: same specs, same
/// audio clips (the mixdown delegation untouched), same returned
/// duration, and the same error strings in the same precedence -- the
/// full-file mapping and validation the base extractor documents
/// apply verbatim.
///
/// `range: Some((start, end))` is sanitized first: both bounds must
/// be finite with `0 <= start < end`, otherwise a `stage 'extract'`
/// `Err` naming the range. The end is then clamped to the timeline
/// end, defined here as the sanitized
/// [`model::Timeline::max_clip_end`] (finite and `> 0`, else `0`) --
/// deliberately *not* the stored `timeline.duration`, which may run
/// past the last clip: a range end beyond the last clip end clamps
/// down to it, and a range start at or beyond it (empty clamped
/// range) is an `Err` naming the range. The returned duration is the
/// clamped length `clamped_end - start`.
///
/// Validation scope: the chosen visible video track is validated
/// exactly as in the base extractor -- every clip on it, including
/// clips the range will drop (invalid speed/ramp, unsupported features,
/// unresolvable media, the past-media-end guard on the *untrimmed*
/// span, and the project-level rejects) -- and trimming happens on
/// the validated specs afterwards. A range therefore never exempts
/// an out-of-range clip from the track's own validation; it only
/// slices the resulting specs.
///
/// Video trimming: segments whose timeline span `[timeline_start,
/// timeline_start + (out_sec - in_sec) / speed)` overlaps the
/// half-open clamped range `[start, clamped_end)` are kept (boundary
/// touches do not overlap), where `speed` is each segment's own
/// constant rate (T2433: a speed-ramped clip contributes many
/// segment specs, each trimmed at its own rate, mirroring
/// [`crate::audio_mixdown::MixdownClip::effective_duration_sec`]).
/// Each kept spec is trimmed to the intersection:
/// `in_sec += (intersect_start - clip_start) * speed_rate`,
/// `out_sec = in_sec + intersect_duration * speed_rate`, and
/// `timeline_start` is rebased by minus the range start
/// (`intersect_start - start`), so the specs run back-to-back from
/// `0` -- the concat builder concatenates in slice order and ignores
/// absolute placement anyway, but the rebased values stay honest
/// timeline positions within the ranged export. Contiguity is then
/// judged on the rebased kept specs (T2591 gap-fill): empty time
/// inside the clamped range is filled with black gap segments in
/// the same rebased coordinates -- a leading gap (range start
/// before the first kept clip), an interior gap between kept
/// clips, and a trailing gap (the last kept clip ends before the
/// clamped range end) each become a [`black_gap_export_spec`]
/// sentinel (`timeline_start` rebased by minus the range start,
/// exactly as the kept specs are) instead of the previous `gap`
/// `Err`s. Gaps within the `1e-3` contiguity tolerance butt-join
/// unfilled, and overlaps between kept clips still reject by name.
/// The trailing fill runs only to the *clamped* range end: a
/// requested end past the timeline end clamps down to the latest
/// clip end on any track (above), so beyond-timeline time is never
/// black-padded -- the existing clamp semantics are preserved --
/// while empty head/tail *inside* the clamped range fills to the
/// range edges, matching the web ranged export, which renders
/// frames for the whole In/Out span (empty timeline renders as
/// black frames there). A range lying wholly in a gap still has no
/// kept clip and is an `Err` naming the range, as before. A filled
/// gap combined with any xfade track transition rejects by name
/// (ranged xfade itself is unchanged: a transition whose window
/// lies fully inside the clamped range still exports), and
/// multi-track projects keep the legacy multi-track reject here
/// (the multi-track overlay composition remains the full-file
/// gap-filled entry only).
///
/// Audio trimming: the mixdown clips come from the same delegation
/// as the base extractor and are then post-trimmed by
/// `trim_mixdown_clips_to_range` (see its docs): intersected with the
/// clamped range on their speed-adjusted timeline spans, source
/// times shifted by `timeline delta * speed`, timeline starts
/// rebased by minus the range start, fades clipped to the retained
/// window, and clips outside the range dropped. An all-dropped audio
/// result is simply empty (video-only ranged export), never an
/// error. The `sample_rate != 48000` project reject applies as in
/// the base extractor.
pub fn export_specs_from_project_ranged(
    project: &model::Project,
    media_paths: &dyn Fn(&str) -> Option<PathBuf>,
    width: u32,
    height: u32,
    range: Option<(f64, f64)>,
) -> Result<
    (
        Vec<ExportClipSpec>,
        Vec<crate::audio_mixdown::MixdownClip>,
        f64,
        Vec<Option<XfadeJoin>>,
    ),
    String,
> {
    // T2591: with a range set, enable gap-fill so empty time inside
    // the clamped range (edges included) exports as black segments
    // in range-relative coordinates; `None` keeps the legacy
    // full-file behaviour byte-identically (`gap_fill: false`).
    let gap_fill = range.is_some();
    // T2610: seed the nest-expansion chain with the active
    // sequence id (the live timeline is its mirror), so a nest
    // pointing at the active sequence is a named cycle.
    let nest_chain: Vec<String> = project.active_sequence_id.iter().cloned().collect();
    export_specs_from_project_core(
        project,
        media_paths,
        width,
        height,
        range,
        gap_fill,
        &nest_chain,
    )
}

/// Pure snapshot of a typed project into the two P0 builder specs,
/// the audio mixdown clips, and the timeline duration (see
/// [`export_specs_from_project_ranged`] for the range-aware variant).
///
/// Delegates to [`export_specs_from_project_ranged`] with
/// `range: None`, so the specs, audio clips, returned duration, and
/// every error string are exactly the full-file behaviour the shared
/// core documents below -- this entry point's behaviour is unchanged
/// by the range-aware refactor.
pub fn export_specs_from_project(
    project: &model::Project,
    media_paths: &dyn Fn(&str) -> Option<PathBuf>,
    width: u32,
    height: u32,
) -> Result<
    (
        Vec<ExportClipSpec>,
        Vec<crate::audio_mixdown::MixdownClip>,
        f64,
        Vec<Option<XfadeJoin>>,
    ),
    String,
> {
    export_specs_from_project_ranged(project, media_paths, width, height, None)
}

/// Gap-filled variant of [`export_specs_from_project`] (T2559,
/// MIGRATION 3.10.3 first compositing slice): identical single-track
/// mapping, validation, audio delegation, duration, and error
/// strings -- except that a leading or interior timeline gap on the
/// chosen video track is filled with a black gap segment (see
/// [`export_spec_is_black_gap`]) instead of the base extractor's
/// `gap ... not supported yet` reject, so a gapped single-track
/// project exports with black frames where the gap was. The
/// returned spec vec therefore interleaves black segments; feed it
/// to [`build_concat_export_args`] (which renders them as
/// `color=c=black` sources), not to [`build_xfade_export_args`]
/// with active joins.
///
/// Multi-track overlay (T2576, generalized to any count `>= 2`
/// in T2596): with two or more visible visual tracks, painter
/// order walks last-to-first (web `getVisibleTrackRenderOrder`,
/// `timeline-items.ts:57-69` -- the timeline stores the
/// front-most track at index 0), so the LAST stored track is
/// the base (bottom / first-rendered) and the tracks above it
/// are overlays folding upward in stored order `len-2, len-3,
/// ...` -- the FIRST stored track last, i.e. on top. Base specs
/// keep the single-track rules above verbatim (gap-fill
/// included, marked [`ClipRole::Base`]); overlay specs follow
/// them in the same vec in that FOLD order (every upper track's
/// specs, in fold order, marked [`ClipRole::Overlay`]), with
/// two relaxations per overlay track: overlay clips may have
/// leading/interior GAPS (no spec is emitted for a gap -- the
/// builder's `enable` window leaves the composite below
/// visible), while overlaps WITHIN one overlay track still
/// reject by name, citing that track. For exactly two tracks
/// the sole overlay is the first-stored track, byte-identical
/// to T2576. The returned joins stay parallel to the whole vec
/// (`specs.len() - 1`, all `None` here -- see the transition
/// reject below), so queue tuple consumers need no shape change.
/// Audio is the unchanged delegated extraction (see the core docs).
///
/// Named rejects that remain in this mode (no silent flatten/drop):
/// any multi-track project through the base/ranged entries
/// (the same `multi-track compositing not supported yet` error
/// as the base extractor, count included -- overlay is
/// full-file gap-filled only); any overlap between consecutive
/// clips on a track (unchanged on the base, named per overlay
/// track, citing its track id); any xfade track transition on
/// ANY track -- the base track combined with any overlay
/// track, or any transition on any overlay track at all
/// (overlay compositing and xfade joins do not compose yet); a filled gap
/// combined with any xfade track transition on the track (the join
/// fold has no slot for a black segment); and a filled gap when
/// `project.settings.frame_rate` is non-finite/non-positive (the
/// black segment needs a rate). This entry itself is full-file
/// only (it takes no range); the ranged entry gap-fills its
/// clamped range instead (T2591, edges included -- see
/// [`export_specs_from_project_ranged`]). A trailing portion past
/// the last clip in this full-file entry is not filled, mirroring
/// the base extractor (the returned duration may exceed the joined
/// video length, as before). Gaps within the
/// `1e-3` contiguity tolerance butt-join unfilled, exactly as
/// before. A gapless single-track project returns the base
/// extractor's tuple byte-identically (asserted in tests).
pub fn export_specs_from_project_gapfilled(
    project: &model::Project,
    media_paths: &dyn Fn(&str) -> Option<PathBuf>,
    width: u32,
    height: u32,
) -> Result<
    (
        Vec<ExportClipSpec>,
        Vec<crate::audio_mixdown::MixdownClip>,
        f64,
        Vec<Option<XfadeJoin>>,
    ),
    String,
> {
    // T2610: seed the nest-expansion chain with the active
    // sequence id (see [`export_specs_from_project_ranged`]).
    let nest_chain: Vec<String> = project.active_sequence_id.iter().cloned().collect();
    export_specs_from_project_core(
        project,
        media_paths,
        width,
        height,
        None,
        true,
        &nest_chain,
    )
}

/// Pure snapshot of a typed project into the two P0 builder specs
/// (EXPORT-RUNNER-INTEGRATION-SPEC Phase 0, §4): the cuts-only video
/// [`ExportClipSpec`]s, the audio [`crate::audio_mixdown::MixdownClip`]s,
/// and the timeline duration in seconds. No I/O, no spawn, no wiring --
/// a future stage runner feeds the specs to
/// [`build_concat_export_args`] and
/// [`crate::audio_mixdown::build_timeline_mixdown_args`]. All validation
/// failures are named `Err`s (`stage 'extract': ...`, §8); the function
/// never returns a partial spec.
///
/// Media resolution (§4.1, adapted): `media_paths` is the resolver
/// (the same shape the mixdown extractor takes), authoritative for
/// every clip; the media library is consulted only to reject image
/// media on the video track, to type audio capability (§4.3
/// below), and for the K7-CLAMP §8 past-end source bound on video
/// clips (see the video mapping below). A video clip whose media
/// resolves to `None`/empty is a loud `Err` naming clip and media --
/// never a silent skip.
///
/// Video mapping (§4.2): P0 accepts exactly one visible visual track
/// (visible tracks with clips whose type is not audio); a second one
/// is `Err` ("multi-track compositing not supported yet"), hidden
/// tracks are skipped wholesale, and empty tracks do not count.
/// Sole exception (T2576, generalized in T2596): the full-file
/// gap-filled entry (`gap_fill` with no range) accepts ANY count
/// `>= 2` of visible visual tracks -- the last stored is the base
/// (bottom/first-rendered; the timeline stores front-most at
/// index 0, so painter order walks last-to-first, web
/// `getVisibleTrackRenderOrder` in `timeline-items.ts:57-69`) and
/// every track above it is an overlay folding upward in stored
/// order `len-2, len-3, ...`, first-stored last/on-top -- mapping
/// each overlay track through the same per-clip rules with gaps
/// allowed and overlaps within that track rejected by name,
/// specs appended after the base specs in fold order with
/// `role: ClipRole::Overlay`, and any transition on any selected
/// track rejecting by name. That
/// track must be a video track (an image/text/graphics-only timeline
/// names the unsupported kind). Its clips are sorted by `start_time`
/// and must be contiguous from 0: the first clip starts at 0 (±1e-3)
/// and each next clip starts within 1e-3 s of the previous clip's end
/// -- a gap or overlap between consecutive clips is an `Err` naming
/// both clip indices, because the concat builder butt-joins in slice
/// order and cannot represent either. The gap-filled entries fill a
/// gap with a black segment instead (full-file here; ranged within
/// its clamped range and edges, T2591); overlaps still reject there.
/// Per clip: `source` from
/// `media_paths`, and one or more segment specs (T2433 speed
/// segmentation, see [`export_speed_segments`]): `in_sec`/`out_sec`
/// are the segment's absolute source bounds, `timeline_start` is
/// cumulative from `start_time`, `speed` is the segment rate and
/// `fps` is `settings.frame_rate`. At rate 1 with no ramp this is
/// exactly the old single-spec mapping (`in_point` ..
/// `in_point + duration`). `width`/`height` = the `width`/`height`
/// parameters for EVERY clip (dialog-authoritative output size;
/// zero/odd is an `Err`), so the builder stretches every clip to
/// the output dimensions (the documented P0 aspect behaviour, spec
/// §14.1). P0 rejects, naming the clip and feature: a non-finite/
/// non-positive base or ramp-key `speed`, a ramped clip without a
/// usable `out_point`, `|clip.duration - ∫ds/rate(s)| > 1e-3`,
/// `reversed`, keyframes / freeze frames, enabled effects
/// whose kind the export filter chain cannot render (supported
/// enabled effects pass -- the runner threads them globally, see
/// [`extractor_effect_is_supported`]), enabled stabilization
/// (passes -- carried on the spec's `stabilization` field for the
/// stage `'stabilize'` runner, which probe-gates the ffmpeg
/// build; disabled/absent stabilization maps to `None` and never
/// rejects, mirroring disabled effects),
/// non-identity transform (a crop is carried, see below),
/// non-`normal` blend mode,
/// time interpolation /
/// object removal, image media, visible
/// text/shape/svg/sticker clip collections,
/// a source range (`in_point + source span`) exceeding the
/// media item's known `metadata.duration` by > 1e-3 (K7-CLAMP §8:
/// tolerance `1e-3`, mirroring `TOL_SEC` -- a clip trimmed exactly to
/// the container duration passes, only genuinely past-end spans are
/// rejected, naming the clip and the media duration), and
/// non-finite/negative `start_time`/`in_point` or a
/// non-positive/non-finite `duration`. An unknown bound -- the media
/// item is absent from the library, or its `metadata.duration` is
/// the `0.0` unknown sentinel / non-finite / non-positive -- never
/// rejects: the clip proceeds unguarded, exactly as before §8.
/// A present `color_grading` (T2565) is carried verbatim on every
/// spec of the clip ([`ExportClipSpec::color_grading`]) and rendered
/// per input by the builders (white balance then grade chain); only
/// its sub-shapes with no filter-chain mapping (clip LUT tables,
/// tone, vignette, non-flat hue curves -- see
/// `color_grading_unsupported_reason`) reject by name. A present
/// `transform.crop` (T2593) is likewise carried verbatim on every
/// spec of the clip ([`ExportClipSpec::crop`]) and rendered per
/// input before `scale=` by the builders; only malformed stored
/// crops (non-finite or out-of-frame fractions -- see
/// `crop_malformed_reason`) reject by name. The effective chroma
/// key (T2616: first `"chromaKey"` effect synthesised from its
/// params, else the typed settings, enabled only -- see
/// `extractor_chroma_key`) is likewise carried on every spec
/// ([`ExportClipSpec::chroma_key`]) and rendered per input after
/// crop, before `scale=`; only a malformed enabled key
/// (non-finite or out-of-`0..=1` fields -- see
/// `chroma_key_malformed_reason`) rejects by name, and a disabled
/// or absent key resolves to `None` and never rejects.
/// Audio clips are deliberately not past-end-guarded here (§8's
/// sketch covers the video [`ExportClipSpec`]s only; the delegated
/// mixdown extractor handles audio spans separately).
///
/// Audio mapping (§4.3, delegated): the returned mixdown clips come
/// from [`crate::audio_mixdown::mixdown_clips_from_project`] run on a
/// capability-filtered clone when the two capability rules differ
/// (see [`extractor_audio_clip_capable`]: typed media follows the
/// §4.3 metadata rule in both, but the delegated extractor presumes
/// library-absent media audio-capable on any track, so untyped
/// video-track clips are filtered out here instead of leaking into
/// the mixdown). The landed extractor already implements the web
/// audibility rule (not the mixer-panel rule) and the folded
/// clip×track×master gain, pan, fades and speed -- rather than
/// duplicating that gain math here. Deviations that follow from the
/// delegation: the §4.3 builder-gap `Err`s that extractor documents
/// as not-read (audio `reversed`, `pitch_correction == Some(false)`,
/// `audio_track_index != 0`, fade origins, automation/rack effects)
/// are not applied, and audio clips are not window-clamped to the
/// returned duration (the reused extractor takes no window). The one
/// §4.3 project-level reject applied here is `sample_rate != 48000`
/// (the mixdown builder pins 48 kHz). Ramped clips are pre-split
/// into constant-speed segment clips on the clone before
/// delegation (T2433 §4, [`presplit_ramped_clips_for_audio`]) since
/// the delegated extractor ignores `speed_keyframes`. A project with no audible
/// audio clips yields an empty audio vec (video-only export).
///
/// Duration (§4.1): `max(timeline.duration, timeline.max_clip_end())`
/// with non-finite/non-positive fields sanitized to 0; the result
/// must be finite and > 0.
///
/// Nested sequences (T2610): a clip with
/// `clip.is_nested_sequence_clip()` is expanded in place of the
/// media lookup (see the module docs and
/// [`expand_nested_sequence_clip`]): the referenced sequence is
/// recursively extracted through this same core on a synthetic
/// project (single visible visual track, no transitions inside),
/// window-trimmed to the nest clip's source window and
/// offset/scaled by its placement, and its audio (this core's
/// returned mixdown clips for the nested timeline) is appended
/// to the outer mixdown in the outer timeline domain before the
/// range trim. Missing/cyclic/too-deep nest targets, a
/// multi-track or transition-bearing nested timeline, a nest
/// only partially inside the export range, and a nest clip's own
/// speed ramp/grading/crop/stabilization all reject by name.
/// Expanded specs sit under the nest clip in `mapped`, so the
/// contiguity, range and overlay passes below judge them exactly
/// like ordinary specs; an xfade transition touching a nest clip
/// rejects by name before validation.
///
/// Track transitions (T2462 Model B xfade export): the fourth
/// return element is the per-spec-boundary join vec
/// (`joins[i]` joins spec `i` to `i + 1`; `specs.len() - 1`
/// entries, all `None` on a cuts-only track, so legacy behaviour
/// is byte-identical). Each pair transition on the chosen track
/// is validated by [`validate_track_xfade_transitions`] (known
/// kind, ffmpeg `xfade` name, pair shape, segmented params
/// (directional mapping / named rejects, T2557), adjacency,
/// duplicates, handle + ramped-edge checks); its source-handle
/// extensions are applied to the final specs after the
/// contiguity/range passes (A's last spec `out_sec` grows by
/// `(window_end - cut) × rate`, B's first spec `in_sec` shrinks by
/// `(cut - window_start) × rate`, `timeline_start` unchanged) and
/// the join is emitted at the rebased cut. The returned duration
/// is unchanged (extensions cancel the `xfade` overlaps).
/// `params.audioFade === true` folds `D/2` fades into the audio
/// delegation clone (no `acrossfade`); `params.holdDuration` is
/// accepted and ignored. Ranged exports reject a transition whose
/// window is not fully inside the clamped range (phase-1); a filled
/// gap (full-file or ranged, T2591) combined with any transition
/// rejects by name instead.
fn export_specs_from_project_core(
    project: &model::Project,
    media_paths: &dyn Fn(&str) -> Option<PathBuf>,
    width: u32,
    height: u32,
    range: Option<(f64, f64)>,
    // T2559/T2591: fill timeline gaps on the chosen track with black
    // gap segments instead of rejecting them. The full-file
    // gap-filled entry passes `true` with no range; the ranged
    // entry passes `true` exactly when a range is set (fills are
    // then judged in rebased range coordinates, edges included);
    // `false` (ranged entry with `None`) is the legacy full-file
    // behaviour, byte-identical.
    gap_fill: bool,
    // T2610: sequence ids on the current nest-expansion path
    // (empty at the top level except the active-sequence seed the
    // entry points pass). A nest clip resolving into this chain
    // is a cycle; the recursive call in
    // `expand_nested_sequence_clip` passes chain + its sequence.
    nest_chain: &[String],
) -> Result<
    (
        Vec<ExportClipSpec>,
        Vec<crate::audio_mixdown::MixdownClip>,
        f64,
        Vec<Option<XfadeJoin>>,
    ),
    String,
> {
    // Contiguity tolerance (spec §4.2): first clip at 0, each next
    // clip within this of the previous clip's end.
    const TOL_SEC: f64 = 1e-3;

    if width == 0 || width % 2 == 1 {
        return Err(format!(
            "stage 'extract': width must be positive and even (got {width})"
        ));
    }
    if height == 0 || height % 2 == 1 {
        return Err(format!(
            "stage 'extract': height must be positive and even (got {height})"
        ));
    }

    // Range-aware extraction (T1723): sanitize the optional range up
    // front (after the dimension checks, so a bad size still errors
    // first exactly as before). Only the basic shape is judged here;
    // clamping the end to the timeline end happens on the ranged
    // branch below, where the sanitized timeline end is in hand.
    // `None` skips this entirely and keeps the full-file behaviour
    // byte-identical.
    let sanitized_range: Option<(f64, f64)> = match range {
        Some((range_start, range_end)) => {
            if !range_start.is_finite()
                || !range_end.is_finite()
                || range_start < 0.0
                || range_start >= range_end
            {
                return Err(format!(
                    "stage 'extract': range ({range_start}, {range_end}) is \
                     invalid: range must be finite with 0 <= start < end \
                     (got start {range_start}, end {range_end})"
                ));
            }
            Some((range_start, range_end))
        }
        None => None,
    };

    // Exactly one visible visual track (with clips); hidden tracks
    // are skipped wholesale and audio tracks are not visual.
    let visual_tracks: Vec<&model::Track> = project
        .timeline
        .tracks
        .iter()
        .filter(|track| {
            !track.hidden
                && track.track_type != model::TrackType::Audio
                && !track.clips.is_empty()
        })
        .collect();
    // T2576 two-track overlay, generalized to any count >= 2 in
    // T2596 (gap-filled full-file entry only -- the ranged entry
    // also passes `gap_fill` since T2591, so the no-range
    // condition is what keeps the legacy multi-track reject on
    // ranged exports unchanged): visible visual tracks split
    // into base = LAST stored (bottom / first-rendered -- the
    // timeline stores the front-most track at index 0, so
    // painter order walks last-to-first; web
    // `getVisibleTrackRenderOrder`, `timeline-items.ts:57-69`)
    // and overlays = every track above the base, in FOLD order
    // (stored[len-2] first, then len-3, ..., first-stored last /
    // on-top). Empty tracks do not count (the filter above
    // requires clips), so the base is the last stored track WITH
    // clips and an all-empty project keeps the no-eligible-clips
    // reject below verbatim. Every other multi-track shape
    // (base/ranged entries) keeps the legacy named reject.
    let overlay_enabled =
        gap_fill && sanitized_range.is_none() && visual_tracks.len() >= 2;
    if visual_tracks.len() > 1 && !overlay_enabled {
        let ids: Vec<&str> = visual_tracks.iter().map(|track| track.id.as_str()).collect();
        return Err(format!(
            "stage 'extract': multi-track compositing not supported yet: {} visible \
             visual tracks ({})",
            visual_tracks.len(),
            ids.join(", ")
        ));
    }
    let Some(track) = visual_tracks.last() else {
        return Err(
            "stage 'extract': no eligible video clips: no visible video track with clips"
                .to_string(),
        );
    };
    let track = *track;
    // Overlay tracks in fold order (see the gate above); empty
    // when overlay compositing is not enabled (a single track --
    // a rejected multi-track shape already returned). For
    // exactly two tracks this is just the first-stored track, so
    // the emitted specs stay byte-identical to T2576.
    let overlay_tracks: Vec<&model::Track> = if overlay_enabled {
        visual_tracks[..visual_tracks.len() - 1]
            .iter()
            .rev()
            .copied()
            .collect()
    } else {
        Vec::new()
    };
    // Every selected track must be a video track (the base always;
    // each overlay when present) -- the legacy per-kind rejects,
    // applied per selected track.
    for selected_track in std::iter::once(track).chain(overlay_tracks.iter().copied()) {
        match selected_track.track_type {
            model::TrackType::Video => {}
            model::TrackType::Image => {
                return Err(format!(
                    "stage 'extract': track {}: image clips are not supported yet \
                     (cuts-only P0 requires video)",
                    selected_track.id
                ));
            }
            model::TrackType::Text => {
                return Err(format!(
                    "stage 'extract': track {}: text clips are not supported yet \
                     (cuts-only P0 requires video)",
                    selected_track.id
                ));
            }
            model::TrackType::Graphics => {
                return Err(format!(
                    "stage 'extract': track {}: graphics clips are not supported yet \
                     (cuts-only P0 requires video)",
                    selected_track.id
                ));
            }
            model::TrackType::Audio => {
                return Err(format!(
                    "stage 'extract': track {}: no eligible video clips",
                    selected_track.id
                ));
            }
        }
    }
    // Track transitions (T2462 Model B): no longer a blanket reject.
    // Every transition on this track is validated after the per-clip
    // mapping/segmentation below (`validate_track_xfade_transitions`:
    // kind/name/pair/segmented-params/adjacency/duplicates, handle geometry,
    // ramped-edge phase-1 restriction, audio-fade pre-validation),
    // and its source-handle extensions are applied to the FINAL
    // specs after the contiguity/range passes.

    // Visible text/shape/svg/sticker side collections have no P0
    // rendering (spec §4.2, P4b territory): name them, never drop them.
    for (label, count) in [
        (
            "text clips",
            project
                .text_clips
                .as_ref()
                .map_or(0, |clips| clips.len()),
        ),
        (
            "shape clips",
            project
                .shape_clips
                .as_ref()
                .map_or(0, |clips| clips.len()),
        ),
        (
            "svg clips",
            project.svg_clips.as_ref().map_or(0, |clips| clips.len()),
        ),
        (
            "sticker clips",
            project
                .sticker_clips
                .as_ref()
                .map_or(0, |clips| clips.len()),
        ),
    ] {
        if count > 0 {
            return Err(format!(
                "stage 'extract': {label} are not supported yet (cuts-only P0)"
            ));
        }
    }

    // Per-clip validation and mapping, in stored track order; the
    // timeline sort and contiguity pass run afterwards. T2576/
    // T2596: the loop runs once per selected track (base first,
    // then each overlay track in fold order) with the identical
    // per-clip rules; the per-track sort below keeps each track's
    // segments generated-order, and `mapped` stays the BASE
    // track's specs (every downstream pass is base-only) while
    // `overlays_mapped[i]` parks overlay_tracks[i]'s specs,
    // appended after the contiguity passes in fold order.
    let mut mapped: Vec<(&model::Clip, ExportClipSpec)> = Vec::new();
    let mut overlays_mapped: Vec<Vec<(&model::Clip, ExportClipSpec)>> = Vec::new();
    // T2610: audio clips expanded from nest clips on any selected
    // track (base or overlay), in the outer timeline's absolute
    // domain. The delegated outer mixdown extractor reads only
    // `project.timeline`, so a nest's sound arrives exclusively
    // through here; appended to the delegated result below,
    // before the range trim.
    let mut nested_audio_clips: Vec<crate::audio_mixdown::MixdownClip> = Vec::new();
    // Outer audibility for that collected nest audio, mirroring the
    // delegated mixdown extractor's web rule (`!muted && (!any_solo
    // || solo || solo_safe)`, hidden excluded -- selected visual
    // tracks are never hidden here): a muted or solo-suppressed
    // nest track must not resurrect its nested sound through the
    // expansion path. `any_solo` counts only tracks holding an
    // audio-capable clip under this extractor's capability rule.
    let outer_any_solo = project.timeline.tracks.iter().any(|track| {
        !track.hidden
            && track.solo
            && track
                .clips
                .iter()
                .any(|clip| extractor_audio_clip_capable(project, track.track_type, clip))
    });
    let selected_tracks: Vec<(&model::Track, ClipRole)> =
        std::iter::once((track, ClipRole::Base))
            .chain(
                overlay_tracks
                    .iter()
                    .map(|overlay| (*overlay, ClipRole::Overlay)),
            )
            .collect();
    for (selected_track, selected_role) in selected_tracks {
        let mut track_mapped: Vec<(&model::Clip, ExportClipSpec)> =
            Vec::with_capacity(selected_track.clips.len());
        for clip in &selected_track.clips {
        let clip_id = clip.id.as_str();
        if !clip.start_time.is_finite() {
            return Err(format!(
                "stage 'extract': clip {clip_id}: start_time must be finite (got {})",
                clip.start_time
            ));
        }
        let duration = clip.effective_duration();
        if duration <= 0.0 {
            return Err(format!(
                "stage 'extract': clip {clip_id}: duration must be finite and > 0 \
                 (got {})",
                clip.duration
            ));
        }
        if !clip.in_point.is_finite() {
            return Err(format!(
                "stage 'extract': clip {clip_id}: in_point must be finite (got {})",
                clip.in_point
            ));
        }
        if clip.in_point < 0.0 {
            return Err(format!(
                "stage 'extract': clip {clip_id}: in_point must be >= 0 (got {})",
                clip.in_point
            ));
        }
        // Speed (T2433): the web SpeedEngine semantics are
        // authoritative for shared projects. The base rate rejects
        // when non-finite/non-positive and clamps to the web
        // `0.1..=20.0` range; ramp keys sanitize the same way (see
        // `sanitize_export_speed_keys`). Segmentation + the
        // duration-vs-integral reject happen below once the source
        // is resolved (`export_speed_segments`).
        let base_rate_raw = clip.speed.unwrap_or(1.0);
        let Some(base_rate) = sanitize_web_export_rate(base_rate_raw) else {
            return Err(format!(
                "stage 'extract': clip {clip_id}: speed {base_rate_raw} must \
                 be finite and > 0 (web SpeedEngine range \
                 {EXPORT_SPEED_MIN}..={EXPORT_SPEED_MAX})"
            ));
        };
        let speed_keys = sanitize_export_speed_keys(clip)?;
        if clip.reversed == Some(true) {
            return Err(format!(
                "stage 'extract': clip {clip_id}: reversed playback is not supported \
                 yet (cuts-only P0)"
            ));
        }
        if !clip.keyframes.is_empty() {
            return Err(format!(
                "stage 'extract': clip {clip_id}: keyframes are not supported yet \
                 (cuts-only P0)"
            ));
        }
        if clip
            .freeze_frames
            .as_ref()
            .is_some_and(|frames| !frames.is_empty())
        {
            return Err(format!(
                "stage 'extract': clip {clip_id}: freeze_frames are not supported \
                 yet (cuts-only P0)"
            ));
        }
        // Enabled effects reject only when their kind cannot be
        // rendered by the export filter chain (see
        // `extractor_effect_is_supported` for the supported set and
        // its derivation). Supported enabled effects do not change
        // the per-clip spec: the runner threads them globally
        // (`with_effects` -> `ffmpeg_filter_chain` at encode time).
        // Disabled effects never reject, whatever their kind. The
        // one exemption: an enabled `"chromaKey"` effect does not
        // reject here -- it is not part of the global effects chain
        // (`effect_state_from_model` has no chroma kind, so it can
        // never double-render), and instead synthesises the
        // per-clip chroma carrier below (`extractor_chroma_key`).
        if let Some(effect) = clip.effects.iter().find(|effect| {
            effect.enabled
                && effect.effect_type != "chromaKey"
                && !extractor_effect_is_supported(effect)
        }) {
            return Err(format!(
                "stage 'extract': clip {clip_id}: effects are not supported yet \
                 (cuts-only P0; enabled effect {})",
                effect.effect_type
            ));
        }
        if let Some(blend_mode) = clip.blend_mode.as_deref() {
            if blend_mode != "normal" {
                return Err(format!(
                    "stage 'extract': clip {clip_id}: blend_mode {blend_mode} is not \
                     supported yet (cuts-only P0 requires normal)"
                ));
            }
        }
        // Colour grading (T2565): no longer a blanket reject. The
        // grading clones onto every spec below and renders per input
        // (white balance, then the grade chain); only sub-shapes
        // with no filter-chain mapping reject, by name -- never a
        // silent drop of the look.
        if let Some(grading) = &clip.color_grading {
            if let Some(field) = color_grading_unsupported_reason(grading) {
                return Err(format!(
                    "stage 'extract': clip {clip_id}: color_grading.{field} is not \
                     supported yet (cuts-only P0; the export filter chain cannot \
                     express it)"
                ));
            }
        }
        // Chroma key (T2616): no longer a blanket reject. The
        // resolved key (first `"chromaKey"` effect synthesised, else
        // the typed settings; disabled/absent resolves to `None`
        // and never rejects) clones onto every spec below and
        // renders per input after crop, before `scale=`; only a
        // malformed enabled key rejects, by name -- never a silent
        // clamp/drop of the matte settings.
        let chroma_key = extractor_chroma_key(clip);
        if let Some(settings) = &chroma_key {
            if let Some(reason) = chroma_key_malformed_reason(settings) {
                return Err(format!(
                    "stage 'extract': clip {clip_id}: chroma_key: {reason} \
                     (got key_color=({}, {}, {}), tolerance={}, \
                     edge_softness={}, spill_suppression={})",
                    settings.key_color.r,
                    settings.key_color.g,
                    settings.key_color.b,
                    settings.tolerance,
                    settings.edge_softness,
                    settings.spill_suppression
                ));
            }
        }
        // Stabilization: accepted when ENABLED (the inspector
        // bridge's legacy `{enabled, strength}` subset is the one
        // source of truth -- disabled effects precedent: a
        // disabled value, including the `{"enabled": false, ...}`
        // object the inspector write-back leaves behind on
        // disable, and any absent/non-object value, maps to `None`
        // and never rejects). The derived `VidstabSettings` rides
        // on the spec; whether the ffmpeg build can actually run
        // the two passes is probe-gated at stage 'stabilize' time
        // (`stabilization_filters_available`), NOT here -- this
        // extractor stays pure (no ffmpeg path, no spawn), exactly
        // as the supported-effects gate stays capability-static.
        let stabilization = {
            let state = crate::inspector::stabilization_state_from_model_clip(clip);
            if state.enabled {
                Some(VidstabSettings::new(f64::from(state.smoothness)))
            } else {
                None
            }
        };
        if clip.time_interpolation.is_some() {
            return Err(format!(
                "stage 'extract': clip {clip_id}: time_interpolation is not supported \
                 yet (cuts-only P0)"
            ));
        }
        if clip.object_removal.is_some() {
            return Err(format!(
                "stage 'extract': clip {clip_id}: object_removal is not supported yet \
                 (cuts-only P0)"
            ));
        }
        // Crop (T2593): carried verbatim on every spec below and
        // rendered per input before `scale=` by the builders (the
        // preview segment). Only a malformed stored crop rejects
        // by name -- never a silent sanitize-drop through
        // `CropRect::from_model_crop`'s full-frame fallback.
        if let Some(crop) = &clip.transform.crop {
            if let Some(reason) = crop_malformed_reason(crop) {
                return Err(format!(
                    "stage 'extract': clip {clip_id}: transform.crop: {reason} \
                     (got x={}, y={}, width={}, height={})",
                    crop.x, crop.y, crop.width, crop.height
                ));
            }
        }
        if !extractor_transform_is_identity(&clip.transform) {
            return Err(format!(
                "stage 'extract': clip {clip_id}: transform is not supported yet \
                 (cuts-only P0 requires the identity transform)"
            ));
        }
        // Nested sequences (T2610): a nest clip's `compound:` media
        // id names a stored sequence, not media-library media, so
        // the media lookup below would reject it as unresolvable.
        // Expand it instead (see `expand_nested_sequence_clip`):
        // the ordinary validations above (finite times, constant
        // speed, no reversed/keyframes/freeze, supported effects,
        // normal blend, identity transform) already ran verbatim.
        // The nest clip's own ramp/grading/crop/chroma/stabilization have
        // no per-spec carrier across an expansion (the inner specs
        // carry their own clips' values), so they reject by name
        // here rather than dropping silently.
        if clip.is_nested_sequence_clip() {
            let nest_seq_id = clip
                .nested_sequence_id()
                .expect("is_nested_sequence_clip checked");
            if !speed_keys.is_empty() {
                return Err(format!(
                    "stage 'extract': clip {clip_id}: nested sequence {nest_seq_id}: \
                     speed keyframes (a speed ramp) on a nest clip are not supported \
                     yet (nested expansion uses the clip's constant speed); remove \
                     the ramp or un-nest the sequence, then export again"
                ));
            }
            if clip.color_grading.is_some() {
                return Err(format!(
                    "stage 'extract': clip {clip_id}: nested sequence {nest_seq_id}: \
                     color_grading on a nest clip is not supported yet (cuts-only \
                     P0 nested expansion carries each inner clip's own grading); \
                     remove the grading or un-nest the sequence, then export again"
                ));
            }
            if clip.transform.crop.is_some() {
                return Err(format!(
                    "stage 'extract': clip {clip_id}: nested sequence {nest_seq_id}: \
                     transform.crop on a nest clip is not supported yet (cuts-only \
                     P0 nested expansion carries each inner clip's own crop); remove \
                     the crop or un-nest the sequence, then export again"
                ));
            }
            if chroma_key.is_some() {
                return Err(format!(
                    "stage 'extract': clip {clip_id}: nested sequence {nest_seq_id}: \
                     chroma_key on a nest clip is not supported yet (cuts-only P0 \
                     nested expansion carries each inner clip's own chroma key); \
                     remove the key or un-nest the sequence, then export again"
                ));
            }
            if stabilization.is_some() {
                return Err(format!(
                    "stage 'extract': clip {clip_id}: nested sequence {nest_seq_id}: \
                     enabled stabilization on a nest clip is not supported yet \
                     (cuts-only P0 nested expansion stabilizes inner clips \
                     individually); disable it or un-nest the sequence, then export \
                     again"
                ));
            }
            let (expanded_specs, expanded_audio) = expand_nested_sequence_clip(
                project,
                clip,
                selected_role,
                width,
                height,
                gap_fill,
                sanitized_range,
                nest_chain,
                media_paths,
                base_rate,
            )?;
            // Park the expanded audio only when the nest's own
            // track is audible in the outer mix (see
            // `outer_any_solo` above), folding that track's rack
            // gain like the delegated extractor folds it for
            // ordinary clips on the track (its pan cannot compose
            // with the inner pan in the flat clip, so pan stays
            // the inner value -- documented limitation).
            let nest_track_audible = !selected_track.muted
                && (!outer_any_solo
                    || selected_track.solo
                    || selected_track.solo_safe == Some(true));
            if nest_track_audible {
                let track_gain: f32 = match selected_track
                    .audio_rack
                    .as_ref()
                    .and_then(|rack| rack.volume)
                {
                    Some(volume) if volume.is_finite() => {
                        volume.clamp(0.0, 4.0) as f32
                    }
                    _ => 1.0,
                };
                for mut audio_clip in expanded_audio {
                    audio_clip.gain *= track_gain;
                    nested_audio_clips.push(audio_clip);
                }
            }
            for spec in expanded_specs {
                track_mapped.push((clip, spec));
            }
            continue;
        }
        // Image media on the video track would contribute a single
        // frame through the builder's `[i:v]` inputs: reject by name
        // (only when the library actually types the media; an absent
        // item falls back to the track kind, mirroring the mixdown
        // extractor's resolver-gatekeeper adaptation). This same
        // lookup yields the K7-CLAMP §8 source bound, held for the
        // past-end guard below once `out_sec` is derived:
        // `metadata.duration` in seconds, where `0.0` is the unknown
        // sentinel (T1254 analysis) -- an absent item or a
        // non-finite/non-positive duration means the bound is
        // unknown and the clip proceeds unguarded.
        let media_item = project
            .media_library
            .items
            .iter()
            .find(|item| item.id == clip.media_id);
        if let Some(item) = media_item {
            if item.media_type == model::MediaType::Image {
                return Err(format!(
                    "stage 'extract': clip {clip_id}: image media {} is not supported \
                     yet (cuts-only P0 requires video)",
                    clip.media_id
                ));
            }
        }
        let source_bound_sec = media_item
            .map(|item| item.metadata.duration)
            .filter(|duration| duration.is_finite() && *duration > 0.0);
        let Some(source) = media_paths(&clip.media_id) else {
            return Err(format!(
                "stage 'extract': clip {clip_id}: media {} has no resolvable path",
                clip.media_id
            ));
        };
        if source.as_os_str().is_empty() {
            return Err(format!(
                "stage 'extract': clip {clip_id}: media {} has no resolvable path",
                clip.media_id
            ));
        }
        // Speed segmentation (T2433): source span from
        // `out_point - in_point` (constant clips without a usable
        // `out_point` fall back to `duration * rate`), numeric
        // `∫ds/rate(s)` agreement with `clip.duration` reject at
        // `1e-3` (never clamp), one constant-rate spec per segment.
        // At rate 1 with no ramp this is exactly the old
        // `in_point .. in_point + duration` mapping (the integral
        // check subsumes the old out_point-divergence reject).
        let speed_segments = export_speed_segments(clip, base_rate, &speed_keys)?;
        let out_sec = speed_segments.last().map_or(f64::NAN, |seg| seg.out_sec);
        if !out_sec.is_finite() {
            return Err(format!(
                "stage 'extract': clip {clip_id}: out_sec (in_point + source \
                 span) must be finite (got {out_sec})"
            ));
        }
        // K7-CLAMP §8 extract-time guard (native path): without it a
        // span past the source end extracts cleanly and ffmpeg's
        // `trim=end=<out>` silently ends at EOF, shortening the
        // output (no `tpad`/freeze in the concat builder). Reject --
        // never clamp `out_sec`, which would break contiguity and
        // silently re-edit the timeline. Tolerance is §8's `1e-3`
        // (`TOL_SEC` here): a clip trimmed exactly to the known
        // media duration is not rejected. Unknown bound (see
        // `source_bound_sec` above) proceeds unguarded; audio clips
        // are not guarded here (§8 covers the video specs only).
        if let Some(bound_sec) = source_bound_sec {
            if out_sec > bound_sec + TOL_SEC {
                return Err(format!(
                    "stage 'extract': clip {clip_id}: source range exceeds media \
                     duration (in_point + source span = {out_sec}s exceeds media \
                     duration {bound_sec}s); trim the clip to the media, then \
                     export again"
                ));
            }
        }
        // One spec per speed segment, timeline starts cumulative
        // from the clip's start (negative-but-within-tolerance
        // starts clamp to the builder's non-negative domain;
        // contiguity below judges the raw start_time). Every
        // segment carries the clip's stabilization settings and
        // source so the stage-'stabilize' whole-source rewrite and
        // the concat trim see identical inputs per segment.
            let mut cursor = clip.start_time.max(0.0);
            for segment in &speed_segments {
                track_mapped.push((
                    clip,
                    ExportClipSpec {
                        source: source.clone(),
                        in_sec: segment.in_sec,
                        out_sec: segment.out_sec,
                        timeline_start: cursor,
                        width,
                        height,
                        speed: segment.speed,
                        fps: project.settings.frame_rate,
                        stabilization,
                        color_grading: clip.color_grading.clone(),
                        crop: clip.transform.crop.clone(),
                        chroma_key: chroma_key.clone(),
                        role: selected_role,
                    },
                ));
                cursor += segment.timeline_duration;
            }
        }
        // Timeline order within this track (keeping a clip's
        // segments in their generated order), then park the specs
        // under their role.
        track_mapped.sort_by(|a, b| {
            a.0.start_time
                .total_cmp(&b.0.start_time)
                .then_with(|| a.1.timeline_start.total_cmp(&b.1.timeline_start))
        });
        if selected_role == ClipRole::Base {
            mapped = track_mapped;
        } else {
            overlays_mapped.push(track_mapped);
        }
    }

    // T2610: an xfade touching a nest clip cannot be validated
    // against the nest clip itself -- expansion replaced it with
    // the nested sequence's specs (whose first/last edge geometry
    // is the window edge, not a neighbouring source file's
    // handles) -- so reject it by name before validation rather
    // than letting the edge-spec logic misread the expansion as a
    // speed ramp or extend an inner source by the wrong handle.
    for transition in &track.transitions {
        for touched_id in std::iter::once(transition.clip_a_id.as_str())
            .chain(transition.clip_b_id.as_deref())
        {
            if let Some(nest_clip) = track
                .clips
                .iter()
                .find(|clip| clip.id == touched_id && clip.is_nested_sequence_clip())
            {
                return Err(format!(
                    "stage 'extract': track {}: transition {}: xfade transitions \
                     involving nested sequence clip {} (nested sequence {}) are not \
                     supported yet; remove the transition or un-nest the sequence, \
                     then export again",
                    track.id,
                    transition.id,
                    nest_clip.id,
                    nest_clip
                        .nested_sequence_id()
                        .expect("is_nested_sequence_clip checked")
                ));
            }
        }
    }

    // Xfade transitions (T2462 Model B): validate every transition
    // on the chosen track against the segmented specs now (kinds,
    // pair shape, adjacency, handles, ramped edges, audio-fade
    // folds); the plans are applied to the FINAL specs after the
    // contiguity/range passes below. Empty on a cuts-only track, so
    // the legacy path is untouched.
    let xfade_plans = validate_track_xfade_transitions(project, track, &mapped)?;

    // T2576/T2596: transitions and overlay compositing do not
    // compose -- the join fold joins the ONE base stream, and an
    // overlay-track transition has no join geometry at all.
    // Reject by name on ANY selected track (joins are computed
    // from the base track only, and with any overlay present
    // they must all stay `None`).
    if !overlay_tracks.is_empty() {
        for overlay in &overlay_tracks {
            if !overlay.transitions.is_empty() {
                return Err(format!(
                    "stage 'extract': track {}: xfade track transitions on the \
                     overlay track are not supported yet ({} transition(s)); \
                     overlay compositing cannot be combined with xfade joins \
                     (remove the transition or the overlay track)",
                    overlay.id,
                    overlay.transitions.len()
                ));
            }
        }
        if !xfade_plans.is_empty() {
            return Err(format!(
                "stage 'extract': track {}: xfade track transitions cannot be \
                 combined with multi-track overlay compositing yet ({} \
                 transition(s) on the base track); remove the transition or \
                 the overlay track(s), then export again",
                track.id,
                xfade_plans.len()
            ));
        }
    }

    // Branch on the range (T1723): with no range, the contiguity and
    // duration passes below are the original full-file ones verbatim
    // (same specs, same errors, same duration); with a range, the
    // validated specs are trimmed to the clamped range, rebased to
    // 0, and contiguity/duration are judged in range coordinates.
    let mut effective_range = sanitized_range;
    let video_clips: Vec<ExportClipSpec>;
    // Owning clip id per final spec, parallel to `video_clips`
    // (T2462: the xfade extension pass finds each transition's
    // A-last/B-first specs by clip id after the range trim).
    let mut spec_clip_ids: Vec<String>;
    let duration_sec: f64;
    if let Some((range_start, range_end_raw)) = sanitized_range {
        // Clamp the end to the timeline end, defined as the sanitized
        // `max_clip_end` (the same sanitization the full-file
        // duration pass applies) -- deliberately not the stored
        // `timeline.duration`, which may run past the last clip.
        let timeline_end = {
            let clip_end = project.timeline.max_clip_end();
            if clip_end.is_finite() && clip_end > 0.0 {
                clip_end
            } else {
                0.0
            }
        };
        let range_end = range_end_raw.min(timeline_end);
        if range_end <= range_start {
            return Err(format!(
                "stage 'extract': range ({range_start}, {range_end_raw}) is \
                 invalid: range start {range_start} is at or beyond the \
                 timeline end {timeline_end} (max clip end); the clamped \
                 range ({range_start}, {range_end}) is empty"
            ));
        }
        effective_range = Some((range_start, range_end));

        // Trim each validated SEGMENT spec to its intersection with
        // the half-open clamped range `[range_start, range_end)`.
        // The segment's timeline span is
        // `[timeline_start, timeline_start + (out_sec - in_sec) /
        // speed]` where `speed` is the segment's own constant rate
        // (T2433; a ramped clip contributes many specs here, each
        // trimmed at its own rate -- the source offset is the
        // timeline offset times that rate, mirroring
        // `MixdownClip::effective_duration_sec`). Boundary touches
        // (`clip_end == range_start` or `clip_start == range_end`)
        // have an empty intersection and drop, as do segments
        // wholly outside the range.
        let mut kept: Vec<(&model::Clip, ExportClipSpec)> = Vec::new();
        for (clip, spec) in &mapped {
            let speed_rate = spec.speed;
            let clip_start = spec.timeline_start;
            let clip_end = clip_start + (spec.out_sec - spec.in_sec) / speed_rate;
            let intersect_start = clip_start.max(range_start);
            let intersect_end = clip_end.min(range_end);
            if intersect_end <= intersect_start {
                continue;
            }
            let in_sec = spec.in_sec + (intersect_start - clip_start) * speed_rate;
            let out_sec = in_sec + (intersect_end - intersect_start) * speed_rate;
            kept.push((
                *clip,
                ExportClipSpec {
                    source: spec.source.clone(),
                    in_sec,
                    out_sec,
                    // Rebased by minus the range start, so the kept
                    // specs run back-to-back from 0.
                    timeline_start: intersect_start - range_start,
                    width: spec.width,
                    height: spec.height,
                    speed: spec.speed,
                    fps: spec.fps,
                    stabilization: spec.stabilization,
                    color_grading: spec.color_grading.clone(),
                    crop: spec.crop.clone(),
                    chroma_key: spec.chroma_key.clone(),
                    role: spec.role,
                },
            ));
        }
        if kept.is_empty() {
            return Err(format!(
                "stage 'extract': range ({range_start}, {range_end}) contains \
                 no eligible video clips: no clip overlaps the range \
                 (cuts-only P0)"
            ));
        }

        // Contiguity on the rebased kept specs, mirroring the
        // full-file pass (T2591 gap-fill: the ranged entry passes
        // `gap_fill` whenever a range is set, so empty time inside
        // the clamped range -- the head before the first kept clip,
        // gaps between kept clips, and the tail up to the clamped
        // range end -- records a black gap segment in rebased
        // range coordinates instead of rejecting; the trailing
        // fill stops at the clamped end, so a requested end past
        // the timeline end still clamps rather than padding. With
        // `gap_fill: false` the legacy gap `Err`s below are kept
        // verbatim. Overlaps reject either way.)
        let mut gap_fills: Vec<(usize, ExportClipSpec)> = Vec::new();
        for (index, (clip, spec)) in kept.iter().enumerate() {
            if index == 0 {
                if clip.start_time < -TOL_SEC {
                    return Err(format!(
                        "stage 'extract': clips[0] (clip {}): start_time {} must be 0 \
                         (cuts-only P0)",
                        clip.id, clip.start_time
                    ));
                }
                if spec.timeline_start > TOL_SEC {
                    if gap_fill {
                        let frame_rate = project.settings.frame_rate;
                        if !frame_rate.is_finite() || frame_rate <= 0.0 {
                            return Err(format!(
                                "stage 'extract': gap before first kept clip clips[0] \
                                 (clip {}): black gap-fill needs a finite, positive \
                                 frame_rate (got {frame_rate})",
                                clip.id
                            ));
                        }
                        // Leading black segment from the rebased
                        // range start (0) to the first kept spec.
                        gap_fills.push((
                            0,
                            black_gap_export_spec(
                                spec.timeline_start,
                                0.0,
                                width,
                                height,
                                frame_rate,
                            ),
                        ));
                    } else {
                        return Err(format!(
                            "stage 'extract': gap before first kept clip clips[0] \
                             (clip {}): start {} leaves a gap after range start \
                             {range_start}; gaps are not supported yet (cuts-only P0)",
                            clip.id,
                            spec.timeline_start + range_start
                        ));
                    }
                }
                continue;
            }
            let (prev_clip, prev_spec) = &kept[index - 1];
            let prev_end = prev_spec.timeline_start
                + (prev_spec.out_sec - prev_spec.in_sec) / prev_spec.speed;
            let delta = spec.timeline_start - prev_end;
            if delta > TOL_SEC {
                if gap_fill {
                    let frame_rate = project.settings.frame_rate;
                    if !frame_rate.is_finite() || frame_rate <= 0.0 {
                        return Err(format!(
                            "stage 'extract': gap before clip clips[{index}] \
                             (clip {}) after clips[{}] (clip {}): black gap-fill \
                             needs a finite, positive frame_rate (got {frame_rate})",
                            clip.id, index - 1, prev_clip.id
                        ));
                    }
                    gap_fills.push((
                        index,
                        black_gap_export_spec(delta, prev_end, width, height, frame_rate),
                    ));
                } else {
                    return Err(format!(
                        "stage 'extract': gap before clip clips[{index}] (clip {}): start {} \
                         leaves a gap after clips[{}] (clip {}) ending at {prev_end}; gaps \
                         are not supported yet (cuts-only P0)",
                        clip.id, spec.timeline_start, index - 1, prev_clip.id
                    ));
                }
            }
            if delta < -TOL_SEC {
                return Err(format!(
                    "stage 'extract': overlap at clips[{index}] (clip {}): start {} \
                     overlaps clips[{}] (clip {}) ending at {prev_end}; overlaps are \
                     not supported yet (cuts-only P0)",
                    clip.id, spec.timeline_start, index - 1, prev_clip.id
                ));
            }
        }

        // Trailing gap: the last kept spec ends before the clamped
        // range end (the range ends in a gap, or past the chosen
        // track's last clip but within the clamped timeline end).
        // Fill black to the clamped end so the joined video spans
        // the returned duration, as the web In/Out export does.
        if gap_fill {
            if let Some((last_clip, last_spec)) = kept.last() {
                let last_end = last_spec.timeline_start
                    + (last_spec.out_sec - last_spec.in_sec) / last_spec.speed;
                let tail = (range_end - range_start) - last_end;
                if tail > TOL_SEC {
                    let frame_rate = project.settings.frame_rate;
                    if !frame_rate.is_finite() || frame_rate <= 0.0 {
                        return Err(format!(
                            "stage 'extract': gap after last kept clip clips[{}] \
                             (clip {}): black gap-fill needs a finite, positive \
                             frame_rate (got {frame_rate})",
                            kept.len() - 1,
                            last_clip.id
                        ));
                    }
                    gap_fills.push((
                        kept.len(),
                        black_gap_export_spec(tail, last_end, width, height, frame_rate),
                    ));
                }
            }
        }

        // T2591: a filled gap cannot share the export with an xfade
        // transition, mirroring the full-file pass -- the join fold
        // has no slot for a black segment. Ranged xfade without a
        // filled gap is unchanged (window-inside rule below).
        if !gap_fills.is_empty() && !xfade_plans.is_empty() {
            return Err(format!(
                "stage 'extract': track {}: black gap-fill segments cannot be \
                 combined with xfade track transitions yet ({} transition(s) on \
                 this track); remove the transition or the gaps, then export again",
                track.id,
                xfade_plans.len()
            ));
        }

        let kept_len = kept.len();
        let mut ids = Vec::with_capacity(kept.len() + gap_fills.len());
        let mut specs = Vec::with_capacity(kept.len() + gap_fills.len());
        for (index, (clip, spec)) in kept.into_iter().enumerate() {
            for (_, gap) in gap_fills.iter().filter(|(pos, _)| *pos == index) {
                ids.push(String::new());
                specs.push(gap.clone());
            }
            ids.push(clip.id.clone());
            specs.push(spec);
        }
        for (_, gap) in gap_fills.iter().filter(|(pos, _)| *pos == kept_len) {
            ids.push(String::new());
            specs.push(gap.clone());
        }
        spec_clip_ids = ids;
        video_clips = specs;
        duration_sec = range_end - range_start;
    } else {
        // Contiguity (spec §4.2): the concat builder butt-joins in slice
        // order, so a leading gap, an interior gap, or an overlap would
        // be silently dropped/misrendered -- reject naming both indices.
        // T2559 gap-fill mode: a leading/interior gap instead records a
        // black gap segment (inserted below at the same position);
        // overlaps still reject, and gaps within tolerance still
        // butt-join exactly as before.
        let mut gap_fills: Vec<(usize, ExportClipSpec)> = Vec::new();
        for (index, (clip, spec)) in mapped.iter().enumerate() {
            if index == 0 {
                if clip.start_time < -TOL_SEC {
                    return Err(format!(
                        "stage 'extract': clips[0] (clip {}): start_time {} must be 0 \
                         (cuts-only P0)",
                        clip.id, clip.start_time
                    ));
                }
                if spec.timeline_start > TOL_SEC {
                    if gap_fill {
                        let frame_rate = project.settings.frame_rate;
                        if !frame_rate.is_finite() || frame_rate <= 0.0 {
                            return Err(format!(
                                "stage 'extract': gap before first clip clips[0] \
                                 (clip {}): black gap-fill needs a finite, positive \
                                 frame_rate (got {frame_rate})",
                                clip.id
                            ));
                        }
                        gap_fills.push((
                            0,
                            black_gap_export_spec(
                                spec.timeline_start,
                                0.0,
                                width,
                                height,
                                frame_rate,
                            ),
                        ));
                    } else {
                        return Err(format!(
                            "stage 'extract': gap before first clip clips[0] (clip {}): \
                             start_time {} must be 0; gaps are not supported yet \
                             (cuts-only P0)",
                            clip.id, clip.start_time
                        ));
                    }
                }
                continue;
            }
            let (prev_clip, prev_spec) = &mapped[index - 1];
            let prev_end = prev_spec.timeline_start
                + (prev_spec.out_sec - prev_spec.in_sec) / prev_spec.speed;
            let delta = spec.timeline_start - prev_end;
            if delta > TOL_SEC {
                if gap_fill {
                    let frame_rate = project.settings.frame_rate;
                    if !frame_rate.is_finite() || frame_rate <= 0.0 {
                        return Err(format!(
                            "stage 'extract': gap before clip clips[{index}] \
                             (clip {}) after clips[{}] (clip {}): black gap-fill \
                             needs a finite, positive frame_rate (got {frame_rate})",
                            clip.id, index - 1, prev_clip.id
                        ));
                    }
                    gap_fills.push((
                        index,
                        black_gap_export_spec(delta, prev_end, width, height, frame_rate),
                    ));
                } else {
                    return Err(format!(
                        "stage 'extract': gap before clip clips[{index}] (clip {}): start {} \
                         leaves a gap after clips[{}] (clip {}) ending at {prev_end}; gaps \
                         are not supported yet (cuts-only P0)",
                        clip.id, spec.timeline_start, index - 1, prev_clip.id
                    ));
                }
            }
            if delta < -TOL_SEC {
                return Err(format!(
                    "stage 'extract': overlap at clips[{index}] (clip {}): start {} \
                     overlaps clips[{}] (clip {}) ending at {prev_end}; overlaps are \
                     not supported yet (cuts-only P0)",
                    clip.id, spec.timeline_start, index - 1, prev_clip.id
                ));
            }
        }

        // T2559: a filled gap cannot share the export with an xfade
        // transition -- the join fold has no slot for a black segment
        // (and a transition spanning the gap has no adjacent pair to
        // join). Reject by name at extract, never silently drop either.
        if !gap_fills.is_empty() && !xfade_plans.is_empty() {
            return Err(format!(
                "stage 'extract': track {}: black gap-fill segments cannot be \
                 combined with xfade track transitions yet ({} transition(s) on \
                 this track); remove the transition or the gaps, then export again",
                track.id,
                xfade_plans.len()
            ));
        }

        let mut ids = Vec::with_capacity(mapped.len() + gap_fills.len());
        let mut specs = Vec::with_capacity(mapped.len() + gap_fills.len());
        for (index, (clip, spec)) in mapped.into_iter().enumerate() {
            for (_, gap) in gap_fills.iter().filter(|(pos, _)| *pos == index) {
                ids.push(String::new());
                specs.push(gap.clone());
            }
            ids.push(clip.id.clone());
            specs.push(spec);
        }
        spec_clip_ids = ids;
        video_clips = specs;
        if video_clips.is_empty() {
            return Err(
                "stage 'extract': no eligible video clips: no visible video track with clips"
                    .to_string(),
            );
        }

        // Duration (spec §4.1): the stored timeline duration and the
        // furthest clip end, sanitized, whichever is larger.
        let stored_duration = project.timeline.duration;
        let stored = if stored_duration.is_finite() && stored_duration > 0.0 {
            stored_duration
        } else {
            0.0
        };
        let clip_end = project.timeline.max_clip_end();
        let clip_end = if clip_end.is_finite() && clip_end > 0.0 {
            clip_end
        } else {
            0.0
        };
        duration_sec = stored.max(clip_end);
        if !duration_sec.is_finite() || duration_sec <= 0.0 {
            return Err(format!(
                "stage 'extract': timeline duration must be finite and > 0 (got \
                 duration {stored_duration}, max clip end {clip_end})"
            ));
        }
    }

    // Xfade extensions (T2462 Model B), applied AFTER the
    // contiguity/range passes on the final specs (extending earlier
    // would make the extended durations look like overlaps to those
    // passes): each validated cut extends A's last retained spec
    // forward and B's first retained spec backward IN SOURCE
    // SECONDS (timeline extension × that segment's rate — the specs
    // are source-domain: `out_sec`/`in_sec` are source bounds and
    // the builder plays them at `speed`), leaving `timeline_start`
    // unchanged, and records the join at that spec boundary.
    // `duration_sec` above is deliberately untouched: the
    // extensions and the `xfade` overlaps cancel, so the exported
    // timeline length is the unextended one. Ranged exports
    // (phase-1) reject a transition whose aligned window is not
    // fully inside the clamped range, by name.
    let mut video_clips = video_clips;

    // T2576/T2596 overlay append: judge EACH overlay track's OWN
    // contiguity now -- gaps between overlay clips on that track
    // are allowed (absent specs; the builder's enable windows
    // leave the composite below showing through), overlaps
    // within that overlay track reject by name citing its track
    // id, mirroring the base pass's tolerance and negative-start
    // rule. The specs then append AFTER the base specs in fold
    // order (`overlay_tracks` order; the carrier order the
    // concat builder partitions on, folding in vec order),
    // before the joins vec is sized, so `joins` stays parallel
    // to the whole vec (`video.len() - 1`, all `None` --
    // transitions with any overlay already rejected above, so
    // the extension pass below never sees these indices).
    for (overlay, overlay_mapped) in overlay_tracks.iter().copied().zip(overlays_mapped) {
        for (index, (clip, spec)) in overlay_mapped.iter().enumerate() {
            if index == 0 {
                if clip.start_time < -TOL_SEC {
                    return Err(format!(
                        "stage 'extract': overlay track {}: overlay clips[0] \
                         (clip {}): start_time {} must be >= 0 (cuts-only P0)",
                        overlay.id, clip.id, clip.start_time
                    ));
                }
                continue;
            }
            let (prev_clip, prev_spec) = &overlay_mapped[index - 1];
            let prev_end = prev_spec.timeline_start
                + (prev_spec.out_sec - prev_spec.in_sec) / prev_spec.speed;
            let delta = spec.timeline_start - prev_end;
            if delta < -TOL_SEC {
                return Err(format!(
                    "stage 'extract': overlay track {}: overlap at overlay \
                     clips[{index}] (clip {}): start {} overlaps overlay \
                     clips[{}] (clip {}) ending at {prev_end}; overlaps within \
                     the overlay track are not supported yet (cuts-only P0)",
                    overlay.id, clip.id, spec.timeline_start, index - 1, prev_clip.id
                ));
            }
        }
        for (clip, spec) in overlay_mapped {
            spec_clip_ids.push(clip.id.clone());
            video_clips.push(spec);
        }
    }

    let mut xfade_joins: Vec<Option<XfadeJoin>> =
        vec![None; video_clips.len().saturating_sub(1)];
    if !xfade_plans.is_empty() {
        let export_start_sec = effective_range.map(|(start, _)| start).unwrap_or(0.0);
        for plan in &xfade_plans {
            if let Some((range_start, range_end)) = effective_range {
                if plan.window_start_sec < range_start - 1e-9
                    || plan.window_end_sec > range_end + 1e-9
                {
                    return Err(format!(
                        "stage 'extract': track {}: transition {}: transition \
                         window [{}, {}] is not fully inside the clamped \
                         export range [{range_start}, {range_end}] (phase-1: \
                         ranged xfade export requires the whole window); \
                         widen the range or remove the transition",
                        track.id,
                        plan.transition_id,
                        plan.window_start_sec,
                        plan.window_end_sec
                    ));
                }
            }
            let Some(last_a) = spec_clip_ids
                .iter()
                .rposition(|clip_id| clip_id == &plan.clip_a_id)
            else {
                return Err(format!(
                    "stage 'extract': track {}: transition {}: clip {} has no \
                     retained spec in this export (phase-1 ranged xfade: the \
                     transition window must lie inside the range with both \
                     neighbouring clips retained)",
                    track.id, plan.transition_id, plan.clip_a_id
                ));
            };
            let Some(first_b) = spec_clip_ids
                .iter()
                .position(|clip_id| clip_id == &plan.clip_b_id)
            else {
                return Err(format!(
                    "stage 'extract': track {}: transition {}: clip {} has no \
                     retained spec in this export (phase-1 ranged xfade: the \
                     transition window must lie inside the range with both \
                     neighbouring clips retained)",
                    track.id, plan.transition_id, plan.clip_b_id
                ));
            };
            if first_b != last_a + 1 {
                return Err(format!(
                    "stage 'extract': track {}: transition {}: clips {} and {} \
                     are not adjacent specs in this export (their retained \
                     specs are separated); phase-1 xfade export requires the \
                     boundary specs to meet",
                    track.id, plan.transition_id, plan.clip_a_id, plan.clip_b_id
                ));
            }
            // Same segment speeds the geometry pass read (a range
            // trim preserves a segment's rate); read them off the
            // final specs so the extension arithmetic is in the
            // final specs' own domain.
            let tail_rate = video_clips[last_a].speed;
            let tail_ext_source = (plan.window_end_sec - plan.cut_sec) * tail_rate;
            video_clips[last_a].out_sec += tail_ext_source;
            let head_rate = video_clips[first_b].speed;
            let head_ext_source = (plan.cut_sec - plan.window_start_sec) * head_rate;
            let extended_in = video_clips[first_b].in_sec - head_ext_source;
            // The geometry pass allowed a -1e-9 float hair below 0;
            // clamp that hair to the builder's non-negative domain.
            video_clips[first_b].in_sec =
                if extended_in < 0.0 && extended_in > -1e-9 {
                    0.0
                } else {
                    extended_in
                };
            xfade_joins[last_a] = Some(XfadeJoin::at_cut(
                plan.cut_sec - export_start_sec,
                plan.duration_sec,
                plan.alignment,
                plan.ffmpeg_name,
            ));
        }
    }

    // The one project-level §4.3 reject applied here: the mixdown
    // builder pins 48 kHz, so a project at any other rate would be
    // silently resampled by the delegated audio extraction.
    if project.settings.sample_rate != 48_000 {
        return Err(format!(
            "stage 'extract': sample_rate {} must be 48000 (the mixdown builder \
             pins 48 kHz)",
            project.settings.sample_rate
        ));
    }

    // Audio (spec §4.3): delegated to the landed extractor for the
    // audibility/gain/pan/fade/speed math, but on a clone filtered
    // to this extractor's capability rule when -- and only when --
    // the two rules differ for some clip. They differ exactly for a
    // clip on a non-audio track whose media is absent from the
    // library: the delegated extractor presumes such a clip
    // audio-capable, so the chosen video track's untyped cuts would
    // leak into the mixdown alongside the separate audio track
    // (typed media applies the §4.3 metadata rule in both, and an
    // absent item on an audio track is capable in both). Filtering
    // the input -- the output clips carry no clip id to filter by --
    // also keeps a solo track holding only incapable clips from
    // suppressing others in the delegated audibility pass, as §4.3
    // requires. Fully-typed projects delegate on the original
    // project with no clone.
    //
    // T2433 §4 extension: the delegated extractor reads only the
    // base `Clip.speed` and ignores `speed_keyframes`, so any
    // ramped clip (any track) also forces the clone, pre-split by
    // `presplit_ramped_clips_for_audio` into per-segment
    // constant-speed clips (fades only on the first/last segment)
    // before delegation -- otherwise ramped audio would play at the
    // base rate while the picture ramps. Unramped projects keep the
    // no-clone delegation byte-identical.
    let needs_capability_filter = project.timeline.tracks.iter().any(|track| {
        track.track_type != model::TrackType::Audio
            && track
                .clips
                .iter()
                .any(|clip| {
                    project
                        .media_library
                        .items
                        .iter()
                        .all(|item| item.id != clip.media_id)
                })
    });
    let needs_audio_presplit = project.timeline.tracks.iter().any(|track| {
        track.clips.iter().any(|clip| {
            clip.speed_keyframes
                .as_ref()
                .is_some_and(|keys| !keys.is_empty())
        })
    });
    // T2462 §6: an `audioFade === true` transition also forces the
    // clone, so its D/2 fades can fold into clips A/B on the clone
    // (`apply_xfade_audio_fades`, before the presplit so original
    // clip ids resolve) without mutating the caller's project;
    // absent/false folds keep the no-clone delegation.
    let needs_xfade_audio_fade = xfade_plans.iter().any(|plan| plan.audio_fade);
    let audio_clips = if needs_capability_filter || needs_audio_presplit || needs_xfade_audio_fade {
        let mut filtered = project.clone();
        if needs_capability_filter {
            for track in &mut filtered.timeline.tracks {
                let track_type = track.track_type;
                track
                    .clips
                    .retain(|clip| extractor_audio_clip_capable(project, track_type, clip));
            }
        }
        if needs_xfade_audio_fade {
            apply_xfade_audio_fades(&mut filtered, &track.id, &xfade_plans);
        }
        if needs_audio_presplit {
            presplit_ramped_clips_for_audio(&mut filtered);
        }
        crate::audio_mixdown::mixdown_clips_from_project(&filtered, media_paths)
    } else {
        crate::audio_mixdown::mixdown_clips_from_project(project, media_paths)
    };

    // T2610: append the nest-expanded audio (collected during the
    // per-clip mapping above, already in the outer timeline's
    // absolute domain) after the delegated outer-timeline result.
    // The range trim below then applies uniformly: a nest wholly
    // outside the range drops here, and a partially-overlapping
    // nest already rejected at expansion.
    let mut audio_clips = audio_clips;
    audio_clips.extend(nested_audio_clips);

    // Range-aware audio (T1723): with no range the delegation above
    // is returned untouched; with a range, the extracted clips are
    // post-trimmed to the same clamped, rebased range as the video
    // specs (the delegated extractor itself takes no window).
    let audio_clips = match effective_range {
        Some((range_start, range_end)) => {
            trim_mixdown_clips_to_range(audio_clips, range_start, range_end)
        }
        None => audio_clips,
    };

    Ok((video_clips, audio_clips, duration_sec, xfade_joins))
}

/// Resolve the ffmpeg program to spawn by delegating to editor-core
/// (`editor_core::audio_probe::resolve_ffmpeg_program`, T1471).
///
/// The delegated chain, in order, is: `$OPENREEL_FFMPEG`, else the
/// legacy `$OPENREEL_FFMPEG_PATH` used across the repo, else
/// `$OPENEDITOR_FFMPEG_PATH` (editor-core's third tier, which the
/// previous native chain did not read), else the first `ffmpeg`
/// found by searching `PATH` (on Windows also `ffmpeg.exe` per
/// `PATHEXT`). Empty/whitespace-only env values count as unset at
/// every tier. There are no native-only env vars to preserve: the
/// old native chain (`OPENREEL_FFMPEG` -> `OPENREEL_FFMPEG_PATH`)
/// is a strict subset of the editor-core chain, so no native env
/// pre-check is kept ahead of the delegation.
///
/// This stays infallible like its predecessor: when resolution
/// fails -- no env value names an existing file and no `PATH`
/// entry yields one (a configured-but-missing env value is such a
/// failure in editor-core, with no fall-through to `PATH` inside
/// the resolver) -- it degrades to bare `"ffmpeg"`, leaving the
/// OS `PATH` lookup / spawn error to the caller. The returned
/// `OsString` is the resolved path verbatim when delegation
/// succeeds (now an explicit `PATH` hit rather than bare
/// `"ffmpeg"`), which also satisfies callers that `exists()`-gate
/// the program before spawning (the loudnorm runners).
pub fn ffmpeg_program() -> OsString {
    ffmpeg_program_from(|| editor_core::audio_probe::resolve_ffmpeg_program(None))
}

/// Pure core of [`ffmpeg_program`], with the editor-core resolution
/// injected so tests pin the delegation/fallback contract without
/// reading or mutating the process environment or filesystem:
/// `Ok(path)` is returned verbatim as an `OsString`, any `Err(_)`
/// degrades to bare `"ffmpeg"`.
fn ffmpeg_program_from<F: FnOnce() -> Result<PathBuf, String>>(resolve: F) -> OsString {
    match resolve() {
        Ok(path) => path.into_os_string(),
        Err(_) => OsString::from("ffmpeg"),
    }
}

/// Assemble the `ffmpeg` [`Command`] for `args`: program plus argv only, no
/// stdio configuration. Callers set stdin/stdout/stderr explicitly (the
/// queue runner pipes all three; [`run_export`] discards stdout), which
/// keeps this pure assembly unit-testable via `Command::get_program` /
/// `Command::get_args` without spawning anything.
pub fn assembled_command(program: &OsStr, args: &[OsString]) -> Command {
    let mut command = Command::new(program);
    command.args(args);
    command
}

/// Verify a finished export produced a real output file: it must exist, be
/// a regular file, and be non-empty. Every "ffmpeg exited 0" path must run
/// this before reporting success -- a zero-exit encode that wrote nothing
/// (or only an empty file) is a failure, not a completed export. Named
/// errors only; never panics.
pub fn check_output_file(path: &Path) -> Result<(), String> {
    match std::fs::metadata(path) {
        Err(error) => Err(format!(
            "ffmpeg reported success but output file '{}' is missing or unreadable: {error}",
            path.display()
        )),
        Ok(metadata) if !metadata.is_file() => Err(format!(
            "ffmpeg reported success but output file '{}' is not a regular file",
            path.display()
        )),
        Ok(metadata) if metadata.len() == 0 => Err(format!(
            "ffmpeg reported success but output file '{}' is empty (0 bytes)",
            path.display()
        )),
        Ok(_) => Ok(()),
    }
}

/// Spawn ffmpeg with `args`, drain its stderr to `on_progress`, and wait for
/// it to exit.
///
/// Stdin is piped and immediately dropped (the frame-feeding placeholder
/// described in the module docs -- it gives a real ffmpeg immediate EOF on the
/// pipe instead of a hang). Stdout is discarded (`Stdio::null()`); all
/// diagnostics and `-progress` output arrive on stderr, which is read line
/// by line on this thread until EOF, then the child is waited on. Reading
/// stderr to EOF before `wait` cannot deadlock against ffmpeg: EOF happens
/// when the child exits and closes the pipe. The last 20 stderr lines are
/// kept and included in the error on a non-zero (or signalled) exit.
///
/// `on_progress` is called once per stderr line and must not panic; a panic
/// would unwind past the child without waiting for it.
///
/// To actually feed raw frames, use [`run_export_pipe_frames`] instead;
/// this function is the PNG-sequence / no-frame-input path.
pub fn run_export<F>(
    settings: &ExportSettings,
    input: &VideoInputSpec,
    wav_path: Option<&Path>,
    mut on_progress: F,
) -> Result<ExitStatus, String>
where
    F: FnMut(ExportProgress),
{
    let args = build_ffmpeg_args(settings, input, wav_path)?;
    let program = ffmpeg_program();
    spawn_and_wait(&program, &args, &mut on_progress)
}

/// Effects-aware variant of [`run_export`]: identical spawning, progress
/// draining, and exit handling, except the argv is built by
/// [`build_ffmpeg_args_with_effects`], so a non-empty
/// [`crate::effects::ffmpeg_filter_chain`] for `effects` is applied in
/// the single `-vf` element. Empty/disabled/neutral `effects` spawn
/// exactly the [`run_export`] argv. The stdin-closing placeholder
/// caveat of [`run_export`] applies unchanged; for raw pipe frames use
/// [`run_export_pipe_frames_with_effects`].
pub fn run_export_with_effects<F>(
    settings: &ExportSettings,
    input: &VideoInputSpec,
    wav_path: Option<&Path>,
    effects: &[EffectState],
    mut on_progress: F,
) -> Result<ExitStatus, String>
where
    F: FnMut(ExportProgress),
{
    let args = build_ffmpeg_args_with_effects(settings, input, wav_path, effects)?;
    let program = ffmpeg_program();
    spawn_and_wait(&program, &args, &mut on_progress)
}

/// Exact byte count of one 8-bit RGBA frame, or `None` for zero/overflowing
/// dimensions.
pub(crate) fn expected_rgba_frame_bytes(width: u32, height: u32) -> Option<usize> {
    if width == 0 || height == 0 {
        return None;
    }
    (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)
}

/// Validate one provider-supplied frame buffer against the expected RGBA
/// size for `width`x`height`.
pub(crate) fn validate_rgba_frame_len(
    frame_index: u64,
    actual_len: usize,
    expected_len: usize,
    width: u32,
    height: u32,
) -> Result<(), String> {
    if actual_len == expected_len {
        Ok(())
    } else {
        Err(format!(
            "frame {frame_index} has {actual_len} bytes, expected {expected_len} \
             for a {width}x{height} RGBA frame"
        ))
    }
}

/// Spawn ffmpeg with the [`VideoInputSpec::Pipe`] argv and feed it raw
/// RGBA frames on stdin while [`ExportProgress`] is drained from stderr.
///
/// `frame_provider(frame_index)` is called synchronously, in order
/// `0..total_frames`, on the writer thread; each returned buffer must be
/// exactly `width * height * 4` bytes for `settings` (see
/// `validate_rgba_frame_len`). Writing the frames from a dedicated
/// thread while a second thread drains stderr keeps a full stderr pipe
/// from deadlocking against a blocked stdin write; dropping stdin after
/// the last frame signals EOF to ffmpeg. `on_progress` is therefore
/// called from the stderr reader thread, not the calling thread, and
/// must not panic.
///
/// Failure handling: a provider error, a wrong-sized frame, or a broken
/// stdin pipe stops the writer, stdin is dropped, stderr is drained to
/// EOF, and the child is still waited on -- the writer error is then
/// reported (combined with ffmpeg's exit status and stderr tail when
/// present) even if ffmpeg exits successfully on the truncated input,
/// so a partial export is never reported as success. `total_frames == 0`
/// and invalid `settings` are rejected before ffmpeg is spawned, and the
/// provider is not called in those cases.
///
/// This is one serial ffmpeg process fed frame-by-frame in order: there
/// is no parallel/segmented encoding and no prefetching ahead of the
/// provider, so a slow provider directly throttles the encode. There is
/// also no cancellation token; stop early by making the provider return
/// an error (its error is reported as above).
pub fn run_export_pipe_frames<F, P>(
    settings: &ExportSettings,
    total_frames: u64,
    frame_provider: F,
    wav_path: Option<&Path>,
    on_progress: P,
) -> Result<ExitStatus, String>
where
    F: FnMut(u64) -> Result<Vec<u8>, String> + Send,
    P: FnMut(ExportProgress) + Send,
{
    run_export_pipe_frames_inner(
        settings,
        total_frames,
        frame_provider,
        wav_path,
        &[],
        on_progress,
    )
}

/// Effects-aware variant of [`run_export_pipe_frames`]: identical
/// frame feeding, progress draining, and failure handling, except the
/// argv is built by [`build_ffmpeg_args_with_effects`] (`Pipe` input),
/// so a non-empty [`crate::effects::ffmpeg_filter_chain`] for
/// `effects` is applied in the single `-vf` element. Empty/disabled/
/// neutral `effects` run exactly the [`run_export_pipe_frames`] argv.
pub fn run_export_pipe_frames_with_effects<F, P>(
    settings: &ExportSettings,
    total_frames: u64,
    frame_provider: F,
    wav_path: Option<&Path>,
    effects: &[EffectState],
    on_progress: P,
) -> Result<ExitStatus, String>
where
    F: FnMut(u64) -> Result<Vec<u8>, String> + Send,
    P: FnMut(ExportProgress) + Send,
{
    run_export_pipe_frames_inner(
        settings,
        total_frames,
        frame_provider,
        wav_path,
        effects,
        on_progress,
    )
}

fn run_export_pipe_frames_inner<F, P>(
    settings: &ExportSettings,
    total_frames: u64,
    frame_provider: F,
    wav_path: Option<&Path>,
    effects: &[EffectState],
    on_progress: P,
) -> Result<ExitStatus, String>
where
    F: FnMut(u64) -> Result<Vec<u8>, String> + Send,
    P: FnMut(ExportProgress) + Send,
{
    let args = build_ffmpeg_args_with_effects(settings, &VideoInputSpec::Pipe, wav_path, effects)?;
    if total_frames == 0 {
        return Err("total_frames must be positive (got 0)".to_string());
    }
    let expected_len = expected_rgba_frame_bytes(settings.width, settings.height).ok_or_else(|| {
        format!(
            "invalid frame dimensions {}x{} (zero or overflowing size)",
            settings.width, settings.height
        )
    })?;
    let program = ffmpeg_program();
    let mut child = assembled_command(&program, &args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            format!(
                "failed to spawn ffmpeg program '{}': {e}",
                program.to_string_lossy()
            )
        })?;

    let (Some(stdin), Some(stderr)) = (child.stdin.take(), child.stderr.take()) else {
        let _ = child.kill();
        let _ = child.wait();
        return Err("ffmpeg stdin/stderr pipe unavailable".to_string());
    };
    let (width, height) = (settings.width, settings.height);

    let (writer_outcome, tail) = std::thread::scope(|scope| {
        let reader_handle = scope.spawn(move || {
            let mut progress_sink = on_progress;
            drain_stderr(stderr, &mut progress_sink)
        });
        let writer_handle = scope.spawn(move || -> Result<(), String> {
            let mut stdin = stdin;
            let mut frame_provider = frame_provider;
            for frame_index in 0..total_frames {
                let frame = frame_provider(frame_index).map_err(|e| {
                    format!("frame provider failed at frame {frame_index}: {e}")
                })?;
                validate_rgba_frame_len(
                    frame_index,
                    frame.len(),
                    expected_len,
                    width,
                    height,
                )?;
                stdin.write_all(&frame).map_err(|e| {
                    format!("failed to write frame {frame_index} to ffmpeg stdin: {e}")
                })?;
            }
            stdin
                .flush()
                .map_err(|e| format!("failed to flush ffmpeg stdin: {e}"))?;
            Ok(())
            // `stdin` is dropped here, signalling EOF to ffmpeg.
        });
        let writer_outcome = match writer_handle.join() {
            Ok(outcome) => outcome,
            Err(_) => Err("export frame writer thread panicked".to_string()),
        };
        let tail = match reader_handle.join() {
            Ok(tail) => tail,
            Err(_) => VecDeque::new(),
        };
        (writer_outcome, tail)
    });

    let status = child
        .wait()
        .map_err(|e| format!("failed to wait for ffmpeg: {e}"))?;
    let tail_lines: Vec<String> = tail.into_iter().collect();
    match writer_outcome {
        Ok(()) if status.success() => Ok(status),
        Ok(()) if tail_lines.is_empty() => Err(format!(
            "ffmpeg exited with {status} (no stderr output)"
        )),
        Ok(()) => Err(format!(
            "ffmpeg exited with {status}:\n{}",
            tail_lines.join("\n")
        )),
        Err(writer_error) => {
            let mut message = writer_error;
            if !status.success() {
                message.push_str(&format!("; ffmpeg exited with {status}"));
            }
            if !tail_lines.is_empty() {
                message.push('\n');
                message.push_str(&tail_lines.join("\n"));
            }
            Err(message)
        }
    }
}

/// Drain one ffmpeg stderr stream line-by-line into `on_progress`, keeping
/// the last 20 lines for error reporting.
fn drain_stderr<R, F>(stderr: R, on_progress: &mut F) -> VecDeque<String>
where
    R: Read,
    F: FnMut(ExportProgress),
{
    let mut reader = BufReader::new(stderr);
    let mut tail: VecDeque<String> = VecDeque::with_capacity(20);
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                let owned = line.trim_end_matches(&['\n', '\r'][..]).to_string();
                // ffmpeg stats redraws with `\r`, so one `\n` line can carry
                // several updates: report each non-empty segment separately.
                for segment in owned.split('\r').filter(|segment| !segment.is_empty()) {
                    tail.push_back(segment.to_string());
                    if tail.len() > 20 {
                        tail.pop_front();
                    }
                    on_progress(parse_progress_line(segment));
                }
            }
        }
    }
    tail
}

/// Core of [`run_export`] with the program already resolved: spawn, drain
/// stderr into the callback, wait, and map a non-success exit (or a spawn /
/// wait failure) to an error carrying the stderr tail.
fn spawn_and_wait<F>(
    program: &OsStr,
    args: &[OsString],
    on_progress: &mut F,
) -> Result<ExitStatus, String>
where
    F: FnMut(ExportProgress),
{
    let mut child = assembled_command(program, args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            format!(
                "failed to spawn ffmpeg program '{}': {e}",
                program.to_string_lossy()
            )
        })?;

    // Frame-feeding placeholder: close stdin now so ffmpeg sees EOF
    // instead of waiting on a pipe nobody writes to (`run_export_pipe_frames`
    // is the variant that actually writes frames). Dropping the
    // handle is also what a finished `export_pipe.rs` job does via
    // `export_end_input`.
    drop(child.stdin.take());

    let Some(stderr) = child.stderr.take() else {
        // Stdio::piped() above guarantees a handle; if that ever changes,
        // waiting is still correct, just without progress.
        return match child.wait() {
            Ok(status) if status.success() => Ok(status),
            Ok(status) => Err(format!("ffmpeg exited with {status}")),
            Err(e) => Err(format!("failed to wait for ffmpeg: {e}")),
        };
    };

    let tail = drain_stderr(stderr, on_progress);

    let status = child
        .wait()
        .map_err(|e| format!("failed to wait for ffmpeg: {e}"))?;
    if status.success() {
        Ok(status)
    } else if tail.is_empty() {
        Err(format!("ffmpeg exited with {status} (no stderr output)"))
    } else {
        Err(format!(
            "ffmpeg exited with {status}:\n{}",
            tail.into_iter().collect::<Vec<_>>().join("\n")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> ExportSettings {
        ExportSettings {
            output_path: PathBuf::from("/tmp/out.mp4"),
            width: 1920,
            height: 1080,
            fps: 30.0,
            video_bitrate_kbps: 5000,
            audio_bitrate_kbps: 192,
            format: ExportFormat::Mp4,
            sei_embed: false,
            burn_in_captions: false,
        }
    }

    fn str_args(args: &[OsString]) -> Vec<String> {
        args.iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    fn pair(args: &[String], flag: &str, value: &str) -> bool {
        args.windows(2).any(|w| w[0] == flag && w[1] == value)
    }

    #[test]
    fn default_args_match_export_args_conventions_with_audio() {
        let args = build_ffmpeg_args(
            &settings(),
            &VideoInputSpec::PngSequence(PathBuf::from("frame-%06d.png")),
            Some(Path::new("/tmp/audio.wav")),
        )
        .expect("default settings build");
        let a = str_args(&args);

        assert_eq!(a.first().map(String::as_str), Some("-y"));
        // PNG sequence input, then the WAV as the second input.
        assert!(pair(&a, "-framerate", "30"));
        assert!(pair(&a, "-i", "frame-%06d.png"));
        assert!(pair(&a, "-i", "/tmp/audio.wav"));
        // T850/F1: inserted `-protocol_whitelist file,pipe` pair before
        // each `-i` (golden otherwise unchanged).
        assert!(pair(&a, "-protocol_whitelist", "file,pipe"));
        // SDR colour pipeline (export_args.rs COLOR_PIPELINE_ARGS, verbatim).
        assert!(pair(&a, "-vf", "scale=out_color_matrix=bt709:out_range=tv"));
        assert!(pair(&a, "-colorspace", "bt709"));
        assert!(pair(&a, "-color_primaries", "bt709"));
        assert!(pair(&a, "-color_trc", "bt709"));
        assert!(pair(&a, "-color_range", "tv"));
        // Encode: libx264 at the requested bitrate, balanced preset.
        assert!(pair(&a, "-c:v", "libx264"));
        assert!(pair(&a, "-threads", "0"));
        assert!(pair(&a, "-b:v", "5000k"));
        assert!(pair(&a, "-preset", "fast"));
        assert!(pair(&a, "-pix_fmt", "yuv420p"));
        // Audio, faststart, progress, output last.
        assert!(pair(&a, "-c:a", "aac"));
        assert!(pair(&a, "-b:a", "192k"));
        assert!(pair(&a, "-movflags", "+faststart"));
        assert!(pair(&a, "-progress", "pipe:2"));
        assert!(a.iter().any(|x| x == "-nostats"));
        assert_eq!(a.last().map(String::as_str), Some("/tmp/out.mp4"));
    }

    #[test]
    fn pipe_input_args_match_export_args_rawvideo_shape() {
        let args = build_ffmpeg_args(&settings(), &VideoInputSpec::Pipe, None)
            .expect("pipe settings build");
        let a = str_args(&args);

        assert_eq!(a.first().map(String::as_str), Some("-y"));
        assert!(pair(&a, "-f", "rawvideo"));
        assert!(pair(&a, "-pix_fmt", "rgba"));
        assert!(pair(&a, "-s", "1920x1080"));
        assert!(pair(&a, "-r", "30"));
        assert!(pair(&a, "-thread_queue_size", "64"));
        assert!(pair(&a, "-i", "pipe:0"));
        // T850/F1: `pipe` in the whitelist keeps the pipe:0 input working.
        assert!(pair(&a, "-protocol_whitelist", "file,pipe"));
        assert!(!a.iter().any(|x| x == "-framerate"), "{}", a.join(" "));
    }

    #[test]
    fn protocol_whitelist_precedes_every_input() {
        // T850/F1: each `-i` (video input and optional WAV input) must be
        // preceded by `-protocol_whitelist file,pipe` since the previous
        // `-i` (input options are per-input in ffmpeg).
        let assert_covers_all_inputs = |a: &[String]| {
            let mut covered = false;
            for (idx, arg) in a.iter().enumerate() {
                if arg == "-protocol_whitelist" {
                    assert_eq!(a[idx + 1], "file,pipe", "{}", a.join(" "));
                    covered = true;
                } else if arg == "-i" {
                    assert!(covered, "uncovered -i in: {}", a.join(" "));
                    covered = false;
                }
            }
        };
        let png = build_ffmpeg_args(
            &settings(),
            &VideoInputSpec::PngSequence(PathBuf::from("frame-%06d.png")),
            Some(Path::new("/tmp/audio.wav")),
        )
        .expect("png+wav settings build");
        assert_covers_all_inputs(&str_args(&png));
        let pipe = build_ffmpeg_args(
            &settings(),
            &VideoInputSpec::Pipe,
            Some(Path::new("/tmp/audio.wav")),
        )
        .expect("pipe+wav settings build");
        assert_covers_all_inputs(&str_args(&pipe));
        let pipe_only =
            build_ffmpeg_args(&settings(), &VideoInputSpec::Pipe, None).expect("pipe builds");
        assert_covers_all_inputs(&str_args(&pipe_only));
    }

    #[test]
    fn no_wav_means_video_only_but_keeps_x264_and_faststart() {
        let args = build_ffmpeg_args(
            &settings(),
            &VideoInputSpec::PngSequence(PathBuf::from("frame-%06d.png")),
            None,
        )
        .expect("video-only settings build");
        let a = str_args(&args);

        assert!(pair(&a, "-c:v", "libx264"));
        assert!(pair(&a, "-movflags", "+faststart"));
        assert!(!a.iter().any(|x| x == "-c:a"), "{}", a.join(" "));
        assert!(!a.iter().any(|x| x == "aac"), "{}", a.join(" "));
        assert!(!a.iter().any(|x| x == "-b:a"), "{}", a.join(" "));
    }

    #[test]
    fn audio_bitrate_is_clamped_and_zero_omits_b_a() {
        let mut s = settings();
        s.audio_bitrate_kbps = 1000;
        let args = build_ffmpeg_args(
            &s,
            &VideoInputSpec::PngSequence(PathBuf::from("f-%04d.png")),
            Some(Path::new("/tmp/a.wav")),
        )
        .expect("clamped settings build");
        assert!(pair(&str_args(&args), "-b:a", "512k"));

        s.audio_bitrate_kbps = 0;
        let args = build_ffmpeg_args(
            &s,
            &VideoInputSpec::PngSequence(PathBuf::from("f-%04d.png")),
            Some(Path::new("/tmp/a.wav")),
        )
        .expect("zero-audio-bitrate settings build");
        let a = str_args(&args);
        // AAC still selected, but the bitrate flag is omitted (ffmpeg default).
        assert!(pair(&a, "-c:a", "aac"));
        assert!(!a.iter().any(|x| x == "-b:a"), "{}", a.join(" "));
    }

    #[test]
    fn paths_are_single_osstring_args_no_shell_no_quoting() {
        // Spaces, shell metacharacters, a quote and non-ASCII must survive
        // as exactly one argv element each: args go to Command::args, never
        // through a shell or a joined command string.
        let output = PathBuf::from(r"C:\tmp\my video & stuff; $(rm -rf x) 'q' é.mp4");
        let wav = PathBuf::from(r"C:\tmp\a u d i o & more.wav");
        let pattern = PathBuf::from(r"C:\tmp\frames dir\frame-%06d.png");
        let mut s = settings();
        s.output_path = output.clone();

        let args = build_ffmpeg_args(
            &s,
            &VideoInputSpec::PngSequence(pattern.clone()),
            Some(wav.as_path()),
        )
        .expect("metacharacter paths build");

        // Each path is present verbatim as one whole element...
        let output_os = output.as_os_str().to_os_string();
        let wav_os = wav.as_os_str().to_os_string();
        let pattern_os = pattern.as_os_str().to_os_string();
        assert!(args.iter().any(|a| a == &output_os));
        assert!(args.iter().any(|a| a == &wav_os));
        assert!(args.iter().any(|a| a == &pattern_os));
        // ...unquoted (no element is the path wrapped in quotes)...
        let quoted = format!("\"{}\"", output.display());
        assert!(!args.iter().any(|a| a.to_string_lossy() == quoted));
        // ...unsplit (no element is a fragment of a split path)...
        assert!(!args.iter().any(|a| a.to_string_lossy() == "my"));
        // ...and the output path is still the last argument, whole.
        assert_eq!(args.last().unwrap(), &output_os);
    }

    #[test]
    fn invalid_settings_are_rejected_with_named_errors() {
        let png = VideoInputSpec::PngSequence(PathBuf::from("f-%04d.png"));

        let mut s = settings();
        s.width = 0;
        let err = build_ffmpeg_args(&s, &png, None).expect_err("width 0 must fail");
        assert!(err.contains("width"), "{err}");

        let mut s = settings();
        s.height = 1081;
        let err = build_ffmpeg_args(&s, &png, None).expect_err("odd height must fail");
        assert!(err.contains("even"), "{err}");

        let mut s = settings();
        s.fps = 0.0;
        let err = build_ffmpeg_args(&s, &png, None).expect_err("fps 0 must fail");
        assert!(err.contains("fps"), "{err}");

        let mut s = settings();
        s.fps = f64::NAN;
        let err = build_ffmpeg_args(&s, &png, None).expect_err("NaN fps must fail");
        assert!(err.contains("fps"), "{err}");

        let mut s = settings();
        s.video_bitrate_kbps = 0;
        let err = build_ffmpeg_args(&s, &png, None).expect_err("0 kbps must fail");
        assert!(err.contains("video_bitrate_kbps"), "{err}");

        let mut s = settings();
        s.output_path = PathBuf::new();
        let err = build_ffmpeg_args(&s, &png, None).expect_err("empty output must fail");
        assert!(err.contains("output_path"), "{err}");

        let err = build_ffmpeg_args(
            &settings(),
            &VideoInputSpec::PngSequence(PathBuf::new()),
            None,
        )
        .expect_err("empty pattern must fail");
        assert!(err.contains("png"), "{err}");

        let err = build_ffmpeg_args(&settings(), &png, Some(Path::new("")))
            .expect_err("empty wav path must fail");
        assert!(err.contains("wav_path"), "{err}");
    }

    #[test]
    fn validate_export_settings_accepts_default_and_rejects_invalid() {
        // Default is valid: output_path defaults to non-empty "output.mp4".
        assert_eq!(validate_export_settings(&ExportSettings::default()), Ok(()));

        let s = ExportSettings {
            output_path: PathBuf::new(),
            ..Default::default()
        };
        assert_eq!(
            validate_export_settings(&s),
            Err("settings.output_path must not be empty".to_string())
        );

        let s = ExportSettings {
            width: 0,
            ..Default::default()
        };
        assert_eq!(
            validate_export_settings(&s),
            Err("settings.width must be positive".to_string())
        );

        let s = ExportSettings {
            height: 0,
            ..Default::default()
        };
        assert_eq!(
            validate_export_settings(&s),
            Err("settings.height must be positive".to_string())
        );
    }

    #[test]
    fn export_settings_burn_in_captions_serde_defaults_missing_skips_false_and_roundtrips_true() {
        // Absent key (a settings snapshot written before
        // `burn_in_captions` existed) restores as the default
        // `false`, exactly like `sei_embed` -- a compatible
        // `#[serde(default)]` extension, not a load failure.
        let old: ExportSettings =
            serde_json::from_str(
                "{\"output_path\":\"x.mp4\",\"width\":1280,\"height\":720,\
                 \"fps\":30.0,\"video_bitrate_kbps\":5000,\
                 \"audio_bitrate_kbps\":192,\"format\":\"mp4\"}",
            )
            .expect("settings without the new flags must load");
        assert!(!old.burn_in_captions, "absent burn_in_captions defaults to false");
        assert!(!old.sei_embed, "absent sei_embed defaults to false");
        assert_eq!(old.format, ExportFormat::Mp4);

        // `true` round-trips through the value form.
        let mut on = ExportSettings::new("burn.mp4");
        on.burn_in_captions = true;
        on.sei_embed = true;
        let value =
            serde_json::to_value(&on).expect("settings with flags on must serialize");
        assert_eq!(value["burn_in_captions"], serde_json::json!(true));
        assert_eq!(value["sei_embed"], serde_json::json!(true));
        let back: ExportSettings =
            serde_json::from_value(value).expect("serialized settings must parse");
        assert_eq!(back, on);

        // Skip-when-false bytes: the default (both flags off)
        // snapshot carries neither key, and still round-trips.
        let bytes = serde_json::to_string(&ExportSettings::default())
            .expect("default settings must serialize");
        assert!(
            !bytes.contains("burn_in_captions"),
            "false burn_in_captions is skipped: {bytes}"
        );
        assert!(!bytes.contains("sei_embed"), "false sei_embed is skipped: {bytes}");
        let back: ExportSettings =
            serde_json::from_str(&bytes).expect("default settings bytes must parse");
        assert_eq!(back, ExportSettings::default());
    }

    #[test]
    fn fractional_fps_uses_shortest_decimal_form() {
        let mut s = settings();
        s.fps = 29.97;
        let args = build_ffmpeg_args(&s, &VideoInputSpec::Pipe, None)
            .expect("29.97 settings build");
        assert!(pair(&str_args(&args), "-r", "29.97"));

        s.fps = 23.976;
        let args = build_ffmpeg_args(&s, &VideoInputSpec::Pipe, None)
            .expect("23.976 settings build");
        assert!(pair(&str_args(&args), "-r", "23.976"));
    }

    #[test]
    fn defaults_match_core_video_settings() {
        let s = ExportSettings::new("custom.mp4");
        assert_eq!(s.output_path, PathBuf::from("custom.mp4"));
        assert_eq!(s.width, 1920);
        assert_eq!(s.height, 1080);
        assert_eq!(s.fps, 30.0);
        assert_eq!(s.video_bitrate_kbps, 5000);
        assert_eq!(s.audio_bitrate_kbps, 192);
        assert_eq!(s.format, ExportFormat::Mp4);
        assert_eq!(ExportFormat::Mp4.extension(), "mp4");
    }

    #[test]
    fn export_format_names_and_default_stays_mp4() {
        // `ExportFormat` itself has no `FromStr` impl; extension parsing
        // lives in the free [`export_format_from_extension`] /
        // [`export_format_for_path`] helpers (tested below), so roundtrip
        // here is `as_str`/`extension` agreement for each variant.
        assert_eq!(ExportFormat::Mp4.as_str(), "mp4");
        assert_eq!(ExportFormat::Mp4.extension(), "mp4");
        assert_eq!(ExportFormat::Mkv.as_str(), "mkv");
        assert_eq!(ExportFormat::Mkv.extension(), "mkv");
        assert_eq!(ExportFormat::default(), ExportFormat::Mp4);
        assert_eq!(ExportSettings::default().format, ExportFormat::Mp4);
        assert_eq!(
            ExportSettings::new("out.mkv").format,
            ExportFormat::Mp4,
            "new() keeps the Mp4 default regardless of path spelling"
        );
    }

    #[test]
    fn export_format_from_extension_table() {
        // Only Mp4/Mkv exist on `ExportFormat`, so unsupported containers
        // (pinned here: `avi`) parse as `None`.
        let cases: &[(&str, Option<ExportFormat>)] = &[
            ("mp4", Some(ExportFormat::Mp4)),
            ("Mp4", Some(ExportFormat::Mp4)),
            (".Mp4", Some(ExportFormat::Mp4)),
            ("mkv", Some(ExportFormat::Mkv)),
            ("MKV", Some(ExportFormat::Mkv)),
            (".mkv", Some(ExportFormat::Mkv)),
            ("", None),
            (".", None),
            ("avi", None),
            ("unknown", None),
            ("webm", None),
        ];
        for &(ext, expected) in cases {
            assert_eq!(
                export_format_from_extension(ext),
                expected,
                "ext={ext:?}"
            );
        }
    }

    #[test]
    fn export_format_for_path_table() {
        let cases: &[(&str, Option<ExportFormat>)] = &[
            ("video.mp4", Some(ExportFormat::Mp4)),
            ("video.MKV", Some(ExportFormat::Mkv)),
            ("out.Mp4", Some(ExportFormat::Mp4)),
            ("dir/video.mkv", Some(ExportFormat::Mkv)),
            ("noext", None),
            ("", None),
            ("video.", None),
            ("video.avi", None),
            ("video.unknown", None),
        ];
        for &(path, expected) in cases {
            assert_eq!(export_format_for_path(path), expected, "path={path:?}");
        }
    }

    #[test]
    fn mkv_args_emit_matroska_muxer_before_output_without_movflags() {
        let mut s = settings();
        s.format = ExportFormat::Mkv;
        s.output_path = PathBuf::from("/tmp/out.mkv");
        let args = build_ffmpeg_args(
            &s,
            &VideoInputSpec::PngSequence(PathBuf::from("frame-%06d.png")),
            Some(Path::new("/tmp/audio.wav")),
        )
        .expect("mkv settings build");
        let a = str_args(&args);

        // Explicit muxer (ffmpeg's name is `matroska`, not `as_str`'s
        // `mkv`), sitting before the output path (the last element).
        // PNG input has no input-side `-f`, so this is the only one.
        assert!(pair(&a, "-f", "matroska"), "{}", a.join(" "));
        assert_eq!(a.iter().filter(|arg| arg.as_str() == "-f").count(), 1);
        let f_pos = a.iter().position(|arg| arg == "-f").expect("-f present");
        assert!(
            f_pos + 1 < a.len() - 1,
            "matroska pair must precede output: {}",
            a.join(" ")
        );
        assert_eq!(a.last().map(String::as_str), Some("/tmp/out.mkv"));
        // No MP4-only faststart for Matroska.
        assert!(!a.iter().any(|x| x == "-movflags"), "{}", a.join(" "));
        assert!(!a.iter().any(|x| x == "+faststart"), "{}", a.join(" "));
        // The rest of the pipeline is container-agnostic and unchanged.
        assert!(pair(&a, "-vf", "scale=out_color_matrix=bt709:out_range=tv"));
        assert!(pair(&a, "-c:v", "libx264"));
        assert!(pair(&a, "-b:v", "5000k"));
        assert!(pair(&a, "-pix_fmt", "yuv420p"));
        assert!(pair(&a, "-c:a", "aac"));
        assert!(pair(&a, "-b:a", "192k"));
        assert!(pair(&a, "-progress", "pipe:2"));
    }

    #[test]
    fn mp4_args_unchanged_golden_no_explicit_format_flag() {
        // Golden argv for the default Mp4 settings: muxer inferred from
        // the `.mp4` extension (no output `-f` pair), faststart kept.
        let args = build_ffmpeg_args(
            &settings(),
            &VideoInputSpec::PngSequence(PathBuf::from("frame-%06d.png")),
            Some(Path::new("/tmp/audio.wav")),
        )
        .expect("mp4 settings build");
        let a = str_args(&args);
        let expected: Vec<String> = [
            "-y",
            "-framerate",
            "30",
            "-protocol_whitelist",
            "file,pipe",
            "-i",
            "frame-%06d.png",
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
            "-b:v",
            "5000k",
            "-preset",
            "fast",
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
        assert_eq!(a, expected);
        assert!(!pair(&a, "-f", "matroska"), "{}", a.join(" "));
        assert!(!pair(&a, "-f", "mp4"), "{}", a.join(" "));
    }

    #[test]
    fn mkv_effects_chain_still_appends_in_single_vf_arg() {
        // `build_ffmpeg_args_with_effects` delegates to
        // `build_ffmpeg_args`, so the Mkv container handling must
        // survive the effects rewrite of the single `-vf` element.
        let mut s = settings();
        s.format = ExportFormat::Mkv;
        s.output_path = PathBuf::from("/tmp/out.mkv");
        let baseline =
            build_ffmpeg_args(&s, &VideoInputSpec::Pipe, None).expect("mkv baseline build");
        // Empty effects delegate unchanged for Mkv too.
        assert_eq!(
            build_ffmpeg_args_with_effects(&s, &VideoInputSpec::Pipe, None, &[])
                .expect("mkv empty-effects build"),
            baseline
        );

        let effects = [effect_state(25.0, 0.0, 0.0, 0.0)];
        let args = build_ffmpeg_args_with_effects(&s, &VideoInputSpec::Pipe, None, &effects)
            .expect("mkv effects build");
        let a = str_args(&args);
        let expected_vf = "scale=out_color_matrix=bt709:out_range=tv,eq=brightness=0.25";
        assert!(pair(&a, "-f", "matroska"), "{}", a.join(" "));
        assert!(pair(&a, "-vf", expected_vf), "{}", a.join(" "));
        assert_eq!(a.iter().filter(|arg| arg.as_str() == "-vf").count(), 1);
        assert!(!a.iter().any(|x| x == "-movflags"), "{}", a.join(" "));
        assert_eq!(args.len(), baseline.len());
        for (got, expected) in args.iter().zip(baseline.iter()) {
            if expected.to_str() == Some("scale=out_color_matrix=bt709:out_range=tv") {
                assert_eq!(got.to_str(), Some(expected_vf));
            } else {
                assert_eq!(got, expected);
            }
        }
    }

    #[test]
    fn preset_settings_match_web_video_quality_presets() {
        // `VIDEO_QUALITY_PRESETS` in packages/core/src/export/types.ts:
        // "720p" / "1080p" / "4k", all 30 fps. The table has no audio, so
        // every preset keeps the DEFAULT_VIDEO_SETTINGS audio bitrate
        // (192 kbps) and MP4 format, and takes the caller's output path.
        let cases = [
            (ExportPreset::Smallest720p, "small.mp4", 1280, 720, 8000),
            (
                ExportPreset::Recommended1080p,
                "recommended.mp4",
                1920,
                1080,
                15000,
            ),
            (ExportPreset::Ultra4K, "ultra.mp4", 3840, 2160, 50000),
        ];
        for (preset, output, width, height, video_bitrate_kbps) in cases {
            let s = preset.settings(output);
            assert_eq!(s.output_path, PathBuf::from(output), "{preset:?}");
            assert_eq!(s.width, width, "{preset:?}");
            assert_eq!(s.height, height, "{preset:?}");
            assert_eq!(s.fps, 30.0, "{preset:?}");
            assert_eq!(s.video_bitrate_kbps, video_bitrate_kbps, "{preset:?}");
            assert_eq!(s.audio_bitrate_kbps, 192, "{preset:?}");
            assert_eq!(s.format, ExportFormat::Mp4, "{preset:?}");
        }
    }

    #[test]
    fn presets_list_is_smallest_to_largest_and_default_is_recommended() {
        let presets = export_presets();
        assert_eq!(
            presets,
            [
                ExportPreset::Smallest720p,
                ExportPreset::Recommended1080p,
                ExportPreset::Ultra4K,
            ]
        );
        assert_eq!(presets, ExportPreset::ALL);
        assert_eq!(ExportPreset::default(), ExportPreset::Recommended1080p);
        assert_eq!(
            presets.map(|preset| preset.label()),
            ["Smallest (720p)", "Recommended (1080p)", "Ultra (4K)"]
        );

        // Dims and video bitrate grow monotonically Smallest -> Ultra, so
        // the tier names stay honest as the list is iterated in order.
        let settings: Vec<ExportSettings> = presets
            .iter()
            .map(|preset| preset.settings("out.mp4"))
            .collect();
        for pair in settings.windows(2) {
            assert!(pair[0].width < pair[1].width, "{:?}", pair[0]);
            assert!(pair[0].height < pair[1].height, "{:?}", pair[0]);
            assert!(
                pair[0].video_bitrate_kbps < pair[1].video_bitrate_kbps,
                "{:?}",
                pair[0]
            );
        }
    }

    #[test]
    fn preset_settings_produce_valid_ffmpeg_args_and_from_uses_default_path() {
        for preset in export_presets() {
            let s = preset.settings("preset out.mp4");
            let args = build_ffmpeg_args(&s, &VideoInputSpec::Pipe, None)
                .expect("preset settings must build");
            let a = str_args(&args);
            assert!(
                pair(
                    &a,
                    "-s",
                    &format!("{}x{}", s.width, s.height),
                ),
                "{preset:?}: {}",
                a.join(" ")
            );
            assert!(pair(&a, "-r", "30"), "{preset:?}: {}", a.join(" "));
            assert!(
                pair(&a, "-b:v", &format!("{}k", s.video_bitrate_kbps)),
                "{preset:?}: {}",
                a.join(" ")
            );
            assert_eq!(a.last().map(String::as_str), Some("preset out.mp4"));
        }

        // `From` is `settings` at the default output path, for each preset.
        for preset in export_presets() {
            assert_eq!(
                ExportSettings::from(preset),
                preset.settings("output.mp4"),
                "{preset:?}"
            );
        }
    }

    #[test]
    fn progress_parser_reads_frame_and_fps_from_both_ffmpeg_shapes() {
        // `-progress pipe:2` block lines.
        let p = parse_progress_line("frame=42");
        assert_eq!(p.frame, Some(42));
        assert_eq!(p.fps, None);
        assert_eq!(p.raw_line, "frame=42");

        let p = parse_progress_line("fps=29.97");
        assert_eq!(p.fps, Some(29.97));

        // Stats line: values carry leading spaces and other keys surround them.
        let p = parse_progress_line(
            "frame=  182 fps= 29 q=28.0 size=     512KiB time=00:00:06.03 bitrate= 695.4kbits/s speed=1.02x",
        );
        assert_eq!(p.frame, Some(182));
        assert_eq!(p.fps, Some(29.0));

        let p = parse_progress_line("fps= 25.00");
        assert_eq!(p.fps, Some(25.0));

        // `out_time_ms=` numbers must not leak into the frame field, and keys
        // merely containing the name do not match at a non-boundary.
        let p = parse_progress_line("stream_0_0_q=42");
        assert_eq!(p.frame, None);
    }

    #[test]
    fn progress_parser_tolerates_lines_without_progress() {
        let p = parse_progress_line("Input #0, image2, from 'frame-%06d.png':");
        assert_eq!(p.frame, None);
        assert_eq!(p.fps, None);
        assert_eq!(p.raw_line, "Input #0, image2, from 'frame-%06d.png':");

        let p = parse_progress_line("progress=end");
        assert_eq!(p.frame, None);
        assert_eq!(p.fps, None);
    }

    #[test]
    fn ffmpeg_program_delegates_and_falls_back_to_bare_ffmpeg() {
        // T1510: env precedence (`OPENREEL_FFMPEG` ->
        // `OPENREEL_FFMPEG_PATH` -> `OPENEDITOR_FFMPEG_PATH`, blank
        // counts as unset) and the `PATH` search now live in
        // editor-core (`resolve_ffmpeg_program` /
        // `resolve_ffmpeg_with`, pinned by its own tests); there is
        // no native-only env var left to pin here. This test pins
        // only the native wrapper's contract on top of delegation:
        // an `Ok` resolved path (an env winner or a `PATH` hit)
        // passes through verbatim, and any `Err` (configured-but-
        // missing, or nothing found) degrades to bare `"ffmpeg"`.
        assert_eq!(
            ffmpeg_program_from(|| Ok(PathBuf::from("/opt/ffmpeg-a"))),
            OsString::from("/opt/ffmpeg-a")
        );
        assert_eq!(
            ffmpeg_program_from(|| Ok(PathBuf::from("/opt/bin/ffmpeg.exe"))),
            OsString::from("/opt/bin/ffmpeg.exe")
        );
        assert_eq!(
            ffmpeg_program_from(|| Err("ffmpeg not found: /opt/missing".to_string())),
            OsString::from("ffmpeg")
        );
        assert_eq!(
            ffmpeg_program_from(|| Err(
                "ffmpeg not found: set OPENREEL_FFMPEG or add ffmpeg to PATH".to_string()
            )),
            OsString::from("ffmpeg")
        );

        // The real delegation is infallible and never empty,
        // whatever the host environment/`PATH` hold.
        assert!(!ffmpeg_program().is_empty());
    }

    #[test]
    fn thread_queue_size_matches_export_args() {
        // export_args.rs tests: 64 @1080p, 16 @4K, 4 @8K.
        assert_eq!(thread_queue_size(1920, 1080), 64);
        assert_eq!(thread_queue_size(3840, 2160), 16);
        assert_eq!(thread_queue_size(7680, 4320), 4);
    }

    #[test]
    fn spawn_failure_is_an_error_not_a_panic() {
        let program = OsString::from("openreel-t513-no-such-ffmpeg-program");
        let mut lines = 0usize;
        let err = spawn_and_wait(&program, &[], &mut |_p: ExportProgress| {
            lines += 1;
        })
        .expect_err("spawning a missing program must fail");
        assert!(err.contains("failed to spawn"), "{err}");
        assert!(err.contains("openreel-t513-no-such-ffmpeg-program"), "{err}");
        assert_eq!(lines, 0);
    }

    #[test]
    fn pipe_runner_rejects_zero_frames_before_spawning_and_provider() {
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::sync::Arc;

        let calls = Arc::new(AtomicU64::new(0));
        let provider_calls = Arc::clone(&calls);
        let err = run_export_pipe_frames(
            &settings(),
            0,
            move |_index: u64| -> Result<Vec<u8>, String> {
                provider_calls.fetch_add(1, Ordering::SeqCst);
                Ok(Vec::new())
            },
            None,
            |_p: ExportProgress| {},
        )
        .expect_err("total_frames 0 must fail before spawn");
        assert!(err.contains("total_frames"), "{err}");
        assert_eq!(calls.load(Ordering::SeqCst), 0, "provider must not be called");
    }

    #[test]
    fn pipe_runner_rejects_invalid_settings_before_spawning_and_provider() {
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::sync::Arc;

        let calls = Arc::new(AtomicU64::new(0));
        let provider_calls = Arc::clone(&calls);
        let mut s = settings();
        s.width = 0;
        let err = run_export_pipe_frames(
            &s,
            90,
            move |_index: u64| -> Result<Vec<u8>, String> {
                provider_calls.fetch_add(1, Ordering::SeqCst);
                Ok(Vec::new())
            },
            None,
            |_p: ExportProgress| {},
        )
        .expect_err("invalid settings must fail before spawn");
        assert!(err.contains("width"), "{err}");
        assert_eq!(calls.load(Ordering::SeqCst), 0, "provider must not be called");
    }

    #[test]
    fn rgba_frame_len_validation_and_expected_bytes() {
        assert_eq!(expected_rgba_frame_bytes(1920, 1080), Some(1920 * 1080 * 4));
        assert_eq!(expected_rgba_frame_bytes(0, 10), None);
        assert_eq!(expected_rgba_frame_bytes(10, 0), None);
        assert_eq!(expected_rgba_frame_bytes(u32::MAX, u32::MAX), None);

        assert!(validate_rgba_frame_len(3, 16, 16, 2, 2).is_ok());
        let err = validate_rgba_frame_len(3, 12, 16, 2, 2).expect_err("short frame must fail");
        assert!(err.contains("frame 3"), "{err}");
        assert!(err.contains("12 bytes"), "{err}");
        assert!(err.contains("2x2"), "{err}");
    }

    #[test]
    fn run_export_rejects_invalid_settings_before_spawning() {
        // Width 0 fails argv building, so no ffmpeg is ever spawned (and the
        // test needs no ffmpeg installed).
        let mut s = settings();
        s.width = 0;
        let err = run_export(&s, &VideoInputSpec::Pipe, None, |_p: ExportProgress| {})
            .expect_err("invalid settings must fail before spawn");
        assert!(err.contains("width"), "{err}");
    }

    fn effect_state(
        brightness: f32,
        contrast: f32,
        saturation: f32,
        blur_px: f32,
    ) -> EffectState {
        EffectState {
            brightness,
            contrast,
            saturation,
            blur_px,
            enabled: true,
        }
    }

    #[test]
    fn effects_chain_is_appended_after_scale_in_single_vf_arg() {
        let baseline = build_ffmpeg_args(&settings(), &VideoInputSpec::Pipe, None)
            .expect("baseline settings build");
        // Two states: the joined chain contains commas and must still
        // stay inside the one `-vf` argv element.
        let effects = [
            effect_state(25.0, 20.0, -30.0, 4.0),
            effect_state(0.0, 0.0, 50.0, 0.0),
        ];
        let args = build_ffmpeg_args_with_effects(
            &settings(),
            &VideoInputSpec::Pipe,
            None,
            &effects,
        )
        .expect("effects settings build");
        let a = str_args(&args);

        let expected_vf = "scale=out_color_matrix=bt709:out_range=tv,eq=brightness=0.25:contrast=1.2:saturation=0.7,gblur=sigma=4,eq=saturation=1.5";
        assert!(pair(&a, "-vf", expected_vf), "{}", a.join(" "));
        // Exactly one `-vf`, and its value is one argv element (commas
        // and all): the chain itself is not split into separate elements.
        assert_eq!(a.iter().filter(|arg| arg.as_str() == "-vf").count(), 1);
        assert!(!a
            .iter()
            .any(|arg| arg == "eq=brightness=0.25:contrast=1.2:saturation=0.7,gblur=sigma=4"));
        // Nothing else in the argv changed.
        assert_eq!(args.len(), baseline.len());
        for (got, expected) in args.iter().zip(baseline.iter()) {
            if expected.to_str() == Some("scale=out_color_matrix=bt709:out_range=tv") {
                assert_eq!(got.to_str(), Some(expected_vf));
            } else {
                assert_eq!(got, expected);
            }
        }
    }

    #[test]
    fn disabled_neutral_and_empty_effects_leave_args_unchanged() {
        let s = settings();
        let input = VideoInputSpec::PngSequence(PathBuf::from("frame-%06d.png"));
        let wav = Path::new("/tmp/audio.wav");
        let baseline =
            build_ffmpeg_args(&s, &input, Some(wav)).expect("baseline settings build");

        let mut disabled = effect_state(50.0, 20.0, -30.0, 4.0);
        disabled.enabled = false;
        let cases: Vec<Vec<EffectState>> = vec![
            Vec::new(),
            vec![EffectState::default()],
            vec![effect_state(0.0, 0.0, 0.0, 0.0)],
            vec![disabled.clone()],
            vec![disabled, EffectState::default()],
        ];
        for effects in &cases {
            assert_eq!(
                build_ffmpeg_args_with_effects(&s, &input, Some(wav), effects)
                    .expect("inert effects must still build"),
                baseline,
                "{effects:?}"
            );
        }
    }

    #[test]
    fn effects_variants_keep_validation_before_spawning() {
        // A non-neutral effect must not bypass `build_ffmpeg_args`
        // validation, and neither runner may spawn ffmpeg (or call the
        // frame provider) on invalid settings.
        let effects = [effect_state(25.0, 0.0, 0.0, 0.0)];
        let mut s = settings();
        s.width = 0;

        let err = build_ffmpeg_args_with_effects(&s, &VideoInputSpec::Pipe, None, &effects)
            .expect_err("invalid settings must fail with effects");
        assert!(err.contains("width"), "{err}");

        let err = run_export_with_effects(
            &s,
            &VideoInputSpec::Pipe,
            None,
            &effects,
            |_p: ExportProgress| {},
        )
        .expect_err("invalid settings must fail before spawn");
        assert!(err.contains("width"), "{err}");
    }

    #[test]
    fn pipe_runner_with_effects_rejects_zero_frames_and_invalid_before_provider() {
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::sync::Arc;

        let effects = [effect_state(25.0, 0.0, 0.0, 0.0)];

        let calls = Arc::new(AtomicU64::new(0));
        let provider_calls = Arc::clone(&calls);
        let err = run_export_pipe_frames_with_effects(
            &settings(),
            0,
            move |_index: u64| -> Result<Vec<u8>, String> {
                provider_calls.fetch_add(1, Ordering::SeqCst);
                Ok(Vec::new())
            },
            None,
            &effects,
            |_p: ExportProgress| {},
        )
        .expect_err("total_frames 0 must fail before spawn");
        assert!(err.contains("total_frames"), "{err}");
        assert_eq!(calls.load(Ordering::SeqCst), 0, "provider must not be called");

        let calls = Arc::new(AtomicU64::new(0));
        let provider_calls = Arc::clone(&calls);
        let mut s = settings();
        s.width = 0;
        let err = run_export_pipe_frames_with_effects(
            &s,
            90,
            move |_index: u64| -> Result<Vec<u8>, String> {
                provider_calls.fetch_add(1, Ordering::SeqCst);
                Ok(Vec::new())
            },
            None,
            &effects,
            |_p: ExportProgress| {},
        )
        .expect_err("invalid settings must fail before spawn");
        assert!(err.contains("width"), "{err}");
        assert_eq!(calls.load(Ordering::SeqCst), 0, "provider must not be called");
    }

    #[test]
    fn escape_subtitles_filter_path_table_pass_and_reject() {
        // Design §5.2 verified shapes: forward slashes, escaped drive
        // colon, single-quoted wrapping. Spaces/comma/brackets/
        // semicolon inside the quotes pass through unchanged.
        let pass: Vec<(&str, &str)> = vec![
            (
                r"C:\Users\A B\cap,test\captions.ass",
                r"'C\:/Users/A B/cap,test/captions.ass'",
            ),
            (
                "C:/Users/A B/captions.ass",
                r"'C\:/Users/A B/captions.ass'",
            ),
            ("/tmp/captions.ass", "'/tmp/captions.ass'"),
            ("captions.ass", "'captions.ass'"),
            (
                "/tmp/cap test/captions.ass",
                "'/tmp/cap test/captions.ass'",
            ),
            (
                "/tmp/cap,test/captions.ass",
                "'/tmp/cap,test/captions.ass'",
            ),
            (
                "/tmp/cap[test]/captions.ass",
                "'/tmp/cap[test]/captions.ass'",
            ),
            (
                "/tmp/cap;test/captions.ass",
                "'/tmp/cap;test/captions.ass'",
            ),
        ];
        for (path, expected) in &pass {
            assert_eq!(
                escape_subtitles_filter_path(Path::new(path))
                    .expect("path must escape"),
                *expected,
                "path={path:?}"
            );
        }

        // Apostrophe: no working escape inside the quotes -- reject.
        for path in [
            r"C:\Users\O'Brien\captions.ass",
            "/tmp/cap'test/captions.ass",
        ] {
            let err = escape_subtitles_filter_path(Path::new(path))
                .expect_err("apostrophe path must be rejected");
            assert!(err.contains("single quote"), "{path:?}: {err}");
        }

        // Control characters (incl. CR/LF/tab/DEL) -- reject.
        for control in ['\n', '\r', '\t', '\u{1}', '\u{7f}'] {
            let path = format!("/tmp/cap{control}test/captions.ass");
            let err = escape_subtitles_filter_path(Path::new(&path))
                .expect_err("control-char path must be rejected");
            assert!(err.contains("control"), "{path:?}: {err}");
        }

        // Remote-protocol shapes -- reject before the filter can open one.
        for path in [
            "https://example.com/captions.ass",
            "file:///tmp/captions.ass",
            "http://x/captions.ass",
        ] {
            let err = escape_subtitles_filter_path(Path::new(path))
                .expect_err("URL path must be rejected");
            assert!(err.contains("://"), "{path:?}: {err}");
        }

        let err = escape_subtitles_filter_path(Path::new(""))
            .expect_err("empty path must be rejected");
        assert!(err.contains("empty"), "{err}");
    }

    #[test]
    fn caption_burnin_golden_exact_single_vf_argv() {
        // Golden argv with burn-in on, no effects: exactly one `-vf`
        // element ending `,subtitles='/tmp/captions.ass'`, no extra
        // `-i` for the sidecar, output last.
        let args = build_ffmpeg_args_with_caption_burnin(
            &settings(),
            &VideoInputSpec::Pipe,
            None,
            &[],
            Some(Path::new("/tmp/captions.ass")),
        )
        .expect("burn-in settings build");
        let a = str_args(&args);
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
            "-b:v",
            "5000k",
            "-preset",
            "fast",
            "-pix_fmt",
            "yuv420p",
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
        assert_eq!(a, expected);
        assert_eq!(a.iter().filter(|arg| arg.as_str() == "-vf").count(), 1);
        assert_eq!(a.iter().filter(|arg| arg.as_str() == "-i").count(), 1);
    }

    #[test]
    fn caption_burnin_appends_last_after_effects_chain_in_single_vf() {
        let effects = [effect_state(25.0, 0.0, 0.0, 0.0)];
        let baseline = build_ffmpeg_args_with_effects(
            &settings(),
            &VideoInputSpec::Pipe,
            None,
            &effects,
        )
        .expect("effects baseline build");
        let args = build_ffmpeg_args_with_caption_burnin(
            &settings(),
            &VideoInputSpec::Pipe,
            None,
            &effects,
            Some(Path::new(r"C:\Users\A B\cap,test\captions.ass")),
        )
        .expect("burn-in effects build");
        let a = str_args(&args);

        // Subtitles LAST: after scale and the effects chain, inside
        // the one `-vf` element, with the Windows drive path escaped.
        let baseline_vf = "scale=out_color_matrix=bt709:out_range=tv,eq=brightness=0.25";
        let expected_vf = r"scale=out_color_matrix=bt709:out_range=tv,eq=brightness=0.25,subtitles='C\:/Users/A B/cap,test/captions.ass'";
        assert!(pair(&a, "-vf", expected_vf), "{}", a.join(" "));
        assert_eq!(a.iter().filter(|arg| arg.as_str() == "-vf").count(), 1);
        assert_eq!(a.iter().filter(|arg| arg.as_str() == "-i").count(), 1);
        // Nothing else in the argv changed.
        assert_eq!(args.len(), baseline.len());
        for (got, expected) in args.iter().zip(baseline.iter()) {
            if expected.to_str() == Some(baseline_vf) {
                assert_eq!(got.to_str(), Some(expected_vf));
            } else {
                assert_eq!(got, expected);
            }
        }
    }

    #[test]
    fn caption_burnin_none_and_empty_match_with_effects_baseline() {
        // None (and Some(empty)) must be byte-identical to the
        // `with_effects` baseline for inert and active effects alike.
        let s = settings();
        let input = VideoInputSpec::PngSequence(PathBuf::from("frame-%06d.png"));
        let wav = Path::new("/tmp/audio.wav");
        let cases: Vec<Vec<EffectState>> = vec![
            Vec::new(),
            vec![EffectState::default()],
            vec![effect_state(25.0, 20.0, -30.0, 4.0)],
        ];
        for effects in &cases {
            let expected =
                build_ffmpeg_args_with_effects(&s, &input, Some(wav), effects)
                    .expect("with_effects baseline build");
            assert_eq!(
                build_ffmpeg_args_with_caption_burnin(
                    &s,
                    &input,
                    Some(wav),
                    effects,
                    None,
                )
                .expect("burn-in None build"),
                expected,
                "None effects={effects:?}"
            );
            assert_eq!(
                build_ffmpeg_args_with_caption_burnin(
                    &s,
                    &input,
                    Some(wav),
                    effects,
                    Some(Path::new("")),
                )
                .expect("burn-in empty build"),
                expected,
                "empty effects={effects:?}"
            );
        }
    }

    #[test]
    fn caption_burnin_builder_propagates_escape_errors() {
        for (path, needle) in [
            ("/tmp/cap'test/captions.ass", "single quote"),
            ("https://example.com/captions.ass", "://"),
        ] {
            let err = build_ffmpeg_args_with_caption_burnin(
                &settings(),
                &VideoInputSpec::Pipe,
                None,
                &[],
                Some(Path::new(path)),
            )
            .expect_err("unrepresentable burn-in path must fail the builder");
            assert!(err.contains(needle), "{path:?}: {err}");
            assert!(err.contains("caption burn-in path"), "{path:?}: {err}");
        }
        let err = build_ffmpeg_args_with_caption_burnin(
            &settings(),
            &VideoInputSpec::Pipe,
            None,
            &[],
            Some(Path::new("/tmp/cap\ntest/captions.ass")),
        )
        .expect_err("control-char burn-in path must fail the builder");
        assert!(err.contains("control"), "{err}");
    }

    #[test]
    fn ffmpeg_has_subtitles_filter_true_and_false_fixtures() {
        // Present: bundled-style `ffmpeg -filters` excerpt (flags
        // token first, filter name second) -- editor-core T1277 shape.
        let present = "Filters:\n\
                       \n\
                        TSC subtitles     V->V       Render text subtitles onto input video using the libass library.\n\
                        TSC ass           V->V       Render ASS subtitles onto input video using the libass library.\n\
                        .SC drawtext      V->V       Draw text on top of the video.\n\
                        ..C loudnorm      A->A       EBU R128 loudness normalization.\n";
        assert!(ffmpeg_has_subtitles_filter(present));
        // Flags variants still list the filter by name.
        assert!(ffmpeg_has_subtitles_filter(" TS. subtitles V->V x"));
        assert!(ffmpeg_has_subtitles_filter(" T.. subtitles V->V x"));

        // Absent name: an `ass`-only build counts as unavailable in
        // v1 (the builder emits the fixed `subtitles` filter name).
        assert!(!ffmpeg_has_subtitles_filter(
            " TSC ass V->V Render ASS subtitles onto input video."
        ));
        // Description-only mention must not false-positive.
        assert!(!ffmpeg_has_subtitles_filter(
            " TSC drawtext V->V Render subtitles onto input video."
        ));
        // Exact matching: case and singular/plural differ.
        assert!(!ffmpeg_has_subtitles_filter(" TSC Subtitles V->V x"));
        assert!(!ffmpeg_has_subtitles_filter(" TSC subtitle V->V x"));
        // Empty / garbage / header-only output.
        for output in ["", "Filters:\n", "garbage output\nno filters here"] {
            assert!(!ffmpeg_has_subtitles_filter(output), "{output:?}");
        }
    }

    fn caption_sidecar_cue(
        start_sec: f64,
        end_sec: f64,
        text: &str,
    ) -> crate::captions::CaptionCueView {
        crate::captions::CaptionCueView::new(start_sec, end_sec, text, None)
    }

    #[test]
    fn write_captions_ass_sidecar_writes_ass_with_one_dialogue_per_cue() {
        let dir = TempExportDir::create("captions-ass-sidecar-write")
            .expect("create temp export dir");
        let cues = vec![
            caption_sidecar_cue(0.0, 1.5, "Hello"),
            caption_sidecar_cue(2.0, 3.5, "World"),
        ];
        let out = dir.captions_ass_path();

        let returned = write_captions_ass_sidecar(&cues, &out)
            .expect("write caption sidecar");
        assert_eq!(returned, out);
        assert!(out.is_file());

        let content = std::fs::read_to_string(&out).expect("read caption sidecar");
        // Stable substrings from the captions builder's own golden
        // tests (`build_ass_golden_single_cue_document`): machine-read
        // section headers plus the exact `Dialogue:` line shape.
        for needle in ["[Script Info]", "[V4+ Styles]", "[Events]", "Title: Captions"] {
            assert!(content.contains(needle), "missing {needle:?} in {content:?}");
        }
        assert_eq!(content.matches("Dialogue:").count(), cues.len(), "{content:?}");
        assert!(
            content.contains("Dialogue: 0,0:00:00.00,0:00:01.50,Default,,0,0,0,,Hello"),
            "{content:?}"
        );
        assert!(
            content.contains("Dialogue: 0,0:00:02.00,0:00:03.50,Default,,0,0,0,,World"),
            "{content:?}"
        );
        // Written bytes are exactly the default-style builder output.
        assert_eq!(
            content,
            crate::captions::build_ass_with_style(
                &cues,
                &crate::captions::AssStyle::default()
            )
        );
    }

    #[test]
    fn write_captions_ass_sidecar_rejects_empty_cues() {
        let dir = TempExportDir::create("captions-ass-sidecar-empty")
            .expect("create temp export dir");
        let out = dir.captions_ass_path();

        let err = write_captions_ass_sidecar(&[], &out)
            .expect_err("empty cues must be rejected");
        assert_eq!(err, "no captions to burn in");
        assert!(!out.exists(), "no sidecar file may be written for empty cues");
    }

    #[test]
    fn write_captions_ass_sidecar_creates_nested_parent_dirs() {
        let dir = TempExportDir::create("captions-ass-sidecar-nested")
            .expect("create temp export dir");
        let cues = vec![caption_sidecar_cue(0.0, 1.5, "Hello")];
        let out = dir
            .path()
            .join("nested")
            .join("deeper")
            .join("captions.ass");
        let parent = out.parent().expect("nested parent path");
        assert!(!parent.exists(), "parent must not exist before the write");

        let returned = write_captions_ass_sidecar(&cues, &out)
            .expect("write caption sidecar into nested parent");
        assert_eq!(returned, out);
        assert!(parent.is_dir());
        assert!(out.is_file());

        let content = std::fs::read_to_string(&out).expect("read caption sidecar");
        assert!(content.contains("[Script Info]"), "{content:?}");
        assert_eq!(content.matches("Dialogue:").count(), 1, "{content:?}");
    }

    #[test]
    fn write_captions_ass_sidecar_unwritable_parent_errs_named() {
        let dir = TempExportDir::create("captions-ass-sidecar-blocked")
            .expect("create temp export dir");
        // File-as-dir parent: `create_dir_all` on it must fail (and the
        // eventual write could never succeed through it either).
        let blocker = dir.path().join("not-a-dir");
        std::fs::write(&blocker, b"not a directory").expect("write blocker file");
        let out = blocker.join("captions.ass");
        let cues = vec![caption_sidecar_cue(0.0, 1.5, "Hello")];

        let err = write_captions_ass_sidecar(&cues, &out)
            .expect_err("file-as-dir parent must fail");
        assert!(
            err.contains("failed to create parent directory"),
            "{err}"
        );
        assert!(err.contains(&blocker.display().to_string()), "{err}");
        assert!(err.contains(&out.display().to_string()), "{err}");
        assert!(!out.exists());
    }

    #[test]
    fn write_captions_ass_sidecar_styled_red_style_differs_from_default_golden() {
        // T2192: a `Some` persisted style is mapped through
        // `ass_style_from_subtitle` into the burn-in ASS. Red
        // `#FF0000` (everything else builder-default) lands as the
        // opaque ASS primary `&H000000FF` and differs from the
        // default-style document only there.
        let dir = TempExportDir::create("captions-ass-sidecar-styled-red")
            .expect("create temp export dir");
        let cues = vec![caption_sidecar_cue(0.0, 1.5, "Hello")];
        let style = subtitle_style_for_ass("Arial", 48.0, "#FF0000", "bottom", None);
        let out = dir.captions_ass_path();

        let returned = write_captions_ass_sidecar_styled(&out, &cues, Some(&style))
            .expect("write styled caption sidecar");
        assert_eq!(returned, out);
        assert!(out.is_file());

        let content = std::fs::read_to_string(&out).expect("read styled caption sidecar");
        let expected_line = "Style: Default,Arial,48,&H000000FF,&H0000FFFF,&H00000000,\
                             &H00000000,0,0,0,0,100,100,0,0,1,2,0,2,10,10,10,1";
        assert!(content.contains(expected_line), "{content:?}");
        assert!(
            content.contains("Dialogue: 0,0:00:00.00,0:00:01.50,Default,,0,0,0,,Hello"),
            "{content:?}"
        );
        // Exactly the mapped-style builder output, and not the
        // default-style document the legacy writer produces.
        assert_eq!(
            content,
            crate::captions::build_ass_with_style(&cues, &ass_style_from_subtitle(&style))
        );
        assert_ne!(
            content,
            crate::captions::build_ass_with_style(
                &cues,
                &crate::captions::AssStyle::default()
            )
        );
    }

    #[test]
    fn write_captions_ass_sidecar_styled_none_matches_default_writer_byte_identical() {
        // T2192: `None` must reproduce the pre-existing writer
        // byte for byte (the legacy fn now just delegates here).
        let dir = TempExportDir::create("captions-ass-sidecar-styled-none")
            .expect("create temp export dir");
        let cues = vec![
            caption_sidecar_cue(0.0, 1.5, "Hello"),
            caption_sidecar_cue(2.0, 3.5, "World"),
        ];
        let default_out = dir.captions_ass_path();
        let styled_out = dir.path().join("captions-styled-none.ass");

        let default_returned = write_captions_ass_sidecar(&cues, &default_out)
            .expect("write default caption sidecar");
        let styled_returned = write_captions_ass_sidecar_styled(&styled_out, &cues, None)
            .expect("write styled(None) caption sidecar");
        assert_eq!(default_returned, default_out);
        assert_eq!(styled_returned, styled_out);

        let default_bytes = std::fs::read(&default_out).expect("read default sidecar");
        let styled_bytes = std::fs::read(&styled_out).expect("read styled(None) sidecar");
        assert_eq!(styled_bytes, default_bytes);
        assert_eq!(
            String::from_utf8(styled_bytes).expect("sidecar is UTF-8"),
            crate::captions::build_ass_with_style(
                &cues,
                &crate::captions::AssStyle::default()
            )
        );
    }

    #[test]
    fn write_captions_ass_sidecar_styled_rejects_empty_cues() {
        // The styled writer owns the shared validation the legacy
        // writer delegates to: empty cues err before any IO, styled
        // or not.
        let dir = TempExportDir::create("captions-ass-sidecar-styled-empty")
            .expect("create temp export dir");
        let out = dir.captions_ass_path();
        let style = subtitle_style_for_ass("Arial", 48.0, "#FF0000", "bottom", None);

        let err = write_captions_ass_sidecar_styled(&out, &[], Some(&style))
            .expect_err("empty cues must be rejected");
        assert_eq!(err, "no captions to burn in");
        assert!(!out.exists(), "no sidecar file may be written for empty cues");
    }

    fn subtitle_style_for_ass(
        font_family: &str,
        font_size: f64,
        color: &str,
        position: &str,
        stroke_width: Option<f64>,
    ) -> model::SubtitleStyle {
        model::SubtitleStyle {
            font_family: font_family.to_string(),
            font_size,
            color: color.to_string(),
            background_color: "#000000".to_string(),
            position: position.to_string(),
            highlight_color: None,
            upcoming_color: None,
            stroke_color: None,
            stroke_width,
            shadow_color: None,
            shadow_blur: None,
            shadow_offset_x: None,
            shadow_offset_y: None,
            box_padding_x: None,
            box_padding_y: None,
            box_radius: None,
            safe_margin: None,
            extra: std::collections::BTreeMap::new(),
        }
    }

    #[test]
    fn ass_color_from_hex_golden_conversions_and_invalid_fallback() {
        // Golden: &H{AA}{BB}{GG}{RR} -- alpha verbatim first, then
        // blue/green/red (reverse of the #RRGGBB input order).
        for (hex, alpha, expected) in [
            ("#FF0000", 0x00u8, "&H000000FF"),
            ("#00FF00", 0x00, "&H0000FF00"),
            ("#0000FF", 0x00, "&H00FF0000"),
            ("#123456", 0x80, "&H80563412"),
            ("#f5d547", 0x00, "&H0047D5F5"),
            // No leading '#', lowercase digits, surrounding space.
            ("123456", 0x00, "&H00563412"),
            (" #00ff00 ", 0x00, "&H0000FF00"),
            // 3-digit shorthand expands each nibble (F -> FF).
            ("#fff", 0xFF, "&HFFFFFFFF"),
            ("#102", 0x00, "&H00220011"),
        ] {
            assert_eq!(
                ass_color_from_hex(hex, alpha),
                expected,
                "hex {hex:?} alpha {alpha:#04x}"
            );
        }
        // Golden fallback: invalid hex -> the fixed literal
        // &H00FFFFFF whatever alpha was passed (never the alpha).
        for hex in [
            "",
            "#12345",
            "#1234567",
            "#GGGGGG",
            "red",
            "transparent",
            "rgba(0, 0, 0, 0.8)",
        ] {
            assert_eq!(
                ass_color_from_hex(hex, 0x80),
                "&H00FFFFFF",
                "invalid hex {hex:?}"
            );
        }
    }

    #[test]
    fn ass_style_from_subtitle_maps_core_fields() {
        // The Pop preset shape from `style_card_to_model` (Inter 28
        // #111111 on #f5d547 bottom, no optionals): only core fields
        // map -- background is dropped, optionals take defaults.
        let style = subtitle_style_for_ass("Inter", 28.0, "#111111", "bottom", None);
        assert_eq!(
            ass_style_from_subtitle(&style),
            crate::captions::AssStyle {
                font_name: "Inter".to_string(),
                font_size: 28,
                primary_color: (0x11, 0x11, 0x11),
                outline_width: 2,
                alignment: 2,
                play_res_x: 1920,
                play_res_y: 1080,
            }
        );
        // Hex parsing is the same one `ass_color_from_hex` uses.
        let style = subtitle_style_for_ass("Roboto", 22.0, "#123456", "top", Some(5.0));
        let mapped = ass_style_from_subtitle(&style);
        assert_eq!(mapped.primary_color, (0x12, 0x34, 0x56));
        assert_eq!(mapped.primary_color_ass(), "&H00563412");
        assert_eq!(mapped.outline_width, 5);
    }

    #[test]
    fn ass_style_from_subtitle_position_font_size_and_stroke_rules() {
        // position -> numpad alignment (top-center / middle-center /
        // bottom-center); unknown and empty fall back to bottom (2).
        for (position, expected) in [
            ("top", 8u8),
            ("center", 5),
            ("bottom", 2),
            (" TOP ", 8),
            ("Center", 5),
            ("left", 2),
            ("", 2),
        ] {
            let style = subtitle_style_for_ass("Inter", 28.0, "#111111", position, None);
            assert_eq!(
                ass_style_from_subtitle(&style).alignment,
                expected,
                "position {position:?}"
            );
        }
        // font_size: rounded, non-finite -> builder default 48,
        // finite extremes clamped by sanitizing to 12..=200.
        for (font_size, expected) in [
            (22.4f64, 22u32),
            (22.6, 23),
            (f64::NAN, 48),
            (f64::INFINITY, 48),
            (9_999.0, 200),
            (1.0, 12),
        ] {
            let style = subtitle_style_for_ass("Inter", font_size, "#111111", "bottom", None);
            assert_eq!(
                ass_style_from_subtitle(&style).font_size,
                expected,
                "font_size {font_size}"
            );
        }
        // stroke_width -> outline_width: None/non-finite -> default
        // 2, rounded, 0 kept, clamped to at most 16 by sanitizing.
        for (stroke_width, expected) in [
            (None, 2u8),
            (Some(0.0), 0),
            (Some(4.6), 5),
            (Some(f64::NAN), 2),
            (Some(f64::INFINITY), 2),
            (Some(99.0), 16),
        ] {
            let style =
                subtitle_style_for_ass("Inter", 28.0, "#111111", "bottom", stroke_width);
            assert_eq!(
                ass_style_from_subtitle(&style).outline_width,
                expected,
                "stroke_width {stroke_width:?}"
            );
        }
        // Unparseable colour and blank family take the builder
        // defaults (opaque white primary, Arial).
        let style = subtitle_style_for_ass("   ", 28.0, "transparent", "bottom", None);
        let mapped = ass_style_from_subtitle(&style);
        assert_eq!(mapped.font_name, "Arial");
        assert_eq!(mapped.primary_color, (255, 255, 255));
    }

    #[test]
    fn subtitle_style_to_ass_style_golden_line_matches_builder() {
        // Golden: the exact 23-field line `build_ass_with_style`
        // emits for the mapped style (fixed secondary/outline/back
        // colours, margins 10 given the model has no counterparts).
        let style = subtitle_style_for_ass("Inter", 28.0, "#111111", "bottom", None);
        let expected = "Style: Default,Inter,28,&H00111111,&H0000FFFF,&H00000000,\
                        &H00000000,0,0,0,0,100,100,0,0,1,2,0,2,10,10,10,1";
        let line = subtitle_style_to_ass_style(&style);
        assert_eq!(line, expected);
        assert!(!line.ends_with('\n'), "standalone line, no newline: {line:?}");
        let fields: Vec<&str> = line.trim_start_matches("Style: ").split(',').collect();
        assert_eq!(fields.len(), 23, "V4+ Style field count: {fields:?}");
        assert_eq!(fields[1], "Inter", "font name");
        assert_eq!(fields[2], "28", "font size");
        assert_eq!(fields[3], "&H00111111", "primary colour (opaque, BBGGRR)");
        assert_eq!(fields[16], "2", "outline width (builder default)");
        assert_eq!(fields[18], "2", "alignment (bottom-center)");

        // Cross-check against the real builder: its emitted Style
        // line for the mapped style is the same line, byte for byte.
        let cues = vec![caption_sidecar_cue(0.0, 1.5, "Hello")];
        let doc = crate::captions::build_ass_with_style(
            &cues,
            &ass_style_from_subtitle(&style),
        );
        let builder_line = doc
            .lines()
            .find(|candidate| candidate.starts_with("Style: "))
            .expect("builder emits one Style line");
        assert_eq!(builder_line, expected);

        // Second golden: custom font/colour/position/stroke land in
        // the same field positions (mirrors the captions module's
        // own custom-style golden, with size 72 / red / top).
        let style = subtitle_style_for_ass("Courier New", 72.0, "#FF0000", "top", Some(5.0));
        assert_eq!(
            subtitle_style_to_ass_style(&style),
            "Style: Default,Courier New,72,&H000000FF,&H0000FFFF,&H00000000,\
             &H00000000,0,0,0,0,100,100,0,0,1,5,0,8,10,10,10,1"
        );

        // Third golden: every mapped input invalid/absent -> the
        // builder-default line (Arial 48 white, outline 2, bottom).
        let style = subtitle_style_for_ass("", f64::NAN, "not-a-colour", "middle", None);
        assert_eq!(
            subtitle_style_to_ass_style(&style),
            "Style: Default,Arial,48,&H00FFFFFF,&H0000FFFF,&H00000000,\
             &H00000000,0,0,0,0,100,100,0,0,1,2,0,2,10,10,10,1"
        );
    }

    fn vidstab_test_settings() -> VidstabSettings {
        VidstabSettings::new(0.5)
    }

    #[test]
    fn vidstab_settings_sanitize_clamps_and_derived_mapping() {
        // Defaults: inspector midpoint, ffmpeg-default transform options.
        let expected_default = VidstabSettings::default();
        assert_eq!(expected_default.smoothness, 0.5);
        assert_eq!(expected_default.zoom, 0.0);
        assert!(expected_default.crop_black);
        assert_eq!(expected_default.maxshift, -1);
        assert_eq!(vidstab_test_settings(), expected_default);

        // Audit §5 DIRECT mapping (strength = smoothness * 100), not
        // the inverse: 0.5 -> shakiness 5 / accuracy 8 / smoothing 15.
        let mid = VidstabSettings::new(0.5);
        assert_eq!(mid.shakiness(), 5);
        assert_eq!(mid.accuracy(), 8);
        assert_eq!(mid.smoothing(), 15);

        let low = VidstabSettings::new(0.0);
        assert_eq!(low.shakiness(), 1);
        assert_eq!(low.accuracy(), 3);
        assert_eq!(low.smoothing(), 1);

        let high = VidstabSettings::new(1.0);
        assert_eq!(high.shakiness(), 10);
        assert_eq!(high.accuracy(), 15);
        assert_eq!(high.smoothing(), 30);

        // Out-of-range smoothness clamps in `new` (inspector rule).
        assert_eq!(VidstabSettings::new(-2.0).smoothness, 0.0);
        assert_eq!(VidstabSettings::new(2.0).smoothness, 1.0);
        assert_eq!(VidstabSettings::new(-2.0).shakiness(), 1);
        assert_eq!(VidstabSettings::new(2.0).shakiness(), 10);
        // Non-finite smoothness falls back to the 0.5 midpoint.
        for non_finite in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let s = VidstabSettings::new(non_finite);
            assert_eq!(s.smoothness, 0.5, "smoothness={non_finite}");
            assert_eq!(s.shakiness(), 5, "smoothness={non_finite}");
            assert_eq!(s.accuracy(), 8, "smoothness={non_finite}");
            assert_eq!(s.smoothing(), 15, "smoothness={non_finite}");
        }

        // `sanitize` clamps a raw literal in place; derived values
        // follow the sanitized copy even before sanitize is called.
        let mut raw = VidstabSettings {
            smoothness: 9.0,
            zoom: 999.0,
            crop_black: false,
            maxshift: 9999,
        };
        assert_eq!(raw.shakiness(), 10, "derived from sanitized copy");
        raw.sanitize();
        assert_eq!(raw.smoothness, 1.0);
        assert_eq!(raw.zoom, 100.0);
        assert_eq!(raw.maxshift, 500);
        assert!(!raw.crop_black, "sanitize must not touch crop_black");

        let mut raw = VidstabSettings {
            smoothness: -9.0,
            zoom: f32::NAN,
            crop_black: true,
            maxshift: -99,
        };
        raw.sanitize();
        assert_eq!(raw.smoothness, 0.0);
        assert_eq!(raw.zoom, 0.0, "non-finite zoom falls back to 0");
        assert_eq!(raw.maxshift, -1);

        // ffmpeg constraint + mapping ranges hold across the domain.
        for step in 0..=20 {
            let s = VidstabSettings::new(f64::from(step) / 20.0);
            assert!((1..=10).contains(&s.shakiness()), "{s:?}");
            assert!((3..=15).contains(&s.accuracy()), "{s:?}");
            assert!(
                s.accuracy() >= s.shakiness(),
                "accuracy >= shakiness violated: {s:?}"
            );
            assert!((1..=30).contains(&s.smoothing()), "{s:?}");
        }
    }

    #[test]
    fn escape_filter_path_value_pass_and_reject() {
        // Forward slashes + escaped drive colon, UNQUOTED (the
        // subtitles wrapper adds the quotes; vidstabdetect's
        // `result=` value uses this form as-is).
        let pass: Vec<(&str, &str)> = vec![
            (
                r"C:\tmp\my trf\transforms.trf",
                r"C\:/tmp/my trf/transforms.trf",
            ),
            ("C:/tmp/transforms.trf", r"C\:/tmp/transforms.trf"),
            ("/tmp/transforms.trf", "/tmp/transforms.trf"),
            ("transforms.trf", "transforms.trf"),
            (r"relative\dir\transforms.trf", "relative/dir/transforms.trf"),
        ];
        for (path, expected) in &pass {
            assert_eq!(
                escape_filter_path_value(Path::new(path), "vidstab transforms path")
                    .expect("path must escape"),
                *expected,
                "path={path:?}"
            );
        }

        // Apostrophe: no working escape in a filter argument -- reject.
        let err = escape_filter_path_value(
            Path::new(r"C:\tmp\it's\transforms.trf"),
            "vidstab transforms path",
        )
        .expect_err("apostrophe path must be rejected");
        assert!(err.contains("vidstab transforms path"), "{err}");
        assert!(err.contains("single quote"), "{err}");

        // Control characters (incl. CR/LF/tab/DEL) -- reject.
        for control in ['\n', '\r', '\t', '\u{1}', '\u{7f}'] {
            let path = format!("/tmp/cap{control}test/transforms.trf");
            let err =
                escape_filter_path_value(Path::new(&path), "vidstab transforms path")
                    .expect_err("control-char path must be rejected");
            assert!(err.contains("control"), "{path:?}: {err}");
        }

        // Remote-protocol shapes -- reject before a filter can open one.
        for path in [
            "https://example.com/transforms.trf",
            "file:///tmp/transforms.trf",
        ] {
            let err =
                escape_filter_path_value(Path::new(path), "vidstab transforms path")
                    .expect_err("URL path must be rejected");
            assert!(err.contains("://"), "{path:?}: {err}");
        }

        let err = escape_filter_path_value(Path::new(""), "vidstab transforms path")
            .expect_err("empty path must be rejected");
        assert!(err.contains("empty"), "{err}");
        assert!(err.contains("vidstab transforms path"), "{err}");
    }

    #[test]
    fn build_vidstabdetect_args_exact_golden_windows_drive_path() {
        let args = build_vidstabdetect_args(
            Path::new(r"C:\media\my clip.mp4"),
            Path::new(r"C:\tmp\my trf\transforms.trf"),
            &vidstab_test_settings(),
        );
        let a = str_args(&args);
        // Golden argv: file whitelist before the single `-i`, audio
        // dropped, unquoted `result=` with the drive colon escaped
        // (`C\:`), audit-mapping shakiness/accuracy at smoothness 0.5,
        // null muxer to `-` last.
        let expected: Vec<String> = [
            "-y",
            "-protocol_whitelist",
            "file",
            "-i",
            r"C:\media\my clip.mp4",
            "-an",
            "-vf",
            r"vidstabdetect=result=C\:/tmp/my trf/transforms.trf:shakiness=5:accuracy=8",
            "-f",
            "null",
            "-",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(a, expected);

        // Bare relative trf name at maximum smoothness.
        let args = build_vidstabdetect_args(
            Path::new("input.mp4"),
            Path::new("transforms.trf"),
            &VidstabSettings::new(1.0),
        );
        let a = str_args(&args);
        assert!(
            pair(
                &a,
                "-vf",
                "vidstabdetect=result=transforms.trf:shakiness=10:accuracy=15"
            ),
            "{}",
            a.join(" ")
        );
        assert_eq!(a.last().map(String::as_str), Some("-"));

        // Unrepresentable trf / empty input: the documented empty
        // sentinel (a caller must check and must not spawn it).
        assert!(build_vidstabdetect_args(
            Path::new("input.mp4"),
            Path::new("/tmp/it's/transforms.trf"),
            &vidstab_test_settings(),
        )
        .is_empty());
        assert!(build_vidstabdetect_args(
            Path::new("input.mp4"),
            Path::new("/tmp/cap\ntest/transforms.trf"),
            &vidstab_test_settings(),
        )
        .is_empty());
        assert!(build_vidstabdetect_args(
            Path::new(""),
            Path::new("transforms.trf"),
            &vidstab_test_settings(),
        )
        .is_empty());
    }

    #[test]
    fn vidstabtransform_filter_exact_goldens() {
        // Default settings, spaced Windows drive path: quoted input,
        // colon escaping inside the quotes, pinned Phase-1 params.
        assert_eq!(
            vidstabtransform_filter(
                Path::new(r"C:\tmp\my trf\transforms.trf"),
                &vidstab_test_settings(),
            ),
            r"vidstabtransform=input='C\:/tmp/my trf/transforms.trf':interpol=bicubic:smoothing=15:zoom=0:crop=black:maxshift=-1"
        );
        // Bare name at maximum smoothness.
        assert_eq!(
            vidstabtransform_filter(
                Path::new("transforms.trf"),
                &VidstabSettings::new(1.0),
            ),
            "vidstabtransform=input='transforms.trf':interpol=bicubic:smoothing=30:zoom=0:crop=black:maxshift=-1"
        );
        // Explicit transform options ride along sanitized.
        let custom = VidstabSettings {
            smoothness: 1.0,
            zoom: -1.0,
            crop_black: false,
            maxshift: 42,
        };
        assert_eq!(
            vidstabtransform_filter(Path::new("/tmp/t.trf"), &custom),
            "vidstabtransform=input='/tmp/t.trf':interpol=bicubic:smoothing=30:zoom=-1:crop=keep:maxshift=42"
        );
        // Unsanitized literal: derived/sanitized on a copy, so the
        // emitted options stay in range (smoothness 9 -> 1).
        let raw = VidstabSettings {
            smoothness: 9.0,
            zoom: 999.0,
            crop_black: true,
            maxshift: 9999,
        };
        assert_eq!(
            vidstabtransform_filter(Path::new("/tmp/t.trf"), &raw),
            "vidstabtransform=input='/tmp/t.trf':interpol=bicubic:smoothing=30:zoom=100:crop=black:maxshift=500"
        );

        // Unrepresentable trf: the documented empty-string sentinel.
        assert_eq!(
            vidstabtransform_filter(
                Path::new("/tmp/it's/transforms.trf"),
                &vidstab_test_settings(),
            ),
            ""
        );
        assert_eq!(
            vidstabtransform_filter(Path::new(""), &vidstab_test_settings()),
            ""
        );
    }

    #[test]
    fn build_vidstabtransform_args_exact_golden_mp4() {
        let args = build_vidstabtransform_args(
            Path::new("/tmp/input.mp4"),
            Path::new("/tmp/transforms.trf"),
            Path::new("/tmp/stabilized.mp4"),
            &vidstab_test_settings(),
        );
        let a = str_args(&args);
        // Golden argv: `build_ffmpeg_args` defaults (scale segment,
        // BT.709 tags, libx264/fast/yuv420p at the 5000k/192k
        // defaults), transform appended inside the single `-vf`,
        // explicit video map + optional audio map, faststart, and
        // the output last.
        let expected: Vec<String> = [
            "-y",
            "-protocol_whitelist",
            "file",
            "-i",
            "/tmp/input.mp4",
            "-vf",
            "scale=out_color_matrix=bt709:out_range=tv,vidstabtransform=input='/tmp/transforms.trf':interpol=bicubic:smoothing=15:zoom=0:crop=black:maxshift=-1",
            "-map",
            "0:v:0",
            "-map",
            "0:a?",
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
            "-b:v",
            "5000k",
            "-preset",
            "fast",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-b:a",
            "192k",
            "-movflags",
            "+faststart",
            "/tmp/stabilized.mp4",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(a, expected);
        assert_eq!(a.iter().filter(|arg| arg.as_str() == "-vf").count(), 1);
        assert_eq!(a.iter().filter(|arg| arg.as_str() == "-i").count(), 1);
    }

    #[test]
    fn build_vidstabtransform_args_mkv_and_empty_sentinels() {
        // `.mkv` output: explicit matroska muxer, no MP4 faststart.
        for output in ["/tmp/stabilized.mkv", "/tmp/stabilized.MKV"] {
            let args = build_vidstabtransform_args(
                Path::new("/tmp/input.mp4"),
                Path::new("/tmp/transforms.trf"),
                Path::new(output),
                &vidstab_test_settings(),
            );
            let a = str_args(&args);
            assert!(pair(&a, "-f", "matroska"), "{output}: {}", a.join(" "));
            assert!(!a.iter().any(|x| x == "-movflags"), "{output}: {}", a.join(" "));
            assert_eq!(a.last().map(String::as_str), Some(output));
        }

        // Empty input/output or unrepresentable trf: empty sentinel.
        assert!(build_vidstabtransform_args(
            Path::new(""),
            Path::new("/tmp/transforms.trf"),
            Path::new("/tmp/stabilized.mp4"),
            &vidstab_test_settings(),
        )
        .is_empty());
        assert!(build_vidstabtransform_args(
            Path::new("/tmp/input.mp4"),
            Path::new("/tmp/transforms.trf"),
            Path::new(""),
            &vidstab_test_settings(),
        )
        .is_empty());
        assert!(build_vidstabtransform_args(
            Path::new("/tmp/input.mp4"),
            Path::new("/tmp/cap\ntest/transforms.trf"),
            Path::new("/tmp/stabilized.mp4"),
            &vidstab_test_settings(),
        )
        .is_empty());
    }

    #[test]
    fn filters_offer_vidstab_true_only_when_both_filters_present() {
        // Present: bundled-style `ffmpeg -filters` excerpt carrying
        // both passes (flags token first, filter name second).
        let present = "Filters:\n\
                       \n\
                       TSC vidstabdetect     V->V       Extract relative transformations, pass 1 of 2 for stabilization.\n\
                       TSC vidstabtransform  V->V       Transform the frames, pass 2 of 2 for stabilization.\n\
                       ..C loudnorm          A->A       EBU R128 loudness normalization.\n";
        assert!(filters_offer_vidstab(present));
        // All-dot (`...`) flags lines count too (editor-core T1343
        // parser arm; this wrapper delegates, it does not re-parse).
        let dot_present = " ... vidstabdetect V->V Extract relative transformations.\n\
                            ... vidstabtransform V->V Transform the frames.\n";
        assert!(filters_offer_vidstab(dot_present));
        // Mixed letter-flags and dot-flags lines.
        assert!(filters_offer_vidstab(
            " TSC vidstabdetect V->V x\n ... vidstabtransform V->V y"
        ));

        // Only one pass listed: the two-pass feature cannot run.
        assert!(!filters_offer_vidstab(
            " TSC vidstabdetect V->V Extract relative transformations."
        ));
        assert!(!filters_offer_vidstab(
            " TSC vidstabtransform V->V Transform the frames."
        ));
        // Description-only mention must not false-positive.
        assert!(!filters_offer_vidstab(
            " TSC deshake V->V Stabilize shaky video (vidstabdetect vidstabtransform inside)."
        ));
        // Exact matching: case variants differ.
        assert!(!filters_offer_vidstab(
            " TSC Vidstabdetect V->V x\n TSC Vidstabtransform V->V y"
        ));
        assert!(!filters_offer_vidstab(
            " TSC vidstabdetectx V->V x\n TSC vidstabtransform V->V y"
        ));
        // Empty / garbage / header-only output.
        for output in ["", "Filters:\n", "garbage output\nno filters here"] {
            assert!(!filters_offer_vidstab(output), "{output:?}");
        }
    }

    // --- stage 'stabilize' runners (MIGRATION 3.5.5) -----------------
    //
    // Deterministic error paths only (like the stage tests below): a
    // missing ffmpeg fails named before anything spawns, so no real
    // ffmpeg is ever executed here.

    #[test]
    fn run_vidstab_detect_stage_missing_ffmpeg_is_stabilize_named() {
        let ffmpeg = native_stages_missing_ffmpeg_path();
        let _ = std::fs::remove_file(&ffmpeg);
        // Exists-check first: the not-found error wins even over
        // unusable (empty) paths the builder would reject.
        let err = run_vidstab_detect_stage(
            &ffmpeg,
            Path::new("input.mp4"),
            Path::new("transforms.trf"),
            &vidstab_test_settings(),
        )
        .expect_err("missing ffmpeg must be rejected");
        assert_eq!(
            err,
            format!("stage 'stabilize': ffmpeg not found: {}", ffmpeg.display())
        );

        let err = run_vidstab_detect_stage(
            &ffmpeg,
            Path::new(""),
            Path::new(""),
            &vidstab_test_settings(),
        )
        .expect_err("missing ffmpeg must win over empty paths");
        assert!(
            err.starts_with("stage 'stabilize': ffmpeg not found:"),
            "{err}"
        );
    }

    #[test]
    fn run_vidstab_transform_stage_missing_ffmpeg_is_stabilize_named() {
        let ffmpeg = native_stages_missing_ffmpeg_path();
        let _ = std::fs::remove_file(&ffmpeg);
        let err = run_vidstab_transform_stage(
            &ffmpeg,
            Path::new("input.mp4"),
            Path::new("transforms.trf"),
            Path::new("stabilized.mp4"),
            &vidstab_test_settings(),
        )
        .expect_err("missing ffmpeg must be rejected");
        assert_eq!(
            err,
            format!("stage 'stabilize': ffmpeg not found: {}", ffmpeg.display())
        );
        // Exists-check also wins over the builder's empty sentinel.
        let err = run_vidstab_transform_stage(
            &ffmpeg,
            Path::new(""),
            Path::new("transforms.trf"),
            Path::new(""),
            &vidstab_test_settings(),
        )
        .expect_err("missing ffmpeg must win over empty paths");
        assert!(
            err.starts_with("stage 'stabilize': ffmpeg not found:"),
            "{err}"
        );
    }

    #[test]
    fn run_stabilization_prepare_stage_no_stabilized_clips_is_noop_clone() {
        // Nothing effected: no probe and no spawn, so even a
        // missing ffmpeg is `Ok` with the specs unchanged (the
        // unstabilized exports keep their exact prior behaviour).
        let ffmpeg = native_stages_missing_ffmpeg_path();
        let _ = std::fs::remove_file(&ffmpeg);
        let temp = TempExportDir::create("stabilize-noop").expect("temp dir");
        let clips = vec![
            concat_clip("a.mp4", 0.0, 2.0, 0.0, 1920, 1080),
            concat_clip("b.mp4", 1.0, 3.0, 2.0, 1280, 720),
        ];
        let prepared =
            run_stabilization_prepare_stage(&ffmpeg, &clips, &temp).expect("no-op prepare");
        assert_eq!(prepared, clips);
        assert!(
            !temp.stabilization_trf_path(0).exists(),
            "no detect pass may run"
        );
        assert!(
            !temp.stabilized_clip_path(0).exists(),
            "no transform pass may run"
        );
    }

    #[test]
    fn run_stabilization_prepare_stage_stabilized_clip_probe_gate_named() {
        // A stabilized clip against a missing ffmpeg: the probe
        // cannot list the vidstab filters, so the stage fails with
        // the unavailable error (never a silent unstabilized
        // export) and no pass runs.
        let ffmpeg = native_stages_missing_ffmpeg_path();
        let _ = std::fs::remove_file(&ffmpeg);
        let temp = TempExportDir::create("stabilize-gate").expect("temp dir");
        let mut clip = concat_clip("a.mp4", 0.0, 2.0, 0.0, 1920, 1080);
        clip.stabilization = Some(VidstabSettings::new(0.5));
        let [clip] = [clip];
        let err = run_stabilization_prepare_stage(&ffmpeg, &[clip], &temp)
            .expect_err("missing vidstab filters must fail the stage");
        assert_eq!(
            err,
            "stage 'stabilize': stabilization unavailable (ffmpeg has no \
             'vidstabdetect'/'vidstabtransform' filter)"
        );
        assert!(!temp.stabilization_trf_path(0).exists());
    }

    #[test]
    fn run_stabilization_prepare_stage_observed_cancel_before_start() {
        // A pre-set cancel flag yields the bare cancel string
        // before the probe (which would otherwise fail named
        // against the missing ffmpeg), exactly like the loudness
        // observed precedent.
        let ffmpeg = native_stages_missing_ffmpeg_path();
        let _ = std::fs::remove_file(&ffmpeg);
        let temp = TempExportDir::create("stabilize-cancel").expect("temp dir");
        let mut clip = concat_clip("a.mp4", 0.0, 2.0, 0.0, 1920, 1080);
        clip.stabilization = Some(VidstabSettings::new(0.5));
        let observer = StageObserver::new(
            Arc::new(|_fraction: f32| {}),
            Arc::new(AtomicBool::new(true)),
        );
        let err = run_stabilization_prepare_stage_observed(&ffmpeg, &[clip], &temp, &observer)
            .expect_err("pre-set cancel must fail before any probe/spawn");
        assert_eq!(err, STAGE_CANCELLED_ERROR);
        assert!(!temp.stabilized_clip_path(0).exists());
    }

    // --- stage 'sei': CEA-608 SEI embed (T2330 M2+M3) ------------------
    // Unit-level: the web integration test encodes real lavfi MP4s
    // with ffmpeg (out of this crate's unit reach), so the native
    // golden case hand-builds a minimal valid MP4 box tree below and
    // verifies the embed by re-parsing the output with the same
    // (internal) table parser; error paths use tiny byte fixtures.

    #[test]
    fn sei_presentation_mapping_stts_ctts_elst_cases() {
        // stts: three samples of delta 100 at timescale 3000 (30 fps).
        let decode_times = sei_decode_times(&[(3, 100)], 3);
        assert_eq!(decode_times, vec![0, 100, 200]);
        // stts counts clamp to the sample count (web `Math.min`).
        assert_eq!(sei_decode_times(&[(10, 100)], 2), vec![0, 100]);
        // ctts version-0 (unsigned) offsets, zero-filled past entries.
        let composition = sei_composition_offsets(&[(1, 200), (2, 0)], 3);
        assert_eq!(composition, vec![200, 0, 0]);
        // Sample 0 presents two frames late (B-frame reorder): its
        // caption pair must land on frame 2, not its decode frame 0.
        let presentation =
            sei_presentation_seconds(&decode_times, &composition, 3000, 0.0, 0.0);
        assert_eq!(sei_frame_indexes(&presentation, 30.0), vec![2, 1, 2]);
        // Signed (version-1) negative composition offset.
        let negative = sei_composition_offsets(&[(1, -100), (2, 0)], 3);
        let presentation =
            sei_presentation_seconds(&decode_times, &negative, 3000, 0.0, 0.0);
        assert_eq!(sei_frame_indexes(&presentation, 30.0), vec![-1, 1, 2]);
        // Edit list: media start 0.4s subtracted, leading empty-edit
        // delay 0.1s added (the elst walk in the parser resolves
        // these two numbers from the entries; here the arithmetic).
        let presentation =
            sei_presentation_seconds(&decode_times, &[0, 0, 0], 3000, 0.4, 0.1);
        assert_eq!(sei_frame_indexes(&presentation, 30.0), vec![-9, -8, -7]);
        // A NaN presentation (zero timescale over zero decode time)
        // must miss every schedule key, never alias frame 0.
        assert_eq!(sei_frame_indexes(&[f64::NAN], 30.0), vec![i64::MIN]);
    }

    #[test]
    fn sei_avc_length_size_mirrors_web() {
        assert_eq!(sei_avc_length_size(&[1, 100, 0, 30, 0xff, 0xe1]), 4);
        assert_eq!(sei_avc_length_size(&[1, 100, 0, 30, 0xfd, 0xe1]), 2);
        assert_eq!(sei_avc_length_size(&[]), 4);
        assert_eq!(sei_avc_length_size(&[0, 100, 0, 30, 0xff, 0xe1]), 4);
    }

    #[test]
    fn temp_export_dir_captioned_partial_path_names_captioned_partial() {
        let temp = TempExportDir::create("sei-path").expect("temp dir");
        assert_eq!(
            temp.captioned_partial_path(),
            temp.path().join("captioned.partial")
        );
        assert!(!temp.captioned_partial_path().exists());
    }

    fn temp_out_path(label: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "openreel-t2330-out-{label}-{}.mp4",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        path
    }

    fn sei_fx_box(box_type: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(payload.len() + 8);
        out.extend_from_slice(&((payload.len() + 8) as u32).to_be_bytes());
        out.extend_from_slice(box_type);
        out.extend_from_slice(payload);
        out
    }

    fn sei_fx_u32s(values: &[u32]) -> Vec<u8> {
        let mut out = Vec::with_capacity(values.len() * 4);
        for value in values {
            out.extend_from_slice(&value.to_be_bytes());
        }
        out
    }

    fn sei_fx_sample(slice_type: u8, slice_len: u32) -> Vec<u8> {
        // AVCC sample: one SPS NAL (type 7, 3 bytes) then one VCL NAL.
        let mut out = sei_fx_u32s(&[3]);
        out.extend_from_slice(&[0x67, 0x55, 0x55]);
        out.extend_from_slice(&slice_len.to_be_bytes());
        out.push(slice_type);
        out.extend(std::iter::repeat(0x55u8).take((slice_len - 1) as usize));
        out
    }

    /// Minimal valid MP4 (ftyp + moov + mdat): one video track, two
    /// samples in two chunks, stts delta 1 at timescale 30 (frames
    /// 0 and 1), no ctts/elst. Sample sizes 16 and 15 bytes.
    fn sei_fx_mp4() -> Vec<u8> {
        let sample0 = sei_fx_sample(0x65, 5);
        let sample1 = sei_fx_sample(0x41, 4);
        let build = |chunk_offsets: [u32; 2]| -> Vec<u8> {
            let avc_c = sei_fx_box(b"avcC", &[1, 100, 0, 30, 0xff, 0xe1, 0, 0]);
            let mut avc1_payload = vec![0u8; 78];
            avc1_payload.extend_from_slice(&avc_c);
            let avc1 = sei_fx_box(b"avc1", &avc1_payload);
            let mut stsd_payload = sei_fx_u32s(&[0, 1]);
            stsd_payload.extend_from_slice(&avc1);
            let stsd = sei_fx_box(b"stsd", &stsd_payload);
            let stts = sei_fx_box(b"stts", &sei_fx_u32s(&[0, 1, 2, 1]));
            let stsc = sei_fx_box(b"stsc", &sei_fx_u32s(&[0, 1, 1, 1, 1]));
            let stsz = sei_fx_box(
                b"stsz",
                &sei_fx_u32s(&[
                    0,
                    0,
                    2,
                    sample0.len() as u32,
                    sample1.len() as u32,
                ]),
            );
            let stco = sei_fx_box(
                b"stco",
                &sei_fx_u32s(&[0, 2, chunk_offsets[0], chunk_offsets[1]]),
            );
            let mut stbl_payload = Vec::new();
            for child in [&stsd, &stts, &stsc, &stsz, &stco] {
                stbl_payload.extend_from_slice(child);
            }
            let stbl = sei_fx_box(b"stbl", &stbl_payload);
            let minf = sei_fx_box(b"minf", &stbl);
            let mdhd = sei_fx_box(b"mdhd", &sei_fx_u32s(&[0, 0, 0, 30, 2]));
            let mut hdlr_payload = sei_fx_u32s(&[0, 0]);
            hdlr_payload.extend_from_slice(b"vide");
            hdlr_payload.extend_from_slice(&sei_fx_u32s(&[0, 0, 0]));
            let hdlr = sei_fx_box(b"hdlr", &hdlr_payload);
            let mut mdia_payload = Vec::new();
            for child in [&mdhd, &hdlr, &minf] {
                mdia_payload.extend_from_slice(child);
            }
            let mdia = sei_fx_box(b"mdia", &mdia_payload);
            let trak = sei_fx_box(b"trak", &mdia);
            let mvhd = sei_fx_box(b"mvhd", &sei_fx_u32s(&[0, 0, 0, 30, 2]));
            let mut moov_payload = Vec::new();
            moov_payload.extend_from_slice(&mvhd);
            moov_payload.extend_from_slice(&trak);
            let moov = sei_fx_box(b"moov", &moov_payload);
            let ftyp = sei_fx_box(b"ftyp", b"isom\0\0\0\0isomisom");
            let mut mdat_payload = sample0.clone();
            mdat_payload.extend_from_slice(&sample1);
            let mdat = sei_fx_box(b"mdat", &mdat_payload);
            let mut file = ftyp;
            file.extend_from_slice(&moov);
            file.extend_from_slice(&mdat);
            file
        };
        // stco values are fixed-width, so the probe build's layout is
        // the real layout; read the mdat payload start off it.
        let probe = build([0, 0]);
        let mdat = sei_read_boxes(&probe, 0, probe.len())
            .expect("probe boxes parse")
            .into_iter()
            .find(|b| &b.box_type == b"mdat")
            .expect("probe has mdat");
        let payload_start = (mdat.start + mdat.header_size) as u32;
        build([
            payload_start,
            payload_start + sample0.len() as u32,
        ])
    }

    fn sei_fx_video_tables(file: &[u8]) -> SeiTrackTables {
        let moov_box = sei_read_boxes(file, 0, file.len())
            .expect("boxes parse")
            .into_iter()
            .find(|b| &b.box_type == b"moov")
            .expect("moov present");
        let moov = &file[moov_box.start..moov_box.end];
        let root = SeiMp4Box {
            box_type: *b"moov",
            start: 0,
            header_size: moov_box.header_size,
            end: moov.len(),
        };
        let trak = sei_child(moov, &root, b"trak")
            .expect("moov children parse")
            .expect("trak present");
        sei_parse_track(moov, &trak, 30).expect("track parses")
    }

    fn sei_fx_schedule(frames: &[(u64, crate::captions::Cc608Pair)]) -> BTreeMap<u64, crate::captions::Cc608Pair> {
        frames.iter().copied().collect()
    }

    #[test]
    fn embed_sei_into_mp4_file_golden_synthetic_two_chunks() {
        let temp = TempExportDir::create("sei-golden").expect("temp dir");
        let input_bytes = sei_fx_mp4();
        let input = temp.path().join("in.mp4");
        std::fs::write(&input, &input_bytes).expect("write fixture");
        let before = sei_fx_video_tables(&input_bytes);
        assert_eq!(before.sample_count, 2);
        assert_eq!(before.presentation_sec, vec![0.0, 1.0 / 30.0]);

        let schedule = sei_fx_schedule(&[(0, (0x94, 0x2c)), (1, (0xc8, 0xc5))]);
        let output = temp.path().join("out.mp4");
        let report = embed_sei_into_mp4_file(&input, &output, &schedule, 30.0)
            .expect("embed succeeds");
        assert_eq!(report.matched_frames, 2);
        assert_eq!(report.inserted_frames, 2);
        assert_eq!(report.video_frames, 2);
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);

        let growth0 = 4 + crate::captions::build_cea608_sei_nal(&[(0x94, 0x2c)]).len();
        let growth1 = 4 + crate::captions::build_cea608_sei_nal(&[(0xc8, 0xc5)]).len();
        let out_bytes = std::fs::read(&output).expect("output readable");
        assert_eq!(out_bytes.len(), input_bytes.len() + growth0 + growth1);

        let after = sei_fx_video_tables(&out_bytes);
        assert_eq!(after.sample_sizes[0], before.sample_sizes[0] + growth0 as u32);
        assert_eq!(after.sample_sizes[1], before.sample_sizes[1] + growth1 as u32);
        // Chunk 0 is untouched; chunk 1 shifts by sample 0's growth.
        assert_eq!(after.chunk_offsets[0], before.chunk_offsets[0]);
        assert_eq!(after.chunk_offsets[1], before.chunk_offsets[1] + growth0);
        assert_eq!(after.sample_offsets[1], before.sample_offsets[1] + growth0);
        // Each output sample is SPS, SEI (0x06), slice.
        for &(offset, size) in &[
            (after.sample_offsets[0], after.sample_sizes[0]),
            (after.sample_offsets[1], after.sample_sizes[1]),
        ] {
            let sample = &out_bytes[offset..offset + size as usize];
            let first_len =
                u32::from_be_bytes(sample[0..4].try_into().expect("len prefix")) as usize;
            // SPS length prefix + SPS payload + SEI length prefix,
            // then the SEI NAL header byte (0x06).
            assert_eq!(sample[4 + first_len + 4], 0x06, "second NAL must be the SEI");
        }
        // The input file is untouched, and re-embedding the output
        // inserts nothing (both samples already carry A/53 SEI), so
        // the zero-inserted error fires.
        assert_eq!(std::fs::read(&input).expect("input readable"), input_bytes);
        let err = embed_sei_into_mp4_file(
            &output,
            &temp.path().join("out2.mp4"),
            &schedule,
            30.0,
        )
        .expect_err("already-captioned samples must not re-insert");
        assert_eq!(
            err,
            "stage 'sei': No video frame matched a caption byte pair; \
             the captions start after the end of the video."
        );
    }

    #[test]
    fn embed_sei_into_mp4_file_warns_for_pairs_outside_video() {
        let temp = TempExportDir::create("sei-warn").expect("temp dir");
        let input = temp.path().join("in.mp4");
        std::fs::write(&input, sei_fx_mp4()).expect("write fixture");
        let schedule = sei_fx_schedule(&[(0, (0x94, 0x2c)), (99, (0x94, 0x2c))]);
        let report = embed_sei_into_mp4_file(
            &input,
            &temp.path().join("out.mp4"),
            &schedule,
            30.0,
        )
        .expect("one pair inside the video embeds");
        assert_eq!(report.matched_frames, 1);
        assert_eq!(report.inserted_frames, 1);
        assert_eq!(
            report.warnings,
            vec!["1 caption byte pair(s) fall outside the video and were not embedded."]
        );
    }

    #[test]
    fn embed_sei_into_mp4_file_error_paths_are_stage_named_once() {
        let temp = TempExportDir::create("sei-errors").expect("temp dir");
        let schedule = sei_fx_schedule(&[(0, (0x94, 0x2c))]);

        // fps 25: resolved-rate validation fires before the file is read.
        let err = embed_sei_into_mp4_file(
            &temp.path().join("missing.mp4"),
            &temp.path().join("out.mp4"),
            &schedule,
            25.0,
        )
        .expect_err("25 fps must be refused");
        assert_eq!(
            err,
            "stage 'sei': CEA-608 in the video stream supports 29.97 and 30 fps \
             (SCC timing); this project is 25 fps."
        );
        assert_eq!(err.matches("stage 'sei':").count(), 1, "{err}");

        // Empty schedule (the stage gate owns this no-op in the
        // orchestrators; the embed fn itself mirrors web's error).
        let err = embed_sei_into_mp4_file(
            &temp.path().join("missing.mp4"),
            &temp.path().join("out.mp4"),
            &BTreeMap::new(),
            30.0,
        )
        .expect_err("empty schedule must be refused");
        assert_eq!(
            err,
            "stage 'sei': The caption track has no CEA-608 data to embed."
        );

        // Missing input file.
        let missing = temp.path().join("missing.mp4");
        let err = embed_sei_into_mp4_file(
            &missing,
            &temp.path().join("out.mp4"),
            &schedule,
            30.0,
        )
        .expect_err("missing input must be refused");
        assert!(err.starts_with("stage 'sei': failed to read input MP4 '"), "{err}");
        assert!(err.contains("missing.mp4"), "{err}");
        assert_eq!(err.matches("stage 'sei':").count(), 1, "{err}");

        // Corrupt box size (7 < 8-byte header).
        let corrupt = temp.path().join("corrupt.mp4");
        std::fs::write(&corrupt, [0, 0, 0, 7, b'f', b'r', b'e', b'e', 0, 0, 0, 0])
            .expect("write corrupt fixture");
        let err = embed_sei_into_mp4_file(
            &corrupt,
            &temp.path().join("out.mp4"),
            &schedule,
            30.0,
        )
        .expect_err("corrupt box size must be refused");
        assert_eq!(err, "stage 'sei': The MP4 file has an invalid box size.");

        // Well-formed boxes but no moov/mdat.
        let not_mp4 = temp.path().join("not-mp4.mp4");
        std::fs::write(&not_mp4, sei_fx_box(b"free", &[0, 0, 0, 0]))
            .expect("write fixture");
        let err = embed_sei_into_mp4_file(
            &not_mp4,
            &temp.path().join("out.mp4"),
            &schedule,
            30.0,
        )
        .expect_err("missing moov/mdat must be refused");
        assert_eq!(
            err,
            "stage 'sei': This is not an MP4 / MOV file with a movie header and media data."
        );

        // Fragmented (moof present) is refused before moov parsing.
        let fragmented = temp.path().join("fragmented.mp4");
        let mut frag = sei_fx_box(b"moof", &[]);
        frag.extend_from_slice(&sei_fx_box(b"mdat", &[0x55]));
        std::fs::write(&fragmented, frag).expect("write fixture");
        let err = embed_sei_into_mp4_file(
            &fragmented,
            &temp.path().join("out.mp4"),
            &schedule,
            30.0,
        )
        .expect_err("fragmented MP4 must be refused");
        assert_eq!(
            err,
            "stage 'sei': Fragmented MP4 files are not supported; export a regular MP4 or MOV."
        );
    }

    #[test]
    fn run_native_export_with_options_sei_embed_gates_at_extract() {
        // sei_embed on + 25 fps: the schedule builder's rate error is
        // named stage 'extract' before any spawn (missing ffmpeg
        // would otherwise fail at 'mixdown' first).
        let ffmpeg = native_stages_missing_ffmpeg_path();
        let _ = std::fs::remove_file(&ffmpeg);
        let project = export_spec_fx_parse(export_spec_fx_base());
        let mut settings25 = settings();
        settings25.sei_embed = true;
        settings25.fps = 25.0;
        let output = temp_out_path("sei-fps25");
        let err = run_native_export_with_options(
            &ffmpeg,
            &project,
            &export_spec_fx_paths,
            &settings25,
            &output,
            None,
            false,
        )
        .expect_err("25 fps sei_embed must fail at extract");
        assert_eq!(
            err,
            "stage 'extract': CEA-608 in the video stream supports 29.97 and 30 \
             fps (SCC timing); this project is 25 fps."
        );
        assert!(!output.exists(), "a failed export must not create output");

        // sei_embed on + supported fps + no subtitles: nothing to
        // embed is an extract error, never a silent uncaptioned ship.
        let mut settings = settings();
        settings.sei_embed = true;
        let err = run_native_export_with_options(
            &ffmpeg,
            &project,
            &export_spec_fx_paths,
            &settings,
            &output,
            None,
            false,
        )
        .expect_err("sei_embed with no captions must fail at extract");
        assert_eq!(
            err,
            "stage 'extract': The caption track has no CEA-608 data to embed."
        );
        assert_eq!(err.matches("stage 'extract':").count(), 1, "{err}");
    }

    #[test]
    fn run_native_export_stages_sei_empty_schedule_never_reaches_embed() {
        // The stage gate owns the empty-schedule no-op: with a
        // missing ffmpeg the failure surfaces at 'video' (the first
        // spawning stage) exactly as without a schedule -- never as
        // a stage 'sei' error from the embed fn.
        let ffmpeg = native_stages_missing_ffmpeg_path();
        let _ = std::fs::remove_file(&ffmpeg);
        let temp = TempExportDir::create("sei-gate").expect("temp dir");
        let specs = [concat_clip("a.mp4", 0.0, 2.0, 0.0, 1920, 1080)];
        for sei_schedule in [
            None,
            Some(BTreeMap::new()),
            Some(sei_fx_schedule(&[(0, (0x94, 0x2c))])),
        ] {
            let stages = NativeExportStages {
                sei_schedule,
                ..NativeExportStages::default()
            };
            let err = run_native_export_stages(
                &ffmpeg,
                &specs,
                &[],
                &settings(),
                &temp.path().join("delivered.mp4"),
                &temp,
                &stages,
            )
            .expect_err("missing ffmpeg must be rejected at the video stage");
            assert_eq!(
                err,
                format!("stage 'video': ffmpeg not found: {}", ffmpeg.display())
            );
        }
        assert!(!temp.captioned_partial_path().exists());
    }

    #[test]
    fn ffmpeg_progress_parser_extracts_time_and_percent() {
        // Stats line carrying every field at once (duration 10s).
        let p = parse_ffmpeg_progress_line(
            "frame=  182 fps= 29 q=28.0 size=     512KiB time=00:00:05.00 bitrate= 695.4kbits/s speed=1.02x",
            10.0,
        )
        .expect("stats line parses");
        assert_eq!(p.frame, Some(182));
        assert_eq!(p.fps, Some(29.0));
        assert_eq!(p.processed_sec, Some(5.0));
        assert_eq!(p.percent_opt, Some(0.5));

        // `-progress` block spelling: `out_time=` for the media time.
        let p = parse_ffmpeg_progress_line("out_time=00:00:02.500000", 10.0)
            .expect("out_time line parses");
        assert_eq!(p.processed_sec, Some(2.5));
        assert_eq!(p.percent_opt, Some(0.25));
        assert_eq!(p.frame, None);

        // Hours beyond 24 and long fractions keep working.
        let p = parse_ffmpeg_progress_line("time=25:00:00.000000", 180_000.0)
            .expect("25h line parses");
        assert_eq!(p.processed_sec, Some(90_000.0));
        assert_eq!(p.percent_opt, Some(0.5));

        // Time past the supplied duration clamps instead of overflowing.
        let p = parse_ffmpeg_progress_line("time=00:00:30.00", 10.0).expect("overrun parses");
        assert_eq!(p.percent_opt, Some(1.0));

        // ffmpeg's early negative timestamps clamp to zero.
        let p = parse_ffmpeg_progress_line("time=-00:00:00.04", 10.0)
            .expect("negative time parses");
        assert_eq!(p.processed_sec, Some(0.0));
        assert_eq!(p.percent_opt, Some(0.0));

        // No (usable) duration: processed time still parses, percent unset.
        for duration in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            let p = parse_ffmpeg_progress_line("time=00:00:01.50", duration)
                .expect("time parses without duration");
            assert_eq!(p.processed_sec, Some(1.5), "duration={duration}");
            assert_eq!(p.percent_opt, None, "duration={duration}");
        }
    }

    #[test]
    fn ffmpeg_progress_parser_takes_last_cr_segment_and_frame_only_lines() {
        // `\r` redraws: only the last update counts.
        let p = parse_ffmpeg_progress_line(
            "frame=1 time=00:00:01.00\rframe=2 time=00:00:02.00",
            10.0,
        )
        .expect("cr-separated updates parse");
        assert_eq!(p.frame, Some(2));
        assert_eq!(p.processed_sec, Some(2.0));
        assert_eq!(p.raw_line, "frame=2 time=00:00:02.00");

        // Trailing `\r\n` (segment terminators) does not hide the update.
        let p = parse_ffmpeg_progress_line("frame=9 fps=30 time=00:00:03.00\r\n", 10.0)
            .expect("crlf line parses");
        assert_eq!(p.frame, Some(9));
        assert_eq!(p.processed_sec, Some(3.0));

        // `-progress` blocks are one key per line: a frame-only line is
        // still progress, just without a media time yet.
        let p = parse_ffmpeg_progress_line("frame=42", 10.0).expect("frame-only line parses");
        assert_eq!(p.frame, Some(42));
        assert_eq!(p.processed_sec, None);
        assert_eq!(p.percent_opt, None);

        // The legacy parser fills `time=` too, but never a percent.
        let p = parse_progress_line("frame=7 time=00:00:07.25");
        assert_eq!(p.processed_sec, Some(7.25));
        assert_eq!(p.percent_opt, None);
    }

    #[test]
    fn ffmpeg_progress_parser_rejects_malformed_lines() {
        for line in [
            "",
            "   ",
            "hello world",
            "Input #0, image2, from 'frame-%06d.png':",
            "progress=end",
            "time=abc",
            "time=",
            "time=00:00",
            "time=00:99:00",
            "time=00:00:99.0",
            "out_time_ms=6030000",
            "out_time_us=6030000000",
            "stream_0_0_q=42",
        ] {
            assert_eq!(
                parse_ffmpeg_progress_line(line, 10.0),
                None,
                "line={line:?}"
            );
        }
        assert_eq!(parse_ffmpeg_time_token("00:00:06.03"), Some(6.03));
        assert_eq!(parse_ffmpeg_time_token("1:02:03"), Some(3723.0));
        assert_eq!(parse_ffmpeg_time_token("00:00:06:03"), None);
        assert_eq!(parse_ffmpeg_time_token("abc"), None);
    }

    #[test]
    fn assembled_command_carries_program_and_args_without_spawning() {
        let args: Vec<OsString> = ["-y", "out file.mp4"]
            .iter()
            .map(OsString::from)
            .collect();
        let command = assembled_command(OsStr::new("ffmpeg"), &args);
        assert_eq!(command.get_program(), OsStr::new("ffmpeg"));
        let got: Vec<String> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(got, vec!["-y".to_string(), "out file.mp4".to_string()]);
    }

    #[test]
    fn check_output_file_rejects_missing_and_empty_and_accepts_nonempty() {
        let dir = std::env::temp_dir();
        let missing = dir.join("openreel-t687-definitely-missing-output.mp4");
        let _ = std::fs::remove_file(&missing);
        let err = check_output_file(&missing).expect_err("missing output must fail");
        assert!(err.contains("missing"), "{err}");

        let empty = dir.join(format!(
            "openreel-t687-empty-output-{}.mp4",
            std::process::id()
        ));
        std::fs::write(&empty, b"").expect("write empty fixture");
        let err = check_output_file(&empty).expect_err("empty output must fail");
        assert!(err.contains("empty"), "{err}");
        std::fs::write(&empty, b"video-bytes").expect("write nonempty fixture");
        assert!(check_output_file(&empty).is_ok());
        let _ = std::fs::remove_file(&empty);
    }

    #[test]
    fn resolution_preset_list_matches_specification_in_order() {
        let expected = [
            ("720p", 1280, 720),
            ("1080p", 1920, 1080),
            ("1440p", 2560, 1440),
            ("4K", 3840, 2160),
            ("Vertical", 1080, 1920),
            ("Square", 1080, 1080),
        ];
        assert_eq!(EXPORT_RESOLUTION_PRESETS.len(), expected.len());
        for (preset, (name, width, height)) in
            EXPORT_RESOLUTION_PRESETS.iter().zip(expected.iter())
        {
            assert_eq!(preset.name, *name);
            assert_eq!((preset.width, preset.height), (*width, *height), "{name}");
        }
    }

    #[test]
    fn preset_by_name_trims_and_matches_case_insensitively() {
        let cases = [
            ("720p", "720p", 1280, 720),
            (" 720P ", "720p", 1280, 720),
            ("1080p", "1080p", 1920, 1080),
            ("\t1080P\n", "1080p", 1920, 1080),
            ("1440p", "1440p", 2560, 1440),
            ("1440P", "1440p", 2560, 1440),
            ("4K", "4K", 3840, 2160),
            ("4k", "4K", 3840, 2160),
            (" 4k ", "4K", 3840, 2160),
            ("Vertical", "Vertical", 1080, 1920),
            ("vertical", "Vertical", 1080, 1920),
            (" VERTICAL ", "Vertical", 1080, 1920),
            ("Square", "Square", 1080, 1080),
            (" square ", "Square", 1080, 1080),
            ("SQUARE", "Square", 1080, 1080),
        ];
        for (input, name, width, height) in cases {
            let preset = preset_by_name(input)
                .unwrap_or_else(|| panic!("preset_by_name({input:?}) must match"));
            assert_eq!(preset.name, name, "input={input:?}");
            assert_eq!((preset.width, preset.height), (width, height), "input={input:?}");
        }

        // Exact name (after trim/case) only: blanks, partials, decorated
        // and unknown names match nothing.
        for input in ["", "   ", "720", "1080", "4K UHD", "ultra", "720p50"] {
            assert_eq!(preset_by_name(input), None, "input={input:?}");
        }
    }

    #[test]
    fn apply_resolution_preset_sets_only_width_and_height() {
        for preset in EXPORT_RESOLUTION_PRESETS {
            let mut s = settings();
            // Distinguishable non-default values so preservation of every
            // non-dimension field is observable, not just defaults.
            s.output_path = PathBuf::from("keep-me.mp4");
            s.fps = 29.97;
            s.video_bitrate_kbps = 1234;
            s.audio_bitrate_kbps = 96;
            let before = s.clone();

            apply_resolution_preset(&mut s, preset);

            assert_eq!(s.width, preset.width, "{}", preset.name);
            assert_eq!(s.height, preset.height, "{}", preset.name);
            assert_eq!(s.output_path, before.output_path, "{}", preset.name);
            assert_eq!(s.fps, before.fps, "{}", preset.name);
            assert_eq!(
                s.video_bitrate_kbps, before.video_bitrate_kbps,
                "{}",
                preset.name
            );
            assert_eq!(
                s.audio_bitrate_kbps, before.audio_bitrate_kbps,
                "{}",
                preset.name
            );
            assert_eq!(s.format, before.format, "{}", preset.name);
        }

        // Lookup + apply compose: a looked-up name drives the dimensions.
        let mut s = settings();
        let square = preset_by_name("square").expect("square preset");
        apply_resolution_preset(&mut s, square);
        assert_eq!((s.width, s.height), (1080, 1080));
    }

    #[test]
    fn all_resolution_presets_pass_dimension_validation() {
        // There is no standalone pub validation fn: the positive/even
        // dimension rule lives in `build_ffmpeg_args`, so exercise it as
        // the validation entry point and check `-s WxH` reaches the argv.
        for preset in EXPORT_RESOLUTION_PRESETS {
            assert!(preset.width > 0 && preset.width % 2 == 0, "{}", preset.name);
            assert!(preset.height > 0 && preset.height % 2 == 0, "{}", preset.name);

            let mut s = settings();
            apply_resolution_preset(&mut s, preset);
            let args = build_ffmpeg_args(&s, &VideoInputSpec::Pipe, None)
                .unwrap_or_else(|e| panic!("preset {} must pass validation: {e}", preset.name));
            let a = str_args(&args);
            assert!(
                pair(&a, "-s", &format!("{}x{}", preset.width, preset.height)),
                "{}: {}",
                preset.name,
                a.join(" ")
            );
        }
    }

    #[test]
    fn nearest_preset_is_exact_match_only() {
        for preset in EXPORT_RESOLUTION_PRESETS {
            let got = nearest_preset(preset.width, preset.height)
                .unwrap_or_else(|| panic!("{} dims must match exactly", preset.name));
            assert_eq!(got.name, preset.name);
            assert!(std::ptr::eq(got, preset), "{}", preset.name);
        }

        // One pixel off, transposed, zero and non-preset sizes get no
        // "nearest" fallback.
        for (width, height) in [
            (0, 0),
            (1280, 1080),
            (1920, 1079),
            (1919, 1080),
            (720, 1280),
            (3840, 1080),
            (1080, 719),
            (2560, 1441),
        ] {
            assert_eq!(nearest_preset(width, height), None, "{width}x{height}");
        }
    }

    #[test]
    fn settings_from_resolution_label_known_labels_keep_default_fields() {
        // Every built-in preset name maps to its dimensions over
        // ExportSettings::default(); all other fields stay at the defaults.
        for preset in EXPORT_RESOLUTION_PRESETS {
            let got = settings_from_resolution_label(preset.name)
                .unwrap_or_else(|| panic!("{} must be a known label", preset.name));
            let mut expected = ExportSettings::default();
            apply_resolution_preset(&mut expected, preset);
            assert_eq!(got, expected, "{}", preset.name);
            assert_eq!(
                (got.width, got.height),
                (preset.width, preset.height),
                "{}",
                preset.name
            );
        }

        // Pin the defaults explicitly for one case (not just relative to
        // ExportSettings::default()).
        let expected = ExportSettings {
            width: 1280,
            height: 720,
            ..ExportSettings::default()
        };
        assert_eq!(settings_from_resolution_label("720p"), Some(expected));

        // Trimmed / ASCII case-insensitive matching, like preset_by_name.
        for (input, width, height) in [
            (" 720P ", 1280, 720),
            ("1080p", 1920, 1080),
            ("\t1440P\n", 2560, 1440),
            ("4k", 3840, 2160),
            (" vertical ", 1080, 1920),
            ("SQUARE", 1080, 1080),
        ] {
            let got = settings_from_resolution_label(input)
                .unwrap_or_else(|| panic!("{input:?} must match"));
            assert_eq!((got.width, got.height), (width, height), "input={input:?}");
            assert_eq!(got.output_path, PathBuf::from("output.mp4"), "input={input:?}");
            assert_eq!(got.fps, 30.0, "input={input:?}");
            assert_eq!(got.video_bitrate_kbps, 5000, "input={input:?}");
            assert_eq!(got.audio_bitrate_kbps, 192, "input={input:?}");
            assert_eq!(got.format, ExportFormat::Mp4, "input={input:?}");
        }
    }

    #[test]
    fn settings_from_resolution_label_unknown_labels_return_none() {
        // Blank, partial, decorated, dimension-string and otherwise
        // unknown labels match no preset name.
        for input in ["", "   ", "720", "1080", "4K UHD", "ultra", "720p50", "1920x1080"] {
            assert_eq!(
                settings_from_resolution_label(input),
                None,
                "input={input:?}"
            );
        }
    }

    #[test]
    fn render_output_filename_substitutes_all_tokens() {
        let vars = OutputNameVars {
            project_name: "My Video".to_string(),
            width: 1920,
            height: 1080,
            fps: 30.0,
            date_stamp: "2026-12-14".to_string(),
        };
        assert_eq!(
            render_output_filename("{name}_{width}x{height}_{fps}_{date}.mp4", &vars),
            "My Video_1920x1080_30_2026-12-14.mp4"
        );
        // Repeated tokens substitute at every occurrence.
        assert_eq!(
            render_output_filename("{width}x{height}-{width}x{height}", &vars),
            "1920x1080-1920x1080"
        );
        // A template with no tokens is returned unchanged.
        assert_eq!(render_output_filename("plain.mp4", &vars), "plain.mp4");
        assert_eq!(render_output_filename("", &vars), "");

        // Only the {name} value is sanitized: separators and other
        // filename-illegal characters in the template literal itself
        // are preserved verbatim, while those in the project name
        // become '-'.
        let vars = OutputNameVars {
            project_name: "a/b:c*d".to_string(),
            ..vars
        };
        assert_eq!(
            render_output_filename("exports/fixed:{name}.mp4", &vars),
            "exports/fixed:a-b-c-d.mp4"
        );

        // An empty project name sanitizes to the "export" fallback.
        let vars = OutputNameVars {
            project_name: String::new(),
            ..vars
        };
        assert_eq!(render_output_filename("{name}.mp4", &vars), "export.mp4");
    }

    #[test]
    fn render_output_filename_unknown_tokens_left_verbatim() {
        let vars = OutputNameVars {
            project_name: "proj".to_string(),
            width: 1280,
            height: 720,
            fps: 30.0,
            date_stamp: "2026-12-14".to_string(),
        };
        // Unknown tokens, the empty token, a case variant and an
        // unclosed '{' all pass through untouched; known tokens
        // around them still substitute.
        assert_eq!(
            render_output_filename("{name}|{codec}|{}|{Name}|{name", &vars),
            "proj|{codec}|{}|{Name}|{name"
        );
        // Substitution is single-pass: a token-shaped project name is
        // not rescanned and expanded a second time.
        let vars = OutputNameVars {
            project_name: "{width}".to_string(),
            ..vars
        };
        assert_eq!(render_output_filename("{name}", &vars), "{width}");
    }

    #[test]
    fn render_output_filename_fps_integer_if_whole_else_shortest() {
        let base = OutputNameVars {
            project_name: "proj".to_string(),
            width: 1920,
            height: 1080,
            fps: 30.0,
            date_stamp: "2026-12-14".to_string(),
        };
        for (fps, expected) in [
            (30.0, "clip-30"),
            (60.0, "clip-60"),
            (29.97, "clip-29.97"),
            (23.976, "clip-23.976"),
        ] {
            let vars = OutputNameVars { fps, ..base.clone() };
            assert_eq!(
                render_output_filename("clip-{fps}", &vars),
                expected,
                "fps={fps}"
            );
        }
    }

    #[test]
    fn sanitize_output_stem_table() {
        let cases = [
            // Empty after trimming -> documented "export" fallback.
            ("", "export"),
            ("   ", "export"),
            ("...", "export"),
            (" . . ", "export"),
            // Clean stems (including internal spaces/dots) unchanged.
            ("plain", "plain"),
            ("My Video", "My Video"),
            ("my.project.v2", "my.project.v2"),
            ("café", "café"),
            // Each illegal character becomes '-', runs not collapsed;
            // hyphens so produced are kept even at the ends.
            ("a/b", "a-b"),
            ("a\\b", "a-b"),
            ("a//b", "a--b"),
            ("a:b*c?d\"e<f>g|h", "a-b-c-d-e-f-g-h"),
            ("/leading", "-leading"),
            ("trailing/", "trailing-"),
            // Only the ends are trimmed, of dots and spaces.
            ("..hidden..", "hidden"),
            ("  padded  ", "padded"),
            (".name.", "name"),
            (" ..name.. ", "name"),
        ];
        for (input, expected) in cases {
            assert_eq!(sanitize_output_stem(input), expected, "input={input:?}");
        }
    }

    #[test]
    fn suggest_export_resolution_mode_ties_and_invalid() {
        // Empty and all-invalid (either dimension 0) yield no suggestion.
        assert_eq!(suggest_export_resolution(&[]), None);
        assert_eq!(suggest_export_resolution(&[(0, 0)]), None);
        assert_eq!(
            suggest_export_resolution(&[(0, 1080), (1920, 0), (0, 0)]),
            None
        );

        // A single valid pair suggests itself; invalid pairs are
        // ignored rather than counted.
        assert_eq!(suggest_export_resolution(&[(640, 360)]), Some((640, 360)));
        assert_eq!(
            suggest_export_resolution(&[(0, 0), (1280, 720), (1920, 0), (0, 720)]),
            Some((1280, 720))
        );

        // Mode (highest count) wins, even over a larger-area pair
        // that occurs fewer times.
        assert_eq!(
            suggest_export_resolution(&[(3840, 2160), (1280, 720), (1280, 720)]),
            Some((1280, 720))
        );
        assert_eq!(
            suggest_export_resolution(&[
                (0, 0),
                (1920, 1080),
                (0, 5),
                (1920, 1080),
                (1280, 720),
            ]),
            Some((1920, 1080))
        );

        // Count tie -> largest area wins, regardless of order.
        assert_eq!(
            suggest_export_resolution(&[
                (1280, 720),
                (1920, 1080),
                (1280, 720),
                (1920, 1080),
            ]),
            Some((1920, 1080))
        );
        assert_eq!(
            suggest_export_resolution(&[
                (1920, 1080),
                (1280, 720),
                (1920, 1080),
                (1280, 720),
            ]),
            Some((1920, 1080))
        );

        // Count and area tie (transposed pairs, equal area) ->
        // earliest first occurrence wins, in both orders.
        assert_eq!(
            suggest_export_resolution(&[(200, 100), (100, 200)]),
            Some((200, 100))
        );
        assert_eq!(
            suggest_export_resolution(&[(100, 200), (200, 100)]),
            Some((100, 200))
        );

        // Area is computed in u64: (3 * u32::MAX) exceeds
        // (u32::MAX * 2) (and would overflow a u32 product).
        assert_eq!(
            suggest_export_resolution(&[(u32::MAX, 2), (3, u32::MAX)]),
            Some((3, u32::MAX))
        );
    }

    #[test]
    fn resolution_hint_label_existence_rule_exact_strings() {
        // No suggestion -> no label (caller hides the row), for any
        // current size.
        assert_eq!(resolution_hint_label((1920, 1080), None), None);
        assert_eq!(resolution_hint_label((0, 0), None), None);

        // A valid suggestion -> the exact label, when it differs
        // from current...
        assert_eq!(
            resolution_hint_label((1280, 720), Some((1920, 1080))).as_deref(),
            Some("Source resolution: 1920x1080")
        );
        // ...and also when it equals current (existence rule: the
        // label confirms the current size is the source size).
        assert_eq!(
            resolution_hint_label((1920, 1080), Some((1920, 1080))).as_deref(),
            Some("Source resolution: 1920x1080")
        );
        // Zero-dimension suggestions are not usable suggestions.
        assert_eq!(resolution_hint_label((640, 360), Some((0, 0))), None);
        assert_eq!(resolution_hint_label((640, 360), Some((0, 1080))), None);
        assert_eq!(resolution_hint_label((640, 360), Some((1920, 0))), None);

        // Composes with suggest_export_resolution (mode + label).
        let suggested =
            suggest_export_resolution(&[(1280, 720), (1920, 1080), (1920, 1080)]);
        assert_eq!(
            resolution_hint_label((1280, 720), suggested).as_deref(),
            Some("Source resolution: 1920x1080")
        );
        assert_eq!(
            resolution_hint_label((1920, 1080), suggest_export_resolution(&[])),
            None
        );
    }

    #[test]
    fn smart_render_eligible_matrix_and_hint() {
        // `settings()` is 1920x1080; per-case mutations below are
        // explicit (zero width/height, non-default size).
        let hint = Some("Source-matched (no scaling)");

        // Eligible: every source exactly matches the settings
        // (single source, and multiple identical sources).
        for sources in [
            &[(1920, 1080)][..],
            &[(1920, 1080), (1920, 1080)][..],
            &[(1920, 1080), (1920, 1080), (1920, 1080)][..],
        ] {
            assert!(smart_render_eligible(&settings(), sources), "{sources:?}");
            assert_eq!(smart_render_hint(&settings(), sources).as_deref(), hint);
        }

        // Not eligible: empty sources (never a vacuous match).
        assert!(!smart_render_eligible(&settings(), &[]));
        assert_eq!(smart_render_hint(&settings(), &[]), None);

        // Not eligible: any source differs -- differing pair,
        // transposed pair, one-dimension-off pairs.
        for sources in [
            &[(1280, 720)][..],
            &[(1080, 1920)][..],
            &[(1920, 720)][..],
            &[(1280, 1080)][..],
        ] {
            assert!(!smart_render_eligible(&settings(), sources), "{sources:?}");
            assert_eq!(smart_render_hint(&settings(), sources), None);
        }

        // Not eligible: dominant/mode source matches but another
        // source differs (narrow all-sources rule, unlike the
        // mode suggestion which would return 1920x1080 here).
        let mixed = [(1920, 1080), (1920, 1080), (1280, 720)];
        assert_eq!(suggest_export_resolution(&mixed), Some((1920, 1080)));
        assert!(!smart_render_eligible(&settings(), &mixed));
        assert_eq!(smart_render_hint(&settings(), &mixed), None);

        // Not eligible: any invalid (zero-dimension) source, even
        // alongside a matching one.
        for sources in [&[(0, 0)][..], &[(0, 1080)][..], &[(1920, 0)][..]] {
            assert!(!smart_render_eligible(&settings(), sources), "{sources:?}");
            assert_eq!(smart_render_hint(&settings(), sources), None);
        }
        let with_invalid = [(1920, 1080), (0, 0)];
        assert!(!smart_render_eligible(&settings(), &with_invalid));
        assert_eq!(smart_render_hint(&settings(), &with_invalid), None);

        // Not eligible: zero settings dimensions, even when a
        // source pair equals them exactly (sanitize: 0 -> false).
        let mut zero_width = settings();
        zero_width.width = 0;
        assert!(!smart_render_eligible(&zero_width, &[(0, 1080)]));
        assert!(!smart_render_eligible(&zero_width, &[(1920, 1080)]));
        assert_eq!(smart_render_hint(&zero_width, &[(0, 1080)]), None);

        let mut zero_height = settings();
        zero_height.height = 0;
        assert!(!smart_render_eligible(&zero_height, &[(1920, 0)]));
        assert!(!smart_render_eligible(&zero_height, &[(1920, 1080)]));
        assert_eq!(smart_render_hint(&zero_height, &[(1920, 0)]), None);

        let mut zero_both = settings();
        zero_both.width = 0;
        zero_both.height = 0;
        assert!(!smart_render_eligible(&zero_both, &[(0, 0)]));
        assert_eq!(smart_render_hint(&zero_both, &[(0, 0)]), None);

        // Eligible at a non-default settings size too (rule is
        // settings-vs-sources equality, not a hardcoded 1080p).
        let mut small = settings();
        small.width = 1280;
        small.height = 720;
        assert!(smart_render_eligible(&small, &[(1280, 720), (1280, 720)]));
        assert_eq!(smart_render_hint(&small, &[(1280, 720)]).as_deref(), hint);
        assert!(!smart_render_eligible(&small, &[(1920, 1080)]));
    }

    #[test]
    fn should_use_stream_copy_matrix_match_mismatch_zero() {
        // Match: `settings()` is 1920x1080; a non-default settings
        // size matches its own probe (rule is equality, not 1080p).
        assert!(should_use_stream_copy(&settings(), 1920, 1080));
        let mut small = settings();
        small.width = 1280;
        small.height = 720;
        assert!(should_use_stream_copy(&small, 1280, 720));
        assert!(!should_use_stream_copy(&small, 1920, 1080));

        // Mismatch: smaller, transposed, and one-dimension-off probes.
        for (probe_width, probe_height) in
            [(1280, 720), (1080, 1920), (1920, 720), (1280, 1080)]
        {
            assert!(
                !should_use_stream_copy(&settings(), probe_width, probe_height),
                "{probe_width}x{probe_height}"
            );
        }

        // Zero probe dimensions never match valid settings.
        for (probe_width, probe_height) in [(0, 0), (0, 1080), (1920, 0)] {
            assert!(
                !should_use_stream_copy(&settings(), probe_width, probe_height),
                "{probe_width}x{probe_height}"
            );
        }

        // Zero settings dimensions never match, even when the probe
        // equals them exactly.
        let mut zero_width = settings();
        zero_width.width = 0;
        assert!(!should_use_stream_copy(&zero_width, 0, 1080));
        assert!(!should_use_stream_copy(&zero_width, 1920, 1080));

        let mut zero_height = settings();
        zero_height.height = 0;
        assert!(!should_use_stream_copy(&zero_height, 1920, 0));
        assert!(!should_use_stream_copy(&zero_height, 1920, 1080));

        let mut zero_both = settings();
        zero_both.width = 0;
        zero_both.height = 0;
        assert!(!should_use_stream_copy(&zero_both, 0, 0));

        // Delegation locked in: agrees with `smart_render_eligible`
        // on the single-source slice across the matrix above.
        for (probe_width, probe_height) in [
            (1920, 1080),
            (1280, 720),
            (1080, 1920),
            (0, 0),
            (0, 1080),
            (1920, 0),
        ] {
            assert_eq!(
                should_use_stream_copy(&settings(), probe_width, probe_height),
                smart_render_eligible(&settings(), &[(probe_width, probe_height)]),
                "{probe_width}x{probe_height}"
            );
        }
    }

    // --- two-stream xfade join (T2024) -------------------------------------

    #[test]
    fn xfade_join_filter_exact_string() {
        // Center (the default alignment) at cut 5 with D=1 keeps the
        // pre-T2413 golden: offset = cut - D/2 = 4.5.
        let join = XfadeJoin {
            cut_sec: 5.0,
            duration_sec: 1.0,
            alignment: crate::transitions::TransitionAlignment::Center,
            transition: "fade".to_string(),
        };
        assert_eq!(
            xfade_join_filter(&join, "0:v", "1:v", "v"),
            Ok("[0:v][1:v]xfade=transition=fade:duration=1:offset=4.5[v]".to_string())
        );
        // Bare named labels land inside the brackets verbatim.
        assert_eq!(
            xfade_join_filter(&join, "a", "b", "out"),
            Ok("[a][b]xfade=transition=fade:duration=1:offset=4.5[out]".to_string())
        );
        // Bracketed labels are normalised to the same graph.
        assert_eq!(
            xfade_join_filter(&join, "[0:v]", "[1:v]", "[v]"),
            Ok("[0:v][1:v]xfade=transition=fade:duration=1:offset=4.5[v]".to_string())
        );
        // A Start-aligned window at cut 0 starts at offset 0, which
        // renders as `0` via the existing seconds formatter.
        let zero = XfadeJoin {
            cut_sec: 0.0,
            duration_sec: 0.75,
            alignment: crate::transitions::TransitionAlignment::Start,
            transition: "wipeleft".to_string(),
        };
        assert_eq!(
            xfade_join_filter(&zero, "0:v", "1:v", "v"),
            Ok("[0:v][1:v]xfade=transition=wipeleft:duration=0.75:offset=0[v]".to_string())
        );
    }

    #[test]
    fn xfade_join_filter_aligned_offset_per_alignment() {
        // T2413 follow-up: the emitted offset is the ALIGNED window
        // start for the cut, derived via
        // `transition_window_at_cut(cut, D, alignment).0` -- mirroring
        // the `build_xfade_args` golden tests in `transitions.rs`.
        // Cut 5, D=1: Start -> offset=5 (cut), Center -> offset=4.5
        // (cut - D/2, unchanged), End -> offset=4 (cut - D). A caller
        // pre-centring every offset would emit 4.5 for all three.
        use crate::transitions::TransitionAlignment;
        for (alignment, expected_offset) in [
            (TransitionAlignment::Start, "5"),
            (TransitionAlignment::Center, "4.5"),
            (TransitionAlignment::End, "4"),
        ] {
            let join = XfadeJoin::at_cut(5.0, 1.0, alignment, "fade");
            assert_eq!(
                join.offset_sec(),
                crate::transitions::transition_window_at_cut(5.0, 1.0, alignment).0,
                "{alignment:?}"
            );
            assert_eq!(
                xfade_join_filter(&join, "0:v", "1:v", "v"),
                Ok(format!(
                    "[0:v][1:v]xfade=transition=fade:duration=1:offset={expected_offset}[v]"
                )),
                "{alignment:?}"
            );
        }
        // The default alignment is Center: a default-constructed
        // join's window is the centred one.
        assert_eq!(
            XfadeJoin::default().alignment,
            TransitionAlignment::Center,
            "alignment defaults to Center"
        );
    }

    #[test]
    fn xfade_join_filter_allowlist_mirrors_transitions_table() {
        // The accepted set is the `XFADE_TRANSITIONS` values in
        // `crate::transitions`, in the same relative order, plus
        // exactly the six directional `wipe`/`slide` variants
        // (T2557) that the kind-only `transitions.rs` builders
        // cannot emit but ffmpeg `xfade` lists as transition names
        // -- not a subset or other superset invented here.
        let mirrored: Vec<&str> = crate::transitions::XFADE_TRANSITIONS
            .iter()
            .map(|(_, name)| *name)
            .collect();
        assert_eq!(mirrored.len(), 10);
        let directional = [
            "wiperight",
            "wipeup",
            "wipedown",
            "slideright",
            "slideup",
            "slidedown",
        ];
        assert_eq!(XFADE_JOIN_TRANSITIONS.len(), mirrored.len() + directional.len());
        let mirrored_positions: Vec<usize> = mirrored
            .iter()
            .map(|name| {
                XFADE_JOIN_TRANSITIONS
                    .iter()
                    .position(|candidate| candidate == name)
                    .unwrap_or_else(|| panic!("{name} must be in the allowlist"))
            })
            .collect();
        assert!(
            mirrored_positions.windows(2).all(|pair| pair[0] < pair[1]),
            "xfade_join_filter allowlist must keep transitions.rs order: \
             {mirrored_positions:?}"
        );
        for name in directional {
            let join = XfadeJoin {
                cut_sec: 2.0,
                duration_sec: 1.0,
                alignment: crate::transitions::TransitionAlignment::Start,
                transition: name.to_string(),
            };
            assert_eq!(
                xfade_join_filter(&join, "0:v", "1:v", "v"),
                Ok(format!("[0:v][1:v]xfade=transition={name}:duration=1:offset=2[v]")),
                "{name} must be accepted"
            );
        }

        for name in mirrored {
            // Start alignment: offset = cut = 2 (the pre-T2413 golden
            // offset, now expressed as cut + alignment).
            let join = XfadeJoin {
                cut_sec: 2.0,
                duration_sec: 1.0,
                alignment: crate::transitions::TransitionAlignment::Start,
                transition: name.to_string(),
            };
            let out = xfade_join_filter(&join, "0:v", "1:v", "v")
                .unwrap_or_else(|err| panic!("{name} must be accepted: {err}"));
            assert_eq!(
                out,
                format!("[0:v][1:v]xfade=transition={name}:duration=1:offset=2[v]")
            );
        }
    }

    #[test]
    fn xfade_join_filter_rejects_unsupported_transition() {
        // Model kind names, kinds with no direct `xfade` equivalent,
        // other ffmpeg names, wrong case, and padded/empty names are
        // all outside the mirrored allowlist.
        for bad in [
            "glitch",
            "push",
            "crossfade",
            "wipe",
            "slide",
            "zoom",
            "Fade",
            "FADE",
            "fade ",
            " fade",
            "",
        ] {
            let join = XfadeJoin {
                cut_sec: 0.0,
                duration_sec: 1.0,
                alignment: crate::transitions::TransitionAlignment::Start,
                transition: bad.to_string(),
            };
            let err = xfade_join_filter(&join, "0:v", "1:v", "v")
                .expect_err("unsupported transition must be rejected");
            assert!(err.contains("transition"), "{err}");
            if !bad.is_empty() {
                assert!(err.contains(bad), "{err}");
            }
        }
    }

    #[test]
    fn xfade_join_filter_rejects_bad_numbers_and_labels() {
        let ok = |cut_sec: f64, duration_sec: f64| XfadeJoin {
            cut_sec,
            duration_sec,
            alignment: crate::transitions::TransitionAlignment::Start,
            transition: "fade".to_string(),
        };

        for bad_cut in [-1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let err = xfade_join_filter(&ok(bad_cut, 1.0), "0:v", "1:v", "v")
                .expect_err("bad cut must be rejected");
            assert!(err.contains("cut_sec"), "{err}");
        }
        for bad_duration in [0.0, -0.0, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let err = xfade_join_filter(&ok(0.0, bad_duration), "0:v", "1:v", "v")
                .expect_err("bad duration must be rejected");
            assert!(err.contains("duration_sec"), "{err}");
        }
        // A Center/End window that would start before the joined
        // stream (derived offset < 0) is rejected by name, never
        // clamped to 0: End at cut 0.5 with D=1 -> offset -0.5;
        // Center at cut 0 with D=1 -> offset -0.5.
        for alignment in [
            crate::transitions::TransitionAlignment::End,
            crate::transitions::TransitionAlignment::Center,
        ] {
            let join = XfadeJoin {
                cut_sec: if alignment == crate::transitions::TransitionAlignment::End {
                    0.5
                } else {
                    0.0
                },
                duration_sec: 1.0,
                alignment,
                transition: "fade".to_string(),
            };
            let err = xfade_join_filter(&join, "0:v", "1:v", "v")
                .expect_err("negative aligned offset must be rejected");
            assert!(err.contains("offset_sec"), "{err}");
            assert!(err.contains("cut_sec"), "{err}");
        }

        let join = ok(0.0, 1.0);
        for (left, right, out, field) in [
            ("", "1:v", "v", "left_label"),
            ("0:v", "", "v", "right_label"),
            ("0:v", "1:v", "", "out_label"),
            ("[]", "1:v", "v", "left_label"),
            ("a;b", "1:v", "v", "left_label"),
            ("0:v", "a b", "v", "right_label"),
            ("0:v", "1:v", "[v", "out_label"),
            ("0:v", "1:v", "v]x", "out_label"),
        ] {
            let err = xfade_join_filter(&join, left, right, out)
                .expect_err("bad label must be rejected");
            assert!(err.contains(field), "{err}");
        }
    }

    #[test]
    fn estimate_export_size_bytes_golden_and_ceil() {
        // Golden: (8000*1000/8 + 192*1000/8) * 10
        //       = (1,000,000 + 24,000) * 10 = 10,240,000 bytes.
        let mut golden = settings();
        golden.video_bitrate_kbps = 8000;
        golden.audio_bitrate_kbps = 192;
        assert_eq!(estimate_export_size_bytes(&golden, 10.0), 10_240_000);
        // Fractional results round up: 1 kbps = 125 bytes/s, so
        // 125 * 1.5 = 187.5 -> 188.
        let mut tiny = settings();
        tiny.video_bitrate_kbps = 1;
        tiny.audio_bitrate_kbps = 0;
        assert_eq!(estimate_export_size_bytes(&tiny, 1.5), 188);
    }

    #[test]
    fn estimate_export_size_bytes_zero_invalid_and_saturating() {
        let mut golden = settings();
        golden.video_bitrate_kbps = 8000;
        golden.audio_bitrate_kbps = 192;
        for duration in [0.0, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                estimate_export_size_bytes(&golden, duration),
                0,
                "duration={duration:?}"
            );
            assert_eq!(estimate_export_size_label(&golden, duration), "0.0 MB");
        }
        // Huge finite duration saturates instead of wrapping.
        assert_eq!(
            estimate_export_size_bytes(&golden, f64::MAX),
            u64::MAX
        );
    }

    #[test]
    fn estimate_export_size_label_formats_mb() {
        // 10,240,000 bytes / 1,000,000 = 10.24 -> "10.2 MB" ({:.1}).
        let mut golden = settings();
        golden.video_bitrate_kbps = 8000;
        golden.audio_bitrate_kbps = 192;
        assert_eq!(estimate_export_size_label(&golden, 10.0), "10.2 MB");
        // 1,024,000 * 0.5 = 512,000 bytes -> "0.5 MB".
        assert_eq!(estimate_export_size_label(&golden, 0.5), "0.5 MB");
    }

    #[test]
    fn concat_filter_complex_exact_strings_and_edges() {
        // Fewer than two inputs cannot be concatenated.
        assert_eq!(concat_filter_complex(0), None);
        assert_eq!(concat_filter_complex(1), None);
        // Exact format: per-input [i:v][i:a] labels, then the concat
        // filter with v=1:a=1 into [v][a].
        assert_eq!(
            concat_filter_complex(2).as_deref(),
            Some("[0:v][0:a][1:v][1:a]concat=n=2:v=1:a=1[v][a]")
        );
        assert_eq!(
            concat_filter_complex(3).as_deref(),
            Some("[0:v][0:a][1:v][1:a][2:v][2:a]concat=n=3:v=1:a=1[v][a]")
        );
        assert_eq!(
            concat_filter_complex(4).as_deref(),
            Some("[0:v][0:a][1:v][1:a][2:v][2:a][3:v][3:a]concat=n=4:v=1:a=1[v][a]")
        );
    }

    #[test]
    fn audio_mixdown_filter_complex_exact_strings_and_edges() {
        // Zero inputs: nothing to mix.
        assert_eq!(audio_mixdown_filter_complex(0), None);
        // Single input: documented anull passthrough, so callers keep a
        // uniform -filter_complex / -map "[a]" shape.
        assert_eq!(
            audio_mixdown_filter_complex(1).as_deref(),
            Some("[0:a]anull[a]")
        );
        // Two or more: amix over every [i:a], longest duration wins.
        assert_eq!(
            audio_mixdown_filter_complex(2).as_deref(),
            Some("[0:a][1:a]amix=inputs=2:duration=longest[a]")
        );
        assert_eq!(
            audio_mixdown_filter_complex(3).as_deref(),
            Some("[0:a][1:a][2:a]amix=inputs=3:duration=longest[a]")
        );
    }

    #[test]
    fn build_mixdown_args_exact_golden_two_inputs() {
        let inputs = [PathBuf::from("a.wav"), PathBuf::from("b.wav")];
        let args = build_mixdown_args(&inputs, Path::new("out.wav"));
        let a = str_args(&args);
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
            "[0:a][1:a]amix=inputs=2:duration=longest[a]",
            "-map",
            "[a]",
            "-c:a",
            "pcm_s16le",
            "-f",
            "wav",
            "out.wav",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(a, expected);
    }

    #[test]
    fn build_mixdown_args_whitelist_precedes_every_input() {
        // T850/F1 scan (mirrors protocol_whitelist_precedes_every_input):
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

        for inputs in [
            vec![PathBuf::from("only.wav")],
            vec![PathBuf::from("a.wav"), PathBuf::from("b.wav")],
            vec![
                PathBuf::from("a.wav"),
                PathBuf::from("b.wav"),
                PathBuf::from("c.wav"),
            ],
        ] {
            let args = build_mixdown_args(&inputs, Path::new("out.wav"));
            assert_covers_all_inputs(&str_args(&args), inputs.len());
        }
    }

    #[test]
    fn build_mixdown_args_single_input_passthrough_and_empty_edge() {
        // Single input: the anull passthrough graph, still mapped via
        // [a], with the path (space included) as one argv element.
        let inputs = [PathBuf::from("in one.wav")];
        let args = build_mixdown_args(&inputs, Path::new("out.wav"));
        let a = str_args(&args);
        assert!(pair(&a, "-filter_complex", "[0:a]anull[a]"), "{}", a.join(" "));
        assert!(pair(&a, "-map", "[a]"), "{}", a.join(" "));
        assert!(pair(&a, "-c:a", "pcm_s16le"), "{}", a.join(" "));
        // Explicit wav muxer before the output, which stays last.
        assert!(pair(&a, "-f", "wav"), "{}", a.join(" "));
        let f_pos = a.iter().position(|arg| arg == "-f").expect("-f present");
        assert!(f_pos + 1 < a.len() - 1, "{}", a.join(" "));
        assert_eq!(a.last().map(String::as_str), Some("out.wav"));
        assert!(args.iter().any(|arg| *arg == OsString::from("in one.wav")));

        // No inputs: the documented empty-argv sentinel (the filter
        // graph is None); a caller must not spawn this.
        let empty = build_mixdown_args(&[], Path::new("out.wav"));
        assert!(empty.is_empty());
        assert_eq!(audio_mixdown_filter_complex(0), None);

        // Three inputs: filter counts every input, one -i/-protocol_
        // whitelist pair each (covered in depth by the scan test).
        let inputs = [
            PathBuf::from("a.wav"),
            PathBuf::from("b.wav"),
            PathBuf::from("c.wav"),
        ];
        let args = build_mixdown_args(&inputs, Path::new("mix.wav"));
        let a = str_args(&args);
        assert!(
            pair(
                &a,
                "-filter_complex",
                "[0:a][1:a][2:a]amix=inputs=3:duration=longest[a]"
            ),
            "{}",
            a.join(" ")
        );
        assert_eq!(a.iter().filter(|arg| arg.as_str() == "-i").count(), 3);
        assert_eq!(a.last().map(String::as_str), Some("mix.wav"));
    }

    fn concat_clip(
        source: &str,
        in_sec: f64,
        out_sec: f64,
        timeline_start: f64,
        width: u32,
        height: u32,
    ) -> ExportClipSpec {
        ExportClipSpec {
            source: PathBuf::from(source),
            in_sec,
            out_sec,
            timeline_start,
            width,
            height,
            speed: 1.0,
            fps: 30.0,
            stabilization: None,
            color_grading: None,
            crop: None,
            chroma_key: None,
            role: ClipRole::Base,
        }
    }

    #[test]
    fn concat_video_filter_complex_exact_strings_and_edges() {
        // Fewer than two inputs cannot be concatenated.
        assert_eq!(concat_video_filter_complex(0), None);
        assert_eq!(concat_video_filter_complex(1), None);
        // Exact format: per-input [i:v] labels, then the video-only
        // concat (v=1:a=0) into [v]. No [i:a] anywhere, unlike
        // `concat_filter_complex` which requires audio per input.
        assert_eq!(
            concat_video_filter_complex(2).as_deref(),
            Some("[0:v][1:v]concat=n=2:v=1:a=0[v]")
        );
        assert_eq!(
            concat_video_filter_complex(3).as_deref(),
            Some("[0:v][1:v][2:v]concat=n=3:v=1:a=0[v]")
        );
        assert_eq!(
            concat_video_filter_complex(4).as_deref(),
            Some("[0:v][1:v][2:v][3:v]concat=n=4:v=1:a=0[v]")
        );
    }

    #[test]
    fn build_concat_export_args_overlay_golden_one_base_one_overlay() {
        // T2576 golden: one base spec (chain terminates [vbase], no
        // concat node) + one overlay spec at timeline_start 0.5
        // (trim/setpts, scale, fps normalize, yuva420p, PTS shift)
        // folded with a single overlay segment into [vout].
        let mut overlay = concat_clip("ov.mp4", 0.0, 1.0, 0.5, 640, 360);
        overlay.role = ClipRole::Overlay;
        let clips = [concat_clip("a.mp4", 0.0, 2.0, 0.0, 1280, 720), overlay];
        let args =
            build_concat_export_args(&clips, Path::new("joined.mp4")).expect("overlay builds");
        let expected: Vec<String> = [
            "-y",
            "-protocol_whitelist",
            "file",
            "-i",
            "a.mp4",
            "-protocol_whitelist",
            "file",
            "-i",
            "ov.mp4",
            "-filter_complex",
            "[0:v]trim=start=0:end=2,setpts=PTS-STARTPTS,scale=1280:720:flags=lanczos[vbase];[1:v]trim=start=0:end=1,setpts=PTS-STARTPTS,scale=1280:720:flags=lanczos,fps=30,format=yuva420p,setpts=PTS+0.5/TB[ov0];[vbase][ov0]overlay=eof_action=pass:enable='between(t,0.5,1.5)'[vout]",
            "-map",
            "[vout]",
            "-c:v",
            "libx264",
            "-crf",
            "18",
            "-preset",
            "medium",
            "-movflags",
            "+faststart",
            "joined.mp4",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(str_args(&args), expected);

        // Two overlays fold through a [tmp0] intermediate; the
        // enable windows are speed-adjusted timeline spans.
        let mut ov1 = concat_clip("ov1.mp4", 0.0, 2.0, 1.0, 640, 360);
        ov1.role = ClipRole::Overlay;
        ov1.speed = 2.0;
        let mut ov2 = concat_clip("ov2.mp4", 0.0, 1.0, 3.0, 640, 360);
        ov2.role = ClipRole::Overlay;
        let clips2 = [
            concat_clip("a.mp4", 0.0, 2.0, 0.0, 1280, 720),
            ov1,
            ov2,
        ];
        let args2 = build_concat_export_args(&clips2, Path::new("joined.mp4"))
            .expect("two overlays build");
        let graph2 = str_args(&args2).join(" ");
        assert!(
            graph2.contains(
                "[vbase][ov0]overlay=eof_action=pass:enable='between(t,1,2)'[tmp0];\
                 [tmp0][ov1]overlay=eof_action=pass:enable='between(t,3,4)'[vout]"
            ),
            "{graph2}"
        );
        // Speed segments ride the shared chain on overlay inputs too.
        assert!(
            graph2.contains(",setpts=PTS/2,fps=30,scale=1280:720:flags=lanczos,fps=30,"),
            "{graph2}"
        );
    }

    #[test]
    fn build_concat_export_args_overlay_three_track_golden_tmp0_tmp1() {
        // T2596 builder golden: one base spec plus THREE overlay
        // specs in vec (fold) order -- the shape a three-visible-
        // track project extracts to when its middle track carries
        // two clips and its top track one (extractor: base specs,
        // then middle-track specs, then first-stored/top specs).
        // The builder knows no track boundaries: it folds every
        // overlay spec in vec order through `[tmp0]`, `[tmp1]`,
        // and finally `[vout]`, each gated by its own absolute
        // `timeline_start` window. No `[v]` label is emitted.
        let mut mid1 = concat_clip("mid1.mp4", 0.0, 1.0, 0.0, 640, 360);
        mid1.role = ClipRole::Overlay;
        let mut mid2 = concat_clip("mid2.mp4", 0.0, 1.0, 2.0, 640, 360);
        mid2.role = ClipRole::Overlay;
        let mut top = concat_clip("top.mp4", 0.0, 1.0, 1.0, 640, 360);
        top.role = ClipRole::Overlay;
        let clips = [
            concat_clip("base.mp4", 0.0, 4.0, 0.0, 1280, 720),
            mid1,
            mid2,
            top,
        ];
        let args =
            build_concat_export_args(&clips, Path::new("joined.mp4")).expect("overlay builds");
        let expected: Vec<String> = [
            "-y",
            "-protocol_whitelist",
            "file",
            "-i",
            "base.mp4",
            "-protocol_whitelist",
            "file",
            "-i",
            "mid1.mp4",
            "-protocol_whitelist",
            "file",
            "-i",
            "mid2.mp4",
            "-protocol_whitelist",
            "file",
            "-i",
            "top.mp4",
            "-filter_complex",
            "[0:v]trim=start=0:end=4,setpts=PTS-STARTPTS,scale=1280:720:flags=lanczos[vbase];[1:v]trim=start=0:end=1,setpts=PTS-STARTPTS,scale=1280:720:flags=lanczos,fps=30,format=yuva420p,setpts=PTS+0/TB[ov0];[2:v]trim=start=0:end=1,setpts=PTS-STARTPTS,scale=1280:720:flags=lanczos,fps=30,format=yuva420p,setpts=PTS+2/TB[ov1];[3:v]trim=start=0:end=1,setpts=PTS-STARTPTS,scale=1280:720:flags=lanczos,fps=30,format=yuva420p,setpts=PTS+1/TB[ov2];[vbase][ov0]overlay=eof_action=pass:enable='between(t,0,1)'[tmp0];[tmp0][ov1]overlay=eof_action=pass:enable='between(t,2,3)'[tmp1];[tmp1][ov2]overlay=eof_action=pass:enable='between(t,1,2)'[vout]",
            "-map",
            "[vout]",
            "-c:v",
            "libx264",
            "-crf",
            "18",
            "-preset",
            "medium",
            "-movflags",
            "+faststart",
            "joined.mp4",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(str_args(&args), expected);
    }

    #[test]
    fn build_concat_export_args_overlay_role_partition_rejects_named() {
        let mut overlay = concat_clip("ov.mp4", 0.0, 1.0, 0.5, 640, 360);
        overlay.role = ClipRole::Overlay;
        let base = concat_clip("a.mp4", 0.0, 2.0, 0.0, 1280, 720);

        // Overlay-first (no base spec at all).
        let err = build_concat_export_args(&[overlay.clone(), base.clone()], Path::new("o.mp4"))
            .expect_err("overlay-first must fail");
        assert!(err.contains("overlay spec") && err.contains("base"), "{err}");
        let err = build_concat_export_args(&[overlay.clone()], Path::new("o.mp4"))
            .expect_err("overlay-only must fail");
        assert!(err.contains("clips[0]"), "{err}");

        // Base spec after an overlay spec (interleaved roles).
        let err = build_concat_export_args(
            &[base.clone(), overlay.clone(), base.clone()],
            Path::new("o.mp4"),
        )
        .expect_err("interleaved roles must fail");
        assert!(err.contains("base spec after overlay"), "{err}");

        // Black gap segment cannot carry the overlay role.
        let mut gap = black_gap_export_spec(0.5, 2.0, 1280, 720, 30.0);
        gap.role = ClipRole::Overlay;
        let err = build_concat_export_args(&[base.clone(), gap], Path::new("o.mp4"))
            .expect_err("overlay black gap must fail");
        assert!(err.contains("overlay") && err.contains("base track"), "{err}");

        // Overlay fps is validated unconditionally (fps= is emitted).
        let mut bad_fps = overlay.clone();
        bad_fps.fps = 0.0;
        let err = build_concat_export_args(&[base, bad_fps], Path::new("o.mp4"))
            .expect_err("overlay fps 0 must fail");
        assert!(err.contains("overlay fps/format normalization"), "{err}");
    }

    #[test]
    fn build_xfade_export_args_overlay_active_joins_reject_inactive_delegates() {
        let mut overlay = concat_clip("ov.mp4", 0.0, 1.0, 0.5, 640, 360);
        overlay.role = ClipRole::Overlay;
        let clips = [concat_clip("a.mp4", 0.0, 2.0, 0.0, 1280, 720), overlay];

        // Active join + overlay: named reject.
        let joins = [Some(XfadeJoin::at_cut(
            1.0,
            0.5,
            crate::transitions::TransitionAlignment::Center,
            "fade",
        ))];
        let err = build_xfade_export_args(&clips, &joins, Path::new("o.mp4"))
            .expect_err("xfade + overlay must fail");
        assert!(err.contains("overlay") && err.contains("xfade"), "{err}");

        // Inactive joins delegate byte-identically to the concat
        // builder (the padded-joins shape the extractor emits).
        let via_xfade =
            build_xfade_export_args(&clips, &[None], Path::new("o.mp4")).expect("delegates");
        let via_concat = build_concat_export_args(&clips, Path::new("o.mp4")).expect("builds");
        assert_eq!(via_xfade, via_concat);
    }

    #[test]
    fn build_concat_export_args_with_lut_burnin_overlay_lut_only_golden() {
        // T2587 golden: the plain overlay graph (base `[vbase]`,
        // fold into `[vout]`) plus `;[vout]<lut>[vfinal]` LAST --
        // the LUT splices onto the fold output, never onto a
        // `[v]` the overlay graph does not emit -- with
        // `-map [vfinal]`.
        let mut overlay = concat_clip("ov.mp4", 0.0, 1.0, 0.5, 640, 360);
        overlay.role = ClipRole::Overlay;
        let clips = [concat_clip("a.mp4", 0.0, 2.0, 0.0, 1280, 720), overlay];
        let args = build_concat_export_args_with_lut_burnin(
            &clips,
            Path::new("joined.mp4"),
            Some("lut3d='/tmp/grade.cube'"),
            None,
        )
        .expect("overlay + LUT builds");
        let expected: Vec<String> = [
            "-y",
            "-protocol_whitelist",
            "file",
            "-i",
            "a.mp4",
            "-protocol_whitelist",
            "file",
            "-i",
            "ov.mp4",
            "-filter_complex",
            "[0:v]trim=start=0:end=2,setpts=PTS-STARTPTS,scale=1280:720:flags=lanczos[vbase];[1:v]trim=start=0:end=1,setpts=PTS-STARTPTS,scale=1280:720:flags=lanczos,fps=30,format=yuva420p,setpts=PTS+0.5/TB[ov0];[vbase][ov0]overlay=eof_action=pass:enable='between(t,0.5,1.5)'[vout];[vout]lut3d='/tmp/grade.cube'[vfinal]",
            "-map",
            "[vfinal]",
            "-c:v",
            "libx264",
            "-crf",
            "18",
            "-preset",
            "medium",
            "-movflags",
            "+faststart",
            "joined.mp4",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(str_args(&args), expected);

        // Identity compositions still delegate and build the plain
        // overlay graph byte-identically.
        assert_eq!(
            build_concat_export_args_with_lut_burnin(&clips, Path::new("joined.mp4"), None, None)
                .expect("identity overlay builds"),
            build_concat_export_args(&clips, Path::new("joined.mp4"))
                .expect("plain overlay builds")
        );
    }

    #[test]
    fn build_concat_export_args_with_lut_burnin_overlay_burnin_only_golden() {
        // T2587 golden: burn-in only over an overlay graph splices
        // `;[vout]subtitles=...[vfinal]` after the fold, `-map
        // [vfinal]`. The burn-in-only builder reaches the exact
        // same argv (the queue's burn-in-only arm selects it, so
        // overlay burn-in does not depend on the LUT path).
        let mut overlay = concat_clip("ov.mp4", 0.0, 1.0, 0.5, 640, 360);
        overlay.role = ClipRole::Overlay;
        let clips = [concat_clip("a.mp4", 0.0, 2.0, 0.0, 1280, 720), overlay];
        let args = build_concat_export_args_with_lut_burnin(
            &clips,
            Path::new("joined.mp4"),
            None,
            Some(Path::new("/tmp/captions.ass")),
        )
        .expect("overlay + burn-in builds");
        let a = str_args(&args);
        assert!(
            pair(
                &a,
                "-filter_complex",
                "[0:v]trim=start=0:end=2,setpts=PTS-STARTPTS,scale=1280:720:flags=lanczos[vbase];[1:v]trim=start=0:end=1,setpts=PTS-STARTPTS,scale=1280:720:flags=lanczos,fps=30,format=yuva420p,setpts=PTS+0.5/TB[ov0];[vbase][ov0]overlay=eof_action=pass:enable='between(t,0.5,1.5)'[vout];[vout]subtitles='/tmp/captions.ass'[vfinal]"
            ),
            "{}",
            a.join(" ")
        );
        assert!(pair(&a, "-map", "[vfinal]"), "{}", a.join(" "));
        assert!(!pair(&a, "-map", "[vout]"), "{}", a.join(" "));
        assert_eq!(
            args,
            build_concat_export_args_with_burnin(
                &clips,
                Path::new("joined.mp4"),
                Some(Path::new("/tmp/captions.ass")),
            )
            .expect("burn-in builder overlay builds")
        );
        // Identity burn-in still delegates to the plain overlay graph.
        assert_eq!(
            build_concat_export_args_with_burnin(&clips, Path::new("joined.mp4"), None)
                .expect("identity burn-in overlay builds"),
            build_concat_export_args(&clips, Path::new("joined.mp4"))
                .expect("plain overlay builds")
        );
    }

    #[test]
    fn build_concat_export_args_with_lut_burnin_overlay_both_orders_lut_before_subtitles() {
        // T2587: both segments over an overlay graph compose as
        // `[vout]<lut>[vlut]` then `[vlut]subtitles=...[vfinal]` --
        // LUT after the overlay fold, subtitles LAST, `-map
        // [vfinal]` (never `[vlut]`).
        let mut overlay = concat_clip("ov.mp4", 0.0, 1.0, 0.5, 640, 360);
        overlay.role = ClipRole::Overlay;
        let clips = [concat_clip("a.mp4", 0.0, 2.0, 0.0, 1280, 720), overlay];
        let args = build_concat_export_args_with_lut_burnin(
            &clips,
            Path::new("joined.mp4"),
            Some("lut3d='/tmp/grade.cube'"),
            Some(Path::new("/tmp/captions.ass")),
        )
        .expect("overlay + LUT + burn-in builds");
        let a = str_args(&args);
        assert!(
            pair(
                &a,
                "-filter_complex",
                "[0:v]trim=start=0:end=2,setpts=PTS-STARTPTS,scale=1280:720:flags=lanczos[vbase];[1:v]trim=start=0:end=1,setpts=PTS-STARTPTS,scale=1280:720:flags=lanczos,fps=30,format=yuva420p,setpts=PTS+0.5/TB[ov0];[vbase][ov0]overlay=eof_action=pass:enable='between(t,0.5,1.5)'[vout];[vout]lut3d='/tmp/grade.cube'[vlut];[vlut]subtitles='/tmp/captions.ass'[vfinal]"
            ),
            "{}",
            a.join(" ")
        );
        assert!(pair(&a, "-map", "[vfinal]"), "{}", a.join(" "));
        assert!(!pair(&a, "-map", "[vlut]"), "{}", a.join(" "));
        let graph_pos = a
            .iter()
            .position(|arg| arg == "-filter_complex")
            .expect("-filter_complex present");
        let graph = &a[graph_pos + 1];
        let fold_pos = graph.find("[vout]").expect("overlay fold output present");
        let lut_pos = graph.find("lut3d=").expect("LUT segment present");
        let subtitles_pos = graph.find("subtitles=").expect("subtitles segment present");
        assert!(
            fold_pos < lut_pos && lut_pos < subtitles_pos,
            "LUT must follow the overlay fold and precede subtitles: {graph}"
        );
    }

    #[test]
    fn build_xfade_export_args_with_lut_burnin_overlay_inactive_delegates_active_rejects() {
        // T2587: with joins inactive (the padded all-`None` shape a
        // multi-track project carries) the xfade LUT/burn-in builders
        // delegate through the concat overlay graph, so their argv
        // is exactly the concat builders' `[vout] -> [vfinal]`
        // composition. With a join active the plain builder's
        // overlay reject still fires (unchanged) before any splice.
        let mut overlay = concat_clip("ov.mp4", 0.0, 1.0, 0.5, 640, 360);
        overlay.role = ClipRole::Overlay;
        let clips = [concat_clip("a.mp4", 0.0, 2.0, 0.0, 1280, 720), overlay];
        let lut_segment = "lut3d='/tmp/grade.cube'";

        assert_eq!(
            build_xfade_export_args_with_lut_burnin(
                &clips,
                &[None],
                Path::new("joined.mp4"),
                Some(lut_segment),
                Some(Path::new("/tmp/captions.ass")),
            )
            .expect("inactive joins + overlay + LUT/burn-in builds"),
            build_concat_export_args_with_lut_burnin(
                &clips,
                Path::new("joined.mp4"),
                Some(lut_segment),
                Some(Path::new("/tmp/captions.ass")),
            )
            .expect("concat overlay + LUT/burn-in builds")
        );
        assert_eq!(
            build_xfade_export_args_with_burnin(
                &clips,
                &[None],
                Path::new("joined.mp4"),
                Some(Path::new("/tmp/captions.ass")),
            )
            .expect("inactive joins + overlay + burn-in builds"),
            build_concat_export_args_with_burnin(
                &clips,
                Path::new("joined.mp4"),
                Some(Path::new("/tmp/captions.ass")),
            )
            .expect("concat overlay + burn-in builds")
        );

        let joins = [Some(XfadeJoin::at_cut(
            1.0,
            0.5,
            crate::transitions::TransitionAlignment::Center,
            "fade",
        ))];
        let err = build_xfade_export_args_with_lut_burnin(
            &clips,
            &joins,
            Path::new("joined.mp4"),
            Some(lut_segment),
            None,
        )
        .expect_err("active joins + overlay + LUT must fail");
        assert!(err.contains("overlay") && err.contains("xfade"), "{err}");
        let err = build_xfade_export_args_with_burnin(
            &clips,
            &joins,
            Path::new("joined.mp4"),
            Some(Path::new("/tmp/captions.ass")),
        )
        .expect_err("active joins + overlay + burn-in must fail");
        assert!(err.contains("overlay") && err.contains("xfade"), "{err}");
    }

    #[test]
    fn build_concat_export_args_exact_golden_two_clips_mp4() {
        let clips = [
            concat_clip("a.mp4", 0.0, 2.5, 0.0, 1920, 1080),
            concat_clip("b.mp4", 1.0, 4.0, 2.5, 1280, 720),
        ];
        let args =
            build_concat_export_args(&clips, Path::new("joined.mp4")).expect("two clips build");
        let a = str_args(&args);
        // Golden argv: both clips scaled to the *first* clip's 1920x1080
        // (the second clip's own 1280x720 appears nowhere), trimmed and
        // re-based per input, concatenated video-only into [v].
        let expected: Vec<String> = [
            "-y",
            "-protocol_whitelist",
            "file",
            "-i",
            "a.mp4",
            "-protocol_whitelist",
            "file",
            "-i",
            "b.mp4",
            "-filter_complex",
            "[0:v]trim=start=0:end=2.5,setpts=PTS-STARTPTS,scale=1920:1080:flags=lanczos[v0];[1:v]trim=start=1:end=4,setpts=PTS-STARTPTS,scale=1920:1080:flags=lanczos[v1];[v0][v1]concat=n=2:v=1:a=0[v]",
            "-map",
            "[v]",
            "-c:v",
            "libx264",
            "-crf",
            "18",
            "-preset",
            "medium",
            "-movflags",
            "+faststart",
            "joined.mp4",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(a, expected);
        // Video-only P0: no audio map/codec/bitrate, and no explicit
        // muxer for the inferred-MP4 case.
        assert!(!a.iter().any(|x| x == "-c:a"), "{}", a.join(" "));
        assert!(!a.iter().any(|x| x == "-b:a"), "{}", a.join(" "));
        assert!(!a.iter().any(|x| x == "aac"), "{}", a.join(" "));
        assert!(!a.iter().any(|x| x == "-f"), "{}", a.join(" "));
    }

    #[test]
    fn build_concat_export_args_black_gap_segment_golden() {
        // T2559: a black gap segment between two file clips renders
        // as a filtergraph `color` source in concat position and
        // consumes no `-i`; the second file input renumbers to [1:v]
        // while segment labels stay per spec index.
        let clips = [
            concat_clip("a.mp4", 0.0, 2.5, 0.0, 1920, 1080),
            black_gap_export_spec(1.5, 2.5, 1920, 1080, 30.0),
            concat_clip("b.mp4", 1.0, 4.0, 4.0, 1280, 720),
        ];
        assert!(export_spec_is_black_gap(&clips[1]));
        assert!(!export_spec_is_black_gap(&clips[0]));
        let args =
            build_concat_export_args(&clips, Path::new("joined.mp4")).expect("gap build");
        let a = str_args(&args);
        let expected: Vec<String> = [
            "-y",
            "-protocol_whitelist",
            "file",
            "-i",
            "a.mp4",
            "-protocol_whitelist",
            "file",
            "-i",
            "b.mp4",
            "-filter_complex",
            "[0:v]trim=start=0:end=2.5,setpts=PTS-STARTPTS,scale=1920:1080:flags=lanczos[v0];color=c=black:s=1920x1080:r=30:d=1.5[v1];[1:v]trim=start=1:end=4,setpts=PTS-STARTPTS,scale=1920:1080:flags=lanczos[v2];[v0][v1][v2]concat=n=3:v=1:a=0[v]",
            "-map",
            "[v]",
            "-c:v",
            "libx264",
            "-crf",
            "18",
            "-preset",
            "medium",
            "-movflags",
            "+faststart",
            "joined.mp4",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(a, expected);
        assert_eq!(a.iter().filter(|x| *x == "-i").count(), 2, "{}", a.join(" "));
    }

    #[test]
    fn build_concat_export_args_leading_and_single_gap_segments() {
        // Leading gap: the color source is the first segment and
        // takes the scale target from its own (canvas) dimensions.
        let clips = [
            black_gap_export_spec(1.0, 0.0, 1280, 720, 30.0),
            concat_clip("a.mp4", 0.0, 2.0, 1.0, 1280, 720),
        ];
        let args =
            build_concat_export_args(&clips, Path::new("joined.mp4")).expect("leading gap build");
        let a = str_args(&args);
        assert_eq!(a.iter().filter(|x| *x == "-i").count(), 1, "{}", a.join(" "));
        let graph = &a[a.iter().position(|x| x == "-filter_complex").unwrap() + 1];
        assert_eq!(
            graph,
            "color=c=black:s=1280x720:r=30:d=1[v0];[0:v]trim=start=0:end=2,setpts=PTS-STARTPTS,scale=1280:720:flags=lanczos[v1];[v0][v1]concat=n=2:v=1:a=0[v]"
        );

        // A lone gap segment (direct builder callers only; the
        // extractor never emits one without a real clip) renders
        // with no input at all and the single-spec [v] label.
        let clips = [black_gap_export_spec(2.0, 0.0, 640, 360, 30.0)];
        let args = build_concat_export_args(&clips, Path::new("gap.mp4")).expect("single gap");
        let a = str_args(&args);
        assert!(!a.iter().any(|x| x == "-i"), "{}", a.join(" "));
        let graph = &a[a.iter().position(|x| x == "-filter_complex").unwrap() + 1];
        assert_eq!(graph, "color=c=black:s=640x360:r=30:d=2[v]");
    }

    #[test]
    fn black_gap_malformed_segments_and_xfade_combo_rejected() {
        use crate::transitions::TransitionAlignment;
        let base = || black_gap_export_spec(1.0, 0.0, 1280, 720, 30.0);

        let mut gap = base();
        gap.in_sec = 0.5;
        let err = build_concat_export_args(&[gap], Path::new("x.mp4"))
            .expect_err("gap with in_sec != 0 must fail");
        assert!(err.contains("black gap segment") && err.contains("in_sec"), "{err}");

        let mut gap = base();
        gap.speed = 2.0;
        let err = build_concat_export_args(&[gap], Path::new("x.mp4"))
            .expect_err("gap with speed != 1 must fail");
        assert!(err.contains("black gap segment") && err.contains("speed"), "{err}");

        let mut gap = base();
        gap.fps = 0.0;
        let err = build_concat_export_args(&[gap], Path::new("x.mp4"))
            .expect_err("gap with fps 0 must fail");
        assert!(err.contains("fps"), "{err}");

        let mut gap = base();
        gap.stabilization = Some(VidstabSettings::new(0.5));
        let err = build_concat_export_args(&[gap], Path::new("x.mp4"))
            .expect_err("gap with stabilization must fail");
        assert!(err.contains("stabilization"), "{err}");

        // Active xfade joins + a gap segment reject by name in the
        // xfade builder; all-None joins delegate to the concat
        // builder and render the gap.
        let clips = [
            concat_clip("a.mp4", 0.0, 2.5, 0.0, 1280, 720),
            black_gap_export_spec(0.5, 2.5, 1280, 720, 30.0),
            concat_clip("b.mp4", 0.0, 1.5, 3.0, 1280, 720),
        ];
        let joins = vec![
            Some(XfadeJoin::at_cut(
                2.5,
                1.0,
                TransitionAlignment::Center,
                "fade",
            )),
            None,
        ];
        let err = build_xfade_export_args(&clips, &joins, Path::new("x.mp4"))
            .expect_err("gap + active xfade join must fail");
        assert!(
            err.contains("black gap segment") && err.contains("xfade"),
            "{err}"
        );
        let via_xfade = build_xfade_export_args(&clips, &[None, None], Path::new("x.mp4"))
            .expect("all-None joins delegate to concat");
        let via_concat =
            build_concat_export_args(&clips, Path::new("x.mp4")).expect("concat gap build");
        assert_eq!(via_xfade, via_concat);
    }

    #[test]
    fn build_concat_export_args_whitelist_precedes_every_input() {
        // T850/F1 scan (mirrors build_mixdown_args_whitelist_precedes_every_input):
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
                a.iter()
                    .filter(|arg| arg.as_str() == "-protocol_whitelist")
                    .count(),
                input_count,
                "{}",
                a.join(" ")
            );
        };

        for clips in [
            vec![concat_clip("only.mp4", 0.0, 1.0, 0.0, 640, 360)],
            vec![
                concat_clip("a.mp4", 0.0, 1.0, 0.0, 640, 360),
                concat_clip("b.mp4", 0.0, 1.0, 1.0, 640, 360),
            ],
            vec![
                concat_clip("a.mp4", 0.0, 1.0, 0.0, 640, 360),
                concat_clip("b.mp4", 0.0, 1.0, 1.0, 640, 360),
                concat_clip("c.mp4", 0.0, 1.0, 2.0, 640, 360),
            ],
        ] {
            let args = build_concat_export_args(&clips, Path::new("joined.mp4"))
                .expect("concat clips build");
            assert_covers_all_inputs(&str_args(&args), clips.len());
        }
    }

    #[test]
    fn build_concat_export_args_mkv_emits_matroska_without_faststart() {
        let clips = [
            concat_clip("a.mp4", 0.0, 2.0, 0.0, 1920, 1080),
            concat_clip("b.mp4", 0.5, 2.5, 2.0, 1920, 1080),
        ];
        // `.mkv` and `.MKV` alike: explicit matroska muxer before the
        // output, and no MP4-only faststart anywhere.
        for output in ["joined.mkv", "joined.MKV"] {
            let args = build_concat_export_args(&clips, Path::new(output))
                .expect("mkv concat clips build");
            let a = str_args(&args);
            assert!(pair(&a, "-f", "matroska"), "{output}: {}", a.join(" "));
            assert_eq!(a.iter().filter(|arg| arg.as_str() == "-f").count(), 1);
            let f_pos = a.iter().position(|arg| arg == "-f").expect("-f present");
            assert!(
                f_pos + 1 < a.len() - 1,
                "{output}: matroska pair must precede output: {}",
                a.join(" ")
            );
            assert_eq!(a.last().map(String::as_str), Some(output));
            assert!(!a.iter().any(|x| x == "-movflags"), "{output}: {}", a.join(" "));
            assert!(!a.iter().any(|x| x == "+faststart"), "{output}: {}", a.join(" "));
            // Encode tail is container-agnostic.
            assert!(pair(&a, "-c:v", "libx264"), "{output}: {}", a.join(" "));
            assert!(pair(&a, "-crf", "18"), "{output}: {}", a.join(" "));
            assert!(pair(&a, "-preset", "medium"), "{output}: {}", a.join(" "));
        }

        // `.MP4` (any case) is the inferred-MP4 case: faststart, no `-f`.
        let args = build_concat_export_args(&clips, Path::new("joined.MP4"))
            .expect("upper-case mp4 concat clips build");
        let a = str_args(&args);
        assert!(pair(&a, "-movflags", "+faststart"), "{}", a.join(" "));
        assert!(!a.iter().any(|x| x == "-f"), "{}", a.join(" "));
        assert_eq!(a.last().map(String::as_str), Some("joined.MP4"));
    }

    #[test]
    fn build_concat_export_args_single_clip_has_no_concat_node() {
        let clips = [concat_clip("in one.mp4", 0.5, 1.5, 0.0, 640, 360)];
        let args =
            build_concat_export_args(&clips, Path::new("single.mp4")).expect("one clip builds");
        let a = str_args(&args);
        // Trim + setpts + scale straight into [v]: no concat node for a
        // single input (mirrors concat_video_filter_complex(1) == None).
        assert!(
            pair(
                &a,
                "-filter_complex",
                "[0:v]trim=start=0.5:end=1.5,setpts=PTS-STARTPTS,scale=640:360:flags=lanczos[v]"
            ),
            "{}",
            a.join(" ")
        );
        assert!(!a.iter().any(|x| x.contains("concat=")), "{}", a.join(" "));
        assert!(pair(&a, "-map", "[v]"), "{}", a.join(" "));
        // The source path (space included) stays one argv element.
        assert!(args.iter().any(|arg| *arg == OsString::from("in one.mp4")));
        assert_eq!(a.last().map(String::as_str), Some("single.mp4"));
    }

    #[test]
    fn build_concat_export_args_reject_cases_name_the_clip_index() {
        let valid = || {
            vec![
                concat_clip("a.mp4", 0.0, 2.0, 0.0, 1920, 1080),
                concat_clip("b.mp4", 1.0, 3.0, 2.0, 1280, 720),
            ]
        };

        // Empty clip list.
        let err = build_concat_export_args(&[], Path::new("joined.mp4"))
            .expect_err("empty clips must fail");
        assert!(err.contains("clips") && err.contains("empty"), "{err}");

        // Empty output path.
        let err = build_concat_export_args(&valid(), Path::new(""))
            .expect_err("empty output must fail");
        assert!(err.contains("output"), "{err}");

        // Negative in_sec on the second clip.
        let mut clips = valid();
        clips[1].in_sec = -0.5;
        let err = build_concat_export_args(&clips, Path::new("joined.mp4"))
            .expect_err("negative in_sec must fail");
        assert!(err.contains("clips[1]") && err.contains("in_sec"), "{err}");

        // NaN out_sec on the first clip.
        let mut clips = valid();
        clips[0].out_sec = f64::NAN;
        let err = build_concat_export_args(&clips, Path::new("joined.mp4"))
            .expect_err("NaN out_sec must fail");
        assert!(
            err.contains("clips[0]") && err.contains("out_sec") && err.contains("finite"),
            "{err}"
        );

        // Infinite timeline_start on the second clip.
        let mut clips = valid();
        clips[1].timeline_start = f64::INFINITY;
        let err = build_concat_export_args(&clips, Path::new("joined.mp4"))
            .expect_err("infinite timeline_start must fail");
        assert!(
            err.contains("clips[1]") && err.contains("timeline_start"),
            "{err}"
        );

        // out == in, and out < in: both reject naming the clip index.
        let mut clips = valid();
        clips[1].in_sec = 2.0;
        clips[1].out_sec = 2.0;
        let err = build_concat_export_args(&clips, Path::new("joined.mp4"))
            .expect_err("out == in must fail");
        assert!(
            err.contains("clips[1]") && err.contains("out_sec") && err.contains("in_sec"),
            "{err}"
        );

        let mut clips = valid();
        clips[0].in_sec = 3.0;
        clips[0].out_sec = 1.0;
        let err = build_concat_export_args(&clips, Path::new("joined.mp4"))
            .expect_err("out < in must fail");
        assert!(
            err.contains("clips[0]") && err.contains("out_sec") && err.contains("in_sec"),
            "{err}"
        );

        // Empty source, zero dimensions.
        let mut clips = valid();
        clips[1].source = PathBuf::new();
        let err = build_concat_export_args(&clips, Path::new("joined.mp4"))
            .expect_err("empty source must fail");
        assert!(err.contains("clips[1]") && err.contains("source"), "{err}");

        let mut clips = valid();
        clips[1].width = 0;
        let err = build_concat_export_args(&clips, Path::new("joined.mp4"))
            .expect_err("zero width must fail");
        assert!(err.contains("clips[1]") && err.contains("width"), "{err}");

        let mut clips = valid();
        clips[0].height = 0;
        let err = build_concat_export_args(&clips, Path::new("joined.mp4"))
            .expect_err("zero height must fail");
        assert!(err.contains("clips[0]") && err.contains("height"), "{err}");
    }

    #[test]
    fn build_concat_export_args_speed_chain_golden_and_1x_byte_identical() {
        // T2433: `speed != 1.0` gains `setpts=PTS/<r>,fps=<fps>`
        // between the setpts normalise and the scale, formatted
        // with the module's shortest-decimal rule (2, 0.5, 30, 29.97).
        let mut fast = concat_clip("a.mp4", 0.0, 2.0, 0.0, 1920, 1080);
        fast.speed = 2.0;
        fast.fps = 30.0;
        let mut slow = concat_clip("b.mp4", 1.0, 3.0, 1.0, 1280, 720);
        slow.speed = 0.5;
        slow.fps = 29.97;
        // Default helper spec: speed 1.0, fps 30.0 -- its chain must
        // stay byte-identical to the legacy shape (no speed chain).
        let normal = concat_clip("c.mp4", 0.0, 1.0, 1.5, 640, 360);
        let clips = [fast, slow, normal];
        let args =
            build_concat_export_args(&clips, Path::new("joined.mp4")).expect("speed clips build");
        let a = str_args(&args);
        assert!(
            pair(
                &a,
                "-filter_complex",
                "[0:v]trim=start=0:end=2,setpts=PTS-STARTPTS,setpts=PTS/2,fps=30,scale=1920:1080:flags=lanczos[v0];[1:v]trim=start=1:end=3,setpts=PTS-STARTPTS,setpts=PTS/0.5,fps=29.97,scale=1920:1080:flags=lanczos[v1];[2:v]trim=start=0:end=1,setpts=PTS-STARTPTS,scale=1920:1080:flags=lanczos[v2];[v0][v1][v2]concat=n=3:v=1:a=0[v]"
            ),
            "{}",
            a.join(" ")
        );

        // Single sped clip: no concat node, chain labels [v] directly.
        let mut only = concat_clip("only.mp4", 0.5, 1.5, 0.0, 640, 360);
        only.speed = 2.0;
        only.fps = 30.0;
        let args = build_concat_export_args(&[only], Path::new("single.mp4"))
            .expect("one sped clip builds");
        let a = str_args(&args);
        assert!(
            pair(
                &a,
                "-filter_complex",
                "[0:v]trim=start=0.5:end=1.5,setpts=PTS-STARTPTS,setpts=PTS/2,fps=30,scale=640:360:flags=lanczos[v]"
            ),
            "{}",
            a.join(" ")
        );
        assert!(!a.iter().any(|x| x.contains("concat=")), "{}", a.join(" "));
    }

    #[test]
    fn build_concat_export_args_speed_and_fps_rejects_name_clip_index() {
        let valid = || {
            vec![
                concat_clip("a.mp4", 0.0, 2.0, 0.0, 1920, 1080),
                concat_clip("b.mp4", 1.0, 3.0, 2.0, 1280, 720),
            ]
        };

        // Non-finite / non-positive speed rejects naming the clip.
        for bad_speed in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            let mut clips = valid();
            clips[1].speed = bad_speed;
            let err = build_concat_export_args(&clips, Path::new("joined.mp4"))
                .expect_err("bad speed must fail");
            assert!(
                err.contains("clips[1]") && err.contains("speed"),
                "speed={bad_speed}: {err}"
            );
        }

        // fps is validated only when emitted (speed != 1.0).
        for bad_fps in [0.0, -30.0, f64::NAN, f64::INFINITY] {
            let mut clips = valid();
            clips[1].speed = 2.0;
            clips[1].fps = bad_fps;
            let err = build_concat_export_args(&clips, Path::new("joined.mp4"))
                .expect_err("bad fps at speed != 1 must fail");
            assert!(
                err.contains("clips[1]") && err.contains("fps"),
                "fps={bad_fps}: {err}"
            );
        }

        // The same invalid fps at speed 1.0 is never emitted and
        // never validated: the legacy argv builds unchanged.
        let mut clips = valid();
        clips[1].fps = f64::NAN;
        assert!(build_concat_export_args(&clips, Path::new("joined.mp4")).is_ok());
    }

    // --- Model-B xfade export builder (T2462) --------------------------

    #[test]
    fn build_xfade_export_args_two_clip_center_golden() {
        use crate::transitions::TransitionAlignment;
        // Extended specs: A grew past the cut (5.5) and B's head
        // reaches back to 0.5, so the Center window [4.5, 5.5]
        // ends exactly at A's accumulated length.
        let clips = [
            concat_clip("a.mp4", 0.0, 5.5, 0.0, 1920, 1080),
            concat_clip("b.mp4", 0.5, 5.0, 5.0, 1280, 720),
        ];
        let joins = [Some(XfadeJoin::at_cut(5.0, 1.0, TransitionAlignment::Center, "fade"))];
        assert!(xfade_joins_active(&joins));
        let args =
            build_xfade_export_args(&clips, &joins, Path::new("joined.mp4")).expect("xfade build");
        let a = str_args(&args);
        let expected: Vec<String> = [
            "-y",
            "-protocol_whitelist",
            "file",
            "-i",
            "a.mp4",
            "-protocol_whitelist",
            "file",
            "-i",
            "b.mp4",
            "-filter_complex",
            "[0:v]trim=start=0:end=5.5,setpts=PTS-STARTPTS,scale=1920:1080:flags=lanczos,fps=30,format=yuv420p[v0];[1:v]trim=start=0.5:end=5,setpts=PTS-STARTPTS,scale=1920:1080:flags=lanczos,fps=30,format=yuv420p[v1];[v0][v1]xfade=transition=fade:duration=1:offset=4.5[v]",
            "-map",
            "[v]",
            "-c:v",
            "libx264",
            "-crf",
            "18",
            "-preset",
            "medium",
            "-movflags",
            "+faststart",
            "joined.mp4",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(a, expected);
    }

    // --- per-clip crop (T2593) ----------------------------------------

    fn export_test_crop(x: f64, y: f64, width: f64, height: f64) -> model::Crop {
        model::Crop {
            x,
            y,
            width,
            height,
            extra: std::collections::BTreeMap::new(),
        }
    }

    #[test]
    fn concat_crop_before_scale_golden_and_identity_byte_identical() {
        // Exact binary fractions: x=0.125, y=0.25, w=0.5, h=0.625 is
        // per-edge shaves l=0.125, t=0.25, r=0.375, b=0.125.
        let plain_clips = [
            concat_clip("a.mp4", 0.0, 2.5, 0.0, 1920, 1080),
            concat_clip("b.mp4", 1.0, 4.0, 2.5, 1280, 720),
        ];
        let plain = build_concat_export_args(&plain_clips, Path::new("joined.mp4"))
            .expect("plain build");

        // Absent and identity/full-frame crops are byte-identical.
        for (label, crop) in [
            ("absent", None),
            ("identity", Some(export_test_crop(0.0, 0.0, 1.0, 1.0))),
        ] {
            let mut clips: Vec<ExportClipSpec> = plain_clips.iter().cloned().collect();
            clips[0].crop = crop.clone();
            clips[1].crop = crop;
            assert_eq!(
                build_concat_export_args(&clips, Path::new("joined.mp4"))
                    .expect("identity crop build"),
                plain,
                "{label} crop must not change argv"
            );
        }

        // Cropped golden: crop splices after the speed segment and
        // before `scale=` on clip 0 only (clip 0 also carries a
        // speed-2 segment, pinning trim -> setpts -> speed -> crop
        // -> scale).
        let mut clips: Vec<ExportClipSpec> = plain_clips.iter().cloned().collect();
        clips[0].crop = Some(export_test_crop(0.125, 0.25, 0.5, 0.625));
        clips[0].speed = 2.0;
        let args = build_concat_export_args(&clips, Path::new("joined.mp4")).expect("build");
        let a = str_args(&args);
        let graph = &a[a.iter().position(|x| x == "-filter_complex").unwrap() + 1];
        assert_eq!(
            graph,
            "[0:v]trim=start=0:end=2.5,setpts=PTS-STARTPTS,setpts=PTS/2,fps=30,crop=iw*(1-0.125-0.375):ih*(1-0.25-0.125):iw*0.125:ih*0.25,scale=1920:1080:flags=lanczos[v0];[1:v]trim=start=1:end=4,setpts=PTS-STARTPTS,scale=1920:1080:flags=lanczos[v1];[v0][v1]concat=n=2:v=1:a=0[v]"
        );

        // Xfade path: the same crop-before-scale splice, with the
        // fps/format normalisation still after `scale=`.
        use crate::transitions::TransitionAlignment;
        let mut xfade_clips = [
            concat_clip("a.mp4", 0.0, 5.5, 0.0, 1920, 1080),
            concat_clip("b.mp4", 0.5, 5.0, 5.0, 1280, 720),
        ];
        xfade_clips[0].crop = Some(export_test_crop(0.125, 0.25, 0.5, 0.625));
        let joins = [Some(XfadeJoin::at_cut(
            5.0,
            1.0,
            TransitionAlignment::Center,
            "fade",
        ))];
        let args = build_xfade_export_args(&xfade_clips, &joins, Path::new("joined.mp4"))
            .expect("xfade crop build");
        let graph = str_args(&args).join(" ");
        assert!(
            graph.contains(
                "crop=iw*(1-0.125-0.375):ih*(1-0.25-0.125):iw*0.125:ih*0.25,scale=1920:1080:flags=lanczos,fps=30,format=yuv420p[v0]"
            ),
            "{graph}"
        );
    }

    #[test]
    fn overlay_crop_before_scale_golden() {
        // T2593 overlay arm: the overlay spec's crop splices into
        // its own chain before `scale=`, exactly as on the base.
        let mut overlay = concat_clip("ov.mp4", 0.0, 1.0, 0.5, 640, 360);
        overlay.role = ClipRole::Overlay;
        overlay.crop = Some(export_test_crop(0.125, 0.25, 0.5, 0.625));
        let clips = [concat_clip("a.mp4", 0.0, 2.0, 0.0, 1280, 720), overlay];
        let args =
            build_concat_export_args(&clips, Path::new("joined.mp4")).expect("overlay builds");
        let a = str_args(&args);
        let graph = &a[a.iter().position(|x| x == "-filter_complex").unwrap() + 1];
        assert_eq!(
            graph,
            "[0:v]trim=start=0:end=2,setpts=PTS-STARTPTS,scale=1280:720:flags=lanczos[vbase];[1:v]trim=start=0:end=1,setpts=PTS-STARTPTS,crop=iw*(1-0.125-0.375):ih*(1-0.25-0.125):iw*0.125:ih*0.25,scale=1280:720:flags=lanczos,fps=30,format=yuva420p,setpts=PTS+0.5/TB[ov0];[vbase][ov0]overlay=eof_action=pass:enable='between(t,0.5,1.5)'[vout]"
        );
    }

    #[test]
    fn concat_malformed_crop_and_gap_crop_rejected_named() {
        for (crop, needle) in [
            (
                export_test_crop(f64::NAN, 0.0, 1.0, 1.0),
                "x must be finite",
            ),
            (
                export_test_crop(0.0, 0.0, f64::INFINITY, 1.0),
                "width must be finite",
            ),
            (
                export_test_crop(-0.25, 0.0, 0.5, 1.0),
                "x must be finite and within 0..=1",
            ),
            (
                export_test_crop(0.0, 0.0, 0.0, 1.0),
                "width must be finite and within (0, 1]",
            ),
            (
                export_test_crop(0.75, 0.0, 0.5, 1.0),
                "x + width must be <= 1",
            ),
            (
                export_test_crop(0.0, 0.9, 0.5, 0.5),
                "y + height must be <= 1",
            ),
        ] {
            let mut clips = vec![concat_clip("a.mp4", 0.0, 2.0, 0.0, 1280, 720)];
            clips[0].crop = Some(crop);
            let err = build_concat_export_args(&clips, Path::new("joined.mp4"))
                .expect_err("malformed crop must reject at the builder");
            assert!(
                err.starts_with("clips[0].crop:") && err.contains(needle),
                "{err}"
            );
        }

        // A crop on a black gap segment has no source to crop.
        let mut gap = black_gap_export_spec(1.0, 0.0, 1280, 720, 30.0);
        gap.crop = Some(export_test_crop(0.125, 0.25, 0.5, 0.625));
        let err = build_concat_export_args(&[gap], Path::new("joined.mp4"))
            .expect_err("gap crop must reject at the builder");
        assert!(
            err.contains("black gap segment") && err.contains("crop is requested"),
            "{err}"
        );
    }

    // --- per-clip chroma key (T2616) -----------------------------------

    fn export_test_chroma(
        enabled: bool,
        r: f64,
        g: f64,
        b: f64,
        tolerance: f64,
        edge_softness: f64,
        spill_suppression: f64,
    ) -> model::ChromaKeySettings {
        model::ChromaKeySettings {
            enabled,
            key_color: model::Rgb {
                r,
                g,
                b,
                extra: std::collections::BTreeMap::new(),
            },
            tolerance,
            edge_softness,
            spill_suppression,
            extra: std::collections::BTreeMap::new(),
        }
    }

    #[test]
    fn chroma_key_filter_segment_exact_strings_and_mapping() {
        // Green default settings (web defaults): the web CPU ramp
        // tolerance +/- edge = 0.3 +/- 0.1 maps onto ffmpeg's
        // one-sided ramp as similarity=0.2, blend=0.2, with despill
        // mix at the spill amount.
        assert_eq!(
            chroma_key_filter_segment(&export_test_chroma(true, 0.0, 1.0, 0.0, 0.3, 0.1, 0.5)),
            Some(
                "colorkey=0x00FF00:similarity=0.2:blend=0.2,despill=type=green:mix=0.5"
                    .to_string()
            )
        );
        // Custom colour, spill off: channels round to bytes
        // (0.25 -> 0x40, 0.5 -> 0x80, 1 -> 0xFF); ramp 0.5 +/- 0.25.
        assert_eq!(
            chroma_key_filter_segment(&export_test_chroma(
                true, 0.25, 0.5, 1.0, 0.5, 0.25, 0.0
            )),
            Some("colorkey=0x4080FF:similarity=0.25:blend=0.5".to_string())
        );
        // Blue-dominant key despills as blue; a zero-width ramp at
        // tolerance 0 floors similarity at ffmpeg's 1e-05 minimum
        // (similarity=0 is out of range for the filter).
        assert_eq!(
            chroma_key_filter_segment(&export_test_chroma(
                true, 0.0, 0.25, 1.0, 0.25, 0.25, 0.75
            )),
            Some(
                "colorkey=0x0040FF:similarity=0.00001:blend=0.5,despill=type=blue:mix=0.75"
                    .to_string()
            )
        );
        assert_eq!(
            chroma_key_filter_segment(&export_test_chroma(true, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0)),
            Some("colorkey=0x00FF00:similarity=0.00001:blend=0".to_string())
        );
        // Disabled (whatever the values) and non-finite enabled
        // settings emit no segment.
        assert_eq!(
            chroma_key_filter_segment(&export_test_chroma(false, 0.0, 1.0, 0.0, 0.3, 0.1, 0.5)),
            None
        );
        assert_eq!(
            chroma_key_filter_segment(&export_test_chroma(
                true,
                0.0,
                1.0,
                0.0,
                f64::NAN,
                0.1,
                0.5
            )),
            None
        );
    }

    #[test]
    fn concat_chroma_after_crop_before_scale_golden_and_disabled_byte_identical() {
        let plain_clips = [
            concat_clip("a.mp4", 0.0, 2.5, 0.0, 1920, 1080),
            concat_clip("b.mp4", 1.0, 4.0, 2.5, 1280, 720),
        ];
        let plain = build_concat_export_args(&plain_clips, Path::new("joined.mp4"))
            .expect("plain build");

        // Absent and disabled (even with junk values) keys are
        // byte-identical to the plain argv.
        for (label, chroma) in [
            ("absent", None),
            (
                "disabled",
                Some(export_test_chroma(false, 2.0, 1.0, 0.0, f64::NAN, 0.1, 0.5)),
            ),
        ] {
            let mut clips: Vec<ExportClipSpec> = plain_clips.iter().cloned().collect();
            clips[0].chroma_key = chroma.clone();
            clips[1].chroma_key = chroma;
            assert_eq!(
                build_concat_export_args(&clips, Path::new("joined.mp4"))
                    .expect("unkeyed build"),
                plain,
                "{label} chroma key must not change argv"
            );
        }

        // Keyed golden: chroma splices after speed and crop and
        // before `scale=` on clip 0 only (clip 0 also carries the
        // T2593 crop and a speed-2 segment, pinning
        // trim -> setpts -> speed -> crop -> chroma -> scale).
        let mut clips: Vec<ExportClipSpec> = plain_clips.iter().cloned().collect();
        clips[0].crop = Some(export_test_crop(0.125, 0.25, 0.5, 0.625));
        clips[0].speed = 2.0;
        clips[0].chroma_key = Some(export_test_chroma(true, 0.0, 1.0, 0.0, 0.3, 0.1, 0.5));
        let args = build_concat_export_args(&clips, Path::new("joined.mp4")).expect("build");
        let a = str_args(&args);
        let graph = &a[a.iter().position(|x| x == "-filter_complex").unwrap() + 1];
        assert_eq!(
            graph,
            "[0:v]trim=start=0:end=2.5,setpts=PTS-STARTPTS,setpts=PTS/2,fps=30,crop=iw*(1-0.125-0.375):ih*(1-0.25-0.125):iw*0.125:ih*0.25,colorkey=0x00FF00:similarity=0.2:blend=0.2,despill=type=green:mix=0.5,scale=1920:1080:flags=lanczos[v0];[1:v]trim=start=1:end=4,setpts=PTS-STARTPTS,scale=1920:1080:flags=lanczos[v1];[v0][v1]concat=n=2:v=1:a=0[v]"
        );

        // Overlay arm: the key splices into the overlay's own
        // chain before `scale=`, so the matte reaches the
        // `format=yuva420p` overlay composite.
        let mut overlay = concat_clip("ov.mp4", 0.0, 1.0, 0.5, 640, 360);
        overlay.role = ClipRole::Overlay;
        overlay.chroma_key = Some(export_test_chroma(true, 0.0, 1.0, 0.0, 0.3, 0.1, 0.0));
        let clips = [concat_clip("a.mp4", 0.0, 2.0, 0.0, 1280, 720), overlay];
        let args =
            build_concat_export_args(&clips, Path::new("joined.mp4")).expect("overlay builds");
        let a = str_args(&args);
        let graph = &a[a.iter().position(|x| x == "-filter_complex").unwrap() + 1];
        assert_eq!(
            graph,
            "[0:v]trim=start=0:end=2,setpts=PTS-STARTPTS,scale=1280:720:flags=lanczos[vbase];[1:v]trim=start=0:end=1,setpts=PTS-STARTPTS,colorkey=0x00FF00:similarity=0.2:blend=0.2,scale=1280:720:flags=lanczos,fps=30,format=yuva420p,setpts=PTS+0.5/TB[ov0];[vbase][ov0]overlay=eof_action=pass:enable='between(t,0.5,1.5)'[vout]"
        );
    }

    #[test]
    fn concat_malformed_chroma_and_gap_chroma_rejected_named() {
        for (settings, needle) in [
            (
                export_test_chroma(true, f64::NAN, 1.0, 0.0, 0.3, 0.1, 0.5),
                "key_color.r must be finite",
            ),
            (
                export_test_chroma(true, 0.0, 1.5, 0.0, 0.3, 0.1, 0.5),
                "key_color.g must be finite and within 0..=1",
            ),
            (
                export_test_chroma(true, 0.0, 1.0, 0.0, -0.1, 0.1, 0.5),
                "tolerance must be finite and within 0..=1",
            ),
            (
                export_test_chroma(true, 0.0, 1.0, 0.0, 0.3, f64::INFINITY, 0.5),
                "edge_softness must be finite and within 0..=1",
            ),
            (
                export_test_chroma(true, 0.0, 1.0, 0.0, 0.3, 0.1, 2.0),
                "spill_suppression must be finite and within 0..=1",
            ),
        ] {
            let mut clips = vec![concat_clip("a.mp4", 0.0, 2.0, 0.0, 1280, 720)];
            clips[0].chroma_key = Some(settings);
            let err = build_concat_export_args(&clips, Path::new("joined.mp4"))
                .expect_err("malformed chroma key must reject at the builder");
            assert!(
                err.starts_with("clips[0].chroma_key:") && err.contains(needle),
                "{err}"
            );
        }

        // A chroma key on a black gap segment has no source to key.
        let mut gap = black_gap_export_spec(1.0, 0.0, 1280, 720, 30.0);
        gap.chroma_key = Some(export_test_chroma(true, 0.0, 1.0, 0.0, 0.3, 0.1, 0.5));
        let err = build_concat_export_args(&[gap], Path::new("joined.mp4"))
            .expect_err("gap chroma key must reject at the builder");
        assert!(
            err.contains("black gap segment") && err.contains("chroma_key is requested"),
            "{err}"
        );
    }

    // --- per-clip colour grading (T2565) -------------------------------

    fn export_grading_from_json(value: serde_json::Value) -> model::ClipColorGrading {
        serde_json::from_value(value).expect("grading fixture must parse")
    }

    #[test]
    fn white_balance_filter_segment_identity_none_and_warm_gains_exact() {
        // Identity: absent/default grading and explicit neutral web
        // offsets both read as exactly 6500 K / tint 0.
        assert_eq!(
            white_balance_filter_segment(&model::ClipColorGrading::default()),
            None
        );
        let neutral = export_grading_from_json(serde_json::json!({
            "temperature": 0, "tint": 0
        }));
        assert_eq!(white_balance_filter_segment(&neutral), None);

        // temperature 100 -> 2000 K; tint 100 -> native tint 1.0.
        // Helland gains there are (1.8631, 0.75, 0.1016), so the
        // highlights offsets (gain - 1) are as pinned.
        let warm = export_grading_from_json(serde_json::json!({
            "temperature": 100, "tint": 100
        }));
        assert_eq!(
            white_balance_filter_segment(&warm),
            Some("colorbalance=rh=0.8631:gh=-0.25:bh=-0.8984".to_string())
        );
        // Temperature only: the green gain is 1.0, so `gh` is omitted.
        let warm_only = export_grading_from_json(serde_json::json!({"temperature": 100}));
        assert_eq!(
            white_balance_filter_segment(&warm_only),
            Some("colorbalance=rh=0.8631:bh=-0.8984".to_string())
        );
    }

    #[test]
    fn concat_identity_grading_is_byte_identical_to_no_grading() {
        let clips = [
            concat_clip("a.mp4", 0.0, 2.5, 0.0, 1920, 1080),
            concat_clip("b.mp4", 1.0, 4.0, 2.5, 1280, 720),
        ];
        let plain =
            build_concat_export_args(&clips, Path::new("joined.mp4")).expect("plain build");
        let plain_graph = str_args(&plain).join(" ");
        assert!(!plain_graph.contains("colorbalance"), "{plain_graph}");

        for grading in [
            model::ClipColorGrading::default(),
            export_grading_from_json(serde_json::json!({"temperature": 0, "tint": 0})),
        ] {
            let mut graded: Vec<ExportClipSpec> = clips.iter().cloned().collect();
            graded[0].color_grading = Some(grading.clone());
            graded[1].color_grading = Some(grading);
            let with_grading = build_concat_export_args(&graded, Path::new("joined.mp4"))
                .expect("identity grading build");
            assert_eq!(with_grading, plain);
        }
    }

    #[test]
    fn concat_wb_then_grade_segment_per_input_before_concat_label() {
        let mut clips = vec![
            concat_clip("a.mp4", 0.0, 2.5, 0.0, 1920, 1080),
            concat_clip("b.mp4", 1.0, 4.0, 2.5, 1280, 720),
        ];
        // Warm WB (2000 K) + uniform +0.5 HSL saturation (the grade
        // chain's `eq` segment); clip 1 stays ungraded.
        clips[0].color_grading = Some(export_grading_from_json(serde_json::json!({
            "temperature": 100,
            "hsl": {
                "hue": [0, 0, 0, 0, 0, 0, 0, 0],
                "saturation": [0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5],
                "luminance": [0, 0, 0, 0, 0, 0, 0, 0]
            }
        })));
        let args = build_concat_export_args(&clips, Path::new("joined.mp4")).expect("build");
        let graph = str_args(&args).join(" ");
        // WB -> grade order, spliced after `scale=` and before the
        // per-input `[v0]` label the concat node consumes.
        assert!(
            graph.contains(
                "scale=1920:1080:flags=lanczos,colorbalance=rh=0.8631:bh=-0.8984,eq=saturation=1.5[v0]"
            ),
            "{graph}"
        );
        assert_eq!(graph.matches("colorbalance=").count(), 1, "{graph}");
        assert!(graph.contains("[v0][v1]concat=n=2:v=1:a=0[v]"), "{graph}");
    }

    #[test]
    fn xfade_grading_segment_per_input_before_join() {
        use crate::transitions::TransitionAlignment;
        let mut clips = vec![
            concat_clip("a.mp4", 0.0, 5.5, 0.0, 1920, 1080),
            concat_clip("b.mp4", 0.5, 5.0, 5.0, 1280, 720),
        ];
        clips[1].color_grading = Some(
            export_grading_from_json(serde_json::json!({"temperature": 100})),
        );
        let joins = [Some(XfadeJoin::at_cut(
            5.0,
            1.0,
            TransitionAlignment::Center,
            "fade",
        ))];
        let args =
            build_xfade_export_args(&clips, &joins, Path::new("joined.mp4")).expect("xfade build");
        let graph = str_args(&args).join(" ");
        // Same splice point as the speed segments: after scale +
        // xfade fps/format normalisation on clip 1's input, before
        // its `[v1]` label feeds the join.
        assert!(
            graph.contains(
                "fps=30,format=yuv420p,colorbalance=rh=0.8631:bh=-0.8984[v1]"
            ),
            "{graph}"
        );
        let wb_at = graph.find("colorbalance=").expect("wb segment");
        let join_at = graph.find("xfade=").expect("xfade join");
        assert!(wb_at < join_at, "{graph}");
    }

    #[test]
    fn grading_unsupported_subshape_rejects_in_builder_by_name() {
        let mut clips = vec![concat_clip("a.mp4", 0.0, 2.0, 0.0, 1920, 1080)];
        clips[0].color_grading = Some(export_grading_from_json(serde_json::json!({
            "hueCurves": {
                "hueVsSat": [{"x": 0, "y": 0.5}, {"x": 0.5, "y": 0.9}, {"x": 1, "y": 0.5}]
            }
        })));
        let err = build_concat_export_args(&clips, Path::new("joined.mp4"))
            .expect_err("non-flat hue curves must reject");
        assert!(err.contains("clips[0].color_grading.hue_curves"), "{err}");
    }

    #[test]
    fn build_xfade_export_args_three_clip_all_xfade_fold_labels() {
        use crate::transitions::TransitionAlignment;
        // Model-B extended specs for cuts at 5 and 10 (D=1 Center):
        // durations 5.5 / 6 / 5.5, each window ending exactly at the
        // accumulated length before it (5.5, then 10.5).
        let clips = [
            concat_clip("a.mp4", 0.0, 5.5, 0.0, 1920, 1080),
            concat_clip("b.mp4", 1.5, 7.5, 5.0, 1920, 1080),
            concat_clip("c.mp4", 2.5, 8.0, 10.0, 1920, 1080),
        ];
        let joins = [
            Some(XfadeJoin::at_cut(5.0, 1.0, TransitionAlignment::Center, "fade")),
            Some(XfadeJoin::at_cut(10.0, 1.0, TransitionAlignment::Center, "wipeleft")),
        ];
        let args =
            build_xfade_export_args(&clips, &joins, Path::new("joined.mp4")).expect("xfade build");
        let a = str_args(&args);
        assert!(
            pair(
                &a,
                "-filter_complex",
                "[0:v]trim=start=0:end=5.5,setpts=PTS-STARTPTS,scale=1920:1080:flags=lanczos,fps=30,format=yuv420p[v0];[1:v]trim=start=1.5:end=7.5,setpts=PTS-STARTPTS,scale=1920:1080:flags=lanczos,fps=30,format=yuv420p[v1];[2:v]trim=start=2.5:end=8,setpts=PTS-STARTPTS,scale=1920:1080:flags=lanczos,fps=30,format=yuv420p[v2];[v0][v1]xfade=transition=fade:duration=1:offset=4.5[x0];[x0][v2]xfade=transition=wipeleft:duration=1:offset=9.5[v]"
            ),
            "{}",
            a.join(" ")
        );
        assert!(pair(&a, "-map", "[v]"), "{}", a.join(" "));
    }

    #[test]
    fn build_xfade_export_args_mixed_some_none_fold() {
        use crate::transitions::TransitionAlignment;
        // First cut xfades ([x0]); the second is a plain concat=n=2
        // butt-join of the accumulated stream with clip 2.
        let clips = [
            concat_clip("a.mp4", 0.0, 5.5, 0.0, 1920, 1080),
            concat_clip("b.mp4", 1.5, 7.5, 5.0, 1920, 1080),
            concat_clip("c.mp4", 2.5, 8.0, 10.0, 1920, 1080),
        ];
        let joins = [
            Some(XfadeJoin::at_cut(5.0, 1.0, TransitionAlignment::Center, "fade")),
            None,
        ];
        let args =
            build_xfade_export_args(&clips, &joins, Path::new("joined.mp4")).expect("mixed build");
        let a = str_args(&args);
        assert!(
            pair(
                &a,
                "-filter_complex",
                "[0:v]trim=start=0:end=5.5,setpts=PTS-STARTPTS,scale=1920:1080:flags=lanczos,fps=30,format=yuv420p[v0];[1:v]trim=start=1.5:end=7.5,setpts=PTS-STARTPTS,scale=1920:1080:flags=lanczos,fps=30,format=yuv420p[v1];[2:v]trim=start=2.5:end=8,setpts=PTS-STARTPTS,scale=1920:1080:flags=lanczos,fps=30,format=yuv420p[v2];[v0][v1]xfade=transition=fade:duration=1:offset=4.5[x0];[x0][v2]concat=n=2:v=1:a=0[v]"
            ),
            "{}",
            a.join(" ")
        );
    }

    #[test]
    fn build_xfade_export_args_all_none_and_single_delegate_byte_identical() {
        // All-`None` (and single-clip) joins delegate to the concat
        // builder: argv byte-identical, selection predicate false.
        for clips in [
            vec![concat_clip("only.mp4", 0.0, 1.0, 0.0, 640, 360)],
            vec![
                concat_clip("a.mp4", 0.0, 2.5, 0.0, 1920, 1080),
                concat_clip("b.mp4", 1.0, 4.0, 2.5, 1280, 720),
            ],
            vec![
                concat_clip("a.mp4", 0.0, 1.0, 0.0, 640, 360),
                concat_clip("b.mp4", 0.0, 1.0, 1.0, 640, 360),
                concat_clip("c.mp4", 0.0, 1.0, 2.0, 640, 360),
            ],
        ] {
            let joins = vec![None; clips.len() - 1];
            assert!(!xfade_joins_active(&joins));
            assert_eq!(
                build_xfade_export_args(&clips, &joins, Path::new("joined.mp4"))
                    .expect("all-none xfade delegates"),
                build_concat_export_args(&clips, Path::new("joined.mp4"))
                    .expect("plain concat builds")
            );
        }
        assert!(!xfade_joins_active(&[]));
    }

    #[test]
    fn build_xfade_export_args_with_burnin_golden_and_none_delegates() {
        use crate::transitions::TransitionAlignment;
        let clips = [
            concat_clip("a.mp4", 0.0, 5.5, 0.0, 1920, 1080),
            concat_clip("b.mp4", 0.5, 5.0, 5.0, 1920, 1080),
        ];
        let joins = [Some(XfadeJoin::at_cut(5.0, 1.0, TransitionAlignment::Center, "fade"))];
        // `None` delegates to the plain xfade builder byte-identically.
        assert_eq!(
            build_xfade_export_args_with_burnin(&clips, &joins, Path::new("joined.mp4"), None)
                .expect("None burn-in delegates"),
            build_xfade_export_args(&clips, &joins, Path::new("joined.mp4"))
                .expect("plain xfade builds")
        );
        // `Some` appends the subtitles segment after the xfade fold.
        let args = build_xfade_export_args_with_burnin(
            &clips,
            &joins,
            Path::new("joined.mp4"),
            Some(Path::new("/tmp/captions.ass")),
        )
        .expect("xfade with burn-in builds");
        let a = str_args(&args);
        assert!(
            pair(
                &a,
                "-filter_complex",
                "[0:v]trim=start=0:end=5.5,setpts=PTS-STARTPTS,scale=1920:1080:flags=lanczos,fps=30,format=yuv420p[v0];[1:v]trim=start=0.5:end=5,setpts=PTS-STARTPTS,scale=1920:1080:flags=lanczos,fps=30,format=yuv420p[v1];[v0][v1]xfade=transition=fade:duration=1:offset=4.5[v];[v]subtitles='/tmp/captions.ass'[vout]"
            ),
            "{}",
            a.join(" ")
        );
        assert!(pair(&a, "-map", "[vout]"), "{}", a.join(" "));
        assert!(!pair(&a, "-map", "[v]"), "{}", a.join(" "));
        // Unrepresentable sidecar rejects before any argv is built.
        let err = build_xfade_export_args_with_burnin(
            &clips,
            &joins,
            Path::new("joined.mp4"),
            Some(Path::new("/tmp/cap'test/captions.ass")),
        )
        .expect_err("apostrophe burn-in path must fail");
        assert!(err.contains("single quote"), "{err}");
    }

    #[test]
    fn build_xfade_export_args_rejects_name_the_join_or_clip() {
        use crate::transitions::TransitionAlignment;
        let clips = [
            concat_clip("a.mp4", 0.0, 5.5, 0.0, 1920, 1080),
            concat_clip("b.mp4", 0.5, 5.0, 5.0, 1920, 1080),
        ];
        let join = Some(XfadeJoin::at_cut(5.0, 1.0, TransitionAlignment::Center, "fade"));

        // Length mismatch, both directions.
        for joins in [Vec::new(), vec![join.clone(), join.clone()]] {
            let err = build_xfade_export_args(&clips, &joins, Path::new("joined.mp4"))
                .expect_err("joins length must match clips - 1");
            assert!(err.contains("joins.len()"), "{err}");
        }
        // Empty output.
        let err = build_xfade_export_args(&clips, &[join.clone()], Path::new(""))
            .expect_err("empty output must fail");
        assert!(err.contains("output"), "{err}");
        // fps is required on every clip when any join is present,
        // even at speed 1.0 (the normalization emits it).
        let mut bad_fps = clips.clone();
        bad_fps[1].fps = 0.0;
        let err = build_xfade_export_args(&bad_fps, &[join.clone()], Path::new("joined.mp4"))
            .expect_err("bad fps with an xfade join must fail");
        assert!(err.contains("clips[1]") && err.contains("fps"), "{err}");
        // Window end past the accumulated extended length: A is
        // only 2s long, the Center window at cut 2 ends at 2.5.
        let short = [
            concat_clip("a.mp4", 0.0, 2.0, 0.0, 1920, 1080),
            concat_clip("b.mp4", 0.0, 3.0, 2.0, 1920, 1080),
        ];
        let late = [Some(XfadeJoin::at_cut(2.0, 1.0, TransitionAlignment::Center, "fade"))];
        let err = build_xfade_export_args(&short, &late, Path::new("joined.mp4"))
            .expect_err("window past accumulated length must fail");
        assert!(
            err.contains("joins[0]") && err.contains("window end") && err.contains("accumulated"),
            "{err}"
        );
        // Unsupported ffmpeg transition name reaches the join filter.
        let glitch = [Some(XfadeJoin::at_cut(5.0, 1.0, TransitionAlignment::Center, "glitch"))];
        let err = build_xfade_export_args(&clips, &glitch, Path::new("joined.mp4"))
            .expect_err("unsupported transition must fail");
        assert!(err.contains("glitch"), "{err}");
        // A constant-speed != 1 clip keeps its speed chain AND gains
        // the xfade normalization after the scale.
        let mut sped = clips.clone();
        sped[0].speed = 2.0;
        sped[0].out_sec = 11.0;
        let args = build_xfade_export_args(&sped, &[join], Path::new("joined.mp4"))
            .expect("sped xfade clip builds");
        let joined = str_args(&args).join(" ");
        assert!(
            joined.contains(",setpts=PTS/2,fps=30,scale=1920:1080:flags=lanczos,fps=30,format=yuv420p[v0]"),
            "{joined}"
        );
    }

    // --- concat caption burn-in: build_concat_export_args_with_burnin --
    // (CAPTION-BURNIN-DESIGN native section; EXPORT-RUNNER-INTEGRATION-
    // SPEC §10 post-concat segment, §8 stage naming) --------------------

    #[test]
    fn build_concat_export_args_with_burnin_none_is_byte_identical() {
        // Baseline invariant: `None` delegates, so single- and
        // multi-clip argv are byte-identical to the plain builder.
        for clips in [
            vec![concat_clip("only.mp4", 0.0, 1.0, 0.0, 640, 360)],
            vec![
                concat_clip("a.mp4", 0.0, 2.5, 0.0, 1920, 1080),
                concat_clip("b.mp4", 1.0, 4.0, 2.5, 1280, 720),
            ],
        ] {
            assert_eq!(
                build_concat_export_args_with_burnin(&clips, Path::new("joined.mp4"), None)
                    .expect("None burn-in builds"),
                build_concat_export_args(&clips, Path::new("joined.mp4"))
                    .expect("plain concat builds")
            );
        }
    }

    #[test]
    fn build_concat_export_args_with_burnin_exact_golden_two_clips() {
        // Golden argv: the plain two-clip graph plus the §10
        // post-concat segment `;[v]subtitles='<esc>'[vout]` LAST in
        // the single `-filter_complex` element, and `-map [vout]`
        // in place of `[v]`. The Windows sidecar path pins the
        // §5.2 escaping inside the concat graph.
        let clips = [
            concat_clip("a.mp4", 0.0, 2.5, 0.0, 1920, 1080),
            concat_clip("b.mp4", 1.0, 4.0, 2.5, 1280, 720),
        ];
        let args = build_concat_export_args_with_burnin(
            &clips,
            Path::new("joined.mp4"),
            Some(Path::new(r"C:\Users\A B\cap,test\captions.ass")),
        )
        .expect("two clips with burn-in build");
        let a = str_args(&args);
        let expected: Vec<String> = [
            "-y",
            "-protocol_whitelist",
            "file",
            "-i",
            "a.mp4",
            "-protocol_whitelist",
            "file",
            "-i",
            "b.mp4",
            "-filter_complex",
            "[0:v]trim=start=0:end=2.5,setpts=PTS-STARTPTS,scale=1920:1080:flags=lanczos[v0];[1:v]trim=start=1:end=4,setpts=PTS-STARTPTS,scale=1920:1080:flags=lanczos[v1];[v0][v1]concat=n=2:v=1:a=0[v];[v]subtitles='C\\:/Users/A B/cap,test/captions.ass'[vout]",
            "-map",
            "[vout]",
            "-c:v",
            "libx264",
            "-crf",
            "18",
            "-preset",
            "medium",
            "-movflags",
            "+faststart",
            "joined.mp4",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(a, expected);
        // No extra input for the sidecar: still one whitelist pair
        // and one `-i` per clip.
        assert_eq!(a.iter().filter(|arg| arg.as_str() == "-i").count(), 2);
    }

    #[test]
    fn build_concat_export_args_with_burnin_single_clip_golden() {
        // Single clip: no concat node; the scale chain labels [v]
        // and the same trailing segment appends after it.
        let clips = [concat_clip("in one.mp4", 0.5, 1.5, 0.0, 640, 360)];
        let args = build_concat_export_args_with_burnin(
            &clips,
            Path::new("single.mp4"),
            Some(Path::new("/tmp/captions.ass")),
        )
        .expect("one clip with burn-in builds");
        let a = str_args(&args);
        assert!(
            pair(
                &a,
                "-filter_complex",
                "[0:v]trim=start=0.5:end=1.5,setpts=PTS-STARTPTS,scale=640:360:flags=lanczos[v];[v]subtitles='/tmp/captions.ass'[vout]"
            ),
            "{}",
            a.join(" ")
        );
        assert!(!a.iter().any(|x| x.contains("concat=")), "{}", a.join(" "));
        assert!(pair(&a, "-map", "[vout]"), "{}", a.join(" "));
        assert!(!pair(&a, "-map", "[v]"), "{}", a.join(" "));
        assert_eq!(a.last().map(String::as_str), Some("single.mp4"));
    }

    #[test]
    fn build_concat_export_args_with_burnin_escape_rejects_propagate() {
        // Unrepresentable sidecar paths: the escaper's named Err
        // propagates verbatim (no stage prefix, no wrapping).
        let clips = [concat_clip("a.mp4", 0.0, 2.0, 0.0, 1920, 1080)];
        for path in [
            r"C:\Users\O'Brien\captions.ass",
            "/tmp/cap\ntest/captions.ass",
            "https://example.com/captions.ass",
            "",
        ] {
            let err = build_concat_export_args_with_burnin(
                &clips,
                Path::new("joined.mp4"),
                Some(Path::new(path)),
            )
            .expect_err("unrepresentable burn-in path must be rejected");
            assert_eq!(
                err,
                escape_subtitles_filter_path(Path::new(path))
                    .expect_err("the escaper itself must reject this path"),
                "path={path:?}"
            );
        }
        // Clip validation still applies with a representable path.
        let err = build_concat_export_args_with_burnin(
            &[],
            Path::new("joined.mp4"),
            Some(Path::new("/tmp/captions.ass")),
        )
        .expect_err("empty clips must fail");
        assert!(err.contains("clips must not be empty"), "{err}");
    }

    // --- LUT+burn-in builders: *_with_lut_burnin (T2551) ----------------
    // The terminal label is `[v]` in every all-base concat/xfade
    // shape, so LUT splices there BEFORE any `subtitles` segment
    // (which is retargeted at `[vlut]` when both are present);
    // neither-argument calls delegate to the plain builders
    // byte-identically and burn-in-only calls reproduce the
    // burn-in builders' argv. The overlay `[vout] -> [vfinal]`
    // shapes are golden-tested with the overlay builders above
    // (T2587).

    #[test]
    fn build_concat_export_args_with_lut_burnin_neither_delegates_and_burnin_only_matches() {
        for clips in [
            vec![concat_clip("only.mp4", 0.0, 1.0, 0.0, 640, 360)],
            vec![
                concat_clip("a.mp4", 0.0, 2.5, 0.0, 1920, 1080),
                concat_clip("b.mp4", 1.0, 4.0, 2.5, 1280, 720),
            ],
        ] {
            // Neither: byte-identical to the plain builder.
            assert_eq!(
                build_concat_export_args_with_lut_burnin(
                    &clips,
                    Path::new("joined.mp4"),
                    None,
                    None,
                )
                .expect("neither LUT nor burn-in builds"),
                build_concat_export_args(&clips, Path::new("joined.mp4"))
                    .expect("plain concat builds")
            );
            // Burn-in only: exactly the burn-in builder's argv (the
            // T2551 surgery generalization is byte-identical here).
            assert_eq!(
                build_concat_export_args_with_lut_burnin(
                    &clips,
                    Path::new("joined.mp4"),
                    None,
                    Some(Path::new("/tmp/captions.ass")),
                )
                .expect("burn-in only builds"),
                build_concat_export_args_with_burnin(
                    &clips,
                    Path::new("joined.mp4"),
                    Some(Path::new("/tmp/captions.ass")),
                )
                .expect("burn-in builder builds")
            );
        }
    }

    #[test]
    fn build_concat_export_args_with_lut_burnin_lut_only_golden_verbatim_segment() {
        // Golden argv: the plain two-clip graph plus
        // `;[v]<segment>[vout]` LAST, `-map [vout]`. The segment
        // arrives pre-escaped (as `crate::color` builds it) and is
        // spliced VERBATIM -- the escaped drive colon, space, and
        // comma inside its quotes reach the graph untouched.
        let clips = [
            concat_clip("a.mp4", 0.0, 2.5, 0.0, 1920, 1080),
            concat_clip("b.mp4", 1.0, 4.0, 2.5, 1280, 720),
        ];
        let lut_segment = r"lut3d='C\:/Users/A B/look,cube.cube'";
        let args = build_concat_export_args_with_lut_burnin(
            &clips,
            Path::new("joined.mp4"),
            Some(lut_segment),
            None,
        )
        .expect("two clips with LUT build");
        let a = str_args(&args);
        assert!(
            pair(
                &a,
                "-filter_complex",
                r#"[0:v]trim=start=0:end=2.5,setpts=PTS-STARTPTS,scale=1920:1080:flags=lanczos[v0];[1:v]trim=start=1:end=4,setpts=PTS-STARTPTS,scale=1920:1080:flags=lanczos[v1];[v0][v1]concat=n=2:v=1:a=0[v];[v]lut3d='C\:/Users/A B/look,cube.cube'[vout]"#
            ),
            "{}",
            a.join(" ")
        );
        assert!(pair(&a, "-map", "[vout]"), "{}", a.join(" "));
        assert!(!pair(&a, "-map", "[v]"), "{}", a.join(" "));
        assert!(!a.iter().any(|x| x.contains("subtitles=")), "{}", a.join(" "));
        // Verbatim-splice proof: the exact segment bytes sit
        // between the terminal labels, unescaped/unreshaped, and
        // no extra `-i` is added for the `.cube` file.
        let graph_pos = a
            .iter()
            .position(|arg| arg == "-filter_complex")
            .expect("-filter_complex present");
        assert!(
            a[graph_pos + 1].ends_with(&format!(";[v]{lut_segment}[vout]")),
            "{}",
            a[graph_pos + 1]
        );
        assert_eq!(a.iter().filter(|arg| arg.as_str() == "-i").count(), 2);
    }

    #[test]
    fn build_concat_export_args_with_lut_burnin_both_orders_lut_before_subtitles() {
        let clips = [
            concat_clip("a.mp4", 0.0, 2.5, 0.0, 1920, 1080),
            concat_clip("b.mp4", 1.0, 4.0, 2.5, 1280, 720),
        ];
        let args = build_concat_export_args_with_lut_burnin(
            &clips,
            Path::new("joined.mp4"),
            Some("lut3d='/tmp/look.cube'"),
            Some(Path::new("/tmp/captions.ass")),
        )
        .expect("two clips with LUT and burn-in build");
        let a = str_args(&args);
        // `[v]lut...[vlut]` then `[vlut]subtitles...[vout]`: the
        // burn-in surgery retargeted at `[vlut]`, subtitles LAST.
        assert!(
            pair(
                &a,
                "-filter_complex",
                "[0:v]trim=start=0:end=2.5,setpts=PTS-STARTPTS,scale=1920:1080:flags=lanczos[v0];[1:v]trim=start=1:end=4,setpts=PTS-STARTPTS,scale=1920:1080:flags=lanczos[v1];[v0][v1]concat=n=2:v=1:a=0[v];[v]lut3d='/tmp/look.cube'[vlut];[vlut]subtitles='/tmp/captions.ass'[vout]"
            ),
            "{}",
            a.join(" ")
        );
        assert!(pair(&a, "-map", "[vout]"), "{}", a.join(" "));
        assert!(!pair(&a, "-map", "[vlut]"), "{}", a.join(" "));
        let graph_pos = a
            .iter()
            .position(|arg| arg == "-filter_complex")
            .expect("-filter_complex present");
        let graph = &a[graph_pos + 1];
        let lut_pos = graph.find("lut3d=").expect("LUT segment present");
        let subtitles_pos = graph.find("subtitles=").expect("subtitles segment present");
        assert!(lut_pos < subtitles_pos, "LUT must precede subtitles: {graph}");
        // Escape-first still holds with a LUT segment present: an
        // unrepresentable sidecar rejects verbatim, before clip
        // validation (empty clips would fail in the base builder).
        let bad_path = Path::new(r"C:\Users\O'Brien\captions.ass");
        let err = build_concat_export_args_with_lut_burnin(
            &clips,
            Path::new("joined.mp4"),
            Some("lut3d='/tmp/look.cube'"),
            Some(bad_path),
        )
        .expect_err("apostrophe burn-in path must fail before any argv is built");
        assert_eq!(
            err,
            escape_subtitles_filter_path(bad_path)
                .expect_err("the escaper itself must reject this path")
        );
        let err = build_concat_export_args_with_lut_burnin(
            &[],
            Path::new("joined.mp4"),
            Some("lut3d='/tmp/look.cube'"),
            Some(bad_path),
        )
        .expect_err("escape error must win over empty-clips validation");
        assert!(err.contains("single quote"), "{err}");
    }

    #[test]
    fn build_xfade_export_args_with_lut_burnin_golden_and_none_delegates() {
        use crate::transitions::TransitionAlignment;
        let clips = [
            concat_clip("a.mp4", 0.0, 5.5, 0.0, 1920, 1080),
            concat_clip("b.mp4", 0.5, 5.0, 5.0, 1920, 1080),
        ];
        let joins = [Some(XfadeJoin::at_cut(5.0, 1.0, TransitionAlignment::Center, "fade"))];
        let lut_segment = "lut3d='/tmp/look.cube'";
        // Neither delegates to the plain xfade builder byte-identically.
        assert_eq!(
            build_xfade_export_args_with_lut_burnin(
                &clips,
                &joins,
                Path::new("joined.mp4"),
                None,
                None,
            )
            .expect("None/None delegates"),
            build_xfade_export_args(&clips, &joins, Path::new("joined.mp4"))
                .expect("plain xfade builds")
        );
        // Burn-in only is exactly the xfade burn-in builder's argv.
        assert_eq!(
            build_xfade_export_args_with_lut_burnin(
                &clips,
                &joins,
                Path::new("joined.mp4"),
                None,
                Some(Path::new("/tmp/captions.ass")),
            )
            .expect("burn-in only builds"),
            build_xfade_export_args_with_burnin(
                &clips,
                &joins,
                Path::new("joined.mp4"),
                Some(Path::new("/tmp/captions.ass")),
            )
            .expect("xfade burn-in builder builds")
        );
        // All-`None` joins delegate through the concat graph and
        // its `[v]` terminal, so LUT composition matches the
        // concat LUT builder exactly.
        assert_eq!(
            build_xfade_export_args_with_lut_burnin(
                &clips,
                &[None],
                Path::new("joined.mp4"),
                Some(lut_segment),
                None,
            )
            .expect("all-None joins with LUT build"),
            build_concat_export_args_with_lut_burnin(
                &clips,
                Path::new("joined.mp4"),
                Some(lut_segment),
                None,
            )
            .expect("concat with LUT builds")
        );
        // LUT only splices onto the xfade fold's terminal `[v]`.
        let args = build_xfade_export_args_with_lut_burnin(
            &clips,
            &joins,
            Path::new("joined.mp4"),
            Some(lut_segment),
            None,
        )
        .expect("xfade with LUT builds");
        let a = str_args(&args);
        assert!(
            pair(
                &a,
                "-filter_complex",
                "[0:v]trim=start=0:end=5.5,setpts=PTS-STARTPTS,scale=1920:1080:flags=lanczos,fps=30,format=yuv420p[v0];[1:v]trim=start=0.5:end=5,setpts=PTS-STARTPTS,scale=1920:1080:flags=lanczos,fps=30,format=yuv420p[v1];[v0][v1]xfade=transition=fade:duration=1:offset=4.5[v];[v]lut3d='/tmp/look.cube'[vout]"
            ),
            "{}",
            a.join(" ")
        );
        assert!(pair(&a, "-map", "[vout]"), "{}", a.join(" "));
        assert!(!pair(&a, "-map", "[v]"), "{}", a.join(" "));
        // Both: LUT before subtitles, burn-in retargeted at `[vlut]`.
        let args = build_xfade_export_args_with_lut_burnin(
            &clips,
            &joins,
            Path::new("joined.mp4"),
            Some(lut_segment),
            Some(Path::new("/tmp/captions.ass")),
        )
        .expect("xfade with LUT and burn-in builds");
        let a = str_args(&args);
        assert!(
            pair(
                &a,
                "-filter_complex",
                "[0:v]trim=start=0:end=5.5,setpts=PTS-STARTPTS,scale=1920:1080:flags=lanczos,fps=30,format=yuv420p[v0];[1:v]trim=start=0.5:end=5,setpts=PTS-STARTPTS,scale=1920:1080:flags=lanczos,fps=30,format=yuv420p[v1];[v0][v1]xfade=transition=fade:duration=1:offset=4.5[v];[v]lut3d='/tmp/look.cube'[vlut];[vlut]subtitles='/tmp/captions.ass'[vout]"
            ),
            "{}",
            a.join(" ")
        );
        assert!(pair(&a, "-map", "[vout]"), "{}", a.join(" "));
        let graph_pos = a
            .iter()
            .position(|arg| arg == "-filter_complex")
            .expect("-filter_complex present");
        let graph = &a[graph_pos + 1];
        assert!(
            graph.find("lut3d=").expect("LUT segment present")
                < graph.find("subtitles=").expect("subtitles segment present"),
            "LUT must precede subtitles: {graph}"
        );
        // Escape-first precedence matches the xfade burn-in builder.
        let err = build_xfade_export_args_with_lut_burnin(
            &clips,
            &joins,
            Path::new("joined.mp4"),
            Some(lut_segment),
            Some(Path::new("/tmp/cap'test/captions.ass")),
        )
        .expect_err("apostrophe burn-in path must fail");
        assert!(err.contains("single quote"), "{err}");
    }

    // --- stage runner: run_concat_stage (Phase 1, stage 'video') -------
    //
    // No real ffmpeg is spawned in these tests: the missing-binary
    // path fails the exists-check, the directory path passes it but
    // fails to spawn, and the invalid-clips path fails in the builder
    // before either.

    /// A path under the temp dir that does not exist, unique per
    /// process so parallel test runs cannot collide with a real file.
    fn concat_stage_missing_ffmpeg_path() -> PathBuf {
        std::env::temp_dir().join(format!(
            "openreel-t1441-missing-ffmpeg-{}",
            std::process::id()
        ))
    }

    #[test]
    fn run_concat_stage_missing_ffmpeg_is_stage_named_not_found() {
        let ffmpeg = concat_stage_missing_ffmpeg_path();
        let _ = std::fs::remove_file(&ffmpeg);
        let clips = [concat_clip("a.mp4", 0.0, 2.0, 0.0, 1920, 1080)];
        let err = run_concat_stage(&ffmpeg, &clips, Path::new("joined.mp4"))
            .expect_err("missing ffmpeg must be rejected");
        assert_eq!(
            err,
            format!("stage 'video': ffmpeg not found: {}", ffmpeg.display())
        );
        // The exists-check runs FIRST: even an empty clip list (which
        // the builder would reject) still reports the missing binary.
        let err = run_concat_stage(&ffmpeg, &[], Path::new("joined.mp4"))
            .expect_err("missing ffmpeg must be rejected before the builder runs");
        assert_eq!(
            err,
            format!("stage 'video': ffmpeg not found: {}", ffmpeg.display())
        );
    }

    #[test]
    fn run_concat_stage_directory_as_ffmpeg_is_spawn_err() {
        // The temp dir exists, so the exists-check passes and the
        // failure must come from the spawn itself.
        let dir = std::env::temp_dir();
        let clips = [concat_clip("a.mp4", 0.0, 2.0, 0.0, 1920, 1080)];
        let err = run_concat_stage(&dir, &clips, Path::new("joined.mp4"))
            .expect_err("a directory cannot be spawned as ffmpeg");
        assert!(err.contains("stage 'video'"), "{err}");
        assert!(
            err.contains("failed to spawn ffmpeg program"),
            "{err}"
        );
        assert!(err.contains(&dir.display().to_string()), "{err}");
    }

    #[test]
    fn run_concat_stage_invalid_clips_fail_before_spawn() {
        // Empty clips: the builder's Err propagates wrapped in the
        // stage prefix -- even though "." used as ffmpeg here exists
        // (passes the exists-check) but would fail to spawn if
        // reached, so the builder-named error proves validation
        // happened before any spawn was attempted.
        let err =
            run_concat_stage(Path::new("."), &[], Path::new("joined.mp4"))
                .expect_err("empty clips must be rejected by the builder");
        assert!(err.contains("stage 'video'"), "{err}");
        assert!(err.contains("clips must not be empty"), "{err}");
        assert!(!err.contains("ffmpeg not found"), "{err}");
        assert!(!err.contains("failed to spawn"), "{err}");
    }

    #[test]
    fn run_concat_stage_with_burnin_missing_ffmpeg_is_stage_named_not_found() {
        let ffmpeg = concat_stage_missing_ffmpeg_path();
        let _ = std::fs::remove_file(&ffmpeg);
        let clips = [concat_clip("a.mp4", 0.0, 2.0, 0.0, 1920, 1080)];
        let err = run_concat_stage_with_burnin(
            &ffmpeg,
            &clips,
            Path::new("joined.mp4"),
            Some(Path::new("/tmp/captions.ass")),
        )
        .expect_err("missing ffmpeg must be rejected");
        assert_eq!(
            err,
            format!("stage 'video': ffmpeg not found: {}", ffmpeg.display())
        );
        // Exists-first: even an unrepresentable burn-in path (which
        // the builder would reject) still reports the missing binary.
        let err = run_concat_stage_with_burnin(
            &ffmpeg,
            &clips,
            Path::new("joined.mp4"),
            Some(Path::new(r"C:\Users\O'Brien\captions.ass")),
        )
        .expect_err("missing ffmpeg must be rejected before the builder runs");
        assert_eq!(
            err,
            format!("stage 'video': ffmpeg not found: {}", ffmpeg.display())
        );
    }

    #[test]
    fn run_concat_stage_with_burnin_escape_err_before_spawn() {
        // "." exists (passes the exists-check) but would fail to
        // spawn if reached, so the escaper's wrapped named error
        // proves the builder ran before any spawn.
        let clips = [concat_clip("a.mp4", 0.0, 2.0, 0.0, 1920, 1080)];
        let err = run_concat_stage_with_burnin(
            Path::new("."),
            &clips,
            Path::new("joined.mp4"),
            Some(Path::new("/tmp/cap'test/captions.ass")),
        )
        .expect_err("apostrophe burn-in path must be rejected by the builder");
        assert!(err.starts_with("stage 'video': caption burn-in path"), "{err}");
        assert!(err.contains("single quote"), "{err}");
        assert_eq!(err.matches("stage 'video':").count(), 1, "{err}");
        assert!(!err.contains("failed to spawn"), "{err}");
    }

    #[test]
    fn run_concat_stage_observed_with_burnin_missing_ffmpeg_and_cancel_first() {
        let ffmpeg = concat_stage_missing_ffmpeg_path();
        let _ = std::fs::remove_file(&ffmpeg);
        let clips = [concat_clip("a.mp4", 0.0, 2.0, 0.0, 1920, 1080)];
        let err = run_concat_stage_observed_with_burnin(
            &ffmpeg,
            &clips,
            Path::new("joined.mp4"),
            Some(Path::new("/tmp/captions.ass")),
            &StageObserver::noop(),
            2.0,
        )
        .expect_err("missing ffmpeg must be rejected");
        assert_eq!(
            err,
            format!("stage 'video': ffmpeg not found: {}", ffmpeg.display())
        );
        // Cancellation still wins over everything (bare, no prefix).
        let output = std::env::temp_dir().join(format!(
            "openreel-t1603-cancelled-concat-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&output);
        let err = run_concat_stage_observed_with_burnin(
            Path::new("."),
            &clips,
            &output,
            Some(Path::new("/tmp/captions.ass")),
            &cancelled_stage_observer(),
            2.0,
        )
        .expect_err("pre-set cancellation must be rejected before spawn");
        assert_eq!(err, STAGE_CANCELLED_ERROR);
        assert!(!output.exists(), "cancelled stage must not create output");
    }

    #[test]
    fn run_concat_stage_with_lut_burnin_missing_ffmpeg_is_stage_named_not_found() {
        let ffmpeg = concat_stage_missing_ffmpeg_path();
        let _ = std::fs::remove_file(&ffmpeg);
        let clips = [concat_clip("a.mp4", 0.0, 2.0, 0.0, 1920, 1080)];
        let err = run_concat_stage_with_lut_burnin(
            &ffmpeg,
            &clips,
            Path::new("joined.mp4"),
            Some("lut3d='/tmp/look.cube'"),
            Some(Path::new("/tmp/captions.ass")),
        )
        .expect_err("missing ffmpeg must be rejected");
        assert_eq!(
            err,
            format!("stage 'video': ffmpeg not found: {}", ffmpeg.display())
        );
        // Exists-first: even an unrepresentable burn-in path (which
        // the builder would reject) still reports the missing binary.
        let err = run_concat_stage_with_lut_burnin(
            &ffmpeg,
            &clips,
            Path::new("joined.mp4"),
            Some("lut3d='/tmp/look.cube'"),
            Some(Path::new(r"C:\Users\O'Brien\captions.ass")),
        )
        .expect_err("missing ffmpeg must be rejected before the builder runs");
        assert_eq!(
            err,
            format!("stage 'video': ffmpeg not found: {}", ffmpeg.display())
        );
        // And the xfade sync sibling keeps the same order.
        let err = run_xfade_stage_with_lut_burnin(
            &ffmpeg,
            &clips,
            &[],
            Path::new("joined.mp4"),
            Some("lut3d='/tmp/look.cube'"),
            None,
        )
        .expect_err("missing ffmpeg must be rejected by the xfade LUT runner too");
        assert_eq!(
            err,
            format!("stage 'video': ffmpeg not found: {}", ffmpeg.display())
        );
    }

    #[test]
    fn run_concat_stage_observed_with_lut_burnin_missing_ffmpeg_and_cancel_first() {
        let ffmpeg = concat_stage_missing_ffmpeg_path();
        let _ = std::fs::remove_file(&ffmpeg);
        let clips = [concat_clip("a.mp4", 0.0, 2.0, 0.0, 1920, 1080)];
        let err = run_concat_stage_observed_with_lut_burnin(
            &ffmpeg,
            &clips,
            Path::new("joined.mp4"),
            Some("lut3d='/tmp/look.cube'"),
            Some(Path::new("/tmp/captions.ass")),
            &StageObserver::noop(),
            2.0,
        )
        .expect_err("missing ffmpeg must be rejected");
        assert_eq!(
            err,
            format!("stage 'video': ffmpeg not found: {}", ffmpeg.display())
        );
        // Cancellation still wins over everything (bare, no prefix).
        let output = std::env::temp_dir().join(format!(
            "openreel-t2551-cancelled-concat-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&output);
        let err = run_concat_stage_observed_with_lut_burnin(
            Path::new("."),
            &clips,
            &output,
            Some("lut3d='/tmp/look.cube'"),
            Some(Path::new("/tmp/captions.ass")),
            &cancelled_stage_observer(),
            2.0,
        )
        .expect_err("pre-set cancellation must be rejected before spawn");
        assert_eq!(err, STAGE_CANCELLED_ERROR);
        assert!(!output.exists(), "cancelled stage must not create output");
    }

    #[test]
    fn run_xfade_stage_observed_with_lut_burnin_missing_ffmpeg_and_cancel_first() {
        use crate::transitions::TransitionAlignment;
        let ffmpeg = concat_stage_missing_ffmpeg_path();
        let _ = std::fs::remove_file(&ffmpeg);
        let clips = [
            concat_clip("a.mp4", 0.0, 5.5, 0.0, 1920, 1080),
            concat_clip("b.mp4", 0.5, 5.0, 5.0, 1920, 1080),
        ];
        let joins = [Some(XfadeJoin::at_cut(5.0, 1.0, TransitionAlignment::Center, "fade"))];
        let err = run_xfade_stage_observed_with_lut_burnin(
            &ffmpeg,
            &clips,
            &joins,
            Path::new("joined.mp4"),
            Some("lut3d='/tmp/look.cube'"),
            Some(Path::new("/tmp/captions.ass")),
            &StageObserver::noop(),
            5.0,
        )
        .expect_err("missing ffmpeg must be rejected");
        assert_eq!(
            err,
            format!("stage 'video': ffmpeg not found: {}", ffmpeg.display())
        );
        // Cancellation first, exactly as in the concat observed
        // runners: bare string, no spawn, no output.
        let output = std::env::temp_dir().join(format!(
            "openreel-t2551-cancelled-xfade-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&output);
        let err = run_xfade_stage_observed_with_lut_burnin(
            Path::new("."),
            &clips,
            &joins,
            &output,
            Some("lut3d='/tmp/look.cube'"),
            None,
            &cancelled_stage_observer(),
            5.0,
        )
        .expect_err("pre-set cancellation must be rejected before spawn");
        assert_eq!(err, STAGE_CANCELLED_ERROR);
        assert!(!output.exists(), "cancelled stage must not create output");
    }

    // --- final mux: build_final_mux_args / run_final_mux_stage -------
    // (Phase 1, stage 'mux', spec §3/§8/§13.8) -------------------------
    //
    // No real ffmpeg is spawned in these tests: the missing-binary
    // path fails the exists-check, the directory path passes it but
    // fails to spawn, and the empty-paths path fails in the builder
    // sentinel before either.

    #[test]
    fn build_final_mux_args_exact_golden_wav_mp4() {
        let args = build_final_mux_args(
            Path::new("video.mp4"),
            Some(Path::new("mixdown.wav")),
            Path::new("final.mp4"),
            &settings(),
        );
        let a = str_args(&args);
        // Golden argv (spec §13.8): stream-copied video, WAV encoded
        // to AAC at the settings bitrate (192k here), MP4 faststart,
        // one whitelist pair per `-i`, output last.
        let expected: Vec<String> = [
            "-y",
            "-protocol_whitelist",
            "file",
            "-i",
            "video.mp4",
            "-protocol_whitelist",
            "file",
            "-i",
            "mixdown.wav",
            "-map",
            "0:v:0",
            "-map",
            "1:a:0",
            "-c:v",
            "copy",
            "-c:a",
            "aac",
            "-b:a",
            "192k",
            "-movflags",
            "+faststart",
            "final.mp4",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(a, expected);
    }

    #[test]
    fn build_final_mux_args_exact_golden_no_wav_mp4() {
        let args = build_final_mux_args(
            Path::new("video.mp4"),
            None,
            Path::new("final.mp4"),
            &settings(),
        );
        let a = str_args(&args);
        // Golden argv without a WAV: no second input, no audio map,
        // and `-an` where the AAC pair would be (spec §13.8: the
        // no-WAV variant omits the audio map).
        let expected: Vec<String> = [
            "-y",
            "-protocol_whitelist",
            "file",
            "-i",
            "video.mp4",
            "-map",
            "0:v:0",
            "-c:v",
            "copy",
            "-an",
            "-movflags",
            "+faststart",
            "final.mp4",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(a, expected);
        assert!(!pair(&a, "-map", "1:a:0"), "{}", a.join(" "));
        assert!(!a.iter().any(|x| x == "-c:a"), "{}", a.join(" "));
        assert!(!a.iter().any(|x| x == "-b:a"), "{}", a.join(" "));
        assert!(!a.iter().any(|x| x == "aac"), "{}", a.join(" "));
    }

    #[test]
    fn build_final_mux_args_mkv_emits_matroska_without_faststart() {
        // `.mkv` and `.MKV` alike: explicit matroska muxer before the
        // output, no MP4-only faststart anywhere, and the audio tail
        // (AAC at the settings bitrate) unchanged.
        for output in ["final.mkv", "final.MKV"] {
            let args = build_final_mux_args(
                Path::new("video.mp4"),
                Some(Path::new("mixdown.wav")),
                Path::new(output),
                &settings(),
            );
            let a = str_args(&args);
            assert!(pair(&a, "-f", "matroska"), "{output}: {}", a.join(" "));
            assert_eq!(a.iter().filter(|arg| arg.as_str() == "-f").count(), 1);
            let f_pos = a.iter().position(|arg| arg == "-f").expect("-f present");
            assert!(
                f_pos + 1 < a.len() - 1,
                "{output}: matroska pair must precede output: {}",
                a.join(" ")
            );
            assert_eq!(a.last().map(String::as_str), Some(output));
            assert!(!a.iter().any(|x| x == "-movflags"), "{output}: {}", a.join(" "));
            assert!(!a.iter().any(|x| x == "+faststart"), "{output}: {}", a.join(" "));
            assert!(pair(&a, "-c:v", "copy"), "{output}: {}", a.join(" "));
            assert!(pair(&a, "-map", "1:a:0"), "{output}: {}", a.join(" "));
            assert!(pair(&a, "-c:a", "aac"), "{output}: {}", a.join(" "));
            assert!(pair(&a, "-b:a", "192k"), "{output}: {}", a.join(" "));
        }

        // `.MP4` (any case) is the inferred-MP4 case: faststart, no `-f`.
        let args = build_final_mux_args(
            Path::new("video.mp4"),
            None,
            Path::new("final.MP4"),
            &settings(),
        );
        let a = str_args(&args);
        assert!(pair(&a, "-movflags", "+faststart"), "{}", a.join(" "));
        assert!(!a.iter().any(|x| x == "-f"), "{}", a.join(" "));
        assert_eq!(a.last().map(String::as_str), Some("final.MP4"));
    }

    #[test]
    fn build_final_mux_args_container_keyed_on_extension_not_settings_format() {
        // The container tail mirrors `build_concat_export_args`: the
        // OUTPUT extension decides, so `settings.format` never
        // overrides it in either direction (the documented deviation
        // from the spec's §12 "by `settings.format`" wording).
        let mut s = settings();
        s.format = ExportFormat::Mkv;
        let args = build_final_mux_args(
            Path::new("video.mp4"),
            Some(Path::new("mixdown.wav")),
            Path::new("final.mp4"),
            &s,
        );
        let a = str_args(&args);
        assert!(pair(&a, "-movflags", "+faststart"), "{}", a.join(" "));
        assert!(!pair(&a, "-f", "matroska"), "{}", a.join(" "));

        s.format = ExportFormat::Mp4;
        let args = build_final_mux_args(
            Path::new("video.mp4"),
            Some(Path::new("mixdown.wav")),
            Path::new("final.mkv"),
            &s,
        );
        let a = str_args(&args);
        assert!(pair(&a, "-f", "matroska"), "{}", a.join(" "));
        assert!(!a.iter().any(|x| x == "-movflags"), "{}", a.join(" "));
    }

    #[test]
    fn final_mux_audio_bitrate_zero_defaults_to_192_and_clamps_32_to_512() {
        // `0` is the mux-specific default (192k, the `ExportSettings`
        // default) -- unlike `build_ffmpeg_args`, which omits `-b:a`
        // at `0`; every other value takes the shared 32..=512 clamp.
        let mut s = settings();
        for (kbps, expected) in [
            (0u32, "192k"),
            (1, "32k"),
            (31, "32k"),
            (32, "32k"),
            (128, "128k"),
            (192, "192k"),
            (512, "512k"),
            (1000, "512k"),
            (u32::MAX, "512k"),
        ] {
            s.audio_bitrate_kbps = kbps;
            let args = build_final_mux_args(
                Path::new("video.mp4"),
                Some(Path::new("mixdown.wav")),
                Path::new("final.mp4"),
                &s,
            );
            let a = str_args(&args);
            assert!(
                pair(&a, "-b:a", expected),
                "kbps={kbps}: expected -b:a {expected}: {}",
                a.join(" ")
            );
        }
    }

    #[test]
    fn build_final_mux_args_empty_paths_return_empty_sentinel() {
        // The documented "nothing to run" sentinel: a caller must not
        // spawn the empty argv (`run_final_mux_stage` Errs instead).
        assert!(
            build_final_mux_args(Path::new(""), None, Path::new("final.mp4"), &settings())
                .is_empty()
        );
        assert!(
            build_final_mux_args(Path::new("video.mp4"), None, Path::new(""), &settings())
                .is_empty()
        );
        assert!(
            build_final_mux_args(
                Path::new("video.mp4"),
                Some(Path::new("")),
                Path::new("final.mp4"),
                &settings(),
            )
            .is_empty()
        );
        assert!(
            !build_final_mux_args(
                Path::new("video.mp4"),
                None,
                Path::new("final.mp4"),
                &settings(),
            )
            .is_empty()
        );
    }

    /// A path under the temp dir that does not exist, unique per
    /// process so parallel test runs cannot collide with a real file.
    fn final_mux_stage_missing_ffmpeg_path() -> PathBuf {
        std::env::temp_dir().join(format!(
            "openreel-t1442-missing-ffmpeg-{}",
            std::process::id()
        ))
    }

    #[test]
    fn run_final_mux_stage_missing_ffmpeg_is_stage_named_not_found() {
        let ffmpeg = final_mux_stage_missing_ffmpeg_path();
        let _ = std::fs::remove_file(&ffmpeg);
        let err = run_final_mux_stage(
            &ffmpeg,
            Path::new("video.mp4"),
            Some(Path::new("mixdown.wav")),
            Path::new("final.mp4"),
            &settings(),
        )
        .expect_err("missing ffmpeg must be rejected");
        assert_eq!(
            err,
            format!("stage 'mux': ffmpeg not found: {}", ffmpeg.display())
        );
        // The exists-check runs FIRST (mirroring `run_concat_stage`):
        // even an empty video path (which the builder would reject)
        // still reports the missing binary.
        let err = run_final_mux_stage(
            &ffmpeg,
            Path::new(""),
            None,
            Path::new("final.mp4"),
            &settings(),
        )
        .expect_err("missing ffmpeg must be rejected before the builder runs");
        assert_eq!(
            err,
            format!("stage 'mux': ffmpeg not found: {}", ffmpeg.display())
        );
    }

    #[test]
    fn run_final_mux_stage_directory_as_ffmpeg_is_spawn_err() {
        // The temp dir exists, so the exists-check passes and the
        // failure must come from the spawn itself.
        let dir = std::env::temp_dir();
        let err = run_final_mux_stage(
            &dir,
            Path::new("video.mp4"),
            Some(Path::new("mixdown.wav")),
            Path::new("final.mp4"),
            &settings(),
        )
        .expect_err("a directory cannot be spawned as ffmpeg");
        assert!(err.contains("stage 'mux'"), "{err}");
        assert!(
            err.contains("failed to spawn ffmpeg program"),
            "{err}"
        );
        assert!(err.contains(&dir.display().to_string()), "{err}");
    }

    #[test]
    fn run_final_mux_stage_empty_paths_fail_before_spawn() {
        // Empty video path: the builder's empty sentinel becomes a
        // stage-named Err -- even though "." used as ffmpeg here
        // exists (passes the exists-check) but would fail to spawn if
        // reached, so the named error proves validation happened
        // before any spawn was attempted.
        let err = run_final_mux_stage(
            Path::new("."),
            Path::new(""),
            None,
            Path::new("final.mp4"),
            &settings(),
        )
        .expect_err("empty video path must be rejected by the builder");
        assert!(err.contains("stage 'mux'"), "{err}");
        assert!(err.contains("must not be empty"), "{err}");
        assert!(!err.contains("ffmpeg not found"), "{err}");
        assert!(!err.contains("failed to spawn"), "{err}");
    }

    // --- loudness: run_loudnorm_two_pass_stage ------------------------
    // (LOUDNORM-RUNNER-SPEC Phase 1, stage 'loudness', §2.3/§6.4/§8) --
    //
    // Error-path only, like the sibling stage tests above: no real
    // ffmpeg is guaranteed in CI native tests, so both cases fail in
    // the measure pass (missing binary fails the editor-core runner's
    // `exists()` check; a directory passes it but fails to spawn)
    // before the apply pass could be reached. The apply-failed
    // wrapping uses the identical `map_err` pattern and its underlying
    // editor-core errors are covered by that crate's runner tests.

    /// A path under the temp dir that does not exist, unique per
    /// process so parallel test runs cannot collide with a real file.
    fn loudness_stage_missing_ffmpeg_path() -> PathBuf {
        std::env::temp_dir().join(format!(
            "openreel-t1476-missing-ffmpeg-{}",
            std::process::id()
        ))
    }

    #[test]
    fn run_loudnorm_two_pass_stage_missing_ffmpeg_is_measure_err_stage_named() {
        let ffmpeg = loudness_stage_missing_ffmpeg_path();
        let _ = std::fs::remove_file(&ffmpeg);
        let err = run_loudnorm_two_pass_stage(
            &ffmpeg,
            Path::new("mixdown.wav"),
            Path::new("loudnorm.wav"),
        )
        .expect_err("missing ffmpeg must be rejected by the measure pass");
        // The editor-core runner's named not-found error, wrapped
        // exactly once with the stage prefix -- no duplicate
        // exists-check lives in the stage fn itself.
        assert_eq!(
            err,
            format!(
                "stage 'loudness': measure failed: ffmpeg not found: {}",
                ffmpeg.display()
            )
        );
        assert!(!err.contains("apply failed"), "{err}");
    }

    #[test]
    fn run_loudnorm_two_pass_stage_directory_as_ffmpeg_is_measure_spawn_err_stage_named() {
        // The temp dir exists, so the runner's exists-check passes and
        // the failure must come from the measure spawn itself.
        let dir = std::env::temp_dir();
        let err = run_loudnorm_two_pass_stage(
            &dir,
            Path::new("mixdown.wav"),
            Path::new("loudnorm.wav"),
        )
        .expect_err("a directory cannot be spawned as ffmpeg");
        assert!(
            err.contains("stage 'loudness': measure failed:"),
            "{err}"
        );
        assert!(err.contains("failed to run ffmpeg"), "{err}");
        assert!(err.contains(&dir.display().to_string()), "{err}");
        assert!(!err.contains("apply failed"), "{err}");
    }

    // --- observed stages: StageObserver / progress parsing / spawn ----
    // (EXPORT-RUNNER-INTEGRATION-SPEC §6/§7) -----------------------------
    //
    // No real ffmpeg is spawned in these tests: the pure helpers are
    // table-tested, the missing-binary path fails the exists-check, the
    // directory path passes it but fails to spawn, and the
    // cancel-before-start path returns before any spawn.

    fn cancelled_stage_observer() -> StageObserver {
        let progress: Arc<dyn Fn(f32) + Send + Sync> = Arc::new(|_fraction: f32| {});
        StageObserver::new(progress, Arc::new(AtomicBool::new(true)))
    }

    #[test]
    fn parse_progress_time_us_table() {
        let cases: &[(&str, Option<u64>)] = &[
            // `out_time_us=` verbatim, at line start and after whitespace.
            ("out_time_us=1500000", Some(1_500_000)),
            ("out_time_us=0", Some(0)),
            ("out_time_us= 2000000", Some(2_000_000)),
            (" out_time_us=7", Some(7)),
            // `out_time=HH:MM:SS.ffffff` converted, fraction padded.
            ("out_time=00:00:01.500000", Some(1_500_000)),
            ("out_time=01:02:03.250000", Some(3_723_250_000)),
            ("out_time=00:00:00.000001", Some(1)),
            ("out_time=00:00:00.1", Some(100_000)),
            ("out_time=00:01:00", Some(60_000_000)),
            // Junk / malformed: wrong lines, wrong keys, bad numbers,
            // out-of-range fields, overflow, and negatives.
            ("", None),
            ("frame=42", None),
            ("progress=end", None),
            ("out_time_us=N/A", None),
            ("out_time_us=abc", None),
            ("out_time_us=99999999999999999999999", None),
            ("out_time=abc", None),
            ("out_time=00:60:00.000000", None),
            ("out_time=00:00:60.000000", None),
            ("out_time_us=-5", None),
            ("out_time=-00:00:01.000000", None),
            // Key must be at a token boundary; the distinct
            // `out_time_ms=` key is not this function's business.
            ("xout_time_us=7", None),
            ("out_time_ms=1500000", None),
        ];
        for (line, expected) in cases {
            assert_eq!(
                parse_progress_time_us(line),
                *expected,
                "line {line:?}"
            );
        }
    }

    #[test]
    fn progress_fraction_clamps_and_handles_zero_duration() {
        assert_eq!(progress_fraction(0, 10.0), 0.0);
        assert_eq!(progress_fraction(5_000_000, 10.0), 0.5);
        assert_eq!(progress_fraction(10_000_000, 10.0), 1.0);
        // Overrun clamps to 1.0, never above.
        assert_eq!(progress_fraction(20_000_000, 10.0), 1.0);
        // No usable denominator -> 0.0 (never a jump to complete).
        assert_eq!(progress_fraction(1_000_000, 0.0), 0.0);
        assert_eq!(progress_fraction(1_000_000, -2.0), 0.0);
        assert_eq!(progress_fraction(1_000_000, f64::NAN), 0.0);
        assert_eq!(progress_fraction(1_000_000, f64::INFINITY), 0.0);
    }

    #[test]
    fn insert_progress_args_inserts_before_output_and_never_duplicates() {
        let args: Vec<OsString> = ["-y", "-i", "a.mp4", "joined.mp4"]
            .iter()
            .map(OsString::from)
            .collect();
        let inserted = insert_progress_args(&args, OsStr::new("joined.mp4"));
        assert_eq!(
            str_args(&inserted),
            [
                "-y",
                "-i",
                "a.mp4",
                "-progress",
                "pipe:2",
                "-nostats",
                "joined.mp4"
            ],
            "pair immediately before the output, output preserved last"
        );
        assert_eq!(inserted.last(), Some(&OsString::from("joined.mp4")));

        // Already-present pair: argv byte-identical (spec §13.9).
        let present: Vec<OsString> = [
            "-y",
            "-i",
            "a.mp4",
            "-progress",
            "pipe:2",
            "-nostats",
            "joined.mp4",
        ]
        .iter()
        .map(OsString::from)
        .collect();
        assert_eq!(insert_progress_args(&present, OsStr::new("joined.mp4")), present);
    }

    #[test]
    fn stage_observer_noop_and_preset_cancelled() {
        let noop = StageObserver::noop();
        assert!(!noop.is_cancelled());
        (noop.progress)(0.25); // must be callable and inert

        assert!(cancelled_stage_observer().is_cancelled());
    }

    #[test]
    fn run_concat_stage_observed_missing_ffmpeg_is_stage_named_not_found() {
        let ffmpeg = concat_stage_missing_ffmpeg_path();
        let _ = std::fs::remove_file(&ffmpeg);
        let clips = [concat_clip("a.mp4", 0.0, 2.0, 0.0, 1920, 1080)];
        let err = run_concat_stage_observed(
            &ffmpeg,
            &clips,
            Path::new("joined.mp4"),
            &StageObserver::noop(),
            2.0,
        )
        .expect_err("missing ffmpeg must be rejected");
        assert_eq!(
            err,
            format!("stage 'video': ffmpeg not found: {}", ffmpeg.display())
        );
    }

    #[test]
    fn run_concat_stage_observed_directory_as_ffmpeg_is_spawn_err() {
        // The temp dir exists, so the exists-check passes and the
        // failure must come from the observed spawn itself.
        let dir = std::env::temp_dir();
        let clips = [concat_clip("a.mp4", 0.0, 2.0, 0.0, 1920, 1080)];
        let err = run_concat_stage_observed(
            &dir,
            &clips,
            Path::new("joined.mp4"),
            &StageObserver::noop(),
            2.0,
        )
        .expect_err("a directory cannot be spawned as ffmpeg");
        assert!(err.contains("stage 'video'"), "{err}");
        assert!(
            err.contains("failed to spawn ffmpeg program"),
            "{err}"
        );
        assert!(err.contains(&dir.display().to_string()), "{err}");
    }

    #[test]
    fn run_concat_stage_observed_cancel_before_start_spawns_nothing() {
        // "." exists (passes the exists-check) but would fail to spawn
        // if reached, so the bare cancelled error proves the pre-spawn
        // check fired first; the output must not be created.
        let output = std::env::temp_dir().join(format!(
            "openreel-t1548-cancelled-concat-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&output);
        let clips = [concat_clip("a.mp4", 0.0, 2.0, 0.0, 1920, 1080)];
        let err = run_concat_stage_observed(
            Path::new("."),
            &clips,
            &output,
            &cancelled_stage_observer(),
            2.0,
        )
        .expect_err("pre-set cancellation must be rejected before spawn");
        // Bare per spec §8 ("export cancelled" [no prefix; §7]), not
        // stage-prefixed like every other observed-stage error.
        assert_eq!(err, STAGE_CANCELLED_ERROR);
        assert!(!output.exists(), "cancelled stage must not create output");
    }

    #[test]
    fn run_loudnorm_two_pass_stage_observed_cancel_before_start() {
        // Pre-set flag: bare cancelled error before measure is reached
        // (the missing binary would otherwise be a measure error).
        let ffmpeg = loudness_stage_missing_ffmpeg_path();
        let _ = std::fs::remove_file(&ffmpeg);
        let err = run_loudnorm_two_pass_stage_observed(
            &ffmpeg,
            Path::new("mixdown.wav"),
            Path::new("loudnorm.wav"),
            &cancelled_stage_observer(),
        )
        .expect_err("pre-set cancellation must be rejected before measure");
        assert_eq!(err, STAGE_CANCELLED_ERROR);
    }

    // --- extractor: export_specs_from_project (Phase 0, spec §4/§13) --
    //
    // Fixtures follow the minimal-Project serde pattern in
    // `audio_mixdown.rs` extractor tests: a full `model::Project`
    // parsed from JSON, then JSON fields mutated per case.

    fn export_spec_fx_clip(
        id: &str,
        media_id: &str,
        track_id: &str,
        start: f64,
        duration: f64,
        in_point: f64,
    ) -> serde_json::Value {
        serde_json::json!({
            "id": id,
            "mediaId": media_id,
            "trackId": track_id,
            "startTime": start,
            "duration": duration,
            "inPoint": in_point,
            "outPoint": in_point + duration,
            "effects": [],
            "audioEffects": [],
            "transform": {"position": {"x": 0.5, "y": 0.5},
                          "scale": {"x": 1, "y": 1}, "rotation": 0,
                          "anchor": {"x": 0.5, "y": 0.5}, "opacity": 1},
            "volume": 1.0,
            "keyframes": []
        })
    }

    fn export_spec_fx_track(
        id: &str,
        track_type: &str,
        clips: Vec<serde_json::Value>,
    ) -> serde_json::Value {
        serde_json::json!({
            "id": id,
            "name": id,
            "type": track_type,
            "clips": clips,
            "transitions": [],
            "hidden": false,
            "muted": false,
            "solo": false
        })
    }

    /// Base project: a video track with two contiguous cuts (stored in
    /// REVERSE timeline order, second cut using the `(0, 0)` centre
    /// convention) plus a separate audio track. Timeline duration is
    /// stored as 6.0 (past the last clip end at 4.0).
    fn export_spec_fx_base() -> serde_json::Value {
        let mut clip_b = export_spec_fx_clip("clip-b", "m-b", "v1", 2.5, 1.5, 1.0);
        clip_b["transform"]["position"] = serde_json::json!({"x": 0, "y": 0});
        clip_b["transform"]["anchor"] = serde_json::json!({"x": 0, "y": 0});
        let clip_a = export_spec_fx_clip("clip-a", "m-a", "v1", 0.0, 2.5, 0.5);
        let video_track = export_spec_fx_track("v1", "video", vec![clip_b, clip_a]);

        let mut clip_au = export_spec_fx_clip("clip-au", "m-au", "a1", 0.0, 4.0, 0.0);
        clip_au["volume"] = serde_json::json!(0.8);
        let mut audio_track = export_spec_fx_track("a1", "audio", vec![clip_au]);
        audio_track["audioRack"] =
            serde_json::json!({"effects": [], "volume": 0.5, "pan": 0.0});

        serde_json::json!({
            "id": "p-extract",
            "name": "Extract Project",
            "createdAt": 0,
            "modifiedAt": 0,
            "settings": {"width": 1920, "height": 1080, "frameRate": 30.0,
                         "sampleRate": 48000, "channels": 2},
            "mediaLibrary": {"items": []},
            "timeline": {
                "tracks": [video_track, audio_track],
                "duration": 6.0,
                "masterAudioRack": {"effects": [], "volume": 0.5, "pan": 0.0}
            }
        })
    }

    fn export_spec_fx_parse(value: serde_json::Value) -> model::Project {
        serde_json::from_value(value).expect("minimal project JSON must parse")
    }

    fn export_spec_fx_paths(media_id: &str) -> Option<PathBuf> {
        Some(PathBuf::from(format!("media/{media_id}.mp4")))
    }

    #[test]
    fn export_specs_two_contiguous_cuts_exact_mapping_sort_and_audio() {
        let mut project = export_spec_fx_parse(export_spec_fx_base());

        let (video, audio, duration, _) =
            export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
                .expect("two contiguous cuts extract");
        // Exact mapping in timeline (sorted) order, output dims on
        // every clip (the builder stretches to the first clip).
        assert_eq!(
            video,
            vec![
                ExportClipSpec {
                    source: PathBuf::from("media/m-a.mp4"),
                    in_sec: 0.5,
                    out_sec: 3.0,
                    timeline_start: 0.0,
                    width: 1280,
                    height: 720,
                    speed: 1.0,
                    fps: 30.0,
                    stabilization: None,
                    color_grading: None,
                    crop: None,
                    chroma_key: None,
                    role: ClipRole::Base,
                },
                ExportClipSpec {
                    source: PathBuf::from("media/m-b.mp4"),
                    in_sec: 1.0,
                    out_sec: 2.5,
                    timeline_start: 2.5,
                    width: 1280,
                    height: 720,
                    speed: 1.0,
                    fps: 30.0,
                    stabilization: None,
                    color_grading: None,
                    crop: None,
                    chroma_key: None,
                    role: ClipRole::Base,
                },
            ]
        );
        assert!(build_concat_export_args(&video, Path::new("joined.mp4")).is_ok());
        // Duration from the stored timeline field (6.0 > last end 4.0).
        assert_eq!(duration, 6.0);
        // Audio via the reused mixdown extractor: gain folded
        // clip 0.8 x track 0.5 x master 0.5 = 0.2.
        assert_eq!(audio.len(), 1, "{audio:?}");
        assert_eq!(audio[0].source, PathBuf::from("media/m-au.mp4"));
        assert_eq!(audio[0].source_in_sec, 0.0);
        assert_eq!(audio[0].source_out_sec, 4.0);
        assert_eq!(audio[0].timeline_start_sec, 0.0);
        assert!((audio[0].gain - 0.2).abs() < 1e-6, "gain {}", audio[0].gain);
        assert_eq!(audio[0].speed, 1.0);

        // With no stored duration, the furthest clip end wins (§4.1).
        project.timeline.duration = 0.0;
        let (_, _, duration, _) =
            export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
                .expect("extract with derived duration");
        assert_eq!(duration, 4.0);
    }

    #[test]
    fn export_specs_color_grading_carried_identity_wb_and_named_rejects() {
        // The fixture stores clips reversed: tracks[0].clips[1] is
        // clip-a (timeline [0, 2.5)), i.e. extracted spec 0.
        let mut value = export_spec_fx_base();
        value["timeline"]["tracks"][0]["clips"][1]["colorGrading"] =
            serde_json::json!({"temperature": 0, "tint": 0});
        let project = export_spec_fx_parse(value.clone());
        let (video, _, _, _) =
            export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
                .expect("identity grading extracts");
        assert_eq!(
            video[0].color_grading,
            Some(export_grading_from_json(
                serde_json::json!({"temperature": 0, "tint": 0})
            ))
        );
        assert_eq!(video[1].color_grading, None);
        // Identity grading: byte-identical argv to the ungraded specs.
        let mut ungraded = video.clone();
        ungraded[0].color_grading = None;
        assert_eq!(
            build_concat_export_args(&video, Path::new("joined.mp4")).expect("graded build"),
            build_concat_export_args(&ungraded, Path::new("joined.mp4")).expect("plain build")
        );

        // Warm WB grading extracts, is carried verbatim, and renders
        // its colorbalance segment on clip-a's input.
        value["timeline"]["tracks"][0]["clips"][1]["colorGrading"] =
            serde_json::json!({"temperature": 100, "tint": 100});
        let project = export_spec_fx_parse(value.clone());
        let (video, _, _, _) =
            export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
                .expect("warm grading extracts");
        assert!(video[0].color_grading.is_some());
        let args = build_concat_export_args(&video, Path::new("joined.mp4")).expect("build");
        let graph = str_args(&args).join(" ");
        assert!(
            graph.contains(",colorbalance=rh=0.8631:gh=-0.25:bh=-0.8984[v0]"),
            "{graph}"
        );

        // Unsupported sub-shapes still reject by name at extract.
        value["timeline"]["tracks"][0]["clips"][1]["colorGrading"] = serde_json::json!({
            "hueCurves": {
                "hueVsSat": [{"x": 0, "y": 0.5}, {"x": 0.5, "y": 0.9}, {"x": 1, "y": 0.5}]
            }
        });
        let project = export_spec_fx_parse(value.clone());
        let err = export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
            .expect_err("non-flat hue curves must reject");
        assert!(err.starts_with("stage 'extract':"), "{err}");
        assert!(
            err.contains("clip clip-a: color_grading.hue_curves"),
            "{err}"
        );

        value["timeline"]["tracks"][0]["clips"][1]["colorGrading"] =
            serde_json::json!({"tone": {"exposure": 0.5}});
        let project = export_spec_fx_parse(value);
        let err = export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
            .expect_err("tone must reject");
        assert!(err.contains("clip clip-a: color_grading.tone"), "{err}");
    }

    // --- per-clip crop extraction (T2593) ------------------------------

    fn set_fixture_clip_crop(project: &mut model::Project, clip_id: &str, crop: model::Crop) {
        for track in &mut project.timeline.tracks {
            for clip in &mut track.clips {
                if clip.id == clip_id {
                    clip.transform.crop = Some(crop.clone());
                }
            }
        }
    }

    #[test]
    fn export_specs_crop_carried_verbatim_and_ranged_copy_preserves() {
        // Stored crop on clip-a (spec 0), extra key included: the
        // clone is verbatim, and clip-b (spec 1) stays uncropped.
        let expected = model::Crop {
            x: 0.125,
            y: 0.25,
            width: 0.5,
            height: 0.625,
            extra: std::collections::BTreeMap::from([(
                "futureCropField".to_string(),
                serde_json::json!("feather"),
            )]),
        };
        let mut project = export_spec_fx_parse(export_spec_fx_base());
        set_fixture_clip_crop(&mut project, "clip-a", expected.clone());
        let (video, _, _, _) =
            export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
                .expect("cropped clip extracts (T2593)");
        assert_eq!(video[0].crop, Some(expected.clone()));
        assert_eq!(video[1].crop, None);
        let args = build_concat_export_args(&video, Path::new("joined.mp4")).expect("build");
        let graph = str_args(&args).join(" ");
        assert!(
            graph.contains(
                "setpts=PTS-STARTPTS,crop=iw*(1-0.125-0.375):ih*(1-0.25-0.125):iw*0.125:ih*0.25,scale=1280:720:flags=lanczos[v0]"
            ),
            "{graph}"
        );
        assert_eq!(graph.matches("crop=").count(), 1, "{graph}");

        // Ranged trim copies the crop onto the retained specs.
        let (ranged, _, _, _) = export_specs_from_project_ranged(
            &project,
            &export_spec_fx_paths,
            1280,
            720,
            Some((1.0, 3.0)),
        )
        .expect("ranged cropped slice extracts");
        assert_eq!(ranged[0].crop, Some(expected));
        assert_eq!(ranged[1].crop, None);

        // Identity/full-frame stored crop: carried verbatim on the
        // spec, but the builder emits no segment (byte-identical
        // to the absent-crop argv).
        let mut project = export_spec_fx_parse(export_spec_fx_base());
        set_fixture_clip_crop(
            &mut project,
            "clip-a",
            export_test_crop(0.0, 0.0, 1.0, 1.0),
        );
        let (video, _, _, _) =
            export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
                .expect("identity crop extracts");
        assert_eq!(video[0].crop, Some(export_test_crop(0.0, 0.0, 1.0, 1.0)));
        let mut absent = video.clone();
        absent[0].crop = None;
        assert_eq!(
            build_concat_export_args(&video, Path::new("joined.mp4")).expect("identity build"),
            build_concat_export_args(&absent, Path::new("joined.mp4")).expect("absent build")
        );
    }

    #[test]
    fn export_specs_malformed_crop_rejected_named() {
        for (crop, needle) in [
            (
                export_test_crop(f64::NAN, 0.0, 1.0, 1.0),
                "x must be finite",
            ),
            (
                export_test_crop(0.0, 0.0, 0.0, 1.0),
                "width must be finite and within (0, 1]",
            ),
            (
                export_test_crop(0.0, -0.5, 1.0, 0.5),
                "y must be finite and within 0..=1",
            ),
            (
                export_test_crop(0.75, 0.0, 0.5, 1.0),
                "x + width must be <= 1",
            ),
        ] {
            let mut project = export_spec_fx_parse(export_spec_fx_base());
            set_fixture_clip_crop(&mut project, "clip-a", crop);
            let err = export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
                .expect_err("malformed stored crop must reject at extract");
            assert!(
                err.starts_with("stage 'extract': clip clip-a: transform.crop:")
                    && err.contains(needle),
                "{err}"
            );
        }
    }

    // --- per-clip chroma key extraction (T2616) ------------------------

    fn set_fixture_clip_chroma_key(
        project: &mut model::Project,
        clip_id: &str,
        chroma_key: Option<model::ChromaKeySettings>,
    ) {
        for track in &mut project.timeline.tracks {
            for clip in &mut track.clips {
                if clip.id == clip_id {
                    clip.chroma_key = chroma_key.clone();
                }
            }
        }
    }

    fn set_fixture_clip_chroma_effect(
        project: &mut model::Project,
        clip_id: &str,
        enabled: bool,
        params: serde_json::Value,
    ) {
        let serde_json::Value::Object(params) = params else {
            panic!("chroma effect params fixture must be an object");
        };
        for track in &mut project.timeline.tracks {
            for clip in &mut track.clips {
                if clip.id == clip_id {
                    clip.effects.push(model::Effect {
                        id: "fx-chroma".to_string(),
                        effect_type: "chromaKey".to_string(),
                        params,
                        enabled,
                        metadata: None,
                        extra: std::collections::BTreeMap::new(),
                    });
                }
            }
        }
    }

    #[test]
    fn export_specs_chroma_typed_carried_disabled_none_and_ranged_preserves() {
        // Typed enabled key on clip-a (unknown extra key included):
        // carried verbatim, clip-b unkeyed, exactly one segment.
        let expected = model::ChromaKeySettings {
            extra: std::collections::BTreeMap::from([(
                "futureChromaField".to_string(),
                serde_json::json!("keepsake"),
            )]),
            ..export_test_chroma(true, 0.0, 1.0, 0.0, 0.3, 0.1, 0.5)
        };
        let mut project = export_spec_fx_parse(export_spec_fx_base());
        set_fixture_clip_chroma_key(&mut project, "clip-a", Some(expected.clone()));
        let (video, _, _, _) =
            export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
                .expect("keyed clip extracts (T2616)");
        assert_eq!(video[0].chroma_key, Some(expected.clone()));
        assert_eq!(video[1].chroma_key, None);
        let args = build_concat_export_args(&video, Path::new("joined.mp4")).expect("build");
        let graph = str_args(&args).join(" ");
        assert!(
            graph.contains(
                "colorkey=0x00FF00:similarity=0.2:blend=0.2,despill=type=green:mix=0.5,scale=1280:720:flags=lanczos[v0]"
            ),
            "{graph}"
        );
        assert_eq!(graph.matches("colorkey=").count(), 1, "{graph}");

        // Ranged trim copies the key onto the retained specs.
        let (ranged, _, _, _) = export_specs_from_project_ranged(
            &project,
            &export_spec_fx_paths,
            1280,
            720,
            Some((1.0, 3.0)),
        )
        .expect("ranged keyed slice extracts");
        assert_eq!(ranged[0].chroma_key, Some(expected));
        assert_eq!(ranged[1].chroma_key, None);

        // Disabled typed record (even with out-of-domain values):
        // resolves to None, extracts, and builds byte-identical to
        // the absent-key argv.
        let mut project = export_spec_fx_parse(export_spec_fx_base());
        set_fixture_clip_chroma_key(
            &mut project,
            "clip-a",
            Some(export_test_chroma(false, 0.0, 1.0, 0.0, 5.0, 0.1, 0.5)),
        );
        let (video, _, _, _) =
            export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
                .expect("disabled key extracts");
        assert_eq!(video[0].chroma_key, None);
        let present = build_concat_export_args(&video, Path::new("joined.mp4"))
            .expect("disabled key builds");
        let absent_project = export_spec_fx_parse(export_spec_fx_base());
        let (absent_video, _, _, _) =
            export_specs_from_project(&absent_project, &export_spec_fx_paths, 1280, 720)
                .expect("absent key extracts");
        assert_eq!(
            present,
            build_concat_export_args(&absent_video, Path::new("joined.mp4"))
                .expect("absent key builds")
        );
    }

    #[test]
    fn export_specs_malformed_chroma_rejected_named() {
        for (settings, needle) in [
            (
                export_test_chroma(true, f64::NAN, 1.0, 0.0, 0.3, 0.1, 0.5),
                "key_color.r must be finite",
            ),
            (
                export_test_chroma(true, 0.0, 1.0, 0.0, 1.5, 0.1, 0.5),
                "tolerance must be finite and within 0..=1",
            ),
        ] {
            let mut project = export_spec_fx_parse(export_spec_fx_base());
            set_fixture_clip_chroma_key(&mut project, "clip-a", Some(settings));
            let err = export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
                .expect_err("malformed stored chroma key must reject at extract");
            assert!(
                err.starts_with("stage 'extract': clip clip-a: chroma_key:")
                    && err.contains(needle),
                "{err}"
            );
        }
    }

    #[test]
    fn export_specs_chroma_effect_synthesised_with_seed_precedence() {
        // Effect-only clip: the enabled `"chromaKey"` effect's
        // params synthesise the spec carrier (no typed record);
        // segments render from the synthesised settings.
        let mut project = export_spec_fx_parse(export_spec_fx_base());
        set_fixture_clip_chroma_effect(
            &mut project,
            "clip-a",
            true,
            serde_json::json!({
                "keyColor": {"r": 0.25, "g": 0.5, "b": 1.0},
                "tolerance": 0.5,
                "edgeSoftness": 0.25,
                "spillSuppression": 0.75
            }),
        );
        let (video, _, _, _) =
            export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
                .expect("effect-keyed clip extracts (T2616)");
        assert_eq!(
            video[0].chroma_key,
            Some(export_test_chroma(true, 0.25, 0.5, 1.0, 0.5, 0.25, 0.75))
        );
        let args = build_concat_export_args(&video, Path::new("joined.mp4")).expect("build");
        let graph = str_args(&args).join(" ");
        assert!(
            graph.contains(
                "colorkey=0x4080FF:similarity=0.25:blend=0.5,despill=type=blue:mix=0.75"
            ),
            "{graph}"
        );

        // Empty params: web defaults (green, 0.3 / 0.1 / 0) -- and a
        // finite out-of-range param clamps (effect-param sanitize).
        let mut project = export_spec_fx_parse(export_spec_fx_base());
        set_fixture_clip_chroma_effect(
            &mut project,
            "clip-a",
            true,
            serde_json::json!({"tolerance": 2.0}),
        );
        let (video, _, _, _) =
            export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
                .expect("default-param effect extracts");
        assert_eq!(
            video[0].chroma_key,
            Some(export_test_chroma(true, 0.0, 1.0, 0.0, 1.0, 0.1, 0.0))
        );

        // Precedence (web seed): an effect present beats the typed
        // record -- synthesised while enabled, shadowing to None
        // while disabled.
        let mut project = export_spec_fx_parse(export_spec_fx_base());
        set_fixture_clip_chroma_key(
            &mut project,
            "clip-a",
            Some(export_test_chroma(true, 0.0, 1.0, 0.0, 0.3, 0.1, 0.5)),
        );
        set_fixture_clip_chroma_effect(
            &mut project,
            "clip-a",
            true,
            serde_json::json!({
                "keyColor": {"r": 0.25, "g": 0.5, "b": 1.0},
                "tolerance": 0.5,
                "edgeSoftness": 0.25,
                "spillSuppression": 0.75
            }),
        );
        let (video, _, _, _) =
            export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
                .expect("effect-over-typed extracts");
        assert_eq!(
            video[0].chroma_key,
            Some(export_test_chroma(true, 0.25, 0.5, 1.0, 0.5, 0.25, 0.75))
        );

        let mut project = export_spec_fx_parse(export_spec_fx_base());
        set_fixture_clip_chroma_key(
            &mut project,
            "clip-a",
            Some(export_test_chroma(true, 0.0, 1.0, 0.0, 0.3, 0.1, 0.5)),
        );
        set_fixture_clip_chroma_effect(&mut project, "clip-a", false, serde_json::json!({}));
        let (video, _, _, _) =
            export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
                .expect("disabled effect shadows typed and extracts");
        assert_eq!(video[0].chroma_key, None);
    }

    // --- xfade transition extraction: Model-B source handles (T2462) --

    fn export_spec_fx_transition(
        id: &str,
        clip_a_id: &str,
        clip_b_id: &str,
        transition_type: &str,
        duration: f64,
        params: serde_json::Value,
    ) -> serde_json::Value {
        serde_json::json!({
            "id": id,
            "clipAId": clip_a_id,
            "clipBId": clip_b_id,
            "type": transition_type,
            "duration": duration,
            "params": params
        })
    }

    fn export_spec_fx_add_transitions(
        value: &mut serde_json::Value,
        transitions: Vec<serde_json::Value>,
    ) {
        value["timeline"]["tracks"][0]["transitions"] =
            serde_json::Value::Array(transitions);
    }

    #[test]
    fn export_specs_xfade_crossfade_extends_handles_and_emits_join() {
        use crate::transitions::TransitionAlignment;
        // Spec example on the base fixture: clip-a [0, 2.5) source
        // 0.5..3.0, clip-b [2.5, 4.0) source 1.0..2.5, crossfade
        // D=1 Center at cut 2.5 -> window [2.0, 3.0]. A extends to
        // out 3.5, B's head reaches back to in 0.5, timeline starts
        // untouched, duration stays the stored 6.0 (Model B).
        let mut value = export_spec_fx_base();
        export_spec_fx_add_transitions(
            &mut value,
            vec![export_spec_fx_transition(
                "t-ab",
                "clip-a",
                "clip-b",
                "crossfade",
                1.0,
                serde_json::json!({}),
            )],
        );
        let project = export_spec_fx_parse(value);
        let (video, _, duration, joins) =
            export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
                .expect("crossfade pair must extract");
        assert_eq!(video.len(), 2);
        assert_eq!(video[0].in_sec, 0.5);
        assert_eq!(video[0].out_sec, 3.5, "A tail extended by (3.0-2.5) x rate 1");
        assert_eq!(video[0].timeline_start, 0.0);
        assert_eq!(video[1].in_sec, 0.5, "B head extended back by (2.5-2.0) x rate 1");
        assert_eq!(video[1].out_sec, 2.5);
        assert_eq!(video[1].timeline_start, 2.5, "timeline_start unchanged");
        assert_eq!(
            joins,
            vec![Some(XfadeJoin::at_cut(2.5, 1.0, TransitionAlignment::Center, "fade"))]
        );
        assert_eq!(duration, 6.0, "Model B duration accounting unchanged");
        // The extended specs + join feed the xfade builder (offset
        // is the aligned window start 2.0).
        let args = build_xfade_export_args(&video, &joins, Path::new("joined.mp4"))
            .expect("extracted xfade specs build");
        assert!(
            str_args(&args).join(" ").contains("xfade=transition=fade:duration=1:offset=2"),
            "{}",
            str_args(&args).join(" ")
        );

        // Cuts-only regression: the same project without transitions
        // keeps the unextended specs and an all-`None` join vec.
        let project = export_spec_fx_parse(export_spec_fx_base());
        let (video, _, _, joins) =
            export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
                .expect("cuts-only fixture extracts");
        assert_eq!(video[0].out_sec, 3.0);
        assert_eq!(video[1].in_sec, 1.0);
        assert_eq!(joins, vec![None]);
    }

    #[test]
    fn export_specs_xfade_rejects_bad_kinds_shapes_and_refs() {
        // One project per case (base fixture otherwise valid); each
        // error must name the transition and the offending shape.
        let cases: Vec<(Vec<serde_json::Value>, &[&str])> = vec![
            // Unknown kind.
            (
                vec![export_spec_fx_transition("t1", "clip-a", "clip-b", "nope", 1.0, serde_json::json!({}))],
                &["t1", "unknown", "nope"],
            ),
            // Known kind with no ffmpeg xfade equivalent.
            (
                vec![export_spec_fx_transition("t1", "clip-a", "clip-b", "glitch", 1.0, serde_json::json!({}))],
                &["t1", "glitch", "xfade"],
            ),
            (
                vec![export_spec_fx_transition("t1", "clip-a", "clip-b", "morphCut", 1.0, serde_json::json!({}))],
                &["t1", "morphCut", "xfade"],
            ),
            // Edge-shaped (clipBId present but edge set).
            (
                vec![serde_json::json!({"id": "t1", "clipAId": "clip-a", "clipBId": "clip-b", "edge": "out", "type": "crossfade", "duration": 1.0, "params": {}})],
                &["t1", "edge"],
            ),
            // No clipBId at all (edge form, no edge key).
            (
                vec![serde_json::json!({"id": "t1", "clipAId": "clip-a", "type": "crossfade", "duration": 1.0, "params": {}})],
                &["t1", "clip_b_id"],
            ),
            // Unknown clip_b reference.
            (
                vec![export_spec_fx_transition("t1", "clip-a", "clip-z", "crossfade", 1.0, serde_json::json!({}))],
                &["t1", "unknown", "clip-z"],
            ),
            // Reversed pair: not adjacent in timeline order.
            (
                vec![export_spec_fx_transition("t1", "clip-b", "clip-a", "crossfade", 1.0, serde_json::json!({}))],
                &["t1", "not adjacent"],
            ),
            // Duplicate cut claims.
            (
                vec![
                    export_spec_fx_transition("t1", "clip-a", "clip-b", "crossfade", 1.0, serde_json::json!({})),
                    export_spec_fx_transition("t2", "clip-a", "clip-b", "wipe", 0.5, serde_json::json!({})),
                ],
                &["t2", "duplicate"],
            ),
        ];
        for (transitions, needles) in cases {
            let mut value = export_spec_fx_base();
            export_spec_fx_add_transitions(&mut value, transitions);
            let project = export_spec_fx_parse(value);
            let err = export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
                .expect_err("bad xfade transition must fail extraction");
            assert!(err.starts_with("stage 'extract':"), "{err}");
            for needle in needles {
                assert!(err.contains(needle), "expected {needle:?} in: {err}");
            }
        }
    }

    #[test]
    fn export_specs_xfade_wipe_slide_directions_map_to_directional_xfade_names() {
        // T2557: edited `wipe`/`slide` directions resolve to the
        // directional ffmpeg `xfade` names (all eight are listed
        // `transition` values by ffmpeg, and the base pair is the
        // `transitions.rs` kind-only mapping) instead of silently
        // dropping. Absent/"left" keeps the pre-T2557 golden name.
        for (kind, direction, expected) in [
            ("wipe", "left", "wipeleft"),
            ("wipe", "right", "wiperight"),
            ("wipe", "up", "wipeup"),
            ("wipe", "down", "wipedown"),
            ("slide", "left", "slideleft"),
            ("slide", "right", "slideright"),
            ("slide", "up", "slideup"),
            ("slide", "down", "slidedown"),
        ] {
            let mut value = export_spec_fx_base();
            export_spec_fx_add_transitions(
                &mut value,
                vec![export_spec_fx_transition(
                    "t1",
                    "clip-a",
                    "clip-b",
                    kind,
                    1.0,
                    serde_json::json!({"direction": direction}),
                )],
            );
            let project = export_spec_fx_parse(value);
            let (video, _, _, joins) =
                export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
                    .unwrap_or_else(|err| {
                        panic!("{kind} direction={direction} must extract: {err}")
                    });
            assert_eq!(
                joins[0].as_ref().expect("directional join").transition,
                expected,
                "{kind} direction={direction}"
            );
            // The resolved name builds end-to-end (the allowlist
            // accepts the directional variants): base-fixture cut
            // 2.5, Center D=1 -> offset 2.
            let args = build_xfade_export_args(&video, &joins, Path::new("joined.mp4"))
                .expect("xfade build");
            let joined = str_args(&args).join(" ");
            assert!(
                joined.contains(&format!("xfade=transition={expected}:duration=1:offset=2")),
                "{kind} direction={direction}: {joined}"
            );
        }

        // Absent direction (and an ignored `holdDuration` beside
        // the default "left") keep the kind-only golden names.
        for (kind, params, expected) in [
            ("wipe", serde_json::json!({}), "wipeleft"),
            ("slide", serde_json::json!({}), "slideleft"),
            (
                "wipe",
                serde_json::json!({"direction": "left", "holdDuration": 2.0}),
                "wipeleft",
            ),
        ] {
            let mut value = export_spec_fx_base();
            export_spec_fx_add_transitions(
                &mut value,
                vec![export_spec_fx_transition("t1", "clip-a", "clip-b", kind, 1.0, params)],
            );
            let project = export_spec_fx_parse(value);
            let (_, _, _, joins) =
                export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
                    .expect("default-direction wipe/slide must extract");
            assert_eq!(
                joins[0].as_ref().expect("default wipe/slide join").transition,
                expected,
                "{kind} default direction"
            );
        }

        // An unknown direction wire value has no ffmpeg equivalent:
        // named reject, never a silent drop to the default name.
        let mut value = export_spec_fx_base();
        export_spec_fx_add_transitions(
            &mut value,
            vec![export_spec_fx_transition(
                "t1",
                "clip-a",
                "clip-b",
                "wipe",
                1.0,
                serde_json::json!({"direction": "diagonal"}),
            )],
        );
        let project = export_spec_fx_parse(value);
        let err = export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
            .expect_err("wipe direction diagonal must fail");
        assert!(err.starts_with("stage 'extract':"), "{err}");
        assert!(
            err.contains("t1")
                && err.contains("wipe")
                && err.contains("direction=diagonal")
                && err.contains("is not supported by the native exporter yet"),
            "{err}"
        );
    }

    #[test]
    fn export_specs_xfade_deviating_segmented_params_reject_by_name() {
        // T2557: a segmented param deviating from its
        // `param_support` default with no ffmpeg `xfade` equivalent
        // rejects by name (kind + `param=value`) instead of
        // silently dropping at export. At-default params on
        // unmapped kinds keep the existing unmapped-kind reject.
        let cases: Vec<(&str, serde_json::Value, &[&str])> = vec![
            (
                "pagePeel",
                serde_json::json!({"corner": "bottomLeft"}),
                &["t1", "pagePeel", "corner=bottomLeft", "corner", "bottomLeft"],
            ),
            (
                "blinds",
                serde_json::json!({"direction": "horizontal"}),
                &["t1", "blinds", "direction=horizontal", "xfade"],
            ),
            // At the `blinds` default (`direction=vertical`): the
            // param is unchanged, so the existing unmapped-kind
            // reject applies.
            (
                "blinds",
                serde_json::json!({"direction": "vertical"}),
                &["t1", "blinds", "xfade"],
            ),
            (
                "flip",
                serde_json::json!({"axis": "vertical"}),
                &["t1", "flip", "axis=vertical"],
            ),
            (
                "splitReveal",
                serde_json::json!({"orientation": "vertical"}),
                &["t1", "splitReveal", "orientation=vertical"],
            ),
            // `push` has no `xfade` name (it must not silently
            // render as `slideright`).
            (
                "push",
                serde_json::json!({"direction": "right"}),
                &["t1", "push", "direction=right"],
            ),
            // A segmented param on a kind that takes none.
            (
                "crossfade",
                serde_json::json!({"direction": "right"}),
                &["t1", "crossfade", "direction=right"],
            ),
            // Non-string param values reject by name too.
            (
                "wipe",
                serde_json::json!({"direction": 123}),
                &["t1", "wipe", "direction=123"],
            ),
            // At the `inset` default (`corner=topLeft`): falls
            // through to the existing unmapped-kind reject.
            (
                "inset",
                serde_json::json!({"corner": "topLeft"}),
                &["t1", "inset", "xfade"],
            ),
        ];
        for (kind, params, needles) in cases {
            let mut value = export_spec_fx_base();
            export_spec_fx_add_transitions(
                &mut value,
                vec![export_spec_fx_transition("t1", "clip-a", "clip-b", kind, 1.0, params)],
            );
            let project = export_spec_fx_parse(value);
            let err = export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
                .expect_err("deviating segmented param must fail extraction");
            assert!(err.starts_with("stage 'extract':"), "{err}");
            for needle in needles {
                assert!(err.contains(needle), "expected {needle:?} in: {err}");
            }
        }
    }

    #[test]
    fn export_specs_xfade_rejects_insufficient_head_and_tail_past_bound() {
        // Head: clip-b (stored first) in_point 0.2 needs 0.5 of
        // head for the Center D=1 window -> insufficient.
        let mut value = export_spec_fx_base();
        value["timeline"]["tracks"][0]["clips"][0]["inPoint"] = serde_json::json!(0.2);
        value["timeline"]["tracks"][0]["clips"][0]["outPoint"] = serde_json::json!(1.7);
        export_spec_fx_add_transitions(
            &mut value,
            vec![export_spec_fx_transition("t1", "clip-a", "clip-b", "crossfade", 1.0, serde_json::json!({}))],
        );
        let project = export_spec_fx_parse(value);
        let err = export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
            .expect_err("insufficient head handle must fail");
        assert!(err.contains("head handle") && err.contains("clip-b"), "{err}");

        // Tail: A's media bound 3.2s passes the base span (3.0) but
        // not the extended out (3.5).
        let mut value = export_spec_fx_base();
        value["mediaLibrary"]["items"] = serde_json::json!([
            {"id": "m-a", "name": "m-a", "type": "video",
             "metadata": {"duration": 3.2}}
        ]);
        export_spec_fx_add_transitions(
            &mut value,
            vec![export_spec_fx_transition("t1", "clip-a", "clip-b", "crossfade", 1.0, serde_json::json!({}))],
        );
        let project = export_spec_fx_parse(value);
        let err = export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
            .expect_err("tail past the known media bound must fail");
        assert!(
            err.contains("tail") && err.contains("clip-a") && err.contains("3.5"),
            "{err}"
        );
    }

    #[test]
    fn export_specs_xfade_constant_speed_edge_extends_at_rate() {
        // Constant speed 2 on clip-a (span 0.5..5.5 over a 2.5s
        // timeline duration): the tail extension is timeline
        // seconds TIMES the segment rate (0.5 x 2 = 1.0 source s).
        let mut value = export_spec_fx_base();
        value["timeline"]["tracks"][0]["clips"][1]["speed"] = serde_json::json!(2.0);
        value["timeline"]["tracks"][0]["clips"][1]["outPoint"] = serde_json::json!(5.5);
        export_spec_fx_add_transitions(
            &mut value,
            vec![export_spec_fx_transition("t1", "clip-a", "clip-b", "crossfade", 1.0, serde_json::json!({}))],
        );
        let project = export_spec_fx_parse(value);
        let (video, _, _, joins) =
            export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
                .expect("constant-speed edge must extract");
        assert_eq!(video[0].speed, 2.0);
        assert_eq!(video[0].out_sec, 6.5, "5.5 + 0.5 timeline s at rate 2");
        assert_eq!(video[1].in_sec, 0.5);
        assert!(joins[0].is_some());
    }

    #[test]
    fn export_specs_xfade_rejects_ramped_multi_segment_edge() {
        // Phase-1: a speed-ramped (multi-segment) clip at the cut
        // rejects by name (the T2433 ramp fixture verbatim).
        let expected_duration = 1.0 + 2.0 * 2f64.ln();
        let mut value = export_spec_fx_base();
        let clip_a = &mut value["timeline"]["tracks"][0]["clips"][1];
        clip_a["inPoint"] = serde_json::json!(1.0);
        clip_a["outPoint"] = serde_json::json!(5.0);
        clip_a["duration"] = serde_json::json!(expected_duration);
        clip_a["speedKeyframes"] = serde_json::json!([
            {"id": "k1", "time": 0.0, "speed": 1.0, "easing": "linear"},
            {"id": "k2", "time": 2.0, "speed": 2.0, "easing": "linear"}
        ]);
        value["timeline"]["tracks"][0]["clips"][0]["startTime"] =
            serde_json::json!(expected_duration);
        export_spec_fx_add_transitions(
            &mut value,
            vec![export_spec_fx_transition("t1", "clip-a", "clip-b", "crossfade", 1.0, serde_json::json!({}))],
        );
        let project = export_spec_fx_parse(value);
        let err = export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
            .expect_err("ramped multi-segment edge must fail phase-1");
        assert!(
            err.contains("speed-ramped") && err.contains("clip-a") && err.contains("phase-1"),
            "{err}"
        );
    }

    #[test]
    fn export_specs_xfade_audio_fade_folds_longer_wins_and_absent_untouched() {
        // Audio-capable typed media for both video clips, so their
        // fades reach the mixdown specs; clip-a already fades out
        // 0.9s (longer than D/2 = 0.5), clip-b has no fade.
        let build = |audio_fade: Option<bool>| {
            let mut value = export_spec_fx_base();
            value["mediaLibrary"]["items"] = serde_json::json!([
                {"id": "m-a", "name": "m-a", "type": "video",
                 "metadata": {"duration": 0.0, "channels": 2, "sampleRate": 48000}},
                {"id": "m-b", "name": "m-b", "type": "video",
                 "metadata": {"duration": 0.0, "channels": 2, "sampleRate": 48000}}
            ]);
            value["timeline"]["tracks"][0]["clips"][1]["fade"] =
                serde_json::json!({"fadeIn": 0.0, "fadeOut": 0.9});
            let params = match audio_fade {
                Some(true) => serde_json::json!({"audioFade": true}),
                Some(false) => serde_json::json!({"audioFade": false}),
                None => serde_json::json!({}),
            };
            export_spec_fx_add_transitions(
                &mut value,
                vec![export_spec_fx_transition("t1", "clip-a", "clip-b", "crossfade", 1.0, params)],
            );
            export_spec_fx_parse(value)
        };
        fn find<'a>(
            audio: &'a [crate::audio_mixdown::MixdownClip],
            source: &str,
        ) -> &'a crate::audio_mixdown::MixdownClip {
            match audio
                .iter()
                .find(|clip| clip.source == PathBuf::from(source))
            {
                Some(clip) => clip,
                None => panic!("no mixdown clip for {source}: {audio:?}"),
            }
        }

        // audioFade === true: A keeps its longer 0.9 fade-out, B
        // gains fade_in = D/2 = 0.5 (no acrossfade; audio specs
        // themselves are unextended).
        let project = build(Some(true));
        let (_, audio, _, _) = export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
            .expect("audioFade pair must extract");
        // The fold rides the delegation clone only: the caller's
        // clip-b still has no fade object at all.
        assert!(
            project.timeline.tracks[0]
                .clips
                .iter()
                .find(|clip| clip.id == "clip-b")
                .expect("clip-b present")
                .fade
                .is_none(),
            "fold must not mutate the caller's project"
        );
        assert_eq!(find(&audio, "media/m-a.mp4").fade_out_sec, 0.9, "longer fade wins");
        assert_eq!(find(&audio, "media/m-b.mp4").fade_in_sec, 0.5, "folded D/2");

        // Absent and explicit false: untouched (A 0.9 authored, B 0).
        for flag in [None, Some(false)] {
            let project = build(flag);
            let (_, audio, _, _) =
                export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
                    .expect("no-fold pair must extract");
            assert_eq!(find(&audio, "media/m-a.mp4").fade_out_sec, 0.9);
            assert_eq!(find(&audio, "media/m-b.mp4").fade_in_sec, 0.0);
        }
    }

    #[test]
    fn export_specs_xfade_audio_fade_sum_past_duration_rejected() {
        // clip-a duration 2.5 with fade_in 2.2 + folded fade_out
        // max(0, D/2=0.5) = 2.7 > 2.5: named extract reject.
        let mut value = export_spec_fx_base();
        value["timeline"]["tracks"][0]["clips"][1]["fade"] =
            serde_json::json!({"fadeIn": 2.2, "fadeOut": 0.0});
        export_spec_fx_add_transitions(
            &mut value,
            vec![export_spec_fx_transition(
                "t1",
                "clip-a",
                "clip-b",
                "crossfade",
                1.0,
                serde_json::json!({"audioFade": true}),
            )],
        );
        let project = export_spec_fx_parse(value);
        let err = export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
            .expect_err("folded fades past the clip duration must fail");
        assert!(
            err.contains("audioFade") && err.contains("clip-a") && err.contains("exceed"),
            "{err}"
        );
    }

    #[test]
    fn export_specs_xfade_ranged_window_inside_rebased_and_outside_rejected() {
        use crate::transitions::TransitionAlignment;
        let mut value = export_spec_fx_base();
        export_spec_fx_add_transitions(
            &mut value,
            vec![export_spec_fx_transition("t1", "clip-a", "clip-b", "crossfade", 1.0, serde_json::json!({}))],
        );
        let project = export_spec_fx_parse(value);

        // Window [2.0, 3.0] fully inside range [1.0, 4.0]: the
        // extensions land on the trimmed specs and the join's cut
        // rebases to 2.5 - 1.0 = 1.5.
        let (video, _, duration, joins) = export_specs_from_project_ranged(
            &project,
            &export_spec_fx_paths,
            1280,
            720,
            Some((1.0, 4.0)),
        )
        .expect("window inside the range must extract");
        assert_eq!(duration, 3.0);
        assert_eq!(video.len(), 2);
        assert_eq!(video[0].in_sec, 1.5, "trimmed to the range start");
        assert_eq!(video[0].out_sec, 3.5, "then tail-extended by 0.5");
        assert_eq!(video[1].in_sec, 0.5, "head-extended after the range trim");
        assert_eq!(
            joins,
            vec![Some(XfadeJoin::at_cut(1.5, 1.0, TransitionAlignment::Center, "fade"))]
        );

        // Window end 3.0 past the clamped range end 2.2: phase-1
        // named reject.
        let err = export_specs_from_project_ranged(
            &project,
            &export_spec_fx_paths,
            1280,
            720,
            Some((0.0, 2.2)),
        )
        .expect_err("window outside the range must fail phase-1");
        assert!(
            err.contains("not fully inside") && err.contains("range") && err.contains("t1"),
            "{err}"
        );
    }

    #[test]
    fn export_specs_enabled_stabilization_carries_settings_disabled_passes() {
        // Enabled (stored second in the fixture = clip-a, timeline
        // first): extraction succeeds and carries the bridge's
        // derived settings (strength 80 -> smoothness 0.8 ->
        // shakiness 8 / smoothing 24); the other clip stays None.
        let mut value = export_spec_fx_base();
        value["timeline"]["tracks"][0]["clips"][1]["stabilization"] =
            serde_json::json!({"enabled": true, "strength": 80});
        let project = export_spec_fx_parse(value);
        let (video, _, _, _) =
            export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
                .expect("enabled stabilization extracts");
        let settings = video[0]
            .stabilization
            .expect("enabled clip-a carries stabilization settings");
        assert_eq!(settings.shakiness(), 8);
        assert_eq!(settings.smoothing(), 24);
        assert_eq!(video[1].stabilization, None);

        // Disabled object -- including the {"enabled": false, ...}
        // shape the inspector write-back leaves on disable -- is
        // accepted as unstabilized, never rejected (previously
        // any `Some(stabilization)` value failed extraction).
        let mut value = export_spec_fx_base();
        value["timeline"]["tracks"][0]["clips"][1]["stabilization"] =
            serde_json::json!({"enabled": false, "strength": 80});
        let project = export_spec_fx_parse(value);
        let (video, _, _, _) =
            export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
                .expect("disabled stabilization extracts unstabilized");
        assert_eq!(video[0].stabilization, None);

        // Enabled with no strength: the bridge default smoothness
        // 0.5 applies (shakiness 5 / smoothing 15).
        let mut value = export_spec_fx_base();
        value["timeline"]["tracks"][0]["clips"][1]["stabilization"] =
            serde_json::json!({"enabled": true});
        let project = export_spec_fx_parse(value);
        let (video, _, _, _) =
            export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
                .expect("strength-less enabled stabilization extracts");
        let settings = video[0]
            .stabilization
            .expect("enabled clip-a carries default-strength settings");
        assert_eq!(settings.shakiness(), 5);
        assert_eq!(settings.smoothing(), 15);
    }

    #[test]
    fn export_specs_ranged_stabilization_survives_trim() {
        // clip-a (timeline [0, 2.5)) enabled; a range cutting
        // mid-clip keeps the settings on the rebased kept spec,
        // with the trim unchanged.
        let mut value = export_spec_fx_base();
        value["timeline"]["tracks"][0]["clips"][1]["stabilization"] =
            serde_json::json!({"enabled": true, "strength": 50});
        let project = export_spec_fx_parse(value);
        let (video, _, duration, _) = export_specs_from_project_ranged(
            &project,
            &export_spec_fx_paths,
            1280,
            720,
            Some((1.0, 2.0)),
        )
        .expect("ranged slice of a stabilized clip extracts");
        assert_eq!(duration, 1.0);
        assert_eq!(video.len(), 1);
        assert_eq!(video[0].in_sec, 1.5);
        assert_eq!(video[0].out_sec, 2.5);
        let settings = video[0]
            .stabilization
            .expect("kept ranged spec carries stabilization settings");
        assert_eq!(settings.shakiness(), 5);
        assert_eq!(settings.smoothing(), 15);
    }

    #[test]
    fn export_specs_gap_and_leading_gap_rejected() {
        // Interior gap: clip-b (stored first) starts at 3.0, not 2.5.
        let mut value = export_spec_fx_base();
        value["timeline"]["tracks"][0]["clips"][0]["startTime"] = serde_json::json!(3.0);
        let project = export_spec_fx_parse(value);
        let err = export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
            .expect_err("gap between cuts must fail");
        assert!(
            err.contains("gap") && err.contains("clips[1]") && err.contains("not supported"),
            "{err}"
        );

        // Leading gap: clip-a (stored second) starts at 0.5, not 0.
        let mut value = export_spec_fx_base();
        value["timeline"]["tracks"][0]["clips"][1]["startTime"] = serde_json::json!(0.5);
        let project = export_spec_fx_parse(value);
        let err = export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
            .expect_err("leading gap must fail");
        assert!(
            err.contains("gap") && err.contains("clips[0]") && err.contains("not supported"),
            "{err}"
        );
    }

    #[test]
    fn export_specs_gapfilled_interior_and_leading_gaps_fill_black() {
        // Interior gap (same fixture mutation as
        // `export_specs_gap_and_leading_gap_rejected`, where the BASE
        // extractor rejects): clip-b starts at 3.0, leaving [2.5, 3.0).
        let mut value = export_spec_fx_base();
        value["timeline"]["tracks"][0]["clips"][0]["startTime"] = serde_json::json!(3.0);
        let project = export_spec_fx_parse(value);
        let (video, audio, duration, joins) =
            export_specs_from_project_gapfilled(&project, &export_spec_fx_paths, 1280, 720)
                .expect("interior gap must extract gap-filled");
        assert_eq!(video.len(), 3, "{video:?}");
        assert_eq!(video[0].source, PathBuf::from("media/m-a.mp4"));
        assert_eq!(
            video[1],
            black_gap_export_spec(0.5, 2.5, 1280, 720, 30.0),
            "black segment fills the gap at its timeline position"
        );
        assert!(export_spec_is_black_gap(&video[1]));
        assert_eq!(video[2].source, PathBuf::from("media/m-b.mp4"));
        assert_eq!(video[2].timeline_start, 3.0);
        assert_eq!(duration, 6.0, "stored duration unchanged (spec §4.1)");
        assert_eq!(joins, vec![None, None], "gap boundary is a plain concat join");
        // Audio delegation untouched by the fill.
        assert_eq!(audio.len(), 1, "{audio:?}");
        assert_eq!(audio[0].timeline_start_sec, 0.0);
        // The filled specs build and render the black run in place.
        let args = build_concat_export_args(&video, Path::new("joined.mp4"))
            .expect("gap-filled specs must build");
        let a = str_args(&args);
        let graph = &a[a.iter().position(|x| x == "-filter_complex").unwrap() + 1];
        assert!(
            graph.contains("color=c=black:s=1280x720:r=30:d=0.5[v1]"),
            "{graph}"
        );
        assert_eq!(a.iter().filter(|x| *x == "-i").count(), 2, "{}", a.join(" "));

        // Leading gap: clip-a starts at 0.5, leaving [0, 0.5).
        // Its duration shrinks to 2.0 so it still butt-joins clip-b
        // at 2.5 (moving the start alone would overlap, which
        // gap-fill correctly rejects).
        let mut value = export_spec_fx_base();
        value["timeline"]["tracks"][0]["clips"][1]["startTime"] = serde_json::json!(0.5);
        value["timeline"]["tracks"][0]["clips"][1]["duration"] = serde_json::json!(2.0);
        value["timeline"]["tracks"][0]["clips"][1]["outPoint"] = serde_json::json!(2.5);
        let project = export_spec_fx_parse(value);
        let (video, _, _, _) =
            export_specs_from_project_gapfilled(&project, &export_spec_fx_paths, 1280, 720)
                .expect("leading gap must extract gap-filled");
        assert_eq!(video.len(), 3, "{video:?}");
        assert_eq!(
            video[0],
            black_gap_export_spec(0.5, 0.0, 1280, 720, 30.0),
            "leading black segment starts at timeline 0"
        );
        assert_eq!(video[1].source, PathBuf::from("media/m-a.mp4"));
        assert_eq!(video[1].timeline_start, 0.5);
        assert_eq!(video[2].timeline_start, 2.5);
    }

    #[test]
    fn export_specs_gapfilled_gapless_is_byte_identical_to_base() {
        // Single-track regression: with no gaps the gap-filled entry
        // returns the base extractor's tuple unchanged.
        let project = export_spec_fx_parse(export_spec_fx_base());
        let (base_video, base_audio, base_duration, base_joins) =
            export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
                .expect("base extracts");
        let (video, audio, duration, joins) =
            export_specs_from_project_gapfilled(&project, &export_spec_fx_paths, 1280, 720)
                .expect("gap-filled extracts identically");
        assert_eq!(video, base_video);
        assert_eq!(duration, base_duration);
        assert_eq!(joins, base_joins);
        assert_eq!(audio.len(), base_audio.len());
        assert_eq!(audio[0].source, base_audio[0].source);
        assert!(!video.iter().any(export_spec_is_black_gap));
        // And the builder argv is the pre-slice golden shape.
        let args = build_concat_export_args(&video, Path::new("joined.mp4")).expect("builds");
        let a = str_args(&args);
        assert!(!a.iter().any(|x| x.contains("color=c=black")), "{}", a.join(" "));
    }

    #[test]
    fn export_specs_gapfilled_overlap_rejects_and_two_track_overlay_extracts()
    {
        // Overlap: clip-b starts at 2.0, inside clip-a's [0, 2.5).
        let mut value = export_spec_fx_base();
        value["timeline"]["tracks"][0]["clips"][0]["startTime"] = serde_json::json!(2.0);
        let project = export_spec_fx_parse(value);
        let err = export_specs_from_project_gapfilled(
            &project,
            &export_spec_fx_paths,
            1280,
            720,
        )
        .expect_err("overlap must still fail gap-filled");
        assert!(
            err.contains("overlap") && err.contains("not supported"),
            "{err}"
        );

        // Two visible visual tracks now extract as base + overlay
        // (T2576): the timeline stores the front-most track at
        // index 0, so the inserted v2 (stored FIRST) is the overlay
        // and v1 (stored last among visual tracks) stays the base.
        let mut value = export_spec_fx_base();
        let second = export_spec_fx_track(
            "v2",
            "video",
            vec![export_spec_fx_clip("clip-c", "m-c", "v2", 0.0, 1.0, 0.0)],
        );
        value["timeline"]["tracks"]
            .as_array_mut()
            .expect("tracks array")
            .insert(0, second);
        let project = export_spec_fx_parse(value);
        let (video, audio, duration, joins) = export_specs_from_project_gapfilled(
            &project,
            &export_spec_fx_paths,
            1280,
            720,
        )
        .expect("two-track project must extract base + overlay");
        assert_eq!(video.len(), 3, "{video:?}");
        assert_eq!(video[0].source, PathBuf::from("media/m-a.mp4"));
        assert_eq!(video[0].role, ClipRole::Base);
        assert_eq!(video[1].source, PathBuf::from("media/m-b.mp4"));
        assert_eq!(video[1].role, ClipRole::Base);
        assert_eq!(video[2].source, PathBuf::from("media/m-c.mp4"));
        assert_eq!(video[2].role, ClipRole::Overlay);
        assert_eq!(video[2].timeline_start, 0.0);
        assert_eq!(joins, vec![None, None], "joins stay parallel to the vec");
        assert_eq!(duration, 6.0);
        assert_eq!(audio.len(), 1, "audio delegation unchanged");
        let args = build_concat_export_args(&video, Path::new("joined.mp4"))
            .expect("overlay specs must build");
        let a = str_args(&args);
        let graph = &a[a.iter().position(|x| x == "-filter_complex").unwrap() + 1];
        assert!(graph.contains("between(t,0,1)"), "{graph}");
        assert!(graph.contains("[vout]"), "{graph}");

        // T2596: a third visible visual track no longer rejects --
        // three tracks extract base + overlays in fold order. This
        // fixture's stored tracks are [v2, v1, a1, v3], so the
        // visible stored order is [v2, v1, v3]: v3 (last stored,
        // pushed after the audio track) is the base, v1 folds over
        // it first, and v2 (first stored) folds last/on-top.
        let mut value = export_spec_fx_base();
        let tracks = value["timeline"]["tracks"].as_array_mut().expect("tracks");
        tracks.insert(
            0,
            export_spec_fx_track(
                "v2",
                "video",
                vec![export_spec_fx_clip("clip-c", "m-c", "v2", 0.0, 1.0, 0.0)],
            ),
        );
        tracks.push(export_spec_fx_track(
            "v3",
            "video",
            vec![export_spec_fx_clip("clip-d", "m-d", "v3", 0.0, 1.0, 0.0)],
        ));
        let project = export_spec_fx_parse(value);
        let (video, _, _, joins) = export_specs_from_project_gapfilled(
            &project,
            &export_spec_fx_paths,
            1280,
            720,
        )
        .expect("three video tracks extract base + overlays in fold order");
        let sources: Vec<PathBuf> = video.iter().map(|spec| spec.source.clone()).collect();
        assert_eq!(
            sources,
            vec![
                PathBuf::from("media/m-d.mp4"),
                PathBuf::from("media/m-a.mp4"),
                PathBuf::from("media/m-b.mp4"),
                PathBuf::from("media/m-c.mp4"),
            ],
            "{video:?}"
        );
        let roles: Vec<ClipRole> = video.iter().map(|spec| spec.role).collect();
        assert_eq!(
            roles,
            vec![
                ClipRole::Base,
                ClipRole::Overlay,
                ClipRole::Overlay,
                ClipRole::Overlay,
            ]
        );
        assert_eq!(joins, vec![None, None, None]);
        let args = build_concat_export_args(&video, Path::new("joined.mp4"))
            .expect("three-track specs must build");
        let a = str_args(&args);
        let graph = &a[a.iter().position(|x| x == "-filter_complex").unwrap() + 1];
        assert!(
            graph.contains(
                "[vbase][ov0]overlay=eof_action=pass:enable='between(t,0,2.5)'[tmp0];\
                 [tmp0][ov1]overlay=eof_action=pass:enable='between(t,2.5,4)'[tmp1];\
                 [tmp1][ov2]overlay=eof_action=pass:enable='between(t,0,1)'[vout]"
            ),
            "{graph}"
        );
    }

    #[test]
    fn export_specs_overlay_gaps_allowed_overlap_rejects_and_legacy_entries_still_reject()
    {
        // Overlay gap: clip-c sits at [1, 2) on the overlay track --
        // the leading overlay gap emits NO spec (no black segment);
        // the builder's enable window simply never opens there.
        let mut value = export_spec_fx_base();
        value["timeline"]["tracks"].as_array_mut().expect("tracks").insert(
            0,
            export_spec_fx_track(
                "v2",
                "video",
                vec![export_spec_fx_clip("clip-c", "m-c", "v2", 1.0, 1.0, 0.0)],
            ),
        );
        let project = export_spec_fx_parse(value);
        let (video, _, _, joins) =
            export_specs_from_project_gapfilled(&project, &export_spec_fx_paths, 1280, 720)
                .expect("gapped overlay must extract");
        assert_eq!(video.len(), 3, "{video:?}");
        assert_eq!(video[2].role, ClipRole::Overlay);
        assert_eq!(video[2].timeline_start, 1.0);
        assert!(!video.iter().any(export_spec_is_black_gap), "{video:?}");
        assert_eq!(joins, vec![None, None]);
        let args = build_concat_export_args(&video, Path::new("joined.mp4")).expect("builds");
        let a = str_args(&args);
        let graph = &a[a.iter().position(|x| x == "-filter_complex").unwrap() + 1];
        assert!(graph.contains("between(t,1,2)"), "{graph}");
        assert!(!graph.contains("color=c=black"), "{graph}");

        // The base extractor/ranged entries keep the legacy
        // two-track reject (overlay is gap-filled full-file only).
        let err = export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
            .expect_err("base entry must still reject two tracks");
        assert!(err.contains("multi-track compositing not supported yet"), "{err}");

        // Overlap WITHIN the overlay track rejects by name.
        let mut value = export_spec_fx_base();
        value["timeline"]["tracks"].as_array_mut().expect("tracks").insert(
            0,
            export_spec_fx_track(
                "v2",
                "video",
                vec![
                    export_spec_fx_clip("clip-c", "m-c", "v2", 0.0, 2.0, 0.0),
                    export_spec_fx_clip("clip-d", "m-d", "v2", 1.0, 1.0, 0.0),
                ],
            ),
        );
        let project = export_spec_fx_parse(value);
        let err = export_specs_from_project_gapfilled(
            &project,
            &export_spec_fx_paths,
            1280,
            720,
        )
        .expect_err("overlay overlap must fail by name");
        assert!(
            err.contains("overlay") && err.contains("overlap") && err.contains("v2"),
            "{err}"
        );

        // Base gap-fill and overlay compose: clip-b pushed to 3.0
        // leaves a base gap [2.5, 3.0) filled black, overlay intact.
        let mut value = export_spec_fx_base();
        value["timeline"]["tracks"].as_array_mut().expect("tracks").insert(
            0,
            export_spec_fx_track(
                "v2",
                "video",
                vec![export_spec_fx_clip("clip-c", "m-c", "v2", 0.0, 1.0, 0.0)],
            ),
        );
        value["timeline"]["tracks"][1]["clips"][0]["startTime"] = serde_json::json!(3.0);
        let project = export_spec_fx_parse(value);
        let (video, _, _, _) =
            export_specs_from_project_gapfilled(&project, &export_spec_fx_paths, 1280, 720)
                .expect("base gap + overlay must extract");
        assert_eq!(video.len(), 4, "{video:?}");
        assert!(export_spec_is_black_gap(&video[1]), "{video:?}");
        assert_eq!(video[1].role, ClipRole::Base);
        assert_eq!(video[3].role, ClipRole::Overlay);
        let args = build_concat_export_args(&video, Path::new("joined.mp4")).expect("builds");
        let graph = str_args(&args).join(" ");
        assert!(graph.contains("color=c=black"), "{graph}");
        assert!(graph.contains("[ov0]"), "{graph}");
    }

    #[test]
    fn export_specs_overlay_with_any_transition_rejected_named() {
        // Transition on the BASE track + overlay present.
        let mut value = export_spec_fx_base();
        value["timeline"]["tracks"].as_array_mut().expect("tracks").insert(
            0,
            export_spec_fx_track(
                "v2",
                "video",
                vec![export_spec_fx_clip("clip-c", "m-c", "v2", 0.0, 1.0, 0.0)],
            ),
        );
        value["timeline"]["tracks"][1]["transitions"] = serde_json::json!([
            export_spec_fx_transition(
                "t-ab",
                "clip-a",
                "clip-b",
                "crossfade",
                1.0,
                serde_json::json!({}),
            )
        ]);
        let project = export_spec_fx_parse(value);
        let err = export_specs_from_project_gapfilled(
            &project,
            &export_spec_fx_paths,
            1280,
            720,
        )
        .expect_err("base transition + overlay must fail by name");
        assert!(
            err.contains("xfade") && err.contains("overlay compositing"),
            "{err}"
        );

        // Any transition on the OVERLAY track rejects by name too.
        let mut value = export_spec_fx_base();
        value["timeline"]["tracks"].as_array_mut().expect("tracks").insert(
            0,
            export_spec_fx_track(
                "v2",
                "video",
                vec![export_spec_fx_clip("clip-c", "m-c", "v2", 0.0, 1.0, 0.0)],
            ),
        );
        value["timeline"]["tracks"][0]["transitions"] = serde_json::json!([
            export_spec_fx_transition(
                "t-cx",
                "clip-c",
                "clip-x",
                "crossfade",
                1.0,
                serde_json::json!({}),
            )
        ]);
        let project = export_spec_fx_parse(value);
        let err = export_specs_from_project_gapfilled(
            &project,
            &export_spec_fx_paths,
            1280,
            720,
        )
        .expect_err("overlay transition must fail by name");
        assert!(
            err.contains("overlay track") && err.contains("xfade"),
            "{err}"
        );
    }

    #[test]
    fn export_specs_gapfilled_three_visible_tracks_extracts_in_fold_order() {
        // T2596: three visible visual tracks extract as base + two
        // overlay tracks. Stored order (front-most at index 0) is
        // [vtop, vmid, v1, a1] -- visible stored order
        // [vtop, vmid, v1] -- so painter order last-to-first
        // (web `getVisibleTrackRenderOrder`,
        // `timeline-items.ts:57-69`) makes v1 (clip-a/clip-b) the
        // base, vmid folds over it FIRST, and vtop (first stored)
        // folds LAST/on-top. Specs therefore append base first,
        // then mid, then top -- NOT stored order (top before mid).
        let mut value = export_spec_fx_base();
        value["timeline"]["tracks"].as_array_mut().expect("tracks").insert(
            0,
            export_spec_fx_track(
                "vtop",
                "video",
                vec![export_spec_fx_clip("clip-top", "m-top", "vtop", 0.0, 1.0, 0.0)],
            ),
        );
        value["timeline"]["tracks"].as_array_mut().expect("tracks").insert(
            1,
            export_spec_fx_track(
                "vmid",
                "video",
                vec![export_spec_fx_clip("clip-mid", "m-mid", "vmid", 0.0, 1.0, 0.0)],
            ),
        );
        let project = export_spec_fx_parse(value);
        let (video, audio, duration, joins) =
            export_specs_from_project_gapfilled(&project, &export_spec_fx_paths, 1280, 720)
                .expect("three-track project must extract base + two overlays");
        let sources: Vec<PathBuf> = video.iter().map(|spec| spec.source.clone()).collect();
        assert_eq!(
            sources,
            vec![
                PathBuf::from("media/m-a.mp4"),
                PathBuf::from("media/m-b.mp4"),
                PathBuf::from("media/m-mid.mp4"),
                PathBuf::from("media/m-top.mp4"),
            ],
            "spec order is base, then fold order (mid before top): {video:?}"
        );
        let roles: Vec<ClipRole> = video.iter().map(|spec| spec.role).collect();
        assert_eq!(
            roles,
            vec![
                ClipRole::Base,
                ClipRole::Base,
                ClipRole::Overlay,
                ClipRole::Overlay,
            ]
        );
        let starts: Vec<f64> = video.iter().map(|spec| spec.timeline_start).collect();
        assert_eq!(starts, vec![0.0, 2.5, 0.0, 0.0]);
        assert!(!video.iter().any(export_spec_is_black_gap), "{video:?}");
        assert_eq!(joins, vec![None, None, None], "joins stay parallel to the vec");
        assert_eq!(duration, 6.0);
        assert_eq!(audio.len(), 1, "audio delegation unchanged");
        // The builder folds in vec order: mid (ov0) over [vbase]
        // into [tmp0], then top (ov1) into [vout].
        let args = build_concat_export_args(&video, Path::new("joined.mp4"))
            .expect("three-track specs must build");
        let a = str_args(&args);
        let graph = &a[a.iter().position(|x| x == "-filter_complex").unwrap() + 1];
        assert!(
            graph.contains(
                "[vbase][ov0]overlay=eof_action=pass:enable='between(t,0,1)'[tmp0];\
                 [tmp0][ov1]overlay=eof_action=pass:enable='between(t,0,1)'[vout]"
            ),
            "{graph}"
        );

        // The base/ranged entries keep the legacy multi-track
        // reject for any count >= 2 (overlay remains the
        // full-file gap-filled entry only).
        let err = export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
            .expect_err("base entry must still reject three tracks");
        assert!(
            err.contains("multi-track compositing not supported yet") && err.contains("3 visible"),
            "{err}"
        );
        let err = export_specs_from_project_ranged(
            &project,
            &export_spec_fx_paths,
            1280,
            720,
            Some((0.0, 4.0)),
        )
        .expect_err("ranged entry must still reject three tracks");
        assert!(
            err.contains("multi-track compositing not supported yet") && err.contains("3 visible"),
            "{err}"
        );
    }

    #[test]
    fn export_specs_gapfilled_three_tracks_middle_overlay_gap_absent_spec() {
        // T2596: a gap on the MIDDLE overlay track (between its
        // two clips, [1, 3)) emits NO spec for that track -- no
        // black segment in the overlay region -- while the base
        // and the top track extract untouched. Stored order is
        // [vtop, vmid, v1, a1] as in the fold-order test above.
        let mut value = export_spec_fx_base();
        value["timeline"]["tracks"].as_array_mut().expect("tracks").insert(
            0,
            export_spec_fx_track(
                "vtop",
                "video",
                vec![export_spec_fx_clip("clip-top", "m-top", "vtop", 0.0, 1.0, 0.0)],
            ),
        );
        value["timeline"]["tracks"].as_array_mut().expect("tracks").insert(
            1,
            export_spec_fx_track(
                "vmid",
                "video",
                vec![
                    export_spec_fx_clip("clip-mid1", "m-mid1", "vmid", 0.0, 1.0, 0.0),
                    export_spec_fx_clip("clip-mid2", "m-mid2", "vmid", 3.0, 1.0, 0.0),
                ],
            ),
        );
        let project = export_spec_fx_parse(value);
        let (video, _, _, joins) =
            export_specs_from_project_gapfilled(&project, &export_spec_fx_paths, 1280, 720)
                .expect("gapped middle overlay track must extract");
        let sources: Vec<PathBuf> = video.iter().map(|spec| spec.source.clone()).collect();
        assert_eq!(
            sources,
            vec![
                PathBuf::from("media/m-a.mp4"),
                PathBuf::from("media/m-b.mp4"),
                PathBuf::from("media/m-mid1.mp4"),
                PathBuf::from("media/m-mid2.mp4"),
                PathBuf::from("media/m-top.mp4"),
            ],
            "{video:?}"
        );
        let roles: Vec<ClipRole> = video.iter().map(|spec| spec.role).collect();
        assert_eq!(
            roles,
            vec![
                ClipRole::Base,
                ClipRole::Base,
                ClipRole::Overlay,
                ClipRole::Overlay,
                ClipRole::Overlay,
            ]
        );
        let starts: Vec<f64> = video.iter().map(|spec| spec.timeline_start).collect();
        assert_eq!(starts, vec![0.0, 2.5, 0.0, 3.0, 0.0]);
        assert!(
            !video.iter().any(export_spec_is_black_gap),
            "overlay gaps are absent specs, never black segments: {video:?}"
        );
        assert_eq!(joins, vec![None, None, None, None]);
        let args = build_concat_export_args(&video, Path::new("joined.mp4")).expect("builds");
        let a = str_args(&args);
        let graph = &a[a.iter().position(|x| x == "-filter_complex").unwrap() + 1];
        assert!(!graph.contains("color=c=black"), "{graph}");
        assert!(
            graph.contains(
                "[vbase][ov0]overlay=eof_action=pass:enable='between(t,0,1)'[tmp0];\
                 [tmp0][ov1]overlay=eof_action=pass:enable='between(t,3,4)'[tmp1];\
                 [tmp1][ov2]overlay=eof_action=pass:enable='between(t,0,1)'[vout]"
            ),
            "{graph}"
        );
    }

    #[test]
    fn export_specs_gapfilled_three_tracks_middle_overlap_and_transition_reject_named() {
        // T2596 per-track rejects: an overlap WITHIN the middle
        // overlay track rejects citing that track, and a
        // transition on ANY overlay track (here the middle one,
        // not just the first-stored/top one) rejects by name.
        let mut value = export_spec_fx_base();
        value["timeline"]["tracks"].as_array_mut().expect("tracks").insert(
            0,
            export_spec_fx_track(
                "vtop",
                "video",
                vec![export_spec_fx_clip("clip-top", "m-top", "vtop", 0.0, 1.0, 0.0)],
            ),
        );
        value["timeline"]["tracks"].as_array_mut().expect("tracks").insert(
            1,
            export_spec_fx_track(
                "vmid",
                "video",
                vec![
                    export_spec_fx_clip("clip-mid1", "m-mid1", "vmid", 0.0, 2.0, 0.0),
                    export_spec_fx_clip("clip-mid2", "m-mid2", "vmid", 1.0, 1.0, 0.0),
                ],
            ),
        );
        let project = export_spec_fx_parse(value);
        let err = export_specs_from_project_gapfilled(
            &project,
            &export_spec_fx_paths,
            1280,
            720,
        )
        .expect_err("middle-track overlap must fail by name");
        assert!(
            err.contains("overlay track vmid") && err.contains("overlap"),
            "{err}"
        );

        // Transition on the middle overlay track: stored tracks
        // are [vtop, vmid, v1, a1], so index 1 is vmid.
        let mut value = export_spec_fx_base();
        value["timeline"]["tracks"].as_array_mut().expect("tracks").insert(
            0,
            export_spec_fx_track(
                "vtop",
                "video",
                vec![export_spec_fx_clip("clip-top", "m-top", "vtop", 0.0, 1.0, 0.0)],
            ),
        );
        value["timeline"]["tracks"].as_array_mut().expect("tracks").insert(
            1,
            export_spec_fx_track(
                "vmid",
                "video",
                vec![export_spec_fx_clip("clip-mid1", "m-mid1", "vmid", 0.0, 1.0, 0.0)],
            ),
        );
        value["timeline"]["tracks"][1]["transitions"] = serde_json::json!([
            export_spec_fx_transition(
                "t-mid",
                "clip-mid1",
                "clip-x",
                "crossfade",
                1.0,
                serde_json::json!({}),
            )
        ]);
        let project = export_spec_fx_parse(value);
        let err = export_specs_from_project_gapfilled(
            &project,
            &export_spec_fx_paths,
            1280,
            720,
        )
        .expect_err("middle-track transition must fail by name");
        assert!(
            err.contains("track vmid") && err.contains("overlay track") && err.contains("xfade"),
            "{err}"
        );
    }

    #[test]
    fn export_specs_gapfilled_with_xfade_transition_rejected_named() {
        // Crossfade pair shifted together by +1.0 (still adjacent,
        // valid transition geometry) leaves a leading gap: the fill
        // and the transition cannot share the export.
        let mut value = export_spec_fx_base();
        value["timeline"]["tracks"][0]["clips"][0]["startTime"] = serde_json::json!(3.5);
        value["timeline"]["tracks"][0]["clips"][1]["startTime"] = serde_json::json!(1.0);
        export_spec_fx_add_transitions(
            &mut value,
            vec![export_spec_fx_transition(
                "t-ab",
                "clip-a",
                "clip-b",
                "crossfade",
                1.0,
                serde_json::json!({}),
            )],
        );
        let project = export_spec_fx_parse(value);
        let err = export_specs_from_project_gapfilled(
            &project,
            &export_spec_fx_paths,
            1280,
            720,
        )
        .expect_err("gap-fill plus xfade transition must fail by name");
        assert!(
            err.starts_with("stage 'extract':")
                && err.contains("black gap-fill")
                && err.contains("xfade"),
            "{err}"
        );
    }

    #[test]
    fn export_specs_overlap_rejected() {
        let mut value = export_spec_fx_base();
        value["timeline"]["tracks"][0]["clips"][0]["startTime"] = serde_json::json!(2.0);
        let project = export_spec_fx_parse(value);
        let err = export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
            .expect_err("overlap between cuts must fail");
        assert!(
            err.contains("overlap")
                && err.contains("clips[1]")
                && err.contains("clips[0]")
                && err.contains("not supported"),
            "{err}"
        );
    }

    #[test]
    fn export_specs_missing_media_path_err() {
        let project = export_spec_fx_parse(export_spec_fx_base());
        let err = export_specs_from_project(
            &project,
            &|media_id: &str| {
                if media_id == "m-b" {
                    None
                } else {
                    export_spec_fx_paths(media_id)
                }
            },
            1280,
            720,
        )
        .expect_err("unresolvable video media must fail");
        assert!(
            err.contains("clip-b") && err.contains("media m-b has no resolvable path"),
            "{err}"
        );

        // An empty resolved path is equally unresolvable.
        let err = export_specs_from_project(
            &project,
            &|media_id: &str| {
                if media_id == "m-a" {
                    Some(PathBuf::new())
                } else {
                    export_spec_fx_paths(media_id)
                }
            },
            1280,
            720,
        )
        .expect_err("empty video media path must fail");
        assert!(
            err.contains("clip-a") && err.contains("media m-a has no resolvable path"),
            "{err}"
        );
    }

    #[test]
    fn export_specs_empty_project_err() {
        let mut value = export_spec_fx_base();
        value["timeline"]["tracks"] = serde_json::json!([]);
        let project = export_spec_fx_parse(value);
        let err = export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
            .expect_err("project with no tracks must fail");
        assert!(err.contains("no eligible video clips"), "{err}");

        // Audio-only timeline: still no eligible video clips.
        let mut value = export_spec_fx_base();
        let audio_only = value["timeline"]["tracks"][1].clone();
        value["timeline"]["tracks"] = serde_json::json!([audio_only]);
        let project = export_spec_fx_parse(value);
        let err = export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
            .expect_err("audio-only project must fail");
        assert!(err.contains("no eligible video clips"), "{err}");
    }

    #[test]
    fn export_specs_speed_reversed_and_effect_rejected() {
        // T2433 behavior change (intentional): constant speed != 1
        // no longer rejects. clip-a (stored second) at speed 2 with
        // a consistent source span (out = in + duration * speed =
        // 0.5 + 5.0) extracts as ONE constant-rate segment carrying
        // `speed: 2.0, fps: 30.0`; the old test asserted the pre-
        // T2433 `speed != 1` reject. (An inconsistent span still
        // rejects -- see the speed-integral reject test below.)
        let mut value = export_spec_fx_base();
        value["timeline"]["tracks"][0]["clips"][1]["speed"] = serde_json::json!(2.0);
        value["timeline"]["tracks"][0]["clips"][1]["outPoint"] = serde_json::json!(5.5);
        let project = export_spec_fx_parse(value);
        let (video, _, _, _) = export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
            .expect("consistent constant speed 2 must extract");
        assert_eq!(video.len(), 2);
        assert_eq!(video[0].in_sec, 0.5);
        assert_eq!(video[0].out_sec, 5.5);
        assert_eq!(video[0].speed, 2.0);
        assert_eq!(video[0].fps, 30.0);
        assert_eq!(video[1].speed, 1.0);
        assert!(build_concat_export_args(&video, Path::new("joined.mp4")).is_ok());

        let mut value = export_spec_fx_base();
        value["timeline"]["tracks"][0]["clips"][1]["reversed"] = serde_json::json!(true);
        let project = export_spec_fx_parse(value);
        let err = export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
            .expect_err("reversed video must fail");
        assert!(err.contains("clip-a") && err.contains("reversed"), "{err}");

        // An enabled effect whose kind the export filter chain
        // cannot render still rejects with the honest error (shape
        // preserved); supported kinds pass -- see the T2270 test
        // below (`brightness` here previously stood in for this
        // case, but it is a supported kind).
        let mut value = export_spec_fx_base();
        value["timeline"]["tracks"][0]["clips"][1]["effects"] = serde_json::json!([
            {"id": "e1", "type": "sepia", "params": {}, "enabled": true}
        ]);
        let project = export_spec_fx_parse(value);
        let err = export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
            .expect_err("unsupported enabled video effect must fail");
        assert!(
            err.contains("clip-a")
                && err.contains("effects are not supported yet")
                && err.contains("enabled effect sepia"),
            "{err}"
        );
    }

    #[test]
    fn export_specs_supported_effects_pass_and_disabled_effects_never_reject() {
        // T2270: the extractor gate aligns with renderer capability.
        // The exact kinds/values the app tests attach via
        // `model_effects_from_state` (brightness 20 / contrast -15
        // -> value 0.85 / saturation 25 -> value 1.25 / blur 2.5 ->
        // radius 2.5, all enabled) must extract: the runner threads
        // them globally through `with_effects` ->
        // `ffmpeg_filter_chain`, so they are not a per-clip spec
        // concern and must not block eligibility.
        let mut value = export_spec_fx_base();
        value["timeline"]["tracks"][0]["clips"][1]["effects"] = serde_json::json!([
            {"id": "e1", "type": "brightness", "params": {"value": 20}, "enabled": true},
            {"id": "e2", "type": "contrast", "params": {"value": 0.85}, "enabled": true},
            {"id": "e3", "type": "saturation", "params": {"value": 1.25}, "enabled": true},
            {"id": "e4", "type": "blur", "params": {"radius": 2.5}, "enabled": true}
        ]);
        let project = export_spec_fx_parse(value);
        let (video, _, _, _) =
            export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
                .expect("supported enabled effects must extract");
        assert_eq!(video.len(), 2);

        // Grayscale is in the supported set via the bridge's
        // saturation approximation (`amount` -> saturation
        // `-100 * amount`, rendered as `eq` saturation), and a
        // known kind with a missing param falls back to neutral in
        // that same bridge -- neither rejects on params.
        for effects in [
            serde_json::json!([
                {"id": "e1", "type": "grayscale", "params": {"amount": 1}, "enabled": true}
            ]),
            serde_json::json!([
                {"id": "e1", "type": "brightness", "params": {}, "enabled": true}
            ]),
        ] {
            let mut value = export_spec_fx_base();
            value["timeline"]["tracks"][0]["clips"][1]["effects"] = effects;
            let project = export_spec_fx_parse(value);
            let (video, _, _, _) =
                export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
                    .expect("known-kind enabled effect must extract");
            assert_eq!(video.len(), 2);
        }

        // Disabled effects never reject, whatever their kind.
        let mut value = export_spec_fx_base();
        value["timeline"]["tracks"][0]["clips"][1]["effects"] = serde_json::json!([
            {"id": "e1", "type": "sepia", "params": {}, "enabled": false},
            {"id": "e2", "type": "hue", "params": {}, "enabled": false},
            {"id": "e3", "type": "brightness", "params": {"value": 999}, "enabled": false}
        ]);
        let project = export_spec_fx_parse(value);
        let (video, _, _, _) =
            export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
                .expect("disabled effects must never reject");
        assert_eq!(video.len(), 2);

        // Unsupported enabled kinds still reject with the existing
        // honest error shape, including when mixed behind a
        // supported kind (ALL enabled effects must be supported).
        for kind in ["sepia", "hue", "hue-saturation", "vignette", "invert"] {
            let mut value = export_spec_fx_base();
            value["timeline"]["tracks"][0]["clips"][1]["effects"] = serde_json::json!([
                {"id": "e0", "type": "brightness", "params": {"value": 20}, "enabled": true},
                {"id": "e1", "type": kind, "params": {}, "enabled": true}
            ]);
            let project = export_spec_fx_parse(value);
            let err = export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
                .expect_err("unsupported enabled effect must fail");
            assert!(
                err.contains("clip-a")
                    && err.contains("effects are not supported yet")
                    && err.contains(&format!("enabled effect {kind}")),
                "{err}"
            );
        }
    }

    #[test]
    fn export_specs_hidden_track_exempt_and_multi_track_rejected() {
        let mut hidden_clip = export_spec_fx_clip("clip-h", "m-h", "v2", 0.0, 2.0, 0.0);
        hidden_clip["effects"] = serde_json::json!([
            {"id": "e1", "type": "brightness", "params": {}, "enabled": true}
        ]);
        let mut hidden_track = export_spec_fx_track("v2", "video", vec![hidden_clip]);
        hidden_track["hidden"] = serde_json::json!(true);

        let mut value = export_spec_fx_base();
        value["timeline"]["tracks"]
            .as_array_mut()
            .expect("tracks array")
            .push(hidden_track);
        let project = export_spec_fx_parse(value);
        let (video, _, _, _) =
            export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
                .expect("hidden track features never block");
        assert_eq!(video.len(), 2);

        // The same track visible is a second visual track: reject.
        let mut value = export_spec_fx_base();
        let mut visible_track = export_spec_fx_track(
            "v2",
            "video",
            vec![export_spec_fx_clip("clip-h", "m-h", "v2", 0.0, 2.0, 0.0)],
        );
        visible_track["hidden"] = serde_json::json!(false);
        value["timeline"]["tracks"]
            .as_array_mut()
            .expect("tracks array")
            .push(visible_track);
        let project = export_spec_fx_parse(value);
        let err = export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
            .expect_err("second visible visual track must fail");
        assert!(err.contains("multi-track"), "{err}");
    }

    #[test]
    fn export_specs_image_media_and_odd_dims_rejected() {
        let mut value = export_spec_fx_base();
        value["mediaLibrary"]["items"] = serde_json::json!([
            {"id": "m-a", "name": "m-a", "type": "image"}
        ]);
        let project = export_spec_fx_parse(value);
        let err = export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
            .expect_err("image media on the video track must fail");
        assert!(err.contains("clip-a") && err.contains("image"), "{err}");

        let project = export_spec_fx_parse(export_spec_fx_base());
        let err = export_specs_from_project(&project, &export_spec_fx_paths, 1281, 720)
            .expect_err("odd output width must fail");
        assert!(err.contains("width"), "{err}");
    }

    #[test]
    fn export_specs_source_range_past_media_duration_rejected() {
        // K7-CLAMP §8: clip-a spans in_point 0.5 + duration 2.5 = 3.0s;
        // a known `metadata.duration` bound of 2.0s is exceeded by
        // more than the §8 tolerance (1e-3), so extraction rejects
        // naming the clip instead of letting `trim` silently end at
        // EOF downstream.
        let mut value = export_spec_fx_base();
        value["mediaLibrary"]["items"] = serde_json::json!([
            {"id": "m-a", "name": "m-a", "type": "video",
             "metadata": {"duration": 2.0}}
        ]);
        let project = export_spec_fx_parse(value);
        let err = export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
            .expect_err("video span past the known media duration must fail");
        assert!(err.starts_with("stage 'extract':"), "{err}");
        assert_eq!(err.matches("stage 'extract':").count(), 1, "{err}");
        assert!(
            err.contains("clip clip-a: source range exceeds media duration"),
            "{err}"
        );
        assert!(err.contains("3s") && err.contains("2s"), "{err}");

        // Just past the tolerance (`1e-3`): bound 2.998s leaves a
        // 0.002s overrun, still a reject pinned to the same clip.
        let mut value = export_spec_fx_base();
        value["mediaLibrary"]["items"] = serde_json::json!([
            {"id": "m-a", "name": "m-a", "type": "video",
             "metadata": {"duration": 2.998}}
        ]);
        let project = export_spec_fx_parse(value);
        let err = export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
            .expect_err("video span past bound + 1e-3 must fail");
        assert!(
            err.contains("clip clip-a: source range exceeds media duration"),
            "{err}"
        );
    }

    #[test]
    fn export_specs_media_duration_guard_exact_unknown_and_audio_unaffected() {
        // Bound exactly at the span end (3.0s, §8 tolerance): a clip
        // trimmed exactly to the container duration extracts.
        let mut value = export_spec_fx_base();
        value["mediaLibrary"]["items"] = serde_json::json!([
            {"id": "m-a", "name": "m-a", "type": "video",
             "metadata": {"duration": 3.0}}
        ]);
        let project = export_spec_fx_parse(value);
        let (video, _, _, _) =
            export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
                .expect("clip trimmed exactly to the media duration must extract");
        assert_eq!(video.len(), 2);
        assert_eq!(video[0].out_sec, 3.0);

        // Within tolerance over the bound (2.9995s: 0.0005s overrun
        // <= 1e-3) also extracts -- only genuinely past-end spans
        // reject.
        let mut value = export_spec_fx_base();
        value["mediaLibrary"]["items"] = serde_json::json!([
            {"id": "m-a", "name": "m-a", "type": "video",
             "metadata": {"duration": 2.9995}}
        ]);
        let project = export_spec_fx_parse(value);
        export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
            .expect("span within 1e-3 of the media duration must extract");

        // Unknown bound: the explicit `0.0` sentinel never rejects,
        // however far the span runs past where the media would end.
        let mut value = export_spec_fx_base();
        value["mediaLibrary"]["items"] = serde_json::json!([
            {"id": "m-a", "name": "m-a", "type": "video",
             "metadata": {"duration": 0.0}}
        ]);
        let project = export_spec_fx_parse(value);
        let (video, _, _, _) =
            export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
                .expect("unknown (0.0 sentinel) media duration must not reject");
        assert_eq!(video.len(), 2);

        // Non-finite/non-positive bounds (only reachable by direct
        // struct mutation -- JSON cannot carry them) are likewise
        // unknown and never reject.
        let mut value = export_spec_fx_base();
        value["mediaLibrary"]["items"] = serde_json::json!([
            {"id": "m-a", "name": "m-a", "type": "video",
             "metadata": {"duration": 2.0}}
        ]);
        let mut project = export_spec_fx_parse(value);
        for bound in [f64::NAN, f64::INFINITY, -1.0] {
            project.media_library.items[0].metadata.duration = bound;
            export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
                .expect("non-finite/non-positive media duration is an unknown bound");
        }

        // Audio clips are not guarded here (§8 covers the video
        // specs only; the mixdown extractor handles audio spans
        // separately): an audio item whose bound (1.0s) is shorter
        // than its clip's span (0.0..4.0s) does not trip the guard,
        // and the mixdown extraction is unaffected.
        let mut value = export_spec_fx_base();
        value["mediaLibrary"]["items"] = serde_json::json!([
            {"id": "m-au", "name": "m-au", "type": "audio",
             "metadata": {"duration": 1.0}}
        ]);
        let project = export_spec_fx_parse(value);
        let (video, audio, _, _) =
            export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
                .expect("audio span past its metadata bound must not trip the video guard");
        assert_eq!(video.len(), 2);
        assert_eq!(audio.len(), 1, "{audio:?}");
        assert_eq!(audio[0].source_out_sec, 4.0);
    }

    // --- speed segmentation: web SpeedEngine semantics (T2433) ---

    #[test]
    fn export_specs_speed_ramp_segments_match_web_integral() {
        // T2432 spec case: keys {0s, 1x, linear}, {2s, 2x, linear}
        // over a 4s source span. Web integral:
        // Int_0^2 ds/(1+s/2) + Int_2^4 ds/2 = 2 ln 2 + 1.
        let expected_duration = 1.0 + 2.0 * 2f64.ln();
        let mut value = export_spec_fx_base();
        // clip-a (stored second): source span 1.0..5.0.
        let clip_a = &mut value["timeline"]["tracks"][0]["clips"][1];
        clip_a["inPoint"] = serde_json::json!(1.0);
        clip_a["outPoint"] = serde_json::json!(5.0);
        clip_a["duration"] = serde_json::json!(expected_duration);
        clip_a["speedKeyframes"] = serde_json::json!([
            {"id": "k1", "time": 0.0, "speed": 1.0, "easing": "linear"},
            {"id": "k2", "time": 2.0, "speed": 2.0, "easing": "linear"}
        ]);
        // clip-b (stored first) starts where clip-a ends.
        value["timeline"]["tracks"][0]["clips"][0]["startTime"] =
            serde_json::json!(expected_duration);
        let project = export_spec_fx_parse(value);
        let (video, _, _, _) = export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
            .expect("ramped clip extracts");
        assert!(video.len() >= 3, "ramp segments + clip-b: {}", video.len());
        let (ramp, rest) = video.split_at(video.len() - 1);
        assert_eq!(rest[0].source, PathBuf::from("media/m-b.mp4"));
        assert_eq!(rest[0].speed, 1.0);
        // Source coverage is contiguous 1.0..5.0 at <= 0.1s pieces.
        assert_eq!(ramp[0].in_sec, 1.0);
        assert_eq!(ramp.last().expect("ramp segment").out_sec, 5.0);
        for window in ramp.windows(2) {
            assert_eq!(window[0].out_sec, window[1].in_sec);
            assert!(window[0].out_sec - window[0].in_sec <= 0.1 + 1e-12);
            let prev_end = window[0].timeline_start
                + (window[0].out_sec - window[0].in_sec) / window[0].speed;
            assert!(
                (window[1].timeline_start - prev_end).abs() < 1e-9,
                "segment timeline contiguity: {:?}",
                window[1]
            );
        }
        // Segment rates reproduce the clip duration (T2432 check).
        let total: f64 = ramp
            .iter()
            .map(|spec| (spec.out_sec - spec.in_sec) / spec.speed)
            .sum();
        assert!(
            (total - expected_duration).abs() <= 1e-3,
            "total {total} vs duration {expected_duration}"
        );
        assert!(
            (total - expected_duration).abs() < 1e-6,
            "total {total} vs duration {expected_duration}"
        );
        // Rate shape: starts just above 1x, ends pinned at 2x after
        // the last key.
        assert!(ramp[0].speed > 1.0 && ramp[0].speed < 1.1, "{}", ramp[0].speed);
        assert_eq!(ramp.last().expect("ramp segment").speed, 2.0);
        for spec in ramp {
            assert_eq!(spec.fps, 30.0);
            assert!(spec.speed.is_finite() && spec.speed > 0.0);
        }
        assert!(build_concat_export_args(&video, Path::new("joined.mp4")).is_ok());
    }

    #[test]
    fn export_specs_speed_ramp_start_key_easing_shapes_integral() {
        // Start-key easing shapes the interval (web
        // getSpeedAtSourceTime): with ease-in on the first key,
        // rate(s) = 1 + (s/2)^2 on [0, 2], so the integral is
        // 2 * atan(1) + 1 = pi/2 + 1. A linear read of the same
        // keys integrates to 1 + 2 ln 2 -- far outside 1e-3 -- so
        // acceptance at the eased duration proves the easing is
        // applied. An unknown easing name falls back to linear
        // (web applyEasing default), accepting at the linear
        // duration instead.
        for (easing, duration) in [
            ("ease-in", 1.0 + std::f64::consts::FRAC_PI_2),
            ("bogus-easing", 1.0 + 2.0 * 2f64.ln()),
        ] {
            let mut value = export_spec_fx_base();
            // clip-a (stored second): source span 0.0..4.0.
            let clip_a = &mut value["timeline"]["tracks"][0]["clips"][1];
            clip_a["inPoint"] = serde_json::json!(0.0);
            clip_a["outPoint"] = serde_json::json!(4.0);
            clip_a["duration"] = serde_json::json!(duration);
            clip_a["speedKeyframes"] = serde_json::json!([
                {"id": "k1", "time": 0.0, "speed": 1.0, "easing": easing},
                {"id": "k2", "time": 2.0, "speed": 2.0, "easing": "linear"}
            ]);
            // clip-b (stored first) starts where clip-a ends.
            value["timeline"]["tracks"][0]["clips"][0]["startTime"] =
                serde_json::json!(duration);
            let project = export_spec_fx_parse(value);
            let (video, _, _, _) =
                export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
                    .unwrap_or_else(|err| panic!("easing {easing} must extract: {err}"));
            let (ramp, _) = video.split_at(video.len() - 1);
            let total: f64 = ramp
                .iter()
                .map(|spec| (spec.out_sec - spec.in_sec) / spec.speed)
                .sum();
            assert!(
                (total - duration).abs() < 1e-6,
                "easing {easing}: total {total} vs duration {duration}"
            );
        }
    }

    #[test]
    fn export_specs_speed_rejects_bad_rates_and_duration_mismatch() {
        // Constant speed with an inconsistent span: fixture
        // outPoint = in + duration (span 2.5s) at speed 2
        // integrates to 1.25s != duration 2.5s -> reject, never
        // clamp (T2433 binding decision b).
        let mut value = export_spec_fx_base();
        value["timeline"]["tracks"][0]["clips"][1]["speed"] = serde_json::json!(2.0);
        let project = export_spec_fx_parse(value);
        let err = export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
            .expect_err("constant-speed duration mismatch must fail");
        assert!(err.starts_with("stage 'extract':"), "{err}");
        assert_eq!(err.matches("stage 'extract':").count(), 1, "{err}");
        assert!(
            err.contains("clip-a") && err.contains("speed integral"),
            "{err}"
        );

        // Ramp whose integral (2.386s) disagrees with duration 3.0.
        let mut value = export_spec_fx_base();
        let clip_a = &mut value["timeline"]["tracks"][0]["clips"][1];
        clip_a["inPoint"] = serde_json::json!(0.0);
        clip_a["outPoint"] = serde_json::json!(4.0);
        clip_a["duration"] = serde_json::json!(3.0);
        clip_a["speedKeyframes"] = serde_json::json!([
            {"id": "k1", "time": 0.0, "speed": 1.0, "easing": "linear"},
            {"id": "k2", "time": 2.0, "speed": 2.0, "easing": "linear"}
        ]);
        let project = export_spec_fx_parse(value);
        let err = export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
            .expect_err("ramp duration mismatch must fail");
        assert!(
            err.contains("clip-a") && err.contains("speed integral"),
            "{err}"
        );

        // Zero / negative ramp-key speeds reject by name.
        for bad in [0.0, -1.0] {
            let mut value = export_spec_fx_base();
            let clip_a = &mut value["timeline"]["tracks"][0]["clips"][1];
            clip_a["speedKeyframes"] = serde_json::json!([
                {"id": "kbad", "time": 0.0, "speed": bad, "easing": "linear"}
            ]);
            let project = export_spec_fx_parse(value);
            let err = export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
                .expect_err("bad ramp key speed must fail");
            assert!(
                err.contains("clip-a")
                    && err.contains("speed_keyframe")
                    && err.contains("must be finite and > 0"),
                "bad={bad}: {err}"
            );
        }

        // Non-finite key speeds and a non-finite/zero base speed
        // reject the same way (struct mutation -- JSON cannot
        // carry NaN/inf).
        let mut project = export_spec_fx_parse(export_spec_fx_base());
        let set_clip_a = |project: &mut model::Project, mutate: &dyn Fn(&mut model::Clip)| {
            for track in &mut project.timeline.tracks {
                for clip in &mut track.clips {
                    if clip.id == "clip-a" {
                        mutate(clip);
                    }
                }
            }
        };
        for bad in [f64::NAN, f64::INFINITY] {
            set_clip_a(&mut project, &|clip: &mut model::Clip| {
                clip.speed_keyframes = Some(vec![model::SpeedKeyframe {
                    id: "kbad".to_string(),
                    time: 0.0,
                    speed: bad,
                    easing: "linear".to_string(),
                    extra: Default::default(),
                }]);
            });
            let err = export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
                .expect_err("non-finite ramp key speed must fail");
            assert!(
                err.contains("clip-a") && err.contains("speed_keyframe"),
                "bad={bad}: {err}"
            );
        }
        set_clip_a(&mut project, &|clip: &mut model::Clip| {
            clip.speed_keyframes = None;
            clip.speed = Some(0.0);
        });
        let err = export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
            .expect_err("zero base speed must fail");
        assert!(
            err.contains("clip-a") && err.contains("speed") && err.contains("must be finite"),
            "{err}"
        );
    }

    #[test]
    fn export_specs_ramped_audio_clip_presplits_with_edge_fades_only() {
        // T2433 §4: a ramped clip feeding the delegated audio
        // extractor is pre-split on the clone into constant-speed
        // segment clips, fades only on the first/last segment.
        let expected_duration = 1.0 + 2.0 * 2f64.ln();
        let mut value = export_spec_fx_base();
        let audio = &mut value["timeline"]["tracks"][1]["clips"][0];
        audio["inPoint"] = serde_json::json!(0.0);
        audio["outPoint"] = serde_json::json!(4.0);
        audio["duration"] = serde_json::json!(expected_duration);
        audio["speedKeyframes"] = serde_json::json!([
            {"id": "k1", "time": 0.0, "speed": 1.0, "easing": "linear"},
            {"id": "k2", "time": 2.0, "speed": 2.0, "easing": "linear"}
        ]);
        audio["fade"] = serde_json::json!({"fadeIn": 0.4, "fadeOut": 0.6});
        let project = export_spec_fx_parse(value);
        let (video, audio, _, _) =
            export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
                .expect("ramped audio clip extracts");
        assert_eq!(video.len(), 2);
        assert!(audio.len() >= 2, "audio segments: {}", audio.len());
        // Fades ride only the edge segments.
        assert!((audio[0].fade_in_sec - 0.4).abs() < 1e-9, "{}", audio[0].fade_in_sec);
        assert_eq!(audio[0].fade_out_sec, 0.0);
        assert_eq!(audio[1].fade_in_sec, 0.0);
        assert_eq!(audio[1].fade_out_sec, 0.0);
        let last = audio.last().expect("last audio segment");
        assert_eq!(last.fade_in_sec, 0.0);
        assert!((last.fade_out_sec - 0.6).abs() < 1e-9, "{}", last.fade_out_sec);
        // The segments tile the source span and the timeline
        // duration at their constant rates.
        assert_eq!(audio[0].source_in_sec, 0.0);
        assert_eq!(last.source_out_sec, 4.0);
        let total: f64 = audio.iter().map(|clip| clip.effective_duration_sec()).sum();
        assert!(
            (total - expected_duration).abs() <= 1e-3,
            "audio total {total} vs duration {expected_duration}"
        );
        for window in audio.windows(2) {
            for clip in window {
                assert!(clip.speed.is_finite() && clip.speed > 0.0, "{clip:?}");
            }
            let gap = window[1].timeline_start_sec
                - window[0].timeline_start_sec
                - window[0].effective_duration_sec();
            assert!(gap.abs() < 1e-6, "audio contiguity gap {gap}");
        }
    }

    // --- ranged extraction: export_specs_from_project_ranged (T1723) --

    #[test]
    fn export_specs_ranged_none_identical_to_existing_fn() {
        let project = export_spec_fx_parse(export_spec_fx_base());
        let existing =
            export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
                .expect("base fixture extracts");
        let ranged_none = export_specs_from_project_ranged(
            &project,
            &export_spec_fx_paths,
            1280,
            720,
            None,
        )
        .expect("base fixture extracts ranged with None");
        assert_eq!(ranged_none, existing);

        // Error identity: an interior gap and a bad output width fail
        // with exactly the existing fn's strings.
        let mut value = export_spec_fx_base();
        value["timeline"]["tracks"][0]["clips"][0]["startTime"] = serde_json::json!(3.0);
        let project = export_spec_fx_parse(value);
        let existing_err = export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
            .expect_err("gap must fail");
        let ranged_err = export_specs_from_project_ranged(
            &project,
            &export_spec_fx_paths,
            1280,
            720,
            None,
        )
        .expect_err("gap must fail ranged with None");
        assert_eq!(ranged_err, existing_err);

        let project = export_spec_fx_parse(export_spec_fx_base());
        let existing_err = export_specs_from_project(&project, &export_spec_fx_paths, 1281, 720)
            .expect_err("odd width must fail");
        let ranged_err = export_specs_from_project_ranged(
            &project,
            &export_spec_fx_paths,
            1281,
            720,
            None,
        )
        .expect_err("odd width must fail ranged with None");
        assert_eq!(ranged_err, existing_err);
    }

    #[test]
    fn export_specs_ranged_middle_slice_exact_specs_and_audio_rebase() {
        // clip-a [0, 2.5) in 0.5..3.0, clip-b [2.5, 4.0) in 1.0..2.5,
        // audio [0, 4.0) in 0.0..4.0. Range (1.0, 3.0) cuts clip-a's
        // head/tail of the range mid-clip and clip-b at the range end.
        let project = export_spec_fx_parse(export_spec_fx_base());
        let (video, audio, duration, _) = export_specs_from_project_ranged(
            &project,
            &export_spec_fx_paths,
            1280,
            720,
            Some((1.0, 3.0)),
        )
        .expect("middle slice extracts");
        assert_eq!(
            video,
            vec![
                ExportClipSpec {
                    source: PathBuf::from("media/m-a.mp4"),
                    in_sec: 1.5,
                    out_sec: 3.0,
                    timeline_start: 0.0,
                    width: 1280,
                    height: 720,
                    speed: 1.0,
                    fps: 30.0,
                    stabilization: None,
                    color_grading: None,
                    crop: None,
                    chroma_key: None,
                    role: ClipRole::Base,
                },
                ExportClipSpec {
                    source: PathBuf::from("media/m-b.mp4"),
                    in_sec: 1.0,
                    out_sec: 1.5,
                    timeline_start: 1.5,
                    width: 1280,
                    height: 720,
                    speed: 1.0,
                    fps: 30.0,
                    stabilization: None,
                    color_grading: None,
                    crop: None,
                    chroma_key: None,
                    role: ClipRole::Base,
                },
            ]
        );
        assert!(build_concat_export_args(&video, Path::new("joined.mp4")).is_ok());
        assert_eq!(duration, 2.0);
        // Audio trimmed to the same range and rebased to 0.
        assert_eq!(audio.len(), 1, "{audio:?}");
        assert_eq!(audio[0].source, PathBuf::from("media/m-au.mp4"));
        assert_eq!(audio[0].source_in_sec, 1.0);
        assert_eq!(audio[0].source_out_sec, 3.0);
        assert_eq!(audio[0].timeline_start_sec, 0.0);
        assert_eq!(audio[0].speed, 1.0);
        assert_eq!(audio[0].fade_in_sec, 0.0);
        assert_eq!(audio[0].fade_out_sec, 0.0);
        assert!((audio[0].gain - 0.2).abs() < 1e-6, "gain {}", audio[0].gain);
    }

    #[test]
    fn export_specs_ranged_edge_partials_outside_dropped_and_end_clamped() {
        let project = export_spec_fx_parse(export_spec_fx_base());

        // Range ending exactly at clip-b's start: clip-b only touches
        // the range and drops; clip-a keeps its tail partial.
        let (video, audio, duration, _) = export_specs_from_project_ranged(
            &project,
            &export_spec_fx_paths,
            1280,
            720,
            Some((2.0, 2.5)),
        )
        .expect("tail-of-clip-a slice extracts");
        assert_eq!(
            video,
            vec![ExportClipSpec {
                source: PathBuf::from("media/m-a.mp4"),
                in_sec: 2.5,
                out_sec: 3.0,
                timeline_start: 0.0,
                width: 1280,
                height: 720,
                speed: 1.0,
                fps: 30.0,
                stabilization: None,
                color_grading: None,
                crop: None,
                chroma_key: None,
                role: ClipRole::Base,
            }]
        );
        assert_eq!(duration, 0.5);
        assert_eq!(audio.len(), 1, "{audio:?}");
        assert_eq!(audio[0].source_in_sec, 2.0);
        assert_eq!(audio[0].source_out_sec, 2.5);
        assert_eq!(audio[0].timeline_start_sec, 0.0);

        // Range starting exactly at clip-b's start: clip-a ends at
        // the range start and drops; clip-b is kept whole, rebased.
        let (video, audio, duration, _) = export_specs_from_project_ranged(
            &project,
            &export_spec_fx_paths,
            1280,
            720,
            Some((2.5, 4.0)),
        )
        .expect("clip-b slice extracts");
        assert_eq!(
            video,
            vec![ExportClipSpec {
                source: PathBuf::from("media/m-b.mp4"),
                in_sec: 1.0,
                out_sec: 2.5,
                timeline_start: 0.0,
                width: 1280,
                height: 720,
                speed: 1.0,
                fps: 30.0,
                stabilization: None,
                color_grading: None,
                crop: None,
                chroma_key: None,
                role: ClipRole::Base,
            }]
        );
        assert_eq!(duration, 1.5);
        assert_eq!(audio.len(), 1, "{audio:?}");
        assert_eq!(audio[0].source_in_sec, 2.5);
        assert_eq!(audio[0].source_out_sec, 4.0);
        assert_eq!(audio[0].timeline_start_sec, 0.0);

        // Range end past the timeline end clamps to the sanitized
        // max clip end (4.0 here -- not the stored duration 6.0),
        // so the returned duration is 1.0, not 97.0.
        let (video, audio, duration, _) = export_specs_from_project_ranged(
            &project,
            &export_spec_fx_paths,
            1280,
            720,
            Some((3.0, 100.0)),
        )
        .expect("past-end range clamps to the timeline end");
        assert_eq!(
            video,
            vec![ExportClipSpec {
                source: PathBuf::from("media/m-b.mp4"),
                in_sec: 1.5,
                out_sec: 2.5,
                timeline_start: 0.0,
                width: 1280,
                height: 720,
                speed: 1.0,
                fps: 30.0,
                stabilization: None,
                color_grading: None,
                crop: None,
                chroma_key: None,
                role: ClipRole::Base,
            }]
        );
        assert_eq!(duration, 1.0);
        assert_eq!(audio.len(), 1, "{audio:?}");
        assert_eq!(audio[0].source_in_sec, 3.0);
        assert_eq!(audio[0].source_out_sec, 4.0);
        assert_eq!(audio[0].timeline_start_sec, 0.0);
    }

    #[test]
    fn export_specs_ranged_invalid_ranges_rejected() {
        let project = export_spec_fx_parse(export_spec_fx_base());
        for (start, end) in [
            (2.0, 2.0),
            (3.0, 1.0),
            (f64::NAN, 2.0),
            (1.0, f64::INFINITY),
            (-1.0, 2.0),
        ] {
            let err = export_specs_from_project_ranged(
                &project,
                &export_spec_fx_paths,
                1280,
                720,
                Some((start, end)),
            )
            .expect_err("invalid range must fail");
            assert!(err.starts_with("stage 'extract':"), "{err}");
            assert_eq!(err.matches("stage 'extract':").count(), 1, "{err}");
            assert!(err.contains("range"), "{err}");
        }

        // Start beyond the clamped timeline end (max clip end 4.0):
        // the clamped range is empty, so this is a range Err too.
        let err = export_specs_from_project_ranged(
            &project,
            &export_spec_fx_paths,
            1280,
            720,
            Some((5.0, 10.0)),
        )
        .expect_err("range past the timeline end must fail");
        assert!(err.contains("range") && err.contains("timeline end"), "{err}");
        assert_eq!(err.matches("stage 'extract':").count(), 1, "{err}");

        // A range lying wholly in a gap overlaps no video clip.
        let mut value = export_spec_fx_base();
        value["timeline"]["tracks"][0]["clips"][0]["startTime"] = serde_json::json!(3.0);
        let project = export_spec_fx_parse(value);
        let err = export_specs_from_project_ranged(
            &project,
            &export_spec_fx_paths,
            1280,
            720,
            Some((2.5, 3.0)),
        )
        .expect_err("range in a gap must fail");
        assert!(
            err.contains("range") && err.contains("no eligible video clips"),
            "{err}"
        );
        assert_eq!(err.matches("stage 'extract':").count(), 1, "{err}");
    }

    #[test]
    fn export_specs_ranged_overlap_between_kept_clips_still_rejected() {
        // T2591: gap-fill does not relax overlaps -- clip-b starts
        // at 2.0, inside clip-a's [0, 2.5) kept span.
        let mut value = export_spec_fx_base();
        value["timeline"]["tracks"][0]["clips"][0]["startTime"] = serde_json::json!(2.0);
        let project = export_spec_fx_parse(value);
        let err = export_specs_from_project_ranged(
            &project,
            &export_spec_fx_paths,
            1280,
            720,
            Some((0.0, 4.0)),
        )
        .expect_err("overlap between kept clips must fail");
        assert!(
            err.contains("overlap") && err.contains("clips[1]") && err.contains("clip-b"),
            "{err}"
        );
        assert_eq!(err.matches("stage 'extract':").count(), 1, "{err}");
    }

    #[test]
    fn export_specs_ranged_interior_gap_fills_black_rebased_golden_argv() {
        // Interior gap (clip-b starts at 3.0, not 2.5) inside the
        // range: a black segment fills [2.5, 3.0) in rebased
        // coordinates and the argv renders it in concat position.
        let mut value = export_spec_fx_base();
        value["timeline"]["tracks"][0]["clips"][0]["startTime"] = serde_json::json!(3.0);
        let project = export_spec_fx_parse(value);
        let (video, _audio, duration, joins) = export_specs_from_project_ranged(
            &project,
            &export_spec_fx_paths,
            1280,
            720,
            Some((0.0, 4.5)),
        )
        .expect("ranged interior gap must extract gap-filled");
        assert_eq!(video.len(), 3, "{video:?}");
        assert_eq!(
            video[1],
            black_gap_export_spec(0.5, 2.5, 1280, 720, 30.0),
            "rebased black segment fills the interior gap"
        );
        assert!(export_spec_is_black_gap(&video[1]));
        assert_eq!(video[2].timeline_start, 3.0);
        assert_eq!(duration, 4.5);
        assert_eq!(joins, vec![None, None]);
        let args = build_concat_export_args(&video, Path::new("joined.mp4"))
            .expect("ranged gap-filled specs must build");
        let a = str_args(&args);
        let expected: Vec<String> = [
            "-y",
            "-protocol_whitelist",
            "file",
            "-i",
            "media/m-a.mp4",
            "-protocol_whitelist",
            "file",
            "-i",
            "media/m-b.mp4",
            "-filter_complex",
            "[0:v]trim=start=0.5:end=3,setpts=PTS-STARTPTS,scale=1280:720:flags=lanczos[v0];color=c=black:s=1280x720:r=30:d=0.5[v1];[1:v]trim=start=1:end=2.5,setpts=PTS-STARTPTS,scale=1280:720:flags=lanczos[v2];[v0][v1][v2]concat=n=3:v=1:a=0[v]",
            "-map",
            "[v]",
            "-c:v",
            "libx264",
            "-crf",
            "18",
            "-preset",
            "medium",
            "-movflags",
            "+faststart",
            "joined.mp4",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(a, expected);
    }

    #[test]
    fn export_specs_ranged_starting_in_gap_fills_leading_black_from_range_start() {
        // Range (2.75, 4.5) starts inside the interior gap
        // [2.5, 3.0): leading black runs from the rebased range
        // start (0) to the first kept spec at rebased 0.25.
        let mut value = export_spec_fx_base();
        value["timeline"]["tracks"][0]["clips"][0]["startTime"] = serde_json::json!(3.0);
        let project = export_spec_fx_parse(value);
        let (video, _audio, duration, joins) = export_specs_from_project_ranged(
            &project,
            &export_spec_fx_paths,
            1280,
            720,
            Some((2.75, 4.5)),
        )
        .expect("range starting in a gap must extract gap-filled");
        assert_eq!(video.len(), 2, "{video:?}");
        assert_eq!(
            video[0],
            black_gap_export_spec(0.25, 0.0, 1280, 720, 30.0),
            "leading black segment starts at the rebased range start"
        );
        assert_eq!(video[1].source, PathBuf::from("media/m-b.mp4"));
        assert_eq!(video[1].in_sec, 1.0);
        assert_eq!(video[1].out_sec, 2.5);
        assert_eq!(video[1].timeline_start, 0.25);
        assert_eq!(duration, 1.75);
        assert_eq!(joins, vec![None]);
        let args = build_concat_export_args(&video, Path::new("joined.mp4")).expect("builds");
        let a = str_args(&args);
        let graph = &a[a.iter().position(|x| x == "-filter_complex").unwrap() + 1];
        assert!(
            graph.contains("color=c=black:s=1280x720:r=30:d=0.25[v0]"),
            "{graph}"
        );
        assert_eq!(a.iter().filter(|x| *x == "-i").count(), 1, "{}", a.join(" "));
    }

    #[test]
    fn export_specs_ranged_ending_in_gap_fills_trailing_black_to_clamped_range_end() {
        // Range (0, 2.75) ends inside the interior gap [2.5, 3.0):
        // trailing black fills from the last kept spec's end to
        // the clamped range end, so the joined video spans the
        // returned (clamped) duration.
        let mut value = export_spec_fx_base();
        value["timeline"]["tracks"][0]["clips"][0]["startTime"] = serde_json::json!(3.0);
        let project = export_spec_fx_parse(value);
        let (video, _audio, duration, joins) = export_specs_from_project_ranged(
            &project,
            &export_spec_fx_paths,
            1280,
            720,
            Some((0.0, 2.75)),
        )
        .expect("range ending in a gap must extract gap-filled");
        assert_eq!(video.len(), 2, "{video:?}");
        assert_eq!(
            video[1],
            black_gap_export_spec(0.25, 2.5, 1280, 720, 30.0),
            "trailing black segment ends at the clamped range end"
        );
        assert_eq!(duration, 2.75);
        assert_eq!(joins, vec![None]);
        let args = build_concat_export_args(&video, Path::new("joined.mp4")).expect("builds");
        let a = str_args(&args);
        let graph = &a[a.iter().position(|x| x == "-filter_complex").unwrap() + 1];
        assert!(
            graph.contains("color=c=black:s=1280x720:r=30:d=0.25[v1]"),
            "{graph}"
        );

        // The fill stops at the clamped end: a requested end past
        // the timeline end (max clip end 4.5 here) clamps down as
        // before -- no black padding beyond the last clip, and the
        // interior fill is the only sentinel.
        let (video, _audio, duration, _) = export_specs_from_project_ranged(
            &project,
            &export_spec_fx_paths,
            1280,
            720,
            Some((0.0, 100.0)),
        )
        .expect("past-end range clamps to the timeline end");
        assert_eq!(duration, 4.5);
        assert_eq!(video.len(), 3, "{video:?}");
        assert!(export_spec_is_black_gap(&video[1]), "{video:?}");
        assert!(!export_spec_is_black_gap(&video[2]), "{video:?}");
    }

    #[test]
    fn export_specs_ranged_gapless_specs_and_argv_unchanged() {
        // Gapless ranged regression (T2591 must not move argv): the
        // pre-slice golden specs for range (1.0, 3.0) on the base
        // fixture (see `export_specs_ranged_middle_slice_...`) are
        // returned unchanged, with no black segment.
        let project = export_spec_fx_parse(export_spec_fx_base());
        let (video, _audio, duration, joins) = export_specs_from_project_ranged(
            &project,
            &export_spec_fx_paths,
            1280,
            720,
            Some((1.0, 3.0)),
        )
        .expect("gapless ranged slice extracts");
        assert_eq!(
            video,
            vec![
                ExportClipSpec {
                    source: PathBuf::from("media/m-a.mp4"),
                    in_sec: 1.5,
                    out_sec: 3.0,
                    timeline_start: 0.0,
                    width: 1280,
                    height: 720,
                    speed: 1.0,
                    fps: 30.0,
                    stabilization: None,
                    color_grading: None,
                    crop: None,
                    chroma_key: None,
                    role: ClipRole::Base,
                },
                ExportClipSpec {
                    source: PathBuf::from("media/m-b.mp4"),
                    in_sec: 1.0,
                    out_sec: 1.5,
                    timeline_start: 1.5,
                    width: 1280,
                    height: 720,
                    speed: 1.0,
                    fps: 30.0,
                    stabilization: None,
                    color_grading: None,
                    crop: None,
                    chroma_key: None,
                    role: ClipRole::Base,
                },
            ]
        );
        assert!(!video.iter().any(export_spec_is_black_gap));
        assert_eq!(duration, 2.0);
        assert_eq!(joins, vec![None]);
        let args = build_concat_export_args(&video, Path::new("joined.mp4")).expect("builds");
        let a = str_args(&args);
        let graph = &a[a.iter().position(|x| x == "-filter_complex").unwrap() + 1];
        assert_eq!(
            graph,
            "[0:v]trim=start=1.5:end=3,setpts=PTS-STARTPTS,scale=1280:720:flags=lanczos[v0];[1:v]trim=start=1:end=1.5,setpts=PTS-STARTPTS,scale=1280:720:flags=lanczos[v1];[v0][v1]concat=n=2:v=1:a=0[v]"
        );
    }

    #[test]
    fn export_specs_ranged_two_visible_tracks_still_rejected() {
        // T2591 enables gap-fill on the ranged entry, but the
        // two-track overlay composition stays full-file only: a
        // ranged two-track project keeps the legacy reject.
        let mut value = export_spec_fx_base();
        value["timeline"]["tracks"].as_array_mut().expect("tracks").insert(
            0,
            export_spec_fx_track(
                "v2",
                "video",
                vec![export_spec_fx_clip("clip-c", "m-c", "v2", 0.0, 1.0, 0.0)],
            ),
        );
        let project = export_spec_fx_parse(value);
        let err = export_specs_from_project_ranged(
            &project,
            &export_spec_fx_paths,
            1280,
            720,
            Some((0.0, 4.0)),
        )
        .expect_err("ranged two-track project must still fail");
        assert!(
            err.contains("multi-track compositing not supported yet")
                && err.contains("2 visible"),
            "{err}"
        );
    }

    #[test]
    fn export_specs_ranged_gap_plus_xfade_rejected_named() {
        // Ranged xfade exists (window-inside rule), but a filled
        // gap still cannot share the export with a transition:
        // the pair shifted together by +1.0 leaves a leading gap
        // inside range (0, 5).
        let mut value = export_spec_fx_base();
        value["timeline"]["tracks"][0]["clips"][0]["startTime"] = serde_json::json!(3.5);
        value["timeline"]["tracks"][0]["clips"][1]["startTime"] = serde_json::json!(1.0);
        export_spec_fx_add_transitions(
            &mut value,
            vec![export_spec_fx_transition(
                "t-ab",
                "clip-a",
                "clip-b",
                "crossfade",
                1.0,
                serde_json::json!({}),
            )],
        );
        let project = export_spec_fx_parse(value);
        let err = export_specs_from_project_ranged(
            &project,
            &export_spec_fx_paths,
            1280,
            720,
            Some((0.0, 5.0)),
        )
        .expect_err("ranged gap-fill plus xfade transition must fail by name");
        assert!(
            err.starts_with("stage 'extract':")
                && err.contains("black gap-fill")
                && err.contains("xfade"),
            "{err}"
        );
    }

    #[test]
    fn export_specs_ranged_outside_clip_still_validated() {
        // The chosen track is validated whole before trimming: a
        // clip before the range whose speed-2 span is inconsistent
        // with its duration (fixture outPoint left at in+duration,
        // so ∫ds/rate = 1.25 != duration 2.5) still rejects the
        // ranged export (the range slices validated specs, it does
        // not exempt out-of-range clips from validation).
        let mut value = export_spec_fx_base();
        value["timeline"]["tracks"][0]["clips"][1]["speed"] = serde_json::json!(2.0);
        let project = export_spec_fx_parse(value);
        let err = export_specs_from_project_ranged(
            &project,
            &export_spec_fx_paths,
            1280,
            720,
            Some((2.5, 4.0)),
        )
        .expect_err("out-of-range speed clip must still fail");
        assert!(err.contains("clip-a") && err.contains("speed"), "{err}");
    }

    #[test]
    fn export_specs_ranged_audio_speed_and_fade_trim() {
        // Audio clip: timeline duration 2.0s (model duration) at
        // speed 2 from source 1.0, i.e. source span 1.0..5.0 over
        // timeline [0, 2), with 0.4s/0.6s timeline-domain fades.
        // Range (0.5, 1.5) trims 0.5s of timeline off each side:
        // source delta = timeline delta * speed = 1.0s in.
        let mut value = export_spec_fx_base();
        value["timeline"]["tracks"][1]["clips"][0]["duration"] = serde_json::json!(2.0);
        value["timeline"]["tracks"][1]["clips"][0]["inPoint"] = serde_json::json!(1.0);
        value["timeline"]["tracks"][1]["clips"][0]["outPoint"] = serde_json::json!(1.0);
        value["timeline"]["tracks"][1]["clips"][0]["speed"] = serde_json::json!(2.0);
        value["timeline"]["tracks"][1]["clips"][0]["fade"] =
            serde_json::json!({"fadeIn": 0.4, "fadeOut": 0.6});
        let project = export_spec_fx_parse(value);

        let (video, audio, duration, _) = export_specs_from_project_ranged(
            &project,
            &export_spec_fx_paths,
            1280,
            720,
            Some((0.5, 1.5)),
        )
        .expect("speed/fade audio slice extracts");
        assert_eq!(duration, 1.0);
        assert_eq!(
            video,
            vec![ExportClipSpec {
                source: PathBuf::from("media/m-a.mp4"),
                in_sec: 1.0,
                out_sec: 2.0,
                timeline_start: 0.0,
                width: 1280,
                height: 720,
                speed: 1.0,
                fps: 30.0,
                stabilization: None,
                color_grading: None,
                crop: None,
                chroma_key: None,
                role: ClipRole::Base,
            }]
        );
        assert_eq!(audio.len(), 1, "{audio:?}");
        assert_eq!(audio[0].source, PathBuf::from("media/m-au.mp4"));
        assert_eq!(audio[0].source_in_sec, 2.0);
        assert_eq!(audio[0].source_out_sec, 4.0);
        assert_eq!(audio[0].timeline_start_sec, 0.0);
        assert_eq!(audio[0].speed, 2.0);
        assert_eq!(audio[0].effective_duration_sec(), 1.0);
        // Fade-in [0, 0.4] is wholly trimmed away; fade-out
        // [1.4, 2.0] keeps its overlap with the retained window.
        assert_eq!(audio[0].fade_in_sec, 0.0);
        assert!(
            (audio[0].fade_out_sec - 0.1).abs() < 1e-9,
            "fade_out {}",
            audio[0].fade_out_sec
        );
        assert!((audio[0].gain - 0.2).abs() < 1e-6, "gain {}", audio[0].gain);
    }

    #[test]
    fn export_specs_ranged_audio_outside_range_dropped() {
        // Audio clip moved to timeline [3, 4): a range over [0, 2)
        // drops it entirely (empty audio is video-only, not an Err).
        let mut value = export_spec_fx_base();
        value["timeline"]["tracks"][1]["clips"][0]["startTime"] = serde_json::json!(3.0);
        value["timeline"]["tracks"][1]["clips"][0]["duration"] = serde_json::json!(1.0);
        value["timeline"]["tracks"][1]["clips"][0]["inPoint"] = serde_json::json!(0.0);
        value["timeline"]["tracks"][1]["clips"][0]["outPoint"] = serde_json::json!(1.0);
        let project = export_spec_fx_parse(value);

        let (video, audio, duration, _) = export_specs_from_project_ranged(
            &project,
            &export_spec_fx_paths,
            1280,
            720,
            Some((0.0, 2.0)),
        )
        .expect("video slice with dropped audio extracts");
        assert_eq!(duration, 2.0);
        assert_eq!(
            video,
            vec![ExportClipSpec {
                source: PathBuf::from("media/m-a.mp4"),
                in_sec: 0.5,
                out_sec: 2.5,
                timeline_start: 0.0,
                width: 1280,
                height: 720,
                speed: 1.0,
                fps: 30.0,
                stabilization: None,
                color_grading: None,
                crop: None,
                chroma_key: None,
                role: ClipRole::Base,
            }]
        );
        assert!(audio.is_empty(), "{audio:?}");
    }

    // --- temp lifecycle: TempExportDir (spec §5) -----------------------
    //
    // Every guard created here cleans up via Drop (also on unwind), so
    // the real temp dir gains no lasting pollution from these tests.
    // `finish` is exercised on the same-volume rename path; the
    // cross-device copy fallback is covered by its error paths below
    // (a second volume cannot be assumed in CI).

    #[test]
    fn temp_export_dir_create_unique_dirs_and_stage_paths() {
        let first = TempExportDir::create("job-42").expect("create first temp export dir");
        let second = TempExportDir::create("job-42").expect("create second temp export dir");
        assert_ne!(first.path(), second.path());
        assert!(first.path().is_dir());
        assert!(second.path().is_dir());
        let temp_root = std::env::temp_dir();
        assert_eq!(first.path().parent(), Some(temp_root.as_path()));
        let name = first
            .path()
            .file_name()
            .expect("temp dir name")
            .to_string_lossy();
        assert!(name.starts_with("openreel-export-job-42-"), "{name}");
        assert!(
            name.contains(&format!("-{}-", std::process::id())),
            "{name}"
        );

        assert_eq!(first.wav_path(), first.path().join("mixdown.wav"));
        assert_eq!(
            first.loudnorm_wav_path(),
            first.path().join("loudnorm.wav")
        );
        assert_eq!(first.video_path(), first.path().join("video.mp4"));
        assert_eq!(
            first.video_path_for_format(ExportFormat::Mkv),
            first.path().join("video.mkv")
        );
        assert_eq!(
            first.video_path_for_format(ExportFormat::Mp4),
            first.video_path()
        );
        assert_eq!(
            first.captions_ass_path(),
            first.path().join("captions.ass")
        );
        // Literal `final.partial` inside the temp dir (spec §3/§5),
        // independent of the eventual output path/extension.
        assert_eq!(
            first.partial_output_path(Path::new("delivered/movie.mkv")),
            first.path().join("final.partial")
        );
        assert_eq!(
            first.partial_output_path(Path::new("delivered/movie.mp4")),
            first.path().join("final.partial")
        );
    }

    #[test]
    fn temp_export_dir_sanitize_label_strips_separators_and_dotdot() {
        assert_eq!(sanitize_temp_label("job_42-x"), "job_42-x");
        assert_eq!(sanitize_temp_label(""), "job");
        assert_eq!(sanitize_temp_label(".."), "--");
        assert_eq!(sanitize_temp_label("../../etc/passwd"), "------etc-passwd");
        assert_eq!(sanitize_temp_label(r"a/b\c:d e"), "a-b-c-d-e");

        let dir = TempExportDir::create("../../evil label").expect("create sanitized dir");
        let temp_root = std::env::temp_dir();
        assert_eq!(dir.path().parent(), Some(temp_root.as_path()));
        assert!(dir.path().is_dir());
        let name = dir
            .path()
            .file_name()
            .expect("temp dir name")
            .to_string_lossy();
        assert!(name.starts_with("openreel-export-"), "{name}");
        assert!(!name.contains(".."), "{name}");
        assert!(!name.contains('/') && !name.contains('\\'), "{name}");
    }

    #[test]
    fn temp_export_dir_drop_removes_tree() {
        let dir = TempExportDir::create("drop-test").expect("create temp export dir");
        let root = dir.path().to_path_buf();
        std::fs::create_dir(root.join("nested")).expect("nested dir");
        std::fs::write(root.join("nested").join("scratch.wav"), b"scratch")
            .expect("scratch file");
        assert!(root.is_dir());
        drop(dir);
        assert!(!root.exists());
    }

    #[test]
    fn temp_export_dir_finish_moves_partial_over_existing_output() {
        let dir = TempExportDir::create("finish-test").expect("create temp export dir");
        let output = dir.path().join("delivered.mp4");
        std::fs::write(&output, b"previous-good-export").expect("pre-existing output");
        let partial = dir.partial_output_path(&output);
        std::fs::write(&partial, b"finished-bytes").expect("partial file");

        TempExportDir::finish(&partial, &output).expect("finish must promote the partial");

        assert!(!partial.exists());
        assert_eq!(
            std::fs::read(&output).expect("read delivered output"),
            b"finished-bytes".to_vec()
        );
        // `finish` promotes the file; it does not consume the guard dir.
        assert!(dir.path().is_dir());
    }

    #[test]
    fn temp_export_dir_finish_errors_are_stage_finish_named() {
        let dir = TempExportDir::create("finish-err-test").expect("create temp export dir");
        let output = dir.path().join("delivered.mp4");

        // Missing partial: rename fails, copy fallback fails, and no
        // output file is created.
        let missing_partial = dir.partial_output_path(&output);
        let err = TempExportDir::finish(&missing_partial, &output)
            .expect_err("missing partial must fail");
        assert!(err.starts_with("stage 'finish': rename"), "{err}");
        assert!(err.contains("copy fallback failed"), "{err}");
        assert!(
            err.contains(&missing_partial.display().to_string()),
            "{err}"
        );
        assert!(!output.exists());

        // A pre-existing output is never deleted/touched by a failed
        // finish (the copy fallback only removes a truncated file it
        // created itself when the destination did not exist before).
        std::fs::write(&output, b"previous-good-export").expect("pre-existing output");
        let err = TempExportDir::finish(&missing_partial, &output)
            .expect_err("missing partial must fail again");
        assert!(err.contains("copy fallback failed"), "{err}");
        assert_eq!(
            std::fs::read(&output).expect("pre-existing output intact"),
            b"previous-good-export".to_vec()
        );

        // Unreachable output (parent missing): both errors named, and
        // the partial source survives intact for a retry / Drop cleanup.
        let partial = dir.partial_output_path(&output);
        std::fs::write(&partial, b"retryable").expect("partial file");
        let unreachable = dir.path().join("missing-dir").join("delivered.mp4");
        let err = TempExportDir::finish(&partial, &unreachable)
            .expect_err("unreachable output must fail");
        assert!(err.starts_with("stage 'finish': rename"), "{err}");
        assert!(err.contains("copy fallback failed"), "{err}");
        assert_eq!(
            std::fs::read(&partial).expect("partial intact after failed finish"),
            b"retryable".to_vec()
        );

        // Empty paths are rejected before any IO.
        let err = TempExportDir::finish(Path::new(""), &output)
            .expect_err("empty partial must fail");
        assert!(
            err.contains("stage 'finish':") && err.contains("partial path must not be empty"),
            "{err}"
        );
        let err = TempExportDir::finish(&partial, Path::new(""))
            .expect_err("empty output must fail");
        assert!(
            err.contains("stage 'finish':") && err.contains("output path must not be empty"),
            "{err}"
        );
    }

    // --- native orchestration: run_native_export_stages ---------------
    // (EXPORT-RUNNER-INTEGRATION-SPEC §3/§5/§8 + LOUDNORM §2.3) ---------
    //
    // Error-path only, like the sibling stage tests above: no real
    // ffmpeg is guaranteed in CI native tests, so every case fails
    // deterministically at (or before) the first stage that needs the
    // binary, pinning the stage order, the exactly-once
    // `stage '…':` prefixes, and the skip rules. The happy path
    // (real mixdown -> loudness -> concat -> mux -> finish) needs a
    // real ffmpeg; in particular a loudness-stage failure cannot be
    // reached end-to-end without a successful mixdown first (here a
    // missing binary already fails at `'mixdown'`), so the loudness
    // propagation itself is a bare `?` onto the already-prefixed
    // stage error covered by its own tests above.

    /// A path under the temp dir that does not exist, unique per
    /// process so parallel test runs cannot collide with a real file.
    fn native_stages_missing_ffmpeg_path() -> PathBuf {
        std::env::temp_dir().join(format!(
            "openreel-t1500-missing-ffmpeg-{}",
            std::process::id()
        ))
    }

    fn native_stages_valid_mixdown_clip() -> crate::audio_mixdown::MixdownClip {
        crate::audio_mixdown::MixdownClip::new(PathBuf::from("a.wav"), 0.0, 2.0, 0.0)
    }

    #[test]
    fn run_native_export_stages_missing_ffmpeg_empty_mixdown_is_video_stage() {
        // Empty mixdown skips stage 'mixdown' (and 'loudness'), so a
        // missing binary first surfaces at the concat stage, whose
        // exists-check runs before anything spawns.
        let ffmpeg = native_stages_missing_ffmpeg_path();
        let _ = std::fs::remove_file(&ffmpeg);
        let temp = TempExportDir::create("native-stages-video").expect("temp dir");
        let specs = [concat_clip("a.mp4", 0.0, 2.0, 0.0, 1920, 1080)];
        let err = run_native_export_stages(
            &ffmpeg,
            &specs,
            &[],
            &settings(),
            &temp.path().join("delivered.mp4"),
            &temp,
            &NativeExportStages::default(),
        )
        .expect_err("missing ffmpeg must be rejected at the video stage");
        assert_eq!(
            err,
            format!("stage 'video': ffmpeg not found: {}", ffmpeg.display())
        );
        assert!(!temp.wav_path().exists(), "mixdown stage must be skipped");
        assert!(
            !temp.video_path_for_format(ExportFormat::Mp4).exists(),
            "no video intermediate may be produced"
        );
        assert!(!NativeExportStages::default().loudness_two_pass);
        assert!(NativeExportStages::default().burn_in_ass.is_none());
    }

    #[test]
    fn run_native_export_stages_stabilized_spec_fails_at_stabilize_stage() {
        // A stabilized spec runs stage 'stabilize' FIRST (before
        // mixdown/video): against a missing ffmpeg the probe gate
        // fails it named, and no mixdown/video intermediate is
        // produced. The unstabilized twin above still fails at
        // stage 'video', pinning that 'stabilize' spawns nothing
        // when no spec requests it.
        let ffmpeg = native_stages_missing_ffmpeg_path();
        let _ = std::fs::remove_file(&ffmpeg);
        let temp = TempExportDir::create("native-stages-stabilize").expect("temp dir");
        let mut spec = concat_clip("a.mp4", 0.0, 2.0, 0.0, 1920, 1080);
        spec.stabilization = Some(VidstabSettings::new(0.5));
        let specs = [spec];
        let err = run_native_export_stages(
            &ffmpeg,
            &specs,
            &[],
            &settings(),
            &temp.path().join("delivered.mp4"),
            &temp,
            &NativeExportStages::default(),
        )
        .expect_err("stabilized spec must fail at the stabilize stage");
        assert_eq!(
            err,
            "stage 'stabilize': stabilization unavailable (ffmpeg has no \
             'vidstabdetect'/'vidstabtransform' filter)"
        );
        assert!(!temp.wav_path().exists(), "mixdown stage must be skipped");
        assert!(
            !temp.video_path_for_format(ExportFormat::Mp4).exists(),
            "no video intermediate may be produced"
        );
        assert!(!temp.stabilized_clip_path(0).exists());
    }

    #[test]
    fn run_native_export_stages_empty_specs_missing_ffmpeg_is_not_found_first() {
        // `run_concat_stage` exists-checks BEFORE its builder, so with
        // a missing binary the not-found error wins over the
        // empty-specs builder error (both are stage 'video'-named).
        let ffmpeg = native_stages_missing_ffmpeg_path();
        let _ = std::fs::remove_file(&ffmpeg);
        let temp = TempExportDir::create("native-stages-empty-missing").expect("temp dir");
        let err = run_native_export_stages(
            &ffmpeg,
            &[],
            &[],
            &settings(),
            &temp.path().join("delivered.mp4"),
            &temp,
            &NativeExportStages::default(),
        )
        .expect_err("missing ffmpeg must be rejected before the builder runs");
        assert_eq!(
            err,
            format!("stage 'video': ffmpeg not found: {}", ffmpeg.display())
        );
        assert!(!err.contains("clips must not be empty"), "{err}");

        // With an existing (but unspawnable) ffmpeg path the
        // exists-check passes and the concat builder's empty-specs
        // error surfaces instead, wrapped, before any spawn.
        let err = run_native_export_stages(
            Path::new("."),
            &[],
            &[],
            &settings(),
            &temp.path().join("delivered.mp4"),
            &temp,
            &NativeExportStages::default(),
        )
        .expect_err("empty specs must be rejected by the concat builder");
        assert!(err.contains("stage 'video'"), "{err}");
        assert!(err.contains("clips must not be empty"), "{err}");
        assert!(!err.contains("ffmpeg not found"), "{err}");
        assert!(!err.contains("failed to spawn"), "{err}");
    }

    #[test]
    fn run_native_export_stages_loudness_skipped_when_no_mixdown_wav() {
        // `loudness_two_pass: true` with an empty mixdown: there is
        // no WAV to measure, so the loudness stage never runs and
        // the missing binary still surfaces at stage 'video'.
        let ffmpeg = native_stages_missing_ffmpeg_path();
        let _ = std::fs::remove_file(&ffmpeg);
        let temp = TempExportDir::create("native-stages-loud-skip").expect("temp dir");
        let specs = [concat_clip("a.mp4", 0.0, 2.0, 0.0, 1920, 1080)];
        let err = run_native_export_stages(
            &ffmpeg,
            &specs,
            &[],
            &settings(),
            &temp.path().join("delivered.mp4"),
            &temp,
            &NativeExportStages {
                loudness_two_pass: true,
                ..NativeExportStages::default()
            },
        )
        .expect_err("missing ffmpeg must be rejected at the video stage");
        assert_eq!(
            err,
            format!("stage 'video': ffmpeg not found: {}", ffmpeg.display())
        );
        assert!(!err.contains("loudness"), "{err}");
        assert!(!temp.wav_path().exists(), "no mixdown WAV may be produced");
        assert!(
            !temp.loudnorm_wav_path().exists(),
            "loudness stage must be skipped"
        );
    }

    #[test]
    fn run_native_export_stages_empty_output_fails_before_any_stage() {
        // Up-front pre-validation (spec §8): even with a non-empty
        // mixdown and a missing ffmpeg (which would otherwise fail
        // at stage 'mixdown' first), an empty output is rejected as
        // stage 'finish' before any stage runs or spawns.
        let ffmpeg = native_stages_missing_ffmpeg_path();
        let _ = std::fs::remove_file(&ffmpeg);
        let temp = TempExportDir::create("native-stages-empty-out").expect("temp dir");
        let specs = [concat_clip("a.mp4", 0.0, 2.0, 0.0, 1920, 1080)];
        let mixdown = [native_stages_valid_mixdown_clip()];
        let err = run_native_export_stages(
            &ffmpeg,
            &specs,
            &mixdown,
            &settings(),
            Path::new(""),
            &temp,
            &NativeExportStages::default(),
        )
        .expect_err("empty output must be rejected before any stage runs");
        assert_eq!(err, "stage 'finish': output path must not be empty");
        assert!(!temp.wav_path().exists(), "mixdown stage must not run");
        assert!(
            !temp.video_path_for_format(ExportFormat::Mp4).exists(),
            "video stage must not run"
        );
    }

    #[test]
    fn run_native_export_stages_mixdown_err_is_stage_prefixed_exactly_once() {
        // The mixdown runner's errors arrive unprefixed upstream;
        // the orchestrator wraps them with `stage 'mixdown': `
        // exactly once (spec §8).
        let ffmpeg = native_stages_missing_ffmpeg_path();
        let _ = std::fs::remove_file(&ffmpeg);
        let temp = TempExportDir::create("native-stages-mixdown-err").expect("temp dir");
        let specs = [concat_clip("a.mp4", 0.0, 2.0, 0.0, 1920, 1080)];
        let mixdown = [native_stages_valid_mixdown_clip()];
        let err = run_native_export_stages(
            &ffmpeg,
            &specs,
            &mixdown,
            &settings(),
            &temp.path().join("delivered.mp4"),
            &temp,
            &NativeExportStages::default(),
        )
        .expect_err("missing ffmpeg must be rejected at the mixdown stage");
        assert_eq!(
            err,
            format!("stage 'mixdown': ffmpeg not found: {}", ffmpeg.display())
        );
        assert_eq!(err.matches("stage 'mixdown':").count(), 1, "{err}");
        assert!(
            !temp.video_path_for_format(ExportFormat::Mp4).exists(),
            "video stage must not run after a mixdown failure"
        );

        // Builder errors are wrapped the same way: an out-of-range
        // pan is rejected by the mixdown builder (before its own
        // exists-check) and surfaces under the one stage prefix.
        let mut bad = native_stages_valid_mixdown_clip();
        bad.pan = 2.0;
        let err = run_native_export_stages(
            &ffmpeg,
            &specs,
            &[bad],
            &settings(),
            &temp.path().join("delivered.mp4"),
            &temp,
            &NativeExportStages::default(),
        )
        .expect_err("invalid mixdown clip must be rejected by the builder");
        assert!(err.starts_with("stage 'mixdown':"), "{err}");
        assert!(err.contains("pan must be within -1.0..=1.0"), "{err}");
        assert_eq!(err.matches("stage 'mixdown':").count(), 1, "{err}");
    }

    #[test]
    fn run_native_export_stages_burn_in_threads_to_video_stage() {
        // `stages.burn_in_ass` reaches the concat builder: with an
        // existing-but-unspawnable ffmpeg (".") and an apostrophe
        // sidecar path, the escaper's Err surfaces under the single
        // stage 'video' prefix before any spawn -- proving the
        // threading without a real ffmpeg. (This stages-level fn
        // does not probe; the wrapper gate below owns that.) The
        // mixdown is empty, so stage 'video' is the first to run.
        let temp = TempExportDir::create("native-stages-burnin").expect("temp dir");
        let specs = [concat_clip("a.mp4", 0.0, 2.0, 0.0, 1920, 1080)];
        let stages = NativeExportStages {
            burn_in_ass: Some(PathBuf::from("/tmp/cap'test/captions.ass")),
            ..NativeExportStages::default()
        };
        let err = run_native_export_stages(
            Path::new("."),
            &specs,
            &[],
            &settings(),
            &temp.path().join("delivered.mp4"),
            &temp,
            &stages,
        )
        .expect_err("apostrophe burn-in path must be rejected at the video stage");
        assert!(err.starts_with("stage 'video': caption burn-in path"), "{err}");
        assert!(err.contains("single quote"), "{err}");
        assert_eq!(err.matches("stage 'video':").count(), 1, "{err}");
        assert!(!err.contains("failed to spawn"), "{err}");
        assert!(
            !temp.video_path_for_format(ExportFormat::Mp4).exists(),
            "no video intermediate may be produced"
        );

        // With a missing binary the concat runner's exists-check
        // still wins (stage 'video' not-found), exactly as without
        // burn-in.
        let ffmpeg = native_stages_missing_ffmpeg_path();
        let _ = std::fs::remove_file(&ffmpeg);
        let err = run_native_export_stages(
            &ffmpeg,
            &specs,
            &[],
            &settings(),
            &temp.path().join("delivered.mp4"),
            &temp,
            &stages,
        )
        .expect_err("missing ffmpeg must be rejected at the video stage");
        assert_eq!(
            err,
            format!("stage 'video': ffmpeg not found: {}", ffmpeg.display())
        );
    }

    // --- native export entry point: run_native_export ------------------
    // (EXPORT-RUNNER-INTEGRATION-SPEC §3/§5/§8 + LOUDNORM §2.3) ---------
    //
    // Error-path only, like the stage tests above: no real ffmpeg is
    // guaranteed in CI, so there is deliberately no success-path test.
    // The valid fixture is the extractor suites' two-clip project
    // (`export_spec_fx_base`: two contiguous video cuts plus an audio
    // track clip, so the extracted mixdown is non-empty and stage
    // 'mixdown' is the first stage that needs the binary). The temp
    // dir this fn creates internally cannot be observed from here, so
    // its cleanup is pinned by construction (the guard is held across
    // the delegated `?`); these tests pin the stage prefixes and the
    // extract-before-spawn ordering instead.

    #[test]
    fn run_native_export_missing_ffmpeg_valid_project_is_mixdown_stage() {
        let ffmpeg = native_stages_missing_ffmpeg_path();
        let _ = std::fs::remove_file(&ffmpeg);
        let project = export_spec_fx_parse(export_spec_fx_base());
        let mut settings = settings();
        settings.width = 1280;
        settings.height = 720;
        let output = std::env::temp_dir().join(format!(
            "openreel-t1523-out-{}-mixdown.mp4",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&output);

        let err = run_native_export(
            &ffmpeg,
            &project,
            &export_spec_fx_paths,
            &settings,
            &output,
            false,
        )
        .expect_err("missing ffmpeg must be rejected at the first stage needing it");
        assert_eq!(
            err,
            format!("stage 'mixdown': ffmpeg not found: {}", ffmpeg.display())
        );
        assert_eq!(err.matches("stage 'mixdown':").count(), 1, "{err}");
        assert!(!output.exists(), "a failed export must not create output");
    }

    #[test]
    fn run_native_export_empty_project_is_extract_stage_before_spawn() {
        // Even with a missing ffmpeg (which would otherwise fail at
        // stage 'mixdown'), extraction runs first and its named error
        // wins: no temp dir is created and nothing spawns.
        let ffmpeg = native_stages_missing_ffmpeg_path();
        let _ = std::fs::remove_file(&ffmpeg);
        let mut value = export_spec_fx_base();
        value["timeline"]["tracks"] = serde_json::json!([]);
        let project = export_spec_fx_parse(value);
        let output = std::env::temp_dir().join(format!(
            "openreel-t1523-out-{}-empty.mp4",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&output);

        let err = run_native_export(
            &ffmpeg,
            &project,
            &export_spec_fx_paths,
            &settings(),
            &output,
            false,
        )
        .expect_err("a project with no tracks must fail at extraction");
        assert!(err.starts_with("stage 'extract':"), "{err}");
        assert!(err.contains("no eligible video clips"), "{err}");
        assert_eq!(err.matches("stage 'extract':").count(), 1, "{err}");
        assert!(!err.contains("ffmpeg not found"), "{err}");
        assert!(!err.contains("stage 'mixdown':"), "{err}");
        assert!(!output.exists(), "a failed export must not create output");
    }

    #[test]
    fn run_native_export_empty_output_is_finish_stage_before_spawn() {
        // Extraction succeeds and the temp dir is created (and dropped
        // on return), but the delegated orchestrator pre-validates the
        // destination as stage 'finish' before the mixdown stage runs
        // -- so with a missing ffmpeg the empty-output error, not
        // 'mixdown', is what surfaces (spec §8).
        let ffmpeg = native_stages_missing_ffmpeg_path();
        let _ = std::fs::remove_file(&ffmpeg);
        let project = export_spec_fx_parse(export_spec_fx_base());

        let err = run_native_export(
            &ffmpeg,
            &project,
            &export_spec_fx_paths,
            &settings(),
            Path::new(""),
            false,
        )
        .expect_err("empty output must be rejected before any stage runs");
        assert_eq!(err, "stage 'finish': output path must not be empty");
        assert_eq!(err.matches("stage 'finish':").count(), 1, "{err}");
    }

    #[test]
    fn run_native_export_with_options_burnin_probe_failure_is_extract_unavailable() {
        // Probe-gate (EXPORT-RUNNER-INTEGRATION-SPEC §10.4 + §8):
        // burn-in requested but the `-filters` probe cannot succeed
        // -- "." exists so the probe's exists-check passes, then
        // spawning it fails -- so the wrapper rejects with the
        // spec's exact stage-'extract' wording before the concat
        // stage (or any stage) spawns, and no output is created.
        let project = export_spec_fx_parse(export_spec_fx_base());
        let mut settings = settings();
        settings.width = 1280;
        settings.height = 720;
        let output = std::env::temp_dir().join(format!(
            "openreel-t1603-out-{}-probe.mp4",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&output);

        let err = run_native_export_with_options(
            Path::new("."),
            &project,
            &export_spec_fx_paths,
            &settings,
            &output,
            Some(Path::new("/tmp/captions.ass")),
            false,
        )
        .expect_err("a failed burn-in probe must reject the export");
        assert_eq!(
            err,
            "stage 'extract': caption burn-in unavailable (ffmpeg has no 'subtitles' filter)"
        );
        assert_eq!(err.matches("stage 'extract':").count(), 1, "{err}");
        assert!(!output.exists(), "a probe-gated export must not create output");

        // A missing binary fails the probe the same way (the probe
        // error is deliberately not surfaced -- the spec wording is
        // exact): same unavailable Err, not 'ffmpeg not found'.
        let ffmpeg = native_stages_missing_ffmpeg_path();
        let _ = std::fs::remove_file(&ffmpeg);
        let err = run_native_export_with_options(
            &ffmpeg,
            &project,
            &export_spec_fx_paths,
            &settings,
            &output,
            Some(Path::new("/tmp/captions.ass")),
            false,
        )
        .expect_err("a missing ffmpeg must fail the burn-in probe");
        assert_eq!(
            err,
            "stage 'extract': caption burn-in unavailable (ffmpeg has no 'subtitles' filter)"
        );
        assert!(!output.exists(), "a probe-gated export must not create output");

        // Extraction still runs before the probe spawn (§8 pure-
        // validation-first): an ineligible project reports its
        // extractor error, not the burn-in gate.
        let mut value = export_spec_fx_base();
        value["timeline"]["tracks"] = serde_json::json!([]);
        let empty_project = export_spec_fx_parse(value);
        let err = run_native_export_with_options(
            Path::new("."),
            &empty_project,
            &export_spec_fx_paths,
            &settings,
            &output,
            Some(Path::new("/tmp/captions.ass")),
            false,
        )
        .expect_err("an ineligible project must fail at extraction");
        assert!(err.starts_with("stage 'extract':"), "{err}");
        assert!(err.contains("no eligible video clips"), "{err}");
        assert!(!err.contains("unavailable"), "{err}");
    }

    #[test]
    fn run_native_export_with_options_no_burnin_never_probes() {
        // `None` -- including via the delegating `run_native_export`
        // -- spawns no probe: a missing ffmpeg surfaces at the
        // first stage needing it ('mixdown' for this fixture),
        // identically through both entry points, never as the
        // burn-in-unavailable gate.
        let ffmpeg = native_stages_missing_ffmpeg_path();
        let _ = std::fs::remove_file(&ffmpeg);
        let project = export_spec_fx_parse(export_spec_fx_base());
        let mut settings = settings();
        settings.width = 1280;
        settings.height = 720;
        let output = std::env::temp_dir().join(format!(
            "openreel-t1603-out-{}-noprobe.mp4",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&output);

        let via_options = run_native_export_with_options(
            &ffmpeg,
            &project,
            &export_spec_fx_paths,
            &settings,
            &output,
            None,
            false,
        )
        .expect_err("missing ffmpeg must be rejected at the mixdown stage");
        assert_eq!(
            via_options,
            format!("stage 'mixdown': ffmpeg not found: {}", ffmpeg.display())
        );
        let via_plain = run_native_export(
            &ffmpeg,
            &project,
            &export_spec_fx_paths,
            &settings,
            &output,
            false,
        )
        .expect_err("missing ffmpeg must be rejected at the mixdown stage");
        assert_eq!(via_options, via_plain);
        assert!(!via_options.contains("unavailable"), "{via_options}");
        assert!(!output.exists(), "a failed export must not create output");
    }

    // --- nested sequence expansion (T2610) ---------------------------

    fn export_spec_fx_nest_clip(
        id: &str,
        seq_id: &str,
        track_id: &str,
        start: f64,
        duration: f64,
        in_point: f64,
    ) -> serde_json::Value {
        let mut clip = export_spec_fx_clip(
            id,
            &format!("compound:{seq_id}"),
            track_id,
            start,
            duration,
            in_point,
        );
        clip["metadata"] = serde_json::json!({
            "compoundClipId": seq_id,
            "compoundClipName": "Inner",
            "compoundClipColor": "#8b5cf6"
        });
        clip
    }

    fn export_spec_fx_sequence_json(
        id: &str,
        tracks: Vec<serde_json::Value>,
    ) -> serde_json::Value {
        serde_json::json!({
            "id": id,
            "name": id,
            "settings": {"width": 1920, "height": 1080, "frameRate": 30.0,
                         "sampleRate": 48000, "channels": 2},
            "timeline": {"tracks": tracks, "duration": 4.0},
            "createdAt": 0,
            "modifiedAt": 0
        })
    }

    /// `seq-inner`: `iv1` carries in-a `[0, 2)` (source 0..2) and
    /// in-b `[2, 4)` (source 1..3); `ia1` carries in-au `[0, 4)`.
    fn export_spec_fx_inner_sequence() -> serde_json::Value {
        export_spec_fx_sequence_json(
            "seq-inner",
            vec![
                export_spec_fx_track(
                    "iv1",
                    "video",
                    vec![
                        export_spec_fx_clip("in-a", "m-in-a", "iv1", 0.0, 2.0, 0.0),
                        export_spec_fx_clip("in-b", "m-in-b", "iv1", 2.0, 2.0, 1.0),
                    ],
                ),
                export_spec_fx_track(
                    "ia1",
                    "audio",
                    vec![export_spec_fx_clip("in-au", "m-in-au", "ia1", 0.0, 4.0, 0.0)],
                ),
            ],
        )
    }

    /// Outer project: the given clips on `v1`, one outer audio clip
    /// `[0, 6)` on `a1` (master rack 0.5), and the given stored
    /// sequences (the key is omitted entirely when empty).
    fn export_spec_fx_nested_project(
        outer_video_clips: Vec<serde_json::Value>,
        sequences: Vec<serde_json::Value>,
    ) -> model::Project {
        let video_track = export_spec_fx_track("v1", "video", outer_video_clips);
        let audio_track = export_spec_fx_track(
            "a1",
            "audio",
            vec![export_spec_fx_clip("out-au", "m-out-au", "a1", 0.0, 6.0, 0.0)],
        );
        let mut value = serde_json::json!({
            "id": "p-nest",
            "name": "Nest Project",
            "createdAt": 0,
            "modifiedAt": 0,
            "settings": {"width": 1920, "height": 1080, "frameRate": 30.0,
                         "sampleRate": 48000, "channels": 2},
            "mediaLibrary": {"items": []},
            "timeline": {
                "tracks": [video_track, audio_track],
                "duration": 6.0,
                "masterAudioRack": {"effects": [], "volume": 0.5, "pan": 0.0}
            }
        });
        if !sequences.is_empty() {
            value["sequences"] = serde_json::json!(sequences);
        }
        export_spec_fx_parse(value)
    }

    /// Outer timeline: pre `[0, 2)`, then a nest of `seq-inner`
    /// `[2, 6)` (window 0..4 at speed 1).
    fn export_spec_fx_simple_nested_project() -> model::Project {
        export_spec_fx_nested_project(
            vec![
                export_spec_fx_clip("pre", "m-pre", "v1", 0.0, 2.0, 0.0),
                export_spec_fx_nest_clip("nest", "seq-inner", "v1", 2.0, 4.0, 0.0),
            ],
            vec![export_spec_fx_inner_sequence()],
        )
    }

    #[test]
    fn export_specs_nested_simple_expands_specs_offset_and_audio() {
        let project = export_spec_fx_simple_nested_project();
        let (video, audio, _, _) =
            export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
                .expect("simple nest extracts");
        assert_eq!(video.len(), 3, "{video:?}");
        assert_eq!(video[0].source, PathBuf::from("media/m-pre.mp4"));
        assert_eq!(
            video[1],
            ExportClipSpec {
                source: PathBuf::from("media/m-in-a.mp4"),
                in_sec: 0.0,
                out_sec: 2.0,
                timeline_start: 2.0,
                width: 1280,
                height: 720,
                speed: 1.0,
                fps: 30.0,
                stabilization: None,
                color_grading: None,
                crop: None,
                chroma_key: None,
                role: ClipRole::Base,
            }
        );
        assert_eq!(video[2].source, PathBuf::from("media/m-in-b.mp4"));
        assert_eq!(video[2].in_sec, 1.0);
        assert_eq!(video[2].out_sec, 3.0);
        assert_eq!(video[2].timeline_start, 4.0);
        assert!(build_concat_export_args(&video, Path::new("joined.mp4")).is_ok());
        // The nested timeline's audio track rides the recursion's
        // delegated mixdown, offset by the nest placement (gain 1:
        // the nested timeline carries no master/track rack).
        let nested_audio = audio
            .iter()
            .find(|clip| clip.source == PathBuf::from("media/m-in-au.mp4"))
            .expect("nested audio clip appended");
        assert_eq!(nested_audio.timeline_start_sec, 2.0);
        assert_eq!(nested_audio.source_in_sec, 0.0);
        assert_eq!(nested_audio.source_out_sec, 4.0);
        assert_eq!(nested_audio.speed, 1.0);
        assert!((nested_audio.gain - 1.0).abs() < 1e-6, "gain {}", nested_audio.gain);
    }

    #[test]
    fn export_specs_nested_gap_fill_inside_nest() {
        // Inner gap [2, 3) between in-a and in-b.
        let inner = export_spec_fx_sequence_json(
            "seq-inner",
            vec![export_spec_fx_track(
                "iv1",
                "video",
                vec![
                    export_spec_fx_clip("in-a", "m-in-a", "iv1", 0.0, 2.0, 0.0),
                    export_spec_fx_clip("in-b", "m-in-b", "iv1", 3.0, 1.0, 0.0),
                ],
            )],
        );
        let project = export_spec_fx_nested_project(
            vec![
                export_spec_fx_clip("pre", "m-pre", "v1", 0.0, 2.0, 0.0),
                export_spec_fx_nest_clip("nest", "seq-inner", "v1", 2.0, 4.0, 0.0),
            ],
            vec![inner],
        );
        // The base entry rejects the inner gap, named through the nest.
        let err = export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
            .expect_err("base entry must reject a gap inside the nest");
        assert!(
            err.contains("nested sequence seq-inner") && err.contains("gap"),
            "{err}"
        );
        // The gap-filled entry black-fills it inside the nest.
        let (video, _, _, _) =
            export_specs_from_project_gapfilled(&project, &export_spec_fx_paths, 1280, 720)
                .expect("gap-filled nest extracts");
        assert_eq!(video.len(), 4, "{video:?}");
        assert_eq!(video[1].timeline_start, 2.0);
        assert_eq!(
            video[2],
            black_gap_export_spec(1.0, 4.0, 1280, 720, 30.0),
            "black segment fills the inner gap at its outer placement"
        );
        assert_eq!(video[3].source, PathBuf::from("media/m-in-b.mp4"));
        assert_eq!(video[3].timeline_start, 5.0);
        assert_eq!(video[3].in_sec, 0.0);
        assert_eq!(video[3].out_sec, 1.0);
        assert!(build_concat_export_args(&video, Path::new("joined.mp4")).is_ok());
    }

    #[test]
    fn export_specs_nested_cycle_rejected() {
        // seq-a nests seq-b, seq-b nests seq-a: outer -> a -> b -> a.
        let seq_a = export_spec_fx_sequence_json(
            "seq-a",
            vec![export_spec_fx_track(
                "va",
                "video",
                vec![export_spec_fx_nest_clip("nest-b", "seq-b", "va", 0.0, 2.0, 0.0)],
            )],
        );
        let seq_b = export_spec_fx_sequence_json(
            "seq-b",
            vec![export_spec_fx_track(
                "vb",
                "video",
                vec![export_spec_fx_nest_clip("nest-a", "seq-a", "vb", 0.0, 2.0, 0.0)],
            )],
        );
        let project = export_spec_fx_nested_project(
            vec![export_spec_fx_nest_clip("nest-outer", "seq-a", "v1", 0.0, 2.0, 0.0)],
            vec![seq_a, seq_b],
        );
        let err = export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
            .expect_err("cyclic nest chain must fail");
        assert!(err.starts_with("stage 'extract':"), "{err}");
        assert!(
            err.contains("nested sequence cycle") && err.contains("seq-a"),
            "{err}"
        );
    }

    #[test]
    fn export_specs_nested_missing_sequence_rejected() {
        let project = export_spec_fx_nested_project(
            vec![export_spec_fx_nest_clip(
                "nest",
                "seq-missing",
                "v1",
                0.0,
                2.0,
                0.0,
            )],
            vec![],
        );
        let err = export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
            .expect_err("missing nested sequence must fail");
        assert!(err.starts_with("stage 'extract':"), "{err}");
        assert!(
            err.contains("nested sequence seq-missing") && err.contains("missing"),
            "{err}"
        );
    }

    #[test]
    fn export_specs_nested_ranged_partial_rejected_wholly_outside_dropped() {
        let project = export_spec_fx_simple_nested_project();
        // Range (3, 6) cuts into the nest [2, 6): partial, rejected.
        let err = export_specs_from_project_ranged(
            &project,
            &export_spec_fx_paths,
            1280,
            720,
            Some((3.0, 6.0)),
        )
        .expect_err("partially-overlapping nest must fail ranged");
        assert!(
            err.contains("nested sequence seq-inner")
                && err.contains("partially overlaps")
                && err.contains("export range"),
            "{err}"
        );
        // Range (0, 2) excludes the nest entirely (boundary touch):
        // it still expands/validates, then drops in the range trim.
        let (video, _, duration, _) = export_specs_from_project_ranged(
            &project,
            &export_spec_fx_paths,
            1280,
            720,
            Some((0.0, 2.0)),
        )
        .expect("range excluding the nest extracts");
        assert_eq!(video.len(), 1, "{video:?}");
        assert_eq!(video[0].source, PathBuf::from("media/m-pre.mp4"));
        assert_eq!(duration, 2.0);
    }

    #[test]
    fn export_specs_nested_speed_scaled_duration_math() {
        // Nest at speed 2: timeline duration 2 over the 0..4 source
        // window; inner 2s specs compress to 1s each at speed 2.
        let mut nest = export_spec_fx_nest_clip("nest", "seq-inner", "v1", 2.0, 2.0, 0.0);
        nest["outPoint"] = serde_json::json!(4.0);
        nest["speed"] = serde_json::json!(2.0);
        let project = export_spec_fx_nested_project(
            vec![
                export_spec_fx_clip("pre", "m-pre", "v1", 0.0, 2.0, 0.0),
                nest,
            ],
            vec![export_spec_fx_inner_sequence()],
        );
        let (video, audio, _, _) =
            export_specs_from_project(&project, &export_spec_fx_paths, 1280, 720)
                .expect("speed-2 nest extracts");
        assert_eq!(video.len(), 3, "{video:?}");
        assert_eq!(video[1].source, PathBuf::from("media/m-in-a.mp4"));
        assert_eq!(video[1].speed, 2.0);
        assert_eq!(video[1].timeline_start, 2.0);
        assert_eq!(video[1].in_sec, 0.0);
        assert_eq!(video[1].out_sec, 2.0);
        assert_eq!((video[1].out_sec - video[1].in_sec) / video[1].speed, 1.0);
        assert_eq!(video[2].source, PathBuf::from("media/m-in-b.mp4"));
        assert_eq!(video[2].speed, 2.0);
        assert_eq!(video[2].timeline_start, 3.0);
        assert_eq!(video[2].in_sec, 1.0);
        assert_eq!(video[2].out_sec, 3.0);
        // Nested audio scales the same way: speed 2, 4s of source
        // over 2s of timeline starting at the nest placement.
        let nested_audio = audio
            .iter()
            .find(|clip| clip.source == PathBuf::from("media/m-in-au.mp4"))
            .expect("nested audio clip appended");
        assert_eq!(nested_audio.timeline_start_sec, 2.0);
        assert_eq!(nested_audio.speed, 2.0);
        assert_eq!(nested_audio.effective_duration_sec(), 2.0);
        assert_eq!(nested_audio.source_out_sec, 4.0);
    }

    #[test]
    fn export_specs_nested_multi_track_inside_rejected() {
        let inner = export_spec_fx_sequence_json(
            "seq-inner",
            vec![
                export_spec_fx_track(
                    "iv1",
                    "video",
                    vec![export_spec_fx_clip("in-a", "m-in-a", "iv1", 0.0, 4.0, 0.0)],
                ),
                export_spec_fx_track(
                    "iv2",
                    "video",
                    vec![export_spec_fx_clip("in-b", "m-in-b", "iv2", 0.0, 4.0, 0.0)],
                ),
            ],
        );
        let project = export_spec_fx_nested_project(
            vec![export_spec_fx_nest_clip("nest", "seq-inner", "v1", 0.0, 4.0, 0.0)],
            vec![inner],
        );
        let err = export_specs_from_project_gapfilled(&project, &export_spec_fx_paths, 1280, 720)
            .expect_err("multi-track nested sequence must fail");
        assert!(
            err.contains("nested sequence seq-inner: multi-track compositing not supported yet"),
            "{err}"
        );
    }
}
