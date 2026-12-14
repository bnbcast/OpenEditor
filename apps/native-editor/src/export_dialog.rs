//! Export dialog (T531): egui window for configuring a serial MP4 export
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

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use egui::{Button, Context, DragValue, Grid, ProgressBar, TextEdit, Ui};

use crate::export::{
    build_ffmpeg_args, check_output_file, ffmpeg_program, run_export_pipe_frames, ExportFormat,
    ExportProgress, ExportSettings, VideoInputSpec,
};
use crate::export_queue::{
    run_next_in_background_with_runner, ExportJobId, ExportQueue, ExportRunner,
    ExportRunnerConfig, JobState, EXPORT_CANCELLED_ERROR,
};

/// Default file name offered by [`save_export_dialog`].
pub const DEFAULT_EXPORT_FILE_NAME: &str = "output.mp4";

/// File extensions in the export save-dialog filter.
pub const EXPORT_EXTENSIONS: &[&str] = &["mp4"];

const MIN_DIMENSION_PX: u32 = 16;
const MAX_DIMENSION_PX: u32 = 16_384;
const MIN_FPS: f64 = 0.1;
const MAX_FPS: f64 = 240.0;
const MAX_VIDEO_BITRATE_KBPS: u32 = 1_000_000;
const MAX_AUDIO_BITRATE_KBPS: u32 = 512;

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

/// Append the MP4 extension when `path` has none (some platforms' save
/// dialogs do this for the user, others don't -- same policy as
/// `project_io::save_project_dialog`). An existing extension, of any
/// kind, is kept verbatim.
pub fn ensure_mp4_extension(path: &Path) -> PathBuf {
    if path.extension().is_none() {
        path.with_extension(ExportFormat::Mp4.extension())
    } else {
        path.to_path_buf()
    }
}

/// Validation error for `settings`, if any. Delegates to
/// [`crate::export::build_ffmpeg_args`] (pipe variant, no WAV) so the
/// dialog and the encoder agree exactly on what is acceptable: positive
/// even dimensions, finite positive fps, positive bitrate, non-empty
/// output path.
pub fn settings_error(settings: &ExportSettings) -> Option<String> {
    build_ffmpeg_args(settings, &VideoInputSpec::Pipe, None).err()
}

/// Show the native save dialog for the export output, pre-filled with
/// `default_name` (see [`ensure_mp4_extension`]). Returns the chosen
/// path, or `None` if the user cancelled. An empty `default_name` falls
/// back to [`DEFAULT_EXPORT_FILE_NAME`].
///
/// Uses `rfd` directly, mirroring `project_io::save_project_dialog`:
/// the `project_io` helpers are project-file specific (`.oreel` filter
/// and extension), which would be wrong for an MP4 output.
///
/// Blocking: see the threading caveat in `project_io` -- call only from
/// the egui UI thread in response to a click, never per-frame or from a
/// worker thread.
pub fn save_export_dialog(default_name: &str) -> Option<PathBuf> {
    let default_name = if default_name.trim().is_empty() {
        DEFAULT_EXPORT_FILE_NAME
    } else {
        default_name
    };
    rfd::FileDialog::new()
        .add_filter("MP4 Video", EXPORT_EXTENSIONS)
        .set_title("Export Video")
        .set_file_name(default_name)
        .save_file()
        .map(|path| ensure_mp4_extension(&path))
}

// ---------------------------------------------------------------------------
// Frame-sequence runner
// ---------------------------------------------------------------------------

/// Encode a rendered frame sequence to MP4 by piping raw RGBA frames to
/// ffmpeg's stdin (see [`crate::export::run_export_pipe_frames`]).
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
    if width != settings.width || height != settings.height {
        return Err(format!(
            "frame size {width}x{height} does not match export settings {}x{}",
            settings.width, settings.height
        ));
    }
    match run_export_pipe_frames(
        settings,
        total_frames,
        frame_provider,
        wav.as_deref(),
        on_progress,
    ) {
        Ok(_status) => {
            check_output_file(&settings.output_path)?;
            Ok(settings.output_path.to_string_lossy().into_owned())
        }
        Err(error) => Err(error),
    }
}

// ---------------------------------------------------------------------------
// Dialog state + egui window
// ---------------------------------------------------------------------------

/// State for the export dialog window: the settings being edited, plus
/// the progress/result of the last (or in-flight) export.
///
/// Exactly these fields, by design: the caller owns the worker thread
/// and relays its output back in with [`Self::note_progress`] /
/// [`Self::finish`] from the UI thread, so no channel or thread handle
/// needs to live here.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ExportDialogState {
    /// Export settings edited by the window (format is fixed to MP4).
    pub settings: ExportSettings,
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

