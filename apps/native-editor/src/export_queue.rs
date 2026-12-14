//! Export queue (native, T539): an ordered list of export jobs with pure
//! state transitions, plus single-job background runners.
//!
//! The queue itself is pure state: [`ExportQueue::enqueue`],
//! [`ExportQueue::cancel`], [`ExportQueue::clear_finished`] and
//! [`ExportQueue::next_queued`] touch no threads, processes, or filesystem,
//! so queue semantics can be tested without ffmpeg. Cancellation mirrors
//! the web core (`packages/core/src/export/export-queue.ts::cancelExportJob`):
//! a queued *or running* job becomes [`JobState::Cancelled`]; terminal jobs
//! (`Done` / `Failed` / `Cancelled`) are left untouched. `clear_finished`
//! removes terminal jobs only -- queued and running jobs always survive it,
//! in their original order.
//!
//! Runners claim the first queued job (state -> `Running`), execute it on
//! one background thread, and write the result back
//! (`Running` -> `Done` / `Failed`, or `Cancelled`; see below). Two forms:
//!
//! - [`run_next_in_background`]: the original injected-closure runner,
//!   `FnOnce(ExportSettings) -> Result<PathBuf, String>`, kept for callers
//!   (and tests) with their own execution strategy.
//! - [`run_next_in_background_with_runner`] + [`ExportRunner`]: the real
//!   ffmpeg runner. It builds the argv with
//!   `editor_core::export_args::build_args` (see
//!   [`build_editor_core_ffmpeg_args`]), spawns ffmpeg with stdin/stdout/
//!   stderr piped, feeds raw RGBA frames from the caller's provider on a
//!   writer thread, parses stderr progress (`time=`) on a reader thread
//!   into the job's `Running{progress01}`, and polls `try_wait` every
//!   50 ms so the runner's cancel flag can kill and reap the child. A
//!   spawn failure (ffmpeg missing), a non-zero exit, a provider/write
//!   failure, or a missing/empty output file all land in `Failed` with a
//!   named message; `Done` is written only after
//!   `crate::export::check_output_file` passes.
//!
//! A queue job carries [`ExportSettings`] only -- no frame source -- so
//! the real runner needs the caller's frame provider, supplied at start
//! time (the export dialog's `confirm_and_start_export` is the intended
//! caller; the timeline compositor that produces frames lives in the
//! app layer). [`run_next_in_background_default`] has no provider to
//! give: it runs the real runner's validation/argv path with none and
//! fails the claimed job pre-spawn with
//! [`FRAME_PROVIDER_NOT_WIRED_ERROR`] instead of spawning a pipe encode
//! that EOF-fails misleadingly.
//!
//! Cancellation has two halves that [`cancel_export`] joins: the state
//! half ([`ExportQueue::cancel`]) flips a queued/running job to
//! `Cancelled` immediately and guarantees its late result is discarded
//! on write-back (`finish_claimed`), and the process half
//! ([`ExportRunner::cancel`]) sets the flag the encode loop polls --
//! the child is killed and reaped promptly. Because a cancelled job can
//! also be removed by `clear_finished` while its thread is still
//! running, the write-back tolerates the job having disappeared.

use crate::export::{
    assembled_command, build_ffmpeg_args, check_output_file, expected_rgba_frame_bytes,
    ffmpeg_program, parse_ffmpeg_progress_line, validate_rgba_frame_len, ExportProgress,
    ExportSettings, VideoInputSpec,
};
use std::collections::VecDeque;
use std::ffi::OsString;
use std::fmt;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// Stable identity of one queued export job, allocated by
/// [`ExportQueue::enqueue`] from a monotonic counter (starting at 1, never
/// reused within a queue's lifetime, even after `clear_finished`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ExportJobId(pub u64);

impl fmt::Display for ExportJobId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Lifecycle state of one [`ExportJob`].
///
/// `Done`, `Failed` and `Cancelled` are terminal (see
/// [`JobState::is_terminal`]): no transition leaves them except removal via
/// [`ExportQueue::clear_finished`].
#[derive(Debug, Clone, PartialEq)]
pub enum JobState {
    /// Waiting its turn in the queue.
    Queued,
    /// Claimed by a runner thread and encoding. `progress01` is the
    /// fraction complete, always within `0.0..=1.0` (see
    /// [`ExportQueue::set_progress`]); the real [`ExportRunner`] updates
    /// it from ffmpeg `time=` progress, while the injected-closure runner
    /// leaves it at `0.0` because its signature carries no progress
    /// callback.
    Running {
        /// Fraction complete, `0.0..=1.0`.
        progress01: f32,
    },
    /// Finished successfully; `path` is the output the runner returned
    /// (by convention the job's `settings.output_path`).
    Done {
        /// Produced output file.
        path: PathBuf,
    },
    /// The runner returned an error.
    Failed {
        /// Human-readable failure message from the runner.
        error: String,
    },
    /// Cancelled while queued or running (see [`ExportQueue::cancel`]).
    Cancelled,
}

impl JobState {
    /// Whether no further transition is possible: `Done`, `Failed` or
    /// `Cancelled`. These are exactly the states
    /// [`ExportQueue::clear_finished`] removes.
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            JobState::Done { .. } | JobState::Failed { .. } | JobState::Cancelled
        )
    }
}

/// One export waiting in (or finished in) an [`ExportQueue`].
#[derive(Debug, Clone, PartialEq)]
pub struct ExportJob {
    /// Queue-allocated identity (see [`ExportJobId`]).
    pub id: ExportJobId,
    /// Settings handed verbatim to the runner closure when this job runs.
    pub settings: ExportSettings,
    /// Display label shown in a queue panel (e.g. the sequence/output
    /// name). Kept verbatim; the caller decides what reads well.
    pub label: String,
    /// Current lifecycle state; a freshly built job is
    /// [`JobState::Queued`].
    pub state: JobState,
}

impl ExportJob {
    /// A new job in the [`JobState::Queued`] state with the given identity.
    /// Prefer [`ExportQueue::enqueue`] when the queue may allocate the id.
    pub fn new(
        id: ExportJobId,
        settings: ExportSettings,
        label: impl Into<String>,
    ) -> Self {
        Self {
            id,
            settings,
            label: label.into(),
            state: JobState::Queued,
        }
    }
}

