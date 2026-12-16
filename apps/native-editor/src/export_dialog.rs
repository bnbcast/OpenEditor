//! Export dialog (T531): egui window for configuring a serial MP4/MKV export
//! and the raw-frame runner that feeds it.
//!
//! Flow: the caller owns the timeline/rendering side.
//! [`ExportDialogState::window`] renders the settings fields and output
//! path; clicking Export sets [`ExportDialogState::started`] and returns
//! `true` for that frame -- the dialog itself does not run a blocking
//! encode on the UI thread. The caller then either (a) spawns a worker
//! thread running [`run_export_png_frames`] with a frame provider,
//! relaying progress back with [`ExportDialogState::note_progress`] and
//! finishing with [`ExportDialogState::finish`], or (b) -- the queued
//! path -- calls [`ExportDialogState::confirm_and_start_export`] on that
//! same click frame, which validates the settings, enqueues them on the
//! shared [`crate::export_queue::ExportQueue`], and starts the real
//! ffmpeg [`crate::export_queue::ExportRunner`] on a background thread
//! with the caller's frame provider; progress/result are then read back
//! with [`ExportDialogState::sync_from_queue`]. [`ExportDialogState::run`]
//! is a blocking convenience combining the direct steps for a caller
//! that already owns a worker thread (e.g. a test, or a state moved onto
//! that thread); do not call it from the egui `update()` handler.
//!
//! Despite the historical name, [`run_export_png_frames`] writes no PNG
//! files and needs no PNG encoder (this crate has no image-encoder
//! dependency): the provider returns raw RGBA frames, which are piped to
//! ffmpeg's stdin via [`crate::export::run_export_pipe_frames`]. The
//! optional WAV is a mixdown the caller has already rendered; this module
//! does not render audio, composite timeline frames, or spawn parallel /
//! segmented encodes (single serial ffmpeg process, provider called
//! synchronously in frame order on the writer thread). The direct
//! ([`run_export_png_frames`]) path has no cancellation token -- closing
//! the window does not stop an export the caller's thread is running --
//! but the queued path does: the [`ExportRunner`] returned by
//! [`ExportDialogState::confirm_and_start_export`] can be cancelled via
//! `crate::export_queue::cancel_export`, which kills the ffmpeg child.
//!
//! Queue persistence seam: [`save_queue_snapshot`] /
//! [`load_queue_snapshot`] delegate verbatim to
//! `crate::export_queue::save_queue_to_path` / `load_queue_from_path`
//! (the caller owns the queue and chooses the path), and
//! [`default_queue_snapshot_path`] supplies the interim default
//! location until the app layer passes a settings-driven path.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use egui::{Button, Context, DragValue, Grid, ProgressBar, TextEdit, Ui};
use serde_json::Value;

use crate::export::{
    build_ffmpeg_args, check_output_file, ffmpeg_program, resolution_hint_label,
    run_export_pipe_frames_with_effects, smart_render_hint, suggest_export_resolution,
    ExportFormat, ExportProgress, ExportSettings, VideoInputSpec, EXPORT_RESOLUTION_PRESETS,
};
use crate::export_queue::{
    load_queue_from_path, run_next_in_background_with_runner, save_queue_to_path, ExportJobId,
    ExportQueue, ExportRunner, ExportRunnerConfig, JobState, EXPORT_CANCELLED_ERROR,
};

/// Default file name offered by [`save_export_dialog`]. This is the
/// MP4 default: the documented default format stays MP4 (see
/// [`ExportSettings::default`]), so this name is unchanged by MKV
/// support. Format-specific defaults come from
/// `default_export_file_name_for_format` (`"output.mkv"` for MKV).
pub const DEFAULT_EXPORT_FILE_NAME: &str = "output.mp4";

/// File extensions in the export save-dialog filter.
pub const EXPORT_EXTENSIONS: &[&str] = &["mp4", "mkv"];

/// Environment variable overriding the default export-queue snapshot
/// path (see [`default_queue_snapshot_path`]).
pub const EXPORT_QUEUE_SNAPSHOT_ENV_VAR: &str = "OPENREEL_EXPORT_QUEUE_PATH";

/// File name of the default export-queue snapshot, resolved relative
/// to the process working directory (see [`default_queue_snapshot_path`]).
pub const DEFAULT_QUEUE_SNAPSHOT_FILE_NAME: &str = "export-queue.json";

/// File name of the named export-presets file, resolved inside
/// `crate::settings::config_dir()` (see [`presets_file_path`]).
pub const NAMED_EXPORT_PRESETS_FILE_NAME: &str = "export-dialog-presets.json";

/// Allowed dialog HDR colour-primaries choices (`-color_primaries`).
///
/// Mirrors, verbatim and in order, editor-core's
/// `COLOR_PRIMARIES_ALLOWED` in `apps/editor-core/src/export_args.rs`
/// (read-only source; that crate's strict `ctx.colorPrimaries` parser
/// is the authority and also trims/lowercases supplied values). Copied
/// here because this dialog is confined to this file and the editor-core
/// list is not `pub` there. Dialog-only choices (see
/// [`ExportDialogState::hdr_color_primaries`]): these strings are only
/// offered by the HDR pickers and only leave the dialog via
/// [`hdr_ctx_json_fields`] for the app/export ctx follow-up to consume.
pub const HDR_PRIMARIES_OPTIONS: &[&str] = &["bt709", "bt2020", "smpte170m"];

/// Allowed dialog HDR colour-transfer choices (`-color_trc`).
///
/// Mirrors editor-core's `COLOR_TRANSFER_ALLOWED` in
/// `apps/editor-core/src/export_args.rs` verbatim and in order (see
/// [`HDR_PRIMARIES_OPTIONS`] for why copy the list here).
pub const HDR_TRANSFER_OPTIONS: &[&str] = &[
    "bt709",
    "bt2020_10",
    "bt2020_12",
    "arib-std-b67",
    "smpte2084",
    "linear",
];

/// Allowed dialog HDR colour-space choices (`-colorspace`).
///
/// Mirrors editor-core's `COLOR_SPACE_ALLOWED` in
/// `apps/editor-core/src/export_args.rs` verbatim and in order (see
/// [`HDR_PRIMARIES_OPTIONS`] for why copy the list here).
pub const HDR_COLOR_SPACE_OPTIONS: &[&str] = &["bt709", "bt2020nc", "bt2020c", "smpte170m"];

const MIN_DIMENSION_PX: u32 = 16;
const MAX_DIMENSION_PX: u32 = 16_384;
const MIN_FPS: f64 = 0.1;
const MAX_FPS: f64 = 240.0;
const MAX_VIDEO_BITRATE_KBPS: u32 = 1_000_000;
const MAX_AUDIO_BITRATE_KBPS: u32 = 512;

/// Approximate number of path characters that fit the dialog's
/// 280-wide output field / exported-path label before a long path
/// is shown middle-truncated with the full path on hover (see
/// [`ellipsize_middle`]). egui does not report whether a
/// single-line `TextEdit` has scrolled its contents out of view, so
/// this is a character-count budget at the default font, not a
/// pixel measurement.
const PATH_DISPLAY_MAX_CHARS: usize = 48;

/// Maximum characters kept in `ExportDialogState::preset_status` when
/// it carries a file error (see the `refresh_presets_from` /
/// `apply_named_preset_from` / `save_current_preset_to` cores): longer
/// errors are middle-ellipsized via [`ellipsize_middle`] to exactly
/// this many characters, keeping both the wording prefix and the
/// underlying parse/IO tail visible in the dialog's (red, error-kind)
/// status label.
const PRESET_STATUS_MAX_CHARS: usize = 160;

// ---------------------------------------------------------------------------
// Pure helpers (unit-tested below)
// ---------------------------------------------------------------------------

/// Number of frames to render for `duration_sec` at `fps`:
/// `ceil(duration_sec * fps)`.
///
/// Frames are indexed from 0, so frame `i` is presented at `i / fps`;
/// the ceiling keeps the last partial frame (its presentation time is
/// still strictly inside the duration). Invalid inputs (non-finite or
/// non-positive duration/frame rate) yield `0`, which
/// [`run_export_png_frames`] rejects -- it never spawns ffmpeg for an
/// empty export. Absurdly large finite products saturate at `u64::MAX`
/// via the float-to-int cast.
pub fn frame_count_for_duration(duration_sec: f64, fps: f64) -> u64 {
    if !duration_sec.is_finite()
        || duration_sec <= 0.0
        || !fps.is_finite()
        || fps <= 0.0
    {
        return 0;
    }
    (duration_sec * fps).ceil() as u64
}

/// Completed fraction `frame / total_frames`, clamped to `0.0..=1.0`.
/// `None` when the frame is unknown or `total_frames` is 0.
pub fn progress_fraction(frame: Option<u64>, total_frames: u64) -> Option<f32> {
    let frame = frame?;
    if total_frames == 0 {
        return None;
    }
    Some(frame.min(total_frames) as f32 / total_frames as f32)
}

/// Audio bitrate (kbit/s) assumed for the size estimate when
/// [`ExportSettings::audio_bitrate_kbps`] is `0`: `0` omits `-b:a` and
/// lets ffmpeg pick its AAC default, and `192` is the audio bitrate of
/// [`ExportSettings::default`] (inherited by every export preset), so
/// it is the documented stand-in for that default.
const ESTIMATED_DEFAULT_AUDIO_BITRATE_KBPS: u32 = 192;

/// Estimated video bitrate of an export, in Mbit/s: the settings'
/// explicit [`ExportSettings::video_bitrate_kbps`] field converted
/// directly (`kbps / 1000`, matching ffmpeg's `-b:v <n>k` kbit/s).
///
/// [`ExportSettings`] carries no quality/resolution enum to consult --
/// presets are already resolved into the kbps field -- so no lookup
/// table is involved and the result is independent of width, height,
/// fps, and format. A (encoder-invalid) `0` field yields `0.0`.
pub fn estimate_video_bitrate_mbps(settings: &ExportSettings) -> f64 {
    settings.video_bitrate_kbps as f64 / 1000.0
}

/// Estimated output size in bytes for `duration_sec` seconds at the
/// settings' bitrates: `(video_bps + audio_bps) * duration_sec / 8`,
/// rounded to the nearest byte (half away from zero, via `f64::round`).
///
/// `video_bps` is [`ExportSettings::video_bitrate_kbps`] and
/// `audio_bps` is [`ExportSettings::audio_bitrate_kbps`], each scaled
/// from kbit/s by 1000 -- except that an audio field of `0` (ffmpeg's
/// AAC default, `-b:a` omitted) is estimated at
/// [`ESTIMATED_DEFAULT_AUDIO_BITRATE_KBPS`] (192 kbit/s). Container
/// overhead is ignored, so this is a payload estimate, not a promise
/// about the exact muxed file size.
///
/// An invalid duration (non-finite or `<= 0.0`) yields `0`; an absurd
/// finite product saturates at `u64::MAX` via the float-to-int cast.
/// [`ExportDialogState`] stores no duration/timeline length: callers
/// that know the timeline duration pass it here directly, while the
/// dialog's own `ui` derives `total_frames / fps` for its
/// "Estimated size" label.
pub fn estimate_output_bytes(settings: &ExportSettings, duration_sec: f64) -> u64 {
    if !duration_sec.is_finite() || duration_sec <= 0.0 {
        return 0;
    }
    let video_bps = settings.video_bitrate_kbps as f64 * 1000.0;
    let audio_bitrate_kbps = if settings.audio_bitrate_kbps == 0 {
        ESTIMATED_DEFAULT_AUDIO_BITRATE_KBPS
    } else {
        settings.audio_bitrate_kbps
    };
    let audio_bps = audio_bitrate_kbps as f64 * 1000.0;
    ((video_bps + audio_bps) * duration_sec / 8.0).round() as u64
}

/// Duration in seconds of `frames` frames at `fps`: `frames / fps`.
///
/// Pure core behind [`export_duration_label`] (and the dialog's own
/// `total_frames / fps` derivation). An invalid frame rate (non-finite
/// or `<= 0.0`) yields `0.0`, as does a zero frame count at a valid
/// rate; no other sanitizing is applied.
pub fn export_duration_sec(frames: u64, fps: f64) -> f64 {
    if !fps.is_finite() || fps <= 0.0 {
        return 0.0;
    }
    frames as f64 / fps
}

/// `mm:ss.s` duration label for `total_frames` frames at `fps`,
/// delegating the formatting to [`crate::preview::format_timecode`].
///
/// The seconds come from [`export_duration_sec`], so an invalid frame
/// rate (non-finite or `<= 0.0`) sanitizes to `0.0` and labels as
/// `"00:00.0"` -- the same label as zero frames at a valid rate.
pub fn export_duration_label(total_frames: u64, fps: f64) -> String {
    crate::preview::format_timecode(export_duration_sec(total_frames, fps))
}

/// `"Est. duration {mm:ss.s} at {fps} fps"` label for `total_frames`
/// frames at `fps` (T2447, T2208 (d)), or `None` when the duration is
/// not known: zero frames, or a duration that is non-finite or
/// `<= 0.0` via [`export_duration_sec`] (which already yields `0.0`
/// for a non-finite or non-positive frame rate).
///
/// This performs no new arithmetic: the seconds are
/// [`export_duration_sec`] (`frames / fps`), the time text is
/// [`export_duration_label`] (`mm:ss.s` via
/// `crate::preview::format_timecode`), and the rate text is
/// [`format_summary_frame_rate`] (whole rates bare, fractional rates
/// in shortest form) -- only computations already in this file,
/// factored so the estimate row can be
/// gated on `total_frames > 0` alone (see
/// [`ExportDialogState::ui`]) instead of only appearing inside the
/// export-range block. Pure display helper: it mutates nothing.
pub fn export_estimated_duration_label(total_frames: u64, fps: f64) -> Option<String> {
    let duration_sec = export_duration_sec(total_frames, fps);
    if total_frames == 0 || !duration_sec.is_finite() || duration_sec <= 0.0 {
        return None;
    }
    Some(format!(
        "Est. duration {} at {} fps",
        export_duration_label(total_frames, fps),
        format_summary_frame_rate(fps)
    ))
}

/// `"Estimated size: ~{human}"` label for `total_frames` frames at
/// `fps` under `settings`, or `None` under exactly the conditions
/// [`export_estimated_duration_label`] returns `None`: zero frames,
/// or a duration that is non-finite or `<= 0.0` via
/// [`export_duration_sec`] (`frames / fps`). Gating the two estimate
/// rows on the same predicate keeps them appearing together in
/// [`ExportDialogState::ui`].
///
/// This performs no new arithmetic: the duration is
/// [`export_duration_sec`], the byte count is
/// [`estimate_output_bytes`] at that duration (full `total_frames`,
/// not any selected export sub-range), and the text is
/// [`format_bytes_human`] -- factored out of the dialog's render
/// site so the composed label is table-testable like
/// [`export_estimated_duration_label`]. Pure display helper: it
/// reads `settings` and mutates nothing.
pub fn export_estimated_size_label(
    settings: &ExportSettings,
    total_frames: u64,
    fps: f64,
) -> Option<String> {
    let duration_sec = export_duration_sec(total_frames, fps);
    if total_frames == 0 || !duration_sec.is_finite() || duration_sec <= 0.0 {
        return None;
    }
    Some(format!(
        "Estimated size: ~{}",
        format_bytes_human(estimate_output_bytes(settings, duration_sec))
    ))
}

/// One bound of [`export_range_label`]: `value` seconds with one
/// decimal (`"{value:.1}"`), a trailing `.0` trimmed, and an `s`
/// suffix -- `2.0` -> `"2s"`, `2.5` -> `"2.5s"`, `0.0` -> `"0s"`.
/// `-0.0` is normalized to `"0s"` (its `{:.1}` form would be
/// `"-0.0"`). Callers pass [`ExportDialogState::effective_range`]
/// output, which is finite and non-negative, so no non-finite
/// formatting is reachable in practice.
fn format_range_seconds(value: f64) -> String {
    let value = if value == 0.0 { 0.0 } else { value };
    let text = format!("{value:.1}");
    format!("{}s", text.strip_suffix(".0").unwrap_or(&text))
}

/// Human-readable label of `state`'s export range for a timeline of
/// `total_duration_sec` seconds (T2090).
///
/// * Both range fields unset ([`ExportDialogState::range_in_sec`]
///   and [`ExportDialogState::range_out_sec`] are `None`): exactly
///   `"Full timeline"`, whatever `total_duration_sec` is -- no
///   range was selected, so there is nothing to format (and an
///   invalid total cannot turn an unset range into a partial one).
/// * Otherwise: [`ExportDialogState::effective_range`] applied to
///   `total_duration_sec` (stored bounds clamped to
///   `0.0..=total_duration_sec`, `None`/`NaN` falling back to the
///   timeline ends, an inverted pair collapsing to `(end, end)`;
///   an invalid total -- non-finite or `<= 0.0` -- yields
///   `(0.0, 0.0)`), formatted in trimmed seconds as one bound,
///   `" - "`, the other bound, where each bound is `"{value:.1}"`
///   with a trailing `.0` trimmed (see `format_range_seconds`):
///   e.g. `(2.0, 10.0)` -> `"2s - 10s"`, `(0.0, 5.5)` ->
///   `"0s - 5.5s"`, and an invalid total with a partial range ->
///   `"0s - 0s"`. Deliberately *not*
///   `crate::preview::format_timecode` (unlike
///   [`export_duration_label`]): a range selection reads more
///   naturally as plain timeline seconds.
///
/// Pure display helper: it reads the dialog-only range fields and
/// mutates nothing.
pub fn export_range_label(state: &ExportDialogState, total_duration_sec: f64) -> String {
    if state.range_in_sec.is_none() && state.range_out_sec.is_none() {
        return "Full timeline".to_string();
    }
    let (start, end) = state.effective_range(total_duration_sec);
    format!(
        "{} - {}",
        format_range_seconds(start),
        format_range_seconds(end)
    )
}

/// Label for the dialog's Export button (T2118): `"Exporting…"` while an
/// export is in flight, `"Export"` otherwise.
///
/// Busy is the dialog's own in-flight condition --
/// [`ExportDialogState::started`] is `true` and
/// [`ExportDialogState::result`] is still `None` -- exactly the
/// condition [`ExportDialogState::ui`] uses to disable the button and
/// to show its `"Exporting…"` status label (that exact string is
/// reused here, single-char ellipsis `…`, as throughout this file --
/// e.g. [`ellipsize_middle`]). [`ExportDialogState`] carries no
/// job-id or busy field, and [`ExportDialogState::progress`] alone is
/// not that signal: it is `None` between the Export click and the
/// first relayed progress line, and it stays `Some` after
/// [`ExportDialogState::finish`] (which records only the result), so
/// keying on it would both miss a just-started export and stick on
/// `"Exporting…"` after completion. A finished state (`result` is
/// `Some(Ok(..))` or `Some(Err(..))`, stale progress notwithstanding)
/// and a never-started state therefore both label `"Export"`, matching
/// the button being enabled again in [`ExportDialogState::ui`].
///
/// Pure display helper: it reads the run-state fields and mutates
/// nothing.
pub fn export_button_label(state: &ExportDialogState) -> &'static str {
    if state.started && state.result.is_none() {
        "Exporting…"
    } else {
        "Export"
    }
}

/// Whether an export can be started from `state`: no export is in
/// flight and [`state`](ExportDialogState::settings)'s settings are
/// valid (T2169).
///
/// `!(started && result.is_none()) && settings_error(&settings).is_none()`:
/// the in-flight half is exactly the condition [`export_button_label`]
/// labels `"Exporting…"` ([`ExportDialogState::started`] `true` with
/// [`ExportDialogState::result`] still `None`), and the validity half
/// is [`settings_error`] over [`ExportDialogState::settings`] -- the
/// same pair [`ExportDialogState::ui`] combines into its local
/// `can_export` (valid settings and not in flight) to enable the
/// Export button and to gate an Enter-key export. A finished state
/// (`result` is `Some(Ok(..))` or `Some(Err(..))`) and a never-started
/// state are not in flight, so both reduce to the settings check: a
/// finished dialog with valid settings can export again, matching the
/// button being re-enabled in [`ExportDialogState::ui`]. Relayed
/// `progress` alone is not the signal (see [`export_button_label`]).
/// Pure: reads the run-state/settings fields, mutates nothing, spawns
/// no ffmpeg and touches no filesystem.
///
/// Cost / caller cadence: the [`settings_error`] half is *not* free --
/// it delegates to `crate::export::build_ffmpeg_args` (pipe variant),
/// which builds the full ffmpeg argv (`Vec<String>`, discarded via
/// `.err()` on success), allocating on every call. `ui` already pays
/// that once per egui frame for its own `validation_error`. Callers
/// outside `ui` should therefore not poll this per frame in a hot
/// loop: evaluate it on a settings change, a click, or an
/// enable/disable transition, or reuse `ui`'s already-computed
/// validation. (Evaluation short-circuits: while in flight the left
/// operand is `false`, so [`settings_error`] is not evaluated at all.)
pub fn dialog_can_export(state: &ExportDialogState) -> bool {
    !(state.started && state.result.is_none()) && settings_error(&state.settings).is_none()
}

/// Frame rate for [`export_settings_summary`], trimmed the
/// `crate::export` way: whole rates bare (`30`, not `30.0`), other
/// rates in shortest round-trip form (`29.97`).
///
/// This mirrors the `format_frame_rate` rule in `export.rs` (whole
/// rates whose magnitude fits exactly in an `i64` print as integers,
/// everything else via `Display`). That helper is module-private in
/// `export.rs` -- not `pub` -- so it cannot be reused from here via
/// `crate::export::` (and this change is confined to this file); the
/// rule is replicated locally instead, including its edge cases
/// (non-finite rates fall through to `Display`: `"inf"` / `"NaN"`).
fn format_summary_frame_rate(rate: f64) -> String {
    if rate.fract() == 0.0 && rate.abs() <= 9_007_199_254_740_992.0 {
        format!("{}", rate as i64)
    } else {
        format!("{rate}")
    }
}

/// One-line human-readable summary of `settings`:
/// `"{width}x{height} @ {fps}fps · {video}kbps video · {audio}kbps audio · {FORMAT}"`
/// -- e.g. the defaults summarize as
/// `"1920x1080 @ 30fps · 5000kbps video · 192kbps audio · MP4"`.
///
/// Every field is formatted verbatim as stored, with no validation,
/// clamping or sanitizing (contrast [`settings_to_json_value`], whose
/// snapshot round-trip *does* sanitize): [`settings_error`] (via
/// `crate::export::build_ffmpeg_args`) remains the validator. In
/// particular zero width/height still print as stored (`"0x0 ..."`)
/// rather than being corrected or rejected, zero bitrates print as
/// `0kbps` (the audio `0` is *not* replaced by
/// [`ESTIMATED_DEFAULT_AUDIO_BITRATE_KBPS`] here, unlike
/// [`estimate_output_bytes`]), and a non-finite fps prints via
/// `Display` (`"inf"` / `"NaN"`).
///
/// Units mirror the dialog's own labels (`"Video bitrate (kbps)"` /
/// `"Audio bitrate (kbps, 0 = default)"` in [`ExportDialogState::ui`]):
/// both bitrate fields are already kbit/s
/// ([`ExportSettings::video_bitrate_kbps`] /
/// [`ExportSettings::audio_bitrate_kbps`]), so they print verbatim
/// with the `kbps` suffix and no `/1000` Mbit/s conversion like
/// [`estimate_video_bitrate_mbps`]. The fps is trimmed via
/// [`format_summary_frame_rate`] (`30fps`, not `30.0fps`; fractional
/// rates keep their shortest form, `29.97fps`), and the container is
/// [`ExportFormat::as_str`] uppercased (`MP4` / `MKV`), matching the
/// dialog's format selector labels. `output_path` is not included.
pub fn export_settings_summary(settings: &ExportSettings) -> String {
    format!(
        "{}x{} @ {}fps · {}kbps video · {}kbps audio · {}",
        settings.width,
        settings.height,
        format_summary_frame_rate(settings.fps),
        settings.video_bitrate_kbps,
        settings.audio_bitrate_kbps,
        settings.format.as_str().to_uppercase(),
    )
}

/// Human-readable byte size: exact bytes below 1 KiB (`"512 B"`),
/// otherwise the largest binary unit (1024-based, as in
/// `render_cache_panel::format_bytes`) that keeps the value >= 1,
/// shown with one decimal trimmed of a trailing `.0` (`"1.2 GB"`,
/// `"345 MB"`, `"12 KB"`, `"1.5 KB"`). A value that rounds up to
/// `1024.0` of its unit is promoted to the next one (`"1 MB"`, not
/// `"1024 KB"`); the largest unit is EB, so `u64::MAX` renders in EB.
pub fn format_bytes_human(bytes: u64) -> String {
    const UNITS: [&str; 7] = ["B", "KB", "MB", "GB", "TB", "PB", "EB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = 0usize;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    // One-decimal rounding can push e.g. 1023.999 KB to "1024.0 KB";
    // promote so the label stays in the largest unit keeping the
    // *displayed* value >= 1 (and < 1024 below the cap).
    let rounded = (value * 10.0).round() / 10.0;
    if rounded >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    let mut text = format!("{value:.1}");
    if let Some(trimmed) = text.strip_suffix(".0") {
        text = trimmed.to_string();
    }
    format!("{text} {}", UNITS[unit])
}

/// Middle-truncate `path` for display to at most `max_len` characters,
/// keeping both ends: a string of length `<= max_len` is returned
/// unchanged; a longer string becomes `head + '…' + tail` with exactly
/// `max_len` characters (the single-char ellipsis `…` counts as one).
/// The kept-character budget (`max_len - 1`) is split tail-biased --
/// head gets `budget / 2`, tail gets the remainder -- so an odd budget
/// gives the extra character to the tail: for a path the suffix (file
/// name and extension) is the most identifying part. Degenerate
/// budgets: `max_len == 0` yields `""`, `1` yields `"…"`, `2` yields
/// `"…"` plus the last character, `3` yields first char + `"…"` + last
/// char. Length is measured in Unicode scalar values (`char`s), not
/// bytes or pixels, and a multi-byte character is never split.
/// Display only: callers keep/store the full string (e.g. in the
/// editable output field) and offer it alongside, such as on hover.
pub fn ellipsize_middle(path: &str, max_len: usize) -> String {
    if max_len == 0 {
        return String::new();
    }
    let char_count = path.chars().count();
    if char_count <= max_len {
        return path.to_string();
    }
    let budget = max_len - 1;
    let head_len = budget / 2;
    let tail_len = budget - head_len;
    let mut out = String::new();
    out.extend(path.chars().take(head_len));
    out.push('…');
    out.extend(path.chars().skip(char_count - tail_len));
    out
}

/// Bound a named-preset file error for [`ExportDialogState::preset_status`]
/// to [`PRESET_STATUS_MAX_CHARS`] characters (middle-ellipsized when
/// longer, unchanged when shorter -- the common case, so the exact
/// error string from the `*_named_export_preset` helpers survives).
fn truncate_preset_status(message: &str) -> String {
    ellipsize_middle(message, PRESET_STATUS_MAX_CHARS)
}

/// Append `format`'s extension ([`ExportFormat::extension`]) when
/// `path` has none (some platforms' save dialogs do this for the user,
/// others don't -- same policy as `project_io::save_project_dialog`).
/// An existing extension, of any kind, is kept verbatim: the chosen
/// container is carried by [`ExportSettings::format`] (for MKV the
/// muxer is forced with `-f matroska`, so the extension is advisory;
/// see `export.rs`), not by rewriting a name the user already picked.
pub fn ensure_format_extension(path: &Path, format: ExportFormat) -> PathBuf {
    if path.extension().is_none() {
        path.with_extension(format.extension())
    } else {
        path.to_path_buf()
    }
}

/// Append the MP4 extension when `path` has none (some platforms' save
/// dialogs do this for the user, others don't -- same policy as
/// `project_io::save_project_dialog`). An existing extension, of any
/// kind, is kept verbatim. Kept as the MP4 specialization of
/// [`ensure_format_extension`] for existing callers/tests.
pub fn ensure_mp4_extension(path: &Path) -> PathBuf {
    ensure_format_extension(path, ExportFormat::Mp4)
}

/// Default file name for an export in `format`: `"output.<extension>"`
/// via [`ExportFormat::extension`]. For the default MP4 format this is
/// exactly [`DEFAULT_EXPORT_FILE_NAME`]; for MKV it is `"output.mkv"`.
fn default_export_file_name_for_format(format: ExportFormat) -> String {
    format!("output.{}", format.extension())
}

/// Validation error for `settings`, if any. Delegates to
/// [`crate::export::build_ffmpeg_args`] (pipe variant, no WAV) so the
/// dialog and the encoder agree exactly on what is acceptable: positive
/// even dimensions, finite positive fps, positive bitrate, non-empty
/// output path.
pub fn settings_error(settings: &ExportSettings) -> Option<String> {
    build_ffmpeg_args(settings, &VideoInputSpec::Pipe, None).err()
}

/// Validate `settings.output_path` alone (pure; no filesystem access,
/// no mutation): a non-empty path whose extension, when it has one,
/// matches the container in [`ExportSettings::format`].
///
/// This complements [`settings_error`] rather than replacing it:
/// `settings_error` (via `crate::export::build_ffmpeg_args`) already
/// rejects an empty `output_path` with its own wording
/// (`"settings.output_path must not be empty"`) and covers dimensions,
/// fps and bitrate, but it performs *no* check that an existing
/// extension agrees with `format` -- [`ensure_format_extension`] even
/// keeps a mismatched existing extension verbatim. This helper adds
/// exactly that missing path/format agreement check (and its own
/// documented empty-path error); it does not re-check dimensions, fps
/// or bitrates.
///
/// Rules, in order:
///
/// * Empty path (`output_path.as_os_str().is_empty()`; whitespace-only
///   paths are *not* treated as empty, matching `build_ffmpeg_args`)
///   yields exactly `Err("output path must not be empty")`.
/// * No extension (`Path::extension()` is `None`) yields `Ok(())`:
///   the save dialog appends the format's extension in that case (see
///   [`ensure_format_extension`] / [`save_export_dialog_for_format`]),
///   and this pure validator appends nothing itself.
/// * An existing extension must equal [`ExportFormat::extension`]
///   for `settings.format` (`"mp4"` for [`ExportFormat::Mp4`],
///   `"mkv"` for [`ExportFormat::Mkv`] -- today identical to
///   [`ExportFormat::as_str`]), compared ASCII case-insensitively, so
///   `"out.MP4"` is accepted for MP4. Any other extension (including
///   a non-UTF-8 one, compared lossily) is an `Err` naming both the
///   path and the expected extension/format.
pub fn validate_output_path(settings: &ExportSettings) -> Result<(), String> {
    if settings.output_path.as_os_str().is_empty() {
        return Err("output path must not be empty".to_string());
    }
    let expected = settings.format.extension();
    match settings.output_path.extension() {
        None => Ok(()),
        Some(actual) if actual.to_string_lossy().eq_ignore_ascii_case(expected) => Ok(()),
        Some(actual) => Err(format!(
            "output path \"{}\" does not match expected \".{}\" extension for {} format (got \".{}\")",
            settings.output_path.display(),
            expected,
            settings.format.as_str(),
            actual.to_string_lossy(),
        )),
    }
}

/// Whether [`validate_output_path`] accepts `settings`: `true` for a
/// non-empty path with no extension or with a case-insensitively
/// matching one (see that helper for the full rules), `false` for an
/// empty path or a mismatched extension.
pub fn output_path_matches_format(settings: &ExportSettings) -> bool {
    validate_output_path(settings).is_ok()
}

/// Recorded error when caption burn-in is requested but the configured
/// ffmpeg cannot burn subtitles in (see [`burn_in_probe_ok`]):
/// [`ExportDialogState::confirm_and_start_export`] aborts with exactly
/// this string instead of silently exporting without burn-in.
pub const BURN_IN_UNAVAILABLE_ERROR: &str =
    "subtitle burn-in unavailable (ffmpeg lacks subtitles filter)";

/// Whether a `subtitles`-filter probe outcome permits a burn-in
/// export: only an affirmative probe (`Ok(true)` from
/// `editor_core::ffmpeg::filter_available`) does. `Ok(false)` (filter
/// absent) and any `Err` (ffmpeg missing/unspawnable, `-filters`
/// failure) both gate the export off -- the dialog reports
/// [`BURN_IN_UNAVAILABLE_ERROR`] rather than pretending burn-in
/// happened. Pure, so the gate is unit-testable without a real ffmpeg.
pub fn burn_in_probe_ok(probe: Result<bool, String>) -> bool {
    matches!(probe, Ok(true))
}

/// Recorded error when a CEA-608 SEI embed is requested for a
/// non-MP4 container (T2989): [`ExportDialogState::confirm_and_start_export`]
/// aborts with exactly this string BEFORE enqueue, instead of
/// encoding first and failing named only at queue stage `'sei'`
/// (the embed pass rewrites a finished MP4; see [`ExportDialogState::sei_embed`]).
pub const SEI_REQUIRES_MP4_ERROR: &str =
    "CEA-608 SEI embed requires MP4 output (H.264 MP4); MKV is not supported";

/// Recorded error when a CEA-608 SEI embed is requested at a frame
/// rate whose resolved CEA-608 rate is not 29.97/30 fps (see
/// [`sei_fps_ok`]): [`ExportDialogState::confirm_and_start_export`]
/// aborts with exactly this string BEFORE enqueue (T2989), instead
/// of encoding first and failing named only downstream.
pub const SEI_REQUIRES_29_97_OR_30_FPS_ERROR: &str =
    "CEA-608 SEI embed requires 29.97 or 30 fps";

/// Whether `fps` permits a CEA-608 SEI embed: the rate is resolved
/// exactly as the schedule builder and the embed pass resolve it
/// (`crate::captions::resolve_caption_frame_rate`, then
/// `crate::captions::is_supported_cea608_rate` on the resolved
/// rate), so e.g. 59.94 -- halved to 29.97 by that resolution --
/// passes here just as it passes downstream, while rates resolving
/// elsewhere (24, 25, ...) gate off with
/// [`SEI_REQUIRES_29_97_OR_30_FPS_ERROR`]. Pure, so the gate is
/// unit-testable without a schedule or ffmpeg. Confirm reaches
/// this only after [`settings_error`] has rejected non-finite /
/// non-positive rates, which the resolver would otherwise snap
/// to NTSC.
pub fn sei_fps_ok(fps: f64) -> bool {
    crate::captions::is_supported_cea608_rate(
        crate::captions::resolve_caption_frame_rate(fps, None).fps,
    )
}

/// Maximum characters kept in
/// [`ExportDialogState::caption_track_label`] (T3072). Mirrors the
/// captions panel's `MAX_CAPTION_TRACK_FILTER_LEN` (`64` in
/// `captions.rs`) exactly -- trim first, then cap by `char` -- copied
/// here rather than imported so this dialog mirrors the panel's
/// sanitize rule without depending on captions-panel state.
pub const CAPTION_TRACK_LABEL_MAX_CHARS: usize = 64;

/// Sanitize a caption-track label (T3072): `None` stays `None`;
/// `Some(raw)` is trimmed (Unicode whitespace) and capped at
/// [`CAPTION_TRACK_LABEL_MAX_CHARS`] chars; an empty/whitespace-only
/// result becomes `None` (all tracks). Interior characters are
/// preserved verbatim. Mirrors `captions.rs`'s panel track-filter
/// sanitize rule without importing captions state. Pure.
fn sanitize_caption_track_label(label: Option<&str>) -> Option<String> {
    let raw = label?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(
            trimmed
                .chars()
                .take(CAPTION_TRACK_LABEL_MAX_CHARS)
                .collect(),
        )
    }
}