impl ExportDialogState {
    /// State with the given settings and no export in flight.
    pub fn new(settings: ExportSettings) -> Self {
        Self {
            settings,
            started: false,
            progress: None,
            result: None,
        }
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

    /// Clear `started`/`progress`/`result`, back to a pristine dialog.
    /// Settings are kept.
    pub fn reset(&mut self) {
        self.started = false;
        self.progress = None;
        self.result = None;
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
    /// `result = Err(..)`, enqueue nothing, and return `None`), then
    /// enqueues a clone of them, marks the dialog started, and claims
    /// the next queued job on a background thread with a fresh
    /// [`ExportRunner`] fed by `frame_provider`. Returns the runner and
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
        let _job_id = self.enqueue_to_queue(&queue);
        self.started = true;
        self.progress = None;
        self.result = None;

        let runner = Arc::new(ExportRunner::new(ExportRunnerConfig {
            ffmpeg_program: ffmpeg_program(),
            wav_path: wav,
            duration_sec,
            total_frames,
        }));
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
            .open(open)
            .default_width(420.0)
            .show(ctx, |ui| {
                export_clicked = self.ui(ui, total_frames);
            });
        export_clicked
    }

    /// Draw the dialog contents into `ui` (for embedding in a caller's
    /// own window/panel). Returns `true` if Export was clicked this
    /// frame; see [`Self::window`].
    pub fn ui(&mut self, ui: &mut Ui, total_frames: u64) -> bool {
        // Format is fixed: MP4 is the only container the export engine
        // supports, so there is deliberately no picker.
        self.settings.format = ExportFormat::Mp4;
        ui.horizontal(|ui| {
            ui.label("Format:");
            ui.label(self.settings.format.as_str().to_uppercase());
            ui.label("(MP4 only)");
        });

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
            .unwrap_or_else(|| DEFAULT_EXPORT_FILE_NAME.to_string());
        ui.horizontal(|ui| {
            ui.label("Output:");
            let response = ui.add(TextEdit::singleline(&mut path_text).desired_width(280.0));
            if response.changed() {
                self.settings.output_path = PathBuf::from(&path_text);
            }
            // Blocking dialog, only on click -- see `save_export_dialog`.
            if ui.button("Browse…").clicked() {
                if let Some(path) = save_export_dialog(&default_name) {
                    self.settings.output_path = path;
                }
            }
        });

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

        let validation_error = settings_error(&self.settings);
        if let Some(error) = &validation_error {
            ui.colored_label(egui::Color32::LIGHT_RED, error.clone());
        }

        match &self.result {
            Some(Ok(path)) => {
                ui.label(format!("Exported: {path}"));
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
                    if let Some(fraction) = progress_fraction(progress.frame, total_frames) {
                        ui.add(ProgressBar::new(fraction));
                    } else if let Some(percent) = progress.percent_opt {
                        // Queued-runner progress arrives as a percent
                        // (from ffmpeg `time=`), with no frame count.
                        ui.add(ProgressBar::new(percent));
                        ui.label(format!("{:.0}%", percent * 100.0));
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
            if ui.add_enabled(can_export, Button::new("Export")).clicked() {
                export_clicked = true;
            }
        });
        if export_clicked {
            self.started = true;
            self.progress = None;
            self.result = None;
        }
        export_clicked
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
    fn settings_error_delegates_to_argv_validation() {
        assert_eq!(settings_error(&ExportSettings::default()), None);

        let mut s = ExportSettings::default();
        s.height = 1081;
        let err = settings_error(&s).expect("odd height must be reported");
        assert!(err.contains("even"), "{err}");

        let mut s = ExportSettings::default();
        s.video_bitrate_kbps = 0;
        let err = settings_error(&s).expect("zero bitrate must be reported");
        assert!(err.contains("video_bitrate_kbps"), "{err}");

        let mut s = ExportSettings::default();
        s.output_path = PathBuf::new();
        let err = settings_error(&s).expect("empty output must be reported");
        assert!(err.contains("output_path"), "{err}");
    }

    #[test]
    fn dialog_state_defaults_and_progress_result_transitions() {
        let mut state = ExportDialogState::default();
        assert_eq!(state.settings.width, 1920);
        assert_eq!(state.settings.format, ExportFormat::Mp4);
        assert!(!state.started);
        assert_eq!(state.progress, None);
        assert_eq!(state.result, None);

        state.started = true;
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
        // Reset keeps the edited settings.
        assert_eq!(state.settings.width, 1920);
    }

    #[test]
    fn dialog_state_new_keeps_given_settings() {
        let settings = ExportSettings::new("custom.mp4");
        let state = ExportDialogState::new(settings.clone());
        assert_eq!(state.settings, settings);
        assert!(!state.started);
        assert_eq!(state.result, None);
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
        let mut settings = ExportSettings::default();
        settings.width = 0;
        // Width/height arguments match the (invalid) settings, so the
        // rejection must come from the engine's own validation, still
        // before ffmpeg is spawned or the provider is called.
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
        let mut state = ExportDialogState::default();
        state.settings.output_path = PathBuf::from("renders/final cut.mp4");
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
        let mut state = ExportDialogState::default();
        state.started = true;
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
        let mut state = ExportDialogState::default();
        state.settings.width = 1081;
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
}