/// An ordered queue of export jobs (front = next to run).
///
/// `jobs` is public so a panel can render it directly; all mutations should
/// go through the methods below so the id counter and state-transition
/// rules stay consistent. `next_id` is the monotonic id allocator behind
/// [`ExportQueue::enqueue`]; it only ever increases, so ids are never
/// reused after a job is cleared.
#[derive(Debug, Clone, PartialEq)]
pub struct ExportQueue {
    /// Jobs in enqueue order.
    pub jobs: Vec<ExportJob>,
    next_id: u64,
}

impl Default for ExportQueue {
    fn default() -> Self {
        Self {
            jobs: Vec::new(),
            next_id: 1,
        }
    }
}

impl ExportQueue {
    /// An empty queue; the first enqueued job gets id `ExportJobId(1)`.
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of jobs currently in the queue (all states).
    pub fn len(&self) -> usize {
        self.jobs.len()
    }

    /// Whether the queue holds no jobs at all.
    pub fn is_empty(&self) -> bool {
        self.jobs.is_empty()
    }

    /// Look up a job by id.
    pub fn get(&self, id: ExportJobId) -> Option<&ExportJob> {
        self.jobs.iter().find(|job| job.id == id)
    }

    /// Append a new [`JobState::Queued`] job and return its allocated id.
    ///
    /// Ids come from a monotonic counter and skip any id already present
    /// (e.g. a job pushed into `jobs` by hand), so they are unique and
    /// never reused for the lifetime of this queue.
    pub fn enqueue(
        &mut self,
        settings: ExportSettings,
        label: impl Into<String>,
    ) -> ExportJobId {
        let id = self.allocate_id();
        self.jobs.push(ExportJob::new(id, settings, label));
        id
    }

    /// Cancel a queued or running job.
    ///
    /// Returns `true` if the job transitioned to [`JobState::Cancelled`].
    /// Returns `false` (leaving the job untouched) for terminal jobs and
    /// for unknown ids. This is the state half of cancellation only: for
    /// a running [`ExportRunner`] job also set its flag (see
    /// [`cancel_export`], which does both) so the ffmpeg child is killed;
    /// the write-back guarantee alone keeps a late result from
    /// overwriting `Cancelled`.
    pub fn cancel(&mut self, id: ExportJobId) -> bool {
        let Some(job) = self.jobs.iter_mut().find(|job| job.id == id) else {
            return false;
        };
        if matches!(job.state, JobState::Queued | JobState::Running { .. }) {
            job.state = JobState::Cancelled;
            true
        } else {
            false
        }
    }

    /// Remove every terminal job (`Done` / `Failed` / `Cancelled`),
    /// keeping queued and running jobs in their original order. Returns
    /// how many jobs were removed.
    pub fn clear_finished(&mut self) -> usize {
        let before = self.jobs.len();
        self.jobs.retain(|job| !job.state.is_terminal());
        before - self.jobs.len()
    }

    /// The first queued job (front of the line), without claiming it.
    /// Returns `None` when no job is [`JobState::Queued`].
    pub fn next_queued(&self) -> Option<&ExportJob> {
        self.jobs
            .iter()
            .find(|job| matches!(job.state, JobState::Queued))
    }

    /// Update a running job's progress fraction, clamped to `0.0..=1.0`
    /// (a non-finite value becomes `0.0`, as in `waveform.rs`).
    ///
    /// Returns `true` only if the job exists and is currently
    /// [`JobState::Running`]; other states are left untouched. The
    /// injected-closure runner does not call this (its signature has no
    /// progress channel); [`ExportRunner`] does, from its stderr reader.
    pub fn set_progress(&mut self, id: ExportJobId, progress01: f32) -> bool {
        let Some(job) = self.jobs.iter_mut().find(|job| job.id == id) else {
            return false;
        };
        if matches!(job.state, JobState::Running { .. }) {
            job.state = JobState::Running {
                progress01: clamp_progress01(progress01),
            };
            true
        } else {
            false
        }
    }

    /// Allocate the next unused id from the monotonic counter.
    fn allocate_id(&mut self) -> ExportJobId {
        loop {
            let candidate = ExportJobId(self.next_id);
            self.next_id = self.next_id.wrapping_add(1);
            if self.next_id == 0 {
                // Wrapped past u64::MAX: restart at 1 (ids are unique
                // only among jobs still present, which the check below
                // enforces).
                self.next_id = 1;
            }
            if !self.jobs.iter().any(|job| job.id == candidate) {
                return candidate;
            }
        }
    }

    /// Claim the first queued job for a runner: mark it
    /// `Running{progress01: 0.0}` and return its id and a cloned
    /// [`ExportSettings`] (the thread must not hold the lock while the
    /// runner executes, hence the clone).
    fn claim_next_queued(&mut self) -> Option<(ExportJobId, ExportSettings)> {
        let job = self
            .jobs
            .iter_mut()
            .find(|job| matches!(job.state, JobState::Queued))?;
        job.state = JobState::Running { progress01: 0.0 };
        Some((job.id, job.settings.clone()))
    }

    /// Write a runner result back onto its claimed job
    /// (`Running` -> `Done` / `Failed`).
    ///
    /// No-op unless the job still exists and is still `Running`: if the
    /// user cancelled it while it ran, or cancelled-then-cleared it, the
    /// result is discarded instead of resurrecting/overwriting it.
    fn finish_claimed(&mut self, id: ExportJobId, result: Result<PathBuf, String>) {
        let Some(job) = self.jobs.iter_mut().find(|job| job.id == id) else {
            return;
        };
        if matches!(job.state, JobState::Running { .. }) {
            job.state = match result {
                Ok(path) => JobState::Done { path },
                Err(error) => JobState::Failed { error },
            };
        }
    }

    /// Write a cancellation back onto its claimed job
    /// (`Running` -> `Cancelled`): the [`ExportRunner`] counterpart of
    /// [`ExportQueue::finish_claimed`], used when the encode loop stopped
    /// because its cancel flag was set. Same no-op discipline: a job the
    /// user already cancelled (or cancelled and cleared) keeps that
    /// state, and a job that already finished is never rewritten.
    fn finish_as_cancelled(&mut self, id: ExportJobId) {
        let Some(job) = self.jobs.iter_mut().find(|job| job.id == id) else {
            return;
        };
        if matches!(job.state, JobState::Running { .. }) {
            job.state = JobState::Cancelled;
        }
    }

    /// Undo a claim whose thread could not be spawned: a still-`Running`
    /// job goes back to `Queued` so a later call can retry it.
    fn restore_queued(&mut self, id: ExportJobId) {
        let Some(job) = self.jobs.iter_mut().find(|job| job.id == id) else {
            return;
        };
        if matches!(job.state, JobState::Running { .. }) {
            job.state = JobState::Queued;
        }
    }
}