/// Read-only display text for the caption track the burn-in/SEI
/// toggles will use (T3072): sanitized via
/// [`sanitize_caption_track_label`], so `None`/empty/whitespace yields
/// exactly `"Caption track: All tracks"` and `Some(id)` yields
/// `"Caption track: {id} (panel filter)"` with the trimmed/capped id
/// verbatim. Pure.
pub fn caption_track_display_label(label: Option<&str>) -> String {
    match sanitize_caption_track_label(label) {
        None => "Caption track: All tracks".to_string(),
        Some(id) => format!("Caption track: {id} (panel filter)"),
    }
}

/// Apply a resolution of `width`x`height` to `settings`, setting only
/// [`ExportSettings::width`] and [`ExportSettings::height`].
///
/// This is the dialog-local `(width, height)` form of the engine's
/// `crate::export::apply_resolution_preset` (which takes a whole
/// [`crate::export::ExportResolutionPreset`]): the dialog's preset row
/// iterates the engine's public [`EXPORT_RESOLUTION_PRESETS`] table and
/// hands each clicked entry's dimensions straight to this helper.
/// `output_path`, `fps`, `video_bitrate_kbps`, `audio_bitrate_kbps` and
/// `format` are left untouched, exactly as in the engine helper -- use
/// `crate::export::ExportPreset::settings` instead when a preset should
/// also select fps/bitrate.
///
/// Like the engine helper this does not clamp or validate: every
/// built-in preset has positive, even dimensions inside the dialog's
/// `MIN_DIMENSION_PX..=MAX_DIMENSION_PX` range, the width/height
/// `DragValue`s in [`ExportDialogState::ui`] clamp free-form edits as
/// they are made, and [`settings_error`] (via
/// [`crate::export::build_ffmpeg_args`]) still rejects anything invalid
/// at export time.
pub fn apply_resolution_preset(settings: &mut ExportSettings, width: u32, height: u32) {
    settings.width = width;
    settings.height = height;
}

/// Clamp one dimension to the dialog's `MIN_DIMENSION_PX..=MAX_DIMENSION_PX`
/// range and floor it to an even value. The even step matters because
/// `crate::export::build_ffmpeg_args` *rejects* odd dimensions for
/// `yuv420p` rather than correcting them; persistence must not resurrect
/// settings the encoder would refuse. Both range bounds are even, so the
/// floored result stays in range (an odd interior value drops by one).
fn sanitize_dimension(value: u32) -> u32 {
    let clamped = value.clamp(MIN_DIMENSION_PX, MAX_DIMENSION_PX);
    clamped - (clamped % 2)
}

/// Clamp a finite frame rate to the dialog's `MIN_FPS..=MAX_FPS` range
/// (the `DragValue` clamp in [`ExportDialogState::ui`]); a non-finite rate
/// falls back to [`ExportSettings::default`]'s fps (30.0), again mirroring
/// the dialog's own handling.
fn sanitize_fps(value: f64) -> f64 {
    if value.is_finite() {
        value.clamp(MIN_FPS, MAX_FPS)
    } else {
        ExportSettings::default().fps
    }
}

fn sanitize_video_bitrate_kbps(value: u32) -> u32 {
    value.clamp(1, MAX_VIDEO_BITRATE_KBPS)
}

fn sanitize_audio_bitrate_kbps(value: u32) -> u32 {
    // 0 is meaningful (AAC default / omitted `-b:a`), so the floor is 0.
    value.clamp(0, MAX_AUDIO_BITRATE_KBPS)
}

/// Read an integer-valued JSON number for `field` as `f64` (the range
/// clamps are applied in `f64` before any cast, so out-of-range magnitudes
/// cannot overflow). Unsigned/signed JSON integers are accepted directly;
/// a float spelling such as `1920.0` is accepted when it is integral and
/// finite, while a fractional float is a type error naming `field`, as is
/// any non-number value.
fn json_integer_value(value: &Value, field: &str) -> Result<f64, String> {
    let Some(number) = value.as_number() else {
        return Err(format!("\"{field}\" must be a number"));
    };
    if let Some(unsigned) = number.as_u64() {
        return Ok(unsigned as f64);
    }
    if let Some(signed) = number.as_i64() {
        return Ok(signed as f64);
    }
    match number.as_f64() {
        Some(parsed) if parsed.is_finite() && parsed.fract() == 0.0 => Ok(parsed),
        Some(_) => Err(format!("\"{field}\" must be an integer")),
        None => Err(format!("\"{field}\" must be a number")),
    }
}

fn sanitize_dimension_json(value: &Value, field: &str) -> Result<u32, String> {
    let raw = json_integer_value(value, field)?;
    Ok(sanitize_dimension(
        raw.clamp(MIN_DIMENSION_PX as f64, MAX_DIMENSION_PX as f64) as u32,
    ))
}

/// Serialize `settings` to a flat JSON object with exactly the nine
/// [`ExportSettings`] field names (`output_path`, `width`, `height`,
/// `fps`, `video_bitrate_kbps`, `audio_bitrate_kbps`, `format`,
/// `sei_embed`, `burn_in_captions`).
///
/// Values are sanitized with the same rules
/// [`settings_from_json_value`] applies on the way back in (dimensions
/// clamped to `MIN_DIMENSION_PX..=MAX_DIMENSION_PX` and floored to even,
/// fps clamped to `MIN_FPS..=MAX_FPS` with non-finite falling back to the
/// [`ExportSettings::default`] fps, bitrates clamped to the dialog ranges),
/// so a snapshot always restores to encoder-valid numerics and
/// valid settings round-trip unchanged. `format` is written via
/// [`ExportFormat::as_str`] (`"mp4"` by default, `"mkv"` for MKV). `output_path`
/// is written lossily (JSON strings are UTF-8, mirroring the dialog's
/// text field) and otherwise verbatim: an empty path stays empty here and
/// remains for [`settings_error`] to report, exactly as typed in the UI.
pub fn settings_to_json_value(settings: &ExportSettings) -> Value {
    serde_json::json!({
        "output_path": settings.output_path.to_string_lossy().into_owned(),
        "width": sanitize_dimension(settings.width),
        "height": sanitize_dimension(settings.height),
        "fps": sanitize_fps(settings.fps),
        "video_bitrate_kbps": sanitize_video_bitrate_kbps(settings.video_bitrate_kbps),
        "audio_bitrate_kbps": sanitize_audio_bitrate_kbps(settings.audio_bitrate_kbps),
        "format": settings.format.as_str(),
        "sei_embed": settings.sei_embed,
        "burn_in_captions": settings.burn_in_captions,
    })
}

/// Parse export settings from a JSON object of the shape written by
/// [`settings_to_json_value`].
///
/// `value` must be an object; anything else is an error. Missing fields
/// fall back to [`ExportSettings::default`] field by field, so a partial
/// object (even `{}`) is accepted, and unknown fields are ignored. A
/// field that is present with the wrong type (`null` included) is an
/// error naming the field. Present values are sanitized exactly as in
/// [`settings_to_json_value`]: dimensions clamp to
/// `MIN_DIMENSION_PX..=MAX_DIMENSION_PX` and floor from odd to the
/// previous even value (the encoder rejects odd dimensions for `yuv420p`
/// instead of correcting them), fps clamps to `MIN_FPS..=MAX_FPS`
/// (non-finite values, unreachable from strict JSON text, would fall
/// back to the default fps), video bitrate clamps to
/// `1..=MAX_VIDEO_BITRATE_KBPS`, and audio bitrate to
/// `0..=MAX_AUDIO_BITRATE_KBPS` (`0` keeps its ffmpeg-default meaning).
/// `output_path` must be a string and is otherwise kept verbatim.
/// `sei_embed` and `burn_in_captions` must be booleans when present; a
/// missing field keeps the [`ExportSettings::default`] `false`.
///
/// `format` must name a supported container. [`ExportFormat`] exposes
/// `as_str()` but no parse/`from_str` in `export.rs`, so the match is
/// against `"mp4"`/`"mkv"` (case-insensitive, surrounding whitespace
/// ignored); any other string is an error naming `format` rather than
/// being guessed at.
pub fn settings_from_json_value(value: &Value) -> Result<ExportSettings, String> {
    let Some(map) = value.as_object() else {
        return Err("export settings JSON value must be an object".to_string());
    };
    let mut settings = ExportSettings::default();

    if let Some(output_path) = map.get("output_path") {
        let Some(output_path) = output_path.as_str() else {
            return Err("\"output_path\" must be a string".to_string());
        };
        settings.output_path = PathBuf::from(output_path);
    }
    if let Some(width) = map.get("width") {
        settings.width = sanitize_dimension_json(width, "width")?;
    }
    if let Some(height) = map.get("height") {
        settings.height = sanitize_dimension_json(height, "height")?;
    }
    if let Some(fps) = map.get("fps") {
        let Some(fps) = fps.as_f64() else {
            return Err("\"fps\" must be a number".to_string());
        };
        settings.fps = sanitize_fps(fps);
    }
    if let Some(video_bitrate_kbps) = map.get("video_bitrate_kbps") {
        let raw = json_integer_value(video_bitrate_kbps, "video_bitrate_kbps")?;
        settings.video_bitrate_kbps =
            sanitize_video_bitrate_kbps(raw.clamp(1.0, MAX_VIDEO_BITRATE_KBPS as f64) as u32);
    }
    if let Some(audio_bitrate_kbps) = map.get("audio_bitrate_kbps") {
        let raw = json_integer_value(audio_bitrate_kbps, "audio_bitrate_kbps")?;
        settings.audio_bitrate_kbps =
            sanitize_audio_bitrate_kbps(raw.clamp(0.0, MAX_AUDIO_BITRATE_KBPS as f64) as u32);
    }
    if let Some(format) = map.get("format") {
        let Some(format) = format.as_str() else {
            return Err("\"format\" must be a string".to_string());
        };
        let normalized = format.trim();
        if normalized.eq_ignore_ascii_case(ExportFormat::Mp4.as_str()) {
            settings.format = ExportFormat::Mp4;
        } else if normalized.eq_ignore_ascii_case(ExportFormat::Mkv.as_str()) {
            settings.format = ExportFormat::Mkv;
        } else {
            return Err(format!(
                "\"format\" is unsupported ({format:?}); only \"mp4\" and \"mkv\" are supported"
            ));
        }
    }
    if let Some(sei_embed) = map.get("sei_embed") {
        let Some(sei_embed) = sei_embed.as_bool() else {
            return Err("\"sei_embed\" must be a boolean".to_string());
        };
        settings.sei_embed = sei_embed;
    }
    if let Some(burn_in_captions) = map.get("burn_in_captions") {
        let Some(burn_in_captions) = burn_in_captions.as_bool() else {
            return Err("\"burn_in_captions\" must be a boolean".to_string());
        };
        settings.burn_in_captions = burn_in_captions;
    }

    Ok(settings)
}

// ---------------------------------------------------------------------------
// Export-queue persistence seam
// ---------------------------------------------------------------------------

/// Persist queue STATE (jobs with settings/label/state, plus the id
/// counter) to `path`, delegating verbatim to
/// `crate::export_queue::save_queue_to_path`: pretty JSON written
/// atomically (temp sibling + rename, rolling `<path>.bak`, missing
/// parents created). Restore semantics are `export_queue`'s: a job
/// saved while running reloads as queued (never resumed mid-encode),
/// terminal jobs are preserved, and job ids are never reused. Errors
/// propagate unchanged (they name the path).
///
/// This is a free function taking the path explicitly -- rather than
/// stored dialog state -- because the caller owns the queue (in
/// `app.rs`, an `Arc<Mutex<ExportQueue>>`) and should own the snapshot
/// location too; [`ExportDialogState`] deliberately stays exactly the
/// settings (including the persisted `burn_in_captions` flag,
/// T2569), the dialog-only loudnorm toggle, range fields and source
/// dimensions, and run-result fields documented on it.
pub fn save_queue_snapshot(queue: &ExportQueue, path: &Path) -> Result<(), String> {
    save_queue_to_path(queue, path)
}

/// Load queue STATE previously written by [`save_queue_snapshot`],
/// delegating verbatim to `crate::export_queue::load_queue_from_path`
/// (same restore semantics: running jobs reload as queued, terminal
/// jobs preserved). A missing/unreadable file or invalid snapshot is
/// an `Err` naming the path -- never a silently emptied queue. The
/// caller wraps the result in `Arc<Mutex<...>>` again as its app layer
/// requires.
pub fn load_queue_snapshot(path: &Path) -> Result<ExportQueue, String> {
    load_queue_from_path(path)
}

/// Seam default location for the export-queue snapshot: the
/// [`EXPORT_QUEUE_SNAPSHOT_ENV_VAR`] environment variable when set to
/// a non-blank value, otherwise the relative path
/// [`DEFAULT_QUEUE_SNAPSHOT_FILE_NAME`] (`export-queue.json`),
/// resolved against the process working directory at save/load time.
///
/// This module has no application-directories or settings knowledge,
/// so this default is only a seam for now: the integrator (`app.rs`,
/// which owns the queue) should pass a settings-driven path explicitly
/// to [`save_queue_snapshot`] / [`load_queue_snapshot`] instead of
/// relying on the working-directory fallback.
pub fn default_queue_snapshot_path() -> PathBuf {
    default_queue_snapshot_path_from(
        std::env::var(EXPORT_QUEUE_SNAPSHOT_ENV_VAR)
            .ok()
            .as_deref(),
    )
}

/// Pure core of [`default_queue_snapshot_path`] over an already-read
/// environment value, so the override/fallback rules are testable
/// without mutating the process environment (the `fonts.rs`
/// `candidate_font_paths_with` pattern): a non-blank override wins
/// (surrounding whitespace ignored), anything else falls back to
/// [`DEFAULT_QUEUE_SNAPSHOT_FILE_NAME`].
fn default_queue_snapshot_path_from(env_override: Option<&str>) -> PathBuf {
    if let Some(override_path) = env_override.map(str::trim).filter(|value| !value.is_empty()) {
        return PathBuf::from(override_path);
    }
    PathBuf::from(DEFAULT_QUEUE_SNAPSHOT_FILE_NAME)
}

// ---------------------------------------------------------------------------
// Named export presets file persistence
// ---------------------------------------------------------------------------

/// Default location of the named export-presets file:
/// `crate::settings::config_dir()/export-dialog-presets.json` -- the
/// per-user config dir (`$OPENREEL_CONFIG_DIR`, else
/// `%APPDATA%/OpenEditor`, else `$XDG_CONFIG_HOME/OpenEditor`, else
/// `$HOME/.config/OpenEditor`), so named presets are global to the
/// user, not stored per project. `crate::settings::config_dir` is
/// `pub`, so this resolves exactly like
/// `crate::settings::settings_path`.
pub fn presets_file_path() -> PathBuf {
    crate::settings::config_dir().join(NAMED_EXPORT_PRESETS_FILE_NAME)
}

/// Read the named-presets file at `path` as a `name -> settings JSON`
/// map: a missing file yields an empty map (the first-run state, not
/// an error), while any other read failure, invalid JSON, or a
/// non-object top level is an `Err` naming `path` (the corrupt file
/// is left in place for the caller to inspect or overwrite). Entry
/// values are *not* validated here -- [`load_named_export_preset`]
/// validates the one entry it returns via
/// [`ExportDialogState::restore_settings_json`], and
/// [`save_named_export_preset`] preserves untouched entries verbatim.
fn load_named_presets_map(path: &Path) -> Result<serde_json::Map<String, Value>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(serde_json::Map::new())
        }
        Err(err) => {
            return Err(format!(
                "failed to read named export presets from {}: {err}",
                path.display()
            ))
        }
    };
    let value: Value = serde_json::from_str(&text).map_err(|err| {
        format!(
            "invalid named export presets in {}: {err}",
            path.display()
        )
    })?;
    let Some(map) = value.as_object() else {
        return Err(format!(
            "invalid named export presets in {}: top level must be a JSON object mapping preset names to export settings",
            path.display()
        ));
    };
    Ok(map.clone())
}

/// Write `map` to `path` as pretty JSON, following the settings
/// `save_to_path` atomic pattern: parent directories are created,
/// the write goes to a sibling `.tmp` file that is then renamed over
/// the destination (best-effort replace on Windows, where `rename`
/// refuses to replace an existing file), so an interrupted save
/// cannot leave a half-written presets file. Failures name `path`
/// and leave any previous file in place.
fn write_named_presets_map_atomically(
    path: &Path,
    map: &serde_json::Map<String, Value>,
) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|err| {
                format!(
                    "failed to create named export presets dir {}: {err}",
                    parent.display()
                )
            })?;
        }
    }
    let mut json = serde_json::to_string_pretty(&Value::Object(map.clone())).map_err(|err| {
        format!(
            "failed to serialize named export presets for {}: {err}",
            path.display()
        )
    })?;
    json.push('\n');
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, &json).map_err(|err| {
        format!(
            "failed to write named export presets to {}: {err}",
            path.display()
        )
    })?;
    match std::fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(first_error) => {
            // Windows `rename` refuses to replace an existing file.
            let _ = std::fs::remove_file(path);
            match std::fs::rename(&tmp, path) {
                Ok(()) => Ok(()),
                Err(_) => {
                    let _ = std::fs::remove_file(&tmp);
                    Err(format!(
                        "failed to save named export presets to {}: {first_error}",
                        path.display()
                    ))
                }
            }
        }
    }
}

/// Save `state`'s settings under `name` in the named-presets file at
/// `path`, inserting (or overwriting) that one entry and atomically
/// rewriting the whole file (temp sibling + rename, see
/// [`write_named_presets_map_atomically`]; missing parent dirs are
/// created). A missing presets file starts from an empty map; a
/// malformed existing file is an `Err` naming `path` rather than
/// being silently clobbered, and any other entries are preserved
/// verbatim.
///
/// `name` is trimmed: a blank (empty or whitespace-only) name is an
/// `Err` and nothing is written, and the trimmed name is the stored
/// key. Only the settings are stored, via the existing
/// [`ExportDialogState::snapshot_settings_json`] (the nine
/// [`ExportSettings`] fields, sanitized as there, including the
/// persisted `burn_in_captions` flag, T2569): the dialog-only
/// loudnorm toggle, range fields and source dimensions are
/// deliberately *not* persisted, exactly as in a plain settings
/// snapshot.
pub fn save_named_export_preset(
    path: &Path,
    name: &str,
    state: &ExportDialogState,
) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("export preset name must not be blank".to_string());
    }
    let mut map = load_named_presets_map(path)?;
    map.insert(name.to_string(), state.snapshot_settings_json());
    write_named_presets_map_atomically(path, &map)
}

/// Load the settings saved under `name` (trimmed, exactly as
/// [`save_named_export_preset`] stores it) from the named-presets
/// file at `path`. A missing file or a missing name yields
/// `Ok(None)` -- no preset by that name yet is a normal first-run
/// state. Invalid JSON, a non-object top level, or an entry that
/// [`ExportDialogState::restore_settings_json`] rejects is an `Err`
/// naming `path` (the restore error, naming the offending field, is
/// included for a bad entry).
///
/// Deserialization reuses the snapshot restore path rather than a
/// second parser: the stored value is restored onto a fresh
/// [`ExportDialogState::default`] via
/// [`ExportDialogState::restore_settings_json`] and that state's
/// `settings` are returned, so missing fields fall back to
/// [`ExportSettings::default`] and present values are sanitized
/// exactly as a settings snapshot restore sanitizes them. The
/// dialog-only loudnorm toggle/range/source dimensions are never
/// persisted (see [`save_named_export_preset`]), so nothing else
/// comes back; `burn_in_captions` does come back, as a persisted
/// settings field (T2569).
pub fn load_named_export_preset(
    path: &Path,
    name: &str,
) -> Result<Option<ExportSettings>, String> {
    let map = load_named_presets_map(path)?;
    let Some(value) = map.get(name.trim()) else {
        return Ok(None);
    };
    let mut restored = ExportDialogState::default();
    restored.restore_settings_json(value).map_err(|err| {
        format!(
            "invalid named export preset {:?} in {}: {err}",
            name.trim(),
            path.display()
        )
    })?;
    Ok(Some(restored.settings))
}

/// Sorted names of every preset stored in the named-presets file at
/// `path`. A missing file yields an empty list; a malformed file is
/// an `Err` naming `path` (see [`load_named_presets_map`]). Entry
/// values are not validated -- this only lists keys, so a preset
/// whose settings are bad still lists its name (loading it via
/// [`load_named_export_preset`] is what reports the bad entry).
pub fn list_named_export_presets(path: &Path) -> Result<Vec<String>, String> {
    let map = load_named_presets_map(path)?;
    let mut names: Vec<String> = map.keys().cloned().collect();
    names.sort();
    Ok(names)
}

/// Show the native save dialog for the export output, pre-filled with
/// `default_name` (see [`ensure_format_extension`]). Returns the chosen
/// path, or `None` if the user cancelled. An empty `default_name` falls
/// back to the format's default file name (`"output.<extension>"`):
/// [`DEFAULT_EXPORT_FILE_NAME`] for MP4, `"output.mkv"` for MKV. A
/// chosen path with no extension gains `format`'s
/// [`ExportFormat::extension`]; an existing extension is kept verbatim.
///
/// Uses `rfd` directly, mirroring `project_io::save_project_dialog`:
/// the `project_io` helpers are project-file specific (`.oreel` filter
/// and extension), which would be wrong for a video output.
///
/// Blocking: see the threading caveat in `project_io` -- call only from
/// the egui UI thread in response to a click, never per-frame or from a
/// worker thread.
pub fn save_export_dialog_for_format(
    default_name: &str,
    format: ExportFormat,
) -> Option<PathBuf> {
    // PR-A (Android P0): rfd 0.15 has no Android backend, so the dialog
    // call is gated out on Android and this returns `None` — the same
    // value a cancelled dialog yields — until a SAF picker lands (P1).
    // The desktop path below is unchanged.
    #[cfg(target_os = "android")]
    {
        let _ = (default_name, format);
        None
    }
    #[cfg(not(target_os = "android"))]
    {
        let default_name_owned = if default_name.trim().is_empty() {
            default_export_file_name_for_format(format)
        } else {
            default_name.to_owned()
        };
        let default_name = default_name_owned.as_str();
        rfd::FileDialog::new()
            .add_filter("MP4/MKV Video", EXPORT_EXTENSIONS)
            .set_title("Export Video")
            .set_file_name(default_name)
            .save_file()
            .map(|path| ensure_format_extension(&path, format))
    }
}

/// [`save_export_dialog_for_format`] with the default MP4 format, kept
/// for existing callers: an empty `default_name` falls back to
/// [`DEFAULT_EXPORT_FILE_NAME`] and a chosen path with no extension
/// gains `.mp4` (see [`ensure_mp4_extension`]).
pub fn save_export_dialog(default_name: &str) -> Option<PathBuf> {
    save_export_dialog_for_format(default_name, ExportFormat::Mp4)
}

// ---------------------------------------------------------------------------
// Frame-sequence runner
// ---------------------------------------------------------------------------

/// Encode a rendered frame sequence to the settings' container (MP4 by
/// default, MKV when `settings.format` is [`ExportFormat::Mkv`]) by
/// piping raw RGBA frames to ffmpeg's stdin (see
/// [`crate::export::run_export_pipe_frames`]).
/// No-effects form: delegates to [`run_export_png_frames_with_effects`]
/// with an empty slice, so its argv is exactly the historical one.
///
/// Despite the name, no PNG files are written and no PNG encoder exists
/// in this crate: `frame_provider(frame_index)` returns one raw RGBA
/// frame (`width * height * 4` bytes) per index `0..total_frames`,
/// called synchronously in order on the writer thread, so provider
/// latency directly throttles the encode and there is no prefetching or
/// parallel rendering. `total_frames` is typically
/// `frame_count_for_duration(duration_sec, settings.fps)`.
///
/// `width`/`height` must match `settings` exactly (rejected before any
/// provider call or spawn otherwise -- the two are redundant by design
/// of the call site, so disagreement is treated as a caller bug rather
/// than silently preferring one). `wav`, when present, is a mixdown the
/// caller has already rendered and joins as the second ffmpeg input.
///
/// On success returns the output path as a (lossy) string -- the same
/// `Ok` payload [`ExportDialogState::finish`] / `result` carries -- but
/// only after [`check_output_file`] proves the output exists and is
/// non-empty. On failure the error names the failing step (provider,
/// frame size, stdin write, ffmpeg exit with its stderr tail, or the
/// missing/empty output). There is no cancellation token on this direct
/// path and no parallel/segmented encoding: this is one serial ffmpeg
/// process, and the call blocks until it exits, so call it from a
/// worker thread.
pub fn run_export_png_frames<F, P>(
    settings: &ExportSettings,
    frame_provider: F,
    total_frames: u64,
    width: u32,
    height: u32,
    wav: Option<PathBuf>,
    on_progress: P,
) -> Result<String, String>
where
    F: FnMut(u64) -> Result<Vec<u8>, String> + Send,
    P: FnMut(ExportProgress) + Send,
{
    run_export_png_frames_with_effects(
        settings,
        frame_provider,
        total_frames,
        width,
        height,
        wav,
        &[],
        on_progress,
    )
}

/// Effects-aware variant of [`run_export_png_frames`]: identical frame
/// feeding, dimension/settings validation (both still happen before
/// any provider call or ffmpeg spawn), progress, and output checking,
/// except the encode delegates to
/// [`crate::export::run_export_pipe_frames_with_effects`], so a
/// non-empty [`crate::effects::ffmpeg_filter_chain`] for `effects` is
/// appended after the pinned `scale=` segment inside the single `-vf`
/// argv element. Empty/disabled/neutral `effects` encode exactly the
/// [`run_export_png_frames`] argv. Signature is
/// [`run_export_png_frames`]'s plus `effects` (before `on_progress`).
pub fn run_export_png_frames_with_effects<F, P>(
    settings: &ExportSettings,
    frame_provider: F,
    total_frames: u64,
    width: u32,
    height: u32,
    wav: Option<PathBuf>,
    effects: &[crate::effects::EffectState],
    on_progress: P,
) -> Result<String, String>
where
    F: FnMut(u64) -> Result<Vec<u8>, String> + Send,
    P: FnMut(ExportProgress) + Send,
{
    if width != settings.width || height != settings.height {
        return Err(format!(
            "frame size {width}x{height} does not match export settings {}x{}",
            settings.width, settings.height
        ));
    }
    match run_export_pipe_frames_with_effects(
        settings,
        total_frames,
        frame_provider,
        wav.as_deref(),
        effects,
        on_progress,
    ) {
        Ok(_status) => {
            check_output_file(&settings.output_path)?;
            Ok(settings.output_path.to_string_lossy().into_owned())
        }
        Err(error) => Err(error),
    }
}

/// Editor-core export-ctx fields for the dialog's HDR colour choices
/// (T1992): one `("colorPrimaries" | "colorTransfer" | "colorSpace",
/// value)` pair per `Some` field of `state` (in primaries/transfer/
/// space order), and no pair for a `None` ("Default") field. Values are
/// emitted verbatim as stored -- the pickers only ever store one of
/// [`HDR_PRIMARIES_OPTIONS`] / [`HDR_TRANSFER_OPTIONS`] /
/// [`HDR_COLOR_SPACE_OPTIONS`], and editor-core's strict
/// `parse_hdr_color_choice` (`apps/editor-core/src/export_args.rs`)
/// re-validates (trim + lowercase) at consumption time regardless.
///
/// App/export ctx follow-up consumes this: the app layer that builds
/// the editor-core export ctx (the queued native path's ctx builder /
/// `confirm_and_start_export` threading) should merge these pairs into
/// the ctx JSON so `export_args` emits `-color_primaries` /
/// `-color_trc` / `-colorspace` for the chosen keys (absent key = the
/// baseline `bt709` tag, whole-file mp4/mkv only). This dialog does not
/// thread them into a runner yet -- like the export range, the choices
/// are dialog state only until that wiring lands.
pub fn hdr_ctx_json_fields(state: &ExportDialogState) -> Vec<(String, String)> {
    let mut fields = Vec::new();
    if let Some(primaries) = &state.hdr_color_primaries {
        fields.push(("colorPrimaries".to_string(), primaries.clone()));
    }
    if let Some(transfer) = &state.hdr_color_transfer {
        fields.push(("colorTransfer".to_string(), transfer.clone()));
    }
    if let Some(space) = &state.hdr_color_space {
        fields.push(("colorSpace".to_string(), space.clone()));
    }
    fields
}

// ---------------------------------------------------------------------------
// Dialog state + egui window
// ---------------------------------------------------------------------------

/// Kind of [`ExportDialogState::preset_status`]: whether the latest
/// named-preset operation succeeded ([`PresetStatusKind::Info`]) or
/// failed ([`PresetStatusKind::Error`], e.g. a file IO/parse error
/// from the presets file, a not-found name, an out-of-range index, or
/// an empty save name). The picker renders `Info` as the small weak
/// label and `Error` in red (see `render_presets_section`), so a
/// failure is never mistaken for a success.
///
/// Meaningful only while `preset_status` is `Some(..)`: a cleared
/// status resets it to the default `Info`. Dialog-state only, like
/// the status it qualifies -- not persisted/restored (see
/// [`ExportDialogState::preset_status`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PresetStatusKind {
    /// The preset operation succeeded (e.g. `"Loaded preset {name}"`,
    /// `"Saved preset {name}"`); rendered as a small weak label.
    #[default]
    Info,
    /// The preset operation failed (a truncated file error, or a
    /// not-found / out-of-range / empty-name outcome); rendered in red.
    Error,
}

