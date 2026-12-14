//! Native editor application shell (T523 integrator): ONE working egui
//! app wiring every crate module together.
//!
//! State ownership (canonical types; no placeholder duplicates):
//! - Screen: [`welcome::AppScreen`] + [`welcome::WelcomeState`].
//!   `Welcome` -> `show_welcome_with_new_project_form` (the mounted
//!   new-project form, T2189, composed over [`welcome::show_welcome`]
//!   in one `CentralPanel`) +
//!   [`welcome::apply_welcome_action`] (OpenProject path ->
//!   [`project_io::load_project`]); `Editor` -> the panel layout below.
//! - Project: [`project_io::ProjectModel`] (raw `serde_json::Value` from
//!   `load_project`, the save source of truth) plus a best-effort typed
//!   [`model::ProjectFile`] parsed from the same value. New projects are
//!   built as a minimal typed `ProjectFile` (see [`minimal_project_file`])
//!   and serialised into a `ProjectModel`. Timeline clips mirror into
//!   `Vec<timeline::TimelineClip>` with a parallel `clip_media` vec
//!   (model ids / filesystem path / kind) so mirror and typed model stay
//!   reconcilable on save.
//! - Transport: [`transport::TransportState`] is canonical (shuttle
//!   rate, looping, `TimelineViewState` zoom + keyboard shortcuts). The
//!   duplicate `preview::TransportState` inside [`PreviewPane`] is
//!   bridged by copying fields before `preview.ui()` and reconciling
//!   after it (see `central_preview_ui`).
//! - Panels (added outermost-first, central last): top menu bar
//!   ([`Self::menu_bar`]), left media pool (`media_pool::MediaPool`),
//!   right inspector (`inspector::render_inspector_panel`, which owns its
//!   own `SidePanel` — the former placeholder inspector panel is gone so
//!   panel ids never collide), bottom timeline (`timeline::timeline_ui`),
//!   central preview (`PreviewPane::ui` + waveform strip + text overlay).
//! - Settings/i18n: [`settings::Settings`] loaded at startup, edited via
//!   `settings::render_settings_window` with an [`i18n::I18n`] translator;
//!   changes persist via `Settings::save` and switch `I18n` locale.
//! - Voiceover (T669 + T1315): `voiceover::render_voiceover_panel`
//!   hosted in a toggled `egui::Window` (View menu, `voiceover_open`
//!   bool, mirroring the settings/about windows); a lazy
//!   `CpalCaptureBackend` is driven off panel transitions (monitor /
//!   record / stop-repair / cancel) with a per-frame stream-error
//!   poll and Settings twin-sync (see `voiceover_window`).
//! - Export (T709/T1561): `export_dialog::ExportDialogState` hosted
//!   in a toggled `egui::Window` (File > Export MP4..., `export_open`
//!   bool, mirroring the voiceover window); confirming enqueues on
//!   the shared `export_queue::ExportQueue` and starts its real
//!   ffmpeg runner on a background thread. With a typed project the
//!   native-direct path renders the cuts-only timeline (video concat
//!   + audio mixdown); without one the legacy path feeds the runner
//!   by per-frame synchronous preview grabs of the selected (else
//!   first visual) clip's source — single-clip only (see
//!   `start_export`). Queue persistence (T1765): the queue snapshot
//!   at `queue_path` ([`crate::export_queue::default_queue_path`]) is
//!   restored by the production entry points after `blank`
//!   construction and re-saved best-effort on enqueue / cancel /
//!   finish (`persist_export_queue`); a dialog range, when set, is
//!   threaded to `export_specs_from_project_ranged` (T1723), and
//!   probed timeline-source dimensions feed the dialog's resolution
//!   hints on open (T1734). At a job's terminal join gate
//!   `poll_export_job` drains the queue (T2069): the next queued job
//!   is claimed+spawned through `run_next_in_background_native` with
//!   a plan rebuilt from the current typed project + that job's
//!   settings, or left `Queued` with a "needs re-export" status when
//!   no plan can be rebuilt (see `drain_next_queued_export`).
//! - Undo: [`undo::CommandStack`] over a shared-handle mirror of the
//!   timeline clips (`undo::MoveClipCommand` with an index-based apply
//!   fn); timeline drags are recorded on release.
//! - MCP: [`mcp_server::NativeMcpState`] started in [`NativeEditorApp::new`]
//!   and refreshed each frame (route / project name / playhead).
//! - Panels (T757): the previously unhosted panel modules are mounted
//!   as toggled `egui::Window`s from the View menu (mirroring the
//!   voiceover window): keyframes (timeline `keyframe_secs` bridge),
//!   mixer, captions, transcript, markers, transitions, effects/color
//!   (one shared `EffectState`), AI chat, collaboration presence, share,
//!   and the render-cache panel. Panel edits are in-memory state except
//!   the mixer, which writes back to the typed tracks when it changes
//!   them, and the effects/color panels, whose shared `effect_state`
//!   writes back to the selected typed clip on change (T2155);
//!   shapes from the typed project overlay the preview (T723)
//!   and persist via the shapes panel + save write-back (T1211).
//!   Text clips and shapes are applied to the typed model immediately
//!   on edit (T1261 / T1211 bridges); transcription runs on a worker
//!   thread from the selected clip's source (T1293).
//!   The MCP drain (T731) applies queued `Seek` actions per frame.
//! - Fonts (T730/T1651, MIGRATION 3.17.5):
//!   [`NativeEditorApp::new`] spawns
//!   [`crate::fonts::spawn_font_loader`] into `font_rx` instead of
//!   reading a system CJK font (~19 MB `msyh.ttc` on Windows)
//!   synchronously at startup, and `Self::poll_font` in `update()`
//!   registers the arriving bytes via
//!   [`crate::fonts::register_font`] as the last `Proportional`
//!   fallback (built-ins stay primary; egui applies the swap on the
//!   next pass, so no sync font is needed for the first frames).
//!   `None` / disconnected arrivals record a failure via
//!   [`crate::fonts::record_font_load_failed`]; missing fonts are
//!   non-fatal. [`Self::blank`] / headless tests bypass this
//!   (`font_rx == None`). The synchronous
//!   [`crate::fonts::try_load_fonts`] API is kept for other callers.
//! - Unsaved changes (T619): the `dirty` flag is set by timeline /
//!   inspector edits (move / trim / delete outcomes, inspector sync-back
//!   changes, add clip, undo / redo) and cleared by a successful save or
//!   a fresh project load. The window title carries a `*` suffix while
//!   dirty ([`window_title`], sent via `ViewportCommand::Title`). A close
//!   request (OS close button or File > Quit) goes through the pure
//!   [`close_guard`] machine: clean -> allow, dirty -> prompt with a
//!   Save / Discard / Cancel dialog ([`close_resolution`]).
//!
//! egui 0.29 API notes (verified against sibling modules in this crate,
//! which target 0.29): panels/`menu::bar`/`allocate_ui`/
//! `available_rect_before_wrap`/`ViewportCommand::Close` are used only in
//! their long-standing forms; no 0.30-only `Rounding` renames are used
//! here (the previous scaffold header claimed 0.30 — `Cargo.toml` pins
//! egui/eframe 0.29). For T619, 0.29 has no `ViewportEvent::CloseRequested`:
//! the OS close request arrives as [`egui::ViewportEvent::Close`] (via
//! `ViewportInfo::close_requested`) and is vetoed with
//! [`egui::ViewportCommand::CancelClose`].

use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use eframe::egui;
use serde_json::Value;

use crate::preview::PreviewPane;
use crate::{
    about, i18n, inspector, mcp_server, media_pool, model, project_io, settings, shortcuts_help,
    text_clip, timeline, transport, undo, waveform, welcome,
};

// ---------------------------------------------------------------------------
// Parallel clip metadata (index-aligned with `timeline_clips`)
// ---------------------------------------------------------------------------

/// Glue between a mirror [`timeline::TimelineClip`] (which has no id,
/// media link, or kind) and the typed project model / filesystem.
#[derive(Debug, Clone, PartialEq)]
struct ClipMediaRef {
    /// `model::Clip.id` in the typed project, when this mirror clip came
    /// from (or was added to) the typed model.
    model_clip_id: Option<String>,
    /// `model::MediaItem.id` for the clip's media asset.
    model_media_id: Option<String>,
    /// On-disk media path, when resolvable (preview + waveform).
    path: Option<PathBuf>,
    kind: inspector::ClipKind,
    /// `text_clip::TextClip.id` for text mirror clips.
    text_id: Option<String>,
}

/// Source of the frames an export renders (T709): one visual clip's
/// media file plus the timeline/source offset mapping for it. Captured
/// by value into the export frame provider, so a later selection change
/// cannot mutate a running export.
#[derive(Debug, Clone, PartialEq)]
struct ExportSource {
    path: PathBuf,
    /// Timeline start of the source clip, seconds.
    clip_start_sec: f64,
    /// Source in-point of the clip (`model::Clip.in_point`), seconds.
    in_point_sec: f64,
    /// `crate::speed::clamp_rate(model_clip.speed.unwrap_or(1.0))`;
    /// 1.0 without a model clip. Constant rate only (ramps ignored, K7 §12).
    speed: f64,
    /// Last grabbable source time: `min(trim out_point, probed duration)`
    /// (either may be absent); both absent -> derived clip-span fallback
    /// `in_point + duration * speed`. `None` = unknown / image / reversed.
    source_bound_sec: Option<f64>,
    /// True when `source_bound_sec` is the derived fallback (not a
    /// physical/trim bound) — only affects gate message wording.
    source_bound_is_derived: bool,
    /// Effects snapshot for the legacy frame-provider export
    /// (T1719 / triage 3.6.1): `start_export` fills this with
    /// `vec![self.effect_state.clone()]` right after `export_source`
    /// (whose literals leave it empty), so the provider closure
    /// grabs effected frames when the snapshot yields a visible
    /// filter chain. The downstream pipe encode applies no effects
    /// (`confirm_and_start_export` -> `run_export_png_frames` passes
    /// `&[]`), so per-frame application here is exactly once.
    effects: Vec<crate::effects::EffectState>,
}

/// Selected-clip snapshot for one transcription job (T1293 §7.2,
/// Option A: the selected clip's own source file). Cloned by value
/// into the worker thread, so a later selection change cannot mutate
/// a running job.
#[derive(Debug, Clone, PartialEq)]
struct TranscribeSource {
    path: PathBuf,
    /// Source-domain in-point (`model::Clip.in_point`), seconds.
    in_point_sec: f64,
    /// Source-domain out-point (`model::Clip.out_point` when finite
    /// and past the in-point, else in-point + mirror duration).
    source_out_sec: f64,
    /// Timeline start of the clip, seconds.
    timeline_start_sec: f64,
}

static TRANSCRIBE_WAV_COUNTER: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

/// Unique temp WAV path for one transcription job (T1293 §4):
/// `openreel-whisper-<pid>-<counter>.wav` under the OS temp dir,
/// mirroring the sidecar's temp-JSON naming.
fn unique_whisper_wav_path() -> PathBuf {
    let n = TRANSCRIBE_WAV_COUNTER.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    std::env::temp_dir().join(format!("openreel-whisper-{}-{n}.wav", std::process::id()))
}

/// P0 speed/reverse/freeze guard for transcription (T1293 §6): a
/// constant source→timeline offset is only valid for speed-1,
/// forward, unfrozen clips. `model_speed` is the typed
/// `model::Clip.speed` (`None` counts as 1.0, as does a non-finite /
/// non-positive value); `mirror_speed` is the timeline mirror's
/// `speed_rate`. Speeds within epsilon of 1.0 pass; anything else —
/// and any reversed/frozen clip — does not.
fn transcription_supported(
    model_speed: Option<f64>,
    mirror_speed: f64,
    reversed: bool,
    frozen: bool,
) -> bool {
    let speed = model_speed
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(1.0);
    (speed - 1.0).abs() <= f64::EPSILON
        && !((mirror_speed - 1.0).abs() > 1e-6)
        && !reversed
        && !frozen
}

/// Source-span duration of a transcription snapshot, for the decode
/// budget: `source_out_sec - in_point_sec`. The snapshot carries no
/// duration field; `transcribe_source` builds `source_out_sec` as the
/// model out-point when valid, else in-point + mirror clip duration,
/// so the span is the clip's source-domain duration either way.
/// Non-finite / non-positive spans yield `None` (unknown -> cap, §3.2).
fn transcribe_span_duration_opt(source: &TranscribeSource) -> Option<f64> {
    let span_sec = source.source_out_sec - source.in_point_sec;
    (span_sec.is_finite() && span_sec > 0.0).then_some(span_sec)
}

/// Whisper WAV decode budget (T1643, RUNNER-TIMEOUT-POLICY §5): class B
/// at `30 s + 2 s per media-minute`, capped at `1800 s`, shared by both
/// decode branches of [`run_transcribe_job`] (the editor-core timed
/// runner and the bare-program fallback). A present `override_`
/// (production: `OPENREEL_RUNNER_TIMEOUT_SECS` via
/// `editor_core::ffmpeg::runner_timeout_override`, §3.4) replaces the
/// computed budget outright. Pure core of [`whisper_decode_budget`]
/// with the override injected (the `loudnorm_prepass_timeout` pattern,
/// T1632), so the table test never touches the process environment.
pub(crate) fn whisper_decode_budget_with(
    duration_opt: Option<f64>,
    override_: Option<Duration>,
) -> Duration {
    editor_core::ffmpeg::effective_timeout(
        editor_core::ffmpeg::scaled_timeout(
            editor_core::ffmpeg::DECODE_BASE_TIMEOUT,
            editor_core::ffmpeg::DECODE_PER_MEDIA_MINUTE,
            duration_opt,
            editor_core::ffmpeg::DECODE_TIMEOUT_CAP,
        ),
        override_,
    )
}

/// Production whisper-decode budget: [`whisper_decode_budget_with`]
/// over the process-environment override (§3.4).
pub(crate) fn whisper_decode_budget(duration_opt: Option<f64>) -> Duration {
    whisper_decode_budget_with(
        duration_opt,
        editor_core::ffmpeg::runner_timeout_override(),
    )
}

/// `transcript.rs::sanitize_sec` rule, duplicated locally (that
/// helper is private to `transcript.rs`): non-finite or non-positive
/// times become `0.0`. Used only to clamp/shift measured word tuples
/// in [`clamp_shift_segments_with_words`]; segment fields themselves
/// go through the public `clamp_segments_to_span` /
/// `shift_segments_to_timeline` helpers.
fn sanitize_transcribe_sec(sec: f64) -> f64 {
    if sec.is_finite() && sec > 0.0 {
        sec
    } else {
        0.0
    }
}

/// Clamp `segments` to the source span `[span_start_sec, span_end_sec]`
/// then shift segment AND word times by `offset_sec`
/// (source -> timeline), preserving the segment <-> words pairing
/// (T2179): the public `clamp_segments_to_span` /
/// `shift_segments_to_timeline` operate on plain
/// `TranscriptSegment`s and drop/clamp entries in place, so each
/// entry is run through those helpers as a one-element vec (exact
/// segment semantics, no reimplementation) while its words are
/// clamped to the same sanitized span, shifted by the same offset,
/// and dropped when degenerate after either step. Order is
/// preserved; words keep output order. A non-finite offset shifts
/// by `0.0`, matching `shift_segments_to_timeline`.
fn clamp_shift_segments_with_words(
    segments: Vec<crate::whisper_sidecar::SegmentWithWords>,
    span_start_sec: f64,
    span_end_sec: f64,
    offset_sec: f64,
) -> Vec<crate::whisper_sidecar::SegmentWithWords> {
    let span_start_sec = sanitize_transcribe_sec(span_start_sec);
    let span_end_sec = sanitize_transcribe_sec(span_end_sec);
    let offset_sec = if offset_sec.is_finite() {
        offset_sec
    } else {
        0.0
    };
    let mut placed = Vec::with_capacity(segments.len());
    for entry in segments {
        let segment = entry.segment;
        let words = entry.words;
        // Segment clamp/shift via the public plain-segment helpers on
        // a one-element vec: a dropped segment drops its words too,
        // and shifting preserves the one-element length.
        let mut segment_vec = vec![segment];
        crate::transcript::clamp_segments_to_span(
            &mut segment_vec,
            span_start_sec,
            span_end_sec,
        );
        if segment_vec.is_empty() {
            continue;
        }
        crate::transcript::shift_segments_to_timeline(&mut segment_vec, offset_sec);
        let Some(segment) = segment_vec.into_iter().next() else {
            continue;
        };
        // Words: clamp to the same source span, shift by the same
        // offset, drop when degenerate after either step (blank text
        // drops too; the sidecar parser already trims/skips these,
        // and `subtitle_words_from_timed_words` re-checks at attach).
        let mut placed_words = Vec::with_capacity(words.len());
        for (text, start_sec, end_sec) in words {
            let text = text.trim().to_string();
            if text.is_empty() {
                continue;
            }
            let start_sec = sanitize_transcribe_sec(start_sec).max(span_start_sec);
            let end_sec = sanitize_transcribe_sec(end_sec).min(span_end_sec);
            if end_sec <= start_sec {
                continue;
            }
            let start_sec = sanitize_transcribe_sec(start_sec + offset_sec);
            let end_sec = sanitize_transcribe_sec(end_sec + offset_sec);
            if end_sec <= start_sec {
                continue;
            }
            placed_words.push((text, start_sec, end_sec));
        }
        placed.push(crate::whisper_sidecar::SegmentWithWords::new(
            segment,
            placed_words,
        ));
    }
    placed
}

/// `segments_with_words` reordered into the order
/// `crate::transcript::segments_to_cues` emits cues for the same
/// plain segments (T2179): sanitized survivors only, sorted by
/// start then end (stable; segment times sanitized exactly as
/// `segments_to_cues` sanitizes them). Index `i` of the result
/// therefore pairs with generated caption cue `i` in
/// `poll_transcribe`, which is the alignment
/// `apply_timed_words_to_subtitles` requires (it pairs by index,
/// before any other sorting).
fn word_segments_in_cue_order(
    segments: Vec<crate::whisper_sidecar::SegmentWithWords>,
) -> Vec<crate::whisper_sidecar::SegmentWithWords> {
    let mut entries: Vec<crate::whisper_sidecar::SegmentWithWords> = segments
        .into_iter()
        .filter_map(|entry| match entry.segment.sanitized() {
            Some(clean) => Some(crate::whisper_sidecar::SegmentWithWords::new(
                clean,
                entry.words,
            )),
            None => None,
        })
        .collect();
    entries.sort_by(|a, b| {
        a.segment
            .start_sec
            .partial_cmp(&b.segment.start_sec)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                a.segment
                    .end_sec
                    .partial_cmp(&b.segment.end_sec)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    });
    entries
}

/// REPLACE the transcript panel's cues with a fresh transcription
/// generation (T2228, T2207 audit #2): when `segments` sanitize to at
/// least one cue, existing cues are cleared first and the new ones
/// applied via the existing append-shaped `apply_transcription`, so
/// the panel ends up holding exactly the new generation — mirroring
/// the captions REPLACE in `poll_transcribe`, instead of appending
/// old+new on every re-transcription. Returns the cues added.
///
/// Empty/invalid-only input leaves `state` untouched (returns 0),
/// preserving `apply_transcription`'s existing message/selection
/// semantics for a no-op result. Other `apply_transcription` callers
/// (transcript.rs `attempt_transcription` / `apply_transcription_result`)
/// keep their append semantics — this helper is the app-side
/// replace-only variant, used solely by `poll_transcribe` (the only
/// app-side caller; verified by grep over `src/`).
fn replace_transcript_with_segments(
    state: &mut crate::transcript::TranscriptPanelState,
    segments: &[crate::transcript::TranscriptSegment],
) -> usize {
    if crate::transcript::segments_to_cues(segments).is_empty() {
        return 0;
    }
    state.cues.clear();
    state.apply_transcription(segments)
}

/// One transcription job, run entirely off the UI thread (T1293
/// §7.2): model preflight (the sidecar's exact `ModelMissing` texts,
/// before any decode/spawn), source → 16 kHz mono temp WAV decode
/// (editor-core's timed `decode_whisper_wav_timed` runner with the
/// resolved `export::ffmpeg_program()` and the shared §5 budget from
/// [`whisper_decode_budget`]; a bare program name resolved via PATH
/// goes through `editor_core::ffmpeg::run_command_timed` directly
/// instead (RUNNER-TIMEOUT-POLICY §8 P0-2 branch #10), since the
/// runner's exists-check only accepts real paths), the existing
/// `WhisperSidecarBackend::transcribe_with_words` (word-timings
/// mode, T2179), then clamp to the used span and shift segment and
/// word source times onto the timeline (T1390 pure helpers, pairing
/// preserved by [`clamp_shift_segments_with_words`]). The temp WAV
/// is deleted on EVERY path before the result returns.
fn run_transcribe_job(
    source: TranscribeSource,
    temp_wav: PathBuf,
    model_path: Option<String>,
    language: Option<String>,
) -> Result<Vec<crate::whisper_sidecar::SegmentWithWords>, crate::transcript::TranscribeError> {
    use crate::transcript::TranscribeError as E;
    let result = (|| -> Result<Vec<crate::whisper_sidecar::SegmentWithWords>, E> {
        // Model preflight, sidecar texts verbatim (whisper_sidecar.rs
        // resolve_model; T1293 §7.2 accepts the two duplicated literals).
        match &model_path {
            None => {
                return Err(E::ModelMissing(
                    "no Whisper model configured: set model_path on the request or the backend (expected a ggml Whisper model file)".into(),
                ));
            }
            Some(m) if !std::path::Path::new(m).is_file() => {
                return Err(E::ModelMissing(format!(
                    "Whisper model file not found: {m}"
                )));
            }
            _ => {}
        }
        let _ = std::fs::remove_file(&temp_wav);
        let program = crate::export::ffmpeg_program();
        let ffmpeg_path = PathBuf::from(program.clone());
        // One shared §5 budget for both decode branches (T1643):
        // clip-span duration from the snapshot, env override applied.
        // A timeout surfaces through the existing `decode.map_err`
        // below as `TranscribeError::Failed` (spec §6), and the temp
        // WAV is removed on every path outside this closure.
        let decode_timeout = whisper_decode_budget(transcribe_span_duration_opt(&source));
        let decode: Result<(), String> = if ffmpeg_path.is_file() {
            editor_core::decode_args::decode_whisper_wav_timed(
                &ffmpeg_path,
                &source.path,
                &temp_wav,
                decode_timeout,
            )
        } else {
            // Bare program name (PATH lookup) or a configured path that
            // is not a file: the timed runner's exists-check rejects
            // bare names, so this branch spawns through the §4 helper
            // directly (RUNNER-TIMEOUT-POLICY §8 P0-2, branch #10) with
            // the same budget, keeping the fallback's own string
            // shapes (NotFound / spawn / nonzero / output-check). The
            // helper nulls stdin, discards stdout, captures the stderr
            // tail, and applies CREATE_NO_WINDOW on Windows itself.
            match (source.path.to_str(), temp_wav.to_str()) {
                (Some(input), Some(output)) => {
                    let args: Vec<std::ffi::OsString> =
                        editor_core::decode_args::build_whisper_wav_args(input, output)
                            .into_iter()
                            .map(std::ffi::OsString::from)
                            .collect();
                    let opts = editor_core::ffmpeg::TimedRunOpts::new(decode_timeout)
                        .with_sinks(
                            editor_core::ffmpeg::CaptureSink::Null,
                            editor_core::ffmpeg::CaptureSink::Capture,
                        )
                        .with_no_window(true);
                    match editor_core::ffmpeg::run_command_timed(
                        program.as_os_str(),
                        &args,
                        &opts,
                    ) {
                        Err(editor_core::ffmpeg::TimedRunError::SpawnFailed(msg))
                            if msg.contains("(os error 2)") =>
                        {
                            // The helper carries only the io error's
                            // Display text; NotFound surfaces as
                            // "(os error 2)" (ENOENT /
                            // ERROR_FILE_NOT_FOUND) on both platforms,
                            // preserving the pre-timed NotFound shape.
                            Err("ffmpeg not found; set OPENREEL_FFMPEG".to_string())
                        }
                        Err(editor_core::ffmpeg::TimedRunError::Timeout(elapsed)) => {
                            // §6: the fallback branch keeps its own
                            // prefix shape, swapping the verb phrase.
                            Err(format!("ffmpeg timed out after {elapsed:?}: {input}"))
                        }
                        Err(editor_core::ffmpeg::TimedRunError::SpawnFailed(msg))
                        | Err(editor_core::ffmpeg::TimedRunError::WaitFailed(msg)) => {
                            Err(format!(
                                "failed to run ffmpeg {}: {msg}",
                                ffmpeg_path.display()
                            ))
                        }
                        // Unreachable: no cancel flag is passed
                        // (tokenless in v1, spec §7).
                        Err(editor_core::ffmpeg::TimedRunError::Cancelled) => {
                            Err("ffmpeg cancelled".to_string())
                        }
                        Ok(out) if !out.status.success() => {
                            let code = out
                                .status
                                .code()
                                .map(|c| c.to_string())
                                .unwrap_or_else(|| "unknown".to_string());
                            let tail = editor_core::ffmpeg::stderr_tail(
                                &String::from_utf8_lossy(&out.stderr_tail),
                                1600,
                            );
                            Err(if tail.is_empty() {
                                format!("ffmpeg exited {code}")
                            } else {
                                format!("ffmpeg exited {code}: {tail}")
                            })
                        }
                        Ok(_) => crate::export::check_output_file(&temp_wav).map_err(|e| {
                            format!(
                                "ffmpeg produced no usable WAV at {}: {e}",
                                temp_wav.display()
                            )
                        }),
                    }
                }
                (None, _) => Err(format!(
                    "source path is not valid UTF-8: {}",
                    source.path.display()
                )),
                (_, None) => Err(format!(
                    "temp path is not valid UTF-8: {}",
                    temp_wav.display()
                )),
            }
        };
        decode.map_err(E::Failed)?;
        let req = crate::transcript::TranscribeRequest::new(
            temp_wav.display().to_string(),
            language,
            model_path.clone(),
        );
        // T2179: measured word timings end-to-end (the T1732
        // follow-up). `settings.rs` has no word-timings preference
        // (its Whisper fields are `whisper_model_path` /
        // `whisper_language` / `whisper_cli_path` only), so the
        // worker sets the backend flag directly, exactly as the
        // T1833 follow-up example in `transcript.rs` documents
        // (`WhisperSidecarBackend::new().with_word_timings(true)`):
        // `-ojf` instead of `-oj` in the same argv position. The
        // cost is the larger JSON parse; segment text/times are
        // unchanged, and `poll_transcribe` still feeds the plain
        // segments to the existing transcript/captions paths, with
        // the measured words attached to the model subtitles at
        // captions write-back.
        let backend = match &model_path {
            Some(m) => crate::whisper_sidecar::WhisperSidecarBackend::new()
                .with_model(PathBuf::from(m))
                .with_word_timings(true),
            None => crate::whisper_sidecar::WhisperSidecarBackend::new().with_word_timings(true),
        };
        let segments_with_words = backend.transcribe_with_words(&req)?;
        // Clamp to the used source span, then shift source -> timeline
        // (landed T1390 signatures: offset args are
        // (timeline_start, in_point)); the segment <-> words pairing
        // is preserved across both steps.
        let offset = crate::transcript::source_to_timeline_offset(
            source.timeline_start_sec,
            source.in_point_sec,
        );
        Ok(clamp_shift_segments_with_words(
            segments_with_words,
            source.in_point_sec,
            source.source_out_sec,
            offset,
        ))
    })();
    let _ = std::fs::remove_file(&temp_wav); // every path (T1293 §4)
    result
}

/// Source-media time for export frame `frame_index` (T709):
/// `in_point + (frame_index / fps - clip_start)`, clamped at the
/// in-point so frames before the clip's timeline start hold its first
/// source frame instead of seeking before the clip. A non-finite /
/// non-positive `fps` falls back to 30, as elsewhere in the app. Times
/// past the source's end are *not* clamped: the per-frame grab then
/// fails honestly and the export job reports the grab error instead of
/// encoding invented hold frames.
/// Retained for its unit tests after the K7 provider switched to
/// [`clamped_provider_time_sec`] (spec §4: old fn untouched).
#[allow(dead_code)]
fn export_source_time_sec(
    frame_index: u64,
    fps: f64,
    clip_start_sec: f64,
    in_point_sec: f64,
) -> f64 {
    let fps = if fps.is_finite() && fps > 0.0 { fps } else { 30.0 };
    let clip_start = if clip_start_sec.is_finite() && clip_start_sec > 0.0 {
        clip_start_sec
    } else {
        0.0
    };
    let in_point = if in_point_sec.is_finite() && in_point_sec > 0.0 {
        in_point_sec
    } else {
        0.0
    };
    (in_point + frame_index as f64 / fps - clip_start).max(in_point)
}

/// Max step-back retries for a tail grab that came up short (K7 §7).
const EXPORT_TAIL_GRAB_RETRIES: usize = 2;
/// `preview.rs` short-frame error prefix (single needle, K7 §7).
const EXPORT_TAIL_SHORT_FRAME_NEEDLE: &str = "ffmpeg produced";

/// Export frame rate, sanitized as in `export_source_time_sec`:
/// finite & > 0, else 30.
pub(crate) fn sanitized_export_fps(fps: f64) -> f64 {
    if fps.is_finite() && fps > 0.0 { fps } else { 30.0 }
}

/// One frame quantum (seconds) at `fps`: `1 / sanitized_fps`.
pub(crate) fn export_frame_quantum_sec(fps: f64) -> f64 {
    1.0 / sanitized_export_fps(fps)
}

/// Unclamped source time for timeline time `timeline_t` (K7):
/// `in_point + max(timeline_t - clip_start, 0) * clamp_rate(speed)`,
/// floored at `in_point`. `speed` is sanitized here via
/// `crate::speed::clamp_rate` (0.1..=4.0, non-finite -> 1.0), so callers
/// may pass the raw model value.
pub(crate) fn unclamped_provider_time_sec(
    timeline_t: f64,
    clip_start_sec: f64,
    in_point_sec: f64,
    speed: f64,
) -> f64 {
    let clip_start = if clip_start_sec.is_finite() && clip_start_sec > 0.0 {
        clip_start_sec
    } else {
        0.0
    };
    let in_point = if in_point_sec.is_finite() && in_point_sec > 0.0 {
        in_point_sec
    } else {
        0.0
    };
    let timeline_t = if timeline_t.is_finite() && timeline_t > 0.0 {
        timeline_t
    } else {
        0.0
    };
    let rate = crate::speed::clamp_rate(speed);
    (in_point + (timeline_t - clip_start).max(0.0) * rate).max(in_point)
}

/// Source time to grab for timeline time `timeline_t`, clamped to
/// `bound - 1 quantum` (floored at `in_point`) when a bound is known
/// (K7 option A). A degenerate bound (`<= in_point`, non-finite) is
/// treated as unknown. Pure; no I/O.
pub(crate) fn clamped_provider_time_sec(
    timeline_t: f64,
    clip_start_sec: f64,
    in_point_sec: f64,
    bound_sec: Option<f64>,
    fps: f64,
    speed: f64,
) -> f64 {
    let in_point = if in_point_sec.is_finite() && in_point_sec > 0.0 {
        in_point_sec
    } else {
        0.0
    };
    let unclamped =
        unclamped_provider_time_sec(timeline_t, clip_start_sec, in_point_sec, speed);
    let Some(bound) = bound_sec.filter(|b| b.is_finite() && *b > in_point) else {
        return unclamped;
    };
    let ceiling = (bound - export_frame_quantum_sec(fps)).max(in_point);
    unclamped.min(ceiling).max(in_point)
}

/// `need - bound` for the last of `total_frames` frames, where `need` is
/// the unclamped source time at `timeline_t = (total_frames - 1) / fps`
/// (K7 gate input). `None` when `total_frames == 0` or no bound is known.
/// The raw stored bound is used even if `<= in_point` (a clip whose
/// in-point is already past the known source end must gate, not slip
/// through the clamp fn's defensive filter).
pub(crate) fn provider_tail_overrun_sec(
    total_frames: u64,
    fps: f64,
    clip_start_sec: f64,
    in_point_sec: f64,
    bound_sec: Option<f64>,
    speed: f64,
) -> Option<f64> {
    if total_frames == 0 {
        return None;
    }
    let bound = bound_sec.filter(|b| b.is_finite())?;
    let last_timeline_t = (total_frames - 1) as f64 / sanitized_export_fps(fps);
    let need = unclamped_provider_time_sec(
        last_timeline_t,
        clip_start_sec,
        in_point_sec,
        speed,
    );
    Some(need - bound)
}

/// One step-back target for a short tail grab: `t - quantum`, floored at
/// the (sanitized) in-point; `None` when already at the floor.
pub(crate) fn export_tail_retry_step(
    t: f64,
    in_point_sec: f64,
    quantum_sec: f64,
) -> Option<f64> {
    let in_point = if in_point_sec.is_finite() && in_point_sec > 0.0 {
        in_point_sec
    } else {
        0.0
    };
    let stepped = (t - quantum_sec).max(in_point);
    (stepped < t).then_some(stepped)
}

/// Whether the legacy export provider must grab through the
/// effects-aware variant (T1719 / triage 3.6.1): exactly when
/// `effects` yields a visible `ffmpeg_filter_chain`. Empty,
/// all-disabled, or all-neutral snapshots use the plain
/// `grab_frame_rgba_with`, whose argv is identical to the effected
/// variant's in that case. Pure; no I/O.
pub(crate) fn export_grab_uses_effects(effects: &[crate::effects::EffectState]) -> bool {
    crate::effects::ffmpeg_filter_chain(effects).is_some()
}

/// Canonical model-effect equality for effects write-back (T2155):
/// same length, `effect_type`, `enabled` and params, ignoring `id`
/// (both sides here are `model_effects_from_state` outputs, whose
/// ids are empty before reminting and whose `metadata`/`extra` are
/// empty). Numeric params compare with a `1e-6` absolute tolerance
/// so a state -> model -> state round-trip (the panel state seeded
/// from the stored effects, then re-exploded) cannot spuriously
/// read as a change and re-dirty / remint ids every frame;
/// non-numeric params fall back to exact equality. Pure; no I/O.
fn model_effects_equal_ignoring_ids(
    a: &[model::Effect],
    b: &[model::Effect],
) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b.iter()).all(|(x, y)| {
        x.effect_type == y.effect_type
            && x.enabled == y.enabled
            && x.params.len() == y.params.len()
            && x.params.iter().all(|(key, x_value)| {
                y.params.get(key).is_some_and(|y_value| {
                    match (x_value.as_f64(), y_value.as_f64()) {
                        (Some(xn), Some(yn)) => (xn - yn).abs() <= 1e-6,
                        _ => x_value == y_value,
                    }
                })
            })
    })
}

/// Seed conversion for the speed panel (T2244, MIGRATION 3.4.10 +
/// 3.5.10): a typed clip's `speed` / `reversed` / `pitch_correction`
/// model fields onto the pure panel state `speed::render_speed_panel`
/// edits. The model spells absence as `None`, the panel as its
/// neutral defaults (`1.0×`, forward, pitch-corrected —
/// `SpeedState::default`), so `None` maps to exactly those defaults;
/// [`crate::speed::SpeedState::new`] clamps the rate into `0.1..=4.0`
/// (non-finite -> `1.0×`), so an out-of-range stored rate seeds as its
/// clamped value. Inverse writes live in
/// `NativeEditorApp::write_back_speed_if_changed`. Pure; no I/O.
fn speed_state_for_model_clip(clip: &model::Clip) -> crate::speed::SpeedState {
    crate::speed::SpeedState::new(
        clip.speed.unwrap_or(crate::speed::DEFAULT_RATE),
        clip.reversed.unwrap_or(false),
        clip.pitch_correction.unwrap_or(true),
    )
}

// ---------------------------------------------------------------------------
// Pure helpers (unit-tested below)
// ---------------------------------------------------------------------------

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Current Unix time in seconds (T1870): the `SystemTime::now()` →
/// `UNIX_EPOCH` pattern used for share-expiry arithmetic in
/// [`share_expires_hours`], factored out for the toast queue
/// ([`crate::crash::ToastQueue::push`] / `render_toasts`, whose
/// clock is caller-supplied).
fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// One stable `c-…` clientId per app run (T1263 §A3; web parity
/// `c-${uuid}`). Not a secret; time^pid entropy, std-only.
fn collab_client_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("c-{nanos:x}-{:x}", std::process::id())
}

/// Web-parity trailing throttle for presence pushes (T1263 §A7,
/// CollabDesign §6: 100 ms + dedupe; no 250 ms in tree/designs).
const COLLAB_PRESENCE_MIN_INTERVAL: Duration = Duration::from_millis(100);

/// Seconds an export-terminal toast stays up (AUDIT-LAYOUT-3x,
/// T1870): long enough to read the output path / failure, short
/// enough not to linger over the next edit (`status_line` keeps the
/// same message persistently after the toast expires).
const EXPORT_TOAST_TTL_SECS: i64 = 8;

/// Seconds a failure-status toast stays up (T2245, audit finding
/// (d)): the same 8 s budget as [`EXPORT_TOAST_TTL_SECS`] — long
/// enough to read, short enough not to linger (`status_line` in
/// the bottom status bar keeps the message persistently).
const STATUS_ERROR_TOAST_TTL_SECS: i64 = 8;

/// P0 dev default share base (T1263 §B3; == web dev `OPENREEL_CLOUD_URL`).
const SHARE_BASE_URL_ENV: &str = "OPENREEL_SHARE_URL";
const SHARE_DEFAULT_BASE_URL: &str = "http://localhost:8787";

/// Share base URL read at click time (T1263 §B3): env override trimmed,
/// blank/unset falls back to the P0 loopback default. `https://` bases
/// are not pre-rejected here: the worker answers on its channel.
fn share_base_url() -> String {
    std::env::var(SHARE_BASE_URL_ENV)
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| SHARE_DEFAULT_BASE_URL.to_string())
}

/// Panel expiry (absolute unix seconds) → request duration in hours
/// (T1263 §B5). `None` ⇒ omitted ⇒ server default 24 h; a past expiry
/// clamps to `Some(0)` (server `invalid_expiry`, surfaced honestly).
fn share_expires_hours(state: &crate::share::ShareState) -> Option<u64> {
    let expires_at = state.expires_at_unix?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let secs = (expires_at - now).max(0);
    u64::try_from(secs / 3600).ok()
}

/// Original project path for a recovered autosave (T1250 §8.3): inverse
/// of `project_io::autosave_path_for` — parent + stem with trailing
/// `.autosave` stripped + `.oreel` (`movie.autosave.oreel` →
/// `movie.oreel`; `w5.openreel.autosave.oreel` → `w5.openreel.oreel`).
fn recovered_project_path(autosave_path: &std::path::Path) -> PathBuf {
    let stem = autosave_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    let base = stem.strip_suffix(".autosave").unwrap_or(stem);
    let file_name = format!("{base}.oreel");
    match autosave_path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(file_name),
        _ => PathBuf::from(file_name),
    }
}

fn track_type_for_kind(kind: inspector::ClipKind) -> model::TrackType {
    match kind {
        inspector::ClipKind::Video => model::TrackType::Video,
        inspector::ClipKind::Audio => model::TrackType::Audio,
        inspector::ClipKind::Image => model::TrackType::Image,
        inspector::ClipKind::Text => model::TrackType::Text,
    }
}

fn color_for_kind(kind: inspector::ClipKind) -> egui::Color32 {
    match kind {
        inspector::ClipKind::Video => egui::Color32::from_rgb(80, 140, 220),
        inspector::ClipKind::Audio => egui::Color32::from_rgb(60, 180, 120),
        inspector::ClipKind::Image => egui::Color32::from_rgb(170, 110, 220),
        inspector::ClipKind::Text => egui::Color32::from_rgb(240, 200, 80),
    }
}

fn inspector_kind_for(
    media: Option<model::MediaType>,
    track: model::TrackType,
) -> inspector::ClipKind {
    if let Some(media_type) = media {
        return match media_type {
            model::MediaType::Video => inspector::ClipKind::Video,
            model::MediaType::Audio => inspector::ClipKind::Audio,
            model::MediaType::Image => inspector::ClipKind::Image,
        };
    }
    match track {
        model::TrackType::Audio => inspector::ClipKind::Audio,
        model::TrackType::Image => inspector::ClipKind::Image,
        model::TrackType::Text => inspector::ClipKind::Text,
        // Graphics clips have no inspector kind; Video is the visual default.
        model::TrackType::Video | model::TrackType::Graphics => inspector::ClipKind::Video,
    }
}

/// Filesystem path of a typed media item (`nativeSource.path`, else
/// `sourceFile.path`), when present and non-blank.
fn media_path(item: &model::MediaItem) -> Option<PathBuf> {
    let from_native = item
        .native_source
        .as_ref()
        .map(|n| n.path.trim().to_string())
        .filter(|p| !p.is_empty());
    let from_file = item
        .source_file
        .as_ref()
        .and_then(|s| s.path.clone())
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty());
    from_native.or(from_file).map(PathBuf::from)
}

/// Probed source dimensions for the export dialog's resolution hints
/// (T1765 / T1734): one `(width, height)` per visual timeline clip, in
/// `clip_media` order with duplicates kept (the dialog's suggestion
/// counts frequencies — see
/// [`crate::export_dialog::ExportDialogState::set_source_dimensions`]),
/// looked up by path in the media pool exactly as `export_source`
/// resolves its pooled bound. Only probed pool dimensions
/// ([`media_pool::MediaItem::width`] / `height`, filled by
/// `apply_media_probe`) count: typed-model metadata dims are
/// deliberately not used, because pool-added items record the
/// composition size there instead of a probe result
/// (`model_media_item` fallback), which would fake a source size.
/// Unprobed / audio / pathless clips contribute nothing, so an
/// all-unprobed timeline yields an empty vec (the dialog's guarded
/// no-hints behavior). Pure; no I/O.
fn probed_clip_source_dimensions(
    clip_media: &[ClipMediaRef],
    pool_items: &[media_pool::MediaItem],
) -> Vec<(u32, u32)> {
    clip_media
        .iter()
        .filter_map(|meta| {
            if !matches!(
                meta.kind,
                inspector::ClipKind::Video | inspector::ClipKind::Image
            ) {
                return None;
            }
            let path = meta.path.as_ref()?;
            let item = pool_items.iter().find(|i| &i.path == path)?;
            match (item.width, item.height) {
                (Some(width), Some(height)) if width > 0 && height > 0 => {
                    Some((width, height))
                }
                _ => None,
            }
        })
        .collect()
}

/// Parse `#rrggbb` / `rrggbb` into linear RGBA `[f32; 4]`.
/// Retained for its unit tests after text seeding migrated to the
/// bridge's guarded parser (T1261 T1) and shapes to the snapshot
/// mapper (T1114) — no production callers remain.
#[allow(dead_code)]
fn parse_hex_color(text: &str) -> Option<[f32; 4]> {
    let hex = text.trim().trim_start_matches('#');
    if hex.len() != 6 {
        return None;
    }
    let channel = |pair: &str| u8::from_str_radix(pair, 16).ok().map(|v| v as f32 / 255.0);
    Some([
        channel(&hex[0..2])?,
        channel(&hex[2..4])?,
        channel(&hex[4..6])?,
        1.0,
    ])
}

/// `undo::ApplyMoveFn` for mirror timeline clips: `clip_id` is the
/// decimal mirror index, `start` is seconds, `track` is the target
/// track row. Both are assigned absolutely (undo semantics: no overlap
/// reject, unlike a live drag drop) — a vertical-only move must be able
/// to restore its track on undo. Out-of-range / unparseable ids are
/// no-ops (clip deleted after the move was recorded).
fn apply_timeline_move(
    clips: &mut Vec<timeline::TimelineClip>,
    clip_id: &str,
    start: f64,
    track: usize,
) {
    if let Ok(idx) = clip_id.parse::<usize>() {
        if let Some(clip) = clips.get_mut(idx) {
            clip.start_sec = if start.is_finite() && start > 0.0 {
                start as f32
            } else {
                0.0
            };
            clip.track = track;
        }
    }
}

/// Whether a drag actually changed a clip: start moved by more than the
/// epsilon (seconds) OR the track row changed. Computed from the clip's
/// real post-drag values, so a rejected drop (timeline untouched) and a
/// drop back on the origin both read as no change and record no undo.
pub(crate) fn move_change(
    orig_start: f64,
    orig_track: usize,
    post_start: f64,
    post_track: usize,
) -> bool {
    (post_start - orig_start).abs() > 1e-6 || post_track != orig_track
}

/// Normalized log-scale position `t` in `0.0..=1.0` for a timeline
/// zoom (T2247, ui-audit-timeline #4): `t = ln(px/min) / ln(max/min)`,
/// so equal slider travel multiplies/divides the zoom by a constant
/// factor instead of the old linear 1..=1000 travel (the default
/// 80 px/s sat at ~8% of that travel). Clamped to `0.0..=1.0`; a
/// NaN or non-positive `px_per_sec`, or an invalid range (`min <= 0`,
/// `max <= min`, non-finite bounds), reads as `0.0` (`+inf` reads as
/// the max, `1.0`). Pure inverse of [`px_per_sec_for_t`].
pub(crate) fn zoom_slider_t(px_per_sec: f64, min_px_per_sec: f64, max_px_per_sec: f64) -> f64 {
    if !min_px_per_sec.is_finite()
        || !max_px_per_sec.is_finite()
        || min_px_per_sec <= 0.0
        || max_px_per_sec <= min_px_per_sec
        || px_per_sec.is_nan()
        || px_per_sec <= 0.0
    {
        return 0.0;
    }
    if px_per_sec == f64::INFINITY {
        return 1.0;
    }
    ((px_per_sec / min_px_per_sec).ln() / (max_px_per_sec / min_px_per_sec).ln())
        .clamp(0.0, 1.0)
}

/// Zoom in px/s for a normalized log-slider position `t` (T2247):
/// `min * (max/min)^t`, clamped to `min..=max`. `t` is clamped to
/// `0.0..=1.0` (NaN reads as `0.0`, i.e. `min`); an invalid range
/// (see [`zoom_slider_t`]) falls back to a usable `min`, else to
/// [`timeline::DEFAULT_PX_PER_SEC`]. Pure inverse of
/// [`zoom_slider_t`].
pub(crate) fn px_per_sec_for_t(t: f64, min_px_per_sec: f64, max_px_per_sec: f64) -> f64 {
    if !min_px_per_sec.is_finite()
        || !max_px_per_sec.is_finite()
        || min_px_per_sec <= 0.0
        || max_px_per_sec <= min_px_per_sec
    {
        return if min_px_per_sec.is_finite() && min_px_per_sec > 0.0 {
            min_px_per_sec
        } else {
            f64::from(timeline::DEFAULT_PX_PER_SEC)
        };
    }
    let t = if t.is_nan() { 0.0 } else { t.clamp(0.0, 1.0) };
    (min_px_per_sec * (max_px_per_sec / min_px_per_sec).powf(t))
        .clamp(min_px_per_sec, max_px_per_sec)
}

/// Whether the timeline-header tool button for `button` paints active
/// (T2288): exactly when it is the current [`timeline::TimelineState::tool`].
/// Pure, so the header's `selectable_label` highlight is headless-testable
/// without a button-click simulation.
pub(crate) fn tool_button_active(
    tool: timeline::TimelineTool,
    button: timeline::TimelineTool,
) -> bool {
    tool == button
}

/// Tool after a click on the timeline-header `button` tool button
/// (T2288), reusing the widget's own keyboard setter path so a click and
/// a key press can never diverge: `Blade` goes through
/// [`timeline::tool_after_blade_key`] with a plain-`B` press (toggles
/// `Select` <-> `Blade`, like the `B` key — so clicking `Blade` while it
/// is active returns to `Select`), and `Select` goes through
/// [`timeline::tool_after_escape_key`] with a plain-`Esc` press (returns
/// to `Select`, like the `Esc` key). No `V` shortcut exists for Select;
/// `Esc` is the verified select-tool key. Pure.
pub(crate) fn tool_after_tool_button_click(
    current: timeline::TimelineTool,
    button: timeline::TimelineTool,
) -> timeline::TimelineTool {
    match button {
        timeline::TimelineTool::Select => {
            timeline::tool_after_escape_key(current, true, false, false, false)
        }
        timeline::TimelineTool::Blade => {
            timeline::tool_after_blade_key(current, true, false, false, false)
        }
    }
}

/// App-level file/edit chord (T750; SHORTCUTS-AUDIT-T744 P0-2/P0-3),
/// classified from one key press by [`app_shortcut_for`] and dispatched
/// by [`NativeEditorApp::handle_app_shortcuts`] to the same fns the
/// File/Edit menus call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AppShortcut {
    Save,
    SaveAs,
    Open,
    Export,
    Undo,
    Redo,
    // T2190 (AUDIT-SHELL-1x 1.5): only chords whose backing action
    // already exists are classified. Cut/Copy/Paste have no clip
    // clipboard in `timeline`/`app` yet, so Ctrl+X/C/V stay
    // unclassified (their Edit items are disabled, see `menu_bar`).
    New,
    SelectAll,
    ToggleCollab,
}

/// Classify a key press as an app-level chord, or `None`.
///
/// Exact-modifier rule (T750): a command modifier is required —
/// `ctrl || command || mac_cmd`, the same composition the timeline
/// key block uses, so Ctrl on Windows/Linux and Cmd on macOS both
/// count — and Alt never matches. Shift is required for Save-As and
/// for the Shift+Z redo form, and is rejected for the plain
/// Open/Export/Y-redo chords (and the T2190 plain New/SelectAll/
/// ToggleCollab chords), so e.g. bare `S` (split-adjacent/wash)
/// and `Ctrl+Alt+S` do nothing here.
fn app_shortcut_for(key: egui::Key, modifiers: egui::Modifiers) -> Option<AppShortcut> {
    let command = modifiers.ctrl || modifiers.command || modifiers.mac_cmd;
    if !command || modifiers.alt {
        return None;
    }
    match key {
        egui::Key::S if modifiers.shift => Some(AppShortcut::SaveAs),
        egui::Key::S => Some(AppShortcut::Save),
        egui::Key::O if !modifiers.shift => Some(AppShortcut::Open),
        egui::Key::E if !modifiers.shift => Some(AppShortcut::Export),
        egui::Key::Z if modifiers.shift => Some(AppShortcut::Redo),
        egui::Key::Z => Some(AppShortcut::Undo),
        egui::Key::Y if !modifiers.shift => Some(AppShortcut::Redo),
        egui::Key::N if !modifiers.shift => Some(AppShortcut::New),
        egui::Key::A if !modifiers.shift => Some(AppShortcut::SelectAll),
        egui::Key::J if !modifiers.shift => Some(AppShortcut::ToggleCollab),
        _ => None,
    }
}

/// Whether `focused` is a timeline widget whose Left/Right arrows
/// belong to transport/timeline, not egui spatial focus navigation
/// (T2276, audit P0 #3): the canvas, the ruler, or a clip.
///
/// The canvas id is allocation-generated, so app code reads the
/// per-frame registration in [`transport::canvas_id`] (T2176 thread
/// registry). The ruler and clip ids reconstruct exactly: they are
/// the `Id::new(...)` sources the timeline widget passes to
/// `Ui::interact` (`"timeline.ruler"`; `("timeline.clip", index)`
/// per clip in `timeline_ui_readonly` / `timeline_ui_vec`), and
/// egui 0.29.1 `Id::new` is a fixed-seed hash (`id.rs:54-56`) while
/// `Ui::interact` uses the given id verbatim (`ui.rs:1040-1052`).
/// Track-header buttons are deliberately excluded — they are
/// buttons, so their arrows keep egui's spatial navigation. Pure.
fn is_timeline_focus_lock_id(
    focused: egui::Id,
    canvas: Option<egui::Id>,
    clip_count: usize,
) -> bool {
    if Some(focused) == canvas || focused == egui::Id::new("timeline.ruler") {
        return true;
    }
    (0..clip_count).any(|index| focused == egui::Id::new(("timeline.clip", index)))
}

/// Focus-lock filter choice for a timeline widget (T2276, audit
/// P0 #3; egui 0.29.1 `EventFilter`, `data/input.rs:1189-1241`):
/// when `locked`, only `horizontal_arrows` is set — Left/Right
/// (any modifiers, incl. the Alt layer's nudge chords) act on the
/// widget instead of moving focus. Tab, Escape and the vertical
/// arrows keep their defaults deliberately: Tab/Shift+Tab still
/// leave the widget, Escape still surrenders focus, and ArrowUp/
/// ArrowDown still navigate spatially (no vertical-arrow consumer
/// exists on the timeline today). When not `locked`, the default
/// (nothing locked) filter. Pure.
fn timeline_focus_lock_filter(locked: bool) -> egui::EventFilter {
    if locked {
        egui::EventFilter {
            horizontal_arrows: true,
            ..Default::default()
        }
    } else {
        egui::EventFilter::default()
    }
}

/// What the app may do when a close is requested (T619).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CloseGuard {
    /// No unsaved changes: let the close proceed.
    Allow,
    /// Unsaved changes: veto the close and ask Save / Discard / Cancel.
    Prompt,
}

/// Pure close decision: a clean project closes immediately, a dirty one
/// prompts first.
fn close_guard(dirty: bool) -> CloseGuard {
    if dirty {
        CloseGuard::Prompt
    } else {
        CloseGuard::Allow
    }
}

/// Pure project-lock save gate (T1720, design §6 step 2a): a save onto
/// the currently locked path is blocked exactly when we hold a guard
/// whose heartbeat has lost the lock. No guard (never acquired / held
/// elsewhere) is decided by the synchronous probe-acquire in
/// `save_project_inner`, not here.
pub(crate) fn save_blocked_by_lock(guard_present: bool, lost: bool) -> bool {
    guard_present && lost
}

/// Holder description for status/banner text (T1720, design §5.2):
/// `pid … on … since …` for a real holder; the synthetic `pid == 0`
/// holder (young unreadable lock file) has no identity to show.
fn describe_lock_holder(info: &project_io::ProjectLockInfo) -> String {
    if info.pid == 0 {
        return "another editor".to_string();
    }
    let host = if info.hostname.is_empty() {
        "unknown host"
    } else {
        info.hostname.as_str()
    };
    format!("pid {} on {host} since {}", info.pid, info.started_at_unix)
}

/// The user's answer in the unsaved-changes dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CloseChoice {
    Save,
    Discard,
    Cancel,
}

/// Whether closing proceeds after the unsaved-changes dialog is answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CloseResolution {
    Close,
    StayOpen,
}

/// Pure dialog resolution: `Save` only closes when the save actually
/// succeeded (`saved` — a cancelled save dialog or failed write keeps the
/// dialog up); `Discard` always closes; `Cancel` never closes.
fn close_resolution(choice: CloseChoice, saved: bool) -> CloseResolution {
    match choice {
        CloseChoice::Save => {
            if saved {
                CloseResolution::Close
            } else {
                CloseResolution::StayOpen
            }
        }
        CloseChoice::Discard => CloseResolution::Close,
        CloseChoice::Cancel => CloseResolution::StayOpen,
    }
}

/// Window title for the root viewport (T619): the project name (when one
/// is known) in front of the app name, with a trailing `*` suffix while
/// the project has unsaved changes.
fn window_title(project_name: Option<&str>, dirty: bool) -> String {
    let base = match project_name.map(str::trim).filter(|name| !name.is_empty()) {
        Some(name) => format!("{name} — OpenEditor Native"),
        None => "OpenEditor Native".to_string(),
    };
    if dirty {
        format!("{base} *")
    } else {
        base
    }
}

fn empty_track(id: String, track_type: model::TrackType, name: String) -> model::Track {
    model::Track {
        id,
        track_type,
        mode: None,
        role: None,
        name,
        clips: Vec::new(),
        transitions: Vec::new(),
        locked: false,
        hidden: false,
        muted: false,
        solo: false,
        sync_lock: None,
        solo_safe: None,
        group_id: None,
        audio_rack: None,
        plugin_rack: None,
        output: None,
        automation: None,
        automation_mode: None,
        sends: None,
        surround_pan: None,
        extra: BTreeMap::new(),
    }
}

fn default_transform() -> model::Transform {
    model::Transform {
        position: model::Point { x: 0.5, y: 0.5 },
        scale: model::Point { x: 1.0, y: 1.0 },
        rotation: 0.0,
        anchor: model::Point { x: 0.5, y: 0.5 },
        opacity: 1.0,
        border_radius: None,
        fit_mode: None,
        rotate_3d: None,
        perspective: None,
        transform_style: None,
        crop: None,
        extra: BTreeMap::new(),
    }
}

/// Merge a clicked preset-card spec into the welcome new-project
/// draft (T2189): the result takes the preset's dimensions and
/// frame rate verbatim, but keeps `current`'s typed `name`
/// (including a blank draft name verbatim — the creation-boundary
/// [`welcome::sanitize_spec`] in [`NativeEditorApp::handle_welcome_action`]
/// turns a blank/whitespace name into `"Untitled"`). Pure; no I/O.
pub(crate) fn apply_preset_to_new_project_spec(
    current: &welcome::NewProjectSpec,
    preset: &welcome::NewProjectSpec,
) -> welcome::NewProjectSpec {
    let mut merged = preset.clone();
    merged.name = current.name.clone();
    merged
}

/// Decision for a `welcome::WelcomeAction::BrowseProject` click
/// (T2217, follow-up to T2196), factored out of
/// [`NativeEditorApp::handle_welcome_action`] as a pure seam: the
/// picker itself is the blocking `rfd` dialog behind
/// `project_io::pick_open_project_with_dir`, which cannot run in a
/// headless test, so the handler wires picker result ->
/// [`browse_project_target`] -> (on [`BrowseOutcome::Picked`]) open,
/// and only this mapping is unit-tested.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BrowseOutcome {
    /// The user picked a project file; open it.
    Picked(PathBuf),
    /// The dialog was cancelled; stay on the welcome screen with no
    /// project created and nothing changed.
    Cancelled,
}

/// Map a browse-dialog result onto a [`BrowseOutcome`] (T2217):
/// `Some(path)` -> [`BrowseOutcome::Picked`], `None` (cancelled) ->
/// [`BrowseOutcome::Cancelled`]. Pure; no I/O.
pub(crate) fn browse_project_target(picked: Option<PathBuf>) -> BrowseOutcome {
    match picked {
        Some(path) => BrowseOutcome::Picked(path),
        None => BrowseOutcome::Cancelled,
    }
}

/// Supported media files directly inside `dir` (T2303, MIGRATION
/// 1.9): the pure scan behind `import_media_folder`'s folder
/// picker (`project_io::pick_folder`). Top level only (no
/// recursion into subfolders), regular files only, filtered by
/// the media pool's own `is_supported_media_path` extension rule
/// (the same gate `MediaPool::add_paths` applies), sorted by path
/// for a deterministic import order. An unreadable/missing
/// directory yields an empty vec (the caller reports that as
/// "no supported media files found"); per-entry read errors are
/// skipped. No picker and no pool mutation here — both seams are
/// unit-tested separately.
#[cfg_attr(target_os = "android", allow(dead_code))] // picker stub there
pub(crate) fn media_files_in_folder(dir: &std::path::Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| path.is_file() && crate::media_pool::is_supported_media_path(path))
        .collect();
    files.sort();
    files
}

/// Minimal constructible [`model::ProjectFile`] for a welcome-screen
/// `NewProject` choice: schema `1.2.0`, one empty track per
/// [`welcome::DefaultProjectState`] track (video + audio), 48 kHz stereo.
/// The project name is `state.spec.name` (T2189; creation paths pass a
/// [`welcome::sanitize_spec`]-sanitized spec, so a blank draft name has
/// already become `"Untitled"` by the time it gets here).
fn minimal_project_file(state: &welcome::DefaultProjectState) -> model::ProjectFile {
    let spec = state.spec.clone();
    let now = now_ms();
    let tracks = state
        .tracks
        .iter()
        .enumerate()
        .map(|(i, track)| {
            let track_type = match track.kind {
                welcome::TrackKind::Video => model::TrackType::Video,
                welcome::TrackKind::Audio => model::TrackType::Audio,
            };
            empty_track(format!("track-{}", i + 1), track_type, track.name.clone())
        })
        .collect();
    model::ProjectFile {
        version: model::SCHEMA_VERSION.to_string(),
        minimum_reader_version: None,
        capabilities: None,
        project: model::Project {
            id: format!("native-{}-{now}", std::process::id()),
            name: spec.name.clone(),
            created_at: now,
            modified_at: now,
            settings: model::ProjectSettings {
                width: spec.width as i64,
                height: spec.height as i64,
                frame_rate: spec.fps as f64,
                sample_rate: 48_000,
                channels: 2,
                channel_layout: None,
                working_color_space: None,
                sequence_color_space: None,
                color_management: None,
                aces_output: None,
                ocio: None,
                graphics_white_nits: None,
                start_timecode: None,
                pixel_aspect_ratio: None,
                field_order: None,
                vr: None,
                extra: BTreeMap::new(),
            },
            media_library: model::MediaLibrary {
                items: Vec::new(),
                ingest_preset: None,
                desktop_ingest: None,
                extra: BTreeMap::new(),
            },
            timeline: model::Timeline {
                tracks,
                subtitles: Vec::new(),
                duration: 0.0,
                markers: Vec::new(),
                beat_markers: None,
                beat_analysis: None,
                background_fill_mode: None,
                layout_background_color: None,
                master_audio_rack: None,
                master_plugin_rack: None,
                audio_buses: None,
                mixer_snapshots: None,
                extra: BTreeMap::new(),
            },
            text_clips: None,
            shape_clips: None,
            svg_clips: None,
            sticker_clips: None,
            sequences: None,
            active_sequence_id: None,
            open_sequence_ids: None,
            compound_clips: None,
            nested_instances: None,
            motion_compositions: None,
            motion_instances: None,
            generated_shaders: None,
            graphic_instances: None,
            bins: None,
            smart_bins: None,
            capabilities: None,
            minimum_reader_version: None,
            extra: BTreeMap::new(),
        },
        extra: BTreeMap::new(),
    }
}

/// Typed media item for a pooled file. Dimensions are the composition
/// size (the pool probes duration only, not raster size).
fn model_media_item(
    item: &media_pool::MediaItem,
    model_id: String,
    dims: (u32, u32),
) -> model::MediaItem {
    let media_type = match item.kind {
        media_pool::MediaKind::Audio => model::MediaType::Audio,
        media_pool::MediaKind::Image => model::MediaType::Image,
        media_pool::MediaKind::Video | media_pool::MediaKind::Unknown => model::MediaType::Video,
    };
    model::MediaItem {
        id: model_id,
        name: item.name.clone(),
        media_type,
        file_handle: None,
        blob: None,
        metadata: model::MediaMetadata {
            duration: item.duration_sec.unwrap_or(0.0),
            width: dims.0 as i64,
            height: dims.1 as i64,
            frame_rate: 0.0,
            codec: String::new(),
            ..Default::default()
        },
        thumbnail_url: None,
        waveform_data: None,
        channel_preset: None,
        channel_layout: None,
        filmstrip_thumbnails: None,
        is_placeholder: None,
        original_url: None,
        native_source: Some(model::NativeSource {
            path: item.path.to_string_lossy().into_owned(),
            codec: String::new(),
            width: dims.0 as i64,
            height: dims.1 as i64,
            frame_rate: 0.0,
            rotation: None,
            extra: BTreeMap::new(),
        }),
        source_file: None,
        copied_from: None,
        is_pending: None,
        kieai_error: None,
        kieai_task_id: None,
        markers: None,
        color_interpretation: None,
        interpretation: None,
        vr_properties: None,
        thumbnail_pixel_aspect: None,
        raw: None,
        bin_id: None,
        label: None,
        comment: None,
        description: None,
        scene: None,
        shot: None,
        take: None,
        good_take: None,
        keywords: None,
        log_comment: None,
        reel: None,
        xmp_source: None,
        imported_at: None,
        subclip: None,
        proxy: None,
        extra: BTreeMap::new(),
    }
}

/// Typed clip for a pooled file appended to the timeline.
fn model_clip_for_pool(
    clip_id: String,
    media_id: String,
    track_id: String,
    label: String,
    start_time: f64,
    duration: f64,
) -> model::Clip {
    model::Clip {
        id: clip_id,
        media_id,
        track_id,
        start_time,
        duration,
        in_point: 0.0,
        out_point: duration,
        effects: Vec::new(),
        audio_effects: Vec::new(),
        transform: default_transform(),
        blend_mode: None,
        blend_opacity: None,
        color_grading: None,
        volume: 1.0,
        surround_pan: None,
        channel_map: None,
        fade: None,
        automation: None,
        keyframes: Vec::new(),
        speed: None,
        reversed: None,
        smooth_slow_mo: None,
        time_interpolation: None,
        interpolation_quality: None,
        stabilization: None,
        emphasis_animation: None,
        chroma_key: None,
        object_removal: None,
        speed_keyframes: None,
        freeze_frames: None,
        pitch_correction: None,
        color_interpretation: None,
        ocio_input_space: None,
        audio_type: None,
        audio_track_index: None,
        label: Some(label),
        markers: None,
        metadata: None,
        group_id: None,
        extra: BTreeMap::new(),
    }
}

// ---------------------------------------------------------------------------
// Programme preview audio (PREVIEW-AUDIO-P1-SPEC D3/D4/D5/D9/D10/D12)
// ---------------------------------------------------------------------------

/// Maximum programme duration (seconds) rendered for preview (D10):
/// 48 kHz stereo s16 is ~192,000 B/s, so 1 h is ~691 MB of temp disk
/// (at most two such temps transiently, D5). Beyond this the preview
/// falls back to the P0 single-source path with the cap named.
pub(crate) const PROGRAMME_PREVIEW_MAX_DURATION_SEC: f64 = 3600.0;

/// Maximum clip count in one programme preview render (D10): each clip
/// is one ffmpeg `-i` plus one filter segment, so argv/handle/graph
/// limits bite well before this bound.
pub(crate) const PROGRAMME_PREVIEW_MAX_CLIPS: usize = 512;

/// Whether a programme plan exceeds the preview caps (D10): the plan
/// duration (max `timeline_end_sec` over the plan) or the clip count
/// passes its bound. A non-finite duration exceeds (the builder would
/// reject it; latching it here names the cap instead). Pure.
pub(crate) fn programme_caps_exceeded(duration_sec: f64, clip_count: usize) -> bool {
    clip_count > PROGRAMME_PREVIEW_MAX_CLIPS
        || !duration_sec.is_finite()
        || duration_sec > PROGRAMME_PREVIEW_MAX_DURATION_SEC
}

/// Plan duration for the caps check (D10): the furthest
/// `timeline_end_sec` over `clips` (`0.0` for an empty plan). Pure.
pub(crate) fn programme_plan_duration_sec(clips: &[crate::audio_mixdown::MixdownClip]) -> f64 {
    clips
        .iter()
        .map(|clip| clip.timeline_end_sec())
        .fold(0.0, f64::max)
}

/// Render-check outcome for one play edge (D9 fallback ladder, factored
/// pure for the §6.3 decision table).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProgrammeDecision {
    /// A render is already in flight: neither branch plays (D4).
    WaitPending,
    /// No audible/capable clips: the P0 single-source branch runs.
    EmptyPlan,
    /// Duration/clip-count caps exceeded: failed-latch + P0 fallback.
    CapsExceeded,
    /// This plan hash already failed: failed-latch + P0 fallback.
    FailedHash,
    /// The loaded programme WAV already matches this plan hash: reuse.
    ReuseLoaded,
    /// Spawn a render worker for this plan.
    Render,
}

/// Pure render-check decision (D9, in ladder order): pending waits;
/// an empty plan falls back; caps fall back; a latched failed hash
/// falls back; a loaded matching hash is reused; anything else
/// renders. `pending` is the single-render guard (D12).
pub(crate) fn programme_render_decision(
    plan_len: usize,
    duration_sec: f64,
    hash: u64,
    loaded_hash: Option<u64>,
    failed_hash: Option<u64>,
    pending: bool,
) -> ProgrammeDecision {
    if pending {
        return ProgrammeDecision::WaitPending;
    }
    if plan_len == 0 {
        return ProgrammeDecision::EmptyPlan;
    }
    if programme_caps_exceeded(duration_sec, plan_len) {
        return ProgrammeDecision::CapsExceeded;
    }
    if failed_hash == Some(hash) {
        return ProgrammeDecision::FailedHash;
    }
    if loaded_hash == Some(hash) {
        return ProgrammeDecision::ReuseLoaded;
    }
    ProgrammeDecision::Render
}

/// One programme-render worker result (D12): the generation + plan
/// hash it was spawned for, the worker elapsed time (D11 measurement
/// payload, read at poll time), and the validated source or the
/// render error string. On `Ok` the worker has transferred temp
/// ownership only once this payload is successfully sent (D5).
struct ProgrammeRenderResult {
    generation: u64,
    hash: u64,
    elapsed: Duration,
    result: Result<crate::audio_preview::PreviewAudioSource, String>,
}

/// In-flight programme render (D12): the plan hash + generation the
/// worker was spawned for (kept so an engine error while awaiting the
/// load can latch the failed hash, §4), its result channel, and
/// whether an edit landed while it ran (so a successful load does not
/// clear the stale flag an edit during the render re-armed).
struct ProgrammeRenderPending {
    hash: u64,
    generation: u64,
    rx: std::sync::mpsc::Receiver<ProgrammeRenderResult>,
    edited_since_spawn: bool,
}

/// Pure coach-tour index advance (T1968): `Next` moves to the next
/// mark, `Finish`/`Dismiss` end the tour, and `None` (no click this
/// frame) leaves the index unchanged. A missing or out-of-range
/// index (`active >= total`) yields `None`, as does `Next` on the
/// last mark. Kept `Ui`-free so the tour state machine is
/// table-testable without ticking a full headless `update()`.
pub(crate) fn coach_action_advance(
    active: Option<usize>,
    total: usize,
    action: crate::onboarding::CoachOverlayAction,
) -> Option<usize> {
    let active = active?;
    if active >= total {
        return None;
    }
    match action {
        crate::onboarding::CoachOverlayAction::None => Some(active),
        crate::onboarding::CoachOverlayAction::Next => {
            let next = active + 1;
            if next < total {
                Some(next)
            } else {
                None
            }
        }
        crate::onboarding::CoachOverlayAction::Finish
        | crate::onboarding::CoachOverlayAction::Dismiss => None,
    }
}

/// Pure screen gate for the coach tour (T2200): the tour describes
/// editor panels (Media Pool, Timeline, Preview, ...), so it may
/// only render on the editor screen — never on Welcome, where it
/// previously floated centred over the project-home central panel
/// (and consumed its one-shot `coach_started` latch there). While
/// gated off the tour simply does not start; it begins on the first
/// editor-screen frame instead. Kept `Ui`-free so the gate is
/// table-testable without ticking a frame.
pub(crate) fn coach_visible_on_screen(screen: welcome::AppScreen) -> bool {
    matches!(screen, welcome::AppScreen::Editor)
}

/// Default media-pool width (T2296): mirrors `editor_ui`'s
/// `SidePanel::left("media_pool_panel").default_width(260.0)`; used
/// only to synthesize the pool rect when no persisted panel state
/// has been stored yet (first/headless frame).
const COACH_MEDIA_POOL_DEFAULT_WIDTH: f32 = 260.0;
/// Default inspector width (T2296): mirrors
/// `inspector::render_inspector_panel`'s
/// `SidePanel::right("inspector_panel").default_width(280.0)`.
const COACH_INSPECTOR_DEFAULT_WIDTH: f32 = 280.0;
/// Default timeline height (T2296): mirrors `editor_ui`'s
/// `TopBottomPanel::bottom("timeline_panel").default_height(220.0)`.
const COACH_TIMELINE_DEFAULT_HEIGHT: f32 = 220.0;
/// Inset (px) from a panel edge / screen edge for the coach card.
const COACH_PANEL_INSET: f32 = 8.0;
/// Top offset (px) below a side panel's top edge: places the card
/// below the panel heading-row area instead of covering it.
const COACH_PANEL_TOP_OFFSET: f32 = 48.0;

/// Panel rects the coach tour can anchor to (T2296): the persisted
/// editor panels behind the Welcome marks in
/// `crate::onboarding::COACH_MARKS` (`media_pool_intro` ->
/// `"media_pool_panel"`, `inspector_intro` -> `"inspector_panel"`,
/// `timeline_intro` -> `"timeline_panel"`). `None` means no panel
/// state was stored yet; [`coach_anchor_pos`] synthesizes a
/// default-sized rect instead.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct CoachPanelRects {
    pub(crate) media_pool: Option<egui::Rect>,
    pub(crate) inspector: Option<egui::Rect>,
    pub(crate) timeline: Option<egui::Rect>,
}

/// Load the persisted panel rects for [`coach_anchor_pos`] (T2296)
/// via egui 0.29's `PanelState::load` (verified in the vendored
/// egui 0.29.1 `containers/panel.rs`: `pub fn load(ctx, bar_id) ->
/// Option<Self>` with a `pub rect`; not re-exported at the crate
/// root, hence the full `containers::panel` path). The ids are the
/// same string literals the panels are shown with
/// (`SidePanel::left("media_pool_panel")` in `editor_ui`,
/// `SidePanel::right("inspector_panel")` in
/// `inspector::render_inspector_panel`,
/// `TopBottomPanel::bottom("timeline_panel")` in `editor_ui`):
/// a `&'static str` panel id becomes `Id::new(<literal>)`, exactly
/// the `Id` loaded here, and the panels store their state under it
/// on every frame — `editor_ui` runs before `coach_overlay_ui` in
/// `update()`, so on the editor screen these normally load. `None`
/// (first frame / headless mounts without `editor_ui`) falls back
/// to default-sized synthesized rects in [`coach_anchor_pos`].
pub(crate) fn coach_panel_rects(ctx: &egui::Context) -> CoachPanelRects {
    let load = |id: &'static str| {
        egui::containers::panel::PanelState::load(ctx, egui::Id::new(id))
            .map(|state| state.rect)
    };
    CoachPanelRects {
        media_pool: load("media_pool_panel"),
        inspector: load("inspector_panel"),
        timeline: load("timeline_panel"),
    }
}

fn coach_finite_or(value: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value
    } else {
        fallback
    }
}

/// Normalize a rect for placement math: non-finite coordinates fall
/// back to `0.0` / the sanitized min, axes swapped so `min <= max`.
fn coach_sanitized_rect(rect: egui::Rect) -> egui::Rect {
    let x0 = coach_finite_or(rect.min.x, 0.0);
    let y0 = coach_finite_or(rect.min.y, 0.0);
    let x1 = coach_finite_or(rect.max.x, x0);
    let y1 = coach_finite_or(rect.max.y, y0);
    egui::Rect::from_min_max(
        egui::Pos2::new(x0.min(x1), y0.min(y1)),
        egui::Pos2::new(x0.max(x1), y0.max(y1)),
    )
}

/// Loaded panel rect when usable (finite, non-empty), else the
/// synthesized default-sized `fallback`.
fn coach_panel_or_fallback(
    loaded: Option<egui::Rect>,
    fallback: egui::Rect,
) -> egui::Rect {
    match loaded {
        Some(rect)
            if rect.min.x.is_finite()
                && rect.min.y.is_finite()
                && rect.max.x.is_finite()
                && rect.max.y.is_finite()
                && rect.width() > 0.0
                && rect.height() > 0.0 =>
        {
            coach_sanitized_rect(rect)
        }
        _ => coach_sanitized_rect(fallback),
    }
}

fn coach_clamp_axis(desired: f32, low: f32, high: f32) -> f32 {
    let desired = coach_finite_or(desired, low);
    if high < low || desired < low {
        low
    } else if desired > high {
        high
    } else {
        desired
    }
}

/// Coach-card top-left for mark `mark_id` (T2296): anchored to the
/// panel it describes instead of floating centred over the preview
/// (screenshot evidence: "Media Pool — Step 1 of 6" covered the
/// preview empty-state text while describing the left panel).
/// Mark -> panel mapping (ids read from
/// `crate::onboarding::COACH_MARKS`):
///
/// - `"media_pool_intro"` -> media-pool panel: card inside the
///   panel at `x = panel.min.x + 8`, `y = panel.min.y + 48`
///   (below the panel heading; the ~280px card extends past the
///   260px-default pool into the preview, which is fine — it does
///   not cover the pool heading or the preview centre).
/// - `"inspector_intro"` -> inspector panel, mirrored:
///   `x = panel.max.x - card_w - 8`, `y = panel.min.y + 48`.
/// - `"timeline_intro"` -> timeline panel, above it:
///   `x = panel.min.x + 8`, `y = panel.min.y - card_h - 8`
///   (never covering timeline content).
/// - `"preview_intro"` and every other mark (`"export_intro"`,
///   `"export_cuts_only"`, `"templates_intro"`,
///   `"keyboard_shortcuts_intro"`, unknown ids): centred on the
///   screen, the pre-T2296 placement — preview is the centre pane,
///   and the export/templates/shortcuts targets are menu items /
///   on-demand windows with no persistent panel rect to load.
///
/// Missing/invalid loaded rects fall back to default-sized
/// synthesized rects at the screen edges (see the `COACH_*_DEFAULT_*`
/// consts). The result is clamped inside `screen` shrunk by
/// [`COACH_PANEL_INSET`] per side (margin clamped to half the axis
/// so a tiny screen pins to the inner min instead of inverting).
/// Pure; no egui state is touched.
pub(crate) fn coach_anchor_pos(
    mark_id: &str,
    panels: CoachPanelRects,
    card_size: egui::Vec2,
    screen: egui::Rect,
) -> egui::Pos2 {
    let screen = coach_sanitized_rect(screen);
    let card_size = egui::vec2(
        if card_size.x.is_finite() && card_size.x > 0.0 {
            card_size.x
        } else {
            0.0
        },
        if card_size.y.is_finite() && card_size.y > 0.0 {
            card_size.y
        } else {
            0.0
        },
    );
    let media_pool = coach_panel_or_fallback(
        panels.media_pool,
        egui::Rect::from_min_size(
            screen.min,
            egui::vec2(COACH_MEDIA_POOL_DEFAULT_WIDTH, screen.height()),
        ),
    );
    let inspector = coach_panel_or_fallback(
        panels.inspector,
        egui::Rect::from_min_size(
            egui::Pos2::new(
                screen.max.x - COACH_INSPECTOR_DEFAULT_WIDTH,
                screen.min.y,
            ),
            egui::vec2(COACH_INSPECTOR_DEFAULT_WIDTH, screen.height()),
        ),
    );
    let timeline = coach_panel_or_fallback(
        panels.timeline,
        egui::Rect::from_min_size(
            egui::Pos2::new(
                screen.min.x,
                screen.max.y - COACH_TIMELINE_DEFAULT_HEIGHT,
            ),
            egui::vec2(screen.width(), COACH_TIMELINE_DEFAULT_HEIGHT),
        ),
    );
    let desired = match mark_id {
        "media_pool_intro" => egui::Pos2::new(
            media_pool.min.x + COACH_PANEL_INSET,
            media_pool.min.y + COACH_PANEL_TOP_OFFSET,
        ),
        "inspector_intro" => egui::Pos2::new(
            inspector.max.x - card_size.x - COACH_PANEL_INSET,
            inspector.min.y + COACH_PANEL_TOP_OFFSET,
        ),
        "timeline_intro" => egui::Pos2::new(
            timeline.min.x + COACH_PANEL_INSET,
            timeline.min.y - card_size.y - COACH_PANEL_INSET,
        ),
        _ => egui::Pos2::new(
            (screen.min.x + screen.max.x) * 0.5 - card_size.x * 0.5,
            (screen.min.y + screen.max.y) * 0.5 - card_size.y * 0.5,
        ),
    };
    let margin_x = COACH_PANEL_INSET.min(screen.width() * 0.5);
    let margin_y = COACH_PANEL_INSET.min(screen.height() * 0.5);
    egui::Pos2::new(
        coach_clamp_axis(
            desired.x,
            screen.min.x + margin_x,
            screen.max.x - margin_x - card_size.x,
        ),
        coach_clamp_axis(
            desired.y,
            screen.min.y + margin_y,
            screen.max.y - margin_y - card_size.y,
        ),
    )
}

/// Max media-pool thumbnail grabs in flight at once (T2043): the
/// spawn phase of `poll_thumbnails` tops up to this many worker
/// threads, then drains their results on later frames.
#[cfg_attr(target_os = "android", allow(dead_code))] // spawn skipped there
const THUMB_MAX_INFLIGHT: usize = 4;

/// One thumbnail worker result (T2043): raw RGBA from
/// `preview::grab_frame_rgba_with` at 320x180, or a grab failure.
/// The id is the pool item the pixels belong to; the drain in
/// `poll_thumbnails` uploads `Ok` pixels and attaches them via
/// `media_pool::MediaPool::attach_thumb`.
#[derive(Debug)]
pub enum ThumbResult {
    Ok {
        id: crate::media_pool::MediaId,
        rgba: Vec<u8>,
        width: u32,
        height: u32,
    },
    Err {
        id: crate::media_pool::MediaId,
    },
}

/// Whether `rgba` is exactly the pixel buffer for a
/// `width`x`height` RGBA8 upload: both dimensions non-zero, the
/// checked `width * height * 4` product does not overflow, and it
/// equals `rgba.len()` exactly. Pure (the `ColorImage` ctor
/// asserts the same length, so a mismatch must never reach it).
pub(crate) fn thumb_upload_pixels_valid(width: u32, height: u32, rgba: &[u8]) -> bool {
    if width == 0 || height == 0 {
        return false;
    }
    let Some(expected) = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
    else {
        return false;
    };
    rgba.len() == expected
}

/// Source time (seconds) to grab a pool thumbnail at (T2043):
/// `min(1.0, duration / 4)` for a finite positive probed duration
/// (a quarter in, capped early so slow first frames / intros are
/// skipped), else `0.0`. The `None`/invalid fallback grabs the
/// first frame, trading the risk of a black/slow first frame for
/// a usable thumbnail when no duration is known yet. Pure.
#[cfg_attr(target_os = "android", allow(dead_code))] // spawn skipped there
pub(crate) fn thumb_grab_time_sec(duration_sec: Option<f64>) -> f64 {
    match duration_sec {
        Some(d) if d.is_finite() && d > 0.0 => (d / 4.0).min(1.0),
        _ => 0.0,
    }
}

/// Whether the retained preview frame should be LUT-graded in place
/// (T2051 guarded apply, upgrading the T1978 skip-apply): exactly
/// when `current_fp` is neither the last applied source fingerprint
/// (`source_fp`) nor the fingerprint of the pixels that apply
/// produced (`graded_fp` — the retained buffer now holds those, so
/// re-grading them would double-apply), and `params_changed` is
/// false (the picker path/intensity snapshot differs from the last
/// applied one). Pure; the caller owns computing both fingerprints
/// and `params_changed`.
pub(crate) fn lut_should_apply(
    current_fp: u64,
    source_fp: Option<u64>,
    graded_fp: Option<u64>,
    params_changed: bool,
) -> bool {
    !params_changed && Some(current_fp) != source_fp && Some(current_fp) != graded_fp
}

/// Preview header monitor tab (T2291, web `MonitorTab` parity): which
/// transport the single native `PreviewPane` is bridged to in
/// `central_preview_ui`. `Program` is the canonical timeline transport
/// (the pre-T2291 behaviour, unchanged); `Source` puts the pane in its
/// standalone pane-owned mode (`PreviewPane::load_source` resets its
/// playhead to the selected clip's media start, its own transport bar
/// then drives the pane only). There is deliberately no Multicam
/// variant: the native editor has no multicam backend (web
/// `MulticamMonitor.tsx` / multicam groups), so painting such a tab
/// would be a dead control.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PreviewTab {
    #[default]
    Program,
    Source,
}

/// Resolve the preview tab after a header click (T2291): the clicked
/// tab wins (`None` keeps `current`), except a `Source` result with
/// `source_enabled == false` (no selected visual clip with a media
/// path) falls back to `Program` — so a stale `Source` selection can
/// never outlive the selection that enabled it. Pure.
pub(crate) fn preview_tab_after(
    current: PreviewTab,
    clicked: Option<PreviewTab>,
    source_enabled: bool,
) -> PreviewTab {
    let tab = clicked.unwrap_or(current);
    if tab == PreviewTab::Source && !source_enabled {
        PreviewTab::Program
    } else {
        tab
    }
}

/// Source-monitor duration for the selected clip's media (T2291): the
/// pool item's probed duration when finite and positive, else the
/// mirror clip's span when finite and positive, else `0.0` (unknown,
/// like `PreviewPane`'s transport convention). Pure.
pub(crate) fn preview_source_duration_sec(
    pool_duration_sec: Option<f64>,
    clip_duration_sec: f64,
) -> f64 {
    if let Some(d) = pool_duration_sec {
        if d.is_finite() && d > 0.0 {
            return d;
        }
    }
    if clip_duration_sec.is_finite() && clip_duration_sec > 0.0 {
        clip_duration_sec
    } else {
        0.0
    }
}

/// Whether the pane's loaded source no longer matches the wanted
/// Source-monitor target (T2291): no source loaded, or path / grab
/// dimensions / duration differ (duration within `1e-6`s counts as
/// matching). `Program` mode never consults this — its copy-in bridge
/// overwrites duration/fps/playhead every frame regardless. Pure.
pub(crate) fn preview_source_stale(
    current: Option<&crate::preview::PreviewSource>,
    want: &crate::preview::PreviewSource,
) -> bool {
    match current {
        None => true,
        Some(s) => {
            s.path != want.path
                || s.width != want.width
                || s.height != want.height
                || (s.duration_sec - want.duration_sec).abs() > 1e-6
        }
    }
}

/// Preview grab quality (T2302, T2291 quality seam): the header
/// dropdown's rendition for the pane's frame grabs. Applied app-side
/// at load time only — `load_preview_for_selection` /
/// `preview_source_target` pass [`scaled_dims`] of `composition_dims`
/// into the loaded `PreviewSource`, so no `preview.rs` change is
/// needed: a `PreviewSource`'s dims are the exact size the grab asks
/// ffmpeg for (`scale=<w>:<h>`, see `preview.rs`) and the size the
/// decode pump builds its config from, so scaling them at load
/// genuinely reduces grab/pump frames (Full = today's behaviour).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum PreviewQuality {
    #[default]
    Full,
    Half,
    Quarter,
}

impl PreviewQuality {
    /// Header dropdown label for this quality.
    pub(crate) fn label(self) -> &'static str {
        match self {
            PreviewQuality::Full => "Full",
            PreviewQuality::Half => "Half",
            PreviewQuality::Quarter => "Quarter",
        }
    }
}

/// Linear scale each quality grabs at (T2302): Full `1.0`, Half
/// `0.5`, Quarter `0.25`. Pure.
pub(crate) fn preview_quality_scale(quality: PreviewQuality) -> f32 {
    match quality {
        PreviewQuality::Full => 1.0,
        PreviewQuality::Half => 0.5,
        PreviewQuality::Quarter => 0.25,
    }
}

/// `composition_dims` scaled by `quality` (T2302): each dimension is
/// multiplied by [`preview_quality_scale`], rounded to the nearest
/// pixel, and floored at `2` px (`max(2)` per dim) so a Quarter grab
/// of a tiny composition still requests a grabbable size instead of
/// collapsing to `0`/`1`. Pure.
pub(crate) fn scaled_dims(width: u32, height: u32, quality: PreviewQuality) -> (u32, u32) {
    let scale = preview_quality_scale(quality);
    let scaled = |dim: u32| ((dim as f32 * scale).round() as u32).max(2);
    (scaled(width), scaled(height))
}

/// Header zoom dropdown entries (T2314, wiring the T2301 pane zoom
/// seam in `preview.rs`): `(label, percent)` pairs fed to
/// `PreviewPane::set_zoom_percent` on selection. `Fit` and `100%`
/// intentionally carry the same value
/// ([`crate::preview::PREVIEW_ZOOM_DEFAULT_PERCENT`]) — picking
/// either fits; the selected-text label for 100 is always `Fit`
/// (see [`preview_zoom_label`]). Every other value lies inside the
/// seam's `PREVIEW_ZOOM_MIN_PERCENT..=PREVIEW_ZOOM_MAX_PERCENT`
/// range, so selection never needs error handling. Pure.
pub(crate) fn preview_zoom_options() -> [(&'static str, f32); 5] {
    [
        ("Fit", crate::preview::PREVIEW_ZOOM_DEFAULT_PERCENT),
        ("50%", 50.0),
        ("100%", crate::preview::PREVIEW_ZOOM_DEFAULT_PERCENT),
        ("200%", 200.0),
        ("300%", 300.0),
    ]
}

/// Selected-text label for the header zoom dropdown (T2314): the
/// percent is sanitised first (via
/// [`crate::preview::sanitize_zoom_percent`], the same rule
/// `PreviewPane::zoom_percent()` applies on read), so exactly the
/// default (100, fit) reads `Fit` and anything else reads
/// `{pct:.0}%` — `{:.0}` rounding pinned by test (33.3 -> `33%`,
/// 33.6 -> `34%`); out-of-range clamps and non-finite falls back to
/// fit. Pure.
pub(crate) fn preview_zoom_label(pct: f32) -> String {
    let pct = crate::preview::sanitize_zoom_percent(pct);
    if pct == crate::preview::PREVIEW_ZOOM_DEFAULT_PERCENT {
        "Fit".to_string()
    } else {
        format!("{pct:.0}%")
    }
}

// ---------------------------------------------------------------------------
// App state
// ---------------------------------------------------------------------------

/// Root application state. Not `Clone`/`Serialize`: several fields own
/// live handles (preview texture channel, media-pool probe channel,
/// undo shared clips, MCP state).
pub struct NativeEditorApp {
    pub screen: welcome::AppScreen,
    pub welcome: welcome::WelcomeState,
    /// Slot consumed by [`welcome::apply_welcome_action`] for
    /// `NewProject` (kept after creation; overwritten on the next one).
    welcome_default: Option<welcome::DefaultProjectState>,
    /// Welcome new-project form draft (T2189), bound to
    /// [`welcome::render_new_project_form`] in
    /// [`Self::show_welcome_with_new_project_form`]: the typed name,
    /// frame-rate preset and dimensions a preset-card click (merged
    /// via [`apply_preset_to_new_project_spec`] in
    /// [`Self::handle_welcome_action`]) or the form's Create button
    /// (sanitized there) creates from. Blank default is
    /// `NewProjectSpec::default()` — documented in `welcome.rs` as
    /// `horizontal()` (1920x1080 at 30 fps, named `"Untitled"`), not
    /// `vertical()`.
    pub new_project_spec: welcome::NewProjectSpec,
    /// Raw loaded project (`project_io::load_project` value); save
    /// source of truth when no typed model is available.
    pub project: Option<project_io::ProjectModel>,
    /// Typed mirror of `project.value`, when it parses as
    /// [`model::ProjectFile`].
    pub project_file: Option<model::ProjectFile>,
    pub preview: PreviewPane,
    /// Preview header monitor tab (T2291): `Program` (blank seed) bridges
    /// the pane to the canonical timeline transport; `Source` shows the
    /// selected timeline clip's media from its start under the pane's own
    /// transport (see `PreviewTab`). Not persisted.
    pub preview_tab: PreviewTab,
    /// Preview guides toggle (T2291): thirds + centre cross painted over
    /// the fitted picture in `central_preview_ui` when on. Paint-only;
    /// blank seed is off, so existing layout is unchanged until toggled.
    pub preview_guides: bool,
    /// Preview grab quality (T2302): the header dropdown's selection,
    /// applied at load time via [`scaled_dims`] in
    /// `load_preview_for_selection` and `preview_source_target`.
    /// Blank seed is `Full` (today's unscaled grabs). Not persisted.
    preview_quality: PreviewQuality,
    /// Quality the pane's current source was loaded at (T2302):
    /// stamped by the Program loader and by every Source
    /// `load_source`, and compared against `preview_quality` in the
    /// loader's early-return — the loader's pre-T2302 key was the
    /// path alone, so a quality (dims) change with the same clip
    /// selected would never have reloaded the pane without this
    /// stamp. Blank seed is `Full`, matching `preview_quality`.
    /// Not persisted.
    preview_loaded_quality: PreviewQuality,
    /// Colour scopes panel state (T1968 mount of T1738): which of
    /// the histogram / waveform / vectorscope paints in
    /// `central_preview_ui`, fed by the checkbox row there and shut
    /// by default (`ScopesPanelState::default()` is all-off, so a
    /// blank app allocates no scopes layout).
    pub scopes_state: crate::preview::ScopesPanelState,
    pub timeline: timeline::TimelineState,
    /// Mirror clips painted by `timeline::timeline_ui`.
    pub timeline_clips: Vec<timeline::TimelineClip>,
    clip_media: Vec<ClipMediaRef>,
    /// Canonical transport (see module docs for the preview bridge).
    pub transport: transport::TransportState,
    /// Zoom state for `transport::handle_shortcuts`; synced with
    /// `timeline.px_per_sec` each frame (this field is authoritative
    /// between frames).
    pub timeline_view: transport::TimelineViewState,
    pub media_pool: media_pool::MediaPool,
    /// Whether the docked media-pool `SidePanel` (`media_pool_panel`)
    /// is showing (T2295 rail): toggled by the rail's Pool button;
    /// `true` by default in `blank`, preserving the prior always-on
    /// left dock.
    pool_open: bool,
    pub settings: settings::Settings,
    /// Frozen at [`Self::blank`] from
    /// `settings.onboarding_state.should_show_on_startup()` (T1120
    /// §3.1): consulted only in the Welcome arm, never re-evaluated
    /// per frame, and cleared locally when the flow reaches `Done`
    /// so the normal welcome panel shows same-session.
    show_onboarding: bool,
    /// Active coach-mark tour index (T1968 mount of T1746): index
    /// into the per-frame `unseen_coach_marks(..., Welcome)`
    /// snapshot rendered by `coach_overlay_ui`; `None` when no tour
    /// is showing. The single source of tour position (no separate
    /// index/dismissed mirrors to keep in sync).
    pub active_coach: Option<usize>,
    /// One-shot tour trigger latch (T1968): set the first frame the
    /// onboarding flow is observed complete, so the tour starts at
    /// most once per app session however it ends (finish/dismiss).
    pub coach_started: bool,
    pub i18n: i18n::I18n,
    /// Timeline index of the selected clip (`timeline.selected` mirrors it).
    pub selected_clip: Option<usize>,
    pub inspector_props: Option<inspector::ClipProps>,
    /// Whether the docked inspector `SidePanel` (`inspector_panel`,
    /// owned by `inspector::render_inspector_panel`) is showing
    /// (T2295 rail): toggled by the rail's Inspector button; `true`
    /// by default in `blank`, preserving the prior always-on dock.
    /// `reconcile_inspector` still syncs props while it is closed.
    inspector_open: bool,
    /// Selection the current `inspector_props` were built from.
    inspector_synced_to: Option<usize>,
    /// Identity `(track, mirror_index, id_key)` the current
    /// `inspector_props` were seeded for (T1817, AUDIT-INSPECTOR-35):
    /// seeding via `from_model_clip_with_context` happens only when
    /// this changes (or `inspector_synced_to` does, or on rebuild,
    /// which clears it), never per frame — so in-progress edits on
    /// the same clip survive reconcile passes. `id_key` is the
    /// mirror's `model_clip_id` (else `text_id`); id-less clips fall
    /// back to a `start_sec`-derived key (see
    /// `inspector_seed_identity`).
    inspector_seeded_for: Option<(usize, usize, String)>,
    settings_open: bool,
    about_open: bool,
    /// Persistent shortcuts-help state (AUDIT-COLLAB-312, T1870):
    /// owned here so the search query and guided-tour step survive
    /// across frames. Replaces the bare `shortcuts_open: bool` that
    /// fed the `&mut bool` shim in `shortcuts_help`, which recreated
    /// `HelpTourState` per frame and had nowhere to keep the query;
    /// `shortcuts_help_state.open` now carries every former bool
    /// use (Help menu entry, plain-`?` poll, window close box).
    pub shortcuts_help_state: crate::shortcuts_help::ShortcutsHelpState,
    /// Transient toast notifications (AUDIT-LAYOUT-3x, T1870):
    /// pushed via [`Self::push_toast`] from action handlers and
    /// rendered once per frame from `editor_ui` by
    /// [`crate::crash::render_toasts`]. `status_line` stays the
    /// persistent text channel — handlers that toast keep their
    /// `status_line` assignment (dual surfacing).
    pub toasts: crate::crash::ToastQueue,
    /// Native voiceover panel state (T669); the cpal capture backend
    /// is held beside it and driven off panel transitions (T1315,
    /// see `voiceover_window`).
    voiceover: crate::voiceover::VoiceoverPanelState,
    /// Whether the toggled voiceover window is showing (View menu).
    voiceover_open: bool,
    /// Live cpal capture backend (T1315 §3), created lazily on first
    /// monitor/record while the window is open; `None` until then.
    /// Concrete (not `Box<dyn CaptureBackend>`) because
    /// `monitor_level` / `stream_error` / `set_output_directory` are
    /// inherent methods the trait does not carry.
    voiceover_backend: Option<crate::voiceover::CpalCaptureBackend>,
    /// Playhead snapshot at take start (the countdown plan's
    /// `record_from_sec`, else the playhead) for phase-2 placement;
    /// the state machine drops the plan when Countdown flips to
    /// Recording (T1315 §7.4).
    voiceover_take_start_sec: f64,
    /// Native export dialog state (T709): settings being edited plus
    /// progress/result mirrored from the shared queue each frame.
    export_dialog: crate::export_dialog::ExportDialogState,
    /// Whether the toggled export window is showing (File menu).
    export_open: bool,
    /// Shared export queue the dialog enqueues on and the runner
    /// claims from (`Arc<Mutex<>>` is what the dialog helpers take).
    export_queue: Arc<Mutex<crate::export_queue::ExportQueue>>,
    /// On-disk export-queue snapshot path (T1765, AUDIT-QUEUE-PERSIST-3105):
    /// seeded once in [`Self::blank`] (the sole constructor) from
    /// [`crate::export_queue::default_queue_path`]; restored at startup
    /// by the production entry points (see
    /// `load_persisted_export_queue`) and re-saved on queue changes
    /// (`persist_export_queue`). Tests override it with a temp path.
    queue_path: PathBuf,
    /// Queue id of the in-flight export job, when one is running.
    /// Cleared once the job reaches a terminal state and its worker
    /// handle has been joined (see `poll_export_job`).
    export_job_id: Option<crate::export_queue::ExportJobId>,
    /// Runner of the in-flight export, kept to cancel it
    /// (`export_queue::cancel_export`); the worker thread holds its
    /// own `Arc` clone while it runs.
    export_runner: Option<Arc<crate::export_queue::ExportRunner>>,
    /// Worker handle of the in-flight export. `confirm_and_start_export`
    /// returns `JoinHandle<ExportJobId>` (the claimed job id is also
    /// its join yield); joined in `poll_export_job` once finished so
    /// no thread handle dangles.
    export_handle: Option<std::thread::JoinHandle<crate::export_queue::ExportJobId>>,
    /// `total_frames` of the in-flight (or last) export, for the
    /// dialog's progress fraction; `0` before the first export.
    export_total_frames: u64,
    status_line: String,
    /// Native text clips (overlay + inspector text sync). Applied
    /// to the typed model immediately on add/edit/move/trim/delete
    /// (text_clip bridge, T1261); save serializes `project_file`
    /// as-is.
    text_clips: Vec<text_clip::TextClip>,
    undo_stack: undo::CommandStack,
    /// Shared-handle mirror the undo commands mutate; synced with
    /// `timeline_clips` around drag/undo/redo/add operations.
    undo_clips: undo::SharedClips<timeline::TimelineClip>,
    /// Whether the toggled history window is showing (View menu,
    /// T1727); its rows are derived per frame from `undo_stack`
    /// (`history_window`), so no extra panel state is held.
    history_open: bool,
    waveform_peaks: Vec<f32>,
    waveform_rx: Option<std::sync::mpsc::Receiver<Vec<f32>>>,
    waveform_for: Option<PathBuf>,
    /// Async system-font loader receiver (T1651, MIGRATION 3.17.5):
    /// `Some` from [`Self::new`] until [`Self::poll_font`] consumes
    /// the single arrival in `update()` — registration, `None`, and
    /// disconnect all clear it, while a still-pending read (`Empty`)
    /// keeps it and schedules a repaint. `None` in [`Self::blank`]
    /// (headless tests and the preview spike spawn no loader).
    font_rx: Option<std::sync::mpsc::Receiver<Option<(PathBuf, Vec<u8>)>>>,
    /// Media-pool thumbnail pump (T2043): lazily created channel
    /// pair (`ensure_thumb_channel`; both `None` in `blank` until
    /// the first `poll_thumbnails`), ids with a grab worker in
    /// flight, and ids whose grab/upload failed (latched until a
    /// project rebuild, so a broken file is not re-grabbed every
    /// frame).
    thumb_tx: Option<std::sync::mpsc::Sender<ThumbResult>>,
    thumb_rx: Option<std::sync::mpsc::Receiver<ThumbResult>>,
    thumb_inflight: HashSet<crate::media_pool::MediaId>,
    thumb_failed: HashSet<crate::media_pool::MediaId>,
    /// Preview-audio sink (T1435 P0): lazy cpal handle slaved to the
    /// canonical transport by `sync_preview_audio`. `Default` spawns
    /// nothing (no device probe at startup); the engine starts on
    /// the first load.
    audio_preview: crate::audio_preview::AudioPreviewHandle,
    /// Previous frame's transport snapshot for the audio diff
    /// (`audio_preview::transport_command_for`); `None` before the
    /// first sync / after a source change.
    audio_snapshot: Option<crate::audio_preview::TransportSnapshot>,
    /// Source path the audio sink was last told to load (the dedup
    /// key: a failed decode latches here instead of retrying per
    /// frame, mirror-style).
    audio_source_key: Option<PathBuf>,
    /// Last master-gain value pushed to the sink (bits), so the
    /// volume push is change-only.
    audio_volume_bits: Option<u32>,
    /// Plan hash of the programme mixdown last handed to the sink via
    /// `AudioPreviewHandle::load` (PREVIEW-AUDIO-P1-SPEC §5/D5: the
    /// in-memory single-entry cache key). Set only when `load()` is
    /// issued; cleared on fallback, rebuild, or an engine error while
    /// awaiting that load.
    audio_programme_loaded_hash: Option<u64>,
    /// Plan hash whose programme render failed (or exceeded caps):
    /// latched so repeated plays fall back to P0 without re-rendering
    /// or re-reporting per play (status set once per hash, D9).
    /// Cleared by a hash change at render-check time being impossible
    /// here — i.e. only overwritten by a later failure or cleared on
    /// rebuild; a different plan hash simply misses the latch.
    audio_programme_failed_hash: Option<u64>,
    /// The typed audio plan may have changed since the loaded
    /// programme render (set by `mark_dirty`, cleared on reuse at a
    /// render check or a successful load with no intervening edit).
    /// Edits while playing only set this flag: the old mix keeps
    /// playing until the next play transition (D4).
    audio_programme_stale: bool,
    /// Bumped on every `rebuild_from_project` so a late worker result
    /// for a superseded project/render is discarded (temp deleted)
    /// instead of being loaded into the new project (§4/D12).
    audio_programme_generation: u64,
    /// In-flight programme render, if any (single-pending guard, D4):
    /// its plan hash/generation ride with the receiver so the brief's
    /// separate pending-hash/rx fields are packed into this one
    /// pending slot (§5 touchpoint 1).
    audio_programme_pending: Option<ProgrammeRenderPending>,
    /// True between issuing `load()` for a programme source and the
    /// engine's `Loaded` event draining in `sync_preview_audio`
    /// (distinguishes programme `Loaded` late-starts from P0 ones).
    audio_programme_awaiting_load: bool,
    mcp_state: Option<Arc<Mutex<mcp_server::NativeMcpState>>>,
    /// Cached OS dark-mode preference (T2223, was dead T1707
    /// `theme_auto`): one `crate::system_dark_mode()` result fed to
    /// `settings::effective_dark` at the `update()` apply site.
    /// Ctor decision: `blank()` seeds `false` WITHOUT probing (it is
    /// the disk-free/fast test constructor called hundreds of times,
    /// and tests don't assert theme); the production ctors `new` /
    /// `with_preview_source` — both already post-process `blank()` —
    /// overwrite it once at startup (unconditionally, so toggling
    /// Auto on mid-session still has a real cached value).
    /// Limitation (matches `lib.rs` "cache one startup result"
    /// guidance): an OS theme change mid-session is not tracked.
    pub system_dark_cached: bool,
    last_theme_applied: Option<bool>,
    /// Unsaved-changes flag (T619): set by timeline / inspector edits,
    /// cleared by a successful save or a fresh project load. Drives the
    /// `*` window-title suffix and the close guard ([`close_guard`]).
    dirty: bool,
    /// Owned project lock (T1720, design §5.2): `Some` while this
    /// instance holds `<project>.lock` for the loaded project; its
    /// heartbeat thread keeps the lock fresh and drops/releases it on
    /// project replace (rebuild, see `rebuild_from_project`) or app
    /// exit. `None` for pathless projects, held-elsewhere opens, and
    /// unsupported (unwritable) lock locations.
    project_lock: Option<crate::project_io::ProjectLockGuard>,
    /// Holder description when the loaded project is held by another
    /// instance (T1720, design §5.2 read-only state): set on a
    /// `HeldBy` open/probe, cleared when a lock is (re)acquired.
    project_lock_readonly: Option<String>,
    /// Background autosave worker (T1250 §2B/§3): present only while a
    /// project with a non-empty path and a typed model is loaded. The
    /// worker owns its private `AutosaveState`; no mirror is kept here.
    autosave_worker: Option<crate::autosave::AutosaveWorkerHandle>,
    /// Latest serialized snapshot (`serde_json::to_string` of the typed
    /// project), produced on the UI thread in `mark_dirty`. The worker
    /// closure holds a clone of this `Arc`; a fresh `Arc` is minted per
    /// spawn so swaps can never cross projects.
    autosave_snapshot: Option<Arc<Mutex<Option<String>>>>,
    /// Project path captured at autosave spawn; compared on manual save
    /// to decide `mark_saved` (same path) vs respawn (Save-As).
    autosave_path: Option<PathBuf>,
    /// A snapshot refresh was coalesced (250 ms) and is owed.
    autosave_snapshot_pending: bool,
    /// Last snapshot generation time, for the 250 ms coalesce guard.
    autosave_last_snapshot: Option<Instant>,
    /// Last `settings.autosave` value pushed to the handle, so the
    /// per-frame live toggle calls `set_enabled` only on change.
    autosave_enabled_applied: Option<bool>,
    /// Project path the welcome recovery offer was last checked for
    /// (T1250 §8); `None` forces a re-check on next Welcome frame.
    welcome_recovery_checked_for: Option<PathBuf>,
    /// Whether the Save / Discard / Cancel unsaved-changes dialog (T619)
    /// is currently showing.
    close_prompt_open: bool,
    /// Last title sent via `ViewportCommand::Title`, so [`Self::sync_window_title`]
    /// does not resend the same title every frame.
    last_window_title: Option<String>,
    /// Keyframes panel state (T757/T720): timeline-clip `keyframe_secs`
    /// bridge rows for the selected clip; seeded per frame by
    /// `ui_clip_rows` from the mirror clip.
    keyframes_panel: crate::keyframes::KeyframesPanelState,
    keyframes_open: bool,
    /// Mixer panel state (T757/T727) plus the bindings mapping mixer
    /// rows back to typed project track indices; rebuilt from the
    /// project in `rebuild_from_project` and written back when the
    /// panel changes it (`mixer_window`).
    mixer_state: crate::mixer::MixerState,
    mixer_bindings: Vec<crate::mixer::TrackMixerBinding>,
    mixer_open: bool,
    /// Captions / transcript / markers panel states (T757), seeded
    /// from the typed project's subtitles/markers in
    /// `rebuild_from_project`. Caption/marker edits write back to the
    /// typed model in their window fns (T1248); transcript word edits
    /// write back via the snapshot-compare in `transcript_window`
    /// (T2228: refreshed cue text + words to the model, mirrored into
    /// `captions_panel` with `changed` latched for its write-back).
    captions_panel: crate::captions::CaptionsPanelState,
    captions_open: bool,
    /// Caption export format picked in `captions_window`'s file row
    /// (T2250, MIGRATION 3.8.6 / audit T2207 #4): the
    /// `crate::captions::CaptionFileFormat` the Export… save dialog
    /// writes via `write_cues_file_with_format`. `CaptionsPanelState`
    /// carries no export-format state (only the ASS `ass_style` for
    /// its clipboard row), so the choice lives app-side; SRT by
    /// default in `blank`.
    captions_export_format: crate::captions::CaptionFileFormat,
    transcript_panel: crate::transcript::TranscriptPanelState,
    transcript_open: bool,
    /// Result channel of the in-flight transcription worker (T1293
    /// §7.2): `Some` while a job runs (single-flight), drained by
    /// `poll_transcribe` in `update()`. The worker thread is
    /// detached (pool-probe pattern); dropping this receiver on a
    /// project switch makes the worker's send fail silently after
    /// it has already deleted its temp WAV.
    transcribe_rx: Option<std::sync::mpsc::Receiver<
        Result<
            Vec<crate::whisper_sidecar::SegmentWithWords>,
            crate::transcript::TranscribeError,
        >,
    >>,
    /// Measured word timings of the last successful transcription
    /// whose generated captions have not been written back yet
    /// (T2179, path (b)): set by `poll_transcribe` alongside the
    /// T1732 captions REPLACE (in `segments_to_cues` order, via
    /// [`word_segments_in_cue_order`], so index `i` pairs with
    /// `captions_panel.cues[i]`), consumed and cleared by
    /// `captions_window`'s `take_changed` write-back after
    /// `apply_captions_to_model` materialises the model subtitles,
    /// and cleared on project rebuild. `CaptionCueView` has no
    /// `words` field, so the words cannot ride the panel views;
    /// they attach to `project.timeline.subtitles` instead.
    pending_word_segments: Option<Vec<crate::whisper_sidecar::SegmentWithWords>>,
    markers_panel: crate::markers::MarkersPanelState,
    markers_open: bool,
    /// Last markers vec written back to the typed model (T1248 §2):
    /// `markers_window` snapshot-compares the panel vec against this
    /// (markers has no `take_changed`); seeded in `rebuild_from_project`.
    markers_last_snapshot: Vec<crate::markers::MarkerView>,
    /// Transitions panel state (T757): per-cut transitions for the
    /// selected clip's track. T2303 (MIGRATION 3.6.4): seeded from the
    /// typed tracks in `rebuild_from_project` (first track) and on
    /// panel-track change in `transitions_window`
    /// (`transitions_track` below); panel edits write back to the
    /// typed track via `write_back_transition_edits_if_changed`.
    transitions_state: crate::transitions::TransitionsState,
    /// Mirror-track index `transitions_state` was last seeded from
    /// (T2303): `transitions_window` reseeds when the panel's derived
    /// track changes, so one track's cuts are never shown or written
    /// onto another. `None` = not seeded yet for any track.
    transitions_track: Option<usize>,
    transitions_open: bool,
    /// Shared effects/color state (T757): the effects sliders and the
    /// color preset grids edit the same `EffectState`. T2098: seeded
    /// per selected clip in `reconcile_inspector` (the previously
    /// global-shared panel state is now a per-clip view). T2155:
    /// panel edits write back to the selected typed clip via
    /// `write_back_effects_if_changed` (snapshot-gated in `update`);
    /// edits with no resolved typed clip stay in-memory and are
    /// clobbered by the next clip-switch seed.
    effect_state: crate::effects::EffectState,
    /// Clip speed panel state (T2244, MIGRATION 3.4.10 + 3.5.10):
    /// rate / reverse / pitch-correction edited by the speed window
    /// (`speed_window`, hosting `speed::render_speed_panel`). Seeded
    /// per selected clip in `reconcile_inspector` from the clip's
    /// `speed` / `reversed` / `pitch_correction` model fields (the
    /// T2098 effects pattern); panel edits write back to those model
    /// fields via `write_back_speed_if_changed` (snapshot-gated in
    /// `update`, the T2155 pattern).
    speed_state: crate::speed::SpeedState,
    /// White-balance panel state (T1280): Kelvin/tint sliders edited
    /// beside `effect_state` in the color window; daylight-neutral by
    /// default, so adoption is behaviour-neutral until touched.
    color_wb: crate::color::ColorPanelState,
    /// User-picked `.cube` 3D LUT state (T1978 mount of T1744):
    /// hosted in `color_window` via
    /// `crate::color::render_lut_picker_section`, fed by that
    /// window's rfd picker; blank (inactive) by default. Preview
    /// application is the guarded apply in `central_preview_ui`
    /// (T2051), keyed on the three `lut_applied_*` fingerprints /
    /// parameter snapshot below.
    pub lut_picker: crate::color::LutPickerState,
    /// Fingerprint of the retained source frame last LUT-graded in
    /// place by `central_preview_ui` (T2051:
    /// `preview::retained_frame_fingerprint` over the retained frame
    /// before the graded clone overwrites it via
    /// `PreviewPane::set_program_frame_rgba`); `None` until the first
    /// guarded apply.
    pub lut_applied_source_fp: Option<u64>,
    /// Fingerprint of the graded pixels installed by that same apply
    /// (`preview::frame_fingerprint` over the graded clone, before
    /// install): after the install the retained buffer holds exactly
    /// these pixels, so a later frame fingerprinting to this value
    /// is the already-graded frame and must not be re-graded
    /// (double-apply guard); `None` until the first guarded apply.
    pub lut_applied_graded_fp: Option<u64>,
    /// Snapshot of the LUT parameters at that apply — selected-path
    /// display string plus sanitized-intensity bits widened to `u64`;
    /// `None` until the first guarded apply. A mismatch against the
    /// picker's current parameters blocks re-grading in place (see
    /// the `params_changed` limitation in `central_preview_ui`).
    pub lut_applied_params: Option<(String, u64)>,
    effects_open: bool,
    speed_open: bool,
    color_open: bool,
    /// AI chat state (T757); panel Send routes to the worker below
    /// (`send_mode = Worker`, T1490 seam in `ai_chat.rs`).
    ai_chat_state: crate::ai_chat::ChatState,
    ai_chat_open: bool,
    /// AI connection settings + keychain (T1209/T1300): non-secret
    /// provider/model/base URL plus the presence flag; the raw key
    /// lives only in the OS keychain and is fetched fresh at send
    /// time (never cached in the app).
    ai_settings: crate::ai_settings::AiSettings,
    /// AI settings panel transient state (T1362), hosted inside the
    /// AI chat window below the chat (sequence §S12-AI hosting).
    ai_panel: crate::ai_settings::AiSettingsPanelState,
    ai_keychain: crate::ai_keychain::OsAiKeychain,
    /// In-flight AI reply worker (T1209); polled every frame before
    /// the AI window's open check so replies land while closed.
    ai_worker: crate::ai_chat::ChatSendWorker,
    /// Collaboration session (T757 state, T1263 wiring): owns the
    /// transport (real `WebSocketTransport` once connected) + the
    /// `PresenceState` the panel renders (`collab_session.state`).
    /// Spawns nothing until Connect.
    collab_session: crate::collab::CollabSession,
    collab_open: bool,
    /// True between a connect attempt and its terminal outcome
    /// (disconnect / transport error); drives repaint polling while
    /// the panel is closed. Not derivable from the boxed transport.
    collab_active: bool,
    /// Stable hello clientId for this app run (never persisted).
    collab_client_id: String,
    /// Last presence push (100 ms trailing throttle gate, T1263 §A7).
    collab_last_presence_at: Option<Instant>,
    collab_last_sent_playhead: f64,
    /// Share panel state (T757): last generated link for the current
    /// project id (the panel clears stale-project links itself).
    share_state: crate::share::ShareState,
    share_open: bool,
    /// Last picked rendered-export file for cloud share (T1263 §B5;
    /// label only — the worker re-reads bytes via the request).
    share_upload_path: Option<PathBuf>,
    /// Render-cache panel state (T757), constructed for the module's
    /// default cache directory.
    render_cache_state: crate::render_cache_panel::RenderCachePanelState,
    render_cache_open: bool,
    /// Templates gallery state (T1265): category pill for the
    /// View-menu Templates window (`templates_window`); not tied to
    /// the loaded project, so `rebuild_from_project` keeps it.
    templates_state: crate::templates::TemplatesState,
    templates_open: bool,
    /// Template preview modal state (T1727, hosted by
    /// `templates_window`): closed by default, armed via
    /// `TemplatePreviewState::open_for` from the preview toolbar,
    /// and closed on every `rebuild_from_project`.
    template_preview: crate::templates::TemplatePreviewState,
    /// Shape clips painted over the preview (T723), derived from the
    /// typed project's `shape_clips` in `rebuild_from_project`.
    shape_overlay_clips: Vec<crate::shapes::ShapeOverlayClip>,
    /// Whether the toggled shapes window is showing (View menu,
    /// T1211 step 3).
    shapes_open: bool,
    /// Shapes-panel selection (index into `shape_overlay_clips`),
    /// owned by the caller per `render_shapes_panel_with_zorder`;
    /// reset on project rebuild.
    shape_selected: Option<usize>,
}

impl NativeEditorApp {
    fn blank(settings: settings::Settings) -> Self {
        let i18n = i18n::I18n::new(&settings.language);
        // Freeze the onboarding gate before `settings` is moved in
        // (T1120 §3.1); mid-session `skip_on_startup` toggles apply
        // from the next launch and must not unmount the flow.
        let show_onboarding = settings.onboarding_state.should_show_on_startup();
        // Seed the transcript panel's Whisper settings from Settings
        // (T1408 snippet B) before `settings` is moved into the
        // struct literal below.
        let whisper_model_path = settings.whisper_model_path.clone();
        let whisper_language = settings.whisper_language.clone();
        // Seed the welcome pins from Settings (T1652/T1694) before
        // `settings` is moved into the struct literal below; `pin()`
        // de-duplicates and caps, preserving persisted pin order.
        let pinned_recent_projects = settings.pinned_recent_projects.clone();
        Self {
            screen: welcome::AppScreen::default(),
            welcome: {
                let mut welcome = welcome::WelcomeState::new();
                for pinned in &pinned_recent_projects {
                    welcome.pin(pinned);
                }
                welcome
            },
            welcome_default: None,
            // T2189: `NewProjectSpec::default()` == `horizontal()`
            // (1920x1080 @ 30 fps, "Untitled"; see the field doc).
            new_project_spec: welcome::NewProjectSpec::default(),
            project: None,
            project_file: None,
            preview: PreviewPane::default(),
            // T2291: blank seed is Program (the pre-existing bridge) with
            // guides off — construction stays behaviour-neutral.
            preview_tab: PreviewTab::Program,
            preview_guides: false,
            // T2302: blank seed is Full quality, loaded at Full — no
            // spurious reload of an empty pane at construction.
            preview_quality: PreviewQuality::Full,
            preview_loaded_quality: PreviewQuality::Full,
            scopes_state: crate::preview::ScopesPanelState::default(),
            timeline: timeline::TimelineState::default(),
            timeline_clips: Vec::new(),
            clip_media: Vec::new(),
            transport: transport::TransportState::default(),
            timeline_view: transport::TimelineViewState::default(),
            media_pool: media_pool::MediaPool::new(),
            // T2295: docked pool/inspector start visible (prior
            // always-on behaviour); the rail toggles them.
            pool_open: true,
            settings,
            show_onboarding,
            active_coach: None,
            coach_started: false,
            i18n,
            selected_clip: None,
            inspector_props: None,
            inspector_open: true,
            inspector_synced_to: None,
            inspector_seeded_for: None,
            settings_open: false,
            about_open: false,
            // `ShortcutsHelpState::default()` (closed, blank query,
            // idle tour) — the type has no `blank()` constructor;
            // this `blank()` is the app's sole constructor, so the
            // default seeded here is the only production start.
            shortcuts_help_state: crate::shortcuts_help::ShortcutsHelpState::default(),
            toasts: crate::crash::ToastQueue::default(),
            voiceover: crate::voiceover::VoiceoverPanelState::default(),
            voiceover_open: false,
            voiceover_backend: None,
            voiceover_take_start_sec: 0.0,
            export_dialog: crate::export_dialog::ExportDialogState::default(),
            export_open: false,
            export_queue: Arc::new(Mutex::new(crate::export_queue::ExportQueue::new())),
            queue_path: crate::export_queue::default_queue_path(),
            export_job_id: None,
            export_runner: None,
            export_handle: None,
            export_total_frames: 0,
            status_line: "Welcome".to_string(),
            text_clips: Vec::new(),
            undo_stack: undo::CommandStack::new(),
            undo_clips: Rc::new(RefCell::new(Vec::new())),
            history_open: false,
            waveform_peaks: Vec::new(),
            waveform_rx: None,
            waveform_for: None,
            font_rx: None,
            thumb_tx: None,
            thumb_rx: None,
            thumb_inflight: HashSet::new(),
            thumb_failed: HashSet::new(),
            audio_preview: crate::audio_preview::AudioPreviewHandle::default(),
            audio_snapshot: None,
            audio_source_key: None,
            audio_volume_bits: None,
            audio_programme_loaded_hash: None,
            audio_programme_failed_hash: None,
            audio_programme_stale: false,
            audio_programme_generation: 0,
            audio_programme_pending: None,
            audio_programme_awaiting_load: false,
            mcp_state: None,
            // T2223: seeded `false` here — `blank()` must stay
            // disk-free/fast (no `system_dark_mode()` probe, which
            // spawns `reg query` on Windows); production ctors
            // (`new` / `with_preview_source`) overwrite with the real
            // cached OS value, tests toggle the field manually.
            system_dark_cached: false,
            last_theme_applied: None,
            dirty: false,
            project_lock: None,
            project_lock_readonly: None,
            autosave_worker: None,
            autosave_snapshot: None,
            autosave_path: None,
            autosave_snapshot_pending: false,
            autosave_last_snapshot: None,
            autosave_enabled_applied: None,
            welcome_recovery_checked_for: None,
            close_prompt_open: false,
            last_window_title: None,
            keyframes_panel: crate::keyframes::KeyframesPanelState::default(),
            keyframes_open: false,
            mixer_state: crate::mixer::MixerState::default(),
            mixer_bindings: Vec::new(),
            mixer_open: false,
            captions_panel: crate::captions::CaptionsPanelState::default(),
            captions_open: false,
            captions_export_format: crate::captions::CaptionFileFormat::Srt,
            transcript_panel: {
                let mut panel = crate::transcript::TranscriptPanelState::default();
                panel.set_whisper_model_path(whisper_model_path);
                panel.set_whisper_language(whisper_language);
                panel
            },
            transcript_open: false,
            transcribe_rx: None,
            pending_word_segments: None,
            markers_panel: crate::markers::MarkersPanelState::default(),
            markers_open: false,
            markers_last_snapshot: Vec::new(),
            transitions_state: crate::transitions::TransitionsState::default(),
            transitions_track: None,
            transitions_open: false,
            effect_state: crate::effects::EffectState::default(),
            speed_state: crate::speed::SpeedState::default(),
            color_wb: crate::color::ColorPanelState::default(),
            lut_picker: crate::color::LutPickerState::default(),
            lut_applied_source_fp: None,
            lut_applied_graded_fp: None,
            lut_applied_params: None,
            effects_open: false,
            speed_open: false,
            color_open: false,
            ai_chat_state: {
                let mut state = crate::ai_chat::ChatState::default();
                // T1490 panel-send seam: this app owns a worker, so
                // panel Send records a request for the drain in
                // `ai_chat_window` instead of the legacy local path.
                state.send_mode = crate::ai_chat::ChatSendMode::Worker;
                state
            },
            ai_chat_open: false,
            ai_settings: crate::ai_settings::AiSettings::default(),
            ai_panel: crate::ai_settings::AiSettingsPanelState::default(),
            ai_keychain: crate::ai_keychain::OsAiKeychain::default(),
            ai_worker: crate::ai_chat::ChatSendWorker::default(),
            collab_session: crate::collab::CollabSession::default(),
            collab_open: false,
            collab_active: false,
            collab_client_id: collab_client_id(),
            collab_last_presence_at: None,
            collab_last_sent_playhead: 0.0,
            share_state: crate::share::ShareState::default(),
            share_open: false,
            share_upload_path: None,
            render_cache_state:
                crate::render_cache_panel::RenderCachePanelState::with_default_dir(),
            render_cache_open: false,
            templates_state: crate::templates::TemplatesState::default(),
            templates_open: false,
            template_preview: crate::templates::TemplatePreviewState::default(),
            shape_overlay_clips: Vec::new(),
            shapes_open: false,
            shape_selected: None,
        }
    }

    pub fn new(_cc: &eframe::CreationContext<'_>) -> Self {
        let mut app = Self::blank(settings::Settings::load());
        // T1765 queue persistence: restore the on-disk export queue
        // snapshot right after `blank` construction (the single hook
        // shared with `with_preview_source`; `blank` itself stays
        // disk-free for headless tests). A load failure only notes
        // the status line — startup never blocks on it.
        app.load_persisted_export_queue();
        // T2191 render-cache twin-sync: seed the panel from the
        // loaded Settings (post-`blank`, like the queue restore
        // above; `blank` itself stays unsynced/disk-free for tests).
        app.apply_render_cache_settings();
        // T2223: cache the OS dark-mode probe once at startup for
        // `theme_auto` (post-`blank`, like the hooks above; `blank`
        // seeds `false` without probing). Unconditional so a
        // mid-session Auto toggle has a real value; probed once,
        // never per frame (see `crate::system_dark_mode` docs).
        app.system_dark_cached = crate::system_dark_mode();
        // T730/T1651 (MIGRATION 3.17.5): spawn the async font loader
        // instead of the synchronous `fonts::try_load_fonts` read, so
        // startup no longer blocks on reading the ~19 MB system CJK
        // font (e.g. `msyh.ttc`) on the UI thread. No sync fallback on
        // the creation context is needed for correct first-frame
        // layout: egui handles a mid-run font swap gracefully — early
        // frames use the built-in fonts, `poll_font` registers the
        // arriving bytes once in `update()`, the new definitions take
        // effect on the next pass, and layout/text metrics recalculate
        // from there. A missing font remains non-fatal (built-ins stay
        // in effect, as before). `try_load_fonts` stays public for
        // other callers; this app no longer calls it.
        app.font_rx = Some(crate::fonts::spawn_font_loader());
        // T1300 startup: sync the key-presence flags from the OS
        // keychain (presence bool only — the key string is never
        // cached in the app) and re-assert worker send mode.
        app.refresh_ai_api_key_set();
        app.start_mcp();
        app
    }

    /// Sync the API-key presence flag from the keychain into both
    /// `ai_settings` and the chat mirror (T1300; the landed
    /// `refresh_api_key_set` syncs only `AiSettings`, mirroring into
    /// `ChatState` is this layer's line). Also re-asserts worker send
    /// mode after any `ai_chat_state` reconstruction.
    fn refresh_ai_api_key_set(&mut self) {
        let present =
            crate::ai_keychain::refresh_api_key_set(&mut self.ai_settings, &self.ai_keychain);
        self.ai_chat_state.api_key_set = present;
        self.ai_chat_state.send_mode = crate::ai_chat::ChatSendMode::Worker;
    }

    /// T2191 render-cache twin-sync (Settings -> panel): seed
    /// `render_cache_state` from `Settings` via
    /// `render_cache_panel::sync_from_settings`. Called from the
    /// production constructors (`new` / `with_preview_source`)
    /// after `blank` — `blank` stays disk-free and unsynced for
    /// headless tests, which call this manually — and after every
    /// settings-window save (`settings_window`). Sync is
    /// unconditional (`enabled=false` is still copied into the
    /// panel state): no app consumer of the preview-frame cache
    /// exists yet (no `store_preview_frame` / `load_preview_frame`
    /// callers in `app.rs`), so gating on `enabled` is a follow-up
    /// for that future consumer site, not this sync.
    pub(crate) fn apply_render_cache_settings(&mut self) {
        crate::render_cache_panel::sync_from_settings(
            &mut self.render_cache_state,
            self.settings.render_cache_dir.as_deref(),
            self.settings.render_cache_max_bytes,
            self.settings.render_cache_enabled,
        );
    }

    /// T2191: preview-audio output device from `Settings`
    /// (`None` = system default). Threaded into the
    /// `audio_preview` `load_with_device` / `load_wav_with_device` /
    /// `load_source_with_device` variants at every app load site;
    /// blank is normalized to `None` by the Settings setter /
    /// sanitizer already.
    pub(crate) fn audio_device_for_settings(settings: &settings::Settings) -> Option<&str> {
        settings.audio_output_device.as_deref()
    }

    /// Effective dark flag applied by `update()` (T2223): delegates
    /// to `settings::effective_dark` — `system_dark` when
    /// `theme_auto`, else persisted `theme_dark`. Pure; the caller
    /// supplies the startup-cached OS value (`system_dark_cached`).
    pub(crate) fn applied_theme_dark(settings: &settings::Settings, system_dark: bool) -> bool {
        settings::effective_dark(settings, system_dark)
    }

    /// Preview-spike entry preserved from the old `main.rs`: editor
    /// screen with one media file loaded into the preview pane
    /// (`main` parses `<media-path> <width> <height> [duration] [fps]`).
    pub fn with_preview_source(
        path: impl Into<PathBuf>,
        width: u32,
        height: u32,
        duration_sec: f64,
        fps: f64,
    ) -> Self {
        let mut app = Self::blank(settings::Settings::load());
        app.start_mcp();
        app.screen = welcome::AppScreen::Editor;
        if fps.is_finite() && fps > 0.0 {
            app.transport.set_fps(fps);
        }
        if duration_sec.is_finite() && duration_sec > 0.0 {
            app.transport.set_duration(duration_sec);
        }
        app.preview.transport.duration_sec = app.transport.duration_sec;
        app.preview.transport.frame_rate = app.transport.frame_rate();
        app.preview.set_source(path, width, height);
        app.status_line = "Preview spike source loaded (no project)".to_string();
        // T1765: same post-`blank` restore hook as `new`, placed
        // after the spike status above so a restore failure's note
        // is not overwritten by it (on success it stays).
        app.load_persisted_export_queue();
        // T2191: same post-`blank` render-cache sync as `new`.
        app.apply_render_cache_settings();
        // T2223: same post-`blank` cached system-dark probe as `new`.
        app.system_dark_cached = crate::system_dark_mode();
        app
    }

    fn start_mcp(&mut self) {
        // T2239: seed the path guard from Settings before the
        // server starts (empty settings roots = the deny-all
        // default guard, unchanged); live edits are copied in by
        // `apply_mcp_allowed_roots` on every settings save.
        let mut initial = mcp_server::NativeMcpState::default();
        initial.set_allowed_roots(
            self.settings
                .mcp_allowed_roots
                .iter()
                .map(|root| PathBuf::from(root.as_str())),
        );
        let state = Arc::new(Mutex::new(initial));
        // Loopback bind + endpoint file; failure logs inside and returns
        // None — the editor must run without MCP either way.
        let _ = mcp_server::start_native_mcp(state.clone());
        self.mcp_state = Some(state);
    }

    /// T2239 settings twin-sync (Settings -> live MCP state):
    /// copy `settings.mcp_allowed_roots` into the running MCP
    /// server's path guard, so root edits in the settings window
    /// take effect without restarting the MCP server (mirrors
    /// the `apply_render_cache_settings` sync in the same
    /// `settings_window` changed branch). No-op before
    /// `start_mcp` (`mcp_state: None` under `blank`/tests that
    /// never started MCP; `start_mcp` seeds the guard itself).
    fn apply_mcp_allowed_roots(&mut self) {
        let Some(state) = self.mcp_state.clone() else {
            return;
        };
        let roots: Vec<PathBuf> = self
            .settings
            .mcp_allowed_roots
            .iter()
            .map(|root| PathBuf::from(root.as_str()))
            .collect();
        state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .set_allowed_roots(roots);
    }

    fn update_mcp(&mut self) {
        // Clone the `Arc` out first so the lock guard below does not
        // borrow `self` while queued actions are applied to it.
        let Some(state) = self.mcp_state.clone() else {
            return;
        };
        let duration_sec = self.export_duration_sec();
        let selected_clip_label = self
            .selected_clip
            .and_then(|idx| self.timeline_clips.get(idx))
            .map(|clip| clip.label.clone());
        // T1348: project the mirror clips to `McpClipInfo` rows BEFORE
        // taking the state lock, keeping lock hold time to the plain
        // assignments below. `index` is the zero-based mirror position.
        let mcp_clips: Vec<mcp_server::McpClipInfo> = self
            .timeline_clips
            .iter()
            .enumerate()
            .map(|(index, clip)| mcp_server::McpClipInfo {
                label: clip.label.clone(),
                index,
                start_sec: clip.start_sec as f64,
                duration_sec: clip.duration_sec as f64,
                track_index: Some(clip.track),
            })
            .collect();
        // T1877 follow-up: timeline track count, following the
        // `project_name` precedence below — the typed `project_file`
        // project first (`project.timeline.tracks`), else the raw
        // `ProjectModel` JSON (`timeline.tracks`, mirroring
        // `project_io::project_root`'s envelope unwrap). `None` when
        // neither is known; never invented.
        let timeline_track_count = self
            .project_file
            .as_ref()
            .map(|f| f.project.timeline.tracks.len())
            .or_else(|| {
                self.project.as_ref().and_then(|p| {
                    let root = if p.value.get("mediaLibrary").is_none() {
                        match p.value.get("project") {
                            Some(project) if project.is_object() => project,
                            _ => &p.value,
                        }
                    } else {
                        &p.value
                    };
                    root.get("timeline")
                        .and_then(|timeline| timeline.get("tracks"))
                        .and_then(Value::as_array)
                        .map(|tracks| tracks.len())
                })
            });
        // Drain queued MCP actions before mirroring state (T731), then
        // mirror route / project / duration / selection / playhead / clips.
        let actions = {
            let mut guard = state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let actions = guard.take_pending_actions();
            guard.route = match self.screen {
                welcome::AppScreen::Welcome => "welcome".to_string(),
                welcome::AppScreen::Editor => "editor".to_string(),
            };
            guard.project_name = self
                .project_file
                .as_ref()
                .map(|f| f.project.name.clone())
                .or_else(|| {
                    self.project
                        .as_ref()
                        .and_then(|p| p.name.clone())
                });
            guard.duration_sec = duration_sec;
            guard.timeline_track_count = timeline_track_count;
            guard.selected_clip_label = selected_clip_label;
            guard.playhead_sec = self.transport.playhead_sec;
            guard.clips = mcp_clips;
            actions
        };
        // Queued actions apply in FIFO order against the live
        // timeline. The clip-mutating variants address clips by the
        // `McpClipInfo.index` mirror position validated in `call_tool`
        // against the snapshot above — whose rows `update_mcp` builds
        // by enumerating `timeline_clips` in slice order (see the
        // T1348 projection), so snapshot index == live slice index at
        // drain; an earlier queued delete/split shifts what a later
        // queued index addresses, exactly as sequential edits would.
        for action in actions {
            match action {
                mcp_server::PendingAction::Seek { position_sec } => {
                    self.transport.seek(position_sec);
                }
                mcp_server::PendingAction::SelectClip { label } => {
                    // Select by (trimmed) label, first match wins
                    // (MCP-SELECTCLIP-DESIGN §3): labels queued via
                    // `queue_select_clip` are already trimmed and
                    // non-empty; re-trim so a raw `queue_action`
                    // cannot smuggle whitespace/empty past the drain.
                    // Selection alone never dirties (no `mark_dirty`,
                    // no undo touch, no inspector reset — the outcome
                    // block in `editor_ui` is the semantics reference:
                    // set selection + load preview, inspector rebuild
                    // is deferred to `reconcile_inspector`).
                    let wanted = label.trim();
                    if wanted.is_empty() {
                        continue;
                    }
                    let mut matches = self
                        .timeline_clips
                        .iter()
                        .enumerate()
                        .filter(|(_, clip)| clip.label.trim() == wanted);
                    match matches.next() {
                        Some((idx, _)) => {
                            let count = 1 + matches.count();
                            // `position` in-range guarantees `true`;
                            // fall through to not-found defensively so
                            // app/timeline selection can never disagree.
                            if self.timeline.select_clip(&self.timeline_clips, idx) {
                                self.selected_clip = Some(idx);
                                self.load_preview_for_selection(idx);
                                self.status_line = if count > 1 {
                                    format!(
                                        "MCP selected clip \"{wanted}\" (clip {idx}; {count} clips share this label - first selected)"
                                    )
                                } else {
                                    format!("MCP selected clip \"{wanted}\" (clip {idx})")
                                };
                            } else {
                                self.status_line =
                                    format!("MCP clip not found: {wanted}");
                            }
                        }
                        None => {
                            self.status_line = format!("MCP clip not found: {wanted}");
                        }
                    }
                }
                mcp_server::PendingAction::DeleteClip { index } => {
                    // Delete the mirror clip at snapshot `index` (see
                    // the loop note above on index alignment) via the
                    // existing `timeline::delete_selected` path: point
                    // the timeline selection at the clip, then let that
                    // op remove it (respecting the track lock and
                    // repairing any drag), mirroring the editor's
                    // delete outcome for the index-aligned side tables
                    // (`clip_media`, text clips), the inspector reset,
                    // the undo-stack clear + mirror re-sync, and
                    // `mark_dirty`.
                    let Some(clip) = self.timeline_clips.get(index).cloned() else {
                        self.status_line = format!("MCP clip not found: index {index}");
                        continue;
                    };
                    let label = clip.label.clone();
                    let deleted_text_id = self
                        .clip_media
                        .get(index)
                        .and_then(|m| m.text_id.clone());
                    let adjust_after_remove = |sel: Option<usize>| match sel {
                        Some(sel) if sel == index => None,
                        Some(sel) if sel > index => Some(sel - 1),
                        other => other,
                    };
                    let prior_selected = self.selected_clip;
                    let prior_timeline_selected = self.timeline.selected;
                    let prior_synced = self.inspector_synced_to;
                    self.timeline.selected = Some(index);
                    if timeline::delete_selected(&mut self.timeline, &mut self.timeline_clips) {
                        if index < self.clip_media.len() {
                            self.clip_media.remove(index);
                        }
                        if let Some(tid) = deleted_text_id {
                            self.text_clips.retain(|c| c.id != tid);
                            if let Some(f) = &mut self.project_file {
                                let _ =
                                    text_clip::remove_text_from_project(&mut f.project, &tid);
                            }
                        }
                        self.selected_clip = adjust_after_remove(prior_selected);
                        self.timeline.selected =
                            adjust_after_remove(prior_timeline_selected);
                        if prior_selected == Some(index) || prior_synced == Some(index) {
                            self.inspector_props = None;
                            self.inspector_synced_to = None;
                            self.inspector_seeded_for = None;
                        } else if prior_synced.is_some_and(|sel| sel > index) {
                            // The inspected clip shifted down one row:
                            // force an inspector reseed for it.
                            self.inspector_synced_to = None;
                            self.inspector_seeded_for = None;
                        }
                        self.undo_stack.clear();
                        self.sync_undo_clips_from_timeline();
                        self.mark_dirty();
                        self.status_line = format!("MCP deleted clip {index} \"{label}\"");
                    } else {
                        // In-range but refused (locked track):
                        // `delete_selected` left the clips unchanged;
                        // restore the timeline selection mirror.
                        self.timeline.selected = prior_timeline_selected;
                        self.status_line =
                            format!("MCP could not delete clip {index} \"{label}\"");
                    }
                }
                mcp_server::PendingAction::TrimClip {
                    index,
                    new_start,
                    new_duration,
                } => {
                    // Trim the mirror clip at snapshot `index` (see the
                    // loop note above) reusing the existing trim ops,
                    // with the editor trim outcome's bookkeeping
                    // (`mark_dirty` + text-clip sync; a trim changes no
                    // clip count, so no undo clear/re-sync, as there):
                    // - start only: left trim keeping the end fixed,
                    //   clamped by `timeline::trim_left_start_sec`
                    //   (previous same-track clip / timeline start and
                    //   the minimum-duration floor);
                    // - duration only: right trim at the fixed start
                    //   via `timeline_ops::ripple_trim_end_at`, which
                    //   ripples following same-track clips by the delta;
                    // - both: the duration ripple from the original
                    //   start first, then the start is set as given.
                    // Raw `queue_action` values are re-validated here
                    // (finite, representable in `f32`) before any clip
                    // is touched.
                    let Some(clip) = self.timeline_clips.get(index).cloned() else {
                        self.status_line = format!("MCP clip not found: index {index}");
                        continue;
                    };
                    let label = clip.label.clone();
                    let old_start = if clip.start_sec.is_finite() && clip.start_sec > 0.0 {
                        clip.start_sec
                    } else {
                        0.0
                    };
                    let old_end_raw = clip.end_sec();
                    let old_end = if old_end_raw.is_finite() && old_end_raw > 0.0 {
                        old_end_raw
                    } else {
                        old_start
                    };
                    let inputs_valid = new_start
                        .map_or(true, |v| v.is_finite() && (v as f32).is_finite())
                        && new_duration
                            .map_or(true, |v| v.is_finite() && (v as f32).is_finite());
                    let applied = if !inputs_valid {
                        false
                    } else {
                        match (new_start, new_duration) {
                            (Some(start), Some(duration)) => {
                                let new_end = old_start + duration as f32;
                                if crate::timeline_ops::ripple_trim_end_at(
                                    &mut self.timeline_clips,
                                    index,
                                    new_end,
                                ) {
                                    self.timeline_clips[index].start_sec =
                                        start.max(0.0) as f32;
                                    true
                                } else {
                                    false
                                }
                            }
                            (Some(start), None) => {
                                match timeline::trim_left_start_sec(
                                    &self.timeline_clips,
                                    index,
                                    start as f32,
                                ) {
                                    Some(clamped_start) => {
                                        let new_duration = old_end - clamped_start;
                                        if new_duration > 0.0 {
                                            self.timeline_clips[index].start_sec =
                                                clamped_start;
                                            self.timeline_clips[index].duration_sec =
                                                new_duration;
                                            true
                                        } else {
                                            false
                                        }
                                    }
                                    None => false,
                                }
                            }
                            (None, Some(duration)) => {
                                crate::timeline_ops::ripple_trim_end_at(
                                    &mut self.timeline_clips,
                                    index,
                                    old_start + duration as f32,
                                )
                            }
                            (None, None) => false,
                        }
                    };
                    if applied {
                        self.mark_dirty();
                        self.sync_and_apply_text_clip_at(index);
                        self.status_line = format!("MCP trimmed clip {index} \"{label}\"");
                    } else {
                        self.status_line =
                            format!("MCP could not trim clip {index} \"{label}\"");
                    }
                }
                mcp_server::PendingAction::SplitClip { index, at_sec } => {
                    // Split the mirror clip at snapshot `index` (see
                    // the loop note above) at absolute timeline time
                    // `at_sec` via `timeline::split_clip_at_time`
                    // (which re-validates strictly-inside), mirroring
                    // the editor's split outcome for the right-hand
                    // piece's `clip_media` entry, the selection shift
                    // for clips after the split point, the undo-stack
                    // clear + mirror re-sync, and `mark_dirty`.
                    let Some(clip) = self.timeline_clips.get(index).cloned() else {
                        self.status_line = format!("MCP clip not found: index {index}");
                        continue;
                    };
                    let label = clip.label.clone();
                    if timeline::split_clip_at_time(
                        &mut self.timeline_clips,
                        index,
                        at_sec as f32,
                    ) {
                        if let Some(entry) = self.clip_media.get(index).cloned() {
                            if index < self.clip_media.len() {
                                self.clip_media.insert(index + 1, entry);
                            }
                        }
                        let adjust_after_insert = |sel: Option<usize>| match sel {
                            Some(sel) if sel > index => Some(sel + 1),
                            other => other,
                        };
                        self.selected_clip = adjust_after_insert(self.selected_clip);
                        self.timeline.selected =
                            adjust_after_insert(self.timeline.selected);
                        if self
                            .inspector_synced_to
                            .is_some_and(|sel| sel > index)
                        {
                            self.inspector_synced_to = None;
                            self.inspector_seeded_for = None;
                        }
                        self.undo_stack.clear();
                        self.sync_undo_clips_from_timeline();
                        self.mark_dirty();
                        self.status_line = format!("MCP split clip {index} \"{label}\"");
                    } else {
                        self.status_line =
                            format!("MCP could not split clip {index} \"{label}\"");
                    }
                }
            }
        }
        // Re-mirror the playhead, selection, duration and clips after
        // applying any queued actions so this frame's snapshot
        // already reflects them (the pre-drain mirror above ran
        // before Seek/SelectClip — and any drained
        // delete/trim/split — applied; MCP-SELECTCLIP-DESIGN §5
        // hunk 2). The clip rows are rebuilt with the same T1348
        // projection as the pre-drain mirror (zero-based mirror
        // position as `index`).
        let mut guard = state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.playhead_sec = self.transport.playhead_sec;
        guard.duration_sec = self.export_duration_sec();
        guard.selected_clip_label = self
            .selected_clip
            .and_then(|idx| self.timeline_clips.get(idx))
            .map(|clip| clip.label.clone());
        guard.clips = self
            .timeline_clips
            .iter()
            .enumerate()
            .map(|(index, clip)| mcp_server::McpClipInfo {
                label: clip.label.clone(),
                index,
                start_sec: clip.start_sec as f64,
                duration_sec: clip.duration_sec as f64,
                track_index: Some(clip.track),
            })
            .collect();
    }

    fn sync_undo_clips_from_timeline(&mut self) {
        *self.undo_clips.borrow_mut() = self.timeline_clips.clone();
    }

    /// Mark the project as having unsaved changes (T619). Called on
    /// timeline / inspector edits only — selection changes alone do not
    /// dirty the project.
    ///
    /// Autosave funnel (T1250 §5): snapshot BEFORE signalling the worker
    /// so its immediate first-save path can never fire with an empty/
    /// stale slot. First edit always generates synchronously (worker
    /// never-saved sentinel); later edits within 250 ms coalesce into
    /// `autosave_snapshot_pending`, flushed from `update()`. Panel
    /// write-backs must land in `project_file` BEFORE calling this
    /// (T1248 §0.2) so the snapshot contains them.
    fn mark_dirty(&mut self) {
        self.dirty = true;
        // PREVIEW-AUDIO-P1 D4: the sole edit-tracking hook for the
        // programme preview — mark the loaded mix stale (it keeps
        // playing until the next play transition) and remember an
        // edit that landed while a render is in flight so its
        // success does not clear this flag (poll_programme_render).
        self.audio_programme_stale = true;
        if let Some(pending) = &mut self.audio_programme_pending {
            pending.edited_since_spawn = true;
        }
        if self.autosave_worker.is_some() && self.autosave_snapshot.is_some() {
            if self.autosave_snapshot_due() {
                self.refresh_autosave_snapshot();
            } else {
                self.autosave_snapshot_pending = true;
            }
        }
        if let Some(h) = &self.autosave_worker {
            h.mark_dirty();
        }
    }

    /// 250 ms coalesce predicate (T1250 §5): due when never snapshotted
    /// (first-ever edit — always generate, preserving the worker's
    /// immediate first-save sentinel) or the last snapshot is ≥250 ms old.
    fn autosave_snapshot_due(&self) -> bool {
        self.autosave_last_snapshot
            .map_or(true, |t| t.elapsed() >= Duration::from_millis(250))
    }

    /// Join the autosave worker (if any) and clear its slot/path state
    /// (T1250 §4). Idempotent and `None`-safe; the sole spawn site drops
    /// the old worker through here first.
    fn shutdown_autosave_worker(&mut self) {
        if let Some(h) = self.autosave_worker.take() {
            h.shutdown();
        }
        self.autosave_snapshot = None;
        self.autosave_path = None;
        self.autosave_snapshot_pending = false;
        self.autosave_last_snapshot = None;
        self.autosave_enabled_applied = None;
    }

    /// (Re)spawn the autosave worker for the current project (T1250 §4,
    /// §6.1/§6.2 — the only `spawn_autosave_worker` site). Gates: `None`
    /// without a typed model or with an empty project path (never spawn
    /// CWD-relative). The worker closure captures a fresh latest-wins
    /// `Arc<Mutex<Option<String>>>` slot + owned path; it locks only to
    /// clone the string out, then parses + writes on its own thread.
    /// Spawned regardless of `settings.autosave` (seeded via
    /// `set_enabled`): the enabled flag is the write-time gate and
    /// snapshot refresh runs while disabled (T1250 §4 rule iv).
    fn restart_autosave_worker(&mut self) {
        self.shutdown_autosave_worker(); // join old FIRST
        let Some(project) = &self.project else {
            return;
        };
        if project.path.as_os_str().is_empty() {
            return; // never spawn CWD-relative
        }
        if self.project_file.is_none() {
            return; // raw-value fallback is stale vs mirrors
        }
        let path = project.path.clone();
        let slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let worker_slot = Arc::clone(&slot);
        let worker_path = path.clone();
        let handle = crate::autosave::spawn_autosave_worker(
            move || {
                let snapshot = {
                    let guard = worker_slot
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    guard.clone()
                };
                let Some(snapshot) = snapshot else {
                    eprintln!("autosave: no snapshot available");
                    return Err("no autosave snapshot".to_string());
                };
                let value: Value = match serde_json::from_str(&snapshot) {
                    Ok(v) => v,
                    Err(e) => {
                        eprintln!("autosave: snapshot parse failed: {e}");
                        return Err(e.to_string());
                    }
                };
                crate::autosave::write_autosave_value(&worker_path, &value)
                    .map(|_| ())
                    .map_err(|e| {
                        eprintln!("autosave: write failed: {e}");
                        e
                    })
            },
            crate::autosave::DEFAULT_INTERVAL_SEC * 1000,
        );
        let enabled = self.settings.autosave;
        handle.set_enabled(enabled);
        self.autosave_enabled_applied = Some(enabled);
        self.autosave_worker = Some(handle);
        self.autosave_snapshot = Some(slot);
        self.autosave_path = Some(path);
    }

    /// Produce a fresh autosave snapshot string on the UI thread
    /// (T1250 §4/§5): `sync_typed_from_mirror` FIRST (mirror edits live
    /// outside `project_file` until then), then serialize into the
    /// latest-wins slot. No-op without slot/typed model; on serialize
    /// error the old slot value is kept (never panic).
    fn refresh_autosave_snapshot(&mut self) {
        if self.autosave_snapshot.is_none() || self.project_file.is_none() {
            return;
        }
        self.sync_typed_from_mirror();
        let snapshot = match &self.project_file {
            Some(f) => match serde_json::to_string(f) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("autosave: snapshot serialize failed: {e}");
                    return;
                }
            },
            None => return,
        };
        if let Some(slot) = &self.autosave_snapshot {
            let mut guard = slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            *guard = Some(snapshot);
        }
        self.autosave_last_snapshot = Some(Instant::now());
        self.autosave_snapshot_pending = false;
    }

    /// Welcome crash-recovery check (T1250 §8.1): gated on scan
    /// settlement + selected-path identity, so per-frame calls are cheap
    /// and a dismissed offer is not resurrected while the same row stays
    /// selected. `check_recovery` itself is forbidden per-frame by its
    /// docs (filesystem stats).
    fn poll_welcome_recovery(&mut self) {
        if !self.welcome.is_scanned() {
            return;
        }
        let Some(sel) = self.welcome.selected_project() else {
            self.welcome_recovery_checked_for = None;
            return;
        };
        if self.welcome_recovery_checked_for.as_deref() == Some(sel.path.as_path()) {
            return;
        }
        let path = sel.path.clone();
        self.welcome.check_recovery(&path);
        self.welcome_recovery_checked_for = Some(path);
    }

    /// Normalize a just-recovered project (T1250 §8.3): repoint
    /// `project.path` at the derived original, restart the worker the
    /// open just spawned (which pointed at the autosave file — otherwise
    /// later autosaves would target `*.autosave.autosave.oreel`), and
    /// delete the consumed autosave so it is not re-offered forever.
    fn normalize_recovered_project(&mut self, autosave_path: &std::path::Path) {
        let derived = recovered_project_path(autosave_path);
        if let Some(p) = &mut self.project {
            p.path = derived;
        }
        self.restart_autosave_worker();
        let _ = std::fs::remove_file(autosave_path);
    }

    fn composition_dims(&self) -> (u32, u32) {
        if let Some(f) = &self.project_file {
            let (w, h) = (f.project.settings.width, f.project.settings.height);
            if w > 0 && h > 0 && w <= u32::MAX as i64 && h <= u32::MAX as i64 {
                return (w as u32, h as u32);
            }
        }
        (1920, 1080)
    }

    // -- menus ---------------------------------------------------------

    fn menu_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("menu_bar").show(ctx, |ui| {
            egui::menu::bar(ui, |ui| {
                ui.menu_button(self.i18n.t("File", &[]), |ui| {
                    // T2190: Ctrl+N hint (chord in `app_shortcut_for`);
                    // the label-hint pattern is the T750 one below.
                    if ui
                        .button(format!("{}  Ctrl+N", self.i18n.t("New Project", &[])))
                        .clicked()
                    {
                        self.screen = welcome::AppScreen::Welcome;
                        self.welcome.refresh();
                        // T1250 §8.1: returning to Welcome re-checks recovery.
                        self.welcome_recovery_checked_for = None;
                        self.status_line =
                            "Choose a format or open a recent project.".to_string();
                    }
                    // T750: plain `ui.button` items have no shortcut-hint
                    // field in egui 0.29, so the chord is appended to the
                    // label text (after translation, so lookup is intact).
                    // T2251: on Android `open_project_dialog` is a
                    // cfg stub returning `None` (project_io.rs), so
                    // an enabled Open here would silently no-op;
                    // render it disabled with the reason instead
                    // (T2190 Cut/Copy/Paste pattern). Desktop
                    // branch below is unchanged.
                    #[cfg(not(target_os = "android"))]
                    {
                        if ui
                            .button(format!("{}  Ctrl+O", self.i18n.t("Open...", &[])))
                            .clicked()
                        {
                            if let Some(path) = project_io::open_project_dialog() {
                                self.open_project_path(path);
                            }
                        }
                    }
                    #[cfg(target_os = "android")]
                    {
                        ui.add_enabled(
                            false,
                            egui::Button::new(format!(
                                "{} (unavailable on Android)",
                                self.i18n.t("Open...", &[])
                            )),
                        )
                        .on_hover_text("File picker not available on Android yet");
                    }
                    if ui
                        .button(format!("{}  Ctrl+S", self.i18n.t("Save", &[])))
                        .clicked()
                    {
                        self.save_project();
                    }
                    if ui
                        .button(format!("{}  Ctrl+Shift+S", self.i18n.t("Save As...", &[])))
                        .clicked()
                    {
                        self.save_project_as_dialog();
                    }
                    ui.separator();
                    if ui
                        .button(format!("{}  Ctrl+E", self.i18n.t("Export MP4...", &[])))
                        .clicked()
                    {
                        self.open_export_dialog();
                    }
                    // T2303 (MIGRATION 1.9): import every supported
                    // media file in a picked folder into the pool
                    // (`project_io::pick_folder` + top-level scan);
                    // Android disables it like Open above (no rfd
                    // backend), desktop calls the blocking picker.
                    #[cfg(not(target_os = "android"))]
                    {
                        if ui
                            .button(self.i18n.t("Import Media Folder…", &[]))
                            .clicked()
                        {
                            self.import_media_folder();
                        }
                    }
                    #[cfg(target_os = "android")]
                    {
                        ui.add_enabled(
                            false,
                            egui::Button::new(format!(
                                "{} (unavailable on Android)",
                                self.i18n.t("Import Media Folder…", &[])
                            )),
                        )
                        .on_hover_text("File picker not available on Android yet");
                    }
                    // T1263 §B4: real cloud upload lives in the Share
                    // window (picker there); this item only opens it.
                    if ui.button(self.i18n.t("Share exported file…", &[])).clicked() {
                        self.share_open = true;
                    }
                    if ui.button(self.i18n.t("Settings", &[])).clicked() {
                        self.settings_open = true;
                    }
                    ui.separator();
                    if ui.button(self.i18n.t("Quit", &[])).clicked() {
                        // T619: route through the unsaved-changes guard
                        // instead of closing unconditionally.
                        self.request_close(ctx);
                    }
                });
                ui.menu_button(self.i18n.t("Edit", &[]), |ui| {
                    if ui
                        .add_enabled(
                            self.undo_stack.can_undo(),
                            egui::Button::new(format!("{}  Ctrl+Z", self.i18n.t("Undo", &[]))),
                        )
                        .clicked()
                    {
                        self.do_undo();
                    }
                    if ui
                        .add_enabled(
                            self.undo_stack.can_redo(),
                            egui::Button::new(format!(
                                "{}  Ctrl+Shift+Z / Ctrl+Y",
                                self.i18n.t("Redo", &[])
                            )),
                        )
                        .clicked()
                    {
                        self.do_redo();
                    }
                    ui.separator();
                    // T2190 (AUDIT-SHELL-1x 1.4): Cut/Copy/Paste are
                    // shown but DISABLED — honest follow-up, not fake
                    // actions. Evidence: no clip clipboard exists in
                    // `timeline.rs` or here (grep for
                    // `clipboard`/`fn cut|copy|paste` found none; the
                    // timeline docs note multi-clip edits over
                    // `selection_set` remain a follow-up). Wire these
                    // (plus Ctrl+X/C/V in `app_shortcut_for`) only
                    // once a real clip clipboard lands. No chord hint
                    // is shown, so the labels do not imply they work.
                    ui.add_enabled(
                        false,
                        egui::Button::new(format!(
                            "{} (unavailable)",
                            self.i18n.t("Cut", &[])
                        )),
                    );
                    ui.add_enabled(
                        false,
                        egui::Button::new(format!(
                            "{} (unavailable)",
                            self.i18n.t("Copy", &[])
                        )),
                    );
                    ui.add_enabled(
                        false,
                        egui::Button::new(format!(
                            "{} (unavailable)",
                            self.i18n.t("Paste", &[])
                        )),
                    );
                    // Select All (T2190): no dedicated `select_all`
                    // helper exists in `timeline.rs`, but its
                    // `SelectionSet` primitives do (`clear` +
                    // `extend_range`, the same set Shift-click
                    // extends) — composed in `select_all_clips`,
                    // shared with the Ctrl+A chord. Enabled only
                    // when the timeline has clips.
                    if ui
                        .add_enabled(
                            !self.timeline_clips.is_empty(),
                            egui::Button::new(format!(
                                "{}  Ctrl+A",
                                self.i18n.t("Select All", &[])
                            )),
                        )
                        .clicked()
                    {
                        self.select_all_clips();
                    }
                    ui.separator();
                    if ui.button(self.i18n.t("Add Text Clip", &[])).clicked() {
                        self.add_text_clip();
                    }
                });
                ui.menu_button(self.i18n.t("View", &[]), |ui| {
                    if ui.button(self.i18n.t("Zoom In", &[])).clicked() {
                        self.timeline_view.zoom_in();
                    }
                    if ui.button(self.i18n.t("Zoom Out", &[])).clicked() {
                        self.timeline_view.zoom_out();
                    }
                    if ui.button(self.i18n.t("Reset Zoom", &[])).clicked() {
                        self.timeline_view.reset_zoom();
                    }
                    ui.separator();
                    if ui.button(self.i18n.t("Voiceover", &[])).clicked() {
                        self.voiceover_open = true;
                    }
                    ui.separator();
                    if ui.button(self.i18n.t("Keyframes", &[])).clicked() {
                        self.keyframes_open = true;
                    }
                    if ui.button(self.i18n.t("Mixer", &[])).clicked() {
                        self.mixer_open = true;
                    }
                    if ui.button(self.i18n.t("Captions", &[])).clicked() {
                        self.captions_open = true;
                    }
                    if ui.button(self.i18n.t("Transcript", &[])).clicked() {
                        self.transcript_open = true;
                    }
                    if ui.button(self.i18n.t("Markers", &[])).clicked() {
                        self.markers_open = true;
                    }
                    if ui.button(self.i18n.t("Transitions", &[])).clicked() {
                        self.transitions_open = true;
                    }
                    if ui.button(self.i18n.t("Effects", &[])).clicked() {
                        self.effects_open = true;
                    }
                    if ui.button(self.i18n.t("Speed", &[])).clicked() {
                        self.speed_open = true;
                    }
                    if ui.button(self.i18n.t("Color", &[])).clicked() {
                        self.color_open = true;
                    }
                    if ui.button(self.i18n.t("AI Chat", &[])).clicked() {
                        self.ai_chat_open = true;
                    }
                    // T2190: Ctrl+J toggles (this item only opens).
                    if ui
                        .button(format!(
                            "{}  Ctrl+J",
                            self.i18n.t("Collaboration", &[])
                        ))
                        .clicked()
                    {
                        self.collab_open = true;
                    }
                    if ui.button(self.i18n.t("Share", &[])).clicked() {
                        self.share_open = true;
                    }
                    if ui.button(self.i18n.t("Render Cache", &[])).clicked() {
                        self.render_cache_open = true;
                    }
                    if ui.button(self.i18n.t("Templates", &[])).clicked() {
                        self.templates_open = true;
                    }
                    if ui.button(self.i18n.t("History", &[])).clicked() {
                        self.history_open = true;
                    }
                    if ui.button(self.i18n.t("Shapes", &[])).clicked() {
                        self.shapes_open = true;
                    }
                });
                ui.menu_button(self.i18n.t("Help", &[]), |ui| {
                    if ui.button(self.i18n.t("Keyboard Shortcuts", &[])).clicked() {
                        self.shortcuts_help_state.open = true;
                    }
                    if ui.button(self.i18n.t("Settings", &[])).clicked() {
                        self.settings_open = true;
                    }
                    ui.separator();
                    if ui.button(self.i18n.t("About OpenEditor", &[])).clicked() {
                        self.about_open = true;
                    }
                });
                // T709: cancel operates even with the export window
                // closed; the dialog window has its own Cancel button.
                if self.export_job_id.is_some()
                    && ui.button(self.i18n.t("Cancel export", &[])).clicked()
                {
                    self.cancel_export_job();
                }
                // Escape hatch from the welcome screen when a project is
                // already loaded (the welcome screen itself has no cancel).
                if self.screen.is_welcome()
                    && (self.project.is_some() || self.project_file.is_some())
                    && ui.button(self.i18n.t("Back to Editor", &[])).clicked()
                {
                    self.screen = welcome::AppScreen::Editor;
                }
                // T2245: `status_line` moved out of the menu bar into
                // the bottom status bar in `editor_ui` (audit finding
                // (d)) — rendering it here too would duplicate it.
                ui.separator();
                // T1403: pump stats as its own label beside the status
                // line (never overwriting `status_line`, which carries
                // transient action messages) — `Pump N.N fps` while the
                // pump is active, else `Grab`.
                ui.label(self.preview.pump_status_text());
                // T2289 (parity audit #4, top-bar identity cluster):
                // right-aligned project identity + Undo/Redo in this
                // same single menu row (no extra panel). The RTL
                // layout allocates from the right edge, so widgets
                // are added right-to-left: Redo (far right), Undo,
                // then the project name to their left. The name
                // reuses `project_display_name` (the
                // `sync_window_title` / T2245 status-bar derivation)
                // but shows the name only — `"{name}*"` while dirty,
                // no full `window_title` "— OpenEditor Native"
                // suffix; `None` (no project, e.g. a fresh Welcome)
                // shows nothing. Undo/Redo gating reuses the Edit
                // menu's exact predicates
                // (`undo_stack.can_undo()/can_redo()`) and actions
                // (`do_undo`/`do_redo`); text labels (not arrow
                // glyphs — font coverage unverified) with the
                // verified chords as tooltips (`app_shortcut_for`:
                // Ctrl+Z undo, Ctrl+Shift+Z / Ctrl+Y redo, matching
                // the Edit item hints).
                ui.with_layout(
                    egui::Layout::right_to_left(egui::Align::Center),
                    |ui| {
                        if ui
                            .add_enabled(
                                self.undo_stack.can_redo(),
                                egui::Button::new(self.i18n.t("Redo", &[])),
                            )
                            .on_hover_text("Ctrl+Shift+Z / Ctrl+Y")
                            .clicked()
                        {
                            self.do_redo();
                        }
                        if ui
                            .add_enabled(
                                self.undo_stack.can_undo(),
                                egui::Button::new(self.i18n.t("Undo", &[])),
                            )
                            .on_hover_text("Ctrl+Z")
                            .clicked()
                        {
                            self.do_undo();
                        }
                        if let Some(name) = self.project_display_name() {
                            let name = name.trim();
                            if !name.is_empty() {
                                ui.label(if self.dirty {
                                    format!("{name}*")
                                } else {
                                    name.to_owned()
                                });
                            }
                        }
                    },
                );
            });
        });
    }

    fn settings_window(&mut self, ctx: &egui::Context) {
        if !self.settings_open {
            return;
        }
        // Clone the translator so the closure does not borrow `self`
        // while `self.settings` is borrowed mutably.
        let translator = self.i18n.clone();
        let changed = settings::render_settings_window(
            ctx,
            &mut self.settings,
            &mut self.settings_open,
            |key: &str| translator.t(key, &[]),
        );
        if changed {
            let language = self.settings.language.clone();
            if language != self.i18n.locale() {
                self.i18n.set_locale(&language);
            }
            let _ = self.settings.save();
            // T2191: re-seed the render-cache panel from the just-
            // saved Settings (the settings window may have edited
            // `render_cache_dir` / `_max_bytes` / `_enabled`).
            self.apply_render_cache_settings();
            // T2239: same live twin-sync for the MCP path guard
            // (the settings window may have edited
            // `mcp_allowed_roots`); takes effect in the running
            // server without a restart.
            self.apply_mcp_allowed_roots();
        }
    }

    fn help_windows(&mut self, ctx: &egui::Context) {
        about::render_about_window(ctx, &mut self.about_open);
        // Scoped guard *after* the About call (HELP-CLONE-FIX-SPEC
        // §1.4 trap: a top-of-function guard would break About when
        // only `about_open` is set); mirrors the `settings_window`
        // guard. Settings runs before help in `update`, so a locale
        // switch in Settings is picked up by this borrow same-frame.
        if !self.shortcuts_help_state.open {
            return;
        }
        // `i18n` and `shortcuts_help_state` are disjoint fields
        // (edition 2021), so the closure can borrow `&self.i18n`
        // while `&mut self.shortcuts_help_state` is borrowed — no
        // clone needed (eliminates the 14,538-entry per-frame
        // clone). The stateful window fn (AUDIT-COLLAB-312, T1870)
        // replaces the `&mut bool` shim: `state.query` and
        // `state.tour` now persist across frames instead of the
        // shim recreating `HelpTourState` (and dropping the query)
        // every frame.
        let translator = &self.i18n;
        shortcuts_help::render_shortcuts_help_window_with(
            ctx,
            &mut self.shortcuts_help_state,
            &|key: &str| translator.t(key, &[]),
        );
    }

    /// Voiceover panel (T669 + T1315): toggled `egui::Window`
    /// hosting `crate::voiceover::render_voiceover_panel` (View menu
    /// sets `voiceover_open`). The panel owns intent, the app owns
    /// the device: a lazy `CpalCaptureBackend` is driven off
    /// prev→curr panel transitions after each render
    /// (`reconcile_voiceover`), the meter sampler reads
    /// `monitor_level()`, and a per-frame `stream_error` poll (step
    /// 3 below, before the early return) fails a dead stream
    /// honestly. Settings twin-sync (§5): Settings is the
    /// persistence mirror, the panel the runtime truth — copied in
    /// before render when not busy, clone-compared back + saved
    /// after. The `backend_wired` flag is probed once at backend
    /// creation (device presence is not record success; typed
    /// start/stop errors and the stream poll still surface).
    fn voiceover_window(&mut self, ctx: &egui::Context) {
        use crate::voiceover::VoiceoverState as S;
        // Per-frame sync before rendering: canonical transport
        // playhead and timeline content duration (transport duration —
        // set from the project in `rebuild_from_project` — widened by
        // the furthest clip end, as in `sync_typed_from_mirror`).
        self.voiceover.playhead_sec = self.transport.playhead_sec;
        let content_end = self
            .timeline_clips
            .iter()
            .map(|c| c.end_sec() as f64)
            .fold(0.0, f64::max);
        let duration = self.transport.duration_sec.max(content_end);
        self.voiceover.timeline_duration_sec = if duration.is_finite() && duration > 0.0 {
            duration
        } else {
            0.0
        };
        // Step 2 (T1315 §5): Settings -> panel, only when not busy
        // (Countdown/Recording/Saving freeze prefs). While
        // Monitoring the device copy is deferred (the stream is
        // pinned to its device; a change reopens it in reconcile).
        let busy = matches!(
            self.voiceover.state,
            S::Countdown { .. } | S::Recording { .. } | S::Saving { .. }
        );
        if !busy {
            if !self.voiceover.state.is_monitoring() {
                self.voiceover.set_device_name(
                    self.settings
                        .voiceover_device
                        .as_deref()
                        .unwrap_or(crate::voiceover::DEFAULT_DEVICE_NAME),
                );
            }
            self.voiceover
                .set_countdown_sec(self.settings.voiceover_countdown_sec);
            self.voiceover.prefs.muted_while_recording =
                self.settings.voiceover_muted_while_recording;
        }
        // Step 3 (T1315 §8.3): stream-error poll, before the early
        // return so a closed-panel recording still fails honestly.
        self.poll_voiceover_stream_error();
        if !self.voiceover_open {
            // Closed: `backend_wired` keeps its last probed value
            // instead of re-enumerating every frame (T1208).
            return;
        }
        // Step 5: snapshot for transition reconcile + twin-sync compare.
        let prev_state = self.voiceover.state.clone();
        let prev_prefs = self.voiceover.prefs.clone();
        let was_open = self.voiceover_open;
        // Step 6: lazy backend creation (probe + device refresh once).
        self.ensure_voiceover_backend();
        let mut open = self.voiceover_open;
        egui::Window::new(self.i18n.t("Voiceover", &[]))
            .id(egui::Id::new("openeditor.voiceover"))
            .open(&mut open)
            .show(ctx, |ui| {
                ui.label(crate::voiceover::default_device_summary());
                // Sampler closure (T1315 §4.3): disjoint-field borrow —
                // the closure immutably captures `voiceover_backend`
                // while `&mut voiceover` is borrowed (edition 2021).
                crate::voiceover::render_voiceover_panel(
                    ui,
                    &mut self.voiceover,
                    &|_elapsed_sec: f64| {
                        self.voiceover_backend
                            .as_ref()
                            .map(|b| b.monitor_level())
                            .unwrap_or(0.0)
                    },
                );
            });
        self.voiceover_open = open;
        // Step 8: drive the backend off panel transitions.
        self.reconcile_voiceover(&prev_state, &prev_prefs);
        // Step 9 (T1315 §5): panel -> settings clone-compare + save.
        let changed = prev_prefs.device_name != self.voiceover.prefs.device_name
            || prev_prefs.countdown_sec != self.voiceover.prefs.countdown_sec
            || prev_prefs.muted_while_recording != self.voiceover.prefs.muted_while_recording;
        if changed {
            self.settings
                .set_voiceover_device(self.voiceover.prefs.device_name.as_deref());
            self.settings
                .set_voiceover_countdown_sec(self.voiceover.prefs.countdown_sec);
            self.settings.set_voiceover_muted_while_recording(
                self.voiceover.prefs.muted_while_recording,
            );
            let _ = self.settings.save();
        }
        // Step 10 (T1315 §7.5): window-just-closed handling. Closing
        // releases a monitor/countdown but never a recording; the hot
        // mic is announced on `status_line`.
        if was_open && !open {
            match self.voiceover.state {
                S::Monitoring => {
                    self.voiceover_backend_cancel();
                    self.voiceover.stop_monitor();
                }
                S::Countdown { .. } => {
                    self.voiceover_backend_cancel();
                    self.voiceover.cancel();
                }
                S::Recording { .. } => {
                    self.status_line =
                        "Voiceover recording continues while the panel is closed".to_string();
                }
                _ => {}
            }
        }
    }

    /// Lazily create the cpal capture backend (T1315 §4.2): store
    /// the panel device, probe `backend_wired` once, and refresh
    /// the panel device list once. Called only while the voiceover
    /// window is open.
    fn ensure_voiceover_backend(&mut self) {
        if self.voiceover_backend.is_some() {
            return;
        }
        let mut backend = crate::voiceover::CpalCaptureBackend::new();
        backend.set_device_name(self.voiceover.prefs.device_name.as_deref());
        self.voiceover_backend = Some(backend);
        self.voiceover.backend_wired = crate::voiceover::backend_wired();
        if let Some(be) = &self.voiceover_backend {
            let _ = self.voiceover.refresh_devices(be);
        }
    }

    /// One dispatch for typed backend failures (T1315 §8): the panel
    /// keeps the error's Display text; `code()` survives only in the
    /// status line.
    fn voiceover_fail(&mut self, err: crate::voiceover::VoiceoverError) {
        self.set_status_error(format!("Voiceover failed ({}): {err}", err.code()));
        self.voiceover.fail_with(err);
    }

    /// Release the capture device (stop-monitor and cancel share the
    /// trait's `cancel`, a no-op when idle). No backend yet: no-op.
    fn voiceover_backend_cancel(&mut self) {
        use crate::voiceover::CaptureBackend as _;
        if let Some(be) = &mut self.voiceover_backend {
            be.cancel();
        }
    }

    /// Per-frame stream-error poll (T1315 §8.3): a dead/unplugged
    /// stream fails the take within one frame instead of presenting
    /// as a healthy recording. Non-consuming slot; `cancel()` clears
    /// it, so this cannot double-fire.
    fn poll_voiceover_stream_error(&mut self) {
        if !self.voiceover.state.is_meter_live() {
            return;
        }
        let msg = self
            .voiceover_backend
            .as_ref()
            .and_then(|b| crate::voiceover::recording_error_poll(b));
        if let Some(msg) = msg {
            self.voiceover_backend_cancel();
            let err = crate::voiceover::VoiceoverError::DeviceUnavailable(msg);
            self.voiceover_fail(err);
        }
    }

    /// Start monitoring on the backend (T1315 §4.4 helper,
    /// trait-direct so the typed error survives).
    fn voiceover_start_monitor(
        &mut self,
    ) -> Result<(), crate::voiceover::VoiceoverError> {
        use crate::voiceover::CaptureBackend as _;
        self.ensure_voiceover_backend();
        let device = self.voiceover.prefs.device_name.clone();
        let be = self.voiceover_backend.as_mut().expect("just ensured");
        be.set_device_name(device.as_deref());
        be.start_monitor(device.as_deref())
    }

    /// Start recording via the T1483 wrapper (device store + sticky
    /// output-path clear + directory assert + trait start). Errors
    /// are the typed error's Display string (the wrapper does not
    /// preserve `code()`; see the deviation note in the report).
    fn voiceover_start_recording(
        &mut self,
    ) -> Result<crate::voiceover::RecordingStart, String> {
        self.ensure_voiceover_backend();
        let device = self.voiceover.prefs.device_name.clone();
        let countdown = f64::from(self.voiceover.prefs.countdown_sec);
        let muted = self.voiceover.prefs.muted_while_recording;
        let dir = self.voiceover_output_dir();
        let be = self.voiceover_backend.as_mut().expect("just ensured");
        crate::voiceover::start_recording(be, device.as_deref(), &dir, countdown, muted)
    }

    /// Take output directory (T1315 §6): `<project dir>/voiceover`
    /// for a saved project, else the backend's temp default.
    fn voiceover_output_dir(&self) -> PathBuf {
        if let Some(project) = &self.project {
            if !project.path.as_os_str().is_empty() {
                if let Some(parent) = project.path.parent() {
                    if !parent.as_os_str().is_empty() {
                        return parent.join("voiceover");
                    }
                }
            }
        }
        std::env::temp_dir().join("openreel-voiceover")
    }

    /// Drive the backend off one frame's panel transitions
    /// (T1315 §4.4 table). Acting on transitions, not levels, plus
    /// the backend's own mode guards makes double-start impossible.
    fn reconcile_voiceover(
        &mut self,
        prev_state: &crate::voiceover::VoiceoverState,
        prev_prefs: &crate::voiceover::VoiceoverPrefs,
    ) {
        use crate::voiceover::VoiceoverState as S;
        let curr = self.voiceover.state.clone();
        // Stop intent: the panel's Stop button self-applies Fail with
        // the sentinel when `output_path` is unset (never set here).
        if matches!(&curr, S::Error { message } if message.as_str() == crate::voiceover::CAPTURE_NOT_WIRED_ERROR)
        {
            let backend_recording = self
                .voiceover_backend
                .as_ref()
                .is_some_and(|b| b.is_recording());
            let backend_monitoring = self
                .voiceover_backend
                .as_ref()
                .is_some_and(|b| b.is_monitoring());
            if backend_recording {
                self.voiceover_stop_flow();
            } else if backend_monitoring {
                // Stop clicked in the same frame the countdown
                // expired: the backend only ever warmed the monitor.
                self.voiceover_backend_cancel();
                self.voiceover
                    .fail("Recording stopped before it started");
            }
            // Neither: a genuine not-wired error; the panel stands.
            return;
        }
        let prev_idle_like =
            prev_state.is_idle() || prev_state.is_recorded() || prev_state.is_error();
        if curr.is_monitoring() && prev_idle_like {
            if let Err(err) = self.voiceover_start_monitor() {
                self.voiceover_backend_cancel();
                self.voiceover_fail(err);
            }
        } else if curr.is_countdown() && prev_idle_like {
            // Warm the monitor during the countdown so the meter is
            // live and `start_recording` reuses the stream gap-free.
            if let Err(err) = self.voiceover_start_monitor() {
                self.voiceover_backend_cancel();
                self.voiceover_fail(err);
            }
        } else if curr.is_recording() && !prev_state.is_recording() {
            self.voiceover_take_start_sec = match prev_state {
                S::Countdown { plan, .. } => plan.record_from_sec,
                _ => self.voiceover.playhead_sec,
            };
            match self.voiceover_start_recording() {
                Ok(start) => {
                    if start.muted_while_recording && self.transport.playing {
                        self.transport.pause();
                    }
                }
                Err(msg) => {
                    self.voiceover_backend_cancel();
                    self.set_status_error(format!("Voiceover failed: {msg}"));
                    self.voiceover.fail(msg);
                }
            }
        } else if curr.is_idle()
            && (prev_state.is_recording()
                || prev_state.is_countdown()
                || prev_state.is_monitoring())
        {
            // Cancel/Esc/Stop-check-off: release the device (deletes
            // any partial WAV).
            self.voiceover_backend_cancel();
        }
        // Device change while Monitoring reopens the stream on the
        // new device (T1315 §5).
        if curr.is_monitoring() && prev_prefs.device_name != self.voiceover.prefs.device_name {
            let monitoring = self
                .voiceover_backend
                .as_ref()
                .is_some_and(|b| b.is_monitoring());
            if monitoring {
                self.voiceover_backend_cancel();
                if let Err(err) = self.voiceover_start_monitor() {
                    self.voiceover_backend_cancel();
                    self.voiceover_fail(err);
                }
            }
        }
    }

    /// Stop-flow for a user Stop intent (T1315 §7.2): the panel sits
    /// in `Error{sentinel}`, the backend is still capturing. Poll
    /// the stream slot first so a truncated take can never slip
    /// through as `Ok`; otherwise stop, repair the state machine
    /// invisibly (Reset → Record → BeginSaving → Saved all happen
    /// between renders), import the take to the media pool during
    /// Saving, let the backend's duration/device win, and place the
    /// take on the timeline (`place_voiceover_take`, MIGRATION
    /// 3.9.1) so a recorded take lands at punch-In / the take-start
    /// playhead instead of only existing in the pool.
    fn voiceover_stop_flow(&mut self) {
        let stream_err = self
            .voiceover_backend
            .as_ref()
            .and_then(|b| crate::voiceover::recording_error_poll(b));
        if let Some(msg) = stream_err {
            self.voiceover_backend_cancel();
            let err = crate::voiceover::VoiceoverError::DeviceUnavailable(msg);
            self.voiceover_fail(err);
            return;
        }
        let stopped = match self.voiceover_backend.as_mut() {
            Some(be) => crate::voiceover::stop_recording(be),
            None => return, // unreachable: caller checked is_recording
        };
        match stopped {
            Ok(take) => {
                self.voiceover.reset(); // Error -> Idle
                self.voiceover.record(); // Idle -> Recording{0}
                self.voiceover
                    .begin_saving(PathBuf::from(take.path.as_str()), take.duration_sec);
                let id = self
                    .media_pool
                    .add_path(std::path::Path::new(&take.path));
                self.media_pool.request_probes();
                if let Some(stem) = std::path::Path::new(&take.path)
                    .file_stem()
                    .and_then(|s| s.to_str())
                {
                    if let Some(n) = crate::voiceover::parse_take_number(stem) {
                        self.media_pool
                            .rename_item(id, &crate::voiceover::take_name(n));
                    }
                }
                self.voiceover.finish_saving(); // Saving -> Recorded (+takes push)
                if let Some(last) = self.voiceover.takes.last_mut() {
                    last.device = take.device.clone();
                }
                let placed = self.place_voiceover_take(id, take.duration_sec);
                self.status_line = match placed {
                    Some(placement) => format!(
                        "Voiceover take recorded: {} ({:.1}s), placed on timeline at {:.2}s",
                        take.path, take.duration_sec, placement.start_sec
                    ),
                    None => format!(
                        "Voiceover take recorded: {} ({:.1}s) (not placed on timeline)",
                        take.path, take.duration_sec
                    ),
                };
            }
            Err(msg) => {
                // Backend already tore the stream down; WAV-writer /
                // zero-frame failures land here (T1085 F1.3/F5.1).
                self.set_status_error(format!("Voiceover failed: {msg}"));
                self.voiceover.fail(msg);
            }
        }
    }

    /// Place a finished voiceover take on the timeline (MIGRATION
    /// 3.9.1 app wiring for the lib helper in
    /// `voiceover::placement_for_take_with_settings`): geometry from
    /// the placement helper (punch-In when the panel punch gate is
    /// enabled, else the take-start playhead snapshot
    /// `voiceover_take_start_sec` recorded at Recording entry) and
    /// track choice from `voiceover::choose_take_track` with
    /// locked/occupied/non-audio tracks folded out of the usable
    /// mask, mirroring web `saveTake`/`chooseTakeTrack`
    /// (`voiceover-recorder.ts`): the `prefs.target_track` (else the
    /// selected clip's track), then an existing "Voice Over" track,
    /// then the last usable audio track; `None` creates a new audio
    /// track named "Voice Over"/"Voice Over 2"/... so a re-take
    /// stacks instead of overwriting. Writes the typed model clip +
    /// media item and the mirror clip (the `add_pool_item` ordering:
    /// model immediately, then mirror + `ClipMediaRef`, grow the
    /// transport, select, sync undo, `mark_dirty`). Returns the
    /// placement, or `None` (nothing created, project not dirtied)
    /// when the pool item is gone or the placement helper rejects
    /// the take (empty/invalid duration, malformed punch, or a
    /// start at/after a bounded timeline end).
    fn place_voiceover_take(
        &mut self,
        id: media_pool::MediaId,
        take_duration_sec: f64,
    ) -> Option<crate::voiceover::TakePlacement> {
        let mut item = self.media_pool.get(id).cloned()?;
        // A recorded take is audio by definition, whatever the pool
        // guessed from the backend's file extension.
        item.kind = media_pool::MediaKind::Audio;
        item.duration_sec = Some(take_duration_sec);
        let content_end = self
            .timeline_clips
            .iter()
            .map(|c| c.end_sec() as f64)
            .fold(0.0, f64::max);
        let timeline_len = self.transport.duration_sec.max(content_end);
        let placement = crate::voiceover::placement_for_take_with_settings(
            take_duration_sec,
            &self.voiceover.punch,
            self.voiceover_take_start_sec,
            timeline_len,
        )?;
        let start_sec = placement.start_sec;
        let end_sec = start_sec + placement.duration_sec;

        let track_count = match &self.project_file {
            Some(f) => f.project.timeline.tracks.len(),
            None => self
                .timeline_clips
                .iter()
                .map(|c| c.track + 1)
                .max()
                .unwrap_or(0),
        };
        let preferred = self.voiceover.prefs.target_track.or_else(|| {
            self.selected_clip
                .and_then(|idx| self.timeline_clips.get(idx))
                .map(|c| c.track)
        });
        let existing_voiceover_track = self.project_file.as_ref().and_then(|f| {
            f.project
                .timeline
                .tracks
                .iter()
                .position(|t| t.name == crate::voiceover::VOICE_OVER_TRACK_NAME)
        });
        let track_is_audio: Vec<bool> = (0..track_count)
            .map(|i| {
                let model_track = self
                    .project_file
                    .as_ref()
                    .and_then(|f| f.project.timeline.tracks.get(i));
                let is_audio = match model_track {
                    Some(t) => t.track_type == model::TrackType::Audio,
                    None => self.timeline_clips.iter().enumerate().any(|(clip_idx, c)| {
                        c.track == i
                            && self
                                .clip_media
                                .get(clip_idx)
                                .is_some_and(|m| m.kind == inspector::ClipKind::Audio)
                    }),
                };
                if !is_audio {
                    return false;
                }
                if model_track.is_some_and(|t| t.locked) {
                    return false;
                }
                // Occupied means a positive-length overlap of the
                // take range (touching edges stack fine); check
                // both the typed clips and the mirror (drag edits
                // may not be synced into the model yet).
                let model_occupied = model_track.is_some_and(|t| {
                    t.clips.iter().any(|c| {
                        start_sec < c.start_time + c.duration && c.start_time < end_sec
                    })
                });
                !model_occupied
                    && !self.timeline_clips.iter().any(|c| {
                        c.track == i
                            && start_sec < f64::from(c.end_sec())
                            && f64::from(c.start_sec) < end_sec
                    })
            })
            .collect();
        let chosen = crate::voiceover::choose_take_track(
            &track_is_audio,
            preferred,
            existing_voiceover_track,
        );
        let (track_idx, track_id) = match chosen {
            Some(idx) => {
                let track_id = self
                    .project_file
                    .as_ref()
                    .and_then(|f| f.project.timeline.tracks.get(idx))
                    .map(|t| t.id.clone())
                    .unwrap_or_else(|| format!("track-{}", idx + 1));
                (idx, track_id)
            }
            None => match &mut self.project_file {
                Some(f) => {
                    let idx = f.project.timeline.tracks.len();
                    // First free "Voice Over" name (web
                    // `nextVoiceTrackName`).
                    let mut name = crate::voiceover::VOICE_OVER_TRACK_NAME.to_string();
                    if f.project
                        .timeline
                        .tracks
                        .iter()
                        .any(|t| t.name == name)
                    {
                        for n in 2.. {
                            let candidate =
                                format!("{} {}", crate::voiceover::VOICE_OVER_TRACK_NAME, n);
                            if !f.project.timeline.tracks.iter().any(|t| t.name == candidate) {
                                name = candidate;
                                break;
                            }
                        }
                    }
                    let mut suffix = idx + 1;
                    let mut track_id = format!("track-{suffix}");
                    while f.project.timeline.tracks.iter().any(|t| t.id == track_id) {
                        suffix += 1;
                        track_id = format!("track-{suffix}");
                    }
                    f.project.timeline.tracks.push(empty_track(
                        track_id.clone(),
                        model::TrackType::Audio,
                        name,
                    ));
                    (idx, track_id)
                }
                None => (track_count, format!("track-{}", track_count + 1)),
            },
        };

        let model_media_id = format!("{id}");
        let mut clip_counter = self.timeline_clips.len() + 1;
        let model_clip_id = loop {
            let candidate = format!("clip-{model_media_id}-{clip_counter}");
            let taken = self.project_file.as_ref().is_some_and(|f| {
                f.project
                    .timeline
                    .tracks
                    .iter()
                    .flat_map(|t| t.clips.iter())
                    .any(|c| c.id == candidate)
            });
            if !taken {
                break candidate;
            }
            clip_counter += 1;
        };

        if let Some(f) = &mut self.project_file {
            if !f.project
                .media_library
                .items
                .iter()
                .any(|m| m.id == model_media_id)
            {
                let dims = (
                    f.project.settings.width.max(0) as u32,
                    f.project.settings.height.max(0) as u32,
                );
                let dims = if dims.0 > 0 && dims.1 > 0 {
                    dims
                } else {
                    (1920, 1080)
                };
                f.project
                    .media_library
                    .items
                    .push(model_media_item(&item, model_media_id.clone(), dims));
            }
            if track_idx < f.project.timeline.tracks.len() {
                // `placement.source_in_sec` is always 0.0 today
                // (placement truncates the take's tail, never its
                // head), matching `model_clip_for_pool`'s in-point.
                f.project.timeline.tracks[track_idx].clips.push(model_clip_for_pool(
                    model_clip_id.clone(),
                    model_media_id.clone(),
                    track_id.clone(),
                    item.name.clone(),
                    placement.start_sec,
                    placement.duration_sec,
                ));
            }
        }

        let idx = self.timeline_clips.len();
        self.timeline_clips.push(timeline::TimelineClip::new(
            track_idx,
            placement.start_sec as f32,
            placement.duration_sec as f32,
            item.name.clone(),
            color_for_kind(inspector::ClipKind::Audio),
        ));
        self.clip_media.push(ClipMediaRef {
            model_clip_id: Some(model_clip_id),
            model_media_id: Some(model_media_id),
            path: Some(item.path.clone()),
            kind: inspector::ClipKind::Audio,
            text_id: None,
        });

        let end = placement.start_sec + placement.duration_sec;
        if end > self.transport.duration_sec {
            self.transport.set_duration(end);
        }
        self.selected_clip = Some(idx);
        self.inspector_synced_to = None;
        self.reconcile_inspector();
        self.load_preview_for_selection(idx);
        self.sync_undo_clips_from_timeline();
        self.mark_dirty();
        Some(placement)
    }

    /// "+ Track" header action (T2278): append one new empty Video
    /// track to the typed project. Kind evidence (web): the plain
    /// "Track" item in `Timeline.tsx`'s `addTrackItems` calls
    /// `addTrack("video", undefined, { mode: "standard" })` (the
    /// other items are Dialogue/Music/Captions roles, likewise
    /// video-mode), so Video is the web default for a bare add-track.
    ///
    /// Mint follows the T2240 `place_voiceover_take` new-track
    /// branch above: `empty_track` pushed immediately on the typed
    /// model, then mirror sync + `mark_dirty` — here the
    /// clip/selection/preview steps drop out because no clip is
    /// created. The id comes from the canonical
    /// `project_io::fresh_id("track-video")` (the `project_io.rs`
    /// new-project mint), reminted on the vanishingly unlikely
    /// collision, and the name is the first free `"Video N"` so
    /// repeated adds stay unique. Mirror side:
    /// `ensure_track_headers` grows the per-track header state and
    /// the header name is seeded; `sync_undo_clips_from_timeline`
    /// keeps the undo mirror aligned exactly as at the tail of
    /// `place_voiceover_take`. `sync_typed_from_mirror` is
    /// deliberately not called: it only writes mirror clip timings
    /// back by model clip id and cannot create/prune tracks, and
    /// the typed push above already landed before `mark_dirty`
    /// (its autosave snapshot therefore contains the new track).
    ///
    /// Known painting limit (pre-existing, `timeline.rs`):
    /// `track_count(clips)` derives painted rows from clips, so an
    /// empty track paints its row once a clip lands on it; the
    /// typed track itself persists and saves immediately.
    ///
    /// Returns `false` (nothing created, not dirtied) with no typed
    /// project — the header button is also `add_enabled(false)`
    /// then. `blank()` has `project_file: None`, so headless tests
    /// seed `minimal_project_file` first (the take-test fixture).
    fn add_track_from_header(&mut self) -> bool {
        let (track_idx, name) = {
            let Some(f) = &mut self.project_file else {
                return false;
            };
            let track_idx = f.project.timeline.tracks.len();
            let mut n = f
                .project
                .timeline
                .tracks
                .iter()
                .filter(|t| t.track_type == model::TrackType::Video)
                .count()
                + 1;
            let mut name = format!("Video {n}");
            while f.project.timeline.tracks.iter().any(|t| t.name == name) {
                n += 1;
                name = format!("Video {n}");
            }
            let mut track_id = project_io::fresh_id("track-video");
            while f.project.timeline.tracks.iter().any(|t| t.id == track_id) {
                track_id = project_io::fresh_id("track-video");
            }
            f.project
                .timeline
                .tracks
                .push(empty_track(track_id, model::TrackType::Video, name.clone()));
            (track_idx, name)
        };
        self.timeline.ensure_track_headers(track_idx + 1);
        self.timeline.set_track_name(track_idx, name);
        self.sync_undo_clips_from_timeline();
        self.mark_dirty();
        self.status_line = "Added track".to_string();
        true
    }

    // -- panels (T757, following the voiceover window) -------------------

    /// Keyframes panel (T720/T757): toggled `egui::Window` (View menu)
    /// hosting `KeyframesPanelState::ui_clip_rows` for the selected
    /// mirror clip — the timeline-clip `keyframe_secs` bridge, whose
    /// rows re-derive from the clip every frame. A clicked row's seek
    /// target moves the transport playhead; add/delete edits mark
    /// the project dirty.
    ///
    /// Undo: no keyframe `Undoable` command exists yet, so keyframe
    /// edits are not undoable — TODO(T720) recording one needs a
    /// command type in `undo.rs` (outside this file). On an actual
    /// panel edit (the changed-detect below) only the selected clip
    /// is mirrored into the undo vec, so a subsequent undo/redo of
    /// other commands preserves the edit; there is deliberately no
    /// unconditional full-vec pre-sync here (UNDO-CLONE-COST-AUDIT
    /// finding #1: that cloned the whole timeline every frame the
    /// window was open, and baked in unrelated divergences).
    fn keyframes_window(&mut self, ctx: &egui::Context) {
        if !self.keyframes_open {
            return;
        }
        let selected = self.selected_clip;
        let playhead_sec = self.transport.playhead_sec as f32;
        let before_secs = selected
            .and_then(|idx| self.timeline_clips.get(idx))
            .map(|clip| clip.keyframe_secs.clone());
        let mut open = self.keyframes_open;
        let mut seek_target: Option<f32> = None;
        egui::Window::new(self.i18n.t("Keyframes", &[]))
            .id(egui::Id::new("openeditor.keyframes"))
            .open(&mut open)
            .show(ctx, |ui| match selected {
                Some(idx) if idx < self.timeline_clips.len() => {
                    let (start_sec, duration_sec) = {
                        let clip = &self.timeline_clips[idx];
                        (clip.start_sec, clip.duration_sec)
                    };
                    seek_target = self.keyframes_panel.ui_clip_rows(
                        ui,
                        start_sec,
                        duration_sec,
                        &mut self.timeline_clips[idx].keyframe_secs,
                        playhead_sec,
                    );
                }
                _ => {
                    ui.label("No clip selected");
                }
            });
        self.keyframes_open = open;
        if let Some(sec) = seek_target {
            self.transport.seek_clamped(sec as f64);
        }
        if let (Some(idx), Some(before)) = (selected, before_secs) {
            if self
                .timeline_clips
                .get(idx)
                .is_some_and(|clip| clip.keyframe_secs != before)
            {
                self.mark_dirty();
                // Single-clip mirror sync only (no single-clip sync
                // helper exists in `undo.rs`, so it is inlined here):
                // index-guarded clone of the edited clip into the
                // undo vec, wholesale fallback only when the mirror
                // is shorter than the live list (stale length).
                if let Some(clip) = self.timeline_clips.get(idx).cloned() {
                    if idx < self.undo_clips.borrow().len() {
                        self.undo_clips.borrow_mut()[idx] = clip;
                    } else {
                        *self.undo_clips.borrow_mut() = self.timeline_clips.clone();
                    }
                }
            }
        }
    }

    /// Instantaneous meter level of one mirror clip at the playhead
    /// (T2284): the clip's painted peak bucket under the playhead.
    ///
    /// Data source: `clip.peaks` — the whole-clip peaks attached in
    /// `rebuild_from_project` from `waveform::cached_peaks_for_media`
    /// (media-pool peaks at `TIMELINE_CLIP_PEAK_BUCKETS`), i.e. the
    /// same slice `peaks_for_clip_range` paints stretched across the
    /// clip rect. The bucket therefore maps by clip fraction, exactly
    /// like the paint: `crate::mixer::instant_level_at` over the
    /// clip-local time with `px_per_sec = peaks.len() / duration`
    /// (the mirror stores no source in/out points, so there is no
    /// truer mapping to take — the documented
    /// `peaks_for_clip_range` approximation). No peaks (`None` /
    /// empty) reads `0.0` — honest silence, never a level invented
    /// from clip volume. Before the clip start, at/past its end, and
    /// for any non-finite geometry, `instant_level_at` also reads
    /// `0.0`. Pure: `clip` is not mutated.
    fn timeline_clip_level_at(clip: &timeline::TimelineClip, playhead_sec: f64) -> f32 {
        let Some(peaks) = clip.peaks.as_deref() else {
            return 0.0;
        };
        let local_sec = playhead_sec - f64::from(clip.start_sec);
        let px_per_sec = peaks.len() as f64 / f64::from(clip.duration_sec);
        crate::mixer::instant_level_at(peaks, local_sec, px_per_sec)
    }

    /// Per-row instantaneous meter levels at the playhead (T2284):
    /// for each mixer row, the summed [`Self::timeline_clip_level_at`]
    /// of every clip on the row's model track
    /// (`row_track_indices[row]`, from `mixer_bindings[row].track_index`
    /// — mixer rows are audio-only, so this is NOT the row index as a
    /// model track index), clamped to `1.0` when overlapping clips
    /// sum past full scale. Rows flagged inaudible in
    /// `audible_rows` (mute/solo — see [`Self::poll_mixer_meters`])
    /// and rows with no sounding clip read `0.0`. Pure.
    fn mixer_levels_at_playhead(
        clips: &[timeline::TimelineClip],
        row_track_indices: &[usize],
        audible_rows: &[bool],
        playhead_sec: f64,
    ) -> Vec<f32> {
        let mut levels = vec![0.0f32; row_track_indices.len()];
        for clip in clips {
            let Some(row) = row_track_indices
                .iter()
                .position(|&track_index| track_index == clip.track)
            else {
                continue;
            };
            if !audible_rows.get(row).copied().unwrap_or(false) {
                continue;
            }
            levels[row] =
                (levels[row] + Self::timeline_clip_level_at(clip, playhead_sec)).min(1.0);
        }
        levels
    }

    /// Feed the mixer peak meters for this frame (T2284, finding
    /// T2277): sync `mixer_state.playhead_sec` from the transport
    /// (the automation lanes read it per row) and tick every row's
    /// `meter_level` once via `tick_all_meters`.
    ///
    /// Honesty rules: while playing, a row's instant level is the
    /// painted peak bucket at the playhead
    /// ([`Self::mixer_levels_at_playhead`]) or `0.0` when no clip
    /// with peaks sounds there — never faked from clip/track volume,
    /// and the fader gain is not applied either (the meter shows the
    /// source peak, matching the `tick_meters_from_peaks` contract;
    /// `master_peak_dbfs` applies the master gain after). Mute/solo
    /// are gated here because `TrackMixerState::tick_meter` has no
    /// audibility concept: an inaudible row ticks with `0.0` and
    /// decays. While paused every row ticks with `0.0` (an empty
    /// `levels` slice decays all rows in `tick_all_meters`), so the
    /// meters fall instead of freezing on the last frame.
    ///
    /// Ordering contract: callers must tick BEFORE any
    /// snapshot-compare of `mixer_state` (see `mixer_window`), so
    /// meter motion and the playhead sync never count as a panel
    /// edit (no write-back, no dirty). Never marks the project
    /// dirty itself.
    fn poll_mixer_meters(&mut self, dt_sec: f32) {
        if self.mixer_state.tracks.is_empty() {
            return;
        }
        let playhead_sec = self.transport.playhead_sec;
        self.mixer_state.set_playhead_sec(playhead_sec);
        let levels = if self.transport.playing {
            let any_solo = self.mixer_state.any_soloed();
            let audible_rows: Vec<bool> = self
                .mixer_state
                .tracks
                .iter()
                .map(|track| track.is_audible(any_solo))
                .collect();
            let row_track_indices: Vec<usize> = self
                .mixer_bindings
                .iter()
                .map(|binding| binding.track_index)
                .collect();
            Self::mixer_levels_at_playhead(
                &self.timeline_clips,
                &row_track_indices,
                &audible_rows,
                playhead_sec,
            )
        } else {
            Vec::new()
        };
        self.mixer_state.tick_all_meters(&levels, dt_sec);
    }

    /// Mixer panel (T727/T757): toggled window (View menu) hosting
    /// `render_mixer_panel`. Rows were rebuilt from the typed tracks
    /// in `rebuild_from_project`
    /// (`mixer_state_and_bindings_from_tracks`); when the panel
    /// changes the state, it is written back onto the typed tracks
    /// (`apply_mixer_state_to_tracks`, the same
    /// `project_file.as_mut()` access `sync_typed_from_mirror` uses)
    /// and the project is marked dirty. Gating the write-back on an
    /// actual change keeps merely opening the window from creating
    /// audio racks on tracks that have none. The master gain is
    /// seeded from `Timeline.master_audio_rack` in
    /// `rebuild_from_project` (`sync_master_from_timeline`) and
    /// written back in this gated block
    /// (`apply_master_to_timeline`).
    fn mixer_window(&mut self, ctx: &egui::Context) {
        if !self.mixer_open {
            return;
        }
        // T2284: tick the meters (and sync the stored playhead)
        // BEFORE the snapshot below, so meter motion never reads as
        // a panel edit (no write-back, no dirty) — see
        // `poll_mixer_meters`.
        let dt_sec = ctx.input(|i| i.predicted_dt);
        self.poll_mixer_meters(dt_sec);
        let before = self.mixer_state.clone();
        let mut open = self.mixer_open;
        egui::Window::new(self.i18n.t("Mixer", &[]))
            .id(egui::Id::new("openeditor.mixer"))
            .open(&mut open)
            .show(ctx, |ui| {
                crate::mixer::render_mixer_panel(ui, &mut self.mixer_state);
            });
        self.mixer_open = open;
        if self.mixer_state != before {
            // T1248 §0.2 / T1250 §5: write back FIRST, `mark_dirty`
            // SECOND — the autosave snapshot inside `mark_dirty` must
            // already contain this edit.
            let state = self.mixer_state.clone();
            let bindings = self.mixer_bindings.clone();
            {
                if let Some(f) = self.project_file.as_mut() {
                    crate::mixer::apply_mixer_state_to_tracks(
                        &state,
                        &bindings,
                        &mut f.project.timeline.tracks,
                    );
                    state.apply_master_to_timeline(&mut f.project.timeline);
                }
            }
            self.mark_dirty();
        }
    }

    /// Track-header toggle persistence (AUDIT-TIMELINE-34 G1, T1825):
    /// mirror one `TimelineOutcome::header_toggled` press from the
    /// timeline widget state into the typed model and the mixer
    /// panel, so M/S/Lock/Eye are no longer split-brain view state.
    ///
    /// Payload mapping (exact, not diff-based): the widget applies
    /// `toggle_track_header_button` to `TimelineState` BEFORE
    /// reporting `TrackHeaderPress { track, button }`, so the
    /// widget's current value for that one button is the new value.
    /// Only that button's model field is written — `Mute ->
    /// Track.muted` (from `track_muted`), `Solo -> Track.solo` (from
    /// `track_soloed`; `solo_safe` is untouched — the header has no
    /// solo-safe toggle), `Lock -> Track.locked` (from
    /// `track_locked`), `Eye -> Track.hidden` (from `track_hidden`;
    /// eye-on = visible = not hidden). The press (not a bare track
    /// index) is the parameter precisely so unrelated fields are
    /// never rewritten: an idx-only all-field sync would clobber a
    /// field whose other writer (e.g. the mixer panel for
    /// `muted`/`solo`) changed the model after the widget state last
    /// refreshed.
    ///
    /// Indexing: `press.track` is a TIMELINE track index and model
    /// `tracks[press.track]` is the same index (the
    /// `tracks.get(clip.track)` precedent at the text-clip apply
    /// sites). It is NOT a mixer row: mixer rows are audio-only, so
    /// the mixer mirror below resolves its row through
    /// `mixer_bindings[row].track_index == press.track` and never
    /// uses `press.track` as a row index.
    ///
    /// Mixer resync is targeted, NOT a wholesale
    /// `mixer_state_and_bindings_from_tracks` rebuild (that would
    /// reset the master limiter, the playhead and the T1735
    /// automation lanes/expanded flags): for Mute/Solo only the
    /// bound row's `muted`/`soloed` mirrors (and the binding
    /// snapshot's) are set from the model. Lock/Eye have no
    /// mixer-panel fields, so they touch no mixer row. A non-audio
    /// track has no mixer row — its model flags still sync (the
    /// header exists for every row); the mixer mirror is absent.
    ///
    /// Returns `true` and calls `mark_dirty` (after the model write,
    /// per §0.2) only when the model field actually changed; a
    /// repeat call with unchanged widget state is a no-op `false`.
    /// No typed project or an out-of-bounds `press.track` is a no-op
    /// `false`.
    pub(crate) fn sync_track_header_to_model(
        &mut self,
        press: timeline::TrackHeaderPress,
    ) -> bool {
        let track_idx = press.track;
        // Widget state is authoritative post-toggle for this button:
        // Mute/Solo read the timeline `track_mixer` mirrors, Lock/Eye
        // read the `track_locked`/`track_hidden` maps.
        let new_value = match press.button {
            timeline::TrackHeaderButton::Mute => self.timeline.track_muted(track_idx),
            timeline::TrackHeaderButton::Solo => self.timeline.track_soloed(track_idx),
            timeline::TrackHeaderButton::Lock => self.timeline.track_locked(track_idx),
            timeline::TrackHeaderButton::Eye => self.timeline.track_hidden(track_idx),
        };
        let mut changed = false;
        let mut model_muted_solo: Option<(bool, bool)> = None;
        if let Some(f) = self.project_file.as_mut() {
            if let Some(track) = f.project.timeline.tracks.get_mut(track_idx) {
                let slot = match press.button {
                    timeline::TrackHeaderButton::Mute => &mut track.muted,
                    timeline::TrackHeaderButton::Solo => &mut track.solo,
                    timeline::TrackHeaderButton::Lock => &mut track.locked,
                    timeline::TrackHeaderButton::Eye => &mut track.hidden,
                };
                if *slot != new_value {
                    *slot = new_value;
                    changed = true;
                }
                model_muted_solo = Some((track.muted, track.solo));
            }
        }
        if model_muted_solo.is_none() {
            // No typed project, or `press.track` is out of bounds
            // for the model tracks: no-op (and no dirty).
            return false;
        }
        if matches!(
            press.button,
            timeline::TrackHeaderButton::Mute | timeline::TrackHeaderButton::Solo
        ) {
            let (muted, soloed) = model_muted_solo.expect("checked above");
            if let Some(row) = self
                .mixer_bindings
                .iter()
                .position(|binding| binding.track_index == track_idx)
            {
                if let Some(row_state) = self.mixer_state.tracks.get_mut(row) {
                    row_state.muted = muted;
                    row_state.soloed = soloed;
                }
                if let Some(binding) = self.mixer_bindings.get_mut(row) {
                    binding.state.muted = muted;
                    binding.state.soloed = soloed;
                }
            }
        }
        if changed {
            self.mark_dirty();
        }
        changed
    }

    /// History panel (T1727, MIGRATION 3.4.15 partial): toggled
    /// window (View menu) hosting
    /// `crate::timeline_ops::render_history_panel` over the undo
    /// stack's combined entries
    /// (`CommandStack::history_entries`, T1657). Clicking a row
    /// requests a jump, applied after the render via
    /// `jump_to_history_index` — commands self-apply through their
    /// shared clips handle (no clips argument), so the app then
    /// copies the shared mirror back into `timeline_clips` exactly
    /// as `do_undo`/`do_redo` do, and marks dirty only when the
    /// jump actually landed.
    fn history_window(&mut self, ctx: &egui::Context) {
        if !self.history_open {
            return;
        }
        let entries = self.undo_stack.history_entries();
        let mut open = self.history_open;
        let mut jump_request: Option<usize> = None;
        egui::Window::new(self.i18n.t("History", &[]))
            .id(egui::Id::new("openeditor.history"))
            .open(&mut open)
            .show(ctx, |ui| {
                crate::timeline_ops::render_history_panel(ui, &entries, &mut jump_request);
            });
        self.history_open = open;
        if let Some(index) = jump_request {
            if self.undo_stack.jump_to_history_index(index) {
                self.timeline_clips = self.undo_clips.borrow().clone();
                // T1261 T4b: same text re-sync as `do_undo`/`do_redo`.
                for idx in 0..self.timeline_clips.len() {
                    self.sync_and_apply_text_clip_at(idx);
                }
                self.mark_dirty();
            }
        }
    }

    /// Display label for a caption export format in the file-row
    /// ComboBox (T2250). Pure.
    fn captions_export_label(format: crate::captions::CaptionFileFormat) -> &'static str {
        match format {
            crate::captions::CaptionFileFormat::Srt => "SRT",
            crate::captions::CaptionFileFormat::Vtt => "VTT",
            crate::captions::CaptionFileFormat::Ass => "ASS",
            crate::captions::CaptionFileFormat::Txt => "TXT",
        }
    }

    /// File extension for a caption export format (T2250), used by
    /// the save dialog's filter/default name and by
    /// `captions_export_path_for_format`. Pure.
    fn captions_export_extension(format: crate::captions::CaptionFileFormat) -> &'static str {
        match format {
            crate::captions::CaptionFileFormat::Srt => "srt",
            crate::captions::CaptionFileFormat::Vtt => "vtt",
            crate::captions::CaptionFileFormat::Ass => "ass",
            crate::captions::CaptionFileFormat::Txt => "txt",
        }
    }

    /// Default save-dialog file name for `format` (T2250):
    /// `"captions.<extension>"`. Pure.
    fn captions_export_default_name(format: crate::captions::CaptionFileFormat) -> String {
        format!("captions.{}", Self::captions_export_extension(format))
    }

    /// Path actually written for an export in `format` (T2250):
    /// `path` unchanged when its extension already matches `format`
    /// (ASCII case-insensitively), else `path` re-extensioned to the
    /// format's (a missing extension gains it, a mismatched one is
    /// replaced), so the written bytes always match the name's
    /// format. Pure; no I/O.
    fn captions_export_path_for_format(
        path: &std::path::Path,
        format: crate::captions::CaptionFileFormat,
    ) -> PathBuf {
        let extension = Self::captions_export_extension(format);
        let matches = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case(extension));
        if matches {
            path.to_path_buf()
        } else {
            path.with_extension(extension)
        }
    }

    /// Replace the captions panel's cues with the cues loaded from
    /// `path` (T2250, MIGRATION 3.8.6 / audit T2207 #4): dispatch is
    /// `crate::captions::cues_from_file` (SRT/VTT/ASS by extension;
    /// TXT is write-only there and rejected). On success the panel
    /// cues are REPLACED, the selection cleared (it indexed the old
    /// list), `changed` latched so `captions_window`'s existing
    /// `take_changed` write-back applies the imported cues to the
    /// typed model in the same pass (the `poll_transcribe` REPLACE
    /// path), and `pending_word_segments` cleared — measured words
    /// retained for a transcription do not match manually imported
    /// cues and must never attach to them. The status line reports
    /// the import count + path. On error nothing is replaced and
    /// the status line carries the loader's error verbatim; the
    /// same string is returned.
    fn import_captions_from_path(&mut self, path: &std::path::Path) -> Result<(), String> {
        let cues = crate::captions::cues_from_file(path).map_err(|err| {
            self.status_line = err.clone();
            err
        })?;
        let count = cues.len();
        self.captions_panel.cues = cues;
        self.captions_panel.selected = None;
        self.captions_panel.changed = true;
        self.pending_word_segments = None;
        self.status_line = format!("Imported {count} captions from {}", path.display());
        Ok(())
    }

    /// Write the captions panel's cues to `path` in `format`
    /// (T2250): `crate::captions::write_cues_file_with_format` (the
    /// explicit-format sibling of the extension-dispatching
    /// `write_cues_file`) at the extension-adjusted path from
    /// `captions_export_path_for_format`. The status line reports
    /// the export on success and the writer's error verbatim on
    /// failure; the same string is returned on error.
    fn export_captions_to_path(
        &mut self,
        path: &std::path::Path,
        format: crate::captions::CaptionFileFormat,
    ) -> Result<(), String> {
        let target = Self::captions_export_path_for_format(path, format);
        let count = self.captions_panel.cues.len();
        crate::captions::write_cues_file_with_format(&target, &self.captions_panel.cues, format)
            .map_err(|err| {
                self.status_line = err.clone();
                err
            })?;
        self.status_line = format!("Exported {count} captions to {}", target.display());
        Ok(())
    }

    /// Import… dialog (T2250): the native open picker over caption
    /// files (SRT/VTT/ASS), seeded from `settings.last_open_dir`
    /// (the welcome Browse pattern at the
    /// `pick_open_project_with_dir` call site) — the project picker
    /// itself is `.oreel`-filtered, so this mirrors the app-side
    /// rfd sites (LUT/share) directly, Android stub included. A
    /// pick feeds `import_captions_from_path`; a cancel leaves
    /// state untouched.
    fn pick_and_import_captions(&mut self) {
        #[cfg(not(target_os = "android"))]
        {
            let mut dialog = rfd::FileDialog::new()
                .set_title("Import captions")
                .add_filter("Caption files", &["srt", "vtt", "ass"]);
            if let Some(dir) = self
                .settings
                .last_open_dir
                .as_deref()
                .map(std::path::Path::new)
            {
                dialog = dialog.set_directory(dir);
            }
            if let Some(path) = dialog.pick_file() {
                let _ = self.import_captions_from_path(&path);
            }
        }
        #[cfg(target_os = "android")]
        {
            self.status_line = "File picker not available on Android yet".to_string();
        }
    }

    /// Import-media-folder dialog (T2303, MIGRATION 1.9): the
    /// native folder picker (`project_io::pick_folder`), seeded
    /// from `settings.last_open_dir` like the welcome Browse and
    /// captions import pickers. A picked folder is scanned by
    /// [`media_files_in_folder`] (top-level supported media only)
    /// and imported through the pool's own
    /// `add_paths` + `request_probes` — the same downstream path
    /// as the panel's pick-files import and OS drops, duplicates
    /// and unsupported types skipped by the pool. A cancel leaves
    /// state untouched; an empty scan says so honestly. Android
    /// keeps the stub status line (`pick_folder` has no rfd
    /// backend there; the menu item is disabled, this is the
    /// belt-and-braces path).
    #[cfg_attr(target_os = "android", allow(dead_code))] // picker stub there
    fn import_media_folder(&mut self) {
        #[cfg(not(target_os = "android"))]
        {
            let picked = crate::project_io::pick_folder(
                "Import media folder",
                self.settings
                    .last_open_dir
                    .as_deref()
                    .map(std::path::Path::new),
            );
            let Some(dir) = picked else {
                return;
            };
            let files = media_files_in_folder(&dir);
            if files.is_empty() {
                self.status_line = format!(
                    "No supported media files found in {}",
                    dir.display()
                );
                return;
            }
            let added = self.media_pool.add_paths(files);
            self.media_pool.request_probes();
            if added.is_empty() {
                self.status_line = format!(
                    "No new media imported from {} \
                     (only video/audio/image files are imported, and duplicates are skipped).",
                    dir.display()
                );
            } else {
                let names: Vec<String> = added
                    .iter()
                    .filter_map(|id| self.media_pool.get(*id))
                    .map(|item| item.name.clone())
                    .collect();
                self.status_line = format!(
                    "Imported {} media file(s) from {}: {}",
                    added.len(),
                    dir.display(),
                    names.join(", ")
                );
            }
        }
        #[cfg(target_os = "android")]
        {
            self.status_line = "File picker not available on Android yet".to_string();
        }
    }

    /// Export… dialog (T2250): the native save picker for the
    /// combo-chosen `captions_export_format` (filter + default name
    /// follow the format), seeded from `settings.last_open_dir`
    /// like the import picker. `project_io`'s save helpers are
    /// `.oreel`-project-specific, so this mirrors the export
    /// dialog's own rfd save site (`save_export_dialog_for_format`)
    /// instead, Android stub included. A pick feeds
    /// `export_captions_to_path`; a cancel leaves state untouched.
    fn pick_and_export_captions(&mut self) {
        #[cfg(not(target_os = "android"))]
        {
            let format = self.captions_export_format;
            let mut dialog = rfd::FileDialog::new()
                .set_title("Export captions")
                .add_filter(
                    Self::captions_export_label(format),
                    &[Self::captions_export_extension(format)],
                )
                .set_file_name(Self::captions_export_default_name(format));
            if let Some(dir) = self
                .settings
                .last_open_dir
                .as_deref()
                .map(std::path::Path::new)
            {
                dialog = dialog.set_directory(dir);
            }
            if let Some(path) = dialog.save_file() {
                let _ = self.export_captions_to_path(&path, format);
            }
        }
        #[cfg(target_os = "android")]
        {
            self.status_line = "File picker not available on Android yet".to_string();
        }
    }

    /// Captions panel (T757): toggled window hosting
    /// `render_captions_panel`, seeded from the project's subtitles
    /// in `rebuild_from_project`. A clicked cue seeks the transport.
    /// Edits write back via `apply_captions_to_model` on the panel's
    /// `take_changed` signal (T1248 §1), BEFORE `mark_dirty()` (§0.2).
    /// Queued style cards (`pending_style_cards`, T2229) write back in
    /// the same pass via `apply_pending_style_cards`.
    /// T2250: an app-side Import…/Export… file row (format ComboBox
    /// over `captions_export_format`, Export… disabled while the cue
    /// list is empty) renders above the lib-side panel — the panel
    /// owns only clipboard copy, file dialogs are app services. The
    /// row's clicks latch flags consumed after the render closure
    /// (`pick_and_import_captions` / `pick_and_export_captions`,
    /// before the `take_changed` pass), so an import replaces the
    /// cues + latches `changed` through this same write-back.
    fn captions_window(&mut self, ctx: &egui::Context) {
        if !self.captions_open {
            return;
        }
        let playhead_sec = self.transport.playhead_sec;
        let mut open = self.captions_open;
        let mut seek_target: Option<f64> = None;
        let mut import_captions = false;
        let mut export_captions = false;
        egui::Window::new(self.i18n.t("Captions", &[]))
            .id(egui::Id::new("openeditor.captions"))
            .open(&mut open)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if ui.button("Import…").clicked() {
                        import_captions = true;
                    }
                    egui::ComboBox::from_label("Caption format")
                        .selected_text(Self::captions_export_label(
                            self.captions_export_format,
                        ))
                        .show_ui(ui, |ui| {
                            for format in [
                                crate::captions::CaptionFileFormat::Srt,
                                crate::captions::CaptionFileFormat::Vtt,
                                crate::captions::CaptionFileFormat::Ass,
                                crate::captions::CaptionFileFormat::Txt,
                            ] {
                                ui.selectable_value(
                                    &mut self.captions_export_format,
                                    format,
                                    Self::captions_export_label(format),
                                );
                            }
                        });
                    if ui
                        .add_enabled(
                            !self.captions_panel.cues.is_empty(),
                            egui::Button::new("Export…"),
                        )
                        .clicked()
                    {
                        export_captions = true;
                    }
                });
                seek_target = crate::captions::render_captions_panel(
                    ui,
                    &mut self.captions_panel,
                    playhead_sec,
                );
            });
        self.captions_open = open;
        if let Some(sec) = seek_target {
            self.transport.seek_clamped(sec);
        }
        if import_captions {
            self.pick_and_import_captions();
        }
        if export_captions {
            self.pick_and_export_captions();
        }
        // T1248 §1.3 primary: `take_changed()` (verified present).
        // Apply BEFORE `mark_dirty()` (§0.2); with no typed project,
        // consume the signal, say so honestly, and do not dirty (§0.4).
        // T2229 (T2207 audit #3): pending style cards are an equally
        // valid trigger on their own. `apply_pending_style_cards`
        // (captions.rs) is a pure read returning how many model
        // subtitles it styled; the queue is cleared after consumption
        // (lib contract). Order matters: cue views carry no style
        // (`to_model` hard-codes `style: None`, `apply_to_model`
        // preserves the old style), so cards land AFTER
        // `apply_captions_to_model` materialises the subtitles —
        // appended cues included — never before it.
        let captions_changed = self.captions_panel.take_changed();
        let has_pending_style_cards =
            !self.captions_panel.pending_style_cards.is_empty();
        if captions_changed || has_pending_style_cards {
            let cues = self.captions_panel.cues.clone();
            // T2179 path (b): measured words retained by
            // `poll_transcribe` attach HERE, after
            // `apply_captions_to_model` materialises the model
            // subtitles (`project.timeline.subtitles`) the panel
            // views convert to — `CaptionCueView` has no `words`
            // field to carry them. Taken (consumed) on every
            // write-back attempt, including the no-project case
            // below, so stale measured words can never attach to a
            // later unrelated captions edit; later edits keep the
            // attached words via `apply_to_model`'s verbatim
            // preservation. Pairing is positional (cue order, set
            // in `poll_transcribe`), matching
            // `apply_captions_to_model`'s own index contract.
            // Taken only with a cue write-back: `poll_transcribe`
            // always latches `changed` alongside the retained words,
            // so a style-card-only pass must not drop them.
            let pending_words = if captions_changed {
                self.pending_word_segments.take()
            } else {
                None
            };
            let mut styled_subtitles = 0usize;
            let applied = {
                if let Some(f) = self.project_file.as_mut() {
                    if captions_changed {
                        crate::captions::apply_captions_to_model(&mut f.project, &cues);
                        if let Some(segments) = pending_words.as_deref() {
                            crate::transcript::apply_timed_words_to_subtitles(
                                &mut f.project.timeline.subtitles,
                                segments,
                            );
                        }
                    }
                    styled_subtitles = self
                        .captions_panel
                        .apply_pending_style_cards(&mut f.project.timeline.subtitles);
                    true
                } else {
                    false
                }
            };
            // Consumed on every write-back attempt (including the
            // no-project and out-of-bounds-only cases), so stale cards
            // can never restyle a later unrelated cue — same rationale
            // as the retained words above.
            self.captions_panel.clear_pending_style_cards();
            if applied {
                // Dirty once, only on an actual change: a cue edit, or
                // at least one subtitle actually styled. A queue whose
                // indices are all out of bounds styles nothing and,
                // with no cue change, stays clean.
                if captions_changed || styled_subtitles > 0 {
                    self.mark_dirty();
                }
            } else {
                self.status_line =
                    "Caption edits cannot be saved: no typed project open".to_string();
            }
        }
    }

    /// Transcript panel (T757): toggled window hosting
    /// `render_transcript_panel_with_playhead` (T1732 playhead sync:
    /// the active cue/word at the transport playhead is highlighted),
    /// seeded from the project's subtitles. A clicked word/cue header
    /// seeks the transport.
    /// The panel's Transcribe button latches
    /// `transcript_panel.transcribe_pending`; the worker is started
    /// here after the render (the render closure borrows
    /// `transcript_panel`, so no `&mut self` helper may run inside
    /// it) and results are polled in `update()` (`poll_transcribe`,
    /// T1293 §7.2). Word edits write back after the render via
    /// `write_back_transcript_edits_if_changed` (T2228 snapshot-compare
    /// — the render returns only a seek target, no changed signal).
    fn transcript_window(&mut self, ctx: &egui::Context) {
        if !self.transcript_open {
            return;
        }
        // T1732: playhead-sync highlight. Captured by value before the
        // render closure borrows the panel (same `self.transport.playhead_sec`
        // field pattern as `captions_window`/`markers_window` above).
        let playhead_sec = self.transport.playhead_sec;
        // T2228 (T2207 audit #1): snapshot the cues before the render
        // mutates `words` in place (word ops discard their results and
        // the render returns only `Option<f64>` seek — no changed
        // flag exists on `TranscriptPanelState`); the write-back
        // helper diffs after the render (markers/effects pattern).
        let cues_before = self.transcript_panel.cues.clone();
        let mut open = self.transcript_open;
        let mut seek_target: Option<f64> = None;
        egui::Window::new(self.i18n.t("Transcript", &[]))
            .id(egui::Id::new("openeditor.transcript"))
            .open(&mut open)
            .show(ctx, |ui| {
                seek_target = crate::transcript::render_transcript_panel_with_playhead(
                    ui,
                    &mut self.transcript_panel,
                    Some(playhead_sec),
                );
            });
        self.transcript_open = open;
        // T2228: persist any word edit made during the render above
        // (cue text refresh + captions mirror + model words; see the
        // helper). Runs before the worker start so a same-frame
        // Transcribe click cannot race the edit snapshot.
        self.write_back_transcript_edits_if_changed(&cues_before);
        // T1293 §7.2: the click latched `transcribe_pending` during
        // the render above; start the worker now (snapshots source +
        // settings by value). Results poll in `update()`.
        if self.transcript_panel.transcribe_pending && self.transcribe_rx.is_none() {
            self.start_transcribe_worker();
        }
        if let Some(sec) = seek_target {
            self.transport.seek_clamped(sec);
        }
    }

    /// Transcript word-edit write-back (T2228, T2207 audit #1):
    /// snapshot-compare `transcript_panel.cues` against the pre-render
    /// clone from `transcript_window`. The render fn
    /// (`render_transcript_panel_with_playhead`, transcript.rs) returns
    /// only `Option<f64>` (seek target) and the state has no changed
    /// flag — word ops mutate `cues[i].words` in place and discard
    /// their results — so, like `markers_window` / the T2155 effects
    /// write-back, the diff IS the signal. Returns `true` when a diff
    /// was written back. Pure no-op (returns `false`) when unchanged.
    ///
    /// On a diff, for each changed cue index only (untouched cues are
    /// never rewritten, so captions-panel-only edits to other cues
    /// cannot be clobbered by this panel's stale seed):
    /// - the transcript cue's `text` is refreshed from its words
    ///   (`words.join(" ")`; skipped for wordless cues, whose text is
    ///   their only content) — exports and the panel then agree with
    ///   the edited words;
    /// - the same fields mirror into `captions_panel.cues[i]` and
    ///   `captions_panel.changed` is latched, handing the text to the
    ///   existing captions write-back (`captions_window`'s
    ///   `take_changed` -> `apply_captions_to_model`);
    /// - with a typed project, the model subtitle at `i` gets the
    ///   refreshed text/times/speaker and the edited words as
    ///   `SubtitleWord`s (per-word `extra` preserved when the word
    ///   count did not change, e.g. a text edit or nudge; fresh empty
    ///   `extra` after a split/merge), then `mark_dirty()` — so the
    ///   edit survives `rebuild_from_project` re-seeding instead of
    ///   reverting to the model's preserved words. Without a typed
    ///   project nothing is dirtied (the captions mirror + latched
    ///   flag still ride the usual no-project captions path).
    ///
    /// Frame ordering (verified in `update()`/`editor_ui`):
    /// `poll_transcribe` runs first, then `captions_window`, then
    /// `transcript_window`. A transcript edit therefore latches
    /// `captions_panel.changed` AFTER this frame's captions pass, so
    /// the model `text` lands via `apply_captions_to_model` on the
    /// NEXT frame's captions pass (or next Captions open) — while the
    /// words/text written directly above are already in the model
    /// this frame, and `apply_to_model`'s verbatim word preservation
    /// means that later pass keeps them. `pending_word_segments` is
    /// never taken here: when an edit lands BEFORE the first captions
    /// apply (`pending == Some(..)`), the retained entry at the same
    /// index is patched to the edited words/text, so the index-paired
    /// `apply_timed_words_to_subtitles` attach in `captions_window`
    /// carries the edit instead of overwriting it with the measured
    /// pre-edit words (cue count/order are unchanged by word ops, so
    /// the pairing `word_segments_in_cue_order` established still
    /// holds). Post-write-back edits have `pending == None` (consumed
    /// at that write-back) and patch nothing.
    fn write_back_transcript_edits_if_changed(
        &mut self,
        before: &[crate::transcript::TranscriptCueView],
    ) -> bool {
        let changed: Vec<usize> = self
            .transcript_panel
            .cues
            .iter()
            .enumerate()
            .filter(|&(index, cue)| before.get(index) != Some(cue))
            .map(|(index, _cue)| index)
            .collect();
        if changed.is_empty() {
            return false;
        }
        // Refresh cue text from the edited words in place (the ops
        // touch only `words`; cue `text` is the caller's job), then
        // snapshot the edited cues so no borrow of the panel is held
        // across the captions/model writes below.
        for &index in &changed {
            if let Some(cue) = self.transcript_panel.cues.get_mut(index) {
                if !cue.words.is_empty() {
                    cue.text = cue
                        .words
                        .iter()
                        .map(|word| word.text.as_str())
                        .collect::<Vec<_>>()
                        .join(" ");
                }
            }
        }
        let edited: Vec<(usize, crate::transcript::TranscriptCueView)> = changed
            .iter()
            .filter_map(|&index| {
                self.transcript_panel
                    .cues
                    .get(index)
                    .map(|cue| (index, cue.clone()))
            })
            .collect();
        if edited.is_empty() {
            return false;
        }
        // Mirror into the captions panel (changed indices only) and
        // patch any retained measured words at the same index; latch
        // `changed` for the next captions write-back pass.
        for (index, cue) in &edited {
            if let Some(caption) = self.captions_panel.cues.get_mut(*index) {
                caption.start_sec = cue.start_sec;
                caption.end_sec = cue.end_sec;
                caption.text = cue.text.clone();
                caption.speaker = cue.speaker.clone();
            }
            if let Some(pending) = self.pending_word_segments.as_mut() {
                if let Some(entry) = pending.get_mut(*index) {
                    entry.segment.text = cue.text.clone();
                    entry.words = cue
                        .words
                        .iter()
                        .map(|word| (word.text.clone(), word.start_sec, word.end_sec))
                        .collect();
                }
            }
        }
        self.captions_panel.changed = true;
        // Persist text + words to the typed model now (before the
        // `mark_dirty` call, §0.2), so the edit is in the save/export
        // source even before the next captions pass re-applies text.
        let mut applied = false;
        if let Some(f) = self.project_file.as_mut() {
            for (index, cue) in &edited {
                if let Some(subtitle) = f.project.timeline.subtitles.get_mut(*index) {
                    subtitle.start_time = cue.start_sec;
                    subtitle.end_time = cue.end_sec;
                    subtitle.text = cue.text.clone();
                    subtitle.speaker = cue.speaker.clone();
                    if !cue.words.is_empty() {
                        let old_words = subtitle.words.take();
                        let same_len = matches!(&old_words, Some(old) if old.len() == cue.words.len());
                        subtitle.words = Some(
                            cue.words
                                .iter()
                                .enumerate()
                                .map(|(word_index, word)| {
                                    let extra = if same_len {
                                        old_words
                                            .as_ref()
                                            .and_then(|old| old.get(word_index))
                                            .map(|old| old.extra.clone())
                                            .unwrap_or_default()
                                    } else {
                                        BTreeMap::new()
                                    };
                                    model::SubtitleWord {
                                        text: word.text.clone(),
                                        start_time: word.start_sec,
                                        end_time: word.end_sec,
                                        extra,
                                    }
                                })
                                .collect(),
                        );
                    }
                    applied = true;
                }
            }
        }
        if applied {
            self.mark_dirty();
        }
        true
    }

    /// Markers panel (T757): toggled window hosting
    /// `render_markers_panel`, seeded from the project's markers.
    /// A clicked marker seeks the transport (clamped by the panel
    /// to the timeline duration). Edits write back via
    /// `apply_markers_to_project` (snapshot-compare, T1248 §2 — markers
    /// has no `take_changed`), BEFORE `mark_dirty()` (§0.2).
    ///
    /// Beat markers (T2100): after the markers panel, the same window
    /// hosts `crate::markers::render_beat_markers_section` on the typed
    /// project's `timeline.beat_markers` (`Option<Vec<...>>`, resolved
    /// with `get_or_insert_with(Vec::new)`), fed by
    /// `self.transport.playhead_sec` (above). The section mutates the
    /// typed vec in place during render (add/delete/sort), so the vec
    /// is cloned before the render and compared after it
    /// (`model::TimelineBeatMarker` derives `PartialEq`); a change calls
    /// `mark_dirty()` only when a typed project is present (the write
    /// already landed in the model before the dirty call, §0.2). With
    /// no typed project (mirror-only mode) the section is skipped and
    /// a weak "Beat markers need a project" label is shown instead —
    /// there is nowhere typed to persist beats.
    fn markers_window(&mut self, ctx: &egui::Context) {
        if !self.markers_open {
            return;
        }
        let playhead_sec = self.transport.playhead_sec;
        let duration_sec = self.export_duration_sec();
        let mut open = self.markers_open;
        let mut seek_target: Option<f64> = None;
        // T2100 snapshot of the typed beats vec, taken inside the
        // window closure (before `render_beat_markers_section`
        // sorts/mutates it in place); `None` = no typed project
        // (skip-label path below).
        let mut beats_before: Option<Vec<crate::markers::BeatMarker>> = None;
        egui::Window::new(self.i18n.t("Markers", &[]))
            .id(egui::Id::new("openeditor.markers"))
            .open(&mut open)
            .show(ctx, |ui| {
                seek_target = crate::markers::render_markers_panel(
                    ui,
                    &mut self.markers_panel,
                    playhead_sec,
                    duration_sec,
                );
                // T2100 beat-markers section (see fn docs): typed
                // projects only; mirror-only mode shows the skip label.
                match self.project_file.as_mut() {
                    Some(f) => {
                        let beats = f
                            .project
                            .timeline
                            .beat_markers
                            .get_or_insert_with(Vec::new);
                        beats_before = Some(beats.clone());
                        crate::markers::render_beat_markers_section(
                            ui,
                            beats,
                            playhead_sec,
                        );
                    }
                    None => {
                        ui.weak("Beat markers need a project");
                    }
                }
            });
        self.markers_open = open;
        if let Some(sec) = seek_target {
            self.transport.seek_clamped(sec);
        }
        // T2100: beats were mutated in place on the typed model during
        // the render above; dirty iff the post-render vec differs from
        // the pre-render clone (typed project present only — the
        // skip-label path leaves `beats_before` as `None`).
        if let Some(before) = beats_before.as_ref() {
            let changed = self
                .project_file
                .as_ref()
                .and_then(|f| f.project.timeline.beat_markers.as_ref())
                .map_or(false, |after| after != before);
            if changed {
                self.mark_dirty();
            }
        }
        // T1248 §2.3 snapshot method: compare the panel vec against the
        // last written-back snapshot (`markers_last_snapshot`, seeded in
        // `rebuild_from_project`). Apply BEFORE `mark_dirty()` (§0.2);
        // consume the snapshot either way so the §0.4 status does not
        // repeat every frame with no typed project.
        let current = self.markers_panel.markers.clone();
        if current != self.markers_last_snapshot {
            self.markers_last_snapshot = current.clone();
            let applied = {
                if let Some(f) = self.project_file.as_mut() {
                    crate::markers::apply_markers_to_project(&mut f.project, &current);
                    true
                } else {
                    false
                }
            };
            if applied {
                self.mark_dirty();
            } else {
                self.status_line =
                    "Marker edits cannot be saved: no typed project open".to_string();
            }
        }
    }

    /// Transitions panel (T757): toggled window hosting
    /// `render_transitions_panel`. The cut count is derived from the
    /// mirror clips on the selected clip's track (else the first
    /// clip's track): clips on that track minus one.
    ///
    /// T2303 (MIGRATION 3.6.4): panel state is seeded from the typed
    /// track's stored pair transitions — in `rebuild_from_project`
    /// (first track) and here whenever the derived panel track
    /// changes (`transitions_track`) — and edits write back to the
    /// typed track after the render via
    /// `write_back_transition_edits_if_changed` (the T2228
    /// snapshot-compare pattern; the render returns `()`).
    fn transitions_window(&mut self, ctx: &egui::Context) {
        if !self.transitions_open {
            return;
        }
        let track = self
            .selected_clip
            .and_then(|idx| self.timeline_clips.get(idx))
            .map(|clip| clip.track)
            .or_else(|| self.timeline_clips.first().map(|clip| clip.track));
        let cut_count = track
            .map(|track| {
                self.timeline_clips
                    .iter()
                    .filter(|clip| clip.track == track)
                    .count()
            })
            .unwrap_or(0)
            .saturating_sub(1);
        // T2303: reseed when the panel's track changed since the
        // state was last seeded, so stored kinds/durations show
        // (instead of materialized defaults) and edits land on the
        // track they were made against. Mirror-only mode (or a
        // track index the typed timeline does not have) reseeds to
        // the empty default. Runs before the snapshot below, so the
        // reseed itself never counts as an edit.
        if self.transitions_track != track {
            let seeded = track
                .and_then(|track_idx| {
                    self.project_file
                        .as_ref()
                        .and_then(|f| f.project.timeline.tracks.get(track_idx))
                })
                .map(|typed_track| {
                    crate::transitions::seed_transitions_state_from_track_cuts(
                        &crate::transitions::transition_cuts_from_track(typed_track),
                    )
                })
                .unwrap_or_default();
            self.transitions_state = seeded;
            self.transitions_track = track;
        }
        // T1371/T1694: label the panel with the current track before
        // rendering. Prefer the typed track's real name when a
        // project is open (the same `tracks.get(clip.track)` lookup
        // used for text clips), else `timeline::default_track_name`.
        let track_name = track.map(|track_idx| {
            self.project_file
                .as_ref()
                .and_then(|f| f.project.timeline.tracks.get(track_idx))
                .map(|typed_track| typed_track.name.clone())
                .filter(|name| !name.trim().is_empty())
                .unwrap_or_else(|| timeline::default_track_name(track_idx))
        });
        self.transitions_state.track_name = track_name;
        // T2303: snapshot the seeded cuts before the render mutates
        // them in place (the render returns `()`, no changed signal);
        // the write-back helper diffs after the render.
        let cuts_before = self.transitions_state.cuts.clone();
        let mut open = self.transitions_open;
        egui::Window::new(self.i18n.t("Transitions", &[]))
            .id(egui::Id::new("openeditor.transitions"))
            .open(&mut open)
            .show(ctx, |ui| {
                crate::transitions::render_transitions_panel(
                    ui,
                    &mut self.transitions_state,
                    cut_count,
                );
            });
        self.transitions_open = open;
        // T2303: persist any edit made during the render above.
        self.write_back_transition_edits_if_changed(&cuts_before, track);
    }

    /// Transitions-panel write-back (T2303, MIGRATION 3.6.4):
    /// snapshot-compare `transitions_state.cuts` against the
    /// pre-render clone from `transitions_window`. The render fn
    /// (`render_transitions_panel`, transitions.rs) returns `()` and
    /// the state has no changed flag — kind/duration edits mutate
    /// the cuts map in place — so, like `transcript_window` (T2228),
    /// the diff IS the signal. Returns `true` when at least one
    /// edited cut was applied to the typed track.
    ///
    /// Changed-cut selection: an index counts as edited when its
    /// post-render entry differs from the pre-render entry, EXCEPT
    /// pure materialization — the render's `sync_cut_count` inserts
    /// a default (`crossfade`, 1s) for every cut with none stored,
    /// and merely opening the panel must neither write those
    /// defaults onto the model nor dirty the project. (Explicitly
    /// re-picking the default crossfade on a previously unset cut
    /// is therefore also not written; every other kind/duration
    /// edit is.) Edits apply via the lib's upsert
    /// `apply_transition_cuts_to_track` on the typed track at
    /// `track` (the same mirror→typed index mapping the panel
    /// label uses), preserving unknown-kind/edge entries and
    /// existing ids/params. The panel has no remove-cut UI, so
    /// upsert-only is complete for its edits; stale pair entries
    /// for since-deleted clips are left untouched (they no longer
    /// match any consecutive pair). Apply precedes `mark_dirty()`
    /// (the §0.2 ordering); with no typed project open the edit is
    /// consumed with an honest status line and no dirty (§0.4),
    /// mirroring `captions_window`.
    fn write_back_transition_edits_if_changed(
        &mut self,
        before: &std::collections::BTreeMap<usize, crate::transitions::CutTransition>,
        track: Option<usize>,
    ) -> bool {
        let changed: Vec<(usize, crate::transitions::TransitionKind, f64)> = self
            .transitions_state
            .cuts
            .iter()
            .filter_map(|(&index, cut)| match before.get(index) {
                Some(previous) if previous == cut => None,
                // Pure materialization by the render's
                // `sync_cut_count` (see doc): not an edit.
                None if *cut == crate::transitions::CutTransition::default() => None,
                _ => Some((index, cut.kind, cut.duration_sec)),
            })
            .collect();
        if changed.is_empty() {
            return false;
        }
        let has_project = self.project_file.is_some();
        let applied = {
            match self.project_file.as_mut().and_then(|f| {
                track.and_then(|track_idx| f.project.timeline.tracks.get_mut(track_idx))
            }) {
                Some(typed_track) => crate::transitions::apply_transition_cuts_to_track(
                    typed_track,
                    &changed,
                ),
                None => 0,
            }
        };
        if applied > 0 {
            self.mark_dirty();
            true
        } else if !has_project {
            self.status_line =
                "Transition edits cannot be saved: no typed project open".to_string();
            false
        } else {
            false
        }
    }

    /// Effects panel (T757): toggled window hosting
    /// `render_effects_panel` over the shared `effect_state` (the
    /// color window edits the same state). `effect_state` is seeded
    /// per selected clip by `reconcile_inspector` (T2098) and consumed
    /// by the preview/export paths. `render_effects_panel` returns
    /// `()` (no changed signal), so per-clip write-back is the
    /// `update()` snapshot-compare around this window and
    /// `color_window` (T2155, `write_back_effects_if_changed`).
    fn effects_window(&mut self, ctx: &egui::Context) {
        if !self.effects_open {
            return;
        }
        let mut open = self.effects_open;
        egui::Window::new(self.i18n.t("Effects", &[]))
            .id(egui::Id::new("openeditor.effects"))
            .open(&mut open)
            .show(ctx, |ui| {
                crate::effects::render_effects_panel(ui, &mut self.effect_state);
            });
        self.effects_open = open;
    }

    /// Speed panel (T2244, MIGRATION 3.4.10 + 3.5.10): toggled window
    /// hosting `render_speed_panel` over `speed_state`. `speed_state`
    /// is seeded per selected clip by `reconcile_inspector` from the
    /// clip's `speed` / `reversed` / `pitch_correction` model fields
    /// (`speed_state_for_model_clip`, the T2098 effects pattern).
    /// `render_speed_panel` returns `()` (no changed signal), so
    /// per-clip write-back is the `update()` snapshot-compare around
    /// this window (T2155 pattern, `write_back_speed_if_changed`).
    /// Honest scope: this hosts the constant-rate panel only — ramp
    /// keys (`speed_keyframes`) keep their inspector summary section
    /// and are not edited here, and the timeline mirror's duration is
    /// not re-stretched (`timeline_ops::rate_stretch_clip` remains a
    /// separate seam; the mirror's `speed_rate` is not seeded from the
    /// model on rebuild today).
    fn speed_window(&mut self, ctx: &egui::Context) {
        if !self.speed_open {
            return;
        }
        let mut open = self.speed_open;
        egui::Window::new(self.i18n.t("Speed", &[]))
            .id(egui::Id::new("openeditor.speed"))
            .open(&mut open)
            .show(ctx, |ui| {
                crate::speed::render_speed_panel(ui, &mut self.speed_state);
            });
        self.speed_open = open;
    }

    /// Color panel (T757 + T1280 + T1658): toggled window hosting
    /// `render_color_panel_with_scopes_and_dimensions` over the
    /// shared `effect_state` plus the `color_wb` white-balance
    /// state; preset clicks apply to that state in place. The
    /// combined scopes section (rendered inside the wrapper, after
    /// the white-balance controls) is fed from the preview pane's
    /// retained frame (`PreviewPane::frame_rgba`, T1653); with no
    /// retained frame the window passes `(None, 0, 0)` so the panel
    /// renders the scopes placeholder.
    ///
    /// Limitation (honest label below): the preview pane has no
    /// white-balance seam yet — preview frames go through the ffmpeg
    /// effects chain (`set_effects`), so WB sliders do not affect the
    /// preview today. WB is a CPU grade (`apply_white_balance_to_frame`)
    /// earmarked for the export/stills follow-up; the sliders only
    /// edit panel state for now.
    ///
    /// LUT picker (T1978 mount of T1744): the section below renders
    /// `lut_picker` after the WB controls; its "Choose LUT file…"
    /// button is the app-side rfd dialog `color.rs` delegates to
    /// (the share-window pattern: `.cube` filter, Android stub),
    /// feeding the pick to `LutPickerState::set_selected_path`.
    /// Preview application of the picked LUT is the guarded apply
    /// in `central_preview_ui` (T2051).
    fn color_window(&mut self, ctx: &egui::Context) {
        if !self.color_open {
            return;
        }
        let mut open = self.color_open;
        egui::Window::new(self.i18n.t("Color", &[]))
            .id(egui::Id::new("openeditor.color"))
            .open(&mut open)
            .show(ctx, |ui| {
                // Bind the retained preview frame first (immutable
                // borrow of `self.preview`, no copy of the
                // full-size buffer) so the disjoint mutable borrows
                // of `effect_state`/`color_wb` below are accepted;
                // `None` maps to the scopes placeholder path.
                let (rgba, width, height) = match self.preview.frame_rgba() {
                    Some((bytes, width, height)) => (Some(bytes), width, height),
                    None => (None, 0, 0),
                };
                crate::color::render_color_panel_with_scopes_and_dimensions(
                    ui,
                    &mut self.effect_state,
                    &mut self.color_wb,
                    rgba,
                    width,
                    height,
                );
                ui.label(
                    egui::RichText::new(
                        "White balance is not applied to preview or export yet.",
                    )
                    .weak(),
                );
                ui.separator();
                // LUT picker (T1978 mount of T1744): `color.rs` opens
                // no dialog, so the app-side picker lives here,
                // mirroring the share-window rfd pattern (`pick_file`
                // + filter) with its Android cfg stub.
                #[cfg(not(target_os = "android"))]
                {
                    if ui.button("Choose LUT file…").clicked() {
                        let picked = rfd::FileDialog::new()
                            .set_title("Choose LUT file")
                            .add_filter("3D LUT (.cube)", &["cube"])
                            .pick_file();
                        if let Some(path) = picked {
                            // A load failure is stored in the
                            // picker's `error` and shown by the
                            // section rendered just below.
                            let _ = self.lut_picker.set_selected_path(path);
                        }
                    }
                }
                // T2251: rfd has no Android backend, so render the
                // picker disabled with the reason instead of an
                // enabled button that only explains itself after a
                // click (T2190 pattern). Desktop branch above is
                // unchanged.
                #[cfg(target_os = "android")]
                {
                    ui.add_enabled(
                        false,
                        egui::Button::new("Choose LUT file… (unavailable on Android)"),
                    )
                    .on_hover_text("File picker not available on Android yet");
                }
                crate::color::render_lut_picker_section(ui, &mut self.lut_picker);
            });
        self.color_open = open;
    }

    /// Typed model clip id for the selected mirror clip (T2155):
    /// the same identity resolution the T2098 effects seed in
    /// `reconcile_inspector` uses — selected mirror index ->
    /// `clip_media[idx].model_clip_id` — bounds-checked against
    /// `timeline_clips` exactly as the seed's early return (which
    /// owns clearing an out-of-range selection; this `&self` helper
    /// just yields `None`). Text clips (`text_id`, no track clip)
    /// and unlinked mirrors yield `None`.
    fn selected_model_clip_id(&self) -> Option<String> {
        let idx = self.selected_clip?;
        if idx >= self.timeline_clips.len() {
            return None;
        }
        self.clip_media
            .get(idx)
            .and_then(|meta| meta.model_clip_id.clone())
    }

    /// Per-clip effects write-back (T2155): persist the shared
    /// effects/color panel state (`effect_state`) into the selected
    /// typed clip's `model::Clip::effects`, returning whether a
    /// write landed.
    ///
    /// Change detection is two-layered, because
    /// `effects::render_effects_panel` and the color renderers
    /// sharing `effect_state`
    /// (`color::render_color_panel_with_scopes_and_dimensions`) all
    /// return `()` — no changed signal (verified in
    /// effects.rs/color.rs; their signatures are deliberately
    /// untouched, so the color window needs no second hook):
    /// `update()` snapshot-compares `effect_state` (`Clone` +
    /// `PartialEq`, effects.rs) before and after both windows and
    /// calls this only on a panel diff, and this helper then
    /// compares the canonical `model_effects_from_state` output for
    /// the panel state against the canonical output for the clip's
    /// currently stored state (`effect_state_for_clip`, the T2098
    /// seed source, compared ignoring ids via
    /// `model_effects_equal_ignoring_ids`) so a representation-only
    /// difference (grayscale vs saturation `-100`, or a
    /// fully-neutral `enabled` toggle, which the model cannot
    /// represent) never writes or dirties. On a real difference the
    /// clip's `effects` are replaced wholesale with
    /// `model_effects_from_state(&[self.effect_state.clone()])`,
    /// every empty id reminted via `project_io::fresh_id("effect")`
    /// (the `fresh_model_effect` contract — never persist an empty
    /// id), and only then `mark_dirty` (the T1248 §0.2
    /// autosave-snapshot ordering: the snapshot must already
    /// contain the edit).
    ///
    /// Identity resolution mirrors the T2098 seed exactly
    /// (`selected_model_clip_id`, then the same track-then-clip
    /// `id` find over `project_file` the seed's
    /// `effect_state_for_clip` uses). `false` — nothing written,
    /// no dirty — when there is no selection, no `model_clip_id`,
    /// no typed project, or no matching track clip. Honest limits:
    /// the wholesale replace drops stored effect kinds
    /// `EffectState` cannot represent (e.g. `"sepia"`) once a known
    /// field is edited, matching the seed's clobber semantics in
    /// reverse; unknown kinds alone (no panel edit of a known
    /// field) compare equal above and are preserved.
    pub(crate) fn write_back_effects_if_changed(&mut self) -> bool {
        let Some(clip_id) = self.selected_model_clip_id() else {
            return false;
        };
        let existing_state = match self.project_file.as_ref() {
            Some(file) => {
                crate::effects::effect_state_for_clip(file, &clip_id)
                    .unwrap_or_default()
            }
            None => return false,
        };
        let mut fresh = crate::effects::model_effects_from_state(
            std::slice::from_ref(&self.effect_state),
        );
        let canonical_existing = crate::effects::model_effects_from_state(
            std::slice::from_ref(&existing_state),
        );
        if model_effects_equal_ignoring_ids(&fresh, &canonical_existing) {
            return false;
        }
        for effect in &mut fresh {
            if effect.id.is_empty() {
                effect.id = project_io::fresh_id("effect");
            }
        }
        let Some(file) = self.project_file.as_mut() else {
            return false;
        };
        let mut written = false;
        for track in &mut file.project.timeline.tracks {
            for clip in &mut track.clips {
                if clip.id == clip_id {
                    clip.effects = std::mem::take(&mut fresh);
                    written = true;
                    break;
                }
            }
            if written {
                break;
            }
        }
        if !written {
            return false;
        }
        self.mark_dirty();
        true
    }

    /// Per-clip speed write-back (T2244, MIGRATION 3.4.10 + 3.5.10):
    /// persist the speed panel state (`speed_state`) into the selected
    /// typed clip's `speed` / `reversed` / `pitch_correction` model
    /// fields, returning whether a write landed.
    ///
    /// Change detection mirrors the T2155 effects write-back:
    /// `render_speed_panel` returns `()` (no changed signal), so
    /// `update()` snapshot-compares `speed_state` before and after
    /// `speed_window` and calls this only on a panel diff; this helper
    /// then compares the panel state (sanitized — the panel sanitizes
    /// in place during render, and direct field writes in tests get
    /// the same clamp) against the canonical seeded state for the
    /// clip's currently stored fields (`speed_state_for_model_clip`,
    /// the seed source), so a representation-only difference (`None`
    /// vs the neutral `Some(1.0)` / `Some(false)` / `Some(true)`
    /// spelling, or an out-of-range stored rate vs its clamped seed)
    /// never writes or dirties. Both sides pass through
    /// `SpeedState::new`/`sanitize` clamping and the fields are plain
    /// `f64`/`bool`s, so exact `PartialEq` is sound here (unlike the
    /// effects JSON round-trip, no tolerance is needed). On a real
    /// difference the three model fields are replaced wholesale with
    /// `Some(..)` spellings of the panel state, and only then
    /// `mark_dirty` (the T1248 §0.2 autosave-snapshot ordering: the
    /// snapshot must already contain the edit). Only those three
    /// fields are written — `speed_keyframes` and every other field
    /// are untouched.
    ///
    /// Identity resolution mirrors the T2098 seed exactly
    /// (`selected_model_clip_id`, then the same track-then-clip `id`
    /// find over `project_file`). `false` — nothing written, no
    /// dirty — when there is no selection, no `model_clip_id`, no
    /// typed project, or no matching track clip.
    pub(crate) fn write_back_speed_if_changed(&mut self) -> bool {
        let Some(clip_id) = self.selected_model_clip_id() else {
            return false;
        };
        let mut panel_state = self.speed_state;
        panel_state.sanitize();
        let existing_state = match self.project_file.as_ref() {
            Some(file) => file
                .project
                .timeline
                .tracks
                .iter()
                .flat_map(|track| track.clips.iter())
                .find(|clip| clip.id == clip_id)
                .map(speed_state_for_model_clip),
            None => None,
        };
        let Some(existing_state) = existing_state else {
            return false;
        };
        if panel_state == existing_state {
            return false;
        }
        let Some(file) = self.project_file.as_mut() else {
            return false;
        };
        let mut written = false;
        for track in &mut file.project.timeline.tracks {
            for clip in &mut track.clips {
                if clip.id == clip_id {
                    clip.speed = Some(panel_state.rate);
                    clip.reversed = Some(panel_state.reverse);
                    clip.pitch_correction = Some(panel_state.pitch_correction);
                    written = true;
                    break;
                }
            }
            if written {
                break;
            }
        }
        if !written {
            return false;
        }
        self.mark_dirty();
        true
    }

    /// AI chat panel (T757 + T1209/T1300/T1490): toggled window
    /// hosting `show_ai_chat` plus the AI settings section
    /// (`show_ai_settings`, hosted below the chat per sequence
    /// §S12-AI — it was previously unhosted). Panel Send records a
    /// worker-send request (`send_mode = Worker`); the request is
    /// drained after render and spawned on the reply worker with a
    /// backend built from a fresh keychain fetch.
    fn ai_chat_window(&mut self, ctx: &egui::Context) {
        // Poll BEFORE the open check so a reply lands (and pending
        // clears) even while the window is closed; the cheap
        // presence-bool mirror keeps the chat header honest after
        // settings-panel set/forget in the same frame.
        self.ai_worker.poll(&mut self.ai_chat_state);
        self.ai_chat_state.api_key_set = self.ai_settings.api_key_set;
        if !self.ai_chat_open {
            return;
        }
        let mut open = self.ai_chat_open;
        egui::Window::new(self.i18n.t("AI Chat", &[]))
            .id(egui::Id::new("openeditor.ai-chat"))
            .open(&mut open)
            .show(ctx, |ui| {
                crate::ai_chat::show_ai_chat(ui, &mut self.ai_chat_state);
                ui.separator();
                // AI settings section (T1362 panel state): provider/
                // model/key fields; persistence of the non-secret
                // fields is the ai_settings owner's follow-up.
                let _ = crate::ai_settings::show_ai_settings(
                    ui,
                    &mut self.ai_settings,
                    &mut self.ai_panel,
                );
            });
        self.ai_chat_open = open;
        // Drain the panel's send request AFTER render (T1490): the
        // draft is still intact at this point; spawning consumes it.
        if self.ai_chat_state.take_send_requested() {
            self.spawn_ai_send_from_draft();
        }
    }

    /// Build a backend from a fresh keychain fetch and spawn the
    /// pending chat send (T1490 drain step): on the UI thread at
    /// construction only — the backend (owning the key) moves to the
    /// worker thread, the keychain is never touched off-UI. A
    /// keychain `Err` surfaces via `ai_chat_state.ai_error` with the
    /// draft intact and nothing spawned; `Ok(false)` (already
    /// pending) likewise leaves state untouched.
    fn spawn_ai_send_from_draft(&mut self) {
        let key = match crate::ai_keychain::load_ai_key(&self.ai_keychain) {
            Ok(key) => key,
            Err(message) => {
                self.ai_chat_state.ai_error = Some(message);
                return;
            }
        };
        let backend =
            crate::ai_http::HttpAiBackend::from_settings(&self.ai_settings, key);
        match self
            .ai_worker
            .spawn_send_from_state(&mut self.ai_chat_state, backend)
        {
            Ok(_) => {}
            Err(error) => {
                self.ai_chat_state.ai_error = Some(error.to_string());
            }
        }
    }

    /// Collaboration presence panel (T757): toggled window hosting
    /// `show_presence_panel` over `collab_session.state` (T1263 §A5).
    /// The panel's button still drives the stub `toggle_connect()` on
    /// that state; this fn snapshots connected/URL/error before the
    /// render and reconciles the stub transitions into real transport
    /// connect/disconnect afterwards (`collab_after_panel`). Closing
    /// the window does NOT disconnect (session lives in app state).
    fn collab_window(&mut self, ctx: &egui::Context) {
        if !self.collab_open {
            return;
        }
        let was_connected = self.collab_session.state.connected;
        let was_url = self.collab_session.state.server_url.clone();
        let was_error = self.collab_session.state.error.clone();
        let mut open = self.collab_open;
        egui::Window::new(self.i18n.t("Collaboration", &[]))
            .id(egui::Id::new("openeditor.collaboration"))
            .open(&mut open)
            .show(ctx, |ui| {
                crate::collab::show_presence_panel(ui, &mut self.collab_session.state);
            });
        self.collab_open = open;
        self.collab_after_panel(was_connected, was_url, was_error);
    }

    /// Reconcile one frame of stub-panel transitions into the real
    /// session (T1263 §A5; ctx-free so blank-harness tests can drive
    /// it). The stub toggle is deterministic (`false→true` only with a
    /// URL, `true→false` on click or URL-clear), so transitions are
    /// unambiguous. Deviation from the spec snippet: a fresh stub
    /// error (e.g. Connect with no URL records
    /// `CLOUD_NOT_CONFIGURED` while staying disconnected) is surfaced
    /// on `status_line` here — `poll_collab`'s before-pump snapshot
    /// next frame would miss it (the error already exists by then).
    fn collab_after_panel(
        &mut self,
        was_connected: bool,
        was_url: Option<String>,
        was_error: Option<String>,
    ) {
        let now_connected = self.collab_session.state.connected;
        let now_url = self.collab_session.state.server_url.clone();
        if was_connected && !now_connected {
            // Panel Disconnect click, or URL field cleared
            // (`set_server_url(None)` drops `connected`).
            self.collab_disconnect(true);
        } else if !was_connected && now_connected {
            // Stub toggle just flipped fake-connected ⇒ Connect pressed.
            self.collab_connect();
        } else if was_connected && now_connected && now_url != was_url && now_url.is_some() {
            // URL edited mid-session: leave old room, join the new one.
            self.collab_disconnect(false);
            self.collab_connect();
        } else if !self.collab_active
            && was_error != self.collab_session.state.error
        {
            // Fresh stub error with no transition above (no-URL Connect).
            if let Some(error) = self.collab_session.state.error.clone() {
                self.set_status_error(format!("Collaboration: {error}"));
            }
        }
        // !was && !now with no new error: no click, nothing to do.
    }

    /// Hello identity from the session's self participant (T1263 §A4).
    /// Key stays blank in P0 wiring (no invite-key source exists in the
    /// app): a keyed room answers forbidden/4403 and the error surfaces
    /// honestly instead of a fake join.
    fn collab_identity(&self) -> crate::collab::CollabIdentity {
        let me = self
            .collab_session
            .state
            .self_participant()
            .cloned()
            .unwrap_or_else(|| {
                crate::collab::Participant::with_default_color("Unknown", true)
            });
        crate::collab::CollabIdentity::new(
            &self.collab_client_id,
            "",
            &me.name,
            &me.color,
        )
    }

    /// Start a real WebSocket session to the panel's server URL
    /// (T1263 §A5). Fresh transport per connect with identity preset
    /// pre-connect (dropping the old boxed transport disconnects its
    /// worker). A bare origin (no path after the authority) gets an
    /// honest full-room-URL message instead of the transport's
    /// misleading `NotConfigured` ("cloud not configured"). Never
    /// feeds `welcome.seq` back as `lastSeq` — the transport owns seq
    /// handling (`hello_frame` always sends `lastSeq:null`, §A9.4).
    fn collab_connect(&mut self) {
        let Some(url) = self.collab_session.state.server_url.clone() else {
            self.collab_session.state.connected = false;
            self.set_status_error(format!(
                "Collaboration: {}",
                crate::collab::CLOUD_NOT_CONFIGURED
            ));
            return;
        };
        let after_scheme = url.split_once("://").map(|(_, rest)| rest).unwrap_or("");
        if !after_scheme.contains('/') {
            self.collab_session.state.connected = false;
            self.set_status_error(
                "Collaboration needs a full room URL \
                ending /v1/collab/rooms/<room>/ws"
                    .to_string(),
            );
            return;
        }
        if self.collab_session.state.self_participant().is_none() {
            self.collab_session.state.add_participant(
                crate::collab::Participant::with_default_color("Unknown", true),
            );
        }
        let identity = self.collab_identity();
        self.collab_session.transport = Box::new(
            crate::collab::WebSocketTransport::new().with_identity(identity),
        );
        match self.collab_session.connect(&url) {
            Ok(()) => {
                self.collab_active = true;
                self.collab_last_presence_at = None;
                // Not "connected" yet: worker flips live only on welcome.
                self.status_line = "Collaboration connecting…".to_string();
            }
            Err(error) => {
                self.collab_active = false;
                self.set_status_error(format!("Collaboration: {error}"));
            }
        }
    }

    /// Disconnect the collab session (T1263 §A5/A8): transport down,
    /// remote participants dropped by the session, `collab_active`
    /// cleared. Self participant + URL are kept (session semantics).
    fn collab_disconnect(&mut self, announce: bool) {
        self.collab_session.disconnect();
        self.collab_active = false;
        self.collab_last_presence_at = None;
        if announce {
            self.status_line = "Collaboration disconnected".to_string();
        }
    }

    /// Per-frame collab drain (T1263 §A6) — in `update()` beside
    /// `poll_waveform`, NOT inside `collab_window` (a closed window
    /// must not freeze peer/error updates). `pump()` applies events
    /// into `session.state` and re-syncs `connected`.
    fn poll_collab(&mut self, ctx: &egui::Context) {
        let had_error = self.collab_session.state.error.is_some();
        let was_connected = self.collab_session.state.connected;
        let events = self.collab_session.pump();

        // Sticky-error integrator duty (§A9.6): a later success
        // (welcome arrived) clears the recorded error once.
        if !was_connected && self.collab_session.state.connected {
            self.collab_session.state.error = None;
            if self.collab_active {
                self.status_line = "Collaboration connected".to_string();
            }
        }
        // Surface each *new* async error exactly once on the status line
        // (the panel also shows it in red when open). Pre-existing
        // errors were already surfaced by `collab_after_panel`/connect.
        if !had_error {
            if let Some(error) = self.collab_session.state.error.clone() {
                self.set_status_error(format!("Collaboration: {error}"));
            }
        }
        // Slice-1 inbound doc-sync intercept (spec §3.2): apply
        // welcome snapshots / sequenced ops to the typed model
        // (after the presence/error bookkeeping above, so its
        // status lines win this frame), then one mirror rebuild.
        self.apply_collab_remote_events(&events);
        // Terminal failure: worker exited (handshake refused, 4403/4409,
        // socket loss — P1 is single-attempt, no auto-reconnect).
        if self.collab_active
            && !self.collab_session.is_connected()
            && self.collab_session.state.error.is_some()
        {
            self.collab_active = false;
        }

        self.collab_presence_tick();
        if self.collab_active {
            // While connecting/live, keep frames coming even when idle
            // (paused playhead, closed panel) so welcome/errors land.
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }

    /// Slice-1 inbound doc-sync intercept (spec §3.2, split from
    /// `poll_collab` so blank-harness tests can drive it without
    /// an `egui::Context`): apply this frame's `RemoteWelcome` /
    /// `RemoteOp` events to the typed project via
    /// [`crate::collab_ops`], then — once, if anything changed —
    /// rebuild the mirrors and mark dirty (spec order:
    /// apply-to-model → rebuild mirrors → `mark_dirty()`;
    /// `sync_typed_from_mirror` is deliberately NOT called first,
    /// it would overwrite remote values with stale mirror ones).
    ///
    /// Snapshot policy is spec D2's recommendation for slice 1:
    /// refuse-if-dirty. A snapshot arriving over unsaved local
    /// edits is ignored with a status line + toast (presence
    /// continues; its welcome ops are skipped — they are based
    /// on the refused snapshot — and the confirmed seq does not
    /// advance). `needsInit` welcomes wait presence-only (never
    /// send `init`, web parity). Sequence gaps drop the op with
    /// an honest status line; reconnect hellos carry the
    /// transport's tracked seq for resync (no app-level hello
    /// resend exists in slice 1 — the transport trait is
    /// unchanged, spec §4).
    fn apply_collab_remote_events(&mut self, events: &[crate::collab::CollabEvent]) {
        let mut model_changed = false;
        for event in events {
            match event {
                crate::collab::CollabEvent::RemoteWelcome {
                    snapshot,
                    ops,
                    needs_init,
                    ..
                } => {
                    if *needs_init && snapshot.is_none() {
                        self.status_line =
                            "Collaboration: room is empty — waiting for its creator (presence-only)"
                                .to_string();
                        continue;
                    }
                    let mut snapshot_seq: Option<u64> = None;
                    if let Some(snap) = snapshot {
                        if self.dirty {
                            self.status_line =
                                "Collaboration snapshot ignored: unsaved changes in the open project (slice 1 never replaces a dirty project)"
                                    .to_string();
                            self.push_toast(
                                crate::crash::ToastSeverity::Warning,
                                "Collaboration snapshot ignored — unsaved changes (slice 1 refuses to replace a dirty project)",
                                8,
                            );
                            continue;
                        }
                        match crate::collab_ops::project_from_snapshot_value(&snap.project) {
                            Some(project) => {
                                // Pathless on purpose: the room
                                // project did not come from this
                                // file, so autosave must never
                                // write it over the local path
                                // (Save-As is the user's call).
                                let file = model::ProjectFile {
                                    version: model::SCHEMA_VERSION.to_string(),
                                    minimum_reader_version: None,
                                    capabilities: None,
                                    project,
                                    extra: BTreeMap::new(),
                                };
                                let value =
                                    serde_json::to_value(&file).unwrap_or(Value::Null);
                                self.project_file = Some(file);
                                self.project = Some(project_io::ProjectModel::from_value(
                                    PathBuf::new(),
                                    value,
                                ));
                                self.collab_session
                                    .set_remote_confirmed_seq(Some(snap.seq));
                                let _ = self.screen.enter_editor();
                                model_changed = true;
                                snapshot_seq = Some(snap.seq);
                                self.status_line = format!(
                                    "Collaboration snapshot applied (seq {})",
                                    snap.seq
                                );
                            }
                            None => {
                                self.set_status_error(
                                    "Collaboration snapshot ignored: unparsable project payload"
                                        .to_string(),
                                );
                                continue;
                            }
                        }
                    }
                    if !ops.is_empty() {
                        let outcome = self.apply_collab_ops_slice(ops, "welcome ops");
                        if outcome.applied_actions > 0 {
                            model_changed = true;
                        }
                        if snapshot_seq.is_some()
                            && outcome.stopped.is_none()
                            && outcome.applied_ops > 0
                        {
                            self.status_line = format!(
                                "Collaboration snapshot applied (seq {}), {} welcome op(s) applied",
                                snapshot_seq.unwrap_or_default(),
                                outcome.applied_ops
                            );
                        }
                    }
                }
                crate::collab::CollabEvent::RemoteOp(op) => {
                    let outcome =
                        self.apply_collab_ops_slice(std::slice::from_ref(op), "remote op");
                    if outcome.applied_actions > 0 {
                        model_changed = true;
                        if outcome.stopped.is_none() {
                            self.status_line = format!(
                                "Collaboration: remote op applied (seq {})",
                                op.seq
                            );
                        }
                    }
                }
                _ => {}
            }
        }
        if model_changed {
            self.rebuild_after_remote_apply();
        }
    }

    /// Apply one slice of sequenced ops (a welcome tail or a
    /// single live op) to `project_file.project` under the
    /// confirmed seq held in the collab session, recording the
    /// advancing seq back onto the session. Gap/no-base outcomes
    /// surface honest status lines; clean applies leave any
    /// status the caller set. Returns the ops outcome (`stopped`
    /// is `None` for an empty slice or a missing project).
    fn apply_collab_ops_slice(
        &mut self,
        ops: &[crate::collab_ops::SequencedOp],
        context: &str,
    ) -> crate::collab_ops::WelcomeOpsOutcome {
        let confirmed = self.collab_session.remote_confirmed_seq();
        let empty = crate::collab_ops::WelcomeOpsOutcome {
            confirmed_seq: confirmed,
            applied_ops: 0,
            applied_actions: 0,
            stopped: None,
        };
        if ops.is_empty() {
            return empty;
        }
        let Some(file) = self.project_file.as_mut() else {
            self.set_status_error(
                "Collaboration: remote op ignored — no project loaded".to_string(),
            );
            return empty;
        };
        let outcome =
            crate::collab_ops::apply_ops_in_order(&mut file.project, ops, confirmed);
        self.collab_session
            .set_remote_confirmed_seq(outcome.confirmed_seq);
        match outcome.stopped {
            Some(crate::collab_ops::SeqDecision::Gap) => {
                self.set_status_error(format!(
                    "Collaboration: sequence gap — {context} dropped until resync (confirmed seq {:?})",
                    outcome.confirmed_seq
                ));
            }
            Some(crate::collab_ops::SeqDecision::NoBase) => {
                self.set_status_error(
                    "Collaboration: remote op ignored — no snapshot applied yet on this connection"
                        .to_string(),
                );
            }
            _ => {}
        }
        outcome
    }

    /// Mirror resync after a remote apply: the existing
    /// [`Self::rebuild_from_project`] funnel (the same rebuild
    /// project-open/template paths use — there is no clips-only
    /// rebuild in slice 1; spec §3.2/D6 extraction is follow-up
    /// work outside this intercept's confinement), wrapped in
    /// the spec §3.2 snapshot/restore option: `rebuild_from_project`
    /// clears the undo stack, resets `dirty`, resets panels/
    /// playhead, and disconnects collab — so the undo stack, the
    /// live transport, the presence state, the confirmed seq and
    /// the active flags are swapped out and restored around it,
    /// then `mark_dirty()` runs (spec order). Accepted slice-1
    /// costs, documented honestly: peer playhead/smoothing maps
    /// are cleared by the rebuild's disconnect (repopulated by
    /// the next peers broadcast), restored undo commands are
    /// index-based and may target shifted clips after a remote
    /// structural edit (the pre-existing `undo.rs` caveat class),
    /// and a full rebuild per applied frame is heavier than a
    /// clips-only resync.
    fn rebuild_after_remote_apply(&mut self) {
        let saved_undo =
            std::mem::replace(&mut self.undo_stack, undo::CommandStack::new());
        let saved_transport = std::mem::replace(
            &mut self.collab_session.transport,
            Box::new(crate::collab::WebSocketStub::new()),
        );
        let saved_state = self.collab_session.state.clone();
        let saved_seq = self.collab_session.remote_confirmed_seq();
        let saved_active = self.collab_active;
        let saved_presence_at = self.collab_last_presence_at;
        self.rebuild_from_project();
        self.undo_stack = saved_undo;
        self.collab_session.transport = saved_transport;
        self.collab_session.state = saved_state;
        self.collab_session.set_remote_confirmed_seq(saved_seq);
        self.collab_active = saved_active && self.collab_session.is_connected();
        self.collab_last_presence_at = saved_presence_at;
        self.mark_dirty();
    }

    /// Presence push at the canonical playhead (T1263 §A7): 100 ms
    /// trailing throttle + dedupe-by-gate, seek (≥1 s jump) bypasses.
    /// Selection is deliberately not sent: `PresenceUpdate` has no
    /// selection field and `selected_clip` is a timeline index, not a
    /// stable clip id (§A7/A9.1). Reads last frame's playhead — fine at
    /// 100 ms cadence.
    fn collab_presence_tick(&mut self) {
        if !self.collab_active || !self.collab_session.is_connected() {
            return;
        }
        let playhead = self.transport.playhead_sec;
        let seek = (playhead - self.collab_last_sent_playhead).abs() >= 1.0;
        let due = self
            .collab_last_presence_at
            .map_or(true, |t| t.elapsed() >= COLLAB_PRESENCE_MIN_INTERVAL);
        if seek || due {
            self.collab_session
                .sync_from_state_with_playhead(playhead);
            self.collab_last_sent_playhead = playhead;
            self.collab_last_presence_at = Some(Instant::now());
        }
    }

    /// Share panel (T757): toggled window hosting `show_share_panel`
    /// for the typed project's id (empty when no project is loaded,
    /// which disables Generate in the panel). The panel's Generate
    /// remains the local placeholder builder, untouched (T1263 §B5);
    /// the real cloud path is the app-side "Upload exported file…"
    /// button above it (rfd picker mirroring the media-pool closure in
    /// `editor_ui`, extensions mirroring the worker/server MIME map).
    /// Results drain in `poll_share_upload` (`update()`), so they land
    /// even with this window closed.
    fn share_window(&mut self, ctx: &egui::Context) {
        if !self.share_open {
            return;
        }
        let project_id = self
            .project_file
            .as_ref()
            .map(|f| f.project.id.clone())
            .unwrap_or_default();
        let mut open = self.share_open;
        egui::Window::new(self.i18n.t("Share", &[]))
            .id(egui::Id::new("openeditor.share"))
            .open(&mut open)
            .show(ctx, |ui| {
                // PR-A (T1460/T1492): rfd has no Android backend
                // (SAF is P1), so the picker call is cfg-gated;
                // desktop behaviour is byte-identical.
                #[cfg(not(target_os = "android"))]
                {
                    if ui.button("Upload exported file…").clicked() {
                        let picked = rfd::FileDialog::new()
                            .set_title("Share exported file")
                            .add_filter(
                                "Exported media",
                                &[
                                    "mp4", "mkv", "webm", "mov", "mp3", "m4a", "wav", "ogg",
                                    "jpg", "jpeg", "png", "webp",
                                ],
                            )
                            .pick_file();
                        if let Some(path) = picked {
                            self.start_share_upload(path);
                        }
                    }
                }
                // T2251: on Android render the picker disabled with
                // the reason instead of an enabled button that only
                // explains itself after a click (T2190 pattern).
                #[cfg(target_os = "android")]
                {
                    ui.add_enabled(
                        false,
                        egui::Button::new("Upload exported file… (unavailable on Android)"),
                    )
                    .on_hover_text("File picker not available on Android yet");
                }
                if let Some(path) = &self.share_upload_path {
                    ui.label(format!("Exported file: {}", path.display()));
                }
                if self.share_state.is_upload_pending() {
                    ui.label("Uploading…");
                } else if let Some(error) = self.share_state.last_error.clone() {
                    ui.colored_label(egui::Color32::LIGHT_RED, error);
                }
                crate::share::show_share_panel(ui, &mut self.share_state, &project_id);
            });
        self.share_open = open;
    }

    /// Start a cloud upload for `file_path` (T1263 §B5; split from the
    /// picker so it is testable headless). Base URL is read at click
    /// time via [`share_base_url`] (`OPENREEL_SHARE_URL` env, default
    /// `http://localhost:8787`). Returns false without spawning when
    /// one is already pending (`generate_async` guard).
    fn start_share_upload(&mut self, file_path: PathBuf) -> bool {
        let req = crate::share::ShareUploadRequest {
            base_url: share_base_url(),
            file_path: file_path.clone(),
            expires_hours: share_expires_hours(&self.share_state),
        };
        self.share_upload_path = Some(file_path);
        if self.share_state.generate_async(req) {
            self.status_line = "Uploading share…".to_string();
            true
        } else {
            self.status_line =
                "Share upload already in progress — wait for it to finish.".to_string();
            false
        }
    }

    /// Drain a finished cloud upload (T1263 §B6) — in `update()` beside
    /// `poll_waveform`/`poll_collab`. `poll_upload` stores the link
    /// itself on success; errors are already-sanitized taxonomy strings
    /// from `share.rs` and are printed verbatim, never augmented with
    /// raw transport/body text.
    fn poll_share_upload(&mut self, ctx: &egui::Context) {
        if self.share_state.is_upload_pending() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        let prev_error = self.share_state.last_error.clone();
        if let Some(url) = self.share_state.poll_upload() {
            self.status_line = format!("Share link ready: {url}");
            return;
        }
        if let Some(error) = self.share_state.last_error.clone() {
            if prev_error.as_deref() != Some(error.as_str()) {
                self.set_status_error(format!("Share failed: {error}"));
            }
        }
    }

    /// Render-cache panel (T757): toggled window hosting
    /// `render_cache_panel` over the state built with the module's
    /// default cache directory in `blank()` (Refresh/Clear act on
    /// that directory for real, per the module).
    ///
    /// T2191 twin-sync writeback (panel -> Settings, mirroring the
    /// voiceover step-9 clone-compare in `voiceover_window`): the
    /// pre-render `settings_values_for_sync` snapshot is compared
    /// against the post-render one; on a difference the values go
    /// through the `Settings` render-cache setters and are saved.
    /// Comparing snapshots (not the live `Settings` fields) keeps
    /// the lossy `None`-dir default resolution from materializing
    /// an explicit override when the user changed nothing.
    fn render_cache_window(&mut self, ctx: &egui::Context) {
        if !self.render_cache_open {
            return;
        }
        let prev =
            crate::render_cache_panel::settings_values_for_sync(&self.render_cache_state);
        let mut open = self.render_cache_open;
        egui::Window::new(self.i18n.t("Render Cache", &[]))
            .id(egui::Id::new("openeditor.render-cache"))
            .open(&mut open)
            .show(ctx, |ui| {
                crate::render_cache_panel::render_cache_panel(
                    ui,
                    &mut self.render_cache_state,
                );
            });
        self.render_cache_open = open;
        let curr =
            crate::render_cache_panel::settings_values_for_sync(&self.render_cache_state);
        if curr != prev {
            self.settings.set_render_cache_dir(curr.0);
            self.settings.set_render_cache_max_bytes(curr.1);
            self.settings.set_render_cache_enabled(curr.2);
            let _ = self.settings.save();
        }
    }

    /// Templates window (T1265): toggled window (View menu) hosting
    /// `show_templates_gallery` over `templates_state`. Choosing a
    /// template applies it append-only to the typed project via
    /// [`Self::apply_template_by_id`].
    ///
    /// Template preview (T1727): `TemplatesState` carries no
    /// selected-template id (only the category pill;
    /// `TemplatesGalleryState` adds only a search query) and a
    /// gallery card click already means `UseTemplate(id)`, so the
    /// preview trigger is a toolbar row under the gallery — one
    /// "Preview {name}" button per template in the active pill,
    /// arming `template_preview` for that spec. While armed, the
    /// preview modal renders via `show_template_preview`; its
    /// Use-template click returns the customized spec, applied
    /// through the shared [`Self::apply_template_spec`] path.
    fn templates_window(&mut self, ctx: &egui::Context) {
        if !self.templates_open {
            return;
        }
        let mut open = self.templates_open;
        let mut action = crate::templates::TemplatesAction::None;
        let mut previewed: Option<crate::templates::TemplateSpec> = None;
        egui::Window::new(self.i18n.t("Templates", &[]))
            .id(egui::Id::new("openeditor.templates"))
            .open(&mut open)
            .show(ctx, |ui| {
                action = crate::templates::show_templates_gallery(ui, &mut self.templates_state);
                ui.separator();
                let filter = self.templates_state.filter;
                let mut preview_request: Option<&'static crate::templates::TemplateSpec> = None;
                ui.horizontal_wrapped(|ui| {
                    ui.label("Preview:");
                    for spec in crate::templates::filtered_templates(filter) {
                        if ui.button(format!("Preview {}", spec.name)).clicked() {
                            preview_request = Some(spec);
                        }
                    }
                });
                if let Some(spec) = preview_request {
                    self.template_preview.open_for(spec);
                }
                if self.template_preview.is_open() {
                    if let Some(spec) = self
                        .template_preview
                        .template_id
                        .as_deref()
                        .and_then(crate::templates::template_by_id)
                    {
                        previewed = crate::templates::show_template_preview(
                            ui,
                            spec,
                            &mut self.template_preview,
                        );
                    }
                }
            });
        self.templates_open = open;
        if let Some(customized) = previewed {
            self.apply_template_spec(&customized);
        } else if let crate::templates::TemplatesAction::UseTemplate(id) = action {
            self.apply_template_by_id(id);
        }
    }

    /// Shapes panel (T1211 step 3): toggled `egui::Window` (View
    /// menu) hosting `render_shapes_panel_with_zorder` over the
    /// preview overlays (T1306 API). An Add action inserts at the
    /// playhead and persists immediately (`add_shape`); z-order
    /// edits mutate the overlay vec in place and dirty the project
    /// (the model write-back itself runs in `sync_typed_from_mirror`
    /// on save; `apply_*` in-place updates do not reorder the model
    /// vec — see the limitation noted there).
    fn shapes_window(&mut self, ctx: &egui::Context) {
        if !self.shapes_open {
            return;
        }
        let before = self.shape_overlay_clips.clone();
        let mut open = self.shapes_open;
        let mut action = crate::shapes::ShapesAction::None;
        egui::Window::new(self.i18n.t("Shapes", &[]))
            .id(egui::Id::new("openeditor.shapes"))
            .open(&mut open)
            .show(ctx, |ui| {
                action = crate::shapes::render_shapes_panel_with_zorder(
                    ui,
                    &mut self.shape_overlay_clips,
                    &mut self.shape_selected,
                );
            });
        self.shapes_open = open;
        if let crate::shapes::ShapesAction::Add(kind) = action {
            self.add_shape(kind);
        } else if self.shape_overlay_clips != before {
            // Z-order edit only (Add already dirtied via `add_shape`).
            self.mark_dirty();
        }
    }

    /// Graphics track id for shape writes (T1211 step 4): the first
    /// Graphics track, else the first Text track, else a new
    /// Graphics track is created (`ensure_model_track` pattern).
    /// With no typed project, returns the conventional fallback.
    fn ensure_shape_track_id(&mut self) -> String {
        let Some(f) = self.project_file.as_mut() else {
            return "track-1".to_string();
        };
        if let Some(track) = f
            .project
            .timeline
            .tracks
            .iter()
            .find(|t| t.track_type == model::TrackType::Graphics)
            .or_else(|| {
                f.project
                    .timeline
                    .tracks
                    .iter()
                    .find(|t| t.track_type == model::TrackType::Text)
            })
        {
            return track.id.clone();
        }
        let idx = f.project.timeline.tracks.len();
        let id = format!("track-{}", idx + 1);
        f.project.timeline.tracks.push(empty_track(
            id.clone(),
            model::TrackType::Graphics,
            format!("Graphics {idx}"),
        ));
        id
    }

    /// Insert a shape of `kind` at the playhead and persist it
    /// immediately (T1211 step 4a preferred pattern: gated on a
    /// typed project, mirroring the mixer write-back). The overlay
    /// carries no track id, so the graphics track is resolved
    /// app-side first.
    fn add_shape(&mut self, kind: crate::shapes::ShapeKind) {
        let at = self.transport.playhead_sec;
        let Some(idx) = crate::shapes::add_shape_clip(
            &mut self.shape_overlay_clips,
            kind,
            at,
            crate::shapes::DEFAULT_DURATION_SEC,
        ) else {
            return;
        };
        self.shape_selected = Some(idx);
        let track_id = self.ensure_shape_track_id();
        let mut persisted = false;
        if let Some(f) = &mut self.project_file {
            if let Some(overlay) = self.shape_overlay_clips.get(idx) {
                crate::shapes::add_shape_to_project(&mut f.project, overlay, &track_id);
                persisted = true;
            }
        }
        self.mark_dirty();
        self.status_line = if persisted {
            format!("Added shape at {at:.2}s")
        } else {
            format!("Added shape at {at:.2}s (not yet persisted in model save)")
        };
    }

    /// Apply builtin template `id` to the typed project (T1265):
    /// append-only via
    /// [`crate::templates::apply_template_to_project`], then rebuild
    /// the mirrors from the updated project. The rebuild clears
    /// `dirty` (mirrors now match the model), so `mark_dirty` runs
    /// after it — the new-project precedent. With no typed project
    /// loaded, or for an unknown/rejected template, only the status
    /// line changes; nothing is mutated.
    fn apply_template_by_id(&mut self, id: &str) {
        match crate::templates::template_by_id(id) {
            Some(spec) => self.apply_template_spec(spec),
            None => {
                // Preserve the pre-factor failure path exactly: the
                // guarded mirror flush still runs when a typed
                // project is loaded, then only the status changes.
                if self.project_file.is_some() {
                    self.sync_typed_from_mirror();
                }
                self.status_line = format!("Template apply failed: unknown template id: {id}");
            }
        }
    }

    /// Apply an already-resolved template `spec` to the typed
    /// project (T1727 shared factor): the gallery-by-id path above
    /// and the preview-customized path in `templates_window` both
    /// funnel here, so flush / apply / rebuild / re-dirty / status
    /// sequencing lives in exactly one place. With no typed project,
    /// or for a rejected spec, only the status line changes.
    fn apply_template_spec(&mut self, spec: &crate::templates::TemplateSpec) {
        // T1396 residual 1: flush unsynced mirror edits into the typed
        // model before applying, so the `rebuild_from_project` below
        // cannot discard a drag that only lives in the mirror. Guarded
        // on a typed project so the no-project error path stays
        // mutation-free (APP-BUNDLE-3B-SEQUENCE §S1).
        if self.project_file.is_some() {
            self.sync_typed_from_mirror();
        }
        let applied = match self.project_file.as_mut() {
            Some(f) => crate::templates::apply_template_to_project(spec, &mut f.project),
            None => Err("no project loaded — open or create a project first".to_string()),
        };
        match applied {
            Ok(added) => {
                let name = spec.name;
                self.rebuild_from_project();
                self.mark_dirty();
                self.status_line = format!("Applied template \"{name}\" ({added} clips added)");
            }
            Err(error) => {
                self.status_line = format!("Template apply failed: {error}");
            }
        }
    }

    // -- export (T709) ---------------------------------------------------

    /// Open the export dialog (File > Export MP4...), seeding its
    /// width/height/fps from the project composition / transport rate
    /// (the same sources the preview uses: [`Self::composition_dims`])
    /// so the defaults match what is on screen.
    ///
    /// Settings seeding (T1102/T1367, APP-BUNDLE-3B-SEQUENCE §S3):
    /// the format is seeded from `settings.export_format` only when
    /// the stored value is engine-supported (`"mp4"`/`"mkv"`, via
    /// [`settings::normalize_export_format`]); a stored
    /// `"mov"`/`"webm"` is never silently coerced — the dialog keeps
    /// its current format and the status line names the
    /// stored-but-unsupported value once per open. The output path's
    /// directory is seeded from `settings.last_export_dir` when the
    /// dialog path has no parent directory (existing file name kept,
    /// else the format's default file name). `export_quality` is
    /// deliberately NOT wired: no %→bitrate mapping exists anywhere
    /// (EXPORT-DIALOG-PARITY §3.2), so it stays stored-only.
    fn open_export_dialog(&mut self) {
        let (width, height) = self.composition_dims();
        self.export_dialog.settings.width = width;
        self.export_dialog.settings.height = height;
        let fps = self.transport.frame_rate();
        if fps.is_finite() && fps > 0.0 {
            self.export_dialog.settings.fps = fps;
        }
        // §S3.1: format seeding (engine-supported values only).
        let stored_format = settings::normalize_export_format(&self.settings.export_format);
        if settings::stored_format_supported(stored_format) {
            self.export_dialog.settings.format = match stored_format {
                "mkv" => crate::export::ExportFormat::Mkv,
                _ => crate::export::ExportFormat::Mp4,
            };
        } else {
            self.status_line = format!(
                "Stored export format \"{}\" is not supported by the export engine yet \
                 (mp4/mkv only) — keeping the dialog format.",
                self.settings.export_format
            );
        }
        // §S3.2: output-directory seeding when the path has no parent.
        if let Some(dir) = self
            .settings
            .last_export_dir
            .as_deref()
            .map(str::trim)
            .filter(|d| !d.is_empty())
        {
            let current = self.export_dialog.settings.output_path.clone();
            let parent_empty = current
                .parent()
                .map(|p| p.as_os_str().is_empty())
                .unwrap_or(true);
            if parent_empty {
                let file_name = current
                    .file_name()
                    .filter(|n| !n.is_empty())
                    .map(|n| n.to_os_string())
                    .unwrap_or_else(|| {
                        format!("output.{}", self.export_dialog.settings.format.extension())
                            .into()
                    });
                self.export_dialog.settings.output_path = PathBuf::from(dir).join(file_name);
            }
        }
        // T1765 source hints (T1734): re-supply the probed dimensions
        // of the timeline's visual sources on every open, before the
        // window shows. The setter drops zero pairs, so an empty vec
        // (no timeline clip probed yet) simply clears stale hints and
        // hides both hint labels — no fake dimensions are invented.
        let source_dimensions =
            probed_clip_source_dimensions(&self.clip_media, self.media_pool.items());
        self.export_dialog.set_source_dimensions(source_dimensions);
        // T1820 named-preset refresh on open (T2153 wiring): re-read
        // the on-disk preset names exactly once here, like the
        // source-dimension hints above — the presets section in the
        // dialog `ui()` deliberately never touches the filesystem on
        // a render frame, so without this the picker would show
        // stale (or, first open, no) names.
        self.export_dialog.refresh_presets();
        // T2255 (T2208 (d)): seed the frame total the dialog renders
        // its range/estimate rows (and Export enablement) from,
        // instead of leaving the stale `0` until a start path assigns
        // it. Mirrors the typed-project start exactly: the duration
        // is the no-range duration pass of
        // `crate::export::export_specs_from_project` (the larger of
        // the sanitized stored `timeline.duration` and the sanitized
        // `timeline.max_clip_end()`), the fps is the dialog fps
        // (seeded from the transport above) falling back to the
        // transport rate, and the count is
        // `crate::export_dialog::frame_count_for_duration` — the
        // helper `start_native_export` assigns into
        // `export_total_frames`. With no typed project the field is
        // left untouched (still `0` on a blank app), like the legacy
        // fallback until `start_export` runs. This runs after
        // `refresh_presets` above; the two are independent (preset
        // names come from disk, this reads only the in-memory typed
        // timeline and fps), so either order would give the same seed.
        let seeded_total_frames = self.project_file.as_ref().map(|file| {
            let stored_duration = file.project.timeline.duration;
            let stored = if stored_duration.is_finite() && stored_duration > 0.0 {
                stored_duration
            } else {
                0.0
            };
            let clip_end = file.project.timeline.max_clip_end();
            let clip_end = if clip_end.is_finite() && clip_end > 0.0 {
                clip_end
            } else {
                0.0
            };
            let fps = {
                let dialog_fps = self.export_dialog.settings.fps;
                if dialog_fps.is_finite() && dialog_fps > 0.0 {
                    dialog_fps
                } else {
                    self.transport.frame_rate()
                }
            };
            crate::export_dialog::frame_count_for_duration(stored.max(clip_end), fps)
        });
        if let Some(total_frames) = seeded_total_frames {
            self.export_total_frames = total_frames;
        }
        self.export_open = true;
    }

    /// Export duration in seconds: the transport duration widened by
    /// the furthest clip end (as in `voiceover_window`), or `0.0` when
    /// unknown — a zero total then fails the job honestly in the
    /// runner instead of encoding nothing.
    fn export_duration_sec(&self) -> f64 {
        let content_end = self
            .timeline_clips
            .iter()
            .map(|c| c.end_sec() as f64)
            .fold(0.0, f64::max);
        let duration = self.transport.duration_sec.max(content_end);
        if duration.is_finite() && duration > 0.0 {
            duration
        } else {
            0.0
        }
    }

    /// The clip an export renders frames from: the selected clip when
    /// it is a visual clip with a media path, else the first visual
    /// clip with a path (mirroring `rebuild_from_project`'s preview
    /// pick), else the preview pane's source (the preview-spike path,
    /// which has a source but no timeline clips), else `None`. The
    /// source in-point comes from the typed model clip when the
    /// mirror clip carries a model id.
    fn export_source(&self) -> Option<ExportSource> {
        fn is_visual(meta: &ClipMediaRef) -> bool {
            meta.path.is_some()
                && matches!(
                    meta.kind,
                    inspector::ClipKind::Video | inspector::ClipKind::Image
                )
        }
        let idx = self
            .selected_clip
            .filter(|&i| self.clip_media.get(i).is_some_and(is_visual))
            .or_else(|| self.clip_media.iter().position(is_visual));
        if let Some(idx) = idx {
            let meta = &self.clip_media[idx];
            let path = meta.path.clone()?;
            let mirror = self.timeline_clips.get(idx);
            let clip_start_sec = mirror
                .map(|c| c.start_sec as f64)
                .filter(|v| v.is_finite() && *v > 0.0)
                .unwrap_or(0.0);
            let clip_duration_sec = mirror
                .map(|c| c.duration_sec as f64)
                .filter(|v| v.is_finite() && *v > 0.0)
                .unwrap_or(0.0);
            let model_clip = meta.model_clip_id.as_deref().and_then(|clip_id| {
                self.project_file.as_ref().and_then(|f| {
                    f.project
                        .timeline
                        .tracks
                        .iter()
                        .flat_map(|t| t.clips.iter())
                        .find(|c| c.id == clip_id)
                })
            });
            let in_point_sec = model_clip
                .map(|c| c.in_point)
                .filter(|v| v.is_finite() && *v > 0.0)
                .unwrap_or(0.0);
            let speed =
                crate::speed::clamp_rate(model_clip.and_then(|c| c.speed).unwrap_or(1.0));
            let reversed = model_clip.is_some_and(|c| c.reversed == Some(true));
            // Bound resolution (K7): trim out_point and probed duration are
            // independent claims that can each overstate; take the min. Both
            // absent -> derived clip-span fallback (transcribe/audio-extractor
            // precedent), flagged via `source_bound_is_derived`.
            let (source_bound_sec, source_bound_is_derived) =
                if meta.kind != inspector::ClipKind::Video || reversed {
                    (None, false) // images grab at any t; reversed is unmodelled
                } else {
                    let trim_bound = model_clip.and_then(|c| {
                        (c.out_point.is_finite() && c.out_point > in_point_sec)
                            .then_some(c.out_point)
                    });
                    let pooled_bound = self
                        .media_pool
                        .items()
                        .iter()
                        .find(|i| i.path == path)
                        .and_then(|i| i.duration_sec)
                        .filter(|d| d.is_finite() && *d > 0.0);
                    let metadata_bound = model_clip.and_then(|c| {
                        let f = self.project_file.as_ref()?;
                        let item = f
                            .project
                            .media_library
                            .items
                            .iter()
                            .find(|m| m.id == c.media_id)?;
                        // Reuse the T1528 `media_path()` resolver: only trust the
                        // metadata when it describes this very file.
                        if media_path(item).as_ref() != Some(&path) {
                            return None;
                        }
                        let d = item.metadata.duration;
                        (d.is_finite() && d > 0.0).then_some(d)
                    });
                    let probed_bound = pooled_bound.or(metadata_bound);
                    match (trim_bound, probed_bound) {
                        (Some(t), Some(p)) => (Some(t.min(p)), false),
                        (Some(t), None) => (Some(t), false),
                        (None, Some(p)) => (Some(p), false),
                        (None, None) => {
                            let span = model_clip
                                .map(|c| c.duration)
                                .filter(|d| d.is_finite() && *d > 0.0)
                                .unwrap_or(clip_duration_sec);
                            if span > 0.0 {
                                (Some(in_point_sec + span * speed), true)
                            } else {
                                (None, false)
                            }
                        }
                    }
                };
            return Some(ExportSource {
                path,
                clip_start_sec,
                in_point_sec,
                speed,
                source_bound_sec,
                source_bound_is_derived,
                effects: Vec::new(),
            });
        }
        let source = self.preview.source()?;
        if source.path.as_os_str().is_empty() {
            return None;
        }
        let source_bound_sec =
            (source.duration_sec.is_finite() && source.duration_sec > 0.0)
                .then_some(source.duration_sec);
        Some(ExportSource {
            path: source.path.clone(),
            clip_start_sec: 0.0,
            in_point_sec: 0.0,
            speed: 1.0,
            source_bound_sec,
            source_bound_is_derived: false,
            effects: Vec::new(),
        })
    }

    /// Snapshot the selected clip as a transcription source (T1293
    /// §7.2): stricter than `export_source` — the SELECTED clip or an
    /// honest error, never a silent fallback. Error texts reuse the
    /// backend enum so they land in the panel verbatim.
    fn transcribe_source(
        &self,
    ) -> Result<TranscribeSource, crate::transcript::TranscribeError> {
        use crate::transcript::TranscribeError as E;
        let Some(idx) = self.selected_clip else {
            return Err(E::AudioMissing(
                "no clip selected for transcription".into(),
            ));
        };
        let Some(meta) = self.clip_media.get(idx) else {
            return Err(E::AudioMissing("selected clip has no media file".into()));
        };
        if !meta.kind.has_audio() {
            return Err(E::AudioMissing("selected clip has no audio".into()));
        }
        let Some(path) = meta.path.clone() else {
            return Err(E::AudioMissing(
                "selected clip has no media file on disk".into(),
            ));
        };
        if !path.is_file() {
            return Err(E::AudioMissing(format!(
                "audio file not found: {}",
                path.display()
            )));
        }
        let timeline_start_sec = self
            .timeline_clips
            .get(idx)
            .map(|c| c.start_sec as f64)
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(0.0);
        let clip_duration_sec = self
            .timeline_clips
            .get(idx)
            .map(|c| c.duration_sec as f64)
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(0.0);
        let model_clip = meta.model_clip_id.as_deref().and_then(|clip_id| {
            self.project_file.as_ref().and_then(|f| {
                f.project
                    .timeline
                    .tracks
                    .iter()
                    .flat_map(|t| t.clips.iter())
                    .find(|c| c.id == clip_id)
            })
        });
        // P0 speed/reverse/freeze guard (T1293 §6): honest Failed,
        // never faked cues.
        let mirror_speed = self
            .timeline_clips
            .get(idx)
            .map(|c| c.speed_rate as f64)
            .unwrap_or(1.0);
        let supported = transcription_supported(
            model_clip.and_then(|c| c.speed),
            mirror_speed,
            model_clip.is_some_and(|c| c.reversed == Some(true)),
            model_clip.is_some_and(|c| c.freeze_frames.is_some()),
        );
        if !supported {
            return Err(E::Failed(
                "transcription of sped-up, reversed, or frozen clips is not supported yet"
                    .into(),
            ));
        }
        let in_point_sec = model_clip
            .map(|c| c.in_point)
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(0.0);
        let source_out_sec = model_clip
            .map(|c| c.out_point)
            .filter(|v| v.is_finite() && *v > in_point_sec)
            .unwrap_or(in_point_sec + clip_duration_sec);
        Ok(TranscribeSource {
            path,
            in_point_sec,
            source_out_sec,
            timeline_start_sec,
        })
    }

    /// Start the single-flight transcription worker when the panel
    /// latched `transcribe_pending` (T1293 §7.2). The panel button
    /// only latches the flag (transcript.rs owner); this snapshots
    /// source + Whisper settings by value and spawns the detached
    /// worker. Snapshot/guard failures land in the panel verbatim
    /// without spending a thread.
    fn start_transcribe_worker(&mut self) {
        if !self.transcript_panel.transcribe_pending || self.transcribe_rx.is_some() {
            return; // single-flight
        }
        let source = match self.transcribe_source() {
            Ok(s) => s,
            Err(e) => {
                self.transcript_panel.transcribe_error = Some(e.to_string());
                self.transcript_panel.transcribe_message = None;
                self.transcript_panel.transcribe_pending = false;
                return;
            }
        };
        let model = self.transcript_panel.whisper_model_path.clone();
        let language = self.transcript_panel.whisper_language.clone();
        let temp_wav = unique_whisper_wav_path();
        let (tx, rx) = std::sync::mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("transcribe".to_string())
            .spawn(move || {
                let _ = tx.send(run_transcribe_job(source, temp_wav, model, language));
            });
        match spawned {
            Ok(_detached) => self.transcribe_rx = Some(rx), // handle dropped, pool-style
            Err(e) => {
                self.transcript_panel.transcribe_pending = false;
                self.transcript_panel.transcribe_error = Some(
                    crate::transcript::TranscribeError::Failed(format!(
                        "could not start transcription thread: {e}"
                    ))
                    .to_string(),
                );
            }
        }
    }

    /// Drain the transcription worker result (T1293 §7.2): applies
    /// already-computed segments on the UI thread (never re-runs a
    /// backend here), reproduces `attempt_transcription`'s failure
    /// semantics, and surfaces a silently-dead worker as an error.
    /// Called from `update()` beside `poll_waveform`, so results
    /// land even while the transcript window is closed. On success it
    /// also performs the T1732 auto-captions write-back: the generated
    /// cues REPLACE `captions_panel.cues` (see the `Ok` arm).
    fn poll_transcribe(&mut self, ctx: &egui::Context) {
        if !self.transcript_panel.transcribe_pending {
            return;
        }
        let Some(rx) = self.transcribe_rx.take() else {
            self.transcript_panel.transcribe_pending = false;
            return;
        };
        match rx.try_recv() {
            Ok(Ok(segments_with_words)) => {
                // T2179: plain segments extracted for the existing
                // transcript/captions paths (behavior preserved
                // verbatim); the measured words stay paired in
                // `segments_with_words` for the model write-back
                // below.
                let segments: Vec<crate::transcript::TranscriptSegment> = segments_with_words
                    .iter()
                    .map(|entry| entry.segment.clone())
                    .collect();
                // T2228 (T2207 audit #2): REPLACE the transcript cues
                // with the new generation (mirroring the captions
                // REPLACE below) instead of appending old+new on a
                // re-transcription. `apply_transcription`'s append
                // semantics are unchanged for its other callers; an
                // empty/invalid-only result still leaves the panel
                // untouched (see `replace_transcript_with_segments`).
                replace_transcript_with_segments(&mut self.transcript_panel, &segments);
                self.transcript_panel.transcribe_pending = false;
                // T1732 auto-captions write-back (AUDIT-TRANSCRIPT-38
                // §3.8.5): populate the captions panel from the SAME
                // segments, via the existing `segments_to_cues`
                // conversion (sanitize/sort). REPLACE semantics:
                // `captions_panel.cues` becomes exactly the generated
                // cues, mirroring web auto-caption generate (not an
                // append/merge into existing captions). Setting
                // `changed = true` hands the cues to the existing
                // captions write-back (`captions_window`'s
                // `take_changed` -> `apply_captions_to_model` ->
                // `mark_dirty`), which applies them to the model on the
                // same frame when the captions window is open (next
                // open when it is closed — `changed` is panel state,
                // and `poll_transcribe` runs even with windows closed).
                // T2228 (T2207 audit #2): the cues are ALSO applied to
                // the typed model directly below, so they reach
                // save/export even if Captions is never opened; the
                // latched `changed` + retained words keep the
                // captions-window pass (measured-word attach, queued
                // style cards) single-sited and exactly-once.
                // The captions selection is cleared (it indexed the old
                // cue list and would be stale). Empty/invalid-only
                // segments generate no cues, so captions, the selection,
                // and `status_line` are all left untouched and the
                // transcript panel's existing message path (which
                // `apply_transcription` leaves alone when nothing was
                // added) is preserved verbatim.
                //
                // Measured word timings (T2179, path (b) by struct
                // evidence): `CaptionCueView` (captions.rs) carries
                // only start/end/text/speaker — no `words` field —
                // and `CaptionCueView::to_model` hard-codes
                // `words: None`, so measured words cannot ride the
                // panel views. They are retained in
                // `pending_word_segments` in `segments_to_cues`
                // order (sanitized survivors, sorted by start/end —
                // [`word_segments_in_cue_order`]), so index `i`
                // pairs with generated caption cue `i`, and are
                // attached by index to
                // `project.timeline.subtitles` in `captions_window`
                // after `apply_captions_to_model` materialises them,
                // via `apply_timed_words_to_subtitles` (T1833);
                // consumed/cleared at that write-back (and on
                // project rebuild). An empty result below replaces
                // nothing, so any already-retained words for
                // still-unwritten captions stay untouched.
                let generated = crate::transcript::segments_to_cues(&segments);
                if !generated.is_empty() {
                    let generated_count = generated.len();
                    self.captions_panel.cues = generated
                        .iter()
                        .map(|cue| {
                            crate::captions::CaptionCueView::new(
                                cue.start_sec,
                                cue.end_sec,
                                cue.text.clone(),
                                cue.speaker.clone(),
                            )
                        })
                        .collect();
                    self.captions_panel.selected = None;
                    self.captions_panel.changed = true;
                    self.pending_word_segments =
                        Some(word_segments_in_cue_order(segments_with_words));
                    self.status_line = format!("Generated {generated_count} captions");
                    // T2228 (T2207 audit #2): materialise the generated
                    // cues in the typed model NOW, not at next Captions
                    // open, so a save/export before the window is ever
                    // opened cannot persist stale subtitles. Deliberately
                    // NOT taken here: `changed` stays latched and
                    // `pending_word_segments` stays retained, so
                    // `captions_window`'s write-back (same frame when
                    // open — `poll_transcribe` runs before `editor_ui` —
                    // next open when closed) re-applies these cues
                    // idempotently, attaches the measured words by
                    // index, applies queued style cards, and consumes
                    // the retention exactly once. No typed project:
                    // nothing applied or dirtied; the latched flag
                    // rides the existing honest no-project path.
                    let cues = self.captions_panel.cues.clone();
                    let applied = match self.project_file.as_mut() {
                        Some(f) => {
                            crate::captions::apply_captions_to_model(&mut f.project, &cues);
                            true
                        }
                        None => false,
                    };
                    if applied {
                        self.mark_dirty();
                    }
                }
            }
            Ok(Err(error)) => {
                self.transcript_panel.transcribe_error = Some(error.to_string());
                self.transcript_panel.transcribe_message = None;
                self.transcript_panel.transcribe_pending = false;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                self.transcribe_rx = Some(rx);
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.transcript_panel.transcribe_error = Some(
                    crate::transcript::TranscribeError::Failed(
                        "transcription worker exited without reporting".into(),
                    )
                    .to_string(),
                );
                self.transcript_panel.transcribe_message = None;
                self.transcript_panel.transcribe_pending = false;
            }
        }
    }

    /// Start the export the dialog just confirmed (T709): with a
    /// typed project present, native-direct via
    /// [`Self::start_native_export`] (T1561, spec §12 Phase 2);
    /// otherwise (no typed project) enqueue via
    /// [`crate::export_dialog::ExportDialogState::confirm_and_start_export`]
    /// and keep the runner/handle for polling and cancellation.
    ///
    /// Legacy frame provider (no-typed-project fallback only):
    /// per-frame *synchronous* grabs via the public
    /// [`crate::preview::grab_frame_rgba_with`] (one ffmpeg spawn +
    /// seek per frame, scaled to the dialog's width/height), or
    /// [`crate::preview::grab_frame_rgba_with_effects`] when the
    /// `effect_state` snapshot captured into [`ExportSource`]
    /// yields a visible filter chain ([`export_grab_uses_effects`],
    /// T1719 / triage 3.6.1; same internal grab timeout, no crop,
    /// and the downstream pipe encode applies no effects, so the
    /// chain is applied exactly once per frame). That is
    /// slow, but it is the simplest correct source: every frame index
    /// seeks independently, so correctness does not depend on call
    /// order. The streaming alternative, `playback::FramePump`, was
    /// rejected for this sync `FnMut` provider: its only public poll
    /// is `poll_latest`, which *drops* stale frames — wrong for a
    /// sequential provider that must emit every frame in order — and
    /// its receiver is private, so no blocking next-frame read exists
    /// to bridge to. The runner calls the provider sequentially in
    /// frame order on its writer thread regardless.
    ///
    /// Legacy limitations (documented here and in the dialog/status
    /// text): only the selected/first visual clip's source is
    /// rendered — no timeline compositing (later clips, text
    /// overlays, transforms, gaps) — and no audio: `wav` is `None`
    /// because no native mixdown is rendered on that path. With no
    /// source media the provider returns
    /// `Err("no source media for export")`, so the job fails honestly
    /// instead of encoding invented frames. The native path's P0
    /// scope is the cuts-only limitation in `export_window`.
    fn start_export(&mut self) {
        if self.export_job_id.is_some() {
            return;
        }
        // T1318 Phase 2 demux (APP-BUNDLE-3B-SEQUENCE §S12, spec §2):
        // with a typed project present the routing rule is
        // native-direct — extract first; an ineligible project
        // (multi-track, gaps/overlaps, unsupported features…) is a
        // named `stage 'extract'` failure with NO spawn and NO
        // silent fallback to single-clip. Caption burn-in on this
        // path stays the spec §10.5 binding reject (Phase 3). An
        // *eligible* extraction goes to `start_native_export`
        // (T1561): the T1535 queue runner
        // (`run_next_in_background_native`, spec §6 progress weights
        // + §7 cancel polling) over ONE enqueue, with the resolved
        // ffmpeg program and the dialog loudnorm toggle threaded
        // via `with_loudnorm`; cancel/sync plumbing is the shared
        // legacy one below. No typed project → the legacy provider
        // path, unchanged.
        if self.project_file.is_some() {
            if self.export_dialog.burn_in_captions {
                let message = "stage 'extract': caption burn-in is not \
                               supported on the native export path yet"
                    .to_string();
                self.export_dialog.result = Some(Err(message.clone()));
                self.status_line = format!("Export failed: {message}");
                return;
            }
            // Flush mirror edits so extraction sees the timeline as
            // shown (mirrors the templates/autosave flush precedent).
            self.sync_typed_from_mirror();
            let media_map: Vec<(String, PathBuf)> = match &self.project_file {
                Some(f) => f
                    .project
                    .media_library
                    .items
                    .iter()
                    .filter_map(|item| {
                        media_path(item).map(|path| (item.id.clone(), path))
                    })
                    .collect(),
                None => Vec::new(),
            };
            let extract_width = self.export_dialog.settings.width;
            let extract_height = self.export_dialog.settings.height;
            // T1765 range threading (T1723): when either dialog range
            // bound is set, materialize the effective range over the
            // app timeline duration (`export_duration_sec`, the same
            // helper the legacy branch below uses) and extract
            // ranged; with no bound set the plain extractor call is
            // kept byte-identical. The caption burn-in reject above
            // stays first, before any extraction either way.
            let export_range = if self.export_dialog.range_in_sec.is_some()
                || self.export_dialog.range_out_sec.is_some()
            {
                Some(
                    self.export_dialog
                        .effective_range(self.export_duration_sec()),
                )
            } else {
                None
            };
            let extracted = self.project_file.as_ref().map(|f| {
                let media_paths = |id: &str| {
                    media_map
                        .iter()
                        .find(|(media_id, _)| media_id == id)
                        .map(|(_, path)| path.clone())
                };
                match export_range {
                    Some(range) => crate::export::export_specs_from_project_ranged(
                        &f.project,
                        &media_paths,
                        extract_width,
                        extract_height,
                        Some(range),
                    ),
                    None => crate::export::export_specs_from_project(
                        &f.project,
                        &media_paths,
                        extract_width,
                        extract_height,
                    ),
                }
            });
            match extracted {
                Some(Err(error)) => {
                    // Extractor errors are already `stage 'extract':`
                    // prefixed by construction; never double-prefix.
                    // Named failure: spawn nothing, NO fallback (spec §2).
                    let message = if error.starts_with("stage 'extract':") {
                        error
                    } else {
                        format!("stage 'extract': {error}")
                    };
                    self.export_dialog.result = Some(Err(message.clone()));
                    self.status_line = format!("Export failed: {message}");
                    return;
                }
                Some(Ok(tuple)) => {
                    // Eligible: native-direct enqueue (see the demux
                    // note above). Return so the legacy provider
                    // path below is never reached (and never
                    // double-enqueues) on this branch.
                    self.start_native_export(tuple);
                    return;
                }
                // The typed project vanished between the `is_some`
                // check and the map above (unreachable single-
                // threaded, but harmless): fall through to legacy.
                None => {}
            }
        }
        self.media_pool.poll_probe_results();
        let mut source = self.export_source();
        // T1719 / triage 3.6.1: snapshot the shared effects state
        // into the source captured by the provider closure below, so
        // a later panel edit cannot mutate a running export and the
        // provider can grab effected frames (see the doc above).
        if let Some(src) = source.as_mut() {
            src.effects = vec![self.effect_state.clone()];
        }
        let width = self.export_dialog.settings.width;
        let height = self.export_dialog.settings.height;
        let fps = {
            let dialog_fps = self.export_dialog.settings.fps;
            if dialog_fps.is_finite() && dialog_fps > 0.0 {
                dialog_fps
            } else {
                self.transport.frame_rate()
            }
        };
        let duration_sec = self.export_duration_sec();
        let total_frames =
            crate::export_dialog::frame_count_for_duration(duration_sec, fps);
        self.export_total_frames = total_frames;
        // K7 queue-time gate: fail before enqueue when the last frame would
        // need source time > 1 quantum past the known bound.
        if let Some(src) = source.as_ref() {
            if let Some(overrun) = provider_tail_overrun_sec(
                total_frames,
                fps,
                src.clip_start_sec,
                src.in_point_sec,
                src.source_bound_sec,
                src.speed,
            ) {
                let quantum = export_frame_quantum_sec(fps);
                if overrun > quantum + 1e-9 {
                    let bound = src.source_bound_sec.expect("overrun implies a bound");
                    let need = bound + overrun;
                    let name = src
                        .path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| src.path.to_string_lossy().into_owned());
                    let message = if src.source_bound_is_derived {
                        format!(
                            "Export would run past the end of clip \"{name}\": timeline \
                             needs source up to {need:.2}s (in {:.2}s + {:.2}s at {:.2}×), \
                             but the clip spans only to {bound:.2}s (source length \
                             unprobed). Trim the clip or shorten the timeline, then \
                             export again.",
                            src.in_point_sec,
                            need - src.in_point_sec,
                            src.speed,
                        )
                    } else {
                        format!(
                            "Export would run past the end of \"{name}\": timeline needs \
                             source up to {need:.2}s (in {:.2}s + {:.2}s at {:.2}×), \
                             but the source ends at {bound:.2}s. Trim the clip or \
                             shorten the timeline, then export again.",
                            src.in_point_sec,
                            need - src.in_point_sec,
                            src.speed,
                        )
                    };
                    self.export_dialog.result = Some(Err(message.clone()));
                    self.status_line = format!("Export failed: {message}");
                    return;
                }
            }
        }
        // Held-tail note for the start status below: clamp engages on the last
        // frame iff overrun is in (-quantum, +quantum] (gate already excluded
        // anything larger when a bound is known).
        let tail_held = source.as_ref().is_some_and(|src| {
            provider_tail_overrun_sec(
                total_frames,
                fps,
                src.clip_start_sec,
                src.in_point_sec,
                src.source_bound_sec,
                src.speed,
            )
            .is_some_and(|overrun| {
                overrun > -export_frame_quantum_sec(fps)
                    && overrun <= export_frame_quantum_sec(fps) + 1e-9
            })
        });
        let output = self
            .export_dialog
            .settings
            .output_path
            .to_string_lossy()
            .into_owned();
        // Consistent with the runner's own ffmpeg lookup
        // (`export::ffmpeg_program`), not preview's wider env chain.
        let ffmpeg = PathBuf::from(crate::export::ffmpeg_program());
        // `confirm_and_start_export` enqueues internally and does not
        // return the job id, so snapshot the queue's ids first: the
        // claimed job is the one new id afterwards (the claim is
        // synchronous inside the confirm call).
        let known_ids: Vec<_> = {
            let queue = self
                .export_queue
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            queue.jobs.iter().map(|job| job.id).collect()
        };
        let provider = move |frame_index: u64| -> Result<Vec<u8>, String> {
            let Some(source) = source.as_ref() else {
                return Err("no source media for export".to_string());
            };
            let timeline_t = frame_index as f64 / sanitized_export_fps(fps);
            let quantum = export_frame_quantum_sec(fps);
            let mut t = clamped_provider_time_sec(
                timeline_t,
                source.clip_start_sec,
                source.in_point_sec,
                source.source_bound_sec,
                fps,
                source.speed,
            );
            let mut retries = 0usize;
            // T1719: effected grab only when the captured snapshot
            // yields a visible chain; both variants share the same
            // internal grab timeout and no-crop argv otherwise.
            let use_effects = export_grab_uses_effects(&source.effects);
            loop {
                match if use_effects {
                    crate::preview::grab_frame_rgba_with_effects(
                        &ffmpeg, &source.path, t, width, height, &source.effects,
                    )
                } else {
                    crate::preview::grab_frame_rgba_with(
                        &ffmpeg, &source.path, t, width, height,
                    )
                } {
                    Ok(frame) => return Ok(frame),
                    Err(error) => {
                        let at_tail = source.source_bound_sec.is_some_and(|bound| {
                            t >= bound - (EXPORT_TAIL_GRAB_RETRIES as f64 + 1.0) * quantum
                        });
                        if !at_tail
                            || retries >= EXPORT_TAIL_GRAB_RETRIES
                            || !error.contains(EXPORT_TAIL_SHORT_FRAME_NEEDLE)
                        {
                            return Err(error);
                        }
                        let Some(stepped) =
                            export_tail_retry_step(t, source.in_point_sec, quantum)
                        else {
                            return Err(error);
                        };
                        retries += 1;
                        t = stepped;
                    }
                }
            }
        };
        // Audio: no WAV (see the limitation notes above).
        let started = self.export_dialog.confirm_and_start_export(
            Arc::clone(&self.export_queue),
            provider,
            total_frames,
            duration_sec,
            None,
        );
        // T1765 save-on-change: the confirm above enqueues (and
        // claims) internally, so persist the queue snapshot right
        // after it regardless of the start outcome — a job left
        // queued by a failed worker start is queue state worth
        // keeping too. Best-effort: see `persist_export_queue`.
        self.persist_export_queue();
        match started {
            Some((runner, handle)) => {
                self.export_runner = Some(runner);
                self.export_handle = Some(handle);
                self.export_job_id = {
                    let queue = self
                        .export_queue
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    // The claimed job reads `Running` synchronously;
                    // fall back to the one new id if it already
                    // finished (or failed) before this lookup.
                    queue
                        .jobs
                        .iter()
                        .find(|job| {
                            matches!(job.state, crate::export_queue::JobState::Running { .. })
                        })
                        .map(|job| job.id)
                        .or_else(|| {
                            queue
                                .jobs
                                .iter()
                                .find(|job| !known_ids.contains(&job.id))
                                .map(|job| job.id)
                        })
                };
                self.status_line = format!(
                    "Exporting {output} ({total_frames} frames @ {fps:.2} fps, \
                     single-clip source, no audio){}",
                    if tail_held { " (last frame held to end)" } else { "" }
                );
                // §S3.2 write-back: remember this export's directory
                // for the next dialog open (the `settings_window`
                // persistence pattern). Only a non-empty parent is
                // stored; a bare file name leaves the preference alone.
                if let Some(parent) = std::path::Path::new(&output).parent() {
                    if !parent.as_os_str().is_empty() {
                        self.settings
                            .set_last_export_dir(Some(&parent.to_string_lossy()));
                        let _ = self.settings.save();
                    }
                }
            }
            None => {
                // Validation/start failure: the dialog already records
                // the error in its `result` (shown in the window).
                let message = match &self.export_dialog.result {
                    Some(Err(error)) => format!("Export failed: {error}"),
                    _ => "Export failed to start".to_string(),
                };
                self.status_line = message;
            }
        }
    }

    /// Effect states for a native export runner (T2238): every
    /// typed clip's stored effects, converted through
    /// `effects::effect_state_for_clip` (the same seed conversion
    /// the preview panel uses) in track-then-clip order. Clips
    /// with no known-kind effects contribute nothing, so an
    /// effects-free project yields an empty vec and the runner
    /// argv is unchanged. `ExportRunner::with_effects` carries one
    /// whole-export filter chain (the states join via
    /// `effects::ffmpeg_filter_chain` at encode time), so there is
    /// no per-segment application here.
    fn native_export_effects(&self) -> Vec<crate::effects::EffectState> {
        let Some(file) = self.project_file.as_ref() else {
            return Vec::new();
        };
        file.project
            .timeline
            .tracks
            .iter()
            .flat_map(|track| track.clips.iter())
            .filter_map(|clip| crate::effects::effect_state_for_clip(file, &clip.id))
            .collect()
    }

    /// Native-direct start for an eligible typed project (T1561,
    /// EXPORT-RUNNER-INTEGRATION-SPEC §12 Phase 2 + §9; queue runner
    /// T1535 §12 Phase 1): `NativeExportPlan::from(tuple)` from the
    /// extractor, build the runner with the resolved ffmpeg program
    /// ([`crate::export::ffmpeg_program`]), the dialog loudnorm
    /// toggle (`with_loudnorm(self.export_dialog.loudnorm)`) and
    /// the typed clips' effects
    /// (`with_effects(self.native_export_effects())`, T2238),
    /// enqueue ONE job, then claim it via
    /// [`crate::export_queue::run_next_in_background_native`]. The
    /// job id is known directly from the enqueue (no legacy
    /// post-confirm queue scan); the runner/handle/job-id fields and
    /// the cancel/sync plumbing (`poll_export_job` /
    /// `cancel_export_job` / `sync_from_queue`) are the shared ones.
    /// `wav_path` stays `None` and `total_frames` stays `0`: on the
    /// native path the mixdown WAV is a stage product and there is
    /// no frame provider (the runner ignores both legacy inputs).
    fn start_native_export(
        &mut self,
        tuple: (
            Vec<crate::export::ExportClipSpec>,
            Vec<crate::audio_mixdown::MixdownClip>,
            f64,
        ),
    ) {
        // Same settings gate as the legacy
        // `confirm_and_start_export`: invalid settings record the
        // dialog result, enqueue nothing, spawn nothing. (Width /
        // height were already extractor-checked; this also covers
        // fps/bitrate/output-path.)
        if let Some(error) =
            crate::export_dialog::settings_error(&self.export_dialog.settings)
        {
            self.export_dialog.result = Some(Err(error.clone()));
            self.status_line = format!("Export failed: {error}");
            return;
        }
        let plan = crate::export_queue::NativeExportPlan::from(tuple);
        // §9 start-status counts, computed before `plan` moves into
        // the worker call: "{n} clips{, with audio} — native
        // timeline export". The ", captions burned in" clause never
        // applies here: burn-in was rejected above (§10.5, Phase 3).
        let clip_scope = if plan.audio_clips.is_empty() {
            format!("{} clips", plan.video_clips.len())
        } else {
            format!("{} clips, with audio", plan.video_clips.len())
        };
        let output = self
            .export_dialog
            .settings
            .output_path
            .to_string_lossy()
            .into_owned();
        let fps = {
            let dialog_fps = self.export_dialog.settings.fps;
            if dialog_fps.is_finite() && dialog_fps > 0.0 {
                dialog_fps
            } else {
                self.transport.frame_rate()
            }
        };
        self.export_total_frames =
            crate::export_dialog::frame_count_for_duration(plan.duration_sec, fps);
        // SINGLE enqueue (the legacy confirm enqueues internally;
        // this path must not also fall through to it): the dialog
        // helper clones the settings, labels the job by file name,
        // and allocates the id `run_next_in_background_native`
        // claims below.
        let job_id = self.export_dialog.enqueue_to_queue(&self.export_queue);
        // T1765 save-on-change: persist right after the enqueue, so
        // the snapshot holds the job as `Queued` before the claim
        // below (a `Running` snapshot would restore as `Queued`
        // anyway, and `poll_export_job` re-persists the terminal
        // write-back). Best-effort: see `persist_export_queue`.
        self.persist_export_queue();
        self.export_dialog.started = true;
        self.export_dialog.progress = None;
        self.export_dialog.result = None;
        let runner = Arc::new(
            crate::export_queue::ExportRunner::new(crate::export_queue::ExportRunnerConfig {
                ffmpeg_program: crate::export::ffmpeg_program(),
                wav_path: None,
                duration_sec: plan.duration_sec,
                total_frames: 0,
            })
            .with_loudnorm(self.export_dialog.loudnorm)
            .with_effects(self.native_export_effects()),
        );
        match crate::export_queue::run_next_in_background_native(
            Arc::clone(&self.export_queue),
            Arc::clone(&runner),
            plan,
        ) {
            Some(handle) => {
                self.export_runner = Some(runner);
                self.export_handle = Some(handle);
                self.export_job_id = Some(job_id);
                self.status_line =
                    format!("Exporting {output} ({clip_scope} — native timeline export)");
                // §S3.2 write-back, as on the legacy start above:
                // remember this export's directory for the next
                // dialog open; a bare file name leaves it alone.
                if let Some(parent) = std::path::Path::new(&output).parent() {
                    if !parent.as_os_str().is_empty() {
                        self.settings
                            .set_last_export_dir(Some(&parent.to_string_lossy()));
                        let _ = self.settings.save();
                    }
                }
            }
            None => {
                // Worker start failure (single-flight refusal or a
                // thread-spawn failure with the claim restored to
                // `Queued`): mirror the legacy confirm's named
                // failure; the enqueued job is left queued, exactly
                // as a legacy `None` leaves its job.
                let message = "failed to start the export worker thread".to_string();
                self.export_dialog.result = Some(Err(message.clone()));
                self.status_line = format!("Export failed: {message}");
            }
        }
    }

    /// Cancel the in-flight export (toolbar/dialog Cancel, T709):
    /// both halves via [`crate::export_queue::cancel_export`] — the
    /// runner flag (kills ffmpeg at its next poll) and the queue
    /// state. The terminal sync happens in [`Self::poll_export_job`].
    fn cancel_export_job(&mut self) {
        let Some(job_id) = self.export_job_id else {
            return;
        };
        self.cancel_export_by_id(job_id);
    }

    /// Cancel one queue job by id (T2153: the export-queue section's
    /// per-row Cancel, on top of the in-flight [`Self::cancel_export_job`]
    /// path above). When `job_id` is the in-flight job and its runner
    /// is tracked, this is exactly the shared
    /// [`crate::export_queue::cancel_export`] both-halves cancel
    /// (runner flag first, then the queue state flip) with the
    /// existing `"Cancelling export…"` status; for any other
    /// (`Queued`) job there is no runner to signal, so only the
    /// queue state flips and the status names the job
    /// (`"Cancelled export {id}"`, `ExportJobId`'s `Display` prints
    /// its inner `u64`). Either way a successful transition persists
    /// the snapshot now (T1765 save-on-change;
    /// `poll_export_job` persists again at the join) and the return
    /// value reports whether the job transitioned. Unknown / already
    /// terminal ids are a no-op (`false`, status untouched) — unlike
    /// a bare `cancel_export_job()` call, this never cancels a
    /// *different* job than the one named.
    fn cancel_export_by_id(&mut self, job_id: crate::export_queue::ExportJobId) -> bool {
        let in_flight = self.export_job_id == Some(job_id);
        let cancelled = if in_flight {
            match self.export_runner.as_ref() {
                Some(runner) => {
                    crate::export_queue::cancel_export(&self.export_queue, job_id, runner)
                }
                // In-flight id tracked without a runner (defensive):
                // nothing to signal, the queue flip is the whole job.
                None => {
                    let mut queue = self
                        .export_queue
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    queue.cancel(job_id)
                }
            }
        } else {
            let mut queue = self
                .export_queue
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            queue.cancel(job_id)
        };
        if cancelled {
            // T1765 save-on-change: the cancel flipped the job to
            // `Cancelled` under the lock; persist that transition
            // now (`poll_export_job` persists again at the join).
            self.persist_export_queue();
            self.status_line = if in_flight {
                "Cancelling export…".to_string()
            } else {
                format!("Cancelled export {job_id}")
            };
        }
        cancelled
    }

    /// Queue snapshot path to load from / save to (T1765): the seeded
    /// [`Self::queue_path`], falling back to
    /// [`crate::export_queue::default_queue_path`] only when the field
    /// was blanked (defensive; `blank` always seeds it).
    fn queue_path_or_default(&self) -> PathBuf {
        if self.queue_path.as_os_str().is_empty() {
            crate::export_queue::default_queue_path()
        } else {
            self.queue_path.clone()
        }
    }

    /// Persist the export queue snapshot to [`Self::queue_path`]
    /// (T1765, AUDIT-QUEUE-PERSIST-3105): clone the queue under its
    /// lock, then save the snapshot with the lock released (the
    /// export_queue.rs audit shape), so the file write never blocks
    /// the worker's write-backs. Best-effort by design — a failed
    /// save is silently ignored (`let _`, mirroring the file layer's
    /// settings-save precedent in this shell): the in-memory queue
    /// stays authoritative for this session and the next
    /// save-on-change retries the snapshot.
    pub(crate) fn persist_export_queue(&self) {
        let snapshot = {
            let queue = self
                .export_queue
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            queue.clone()
        };
        let _ = crate::export_queue::save_queue_snapshot(
            &self.queue_path_or_default(),
            &snapshot,
        );
    }

    /// Restore the export queue from its on-disk snapshot (T1765):
    /// on success the loaded queue replaces the contents of the
    /// shared `Arc` (same handle — dialog/worker clones keep working;
    /// a missing file loads as an empty queue, so first run is a
    /// no-op). On failure (malformed snapshot, unreadable path) the
    /// fresh empty queue is kept and only the status line notes it —
    /// startup never blocks on queue restore.
    fn load_persisted_export_queue(&mut self) {
        match crate::export_queue::load_queue_snapshot(&self.queue_path_or_default()) {
            Ok(loaded) => {
                let mut queue = self
                    .export_queue
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                *queue = loaded;
            }
            Err(error) => {
                self.status_line = format!("Export queue could not be restored: {error}");
            }
        }
    }

    /// Push a transient toast onto [`Self::toasts`], stamped with
    /// the current Unix time ([`now_unix_secs`]) — the clock source
    /// [`crate::crash::ToastQueue::push`] / `render_toasts` expect
    /// their caller to supply (AUDIT-LAYOUT-3x, T1870).
    ///
    /// Dual surfacing: callers keep their `status_line` assignment —
    /// the status line remains the persistent text channel, the
    /// toast is the transient overlay rendered per frame in
    /// `editor_ui`. `ttl_secs <= 0` means sticky (never expires on
    /// its own); blank/whitespace-only messages are dropped by the
    /// queue.
    pub(crate) fn push_toast(
        &mut self,
        severity: crate::crash::ToastSeverity,
        message: &str,
        ttl_secs: i64,
    ) {
        let now = now_unix_secs();
        self.toasts.push(severity, message.to_owned(), now, ttl_secs);
    }

    /// Record a failure on `status_line` AND queue it as an Error
    /// toast (T2245, audit finding (d)): the bottom status bar is
    /// the persistent channel, the toast (rendered bottom-right by
    /// [`crate::crash::render_toasts`] in `editor_ui`) is the
    /// transient one a user watching the timeline cannot miss.
    /// Call sites pass the exact string they previously assigned
    /// to `status_line` — no new message logic. Successes never
    /// route here.
    fn set_status_error(&mut self, message: impl Into<String>) {
        let message = message.into();
        self.status_line = message.clone();
        self.push_toast(
            crate::crash::ToastSeverity::Error,
            &message,
            STATUS_ERROR_TOAST_TTL_SECS,
        );
    }

    /// Per-frame export polling (T709): mirror the in-flight job into
    /// the dialog ([`crate::export_dialog::ExportDialogState::sync_from_queue`]),
    /// keep `status_line` on the progress percentage, and on a
    /// terminal state reflect the dialog result on the status line
    /// and join the worker handle once it has finished (never
    /// blocking the UI on a thread that is still winding down; the
    /// next poll reaps it). Runs even while the dialog is closed.
    fn poll_export_job(&mut self, ctx: &egui::Context) {
        if self.export_job_id.is_none() {
            let finished = self
                .export_handle
                .as_ref()
                .is_some_and(|handle| handle.is_finished());
            if finished {
                if let Some(handle) = self.export_handle.take() {
                    let _ = handle.join();
                }
                self.export_runner = None;
            }
            return;
        }
        let Some(job_id) = self.export_job_id else {
            return;
        };
        let job_state = {
            let queue = self
                .export_queue
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let state = queue.get(job_id).map(|job| job.state.clone());
            self.export_dialog.sync_from_queue(&queue, job_id);
            state
        };
        match job_state {
            Some(crate::export_queue::JobState::Running { progress01 }) => {
                self.status_line = format!("Exporting… {:.0}%", progress01 * 100.0);
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
            }
            Some(crate::export_queue::JobState::Queued) => {
                self.status_line = "Export queued…".to_string();
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
            }
            Some(state) => {
                // Remaining variants are exactly the terminal ones
                // (`Done` / `Failed` / `Cancelled`); the guard keeps
                // this arm honest if a state is ever added.
                if state.is_terminal() {
                    // Dual surfacing (AUDIT-LAYOUT-3x, T1870): the
                    // `status_line` assignment below stays the
                    // persistent record; the matching toast is pushed
                    // once, at the join gate further down.
                    // `sync_from_queue` records `Done` as `Ok`,
                    // `Failed` and `Cancelled` as `Err(..)` (the
                    // cancelled message included), so Ok→Success /
                    // Err→Error mirrors the message exactly; the
                    // defensive `None` (terminal state observed
                    // before a result synced) toasts as Info.
                    let (message, severity) = match &self.export_dialog.result {
                        Some(Ok(path)) => (
                            format!("Exported {path}"),
                            crate::crash::ToastSeverity::Success,
                        ),
                        Some(Err(error)) => (
                            format!("Export failed: {error}"),
                            crate::crash::ToastSeverity::Error,
                        ),
                        None => (
                            "Export finished".to_string(),
                            crate::crash::ToastSeverity::Info,
                        ),
                    };
                    self.status_line = message.clone();
                    let finished = self
                        .export_handle
                        .as_ref()
                        .is_some_and(|handle| handle.is_finished());
                    if finished {
                        if let Some(handle) = self.export_handle.take() {
                            let _ = handle.join();
                        }
                        self.export_runner = None;
                        self.export_job_id = None;
                        // T1765 save-on-change: the worker's terminal
                        // write-back (`Done`/`Failed`/`Cancelled`) is
                        // final once the handle has joined — persist
                        // it here, once per finished job, rather than
                        // on every poll that merely observes it.
                        self.persist_export_queue();
                        // AUDIT-LAYOUT-3x (T1870): toast at the same
                        // join gate as the persist above. Gating on
                        // `finished` (which also clears `export_job_id`)
                        // makes the toast exactly-once per job, so a
                        // terminal state observed while the worker is
                        // still unwinding cannot stack duplicates on
                        // repeated polls.
                        self.push_toast(severity, &message, EXPORT_TOAST_TTL_SECS);
                        // AUDIT-QUEUE-PERSIST (T2069): drain the next
                        // queued job at this same join gate, once per
                        // finished job -- `export_job_id` was just
                        // cleared above, so no later poll re-enters
                        // here for this job. See
                        // `drain_next_queued_export`.
                        self.drain_next_queued_export();
                    }
                }
            }
            None => {
                // The job vanished from the queue (this app never
                // clears it; defensive only): stop tracking it and
                // let the finished-handle reap above join the worker.
                self.status_line = "Export job no longer in queue".to_string();
                self.export_job_id = None;
                self.export_runner = None;
            }
        }
    }

    /// Drain the next queued export after a job terminates (T2069,
    /// AUDIT-QUEUE-PERSIST): called once, at `poll_export_job`'s join
    /// gate, after the finished job's terminal write-back, persist
    /// and toast. The worker thread already wrote the terminal state
    /// (`finish_claimed` / `finish_as_cancelled` under the queue lock,
    /// before its handle reads finished), and `sync_from_queue` only
    /// mirrors it into the dialog -- so there is nothing left to
    /// finish here, and deliberately no call to
    /// `export_queue::finish_job_and_claim_next`: its claim would
    /// flip the next job to `Running` with no worker, plan or runner
    /// behind it (an orphan claim, discarding the claimed settings).
    ///
    /// Instead this peeks `next_queued` without claiming, rebuilds a
    /// native plan, and spawns through the same claim+spawn entry
    /// point the dialog start uses
    /// (`run_next_in_background_native`, see `start_native_export`):
    /// that claim is single-flight/atomic under the queue lock and
    /// restores the job to `Queued` if the thread cannot spawn, so a
    /// job is never left `Running` without a worker. A queued job
    /// carries only its `ExportSettings` (no plan/provider is
    /// persisted in the queue snapshot), so drain semantics are:
    /// CURRENT typed project (mirror edits flushed via
    /// `sync_typed_from_mirror`, exactly as `start_export`) rendered
    /// with the queued job's own settings -- plain (unranged)
    /// extraction, since `ExportSettings` has no range field; the
    /// loudnorm toggle is the dialog's current one (threaded as in
    /// `start_native_export`, as are the current typed clips'
    /// effects, T2238) and no caption burn-in is applied (the
    /// native path rejects burn-in at start and queued settings
    /// carry none). The dialog adopts the claimed job's settings so
    /// its progress/result mirror the job now running.
    ///
    /// Honest no-start outcomes (job left `Queued`, never claimed):
    /// no typed project (the legacy single-clip provider path is
    /// inseparable from `confirm_and_start_export`, which enqueues a
    /// duplicate job, plus its K7 gate/provider closure in
    /// `start_export` -- factoring that out was judged invasive, so
    /// legacy-provider jobs are not drain-started), invalid queued
    /// settings, or an extractor failure on the current project. Each
    /// names the job in `status_line` as needing a re-export; the
    /// finished job's toast above remains its record. In-session
    /// dialog enqueues cannot queue behind a running job today
    /// (`start_export` returns while `export_job_id` is set), so this
    /// drains jobs queued via the queue API in-session and jobs
    /// restored from the snapshot once a later in-session job ends.
    fn drain_next_queued_export(&mut self) {
        let (next_id, next_settings) = {
            let queue = self
                .export_queue
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            match queue.next_queued() {
                Some(job) => (job.id, job.settings.clone()),
                None => return,
            }
        };
        if self.project_file.is_none() {
            self.status_line = format!(
                "Queued export {next_id} needs re-export (plan not retained: \
                 no typed project to rebuild the native plan from)"
            );
            return;
        }
        if let Some(error) = crate::export_dialog::settings_error(&next_settings) {
            self.status_line =
                format!("Queued export {next_id} needs re-export: {error}");
            return;
        }
        // Rebuild the plan from the current project (mirror edits
        // flushed first, as in `start_export`) at the queued job's
        // settings size; the queue lock is not held across this.
        self.sync_typed_from_mirror();
        let media_map: Vec<(String, PathBuf)> = match &self.project_file {
            Some(f) => f
                .project
                .media_library
                .items
                .iter()
                .filter_map(|item| {
                    media_path(item).map(|path| (item.id.clone(), path))
                })
                .collect(),
            None => Vec::new(),
        };
        let extracted = self.project_file.as_ref().map(|f| {
            let media_paths = |id: &str| {
                media_map
                    .iter()
                    .find(|(media_id, _)| media_id == id)
                    .map(|(_, path)| path.clone())
            };
            crate::export::export_specs_from_project(
                &f.project,
                &media_paths,
                next_settings.width,
                next_settings.height,
            )
        });
        let tuple = match extracted {
            Some(Ok(tuple)) => tuple,
            Some(Err(error)) => {
                // Extractor errors are already `stage 'extract':`
                // prefixed by construction; never double-prefix
                // (the `start_export` precedent).
                let message = if error.starts_with("stage 'extract':") {
                    error
                } else {
                    format!("stage 'extract': {error}")
                };
                self.status_line =
                    format!("Queued export {next_id} needs re-export: {message}");
                return;
            }
            // The typed project vanished between the check above and
            // extraction (unreachable single-threaded, defensive).
            None => {
                self.status_line = format!(
                    "Queued export {next_id} needs re-export (plan not retained: \
                     no typed project to rebuild the native plan from)"
                );
                return;
            }
        };
        let plan = crate::export_queue::NativeExportPlan::from(tuple);
        let clip_scope = if plan.audio_clips.is_empty() {
            format!("{} clips", plan.video_clips.len())
        } else {
            format!("{} clips, with audio", plan.video_clips.len())
        };
        let fps = {
            let job_fps = next_settings.fps;
            if job_fps.is_finite() && job_fps > 0.0 {
                job_fps
            } else {
                self.transport.frame_rate()
            }
        };
        self.export_total_frames =
            crate::export_dialog::frame_count_for_duration(plan.duration_sec, fps);
        let runner = Arc::new(
            crate::export_queue::ExportRunner::new(crate::export_queue::ExportRunnerConfig {
                ffmpeg_program: crate::export::ffmpeg_program(),
                wav_path: None,
                duration_sec: plan.duration_sec,
                total_frames: 0,
            })
            .with_loudnorm(self.export_dialog.loudnorm)
            .with_effects(self.native_export_effects()),
        );
        match crate::export_queue::run_next_in_background_native(
            Arc::clone(&self.export_queue),
            Arc::clone(&runner),
            plan,
        ) {
            Some(handle) => {
                // The claim inside the spawn is authoritative: read
                // the running job back (it is the peeked job unless a
                // concurrent claim intervened) and track that id.
                let (claimed_id, claimed_settings) = {
                    let queue = self
                        .export_queue
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    let claimed = queue
                        .running_job_id()
                        .and_then(|id| queue.get(id).map(|job| (id, job.settings.clone())));
                    claimed.unwrap_or((next_id, next_settings.clone()))
                };
                self.export_runner = Some(runner);
                self.export_handle = Some(handle);
                self.export_job_id = Some(claimed_id);
                self.export_dialog.settings = claimed_settings.clone();
                self.export_dialog.started = true;
                self.export_dialog.progress = None;
                self.export_dialog.result = None;
                let output = claimed_settings.output_path.to_string_lossy().into_owned();
                self.status_line =
                    format!("Exporting {output} ({clip_scope} — native timeline export)");
                // Persist the claim (a `Running` snapshot restores
                // as `Queued`), as the dialog start persists its
                // enqueue.
                self.persist_export_queue();
                // §S3.2 write-back, as on the native start above.
                if let Some(parent) = std::path::Path::new(&output).parent() {
                    if !parent.as_os_str().is_empty() {
                        self.settings
                            .set_last_export_dir(Some(&parent.to_string_lossy()));
                        let _ = self.settings.save();
                    }
                }
            }
            None => {
                // Single-flight refusal or a thread-spawn failure
                // (the spawn fn restored any claim to `Queued`):
                // the job stays queued and is named, never claimed
                // without a worker.
                self.status_line = format!(
                    "Queued export {next_id} needs re-export \
                     (failed to start the export worker thread)"
                );
            }
        }
    }

    /// Export dialog window (T709): the voiceover-window pattern — a
    /// toggled `egui::Window` (File > Export MP4...) hosting
    /// [`crate::export_dialog::ExportDialogState::ui`], plus a Cancel
    /// button while a job is running. The job is polled every frame
    /// (before the open check, so progress/status keep moving with
    /// the window closed); closing the window does not cancel the
    /// export — reopening shows the mirrored progress/result.
    ///
    /// Extra hosts (T2153): directly under the dialog settings the
    /// window shows the one-line
    /// [`crate::export_dialog::export_settings_summary`] of the
    /// current settings (the dialog `ui()` itself never renders it),
    /// and below the running-Cancel row it embeds
    /// [`crate::export_dialog::render_queue_section`] over the shared
    /// queue — the queue is locked only for that render, its
    /// per-row Cancel merely records the id, and the cancel is
    /// applied after the lock (and the window closure) is released
    /// via [`Self::cancel_export_by_id`].
    fn export_window(&mut self, ctx: &egui::Context) {
        self.poll_export_job(ctx);
        if !self.export_open {
            return;
        }
        let total_frames = self.export_total_frames;
        let running = self.export_job_id.is_some();
        let title = self.i18n.t("Export", &[]);
        let cancel_label = self.i18n.t("Cancel export", &[]);
        let mut open = self.export_open;
        let mut export_clicked = false;
        let mut cancel_clicked = false;
        // T2069 queue-section cancel request (T2153): recorded by the
        // section's callback inside the window closure, applied
        // after it via `cancel_export_by_id` (never while the queue
        // lock taken for the render is held).
        let mut queue_cancel_id: Option<crate::export_queue::ExportJobId> = None;
        egui::Window::new(title)
            .id(egui::Id::new("openeditor.export"))
            .open(&mut open)
            .show(ctx, |ui| {
                export_clicked = self.export_dialog.ui(ui, total_frames);
                // S60/T2153: visible one-line summary of the current
                // settings. The dialog `ui()` above edits the fields
                // but never renders `export_settings_summary`, so the
                // host shows it here (read-only; a headless pass
                // mutates nothing).
                ui.label(crate::export_dialog::export_settings_summary(
                    &self.export_dialog.settings,
                ));
                // Spec §9 P0-scope label (static text): eligible
                // typed projects now export through the native
                // queue runner (T1535/T1561), so the former
                // single-clip limitation label is replaced. The
                // dialog itself renders settings/progress only.
                ui.label(
                    "Cuts-only timeline export: one video track, contiguous clips. \
                     Transitions, effects, overlays and text clips are not supported \
                     yet and will be reported, not dropped.",
                );
                if running && ui.button(cancel_label.as_str()).clicked() {
                    cancel_clicked = true;
                }
                // Export queue section (T2069, T2153 wiring): the
                // dialog state's `ui()` borrow above has ended, so
                // this disjoint `export_queue` field can be locked
                // for the render inside the same window closure. The
                // callback only records the clicked id; the lock is
                // released at the end of this scope, before any
                // cancel mutates the queue below.
                {
                    let queue = self
                        .export_queue
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    crate::export_dialog::render_queue_section(ui, &queue, &mut |id| {
                        queue_cancel_id = Some(id);
                    });
                }
            });
        self.export_open = open;
        if let Some(id) = queue_cancel_id {
            // Applies the persist + status-line handling (and, for
            // the in-flight job, the runner-flag half) in
            // `cancel_export_by_id`.
            self.cancel_export_by_id(id);
            self.poll_export_job(ctx);
        }
        if cancel_clicked {
            self.cancel_export_job();
            self.poll_export_job(ctx);
        }
        if export_clicked {
            self.start_export();
        }
    }

    // -- unsaved-changes guard (T619) ------------------------------------

    /// Project display name for the window title: typed project name,
    /// else the raw loaded project's name, when present and non-blank.
    fn project_display_name(&self) -> Option<String> {
        self.project_file
            .as_ref()
            .map(|f| f.project.name.clone())
            .filter(|name| !name.trim().is_empty())
            .or_else(|| {
                self.project
                    .as_ref()
                    .and_then(|p| p.name.clone())
                    .filter(|name| !name.trim().is_empty())
            })
    }

    /// Push the current [`window_title`] (with `*` suffix while dirty) to
    /// the OS window, but only when it changed since the last send.
    fn sync_window_title(&mut self, ctx: &egui::Context) {
        let title = window_title(self.project_display_name().as_deref(), self.dirty);
        if self.last_window_title.as_deref() != Some(title.as_str()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.last_window_title = Some(title);
        }
    }

    /// Close entry point for File > Quit: prompt when dirty, close
    /// immediately when clean.
    fn request_close(&mut self, ctx: &egui::Context) {
        match close_guard(self.dirty) {
            CloseGuard::Allow => {
                // T1263 §A8.2 + T1250 §9: deterministic collab
                // disconnect + autosave shutdown before Close.
                self.collab_disconnect(false);
                self.shutdown_autosave_worker();
                ctx.send_viewport_cmd(egui::ViewportCommand::Close)
            }
            CloseGuard::Prompt => self.close_prompt_open = true,
        }
    }

    /// OS close button / Alt+F4 (T619). egui 0.29 reports this as
    /// [`egui::ViewportEvent::Close`] — exposed as
    /// `ViewportInfo::close_requested`; there is no `CloseRequested`
    /// variant in 0.29. For the root viewport the app exits after the
    /// frame unless the close is vetoed with
    /// [`egui::ViewportCommand::CancelClose`], which is what the dirty
    /// (Prompt) path sends before showing the dialog. The Allow path
    /// simply lets the close proceed.
    fn handle_close_request(&mut self, ctx: &egui::Context) {
        let requested = ctx.input(|input| input.viewport().close_requested());
        if !requested {
            return;
        }
        match close_guard(self.dirty) {
            CloseGuard::Allow => {
                // T1263 §A8.2 + T1250 §9: OS close proceeds after this
                // frame — disconnect + join the autosave worker now
                // (idempotent; an echoed close rehits with `None`).
                self.collab_disconnect(false);
                self.shutdown_autosave_worker();
                self.close_prompt_open = false;
            }
            CloseGuard::Prompt => {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.close_prompt_open = true;
            }
        }
    }

    /// Apply a dialog answer via the pure [`close_resolution`] machine.
    /// `Save` runs [`Self::save_project`] first (which clears `dirty` on
    /// success) and only closes when it returned `true`; a failed or
    /// cancelled save stays in the dialog. `Discard` / successful `Save`
    /// clear `dirty` before sending `Close`, so a `ViewportEvent::Close`
    /// echoed by the backend for our own close command takes the Allow
    /// path instead of re-prompting.
    fn apply_close_choice(&mut self, ctx: &egui::Context, choice: CloseChoice) {
        let saved = matches!(choice, CloseChoice::Save) && self.save_project();
        match close_resolution(choice, saved) {
            CloseResolution::Close => {
                self.dirty = false;
                self.close_prompt_open = false;
                // T1263 §A8.2 + T1250 §9: after the save resolution,
                // before Close — on Discard this prevents a
                // post-discard write resurrecting discarded edits.
                self.collab_disconnect(false);
                self.shutdown_autosave_worker();
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            CloseResolution::StayOpen => {
                if matches!(choice, CloseChoice::Cancel) {
                    self.close_prompt_open = false;
                }
                // Failed/cancelled Save: keep the dialog open (the
                // status line already explains why the save did not land).
            }
        }
    }

    /// Save / Discard / Cancel confirmation shown while `dirty` when a
    /// close is requested. The window's own close (X) button counts as
    /// Cancel.
    fn close_confirm_dialog(&mut self, ctx: &egui::Context) {
        if !self.close_prompt_open {
            return;
        }
        let mut choice: Option<CloseChoice> = None;
        let mut open = true;
        egui::Window::new(self.i18n.t("Unsaved changes", &[]))
            .id(egui::Id::new("openeditor.unsaved-changes"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.label(
                    self.i18n
                        .t("The current project has unsaved changes. Save before closing?", &[]),
                );
                ui.horizontal(|ui| {
                    if ui.button(self.i18n.t("Save", &[])).clicked() {
                        choice = Some(CloseChoice::Save);
                    }
                    if ui.button(self.i18n.t("Discard", &[])).clicked() {
                        choice = Some(CloseChoice::Discard);
                    }
                    if ui.button(self.i18n.t("Cancel", &[])).clicked() {
                        choice = Some(CloseChoice::Cancel);
                    }
                });
            });
        if !open && choice.is_none() {
            choice = Some(CloseChoice::Cancel);
        }
        if let Some(choice) = choice {
            self.apply_close_choice(ctx, choice);
        }
    }

    // -- welcome / project lifecycle -----------------------------------

    /// First-run onboarding wizard (T1120 §3.2): rendered from the
    /// Welcome arm *instead of* `welcome::show_welcome_panel` while
    /// the frozen `show_onboarding` gate is on and the flow is not
    /// complete, so the frame keeps exactly one `CentralPanel` (the
    /// welcome panel owns one too — two in one frame is the bug to
    /// avoid). Advance/skip transitions persist via
    /// `Settings::save()` — the embedded `settings.onboarding_state`
    /// field is canonical, never the standalone `onboarding` file
    /// helpers, which would diverge into a second store (T1120
    /// §2.2/§3.3). Reaching `Done` (advancing past Shortcuts, or
    /// skip) clears the frozen flag locally so the normal welcome
    /// panel shows same-session; the persisted `Done` state hides
    /// the wizard from next launch. The frozen flag itself is never
    /// re-evaluated mid-session (T1120 §3.1).
    fn show_onboarding_panel(&mut self, ctx: &egui::Context) {
        let step = self.settings.onboarding_state.current();
        let progress = self.settings.onboarding_state.progress_label();
        let description = match step {
            crate::onboarding::OnboardingStep::Welcome => {
                "Create a new project or open a recent one to get started."
            }
            crate::onboarding::OnboardingStep::Format => {
                "Choose a project format — size and frame rate — for your edit."
            }
            crate::onboarding::OnboardingStep::Templates => {
                "Browse templates to start from a ready-made layout, or a blank project."
            }
            crate::onboarding::OnboardingStep::Shortcuts => {
                "Review the keymap any time via Help > Keyboard Shortcuts."
            }
            crate::onboarding::OnboardingStep::Done => "You're all set.",
        };
        let next_label = if step == crate::onboarding::OnboardingStep::Shortcuts {
            "Finish"
        } else {
            "Next"
        };
        let mut advance = false;
        let mut skip = false;
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.vertical_centered(|ui| {
                ui.heading("Welcome to OpenEditor");
                ui.label(progress.as_str());
                ui.label(step.label());
                ui.label(description);
                if ui.button(next_label).clicked() {
                    advance = true;
                }
                if ui.button("Skip").clicked() {
                    skip = true;
                }
            });
        });
        if advance {
            self.settings.onboarding_state.advance();
            let _ = self.settings.save();
            if self.settings.onboarding_state.is_complete() {
                self.show_onboarding = false;
            }
        }
        if skip {
            self.settings.onboarding_state.skip();
            let _ = self.settings.save();
            if self.settings.onboarding_state.is_complete() {
                self.show_onboarding = false;
            }
        }
    }

    /// First-run coach-mark tour (T1968 mount of the T1680 data
    /// layer + T1746 overlay): starts once per app session when the
    /// onboarding flow is complete (`coach_started` latch, so a
    /// finish/dismiss is never re-triggered same-session), then
    /// renders one unseen `Welcome`-step mark at a time from
    /// `update()` after the welcome/editor dispatch. `Next` only
    /// advances the index via [`coach_action_advance`] — recording
    /// seen on `Next` would shrink the recomputed unseen list under
    /// the index — while `Finish`/`Dismiss` record the current mark
    /// seen ([`crate::onboarding::OnboardingState::mark_seen`]) and
    /// end the tour. T2296: the card is anchored to the panel the
    /// mark describes via [`coach_anchor_pos`] over the persisted
    /// panel rects from [`coach_panel_rects`] (media pool /
    /// inspector inside their panels, timeline card above its
    /// panel; preview and menu/window marks stay centred) instead
    /// of always floating centred over the preview.
    ///
    /// T2200 live-GUI fixes: (a) the tour is gated to the editor
    /// screen via [`coach_visible_on_screen`] — it previously
    /// rendered (and consumed its one-shot latch) on the Welcome
    /// screen, describing editor panels that do not exist there;
    /// while gated off it does not start at all. (b) The card is
    /// rendered app-side in an explicit foreground [`egui::Area`]
    /// (`Order::Foreground`, interactable, immovable) instead of
    /// the `egui::Window` inside
    /// [`crate::onboarding::show_coach_mark`], so Next/Dismiss are
    /// registered in the topmost interactable layer with no
    /// window move/resize widgets competing in that layer — in the
    /// live app the window form's buttons never fired (clicks on
    /// the centred card changed nothing, same-session panel
    /// buttons worked). The [`coach_action_advance`] state machine
    /// is unchanged by T2296 (placement only).
    fn coach_overlay_ui(&mut self, ctx: &egui::Context) {
        if !coach_visible_on_screen(self.screen) {
            return;
        }
        if !self.coach_started && self.settings.onboarding_state.is_complete() {
            self.coach_started = true;
            if self.active_coach.is_none()
                && crate::onboarding::next_unseen_coach_mark(
                    &self.settings.onboarding_state,
                    crate::onboarding::OnboardingStep::Welcome,
                )
                .is_some()
            {
                self.active_coach = Some(0);
            }
        }
        let Some(active) = self.active_coach else {
            return;
        };
        let marks = crate::onboarding::unseen_coach_marks(
            &self.settings.onboarding_state,
            crate::onboarding::OnboardingStep::Welcome,
        );
        if active >= marks.len() {
            self.active_coach = None;
            return;
        }
        let mark = marks[active];
        let mark_id = mark.id;
        let total = marks.len();
        // T2200: render the card app-side in a foreground Area
        // (same content/progress/primary-button semantics as
        // `crate::onboarding::render_coach_mark_overlay`) so the
        // buttons sit in the topmost interactable layer — see the
        // fn doc above. T2296: placement anchored per mark below.
        let primary_is_finish = total > 0 && active + 1 >= total;
        let screen = ctx.screen_rect();
        let size = egui::vec2(
            crate::onboarding::COACH_TOOLTIP_WIDTH,
            crate::onboarding::COACH_TOOLTIP_ESTIMATED_HEIGHT,
        );
        // T2296: anchor the card to the panel the mark describes
        // (loaded persisted panel rects; default-sized fallback on
        // the first/headless frame) instead of always centring it
        // over the preview; preview/export/menu marks stay centred
        // inside `coach_anchor_pos`.
        let pos = coach_anchor_pos(mark_id, coach_panel_rects(ctx), size, screen);
        let style = ctx.style();
        let mut action = crate::onboarding::CoachOverlayAction::None;
        egui::Area::new(egui::Id::new("openeditor.coach-mark"))
            .order(egui::Order::Foreground)
            .interactable(true)
            .default_width(crate::onboarding::COACH_TOOLTIP_WIDTH)
            .fixed_pos(pos)
            .constrain_to(screen)
            .show(ctx, |ui| {
                egui::Frame::window(&style).show(ui, |ui| {
                    ui.set_width(crate::onboarding::COACH_TOOLTIP_WIDTH);
                    ui.label(egui::RichText::new(mark.title).strong());
                    ui.add(egui::Label::new(mark.body).wrap());
                    ui.label(format!("Step {} of {}", active + 1, total));
                    ui.horizontal(|ui| {
                        let primary_label = if primary_is_finish { "Finish" } else { "Next" };
                        if ui.button(primary_label).clicked() {
                            action = if primary_is_finish {
                                crate::onboarding::CoachOverlayAction::Finish
                            } else {
                                crate::onboarding::CoachOverlayAction::Next
                            };
                        }
                        if ui.button("Dismiss").clicked() {
                            action = crate::onboarding::CoachOverlayAction::Dismiss;
                        }
                    });
                });
            });
        if matches!(
            action,
            crate::onboarding::CoachOverlayAction::Finish
                | crate::onboarding::CoachOverlayAction::Dismiss
        ) {
            self.settings.onboarding_state.mark_seen(mark_id);
        }
        self.active_coach = coach_action_advance(Some(active), total, action);
    }

    /// Welcome screen composition with the mounted new-project form
    /// (T2189): owns the frame's single `CentralPanel` (exactly what
    /// [`welcome::show_welcome_panel`] would, with the same no-op
    /// thumbnail loader `show_welcome_panel` injects), renders
    /// [`welcome::render_new_project_form`] bound to
    /// [`Self::new_project_spec`] ahead of [`welcome::show_welcome`]
    /// — the only app-side interleaving point, since the format
    /// cards render *inside* `show_welcome` (`welcome.rs` unchanged:
    /// a card click emits `WelcomeAction::NewProject(preset)`, which
    /// [`Self::handle_welcome_action`] merges with the typed name) —
    /// followed by a Create button that confirms the form draft as
    /// `sanitize_spec(self.new_project_spec.clone())`. The typed
    /// name stays verbatim while editing (see `render_new_project_form`);
    /// sanitization happens only at this confirm site and in
    /// `handle_welcome_action`. Returns the welcome action for the
    /// caller to dispatch (recovery drain first, as before).
    fn show_welcome_with_new_project_form(
        &mut self,
        ctx: &egui::Context,
    ) -> welcome::WelcomeAction {
        let mut action = welcome::WelcomeAction::None;
        let mut create_with_form_spec = false;
        egui::CentralPanel::default().show(ctx, |ui| {
            // T2299: centre the form in a fixed-width column so it
            // lines up with the centred welcome content below
            // instead of hugging the panel's left edge. The outer
            // scope is `vertical_centered` (top-down, horizontally
            // centred widgets): egui 0.29's `horizontal_centered`
            // instead allocates the full remaining height and
            // centres on the cross (vertical) axis, which would
            // leave a 420-wide child at the left edge.
            ui.add_space(12.0);
            ui.vertical_centered(|ui| {
                ui.allocate_ui_with_layout(
                    egui::vec2(420.0, 0.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.label(
                            egui::RichText::new("New project details")
                                .size(18.0)
                                .strong(),
                        );
                        ui.add_space(8.0);
                        let _ =
                            welcome::render_new_project_form(ui, &mut self.new_project_spec);
                        if ui.button("Create new project").clicked() {
                            create_with_form_spec = true;
                        }
                    },
                );
            });
            ui.add_space(16.0);
            ui.separator();
            action = welcome::show_welcome(ui, &mut self.welcome);
            // T2269: `status_line`'s persistent channel on Welcome
            // (the editor bottom status bar does not exist here):
            // an open failure from Browse/Open lands here from the
            // next frame and stays until replaced, complementing
            // the transient toast rendered in `update`'s Welcome
            // arm. The non-empty guard keeps an empty line invisible.
            if !self.status_line.is_empty() {
                ui.add_space(8.0);
                ui.weak(self.status_line.as_str());
            }
        });
        if create_with_form_spec {
            action = welcome::WelcomeAction::NewProject(welcome::sanitize_spec(
                self.new_project_spec.clone(),
            ));
        }
        action
    }

    fn handle_welcome_action(&mut self, action: welcome::WelcomeAction) {
        // T1652/T1694: the welcome render already toggled
        // `welcome.pinned` for a PinToggle (it is notification-only,
        // see `welcome::WelcomeAction::PinToggle`) — persist it
        // verbatim; never re-toggle here, and never enter the editor.
        if matches!(action, welcome::WelcomeAction::PinToggle(_)) {
            self.settings
                .set_pinned_recent_projects(self.welcome.pinned.clone());
            let _ = self.settings.save();
            return;
        }
        // T2217 (T2196 follow-up; documented snippet on
        // `welcome::WelcomeAction::BrowseProject`): intercept BEFORE
        // the `apply_welcome_action` delegation below (which no-ops
        // BrowseProject to `None`), mirroring the PinToggle intercept
        // above. Show the native open dialog seeded from
        // `settings.last_open_dir`, map the result through the pure
        // [`browse_project_target`] seam, and open a picked path via
        // [`Self::open_project_path`] — which sets the success/failure
        // `status_line` and enters the editor on success — falling
        // back to the welcome screen on failure exactly like the
        // `OpenProject` hook branch below. A cancelled dialog
        // ([`BrowseOutcome::Cancelled`]) stays on welcome untouched:
        // no project created, no screen change.
        if matches!(action, welcome::WelcomeAction::BrowseProject) {
            let picked = project_io::pick_open_project_with_dir(
                "Open OpenReel Project",
                self.settings
                    .last_open_dir
                    .as_deref()
                    .map(std::path::Path::new),
            );
            if let BrowseOutcome::Picked(path) = browse_project_target(picked) {
                if !self.open_project_path(path) {
                    self.screen = welcome::AppScreen::Welcome;
                    self.welcome.refresh();
                    // T1250 §8.1: returning to Welcome re-checks recovery.
                    self.welcome_recovery_checked_for = None;
                }
            }
            return;
        }
        // T2189 confirm site for a new project: a preset-card click
        // arrives as `NewProject(preset)` (the cards render inside
        // `welcome::show_welcome_with_thumb_loader`); merge it with
        // the form draft so the created project takes the preset's
        // dimensions + fps but keeps the typed name, then sanitize
        // at this creation boundary (blank name -> "Untitled", fps
        // clamped) and sync the draft to the confirmed spec. The
        // form's Create button confirms the same way: it sends
        // `NewProject(sanitized_form_spec)`, for which this merge is
        // idempotent (preset == form spec; name re-sanitized).
        // `UseTemplate` is deliberately untouched: a template keeps
        // its derived spec.
        let mut confirmed_new_project_spec: Option<welcome::NewProjectSpec> = None;
        let action = match action {
            welcome::WelcomeAction::NewProject(preset) => {
                let merged = apply_preset_to_new_project_spec(&self.new_project_spec, &preset);
                let sanitized = welcome::sanitize_spec(merged);
                self.new_project_spec = sanitized.clone();
                confirmed_new_project_spec = Some(sanitized.clone());
                welcome::WelcomeAction::NewProject(sanitized)
            }
            other => other,
        };
        let was_welcome = self.screen.is_welcome();
        let hook =
            welcome::apply_welcome_action(&mut self.screen, &mut self.welcome_default, action);
        match hook {
            Some(path) => {
                // apply_welcome_action already entered the editor; fall
                // back to the welcome screen if the load fails.
                if !self.open_project_path(path) {
                    self.screen = welcome::AppScreen::Welcome;
                    self.welcome.refresh();
                    // T1250 §8.1: returning to Welcome re-checks recovery.
                    self.welcome_recovery_checked_for = None;
                }
            }
            None => {
                if was_welcome && self.screen.is_editor() {
                    // T2189: `apply_welcome_action` already stored the
                    // confirmed spec in `welcome_default.spec`; assert
                    // it explicitly so `new_project_from_welcome` (and
                    // thus `minimal_project_file(&state)`) reads the
                    // sanitized form/preset spec, name included.
                    if let Some(spec) = &confirmed_new_project_spec {
                        if let Some(state) = self.welcome_default.as_mut() {
                            state.spec = spec.clone();
                        }
                    }
                    self.new_project_from_welcome();
                }
            }
        }
    }

    fn new_project_from_welcome(&mut self) {
        let Some(state) = self.welcome_default.clone() else {
            self.screen = welcome::AppScreen::Welcome;
            self.welcome_recovery_checked_for = None;
            return;
        };
        let spec = state.spec.clone();
        let mut file = minimal_project_file(&state);
        if let Some(template_id) = state.template_id.as_deref() {
            if let Some(template) = crate::templates::template_by_id(template_id) {
                file = crate::templates::apply_template(template, file);
            }
        }
        let value = serde_json::to_value(&file).unwrap_or(Value::Null);
        self.project_file = Some(file);
        self.project = Some(project_io::ProjectModel::from_value(
            PathBuf::new(),
            value,
        ));
        self.rebuild_from_project();
        // T619/T1250 §5: a brand-new project exists only in memory (no
        // path on disk yet), so it counts as unsaved until the first
        // save. Routed through `mark_dirty` (the single funnel; no
        // worker exists for a pathless project, so refresh is a no-op).
        self.mark_dirty();
        self.status_line = format!(
            "New project ({}x{} @{} fps) — unsaved",
            spec.width, spec.height, spec.fps
        );
    }

    /// Load `path` via [`project_io::load_project`]; on success the
    /// editor shows the rebuilt timeline. Returns success.
    fn open_project_path(&mut self, path: PathBuf) -> bool {
        match project_io::load_project(&path) {
            Ok(model) => {
                self.project_file = serde_json::from_value(model.value.clone()).ok();
                let name = model
                    .name
                    .clone()
                    .unwrap_or_else(|| "Untitled".to_string());
                self.project = Some(model);
                // T1720 project lock (design §5.3 order: load ->
                // acquire -> rebuild/display). Acquire BEFORE rebuild
                // into a local: rebuild drops the OLD guard when the
                // project path changes, and the local is only stored
                // afterwards, so it cannot drop the just-acquired
                // guard. A failed load never reaches here, so the
                // previous project's lock stays held (§5.3 step 1).
                // Re-opening the path we already hold keeps the
                // existing guard (a fresh acquire would see our own
                // lock as HeldBy).
                let target_lock_path = project_io::lock_path_for(&path);
                let already_held = self.project_lock.as_ref().is_some_and(|guard| {
                    guard.lock_path() == target_lock_path.as_path() && !guard.lost()
                });
                let mut pending_guard: Option<crate::project_io::ProjectLockGuard> = None;
                let mut readonly_holder: Option<String> = None;
                let mut lock_note = String::new();
                if !already_held {
                    match crate::project_io::ProjectLockGuard::acquire(
                        &path,
                        env!("CARGO_PKG_VERSION"),
                    ) {
                        Ok(guard) => pending_guard = Some(guard),
                        Err(crate::project_io::LockAcquireError::HeldBy(info)) => {
                            // Design §5.2: load still succeeds and the
                            // editor opens read-only-for-writing
                            // behind the banner (never refuse here).
                            let holder = describe_lock_holder(&info);
                            lock_note = format!(" — read-only (open elsewhere: {holder})");
                            readonly_holder = Some(holder);
                        }
                        Err(crate::project_io::LockAcquireError::Io(reason)) => {
                            // Design §5.4: unsupported is editable.
                            lock_note =
                                format!(" — could not lock ({reason}) — editing without a lock");
                        }
                    }
                }
                self.rebuild_from_project();
                if !already_held {
                    // Assignment releases the old guard (design §7:
                    // after the new acquire outcome is known).
                    self.project_lock = pending_guard;
                    self.project_lock_readonly = readonly_holder;
                }
                self.screen = welcome::AppScreen::Editor;
                self.status_line = format!("Opened {name} ({}){lock_note}", path.display());
                true
            }
            Err(e) => {
                self.set_status_error(format!("Open failed: {e}"));
                false
            }
        }
    }

    /// Rebuild every mirror (timeline clips, media pool, native text
    /// clips, transport duration/fps, preview source) from the current
    /// project. Falls back to `ProjectModel.duration_seconds` when the
    /// typed parse failed.
    fn rebuild_from_project(&mut self) {
        self.media_pool.clear();
        self.timeline_clips.clear();
        self.clip_media.clear();
        self.text_clips.clear();
        self.selected_clip = None;
        self.inspector_props = None;
        self.inspector_synced_to = None;
        self.inspector_seeded_for = None;
        self.undo_stack.clear();
        // T619: mirrors were just rebuilt from the loaded model, so the
        // project is clean again (callers re-dirty when appropriate,
        // e.g. a brand-new never-saved project).
        self.dirty = false;
        // T1720 project lock (design §5.3/§7): drop the held lock when
        // the rebuilt project is pathless or lives at a different path
        // (open-other / new-project replace the lock's project), but
        // keep it when the path is unchanged (template-apply rebuild,
        // same-path reload) so its heartbeat never lapses.
        let rebuilt_path = self.project.as_ref().and_then(|model| {
            if model.path.as_os_str().is_empty() {
                None
            } else {
                Some(model.path.clone())
            }
        });
        let lock_mismatched = self.project_lock.as_ref().is_some_and(|guard| {
            match &rebuilt_path {
                Some(path) => {
                    let expected = crate::project_io::lock_path_for(path);
                    guard.lock_path() != expected.as_path()
                }
                None => true,
            }
        });
        if lock_mismatched {
            self.project_lock = None;
            self.project_lock_readonly = None;
        }
        self.preview.clear_source();
        // T2291: a rebuilt project starts on the Program monitor (the
        // Source target belonged to the replaced project's selection).
        self.preview_tab = PreviewTab::Program;
        self.waveform_peaks.clear();
        self.waveform_rx = None;
        self.waveform_for = None;
        // T2043: a new project gets fresh thumbnails -- forget
        // in-flight/failed ids from the replaced pool (a late
        // worker result for a stale id is dropped by the drain's
        // `attach_thumb` false case; the channel pair is kept).
        self.thumb_inflight.clear();
        self.thumb_failed.clear();
        // T1435: stop preview audio with the project it belonged to
        // (unload joins the reader + deletes the owned temp; the
        // lazy handle itself is kept for the next load).
        self.audio_preview.unload();
        self.audio_snapshot = None;
        self.audio_source_key = None;
        self.audio_volume_bits = None;
        // PREVIEW-AUDIO-P1 §4/D4: project switch resets the programme
        // state machine — bump the generation (late results for the
        // old project are discarded + their temp deleted), drop the
        // pending receiver (the worker then deletes its own temp on
        // send failure, D5), and mark stale so the first play after
        // the switch always runs the render check. Never render here.
        self.audio_programme_generation =
            self.audio_programme_generation.wrapping_add(1);
        self.audio_programme_loaded_hash = None;
        self.audio_programme_failed_hash = None;
        self.audio_programme_pending = None;
        self.audio_programme_awaiting_load = false;
        self.audio_programme_stale = true;
        // T757: project-tied panel mirrors reset here; the seeded
        // ones are rebuilt from the typed project below.
        self.captions_panel = crate::captions::CaptionsPanelState::default();
        self.transcript_panel = crate::transcript::TranscriptPanelState::default();
        // T1293 §7.4: drop any in-flight transcription receiver so a
        // stale job cannot land segments in the new project (the
        // detached worker still deletes its temp WAV; its send then
        // fails silently). T2179: likewise drop any retained
        // measured words — they belong to the replaced project's
        // generated captions, whose panel was just reset above.
        self.transcribe_rx = None;
        self.pending_word_segments = None;
        self.markers_panel = crate::markers::MarkersPanelState::default();
        self.markers_last_snapshot = Vec::new();
        // T1263 §A8.1: a collab session belongs to one project room,
        // and cloud share provenance is `None` there — drop both on
        // every project switch (rebuild is the single funnel).
        self.collab_disconnect(false);
        self.share_state.reset();
        self.share_upload_path = None;
        self.mixer_state = crate::mixer::MixerState::default();
        self.mixer_bindings.clear();
        self.transitions_state = crate::transitions::TransitionsState::default();
        self.transitions_track = None;
        self.keyframes_panel = crate::keyframes::KeyframesPanelState::default();
        self.effect_state = crate::effects::EffectState::default();
        // T2244: the speed panel state resets with the effects state
        // on project switch (it reseeds per selected clip in
        // `reconcile_inspector`).
        self.speed_state = crate::speed::SpeedState::default();
        // T1280: WB resets with the shared effect state on project
        // switch (symmetry decision, APP-BUNDLE-3B-SEQUENCE §S6).
        self.color_wb = crate::color::ColorPanelState::default();
        self.shape_overlay_clips.clear();
        self.shape_selected = None;
        // T1727: a project rebuild closes any template preview (its
        // edits belong to the pre-rebuild project); the held
        // `template_id` is kept until the next `open_for`.
        self.template_preview.close();
        self.transport = transport::TransportState::default();
        self.timeline_view = transport::TimelineViewState::default();
        self.timeline = timeline::TimelineState::default();

        let mut duration = self
            .project
            .as_ref()
            .and_then(|p| p.duration_seconds)
            .unwrap_or(0.0);

        if let Some(f) = &self.project_file {
            let fps = f.project.settings.frame_rate;
            if fps.is_finite() && fps > 0.0 {
                self.transport.set_fps(fps);
            }
            for item in &f.project.media_library.items {
                if let Some(path) = media_path(item) {
                    self.media_pool.add_path(&path);
                }
            }
            for (track_idx, track) in f.project.timeline.tracks.iter().enumerate() {
                for clip in &track.clips {
                    let media = f
                        .project
                        .media_library
                        .items
                        .iter()
                        .find(|m| m.id == clip.media_id);
                    let label = clip
                        .label
                        .clone()
                        .filter(|s| !s.is_empty())
                        .or_else(|| media.map(|m| m.name.clone()))
                        .unwrap_or_else(|| clip.id.clone());
                    let kind = inspector_kind_for(
                        media.map(|m| m.media_type),
                        track.track_type,
                    );
                    // T1081 H1: seed the mirror's bare `keyframe_secs`
                    // from the model lanes (sorted deduped union of lane
                    // times; `derived_keyframe_secs` over
                    // `model::Clip::keyframes`).
                    let clip_path = media.and_then(media_path);
                    let mut mirror = timeline::TimelineClip::new(
                        track_idx,
                        clip.start_time as f32,
                        clip.duration as f32,
                        label,
                        color_for_kind(kind),
                    )
                    .with_keyframes(crate::keyframes::derived_keyframe_secs_from_model(
                        &clip.keyframes,
                    ));
                    // Cached peaks (3B-1 item 6, T1496 pattern):
                    // cache-only lookup at the pool bucket count, no
                    // decode spawn in rebuild (the waveform worker
                    // refreshes later). A cache miss keeps `peaks: None`.
                    if let Some(path) = &clip_path {
                        if let Some(peaks) = waveform::cached_peaks_for_media(
                            path,
                            media_pool::TIMELINE_CLIP_PEAK_BUCKETS,
                        ) {
                            if !peaks.is_empty() {
                                mirror = mirror.with_peaks(peaks);
                            }
                        }
                    }
                    self.timeline_clips.push(mirror);
                    self.clip_media.push(ClipMediaRef {
                        model_clip_id: Some(clip.id.clone()),
                        model_media_id: Some(clip.media_id.clone()),
                        path: clip_path,
                        kind,
                        text_id: None,
                    });
                }
            }
            if let Some(texts) = &f.project.text_clips {
                for tc in texts {
                    // T1261 T1: seed via the bridge mapper (sanitized
                    // times/font, guarded hex parse, stroke outline);
                    // mirror pushes below are unchanged.
                    self.text_clips.push(text_clip::TextClip::from_model(tc));
                    let track_idx = f
                        .project
                        .timeline
                        .tracks
                        .iter()
                        .position(|t| t.id == tc.track_id)
                        .unwrap_or(0);
                    self.timeline_clips.push(
                        timeline::TimelineClip::new(
                            track_idx,
                            tc.start_time as f32,
                            tc.duration as f32,
                            tc.text.clone(),
                            color_for_kind(inspector::ClipKind::Text),
                        )
                        .with_keyframes(crate::keyframes::derived_keyframe_secs_from_model(
                            &tc.keyframes,
                        )),
                    );
                    self.clip_media.push(ClipMediaRef {
                        model_clip_id: Some(tc.id.clone()),
                        model_media_id: None,
                        path: None,
                        kind: inspector::ClipKind::Text,
                        text_id: Some(tc.id.clone()),
                    });
                }
            }
            // T757: seed the project-tied panels from the typed model
            // (captions/transcript share the subtitle list; the mixer
            // keeps its track-index bindings for write-back).
            self.captions_panel =
                crate::captions::CaptionsPanelState::from_model(&f.project.timeline.subtitles);
            self.transcript_panel = crate::transcript::TranscriptPanelState::from_model(
                &f.project.timeline.subtitles,
            );
            // T1408 snippet C: from_model() resets the Whisper
            // settings to None; re-seed from Settings so project
            // (re)loads keep the configured model/language.
            self.transcript_panel
                .set_whisper_model_path(self.settings.whisper_model_path.clone());
            self.transcript_panel
                .set_whisper_language(self.settings.whisper_language.clone());
            self.markers_panel =
                crate::markers::MarkersPanelState::from_model(&f.project.timeline.markers);
            // T1248 §2: snapshot the seeded vec so merely opening the
            // panel (or a selection click) never counts as a change.
            self.markers_last_snapshot = self.markers_panel.markers.clone();
            // T2303 (MIGRATION 3.6.4): seed the transitions panel
            // from the first typed track's stored pair transitions
            // (`transition_cuts_from_track` inverse of the panel
            // write-back); `transitions_window` reseeds when the
            // panel track changes. Seeding alone never dirties.
            self.transitions_state = f
                .project
                .timeline
                .tracks
                .first()
                .map(|first_track| {
                    crate::transitions::seed_transitions_state_from_track_cuts(
                        &crate::transitions::transition_cuts_from_track(first_track),
                    )
                })
                .unwrap_or_default();
            self.transitions_track = if f.project.timeline.tracks.is_empty() {
                None
            } else {
                Some(0)
            };
            let (mut mixer_state, mixer_bindings) =
                crate::mixer::mixer_state_and_bindings_from_tracks(&f.project.timeline.tracks);
            mixer_state.sync_master_from_timeline(&f.project.timeline);
            self.mixer_state = mixer_state;
            self.mixer_bindings = mixer_bindings;
            // T1114/T1211: the shapes module's project snapshot is the
            // mapper (its legacy full-frame rect for unit-scale clips
            // is intentional and pinned there); no private mapper here.
            self.shape_overlay_clips =
                crate::shapes::shapes_snapshot_from_project(&f.project);
            if f.project.timeline.duration.is_finite() && f.project.timeline.duration > 0.0 {
                duration = f.project.timeline.duration;
            }
        }

        let max_end = self
            .timeline_clips
            .iter()
            .map(|c| c.end_sec() as f64)
            .fold(0.0, f64::max);
        if max_end > duration {
            duration = max_end;
        }
        self.transport.set_duration(duration);
        self.timeline.duration_sec = duration as f32;
        self.timeline_view.px_per_sec = timeline::DEFAULT_PX_PER_SEC;
        self.timeline.px_per_sec = self.timeline_view.px_per_sec;
        self.sync_undo_clips_from_timeline();

        let first_visual = self.clip_media.iter().position(|m| {
            m.path.is_some()
                && matches!(
                    m.kind,
                    inspector::ClipKind::Video | inspector::ClipKind::Image
                )
        });
        if let Some(idx) = first_visual {
            self.load_preview_for_selection(idx);
        }
        // T1250 §6.1: (re)spawn the autosave worker for the just-loaded
        // project — last statement, after the new assignment, so the
        // restart's gates (non-empty path + typed model) see the new
        // project. A pathless new project shuts the old worker down
        // and spawns none until its first manual save.
        self.restart_autosave_worker();
    }

    /// Push mirror start/duration edits back into the typed project by
    /// model clip id (loaded clips and pool-added clips), sync mirror
    /// `keyframe_secs` edits into the model lanes (see the write-back
    /// block below), and refresh `modifiedAt` / timeline duration.
    /// Text clips are applied to the typed model immediately on
    /// add/edit/move/trim/delete instead (text_clip bridge, T1261)
    /// and need no write-back here. Shape clips are written back
    /// below (apply + deletion diff, T1211 obligation 4a).
    fn sync_typed_from_mirror(&mut self) {
        let Some(f) = &mut self.project_file else {
            return;
        };
        f.project.modified_at = now_ms();
        let max_end = self
            .timeline_clips
            .iter()
            .map(|c| c.end_sec() as f64)
            .fold(0.0, f64::max);
        let duration = self.transport.duration_sec.max(max_end);
        if duration > 0.0 {
            f.project.timeline.duration = duration;
        }
        for (i, clip) in self.timeline_clips.iter().enumerate() {
            let Some(cid) = self
                .clip_media
                .get(i)
                .and_then(|m| m.model_clip_id.as_deref())
            else {
                continue;
            };
            let mut found = false;
            for track in &mut f.project.timeline.tracks {
                if found {
                    break;
                }
                if let Some(mc) = track.clips.iter_mut().find(|c| c.id == cid) {
                    mc.start_time = clip.start_sec as f64;
                    mc.duration = clip.duration_sec as f64;
                    // Keyframe write-back (T1248): the bridge panel edits
                    // bare mirror secs, not panel views, so
                    // `apply_panel_views_to_clip` (view/id merge) has no
                    // valid input here. Instead diff the mirror secs
                    // against the model-derived union and replay only
                    // the difference through the synchronized lane
                    // writes: removed times drop every lane key at that
                    // time, added times seed every existing lane at its
                    // interpolated value. Untouched keys (ids, easing,
                    // handles, non-numeric values) are never rewritten,
                    // and an unchanged mirror is a no-op. Two limits,
                    // both deliberate: a model id shared by several
                    // mirror clips (split/duplicate/freeze clones) is
                    // skipped — its bare secs are rebased pieces, not
                    // edits to the one model clip — and an added time
                    // on a lane-less clip inserts nothing (no lane to
                    // seed; inventing a property would fabricate data).
                    let shared_model_id = self
                        .clip_media
                        .iter()
                        .filter(|meta| meta.model_clip_id.as_deref() == Some(cid))
                        .count()
                        > 1;
                    if !shared_model_id {
                        let baseline_secs =
                            crate::keyframes::derived_keyframe_secs_from_model(&mc.keyframes);
                        let has_near = |secs: &[f32], sec: f32| {
                            secs.iter().any(|&stored| {
                                stored.is_finite()
                                    && (stored - sec).abs()
                                        <= crate::keyframes::KEYFRAME_SECS_EPS
                            })
                        };
                        for &sec in &baseline_secs {
                            if !has_near(&clip.keyframe_secs, sec) {
                                crate::keyframes::remove_keyframe_time_synchronized(
                                    mc,
                                    f64::from(sec),
                                );
                            }
                        }
                        let seed_lanes = crate::keyframes::lane_properties(&mc.keyframes);
                        if !seed_lanes.is_empty() {
                            let interpolation = self.keyframes_panel.interpolation;
                            for &sec in &clip.keyframe_secs {
                                if !sec.is_finite()
                                    || sec < 0.0
                                    || has_near(&baseline_secs, sec)
                                {
                                    continue;
                                }
                                let mut mint = |property: &str, at_sec: f64| {
                                    format!("{cid}-keyframe-{property}-{at_sec}")
                                };
                                crate::keyframes::add_keyframe_time_synchronized(
                                    mc,
                                    f64::from(sec),
                                    &seed_lanes,
                                    interpolation,
                                    &mut mint,
                                );
                            }
                        }
                    }
                    found = true;
                }
            }
        }
        // Shapes write-back (T1211 obligation 4a): apply the overlay
        // vec into the model, then delete model ids no longer present
        // in the overlay. Unknown-kind gate (documented, shapes.rs
        // `apply_shapes_to_project`): overlays come from the
        // non-strict snapshot, which coerces an unknown future
        // `shape_type` to Rect — applying it back rewrites that clip
        // as "rectangle"; there is no preserving sync, so such clips
        // ride along with what the preview paints. Skipped entirely
        // when neither side has shapes (new projects keep
        // `shape_clips: None`). Limitation: `apply_*` updates matched
        // clips in place, so panel z-order edits are preview-only
        // until a replace-all sync exists.
        if !self.shape_overlay_clips.is_empty() || f.project.shape_clips.is_some() {
            let track_id = f
                .project
                .timeline
                .tracks
                .iter()
                .find(|t| t.track_type == model::TrackType::Graphics)
                .or_else(|| {
                    f.project
                        .timeline
                        .tracks
                        .iter()
                        .find(|t| t.track_type == model::TrackType::Text)
                })
                .map(|t| t.id.clone())
                .unwrap_or_else(|| "track-1".to_string());
            let overlays = self.shape_overlay_clips.clone();
            crate::shapes::apply_shapes_to_project(&mut f.project, &overlays, &track_id);
            let overlay_ids: Vec<String> = overlays.iter().map(|o| o.id.clone()).collect();
            let stale: Vec<String> = f
                .project
                .shape_clips
                .as_ref()
                .map(|clips| {
                    clips
                        .iter()
                        .map(|c| c.id.clone())
                        .filter(|id| !overlay_ids.contains(id))
                        .collect()
                })
                .unwrap_or_default();
            for id in stale {
                crate::shapes::remove_shape_from_project(&mut f.project, &id);
            }
        }
    }

    /// Save the project; returns whether the write landed on disk
    /// (T619: the close guard's Save path only closes on `true`, and
    /// only a successful save clears `dirty`). Reuses the known path
    /// when there is one, otherwise falls back to the save dialog
    /// (the pre-T750 behaviour, preserved exactly).
    fn save_project(&mut self) -> bool {
        self.save_project_inner(false)
    }

    /// Save As (T750): always show the save dialog first, then write
    /// to the chosen path. Shares [`Self::save_project_inner`] with
    /// plain Save, so the dirty/status semantics are identical —
    /// `dirty` clears and the current path updates only on success,
    /// a cancelled dialog keeps both untouched.
    fn save_project_as_dialog(&mut self) -> bool {
        self.save_project_inner(true)
    }

    fn save_project_inner(&mut self, force_dialog: bool) -> bool {
        if self.project.is_none() && self.project_file.is_none() {
            self.set_status_error(
                "No project to save. Use File > Open or create one from the welcome screen."
                    .to_string(),
            );
            return false;
        }
        self.sync_typed_from_mirror();
        let value = match &self.project_file {
            Some(f) => match serde_json::to_value(f) {
                Ok(v) => v,
                Err(e) => {
                    self.set_status_error(format!("Save failed (serialize): {e}"));
                    return false;
                }
            },
            None => self
                .project
                .as_ref()
                .map(|p| p.value.clone())
                .unwrap_or(Value::Null),
        };
        let existing = self.project.as_ref().and_then(|p| {
            if p.path.as_os_str().is_empty() {
                None
            } else {
                Some(p.path.clone())
            }
        });
        let default_name = self
            .project_file
            .as_ref()
            .map(|f| format!("{}.oreel", f.project.name))
            .unwrap_or_else(|| project_io::DEFAULT_PROJECT_FILE_NAME.to_string());
        // Kept for the T1720 lock gate below (`existing` is moved by
        // the target resolution that follows).
        let existing_for_lock = existing.clone();
        let target = if force_dialog {
            // Save As (T750): the known path is deliberately not reused.
            project_io::save_project_dialog(&default_name)
        } else {
            match existing {
                Some(p) => Some(p),
                None => project_io::save_project_dialog(&default_name),
            }
        };
        let Some(path) = target else {
            self.status_line = "Save cancelled".to_string();
            return false;
        };
        // T1720 project-lock write gate (design §6 step 2, phase 1),
        // before any bytes are written:
        // - plain save onto a lost lock: blocked outright;
        // - target not covered by our guard (no guard, read-only
        //   held-elsewhere open, Save As / first save): probe-acquire
        //   the target into `pending_lock`; HeldBy blocks with the
        //   holder named, Io proceeds editable (§5.4). A probe guard
        //   is adopted only after the write lands (§6 step 5) and
        //   dropped (releasing its lock file) on failure.
        let target_is_current = existing_for_lock.as_deref() == Some(path.as_path());
        let guard_lost = self
            .project_lock
            .as_ref()
            .is_some_and(|guard| guard.lost());
        if target_is_current && save_blocked_by_lock(self.project_lock.is_some(), guard_lost) {
            self.set_status_error(
                "Project lock lost - save blocked (another editor may have taken over this project)"
                    .to_string(),
            );
            return false;
        }
        let target_lock_path = project_io::lock_path_for(&path);
        let guard_covers_target = self
            .project_lock
            .as_ref()
            .is_some_and(|guard| guard.lock_path() == target_lock_path.as_path());
        let mut pending_lock: Option<crate::project_io::ProjectLockGuard> = None;
        if !guard_covers_target {
            match crate::project_io::ProjectLockGuard::acquire(
                &path,
                env!("CARGO_PKG_VERSION"),
            ) {
                Ok(guard) => pending_lock = Some(guard),
                Err(crate::project_io::LockAcquireError::HeldBy(info)) => {
                    let holder = describe_lock_holder(&info);
                    self.project_lock_readonly = Some(holder.clone());
                    self.set_status_error(format!(
                        "{} is open elsewhere ({holder}). Choose another name or close it there first.",
                        path.display()
                    ));
                    return false;
                }
                Err(crate::project_io::LockAcquireError::Io(_)) => {}
            }
        }
        // Typed projects write via `project_io::save_project_as`
        // (T733), which reaches the same atomic
        // `save_project`/`save_project_model` write; projects without
        // a typed mirror keep the raw-value `save_project` path above.
        let written: Result<PathBuf, String> = match &self.project_file {
            Some(f) => project_io::save_project_as(f, &path),
            None => project_io::save_project(&path, &value)
                .map(|()| path.clone())
                .map_err(|e| e.to_string()),
        };
        match written {
            Ok(written) => {
                // T1250 §6.2: same-path save → `mark_saved()` (drops
                // pending demand, restarts interval); Save-As/first
                // save → restart so the worker repoints at the new
                // path instead of autosaving beside the old one.
                let path_changed =
                    self.autosave_path.as_deref() != Some(written.as_path());
                self.project = Some(project_io::ProjectModel::from_value(written.clone(), value));
                self.dirty = false;
                // T1720 (design §6 step 5): the write landed on the
                // probe-acquired target, so adopt its guard — this
                // drops/releases the old lock — and clear read-only.
                if let Some(guard) = pending_lock.take() {
                    self.project_lock = Some(guard);
                    self.project_lock_readonly = None;
                }
                if path_changed {
                    self.restart_autosave_worker();
                } else if let Some(h) = &self.autosave_worker {
                    h.mark_saved();
                }
                self.status_line = format!("Saved {}", written.display());
                true
            }
            Err(e) => {
                // T1720 (design §6 step 5): no transfer on failure —
                // dropping the probe guard releases its lock file.
                drop(pending_lock);
                self.set_status_error(format!("Save failed: {e}"));
                false
            }
        }
    }

    // -- selection / preview / waveform --------------------------------

    fn load_preview_for_selection(&mut self, idx: usize) {
        let Some(meta) = self.clip_media.get(idx).cloned() else {
            return;
        };
        let Some(path) = meta.path.clone() else {
            return;
        };
        self.spawn_waveform(path.clone());
        if !matches!(
            meta.kind,
            inspector::ClipKind::Video | inspector::ClipKind::Image
        ) {
            return;
        }
        // T2302 early-return key is (path, scaled dims, loaded
        // quality) — NOT path alone as pre-T2302: the old key would
        // have kept a stale Full-size grab alive after the header
        // Quality dropdown changed, since the scaled dims only take
        // effect inside `set_source` below. A mismatch on any part
        // (new clip, resized composition, changed quality) reloads
        // the pane source at the new size — `set_source` ->
        // `load_source` drops the old texture/grab and stops the old
        // pump; the pump's wanted config then carries the new dims.
        let (composition_w, composition_h) = self.composition_dims();
        let (w, h) = scaled_dims(composition_w, composition_h, self.preview_quality);
        if self.preview_loaded_quality == self.preview_quality
            && self
                .preview
                .source()
                .is_some_and(|s| s.path == path && s.width == w && s.height == h)
        {
            return;
        }
        self.preview.transport.duration_sec = self.transport.duration_sec;
        self.preview.transport.frame_rate = self.transport.frame_rate();
        self.preview.set_source(path, w, h);
        self.preview_loaded_quality = self.preview_quality;
    }

    /// Source-monitor target for the selected timeline clip (T2291):
    /// its `clip_media` path/kind (the pool tracks no selection state —
    /// `media_pool::MediaPool::remove_items` docs — so the selected
    /// timeline clip is the only honest "selected media" the app has),
    /// grab dimensions from `composition_dims` scaled by the header
    /// Quality (`scaled_dims`, T2302 — the same rendition
    /// `load_preview_for_selection` loads, so Program and Source show
    /// identical pixels and only the playhead/transport ownership
    /// differs; the scaled dims also mean `preview_source_stale`
    /// detects a quality change here and reloads), duration from the
    /// pool item matched by path
    /// (`preview_source_duration_sec`, clip-span fallback), frame rate
    /// from that pool item when usable else the canonical transport's.
    /// `None` when nothing is selected or the selected clip is not a
    /// visual clip with a media path — exactly when the header's Source
    /// tab is disabled.
    fn preview_source_target(&self) -> Option<crate::preview::PreviewSource> {
        let idx = self.selected_clip?;
        let meta = self.clip_media.get(idx)?;
        let path = meta.path.clone()?;
        if !matches!(
            meta.kind,
            inspector::ClipKind::Video | inspector::ClipKind::Image
        ) {
            return None;
        }
        let pooled = self
            .media_pool
            .items()
            .iter()
            .find(|item| item.path == path);
        let pool_duration_sec = pooled.and_then(|item| item.duration_sec);
        let pool_frame_rate = pooled.and_then(|item| item.frame_rate);
        let clip_duration_sec = self
            .timeline_clips
            .get(idx)
            .map(|clip| clip.duration_sec as f64)
            .unwrap_or(0.0);
        let (composition_w, composition_h) = self.composition_dims();
        let (width, height) = scaled_dims(composition_w, composition_h, self.preview_quality);
        Some(crate::preview::PreviewSource {
            path,
            width,
            height,
            duration_sec: preview_source_duration_sec(pool_duration_sec, clip_duration_sec),
            frame_rate: pool_frame_rate
                .filter(|fps| fps.is_finite() && *fps > 0.0)
                .unwrap_or_else(|| self.transport.frame_rate()),
        })
    }

    /// Render-check plan extraction (PREVIEW-AUDIO-P1 D1): flush the
    /// mirror into the typed model FIRST (timeline drags live in the
    /// mirror until then — the `start_export` precedent), build an
    /// owned media-id -> path snapshot via the existing [`media_path`]
    /// resolver (a `HashMap`, so extraction stays cheap even though
    /// it runs only at play edges), extract with the master gain
    /// overridden to unity (`Some(1.0)`, D2 — the live master fader
    /// is applied by the sink callback and must not be baked twice),
    /// and fingerprint the plan (D3). Returns
    /// `(clips, skipped, hash)`; `None` without a typed project.
    /// Runs only at the play-edge render check (D4), never per frame.
    fn programme_plan_and_hash(
        &mut self,
    ) -> Option<(Vec<crate::audio_mixdown::MixdownClip>, usize, u64)> {
        if self.project_file.is_none() {
            return None;
        }
        self.sync_typed_from_mirror();
        let media_map: std::collections::HashMap<String, PathBuf> = match &self.project_file {
            Some(f) => f
                .project
                .media_library
                .items
                .iter()
                .filter_map(|item| media_path(item).map(|path| (item.id.clone(), path)))
                .collect(),
            None => std::collections::HashMap::new(),
        };
        let project = &self.project_file.as_ref()?.project;
        let (clips, skipped) =
            crate::audio_mixdown::mixdown_clips_from_project_with_master_override(
                project,
                &|id: &str| media_map.get(id).cloned(),
                Some(1.0),
            );
        let hash = crate::audio_mixdown::mixdown_plan_hash(&clips);
        Some((clips, skipped, hash))
    }

    /// Spawn the programme mixdown render worker (D12): a named
    /// `"openreel-preview-mixdown"` thread (never bare `spawn`) with
    /// `catch_unwind` around the whole body, capturing only owned
    /// values (resolved ffmpeg path, the extracted `clips` plan —
    /// already resolved to concrete source paths, so no resolver
    /// closure needs to be `Send` — the unique temp path, generation
    /// and plan hash). The worker renders to
    /// `audio_preview::preview_temp_wav_path()` (D5 option 2:
    /// unique-per-render temp, engine-owned once loaded; the
    /// hash-named `programme_cache_path` cache of D5 option 3 is
    /// deliberately NOT used), validates 48 kHz/stereo, and sends a
    /// [`ProgrammeRenderResult`]. It owns the temp until a
    /// successful send: render/validation error, panic, or send
    /// failure (receiver dropped on project switch) deletes it.
    /// Returns whether the worker spawned; a spawn failure latches
    /// the failed hash + status (D9) instead of panicking.
    /// `ffmpeg` is a parameter so tests can inject a bogus path
    /// whose exists-check fails deterministically (§6.4).
    fn spawn_programme_render(
        &mut self,
        ffmpeg: PathBuf,
        clips: Vec<crate::audio_mixdown::MixdownClip>,
        hash: u64,
    ) -> bool {
        if self.audio_programme_pending.is_some() {
            return false; // single-pending guard (D4/D12)
        }
        let (tx, rx) = std::sync::mpsc::channel::<ProgrammeRenderResult>();
        let generation = self.audio_programme_generation;
        let temp = crate::audio_preview::preview_temp_wav_path();
        let worker = move || {
            let started = Instant::now();
            if let Some(parent) = temp.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let render_result: Result<crate::audio_preview::PreviewAudioSource, String> =
                match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    crate::audio_mixdown::run_mixdown_stage(&ffmpeg, &clips, &temp).and_then(
                        |()| {
                            let source =
                                crate::audio_preview::PreviewAudioSource::from_wav(&temp)?;
                            if source.sample_rate != 48_000 || source.channels != 2 {
                                Err(format!(
                                    "programme mixdown WAV has unexpected format {} Hz / {} channels (expected 48000 Hz / 2 channels): {}",
                                    source.sample_rate,
                                    source.channels,
                                    temp.display()
                                ))
                            } else {
                                Ok(source)
                            }
                        },
                    )
                })) {
                    Ok(result) => result,
                    Err(_) => Err("programme mixdown worker panicked".to_string()),
                };
            let elapsed = started.elapsed();
            let payload_result = match &render_result {
                Ok(source) => Ok(source.clone()),
                Err(error) => {
                    let _ = std::fs::remove_file(&temp);
                    Err(error.clone())
                }
            };
            let payload = ProgrammeRenderResult {
                generation,
                hash,
                elapsed,
                result: payload_result,
            };
            if tx.send(payload).is_err() {
                // Receiver dropped (project switch/rebuild): the
                // worker still owns the temp (D5) — delete it.
                if let Ok(source) = &render_result {
                    let _ = std::fs::remove_file(&source.wav_path);
                }
            }
        };
        match std::thread::Builder::new()
            .name("openreel-preview-mixdown".to_string())
            .spawn(worker)
        {
            Ok(_handle) => {
                // Detached by dropping the handle (transcribe-worker
                // pattern): the result channel + generation guard
                // are the rendezvous, never a join on the UI thread.
                self.audio_programme_pending = Some(ProgrammeRenderPending {
                    hash,
                    generation,
                    rx,
                    edited_since_spawn: false,
                });
                true
            }
            Err(error) => {
                self.audio_programme_failed_hash = Some(hash);
                self.audio_programme_loaded_hash = None;
                self.status_line = format!(
                    "Audio unavailable: programme mixdown failed: failed to spawn programme mixdown worker: {error}"
                );
                false
            }
        }
    }

    /// Poll the in-flight programme render, if any (D12, the
    /// `poll_waveform` precedent): `Ok` + current generation loads
    /// the validated source (engine-owned temp, D5) and arms the
    /// `Loaded` late-start; `Ok` + stale generation discards +
    /// deletes the temp (the only app-side deletion, D5); `Err`
    /// latches the failed hash, reports once, and resets the P0
    /// dedupe keys so the fallback branch runs this same frame (D9).
    fn poll_programme_render(&mut self) {
        // Borrow the pending slot only to snapshot its meta + try the
        // recv; all mutation happens after that borrow ends.
        let polled: Option<
            Result<(u64, u64, bool, ProgrammeRenderResult), (u64, u64)>,
        > = {
            let Some(pending) = self.audio_programme_pending.as_ref() else {
                return;
            };
            let meta = (pending.hash, pending.generation, pending.edited_since_spawn);
            match pending.rx.try_recv() {
                Ok(result) => Some(Ok((meta.0, meta.1, meta.2, result))),
                Err(std::sync::mpsc::TryRecvError::Empty) => None,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    Some(Err((meta.0, meta.1)))
                }
            }
        };
        let (pending_hash, pending_generation, edited_since_spawn, result) = match polled {
            None => return,
            Some(Err((hash, _generation))) => {
                // Worker died without sending (outside its
                // catch_unwind): latch like a render error (D9).
                self.audio_programme_pending = None;
                self.audio_programme_failed_hash = Some(hash);
                self.audio_programme_loaded_hash = None;
                self.audio_source_key = None;
                self.audio_snapshot = None;
                self.status_line =
                    "Audio unavailable: programme mixdown failed: programme mixdown worker exited without a result".to_string();
                return;
            }
            Some(Ok((hash, generation, edited, result))) => (hash, generation, edited, result),
        };
        // This render is settled: clear its pending slot (only ours —
        // the single-pending guard makes any other slot impossible,
        // but match on generation+hash defensively).
        if self
            .audio_programme_pending
            .as_ref()
            .is_some_and(|p| p.generation == result.generation && p.hash == result.hash)
        {
            self.audio_programme_pending = None;
        }
        let _ = result.elapsed; // D11 payload (read; not persisted in P1)
        if result.generation != self.audio_programme_generation
            || result.generation != pending_generation
            || result.hash != pending_hash
        {
            // Superseded project/render: discard + delete (D5).
            if let Ok(source) = &result.result {
                let _ = std::fs::remove_file(&source.wav_path);
            }
            return;
        }
        match result.result {
            Ok(source) => {
                if source.sample_rate != 48_000 || source.channels != 2 {
                    let path = source.wav_path.clone();
                    let _ = std::fs::remove_file(&path);
                    self.audio_programme_failed_hash = Some(result.hash);
                    self.audio_programme_loaded_hash = None;
                    self.audio_source_key = None;
                    self.audio_snapshot = None;
                    self.status_line = format!(
                        "Audio unavailable: programme mixdown failed: programme mixdown WAV has unexpected format {} Hz / {} channels (expected 48000 Hz / 2 channels): {}",
                        source.sample_rate,
                        source.channels,
                        path.display()
                    );
                    return;
                }
                self.audio_programme_loaded_hash = Some(result.hash);
                self.audio_programme_awaiting_load = true;
                // The programme source replaces any P0 source: drop
                // the P0 dedupe key so the transport diff is gated
                // on programme_active (not a stale P0 path) while
                // the engine loads, and a later P0 fallback reloads.
                self.audio_source_key = None;
                if !edited_since_spawn {
                    self.audio_programme_stale = false;
                }
                // T2191: route the programme preview stream to
                // the Settings audio output device (None = default).
                self.audio_preview.load_with_device(
                    source,
                    Self::audio_device_for_settings(&self.settings),
                );
            }
            Err(error) => {
                self.audio_programme_failed_hash = Some(result.hash);
                self.audio_programme_loaded_hash = None;
                self.audio_source_key = None;
                self.audio_snapshot = None;
                self.status_line =
                    format!("Audio unavailable: programme mixdown failed: {error}");
            }
        }
    }

    /// Slave the preview-audio sink to the canonical transport
    /// (T1435 P0, design §4.3/§6.3): called once per editor frame
    /// right after `transport.tick`. Diffs the transport snapshot
    /// against last frame's (`transport_command_for`: play/pause,
    /// seek jumps beyond the 0.25 s tolerance incl. loop wraps,
    /// rate changes, reverse→silent), loads the wanted source on
    /// change, pushes the mixer master gain on change, and surfaces
    /// sink errors on `status_line`. Audio failures never touch the
    /// video path.
    ///
    /// P0 source mapping (honest limitation, design §4.1): the WAV
    /// is *source*-time, so the timeline playhead is passed through
    /// directly — exact for the first-clip-at-zero case and
    /// approximate for exotic clip offsets (the same approximation
    /// the grab preview already makes); programme-accurate audio is
    /// the P1 mixdown render. The pump mirror gate
    /// (`pump_mirror_playing`, rate==1 only) does NOT apply here:
    /// audio diffs `transport.playing` directly per design, and the
    /// sink itself handles rate ≠1 (pitch follows shuttle) and
    /// reverse (silent + labelled).
    ///
    /// Programme branch (PREVIEW-AUDIO-P1, §5 touchpoint 6, in order):
    /// (a) master volume push unchanged (live atomic, D2 — the bake
    /// excludes master via the `Some(1.0)` override); (b) poll the
    /// render worker; (c) play-edge detection from the snapshot
    /// diff; (d) at a play edge when stale / nothing loaded, run the
    /// render check (flush + extract + hash, D1) and reuse / spawn /
    /// fall back (D9) — spawning suppresses audio this frame, records
    /// the snapshot so the edge cannot re-fire, and returns (the
    /// completion late-starts from the `Loaded` drain at the CURRENT
    /// playhead, D4); (e) the P0 single-source block below, exactly
    /// as before, guarded off while a programme render is pending /
    /// awaiting its load / loaded for this project (it runs as the
    /// labelled fallback on empty/failed/caps); (f) the transport
    /// diff, now also enabled by an active programme source (whose
    /// WAV origin is timeline 0, so playhead mapping is direct, D6);
    /// (g) record the snapshot; (h) drain events, with the programme
    /// `Loaded` late-start and engine-error failed-latch arms.
    /// Takes `&egui::Context` (sole caller `editor_ui`) to request
    /// repaints while a render/load is pending (D12).
    fn sync_preview_audio(&mut self, ctx: &egui::Context) {
        use crate::audio_preview::{AudioCommand, PreviewAudioEvent, TransportSnapshot};

        // Master gain push (change-only): `master_linear_gain` is
        // 10^(master_gain_db/20) clamped/sanitized by the mixer.
        let volume = self.mixer_state.master_linear_gain();
        if self.audio_volume_bits != Some(volume.to_bits()) {
            self.audio_volume_bits = Some(volume.to_bits());
            self.audio_preview.set_volume(volume);
        }

        // (b) Poll the programme render worker (D12): a settled Ok
        // loads its source now (awaiting the engine `Loaded` event
        // for the late-start seek/play); a settled Err latches the
        // failed hash + resets the P0 keys so the fallback below
        // runs this same frame.
        self.poll_programme_render();
        if self.audio_programme_pending.is_some() || self.audio_programme_awaiting_load {
            // Completion / Loaded lands on a worker/engine thread;
            // keep frames coming so poll + drain can observe it
            // even while the user is paused (D12).
            ctx.request_repaint_after(Duration::from_millis(50));
        }

        // (c) Current snapshot + play-edge detection: the mirror of
        // `snapshot_is_audibly_playing` (playing with a positive
        // sanitized rate, via the pub `clamp_rate_preview`) on
        // prev/cur. The diff in (f) still owns PlayAt/Seek/Pause —
        // this only decides whether the render check runs (D4).
        let cur = TransportSnapshot {
            playing: self.transport.playing,
            rate: self.transport.rate,
            playhead_sec: self.transport.playhead_sec,
            loop_enabled: self.transport.loop_enabled,
        };
        let cur_audibly_playing =
            cur.playing && crate::audio_preview::clamp_rate_preview(cur.rate) > 0.0;
        let prev_audibly_playing = self.audio_snapshot.map_or(false, |prev| {
            prev.playing && crate::audio_preview::clamp_rate_preview(prev.rate) > 0.0
        });
        let play_edge = cur_audibly_playing && !prev_audibly_playing;

        // (d) Render check at the play edge ONLY (D4): flush +
        // extract + hash, then reuse / spawn / fallback. A spawn
        // suppresses this frame's audio entirely (video plays
        // silent behind the Preparing status) and returns after
        // recording the snapshot; empty/failed/caps clear the
        // loaded programme + P0 dedupe keys and fall through to the
        // P0 block in (e) as the labelled fallback (D9).
        let mut programme_fallback = false;
        if play_edge
            && self.project_file.is_some()
            && self.audio_programme_pending.is_none()
            && (self.audio_programme_stale || self.audio_programme_loaded_hash.is_none())
        {
            if let Some((clips, skipped, hash)) = self.programme_plan_and_hash() {
                let duration_sec = programme_plan_duration_sec(&clips);
                let decision = programme_render_decision(
                    clips.len(),
                    duration_sec,
                    hash,
                    self.audio_programme_loaded_hash,
                    self.audio_programme_failed_hash,
                    false,
                );
                match decision {
                    ProgrammeDecision::WaitPending => {
                        // Unreachable (guarded !pending above); keep
                        // the diff suppressed via the pending guard.
                    }
                    ProgrammeDecision::EmptyPlan => {
                        self.audio_programme_loaded_hash = None;
                        self.audio_source_key = None;
                        self.audio_snapshot = None;
                        programme_fallback = true;
                        if skipped > 0 && self.audio_programme_failed_hash != Some(hash) {
                            // Once per (empty-plan) hash: reuse the
                            // failed latch as the status-once byte —
                            // an empty plan never reaches the failed
                            // arm below (EmptyPlan precedes it), and
                            // any later non-empty hash differs.
                            self.audio_programme_failed_hash = Some(hash);
                            self.status_line = format!(
                                "Audio unavailable: no audible programme clips ({skipped} clip(s) skipped (missing media))"
                            );
                        }
                    }
                    ProgrammeDecision::CapsExceeded => {
                        let first_failure = self.audio_programme_failed_hash != Some(hash);
                        self.audio_programme_failed_hash = Some(hash);
                        self.audio_programme_loaded_hash = None;
                        self.audio_source_key = None;
                        self.audio_snapshot = None;
                        programme_fallback = true;
                        if first_failure {
                            self.status_line = if programme_caps_exceeded(
                                duration_sec,
                                0,
                            ) {
                                format!(
                                    "Audio unavailable: programme mixdown failed: programme exceeds preview caps (duration {duration_sec:.1}s > {PROGRAMME_PREVIEW_MAX_DURATION_SEC:.0}s)"
                                )
                            } else {
                                format!(
                                    "Audio unavailable: programme mixdown failed: programme exceeds preview caps ({} clips > {PROGRAMME_PREVIEW_MAX_CLIPS})",
                                    clips.len()
                                )
                            };
                        }
                    }
                    ProgrammeDecision::FailedHash => {
                        self.audio_programme_loaded_hash = None;
                        self.audio_source_key = None;
                        self.audio_snapshot = None;
                        programme_fallback = true;
                        // Status was set once when the hash latched
                        // (poll/spawn/caps); do not repeat it (D9).
                    }
                    ProgrammeDecision::ReuseLoaded => {
                        self.audio_programme_stale = false;
                    }
                    ProgrammeDecision::Render => {
                        let ffmpeg = PathBuf::from(crate::export::ffmpeg_program());
                        if self.spawn_programme_render(ffmpeg, clips, hash) {
                            self.status_line = if skipped > 0 {
                                format!(
                                    "Preparing programme preview audio… ({skipped} clip(s) skipped)"
                                )
                            } else {
                                "Preparing programme preview audio…".to_string()
                            };
                            // Record the snapshot so this play edge
                            // cannot re-fire while rendering; the
                            // completion late-starts from the drain
                            // (h) at the then-current playhead (D4).
                            self.audio_snapshot = Some(cur);
                            ctx.request_repaint_after(Duration::from_millis(50));
                            return;
                        }
                        // Thread-spawn failure: spawn_programme_render
                        // already latched the failed hash + status.
                        self.audio_programme_loaded_hash = None;
                        self.audio_source_key = None;
                        self.audio_snapshot = None;
                        programme_fallback = true;
                    }
                }
            }
        }

        // Programme-active gate for (e)/(f): a programme source owns
        // the sink while a render is pending, while its load awaits
        // the engine `Loaded`, or while a programme WAV is loaded —
        // unless this frame's check just fell back (which cleared
        // the loaded hash). Mid-playback edits do NOT clear the
        // loaded hash (stale only, D4), so the old mix keeps playing
        // and P0 stays suppressed until the next play edge.
        let programme_active = self.project_file.is_some()
            && self.audio_programme_pending.is_none()
            && !self.audio_programme_awaiting_load
            && self.audio_programme_loaded_hash.is_some()
            && self.audio_preview.is_loaded();
        let suppress_p0 = !programme_fallback
            && self.project_file.is_some()
            && (self.audio_programme_pending.is_some()
                || self.audio_programme_awaiting_load
                || self.audio_programme_loaded_hash.is_some());

        // Wanted source (P0): the selected clip's media file (the
        // `load_preview_for_selection` world), else the preview
        // pane's source (the preview-spike path). Guarded off while
        // a programme source owns the sink (e above); on fallback it
        // runs exactly as before.
        if !suppress_p0 {
            let wanted = self
                .selected_clip
                .and_then(|idx| self.clip_media.get(idx))
                .filter(|meta| meta.kind.has_audio())
                .and_then(|meta| meta.path.clone())
                .filter(|p| !p.as_os_str().is_empty())
                .or_else(|| {
                    self.preview
                        .source()
                        .map(|s| s.path.clone())
                        .filter(|p| !p.as_os_str().is_empty())
                });
            if wanted != self.audio_source_key {
                self.audio_source_key = wanted.clone();
                // Fresh diff baseline for the new source: if the
                // transport is playing, the diff below yields `PlayAt`.
                self.audio_snapshot = None;
                match &wanted {
                    Some(path) if path.is_file() => {
                        let ffmpeg = PathBuf::from(crate::export::ffmpeg_program());
                        // T2191: preview stream goes to the Settings
                        // audio output device (None = system default).
                        let device = Self::audio_device_for_settings(&self.settings);
                        if ffmpeg.is_file() {
                            // Resolved ffmpeg program: decode on the
                            // sink's worker (load_source handles the
                            // starts-check/decode internally).
                            self.audio_preview
                                .load_source_with_device(&ffmpeg, path, device);
                        } else if path
                            .extension()
                            .map(|e| e.to_string_lossy().eq_ignore_ascii_case("wav"))
                            .unwrap_or(false)
                        {
                            // No real ffmpeg path but the source is
                            // already WAV: stream it directly.
                            self.audio_preview.load_wav_with_device(path, device);
                        } else {
                            // Bare program name only: the decode runner
                            // fails its exists-check and reports an
                            // honest EngineError via drain_events below.
                            self.audio_preview
                                .load_source_with_device(&ffmpeg, path, device);
                        }
                    }
                    // Missing/non-file source or none selected: unload
                    // once (deduped by `audio_source_key` above).
                    _ => self.audio_preview.unload(),
                }
            }
        }
        // Rate push on change: latches reverse-shuttle silence in
        // the sink even when the diff command is just `Pause`.
        if let Some(prev) = &self.audio_snapshot {
            if cur.rate != prev.rate {
                self.audio_preview.set_rate(cur.rate);
            }
        }
        let prev = self.audio_snapshot.unwrap_or(TransportSnapshot {
            playing: false,
            rate: cur.rate,
            playhead_sec: cur.playhead_sec,
            loop_enabled: cur.loop_enabled,
        });
        if self.audio_source_key.is_some() || programme_active {
            match crate::audio_preview::transport_command_for(
                &prev,
                &cur,
                self.transport.duration_sec,
            ) {
                AudioCommand::PlayAt(sec) => {
                    self.audio_preview.set_rate(cur.rate);
                    if let Err(error) = self.audio_preview.play_at(sec) {
                        self.status_line = format!("Audio unavailable: {error}");
                    }
                }
                AudioCommand::Pause => self.audio_preview.pause(),
                AudioCommand::Seek(sec) => self.audio_preview.seek(sec),
                AudioCommand::SetRate(rate) => self.audio_preview.set_rate(rate),
                AudioCommand::None => {}
            }
        }
        self.audio_snapshot = Some(cur);

        // Surface sink failures honestly. `Finished` stays silent
        // (status_line carries transient action messages); a
        // programme `Loaded` late-starts at the CURRENT playhead
        // (D4 — never the stale play-press position, and only once
        // the engine has set loaded=true before emitting Loaded,
        // so seek/play_at delegate correctly); an engine error
        // while awaiting a programme load latches that hash failed
        // (the hash is kept in loaded_hash until this drain, §4)
        // so the next play falls back to P0 without re-rendering.
        for event in self.audio_preview.drain_events() {
            match event {
                PreviewAudioEvent::EngineError(message)
                | PreviewAudioEvent::StreamError(message) => {
                    self.status_line = format!("Audio unavailable: {message}");
                    if self.audio_programme_awaiting_load {
                        self.audio_programme_awaiting_load = false;
                        if let Some(hash) = self.audio_programme_loaded_hash.take() {
                            self.audio_programme_failed_hash = Some(hash);
                        }
                    }
                }
                PreviewAudioEvent::Loaded { .. } => {
                    if self.audio_programme_awaiting_load {
                        self.audio_programme_awaiting_load = false;
                        self.audio_preview.set_rate(self.transport.rate);
                        if self.transport.playing {
                            if let Err(error) =
                                self.audio_preview.play_at(self.transport.playhead_sec)
                            {
                                self.status_line = format!("Audio unavailable: {error}");
                            }
                        } else {
                            self.audio_preview.seek(self.transport.playhead_sec);
                        }
                    }
                }
                PreviewAudioEvent::Finished => {}
            }
        }
    }

    fn spawn_waveform(&mut self, path: PathBuf) {
        if self.waveform_for.as_deref() == Some(path.as_path())
            && (self.waveform_rx.is_some() || !self.waveform_peaks.is_empty())
        {
            return;
        }
        self.waveform_peaks.clear();
        self.waveform_rx = Some(waveform::decode_peaks_for_media(path.clone(), 128));
        self.waveform_for = Some(path);
    }

    fn poll_waveform(&mut self, ctx: &egui::Context) {
        let Some(rx) = self.waveform_rx.take() else {
            return;
        };
        match rx.try_recv() {
            Ok(peaks) => {
                self.waveform_peaks = peaks;
                ctx.request_repaint();
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                self.waveform_rx = Some(rx);
                // Result lands soon; ask egui to repaint (mirrors
                // preview::PreviewPane::poll) rather than spin.
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {}
        }
    }

    /// Drain the async font loader (T1651, MIGRATION 3.17.5),
    /// following the `poll_waveform` pattern: take the receiver out
    /// of `font_rx`, `try_recv` once, and restore it only while the
    /// background read is still pending. Called from `update()`
    /// beside `poll_waveform` (before the screen match) so the swap
    /// lands on the welcome screen too, not just in the editor.
    ///
    /// Terminal outcomes clear `font_rx` (the taken receiver is not
    /// restored): successful bytes register via
    /// [`crate::fonts::register_font`] — which records the outcome,
    /// including its empty-bytes failure — and request a repaint so
    /// the swap is applied promptly (`set_fonts` itself requests
    /// none); a `None` arrival (no candidate could be read) and a
    /// disconnected channel record the same failure status via
    /// [`crate::fonts::record_font_load_failed`]. `Empty` keeps the
    /// receiver and schedules a repaint in 100 ms: polling happens
    /// every frame anyway, but the timer guarantees the welcome
    /// screen wakes to swap fonts as soon as the read lands instead
    /// of sitting on stale frames.
    fn poll_font(&mut self, ctx: &egui::Context) {
        let Some(rx) = self.font_rx.take() else {
            return;
        };
        match rx.try_recv() {
            Ok(Some((path, bytes))) => {
                if crate::fonts::register_font(ctx, &path, bytes) {
                    eprintln!(
                        "openeditor-native: loaded system font {} as CJK fallback",
                        path.display()
                    );
                    ctx.request_repaint();
                } else {
                    eprintln!(
                        "openeditor-native: system font {} was empty; using egui built-in fonts",
                        path.display()
                    );
                }
            }
            Ok(None) => {
                crate::fonts::record_font_load_failed("no readable system CJK font candidate");
                eprintln!(
                    "openeditor-native: no system CJK font found; using egui built-in fonts"
                );
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                crate::fonts::record_font_load_failed("font loader disconnected before sending");
                eprintln!(
                    "openeditor-native: system font loader disconnected; using egui built-in fonts"
                );
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                self.font_rx = Some(rx);
                ctx.request_repaint_after(Duration::from_millis(100));
            }
        }
    }

    /// Create the thumbnail result channel pair if absent
    /// (T2043): both ends are stored together so workers can be
    /// spawned from clones of `thumb_tx` while `poll_thumbnails`
    /// drains `thumb_rx`. Called at the top of every poll; a no-op
    /// once the pair exists (recreated only if a disconnected
    /// drain cleared both ends).
    fn ensure_thumb_channel(&mut self) {
        if self.thumb_tx.is_none() || self.thumb_rx.is_none() {
            let (tx, rx) = std::sync::mpsc::channel();
            self.thumb_tx = Some(tx);
            self.thumb_rx = Some(rx);
        }
    }

    /// Media-pool thumbnail pump (T2043), called from `update()`
    /// beside `poll_font`/`poll_waveform`/`poll_transcribe`:
    /// (1) drain every pending worker result -- `Ok` pixels that
    /// pass `thumb_upload_pixels_valid` upload via
    /// `ctx.load_texture` and attach via
    /// `media_pool::MediaPool::attach_thumb` (a `false` return
    /// means the item vanished/staled while the worker ran: the
    /// thumbnail is dropped silently); invalid pixels and `Err`
    /// latch the id in `thumb_failed`. Every result clears its id
    /// from `thumb_inflight`. (2) top up worker spawns to
    /// `THUMB_MAX_INFLIGHT` for visible thumb-less items that are
    /// neither in flight nor failed, inserting the id into
    /// `thumb_inflight` before spawning. The worker runs
    /// `preview::grab_frame_rgba_with` (320x180) on a detached
    /// thread; it has no pool access, so the pool generation
    /// token captured at spawn cannot be re-checked before send
    /// -- the drain-side `attach_thumb` false case above is the
    /// stale guard. On Android the spawn section is skipped
    /// entirely (no ffmpeg grab there yet), leaving the drain a
    /// no-op.
    fn poll_thumbnails(&mut self, ctx: &egui::Context) {
        self.ensure_thumb_channel();
        // (1) Drain. Take the receiver out so result handling can
        // mutate `self` (the `poll_waveform` take-out pattern,
        // looped until `Empty`); restore it unless disconnected.
        if let Some(rx) = self.thumb_rx.take() {
            let mut disconnected = false;
            loop {
                match rx.try_recv() {
                    Ok(ThumbResult::Ok {
                        id,
                        rgba,
                        width,
                        height,
                    }) => {
                        self.thumb_inflight.remove(&id);
                        if thumb_upload_pixels_valid(width, height, &rgba) {
                            let handle = ctx.load_texture(
                                format!("pool-thumb-{id}"),
                                egui::ColorImage::from_rgba_unmultiplied(
                                    [width as usize, height as usize],
                                    &rgba,
                                ),
                                egui::TextureOptions::LINEAR,
                            );
                            // `false` = stale id (pool switched or
                            // item removed mid-grab): drop silently.
                            let _ = self.media_pool.attach_thumb(&id, handle);
                        } else {
                            self.thumb_failed.insert(id);
                        }
                    }
                    Ok(ThumbResult::Err { id }) => {
                        self.thumb_inflight.remove(&id);
                        self.thumb_failed.insert(id);
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
            if disconnected {
                // No senders remain: drop the dead pair so the
                // next poll's `ensure_thumb_channel` recreates it.
                self.thumb_tx = None;
            } else {
                self.thumb_rx = Some(rx);
            }
        }
        // (2) Spawn up to the cap. Skipped wholesale on Android:
        // there is no ffmpeg frame grab there yet, so pool items
        // simply stay thumb-less (the panel's placeholder paints).
        #[cfg(not(target_os = "android"))]
        {
            if self.thumb_inflight.len() < THUMB_MAX_INFLIGHT {
                if let Some(tx) = self.thumb_tx.clone() {
                    let ffmpeg = PathBuf::from(crate::export::ffmpeg_program());
                    // Owned snapshot: `visible_items` borrows the
                    // pool, and the loop below mutates `self`.
                    let candidates: Vec<(crate::media_pool::MediaId, PathBuf, f64)> = self
                        .media_pool
                        .visible_items()
                        .into_iter()
                        .filter(|item| {
                            item.thumb.is_none()
                                && !self.thumb_inflight.contains(&item.id)
                                && !self.thumb_failed.contains(&item.id)
                        })
                        .map(|item| {
                            (
                                item.id,
                                item.path.clone(),
                                thumb_grab_time_sec(item.duration_sec),
                            )
                        })
                        .collect();
                    for (id, path, grab_time_sec) in candidates {
                        if self.thumb_inflight.len() >= THUMB_MAX_INFLIGHT {
                            break;
                        }
                        // Capture the pool generation at spawn. The
                        // worker has no pool access to re-check it
                        // before sending; the drain-side
                        // `attach_thumb` stale guard covers the
                        // race (see fn doc).
                        let _generation_at_spawn = self.media_pool.generation_token();
                        self.thumb_inflight.insert(id);
                        let worker_tx = tx.clone();
                        let worker_ffmpeg = ffmpeg.clone();
                        let spawned = std::thread::Builder::new()
                            .name("pool-thumb".to_string())
                            .spawn(move || {
                                let _ = _generation_at_spawn;
                                let result = crate::preview::grab_frame_rgba_with(
                                    &worker_ffmpeg,
                                    &path,
                                    grab_time_sec,
                                    320,
                                    180,
                                );
                                let result = match result {
                                    Ok(rgba) => ThumbResult::Ok {
                                        id,
                                        rgba,
                                        width: 320,
                                        height: 180,
                                    },
                                    Err(_) => ThumbResult::Err { id },
                                };
                                let _ = worker_tx.send(result);
                            });
                        if spawned.is_err() {
                            // Thread never started: unlatch
                            // in-flight and latch failed so the
                            // next frame does not spin respawning
                            // for this id.
                            self.thumb_inflight.remove(&id);
                            self.thumb_failed.insert(id);
                        }
                    }
                }
            }
        }
        if !self.thumb_inflight.is_empty() {
            // A result lands soon; wake to drain it promptly
            // (`poll_waveform` precedent) instead of waiting for
            // the next interaction-driven frame.
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }
    }

    /// OS file drag-and-drop (T618): egui 0.29 reports native drops as
    /// `RawInput::dropped_files` (there is no `Event::CopyFiles` /
    /// `Event::DroppedFiles` variant in 0.29), so poll them at the top
    /// of `update()` and import into the media pool via
    /// `media_pool::MediaPool::add_dropped_files` (supported
    /// video/audio/image extensions only; see
    /// `media_pool::dropped_paths`). Editor screen only: the pool
    /// panel lives there, and a project open/new rebuild clears the
    /// pool, so drops on the welcome screen would be silently lost —
    /// explain via the status line instead. Runs before the frame's
    /// panels are drawn, so newly dropped items appear in the pool in
    /// the same frame. Pool import alone does not dirty the project:
    /// pooled items reach the typed model only when added to the
    /// timeline (`add_pool_item`).
    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        if dropped.is_empty() {
            return;
        }
        if !self.screen.is_editor() {
            self.status_line =
                "Drop media files in the editor to import them into the media pool.".to_string();
            return;
        }
        let offered = dropped.len();
        let added = self.media_pool.add_dropped_files(&dropped);
        self.status_line = if added.is_empty() {
            format!(
                "Dropped {offered} file(s) — no new media imported \
                 (only video/audio/image files are imported, and duplicates are skipped)."
            )
        } else {
            let names: Vec<String> = added
                .iter()
                .filter_map(|id| self.media_pool.get(*id))
                .map(|item| item.name.clone())
                .collect();
            format!(
                "Imported {} dropped file(s): {}",
                added.len(),
                names.join(", ")
            )
        };
    }

    /// Keep `inspector_props` bound to the selected mirror clip: rebuild
    /// on selection change, sync edits (name, text content) back into
    /// the mirror clip / native text clip otherwise.
    ///
    /// T1817 (AUDIT-INSPECTOR-35) wiring: seeding now starts from
    /// `ClipPropsView::from_model_clip_with_context` when the mirror
    /// clip resolves to a typed model clip (kind + mirror label are
    /// the context the app already has), falling back to the neutral
    /// `ClipProps::new` seed for text/id-less clips; text style fields
    /// are then overlaid from the native text clip as before. Seeding
    /// runs only on selection/identity change — never per frame (see
    /// `inspector_seeded_for`) — so same-clip edits are not clobbered.
    /// Model-backed write-back (`apply_to_model_clip`) lives in
    /// `apply_inspector_to_model_clip`, called after the inspector
    /// renders; the name/text sync below stays because that adapter
    /// deliberately does not write `name`/`kind`/text fields (they
    /// have no `model::Clip` field — see inspector.rs).
    ///
    /// T2098: the seeding branch below also seeds the shared effects
    /// panel state (`effect_state`) from the selected clip's stored
    /// model effects, under the same identity gate; no selection
    /// resets it to the neutral default (no clip, no clip effects).
    /// T2244: the same gate also seeds the speed panel state
    /// (`speed_state`) from the selected clip's stored
    /// `speed` / `reversed` / `pitch_correction` fields; no selection
    /// (or an out-of-range one) resets it to the neutral default.
    fn reconcile_inspector(&mut self) {
        let Some(idx) = self.selected_clip else {
            self.inspector_props = None;
            self.inspector_synced_to = None;
            self.inspector_seeded_for = None;
            self.effect_state = crate::effects::EffectState::default();
            self.speed_state = crate::speed::SpeedState::default();
            return;
        };
        if idx >= self.timeline_clips.len() {
            self.selected_clip = None;
            self.inspector_props = None;
            self.inspector_synced_to = None;
            self.inspector_seeded_for = None;
            self.effect_state = crate::effects::EffectState::default();
            self.speed_state = crate::speed::SpeedState::default();
            return;
        }
        let identity = self.inspector_seed_identity(idx);
        // `None` seeded_for (manually built props, e.g. headless
        // tests) adopts the current identity in the sync branch
        // below instead of reseeding — only a *changed* seeded
        // identity (or the pre-existing synced_to mismatch) reseeds.
        let identity_changed =
            self.inspector_seeded_for.is_some() && self.inspector_seeded_for != identity;
        if self.inspector_synced_to != Some(idx)
            || self.inspector_props.is_none()
            || identity_changed
        {
            let label = self.timeline_clips[idx].label.clone();
            let meta = self.clip_media.get(idx).cloned();
            let kind = meta
                .as_ref()
                .map(|m| m.kind)
                .unwrap_or(inspector::ClipKind::Video);
            // T1817: resolve the typed model clip by the mirror's
            // model id (same flat_map-by-id lookup as `export_source`)
            // and seed every model-backed field from it; cloned so no
            // borrow of `project_file` spans the assignment below.
            // Text clips resolve to `project.text_clips`, not a track
            // clip, so they keep the neutral seed + overlay below.
            let model_clip = meta
                .as_ref()
                .and_then(|m| m.model_clip_id.as_deref())
                .and_then(|cid| {
                    self.project_file.as_ref().and_then(|f| {
                        f.project
                            .timeline
                            .tracks
                            .iter()
                            .flat_map(|t| t.clips.iter())
                            .find(|c| c.id == cid)
                            .cloned()
                    })
                });
            // T2098 per-clip effects seeding: seed the
            // shared effects/color panel state from THIS clip's stored
            // model effects, resolved by the mirror's `model_clip_id`
            // (`meta`, as above; the resolved typed clip's id when
            // present). Clobber semantics: switching clips replaces
            // `effect_state` wholesale with the new clip's stored
            // effects (`unwrap_or_default` when the clip has none /
            // is unknown / there is no typed project) — the
            // previously global-shared panel state becomes a per-clip
            // view. That is desired: the preview consumes
            // `effect_state` every frame (`central_preview_ui` ->
            // `set_effects`), so preview follows the selection.
            // Same-identity reconciles never reach here, so same-clip
            // panel edits survive them (the T1817 gate above).
            //
            // Write-back (T2155, landed): `render_effects_panel`
            // and the color renderers return `()` (no changed
            // signal), so `update()` snapshot-compares
            // `effect_state` around `effects_window` +
            // `color_window` and, on a diff, calls
            // `write_back_effects_if_changed`, which resolves this
            // same selected clip (mirror index -> `model_clip_id`
            // -> typed track clip) and replaces its `effects` with
            // `model_effects_from_state(&[effect_state])` (empty ids
            // reminted via `project_io::fresh_id("effect")`), then
            // `mark_dirty`. Edits with no resolved typed clip stay
            // in-memory and are clobbered by the next seed (here).
            let seeded_effect_state = model_clip
                .as_ref()
                .map(|c| c.id.clone())
                .or_else(|| meta.as_ref().and_then(|m| m.model_clip_id.clone()))
                .and_then(|cid| {
                    self.project_file
                        .as_ref()
                        .and_then(|f| crate::effects::effect_state_for_clip(f, &cid))
                })
                .unwrap_or_default();
            // T2244 per-clip speed seeding: same identity gate and
            // resolved typed clip as the effects seed above; a clip
            // with no speed fields (or no typed clip) seeds the
            // neutral default (`1.0×`, forward, pitch-corrected).
            // Write-back (landed): `update()` snapshot-compares
            // `speed_state` around `speed_window` and, on a diff,
            // calls `write_back_speed_if_changed`, which resolves the
            // same selected clip and replaces its `speed` /
            // `reversed` / `pitch_correction`, then `mark_dirty`.
            let seeded_speed_state = model_clip
                .as_ref()
                .map(speed_state_for_model_clip)
                .unwrap_or_default();
            let mut props = match &model_clip {
                Some(model_clip) => {
                    inspector::ClipPropsView::from_model_clip_with_context(
                        model_clip,
                        kind,
                        label.clone(),
                    )
                }
                None => inspector::ClipProps::new(kind, label.clone()),
            };
            if kind == inspector::ClipKind::Text {
                if let Some(tid) = meta.as_ref().and_then(|m| m.text_id.as_deref()) {
                    // T2311: font_family has no mirror counterpart
                    // (`text_clip::TextClipStyle` carries no family —
                    // T2304), so seed it raw from the model text clip
                    // (`project.text_clips`, resolved by the same
                    // `text_id`); the view's `sanitize` trims /
                    // blanks-to-default (`Inter`) on render.
                    if let Some(model_tc) = self
                        .project_file
                        .as_ref()
                        .and_then(|f| f.project.text_clips.as_ref())
                        .and_then(|clips| clips.iter().find(|c| c.id == tid))
                    {
                        props.font_family = model_tc.style.font_family.clone();
                    }
                    if let Some(tc) = self.text_clips.iter().find(|c| c.id == tid) {
                        // T1261 T3: seed the remaining text props
                        // (previously text-only seed left font/align/bg
                        // edits view-only).
                        props.text_content = tc.style.text.clone();
                        props.font_size = tc.style.font_size_px;
                        props.align = match tc.style.align {
                            text_clip::TextAlign::Left => "left".to_string(),
                            text_clip::TextAlign::Center => "center".to_string(),
                            text_clip::TextAlign::Right => "right".to_string(),
                        };
                        props.show_background = tc.style.bg.is_some();
                        if let Some(bg) = tc.style.bg {
                            props.background_color = bg;
                        }
                    }
                }
            }
            self.inspector_props = Some(props);
            self.inspector_synced_to = Some(idx);
            self.inspector_seeded_for = identity;
            // T2098: seed the effects panel state with the view.
            self.effect_state = seeded_effect_state;
            // T2244: seed the speed panel state with the view.
            self.speed_state = seeded_speed_state;
            return;
        }
        if self.inspector_seeded_for.is_none() {
            self.inspector_seeded_for = identity;
        }
        let Some(props) = self.inspector_props.clone() else {
            return;
        };
        // T619: inspector edits dirty the project only when the synced-back
        // value actually changed (mere selection / unchanged props do not).
        if self.timeline_clips[idx].label != props.name {
            self.timeline_clips[idx].label = props.name.clone();
            self.mark_dirty();
        }
        if props.kind == inspector::ClipKind::Text {
            // T1261 T3: change-gated sync-back of every inspector text
            // field + immediate model apply. Track id is resolved
            // from the mirror row first so the `text_clips` borrow
            // never overlaps `project_file`. Apply runs BEFORE
            // `mark_dirty` (T1248 §0.2: the autosave snapshot inside
            // `mark_dirty` must already contain the edit) — a
            // deliberate order swap vs the T1261 snippet.
            let tid = self
                .clip_media
                .get(idx)
                .and_then(|m| m.text_id.clone());
            let track_id_for_apply =
                self.timeline_clips
                    .get(idx)
                    .and_then(|mc| {
                        self.project_file
                            .as_ref()
                            .and_then(|f| f.project.timeline.tracks.get(mc.track))
                    })
                    .map(|t| t.id.clone())
                    .unwrap_or_else(|| "track-1".to_string());
            if let Some(tid) = tid {
                let mut changed = false;
                let mut edited: Option<text_clip::TextClip> = None;
                if let Some(tc) = self.text_clips.iter_mut().find(|c| c.id == tid) {
                    if tc.style.text != props.text_content {
                        tc.style.text = props.text_content.clone();
                        changed = true;
                    }
                    let font_size = inspector::clamp_font_size(props.font_size);
                    if tc.style.font_size_px != font_size {
                        tc.style.font_size_px = font_size;
                        changed = true;
                    }
                    let align = match props.align.as_str() {
                        "left" => text_clip::TextAlign::Left,
                        "right" => text_clip::TextAlign::Right,
                        _ => text_clip::TextAlign::Center,
                    };
                    if tc.style.align != align {
                        tc.style.align = align;
                        changed = true;
                    }
                    let bg = props.show_background.then_some(props.background_color);
                    if tc.style.bg != bg {
                        tc.style.bg = bg;
                        changed = true;
                    }
                    if changed {
                        edited = Some(tc.clone());
                    }
                }
                if changed {
                    if let (Some(edited), Some(f)) = (edited, self.project_file.as_mut()) {
                        text_clip::apply_text_clips_to_project(
                            &mut f.project,
                            &[edited],
                            &track_id_for_apply,
                        );
                    }
                }
                // T2311: font_family sync-back. The mirror style has
                // no family field (T2304), so — unlike `font_size`
                // above, which writes the mirror and reaches the
                // model through the apply — this targets the model
                // text clip directly, change-gated exactly like
                // `font_size` (sanitize the view value, compare
                // against the stored value, write + dirty only on a
                // difference). It runs AFTER the apply above:
                // `apply_text_clips_to_project` preserves (matched)
                // or defaults (appended) the stored family, so
                // writing last guarantees the picked family wins,
                // and a font-family-only edit still persists (and
                // dirties) when no mirror field changed.
                let font_family = inspector::sanitize_font_family(&props.font_family);
                if let Some(model_tc) = self
                    .project_file
                    .as_mut()
                    .and_then(|f| f.project.text_clips.as_mut())
                    .and_then(|clips| clips.iter_mut().find(|c| c.id == tid))
                {
                    if model_tc.style.font_family != font_family {
                        model_tc.style.font_family = font_family;
                        changed = true;
                    }
                }
                if changed {
                    self.mark_dirty();
                }
            }
        }
    }

    /// Identity key for inspector seeding (T1817): `(mirror track,
    /// mirror index, id_key)`. `id_key` is the clip's `model_clip_id`,
    /// else its `text_id`; id-less clips fall back to their mirror
    /// `start_sec`, documented composite — moving such a clip on the
    /// timeline reseeds its inspector view (its mirror is the only
    /// source left, and model-backed edits were already applied
    /// post-render by `apply_inspector_to_model_clip`). `None` only
    /// for out-of-range indices (callers bounds-check first).
    fn inspector_seed_identity(&self, idx: usize) -> Option<(usize, usize, String)> {
        let mirror = self.timeline_clips.get(idx)?;
        let id_key = self
            .clip_media
            .get(idx)
            .and_then(|m| m.model_clip_id.clone().or_else(|| m.text_id.clone()))
            .filter(|id| !id.is_empty())
            .unwrap_or_else(|| format!("@{:.3}", mirror.start_sec));
        Some((mirror.track, idx, id_key))
    }

    /// Write the inspector view back to the typed model clip (T1817,
    /// AUDIT-INSPECTOR-35): `apply_to_model_clip` on the selected
    /// clip resolved by mirror `model_clip_id`, then sync the mirror
    /// fields it owns (label + start/duration — the model-backed
    /// timing the timeline paints; transform/volume/opacity have no
    /// mirror field) and `mark_dirty`.
    ///
    /// Returns `false` (no-op, no dirty) when: no selection, stale
    /// index, no view, no mirror/model id, no typed project or model
    /// clip match (text clips live in `project.text_clips`, so they
    /// keep the reconcile text path), or the view holds no unsynced
    /// model-backed change (`inspector::has_unsynced_changes` —
    /// view-only edits like pan/mute/name do not dirty here; name
    /// still flows through reconcile). The model write lands BEFORE
    /// `mark_dirty` (T1248 §0.2, autosave snapshot order). Undo: the
    /// reconcile name/text path records no undo command and no
    /// clip-props command type exists in `undo` (only move/trim/
    /// snapshot), so this mirrors that path — direct apply +
    /// `mark_dirty`, no undo entry (documented limitation); the undo
    /// mirror is re-synced so later undo/redo cannot resurrect stale
    /// mirror timing. Shared model ids (split/duplicate clones)
    /// resolve to the first matching model clip, the same
    /// flat_map-by-id precedent as `export_source`. Note the view's
    /// timing is the model timing captured at seed time: a timeline
    /// drag (mirror-only until save) made after seeding is not
    /// reflected until reseeding, so an inspector edit then writes
    /// the seeded timing back to model + mirror.
    fn apply_inspector_to_model_clip(&mut self) -> bool {
        let Some(idx) = self.selected_clip else {
            return false;
        };
        if idx >= self.timeline_clips.len() {
            return false;
        }
        let Some(view) = self.inspector_props.clone() else {
            return false;
        };
        let Some(cid) = self
            .clip_media
            .get(idx)
            .and_then(|m| m.model_clip_id.clone())
        else {
            return false;
        };
        {
            let Some(f) = self.project_file.as_mut() else {
                return false;
            };
            let Some(clip) = f
                .project
                .timeline
                .tracks
                .iter_mut()
                .flat_map(|t| t.clips.iter_mut())
                .find(|c| c.id == cid)
            else {
                return false;
            };
            if !inspector::has_unsynced_changes(&view, clip) {
                return false;
            }
            view.apply_to_model_clip(clip);
        }
        if let Some(mirror) = self.timeline_clips.get_mut(idx) {
            mirror.label = view.name.clone();
            mirror.start_sec = inspector::clamp_start_sec(view.start_sec) as f32;
            mirror.duration_sec = inspector::clamp_duration_sec(view.duration_sec) as f32;
        }
        self.sync_undo_clips_from_timeline();
        self.mark_dirty();
        true
    }

    // -- editing actions -----------------------------------------------

    fn ensure_model_track(
        &mut self,
        want: inspector::ClipKind,
    ) -> Option<(usize, String)> {
        let f = self.project_file.as_mut()?;
        let matches_kind = |t: &model::Track| match want {
            inspector::ClipKind::Audio => t.track_type == model::TrackType::Audio,
            inspector::ClipKind::Image => t.track_type == model::TrackType::Image,
            inspector::ClipKind::Text => matches!(
                t.track_type,
                model::TrackType::Text | model::TrackType::Graphics
            ),
            inspector::ClipKind::Video => matches!(
                t.track_type,
                model::TrackType::Video
                    | model::TrackType::Image
                    | model::TrackType::Graphics
            ),
        };
        if let Some(i) = f.project.timeline.tracks.iter().position(matches_kind) {
            return Some((i, f.project.timeline.tracks[i].id.clone()));
        }
        let idx = f.project.timeline.tracks.len();
        let name = format!("{} {}", want.label(), idx);
        f.project
            .timeline
            .tracks
            .push(empty_track(format!("track-{}", idx + 1), track_type_for_kind(want), name));
        Some((idx, f.project.timeline.tracks[idx].id.clone()))
    }

    fn add_pool_item(&mut self, id: media_pool::MediaId) {
        let Some(item) = self.media_pool.get(id).cloned() else {
            return;
        };
        let duration_f64 = item
            .duration_sec
            .filter(|d| d.is_finite() && *d > 0.0)
            .unwrap_or(5.0);
        let kind = match item.kind {
            media_pool::MediaKind::Audio => inspector::ClipKind::Audio,
            media_pool::MediaKind::Image => inspector::ClipKind::Image,
            media_pool::MediaKind::Video | media_pool::MediaKind::Unknown => {
                inspector::ClipKind::Video
            }
        };
        // Append after the current end of the timeline (no collision
        // handling — the timeline widget allows overlaps by design).
        let start = self
            .timeline_clips
            .iter()
            .map(|c| c.end_sec())
            .fold(0.0f32, f32::max);
        let duration = duration_f64 as f32;

        let model_media_id = format!("{id}");
        let mut clip_counter = self.timeline_clips.len() + 1;
        let model_clip_id = loop {
            let candidate = format!("clip-{model_media_id}-{clip_counter}");
            let taken = self.project_file.as_ref().is_some_and(|f| {
                f.project
                    .timeline
                    .tracks
                    .iter()
                    .flat_map(|t| t.clips.iter())
                    .any(|c| c.id == candidate)
            });
            if !taken {
                break candidate;
            }
            clip_counter += 1;
        };

        let (track_idx, track_id) = self
            .ensure_model_track(kind)
            .unwrap_or_else(|| (0, "track-1".to_string()));
        if let Some(f) = &mut self.project_file {
            if !f
                .project
                .media_library
                .items
                .iter()
                .any(|m| m.id == model_media_id)
            {
                let dims = (
                    f.project.settings.width.max(0) as u32,
                    f.project.settings.height.max(0) as u32,
                );
                let dims = if dims.0 > 0 && dims.1 > 0 {
                    dims
                } else {
                    (1920, 1080)
                };
                f.project
                    .media_library
                    .items
                    .push(model_media_item(&item, model_media_id.clone(), dims));
            }
            if track_idx < f.project.timeline.tracks.len() {
                f.project.timeline.tracks[track_idx].clips.push(model_clip_for_pool(
                    model_clip_id.clone(),
                    model_media_id.clone(),
                    track_id.clone(),
                    item.name.clone(),
                    start as f64,
                    duration_f64,
                ));
            }
        }

        let idx = self.timeline_clips.len();
        self.timeline_clips.push(timeline::TimelineClip::new(
            track_idx,
            start,
            duration,
            item.name.clone(),
            color_for_kind(kind),
        ));
        self.clip_media.push(ClipMediaRef {
            model_clip_id: Some(model_clip_id),
            model_media_id: Some(model_media_id),
            path: Some(item.path.clone()),
            kind,
            text_id: None,
        });

        let end = start as f64 + duration_f64;
        if end > self.transport.duration_sec {
            self.transport.set_duration(end);
        }
        self.selected_clip = Some(idx);
        self.inspector_synced_to = None;
        self.reconcile_inspector();
        self.load_preview_for_selection(idx);
        self.sync_undo_clips_from_timeline();
        self.mark_dirty();
        self.status_line = format!("Added {} to timeline at {:.2}s", item.name, start);
    }

    fn add_text_clip(&mut self) {
        // T1261 T2: ensure a Text track, materialise in the typed
        // model immediately (mirrors `add_pool_item` ordering), and
        // stamp `model_clip_id` — previously the mirror used a
        // hardcoded track 0 / `None` id and the clip never persisted.
        let clip =
            text_clip::add_text_clip_at_playhead(&mut self.text_clips, self.transport.playhead_sec);
        let (track_idx, track_id) = self
            .ensure_model_track(inspector::ClipKind::Text)
            .unwrap_or_else(|| (0, "track-1".to_string()));
        let persisted = if let Some(f) = &mut self.project_file {
            let _ = text_clip::add_text_to_project(&mut f.project, &clip, &track_id);
            true
        } else {
            false
        };
        let idx = self.timeline_clips.len();
        self.timeline_clips.push(timeline::TimelineClip::new(
            track_idx,
            clip.start_time as f32,
            clip.duration as f32,
            clip.style.text.clone(),
            color_for_kind(inspector::ClipKind::Text),
        ));
        self.clip_media.push(ClipMediaRef {
            model_clip_id: Some(clip.id.clone()),
            model_media_id: None,
            path: None,
            kind: inspector::ClipKind::Text,
            text_id: Some(clip.id.clone()),
        });
        let end = clip.end_time();
        if end > self.transport.duration_sec {
            self.transport.set_duration(end);
        }
        self.selected_clip = Some(idx);
        self.inspector_synced_to = None;
        self.reconcile_inspector();
        self.sync_undo_clips_from_timeline();
        self.mark_dirty();
        self.status_line = if persisted {
            format!(
                "Added text clip \"{}\" at {:.2}s",
                clip.style.text, clip.start_time
            )
        } else {
            format!(
                "Added text clip \"{}\" at {:.2}s (not yet persisted in model save)",
                clip.style.text, clip.start_time
            )
        };
    }

    /// Sync one text mirror clip's timing into its view entry and
    /// apply it to the typed model immediately (T1261 T4). No-op for
    /// non-text/out-of-range rows. Uses `TextClip::new` so the f32
    /// mirror timings get the same sanitisation as constructed clips.
    fn sync_and_apply_text_clip_at(&mut self, idx: usize) {
        let Some(tid) = self.clip_media.get(idx).and_then(|m| m.text_id.clone()) else {
            return;
        };
        let Some(mirror) = self.timeline_clips.get(idx) else {
            return;
        };
        let (start, duration, track) = (mirror.start_sec as f64, mirror.duration_sec as f64, mirror.track);
        let track_id = self
            .project_file
            .as_ref()
            .and_then(|f| f.project.timeline.tracks.get(track))
            .map(|t| t.id.clone())
            .unwrap_or_else(|| "track-1".to_string());
        let mut edited: Option<text_clip::TextClip> = None;
        if let Some(tc) = self.text_clips.iter_mut().find(|c| c.id == tid) {
            *tc = text_clip::TextClip::new(tid.clone(), start, duration, tc.style.clone());
            edited = Some(tc.clone());
        }
        if let (Some(edited), Some(f)) = (edited, self.project_file.as_mut()) {
            text_clip::apply_text_clips_to_project(&mut f.project, &[edited], &track_id);
        }
    }

    fn do_undo(&mut self) {
        if self.undo_stack.undo() {
            self.timeline_clips = self.undo_clips.borrow().clone();
            // T1261 T4b: undo restores only the mirror; re-sync text
            // timings into the view + model so they cannot diverge.
            for idx in 0..self.timeline_clips.len() {
                self.sync_and_apply_text_clip_at(idx);
            }
            self.mark_dirty();
            self.status_line = "Undo".to_string();
        }
    }

    fn do_redo(&mut self) {
        if self.undo_stack.redo() {
            self.timeline_clips = self.undo_clips.borrow().clone();
            // T1261 T4b: see `do_undo`.
            for idx in 0..self.timeline_clips.len() {
                self.sync_and_apply_text_clip_at(idx);
            }
            self.mark_dirty();
            self.status_line = "Redo".to_string();
        }
    }

    /// Select every timeline clip (T2190; Edit > Select All and the
    /// Ctrl+A chord): fills `timeline.selection_set` with
    /// `0..len` via the existing `timeline` primitives
    /// ([`timeline::clear_clip_selection`] +
    /// `SelectionSet::extend_range` — there is no dedicated
    /// `select_all` helper in `timeline.rs`) and keeps a valid
    /// primary selection (`selected_clip` / `timeline.selected`):
    /// the current primary when still in range, else clip 0, so
    /// the inspector/preview stay bound to a real clip exactly as
    /// after a click-select. Selection-only: never marks dirty
    /// (mirrors the `outcome.selected` handling in `editor_ui`).
    /// Multi-clip edits over the set remain the documented
    /// follow-up in `timeline.rs`; this only selects/outlines.
    fn select_all_clips(&mut self) {
        if self.timeline_clips.is_empty() {
            timeline::clear_clip_selection(&mut self.timeline);
            self.selected_clip = None;
            self.status_line = "No clips to select".to_string();
            return;
        }
        let last = self.timeline_clips.len() - 1;
        timeline::clear_clip_selection(&mut self.timeline);
        self.timeline.selection_set.extend_range(0, last);
        let primary = match self.selected_clip {
            Some(idx) if idx <= last => idx,
            _ => 0,
        };
        let primary_changed = self.selected_clip != Some(primary);
        self.selected_clip = Some(primary);
        self.timeline.selected = Some(primary);
        if primary_changed {
            self.load_preview_for_selection(primary);
        }
        self.status_line = format!("Selected all {} clips", self.timeline_clips.len());
    }

    /// App-level file/edit chords (T750; SHORTCUTS-AUDIT-T744 P0-2/P0-3):
    /// `Ctrl/Cmd+S` save, `Ctrl/Cmd+Shift+S` save-as, `Ctrl/Cmd+O`
    /// open, `Ctrl/Cmd+E` export, `Ctrl/Cmd+Z` undo, and
    /// `Ctrl/Cmd+Shift+Z` / `Ctrl/Cmd+Y` redo; plus T2190
    /// `Ctrl/Cmd+N` new (the File > New Project welcome switch,
    /// inlined there — no standalone new-project fn exists; the
    /// welcome flow's `new_project_from_welcome` needs a chosen
    /// spec, so the chord only navigates like the menu item),
    /// `Ctrl/Cmd+A` select all ([`Self::select_all_clips`], the
    /// Edit > Select All fn), and `Ctrl/Cmd+J` collaboration
    /// window toggle (`collab_open`). Every chord dispatches
    /// to the exact fn its menu item calls (Save/Save-As above,
    /// `open_project_dialog` + [`Self::open_project_path`],
    /// [`Self::open_export_dialog`], [`Self::do_undo`]/[`Self::do_redo`]),
    /// so `status_line` and `dirty` behaviour matches the menus.
    ///
    /// Focus guard (T2272): returns immediately only while a *text*
    /// edit has focus — with no exceptions — so e.g. egui's in-field
    /// text undo keeps working; this mirrors
    /// `transport::handle_shortcuts`. The probe is
    /// [`shortcuts_help::focused_widget_is_text_edit`], not
    /// `ctx.wants_keyboard_input()`: in egui 0.29.1 that is simply
    /// `focused().is_some()` for *any* widget, so the old guard also
    /// suppressed every chord while a button/slider/canvas held focus
    /// after a click. At most one chord fires per
    /// call (the first matching press in event order), OS key-repeat
    /// is ignored, and the matched press is consumed from the input
    /// events (the `transport` consume pattern) so no widget also
    /// acts on it. Called from `update` (both screens, like the
    /// menu bar) before the screen match; the transport/timeline
    /// handlers ignore command combos, so there is no overlap.
    fn handle_app_shortcuts(&mut self, ctx: &egui::Context) {
        // T2272: text-edit-only guard (see doc above) — a focused
        // button/slider/canvas must not suppress these chords.
        if shortcuts_help::focused_widget_is_text_edit(ctx) {
            return;
        }
        let chord = ctx.input_mut(|input| {
            let mut found: Option<AppShortcut> = None;
            input.events.retain(|event| {
                if found.is_some() {
                    return true;
                }
                let shortcut = if let egui::Event::Key {
                    key,
                    pressed: true,
                    repeat: false,
                    modifiers,
                    ..
                } = event
                {
                    app_shortcut_for(*key, *modifiers)
                } else {
                    None
                };
                match shortcut {
                    Some(shortcut) => {
                        found = Some(shortcut);
                        false
                    }
                    None => true,
                }
            });
            found
        });
        match chord {
            Some(AppShortcut::Save) => {
                self.save_project();
            }
            Some(AppShortcut::SaveAs) => {
                self.save_project_as_dialog();
            }
            Some(AppShortcut::Open) => {
                if let Some(path) = project_io::open_project_dialog() {
                    self.open_project_path(path);
                }
            }
            Some(AppShortcut::Export) => {
                self.open_export_dialog();
            }
            Some(AppShortcut::Undo) => {
                self.do_undo();
            }
            Some(AppShortcut::Redo) => {
                self.do_redo();
            }
            // T2190: identical body to File > New Project in
            // `menu_bar` (the only "new" entry point; creating the
            // project itself happens in the welcome flow).
            Some(AppShortcut::New) => {
                self.screen = welcome::AppScreen::Welcome;
                self.welcome.refresh();
                // T1250 §8.1: returning to Welcome re-checks recovery.
                self.welcome_recovery_checked_for = None;
                self.status_line =
                    "Choose a format or open a recent project.".to_string();
            }
            Some(AppShortcut::SelectAll) => {
                self.select_all_clips();
            }
            Some(AppShortcut::ToggleCollab) => {
                self.collab_open = !self.collab_open;
            }
            None => {}
        }
    }

    /// `?` opens the shortcuts help (T793/T1240; gate fixed T2272):
    /// plain `Key::Questionmark` per
    /// [`shortcuts_help::help_open_key_pressed`], gated on
    /// [`shortcuts_help::should_block_help_key`] (text-edit focus only,
    /// not egui 0.29's any-widget `wants_keyboard_input`) so typing `?`
    /// into a text field stays ordinary text while a focused
    /// button/slider/canvas no longer suppresses `?`. OS key-repeat is
    /// ignored.
    /// Polled from `update()`; read-only (the press is not consumed).
    fn poll_help_open_key(&mut self, ctx: &egui::Context) {
        if shortcuts_help::should_block_help_key(ctx) {
            return;
        }
        let pressed = ctx.input(|input| {
            input.events.iter().any(|event| {
                matches!(event, egui::Event::Key { key, pressed: true, repeat: false, modifiers, .. }
                    if shortcuts_help::help_open_key_pressed(*key, *modifiers))
            })
        });
        if pressed {
            self.shortcuts_help_state.open = true;
        }
    }

    /// Re-assert the timeline focus lock for the currently focused
    /// widget (T2276, audit P0 #3): with no `set_focus_lock_filter`
    /// anywhere in this crate, egui 0.29.1's `Focus::begin_pass`
    /// mapped ArrowLeft/Right (modifiers ignored) to a spatial
    /// `FocusDirection` from the raw input, so a canvas-focused
    /// arrow stepped the playhead in transport *and* jumped focus
    /// at `end_pass`, and a clip/ruler-focused arrow moved focus
    /// instead of nudging the selected clip.
    ///
    /// Vendored timing (egui 0.29.1): `Context::run` calls
    /// `begin_pass` (which reads the focused widget's stored
    /// `EventFilter` and records the direction from this pass's
    /// events) *before* the `update` closure, then `end_pass`
    /// applies any cardinal move (`context.rs:814-816`;
    /// `memory/mod.rs:544-603,605-621`). A filter set here therefore
    /// takes effect at the *next* pass's `begin_pass` — the same
    /// re-assert-every-frame pattern egui's own Slider/TextEdit
    /// use (`widgets/slider.rs:681-696`). `Memory::
    /// set_focus_lock_filter` additionally requires the widget to
    /// have held focus last frame (`memory/mod.rs:848-856`), so the
    /// residual leak is exactly one pass: an arrow landing in the
    /// first pass after focus is gained (its begin_pass still read
    /// the default filter) can still navigate once. Steady state
    /// is locked, which is what makes repeated stepping/nudging
    /// keep focus.
    ///
    /// Arrows are not stranded by the lock: canvas-focused arrows
    /// are consumed by `transport::handle_shortcuts` (its
    /// `should_consume_for_focus` exempts the canvas), and
    /// clip/ruler-focused arrows are yielded by transport and read
    /// by the timeline nudge helpers under
    /// `timeline_keys_allowed` (text-edit probe gate, T2275).
    /// Non-timeline focused widgets are untouched: only the
    /// focused id is passed, egui holds a single focused widget,
    /// and the `Memory` guard no-ops unless it is that widget — a
    /// focused slider/text edit keeps its own internal filter.
    fn apply_timeline_focus_lock(&self, ctx: &egui::Context) {
        let Some(focused) = ctx.memory(|m| m.focused()) else {
            return;
        };
        if !is_timeline_focus_lock_id(focused, transport::canvas_id(), self.timeline_clips.len())
        {
            return;
        }
        let filter = timeline_focus_lock_filter(true);
        ctx.memory_mut(|m| m.set_focus_lock_filter(focused, filter));
    }

    // -- editor layout ---------------------------------------------------

    fn editor_ui(&mut self, ctx: &egui::Context) {
        // Toasts (AUDIT-LAYOUT-3x, T1870): rendered once per frame
        // at the top level here — the bottom status bar below is
        // the persistent channel (`status_line`); toasts are the
        // transient overlay it now complements. A toast pushed
        // later in the frame (e.g.
        // by `poll_export_job` via `export_window`) shows on the
        // next frame. No-op while the queue is empty.
        crate::crash::render_toasts(ctx, &mut self.toasts, now_unix_secs());

        // Zoom: `timeline_view` is authoritative; the timeline widget
        // sanitizes `px_per_sec` each frame, so copy back afterwards.
        self.timeline.px_per_sec = self.timeline_view.px_per_sec;
        transport::handle_shortcuts(ctx, &mut self.transport, &mut self.timeline_view);
        self.timeline.px_per_sec = self.timeline_view.px_per_sec;

        // Canonical tick (shuttle rate / looping honoured here; the
        // preview pane's own tick is disabled by the bridge below).
        let dt = ctx.input(|i| i.predicted_dt) as f64;
        self.transport.tick(dt);
        // T1435 P0 + PREVIEW-AUDIO-P1: slave preview audio to the
        // post-tick transport (editor screen only, never inside
        // `central_preview_ui`); ctx drives repaint polling while a
        // programme render/load is pending (D12).
        self.sync_preview_audio(ctx);

        self.reconcile_inspector();

        // T1720 project-lock banner (design §5.2, phase-1 label form):
        // persistent top strip while the lock is lost (heartbeat
        // stand-down) or the project is held elsewhere (read-only).
        // Polled straight off the guard each frame; the save path
        // re-checks synchronously regardless (§6), so a missed frame
        // can never cause a bad write.
        let lock_lost = self
            .project_lock
            .as_ref()
            .is_some_and(|guard| guard.lost());
        let lock_readonly = self.project_lock_readonly.clone();
        if lock_lost || lock_readonly.is_some() {
            egui::TopBottomPanel::top("project_lock_banner").show(ctx, |ui| {
                if lock_lost {
                    ui.colored_label(
                        egui::Color32::LIGHT_RED,
                        "Project lock lost — changes may be overwritten by another editor",
                    );
                } else if let Some(holder) = &lock_readonly {
                    ui.colored_label(
                        egui::Color32::LIGHT_RED,
                        format!(
                            "Read-only. This project is open in {holder}, so saving to it is disabled here."
                        ),
                    );
                }
            });
        }

        // Left rail (T2295, parity audit #1 phase 1): thin vertical
        // strip created FIRST among the left panels (egui stacks
        // left panels left-to-right in creation order), so it sits
        // at the far left of the media pool. Text labels stacked
        // vertically (honest text, no glyphs; full names also in the
        // hover text) mirror the toggles the View menu already
        // drives: Pool/Inspector gate their docked `SidePanel`s
        // below (`pool_open` / `inspector_open`, default visible),
        // the rest flip the existing floating-window `*_open` flags
        // rendered later this frame. `selectable_label` paints the
        // active (visible/open) state. Editor-only by construction:
        // this fn runs only on the Editor screen, never on Welcome.
        // T2309: widened 44 -> 60px and labels 10 -> 9px (T2295
        // noted "Inspector"/"Transcript" overflowed slightly at
        // 44px). Honest width estimate: egui's default
        // Proportional font (Ubuntu-Light advances, vendored
        // epaint_default_fonts) measures "Transcript" ~40px at
        // 9px (~45px at 10px) and "Inspector" ~38px; with
        // SelectableLabel's 2x4px button padding the widest
        // label is ~48px, inside the 60-8px padding budget.
        // Vendored egui 0.29.1 panel.rs: SidePanel::new defaults
        // width_range to 96..INF, but default_width() lowers
        // width_range.min via at_most(default), so 44px did
        // render at 44; however show_inside_dyn starts from any
        // stored PanelState rect and only clamp_to_range()s it,
        // so min_width(52)/max_width(64) after default_width(60)
        // bound a stale stored width to 52..=64 around the 60px
        // default (fresh panels render exactly 60px).
        egui::SidePanel::left("rail")
            .default_width(60.0)
            .min_width(52.0)
            .max_width(64.0)
            .resizable(false)
            .show(ctx, |ui| {
                if ui
                    .selectable_label(
                        self.pool_open,
                        egui::RichText::new("Pool").size(9.0),
                    )
                    .on_hover_text("Media Pool — show/hide the docked panel")
                    .clicked()
                {
                    self.pool_open = !self.pool_open;
                }
                if ui
                    .selectable_label(
                        self.inspector_open,
                        egui::RichText::new("Inspector").size(9.0),
                    )
                    .on_hover_text("Inspector — show/hide the docked panel")
                    .clicked()
                {
                    self.inspector_open = !self.inspector_open;
                }
                if ui
                    .selectable_label(
                        self.captions_open,
                        egui::RichText::new("Captions").size(9.0),
                    )
                    .on_hover_text("Captions — show/hide the Captions window")
                    .clicked()
                {
                    self.captions_open = !self.captions_open;
                }
                if ui
                    .selectable_label(
                        self.transcript_open,
                        egui::RichText::new("Transcript").size(9.0),
                    )
                    .on_hover_text("Transcript — show/hide the Transcript window")
                    .clicked()
                {
                    self.transcript_open = !self.transcript_open;
                }
                if ui
                    .selectable_label(
                        self.mixer_open,
                        egui::RichText::new("Mixer").size(9.0),
                    )
                    .on_hover_text("Mixer — show/hide the Mixer window")
                    .clicked()
                {
                    self.mixer_open = !self.mixer_open;
                }
                if ui
                    .selectable_label(
                        self.effects_open,
                        egui::RichText::new("Effects").size(9.0),
                    )
                    .on_hover_text("Effects — show/hide the Effects window")
                    .clicked()
                {
                    self.effects_open = !self.effects_open;
                }
                if ui
                    .selectable_label(
                        self.color_open,
                        egui::RichText::new("Color").size(9.0),
                    )
                    .on_hover_text("Color — show/hide the Color window")
                    .clicked()
                {
                    self.color_open = !self.color_open;
                }
                if ui
                    .selectable_label(
                        self.speed_open,
                        egui::RichText::new("Speed").size(9.0),
                    )
                    .on_hover_text("Speed — show/hide the Speed window")
                    .clicked()
                {
                    self.speed_open = !self.speed_open;
                }
            });

        // Left: media pool (panel first; actions applied right after).
        let mut pool_actions: Vec<media_pool::MediaPoolAction> = Vec::new();
        // T2251: set by the Android `pick_files` stub below when the
        // panel's Import button is clicked, so the click surfaces
        // `status_line` instead of silently no-opping.
        #[cfg(target_os = "android")]
        let mut pool_import_unavailable = false;
        // T2295 rail: the pool panel (id unchanged) is shown only
        // while `pool_open` — the rail toggled it above, this frame.
        if self.pool_open {
            egui::SidePanel::left("media_pool_panel")
                .default_width(260.0)
                .resizable(true)
                .show(ctx, |ui| {
                    // rfd 0.15 blocking pick_files -> Vec<PathBuf> (see the
                    // note in project_io.rs on the blocking dialog API).
                    // PR-A: cfg-gated on Android (no rfd backend; SAF is
                    // P1) — the Android stub returns an empty vec, but
                    // T2251: it also flags the click so `status_line`
                    // explains the unavailable picker instead of the
                    // Import button silently no-opping (the button
                    // widget itself is rendered in
                    // `media_pool::MediaPool::show_panel`, outside this
                    // file, so it cannot be `add_enabled(false)`-ed
                    // from here).
                    let mut pick_files = || -> Vec<PathBuf> {
                        #[cfg(not(target_os = "android"))]
                        {
                            rfd::FileDialog::new()
                                .set_title("Import media")
                                .pick_files()
                                .unwrap_or_default()
                        }
                        #[cfg(target_os = "android")]
                        {
                            pool_import_unavailable = true;
                            Vec::new()
                        }
                    };
                    pool_actions = self.media_pool.show_panel(ui, &mut pick_files);
                });
        }
        #[cfg(target_os = "android")]
        {
            if pool_import_unavailable {
                self.status_line =
                    "File picker not available on Android yet".to_string();
            }
        }
        for action in pool_actions {
            if let media_pool::MediaPoolAction::AddToTimeline(id) = action {
                self.add_pool_item(id);
            }
        }

        // Right: inspector (owns its SidePanel "inspector_panel").
        // T1817: `render_inspector_panel` returns `()`, so capture the
        // pre-render view and write model-backed edits back only when
        // the render actually changed it (name/text still sync via
        // the next `reconcile_inspector`, idempotently).
        // T2295 rail: `render_inspector_panel` owns its `SidePanel`
        // (`inspector_panel`, id unchanged), so gating visibility
        // is simply not calling it while `inspector_open` is off;
        // `reconcile_inspector` above still syncs the props.
        if self.inspector_open {
            let inspector_before = self.inspector_props.clone();
            inspector::render_inspector_panel(ctx, &mut self.inspector_props);
            if inspector_before != self.inspector_props {
                self.apply_inspector_to_model_clip();
            }
        }

        // Voiceover (T669): toggled window (View menu); synced and
        // rendered by `voiceover_window` before it can draw.
        self.voiceover_window(ctx);

        // T757: the remaining toggled panel windows (View menu),
        // each a voiceover-style `egui::Window` over its panel state.
        self.keyframes_window(ctx);
        self.mixer_window(ctx);
        self.captions_window(ctx);
        self.transcript_window(ctx);
        self.markers_window(ctx);
        self.transitions_window(ctx);
        // T2155 per-clip effects write-back: both windows below
        // mutate the shared `effect_state` through `()`-returning
        // renderers (no changed signal), so snapshot the small
        // `Clone` state before them and diff after — one clone per
        // frame. On a diff, persist to the selected typed clip
        // (canonical-compare + dirty inside the helper); identity
        // resolves here, before the timeline below can change the
        // selection, so an edit always lands on the clip it was
        // made on.
        let effect_state_before = self.effect_state.clone();
        self.effects_window(ctx);
        self.color_window(ctx);
        if effect_state_before != self.effect_state {
            self.write_back_effects_if_changed();
        }
        // T2244 per-clip speed write-back: `speed_window` mutates
        // `speed_state` through the `()`-returning
        // `render_speed_panel` (no changed signal), so snapshot the
        // small `Clone` state before it and diff after — one clone
        // per frame. On a diff, persist to the selected typed clip
        // (canonical-compare + dirty inside the helper); identity
        // resolves here, before the timeline below can change the
        // selection, so an edit always lands on the clip it was made
        // on (same ordering guarantee as the effects block above).
        let speed_state_before = self.speed_state.clone();
        self.speed_window(ctx);
        if speed_state_before != self.speed_state {
            self.write_back_speed_if_changed();
        }
        self.ai_chat_window(ctx);
        self.collab_window(ctx);
        self.share_window(ctx);
        self.render_cache_window(ctx);
        self.templates_window(ctx);
        self.history_window(ctx);
        self.shapes_window(ctx);

        // Bottom status bar (T2245, audit finding (d)): `status_line`
        // on the left, project/dirty + clip count on the right. Shown
        // BEFORE `timeline_panel` on purpose: egui 0.29 allocates
        // each bottom panel from the then-current available rect
        // (the first bottom panel claims the bottom edge, later
        // ones stack above it), so this order puts the thin bar at
        // the very bottom with the timeline above it. Default
        // panel height is a single interact row + frame margins;
        // non-resizable. Editor-only: this panel exists solely
        // here, so the welcome screen has no status bar — it
        // renders `status_line` as a weak label plus toasts in
        // `update` instead (T2269).
        // Values are snapshotted at this point in the frame;
        // status changes made by the timeline handling below
        // appear on the next frame.
        egui::TopBottomPanel::bottom("status_bar")
            .resizable(false)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(self.status_line.as_str());
                    ui.with_layout(
                        egui::Layout::right_to_left(egui::Align::Center),
                        |ui| {
                            // Same name/dirty derivation as
                            // `sync_window_title` (incl. the `*`
                            // dirty suffix from `window_title`).
                            ui.label(window_title(
                                self.project_display_name().as_deref(),
                                self.dirty,
                            ));
                            ui.label(format!("{} clips", self.timeline_clips.len()));
                            if let Some(idx) = self.selected_clip {
                                ui.label(format!("clip {idx} selected"));
                            }
                        },
                    );
                });
            });

        // Bottom: timeline.
        self.timeline.selected = self.selected_clip;
        self.timeline.duration_sec = self.transport.duration_sec as f32;
        self.timeline.playhead_sec = self.transport.playhead_sec as f32;
        let starts_before: Vec<f32> = self
            .timeline_clips
            .iter()
            .map(|c| c.start_sec)
            .collect();
        let tracks_before: Vec<usize> = self
            .timeline_clips
            .iter()
            .map(|c| c.track)
            .collect();
        let mut outcome = timeline::TimelineOutcome::default();
        // T2226: egui panels default to `resizable: false`, so the
        // timeline could neither grow past 220 (extra tracks clipped)
        // nor shrink. Floor 120 ~= `timeline_content_height(1)` (100:
        // overview 28 + ruler 28 + track pitch 40 + gap 4) + heading
        // row/frame margins. Resized height persists via egui's
        // `PanelState`, keyed by this panel's unchanged id.
        egui::TopBottomPanel::bottom("timeline_panel")
            .default_height(220.0)
            .resizable(true)
            .min_height(120.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    // T2247 (ui-audit-timeline #4): log-scale zoom
                    // slider. Captured before any row widget consumes
                    // width: the panel inner width, used for Fit below.
                    let panel_width_px = ui.available_width();
                    ui.heading(self.i18n.t("Timeline", &[]));
                    let zoom_min = f64::from(timeline::MIN_PX_PER_SEC);
                    let zoom_max = f64::from(timeline::MAX_PX_PER_SEC);
                    // The slider binds normalized `t` (derived from the
                    // current px/s each frame, so cursor/wheel zoom,
                    // which sets px_per_sec directly, is reflected);
                    // its own value display is hidden because a raw
                    // `t` would read 0..=1, and the readout label
                    // below shows the px/s value instead.
                    let mut zoom_t = zoom_slider_t(
                        f64::from(timeline::sanitize_px_per_sec(self.timeline.px_per_sec)),
                        zoom_min,
                        zoom_max,
                    );
                    let zoom_response = ui.add(
                        egui::Slider::new(&mut zoom_t, 0.0..=1.0)
                            .clamping(egui::SliderClamping::Always)
                            .show_value(false),
                    );
                    if zoom_response.changed() {
                        self.timeline.px_per_sec = timeline::sanitize_px_per_sec(
                            px_per_sec_for_t(zoom_t, zoom_min, zoom_max) as f32,
                        );
                    }
                    let readout_px_per_sec =
                        f64::from(timeline::sanitize_px_per_sec(self.timeline.px_per_sec));
                    ui.label(format!("{readout_px_per_sec:.0} px/s")).on_hover_text(
                        "Timeline zoom (pixels per second) — drag slider or click Fit",
                    );
                    if ui.button("Fit").clicked() {
                        // `apply_zoom_to_fit` expects the viewport
                        // width the timeline canvas actually shows.
                        // That rect is only created by `timeline_ui`
                        // below (inside its ScrollArea), so at this
                        // header site approximate it from the panel
                        // inner width minus the track-header gutter —
                        // the same subtraction `timeline_ui_readonly`
                        // uses for its visible width
                        // (`available_width - TRACK_HEADER_WIDTH`).
                        // Padding 0: the gutter is already excluded.
                        // Guarded so an empty duration / too-narrow
                        // panel no-ops instead of the helper's
                        // invalid-input fallback (reset to the default
                        // zoom). The stored zoom syncs to
                        // `timeline_view` after this panel (below).
                        let viewport_width_px =
                            (panel_width_px - timeline::TRACK_HEADER_WIDTH).max(0.0) as f64;
                        let duration_sec = f64::from(timeline::effective_duration_sec(
                            self.timeline.duration_sec,
                            &self.timeline_clips,
                        ));
                        if duration_sec.is_finite()
                            && duration_sec > 0.0
                            && viewport_width_px > 0.0
                        {
                            timeline::apply_zoom_to_fit(
                                &mut self.timeline,
                                duration_sec,
                                viewport_width_px,
                                0.0,
                            );
                        }
                    }
                    // T2288: painted Select/Blade tool buttons (web
                    // parity; the widget paints none itself — see
                    // `timeline::TimelineTool`). App-side because the
                    // tool state is `self.timeline.tool`, set here
                    // before `timeline_ui` below consumes it this
                    // frame, so no canvas/ruler offsets shift. Text
                    // labels via `TimelineTool::label` (no icon glyphs);
                    // `selectable_label` paints the active tool.
                    // Clicks reuse the keyboard setter path via
                    // `tool_after_tool_button_click`: `B` toggles
                    // Blade, `Esc` returns to Select (no `V` binding).
                    if ui
                        .selectable_label(
                            tool_button_active(
                                self.timeline.tool,
                                timeline::TimelineTool::Select,
                            ),
                            timeline::TimelineTool::Select.label(),
                        )
                        .on_hover_text(
                            "Selection tool — click selects, drag moves/trims (Esc returns to Select)",
                        )
                        .clicked()
                    {
                        self.timeline.tool = tool_after_tool_button_click(
                            self.timeline.tool,
                            timeline::TimelineTool::Select,
                        );
                    }
                    if ui
                        .selectable_label(
                            tool_button_active(
                                self.timeline.tool,
                                timeline::TimelineTool::Blade,
                            ),
                            timeline::TimelineTool::Blade.label(),
                        )
                        .on_hover_text(
                            "Blade tool — click a clip to split it at the click point (B toggles)",
                        )
                        .clicked()
                    {
                        self.timeline.tool = tool_after_tool_button_click(
                            self.timeline.tool,
                            timeline::TimelineTool::Blade,
                        );
                    }
                    // T2278: add-track entry point (web parity: the
                    // timeline toolbar's "+ Track" / "Add track"
                    // menu). Gated on a typed project — unlike
                    // Fit/zoom above (purely mirror `TimelineState`
                    // ops that also work mirror-only), a new track
                    // only exists in the typed model, so with no
                    // `project_file` (`blank()` / mirror-only) the
                    // button is disabled and the helper no-ops.
                    if ui
                        .add_enabled(
                            self.project_file.is_some(),
                            egui::Button::new("+ Track"),
                        )
                        .on_hover_text("Add a new video track")
                        .clicked()
                    {
                        self.add_track_from_header();
                    }
                    ui.label(format!("{} clips", self.timeline_clips.len()));
                });
                // T2318: floor the painted row count at the typed
                // model's track count so a just-added clip-less track
                // paints a row + header instead of being invisible
                // until a clip lands. No typed project (`blank()` /
                // mirror-only) reads `0`, leaving the widget's
                // clip-derived (mirror) row count unchanged.
                self.timeline.min_track_rows = self
                    .project_file
                    .as_ref()
                    .map(|p| p.project.timeline.tracks.len())
                    .unwrap_or(0);
                outcome =
                    timeline::timeline_ui(ui, &mut self.timeline, &mut self.timeline_clips);
            });
        self.timeline_view.px_per_sec = self.timeline.px_per_sec;

        if let Some(sec) = outcome.seeked_to {
            self.transport.seek_clamped(sec as f64);
        }
        if outcome.selected != self.selected_clip {
            self.selected_clip = outcome.selected;
            if let Some(idx) = self.selected_clip {
                self.load_preview_for_selection(idx);
            }
        }
        // The slice timeline widget reports Delete but leaves removal
        // to the caller: drop the clip from both index-aligned vecs and
        // reset history (recorded move commands are index-based and
        // would target the wrong clips after a removal). Duplicate /
        // split / freeze requests are applied further below (after the
        // trim block), via the `timeline` pub fns.
        if outcome.delete_requested {
            if let Some(idx) = self.selected_clip {
                if idx < self.timeline_clips.len() {
                    // T1261 T6: capture the text id before removal so
                    // the view + model entries can be dropped too
                    // (previously a deleted text clip kept painting).
                    let deleted_text_id = self
                        .clip_media
                        .get(idx)
                        .and_then(|m| m.text_id.clone());
                    self.timeline_clips.remove(idx);
                    if idx < self.clip_media.len() {
                        self.clip_media.remove(idx);
                    }
                    if let Some(tid) = deleted_text_id {
                        self.text_clips.retain(|c| c.id != tid);
                        if let Some(f) = &mut self.project_file {
                            let _ = text_clip::remove_text_from_project(&mut f.project, &tid);
                        }
                    }
                    self.selected_clip = None;
                    self.inspector_props = None;
                    self.inspector_synced_to = None;
                    self.inspector_seeded_for = None;
                    self.undo_stack.clear();
                    self.sync_undo_clips_from_timeline();
                    self.mark_dirty();
                    self.status_line = "Deleted clip".to_string();
                }
            }
        }
        if let Some(mv) = outcome.moved_clip {
            if let (Some(&from_start), Some(&from_track), Some(post_clip)) = (
                starts_before.get(mv.clip_index),
                tracks_before.get(mv.clip_index),
                self.timeline_clips.get(mv.clip_index),
            ) {
                // `mv` is the *requested* drop; record only a real
                // change, read from the clip's actual post-drag values
                // (a rejected cross-track drop leaves the timeline
                // untouched, so it no-ops here automatically).
                let post_start = post_clip.start_sec;
                let post_track = post_clip.track;
                if move_change(
                    from_start as f64,
                    from_track,
                    post_start as f64,
                    post_track,
                ) {
                    self.sync_undo_clips_from_timeline();
                    let shared = self.undo_clips.clone();
                    self.undo_stack.execute(Box::new(
                        undo::MoveClipCommand::<timeline::TimelineClip>::with_apply(
                            shared,
                            mv.clip_index.to_string(),
                            from_start as f64,
                            post_start as f64,
                            from_track,
                            post_track,
                            apply_timeline_move,
                        ),
                    ));
                    self.timeline_clips = self.undo_clips.borrow().clone();
                    self.mark_dirty();
                    self.status_line = format!(
                        "Moved clip {} to {:.2}s",
                        mv.clip_index, mv.start_sec
                    );
                    // T1261 T4: mirror timing -> text view + model.
                    self.sync_and_apply_text_clip_at(mv.clip_index);
                }
            }
        }
        // T619: a finished trim drag was already applied to the slice by
        // `timeline_ui`; only the dirty flag is owed here. (Selection
        // changes above deliberately do not dirty the project.)
        // T1261 T4: also sync a trimmed text clip's timing into the
        // view + model (index was previously discarded).
        if let Some(trim) = outcome.trimmed_clip {
            self.mark_dirty();
            self.sync_and_apply_text_clip_at(trim.clip_index);
        }

        // T642: freeze / properties / track-header / duplicate / split
        // outcomes. The widget used above is the slice variant
        // `timeline_ui`, which only *reports* length-changing edits;
        // `timeline_ui_vec` is the variant that applies them and sets
        // `frozen_clip`/`duplicated_clip`/`split_clip`. Handle both
        // shapes (`*_clip` set = already applied by the widget, so do
        // not re-apply; only `*_requested` set = apply here via the
        // `timeline` pub fns) so neither variant double-applies.
        // `clip_media` is index-aligned with `timeline_clips` (see
        // `ClipMediaRef`), so every inserted clip also inserts a
        // cloned media entry at the same index, mirroring the delete
        // path above. Index-based undo commands are invalid after an
        // insert/remove, so structural edits clear the stack and
        // re-sync the undo mirror (as delete does).
        let mut frozen_idx = outcome.frozen_clip;
        let mut freeze_inserted = match outcome.frozen_clip {
            Some(_) => self
                .timeline_clips
                .len()
                .saturating_sub(starts_before.len())
                .max(1),
            None => 0,
        };
        if frozen_idx.is_none() && outcome.freeze_requested {
            if let Some(clip_index) = self.selected_clip {
                if let Some(clip) = self.timeline_clips.get(clip_index).cloned() {
                    let at_sec = timeline::clip_context_freeze_at_sec(
                        &clip,
                        self.timeline.playhead_sec,
                    );
                    let start_sec = if clip.start_sec.is_finite() && clip.start_sec > 0.0 {
                        clip.start_sec
                    } else {
                        0.0
                    };
                    let frozen_index = if at_sec == start_sec {
                        clip_index
                    } else {
                        clip_index + 1
                    };
                    let len_before = self.timeline_clips.len();
                    if timeline::freeze_frame_at(
                        &mut self.timeline_clips,
                        clip_index,
                        at_sec,
                        timeline::CLIP_CONTEXT_FREEZE_HOLD_SEC,
                    ) {
                        frozen_idx = Some(frozen_index);
                        freeze_inserted =
                            self.timeline_clips.len().saturating_sub(len_before);
                    }
                }
            }
        }
        if let Some(idx) = frozen_idx {
            // The frozen copy (plus the shifted remainder in the
            // mid-clip case, hence up to two inserts) shares the
            // original clip's media entry.
            let source = self.selected_clip.unwrap_or_else(|| idx.saturating_sub(1));
            if let Some(entry) = self.clip_media.get(source).cloned() {
                if idx <= self.clip_media.len() {
                    self.clip_media.insert(idx, entry.clone());
                    if freeze_inserted > 1 && idx < self.clip_media.len() {
                        self.clip_media.insert(idx + 1, entry);
                    }
                }
            }
            self.undo_stack.clear();
            self.sync_undo_clips_from_timeline();
            self.mark_dirty();
            self.status_line = format!("Froze frame on clip {idx}");
        }
        if outcome.properties_requested {
            if let Some(idx) = outcome.properties_clip.or(self.selected_clip) {
                if idx < self.timeline_clips.len() {
                    self.selected_clip = Some(idx);
                    self.timeline.selected = Some(idx);
                    self.load_preview_for_selection(idx);
                    self.status_line = format!("Properties: clip {idx}");
                }
            }
        }
        if let Some(press) = outcome.header_toggled {
            // AUDIT-TIMELINE-34 G1 (T1825): the widget already toggled
            // its own state; mirror the pressed button into the typed
            // model (and the mixer row's mute/solo mirrors) so the
            // toggle persists. `sync_track_header_to_model` marks the
            // project dirty only on an actual model change.
            self.sync_track_header_to_model(press);
            self.status_line = format!(
                "{} {} toggled",
                timeline::default_track_name(press.track),
                press.button.label()
            );
        }
        let mut duplicated_idx = outcome.duplicated_clip;
        if duplicated_idx.is_none() && outcome.duplicate_requested {
            // `duplicate_selected` reads `state.selected`; keep the
            // timeline mirror in step with the app selection first.
            self.timeline.selected = self.selected_clip;
            duplicated_idx =
                timeline::duplicate_selected(&mut self.timeline, &mut self.timeline_clips);
        }
        if let Some(idx) = duplicated_idx {
            // The copy sits right after the original and shares its
            // media entry.
            if idx > 0 {
                if let Some(entry) = self.clip_media.get(idx - 1).cloned() {
                    if idx <= self.clip_media.len() {
                        self.clip_media.insert(idx, entry);
                    }
                }
            }
            self.selected_clip = Some(idx);
            self.timeline.selected = Some(idx);
            self.inspector_synced_to = None;
            self.load_preview_for_selection(idx);
            self.undo_stack.clear();
            self.sync_undo_clips_from_timeline();
            self.mark_dirty();
            self.status_line = if idx > 0 {
                format!("Duplicated clip {} to clip {}", idx - 1, idx)
            } else {
                format!("Duplicated clip {idx}")
            };
        }
        let mut split_idx = outcome.split_clip;
        if split_idx.is_none() && outcome.split_requested {
            // `split_at_playhead` returns only success; locate the
            // piece about to split first (mirroring its strict
            // containment rule) so the outcome can name it and the
            // media entry can be aligned.
            let playhead = self.timeline.playhead_sec;
            let containing = if playhead.is_finite() {
                let ph = if playhead > 0.0 { playhead } else { 0.0 };
                self.timeline_clips.iter().position(|clip| {
                    let start = if clip.start_sec.is_finite() && clip.start_sec > 0.0 {
                        clip.start_sec
                    } else {
                        0.0
                    };
                    let end_raw = clip.end_sec();
                    let end = if end_raw.is_finite() && end_raw > 0.0 {
                        end_raw
                    } else {
                        0.0
                    };
                    ph > start && ph < end
                })
            } else {
                None
            };
            if timeline::split_at_playhead(&mut self.timeline_clips, playhead) {
                split_idx = containing;
            }
        }
        if let Some(idx) = split_idx {
            // The right-hand piece sits right after the first piece
            // and shares its media entry. Selection still points at
            // the first piece, matching `split_at_playhead`.
            if let Some(entry) = self.clip_media.get(idx).cloned() {
                if idx < self.clip_media.len() {
                    self.clip_media.insert(idx + 1, entry);
                }
            }
            self.undo_stack.clear();
            self.sync_undo_clips_from_timeline();
            self.mark_dirty();
            self.status_line = format!("Split clip {idx} at playhead");
        }

        // Central (last): preview + waveform + text overlay.
        self.central_preview_ui(ctx);
    }

    /// Canonical-playing mirror for the preview pump (T1268 §1.3,
    /// decision 1 — gate folded app-side): `transport.playing` gated to
    /// the sanitized shuttle rate being exactly 1.0. Anything else
    /// (shuttle ≠1×, reverse) degrades to the grab path, which seeks to
    /// the absolute copied playhead per frame and is rate-agnostic;
    /// pumping at rate ≠1 would false-seek and respawn every frame.
    /// (Full §2.3 eligibility — clip speed/window, `PumpSourceMap` —
    /// is not in tree yet and is not folded here.)
    fn pump_mirror_playing(&self) -> bool {
        if !self.transport.playing {
            return false;
        }
        let rate = if self.transport.rate.is_finite() && self.transport.rate != 0.0 {
            self.transport.rate.clamp(-4.0, 4.0)
        } else {
            1.0
        };
        rate == 1.0
    }

    /// Central panel with the preview bridge (see module docs):
    /// canonical transport is copied into `preview.transport` before
    /// `preview.ui()`, with `playing` forced false so the pane's
    /// internal 1x tick cannot double-advance or fight shuttle/loop
    /// semantics (the canonical `tick` already ran this frame). Pump
    /// playback is instead signalled through the T860 mirror
    /// (`set_external_playing(pump_mirror_playing())`, T1268 §1.2 — the
    /// force stays; it is the pane-owned half of the two-flag design).
    /// The selected clip's preview effects are mirrored via
    /// `set_effects` (T1223 note): neither source yields an
    /// `EffectState` slice directly — mirror `timeline::TimelineClip`
    /// has no effects field, and typed `model::Clip.effects` is
    /// `Vec<model::Effect>` with deliberately no `EffectState`
    /// conversion in `effects.rs` — so the available `EffectState` is
    /// the shared Effects/Color panel state (`effect_state`, neutral
    /// by default ⇒ no chain ⇒ unchanged grabs). After the pane draws,
    /// its own controls are reconciled back: Play button ->
    /// `transport.play()`; seek slider / step buttons -> seek + pause.
    /// Note the pane's Play/Pause label therefore reads "Play" while
    /// canonically playing; the status line below carries the true
    /// canonical state.
    ///
    /// T2291 header tabs: in `Source` tab the bridge above is inverted —
    /// no canonical copy-in, no external-playing mirror, no post-draw
    /// reconcile — so the pane's own transport (bar Play/step/seek, its
    /// 1x tick, grab/pump at its playhead) navigates the selected clip's
    /// media independent of the timeline playhead, and the canonical
    /// transport is forced paused each frame (the editor's shortcuts/
    /// tick/audio sync already ran earlier this frame, so a spacebar
    /// press in Source mode can advance the timeline cursor by one tick
    /// before this pause lands — documented limitation; source playback
    /// is video-only, preview audio stays slaved to the canonical
    /// programme transport). Entering Source loads the clip's media
    /// from its start (`load_source` resets the pane playhead);
    /// `load_preview_for_selection` keeps the pane file following the
    /// timeline selection in both tabs, and the stale check below
    /// re-loads with the source duration when a selection change left
    /// the loader's preserved timeline duration in place. Text/shape
    /// overlays and the waveform strip are timeline-timed, so they
    /// paint in Program only; scopes/LUT read the retained frame and
    /// follow whatever the pane shows in either tab.
    fn central_preview_ui(&mut self, ctx: &egui::Context) {
        let source_target = self.preview_source_target();
        let source_enabled = source_target.is_some();
        self.preview_tab = preview_tab_after(self.preview_tab, None, source_enabled);
        let mirrored_playhead = self.transport.playhead_sec;
        if self.preview_tab == PreviewTab::Source {
            self.transport.pause();
            self.preview.set_external_playing(false);
            if let Some(want) = source_target.clone() {
                if preview_source_stale(self.preview.source(), &want) {
                    self.preview.load_source(want);
                    // T2302: `want` was built at the current quality
                    // (`scaled_dims` in `preview_source_target`), so
                    // the loaded-quality stamp follows it — a later
                    // Program loader call must not reload-at-same-size.
                    self.preview_loaded_quality = self.preview_quality;
                }
            }
        } else {
            self.preview.transport.playhead_sec = self.transport.playhead_sec;
            self.preview.transport.duration_sec = self.transport.duration_sec;
            self.preview.transport.frame_rate = self.transport.frame_rate();
            self.preview.transport.playing = false;
            self.preview
                .set_external_playing(self.pump_mirror_playing());
        }
        self.preview.set_effects(vec![self.effect_state.clone()]);

        egui::CentralPanel::default().show(ctx, |ui| {
            // T2291 preview header row (web `MonitorTabs` parity):
            // Program/Source tabs plus the Guides paint toggle, drawn
            // before the picture allocation below so `preview_h`
            // accounts for the row. Source is enabled iff a visual
            // timeline clip with a media path is selected
            // (`preview_source_target`); there is no Multicam tab (no
            // native multicam backend).
            // T2302 adds the Quality dropdown after Guides: unlike
            // zoom it needs no `preview.rs` seam, because the pane's
            // grab/pump size is exactly the loaded `PreviewSource`
            // dims, fixed at load time app-side (`scaled_dims` in
            // the loader / Source target) — a quality change is
            // applied by reloading the selected clip at the new size
            // below, in this same frame before `preview.ui`.
            // T2314 adds the Zoom dropdown after Quality, feeding
            // the T2301 `PreviewPane::set_zoom_percent` seam
            // (pane-level, paint-only — see the combo below).
            let mut clicked_tab: Option<PreviewTab> = None;
            let quality_before = self.preview_quality;
            ui.horizontal(|ui| {
                if ui
                    .selectable_label(self.preview_tab == PreviewTab::Program, "Program")
                    .clicked()
                {
                    clicked_tab = Some(PreviewTab::Program);
                }
                if source_enabled {
                    if ui
                        .selectable_label(self.preview_tab == PreviewTab::Source, "Source")
                        .clicked()
                    {
                        clicked_tab = Some(PreviewTab::Source);
                    }
                } else {
                    ui.add_enabled(false, egui::Button::new("Source"))
                        .on_hover_text("Select a video or image clip to view its source");
                }
                ui.checkbox(&mut self.preview_guides, "Guides");
                egui::ComboBox::from_label("Quality")
                    .selected_text(self.preview_quality.label())
                    .show_ui(ui, |ui| {
                        for quality in [
                            PreviewQuality::Full,
                            PreviewQuality::Half,
                            PreviewQuality::Quarter,
                        ] {
                            ui.selectable_value(
                                &mut self.preview_quality,
                                quality,
                                quality.label(),
                            );
                        }
                    });
                // T2314 Zoom dropdown (wiring the T2301 pane zoom
                // seam): pane-level, so it applies in both the
                // Program and Source tabs, and paint-only —
                // selecting an entry calls `set_zoom_percent`
                // (which sanitises to 10..=400 / 100-fit) and never
                // reloads/regrabs the pane (unlike Quality above,
                // which reloads at new grab dims below). The
                // selected text reads the pane's current zoom
                // (`Fit` at exactly 100, else `{:.0}%`).
                let current_zoom = self.preview.zoom_percent();
                let current_zoom_label = preview_zoom_label(current_zoom);
                let mut zoom_choice: Option<f32> = None;
                egui::ComboBox::from_label("Zoom")
                    .selected_text(current_zoom_label.as_str())
                    .show_ui(ui, |ui| {
                        for (label, value) in preview_zoom_options() {
                            // Highlight by label, not value, so at
                            // 100 only `Fit` (the selected-text
                            // label) highlights — not the duplicate
                            // `100%` entry carrying the same value.
                            if ui
                                .selectable_label(label == current_zoom_label.as_str(), label)
                                .clicked()
                            {
                                zoom_choice = Some(value);
                            }
                        }
                    });
                if let Some(value) = zoom_choice {
                    self.preview.set_zoom_percent(value);
                }
            });
            let new_tab = preview_tab_after(self.preview_tab, clicked_tab, source_enabled);
            if new_tab != self.preview_tab {
                self.preview_tab = new_tab;
                if new_tab == PreviewTab::Source {
                    self.transport.pause();
                    if let Some(want) = source_target.clone() {
                        self.preview.load_source(want);
                        // T2302: stamp alongside the stale-branch load
                        // above (`want` carries the current quality).
                        self.preview_loaded_quality = self.preview_quality;
                    }
                }
            }
            // T2302 quality-change reload, same frame, before the
            // pane paints below. Program goes through the loader —
            // its (path, dims, loaded-quality) key now misses on the
            // new quality, so it reloads the selected clip at the
            // scaled size and re-stamps `preview_loaded_quality`
            // (the waveform spawn dedupes by path). Source reloads
            // its freshly-built target directly (the stale check at
            // the top already ran this frame with the pre-change
            // quality, when `source_target` was computed); the next
            // frame's stale check then sees matching scaled dims.
            // No selected visual clip: nothing to reload — the next
            // loader call stamps the new quality when one loads.
            if self.preview_quality != quality_before {
                if self.preview_tab == PreviewTab::Source {
                    if let Some(want) = self.preview_source_target() {
                        self.preview.load_source(want);
                        self.preview_loaded_quality = self.preview_quality;
                    }
                } else if let Some(idx) = self.selected_clip {
                    self.load_preview_for_selection(idx);
                    // The loader's `set_source` reset the pane
                    // playhead to 0 (`load_source`) and the Program
                    // bridge copy at the top already ran this frame —
                    // restore the canonical playhead so this frame
                    // grabs the timeline frame, not t=0 (the next
                    // frame's bridge copy would correct it anyway).
                    self.preview.transport.playhead_sec = mirrored_playhead;
                }
            }
            let avail = ui.available_size();
            let area = ui.available_rect_before_wrap();
            let reserve = if self.waveform_peaks.is_empty() {
                28.0
            } else {
                64.0
            };
            // T1968 scopes mount: reserve for the toggle row painted
            // below the pane plus, when an enabled scope will
            // actually paint (a retained frame exists to feed it),
            // each enabled scope's label (~20pt incl. spacing) and
            // graph height — so enabling scopes shrinks the picture
            // instead of pushing the waveform strip / status line
            // out of the panel. All-off reserves only the toggle row;
            // the scopes themselves paint (and allocate) nothing.
            let mut scopes_reserve = 28.0;
            if self.preview.frame_rgba().is_some() {
                if self.scopes_state.show_histogram {
                    scopes_reserve += 20.0 + crate::color::HISTOGRAM_HEIGHT;
                }
                if self.scopes_state.show_waveform {
                    scopes_reserve += 20.0 + crate::preview::SCOPES_WAVEFORM_HEIGHT;
                }
                if self.scopes_state.show_vectorscope {
                    scopes_reserve += 20.0 + crate::color::VECTORSCOPE_HEIGHT;
                }
            }
            // T1978: one row for the LUT status label painted below
            // the pane when the picker is active (same anti-push-out
            // rationale as the scopes reserve above).
            if self.lut_picker.is_active() {
                scopes_reserve += 20.0;
            }
            let preview_h = (avail.y - reserve - scopes_reserve).max(60.0);
            // Rect the pane's `vertical` inherits (its first widget is the
            // picture), captured before `preview.ui` runs: PreviewPane has
            // no picture-rect accessor (`ui` returns `()`), so the overlay
            // below reconstructs the fitted rect from this + its pub
            // `texture()`/`texture_size()`/`fit_size` (see call site).
            let mut preview_pane_rect = area;
            let _ = ui.allocate_ui(egui::vec2(avail.x, preview_h), |ui| {
                preview_pane_rect = ui.available_rect_before_wrap();
                self.preview.ui(ui);
            });

            // LUT preview guarded apply (T2051, upgrading the T1978
            // skip-apply; mount of T1744/T1971):
            // `PreviewPane::set_program_frame_rgba` (T1974) retains the
            // supplied pixels via `retain_frame_rgba`, overwriting the
            // retained source frame `PreviewPane::frame_rgba` returns,
            // so feeding it `preview::preview_frame_with_lut(...)`
            // grades the retained buffer in place. The T2016/T2046
            // fingerprints guard the double-apply the T1978 skip
            // avoided: fingerprint the retained frame first, and only
            // apply when it matches neither the last applied source
            // nor the pixels that apply produced (`lut_should_apply`),
            // recording both fingerprints plus a picker-parameter
            // snapshot on success. `params_changed` limitation: a
            // path/intensity change against already-applied pixels
            // does not re-grade in place — the status label reports
            // instead, until a new source frame is applied under a
            // snapshot that matches the picker again.
            if self.lut_picker.is_active() {
                if let Some(fp) = crate::preview::retained_frame_fingerprint(&self.preview) {
                    let params = (
                        self.lut_picker
                            .selected_path
                            .as_ref()
                            .map_or_else(String::new, |path| path.display().to_string()),
                        // Sanitized intensity is `f32`; its bits widen
                        // to the snapshot's `u64`.
                        u64::from(self.lut_picker.sanitized_intensity().to_bits()),
                    );
                    let params_changed = self
                        .lut_applied_params
                        .as_ref()
                        .map_or(false, |applied| *applied != params)
                        && self.lut_applied_source_fp.is_some();
                    if lut_should_apply(
                        fp,
                        self.lut_applied_source_fp,
                        self.lut_applied_graded_fp,
                        params_changed,
                    ) {
                        if let Some(graded) = crate::preview::preview_frame_with_lut(
                            &self.preview,
                            &self.lut_picker,
                        ) {
                            // Dims from the retained frame, captured in
                            // a scoped borrow that ends before the
                            // mutable install below: `graded` is an
                            // owned clone, so no borrow of `preview`
                            // is live across `set_program_frame_rgba`.
                            let dims = match self.preview.frame_rgba() {
                                Some((_, width, height)) => Some((width, height)),
                                None => None,
                            };
                            if let Some((width, height)) = dims {
                                let graded_fp =
                                    crate::preview::frame_fingerprint(&graded, width, height);
                                if self
                                    .preview
                                    .set_program_frame_rgba(ctx, &graded, width, height)
                                {
                                    self.lut_applied_source_fp = Some(fp);
                                    self.lut_applied_graded_fp = Some(graded_fp);
                                    self.lut_applied_params = Some(params);
                                }
                            }
                        }
                    } else {
                        // Already graded in place, or params changed on
                        // already-graded pixels: report only, never
                        // grade the graded pixels again.
                        ui.label("LUT active");
                    }
                }
            }

            // Colour scopes (T1968 mount of T1738): a small toggle
            // row above the scopes paint — checkbox labels are the
            // exact strings `preview::paint_scopes` labels its
            // scopes with — then, when any scope is enabled and the
            // pane retains a frame, the scopes themselves. The
            // retained frame is borrowed immutably from the pane
            // while `ui` and `self.scopes_state` are borrowed
            // separately (disjoint fields, sequential): no conflict.
            ui.horizontal(|ui| {
                ui.checkbox(&mut self.scopes_state.show_histogram, "Histogram");
                ui.checkbox(&mut self.scopes_state.show_waveform, "Waveform");
                ui.checkbox(&mut self.scopes_state.show_vectorscope, "Vectorscope");
            });
            if self.scopes_state.show_histogram
                || self.scopes_state.show_waveform
                || self.scopes_state.show_vectorscope
            {
                if let Some((rgba, width, height)) = self.preview.frame_rgba() {
                    crate::preview::paint_scopes(ui, rgba, width, height, &self.scopes_state);
                }
            }

            // T2291: the waveform strip's progress is timeline-timed, so
            // it paints in Program only (its reserve above is unchanged).
            if self.preview_tab == PreviewTab::Program && !self.waveform_peaks.is_empty() {
                let progress = if self.transport.duration_sec > 0.0 {
                    (self.transport.playhead_sec / self.transport.duration_sec) as f32
                } else {
                    0.0
                };
                waveform::render_waveform(ui, &self.waveform_peaks, progress, 32.0);
            }
            if self.preview_tab == PreviewTab::Source {
                // T2291: in Source the pane transport owns the times the
                // status line reports (the canonical label would show
                // the paused timeline transport instead).
                ui.label(format!(
                    "Source | {:.2}s / {:.2}s",
                    self.preview.transport.playhead_sec, self.preview.transport.duration_sec,
                ));
            } else {
                // T2306 mount of `transport::render_loop_status_row`
                // (T1213, previously defined but never called): the
                // canonical loop toggle + range/progress/clear row,
                // on the same horizontal row as this Program status
                // label, so it adds width rather than a new row (the
                // `preview_h` reserve above is computed before this
                // point, so a separate row could push content out of
                // the panel). Program-only like the label itself: in
                // Source the pane transport is pane-owned and the
                // canonical transport is paused (see above).
                ui.horizontal(|ui| {
                    ui.label(format!(
                        "{} | {:.2}s / {:.2}s | rate {:.1}x{}",
                        if self.transport.playing {
                            "Playing"
                        } else {
                            "Paused"
                        },
                        self.transport.playhead_sec,
                        self.transport.duration_sec,
                        self.transport.rate,
                        if self.transport.loop_enabled {
                            " | loop"
                        } else {
                            ""
                        },
                    ));
                    transport::render_loop_status_row(ui, &mut self.transport);
                });
            }

            // Text overlay over the fitted picture rect (T3/T6): mirror
            // `PreviewPane::ui` (preview.rs) — its picture area is the
            // pane rect minus the 42px transport allowance (min 48px),
            // and the texture is centred in it at
            // `fit_size(texture_size, area.size())`. PreviewPane exposes
            // no `last_picture_rect()`/`ui` return, so reconstruct that
            // fitted rect app-side from the captured pane rect plus its
            // pub `texture()`/`texture_size()` and `preview::fit_size`.
            // No fitted texture (none loaded, or degenerate fit) falls
            // back to the picture-area rect via `preview_overlay_for`.
            let picture_area = egui::Rect::from_min_size(
                preview_pane_rect.min,
                egui::vec2(
                    preview_pane_rect.width(),
                    (preview_pane_rect.height() - 42.0).max(48.0),
                ),
            );
            let picture_rect = if self.preview.texture().is_some() {
                let fitted =
                    crate::preview::fit_size(self.preview.texture_size(), picture_area.size());
                if fitted.x > 0.0 && fitted.y > 0.0 {
                    Some(egui::Rect::from_center_size(picture_area.center(), fitted))
                } else {
                    None
                }
            } else {
                None
            };
            // T2291: text/shape overlays are timed against the canonical
            // playhead, so they paint in Program only — in Source they
            // would time against the wrong transport.
            if self.preview_tab == PreviewTab::Program
                && picture_area.width() > 0.0
                && picture_area.height() > 0.0
                && !self.text_clips.is_empty()
            {
                text_clip::preview_overlay_for(
                    ui.painter(),
                    picture_area,
                    picture_rect,
                    &self.text_clips,
                    self.transport.playhead_sec,
                );
            }

            // Shapes overlay (T723): same fitted rect as the text
            // overlay, painted after it.
            if self.preview_tab == PreviewTab::Program
                && picture_area.width() > 0.0
                && picture_area.height() > 0.0
                && !self.shape_overlay_clips.is_empty()
            {
                crate::shapes::render_shape_overlay(
                    ui.painter(),
                    picture_rect.unwrap_or(picture_area),
                    &self.shape_overlay_clips,
                    self.transport.playhead_sec,
                );
            }

            // T2291 guides (paint-only): rule-of-thirds + centre cross
            // over the fitted picture, in either tab (both show the same
            // pane texture). Uses the same reconstructed fitted rect as
            // the overlays above; falls back to nothing when no texture
            // has been fitted yet.
            if self.preview_guides {
                if let Some(rect) = picture_rect {
                    if rect.width() > 0.0 && rect.height() > 0.0 {
                        let painter = ui.painter();
                        let stroke = egui::Stroke::new(1.0, egui::Color32::from_gray(170));
                        for fraction in [1.0f32 / 3.0, 2.0 / 3.0] {
                            painter.line_segment(
                                [
                                    egui::Pos2::new(
                                        rect.left() + rect.width() * fraction,
                                        rect.top(),
                                    ),
                                    egui::Pos2::new(
                                        rect.left() + rect.width() * fraction,
                                        rect.bottom(),
                                    ),
                                ],
                                stroke,
                            );
                            painter.line_segment(
                                [
                                    egui::Pos2::new(
                                        rect.left(),
                                        rect.top() + rect.height() * fraction,
                                    ),
                                    egui::Pos2::new(
                                        rect.right(),
                                        rect.top() + rect.height() * fraction,
                                    ),
                                ],
                                stroke,
                            );
                        }
                        painter.line_segment(
                            [
                                egui::Pos2::new(rect.center().x, rect.top()),
                                egui::Pos2::new(rect.center().x, rect.bottom()),
                            ],
                            stroke,
                        );
                        painter.line_segment(
                            [
                                egui::Pos2::new(rect.left(), rect.center().y),
                                egui::Pos2::new(rect.right(), rect.center().y),
                            ],
                            stroke,
                        );
                    }
                }
            }
        });

        // T2291: the pane-to-canonical reconcile is Program-only; in
        // Source the pane transport stays pane-owned (its bar already
        // acted on `preview.transport` inside `preview.ui()`).
        if self.preview_tab == PreviewTab::Program && self.preview.transport.playing {
            self.transport.play();
        } else if self.preview_tab == PreviewTab::Program
            && (self.preview.transport.playhead_sec - mirrored_playhead).abs() > 1e-9
        {
            self.transport
                .seek_clamped(self.preview.transport.playhead_sec);
            self.transport.pause();
        }
    }
}

impl eframe::App for NativeEditorApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // T2276: re-assert the timeline focus lock first in the
        // pass (editor screen only — the canvas registry is stale
        // on Welcome), so the stored filter is read by the next
        // pass's `Focus::begin_pass`. See
        // `apply_timeline_focus_lock` for the vendored timing and
        // its one-pass warm-up leak.
        if self.screen.is_editor() {
            self.apply_timeline_focus_lock(ctx);
        }
        // T2223: apply the EFFECTIVE dark flag so `theme_auto`
        // tracks the OS via the startup-cached `system_dark_cached`
        // (was manual `theme_dark` only — Auto was a dead control).
        // Guard semantics unchanged: `last_theme_applied` tracks the
        // last APPLIED dark bool, now the effective one. The cached
        // system value is probed once at startup, so an OS theme
        // change mid-session is not tracked (documented limitation).
        let dark = Self::applied_theme_dark(&self.settings, self.system_dark_cached);
        if self.last_theme_applied != Some(dark) {
            settings::apply_theme(ctx, dark);
            self.last_theme_applied = Some(dark);
        }
        // T1651: async font arrival registers here (before the
        // screen match below) so the welcome screen gets the CJK
        // fallback too; a no-op once `font_rx` is consumed.
        self.poll_font(ctx);
        self.poll_waveform(ctx);
        // T1293: transcription results poll here (not inside
        // `transcript_window`) so they land while that window is
        // closed; the worker itself starts after the panel render.
        self.poll_transcribe(ctx);
        // T2043: thumbnail drain+spawn polls here too, so pool
        // thumbnails land regardless of which panels are open.
        self.poll_thumbnails(ctx);
        // T1263: collab/share polls live here (not inside their window
        // fns) so updates land while those windows are closed.
        self.poll_collab(ctx);
        self.poll_share_upload(ctx);
        // T1250 §5/§7: coalesced autosave snapshot flush + settings
        // live-toggle (one `Option<bool>` compare per frame;
        // `set_enabled` runs only on delta).
        if self.autosave_snapshot_pending && self.autosave_snapshot_due() {
            self.refresh_autosave_snapshot();
        }
        let autosave_enabled = self.settings.autosave;
        if self.autosave_enabled_applied != Some(autosave_enabled) {
            if let Some(h) = &self.autosave_worker {
                h.set_enabled(autosave_enabled);
            }
            self.autosave_enabled_applied = Some(autosave_enabled);
        }
        self.handle_dropped_files(ctx);
        self.update_mcp();
        // T619: intercept an OS close request before anything else draws,
        // so a dirty project is vetoed (`CancelClose`) this very frame.
        self.handle_close_request(ctx);
        // T750: app-level file/edit chords, before the screen match so
        // they work wherever the (shared) menu bar does; the focus
        // guard inside keeps text-field keyboard input untouched.
        self.handle_app_shortcuts(ctx);
        // T793/T1240: plain `?` opens shortcuts help (focus-gated).
        self.poll_help_open_key(ctx);

        match self.screen {
            welcome::AppScreen::Welcome => {
                self.menu_bar(ctx);
                self.settings_window(ctx);
                self.help_windows(ctx);
                // Onboarding wizard (T1120 §3.2 recommended branch):
                // while the frozen gate is on and the flow is not
                // complete, the wizard owns the frame's single
                // `CentralPanel` instead of `show_welcome_panel`.
                // `with_preview_source` forces the Editor screen, so
                // a frozen `true` stays inert there.
                // T1250 §8.1: gated recovery check before the branch
                // (scan-settled + selected-path identity only).
                self.poll_welcome_recovery();
                if self.show_onboarding && !self.settings.onboarding_state.is_complete() {
                    self.show_onboarding_panel(ctx);
                } else {
                    // T2189: same single CentralPanel (and same no-op
                    // thumbnail loader) as `welcome::show_welcome_panel`,
                    // composed app-side so the new-project form can
                    // mount in the welcome flow (see
                    // `show_welcome_with_new_project_form`).
                    let action = self.show_welcome_with_new_project_form(ctx);
                    // T1250 §8.2: a Recover click returns
                    // `WelcomeAction::None`, so drain-first is exclusive.
                    if let Some(autosave_path) = self.welcome.take_recovery_accept() {
                        if !self.open_project_path(autosave_path.clone()) {
                            self.screen = welcome::AppScreen::Welcome;
                            self.welcome.refresh();
                            self.welcome_recovery_checked_for = None;
                        } else {
                            self.normalize_recovered_project(&autosave_path);
                            self.status_line = format!(
                                "Recovered autosave {}",
                                autosave_path.display()
                            );
                        }
                    } else {
                        self.handle_welcome_action(action);
                    }
                }
                // T2269: toasts on Welcome, mirroring `editor_ui`
                // (exact same call): an open failure from
                // Browse/Open pushes an Error toast via
                // `set_status_error`, which previously expired
                // unseen here — this screen had no status
                // rendering. Placed after the welcome render +
                // action handling above so a toast pushed by
                // this frame's open attempt shows this frame;
                // `render_toasts` prunes expired entries and
                // no-ops while empty. Covers the onboarding
                // sub-branch above too.
                crate::crash::render_toasts(ctx, &mut self.toasts, now_unix_secs());
            }
            welcome::AppScreen::Editor => {
                self.menu_bar(ctx);
                self.settings_window(ctx);
                self.help_windows(ctx);
                self.editor_ui(ctx);
            }
        }

        // T709: export window + per-frame job polling on both screens
        // (the File menu is shown on both; polling also runs while
        // the dialog window is closed).
        self.export_window(ctx);

        // T619: reflect `dirty` edits made this frame in the window title,
        // then show the unsaved-changes dialog if a close is pending.
        self.sync_window_title(ctx);
        self.close_confirm_dialog(ctx);

        // T2200: coach-mark tour mounted last in the frame (after
        // the screen dispatch, the export window and the
        // close-confirm dialog) so its foreground Area registers
        // topmost; it self-gates to the editor screen.
        self.coach_overlay_ui(ctx);
    }
}

/// One launch attempt in [`run_native_with_fallback`]'s chain.
enum LaunchAttempt {
    /// wgpu renderer (see [`LaunchAttempt::options`] for the backend set).
    Wgpu,
    /// glow renderer (already compiled via eframe's default features).
    Glow,
}

impl LaunchAttempt {
    /// Full window/renderer options for this attempt (built fresh per
    /// attempt, like the app creator closure in [`launch_native`]).
    ///
    /// Window size/maximized come from the persisted settings via the
    /// T1513 helpers (`initial_window_size` / `initial_window_maximized`).
    /// Plumbing note: `options()` takes no `&Settings` (the public
    /// launch chain's signatures live in `main.rs`), so it loads the
    /// same settings file [`NativeEditorApp::new`] loads — one extra
    /// read per attempt, no signature change.
    fn options(self) -> eframe::NativeOptions {
        let renderer = match self {
            Self::Wgpu => eframe::Renderer::Wgpu,
            Self::Glow => eframe::Renderer::Glow,
        };
        let loaded = settings::Settings::load();
        let (initial_w, initial_h) = settings::initial_window_size(&loaded);
        let initial_maximized = settings::initial_window_maximized(&loaded);
        let mut options = eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default()
                .with_inner_size([initial_w as f32, initial_h as f32])
                .with_maximized(initial_maximized),
            renderer,
            ..Default::default()
        };
        if matches!(self, Self::Wgpu) {
            // egui-wgpu 0.29.1 has no adapter selector and hardcodes
            // `force_fallback_adapter: false`, but wgpu-core's
            // HighPerformance selection order ends
            // `...or(other).or(virt).or(cpu)`, so a lone software adapter
            // (DX12 WARP, classified `Cpu`) is still picked when enumerated.
            // Keep DX12+GL in the backend set explicitly (the default is
            // already PRIMARY|GL, and PRIMARY contains DX12) so a narrowed
            // `WGPU_BACKEND` env value cannot drop them, and pin the power
            // preference whose selection order includes the cpu bucket last
            // (`None`'s order does not). The DX12 backend itself is compiled
            // in via the direct `wgpu` dependency's `dx12` feature in
            // Cargo.toml: eframe/egui-wgpu depend on wgpu with default
            // features off, which otherwise leaves DX12 (and WARP) out.
            options.wgpu_options.supported_backends = options.wgpu_options.supported_backends
                | eframe::wgpu::Backends::DX12
                | eframe::wgpu::Backends::GL;
            options.wgpu_options.power_preference =
                eframe::wgpu::PowerPreference::HighPerformance;
        }
        options
    }

    /// Android variant of [`LaunchAttempt::options`] (PR-A, T1492
    /// contract): identical options plus the `event_loop_builder`
    /// hook associating this attempt's `AndroidApp` clone with
    /// winit's event loop builder. The hook must be installed
    /// before `eframe::run_native` builds the loop or winit panics
    /// (winit `platform/android.rs`, T1460-verified). Desktop builds
    /// never compile this fn.
    #[cfg(target_os = "android")]
    fn options_android(
        self,
        android_app: winit::platform::android::activity::AndroidApp,
    ) -> eframe::NativeOptions {
        use winit::platform::android::EventLoopBuilderExtAndroid as _;
        let mut options = self.options();
        options.event_loop_builder = Some(Box::new(move |builder| {
            builder.with_android_app(android_app);
        }));
        options
    }
}

/// Run the editor for one [`LaunchAttempt`] (single attempt).
///
/// Each call builds a fresh `AppCreator` closure: eframe's creator is
/// a boxed `FnOnce` consumed by `run_native`, so a retry cannot reuse
/// it. [`NativeEditorApp::new`] takes only `&CreationContext` (used
/// to register the system CJK font fallback on `cc.egui_ctx`), so the
/// closure is reconstructed for every attempt, cloning
/// `project_path` into it (T1234 integrator note: a validated CLI
/// project is opened right after construction; `false` leaves the
/// welcome screen up with an "Open failed" status).
fn launch_native(
    attempt: LaunchAttempt,
    project_path: Option<PathBuf>,
) -> eframe::Result<()> {
    eframe::run_native(
        "OpenEditor Native",
        attempt.options(),
        Box::new(move |cc| {
            let mut app = NativeEditorApp::new(cc);
            if let Some(path) = project_path.clone() {
                app.open_project_path(path);
            }
            eprintln!("openeditor-native: app created, entering event loop");
            Ok(Box::new(app))
        }),
    )
}

/// Run the editor, trying the wgpu renderer first and falling back to
/// the glow renderer if wgpu launch fails.
///
/// Why the fallback exists: when both backends are compiled, eframe's
/// default renderer is wgpu, and wgpu adapter initialization can fail
/// (e.g. `NoSuitableAdapterFound`) inside window creation — before the
/// app creator ever runs — on GPU-less/headless runners (CI) or with
/// broken DX12/Vulkan drivers. The glow backend is already compiled in
/// via eframe's default features (this crate adds the `wgpu` feature
/// without disabling defaults), so retrying with glow needs no Cargo
/// change. Stage lines go to stderr so headless logs show how far
/// launch got. If both attempts fail, the glow attempt's error is
/// returned (printed by `main`'s `Termination` impl as today).
///
/// The wgpu attempt requests PRIMARY|GL backends (incl. DX12) with
/// `HighPerformance` (see [`LaunchAttempt::options`]): on GPU-less
/// Windows the DX12 WARP software adapter then enumerates (as `Cpu`)
/// and is accepted as the last resort. egui-wgpu 0.29.1 offers no
/// adapter-selector / `force_fallback_adapter` knob to force that, and
/// its GL backend (always compiled on Windows, via WGL/opengl32) needs
/// desktop GL 3.3+, which basic-display runners do not provide — hence
/// DX12-by-feature (Cargo.toml) rather than a GL retry. If both
/// attempts still fail, the log line names the remaining route
/// (software Mesa/llvmpipe in CI).
pub fn run_native_with_fallback(
    project_path: Option<PathBuf>,
) -> eframe::Result<()> {
    eprintln!(
        "openeditor-native: starting eframe (wgpu renderer; PRIMARY|GL incl. dx12/WARP software adapter as last resort)"
    );
    match launch_native(LaunchAttempt::Wgpu, project_path.clone()) {
        Ok(()) => Ok(()),
        Err(e) => {
            eprintln!(
                "openeditor-native: wgpu renderer failed ({e:?}); retrying with glow renderer"
            );
            eprintln!("openeditor-native: starting eframe (glow renderer)");
            let result = launch_native(LaunchAttempt::Glow, project_path);
            if let Err(glow_err) = &result {
                eprintln!(
                    "openeditor-native: glow renderer failed ({glow_err:?}); no usable graphics backend on this machine (dx12/WARP was attempted above) — a GPU-less runner needs a software stack such as Mesa/llvmpipe provided by CI"
                );
            }
            result
        }
    }
}

/// Run the editor with default window options. Used by the thin
/// `main.rs` (which only adapts the optional preview-spike CLI args).
///
/// Retained entry point; delegates to [`run_native_with_fallback`] so
/// existing callers get the same wgpu-then-glow launch.
pub fn run_native() -> eframe::Result<()> {
    run_native_with_fallback(None)
}

/// Android-only single launch attempt (PR-A): like [`launch_native`]
/// but the options carry this attempt's `AndroidApp` clone in the
/// `event_loop_builder` hook (see [`LaunchAttempt::options_android`]).
/// No CLI project path exists on Android.
#[cfg(target_os = "android")]
fn launch_native_android(
    attempt: LaunchAttempt,
    android_app: winit::platform::android::activity::AndroidApp,
) -> eframe::Result<()> {
    eframe::run_native(
        "OpenEditor Native",
        attempt.options_android(android_app),
        Box::new(move |cc| {
            let app = NativeEditorApp::new(cc);
            eprintln!("openeditor-native: app created, entering event loop");
            Ok(Box::new(app))
        }),
    )
}

/// Android entry (PR-A): called from `android_main` (lib.rs /
/// main.rs) with the activity's `AndroidApp`. Mirrors
/// [`run_native_with_fallback`]'s wgpu→glow chain, threading a
/// FRESH `AndroidApp` clone into each attempt's event-loop hook
/// (the hook is `FnOnce`). Caveat (ANDROID-P0-PLAN-V2 §2.2b):
/// eframe caches the event loop thread-locally across `run_native`
/// calls, so a glow retry may reuse a loop whose hook already
/// fired — a first-CI logcat watch item, not a compile concern.
/// Desktop entry remains [`run_native_with_fallback`] /
/// [`run_native_with_app`] only.
#[cfg(target_os = "android")]
pub fn run_native_android(
    android_app: winit::platform::android::activity::AndroidApp,
) -> eframe::Result<()> {
    eprintln!(
        "openeditor-native: starting eframe (wgpu renderer; PRIMARY|GL incl. dx12/WARP software adapter as last resort)"
    );
    match launch_native_android(LaunchAttempt::Wgpu, android_app.clone()) {
        Ok(()) => Ok(()),
        Err(e) => {
            eprintln!(
                "openeditor-native: wgpu renderer failed ({e:?}); retrying with glow renderer"
            );
            eprintln!("openeditor-native: starting eframe (glow renderer)");
            let result = launch_native_android(LaunchAttempt::Glow, android_app);
            if let Err(glow_err) = &result {
                eprintln!(
                    "openeditor-native: glow renderer failed ({glow_err:?}); no usable graphics backend on this machine (dx12/WARP was attempted above) — a GPU-less runner needs a software stack such as Mesa/llvmpipe provided by CI"
                );
            }
            result
        }
    }
}

/// Run an already-constructed app (preview-spike CLI path in `main.rs`).
pub fn run_native_with_app(app: NativeEditorApp) -> eframe::Result<()> {
    // T1513: initial size/maximized from the app's already-loaded
    // settings (read before `app` moves into the creator closure).
    let (initial_w, initial_h) = settings::initial_window_size(&app.settings);
    let initial_maximized = settings::initial_window_maximized(&app.settings);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([initial_w as f32, initial_h as f32])
            .with_maximized(initial_maximized),
        ..Default::default()
    };
    eframe::run_native(
        "OpenEditor Native",
        options,
        Box::new(move |_cc| Ok(Box::new(app))),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeline_focus_lock_ids_and_filter_table() {
        // T2276 pure decision table for audit P0 #3: which focused
        // ids get the horizontal-arrow lock, and what that filter
        // matches. Ids mirror the timeline widget's constructions
        // (`Id::new` is a fixed-seed hash in egui 0.29.1); the clip
        // indices are `usize`, exactly as the widget's enumeration
        // produces them.
        let canvas = egui::Id::new("t2276.canvas.fixture");
        let ruler = egui::Id::new("timeline.ruler");
        let clip0 = egui::Id::new(("timeline.clip", 0usize));
        let clip2 = egui::Id::new(("timeline.clip", 2usize));
        let clip3 = egui::Id::new(("timeline.clip", 3usize));
        let other = egui::Id::new("t2276.other.fixture");
        for (focused, expected) in [
            (canvas, true),
            (ruler, true),
            (clip0, true),
            (clip2, true),
            (clip3, false),
            (other, false),
        ] {
            assert_eq!(
                is_timeline_focus_lock_id(focused, Some(canvas), 3),
                expected,
                "focused={focused:?} with 3 clips"
            );
        }
        // No canvas registered yet (opening frames): ruler/clips
        // still lock; the would-be canvas id does not.
        assert!(is_timeline_focus_lock_id(ruler, None, 3));
        assert!(is_timeline_focus_lock_id(clip0, None, 3));
        assert!(!is_timeline_focus_lock_id(canvas, None, 3));
        // Empty timeline: no clip id matches, canvas/ruler still do.
        assert!(!is_timeline_focus_lock_id(clip0, Some(canvas), 0));
        assert!(is_timeline_focus_lock_id(canvas, Some(canvas), 0));

        // Filter choice: locked = horizontal arrows only; Tab,
        // Escape and vertical arrows keep the defaults so the user
        // can still Tab away / Esc-surrender / navigate vertically.
        let locked = timeline_focus_lock_filter(true);
        assert!(locked.horizontal_arrows, "Left/Right must lock");
        assert!(!locked.vertical_arrows, "Up/Down stay navigation");
        assert!(!locked.tab, "Tab stays navigation");
        assert!(!locked.escape, "Escape still surrenders focus");
        let unlocked = timeline_focus_lock_filter(false);
        assert!(
            !unlocked.horizontal_arrows
                && !unlocked.vertical_arrows
                && !unlocked.tab
                && !unlocked.escape,
            "unlocked must be the all-default filter"
        );

        // `EventFilter::matches` (egui 0.29.1 `data/input.rs:
        // 1228-1240`) keys on the `Key` alone — pin that the locked
        // filter also matches Alt+arrows (the timeline nudge
        // chord), which is what keeps Alt+arrows from navigating.
        let key_event = |key: egui::Key, alt: bool| {
            egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: if alt {
                    egui::Modifiers::ALT
                } else {
                    egui::Modifiers::NONE
                },
            }
        };
        assert!(locked.matches(&key_event(egui::Key::ArrowLeft, false)));
        assert!(locked.matches(&key_event(egui::Key::ArrowRight, true)));
        assert!(!locked.matches(&key_event(egui::Key::ArrowUp, false)));
        assert!(!locked.matches(&key_event(egui::Key::ArrowDown, true)));
        assert!(!locked.matches(&key_event(egui::Key::Tab, false)));
        assert!(!locked.matches(&key_event(egui::Key::Escape, false)));
    }

    #[test]
    fn minimal_project_file_has_spec_dims_version_and_two_tracks() {
        let state = welcome::DefaultProjectState::new(welcome::NewProjectSpec::vertical());
        let file = minimal_project_file(&state);
        assert_eq!(file.version, model::SCHEMA_VERSION);
        assert_eq!(file.project.settings.width, 1080);
        assert_eq!(file.project.settings.height, 1920);
        assert_eq!(file.project.settings.frame_rate, 30.0);
        assert_eq!(file.project.timeline.tracks.len(), 2);
        assert_eq!(file.project.timeline.tracks[0].track_type, model::TrackType::Video);
        assert_eq!(file.project.timeline.tracks[1].track_type, model::TrackType::Audio);
        assert!(file.project.timeline.tracks.iter().all(|t| t.clips.is_empty()));

        // Serialises and re-parses as a typed ProjectFile.
        let value = serde_json::to_value(&file).expect("serialize minimal project");
        let reparsed: model::ProjectFile =
            serde_json::from_value(value).expect("re-parse minimal project");
        assert_eq!(reparsed, file);
    }

    #[test]
    fn blank_new_project_spec_defaults_to_untitled_horizontal() {
        // T2189: the blank-app draft is `NewProjectSpec::default()`,
        // documented in welcome.rs as `horizontal()` — 1920x1080 at
        // 30 fps named "Untitled", not `vertical()`.
        let app = NativeEditorApp::blank(settings::Settings::default());
        assert_eq!(app.new_project_spec, welcome::NewProjectSpec::default());
        assert_eq!(app.new_project_spec, welcome::NewProjectSpec::horizontal());
        assert_eq!(app.new_project_spec.name, "Untitled");
        assert_eq!(app.new_project_spec.width, 1920);
        assert_eq!(app.new_project_spec.height, 1080);
        assert_eq!(app.new_project_spec.fps, 30.0);
    }

    #[test]
    fn applied_theme_dark_auto_tracks_cached_system_and_manual_overrides() {
        // T2223: `update()` applies `applied_theme_dark(&settings,
        // system_dark_cached)` (was manual `theme_dark` only, so
        // `theme_auto` was dead). Full effective-dark table through
        // the pure helper, locked against `settings::effective_dark`.
        for (theme_auto, theme_dark, system_dark, expected) in [
            (true, true, true, true),
            (true, true, false, false),
            (true, false, true, true),
            (true, false, false, false),
            (false, true, true, true),
            (false, true, false, true),
            (false, false, true, false),
            (false, false, false, false),
        ] {
            let mut settings = settings::Settings::default();
            settings.theme_auto = theme_auto;
            settings.theme_dark = theme_dark;
            assert_eq!(
                NativeEditorApp::applied_theme_dark(&settings, system_dark),
                expected,
                "theme_auto={theme_auto} theme_dark={theme_dark} system_dark={system_dark}"
            );
            assert_eq!(
                NativeEditorApp::applied_theme_dark(&settings, system_dark),
                settings::effective_dark(&settings, system_dark),
                "helper must delegate to effective_dark"
            );
        }
        // Blank-app seam: `blank()` seeds `system_dark_cached=false`
        // without probing (tests don't assert theme); toggling the
        // pub field manually drives the applied value under Auto.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        assert!(!app.system_dark_cached, "blank seeds false, no probe");
        app.settings.theme_auto = true;
        app.settings.theme_dark = false;
        app.system_dark_cached = true;
        assert!(NativeEditorApp::applied_theme_dark(
            &app.settings,
            app.system_dark_cached
        ));
        app.system_dark_cached = false;
        assert!(!NativeEditorApp::applied_theme_dark(
            &app.settings,
            app.system_dark_cached
        ));
        // Manual override on the blank app: cached system ignored.
        app.settings.theme_auto = false;
        app.settings.theme_dark = true;
        app.system_dark_cached = false;
        assert!(NativeEditorApp::applied_theme_dark(
            &app.settings,
            app.system_dark_cached
        ));
    }

    #[test]
    fn minimal_project_file_uses_spec_name() {
        // T2189: the created project carries `spec.name`, no longer
        // a hardcoded "Untitled" (constructor defaults still provide
        // "Untitled" for unnamed specs, covered above).
        let state = welcome::DefaultProjectState::new(
            welcome::NewProjectSpec::vertical().with_name("Named Project"),
        );
        let file = minimal_project_file(&state);
        assert_eq!(file.project.name, "Named Project");
    }

    #[test]
    fn apply_preset_to_new_project_spec_preserves_typed_name() {
        // T2189 table: preset dimensions + fps win, typed name kept.
        let cases: [(welcome::NewProjectSpec, welcome::NewProjectSpec, &str, u32, u32, f64); 3] = [
            (
                welcome::NewProjectSpec::horizontal()
                    .with_name("My Film")
                    .with_fps(24.0),
                welcome::NewProjectSpec::vertical(),
                "My Film",
                1080,
                1920,
                30.0,
            ),
            (
                welcome::NewProjectSpec::default().with_name("   ").with_fps(24.0),
                welcome::NewProjectSpec::horizontal().with_fps(29.97),
                "   ",
                1920,
                1080,
                29.97,
            ),
            (
                welcome::NewProjectSpec::default(),
                welcome::NewProjectSpec::square(),
                "Untitled",
                1080,
                1080,
                30.0,
            ),
        ];
        for (current, preset, expected_name, expected_width, expected_height, expected_fps) in
            cases
        {
            let merged = apply_preset_to_new_project_spec(&current, &preset);
            assert_eq!(merged.name, expected_name);
            assert_eq!(merged.width, expected_width);
            assert_eq!(merged.height, expected_height);
            assert_eq!(merged.fps, expected_fps);
        }
        // A blank typed name is kept verbatim by the merge; only the
        // creation-boundary sanitize turns it into "Untitled".
        let blank_merged = apply_preset_to_new_project_spec(
            &welcome::NewProjectSpec::default().with_name("   "),
            &welcome::NewProjectSpec::vertical(),
        );
        assert_eq!(blank_merged.name, "   ");
        assert_eq!(
            welcome::sanitize_spec(blank_merged).name,
            welcome::NewProjectSpec::DEFAULT_NAME
        );
    }

    #[test]
    fn handle_welcome_action_preset_click_preserves_typed_name() {
        // T2189: simulate a preset-card click after typing in the
        // form. The card (rendered inside welcome.rs) emits
        // `NewProject(vertical())`; the app handler must create a
        // vertical project carrying the typed name, with the
        // preset's 30 fps overriding the form's custom 24 fps.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        app.new_project_spec.name = "Typed Name".to_string();
        app.new_project_spec.fps = 24.0;
        app.handle_welcome_action(welcome::WelcomeAction::NewProject(
            welcome::NewProjectSpec::vertical(),
        ));

        assert!(app.screen.is_editor());
        let file = app.project_file.as_ref().expect("created project file");
        assert_eq!(file.project.name, "Typed Name");
        assert_eq!(file.project.settings.width, 1080);
        assert_eq!(file.project.settings.height, 1920);
        assert_eq!(file.project.settings.frame_rate, 30.0);
        let state = app.welcome_default.as_ref().expect("welcome default state");
        assert_eq!(state.spec.name, "Typed Name");
        assert_eq!(app.new_project_spec.name, "Typed Name");
    }

    #[test]
    fn handle_welcome_action_form_confirm_uses_sanitized_form_spec() {
        // T2189: simulate the form's Create button, which confirms
        // with `NewProject(sanitize_spec(form_spec))`: custom
        // dimensions/fps survive (no preset overwrite) and the name
        // is trimmed only at this creation boundary.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        app.new_project_spec = welcome::NewProjectSpec::square()
            .with_name("  Custom Cut  ")
            .with_fps(59.94);
        let confirmed = welcome::sanitize_spec(app.new_project_spec.clone());
        app.handle_welcome_action(welcome::WelcomeAction::NewProject(confirmed));

        assert!(app.screen.is_editor());
        let file = app.project_file.as_ref().expect("created project file");
        assert_eq!(file.project.name, "Custom Cut");
        assert_eq!(file.project.settings.width, 1080);
        assert_eq!(file.project.settings.height, 1080);
        assert_eq!(file.project.settings.frame_rate, 59.94);
    }

    #[test]
    fn browse_project_target_maps_picker_result() {
        // T2217 (T2196 follow-up): the BrowseProject decision seam.
        // `handle_welcome_action` cannot be fed `BrowseProject` here —
        // it would invoke the blocking `rfd` picker
        // (`project_io::pick_open_project_with_dir`) and hang/fail
        // headless — so the pure mapping is pinned instead: a picked
        // path is handed to the opener verbatim, and a cancelled
        // dialog (`None`) maps to `Cancelled`, the stay-on-welcome
        // no-op (no project created, no screen change).
        let picked = PathBuf::from("/tmp/projects/my-film.oreel");
        assert_eq!(
            browse_project_target(Some(picked.clone())),
            BrowseOutcome::Picked(picked)
        );
        assert_eq!(browse_project_target(None), BrowseOutcome::Cancelled);
    }

    #[test]
    fn media_files_in_folder_scans_top_level_supported_only() {
        // T2303 (MIGRATION 1.9): the pure scan behind
        // `import_media_folder` — top-level supported media files
        // only (no recursion, no unsupported/extensionless files),
        // sorted by path; a missing directory scans empty.
        let dir = std::env::temp_dir().join(format!(
            "openreel-t2303-folder-scan-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(dir.join("nested")).expect("temp dir");
        for name in ["b.mp4", "a.wav", "notes.txt", "noext"] {
            std::fs::write(dir.join(name), b"x").expect("fixture file");
        }
        std::fs::write(dir.join("nested").join("inner.mp4"), b"x")
            .expect("nested fixture file");

        assert_eq!(
            media_files_in_folder(&dir),
            vec![dir.join("a.wav"), dir.join("b.mp4")]
        );
        assert!(
            media_files_in_folder(&dir.join("does-not-exist")).is_empty(),
            "missing directory scans empty, never panics"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn new_project_from_welcome_applies_template() {
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        let state =
            welcome::DefaultProjectState::for_template_id("builtin-slideshow").expect("template");
        assert_eq!(state.template_id.as_deref(), Some("builtin-slideshow"));
        app.welcome_default = Some(state);
        app.new_project_from_welcome();

        let file = app.project_file.expect("project file");
        // Slideshow template: 1920x1080, 30s, 5 media placeholder clips
        // (T724: 6 editable slots = 5 photos + 1 caption text slot).
        assert_eq!(
            (file.project.settings.width, file.project.settings.height),
            (1920, 1080)
        );
        assert_eq!(file.project.timeline.duration, 30.0);
        let video = &file.project.timeline.tracks[0];
        assert_eq!(video.track_type, model::TrackType::Video);
        assert_eq!(video.clips.len(), 5);
        assert!(
            video
                .clips
                .iter()
                .enumerate()
                .all(|(index, clip)| clip.start_time == 6.0 * index as f64
                    && clip.duration == 6.0)
        );
        assert!(file.project.timeline.tracks[1].clips.is_empty());
        assert_eq!(file.project.media_library.items.len(), 5);
        assert!(
            file.project
                .media_library
                .items
                .iter()
                .all(|item| item.is_placeholder == Some(true))
        );
        // T724: the sixth slot is a real caption text clip, not a
        // sixth media placeholder.
        let text_clips = file
            .project
            .text_clips
            .as_deref()
            .expect("caption text clip");
        assert_eq!(text_clips.len(), 1);
        assert_eq!(text_clips[0].text, "My Photo Album");
        assert_eq!((text_clips[0].start_time, text_clips[0].duration), (2.0, 26.0));
        assert_eq!(text_clips[0].track_id, video.id);
        // rebuild_from_project mirrors the placeholder clips and also
        // appends a timeline/clip_media mirror entry per text clip:
        // 5 track clips + 1 text mirror = 6 timeline clips.
        assert_eq!(app.timeline_clips.len(), 6);
        assert_eq!(app.clip_media.len(), 6);
        assert_eq!(app.text_clips.len(), 1);
        assert_eq!(app.text_clips[0].style.text, "My Photo Album");
        assert_eq!(
            (app.text_clips[0].start_time, app.text_clips[0].duration),
            (2.0, 26.0)
        );
    }

    #[test]
    fn new_project_from_welcome_unknown_template_falls_back_to_minimal() {
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        let mut state =
            welcome::DefaultProjectState::for_template_id("builtin-slideshow").expect("template");
        state.template_id = Some("builtin-nope-stale".to_string());
        app.welcome_default = Some(state);
        app.new_project_from_welcome();

        let file = app.project_file.expect("project file");
        assert_eq!(file.project.timeline.duration, 0.0);
        assert!(
            file.project
                .timeline
                .tracks
                .iter()
                .all(|track| track.clips.is_empty())
        );
        assert!(file.project.media_library.items.is_empty());
        assert!(app.timeline_clips.is_empty());
    }

    #[test]
    fn apply_timeline_move_sets_index_and_ignores_bad_ids() {
        let mut clips = vec![
            timeline::TimelineClip::new(0, 1.0, 4.0, "a", egui::Color32::RED),
            timeline::TimelineClip::new(0, 9.0, 2.0, "b", egui::Color32::GREEN),
        ];
        apply_timeline_move(&mut clips, "1", 3.5, 2);
        assert_eq!(clips[1].start_sec, 3.5);
        assert_eq!(clips[1].track, 2, "track assigns absolutely too");
        assert_eq!(clips[0].start_sec, 1.0);
        assert_eq!(clips[0].track, 0);
        apply_timeline_move(&mut clips, "nope", 7.0, 5);
        apply_timeline_move(&mut clips, "99", 7.0, 5);
        assert_eq!(clips[0].start_sec, 1.0);
        assert_eq!(clips[0].track, 0, "unparseable id is a no-op");
        assert_eq!(clips[1].start_sec, 3.5);
        assert_eq!(clips[1].track, 2, "out-of-range id is a no-op");
        apply_timeline_move(&mut clips, "0", -2.0, 3);
        assert_eq!(clips[0].start_sec, 0.0, "negative start clamps to zero");
        assert_eq!(clips[0].track, 3);
        // Undo semantics are absolute: re-applying the recorded origin
        // restores both fields even onto an overlapping neighbour.
        apply_timeline_move(&mut clips, "1", 9.0, 0);
        assert_eq!((clips[1].start_sec, clips[1].track), (9.0, 0));
    }

    #[test]
    fn move_change_detects_start_or_track_change_only() {
        // (orig_start, orig_track, post_start, post_track, changed)
        let cases: [(f64, usize, f64, usize, bool); 7] = [
            (1.0, 0, 1.0, 2, true),       // vertical-only
            (1.0, 0, 2.5, 0, true),       // start-only
            (1.0, 2, 2.5, 5, true),       // both
            (1.0, 1, 1.0, 1, false),      // neither (rejected / dropped back)
            (1.0, 0, 1.0 + 5e-7, 0, false), // within epsilon
            (0.0, 0, 1e-6, 0, false),     // exactly at epsilon
            (0.0, 0, 2e-6, 0, true),      // just past epsilon
        ];
        for (orig_start, orig_track, post_start, post_track, changed) in cases {
            assert_eq!(
                move_change(orig_start, orig_track, post_start, post_track),
                changed,
                "orig=({orig_start}, {orig_track}) post=({post_start}, {post_track})"
            );
        }
    }

    #[test]
    fn zoom_slider_log_mapping_endpoints_mean_clamp_and_roundtrip() {
        // T2247 (ui-audit-timeline #4): the timeline header slider is
        // bound to normalized t in 0..=1 and mapped log-wise between
        // the timeline zoom bounds, so equal travel is a constant
        // factor — the default 80 px/s sits at ~63% of travel, not
        // the ~8% a linear 1..=1000 slider gave it.
        let min = f64::from(timeline::MIN_PX_PER_SEC);
        let max = f64::from(timeline::MAX_PX_PER_SEC);
        assert_eq!((min, max), (1.0, 1000.0));

        // Endpoints.
        assert_eq!(px_per_sec_for_t(0.0, min, max), min);
        assert!((px_per_sec_for_t(1.0, min, max) - max).abs() < 1e-9);
        assert_eq!(zoom_slider_t(min, min, max), 0.0);
        assert_eq!(zoom_slider_t(max, min, max), 1.0);

        // Geometric mean at t = 0.5, and the default zoom round-trips
        // through its t.
        let geometric_mean = (min * max).sqrt();
        assert!((px_per_sec_for_t(0.5, min, max) - geometric_mean).abs() < 1e-9);
        assert!((zoom_slider_t(geometric_mean, min, max) - 0.5).abs() < 1e-12);
        let default_px = f64::from(timeline::DEFAULT_PX_PER_SEC);
        let default_t = zoom_slider_t(default_px, min, max);
        assert!(default_t > 0.6 && default_t < 0.67, "default t={default_t}");
        assert!((px_per_sec_for_t(default_t, min, max) - default_px).abs() < 1e-9);

        // Clamp: out-of-range t / px saturate at the bounds.
        assert_eq!(px_per_sec_for_t(-0.25, min, max), min);
        assert!((px_per_sec_for_t(1.25, min, max) - max).abs() < 1e-9);
        assert_eq!(px_per_sec_for_t(f64::NAN, min, max), min);
        assert_eq!(zoom_slider_t(min * 0.5, min, max), 0.0);
        assert_eq!(zoom_slider_t(max * 2.0, min, max), 1.0);
        assert_eq!(zoom_slider_t(f64::NAN, min, max), 0.0);
        assert_eq!(zoom_slider_t(0.0, min, max), 0.0);
        assert_eq!(zoom_slider_t(f64::INFINITY, min, max), 1.0);

        // Round-trip across the usable range.
        for px in [1.0, 2.0, 10.0, 80.0, 250.0, 999.0, 1000.0] {
            let round_tripped = px_per_sec_for_t(zoom_slider_t(px, min, max), min, max);
            assert!(
                (round_tripped - px).abs() < 1e-9 * px.max(1.0),
                "px={px} round_tripped={round_tripped}"
            );
        }

        // Generic bounds (not just the timeline consts) + invalid range.
        assert!((px_per_sec_for_t(0.5, 2.0, 200.0) - 20.0).abs() < 1e-9);
        assert!((zoom_slider_t(20.0, 2.0, 200.0) - 0.5).abs() < 1e-12);
        assert_eq!(
            px_per_sec_for_t(0.5, 0.0, 100.0),
            f64::from(timeline::DEFAULT_PX_PER_SEC)
        );
        assert_eq!(px_per_sec_for_t(0.5, 5.0, 5.0), 5.0);
        assert_eq!(zoom_slider_t(10.0, 0.0, 100.0), 0.0);
        assert_eq!(zoom_slider_t(10.0, 100.0, 100.0), 0.0);
    }

    #[test]
    fn hex_color_parsing() {
        let parsed = parse_hex_color("#ff8000").expect("valid hex");
        assert!((parsed[0] - 1.0).abs() < 1e-6);
        assert!((parsed[1] - 128.0 / 255.0).abs() < 1e-6);
        assert_eq!(parsed[2], 0.0);
        assert_eq!(parsed[3], 1.0);
        assert_eq!(parse_hex_color("00ff00").map(|c| c[1]), Some(1.0));
        assert_eq!(parse_hex_color("#fff"), None);
        assert_eq!(parse_hex_color("#gggggg"), None);
        assert_eq!(parse_hex_color(""), None);
    }

    #[test]
    fn inspector_kind_mapping_covers_media_and_tracks() {
        assert_eq!(
            inspector_kind_for(Some(model::MediaType::Audio), model::TrackType::Video),
            inspector::ClipKind::Audio
        );
        assert_eq!(
            inspector_kind_for(None, model::TrackType::Text),
            inspector::ClipKind::Text
        );
        assert_eq!(
            inspector_kind_for(None, model::TrackType::Graphics),
            inspector::ClipKind::Video
        );
    }

    #[test]
    fn close_guard_allows_clean_and_prompts_when_dirty() {
        assert_eq!(CloseGuard::Allow, close_guard(false));
        assert_eq!(CloseGuard::Prompt, close_guard(true));
    }

    #[test]
    fn close_resolution_save_only_closes_after_successful_save() {
        assert_eq!(
            close_resolution(CloseChoice::Save, true),
            CloseResolution::Close
        );
        assert_eq!(
            close_resolution(CloseChoice::Save, false),
            CloseResolution::StayOpen
        );
        assert_eq!(
            close_resolution(CloseChoice::Discard, true),
            CloseResolution::Close
        );
        assert_eq!(
            close_resolution(CloseChoice::Discard, false),
            CloseResolution::Close
        );
        assert_eq!(
            close_resolution(CloseChoice::Cancel, true),
            CloseResolution::StayOpen
        );
        assert_eq!(
            close_resolution(CloseChoice::Cancel, false),
            CloseResolution::StayOpen
        );
    }

    #[test]
    fn window_title_suffixes_star_only_when_dirty() {
        assert_eq!(
            window_title(Some("My Project"), false),
            "My Project — OpenEditor Native"
        );
        assert_eq!(
            window_title(Some("My Project"), true),
            "My Project — OpenEditor Native *"
        );
        assert_eq!(window_title(None, false), "OpenEditor Native");
        assert_eq!(window_title(None, true), "OpenEditor Native *");
        // Blank/whitespace names fall back to the bare app title.
        assert_eq!(window_title(Some(""), false), "OpenEditor Native");
        assert_eq!(window_title(Some("  "), true), "OpenEditor Native *");
    }

    #[test]
    fn inspector_rename_marks_dirty_only_on_change() {
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        app.timeline_clips.push(timeline::TimelineClip::new(
            0,
            0.0,
            4.0,
            "old",
            egui::Color32::RED,
        ));
        app.selected_clip = Some(0);
        app.inspector_synced_to = Some(0);
        app.inspector_props = Some(inspector::ClipProps::new(
            inspector::ClipKind::Video,
            "old".to_string(),
        ));
        // Unchanged inspector props (mere selection/sync) stay clean.
        app.reconcile_inspector();
        assert!(!app.dirty, "unchanged inspector props must stay clean");
        // An actual rename synced back into the mirror clip dirties.
        app.inspector_props = Some(inspector::ClipProps::new(
            inspector::ClipKind::Video,
            "new".to_string(),
        ));
        app.reconcile_inspector();
        assert!(app.dirty, "inspector rename must mark dirty");
        assert_eq!(app.timeline_clips[0].label, "new");
        assert_eq!(close_guard(app.dirty), CloseGuard::Prompt);
    }

    /// Blank app rebuilt from a typed project with one track clip
    /// (`clip-insp`, model start 1s / duration 3s) carrying distinctive
    /// model-backed inspector values (T1817 fixture).
    fn app_with_inspector_model_clip() -> NativeEditorApp {
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        let state = welcome::DefaultProjectState::new(welcome::NewProjectSpec::vertical());
        let mut file = minimal_project_file(&state);
        let track_id = file.project.timeline.tracks[0].id.clone();
        let mut clip = model_clip_for_pool(
            "clip-insp".to_string(),
            "media-1".to_string(),
            track_id,
            "Insp".to_string(),
            1.0,
            3.0,
        );
        clip.volume = 0.3;
        clip.transform.opacity = 0.4;
        clip.transform.scale.x = 1.5;
        clip.transform.scale.y = 0.5;
        clip.transform.rotation = 30.0;
        file.project.timeline.tracks[0].clips.push(clip);
        app.project_file = Some(file);
        app.rebuild_from_project();
        app
    }

    #[test]
    fn inspector_seed_from_model_clip_populates_view_on_selection_change() {
        // T1817: selection-change seeding replaces a stale neutral
        // view with `from_model_clip_with_context` values (volume /
        // opacity / scale / rotation / timing are model-backed in
        // `apply_to_model_clip`), without dirtying.
        let mut app = app_with_inspector_model_clip();
        app.selected_clip = Some(0);
        app.inspector_synced_to = None;
        app.inspector_props = Some(inspector::ClipProps::new(
            inspector::ClipKind::Video,
            "stale".to_string(),
        ));
        app.reconcile_inspector();
        let props = app.inspector_props.as_ref().expect("seeded view");
        assert_eq!(props.name, "Insp");
        assert_eq!(props.volume, 0.3);
        assert_eq!(props.opacity, 0.4);
        assert_eq!(props.scale_x_percent, 150.0);
        assert_eq!(props.scale_y_percent, 50.0);
        assert_eq!(props.rotation_degrees, 30.0);
        assert_eq!(props.start_sec, 1.0);
        assert_eq!(props.duration_sec, 3.0);
        assert_eq!(app.inspector_synced_to, Some(0));
        assert_eq!(
            app.inspector_seeded_for,
            Some((0, 0, "clip-insp".to_string()))
        );
        assert!(!app.dirty, "seeding alone must not dirty");
    }

    #[test]
    fn inspector_edit_applies_to_model_clip_and_mirror_and_dirties() {
        // T1817: edited view -> post-render apply pump -> model clip
        // + mirror timing/label synced, project dirty, second pump a
        // no-op (view now in sync with the model).
        let mut app = app_with_inspector_model_clip();
        app.selected_clip = Some(0);
        app.reconcile_inspector();
        {
            let props = app.inspector_props.as_mut().expect("seeded view");
            props.volume = 0.8;
            props.start_sec = 2.0;
        }
        assert!(app.apply_inspector_to_model_clip());
        assert!(app.dirty, "inspector apply must mark dirty");
        let model_clip = &app
            .project_file
            .as_ref()
            .expect("typed project")
            .project
            .timeline
            .tracks[0].clips[0];
        assert!(
            (model_clip.volume - 0.8).abs() < 1e-6,
            "model volume synced from view: {}",
            model_clip.volume
        );
        assert_eq!(model_clip.start_time, 2.0);
        assert_eq!(app.timeline_clips[0].start_sec, 2.0);
        assert_eq!(app.timeline_clips[0].duration_sec, 3.0);
        assert_eq!(app.timeline_clips[0].label, "Insp");
        assert!(
            !app.apply_inspector_to_model_clip(),
            "in-sync view must not re-apply"
        );
    }

    #[test]
    fn inspector_apply_no_selection_or_stale_index_is_noop() {
        // T1817 safety: no selection / stale index / missing view all
        // leave the model clip untouched and the project clean.
        let mut app = app_with_inspector_model_clip();
        app.selected_clip = Some(0);
        app.reconcile_inspector();
        app.inspector_props
            .as_mut()
            .expect("seeded view")
            .volume = 0.9;
        app.selected_clip = None;
        assert!(!app.apply_inspector_to_model_clip());
        app.selected_clip = Some(99);
        assert!(!app.apply_inspector_to_model_clip());
        app.selected_clip = Some(0);
        app.inspector_props = None;
        assert!(!app.apply_inspector_to_model_clip());
        let model_clip = &app
            .project_file
            .as_ref()
            .expect("typed project")
            .project
            .timeline
            .tracks[0].clips[0];
        assert_eq!(model_clip.volume, 0.3);
        assert!(!app.dirty);
    }

    #[test]
    fn inspector_reseed_same_identity_keeps_edits_new_identity_reseeds() {
        // T1817: reconcile must not clobber same-clip in-progress
        // edits (seeded_for unchanged), but a same-index identity
        // swap reseeds; rebuild clears the seeded identity.
        let mut app = app_with_inspector_model_clip();
        app.selected_clip = Some(0);
        app.reconcile_inspector();
        app.inspector_props
            .as_mut()
            .expect("seeded view")
            .volume = 0.77;
        app.reconcile_inspector();
        assert_eq!(
            app.inspector_props.as_ref().expect("view").volume,
            0.77,
            "same-identity reconcile keeps the edited view"
        );
        assert_eq!(
            app.inspector_seeded_for,
            Some((0, 0, "clip-insp".to_string()))
        );
        // Same mirror index, different model clip id: reseed.
        let track_id = app
            .project_file
            .as_ref()
            .expect("typed project")
            .project
            .timeline
            .tracks[0]
            .id
            .clone();
        let mut clip2 = model_clip_for_pool(
            "clip-insp-2".to_string(),
            "media-1".to_string(),
            track_id,
            "Insp2".to_string(),
            0.0,
            4.0,
        );
        clip2.volume = 0.9;
        app.project_file
            .as_mut()
            .expect("typed project")
            .project
            .timeline
            .tracks[0]
            .clips
            .push(clip2);
        app.clip_media[0].model_clip_id = Some("clip-insp-2".to_string());
        app.reconcile_inspector();
        assert_eq!(
            app.inspector_props.as_ref().expect("reseeded view").volume,
            0.9
        );
        assert_eq!(
            app.inspector_seeded_for,
            Some((0, 0, "clip-insp-2".to_string()))
        );
        app.rebuild_from_project();
        assert_eq!(app.inspector_seeded_for, None);
        assert!(app.inspector_props.is_none());
        assert_eq!(app.selected_clip, None);
    }

    /// Blank app rebuilt from a typed project with one model text
    /// clip (`text-insp`: family `Lora`, 32px, text `Hello`) — T2311
    /// fixture, mirroring `app_with_inspector_model_clip` (T1817)
    /// for the text path: `rebuild_from_project` seeds both the
    /// native mirror (`text_clips`, font size) and the
    /// timeline/clip_media rows from `project.text_clips` (family).
    fn app_with_text_inspector_clip() -> NativeEditorApp {
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        let state = welcome::DefaultProjectState::new(welcome::NewProjectSpec::vertical());
        let mut file = minimal_project_file(&state);
        let track_id = file.project.timeline.tracks[0].id.clone();
        let mut style = text_clip::TextClipStyle::new("Hello");
        style.font_size_px = 32.0;
        let native = text_clip::TextClip::new("text-insp", 0.0, 4.0, style);
        let mut model_clip = native.to_model(&track_id);
        model_clip.style.font_family = "Lora".to_string();
        file.project.text_clips = Some(vec![model_clip]);
        app.project_file = Some(file);
        app.rebuild_from_project();
        app
    }

    /// Model `(font_family, font_size)` of the T2311 fixture clip.
    fn text_inspector_model_font(app: &NativeEditorApp) -> (String, f64) {
        let model_clip = &app
            .project_file
            .as_ref()
            .expect("typed project")
            .project
            .text_clips
            .as_ref()
            .expect("model text clips")[0];
        assert_eq!(model_clip.id, "text-insp");
        (model_clip.style.font_family.clone(), model_clip.style.font_size)
    }

    #[test]
    fn inspector_text_seed_includes_model_font_family() {
        // T2311: seeding overlays the mirror text fields (content /
        // font_size, as before) and now also seeds `font_family`
        // from the model text clip — seeding alone never dirties
        // and never writes the model.
        let mut app = app_with_text_inspector_clip();
        app.selected_clip = Some(0);
        app.reconcile_inspector();
        let props = app.inspector_props.as_ref().expect("seeded view");
        assert_eq!(props.kind, inspector::ClipKind::Text);
        assert_eq!(props.text_content, "Hello");
        assert_eq!(props.font_size, 32.0);
        assert_eq!(props.font_family, "Lora");
        assert!(!app.dirty, "seeding alone must not dirty");
        assert_eq!(text_inspector_model_font(&app).0, "Lora");
    }

    #[test]
    fn inspector_text_font_family_edit_persists_to_model() {
        // T2311: a picker edit writes the model text clip directly
        // (the mirror style has no family field), change-gated like
        // `font_size`; a combined font-size + family edit lands
        // both (mirror apply first, family write after it, so the
        // apply's family preservation cannot clobber the pick);
        // a blank pick sanitizes to the model default (`Inter`).
        let mut app = app_with_text_inspector_clip();
        app.selected_clip = Some(0);
        app.reconcile_inspector();
        // Font-family-only edit: no mirror field changes, yet the
        // model write lands and the project dirties.
        app.inspector_props
            .as_mut()
            .expect("seeded view")
            .font_family = "Roboto".to_string();
        app.reconcile_inspector();
        assert!(app.dirty, "font-family-only edit must mark dirty");
        assert_eq!(text_inspector_model_font(&app), ("Roboto".to_string(), 32.0));
        // Combined edit: font_size reaches the model through the
        // mirror apply, font_family directly afterwards.
        app.dirty = false;
        {
            let props = app.inspector_props.as_mut().expect("seeded view");
            props.font_size = 40.0;
            props.font_family = "Montserrat".to_string();
        }
        app.reconcile_inspector();
        assert!(app.dirty, "combined text edit must mark dirty");
        assert_eq!(
            text_inspector_model_font(&app),
            ("Montserrat".to_string(), 40.0)
        );
        assert_eq!(app.text_clips[0].style.font_size_px, 40.0);
        // Blank pick sanitizes to the default family.
        app.dirty = false;
        app.inspector_props
            .as_mut()
            .expect("seeded view")
            .font_family = "   ".to_string();
        app.reconcile_inspector();
        assert!(app.dirty, "sanitized family change must mark dirty");
        assert_eq!(text_inspector_model_font(&app).0, "Inter");
        // In sync now: a further reconcile writes nothing.
        app.dirty = false;
        app.reconcile_inspector();
        assert!(!app.dirty, "synced font family must not re-dirty");
        assert_eq!(text_inspector_model_font(&app).0, "Inter");
    }

    #[test]
    fn inspector_text_font_family_unchanged_stays_clean() {
        // T2311: an untouched (or whitespace-only-different, i.e.
        // sanitized-equal) family writes nothing and never dirties
        // — the `font_size` change gate mirrored for the model.
        let mut app = app_with_text_inspector_clip();
        app.selected_clip = Some(0);
        app.reconcile_inspector();
        assert!(!app.dirty, "seeding alone must not dirty");
        app.reconcile_inspector();
        assert!(!app.dirty, "unchanged font family must not dirty");
        app.inspector_props
            .as_mut()
            .expect("seeded view")
            .font_family = "  Lora ".to_string();
        app.reconcile_inspector();
        assert!(!app.dirty, "sanitized-equal font family must not dirty");
        assert_eq!(text_inspector_model_font(&app).0, "Lora");
    }

    /// Blank app rebuilt from a typed project with three track clips
    /// (T2244 fixture, T2098 pattern): `clip-sp-a` / `clip-sp-b` carry
    /// distinct stored `speed` / `reversed` / `pitch_correction`
    /// fields, `clip-sp-c` carries none (`None` spellings).
    /// Returns the app plus the two clips' expected seeded states.
    fn app_with_speed_model_clips() -> (
        NativeEditorApp,
        crate::speed::SpeedState,
        crate::speed::SpeedState,
    ) {
        let state_a = crate::speed::SpeedState::new(2.0, true, false);
        let state_b = crate::speed::SpeedState::new(0.5, false, true);
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        let state = welcome::DefaultProjectState::new(welcome::NewProjectSpec::vertical());
        let mut file = minimal_project_file(&state);
        let track_id = file.project.timeline.tracks[0].id.clone();
        let mut clip_a = model_clip_for_pool(
            "clip-sp-a".to_string(),
            "media-1".to_string(),
            track_id.clone(),
            "SpA".to_string(),
            0.0,
            3.0,
        );
        clip_a.speed = Some(state_a.rate);
        clip_a.reversed = Some(state_a.reverse);
        clip_a.pitch_correction = Some(state_a.pitch_correction);
        let mut clip_b = model_clip_for_pool(
            "clip-sp-b".to_string(),
            "media-1".to_string(),
            track_id.clone(),
            "SpB".to_string(),
            3.0,
            3.0,
        );
        clip_b.speed = Some(state_b.rate);
        clip_b.reversed = Some(state_b.reverse);
        clip_b.pitch_correction = Some(state_b.pitch_correction);
        let clip_c = model_clip_for_pool(
            "clip-sp-c".to_string(),
            "media-1".to_string(),
            track_id,
            "SpC".to_string(),
            6.0,
            3.0,
        );
        file.project.timeline.tracks[0].clips.push(clip_a);
        file.project.timeline.tracks[0].clips.push(clip_b);
        file.project.timeline.tracks[0].clips.push(clip_c);
        app.project_file = Some(file);
        app.rebuild_from_project();
        (app, state_a, state_b)
    }

    /// Blank app rebuilt from a typed project with three track clips
    /// (T2098 fixture, T1817 pattern): `clip-fx-a` / `clip-fx-b` carry
    /// distinct stored effects (built through the read-only
    /// `model_effects_from_state` bridge), `clip-fx-c` carries none.
    /// Returns the app plus the two clips' expected seeded states.
    fn app_with_effects_model_clips() -> (
        NativeEditorApp,
        crate::effects::EffectState,
        crate::effects::EffectState,
    ) {
        let state_a = crate::effects::EffectState {
            brightness: 20.0,
            contrast: -15.0,
            saturation: 25.0,
            blur_px: 2.5,
            enabled: true,
        };
        let state_b = crate::effects::EffectState {
            brightness: -10.0,
            contrast: 25.0,
            saturation: -50.0,
            blur_px: 0.0,
            enabled: false,
        };
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        let state = welcome::DefaultProjectState::new(welcome::NewProjectSpec::vertical());
        let mut file = minimal_project_file(&state);
        let track_id = file.project.timeline.tracks[0].id.clone();
        let mut clip_a = model_clip_for_pool(
            "clip-fx-a".to_string(),
            "media-1".to_string(),
            track_id.clone(),
            "FxA".to_string(),
            0.0,
            3.0,
        );
        clip_a.effects = crate::effects::model_effects_from_state(&[state_a.clone()]);
        let mut clip_b = model_clip_for_pool(
            "clip-fx-b".to_string(),
            "media-1".to_string(),
            track_id.clone(),
            "FxB".to_string(),
            3.0,
            3.0,
        );
        clip_b.effects = crate::effects::model_effects_from_state(&[state_b.clone()]);
        let clip_c = model_clip_for_pool(
            "clip-fx-c".to_string(),
            "media-1".to_string(),
            track_id,
            "FxC".to_string(),
            6.0,
            3.0,
        );
        file.project.timeline.tracks[0].clips.push(clip_a);
        file.project.timeline.tracks[0].clips.push(clip_b);
        file.project.timeline.tracks[0].clips.push(clip_c);
        app.project_file = Some(file);
        app.rebuild_from_project();
        (app, state_a, state_b)
    }

    #[test]
    fn effects_state_seeds_per_clip_on_selection_change() {
        // T2098: the seeding branch (same T1817 identity gate as the
        // inspector view) replaces the shared panel state with the
        // selected clip's stored effects; a clip with no stored
        // effects and no selection both seed the neutral default.
        // Seeding alone never dirties.
        let (mut app, state_a, state_b) = app_with_effects_model_clips();
        // Stale/global panel state is clobbered by the seed.
        app.effect_state = crate::effects::EffectState {
            brightness: 99.0,
            contrast: 0.0,
            saturation: 0.0,
            blur_px: 0.0,
            enabled: true,
        };
        app.selected_clip = Some(0);
        app.inspector_synced_to = None;
        app.reconcile_inspector();
        assert_eq!(app.effect_state, state_a, "clip A effects seeded");
        assert!(!app.dirty, "effects seeding alone must not dirty");
        // Same identity: reconcile must not clobber same-clip panel
        // edits (write-back to the model is T2155's helper, below).
        app.effect_state.brightness = 21.0;
        app.reconcile_inspector();
        assert_eq!(
            app.effect_state.brightness, 21.0,
            "same-identity reconcile keeps panel edits"
        );
        // Selection change to clip B reseeds with B's stored effects.
        app.selected_clip = Some(1);
        app.reconcile_inspector();
        assert_eq!(app.effect_state, state_b, "clip B effects seeded");
        // Clip C has no stored effects -> neutral default.
        app.selected_clip = Some(2);
        app.reconcile_inspector();
        assert_eq!(
            app.effect_state,
            crate::effects::EffectState::default(),
            "clip without stored effects seeds the default"
        );
        // Back to clip A: seeded effects switch again.
        app.selected_clip = Some(0);
        app.reconcile_inspector();
        assert_eq!(app.effect_state, state_a, "reselecting A reseeds A");
        // No clip selected -> default (no clip, no clip effects).
        app.selected_clip = None;
        app.reconcile_inspector();
        assert_eq!(
            app.effect_state,
            crate::effects::EffectState::default(),
            "no selection seeds the default"
        );
        assert!(!app.dirty, "selection seeding must not dirty");
    }

    #[test]
    fn effects_seed_on_blank_app_stays_default() {
        // T2098 blank-unaffected: a blank app (no typed project, no
        // selection) reconciles to the neutral default, clean.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        app.reconcile_inspector();
        assert_eq!(app.effect_state, crate::effects::EffectState::default());
        assert!(!app.dirty);
    }

    #[test]
    fn effects_write_back_persists_panel_edit_to_model_clip() {
        // T2155: mutating the shared panel state and running the
        // write-back helper persists it into the selected typed
        // clip's `effects` (fresh ids, dirty), leaves other clips
        // untouched, and is idempotent (a second run remints
        // nothing and writes nothing).
        let (mut app, state_a, state_b) = app_with_effects_model_clips();
        app.selected_clip = Some(0);
        app.inspector_synced_to = None;
        app.reconcile_inspector();
        assert_eq!(app.effect_state, state_a, "clip A seeded");
        assert!(!app.dirty);

        app.effect_state.brightness = 33.0;
        assert!(app.write_back_effects_if_changed());
        assert!(app.dirty, "write-back must dirty");

        let ids_before = {
            let file = app.project_file.as_ref().expect("typed project");
            let clip_a = file
                .project
                .timeline
                .tracks
                .iter()
                .flat_map(|track| track.clips.iter())
                .find(|clip| clip.id == "clip-fx-a")
                .expect("clip A present");
            // state_a with brightness edited to 33: brightness,
            // contrast, saturation and blur are all non-neutral,
            // so the bridge explodes it into four model effects.
            assert_eq!(clip_a.effects.len(), 4);
            assert!(
                clip_a
                    .effects
                    .iter()
                    .all(|effect| effect.id.starts_with("effect-")),
                "empty bridge ids reminted on write-back"
            );
            let brightness = clip_a
                .effects
                .iter()
                .find(|effect| effect.effect_type == "brightness")
                .expect("brightness effect written back");
            assert_eq!(
                brightness.params.get("value").and_then(|v| v.as_f64()),
                Some(33.0)
            );
            let mut expected_a = state_a.clone();
            expected_a.brightness = 33.0;
            assert_eq!(
                crate::effects::effect_state_for_clip(file, "clip-fx-a"),
                Some(expected_a)
            );
            assert_eq!(
                crate::effects::effect_state_for_clip(file, "clip-fx-b"),
                Some(state_b.clone()),
                "clip B untouched by clip A write-back"
            );
            clip_a
                .effects
                .iter()
                .map(|effect| effect.id.clone())
                .collect::<Vec<String>>()
        };

        // Idempotent: canonical equality on the second run means
        // no write, no dirty churn, and no id reminting.
        assert!(!app.write_back_effects_if_changed());
        let ids_after = {
            let file = app.project_file.as_ref().expect("typed project");
            file.project
                .timeline
                .tracks
                .iter()
                .flat_map(|track| track.clips.iter())
                .find(|clip| clip.id == "clip-fx-a")
                .expect("clip A present")
                .effects
                .iter()
                .map(|effect| effect.id.clone())
                .collect::<Vec<String>>()
        };
        assert_eq!(ids_before, ids_after, "second run must not remint ids");
    }

    #[test]
    fn effects_write_back_no_change_is_false_and_clean() {
        // T2155: with the panel state exactly as seeded, write-back
        // is a no-op (false, clean, model untouched) — including
        // the fully-neutral clip with only its unrepresentable
        // `enabled` flag flipped.
        let (mut app, state_a, _state_b) = app_with_effects_model_clips();
        app.selected_clip = Some(0);
        app.inspector_synced_to = None;
        app.reconcile_inspector();
        assert_eq!(app.effect_state, state_a);
        assert!(!app.write_back_effects_if_changed());
        assert!(!app.dirty, "no-change write-back must not dirty");

        // Clip C seeds the neutral default; disabling a fully
        // neutral state emits no model effects, so it compares
        // equal and stays a no-op.
        app.selected_clip = Some(2);
        app.reconcile_inspector();
        assert_eq!(
            app.effect_state,
            crate::effects::EffectState::default()
        );
        app.effect_state.enabled = false;
        assert!(!app.write_back_effects_if_changed());
        assert!(!app.dirty);
        let file = app.project_file.as_ref().expect("typed project");
        let clip_c = file
            .project
            .timeline
            .tracks
            .iter()
            .flat_map(|track| track.clips.iter())
            .find(|clip| clip.id == "clip-fx-c")
            .expect("clip C present");
        assert!(clip_c.effects.is_empty());
    }

    #[test]
    fn effects_write_back_without_resolved_clip_is_false() {
        // T2155: no selection (or a selection whose mirror has no
        // `model_clip_id`) -> false, no dirty, the model keeps its
        // stored effects, and the in-memory panel edit is left
        // untouched (a later clip-switch seed clobbers it, per
        // T2098 semantics).
        let (mut app, state_a, _state_b) = app_with_effects_model_clips();
        app.selected_clip = Some(0);
        app.inspector_synced_to = None;
        app.reconcile_inspector();
        app.effect_state.brightness = 44.0;

        app.selected_clip = None;
        assert!(!app.write_back_effects_if_changed());
        assert!(!app.dirty);
        assert_eq!(app.effect_state.brightness, 44.0);
        assert_eq!(
            crate::effects::effect_state_for_clip(
                app.project_file.as_ref().expect("typed project"),
                "clip-fx-a",
            ),
            Some(state_a)
        );

        app.selected_clip = Some(0);
        app.clip_media[0].model_clip_id = None;
        assert!(!app.write_back_effects_if_changed());
        assert!(!app.dirty);
    }

    #[test]
    fn speed_state_seed_helper_maps_defaults_and_clamps() {
        // T2244: `speed_state_for_model_clip` maps the model's
        // `None` spellings onto the panel defaults, passes stored
        // fields through, and clamps out-of-range / non-finite rates
        // via `SpeedState::new`.
        let mut clip = model_clip_for_pool(
            "clip-sp-x".to_string(),
            "media-1".to_string(),
            "t".to_string(),
            "X".to_string(),
            0.0,
            3.0,
        );
        assert_eq!(
            speed_state_for_model_clip(&clip),
            crate::speed::SpeedState::default(),
            "all-None fields seed the neutral default"
        );
        clip.speed = Some(2.5);
        clip.reversed = Some(true);
        clip.pitch_correction = Some(false);
        assert_eq!(
            speed_state_for_model_clip(&clip),
            crate::speed::SpeedState::new(2.5, true, false)
        );
        clip.speed = Some(100.0);
        assert_eq!(
            speed_state_for_model_clip(&clip).rate, 4.0,
            "out-of-range stored rate seeds clamped"
        );
        clip.speed = Some(f64::NAN);
        assert_eq!(
            speed_state_for_model_clip(&clip).rate,
            crate::speed::DEFAULT_RATE,
            "non-finite stored rate seeds the default rate"
        );
    }

    #[test]
    fn speed_state_seeds_per_clip_on_selection_change() {
        // T2244: the seeding branch (same T1817 identity gate as the
        // inspector view and the T2098 effects seed) replaces the
        // speed panel state with the selected clip's stored
        // speed/reversed/pitch-correction fields; a clip with no
        // stored fields and no selection both seed the neutral
        // default. Seeding alone never dirties.
        let (mut app, state_a, state_b) = app_with_speed_model_clips();
        // Stale panel state is clobbered by the seed.
        app.speed_state = crate::speed::SpeedState::new(3.0, true, false);
        app.selected_clip = Some(0);
        app.inspector_synced_to = None;
        app.reconcile_inspector();
        assert_eq!(app.speed_state, state_a, "clip A speed seeded");
        assert!(!app.dirty, "speed seeding alone must not dirty");
        // Same identity: reconcile must not clobber same-clip panel
        // edits (model write-back is the helper below).
        app.speed_state.set_rate(1.5);
        app.reconcile_inspector();
        assert_eq!(
            app.speed_state.rate, 1.5,
            "same-identity reconcile keeps panel edits"
        );
        // Selection change to clip B reseeds with B's stored fields.
        app.selected_clip = Some(1);
        app.reconcile_inspector();
        assert_eq!(app.speed_state, state_b, "clip B speed seeded");
        // Clip C has no stored fields -> neutral default.
        app.selected_clip = Some(2);
        app.reconcile_inspector();
        assert_eq!(
            app.speed_state,
            crate::speed::SpeedState::default(),
            "clip without stored speed fields seeds the default"
        );
        // Back to clip A: seeded speed switches again.
        app.selected_clip = Some(0);
        app.reconcile_inspector();
        assert_eq!(app.speed_state, state_a, "reselecting A reseeds A");
        // No clip selected -> default (no clip, no clip speed).
        app.selected_clip = None;
        app.reconcile_inspector();
        assert_eq!(
            app.speed_state,
            crate::speed::SpeedState::default(),
            "no selection seeds the default"
        );
        assert!(!app.dirty, "selection seeding must not dirty");
    }

    #[test]
    fn speed_seed_on_blank_app_stays_default() {
        // T2244 blank-unaffected (mirror of the T2098 effects
        // blank test): a blank app (no typed project, no selection)
        // reconciles to the neutral default, clean.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        app.reconcile_inspector();
        assert_eq!(app.speed_state, crate::speed::SpeedState::default());
        assert!(!app.dirty);
    }

    #[test]
    fn speed_write_back_persists_panel_edit_to_model_clip() {
        // T2244: mutating the panel state and running the write-back
        // helper persists it into the selected typed clip's
        // `speed` / `reversed` / `pitch_correction` (dirty), leaves
        // other clips untouched, round-trips back through the seed
        // helper to the same panel state, and is idempotent (a
        // second run writes nothing).
        let (mut app, state_a, state_b) = app_with_speed_model_clips();
        app.selected_clip = Some(0);
        app.inspector_synced_to = None;
        app.reconcile_inspector();
        assert_eq!(app.speed_state, state_a, "clip A seeded");
        assert!(!app.dirty);

        app.speed_state.set_rate(3.0);
        app.speed_state.pitch_correction = true;
        assert!(app.write_back_speed_if_changed());
        assert!(app.dirty, "write-back must dirty");

        let file = app.project_file.as_ref().expect("typed project");
        let clip_a = file
            .project
            .timeline
            .tracks
            .iter()
            .flat_map(|track| track.clips.iter())
            .find(|clip| clip.id == "clip-sp-a")
            .expect("clip A present");
        assert_eq!(clip_a.speed, Some(3.0));
        assert_eq!(clip_a.reversed, Some(true));
        assert_eq!(clip_a.pitch_correction, Some(true));
        let mut expected_a = state_a;
        expected_a.set_rate(3.0);
        expected_a.pitch_correction = true;
        assert_eq!(
            speed_state_for_model_clip(clip_a),
            expected_a,
            "write-back round-trips through the seed helper"
        );
        let clip_b = file
            .project
            .timeline
            .tracks
            .iter()
            .flat_map(|track| track.clips.iter())
            .find(|clip| clip.id == "clip-sp-b")
            .expect("clip B present");
        assert_eq!(clip_b.speed, Some(state_b.rate), "clip B untouched");
        assert_eq!(clip_b.reversed, Some(state_b.reverse));
        assert_eq!(clip_b.pitch_correction, Some(state_b.pitch_correction));

        // Idempotent: canonical equality on the second run means no
        // write and no dirty churn.
        assert!(!app.write_back_speed_if_changed());
    }

    #[test]
    fn speed_write_back_no_change_is_false_and_clean() {
        // T2244: with the panel state exactly as seeded, write-back
        // is a no-op (false, clean, model untouched) — including the
        // all-`None` clip, whose canonical seed is the neutral
        // default the panel still holds, so no `Some(1.0)` /
        // `Some(false)` / `Some(true)` spelling is forced onto it.
        let (mut app, state_a, _state_b) = app_with_speed_model_clips();
        app.selected_clip = Some(0);
        app.inspector_synced_to = None;
        app.reconcile_inspector();
        assert_eq!(app.speed_state, state_a);
        assert!(!app.write_back_speed_if_changed());
        assert!(!app.dirty, "no-change write-back must not dirty");

        app.selected_clip = Some(2);
        app.reconcile_inspector();
        assert_eq!(
            app.speed_state,
            crate::speed::SpeedState::default()
        );
        assert!(!app.write_back_speed_if_changed());
        assert!(!app.dirty);
        let file = app.project_file.as_ref().expect("typed project");
        let clip_c = file
            .project
            .timeline
            .tracks
            .iter()
            .flat_map(|track| track.clips.iter())
            .find(|clip| clip.id == "clip-sp-c")
            .expect("clip C present");
        assert_eq!(clip_c.speed, None);
        assert_eq!(clip_c.reversed, None);
        assert_eq!(clip_c.pitch_correction, None);
    }

    #[test]
    fn speed_write_back_without_resolved_clip_is_false() {
        // T2244: no selection (or a selection whose mirror has no
        // `model_clip_id`) -> false, no dirty, the model keeps its
        // stored fields, and the in-memory panel edit is left
        // untouched (a later clip-switch seed clobbers it, per the
        // T2098 semantics this mirrors).
        let (mut app, state_a, _state_b) = app_with_speed_model_clips();
        app.selected_clip = Some(0);
        app.inspector_synced_to = None;
        app.reconcile_inspector();
        app.speed_state.set_rate(1.5);

        app.selected_clip = None;
        assert!(!app.write_back_speed_if_changed());
        assert!(!app.dirty);
        assert_eq!(app.speed_state.rate, 1.5);
        let file = app.project_file.as_ref().expect("typed project");
        let clip_a = file
            .project
            .timeline
            .tracks
            .iter()
            .flat_map(|track| track.clips.iter())
            .find(|clip| clip.id == "clip-sp-a")
            .expect("clip A present");
        assert_eq!(speed_state_for_model_clip(clip_a), state_a);

        app.selected_clip = Some(0);
        app.clip_media[0].model_clip_id = None;
        assert!(!app.write_back_speed_if_changed());
        assert!(!app.dirty);
    }

    #[test]
    fn blank_export_fields_start_idle() {
        let app = NativeEditorApp::blank(settings::Settings::default());
        assert!(!app.export_open);
        assert!(!app.export_dialog.started);
        assert_eq!(app.export_dialog.result, None);
        assert_eq!(app.export_job_id, None);
        assert!(app.export_runner.is_none());
        assert!(app.export_handle.is_none());
        assert_eq!(app.export_total_frames, 0);
        assert!(app
            .export_queue
            .lock()
            .expect("export queue lock")
            .is_empty());
    }

    #[test]
    fn blank_queue_path_defaults_and_persist_writes_loadable_snapshot() {
        // T1765: `blank` seeds the default snapshot path, and the
        // persist helper (with the field overridden to a temp path)
        // writes a snapshot the file layer can load back.
        let app = NativeEditorApp::blank(settings::Settings::default());
        assert_eq!(
            app.queue_path,
            crate::export_queue::default_queue_path(),
            "blank queue_path is the export_queue default snapshot path"
        );

        let dir = std::env::temp_dir().join(format!(
            "openreel-t1765-queue-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        app.queue_path = dir.join("export-queue.json");
        app.persist_export_queue();
        let loaded = crate::export_queue::load_queue_snapshot(&app.queue_path)
            .expect("persisted empty queue loads back");
        assert!(loaded.is_empty(), "empty queue round-trips as empty");

        // Startup restore: a snapshot holding one job replaces the
        // shared queue's contents in place.
        let mut stored = crate::export_queue::ExportQueue::new();
        stored.enqueue(
            crate::export::ExportSettings::default(),
            "output.mp4".to_string(),
        );
        crate::export_queue::save_queue_snapshot(&app.queue_path, &stored)
            .expect("seed queue snapshot");
        app.load_persisted_export_queue();
        {
            let queue = app
                .export_queue
                .lock()
                .expect("export queue lock");
            assert_eq!(queue.len(), 1, "restore replaces queue contents");
            assert_eq!(queue.jobs[0].label, "output.mp4");
        }

        // A malformed snapshot must not block startup: the queue
        // stays as-is and only the status line notes the failure.
        std::fs::write(&app.queue_path, b"not json").expect("seed garbage snapshot");
        app.load_persisted_export_queue();
        assert!(
            app.status_line.contains("could not be restored"),
            "restore failure is noted on the status line: {}",
            app.status_line
        );
        {
            let queue = app
                .export_queue
                .lock()
                .expect("export queue lock");
            assert_eq!(queue.len(), 1, "failed restore keeps the live queue");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn probed_clip_source_dimensions_skip_unprobed_and_keep_duplicates() {
        // T1765/T1734: only probed pool dims of visual timeline clips
        // count — unprobed and audio clips contribute nothing, and
        // repeat clips keep their duplicate pairs (frequency counts).
        let mut probed = media_pool::MediaItem::new("a.mp4");
        probed.width = Some(1920);
        probed.height = Some(1080);
        let unprobed = media_pool::MediaItem::new("b.mp4");
        let mut audio = media_pool::MediaItem::new("c.wav");
        audio.width = Some(640);
        audio.height = Some(360);
        let clip = |path: &str, kind: inspector::ClipKind| ClipMediaRef {
            model_clip_id: None,
            model_media_id: None,
            path: Some(PathBuf::from(path)),
            kind,
            text_id: None,
        };
        let clip_media = vec![
            clip("a.mp4", inspector::ClipKind::Video),
            clip("b.mp4", inspector::ClipKind::Video),
            clip("a.mp4", inspector::ClipKind::Video),
            clip("c.wav", inspector::ClipKind::Audio),
            clip("missing.mp4", inspector::ClipKind::Video),
        ];
        assert_eq!(
            probed_clip_source_dimensions(
                &clip_media,
                &[probed, unprobed, audio]
            ),
            vec![(1920, 1080), (1920, 1080)]
        );
    }

    #[test]
    fn open_export_dialog_without_probed_dims_clears_source_hints() {
        // T1765/T1734 skip-if-no-dims: a timeline clip whose pool item
        // was never probed yields no dimensions, so opening the
        // dialog clears any stale stored pairs (hints hidden) instead
        // of inheriting them.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        app.media_pool.add_path("unprobed.mp4");
        app.clip_media.push(ClipMediaRef {
            model_clip_id: None,
            model_media_id: None,
            path: Some(PathBuf::from("unprobed.mp4")),
            kind: inspector::ClipKind::Video,
            text_id: None,
        });
        app.export_dialog
            .set_source_dimensions(vec![(640, 360)]);
        app.open_export_dialog();
        assert!(app.export_open);
        assert!(
            app.export_dialog.source_dimensions.is_empty(),
            "unprobed sources must not surface stale/fake hint dimensions"
        );
    }

    #[test]
    fn open_export_dialog_refreshes_preset_names_on_open() {
        // T2153/T1820: opening re-reads the named-preset list from
        // the presets file (`refresh_presets` in
        // `open_export_dialog`). The real per-user file may or may
        // not exist on this machine (a missing file lists empty),
        // so only the replacement of a stale sentinel is asserted —
        // never the actual on-disk contents.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        app.export_dialog.preset_names = vec!["t2153-stale-preset-sentinel".to_string()];
        app.open_export_dialog();
        assert!(app.export_open);
        assert!(
            !app.export_dialog
                .preset_names
                .iter()
                .any(|name| name == "t2153-stale-preset-sentinel"),
            "open must replace stale preset names with the on-disk list: {:?}",
            app.export_dialog.preset_names
        );
    }

    #[test]
    fn open_export_dialog_without_project_leaves_total_frames_zero() {
        // T2255 (T2208 (d)): no typed project -> the seeding in
        // `open_export_dialog` is skipped, so a blank app's
        // `export_total_frames` stays 0 on open.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        app.open_export_dialog();
        assert!(app.export_open);
        assert_eq!(app.export_total_frames, 0);
    }

    #[test]
    fn open_export_dialog_seeds_total_frames_from_typed_project() {
        // T2255 (T2208 (d)): with a typed project, opening seeds
        // `export_total_frames` with the same count the typed start
        // path assigns (`start_native_export`):
        // `frame_count_for_duration(max(stored timeline duration,
        // max clip end), fps)`. The minimal fixture's stored duration
        // is 0.0, so the 4 s clip end is the max; the fps is seeded
        // from the transport (25.0) at the top of `open_export_dialog`.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        app.transport.set_fps(25.0);
        let state =
            welcome::DefaultProjectState::new(welcome::NewProjectSpec::vertical());
        let mut file = minimal_project_file(&state);
        file.project.timeline.tracks[0].clips.push(model_clip_for_pool(
            "clip-1".to_string(),
            "media-1".to_string(),
            "track-1".to_string(),
            "clip one".to_string(),
            0.0,
            4.0,
        ));
        app.project_file = Some(file);
        app.open_export_dialog();
        assert!(app.export_open);
        assert_eq!(
            app.export_total_frames,
            crate::export_dialog::frame_count_for_duration(4.0, 25.0)
        );
    }

    #[test]
    fn blank_panel_fields_start_idle() {
        let app = NativeEditorApp::blank(settings::Settings::default());
        // T2295 rail defaults: the docked pool/inspector panels
        // start visible (prior always-on behaviour), while the
        // rail-mirrored floating windows asserted below
        // (captions/transcript/mixer/effects/color/speed) start
        // closed — the rail only flips these same `*_open` flags.
        assert!(app.pool_open);
        assert!(app.inspector_open);
        assert!(!app.keyframes_open);
        assert!(app.keyframes_panel.is_empty());
        assert!(!app.mixer_open);
        assert!(app.mixer_state.tracks.is_empty());
        assert!(app.mixer_bindings.is_empty());
        assert!(!app.captions_open);
        assert!(app.captions_panel.cues.is_empty());
        assert!(!app.transcript_open);
        assert!(app.transcript_panel.cues.is_empty());
        assert!(!app.markers_open);
        assert!(app.markers_panel.markers.is_empty());
        assert!(!app.transitions_open);
        assert!(app.transitions_state.is_empty());
        assert!(!app.effects_open);
        assert!(!app.speed_open);
        assert!(!app.color_open);
        assert_eq!(app.effect_state, crate::effects::EffectState::default());
        assert_eq!(app.speed_state, crate::speed::SpeedState::default());
        assert!(!app.ai_chat_open);
        assert!(app.ai_chat_state.messages.is_empty());
        assert!(!app.collab_open);
        assert!(app.collab_session.state.participants.is_empty());
        assert!(!app.collab_session.state.connected);
        assert!(!app.collab_active);
        assert!(app.autosave_worker.is_none());
        assert!(app.autosave_snapshot.is_none());
        assert!(app.autosave_path.is_none());
        assert!(!app.autosave_snapshot_pending);
        assert!(app.markers_last_snapshot.is_empty());
        assert!(!app.share_open);
        assert_eq!(app.share_state.link, None);
        assert!(app.share_upload_path.is_none());
        assert!(!app.render_cache_open);
        assert_eq!(
            app.render_cache_state.limit_bytes,
            crate::render_cache_panel::DEFAULT_LIMIT_BYTES
        );
        assert!(!app.templates_open);
        assert_eq!(
            app.templates_state,
            crate::templates::TemplatesState::default()
        );
        // T1727: history window closed, template preview closed/idle.
        assert!(!app.history_open);
        assert_eq!(
            app.template_preview,
            crate::templates::TemplatePreviewState::default()
        );
        assert!(!app.template_preview.is_open());
        assert!(app.shape_overlay_clips.is_empty());
        // T1651: `blank()` spawns no font loader (only `new` does).
        assert!(app.font_rx.is_none());
    }

    #[test]
    fn blank_render_cache_sync_applies_settings_to_panel() {
        // T2191: `blank` does not sync (disk-free test ctor — the
        // production `new` / `with_preview_source` call
        // `apply_render_cache_settings` right after `blank`); the
        // factored helper mirrors all three Settings fields into
        // the panel state, and the reverse read round-trips.
        // Single-component relative path: platform-safe (no
        // separator round-trip issue on Windows).
        let cache_dir = std::path::PathBuf::from("t2191-render-cache");
        let mut settings = settings::Settings::default();
        settings.set_render_cache_dir(Some(
            cache_dir.to_string_lossy().into_owned(),
        ));
        settings.set_render_cache_max_bytes(10 * 1024 * 1024 * 1024);
        settings.set_render_cache_enabled(false);
        let mut app = NativeEditorApp::blank(settings);
        // Pre-sync defaults from `with_default_dir` construction.
        assert!(app.render_cache_state.enabled);
        assert_eq!(
            app.render_cache_state.limit_bytes,
            crate::render_cache_panel::DEFAULT_LIMIT_BYTES
        );
        app.apply_render_cache_settings();
        assert_eq!(app.render_cache_state.dir, cache_dir);
        assert_eq!(
            app.render_cache_state.limit_bytes,
            10 * 1024 * 1024 * 1024
        );
        assert!(!app.render_cache_state.enabled);
        let (dir, max_bytes, enabled) =
            crate::render_cache_panel::settings_values_for_sync(
                &app.render_cache_state,
            );
        assert_eq!(
            dir,
            Some(cache_dir.to_string_lossy().into_owned())
        );
        assert_eq!(max_bytes, 10 * 1024 * 1024 * 1024);
        assert!(!enabled);
    }

    #[test]
    fn audio_device_for_settings_maps_some_and_none() {
        // T2191: the helper threaded into every preview-audio
        // `load*_with_device` call is a plain passthrough —
        // `Some(name)` routes to that device, `None` (the default
        // and the blank-normalized value) keeps the system default.
        let mut settings = settings::Settings::default();
        assert_eq!(
            NativeEditorApp::audio_device_for_settings(&settings),
            None
        );
        settings.set_audio_output_device(Some("USB Headphones".to_string()));
        assert_eq!(
            NativeEditorApp::audio_device_for_settings(&settings),
            Some("USB Headphones")
        );
        settings.set_audio_output_device(None);
        assert_eq!(
            NativeEditorApp::audio_device_for_settings(&settings),
            None
        );
    }

    #[test]
    fn blank_shortcuts_help_state_and_toasts_start_idle() {
        // AUDIT-COLLAB-312 + AUDIT-LAYOUT-3x (T1870): `blank()` (the
        // sole app constructor; `new`/`with_preview_source` delegate
        // to it) seeds the persistent help state at
        // `ShortcutsHelpState::default()` — closed, blank query,
        // idle tour; the type itself has no `blank()` constructor —
        // and an empty toast queue.
        let app = NativeEditorApp::blank(settings::Settings::default());
        assert!(!app.shortcuts_help_state.open);
        assert_eq!(app.shortcuts_help_state.query, "");
        assert_eq!(
            app.shortcuts_help_state.tour,
            shortcuts_help::HelpTourState::default()
        );
        assert_eq!(app.shortcuts_help_state.tour.current, None);
        assert!(app.toasts.is_empty());
        assert_eq!(app.toasts.len(), 0);
    }

    #[test]
    fn shortcuts_help_state_open_and_query_survive_a_frame() {
        // AUDIT-COLLAB-312 (T1870): the app-owned state (not the old
        // `&mut bool` shim, which recreated the tour per frame)
        // keeps `open` + the typed query across a rendered frame.
        // Headless pattern mirrors the `color_window` test above /
        // `render_stateful_window_keeps_open_and_query` in
        // `shortcuts_help`.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        app.shortcuts_help_state.open = true;
        app.shortcuts_help_state.query = "redo".to_owned();
        let ctx = egui::Context::default();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            },
            |ctx| app.help_windows(ctx),
        );
        assert!(
            app.shortcuts_help_state.open,
            "rendering without a close click keeps the window open"
        );
        assert_eq!(
            app.shortcuts_help_state.query, "redo",
            "rendering must not clear the typed query"
        );
    }

    #[test]
    fn push_toast_queues_active_toast_drops_blank_and_renders() {
        // AUDIT-LAYOUT-3x (T1870): `push_toast` stamps with the real
        // clock, so "active" is queried at/after that stamp via the
        // public `ToastQueue::active(now)` (fake-`now` expiry is a
        // pure query: created <= now, so now + ttl + 1 is expired).
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        app.push_toast(
            crate::crash::ToastSeverity::Success,
            "Exported out.mp4",
            60,
        );
        assert_eq!(app.toasts.len(), 1);
        let now = now_unix_secs();
        let active = app.toasts.active(now);
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].severity, crate::crash::ToastSeverity::Success);
        assert_eq!(active[0].message, "Exported out.mp4");
        assert!(
            app.toasts.active(now + 61).is_empty(),
            "toast must be expired once now passes created + ttl"
        );
        // Blank/whitespace messages are dropped by the queue.
        app.push_toast(crate::crash::ToastSeverity::Error, "  ", 60);
        assert_eq!(app.toasts.len(), 1, "blank toast must not be stored");
        // Render smoke (mirrors the `crash.rs` render test): one
        // headless frame at creation time neither panics nor prunes
        // the live toast.
        let ctx = egui::Context::default();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            },
            |ctx| crate::crash::render_toasts(ctx, &mut app.toasts, now),
        );
        assert_eq!(app.toasts.len(), 1, "live toast must survive its render frame");
    }

    #[test]
    fn set_status_error_sets_line_and_queues_error_toast() {
        // T2245 (audit finding (d)): a failure routed through
        // `set_status_error` lands on BOTH channels — the
        // persistent `status_line` (bottom status bar) and one
        // Error toast with the status-error TTL — reusing the
        // exact message, mirroring the export-terminal dual
        // surfacing in `poll_export_job`.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        assert!(app.toasts.is_empty());
        app.set_status_error("Save failed: disk full".to_string());
        assert_eq!(app.status_line, "Save failed: disk full");
        assert_eq!(app.toasts.len(), 1);
        let now = now_unix_secs();
        let active = app.toasts.active(now);
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].severity, crate::crash::ToastSeverity::Error);
        assert_eq!(active[0].message, app.status_line);
        assert_eq!(active[0].ttl_secs, STATUS_ERROR_TOAST_TTL_SECS);
        assert!(
            app.toasts
                .active(now + STATUS_ERROR_TOAST_TTL_SECS + 1)
                .is_empty(),
            "error toast must expire once now passes created + ttl"
        );
    }

    #[test]
    fn welcome_render_shows_status_line_and_live_error_toast() {
        // T2269: Welcome had no status rendering, so an
        // open-failure Error toast from `set_status_error`
        // expired unseen (8 s TTL). There is no `update()`
        // harness — it needs an `eframe::Frame` and no test
        // calls `app.update(` (grep over this file) — so this
        // mirrors the Welcome arm's frame sequence with the
        // `ctx.run` component harness the neighbouring render
        // smokes use: the welcome wrapper (weak `status_line`
        // label) then `crash::render_toasts` with the exact
        // `editor_ui` args. The welcome state is pointed at an
        // empty temp dir (the `welcome.rs` smoke pattern) so
        // the render never scans the real projects dir.
        let dir = std::env::temp_dir().join(format!(
            "openreel-t2269-welcome-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        app.welcome = welcome::WelcomeState::with_dir(&dir);
        assert!(app.screen.is_welcome());
        app.set_status_error("Open failed: bad project".to_string());
        let now = now_unix_secs();
        let ctx = egui::Context::default();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            },
            |ctx| {
                let _ = app.show_welcome_with_new_project_form(ctx);
                crate::crash::render_toasts(ctx, &mut app.toasts, now);
            },
        );
        assert_eq!(app.status_line, "Open failed: bad project");
        assert_eq!(
            app.toasts.len(),
            1,
            "live toast must survive its welcome render frame"
        );
        assert_eq!(app.toasts.active(now).len(), 1);
        // Expired behaviour unchanged: a frame past the TTL
        // prunes the toast on the welcome branch too.
        let expired_now = now + STATUS_ERROR_TOAST_TTL_SECS + 1;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            },
            |ctx| {
                let _ = app.show_welcome_with_new_project_form(ctx);
                crate::crash::render_toasts(ctx, &mut app.toasts, expired_now);
            },
        );
        assert!(
            app.toasts.is_empty(),
            "expired toast must be pruned once now passes created + ttl"
        );
        assert_eq!(app.status_line, "Open failed: bad project");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mcp_allowed_roots_copy_into_live_state_and_live_update() {
        // T2239: `apply_mcp_allowed_roots` (the settings-save copy
        // `start_mcp` also seeds from) pushes
        // `settings.mcp_allowed_roots` into the live MCP state's
        // path guard under its lock. Settings default is empty =
        // deny-all (pinned first); a later settings edit re-copied
        // replaces the roots in the running server, no restart.
        let mut settings = settings::Settings::default();
        assert!(
            settings.mcp_allowed_roots.is_empty(),
            "settings default: no MCP roots (deny-all)"
        );
        settings.set_mcp_allowed_roots(vec!["/tmp/foo".to_string()]);
        let mut app = NativeEditorApp::blank(settings);
        let state = Arc::new(Mutex::new(mcp_server::NativeMcpState::default()));
        app.mcp_state = Some(state.clone());

        app.apply_mcp_allowed_roots();
        {
            let guard = state.lock().expect("mcp state lock");
            assert_eq!(
                guard.path_guard.allowed_roots,
                vec![PathBuf::from("/tmp/foo")]
            );
            assert!(guard
                .guard_path(std::path::Path::new("/tmp/foo/clip.mp4"))
                .is_ok());
            assert!(guard
                .guard_path(std::path::Path::new("/tmp/secret/clip.mp4"))
                .is_err());
        }

        // Live update: edit settings roots, re-copy (the
        // `settings_window` changed-branch call site), and the
        // running state follows immediately.
        app.settings
            .set_mcp_allowed_roots(vec!["/tmp/bar".to_string()]);
        app.apply_mcp_allowed_roots();
        {
            let guard = state.lock().expect("mcp state lock");
            assert_eq!(
                guard.path_guard.allowed_roots,
                vec![PathBuf::from("/tmp/bar")]
            );
            assert!(guard
                .guard_path(std::path::Path::new("/tmp/bar/clip.mp4"))
                .is_ok());
            assert!(guard
                .guard_path(std::path::Path::new("/tmp/foo/clip.mp4"))
                .is_err());
        }

        // Clearing the roots restores deny-all in the live state.
        app.settings.set_mcp_allowed_roots(vec![]);
        app.apply_mcp_allowed_roots();
        let guard = state.lock().expect("mcp state lock");
        assert!(guard.path_guard.allowed_roots.is_empty());
        assert!(guard
            .guard_path(std::path::Path::new("/tmp/bar/clip.mp4"))
            .is_err());
    }

    #[test]
    fn mcp_select_clip_hit_selects_and_mirrors_same_frame() {
        // T1116 §8 case 1: `clip_media` stays empty, so
        // `load_preview_for_selection` early-returns before any spawn.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        for label in ["Intro", "Outro"] {
            app.timeline_clips.push(timeline::TimelineClip::new(
                0,
                0.0,
                4.0,
                label,
                egui::Color32::RED,
            ));
        }
        let state = Arc::new(Mutex::new(mcp_server::NativeMcpState::default()));
        app.mcp_state = Some(state.clone());
        state
            .lock()
            .expect("mcp state lock")
            .queue_select_clip("Outro");
        app.update_mcp();
        assert_eq!(app.selected_clip, Some(1));
        assert_eq!(app.timeline.selected, Some(1));
        assert_eq!(
            app.status_line,
            "MCP selected clip \"Outro\" (clip 1)"
        );
        // Post-drain re-mirror: same `update_mcp` call already reports it.
        assert_eq!(
            state.lock().expect("mcp state lock").selected_clip_label,
            Some("Outro".to_string())
        );
        assert!(!app.dirty, "selection alone must not dirty");
    }

    #[test]
    fn mcp_select_clip_not_found_leaves_selection_untouched() {
        // T1116 §8 case 3.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        app.timeline_clips.push(timeline::TimelineClip::new(
            0,
            0.0,
            4.0,
            "Intro",
            egui::Color32::RED,
        ));
        app.selected_clip = Some(0);
        app.timeline.selected = Some(0);
        app.inspector_synced_to = Some(0);
        app.inspector_props = Some(inspector::ClipProps::new(
            inspector::ClipKind::Video,
            "Intro".to_string(),
        ));
        let state = Arc::new(Mutex::new(mcp_server::NativeMcpState::default()));
        app.mcp_state = Some(state.clone());
        state
            .lock()
            .expect("mcp state lock")
            .queue_select_clip("Nope");
        app.update_mcp();
        assert_eq!(app.selected_clip, Some(0));
        assert_eq!(app.timeline.selected, Some(0));
        assert_eq!(app.inspector_synced_to, Some(0));
        assert!(app.inspector_props.is_some(), "inspector untouched");
        assert_eq!(app.status_line, "MCP clip not found: Nope");
        assert_eq!(
            state.lock().expect("mcp state lock").selected_clip_label,
            Some("Intro".to_string())
        );
        assert!(!app.dirty);
    }

    /// Two-clip MCP drain fixture (mirrors the `mcp_select_clip_*`
    /// tests): `Intro` @0s/4s and `Outro` @4s/4s on track 0, with
    /// index-aligned `clip_media` rows, plus a fresh MCP state.
    /// Unlike `queue_select_clip` (label-only, no mirror check), the
    /// index-addressed `queue_delete_clip` / `queue_trim_clip` /
    /// `queue_split_clip` validate against the state's clip mirror —
    /// which production fills via `update_mcp` before any snapshot is
    /// taken — so prime it once here or every index is out of range.
    fn mcp_two_clip_app() -> (NativeEditorApp, Arc<Mutex<mcp_server::NativeMcpState>>) {
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        for (label, start, id) in [("Intro", 0.0, "clip-1"), ("Outro", 4.0, "clip-2")] {
            app.timeline_clips.push(timeline::TimelineClip::new(
                0,
                start,
                4.0,
                label,
                egui::Color32::RED,
            ));
            app.clip_media.push(ClipMediaRef {
                model_clip_id: Some(id.to_string()),
                model_media_id: None,
                path: None,
                kind: inspector::ClipKind::Video,
                text_id: None,
            });
        }
        let state = Arc::new(Mutex::new(mcp_server::NativeMcpState::default()));
        app.mcp_state = Some(state.clone());
        // Prime the clip mirror (empty queue: mirrors only, no drain,
        // no dirty) so the `queue_*_clip` snapshot validation passes.
        app.update_mcp();
        (app, state)
    }

    #[test]
    fn mcp_delete_clip_removes_clip_at_mirror_index_and_dirties() {
        let (mut app, state) = mcp_two_clip_app();
        app.selected_clip = Some(1);
        app.timeline.selected = Some(1);
        assert!(
            state
                .lock()
                .expect("mcp state lock")
                .queue_delete_clip(0)
        );
        app.update_mcp();
        // Clip 0 removed from both index-aligned vecs; the selection
        // on Outro (was index 1) shifts down with it.
        assert_eq!(app.timeline_clips.len(), 1);
        assert_eq!(app.timeline_clips[0].label, "Outro");
        assert_eq!(app.clip_media.len(), 1);
        assert_eq!(
            app.clip_media[0].model_clip_id.as_deref(),
            Some("clip-2")
        );
        assert_eq!(app.selected_clip, Some(0));
        assert_eq!(app.timeline.selected, Some(0));
        assert!(app.dirty, "a drained deletion must dirty");
        assert_eq!(app.status_line, "MCP deleted clip 0 \"Intro\"");
        // Post-drain re-mirror already reflects the deletion.
        let guard = state.lock().expect("mcp state lock");
        assert_eq!(guard.clips.len(), 1);
        assert_eq!(guard.clips[0].index, 0);
        assert_eq!(guard.clips[0].label, "Outro");
        assert_eq!(guard.selected_clip_label.as_deref(), Some("Outro"));
    }

    #[test]
    fn mcp_trim_clip_drain_applies_start_duration_and_both() {
        let (mut app, state) = mcp_two_clip_app();

        // Start only: left trim keeping the end (4s) fixed.
        assert_eq!(
            state
                .lock()
                .expect("mcp state lock")
                .queue_trim_clip(0, Some(1.0), None),
            Some((Some(1.0), None))
        );
        app.update_mcp();
        assert!((app.timeline_clips[0].start_sec - 1.0).abs() < 1e-6);
        assert!((app.timeline_clips[0].duration_sec - 3.0).abs() < 1e-6);
        assert!((app.timeline_clips[1].start_sec - 4.0).abs() < 1e-6);
        assert!(app.dirty, "a drained trim must dirty");
        assert_eq!(app.status_line, "MCP trimmed clip 0 \"Intro\"");

        // Duration only: right trim at the fixed start (1s), with the
        // following same-track clip rippling by the -1s delta.
        app.dirty = false;
        assert_eq!(
            state
                .lock()
                .expect("mcp state lock")
                .queue_trim_clip(0, None, Some(2.0)),
            Some((None, Some(2.0)))
        );
        app.update_mcp();
        assert!((app.timeline_clips[0].start_sec - 1.0).abs() < 1e-6);
        assert!((app.timeline_clips[0].duration_sec - 2.0).abs() < 1e-6);
        assert!((app.timeline_clips[1].start_sec - 3.0).abs() < 1e-6);
        assert!(app.dirty);

        // Both: start and duration are set as given.
        app.dirty = false;
        state
            .lock()
            .expect("mcp state lock")
            .queue_action(mcp_server::PendingAction::TrimClip {
                index: 1,
                new_start: Some(6.0),
                new_duration: Some(2.0),
            });
        app.update_mcp();
        assert!((app.timeline_clips[1].start_sec - 6.0).abs() < 1e-6);
        assert!((app.timeline_clips[1].duration_sec - 2.0).abs() < 1e-6);
        assert!(app.dirty);
        assert_eq!(app.status_line, "MCP trimmed clip 1 \"Outro\"");
        // Post-drain re-mirror reflects the trimmed span.
        let guard = state.lock().expect("mcp state lock");
        assert!((guard.clips[1].start_sec - 6.0).abs() < 1e-6);
        assert!((guard.clips[1].duration_sec - 2.0).abs() < 1e-6);
    }

    #[test]
    fn mcp_split_clip_drain_splits_at_mirror_index_and_dirties() {
        let (mut app, state) = mcp_two_clip_app();
        app.selected_clip = Some(1);
        app.timeline.selected = Some(1);
        assert_eq!(
            state
                .lock()
                .expect("mcp state lock")
                .queue_split_clip(0, 2.0),
            Some(2.0)
        );
        app.update_mcp();
        assert_eq!(app.timeline_clips.len(), 3);
        assert_eq!(app.timeline_clips[0].label, "Intro");
        assert!((app.timeline_clips[0].duration_sec - 2.0).abs() < 1e-6);
        assert_eq!(app.timeline_clips[1].label, "Intro (2)");
        assert!((app.timeline_clips[1].start_sec - 2.0).abs() < 1e-6);
        assert!((app.timeline_clips[1].duration_sec - 2.0).abs() < 1e-6);
        assert_eq!(app.timeline_clips[2].label, "Outro");
        // The right-hand piece shares the split clip's media entry;
        // the Outro selection (was index 1) shifts past the insert.
        assert_eq!(app.clip_media.len(), 3);
        assert_eq!(
            app.clip_media[1].model_clip_id.as_deref(),
            Some("clip-1")
        );
        assert_eq!(
            app.clip_media[2].model_clip_id.as_deref(),
            Some("clip-2")
        );
        assert_eq!(app.selected_clip, Some(2));
        assert_eq!(app.timeline.selected, Some(2));
        assert!(app.dirty, "a drained split must dirty");
        assert_eq!(app.status_line, "MCP split clip 0 \"Intro\"");
        assert_eq!(
            state.lock().expect("mcp state lock").clips.len(),
            3,
            "post-drain re-mirror includes the new piece"
        );
    }

    #[test]
    fn mcp_mutating_clip_drain_out_of_range_is_noop() {
        // Raw `queue_action` can smuggle an out-of-range index past
        // the `call_tool` snapshot validation; the drain must refuse
        // it without touching clips, selection, or the dirty flag.
        let (mut app, state) = mcp_two_clip_app();
        app.selected_clip = Some(0);
        app.timeline.selected = Some(0);
        {
            let mut guard = state.lock().expect("mcp state lock");
            guard.queue_action(mcp_server::PendingAction::DeleteClip { index: 99 });
            guard.queue_action(mcp_server::PendingAction::TrimClip {
                index: 99,
                new_start: Some(0.0),
                new_duration: Some(1.0),
            });
            guard.queue_action(mcp_server::PendingAction::SplitClip {
                index: 99,
                at_sec: 1.0,
            });
        }
        app.update_mcp();
        assert_eq!(app.timeline_clips.len(), 2);
        assert_eq!(app.timeline_clips[0].label, "Intro");
        assert_eq!(app.timeline_clips[1].label, "Outro");
        assert_eq!(app.clip_media.len(), 2);
        assert_eq!(app.selected_clip, Some(0));
        assert!(!app.dirty);
        assert_eq!(app.status_line, "MCP clip not found: index 99");
    }

    #[test]
    fn blank_onboarding_gate_is_frozen_at_startup() {
        // Default settings: flow at Welcome, no skip preference -> shown.
        let app = NativeEditorApp::blank(settings::Settings::default());
        assert!(app.show_onboarding);

        // `skip_on_startup` persisted before launch -> frozen off.
        let mut settings = settings::Settings::default();
        settings.onboarding_state.set_skip_on_startup(true);
        let app = NativeEditorApp::blank(settings);
        assert!(!app.show_onboarding);

        // Flow already Done before launch -> frozen off.
        let mut settings = settings::Settings::default();
        settings.onboarding_state.skip();
        assert!(settings.onboarding_state.is_complete());
        let app = NativeEditorApp::blank(settings);
        assert!(!app.show_onboarding);

        // Mid-session toggle does not unmount the frozen gate.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        assert!(app.show_onboarding);
        app.settings.onboarding_state.set_skip_on_startup(true);
        assert!(app.show_onboarding, "gate is frozen at blank()");
    }

    #[test]
    fn blank_seeds_welcome_pins_from_settings() {
        // T1694/T1652: `blank()` seeds `welcome.pinned` from
        // `settings.pinned_recent_projects` via `pin()`.
        let mut settings = settings::Settings::default();
        settings.pinned_recent_projects = vec![
            PathBuf::from("pinned.oreel"),
            PathBuf::from("also-pinned.oreel"),
        ];
        let app = NativeEditorApp::blank(settings);
        assert!(app.welcome.is_pinned(&PathBuf::from("pinned.oreel")));
        assert!(app.welcome.is_pinned(&PathBuf::from("also-pinned.oreel")));
        assert_eq!(
            app.welcome.pinned,
            vec![
                PathBuf::from("pinned.oreel"),
                PathBuf::from("also-pinned.oreel")
            ]
        );
    }

    #[test]
    fn rebuild_syncs_mixer_master_gain_from_timeline() {
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        let state =
            welcome::DefaultProjectState::new(welcome::NewProjectSpec::vertical());
        let mut file = minimal_project_file(&state);
        file.project.timeline.master_audio_rack = Some(model::AudioRack {
            effects: Vec::new(),
            volume: Some(0.5),
            pan: None,
            extra: BTreeMap::new(),
        });
        app.project_file = Some(file);
        app.rebuild_from_project();
        // Volume 0.5 linear is about -6.02 dB (blank starts at 0.0 dB).
        assert!(
            (app.mixer_state.master_gain_db - (-6.020_6)).abs() < 1e-3,
            "master gain synced from timeline volume 0.5, got {}",
            app.mixer_state.master_gain_db
        );
    }

    /// Blank app with two mixer rows bound to model tracks 1 and 2
    /// (T2284): row 0's clip (model track 1, 2s..6s) carries peaks
    /// `[0.0, 0.5, 1.0, 0.25]` (one bucket per second); row 1's clip
    /// (model track 2) has NO peaks; a full-scale clip on model
    /// track 0 (no mixer row) must never feed either meter.
    fn app_with_mixer_meter_clips() -> NativeEditorApp {
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        app.mixer_state = crate::mixer::MixerState::new(vec![
            crate::mixer::TrackMixerState::default(),
            crate::mixer::TrackMixerState::default(),
        ]);
        app.mixer_bindings = vec![
            crate::mixer::TrackMixerBinding::new(
                1,
                crate::mixer::TrackMixerState::default(),
            ),
            crate::mixer::TrackMixerBinding::new(
                2,
                crate::mixer::TrackMixerState::default(),
            ),
        ];
        app.timeline_clips.push(
            timeline::TimelineClip::new(1, 2.0, 4.0, "a", egui::Color32::RED)
                .with_peaks(vec![0.0, 0.5, 1.0, 0.25]),
        );
        app.timeline_clips.push(timeline::TimelineClip::new(
            2,
            2.0,
            4.0,
            "b",
            egui::Color32::RED,
        ));
        app.timeline_clips.push(
            timeline::TimelineClip::new(0, 2.0, 4.0, "v", egui::Color32::RED)
                .with_peaks(vec![1.0, 1.0, 1.0, 1.0]),
        );
        app
    }

    #[test]
    fn mixer_meters_attack_from_clip_peaks_at_playhead() {
        // T2284: while playing, the row meter attacks to the peak
        // bucket sounding at the playhead; a clip without peaks and
        // a clip on a track with no mixer row stay silent.
        let mut app = app_with_mixer_meter_clips();
        app.transport.playing = true;
        // Local 1.5s into the 4s/4-bucket clip -> bucket 1 (0.5).
        app.transport.playhead_sec = 3.5;
        app.poll_mixer_meters(0.016);
        assert_eq!(app.mixer_state.tracks[0].meter_level, 0.5);
        assert_eq!(
            app.mixer_state.tracks[1].meter_level, 0.0,
            "no peaks attached -> honest silence, never faked"
        );
        assert_eq!(app.mixer_state.playhead_sec, 3.5, "playhead synced for lanes");
        assert!(!app.dirty, "meter ticks never dirty the project");

        // Local 2.5s -> bucket 2 (full scale) attacks straight up.
        app.transport.playhead_sec = 4.5;
        app.poll_mixer_meters(0.016);
        assert_eq!(app.mixer_state.tracks[0].meter_level, 1.0);

        // Before the clip starts the instant level is silence, so
        // the meter only decays (0.25s = one decay tau -> ~e^-1).
        app.transport.playhead_sec = 1.0;
        app.poll_mixer_meters(0.25);
        let decayed = app.mixer_state.tracks[0].meter_level;
        assert!(
            decayed > 0.0 && decayed < 0.5,
            "post-clip playhead decays, got {decayed}"
        );
        assert!((decayed - 0.367_879_4).abs() < 1e-6, "got {decayed}");
    }

    #[test]
    fn mixer_meters_decay_when_paused_and_stay_silent_when_inaudible() {
        // T2284: paused ticks feed 0.0 (decay, no attack even over a
        // sounding peak); mute/solo gating lives in the producer
        // (`tick_meter` itself has no audibility concept).
        let mut app = app_with_mixer_meter_clips();
        app.mixer_state.tracks[0].meter_level = 0.8;
        app.transport.playing = false;
        app.transport.playhead_sec = 4.5; // bucket 2 would be 1.0
        app.poll_mixer_meters(0.25);
        let paused = app.mixer_state.tracks[0].meter_level;
        assert!(
            (paused - 0.8 * 0.367_879_4).abs() < 1e-6,
            "paused decays from the held level, got {paused}"
        );

        // Muted row: sounding peak never attacks.
        let mut app = app_with_mixer_meter_clips();
        app.mixer_state.tracks[0].muted = true;
        app.transport.playing = true;
        app.transport.playhead_sec = 4.5;
        app.poll_mixer_meters(0.016);
        assert_eq!(app.mixer_state.tracks[0].meter_level, 0.0, "muted row silent");

        // Solo on row 1 suppresses row 0 (which is sounding).
        let mut app = app_with_mixer_meter_clips();
        app.mixer_state.tracks[1].soloed = true;
        app.transport.playing = true;
        app.transport.playhead_sec = 4.5;
        app.poll_mixer_meters(0.016);
        assert_eq!(
            app.mixer_state.tracks[0].meter_level, 0.0,
            "solo-suppressed row silent"
        );
    }

    #[test]
    fn mixer_level_helpers_sum_overlap_and_boundaries() {
        // T2284 pure helpers: boundaries read silence, overlapping
        // clips on one row sum and clamp at full scale, inaudible
        // rows read 0.0.
        let clip = timeline::TimelineClip::new(1, 2.0, 4.0, "a", egui::Color32::RED)
            .with_peaks(vec![0.0, 0.5, 1.0, 0.25]);
        assert_eq!(NativeEditorApp::timeline_clip_level_at(&clip, 1.99), 0.0);
        assert_eq!(NativeEditorApp::timeline_clip_level_at(&clip, 2.0), 0.0);
        assert_eq!(NativeEditorApp::timeline_clip_level_at(&clip, 3.5), 0.5);
        assert_eq!(NativeEditorApp::timeline_clip_level_at(&clip, 6.0), 0.0);
        assert_eq!(NativeEditorApp::timeline_clip_level_at(&clip, f64::NAN), 0.0);

        let no_peaks =
            timeline::TimelineClip::new(1, 2.0, 4.0, "b", egui::Color32::RED);
        assert_eq!(
            NativeEditorApp::timeline_clip_level_at(&no_peaks, 3.5),
            0.0,
            "no peaks -> silence"
        );

        let overlap = timeline::TimelineClip::new(1, 2.0, 4.0, "c", egui::Color32::RED)
            .with_peaks(vec![0.0, 0.8, 0.8, 0.8]);
        let clips = vec![clip, overlap];
        // Bucket 1: 0.5 + 0.8 sums past full scale -> clamped 1.0.
        assert_eq!(
            NativeEditorApp::mixer_levels_at_playhead(&clips, &[1], &[true], 3.5),
            vec![1.0]
        );
        assert_eq!(
            NativeEditorApp::mixer_levels_at_playhead(&clips, &[1], &[false], 3.5),
            vec![0.0],
            "inaudible row reads silence"
        );
        assert_eq!(
            NativeEditorApp::mixer_levels_at_playhead(&clips, &[9], &[true], 3.5),
            vec![0.0],
            "no clip on the row's track -> silence"
        );
    }

    /// Blank app rebuilt from the vertical default project (T1825):
    /// model `tracks[0]` is Video and `tracks[1]` is Audio, so the
    /// mixer has exactly one row (row 0) bound to model track 1 —
    /// the fixture that exposes the audio-only mixer-index trap.
    fn app_with_header_tracks() -> NativeEditorApp {
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        let state = welcome::DefaultProjectState::new(welcome::NewProjectSpec::vertical());
        let file = minimal_project_file(&state);
        app.project_file = Some(file);
        app.rebuild_from_project();
        app
    }

    fn model_track<'a>(app: &'a NativeEditorApp, idx: usize) -> &'a model::Track {
        &app.project_file
            .as_ref()
            .expect("typed project")
            .project
            .timeline
            .tracks[idx]
    }

    #[test]
    fn header_mute_toggle_syncs_model_and_mixer_row_and_dirties() {
        // AUDIT-TIMELINE-34 G1: the widget toggles its own state
        // first (as `timeline_ui_readonly` does), then the factored
        // handler fn mirrors the press into model + mixer row.
        let mut app = app_with_header_tracks();
        assert!(!app.dirty, "rebuild starts clean");
        assert_eq!(app.mixer_bindings.len(), 1);
        assert_eq!(
            app.mixer_bindings[0].track_index, 1,
            "the sole audio-only mixer row maps back to model track 1"
        );
        // In-progress mixer edits a wholesale mixer rebuild would
        // clobber (fader position + expanded automation lane, T1735).
        app.mixer_state.tracks[0].gain_db = -3.5;
        app.mixer_state.set_automation_expanded(0, true);

        assert!(app
            .timeline
            .toggle_track_header_button(1, timeline::TrackHeaderButton::Mute));
        let press = timeline::TrackHeaderPress {
            track: 1,
            button: timeline::TrackHeaderButton::Mute,
        };
        assert!(
            app.sync_track_header_to_model(press),
            "first sync changes the model"
        );
        assert!(app.dirty, "model change must mark dirty (after the write)");
        assert!(model_track(&app, 1).muted);
        assert!(!model_track(&app, 0).muted, "other track untouched");
        assert!(
            app.mixer_state.tracks[0].muted,
            "mixer row 0 mirrors model track 1"
        );
        assert_eq!(
            app.mixer_state.tracks[0].gain_db, -3.5,
            "targeted resync leaves the fader alone"
        );
        assert!(
            app.mixer_state.automation_expanded_for(0),
            "targeted resync leaves automation UI state alone"
        );

        // Idempotent: unchanged widget state again -> no change.
        app.dirty = false;
        assert!(!app.sync_track_header_to_model(press));
        assert!(!app.dirty, "no model change, no dirty");

        // Toggling back off syncs `false` and dirties again.
        assert!(!app
            .timeline
            .toggle_track_header_button(1, timeline::TrackHeaderButton::Mute));
        assert!(app.sync_track_header_to_model(press));
        assert!(app.dirty);
        assert!(!model_track(&app, 1).muted);
        assert!(!app.mixer_state.tracks[0].muted);
    }

    #[test]
    fn header_solo_eye_lock_sync_model_fields() {
        // AUDIT-TIMELINE-34 G1: Solo/Eye/Lock payload mapping.
        let mut app = app_with_header_tracks();

        // Solo on the audio track (model idx 1 -> mixer row 0).
        app.timeline
            .toggle_track_header_button(1, timeline::TrackHeaderButton::Solo);
        assert!(app.sync_track_header_to_model(timeline::TrackHeaderPress {
            track: 1,
            button: timeline::TrackHeaderButton::Solo,
        }));
        assert!(model_track(&app, 1).solo);
        assert!(app.mixer_state.tracks[0].soloed);
        assert_eq!(
            model_track(&app, 1).solo_safe,
            None,
            "the header has no solo-safe toggle; it stays untouched"
        );

        // Eye off -> `hidden` on that model track only.
        app.dirty = false;
        app.timeline
            .toggle_track_header_button(1, timeline::TrackHeaderButton::Eye);
        assert!(app.sync_track_header_to_model(timeline::TrackHeaderPress {
            track: 1,
            button: timeline::TrackHeaderButton::Eye,
        }));
        assert!(app.dirty);
        assert!(model_track(&app, 1).hidden);
        assert!(!model_track(&app, 0).hidden);

        // Lock -> `locked` (the model field beside the widget map
        // T1767 gates edits on).
        app.dirty = false;
        app.timeline
            .toggle_track_header_button(1, timeline::TrackHeaderButton::Lock);
        assert!(app.sync_track_header_to_model(timeline::TrackHeaderPress {
            track: 1,
            button: timeline::TrackHeaderButton::Lock,
        }));
        assert!(app.dirty);
        assert!(model_track(&app, 1).locked);
        assert!(!model_track(&app, 0).locked);

        // Video track 0 has no mixer row: its model flags still
        // sync, and mixer row 0 (model track 1) must NOT be
        // mistaken for timeline track 0.
        app.dirty = false;
        app.timeline
            .toggle_track_header_button(0, timeline::TrackHeaderButton::Mute);
        assert!(app.sync_track_header_to_model(timeline::TrackHeaderPress {
            track: 0,
            button: timeline::TrackHeaderButton::Mute,
        }));
        assert!(app.dirty);
        assert!(model_track(&app, 0).muted);
        assert_eq!(app.mixer_state.tracks.len(), 1);
        assert!(
            !app.mixer_state.tracks[0].muted,
            "mixer row 0 belongs to track 1, not track 0"
        );
    }

    #[test]
    fn header_sync_oob_or_no_project_is_noop() {
        // AUDIT-TIMELINE-34 G1 bounds: no typed project at all.
        let mut bare = NativeEditorApp::blank(settings::Settings::default());
        bare.timeline
            .toggle_track_header_button(0, timeline::TrackHeaderButton::Mute);
        assert!(!bare.sync_track_header_to_model(timeline::TrackHeaderPress {
            track: 0,
            button: timeline::TrackHeaderButton::Mute,
        }));
        assert!(!bare.dirty);

        // Out-of-bounds timeline index against a real project.
        let mut app = app_with_header_tracks();
        app.timeline
            .toggle_track_header_button(99, timeline::TrackHeaderButton::Mute);
        assert!(!app.sync_track_header_to_model(timeline::TrackHeaderPress {
            track: 99,
            button: timeline::TrackHeaderButton::Mute,
        }));
        assert!(!app.dirty);
        assert!(
            app.project_file
                .as_ref()
                .expect("typed project")
                .project
                .timeline
                .tracks
                .iter()
                .all(|track| !track.muted && !track.solo && !track.hidden && !track.locked),
            "OOB sync touches no model track"
        );
    }

    /// One `model::Keyframe` literal for the keyframe tests below.
    fn test_keyframe(id: &str, time: f64, property: &str, value: f64) -> model::Keyframe {
        model::Keyframe {
            id: id.to_string(),
            time,
            property: property.to_string(),
            value: serde_json::json!(value),
            easing: "linear".to_string(),
            bezier_handles: None,
            roving: None,
            interpolation_in: None,
            interpolation_out: None,
            spatial_mode: None,
            spatial_in: None,
            spatial_out: None,
            extra: BTreeMap::new(),
        }
    }

    /// Blank app whose typed project has one track clip (`clip-kf`,
    /// 0..4s) carrying `keyframes`.
    fn app_with_keyframed_clip(keyframes: Vec<model::Keyframe>) -> NativeEditorApp {
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        let state = welcome::DefaultProjectState::new(welcome::NewProjectSpec::vertical());
        let mut file = minimal_project_file(&state);
        let track_id = file.project.timeline.tracks[0].id.clone();
        let mut clip = model_clip_for_pool(
            "clip-kf".to_string(),
            "media-1".to_string(),
            track_id,
            "KF".to_string(),
            0.0,
            4.0,
        );
        clip.keyframes = keyframes;
        file.project.timeline.tracks[0].clips.push(clip);
        app.project_file = Some(file);
        app
    }

    #[test]
    fn rebuild_seeds_mirror_keyframe_secs_from_model_lanes() {
        let mut app = app_with_keyframed_clip(vec![
            test_keyframe("op1", 1.5, "opacity", 0.9),
            test_keyframe("vo1", 0.5, "volume", 0.6),
            // Same time on another lane: the union dedupes it.
            test_keyframe("px1", 1.5, "position.x", 3.0),
        ]);
        app.rebuild_from_project();
        assert_eq!(app.timeline_clips.len(), 1);
        assert_eq!(
            app.timeline_clips[0].keyframe_secs,
            vec![0.5, 1.5],
            "sorted deduped union of model lane times seeds the mirror"
        );
    }

    #[test]
    fn sync_typed_writes_mirror_keyframe_edits_back_to_model_lanes() {
        let op0 = test_keyframe("op0", 0.0, "opacity", 0.0);
        let op2 = test_keyframe("op2", 2.0, "opacity", 1.0);
        let mut app = app_with_keyframed_clip(vec![
            op0.clone(),
            test_keyframe("op1", 1.0, "opacity", 0.5),
            test_keyframe("vo1", 1.0, "volume", 0.6),
            op2.clone(),
        ]);
        app.rebuild_from_project();
        assert_eq!(app.timeline_clips[0].keyframe_secs, vec![0.0, 1.0, 2.0]);

        // Panel-style bare-secs edit: delete 1.0, add 1.5.
        app.timeline_clips[0].keyframe_secs = vec![0.0, 1.5, 2.0];
        app.sync_typed_from_mirror();

        let model_clip = &app
            .project_file
            .as_ref()
            .expect("typed project")
            .project
            .timeline
            .tracks[0].clips[0];
        assert_eq!(
            crate::keyframes::derived_keyframe_secs_from_model(&model_clip.keyframes),
            vec![0.0, 1.5, 2.0],
            "model lanes now derive the edited mirror secs"
        );
        assert!(
            model_clip.keyframes.iter().all(|key| key.time != 1.0),
            "deleted time removes every lane key at that time"
        );
        assert!(
            model_clip.keyframes.contains(&op0),
            "untouched key preserved verbatim"
        );
        assert!(
            model_clip.keyframes.contains(&op2),
            "untouched key preserved verbatim"
        );
        let seeded = model_clip
            .keyframes
            .iter()
            .find(|key| key.property == "opacity" && key.time == 1.5)
            .expect("added time seeds the existing opacity lane");
        assert_eq!(
            seeded.value,
            serde_json::json!(0.75),
            "seed lies on the existing 0->1 linear segment"
        );
        assert!(
            seeded.id.starts_with("clip-kf-keyframe-opacity-"),
            "minted id names clip/property/time: {}",
            seeded.id
        );
    }

    #[test]
    fn sync_typed_skips_keyframe_writeback_for_shared_model_id() {
        // Split/duplicate/freeze clones share one model_clip_id; their
        // rebased bare secs must not be replayed as edits to the one
        // model clip (here the second clone's empty secs would
        // otherwise delete the lane).
        let mut app = app_with_keyframed_clip(vec![test_keyframe("op1", 1.0, "opacity", 0.5)]);
        let mut media = |secs: Vec<f32>| {
            app.timeline_clips.push(
                timeline::TimelineClip::new(0, 0.0, 4.0, "KF", egui::Color32::RED)
                    .with_keyframes(secs),
            );
            app.clip_media.push(ClipMediaRef {
                model_clip_id: Some("clip-kf".to_string()),
                model_media_id: None,
                path: None,
                kind: inspector::ClipKind::Video,
                text_id: None,
            });
        };
        media(vec![1.0]);
        media(Vec::new());
        app.sync_typed_from_mirror();
        let model_clip = &app
            .project_file
            .as_ref()
            .expect("typed project")
            .project
            .timeline
            .tracks[0].clips[0];
        assert_eq!(
            crate::keyframes::derived_keyframe_secs_from_model(&model_clip.keyframes),
            vec![1.0],
            "shared model id: lanes left untouched"
        );
    }

    #[test]
    fn rebuild_snapshots_shape_overlays_via_shapes_mapper() {
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        let state = welcome::DefaultProjectState::new(welcome::NewProjectSpec::vertical());
        let mut file = minimal_project_file(&state);
        let overlay = crate::shapes::ShapeOverlayClip {
            id: "shape-1".to_string(),
            ..Default::default()
        };
        let mut shape = crate::shapes::overlay_clip_to_model(&overlay, "track-1");
        // Legacy panel defaults: unit scale centred on the frame.
        shape.transform.position = model::Point { x: 0.5, y: 0.5 };
        shape.transform.scale = model::Point { x: 1.0, y: 1.0 };
        shape.transform.anchor = model::Point { x: 0.5, y: 0.5 };
        file.project.shape_clips = Some(vec![shape]);
        app.project_file = Some(file);
        app.rebuild_from_project();
        assert_eq!(app.shape_overlay_clips.len(), 1);
        assert_eq!(app.shape_overlay_clips[0].id, "shape-1");
        assert_eq!(
            app.shape_overlay_clips[0].rect_frac,
            [0.0, 0.0, 1.0, 1.0],
            "legacy unit-scale clip snapshots full-frame (T1211 pin)"
        );
    }

    #[test]
    fn voiceover_window_closed_keeps_last_probed_backend_flag() {
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        assert!(!app.voiceover_open);
        app.voiceover.backend_wired = true; // sentinel: last probed value
        app.voiceover_window(&egui::Context::default());
        assert!(
            app.voiceover.backend_wired,
            "closed window must not re-probe or overwrite the cached flag"
        );
    }

    #[test]
    fn transcription_supported_rejects_reversed_sped_and_frozen() {
        assert!(transcription_supported(None, 1.0, false, false));
        assert!(transcription_supported(Some(1.0), 1.0, false, false));
        assert!(!transcription_supported(Some(1.0), 1.0, true, false));
        assert!(!transcription_supported(Some(2.0), 1.0, false, false));
        assert!(!transcription_supported(Some(1.0), 0.5, false, false));
        assert!(!transcription_supported(None, 1.0, false, true));
    }

    #[test]
    fn whisper_decode_budget_scaled_table_and_override_replacement() {
        // T1643 (§5, no override): 3 h -> 30 + 360 = 390 s; 1 h ->
        // 30 + 120 = 150 s; 7.5 s clip -> 30.25 s (binary-exact
        // fractions keep the short-clip assertion exact).
        assert_eq!(
            whisper_decode_budget_with(Some(10800.0), None),
            Duration::from_secs(390)
        );
        assert_eq!(
            whisper_decode_budget_with(Some(3600.0), None),
            Duration::from_secs(150)
        );
        assert_eq!(
            whisper_decode_budget_with(Some(7.5), None),
            Duration::from_secs(30) + Duration::from_millis(250)
        );
        // Unknown / non-finite / non-positive durations yield the cap
        // (§3.2).
        for unknown in [
            None,
            Some(0.0),
            Some(-1.0),
            Some(f64::NAN),
            Some(f64::INFINITY),
            Some(1.0e18),
        ] {
            assert_eq!(
                whisper_decode_budget_with(unknown, None),
                Duration::from_secs(1800),
                "media={unknown:?}"
            );
        }
        // §3.4 override replaces the computed budget outright, in both
        // directions, and over the unknown-duration cap too.
        assert_eq!(
            whisper_decode_budget_with(Some(3600.0), Some(Duration::from_secs(3600))),
            Duration::from_secs(3600)
        );
        assert_eq!(
            whisper_decode_budget_with(Some(3600.0), Some(Duration::from_secs(5))),
            Duration::from_secs(5)
        );
        assert_eq!(
            whisper_decode_budget_with(None, Some(Duration::from_secs(5))),
            Duration::from_secs(5)
        );
        // House constants (§4.3), pinned through the app-local core.
        assert_eq!(
            editor_core::ffmpeg::DECODE_BASE_TIMEOUT,
            Duration::from_secs(30)
        );
        assert_eq!(
            editor_core::ffmpeg::DECODE_PER_MEDIA_MINUTE,
            Duration::from_secs(2)
        );
        assert_eq!(
            editor_core::ffmpeg::DECODE_TIMEOUT_CAP,
            Duration::from_secs(1800)
        );
    }

    #[test]
    fn transcribe_span_duration_opt_derives_clip_span() {
        let source = TranscribeSource {
            path: PathBuf::from("clip.mov"),
            in_point_sec: 10.0,
            source_out_sec: 70.0,
            timeline_start_sec: 5.0,
        };
        assert_eq!(transcribe_span_duration_opt(&source), Some(60.0));
        let degenerate = TranscribeSource {
            source_out_sec: 10.0,
            ..source.clone()
        };
        assert_eq!(transcribe_span_duration_opt(&degenerate), None);
        let nan = TranscribeSource {
            source_out_sec: f64::NAN,
            ..source
        };
        assert_eq!(transcribe_span_duration_opt(&nan), None);
    }

    #[test]
    fn transcribe_source_without_selection_is_audio_missing() {
        let app = NativeEditorApp::blank(settings::Settings::default());
        let err = app.transcribe_source().unwrap_err();
        assert!(matches!(
            err,
            crate::transcript::TranscribeError::AudioMissing(_)
        ));
        assert_eq!(err.code(), "audio-missing");
    }

    #[test]
    fn start_transcribe_worker_speed_guard_errors_without_spawn() {
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        let path = std::env::temp_dir().join(format!(
            "openreel-t1485-guard-{}-{}.bin",
            std::process::id(),
            TRANSCRIBE_WAV_COUNTER.load(std::sync::atomic::Ordering::SeqCst)
        ));
        std::fs::write(&path, b"x").expect("temp source file");
        app.timeline_clips.push(timeline::TimelineClip::new(
            0,
            0.0,
            5.0,
            "clip",
            color_for_kind(inspector::ClipKind::Video),
        ));
        app.timeline_clips[0].speed_rate = 2.0; // sped-up mirror clip
        app.clip_media.push(ClipMediaRef {
            model_clip_id: None,
            model_media_id: None,
            path: Some(path.clone()),
            kind: inspector::ClipKind::Video,
            text_id: None,
        });
        app.selected_clip = Some(0);
        app.transcript_panel.transcribe_pending = true;
        app.start_transcribe_worker();
        assert!(!app.transcript_panel.transcribe_pending);
        assert!(app.transcribe_rx.is_none(), "guard must not spawn a worker");
        assert!(
            app.transcript_panel
                .transcribe_error
                .as_deref()
                .is_some_and(|e| e.contains("not supported")),
            "error: {:?}",
            app.transcript_panel.transcribe_error
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn poll_transcribe_applies_segments_and_clears_pending() {
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        // T1732 seeding: a stale captions cue + selection that the
        // auto-captions write-back must REPLACE (not append to), with
        // the selection cleared and the `changed` write-back flag set.
        app.captions_panel.cues = vec![crate::captions::CaptionCueView::new(
            9.0,
            10.0,
            "stale caption",
            Some("Ada".to_string()),
        )];
        app.captions_panel.selected = Some(0);
        assert!(!app.captions_panel.changed);
        let (tx, rx) = std::sync::mpsc::channel::<Result<
            Vec<crate::whisper_sidecar::SegmentWithWords>,
            crate::transcript::TranscribeError,
        >>();
        let segment = crate::transcript::TranscriptSegment::new(1.0, 2.0, "hello", None)
            .expect("valid segment");
        tx.send(Ok(vec![crate::whisper_sidecar::SegmentWithWords::new(
            segment,
            vec![("hello".to_string(), 1.0, 2.0)],
        )]))
        .expect("send result");
        app.transcribe_rx = Some(rx);
        app.transcript_panel.transcribe_pending = true;
        app.poll_transcribe(&egui::Context::default());
        assert!(!app.transcript_panel.transcribe_pending);
        assert!(app.transcribe_rx.is_none());
        assert_eq!(app.transcript_panel.cues.len(), 1);
        assert!(app.transcript_panel.transcribe_error.is_none());
        // T1732: captions replaced with the generated cue (same span /
        // text / speaker as the segment), selection cleared for the
        // replaced list, `changed` set for the existing captions
        // write-back, and the status line reports the generation.
        assert_eq!(app.captions_panel.cues.len(), 1);
        let caption = &app.captions_panel.cues[0];
        assert_eq!(caption.start_sec, 1.0);
        assert_eq!(caption.end_sec, 2.0);
        assert_eq!(caption.text, "hello");
        assert_eq!(caption.speaker, None);
        assert_eq!(app.captions_panel.selected, None);
        assert!(app.captions_panel.changed);
        assert_eq!(app.status_line, "Generated 1 captions");
        // T2179: measured words retained (cue order) for the
        // captions write-back; the plain segment above still fed
        // the transcript panel unchanged.
        let pending = app
            .pending_word_segments
            .as_ref()
            .expect("measured words retained for write-back");
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].segment.text, "hello");
        assert_eq!(pending[0].words, vec![("hello".to_string(), 1.0, 2.0)]);
    }

    #[test]
    fn poll_transcribe_empty_segments_leave_captions_unchanged() {
        // T1732: an empty worker result generates no captions, so the
        // captions panel (cues, selection, changed flag) and the app
        // status line are untouched, and the transcript panel's
        // existing message path is preserved.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        app.captions_panel.cues = vec![crate::captions::CaptionCueView::new(
            9.0,
            10.0,
            "keep me",
            None,
        )];
        app.captions_panel.selected = Some(0);
        app.status_line = "previous status".to_string();
        let (tx, rx) = std::sync::mpsc::channel::<Result<
            Vec<crate::whisper_sidecar::SegmentWithWords>,
            crate::transcript::TranscribeError,
        >>();
        tx.send(Ok(vec![])).expect("send result");
        app.transcribe_rx = Some(rx);
        app.transcript_panel.transcribe_pending = true;
        app.poll_transcribe(&egui::Context::default());
        assert!(!app.transcript_panel.transcribe_pending);
        assert!(app.transcript_panel.cues.is_empty());
        assert_eq!(app.captions_panel.cues.len(), 1);
        assert_eq!(app.captions_panel.cues[0].text, "keep me");
        assert_eq!(app.captions_panel.selected, Some(0));
        assert!(!app.captions_panel.changed);
        assert_eq!(app.status_line, "previous status");
        // T2179: nothing generated, so no measured words retained.
        assert!(app.pending_word_segments.is_none());
    }

    #[test]
    fn poll_transcribe_error_preserves_cues_and_surfaces_verbatim() {
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        let (tx, rx) = std::sync::mpsc::channel::<Result<
            Vec<crate::whisper_sidecar::SegmentWithWords>,
            crate::transcript::TranscribeError,
        >>();
        tx.send(Err(crate::transcript::TranscribeError::ModelMissing(
            "Whisper model file not found: /nope.bin".into(),
        )))
        .expect("send result");
        app.transcribe_rx = Some(rx);
        app.transcript_panel.transcribe_pending = true;
        app.poll_transcribe(&egui::Context::default());
        assert!(!app.transcript_panel.transcribe_pending);
        assert!(app.transcript_panel.cues.is_empty());
        assert!(
            app.transcript_panel
                .transcribe_error
                .as_deref()
                .is_some_and(|e| e.contains("Whisper model file not found")),
            "error: {:?}",
            app.transcript_panel.transcribe_error
        );
        // T2179: an error retains no measured words.
        assert!(app.pending_word_segments.is_none());
    }

    #[test]
    fn clamp_shift_segments_with_words_clamps_shifts_and_preserves_pairing() {
        // T2179 worker placement: segment clamp/drop semantics come
        // from the public plain-segment helpers (one-element vecs);
        // words clamp to the same source span, shift by the same
        // offset, and drop when degenerate after either step. All
        // times are dyadic fractions, so equality is exact.
        let entry = |start: f64,
                     end: f64,
                     text: &str,
                     words: Vec<(&str, f64, f64)>|
         -> crate::whisper_sidecar::SegmentWithWords {
            crate::whisper_sidecar::SegmentWithWords::new(
                crate::transcript::TranscriptSegment::new(start, end, text, None)
                    .expect("valid segment"),
                words
                    .into_iter()
                    .map(|(text, start_sec, end_sec)| (text.to_string(), start_sec, end_sec))
                    .collect(),
            )
        };
        let placed = clamp_shift_segments_with_words(
            vec![
                entry(
                    0.5,
                    2.5,
                    "hello world",
                    vec![
                        ("before", 0.0, 0.875), // wholly before span -> drop
                        ("hello", 0.75, 1.5),   // straddles in-point -> clamp
                        ("world", 1.5, 2.75),   // straddles out-point -> clamp
                        ("after", 2.25, 3.0),   // wholly after span -> drop
                    ],
                ),
                entry(3.0, 4.0, "outside", vec![("outside", 3.0, 4.0)]),
                entry(1.25, 1.75, "inside", vec![("inside", 1.25, 1.75)]),
            ],
            1.0,
            2.0,
            10.0,
        );
        assert_eq!(placed.len(), 2, "outside segment drops with its words");
        // Straddler: segment clamped to the span, then shifted.
        assert_eq!(placed[0].segment.start_sec, 11.0);
        assert_eq!(placed[0].segment.end_sec, 12.0);
        assert_eq!(placed[0].segment.text, "hello world");
        assert_eq!(
            placed[0].words,
            vec![
                ("hello".to_string(), 11.0, 11.5),
                ("world".to_string(), 11.5, 12.0),
            ]
        );
        assert_eq!(placed[1].segment.start_sec, 11.25);
        assert_eq!(placed[1].segment.end_sec, 11.75);
        assert_eq!(
            placed[1].words,
            vec![("inside".to_string(), 11.25, 11.75)]
        );
    }

    #[test]
    fn poll_transcribe_then_captions_writeback_attaches_measured_words_to_model() {
        // T2179 path (b) end-to-end: worker payload (out of order)
        // -> poll retains words in cue order -> captions write-back
        // attaches them to `project.timeline.subtitles` by index
        // and consumes the retention. Times are dyadic, exact.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        let state =
            welcome::DefaultProjectState::new(welcome::NewProjectSpec::vertical());
        app.project_file = Some(minimal_project_file(&state));
        let (tx, rx) = std::sync::mpsc::channel::<Result<
            Vec<crate::whisper_sidecar::SegmentWithWords>,
            crate::transcript::TranscribeError,
        >>();
        let entry = |start: f64,
                     end: f64,
                     text: &str,
                     words: Vec<(&str, f64, f64)>|
         -> crate::whisper_sidecar::SegmentWithWords {
            crate::whisper_sidecar::SegmentWithWords::new(
                crate::transcript::TranscriptSegment::new(start, end, text, None)
                    .expect("valid segment"),
                words
                    .into_iter()
                    .map(|(text, start_sec, end_sec)| (text.to_string(), start_sec, end_sec))
                    .collect(),
            )
        };
        // Deliberately out of order: cue-order retention must pair
        // index 0 with the earlier segment, not input order.
        tx.send(Ok(vec![
            entry(
                3.0,
                4.0,
                "second",
                vec![("second", 3.0, 3.5), ("cue", 3.5, 4.0)],
            ),
            entry(
                1.0,
                2.0,
                "first",
                vec![("first", 1.0, 1.5), ("words", 1.5, 2.0)],
            ),
        ]))
        .expect("send result");
        app.transcribe_rx = Some(rx);
        app.transcript_panel.transcribe_pending = true;
        app.poll_transcribe(&egui::Context::default());
        // Plain-segment path preserved + captions replaced in cue
        // (sorted) order, measured words retained in the same order.
        assert_eq!(app.transcript_panel.cues.len(), 2);
        assert_eq!(app.captions_panel.cues.len(), 2);
        assert_eq!(app.captions_panel.cues[0].text, "first");
        assert_eq!(app.captions_panel.cues[1].text, "second");
        let pending = app
            .pending_word_segments
            .as_ref()
            .expect("measured words retained until write-back");
        assert_eq!(pending.len(), 2);
        assert_eq!(pending[0].segment.text, "first");
        assert_eq!(pending[1].segment.text, "second");
        // Captions write-back: words land on the model subtitles.
        app.captions_open = true;
        let ctx = egui::Context::default();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            },
            |ctx| app.captions_window(ctx),
        );
        assert!(app.dirty, "caption write-back must dirty");
        assert!(
            app.pending_word_segments.is_none(),
            "retained words consumed at write-back"
        );
        let file = app.project_file.as_ref().expect("typed project");
        let subtitles = &file.project.timeline.subtitles;
        assert_eq!(subtitles.len(), 2);
        assert_eq!(subtitles[0].text, "first");
        let first_words = subtitles[0].words.as_ref().expect("measured words attached");
        assert_eq!(first_words.len(), 2);
        assert_eq!(first_words[0].text, "first");
        assert_eq!(first_words[0].start_time, 1.0);
        assert_eq!(first_words[0].end_time, 1.5);
        assert_eq!(first_words[1].text, "words");
        assert_eq!(first_words[1].start_time, 1.5);
        assert_eq!(first_words[1].end_time, 2.0);
        assert_eq!(subtitles[1].text, "second");
        let second_words = subtitles[1].words.as_ref().expect("measured words attached");
        assert_eq!(second_words.len(), 2);
        assert_eq!(second_words[0].text, "second");
        assert_eq!(second_words[0].start_time, 3.0);
        assert_eq!(second_words[0].end_time, 3.5);
        assert_eq!(second_words[1].text, "cue");
        assert_eq!(second_words[1].start_time, 3.5);
        assert_eq!(second_words[1].end_time, 4.0);
    }

    #[test]
    fn poll_transcribe_retranscribe_replaces_transcript_and_model_not_appends() {
        // T2228 (T2207 audit #2): a re-transcription REPLACES the
        // transcript cues with the new generation (mirroring the
        // captions REPLACE), and the generated cues reach the typed
        // model immediately in the poll arm — while the latched
        // `changed` + retained measured words still feed the
        // captions-window write-back exactly once. An empty result
        // afterwards preserves the panels and the retention.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        let state =
            welcome::DefaultProjectState::new(welcome::NewProjectSpec::vertical());
        app.project_file = Some(minimal_project_file(&state));
        // Stale seed in all three places (both panels + model).
        app.transcript_panel = crate::transcript::TranscriptPanelState::new(vec![
            crate::transcript::TranscriptCueView::new(
                "old-1",
                9.0,
                10.0,
                "stale one",
                None,
                vec![],
            ),
            crate::transcript::TranscriptCueView::new(
                "old-2",
                10.0,
                11.0,
                "stale two",
                None,
                vec![],
            ),
        ]);
        app.captions_panel.cues = vec![crate::captions::CaptionCueView::new(
            9.0,
            10.0,
            "stale one",
            None,
        )];
        let mut old = crate::captions::CaptionCueView::new(9.0, 10.0, "old model", None)
            .to_model();
        old.id = "old-1".to_string();
        app.project_file
            .as_mut()
            .expect("typed project")
            .project
            .timeline
            .subtitles
            .push(old);

        fn send_poll(
            app: &mut NativeEditorApp,
            payload: Vec<crate::whisper_sidecar::SegmentWithWords>,
        ) {
            let (tx, rx) = std::sync::mpsc::channel::<Result<
                Vec<crate::whisper_sidecar::SegmentWithWords>,
                crate::transcript::TranscribeError,
            >>();
            tx.send(Ok(payload)).expect("send result");
            app.transcribe_rx = Some(rx);
            app.transcript_panel.transcribe_pending = true;
            app.poll_transcribe(&egui::Context::default());
        }
        let entry = |start: f64, end: f64, text: &str| {
            crate::whisper_sidecar::SegmentWithWords::new(
                crate::transcript::TranscriptSegment::new(start, end, text, None)
                    .expect("valid segment"),
                vec![(text.to_string(), start, end)],
            )
        };

        // First generation replaces the stale seed everywhere.
        send_poll(&mut app, vec![entry(1.0, 2.0, "fresh")]);
        assert_eq!(app.transcript_panel.cues.len(), 1);
        assert_eq!(app.transcript_panel.cues[0].text, "fresh");
        assert_eq!(app.captions_panel.cues.len(), 1);
        assert_eq!(app.captions_panel.cues[0].text, "fresh");
        assert!(app.captions_panel.changed, "captions signal latched");
        let file = app.project_file.as_ref().expect("typed project");
        assert_eq!(file.project.timeline.subtitles.len(), 1);
        assert_eq!(file.project.timeline.subtitles[0].text, "fresh");
        assert_eq!(
            app.pending_word_segments.as_ref().map(|p| p.len()),
            Some(1),
            "measured words retained for the captions write-back"
        );

        // Second generation replaces again — never appends.
        send_poll(&mut app, vec![entry(3.0, 4.0, "second gen")]);
        assert_eq!(app.transcript_panel.cues.len(), 1);
        assert_eq!(app.transcript_panel.cues[0].text, "second gen");
        assert_eq!(app.transcript_panel.cues[0].start_sec, 3.0);
        assert_eq!(app.captions_panel.cues.len(), 1);
        assert_eq!(app.captions_panel.cues[0].text, "second gen");
        let file = app.project_file.as_ref().expect("typed project");
        assert_eq!(file.project.timeline.subtitles.len(), 1);
        assert_eq!(file.project.timeline.subtitles[0].text, "second gen");

        // Empty result: panels, model, and retention preserved.
        send_poll(&mut app, vec![]);
        assert_eq!(app.transcript_panel.cues.len(), 1);
        assert_eq!(app.transcript_panel.cues[0].text, "second gen");
        assert_eq!(app.captions_panel.cues[0].text, "second gen");
        assert!(app.pending_word_segments.is_some());
    }

    #[test]
    fn import_captions_from_path_replaces_cues_clears_words_and_applies_to_model() {
        // T2250 (MIGRATION 3.8.6 / audit T2207 #4): a manual file
        // import REPLACES the panel cues (dispatch via
        // `cues_from_file`), latches `changed` for the existing
        // captions write-back, and clears retained transcription
        // words (they do not match the imported cues); the model
        // then receives the imported cues through the existing
        // `captions_window` run, exactly like a poll_transcribe
        // replacement. Temp-dir pattern mirrors the queue_path
        // persistence test above.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        // `blank` seeds the export format SRT (T2250 default).
        assert_eq!(
            app.captions_export_format,
            crate::captions::CaptionFileFormat::Srt
        );
        let state =
            welcome::DefaultProjectState::new(welcome::NewProjectSpec::vertical());
        app.project_file = Some(minimal_project_file(&state));
        // Stale seed: panel cue + selection + retained words + one
        // old model subtitle, all to be replaced/cleared.
        app.captions_panel.cues = vec![crate::captions::CaptionCueView::new(
            9.0,
            10.0,
            "stale caption",
            Some("Ada".to_string()),
        )];
        app.captions_panel.selected = Some(0);
        app.pending_word_segments = Some(vec![
            crate::whisper_sidecar::SegmentWithWords::new(
                crate::transcript::TranscriptSegment::new(9.0, 10.0, "stale caption", None)
                    .expect("valid segment"),
                vec![("stale".to_string(), 9.0, 9.5)],
            ),
        ]);
        let mut old =
            crate::captions::CaptionCueView::new(9.0, 10.0, "old model", None).to_model();
        old.id = "old-1".to_string();
        app.project_file
            .as_mut()
            .expect("typed project")
            .project
            .timeline
            .subtitles
            .push(old);

        let dir = std::env::temp_dir().join(format!(
            "openreel-t2250-captions-import-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("imported.srt");
        std::fs::write(
            &path,
            "1\n00:00:01,000 --> 00:00:02,000\nHello imported\n\n\
             2\n00:00:03,000 --> 00:00:04,500\nSecond imported\n",
        )
        .expect("write temp SRT");

        app.import_captions_from_path(&path)
            .expect("import succeeds");
        assert_eq!(app.captions_panel.cues.len(), 2);
        assert_eq!(app.captions_panel.cues[0].text, "Hello imported");
        assert_eq!(app.captions_panel.cues[0].start_sec, 1.0);
        assert_eq!(app.captions_panel.cues[0].end_sec, 2.0);
        assert_eq!(app.captions_panel.cues[1].text, "Second imported");
        assert_eq!(app.captions_panel.cues[1].start_sec, 3.0);
        assert_eq!(app.captions_panel.cues[1].end_sec, 4.5);
        assert_eq!(app.captions_panel.selected, None);
        assert!(app.captions_panel.changed, "write-back signal latched");
        assert!(
            app.pending_word_segments.is_none(),
            "stale transcription words must not attach to imported cues"
        );
        assert_eq!(
            app.status_line,
            format!("Imported 2 captions from {}", path.display())
        );

        // Existing window write-back applies the imported cues to
        // the typed model (and consumes the latched signal).
        app.captions_open = true;
        let ctx = egui::Context::default();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            },
            |ctx| app.captions_window(ctx),
        );
        assert!(app.dirty, "caption write-back must dirty");
        assert!(
            !app.captions_panel.changed,
            "changed consumed by write-back"
        );
        assert!(app.pending_word_segments.is_none());
        let file = app.project_file.as_ref().expect("typed project");
        let subtitles = &file.project.timeline.subtitles;
        assert_eq!(subtitles.len(), 2);
        assert_eq!(subtitles[0].text, "Hello imported");
        assert_eq!(subtitles[0].start_time, 1.0);
        assert_eq!(subtitles[0].end_time, 2.0);
        assert_eq!(subtitles[1].text, "Second imported");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn import_captions_from_path_error_preserves_cues_and_surfaces_verbatim() {
        // T2250: a rejected import (TXT is write-only in
        // `cues_from_file`) replaces nothing and the status line
        // carries the loader error verbatim.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        app.captions_panel.cues = vec![crate::captions::CaptionCueView::new(
            9.0,
            10.0,
            "keep me",
            None,
        )];
        app.captions_panel.selected = Some(0);
        app.status_line = "previous status".to_string();

        let dir = std::env::temp_dir().join(format!(
            "openreel-t2250-captions-import-error-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("imported.txt");
        std::fs::write(&path, "[00:00:01] hello\n").expect("write temp TXT");

        let err = app
            .import_captions_from_path(&path)
            .expect_err("txt import is rejected (write-only format)");
        assert_eq!(err, "unsupported caption file extension: txt");
        assert_eq!(app.status_line, err);
        assert_eq!(app.captions_panel.cues.len(), 1);
        assert_eq!(app.captions_panel.cues[0].text, "keep me");
        assert_eq!(app.captions_panel.selected, Some(0));
        assert!(!app.captions_panel.changed);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn captions_export_path_and_default_name_follow_format() {
        // T2250 pure seams: label/extension/default-name per format,
        // and the export path choice (missing extension gains the
        // format's, a mismatched one is replaced, a matching one —
        // any case — is kept verbatim).
        use crate::captions::CaptionFileFormat as Format;
        assert_eq!(NativeEditorApp::captions_export_label(Format::Srt), "SRT");
        assert_eq!(NativeEditorApp::captions_export_label(Format::Vtt), "VTT");
        assert_eq!(NativeEditorApp::captions_export_label(Format::Ass), "ASS");
        assert_eq!(NativeEditorApp::captions_export_label(Format::Txt), "TXT");
        assert_eq!(
            NativeEditorApp::captions_export_extension(Format::Ass),
            "ass"
        );
        assert_eq!(
            NativeEditorApp::captions_export_default_name(Format::Srt),
            "captions.srt"
        );
        assert_eq!(
            NativeEditorApp::captions_export_default_name(Format::Txt),
            "captions.txt"
        );
        assert_eq!(
            NativeEditorApp::captions_export_path_for_format(
                std::path::Path::new("out"),
                Format::Vtt
            ),
            std::path::PathBuf::from("out.vtt")
        );
        assert_eq!(
            NativeEditorApp::captions_export_path_for_format(
                std::path::Path::new("out.srt"),
                Format::Vtt
            ),
            std::path::PathBuf::from("out.vtt")
        );
        assert_eq!(
            NativeEditorApp::captions_export_path_for_format(
                std::path::Path::new("out.VTT"),
                Format::Vtt
            ),
            std::path::PathBuf::from("out.VTT")
        );
        assert_eq!(
            NativeEditorApp::captions_export_path_for_format(
                std::path::Path::new("out.srt"),
                Format::Srt
            ),
            std::path::PathBuf::from("out.srt")
        );
    }

    #[test]
    fn export_captions_to_path_writes_formatted_file_and_reports_errors_verbatim() {
        // T2250: the export helper writes the panel cues in the
        // chosen format at the extension-adjusted path (real file
        // IO in a temp dir, queue_path-test pattern) and reports
        // success / failure on the status line, errors verbatim.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        app.captions_panel.cues = vec![
            crate::captions::CaptionCueView::new(1.0, 2.0, "Hello exported", None),
            crate::captions::CaptionCueView::new(
                3.0,
                4.5,
                "Second exported",
                Some("Ada".to_string()),
            ),
        ];
        let dir = std::env::temp_dir().join(format!(
            "openreel-t2250-captions-export-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");

        // Extension-less pick gains `.srt` and lands a real SRT.
        let picked = dir.join("exported");
        app.export_captions_to_path(&picked, crate::captions::CaptionFileFormat::Srt)
            .expect("SRT export succeeds");
        let written = dir.join("exported.srt");
        let text = std::fs::read_to_string(&written).expect("exported SRT readable");
        assert!(text.contains("Hello exported"), "srt body: {text}");
        assert!(text.contains("-->"), "srt timing arrow: {text}");
        assert_eq!(
            app.status_line,
            format!("Exported 2 captions to {}", written.display())
        );

        // A mismatched `.srt` pick for VTT is re-extensioned.
        app.export_captions_to_path(&written, crate::captions::CaptionFileFormat::Vtt)
            .expect("VTT export succeeds");
        let vtt = std::fs::read_to_string(dir.join("exported.vtt"))
            .expect("exported VTT readable");
        assert!(vtt.contains("WEBVTT"), "vtt header: {vtt}");
        assert!(vtt.contains("Hello exported"), "vtt body: {vtt}");

        // Failure (target is a directory) surfaces verbatim.
        let blocked = dir.join("blocked.srt");
        std::fs::create_dir_all(&blocked).expect("blocked target dir");
        let err = app
            .export_captions_to_path(&blocked, crate::captions::CaptionFileFormat::Srt)
            .expect_err("directory target is rejected");
        assert_eq!(app.status_line, err);
        assert!(err.contains("blocked.srt"), "error names path: {err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn transcript_word_edit_writeback_persists_to_captions_and_model() {
        // T2228 (T2207 audit #1): a word edit in the transcript panel
        // (headless state mutation through the same `edit_word_text`
        // op the render wires) writes back — cue text refreshed from
        // the words, mirrored into the captions panel with `changed`
        // latched, and words+text persisted to the model (per-word
        // `extra` preserved at equal word count) before dirtying. A
        // second call with no diff is a no-op.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        let state =
            welcome::DefaultProjectState::new(welcome::NewProjectSpec::vertical());
        app.project_file = Some(minimal_project_file(&state));
        let mut subtitle = crate::captions::CaptionCueView::new(
            1.0,
            2.0,
            "hello world",
            Some("Ada".to_string()),
        )
        .to_model();
        subtitle.id = "s1".to_string();
        subtitle.words = Some(vec![
            model::SubtitleWord {
                text: "hello".to_string(),
                start_time: 1.0,
                end_time: 1.5,
                extra: std::collections::BTreeMap::from([(
                    "k".to_string(),
                    serde_json::Value::String("v".to_string()),
                )]),
            },
            model::SubtitleWord {
                text: "world".to_string(),
                start_time: 1.5,
                end_time: 2.0,
                extra: Default::default(),
            },
        ]);
        app.project_file
            .as_mut()
            .expect("typed project")
            .project
            .timeline
            .subtitles
            .push(subtitle);
        let subtitles = app
            .project_file
            .as_ref()
            .expect("typed project")
            .project
            .timeline
            .subtitles
            .clone();
        app.captions_panel = crate::captions::CaptionsPanelState::from_model(&subtitles);
        app.transcript_panel =
            crate::transcript::TranscriptPanelState::from_model(&subtitles);

        let before = app.transcript_panel.cues.clone();
        assert!(crate::transcript::edit_word_text(
            &mut app.transcript_panel.cues[0].words,
            0,
            "hola"
        ));
        assert!(app.write_back_transcript_edits_if_changed(&before));
        assert_eq!(app.transcript_panel.cues[0].text, "hola world");
        assert_eq!(app.captions_panel.cues[0].text, "hola world");
        assert!(app.captions_panel.changed, "captions signal latched");
        assert!(app.dirty, "model write-back must dirty");
        let file = app.project_file.as_ref().expect("typed project");
        let model_sub = &file.project.timeline.subtitles[0];
        assert_eq!(model_sub.text, "hola world");
        let words = model_sub.words.as_ref().expect("model words persisted");
        assert_eq!(words.len(), 2);
        assert_eq!(words[0].text, "hola");
        assert_eq!(words[0].start_time, 1.0);
        assert_eq!(
            words[0].extra.get("k"),
            Some(&serde_json::Value::String("v".to_string())),
            "per-word extra preserved at equal word count"
        );
        assert_eq!(words[1].text, "world");

        // No diff: no mirror, no signal, no dirty signal re-latch.
        app.captions_panel.take_changed();
        let before2 = app.transcript_panel.cues.clone();
        assert!(!app.write_back_transcript_edits_if_changed(&before2));
        assert!(!app.captions_panel.changed);
    }

    #[test]
    fn transitions_writeback_persists_edits_and_skips_materialized_defaults() {
        // T2303 (MIGRATION 3.6.4): a panel edit (here simulated by
        // direct state mutation through the same state ops the
        // render drives) writes back to the typed track — kind +
        // duration upserted, project dirtied — while the render's
        // `sync_cut_count` materialization of a default crossfade
        // for an unset cut is NOT written and does not dirty on its
        // own. A second call with no diff is a no-op.
        fn clip_with_id(id: &str) -> model::Clip {
            let mut clip: model::Clip = serde_json::from_str(
                r#"{"id":"clip-test","mediaId":"media-test","trackId":"track-test","startTime":0,"duration":0,"inPoint":0,"outPoint":0,"transform":{"position":{"x":0.5,"y":0.5},"scale":{"x":1,"y":1},"rotation":0,"anchor":{"x":0.5,"y":0.5},"opacity":1}}"#,
            )
            .expect("minimal clip JSON must parse");
            clip.id = id.to_string();
            clip
        }
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        let state =
            welcome::DefaultProjectState::new(welcome::NewProjectSpec::vertical());
        let mut file = minimal_project_file(&state);
        file.project.timeline.tracks[0].clips = vec![
            clip_with_id("a"),
            clip_with_id("b"),
            clip_with_id("c"),
        ];
        // Stored pair transition at cut 0 (wipe, 0.75s).
        crate::transitions::apply_transition_cuts_to_track(
            &mut file.project.timeline.tracks[0],
            &[(0, crate::transitions::TransitionKind::Wipe, 0.75)],
        );
        app.project_file = Some(file);
        // Seed exactly as rebuild/window seeding does.
        let seeded = {
            let f = app.project_file.as_ref().expect("typed project");
            crate::transitions::seed_transitions_state_from_track_cuts(
                &crate::transitions::transition_cuts_from_track(
                    &f.project.timeline.tracks[0],
                ),
            )
        };
        assert_eq!(
            seeded.get(0),
            Some(crate::transitions::CutTransition::new(
                crate::transitions::TransitionKind::Wipe,
                0.75,
            ))
        );
        app.transitions_state = seeded;
        app.transitions_track = Some(0);

        // Open-panel simulation: snapshot, render materializes the
        // cut-1 default (`sync_cut_count(2)`), user edits cut 0.
        let before = app.transitions_state.cuts.clone();
        app.transitions_state.sync_cut_count(2);
        app.transitions_state.set_cut(
            0,
            crate::transitions::CutTransition::new(
                crate::transitions::TransitionKind::Zoom,
                0.5,
            ),
        );
        assert!(app.write_back_transition_edits_if_changed(&before, Some(0)));
        assert!(app.dirty, "model write-back must dirty");
        let cuts = crate::transitions::transition_cuts_from_track(
            &app.project_file.as_ref().expect("typed").project.timeline.tracks[0],
        );
        assert_eq!(
            cuts,
            vec![(0, crate::transitions::TransitionKind::Zoom, 0.5)],
            "edited cut upserted; materialized cut-1 default not written"
        );

        // No diff (materialization already in the snapshot): no-op,
        // no re-dirty.
        app.dirty = false;
        let before2 = app.transitions_state.cuts.clone();
        assert!(!app.write_back_transition_edits_if_changed(&before2, Some(0)));
        assert!(!app.dirty);
    }

    #[test]
    fn transitions_writeback_without_project_is_honest_noop() {
        // T2303: mirror-only mode — an edit with no typed project is
        // consumed with the honest status line, never dirtied; pure
        // default materialization stays silent either way.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        assert!(app.project_file.is_none(), "blank app is mirror-only");
        let before = app.transitions_state.cuts.clone();
        app.transitions_state.set_cut(
            0,
            crate::transitions::CutTransition::new(
                crate::transitions::TransitionKind::Wipe,
                0.5,
            ),
        );
        assert!(!app.write_back_transition_edits_if_changed(&before, Some(0)));
        assert!(!app.dirty);
        assert_eq!(
            app.status_line,
            "Transition edits cannot be saved: no typed project open"
        );

        // Materialized default alone: no status, no dirty.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        app.status_line = "keep me".to_string();
        let before = app.transitions_state.cuts.clone();
        app.transitions_state
            .set_cut(0, crate::transitions::CutTransition::default());
        assert!(!app.write_back_transition_edits_if_changed(&before, Some(0)));
        assert!(!app.dirty);
        assert_eq!(app.status_line, "keep me");
    }

    #[test]
    fn rebuild_seeds_transitions_state_from_first_track() {
        // T2303: rebuild seeds the panel from the first typed
        // track's stored pair transitions and records the seeded
        // track; seeding alone never dirties.
        fn clip_with_id(id: &str) -> model::Clip {
            let mut clip: model::Clip = serde_json::from_str(
                r#"{"id":"clip-test","mediaId":"media-test","trackId":"track-test","startTime":0,"duration":0,"inPoint":0,"outPoint":0,"transform":{"position":{"x":0.5,"y":0.5},"scale":{"x":1,"y":1},"rotation":0,"anchor":{"x":0.5,"y":0.5},"opacity":1}}"#,
            )
            .expect("minimal clip JSON must parse");
            clip.id = id.to_string();
            clip
        }
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        let state =
            welcome::DefaultProjectState::new(welcome::NewProjectSpec::vertical());
        let mut file = minimal_project_file(&state);
        file.project.timeline.tracks[0].clips =
            vec![clip_with_id("a"), clip_with_id("b")];
        crate::transitions::apply_transition_cuts_to_track(
            &mut file.project.timeline.tracks[0],
            &[(0, crate::transitions::TransitionKind::Wipe, 0.75)],
        );
        app.project_file = Some(file);
        app.rebuild_from_project();
        assert_eq!(app.transitions_track, Some(0));
        assert_eq!(
            app.transitions_state.get(0),
            Some(crate::transitions::CutTransition::new(
                crate::transitions::TransitionKind::Wipe,
                0.75,
            ))
        );
        assert!(!app.dirty, "seeding alone must not dirty");
    }

    #[test]
    fn transcript_edit_before_captions_apply_patches_pending_words() {
        // T2228 (T2207 audit #1 pending-words case): a transcript edit
        // landing after `poll_transcribe` retained the measured words
        // but before the first captions write-back patches the
        // retained entry by index (never taken here), so the
        // index-paired attach in `captions_window` carries the edit
        // instead of overwriting the model words with pre-edit ones.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        let state =
            welcome::DefaultProjectState::new(welcome::NewProjectSpec::vertical());
        app.project_file = Some(minimal_project_file(&state));
        let (tx, rx) = std::sync::mpsc::channel::<Result<
            Vec<crate::whisper_sidecar::SegmentWithWords>,
            crate::transcript::TranscribeError,
        >>();
        tx.send(Ok(vec![crate::whisper_sidecar::SegmentWithWords::new(
            crate::transcript::TranscriptSegment::new(1.0, 2.0, "hello world", None)
                .expect("valid segment"),
            vec![
                ("hello".to_string(), 1.0, 1.5),
                ("world".to_string(), 1.5, 2.0),
            ],
        )]))
        .expect("send result");
        app.transcribe_rx = Some(rx);
        app.transcript_panel.transcribe_pending = true;
        app.poll_transcribe(&egui::Context::default());
        assert!(app.pending_word_segments.is_some());

        let before = app.transcript_panel.cues.clone();
        assert!(crate::transcript::edit_word_text(
            &mut app.transcript_panel.cues[0].words,
            1,
            "mars"
        ));
        assert!(app.write_back_transcript_edits_if_changed(&before));
        assert_eq!(app.captions_panel.cues[0].text, "hello mars");
        let pending = app
            .pending_word_segments
            .as_ref()
            .expect("retention kept (patched, not taken)");
        assert_eq!(pending[0].segment.text, "hello mars");
        assert_eq!(
            pending[0].words,
            vec![("hello".to_string(), 1.0, 1.5), ("mars".to_string(), 1.5, 2.0)]
        );

        // Captions write-back: patched words attach (not the measured
        // pre-edit "world"), retention consumed exactly once.
        app.captions_open = true;
        let ctx = egui::Context::default();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            },
            |ctx| app.captions_window(ctx),
        );
        assert!(app.pending_word_segments.is_none());
        let file = app.project_file.as_ref().expect("typed project");
        let sub = &file.project.timeline.subtitles[0];
        assert_eq!(sub.text, "hello mars");
        let words = sub.words.as_ref().expect("words attached");
        assert_eq!(words[1].text, "mars");
    }

    #[test]
    fn poll_font_pending_none_disconnected_and_empty_bytes_clear_rx_and_record_failure() {
        // T1651 (MIGRATION 3.17.5): drive `poll_font` with a fake
        // channel (same-module tests may assign `font_rx` directly).
        // Holds the fonts module's status-test lock for the whole
        // body: every terminal branch below writes the process-wide
        // `LAST_FONT_LOAD` snapshot, so no parallel status test may
        // interleave between a poll and its status assertions.
        let _status_guard = crate::fonts::lock_status_test();
        let assert_recorded_failure = || {
            let status = crate::fonts::last_font_load_status();
            assert!(status.attempted);
            assert!(!status.registered);
            assert_eq!(status.loaded_path, None);
        };
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        assert!(app.font_rx.is_none());
        let ctx = egui::Context::default();
        type FontMsg = Option<(PathBuf, Vec<u8>)>;

        // Still pending (`Empty`): receiver is kept for the next poll.
        let (tx, rx) = std::sync::mpsc::channel::<FontMsg>();
        app.font_rx = Some(rx);
        app.poll_font(&ctx);
        assert!(app.font_rx.is_some(), "pending read must keep receiver");

        // `Ok(None)`: no candidate could be read — failure recorded,
        // receiver cleared.
        tx.send(None).expect("send font result");
        drop(tx);
        app.poll_font(&ctx);
        assert!(app.font_rx.is_none());
        assert_recorded_failure();

        // `Disconnected`: loader died before sending — same outcome.
        let (tx, rx) = std::sync::mpsc::channel::<FontMsg>();
        drop(tx);
        app.font_rx = Some(rx);
        app.poll_font(&ctx);
        assert!(app.font_rx.is_none());
        assert_recorded_failure();

        // `Ok(Some((path, empty bytes)))`: `register_font` rejects
        // the bytes and records the failure itself; receiver cleared.
        let (tx, rx) = std::sync::mpsc::channel::<FontMsg>();
        tx.send(Some((PathBuf::from("fake.ttc"), Vec::new())))
            .expect("send font result");
        app.font_rx = Some(rx);
        app.poll_font(&ctx);
        assert!(app.font_rx.is_none());
        assert_recorded_failure();
    }

    #[test]
    fn transcribe_wav_paths_are_unique_and_named() {
        let a = unique_whisper_wav_path();
        let b = unique_whisper_wav_path();
        assert_ne!(a, b);
        assert!(a.to_string_lossy().contains("openreel-whisper-"));
        assert!(a.extension().is_some_and(|e| e == "wav"));
    }

    #[test]
    fn add_text_clip_persists_to_model_immediately() {
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        let state = welcome::DefaultProjectState::new(welcome::NewProjectSpec::vertical());
        app.project_file = Some(minimal_project_file(&state));
        app.add_text_clip();
        let tid = app
            .clip_media
            .last()
            .and_then(|m| m.text_id.clone())
            .expect("text id on mirror row");
        let file = app.project_file.as_ref().expect("typed project");
        let clips = file
            .project
            .text_clips
            .as_ref()
            .expect("text_clips initialized on add");
        assert_eq!(clips.len(), 1);
        assert_eq!(clips[0].id, tid);
        assert_eq!(
            app.clip_media.last().and_then(|m| m.model_clip_id.as_deref()),
            Some(tid.as_str())
        );
        assert!(!app.status_line.contains("not yet persisted"));
    }

    #[test]
    fn place_voiceover_take_lands_at_take_start_on_audio_track_and_persists() {
        // MIGRATION 3.9.1: a finished take must land on the timeline
        // (mirror + typed model), not only in the media pool. The
        // minimal fixture is [Video, Audio], so the take stacks on
        // the audio track at the take-start snapshot.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        let state = welcome::DefaultProjectState::new(welcome::NewProjectSpec::vertical());
        app.project_file = Some(minimal_project_file(&state));
        app.transport.set_duration(20.0);
        app.voiceover_take_start_sec = 3.0;
        let id = app
            .media_pool
            .add_path(std::path::Path::new("voiceover-take-1.wav"));
        app.media_pool
            .rename_item(id, &crate::voiceover::take_name(1));

        let placed = app
            .place_voiceover_take(id, 4.0)
            .expect("take places at the take-start playhead");

        assert_eq!(placed.start_sec, 3.0);
        assert_eq!(placed.duration_sec, 4.0);
        assert_eq!(app.timeline_clips.len(), 1);
        let mirror = &app.timeline_clips[0];
        assert_eq!(mirror.track, 1, "audio track of the minimal fixture");
        assert_eq!(mirror.start_sec, 3.0);
        assert_eq!(mirror.duration_sec, 4.0);
        assert_eq!(mirror.label, crate::voiceover::take_name(1));
        assert_eq!(app.selected_clip, Some(0));
        assert!(app.dirty, "placement marks the project dirty");
        assert_eq!(
            app.clip_media.last().map(|m| m.kind),
            Some(inspector::ClipKind::Audio)
        );
        let file = app.project_file.as_ref().expect("typed project");
        assert_eq!(file.project.timeline.tracks.len(), 2, "no new track needed");
        let clips = &file.project.timeline.tracks[1].clips;
        assert_eq!(clips.len(), 1);
        assert_eq!(clips[0].start_time, 3.0);
        assert_eq!(clips[0].duration, 4.0);
        assert_eq!(
            app.clip_media.last().and_then(|m| m.model_clip_id.as_deref()),
            Some(clips[0].id.as_str())
        );
        assert_eq!(
            file.project
                .media_library
                .items
                .iter()
                .filter(|m| m.name == crate::voiceover::take_name(1))
                .count(),
            1,
            "take media item persisted in the model library"
        );
    }

    #[test]
    fn place_voiceover_take_punch_truncates_to_punch_range() {
        // Enabled punch gate: placement starts at punch-In and is
        // capped at the punch length, ignoring the playhead snapshot.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        let state = welcome::DefaultProjectState::new(welcome::NewProjectSpec::vertical());
        app.project_file = Some(minimal_project_file(&state));
        app.transport.set_duration(20.0);
        app.voiceover_take_start_sec = 9.0;
        app.voiceover.punch = crate::voiceover::PunchSettings::new(true, 2.0, 5.0);
        let id = app
            .media_pool
            .add_path(std::path::Path::new("voiceover-take-2.wav"));

        let placed = app
            .place_voiceover_take(id, 10.0)
            .expect("punched take places at punch-In");

        assert_eq!(placed.start_sec, 2.0);
        assert_eq!(placed.duration_sec, 3.0, "capped at the punch length");
        let file = app.project_file.as_ref().expect("typed project");
        let clips = &file.project.timeline.tracks[1].clips;
        assert_eq!(clips.len(), 1);
        assert_eq!(clips[0].start_time, 2.0);
        assert_eq!(clips[0].duration, 3.0);
        assert_eq!(clips[0].out_point, 3.0);
    }

    #[test]
    fn place_voiceover_take_occupied_range_stacks_on_new_voice_over_track() {
        // Web parity (`chooseTakeTrack` "occupied"): a re-take over
        // an already-placed range must not overwrite/overlap the
        // earlier take — it stacks on a new "Voice Over" track.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        let state = welcome::DefaultProjectState::new(welcome::NewProjectSpec::vertical());
        app.project_file = Some(minimal_project_file(&state));
        app.transport.set_duration(20.0);
        app.voiceover.prefs.target_track = Some(1);
        app.voiceover_take_start_sec = 3.0;
        let first = app
            .media_pool
            .add_path(std::path::Path::new("voiceover-take-1.wav"));
        app.place_voiceover_take(first, 4.0).expect("first take places");

        let second = app
            .media_pool
            .add_path(std::path::Path::new("voiceover-take-2.wav"));
        let placed = app
            .place_voiceover_take(second, 4.0)
            .expect("re-take at the same range still places");

        assert_eq!(placed.start_sec, 3.0);
        assert_eq!(app.timeline_clips.len(), 2);
        assert_eq!(app.timeline_clips[1].track, 2, "stacked on the new track");
        let file = app.project_file.as_ref().expect("typed project");
        assert_eq!(file.project.timeline.tracks.len(), 3);
        let stacked = &file.project.timeline.tracks[2];
        assert_eq!(stacked.track_type, model::TrackType::Audio);
        assert_eq!(stacked.name, crate::voiceover::VOICE_OVER_TRACK_NAME);
        assert_eq!(stacked.clips.len(), 1);
        assert_eq!(stacked.clips[0].start_time, 3.0);
        assert_eq!(
            file.project.timeline.tracks[1].clips.len(),
            1,
            "the earlier take is untouched (no overwrite)"
        );
    }

    #[test]
    fn place_voiceover_take_at_timeline_end_is_not_placed() {
        // Start at/after a bounded timeline end: the placement
        // helper yields `None`, so nothing is created and the
        // project is not dirtied (the take stays pool-only and the
        // stop-flow status line says so).
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        let state = welcome::DefaultProjectState::new(welcome::NewProjectSpec::vertical());
        app.project_file = Some(minimal_project_file(&state));
        app.transport.set_duration(10.0);
        app.voiceover_take_start_sec = 10.0;
        let id = app
            .media_pool
            .add_path(std::path::Path::new("voiceover-take-1.wav"));

        assert_eq!(app.place_voiceover_take(id, 4.0), None);
        assert!(app.timeline_clips.is_empty());
        assert!(app.clip_media.is_empty());
        assert!(!app.dirty);
        let file = app.project_file.as_ref().expect("typed project");
        assert_eq!(file.project.timeline.tracks.len(), 2);
        assert!(file.project.timeline.tracks.iter().all(|t| t.clips.is_empty()));
    }

    #[test]
    fn add_track_from_header_appends_video_track_and_mirrors_headers() {
        // T2278: the "+ Track" header button's click path (direct
        // helper call, the `place_voiceover_take` test pattern).
        // No typed project (`blank()` is mirror-only): no-op, no
        // dirty — the button is `add_enabled(false)` in that state.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        assert!(app.project_file.is_none());
        assert!(!app.add_track_from_header());
        assert!(!app.dirty);
        assert_ne!(app.status_line, "Added track");

        let state = welcome::DefaultProjectState::new(welcome::NewProjectSpec::vertical());
        app.project_file = Some(minimal_project_file(&state));
        // Simulate a painted frame's header sizing so the mirror
        // header rows are track-typed, then add.
        app.timeline.ensure_track_headers(2);
        let mirror_rows_before = crate::timeline::track_count(&app.timeline_clips);
        assert_eq!(app.timeline.track_mixer.len(), 2);

        assert!(app.add_track_from_header());

        let file = app.project_file.as_ref().expect("typed project");
        assert_eq!(file.project.timeline.tracks.len(), 3);
        let added = &file.project.timeline.tracks[2];
        assert_eq!(added.track_type, model::TrackType::Video);
        assert_eq!(added.name, "Video 2");
        assert!(added.id.starts_with("track-video-"), "{}", added.id);
        assert!(added.clips.is_empty());
        // Mirror header state grew one row and carries the name;
        // painted rows derive from clips in `timeline.rs`, so the
        // clip-derived count is unchanged until a clip lands on
        // the new track (no fake clip is created here).
        assert_eq!(app.timeline.track_mixer.len(), 3);
        assert_eq!(app.timeline.track_name(2), "Video 2");
        assert_eq!(
            crate::timeline::track_count(&app.timeline_clips),
            mirror_rows_before
        );
        assert!(app.timeline_clips.is_empty());
        assert!(app.dirty);
        assert_eq!(app.status_line, "Added track");

        // Second add: unique id and name, typed tracks +1 again.
        app.dirty = false;
        assert!(app.add_track_from_header());
        let file = app.project_file.as_ref().expect("typed project");
        assert_eq!(file.project.timeline.tracks.len(), 4);
        let (first, second) = (
            &file.project.timeline.tracks[2],
            &file.project.timeline.tracks[3],
        );
        assert_ne!(first.id, second.id);
        assert_ne!(first.name, second.name);
        assert_eq!(second.name, "Video 3");
        assert_eq!(second.track_type, model::TrackType::Video);
        assert_eq!(app.timeline.track_mixer.len(), 4);
        assert!(app.dirty);
    }

    #[test]
    fn timeline_tool_header_buttons_reflect_and_set_tool_state() {
        // T2288: the header Select/Blade buttons bind the existing
        // `app.timeline.tool` state. Headless, so clicks are the pure
        // `tool_after_tool_button_click` the header assigns from —
        // assert it lands on exactly the state the keyboard setters
        // (`tool_after_blade_key` for plain `B`, `tool_after_escape_key`
        // for plain `Esc`, `timeline.rs` tests) produce.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        assert_eq!(app.timeline.tool, timeline::TimelineTool::Select);
        assert_eq!(timeline::TimelineTool::Select.label(), "Select");
        assert_eq!(timeline::TimelineTool::Blade.label(), "Blade");

        // Active highlight: exactly one button active, following state.
        for (tool, select_active, blade_active) in [
            (timeline::TimelineTool::Select, true, false),
            (timeline::TimelineTool::Blade, false, true),
        ] {
            assert_eq!(
                tool_button_active(tool, timeline::TimelineTool::Select),
                select_active,
                "{tool:?}"
            );
            assert_eq!(
                tool_button_active(tool, timeline::TimelineTool::Blade),
                blade_active,
                "{tool:?}"
            );
        }

        // Click paths mirror the keys from both starting tools: Blade
        // click == plain-B toggle, Select click == plain-Esc to Select.
        for tool in [timeline::TimelineTool::Select, timeline::TimelineTool::Blade] {
            assert_eq!(
                tool_after_tool_button_click(tool, timeline::TimelineTool::Blade),
                timeline::tool_after_blade_key(tool, true, false, false, false),
                "{tool:?}"
            );
            assert_eq!(
                tool_after_tool_button_click(tool, timeline::TimelineTool::Select),
                timeline::tool_after_escape_key(tool, true, false, false, false),
                "{tool:?}"
            );
        }

        // As the header applies it to `self.timeline.tool`: Blade click
        // enters Blade (and a second Blade click toggles back, like
        // pressing `B` twice); Select click returns to Select.
        app.timeline.tool = tool_after_tool_button_click(
            app.timeline.tool,
            timeline::TimelineTool::Blade,
        );
        assert_eq!(app.timeline.tool, timeline::TimelineTool::Blade);
        assert!(tool_button_active(
            app.timeline.tool,
            timeline::TimelineTool::Blade
        ));
        app.timeline.tool = tool_after_tool_button_click(
            app.timeline.tool,
            timeline::TimelineTool::Blade,
        );
        assert_eq!(app.timeline.tool, timeline::TimelineTool::Select);
        app.timeline.tool = tool_after_tool_button_click(
            app.timeline.tool,
            timeline::TimelineTool::Blade,
        );
        assert_eq!(app.timeline.tool, timeline::TimelineTool::Blade);
        app.timeline.tool = tool_after_tool_button_click(
            app.timeline.tool,
            timeline::TimelineTool::Select,
        );
        assert_eq!(app.timeline.tool, timeline::TimelineTool::Select);
        // Select click while already Select is a no-op.
        app.timeline.tool = tool_after_tool_button_click(
            app.timeline.tool,
            timeline::TimelineTool::Select,
        );
        assert_eq!(app.timeline.tool, timeline::TimelineTool::Select);
    }

    #[test]
    fn add_shape_persists_to_model_immediately() {
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        let state = welcome::DefaultProjectState::new(welcome::NewProjectSpec::vertical());
        app.project_file = Some(minimal_project_file(&state));
        app.add_shape(crate::shapes::ShapeKind::Rect);
        assert_eq!(app.shape_overlay_clips.len(), 1);
        let file = app.project_file.as_ref().expect("typed project");
        let clips = file
            .project
            .shape_clips
            .as_ref()
            .expect("shape_clips initialized on add");
        assert_eq!(clips.len(), 1);
        assert_eq!(clips[0].id, app.shape_overlay_clips[0].id);
    }

    #[test]
    fn apply_template_by_id_appends_rebuilds_and_stays_dirty() {
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        // No typed project: honest failure, nothing mutates.
        app.apply_template_by_id("builtin-slideshow");
        assert!(
            app.status_line.contains("Template apply failed"),
            "{}",
            app.status_line
        );
        assert!(!app.dirty);

        let state = welcome::DefaultProjectState::new(welcome::NewProjectSpec::vertical());
        app.project_file = Some(minimal_project_file(&state));
        let tracks_before = app
            .project_file
            .as_ref()
            .expect("typed project")
            .project
            .timeline
            .tracks
            .len();
        app.apply_template_by_id("builtin-slideshow");
        assert!(app.dirty, "rebuild clears dirty, apply re-dirties after it");
        assert!(
            app.status_line.contains("Photo Slideshow"),
            "{}",
            app.status_line
        );
        let file = app.project_file.as_ref().expect("typed project");
        assert_eq!(file.project.timeline.tracks.len(), tracks_before + 1);
        assert_eq!(
            file.project
                .timeline
                .tracks
                .last()
                .expect("template track")
                .clips
                .len(),
            5,
            "slideshow appends five placeholder clips on one new track"
        );
        // Mirrors rebuilt: 5 placeholders + 1 caption text mirror.
        assert_eq!(app.timeline_clips.len(), 6);

        // Unknown id: status explains, project untouched.
        let tracks_after = app
            .project_file
            .as_ref()
            .expect("typed project")
            .project
            .timeline
            .tracks
            .len();
        app.apply_template_by_id("builtin-nope-stale");
        assert!(
            app.status_line.contains("Template apply failed"),
            "{}",
            app.status_line
        );
        assert_eq!(
            app.project_file
                .as_ref()
                .expect("typed project")
                .project
                .timeline
                .tracks
                .len(),
            tracks_after
        );
    }

    #[test]
    fn open_export_dialog_seeds_settings_from_project() {
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        app.transport.set_fps(24.0);
        app.open_export_dialog();
        assert!(app.export_open);
        assert_eq!(
            (app.export_dialog.settings.width, app.export_dialog.settings.height),
            (1920, 1080)
        );
        assert_eq!(app.export_dialog.settings.fps, 24.0);

        // Project composition wins over the defaults once one is loaded.
        let state =
            welcome::DefaultProjectState::new(welcome::NewProjectSpec::vertical());
        app.project_file = Some(minimal_project_file(&state));
        app.open_export_dialog();
        assert_eq!(
            (app.export_dialog.settings.width, app.export_dialog.settings.height),
            (1080, 1920)
        );
    }

    #[test]
    fn blank_bundle3b_fields_start_idle() {
        // T1528 bundle-3B fields: AI worker routing armed, WB neutral,
        // audio sink lazy (nothing loaded/probed in `blank`).
        let app = NativeEditorApp::blank(settings::Settings::default());
        assert_eq!(
            app.ai_chat_state.send_mode,
            crate::ai_chat::ChatSendMode::Worker
        );
        assert!(!app.ai_worker.is_pending());
        assert!(!app.ai_settings.api_key_set);
        assert_eq!(
            app.color_wb,
            crate::color::ColorPanelState::default(),
            "WB adoption must be behaviour-neutral at startup"
        );
        assert!(!app.audio_preview.is_loaded());
        assert_eq!(app.audio_source_key, None);
        // PREVIEW-AUDIO-P1 §5: the six programme fields start idle
        // in `blank` (a rebuild/load arms stale + first-play check).
        assert_eq!(app.audio_programme_loaded_hash, None);
        assert_eq!(app.audio_programme_failed_hash, None);
        assert!(!app.audio_programme_stale);
        assert_eq!(app.audio_programme_generation, 0);
        assert!(app.audio_programme_pending.is_none());
        assert!(!app.audio_programme_awaiting_load);
    }

    #[test]
    fn blank_thumb_fields_start_idle() {
        // T2043: `blank()` (sole constructor) seeds the thumbnail
        // pump idle -- no channel pair (created lazily by the
        // first `poll_thumbnails`), nothing in flight or failed.
        let app = NativeEditorApp::blank(settings::Settings::default());
        assert!(app.thumb_tx.is_none());
        assert!(app.thumb_rx.is_none());
        assert!(app.thumb_inflight.is_empty());
        assert!(app.thumb_failed.is_empty());
    }

    #[test]
    fn thumb_channel_ensure_creates_pair_once() {
        // T2043: lazy init creates one pair; a second ensure does
        // not replace it (the sent marker still arrives).
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        app.ensure_thumb_channel();
        assert!(app.thumb_tx.is_some());
        assert!(app.thumb_rx.is_some());
        let tx = app.thumb_tx.clone().expect("tx after ensure");
        app.ensure_thumb_channel();
        tx.send(ThumbResult::Err {
            id: media_pool::MediaId(7),
        })
        .expect("send on ensured channel");
        let received = app
            .thumb_rx
            .as_ref()
            .expect("rx after ensure")
            .try_recv()
            .expect("marker queued");
        assert!(
            matches!(received, ThumbResult::Err { id } if id == media_pool::MediaId(7)),
            "ensured pair must deliver: {received:?}"
        );
    }

    #[test]
    fn thumb_sets_clear_on_rebuild_from_project() {
        // T2043: rebuild forgets in-flight/failed thumbnail ids
        // (new project, fresh thumbs).
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        app.thumb_inflight.insert(media_pool::MediaId(1));
        app.thumb_failed.insert(media_pool::MediaId(2));
        app.rebuild_from_project();
        assert!(app.thumb_inflight.is_empty(), "inflight cleared on rebuild");
        assert!(app.thumb_failed.is_empty(), "failed cleared on rebuild");
    }

    #[test]
    fn thumb_upload_pixels_valid_table() {
        // T2043 pure gate. The drain itself (live egui context
        // texture upload + ffmpeg worker threads) is not
        // headless-testable here, so only this decision -- plus
        // the blank/ensure/rebuild state above -- is pinned.
        assert!(thumb_upload_pixels_valid(1, 1, &[0u8; 4]));
        assert!(thumb_upload_pixels_valid(2, 2, &vec![0u8; 16]));
        assert!(thumb_upload_pixels_valid(320, 180, &vec![0u8; 320 * 180 * 4]));
        // Short / long buffers never match.
        assert!(!thumb_upload_pixels_valid(2, 2, &vec![0u8; 15]));
        assert!(!thumb_upload_pixels_valid(2, 2, &vec![0u8; 17]));
        assert!(!thumb_upload_pixels_valid(320, 180, &[0u8; 4]));
        // Zero dimensions are not an uploadable texture, even
        // with the (zero) exact-length buffer.
        assert!(!thumb_upload_pixels_valid(0, 2, &[]));
        assert!(!thumb_upload_pixels_valid(2, 0, &[]));
        assert!(!thumb_upload_pixels_valid(0, 0, &[]));
        // Checked multiplication: huge dims overflow instead of
        // wrapping to a small expected length.
        assert!(!thumb_upload_pixels_valid(u32::MAX, u32::MAX, &[0u8; 4]));
        assert!(!thumb_upload_pixels_valid(u32::MAX, 2, &[0u8; 8]));
    }

    #[test]
    fn thumb_grab_time_sec_table() {
        // T2043: quarter-in, capped at 1s; unknown/invalid -> 0.
        assert_eq!(thumb_grab_time_sec(None), 0.0);
        assert_eq!(thumb_grab_time_sec(Some(0.0)), 0.0);
        assert_eq!(thumb_grab_time_sec(Some(-2.0)), 0.0);
        assert_eq!(thumb_grab_time_sec(Some(f64::NAN)), 0.0);
        assert_eq!(thumb_grab_time_sec(Some(f64::INFINITY)), 0.0);
        assert_eq!(thumb_grab_time_sec(Some(f64::NEG_INFINITY)), 0.0);
        assert_eq!(thumb_grab_time_sec(Some(1.0)), 0.25);
        assert_eq!(thumb_grab_time_sec(Some(2.0)), 0.5);
        assert_eq!(thumb_grab_time_sec(Some(4.0)), 1.0);
        assert_eq!(thumb_grab_time_sec(Some(400.0)), 1.0);
    }

    #[test]
    fn color_window_without_retained_frame_renders_placeholder() {
        // T1658: `blank()`'s preview retains no frame, so
        // `color_window` must take the `(None, 0, 0)` placeholder
        // path into `render_color_panel_with_scopes_and_dimensions`
        // and render without panicking. No retained-frame test
        // seam is reachable from `app.rs` (`last_frame_rgba` /
        // `retain_frame_rgba` are private to `preview.rs`), so the
        // retained-frame half stays covered by preview.rs's own
        // `frame_rgba` tests; this pins the placeholder half.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        assert_eq!(
            app.preview.frame_rgba(),
            None,
            "setup: blank preview retains no frame"
        );
        app.color_open = true;
        let ctx = egui::Context::default();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            },
            |ctx| app.color_window(ctx),
        );
        assert!(app.color_open, "headless render must not close the window");
        assert_eq!(
            app.preview.frame_rgba(),
            None,
            "render must not fabricate a retained frame"
        );
        // Placeholder rendering alone mutates no panel state.
        assert_eq!(app.effect_state, crate::effects::EffectState::default());
        assert_eq!(app.color_wb, crate::color::ColorPanelState::default());
    }

    #[test]
    fn blank_lut_picker_starts_inactive_default() {
        // T1978: `blank()` (the sole constructor) seeds the mounted
        // LUT picker empty/inactive, mirroring the scopes/WB idle
        // seeds, so adoption is behaviour-neutral until a `.cube`
        // is picked in the color window.
        let app = NativeEditorApp::blank(settings::Settings::default());
        assert_eq!(
            app.lut_picker,
            crate::color::LutPickerState::default()
        );
        assert!(!app.lut_picker.is_active());
        // T2051: no guarded apply has run yet on a blank app.
        assert_eq!(app.lut_applied_source_fp, None);
        assert_eq!(app.lut_applied_graded_fp, None);
        assert_eq!(app.lut_applied_params, None);
    }

    #[test]
    fn lut_should_apply_table() {
        // T2051 guard table: apply exactly when the current retained
        // fingerprint is neither the last applied source nor the
        // graded pixels it produced, and the picker parameters are
        // unchanged since that apply.
        assert!(lut_should_apply(10, None, None, false));
        assert!(lut_should_apply(10, Some(9), Some(11), false));
        assert!(!lut_should_apply(10, Some(10), Some(11), false));
        assert!(!lut_should_apply(10, Some(9), Some(10), false));
        assert!(!lut_should_apply(10, Some(10), Some(10), false));
        assert!(!lut_should_apply(10, None, None, true));
        assert!(!lut_should_apply(10, Some(9), Some(11), true));
        assert!(!lut_should_apply(10, Some(10), Some(11), true));
        assert!(!lut_should_apply(10, Some(9), Some(10), true));
    }

    #[test]
    fn preview_tab_after_table_and_blank_seed() {
        // T2291: blank seed is Program (behaviour-neutral construction)
        // with guides off, and the pure tab resolver honours clicks
        // unless Source is disabled by the selection.
        let app = NativeEditorApp::blank(settings::Settings::default());
        assert_eq!(app.preview_tab, PreviewTab::Program);
        assert_eq!(PreviewTab::default(), PreviewTab::Program);
        assert!(!app.preview_guides);
        // No click keeps the current tab.
        assert_eq!(
            preview_tab_after(PreviewTab::Program, None, true),
            PreviewTab::Program
        );
        assert_eq!(
            preview_tab_after(PreviewTab::Program, None, false),
            PreviewTab::Program
        );
        // Enabled Source click switches; Program click switches back.
        assert_eq!(
            preview_tab_after(PreviewTab::Program, Some(PreviewTab::Source), true),
            PreviewTab::Source
        );
        assert_eq!(
            preview_tab_after(PreviewTab::Source, Some(PreviewTab::Program), true),
            PreviewTab::Program
        );
        assert_eq!(
            preview_tab_after(PreviewTab::Source, None, true),
            PreviewTab::Source
        );
        // Disabled Source can never be entered or retained.
        assert_eq!(
            preview_tab_after(PreviewTab::Program, Some(PreviewTab::Source), false),
            PreviewTab::Program
        );
        assert_eq!(
            preview_tab_after(PreviewTab::Source, None, false),
            PreviewTab::Program
        );
        assert_eq!(
            preview_tab_after(PreviewTab::Source, Some(PreviewTab::Source), false),
            PreviewTab::Program
        );
    }

    #[test]
    fn preview_source_duration_and_stale_tables() {
        // T2291 duration fallback: probed pool duration wins when
        // usable, else the mirror clip span, else unknown (0.0).
        assert_eq!(preview_source_duration_sec(Some(12.5), 4.0), 12.5);
        assert_eq!(preview_source_duration_sec(None, 4.0), 4.0);
        assert_eq!(preview_source_duration_sec(Some(f64::NAN), 4.0), 4.0);
        assert_eq!(preview_source_duration_sec(Some(-1.0), 4.0), 4.0);
        assert_eq!(preview_source_duration_sec(Some(0.0), 4.0), 4.0);
        assert_eq!(preview_source_duration_sec(None, 0.0), 0.0);
        assert_eq!(preview_source_duration_sec(None, f64::INFINITY), 0.0);

        // Stale = missing, or path/dims/duration moved past tolerance.
        let want = crate::preview::PreviewSource {
            path: PathBuf::from("clip.mov"),
            width: 1920,
            height: 1080,
            duration_sec: 12.5,
            frame_rate: 30.0,
        };
        assert!(preview_source_stale(None, &want));
        assert!(!preview_source_stale(Some(&want.clone()), &want));
        let mut moved = want.clone();
        moved.path = PathBuf::from("other.mov");
        assert!(preview_source_stale(Some(&moved), &want));
        let mut resized = want.clone();
        resized.width = 640;
        assert!(preview_source_stale(Some(&resized), &want));
        let mut retimed = want.clone();
        retimed.duration_sec = 99.0;
        assert!(preview_source_stale(Some(&retimed), &want));
        let mut nudged = want.clone();
        nudged.duration_sec = 12.5 + 5e-7;
        assert!(!preview_source_stale(Some(&nudged), &want));
    }

    #[test]
    fn preview_quality_scale_and_scaled_dims_table() {
        // T2302: blank seed is Full for both the live selection and
        // the loaded-quality stamp (no reload of an empty pane).
        let app = NativeEditorApp::blank(settings::Settings::default());
        assert_eq!(app.preview_quality, PreviewQuality::Full);
        assert_eq!(app.preview_loaded_quality, PreviewQuality::Full);
        assert_eq!(PreviewQuality::default(), PreviewQuality::Full);
        assert_eq!(PreviewQuality::Full.label(), "Full");
        assert_eq!(PreviewQuality::Half.label(), "Half");
        assert_eq!(PreviewQuality::Quarter.label(), "Quarter");

        assert_eq!(preview_quality_scale(PreviewQuality::Full), 1.0);
        assert_eq!(preview_quality_scale(PreviewQuality::Half), 0.5);
        assert_eq!(preview_quality_scale(PreviewQuality::Quarter), 0.25);

        // Canonical compositions at every quality.
        assert_eq!(scaled_dims(1920, 1080, PreviewQuality::Full), (1920, 1080));
        assert_eq!(scaled_dims(1920, 1080, PreviewQuality::Half), (960, 540));
        assert_eq!(
            scaled_dims(1920, 1080, PreviewQuality::Quarter),
            (480, 270)
        );
        assert_eq!(scaled_dims(640, 360, PreviewQuality::Half), (320, 180));
        // Odd dims round to the nearest pixel (959.5 -> 960, 539.5 -> 540).
        assert_eq!(scaled_dims(1919, 1079, PreviewQuality::Half), (960, 540));
        // `max(2)` per dim: tiny/zero dims never collapse below 2px.
        assert_eq!(scaled_dims(3, 5, PreviewQuality::Quarter), (2, 2));
        assert_eq!(scaled_dims(4, 4, PreviewQuality::Quarter), (2, 2));
        assert_eq!(scaled_dims(1, 0, PreviewQuality::Full), (2, 2));
    }

    #[test]
    fn preview_zoom_options_and_label_table() {
        // T2314: the header Zoom entries feed the T2301 seam
        // (`PreviewPane::set_zoom_percent`); `Fit` and `100%` carry
        // the same default-fit value on purpose.
        assert_eq!(
            preview_zoom_options(),
            [
                ("Fit", crate::preview::PREVIEW_ZOOM_DEFAULT_PERCENT),
                ("50%", 50.0),
                ("100%", crate::preview::PREVIEW_ZOOM_DEFAULT_PERCENT),
                ("200%", 200.0),
                ("300%", 300.0),
            ]
        );
        // Every offered value is already inside the seam range, so
        // `sanitize_zoom_percent` is the identity on each.
        for (_, value) in preview_zoom_options() {
            assert!(
                (crate::preview::PREVIEW_ZOOM_MIN_PERCENT
                    ..=crate::preview::PREVIEW_ZOOM_MAX_PERCENT)
                    .contains(&value),
                "zoom option {value} outside seam range"
            );
            assert_eq!(crate::preview::sanitize_zoom_percent(value), value);
        }

        // Selected-label mapping: exactly 100 reads `Fit`, anything
        // else reads `{:.0}%` (33.3 -> `33%`, 33.6 -> `34%` pin the
        // rounding; sanitisation clamps/falls back first).
        assert_eq!(preview_zoom_label(100.0), "Fit");
        assert_eq!(
            preview_zoom_label(crate::preview::PREVIEW_ZOOM_DEFAULT_PERCENT),
            "Fit"
        );
        assert_eq!(preview_zoom_label(50.0), "50%");
        assert_eq!(preview_zoom_label(200.0), "200%");
        assert_eq!(preview_zoom_label(300.0), "300%");
        assert_eq!(preview_zoom_label(33.3), "33%");
        assert_eq!(preview_zoom_label(33.6), "34%");
        assert_eq!(preview_zoom_label(0.0), "10%");
        assert_eq!(preview_zoom_label(999.0), "400%");
        assert_eq!(preview_zoom_label(f32::NAN), "Fit");
        assert_eq!(preview_zoom_label(f32::INFINITY), "Fit");

        // Blank-seed seam round-trip: the pane defaults to fit, and
        // a setter write reads back through the label fn.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        assert_eq!(
            app.preview.zoom_percent(),
            crate::preview::PREVIEW_ZOOM_DEFAULT_PERCENT
        );
        assert_eq!(preview_zoom_label(app.preview.zoom_percent()), "Fit");
        app.preview.set_zoom_percent(200.0);
        assert_eq!(app.preview.zoom_percent(), 200.0);
        assert_eq!(preview_zoom_label(app.preview.zoom_percent()), "200%");
    }

    #[test]
    fn preview_quality_loader_reloads_on_quality_and_dims_change() {
        // T2302 loader evidence, headless: the pre-T2302 early-return
        // key was the path alone, so neither a quality change nor a
        // dims change with the same clip selected would reload. The
        // (path, scaled dims, loaded-quality) key reloads in both
        // cases and re-stamps `preview_loaded_quality`; the Source
        // target carries the same scaled dims.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        app.clip_media.push(ClipMediaRef {
            model_clip_id: None,
            model_media_id: None,
            path: Some(PathBuf::from("clip.mov")),
            kind: inspector::ClipKind::Video,
            text_id: None,
        });
        app.selected_clip = Some(0);
        // Pre-seed the waveform dedupe (`spawn_waveform` returns when
        // `waveform_for` matches and peaks/rx exist) so the loader's
        // waveform call never spawns a decode for the fake path.
        app.waveform_for = Some(PathBuf::from("clip.mov"));
        app.waveform_peaks = vec![0.0];

        let source_dims = |app: &NativeEditorApp| {
            app.preview.source().map(|s| (s.width, s.height))
        };

        // Full load at the composition size (blank = 1920x1080).
        app.load_preview_for_selection(0);
        assert_eq!(source_dims(&app), Some((1920, 1080)));
        assert_eq!(app.preview_loaded_quality, PreviewQuality::Full);

        // Dims mismatch alone (tampered source, same path+quality)
        // reloads back to the wanted scaled size.
        app.preview
            .set_source(PathBuf::from("clip.mov"), 999, 999);
        assert_eq!(source_dims(&app), Some((999, 999)));
        app.load_preview_for_selection(0);
        assert_eq!(source_dims(&app), Some((1920, 1080)));

        // Quality change with the same clip selected reloads smaller
        // and re-stamps — the case the path-only key missed.
        app.preview_quality = PreviewQuality::Half;
        app.load_preview_for_selection(0);
        assert_eq!(source_dims(&app), Some((960, 540)));
        assert_eq!(app.preview_loaded_quality, PreviewQuality::Half);

        app.preview_quality = PreviewQuality::Quarter;
        app.load_preview_for_selection(0);
        assert_eq!(source_dims(&app), Some((480, 270)));
        assert_eq!(app.preview_loaded_quality, PreviewQuality::Quarter);

        // Source target is scaled by the same helper/quality.
        let target = app
            .preview_source_target()
            .expect("selected visual clip yields a Source target");
        assert_eq!(target.path, PathBuf::from("clip.mov"));
        assert_eq!((target.width, target.height), (480, 270));
    }

    #[test]
    fn color_window_renders_lut_picker_and_preview_guarded_apply_no_double_apply() {
        // T1978/T2051 headless mounts (the `color_window` /
        // scopes-test patterns above): an active picker renders in
        // the color window without a click mutating it, and
        // `central_preview_ui` now guarded-applies — the retained
        // frame installed via the T1974 setter is graded in place on
        // the first preview render, and the pixel bytes are stable
        // after that first apply (no double-apply on the second).
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        // Active picker by hand: an all-white size-2 LUT — applying
        // it would change any pixel, so the retained-frame assertions
        // below distinguish guarded apply from skip-apply and from an
        // identity no-op.
        app.lut_picker = crate::color::LutPickerState {
            selected_path: Some(PathBuf::from("look.cube")),
            lut: Some(
                crate::color::Lut3d::new(2, vec![255_u8; 24]).expect("valid LUT"),
            ),
            intensity: 1.0,
            error: None,
        };
        assert!(app.lut_picker.is_active());
        let snapshot = app.lut_picker.clone();

        app.color_open = true;
        let ctx = egui::Context::default();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            },
            |ctx| app.color_window(ctx),
        );
        assert!(app.color_open, "headless render must not close the window");
        assert_eq!(app.lut_picker, snapshot, "unclicked render is state-neutral");

        let rgba: Vec<u8> = (0..16).collect();
        assert!(app.preview.set_program_frame_rgba(&ctx, &rgba, 2, 2));
        assert_eq!(app.preview.frame_rgba(), Some((rgba.as_slice(), 2, 2)));
        let expected_graded =
            crate::preview::preview_frame_with_lut(&app.preview, &app.lut_picker)
                .expect("active picker grades the retained frame");
        assert_ne!(
            expected_graded, rgba,
            "all-white LUT at full intensity changes the source pixels"
        );
        let mut after_first: Option<Vec<u8>> = None;
        for _ in 0..2 {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(800.0, 600.0),
                    )),
                    ..Default::default()
                },
                |ctx| app.central_preview_ui(ctx),
            );
            if after_first.is_none() {
                assert_eq!(
                    app.preview.frame_rgba(),
                    Some((expected_graded.as_slice(), 2, 2)),
                    "first preview render grades the retained frame in place"
                );
                after_first = Some(
                    app.preview
                        .frame_rgba()
                        .expect("graded frame retained")
                        .0
                        .to_vec(),
                );
            }
        }
        assert_eq!(
            app.preview.frame_rgba(),
            Some((expected_graded.as_slice(), 2, 2)),
            "second preview render must not double-apply the LUT"
        );
        assert_eq!(
            app.preview.frame_rgba().map(|(pixels, _, _)| pixels.to_vec()),
            after_first,
            "pixel bytes are stable after the first guarded apply"
        );
        assert_eq!(
            app.lut_applied_source_fp,
            Some(crate::preview::frame_fingerprint(&rgba, 2, 2))
        );
        assert_eq!(
            app.lut_applied_graded_fp,
            Some(crate::preview::frame_fingerprint(&expected_graded, 2, 2))
        );
        assert_eq!(
            app.lut_applied_params,
            Some((
                "look.cube".to_string(),
                u64::from(snapshot.sanitized_intensity().to_bits()),
            ))
        );
        assert_eq!(app.lut_picker, snapshot);
    }

    #[test]
    fn update_mcp_mirrors_timeline_clips_before_lock() {
        // T1348: `update_mcp` projects mirror clips into the shared
        // snapshot (index/label/start/duration). T1877 follow-up:
        // each mirrored clip also carries `track_index: Some(track)`
        // (distinct from its mirror `index` here), and the state
        // carries the typed project's timeline track count.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        let state = Arc::new(Mutex::new(mcp_server::NativeMcpState::default()));
        app.mcp_state = Some(Arc::clone(&state));
        // Minimal typed project: video + audio tracks (2 tracks).
        let project_state =
            welcome::DefaultProjectState::new(welcome::NewProjectSpec::vertical());
        app.project_file = Some(minimal_project_file(&project_state));
        app.timeline_clips.push(timeline::TimelineClip::new(
            1,
            1.5,
            2.25,
            "first",
            egui::Color32::RED,
        ));
        app.timeline_clips.push(timeline::TimelineClip::new(
            0,
            4.0,
            0.5,
            "second",
            egui::Color32::BLUE,
        ));
        app.update_mcp();
        let guard = state.lock().expect("mcp state lock");
        assert_eq!(guard.clips.len(), 2);
        assert_eq!(guard.clips[0].index, 0);
        assert_eq!(guard.clips[0].label, "first");
        assert!((guard.clips[0].start_sec - 1.5).abs() < 1e-6);
        assert!((guard.clips[0].duration_sec - 2.25).abs() < 1e-6);
        assert_eq!(guard.clips[0].track_index, Some(1));
        assert_eq!(guard.clips[1].index, 1);
        assert_eq!(guard.clips[1].label, "second");
        assert_eq!(guard.clips[1].track_index, Some(0));
        assert_eq!(
            guard.timeline_track_count,
            Some(2),
            "matches the typed project file's track count (video + audio)"
        );
    }

    #[test]
    fn open_export_dialog_seeds_format_and_dir_from_settings() {
        // §S3: supported stored format seeds the dialog; the output
        // directory seeds a parent-less dialog path.
        let settings = settings::Settings {
            export_format: "mkv".to_string(),
            last_export_dir: Some("/tmp/exports".to_string()),
            ..Default::default()
        };
        let mut app = NativeEditorApp::blank(settings);
        app.open_export_dialog();
        assert_eq!(
            app.export_dialog.settings.format,
            crate::export::ExportFormat::Mkv
        );
        assert_eq!(
            app.export_dialog.settings.output_path.parent(),
            Some(std::path::Path::new("/tmp/exports"))
        );

        // §S3.1 trap: stored mov/webm must not be silently coerced —
        // dialog format unchanged, status names the stored value.
        let settings = settings::Settings {
            export_format: "webm".to_string(),
            ..Default::default()
        };
        let mut app = NativeEditorApp::blank(settings);
        app.export_dialog.settings.format = crate::export::ExportFormat::Mkv;
        app.open_export_dialog();
        assert_eq!(
            app.export_dialog.settings.format,
            crate::export::ExportFormat::Mkv,
            "unsupported stored format must keep the dialog format"
        );
        assert!(
            app.status_line.contains("webm") && app.status_line.contains("not supported"),
            "{}",
            app.status_line
        );
    }

    #[test]
    fn apply_template_by_id_flushes_mirror_edits_first() {
        // T1396 residual 1: an unsynced mirror drag must survive the
        // template apply's rebuild (flush before apply).
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        let state =
            welcome::DefaultProjectState::new(welcome::NewProjectSpec::vertical());
        let mut file = minimal_project_file(&state);
        file.project.timeline.tracks[0].clips.push(model_clip_for_pool(
            "clip-1".to_string(),
            "media-1".to_string(),
            "track-1".to_string(),
            "clip one".to_string(),
            0.0,
            4.0,
        ));
        app.project_file = Some(file);
        app.rebuild_from_project();
        assert_eq!(app.timeline_clips.len(), 1);
        app.timeline_clips[0].start_sec = 5.0;
        app.apply_template_by_id("builtin-slideshow");
        let model_clip = app
            .project_file
            .as_ref()
            .expect("typed project")
            .project
            .timeline
            .tracks
            .iter()
            .flat_map(|t| t.clips.iter())
            .find(|c| c.id == "clip-1")
            .expect("seeded clip survives template apply");
        assert!(
            (model_clip.start_time - 5.0).abs() < 1e-6,
            "mirror drag flushed before apply, got {}",
            model_clip.start_time
        );
    }

    #[test]
    fn apply_template_spec_applies_customized_spec_and_closes_preview() {
        // T1727: the preview-customized spec funnels through the
        // same shared factor as the by-id path (flush -> apply ->
        // rebuild -> re-dirty -> status), and the rebuild inside it
        // closes the preview.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        let spec = crate::templates::template_by_id("builtin-slideshow")
            .expect("built-in slideshow spec");
        // No typed project: honest failure, nothing mutates.
        app.apply_template_spec(spec);
        assert!(
            app.status_line.contains("Template apply failed"),
            "{}",
            app.status_line
        );
        assert!(!app.dirty);

        let state = welcome::DefaultProjectState::new(welcome::NewProjectSpec::vertical());
        app.project_file = Some(minimal_project_file(&state));
        app.template_preview.open_for(spec);
        app.template_preview
            .placeholder_values
            .insert("caption".to_string(), "Custom Caption".to_string());
        let customized = app.template_preview.customized_spec(spec);
        app.apply_template_spec(&customized);

        assert!(app.dirty, "rebuild clears dirty, apply re-dirties after it");
        assert!(
            app.status_line.contains("Photo Slideshow"),
            "{}",
            app.status_line
        );
        assert!(
            !app.template_preview.is_open(),
            "rebuild inside the shared apply path closes the preview"
        );
        let file = app.project_file.as_ref().expect("typed project");
        let texts = file
            .project
            .text_clips
            .as_ref()
            .expect("template apply initializes text_clips");
        assert!(
            texts.iter().any(|clip| clip.text == "Custom Caption"),
            "customized caption text reaches the model, got {texts:?}"
        );
        // Mirrors rebuilt: 5 placeholders + 1 caption text mirror.
        assert_eq!(app.timeline_clips.len(), 6);
    }

    #[test]
    fn history_window_renders_empty_history_headless() {
        // T1727: opening the history window over an empty undo stack
        // renders its empty state without mutating anything.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        app.history_open = true;
        let ctx = egui::Context::default();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            },
            |ctx| app.history_window(ctx),
        );
        assert!(app.history_open, "headless render must not close the window");
        assert!(!app.dirty, "rendering history alone must not dirty");
    }

    #[test]
    fn export_window_renders_empty_queue_headless() {
        // T2153/T2069: the export window (dialog `ui()` + settings
        // summary + queue section) renders headless over an empty
        // queue — the section shows its "Queue empty" state — with
        // no panic, no close, and no queue mutation.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        app.open_export_dialog();
        let ctx = egui::Context::default();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            },
            |ctx| app.export_window(ctx),
        );
        assert!(app.export_open, "headless render must not close the window");
        let queue = app
            .export_queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        assert!(queue.is_empty(), "no-click render must not mutate the queue");
    }

    #[test]
    fn export_window_headless_render_leaves_queued_job_and_cancel_by_id_cancels_it() {
        // T2153/T2069 app side: a queued job enqueued on the blank
        // app's shared queue survives a no-click headless export
        // window render untouched (the section's Cancel callback
        // never fires), and applying that recorded id through
        // `cancel_export_by_id` — the exact post-window path a
        // section click takes — flips it to `Cancelled`, persists,
        // and names it on the status line.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        // Keep the cancel's persist off the real snapshot path
        // (the T1765 test pattern).
        let queue_dir = std::env::temp_dir().join(format!(
            "openreel-t2153-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&queue_dir).expect("temp queue dir");
        app.queue_path = queue_dir.join("export-queue.json");

        let job_id = {
            let mut queue = app
                .export_queue
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            queue.enqueue(
                crate::export::ExportSettings::new("t2153-queued.mp4"),
                "t2153-queued.mp4",
            )
        };
        assert_eq!(job_id.0, 1, "first job on a fresh queue");
        app.open_export_dialog();

        let ctx = egui::Context::default();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            },
            |ctx| app.export_window(ctx),
        );
        assert!(app.export_open, "headless render must not close the window");
        let state_after_render = {
            let queue = app
                .export_queue
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            assert_eq!(queue.len(), 1, "render must not add/remove jobs");
            queue.get(job_id).map(|job| job.state.clone())
        };
        assert!(
            matches!(state_after_render, Some(crate::export_queue::JobState::Queued)),
            "no-click render leaves the job Queued, got {state_after_render:?}"
        );

        assert!(app.cancel_export_by_id(job_id), "queued job cancels");
        assert_eq!(app.status_line, format!("Cancelled export {job_id}"));
        let state_after_cancel = {
            let queue = app
                .export_queue
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            queue.get(job_id).map(|job| job.state.clone())
        };
        assert!(
            matches!(
                state_after_cancel,
                Some(crate::export_queue::JobState::Cancelled)
            ),
            "cancel flips the job to Cancelled, got {state_after_cancel:?}"
        );
        // A repeat cancel of the now-terminal job is a no-op and
        // leaves the status line alone.
        assert!(!app.cancel_export_by_id(job_id));
        assert_eq!(app.status_line, format!("Cancelled export {job_id}"));
        let _ = std::fs::remove_dir_all(&queue_dir);
    }

    #[test]
    fn start_export_typed_project_extract_err_is_named_no_spawn() {
        // T1318 demux gate: a typed but ineligible project (empty
        // timeline) fails by name with nothing spawned/enqueued.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        let state =
            welcome::DefaultProjectState::new(welcome::NewProjectSpec::vertical());
        app.project_file = Some(minimal_project_file(&state));
        app.start_export();
        let message = match &app.export_dialog.result {
            Some(Err(message)) => message.clone(),
            other => panic!("expected named extract failure, got {other:?}"),
        };
        assert!(
            message.contains("stage 'extract':"),
            "extractor error carries its stage prefix once: {message}"
        );
        assert_eq!(app.export_job_id, None);
        assert!(app.export_runner.is_none());
        assert!(app.export_handle.is_none());

        // §10.5 burn-in reject on the native path (typed project).
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        app.project_file = Some(minimal_project_file(&state));
        app.export_dialog.burn_in_captions = true;
        app.start_export();
        match &app.export_dialog.result {
            Some(Err(message)) => assert!(
                message.contains("caption burn-in is not supported"),
                "{message}"
            ),
            other => panic!("expected burn-in reject, got {other:?}"),
        }
        assert_eq!(app.export_job_id, None);
    }

    #[test]
    fn start_export_eligible_typed_project_starts_native_worker() {
        // T1561 (spec §12 Phase 2): an eligible typed project takes
        // the native-direct path — exactly ONE job enqueued with the
        // dialog settings, the dialog loudnorm toggle threaded into
        // the runner, and the worker claimed on a background thread.
        // The plan is video-only (`has_audio` pinned false, so the
        // mixdown/loudness stages are skipped) and the clip source
        // is bogus, so whether or not ffmpeg exists on this machine
        // the worker fails named at stage 'video' (missing binary
        // or missing input) and nothing reaches the output path
        // (the default bare `output.mp4`, which also keeps the
        // §S3.2 last-export-dir write-back out of the test).
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        let state =
            welcome::DefaultProjectState::new(welcome::NewProjectSpec::vertical());
        let mut file = minimal_project_file(&state);
        let pool_item =
            media_pool::MediaItem::new("openreel-t1561-no-such-source.mp4");
        let mut media_item =
            model_media_item(&pool_item, "media-1".to_string(), (1280, 720));
        media_item.metadata.has_audio = Some(false);
        file.project.media_library.items.push(media_item);
        file.project.timeline.tracks[0].clips.push(model_clip_for_pool(
            "clip-1".to_string(),
            "media-1".to_string(),
            "track-1".to_string(),
            "clip one".to_string(),
            0.0,
            4.0,
        ));
        app.project_file = Some(file);
        app.export_dialog.loudnorm = true;
        let expected_output = app.export_dialog.settings.output_path.clone();
        // T1765: point the queue snapshot at a temp dir so the
        // save-on-enqueue persist does not touch the real default
        // snapshot path on this machine.
        let queue_dir = std::env::temp_dir().join(format!(
            "openreel-t1765-native-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&queue_dir).expect("temp queue dir");
        app.queue_path = queue_dir.join("export-queue.json");

        app.start_export();

        let job_id = app.export_job_id.expect("native job claimed");
        assert!(
            app.export_runner
                .as_ref()
                .is_some_and(|runner| runner.loudnorm()),
            "dialog loudnorm toggle threaded into the native runner"
        );
        // §9 start status: extractor counts, no audio on this plan.
        assert!(
            app.status_line.contains("1 clips")
                && app.status_line.contains("native timeline export")
                && !app.status_line.contains("with audio"),
            "native start status per spec §9: {}",
            app.status_line
        );
        {
            let queue = app
                .export_queue
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            assert_eq!(
                queue.jobs.len(),
                1,
                "single enqueue on the native path (no legacy double-enqueue)"
            );
            let job = queue.get(job_id).expect("native job in queue");
            assert_eq!(
                job.settings.output_path, expected_output,
                "job carries the dialog settings (NativeExportPlan runs against them)"
            );
        }
        let handle = app.export_handle.take().expect("native worker handle");
        assert_eq!(handle.join().expect("native worker joins"), job_id);

        // T1765: the enqueue persisted a loadable one-job snapshot.
        let persisted = crate::export_queue::load_queue_snapshot(&app.queue_path)
            .expect("enqueue persisted a loadable queue snapshot");
        assert_eq!(persisted.len(), 1, "persisted snapshot holds the enqueued job");
        let _ = std::fs::remove_dir_all(&queue_dir);

        // Terminal state syncs into the dialog like the legacy path
        // (poll_export_job's sync_from_queue step, without egui).
        {
            let queue = app
                .export_queue
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            app.export_dialog.sync_from_queue(&queue, job_id);
            match queue.get(job_id).expect("native job in queue").state.clone() {
                crate::export_queue::JobState::Failed { error } => assert!(
                    error.starts_with("stage 'video':"),
                    "video-only plan with bogus source fails at stage 'video': {error}"
                ),
                other => panic!("expected terminal Failed at stage 'video', got {other:?}"),
            }
        }
        match &app.export_dialog.result {
            Some(Err(message)) => assert!(
                message.starts_with("stage 'video':"),
                "dialog mirrors the stage-named failure: {message}"
            ),
            other => panic!("expected stage-named dialog failure, got {other:?}"),
        }
    }

    /// T2238 scaffold: blank app with an eligible one-clip typed
    /// project (bogus source and the dialog loudnorm toggle on, as
    /// in `start_export_eligible_typed_project_starts_native_worker`),
    /// carrying `clip_effects` on the clip. Returns the app and
    /// its temp queue dir.
    fn native_start_effects_app(
        tag: &str,
        clip_effects: Vec<crate::model::Effect>,
    ) -> (NativeEditorApp, PathBuf) {
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        let state =
            welcome::DefaultProjectState::new(welcome::NewProjectSpec::vertical());
        let mut file = minimal_project_file(&state);
        let pool_item =
            media_pool::MediaItem::new("openreel-t2238-no-such-source.mp4");
        let mut media_item =
            model_media_item(&pool_item, "media-1".to_string(), (1280, 720));
        media_item.metadata.has_audio = Some(false);
        file.project.media_library.items.push(media_item);
        let mut clip = model_clip_for_pool(
            "clip-1".to_string(),
            "media-1".to_string(),
            "track-1".to_string(),
            "clip one".to_string(),
            0.0,
            4.0,
        );
        clip.effects = clip_effects;
        file.project.timeline.tracks[0].clips.push(clip);
        app.project_file = Some(file);
        app.export_dialog.loudnorm = true;
        let queue_dir = std::env::temp_dir().join(format!(
            "openreel-t2238-{tag}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&queue_dir).expect("temp queue dir");
        app.queue_path = queue_dir.join("export-queue.json");
        (app, queue_dir)
    }

    #[test]
    fn start_native_export_threads_project_clip_effects_into_runner() {
        // T2238 (MIGRATION 3.6.1 silent export-drop): the native
        // start threads the typed clips' stored effects into the
        // runner (`with_effects`), beside the loudnorm toggle, so
        // they reach the exported video instead of only preview.
        let expected = crate::effects::EffectState {
            brightness: 20.0,
            contrast: -15.0,
            saturation: 25.0,
            blur_px: 2.5,
            enabled: true,
        };
        let clip_effects =
            crate::effects::model_effects_from_state(std::slice::from_ref(&expected));
        let (mut app, queue_dir) = native_start_effects_app("fx", clip_effects);
        app.start_export();
        let job_id = app.export_job_id.expect("native job claimed");
        assert!(
            app.export_runner
                .as_ref()
                .is_some_and(|runner| runner.loudnorm()),
            "loudnorm chaining preserved beside effects"
        );
        assert!(
            app.export_runner.as_ref().is_some_and(|runner| {
                runner.effects().len() == 1 && runner.effects()[0] == expected
            }),
            "clip effects threaded into the native runner: {:?}",
            app.export_runner
                .as_ref()
                .map(|runner| runner.effects().to_vec())
        );
        let handle = app.export_handle.take().expect("native worker handle");
        assert_eq!(handle.join().expect("native worker joins"), job_id);
        let _ = std::fs::remove_dir_all(&queue_dir);
    }

    #[test]
    fn start_native_export_without_clip_effects_leaves_runner_effects_empty() {
        // T2238 no-effects project: nothing to convert, so the
        // runner carries no effects and the argv is unchanged.
        let (mut app, queue_dir) = native_start_effects_app("plain", Vec::new());
        app.start_export();
        let job_id = app.export_job_id.expect("native job claimed");
        assert!(
            app.export_runner
                .as_ref()
                .is_some_and(|runner| runner.effects().is_empty()),
            "no clip effects -> empty runner effects"
        );
        let handle = app.export_handle.take().expect("native worker handle");
        assert_eq!(handle.join().expect("native worker joins"), job_id);
        let _ = std::fs::remove_dir_all(&queue_dir);
    }

    #[test]
    fn start_export_with_dialog_range_uses_ranged_extractor() {
        // T1765 range threading (T1723): with either dialog bound set,
        // `start_export` materializes `effective_range` over the app
        // timeline duration and extracts ranged — the native plan's
        // duration (hence `export_total_frames`) is the 2 s range
        // length, not the full 4 s clip. The `None` path stays the
        // plain extractor call (covered by the eligible test above).
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        let state =
            welcome::DefaultProjectState::new(welcome::NewProjectSpec::vertical());
        let mut file = minimal_project_file(&state);
        let pool_item =
            media_pool::MediaItem::new("openreel-t1765-no-such-source.mp4");
        let mut media_item =
            model_media_item(&pool_item, "media-1".to_string(), (1280, 720));
        media_item.metadata.has_audio = Some(false);
        file.project.media_library.items.push(media_item);
        file.project.timeline.tracks[0].clips.push(model_clip_for_pool(
            "clip-1".to_string(),
            "media-1".to_string(),
            "track-1".to_string(),
            "clip one".to_string(),
            0.0,
            4.0,
        ));
        app.project_file = Some(file);
        app.transport.set_duration(4.0);
        app.export_dialog.settings.fps = 25.0;
        app.export_dialog.range_in_sec = Some(1.0);
        app.export_dialog.range_out_sec = Some(3.0);
        // Keep the save-on-enqueue persist off the real snapshot path.
        let queue_dir = std::env::temp_dir().join(format!(
            "openreel-t1765-ranged-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&queue_dir).expect("temp queue dir");
        app.queue_path = queue_dir.join("export-queue.json");

        app.start_export();

        let job_id = app.export_job_id.expect("ranged native job claimed");
        assert_eq!(
            app.export_total_frames,
            crate::export_dialog::frame_count_for_duration(2.0, 25.0),
            "ranged plan duration is the 2 s dialog range, not the full clip"
        );
        {
            let queue = app
                .export_queue
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            assert_eq!(queue.len(), 1, "single enqueue on the ranged path");
            assert!(queue.get(job_id).is_some());
        }
        let handle = app.export_handle.take().expect("native worker handle");
        assert_eq!(handle.join().expect("native worker joins"), job_id);
        let _ = std::fs::remove_dir_all(&queue_dir);
    }

    /// T2069 drain-test scaffold: a blank app whose queue already
    /// holds a terminally `Failed` first job (tracked as in-flight
    /// with an immediately-finished trivial worker handle, so
    /// `poll_export_job` reaches its join gate) and a second job
    /// still `Queued` behind it. Returns the app, the temp queue
    /// dir, and the two job ids.
    fn drain_test_app(
        tag: &str,
        with_typed_project: bool,
    ) -> (NativeEditorApp, PathBuf, crate::export_queue::ExportJobId, crate::export_queue::ExportJobId)
    {
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        if with_typed_project {
            let state =
                welcome::DefaultProjectState::new(welcome::NewProjectSpec::vertical());
            app.project_file = Some(minimal_project_file(&state));
        }
        let queue_dir = std::env::temp_dir().join(format!(
            "openreel-t2069-{tag}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&queue_dir).expect("temp queue dir");
        app.queue_path = queue_dir.join("export-queue.json");
        let (first_id, second_id) = {
            let mut queue = app
                .export_queue
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let first_id = queue.enqueue(
                crate::export::ExportSettings::new("first.mp4"),
                "first.mp4",
            );
            let second_id = queue.enqueue(
                crate::export::ExportSettings::new("second.mp4"),
                "second.mp4",
            );
            let first = queue
                .jobs
                .iter_mut()
                .find(|job| job.id == first_id)
                .expect("first job enqueued");
            first.state = crate::export_queue::JobState::Failed {
                error: "boom".to_string(),
            };
            (first_id, second_id)
        };
        app.export_job_id = Some(first_id);
        app.export_handle = Some(std::thread::spawn(move || first_id));
        app.export_runner = Some(Arc::new(crate::export_queue::ExportRunner::new(
            crate::export_queue::ExportRunnerConfig::default(),
        )));
        (app, queue_dir, first_id, second_id)
    }

    #[test]
    fn poll_export_job_drains_next_queued_native_job() {
        // T2069 (AUDIT-QUEUE-PERSIST): when the running native job
        // terminates and its handle joins, poll claims+spawns the
        // next queued job (plan rebuilt from the current project +
        // that job's settings) instead of leaving it queued, and
        // the finished job's terminal state is left untouched. The
        // bogus clip source makes both workers fail named at stage
        // 'video' (missing input or missing ffmpeg), as in the
        // eligible-start test above.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        let state =
            welcome::DefaultProjectState::new(welcome::NewProjectSpec::vertical());
        let mut file = minimal_project_file(&state);
        let pool_item =
            media_pool::MediaItem::new("openreel-t2069-no-such-source.mp4");
        let mut media_item =
            model_media_item(&pool_item, "media-1".to_string(), (1280, 720));
        media_item.metadata.has_audio = Some(false);
        file.project.media_library.items.push(media_item);
        let mut clip = model_clip_for_pool(
            "clip-1".to_string(),
            "media-1".to_string(),
            "track-1".to_string(),
            "clip one".to_string(),
            0.0,
            4.0,
        );
        // T2238: stored clip effects must reach the DRAINED job's
        // runner too (same `with_effects` threading as the dialog
        // start), not just preview.
        let expected_effects = crate::effects::EffectState {
            brightness: 20.0,
            contrast: -15.0,
            saturation: 25.0,
            blur_px: 2.5,
            enabled: true,
        };
        clip.effects = crate::effects::model_effects_from_state(
            std::slice::from_ref(&expected_effects),
        );
        file.project.timeline.tracks[0].clips.push(clip);
        app.project_file = Some(file);
        let queue_dir = std::env::temp_dir().join(format!(
            "openreel-t2069-drain-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&queue_dir).expect("temp queue dir");
        app.queue_path = queue_dir.join("export-queue.json");

        app.start_export();
        let first_id = app.export_job_id.expect("first native job claimed");
        let second_id = {
            let mut queue = app
                .export_queue
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            queue.enqueue(
                crate::export::ExportSettings::new("second.mp4"),
                "second.mp4",
            )
        };

        // Poll until the first worker terminates and the join gate
        // drains into the second job (bounded; the bogus-source
        // worker fails fast either way).
        let ctx = egui::Context::default();
        for _ in 0..200 {
            app.poll_export_job(&ctx);
            if app.export_job_id == Some(second_id) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(
            app.export_job_id,
            Some(second_id),
            "terminal poll drained the next queued job: {}",
            app.status_line
        );
        assert!(app.export_runner.is_some(), "drained job has a runner");
        assert!(
            app.export_runner.as_ref().is_some_and(|runner| {
                runner.effects().len() == 1 && runner.effects()[0] == expected_effects
            }),
            "drained runner carries the clip effects (T2238)"
        );
        assert!(app.export_handle.is_some(), "drained job has a worker handle");
        assert!(
            app.status_line.contains("Exporting second.mp4")
                && app.status_line.contains("native timeline export"),
            "drain start status per start_native_export shape: {}",
            app.status_line
        );
        {
            let queue = app
                .export_queue
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            match queue.get(first_id).expect("first job in queue").state.clone() {
                crate::export_queue::JobState::Failed { error } => assert!(
                    error.starts_with("stage 'video':"),
                    "finished job's terminal write-back preserved (no double-finish): {error}"
                ),
                other => panic!("expected first job Failed at stage 'video', got {other:?}"),
            }
            let second_state = queue.get(second_id).expect("second job in queue").state.clone();
            assert!(
                matches!(
                    second_state,
                    crate::export_queue::JobState::Running { .. }
                        | crate::export_queue::JobState::Failed { .. }
                ),
                "drained job was claimed+started, not left queued: {second_state:?}"
            );
        }
        let handle = app.export_handle.take().expect("drained worker handle");
        assert_eq!(handle.join().expect("drained worker joins"), second_id);
        let _ = std::fs::remove_dir_all(&queue_dir);
    }

    #[test]
    fn poll_export_job_drain_without_typed_project_leaves_job_queued() {
        // T2069 honest no-start: with no typed project there is no
        // native plan to rebuild (and the legacy provider path is
        // not drain-started), so the queued job is NOT claimed --
        // it stays `Queued` and the status line names it as needing
        // a re-export, while the finished job's state is preserved.
        let (mut app, queue_dir, first_id, second_id) =
            drain_test_app("no-project", false);
        let ctx = egui::Context::default();
        for _ in 0..200 {
            app.poll_export_job(&ctx);
            if app.status_line.contains("needs re-export") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            app.status_line.contains(&format!("Queued export {second_id} needs re-export"))
                && app.status_line.contains("plan not retained"),
            "queued job named as needing re-export: {}",
            app.status_line
        );
        assert_eq!(app.export_job_id, None, "nothing claimed without a worker");
        assert!(app.export_runner.is_none());
        let queue = app
            .export_queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match queue.get(first_id).expect("first job").state.clone() {
            crate::export_queue::JobState::Failed { error } => {
                assert_eq!(error, "boom", "finished job preserved verbatim")
            }
            other => panic!("expected first job Failed preserved, got {other:?}"),
        }
        assert_eq!(
            queue.get(second_id).expect("second job").state,
            crate::export_queue::JobState::Queued,
            "unrebuildable queued job left queued, never orphan-claimed"
        );
        drop(queue);
        let _ = std::fs::remove_dir_all(&queue_dir);
    }

    #[test]
    fn poll_export_job_drain_extract_failure_leaves_job_queued() {
        // T2069 honest no-start: a typed project is present but the
        // current timeline extracts to nothing (empty minimal
        // project), so the drain names the stage-'extract' failure
        // and leaves the queued job `Queued` (never claimed).
        let (mut app, queue_dir, _first_id, second_id) =
            drain_test_app("extract-fail", true);
        let ctx = egui::Context::default();
        for _ in 0..200 {
            app.poll_export_job(&ctx);
            if app.status_line.contains("needs re-export") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            app.status_line.contains(&format!("Queued export {second_id} needs re-export"))
                && app.status_line.contains("stage 'extract':"),
            "extract failure named on the queued job: {}",
            app.status_line
        );
        assert_eq!(app.export_job_id, None);
        let queue = app
            .export_queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        assert_eq!(
            queue.get(second_id).expect("second job").state,
            crate::export_queue::JobState::Queued,
            "extract-failed queued job left queued"
        );
        drop(queue);
        let _ = std::fs::remove_dir_all(&queue_dir);
    }

    #[test]
    fn sync_preview_audio_idle_without_source_is_noop() {
        // T1435: with nothing selected/loaded the sync must not
        // spawn, load, or panic — and it records the diff baseline.
        // PREVIEW-AUDIO-P1: with no typed project the programme
        // branch is invisible here (byte-identical idle behaviour).
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        app.sync_preview_audio(&egui::Context::default());
        assert!(!app.audio_preview.is_loaded());
        assert_eq!(app.audio_source_key, None);
        assert!(app.audio_snapshot.is_some());
        assert!(app.audio_programme_pending.is_none());
        // Playing with no source: still no load/play attempt.
        app.transport.play();
        app.sync_preview_audio(&egui::Context::default());
        assert!(!app.audio_preview.is_loaded());
        assert!(!app.audio_preview.is_playing());
        assert!(app.audio_programme_pending.is_none());
        assert_eq!(app.audio_programme_loaded_hash, None);
    }

    #[test]
    fn programme_caps_exceeded_table() {
        // D10 boundary table: caps are strict-greater (at-cap passes).
        let cases: [(f64, usize, bool); 8] = [
            (0.0, 0, false),
            (10.0, 1, false),
            (PROGRAMME_PREVIEW_MAX_DURATION_SEC, 1, false),
            (PROGRAMME_PREVIEW_MAX_DURATION_SEC, PROGRAMME_PREVIEW_MAX_CLIPS, false),
            (PROGRAMME_PREVIEW_MAX_DURATION_SEC + 0.1, 1, true),
            (10.0, PROGRAMME_PREVIEW_MAX_CLIPS + 1, true),
            (f64::INFINITY, 1, true),
            (f64::NAN, 1, true),
        ];
        for (duration_sec, clip_count, expected) in cases {
            assert_eq!(
                programme_caps_exceeded(duration_sec, clip_count),
                expected,
                "duration={duration_sec} clips={clip_count}"
            );
        }
        // Plan duration folds the furthest timeline end (D10).
        let clips = vec![
            crate::audio_mixdown::MixdownClip::new(
                PathBuf::from("a.wav"),
                0.0,
                4.0,
                10.0,
            ),
            crate::audio_mixdown::MixdownClip::new(
                PathBuf::from("b.wav"),
                0.0,
                2.0,
                100.0,
            ),
        ];
        assert_eq!(programme_plan_duration_sec(&clips), 102.0);
        assert_eq!(programme_plan_duration_sec(&[]), 0.0);
    }

    #[test]
    fn programme_render_decision_table() {
        // §6.3 ladder: pending waits; empty plan (incl. the
        // hash-of-empty-plan case) falls back; caps fall back;
        // failed hash falls back; loaded hash reuses; else render.
        use ProgrammeDecision as D;
        let empty_hash = crate::audio_mixdown::mixdown_plan_hash(&[]);
        assert_eq!(
            programme_render_decision(0, 0.0, empty_hash, None, None, false),
            D::EmptyPlan
        );
        assert_eq!(
            programme_render_decision(1, 10.0, 7, Some(7), None, true),
            D::WaitPending,
            "pending wins over every other arm"
        );
        assert_eq!(
            programme_render_decision(0, 0.0, empty_hash, None, None, true),
            D::WaitPending
        );
        assert_eq!(
            programme_render_decision(
                1,
                PROGRAMME_PREVIEW_MAX_DURATION_SEC + 1.0,
                7,
                None,
                None,
                false
            ),
            D::CapsExceeded
        );
        assert_eq!(
            programme_render_decision(
                PROGRAMME_PREVIEW_MAX_CLIPS + 1,
                10.0,
                7,
                None,
                None,
                false
            ),
            D::CapsExceeded
        );
        assert_eq!(
            programme_render_decision(1, 10.0, 7, None, Some(7), false),
            D::FailedHash
        );
        assert_eq!(
            programme_render_decision(1, 10.0, 7, Some(7), Some(7), false),
            D::FailedHash,
            "failed latch precedes reuse for the same hash"
        );
        assert_eq!(
            programme_render_decision(1, 10.0, 7, Some(7), Some(9), false),
            D::ReuseLoaded
        );
        assert_eq!(
            programme_render_decision(1, 10.0, 7, Some(9), Some(9), false),
            D::Render,
            "a plan change misses both latches and renders again"
        );
        assert_eq!(
            programme_render_decision(1, 10.0, 7, None, None, false),
            D::Render
        );
    }

    #[test]
    fn programme_plan_and_hash_empty_for_clip_free_project() {
        // Blank harness: a typed clip-free project yields the empty
        // plan + its defined hash, so no programme branch fires and
        // the P0/idle path stays in charge (D9 step 2).
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        let state =
            welcome::DefaultProjectState::new(welcome::NewProjectSpec::vertical());
        app.project_file = Some(minimal_project_file(&state));
        let (clips, skipped, hash) = app
            .programme_plan_and_hash()
            .expect("typed project yields a plan tuple");
        assert!(clips.is_empty());
        assert_eq!(skipped, 0);
        assert_eq!(hash, crate::audio_mixdown::mixdown_plan_hash(&[]));
        // No typed project at all: no plan (P0 only).
        let mut bare = NativeEditorApp::blank(settings::Settings::default());
        assert!(bare.programme_plan_and_hash().is_none());
    }

    #[test]
    fn programme_poll_error_latches_failed_hash_and_resets_p0_keys() {
        // Failed-hash latch pure state transition (D9 step 4): an
        // injected Err result latches failed_hash, clears the loaded
        // hash, resets the P0 dedupe keys, and reports once.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        let hash = 0x1625_0001_u64;
        let (tx, rx) = std::sync::mpsc::channel::<ProgrammeRenderResult>();
        tx.send(ProgrammeRenderResult {
            generation: app.audio_programme_generation,
            hash,
            elapsed: Duration::from_millis(1),
            result: Err("ffmpeg not found: bogus".to_string()),
        })
        .expect("send result");
        app.audio_programme_pending = Some(ProgrammeRenderPending {
            hash,
            generation: app.audio_programme_generation,
            rx,
            edited_since_spawn: false,
        });
        app.audio_programme_loaded_hash = Some(999);
        app.audio_source_key = Some(PathBuf::from("stale-p0.wav"));
        app.audio_snapshot = Some(crate::audio_preview::TransportSnapshot::default());
        app.poll_programme_render();
        assert!(app.audio_programme_pending.is_none());
        assert_eq!(app.audio_programme_failed_hash, Some(hash));
        assert_eq!(app.audio_programme_loaded_hash, None);
        assert_eq!(app.audio_source_key, None);
        assert!(app.audio_snapshot.is_none());
        assert!(
            app.status_line.contains("programme mixdown failed"),
            "{}",
            app.status_line
        );
    }

    #[test]
    fn programme_spawn_bogus_ffmpeg_fails_and_latches() {
        // §6.4 shape via the injectable ffmpeg seam: a bogus program
        // path fails the worker exists-check deterministically (no
        // real ffmpeg needed), and polling latches the failed hash.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        let clip = crate::audio_mixdown::MixdownClip::new(
            PathBuf::from("openreel-t1625-no-such-source.wav"),
            0.0,
            4.0,
            0.0,
        );
        let hash = 0x1625_0001_u64;
        assert!(app.spawn_programme_render(
            PathBuf::from("openreel-t1625-no-such-ffmpeg"),
            vec![clip],
            hash,
        ));
        assert_eq!(
            app.audio_programme_pending.as_ref().map(|p| p.hash),
            Some(hash)
        );
        for _ in 0..200 {
            app.poll_programme_render();
            if app.audio_programme_failed_hash == Some(hash) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(app.audio_programme_failed_hash, Some(hash));
        assert_eq!(app.audio_programme_loaded_hash, None);
        assert!(app.audio_programme_pending.is_none());
        assert!(
            app.status_line.contains("programme mixdown failed")
                && app.status_line.contains("ffmpeg not found"),
            "{}",
            app.status_line
        );
    }

    #[test]
    fn programme_play_edge_spawns_render_for_typed_project() {
        // §6.4.1 (deterministic head): a typed project with one
        // audio-capable clip, transport play() -> first sync spawns
        // the pending render + Preparing status, no load issued yet.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        let state =
            welcome::DefaultProjectState::new(welcome::NewProjectSpec::vertical());
        let mut file = minimal_project_file(&state);
        let pool_item =
            media_pool::MediaItem::new("openreel-t1625-no-such-source.wav");
        let mut media_item =
            model_media_item(&pool_item, "media-1".to_string(), (640, 360));
        media_item.metadata.has_audio = Some(true);
        file.project.media_library.items.push(media_item);
        file.project.timeline.tracks[1].clips.push(model_clip_for_pool(
            "clip-1".to_string(),
            "media-1".to_string(),
            "track-2".to_string(),
            "clip one".to_string(),
            0.0,
            4.0,
        ));
        app.project_file = Some(file);
        let (clips, skipped, expected_hash) = app
            .programme_plan_and_hash()
            .expect("typed project yields a plan");
        assert_eq!(clips.len(), 1);
        assert_eq!(skipped, 0);
        assert_eq!(
            expected_hash,
            crate::audio_mixdown::mixdown_plan_hash(&clips)
        );

        app.transport.play();
        app.sync_preview_audio(&egui::Context::default());
        assert_eq!(
            app.audio_programme_pending.as_ref().map(|p| p.hash),
            Some(expected_hash),
            "play edge spawned the programme render"
        );
        assert!(
            app.status_line.contains("Preparing programme preview audio"),
            "{}",
            app.status_line
        );
        assert_eq!(app.audio_programme_loaded_hash, None);
        assert!(!app.audio_programme_awaiting_load);
        assert!(app.audio_snapshot.is_some());
    }

    #[test]
    fn programme_mark_dirty_and_rebuild_reset_state() {
        // D4 stale hook + §4 rebuild reset: mark_dirty arms stale
        // (and flags an in-flight render as edited); rebuild bumps
        // the generation and clears every programme slot.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        assert!(!app.audio_programme_stale);
        app.mark_dirty();
        assert!(app.audio_programme_stale);

        let generation = app.audio_programme_generation;
        app.audio_programme_loaded_hash = Some(1);
        app.audio_programme_failed_hash = Some(2);
        app.audio_programme_awaiting_load = true;
        let (tx, rx) = std::sync::mpsc::channel::<ProgrammeRenderResult>();
        drop(tx);
        app.audio_programme_pending = Some(ProgrammeRenderPending {
            hash: 3,
            generation,
            rx,
            edited_since_spawn: false,
        });
        app.mark_dirty();
        assert!(
            app.audio_programme_pending
                .as_ref()
                .is_some_and(|p| p.edited_since_spawn),
            "edit during render is remembered by the pending slot"
        );
        app.rebuild_from_project();
        assert_eq!(
            app.audio_programme_generation,
            generation.wrapping_add(1)
        );
        assert_eq!(app.audio_programme_loaded_hash, None);
        assert_eq!(app.audio_programme_failed_hash, None);
        assert!(app.audio_programme_pending.is_none());
        assert!(!app.audio_programme_awaiting_load);
        assert!(app.audio_programme_stale);
        assert!(!app.audio_preview.is_loaded());
    }

    #[test]
    fn export_source_time_maps_frames_onto_source_times() {
        assert_eq!(export_source_time_sec(0, 30.0, 0.0, 0.0), 0.0);
        assert!((export_source_time_sec(45, 30.0, 0.0, 0.0) - 1.5).abs() < 1e-12);
        // Clip at timeline 2s with a 10s in-point: timeline 3.5s -> 11.5s.
        assert!((export_source_time_sec(105, 30.0, 2.0, 10.0) - 11.5).abs() < 1e-12);
        // Before the clip's timeline start, hold the in-point frame.
        assert_eq!(export_source_time_sec(0, 30.0, 2.0, 10.0), 10.0);
        // Invalid fps falls back to 30.
        assert!((export_source_time_sec(30, f64::NAN, 0.0, 0.0) - 1.0).abs() < 1e-12);
        assert_eq!(export_source_time_sec(0, 30.0, f64::NAN, -5.0), 0.0);
    }

    #[test]
    fn k7_provider_mapping_speed_vectors() {
        // Spec §9.1 mapping/speed table (bound `None` => clamped ==
        // unclamped); `timeline_t` is already seconds.
        let near = |a: f64, b: f64| (a - b).abs() < 1e-9;
        let cases: [(f64, f64, f64, f64, f64, f64); 9] = [
            (3.5, 2.0, 10.0, 30.0, 1.0, 11.5), // legacy vector f(105)
            (0.0, 2.0, 10.0, 30.0, 1.0, 10.0), // pre-clip hold
            (3.5, 2.0, 10.0, 30.0, 2.0, 13.0), // speed multiplies elapsed
            (3.5, 2.0, 10.0, 30.0, 0.5, 10.75),
            (0.0, 2.0, 10.0, 30.0, 2.0, 10.0), // hold at any speed
            (1.5, 0.0, 0.0, 30.0, f64::NAN, 1.5), // rate sanitizes to 1.0
            (1.0, 0.0, 0.0, 30.0, 99.0, 4.0),  // rate clamps to 4.0
            (119.0 / 30.0, 0.0, 0.0, 30.0, 2.0, 238.0 / 30.0),
            (1.0, f64::NAN, -5.0, f64::NAN, 1.0, 1.0),
        ];
        for (timeline_t, clip_start, in_point, fps, speed, expected) in cases {
            let unclamped =
                unclamped_provider_time_sec(timeline_t, clip_start, in_point, speed);
            assert!(
                near(unclamped, expected),
                "unclamped({timeline_t}, {clip_start}, {in_point}, {speed}) \
                 = {unclamped}, expected {expected}"
            );
            let clamped = clamped_provider_time_sec(
                timeline_t,
                clip_start,
                in_point,
                None,
                fps,
                speed,
            );
            assert!(
                near(clamped, expected),
                "clamped(no bound)({timeline_t}, {clip_start}, {in_point}, \
                 {speed}) = {clamped}, expected {expected}"
            );
        }
        // Legacy equivalence at speed 1.0 / no bound (§10.1).
        for frame in [0_u64, 45, 105] {
            let legacy = export_source_time_sec(frame, 30.0, 2.0, 10.0);
            let modern = unclamped_provider_time_sec(frame as f64 / 30.0, 2.0, 10.0, 1.0);
            assert!(near(legacy, modern), "frame {frame}: {legacy} vs {modern}");
        }
    }

    #[test]
    fn k7_tail_overrun_gate_thresholds() {
        // Spec §9.1 clamp + gate table: in 0, start 0, bound 4.0.
        let q = 1.0 / 30.0;
        let last_t = |total: u64| (total - 1) as f64 / 30.0;
        // (total_frames, speed, expected overrun, expected clamped(last), gate fails)
        let cases: [(u64, f64, f64, f64, bool); 10] = [
            (120, 1.0, -q, 119.0 / 30.0, false), // T856 frame 119 geometry
            (121, 1.0, 0.0, 119.0 / 30.0, false), // held
            (122, 1.0, 121.0 / 30.0 - 4.0, 119.0 / 30.0, false), // +q inclusive
            (123, 1.0, 122.0 / 30.0 - 4.0, 119.0 / 30.0, true), // +2q
            (150, 1.0, 149.0 / 30.0 - 4.0, 119.0 / 30.0, true), // T856: 29q
            (150, 0.5, 149.0 / 60.0 - 4.0, 149.0 / 60.0, false),
            (150, 2.0, 298.0 / 30.0 - 4.0, 119.0 / 30.0, true),
            (120, 2.0, 238.0 / 30.0 - 4.0, 119.0 / 30.0, true),
            (61, 2.0, 0.0, 119.0 / 30.0, false), // held at f60
            (62, 2.0, 122.0 / 30.0 - 4.0, 119.0 / 30.0, true),
        ];
        for (total, speed, want_overrun, want_clamped, want_fail) in cases {
            let overrun = provider_tail_overrun_sec(
                total,
                30.0,
                0.0,
                0.0,
                Some(4.0),
                speed,
            )
            .expect("bound known");
            assert!(
                (overrun - want_overrun).abs() < 1e-9,
                "total {total} speed {speed}: overrun {overrun}, expected {want_overrun}"
            );
            assert_eq!(
                overrun > q + 1e-9,
                want_fail,
                "total {total} speed {speed}: gate decision for overrun {overrun}"
            );
            let clamped = clamped_provider_time_sec(
                last_t(total),
                0.0,
                0.0,
                Some(4.0),
                30.0,
                speed,
            );
            assert!(
                (clamped - want_clamped).abs() < 1e-9,
                "total {total} speed {speed}: clamped {clamped}, expected {want_clamped}"
            );
        }
        // Unknown bound / zero frames: no gate input.
        assert_eq!(
            provider_tail_overrun_sec(150, 30.0, 0.0, 0.0, None, 1.0),
            None
        );
        assert_eq!(
            provider_tail_overrun_sec(0, 30.0, 0.0, 0.0, Some(4.0), 1.0),
            None
        );
        // Degenerate bounds: 0.01 floors the ceiling to the in-point;
        // 0.0 is "unknown" to the clamp filter but the raw stored bound
        // still feeds the gate.
        assert_eq!(
            clamped_provider_time_sec(1.0, 0.0, 0.0, Some(0.01), 30.0, 1.0),
            0.0
        );
        assert!(
            (clamped_provider_time_sec(1.0, 0.0, 0.0, Some(0.0), 30.0, 1.0) - 1.0).abs() < 1e-9
        );
        let raw_overrun =
            provider_tail_overrun_sec(61, 30.0, 0.0, 0.0, Some(0.0), 1.0).expect("raw bound");
        assert!((raw_overrun - 2.0).abs() < 1e-9);
        assert!(raw_overrun > q + 1e-9, "raw 0.0 bound must gate");
    }

    #[test]
    fn k7_tail_retry_step_vectors() {
        let q = 1.0 / 30.0;
        let first = export_tail_retry_step(119.0 / 30.0, 0.0, q).expect("step 1");
        assert!((first - 118.0 / 30.0).abs() < 1e-12);
        let second = export_tail_retry_step(first, 0.0, q).expect("step 2");
        assert!((second - 117.0 / 30.0).abs() < 1e-12);
        assert_eq!(export_tail_retry_step(0.01, 0.0, q), Some(0.0));
        assert_eq!(export_tail_retry_step(0.0, 0.0, q), None);
        assert_eq!(export_tail_retry_step(10.0, 10.0, q), None);
        // Sanitizers behind the quantum.
        assert_eq!(sanitized_export_fps(f64::NAN), 30.0);
        assert_eq!(sanitized_export_fps(0.0), 30.0);
        assert!((export_frame_quantum_sec(f64::NAN) - q).abs() < 1e-15);
    }

    #[test]
    fn k7_export_source_bound_and_speed_capture() {
        // Spec §9.2: direct `export_source()` capture via the T1561
        // typed-project construction pattern + `rebuild_from_project`.
        let build = |metadata_duration: f64,
                     clip_duration: f64,
                     out_point: f64,
                     speed: Option<f64>,
                     image: bool| {
            let mut app = NativeEditorApp::blank(settings::Settings::default());
            let state =
                welcome::DefaultProjectState::new(welcome::NewProjectSpec::vertical());
            let mut file = minimal_project_file(&state);
            let pool_item =
                media_pool::MediaItem::new("openreel-k7-no-such-source.mp4");
            let mut media_item =
                model_media_item(&pool_item, "media-1".to_string(), (1280, 720));
            media_item.metadata.duration = metadata_duration;
            if image {
                media_item.media_type = model::MediaType::Image;
            }
            file.project.media_library.items.push(media_item);
            let mut clip = model_clip_for_pool(
                "clip-1".to_string(),
                "media-1".to_string(),
                "track-1".to_string(),
                "clip one".to_string(),
                0.0,
                clip_duration,
            );
            clip.out_point = out_point;
            clip.speed = speed;
            file.project.timeline.tracks[0].clips.push(clip);
            app.project_file = Some(file);
            app.rebuild_from_project();
            app
        };

        // Poisoned trim claim 5.0 vs metadata 4.0: min wins, not derived.
        let app = build(4.0, 5.0, 5.0, Some(2.0), false);
        let source = app.export_source().expect("typed visual clip");
        assert_eq!(source.speed, 2.0);
        assert_eq!(source.source_bound_sec, Some(4.0));
        assert!(!source.source_bound_is_derived);

        // No valid trim (out_point 0.0) and no metadata: derived span
        // in + duration * speed = 0 + 3.0 * 2.0, flagged.
        let app = build(0.0, 3.0, 0.0, Some(2.0), false);
        let source = app.export_source().expect("derived-bound clip");
        assert_eq!(source.speed, 2.0);
        assert_eq!(source.source_bound_sec, Some(6.0));
        assert!(source.source_bound_is_derived);

        // Image-kind mirror clip: bound stays unknown even with metadata.
        let app = build(4.0, 5.0, 5.0, Some(2.0), true);
        let source = app.export_source().expect("image clip");
        assert_eq!(source.source_bound_sec, None);
        assert!(!source.source_bound_is_derived);
    }

    #[test]
    fn k7_start_export_gate_fails_before_enqueue() {
        // Spec §9.3 mirror-only legacy shape: no typed project, one
        // visual mirror clip, unprobed pool => derived bound 4.0s.
        let build = |transport_duration: f64| {
            let mut app = NativeEditorApp::blank(settings::Settings::default());
            app.timeline_clips.push(timeline::TimelineClip::new(
                0,
                0.0,
                4.0,
                "clip",
                egui::Color32::RED,
            ));
            app.clip_media.push(ClipMediaRef {
                model_clip_id: None,
                model_media_id: None,
                path: Some(PathBuf::from("test-clip.mp4")),
                kind: inspector::ClipKind::Video,
                text_id: None,
            });
            app.transport.set_duration(transport_duration);
            app
        };

        // 5.0s timeline vs derived 4.0s bound (~29 quanta past end):
        // named failure before enqueue/spawn/output overwrite.
        let mut app = build(5.0);
        let source = app.export_source().expect("mirror visual clip");
        assert_eq!(source.source_bound_sec, Some(4.0));
        assert!(source.source_bound_is_derived);
        app.start_export();
        match &app.export_dialog.result {
            Some(Err(message)) => {
                assert!(message.contains("past the end"), "{message}");
                assert!(message.contains("4.00"), "{message}");
                assert!(message.contains("unprobed"), "{message}");
            }
            other => panic!("expected past-end gate failure, got {other:?}"),
        }
        assert_eq!(app.export_job_id, None);
        assert!(app.export_runner.is_none());
        assert!(app.export_handle.is_none());
        {
            let queue = app
                .export_queue
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            assert!(queue.jobs.is_empty(), "gate enqueues nothing");
        }

        // Companion: 4.0s timeline passes the gate. Width 0 makes
        // `confirm_and_start_export` reject on settings before any
        // enqueue/spawn, proving the gate passed (result is the
        // settings error, not the past-end error) without depending
        // on a real ffmpeg/worker (spec §9.3 harness sketch).
        let mut app = build(4.0);
        app.export_dialog.settings.width = 0;
        app.start_export();
        match &app.export_dialog.result {
            Some(Err(message)) => assert!(
                !message.contains("past the end"),
                "gate must pass at the bound, got {message}"
            ),
            other => panic!("expected settings rejection after gate pass, got {other:?}"),
        }
        assert_eq!(app.export_job_id, None);
        {
            let queue = app
                .export_queue
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            assert!(queue.jobs.is_empty());
        }
    }

    #[test]
    fn export_source_picks_selected_visual_else_first_visual_else_preview() {
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        assert_eq!(app.export_source(), None, "no clips and no preview source");

        let media = |path: Option<&str>, kind: inspector::ClipKind| ClipMediaRef {
            model_clip_id: None,
            model_media_id: None,
            path: path.map(PathBuf::from),
            kind,
            text_id: None,
        };
        app.timeline_clips.push(timeline::TimelineClip::new(
            0,
            0.0,
            3.0,
            "audio",
            egui::Color32::GRAY,
        ));
        app.clip_media
            .push(media(Some("a.mp3"), inspector::ClipKind::Audio));
        app.timeline_clips.push(timeline::TimelineClip::new(
            0,
            3.0,
            4.0,
            "first",
            egui::Color32::RED,
        ));
        app.clip_media
            .push(media(Some("first.mp4"), inspector::ClipKind::Video));
        app.timeline_clips.push(timeline::TimelineClip::new(
            0,
            7.0,
            2.0,
            "second",
            egui::Color32::GREEN,
        ));
        app.clip_media
            .push(media(Some("second.mp4"), inspector::ClipKind::Image));

        // No selection -> first visual clip (the audio clip is skipped).
        let source = app.export_source().expect("first visual clip");
        assert_eq!(source.path, PathBuf::from("first.mp4"));
        assert_eq!(source.clip_start_sec, 3.0);
        assert_eq!(source.in_point_sec, 0.0);
        // T1719: `export_source` alone leaves the effects snapshot
        // empty (blank/default); `start_export` fills it from
        // `effect_state` before the provider captures the source.
        assert!(source.effects.is_empty(), "effects snapshot is filled by start_export");
        assert!(!export_grab_uses_effects(&source.effects));

        // A selected non-visual clip also falls back to the first visual.
        app.selected_clip = Some(0);
        assert_eq!(
            app.export_source().expect("fallback").path,
            PathBuf::from("first.mp4")
        );

        // A selected visual clip wins.
        app.selected_clip = Some(2);
        let source = app.export_source().expect("selected visual clip");
        assert_eq!(source.path, PathBuf::from("second.mp4"));
        assert_eq!(source.clip_start_sec, 7.0);

        // Preview-spike path: no clips, but the preview pane has a source.
        let mut spike = NativeEditorApp::blank(settings::Settings::default());
        spike.preview.set_source(PathBuf::from("spike.mov"), 640, 360);
        let source = spike.export_source().expect("preview source");
        assert_eq!(source.path, PathBuf::from("spike.mov"));
        assert_eq!(source.clip_start_sec, 0.0);
        assert!(source.effects.is_empty(), "preview-spike source also starts empty");
    }

    #[test]
    fn export_grab_uses_effects_only_for_visible_chain() {
        // T1719 / triage 3.6.1: the provider grabs through the
        // effects variant exactly when the captured snapshot would
        // emit a filter chain.
        assert!(!export_grab_uses_effects(&[]), "empty snapshot: plain grab");
        assert!(
            !export_grab_uses_effects(&[crate::effects::EffectState::default()]),
            "blank/neutral effect_state: plain grab"
        );
        let mut disabled = crate::effects::EffectState::default();
        disabled.brightness = 50.0;
        disabled.enabled = false;
        assert!(
            !export_grab_uses_effects(&[disabled]),
            "disabled brightness is inert: plain grab"
        );

        let mut bright = crate::effects::EffectState::default();
        bright.brightness = 25.0;
        assert!(
            export_grab_uses_effects(std::slice::from_ref(&bright)),
            "enabled brightness yields a chain: effected grab"
        );
        // The exact slice shape `start_export` captures.
        assert!(export_grab_uses_effects(&[bright]));
    }

    #[test]
    fn export_duration_widens_by_furthest_clip_end() {
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        assert_eq!(app.export_duration_sec(), 0.0);
        app.timeline_clips.push(timeline::TimelineClip::new(
            0,
            5.0,
            4.0,
            "clip",
            egui::Color32::RED,
        ));
        assert_eq!(app.export_duration_sec(), 9.0);
        app.transport.set_duration(20.0);
        assert_eq!(app.export_duration_sec(), 20.0);
    }

    #[test]
    fn app_shortcut_classifier_requires_command_and_exact_shift_alt() {
        use egui::Modifiers;

        let ctrl = Modifiers {
            ctrl: true,
            ..Modifiers::NONE
        };
        let ctrl_shift = Modifiers {
            ctrl: true,
            shift: true,
            ..Modifiers::NONE
        };
        let command = Modifiers {
            command: true,
            ..Modifiers::NONE
        };
        let ctrl_alt = Modifiers {
            ctrl: true,
            alt: true,
            ..Modifiers::NONE
        };

        assert_eq!(
            app_shortcut_for(egui::Key::S, ctrl),
            Some(AppShortcut::Save)
        );
        assert_eq!(
            app_shortcut_for(egui::Key::S, ctrl_shift),
            Some(AppShortcut::SaveAs)
        );
        assert_eq!(
            app_shortcut_for(egui::Key::O, ctrl),
            Some(AppShortcut::Open)
        );
        assert_eq!(
            app_shortcut_for(egui::Key::E, command),
            Some(AppShortcut::Export),
            "platform command (Cmd on macOS) counts like Ctrl"
        );
        assert_eq!(
            app_shortcut_for(egui::Key::Z, ctrl),
            Some(AppShortcut::Undo)
        );
        assert_eq!(
            app_shortcut_for(egui::Key::Z, ctrl_shift),
            Some(AppShortcut::Redo)
        );
        assert_eq!(
            app_shortcut_for(egui::Key::Y, ctrl),
            Some(AppShortcut::Redo)
        );
        // T2190 plain chords (backing actions exist: welcome switch,
        // `select_all_clips`, `collab_open` toggle).
        assert_eq!(
            app_shortcut_for(egui::Key::N, ctrl),
            Some(AppShortcut::New)
        );
        assert_eq!(
            app_shortcut_for(egui::Key::A, ctrl),
            Some(AppShortcut::SelectAll)
        );
        assert_eq!(
            app_shortcut_for(egui::Key::A, command),
            Some(AppShortcut::SelectAll),
            "platform command (Cmd on macOS) counts like Ctrl"
        );
        assert_eq!(
            app_shortcut_for(egui::Key::J, ctrl),
            Some(AppShortcut::ToggleCollab)
        );

        // Exactness: bare keys and Alt combos never match, and Shift
        // does not leak into the plain Open/Export/Y chords (nor the
        // T2190 N/A/J chords). Cut/Copy/Paste (X/C/V) are deliberately
        // unclassified: no clip clipboard backing exists yet.
        assert_eq!(app_shortcut_for(egui::Key::S, Modifiers::NONE), None);
        assert_eq!(app_shortcut_for(egui::Key::S, ctrl_alt), None);
        assert_eq!(app_shortcut_for(egui::Key::Z, Modifiers::NONE), None);
        assert_eq!(app_shortcut_for(egui::Key::O, ctrl_shift), None);
        assert_eq!(app_shortcut_for(egui::Key::E, ctrl_shift), None);
        assert_eq!(app_shortcut_for(egui::Key::Y, ctrl_shift), None);
        assert_eq!(app_shortcut_for(egui::Key::N, ctrl_shift), None);
        assert_eq!(app_shortcut_for(egui::Key::A, ctrl_shift), None);
        assert_eq!(app_shortcut_for(egui::Key::J, ctrl_shift), None);
        assert_eq!(app_shortcut_for(egui::Key::N, Modifiers::NONE), None);
        assert_eq!(app_shortcut_for(egui::Key::A, ctrl_alt), None);
        assert_eq!(app_shortcut_for(egui::Key::J, ctrl_alt), None);
        assert_eq!(app_shortcut_for(egui::Key::X, ctrl), None);
        assert_eq!(app_shortcut_for(egui::Key::C, ctrl), None);
        assert_eq!(app_shortcut_for(egui::Key::V, ctrl), None);
    }

    #[test]
    fn app_shortcut_chords_drive_undo_redo_and_export() {
        // Injection mirrors the `transport` keyboard tests (`ctx.run`
        // + `RawInput` key events) against the isolated handler fn
        // on a `blank()` app — no full `update()`. The Save/Open
        // chords are deliberately not injected here: they open
        // blocking native dialogs.
        use egui::{Event, Modifiers, RawInput};

        fn key_event(key: egui::Key, modifiers: Modifiers) -> Event {
            Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }
        }

        fn press(ctx: &egui::Context, app: &mut NativeEditorApp, event: Event) {
            // A non-repeat press is a fresh tap, so prepend its release:
            // egui tracks `keys_down` across frames and rewrites a press
            // of an already-down key to `repeat = true`, which
            // `handle_app_shortcuts` correctly ignores — without the
            // release the second Z press below (Ctrl+Shift+Z redo) would
            // be dropped as a held-key repeat and never reach `do_redo`.
            // Mirrors the `transport` keyboard tests' `press` helper.
            let mut events = Vec::new();
            if let Event::Key {
                key,
                modifiers,
                pressed: true,
                repeat: false,
                ..
            } = &event
            {
                events.push(Event::Key {
                    key: *key,
                    physical_key: None,
                    pressed: false,
                    repeat: false,
                    modifiers: *modifiers,
                });
            }
            events.push(event);
            let _ = ctx.run(
                RawInput {
                    events,
                    ..Default::default()
                },
                |_| {},
            );
            app.handle_app_shortcuts(ctx);
        }

        let ctrl = Modifiers {
            ctrl: true,
            ..Modifiers::NONE
        };
        let ctrl_shift = Modifiers {
            ctrl: true,
            shift: true,
            ..Modifiers::NONE
        };

        let ctx = egui::Context::default();
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        app.timeline_clips.push(timeline::TimelineClip::new(
            0,
            0.0,
            4.0,
            "clip",
            egui::Color32::RED,
        ));
        app.sync_undo_clips_from_timeline();
        let shared = app.undo_clips.clone();
        app.undo_stack.execute(Box::new(
            undo::MoveClipCommand::<timeline::TimelineClip>::with_apply(
                shared,
                "0".to_string(),
                0.0,
                2.0,
                0,
                1,
                apply_timeline_move,
            ),
        ));
        app.timeline_clips = app.undo_clips.borrow().clone();
        assert_eq!(app.timeline_clips[0].start_sec, 2.0);
        assert_eq!(app.timeline_clips[0].track, 1);
        assert!(!app.dirty, "direct stack execute does not dirty by itself");

        // Ctrl+Z undoes through `do_undo` (status + dirty, like the menu).
        press(&ctx, &mut app, key_event(egui::Key::Z, ctrl));
        assert_eq!(app.timeline_clips[0].start_sec, 0.0);
        assert_eq!(app.timeline_clips[0].track, 0, "undo restores the track too");
        assert_eq!(app.status_line, "Undo");
        assert!(app.dirty, "undo marks dirty like the menu path");

        // Ctrl+Shift+Z redoes through `do_redo`.
        press(&ctx, &mut app, key_event(egui::Key::Z, ctrl_shift));
        assert_eq!(app.timeline_clips[0].start_sec, 2.0);
        assert_eq!(
            app.timeline_clips[0].track, 1,
            "redo re-applies the track too"
        );
        assert_eq!(app.status_line, "Redo");

        // Ctrl+Y is the redo alias.
        press(&ctx, &mut app, key_event(egui::Key::Z, ctrl));
        assert_eq!(app.timeline_clips[0].start_sec, 0.0);
        press(&ctx, &mut app, key_event(egui::Key::Y, ctrl));
        assert_eq!(app.timeline_clips[0].start_sec, 2.0);
        assert_eq!(app.status_line, "Redo");

        // Ctrl+E opens the export dialog (state check only).
        assert!(!app.export_open);
        press(&ctx, &mut app, key_event(egui::Key::E, ctrl));
        assert!(app.export_open);

        // T2190 Ctrl+A select all: fills the timeline multi-selection
        // set with every clip and keeps a valid primary selection.
        app.timeline_clips.push(timeline::TimelineClip::new(
            0,
            4.0,
            4.0,
            "clip2",
            egui::Color32::GREEN,
        ));
        press(&ctx, &mut app, key_event(egui::Key::A, ctrl));
        assert_eq!(app.timeline.selection_set.selected_sorted(), vec![0, 1]);
        assert_eq!(app.selected_clip, Some(0));
        assert_eq!(app.timeline.selected, Some(0));
        assert_eq!(app.status_line, "Selected all 2 clips");

        // T2190 Ctrl+J toggles the collaboration window both ways.
        assert!(!app.collab_open);
        press(&ctx, &mut app, key_event(egui::Key::J, ctrl));
        assert!(app.collab_open);
        press(&ctx, &mut app, key_event(egui::Key::J, ctrl));
        assert!(!app.collab_open);

        // T2190 Ctrl+N mirrors File > New Project: switch to the
        // welcome screen (project creation stays a welcome flow).
        app.screen = welcome::AppScreen::Editor;
        press(&ctx, &mut app, key_event(egui::Key::N, ctrl));
        assert!(app.screen.is_welcome());
        assert_eq!(
            app.status_line,
            "Choose a format or open a recent project."
        );
    }

    #[test]
    fn app_shortcuts_fire_with_non_text_focus_but_not_text_focus() {
        // T2272 poll-level regression: egui 0.29's
        // `wants_keyboard_input` is true for *any* focused widget, so
        // the old gate suppressed every app chord after a
        // button/slider/canvas click until focus cleared. The gate now
        // blocks only for a focused text edit. Harness mirrors
        // `app_shortcut_chords_drive_undo_redo_and_export` (release-
        // then-press injection) and transport's focused-widget tests
        // (`request_focus()` in one frame, handler at the top of the
        // next, before the panel re-renders); Ctrl+J/`collab_open` is
        // the observable (no native dialog).
        use egui::{CentralPanel, Event, Modifiers, RawInput};

        fn ctrl_j_events(ctrl: Modifiers) -> Vec<Event> {
            vec![
                Event::Key {
                    key: egui::Key::J,
                    physical_key: None,
                    pressed: false,
                    repeat: false,
                    modifiers: ctrl,
                },
                Event::Key {
                    key: egui::Key::J,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: ctrl,
                },
            ]
        }

        let ctrl = Modifiers {
            ctrl: true,
            ..Modifiers::NONE
        };
        let ctx = egui::Context::default();
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        assert!(!app.collab_open);

        // Focused button: Ctrl+J still fires.
        let mut button_id = None;
        let _ = ctx.run(RawInput::default(), |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                let response = ui.button("Activate");
                button_id = Some(response.id);
                response.request_focus();
            });
        });
        let mut focused_at_gate = None;
        let mut wants_any_focus = false;
        let _ = ctx.run(
            RawInput {
                events: ctrl_j_events(ctrl),
                ..Default::default()
            },
            |ctx| {
                focused_at_gate = ctx.memory(|m| m.focused());
                wants_any_focus = ctx.wants_keyboard_input();
                app.handle_app_shortcuts(ctx);
                CentralPanel::default().show(ctx, |ui| {
                    let _ = ui.button("Activate");
                });
            },
        );
        assert_eq!(
            focused_at_gate, button_id,
            "harness: button must hold focus at the gate"
        );
        assert!(
            wants_any_focus,
            "harness: a focused button makes egui 0.29 wants_keyboard_input true"
        );
        assert!(
            app.collab_open,
            "T2272: Ctrl+J must fire with a button focused"
        );

        // Focused text edit: Ctrl+J stays with the field (no toggle).
        app.collab_open = false;
        let mut text = String::from("hi");
        let mut text_id = None;
        let _ = ctx.run(RawInput::default(), |ctx| {
            CentralPanel::default().show(ctx, |ui| {
                let response = ui.add(egui::TextEdit::singleline(&mut text));
                text_id = Some(response.id);
                response.request_focus();
            });
        });
        let _ = ctx.run(
            RawInput {
                events: ctrl_j_events(ctrl),
                ..Default::default()
            },
            |ctx| {
                focused_at_gate = ctx.memory(|m| m.focused());
                app.handle_app_shortcuts(ctx);
                CentralPanel::default().show(ctx, |ui| {
                    let _ = ui.add(egui::TextEdit::singleline(&mut text));
                });
            },
        );
        assert_eq!(
            focused_at_gate, text_id,
            "harness: text edit must hold focus at the gate"
        );
        assert!(
            !app.collab_open,
            "T2272: Ctrl+J must not fire while a text edit is focused"
        );
    }

    // -- T1404 wiring (T1247b/T1248/T1250/T1263/T1268) -------------------

    #[test]
    fn captions_window_applies_take_changed_then_marks_dirty() {
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        let state =
            welcome::DefaultProjectState::new(welcome::NewProjectSpec::vertical());
        app.project_file = Some(minimal_project_file(&state));
        app.captions_open = true;
        let _added = app.captions_panel.add_caption_at_playhead(1.0);
        assert!(app.captions_panel.has_changed());
        let ctx = egui::Context::default();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            },
            |ctx| app.captions_window(ctx),
        );
        assert!(app.dirty, "caption edit must dirty after write-back");
        assert!(!app.captions_panel.has_changed(), "signal consumed");
        let file = app.project_file.as_ref().expect("typed project");
        assert_eq!(file.project.timeline.subtitles.len(), 1);
    }

    #[test]
    fn captions_window_applies_pending_style_cards_after_captions_writeback() {
        // T2229 (T2207 audit #3): queued style cards must land on the
        // model subtitles in the same write-back pass. The model starts
        // empty, so `apply_captions_to_model` APPENDS both cues with
        // `style: None` (`CaptionCueView::to_model`) — the cards only
        // survive if applied after that materialisation, onto
        // `project.timeline.subtitles`.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        let state =
            welcome::DefaultProjectState::new(welcome::NewProjectSpec::vertical());
        app.project_file = Some(minimal_project_file(&state));
        app.captions_open = true;
        app.captions_panel.cues = vec![
            crate::captions::CaptionCueView::new(0.0, 1.0, "first", None),
            crate::captions::CaptionCueView::new(2.0, 3.0, "second", None),
        ];
        app.captions_panel.selected = Some(0);
        assert!(
            app.captions_panel
                .apply_style_card_to_selected(crate::captions::CaptionStylePreset::Bold)
        );
        app.captions_panel.toggle_batch_select(1);
        assert_eq!(
            app.captions_panel
                .apply_style_card_to_batch(crate::captions::CaptionStylePreset::Minimal),
            1
        );
        assert_eq!(app.captions_panel.pending_style_cards.len(), 2);
        let ctx = egui::Context::default();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            },
            |ctx| app.captions_window(ctx),
        );
        assert!(app.dirty, "styled captions must dirty after write-back");
        assert!(!app.captions_panel.has_changed(), "signal consumed");
        assert!(
            app.captions_panel.pending_style_cards.is_empty(),
            "cards consumed exactly once"
        );
        let file = app.project_file.as_ref().expect("typed project");
        let subtitles = &file.project.timeline.subtitles;
        assert_eq!(subtitles.len(), 2);
        assert_eq!(subtitles[0].text, "first");
        assert_eq!(
            subtitles[0].style,
            Some(crate::captions::style_card_to_model(
                crate::captions::CaptionStylePreset::Bold
            ))
        );
        assert_eq!(
            subtitles[1].style,
            Some(crate::captions::style_card_to_model(
                crate::captions::CaptionStylePreset::Minimal
            ))
        );

        // Card-only trigger: a queued card with the cue-changed flag
        // already clear still writes back and dirties — the subtitles
        // already exist in the model, so no cue materialisation is
        // needed for the card to land.
        app.dirty = false;
        assert!(
            app.captions_panel
                .apply_style_card_to_selected(crate::captions::CaptionStylePreset::Pop)
        );
        app.captions_panel.mark_clean();
        assert!(!app.captions_panel.has_changed());
        let ctx = egui::Context::default();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            },
            |ctx| app.captions_window(ctx),
        );
        assert!(app.dirty, "styled subtitle must dirty");
        assert!(
            app.captions_panel.pending_style_cards.is_empty(),
            "card consumed exactly once"
        );
        let file = app.project_file.as_ref().expect("typed project");
        let subtitles = &file.project.timeline.subtitles;
        assert_eq!(
            subtitles[0].style,
            Some(crate::captions::style_card_to_model(
                crate::captions::CaptionStylePreset::Pop
            ))
        );
        assert_eq!(
            subtitles[1].style,
            Some(crate::captions::style_card_to_model(
                crate::captions::CaptionStylePreset::Minimal
            )),
            "cue without a queued card keeps its style"
        );
    }

    #[test]
    fn captions_window_without_pending_style_cards_stays_clean() {
        // T2229: no queued cards and no cue change -> no write-back, no
        // dirty (the pre-fix false-dirty: a card click dirtied the
        // project while styling nothing on the model).
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        let state =
            welcome::DefaultProjectState::new(welcome::NewProjectSpec::vertical());
        app.project_file = Some(minimal_project_file(&state));
        app.captions_open = true;
        app.captions_panel.cues = vec![crate::captions::CaptionCueView::new(
            0.0,
            1.0,
            "first",
            None,
        )];
        assert!(!app.captions_panel.has_changed());
        assert!(app.captions_panel.pending_style_cards.is_empty());
        assert!(!app.dirty);
        let ctx = egui::Context::default();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            },
            |ctx| app.captions_window(ctx),
        );
        assert!(!app.dirty, "no change must not dirty");
        assert!(!app.captions_panel.has_changed(), "signal consumed");
        assert!(app.captions_panel.pending_style_cards.is_empty());
        let file = app.project_file.as_ref().expect("typed project");
        assert_eq!(
            file.project.timeline.subtitles.len(),
            0,
            "no write-back without a change"
        );
    }

    #[test]
    fn rebuild_seeds_markers_last_snapshot() {
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        let state =
            welcome::DefaultProjectState::new(welcome::NewProjectSpec::vertical());
        let mut file = minimal_project_file(&state);
        file.project.timeline.markers = vec![
            crate::markers::MarkerView::new_with_id("m1", 1.5, "Intro", "#ff0000")
                .to_model(),
        ];
        app.project_file = Some(file);
        app.rebuild_from_project();
        assert_eq!(app.markers_panel.markers.len(), 1);
        assert_eq!(app.markers_last_snapshot, app.markers_panel.markers);
        assert!(!app.dirty, "seeding alone must not dirty");
    }

    #[test]
    fn markers_window_no_project_renders_beat_skip_label_without_dirty() {
        // T2100: mirror-only mode (`project_file == None`, the `blank`
        // default) — the beat section is skipped in favour of the weak
        // "Beat markers need a project" label. Headless egui cannot
        // assert drawn text, so this asserts the observable contract of
        // that path (mirrors the `captions_window` smoke above): the
        // window renders without panicking, stays open (no close
        // click), no typed project materialises, and nothing dirties —
        // there is no typed vec for the section to mutate, and the
        // (unchanged) markers panel does not dirty either.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        assert!(app.project_file.is_none(), "blank app is mirror-only");
        app.markers_open = true;
        let ctx = egui::Context::default();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            },
            |ctx| app.markers_window(ctx),
        );
        assert!(app.markers_open, "window stays open with no clicks");
        assert!(
            app.project_file.is_none(),
            "skip path must not materialise a typed project"
        );
        assert!(!app.dirty, "skip-label path must not dirty");
    }

    #[test]
    fn markers_window_typed_project_beats_render_unchanged_no_click() {
        // T2100: with a typed project the beat section renders on
        // `timeline.beat_markers` (fed by `transport.playhead_sec`);
        // a headless no-click pass must leave the (already time-sorted,
        // as `beats_from_times` emits) beats exactly unchanged and must
        // not dirty — the pre/post clone compare in `markers_window`
        // sees no change. The section sorts in place, so an unsorted
        // fixture would legitimately read as changed; sorted here.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        let state =
            welcome::DefaultProjectState::new(welcome::NewProjectSpec::vertical());
        let mut file = minimal_project_file(&state);
        let beats = crate::markers::beats_from_times(&[0.5, 2.0]);
        assert_eq!(beats.len(), 2);
        file.project.timeline.beat_markers = Some(beats.clone());
        app.project_file = Some(file);
        app.markers_open = true;
        app.transport.playhead_sec = 1.0;
        let ctx = egui::Context::default();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            },
            |ctx| app.markers_window(ctx),
        );
        let after = app
            .project_file
            .as_ref()
            .expect("typed project")
            .project
            .timeline
            .beat_markers
            .as_ref()
            .expect("beat_markers stays Some after render");
        assert_eq!(after, &beats, "no-click render must not change beats");
        assert!(!app.dirty, "unchanged beats + markers must not dirty");
    }

    #[test]
    fn autosave_restart_gates_and_mark_dirty_coalesces() {
        // Disabled seed: the spawned worker must never write a real
        // autosave file during this gate/coalesce test.
        let test_settings = settings::Settings {
            autosave: false,
            ..Default::default()
        };
        let mut app = NativeEditorApp::blank(test_settings);
        app.mark_dirty();
        assert!(app.dirty);
        assert!(app.autosave_worker.is_none());
        app.shutdown_autosave_worker();
        app.shutdown_autosave_worker(); // idempotent no-op

        let state =
            welcome::DefaultProjectState::new(welcome::NewProjectSpec::vertical());
        app.project_file = Some(minimal_project_file(&state));
        // Empty path: never spawn CWD-relative.
        app.project = Some(project_io::ProjectModel::from_value(
            PathBuf::new(),
            Value::Null,
        ));
        app.restart_autosave_worker();
        assert!(app.autosave_worker.is_none());
        // No typed model: raw value would be stale vs mirrors.
        app.project = Some(project_io::ProjectModel::from_value(
            PathBuf::from("proj.oreel"),
            Value::Null,
        ));
        app.project_file = None;
        app.restart_autosave_worker();
        assert!(app.autosave_worker.is_none());
        // Both gates pass: worker spawns and captures the path.
        app.project_file = Some(minimal_project_file(&state));
        app.restart_autosave_worker();
        assert!(app.autosave_worker.is_some());
        assert_eq!(
            app.autosave_path.as_deref(),
            Some(PathBuf::from("proj.oreel").as_path())
        );
        // First edit: synchronous snapshot (sentinel), always generated.
        app.mark_dirty();
        let slot = app.autosave_snapshot.as_ref().expect("snapshot slot");
        assert!(slot.lock().expect("slot lock").is_some());
        assert!(!app.autosave_snapshot_pending);
        // Immediate second edit: coalesced pending, no second serialize.
        app.mark_dirty();
        assert!(app.autosave_snapshot_pending);
        // Backdated: the update()-flush predicate refreshes + clears.
        app.autosave_last_snapshot =
            Some(Instant::now() - Duration::from_millis(300));
        assert!(app.autosave_snapshot_due());
        app.refresh_autosave_snapshot();
        assert!(!app.autosave_snapshot_pending);
        app.shutdown_autosave_worker();
        assert!(app.autosave_worker.is_none());
    }

    #[test]
    fn collab_after_panel_no_url_surfaces_cloud_not_configured() {
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        // Simulate the stub toggle outcome for Connect with no URL.
        app.collab_session.state.error =
            Some(crate::collab::CLOUD_NOT_CONFIGURED.to_string());
        app.collab_after_panel(false, None, None);
        assert!(!app.collab_active);
        assert!(!app.collab_session.is_connected());
        assert!(
            app.status_line.contains(crate::collab::CLOUD_NOT_CONFIGURED),
            "{}",
            app.status_line
        );
    }

    #[test]
    fn collab_disconnect_transition_drops_remotes_keeps_self_and_url() {
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        app.collab_session =
            crate::collab::CollabSession::loopback_session("t1404-room");
        app.collab_session.state.add_participant(
            crate::collab::Participant::with_default_color("Unknown", true),
        );
        app.collab_session.state.add_participant(
            crate::collab::Participant::with_default_color("Remote Peer", false),
        );
        app.collab_active = true;
        let url = app.collab_session.state.server_url.clone();
        assert!(url.is_some());
        // Panel Disconnect click: stub flips connected true -> false.
        app.collab_session.state.connected = false;
        app.collab_after_panel(true, url.clone(), None);
        assert!(!app.collab_session.is_connected());
        assert!(!app.collab_active);
        assert_eq!(app.collab_session.state.participants.len(), 1);
        assert!(app.collab_session.state.participants[0].is_self);
        assert_eq!(app.collab_session.state.server_url, url);
        assert_eq!(app.status_line, "Collaboration disconnected");
    }

    #[test]
    fn collab_presence_tick_throttles_and_seek_bypasses() {
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        app.collab_session =
            crate::collab::CollabSession::loopback_session("t1404-presence");
        app.collab_session.state.add_participant(
            crate::collab::Participant::with_default_color("Unknown", true),
        );
        app.collab_active = true;
        app.transport.playhead_sec = 12.5;
        app.collab_presence_tick();
        assert_eq!(app.collab_session.local_playhead_sec(), 12.5);
        // Within 100 ms and <1 s movement: throttled.
        app.transport.playhead_sec = 13.0;
        app.collab_presence_tick();
        assert_eq!(app.collab_session.local_playhead_sec(), 12.5);
        // Seek-sized jump bypasses the throttle.
        app.transport.playhead_sec = 42.0;
        app.collab_presence_tick();
        assert_eq!(app.collab_session.local_playhead_sec(), 42.0);
        app.collab_disconnect(false);
    }

    // -- slice-1 inbound doc-sync intercept (T2234) -------------------

    fn remote_snapshot_project_json() -> Value {
        serde_json::json!({
            "id": "p-remote",
            "name": "Remote Room",
            "createdAt": 0,
            "modifiedAt": 0,
            "settings": {
                "width": 1920, "height": 1080, "frameRate": 30.0,
                "sampleRate": 48000, "channels": 2,
            },
            "mediaLibrary": {"items": [
                {"id": "media-r", "name": "r.mp4", "type": "video", "isPlaceholder": true},
            ]},
            "timeline": {"tracks": [
                {"id": "track-r", "type": "video", "name": "RV", "clips": [
                    {
                        "id": "clip-r", "mediaId": "media-r", "trackId": "track-r",
                        "startTime": 9.0, "duration": 2.0, "inPoint": 0.0, "outPoint": 2.0,
                        "transform": {
                            "position": {"x": 0.0, "y": 0.0},
                            "scale": {"x": 1.0, "y": 1.0},
                            "rotation": 0.0,
                            "anchor": {"x": 0.5, "y": 0.5},
                            "opacity": 1.0,
                            "fitMode": "contain",
                        },
                    },
                ]},
            ]},
        })
    }

    fn remote_sequenced_op(seq: u64, action: Value) -> crate::collab_ops::SequencedOp {
        serde_json::from_value(serde_json::json!({
            "opId": format!("c-web:{seq}:t"),
            "baseSeq": seq.saturating_sub(1),
            "actions": [action],
            "touches": ["track-r"],
            "locks": [],
            "seq": seq,
            "clientId": "c-web",
            "userId": "u-web",
            "at": 1_700_000_000_000_i64,
        }))
        .expect("test op parses")
    }

    fn remote_wire_action(action_type: &str, id: &str, params: Value) -> Value {
        serde_json::json!({
            "type": action_type,
            "id": id,
            "timestamp": 1_700_000_000_000_i64,
            "params": params,
        })
    }

    #[test]
    fn collab_remote_snapshot_and_ops_apply_to_model_and_mirrors() {
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        app.collab_session =
            crate::collab::CollabSession::loopback_session("t2234-remote-apply");
        app.collab_session.state.add_participant(
            crate::collab::Participant::with_default_color("Unknown", true),
        );
        app.collab_active = true;

        let welcome_op = remote_sequenced_op(
            11,
            remote_wire_action(
                "clip/move",
                "act-rm",
                serde_json::json!({"clipId": "clip-r", "startTime": 1.0}),
            ),
        );
        let welcome = crate::collab::CollabEvent::RemoteWelcome {
            seq: 11,
            snapshot: Some(crate::collab_ops::WireSnapshot {
                seq: 10,
                project: remote_snapshot_project_json(),
            }),
            ops: vec![welcome_op],
            role: "editor".to_string(),
            needs_init: false,
        };
        let live_op = crate::collab::CollabEvent::RemoteOp(remote_sequenced_op(
            12,
            remote_wire_action(
                "clip/add",
                "act-ra",
                serde_json::json!({
                    "trackId": "track-r", "mediaId": "media-r",
                    "startTime": 5.0, "clipId": "clip-r2",
                }),
            ),
        ));
        app.apply_collab_remote_events(&[welcome, live_op]);

        let file = app.project_file.as_ref().expect("snapshot project");
        assert_eq!(file.project.name, "Remote Room");
        let clips = &file.project.timeline.tracks[0].clips;
        assert_eq!(clips.len(), 2);
        let moved = clips.iter().find(|c| c.id == "clip-r").expect("moved clip");
        assert_eq!(moved.start_time, 1.0, "welcome tail move applied");
        let added = clips.iter().find(|c| c.id == "clip-r2").expect("added clip");
        assert_eq!(added.start_time, 5.0, "live clip/add applied");
        assert_eq!(app.collab_session.remote_confirmed_seq(), Some(12));
        assert!(app.dirty, "remote apply marks dirty (spec order)");
        assert!(app.screen.is_editor());
        assert_eq!(app.timeline_clips.len(), 2, "mirrors rebuilt from model");
        // The rebuild inside the intercept must not kill the
        // session it just applied events from.
        assert!(app.collab_session.is_connected());
        assert!(app.collab_active);
    }

    #[test]
    fn collab_remote_snapshot_refused_when_dirty() {
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        app.collab_session =
            crate::collab::CollabSession::loopback_session("t2234-remote-dirty");
        app.collab_active = true;
        app.project_file = Some(model::ProjectFile {
            version: model::SCHEMA_VERSION.to_string(),
            minimum_reader_version: None,
            capabilities: None,
            project: serde_json::from_value(remote_snapshot_project_json())
                .expect("local project parses"),
            extra: BTreeMap::new(),
        });
        app.dirty = true;

        let mut other = remote_snapshot_project_json();
        other["name"] = serde_json::json!("Other Room");
        app.apply_collab_remote_events(&[crate::collab::CollabEvent::RemoteWelcome {
            seq: 10,
            snapshot: Some(crate::collab_ops::WireSnapshot {
                seq: 10,
                project: other,
            }),
            ops: Vec::new(),
            role: "editor".to_string(),
            needs_init: false,
        }]);

        let file = app.project_file.as_ref().expect("local project kept");
        assert_eq!(file.project.name, "Remote Room", "dirty snapshot refused (D2)");
        assert_eq!(app.collab_session.remote_confirmed_seq(), None);
        assert!(
            app.status_line.contains("ignored"),
            "honest status: {}",
            app.status_line
        );
        assert!(app.timeline_clips.is_empty(), "no rebuild on refusal");
    }

    #[test]
    fn collab_remote_op_gap_and_duplicate_are_dropped() {
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        app.collab_session =
            crate::collab::CollabSession::loopback_session("t2234-remote-gap");
        app.collab_active = true;
        app.apply_collab_remote_events(&[crate::collab::CollabEvent::RemoteWelcome {
            seq: 10,
            snapshot: Some(crate::collab_ops::WireSnapshot {
                seq: 10,
                project: remote_snapshot_project_json(),
            }),
            ops: Vec::new(),
            role: "editor".to_string(),
            needs_init: false,
        }]);
        assert_eq!(app.collab_session.remote_confirmed_seq(), Some(10));
        // Clean again for the live-op phase (snapshot mark_dirty
        // is not what gates ops; ops have no dirty guard).
        app.dirty = false;

        let remove = |seq: u64| {
            crate::collab::CollabEvent::RemoteOp(remote_sequenced_op(
                seq,
                remote_wire_action(
                    "clip/remove",
                    &format!("act-rm{seq}"),
                    serde_json::json!({"clipId": "clip-r"}),
                ),
            ))
        };
        // Gap: seq 13 while confirmed 10 (11/12 missing).
        app.apply_collab_remote_events(&[remove(13)]);
        assert_eq!(app.collab_session.remote_confirmed_seq(), Some(10));
        assert!(app.status_line.contains("gap"), "{}", app.status_line);
        let file = app.project_file.as_ref().expect("project");
        assert_eq!(file.project.timeline.tracks[0].clips.len(), 1, "gap op dropped");

        // Duplicate of the snapshot seq: skipped silently.
        let status_before = app.status_line.clone();
        app.apply_collab_remote_events(&[remove(10)]);
        assert_eq!(app.collab_session.remote_confirmed_seq(), Some(10));
        assert_eq!(app.status_line, status_before);
        let file = app.project_file.as_ref().expect("project");
        assert_eq!(file.project.timeline.tracks[0].clips.len(), 1);
    }

    #[test]
    fn rebuild_disconnects_collab_and_resets_share() {
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        app.collab_session =
            crate::collab::CollabSession::loopback_session("t1404-rebuild");
        app.collab_session.state.add_participant(
            crate::collab::Participant::with_default_color("Unknown", true),
        );
        app.collab_session.state.add_participant(
            crate::collab::Participant::with_default_color("Remote Peer", false),
        );
        app.collab_active = true;
        app.share_state.link = Some("http://localhost:8787/#/share/old".to_string());
        app.rebuild_from_project();
        assert!(!app.collab_session.is_connected());
        assert!(!app.collab_active);
        assert_eq!(app.share_state.link, None);
        assert!(!app.share_state.is_upload_pending());
    }

    #[test]
    fn share_poll_applies_link_and_surfaces_errors() {
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        let (tx, rx) = std::sync::mpsc::channel();
        app.share_state.upload_rx = Some(rx);
        tx.send(Ok(crate::share::ShareUploadSuccess {
            url: "http://localhost:8787/#/share/uuid-1".to_string(),
            expires_at_unix: None,
        }))
        .expect("send ok");
        app.poll_share_upload(&egui::Context::default());
        assert_eq!(
            app.share_state.link.as_deref(),
            Some("http://localhost:8787/#/share/uuid-1")
        );
        assert_eq!(app.share_state.last_error, None);
        assert!(app.status_line.contains("Share link ready:"));

        // Non-expired error: link preserved, status surfaces it once.
        app.share_state.link = Some("http://localhost:8787/#/share/old".to_string());
        let (tx, rx) = std::sync::mpsc::channel();
        app.share_state.upload_rx = Some(rx);
        tx.send(Err(crate::share::SHARE_UNAVAILABLE_MESSAGE.to_string()))
            .expect("send err");
        app.poll_share_upload(&egui::Context::default());
        assert_eq!(
            app.share_state.link.as_deref(),
            Some("http://localhost:8787/#/share/old")
        );
        assert_eq!(
            app.share_state.last_error.as_deref(),
            Some(crate::share::SHARE_UNAVAILABLE_MESSAGE)
        );
        assert!(app.status_line.starts_with("Share failed: "));
    }

    #[test]
    fn share_start_upload_guards_pending() {
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        let (_tx, rx) =
            std::sync::mpsc::channel::<Result<crate::share::ShareUploadSuccess, String>>();
        app.share_state.upload_rx = Some(rx);
        assert!(!app.start_share_upload(PathBuf::from("x.mp4")));
        assert!(app.status_line.contains("already in progress"));
        assert_eq!(
            app.share_upload_path.as_deref(),
            Some(PathBuf::from("x.mp4").as_path())
        );
    }

    #[test]
    fn share_expires_hours_maps_and_clamps() {
        let mut state = crate::share::ShareState::default();
        assert_eq!(share_expires_hours(&state), None);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        state.expires_at_unix = Some(now + 7300);
        assert_eq!(share_expires_hours(&state), Some(2));
        state.expires_at_unix = Some(now - 10);
        assert_eq!(share_expires_hours(&state), Some(0));
    }

    #[test]
    fn recovered_project_path_strips_autosave_suffix() {
        assert_eq!(
            recovered_project_path(PathBuf::from("dir/movie.autosave.oreel").as_path()),
            PathBuf::from("dir/movie.oreel")
        );
        assert_eq!(
            recovered_project_path(
                PathBuf::from("dir/w5.openreel.autosave.oreel").as_path()
            ),
            PathBuf::from("dir/w5.openreel.oreel")
        );
    }

    #[test]
    fn pump_mirror_playing_gates_on_sanitized_rate_one() {
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        assert!(!app.pump_mirror_playing());
        app.transport.playing = true;
        app.transport.rate = 1.0;
        assert!(app.pump_mirror_playing());
        app.transport.rate = 2.0;
        assert!(!app.pump_mirror_playing(), "shuttle degrades to grabs");
        app.transport.rate = -1.0;
        assert!(!app.pump_mirror_playing(), "reverse degrades to grabs");
        app.transport.rate = 0.0;
        assert!(app.pump_mirror_playing(), "zero rate sanitizes to 1.0");
        app.transport.rate = f64::NAN;
        assert!(app.pump_mirror_playing(), "non-finite rate sanitizes to 1.0");
        app.transport.playing = false;
        app.transport.rate = 1.0;
        assert!(!app.pump_mirror_playing());
    }

    #[test]
    fn blank_project_lock_fields_start_empty() {
        let app = NativeEditorApp::blank(settings::Settings::default());
        assert!(app.project_lock.is_none());
        assert!(app.project_lock_readonly.is_none());
    }

    #[test]
    fn save_blocked_by_lock_truth_table() {
        assert!(!save_blocked_by_lock(false, false));
        assert!(!save_blocked_by_lock(false, true));
        assert!(!save_blocked_by_lock(true, false));
        assert!(save_blocked_by_lock(true, true));
    }

    #[test]
    fn open_held_project_is_readonly_and_save_is_blocked() {
        let dir = std::env::temp_dir().join(format!(
            "openreel-t1720-held-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let project_path = dir.join("movie.oreel");
        let state =
            welcome::DefaultProjectState::new(welcome::NewProjectSpec::vertical());
        let file = minimal_project_file(&state);
        project_io::save_project_as(&file, &project_path).expect("seed project file");
        let saved_bytes = std::fs::read(&project_path).expect("seed bytes");
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let holder = project_io::ProjectLockInfo {
            pid: 424_242,
            hostname: "other-host".to_string(),
            started_at_unix: now,
            app_version: "test".to_string(),
            heartbeat_unix: now,
        };
        let lock_path =
            project_io::try_acquire_project_lock(&project_path, &holder, now)
                .expect("foreign lock");

        let mut app = NativeEditorApp::blank(settings::Settings::default());
        assert!(app.open_project_path(project_path.clone()));
        assert!(app.screen.is_editor());
        assert!(app.project_lock.is_none());
        assert!(app
            .project_lock_readonly
            .as_deref()
            .is_some_and(|h| h.contains("other-host") && h.contains("424242")));
        assert!(app.status_line.contains("read-only (open elsewhere"));
        // The save gate probe-acquires, sees the foreign holder, and
        // refuses without touching the project file.
        assert!(!app.save_project());
        assert!(app.status_line.contains("open elsewhere"));
        assert_eq!(std::fs::read(&project_path).expect("bytes"), saved_bytes);

        assert!(project_io::release_project_lock(
            &lock_path,
            holder.pid,
            holder.started_at_unix
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn open_acquires_project_lock_and_save_succeeds() {
        let dir = std::env::temp_dir().join(format!(
            "openreel-t1720-free-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let project_path = dir.join("movie.oreel");
        let state =
            welcome::DefaultProjectState::new(welcome::NewProjectSpec::vertical());
        let file = minimal_project_file(&state);
        project_io::save_project_as(&file, &project_path).expect("seed project file");

        let test_settings = settings::Settings {
            autosave: false,
            ..Default::default()
        };
        let mut app = NativeEditorApp::blank(test_settings);
        assert!(app.open_project_path(project_path.clone()));
        assert!(app.project_lock.is_some());
        assert!(app.project_lock_readonly.is_none());
        let lock_path = app
            .project_lock
            .as_ref()
            .expect("guard")
            .lock_path()
            .to_path_buf();
        assert!(!app
            .project_lock
            .as_ref()
            .expect("guard")
            .lost());
        assert!(lock_path.is_file());
        // Same-path rebuild (e.g. template apply) keeps the guard.
        app.rebuild_from_project();
        assert!(app.project_lock.is_some());
        // Held lock covers the plain-save target: no probe, write lands.
        assert!(app.save_project());
        assert!(app.project_lock.is_some());
        assert!(lock_path.is_file());

        app.shutdown_autosave_worker();
        app.project_lock = None;
        assert!(!lock_path.exists(), "dropping the guard releases the lock");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn blank_scopes_and_coach_fields_start_idle() {
        // T1968: `blank()` (the sole constructor) seeds the scopes
        // panel all-off and the coach tour idle/not-started.
        let app = NativeEditorApp::blank(settings::Settings::default());
        assert_eq!(
            app.scopes_state,
            crate::preview::ScopesPanelState::default()
        );
        assert!(!app.scopes_state.show_histogram);
        assert!(!app.scopes_state.show_waveform);
        assert!(!app.scopes_state.show_vectorscope);
        assert_eq!(app.active_coach, None);
        assert!(!app.coach_started);
    }

    #[test]
    fn scopes_toggles_flip_and_central_preview_renders() {
        // T1968: direct field sets and the `ScopesPanelState`
        // pure flips drive the mount; a headless central-preview
        // frame (the shortcuts-help render-smoke pattern) renders
        // the toggle row without clicks changing the flags. No
        // retained frame can be installed from app tests (the
        // retain path is private to `preview.rs`), so the paint
        // gate takes its `None` branch here; pixel painting itself
        // is covered by `preview.rs`'s own `paint_scopes` tests.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        app.scopes_state.show_histogram = true;
        app.scopes_state.toggle_waveform();
        app.scopes_state.toggle_vectorscope();
        assert!(app.scopes_state.show_histogram);
        assert!(app.scopes_state.show_waveform);
        assert!(app.scopes_state.show_vectorscope);
        let ctx = egui::Context::default();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            },
            |ctx| app.central_preview_ui(ctx),
        );
        assert!(app.scopes_state.show_histogram, "no click, no change");
        assert!(app.scopes_state.show_waveform, "no click, no change");
        assert!(app.scopes_state.show_vectorscope, "no click, no change");
    }

    #[test]
    fn loop_row_mount_renders_in_central_preview_without_mutating() {
        // T2306 mount smoke (the scopes headless pattern above):
        // `central_preview_ui` (Program) now hosts
        // `transport::render_loop_status_row` next to the canonical
        // status label. A click-free headless frame must come through
        // state-neutral in both branches of the row — loop off (toggle
        // tooltip only) and loop on with a marked range (label +
        // progress + clear painted); the click paths themselves are
        // covered by `transport.rs`'s `toggle_loop` /
        // `clear_loop_range` tests.
        let mut app = NativeEditorApp::blank(settings::Settings::default());
        app.transport.set_duration(60.0);
        let ctx = egui::Context::default();
        let run_frame = |app: &mut NativeEditorApp, ctx: &egui::Context| {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(800.0, 600.0),
                    )),
                    ..Default::default()
                },
                |ctx| app.central_preview_ui(ctx),
            );
        };
        run_frame(&mut app, &ctx);
        assert!(!app.transport.loop_enabled, "rendering must not toggle loop");
        assert_eq!(app.transport.loop_range_display(), None);

        assert!(app.transport.set_loop_in(12.0));
        assert!(app.transport.set_loop_out(34.5));
        assert!(app.transport.toggle_loop());
        app.transport.seek_clamped(20.0);
        run_frame(&mut app, &ctx);
        assert!(app.transport.loop_enabled, "rendering must not toggle loop");
        assert_eq!(app.transport.loop_in_sec, Some(12.0));
        assert_eq!(app.transport.loop_out_sec, Some(34.5));
        assert!(app.transport.loop_range_display().is_some());
        assert_eq!(
            app.transport.loop_status_label(),
            "Loop 00:12.0–00:34.5"
        );
    }

    #[test]
    fn coach_action_advance_table() {
        // T1968 pure tour state machine: Next mid-tour advances, Next
        // on the last mark ends the tour, Finish/Dismiss always end
        // it, None (no click) is unchanged, and any out-of-range or
        // missing index collapses to None.
        use crate::onboarding::CoachOverlayAction as A;
        assert_eq!(coach_action_advance(Some(0), 3, A::Next), Some(1));
        assert_eq!(coach_action_advance(Some(1), 3, A::Next), Some(2));
        assert_eq!(coach_action_advance(Some(2), 3, A::Next), None);
        assert_eq!(coach_action_advance(Some(0), 3, A::Finish), None);
        assert_eq!(coach_action_advance(Some(2), 3, A::Finish), None);
        assert_eq!(coach_action_advance(Some(0), 3, A::Dismiss), None);
        assert_eq!(coach_action_advance(Some(1), 3, A::Dismiss), None);
        assert_eq!(coach_action_advance(Some(0), 3, A::None), Some(0));
        assert_eq!(coach_action_advance(Some(1), 3, A::None), Some(1));
        assert_eq!(coach_action_advance(Some(3), 3, A::Next), None);
        assert_eq!(coach_action_advance(Some(5), 3, A::None), None);
        assert_eq!(coach_action_advance(Some(0), 0, A::Next), None);
        assert_eq!(coach_action_advance(None, 3, A::Next), None);
        assert_eq!(coach_action_advance(None, 3, A::None), None);
    }

    #[test]
    fn coach_tour_starts_once_after_onboarding_complete() {
        // T1968 trigger: a fixture whose onboarding flow is already
        // Done starts the tour on the first `coach_overlay_ui`
        // frame (the one-shot latch fires there, not in `blank()`),
        // and a click-free second frame leaves mark 0 showing and
        // nothing recorded seen. A full `update()` tick is avoided
        // headlessly; the overlay mount point in `update()` is a
        // direct call after the screen dispatch. T2200: the mount
        // is editor-gated (`coach_visible_on_screen`), and `blank()`
        // defaults to Welcome, so the fixture enters the editor
        // screen first.
        let mut settings = settings::Settings::default();
        settings.onboarding_state.skip();
        assert!(settings.onboarding_state.is_complete());
        let mut app = NativeEditorApp::blank(settings);
        app.screen = crate::welcome::AppScreen::Editor;
        assert_eq!(app.active_coach, None);
        assert!(!app.coach_started, "trigger is deferred to update");
        let ctx = egui::Context::default();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            },
            |ctx| app.coach_overlay_ui(ctx),
        );
        assert!(app.coach_started);
        assert_eq!(app.active_coach, Some(0));
        assert!(!app.settings.onboarding_state.has_seen("media_pool_intro"));
        let ctx = egui::Context::default();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            },
            |ctx| app.coach_overlay_ui(ctx),
        );
        assert!(app.coach_started, "latch stays set");
        assert_eq!(app.active_coach, Some(0), "no click: tour holds at mark 0");
    }

    #[test]
    fn coach_tour_idle_when_welcome_marks_all_seen() {
        // T1968: onboarding complete but every Welcome mark already
        // seen -> the latch fires and no tour starts.
        let mut settings = settings::Settings::default();
        settings.onboarding_state.skip();
        for mark in
            crate::onboarding::coach_marks_for_step(crate::onboarding::OnboardingStep::Welcome)
        {
            settings.onboarding_state.mark_seen(mark.id);
        }
        let mut app = NativeEditorApp::blank(settings);
        // T2200: editor-gated mount — `blank()` defaults to Welcome.
        app.screen = crate::welcome::AppScreen::Editor;
        let ctx = egui::Context::default();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            },
            |ctx| app.coach_overlay_ui(ctx),
        );
        assert!(app.coach_started);
        assert_eq!(app.active_coach, None);
    }

    #[test]
    fn coach_visible_only_on_editor_screen() {
        // T2200 pure gate: the tour describes editor panels, so it
        // may render on the editor screen only — never on Welcome.
        assert!(!coach_visible_on_screen(crate::welcome::AppScreen::Welcome));
        assert!(coach_visible_on_screen(crate::welcome::AppScreen::Editor));
    }

    #[test]
    fn coach_anchor_pos_table() {
        // T2296 pure placement: each mark anchors to the panel it
        // describes (media pool/inspector inside the panel below
        // its heading, timeline card above its panel) and the
        // preview/export/menu marks stay centred. Loaded rects are
        // used verbatim (the pool below is resized to 300px wide,
        // not the 260px default). Card size is the overlay's
        // COACH_TOOLTIP_WIDTH x COACH_TOOLTIP_ESTIMATED_HEIGHT.
        let rect = |x0: f32, y0: f32, x1: f32, y1: f32| {
            egui::Rect::from_min_max(egui::Pos2::new(x0, y0), egui::Pos2::new(x1, y1))
        };
        let screen = rect(0.0, 0.0, 1280.0, 800.0);
        let card = egui::vec2(
            crate::onboarding::COACH_TOOLTIP_WIDTH,
            crate::onboarding::COACH_TOOLTIP_ESTIMATED_HEIGHT,
        );
        assert_eq!(card, egui::vec2(280.0, 176.0));
        let panels = CoachPanelRects {
            media_pool: Some(rect(0.0, 30.0, 300.0, 580.0)),
            inspector: Some(rect(1000.0, 30.0, 1280.0, 580.0)),
            timeline: Some(rect(0.0, 580.0, 1280.0, 800.0)),
        };
        for (mark, expected) in [
            // media pool: panel.min + (8, 48)
            ("media_pool_intro", egui::Pos2::new(8.0, 78.0)),
            // inspector: right edge inset 8 -> 1280-280-8, top + 48
            ("inspector_intro", egui::Pos2::new(992.0, 78.0)),
            // timeline: above panel -> 580-176-8
            ("timeline_intro", egui::Pos2::new(8.0, 396.0)),
            // everything else: centred (1280/2-140, 800/2-88)
            ("preview_intro", egui::Pos2::new(500.0, 312.0)),
            ("export_intro", egui::Pos2::new(500.0, 312.0)),
            ("export_cuts_only", egui::Pos2::new(500.0, 312.0)),
            ("templates_intro", egui::Pos2::new(500.0, 312.0)),
            ("keyboard_shortcuts_intro", egui::Pos2::new(500.0, 312.0)),
            ("not_a_coach_mark", egui::Pos2::new(500.0, 312.0)),
        ] {
            assert_eq!(
                coach_anchor_pos(mark, panels, card, screen),
                expected,
                "mark={mark}"
            );
        }
        // No loaded panel state (first/headless frame): synthesized
        // defaults — pool 260 wide at the left edge, inspector
        // 280 wide at the right edge, timeline 220 tall at the
        // bottom — on a 1000x600 screen.
        let screen = rect(0.0, 0.0, 1000.0, 600.0);
        let none = CoachPanelRects::default();
        for (mark, expected) in [
            ("media_pool_intro", egui::Pos2::new(8.0, 48.0)),
            ("inspector_intro", egui::Pos2::new(712.0, 48.0)),
            // timeline top = 600-220=380 -> 380-176-8
            ("timeline_intro", egui::Pos2::new(8.0, 196.0)),
            ("preview_intro", egui::Pos2::new(360.0, 212.0)),
        ] {
            assert_eq!(
                coach_anchor_pos(mark, none, card, screen),
                expected,
                "fallback mark={mark}"
            );
        }
        // Degenerate/non-finite loaded rects fall back the same way.
        let invalid = CoachPanelRects {
            media_pool: Some(egui::Rect::from_min_size(
                egui::Pos2::new(f32::NAN, 0.0),
                egui::vec2(0.0, 0.0),
            )),
            inspector: Some(rect(500.0, 0.0, 500.0, 100.0)),
            timeline: Some(rect(0.0, 700.0, 1280.0, 600.0)),
        };
        let screen = rect(0.0, 0.0, 1280.0, 800.0);
        assert_eq!(
            coach_anchor_pos("media_pool_intro", invalid, card, screen),
            egui::Pos2::new(8.0, 48.0),
            "non-finite pool rect -> fallback"
        );
        assert_eq!(
            coach_anchor_pos("inspector_intro", invalid, card, screen),
            egui::Pos2::new(992.0, 48.0),
            "zero-width inspector rect -> fallback"
        );
        assert_eq!(
            coach_anchor_pos("timeline_intro", invalid, card, screen),
            egui::Pos2::new(8.0, 396.0),
            "inverted timeline rect -> fallback (top = 800-220)"
        );
        // Non-zero screen origin: anchors follow the screen/panel
        // mins, and the centre is the rect centre.
        let screen = rect(100.0, 50.0, 1100.0, 650.0);
        for (mark, expected) in [
            ("media_pool_intro", egui::Pos2::new(108.0, 98.0)),
            ("inspector_intro", egui::Pos2::new(812.0, 98.0)),
            ("timeline_intro", egui::Pos2::new(108.0, 246.0)),
            ("preview_intro", egui::Pos2::new(460.0, 262.0)),
        ] {
            assert_eq!(
                coach_anchor_pos(mark, none, card, screen),
                expected,
                "offset-screen mark={mark}"
            );
        }
    }

    #[test]
    fn coach_anchor_pos_clamps_inside_screen() {
        // T2296 clamp: a panel hugging a screen edge, a card
        // taller than the space above the timeline, and an
        // oversized card all pin inside the screen inset by 8px
        // instead of overflowing.
        let rect = |x0: f32, y0: f32, x1: f32, y1: f32| {
            egui::Rect::from_min_max(egui::Pos2::new(x0, y0), egui::Pos2::new(x1, y1))
        };
        let card = egui::vec2(280.0, 176.0);
        // 300x200 screen: x clamps to 300-8-280=12, y to 200-8-176=16.
        let screen = rect(0.0, 0.0, 300.0, 200.0);
        let panels = CoachPanelRects {
            media_pool: Some(rect(200.0, 150.0, 300.0, 200.0)),
            inspector: Some(rect(0.0, 0.0, 300.0, 200.0)),
            timeline: Some(rect(0.0, 0.0, 300.0, 200.0)),
        };
        assert_eq!(
            coach_anchor_pos("media_pool_intro", panels, card, screen),
            egui::Pos2::new(12.0, 16.0),
            "pool at bottom-right clamps inside"
        );
        assert_eq!(
            coach_anchor_pos("inspector_intro", panels, card, screen),
            egui::Pos2::new(12.0, 16.0),
            "inspector card clamps inside"
        );
        assert_eq!(
            coach_anchor_pos("timeline_intro", panels, card, screen),
            egui::Pos2::new(8.0, 8.0),
            "no room above the timeline -> pins to the inset min"
        );
        // Card larger than the screen on both axes pins top-left.
        let screen = rect(0.0, 0.0, 800.0, 600.0);
        let huge = egui::vec2(2000.0, 2000.0);
        for mark in ["media_pool_intro", "preview_intro", "timeline_intro"] {
            assert_eq!(
                coach_anchor_pos(mark, CoachPanelRects::default(), huge, screen),
                egui::Pos2::new(8.0, 8.0),
                "oversized card mark={mark}"
            );
        }
    }

    #[test]
    fn coach_tour_does_not_start_on_welcome_screen() {
        // T2200: onboarding complete but still on the Welcome
        // screen (the `blank()` default) -> the overlay mount is a
        // no-op: the one-shot latch is NOT consumed and no tour
        // starts. Entering the editor screen lets the same mount
        // start the tour.
        let mut settings = settings::Settings::default();
        settings.onboarding_state.skip();
        assert!(settings.onboarding_state.is_complete());
        let mut app = NativeEditorApp::blank(settings);
        assert_eq!(app.screen, crate::welcome::AppScreen::Welcome);
        let ctx = egui::Context::default();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            },
            |ctx| app.coach_overlay_ui(ctx),
        );
        assert!(!app.coach_started, "latch not consumed on Welcome");
        assert_eq!(app.active_coach, None, "no tour on Welcome");
        app.screen = crate::welcome::AppScreen::Editor;
        let ctx = egui::Context::default();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            },
            |ctx| app.coach_overlay_ui(ctx),
        );
        assert!(app.coach_started, "tour starts on the editor screen");
        assert_eq!(app.active_coach, Some(0));
    }
}