/// Clamp a progress fraction to `0.0..=1.0`; non-finite becomes `0.0`.
fn clamp_progress01(progress01: f32) -> f32 {
    if progress01.is_finite() {
        progress01.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Lock a shared queue, recovering the inner value if a previous thread
/// panicked while holding it (the same idiom as `mcp_server.rs`): a
/// poisoned queue is still the best state available, and panicking here
/// would only add a second failure on top of the first.
fn lock_queue(queue: &Mutex<ExportQueue>) -> MutexGuard<'_, ExportQueue> {
    queue.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Run the next queued job on a background thread.
///
/// The claim happens synchronously on the calling thread: the first
/// [`JobState::Queued`] job is marked `Running{progress01: 0.0}` before
/// this returns, so a second call made immediately afterwards claims the
/// *next* queued job, and callers can render the `Running` state without
/// racing the new thread. The spawned thread then calls
/// `runner(settings)` (with the lock released) and writes the result back
/// under the lock: `Ok(path)` -> [`JobState::Done`], `Err(error)` ->
/// [`JobState::Failed`], discarded entirely if the job was cancelled (or
/// cancelled and cleared) while running.
///
/// The returned handle joins the thread and yields the claimed job's id.
///
/// Returns `None` -- dropping `runner` uncalled -- when no job is queued,
/// or when the OS refuses to spawn the thread (in which case the claimed
/// job is restored to `Queued` for a later retry).
///
/// `runner` must not panic: a panic unwinds the thread past the
/// write-back, leaving the job stuck in `Running` (the handle's `join`
/// then returns `Err`). This mirrors the must-not-panic contract of
/// `crate::export::run_export`'s progress callback.
pub fn run_next_in_background<F>(
    queue: Arc<Mutex<ExportQueue>>,
    runner: F,
) -> Option<JoinHandle<ExportJobId>>
where
    F: FnOnce(ExportSettings) -> Result<PathBuf, String> + Send + 'static,
{
    let claimed = {
        let mut queue = lock_queue(&queue);
        queue.claim_next_queued()
    };
    let (id, settings) = claimed?;

    let worker_queue = Arc::clone(&queue);
    let spawned = thread::Builder::new()
        .name("export-queue-runner".to_string())
        .spawn(move || {
            let result = runner(settings);
            {
                let mut queue = lock_queue(&worker_queue);
                queue.finish_claimed(id, result);
            }
            id
        });
    match spawned {
        Ok(handle) => Some(handle),
        Err(_) => {
            let mut queue = lock_queue(&queue);
            queue.restore_queued(id);
            None
        }
    }
}

/// Error recorded on a job run through
/// [`run_next_in_background_default`] (and returned by [`ExportRunner`]
/// when started without a frame provider): a queue job carries settings
/// only, so without a caller-supplied provider there is nothing to feed
/// ffmpeg's pipe. The name is kept for compatibility with existing
/// callers/tests that match on it.
pub const FRAME_PROVIDER_NOT_WIRED_ERROR: &str = "no frame provider supplied \
    for this export job (jobs carry settings only; feed frames via \
    ExportRunner / the export dialog)";

/// Error returned by [`ExportRunner::run`] when its cancel flag was set.
pub const EXPORT_CANCELLED_ERROR: &str = "export cancelled";

/// How often the encode loop polls `try_wait` and the cancel flag (the
/// `preview.rs` supervisor pattern, at export timescale).
const EXPORT_POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Build the `editor_core::export_args::build_args` ctx (`&Value`) for one
/// native export: the dialog/`export.rs` [`ExportSettings`] are the single
/// settings source, mapped onto the T21 keys the editor-core builder
/// reads (`settings{codec,format,audioSettings.bitrate}`, `width`,
/// `height`, `frameRate`, `outputPath`, `audioWavPath`, `totalFrames`).
///
/// Honest mapping limits, inherited from the editor-core builder: it is a
/// constant-quality (CRF) builder with no bitrate field it accepts (VBR
/// modes are rejected there), so `settings.video_bitrate_kbps` is not
/// consumed on this path -- quality is the Electron default `80` -- and
/// paths go through `to_string_lossy` because that builder's argv is
/// `Vec<String>`. The native bitrate builder
/// (`crate::export::build_ffmpeg_args`) remains the validated path for
/// the dialog's own pipe runner.
pub fn editor_core_ctx_for_settings(
    settings: &ExportSettings,
    wav_path: Option<&Path>,
    total_frames: u64,
) -> serde_json::Value {
    serde_json::json!({
        "settings": {
            "codec": "h264",
            "format": "mp4",
            "hdr": "none",
            "colorDepth": 8,
            "quality": 80,
            "encodeMode": "balanced",
            "audioSettings": { "format": "aac", "bitrate": settings.audio_bitrate_kbps },
        },
        "outputPath": settings.output_path.to_string_lossy(),
        "width": settings.width,
        "height": settings.height,
        "frameRate": settings.fps,
        "totalFrames": total_frames,
        "audioWavPath": wav_path.map(|path| path.to_string_lossy().into_owned()),
    })
}

/// The ffmpeg argv for one queued export, built by
/// `editor_core::export_args::build_args(ctx: &Value) ->
/// Result<Vec<String>, String>` from [`editor_core_ctx_for_settings`].
/// Pure (no spawn, no I/O), so the assembly is unit-testable; the runner
/// spawns exactly these args.
pub fn build_editor_core_ffmpeg_args(
    settings: &ExportSettings,
    wav_path: Option<&Path>,
    total_frames: u64,
) -> Result<Vec<OsString>, String> {
    let ctx = editor_core_ctx_for_settings(settings, wav_path, total_frames);
    editor_core::export_args::build_args(&ctx)
        .map(|args| args.into_iter().map(OsString::from).collect())
        .map_err(|error| format!("editor-core export_args rejected export settings: {error}"))
}

/// Configuration for one [`ExportRunner`] execution.
#[derive(Debug, Clone, PartialEq)]
pub struct ExportRunnerConfig {
    /// ffmpeg program to spawn (default [`ffmpeg_program`]:
    /// `$OPENREEL_FFMPEG`, else `$OPENREEL_FFMPEG_PATH`, else `ffmpeg`).
    pub ffmpeg_program: OsString,
    /// Optional already-rendered mixdown WAV joined as the second input.
    pub wav_path: Option<PathBuf>,
    /// Total media duration in seconds, for `time=` -> percent progress.
    /// Non-positive/non-finite means "unknown": progress carries
    /// `processed_sec` only (frame-based percent still applies when
    /// `total_frames` is known).
    pub duration_sec: f64,
    /// Exact number of raw RGBA frames the provider must supply
    /// (`0..total_frames`, each `width * height * 4` bytes).
    pub total_frames: u64,
}

impl Default for ExportRunnerConfig {
    fn default() -> Self {
        Self {
            ffmpeg_program: ffmpeg_program(),
            wav_path: None,
            duration_sec: 0.0,
            total_frames: 0,
        }
    }
}

impl ExportRunnerConfig {
    /// Config for feeding `total_frames` frames over an expected
    /// `duration_sec` timeline with the default ffmpeg program.
    pub fn new(total_frames: u64, duration_sec: f64) -> Self {
        Self {
            total_frames,
            duration_sec,
            ..Self::default()
        }
    }
}

/// Real ffmpeg export runner: spawn one serial ffmpeg process for an
/// [`ExportSettings`] job, feed it frames, stream progress, and support
/// cancellation by killing the child.
///
/// The argv comes from [`build_editor_core_ffmpeg_args`] (always the
/// rawvideo `pipe:0` shape), so a run *requires* a frame provider;
/// without one [`ExportRunner::run`]'s internal path fails pre-spawn
/// with [`FRAME_PROVIDER_NOT_WIRED_ERROR`]. Cloneable wrapper around the
/// config plus the shared cancel flag: keep an `Arc<ExportRunner>` from
/// [`run_next_in_background_with_runner`] (or the dialog helper) to call
/// [`ExportRunner::cancel`] from the UI thread -- the poll loop sees it
/// within 50 ms, kills ffmpeg, reaps it, and the job lands `Cancelled`.
#[derive(Debug, Clone)]
pub struct ExportRunner {
    config: ExportRunnerConfig,
    cancel: Arc<AtomicBool>,
}

impl ExportRunner {
    /// A runner with `config` and a cleared cancel flag.
    pub fn new(config: ExportRunnerConfig) -> Self {
        Self {
            config,
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    /// The configuration this runner was built with.
    pub fn config(&self) -> &ExportRunnerConfig {
        &self.config
    }

    /// Ask the encode loop to stop: the child is killed and reaped at
    /// the next poll (see [`ExportRunner::run`]). Idempotent.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    /// Whether [`ExportRunner::cancel`] has been called.
    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    /// The shared cancel flag, for callers polling it directly.
    pub fn cancel_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancel)
    }

    /// Run one export synchronously, feeding `config.total_frames` raw
    /// RGBA frames from `frame_provider` to ffmpeg's stdin.
    ///
    /// Blocking until ffmpeg exits: call on a worker thread (see
    /// [`run_next_in_background_with_runner`]). The provider runs in
    /// frame order on the writer thread (its latency throttles the
    /// encode; no prefetching). `on_progress` runs on the calling thread
    /// from the poll loop and must not panic; it may call
    /// [`ExportRunner::cancel`]. Failures are named, never panics: spawn
    /// failure (ffmpeg missing), provider error, wrong frame size,
    /// broken pipe, non-zero ffmpeg exit (with the stderr tail), cancel
    /// ([`EXPORT_CANCELLED_ERROR`]), or a missing/empty output file
    /// after a zero exit. On success returns `settings.output_path`.
    pub fn run<F, P>(
        &self,
        settings: &ExportSettings,
        frame_provider: F,
        on_progress: P,
    ) -> Result<PathBuf, String>
    where
        F: FnMut(u64) -> Result<Vec<u8>, String> + Send,
        P: FnMut(ExportProgress) + Send,
    {
        let mut frame_provider = frame_provider;
        let mut on_progress = on_progress;
        let provider: &mut (dyn FnMut(u64) -> Result<Vec<u8>, String> + Send) =
            &mut frame_provider;
        self.execute(settings, Some(provider), &mut on_progress)
    }

    fn execute<P>(
        &self,
        settings: &ExportSettings,
        provider: Option<&mut (dyn FnMut(u64) -> Result<Vec<u8>, String> + Send)>,
        on_progress: &mut P,
    ) -> Result<PathBuf, String>
    where
        P: FnMut(ExportProgress),
    {
        // Settings validation first, with the native builder's named
        // errors (the same ones the dialog shows), discarded argv and
        // all: editor-core's builder does not check even dimensions.
        build_ffmpeg_args(
            settings,
            &VideoInputSpec::Pipe,
            self.config.wav_path.as_deref(),
        )?;
        let args = build_editor_core_ffmpeg_args(
            settings,
            self.config.wav_path.as_deref(),
            self.config.total_frames,
        )?;
        if self.is_cancelled() {
            return Err(EXPORT_CANCELLED_ERROR.to_string());
        }
        let frame_provider: &mut (dyn FnMut(u64) -> Result<Vec<u8>, String> + Send) =
            match provider {
                Some(provider) => provider,
                None => return Err(FRAME_PROVIDER_NOT_WIRED_ERROR.to_string()),
            };
        let total_frames = self.config.total_frames;
        if total_frames == 0 {
            return Err(
                "total_frames must be positive (got 0) to run a queued export"
                    .to_string(),
            );
        }
        let (width, height) = (settings.width, settings.height);
        let expected_len = expected_rgba_frame_bytes(width, height).ok_or_else(|| {
            format!("invalid frame dimensions {width}x{height} (zero or overflowing size)")
        })?;

        let program = &self.config.ffmpeg_program;
        let mut child = assembled_command(program, &args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| {
                format!(
                    "failed to spawn ffmpeg program '{}': {error} \
                     (is ffmpeg installed? set OPENREEL_FFMPEG)",
                    program.to_string_lossy()
                )
            })?;
        let (Some(stdin), Some(stdout), Some(stderr)) = (
            child.stdin.take(),
            child.stdout.take(),
            child.stderr.take(),
        ) else {
            let _ = child.kill();
            let _ = child.wait();
            return Err("ffmpeg stdin/stdout/stderr pipe unavailable".to_string());
        };
        let duration_sec = self.config.duration_sec;
        let (tx, rx) = mpsc::channel::<ExportProgress>();

        // Writer + stdout-drain + stderr-reader run on scoped threads so
        // a blocked stdin write, a chatty stdout, or a full stderr pipe
        // can never deadlock the poll loop that owns the child.
        let outcome = thread::scope(|scope| {
            let writer_handle = scope.spawn(move || -> Result<(), String> {
                let mut stdin = stdin;
                for frame_index in 0..total_frames {
                    let frame = (*frame_provider)(frame_index).map_err(|error| {
                        format!("frame provider failed at frame {frame_index}: {error}")
                    })?;
                    validate_rgba_frame_len(frame_index, frame.len(), expected_len, width, height)?;
                    stdin.write_all(&frame).map_err(|error| {
                        format!("failed to write frame {frame_index} to ffmpeg stdin: {error}")
                    })?;
                }
                stdin
                    .flush()
                    .map_err(|error| format!("failed to flush ffmpeg stdin: {error}"))
                // `stdin` drops here, signalling EOF to ffmpeg.
            });
            let stdout_handle = scope.spawn(move || {
                let mut stdout = stdout;
                let mut sink = Vec::new();
                let _ = stdout.read_to_end(&mut sink);
            });
            let reader_handle =
                scope.spawn(move || progress_reader_loop(stderr, duration_sec, tx));

            let poll = poll_child_until_exit(
                &mut child,
                &rx,
                &self.cancel,
                total_frames,
                &mut *on_progress,
            );
            let tail = match reader_handle.join() {
                Ok(tail) => tail,
                Err(_) => VecDeque::new(),
            };
            // Reader has hit EOF: forward whatever it buffered last.
            while let Ok(progress) = rx.try_recv() {
                forward_progress(progress, total_frames, on_progress);
            }
            let _ = stdout_handle.join();
            let writer_outcome = match writer_handle.join() {
                Ok(outcome) => outcome,
                Err(_) => Err("export frame writer thread panicked".to_string()),
            };

            match poll {
                Err(message) => Err(message),
                Ok(status) => {
                    let tail_lines: Vec<String> = tail.into_iter().collect();
                    match writer_outcome {
                        Ok(()) if status.success() => Ok(()),
                        Ok(()) if tail_lines.is_empty() => {
                            Err(format!("ffmpeg exited with {status} (no stderr output)"))
                        }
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
            }
        });
        outcome?;
        // Zero exit is not success until the file proves it.
        check_output_file(&settings.output_path)?;
        Ok(settings.output_path.clone())
    }
}

/// Drain one ffmpeg stderr stream, splitting raw bytes on `\r` and `\n`
/// (stats redraws use `\r`), parsing each segment with
/// [`parse_ffmpeg_progress_line`] and forwarding hits to `tx`. Returns
/// the last 20 raw segments for error reporting. Runs until EOF.
fn progress_reader_loop<R: Read>(
    mut reader: R,
    duration_sec: f64,
    tx: mpsc::Sender<ExportProgress>,
) -> VecDeque<String> {
    let mut tail: VecDeque<String> = VecDeque::with_capacity(20);
    let mut pending: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(count) => {
                pending.extend_from_slice(&chunk[..count]);
                let mut start = 0usize;
                for index in 0..pending.len() {
                    if pending[index] == b'\n' || pending[index] == b'\r' {
                        if start < index {
                            push_progress_segment(
                                &pending[start..index],
                                duration_sec,
                                &tx,
                                &mut tail,
                            );
                        }
                        start = index + 1;
                    }
                }
                pending.drain(..start);
            }
        }
    }
    if !pending.is_empty() {
        push_progress_segment(&pending, duration_sec, &tx, &mut tail);
    }
    tail
}

fn push_progress_segment(
    segment: &[u8],
    duration_sec: f64,
    tx: &mpsc::Sender<ExportProgress>,
    tail: &mut VecDeque<String>,
) {
    let text = String::from_utf8_lossy(segment).into_owned();
    tail.push_back(text.clone());
    if tail.len() > 20 {
        tail.pop_front();
    }
    if let Some(progress) = parse_ffmpeg_progress_line(&text, duration_sec) {
        let _ = tx.send(progress);
    }
}

/// Forward one parsed progress update, deriving a frame-based percent
/// when the line carried no usable media time.
fn forward_progress<P>(
    mut progress: ExportProgress,
    total_frames: u64,
    on_progress: &mut P,
) where
    P: FnMut(ExportProgress),
{
    if progress.percent_opt.is_none() && total_frames > 0 {
        if let Some(frame) = progress.frame {
            progress.percent_opt = Some(frame.min(total_frames) as f32 / total_frames as f32);
        }
    }
    on_progress(progress);
}

/// Wait for `child` by polling `try_wait` every
/// [`EXPORT_POLL_INTERVAL`], forwarding drained progress meanwhile. On
/// cancel (or a `try_wait` error) the child is killed and reaped before
/// returning `Err`, so no ffmpeg outlives this call.
fn poll_child_until_exit<P>(
    child: &mut std::process::Child,
    rx: &mpsc::Receiver<ExportProgress>,
    cancel: &AtomicBool,
    total_frames: u64,
    on_progress: &mut P,
) -> Result<std::process::ExitStatus, String>
where
    P: FnMut(ExportProgress),
{
    loop {
        if cancel.load(Ordering::SeqCst) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(EXPORT_CANCELLED_ERROR.to_string());
        }
        while let Ok(progress) = rx.try_recv() {
            forward_progress(progress, total_frames, on_progress);
        }
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) => thread::sleep(EXPORT_POLL_INTERVAL),
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("failed to wait for ffmpeg: {error}"));
            }
        }
    }
}