/// State for the export dialog window: the settings being edited, the
/// caption burn-in toggle (persisted via `settings`, T2569), the
/// CEA-608 SEI embed toggle (likewise persisted via `settings`,
/// T2879), the caller-supplied caption-track label shown beside
/// those toggles (T3072) and the
/// dialog-only loudness-normalize toggle, the
/// dialog-only export-range fields, the dialog-only HDR colour
/// choices, caller-supplied source dimensions and named-preset UI
/// state, plus the progress/result of the last (or in-flight) export.
///
/// Exactly these fields, by design: the caller owns the worker thread
/// and relays its output back in with [`Self::note_progress`] /
/// [`Self::finish`] from the UI thread, so no channel or thread handle
/// needs to live here.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ExportDialogState {
    /// Export settings edited by the window (format defaults to MP4 and
    /// is selectable MP4/MKV in the window; [`Self::reset`] keeps it).
    pub settings: ExportSettings,
    /// Caption burn-in toggle edited by the window's "Burn in captions"
    /// checkbox (default `false`; [`Self::reset`] clears this dialog
    /// toggle).
    ///
    /// Persisted via settings (T2569): mirrored into
    /// [`ExportSettings::burn_in_captions`] in [`Self::ui`] and at
    /// confirm, and written by [`Self::snapshot_settings_json`] (see
    /// [`settings_to_json_value`]), so settings/preset/queue
    /// snapshots carry it and a queued re-export re-attaches burn-in
    /// from the persisted flag. When on, captions are burned into
    /// the picture at export (ASS sidecar); this requires the ffmpeg
    /// `subtitles` filter, probe-gated at confirm via
    /// [`burn_in_probe_ok`] -- [`Self::confirm_and_start_export`]
    /// aborts with [`BURN_IN_UNAVAILABLE_ERROR`] when the filter is
    /// unavailable, rather than exporting without burn-in.
    pub burn_in_captions: bool,
    /// CEA-608 SEI embed toggle edited by the window's "Embed CEA-608
    /// captions (SEI)" checkbox (default `false`; [`Self::reset`]
    /// clears this dialog toggle).
    ///
    /// Persisted via settings (the T2330 `ExportSettings::sei_embed`
    /// field; this dialog twin landed in T2879): mirrored into
    /// [`ExportSettings::sei_embed`] in [`Self::ui`] and at confirm
    /// (the `burn_in_captions`/T2569 precedent), and written by
    /// [`Self::snapshot_settings_json`] (see
    /// [`settings_to_json_value`]), so settings/preset/queue
    /// snapshots carry it and a queued re-export re-attaches the
    /// embed from the persisted flag. Web parity for the `false`
    /// default: the web export defaults carry no CEA-608 key and
    /// embedding there is the opt-in File > Embed CEA-608 captions
    /// action, never default-on.
    ///
    /// Unlike `burn_in_captions`, restoring settings also syncs this
    /// toggle *from* the restored `settings.sei_embed` ([`Self::new`],
    /// [`Self::restore_settings_json`], named-preset apply): before
    /// T2879 the checkbox read `settings.sei_embed` directly, so the
    /// toggle following a restore preserves that behaviour -- a
    /// restore that left the toggle stale would be silently cleared
    /// by the next render's mirror back into settings.
    ///
    /// When on, the native app path builds the per-frame CEA-608
    /// schedule from the project subtitles at `settings.fps` because
    /// `settings.sei_embed` is set, and queue stage `'sei'` embeds it
    /// into the muxed MP4 (no re-encode). Honest gates, labelled in
    /// [`Self::ui`]: embedding requires captions to embed, a
    /// 29.97/30 fps export, and an MP4/H.264 output. The container
    /// and fps requirements are pre-gated at confirm (T2989, see
    /// [`Self::confirm_and_start_export`]): SEI on with a non-MP4
    /// container records [`SEI_REQUIRES_MP4_ERROR`] and an
    /// unsupported resolved fps (see [`sei_fps_ok`]) records
    /// [`SEI_REQUIRES_29_97_OR_30_FPS_ERROR`], both before enqueue,
    /// instead of failing only at queue stage `'sei'` after the
    /// encode. The remaining requirements (captions to embed, a
    /// non-empty schedule) are still enforced downstream (the
    /// schedule builder's empty-schedule refusal and the embed
    /// pass's own errors) -- the dialog carries no caption cues to
    /// check here, and the embed pass rewrites the finished MP4
    /// and spawns no filter, so there is no probe gate like
    /// burn-in's `subtitles` filter.
    pub sei_embed: bool,
    /// Caption track the burn-in/SEI toggles will use, as shown by
    /// the read-only label beside them in [`Self::ui`] (T3072):
    /// `None` = all tracks, `Some(id)` = the captions panel's track
    /// filter snapshot (rendered as `"{id} (panel filter)"`; see
    /// [`caption_track_display_label`]).
    ///
    /// Caller-supplied display context (default `None`;
    /// [`Self::new`] also starts `None`, and [`Self::reset`] clears
    /// it back to `None` -- the app re-supplies it on the next open):
    /// the app sets it at dialog open from the captions panel's
    /// sanitized track filter via [`Self::set_caption_track_label`]
    /// (app wiring is a follow-up, see that setter). Assign through
    /// that setter rather than directly so the value is trimmed /
    /// capped at [`CAPTION_TRACK_LABEL_MAX_CHARS`] (the captions
    /// panel sanitize rule, mirrored locally); reads re-sanitize via
    /// [`Self::sanitized_caption_track_label`] regardless.
    ///
    /// Dialog-state only, by design (the `loudnorm` /
    /// [`Self::source_dimensions`] precedent): unlike the
    /// `burn_in_captions`/`sei_embed` twins this is deliberately
    /// *not* a field of [`ExportSettings`] (no such settings field
    /// exists) and is *not* written by
    /// [`Self::snapshot_settings_json`] (see
    /// [`settings_to_json_value`]), so persisted settings/queue
    /// snapshots are unchanged and
    /// [`Self::restore_settings_json`] leaves it untouched. The
    /// burn-in/SEI derivation itself (which cues each track filter
    /// keeps) already lives app-side; this field only makes the
    /// chosen track visible in the dialog.
    pub caption_track_label: Option<String>,
    /// Loudness-normalize toggle edited by the window's
    /// "Loudness normalize" checkbox (default `false`;
    /// [`Self::reset`] clears it).
    ///
    /// Dialog-state only, by design: this is deliberately *not* a field
    /// of [`ExportSettings`] and is *not* written by
    /// [`Self::snapshot_settings_json`] (see [`settings_to_json_value`]),
    /// so persisted settings/queue snapshots are unchanged.
    /// [`Self::confirm_and_start_export`] threads this toggle into the
    /// queued runner via [`ExportRunner::with_loudnorm`] (T1455), which
    /// sets the strict-bool `loudnorm` ctx key (T1374) when on.
    /// (Unlike `burn_in_captions`, T2569, this toggle is not persisted
    /// via settings.)
    pub loudnorm: bool,
    /// Export-range start in seconds on the timeline (default `None` =
    /// the timeline start; [`Self::reset`] clears it).
    ///
    /// Dialog-state only, by design (the `loudnorm` T1322 precedent;
    /// `burn_in_captions` has since been persisted via settings,
    /// T2569): this is deliberately *not* a field of
    /// [`ExportSettings`] -- an audit of that struct shows exactly
    /// `output_path`, `width`, `height`, `fps`, `video_bitrate_kbps`,
    /// `audio_bitrate_kbps`, `format`, `sei_embed`, and
    /// `burn_in_captions`, with no timeline-range
    /// fields (the `in_sec`/`out_sec` in `export.rs` are per-clip
    /// *source* trims on `ExportClipSpec`, not a timeline range) --
    /// and is *not* written by [`Self::snapshot_settings_json`] (see
    /// [`settings_to_json_value`]), so persisted settings/queue
    /// snapshots are unchanged. Runner threading is a follow-up:
    /// `export_specs_from_project` takes no range and maps every clip
    /// on the chosen track, and [`ExportRunner`] has no range field,
    /// so a stored range does not trim a native export yet (the UI
    /// labels this honestly). The effective bounds (unset/non-finite
    /// handling, clamping to a known duration) are
    /// [`Self::effective_range`]; the pair is edited only when the
    /// dialog can derive the timeline duration (see [`Self::ui`]).
    pub range_in_sec: Option<f64>,
    /// Export-range end in seconds on the timeline (default `None` =
    /// the timeline end; [`Self::reset`] clears it). Dialog-state
    /// only, with the same snapshot/runner follow-up status as
    /// [`Self::range_in_sec`].
    pub range_out_sec: Option<f64>,
    /// HDR colour-primaries choice edited by the window's
    /// "Primaries" combo-box (default `None` = "Default"; one of
    /// [`HDR_PRIMARIES_OPTIONS`] when set; [`Self::reset`] clears it
    /// back to `None`).
    ///
    /// Dialog-state only, by design (the `loudnorm`/range precedent,
    /// T1672 for the range): this is deliberately
    /// *not* a field of [`ExportSettings`] and is *not* written by
    /// [`Self::snapshot_settings_json`] (see [`settings_to_json_value`]),
    /// so persisted settings/queue snapshots are unchanged and
    /// [`Self::restore_settings_json`] leaves it untouched. The
    /// app/export ctx follow-up consumes it via
    /// [`hdr_ctx_json_fields`] as the editor-core `ctx.colorPrimaries`
    /// key (T1686); see that helper and [`Self::hdr_color_transfer`].
    pub hdr_color_primaries: Option<String>,
    /// HDR colour-transfer choice edited by the window's "Transfer"
    /// combo-box (default `None` = "Default"; one of
    /// [`HDR_TRANSFER_OPTIONS`] when set; [`Self::reset`] clears it
    /// back to `None`). Dialog-state only, with the same
    /// snapshot/restore/runner follow-up status as
    /// [`Self::hdr_color_primaries`] (consumed as `ctx.colorTransfer`).
    pub hdr_color_transfer: Option<String>,
    /// HDR colour-space choice edited by the window's "Colour space"
    /// combo-box (default `None` = "Default"; one of
    /// [`HDR_COLOR_SPACE_OPTIONS`] when set; [`Self::reset`] clears it
    /// back to `None`). Dialog-state only, with the same
    /// snapshot/restore/runner follow-up status as
    /// [`Self::hdr_color_primaries`] (consumed as `ctx.colorSpace`).
    pub hdr_color_space: Option<String>,
    /// Source `(width, height)` dimensions supplied by the caller via
    /// [`Self::set_source_dimensions`] (default empty; [`Self::new`]
    /// also starts empty, and [`Self::reset`] keeps the stored pairs --
    /// the caller replaces them on the next open).
    ///
    /// Dialog-state only, by design (the `loudnorm`/range
    /// precedent): this is deliberately *not* a field of
    /// [`ExportSettings`] and is *not* written by
    /// [`Self::snapshot_settings_json`] (see [`settings_to_json_value`]),
    /// so persisted settings/queue snapshots are unchanged and
    /// [`Self::restore_settings_json`] leaves it untouched. The dialog
    /// uses it read-only, after the resolution-preset row: the
    /// suggested source resolution (`suggest_export_resolution` +
    /// `resolution_hint_label`) and the source-matched smart-render
    /// hint (`smart_render_hint`) are shown as labels only -- a
    /// suggestion is never auto-applied to `settings` (the user
    /// applies it via a preset or the width/height drags). Empty (or
    /// all-zero, which the setter drops) hides both hints. App wiring
    /// is a follow-up: see [`Self::set_source_dimensions`].
    pub source_dimensions: Vec<(u32, u32)>,
    /// Sorted names of the saved named export presets offered by the
    /// dialog's preset picker (default empty; [`Self::new`] also
    /// starts empty, and [`Self::reset`] *keeps* the list -- it is
    /// external file state, refreshed via [`Self::refresh_presets`],
    /// not a dialog edit to undo).
    ///
    /// Dialog-state only, by design (the toggles/range/source-dimension
    /// precedent): this is *not* persisted by
    /// [`Self::snapshot_settings_json`] (see [`settings_to_json_value`]),
    /// so persisted settings/queue snapshots are unchanged and
    /// [`Self::restore_settings_json`] leaves it untouched. The list is
    /// populated only by an explicit [`Self::refresh_presets`] call
    /// (the render path never hits the filesystem per frame); a failed
    /// refresh clears it and reports the error in [`Self::preset_status`].
    /// See [`list_named_export_presets`] for the file-side listing.
    pub preset_names: Vec<String>,
    /// Text typed into the preset picker's name field (default empty;
    /// [`Self::new`] also starts empty, and [`Self::reset`] clears it
    /// back to empty). This is the draft name handed to
    /// [`Self::save_current_preset`] when the picker section's
    /// "Save preset" button is clicked. Dialog-state only and not
    /// persisted/restored (see [`Self::preset_names`]).
    pub preset_name_draft: String,
    /// Latest named-preset operation status shown as the picker
    /// section's status label (default `None`; [`Self::new`] also
    /// starts `None`, and [`Self::reset`] clears it back to `None`).
    ///
    /// Set exactly by [`Self::apply_named_preset`]
    /// (`"Loaded preset {name}"` / `"Preset not found: {name}"`),
    /// [`Self::apply_named_preset_at`] (`"Preset index out of range:
    /// {index}"` when `index` names no entry of [`Self::preset_names`];
    /// its in-range outcomes delegate to [`Self::apply_named_preset`]
    /// and set the status from there),
    /// [`Self::save_current_preset`] (`"Saved preset {name}"` /
    /// `"Preset name must not be empty"`), and the `refresh_presets`
    /// cores (cleared on success, the possibly truncated file error
    /// on failure; see [`truncate_preset_status`]). Dialog-state only
    /// and not persisted/restored (see [`Self::preset_names`]).
    ///
    /// Written together with [`Self::preset_status_kind`] by
    /// [`Self::set_preset_status_info`] / [`Self::set_preset_status_error`]
    /// (and cleared together on refresh success / [`Self::reset`]);
    /// assign through those setters rather than to this field
    /// directly, so the kind never lags the message.
    pub preset_status: Option<String>,
    /// Kind of [`Self::preset_status`] (see [`PresetStatusKind`]):
    /// `Info` for a success message, `Error` for a failure (file
    /// IO/parse error, not-found, out-of-range, or empty name), so
    /// the picker can render failures in red instead of as the weak
    /// success label. Default `Info`; meaningful only while
    /// `preset_status` is `Some(..)` -- clearing the status resets
    /// it to `Info`. Dialog-state only and not persisted/restored,
    /// exactly like [`Self::preset_status`].
    pub preset_status_kind: PresetStatusKind,
    /// Name of the last named preset successfully loaded or saved
    /// (default `None`; [`Self::new`] also starts `None`, and
    /// [`Self::reset`] clears it back to `None`). Shown as the preset
    /// combo-box's selected text via [`preset_combo_label`], so the
    /// user can see which preset most recently supplied the settings
    /// instead of a permanent `"Select preset"` prompt.
    ///
    /// Set exactly on the success arms of
    /// [`Self::apply_named_preset_from`] (`Ok(Some(..))`, to the
    /// trimmed loaded name -- the by-index
    /// [`Self::apply_named_preset_at`] delegates there, so it
    /// inherits this) and [`Self::save_current_preset_to`] (`Ok`,
    /// to the trimmed saved name). Every failure arm (not-found,
    /// malformed file, out-of-range index, blank save name) leaves
    /// it unchanged: the settings were not replaced, so the last
    /// loaded/saved name still describes them. It is likewise left
    /// untouched by [`Self::refresh_presets_from`] and
    /// [`Self::restore_settings_json`].
    ///
    /// Known limitation (honest by design, T2400): this is a
    /// *last-loaded/saved* label, not live-sync. Manual edits to
    /// `settings` elsewhere in the dialog are not tracked and do not
    /// clear it, so after such an edit the combo may still name a
    /// preset the current settings have diverged from, until the
    /// next successful load/save (or [`Self::reset`]). Dialog-state
    /// only and not persisted/restored (see [`Self::preset_names`]).
    pub current_preset_name: Option<String>,
    /// `true` once Export has been clicked / [`Self::run`] started, until
    /// [`Self::reset`]. While `started && result.is_none()` an export is
    /// considered in flight (the Export button is disabled).
    pub started: bool,
    /// Latest ffmpeg progress line relayed via [`Self::note_progress`].
    pub progress: Option<ExportProgress>,
    /// Outcome of the last export: `Ok(output_path)` on success, the
    /// combined error string on failure.
    pub result: Option<Result<String, String>>,
}

/// Name of the named preset at `index` in `state`'s
/// [`ExportDialogState::preset_names`] list, or `None` when `index`
/// is out of range (including an empty list). Pure read over the
/// in-memory list, in the order it is stored there (sorted when
/// populated by [`ExportDialogState::refresh_presets`] /
/// [`ExportDialogState::refresh_presets_from`]): no file access and
/// no mutation. This is the read half of
/// [`ExportDialogState::apply_named_preset_at`], which resolves the
/// same index against the same list before delegating to the
/// name-based apply.
pub fn named_preset_at(state: &ExportDialogState, index: usize) -> Option<&str> {
    state.preset_names.get(index).map(String::as_str)
}

/// Selected text for the preset picker combo-box: the name of the
/// last successfully loaded/saved preset
/// ([`ExportDialogState::current_preset_name`]) when there is one,
/// else the fixed `"Select preset"` prompt. The combo remains a
/// transient action menu (choosing an entry applies it immediately);
/// this label is the only persistent selection cue, which is why it
/// shows the last loaded/saved name rather than a fixed prompt
/// (T2400). Pure.
///
/// `Some("")` also falls back to the prompt, defensively: the
/// apply/save cores only ever store a trimmed non-empty name, so an
/// empty value can only come from direct field assignment. A
/// non-empty name is returned verbatim (no trimming here -- stored
/// values are already trimmed by those cores). Manual settings
/// edits do not clear the stored name (see
/// [`ExportDialogState::current_preset_name`]'s limitation note), so
/// this label is "last loaded/saved", not a live-sync indicator.
pub fn preset_combo_label(current: Option<&str>) -> &str {
    match current {
        Some(name) if !name.is_empty() => name,
        _ => "Select preset",
    }
}

impl ExportDialogState {
    /// State with the given settings and no export in flight.
    pub fn new(settings: ExportSettings) -> Self {
        // The SEI dialog toggle starts in sync with the given
        // settings (see the `sei_embed` field doc); every other
        // dialog toggle starts at its `false` default. With default
        // settings both readings coincide (`sei_embed: false`).
        let sei_embed = settings.sei_embed;
        Self {
            settings,
            burn_in_captions: false,
            sei_embed,
            caption_track_label: None,
            loudnorm: false,
            range_in_sec: None,
            range_out_sec: None,
            hdr_color_primaries: None,
            hdr_color_transfer: None,
            hdr_color_space: None,
            source_dimensions: Vec::new(),
            preset_names: Vec::new(),
            preset_name_draft: String::new(),
            preset_status: None,
            preset_status_kind: PresetStatusKind::Info,
            current_preset_name: None,
            started: false,
            progress: None,
            result: None,
        }
    }

    /// Replace the caller-supplied source dimensions (see the
    /// `source_dimensions` field doc): pairs with a zero width or
    /// height are dropped, the remaining order and duplicates are
    /// preserved (the engine's suggestion counts frequencies, so
    /// de-duplicating here would change the suggestion), and any
    /// previously stored pairs are replaced wholesale -- an empty or
    /// all-zero input therefore clears the hints. `settings` are
    /// untouched: the hints derived from these pairs are labels only.
    ///
    /// App follow-up (not wired in this module): the app's
    /// `start_export` / open-export path computes the dimensions from
    /// its media pool / project sources and calls this before opening
    /// the dialog, e.g.
    ///
    /// ```text
    /// // app.rs, start_export (follow-up integrator):
    /// let dims: Vec<(u32, u32)> = /* media pool / project sources */
    ///     .iter().map(|source| (source.width, source.height)).collect();
    /// export_dialog.set_source_dimensions(dims);
    /// export_dialog.window(ctx, &mut open, total_frames);
    /// ```
    ///
    /// (with `source.width`/`source.height` standing for the app's
    /// real source accessors); this module stores only the pairs.
    pub fn set_source_dimensions(&mut self, dims: Vec<(u32, u32)>) {
        self.source_dimensions = dims
            .into_iter()
            .filter(|&(width, height)| width > 0 && height > 0)
            .collect();
    }

    /// Set the caption-track label shown beside the burn-in/SEI
    /// toggles (see the `caption_track_label` field doc): `label` is
    /// sanitized exactly like the captions panel's track filter
    /// (trimmed, capped at [`CAPTION_TRACK_LABEL_MAX_CHARS`] chars,
    /// empty/whitespace becoming `None` = all tracks), stored, and
    /// returned. Interior characters are preserved verbatim. The
    /// rule is mirrored locally (`sanitize_caption_track_label`)
    /// rather than imported from captions-panel state.
    ///
    /// App follow-up (not wired in this module): the app's
    /// open-export path supplies the panel filter snapshot on every
    /// open, next to [`Self::set_source_dimensions`] /
    /// [`Self::refresh_presets`], e.g.
    ///
    /// ```text
    /// // app.rs, open_export_dialog (follow-up integrator):
    /// export_dialog.set_caption_track_label(
    ///     self.captions_panel.sanitized_track_filter().as_deref(),
    /// );
    /// // (then shown via export_window -> export_dialog.ui(...))
    /// ```
    pub fn set_caption_track_label(&mut self, label: Option<&str>) -> Option<String> {
        self.caption_track_label = sanitize_caption_track_label(label);
        self.caption_track_label.clone()
    }

    /// The stored [`Self::caption_track_label`] re-sanitized on read
    /// (trim/cap/empty-to-`None`, as [`Self::set_caption_track_label`]),
    /// so a directly assigned value renders the same as a setter
    /// value. Pure read; mutates nothing.
    pub fn sanitized_caption_track_label(&self) -> Option<String> {
        sanitize_caption_track_label(self.caption_track_label.as_deref())
    }

    /// Snapshot only the settings fields of this dialog as JSON (see
    /// [`settings_to_json_value`]), for persisting the user's export
    /// choices. The `started`/`progress`/`result` run state is
    /// deliberately *not* included: a snapshot taken mid-export or after
    /// a failure restores as plain settings, never as a resumed run.
    /// `burn_in_captions` IS included since T2569: it is now an
    /// [`ExportSettings`] field synced from the dialog toggle in
    /// `ui()`/confirm, so snapshots carry it like `sei_embed` --
    /// queued snapshots therefore carry the burn-in intent (captions
    /// burned into the picture at export, probe-gated on the ffmpeg
    /// `subtitles` filter), and a queued re-export re-attaches it
    /// from the persisted flag. The dialog `sei_embed` toggle is
    /// likewise synced from its dialog field in `ui()`/confirm
    /// (T2879), so snapshots carry the SEI intent the same way.
    /// `loudnorm` is likewise
    /// deliberately *not* included, for the same reason; confirm
    /// instead threads the in-memory toggle into the runner via
    /// [`ExportRunner::with_loudnorm`]. The dialog-only range fields
    /// (`range_in_sec`/`range_out_sec`) are likewise deliberately
    /// *not* included: they are not [`ExportSettings`] fields (see
    /// the field docs), and the runner-threaded follow-up that would
    /// trim by them has not landed yet. `source_dimensions` is
    /// likewise deliberately *not* included: it is caller-supplied
    /// dialog context (not an [`ExportSettings`] field, see the field
    /// doc), re-supplied via [`Self::set_source_dimensions`] on the
    /// next open rather than restored from a snapshot.
    /// `caption_track_label` is likewise deliberately *not*
    /// included: it is caller-supplied panel-filter context (not an
    /// [`ExportSettings`] field, see the field doc), re-supplied via
    /// [`Self::set_caption_track_label`] on the next open rather than
    /// restored from a snapshot. The
    /// named-preset UI fields (`preset_names` / `preset_name_draft` /
    /// `preset_status` / `preset_status_kind` / `current_preset_name`)
    /// are likewise deliberately *not* included:
    /// they are picker state over the separate named-presets file
    /// (see [`Self::preset_names`]), re-populated via
    /// [`Self::refresh_presets`] on the next open. The dialog-only HDR
    /// choices (`hdr_color_primaries` / `hdr_color_transfer` /
    /// `hdr_color_space`) are likewise deliberately *not* included:
    /// they are not [`ExportSettings`] fields (see
    /// [`Self::hdr_color_primaries`]), and the app/export ctx
    /// follow-up that would consume them via [`hdr_ctx_json_fields`]
    /// has not landed yet.
    pub fn snapshot_settings_json(&self) -> Value {
        settings_to_json_value(&self.settings)
    }

    /// Restore settings previously produced by
    /// [`Self::snapshot_settings_json`] (see [`settings_from_json_value`]
    /// for the accepted shape, defaults, and sanitization). Only
    /// `self.settings` is replaced (including the persisted
    /// `settings.burn_in_captions` flag), plus the one dialog twin
    /// synced from it: the dialog `sei_embed` toggle is set from the
    /// restored `settings.sei_embed` (see the `sei_embed` field doc
    /// for why it follows the restore, unlike the burn-in toggle).
    /// The dialog
    /// `burn_in_captions` toggle, `loudnorm`,
    /// `range_in_sec`/`range_out_sec`, the HDR choices
    /// (`hdr_color_primaries`/`hdr_color_transfer`/`hdr_color_space`),
    /// `source_dimensions`, `caption_track_label`, the named-preset fields
    /// (`preset_names`/`preset_name_draft`/`preset_status`/
    /// `preset_status_kind`/`current_preset_name`), and
    /// `started`/`progress`/`result` are left untouched (restoring
    /// neither starts nor clears an export, nor toggles the dialog
    /// burn-in/loudnorm toggles,
    /// nor touches the export range, the HDR choices, the source
    /// dimensions, or the named-preset fields), and
    /// on error this state is unchanged, since the value is fully
    /// parsed before anything is assigned.
    pub fn restore_settings_json(&mut self, value: &Value) -> Result<(), String> {
        let settings = settings_from_json_value(value)?;
        self.sei_embed = settings.sei_embed;
        self.settings = settings;
        Ok(())
    }

    /// Set [`Self::preset_status`] to a success/info `message` and
    /// [`Self::preset_status_kind`] to [`PresetStatusKind::Info`]
    /// together, so the picker renders it as the small weak label.
    /// The single write path for success outcomes (e.g.
    /// `"Loaded preset {name}"`, `"Saved preset {name}"`); prefer it
    /// over assigning the two fields directly.
    pub fn set_preset_status_info(&mut self, message: impl Into<String>) {
        self.preset_status = Some(message.into());
        self.preset_status_kind = PresetStatusKind::Info;
    }

    /// Set [`Self::preset_status`] to a failure `message` and
    /// [`Self::preset_status_kind`] to [`PresetStatusKind::Error`]
    /// together, so the picker renders it in red rather than as a
    /// success. The single write path for failure outcomes (truncated
    /// file errors via [`truncate_preset_status`], not-found,
    /// out-of-range, and empty-name messages); prefer it over
    /// assigning the two fields directly.
    pub fn set_preset_status_error(&mut self, message: impl Into<String>) {
        self.preset_status = Some(message.into());
        self.preset_status_kind = PresetStatusKind::Error;
    }

    /// Clear [`Self::preset_status`] back to `None` and
    /// [`Self::preset_status_kind`] back to the default
    /// [`PresetStatusKind::Info`] (meaningless while no status is
    /// shown). Used by the refresh-success arm and [`Self::reset`].
    fn clear_preset_status(&mut self) {
        self.preset_status = None;
        self.preset_status_kind = PresetStatusKind::Info;
    }

    /// Refresh [`Self::preset_names`] from the default named-presets
    /// file ([`presets_file_path`]), via [`Self::refresh_presets_from`].
    ///
    /// App follow-up (not wired in this module): the app calls this
    /// once when (re)opening the export dialog, exactly like the
    /// `set_source_dimensions` pre-open call, e.g.
    ///
    /// ```text
    /// // app.rs, open-export path (follow-up integrator):
    /// export_dialog.refresh_presets();
    /// export_dialog.window(ctx, &mut open, total_frames);
    /// ```
    ///
    /// The render path deliberately never calls this itself (that
    /// would hit the filesystem every frame); see
    /// [`render_presets_section`].
    pub fn refresh_presets(&mut self) {
        self.refresh_presets_from(&presets_file_path());
    }

    /// Path-param core of [`Self::refresh_presets`] (the
    /// `*_from`/`*_to` cores exist because [`presets_file_path`] is a
    /// fixed per-user config location that tests must not touch;
    /// this file has no `_with_path` method convention -- the
    /// explicit-path free functions `save_named_export_preset` /
    /// `load_named_export_preset` / `list_named_export_presets` are
    /// the precedent).
    ///
    /// On `Ok(names)` from [`list_named_export_presets`] (a missing
    /// file lists empty): `preset_names` is replaced with the sorted
    /// names and `preset_status` is cleared to `None`, so a stale
    /// earlier error cannot linger after the file becomes readable
    /// again. On `Err`: `preset_names` is cleared to empty and
    /// `preset_status` becomes the error truncated via
    /// [`truncate_preset_status`] to [`PRESET_STATUS_MAX_CHARS`]
    /// characters. `settings`, `preset_name_draft`,
    /// `current_preset_name`, the dialog burn-in/loudnorm toggles,
    /// range/source dimensions and the run state are never touched.
    pub fn refresh_presets_from(&mut self, path: &Path) {
        match list_named_export_presets(path) {
            Ok(names) => {
                self.preset_names = names;
                self.clear_preset_status();
            }
            Err(err) => {
                self.preset_names.clear();
                self.set_preset_status_error(truncate_preset_status(&err));
            }
        }
    }

    /// Apply the named preset `name` from the default named-presets
    /// file ([`presets_file_path`]), via
    /// [`Self::apply_named_preset_from`]. Returns `true` iff a preset
    /// by that (trimmed) name was loaded into [`Self::settings`].
    pub fn apply_named_preset(&mut self, name: &str) -> bool {
        self.apply_named_preset_from(&presets_file_path(), name)
    }

    /// Path-param core of [`Self::apply_named_preset`], over
    /// [`load_named_export_preset`] at `path` (see
    /// [`Self::refresh_presets_from`] for why the cores take the path).
    ///
    /// `name` is trimmed (the stored key is trimmed, as in
    /// [`save_named_export_preset`]) and that trimmed name is the one
    /// interpolated into the status strings below. On `Ok(Some)`:
    /// `settings` is replaced, `current_preset_name` becomes the
    /// trimmed `name` (the combo's selected text, via
    /// [`preset_combo_label`]), and `preset_status` becomes
    /// exactly `"Loaded preset {name}"`. On `Ok(None)` (missing file
    /// or missing name -- a blank trimmed name lands here too):
    /// `preset_status` becomes exactly `"Preset not found: {name}"`.
    /// On `Err` (malformed file / bad entry): `preset_status` becomes
    /// the error truncated via [`truncate_preset_status`]. Both
    /// failure arms return `false` and leave `settings` untouched
    /// (and `current_preset_name` unchanged, since the settings it
    /// names are still in place), as do all arms leave
    /// `preset_names`/`preset_name_draft`, the dialog
    /// burn-in/loudnorm toggles, range/source dimensions and the run
    /// state untouched (`settings.burn_in_captions` is replaced with
    /// `settings`; the dialog burn-in toggle is not synced here. The
    /// dialog `sei_embed` toggle *is* synced from the loaded
    /// `settings.sei_embed` on success, like
    /// [`Self::restore_settings_json`] -- see the `sei_embed` field
    /// doc).
    pub fn apply_named_preset_from(&mut self, path: &Path, name: &str) -> bool {
        let name = name.trim();
        match load_named_export_preset(path, name) {
            Ok(Some(settings)) => {
                self.sei_embed = settings.sei_embed;
                self.settings = settings;
                self.current_preset_name = Some(name.to_string());
                self.set_preset_status_info(format!("Loaded preset {name}"));
                true
            }
            Ok(None) => {
                self.set_preset_status_error(format!("Preset not found: {name}"));
                false
            }
            Err(err) => {
                self.set_preset_status_error(truncate_preset_status(&err));
                false
            }
        }
    }

    /// Apply the named preset at `index` in [`Self::preset_names`]
    /// from the default named-presets file ([`presets_file_path`]) --
    /// the by-index counterpart of [`Self::apply_named_preset`],
    /// for pickers that select presets by list position rather than
    /// by name (see [`named_preset_at`] for the pure read of that
    /// index). Returns `true` iff a preset was loaded into
    /// [`Self::settings`].
    ///
    /// The name is resolved by cloning `preset_names[index]` (the
    /// clone is needed because the delegate takes `&mut self`) and
    /// the call then delegates verbatim to
    /// [`Self::apply_named_preset`], inheriting its trimming, its
    /// `current_preset_name` update on success, and
    /// its exact `preset_status` outcomes (`"Loaded preset {name}"`
    /// on success, `"Preset not found: {name}"` for a listed name
    /// with no file entry, the truncated file error otherwise).
    /// Only an out-of-range `index` is handled here, before any
    /// file access: it returns `false`, sets `preset_status` to
    /// exactly `"Preset index out of range: {index}"` (consistent
    /// with the other apply failures above, which always set the
    /// status rather than failing silently), and leaves
    /// `settings`, `preset_names`/`preset_name_draft` and the rest
    /// of the dialog state untouched.
    pub fn apply_named_preset_at(&mut self, index: usize) -> bool {
        let Some(name) = self.preset_names.get(index).cloned() else {
            self.set_preset_status_error(format!("Preset index out of range: {index}"));
            return false;
        };
        self.apply_named_preset(&name)
    }

    /// Path-param core of [`Self::apply_named_preset_at`], over
    /// [`Self::apply_named_preset_from`] at `path` (see
    /// [`Self::refresh_presets_from`] for why the cores take the
    /// path): `index` is resolved against [`Self::preset_names`]
    /// exactly as there -- cloned, then delegated by name -- and an
    /// out-of-range `index` returns `false` with `preset_status`
    /// exactly `"Preset index out of range: {index}"` before any
    /// file access, leaving everything else untouched. In-range
    /// outcomes are [`Self::apply_named_preset_from`]'s verbatim.
    pub fn apply_named_preset_at_from(&mut self, path: &Path, index: usize) -> bool {
        let Some(name) = self.preset_names.get(index).cloned() else {
            self.set_preset_status_error(format!("Preset index out of range: {index}"));
            return false;
        };
        self.apply_named_preset_from(path, &name)
    }

    /// Save the current [`Self::settings`] under `name` in the default
    /// named-presets file ([`presets_file_path`]), via
    /// [`Self::save_current_preset_to`]. Returns `true` iff the preset
    /// was written (and the picker list refreshed).
    pub fn save_current_preset(&mut self, name: &str) -> bool {
        self.save_current_preset_to(&presets_file_path(), name)
    }

    /// Path-param core of [`Self::save_current_preset`], over
    /// [`save_named_export_preset`] at `path` (see
    /// [`Self::refresh_presets_from`] for why the cores take the path).
    ///
    /// `name` is trimmed and the trimmed name is both the stored key
    /// (handled inside [`save_named_export_preset`]) and the name
    /// interpolated into the success status. A blank (empty or
    /// whitespace-only) trimmed name returns `false` with
    /// `preset_status` exactly `"Preset name must not be empty"`
    /// (note: distinct from the free function's own blank-name error
    /// string, which this core intercepts before any file access) and
    /// writes nothing. On `Err` from the save (e.g. a malformed
    /// existing presets file, which is never clobbered):
    /// `preset_status` becomes the error truncated via
    /// [`truncate_preset_status`], `preset_names` is left untouched
    /// (and `current_preset_name` unchanged), and the result is
    /// `false`. On `Ok`: [`Self::refresh_presets_from`]
    /// repopulates `preset_names` from the just-written file, then
    /// `current_preset_name` becomes the trimmed `name` and
    /// `preset_status` becomes exactly `"Saved preset {name}"` (set
    /// after the refresh, whose success arm would otherwise clear
    /// it) and the result is `true`. `settings` and
    /// `preset_name_draft` are never modified (clearing the draft
    /// after a save is the caller's/render's choice, not done here).
    pub fn save_current_preset_to(&mut self, path: &Path, name: &str) -> bool {
        let name = name.trim();
        if name.is_empty() {
            self.set_preset_status_error("Preset name must not be empty");
            return false;
        }
        match save_named_export_preset(path, name, self) {
            Ok(()) => {
                self.refresh_presets_from(path);
                self.current_preset_name = Some(name.to_string());
                self.set_preset_status_info(format!("Saved preset {name}"));
                true
            }
            Err(err) => {
                self.set_preset_status_error(truncate_preset_status(&err));
                false
            }
        }
    }

    /// Persist `queue` to [`default_queue_snapshot_path`] via
    /// [`save_queue_snapshot`], for callers using the seam default.
    ///
    /// There is deliberately no stored `queue_path` field to consult:
    /// [`ExportDialogState`] is exactly the settings (including the
    /// persisted `burn_in_captions` flag), the dialog-only loudnorm
    /// toggle, range fields, source dimensions and
    /// named-preset fields, and run-state fields documented above, the
    /// caller owns the queue, and the snapshot
    /// location should be the caller's explicit choice. Callers with a
    /// settings-driven path should call
    /// [`save_queue_snapshot(queue, path)`](save_queue_snapshot)
    /// directly instead of this convenience; `self` carries no queue
    /// state and is kept only for symmetry with the other dialog
    /// persistence methods.
    pub fn persist_queue(&self, queue: &ExportQueue) -> Result<(), String> {
        save_queue_snapshot(queue, &default_queue_snapshot_path())
    }

    /// Record the latest progress line (call from the UI thread with
    /// values relayed from the export worker's `on_progress` callback).
    pub fn note_progress(&mut self, progress: ExportProgress) {
        self.progress = Some(progress);
    }

    /// Record a finished export's outcome (call from the UI thread once
    /// the worker's [`run_export_png_frames`] has returned).
    pub fn finish(&mut self, result: Result<String, String>) {
        self.result = Some(result);
    }

    /// Clear `started`/`progress`/`result`, the `burn_in_captions`
    /// dialog toggle (the flag itself persists via settings, T2569),
    /// the `sei_embed` dialog toggle (likewise persisted via
    /// settings, T2879), the caller-supplied `caption_track_label`
    /// (back to `None` = all tracks; the app re-supplies the panel
    /// filter on the next open, T3072)
    /// and the dialog-only `loudnorm` toggle, the dialog-only
    /// range fields (`range_in_sec`/`range_out_sec` back to `None`),
    /// the dialog-only HDR choices (`hdr_color_primaries`/
    /// `hdr_color_transfer`/`hdr_color_space` back to `None`), and
    /// the named-preset draft/status/last-loaded name
    /// (`preset_name_draft` back to
    /// empty, `preset_status` back to `None`,
    /// `current_preset_name` back to `None` -- the preset combo
    /// returns to its `"Select preset"` prompt), back to a pristine
    /// dialog. Settings are kept as-is (including
    /// `settings.burn_in_captions` and `settings.sei_embed`; the
    /// cleared dialog burn-in/SEI
    /// toggles are re-synced into settings by [`Self::ui`]/confirm,
    /// and the loudnorm toggle/range are not settings, so they are
    /// not kept), as are the caller-supplied
    /// `source_dimensions` (external context the caller re-supplies
    /// via [`Self::set_source_dimensions`], not a dialog edit to
    /// undo) and the `preset_names` list (external named-presets-file
    /// state the caller re-populates via [`Self::refresh_presets`],
    /// likewise not a dialog edit to undo -- only the in-progress
    /// draft name, the last operation's status and the last-loaded
    /// preset name are dialog edits).
    pub fn reset(&mut self) {
        self.started = false;
        self.progress = None;
        self.result = None;
        self.burn_in_captions = false;
        self.sei_embed = false;
        self.caption_track_label = None;
        self.loudnorm = false;
        self.range_in_sec = None;
        self.range_out_sec = None;
        self.hdr_color_primaries = None;
        self.hdr_color_transfer = None;
        self.hdr_color_space = None;
        self.preset_name_draft.clear();
        self.clear_preset_status();
        self.current_preset_name = None;
    }

    /// Effective export range `(start_sec, end_sec)` for a timeline of
    /// `total_duration` seconds: the stored dialog-only range fields
    /// (`range_in_sec`/`range_out_sec`) clamped to
    /// `0.0..=total_duration`, with `None` (and `NaN`) bounds falling
    /// back to the timeline start/end respectively. Pure.
    ///
    /// An invalid duration (non-finite or `<= 0.0`) yields `(0.0, 0.0)`.
    /// Stored `+inf` clamps to `total_duration` and `-inf` to `0.0`,
    /// like any other out-of-range bound. An inverted stored range
    /// (`start > end` after clamping) collapses to `(end, end)` --
    /// the end is authoritative -- so the result is always an
    /// ordered, in-bounds pair a future runner can trim by.
    ///
    /// Dialog-state only for now: [`ExportSettings`] has no range
    /// fields to thread this into, and the native extractor
    /// (`export_specs_from_project`) takes no range and maps every
    /// clip, so nothing consumes this yet (runner follow-up; see
    /// [`Self::range_in_sec`]).
    pub fn effective_range(&self, total_duration: f64) -> (f64, f64) {
        if !total_duration.is_finite() || total_duration <= 0.0 {
            return (0.0, 0.0);
        }
        let clamp_bound = |value: Option<f64>, fallback: f64| match value {
            None => fallback,
            Some(value) if value.is_nan() => fallback,
            Some(value) if value.is_infinite() => {
                if value > 0.0 {
                    total_duration
                } else {
                    0.0
                }
            }
            Some(value) => value.clamp(0.0, total_duration),
        };
        let start = clamp_bound(self.range_in_sec, 0.0);
        let end = clamp_bound(self.range_out_sec, total_duration);
        (start.min(end), end)
    }

    /// Enqueue this dialog's settings on the shared queue and return the
    /// allocated job id (label: the output file name). Pure queue state:
    /// nothing runs until a runner claims the job -- pair with
    /// [`Self::confirm_and_start_export`] (which enqueues itself) or
    /// `export_queue::run_next_in_background_with_runner` directly.
    pub fn enqueue_to_queue(&self, queue: &Arc<Mutex<ExportQueue>>) -> ExportJobId {
        let label = self
            .settings
            .output_path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.settings.output_path.to_string_lossy().into_owned());
        queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .enqueue(self.settings.clone(), label)
    }

    /// Confirm an export into the queue and start executing it: the
    /// dialog-confirm -> enqueue -> runner-start wiring.
    ///
    /// Validates the settings first (invalid settings record
    /// `result = Err(..)`, enqueue nothing, and return `None`); next,
    /// when the SEI embed toggle is on, the SEI pre-gates (T2989): a
    /// non-MP4 container records [`SEI_REQUIRES_MP4_ERROR`] and an
    /// fps whose resolved CEA-608 rate is not 29.97/30 (see
    /// [`sei_fps_ok`]) records
    /// [`SEI_REQUIRES_29_97_OR_30_FPS_ERROR`], each enqueueing
    /// nothing and returning `None` before the burn-in probe -- so
    /// an MKV SEI export refuses at confirm instead of failing
    /// after the encode at queue stage `'sei'`. When caption
    /// burn-in is toggled on, probes the configured ffmpeg for
    /// the `subtitles` filter next and likewise aborts (recording
    /// [`BURN_IN_UNAVAILABLE_ERROR`], enqueueing nothing) when the
    /// probe is not affirmative (see [`burn_in_probe_ok`]). Otherwise
    /// enqueues a clone of them, marks the dialog started, and claims
    /// the next queued job on a background thread with a fresh
    /// [`ExportRunner`] -- its loudnorm threaded from
    /// [`Self::loudnorm`] via [`ExportRunner::with_loudnorm`] -- fed by
    /// `frame_provider`. Caption burn-in is probe-gated above and
    /// persisted into `settings.burn_in_captions` before enqueue
    /// (below), so the queued snapshot carries the intent and the
    /// queued export burns captions into the picture at export
    /// (requires the ffmpeg `subtitles` filter; a queued re-export
    /// re-attaches burn-in from the persisted flag) -- see
    /// [`Self::burn_in_captions`]. Likewise the SEI embed toggle is
    /// persisted into `settings.sei_embed` before enqueue (below,
    /// T2879, the same mirror), so the queued snapshot carries the
    /// intent and the native app path attaches the per-frame
    /// schedule from the persisted flag at export/drain (see
    /// [`Self::sei_embed`]; no probe gate -- the container/fps
    /// requirements are pre-gated above, and the remaining
    /// caption/schedule requirements fail named downstream).
    /// Likewise the dialog-only export
    /// range (`range_in_sec`/`range_out_sec`, see
    /// [`Self::effective_range`]) is *not* threaded: [`ExportSettings`]
    /// has no range fields and the runner/extractor take no range
    /// (the extractor maps every clip), so confirm enqueues the full
    /// timeline until that runner wiring lands. Likewise the
    /// dialog-only HDR choices are *not* threaded yet: no runner ctx
    /// keys are set from them here (see [`hdr_ctx_json_fields`] for
    /// the app/export ctx follow-up seam). Returns the runner and
    /// the worker handle: keep the runner `Arc` to cancel
    /// (`export_queue::cancel_export` with the job id from
    /// [`Self::enqueue_to_queue`]-style bookkeeping -- note the handle's
    /// `join` also yields the claimed job id), and poll
    /// [`Self::sync_from_queue`] from the UI thread to mirror progress
    /// and the terminal outcome into this state. `frame_provider` is the
    /// caller's timeline renderer: one raw RGBA frame per index
    /// `0..total_frames`, called in order on the writer thread.
    pub fn confirm_and_start_export<F>(
        &mut self,
        queue: Arc<Mutex<ExportQueue>>,
        frame_provider: F,
        total_frames: u64,
        duration_sec: f64,
        wav: Option<PathBuf>,
    ) -> Option<(Arc<ExportRunner>, JoinHandle<ExportJobId>)>
    where
        F: FnMut(u64) -> Result<Vec<u8>, String> + Send + 'static,
    {
        if let Some(error) = settings_error(&self.settings) {
            self.result = Some(Err(error));
            return None;
        }
        // T2989: SEI pre-gates, before the burn-in probe and any
        // enqueue (the burn-in gate pattern below): embedding needs
        // an MP4/H.264 output at a supported CEA-608 rate, so an
        // MKV (or bad-fps) SEI export refuses named here instead of
        // encoding first and failing at queue stage 'sei'.
        if self.sei_embed && self.settings.format != ExportFormat::Mp4 {
            self.result = Some(Err(SEI_REQUIRES_MP4_ERROR.to_string()));
            return None;
        }
        if self.sei_embed && !sei_fps_ok(self.settings.fps) {
            self.result = Some(Err(SEI_REQUIRES_29_97_OR_30_FPS_ERROR.to_string()));
            return None;
        }
        let program = ffmpeg_program();
        if self.burn_in_captions
            && !burn_in_probe_ok(editor_core::ffmpeg::filter_available(
                Path::new(&program),
                "subtitles",
            ))
        {
            self.result = Some(Err(BURN_IN_UNAVAILABLE_ERROR.to_string()));
            return None;
        }
        // T2569: persist the toggle into settings before enqueue so
        // the queued snapshot carries the burn-in intent (the drain
        // re-export path re-attaches from it).
        self.settings.burn_in_captions = self.burn_in_captions;
        // T2879: persist the SEI toggle the same way, so the queued
        // snapshot/job settings carry the embed intent the native
        // app path gates its schedule on.
        self.settings.sei_embed = self.sei_embed;
        let _job_id = self.enqueue_to_queue(&queue);
        self.started = true;
        self.progress = None;
        self.result = None;

        let runner = Arc::new(
            ExportRunner::new(ExportRunnerConfig {
                ffmpeg_program: program,
                wav_path: wav,
                duration_sec,
                total_frames,
            })
            .with_loudnorm(self.loudnorm),
        );
        match run_next_in_background_with_runner(queue, Arc::clone(&runner), frame_provider) {
            Some(handle) => Some((runner, handle)),
            None => {
                self.result = Some(Err(
                    "failed to start the export worker thread".to_string()
                ));
                None
            }
        }
    }

    /// Mirror one queued job's state back into this dialog: a running
    /// job updates `progress` (percent only), `Done`/`Failed` record the
    /// result, `Cancelled` records [`EXPORT_CANCELLED_ERROR`], and a
    /// queued/unknown job leaves the dialog untouched. Call from the UI
    /// thread while polling the shared queue.
    pub fn sync_from_queue(&mut self, queue: &ExportQueue, id: ExportJobId) {
        let Some(job) = queue.get(id) else {
            return;
        };
        match &job.state {
            JobState::Queued => {}
            JobState::Running { progress01 } => {
                self.progress = Some(ExportProgress {
                    frame: None,
                    fps: None,
                    processed_sec: None,
                    percent_opt: Some(*progress01),
                    raw_line: String::new(),
                });
            }
            JobState::Done { path } => {
                self.finish(Ok(path.to_string_lossy().into_owned()));
            }
            JobState::Failed { error } => {
                self.finish(Err(error.clone()));
            }
            JobState::Cancelled => {
                self.finish(Err(EXPORT_CANCELLED_ERROR.to_string()));
            }
        }
    }

    /// Run the export synchronously, recording progress and result into
    /// `self`. Blocking: call from a worker thread that owns this state,
    /// never from the egui `update()` handler (render the dialog with
    /// [`Self::window`] instead and relay worker progress via
    /// [`Self::note_progress`] / [`Self::finish`]).
    ///
    /// `on_progress` is invoked (from the stderr reader thread, see
    /// [`crate::export::run_export_pipe_frames`]) in addition to the
    /// progress being stored in `self.progress` -- use it to forward to
    /// the UI thread if this state is not the one being rendered.
    pub fn run<F, P>(
        &mut self,
        frame_provider: F,
        total_frames: u64,
        wav: Option<PathBuf>,
        mut on_progress: P,
    ) -> Result<String, String>
    where
        F: FnMut(u64) -> Result<Vec<u8>, String> + Send,
        P: FnMut(ExportProgress) + Send,
    {
        self.started = true;
        self.progress = None;
        self.result = None;
        // Clone the settings so the progress closure can borrow
        // `self.progress` while the runner borrows the settings.
        let settings = self.settings.clone();
        let progress_slot = &mut self.progress;
        let result = run_export_png_frames(
            &settings,
            frame_provider,
            total_frames,
            settings.width,
            settings.height,
            wav,
            |progress: ExportProgress| {
                *progress_slot = Some(progress.clone());
                on_progress(progress);
            },
        );
        self.result = Some(result.clone());
        result
    }

    /// Draw the dialog window. Returns `true` on the frame the user
    /// clicked Export (also setting [`Self::started`] and clearing any
    /// previous progress/result); the caller should then start the
    /// export on a worker thread. `total_frames` is only used to render
    /// the progress fraction/label, pass 0 if unknown.
    pub fn window(&mut self, ctx: &Context, open: &mut bool, total_frames: u64) -> bool {
        let mut export_clicked = false;
        let _response = egui::Window::new("Export")
            .id(egui::Id::new("openeditor.export-dialog"))
            .open(open)
            .default_width(420.0)
            .show(ctx, |ui| {
                export_clicked = self.ui(ui, total_frames);
            });
        export_clicked
    }

    /// Draw the dialog contents into `ui` (for embedding in a caller's
    /// own window/panel). Returns `true` if Export was clicked this
    /// frame; see [`Self::window`]. Pressing Enter while the output
    /// field is focused also requests an export, subject to the same
    /// validation / in-flight gating as the Export button.
    pub fn ui(&mut self, ui: &mut Ui, total_frames: u64) -> bool {
        // Named-presets picker (T1820 wiring of the T1793 file
        // helpers): the first row of the settings header, above the
        // format selector. Distinct from the resolution-preset row
        // further below (which only sets width/height from the
        // engine table): this combo-box applies a whole saved
        // settings snapshot by name, and the draft field + button
        // save the current settings under a new name. It never
        // touches the filesystem on a no-click render (the caller
        // refreshes `preset_names` via `refresh_presets` on open;
        // apply/save only fire on an actual selection/click), so a
        // headless pass leaves the preset state unchanged exactly
        // like every other row below.
        render_presets_section(ui, self);

        // Format selector (T972 follow-up): selectable MP4/MKV labels
        // editing `settings.format` in place (MP4 stays the default via
        // `ExportSettings::default`). Labels rather than a ComboBox: no
        // popup/widget-id state to collide when the panel is rendered
        // more than once in a frame (the `share.rs` role-selector
        // pattern), and a headless/no-click render leaves the chosen
        // format untouched.
        let mut format = self.settings.format;
        let mut burn_in_captions = self.burn_in_captions;
        let mut loudnorm = self.loudnorm;
        let mut sei_embed = self.sei_embed;
        // Read-only caption-track text for the label beside the
        // burn-in/SEI toggles (T3072): re-sanitized on read so a
        // directly assigned label renders exactly like a setter one.
        let caption_track_text =
            caption_track_display_label(self.sanitized_caption_track_label().as_deref());
        ui.horizontal(|ui| {
            ui.label("Format:");
            for candidate in [ExportFormat::Mp4, ExportFormat::Mkv] {
                if ui
                    .selectable_label(format == candidate, candidate.as_str().to_uppercase())
                    .clicked()
                {
                    format = candidate;
                }
            }
            // Caption burn-in toggle next to the format selector,
            // editing a local copy exactly like the format above (see
            // the field doc on `burn_in_captions`): a headless/no-click
            // render leaves the choice untouched.
            ui.checkbox(&mut burn_in_captions, "Burn in captions")
                .on_hover_text("Burns captions into the picture at export (requires ffmpeg subtitles filter, probe-gated)");
            // Loudness-normalize toggle next to burn-in, editing a
            // local copy exactly like the toggles above (see the field
            // doc on `loudnorm`): a headless/no-click render leaves
            // the choice untouched.
            ui.checkbox(&mut loudnorm, "Loudness normalize");
            // CEA-608 SEI embed toggle next to loudnorm, editing a
            // local copy exactly like the toggles above (see the
            // field doc on `sei_embed`): unlike loudnorm this is an
            // `ExportSettings` field (as burn-in now is, T2569), so
            // it persists in settings snapshots/presets and the app
            // attaches the schedule it gates at export start. A
            // headless/no-click render leaves it untouched.
            ui.checkbox(&mut sei_embed, "Embed CEA-608 captions (SEI)")
                .on_hover_text(
                    "Embeds CEA-608 caption SEI into MP4 at export; requires \
                     captions and 29.97/30 fps H.264 MP4",
                );
            // Caption track the burn-in/SEI toggles will use (T3072):
            // read-only, always shown beside the toggles so the chosen
            // track is visible before either is switched on. A
            // headless/no-click render leaves it untouched.
            ui.label(caption_track_text.as_str());
        });
        self.settings.format = format;
        self.burn_in_captions = burn_in_captions;
        self.loudnorm = loudnorm;
        self.sei_embed = sei_embed;
        self.settings.sei_embed = sei_embed;
        self.settings.burn_in_captions = burn_in_captions;
        if self.burn_in_captions {
            ui.label(
                "Burns captions into the picture at export \
                 (ASS sidecar; requires the ffmpeg subtitles filter, probe-gated)",
            );
        }
        if self.loudnorm {
            ui.label(
                "Measured two-pass loudness when audio is present; \
                 ignored without audio",
            );
        }
        if self.sei_embed {
            ui.label(
                "Embeds CEA-608 caption SEI into MP4 at export; requires \
                 captions and 29.97/30 fps H.264 MP4",
            );
        }

        // HDR colour choices (T1992): a row of three combo-boxes next
        // to the format selector above, editing the dialog-only
        // `hdr_color_*` fields (see [`hdr_ctx_json_fields`] for the
        // app/export ctx follow-up that consumes them; they are not
        // settings/snapshot fields). Each combo offers `None` as
        // "Default" plus the editor-core-mirrored allowed values
        // ([`HDR_PRIMARIES_OPTIONS`] etc.). A headless/no-click render
        // leaves every choice untouched (see `render_hdr_combo`).
        ui.horizontal(|ui| {
            render_hdr_combo(
                ui,
                "Primaries",
                &mut self.hdr_color_primaries,
                HDR_PRIMARIES_OPTIONS,
            );
            render_hdr_combo(
                ui,
                "Transfer",
                &mut self.hdr_color_transfer,
                HDR_TRANSFER_OPTIONS,
            );
            render_hdr_combo(
                ui,
                "Colour space",
                &mut self.hdr_color_space,
                HDR_COLOR_SPACE_OPTIONS,
            );
        });
        // Honesty label for the cryptic HDR values above: the choices
        // are dialog state only today (no runner consumes them -- see
        // `hdr_ctx_json_fields`), so say so whenever the user picks a
        // non-Default value instead of implying it was applied.
        if self.hdr_color_primaries.is_some()
            || self.hdr_color_transfer.is_some()
            || self.hdr_color_space.is_some()
        {
            ui.label(
                egui::RichText::new("HDR colour choices are not yet applied to the export")
                    .small()
                    .weak(),
            )
            .on_hover_text(
                "Stored only: no export runner consumes these choices yet \
                 (\"Default\" = no override)",
            );
        }

        // Output path: text field plus the native save dialog. The text
        // field edits a lossy UTF-8 view of the `PathBuf` (egui text
        // fields are `String`s); a path chosen via Browse is stored as
        // a `PathBuf` verbatim and only becomes lossy if the user then
        // edits the text field on a non-UTF-8 path.
        let mut path_text = self.settings.output_path.to_string_lossy().into_owned();
        let default_name = self
            .settings
            .output_path
            .file_name()
            .and_then(|name| name.to_str())
            .map(str::to_owned)
            .unwrap_or_else(|| default_export_file_name_for_format(self.settings.format));
        // Enter in the output field requests an export, mirroring the
        // ai_chat prompt field (`lost_focus` + Enter). It is only
        // captured here and acted on below, once this frame's
        // validation / in-flight state is known -- exactly like a
        // click on the (possibly disabled) Export button.
        let mut output_enter_requested = false;
        ui.horizontal(|ui| {
            ui.label("Output:");
            let response = ui.add(TextEdit::singleline(&mut path_text).desired_width(280.0));
            if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                output_enter_requested = true;
            }
            if response.changed() || output_enter_requested {
                self.settings.output_path = PathBuf::from(&path_text);
            }
            // Full path on hover when the single-line field cannot
            // show it all (it scrolls long paths out of view and egui
            // does not report that truncation, hence the character
            // budget -- see `PATH_DISPLAY_MAX_CHARS`). The field's
            // text itself is never truncated, so editing is unaffected.
            if ellipsize_middle(&path_text, PATH_DISPLAY_MAX_CHARS) != path_text {
                response.on_hover_text(path_text.clone());
            }
            // Blocking dialog, only on click -- see
            // `save_export_dialog_for_format` (extension follows the
            // currently selected format).
            #[cfg(not(target_os = "android"))]
            {
                if ui.button("Browse…").clicked() {
                    if let Some(path) =
                        save_export_dialog_for_format(&default_name, self.settings.format)
                    {
                        self.settings.output_path = path;
                    }
                }
            }
            #[cfg(target_os = "android")]
            {
                let _ = &default_name;
                ui.add_enabled(false, egui::Button::new("Browse…"))
                    .on_hover_text("File picker not available on Android yet");
            }
        });

        // Resolution presets (T1420): selectable labels from the
        // engine's public `EXPORT_RESOLUTION_PRESETS` table (720p,
        // 1080p, 1440p, 4K, Vertical, Square), editing a local
        // width/height copy exactly like the format selector above --
        // a headless/no-click render applies the unchanged dimensions
        // and leaves the state untouched. Clicking a label applies
        // that entry's dimensions via [`apply_resolution_preset`]
        // (dimensions only; fps/bitrates/format are untouched). The
        // row sits directly above the settings grid, whose first rows
        // are the free-form Width/Height `DragValue`s: custom sizes
        // remain possible there and simply match no preset (no label
        // is selected).
        {
            let mut preset_width = self.settings.width;
            let mut preset_height = self.settings.height;
            ui.horizontal(|ui| {
                ui.label("Resolution preset:").on_hover_text(
                    "Sets width and height only; frame rate and bitrates are unchanged",
                );
                for preset in EXPORT_RESOLUTION_PRESETS.iter() {
                    let selected =
                        preset_width == preset.width && preset_height == preset.height;
                    if ui
                        .selectable_label(selected, preset.name)
                        .on_hover_text(format!("{}x{} px", preset.width, preset.height))
                        .clicked()
                    {
                        preset_width = preset.width;
                        preset_height = preset.height;
                    }
                }
            });
            apply_resolution_preset(&mut self.settings, preset_width, preset_height);
        }

        // Source-resolution / smart-render hints (T1712 helpers):
        // read-only labels under the preset row, derived from the
        // caller-supplied `source_dimensions` (empty hides both --
        // `suggest_export_resolution` yields `None` and
        // `smart_render_hint` requires a non-empty source list).
        // Neither hint mutates `settings`: the suggestion is offered,
        // never auto-applied, so a headless/no-click render leaves
        // the current size untouched.
        let suggested = suggest_export_resolution(&self.source_dimensions);
        if let Some(label) =
            resolution_hint_label((self.settings.width, self.settings.height), suggested)
        {
            ui.label(label);
        }
        if let Some(hint) = smart_render_hint(&self.settings, &self.source_dimensions) {
            ui.label(hint);
        }

        Grid::new("export_settings")
            .num_columns(2)
            .spacing([8.0, 4.0])
            .show(ui, |ui| {
                ui.label("Width (px)");
                ui.add(DragValue::new(&mut self.settings.width).speed(1.0));
                self.settings.width =
                    self.settings.width.clamp(MIN_DIMENSION_PX, MAX_DIMENSION_PX);
                ui.end_row();

                ui.label("Height (px)");
                ui.add(DragValue::new(&mut self.settings.height).speed(1.0));
                self.settings.height =
                    self.settings.height.clamp(MIN_DIMENSION_PX, MAX_DIMENSION_PX);
                ui.end_row();

                ui.label("Frame rate (fps)");
                ui.add(DragValue::new(&mut self.settings.fps).speed(0.1));
                self.settings.fps = if self.settings.fps.is_finite() {
                    self.settings.fps.clamp(MIN_FPS, MAX_FPS)
                } else {
                    30.0
                };
                ui.end_row();

                ui.label("Video bitrate (kbps)");
                ui.add(
                    DragValue::new(&mut self.settings.video_bitrate_kbps).speed(100.0),
                );
                self.settings.video_bitrate_kbps =
                    self.settings.video_bitrate_kbps.clamp(1, MAX_VIDEO_BITRATE_KBPS);
                ui.end_row();

                ui.label("Audio bitrate (kbps, 0 = default)");
                ui.add(
                    DragValue::new(&mut self.settings.audio_bitrate_kbps).speed(16.0),
                );
                self.settings.audio_bitrate_kbps =
                    self.settings.audio_bitrate_kbps.clamp(0, MAX_AUDIO_BITRATE_KBPS);
                ui.end_row();
            });

        // Estimated duration/size (T1295, T2447) and the export-range
        // row (MIGRATION 3.10.1, partial): `ExportDialogState` holds no
        // duration/timeline-length field, so derive the duration from
        // the `total_frames` the caller already passes for progress
        // (`total_frames / fps`); with the frame count unknown (0) both
        // are omitted. Integrators that know the timeline duration
        // directly can call `estimate_output_bytes` /
        // `effective_range` instead. The range row below keeps its
        // `known_duration_sec` gate (its drags clamp to that duration);
        // the estimates after it are gated only on
        // `export_estimated_duration_label` returning `Some` -- i.e.
        // `total_frames > 0` with a finite, positive derived duration
        // at the (already clamped, above) settings fps -- so they show
        // whenever the caller supplied a frame count, whether or not
        // a sub-range is selected.
        let known_duration_sec =
            if total_frames > 0 && self.settings.fps.is_finite() && self.settings.fps > 0.0 {
                let duration_sec = total_frames as f64 / self.settings.fps;
                duration_sec.is_finite() && duration_sec > 0.0
            } else {
                false
            };
        if known_duration_sec {
            let duration_sec = total_frames as f64 / self.settings.fps;

            // Export range (partial): dialog-state only -- the stored
            // range is not threaded into the export yet (see the
            // `range_in_sec` field doc), so the weak label below says
            // so honestly. The drags edit locals initialized from
            // `effective_range` and write back only on `changed()`
            // (the inspector `DragValue` pattern), clamped to
            // `0.0..=duration_sec` exactly like the width/height drags
            // above -- a headless/no-click render therefore leaves
            // even a partial range untouched. "Full timeline" is
            // checked iff both fields are `None`: checking it clears
            // both, and unchecking it materializes the effective
            // `(0, duration)` pair so the box stays unchecked.
            let was_full_timeline =
                self.range_in_sec.is_none() && self.range_out_sec.is_none();
            let mut full_timeline = was_full_timeline;
            let (mut range_in_sec, mut range_out_sec) =
                self.effective_range(duration_sec);
            let mut range_in_changed = false;
            let mut range_out_changed = false;
            ui.horizontal(|ui| {
                ui.checkbox(&mut full_timeline, "Full timeline")
                    .on_hover_text("Uncheck to set a From/To sub-range (seconds)");
                if !full_timeline {
                    ui.label("From (s)");
                    range_in_changed = ui
                        .add(DragValue::new(&mut range_in_sec).speed(0.1))
                        .changed();
                    range_in_sec = range_in_sec.clamp(0.0, duration_sec);
                    ui.label("To (s)");
                    range_out_changed = ui
                        .add(DragValue::new(&mut range_out_sec).speed(0.1))
                        .changed();
                    range_out_sec = range_out_sec.clamp(0.0, duration_sec);
                }
            });
            if full_timeline {
                self.range_in_sec = None;
                self.range_out_sec = None;
            } else if was_full_timeline {
                self.range_in_sec = Some(range_in_sec);
                self.range_out_sec = Some(range_out_sec);
            } else {
                if range_in_changed {
                    self.range_in_sec = Some(range_in_sec);
                }
                if range_out_changed {
                    self.range_out_sec = Some(range_out_sec);
                }
            }
            ui.label(
                egui::RichText::new(
                    "Range (applies to native timeline export; \
                     legacy single-clip export ignores it)",
                )
                .small()
                .weak(),
            );
        }

        // Estimates (T2447, T2208 (d)): outside the range block above,
        // so they always show when `total_frames > 0` yields a known
        // duration (see the gate comment above), not only alongside
        // the range row. Both labels reuse the existing computations:
        // `frames / fps` via `export_duration_sec` /
        // `export_duration_label`, and the size via
        // `export_estimated_size_label` (`estimate_output_bytes` at
        // that same duration, humanized).
        if let Some(label) = export_estimated_duration_label(total_frames, self.settings.fps) {
            ui.label(label);
            if let Some(label) =
                export_estimated_size_label(&self.settings, total_frames, self.settings.fps)
            {
                ui.label(label);
            }
        }

        let validation_error = settings_error(&self.settings);
        if let Some(error) = &validation_error {
            ui.colored_label(egui::Color32::LIGHT_RED, error.clone());
        }

        match &self.result {
            Some(Ok(path)) => {
                // Display-only middle truncation for a long path; the
                // full path stays in the Output field above and on
                // hover here. (The `Err` arm below renders the
                // `finish`/`sync_from_queue` error in full, in red.)
                let shown = ellipsize_middle(path, PATH_DISPLAY_MAX_CHARS);
                let response = ui.label(format!("Exported: {shown}"));
                if shown.as_str() != path.as_str() {
                    response.on_hover_text(path.clone());
                }
            }
            Some(Err(error)) => {
                ui.colored_label(
                    egui::Color32::LIGHT_RED,
                    format!("Export failed: {error}"),
                );
            }
            None if self.started => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Exporting…");
                });
                if let Some(progress) = &self.progress {
                    // Frame-count progress takes precedence; the
                    // queued runner instead arrives as a percent
                    // (from ffmpeg `time=`), with no frame count.
                    // Either way the bar gets an adjacent percent
                    // text label ("42%") in every progress branch --
                    // the voiceover mic-meter pattern -- instead of
                    // a bare bar the user can only gauge by eye.
                    let fraction =
                        progress_fraction(progress.frame, total_frames).or(progress.percent_opt);
                    if let Some(fraction) = fraction {
                        let fraction = if fraction.is_finite() {
                            fraction.clamp(0.0, 1.0)
                        } else {
                            0.0
                        };
                        let bar_width = (ui.available_width() - 52.0).max(80.0);
                        ui.horizontal(|ui| {
                            ui.add(ProgressBar::new(fraction).desired_width(bar_width));
                            ui.label(format!("{:.0}%", fraction * 100.0));
                        });
                    }
                    if let Some(frame) = progress.frame {
                        if total_frames > 0 {
                            ui.label(format!("Frame {frame} / {total_frames}"));
                        } else {
                            ui.label(format!("Frame {frame}"));
                        }
                    }
                }
                // Progress is relayed in by the caller; keep the window
                // repainting while an export is in flight.
                ui.ctx().request_repaint_after(Duration::from_millis(16));
            }
            None => {}
        }

        let in_flight = self.started && self.result.is_none();
        let can_export = validation_error.is_none() && !in_flight;
        let mut export_clicked = false;
        ui.horizontal(|ui| {
            if ui
                .add_enabled(can_export, Button::new(export_button_label(self)))
                .clicked()
            {
                export_clicked = true;
            }
        });
        // Enter in the output field (captured above) counts as an
        // Export click only under the same gating as the button:
        // valid settings and no export already in flight.
        if output_enter_requested && can_export {
            export_clicked = true;
        }
        if export_clicked {
            self.started = true;
            self.progress = None;
            self.result = None;
        }
        export_clicked
    }
}