/// Cancel a job end to end: set `runner`'s flag first (so a running
/// ffmpeg is killed at its next poll), then flip the queue state.
/// Returns whether the job transitioned to [`JobState::Cancelled`].
pub fn cancel_export(
    queue: &Arc<Mutex<ExportQueue>>,
    id: ExportJobId,
    runner: &ExportRunner,
) -> bool {
    runner.cancel();
    lock_queue(queue).cancel(id)
}

/// Claim the next queued job and run it on a background thread with the
/// real [`ExportRunner`]: the claim is synchronous (the job reads
/// `Running` before this returns), ffmpeg progress updates the job's
/// `Running{progress01}` via the queue lock, and the outcome writes
/// back as `Done` (output verified non-empty by the runner) / `Failed`
/// (named message, e.g. [`EXPORT_CANCELLED_ERROR`] is never recorded as
/// `Failed`) / `Cancelled` when `runner`'s flag stopped the encode.
/// The returned handle yields the claimed job's id.
pub fn run_next_in_background_with_runner<F>(
    queue: Arc<Mutex<ExportQueue>>,
    runner: Arc<ExportRunner>,
    frame_provider: F,
) -> Option<JoinHandle<ExportJobId>>
where
    F: FnMut(u64) -> Result<Vec<u8>, String> + Send + 'static,
{
    let claimed = {
        let mut queue = lock_queue(&queue);
        queue.claim_next_queued()
    };
    let (id, settings) = claimed?;

    let worker_queue = Arc::clone(&queue);
    let progress_queue = Arc::clone(&queue);
    let spawned = thread::Builder::new()
        .name("export-queue-runner".to_string())
        .spawn(move || {
            let result = runner.run(&settings, frame_provider, move |progress: ExportProgress| {
                if let Some(percent) = progress.percent_opt {
                    let mut queue = lock_queue(&progress_queue);
                    let _ = queue.set_progress(id, percent);
                }
            });
            {
                let mut queue = lock_queue(&worker_queue);
                if runner.is_cancelled() {
                    queue.finish_as_cancelled(id);
                } else {
                    // A job the user cancelled (state) while this ran
                    // keeps `Cancelled`: finish_claimed no-ops on it.
                    queue.finish_claimed(id, result);
                }
            }
            id
        });
    match spawned {
        Ok(handle) => Some(handle),
        Err(_) => {
            let mut queue = lock_queue(&queue);
            queue.restore_queued(id);
            None
        }
    }
}