/// One HDR colour-choice combo-box (T1992): `label` ("Primaries" /
/// "Transfer" / "Colour space") over `field`, offering `None` as the
/// `"Default"` entry plus each value in `options`, and showing the
/// stored value (or `"Default"` for `None`) as the selected text.
/// Choosing an entry stores `None` ("Default") or `Some(value)`
/// into `field`; a no-click/headless render leaves `field`
/// untouched -- the click is captured in a local during the popup
/// and only applied afterwards, exactly like the preset combo in
/// [`render_presets_section`]. A stored value outside `options`
/// (only reachable by setting the field directly) is shown verbatim
/// with no entry selected, and is preserved until the user picks.
fn render_hdr_combo(
    ui: &mut Ui,
    label: &str,
    field: &mut Option<String>,
    options: &[&str],
) {
    // Outer `None` = no click this frame; `Some(None)` = "Default"
    // picked; `Some(Some(value))` = a concrete value picked.
    let mut chosen: Option<Option<String>> = None;
    let selected_text = field.as_deref().unwrap_or("Default").to_owned();
    egui::ComboBox::from_label(label)
        .selected_text(selected_text)
        .show_ui(ui, |ui| {
            if ui.selectable_label(field.is_none(), "Default").clicked() {
                chosen = Some(None);
            }
            for option in options {
                if ui
                    .selectable_label(field.as_deref() == Some(*option), *option)
                    .clicked()
                {
                    chosen = Some(Some((*option).to_string()));
                }
            }
        });
    if let Some(choice) = chosen {
        *field = choice;
    }
}

/// Named-presets picker row (T1820): a `"Preset"` combo-box over
/// `state.preset_names`, a name draft field with a `"Save preset"`
/// button, and the status label for `state.preset_status` when set
/// (small and weak for [`PresetStatusKind::Info`], small and red --
/// [`egui::Color32::LIGHT_RED`], as for the settings validation error
/// in [`ExportDialogState::ui`] -- for [`PresetStatusKind::Error`]).
/// Free function in the crate's `render_*_section(ui, state)`
/// convention (cf. `render_color_panel`); [`ExportDialogState::ui`]
/// calls it at the top of the dialog, and other hosts may embed it
/// directly.
///
/// Behavior: choosing a combo entry applies that preset immediately
/// via [`ExportDialogState::apply_named_preset`] (default file,
/// [`presets_file_path`]) -- the combo is a transient action menu,
/// but its selected text is [`preset_combo_label`] over
/// `state.current_preset_name`: the last successfully loaded/saved
/// preset name, or the `"Select preset"` prompt when none has been
/// loaded/saved yet (T2400). That label is last-loaded state, not
/// live-sync: manual settings edits elsewhere do not clear it (see
/// [`ExportDialogState::current_preset_name`]). Clicking
/// `"Save preset"` saves
/// the current settings under `state.preset_name_draft` via
/// [`ExportDialogState::save_current_preset`]; both report through
/// `preset_status`, rendered below the row as a small label whose
/// styling follows `preset_status_kind` (weak for
/// [`PresetStatusKind::Info`], LIGHT_RED for
/// [`PresetStatusKind::Error`]).
/// This function never refreshes the list itself (no per-frame
/// filesystem access): the caller populates `preset_names` with
/// [`ExportDialogState::refresh_presets`] on open (see that method's
/// doc for the app-side snippet), and a no-click/headless render
/// mutates nothing -- the chosen/saved actions are captured in
/// locals during the row and only applied afterwards, exactly like
/// the format/toggle locals in [`ExportDialogState::ui`].
pub fn render_presets_section(ui: &mut Ui, state: &mut ExportDialogState) {
    // Snapshot the names for the combo closure (the list is small;
    // this also keeps the closure's borrow off `state` while the
    // draft field below mutates it).
    let preset_options = state.preset_names.clone();
    let mut chosen_preset: Option<String> = None;
    let mut save_clicked = false;
    ui.horizontal(|ui| {
        egui::ComboBox::from_label("Preset")
            .selected_text(preset_combo_label(state.current_preset_name.as_deref()))
            .show_ui(ui, |ui| {
                for name in &preset_options {
                    if ui.selectable_label(false, name.as_str()).clicked() {
                        chosen_preset = Some(name.clone());
                    }
                }
                if preset_options.is_empty() {
                    ui.label(egui::RichText::new("No saved presets yet").small().weak());
                }
            });
        let draft_response = ui.add(
            TextEdit::singleline(&mut state.preset_name_draft).hint_text("Preset name"),
        );
        draft_response.on_hover_text(
            "Name under which the current settings are saved \
             (overwrites a preset with the same name)",
        );
        if ui
            .button("Save preset")
            .on_hover_text("Save the current settings under the typed name")
            .clicked()
        {
            save_clicked = true;
        }
    });
    if let Some(name) = chosen_preset {
        state.apply_named_preset(&name);
    }
    if save_clicked {
        // Clone the draft first: `save_current_preset` mutably
        // borrows the whole state, so it cannot take a reference to
        // the draft field as its argument in the same call.
        let draft = state.preset_name_draft.clone();
        state.save_current_preset(&draft);
    }
    if let Some(status) = &state.preset_status {
        match state.preset_status_kind {
            PresetStatusKind::Info => {
                ui.label(egui::RichText::new(status.as_str()).small().weak());
            }
            PresetStatusKind::Error => {
                ui.label(
                    egui::RichText::new(status.as_str())
                        .small()
                        .color(egui::Color32::LIGHT_RED),
                );
            }
        }
    }
}