/// [`run_next_in_background`] with the real [`ExportRunner`] but no
/// frame provider (a queue job carries settings only): claims the next
/// queued job, runs the runner's validation/argv path, and records it
/// as [`JobState::Failed`] with [`FRAME_PROVIDER_NOT_WIRED_ERROR`]
/// before any spawn. Prefer
/// [`run_next_in_background_with_runner`] (via the export dialog) when
/// frames can be supplied; kept separate so tests/callers never
/// silently fall back to the no-provider path.
pub fn run_next_in_background_default(
    queue: Arc<Mutex<ExportQueue>>,
) -> Option<JoinHandle<ExportJobId>> {
    run_next_in_background(queue, |settings| {
        let runner = ExportRunner::new(ExportRunnerConfig::default());
        runner.execute(&settings, None, &mut |_progress: ExportProgress| {})
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;

    fn settings(output: &str) -> ExportSettings {
        ExportSettings::new(output)
    }

    fn shared(queue: ExportQueue) -> Arc<Mutex<ExportQueue>> {
        Arc::new(Mutex::new(queue))
    }

    fn lock(queue: &Mutex<ExportQueue>) -> MutexGuard<'_, ExportQueue> {
        queue.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn state_of(queue: &Arc<Mutex<ExportQueue>>, id: ExportJobId) -> JobState {
        lock(queue)
            .get(id)
            .unwrap_or_else(|| panic!("job {id} should exist"))
            .state
            .clone()
    }

    #[test]
    fn enqueue_allocates_monotonic_ids_and_queues_in_order() {
        let mut queue = ExportQueue::new();
        assert!(queue.is_empty());
        assert_eq!(queue.len(), 0);
        assert!(queue.next_queued().is_none());

        let first = queue.enqueue(settings("render/final.mp4"), "Final render");
        let second = queue.enqueue(settings("render/teaser.mp4"), "Teaser");

        assert_eq!(first, ExportJobId(1));
        assert_eq!(second, ExportJobId(2));
        assert_eq!(queue.len(), 2);
        assert!(!queue.is_empty());

        let first_job = queue.get(first).expect("first job");
        assert_eq!(first_job.label, "Final render");
        assert_eq!(first_job.settings.output_path, PathBuf::from("render/final.mp4"));
        assert_eq!(first_job.state, JobState::Queued);

        // next_queued reports the front of the line without claiming it.
        let next = queue.next_queued().expect("a queued job");
        assert_eq!(next.id, first);
        assert_eq!(queue.get(first).expect("first job").state, JobState::Queued);
    }

    #[test]
    fn next_queued_skips_jobs_that_are_not_queued() {
        let mut queue = ExportQueue::new();
        let first = queue.enqueue(settings("a.mp4"), "a");
        let second = queue.enqueue(settings("b.mp4"), "b");
        assert!(queue.cancel(first));
        assert_eq!(queue.next_queued().map(|job| job.id), Some(second));
        assert!(queue.cancel(second));
        assert!(queue.next_queued().is_none());
    }

    #[test]
    fn cancel_moves_queued_and_running_but_not_terminal_jobs() {
        let mut queue = ExportQueue::new();
        let queued = queue.enqueue(settings("a.mp4"), "a");
        let running = queue.enqueue(settings("b.mp4"), "b");
        let done = queue.enqueue(settings("c.mp4"), "c");
        let failed = queue.enqueue(settings("d.mp4"), "d");
        let cancelled = queue.enqueue(settings("e.mp4"), "e");
        queue.jobs[1].state = JobState::Running { progress01: 0.5 };
        queue.jobs[2].state = JobState::Done {
            path: PathBuf::from("c.mp4"),
        };
        queue.jobs[3].state = JobState::Failed {
            error: "encode exploded".to_string(),
        };
        queue.jobs[4].state = JobState::Cancelled;

        assert!(queue.cancel(queued), "queued job cancels");
        assert_eq!(queue.get(queued).unwrap().state, JobState::Cancelled);

        assert!(queue.cancel(running), "running job cancels");
        assert_eq!(queue.get(running).unwrap().state, JobState::Cancelled);

        // Terminal jobs are untouched and report no transition.
        assert!(!queue.cancel(done));
        assert_eq!(
            queue.get(done).unwrap().state,
            JobState::Done {
                path: PathBuf::from("c.mp4")
            }
        );
        assert!(!queue.cancel(failed));
        assert_eq!(
            queue.get(failed).unwrap().state,
            JobState::Failed {
                error: "encode exploded".to_string()
            }
        );
        assert!(!queue.cancel(cancelled), "already cancelled");
        assert!(!queue.cancel(ExportJobId(999)), "unknown id");
        assert_eq!(queue.len(), 5, "cancel never removes jobs");
    }

    #[test]
    fn clear_finished_removes_only_terminal_jobs_in_order() {
        let mut queue = ExportQueue::new();
        let queued = queue.enqueue(settings("a.mp4"), "a");
        let running = queue.enqueue(settings("b.mp4"), "b");
        let _done = queue.enqueue(settings("c.mp4"), "c");
        let _failed = queue.enqueue(settings("d.mp4"), "d");
        let _cancelled = queue.enqueue(settings("e.mp4"), "e");
        queue.jobs[1].state = JobState::Running { progress01: 0.25 };
        queue.jobs[2].state = JobState::Done {
            path: PathBuf::from("c.mp4"),
        };
        queue.jobs[3].state = JobState::Failed {
            error: "boom".to_string(),
        };
        queue.jobs[4].state = JobState::Cancelled;

        assert_eq!(queue.clear_finished(), 3);
        let remaining: Vec<ExportJobId> = queue.jobs.iter().map(|job| job.id).collect();
        assert_eq!(remaining, vec![queued, running], "order preserved");
        assert_eq!(queue.get(running).unwrap().state, JobState::Running { progress01: 0.25 });

        // Idempotent on a queue with nothing terminal left, and ids are
        // never reused after clearing.
        assert_eq!(queue.clear_finished(), 0);
        let later = queue.enqueue(settings("f.mp4"), "f");
        assert_eq!(later, ExportJobId(6));
    }

    #[test]
    fn set_progress_clamps_and_only_applies_to_running_jobs() {
        let mut queue = ExportQueue::new();
        let queued = queue.enqueue(settings("a.mp4"), "a");
        let running = queue.enqueue(settings("b.mp4"), "b");
        queue.jobs[1].state = JobState::Running { progress01: 0.0 };

        assert!(!queue.set_progress(queued, 0.5), "queued jobs take no progress");
        assert_eq!(queue.get(queued).unwrap().state, JobState::Queued);
        assert!(!queue.set_progress(ExportJobId(999), 0.5));

        assert!(queue.set_progress(running, 1.5));
        assert_eq!(
            queue.get(running).unwrap().state,
            JobState::Running { progress01: 1.0 }
        );
        assert!(queue.set_progress(running, -0.25));
        assert_eq!(
            queue.get(running).unwrap().state,
            JobState::Running { progress01: 0.0 }
        );
        assert!(queue.set_progress(running, f32::NAN));
        assert_eq!(
            queue.get(running).unwrap().state,
            JobState::Running { progress01: 0.0 }
        );
        assert!(queue.set_progress(running, 0.42));
        assert_eq!(
            queue.get(running).unwrap().state,
            JobState::Running { progress01: 0.42 }
        );
    }

    #[test]
    fn runner_success_moves_running_to_done_and_leaves_other_jobs_queued() {
        let mut queue = ExportQueue::new();
        let id = queue.enqueue(settings("render/final.mp4"), "Final");
        let other = queue.enqueue(settings("render/teaser.mp4"), "Teaser");
        let queue = shared(queue);

        // The runner blocks until released so the Running state can be
        // observed deterministically (no sleeps, no races).
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let handle = run_next_in_background(Arc::clone(&queue), move |settings| {
            let _ = release_rx.recv();
            Ok(settings.output_path.clone())
        })
        .expect("a queued job was claimed");

        assert_eq!(state_of(&queue, id), JobState::Running { progress01: 0.0 });
        assert_eq!(state_of(&queue, other), JobState::Queued);

        release_tx.send(()).expect("runner is waiting");
        assert_eq!(handle.join().expect("runner thread"), id);
        assert_eq!(
            state_of(&queue, id),
            JobState::Done {
                path: PathBuf::from("render/final.mp4")
            }
        );
        // Exactly one job ran; the next one is still at the front.
        assert_eq!(state_of(&queue, other), JobState::Queued);
        assert_eq!(
            lock(&queue).next_queued().map(|job| job.id),
            Some(other)
        );
    }

    #[test]
    fn runner_failure_moves_claimed_job_to_failed_with_its_error() {
        let mut queue = ExportQueue::new();
        let id = queue.enqueue(settings("render/final.mp4"), "Final");
        let queue = shared(queue);

        // Returning the settings-derived output in the error proves the
        // claimed job's own settings reached the closure.
        let handle = run_next_in_background(Arc::clone(&queue), |settings| {
            Err(format!("encode failed for {}", settings.output_path.display()))
        })
        .expect("a queued job was claimed");

        assert_eq!(handle.join().expect("runner thread"), id);
        assert_eq!(
            state_of(&queue, id),
            JobState::Failed {
                error: "encode failed for render/final.mp4".to_string()
            }
        );
    }

    #[test]
    fn runner_with_no_queued_job_returns_none_without_calling_runner() {
        let queue = shared(ExportQueue::new());
        let called = Arc::new(AtomicBool::new(false));
        let called_by_runner = Arc::clone(&called);

        let handle = run_next_in_background(queue, move |_settings| {
            called_by_runner.store(true, Ordering::SeqCst);
            Err("must not run".to_string())
        });

        assert!(handle.is_none());
        assert!(!called.load(Ordering::SeqCst), "runner was dropped uncalled");
    }

    #[test]
    fn default_runner_fails_claimed_job_with_no_frame_provider() {
        // The default runner runs the real ExportRunner validation/argv
        // path with no provider: it must fail pre-spawn (no ffmpeg is
        // spawned here) with the no-provider message.
        let mut queue = ExportQueue::new();
        let id = queue.enqueue(settings("render/final.mp4"), "Final");
        let queue = shared(queue);

        let handle =
            run_next_in_background_default(Arc::clone(&queue)).expect("a queued job was claimed");
        assert_eq!(handle.join().expect("runner thread"), id);

        match state_of(&queue, id) {
            JobState::Failed { error } => {
                assert!(error.contains("no frame provider supplied"), "{error}");
            }
            other => panic!("expected Failed, got {other:?}"),
        }
    }

    #[test]
    fn cancelling_a_running_job_discards_the_runner_result() {
        let mut queue = ExportQueue::new();
        let id = queue.enqueue(settings("render/final.mp4"), "Final");
        let queue = shared(queue);

        let (release_tx, release_rx) = mpsc::channel::<()>();
        let handle = run_next_in_background(Arc::clone(&queue), move |settings| {
            let _ = release_rx.recv();
            Ok(settings.output_path.clone())
        })
        .expect("a queued job was claimed");
        assert_eq!(state_of(&queue, id), JobState::Running { progress01: 0.0 });

        assert!(lock(&queue).cancel(id), "running job cancels");
        assert_eq!(state_of(&queue, id), JobState::Cancelled);

        release_tx.send(()).expect("runner is waiting");
        assert_eq!(handle.join().expect("runner thread"), id);
        assert_eq!(
            state_of(&queue, id),
            JobState::Cancelled,
            "the late Ok must not overwrite the cancellation"
        );
    }

    #[test]
    fn clearing_a_cancelled_running_job_is_not_resurrected_by_its_result() {
        let mut queue = ExportQueue::new();
        let id = queue.enqueue(settings("render/final.mp4"), "Final");
        let queue = shared(queue);

        let (release_tx, release_rx) = mpsc::channel::<()>();
        let handle = run_next_in_background(Arc::clone(&queue), move |settings| {
            let _ = release_rx.recv();
            Err(format!("late failure for {}", settings.output_path.display()))
        })
        .expect("a queued job was claimed");

        assert!(lock(&queue).cancel(id));
        // Cancelled is terminal, so clear_finished removes it even though
        // its runner thread is still blocked.
        assert_eq!(lock(&queue).clear_finished(), 1);
        assert!(lock(&queue).is_empty());

        release_tx.send(()).expect("runner is waiting");
        assert_eq!(handle.join().expect("runner thread"), id);
        assert!(lock(&queue).is_empty(), "late Err must not resurrect the job");
        assert!(lock(&queue).get(id).is_none());
    }

    #[test]
    fn editor_core_args_passthrough_from_native_settings() {
        // The runner's argv is editor-core's build_args output for the
        // ctx mapped from ExportSettings (no spawn involved).
        let mut s = ExportSettings::new("out file.mp4");
        s.width = 1280;
        s.height = 720;
        s.fps = 24.0;
        s.audio_bitrate_kbps = 128;
        let args = build_editor_core_ffmpeg_args(&s, Some(Path::new("mix down.wav")), 48)
            .expect("settings build editor-core args");
        let a: Vec<String> = args.iter().map(|arg| arg.to_string_lossy().into_owned()).collect();
        let pair = |flag: &str, value: &str| a.windows(2).any(|w| w[0] == flag && w[1] == value);
        assert!(pair("-s", "1280x720"), "{}", a.join(" "));
        assert!(pair("-r", "24"), "{}", a.join(" "));
        assert!(pair("-i", "pipe:0"), "{}", a.join(" "));
        assert!(pair("-i", "mix down.wav"), "{}", a.join(" "));
        // editor-core constant-quality default (quality 80 -> CRF 22).
        assert!(pair("-crf", "22"), "{}", a.join(" "));
        assert!(pair("-b:a", "128k"), "{}", a.join(" "));
        assert_eq!(a.last().map(String::as_str), Some("out file.mp4"));

        // No WAV: video-only argv, and the ctx carries a null wav path.
        let ctx = editor_core_ctx_for_settings(&s, None, 48);
        assert_eq!(ctx["audioWavPath"], serde_json::Value::Null);
        assert_eq!(ctx["width"], serde_json::json!(1280));
        let args = build_editor_core_ffmpeg_args(&s, None, 48).expect("video-only args");
        let a: Vec<String> = args.iter().map(|arg| arg.to_string_lossy().into_owned()).collect();
        assert!(!a.iter().any(|arg| arg == "-c:a"), "{}", a.join(" "));
    }

    #[test]
    fn runner_cancel_flag_short_circuits_before_spawn_and_provider() {
        use std::sync::atomic::AtomicU64;

        let calls = Arc::new(AtomicU64::new(0));
        let provider_calls = Arc::clone(&calls);
        let runner = ExportRunner::new(ExportRunnerConfig::new(2, 1.0));
        runner.cancel();
        assert!(runner.is_cancelled());

        let err = runner
            .run(
                &settings("render/final.mp4"),
                move |_index: u64| -> Result<Vec<u8>, String> {
                    provider_calls.fetch_add(1, Ordering::SeqCst);
                    Ok(Vec::new())
                },
                |_progress: ExportProgress| {},
            )
            .expect_err("a pre-cancelled runner must not encode");
        assert_eq!(err, EXPORT_CANCELLED_ERROR);
        assert_eq!(calls.load(Ordering::SeqCst), 0, "provider must not be called");
    }

    #[test]
    fn runner_missing_ffmpeg_fails_job_with_spawn_message_and_never_calls_provider() {
        use std::sync::atomic::AtomicU64;

        // A nonexistent program: spawn fails deterministically on any
        // machine (mirrors export.rs's spawn-failure test) -- no real
        // ffmpeg is ever executed.
        let mut queue = ExportQueue::new();
        let id = queue.enqueue(settings("render/final.mp4"), "Final");
        let queue = shared(queue);

        let calls = Arc::new(AtomicU64::new(0));
        let provider_calls = Arc::clone(&calls);
        let runner = Arc::new(ExportRunner::new(ExportRunnerConfig {
            ffmpeg_program: OsString::from("openreel-t687-no-such-ffmpeg-program"),
            wav_path: None,
            duration_sec: 1.0,
            total_frames: 2,
        }));
        let handle = run_next_in_background_with_runner(
            Arc::clone(&queue),
            runner,
            move |_index: u64| -> Result<Vec<u8>, String> {
                provider_calls.fetch_add(1, Ordering::SeqCst);
                Ok(Vec::new())
            },
        )
        .expect("a queued job was claimed");
        assert_eq!(handle.join().expect("runner thread"), id);

        match state_of(&queue, id) {
            JobState::Failed { error } => {
                assert!(error.contains("failed to spawn ffmpeg"), "{error}");
                assert!(
                    error.contains("openreel-t687-no-such-ffmpeg-program"),
                    "{error}"
                );
            }
            other => panic!("expected Failed, got {other:?}"),
        }
        assert_eq!(calls.load(Ordering::SeqCst), 0, "spawn failed before any frame feed");
    }

    #[test]
    fn cancel_export_sets_flag_and_cancelled_state_together() {
        let mut queue = ExportQueue::new();
        let id = queue.enqueue(settings("render/final.mp4"), "Final");
        queue.jobs[0].state = JobState::Running { progress01: 0.25 };
        let queue = shared(queue);
        let runner = ExportRunner::new(ExportRunnerConfig::new(10, 1.0));

        assert!(cancel_export(&queue, id, &runner));
        assert!(runner.is_cancelled(), "flag set so the child is killed");
        assert_eq!(state_of(&queue, id), JobState::Cancelled);
    }

    #[test]
    fn finish_as_cancelled_only_moves_running_jobs() {
        let mut queue = ExportQueue::new();
        let running = queue.enqueue(settings("a.mp4"), "a");
        let done = queue.enqueue(settings("b.mp4"), "b");
        queue.jobs[0].state = JobState::Running { progress01: 0.5 };
        queue.jobs[1].state = JobState::Done {
            path: PathBuf::from("b.mp4"),
        };

        queue.finish_as_cancelled(running);
        assert_eq!(queue.get(running).unwrap().state, JobState::Cancelled);

        queue.finish_as_cancelled(done);
        assert_eq!(
            queue.get(done).unwrap().state,
            JobState::Done {
                path: PathBuf::from("b.mp4")
            }
        );
        queue.finish_as_cancelled(ExportJobId(999));
    }
}