/// Export-queue section (T2045): a heading, the one-line queue stats
/// summary and one row per job, each with a `Cancel` button only
/// where cancellation applies. Free function in the
/// `render_*_section(ui, ...)` convention (cf.
/// [`render_presets_section`]); this module deliberately does not
/// change [`ExportDialogState::ui`]'s signature to carry the queue --
/// the caller owns the queue (in `app.rs`, an
/// `Arc<Mutex<ExportQueue>>`) and embeds this section itself (see
/// the snippet below).
///
/// Rendering: `ui.heading("Export queue")` (the crate's panel-heading
/// style), then the [`crate::export_queue::queue_stats_label`] line
/// for `queue`. Rows follow in queue order from
/// [`crate::export_queue::jobs_snapshot`], composed exactly as
/// `{label} · {state_label}`, with ` · {attempts} attempts` appended
/// only when `attempts > 0`. An empty queue renders the stats line
/// followed by a weak `"Queue empty"` label instead of rows.
///
/// Cancel buttons: summaries carry no state enum (only the
/// [`crate::export_queue::job_state_label`] string), so each row
/// looks the live job up via [`crate::export_queue::job_by_id`]
/// (`job_by_id(queue, id)`) and shows `Cancel` only when its state
/// matches [`JobState::Queued`] or [`JobState::Running`] -- the
/// `state_label` string is never parsed. Terminal jobs (`Done` /
/// `Failed` / `Cancelled`) get no button. Clicking calls
/// `on_cancel(id)` with that summary's id (captured in a local
/// during the row and invoked right after it, like the preset
/// section's locals); a no-click/headless render never calls it and
/// mutates nothing (`queue` is only read). Applying the cancel is
/// the caller's job: [`ExportQueue::cancel`] for the state flip,
/// plus [`crate::export_queue::cancel_export`] for a running job so
/// its runner flag kills the ffmpeg child.
///
/// App follow-up (not wired in this module): the dialog host that
/// owns the shared queue embeds this at its dialog `ui()` call
/// site, locking the queue only for the render and applying any
/// requested cancel after releasing the lock (a closure that
/// re-locked the same `Mutex` while the lock guard is held would
/// deadlock), e.g.
///
/// ```text
/// // app.rs, dialog host (follow-up integrator), around the
/// // export dialog `ui()` call:
/// let mut cancel_requested: Option<crate::export_queue::ExportJobId> = None;
/// {
///     let queue = export_queue
///         .lock()
///         .unwrap_or_else(|poisoned| poisoned.into_inner());
///     crate::export_dialog::render_queue_section(ui, &queue, &mut |id| {
///         cancel_requested = Some(id);
///     });
/// } // queue lock released before mutating the queue
/// if let Some(id) = cancel_requested {
///     export_queue
///         .lock()
///         .unwrap_or_else(|poisoned| poisoned.into_inner())
///         .cancel(id);
///     // Running jobs additionally: cancel_export(&export_queue, id, &runner)
/// }
/// ```
pub fn render_queue_section(
    ui: &mut Ui,
    queue: &crate::export_queue::ExportQueue,
    on_cancel: &mut dyn FnMut(crate::export_queue::ExportJobId),
) {
    ui.heading("Export queue");
    ui.label(crate::export_queue::queue_stats_label(queue));
    let summaries = crate::export_queue::jobs_snapshot(queue);
    if summaries.is_empty() {
        ui.label(egui::RichText::new("Queue empty").weak());
        return;
    }
    for summary in &summaries {
        let mut text = format!("{} · {}", summary.label, summary.state_label);
        if summary.attempts > 0 {
            text.push_str(&format!(" · {} attempts", summary.attempts));
        }
        // Summaries carry no state enum, so look the live job up and
        // match its variant directly (never parse `state_label`).
        let cancellable = crate::export_queue::job_by_id(queue, summary.id)
            .map(|job| matches!(job.state, JobState::Queued | JobState::Running { .. }))
            .unwrap_or(false);
        let id = summary.id;
        let mut cancel_clicked = false;
        ui.horizontal(|ui| {
            ui.label(text);
            if cancellable
                && ui
                    .button("Cancel")
                    .on_hover_text("Cancel this export job")
                    .clicked()
            {
                cancel_clicked = true;
            }
        });
        if cancel_clicked {
            on_cancel(id);
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    #[test]
    fn frame_count_is_duration_times_fps_ceiled() {
        // Exact multiples stay exact.
        assert_eq!(frame_count_for_duration(3.0, 30.0), 90);
        assert_eq!(frame_count_for_duration(2.5, 24.0), 60);
        assert_eq!(frame_count_for_duration(1.0, 30.0), 30);
        // A partial final frame still counts (its presentation time is
        // inside the duration): 1.01s @ 30fps spans frames 0..=30.
        assert_eq!(frame_count_for_duration(1.01, 30.0), 31);
        assert_eq!(frame_count_for_duration(0.001, 30.0), 1);
        // Fractional rates: 2s @ 29.97 -> ceil(59.94) = 60.
        assert_eq!(frame_count_for_duration(2.0, 29.97), 60);
    }

    #[test]
    fn frame_count_rejects_invalid_inputs_with_zero() {
        for (duration, fps) in [
            (0.0, 30.0),
            (-5.0, 30.0),
            (10.0, 0.0),
            (10.0, -30.0),
            (f64::NAN, 30.0),
            (10.0, f64::NAN),
            (f64::INFINITY, 30.0),
            (10.0, f64::INFINITY),
        ] {
            assert_eq!(
                frame_count_for_duration(duration, fps),
                0,
                "duration={duration} fps={fps}"
            );
        }
    }

    #[test]
    fn progress_fraction_clamps_and_handles_unknowns() {
        assert_eq!(progress_fraction(Some(50), 100), Some(0.5));
        assert_eq!(progress_fraction(Some(0), 100), Some(0.0));
        assert_eq!(progress_fraction(Some(100), 100), Some(1.0));
        // ffmpeg can report a frame past the expected total (rounding);
        // the bar clamps instead of overflowing.
        assert_eq!(progress_fraction(Some(150), 100), Some(1.0));
        assert_eq!(progress_fraction(None, 100), None);
        assert_eq!(progress_fraction(Some(1), 0), None);
        assert_eq!(progress_fraction(None, 0), None);
    }

    #[test]
    fn estimate_video_bitrate_mbps_uses_kbps_field_directly() {
        // The settings carry an explicit kbps field (default 5000), so
        // the estimate is that field / 1000 -- no quality/resolution
        // table is consulted.
        assert_eq!(
            estimate_video_bitrate_mbps(&ExportSettings::default()),
            5.0
        );
        for (kbps, mbps) in [(15_000u32, 15.0f64), (8_000, 8.0), (50_000, 50.0)] {
            let settings = ExportSettings {
                video_bitrate_kbps: kbps,
                ..Default::default()
            };
            assert_eq!(estimate_video_bitrate_mbps(&settings), mbps, "{kbps} kbps");
        }
        let mut settings = ExportSettings {
            video_bitrate_kbps: 1234,
            ..Default::default()
        };
        assert!(
            (estimate_video_bitrate_mbps(&settings) - 1.234).abs() < 1e-12,
            "1234 kbps -> {} Mbps",
            estimate_video_bitrate_mbps(&settings)
        );
        // Resolution/fps/format do not feed the estimate.
        settings.width = 640;
        settings.height = 480;
        settings.fps = 24.0;
        settings.format = ExportFormat::Mkv;
        assert!((estimate_video_bitrate_mbps(&settings) - 1.234).abs() < 1e-12);
        // Zero stays zero (the encoder rejects it; the estimate does
        // not invent a replacement bitrate).
        settings.video_bitrate_kbps = 0;
        assert_eq!(estimate_video_bitrate_mbps(&settings), 0.0);
    }

    #[test]
    fn export_settings_summary_formats_defaults_and_fractional_fps() {
        // Defaults: whole fps trimmed (`30`, not `30.0`), bitrates
        // verbatim in the dialog's `kbps` unit, format uppercased.
        assert_eq!(
            export_settings_summary(&ExportSettings::default()),
            "1920x1080 @ 30fps · 5000kbps video · 192kbps audio · MP4"
        );
        // Fractional fps keeps its shortest form; MKV uppercases too.
        let settings = ExportSettings {
            width: 1280,
            height: 720,
            fps: 29.97,
            video_bitrate_kbps: 8000,
            audio_bitrate_kbps: 128,
            format: ExportFormat::Mkv,
            ..Default::default()
        };
        assert_eq!(
            export_settings_summary(&settings),
            "1280x720 @ 29.97fps · 8000kbps video · 128kbps audio · MKV"
        );
        // Another whole rate trims the same way.
        let settings = ExportSettings {
            fps: 24.0,
            ..Default::default()
        };
        assert_eq!(
            export_settings_summary(&settings),
            "1920x1080 @ 24fps · 5000kbps video · 192kbps audio · MP4"
        );
    }

    #[test]
    fn export_settings_summary_formats_zero_dims_and_bitrates_verbatim() {
        // No validation/clamping: encoder-invalid zero dimensions (and
        // zero bitrates, including the audio-0 ffmpeg-default marker)
        // still format exactly as stored.
        let settings = ExportSettings {
            width: 0,
            height: 0,
            video_bitrate_kbps: 0,
            audio_bitrate_kbps: 0,
            ..Default::default()
        };
        assert_eq!(
            export_settings_summary(&settings),
            "0x0 @ 30fps · 0kbps video · 0kbps audio · MP4"
        );
    }

    #[test]
    fn estimate_output_bytes_hand_values() {
        // Defaults: 5000 kbps video + 192 kbps audio = 5_192_000 bps.
        let settings = ExportSettings::default();
        // 5_192_000 bps * 10 s / 8 = 6_490_000 B.
        assert_eq!(estimate_output_bytes(&settings, 10.0), 6_490_000);
        // 5_192_000 bps * 1 s / 8 = 649_000 B.
        assert_eq!(estimate_output_bytes(&settings, 1.0), 649_000);

        // Audio field 0 (ffmpeg AAC default) estimates at 192 kbps:
        // (8_000_000 + 192_000) bps * 2 s / 8 = 2_048_000 B.
        let settings = ExportSettings {
            video_bitrate_kbps: 8_000,
            audio_bitrate_kbps: 0,
            ..Default::default()
        };
        assert_eq!(estimate_output_bytes(&settings, 2.0), 2_048_000);
        assert_eq!(
            ESTIMATED_DEFAULT_AUDIO_BITRATE_KBPS,
            ExportSettings::default().audio_bitrate_kbps
        );

        // An explicit audio field is used verbatim:
        // (1_000_000 + 128_000) bps * 8 s / 8 = 1_128_000 B.
        let settings = ExportSettings {
            video_bitrate_kbps: 1000,
            audio_bitrate_kbps: 128,
            ..Default::default()
        };
        assert_eq!(estimate_output_bytes(&settings, 8.0), 1_128_000);

        // The result is rounded to the nearest byte:
        // (1_000 + 1_000) bps * 0.003 s / 8 = 0.75 B -> 1 B.
        let settings = ExportSettings {
            video_bitrate_kbps: 1,
            audio_bitrate_kbps: 1,
            ..Default::default()
        };
        assert_eq!(estimate_output_bytes(&settings, 0.003), 1);
    }

    #[test]
    fn estimate_output_bytes_rejects_invalid_durations_with_zero() {
        let settings = ExportSettings::default();
        for duration in [0.0, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                estimate_output_bytes(&settings, duration),
                0,
                "duration={duration}"
            );
        }
    }

    #[test]
    fn export_duration_sec_is_frames_over_fps() {
        // Zero frames at a valid rate is exactly zero seconds.
        assert_eq!(export_duration_sec(0, 25.0), 0.0);
        // 25 fps for 90 s is 2250 frames, and back: 2250 / 25 = 90 s.
        assert_eq!(export_duration_sec(25 * 90, 25.0), 90.0);
        assert_eq!(export_duration_sec(90, 30.0), 3.0);
    }

    #[test]
    fn export_duration_label_formats_via_timecode() {
        assert_eq!(export_duration_label(0, 25.0), "00:00.0");
        // 2250 frames @ 25 fps = 90 s -> 01:30.0.
        assert_eq!(export_duration_label(25 * 90, 25.0), "01:30.0");
    }

    #[test]
    fn export_duration_rejects_bad_fps_with_zero() {
        for fps in [0.0, -25.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(export_duration_sec(2250, fps), 0.0, "fps={fps}");
            assert_eq!(export_duration_label(2250, fps), "00:00.0", "fps={fps}");
        }
    }

    #[test]
    fn export_estimated_duration_label_shows_when_frames_known() {
        // T2447 (T2208 (d)): `frames / fps` formatted via the existing
        // `export_duration_label`, with the rate trimmed the
        // `export_settings_summary` way (whole rates bare).
        assert_eq!(
            export_estimated_duration_label(25 * 90, 25.0).as_deref(),
            Some("Est. duration 01:30.0 at 25 fps")
        );
        assert_eq!(
            export_estimated_duration_label(90, 30.0).as_deref(),
            Some("Est. duration 00:03.0 at 30 fps")
        );
        // Fractional rates keep their shortest form, as in the summary.
        assert_eq!(
            export_estimated_duration_label(300, 29.97).as_deref(),
            Some("Est. duration 00:10.0 at 29.97 fps")
        );
        // Unknown duration: no frames, or a rate `export_duration_sec`
        // rejects -- the dialog omits the estimate row entirely.
        assert_eq!(export_estimated_duration_label(0, 25.0), None);
        for fps in [0.0, -25.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(export_estimated_duration_label(2250, fps), None, "fps={fps}");
        }
    }

    #[test]
    fn export_estimated_size_label_shows_when_frames_known() {
        // T2453: the composed size label factored out of the render
        // site, mirroring `export_estimated_duration_label` above.
        // Default settings (5000 kbps video + 192 kbps audio):
        // 300 frames @ 30 fps = 10 s -> 6_490_000 B -> "6.2 MB"
        // (the byte count is pinned in
        // `estimate_output_bytes_hand_values`).
        let settings = ExportSettings::default();
        assert_eq!(
            export_estimated_size_label(&settings, 300, 30.0).as_deref(),
            Some("Estimated size: ~6.2 MB")
        );
        // 30 frames @ 30 fps = 1 s -> 649_000 B -> "633.8 KB".
        assert_eq!(
            export_estimated_size_label(&settings, 30, 30.0).as_deref(),
            Some("Estimated size: ~633.8 KB")
        );
        // Audio field 0 estimates at the same 192 kbps stand-in.
        let settings = ExportSettings {
            audio_bitrate_kbps: 0,
            ..Default::default()
        };
        assert_eq!(
            export_estimated_size_label(&settings, 300, 30.0).as_deref(),
            Some("Estimated size: ~6.2 MB")
        );
        // Unknown duration: no frames, or a rate
        // `export_duration_sec` rejects -- same gate as the duration
        // label, so the dialog omits both estimate rows together.
        assert_eq!(export_estimated_size_label(&settings, 0, 25.0), None);
        for fps in [0.0, -25.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(export_estimated_size_label(&settings, 2250, fps), None, "fps={fps}");
        }
    }

    #[test]
    fn format_bytes_human_scales_binary_units_and_trims_point_zero() {
        // Below 1 KiB: exact bytes, no unit scaling.
        assert_eq!(format_bytes_human(0), "0 B");
        assert_eq!(format_bytes_human(1), "1 B");
        assert_eq!(format_bytes_human(512), "512 B");
        assert_eq!(format_bytes_human(1023), "1023 B");
        // One decimal, with a trailing ".0" trimmed.
        assert_eq!(format_bytes_human(1024), "1 KB");
        assert_eq!(format_bytes_human(1536), "1.5 KB");
        assert_eq!(format_bytes_human(12 * 1024), "12 KB");
        assert_eq!(format_bytes_human(1024 * 1024), "1 MB");
        assert_eq!(format_bytes_human(345 * 1024 * 1024), "345 MB");
        assert_eq!(format_bytes_human(1024 * 1024 * 1024), "1 GB");
        // 1_288_490_189 B = 1.2000... GiB, displayed to one decimal.
        assert_eq!(format_bytes_human(1_288_490_189), "1.2 GB");
        assert_eq!(format_bytes_human(1536 * 1024 * 1024), "1.5 GB");
        assert_eq!(format_bytes_human(1024u64.pow(4)), "1 TB");
        // Rounding up to 1024.0 of a unit promotes to the next unit:
        // 1024*1024 - 1 B is 1023.999... KB, displayed as 1 MB.
        assert_eq!(format_bytes_human(1024 * 1024 - 1), "1 MB");
        assert!(format_bytes_human(u64::MAX).ends_with(" EB"));
    }

    #[test]
    fn ensure_mp4_extension_only_appends_when_missing() {
        assert_eq!(
            ensure_mp4_extension(Path::new("out")),
            PathBuf::from("out.mp4")
        );
        assert_eq!(
            ensure_mp4_extension(Path::new("some/dir/out")),
            PathBuf::from("some/dir/out.mp4")
        );
        assert_eq!(
            ensure_mp4_extension(Path::new("out.mp4")),
            PathBuf::from("out.mp4")
        );
        assert_eq!(
            ensure_mp4_extension(Path::new("out.MP4")),
            PathBuf::from("out.MP4")
        );
        // An existing (non-MP4) extension is kept, not replaced.
        assert_eq!(
            ensure_mp4_extension(Path::new("out.mov")),
            PathBuf::from("out.mov")
        );
    }

    #[test]
    fn ensure_format_extension_follows_format_when_missing() {
        // MP4: same appended extension as `ensure_mp4_extension`.
        assert_eq!(
            ensure_format_extension(Path::new("out"), ExportFormat::Mp4),
            PathBuf::from("out.mp4")
        );
        assert_eq!(
            ensure_format_extension(Path::new("some/dir/out"), ExportFormat::Mp4),
            PathBuf::from("some/dir/out.mp4")
        );
        // MKV: the appended extension follows `format.extension()`.
        assert_eq!(ExportFormat::Mkv.extension(), "mkv");
        assert_eq!(
            ensure_format_extension(Path::new("out"), ExportFormat::Mkv),
            PathBuf::from("out.mkv")
        );
        assert_eq!(
            ensure_format_extension(Path::new("some/dir/out"), ExportFormat::Mkv),
            PathBuf::from("some/dir/out.mkv")
        );
        // An existing extension, of any kind, is kept verbatim for
        // both formats (not replaced by the format's extension).
        assert_eq!(
            ensure_format_extension(Path::new("out.mkv"), ExportFormat::Mkv),
            PathBuf::from("out.mkv")
        );
        assert_eq!(
            ensure_format_extension(Path::new("out.MKV"), ExportFormat::Mkv),
            PathBuf::from("out.MKV")
        );
        assert_eq!(
            ensure_format_extension(Path::new("out.mp4"), ExportFormat::Mkv),
            PathBuf::from("out.mp4")
        );
        assert_eq!(
            ensure_format_extension(Path::new("out.mov"), ExportFormat::Mkv),
            PathBuf::from("out.mov")
        );
        assert_eq!(
            ensure_format_extension(Path::new("out.mkv"), ExportFormat::Mp4),
            PathBuf::from("out.mkv")
        );

        // The save-dialog filter and format defaults follow suit; the
        // MP4 default name is unchanged.
        assert_eq!(EXPORT_EXTENSIONS, ["mp4", "mkv"].as_slice());
        assert_eq!(
            default_export_file_name_for_format(ExportFormat::Mp4),
            DEFAULT_EXPORT_FILE_NAME
        );
        assert_eq!(
            default_export_file_name_for_format(ExportFormat::Mkv),
            "output.mkv"
        );
    }

    #[test]
    fn settings_error_delegates_to_argv_validation() {
        assert_eq!(settings_error(&ExportSettings::default()), None);

        let s = ExportSettings {
            height: 1081,
            ..Default::default()
        };
        let err = settings_error(&s).expect("odd height must be reported");
        assert!(err.contains("even"), "{err}");

        let s = ExportSettings {
            video_bitrate_kbps: 0,
            ..Default::default()
        };
        let err = settings_error(&s).expect("zero bitrate must be reported");
        assert!(err.contains("video_bitrate_kbps"), "{err}");

        let s = ExportSettings {
            output_path: PathBuf::new(),
            ..Default::default()
        };
        let err = settings_error(&s).expect("empty output must be reported");
        assert!(err.contains("output_path"), "{err}");
    }

    #[test]
    fn validate_output_path_empty_path_is_exact_error() {
        let s = ExportSettings {
            output_path: PathBuf::new(),
            ..Default::default()
        };
        assert_eq!(
            validate_output_path(&s),
            Err("output path must not be empty".to_string())
        );
        assert!(!output_path_matches_format(&s));
    }

    #[test]
    fn validate_output_path_matching_extension_ok_case_insensitive() {
        for (path, format) in [
            ("out.mp4", ExportFormat::Mp4),
            ("out.MP4", ExportFormat::Mp4),
            ("out.Mp4", ExportFormat::Mp4),
            ("renders/final.mkv", ExportFormat::Mkv),
            ("renders/final.MKV", ExportFormat::Mkv),
        ] {
            let s = ExportSettings {
                output_path: PathBuf::from(path),
                format,
                ..Default::default()
            };
            assert_eq!(validate_output_path(&s), Ok(()), "{path}");
            assert!(output_path_matches_format(&s), "{path}");
        }
    }

    #[test]
    fn validate_output_path_mismatched_extension_is_exact_error() {
        let s = ExportSettings {
            output_path: PathBuf::from("out.mkv"),
            format: ExportFormat::Mp4,
            ..Default::default()
        };
        assert_eq!(
            validate_output_path(&s),
            Err(
                "output path \"out.mkv\" does not match expected \".mp4\" extension \
                 for mp4 format (got \".mkv\")"
                    .to_string()
            )
        );
        assert!(!output_path_matches_format(&s));

        let s = ExportSettings {
            output_path: PathBuf::from("out.mp4"),
            format: ExportFormat::Mkv,
            ..Default::default()
        };
        assert_eq!(
            validate_output_path(&s),
            Err(
                "output path \"out.mp4\" does not match expected \".mkv\" extension \
                 for mkv format (got \".mp4\")"
                    .to_string()
            )
        );
        assert!(!output_path_matches_format(&s));
    }

    #[test]
    fn validate_output_path_no_extension_is_ok() {
        for format in [ExportFormat::Mp4, ExportFormat::Mkv] {
            let s = ExportSettings {
                output_path: PathBuf::from("renders/final"),
                format,
                ..Default::default()
            };
            assert_eq!(validate_output_path(&s), Ok(()), "{format:?}");
            assert!(output_path_matches_format(&s), "{format:?}");
        }
    }

    #[test]
    fn apply_resolution_preset_sets_only_width_and_height() {
        // The dialog renders the engine's public table verbatim, so
        // the headline presets the fallback table in the parity task
        // named are all present with the expected dimensions.
        for (name, width, height) in [
            ("720p", 1280, 720),
            ("1080p", 1920, 1080),
            ("4K", 3840, 2160),
        ] {
            assert!(
                EXPORT_RESOLUTION_PRESETS
                    .iter()
                    .any(|preset| preset.name == name
                        && preset.width == width
                        && preset.height == height),
                "engine preset {name} {width}x{height} must be offered by the dialog row"
            );
        }

        // Every engine preset applies to (width, height) only: all
        // non-dimension fields -- including non-default ones -- are
        // untouched, and the result passes encoder validation.
        for preset in EXPORT_RESOLUTION_PRESETS.iter() {
            let mut settings = ExportSettings {
                output_path: PathBuf::from("preset.mkv"),
                fps: 24.0,
                video_bitrate_kbps: 1234,
                audio_bitrate_kbps: 128,
                format: ExportFormat::Mkv,
                ..ExportSettings::default()
            };
            apply_resolution_preset(&mut settings, preset.width, preset.height);
            assert_eq!(
                (settings.width, settings.height),
                (preset.width, preset.height),
                "{}",
                preset.name
            );
            assert_eq!(settings.output_path, PathBuf::from("preset.mkv"));
            assert_eq!(settings.fps, 24.0, "{}", preset.name);
            assert_eq!(settings.video_bitrate_kbps, 1234, "{}", preset.name);
            assert_eq!(settings.audio_bitrate_kbps, 128, "{}", preset.name);
            assert_eq!(settings.format, ExportFormat::Mkv, "{}", preset.name);
            assert_eq!(settings_error(&settings), None, "{}", preset.name);
        }

        // A custom (non-preset) size applies the same way: free-form
        // dimensions are not snapped to the nearest preset.
        let mut settings = ExportSettings::default();
        apply_resolution_preset(&mut settings, 640, 360);
        assert_eq!((settings.width, settings.height), (640, 360));
        assert_eq!(settings_error(&settings), None);
    }

    #[test]
    fn dialog_ui_headless_render_with_resolution_preset_leaves_state_unchanged() {
        // A preset size selected (720p) plus all toggles on
        // (burn-in and SEI persisted via settings, loudnorm
        // dialog-only): a
        // no-click headless pass renders the preset row (with
        // 720p selected) and the burn-in/loudnorm/SEI checkboxes without
        // clicking Export or changing any state.
        let ctx = Context::default();
        let mut state = ExportDialogState::default();
        apply_resolution_preset(&mut state.settings, 1280, 720);
        state.burn_in_captions = true;
        state.settings.burn_in_captions = true;
        state.sei_embed = true;
        state.settings.sei_embed = true;
        state.loudnorm = true;
        let before = state.clone();
        let mut clicked = false;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                clicked = state.ui(ui, 90);
            });
        });
        assert!(!clicked, "no click in a headless pass");
        assert_eq!(state, before);
        assert_eq!((state.settings.width, state.settings.height), (1280, 720));

        // A custom size (no preset selected) likewise renders
        // unchanged: the preset row neither snaps it to a preset nor
        // forces a preset on it.
        apply_resolution_preset(&mut state.settings, 640, 360);
        let before = state.clone();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                clicked = state.ui(ui, 90);
            });
        });
        assert!(!clicked, "no click in a headless pass");
        assert_eq!(state, before);
        assert_eq!((state.settings.width, state.settings.height), (640, 360));
    }

    #[test]
    fn caption_track_label_setter_sanitizes_round_trips_and_stays_out_of_snapshots() {
        // T3072: the label mirrors the captions panel's track-filter
        // sanitize rule (trim, cap at 64 chars, empty -> `None` = all
        // tracks) without importing captions-panel state.
        assert_eq!(CAPTION_TRACK_LABEL_MAX_CHARS, 64);
        let mut state = ExportDialogState::default();
        assert_eq!(state.caption_track_label, None);
        assert_eq!(state.sanitized_caption_track_label(), None);
        assert_eq!(
            caption_track_display_label(state.sanitized_caption_track_label().as_deref()),
            "Caption track: All tracks"
        );
        assert_eq!(
            caption_track_display_label(None),
            "Caption track: All tracks"
        );
        assert_eq!(
            caption_track_display_label(Some("")),
            "Caption track: All tracks"
        );
        assert_eq!(
            caption_track_display_label(Some("   ")),
            "Caption track: All tracks"
        );

        // Trim + store + return.
        assert_eq!(
            state.set_caption_track_label(Some("  es  ")),
            Some("es".to_string())
        );
        assert_eq!(state.caption_track_label, Some("es".to_string()));
        assert_eq!(
            state.sanitized_caption_track_label(),
            Some("es".to_string())
        );
        assert_eq!(
            caption_track_display_label(state.sanitized_caption_track_label().as_deref()),
            "Caption track: es (panel filter)"
        );
        assert_eq!(
            caption_track_display_label(Some("  es ")),
            "Caption track: es (panel filter)"
        );

        // Interior characters preserved verbatim (trim is ends-only).
        assert_eq!(
            state.set_caption_track_label(Some(" pt-BR x ")),
            Some("pt-BR x".to_string())
        );

        // Empty/whitespace/`None` all collapse to all-tracks.
        for input in [None, Some(""), Some("   "), Some("\t \n")] {
            assert_eq!(state.set_caption_track_label(input), None, "{input:?}");
            assert_eq!(state.caption_track_label, None);
            assert_eq!(state.sanitized_caption_track_label(), None);
        }

        // Cap is by char, not byte: an overlong multi-byte id keeps
        // exactly CAPTION_TRACK_LABEL_MAX_CHARS chars.
        let long = format!("  {}  ", "é".repeat(CAPTION_TRACK_LABEL_MAX_CHARS + 10));
        assert_eq!(
            state.set_caption_track_label(Some(&long)),
            Some("é".repeat(CAPTION_TRACK_LABEL_MAX_CHARS))
        );
        assert_eq!(
            state
                .caption_track_label
                .as_ref()
                .expect("capped id stored")
                .chars()
                .count(),
            CAPTION_TRACK_LABEL_MAX_CHARS
        );

        // Direct assignment re-sanitizes on read.
        state.caption_track_label = Some("  fr ".to_string());
        assert_eq!(
            state.sanitized_caption_track_label(),
            Some("fr".to_string())
        );
        state.caption_track_label = Some(String::new());
        assert_eq!(state.sanitized_caption_track_label(), None);

        // Dialog-state only: never in the settings snapshot, and a
        // restore leaves it untouched.
        state.set_caption_track_label(Some("es"));
        let snapshot = state.snapshot_settings_json();
        let object = snapshot.as_object().expect("snapshot is an object");
        assert!(!object.contains_key("caption_track_label"));
        let mut restored = ExportDialogState::default();
        restored
            .restore_settings_json(&snapshot)
            .expect("snapshot must restore");
        assert_eq!(
            restored.caption_track_label, None,
            "snapshot carries no caption track to restore"
        );
        restored.set_caption_track_label(Some("es"));
        restored
            .restore_settings_json(&snapshot)
            .expect("snapshot must restore");
        assert_eq!(
            restored.caption_track_label,
            Some("es".to_string()),
            "restore must not touch caption_track_label"
        );

        // `reset` clears it back to all-tracks.
        restored.reset();
        assert_eq!(restored.caption_track_label, None);
    }

    #[test]
    fn dialog_ui_caption_track_label_render_smoke_both_modes() {
        // T3072 house-pattern smoke: pin the exact read-only text
        // rendered beside the burn-in/SEI toggles, then prove a
        // no-click headless pass in both modes (all tracks / panel
        // filter) leaves the whole dialog state unchanged.
        assert_eq!(
            caption_track_display_label(None),
            "Caption track: All tracks"
        );
        assert_eq!(
            caption_track_display_label(Some("es")),
            "Caption track: es (panel filter)"
        );
        let ctx = Context::default();
        for label in [None, Some("es")] {
            let mut state = ExportDialogState::default();
            state.burn_in_captions = true;
            state.settings.burn_in_captions = true;
            state.sei_embed = true;
            state.settings.sei_embed = true;
            state.set_caption_track_label(label);
            let before = state.clone();
            let mut clicked = false;
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    clicked = state.ui(ui, 90);
                });
            });
            assert!(!clicked, "no click in a headless pass");
            assert_eq!(state, before, "render must not mutate state for {label:?}");
        }
    }

    #[test]
    fn settings_json_roundtrips_full_settings() {
        let mut settings = ExportSettings::new("final.mp4");
        settings.width = 1280;
        settings.height = 720;
        settings.fps = 29.97;
        settings.video_bitrate_kbps = 8000;
        // 0 is a real value (AAC default), not a missing field.
        settings.audio_bitrate_kbps = 0;
        settings.sei_embed = true;

        let value = settings_to_json_value(&settings);
        assert_eq!(
            value,
            serde_json::json!({
                "output_path": "final.mp4",
                "width": 1280,
                "height": 720,
                "fps": 29.97,
                "video_bitrate_kbps": 8000,
                "audio_bitrate_kbps": 0,
                "format": "mp4",
                "sei_embed": true,
                "burn_in_captions": false,
            })
        );
        assert_eq!(
            settings_from_json_value(&value).expect("full snapshot must parse"),
            settings
        );
        assert_eq!(
            settings_from_json_value(&settings_to_json_value(&ExportSettings::default()))
                .expect("default snapshot must parse"),
            ExportSettings::default()
        );
    }

    #[test]
    fn settings_json_roundtrips_mkv_settings() {
        let mut settings = ExportSettings::new("final.mkv");
        settings.format = ExportFormat::Mkv;
        settings.width = 1280;
        settings.height = 720;
        settings.fps = 29.97;
        settings.video_bitrate_kbps = 8000;
        settings.audio_bitrate_kbps = 0;

        let value = settings_to_json_value(&settings);
        assert_eq!(value["format"], serde_json::json!("mkv"));
        assert_eq!(value["output_path"], serde_json::json!("final.mkv"));
        assert_eq!(
            settings_from_json_value(&value).expect("mkv snapshot must parse"),
            settings
        );
        assert_eq!(settings_error(&settings), None);

        // Like MP4, MKV is matched case-insensitively with
        // surrounding whitespace ignored.
        for spelling in ["mkv", "MKV", "Mkv", " mkv "] {
            let parsed = settings_from_json_value(&serde_json::json!({ "format": spelling }))
                .expect("mkv (any case) must parse");
            assert_eq!(parsed.format, ExportFormat::Mkv, "{spelling:?}");
        }
    }

    #[test]
    fn settings_json_roundtrips_sei_embed_true_and_defaults_missing() {
        // `sei_embed` rides the snapshot like every other settings
        // field: `true` round-trips, and a snapshot written before
        // the field existed (missing key) restores as the default
        // `false` rather than failing.
        let mut settings = ExportSettings::new("final.mp4");
        settings.sei_embed = true;
        let value = settings_to_json_value(&settings);
        assert_eq!(value["sei_embed"], serde_json::json!(true));
        assert_eq!(
            settings_from_json_value(&value).expect("sei snapshot must parse"),
            settings
        );
        assert!(
            !settings_from_json_value(&serde_json::json!({}))
                .expect("empty object must parse")
                .sei_embed,
            "missing sei_embed restores as false (the default)"
        );
        assert!(
            !settings_to_json_value(&ExportSettings::default())["sei_embed"]
                .as_bool()
                .expect("default sei_embed is a boolean"),
            "the default snapshot writes sei_embed: false"
        );
    }

    #[test]
    fn settings_from_json_partial_object_uses_defaults() {
        assert_eq!(
            settings_from_json_value(&serde_json::json!({})).expect("empty object must parse"),
            ExportSettings::default()
        );

        let settings = settings_from_json_value(&serde_json::json!({ "width": 1280 }))
            .expect("partial object must parse");
        assert_eq!(
            settings,
            ExportSettings {
                width: 1280,
                ..ExportSettings::default()
            }
        );
        assert_eq!(settings_error(&settings), None);

        // Unknown fields are ignored (forward compatibility).
        let settings = settings_from_json_value(&serde_json::json!({
            "height": 720,
            "future_field": true,
        }))
        .expect("unknown fields must be ignored");
        assert_eq!(settings.height, 720);
    }

    #[test]
    fn settings_from_json_wrong_field_types_name_the_field() {
        for (value, field) in [
            (serde_json::json!({ "output_path": 42 }), "output_path"),
            (serde_json::json!({ "width": "1280" }), "width"),
            (serde_json::json!({ "height": true }), "height"),
            // A fractional number is the wrong type for an integer field.
            (serde_json::json!({ "width": 1279.5 }), "width"),
            (serde_json::json!({ "fps": "30" }), "fps"),
            (
                serde_json::json!({ "video_bitrate_kbps": [8000] }),
                "video_bitrate_kbps",
            ),
            (
                serde_json::json!({ "audio_bitrate_kbps": { "value": 192 } }),
                "audio_bitrate_kbps",
            ),
            (serde_json::json!({ "format": 1 }), "format"),
            (serde_json::json!({ "sei_embed": "true" }), "sei_embed"),
            (serde_json::json!({ "sei_embed": 1 }), "sei_embed"),
            // Present-but-null is a wrong type, not a missing field.
            (serde_json::json!({ "width": null }), "width"),
        ] {
            let err = settings_from_json_value(&value)
                .expect_err("wrong-typed field must fail");
            assert!(err.contains(field), "{field}: {err}");
        }

        // The top level itself must be an object.
        let err = settings_from_json_value(&serde_json::json!([1280, 720]))
            .expect_err("non-object settings must fail");
        assert!(err.contains("object"), "{err}");
    }

    #[test]
    fn settings_from_json_unknown_format_is_an_error() {
        let err = settings_from_json_value(&serde_json::json!({ "format": "mov" }))
            .expect_err("unsupported container must fail");
        assert!(err.contains("format"), "{err}");
        assert!(err.contains("mov"), "{err}");

        // Supported containers are matched case-insensitively.
        let settings = settings_from_json_value(&serde_json::json!({ "format": "MP4" }))
            .expect("mp4 (any case) must parse");
        assert_eq!(settings.format, ExportFormat::Mp4);
    }

    #[test]
    fn settings_json_clamps_and_sanitizes_out_of_range_values() {
        // Odd dimensions: `build_ffmpeg_args` rejects odd sizes for
        // yuv420p instead of fixing them, so persistence floors an odd
        // in-range size to the previous even value (1919 -> 1918); the
        // restored settings then pass encoder validation. Out-of-range
        // values clamp to the dialog ranges first.
        let settings = settings_from_json_value(&serde_json::json!({
            "width": 1919,
            "height": 1081,
            "fps": 300.0,
            "video_bitrate_kbps": 0,
            "audio_bitrate_kbps": 9999,
        }))
        .expect("out-of-range values must sanitize, not fail");
        assert_eq!(settings.width, 1918);
        assert_eq!(settings.height, 1080);
        assert_eq!(settings.fps, MAX_FPS);
        assert_eq!(settings.video_bitrate_kbps, 1);
        assert_eq!(settings.audio_bitrate_kbps, MAX_AUDIO_BITRATE_KBPS);
        assert_eq!(settings_error(&settings), None);

        // The emit side sanitizes identically.
        let odd = ExportSettings {
            width: 1919,
            height: 1081,
            ..Default::default()
        };
        let value = settings_to_json_value(&odd);
        assert_eq!(value["width"], serde_json::json!(1918));
        assert_eq!(value["height"], serde_json::json!(1080));

        // Below-range dimensions/bitrates clamp up to the minima (16 is
        // already even); a finite fps below the floor clamps to MIN_FPS.
        let settings = settings_from_json_value(&serde_json::json!({
            "width": 17,
            "height": -3,
            "fps": 0.0,
            "video_bitrate_kbps": -5,
            "audio_bitrate_kbps": -5,
        }))
        .expect("below-range values must sanitize, not fail");
        assert_eq!(settings.width, 16);
        assert_eq!(settings.height, MIN_DIMENSION_PX);
        assert_eq!(settings.fps, MIN_FPS);
        assert_eq!(settings.video_bitrate_kbps, 1);
        assert_eq!(settings.audio_bitrate_kbps, 0);

        // A non-finite fps (only reachable via a hand-built settings
        // value, never via strict JSON text) emits the default fps,
        // mirroring the dialog's DragValue handling.
        let nan_fps = ExportSettings {
            fps: f64::NAN,
            ..Default::default()
        };
        let value = settings_to_json_value(&nan_fps);
        assert_eq!(value["fps"], serde_json::json!(30.0));
        assert_eq!(
            settings_from_json_value(&value).expect("sanitized fps must parse").fps,
            ExportSettings::default().fps
        );
    }

    #[test]
    fn dialog_state_snapshot_and_restore_settings_json_only_settings() {
        let mut state = ExportDialogState {
            settings: ExportSettings {
                width: 1280,
                sei_embed: true,
                ..ExportSettings::new("renders/final.mp4")
            },
            started: true,
            burn_in_captions: true,
            sei_embed: true,
            loudnorm: true,
            range_in_sec: Some(1.5),
            range_out_sec: Some(4.5),
            hdr_color_primaries: Some("bt2020".to_string()),
            hdr_color_transfer: Some("smpte2084".to_string()),
            hdr_color_space: Some("bt2020nc".to_string()),
            source_dimensions: vec![(1920, 1080), (1280, 720)],
            ..Default::default()
        };
        state.finish(Ok("renders/final.mp4".to_string()));

        let snapshot = state.snapshot_settings_json();
        assert_eq!(snapshot, settings_to_json_value(&state.settings));
        // Run state and the dialog-only loudnorm toggle, range
        // fields, HDR choices and source dimensions are not
        // persisted: exactly the nine settings fields (burn-in now
        // persists as a settings flag, T2569).
        let object = snapshot.as_object().expect("snapshot is an object");
        assert_eq!(object.len(), 9);
        for run_field in [
            "started",
            "progress",
            "result",
            "loudnorm",
            "range_in_sec",
            "range_out_sec",
            "hdr_color_primaries",
            "hdr_color_transfer",
            "hdr_color_space",
            "colorPrimaries",
            "colorTransfer",
            "colorSpace",
            "source_dimensions",
            "caption_track_label",
            "current_preset_name",
        ] {
            assert!(!object.contains_key(run_field), "{run_field} leaked");
        }

        // Restoring replaces only the settings (including
        // `settings.burn_in_captions` and `settings.sei_embed`, with
        // the dialog `sei_embed` toggle synced from the restored
        // flag, T2879); run state, the dialog
        // burn-in/loudnorm toggles, the range fields, the HDR choices
        // and the source dimensions are untouched.
        let mut restored = ExportDialogState {
            started: true,
            burn_in_captions: true,
            loudnorm: true,
            range_in_sec: Some(0.5),
            range_out_sec: Some(9.0),
            hdr_color_primaries: Some("bt709".to_string()),
            hdr_color_transfer: Some("linear".to_string()),
            hdr_color_space: Some("smpte170m".to_string()),
            source_dimensions: vec![(640, 360)],
            result: Some(Err("keep me".to_string())),
            ..Default::default()
        };
        restored
            .restore_settings_json(&snapshot)
            .expect("snapshot must restore");
        assert_eq!(restored.settings, state.settings);
        assert!(restored.started, "restore must not clear `started`");
        assert!(
            restored.burn_in_captions,
            "restore must not touch the dialog burn-in toggle"
        );
        assert!(
            restored.sei_embed,
            "restore syncs the dialog SEI toggle from the restored settings flag"
        );
        assert!(
            restored.loudnorm,
            "restore must not touch the dialog-only loudnorm toggle"
        );
        assert_eq!(
            restored.range_in_sec,
            Some(0.5),
            "restore must not touch the dialog-only range start"
        );
        assert_eq!(
            restored.range_out_sec,
            Some(9.0),
            "restore must not touch the dialog-only range end"
        );
        assert_eq!(
            restored.hdr_color_primaries,
            Some("bt709".to_string()),
            "restore must not touch the dialog-only HDR primaries choice"
        );
        assert_eq!(
            restored.hdr_color_transfer,
            Some("linear".to_string()),
            "restore must not touch the dialog-only HDR transfer choice"
        );
        assert_eq!(
            restored.hdr_color_space,
            Some("smpte170m".to_string()),
            "restore must not touch the dialog-only HDR colour-space choice"
        );
        assert_eq!(
            restored.source_dimensions,
            vec![(640, 360)],
            "restore must not touch the caller-supplied source dimensions"
        );
        assert_eq!(restored.result, Some(Err("keep me".to_string())));

        // A failed restore leaves the whole state unchanged.
        let before = restored.clone();
        let err = restored
            .restore_settings_json(&serde_json::json!({ "width": "1280" }))
            .expect_err("bad snapshot must fail");
        assert!(err.contains("width"), "{err}");
        assert_eq!(restored, before);
    }

    #[test]
    fn dialog_state_defaults_and_progress_result_transitions() {
        let mut state = ExportDialogState::default();
        assert_eq!(state.settings.width, 1920);
        assert_eq!(state.settings.format, ExportFormat::Mp4);
        assert!(!state.burn_in_captions);
        assert!(!state.sei_embed);
        assert!(!state.settings.sei_embed);
        assert!(!state.loudnorm);
        assert_eq!(state.range_in_sec, None);
        assert_eq!(state.range_out_sec, None);
        assert!(state.source_dimensions.is_empty());
        assert!(!state.started);
        assert_eq!(state.progress, None);
        assert_eq!(state.result, None);

        state.started = true;
        state.burn_in_captions = true;
        state.sei_embed = true;
        state.settings.sei_embed = true;
        state.loudnorm = true;
        state.range_in_sec = Some(1.0);
        state.range_out_sec = Some(2.0);
        state.note_progress(ExportProgress {
            frame: Some(7),
            fps: Some(30.0),
            processed_sec: None,
            percent_opt: None,
            raw_line: "frame=7".to_string(),
        });
        assert_eq!(state.progress.as_ref().and_then(|p| p.frame), Some(7));

        state.finish(Ok("out.mp4".to_string()));
        assert_eq!(state.result, Some(Ok("out.mp4".to_string())));

        state.reset();
        assert!(!state.started);
        assert_eq!(state.progress, None);
        assert_eq!(state.result, None);
        // Reset clears the dialog burn-in/SEI/loudnorm toggles
        // (burn-in and SEI also persist via settings, T2569/T2879)
        // and the dialog-only
        // range fields...
        assert!(!state.burn_in_captions);
        assert!(!state.sei_embed);
        assert!(
            state.settings.sei_embed,
            "reset keeps the persisted settings SEI flag (the cleared dialog toggle re-syncs on ui/confirm)"
        );
        assert!(!state.loudnorm);
        assert_eq!(state.range_in_sec, None);
        assert_eq!(state.range_out_sec, None);
        // ...but keeps the edited settings.
        assert_eq!(state.settings.width, 1920);
    }

    #[test]
    fn dialog_state_new_keeps_given_settings() {
        let settings = ExportSettings::new("custom.mp4");
        let state = ExportDialogState::new(settings.clone());
        assert_eq!(state.settings, settings);
        assert!(!state.burn_in_captions);
        assert!(!state.sei_embed);
        assert!(!state.loudnorm);
        assert_eq!(state.range_in_sec, None);
        assert_eq!(state.range_out_sec, None);
        assert!(state.source_dimensions.is_empty());
        assert!(!state.started);
        assert_eq!(state.result, None);
    }

    #[test]
    fn dialog_sei_embed_defaults_false_new_syncs_and_snapshot_roundtrips() {
        // T2879: the dialog SEI toggle defaults `false` (web export
        // defaults carry no CEA-608 key; embedding is opt-in there),
        // `new` starts it in sync with the given settings, and a
        // render-mirrored `true` round-trips through the settings
        // snapshot back into both the settings flag and the dialog
        // toggle -- the burn-in (T2569) mirror pattern.
        assert!(!ExportDialogState::default().sei_embed);
        assert!(!ExportSettings::default().sei_embed);

        let mut sei_settings = ExportSettings::new("sei.mp4");
        sei_settings.sei_embed = true;
        let from_settings = ExportDialogState::new(sei_settings);
        assert!(
            from_settings.sei_embed,
            "new() syncs the dialog SEI toggle from settings.sei_embed"
        );

        // A headless render mirrors the dialog toggle into settings
        // (both directions exercised via the matched on/off states),
        // and the snapshot then carries `sei_embed`.
        let ctx = Context::default();
        let mut on = ExportDialogState {
            sei_embed: true,
            ..Default::default()
        };
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let _ = on.ui(ui, 90);
            });
        });
        assert!(on.settings.sei_embed, "ui() mirrors the SEI toggle into settings");
        let snapshot = on.snapshot_settings_json();
        assert_eq!(snapshot["sei_embed"], serde_json::json!(true));

        let mut restored = ExportDialogState::default();
        restored
            .restore_settings_json(&snapshot)
            .expect("sei snapshot must restore");
        assert!(restored.settings.sei_embed);
        assert!(
            restored.sei_embed,
            "restore syncs the dialog SEI toggle from the restored flag"
        );

        // Reset clears only the dialog toggle; the persisted
        // settings flag is kept (re-synced on the next ui()/confirm).
        restored.reset();
        assert!(!restored.sei_embed);
        assert!(restored.settings.sei_embed);
    }

    #[test]
    fn hdr_choices_default_none_and_reset_clears_them() {
        // `Default` and `new` both start at `None` ("Default" in the
        // pickers) for all three dialog-only HDR choices, and the
        // allowed-value tables mirror editor-core's export_args lists
        // (`COLOR_PRIMARIES_ALLOWED` / `COLOR_TRANSFER_ALLOWED` /
        // `COLOR_SPACE_ALLOWED`) verbatim, in order.
        for state in [
            ExportDialogState::default(),
            ExportDialogState::new(ExportSettings::new("x.mp4")),
        ] {
            assert_eq!(state.hdr_color_primaries, None);
            assert_eq!(state.hdr_color_transfer, None);
            assert_eq!(state.hdr_color_space, None);
        }
        assert_eq!(
            HDR_PRIMARIES_OPTIONS,
            ["bt709", "bt2020", "smpte170m"].as_slice()
        );
        assert_eq!(
            HDR_TRANSFER_OPTIONS,
            [
                "bt709",
                "bt2020_10",
                "bt2020_12",
                "arib-std-b67",
                "smpte2084",
                "linear"
            ]
            .as_slice()
        );
        assert_eq!(
            HDR_COLOR_SPACE_OPTIONS,
            ["bt709", "bt2020nc", "bt2020c", "smpte170m"].as_slice()
        );

        let mut state = ExportDialogState::default();
        state.hdr_color_primaries = Some("bt2020".to_string());
        state.hdr_color_transfer = Some("smpte2084".to_string());
        state.hdr_color_space = Some("bt2020nc".to_string());
        state.reset();
        assert_eq!(state.hdr_color_primaries, None, "reset clears primaries");
        assert_eq!(state.hdr_color_transfer, None, "reset clears transfer");
        assert_eq!(state.hdr_color_space, None, "reset clears colour space");
    }

    #[test]
    fn hdr_ctx_json_fields_maps_only_some_choices() {
        // All `None` ("Default"): no ctx pairs at all (the baseline
        // `bt709` tag per key is kept downstream).
        let state = ExportDialogState::default();
        assert_eq!(hdr_ctx_json_fields(&state), Vec::<(String, String)>::new());

        // A single `Some` emits exactly its one pair.
        let state = ExportDialogState {
            hdr_color_transfer: Some("smpte2084".to_string()),
            ..Default::default()
        };
        assert_eq!(
            hdr_ctx_json_fields(&state),
            vec![("colorTransfer".to_string(), "smpte2084".to_string())]
        );

        // All three `Some`: pairs in primaries/transfer/space order
        // under the editor-core ctx key names, values verbatim.
        let state = ExportDialogState {
            hdr_color_primaries: Some("bt2020".to_string()),
            hdr_color_transfer: Some("bt2020_12".to_string()),
            hdr_color_space: Some("bt2020c".to_string()),
            ..Default::default()
        };
        assert_eq!(
            hdr_ctx_json_fields(&state),
            vec![
                ("colorPrimaries".to_string(), "bt2020".to_string()),
                ("colorTransfer".to_string(), "bt2020_12".to_string()),
                ("colorSpace".to_string(), "bt2020c".to_string()),
            ]
        );
    }

    #[test]
    fn set_source_dimensions_drops_zero_dimensions_and_replaces() {
        // Default/`new` start empty; the setter drops any pair with a
        // zero dimension, preserving order (and duplicates, which the
        // engine's frequency-based suggestion relies on), and never
        // touches `settings`.
        let mut state = ExportDialogState::default();
        assert!(state.source_dimensions.is_empty());
        let settings_before = state.settings.clone();
        state.set_source_dimensions(vec![
            (1920, 1080),
            (0, 720),
            (640, 0),
            (0, 0),
            (1280, 720),
            (1920, 1080),
        ]);
        assert_eq!(
            state.source_dimensions,
            vec![(1920, 1080), (1280, 720), (1920, 1080)]
        );
        assert_eq!(state.settings, settings_before);

        // Replacement is wholesale: an all-zero (or empty) input
        // clears the stored pairs rather than appending to them.
        state.set_source_dimensions(vec![(0, 0), (0, 360)]);
        assert!(state.source_dimensions.is_empty());
        state.set_source_dimensions(vec![(640, 360)]);
        assert_eq!(state.source_dimensions, vec![(640, 360)]);
        state.set_source_dimensions(Vec::new());
        assert!(state.source_dimensions.is_empty());
        assert_eq!(state.settings, settings_before);
    }

    #[test]
    fn dialog_ui_headless_render_with_source_dimensions_leaves_settings_unchanged() {
        // Source dims set (via the setter): with the current size
        // mismatching the suggested source resolution the hint label
        // renders under the preset row, and with every source
        // matching, the smart-render hint renders too -- but either
        // way the no-click headless pass neither applies the
        // suggestion nor changes any state.
        let ctx = Context::default();
        let mut state = ExportDialogState::default();
        state.set_source_dimensions(vec![(1920, 1080), (1920, 1080), (1280, 720)]);
        apply_resolution_preset(&mut state.settings, 1280, 720);
        let before = state.clone();
        let mut clicked = false;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                clicked = state.ui(ui, 90);
            });
        });
        assert!(!clicked, "no click in a headless pass");
        assert_eq!(state, before);
        assert_eq!(
            (state.settings.width, state.settings.height),
            (1280, 720),
            "the suggested 1920x1080 must not be auto-applied"
        );

        // Every source matching the current size: both hints render,
        // still without mutating anything.
        state.set_source_dimensions(vec![(1280, 720), (1280, 720)]);
        let before = state.clone();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                clicked = state.ui(ui, 90);
            });
        });
        assert!(!clicked, "no click in a headless pass");
        assert_eq!(state, before);
        assert_eq!(state.source_dimensions, vec![(1280, 720), (1280, 720)]);
    }

    #[test]
    fn export_range_effective_range_clamps_to_duration() {
        let mut state = ExportDialogState::default();
        // Unset bounds fall back to the full timeline.
        assert_eq!(state.effective_range(10.0), (0.0, 10.0));
        state.range_in_sec = Some(2.0);
        assert_eq!(state.effective_range(10.0), (2.0, 10.0));
        state.range_in_sec = None;
        state.range_out_sec = Some(5.0);
        assert_eq!(state.effective_range(10.0), (0.0, 5.0));
        state.range_in_sec = Some(2.0);
        assert_eq!(state.effective_range(10.0), (2.0, 5.0));
        // Out-of-bounds bounds clamp to `0.0..=duration`.
        state.range_in_sec = Some(-3.0);
        state.range_out_sec = Some(99.0);
        assert_eq!(state.effective_range(10.0), (0.0, 10.0));
        // An inverted range collapses to `(end, end)`: the end is
        // authoritative, so the pair is always ordered.
        state.range_in_sec = Some(8.0);
        state.range_out_sec = Some(3.0);
        assert_eq!(state.effective_range(10.0), (3.0, 3.0));
        // `NaN` behaves as unset; infinities clamp like any other
        // out-of-range bound.
        state.range_in_sec = Some(f64::NAN);
        state.range_out_sec = Some(f64::NAN);
        assert_eq!(state.effective_range(10.0), (0.0, 10.0));
        state.range_in_sec = Some(f64::NEG_INFINITY);
        state.range_out_sec = Some(f64::INFINITY);
        assert_eq!(state.effective_range(10.0), (0.0, 10.0));
        // An invalid duration yields the empty range regardless of
        // what is stored.
        state.range_in_sec = Some(2.0);
        state.range_out_sec = Some(5.0);
        for duration in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert_eq!(
                state.effective_range(duration),
                (0.0, 0.0),
                "duration={duration}"
            );
        }
    }

    #[test]
    fn export_range_label_full_timeline_when_both_bounds_unset() {
        let state = ExportDialogState::default();
        assert_eq!(export_range_label(&state, 10.0), "Full timeline");
        // An invalid total cannot turn an unset range into a partial
        // one: the both-`None` check wins first.
        for total in [0.0, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(
                export_range_label(&state, total),
                "Full timeline",
                "total={total}"
            );
        }
    }

    #[test]
    fn export_range_label_formats_partial_range_in_trimmed_seconds() {
        let mut state = ExportDialogState::default();
        // Start only: the unset end falls back to the timeline end,
        // and a trailing ".0" is trimmed per bound.
        state.range_in_sec = Some(2.0);
        assert_eq!(export_range_label(&state, 10.0), "2s - 10s");
        // End only: the unset start falls back to 0.
        state.range_in_sec = None;
        state.range_out_sec = Some(5.0);
        assert_eq!(export_range_label(&state, 10.0), "0s - 5s");
        // Both set, fractional bounds keep their one decimal.
        state.range_in_sec = Some(2.5);
        state.range_out_sec = Some(5.5);
        assert_eq!(export_range_label(&state, 10.0), "2.5s - 5.5s");
        // Bounds are rounded to one decimal (`2.26` -> `2.3`,
        // `5.24` -> `5.2`).
        state.range_in_sec = Some(2.26);
        state.range_out_sec = Some(5.24);
        assert_eq!(export_range_label(&state, 10.0), "2.3s - 5.2s");
        // Out-of-bounds bounds clamp to `0.0..=total` via
        // `effective_range`, exactly as for `(2.0, 10.0)` above.
        state.range_in_sec = Some(-3.0);
        state.range_out_sec = Some(99.0);
        assert_eq!(export_range_label(&state, 10.0), "0s - 10s");
        // An inverted pair collapses to `(end, end)`.
        state.range_in_sec = Some(8.0);
        state.range_out_sec = Some(3.0);
        assert_eq!(export_range_label(&state, 10.0), "3s - 3s");
        // `Some(NaN)` is still a *set* field, so this is not the
        // "Full timeline" case: `effective_range` falls both bounds
        // back to the timeline ends.
        state.range_in_sec = Some(f64::NAN);
        state.range_out_sec = Some(f64::NAN);
        assert_eq!(export_range_label(&state, 10.0), "0s - 10s");
    }

    #[test]
    fn export_range_label_invalid_total_with_partial_range_is_zero_zero() {
        let mut state = ExportDialogState::default();
        state.range_in_sec = Some(2.0);
        state.range_out_sec = Some(5.0);
        // `effective_range` yields `(0.0, 0.0)` for an invalid total,
        // which formats as trimmed zero seconds on both sides.
        for total in [0.0, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(export_range_label(&state, total), "0s - 0s", "total={total}");
        }
    }

    #[test]
    fn export_button_label_is_export_when_idle() {
        assert_eq!(export_button_label(&ExportDialogState::default()), "Export");
        // A reset dialog (started/progress/result cleared) is idle again.
        let mut state = ExportDialogState::default();
        state.started = true;
        state.finish(Ok("out.mp4".to_string()));
        state.reset();
        assert_eq!(export_button_label(&state), "Export");
    }

    #[test]
    fn export_button_label_is_exporting_while_in_flight() {
        let mut state = ExportDialogState::default();
        // Just clicked: `started`, but no progress line relayed yet --
        // the in-flight condition does not wait for `progress`.
        state.started = true;
        assert_eq!(export_button_label(&state), "Exporting\u{2026}");
        // Progress relayed: still in flight, same (exact) label the
        // dialog's status line shows.
        state.note_progress(ExportProgress {
            frame: Some(7),
            fps: Some(30.0),
            processed_sec: None,
            percent_opt: None,
            raw_line: "frame=7".to_string(),
        });
        assert_eq!(export_button_label(&state), "Exporting…");
    }

    #[test]
    fn export_button_label_returns_to_export_once_finished() {
        // Both outcomes finish the export; the relayed progress stays
        // `Some` (`finish` records only the result), so the label must
        // key on the result, not on the stale progress.
        for result in [Ok("out.mp4".to_string()), Err("boom".to_string())] {
            let mut state = ExportDialogState::default();
            state.started = true;
            state.note_progress(ExportProgress {
                frame: Some(7),
                fps: Some(30.0),
                processed_sec: None,
                percent_opt: None,
                raw_line: "frame=7".to_string(),
            });
            state.finish(result);
            assert_eq!(export_button_label(&state), "Export");
        }
    }

    #[test]
    fn export_button_label_ignores_progress_without_a_started_export() {
        // Progress alone is not the in-flight signal (see the helper):
        // without `started`, `ui` shows no "Exporting…" status, so the
        // button keeps its idle label.
        let mut state = ExportDialogState::default();
        state.note_progress(ExportProgress {
            frame: Some(7),
            fps: Some(30.0),
            processed_sec: None,
            percent_opt: None,
            raw_line: "frame=7".to_string(),
        });
        assert_eq!(export_button_label(&state), "Export");
    }

    #[test]
    fn dialog_can_export_when_idle_with_valid_settings() {
        assert!(dialog_can_export(&ExportDialogState::default()));
    }

    #[test]
    fn dialog_can_export_is_false_while_in_flight() {
        let mut state = ExportDialogState::default();
        state.started = true;
        assert!(!dialog_can_export(&state));
    }

    #[test]
    fn dialog_can_export_is_false_with_invalid_settings() {
        let mut state = ExportDialogState::default();
        state.settings.width = 0;
        state.settings.height = 0;
        assert!(!dialog_can_export(&state));
    }

    #[test]
    fn dialog_can_export_when_finished_with_valid_settings() {
        let mut state = ExportDialogState::default();
        state.started = true;
        state.finish(Ok("out.mp4".to_string()));
        assert!(dialog_can_export(&state));
    }

    #[test]
    fn export_range_reset_clears_to_none_and_keeps_settings() {
        let mut state = ExportDialogState::default();
        state.settings.width = 1280;
        state.range_in_sec = Some(1.0);
        state.range_out_sec = Some(2.0);
        state.reset();
        assert_eq!(state.range_in_sec, None);
        assert_eq!(state.range_out_sec, None);
        // Settings are kept: only the dialog-only range is cleared.
        assert_eq!(state.settings.width, 1280);
        assert_eq!(
            state.effective_range(10.0),
            (0.0, 10.0),
            "a cleared range is the full timeline again"
        );
    }

    #[test]
    fn dialog_ui_headless_render_with_partial_export_range_leaves_state_unchanged() {
        // Partial range (start set, end unset) with a known duration
        // (`90` frames at the default 30 fps = 3 s): the range row
        // renders its From/To drags, but a no-click headless pass
        // neither materializes the unset end nor moves the start.
        let ctx = Context::default();
        let mut state = ExportDialogState {
            range_in_sec: Some(1.0),
            ..Default::default()
        };
        let before = state.clone();
        let mut clicked = false;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                clicked = state.ui(ui, 90);
            });
        });
        assert!(!clicked, "no click in a headless pass");
        assert_eq!(state, before);
        assert_eq!(state.range_in_sec, Some(1.0));
        assert_eq!(state.range_out_sec, None);

        // With the duration unknown the row is omitted entirely and
        // the stored range is likewise untouched.
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                clicked = state.ui(ui, 0);
            });
        });
        assert!(!clicked, "no click in a headless pass");
        assert_eq!(state, before);
    }

    #[test]
    fn dialog_ui_headless_render_with_total_frames_for_estimate_leaves_state_unchanged() {
        // T2447 (T2208 (d)): with a caller-supplied frame count the
        // estimate rows (`Est. duration ...` + `Estimated size: ...`,
        // gated on `total_frames > 0` outside the range block) render,
        // but a no-click headless pass mutates nothing -- the same
        // pattern as the partial-range smoke above. `2250` frames at
        // the default 30 fps is 75 s, inside the range row's duration.
        let ctx = Context::default();
        let mut state = ExportDialogState::default();
        let before = state.clone();
        let mut clicked = false;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                clicked = state.ui(ui, 2250);
            });
        });
        assert!(!clicked, "no click in a headless pass");
        assert_eq!(state, before);

        // Frame count unknown (0): the estimate rows are omitted and
        // the state is likewise untouched.
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                clicked = state.ui(ui, 0);
            });
        });
        assert!(!clicked, "no click in a headless pass");
        assert_eq!(state, before);
    }

    #[test]
    fn dialog_reset_keeps_settings_including_mkv_format() {
        // The documented default format stays MP4...
        let mut state = ExportDialogState::default();
        assert_eq!(state.settings.format, ExportFormat::Mp4);
        // ...but once MKV is selected, `reset()` (run state +
        // dialog toggles only, per its contract) does not clobber
        // it back to MP4.
        state.settings.format = ExportFormat::Mkv;
        state.burn_in_captions = true;
        state.sei_embed = true;
        state.settings.sei_embed = true;
        state.loudnorm = true;
        state.started = true;
        state.finish(Ok("out.mkv".to_string()));
        state.reset();
        assert!(!state.started);
        assert_eq!(state.progress, None);
        assert_eq!(state.result, None);
        // Reset clears the dialog burn-in/SEI/loudnorm toggles even
        // though the MKV format selection is kept (loudnorm is
        // dialog-only; burn-in and SEI persist via settings,
        // T2569/T2879, and the
        // dialog toggles are re-synced into settings by ui()/confirm).
        assert!(!state.burn_in_captions);
        assert!(!state.sei_embed);
        assert!(state.settings.sei_embed);
        assert!(!state.loudnorm);
        assert_eq!(state.settings.format, ExportFormat::Mkv);
    }

    #[test]
    fn png_frames_runner_rejects_mismatched_dimensions_before_provider() {
        let calls = Arc::new(AtomicU64::new(0));
        let provider_calls = Arc::clone(&calls);
        let settings = ExportSettings::default(); // 1920x1080
        let err = run_export_png_frames(
            &settings,
            move |_index: u64| -> Result<Vec<u8>, String> {
                provider_calls.fetch_add(1, Ordering::SeqCst);
                Ok(Vec::new())
            },
            90,
            640,
            1080,
            None,
            |_p: ExportProgress| {},
        )
        .expect_err("640x1080 against 1920x1080 settings must fail");
        assert!(err.contains("does not match"), "{err}");
        assert_eq!(calls.load(Ordering::SeqCst), 0, "provider must not be called");
    }

    #[test]
    fn png_frames_runner_rejects_invalid_settings_before_provider() {
        let calls = Arc::new(AtomicU64::new(0));
        let provider_calls = Arc::clone(&calls);
        // Width/height arguments match the (invalid) settings, so the
        // rejection must come from the engine's own validation, still
        // before ffmpeg is spawned or the provider is called.
        let settings = ExportSettings {
            width: 0,
            ..Default::default()
        };
        let err = run_export_png_frames(
            &settings,
            move |_index: u64| -> Result<Vec<u8>, String> {
                provider_calls.fetch_add(1, Ordering::SeqCst);
                Ok(Vec::new())
            },
            90,
            0,
            1080,
            None,
            |_p: ExportProgress| {},
        )
        .expect_err("width 0 settings must fail");
        assert!(err.contains("width"), "{err}");
        assert_eq!(calls.load(Ordering::SeqCst), 0, "provider must not be called");
    }

    #[test]
    fn png_frames_with_effects_runner_rejects_invalid_settings_before_provider() {
        // Mirror of `png_frames_runner_rejects_invalid_settings_before_provider`
        // for the effects variant: a non-neutral effect must not bypass
        // engine validation, and the provider must not be called.
        let calls = Arc::new(AtomicU64::new(0));
        let provider_calls = Arc::clone(&calls);
        let settings = ExportSettings {
            width: 0,
            ..Default::default()
        };
        let effects = [crate::effects::EffectState {
            brightness: 25.0,
            contrast: 20.0,
            saturation: -30.0,
            blur_px: 4.0,
            enabled: true,
        }];
        let err = run_export_png_frames_with_effects(
            &settings,
            move |_index: u64| -> Result<Vec<u8>, String> {
                provider_calls.fetch_add(1, Ordering::SeqCst);
                Ok(Vec::new())
            },
            90,
            0,
            1080,
            None,
            &effects,
            |_p: ExportProgress| {},
        )
        .expect_err("width 0 settings must fail even with effects");
        assert!(err.contains("width"), "{err}");
        assert_eq!(calls.load(Ordering::SeqCst), 0, "provider must not be called");
    }

    #[test]
    fn png_frames_with_effects_runner_rejects_mismatched_dimensions_before_provider() {
        // The wrapper's own dimension check runs before delegating, so
        // a mismatch fails before the provider (and before spawn) even
        // when effects are supplied.
        let calls = Arc::new(AtomicU64::new(0));
        let provider_calls = Arc::clone(&calls);
        let settings = ExportSettings::default(); // 1920x1080
        let effects = [crate::effects::EffectState {
            brightness: 25.0,
            contrast: 0.0,
            saturation: 0.0,
            blur_px: 0.0,
            enabled: true,
        }];
        let err = run_export_png_frames_with_effects(
            &settings,
            move |_index: u64| -> Result<Vec<u8>, String> {
                provider_calls.fetch_add(1, Ordering::SeqCst);
                Ok(Vec::new())
            },
            90,
            640,
            1080,
            None,
            &effects,
            |_p: ExportProgress| {},
        )
        .expect_err("640x1080 against 1920x1080 settings must fail");
        assert!(err.contains("does not match"), "{err}");
        assert_eq!(calls.load(Ordering::SeqCst), 0, "provider must not be called");
    }

    #[test]
    fn dialog_run_records_failure_without_calling_provider_for_zero_frames() {
        // total_frames == 0 is rejected by the pipe runner before spawn,
        // so this exercises `run`'s state bookkeeping with no ffmpeg
        // installed and no real encode.
        let calls = Arc::new(AtomicU64::new(0));
        let provider_calls = Arc::clone(&calls);
        let mut state = ExportDialogState::default();
        let result = state.run(
            move |_index: u64| -> Result<Vec<u8>, String> {
                provider_calls.fetch_add(1, Ordering::SeqCst);
                Ok(Vec::new())
            },
            0,
            None,
            |_p: ExportProgress| {},
        );
        let err = result.expect_err("zero frames must fail");
        assert!(err.contains("total_frames"), "{err}");
        assert!(state.started);
        match &state.result {
            Some(Err(recorded)) => assert!(recorded.contains("total_frames"), "{recorded}"),
            other => panic!("expected recorded Err, got {other:?}"),
        }
        assert_eq!(calls.load(Ordering::SeqCst), 0, "provider must not be called");
    }

    #[test]
    fn enqueue_to_queue_clones_settings_with_filename_label() {
        let state = ExportDialogState {
            settings: ExportSettings {
                output_path: PathBuf::from("renders/final cut.mp4"),
                ..Default::default()
            },
            ..Default::default()
        };
        let queue = Arc::new(Mutex::new(ExportQueue::new()));

        let id = state.enqueue_to_queue(&queue);
        assert_eq!(id, ExportJobId(1));
        let queue = queue.lock().expect("queue lock");
        let job = queue.get(id).expect("enqueued job");
        assert_eq!(job.label, "final cut.mp4");
        assert_eq!(job.settings, state.settings);
        assert_eq!(job.state, JobState::Queued);
    }

    #[test]
    fn sync_from_queue_mirrors_running_done_failed_and_cancelled() {
        let mut state = ExportDialogState {
            started: true,
            ..Default::default()
        };
        let mut queue = ExportQueue::new();
        let running = queue.enqueue(ExportSettings::new("a.mp4"), "a");
        let done = queue.enqueue(ExportSettings::new("b.mp4"), "b");
        let failed = queue.enqueue(ExportSettings::new("c.mp4"), "c");
        let cancelled = queue.enqueue(ExportSettings::new("d.mp4"), "d");
        queue.jobs[0].state = JobState::Running { progress01: 0.5 };
        queue.jobs[1].state = JobState::Done {
            path: PathBuf::from("b.mp4"),
        };
        queue.jobs[2].state = JobState::Failed {
            error: "encode exploded".to_string(),
        };
        queue.jobs[3].state = JobState::Cancelled;

        // Queued leaves the dialog untouched.
        let queued = queue.enqueue(ExportSettings::new("e.mp4"), "e");
        state.sync_from_queue(&queue, queued);
        assert_eq!(state.result, None);
        assert_eq!(state.progress, None);

        state.sync_from_queue(&queue, running);
        assert_eq!(state.result, None);
        assert_eq!(
            state.progress.as_ref().and_then(|p| p.percent_opt),
            Some(0.5)
        );

        state.sync_from_queue(&queue, done);
        assert_eq!(state.result, Some(Ok("b.mp4".to_string())));

        state.reset();
        state.sync_from_queue(&queue, failed);
        assert_eq!(
            state.result,
            Some(Err("encode exploded".to_string()))
        );

        state.reset();
        state.sync_from_queue(&queue, cancelled);
        assert_eq!(
            state.result,
            Some(Err(EXPORT_CANCELLED_ERROR.to_string()))
        );

        // Unknown ids are a no-op.
        state.reset();
        state.sync_from_queue(&queue, ExportJobId(999));
        assert_eq!(state.result, None);
    }

    #[test]
    fn confirm_and_start_export_rejects_invalid_settings_without_enqueue_or_spawn() {
        // Odd width fails dialog validation up front: nothing enqueues,
        // the provider is never called, and no ffmpeg can be spawned.
        let mut state = ExportDialogState {
            settings: ExportSettings {
                width: 1081,
                ..Default::default()
            },
            ..Default::default()
        };
        let queue = Arc::new(Mutex::new(ExportQueue::new()));
        let calls = Arc::new(AtomicU64::new(0));
        let provider_calls = Arc::clone(&calls);

        let started = state.confirm_and_start_export(
            Arc::clone(&queue),
            move |_index: u64| -> Result<Vec<u8>, String> {
                provider_calls.fetch_add(1, Ordering::SeqCst);
                Ok(Vec::new())
            },
            90,
            3.0,
            None,
        );
        assert!(started.is_none());
        assert!(queue.lock().expect("queue lock").is_empty());
        match &state.result {
            Some(Err(recorded)) => assert!(recorded.contains("even"), "{recorded}"),
            other => panic!("expected recorded validation Err, got {other:?}"),
        }
        assert_eq!(calls.load(Ordering::SeqCst), 0, "provider must not be called");
    }

    #[test]
    fn confirm_and_start_export_threads_loudnorm_toggle_into_runner() {
        // The returned runner `Arc` is the seam: `total_frames == 0`
        // makes the worker fail in `ExportRunner::execute` before any
        // ffmpeg spawn or provider call (and with no WAV the loudnorm
        // plan cannot spawn a measure pass either), so both toggle
        // values can be captured synchronously via `runner.loudnorm()`
        // and the worker joined without running an encode.
        for loudnorm in [true, false] {
            let mut state = ExportDialogState {
                loudnorm: loudnorm,
                ..Default::default()
            };
            let queue = Arc::new(Mutex::new(ExportQueue::new()));
            let calls = Arc::new(AtomicU64::new(0));
            let provider_calls = Arc::clone(&calls);

            let started = state.confirm_and_start_export(
                Arc::clone(&queue),
                move |_index: u64| -> Result<Vec<u8>, String> {
                    provider_calls.fetch_add(1, Ordering::SeqCst);
                    Ok(Vec::new())
                },
                0,
                3.0,
                None,
            );
            let (runner, handle) =
                started.expect("valid settings must start the export worker");
            assert_eq!(runner.loudnorm(), loudnorm, "loudnorm={loudnorm}");
            assert!(state.started);
            let _job_id = handle.join().expect("export worker thread must join");
            assert_eq!(
                calls.load(Ordering::SeqCst),
                0,
                "total_frames=0 must fail before the provider is called"
            );
        }
    }

    #[test]
    fn confirm_and_start_export_threads_sei_embed_into_queued_settings() {
        // T2879: confirming mirrors the dialog `sei_embed` toggle
        // into `settings.sei_embed` before enqueue (the burn-in
        // T2569 mirror), so the queued job -- and its persisted
        // snapshot -- carries the embed intent the native app path
        // gates its per-frame schedule on, for both toggle values.
        // `total_frames == 0` fails the worker before any provider
        // call or ffmpeg spawn (the loudnorm confirm-test pattern),
        // so this runs with no encode.
        for sei_embed in [true, false] {
            let mut state = ExportDialogState {
                sei_embed,
                ..Default::default()
            };
            let queue = Arc::new(Mutex::new(ExportQueue::new()));
            let calls = Arc::new(AtomicU64::new(0));
            let provider_calls = Arc::clone(&calls);

            let started = state.confirm_and_start_export(
                Arc::clone(&queue),
                move |_index: u64| -> Result<Vec<u8>, String> {
                    provider_calls.fetch_add(1, Ordering::SeqCst);
                    Ok(Vec::new())
                },
                0,
                3.0,
                None,
            );
            let (_runner, handle) =
                started.expect("valid settings must start the export worker");
            let job_id = handle.join().expect("export worker thread must join");
            assert_eq!(
                state.settings.sei_embed, sei_embed,
                "confirm must mirror the dialog SEI toggle into settings (sei_embed={sei_embed})"
            );
            {
                let queue = queue.lock().expect("queue lock");
                let job = queue.get(job_id).expect("enqueued job");
                assert_eq!(
                    job.settings.sei_embed, sei_embed,
                    "queued job must carry the SEI intent (sei_embed={sei_embed})"
                );
            }
            assert_eq!(
                calls.load(Ordering::SeqCst),
                0,
                "total_frames=0 must fail before the provider is called"
            );
        }
    }

    #[test]
    fn confirm_and_start_export_sei_gate_table_blocks_mkv_and_bad_fps_before_enqueue() {
        // T2989 confirm gate table (the invalid-settings confirm
        // pattern for blocked rows, the loudnorm/SEI `total_frames == 0`
        // pattern for passing rows, which fail the worker before any
        // provider call or ffmpeg spawn): SEI on + MKV refuses named
        // before enqueue; SEI on + MP4 passes the container gate to
        // the fps check (24 fps refuses named, 29.97/30 -- and 59.94,
        // which resolves/halves to 29.97 downstream -- enqueue and
        // start the worker); SEI off is unaffected by either gate,
        // even at MKV + 24 fps. `blocked` is the exact recorded error.
        let rows: [(bool, ExportFormat, f64, Option<&str>); 6] = [
            (true, ExportFormat::Mkv, 30.0, Some(SEI_REQUIRES_MP4_ERROR)),
            (
                true,
                ExportFormat::Mp4,
                24.0,
                Some(SEI_REQUIRES_29_97_OR_30_FPS_ERROR),
            ),
            (true, ExportFormat::Mp4, 30.0, None),
            (true, ExportFormat::Mp4, 29.97, None),
            (true, ExportFormat::Mp4, 59.94, None),
            (false, ExportFormat::Mkv, 24.0, None),
        ];
        for (sei_embed, format, fps, blocked) in rows {
            let mut state = ExportDialogState {
                sei_embed,
                settings: ExportSettings {
                    format,
                    fps,
                    output_path: PathBuf::from(format!("render.{}", format.extension())),
                    ..Default::default()
                },
                ..Default::default()
            };
            let queue = Arc::new(Mutex::new(ExportQueue::new()));
            let calls = Arc::new(AtomicU64::new(0));
            let provider_calls = Arc::clone(&calls);

            let started = state.confirm_and_start_export(
                Arc::clone(&queue),
                move |_index: u64| -> Result<Vec<u8>, String> {
                    provider_calls.fetch_add(1, Ordering::SeqCst);
                    Ok(Vec::new())
                },
                0,
                3.0,
                None,
            );
            match blocked {
                Some(error) => {
                    assert!(
                        started.is_none(),
                        "blocked row sei_embed={sei_embed} format={format:?} fps={fps} must not start"
                    );
                    assert!(
                        queue.lock().expect("queue lock").is_empty(),
                        "blocked row sei_embed={sei_embed} format={format:?} fps={fps} must enqueue nothing"
                    );
                    assert_eq!(
                        state.result,
                        Some(Err(error.to_string())),
                        "blocked row sei_embed={sei_embed} format={format:?} fps={fps} must record the named gate error"
                    );
                    assert!(
                        !state.started,
                        "blocked row sei_embed={sei_embed} format={format:?} fps={fps} must not mark started"
                    );
                }
                None => {
                    let (_runner, handle) = started.expect(
                        "passing row must pass the SEI gates and start the export worker",
                    );
                    let job_id = handle.join().expect("export worker thread must join");
                    assert!(
                        state.started,
                        "passing row sei_embed={sei_embed} format={format:?} fps={fps} must mark started"
                    );
                    let queue = queue.lock().expect("queue lock");
                    let job = queue.get(job_id).expect("enqueued job");
                    assert_eq!(
                        job.settings.sei_embed, sei_embed,
                        "queued job must carry the SEI toggle (sei_embed={sei_embed})"
                    );
                    assert_eq!(
                        job.settings.format, format,
                        "queued job must carry the container (sei_embed={sei_embed} fps={fps})"
                    );
                    assert_eq!(
                        job.settings.fps, fps,
                        "queued job must carry the fps (sei_embed={sei_embed} format={format:?})"
                    );
                }
            }
            assert_eq!(
                calls.load(Ordering::SeqCst),
                0,
                "provider must not be called (sei_embed={sei_embed} format={format:?} fps={fps})"
            );
        }
    }

    #[test]
    fn sei_fps_ok_matches_resolved_cea608_rates() {
        // Resolved-rate semantics (the schedule builder / embed pass
        // precedent): 29.97 and 30 pass, 59.94 passes because the
        // resolver halves it to 29.97, and rates resolving elsewhere
        // gate off with the exact errors confirm records.
        assert!(sei_fps_ok(30.0));
        assert!(sei_fps_ok(29.97));
        assert!(sei_fps_ok(59.94), "59.94 resolves/halves to 29.97");
        assert!(!sei_fps_ok(24.0));
        assert!(!sei_fps_ok(25.0));
        assert_eq!(
            SEI_REQUIRES_MP4_ERROR,
            "CEA-608 SEI embed requires MP4 output (H.264 MP4); MKV is not supported"
        );
        assert_eq!(
            SEI_REQUIRES_29_97_OR_30_FPS_ERROR,
            "CEA-608 SEI embed requires 29.97 or 30 fps"
        );
    }

    #[test]
    fn burn_in_probe_ok_only_affirmative_probe_permits_burn_in() {
        // Only `Ok(true)` (ffmpeg lists the `subtitles` filter) permits
        // the export; an absent filter and any probe error both gate it
        // off with the exact unavailable error confirm records. Kept
        // pure-helper level because a confirm-level probe would depend
        // on the test machine's ffmpeg/env.
        assert!(burn_in_probe_ok(Ok(true)));
        assert!(!burn_in_probe_ok(Ok(false)));
        assert!(!burn_in_probe_ok(Err("ffmpeg not found: ffmpeg".to_string())));
        assert_eq!(
            BURN_IN_UNAVAILABLE_ERROR,
            "subtitle burn-in unavailable (ffmpeg lacks subtitles filter)"
        );
    }

    #[test]
    fn ellipsize_middle_keeps_both_ends_within_budget() {
        // Shorter than (and exactly at) the budget: unchanged.
        assert_eq!(ellipsize_middle("output.mp4", 48), "output.mp4");
        assert_eq!(ellipsize_middle("abcde", 5), "abcde");
        assert_eq!(ellipsize_middle("", 5), "");
        assert_eq!(ellipsize_middle("", 0), "");

        // Longer: head + single-char ellipsis + tail, exactly
        // `max_len` chars, both ends kept (budget 9 -> head 4, tail
        // 5: the tail-biased split preserves the path suffix).
        let shown = ellipsize_middle("abcdefghijklmnopqrstuvwxyz", 10);
        assert_eq!(shown, "abcd…vwxyz");
        assert_eq!(shown.chars().count(), 10);
        assert!(shown.starts_with("abcd"));
        assert!(shown.ends_with("vwxyz"));
        assert_eq!(
            ellipsize_middle("/very/long/path/to/final.mp4", 16),
            "/very/l…inal.mp4"
        );

        // Degenerate budgets.
        assert_eq!(ellipsize_middle("anything", 0), "");
        assert_eq!(ellipsize_middle("anything", 1), "…");
        assert_eq!(ellipsize_middle("abc", 2), "…c");
        assert_eq!(ellipsize_middle("abc", 3), "abc");
        assert_eq!(ellipsize_middle("abcd", 3), "a…d");

        // Measured in chars, not bytes: multi-byte characters are
        // never split and the result stays within the char budget.
        let shown = ellipsize_middle("héllo wörld", 6);
        assert_eq!(shown, "hé…rld");
        assert_eq!(shown.chars().count(), 6);
        for max_len in [1usize, 2, 3, 4, 5, 8] {
            let shown = ellipsize_middle("héllo wörld, café.mp4", max_len);
            assert!(
                shown.chars().count() <= max_len,
                "max_len={max_len} shown={shown:?}"
            );
        }
    }

    #[test]
    fn dialog_ui_headless_smoke_render_leaves_state_unchanged() {
        // Idle dialog: rendering (including a window render) clicks
        // nothing and mutates nothing. Mirrors the share-panel
        // headless smoke pattern (`Context::default` + `ctx.run`).
        let ctx = Context::default();
        let mut state = ExportDialogState::default();
        let before = state.clone();
        let mut clicked = false;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                clicked = state.ui(ui, 90);
            });
        });
        assert!(!clicked, "no click in a headless pass");
        assert_eq!(state, before);

        // Failed state (as `finish`/`sync_from_queue` record it):
        // the error stays recorded for the dialog's red error label
        // and rendering neither clicks Export nor clears it.
        state.finish(Err("encode exploded".to_string()));
        let before = state.clone();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                clicked = state.ui(ui, 90);
            });
        });
        assert!(!clicked);
        assert_eq!(state, before);
        assert_eq!(
            state.result,
            Some(Err("encode exploded".to_string())),
            "the failed error must remain for the dialog to display"
        );

        // The window wrapper likewise renders without a click.
        let mut open = true;
        let before = state.clone();
        let mut window_clicked = false;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            window_clicked = state.window(ctx, &mut open, 90);
        });
        assert!(open, "rendering without a close click keeps the window open");
        assert!(!window_clicked);
        assert_eq!(state, before);
    }

    #[test]
    fn dialog_ui_headless_render_preserves_mkv_format() {
        // Regression guard for the removed `format = Mp4` forcing in
        // `ui()`: rendering with a no-click headless pass must not
        // rewrite a selected MKV format back to MP4.
        let ctx = Context::default();
        let mut state = ExportDialogState {
            settings: ExportSettings {
                format: ExportFormat::Mkv,
                output_path: PathBuf::from("render.mkv"),
                ..Default::default()
            },
            ..Default::default()
        };
        let before = state.clone();
        let mut clicked = false;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                clicked = state.ui(ui, 90);
            });
        });
        assert!(!clicked, "no click in a headless pass");
        assert_eq!(state, before);
        assert_eq!(state.settings.format, ExportFormat::Mkv);
    }

    #[test]
    fn dialog_ui_headless_render_with_burn_in_captions_leaves_state_unchanged() {
        // Burn-in on (checkbox ticked, hint label shown next to the
        // format selector): a no-click headless pass neither clicks
        // Export nor toggles the checkbox.
        let ctx = Context::default();
        let mut state = ExportDialogState {
            burn_in_captions: true,
            settings: ExportSettings {
                burn_in_captions: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let before = state.clone();
        let mut clicked = false;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                clicked = state.ui(ui, 90);
            });
        });
        assert!(!clicked, "no click in a headless pass");
        assert_eq!(state, before);
        assert!(state.burn_in_captions);
    }

    #[test]
    fn dialog_ui_headless_render_with_sei_embed_leaves_state_unchanged() {
        // SEI embed on (checkbox ticked, hint label shown), in sync
        // with the settings flag: a no-click headless pass neither
        // clicks Export nor toggles the checkbox (the burn-in
        // headless precedent above).
        let ctx = Context::default();
        let mut state = ExportDialogState {
            sei_embed: true,
            settings: ExportSettings {
                sei_embed: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let before = state.clone();
        let mut clicked = false;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                clicked = state.ui(ui, 90);
            });
        });
        assert!(!clicked, "no click in a headless pass");
        assert_eq!(state, before);
        assert!(state.sei_embed);
        assert!(state.settings.sei_embed);
    }

    #[test]
    fn dialog_ui_headless_render_with_loudnorm_leaves_state_unchanged() {
        // Loudnorm on (checkbox ticked, hint label shown next to the
        // burn-in checkbox): a no-click headless pass neither clicks
        // Export nor toggles the checkbox.
        let ctx = Context::default();
        let mut state = ExportDialogState {
            loudnorm: true,
            ..Default::default()
        };
        let before = state.clone();
        let mut clicked = false;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                clicked = state.ui(ui, 90);
            });
        });
        assert!(!clicked, "no click in a headless pass");
        assert_eq!(state, before);
        assert!(state.loudnorm);
    }

    #[test]
    fn dialog_ui_headless_render_with_hdr_choices_leaves_state_unchanged() {
        // HDR choices set (combos show the stored values): a no-click
        // headless pass neither clicks Export nor changes any choice
        // (in particular it must not reset a `Some` back to the
        // "Default" entry, nor materialize a `None`).
        let ctx = Context::default();
        let mut state = ExportDialogState {
            hdr_color_primaries: Some("bt2020".to_string()),
            hdr_color_transfer: Some("smpte2084".to_string()),
            hdr_color_space: Some("bt2020nc".to_string()),
            ..Default::default()
        };
        let before = state.clone();
        let mut clicked = false;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                clicked = state.ui(ui, 90);
            });
        });
        assert!(!clicked, "no click in a headless pass");
        assert_eq!(state, before);
        assert_eq!(state.hdr_color_primaries.as_deref(), Some("bt2020"));
        assert_eq!(state.hdr_color_transfer.as_deref(), Some("smpte2084"));
        assert_eq!(state.hdr_color_space.as_deref(), Some("bt2020nc"));

        // All-default (`None`) choices likewise survive a render.
        let mut state = ExportDialogState::default();
        let before = state.clone();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                clicked = state.ui(ui, 90);
            });
        });
        assert!(!clicked, "no click in a headless pass");
        assert_eq!(state, before);
    }

    #[test]
    fn dialog_ui_headless_smoke_render_running_progress_leaves_state_unchanged() {
        let ctx = Context::default();

        // Frame-count progress (percent label is derived from
        // frame/total alongside the "Frame X / Y" text).
        let mut state = ExportDialogState {
            started: true,
            ..Default::default()
        };
        state.note_progress(ExportProgress {
            frame: Some(42),
            fps: Some(30.0),
            processed_sec: None,
            percent_opt: None,
            raw_line: "frame=42".to_string(),
        });
        let before = state.clone();
        let mut clicked = false;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                clicked = state.ui(ui, 100);
            });
        });
        assert!(!clicked, "Export is disabled while an export is in flight");
        assert_eq!(state, before);

        // Percent-only progress (the queued runner's shape): the
        // same bar + adjacent percent label, total_frames unknown.
        state.reset();
        state.started = true;
        state.note_progress(ExportProgress {
            frame: None,
            fps: None,
            processed_sec: None,
            percent_opt: Some(0.42),
            raw_line: String::new(),
        });
        let before = state.clone();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                clicked = state.ui(ui, 0);
            });
        });
        assert!(!clicked);
        assert_eq!(state, before);
    }

    /// Unique empty directory under the OS temp dir for one test (the
    /// `export_queue.rs` persistence-test pattern).
    fn queue_snapshot_temp_dir(tag: &str) -> PathBuf {
        let unique = format!(
            "openreel-native-editor-export-dialog-queue-{tag}-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        );
        let dir = std::env::temp_dir().join(unique);
        if dir.exists() {
            std::fs::remove_dir_all(&dir).unwrap();
        }
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn queue_snapshot_seam_roundtrips_via_export_queue_direct_load() {
        let dir = queue_snapshot_temp_dir("roundtrip");
        // Nested path: the delegated save creates missing parents.
        let path = dir.join("nested").join("export-queue.json");

        let mut queue = ExportQueue::new();
        let queued = queue.enqueue(ExportSettings::new("render/queued.mp4"), "Queued");
        queue.jobs[0].settings.width = 1280;
        let running = queue.enqueue(ExportSettings::new("render/running.mp4"), "Running");
        let done = queue.enqueue(ExportSettings::new("render/done.mp4"), "Done");
        let failed = queue.enqueue(ExportSettings::new("render/failed.mp4"), "Failed");
        queue.jobs[1].state = JobState::Running { progress01: 0.5 };
        queue.jobs[2].state = JobState::Done {
            path: PathBuf::from("render/done.mp4"),
        };
        queue.jobs[3].state = JobState::Failed {
            error: "encode exploded".to_string(),
        };

        // Save via the dialog seam, load via `export_queue` directly:
        // the seam must be a verbatim delegation, not a second format.
        save_queue_snapshot(&queue, &path).expect("dialog seam saves queue");
        assert!(path.is_file());
        let restored =
            crate::export_queue::load_queue_from_path(&path).expect("export_queue loads seam file");
        assert_eq!(restored.len(), 4);
        let queued_job = restored.get(queued).expect("queued job survives");
        assert_eq!(queued_job.label, "Queued");
        assert_eq!(queued_job.settings.width, 1280);
        assert_eq!(queued_job.state, JobState::Queued);
        assert_eq!(
            restored.get(running).expect("running job survives").state,
            JobState::Queued,
            "interrupted encode restarts queued, never resumes"
        );
        assert_eq!(
            restored.get(done).expect("done job survives").state,
            JobState::Done {
                path: PathBuf::from("render/done.mp4"),
            }
        );
        assert_eq!(
            restored.get(failed).expect("failed job survives").state,
            JobState::Failed {
                error: "encode exploded".to_string(),
            }
        );

        // The dialog loader reads the same file identically...
        let via_dialog = load_queue_snapshot(&path).expect("dialog seam loads queue");
        assert_eq!(via_dialog.len(), restored.len());
        assert_eq!(
            via_dialog.get(done).expect("done job survives").state,
            restored.get(done).expect("done job survives").state
        );
        assert_eq!(
            via_dialog.get(failed).expect("failed job survives").state,
            restored.get(failed).expect("failed job survives").state
        );

        // ...and the reverse delegation: `export_queue` save, dialog load.
        let direct_path = dir.join("direct.json");
        crate::export_queue::save_queue_to_path(&queue, &direct_path)
            .expect("export_queue saves directly");
        let via_dialog = load_queue_snapshot(&direct_path).expect("dialog seam loads direct file");
        assert_eq!(via_dialog.len(), 4);
        assert_eq!(
            via_dialog.get(running).expect("running job survives").state,
            JobState::Queued
        );

        // A missing snapshot file is a named Err through the seam too.
        let err = load_queue_snapshot(&dir.join("missing.json"))
            .expect_err("missing snapshot must fail");
        assert!(err.contains("failed to read export queue"), "{err}");

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn default_queue_snapshot_path_from_falls_back_and_honors_override() {
        // No override (or a blank one): relative `export-queue.json`,
        // resolved against the process working directory at use time.
        for override_value in [None, Some(""), Some("   ")] {
            let path = default_queue_snapshot_path_from(override_value);
            assert_eq!(path, PathBuf::from(DEFAULT_QUEUE_SNAPSHOT_FILE_NAME));
            assert!(path.is_relative(), "{path:?}");
            assert_eq!(
                path.file_name().and_then(|name| name.to_str()),
                Some("export-queue.json")
            );
        }

        // A non-blank override wins verbatim (whitespace trimmed).
        assert_eq!(
            default_queue_snapshot_path_from(Some("custom/queue.json")),
            PathBuf::from("custom/queue.json")
        );
        assert_eq!(
            default_queue_snapshot_path_from(Some("  custom/queue.json  ")),
            PathBuf::from("custom/queue.json")
        );
        assert_eq!(
            EXPORT_QUEUE_SNAPSHOT_ENV_VAR,
            "OPENREEL_EXPORT_QUEUE_PATH",
            "public default reads this variable on every call"
        );
    }

    #[test]
    fn presets_file_path_resolves_inside_config_dir() {
        let path = presets_file_path();
        assert_eq!(
            path,
            crate::settings::config_dir().join(NAMED_EXPORT_PRESETS_FILE_NAME)
        );
        assert_eq!(
            path.file_name().and_then(|name| name.to_str()),
            Some("export-dialog-presets.json")
        );
        assert_eq!(path.parent(), Some(crate::settings::config_dir().as_path()));
    }

    #[test]
    fn named_export_presets_roundtrip_two_presets_and_list_sorted() {
        let dir = queue_snapshot_temp_dir("named-presets-roundtrip");
        // Nested path: the save creates missing parents.
        let path = dir.join("nested").join("presets.json");

        let mut web_settings = ExportSettings::new("web.mp4");
        web_settings.width = 1280;
        web_settings.height = 720;
        web_settings.fps = 29.97;
        web_settings.video_bitrate_kbps = 8000;
        // 0 is a real value (AAC default), not a missing field.
        web_settings.audio_bitrate_kbps = 0;
        let mut web_state = ExportDialogState::new(web_settings.clone());
        // Dialog-only fields (loudnorm/range/source dimensions) are
        // not persisted (snapshot_settings_json stores settings
        // only, including the persisted burn-in settings flag --
        // here still `false`, T2569); setting the dialog burn-in
        // toggle alone must not affect the round-tripped settings.
        web_state.burn_in_captions = true;
        web_state.loudnorm = true;
        web_state.range_in_sec = Some(1.0);
        web_state.range_out_sec = Some(4.0);
        web_state.set_source_dimensions(vec![(1920, 1080)]);

        let mut archive_settings = ExportSettings::new("archive.mkv");
        archive_settings.format = ExportFormat::Mkv;
        archive_settings.width = 1920;
        archive_settings.height = 1080;
        archive_settings.fps = 24.0;
        archive_settings.video_bitrate_kbps = 12_000;
        archive_settings.audio_bitrate_kbps = 192;
        let archive_state = ExportDialogState::new(archive_settings.clone());

        // Save in reverse alphabetical order: listing must sort.
        save_named_export_preset(&path, "web", &web_state).expect("save web preset");
        save_named_export_preset(&path, "archive", &archive_state)
            .expect("save archive preset");
        assert!(path.is_file());

        let loaded_web =
            load_named_export_preset(&path, "web").expect("load web preset");
        assert_eq!(loaded_web, Some(web_settings.clone()));
        let loaded_archive =
            load_named_export_preset(&path, "archive").expect("load archive preset");
        assert_eq!(loaded_archive, Some(archive_settings));

        // Lookup trims the name, exactly as saving stored it.
        assert_eq!(
            load_named_export_preset(&path, "  web  ").expect("trimmed lookup loads"),
            Some(web_settings)
        );

        assert_eq!(
            list_named_export_presets(&path).expect("list presets"),
            vec!["archive".to_string(), "web".to_string()]
        );

        // On disk each entry is exactly the nine settings fields of
        // the snapshot (no dialog-only loudnorm toggle/range leaked
        // in; burn-in persists as a settings flag, T2569).
        let text = std::fs::read_to_string(&path).expect("presets file reads back");
        let value: Value = serde_json::from_str(&text).expect("presets file is JSON");
        let map = value.as_object().expect("presets file is an object");
        assert_eq!(map.len(), 2);
        for name in ["web", "archive"] {
            let entry = map[name].as_object().expect("preset entry is an object");
            assert_eq!(entry.len(), 9, "{name} entry must hold settings only");
            for dialog_only in ["loudnorm", "range_in_sec", "source_dimensions"] {
                assert!(!entry.contains_key(dialog_only), "{dialog_only} leaked");
            }
        }

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn named_export_preset_overwrite_same_name_replaces_settings() {
        let dir = queue_snapshot_temp_dir("named-presets-overwrite");
        let path = dir.join("presets.json");

        let mut first = ExportSettings::new("draft.mp4");
        first.width = 1280;
        first.height = 720;
        save_named_export_preset(&path, "web", &ExportDialogState::new(first))
            .expect("save first web preset");

        let mut second = ExportSettings::new("final.mp4");
        second.width = 640;
        second.height = 360;
        second.fps = 24.0;
        save_named_export_preset(&path, "web", &ExportDialogState::new(second.clone()))
            .expect("overwrite web preset");

        assert_eq!(
            load_named_export_preset(&path, "web").expect("load overwritten preset"),
            Some(second)
        );
        assert_eq!(
            list_named_export_presets(&path).expect("list after overwrite"),
            vec!["web".to_string()],
            "overwriting must not duplicate the name"
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn named_export_preset_missing_file_and_name_load_none() {
        let dir = queue_snapshot_temp_dir("named-presets-missing");
        let path = dir.join("nested").join("presets.json");

        // Missing file: None / empty list, never an Err.
        assert_eq!(
            load_named_export_preset(&path, "web").expect("missing file loads as None"),
            None
        );
        assert_eq!(
            list_named_export_presets(&path).expect("missing file lists empty"),
            Vec::<String>::new()
        );

        // Missing name in an existing file: still None.
        save_named_export_preset(&path, "web", &ExportDialogState::default())
            .expect("save web preset");
        assert_eq!(
            load_named_export_preset(&path, "nope").expect("missing name loads as None"),
            None
        );
        // A blank lookup name can never have been saved, so it is
        // simply a missing name.
        assert_eq!(
            load_named_export_preset(&path, "   ").expect("blank name loads as None"),
            None
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn save_named_export_preset_blank_name_is_err_and_writes_nothing() {
        let dir = queue_snapshot_temp_dir("named-presets-blank");
        let path = dir.join("presets.json");
        let state = ExportDialogState::default();

        for name in ["", "   ", "\t\n"] {
            let err = save_named_export_preset(&path, name, &state)
                .expect_err("blank preset name must fail");
            assert!(err.contains("blank"), "{name:?}: {err}");
        }
        assert!(!path.exists(), "a rejected save must not create the file");

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn named_export_presets_malformed_file_is_err_naming_path() {
        let dir = queue_snapshot_temp_dir("named-presets-malformed");
        let path = dir.join("presets.json");
        let shown_path = path.display().to_string();
        let state = ExportDialogState::default();

        // Invalid JSON: load, list and save all fail naming the path,
        // and save does not clobber the corrupt file.
        std::fs::write(&path, "{ not json").unwrap();
        for err in [
            load_named_export_preset(&path, "web")
                .expect_err("malformed presets must fail to load"),
            list_named_export_presets(&path)
                .expect_err("malformed presets must fail to list"),
            save_named_export_preset(&path, "web", &state)
                .expect_err("save must not clobber a malformed file"),
        ] {
            assert!(err.contains(&shown_path), "{err}");
        }
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "{ not json",
            "failed save leaves the corrupt file in place"
        );

        // Valid JSON with a non-object top level is malformed here too.
        std::fs::write(&path, "[]").unwrap();
        let err = load_named_export_preset(&path, "web")
            .expect_err("non-object presets file must fail");
        assert!(err.contains(&shown_path), "{err}");

        // A bad entry fails only its own load (naming path *and* the
        // offending field, via the restore error); listing keys and
        // loading other names are unaffected.
        std::fs::write(&path, r#"{"bad": {"width": "1280"}, "web": {}}"#).unwrap();
        let err = load_named_export_preset(&path, "bad")
            .expect_err("wrong-typed preset entry must fail");
        assert!(err.contains(&shown_path), "{err}");
        assert!(err.contains("width"), "{err}");
        assert_eq!(
            load_named_export_preset(&path, "web").expect("sibling preset still loads"),
            Some(ExportSettings::default())
        );
        assert_eq!(
            list_named_export_presets(&path).expect("keys still list"),
            vec!["bad".to_string(), "web".to_string()]
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn named_preset_dialog_save_apply_refresh_from_temp_path() {
        // All flows go through the path-param cores: the no-arg
        // wrappers would touch the real per-user config file
        // (`presets_file_path`), which tests must never do.
        let dir = queue_snapshot_temp_dir("named-presets-dialog-state");
        let path = dir.join("nested").join("presets.json");

        let mut settings = ExportSettings::new("web.mp4");
        settings.width = 1280;
        settings.height = 720;
        settings.fps = 29.97;
        settings.video_bitrate_kbps = 8000;
        settings.audio_bitrate_kbps = 0;
        let mut state = ExportDialogState::new(settings.clone());
        assert!(state.preset_names.is_empty(), "new() starts with no names");
        assert!(state.preset_name_draft.is_empty(), "new() starts empty draft");
        assert_eq!(state.preset_status, None, "new() starts with no status");
        assert_eq!(
            state.preset_status_kind,
            PresetStatusKind::Info,
            "new() starts with the default (Info) status kind"
        );
        assert_eq!(
            state.current_preset_name, None,
            "new() starts with no last-loaded preset (combo prompt)"
        );
        assert_eq!(
            preset_combo_label(state.current_preset_name.as_deref()),
            "Select preset"
        );

        // Save (name trimmed, as the file helper also trims): status
        // is the exact Saved string, the list is refreshed, and the
        // file round-trips the settings.
        assert!(state.save_current_preset_to(&path, "  web  "));
        assert_eq!(
            state.preset_status.as_deref(),
            Some("Saved preset web"),
            "save success status uses the trimmed name"
        );
        assert_eq!(
            state.preset_status_kind,
            PresetStatusKind::Info,
            "save success is an Info status"
        );
        assert_eq!(state.preset_names, vec!["web".to_string()]);
        assert_eq!(
            state.current_preset_name.as_deref(),
            Some("web"),
            "a successful save records the trimmed name as last-loaded"
        );
        assert_eq!(
            load_named_export_preset(&path, "web").expect("saved preset loads"),
            Some(settings.clone())
        );

        // A second save (changed settings) refreshes to the sorted
        // list from the file.
        state.settings.width = 640;
        state.settings.height = 360;
        assert!(state.save_current_preset_to(&path, "archive"));
        assert_eq!(
            state.preset_status.as_deref(),
            Some("Saved preset archive")
        );
        assert_eq!(
            state.preset_names,
            vec!["archive".to_string(), "web".to_string()],
            "the post-save refresh lists both presets sorted"
        );
        assert_eq!(
            state.current_preset_name.as_deref(),
            Some("archive"),
            "the second save replaces the last-loaded/saved name"
        );

        // Apply replaces only the settings (exact Loaded status) and
        // leaves the draft/names alone.
        state.preset_name_draft = "keep me".to_string();
        assert!(state.apply_named_preset_from(&path, "web"));
        assert_eq!(state.settings, settings, "apply must restore the saved settings");
        assert_eq!(
            state.preset_status.as_deref(),
            Some("Loaded preset web")
        );
        assert_eq!(
            state.preset_status_kind,
            PresetStatusKind::Info,
            "apply success is an Info status"
        );
        assert_eq!(state.preset_name_draft, "keep me");
        assert_eq!(
            state.preset_names,
            vec!["archive".to_string(), "web".to_string()]
        );
        assert_eq!(
            state.current_preset_name.as_deref(),
            Some("web"),
            "a successful apply records the loaded name for the combo label"
        );
        assert_eq!(
            preset_combo_label(state.current_preset_name.as_deref()),
            "web",
            "the combo label shows the just-loaded preset, not the prompt"
        );

        // Missing name: exact not-found status, settings untouched,
        // and the last-loaded name unchanged (settings still match it).
        let before = state.settings.clone();
        assert!(!state.apply_named_preset_from(&path, "nope"));
        assert_eq!(
            state.preset_status.as_deref(),
            Some("Preset not found: nope")
        );
        assert_eq!(
            state.preset_status_kind,
            PresetStatusKind::Error,
            "a missing preset is an Error status"
        );
        assert_eq!(state.settings, before);
        assert_eq!(
            state.current_preset_name.as_deref(),
            Some("web"),
            "a failed apply leaves the last-loaded name unchanged"
        );

        // Blank save names: exact empty-name status, nothing written.
        for blank in ["", "   ", "\t\n"] {
            assert!(!state.save_current_preset_to(&path, blank), "{blank:?}");
            assert_eq!(
                state.preset_status.as_deref(),
                Some("Preset name must not be empty"),
                "{blank:?}",
            );
            assert_eq!(
                state.preset_status_kind,
                PresetStatusKind::Error,
                "{blank:?} blank save is an Error status"
            );
        }
        assert_eq!(
            list_named_export_presets(&path).expect("list after blank saves"),
            vec!["archive".to_string(), "web".to_string()],
            "blank saves must not add entries"
        );
        assert_eq!(
            state.current_preset_name.as_deref(),
            Some("web"),
            "blank (failed) saves leave the last-loaded name unchanged"
        );

        // Refresh over a missing file is Ok(empty): names cleared and
        // the stale status cleared too.
        state.refresh_presets_from(&dir.join("missing.json"));
        assert!(state.preset_names.is_empty());
        assert_eq!(state.preset_status, None);
        assert_eq!(
            state.preset_status_kind,
            PresetStatusKind::Info,
            "clearing the status resets its kind to the default Info"
        );
        assert_eq!(
            state.current_preset_name.as_deref(),
            Some("web"),
            "refresh does not clear the last-loaded name"
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn named_preset_dialog_refresh_and_ops_report_malformed_file_truncated() {
        let dir = queue_snapshot_temp_dir("named-presets-dialog-malformed");
        // A deliberately long path so the file errors (which embed
        // the path) exceed PRESET_STATUS_MAX_CHARS and the truncation
        // arm is exercised, not just the verbatim arm.
        let long_dir = dir.join("a".repeat(70)).join("b".repeat(70));
        std::fs::create_dir_all(&long_dir).unwrap();
        let path = long_dir.join("presets.json");
        std::fs::write(&path, "{ not json").unwrap();

        let mut state = ExportDialogState::new(ExportSettings::new("keep.mp4"));
        let settings_before = state.settings.clone();
        state.preset_names = vec!["web".to_string()];

        // Refresh Err: names cleared, status is the truncated error
        // (head wording kept, middle-ellipsized to the budget).
        state.refresh_presets_from(&path);
        assert!(state.preset_names.is_empty(), "failed refresh clears names");
        let status = state.preset_status.clone().expect("failed refresh sets status");
        assert!(
            status.chars().count() <= PRESET_STATUS_MAX_CHARS,
            "status must be truncated to the budget: {status:?}"
        );
        assert!(status.contains('…'), "long error must be ellipsized: {status:?}");
        assert!(
            status.starts_with("invalid named export presets in "),
            "truncation keeps the error head: {status:?}"
        );
        assert_eq!(
            state.preset_status_kind,
            PresetStatusKind::Error,
            "a failed refresh is an Error status"
        );
        assert_eq!(state.settings, settings_before);

        // Apply over the malformed file: false, truncated status,
        // settings untouched.
        assert!(!state.apply_named_preset_from(&path, "web"));
        assert_eq!(state.settings, settings_before);
        assert_eq!(
            state.current_preset_name, None,
            "a malformed-file apply failure sets no last-loaded name"
        );
        let status = state.preset_status.clone().expect("failed apply sets status");
        assert!(
            status.starts_with("invalid named export presets in "),
            "apply reports the file error: {status:?}"
        );
        assert_eq!(
            state.preset_status_kind,
            PresetStatusKind::Error,
            "a failed apply is an Error status"
        );

        // Save over the malformed file: false, truncated status, and
        // the (unrefreshed) name list is left untouched.
        state.preset_names = vec!["keep".to_string()];
        assert!(!state.save_current_preset_to(&path, "web"));
        assert_eq!(
            state.current_preset_name, None,
            "a malformed-file save failure sets no last-loaded name"
        );
        assert_eq!(state.preset_names, vec!["keep".to_string()]);
        let status = state.preset_status.clone().expect("failed save sets status");
        assert!(
            status.starts_with("invalid named export presets in "),
            "save reports the file error: {status:?}"
        );
        assert_eq!(
            state.preset_status_kind,
            PresetStatusKind::Error,
            "a failed save is an Error status"
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "{ not json",
            "failed save leaves the corrupt file in place"
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn named_preset_dialog_fields_default_reset_and_snapshot_exclusion() {
        // Default and `new` both start with empty/None preset fields.
        for state in [
            ExportDialogState::default(),
            ExportDialogState::new(ExportSettings::new("x.mp4")),
        ] {
            assert!(state.preset_names.is_empty());
            assert!(state.preset_name_draft.is_empty());
            assert_eq!(state.preset_status, None);
            assert_eq!(state.preset_status_kind, PresetStatusKind::Info);
            assert_eq!(state.current_preset_name, None);
        }

        let mut state = ExportDialogState::default();
        state.preset_names = vec!["web".to_string()];
        state.preset_name_draft = "draft".to_string();
        state.current_preset_name = Some("web".to_string());
        state.set_preset_status_info("Saved preset web");

        // The preset fields are dialog UI state over the separate
        // named-presets file: a settings snapshot holds exactly the
        // nine settings fields and none of them.
        let snapshot = state.snapshot_settings_json();
        let object = snapshot.as_object().expect("snapshot is an object");
        assert_eq!(object.len(), 9);
        for field in [
            "preset_names",
            "preset_name_draft",
            "preset_status",
            "preset_status_kind",
            "current_preset_name",
        ] {
            assert!(!object.contains_key(field), "{field} leaked");
        }

        // Restoring settings leaves the preset fields untouched.
        state
            .restore_settings_json(&settings_to_json_value(&ExportSettings::new("other.mp4")))
            .expect("snapshot must restore");
        assert_eq!(state.settings.output_path, PathBuf::from("other.mp4"));
        assert_eq!(state.preset_names, vec!["web".to_string()]);
        assert_eq!(state.preset_name_draft, "draft");
        assert_eq!(
            state.preset_status.as_deref(),
            Some("Saved preset web")
        );
        assert_eq!(state.preset_status_kind, PresetStatusKind::Info);
        assert_eq!(
            state.current_preset_name.as_deref(),
            Some("web"),
            "restore leaves the last-loaded name untouched"
        );

        // Reset clears draft + status + last-loaded name but keeps
        // the name list (and, as always, the settings).
        let settings_before_reset = state.settings.clone();
        state.reset();
        assert!(state.preset_name_draft.is_empty());
        assert_eq!(state.preset_status, None);
        assert_eq!(
            state.preset_status_kind,
            PresetStatusKind::Info,
            "reset clears the status kind back to the default Info"
        );
        assert_eq!(
            state.current_preset_name, None,
            "reset clears the last-loaded name (combo prompt returns)"
        );
        assert_eq!(
            preset_combo_label(state.current_preset_name.as_deref()),
            "Select preset"
        );
        assert_eq!(
            state.preset_names,
            vec!["web".to_string()],
            "reset keeps preset_names (external file state)"
        );
        assert_eq!(state.settings, settings_before_reset);
    }

    #[test]
    fn named_presets_section_and_dialog_ui_headless_render_leaves_state_unchanged() {
        // Combo + draft + button + status rendering, and the full
        // dialog `ui()` with the section wired in at the top: a
        // no-click headless pass selects/saves nothing, so the
        // preset fields (and everything else) are untouched.
        let ctx = Context::default();
        let mut state = ExportDialogState::default();
        state.preset_names = vec!["archive".to_string(), "web".to_string()];
        state.preset_name_draft = "my-draft".to_string();
        state.current_preset_name = Some("web".to_string());
        state.set_preset_status_info("Saved preset web");
        let before = state.clone();

        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_presets_section(ui, &mut state);
            });
        });
        assert_eq!(state, before, "section render must not mutate on no-click");

        let mut clicked = false;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                clicked = state.ui(ui, 90);
            });
        });
        assert!(!clicked, "no click in a headless pass");
        assert_eq!(state, before, "dialog render must not mutate on no-click");

        // An Error-kind status takes the red branch of the section
        // render; a no-click pass still mutates nothing.
        state.set_preset_status_error("Preset not found: web");
        let before_error = state.clone();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_presets_section(ui, &mut state);
            });
        });
        assert_eq!(
            state, before_error,
            "error-status render must not mutate on no-click"
        );
    }

    #[test]
    fn preset_combo_label_shows_last_loaded_name_or_select_prompt() {
        // T2400: the combo label is `preset_combo_label` over
        // `current_preset_name` -- the last loaded/saved name when
        // set, the `"Select preset"` prompt when not (an empty
        // `Some` cannot arise from the apply/save cores, which trim
        // and reject blanks, but falls back to the prompt too).
        for (current, expected) in [
            (None, "Select preset"),
            (Some("web"), "web"),
            (Some("archive"), "archive"),
            (Some(""), "Select preset"),
        ] {
            assert_eq!(preset_combo_label(current), expected, "{current:?}");
        }

        // Through the state field, exactly as `render_presets_section`
        // derives the combo's selected text.
        let mut state = ExportDialogState::default();
        assert_eq!(
            preset_combo_label(state.current_preset_name.as_deref()),
            "Select preset",
            "no preset loaded/saved yet -> prompt"
        );
        state.current_preset_name = Some("web".to_string());
        assert_eq!(
            preset_combo_label(state.current_preset_name.as_deref()),
            "web",
            "a loaded/saved preset shows by name"
        );
        state.reset();
        assert_eq!(
            preset_combo_label(state.current_preset_name.as_deref()),
            "Select preset",
            "reset clears the last-loaded name back to the prompt"
        );
    }

    #[test]
    fn named_preset_at_and_apply_at_from_temp_path() {
        // The by-index variants resolve `index` against the
        // in-memory `preset_names` list only (set directly below,
        // not via a refresh) and delegate to the name-based apply
        // at `path` -- mirroring the T1820 `_from` tests above, no
        // flow here touches the real per-user config file.
        let dir = queue_snapshot_temp_dir("named-presets-dialog-at-index");
        let path = dir.join("nested").join("presets.json");

        let mut web = ExportSettings::new("web.mp4");
        web.width = 1280;
        web.height = 720;
        web.fps = 29.97;
        web.video_bitrate_kbps = 8000;
        web.audio_bitrate_kbps = 0;
        let mut archive = ExportSettings::new("archive.mp4");
        archive.width = 640;
        archive.height = 360;
        archive.fps = 25.0;
        archive.video_bitrate_kbps = 2000;
        archive.audio_bitrate_kbps = 128;
        save_named_export_preset(&path, "web", &ExportDialogState::new(web.clone()))
            .expect("web preset saves to the temp file");
        save_named_export_preset(&path, "archive", &ExportDialogState::new(archive.clone()))
            .expect("archive preset saves to the temp file");

        let mut state = ExportDialogState::new(ExportSettings::new("keep.mp4"));
        state.preset_names = vec!["archive".to_string(), "web".to_string()];
        state.preset_name_draft = "keep me".to_string();

        // `named_preset_at` is the pure read half: stored order,
        // `None` past the end / for `usize::MAX` / on an empty list.
        assert_eq!(named_preset_at(&state, 0), Some("archive"));
        assert_eq!(named_preset_at(&state, 1), Some("web"));
        assert_eq!(named_preset_at(&state, 2), None);
        assert_eq!(named_preset_at(&state, usize::MAX), None);
        assert_eq!(named_preset_at(&ExportDialogState::default(), 0), None);

        // In-range apply by index resolves the stored name and
        // delegates: only the settings are replaced (exact Loaded
        // status), draft and name list untouched.
        assert!(state.apply_named_preset_at_from(&path, 1), "index 1 is web");
        assert_eq!(state.settings, web, "apply-at must restore the web settings");
        assert_eq!(
            state.preset_status.as_deref(),
            Some("Loaded preset web")
        );
        assert_eq!(
            state.preset_status_kind,
            PresetStatusKind::Info,
            "apply success is an Info status"
        );
        assert_eq!(state.preset_name_draft, "keep me");
        assert_eq!(
            state.preset_names,
            vec!["archive".to_string(), "web".to_string()]
        );
        assert_eq!(
            state.current_preset_name.as_deref(),
            Some("web"),
            "apply-at delegates to the name-based apply, recording the loaded name"
        );

        assert!(state.apply_named_preset_at_from(&path, 0), "index 0 is archive");
        assert_eq!(state.settings, archive);
        assert_eq!(
            state.preset_status.as_deref(),
            Some("Loaded preset archive")
        );
        assert_eq!(state.preset_status_kind, PresetStatusKind::Info);
        assert_eq!(
            state.current_preset_name.as_deref(),
            Some("archive"),
            "a second apply-at replaces the last-loaded name"
        );

        // Out-of-range index: exact status, `false`, and settings /
        // draft / names untouched (resolved before any file access).
        let before = state.settings.clone();
        assert!(!state.apply_named_preset_at_from(&path, 2));
        assert_eq!(
            state.preset_status.as_deref(),
            Some("Preset index out of range: 2")
        );
        assert_eq!(
            state.preset_status_kind,
            PresetStatusKind::Error,
            "an out-of-range index is an Error status"
        );
        assert_eq!(state.settings, before);
        assert_eq!(state.preset_name_draft, "keep me");
        assert_eq!(
            state.preset_names,
            vec!["archive".to_string(), "web".to_string()]
        );
        assert_eq!(
            state.current_preset_name.as_deref(),
            Some("archive"),
            "an out-of-range apply-at leaves the last-loaded name unchanged"
        );

        // A listed name with no file entry delegates to the exact
        // not-found outcome, settings untouched.
        state.preset_names = vec!["nope".to_string()];
        assert!(!state.apply_named_preset_at_from(&path, 0));
        assert_eq!(
            state.preset_status.as_deref(),
            Some("Preset not found: nope")
        );
        assert_eq!(state.preset_status_kind, PresetStatusKind::Error);
        assert_eq!(state.settings, before);
        assert_eq!(
            state.current_preset_name.as_deref(),
            Some("archive"),
            "a not-found apply-at leaves the last-loaded name unchanged"
        );

        // A malformed file at a valid index delegates to the file
        // error arm: `false`, status names the file, settings and
        // the name list untouched.
        let bad_path = dir.join("bad.json");
        std::fs::write(&bad_path, "{ not json").unwrap();
        state.preset_names = vec!["web".to_string()];
        assert!(!state.apply_named_preset_at_from(&bad_path, 0));
        assert_eq!(state.settings, before);
        assert_eq!(state.preset_names, vec!["web".to_string()]);
        let status = state
            .preset_status
            .clone()
            .expect("failed apply-at sets status");
        assert!(
            status.starts_with("invalid named export presets in "),
            "apply-at reports the file error: {status:?}"
        );
        assert_eq!(state.preset_status_kind, PresetStatusKind::Error);
        assert_eq!(
            state.current_preset_name.as_deref(),
            Some("archive"),
            "a malformed-file apply-at leaves the last-loaded name unchanged"
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn apply_named_preset_at_out_of_range_sets_status() {
        // Only the out-of-range arms of the default-path wrapper
        // are exercised: an in-range call delegates to
        // `apply_named_preset` on the real per-user presets file,
        // which tests must never touch (see the T1820 `_from`
        // tests); its in-range behavior is covered via
        // `apply_named_preset_at_from` above.
        let mut state = ExportDialogState::new(ExportSettings::new("keep.mp4"));
        state.preset_names = vec!["web".to_string()];
        state.set_preset_status_info("stale status");
        let settings_before = state.settings.clone();

        for index in [1usize, 99] {
            assert!(!state.apply_named_preset_at(index), "{index}");
            assert_eq!(
                state.preset_status,
                Some(format!("Preset index out of range: {index}")),
                "{index}"
            );
            assert_eq!(
                state.preset_status_kind,
                PresetStatusKind::Error,
                "{index} out-of-range overwrites the stale Info status as Error"
            );
            assert_eq!(state.settings, settings_before, "{index}");
            assert_eq!(state.preset_names, vec!["web".to_string()], "{index}");
            assert_eq!(state.current_preset_name, None, "{index}");
        }

        assert!(!state.apply_named_preset_at(usize::MAX));
        assert_eq!(
            state.preset_status,
            Some(format!("Preset index out of range: {}", usize::MAX))
        );
        assert_eq!(state.preset_status_kind, PresetStatusKind::Error);
        assert_eq!(state.settings, settings_before);

        // An empty list makes even index 0 out of range.
        let mut empty = ExportDialogState::default();
        let empty_settings = empty.settings.clone();
        assert!(!empty.apply_named_preset_at(0));
        assert_eq!(
            empty.preset_status.as_deref(),
            Some("Preset index out of range: 0")
        );
        assert_eq!(empty.preset_status_kind, PresetStatusKind::Error);
        assert_eq!(empty.settings, empty_settings);
        assert!(empty.preset_names.is_empty());
        assert_eq!(empty.current_preset_name, None);
    }

    #[test]
    fn queue_section_headless_render_without_click_never_calls_on_cancel() {
        // T2045: built via the public `enqueue` API like the
        // `export_queue` tests (`ExportSettings::new`, states and
        // attempts then set on the jobs directly). A no-click
        // headless pass renders heading/stats/rows (including Cancel
        // buttons for the Queued/Running rows) but clicks nothing, so
        // `on_cancel` is never called and the queue is untouched.
        let mut queue = ExportQueue::new();
        let queued = queue.enqueue(ExportSettings::new("a.mp4"), "a");
        let running = queue.enqueue(ExportSettings::new("b.mp4"), "b");
        let done = queue.enqueue(ExportSettings::new("c.mp4"), "c");
        let failed = queue.enqueue(ExportSettings::new("d.mp4"), "d");
        let cancelled = queue.enqueue(ExportSettings::new("e.mp4"), "e");
        queue.jobs[1].state = JobState::Running { progress01: 0.5 };
        queue.jobs[1].attempts = 1;
        queue.jobs[2].state = JobState::Done {
            path: PathBuf::from("c.mp4"),
        };
        queue.jobs[3].state = JobState::Failed {
            error: "boom".to_string(),
        };
        queue.jobs[3].attempts = 2;
        queue.jobs[4].state = JobState::Cancelled;

        // Inputs to the rendered stats line / row composition.
        assert_eq!(
            crate::export_queue::queue_stats_label(&queue),
            "1 queued · 1 running · 1 done · 1 failed · 1 cancelled"
        );
        let snapshot = crate::export_queue::jobs_snapshot(&queue);
        assert_eq!(
            snapshot.iter().map(|summary| summary.id).collect::<Vec<_>>(),
            vec![queued, running, done, failed, cancelled]
        );
        assert_eq!(snapshot[1].state_label, "Running 50%");
        assert_eq!(snapshot[1].attempts, 1);
        assert_eq!(snapshot[3].attempts, 2);

        let before = queue.clone();
        let ctx = Context::default();
        let mut cancelled_ids: Vec<ExportJobId> = Vec::new();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_queue_section(ui, &queue, &mut |id: ExportJobId| {
                    cancelled_ids.push(id)
                });
            });
        });
        assert!(
            cancelled_ids.is_empty(),
            "no click in a headless pass: {cancelled_ids:?}"
        );
        assert_eq!(queue, before, "section render must not mutate the queue");
    }

    #[test]
    fn queue_section_headless_render_empty_queue_never_calls_on_cancel() {
        // Empty queue: heading + stats line + weak "Queue empty" (no
        // rows/buttons); a no-click pass still never calls on_cancel.
        let queue = ExportQueue::new();
        let before = queue.clone();
        let ctx = Context::default();
        let mut cancelled_ids: Vec<ExportJobId> = Vec::new();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                render_queue_section(ui, &queue, &mut |id: ExportJobId| {
                    cancelled_ids.push(id)
                });
            });
        });
        assert!(
            cancelled_ids.is_empty(),
            "no click in a headless pass: {cancelled_ids:?}"
        );
        assert_eq!(queue, before, "section render must not mutate the queue");
        assert!(queue.is_empty());
    }
}
